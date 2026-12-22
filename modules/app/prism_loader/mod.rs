//! The loader (Prism app module): serves a
//! document's resource requests from what the graph grants.
//!
//! A request is an `exchange` CALL with no binding (verb 0) whose `target`
//! is a URL; the vocabulary of its meta fields and of the answer is
//! `modules/common/resource.rs`. The loader:
//!
//! 1. **Resolves** the URL against the request's `base`, removing dot
//!    segments (RFC 3986 §5.2).
//! 2. **Checks the grant.** A `file:` path must lie under one of `roots`;
//!    every symbolic link on the way below the root is read (`READLINK`, the
//!    provider never follows one for us) and resolved, and the result must
//!    still lie under a root. http(s) must be inside `origins` (the
//!    ceiling) and, when `allow` is given, inside it too (a run narrows,
//!    never widens). `data:` needs no grant.
//! 3. **Fetches** through the `fs` contract (`OPEN`, `STAT`, `READ`), or
//!    decodes the `data:` URL (Fetch's data: URL processor, base64 or
//!    percent-encoded), or asks an HTTP client over `exchange`'s HTTP
//!    binding (below).
//! 4. **Sniffs** the computed MIME type (WHATWG MIME Sniffing) from the
//!    first 1445 bytes, the type a `file:` URL's extension supplies, and
//!    the request's destination.
//! 5. **Answers** a HEAD with the type, the size and the resolved URL, then
//!    the body in BODY records, never past the requester's credit; or a
//!    typed error, marked `RAISED`.
//! 6. **Or has it decoded**: a request naming the type it wants in
//!    `accept` (an image's pixels, `VideoRaster` RGBA8) is not answered
//!    with the bytes. They go, with the sniffed `content-type` and the
//!    request's `accept`, as the body of a CALL on `decode` to the decoder
//!    the graph wires there, under the decoder's credit, and its answer on
//!    `decoded` is the requester's, passed on record by record (the same
//!    exchange id both ways; the requester's credit and abort go to the
//!    decoder). Unwired, such a request is refused `unsupported`.
//!
//! One exchange is served at a time; up to `SLOTS` more wait in order, and
//! one past them is answered `BUSY`. A step does bounded work: a few
//! records read, a few link reads, a few chunks moved. Every buffer is in
//! the instance state, sized here.
//!
//! A root is an absolute directory, or `asset://<name>`: one file of a
//! bundle (a browser's asset bank), which grants a `file:` URL whose last
//! segment is `<name>` and is read as that asset.
//!
//! # http(s)
//!
//! An http(s) URL is a GET on one of two legs the graph wires to an HTTP
//! client that dials the authority each request names (Wave's
//! `@http_client`): `https_out`/`https_in` through Fluxor `tls`,
//! `http_out`/`http_in` straight to the socket. A leg left unwired refuses
//! its scheme `unsupported`, never sends it down the other. The loader
//! speaks the HTTP binding on these edges only; the requester's edges stay
//! binding-free. As the reference browser does:
//!
//! - the URL is parsed as the URL Standard parses it (`\` as `/`, tabs and
//!   newlines dropped, the host lower-cased, the default port dropped from
//!   the origin) and its path and query percent-encoded on the wire; a host
//!   Prism cannot serialise as the standard does (IDNA, a percent-encoded
//!   or numeric host that is no dotted quad) is refused `unsupported`;
//! - `Accept` is the reference browser's for the destination, and no `Accept-Encoding`
//!   is sent, so the body comes as it is (one with a `Content-Encoding`
//!   past `identity` is refused);
//! - a 301, 302, 303, 307 or 308 with a `Location` is followed, at most 20
//!   times, each hop granted afresh (a hop outside the grant is `denied`);
//!   a `Location` that does not parse, or names no http(s) URL, is a
//!   network error;
//! - mixed content: from an `https:` base, an `http:` image, audio or video
//!   is upgraded to `https:` (the reference browser's display-content upgrade), and any
//!   other `http:` load is blocked as a network error;
//! - the type is the response's `Content-Type` (Fetch's "extract a MIME
//!   type"), sniffed with HTTP's flags: `X-Content-Type-Options: nosniff`,
//!   and Apache's default `text/plain` checked for binary; a style or
//!   script whose type is not CSS or JavaScript under `nosniff` is blocked;
//!   a style, script or font answered with a status that is not ok is a
//!   `not_found` (404, 410) or a network error; anything else keeps its
//!   body whatever its status, which the answer's `status` carries.
//!
//! What only a user agent can do exactly is refused `unsupported` and
//! logged with the URL: a response setting a cookie, one
//! asking for credentials (`WWW-Authenticate`, `Proxy-Authenticate`), a
//! URL carrying them, a document or object answered with a
//! `Content-Security-Policy` or a header the reference browser acts on in showing it
//! (`X-Frame-Options`, `Content-Disposition`, `Refresh`, `Link`,
//! `Content-Language`, `Default-Style`, `Cross-Origin-Embedder-Policy`),
//! any response with a `Cross-Origin-Resource-Policy` other than
//! `cross-origin`, and a redirect of a CORS request to another origin
//! than its document's when that document has an http(s) origin.
//!
//! CORS (Fetch): a request with `mode: cors` (and `credentials: include`
//! for `crossorigin="use-credentials"`), and every font's, to another
//! origin than its `base`'s sends `Origin` (`null` from a `file:`
//! document) and is a network error unless each answer, a redirect's too,
//! has one `Access-Control-Allow-Origin` that is `*` or that origin; with
//! credentials included, that origin and one
//! `Access-Control-Allow-Credentials: true`.
//!
//! # Through the page's own origin
//!
//! In a browser the legs are the page's `fetch()`, held to its same-origin
//! policy. With `relay` set (a path prefix), each GET goes to the leg's own
//! origin as `<relay>/<scheme>/<authority><path-and-query>`, naming no
//! `host`, its fields escaped (`x-prism-accept`, `x-prism-origin`); the
//! scenario's `prism_relay` asks the origin and answers escaped, and the
//! answer is read back to the origin's status and fields
//! (`modules/common/relay.rs`) before anything above acts on it. An answer
//! that is the relay's own is `denied` for a `403` (the relay's grant),
//! else a network error; one that is nobody's (no relay runs) is
//! `unavailable` with the error `relay`, which the front end names.
//!
//! Params: `roots` (absolute paths, comma-separated; none grants no file),
//! `origins` (`scheme://host[:port]` or a URL, which grants its origin,
//! comma-separated, or `*` for any: the ceiling), `allow` (the run's
//! narrowing, as `origins`; absent: the ceiling, given: the intersection),
//! `max_bytes`, `relay`.

#![cfg_attr(any(target_os = "none", target_arch = "wasm32"), no_std)]

use core::ffi::c_void;
use core::ptr;

use abi::contracts::exchange as ex;
use abi::contracts::exchange_http as http;
use abi::contracts::storage::fs;
use abi::kernel_abi::answer;
use abi::SyscallTable;
use fluxor_abi as abi;

use fluxor_rt::*;

#[path = "../../common/resource.rs"]
pub mod resource;

#[path = "../../common/relay.rs"]
pub mod relay;

use resource::{capability, dest, error, meta, scheme, DataReader, DataUrl, Out};

/// Requests held waiting, the one being served among them.
const SLOTS: usize = 3;
/// The longest URL a request may name (a `data:` URL is one), and the
/// longest it resolves to.
const TARGET_MAX: usize = 7680;
const BASE_MAX: usize = 1024;
const PATH_MAX: usize = 1024;
const LINK_MAX: usize = 1024;
const ROOTS_BYTES: usize = 1024;
const MAX_ROOTS: usize = 8;
const ORIGINS_BYTES: usize = 1024;
/// The longest `relay` path prefix.
const RELAY_MAX: usize = 64;
const SUPPLIED_MAX: usize = 256;
/// The longest `accept` a request may name.
const ACCEPT_MAX: usize = 128;
/// Handler legs, and the bytes of the types bound to each.
const LEGS: usize = 2;
const TYPES_BYTES: usize = 256;
/// An answer record: its meta (the resolved URL at most `TARGET_MAX`) and
/// as much body as fits, or a decoder's record passed on whole.
const OUT_BYTES: usize = ex::RECORD_MAX;
/// Records taken a step.
const STEP_RECORDS: usize = 8;
/// Body records sent a step.
const STEP_CHUNKS: usize = 4;
/// Links read a step.
const STEP_LINKS: usize = 8;
/// Symbolic links followed for one request before it is refused as a loop.
const HOPS: u8 = 8;
const DEFAULT_MAX_BYTES: u32 = 16 << 20;
/// Redirects followed before a fetch is a network error (Fetch).
const REDIRECTS: u8 = 20;
/// The body bytes an HTTP client is granted at a time: what one record
/// staged in `hin` holds.
const HTTP_STAGE: u32 = (ex::RECORD_MAX - ex::HDR - 1024) as u32;
/// The longest authority an HTTP client dials, and the longest `Location`
/// or field the loader reads.
const AUTHORITY_MAX: usize = 255;
/// A body whose length the response does not give.
const UNKNOWN: u64 = u64::MAX;

const P_IDLE: u8 = 0;
/// Reading the links below the root.
const P_WALK: u8 = 1;
const P_OPEN: u8 = 2;
const P_STAT: u8 = 3;
/// Reading the header that sniffing reads.
const P_HEADER: u8 = 4;
/// The answer's HEAD is due.
const P_HEAD: u8 = 5;
const P_BODY: u8 = 6;
/// The bytes go to the decoder, its answer to the requester.
const P_RELAY: u8 = 7;
/// The GET is due on the leg.
const P_HTTP_ASK: u8 = 8;
/// Waiting for the response's head.
const P_HTTP_WAIT: u8 = 9;

#[derive(Clone, Copy)]
struct Slot {
    used: bool,
    /// Arrival order: the oldest is served first.
    seq: u32,
    id: ex::ExchangeId,
    /// Response-body bytes the requester takes.
    credit: u64,
    dest: u8,
    /// Fetch's mode: 0 not `cors`, 1 `cors`, 2 `cors` with credentials
    /// `include`.
    cors: u8,
    target_len: usize,
    base_len: usize,
    accept_len: usize,
    target: [u8; TARGET_MAX],
    base: [u8; BASE_MAX],
    accept: [u8; ACCEPT_MAX],
}

