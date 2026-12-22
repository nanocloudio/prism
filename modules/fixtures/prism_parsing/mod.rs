//! Parser conformance oracle (fixture PIC module): the html5lib-tests tokenizer and encoding lanes
//! and the css-parsing-tests lane run Prism's own HTML and CSS parsers on
//! each case and write what they read, without rendering. The drivers
//! map each suite's expected
//! output onto that and judge the verdicts. A record is a six-byte header
//! and its bytes:
//!
//! ```text
//! length: u32 LE | kind: u8 | 0: u8 | bytes
//! ```
//!
//! ```text
//! 1  skipped by the driver: the bytes are why
//! 2  HTML tokens: [state u8][n u8][last start tag, n bytes][input]
//!    (`html_input::preprocess`, then `probe::html_tokens`)
//! 3  an HTML document: its encoding found and decoded, then through
//!    `parse_html` (`probe::html_document`, which writes the encoding)
//! 4  a stylesheet: the input through `parse_sheets` (`probe::css_sheet`)
//! 5  a declaration list (`probe::css_decls`)
//! ```
//!
//! The answer is a line, `<code>\t<diagnostics>\t<items>`, both fields
//! escaped (`\\`, `\n`, `\t`): `O` the parser reported nothing, `R` it
//! refused with a location, `F` it refused without one (a defect),
//! `T` a bound (a capacity, the record or its output too large), `S`
//! skipped (the diagnostics field is why). The items are the probe's
//! (`probe.rs`), written whatever the code. After the last case:
//! `prism-parsing: cases <n>`, then exit code 0 on `exit`, and it
//! finishes.

#![cfg_attr(any(target_os = "none", target_arch = "wasm32"), no_std)]

use core::ffi::c_void;
use core::ptr;

use abi::SyscallTable;
use fluxor_abi as abi;

use fluxor_rt::*;

/// The compiler's diagnostic messages as their text (`messages.rs`): this
/// fixture has no front end to send it the catalog.
macro_rules! msg {
    ($s:literal) => {
        $s
    };
}

#[path = "../../common/caps.rs"]
pub mod caps;
#[path = "../../app/prism_compile/compile.rs"]
pub mod compile;
#[path = "../../common/document.rs"]
pub mod document;
#[path = "../../common/media.rs"]
pub mod media;
#[path = "../../common/messages.rs"]
pub mod messages;
#[path = "../../common/shape.rs"]
pub mod shape;

use compile::C;

const HEADER: usize = 6;
/// The largest record staged; a larger one is answered `T` and dropped.
const BUF: usize = 512 * 1024;
/// A case's answer line, detail escaped (a dump at most doubles).
const OUT: usize = 2 * DUMP + 2 * DIAG_OUT + 64;
/// The most diagnostics bytes an answer carries, escaped.
const DIAG_OUT: usize = 8 * 1024;
const DUMP: usize = 128 * 1024;
const READ_CHUNK: usize = 16 * 1024;

const KIND_SKIP: u8 = 1;
const KIND_TOKENS: u8 = 2;
const KIND_DOCUMENT: u8 = 3;
const KIND_SHEET: u8 = 4;
const KIND_DECLS: u8 = 5;

const PH_CASES: u8 = 0;
const PH_SUMMARY: u8 = 1;
const PH_EXIT: u8 = 2;
const PH_DONE: u8 = 3;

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
    cases: u32,
    buf: [u8; BUF],
    out: [u8; OUT],
    dump: [u8; DUMP],
    c: C,
}

const STATE_SIZE: usize = core::mem::size_of::<State>();
fluxor_rt::module_facts! { state: State }

impl State {
    fn sys(&self) -> &SyscallTable {
        unsafe { &*self.syscalls }
    }

    /// Answer a case: its code, diagnostics and items, as a line.
    fn answer(&mut self, code: u8, diag: &[u8], items: &[u8]) {
        self.cases += 1;
        self.out_sent = 0;
        self.out_len = line(&mut self.out, code, diag, items);
    }

