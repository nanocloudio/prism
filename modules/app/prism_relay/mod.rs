//! The relay (Prism app module; `modules/common/relay.rs`): asks an
//! origin for what a browser graph's loader cannot read itself, and answers
//! it escaped through the page's own origin.
//!
//! A browser holds a page's `fetch()` to its same-origin policy: a loader in
//! a browser graph (`prism_loader` with `relay` set) therefore sends each
//! http(s) GET to its own page's origin as
//! `GET <prefix>/<scheme>/<authority><path-and-query>`, the scenario's host
//! forwards that path here (Wave's `http`, an `app` route), and this module:
//!
//! 1. **Reads** the target: the scheme (`http` or `https`), the authority
//!    (`host[:port]`, lower-cased, no credentials) and the path.
//! 2. **Checks the grant**: the origin must be in `origins` (comma-separated
//!    `scheme://host[:port]` or URLs, each granting its origin; `*` any).
//!    Outside it: `403`, the relay's own, logged.
//! 3. **Asks the origin**: a GET on the scheme's leg to an HTTP client that
//!    dials the authority each request names (`https_out`/`https_in` through
//!    Fluxor `tls`, `http_out`/`http_in` to the socket), naming it in `host`,
//!    with the request's escaped fields (`x-prism-<name>`) unescaped and
//!    none of the browser's own.
//! 4. **Answers escaped**: `200`, `cache-control: no-store`, the origin's
//!    status as `x-prism-status`, each of its fields as `x-prism-<name>`
//!    (and its `content-length` as the answer's own), and its body byte for
//!    byte under the server's credit. Redirects are the loader's to follow,
//!    each a request of its own.
//!
//! An origin that cannot be reached, or whose answer does not parse, is a
//! `502`; a request that is not a GET of a target under `prefix` a `405` or
//! `400`. One exchange is asked at a time; up to `SLOTS` wait in order, and
//! one past them is answered `503`. Each answer of the relay's own carries
//! `x-prism-relay`, so a loader tells it from a route nothing answers on.

#![cfg_attr(any(target_os = "none", target_arch = "wasm32"), no_std)]

use core::ffi::c_void;
use core::ptr;

use abi::contracts::exchange as ex;
use abi::contracts::exchange_http as http;
use abi::SyscallTable;
use fluxor_abi as abi;

use fluxor_rt::*;

#[path = "../../common/resource.rs"]
pub mod resource;

#[path = "../../common/relay.rs"]
pub mod relay;

use resource::Out;

/// Requests held waiting, the one being asked among them: a browser graph
/// has a loader for each requester (three in the site graph).
const SLOTS: usize = 4;
/// The longest target Wave's server forwards to an application.
const TARGET_MAX: usize = 2048;
/// The escaped fields kept from a request.
const FIELDS_MAX: usize = 1024;
const PREFIX_MAX: usize = 64;
const ORIGINS_BYTES: usize = 1024;
/// The longest authority asked.
const AUTHORITY_MAX: usize = 255;
/// The body bytes the origin's client may run ahead of the server by: the
/// leg's channel holds them (the relay graph sizes it so), and
/// the client reads the origin as fast as it sends, so its TLS link never
/// holds a deciphered tail when the origin closes.
const WINDOW: u32 = 1 << 20;
/// Credit is granted back to the client once this much has been taken.
const STAGE: u64 = (ex::RECORD_MAX - ex::HDR) as u64;
/// Records taken a step, and body records forwarded a step.
const STEP_RECORDS: usize = 8;

const P_IDLE: u8 = 0;
/// The GET is due on the leg.
const P_ASK: u8 = 1;
/// Waiting for the origin's head.
const P_WAIT: u8 = 2;
/// Forwarding the origin's body.
const P_BODY: u8 = 3;

#[derive(Clone, Copy)]
struct Slot {
    used: bool,
    /// Arrival order: the oldest is asked first.
    seq: u32,
    id: ex::ExchangeId,
    /// Response-body bytes the server takes.
    credit: u64,
    target_len: usize,
    fields_len: usize,
    target: [u8; TARGET_MAX],
    /// The request's `x-prism-*` fields, as meta, escaped still.
    fields: [u8; FIELDS_MAX],
}

