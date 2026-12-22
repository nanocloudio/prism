//! Raster probe (fixture PIC module): the span-based rasteriser against the
//! frozen reference, on generated frames, for identity and speed.
//!
//! Each frame is a draw list like a panel UI's: a background, panels with
//! rounded corners and rounded borders (one colour, and by side), bars at
//! fractional positions, translucent overlays and small chips. Every band
//! is rendered by both rasterisers into their own buffers and compared
//! byte for byte; each is timed with the kernel's microsecond clock. The
//! report names the first band that differs, if one does.

#![cfg_attr(any(target_os = "none", target_arch = "wasm32"), no_std)]

use core::ffi::c_void;
use core::ptr;

use abi::SyscallTable;
use fluxor_abi as abi;

use fluxor_rt::*;
use fluxor_sdk::crypto::sha256::Sha256;

#[path = "../../common/document.rs"]
pub mod document;
#[path = "../../common/draw.rs"]
pub mod draw;
#[path = "../../common/fonts.rs"]
pub mod fonts;
#[path = "../../common/images.rs"]
pub mod images;
#[path = "../../common/model.rs"]
pub mod model;
use model::{built, caps, tables};
#[path = "../../common/raster.rs"]
pub mod raster;
#[path = "../../common/raster_ref.rs"]
pub mod raster_ref;
#[path = "../../common/text_out.rs"]
pub mod text_out;

use draw::{DrawList, Op, Rect, Rgba, FX, SIDE_ALL};
use raster::SCRATCH_BPP;
use text_out::Out;

/// The largest frame width the probe renders, and its build's band.
const MAX_W: usize = if built::RASTERISES { 1280 } else { 480 };
const MAX_BAND: usize = built::BAND_ROWS as usize;
const SCRATCH: usize = MAX_W * MAX_BAND * SCRATCH_BPP;
const BAND: usize = MAX_W * MAX_BAND * 2;

#[repr(C)]
struct Probe {
    syscalls: *const SyscallTable,
    out: i32,
    width: u32,
    height: u32,
    band_rows: u32,
    frames: u32,
    seed: u32,
    /// Where the run is: the frame, the band's first row, and what has
    /// been measured so far.
    rng: Rng,
    /// Rows of this band the reference has rendered; the span rasteriser
    /// renders it whole once they all are.
    ref_done: usize,
    ref_rows: u32,
    /// Run the reference too (1), or only the span rasteriser (0): on a
    /// core too slow for the reference's step, the digest, equal to the
    /// host's, carries the identity.
    reference: u32,
    /// The workload: generated shapes (0), or a panel UI's frames (1).
    ui: u32,
    /// Time the span rasteriser by phase and kind of operation (1).
    timings: u32,
    pass: usize,
    prof: [u64; 4 + 4],
    frame: u32,
    y0: usize,
    bands: u64,
    t_ref: u64,
    t_span: u64,
    differs: bool,
    differ_frame: u32,
    differ_row: u32,
    digest: Sha256,
    done: bool,
    len: usize,
    cursor: usize,
    report: [u8; 256],
    list: DrawList,
    images: images::Images,
    scratch_a: [u8; SCRATCH],
    scratch_b: [u8; SCRATCH],
    band_a: [u8; BAND],
    band_b: [u8; BAND],
    /// What the tables of the above are carved from.
    held: tables::Held<HELD>,
}

/// What it holds of each capacity it draws from: so few, in the build for a
/// chip, that it fits one.
static HOLDS: [u32; caps::CAPACITIES] = {
    let (ops, glyphs, images, side) = if built::RASTERISES {
        (2048, 8192, 16, 256)
    } else {
        (320, 1024, 4, 32)
    };
    let mut h = [0; caps::CAPACITIES];
    h[caps::C_OPS] = ops;
    h[caps::C_GLYPHS] = glyphs;
    h[caps::C_IMAGES] = images;
    h[caps::C_IMAGE_SIDE] = side;
    h
};

const HELD: usize = tables::bytes_of(
    &HOLDS,
    &[DrawList::EACH, images::Images::EACH],
    images::Images::pixel_bytes(&HOLDS),
);

fluxor_rt::module_facts! { state: Probe }

mod params_def {
    use super::p_u32;
    use super::Probe;

