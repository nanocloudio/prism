//! Gradients as `VideoDraw` paints (CSS Images 3 §3, 4 §3.3; Fluxor's
//! VideoDraw Amendment C): a box's `background-image` gradient, as the
//! image writes it (`document::Grad` and its stops), resolved for a box
//! of one size into a `PAINT` (`draw::PaintDef`), which the encoder
//! writes before the fills that take it.
//!
//! Every stop position is fixed up as CSS Images 4 §3.5.3 says, and each
//! colour hint is replaced by nine stops on the curve it names, as the reference engine
//! does (as it resolves midpoints): the reference browser draws
//! a hint as those stops, linearly between them. Stops whose alphas differ
//! interpolate premultiplied. A conic gradient's angles run from its
//! `from` angle by the paint's own rotation, so a turn is `[0, 1)` of its
//! sweep and the extend repeats it.

use super::super::document::{
    Grad, Stop, Sz, GK_CORNER, GK_LINEAR, GK_RADIAL, GK_REPEAT, GR_CIRCLE, GR_CLOSEST_CORNER,
    GR_CLOSEST_SIDE, GR_EXPLICIT, GR_FARTHEST_SIDE, MAX_STOPS, STOP_HINT, SZ_AUTO, SZ_PCT, SZ_PX,
};
use super::super::draw::{fixed, Arr, PaintDef, Slice, PAINT_STOPS};

/// `VideoDraw`'s paint kinds and extend modes (`PAINT_*`, `EXTEND_*`).
const LINEAR: u8 = 0;
const RADIAL: u8 = 1;
const SWEEP: u8 = 2;
const PAD: u8 = 0;
const REPEAT: u8 = 1;
/// 1.0 in 16.16.
const ONE: i64 = 1 << 16;

/// A gradient as the image writes it: its geometry and stops.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Gradient {
    pub geo: Grad,
    pub n: u8,
    pub stops: [Stop; MAX_STOPS],
}

impl Gradient {
    pub const NONE: Gradient = Gradient {
        geo: super::super::document::GRAD0,
        n: 0,
        stops: [super::super::document::STOP0; MAX_STOPS],
    };
}

/// `v`, px (CSS fx) or a percentage (of `of`, device fx), in device fx at
/// ratio `k` (eighths).
fn length(v: Sz, of: i64, k: i32) -> i64 {
    if v.kind == SZ_PCT {
        of * v.v as i64 / 10_000
    } else {
        v.v as i64 * k as i64 / 8
    }
}

/// The integer square root of `v` (`v >= 0`).
pub fn isqrt(v: i64) -> i64 {
    if v <= 0 {
        return 0;
    }
    let mut x = v;
    let mut y = (x + 1) / 2;
    while y < x {
        x = y;
        y = (x + v.checked_div(x).unwrap_or(0)) / 2;
    }
    x
}

/// `log2 x` of `x` in 16.16 (`x > 0`), in 16.16: integer only, as a
/// chip without floating point runs it.
fn log2(x: i64) -> i64 {
    if x <= 0 {
        return i64::MIN / 4;
    }
    // `x` as `m × 2^ip`, `m` in [1, 2) in 2.30.
    let top = 63 - x.leading_zeros() as i64;
    let ip = top - 16;
    let mut m = if top > 30 {
        x >> (top - 30)
    } else {
        x << (30 - top)
    };
    let mut frac = 0i64;
    for _ in 0..16 {
        m = (m * m) >> 30;
        frac <<= 1;
        if m >= 2 << 30 {
            m >>= 1;
            frac |= 1;
        }
    }
    (ip << 16) + frac
}

/// `2^(2^-i)` for `i` 1-16, in 2.30.
const ROOTS: [i64; 16] = [
    1518500250, 1276901417, 1170923762, 1121280436, 1097253708, 1085434106, 1079572136, 1076653033,
    1075196443, 1074468888, 1074105294, 1073923544, 1073832680, 1073787251, 1073764537, 1073753181,
];

/// `2^y` of `y` in 16.16, in 16.16: 0 below 2^-16.
fn exp2(y: i64) -> i64 {
    let ip = y >> 16;
    let f = y & 0xFFFF;
    let mut r = 1i64 << 30;
    for (i, root) in ROOTS.iter().enumerate() {
        if f & (0x8000 >> i) != 0 {
            r = (r * root) >> 30;
        }
    }
    // 2.30 to 16.16, times 2^ip.
    let shift = 14 - ip;
    if shift >= 62 {
        0
    } else if shift >= 0 {
        (r + (1 << shift >> 1)) >> shift
    } else {
        r << (-shift).min(16)
    }
}

