//! A stand-in image decoder for the host lanes: answers
//! a decode request from a precomputed decode, keyed by the request
//! body's hash. See manifest.toml.

#![cfg_attr(any(target_os = "none", target_arch = "wasm32"), no_std)]

use core::ffi::c_void;
use core::ptr;

use abi::contracts::exchange as ex;
use abi::contracts::storage::fs;
use abi::contracts::video_raster as vr;
use abi::kernel_abi::answer;
use abi::SyscallTable;
use fluxor_abi as abi;

use fluxor_rt::*;

const DIR_MAX: usize = 512;
const DEFAULT_MAX_BYTES: u32 = 2 << 20;
/// Body records sent a step.
const STEP_CHUNKS: usize = 8;

/// Taking a request's body.
const P_IDLE: u8 = 0;
const P_BODY: u8 = 1;
/// Answering from the fixture file.
const P_ANSWER: u8 = 2;

#[repr(C)]
struct Fixture {
    syscalls: *const SyscallTable,
    req_in: i32,
    resp_out: i32,
    dir: [u8; DIR_MAX],
    dir_len: usize,
    /// One fixture answered for every body (`fixed`): the fixed-image
    /// test handler.
    fixed: [u8; DIR_MAX],
    fixed_len: usize,
    max_bytes: u32,
    phase: u8,
    id: ex::ExchangeId,
    /// The body's hash and length so far, and whether `accept` asked for
    /// RGBA8.
    hash: u64,
    got: u64,
    rgba: bool,
    /// Request-body credit granted and not yet used.
    granted: u64,
    /// Response credit, the file, its length and what has gone.
    credit: u64,
    file: i32,
    total: u64,
    sent: u64,
    /// A request record read and not yet taken (it needs the outbox).
    held: usize,
    rin: [u8; ex::RECORD_MAX],
    out: [u8; ex::RECORD_MAX],
    outbox: ExchangeOutbox,
    /// The answer a record `resp_out` can never carry was refused with, 0
    /// while none was: the step that met it fails.
    refused: i32,
}

fluxor_rt::module_facts! { state: Fixture }

mod params_def {
    use super::p_u32;
    use super::Fixture;

    fluxor_rt::define_params! {
        Fixture;

        1, dir, str, 0
            => |s, d, len| {
                let n = len.min(super::DIR_MAX);
                core::ptr::copy_nonoverlapping(d, s.dir.as_mut_ptr(), n);
                s.dir_len = n;
            };
        2, max_bytes, u32, 2097152
            => |s, d, len| { s.max_bytes = p_u32(d, len, 0, super::DEFAULT_MAX_BYTES); };
        3, fixed, str, 0
            => |s, d, len| {
                let n = len.min(super::DIR_MAX);
                core::ptr::copy_nonoverlapping(d, s.fixed.as_mut_ptr(), n);
                s.fixed_len = n;
            };
    }
}

fn fnv(mut h: u64, b: &[u8]) -> u64 {
    for &c in b {
        h = (h ^ c as u64).wrapping_mul(0x0100_0000_01b3);
    }
    h
}
const FNV_START: u64 = 0xcbf2_9ce4_8422_2325;

impl Fixture {
    fn sys(&self) -> &SyscallTable {
        unsafe { &*self.syscalls }
    }

    fn send(&mut self, n: usize) {
        if n > 0 && self.refused == 0 {
            let sys = unsafe { &*self.syscalls };
            if let Err(rc) = unsafe { self.outbox.send(sys, self.resp_out, &self.out, n) } {
                self.refused = rc;
            }
        }
    }

    /// End the exchange at hand with `outcome`, `RAISED`, `error` `err`.
    fn refuse(&mut self, id: ex::ExchangeId, outcome: u8, err: &[u8]) {
        let at = ex::response_body_at(0);
        let mut w = ex::MetaWriter::new(&mut self.out[at..]);
        w.put(b"error", err);
        let ml = w.finish().unwrap_or(0);
        let n = ex::seal_response_in_place::<ex::Plain>(
            &id,
            ex::flag::RAISED,
            outcome,
            0,
            ml,
            0,
            &mut self.out,
        )
        .unwrap_or(0);
        self.send(n);
        if id == self.id {
            self.close();
            self.phase = P_IDLE;
        }
    }

    fn close(&mut self) {
        if self.file >= 0 {
            let sys = self.sys();
            unsafe {
                (sys.provider_call)(self.file, fs::CLOSE, ptr::null_mut(), 0, ptr::null_mut(), 0)
            };
        }
        self.file = -1;
    }