    fluxor_rt::define_params! {
        Probe;

        1, width, u32, 480
            => |s, d, len| { s.width = p_u32(d, len, 0, 480); };
        2, height, u32, 480
            => |s, d, len| { s.height = p_u32(d, len, 0, 480); };
        3, band_rows, u32, 8
            => |s, d, len| { s.band_rows = p_u32(d, len, 0, 8); };
        4, frames, u32, 4
            => |s, d, len| { s.frames = p_u32(d, len, 0, 4); };
        5, seed, u32, 1
            => |s, d, len| { s.seed = p_u32(d, len, 0, 1); };
        6, ref_rows, u32, 32
            => |s, d, len| { s.ref_rows = p_u32(d, len, 0, 32); };
        7, reference, u32, 1
            => |s, d, len| { s.reference = p_u32(d, len, 0, 1); };
        8, ui, u32, 0
            => |s, d, len| { s.ui = p_u32(d, len, 0, 0); };
        9, timings, u32, 0
            => |s, d, len| { s.timings = p_u32(d, len, 0, 0); };
    }
}

/// xorshift32: the same frames on every target.
struct Rng(u32);

impl Rng {
    fn next(&mut self) -> u32 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.0 = x;
        x
    }

    /// In `[0, n)`.
    fn below(&mut self, n: u32) -> u32 {
        if n == 0 {
            0
        } else {
            self.next() % n
        }
    }

    fn colour(&mut self, alpha: bool) -> Rgba {
        let v = self.next();
        let a = if alpha {
            match self.below(3) {
                0 => 255,
                1 => 128,
                _ => (self.next() & 0xFF) as u8,
            }
        } else {
            255
        };
        Rgba(v as u8, (v >> 8) as u8, (v >> 16) as u8, a.max(1))
    }
}

/// A rectangle inside `w` x `h` (pixels), corners at any 1/64 when
/// `fractional`, else whole pixels.
fn rect(r: &mut Rng, w: u32, h: u32, fractional: bool) -> Rect {
    let unit = if fractional { 1 } else { FX as u32 };
    let span = |r: &mut Rng, n: u32| (r.below(n * FX as u32 / unit) * unit) as i32;
    let x = span(r, w);
    let y = span(r, h);
    let rw = span(r, (w / 2).max(1)) + FX;
    let rh = span(r, (h / 3).max(1)) + FX;
    Rect { x, y, w: rw, h: rh }
}

/// One frame's draw list.
fn frame(list: &mut DrawList, rng: &mut Rng, w: u32, h: u32) {
    list.clear();
    let all = Rect::px(0, 0, w as i32, h as i32);
    list.push(Op::FillRect(all, Rgba(0x10, 0x14, 0x18, 0xFF)));
    for _ in 0..24 {
        let kind = rng.below(6);
        let fractional = rng.below(2) == 0;
        let r = rect(rng, w, h, fractional);
        match kind {
            0 | 1 => list.push(Op::FillRect(r, rng.colour(kind == 1))),
            2 => {
                let rad = rng.below(24) as u8;
                list.push(Op::RoundRect {
                    rect: r,
                    clip: all,
                    radii: [rad, rad / 2, rad, rng.below(16) as u8],
                    widths: [0; 4],
                    side: SIDE_ALL,
                    color: rng.colour(true),
                });
            }
            3 => {
                let rad = rng.below(20) as u8;
                let bw = 1 + rng.below(6) as u8;
                list.push(Op::RoundRect {
                    rect: r,
                    clip: all,
                    radii: [rad; 4],
                    widths: [bw, bw, bw + 1, bw],
                    side: SIDE_ALL,
                    color: rng.colour(true),
                });
            }
            4 => {
                // A border by side, each its own colour, under a clip.
                let clip = rect(rng, w, h, true);
                let bw = 2 + rng.below(5) as u8;
                for side in 0..4u8 {
                    list.push(Op::RoundRect {
                        rect: r,
                        clip,
                        radii: [rng.below(12) as u8; 4],
                        widths: [bw, bw + 1, bw, bw + 2],
                        side,
                        color: rng.colour(false),
                    });
                }
            }
            _ => {
                // Chips: a row of small translucent squares.
                let n = 2 + rng.below(6);
                let c = rng.colour(true);
                for k in 0..n as i32 {
                    let s = Rect {
                        x: r.x + k * 20 * FX + 7,
                        y: r.y + 13,
                        w: 14 * FX + 30,
                        h: 14 * FX - 9,
                    };
                    list.push(Op::FillRect(s, c));
                }
            }
        }
    }
}