/// Channel `a` to `b` at `f` (16.16 of the way), rounded, within 0-255.
fn mix(a: u8, b: u8, f: i64) -> u8 {
    let v = (i64::from(a) << 16) + f * (i64::from(b) - i64::from(a)) + (1 << 15);
    (v >> 16).clamp(0, 255) as u8
}

/// Each channel of `a` and `b` mixed (`mix`).
#[inline(never)]
fn mix4(a: [u8; 4], b: [u8; 4], f: i64) -> [u8; 4] {
    [
        mix(a[0], b[0], f),
        mix(a[1], b[1], f),
        mix(a[2], b[2], f),
        mix(a[3], b[3], f),
    ]
}

/// The stops `out` holds, each an offset (16.16 of the gradient line,
/// or of a turn) and a colour.
struct Stops {
    v: Arr<(i64, [u8; 4]), PAINT_STOPS>,
    n: usize,
    /// A stop did not fit.
    over: bool,
}

impl Stops {
    fn push(&mut self, at: i64, c: [u8; 4]) {
        if self.n < PAINT_STOPS {
            self.v[self.n] = (at, c);
            self.n += 1;
        } else {
            self.over = true;
        }
    }
}

/// Resolve gradient `g`'s stops on a line `len` long (device fx; for a
/// conic gradient, ignored: its `SZ_PX` positions are angles in 1/65,536
/// turn): CSS Images 4 §3.5.3's fix-up, then the colour hints as the reference engine
/// draws them. `None` when they do not fit `PAINT_STOPS`.
fn resolve_stops(g: &Gradient, len: i64, k: i32, conic: bool, out: &mut Stops) -> Option<()> {
    let n = (g.n as usize).min(MAX_STOPS);
    let mut at = Arr([0i64; MAX_STOPS]);
    let mut set = Arr([false; MAX_STOPS]);
    for (i, s) in fixed::at(&g.stops, ..n).iter().enumerate() {
        let kind = s.at.kind & !STOP_HINT;
        set[i] = kind != SZ_AUTO;
        at[i] = match kind {
            SZ_PCT => s.at.v as i64 * ONE / 10_000,
            SZ_PX if conic => s.at.v as i64,
            SZ_PX => (s.at.v as i64 * k as i64 * ONE / 8)
                .checked_div(len)
                .unwrap_or(0),
            _ => 0,
        };
    }
    if n == 0 {
        return None;
    }
    if !set[0] {
        (at[0], set[0]) = (0, true);
    }
    if !set[n - 1] {
        (at[n - 1], set[n - 1]) = (ONE, true);
    }
    let mut most = at[0];
    for i in 0..n {
        if set[i] {
            at[i] = at[i].max(most);
            most = at[i];
        }
    }
    let mut i = 0;
    while i + 1 < n {
        let mut j = i + 1;
        while !set[j] {
            j += 1;
        }
        let span = (j - i) as i64;
        for m in i + 1..j {
            at[m] = at[i]
                + ((at[j] - at[i]) * (m - i) as i64)
                    .checked_div(span)
                    .unwrap_or(0);
        }
        i = j;
    }
    let hint = |i: usize| g.stops[i].at.kind & STOP_HINT != 0;
    for i in 0..n {
        if !hint(i) {
            out.push(at[i], g.stops[i].c);
            continue;
        }
        // A hint between colour stops `i - 1` and `i + 1` (the compiler
        // writes one nowhere else).
        if i == 0 || i + 1 >= n {
            continue;
        }
        let (o1, o, o2) = (at[i - 1], at[i], at[i + 1]);
        if o - o1 == o2 - o {
            continue;
        }
        if o1 == o {
            out.push(o, g.stops[i + 1].c);
            continue;
        }
        if o2 == o {
            out.push(o, g.stops[i - 1].c);
            continue;
        }
        let (c1, c2) = (g.stops[i - 1].c, g.stops[i + 1].c);
        let (d1, d2) = (o - o1, o2 - o);
        let mut pos = [0i64; 9];
        if d1 > d2 {
            for (y, p) in pos[..7].iter_mut().enumerate() {
                *p = o1 + d1 * (7 + y) as i64 / 13;
            }
            pos[7] = o + d2 / 3;
            pos[8] = o + d2 * 2 / 3;
        } else {
            pos[0] = o1 + d1 / 3;
            pos[1] = o1 + d1 * 2 / 3;
            for (y, p) in pos[2..].iter_mut().enumerate() {
                *p = o + d2 * y as i64 / 13;
            }
        }
        // powf(rel, ln 0.5 / ln mid), as 2^(log2 rel × -1 / log2 mid).
        let span = o2 - o1;
        let mid = (d1 << 16).checked_div(span).unwrap_or(0);
        let e = (-(1i64 << 32)).checked_div(log2(mid)).unwrap_or(0);
        for p in pos {
            let rel = ((p - o1) << 16).checked_div(span).unwrap_or(0);
            let m = if rel <= 0 {
                0
            } else {
                exp2((log2(rel) * e) >> 16)
            };
            out.push(p, mix4(c1, c2, m));
        }
    }
    (!out.over).then_some(())
}

