//! OpenType shaping oracle (fixture PIC module).
//!
//! Shapes the strings of the Unicode text-rendering-tests with Prism's
//! shaper (`shape.rs`) in the glyph packs `fonts` names, a run at a time as
//! layout shapes one (`inline.rs`: a run is one script, shaped with the
//! default features), and answers the glyphs, a line per case. See the
//! manifest for the case and answer formats; the lane
//! judges them.

#![cfg_attr(any(target_os = "none", target_arch = "wasm32"), no_std)]

use core::ffi::c_void;
use core::ptr;

use abi::SyscallTable;
use fluxor_abi as abi;

use fluxor_rt::*;

#[path = "../../common/built.rs"]
pub mod built;
#[path = "../../common/caps.rs"]
pub mod caps;
#[path = "../../common/draw.rs"]
pub mod draw;
#[path = "../../common/fonts.rs"]
pub mod fonts;
#[path = "../../common/shape.rs"]
pub mod shape;
#[path = "../../common/tables.rs"]
pub mod tables;
use draw::fixed;

use shape::Script;

const IN_BYTES: usize = 16 * 1024;
const LINE_BYTES: usize = 4096;
/// Most code points a case holds (the suite's longest is under 40).
const MAX_CPS: usize = 256;
/// Most glyphs a case shapes to.
const MAX_GLYPHS: usize = 512;
const OUT_BYTES: usize = 64 * 1024;
/// The longest answer line: a glyph is at most 6 + 4 × 12 bytes.
const LINE_OUT: usize = 56 * MAX_GLYPHS + 32;
/// The most written to `report` at once: a write larger than the
/// channel's buffer never succeeds.
const WRITE_CHUNK: usize = 4096;
/// The heap holds the packs.
const ARENA_BYTES: u32 = 64 * 1024 * 1024;

const PH_FONTS: u8 = 0;
const PH_READ: u8 = 1;
const PH_SUMMARY: u8 = 2;
const PH_EXIT: u8 = 3;
const PH_DONE: u8 = 4;

#[repr(C)]
struct State {
    syscalls: *const SyscallTable,
    cases_in: i32,
    report_out: i32,
    exit_out: i32,
    phase: u8,
    hung: bool,
    exit_sent: bool,
    /// The packs did not all load.
    unloaded: bool,
    fonts: fonts::Fonts,
    inbuf: [u8; IN_BYTES],
    in_len: usize,
    out: [u8; OUT_BYTES],
    out_len: usize,
    out_sent: usize,
    shaped: shape::Buffer<MAX_GLYPHS>,
    /// Cases by answer: shaped, refused, bad.
    counts: [u32; 3],
}

const STATE_SIZE: usize = core::mem::size_of::<State>();
fluxor_rt::module_facts! { state: State, arena: ARENA_BYTES }

mod params_def {
    use super::State;

    fluxor_rt::define_params! {
        State;

        // Chunked: a list of glyph pack paths outgrows one 255-byte entry.
        1, fonts, str_chunked, 0, max super::fonts::MAX_FONTS_PARAM
            => |s, d, len| { s.fonts.append_param(core::slice::from_raw_parts(d, len)); };
    }
}

fn put_out(s: &mut State, b: &[u8]) {
    let n = b.len().min(OUT_BYTES - s.out_len);
    s.out[s.out_len..s.out_len + n].copy_from_slice(&b[..n]);
    s.out_len += n;
}

fn put_num(s: &mut State, v: u32) {
    let mut tmp = [0u8; 10];
    let mut n = 0;
    let mut v = v;
    loop {
        tmp[n] = b'0' + (v % 10) as u8;
        n += 1;
        v /= 10;
        if v == 0 {
            break;
        }
    }
    tmp[..n].reverse();
    put_out(s, &tmp[..n]);
}

fn put_int(s: &mut State, v: i32) {
    if v < 0 {
        put_out(s, b"-");
    }
    put_num(s, v.unsigned_abs());
}

fn put_hex(s: &mut State, v: u32) {
    let mut tmp = [0u8; 8];
    let mut n = 0;
    let mut v = v;
    loop {
        let d = (v & 0xF) as u8;
        tmp[n] = if d < 10 { b'0' + d } else { b'A' + d - 10 };
        n += 1;
        v >>= 4;
        if v == 0 && n >= 4 {
            break;
        }
    }
    tmp[..n].reverse();
    put_out(s, &tmp[..n]);
}