/// One step's work: `ref_rows` rows of the band with the reference, or,
/// once the band is whole, the band with the span rasteriser, compared
/// with it; the next frame when this one is done. A step stays inside a
/// microcontroller's step budget. Returns true once every frame has been
/// rendered.
/// One frame of a panel UI: a background, a header bar, a grid of opaque
/// rounded tiles, each with a border ring, a cover and a translucent
/// caption strip, and a focus ring; colours and a sub-pixel offset vary by
/// frame.
fn frame_ui(list: &mut DrawList, rng: &mut Rng, w: u32, h: u32, only_background: bool) {
    list.clear();
    let all = Rect::px(0, 0, w as i32, h as i32);
    let (w, h) = (w as i32, h as i32);
    list.push(Op::FillRect(all, Rgba(0x10, 0x14, 0x18, 0xFF)));
    if only_background {
        return;
    }
    list.push(Op::FillRect(Rect::px(0, 0, w, 48), rng.colour(false)));
    let jitter = (rng.below(64)) as i32;
    let (cols, rows) = (3, 3);
    let gap = 12;
    let tw = (w - gap * (cols + 1)) / cols;
    let th = (h - 48 - gap * (rows + 1)) / rows;
    let focus = rng.below((cols * rows) as u32) as i32;
    for k in 0..cols * rows {
        let (cx, cy) = (k % cols, k / cols);
        let r = Rect {
            x: (gap + cx * (tw + gap)) * FX + jitter,
            y: (48 + gap + cy * (th + gap)) * FX,
            w: tw * FX,
            h: th * FX,
        };
        list.push(Op::RoundRect {
            rect: r,
            clip: all,
            radii: [12; 4],
            widths: [0; 4],
            side: SIDE_ALL,
            color: rng.colour(false),
        });
        list.push(Op::RoundRect {
            rect: r,
            clip: all,
            radii: [12; 4],
            widths: [2; 4],
            side: SIDE_ALL,
            color: rng.colour(false),
        });
        let cover = Rect {
            x: r.x + 10 * FX,
            y: r.y + 10 * FX,
            w: r.w - 20 * FX,
            h: r.h - 46 * FX,
        };
        list.push(Op::FillRect(cover, rng.colour(false)));
        let strip = Rect {
            x: r.x + 10 * FX,
            y: r.y + r.h - 32 * FX,
            w: r.w - 20 * FX,
            h: 20 * FX,
        };
        list.push(Op::FillRect(strip, Rgba(0, 0, 0, 0x80)));
        if k == focus {
            let o = r.inset(-3 * FX);
            for e in [
                Rect { h: 3 * FX, ..o },
                Rect {
                    y: o.y + o.h - 3 * FX,
                    h: 3 * FX,
                    ..o
                },
                Rect { w: 3 * FX, ..o },
                Rect {
                    x: o.x + o.w - 3 * FX,
                    w: 3 * FX,
                    ..o
                },
            ] {
                list.push(Op::FillRect(e, Rgba(0xFF, 0xFF, 0xFF, 0xFF)));
            }
        }
    }
}

