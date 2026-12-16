//! Shaping probe (fixture PIC module): Prism's shaper, line by line, written
//! as HarfBuzz writes its results, for comparison with HarfBuzz.

#![cfg_attr(any(target_os = "none", target_arch = "wasm32"), no_std)]

use core::ffi::c_void;
use core::ptr;

use abi::SyscallTable;
use fluxor_abi as abi;

use fluxor_rt::*;

#[path = "../../common/draw.rs"]
pub mod draw;
#[path = "../../common/fonts.rs"]
pub mod fonts;
#[path = "../../common/profile.rs"]
pub mod profile;
#[path = "../../common/shape.rs"]
pub mod shape;
#[path = "../../common/tables.rs"]
pub mod tables;
#[path = "../../common/text_out.rs"]
pub mod text_out;
#[path = "../../common/tier.rs"]
pub mod tier;
use draw::fixed;

use text_out::Out;

const TEXT_BYTES: usize = 4096;
const OUT_BYTES: usize = 64 * 1024;
const MAX_LINE: usize = 512;
const WRITE_CHUNK: usize = 4096;
/// The heap holds the pack.
const ARENA_BYTES: u32 = 32 * 1024 * 1024;

#[repr(C)]
struct Probe {
    syscalls: *const SyscallTable,
    out: i32,
    fonts: fonts::Fonts,
    text: [u8; TEXT_BYTES],
    text_len: usize,
    features: [u8; 256],
    features_len: usize,
    done: bool,
    len: usize,
    cursor: usize,
    buf: [u8; OUT_BYTES],
    shaped: shape::Buffer<MAX_LINE>,
}

fluxor_rt::module_facts! { state: Probe, arena: ARENA_BYTES }

mod params_def {
    use super::Probe;

    fluxor_rt::define_params! {
        Probe;

        1, fonts, str, 0
            => |s, d, len| { s.fonts.set_param(core::slice::from_raw_parts(d, len)); };
        2, text, str, 0
            => |s, d, len| {
                let n = len.min(super::TEXT_BYTES);
                core::ptr::copy_nonoverlapping(d, s.text.as_mut_ptr(), n);
                s.text_len = n;
            };
        3, features, str, 0
            => |s, d, len| {
                let n = len.min(256);
                core::ptr::copy_nonoverlapping(d, s.features.as_mut_ptr(), n);
                s.features_len = n;
            };
    }
}

fn decode(s: &[u8]) -> (u32, usize) {
    let b = s[0];
    let (len, init) = match b {
        0x00..=0x7F => return (b as u32, 1),
        0xC2..=0xDF => (2, (b & 0x1F) as u32),
        0xE0..=0xEF => (3, (b & 0x0F) as u32),
        0xF0..=0xF4 => (4, (b & 0x07) as u32),
        _ => return (0xFFFD, 1),
    };
    if s.len() < len {
        return (0xFFFD, 1);
    }
    let mut cp = init;
    for &c in &s[1..len] {
        cp = cp << 6 | (c & 0x3F) as u32;
    }
    (cp, len)
}

/// `tag=value` settings, comma-separated.
fn features(spec: &[u8]) -> shape::Features {
    let mut f = shape::Features::defaults();
    for item in spec.split(|&c| c == b',') {
        let item: &[u8] = {
            let mut s = item;
            while let [b' ', r @ ..] = s {
                s = r;
            }
            s
        };
        if item.len() < 6 || item[4] != b'=' {
            continue;
        }
        let t = shape::tag(&[item[0], item[1], item[2], item[3]]);
        let mut v = 0u16;
        for &c in &item[5..] {
            if c.is_ascii_digit() {
                v = v * 10 + (c - b'0') as u16;
            }
        }
        f.set(t, v);
    }
    f
}

fn int(out: &mut Out, v: i32) {
    if v < 0 {
        out.bytes(b"-");
    }
    out.uint(v.unsigned_abs());
}

fn run(s: &mut Probe) {
    let mut out = Out {
        buf: &mut s.buf,
        len: 0,
    };
    let Some(pack) = s.fonts.pack(0) else {
        out.bytes(b"no pack\n");
        s.len = out.len;
        return;
    };
    let face = shape::Face::new(pack);
    let feats = features(&s.features[..s.features_len]);
    let text = s.text;
    for line in text[..s.text_len].split(|&c| c == b'\n') {
        if line.is_empty() {
            continue;
        }
        let mut cps = [0u32; MAX_LINE];
        let mut n = 0;
        let mut i = 0;
        let mut script = shape::Script::Common;
        while i < line.len() && n < MAX_LINE {
            let (cp, used) = decode(&line[i..]);
            i += used;
            cps[n] = cp;
            n += 1;
            if script == shape::Script::Common {
                script = shape::script_of(cp);
            }
        }
        shape::shape(&face, &cps[..n], script, &feats, &mut s.shaped);
        out.bytes(b"[");
        for (k, g) in s.shaped.as_slice().iter().enumerate() {
            if k > 0 {
                out.bytes(b"|");
            }
            out.uint(g.id as u32);
            out.bytes(b"=");
            out.uint(g.cluster as u32);
            out.bytes(b"+");
            int(&mut out, g.x_advance);
            if g.x_offset != 0 || g.y_offset != 0 {
                out.bytes(b"@");
                int(&mut out, g.x_offset);
                out.bytes(b",");
                int(&mut out, g.y_offset);
            }
        }
        out.bytes(b"]\n");
    }
    s.len = out.len;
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
    reason = "prism_shape_probe's module_new is the kernel's fixed eight-argument entry point"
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
        if state.is_null() || state_size < core::mem::size_of::<Probe>() {
            return -3;
        }
        ptr::write_bytes(state, 0, core::mem::size_of::<Probe>());
        let s = &mut *(state as *mut Probe);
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
    let s = unsafe { &mut *(state as *mut Probe) };
    let sys = unsafe { &*s.syscalls };
    if !s.done {
        match s.fonts.poll(sys) {
            fonts::Load::Pending => return StepReturn::Continue,
            fonts::Load::Done => run(s),
            fonts::Load::Failed(_) => {
                s.buf[..15].copy_from_slice(b"cannot load it\n");
                s.len = 15;
            }
        }
        s.done = true;
    }
    while s.cursor < s.len {
        let n = (s.len - s.cursor).min(WRITE_CHUNK);
        let w = unsafe { (sys.channel_write)(s.out, s.buf.as_ptr().add(s.cursor), n) };
        if w <= 0 {
            return StepReturn::Continue;
        }
        s.cursor += w as usize;
    }
    StepReturn::Done
}

fluxor_rt::wasm_entry!();