    /// Run the case of `kind` staged at `buf[HEADER..HEADER + len]`.
    fn run_case(&mut self, kind: u8, len: usize) {
        let mut rec = HEADER..HEADER + len;
        let (mut state, mut last) = (0u8, 0..0);
        if kind == KIND_TOKENS {
            let Some(n) = self
                .buf
                .get(HEADER + 1)
                .map(|&n| n as usize)
                .filter(|&n| n + 2 <= len)
            else {
                self.answer(b'F', b"a malformed case record", b"");
                return;
            };
            state = self.buf[HEADER];
            last = HEADER + 2..HEADER + 2 + n;
            rec.start = last.end;
        }
        let c = &mut self.c;
        c.init();
        let n = rec.end - rec.start;
        let fits = c.begin_file(b"case") && c.room() > 4 * n + 4096 && c.push_src(&self.buf[rec]);
        if !fits {
            self.answer(b'T', b"the case does not fit the compiler's memory", b"");
            return;
        }
        let file = c.last_file();
        let items = match kind {
            KIND_TOKENS => {
                let mut lb = [0u8; 255];
                let ln = last.len();
                lb[..ln].copy_from_slice(&self.buf[last]);
                // The input stream's newlines first (`html_input.rs`).
                let file = c.preprocess(file);
                c.html_tokens(file, state, &lb[..ln], &mut self.dump)
            }
            KIND_DOCUMENT => c.html_document(file, &mut self.dump),
            KIND_SHEET => c.css_sheet(file, &mut self.dump),
            _ => c.css_decls(file, &mut self.dump),
        };
        let Some(items) = items else {
            self.answer(b'T', b"what the parser read does not fit the output", b"");
            return;
        };
        let c = &self.c;
        let diag = &c.diag[..c.diag_len];
        // A refusal names where: `file:line:col: error: ...`, never
        // `<document>: error: ...`.
        let located = diag
            .split(|&b| b == b'\n')
            .filter(|l| !l.is_empty())
            .all(|l| !l.starts_with(b"<document>:"));
        let code = if c.errors == 0 {
            b'O'
        } else if c.bounded {
            b'T'
        } else if located {
            b'R'
        } else {
            b'F'
        };
        self.cases += 1;
        self.out_sent = 0;
        self.out_len = line(
            &mut self.out,
            code,
            &self.c.diag[..self.c.diag_len],
            &self.dump[..items],
        );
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
        if HEADER + len > BUF {
            self.discarding = HEADER + len;
            self.answer(b'T', b"the case is larger than the staging buffer", b"");
            return true;
        }
        if self.filled < HEADER + len {
            return false;
        }
        match kind {
            KIND_TOKENS | KIND_DOCUMENT | KIND_SHEET | KIND_DECLS => self.run_case(kind, len),
            KIND_SKIP => {
                let mut why = [0u8; 256];
                let n = len.min(why.len());
                why[..n].copy_from_slice(&self.buf[HEADER..HEADER + n]);
                self.answer(b'S', &why[..n], b"");
            }
            _ => self.answer(b'F', b"a record of an unknown kind", b""),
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
        let head = b"prism-parsing: cases ";
        let mut n = head.len();
        self.out[..n].copy_from_slice(head);
        let mut d = [0u8; 10];
        let mut i = d.len();
        let mut v = self.cases;
        loop {
            i -= 1;
            d[i] = b'0' + (v % 10) as u8;
            v /= 10;
            if v == 0 {
                break;
            }
        }
        self.out[n..n + d.len() - i].copy_from_slice(&d[i..]);
        n += d.len() - i;
        self.out[n] = b'\n';
        self.out_len = n + 1;
        self.out_sent = 0;
    }
}

/// Write `<code>\t<diag>\t<items>\n` into `out`, both fields escaped
/// (`\\`, `\n`, `\t`); a field cut to fit ends `\c`. Returns its length.
fn line(out: &mut [u8; OUT], code: u8, diag: &[u8], items: &[u8]) -> usize {
    out[0] = code;
    let mut n = 1;
    for (f, cap) in [(diag, DIAG_OUT), (items, OUT - DIAG_OUT - 8)] {
        out[n] = b'\t';
        n += 1;
        let start = n;
        for &b in f {
            let esc: &[u8] = match b {
                b'\\' => b"\\\\",
                b'\n' => b"\\n",
                b'\t' => b"\\t",
                _ => core::slice::from_ref(&b),
            };
            if n + esc.len() + 2 > start + cap {
                out[n..n + 2].copy_from_slice(b"\\c");
                n += 2;
                break;
            }
            out[n..n + esc.len()].copy_from_slice(esc);
            n += esc.len();
        }
    }
    out[n] = b'\n';
    n + 1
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
    reason = "prism_parsing's module_new is the kernel's fixed eight-argument entry point"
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
                    s.answer(b'F', b"the batch ends inside a record", b"");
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