fn step(s: &mut Probe) -> bool {
    let sys = unsafe { &*s.syscalls };
    let w = (s.width as usize).clamp(1, MAX_W);
    let h = s.height.max(1) as usize;
    let rows = (s.band_rows as usize).clamp(1, MAX_BAND);
    if s.frame >= s.frames {
        return true;
    }
    if s.y0 == 0 && s.ref_done == 0 {
        if s.ui != 0 {
            frame_ui(&mut s.list, &mut s.rng, w as u32, h as u32, s.ui == 2);
        } else {
            frame(&mut s.list, &mut s.rng, w as u32, h as u32);
        }
    }
    let packs: raster::Packs = [None; fonts::MAX_FACES];
    let pics = document::Pictures::NONE;
    let clear = Rgba(0, 0, 0, 0xFF);
    let y0 = s.y0;
    let n = rows.min(h - y0);
    let bytes = w * n * 2;
    if s.timings != 0 {
        // One pass of this band a step (`timing_pass`).
        timing_pass(s, w, y0, n);
        s.pass += 1;
        if s.pass < PASSES {
            return false;
        }
        s.pass = 0;
        s.bands += 1;
        s.y0 += n;
        if s.y0 >= h {
            s.y0 = 0;
            s.frame += 1;
        }
        return s.frame >= s.frames;
    }
    if s.reference != 0 && s.ref_done < n {
        // The reference, `ref_rows` rows a step: a band's bytes do not
        // depend on how it is split.
        let k = (s.ref_rows as usize).max(1).min(rows).min(n - s.ref_done);
        let at = s.ref_done * w * 2;
        let t0 = unsafe { dev_micros(sys) };
        raster_ref::render_band(
            &s.list,
            &s.images,
            &packs,
            pics,
            clear,
            w as i32,
            (y0 + s.ref_done) as i32,
            k as i32,
            &mut s.scratch_a,
            &mut s.band_a[at..],
        );
        s.t_ref += unsafe { dev_micros(sys) }.saturating_sub(t0);
        s.ref_done += k;
        return false;
    }
    s.ref_done = 0;
    let t1 = unsafe { dev_micros(sys) };
    raster::render_band(
        &s.list,
        &s.images,
        &packs,
        pics,
        clear,
        w as i32,
        y0 as i32,
        n as i32,
        &mut s.scratch_b,
        &mut s.band_b,
    );
    let t2 = unsafe { dev_micros(sys) };
    s.t_span += t2.saturating_sub(t1);
    s.bands += 1;
    if s.reference != 0 && !s.differs && s.band_a[..bytes] != s.band_b[..bytes] {
        s.differs = true;
        s.differ_frame = s.frame;
        s.differ_row = y0 as u32;
    }
    s.digest.update(&s.band_b[..bytes]);
    s.y0 += n;
    if s.y0 >= h {
        s.y0 = 0;
        s.frame += 1;
    }
    s.frame >= s.frames
}

/// Timing passes: everything, then without each kind of operation (`KINDS`).
const PASSES: usize = 5;
/// Operation kinds a pass leaves out, comma-separated (one string: a PIC
/// module holds no tables of references): opaque fills, translucent fills,
/// rounded fills, rings (rounded borders).
const KINDS: &[u8] = b"opaque fills,translucent fills,rounded fills,rings";

fn kind_of(op: &Op) -> usize {
    match *op {
        Op::FillRect(_, c) if c.3 == 255 => 0,
        Op::FillRect(..) => 1,
        Op::RoundRect { widths, .. } if widths == [0; 4] => 2,
        Op::RoundRect { .. } => 3,
        _ => 4,
    }
}

/// Render band `y0` (`n` rows) once, timing occlusion, the clear, the
/// operations (all of them on pass 0, all but one kind on pass `k + 1`) and
/// the conversion into `s.prof`.
fn timing_pass(s: &mut Probe, w: usize, y0: usize, n: usize) {
    let sys = unsafe { &*s.syscalls };
    let packs: raster::Packs = [None; fonts::MAX_FACES];
    let pics = document::Pictures::NONE;
    let skip = s.pass.checked_sub(1);
    let t = |sys: &SyscallTable| unsafe { dev_micros(sys) };
    let mut band = raster::Band::new(
        y0 as i32,
        n as i32,
        w as i32,
        &mut s.scratch_b[..w * n * SCRATCH_BPP],
    );
    let t0 = t(sys);
    band.occlude(&s.list, &s.images);
    let t1 = t(sys);
    band.clear(Rgba(0, 0, 0, 0xFF));
    let t2 = t(sys);
    for (i, op) in s.list.ops().iter().enumerate() {
        if Some(kind_of(op)) == skip {
            continue;
        }
        band.draw_op(i, *op, &s.list, &s.images, &packs, pics);
    }
    let t3 = t(sys);
    band.to_rgb565(&mut s.band_b, 0);
    let t4 = t(sys);
    let p = &mut s.prof;
    if s.pass == 0 {
        p[0] += t1.saturating_sub(t0);
        p[1] += t2.saturating_sub(t1);
        p[2] += t3.saturating_sub(t2);
        p[3] += t4.saturating_sub(t3);
        s.digest.update(&s.band_b[..w * n * 2]);
    } else {
        p[3 + s.pass] += t3.saturating_sub(t2);
    }
}

