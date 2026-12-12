//! The document timeline's clock for a live display (PIC module).
//!
//! Sends FMP `clock.time` on `clock`: the monotonic time since it started,
//! in microseconds (u64 LE), every `interval_ms`. A tick the channel cannot
//! take is dropped; the next carries the time then. The session runs its
//! animations and transitions at the times it is given (`anim.rs`), so a
//! test or the CLI gives fixed times instead and nothing reads a clock.

#![cfg_attr(any(target_os = "none", target_arch = "wasm32"), no_std)]

use core::ffi::c_void;
use core::ptr;

use abi::SyscallTable;
use fluxor_abi as abi;

use fluxor_rt::*;

/// `clock.time` (FNV-1a), the message the session's `clock` takes.
const CLOCK_TIME: u32 = fnv1a32(b"clock.time");

#[repr(C)]
struct Ticker {
    syscalls: *const SyscallTable,
    out: i32,
    interval_ms: u16,
    started: bool,
    start: u64,
    next: u64,
}

const STATE_SIZE: usize = core::mem::size_of::<Ticker>();
fluxor_rt::module_facts! { state: Ticker }

mod params_def {
    use super::Ticker;
    use fluxor_rt::p_u16;

    fluxor_rt::define_params! {
        Ticker;

        1, interval_ms, u16, 16, range 1..=1000
            => |s, d, len| { s.interval_ms = p_u16(d, len, 0, 16); };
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
    reason = "prism_ticker's module_new is the kernel's fixed eight-argument entry point"
)]
pub unsafe extern "C" fn module_new(
    _in_chan: i32,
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
        let s = &mut *(state as *mut Ticker);
        s.syscalls = syscalls as *const SyscallTable;
        s.out = out_chan;
        if !params.is_null() && params_len >= 4 && *params == 0xFE && *params.add(1) == 0x01 {
            params_def::parse_tlv(s, params, params_len);
        } else {
            params_def::set_defaults(s);
        }
        s.interval_ms = s.interval_ms.max(1);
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
    let s = unsafe { &mut *(state as *mut Ticker) };
    let sys = unsafe { &*s.syscalls };
    let now = unsafe { dev_micros(sys) };
    if !s.started {
        s.started = true;
        s.start = now;
        s.next = now;
    }
    if s.out >= 0 && now >= s.next {
        let t = (now - s.start).to_le_bytes();
        unsafe { msg_write(sys, s.out, CLOCK_TIME, t.as_ptr(), t.len() as u16) };
        let step = s.interval_ms as u64 * 1000;
        // The next tick after now: a late step skips the ticks it missed.
        s.next += step * ((now - s.next).checked_div(step).unwrap_or(0) + 1);
    }
    StepReturn::Continue
}

fluxor_rt::wasm_entry!();
