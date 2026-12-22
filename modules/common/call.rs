//! A call over `exchange`: the requester's side of one request and
//! its answer, in Fluxor's records (`abi::contracts::exchange`, no
//! binding: verb 0). The records are Fluxor's own codec; this is only the
//! state a requester keeps around them.
//!
//! The session asks `prism_compile` for its document image with one, and
//! the WPT oracle asks it for each file's (`front_end.rs` is that
//! vocabulary). An image decoder for `<img>` is another provider
//! answering the same way: another `target`, `content-type` and `accept` in
//! `meta`, another buffer for the answer.
//!
//! A call:
//!
//! - **asks** with a `CALL` HEAD: `target` names the operation, `meta` the
//!   fields the provider reads. The body is `body_len` bytes the caller
//!   writes as they go (`fill`), so it can come straight from another
//!   channel: the first bytes inline in the HEAD, the rest in BODY records
//!   under the provider's request-body credit (`pump`).
//! - **grants** the whole answer buffer as `resp_credit`, so the provider
//!   sends the answer without waiting and no CREDIT record is needed.
//! - **takes** the answer into the caller's buffer (`poll`): the HEAD's
//!   outcome and its `content-type`, `content-length` and `error` fields,
//!   then the body in order, to the record without `MORE`. A body that
//!   would pass the buffer is aborted (`ABORT`, `TOO_LARGE`), never
//!   truncated; one that ends short of its `content-length`, an `ABORT`
//!   from the provider, or its link going down, is `Broken`.
//!
//! One record buffer serves both directions: a record waiting to be
//! placed (`ExchangeOutbox`) is placed before the next is read. A provider
//! reads its requests while it answers, so this never waits on itself.
//! Records of exchanges that are not the call's (one it gave up) are
//! passed by. A record the port can never carry is not held: its answer is
//! kept (`refused`), nothing more is sent, and the module fails its step.
//!
//! Self-contained beside `abi` (`fluxor_abi`) and `fluxor_rt`; no pointer
//! tables.

use super::abi::contracts::exchange as ex;
use super::abi::SyscallTable;
use super::draw::fixed;
use fluxor_rt::ExchangeOutbox;

/// The longest `error` field a call keeps.
const ERROR_MAX: usize = 16;

/// What a call has come to.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Event {
    /// Nothing whole yet.
    None,
    /// The answer, whole: its outcome, whether its `content-type` was the
    /// one wanted, and its body's length in the buffer.
    Answer {
        outcome: u8,
        typed: bool,
        len: usize,
    },
    /// The answer's body would pass the buffer: the call is aborted.
    TooLarge,
    /// The exchange ended without a whole answer.
    Broken,
}

/// The answer being taken: the part of a call apart from its record.
#[derive(Clone, Copy)]
struct Answer {
    id: ex::ExchangeId,
    open: bool,
    head: bool,
    outcome: u8,
    typed: bool,
    got: usize,
    /// `content-length`, or `usize::MAX` when the answer gave none.
    len: usize,
    error: [u8; ERROR_MAX],
    error_len: usize,
    /// Request-body bytes still to send, and the credit to send them.
    left: usize,
    credit: usize,
}

/// One call at a time over an `exchange` port pair, with a record buffer
/// of `REC` bytes (`ex::RECORD_MAX`; 0 where a build has no calls).
pub struct Call<const REC: usize> {
    rec: [u8; REC],
    out: ExchangeOutbox,
    /// The answer a record the request port can never carry was refused
    /// with, 0 while none was.
    refused: i32,
    a: Answer,
}

fn parse_dec(v: &[u8]) -> Option<usize> {
    if v.is_empty() || v.len() > 12 {
        return None;
    }
    let mut n = 0usize;
    for &c in v {
        if !c.is_ascii_digit() {
            return None;
        }
        n = n * 10 + (c - b'0') as usize;
    }
    Some(n)
}

/// A media type's essence: before any parameter, without spaces.
fn essence(t: &[u8]) -> &[u8] {
    let end = t.iter().position(|&c| c == b';').unwrap_or(t.len());
    let mut e = &t[..end];
    while let [rest @ .., b' '] = e {
        e = rest;
    }
    e
}

