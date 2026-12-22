//! W3C XML Conformance Test Suite oracle (fixture PIC module).
//!
//! The conformance driver selects cases from the
//! suite's catalogues and writes them as one batch; this module judges each
//! with Prism's XML parser (`modules/common/xml.rs`) and answers one line
//! per case, in order. A record is a six-byte header and its bytes:
//!
//! ```text
//! length: u32 LE | kind: u8 | flags: u8 | bytes
//! ```
//!
//! Kind 0 is a case: `[document length u32 LE][document][canonical form]`,
//! the document as the corpus stores it (any encoding) and the suite's
//! canonical form when the flags ask for it to be compared. Flags: 1 the
//! document is not well-formed and must be rejected; 2 namespace
//! processing on; 4 compare the canonical form (`canon.rs`). Kind 1 is a
//! case the driver skips: its bytes are the reason.
//!
//! The answer is a line, `<verdict>\t<line>:<column> <message>`:
//!
//! ```text
//! P  rejected a not-well-formed document, or accepted a well-formed one
//!    (and its canonical form, when compared, is the suite's)
//! F  the other way round, or a canonical form that differs
//! R  refused with a location (an encoding the parser does not read)
//! T  stopped on a bound: a buffer, a table, the entity expansion limit
//! S  skipped by the driver (detail: why)
//! ```
//!
//! After the last case: `prism-xmlconf: <counts>`, then exit code 0 on
//! `exit`, and it finishes.
//!
//! It also checks that the parser builds where Prism runs: the module
//! builds for every silicon target Prism names, so `xml.rs` compiles
//! `no_std` for Thumb (the RP2350) and wasm as well as AArch64.

#![cfg_attr(any(target_os = "none", target_arch = "wasm32"), no_std)]

use core::ffi::c_void;
use core::ptr;

use abi::SyscallTable;
use fluxor_abi as abi;

use fluxor_rt::*;

#[path = "../../common/encoding.rs"]
pub mod encoding;
#[path = "../../common/xml.rs"]
pub mod xml;

mod canon;

const HEADER: usize = 6;
/// The largest record staged; a larger one is answered `T` and dropped.
const BUF: usize = 1024 * 1024;
const OUT: usize = 256;
const READ_CHUNK: usize = 16 * 1024;

const KIND_CASE: u8 = 0;
const KIND_SKIP: u8 = 1;

const PH_CASES: u8 = 0;
const PH_SUMMARY: u8 = 1;
const PH_EXIT: u8 = 2;
const PH_DONE: u8 = 3;

/// Verdicts, in the summary's order.
const VERDICTS: &[u8; 5] = b"PFRTS";

#[repr(C)]
struct State {
    syscalls: *const SyscallTable,
    input: i32,
    report: i32,
    exit: i32,
    phase: u8,
    /// Bytes of `buf` staged, and bytes of an oversized record still to
    /// drop.
    filled: usize,
    discarding: usize,
    /// The answer being written, and how much of it has gone.
    out_len: usize,
    out_sent: usize,
    exit_sent: usize,
    counts: [u32; 5],
    buf: [u8; BUF],
    out: [u8; OUT],
    space: canon::Space,
}

const STATE_SIZE: usize = core::mem::size_of::<State>();
fluxor_rt::module_facts! { state: State }

impl State {
    fn sys(&self) -> &SyscallTable {
        unsafe { &*self.syscalls }
    }

    /// Answer a case: its verdict, where, and why, as a line.
    fn answer(&mut self, verdict: u8, line: u32, column: u32, msg: &[u8]) {
        if let Some(k) = VERDICTS.iter().position(|&v| v == verdict) {
            self.counts[k] += 1;
        }
        self.out[0] = verdict;
        self.out[1] = b'\t';
        let mut o = Line {
            out: &mut self.out,
            n: 2,
        };
        o.num(line);
        o.put(b":");
        o.num(column);
        o.put(b" ");
        o.put(msg);
        let n = o.n.min(OUT - 1);
        self.out[n] = b'\n';
        self.out_len = n + 1;
        self.out_sent = 0;
    }

    /// Run the case staged at `buf[HEADER..HEADER + len]`.
    fn run_case(&mut self, len: usize, flags: u8) {
        let rec = HEADER..HEADER + len;
        let Some(doc_len) = self.buf[rec.clone()]
            .first_chunk::<4>()
            .map(|b| u32::from_le_bytes(*b) as usize)
            .filter(|&n| n + 4 <= len)
        else {
            self.answer(b'F', 0, 0, b"a malformed case record");
            return;
        };
        let doc = HEADER + 4..HEADER + 4 + doc_len;
        let expected = doc.end..rec.end;
        let v = canon::judge(&mut self.space, &self.buf[doc], flags, &self.buf[expected]);
        self.answer(v.letter, v.line, v.column, v.msg);
    }

