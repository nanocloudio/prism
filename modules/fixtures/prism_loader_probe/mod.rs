//! Loader probe (fixture PIC module): a requester for `prism_loader`.
//!
//! Sends each line of `requests` in turn as an `exchange` CALL (the
//! vocabulary of `modules/common/resource.rs`), keeps `window` bytes of
//! response credit open, and writes what came back as text:
//!
//! ```text
//! image img/dot.png
//!   ok url=file:///…/img/dot.png content-type=image/png supplied-type=image/png sniffed=yes content-length=67
//!   body 67 bytes, 1 records, fnv1a 0x…
//! ```
//!
//! An error answer prints `(raised)` when the loader raised it. After the
//! last answer it writes `end` and finishes. A destination written with a
//! `+` (`image+ a.png`, `object+ x.bin`) asks for the bytes handled, as the
//! session asks for an image: `accept` a `VideoRaster` in RGBA8.

#![cfg_attr(any(target_os = "none", target_arch = "wasm32"), no_std)]

use core::ffi::c_void;
use core::ptr;

use abi::contracts::exchange as ex;
use abi::SyscallTable;
use fluxor_abi as abi;

use fluxor_rt::*;

#[path = "../../common/resource.rs"]
pub mod resource;

use resource::{meta, Out};

const REQUESTS_BYTES: usize = 8192;
const BASE_BYTES: usize = 1024;
const TEXT_BYTES: usize = 32768;
/// Transcript bytes written to `dump` a write.
const DUMP_CHUNK: usize = 512;

const PH_SEND: u8 = 0;
const PH_WAIT: u8 = 1;
const PH_DONE: u8 = 2;

#[repr(C)]
struct Probe {
    syscalls: *const SyscallTable,
    req_out: i32,
    resp_in: i32,
    dump_out: i32,
    requests: [u8; REQUESTS_BYTES],
    requests_len: usize,
    base: [u8; BASE_BYTES],
    base_len: usize,
    window: u32,
    /// Where the next request line starts, and the current one.
    next: usize,
    line_at: usize,
    line_len: usize,
    /// A line is chosen and not yet sent.
    line_ready: bool,
    serial: u32,
    phase: u8,
    id: ex::ExchangeId,
    body: u64,
    records: u32,
    fnv: u32,
    /// Credit owed to the loader for body taken.
    owed: u32,
    rec: [u8; ex::RECORD_MAX],
    rin: [u8; ex::RECORD_MAX],
    text: [u8; TEXT_BYTES],
    text_len: usize,
    text_sent: usize,
}

fluxor_rt::module_facts! { state: Probe }

mod params_def {
    use super::p_u32;
    use super::Probe;

    fluxor_rt::define_params! {
        Probe;

        // Chunked: a list past one parameter entry arrives as several,
        // appended.
        1, requests, str_chunked, 0
            => |s, d, len| {
                let at = s.requests_len;
                let n = len.min(super::REQUESTS_BYTES - at);
                core::ptr::copy_nonoverlapping(d, s.requests.as_mut_ptr().add(at), n);
                s.requests_len = at + n;
            };
        2, base, str, 0
            => |s, d, len| {
                let n = len.min(super::BASE_BYTES);
                core::ptr::copy_nonoverlapping(d, s.base.as_mut_ptr(), n);
                s.base_len = n;
            };
        3, window, u32, 4096
            => |s, d, len| { s.window = p_u32(d, len, 0, 4096); };
    }
}

/// Outcome names by value from 1, a line each (one byte string: a module
/// is loaded with no relocation, so no table of pointers).
const OUTCOMES: &[u8] =
    b"ok\nrefused\nnot_found\ndenied\nconflict\ntoo_large\nbusy\nunavailable\ntimeout\nfailed\nother";

fn outcome_name(o: u8) -> &'static [u8] {
    match (o as usize).checked_sub(1) {
        Some(i) if i < 11 => resource::nth_line(OUTCOMES, i),
        _ => b"other",
    }
}

fn fnv(h: u32, data: &[u8]) -> u32 {
    let mut h = h;
    for &b in data {
        h ^= b as u32;
        h = h.wrapping_mul(0x0100_0193);
    }
    h
}

impl Probe {
    fn sys(&self) -> &SyscallTable {
        unsafe { &*self.syscalls }
    }

    fn say(&mut self, s: &[u8]) {
        let n = s.len().min(TEXT_BYTES - self.text_len);
        self.text[self.text_len..self.text_len + n].copy_from_slice(&s[..n]);
        self.text_len += n;
    }