#[repr(C)]
struct Loader {
    syscalls: *const SyscallTable,
    req_in: i32,
    resp_out: i32,
    /// A step's budget (records, chunks, links) ran out with work left:
    /// the next step goes on at once (records left unread wake nothing).
    spent: bool,
    roots: [u8; ROOTS_BYTES],
    /// Each root's `(start, end)` in `roots`.
    root_at: [(u16, u16); MAX_ROOTS],
    nroots: usize,
    origins: [u8; ORIGINS_BYTES],
    origins_len: usize,
    /// The run's narrowing of `origins`, when `allow` is given.
    allow: [u8; ORIGINS_BYTES],
    allow_len: usize,
    allow_set: bool,
    /// The path prefix on the leg's own origin every http(s) request goes
    /// through (`relay`); empty: each leg dials the authority named.
    relay: [u8; RELAY_MAX],
    relay_len: usize,
    max_bytes: u32,
    /// The params' raw lists while they arrive (in `scratch`, `link` and
    /// `path`).
    roots_raw_len: usize,
    origins_raw_len: usize,
    allow_raw_len: usize,

    slots: [Slot; SLOTS],
    next_seq: u32,

    /// The request being served: its slot, and where it is.
    phase: u8,
    cur: usize,
    kind: u8,
    url: [u8; TARGET_MAX],
    url_len: usize,
    path: [u8; PATH_MAX],
    path_len: usize,
    /// The end of the path's prefix whose links are read.
    walk: usize,
    hops: u8,
    link: [u8; LINK_MAX + 2],
    scratch: [u8; PATH_MAX * 2],
    file: i32,
    data: DataUrl,
    reader: DataReader,
    /// The body's length, and what of it has gone.
    total: u64,
    sent: u64,
    header: [u8; resource::SNIFF_LEN],
    header_len: usize,
    header_sent: usize,

    /// A request record read but not yet taken (it needs the outbox).
    rin: [u8; ex::RECORD_MAX],
    held_len: usize,
    out: [u8; OUT_BYTES],
    outbox: ExchangeOutbox,

    /// `decode` (out[1]) and `decoded` (in[1]): the decoder a request
    /// naming `accept` is relayed to (negative: unwired). Its request
    /// records, the request-body credit it has granted, and an abort owed
    /// to it.
    dec_out: i32,
    dec_in: i32,
    dout: [u8; ex::RECORD_MAX],
    dbox: ExchangeOutbox,
    dcredit: u64,
    dec_abort: bool,
    dec_abort_id: ex::ExchangeId,
    /// The handler legs a request naming `accept` is routed among by its
    /// type: `decode`/`decoded` (index 1) and
    /// `handle`/`handled` (index 4), each with the MIME types bound to it
    /// (`decode_types`, `handle_types`); `dec_out`/`dec_in` are the leg
    /// the request at hand went to.
    leg_out: [i32; LEGS],
    leg_in: [i32; LEGS],
    leg_types: [[u8; TYPES_BYTES]; LEGS],
    leg_types_len: [usize; LEGS],

    /// The HTTP client's legs (`https_out`/`https_in` at index 2,
    /// `http_out`/`http_in` at 3; negative: unwired), and the one the
    /// request at hand is on.
    tls_out: i32,
    tls_in: i32,
    plain_out: i32,
    plain_in: i32,
    hout_port: i32,
    hin_port: i32,
    /// Its request records, and the record read from it: the body bytes
    /// still to take are `hin[hin_at..hin_end]`.
    hout: [u8; ex::RECORD_MAX],
    hbox: ExchangeOutbox,
    hin: [u8; ex::RECORD_MAX],
    hin_at: usize,
    hin_end: usize,
    /// The exchange's id towards the client (one a hop), the body credit
    /// granted it and not yet used, whether its body has ended, and an
    /// abort owed it.
    hid: ex::ExchangeId,
    hserial: u16,
    hcredit: u64,
    hdone: bool,
    habort: bool,
    habort_id: ex::ExchangeId,
    habort_port: i32,
    redirects: u8,
    /// A CORS request gone to another origin than its document's (Fetch's
    /// response tainting `cors`), and the origin it sends (`null` for a
    /// document with no http(s) origin).
    hcors: bool,
    horigin: [u8; AUTHORITY_MAX + 16],
    horigin_len: usize,
    /// The response's status, its `Content-Type` as a MIME type, and the
    /// sniffing flags its fields set.
    status: u16,
    htype: [u8; SUPPLIED_MAX],
    htype_len: usize,
    hflags: u8,
    /// Body bytes taken from the client.
    hrecv: u64,
    /// A credit or an abort for the client, and the port it goes on.
    hctl: [u8; 32],
    cbox: ExchangeOutbox,
    ctl_port: i32,
    /// The answer a record a port can never carry was refused with, 0 while
    /// none was: the step that met it fails.
    refused: i32,
}

const STATE_SIZE: usize = core::mem::size_of::<Loader>();
fluxor_rt::module_facts! { state: Loader }

mod params_def {
    use super::p_u32;
    use super::Loader;

    fluxor_rt::define_params! {
        Loader;

        // Both chunked (`str_chunked`): a list past one parameter entry
        // arrives as several, appended here and read once all have come.
        1, roots, str_chunked, 0
            => |s, d, len| {
                let at = s.roots_raw_len;
                let n = len.min(s.scratch.len() - at);
                core::ptr::copy_nonoverlapping(d, s.scratch.as_mut_ptr().add(at), n);
                s.roots_raw_len = at + n;
            };
        2, origins, str_chunked, 0
            => |s, d, len| {
                let at = s.origins_raw_len;
                let n = len.min(s.link.len() - at);
                core::ptr::copy_nonoverlapping(d, s.link.as_mut_ptr().add(at), n);
                s.origins_raw_len = at + n;
            };
        3, max_bytes, u32, 16777216
            => |s, d, len| { s.max_bytes = p_u32(d, len, 0, super::DEFAULT_MAX_BYTES); };
        4, allow, str_chunked, 0
            => |s, d, len| {
                let at = s.allow_raw_len;
                let n = len.min(s.path.len() - at);
                core::ptr::copy_nonoverlapping(d, s.path.as_mut_ptr().add(at), n);
                s.allow_raw_len = at + n;
                s.allow_set = true;
            };
        5, decode_types, str, 0
            => |s, d, len| {
                let n = len.min(super::TYPES_BYTES);
                core::ptr::copy_nonoverlapping(d, s.leg_types[0].as_mut_ptr(), n);
                s.leg_types_len[0] = n;
            };
        6, handle_types, str, 0
            => |s, d, len| {
                let n = len.min(super::TYPES_BYTES);
                core::ptr::copy_nonoverlapping(d, s.leg_types[1].as_mut_ptr(), n);
                s.leg_types_len[1] = n;
            };
        7, relay, str, 0
            => |s, d, len| {
                let n = len.min(super::RELAY_MAX);
                core::ptr::copy_nonoverlapping(d, s.relay.as_mut_ptr(), n);
                s.relay_len = n;
            };
    }
}

impl Loader {
    fn sys(&self) -> &SyscallTable {
        unsafe { &*self.syscalls }
    }

    fn log(&self, msg: &[u8]) {
        unsafe { dev_log(self.sys(), 3, msg.as_ptr(), msg.len()) };
    }

    // --- Grants --------------------------------------------------------------

    /// Each root absolute, without a trailing `/` (but `/` itself), dot
    /// segments removed. A relative root grants nothing: the loader cannot
    /// know what it is relative to.
    fn set_roots(&mut self, v: &[u8]) {
        self.nroots = 0;
        let mut at = 0usize;
        for r in v.split(|&c| c == b',').map(resource::trim) {
            if r.is_empty() || self.nroots >= MAX_ROOTS {
                continue;
            }
            if r.starts_with(b"asset://") {
                let r = r.strip_suffix(b"/").unwrap_or(r);
                if at + r.len() > ROOTS_BYTES {
                    continue;
                }
                self.roots[at..at + r.len()].copy_from_slice(r);
                self.root_at[self.nroots] = (at as u16, (at + r.len()) as u16);
                self.nroots += 1;
                at += r.len();
                continue;
            }
            if !r.starts_with(b"/") {
                self.log(b"[prism_loader] a root must be an absolute path; ignored");
                continue;
            }
            let mut o = Out::new(&mut self.roots[at..]);
            resource::normalize(r, &mut o);
            if o.over {
                continue;
            }
            let mut n = o.len;
            while n > 1 && self.roots[at + n - 1] == b'/' {
                n -= 1;
            }
            self.root_at[self.nroots] = (at as u16, (at + n) as u16);
            self.nroots += 1;
            at += n;
        }
    }

    /// Lower-cased, each cut to its origin (a URL grants its own),
    /// comma-separated, into `allow` when `narrowing`, else `origins`.
    fn set_origins(&mut self, v: &[u8], narrowing: bool) {
        let mut o = Out::new(if narrowing {
            &mut self.allow
        } else {
            &mut self.origins
        });
        relay::push_origins(v, &mut o);
        let n = if o.over { 0 } else { o.len };
        if narrowing {
            self.allow_len = n;
        } else {
            self.origins_len = n;
        }
    }

    fn root(&self, i: usize) -> &[u8] {
        let (a, b) = self.root_at[i];
        &self.roots[a as usize..b as usize]
    }

    /// The end of the root `path` lies under (its length in `path`, 0 for
    /// `/`), when it lies under one.
    fn root_end(&self, path: &[u8]) -> Option<usize> {
        (0..self.nroots)
            .map(|i| self.root(i))
            .filter(|r| !r.starts_with(b"asset://") && resource::under(path, r))
            .map(|r| if r == b"/" { 0 } else { r.len() })
            .max()
    }

    /// The asset root granting `path`: one whose name is the path's last
    /// segment.
    fn asset_root(&self, path: &[u8]) -> Option<usize> {
        let name = &path[path.iter().rposition(|&c| c == b'/').map_or(0, |i| i + 1)..];
        (0..self.nroots).find(|&i| self.root(i).strip_prefix(b"asset://") == Some(name))
    }

    /// Inside the ceiling (`origins`, where `*` is any origin) and, when a
    /// run narrowed it, inside `allow` too.
    fn origin_granted(&self, origin: &[u8]) -> bool {
        relay::granted(&self.origins[..self.origins_len], origin)
            && (!self.allow_set || relay::granted(&self.allow[..self.allow_len], origin))
    }