/// The timings: microseconds a band for each phase and each kind of
/// operation (all of them less all but that kind).
fn timing_report(s: &mut Probe) {
    let sys = unsafe { &*s.syscalls };
    let bands = s.bands.max(1);
    let p = s.prof;
    let mut out = Out {
        buf: &mut s.report,
        len: 0,
    };
    let per = |t: u64| (t / bands) as u32;
    out.bytes(b"[prism_raster] timings us/band: occlude ");
    out.uint(per(p[0]));
    out.bytes(b", clear ");
    out.uint(per(p[1]));
    out.bytes(b", draw ");
    out.uint(per(p[2]));
    out.bytes(b", convert ");
    out.uint(per(p[3]));
    for (k, name) in KINDS.split(|&b| b == b',').enumerate() {
        out.bytes(b"; ");
        out.bytes(name);
        out.bytes(b" ");
        out.uint(per(p[2].saturating_sub(p[4 + k])));
    }
    out.bytes(b"\n");
    s.len = out.len;
    unsafe { dev_log(sys, 3, s.report.as_ptr(), s.len.saturating_sub(1)) };
}

/// The report: identity, times per band and the frames' digest.
fn report(s: &mut Probe) {
    let sys = unsafe { &*s.syscalls };
    let w = (s.width as usize).clamp(1, MAX_W);
    let rows = (s.band_rows as usize).clamp(1, MAX_BAND);
    let d = core::mem::replace(&mut s.digest, Sha256::new()).finalize();
    let (bands, t_ref, t_span) = (s.bands, s.t_ref, s.t_span);
    let (differs, df, dr) = (s.differs, s.differ_frame, s.differ_row);
    let mut out = Out {
        buf: &mut s.report,
        len: 0,
    };
    out.bytes(b"[prism_raster] ");
    out.uint(s.frames);
    out.bytes(b" frames ");
    out.uint(w as u32);
    out.bytes(b"x");
    out.uint(s.height);
    out.bytes(b" in ");
    out.uint(rows as u32);
    out.bytes(b"-row bands: ");
    let reference = s.reference != 0;
    let per = |t: u64| (t / bands.max(1)) as u32;
    if !reference {
        out.bytes(b"span only");
    } else if differs {
        out.bytes(b"DIFFER at frame ");
        out.uint(df);
        out.bytes(b" row ");
        out.uint(dr);
    } else {
        out.bytes(b"identical");
    }
    if reference {
        out.bytes(b"; reference ");
        out.uint(per(t_ref));
        out.bytes(b" us/band");
    }
    out.bytes(b"; span ");
    out.uint(per(t_span));
    out.bytes(b" us/band; digest ");
    const HEX: &[u8; 16] = b"0123456789abcdef";
    for b in &d[..8] {
        out.bytes(&[HEX[(b >> 4) as usize], HEX[(b & 15) as usize]]);
    }
    out.bytes(b"\n");
    s.len = out.len;
    unsafe { dev_log(sys, 3, s.report.as_ptr(), s.len.saturating_sub(1)) };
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
    reason = "prism_raster_probe's module_new is the kernel's fixed eight-argument entry point"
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
        let mut b = s.held.block_of(&HOLDS);
        s.list.carve(&mut b);
        s.images.carve(&mut b);
        if !b.whole() {
            return -4;
        }
        s.syscalls = syscalls as *const SyscallTable;
        s.out = out_chan;
        if !params.is_null() && params_len >= 4 && *params == 0xFE && *params.add(1) == 0x01 {
            params_def::parse_tlv(s, params, params_len);
        } else {
            params_def::set_defaults(s);
        }
        ptr::write(&mut s.digest, Sha256::new());
        s.rng = Rng(s.seed.max(1));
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
        if !step(s) {
            // A slice a step: the next is due at once.
            unsafe { dev_wake_self(sys) };
            return StepReturn::Continue;
        }
        if s.timings != 0 {
            timing_report(s);
        } else {
            report(s);
        }
        s.done = true;
    }
    // On a board the report is read from the log; `dump` may be unwired.
    if s.out < 0 {
        return StepReturn::Done;
    }
    while s.cursor < s.len {
        let w = unsafe {
            (sys.channel_write)(s.out, s.report.as_ptr().add(s.cursor), s.len - s.cursor)
        };
        if w <= 0 {
            return StepReturn::Continue;
        }
        s.cursor += w as usize;
    }
    StepReturn::Done
}

fluxor_rt::wasm_entry!();