/// The colour `t` along stops `s` (straight interpolation), as a pad
/// extends them.
fn colour_at(s: &[(i64, [u8; 4])], t: i64) -> [u8; 4] {
    let s = Slice(s);
    let Some(j) = s.iter().position(|&(o, _)| o > t) else {
        return s.last().map_or([0; 4], |x| x.1);
    };
    if j == 0 {
        return s[0].1;
    }
    let ((o0, a), (o1, b)) = (s[j - 1], s[j]);
    let f = ((t - o0) << 16).checked_div((o1 - o0).max(1)).unwrap_or(0);
    mix4(a, b, f)
}

/// Gradient `g` as the paint of a `w` x `h` box (its padding box, device
/// fx) at ratio `k`. `None` when its stops do not fit a paint.
pub fn paint(g: &Gradient, w: i64, h: i64, k: i32) -> Option<PaintDef> {
    let geo = &g.geo;
    let kind = geo.kind & 3;
    let mut p = PaintDef::NONE;
    p.extend = if geo.kind & GK_REPEAT != 0 {
        REPEAT
    } else {
        PAD
    };
    let mut stops = Stops {
        v: Arr([(0, [0; 4]); PAINT_STOPS]),
        n: 0,
        over: false,
    };
    let (cx, cy) = (length(geo.at[0], w, k), length(geo.at[1], h, k));
    match kind {
        GK_LINEAR => {
            p.kind = LINEAR;
            let (half_x, half_y, line);
            if geo.kind & GK_CORNER != 0 {
                // Perpendicular to the diagonal between the two other
                // corners: towards the corner (sx H, sy W) / |(W, H)|, and
                // as long as 2 W H / |(W, H)|.
                let sx = if geo.a & 1 != 0 { 1 } else { -1 };
                let sy = if geo.a & 2 != 0 { 1 } else { -1 };
                let d2 = w * w + h * h;
                line = (2 * w * h).checked_div(isqrt(d2)).unwrap_or(0);
                half_x = (sx * h * w * h).checked_div(d2).unwrap_or(0);
                half_y = (sy * w * w * h).checked_div(d2).unwrap_or(0);
            } else {
                let (dx, dy) = (geo.a as i64, geo.b as i64);
                line = (w * dx.abs() + h * dy.abs()) >> 16;
                half_x = dx * line / (2 * ONE);
                half_y = dy * line / (2 * ONE);
            }
            let (mut mx, mut my) = (w / 2, h / 2);
            // Fluxor's `linear_t` halves a line of 2^15 fx or more without
            // its sample's offset: draw a long one at a power of two
            // smaller, scaled back up by the paint's matrix.
            let (mut half_x, mut half_y) = (half_x, half_y);
            let mut s = 1 << 16;
            while s < 1 << 28 && ((2 * half_x).abs() >= 1 << 15 || (2 * half_y).abs() >= 1 << 15) {
                (half_x, half_y, mx, my) = (half_x >> 1, half_y >> 1, mx >> 1, my >> 1);
                s <<= 1;
            }
            p.m = [s, 0, 0, s];
            p.geo = [
                (mx - half_x) as i32,
                (my - half_y) as i32,
                (mx + half_x) as i32,
                (my + half_y) as i32,
                0,
                0,
            ];
            resolve_stops(g, line, k, false, &mut stops)?;
        }
        GK_RADIAL => {
            p.kind = RADIAL;
            let (l, r, t, b) = (cx.abs(), (w - cx).abs(), cy.abs(), (h - cy).abs());
            let circle = geo.a & GR_CIRCLE != 0;
            let size = geo.a >> 1;
            let (near, far) = ((l.min(r), t.min(b)), (l.max(r), t.max(b)));
            let (mut rx, mut ry) = match size {
                GR_EXPLICIT => (
                    length(geo.size[0], w, k),
                    length(if circle { geo.size[0] } else { geo.size[1] }, h, k),
                ),
                GR_CLOSEST_SIDE if circle => {
                    let v = near.0.min(near.1);
                    (v, v)
                }
                GR_FARTHEST_SIDE if circle => {
                    let v = far.0.max(far.1);
                    (v, v)
                }
                GR_CLOSEST_SIDE => near,
                GR_FARTHEST_SIDE => far,
                _ => {
                    let c = if size == GR_CLOSEST_CORNER { near } else { far };
                    if circle {
                        let v = isqrt(c.0 * c.0 + c.1 * c.1);
                        (v, v)
                    } else {
                        // The side's aspect ratio, through the corner:
                        // each radius √2 times the side's.
                        ((c.0 * 92_682) >> 16, (c.1 * 92_682) >> 16)
                    }
                }
            };
            if circle && size == GR_EXPLICIT {
                ry = rx;
            }
            rx = rx.max(0);
            ry = ry.max(0);
            let big = rx.max(ry);
            p.at = [cx as i32, cy as i32];
            if rx == 0 || ry == 0 {
                // A degenerate ending shape: the last colour (CSS Images
                // 3 §3.2.4), as a linear paint of one point paints it.
                p.kind = LINEAR;
            } else {
                p.geo = [0, 0, 0, 0, 0, big as i32];
                p.m = [
                    (rx << 16).checked_div(big).unwrap_or(0) as i32,
                    0,
                    0,
                    (ry << 16).checked_div(big).unwrap_or(0) as i32,
                ];
            }
            // Stops are measured along the ray to the right: `rx`.
            resolve_stops(g, rx, k, false, &mut stops)?;
        }
        _ => {
            // Conic (GK_CONIC): the sweep turned to start at `from`.
            p.kind = SWEEP;
            p.at = [cx as i32, cy as i32];
            let (a, b) = (geo.a, geo.b);
            p.m = [a, b, -b, a];
            // Turned back a 65,536th: an angle on a stop (or on `from`)
            // takes the colour before it, as the reference browser's float angles do.
            p.geo = [0, 0, 1, ONE as i32 + 1, 0, 0];
            resolve_stops(g, ONE, k, true, &mut stops)?;
            if p.extend == PAD {
                // A turn is [0, 1): clip the stops to it, each end at the
                // colour there, and repeat it.
                let s = stops.v;
                let n = stops.n;
                let mut clipped = Stops {
                    v: Arr([(0, [0; 4]); PAINT_STOPS]),
                    n: 0,
                    over: false,
                };
                clipped.push(0, colour_at(&s[..n], 0));
                for &(o, c) in &s[..n] {
                    if o > 0 && o < ONE {
                        clipped.push(o, c);
                    }
                }
                clipped.push(ONE, colour_at(&s[..n], ONE));
                if clipped.over {
                    return None;
                }
                stops = clipped;
                p.extend = REPEAT;
            }
        }
    }
    if stops.n == 0 {
        return None;
    }
    if p.extend == PAD {
        // Padded ends as stops of their own: before two stops at one
        // offset the first's colour holds, which the paint would not
        // give for its first stop doubled.
        let (s, n) = (stops.v, stops.n);
        let mut ends = Stops {
            v: Arr([(0, [0; 4]); PAINT_STOPS]),
            n: 0,
            over: false,
        };
        if s[0].0 > 0 {
            ends.push(0, s[0].1);
        }
        for &(o, c) in &s[..n] {
            ends.push(o, c);
        }
        if s[n - 1].0 < ONE {
            ends.push(ONE, s[n - 1].1);
        }
        if ends.over {
            return None;
        }
        stops = ends;
    }
    let first_a = stops.v[0].1[3];
    p.premul = stops.v[..stops.n].iter().any(|s| s.1[3] != first_a);
    p.n = stops.n as u8;
    for (d, s) in p.stops.iter_mut().zip(&stops.v[..stops.n]) {
        *d = (s.0.max(i32::MIN as i64).min(i32::MAX as i64) as i32, s.1);
    }
    Some(p)
}