    /// Take one request record. False when it needs the outbox, which is
    /// holding.
    fn take(&mut self, len: usize) -> bool {
        let Ok(rec) = ex::parse_request::<ex::Plain>(&self.rin[..len]) else {
            return true;
        };
        match rec {
            ex::Record::Head(h) => {
                if self.outbox.holding() {
                    return false;
                }
                let id = h.id;
                if self.phase != P_IDLE {
                    let n = ex::write_refusal(&id, ex::outcome::BUSY, &mut self.out).unwrap_or(0);
                    self.send(n);
                    return true;
                }
                let accept = ex::meta_get(h.meta, ex::META_ACCEPT).unwrap_or(&[]);
                self.rgba = accept
                    .windows(12)
                    .any(|w| w.eq_ignore_ascii_case(b"format=rgba8"));
                self.id = id;
                self.credit = h.resp_credit as u64;
                self.hash = fnv(FNV_START, h.body);
                self.got = h.body.len() as u64;
                self.granted = 0;
                let more = h.flags & ex::flag::MORE != 0;
                self.phase = P_BODY;
                if !more {
                    self.lookup();
                } else {
                    // The rest of the body, up to `max_bytes`.
                    let room = (self.max_bytes as u64).saturating_sub(self.got);
                    let n = ex::write_credit(&id, room.min(u32::MAX as u64) as u32, &mut self.out)
                        .unwrap_or(0);
                    self.send(n);
                    self.granted = room;
                }
            }
            ex::Record::Body { id, flags, data } if id == self.id && self.phase == P_BODY => {
                if self.outbox.holding() {
                    return false;
                }
                if data.len() as u64 > self.granted {
                    self.refuse(id, ex::outcome::TOO_LARGE, b"too_large");
                    return true;
                }
                self.granted -= data.len() as u64;
                self.hash = fnv(self.hash, data);
                self.got += data.len() as u64;
                if flags & ex::flag::MORE == 0 {
                    self.lookup();
                }
            }
            ex::Record::Credit { id, bytes } if id == self.id => {
                self.credit += bytes as u64;
            }
            ex::Record::Abort { id, .. } if id == self.id => {
                self.close();
                self.phase = P_IDLE;
            }
            _ => {}
        }
        true
    }

    /// The body is whole: open its fixture and answer its HEAD.
    fn lookup(&mut self) {
        let id = self.id;
        if !self.rgba {
            self.refuse(id, ex::outcome::REFUSED, b"unsupported");
            return;
        }
        let mut p = [0u8; DIR_MAX + 24];
        let n = self.dir_len;
        p[..n].copy_from_slice(&self.dir[..n]);
        p[n] = b'/';
        const HEX: &[u8; 16] = b"0123456789abcdef";
        for i in 0..16 {
            p[n + 1 + i] = HEX[(self.hash >> (60 - 4 * i) & 15) as usize];
        }
        p[n + 17..n + 21].copy_from_slice(b".srf");
        let len = n + 21;
        let mut fp = [0u8; DIR_MAX];
        let fl = self.fixed_len;
        fp[..fl].copy_from_slice(&self.fixed[..fl]);
        let (path, len) = if fl > 0 {
            (&mut fp[..], fl)
        } else {
            (&mut p[..], len)
        };
        let sys = unsafe { &*self.syscalls };
        let file = unsafe {
            (sys.provider_call)(-1, fs::OPEN, path.as_mut_ptr(), len, ptr::null_mut(), 0)
        };
        if file < 0 {
            self.refuse(id, ex::outcome::REFUSED, b"no-fixture");
            return;
        }
        self.file = file;
        let mut st = [0u8; fs::stat::LEN];
        let r = unsafe {
            (sys.provider_call)(
                file,
                fs::STAT,
                st.as_mut_ptr(),
                st.len(),
                ptr::null_mut(),
                0,
            )
        };
        let Some(stat) = (if r == 0 { fs::Stat::decode(&st) } else { None }) else {
            self.refuse(id, ex::outcome::FAILED, b"no-fixture");
            return;
        };
        self.total = stat.size;
        self.sent = 0;
        // Each decode answered, by its key: the lane counts them (an image
        // a live edit keeps is not asked for again).
        let mut m = *b"[prism_image_fixture] decoded ................";
        m[30..46].copy_from_slice(&p[n + 1..n + 17]);
        unsafe { dev_log(sys, 3, m.as_ptr(), m.len()) };
        let at = ex::response_body_at(0);
        let mut w = ex::MetaWriter::new(&mut self.out[at..]);
        // No `content-length`: a requester asking for the header first
        // (the session) takes the rest under the credit it grants then.
        w.put(ex::META_CONTENT_TYPE, vr::MEDIA_TYPE.as_bytes());
        let ml = w.finish().unwrap_or(0);
        let flags = if self.total > 0 { ex::flag::MORE } else { 0 };
        let n = ex::seal_response_in_place::<ex::Plain>(
            &id,
            flags,
            ex::outcome::OK,
            0,
            ml,
            0,
            &mut self.out,
        )
        .unwrap_or(0);
        self.send(n);
        if self.total == 0 {
            self.close();
            self.phase = P_IDLE;
        } else {
            self.phase = P_ANSWER;
        }
    }

