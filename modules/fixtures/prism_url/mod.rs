//! URL parsing oracle (fixture PIC module).
//!
//! Holds the loader's URL parsing (`modules/common/resource.rs`:
//! `url_preprocess`, `resolve`, `http_authority`, `http_target`) to WPT's
//! `url/resources/urltestdata.json`. The driver
//! writes each case as a record; this module answers what the loader makes
//! of it, in the loader's own order (`prism_loader` `start` and
//! `http_start`), and what the compiler hands the loader for a reference in
//! a file fetched over http(s) (`prism_compile` `driver.rs` `beside`). The
//! driver compares each with the URL Standard's serialisation.
//!
//! A case record: `base length: u32 LE | input length: u32 LE | base |
//! input` (an empty base is none). Two answers a case, the loader's then
//! the compiler's: `[kind u8][length u32 LE][bytes]`, the kinds:
//!
//! - `H`: an http(s) URL the loader would fetch: its origin then the request
//!   target, the URL it sends (`http_authority`, `http_target`);
//! - `X`: resolved to a URL of another scheme (the URL as resolved);
//! - `M`: not resolved (`UrlError::Malformed`); `T`: past the buffer;
//! - `A`: an http(s) URL whose authority does not parse
//!   (`HttpUrlError::Malformed`); `U`: one the loader refuses
//!   (`HttpUrlError::Unsupported`: IDNA, IPv6, a numeric or percent-encoded
//!   host, credentials, `^`);
//! - `C` (the compiler's only): a reference the compiler does not resolve
//!   (what the URL parser rewrites first), or none (no http(s) base);
//!   `N`: resolved to a URL that is not http(s), which `beside` does not
//!   fetch over the network.
//!
//! After the last case, exit code 0 on `exit`, and it finishes.

#![cfg_attr(any(target_os = "none", target_arch = "wasm32"), no_std)]

use core::ffi::c_void;
use core::ptr;

use abi::SyscallTable;
use fluxor_abi as abi;

use fluxor_rt::*;

#[path = "../../common/resource.rs"]
pub mod resource;

use resource::{scheme, HttpUrlError, Out, UrlError};

const HEADER: usize = 8;
/// The loader's sizes (`prism_loader`: `BASE_MAX`, `TARGET_MAX`,
/// `AUTHORITY_MAX`).
const BASE_MAX: usize = 1024;
const TARGET_MAX: usize = 7680;
const AUTHORITY_MAX: usize = 255;
const BUF: usize = 64 * 1024;
/// The compiler's longest path (`prism_compile` `fonts.rs` `MAX_PATH`).
const MAX_PATH: usize = 240;
const OUT: usize = 4 * TARGET_MAX;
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
    lb: Loader,
    rel: [u8; TARGET_MAX],
}

/// The loader's buffers for one request, sized as its own.
#[repr(C)]
struct Loader {
    base: [u8; BASE_MAX],
    target: [u8; TARGET_MAX],
    url: [u8; TARGET_MAX],
    hout: [u8; TARGET_MAX],
}

const STATE_SIZE: usize = core::mem::size_of::<State>();
fluxor_rt::module_facts! { state: State }

/// What the loader makes of `target` against `base` (both copied in, as
/// its slots hold them), its answer kind and bytes written to `out`.
impl Loader {
    fn url(&mut self, base_in: &[u8], target_in: &[u8], out: &mut [u8]) -> (u8, usize) {
        let Loader {
            base,
            target,
            url,
            hout,
        } = self;
        if base_in.len() > BASE_MAX || target_in.len() > TARGET_MAX {
            return (b'T', 0);
        }
        base[..base_in.len()].copy_from_slice(base_in);
        target[..target_in.len()].copy_from_slice(target_in);
        // `start`: the URL parser's own work first, then the resolution.
        let base_len = resource::url_preprocess(base, base_in.len(), b"");
        let bs = resource::split(&base[..base_len]).scheme.unwrap_or(&[]);
        let mut sb = [0u8; 8];
        let sn = bs.len().min(sb.len());
        sb[..sn].copy_from_slice(&bs[..sn]);
        let target_len = resource::url_preprocess(target, target_in.len(), &sb[..sn]);
        let mut o = Out::new(url);
        let r = resource::resolve(&base[..base_len], &target[..target_len], &mut o);
        let url_len = o.len;
        match r {
            Ok(()) => {}
            Err(UrlError::TooLong) => return (b'T', 0),
            Err(UrlError::Malformed) => return (b'M', 0),
        }
        let u = &url[..url_len];
        let kind = resource::split(u)
            .scheme
            .map_or(scheme::OTHER, resource::scheme_kind);
        if kind != scheme::HTTP && kind != scheme::HTTPS {
            let n = url_len.min(out.len());
            out[..n].copy_from_slice(&u[..n]);
            return (b'X', n);
        }
        // `http_start`: the authority, the URL rebuilt on its origin, then the
        // request target.
        let mut ob = [0u8; AUTHORITY_MAX + 16];
        let mut db = [0u8; AUTHORITY_MAX + 8];
        let mut oo = Out::new(&mut ob);
        let mut dd = Out::new(&mut db);
        let r = resource::http_authority(u, &mut oo, &mut dd);
        let on = oo.len;
        match r {
            Ok(_) => {}
            Err(HttpUrlError::Malformed) => return (b'A', 0),
            Err(HttpUrlError::Unsupported) => return (b'U', 0),
        }
        let rest = resource::split(u)
            .authority
            .map_or(0, |a| a.as_ptr() as usize + a.len() - u.as_ptr() as usize);
        let mut o = Out::new(hout);
        o.put(&ob[..on]);
        o.put(&u[rest..]);
        let (n, over) = (o.len, o.over);
        if over || n > TARGET_MAX {
            return (b'T', 0);
        }
        let mut w = Out::new(out);
        w.put(&ob[..on]);
        resource::http_target(&hout[..n], &mut w);
        if w.over {
            return (b'T', 0);
        }
        (b'H', w.len)
    }
}

