//! In-memory draw list.
//!
//! The operations and units are those of the `VideoDraw` wire contract:
//! device-space coordinates in 1/64 pixel (`fx`), colours as sRGB-encoded,
//! non-premultiplied RGBA. Nothing here crosses a channel yet; the list is
//! built by paint generation and consumed by the rasteriser in the same
//! module. Encoding to and decoding from `VideoDraw` records is added when a
//! deployment puts a channel between the two.

#[allow(
    clippy::duplicate_mod,
    reason = "fixed.rs is generic types only; draw.rs mounts its own copy so this file stays self-contained"
)]
#[path = "fixed.rs"]
pub mod fixed;
pub use fixed::{Arr, Slice};

use super::profile::{CAPACITIES, C_GLYPHS, C_OPS};
use super::tables::{Block, Table};
use core::mem::size_of;

/// Sub-pixel units per device pixel.
pub const FX: i32 = 64;

/// `a` divided by `b`, rounded toward negative infinity (`div_euclid` for
/// `b > 0`; a `b` below 1 is taken as 1). Written out because
/// `opt_level = "z"` outlines `i32::div_euclid`, `checked_div_euclid`
/// included, with a panic a PIC module cannot link.
pub fn floor_div(a: i32, b: i32) -> i32 {
    let b = b.max(1);
    let q = a / b;
    if a % b < 0 {
        q - 1
    } else {
        q
    }
}

/// `a` modulo `b` in `0..b` (`rem_euclid` for `b > 0`; a `b` below 1 is
/// taken as 1), for the same reason as `floor_div`.
pub fn floor_rem(a: i32, b: i32) -> i32 {
    let b = b.max(1);
    let r = a % b;
    if r < 0 {
        r + b
    } else {
        r
    }
}

/// Most stops one gradient paint holds (`Profile::gradient_stops`).
pub const PAINT_STOPS: usize = super::tier::ACTIVE.gradient_stops as usize;
/// Operations a frame holds for each gradient paint it does (boxes of one
/// gradient and one size share theirs).
const OPS_A_PAINT: usize = 32;

/// A gradient paint, resolved for one size of box: `VideoDraw`'s PAINT
/// (`PAINT_LINEAR`, `PAINT_RADIAL` or `PAINT_SWEEP`, an `EXTEND_*`), its
/// geometry in device fx from the box's origin (linear x0 y0 x1 y1;
/// radial cx0 cy0 r0 cx1 cy1 r1; sweep cx cy start end) in its own space,
/// which reaches the box through its matrix `m` (a b c d, 16.16: an
/// ellipse's scale, a conic gradient's turn) about `at` (fx from the box's
/// origin), and its stops, each a 16.16 offset and a straight colour,
/// interpolated premultiplied when `premul`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct PaintDef {
    pub kind: u8,
    pub extend: u8,
    pub premul: bool,
    pub n: u8,
    pub geo: [i32; 6],
    pub m: [i32; 4],
    pub at: [i32; 2],
    pub stops: [(i32, [u8; 4]); PAINT_STOPS],
}

impl PaintDef {
    pub const NONE: PaintDef = PaintDef {
        kind: 0,
        extend: 0,
        premul: false,
        n: 0,
        geo: [0; 6],
        m: [1 << 16, 0, 0, 1 << 16],
        at: [0; 2],
        stops: [(0, [0; 4]); PAINT_STOPS],
    };
}

/// A positioned glyph of a run: its id in the run's face, and its origin
/// (on the baseline) relative to the run's, in fx.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Glyph {
    pub id: u16,
    pub y: i16,
    pub x: i32,
}

/// Device-space rectangle in `fx`. `w` and `h` are never negative.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

/// A device pixel ratio, in eighths of a device pixel per CSS pixel (what
/// `SurfaceTraits` reports): 8 is 1x, 12 is 1.5x, 18 is 2.25x. Layout is in
/// CSS pixels; paint takes every length to device pixels by it (`dev`).
pub const K1: i32 = 8;

/// `v` (fx, CSS pixels) at device pixel ratio `k` (eighths), in fx device
/// pixels, rounded half up: exact for whole ratios.
#[inline]
pub fn dev(v: i32, k: i32) -> i32 {
    ((v as i64 * k as i64 + 4) >> 3) as i32
}