#[repr(C)]
struct Relay {
    syscalls: *const SyscallTable,
    req_in: i32,
    resp_out: i32,
    /// A step's record budget ran out with records still to take: the
    /// next step goes on at once (records left unread wake nothing).
    spent: bool,
    /// The legs: `https_out`/`https_in` (index 1), `http_out`/`http_in`
    /// (index 2); negative: unwired.
    tls_out: i32,
    tls_in: i32,
    plain_out: i32,
    plain_in: i32,

    prefix: [u8; PREFIX_MAX],
    prefix_len: usize,
    origins: [u8; ORIGINS_BYTES],
    origins_len: usize,
    /// `origins` as it arrives (chunked), read once all of it has.
    origins_raw: [u8; ORIGINS_BYTES],
    origins_raw_len: usize,

    slots: [Slot; SLOTS],
    next_seq: u32,
    phase: u8,
    cur: usize,

    /// A request record read but not yet taken (it needs the outbox).
    rin: [u8; ex::RECORD_MAX],
    held_len: usize,
    /// Records to the server.
    out: [u8; ex::RECORD_MAX],
    outbox: ExchangeOutbox,

    /// The leg the exchange at hand is on, its request records, and a
    /// credit or an abort for it.
    hout_port: i32,
    hin_port: i32,
    hout: [u8; ex::RECORD_MAX],
    hbox: ExchangeOutbox,
    hctl: [u8; 32],
    cbox: ExchangeOutbox,
    ctl_port: i32,
    /// The answer a record a port can never carry was refused with, 0 while
    /// none was: the step that met it fails.
    refused: i32,
    /// The record read from the leg: body bytes still to forward are
    /// `hin[hin_at..hin_end]`.
    hin: [u8; ex::RECORD_MAX],
    hin_at: usize,
    hin_end: usize,
    /// The exchange's id towards the client, the body bytes taken from it
    /// and not yet granted back, whether its body has ended, and an abort
    /// owed it.
    hid: ex::ExchangeId,
    hserial: u32,
    howed: u64,
    hdone: bool,
    habort: bool,
    habort_id: ex::ExchangeId,
    habort_port: i32,
}

const STATE_SIZE: usize = core::mem::size_of::<Relay>();
fluxor_rt::module_facts! { state: Relay }

mod params_def {
    use super::Relay;

    fluxor_rt::define_params! {
        Relay;

        1, origins, str_chunked, 0
            => |s, d, len| {
                let at = s.origins_raw_len;
                let n = len.min(s.origins_raw.len() - at);
                core::ptr::copy_nonoverlapping(d, s.origins_raw.as_mut_ptr().add(at), n);
                s.origins_raw_len = at + n;
            };
        2, prefix, str, 0
            => |s, d, len| {
                let n = len.min(super::PREFIX_MAX);
                core::ptr::copy_nonoverlapping(d, s.prefix.as_mut_ptr(), n);
                s.prefix_len = n;
            };
    }
}

/// Fields the relay writes itself, or that frame a message: never taken
/// from a request.
fn framing(key: &[u8]) -> bool {
    matches!(
        key,
        b"host" | b"content-length" | b"transfer-encoding" | b"connection"
    )
}

impl Relay {
    fn sys(&self) -> &SyscallTable {
        unsafe { &*self.syscalls }
    }

    fn log(&self, msg: &[u8]) {
        unsafe { dev_log(self.sys(), 3, msg.as_ptr(), msg.len()) };
    }

    /// Latch the first refusal of a record that can never land.
    fn latch(&mut self, rc: Result<bool, i32>) -> bool {
        match rc {
            Ok(clear) => clear,
            Err(rc) => {
                if self.refused == 0 {
                    self.refused = rc;
                }
                false
            }
        }
    }

    /// Offer the `len`-byte record in `out` to the server: placed now, or
    /// held for the next step. Nothing is sent once a record was refused.
    fn send(&mut self, len: usize) {
        if len == 0 || self.refused != 0 {
            return;
        }
        let sys = unsafe { &*self.syscalls };
        let rc = unsafe { self.outbox.send(sys, self.resp_out, &self.out, len) };
        self.latch(rc);
    }

    /// Place the record held for the server; false while it is held.
    fn flush_out(&mut self) -> bool {
        let sys = unsafe { &*self.syscalls };
        let rc = unsafe { self.outbox.flush(sys, self.resp_out, &self.out) };
        self.latch(rc)
    }

