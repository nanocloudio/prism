//! CommonMark spec oracle (fixture PIC module).
//!
//! The driver takes the examples of the
//! CommonMark spec (`spec.json`) and the GFM spec's extension examples and
//! writes them as one batch; this module converts each with the Markdown
//! front end's converter (`modules/common/markdown.rs`) and answers with
//! the HTML, in order. The driver compares, by the spec's normalisation.
//! A record is a six-byte header and its bytes:
//!
//! ```text
//! length: u32 LE | kind: u8 | flags: u8 | markdown
//! ```
//!
//! Kind 0 is a case; flag 1 turns GFM's extensions on. The answer is
//! `[verdict u8][length u32 LE][bytes]`: `O` and the HTML, or `T` (a table
//! of the converter filled) and the line it stopped at. After the last
//! case, exit code 0 on `exit`, and it finishes.

#![cfg_attr(any(target_os = "none", target_arch = "wasm32"), no_std)]

use core::ffi::c_void;
use core::ptr;

use abi::SyscallTable;
use fluxor_abi as abi;

use fluxor_rt::*;

#[path = "../../common/char_refs.rs"]
pub mod char_refs;
#[path = "../../common/entities.rs"]
pub mod entities;
#[path = "../../common/markdown.rs"]
pub mod markdown;

const HEADER: usize = 6;
/// The largest record staged; a larger one is answered `T` and dropped.
const BUF: usize = 256 * 1024;
const OUT: usize = 512 * 1024;
const READ_CHUNK: usize = 16 * 1024;

const PH_CASES: u8 = 0;
const PH_EXIT: u8 = 2;
const PH_DONE: u8 = 3;

#[repr(C)]
struct State {
    syscalls: *const SyscallTable,
    input: i32,
    report: i32,
    exit: i32,
    phase: u8,
    filled: usize,
    discarding: usize,
    out_len: usize,
    out_sent: usize,
    exit_sent: usize,
    buf: [u8; BUF],
    out: [u8; OUT],
    md: markdown::Md,
}

const STATE_SIZE: usize = core::mem::size_of::<State>();
fluxor_rt::module_facts! { state: State }

impl State {
    fn sys(&self) -> &SyscallTable {
        unsafe { &*self.syscalls }
    }

    /// The answer: its verdict and length, then what the converter wrote
    /// (already in `out[5..]`).
    fn answer(&mut self, verdict: u8, len: usize) {
        self.out[0] = verdict;
        self.out[1..5].copy_from_slice(&(len as u32).to_le_bytes());
        self.out_len = 5 + len;
        self.out_sent = 0;
    }

    fn bound(&mut self, line: u32) {
        let mut d = [0u8; 10];
        let mut i = d.len();
        let mut v = line;
        loop {
            i -= 1;
            d[i] = b'0' + (v % 10) as u8;
            v /= 10;
            if v == 0 {
                break;
            }
        }
        let n = d.len() - i;
        self.out[5..5 + n].copy_from_slice(&d[i..]);
        self.answer(b'T', n);
    }

    fn run_case(&mut self, len: usize, flags: u8) {
        let State { buf, out, md, .. } = self;
        md.gfm = flags & 1 != 0;
        let mut o = markdown::Out {
            buf: &mut out[5..],
            len: 0,
            over: false,
        };
        match md.convert(&buf[HEADER..HEADER + len], &mut o) {
            Ok(()) => {
                let n = o.len;
                self.answer(b'O', n);
            }
            Err(b) => self.bound(b.line),
        }
    }

    /// Drop the buffer's first `n` bytes, by bytes (`copy_within`'s panic
    /// message would be a table of pointers in a PIC module).
    fn shift(&mut self, n: usize) {
        for k in n..self.filled {
            self.buf[k - n] = self.buf[k];
        }
    }

    fn drain_one(&mut self) -> bool {
        if self.discarding > 0 {
            let n = self.discarding.min(self.filled);
            self.shift(n);
            self.filled -= n;
            self.discarding -= n;
            return false;
        }
        if self.filled < HEADER {
            return false;
        }
        let len = u32::from_le_bytes([self.buf[0], self.buf[1], self.buf[2], self.buf[3]]) as usize;
        let flags = self.buf[5];
        if HEADER + len > BUF {
            self.discarding = HEADER + len;
            self.bound(0);
            return true;
        }
        if self.filled < HEADER + len {
            return false;
        }
        self.run_case(len, flags);
        self.shift(HEADER + len);
        self.filled -= HEADER + len;
        true
    }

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
    reason = "prism_commonmark's module_new is the kernel's fixed eight-argument entry point"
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
                s.phase = PH_EXIT;
                return again(s.sys());
            }
            StepReturn::Continue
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