fn flush(s: &mut State) -> bool {
    if s.out_sent < s.out_len {
        let sys = unsafe { &*s.syscalls };
        let w = unsafe {
            (sys.channel_write)(
                s.report_out,
                s.out.as_ptr().add(s.out_sent),
                (s.out_len - s.out_sent).min(WRITE_CHUNK),
            )
        };
        if w > 0 {
            s.out_sent += w as usize;
        }
    }
    if s.out_sent >= s.out_len {
        s.out_len = 0;
        s.out_sent = 0;
        return true;
    }
    false
}

fn num(t: &[u8], radix: u32) -> Option<u32> {
    if t.is_empty() || t.len() > 8 {
        return None;
    }
    let mut v = 0u32;
    for &c in t {
        let d = match c {
            b'0'..=b'9' => c - b'0',
            b'a'..=b'f' => c - b'a' + 10,
            b'A'..=b'F' => c - b'A' + 10,
            _ => return None,
        } as u32;
        if d >= radix {
            return None;
        }
        v = v * radix + d;
    }
    Some(v)
}

fn bad(s: &mut State) {
    s.counts[2] += 1;
    put_out(s, b"F not a case line\n");
}

/// Shape one case line.
fn judge(s: &mut State, line: &[u8]) {
    let mut toks = line.split(|&c| c == b' ').filter(|t| !t.is_empty());
    // `*` before the index: shape what Prism would refuse (the lane's
    // `--explore`, to see what the shaper does with it).
    let (explore, first) = match toks.next() {
        Some([b'*', rest @ ..]) => (true, rest),
        Some(t) => (false, t),
        None => return bad(s),
    };
    let Some(face_ix) = num(first, 10) else {
        return bad(s);
    };
    let mut cps = [0u32; MAX_CPS];
    let mut n = 0usize;
    for tok in toks {
        match num(tok, 16) {
            Some(cp) if n < MAX_CPS => {
                cps[n] = cp;
                n += 1;
            }
            _ => return bad(s),
        }
    }
    if n == 0 {
        return bad(s);
    }
    let cps = &mut cps[..n];
    // What Prism declines: text in a script it does not shape.
    if let Some(&cp) = cps
        .iter()
        .find(|&&cp| !explore && shape::script_of(cp) == Script::Other)
    {
        s.counts[1] += 1;
        put_out(s, b"R script ");
        put_hex(s, cp);
        put_out(s, b"\n");
        return;
    }
    // A variation selector of the supplement, which the compiler refuses
    // (fonts.rs `check_cluster`: no `cmap` format 14 yet).
    if let Some(&cp) = cps
        .iter()
        .find(|&&cp| !explore && (0xE0100..=0xE01EF).contains(&cp))
    {
        s.counts[1] += 1;
        put_out(s, b"R vs ");
        put_hex(s, cp);
        put_out(s, b"\n");
        return;
    }
    let Some(pack) = s.fonts.pack(face_ix as usize) else {
        s.counts[1] += 1;
        put_out(s, b"R pack ");
        put_num(s, face_ix);
        put_out(s, b"\n");
        return;
    };
    let face = shape::Face::new(pack);
    let mut feats = shape::Features::defaults();
    s.counts[0] += 1;
    put_out(s, b"G");
    // Runs of one script, as layout cuts them (`inline.rs`): Common takes
    // the script about it.
    let mut k = 0;
    let mut overflowed = false;
    while k < n {
        let mut script = shape::script_of(cps[k]);
        let mut end = k + 1;
        while end < n {
            let sc = shape::script_of(cps[end]);
            if sc != Script::Common {
                if script == Script::Common {
                    script = sc;
                } else if sc != script {
                    break;
                }
            }
            end += 1;
        }
        // A right-to-left script is shaped as HarfBuzz guesses its
        // direction, and its glyphs come out in visual order.
        feats.rtl = script.rtl();
        if feats.rtl {
            // L4, as layout mirrors (`inline.rs`).
            for cp in cps[k..end].iter_mut() {
                if let Some(m) = shape::bidi::mirror_few(*cp).filter(|&m| pack.has(m)) {
                    *cp = m;
                }
            }
        }
        shape::shape(&face, &cps[k..end], script, &feats, &mut s.shaped);
        overflowed |= s.shaped.overflowed;
        let len = s.shaped.len;
        for j in 0..len {
            let g = s.shaped.glyphs[if feats.rtl { len - 1 - j } else { j }];
            put_out(s, b" ");
            put_num(s, g.id as u32);
            put_out(s, b":");
            put_int(s, g.x_advance);
            put_out(s, b":");
            put_int(s, g.y_advance);
            put_out(s, b":");
            put_int(s, g.x_offset);
            put_out(s, b":");
            put_int(s, g.y_offset);
        }
        k = end;
    }
    if overflowed {
        put_out(s, b" !");
    }
    put_out(s, b"\n");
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
    reason = "prism_trt's module_new is the kernel's fixed eight-argument entry point"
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
        if state.is_null() || state_size < STATE_SIZE {
            return -3;
        }
        ptr::write_bytes(state, 0, STATE_SIZE);
        let s = &mut *(state as *mut State);
        s.syscalls = syscalls as *const SyscallTable;
        s.cases_in = in_chan;
        s.report_out = out_chan;
        s.exit_out = dev_channel_port(&*s.syscalls, 1, 1);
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
    let s = unsafe { &mut *(state as *mut State) };
    if s.cases_in < 0 || s.report_out < 0 {
        return StepReturn::error(-1);
    }
    let sys = unsafe { &*s.syscalls };
    if !flush(s) {
        return StepReturn::Continue;
    }
    match s.phase {
        PH_FONTS => {
            match s.fonts.poll(sys) {
                fonts::Load::Pending => return StepReturn::Continue,
                fonts::Load::Done => {}
                // A pack that did not load: the cases set in it and every
                // later one answer `R pack`.
                fonts::Load::Failed(_) => s.unloaded = true,
            }
            s.phase = PH_READ;
            again(sys)
        }
        PH_READ => {
            // Shape every whole line staged, while the report has room.
            while let Some(nl) = s.inbuf[..s.in_len].iter().position(|&c| c == b'\n') {
                if s.out_len + LINE_OUT > OUT_BYTES {
                    return again(sys);
                }
                let mut line = [0u8; LINE_BYTES];
                let n = nl.min(LINE_BYTES);
                line[..n].copy_from_slice(&s.inbuf[..n]);
                s.inbuf.copy_within(nl + 1..s.in_len, 0);
                s.in_len -= nl + 1;
                if n > 0 {
                    judge(s, &line[..n]);
                }
            }
            if s.in_len == IN_BYTES {
                s.in_len = 0;
                bad(s);
                return again(sys);
            }
            let poll = unsafe { (sys.channel_poll)(s.cases_in, POLL_IN | POLL_HUP) };
            if poll > 0 {
                let poll = poll as u32;
                if poll & POLL_IN != 0 {
                    let room = &mut s.inbuf[s.in_len..];
                    let r =
                        unsafe { (sys.channel_read)(s.cases_in, room.as_mut_ptr(), room.len()) };
                    if r > 0 {
                        s.in_len += r as usize;
                        return again(sys);
                    }
                }
                if poll & POLL_HUP != 0 {
                    s.hung = true;
                }
            }
            if s.hung && !has_byte(&s.inbuf[..s.in_len], b'\n') {
                s.phase = PH_SUMMARY;
                return again(sys);
            }
            // Waiting for cases; what was judged goes out first.
            if s.out_len > 0 {
                return again(sys);
            }
            StepReturn::Continue
        }
        PH_SUMMARY => {
            put_out(s, b"prism-trt: ");
            let c = s.counts;
            put_num(s, c[0]);
            put_out(s, b" shaped ");
            put_num(s, c[1]);
            put_out(s, b" refused ");
            put_num(s, c[2]);
            put_out(
                s,
                if s.unloaded {
                    b" bad; a pack did not load\n"
                } else {
                    b" bad\n"
                },
            );
            s.phase = PH_EXIT;
            again(sys)
        }
        PH_EXIT => {
            if s.exit_out >= 0 && !s.exit_sent {
                let code = 0i32.to_le_bytes();
                let w = unsafe { (sys.channel_write)(s.exit_out, code.as_ptr(), 4) };
                if w != 4 {
                    return StepReturn::Continue;
                }
                s.exit_sent = true;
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
