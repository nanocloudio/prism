//! The span-based rasteriser for draw lists.
//!
//! Renders one horizontal band of a frame at a time into an RGB888 scratch
//! buffer, then converts the band to RGB565 little-endian. The rules are the
//! `VideoDraw` rasterisation rules, and the bytes are the reference
//! rasteriser's (`raster_ref.rs`), which the raster probe checks; only the
//! work differs. A shape's rows are split into spans: where a pixel is
//! wholly covered (inside a rectangle's pixel-aligned interior, away from a
//! rounded corner's square) its alpha is the colour's, so an opaque span is
//! a row of one pixel pattern and a translucent one a blend at one alpha,
//! with no coverage arithmetic; per-pixel coverage is left to the edges.
//! A ring's hole is skipped. Pixels a later opaque operation covers wholly
//! are not written at all (occlusion): each band first finds its opaque
//! occluders (an opaque rectangle's whole pixels, an opaque rounded
//! rectangle's slab between its corners, an application image), then the
//! clear leaves out what an occluder covers, and an operation wholly under
//! a later one is skipped; a later opaque write replaces those pixels
//! exactly, so the bytes are the same. (Leaving out the covered part of
//! every span was measured slower on a Cortex-M33 than overdrawing it.) Conversion to RGB565
//! is by table. The rules:
//!
//! - coverage of an axis-aligned rectangle is the exact fraction of each
//!   pixel's square it covers, quantised to 1/255;
//! - compositing is source-over in 8-bit sRGB-encoded values,
//!   `out = src * a + dst * (1 - a)` with `a = alpha * coverage`, rounded to
//!   nearest;
//! - a glyph's coverage is its strike's bitmap value (a8, or 0 and 255 for
//!   a1), placed at its origin rounded to a whole pixel, and it composites
//!   like any other coverage;
//! - an image is sampled bilinearly at each destination pixel's centre
//!   (`images::Image::sample`) and written opaque;
//! - a picture's pixels are premultiplied: `out = src + dst * (1 - a)`,
//!   the source the nearest picture pixel to the destination's centre;
//! - conversion to RGB565 rounds each channel to nearest, without dithering.
//!
//! The same input always produces the same bytes on every target.

use super::abi::contracts::glyph_pack as gp;
use super::document::{run_base, run_colour, Pictures};
use super::draw::{DrawList, Glyph, Op, Rect, Rgba, FX, SIDE_ALL};
use super::fonts::MAX_FACES;
use super::images::Images;

/// The glyph packs a draw list's runs name, by face.
pub type Packs = [Option<gp::Pack<'static>>; MAX_FACES];

/// Bytes per pixel in the band scratch buffer.
pub const SCRATCH_BPP: usize = 3;

/// Occluders a band holds; past that, operations are drawn as if none.
const MAX_OCC: usize = 48;

/// A band's opaque occluders: for each, the draw-list operation that is
/// one and the whole pixels it writes opaque, `[x0, x1) x [y0, y1)`.
#[derive(Clone, Copy)]
pub struct Occluders {
    op: [u16; MAX_OCC],
    rect: [[i32; 4]; MAX_OCC],
    n: usize,
}

impl Occluders {
    pub const NONE: Occluders = Occluders {
        op: [0; MAX_OCC],
        rect: [[0; 4]; MAX_OCC],
        n: 0,
    };

    fn add(&mut self, op: usize, x0: i32, x1: i32, y0: i32, y1: i32) {
        if x0 < x1 && y0 < y1 && self.n < MAX_OCC {
            self.op[self.n] = op as u16;
            self.rect[self.n] = [x0, x1, y0, y1];
            self.n += 1;
        }
    }

    /// Whether one occluder after `after` covers all of `[x0, x1) x [y0, y1)`.
    fn hides(&self, after: usize, x0: i32, x1: i32, y0: i32, y1: i32) -> bool {
        (0..self.n).any(|k| {
            let r = self.rect[k];
            self.later(k, after) && x0 >= r[0] && x1 <= r[1] && y0 >= r[2] && y1 <= r[3]
        })
    }

    fn later(&self, k: usize, after: usize) -> bool {
        after == usize::MAX || self.op[k] as usize > after
    }

    /// The parts of `[a, b)` on row `y` no occluder after `after` covers.
    fn visible(&self, after: usize, y: i32, a: i32, b: i32, mut f: impl FnMut(i32, i32)) {
        let mut at = a;
        while at < b {
            // Past every occluder covering `at`.
            let mut moved = true;
            while moved && at < b {
                moved = false;
                for k in 0..self.n {
                    let r = self.rect[k];
                    if self.later(k, after) && y >= r[2] && y < r[3] && r[0] <= at && at < r[1] {
                        at = r[1];
                        moved = true;
                    }
                }
            }
            if at >= b {
                break;
            }
            // To the next one that starts.
            let mut end = b;
            for k in 0..self.n {
                let r = self.rect[k];
                if self.later(k, after) && y >= r[2] && y < r[3] && r[0] > at {
                    end = end.min(r[0]);
                }
            }
            f(at, end);
            at = end;
        }
    }
}

/// One band of a frame: rows `y0 .. y0 + rows` at `width` pixels, stored as
/// RGB888 in `buf`.
pub struct Band<'a> {
    /// The opaque occluders of the operations being drawn (`occlude`), and
    /// the operation being drawn.
    pub occ: Occluders,
    pub cur: usize,
    pub y0: i32,
    pub rows: i32,
    pub width: i32,
    pub buf: &'a mut [u8],
}

/// `x / 255`, rounded to nearest. Exact halves cannot occur for integer `x`.
#[inline]
fn div255(x: u32) -> u32 {
    (x + 127) / 255
}

