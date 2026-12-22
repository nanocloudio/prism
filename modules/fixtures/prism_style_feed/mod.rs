//! Style feed (fixture PIC module): one message to a session, after a
//! wait, to restyle the document it compiled while it runs or change its
//! HTML.

#![cfg_attr(any(target_os = "none", target_arch = "wasm32"), no_std)]

use core::ffi::c_void;
use core::ptr;

use abi::SyscallTable;
use fluxor_abi as abi;

use abi::contracts::storage::fs;
use fluxor_rt::*;

const CSS_BYTES: usize = 4096;
const PATH_BYTES: usize = 240;
/// An FMP message's most.
const HTML_BYTES: usize = 65535;

/// FNV-1a 32: the FMP message type of `document.style`.
const fn fnv(name: &[u8]) -> u32 {
    let mut h: u32 = 0x811c_9dc5;
    let mut i = 0;
    while i < name.len() {
        h ^= name[i] as u32;
        h = h.wrapping_mul(0x0100_0193);
        i += 1;
    }
    h
}
const MSG_STYLE: u32 = fnv(b"document.style");
const MSG_HTML: u32 = fnv(b"document.html");

#[repr(C)]
struct Feed {
    syscalls: *const SyscallTable,
    out: i32,
    css: [u8; CSS_BYTES],
    css_len: usize,
    path: [u8; PATH_BYTES],
    path_len: usize,
    html: [u8; HTML_BYTES],
    html_len: usize,
    after_ms: u32,
    start: u64,
    sent: bool,
}

fluxor_rt::module_facts! { state: Feed }

mod params_def {
    use super::p_u32;
    use super::Feed;

    fluxor_rt::define_params! {
        Feed;

        1, css, str, 0
            => |s, d, len| {
                let n = len.min(super::CSS_BYTES);
                core::ptr::copy_nonoverlapping(d, s.css.as_mut_ptr(), n);
                s.css_len = n;
            };
        2, after_ms, u32, 1000
            => |s, d, len| { s.after_ms = p_u32(d, len, 0, 1000); };
        3, html_from, str, 0
            => |s, d, len| {
                let n = len.min(super::PATH_BYTES);
                core::ptr::copy_nonoverlapping(d, s.path.as_mut_ptr(), n);
                s.path_len = n;
            };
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
    reason = "prism_style_feed's module_new is the kernel's fixed eight-argument entry point"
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
        s.start = dev_micros(&*s.syscalls);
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
    let now = unsafe { dev_micros(sys) };
    let after = s.after_ms as u64 * 1000;
    let waited = now.saturating_sub(s.start);
    if waited < after {
        let wait = (after - waited).min(u32::MAX as u64) as u32;
        unsafe { dev_wake_in(sys, wait) };
        return StepReturn::Continue;
    }
    let sent = if s.path_len > 0 {
        if s.html_len == 0 && !read_html(s, sys) {
            return StepReturn::error(-5);
        }
        unsafe { msg_write(sys, s.out, MSG_HTML, s.html.as_ptr(), s.html_len as u16) }
    } else {
        unsafe { msg_write(sys, s.out, MSG_STYLE, s.css.as_ptr(), s.css_len as u16) }
    };
    if sent == abi::answer::RETRY {
        // The channel is full: its drain steps the feed again.
        return StepReturn::Continue;
    }
    if sent < 0 {
        return StepReturn::error(sent);
    }
    s.sent = true;
    StepReturn::Done
}

/// Read the `html_from` file whole.
fn read_html(s: &mut Feed, sys: &SyscallTable) -> bool {
    let mut p = [0u8; PATH_BYTES + 1];
    p[..s.path_len].copy_from_slice(&s.path[..s.path_len]);
    let fd = unsafe {
        (sys.provider_call)(-1, fs::OPEN, p.as_mut_ptr(), s.path_len, ptr::null_mut(), 0)
    };
    if fd < 0 {
        return false;
    }
    loop {
        let room = HTML_BYTES - s.html_len;
        if room == 0 {
            break;
        }
        let r = unsafe {
            (sys.provider_call)(
                fd,
                fs::READ,
                ptr::null_mut(),
                0,
                s.html.as_mut_ptr().add(s.html_len),
                room.min(4096),
            )
        };
        if r <= 0 {
            break;
        }
        s.html_len += r as usize;
    }
    unsafe { (sys.provider_call)(fd, fs::CLOSE, ptr::null_mut(), 0, ptr::null_mut(), 0) };
    s.html_len > 0
}

fluxor_rt::wasm_entry!();