    /// Offer the `len`-byte control record in `hctl` on `ctl_port`.
    fn send_ctl(&mut self, len: usize) {
        if len == 0 || self.refused != 0 {
            return;
        }
        let sys = unsafe { &*self.syscalls };
        let rc = unsafe { self.cbox.send(sys, self.ctl_port, &self.hctl, len) };
        self.latch(rc);
    }

    /// Answer `id` with the relay's own status, marked `x-prism-relay` so
    /// the loader tells it from a route nothing answers on.
    fn refuse(&mut self, id: ex::ExchangeId, status: u16) {
        let mut m = [0u8; 32];
        let mut w = ex::MetaWriter::new(&mut m);
        w.put(relay::OWN, b"1");
        let n = w
            .finish()
            .and_then(|ml| {
                let mut h = http::head(id, status, &m[..ml], &[])?;
                h.flags = ex::flag::RAISED;
                ex::write_response_head::<http::Http>(&h, &mut self.out)
            })
            .unwrap_or(0);
        self.send(n);
    }

    // --- Requests ------------------------------------------------------------

    fn take_records(&mut self) {
        for _ in 0..STEP_RECORDS {
            if self.held_len == 0 {
                let sys = self.sys();
                let ready = unsafe { (sys.channel_poll)(self.req_in, POLL_IN) };
                if ready <= 0 || (ready as u32 & POLL_IN) == 0 {
                    return;
                }
                let n = unsafe {
                    (sys.channel_read)(self.req_in, self.rin.as_mut_ptr(), ex::RECORD_MAX)
                };
                if n <= 0 {
                    return;
                }
                self.held_len = n as usize;
            }
            if !self.take() {
                return;
            }
            self.held_len = 0;
        }
        self.spent = true;
    }

    /// Take the held record. False when it needs the outbox and the outbox
    /// is holding.
    fn take(&mut self) -> bool {
        let len = self.held_len;
        let rec = match ex::parse_request::<http::Http>(&self.rin[..len]) {
            Ok(r) => r,
            Err(_) => {
                if ex::record_kind(&self.rin[..len]) == Some(ex::kind::HEAD) {
                    if self.outbox.holding() {
                        return false;
                    }
                    if let Some(id) = ex::record_id(&self.rin[..len]) {
                        self.refuse(id, 400);
                    }
                }
                return true;
            }
        };
        match rec {
            ex::Record::Head(h) => {
                if self.outbox.holding() {
                    return false;
                }
                let id = h.id;
                if h.verb != http::method::GET {
                    self.refuse(id, 405);
                    return true;
                }
                if h.flags & ex::flag::MORE != 0 || !h.body.is_empty() {
                    self.refuse(id, 400);
                    return true;
                }
                if h.target.len() > TARGET_MAX {
                    self.refuse(id, 414);
                    return true;
                }
                let mut fields = [0u8; FIELDS_MAX];
                let mut w = ex::MetaWriter::new(&mut fields);
                for (k, v) in ex::meta_fields(h.meta) {
                    if k.len() > relay::ESC.len() && k.starts_with(relay::ESC) {
                        w.put(k, v);
                    }
                }
                let Some(fields_len) = w.finish() else {
                    self.refuse(id, 431);
                    return true;
                };
                let Some(k) = self.slots.iter().position(|s| !s.used) else {
                    self.refuse(id, 503);
                    return true;
                };
                let (t_at, t_len) = (h.target.as_ptr(), h.target.len());
                let credit = h.resp_credit as u64;
                let seq = self.next_seq;
                self.next_seq = self.next_seq.wrapping_add(1);
                let s = &mut self.slots[k];
                s.used = true;
                s.seq = seq;
                s.id = id;
                s.credit = credit;
                s.target_len = t_len;
                s.fields_len = fields_len;
                unsafe { ptr::copy_nonoverlapping(t_at, s.target.as_mut_ptr(), t_len) };
                s.fields[..fields_len].copy_from_slice(&fields[..fields_len]);
            }
            ex::Record::Credit { id, bytes } => {
                if let Some(k) = self.find(&id) {
                    self.slots[k].credit += bytes as u64;
                }
            }
            ex::Record::Abort { id, .. } => {
                if let Some(k) = self.find(&id) {
                    if self.phase != P_IDLE && self.cur == k {
                        self.close();
                        self.phase = P_IDLE;
                    }
                    self.slots[k].used = false;
                }
            }
            _ => {}
        }
        true
    }

