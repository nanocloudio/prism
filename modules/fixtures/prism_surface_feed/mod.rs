//! Surface feed (fixture PIC module): one Surface Traits record, for a
//! surface of any size and device pixel ratio, so a session on the host can
//! be given the surfaces no terminal has.

#![cfg_attr(any(target_os = "none", target_arch = "wasm32"), no_std)]

use core::ffi::c_void;
use core::ptr;

use abi::SyscallTable;
use fluxor_abi as abi;

use abi::contracts::input::surface_traits as st;
use fluxor_rt::*;

#[repr(C)]
struct Feed {
    syscalls: *const SyscallTable,
    out: i32,
    width: u16,
    height: u16,
    dpr_eighths: u8,
    sent: bool,
}

fluxor_rt::module_facts! { state: Feed }

mod params_def {
    use super::p_u32;
    use super::Feed;

    fluxor_rt::define_params! {
        Feed;

        1, width, u32, 800, max 65535
            => |s, d, len| { s.width = p_u32(d, len, 0, 800) as u16; };
        2, height, u32, 480, max 65535
            => |s, d, len| { s.height = p_u32(d, len, 0, 480) as u16; };
        3, dpr_eighths, u32, 8, max 255
            => |s, d, len| { s.dpr_eighths = p_u32(d, len, 0, 8) as u8; };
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
    reason = "prism_surface_feed's module_new is the kernel's fixed eight-argument entry point"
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
        if state.is_null() || state_size < core::mem::size_of::<Feed>() {
            return -3;
        }
        ptr::write_bytes(state, 0, core::mem::size_of::<Feed>());
        let s = &mut *(state as *mut Feed);
        s.syscalls = syscalls as *const SyscallTable;
        s.out = out_chan;
        if !params.is_null() && params_len >= 4 && *params == 0xFE && *params.add(1) == 0x01 {
            params_def::parse_tlv(s, params, params_len);
        } else {
            params_def::set_defaults(s);
        }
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
    let s = unsafe { &mut *(state as *mut Feed) };
    let sys = unsafe { &*s.syscalls };
    if s.sent || s.out < 0 {
        return StepReturn::Done;
    }
    let record = st::encode(&st::Traits {
        orientation: st::orientation_for(s.width, s.height),
        size_class_w: st::size_class_for(s.width, st::SIZE_REGULAR),
        size_class_h: st::size_class_for(s.height, st::SIZE_REGULAR),
        viewport_w_px: s.width,
        viewport_h_px: s.height,
        modalities: 0,
        gamepad_count: 0,
        audio_channels: 0,
        audio_rate_hz: 0,
        epoch: 1,
        authority: st::AUTHORITY_PANEL,
        display_count: 1,
        dpr_eighths: s.dpr_eighths,
    });
    // A record is written whole or not at all; tried again while it is not.
    let n = unsafe { (sys.channel_write)(s.out, record.as_ptr(), record.len()) };
    if n != record.len() as i32 {
        return StepReturn::Continue;
    }
    s.sent = true;
    StepReturn::Done
}

fluxor_rt::wasm_entry!();