/// Pixels of the span `[p0, p1)` (in fx) covering pixel `pix`, in 1/64 units.
#[inline]
fn axis_cover(p0: i32, p1: i32, pix: i32) -> u32 {
    let lo = p0.max(pix * FX);
    let hi = p1.min((pix + 1) * FX);
    (hi - lo).max(0) as u32
}

/// Coverage of pixel `(px, py)` by `r` with corner radii `radii` (fx), in
/// 1/4096. Outside the corners it is the exact rectangle coverage; in a
/// corner's square it is also how far inside the circle the pixel's centre
/// is, over one pixel, so edges are antialiased the same on every target.
fn rounded_cover(r: Rect, radii: [i32; 4], px: i32, py: i32) -> u32 {
    if r.w <= 0 || r.h <= 0 {
        return 0;
    }
    let rect = axis_cover(r.x, r.x + r.w, px) * axis_cover(r.y, r.y + r.h, py);
    if rect == 0 {
        return 0;
    }
    let (cx, cy) = (px * FX + FX / 2, py * FX + FX / 2);
    let half = r.w.min(r.h) / 2;
    // Corners: top left, top right, bottom right, bottom left.
    let corners = [
        (r.x, r.y, 1, 1),
        (r.x + r.w, r.y, -1, 1),
        (r.x + r.w, r.y + r.h, -1, -1),
        (r.x, r.y + r.h, 1, -1),
    ];
    for (k, (ex, ey, sx, sy)) in corners.into_iter().enumerate() {
        let rad = radii[k].min(half);
        if rad <= 0 {
            continue;
        }
        let (ox, oy) = (ex + sx * rad, ey + sy * rad);
        let inx = if sx > 0 { cx < ox } else { cx > ox };
        let iny = if sy > 0 { cy < oy } else { cy > oy };
        if inx && iny {
            let (dx, dy) = ((cx - ox) as i64, (cy - oy) as i64);
            let d2 = dx * dx + dy * dy;
            // Half a pixel either side of the circle, in 1/64: none at
            // `d >= rad + 32`, all at `d <= rad - 32`, with `d` the floor
            // of the root, so the squared distance alone settles both
            // without the root.
            let (out, all) = (rad as i64 + FX as i64 / 2, rad as i64 - FX as i64 / 2);
            if d2 >= out * out {
                return 0;
            }
            if all >= 0 && d2 < (all + 1) * (all + 1) {
                return rect;
            }
            let d = isqrt(d2 as u64) as i64;
            let inside = (rad as i64 - d + FX as i64 / 2).clamp(0, FX as i64) as u32;
            return rect * inside / FX as u32;
        }
    }
    rect
}

/// Which side of a border ring owns pixel `(px, py)`: the side whose edge
/// it is proportionally nearest, measured in that side's width, which puts
/// the boundaries on the diagonals from outer to inner corners. Ties go to
/// top and bottom.
fn border_side(r: Rect, w: [i32; 4], px: i32, py: i32) -> u8 {
    let (cx, cy) = ((px * FX + FX / 2) as i64, (py * FX + FX / 2) as i64);
    let d = [
        cy - r.y as i64,
        (r.x + r.w) as i64 - cx,
        (r.y + r.h) as i64 - cy,
        cx - r.x as i64,
    ];
    // Compare d[a] / w[a] with d[b] / w[b] without dividing; a side with
    // no width owns nothing.
    let mut best = 4usize;
    for k in [0usize, 2, 1, 3] {
        if w[k] <= 0 {
            continue;
        }
        if best == 4 || d[k] * (w[best] as i64) < d[best] * (w[k] as i64) {
            best = k;
        }
    }
    best as u8
}

/// The integer square root, rounded down. Below 2^32 (every distance a
/// corner measures) it is found digit by digit in 32 bits, with no
/// division, which a microcontroller does in software for 64 bits; the
/// floor of a square root is one number, so the reference's Newton
/// iteration gives the same.
fn isqrt(v: u64) -> u64 {
    if v < 2 {
        return v;
    }
    if v <= u32::MAX as u64 {
        let mut n = v as u32;
        let mut res = 0u32;
        let mut bit = 1u32 << 30;
        while bit > n {
            bit >>= 2;
        }
        while bit != 0 {
            if n >= res + bit {
                n -= res + bit;
                res = (res >> 1) + bit;
            } else {
                res >>= 1;
            }
            bit >>= 2;
        }
        return res as u64;
    }
    let mut x = v;
    let mut y = x.div_ceil(2);
    while y < x {
        x = y;
        y = (x + v / x.max(1)) / 2;
    }
    x
}

/// Channel `v` (0-255) as 5 and as 6 bits, rounded to nearest.
const fn to5(v: u32) -> u8 {
    ((v * 31 + 127) / 255) as u8
}
const fn to6(v: u32) -> u8 {
    ((v * 63 + 127) / 255) as u8
}
const fn table5() -> [u8; 256] {
    let mut t = [0u8; 256];
    let mut i = 0;
    while i < 256 {
        t[i] = to5(i as u32);
        i += 1;
    }
    t
}
const fn table6() -> [u8; 256] {
    let mut t = [0u8; 256];
    let mut i = 0;
    while i < 256 {
        t[i] = to6(i as u32);
        i += 1;
    }
    t
}
static TO5: [u8; 256] = table5();
static TO6: [u8; 256] = table6();