    fn find(&self, id: &ex::ExchangeId) -> Option<usize> {
        self.slots.iter().position(|s| s.used && s.id == *id)
    }

    fn finish(&mut self) {
        self.close();
        self.slots[self.cur].used = false;
        self.phase = P_IDLE;
    }

    fn close(&mut self) {
        if self.phase == P_ASK {
            // The GET never left: it is not owed.
            self.hbox = ExchangeOutbox::new();
        }
        if matches!(self.phase, P_WAIT | P_BODY) && !self.hdone {
            // The client's exchange is not wanted any more.
            self.habort = true;
            self.habort_id = self.hid;
            self.habort_port = self.hout_port;
        }
        self.hdone = true;
    }

    // --- Asking --------------------------------------------------------------

    /// Start the oldest waiting request: its target read, its grant
    /// checked, its GET built.
    fn start(&mut self) {
        let Some(k) = (0..SLOTS)
            .filter(|&k| self.slots[k].used)
            .min_by_key(|&k| self.slots[k].seq.wrapping_sub(self.next_seq))
        else {
            return;
        };
        self.cur = k;
        let id = self.slots[k].id;
        let s = &self.slots[k];
        let t = &s.target[..s.target_len];
        // `<prefix>/<scheme>/<authority><path-and-query>`.
        let p = &self.prefix[..self.prefix_len];
        let rest = match t.strip_prefix(p).and_then(|r| r.strip_prefix(b"/")) {
            Some(r) => r,
            None => {
                self.slots[k].used = false;
                self.refuse(id, 400);
                return;
            }
        };
        let (https, rest) = if let Some(r) = rest.strip_prefix(b"https/") {
            (true, r)
        } else if let Some(r) = rest.strip_prefix(b"http/") {
            (false, r)
        } else {
            self.slots[k].used = false;
            self.refuse(id, 400);
            return;
        };
        let a_end = rest
            .iter()
            .position(|&b| b == b'/' || b == b'?')
            .unwrap_or(rest.len());
        let (auth, path) = rest.split_at(a_end);
        let mut ab = [0u8; AUTHORITY_MAX];
        let an = auth.len();
        let ok = an > 0
            && an <= AUTHORITY_MAX
            && auth.iter().all(|&b| {
                b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b':' | b'[' | b']')
            });
        if !ok {
            self.slots[k].used = false;
            self.refuse(id, 400);
            return;
        }
        for (d, &c) in ab.iter_mut().zip(auth) {
            *d = c.to_ascii_lowercase();
        }
        // The origin as the grant compares it: its default port left out.
        let dflt: &[u8] = if https { b":443" } else { b":80" };
        let host = ab[..an].strip_suffix(dflt).unwrap_or(&ab[..an]);
        let mut ob = [0u8; AUTHORITY_MAX + 8];
        let mut o = Out::new(&mut ob);
        o.put(if https { b"https://" } else { b"http://" });
        o.put(host);
        let on = o.len;
        if !relay::granted(&self.origins[..self.origins_len], &ob[..on]) {
            let mut m = [0u8; AUTHORITY_MAX + 64];
            let mut lo = Out::new(&mut m);
            lo.put(b"[prism_relay] refused: the grant does not reach ");
            lo.put(&ob[..on]);
            let n = lo.len;
            self.log(&m[..n]);
            self.slots[k].used = false;
            self.refuse(id, 403);
            return;
        }
        let (po, pi) = if https {
            (self.tls_out, self.tls_in)
        } else {
            (self.plain_out, self.plain_in)
        };
        if po < 0 || pi < 0 {
            self.slots[k].used = false;
            self.refuse(id, 502);
            return;
        }
        // The GET: `host`, then the request's fields unescaped.
        let mut meta = [0u8; FIELDS_MAX + AUTHORITY_MAX + 8];
        let mut w = ex::MetaWriter::new(&mut meta);
        w.put(b"host", host);
        let s = &self.slots[k];
        for (key, v) in ex::meta_fields(&s.fields[..s.fields_len]) {
            let key = &key[relay::ESC.len()..];
            if !framing(key) {
                w.put(key, v);
            }
        }
        let Some(ml) = w.finish() else {
            self.slots[k].used = false;
            self.refuse(id, 431);
            return;
        };
        let mut tb = [0u8; TARGET_MAX + 1];
        let mut to = Out::new(&mut tb);
        if !path.starts_with(b"/") {
            to.push(b'/');
        }
        to.put(path);
        let tn = to.len;
        self.hserial = self.hserial.wrapping_add(1);
        self.hid = ex::ExchangeId::from_u64(0x7072_7265_6c00_0000 | self.hserial as u64);
        let h = ex::RequestHead {
            id: self.hid,
            flags: 0,
            op: ex::op::CALL,
            verb: http::method::GET,
            target: &tb[..tn],
            meta: &meta[..ml],
            peer: &[],
            resp_credit: WINDOW,
            body: &[],
        };
        let Some(n) = ex::write_request_head::<http::Http>(&h, ex::PAYLOAD_MAX, &mut self.hout)
        else {
            self.slots[k].used = false;
            self.refuse(id, 414);
            return;
        };
        if let Err(rc) = self.hbox.hold(n) {
            self.latch(Err(rc));
            return;
        }
        self.hout_port = po;
        self.hin_port = pi;
        self.howed = 0;
        self.hdone = false;
        self.hin_at = 0;
        self.hin_end = 0;
        self.phase = P_ASK;
    }

    /// Place the control record held (a credit or an abort); false while
    /// it is held.
    fn flush_ctl(&mut self) -> bool {
        let sys = unsafe { &*self.syscalls };
        let rc = unsafe { self.cbox.flush(sys, self.ctl_port, &self.hctl) };
        self.latch(rc)
    }

    /// Place the GET, behind any control record owed on a leg.
    fn ask(&mut self) {
        if !self.flush_ctl() {
            return;
        }
        let sys = unsafe { &*self.syscalls };
        let rc = unsafe { self.hbox.flush(sys, self.hout_port, &self.hout) };
        if self.latch(rc) {
            self.phase = P_WAIT;
        }
    }

    /// Read the next record on the leg into `hin`: its length, or 0.
    fn leg_record(&mut self) -> usize {
        let sys = unsafe { &*self.syscalls };
        let ready = unsafe { (sys.channel_poll)(self.hin_port, POLL_IN) };
        if ready <= 0 || (ready as u32 & POLL_IN) == 0 {
            return 0;
        }
        let n = unsafe { (sys.channel_read)(self.hin_port, self.hin.as_mut_ptr(), ex::RECORD_MAX) };
        if n <= 0 {
            0
        } else {
            n as usize
        }
    }

    /// Wait for the origin's head, and answer it escaped.
    fn wait(&mut self) {
        for _ in 0..STEP_RECORDS {
            if self.outbox.holding() {
                return;
            }
            let n = self.leg_record();
            if n == 0 {
                return;
            }
            let id = self.slots[self.cur].id;
            let base = self.hin.as_ptr() as usize;
            let (flags, status, meta, body) = match ex::parse_response::<http::Http>(&self.hin[..n])
            {
                Ok(ex::Record::Head(h)) if h.id == self.hid => (
                    h.flags,
                    http::status_of(&h),
                    (h.meta.as_ptr() as usize - base, h.meta.len()),
                    (h.body.as_ptr() as usize - base, h.body.len()),
                ),
                Ok(ex::Record::Abort { id: i, .. }) if i == self.hid => {
                    self.hdone = true;
                    self.refuse(id, 502);
                    self.finish();
                    return;
                }
                Ok(ex::Record::Link { state }) if state == ex::link::DOWN => {
                    self.hdone = true;
                    self.refuse(id, 502);
                    self.finish();
                    return;
                }
                _ => continue,
            };
            self.hdone = flags & ex::flag::MORE == 0;
            if flags & ex::flag::RAISED != 0 || !(100..1000).contains(&status) {
                self.refuse(id, 502);
                self.finish();
                return;
            }
            // The escaped head, its meta rendered in place in `out`.
            let at = ex::response_body_at(0);
            let (src, out) = (&self.hin, &mut self.out);
            let m = &src[meta.0..meta.0 + meta.1];
            let mut w = ex::MetaWriter::new(&mut out[at..]);
            w.put(b"cache-control", b"no-store");
            let st = [
                b'0' + (status / 100) as u8,
                b'0' + (status / 10 % 10) as u8,
                b'0' + (status % 10) as u8,
            ];
            w.put(relay::STATUS, &st);
            if let Some(v) = ex::meta_get(m, b"content-length") {
                w.put(b"content-length", v);
            }
            let mut kb = [0u8; 255];
            kb[..relay::ESC.len()].copy_from_slice(relay::ESC);
            for (k, v) in ex::meta_fields(m) {
                let kn = relay::ESC.len() + k.len();
                if k.first() == Some(&b':') || kn > kb.len() {
                    continue;
                }
                kb[relay::ESC.len()..kn].copy_from_slice(k);
                w.put(&kb[..kn], v);
            }
            let rec = w.finish().and_then(|ml| {
                ex::seal_response_in_place::<http::Http>(
                    &id,
                    ex::flag::MORE,
                    ex::outcome::OK,
                    200,
                    ml,
                    0,
                    &mut self.out,
                )
            });
            let Some(len) = rec else {
                self.refuse(id, 502);
                self.finish();
                return;
            };
            self.send(len);
            self.hin_at = body.0;
            self.hin_end = body.0 + body.1;
            self.howed = body.1 as u64;
            self.phase = P_BODY;
            return;
        }
        self.spent = true;
    }

    /// The origin's body to the server, under its credit, a few records a
    /// step; the client granted more as each record is forwarded.
    fn body(&mut self) {
        let k = self.cur;
        let id = self.slots[k].id;
        for _ in 0..STEP_RECORDS {
            if self.outbox.holding() {
                return;
            }
            if self.hin_at < self.hin_end {
                let n = (self.hin_end - self.hin_at)
                    .min(ex::RECORD_MAX - ex::HDR)
                    .min(self.slots[k].credit.min(usize::MAX as u64) as usize);
                if n == 0 {
                    return;
                }
                let from = self.hin_at;
                self.out[ex::HDR..ex::HDR + n].copy_from_slice(&self.hin[from..from + n]);
                self.hin_at += n;
                self.slots[k].credit -= n as u64;
                let last = self.hdone && self.hin_at == self.hin_end;
                let flags = if last { 0 } else { ex::flag::MORE };
                let len = ex::seal_body(&id, flags, n, &mut self.out).unwrap_or(0);
                self.send(len);
                if last {
                    self.finish();
                    return;
                }
                continue;
            }
            if self.hdone {
                let len = ex::seal_body(&id, 0, 0, &mut self.out).unwrap_or(0);
                self.send(len);
                self.finish();
                return;
            }
            if self.howed >= STAGE && self.flush_ctl() {
                let c = ex::write_credit(&self.hid, self.howed as u32, &mut self.hctl).unwrap_or(0);
                self.ctl_port = self.hout_port;
                self.send_ctl(c);
                self.howed = 0;
            }
            let n = self.leg_record();
            if n == 0 {
                return;
            }
            let base = self.hin.as_ptr() as usize;
            match ex::parse_response::<http::Http>(&self.hin[..n]) {
                Ok(ex::Record::Body { id: i, flags, data }) if i == self.hid => {
                    self.hin_at = data.as_ptr() as usize - base;
                    self.hin_end = self.hin_at + data.len();
                    self.howed += data.len() as u64;
                    self.hdone = flags & ex::flag::MORE == 0;
                }
                Ok(ex::Record::Abort { id: i, .. }) if i == self.hid => {
                    self.hdone = true;
                    self.cut(id);
                    return;
                }
                Ok(ex::Record::Link { state }) if state == ex::link::DOWN => {
                    self.hdone = true;
                    self.cut(id);
                    return;
                }
                _ => {}
            }
        }
        self.spent = true;
    }

    /// The origin's body cut short: the server's exchange aborted.
    fn cut(&mut self, id: ex::ExchangeId) {
        let a = ex::write_abort(&id, ex::abort::FAILED, &mut self.out).unwrap_or(0);
        self.send(a);
        self.finish();
    }

    /// Serve: bounded work on the request at hand, then the next.
    fn run(&mut self) {
        for _ in 0..SLOTS + 1 {
            if self.outbox.holding() {
                return;
            }
            let before = self.phase;
            match self.phase {
                P_IDLE => self.start(),
                P_ASK => self.ask(),
                P_WAIT => self.wait(),
                P_BODY => {
                    self.body();
                    return;
                }
                _ => self.phase = P_IDLE,
            }
            if self.phase == before && before != P_IDLE {
                return;
            }
            if self.phase == P_IDLE && !self.slots.iter().any(|s| s.used) {
                return;
            }
        }
        self.spent = true;
    }
}

