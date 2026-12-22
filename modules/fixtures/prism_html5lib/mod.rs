//! html5lib-tests tree-construction oracle (fixture PIC module).
//!
//! The conformance driver selects cases from the
//! corpus's `.dat` files and writes them as one batch; this module answers
//! one line per case, in order, so the driver can name the case behind
//! every verdict. A record is a six-byte header and its bytes:
//!
//! ```text
//! length: u32 LE | kind: u8 | 0: u8 | bytes
//! ```
//!
//! Kind 0 is a case: `[data length u32 LE][data][expected tree]`, the
//! expected tree in html5lib's `#document` form without comment or doctype
//! nodes (Prism's tree has none; the driver takes them out). Kind 1 is a
//! case the driver skips (a fragment case, the scripting flag on): its
//! bytes are the reason.
//!
//! Each case's HTML goes through the compiler's HTML front end alone
//! (`parse_html`): the later passes (CSS, fonts, layout facts) refuse what
//! they do not admit for reasons of their own, which are not the parser's.
//! The answer is a line, `<verdict>\t<detail>`, the detail escaped (`\\`,
//! `\n`, `\t`):
//!
//! ```text
//! P  the tree is the expected one
//! F  it is not (detail: Prism's dump), or the case was refused without a
//!    location (detail: the diagnostics)
//! R  refused with a location (detail: the diagnostics)
//! T  stopped on a bound: elements, attributes, depth, memory
//! S  skipped by the driver (detail: why)
//! ```
//!
//! After the last case: `prism-html5lib: <counts>`, then exit code 0 on
//! `exit`, and it finishes.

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
const OUT: usize = 2 * DUMP + 64;
const DUMP: usize = 128 * 1024;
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
    dump: [u8; DUMP],
    c: C,
}

const STATE_SIZE: usize = core::mem::size_of::<State>();
fluxor_rt::module_facts! { state: State }

impl State {
    fn sys(&self) -> &SyscallTable {
        unsafe { &*self.syscalls }
    }

    /// Answer a case: its verdict and detail, as a line.
    fn answer(&mut self, verdict: u8, detail: &[u8]) {
        self.count(verdict);
        self.out_len = line(&mut self.out, verdict, detail);
    }

    fn count(&mut self, verdict: u8) {
        if let Some(k) = VERDICTS.iter().position(|&v| v == verdict) {
            self.counts[k] += 1;
        }
        self.out_sent = 0;
    }

    /// Run the case staged at `buf[HEADER..HEADER + len]`.
    fn run_case(&mut self, len: usize) {
        let rec = HEADER..HEADER + len;
        let Some(data_len) = self.buf[rec.clone()]
            .first_chunk::<4>()
            .map(|b| u32::from_le_bytes(*b) as usize)
            .filter(|&n| n + 4 <= len)
        else {
            self.answer(b'F', b"a malformed case record");
            return;
        };
        let data = HEADER + 4..HEADER + 4 + data_len;
        let expected = data.end..rec.end;
        let c = &mut self.c;
        c.init();
        let fits = c.begin_file(b"case.html")
            && c.room() > 2 * data_len
            && c.push_src(&self.buf[data.clone()]);
        if !fits {
            self.answer(b'T', b"the case does not fit the compiler's memory");
            return;
        }
        // The input stream's newlines (`html_input.rs`); the suite's data
        // is text, not bytes, so nothing is decoded. Its references
        // resolved, as the front end resolves a document's.
        let file = c.preprocess(c.last_file());
        c.resolve_refs(file);
        c.parse_html(file);
        if c.errors > 0 {
            let diag = &c.diag[..c.diag_len];
            // A refusal names where: `file:line:col: error: ...`, never
            // `<document>: error: ...`.
            let located = diag
                .split(|&b| b == b'\n')
                .filter(|l| !l.is_empty())
                .all(|l| !l.starts_with(b"<document>:"));
            let verdict = if c.bounded {
                b'T'
            } else if located {
                b'R'
            } else {
                b'F'
            };
            self.out_len = line(&mut self.out, verdict, diag);
            self.count(verdict);
            return;
        }
        if c.room() == 0 {
            self.answer(b'T', b"the decoded text does not fit the compiler's memory");
            return;
        }
        match c.tree_dump(&mut self.dump) {
            None => self.answer(b'T', b"the tree's dump does not fit"),
            Some(n) if self.dump[..n] == self.buf[expected] => self.answer(b'P', b""),
            Some(n) => {
                self.out_len = line(&mut self.out, b'F', &self.dump[..n]);
                self.count(b'F');
            }
        }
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
            self.answer(b'T', b"the case is larger than the staging buffer");
            return true;
        }
        if self.filled < HEADER + len {
            return false;
        }
        match kind {
            KIND_CASE => self.run_case(len),
            KIND_SKIP => {
                self.out_len = line(&mut self.out, b'S', &self.buf[HEADER..HEADER + len]);
                self.count(b'S');
            }
            _ => self.answer(b'F', b"a record of an unknown kind"),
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
        let mut n = 0;
        let mut put = |out: &mut [u8; OUT], b: &[u8]| {
            out[n..n + b.len()].copy_from_slice(b);
            n += b.len();
        };
        put(&mut self.out, b"prism-html5lib:");
        let total: u32 = self.counts.iter().sum();
        let names: [&[u8]; 6] = [
            b" cases ",
            b" pass ",
            b" fail ",
            b" refused ",
            b" bound ",
            b" skipped ",
        ];
        for (k, name) in names.iter().enumerate() {
            put(&mut self.out, name);
            let v = if k == 0 { total } else { self.counts[k - 1] };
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
            put(&mut self.out, &d[i..]);
        }
        put(&mut self.out, b"\n");
        self.out_len = n;
        self.out_sent = 0;
    }
}

/// Write `<verdict>\t<detail>\n` into `out`, the detail escaped (`\\`,
/// `\n`, `\t`) and cut to fit; returns its length.
fn line(out: &mut [u8; OUT], verdict: u8, detail: &[u8]) -> usize {
    out[0] = verdict;
    out[1] = b'\t';
    let mut n = 2;
    for &b in detail {
        let esc: &[u8] = match b {
            b'\\' => b"\\\\",
            b'\n' => b"\\n",
            b'\t' => b"\\t",
            _ => core::slice::from_ref(&b),
        };
        if n + esc.len() + 1 > OUT {
            break;
        }
        out[n..n + esc.len()].copy_from_slice(esc);
        n += esc.len();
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
    reason = "prism_html5lib's module_new is the kernel's fixed eight-argument entry point"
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
                    s.answer(b'F', b"the batch ends inside a record");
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