    // --- Requests ------------------------------------------------------------

    /// Read request records, a bounded number a step. A record that needs
    /// the outbox while it holds an answer stays read for a later step.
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
        let parsed = ex::parse_request::<ex::Plain>(&self.rin[..len]);
        let rec = match parsed {
            Ok(r) => r,
            Err(_) => {
                // A HEAD that breaks the records' rules (a verb, a
                // binding's flag): refused, when its id can be read.
                if ex::record_kind(&self.rin[..len]) == Some(ex::kind::HEAD) {
                    if self.outbox.holding() {
                        return false;
                    }
                    if let Some(id) = ex::record_id(&self.rin[..len]) {
                        self.answer_error(id, ex::outcome::REFUSED, error::MALFORMED, None, false);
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
                let (id, op, flags, credit) = (h.id, h.op, h.flags, h.resp_credit);
                let target_len = h.target.len();
                let base = ex::meta_get(h.meta, meta::BASE).unwrap_or(&[]);
                let base_len = base.len();
                let accept = ex::meta_get(h.meta, ex::META_ACCEPT).unwrap_or(&[]);
                let d = dest::parse(ex::meta_get(h.meta, meta::DESTINATION).unwrap_or(&[]));
                // A font is fetched under CORS whatever the request says.
                let is = |k: &[u8], v: &[u8]| ex::meta_get(h.meta, k).is_some_and(|x| x == v);
                let cors = if is(meta::MODE, b"cors") || d == dest::FONT {
                    1 + is(meta::CREDENTIALS, b"include") as u8
                } else {
                    0
                };
                if op != ex::op::CALL {
                    self.answer_error(id, ex::outcome::REFUSED, error::UNSUPPORTED, None, false);
                    return true;
                }
                if flags & ex::flag::MORE != 0 || !h.body.is_empty() {
                    self.answer_error(id, ex::outcome::REFUSED, error::MALFORMED, None, false);
                    return true;
                }
                if target_len > TARGET_MAX || base_len > BASE_MAX || accept.len() > ACCEPT_MAX {
                    self.answer_error(id, ex::outcome::TOO_LARGE, error::TOO_LARGE, None, false);
                    return true;
                }
                let Some(k) = self.slots.iter().position(|s| !s.used) else {
                    let n = ex::write_refusal(&id, ex::outcome::BUSY, &mut self.out).unwrap_or(0);
                    self.send(n);
                    return true;
                };
                // Copy out of `rin` through raw parts: `h` borrows it.
                let t_at = h.target.as_ptr();
                let b_at = base.as_ptr();
                let (a_at, accept_len) = (accept.as_ptr(), accept.len());
                let seq = self.next_seq;
                self.next_seq = self.next_seq.wrapping_add(1);
                let s = &mut self.slots[k];
                s.used = true;
                s.seq = seq;
                s.id = id;
                s.credit = credit as u64;
                s.dest = d;
                s.cors = cors;
                s.target_len = target_len;
                s.base_len = base_len;
                s.accept_len = accept_len;
                unsafe {
                    ptr::copy_nonoverlapping(t_at, s.target.as_mut_ptr(), target_len);
                    ptr::copy_nonoverlapping(b_at, s.base.as_mut_ptr(), base_len);
                    ptr::copy_nonoverlapping(a_at, s.accept.as_mut_ptr(), accept_len);
                }
            }
            ex::Record::Credit { id, bytes } => {
                if let Some(k) = self.find(&id) {
                    self.slots[k].credit += bytes as u64;
                }
            }
            ex::Record::Abort { id, .. } => {
                if let Some(k) = self.find(&id) {
                    if self.phase == P_RELAY && self.cur == k {
                        // The decoder's work is no longer wanted either.
                        self.dec_abort = true;
                        self.dec_abort_id = id;
                    }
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

    // --- Answers -------------------------------------------------------------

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

    /// Offer the `len`-byte record in `out` to the requester: placed now,
    /// or held for the next step. Nothing is sent once a record was refused.
    fn send(&mut self, len: usize) {
        if len == 0 || self.refused != 0 {
            return;
        }
        let sys = unsafe { &*self.syscalls };
        let rc = unsafe { self.outbox.send(sys, self.resp_out, &self.out, len) };
        self.latch(rc);
    }

    /// Place the record held for the requester; false while it is held.
    fn flush_out(&mut self) -> bool {
        let sys = unsafe { &*self.syscalls };
        let rc = unsafe { self.outbox.flush(sys, self.resp_out, &self.out) };
        self.latch(rc)
    }

    /// Offer the `len`-byte record in `dout` to the decoder: true when it is
    /// taken, placed now or held for the next step.
    fn send_dec(&mut self, len: usize) -> bool {
        if len == 0 || self.refused != 0 {
            return false;
        }
        let sys = unsafe { &*self.syscalls };
        let rc = unsafe { self.dbox.send(sys, self.dec_out, &self.dout, len) };
        self.latch(rc.map(|_| true))
    }

    /// Place the record held for the decoder; false while it is held.
    fn flush_dec(&mut self) -> bool {
        let sys = unsafe { &*self.syscalls };
        let rc = unsafe { self.dbox.flush(sys, self.dec_out, &self.dout) };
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

    /// Answer `id` with an error HEAD, `RAISED`. With `url`, the resolved
    /// URL goes in its meta.
    fn answer_error(
        &mut self,
        id: ex::ExchangeId,
        outcome: u8,
        err: &[u8],
        cap: Option<&[u8]>,
        url: bool,
    ) {
        let meta_at = ex::response_body_at(0);
        let (url_buf, url_len) = (&self.url, self.url_len);
        let mut w = ex::MetaWriter::new(&mut self.out[meta_at..]);
        if url && url_len > 0 {
            w.put(meta::URL, &url_buf[..url_len]);
        }
        w.put(meta::ERROR, err);
        if let Some(c) = cap {
            w.put(meta::CAPABILITY, c);
        }
        let Some(meta_len) = w.finish() else {
            return;
        };
        let n = ex::seal_response_in_place::<ex::Plain>(
            &id,
            ex::flag::RAISED,
            outcome,
            0,
            meta_len,
            0,
            &mut self.out,
        )
        .unwrap_or(0);
        self.send(n);
    }

    /// End the request being served with an error.
    fn fail(&mut self, outcome: u8, err: &[u8], cap: Option<&[u8]>) {
        let id = self.slots[self.cur].id;
        self.answer_error(id, outcome, err, cap, self.kind != scheme::DATA);
        self.finish();
    }

    fn finish(&mut self) {
        self.close();
        self.slots[self.cur].used = false;
        self.phase = P_IDLE;
    }

    fn close(&mut self) {
        if self.phase == P_HTTP_ASK {
            // The GET never left: it is not owed.
            self.hbox = ExchangeOutbox::new();
        }
        if matches!(
            self.phase,
            P_HTTP_WAIT | P_HEADER | P_HEAD | P_BODY | P_RELAY
        ) && self.is_http()
            && !self.hdone
        {
            // The client's exchange is not wanted any more.
            self.habort = true;
            self.habort_id = self.hid;
            self.habort_port = self.hout_port;
            self.hdone = true;
        }
        if self.file >= 0 {
            let sys = self.sys();
            unsafe {
                (sys.provider_call)(self.file, fs::CLOSE, ptr::null_mut(), 0, ptr::null_mut(), 0)
            };
        }
        self.file = -1;
    }

    // --- Serving -------------------------------------------------------------

    /// Start the oldest waiting request.
    fn start(&mut self) {
        let Some(k) = (0..SLOTS)
            .filter(|&k| self.slots[k].used)
            .min_by_key(|&k| self.slots[k].seq.wrapping_sub(self.next_seq))
        else {
            return;
        };
        self.cur = k;
        self.hops = 0;
        self.file = -1;
        self.total = 0;
        self.sent = 0;
        self.header_len = 0;
        self.header_sent = 0;
        self.kind = scheme::OTHER;
        self.url_len = 0;

        self.redirects = 0;
        self.hcors = false;
        self.hdone = true;
        let s = &mut self.slots[k];
        // The URL parser's own work first (tabs, newlines, `\\`).
        s.base_len = resource::url_preprocess(&mut s.base, s.base_len, b"");
        let bs = resource::split(&s.base[..s.base_len]).scheme.unwrap_or(&[]);
        let mut sb = [0u8; 8];
        let sn = bs.len().min(sb.len());
        sb[..sn].copy_from_slice(&bs[..sn]);
        s.target_len = resource::url_preprocess(&mut s.target, s.target_len, &sb[..sn]);
        let s = &self.slots[k];
        let mut o = Out::new(&mut self.url);
        let r = resource::resolve(&s.base[..s.base_len], &s.target[..s.target_len], &mut o);
        let n = o.len;
        match r {
            Ok(()) => self.url_len = n,
            Err(resource::UrlError::TooLong) => {
                self.fail(ex::outcome::TOO_LARGE, error::TOO_LARGE, None);
                return;
            }
            Err(resource::UrlError::Malformed) => {
                self.fail(ex::outcome::REFUSED, error::MALFORMED, None);
                return;
            }
        }
        let url = &self.url[..self.url_len];
        self.kind = resource::split(url)
            .scheme
            .map_or(scheme::OTHER, resource::scheme_kind);
        match self.kind {
            scheme::DATA => {
                let Some(d) = DataUrl::parse(url) else {
                    self.fail(ex::outcome::REFUSED, error::MALFORMED, None);
                    return;
                };
                if d.len as u64 > self.max_bytes as u64 {
                    self.fail(ex::outcome::TOO_LARGE, error::TOO_LARGE, None);
                    return;
                }
                self.data = d;
                self.reader = d.reader();
                self.total = d.len as u64;
                let want = d.len.min(resource::SNIFF_LEN);
                self.header_len = self.reader.read(url, &mut self.header[..want]);
                self.phase = P_HEAD;
            }
            scheme::FILE => {
                if self.nroots == 0 {
                    self.fail(
                        ex::outcome::DENIED,
                        error::DENIED,
                        Some(capability::FILESYSTEM),
                    );
                    return;
                }
                let mut o = Out::new(&mut self.path);
                let r = resource::file_path(url, &mut o);
                let n = o.len;
                match r {
                    Ok(()) => self.path_len = n,
                    Err(resource::PathError::Remote) => {
                        self.fail(ex::outcome::REFUSED, error::UNSUPPORTED, None);
                        return;
                    }
                    Err(resource::PathError::Escapes) => {
                        self.fail(
                            ex::outcome::DENIED,
                            error::DENIED,
                            Some(capability::FILESYSTEM),
                        );
                        return;
                    }
                    Err(resource::PathError::TooLong) => {
                        self.fail(ex::outcome::TOO_LARGE, error::TOO_LARGE, None);
                        return;
                    }
                }
                if let Some(i) = self.asset_root(&self.path[..self.path_len]) {
                    // One asset: read as itself, with no links to walk.
                    let (a, b) = self.root_at[i];
                    let n = (b - a) as usize;
                    self.path[..n].copy_from_slice(&self.roots[a as usize..b as usize]);
                    self.path_len = n;
                    self.phase = P_OPEN;
                    return;
                }
                match self.root_end(&self.path[..self.path_len]) {
                    Some(end) => {
                        self.walk = end;
                        self.phase = P_WALK;
                    }
                    None => {
                        self.fail(
                            ex::outcome::DENIED,
                            error::DENIED,
                            Some(capability::FILESYSTEM),
                        );
                    }
                }
            }
            scheme::ASSET if url.starts_with(b"asset://") => {
                // A graph asset's URL (what a page read from an asset
                // names): read as it is where an asset root holds it, the
                // `fs` provider keeping it inside its asset.
                let n = self.url_len.min(self.path.len());
                self.path[..n].copy_from_slice(&self.url[..n]);
                self.path_len = n;
                let held = (0..self.nroots).any(|i| {
                    let r = self.root(i);
                    r.starts_with(b"asset://") && resource::under(&self.url[..self.url_len], r)
                });
                if held && n == self.url_len {
                    self.phase = P_OPEN;
                } else if let Some(i) = self.asset_root(&self.url[..self.url_len]) {
                    let (a, b) = self.root_at[i];
                    let n = (b - a) as usize;
                    self.path[..n].copy_from_slice(&self.roots[a as usize..b as usize]);
                    self.path_len = n;
                    self.phase = P_OPEN;
                } else {
                    self.fail(
                        ex::outcome::DENIED,
                        error::DENIED,
                        Some(capability::FILESYSTEM),
                    );
                }
            }
            scheme::HTTP | scheme::HTTPS => self.http_start(),
            _ => self.fail(ex::outcome::REFUSED, error::UNSUPPORTED, None),
        }
    }

    /// Log that no handler is bound for type `ess`.
    fn log_type(&self, ess: &[u8]) {
        let mut m = [0u8; 200];
        let mut o = Out::new(&mut m);
        o.put(b"[prism_loader] no handler is bound for `");
        o.put(&ess[..ess.len().min(100)]);
        o.put(b"`");
        let n = o.len;
        self.log(&m[..n]);
    }

    // --- http(s) -------------------------------------------------------------

    fn is_http(&self) -> bool {
        matches!(self.kind, scheme::HTTP | scheme::HTTPS)
    }

    /// Log `why`, the URL at hand named.
    fn log_url(&self, why: &[u8]) {
        let mut m = [0u8; 400];
        let mut o = Out::new(&mut m);
        o.put(b"[prism_loader] `");
        o.put(&self.url[..self.url_len.min(200)]);
        o.put(b"`: ");
        o.put(why);
        let n = o.len;
        self.log(&m[..n]);
    }

    /// Refuse the URL at hand: what only a user agent does exactly.
    fn refuse_ua(&mut self, why: &[u8]) {
        self.log_url(why);
        self.fail(ex::outcome::REFUSED, error::UNSUPPORTED, None);
    }

    /// A network error, as Fetch returns one.
    fn network(&mut self, why: &[u8]) {
        self.log_url(why);
        self.fail(ex::outcome::UNAVAILABLE, error::NETWORK, None);
    }

    /// Ask the client for the http(s) URL at hand (`url`): mixed content,
    /// the grant, then a GET on the scheme's leg.
    fn http_start(&mut self) {
        let k = self.cur;
        let d = self.slots[k].dest;
        let s = &self.slots[k];
        let base_https = resource::split(&s.base[..s.base_len])
            .scheme
            .is_some_and(|b| resource::scheme_kind(b) == scheme::HTTPS);
        if base_https && self.kind == scheme::HTTP {
            // Mixed content (Mixed Content §4): from a secure document, a
            // localhost URL is trustworthy; an image, audio or video is
            // upgraded; anything else is blocked.
            let host = resource::split(&self.url[..self.url_len])
                .authority
                .unwrap_or(&[]);
            let host = &host[..host.iter().rposition(|&b| b == b':').unwrap_or(host.len())];
            let local = resource::eq_ci(host, b"localhost")
                || (host.len() > 10 && resource::eq_ci(&host[host.len() - 10..], b".localhost"))
                || host.starts_with(b"127.");
            if !local {
                if !matches!(d, dest::IMAGE | dest::AUDIO | dest::VIDEO) {
                    self.network(
                        b"blocked as mixed content (an http: load from an https: document)",
                    );
                    return;
                }
                if host.last().is_some_and(|b| b.is_ascii_digit()) {
                    self.refuse_ua(
                        b"mixed content to an IP address, which the browser does not upgrade",
                    );
                    return;
                }
                // `https:`, and a port of 80 dropped.
                let mut o = Out::new(&mut self.hout);
                o.put(b"https:");
                let rest = &self.url[5..self.url_len];
                let a_end = 2 + rest[2..]
                    .iter()
                    .position(|&b| b == b'/' || b == b'?')
                    .unwrap_or(rest.len() - 2);
                let auth = &rest[..a_end];
                o.put(auth.strip_suffix(b":80").unwrap_or(auth));
                o.put(&rest[a_end..]);
                let (n, over) = (o.len, o.over);
                if over || n > TARGET_MAX {
                    self.fail(ex::outcome::TOO_LARGE, error::TOO_LARGE, None);
                    return;
                }
                self.url[..n].copy_from_slice(&self.hout[..n]);
                self.url_len = n;
                self.kind = scheme::HTTPS;
            }
        }
        let mut ob = [0u8; AUTHORITY_MAX + 16];
        let mut db = [0u8; AUTHORITY_MAX + 8];
        let mut oo = Out::new(&mut ob);
        let mut dd = Out::new(&mut db);
        let r = resource::http_authority(&self.url[..self.url_len], &mut oo, &mut dd);
        let (on, dn) = (oo.len, dd.len);
        let port = match r {
            Ok(p) => p,
            Err(resource::HttpUrlError::Malformed) => {
                self.fail(ex::outcome::REFUSED, error::MALFORMED, None);
                return;
            }
            Err(resource::HttpUrlError::Unsupported) => {
                self.refuse_ua(b"a host Prism cannot serialise as the URL Standard does (IDNA, a numeric or percent-encoded host), or credentials in the URL");
                return;
            }
        };
        // The URL as the URL Standard serialises it: the origin (host
        // lower-cased, the default port dropped), then the path and query.
        let rest = resource::split(&self.url[..self.url_len])
            .authority
            .map_or(0, |a| {
                a.as_ptr() as usize + a.len() - self.url.as_ptr() as usize
            });
        let mut o = Out::new(&mut self.hout);
        o.put(&ob[..on]);
        o.put(&self.url[rest..self.url_len]);
        let (n, over) = (o.len, o.over);
        if over || n > TARGET_MAX {
            self.fail(ex::outcome::TOO_LARGE, error::TOO_LARGE, None);
            return;
        }
        self.url[..n].copy_from_slice(&self.hout[..n]);
        self.url_len = n;
        if !self.origin_granted(&ob[..on]) {
            self.fail(ex::outcome::DENIED, error::DENIED, Some(capability::HTTP));
            return;
        }
        // CORS (Fetch): a request in mode `cors` to another origin than
        // its document's carries `Origin` and needs the answer's
        // `Access-Control-Allow-Origin` (`http_head`); a `file:` document's
        // origin is opaque, sent as `null`.
        if self.slots[k].cors != 0 {
            let s = &self.slots[k];
            let mut bo = Out::new(&mut self.horigin);
            let mut sink = [0u8; AUTHORITY_MAX + 8];
            let mut so = Out::new(&mut sink);
            let real = resource::http_authority(&s.base[..s.base_len], &mut bo, &mut so).is_ok();
            let n = bo.len;
            self.hcors |= !real || self.horigin[..n] != ob[..on];
            if real && self.hcors && self.redirects > 0 {
                // Its origin may turn `null` on the way (Fetch's tainted
                // origin), which the reference browser has not been seen to do.
                self.refuse_ua(b"a redirect of a CORS request to another origin than its document's (fetched over http(s))");
                return;
            }
            if !real {
                self.horigin[..4].copy_from_slice(b"null");
            }
            self.horigin_len = if real { n } else { 4 };
        }
        let https = self.kind == scheme::HTTPS;
        let (po, pi) = if https {
            (self.tls_out, self.tls_in)
        } else {
            (self.plain_out, self.plain_in)
        };
        if po < 0 || pi < 0 {
            if https {
                self.refuse_ua(b"no HTTP client is wired to `https_out`");
            } else {
                self.refuse_ua(b"no HTTP client is wired to `http_out`");
            }
            return;
        }
        self.hout_port = po;
        self.hin_port = pi;
        // The authority dialled, and sent as `Host`: port 80 left out on
        // the plain leg, whose client's default it is, as the reference browser leaves
        // it out; on the TLS leg the client needs it written.
        let host = if !https && port == 80 {
            &db[..dn - 3]
        } else {
            &db[..dn]
        };
        // The reference browser's `Accept` for the destination, a line each (no table of
        // pointers: a module is loaded with no relocation).
        const ACCEPTS: &[u8] = b"text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8\n\
            image/avif,image/webp,image/png,image/svg+xml,image/*;q=0.8,*/*;q=0.5\n\
            text/css,*/*;q=0.1\n\
            audio/webm,audio/ogg,audio/wav,audio/*;q=0.9,application/ogg;q=0.7,video/*;q=0.6,*/*;q=0.5\n\
            application/font-woff2;q=1.0,application/font-woff;q=0.9,*/*;q=0.8\n\
            */*";
        // (An `<object>`'s or `<embed>`'s is `*/*`, the reference browser.)
        let line = if d == dest::DOCUMENT {
            0
        } else if d == dest::IMAGE {
            1
        } else if d == dest::STYLE {
            2
        } else if matches!(d, dest::AUDIO | dest::VIDEO) {
            3
        } else if d == dest::FONT {
            4
        } else {
            5
        };
        let accept = resource::nth_line(ACCEPTS, line);
        let relayed = self.relay_len > 0;
        let mut meta = [0u8; 2 * AUTHORITY_MAX + 192];
        let mut w = ex::MetaWriter::new(&mut meta);
        if relayed {
            // Through the page's own origin: no `host`, every field
            // escaped.
            w.put(b"x-prism-accept", accept);
            if self.hcors {
                w.put(b"x-prism-origin", &self.horigin[..self.horigin_len]);
            }
        } else {
            w.put(b"host", host);
            w.put(b"accept", accept);
            if self.hcors {
                w.put(b"origin", &self.horigin[..self.horigin_len]);
            }
        }
        let Some(ml) = w.finish() else {
            self.fail(ex::outcome::TOO_LARGE, error::TOO_LARGE, None);
            return;
        };
        // The request target, percent-encoded, staged in `hin` (nothing is
        // read into it before the answer); relayed, behind
        // `<relay>/<scheme>/<authority>` (the origin's, default port left
        // out).
        let mut to = Out::new(&mut self.hin);
        if relayed {
            to.put(&self.relay[..self.relay_len]);
            to.push(b'/');
            let sep = ob[..on].iter().position(|&b| b == b':').unwrap_or(0);
            to.put(&ob[..sep]);
            to.push(b'/');
            to.put(&ob[(sep + 3).min(on)..on]);
        }
        resource::http_target(&self.url[..self.url_len], &mut to);
        let (tn, over) = (to.len, to.over);
        self.hserial = self.hserial.wrapping_add(1);
        self.hid = ex::ExchangeId::from_u64(0x7072_6973_6d00_0000 | self.hserial as u64);
        let h = ex::RequestHead {
            id: self.hid,
            flags: 0,
            op: ex::op::CALL,
            verb: http::method::GET,
            target: &self.hin[..tn],
            meta: &meta[..ml],
            peer: &[],
            resp_credit: HTTP_STAGE,
            body: &[],
        };
        let Some(n) = (if over {
            None
        } else {
            ex::write_request_head::<http::Http>(&h, ex::PAYLOAD_MAX, &mut self.hout)
        }) else {
            self.fail(ex::outcome::TOO_LARGE, error::TOO_LARGE, None);
            return;
        };
        if let Err(rc) = self.hbox.hold(n) {
            self.latch(Err(rc));
            return;
        }
        self.hcredit = HTTP_STAGE as u64;
        self.hdone = false;
        self.hin_at = 0;
        self.hin_end = 0;
        self.hrecv = 0;
        self.status = 0;
        self.htype_len = 0;
        self.hflags = 0;
        self.phase = P_HTTP_ASK;
    }

    /// Place the GET, behind any abort owed on the same port.
    fn http_ask(&mut self) {
        let sys = unsafe { &*self.syscalls };
        if !self.flush_ctl() {
            return;
        }
        let rc = unsafe { self.hbox.flush(sys, self.hout_port, &self.hout) };
        if self.latch(rc) {
            self.phase = P_HTTP_WAIT;
        }
    }

    /// Place the control record held (a credit or an abort); false while
    /// it is held.
    fn flush_ctl(&mut self) -> bool {
        let sys = unsafe { &*self.syscalls };
        let rc = unsafe { self.cbox.flush(sys, self.ctl_port, &self.hctl) };
        self.latch(rc)
    }

    /// Read the next record on the leg into `hin`: its length, or 0.
    fn http_record(&mut self) -> usize {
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

    /// Wait for the response's head and act on it.
    fn http_wait(&mut self) {
        for _ in 0..STEP_RECORDS {
            let n = self.http_record();
            if n == 0 {
                return;
            }
            let base = self.hin.as_ptr() as usize;
            let (flags, status, meta, body) = match ex::parse_response::<http::Http>(&self.hin[..n])
            {
                Ok(ex::Record::Head(h)) if h.id == self.hid => (
                    h.flags,
                    http::status_of(&h),
                    (h.meta.as_ptr() as usize - base, h.meta.len()),
                    (h.body.as_ptr() as usize - base, h.body.len()),
                ),
                Ok(ex::Record::Abort { id, .. }) if id == self.hid => {
                    self.hdone = true;
                    self.network(b"the HTTP client gave the exchange up");
                    return;
                }
                Ok(ex::Record::Link { state }) if state == ex::link::DOWN => {
                    self.hdone = true;
                    self.network(b"the HTTP client's link went down");
                    return;
                }
                _ => continue,
            };
            self.hdone = flags & ex::flag::MORE == 0;
            if flags & ex::flag::RAISED != 0 {
                self.network(b"the origin could not be reached, or its answer did not parse");
                return;
            }
            if self.relay_len > 0 {
                // The origin's answer, escaped by the relay; without
                // its status, the relay's own (`x-prism-relay`), or none's:
                // nothing answers on the route.
                let (at, len) = meta;
                let Some(st) = relay::status(&self.hin[at..at + len]) else {
                    let own = ex::meta_get(&self.hin[at..at + len], relay::OWN).is_some();
                    if status == 403 {
                        self.fail(ex::outcome::DENIED, error::DENIED, Some(capability::HTTP));
                    } else if own {
                        self.network(b"the relay could not ask the origin");
                    } else {
                        self.log_url(b"nothing answers on the relay route");
                        self.fail(ex::outcome::UNAVAILABLE, error::RELAY, None);
                    }
                    return;
                };
                let n = relay::unescape(&mut self.hin[at..at + len]);
                self.http_head(st, (at, n), body);
                return;
            }
            self.http_head(status, meta, body);
            return;
        }
        self.spent = true;
    }

    /// Fetch's CORS check of a response's fields `m`: one
    /// `Access-Control-Allow-Origin`, `*` (credentials not included) or
    /// the origin sent; with credentials included, also one
    /// `Access-Control-Allow-Credentials: true`.
    fn cors_ok(&self, m: &[u8]) -> bool {
        let (mut origin, mut no, mut cred, mut nc) = (&b""[..], 0, false, 0);
        for (k, v) in ex::meta_fields(m) {
            if k == b"access-control-allow-origin" {
                origin = v;
                no += 1;
            } else if k == b"access-control-allow-credentials" {
                cred = v == b"true";
                nc += 1;
            }
        }
        let include = self.slots[self.cur].cors == 2;
        no == 1
            && if include {
                origin == &self.horigin[..self.horigin_len] && cred && nc == 1
            } else {
                origin == b"*" || origin == &self.horigin[..self.horigin_len]
            }
    }

    /// A field of the head in `hin[meta]`, as a range of `hin`.
    fn field(&self, meta: (usize, usize), key: &[u8]) -> Option<(usize, usize)> {
        let m = &self.hin[meta.0..meta.0 + meta.1];
        let v = ex::meta_get(m, key)?;
        let at = v.as_ptr() as usize - self.hin.as_ptr() as usize;
        Some((at, at + v.len()))
    }

    /// The response's head: a redirect followed, what only a user agent
    /// does refused, the type and the sniffing flags taken, the inline
    /// body staged.
    fn http_head(&mut self, status: u16, meta: (usize, usize), body: (usize, usize)) {
        let d = self.slots[self.cur].dest;
        let m = &self.hin[meta.0..meta.0 + meta.1];
        let has = |k: &[u8]| ex::meta_fields(m).any(|(key, _)| key == k);
        if has(b"set-cookie") {
            self.refuse_ua(b"the response sets a cookie, which is the user agent's");
            return;
        }
        if self.hcors && !self.cors_ok(m) {
            self.network(
                b"blocked by CORS: no `Access-Control-Allow-Origin` admits the document's origin",
            );
            return;
        }
        if matches!(status, 301 | 302 | 303 | 307 | 308) {
            if let Some(loc) = self.field(meta, b"location") {
                self.redirect(loc);
                return;
            }
        }
        if (status == 401 && has(b"www-authenticate"))
            || (status == 407 && has(b"proxy-authenticate"))
        {
            self.refuse_ua(b"the response asks for credentials, which are the user agent's");
            return;
        }
        if matches!(d, dest::DOCUMENT | dest::OBJECT) && has(b"content-security-policy") {
            self.refuse_ua(b"the document carries a Content-Security-Policy, which is the user agent's to enforce");
            return;
        }
        // What a document's response header changes as the reference browser shows it
        // (framing refused, a download, a timed load, a stylesheet or the
        // language it names): the user agent's.
        if matches!(d, dest::DOCUMENT | dest::OBJECT)
            && ex::meta_fields(m).any(|(k, _)| {
                matches!(
                    k,
                    b"x-frame-options"
                        | b"content-disposition"
                        | b"refresh"
                        | b"link"
                        | b"content-language"
                        | b"default-style"
                        | b"cross-origin-embedder-policy"
                )
            })
        {
            self.refuse_ua(b"the document's response has a header the user agent acts on (X-Frame-Options, Content-Disposition, Refresh, Link, Content-Language, Default-Style, Cross-Origin-Embedder-Policy)");
            return;
        }
        // A resource's `Cross-Origin-Resource-Policy` other than
        // `cross-origin`: whether the reference browser blocks it depends on the origin
        // and site of the document asking, the user agent's to judge.
        if ex::meta_fields(m).any(|(k, v)| {
            k == b"cross-origin-resource-policy"
                && !resource::eq_ci(resource::trim(v), b"cross-origin")
        }) {
            self.refuse_ua(b"the response has a Cross-Origin-Resource-Policy, which is the user agent's to enforce");
            return;
        }
        if ex::meta_fields(m).any(|(k, v)| {
            k == b"content-encoding" && !resource::eq_ci(resource::trim(v), b"identity")
        }) {
            self.refuse_ua(b"the body has a Content-Encoding (none was asked for)");
            return;
        }
        // Fetch's "extract a MIME type": every `Content-Type` value, split
        // at commas outside quotes; the last that parses (and is not
        // `*/*`) wins.
        let mut ty = [0u8; SUPPLIED_MAX];
        let mut tn = 0;
        let mut ctypes = 0;
        let mut raw: &[u8] = &[];
        for (k, v) in ex::meta_fields(m) {
            if k != b"content-type" {
                continue;
            }
            ctypes += 1;
            raw = v;
            let (mut i, mut start, mut quoted) = (0, 0, false);
            while i <= v.len() {
                if i < v.len() {
                    let c = v[i];
                    if quoted {
                        quoted = c != b'"';
                        i = if c == b'\\' {
                            (i + 2).min(v.len())
                        } else {
                            i + 1
                        };
                        continue;
                    }
                    if c != b',' {
                        quoted = c == b'"';
                        i += 1;
                        continue;
                    }
                }
                let piece = &v[start..i];
                start = i + 1;
                i += 1;
                let mut t = [0u8; SUPPLIED_MAX];
                let mut o = Out::new(&mut t);
                if resource::mime_serialize(b"", piece, &mut o) && !o.over {
                    let e = o.bytes();
                    let ess = &e[..e.iter().position(|&b| b == b';').unwrap_or(e.len())];
                    if ess != b"*/*" {
                        tn = o.len;
                        ty[..tn].copy_from_slice(&t[..tn]);
                    }
                }
            }
        }
        let mut flags = 0;
        if ex::meta_fields(m)
            .find(|(k, _)| *k == b"x-content-type-options")
            .is_some_and(|(_, v)| {
                let first = &v[..v.iter().position(|&b| b == b',').unwrap_or(v.len())];
                resource::eq_ci(resource::trim(first), b"nosniff")
            })
        {
            flags |= resource::sniff::NO_SNIFF;
        }
        // Apache's defaults, a line each (no table of pointers).
        const APACHE: &[u8] = b"text/plain\ntext/plain; charset=ISO-8859-1\n\
            text/plain; charset=iso-8859-1\ntext/plain; charset=UTF-8";
        if ctypes == 1 && APACHE.split(|&b| b == b'\n').any(|l| l == raw) {
            flags |= resource::sniff::APACHE_BUG;
        }
        let ess = &ty[..ty[..tn].iter().position(|&b| b == b';').unwrap_or(tn)];
        if flags & resource::sniff::NO_SNIFF != 0
            && ((d == dest::STYLE && ess != b"text/css")
                || (d == dest::SCRIPT && !resource::is_javascript(ess)))
        {
            self.network(
                b"blocked by `X-Content-Type-Options: nosniff`: its type is not the destination's",
            );
            return;
        }
        let ok = (200..300).contains(&status);
        if !ok && matches!(d, dest::STYLE | dest::SCRIPT | dest::FONT) {
            if matches!(status, 404 | 410) {
                self.fail(ex::outcome::NOT_FOUND, error::NOT_FOUND, None);
            } else {
                self.network(b"answered with a status that is not ok");
            }
            return;
        }
        let total = match self.field(meta, b"content-length") {
            Some((a, b)) => {
                let v = &self.hin[a..b];
                if v.is_empty() || v.len() > 19 || !v.iter().all(|c| c.is_ascii_digit()) {
                    self.network(b"its Content-Length is not a number");
                    return;
                }
                v.iter().fold(0u64, |n, &c| n * 10 + (c - b'0') as u64)
            }
            None => UNKNOWN,
        };
        if total != UNKNOWN && total > self.max_bytes as u64 {
            self.fail(ex::outcome::TOO_LARGE, error::TOO_LARGE, None);
            return;
        }
        self.status = status;
        self.htype[..tn].copy_from_slice(&ty[..tn]);
        self.htype_len = tn;
        self.hflags = flags;
        self.total = total;
        self.hin_at = body.0;
        self.hin_end = body.0 + body.1;
        self.hcredit = self.hcredit.saturating_sub(body.1 as u64);
        self.phase = P_HEADER;
    }

    /// Follow the redirect to `hin[loc]`: the hop resolved against the URL
    /// at hand and asked afresh, its grant checked again.
    fn redirect(&mut self, loc: (usize, usize)) {
        if !self.hdone {
            // The redirect's own body is not wanted.
            self.habort = true;
            self.habort_id = self.hid;
            self.habort_port = self.hout_port;
            self.hdone = true;
        }
        self.redirects += 1;
        if self.redirects > REDIRECTS {
            self.network(b"more than 20 redirects");
            return;
        }
        let n = loc.1 - loc.0;
        if n > TARGET_MAX {
            self.network(b"its Location is longer than a URL the loader holds");
            return;
        }
        // The Location, preprocessed in `hout` (free: the request is away).
        let (a, b) = loc;
        self.hout[..n].copy_from_slice(&self.hin[a..b]);
        let sch = resource::split(&self.url[..self.url_len])
            .scheme
            .unwrap_or(&[]);
        let mut sb = [0u8; 8];
        let sn = sch.len().min(sb.len());
        sb[..sn].copy_from_slice(&sch[..sn]);
        let n = resource::url_preprocess(&mut self.hout, n, &sb[..sn]);
        let k = self.cur;
        let ul = self.url_len;
        self.slots[k].target[..ul].copy_from_slice(&self.url[..ul]);
        let mut o = Out::new(&mut self.url);
        let r = resource::resolve(&self.slots[k].target[..ul], &self.hout[..n], &mut o);
        let n = o.len;
        if r.is_err() {
            self.url_len = 0;
            self.network(b"its Location is not a URL");
            return;
        }
        self.url_len = n;
        self.kind = resource::split(&self.url[..n])
            .scheme
            .map_or(scheme::OTHER, resource::scheme_kind);
        if !self.is_http() {
            self.network(b"redirected to a URL that is not http(s)");
            return;
        }
        self.http_start();
    }

    /// Up to `cap` body bytes from the client into `to` (0: `header` at
    /// `at`, 1: `out`, 2: `dout`, each after `at`): how many, 0 at the
    /// body's end, `answer::RETRY` while none has come, another negative
    /// when the exchange failed.
    fn http_read(&mut self, to: u8, at: usize, cap: usize) -> i32 {
        for _ in 0..STEP_RECORDS {
            if self.hin_at < self.hin_end {
                let n = cap.min(self.hin_end - self.hin_at);
                let src = &self.hin[self.hin_at..self.hin_at + n];
                let dst = match to {
                    0 => &mut self.header[at..at + n],
                    1 => &mut self.out[at..at + n],
                    _ => &mut self.dout[at..at + n],
                };
                dst.copy_from_slice(src);
                self.hin_at += n;
                self.hrecv += n as u64;
                if self.hrecv > self.max_bytes as u64 {
                    self.log_url(b"its body passes `max_bytes`");
                    return -1;
                }
                return n as i32;
            }
            if self.hdone {
                return 0;
            }
            if self.hcredit == 0 {
                if !self.flush_ctl() {
                    return answer::RETRY;
                }
                let c = ex::write_credit(&self.hid, HTTP_STAGE, &mut self.hctl).unwrap_or(0);
                self.ctl_port = self.hout_port;
                self.send_ctl(c);
                self.hcredit = HTTP_STAGE as u64;
            }
            let n = self.http_record();
            if n == 0 {
                return answer::RETRY;
            }
            let base = self.hin.as_ptr() as usize;
            match ex::parse_response::<http::Http>(&self.hin[..n]) {
                Ok(ex::Record::Body { id, flags, data }) if id == self.hid => {
                    self.hin_at = data.as_ptr() as usize - base;
                    self.hin_end = self.hin_at + data.len();
                    self.hcredit = self.hcredit.saturating_sub(data.len() as u64);
                    self.hdone = flags & ex::flag::MORE == 0;
                }
                Ok(ex::Record::Abort { id, .. }) if id == self.hid => {
                    self.hdone = true;
                    self.log_url(b"the HTTP client cut the body short");
                    return -1;
                }
                Ok(ex::Record::Link { state }) if state == ex::link::DOWN => {
                    self.hdone = true;
                    self.log_url(b"the HTTP client's link went down");
                    return -1;
                }
                _ => {}
            }
        }
        self.spent = true;
        answer::RETRY
    }

    /// Read the links on the path below its root, a few a step. A link is
    /// resolved lexically in place and the path checked against the roots
    /// again, so the path opened is one with no link below its root.
    fn walk(&mut self) {
        for _ in 0..STEP_LINKS {
            if self.walk >= self.path_len {
                self.phase = P_OPEN;
                return;
            }
            let next = self.path[self.walk + 1..self.path_len]
                .iter()
                .position(|&b| b == b'/')
                .map_or(self.path_len, |p| self.walk + 1 + p);
            self.link[..2].copy_from_slice(&(next as u16).to_le_bytes());
            self.link[2..2 + next].copy_from_slice(&self.path[..next]);
            let sys = self.sys();
            let r = unsafe {
                (sys.provider_call)(
                    -1,
                    fs::READLINK,
                    self.link.as_mut_ptr(),
                    self.link.len(),
                    ptr::null_mut(),
                    0,
                )
            };
            match r {
                n if n >= 0 => {
                    if !self.follow(next, n as usize) {
                        return;
                    }
                }
                answer::INVALID => self.walk = next,
                answer::UNKNOWN_OP => {
                    // This volume has no links.
                    self.phase = P_OPEN;
                    return;
                }
                answer::RETRY => return,
                answer::TOO_BIG => {
                    self.fail(ex::outcome::TOO_LARGE, error::TOO_LARGE, None);
                    return;
                }
                _ => {
                    self.fail(ex::outcome::NOT_FOUND, error::NOT_FOUND, None);
                    return;
                }
            }
        }
        self.spent = true;
    }

    /// The prefix `path[..end]` is a link to `link[..n]`: put the path it
    /// names in its place and walk again from its root. False when the
    /// request has been answered.
    fn follow(&mut self, end: usize, n: usize) -> bool {
        self.hops += 1;
        if self.hops > HOPS {
            self.fail(ex::outcome::NOT_FOUND, error::NOT_FOUND, None);
            return false;
        }
        let mut raw = Out::new(&mut self.scratch);
        let target = &self.link[..n];
        if !target.starts_with(b"/") {
            let dir = self.path[..end]
                .iter()
                .rposition(|&b| b == b'/')
                .unwrap_or(0);
            raw.put(&self.path[..dir]);
            raw.push(b'/');
        }
        raw.put(target);
        raw.put(&self.path[end..self.path_len]);
        let (over, len) = (raw.over, raw.len);
        if over || has_byte(&self.scratch[..len], 0) {
            self.fail(ex::outcome::TOO_LARGE, error::TOO_LARGE, None);
            return false;
        }
        let mut o = Out::new(&mut self.path);
        resource::normalize(&self.scratch[..len], &mut o);
        let (over, plen) = (o.over, o.len);
        if over {
            self.fail(ex::outcome::TOO_LARGE, error::TOO_LARGE, None);
            return false;
        }
        self.path_len = plen;
        match self.root_end(&self.path[..self.path_len]) {
            Some(r) => {
                self.walk = r;
                true
            }
            None => {
                self.fail(
                    ex::outcome::DENIED,
                    error::DENIED,
                    Some(capability::FILESYSTEM),
                );
                false
            }
        }
    }

    fn open(&mut self) {
        let mut p = [0u8; PATH_MAX];
        p[..self.path_len].copy_from_slice(&self.path[..self.path_len]);
        let sys = self.sys();
        let file = unsafe {
            (sys.provider_call)(
                -1,
                fs::OPEN,
                p.as_mut_ptr(),
                self.path_len,
                ptr::null_mut(),
                0,
            )
        };
        if file == answer::RETRY {
            return;
        }
        if file < 0 {
            self.fail(ex::outcome::NOT_FOUND, error::NOT_FOUND, None);
            return;
        }
        self.file = file;
        self.phase = P_STAT;
    }

    fn stat(&mut self) {
        let mut st = [0u8; fs::stat::LEN];
        let sys = self.sys();
        let r = unsafe {
            (sys.provider_call)(
                self.file,
                fs::STAT,
                st.as_mut_ptr(),
                st.len(),
                ptr::null_mut(),
                0,
            )
        };
        if r == answer::RETRY {
            return;
        }
        let Some(stat) = (if r == 0 { fs::Stat::decode(&st) } else { None }) else {
            self.fail(ex::outcome::NOT_FOUND, error::NOT_FOUND, None);
            return;
        };
        if stat.size > self.max_bytes as u64 {
            self.fail(ex::outcome::TOO_LARGE, error::TOO_LARGE, None);
            return;
        }
        self.total = stat.size;
        self.phase = P_HEADER;
    }

    /// Read the header sniffing reads, before anything is answered: a path
    /// that cannot be read (a directory) is still `not_found`.
    fn read_header(&mut self) {
        let want = (self.total as usize).min(resource::SNIFF_LEN);
        for _ in 0..STEP_CHUNKS {
            if self.header_len >= want {
                break;
            }
            let at = self.header_len;
            let r = if self.is_http() {
                self.http_read(0, at, want - at)
            } else {
                let sys = self.sys();
                unsafe {
                    (sys.provider_call)(
                        self.file,
                        fs::READ,
                        ptr::null_mut(),
                        0,
                        self.header.as_mut_ptr().add(at),
                        want - at,
                    )
                }
            };
            if r == answer::RETRY {
                return;
            }
            if r < 0 && self.is_http() {
                self.fail(ex::outcome::UNAVAILABLE, error::NETWORK, None);
                return;
            }
            if r < 0 {
                self.fail(ex::outcome::NOT_FOUND, error::NOT_FOUND, None);
                return;
            }
            if r == 0 {
                // Shorter than it was: what was read is all of it.
                self.total = self.header_len as u64;
                break;
            }
            self.header_len += r as usize;
        }
        if self.header_len >= want || self.total == self.header_len as u64 {
            self.phase = P_HEAD;
        } else {
            self.spent = true;
        }
    }

    /// The answer's HEAD: its meta, and as much of the header as the credit
    /// and the record take.
    fn head(&mut self) {
        let k = self.cur;
        let mut sup = [0u8; SUPPLIED_MAX];
        let mut so = Out::new(&mut sup);
        match self.kind {
            scheme::DATA => self.data.supplied(&self.url[..self.url_len], &mut so),
            scheme::HTTP | scheme::HTTPS => so.put(&self.htype[..self.htype_len]),
            _ => {
                if let Some(t) = resource::type_for_path(&self.path[..self.path_len]) {
                    so.put(t);
                }
            }
        }
        let sup_len = so.len;
        let supplied = &sup[..sup_len];
        let (computed, sniffed) = resource::computed_type(
            supplied,
            &self.header[..self.header_len],
            self.slots[k].dest,
            if self.is_http() { self.hflags } else { 0 },
        );
        if self.slots[k].accept_len > 0 {
            let mut ty = [0u8; SUPPLIED_MAX];
            let n = computed.len().min(SUPPLIED_MAX);
            ty[..n].copy_from_slice(&computed[..n]);
            self.call_decoder(&ty[..n]);
            return;
        }
        let mut len_buf = [0u8; 20];
        let mut lo = Out::new(&mut len_buf);
        resource::put_dec(&mut lo, self.total);
        let ll = lo.len;
        let mut st_buf = [0u8; 5];
        let mut so = Out::new(&mut st_buf);
        resource::put_dec(&mut so, self.status as u64);
        let sl = so.len;

        let meta_at = ex::response_body_at(0);
        let (url, url_len) = (&self.url, self.url_len);
        let http = self.is_http();
        let mut w = ex::MetaWriter::new(&mut self.out[meta_at..]);
        if self.kind != scheme::DATA {
            w.put(meta::URL, &url[..url_len]);
        }
        w.put(meta::CONTENT_TYPE, computed);
        if !supplied.is_empty() {
            w.put(meta::SUPPLIED_TYPE, supplied);
        }
        w.put(meta::SNIFFED, if sniffed { b"yes" } else { b"no" });
        if self.total != UNKNOWN {
            w.put(meta::CONTENT_LENGTH, &len_buf[..ll]);
        }
        if http {
            w.put(meta::STATUS, &st_buf[..sl]);
        }
        if self.hcors {
            w.put(meta::TAINTING, b"cors");
        }
        let Some(meta_len) = w.finish() else {
            self.fail(ex::outcome::TOO_LARGE, error::TOO_LARGE, None);
            return;
        };
        let body_at = ex::response_body_at(meta_len);
        let room = OUT_BYTES - body_at;
        let inline = self
            .header_len
            .min(room)
            .min(self.slots[k].credit.min(usize::MAX as u64) as usize);
        self.out[body_at..body_at + inline].copy_from_slice(&self.header[..inline]);
        let more = (inline as u64) < self.total;
        let id = self.slots[k].id;
        let n = ex::seal_response_in_place::<ex::Plain>(
            &id,
            if more { ex::flag::MORE } else { 0 },
            ex::outcome::OK,
            0,
            meta_len,
            inline,
            &mut self.out,
        )
        .unwrap_or(0);
        self.send(n);
        self.header_sent = inline;
        self.sent = inline as u64;
        self.slots[k].credit -= inline as u64;
        if more {
            self.phase = P_BODY;
        } else {
            self.finish();
        }
    }

    /// Ask the decoder (`decode`) for what the request at hand accepts,
    /// the bytes as the body (`content-type` the sniffed type), its answer
    /// granted the requester's credit.
    fn call_decoder(&mut self, ty: &[u8]) {
        // A record still held for the decoder (an abort for the exchange
        // before) goes first: `dout` is its buffer.
        if !self.flush_dec() {
            return;
        }
        // Routing by type: the first leg wired whose
        // types name this one.
        let ess = &ty[..ty.iter().position(|&b| b == b';').unwrap_or(ty.len())];
        let Some(leg) = (0..LEGS).find(|&i| {
            self.leg_out[i] >= 0
                && self.leg_in[i] >= 0
                && types_match(&self.leg_types[i][..self.leg_types_len[i]], ess, i == 0)
        }) else {
            self.log_type(ess);
            self.fail(ex::outcome::REFUSED, error::UNSUPPORTED, None);
            return;
        };
        self.dec_out = self.leg_out[leg];
        self.dec_in = self.leg_in[leg];
        let k = self.cur;
        let s = &self.slots[k];
        let mut meta = [0u8; SUPPLIED_MAX + ACCEPT_MAX + 16];
        let mut w = ex::MetaWriter::new(&mut meta);
        w.put(ex::META_CONTENT_TYPE, ty);
        w.put(ex::META_ACCEPT, &s.accept[..s.accept_len]);
        let Some(ml) = w.finish() else {
            self.fail(ex::outcome::TOO_LARGE, error::TOO_LARGE, None);
            return;
        };
        let inline = self.header_len;
        let h = ex::RequestHead {
            id: s.id,
            flags: if (inline as u64) < self.total {
                ex::flag::MORE
            } else {
                0
            },
            op: ex::op::CALL,
            verb: 0,
            target: b"image",
            meta: &meta[..ml],
            peer: &[],
            resp_credit: s.credit.min(u32::MAX as u64) as u32,
            body: &self.header[..inline],
        };
        let Some(n) = ex::write_request_head::<ex::Plain>(&h, ex::PAYLOAD_MAX, &mut self.dout)
        else {
            self.fail(ex::outcome::TOO_LARGE, error::TOO_LARGE, None);
            return;
        };
        self.slots[k].credit = 0;
        self.header_sent = inline;
        self.sent = inline as u64;
        self.dcredit = 0;
        self.send_dec(n);
        self.phase = P_RELAY;
    }

    /// Relay: the requester's credit to the decoder, the decoder's answer
    /// to the requester, and the bytes to the decoder under its credit.
    fn relay(&mut self) {
        let sys = unsafe { &*self.syscalls };
        let k = self.cur;
        let id = self.slots[k].id;
        if !self.flush_dec() {
            return;
        }
        let credit = self.slots[k].credit.min(u32::MAX as u64) as u32;
        if credit > 0 {
            let n = ex::write_credit(&id, credit, &mut self.dout).unwrap_or(0);
            if self.send_dec(n) {
                self.slots[k].credit -= credit as u64;
                // What the decoder sent meanwhile is read next step.
                self.spent = true;
            }
            return;
        }
        for _ in 0..STEP_RECORDS {
            if self.outbox.holding() {
                return;
            }
            let ready = unsafe { (sys.channel_poll)(self.dec_in, POLL_IN) };
            if ready <= 0 || (ready as u32 & POLL_IN) == 0 {
                break;
            }
            let n = unsafe { (sys.channel_read)(self.dec_in, self.out.as_mut_ptr(), OUT_BYTES) };
            if n <= 0 {
                break;
            }
            let n = n as usize;
            // Whether the record ends the answer, and whether it is passed
            // on; a decoder gone ends it with an abort.
            let (end, pass) = match ex::parse_response::<ex::Plain>(&self.out[..n]) {
                Ok(ex::Record::Credit { id: i, bytes }) if i == id => {
                    self.dcredit += bytes as u64;
                    (false, false)
                }
                Ok(ex::Record::Head(h)) if h.id == id => (h.flags & ex::flag::MORE == 0, true),
                Ok(ex::Record::Body { id: i, flags, .. }) if i == id => {
                    (flags & ex::flag::MORE == 0, true)
                }
                Ok(ex::Record::Abort { id: i, .. }) if i == id => (true, true),
                Ok(ex::Record::Link { state }) if state == ex::link::DOWN => (true, false),
                _ => (false, false),
            };
            if pass {
                self.send(n);
            } else if end {
                let a = ex::write_abort(&id, ex::abort::PEER_GONE, &mut self.out).unwrap_or(0);
                self.send(a);
            }
            if end {
                self.finish();
                return;
            }
        }
        if unread_after(sys, self.dec_in) {
            self.spent = true;
        }
        for _ in 0..STEP_CHUNKS {
            if self.dcredit == 0 || self.sent >= self.total || self.dbox.holding() {
                return;
            }
            let cap = (ex::RECORD_MAX - ex::HDR)
                .min((self.total - self.sent).min(usize::MAX as u64) as usize)
                .min(self.dcredit.min(usize::MAX as u64) as usize);
            let Some(n) = self.chunk(cap, true) else {
                return;
            };
            self.sent += n as u64;
            self.dcredit -= n as u64;
            let more = if self.sent < self.total {
                ex::flag::MORE
            } else {
                0
            };
            let len = ex::seal_body(&id, more, n, &mut self.dout).unwrap_or(0);
            self.send_dec(len);
        }
        self.spent = true;
    }

    /// Up to `cap` more of the body after `ex::HDR` in `dout` (to the
    /// decoder) or `out`: the header's rest, then the `data:` URL or the
    /// file. `None` while the file has none yet, or when it has failed
    /// (the exchange is then ended).
    fn chunk(&mut self, cap: usize, to_decoder: bool) -> Option<usize> {
        let http = self.is_http();
        let buf = if to_decoder {
            &mut self.dout[ex::HDR..ex::HDR + cap]
        } else {
            &mut self.out[ex::HDR..ex::HDR + cap]
        };
        if self.header_sent < self.header_len {
            let n = (self.header_len - self.header_sent).min(cap);
            let from = self.header_sent;
            buf[..n].copy_from_slice(&self.header[from..from + n]);
            self.header_sent += n;
            return Some(n);
        }
        if self.kind == scheme::DATA {
            return Some(self.reader.read(&self.url[..self.url_len], buf));
        }
        if cap == 0 {
            return Some(0);
        }
        let sys = unsafe { &*self.syscalls };
        let r = if http {
            self.http_read(if to_decoder { 2 } else { 1 }, ex::HDR, cap)
        } else {
            unsafe {
                (sys.provider_call)(
                    self.file,
                    fs::READ,
                    ptr::null_mut(),
                    0,
                    buf.as_mut_ptr(),
                    cap,
                )
            }
        };
        if r == answer::RETRY {
            return None;
        }
        if r < 0 {
            let id = self.slots[self.cur].id;
            let a = ex::write_abort(&id, ex::abort::FAILED, &mut self.out).unwrap_or(0);
            self.send(a);
            if to_decoder {
                let d = ex::write_abort(&id, ex::abort::FAILED, &mut self.dout).unwrap_or(0);
                self.send_dec(d);
            }
            self.finish();
            return None;
        }
        if r == 0 {
            // Shorter than it was: end the body here.
            self.total = self.sent;
        }
        Some(r as usize)
    }

    /// Body records, under the credit, a few a step.
    fn body(&mut self) {
        let k = self.cur;
        for _ in 0..STEP_CHUNKS {
            if self.outbox.holding() || self.slots[k].credit == 0 {
                return;
            }
            let left = self.total - self.sent;
            let cap = (OUT_BYTES - ex::HDR)
                .min(left.min(usize::MAX as u64) as usize)
                .min(self.slots[k].credit.min(usize::MAX as u64) as usize);
            let Some(n) = self.chunk(cap, false) else {
                return;
            };
            self.sent += n as u64;
            self.slots[k].credit -= n as u64;
            let more = self.sent < self.total;
            let id = self.slots[k].id;
            let len = ex::seal_body(&id, if more { ex::flag::MORE } else { 0 }, n, &mut self.out)
                .unwrap_or(0);
            self.send(len);
            if !more {
                self.finish();
                return;
            }
        }
        self.spent = true;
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
                P_WALK => self.walk(),
                P_OPEN => self.open(),
                P_STAT => self.stat(),
                P_HEADER => self.read_header(),
                P_HEAD => self.head(),
                P_BODY => {
                    self.body();
                    return;
                }
                P_RELAY => {
                    self.relay();
                    return;
                }
                P_HTTP_ASK => self.http_ask(),
                P_HTTP_WAIT => self.http_wait(),
                _ => self.phase = P_IDLE,
            }
            if self.phase == before && before != P_IDLE {
                // Waiting on the provider.
                return;
            }
            if self.phase == P_IDLE && !self.slots.iter().any(|s| s.used) {
                return;
            }
        }
        self.spent = true;
    }
}

/// Whether `chan` still holds bytes once a step's records are read.
fn unread_after(sys: &SyscallTable, chan: i32) -> bool {
    let ready = unsafe { (sys.channel_poll)(chan, POLL_IN) };
    ready > 0 && (ready as u32 & POLL_IN) != 0
}

/// Whether MIME essence `ess` is among `types` (comma-separated essences,
/// `type/*` naming every subtype). An empty list is any type on the
/// `decode` leg (`any_if_empty`: it predates routing) and none on another.
fn types_match(types: &[u8], ess: &[u8], any_if_empty: bool) -> bool {
    if resource::trim(types).is_empty() {
        return any_if_empty;
    }
    types.split(|&b| b == b',').map(resource::trim).any(|t| {
        if let Some(prefix) = t.strip_suffix(b"/*") {
            ess.len() > prefix.len()
                && ess[prefix.len()] == b'/'
                && resource::eq_ci(&ess[..prefix.len()], prefix)
        } else {
            t == b"*" || resource::eq_ci(t, ess)
        }
    })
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
    reason = "prism_loader's module_new is the kernel's fixed eight-argument entry point"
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
        let s = &mut *(state as *mut Loader);
        s.syscalls = syscalls as *const SyscallTable;
        s.req_in = in_chan;
        s.resp_out = out_chan;
        s.file = -1;
        s.max_bytes = DEFAULT_MAX_BYTES;
        s.leg_out = [
            dev_channel_port(&*s.syscalls, 1, 1),
            dev_channel_port(&*s.syscalls, 1, 4),
        ];
        s.leg_in = [
            dev_channel_port(&*s.syscalls, 0, 1),
            dev_channel_port(&*s.syscalls, 0, 4),
        ];
        s.dec_out = s.leg_out[0];
        s.dec_in = s.leg_in[0];
        s.tls_out = dev_channel_port(&*s.syscalls, 1, 2);
        s.tls_in = dev_channel_port(&*s.syscalls, 0, 2);
        s.plain_out = dev_channel_port(&*s.syscalls, 1, 3);
        s.plain_in = dev_channel_port(&*s.syscalls, 0, 3);
        s.hout_port = -1;
        s.hin_port = -1;
        s.ctl_port = -1;
        s.hdone = true;
        if !params.is_null() && params_len >= 4 && *params == 0xFE && *params.add(1) == 0x01 {
            params_def::parse_tlv(s, params, params_len);
        } else {
            params_def::set_defaults(s);
        }
        let mut raw = [0u8; PATH_MAX * 2];
        let n = s.roots_raw_len;
        raw[..n].copy_from_slice(&s.scratch[..n]);
        s.set_roots(&raw[..n]);
        let n = s.origins_raw_len;
        raw[..n].copy_from_slice(&s.link[..n]);
        s.set_origins(&raw[..n], false);
        let n = s.allow_raw_len;
        raw[..n].copy_from_slice(&s.path[..n]);
        s.set_origins(&raw[..n], true);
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
    let s = unsafe { &mut *(state as *mut Loader) };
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
    let sys = unsafe { &*s.syscalls };
    s.take_records();
    s.run();
    for leg in 0..LEGS {
        let port = s.leg_in[leg];
        if port < 0 || (s.phase == P_RELAY && port == s.dec_in) {
            continue;
        }
        // A handler's records for an exchange no longer relayed (one the
        // requester gave up) are passed by.
        while !s.dbox.holding() && unsafe { (sys.channel_poll)(port, POLL_IN) } > 0 {
            if unsafe { (sys.channel_read)(port, s.dout.as_mut_ptr(), ex::RECORD_MAX) } <= 0 {
                break;
            }
        }
    }
    if s.habort && s.flush_ctl() {
        let n = ex::write_abort(&s.habort_id, ex::abort::PEER_GONE, &mut s.hctl).unwrap_or(0);
        s.ctl_port = s.habort_port;
        s.send_ctl(n);
        s.habort = false;
    }
    // Records on a leg no exchange is reading (a closed exchange's tail)
    // are passed by.
    for port in [s.tls_in, s.plain_in] {
        let live = s.is_http() && s.hin_port == port && s.phase != P_IDLE;
        while port >= 0 && !live && unsafe { (sys.channel_poll)(port, POLL_IN) } > 0 {
            if unsafe { (sys.channel_read)(port, s.hin.as_mut_ptr(), ex::RECORD_MAX) } <= 0 {
                break;
            }
        }
    }
    if s.dec_abort && s.dec_out >= 0 && s.flush_dec() {
        let n = ex::write_abort(&s.dec_abort_id, ex::abort::PEER_GONE, &mut s.dout).unwrap_or(0);
        s.send_dec(n);
        s.dec_abort = false;
    }
    if s.refused != 0 {
        return StepReturn::error(s.refused);
    }
    if s.spent {
        unsafe { dev_wake_self(sys) };
    }
    StepReturn::Continue
}

fluxor_rt::wasm_entry!();