/// # Safety
/// Kernel module-ABI entry point: `state` is the loader-owned instance block
/// of `state_size` bytes and `syscalls` the kernel's syscall table.
#[cfg_attr(any(target_os = "none", target_arch = "wasm32"), no_mangle)]
#[cfg_attr(
    any(target_os = "none", target_arch = "wasm32"),
    link_section = ".text.module_new"
)]
#[allow(
    clippy::too_many_arguments,
    reason = "prism_relay's module_new is the kernel's fixed eight-argument entry point"
)]
pub unsafe extern "C" fn module_new(
    in_chan: i32,
    out_chan: i32,
    _ctrl_chan: i32,
    params: *const u8,
    params_len: usize,
    state: *mut u8,
    state_size: usize,
    syscalls: *const c_void,
) -> i32 {
    unsafe {
        if syscalls.is_null() {
            return -2;
        }
        if state.is_null() || state_size < STATE_SIZE {
            return -3;
        }
        ptr::write_bytes(state, 0, STATE_SIZE);
        let s = &mut *(state as *mut Relay);
        s.syscalls = syscalls as *const SyscallTable;
        s.req_in = in_chan;
        s.resp_out = out_chan;
        s.tls_out = dev_channel_port(&*s.syscalls, 1, 1);
        s.tls_in = dev_channel_port(&*s.syscalls, 0, 1);
        s.plain_out = dev_channel_port(&*s.syscalls, 1, 2);
        s.plain_in = dev_channel_port(&*s.syscalls, 0, 2);
        s.hout_port = -1;
        s.hin_port = -1;
        s.ctl_port = -1;
        s.hdone = true;
        if !params.is_null() && params_len >= 4 && *params == 0xFE && *params.add(1) == 0x01 {
            params_def::parse_tlv(s, params, params_len);
        } else {
            params_def::set_defaults(s);
        }
        if s.prefix_len == 0 {
            const DEFAULT_PREFIX: &[u8] = b"/.prism/relay";
            s.prefix[..DEFAULT_PREFIX.len()].copy_from_slice(DEFAULT_PREFIX);
            s.prefix_len = DEFAULT_PREFIX.len();
        }
        let raw = s.origins_raw;
        let mut o = Out::new(&mut s.origins);
        relay::push_origins(&raw[..s.origins_raw_len], &mut o);
        s.origins_len = if o.over { 0 } else { o.len };
        0
    }
}