    fn say_hex(&mut self, v: u32) {
        let mut b = [0u8; 10];
        b[0] = b'0';
        b[1] = b'x';
        for i in 0..8 {
            let d = ((v >> (28 - 4 * i)) & 0xF) as u8;
            b[2 + i] = if d < 10 { b'0' + d } else { b'a' + d - 10 };
        }
        self.say(&b);
    }

    fn say_dec(&mut self, v: u64) {
        let mut b = [0u8; 20];
        let mut o = Out::new(&mut b);
        resource::put_dec(&mut o, v);
        let n = o.len;
        self.say(&b[..n]);
    }

    /// Write what the transcript holds that `dump` takes.
    fn flush_text(&mut self) {
        if self.dump_out < 0 {
            self.text_sent = self.text_len;
            return;
        }
        while self.text_sent < self.text_len {
            let n = (self.text_len - self.text_sent).min(DUMP_CHUNK);
            let sys = self.sys();
            let w = unsafe {
                (sys.channel_write)(self.dump_out, self.text.as_ptr().add(self.text_sent), n)
            };
            if w <= 0 {
                return;
            }
            self.text_sent += w as usize;
        }
    }

    /// The next request line, or false when there is none.
    fn next_line(&mut self) -> bool {
        while self.next < self.requests_len {
            let rest = &self.requests[self.next..self.requests_len];
            let end = rest.iter().position(|&b| b == b'\n').unwrap_or(rest.len());
            let line = resource::trim(&rest[..end]);
            let at = self.next + (line.as_ptr() as usize - rest.as_ptr() as usize);
            self.next += end + 1;
            if !line.is_empty() {
                self.line_at = at;
                self.line_len = line.len();
                return true;
            }
        }
        false
    }

    /// Write the current request's HEAD. False while the channel is full.
    fn send_request(&mut self) -> bool {
        let line = &self.requests[self.line_at..self.line_at + self.line_len];
        let sp = line.iter().position(|&b| b == b' ').unwrap_or(line.len());
        let destination = &line[..sp];
        let url = resource::trim(&line[sp.min(line.len())..]);
        let mut m = [0u8; 1100];
        let mut w = ex::MetaWriter::new(&mut m);
        if self.base_len > 0 {
            w.put(meta::BASE, &self.base[..self.base_len]);
        }
        // `<destination>+` asks for the bytes handled: `accept` a
        // `VideoRaster` in RGBA8, as the session asks for an image.
        let (destination, handled) = match destination.strip_suffix(b"+") {
            Some(d) => (d, true),
            None => (destination, false),
        };
        if destination != b"-" {
            w.put(meta::DESTINATION, destination);
        }
        if handled {
            w.put(
                ex::META_ACCEPT,
                b"application/vnd.nanocloud.fluxor.video-raster.v1; format=rgba8",
            );
        }
        let Some(ml) = w.finish() else {
            return false;
        };
        let id = ex::ExchangeId(resource::request_id(self.serial + 1, 1));
        let h = ex::RequestHead {
            id,
            flags: 0,
            op: ex::op::CALL,
            verb: 0,
            target: url,
            meta: &m[..ml],
            peer: &[],
            resp_credit: self.window,
            body: &[],
        };
        let Some(n) = ex::write_request_head::<ex::Plain>(&h, ex::PAYLOAD_MAX, &mut self.rec)
        else {
            return false;
        };
        let sys = self.sys();
        if unsafe { (sys.channel_write)(self.req_out, self.rec.as_ptr(), n) } <= 0 {
            return false;
        }
        self.id = id;
        self.body = 0;
        self.records = 0;
        self.fnv = 0x811c_9dc5;
        self.owed = 0;
        let (a, l) = (self.line_at, self.line_len);
        let mut lb = [0u8; REQUESTS_BYTES];
        lb[..l].copy_from_slice(&self.requests[a..a + l]);
        self.say(&lb[..l]);
        self.say(b"\n");
        true
    }

    fn take_body(&mut self, data_ptr: *const u8, n: usize) {
        let data = unsafe { core::slice::from_raw_parts(data_ptr, n) };
        self.fnv = fnv(self.fnv, data);
        self.body += n as u64;
        self.records += 1;
        self.owed += n as u32;
    }

    fn end_exchange(&mut self, ok: bool) {
        if ok {
            self.say(b"  body ");
            self.say_dec(self.body);
            self.say(b" bytes, ");
            self.say_dec(self.records as u64);
            self.say(b" records, fnv1a ");
            self.say_hex(self.fnv);
            self.say(b"\n");
        }
        self.serial += 1;
        self.phase = PH_SEND;
    }