/// Round an `fx` coordinate to the nearest whole pixel, halves up.
#[inline]
pub fn snap(v: i32) -> i32 {
    // A mask floors as `floor_div` by `FX` does, without the division.
    (v + FX / 2) & !(FX - 1)
}

impl Rect {
    pub const ZERO: Rect = Rect {
        x: 0,
        y: 0,
        w: 0,
        h: 0,
    };

    pub const fn px(x: i32, y: i32, w: i32, h: i32) -> Rect {
        Rect {
            x: x * FX,
            y: y * FX,
            w: w * FX,
            h: h * FX,
        }
    }

    /// In device pixels at ratio `k` (eighths): each edge taken there, so
    /// boxes that meet still meet.
    pub fn scaled(self, k: i32) -> Rect {
        let (x0, y0) = (dev(self.x, k), dev(self.y, k));
        Rect {
            x: x0,
            y: y0,
            w: dev(self.x + self.w, k) - x0,
            h: dev(self.y + self.h, k) - y0,
        }
    }

    pub fn inset(self, d: i32) -> Rect {
        let w = (self.w - 2 * d).max(0);
        let h = (self.h - 2 * d).max(0);
        Rect {
            x: self.x + d,
            y: self.y + d,
            w,
            h,
        }
    }

    /// Inset by `e`: top, right, bottom, left. Out of line on the ELF
    /// targets, which inline it into each caller (wasm is smaller inlined).
    #[cfg_attr(not(target_arch = "wasm32"), inline(never))]
    pub fn inset4(self, e: [i32; 4]) -> Rect {
        Rect {
            x: self.x + e[3],
            y: self.y + e[0],
            w: (self.w - e[1] - e[3]).max(0),
            h: (self.h - e[0] - e[2]).max(0),
        }
    }

    pub fn is_empty(self) -> bool {
        self.w <= 0 || self.h <= 0
    }

    /// The overlap of two rectangles; empty when they do not meet.
    pub fn intersect(self, o: Rect) -> Rect {
        let x0 = self.x.max(o.x);
        let y0 = self.y.max(o.y);
        let x1 = (self.x + self.w).min(o.x + o.w);
        let y1 = (self.y + self.h).min(o.y + o.h);
        Rect {
            x: x0,
            y: y0,
            w: (x1 - x0).max(0),
            h: (y1 - y0).max(0),
        }
    }

    /// Each edge rounded to the nearest whole pixel, as box backgrounds are
    /// painted, so neighbouring boxes meet without a blended seam.
    pub fn snapped(self) -> Rect {
        let x0 = snap(self.x);
        let y0 = snap(self.y);
        Rect {
            x: x0,
            y: y0,
            w: snap(self.x + self.w) - x0,
            h: snap(self.y + self.h) - y0,
        }
    }
}

/// sRGB-encoded, non-premultiplied colour.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Rgba(pub u8, pub u8, pub u8, pub u8);

impl Rgba {
    pub const NONE: Rgba = Rgba(0, 0, 0, 0);