    /// Answer the first staged record, when it is whole; returns whether
    /// one was.
    fn drain_one(&mut self) -> bool {
        if self.discarding > 0 {
            let n = self.discarding.min(self.filled);
            self.buf.copy_within(n..self.filled, 0);
            self.filled -= n;
            self.discarding -= n;
            return false;
        }
        if self.filled < HEADER {
            return false;
        }
        let len = u32::from_le_bytes([self.buf[0], self.buf[1], self.buf[2], self.buf[3]]) as usize;
        let kind = self.buf[4];
        let flags = self.buf[5];
        if HEADER + len > BUF {
            self.discarding = HEADER + len;
            self.answer(b'T', 0, 0, b"the case is larger than the staging buffer");
            return true;
        }
        if self.filled < HEADER + len {
            return false;
        }
        match kind {
            KIND_CASE => self.run_case(len, flags),
            KIND_SKIP => {
                let mut why = [0u8; OUT - 16];
                let n = len.min(why.len());
                why[..n].copy_from_slice(&self.buf[HEADER..HEADER + n]);
                self.answer(b'S', 0, 0, &why[..n]);
            }
            _ => self.answer(b'F', 0, 0, b"a record of an unknown kind"),
        }
        self.buf.copy_within(HEADER + len..self.filled, 0);
        self.filled -= HEADER + len;
        true
    }

    /// Write what is left of the answer; returns whether all has gone.
    fn flush(&mut self) -> bool {
        while self.out_sent < self.out_len {
            let w = unsafe {
                (self.sys().channel_write)(
                    self.report,
                    self.out.as_ptr().add(self.out_sent),
                    self.out_len - self.out_sent,
                )
            };
            if w <= 0 {
                return false;
            }
            self.out_sent += w as usize;
        }
        true
    }

    /// The summary line, as the last answer.
    fn summary(&mut self) {
        let total: u32 = self.counts.iter().sum();
        let counts = self.counts;
        let mut o = Line {
            out: &mut self.out,
            n: 0,
        };
        o.put(b"prism-xmlconf: cases ");
        o.num(total);
        let names: [&[u8]; 5] = [b" pass ", b" fail ", b" refused ", b" bound ", b" skipped "];
        for (k, name) in names.iter().enumerate() {
            o.put(name);
            o.num(counts[k]);
        }
        let n = o.n;
        self.out[n] = b'\n';
        self.out_len = n + 1;
        self.out_sent = 0;
    }
}

/// An answer line being written, cut to fit, with no line break or tab
/// of its own (a message is one field).
struct Line<'a> {
    out: &'a mut [u8; OUT],
    n: usize,
}

impl Line<'_> {
    fn put(&mut self, b: &[u8]) {
        for &c in b {
            if self.n + 1 >= OUT {
                return;
            }
            self.out[self.n] = if c == b'\n' || c == b'\t' { b' ' } else { c };
            self.n += 1;
        }
    }

    fn num(&mut self, v: u32) {
        let mut d = [0u8; 10];
        let mut i = d.len();
        let mut v = v;
        loop {
            i -= 1;
            d[i] = b'0' + (v % 10) as u8;
            v /= 10;
            if v == 0 {
                break;
            }
        }
        self.put(&d[i..]);
    }
}

// --- Module ABI ----------------------------------------------------------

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
    reason = "prism_xmlconf's module_new is the kernel's fixed eight-argument entry point"
)]
pub unsafe extern "C" fn module_new(
    in_chan: i32,
    out_chan: i32,
    _ctrl_chan: i32,
    _params: *const u8,
    _params_len: usize,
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
        let s = &mut *(state as *mut State);
        s.syscalls = syscalls as *const SyscallTable;
        s.input = in_chan;
        s.report = out_chan;
        s.exit = dev_channel_port(&*s.syscalls, 1, 1);
        s.phase = PH_CASES;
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
    let s = unsafe { &mut *(state as *mut State) };
    if s.input < 0 || s.report < 0 {
        return StepReturn::error(-2);
    }
    // Answers leave before anything else happens, so they stay in order.
    if !s.flush() {
        return StepReturn::Continue;
    }
    match s.phase {
        PH_CASES => {
            if s.drain_one() {
                return again(s.sys());
            }
            let room = BUF - s.filled;
            let ready = unsafe { (s.sys().channel_poll)(s.input, POLL_IN | POLL_HUP) };
            let ready = if ready < 0 { 0 } else { ready as u32 };
            if ready & POLL_IN != 0 && room > 0 {
                let r = unsafe {
                    (s.sys().channel_read)(
                        s.input,
                        s.buf.as_mut_ptr().add(s.filled),
                        room.min(READ_CHUNK),
                    )
                };
                if r > 0 {
                    s.filled += r as usize;
                    return again(s.sys());
                }
            }
            if ready & POLL_HUP != 0 && ready & POLL_IN == 0 {
                // The stream has ended: what is staged is all there is.
                if s.filled > 0 && s.discarding == 0 {
                    s.answer(b'F', 0, 0, b"the batch ends inside a record");
                    s.filled = 0;
                    return again(s.sys());
                }
                s.summary();
                s.phase = PH_SUMMARY;
                return again(s.sys());
            }
            StepReturn::Continue
        }
        PH_SUMMARY => {
            s.phase = PH_EXIT;
            again(s.sys())
        }
        PH_EXIT => {
            let code = 0i32.to_le_bytes();
            while s.exit >= 0 && s.exit_sent < code.len() {
                let w = unsafe {
                    (s.sys().channel_write)(
                        s.exit,
                        code.as_ptr().add(s.exit_sent),
                        code.len() - s.exit_sent,
                    )
                };
                if w <= 0 {
                    return StepReturn::Continue;
                }
                s.exit_sent += w as usize;
            }
            s.phase = PH_DONE;
            StepReturn::Done
        }
        _ => StepReturn::Done,
    }
}

/// Step again in the next pass: work is left that no input, drain or
/// answer wakes the module for.
fn again(sys: &SyscallTable) -> StepReturn {
    unsafe { dev_wake_self(sys) };
    StepReturn::Continue
}

fluxor_rt::wasm_entry!();