    /// The fixture's bytes under the requester's credit.
    /// Answer on, a chunk at a time: whether the chunks a step sends ran
    /// out with the answer still under way.
    fn answer(&mut self) -> bool {
        for _ in 0..STEP_CHUNKS {
            if self.phase != P_ANSWER || self.outbox.holding() || self.credit == 0 {
                return false;
            }
            let cap = (ex::RECORD_MAX - ex::HDR)
                .min((self.total - self.sent) as usize)
                .min(self.credit.min(usize::MAX as u64) as usize);
            let sys = unsafe { &*self.syscalls };
            let r = unsafe {
                (sys.provider_call)(
                    self.file,
                    fs::READ,
                    ptr::null_mut(),
                    0,
                    self.out.as_mut_ptr().add(ex::HDR),
                    cap,
                )
            };
            if r == answer::RETRY {
                return false;
            }
            let id = self.id;
            if r <= 0 {
                let n = ex::write_abort(&id, ex::abort::FAILED, &mut self.out).unwrap_or(0);
                self.send(n);
                self.close();
                self.phase = P_IDLE;
                return false;
            }
            let r = r as u64;
            self.sent += r;
            self.credit -= r;
            let more = if self.sent < self.total {
                ex::flag::MORE
            } else {
                0
            };
            let n = ex::seal_body(&id, more, r as usize, &mut self.out).unwrap_or(0);
            self.send(n);
            if more == 0 {
                self.close();
                self.phase = P_IDLE;
            }
        }
        self.phase == P_ANSWER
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
    reason = "prism_image_fixture's module_new is the kernel's fixed eight-argument entry point"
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
        if state.is_null() || state_size < core::mem::size_of::<Fixture>() {
            return -3;
        }
        ptr::write_bytes(state, 0, core::mem::size_of::<Fixture>());
        let s = &mut *(state as *mut Fixture);
        s.syscalls = syscalls as *const SyscallTable;
        s.req_in = in_chan;
        s.resp_out = out_chan;
        s.file = -1;
        s.max_bytes = DEFAULT_MAX_BYTES;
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
    let s = unsafe { &mut *(state as *mut Fixture) };
    if s.req_in < 0 || s.resp_out < 0 {
        return StepReturn::error(-4);
    }
    let sys = unsafe { &*s.syscalls };
    // A record the response port can never carry fails the step.
    match unsafe { s.outbox.flush(sys, s.resp_out, &s.out) } {
        Ok(true) => {}
        Ok(false) => return StepReturn::Continue,
        Err(rc) => return StepReturn::error(rc),
    }
    // Eight records a step; records left unread wake nothing.
    let mut unread = true;
    for _ in 0..8 {
        if s.held == 0 {
            let p = unsafe { (sys.channel_poll)(s.req_in, POLL_IN) };
            if p <= 0 || (p as u32 & POLL_IN) == 0 {
                unread = false;
                break;
            }
            let n = unsafe { (sys.channel_read)(s.req_in, s.rin.as_mut_ptr(), ex::RECORD_MAX) };
            if n <= 0 {
                unread = false;
                break;
            }
            s.held = n as usize;
        }
        if !s.take(s.held) {
            // Needs the outbox: kept in `rin`, taken again once it drains.
            unread = false;
            break;
        }
        s.held = 0;
    }
    let answering = s.answer();
    if s.refused != 0 {
        return StepReturn::error(s.refused);
    }
    if unread || answering {
        unsafe { dev_wake_self(sys) };
    }
    StepReturn::Continue
}