    pub const fn hex(rgb: u32) -> Rgba {
        Rgba((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8, 0xFF)
    }

    pub const fn with_alpha(self, a: u8) -> Rgba {
        Rgba(self.0, self.1, self.2, a)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Op {
    FillRect(Rect, Rgba),
    /// A run of glyphs from face `face`'s strike at `ppem` pixels per em.
    /// `(x, y)` is the run's origin on the baseline; each glyph's own
    /// origin is that plus its offset, rounded to a whole pixel when drawn.
    /// Only pixels inside `clip` are touched. The glyphs are
    /// `DrawList::run(start, len)`.
    Glyphs {
        x: i32,
        y: i32,
        clip: Rect,
        color: Rgba,
        face: u8,
        ppem: u16,
        start: u16,
        len: u16,
    },
    /// The image with `key` scaled to fill `rect` (whole pixels), drawn
    /// only within `clip`. Nothing is drawn while the image is missing.
    /// `smooth` samples bilinearly; otherwise each destination pixel takes
    /// the nearest source pixel.
    Image {
        rect: Rect,
        clip: Rect,
        key: u32,
        smooth: bool,
    },
    /// Picture `id` of the document image (an SVG the compiler drew) for
    /// device scale `k`, into `rect` (whole pixels), drawn only within
    /// `clip`, composited by its own alpha. A picture drawn at another
    /// size than `rect` takes each destination pixel's nearest source pixel.
    Picture {
        rect: Rect,
        clip: Rect,
        id: u16,
        k: u8,
        /// The element's `color`: what the picture's `currentColor` paints
        /// in, when it is drawn as paths.
        color: Rgba,
    },
    /// `rect` with rounded corners, radii in whole device pixels (top
    /// left, top right, bottom right, bottom left), drawn only within
    /// `clip`. With `widths` (whole device pixels by side, top, right,
    /// bottom, left) not all 0 it is the ring between `rect` and `rect`
    /// inset by them, whose corners are the radii less the wider adjacent
    /// side: a rounded border.
    RoundRect {
        rect: Rect,
        clip: Rect,
        radii: [u8; 4],
        widths: [u8; 4],
        /// `SIDE_ALL`, or one side of a border ring (0 top, 1 right, 2
        /// bottom, 3 left): only the part of the ring that side owns, the
        /// sides meeting on the diagonals from outer to inner corners.
        side: u8,
        color: Rgba,
    },
    /// Opens a group the operations up to its `End` draw in, within `clip`
    /// (whole pixels): `FX_LAYER`, composited at `alpha` over `rect`, its
    /// bounds; `FX_SAVE`, drawn under a `Transform` that follows.
    Begin {
        kind: u8,
        alpha: u8,
        rect: Rect,
        clip: Rect,
    },
    /// The innermost open `FX_SAVE` group's matrix (`VideoDraw`'s
    /// TRANSFORM: a b c d in 16.16, tx ty in fx).
    Transform([i32; 6]),
    /// Cuts the innermost open `FX_SAVE` group to `rect` (device fx) with
    /// every corner's radii `rx` across, `ry` down (`VideoDraw`'s
    /// CLIP_RRECT): a `clip-path` basic shape.
    ClipShape {
        rect: Rect,
        rx: i32,
        ry: i32,
    },
    /// Cuts the innermost open `FX_SAVE` group to vector shape `shape`
    /// (a path of the document's vectors section) placed by `m` (16.16
    /// and device fx, as `Transform`'s), even-odd when `evenodd`
    /// (`VideoDraw`'s CLIP_PATH): a `clip-path` polygon.
    ClipPath {
        shape: u16,
        evenodd: bool,
        m: [i32; 6],
    },
    /// Closes the innermost open group.
    End,
    /// An outer shadow (`VideoDraw`'s SHADOW_RRECT): `rect` (whole pixels)
    /// with `radii` (whole pixels, as `RoundRect`'s) grown by `spread` and
    /// blurred by a Gaussian of deviation `sigma` (fx), drawn only within
    /// `clip`.
    Shadow {
        rect: Rect,
        clip: Rect,
        radii: [u8; 4],
        sigma: i16,
        spread: i16,
        color: Rgba,
    },
    /// An inset shadow (`box-shadow: inset`) in the padding box `pad`
    /// (whole pixels), its corners' radii `r` across and down (whole
    /// pixels; top left, top right, bottom right, bottom left): `color`
    /// but where the padding box moved by `dx`, `dy` (fx) and inset by
    /// `spread`, blurred by a Gaussian of deviation `sigma` (fx), lets it
    /// through; drawn only within `clip`.
    InsetShadow {
        pad: Rect,
        clip: Rect,
        r: [[u8; 2]; 4],
        dx: i16,
        dy: i16,
        sigma: i16,
        spread: i16,
        color: Rgba,
    },
    /// The ellipse `rect` (device fx) touches the sides of, drawn only
    /// within `clip` (`VideoDraw`'s FILL_RRECT with radii half its size):
    /// a dotted border's dot.
    Oval {
        rect: Rect,
        clip: Rect,
        color: Rgba,
    },
    /// `rect` (whole pixels) painted with gradient `paint` of the list
    /// (`DrawList::paint`), its geometry's origin at `(ox, oy)` fx, drawn
    /// only within `clip`.
    Gradient {
        rect: Rect,
        clip: Rect,
        paint: u16,
        ox: i32,
        oy: i32,
    },
}

/// A dashed or dotted border as the reference browser cuts it, on the
/// snapped border box `o` and padding box `i` (device fx), every side one
/// width and colour `c` and every corner square, within `clip`.
///
/// Dashes: each side between its corners, which are solid, is cut into
/// half dashes of 1.5 widths, their count floored and then raised to a
/// multiple of four and the side shared out among them, so it starts and
/// ends with a half dash; a side shorter than two widths is solid. Dots:
/// circles one width across, from the dot centred in one corner to the
/// next corner's, on every other of `round(len / width)` steps (made
/// even); each corner's dot is drawn once.
pub fn dashed_border(list: &mut DrawList, o: Rect, i: Rect, dotted: bool, c: Rgba, clip: Rect) {
    let (ox1, oy1) = (o.x + o.w, o.y + o.h);
    let (ix1, iy1) = (i.x + i.w, i.y + i.h);
    let wd = [i.y - o.y, ox1 - ix1, oy1 - iy1, i.x - o.x];
    // Each side: its band across, where it runs along, and the widths at
    // either end.
    let sides = [
        (o.y, i.y, o.x, ox1, wd[3], wd[1]),
        (ix1, ox1, o.y, oy1, wd[0], wd[2]),
        (iy1, oy1, o.x, ox1, wd[3], wd[1]),
        (o.x, i.x, o.y, oy1, wd[0], wd[2]),
    ];
    for (s, &(b0, b1, a0, a1, wa, wb)) in sides.iter().enumerate() {
        let ws = b1 - b0;
        if ws <= 0 {
            continue;
        }
        let across = s % 2 == 1;
        let at = |p0: i32, p1: i32, q0: i32, q1: i32| {
            let (x, y, w, h) = if across {
                (q0, p0, q1 - q0, p1 - p0)
            } else {
                (p0, q0, p1 - p0, q1 - q0)
            };
            Rect { x, y, w, h }
        };
        if dotted {
            let (cs, ce) = (a0 + wa / 2, a1 - wb / 2);
            let len = (ce - cs) as i64;
            let mid = (b0 + b1) / 2;
            // A side shorter than a dot has one, centred (n is 0).
            let mut n = 0;
            if len >= ws as i64 {
                n = (2 * len + ws as i64)
                    .checked_div(2 * ws as i64)
                    .unwrap_or(0);
                n += n & 1;
            }
            // The reference engine runs round the box clockwise and leaves each side's
            // last dot to the next side: top and right end high, bottom
            // and left low.
            let (mut j, last) = match (s < 2, n > 2) {
                (true, true) => (0, n - 2),
                (true, false) => (0, 0),
                (false, true) => (2, n),
                (false, false) => (n, n),
            };
            while j <= last {
                let p = cs + (len * j + n / 2).checked_div(n).unwrap_or(len / 2) as i32;
                let rect = at(p - ws / 2, p - ws / 2 + ws, mid - ws / 2, mid - ws / 2 + ws);
                list.push(Op::Oval {
                    rect,
                    clip,
                    color: c,
                });
                j += 2;
            }
            continue;
        }
        let (e0, e1) = (a0 + wa, a1 - wb);
        let mut fill = |p0: i32, p1: i32| {
            let r = at(p0, p1, b0, b1).intersect(clip);
            if c.3 != 0 && !r.is_empty() {
                list.push(Op::FillRect(r, c));
            }
        };
        if !across {
            fill(a0, e0);
            fill(e1, a1);
        }
        let len = (e1 - e0) as i64;
        if len <= 0 {
            continue;
        }
        if len < 2 * ws as i64 {
            fill(e0, e1);
            continue;
        }
        let mut n = (2 * len).checked_div(3 * ws as i64).unwrap_or(0).max(1);
        n += (4 - n % 4) % 4;
        let pos = |j: i64| e0 + (len * j + n / 2).checked_div(n).unwrap_or(0) as i32;
        fill(pos(0), pos(1));
        for q in 1..n / 4 {
            fill(pos(4 * q - 1), pos(4 * q + 1));
        }
        fill(pos(n - 1), pos(n));
    }
}

/// A dashed or dotted text decoration line as the reference browser cuts it, `line`
/// its rectangle (device fx, whole pixels) and `clip` the part drawn: from
/// `origin` (fx, the left of the block's border box), dashes three
/// thicknesses long every six (at any thickness: the reference browser measured at
/// 22px and 30px); dots one thickness across every two, round and centred
/// on each step past 2px, else square from it.
pub fn dashed_line(
    list: &mut DrawList,
    line: Rect,
    clip: Rect,
    origin: i32,
    dotted: bool,
    c: Rgba,
) {
    let t = line.h;
    let (len, period) = if dotted { (t, 2 * t) } else { (3 * t, 6 * t) };
    if t <= 0 || clip.is_empty() || c.3 == 0 {
        return;
    }
    let round = dotted && t > 2 * FX;
    // The first step whose mark reaches into `clip`.
    let reach = if round { t / 2 } else { 0 };
    let first = floor_div(clip.x - reach - origin, period);
    let mut at = origin + first * period;
    while at - reach < clip.x + clip.w {
        if round {
            let rect = Rect {
                x: at - t / 2,
                y: line.y,
                w: t,
                h: t,
            };
            list.push(Op::Oval {
                rect,
                clip,
                color: c,
            });
        } else {
            let r = Rect {
                x: at,
                y: line.y,
                w: len,
                h: t,
            }
            .intersect(clip);
            if !r.is_empty() {
                list.push(Op::FillRect(r, c));
            }
        }
        at += period;
    }
}

/// A `wavy` text decoration line as the reference browser draws one no thicker than 2
/// device pixels, without antialiasing (a zigzag path stroked `t` wide): `line`
/// its rectangle (whole device pixels, the reference engine's three thicknesses `t`
/// high), `clip` the part drawn, its cycles from `origin` (device pixels,
/// the left of the block's border box). A cycle is a flat run of
/// `max(2(t - 1), 1)` along the top, a 45° slope down, a flat run along
/// the bottom and a slope up. At `t = 1` the stroke lights one pixel a row
/// on the slopes and two on the runs; at `t = 2`, the pixels whose centres
/// are nearer than `t / 2` to it, as the largest of three lines' signed
/// distances (the reference browser gives the same pixels), the
/// path starting `t / 2` in. Each row's runs of lit pixels are filled.
#[cfg(not(feature = "panel"))]
pub fn wavy_line(list: &mut DrawList, line: Rect, clip: Rect, origin: i32, t: i32, c: Rgba) {
    let r = line.intersect(clip);
    let h = line.h / FX;
    if t <= 0 || h <= t || c.3 == 0 || r.is_empty() {
        return;
    }
    let flat = (2 * (t - 1)).max(1);
    let half = h - t + flat;
    // Signed distances in half pixels: `z` (a slope's, times sqrt 2)
    // below `t` halves, or above `-t`.
    let below = |z: i32| z < 0 || z * z < 2 * t * t;
    let above = |z: i32| z > 0 || z * z < 2 * t * t;
    let (x0, x1) = (r.x / FX, (r.x + r.w) / FX);
    for row in (r.y / FX - line.y / FX)..((r.y + r.h) / FX - line.y / FX) {
        let y = 2 * row + 1;
        let mut from = None;
        for px in x0..=x1 {
            let cx = (px - origin + t / 2)
                .checked_rem_euclid(2 * half)
                .unwrap_or(0);
            let first = cx < half;
            let x = 2 * (cx - if first { 0 } else { half }) + 1;
            // Above the top run (its centre line `t / 2` down) in the
            // first half cycle; below the bottom one in the second.
            let v = if first { t - y } else { y - 2 * h + t };
            let (a, b, d) = (v, v - x, v + x - 2 * flat);
            let lit = px < x1
                && if t == 1 {
                    row == cx.min(5 - cx)
                } else {
                    a < t && below(b) && below(d) && (a > -t || above(b) || above(d))
                };
            match (lit, from) {
                (true, None) => from = Some(px),
                (false, Some(f)) => {
                    list.push(Op::FillRect(Rect::px(f, line.y / FX + row, px - f, 1), c));
                    from = None;
                }
                _ => {}
            }
        }
    }
}

/// `Op::Begin`'s kinds.
pub const FX_LAYER: u8 = 0;
pub const FX_SAVE: u8 = 1;
/// A mask (`VideoDraw`'s LAYER_MASK_ALPHA, LAYER_MASK_LUMINANCE): what it
/// draws, up to its `End`, masks the `FX_LAYER` group that follows.
pub const FX_MASK: u8 = 2;
pub const FX_MASK_LUM: u8 = 3;

/// `Op::RoundRect` draws its whole shape.
pub const SIDE_ALL: u8 = 0xFF;

pub struct DrawList {
    ops: Table<Op>,
    len: usize,
    glyphs: Table<Glyph>,
    glyphs_len: usize,
    paints: Table<PaintDef>,
    npaints: usize,
    /// Set when a push was refused because the list was full. The frame is
    /// then incomplete and the producer must say so rather than present it
    /// as whole.
    pub overflowed: bool,
    /// The document timeline's time the tree was built at (µs): what a
    /// picture's SMIL animations are drawn at (`anim::smil`).
    #[cfg(not(feature = "panel"))]
    pub now: i64,
}

impl DrawList {
    /// Bytes its tables take for one of each capacity (`profile::C_*`).
    pub const EACH: [u32; CAPACITIES] = {
        let mut e = [0; CAPACITIES];
        e[C_OPS] = (size_of::<Op>() + size_of::<PaintDef>().div_ceil(OPS_A_PAINT)) as u32;
        e[C_GLYPHS] = size_of::<Glyph>() as u32;
        e
    };

    /// Take its tables from `b`.
    pub fn carve(&mut self, b: &mut Block) {
        b.fill(&mut self.ops, C_OPS);
        b.take(&mut self.paints, b.held(C_OPS) / OPS_A_PAINT);
        b.fill(&mut self.glyphs, C_GLYPHS);
    }

    pub fn clear(&mut self) {
        self.len = 0;
        self.glyphs_len = 0;
        self.npaints = 0;
        self.overflowed = false;
    }

    /// The index of paint `p`, added unless the list has it; `None` (the
    /// list overflowed) when its paints are full.
    pub fn add_paint(&mut self, p: &PaintDef) -> Option<u16> {
        if let Some(k) = self.paints[..self.npaints].iter().position(|q| q == p) {
            return Some(k as u16);
        }
        if self.npaints == self.paints.len() {
            self.overflowed = true;
            return None;
        }
        self.paints[self.npaints] = *p;
        self.npaints += 1;
        Some(self.npaints as u16 - 1)
    }

    /// The glyphs its runs hold.
    pub fn glyphs_len(&self) -> usize {
        self.glyphs_len
    }

    /// Its paints.
    pub fn paints(&self) -> &[PaintDef] {
        &self.paints[..self.npaints]
    }

    /// Paint `k` (`Op::Gradient`).
    pub fn paint(&self, k: u16) -> &PaintDef {
        &self.paints[(k as usize).min(self.paints.len().wrapping_sub(1))]
    }

    /// The operations the list holds.
    pub fn held(&self) -> usize {
        self.len
    }

    pub fn push(&mut self, op: Op) {
        if self.len < self.ops.len() {
            self.ops[self.len] = op;
            self.len += 1;
        } else {
            self.overflowed = true;
        }
    }

    /// Push a run of glyphs from face `face` at `ppem`.
    #[allow(
        clippy::too_many_arguments,
        reason = "push_glyphs takes a glyph-run op's fields (origin, clip, colour, face, ppem, run) as the list stores them"
    )]
    pub fn push_glyphs(
        &mut self,
        x: i32,
        y: i32,
        clip: Rect,
        color: Rgba,
        face: u8,
        ppem: u16,
        glyphs: &[Glyph],
    ) {
        let n = glyphs.len();
        if n == 0 {
            return;
        }
        if self.len >= self.ops.len() || self.glyphs_len + n > self.glyphs.len() {
            self.overflowed = true;
            return;
        }
        let start = self.glyphs_len;
        self.glyphs[start..start + n].copy_from_slice(glyphs);
        self.glyphs_len += n;
        self.push(Op::Glyphs {
            x,
            y,
            clip,
            color,
            face,
            ppem,
            start: start as u16,
            len: n as u16,
        });
    }

    pub fn ops(&self) -> &[Op] {
        &self.ops[..self.len]
    }

    pub fn run(&self, start: u16, len: u16) -> &[Glyph] {
        &self.glyphs[start as usize..start as usize + len as usize]
    }
}