/// Pixels `[x0, x1)` of the row at `row` (an offset in pixels) set to `c`:
/// four pixels (twelve bytes) at a time.
fn fill_span(buf: &mut [u8], row: usize, x0: usize, x1: usize, c: Rgba) {
    if x1 <= x0 {
        return;
    }
    let span = &mut buf[(row + x0) * SCRATCH_BPP..(row + x1) * SCRATCH_BPP];
    let pat = [c.0, c.1, c.2, c.0, c.1, c.2, c.0, c.1, c.2, c.0, c.1, c.2];
    // Four pixels as three words, stored unaligned (a byte copy per chunk
    // would be a library call on a microcontroller).
    let w = [
        u32::from_le_bytes([pat[0], pat[1], pat[2], pat[3]]),
        u32::from_le_bytes([pat[4], pat[5], pat[6], pat[7]]),
        u32::from_le_bytes([pat[8], pat[9], pat[10], pat[11]]),
    ];
    let mut chunks = span.chunks_exact_mut(12);
    for ch in &mut chunks {
        let p = ch.as_mut_ptr() as *mut u32;
        // SAFETY: `ch` is 12 bytes, so the three words lie inside it, and
        // unaligned stores need no alignment.
        unsafe {
            p.write_unaligned(w[0]);
            p.add(1).write_unaligned(w[1]);
            p.add(2).write_unaligned(w[2]);
        }
    }
    for (k, b) in chunks.into_remainder().iter_mut().enumerate() {
        *b = pat[k];
    }
}

/// Pixels `[x0, x1)` of the row at `row` blended with `c` at one alpha `a`
/// (0 < a < 255), as `blend` does each.
fn blend_span(buf: &mut [u8], row: usize, x0: usize, x1: usize, c: Rgba, a: u32) {
    if x1 <= x0 {
        return;
    }
    let na = 255 - a;
    let (sr, sg, sb) = (c.0 as u32 * a, c.1 as u32 * a, c.2 as u32 * a);
    let span = &mut buf[(row + x0) * SCRATCH_BPP..(row + x1) * SCRATCH_BPP];
    for px in span.chunks_exact_mut(3) {
        px[0] = div255(sr + px[0] as u32 * na) as u8;
        px[1] = div255(sg + px[1] as u32 * na) as u8;
        px[2] = div255(sb + px[2] as u32 * na) as u8;
    }
}

/// Of the row whose pixel centres are at `cy`, the columns of `r` with
/// corner radii `rad` (fx, already limited to half the shorter side) by
/// the corner coverage `rounded_cover` gives them: `full`, the columns
/// whose centres lie in no corner's square or in one well inside its
/// circle (coverage the rectangle's), and `reach`, those whose coverage is
/// not zero. In a corner's square the distance from the corner's centre
/// grows away from the corner along the row, so each is one range; its
/// ends are found with one root a corner, not one a pixel.
fn arc_cols(r: Rect, rad: [i32; 4], cy: i32) -> Cols {
    let mut c = Cols {
        full: (i32::MIN / 2, i32::MAX / 2),
        reach: (i32::MIN / 2, i32::MAX / 2),
    };
    // A centre is in a corner's square when it is strictly inside the
    // radius on both axes. The squares are disjoint, so a row meets at
    // most one on each side.
    let top = |k: usize| rad[k] > 0 && cy < r.y + rad[k];
    let bottom = |k: usize| rad[k] > 0 && cy > r.y + r.h - rad[k];
    // How far from the corner's centre along the row a centre may lie and
    // be well inside (`full`) or touched (`reach`): `rounded_cover`'s
    // tests `d2 < (rad - 32 + 1)^2` and `d2 < (rad + 32)^2` (`d2` the
    // squared distance) with `dy` fixed, as `|dx| <= isqrt(bound - 1)`;
    // `None` when no centre on the row passes.
    let within = |k: usize, oy: i32| {
        let rad = rad[k] as i64;
        let dy = (cy - oy) as i64;
        let all = rad - FX as i64 / 2;
        let out = rad + FX as i64 / 2;
        let lim = |b: i64| (b >= 1).then(|| isqrt((b - 1) as u64) as i32);
        let full = if all >= 0 {
            lim((all + 1) * (all + 1) - dy * dy)
        } else {
            None
        };
        (full, lim(out * out - dy * dy))
    };
    for k in [0usize, 3] {
        let active = if k == 0 { top(k) } else { bottom(k) };
        if active {
            let ox = r.x + rad[k];
            let oy = if k == 0 {
                r.y + rad[k]
            } else {
                r.y + r.h - rad[k]
            };
            // The first column whose centre is at `ox - m` or right of it.
            let first = |m: i32| (ox - m - FX / 2 + FX - 1).div_euclid(FX);
            let (full, reach) = within(k, oy);
            // `None`: from the first column past the square.
            c.full.0 = c.full.0.max(first(full.unwrap_or(0)));
            c.reach.0 = c.reach.0.max(first(reach.unwrap_or(0)));
        }
    }
    for k in [1usize, 2] {
        let active = if k == 1 { top(k) } else { bottom(k) };
        if active {
            let ox = r.x + r.w - rad[k];
            let oy = if k == 1 {
                r.y + rad[k]
            } else {
                r.y + r.h - rad[k]
            };
            // One past the last column whose centre is at `ox + m` or left
            // of it.
            let end = |m: i32| (ox + m - FX / 2).div_euclid(FX) + 1;
            let (full, reach) = within(k, oy);
            c.full.1 = c.full.1.min(end(full.unwrap_or(0)));
            c.reach.1 = c.reach.1.min(end(reach.unwrap_or(0)));
        }
    }
    c
}

/// A row's columns by corner coverage (`arc_cols`).
struct Cols {
    full: (i32, i32),
    reach: (i32, i32),
}

impl Cols {
    /// No corner's square meets the row.
    fn open(&self) -> bool {
        self.full == (i32::MIN / 2, i32::MAX / 2) && self.reach == self.full
    }
}

/// Pixels `round_rect` draws one by one on a plain row, one where every
/// pixel's coverage depends on its column alone (whole in y, no corner's
/// square), noted on the first and drawn the same on the rest.
struct Memo {
    px: [i32; MEMO],
    alpha: [u8; MEMO],
    n: usize,
    /// Noted (every pixel fitted), or past noting.
    done: bool,
    full: bool,
}

/// Pixels a plain row's memo holds; a shape with more draws each row.
const MEMO: usize = 24;