/// Whether `u` is an http(s) URL as the compiler tells (`fetch::is_net`).
fn is_net(u: &[u8]) -> bool {
    let starts = |p: &[u8]| u.len() > p.len() && resource::eq_ci(&u[..p.len()], p);
    starts(b"http:") || starts(b"https:")
}

impl State {
    fn sys(&self) -> &SyscallTable {
        unsafe { &*self.syscalls }
    }

    /// Append an answer whose bytes are already at `out[out_len + 5..]`.
    fn answer(&mut self, kind: u8, len: usize) {
        let at = self.out_len;
        self.out[at] = kind;
        self.out[at + 1..at + 5].copy_from_slice(&(len as u32).to_le_bytes());
        self.out_len = at + 5 + len;
    }

    fn run_case(&mut self, bl: usize, il: usize) {
        self.out_len = 0;
        self.out_sent = 0;
        let State {
            buf, out, lb, rel, ..
        } = self;
        let b = &buf[HEADER..HEADER + bl];
        let i = &buf[HEADER + bl..HEADER + bl + il];
        let (k, n) = lb.url(b, i, &mut out[5..OUT / 2]);
        // The compiler's (`beside`): a reference in a file fetched over
        // http(s) is resolved against its URL unless it is http(s) itself;
        // what the URL parser would rewrite first is not resolved.
        let dst = &mut out[OUT / 2 + 5..];
        let (ck, cn) = if !is_net(b) {
            (b'C', 0)
        } else if is_net(i) {
            lb.url(b, i, dst)
        } else if i.len() > MAX_PATH || i.iter().any(|&c| c <= b' ' || c >= 0x7F || c == b'\\') {
            (b'C', 0)
        } else {
            // `beside` makes the URL parser's rewrites against the base's
            // scheme first, as the loader does.
            let mut pre = [0u8; MAX_PATH];
            pre[..i.len()].copy_from_slice(i);
            let scheme = resource::split(b).scheme.unwrap_or(&[]);
            let pn = resource::url_preprocess(&mut pre, i.len(), scheme);
            let mut o = Out::new(rel);
            match resource::resolve(b, &pre[..pn], &mut o) {
                Ok(()) => {
                    let rn = o.len;
                    if is_net(&rel[..rn]) {
                        lb.url(b, &rel[..rn], dst)
                    } else {
                        (b'N', 0)
                    }
                }
                Err(_) => (b'C', 0),
            }
        };
        self.answer(k, n);
        // The compiler's answer, moved down behind the loader's.
        let at = self.out_len + 5;
        for j in 0..cn {
            self.out[at + j] = self.out[OUT / 2 + 5 + j];
        }
        self.answer(ck, cn);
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
        let bl = u32::from_le_bytes([self.buf[0], self.buf[1], self.buf[2], self.buf[3]]) as usize;
        let il = u32::from_le_bytes([self.buf[4], self.buf[5], self.buf[6], self.buf[7]]) as usize;
        if HEADER + bl + il > BUF {
            self.discarding = HEADER + bl + il;
            self.out_len = 0;
            self.out_sent = 0;
            self.answer(b'T', 0);
            self.answer(b'T', 0);
            return true;
        }
        if self.filled < HEADER + bl + il {
            return false;
        }
        self.run_case(bl, il);
        self.shift(HEADER + bl + il);
        self.filled -= HEADER + bl + il;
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
    reason = "prism_url's module_new is the kernel's fixed eight-argument entry point"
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