impl Answer {
    /// Take one response record: what the call has come to, and whether
    /// it must be aborted.
    fn take(&mut self, record: &[u8], buf: &mut [u8], want: &[u8]) -> (Event, bool) {
        let rec = match ex::parse_response::<ex::Plain>(record) {
            Ok(r) => r,
            Err(_) => return (Event::None, false),
        };
        if !self.open {
            return (Event::None, false);
        }
        let (data, flags) = match rec {
            ex::Record::Head(h) if h.id == self.id && !self.head => {
                self.head = true;
                self.outcome = h.outcome;
                self.typed = essence(h.content_type()).eq_ignore_ascii_case(essence(want));
                let e = ex::meta_get(h.meta, b"error").unwrap_or(&[]);
                let n = e.len().min(ERROR_MAX);
                fixed::put(&mut self.error, 0, fixed::at(e, ..n));
                self.error_len = n;
                self.len = ex::meta_get(h.meta, b"content-length")
                    .and_then(parse_dec)
                    .unwrap_or(usize::MAX);
                if self.len != usize::MAX && self.len > buf.len() {
                    self.open = false;
                    return (Event::TooLarge, true);
                }
                (h.body, h.flags)
            }
            ex::Record::Body { id, flags, data } if id == self.id && self.head => (data, flags),
            ex::Record::Credit { id, bytes } if id == self.id => {
                self.credit = self.credit.saturating_add(bytes as usize);
                return (Event::None, false);
            }
            ex::Record::Abort { id, .. } if id == self.id => {
                self.open = false;
                return (Event::Broken, false);
            }
            ex::Record::Link { state } if state == ex::link::DOWN => {
                self.open = false;
                return (Event::Broken, false);
            }
            _ => return (Event::None, false),
        };
        let end = self.got + data.len();
        if end > buf.len() {
            self.open = false;
            return (Event::TooLarge, true);
        }
        fixed::put(buf, self.got, data);
        self.got = end;
        if flags & ex::flag::MORE != 0 {
            return (Event::None, false);
        }
        // The answer has ended, and with it the exchange: no more of the
        // request is sent.
        self.open = false;
        self.left = 0;
        if self.len != usize::MAX && self.got != self.len {
            return (Event::Broken, false);
        }
        let ev = Event::Answer {
            outcome: self.outcome,
            typed: self.typed,
            len: self.got,
        };
        (ev, false)
    }
}

impl<const REC: usize> Call<REC> {
    /// A call is open: asked, and its answer not yet whole.
    pub fn open(&self) -> bool {
        self.a.open
    }

    /// Nothing open and nothing waiting to be placed: a call may be made.
    pub fn idle(&self) -> bool {
        !self.a.open && !self.out.holding()
    }

    /// The answer a record the request port can never carry was refused
    /// with, 0 while none was: the step that met it fails.
    pub fn refused(&self) -> i32 {
        self.refused
    }

    /// Offer the `n`-byte record in `rec`: true when it is away, false when
    /// it is held for [`Call::flush`] or was refused.
    fn send(&mut self, sys: &SyscallTable, chan: i32, n: usize) -> bool {
        if self.refused != 0 {
            return false;
        }
        match unsafe { self.out.send(sys, chan, &self.rec, n) } {
            Ok(away) => away,
            Err(rc) => {
                self.refused = rc;
                false
            }
        }
    }

    /// Place what waits: true when nothing does. Never true once a record
    /// was refused, so nothing is composed behind it.
    fn flush(&mut self, sys: &SyscallTable, chan: i32) -> bool {
        if self.refused != 0 {
            return false;
        }
        match unsafe { self.out.flush(sys, chan, &self.rec) } {
            Ok(clear) => clear,
            Err(rc) => {
                self.refused = rc;
                false
            }
        }
    }

    /// The answer's `error` field (empty when it had none).
    pub fn error(&self) -> &[u8] {
        fixed::at(&self.a.error, ..self.a.error_len)
    }