impl Memo {
    fn note(&mut self, px: i32, alpha: u32) {
        if self.n < MEMO {
            self.px[self.n] = px;
            self.alpha[self.n] = alpha as u8;
            self.n += 1;
        } else {
            self.full = true;
        }
    }
}

/// What `round_rect` draws, for its pixels one by one.
struct RoundShape {
    r: Rect,
    inner: Rect,
    outer_radii: [i32; 4],
    inner_radii: [i32; 4],
    w: [i32; 4],
    clip: Rect,
    side: u8,
    ring: bool,
    c: Rgba,
}

/// The pixels `[lo, hi)` along one axis that `[p0, p1)` (fx) covers wholly.
#[inline]
fn whole(p0: i32, p1: i32) -> (i32, i32) {
    ((p0 + FX - 1).div_euclid(FX), p1.div_euclid(FX))
}

impl<'a> Band<'a> {
    pub fn new(y0: i32, rows: i32, width: i32, buf: &'a mut [u8]) -> Band<'a> {
        Band {
            occ: Occluders::NONE,
            cur: 0,
            y0,
            rows,
            width,
            buf,
        }
    }

    /// Clear to `c`, but for what an occluder covers.
    pub fn clear(&mut self, c: Rgba) {
        let w = self.width as usize;
        // The occluders borrowed beside the buffer, not copied a row.
        let (occ, buf, y0) = (&self.occ, &mut *self.buf, self.y0);
        for y in 0..self.rows as usize {
            occ.visible(usize::MAX, y0 + y as i32, 0, w as i32, |a, b| {
                fill_span(buf, y * w, a as usize, b as usize, c)
            });
        }
    }

    /// Find the opaque occluders among `list`'s operations in this band.
    pub fn occlude(&mut self, list: &DrawList, images: &Images) {
        self.occ.n = 0;
        let (by0, by1) = (self.y0, self.y0 + self.rows);
        for (i, op) in list.ops().iter().enumerate() {
            let (r, clip) = match *op {
                Op::FillRect(r, c) if c.3 == 255 => (r, r),
                Op::RoundRect {
                    rect,
                    clip,
                    radii,
                    widths,
                    side,
                    color,
                } if color.3 == 255 && widths == [0; 4] && side == SIDE_ALL => {
                    // The slab between the corners: no centre there is in a
                    // corner's square.
                    let half = rect.w.min(rect.h) / 2;
                    let rad = radii.map(|v| (v as i32 * FX).min(half));
                    let (l, rt) = (rad[0].max(rad[3]), rad[1].max(rad[2]));
                    let slab = Rect {
                        x: rect.x + l,
                        y: rect.y,
                        w: rect.w - l - rt,
                        h: rect.h,
                    };
                    (slab, clip)
                }
                Op::Image {
                    rect, clip, key, ..
                } if images.get(key).is_some() => {
                    // Written opaque, every pixel of the snapped rectangle
                    // within the snapped clip.
                    let r = rect.snapped().intersect(clip.snapped());
                    (r, r)
                }
                _ => continue,
            };
            let a = r.intersect(clip);
            if a.is_empty() {
                continue;
            }
            let (x0, x1) = whole(a.x, a.x + a.w);
            let (y0, y1) = whole(a.y, a.y + a.h);
            self.occ
                .add(i, x0.max(0), x1.min(self.width), y0.max(by0), y1.min(by1));
        }
    }

    /// Whether operation `i`, touching only `[x0, x1) x [y0, y1)` (fx), is
    /// wholly under a later occluder in this band.
    fn hidden(&self, i: usize, r: Rect) -> bool {
        if r.is_empty() {
            return false;
        }
        let x0 = r.x.div_euclid(FX);
        let x1 = (r.x + r.w + FX - 1).div_euclid(FX);
        let y0 = r.y.div_euclid(FX).max(self.y0);
        let y1 = ((r.y + r.h + FX - 1).div_euclid(FX)).min(self.y0 + self.rows);
        y0 >= y1 || self.occ.hides(i, x0, x1, y0, y1)
    }

    /// Draw `list` (after `occlude` and `clear`).
    pub fn draw(&mut self, list: &DrawList, images: &Images, packs: &Packs, pics: Pictures) {
        for (i, op) in list.ops().iter().enumerate() {
            self.draw_op(i, *op, list, images, packs, pics);
        }
    }

    /// Draw operation `i` of `list`, `op` (the raster probe times them one by one).
    pub fn draw_op(
        &mut self,
        i: usize,
        op: Op,
        list: &DrawList,
        images: &Images,
        packs: &Packs,
        pics: Pictures,
    ) {
        self.cur = i;
        let area = match op {
            Op::FillRect(r, _) => r,
            Op::Glyphs { clip, .. } => clip,
            Op::RoundRect { rect, clip, .. } => rect.intersect(clip),
            Op::Image { rect, clip, .. } | Op::Picture { rect, clip, .. } => {
                rect.snapped().intersect(clip.snapped())
            }
            // Drawn only through `VideoDraw` (`render.rs`).
            _ => return,
        };
        if self.hidden(i, area) {
            return;
        }
        match op {
            Op::FillRect(r, c) => self.fill_rect(r, c),
            Op::Glyphs {
                x,
                y,
                clip,
                color,
                face,
                ppem,
                start,
                len,
            } => {
                if let Some(Some(pack)) = packs.get(face as usize) {
                    self.glyphs(x, y, clip, color, *pack, ppem, list.run(start, len));
                }
            }
            Op::RoundRect {
                rect,
                clip,
                radii,
                widths,
                side,
                color,
            } => self.round_rect(rect, clip, radii, widths, side, color),
            Op::Image {
                rect,
                clip,
                key,
                smooth,
            } => self.image(rect, clip, images, key, smooth),
            Op::Picture {
                rect, clip, id, k, ..
            } => self.picture(rect, clip, pics, id, k),
            _ => {}
        }
    }

    /// Composite picture `id` for scale `k` into `rect`, within `clip`.
    pub fn picture(&mut self, rect: Rect, clip: Rect, pics: Pictures, id: u16, k: u8) {
        let Some(p) = pics.get(id as usize, k as i32) else {
            return;
        };
        let r = rect.snapped();
        let (rx, ry, rw, rh) = (r.x / FX, r.y / FX, r.w / FX, r.h / FX);
        if rw <= 0 || rh <= 0 || p.w == 0 || p.h == 0 {
            return;
        }
        let c = clip.snapped().intersect(r);
        let x0 = (c.x / FX).max(0);
        let x1 = ((c.x + c.w) / FX).min(self.width);
        let y0 = (c.y / FX).max(self.y0);
        let y1 = ((c.y + c.h) / FX).min(self.y0 + self.rows);
        let (pw, ph) = (p.w as i64, p.h as i64);
        for py in y0..y1 {
            // The source row nearest this row's centre.
            let sy = ((2 * (py - ry) + 1) as i64 * ph / (2 * rh as i64).max(1))
                .max(0)
                .min(ph - 1);
            let runs = p.row(sy as usize);
            let row = ((py - self.y0) * self.width) as usize;
            // Walk the runs as the source column advances.
            let (mut at, mut run_end) = (0usize, 0i64);
            let mut px_val = [0u8; 4];
            let mut base = [0u8; 3];
            for px in x0..x1 {
                let sx = ((2 * (px - rx) + 1) as i64 * pw / (2 * rw as i64).max(1))
                    .max(0)
                    .min(pw - 1);
                while sx >= run_end {
                    let Some(&t) = runs.get(at) else {
                        return;
                    };
                    run_end += (t & 0x7F) as i64 + 1;
                    if t & 0x80 != 0 {
                        if at + 2 > runs.len() {
                            return;
                        }
                        px_val = run_colour(base, runs[at + 1]);
                        at += 2;
                    } else {
                        if at + 5 > runs.len() {
                            return;
                        }
                        px_val = [runs[at + 1], runs[at + 2], runs[at + 3], runs[at + 4]];
                        base = run_base(px_val);
                        at += 5;
                    }
                }
                let a = px_val[3] as u32;
                if a == 0 {
                    continue;
                }
                let o = (row + px as usize) * SCRATCH_BPP;
                let na = 255 - a;
                for (ch, &v) in px_val.iter().enumerate().take(3) {
                    let d = self.buf[o + ch] as u32;
                    self.buf[o + ch] = (v as u32 + div255(d * na)).min(255) as u8;
                }
            }
        }
    }

    /// Scale image `key` into `rect` (whole pixels), within `clip`.
    pub fn image(&mut self, rect: Rect, clip: Rect, images: &Images, key: u32, smooth: bool) {
        let Some(img) = images.get(key) else { return };
        let r = rect.snapped();
        let (rx, ry, rw, rh) = (r.x / FX, r.y / FX, r.w / FX, r.h / FX);
        if rw <= 0 || rh <= 0 {
            return;
        }
        let c = clip.snapped().intersect(r);
        let x0 = (c.x / FX).max(0);
        let x1 = ((c.x + c.w) / FX).min(self.width);
        let y0 = (c.y / FX).max(self.y0);
        let y1 = ((c.y + c.h) / FX).min(self.y0 + self.rows);
        if x1 <= x0 {
            return;
        }
        // Source column of a pixel's centre, in 1/256 pixel:
        // `(2 * (px - rx) + 1) * w * 128 / rw`, its numerator growing by
        // `w * 256` a column, so kept as a quotient and remainder (no
        // division a pixel, which a microcontroller does in software for
        // 64 bits). `px >= rx`: the clip lies within the rectangle.
        let rw64 = rw as u64;
        let step = img.w as u64 * 256;
        let (dq, dr) = ((step / rw64) as u32, (step % rw64) as u32);
        let n0 = (2 * (x0 - rx) + 1) as u64 * img.w as u64 * 128;
        let (q0, r0) = ((n0 / rw64) as u32, (n0 % rw64) as u32);
        for py in y0..y1 {
            // Source position of this pixel's centre, in 1/256 pixel.
            let v = ((2 * (py - ry) + 1) as i64 * img.h as i64 * 128 / rh as i64) as i32;
            let row = ((py - self.y0) * self.width) as usize;
            let (mut q, mut rem) = (q0, r0);
            for px in x0..x1 {
                let u = q as i32;
                rem += dr;
                q += dq;
                if rem >= rw as u32 {
                    rem -= rw as u32;
                    q += 1;
                }
                let (cr, cg, cb) = if smooth {
                    img.sample(u, v)
                } else {
                    img.nearest(u, v)
                };
                let o = (row + px as usize) * SCRATCH_BPP;
                self.buf[o] = cr;
                self.buf[o + 1] = cg;
                self.buf[o + 2] = cb;
            }
        }
    }

    /// Composite source colour `c` at `a` (0..=255) over pixel offset `o`.
    #[inline]
    fn blend(&mut self, o: usize, c: Rgba, a: u32) {
        // One bounds check for the pixel, not one a channel.
        let Some(p) = self.buf.get_mut(o..o + 3) else {
            return;
        };
        if a == 255 {
            p[0] = c.0;
            p[1] = c.1;
            p[2] = c.2;
        } else {
            let na = 255 - a;
            p[0] = div255(c.0 as u32 * a + p[0] as u32 * na) as u8;
            p[1] = div255(c.1 as u32 * a + p[1] as u32 * na) as u8;
            p[2] = div255(c.2 as u32 * a + p[2] as u32 * na) as u8;
        }
    }

    /// Draw `run` from `pack`'s strike at `ppem`, each glyph's bitmap
    /// placed at its origin rounded to a whole pixel. A glyph the strike
    /// lacks draws nothing.
    #[allow(
        clippy::too_many_arguments,
        reason = "the span rasteriser's glyph draw takes the glyph-run op's fields plus its resolved pack"
    )]
    pub fn glyphs(
        &mut self,
        x: i32,
        y: i32,
        clip: Rect,
        c: Rgba,
        pack: gp::Pack,
        ppem: u16,
        run: &[Glyph],
    ) {
        if c.3 == 0 || clip.is_empty() {
            return;
        }
        let Some(strike) = pack.strike(ppem) else {
            return;
        };
        let clip = clip.snapped();
        // Pixel window: the clip, limited to this band and frame.
        let cx0 = (clip.x / FX).max(0);
        let cx1 = ((clip.x + clip.w) / FX).min(self.width);
        let cy0 = (clip.y / FX).max(self.y0);
        let cy1 = ((clip.y + clip.h) / FX).min(self.y0 + self.rows);
        if cx0 >= cx1 || cy0 >= cy1 {
            return;
        }
        let a1 = pack.format == gp::FORMAT_A1;
        for g in run {
            let Some(b) = strike.bitmap(g.id, pack.format) else {
                continue;
            };
            if b.w == 0 || b.h == 0 {
                continue;
            }
            let ox = (x + g.x + FX / 2).div_euclid(FX) + b.left as i32;
            let oy = (y + g.y as i32 + FX / 2).div_euclid(FX) - b.top as i32;
            let (w, h) = (b.w as i32, b.h as i32);
            let gx0 = (cx0 - ox).max(0);
            let gx1 = (cx1 - ox).min(w);
            let gy0 = (cy0 - oy).max(0);
            let gy1 = (cy1 - oy).min(h);
            if gx0 >= gx1 || gy0 >= gy1 {
                continue;
            }
            let row_bytes = gp::row_bytes(pack.format, b.w);
            for gy in gy0..gy1 {
                let row = ((oy + gy - self.y0) * self.width + ox) as usize;
                let src = gy as usize * row_bytes;
                for gx in gx0..gx1 {
                    let cov = if a1 {
                        let byte = b.data[src + gx as usize / 8];
                        if byte & (0x80 >> (gx % 8)) != 0 {
                            255
                        } else {
                            0
                        }
                    } else {
                        b.data[src + gx as usize] as u32
                    };
                    if cov == 0 {
                        continue;
                    }
                    let a = div255(c.3 as u32 * cov);
                    if a != 0 {
                        self.blend((row + gx as usize) * SCRATCH_BPP, c, a);
                    }
                }
            }
        }
    }

    pub fn fill_rect(&mut self, r: Rect, c: Rgba) {
        if c.3 == 0 || r.w <= 0 || r.h <= 0 {
            return;
        }
        let (x0, x1) = (r.x, r.x + r.w);
        let (y0, y1) = (r.y, r.y + r.h);
        // Pixel bounds touched by the rectangle, clamped to this band.
        let px0 = (x0.div_euclid(FX)).max(0);
        let px1 = ((x1 + FX - 1).div_euclid(FX)).min(self.width);
        let py0 = (y0.div_euclid(FX)).max(self.y0);
        let py1 = ((y1 + FX - 1).div_euclid(FX)).min(self.y0 + self.rows);
        // Columns wholly covered: their pixels take the colour's alpha.
        let (wx0, wx1) = whole(x0, x1);
        let (wx0, wx1) = (wx0.max(px0), wx1.min(px1));
        for py in py0..py1 {
            let cy = axis_cover(y0, y1, py);
            let row = ((py - self.y0) * self.width) as usize;
            if cy == FX as u32 && wx0 < wx1 {
                self.edge_pixels(row, py, px0, wx0, x0, x1, cy, c);
                self.span(row, py, wx0, wx1, c);
                self.edge_pixels(row, py, wx1, px1, x0, x1, cy, c);
            } else {
                self.edge_pixels(row, py, px0, px1, x0, x1, cy, c);
            }
        }
    }

    /// Pixels `[a, b)` of the band row at `row` (frame row `y`), wholly
    /// covered, in `c` at its own alpha.
    fn span(&mut self, row: usize, y: i32, a: i32, b: i32, c: Rgba) {
        // Overdrawing an opaque span costs about a cycle a pixel; leaving
        // out what later occluders cover costs more than that per row, so
        // only the clear and whole operations are left out.
        let _ = y;
        if c.3 == 255 {
            fill_span(self.buf, row, a as usize, b as usize, c);
        } else {
            blend_span(self.buf, row, a as usize, b as usize, c, c.3 as u32);
        }
    }

    /// `fill_rect`'s pixels `[from, to)` of one row, each by its coverage.
    #[allow(clippy::too_many_arguments, reason = "a row of a rectangle's edge")]
    #[inline]
    fn edge_pixels(
        &mut self,
        row: usize,
        y: i32,
        from: i32,
        to: i32,
        x0: i32,
        x1: i32,
        cy: u32,
        c: Rgba,
    ) {
        let _ = y;
        for px in from..to {
            let cx = axis_cover(x0, x1, px);
            // Coverage in 1/4096, quantised to 1/255.
            let cov = (cx * cy * 255 + 2048) / 4096;
            let a = div255(c.3 as u32 * cov);
            if a == 0 {
                continue;
            }
            self.blend((row + px as usize) * SCRATCH_BPP, c, a);
        }
    }

    /// A rounded rectangle, or the ring of a rounded border (`Op::RoundRect`).
    /// A pixel's coverage is its rectangle coverage, and within a corner's
    /// square also how far its centre lies inside that corner's circle,
    /// over a pixel's width; a ring's is the outer's less the inner's.
    pub fn round_rect(
        &mut self,
        r: Rect,
        clip: Rect,
        radii: [u8; 4],
        widths: [u8; 4],
        side: u8,
        c: Rgba,
    ) {
        if c.3 == 0 || r.w <= 0 || r.h <= 0 {
            return;
        }
        let ring = widths != [0; 4];
        let w = widths.map(|v| v as i32 * FX);
        let inner = Rect {
            x: r.x + w[3],
            y: r.y + w[0],
            w: (r.w - w[1] - w[3]).max(0),
            h: (r.h - w[0] - w[2]).max(0),
        };
        // An inner corner is the outer less the wider side it meets.
        let inner_radii = [
            (radii[0] as i32 * FX - w[0].max(w[3])).max(0),
            (radii[1] as i32 * FX - w[0].max(w[1])).max(0),
            (radii[2] as i32 * FX - w[2].max(w[1])).max(0),
            (radii[3] as i32 * FX - w[2].max(w[3])).max(0),
        ];
        let outer_radii = radii.map(|v| v as i32 * FX);
        let a = r.intersect(clip);
        let px0 = a.x.div_euclid(FX).max(0);
        let px1 = ((a.x + a.w + FX - 1).div_euclid(FX)).min(self.width);
        let py0 = a.y.div_euclid(FX).max(self.y0);
        let py1 = ((a.y + a.h + FX - 1).div_euclid(FX)).min(self.y0 + self.rows);
        // Columns wholly inside both the rectangle and the clip.
        let (rx0, rx1) = whole(r.x.max(clip.x), (r.x + r.w).min(clip.x + clip.w));
        let (ry0, ry1) = whole(r.y.max(clip.y), (r.y + r.h).min(clip.y + clip.h));
        let half = r.w.min(r.h) / 2;
        let orad = outer_radii.map(|v| v.min(half));
        let ihalf = inner.w.min(inner.h) / 2;
        let irad = inner_radii.map(|v| v.min(ihalf));
        let (ix0, ix1) = whole(inner.x, inner.x + inner.w);
        let (iy0, iy1) = whole(inner.y, inner.y + inner.h);
        let shape = RoundShape {
            r,
            inner,
            outer_radii,
            inner_radii,
            w,
            clip,
            side,
            ring,
            c,
        };
        // The columns a pixel touching the inner shape lies in: there a
        // ring's coverage may be partial; outside them, the outer's.
        let (tx0, tx1) = (
            inner.x.div_euclid(FX),
            (inner.x + inner.w + FX - 1).div_euclid(FX),
        );
        let (ty0, ty1) = (
            inner.y.div_euclid(FX),
            (inner.y + inner.h + FX - 1).div_euclid(FX),
        );
        let inner_some = ring && inner.w > 0 && inner.h > 0;
        let mut memo = Memo {
            px: [0; MEMO],
            alpha: [0; MEMO],
            n: 0,
            done: false,
            full: false,
        };
        for py in py0..py1 {
            let row = ((py - self.y0) * self.width) as usize;
            let cy = py * FX + FX / 2;
            let outer = arc_cols(r, orad, cy);
            // A plain row: whole in y (the rectangle and the clip), no
            // corner's square on it, the same for the inner shape, every
            // side drawn; its pixels' coverage is its columns', and its
            // spans and hole are every plain row's.
            let mut plain = side == SIDE_ALL && py >= ry0 && py < ry1 && outer.open();
            // Pixels the shape's corners leave untouched draw nothing.
            let p0 = px0.max(outer.reach.0);
            let p1 = px1.min(outer.reach.1);
            if p1 <= p0 {
                continue;
            }
            // A whole span: pixels whole in the rectangle and the clip,
            // whose centres lie in no corner's square or well inside its
            // circle (the reference's coverage 255 there), and for a ring
            // none touching the inner shape (there its coverage is zero);
            // a ring's per-side pixels (not SIDE_ALL) take their owners'
            // tests one by one.
            let (mut s0, mut s1) = (p0, p0);
            if side == SIDE_ALL && py >= ry0 && py < ry1 {
                s0 = rx0.max(outer.full.0).max(p0);
                s1 = rx1.min(outer.full.1).min(p1);
                if s1 < s0 {
                    s1 = s0;
                }
            }
            // A ring's columns touching the inner shape on this row (its
            // corners' reach) split the whole span in two; the hole, the
            // pixels wholly inside the inner shape (the ring's coverage
            // zero), lies among them.
            let (mut t0, mut t1) = (s1, s1);
            let (mut h0, mut h1) = (s1, s1);
            if inner_some {
                plain = plain && py >= iy0 && py < iy1;
            }
            if inner_some && py >= ty0 && py < ty1 {
                let ic = arc_cols(inner, irad, cy);
                plain = plain && ic.open();
                let (a, b) = (tx0.max(ic.reach.0), tx1.min(ic.reach.1));
                if a < b {
                    t0 = a.max(s0).min(s1);
                    t1 = b.max(t0).min(s1);
                    (h0, h1) = (t1, t1);
                }
                if py >= iy0 && py < iy1 {
                    let a = ix0.max(ic.full.0).max(p0);
                    let b = ix1.min(ic.full.1).min(p1);
                    if b > a {
                        (h0, h1) = (a, b);
                    }
                }
            }
            if t0 > s0 {
                self.span(row, py, s0, t0, c);
            }
            if s1 > t1 {
                self.span(row, py, t1, s1, c);
            }
            if plain && memo.done {
                for k in 0..memo.n {
                    let o = (row + memo.px[k] as usize) * SCRATCH_BPP;
                    self.blend(o, c, memo.alpha[k] as u32);
                }
                continue;
            }
            // In order along the row: the span's left part, the hole, its
            // right part; the pixels between them one by one.
            let mut at = p0;
            for (a, b) in [(s0, t0), (h0, h1), (t1, s1)] {
                if b <= a {
                    continue;
                }
                let m = (plain && !memo.full).then_some(&mut memo);
                self.round_pixels(&shape, row, py, at, a.max(at), m);
                at = at.max(b);
            }
            let m = (plain && !memo.full).then_some(&mut memo);
            self.round_pixels(&shape, row, py, at, p1, m);
            if plain && !memo.full {
                memo.done = true;
            }
        }
    }

    /// `round_rect`'s pixels `[from, to)` of one row, each by its coverage;
    /// with `memo`, each pixel drawn is noted in it too.
    fn round_pixels(
        &mut self,
        s: &RoundShape,
        row: usize,
        py: i32,
        from: i32,
        to: i32,
        mut memo: Option<&mut Memo>,
    ) {
        let clip = s.clip;
        let clip_y = axis_cover(clip.y, clip.y + clip.h, py);
        if clip_y == 0 {
            return;
        }
        for px in from..to {
            // Coverage in 1/4096: the clip's, times the shape's.
            let clip_cov = axis_cover(clip.x, clip.x + clip.w, px) * clip_y;
            if clip_cov == 0 {
                continue;
            }
            if s.side != SIDE_ALL && border_side(s.r, s.w, px, py) != s.side {
                continue;
            }
            let mut cov = rounded_cover(s.r, s.outer_radii, px, py);
            if cov == 0 {
                continue;
            }
            if s.ring {
                cov = cov.saturating_sub(rounded_cover(s.inner, s.inner_radii, px, py));
            }
            let cov = (cov * clip_cov / 4096 * 255 + 2048) / 4096;
            let alpha = div255(s.c.3 as u32 * cov);
            if alpha != 0 {
                if let Some(m) = memo.as_deref_mut() {
                    m.note(px, alpha);
                }
                self.blend((row + px as usize) * SCRATCH_BPP, s.c, alpha);
            }
        }
    }

    /// Write this band as RGB565 LE into `out` from byte `base`.
    pub fn to_rgb565(&self, out: &mut [u8], base: usize) {
        let n = (self.rows * self.width) as usize;
        let src = &self.buf[..n * SCRATCH_BPP];
        let dst = &mut out[base..base + n * 2];
        // Four pixels at a time: three words read, two written, unaligned
        // (byte accesses cost a cycle each on a microcontroller). Tables,
        // not multiplies: measured on the RP2350, two multiplies a pixel
        // (red and blue in one word) cost more than three table loads.
        let px = |r: u32, g: u32, b: u32| -> u32 {
            (TO5[r as usize] as u32) << 11 | (TO6[g as usize] as u32) << 5 | TO5[b as usize] as u32
        };
        let mut sc = src.chunks_exact(12);
        let mut dc = dst.chunks_exact_mut(8);
        for (p, o) in (&mut sc).zip(&mut dc) {
            // SAFETY: `p` is 12 bytes and `o` 8: every word lies inside.
            let (w0, w1, w2) = unsafe {
                let q = p.as_ptr() as *const u32;
                (
                    q.read_unaligned(),
                    q.add(1).read_unaligned(),
                    q.add(2).read_unaligned(),
                )
            };
            let a = px(w0 & 0xFF, w0 >> 8 & 0xFF, w0 >> 16 & 0xFF);
            let b = px(w0 >> 24, w1 & 0xFF, w1 >> 8 & 0xFF);
            let c = px(w1 >> 16 & 0xFF, w1 >> 24, w2 & 0xFF);
            let d = px(w2 >> 8 & 0xFF, w2 >> 16 & 0xFF, w2 >> 24);
            unsafe {
                let q = o.as_mut_ptr() as *mut u32;
                q.write_unaligned(a | b << 16);
                q.add(1).write_unaligned(c | d << 16);
            }
        }
        for (p, o) in sc
            .remainder()
            .chunks_exact(3)
            .zip(dc.into_remainder().chunks_exact_mut(2))
        {
            let v = px(p[0] as u32, p[1] as u32, p[2] as u32) as u16;
            o[0] = v as u8;
            o[1] = (v >> 8) as u8;
        }
    }
}

