//! The reference rasteriser, frozen: what `raster.rs` (the span-based
//! rasteriser the session uses) must reproduce byte for byte. Only the
//! raster probe (`prism_raster_probe`) mounts it, to compare the two and
//! time them; it changes only when the rules below do.
//!
//! Renders one horizontal band of a frame at a time into an RGB888 scratch
//! buffer, then converts the band to RGB565 little-endian. The rules are the
//! `VideoDraw` rasterisation rules:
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

/// One band of a frame: rows `y0 .. y0 + rows` at `width` pixels, stored as
/// RGB888 in `buf`.
pub struct Band<'a> {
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
            let d = isqrt((dx * dx + dy * dy) as u64) as i64;
            // Half a pixel either side of the circle, in 1/64.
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

/// The integer square root, rounded down.
fn isqrt(v: u64) -> u64 {
    if v < 2 {
        return v;
    }
    let mut x = v;
    let mut y = x.div_ceil(2);
    while y < x {
        x = y;
        y = (x + v / x.max(1)) / 2;
    }
    x
}

impl<'a> Band<'a> {
    pub fn clear(&mut self, c: Rgba) {
        let n = (self.rows * self.width) as usize;
        for i in 0..n {
            let o = i * SCRATCH_BPP;
            self.buf[o] = c.0;
            self.buf[o + 1] = c.1;
            self.buf[o + 2] = c.2;
        }
    }

    pub fn draw(&mut self, list: &DrawList, images: &Images, packs: &Packs, pics: Pictures) {
        for op in list.ops() {
            match *op {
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
                // Drawn only through `VideoDraw` (`render.rs`).
                _ => {}
            }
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
        for py in y0..y1 {
            // Source position of this pixel's centre, in 1/256 pixel.
            let v = ((2 * (py - ry) + 1) as i64 * img.h as i64 * 128 / rh as i64) as i32;
            let row = ((py - self.y0) * self.width) as usize;
            for px in x0..x1 {
                let u = ((2 * (px - rx) + 1) as i64 * img.w as i64 * 128 / rw as i64) as i32;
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
        if a == 255 {
            self.buf[o] = c.0;
            self.buf[o + 1] = c.1;
            self.buf[o + 2] = c.2;
        } else {
            let na = 255 - a;
            self.buf[o] = div255(c.0 as u32 * a + self.buf[o] as u32 * na) as u8;
            self.buf[o + 1] = div255(c.1 as u32 * a + self.buf[o + 1] as u32 * na) as u8;
            self.buf[o + 2] = div255(c.2 as u32 * a + self.buf[o + 2] as u32 * na) as u8;
        }
    }

    /// Draw `run` from `pack`'s strike at `ppem`, each glyph's bitmap
    /// placed at its origin rounded to a whole pixel. A glyph the strike
    /// lacks draws nothing.
    #[allow(
        clippy::too_many_arguments,
        reason = "the frozen reference glyph draw keeps the signature raster.rs is compared against"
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
        for py in py0..py1 {
            let cy = axis_cover(y0, y1, py);
            let row = ((py - self.y0) * self.width) as usize;
            for px in px0..px1 {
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
        for py in py0..py1 {
            let row = ((py - self.y0) * self.width) as usize;
            for px in px0..px1 {
                // Coverage in 1/4096: the clip's, times the shape's.
                let clip_cov = axis_cover(clip.x, clip.x + clip.w, px)
                    * axis_cover(clip.y, clip.y + clip.h, py);
                if clip_cov == 0 {
                    continue;
                }
                if side != SIDE_ALL && border_side(r, w, px, py) != side {
                    continue;
                }
                let mut cov = rounded_cover(r, outer_radii, px, py);
                if ring {
                    cov = cov.saturating_sub(rounded_cover(inner, inner_radii, px, py));
                }
                let cov = (cov * clip_cov / 4096 * 255 + 2048) / 4096;
                let alpha = div255(c.3 as u32 * cov);
                if alpha != 0 {
                    self.blend((row + px as usize) * SCRATCH_BPP, c, alpha);
                }
            }
        }
    }

    /// Write this band as RGB565 LE into `out` from byte `base`.
    pub fn to_rgb565(&self, out: &mut [u8], base: usize) {
        let n = (self.rows * self.width) as usize;
        for i in 0..n {
            let o = i * SCRATCH_BPP;
            let r = (self.buf[o] as u32 * 31 + 127) / 255;
            let g = (self.buf[o + 1] as u32 * 63 + 127) / 255;
            let b = (self.buf[o + 2] as u32 * 31 + 127) / 255;
            let v = ((r << 11) | (g << 5) | b) as u16;
            let le = v.to_le_bytes();
            out[base + i * 2] = le[0];
            out[base + i * 2 + 1] = le[1];
        }
    }
}

/// Render rows `y0 .. y0 + rows` of a `width`-pixel frame: clear to `clear`,
/// draw `list`, and write the rows into `frame` as RGB565 LE. `scratch` must
/// hold `rows * width` RGB888 pixels.
#[allow(
    clippy::too_many_arguments,
    reason = "the reference render_rows keeps the span rasteriser's signature so the probe calls both alike"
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
    let mut band = Band {
        y0,
        rows,
        width,
        buf: &mut scratch[..n],
    };
    band.clear(clear);
    band.draw(list, images, packs, pics);
    band.to_rgb565(frame, (y0 * width) as usize * 2);
}

/// Render rows `y0 .. y0 + rows` of a `width`-pixel frame as `render_rows`
/// does, but into `out` from its start: `rows * width` RGB565 LE pixels.
#[allow(
    clippy::too_many_arguments,
    reason = "the reference render_band keeps the span rasteriser's signature so the probe calls both alike"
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
    let mut band = Band {
        y0,
        rows,
        width,
        buf: &mut scratch[..n],
    };
    band.clear(clear);
    band.draw(list, images, packs, pics);
    band.to_rgb565(out, 0);
}