    /// Ask `target` on `chan` under exchange `id`, with `meta` (a run of
    /// fields, `ex::MetaWriter`) and a body of `body_len` bytes, of which
    /// `fill` writes each piece as it is sent; the answer may be up to
    /// `room` bytes. False, with nothing read from `fill`, when a call is
    /// open or a record waits, or the HEAD is not one.
    #[allow(
        clippy::too_many_arguments,
        reason = "a request's parts: the port, the id, target, meta, body and the room for its answer"
    )]
    pub fn ask(
        &mut self,
        sys: &SyscallTable,
        chan: i32,
        id: [u8; ex::ID_LEN],
        target: &[u8],
        meta: &[u8],
        body_len: usize,
        room: usize,
        fill: impl FnOnce(&mut [u8]),
    ) -> bool {
        if !self.idle() {
            return false;
        }
        let fixed = ex::HDR + ex::REQ_HEAD_FIXED + target.len() + meta.len();
        let inline = body_len.min(REC.min(ex::RECORD_MAX).saturating_sub(fixed));
        let id = ex::ExchangeId(id);
        let h = ex::RequestHead {
            id,
            flags: if inline < body_len { ex::flag::MORE } else { 0 },
            op: ex::op::CALL,
            verb: 0,
            target,
            meta,
            peer: &[],
            resp_credit: room.min(u32::MAX as usize) as u32,
            body: &[],
        };
        let Some(n) = ex::write_request_head::<ex::Plain>(&h, ex::PAYLOAD_MAX, &mut self.rec)
        else {
            return false;
        };
        fill(fixed::at_mut(&mut self.rec, n..n + inline));
        self.a = Answer {
            id,
            open: true,
            head: false,
            outcome: 0,
            typed: false,
            got: 0,
            len: usize::MAX,
            error: [0; ERROR_MAX],
            error_len: 0,
            left: body_len - inline,
            credit: 0,
        };
        self.send(sys, chan, n + inline);
        true
    }

    /// Place what waits, then send the request body the credit allows,
    /// `fill` writing each piece. False while a record waits.
    pub fn pump(&mut self, sys: &SyscallTable, chan: i32, mut fill: impl FnMut(&mut [u8])) -> bool {
        if !self.flush(sys, chan) {
            return false;
        }
        let room = REC.min(ex::RECORD_MAX).saturating_sub(ex::HDR);
        while self.a.open && self.a.left > 0 && self.a.credit > 0 {
            let k = self.a.left.min(self.a.credit).min(room);
            fill(fixed::at_mut(&mut self.rec, ex::HDR..ex::HDR + k));
            self.a.left -= k;
            self.a.credit -= k;
            let more = if self.a.left > 0 { ex::flag::MORE } else { 0 };
            let Some(n) = ex::seal_body(&self.a.id, more, k, &mut self.rec) else {
                return false;
            };
            if !self.send(sys, chan, n) {
                return false;
            }
        }
        true
    }

    /// Answer bytes taken so far.
    pub fn got(&self) -> usize {
        self.a.got
    }

    /// Grant the provider `bytes` more of the answer (`CREDIT`), past the
    /// `room` asked with: a caller that asked for only the answer's first
    /// bytes (an image's header, to size its buffer) asks for the rest.
    /// False, with nothing sent, while a record waits to be placed.
    pub fn grant(&mut self, sys: &SyscallTable, chan: i32, bytes: u32) -> bool {
        if !self.flush(sys, chan) {
            return false;
        }
        if let Some(n) = ex::write_credit(&self.a.id, bytes, &mut self.rec) {
            self.send(sys, chan, n);
        }
        true
    }

    /// Give the call up (`ABORT`): its answer is no longer wanted.
    pub fn abort(&mut self, sys: &SyscallTable, chan: i32, reason: u8) {
        if !self.a.open || self.out.holding() {
            return;
        }
        self.a.open = false;
        if let Some(n) = ex::write_abort(&self.a.id, reason, &mut self.rec) {
            self.send(sys, chan, n);
        }
    }

    /// Read the answer from `resp` into `buf` until it is whole or `resp`
    /// is empty; `want` is the `content-type` a good answer carries.
    /// `req` is the request channel, for a record that waits and an abort.
    pub fn poll(
        &mut self,
        sys: &SyscallTable,
        req: i32,
        resp: i32,
        buf: &mut [u8],
        want: &[u8],
    ) -> Event {
        loop {
            if !self.flush(sys, req) {
                return Event::None;
            }
            let p = unsafe { (sys.channel_poll)(resp, super::abi::poll::IN) };
            if p <= 0 || (p as u32 & super::abi::poll::IN) == 0 {
                return Event::None;
            }
            let n = unsafe { (sys.channel_read)(resp, self.rec.as_mut_ptr(), REC) };
            if n <= 0 {
                return Event::None;
            }
            let (ev, abort) = self.a.take(fixed::at(&self.rec, ..n as usize), buf, want);
            if abort {
                if let Some(n) = ex::write_abort(&self.a.id, ex::abort::TOO_LARGE, &mut self.rec) {
                    self.send(sys, req, n);
                }
            }
            if ev != Event::None {
                return ev;
            }
        }
    }
}