/// Render rows `y0 .. y0 + rows` of a `width`-pixel frame: clear to `clear`,
/// draw `list`, and write the rows into `frame` as RGB565 LE. `scratch` must
/// hold `rows * width` RGB888 pixels.
#[allow(
    clippy::too_many_arguments,
    reason = "render_rows: the draw list, its three resource tables, clear colour, frame width, row span, scratch and the RGB565 frame"
)]
pub fn render_rows(
    list: &DrawList,
    images: &Images,
    packs: &Packs,
    pics: Pictures,
    clear: Rgba,
    width: i32,
    y0: i32,
    rows: i32,
    scratch: &mut [u8],
    frame: &mut [u8],
) {
    let n = (rows * width) as usize * SCRATCH_BPP;
    let mut band = Band::new(y0, rows, width, &mut scratch[..n]);
    band.occlude(list, images);
    band.clear(clear);
    band.draw(list, images, packs, pics);
    band.to_rgb565(frame, (y0 * width) as usize * 2);
}

/// Render rows `y0 .. y0 + rows` of a `width`-pixel frame as `render_rows`
/// does, but into `out` from its start: `rows * width` RGB565 LE pixels.
#[allow(
    clippy::too_many_arguments,
    reason = "render_band: as render_rows, writing the band from the start of a caller's out buffer"
)]
pub fn render_band(
    list: &DrawList,
    images: &Images,
    packs: &Packs,
    pics: Pictures,
    clear: Rgba,
    width: i32,
    y0: i32,
    rows: i32,
    scratch: &mut [u8],
    out: &mut [u8],
) {
    let n = (rows * width) as usize * SCRATCH_BPP;
    let mut band = Band::new(y0, rows, width, &mut scratch[..n]);
    band.occlude(list, images);
    band.clear(clear);
    band.draw(list, images, packs, pics);
    band.to_rgb565(out, 0);
}