    /// Read answers; print and end each.
    fn read_answers(&mut self) {
        for _ in 0..16 {
            if self.phase != PH_WAIT {
                return;
            }
            let sys = self.sys();
            let ready = unsafe { (sys.channel_poll)(self.resp_in, POLL_IN) };
            if ready <= 0 || (ready as u32 & POLL_IN) == 0 {
                return;
            }
            let n =
                unsafe { (sys.channel_read)(self.resp_in, self.rin.as_mut_ptr(), ex::RECORD_MAX) };
            if n <= 0 {
                return;
            }
            let len = n as usize;
            let rin_ptr = self.rin.as_ptr();
            let rec = unsafe { core::slice::from_raw_parts(rin_ptr, len) };
            match ex::parse_response::<ex::Plain>(rec) {
                Ok(ex::Record::Head(h)) if h.id == self.id => {
                    self.say(b"  ");
                    self.say(outcome_name(h.outcome));
                    if h.flags & ex::flag::RAISED != 0 {
                        self.say(b" (raised)");
                    }
                    for (k, v) in ex::meta_fields(h.meta) {
                        self.say(b" ");
                        self.say(k);
                        self.say(b"=");
                        self.say(v);
                    }
                    self.say(b"\n");
                    let ok = h.outcome == ex::outcome::OK;
                    if ok || !h.body.is_empty() {
                        self.take_body(h.body.as_ptr(), h.body.len());
                    }
                    if h.flags & ex::flag::MORE == 0 {
                        self.end_exchange(ok);
                    }
                }
                Ok(ex::Record::Body { id, flags, data }) if id == self.id => {
                    self.take_body(data.as_ptr(), data.len());
                    if flags & ex::flag::MORE == 0 {
                        self.end_exchange(true);
                    }
                }
                Ok(ex::Record::Abort { id, reason }) if id == self.id => {
                    self.say(b"  aborted ");
                    self.say_dec(reason as u64);
                    self.say(b"\n");
                    self.end_exchange(false);
                }
                Ok(_) => {}
                Err(_) => {
                    self.say(b"  a malformed answer\n");
                    self.end_exchange(false);
                }
            }
        }
        // Sixteen records a step: the rest, unread, wake nothing.
        if self.phase == PH_WAIT {
            unsafe { dev_wake_self(self.sys()) };
        }
    }

    /// Give back the credit the body took, so the window stays open.
    fn grant(&mut self) {
        if self.phase != PH_WAIT || self.owed == 0 {
            return;
        }
        let mut c = [0u8; ex::HDR + 4];
        let Some(n) = ex::write_credit(&self.id, self.owed, &mut c) else {
            return;
        };
        let sys = self.sys();
        if unsafe { (sys.channel_write)(self.req_out, c.as_ptr(), n) } > 0 {
            self.owed = 0;
        }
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
    reason = "prism_loader_probe's module_new is the kernel's fixed eight-argument entry point"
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
        if state.is_null() || state_size < core::mem::size_of::<Probe>() {
            return -3;
        }
        ptr::write_bytes(state, 0, core::mem::size_of::<Probe>());
        let s = &mut *(state as *mut Probe);
        s.syscalls = syscalls as *const SyscallTable;
        s.resp_in = in_chan;
        s.req_out = out_chan;
        s.dump_out = dev_channel_port(&*s.syscalls, 1, 1);
        if !params.is_null() && params_len >= 4 && *params == 0xFE && *params.add(1) == 0x01 {
            params_def::parse_tlv(s, params, params_len);
        } else {
            params_def::set_defaults(s);
        }
        s.phase = PH_SEND;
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
    let s = unsafe { &mut *(state as *mut Probe) };
    if s.req_out < 0 || s.resp_in < 0 {
        return StepReturn::error(-4);
    }
    s.read_answers();
    s.grant();
    if s.phase == PH_SEND {
        if !s.line_ready {
            if s.next_line() {
                s.line_ready = true;
            } else {
                s.say(b"end\n");
                s.phase = PH_DONE;
            }
        }
        if s.line_ready && s.send_request() {
            s.line_ready = false;
            s.phase = PH_WAIT;
        }
    }
    s.flush_text();
    if s.phase == PH_DONE && s.text_sent >= s.text_len {
        return StepReturn::Done;
    }
    StepReturn::Continue
}

fluxor_rt::wasm_entry!();