/// # Safety
/// `state` is the block initialised by `module_new`.
#[cfg_attr(any(target_os = "none", target_arch = "wasm32"), no_mangle)]
#[cfg_attr(
    any(target_os = "none", target_arch = "wasm32"),
    link_section = ".text.module_step"
)]
pub unsafe extern "C" fn module_step(state: *mut c_void) -> StepReturn {
    if state.is_null() {
        return StepReturn::error(-1);
    }
    let s = unsafe { &mut *(state as *mut Relay) };
    if s.req_in < 0 || s.resp_out < 0 {
        return StepReturn::Done;
    }
    s.spent = false;
    // A record a port can never carry fails the step: holding it would wait
    // for a drain that cannot help.
    if !s.flush_out() {
        return if s.refused != 0 {
            StepReturn::error(s.refused)
        } else {
            StepReturn::Continue
        };
    }
    s.take_records();
    s.run();
    if s.habort && s.flush_ctl() {
        let n = ex::write_abort(&s.habort_id, ex::abort::PEER_GONE, &mut s.hctl).unwrap_or(0);
        s.ctl_port = s.habort_port;
        s.send_ctl(n);
        s.habort = false;
    }
    if s.refused != 0 {
        return StepReturn::error(s.refused);
    }
    let sys = unsafe { &*s.syscalls };
    // Records on a leg no exchange is reading (a closed exchange's tail)
    // are passed by.
    for port in [s.tls_in, s.plain_in] {
        let live = s.hin_port == port && s.phase != P_IDLE;
        while port >= 0 && !live && unsafe { (sys.channel_poll)(port, POLL_IN) } > 0 {
            if unsafe { (sys.channel_read)(port, s.hin.as_mut_ptr(), ex::RECORD_MAX) } <= 0 {
                break;
            }
        }
    }
    if s.spent {
        unsafe { dev_wake_self(sys) };
    }
    StepReturn::Continue
}
