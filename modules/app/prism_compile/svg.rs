//! SVG pictures.
//!
//! The compiler draws each SVG a document uses, inline (`<svg>`) or from a
//! file (`<img src="*.svg">`), into a picture at each device scale the build
//! serves; the session composites the picture and never sees the vector.
//! This file parses the SVG subset and rasterises it.
//!
//! # The subset
//!
//! Shapes: `path` (every command, absolute and relative, with arcs),
//! `rect` (with `rx`/`ry`), `circle`, `ellipse`, `line`, `polyline`,
//! `polygon`; `g`; `a` without a link, a group; `switch`, which draws its
//! first child that takes conditions (not `title`, `desc` or `metadata`),
//! a `systemLanguage` or `requiredExtensions` there refused; `title`,
//! `desc`, `metadata` and `view`, which draw nothing; a shape's children,
//! which draw nothing (an animation element there is refused).
//! Viewports (SVG 2 §5.1.2): an `svg` inside the SVG is a viewport at its
//! `x` and `y` after its `transform`, at its `width` and `height` (100% by
//! default), with its `viewBox` and `preserveAspectRatio`, clipped as a
//! `symbol` is (below).
//! Re-use (SVG 2 §5.6): `defs` and `symbol` draw nothing where they stand;
//! `use` draws the element its `href` (or `xlink:href`) names, as a shadow
//! tree whose properties inherit from the `use` (so `currentColor` is the
//! `use`'s colour), translated by its `x` and `y`. A `symbol` it names is a
//! viewport at the `use`'s `width` and `height` (else the symbol's own, else
//! 100%), with its `viewBox` and `preserveAspectRatio`, clipped there unless
//! `overflow` is `visible`: Prism draws no clip, so a symbol whose drawing
//! passes its viewport is refused, except a filled, unstroked, square
//! cornered `rect` square to it, cut to what lies inside (exactly what
//! the clip leaves, nothing where it lies wholly outside). The picture's
//! own box clips the same way. A `use` naming an `svg` sizes it
//! as it sizes a `symbol`. A `use` names an element of the same
//! document (any of an HTML document's SVGs) or of the one SVG file the
//! picture's [`Src`] holds (`icons.svg#gear`), read by the compiler. A
//! cycle, nesting past [`MAX_USES`] and more than [`MAX_INSTANCES`]
//! instances are refused; a name that matches nothing draws nothing.
//! Painting: `fill` and `stroke` as colours, `none` or `currentColor`;
//! `fill-rule`; `fill-opacity`, `stroke-opacity` and `opacity`;
//! `stroke-width`, `stroke-linecap`, `stroke-linejoin`,
//! `stroke-miterlimit`; `transform` (every function) and `transform-origin`
//! (keywords, lengths, percentages of the nearest viewport, SVG's
//! `transform-box: view-box`); `color` set inside the SVG, which its
//! `currentColor` then is; `display: none` and
//! `visibility`; each as a presentation attribute or in a `style`
//! attribute. The root's `width`, `height`, `viewBox` and
//! `preserveAspectRatio`. Anything else that would change what is drawn
//! (gradients, clipping, masks, filters, text, dashes, markers, links,
//! a `class` the document's stylesheets could reach) is
//! refused, with its place in the source.
//!
//! # Rasterisation
//!
//! Each shape's outline is flattened to polygons in user space, to within
//! 1/20 of a device pixel, then mapped to device space. A stroke is the
//! union of a quadrilateral per segment, a join per vertex and a cap per
//! open end, each oriented the same way, so the non-zero rule fills their
//! union. Coverage is exact across each pixel and sampled on 16 lines down
//! it. Shapes composite source-over in 8-bit premultiplied sRGB, in
//! document order, as browsers draw SVG; `opacity` on a group, or on a
//! shape that both fills and strokes, draws into a layer first.
//!
//! Arithmetic is `f64` with this file's own square root and trigonometry,
//! as a `no_std` module has no maths library; the compiler runs on the
//! build host, so a picture's bytes are the same on every build.

use fluxor_abi::contracts::glyph_pack as gp;
use fluxor_abi::contracts::video_draw as vd;

use super::super::shape;

#[path = "smil.rs"]
mod smil;
#[path = "svg_fo.rs"]
mod svg_fo;
pub use svg_fo::{fo_close, fo_place, FoPlace, Inherit, INHERIT0, MAX_FO};

/// Largest picture side, in device pixels.
pub const MAX_SIDE: usize = 512;
const MAX_PX: usize = MAX_SIDE * MAX_SIDE;

/// Whether a `w` x `h` device pixel picture can be baked (drawn into the
/// canvas). One that cannot is drawn only as paths, where it can be
/// (an SVG document's root at its viewport, `svgdoc.rs`).
pub fn fits(w: usize, h: usize) -> bool {
    w > 0 && h > 0 && w <= MAX_SIDE && h <= MAX_SIDE
}
const MAX_EDGES: usize = 32 * 1024;
const MAX_PTS: usize = 16 * 1024;
const MAX_SUBPATHS: usize = 1024;
const MAX_DEPTH: usize = 32;
/// `<use>` instances one inside another, at most.
pub const MAX_USES: usize = 8;
/// `<use>` instances one picture draws, at most (a capacity: a sprite
/// used many times, or uses of uses, multiply).
pub const MAX_INSTANCES: usize = 256;
/// The longest `#id` a `<use>` names.
const MAX_ID: usize = 128;
/// Bytes of `VideoDraw` records one picture's program holds (`prog`).
pub const MAX_PROG: usize = 96 * 1024;
/// Groups a picture's program opens at once (opacity, masks, a mask's two
/// among them): at most the draw consumer's `layer_depth`, the session's
/// renderer's 4 (a program inside CSS groups draws where they leave room).
pub const MAX_GROUPS: usize = 4;
/// Masks live at once (`mask_depth`, the renderer's 1).
pub const MAX_MASKS: usize = 1;
/// Clip paths live at once: the renderer's 4 (`clip_paths`) less the
/// one the session draws a program inside (`video_draw.rs` `fits`), so a
/// program past it is refused rather than sent and drawn blank. What a
/// `clip-path` and the viewports that clip hold.
pub const MAX_CLIPS: usize = 3;
/// SAVE levels (groups among them) a program opens: the stream's
/// `max_depth` (8) less the session's two.
const MAX_SAVES: usize = 6;
/// Stops one gradient draws with (`gradient_stops`).
pub const MAX_STOPS: usize = 32;
/// Markers one shape draws, at most.
const MAX_MARKS: usize = 256;
/// Markers drawn one inside another's content.
const MAX_MARKER_NEST: usize = 4;
/// Patterns drawn one inside another's tile.
const MAX_PATTERN_NEST: usize = 2;
/// A marker vertex's kind, the marker property that draws there.
const MK_START: u8 = 0;
const MK_MID: u8 = 1;
const MK_END: u8 = 2;
/// A path segment's kind, as markers are placed.
const MK_MOVE: u8 = 1;
const MK_CLOSE: u8 = 2;
const MK_SEG: u8 = 3;
/// Shapes one `<clipPath>` holds.
const MAX_KIDS: usize = 16;
/// Tiles a pattern draws one shape with.
const MAX_TILES: usize = 1024;
/// Paint servers a reference (`href`) chain passes, at most.
const MAX_CHAIN: usize = 8;
/// Sample lines down each pixel.
const LINES: usize = 16;
/// Coverage units across a pixel on one sample line.
const ACROSS: i64 = 256;
/// Flattening tolerance, in device pixels.
const TOL: f64 = 0.05;

const PI: f64 = core::f64::consts::PI;

/// Why a picture cannot be drawn: a message, and where in the SVG source.
#[derive(Clone, Copy, Debug)]
pub struct Fail {
    pub at: usize,
    pub msg: &'static [u8],
}

fn fail<T>(at: usize, msg: &'static [u8]) -> Result<T, Fail> {
    Err(Fail { at, msg })
}

// --- Maths ------------------------------------------------------------------

pub(super) fn sqrt(v: f64) -> f64 {
    if v <= 0.0 {
        return 0.0;
    }
    // A first guess from the exponent, then Newton's method.
    let mut x = f64::from_bits((v.to_bits() >> 1) + (1023u64 << 51));
    for _ in 0..6 {
        x = 0.5 * (x + v / x);
    }
    x
}

/// The natural logarithm of `v` > 0: its exponent, and `2 atanh(z)` of
/// its mantissa brought within a square root of two of 1.
fn ln(v: f64) -> f64 {
    let bits = v.to_bits();
    let mut e = ((bits >> 52) & 0x7FF) as i64 - 1023;
    let mut m = f64::from_bits((bits & 0x000F_FFFF_FFFF_FFFF) | (1023u64 << 52));
    if m > core::f64::consts::SQRT_2 {
        m *= 0.5;
        e += 1;
    }
    let z = (m - 1.0) / (m + 1.0);
    let (z2, mut t, mut s) = (z * z, z, 0.0);
    for k in 0..16 {
        s += t / (2 * k + 1) as f64;
        t *= z2;
    }
    2.0 * s + e as f64 * core::f64::consts::LN_2
}

/// `e^v`: `2^k e^r`, |r| <= ln 2 / 2, by its series.
fn exp(v: f64) -> f64 {
    let k = floor(v / core::f64::consts::LN_2 + 0.5);
    let r = v - k * core::f64::consts::LN_2;
    let (mut t, mut s) = (1.0, 1.0);
    for n in 1..20 {
        t *= r / n as f64;
        s += t;
    }
    s * f64::from_bits(((k as i64 + 1023).clamp(1, 2046) as u64) << 52)
}

/// `|v|^p` with `v`'s sign.
pub(super) fn spow(v: f64, p: f64) -> f64 {
    let a = abs(v);
    let r = if a > 0.0 { exp(p * ln(a)) } else { 0.0 };
    if v < 0.0 {
        -r
    } else {
        r
    }
}

fn abs(v: f64) -> f64 {
    if v < 0.0 {
        -v
    } else {
        v
    }
}

pub(super) fn floor(v: f64) -> f64 {
    let t = v as i64 as f64;
    if t > v {
        t - 1.0
    } else {
        t
    }
}

fn ceil(v: f64) -> f64 {
    -floor(-v)
}

/// `sin` and `cos` together, from a Taylor series around the nearest
/// multiple of a quarter turn.
pub(super) fn sincos(a: f64) -> (f64, f64) {
    let q = floor(a / (PI / 2.0) + 0.5);
    let r = a - q * (PI / 2.0);
    let r2 = r * r;
    let mut s = r;
    let mut c = 1.0;
    let mut ts = r;
    let mut tc = 1.0;
    for k in 1..12 {
        let k = k as f64;
        ts = -ts * r2 / ((2.0 * k) * (2.0 * k + 1.0));
        tc = -tc * r2 / ((2.0 * k - 1.0) * (2.0 * k));
        s += ts;
        c += tc;
    }
    match (q as i64).rem_euclid(4) {
        0 => (s, c),
        1 => (c, -s),
        2 => (-s, -c),
        _ => (-c, s),
    }
}

fn atan(x: f64) -> f64 {
    if x < 0.0 {
        return -atan(-x);
    }
    if x > 1.0 {
        return PI / 2.0 - atan(1.0 / x);
    }
    // Reduce below tan(pi/12), then a Taylor series.
    let k = 2.0 - sqrt(3.0);
    if x > k {
        let s3 = sqrt(3.0);
        return PI / 6.0 + atan((x * s3 - 1.0) / (s3 + x));
    }
    let x2 = x * x;
    let mut t = x;
    let mut sum = x;
    for n in 1..14 {
        t = -t * x2;
        sum += t / (2 * n + 1) as f64;
    }
    sum
}

pub(super) fn atan2(y: f64, x: f64) -> f64 {
    if x > 0.0 {
        atan(y / x)
    } else if x < 0.0 {
        if y >= 0.0 {
            atan(y / x) + PI
        } else {
            atan(y / x) - PI
        }
    } else if y > 0.0 {
        PI / 2.0
    } else if y < 0.0 {
        -PI / 2.0
    } else {
        0.0
    }
}

fn hypot(x: f64, y: f64) -> f64 {
    sqrt(x * x + y * y)
}

/// The point `t` of the way from `a` to `b`.
fn lerp(a: (f64, f64), b: (f64, f64), t: f64) -> (f64, f64) {
    (a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t)
}

/// Cubic `b` at `t`.
fn cubic_at(b: [(f64, f64); 4], t: f64) -> (f64, f64) {
    split_cubic(b, t)[3]
}

/// Cubic `b` split at `t` (de Casteljau): the first part's points, then
/// the second's after the point they share.
fn split_cubic(b: [(f64, f64); 4], t: f64) -> [(f64, f64); 7] {
    let (p01, p12, p23) = (
        lerp(b[0], b[1], t),
        lerp(b[1], b[2], t),
        lerp(b[2], b[3], t),
    );
    let (p012, p123) = (lerp(p01, p12, t), lerp(p12, p23, t));
    let m = lerp(p012, p123, t);
    [b[0], p01, p012, m, p123, p23, b[3]]
}

/// An affine map: `x' = a x + c y + e`, `y' = b x + d y + f`.
#[derive(Clone, Copy, Default)]
struct Tf {
    a: f64,
    b: f64,
    c: f64,
    d: f64,
    e: f64,
    f: f64,
}

const ID: Tf = Tf {
    a: 1.0,
    b: 0.0,
    c: 0.0,
    d: 1.0,
    e: 0.0,
    f: 0.0,
};

impl Tf {
    /// `self` after `o`: `o` applies first.
    fn then(self, o: Tf) -> Tf {
        Tf {
            a: o.a * self.a + o.b * self.c,
            b: o.a * self.b + o.b * self.d,
            c: o.c * self.a + o.d * self.c,
            d: o.c * self.b + o.d * self.d,
            e: o.e * self.a + o.f * self.c + self.e,
            f: o.e * self.b + o.f * self.d + self.f,
        }
    }

    fn apply(&self, x: f64, y: f64) -> (f64, f64) {
        (
            self.a * x + self.c * y + self.e,
            self.b * x + self.d * y + self.f,
        )
    }

    fn is_id(&self) -> bool {
        self.a == 1.0
            && self.b == 0.0
            && self.c == 0.0
            && self.d == 1.0
            && self.e == 0.0
            && self.f == 0.0
    }

    /// The transform that undoes this one, unless it collapses the plane.
    fn inverse(&self) -> Option<Tf> {
        let det = self.a * self.d - self.b * self.c;
        if abs(det) < 1e-12 {
            return None;
        }
        let (a, b, c, d) = (self.d / det, -self.b / det, -self.c / det, self.a / det);
        Some(Tf {
            a,
            b,
            c,
            d,
            e: -(a * self.e + c * self.f),
            f: -(b * self.e + d * self.f),
        })
    }

    /// How far a unit in user space can stretch in device space.
    fn scale(&self) -> f64 {
        let s = hypot(self.a, self.b).max(hypot(self.c, self.d));
        if s > 0.0 {
            s
        } else {
            1.0
        }
    }
}

// --- Lexing -----------------------------------------------------------------

fn is_ws(c: u8) -> bool {
    matches!(c, b' ' | b'\t' | b'\n' | b'\r' | b'\x0c')
}

pub(super) fn eq_ci(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.eq_ignore_ascii_case(y))
}

pub(super) fn trim(mut s: &[u8]) -> &[u8] {
    while let [c, r @ ..] = s {
        if !is_ws(*c) {
            break;
        }
        s = r;
    }
    while let [r @ .., c] = s {
        if !is_ws(*c) {
            break;
        }
        s = r;
    }
    s
}

/// A number at `s[*i..]` (SVG's grammar: sign, digits, point, exponent),
/// skipping white space and a comma before it.
fn number(s: &[u8], i: &mut usize) -> Option<f64> {
    let mut j = *i;
    while j < s.len() && (is_ws(s[j]) || s[j] == b',') {
        j += 1;
    }
    let mut neg = false;
    if j < s.len() && (s[j] == b'-' || s[j] == b'+') {
        neg = s[j] == b'-';
        j += 1;
    }
    let mut v = 0.0f64;
    let mut digits = 0;
    while j < s.len() && s[j].is_ascii_digit() {
        v = v * 10.0 + (s[j] - b'0') as f64;
        j += 1;
        digits += 1;
    }
    if j < s.len() && s[j] == b'.' {
        j += 1;
        let mut scale = 0.1;
        while j < s.len() && s[j].is_ascii_digit() {
            v += (s[j] - b'0') as f64 * scale;
            scale *= 0.1;
            j += 1;
            digits += 1;
        }
    }
    if digits == 0 {
        return None;
    }
    if j < s.len() && (s[j] == b'e' || s[j] == b'E') {
        let mut k = j + 1;
        let mut eneg = false;
        if k < s.len() && (s[k] == b'-' || s[k] == b'+') {
            eneg = s[k] == b'-';
            k += 1;
        }
        if k < s.len() && s[k].is_ascii_digit() {
            let mut e = 0i32;
            while k < s.len() && s[k].is_ascii_digit() {
                e = (e * 10 + (s[k] - b'0') as i32).min(400);
                k += 1;
            }
            for _ in 0..e {
                if eneg {
                    v /= 10.0;
                } else {
                    v *= 10.0;
                }
            }
            j = k;
        }
    }
    *i = j;
    Some(if neg { -v } else { v })
}

/// An arc flag: a single `0` or `1`.
fn flag(s: &[u8], i: &mut usize) -> Option<bool> {
    let mut j = *i;
    while j < s.len() && (is_ws(s[j]) || s[j] == b',') {
        j += 1;
    }
    match s.get(j) {
        Some(b'0') => {
            *i = j + 1;
            Some(false)
        }
        Some(b'1') => {
            *i = j + 1;
            Some(true)
        }
        _ => None,
    }
}

/// A length: a number, `px` or a percentage of `pct_of`.
fn length(v: &[u8], pct_of: f64) -> Option<f64> {
    let v = trim(v);
    let mut i = 0;
    let n = number(v, &mut i)?;
    let u = crate::document::fixed::at(v, i..);
    // Absolute units, in CSS px (CSS Values 4 §6.2).
    let k = if u.is_empty() || eq_ci(u, b"px") {
        1.0
    } else if u == b"%" {
        return Some(n * pct_of / 100.0);
    } else if eq_ci(u, b"in") {
        96.0
    } else if eq_ci(u, b"cm") {
        96.0 / 2.54
    } else if eq_ci(u, b"mm") {
        96.0 / 25.4
    } else if eq_ci(u, b"q") {
        96.0 / 101.6
    } else if eq_ci(u, b"pt") {
        96.0 / 72.0
    } else if eq_ci(u, b"pc") {
        16.0
    } else {
        return None;
    };
    Some(n * k)
}

// --- Colours ----------------------------------------------------------------

#[derive(Clone, Copy, PartialEq)]
enum Paint {
    None,
    Rgba([u8; 4]),
    Current,
    /// `url(#id)` with any fallback: the value, as [`raw`] keeps it.
    Url(Raw),
    /// `context-fill` (true) or `context-stroke`: the paint of the shape
    /// a marker is drawn for (`Canvas::ctx`), taken where it is set.
    Context(bool),
}

/// A value kept by where it is (an address in the source and a length),
/// read back with [`at_raw`] against the same source; empty when `.1` is
/// 0.
type Raw = (usize, u32);

fn raw(v: &[u8]) -> Raw {
    (v.as_ptr() as usize, v.len() as u32)
}

/// The bytes `r` keeps, where they are in `mem`.
fn at_raw(mem: &[u8], r: Raw) -> &[u8] {
    let n = r.1 as usize;
    match r.0.checked_sub(mem.as_ptr() as usize) {
        Some(o) if n > 0 && o + n <= mem.len() => crate::document::fixed::at(mem, o..o + n),
        _ => &[],
    }
}

/// A colour value as the document's CSS reads it (the reference browser parses SVG's
/// presentation attributes as CSS), or `None` when it is not one Prism
/// reads.
fn colour(v: &[u8]) -> Option<[u8; 4]> {
    super::color(v)
}

// --- Styles -----------------------------------------------------------------

const CAP_BUTT: u8 = 0;
const CAP_ROUND: u8 = 1;
const CAP_SQUARE: u8 = 2;
const JOIN_MITER: u8 = 0;
const JOIN_ROUND: u8 = 1;
const JOIN_BEVEL: u8 = 2;

/// The inherited properties, as computed for one element.
#[derive(Clone, Copy)]
struct St {
    fill: Paint,
    stroke: Paint,
    fill_op: f64,
    stroke_op: f64,
    width: f64,
    evenodd: bool,
    cap: u8,
    join: u8,
    miter: f64,
    color: [u8; 4],
    /// `color` is set inside the SVG (on this element or one it inherits
    /// from): `currentColor` is that colour, not the host's.
    own_color: bool,
    visible: bool,
    /// `clip-rule: evenodd`.
    clip_evenodd: bool,
    /// `color-interpolation: linearRGB`, which a mask's luminance is
    /// taken in (the reference browser).
    linear: bool,
    /// `stroke-dasharray` and `stroke-dashoffset`, as written (empty:
    /// none, 0).
    dash: Raw,
    dash_off: Raw,
    /// `marker-start`, `marker-mid` and `marker-end` (`MK_*`), as written
    /// (empty: none).
    markers: [Raw; 3],
    /// Text: `font-size` in user units (0: the `<svg>` element's),
    /// `text-anchor` (`ANCHOR_*`), and the first property set that Prism
    /// does not draw text with.
    font_size: f64,
    anchor: u8,
    text_bad: Option<Fail>,
    /// `paint-order` (`PO_*`).
    order: u8,
    /// Where the animations of what it inherits (`smil::inherited`)
    /// stand: the tag of the group they animate
    /// and how far it is read (0: none); `anim2`, where `anim` is set,
    /// the group around that one animating it too (0: none).
    anim: [(u32, u32); 5],
    anim2: [(u32, u32); 5],
}

/// `paint-order`: the stroke before the fill; the markers before either.
const PO_STROKE_FIRST: u8 = 1;
const PO_MARKERS_EARLY: u8 = 2;

const ANCHOR_START: u8 = 0;
const ANCHOR_MIDDLE: u8 = 1;
const ANCHOR_END: u8 = 2;

/// One open element: its computed style, its transform to device space,
/// and whether it opened a layer.
#[derive(Clone, Copy)]
struct Frame {
    st: St,
    ctm: Tf,
    layer: Option<f64>,
    /// `display: none`, or inside such an element: nothing is drawn.
    hidden: bool,
    /// Draws nothing and holds nothing that draws (`title`, `desc`,
    /// `defs`, a `symbol` no `use` draws, ...).
    inert: bool,
    /// What a percentage length is of, in user units: the nearest
    /// viewport's size (its `viewBox`'s, where it has one).
    pct: (f64, f64),
    /// A `<use>`, whose instance is drawn next.
    using: Option<Using>,
    /// It set a viewport that clips (`clips`), to drop when it closes.
    clips: bool,
    /// A `<switch>` (`SW_*`): whether it has drawn its child.
    switch: u8,
    /// An animated `ALPHA` (`display`, `visibility`) is set here or
    /// above: one inside would set the alpha its own way (refused).
    alpha: bool,
    /// What its program closes when it closes, last first: `ends`
    /// records, each four bits of `end_bits` ([`END_RESTORE`] and the clip
    /// paths it drops, or [`END_GROUP`], [`END_MASKED`]).
    ends: u8,
    end_bits: u32,
}

/// What an element's program closes: a RESTORE (with the clip paths it
/// drops in the next two bits), a group's LAYER_END, a masked group's.
const END_RESTORE: u32 = 0;
const END_GROUP: u32 = 1;
const END_MASKED: u32 = 2;

/// Not a `<switch>`.
const SW_NONE: u8 = 0;
/// A `<switch>` that has yet to meet the child it draws.
const SW_OPEN: u8 = 1;
/// A `<switch>` past the child it draws: the rest draw nothing.
const SW_DONE: u8 = 2;

/// A `<use>` being drawn: its instance's tag, where to read on once the
/// instance is drawn (past the `use` and the children it does not draw),
/// and its size for a `symbol` it names.
#[derive(Clone, Copy)]
struct Using {
    target: usize,
    resume: usize,
    /// The end of what was being read, and which document it was: 0 the
    /// picture's own (and its HTML document's other SVGs), 1 the file.
    lim: usize,
    doc: u8,
    w: Option<f64>,
    h: Option<f64>,
}

/// A viewport that clips (a `symbol`'s): the rectangle `0..w` x `0..h` in
/// the space `inv` maps device space into. A `soft` one is the picture's
/// own box when recording paths: a path is not clipped where it is drawn,
/// so a shape passing it leaves the picture to its baked variants.
#[derive(Clone, Copy, Default)]
struct Clip {
    inv: Tf,
    w: f64,
    h: f64,
    soft: bool,
    /// What passes its top or left edge is never seen (`Root::origin`).
    origin: bool,
}

/// An SVG and what its references may name. Every byte is in `mem`, and
/// every place a [`Fail`] gives is an offset into it.
#[derive(Clone, Copy)]
pub struct Src<'a> {
    pub mem: &'a [u8],
    /// The SVG: `mem[at..end]`, starting with its `<svg>` element.
    pub at: usize,
    pub end: usize,
    /// The spans `#id` is looked for in, in document order: an HTML
    /// document's SVGs, this one among them. Empty: this SVG alone.
    pub doc: &'a [(usize, usize)],
    /// The SVG file a `use` may name (`file#id`): its name as the `href`
    /// writes it, and its bytes, `mem[.1 .. .2]`.
    pub file: Option<(&'a [u8], usize, usize)>,
    /// The font its text is drawn in (`<text>`): what the `<svg>` element
    /// inherits, or the user agent's default for a file.
    pub font: TextFont<'a>,
}

/// The font an SVG's text inherits: its first face's pack, its size in
/// CSS px, and why it cannot be drawn (`FONT_*`; `FONT_OK` when it can).
#[derive(Clone, Copy)]
pub struct TextFont<'a> {
    pub pack: Option<gp::Pack<'a>>,
    pub size: f64,
    pub why: u8,
}

pub const FONT_OK: u8 = 0;
const FONT_NO_FAMILY: u8 = 1;
const FONT_BOLD: u8 = 2;
const FONT_SLANT: u8 = 3;
const FONT_FEATURES: u8 = 4;
const FONT_NONE: u8 = 5;

/// No font: what a picture pack's symbols draw text in (they never do: a
/// symbol is recorded as paths, which text is not).
pub const NO_FONT: TextFont<'static> = TextFont {
    pack: None,
    size: 16.0,
    why: FONT_NONE,
};

/// Why text cannot be drawn in font `f`, at `at`: the message for its
/// `FONT_*` code.
fn font_fail(at: usize, f: &TextFont) -> Result<(), Fail> {
    if f.why == FONT_OK && f.pack.is_some() {
        return Ok(());
    }
    let msg: &'static [u8] = match f.why {
        FONT_BOLD => msg!(b"SVG text in synthetic bold is not drawn by Prism yet"),
        FONT_SLANT => msg!(b"a browser would slant this face for SVG text (no `@font-face` of the family is italic or oblique), which Prism cannot draw yet"),
        FONT_FEATURES => msg!(b"font feature controls (`font-variant`, `font-feature-settings`, `font-kerning`) or `unicode-range` on SVG text are not drawn by Prism yet"),
        FONT_NO_FAMILY => msg!(b"its text's `font-family` (the `<svg>` element's) begins with no family an `@font-face` supplies (a generic or installed font is the user agent's choice)"),
        _ => msg!(b"text in an SVG with no font"),
    };
    fail(at, msg)
}

/// Characters one `<text>` holds, at most.
const MAX_TEXT: usize = 256;
/// `<tspan>`s one `<text>` holds, at most (itself among them).
const MAX_SPANS: usize = 32;

/// One character of a `<text>` (after white space collapses): its code
/// point, colour (`None`: not painted), and where it is placed.
#[derive(Clone, Copy, Default)]
struct TChar {
    cp: u32,
    colour: Option<[u8; 4]>,
    anchor: u8,
    /// Its advance, then its position, in user units.
    adv: f64,
    x: f64,
    y: f64,
    /// Whether it starts an anchored chunk (an absolute `x` or `y`).
    chunk: bool,
}

/// A `<text>` or `<tspan>`: its characters `start..end`, and its
/// attributes (where `x`, `y`, `dx` and `dy` are read).
#[derive(Clone, Copy, Default)]
struct TSpan {
    start: usize,
    end: usize,
    attrs: (usize, usize),
}

// --- The canvas -------------------------------------------------------------

#[derive(Clone, Copy, Default)]
struct Edge {
    x0: f64,
    y0: f64,
    x1: f64,
    y1: f64,
    dir: i8,
}

#[derive(Clone, Copy, Default)]
struct P {
    x: f64,
    y: f64,
}

#[derive(Clone, Copy, Default)]
struct Sub {
    start: u32,
    len: u32,
    closed: bool,
}

/// What a picture is drawn into: its pixels (premultiplied sRGB RGBA,
/// row-major) and the working memory to draw them.
pub struct Canvas {
    pub w: usize,
    pub h: usize,
    pub px: [u8; MAX_PX * 4],
    layer: [u8; MAX_PX * 4],
    in_layer: bool,
    edges: crate::document::fixed::Arr<Edge, MAX_EDGES>,
    ne: usize,
    pts: crate::document::fixed::Arr<P, MAX_PTS>,
    np: usize,
    subs: crate::document::fixed::Arr<Sub, MAX_SUBPATHS>,
    nsub: usize,
    acc: [i32; MAX_SIDE + 2],
    row: crate::document::fixed::Arr<u32, MAX_EDGES>,
    cross: [(f64, i8); 256],
    pub full: bool,
    /// Recording paths (`vectors`) instead of drawing: the shape's
    /// transform, the commands so far, the shapes, and whether something
    /// was met that a path cannot say.
    vec: bool,
    vec_fail: bool,
    vtf: Tf,
    pub vcmds: crate::document::fixed::Arr<VCmd, MAX_VCMDS>,
    pub nvcmd: usize,
    pub vshapes: crate::document::fixed::Arr<VShape, MAX_VSHAPES>,
    pub nvshapes: usize,
    /// The viewports that clip what is drawn now (`symbol`s), and the
    /// `<use>` instances drawn so far.
    clips: [Clip; MAX_USES + 1],
    nclip: usize,
    instances: usize,
    /// The picture's program (`VideoDraw` records in the viewport's fx,
    /// paths named by their shape's index in `vshapes`), recorded beside
    /// the shapes; `progged` once something only a program draws is met
    /// (a paint server, a group, a clip, a mask, a dash, a stroke under a
    /// skew): the session then draws the program, not the shapes.
    pub prog: crate::document::fixed::Arr<u8, MAX_PROG>,
    pub nprog: usize,
    pub progged: bool,
    /// The `VideoDraw` operations the program draws with (`OP_*`).
    pub ops: u64,
    /// Draw the viewports' clips and the picture's box as clip paths
    /// (the second recording, after a shape passed one).
    clip_views: bool,
    /// Record each shape's `clip-rule` as its rule, not its `fill-rule`:
    /// a `<clipPath>`'s content for a CSS box (`clip_src`).
    pub clip_rules: bool,
    /// Drawing a `<mask>` a CSS box's `mask-image` names (`mask.rs`): one
    /// that is `display: none`, or inside one, masks the box away, as
    /// The reference browser (no frame of it is made).
    pub box_mask: bool,
    /// Its root is an HTML document's inline `<svg>`, whose presentation
    /// attributes that style a box are that box's (`OUTER_BOX`).
    pub box_attrs: bool,
    /// The `box_mask` drawn is an alpha mask (`mask-type`), not luminance.
    pub box_alpha: bool,
    /// Drawing a `box_mask`'s content.
    box_inner: bool,
    /// Drawing a luminance mask's content in `linearRGB` (`lin_grey`).
    lin_lum: bool,
    /// Where a `box_mask`'s region lets its content show, in the
    /// picture's space (x0, y0, x1, y1): what shows must lie on the
    /// picture, which is all of it Prism draws.
    box_clip: [f64; 4],
    /// Drawing an SVG file a CSS `mask-image` draws as its image (not a
    /// `box_mask`): the box's mask layer has no room for a mask in it, or
    /// a clip path drawn as one (`group`).
    pub css_layer: bool,
    /// The recording as paths failed for what a baked picture does not
    /// draw either (`vec_err` is the refusal to report).
    pub vec_final: bool,
    /// An inline `<svg>` whose `overflow` is visible (the reference browser draws what
    /// passes its box): its box's, as the compiler's cascade has it
    /// (`root_overflow`), or its attribute; whether a drawn shape passed it.
    pub root_overflow: bool,
    root_visible: bool,
    past: bool,
    /// Why a recording would draw with clips (`RETRY_*`).
    pub retry: u8,
    /// The viewport's size, fx: a group's bounds.
    view: (f64, f64),
    groups: usize,
    masks: usize,
    live_clips: usize,
    /// SAVE levels open (groups among them).
    depth: usize,
    /// The levels (bit `d`: level `d`) whose transform animates
    /// (`smil_transforms`): what is drawn in them moves from where the
    /// walk places it.
    moving: u8,
    /// What the program holds live as it runs, counted from its records:
    /// each open level's clip count and group kind on entry (`lv`), the
    /// clip paths (a clip rectangle under the session's transform among
    /// them), groups and masks live now (`live`), and the most of each
    /// with the SAVE levels at once (`peak`: levels, groups, masks, clip
    /// paths), for the session to hold the program to its consumer.
    lv: [(u8, u8); MAX_SAVES + 1],
    live: [u8; 3],
    pub peak: [u8; 4],
    /// The vertices a marked shape's markers are drawn at (SVG 2 §13.7.3,
    /// as the reference browser places them): position, direction (radians) and kind
    /// (`MK_START`, `MK_MID`, `MK_END`), gathered while `marking`; and
    /// what placing the next needs: the last segment's kind (`MK_MOVE`,
    /// `MK_CLOSE`, `MK_SEG`, 0 none) and end direction, and the subpath's
    /// first vertex and start direction.
    marks: crate::document::fixed::Arr<(f64, f64, f64, u8), MAX_MARKS>,
    nmarks: usize,
    marking: bool,
    /// The shape's `pathLength` (negative: none), which scales its dashes.
    plen: f64,
    /// The markers being drawn, outermost first (their elements' tags):
    /// one being drawn draws nothing where its own content would draw it
    /// again (the reference browser's `SVGMarkerFrame` in use).
    mk_using: crate::document::fixed::Arr<u32, MAX_MARKER_NEST>,
    in_marker: usize,
    mk_prev: u8,
    mk_angle: f64,
    mk_first: usize,
    mk_start: f64,
    /// Counts the shapes that took markers (a paint server's content
    /// drawn between a shape's marks and its markers may).
    mk_epoch: u32,
    /// What a sub-walk does with the shapes it meets (`M_*`), and the
    /// clip shapes a `<clipPath>` gave: shape, rule, transform.
    mode: u8,
    kids: crate::document::fixed::Arr<(u16, bool, Tf), MAX_KIDS>,
    nkids: usize,
    /// The current shape's bounding box in user space (x0, y0, x1, y1).
    bb: [f64; 4],
    /// The patterns being drawn, outermost first (the tags of the ones
    /// holding their content): one being drawn paints nothing where its
    /// own content would draw it again (the reference browser's
    /// `NS_FRAME_DRAWING_AS_PAINTSERVER`: a clear tile).
    pat_using: crate::document::fixed::Arr<u32, MAX_PATTERN_NEST>,
    in_pattern: usize,
    /// The paints `context-fill` and `context-stroke` take: the fill and
    /// stroke of the shape the marker being drawn marks, and their
    /// opacities; none outside a marker (the reference browser: a `use` is no context
    /// element, and each takes its property's initial value).
    ctx: Option<([Paint; 2], [f64; 2])>,
    /// The document the walk is in (`Src`): where a reference is looked
    /// for.
    doc: u8,
    /// A tile's records, copied once per tile.
    tile: crate::document::fixed::Arr<u8, MAX_TILE>,
    /// A `<text>` being drawn: its characters, its spans, their code
    /// points and its glyphs.
    tch: crate::document::fixed::Arr<TChar, MAX_TEXT>,
    tspans: crate::document::fixed::Arr<TSpan, MAX_SPANS>,
    tcps: crate::document::fixed::Arr<u32, MAX_TEXT>,
    /// Whether the `<text>` began with white space (collapsed away).
    tlead: bool,
    tbuf: shape::Buffer<MAX_TEXT>,
    /// The declarations the document's stylesheets give the elements of
    /// its inline SVGs (`svgcss.rs`), by element then in cascade
    /// order: applied after an element's presentation attributes and
    /// before its `style` attribute.
    pub hits: crate::document::fixed::Arr<Hit, MAX_HITS>,
    pub nhits: usize,
    /// The elements of the document's inline SVGs (and of the SVG file
    /// their `use`s name), as the stylesheets are matched on them.
    pub els: crate::document::fixed::Arr<SvgEl, MAX_SVG_ELS>,
    pub nels: usize,
    /// SMIL (`smil.rs`): the program's animated slots (`smil`
    /// bytes, `smil_n` of them) and when the last stops changing (ms);
    /// whether the profile runs animations (`smil_ok`, set by the
    /// compiler); the animations of the element being drawn (`nsm`, for
    /// its fill and stroke).
    pub smil: crate::document::fixed::Arr<u8, { smil::MAX_TAB }>,
    pub nsmil: usize,
    pub smil_n: u8,
    pub smil_end: u32,
    pub smil_ok: bool,
    sm: crate::document::fixed::Arr<smil::Anim, { smil::MAX_ANIMS }>,
    nsm: usize,
    /// What `smil::check` found in the picture (`smil::CK_*`).
    smil_ck: u8,
    /// How far an animation of the shape being drawn scales it at most
    /// (`smil_geometry`; 0 or 1: not): its path is flattened that much
    /// finer.
    geo_k: f64,
    /// A motion slot's keys, as they are built (`smil::Canvas::motion`).
    mo: smil::Dense,
    /// Why the last recording as paths failed: what a picture that
    /// animates is refused for (it is never baked).
    pub vec_err: Option<Fail>,
    /// A split SVG (`svg_fo.rs`): the source offsets this picture draws
    /// (`.1 == 0`: all); its `foreignObject`s' tags and places (`FoPlace`),
    /// which of them the walk met in its window, and the `<svg>` box's
    /// CSS size.
    pub win: (usize, usize),
    pub fo_want: crate::document::fixed::Arr<(usize, FoPlace), MAX_FO>,
    pub nfo_want: usize,
    pub fo_seen: u16,
    pub fo_css: (f64, f64),
}

/// SVG elements a document's stylesheets are matched on.
pub const MAX_SVG_ELS: usize = 1024;

/// An element of an inline SVG (`svgcss.rs`): its tag, name and
/// attributes (offsets into the document's bytes), its parent and its
/// element siblings either side (`u16::MAX` none), the HTML `<svg>`
/// element its root is (roots only), and facts the selectors read.
#[derive(Clone, Copy, Default)]
pub struct SvgEl {
    pub at: u32,
    pub name: (u32, u32),
    pub attrs: (u32, u32),
    pub parent: u16,
    pub prev: u16,
    pub next: u16,
    pub html: u16,
    pub root: bool,
    /// No children: no element, no text.
    pub empty: bool,
    /// Drawn only where a `use` names it: in a `<symbol>`, in `defs`
    /// outside a paint server, or in the SVG file (`file`).
    pub symbol: bool,
    pub file: bool,
    /// A `use` names it: the root of a use-element shadow tree.
    pub target: bool,
}

/// Stylesheet declarations that reach an HTML document's SVG content.
pub const MAX_HITS: usize = 1024;

/// A stylesheet declaration on an SVG element: the element's tag (`<`)
/// and the property's name and value, each an offset and a length in the
/// document's bytes.
#[derive(Clone, Copy, Default)]
pub struct Hit {
    pub el: u32,
    pub prop: (u32, u32),
    pub val: (u32, u32),
}

/// The declarations `hits` give the element whose tag is at `at`.
fn hits_of(hits: &[Hit], at: usize) -> &[Hit] {
    let a = hits.partition_point(|h| (h.el as usize) < at);
    let b = a + hits[a..].partition_point(|h| h.el as usize == at);
    crate::document::fixed::at(hits, a..b)
}

fn hit_bytes(mem: &[u8], (a, n): (u32, u32)) -> &[u8] {
    mem.get(a as usize..(a + n) as usize).unwrap_or(b"")
}

/// Bytes of one pattern tile's records.
const MAX_TILE: usize = 16 * 1024;

/// A shape passed a viewport that clips (a `symbol`'s, an inner `svg`'s).
pub const RETRY_VIEW: u8 = 1;
/// A shape passed the picture's box.
pub const RETRY_BOX: u8 = 2;

/// Why a picture is refused where it is baked: what only a program draws.
const PATHS_ONLY: &[u8] = msg!(b"this SVG has a gradient, pattern, clip path, mask, dash or nested opacity, which Prism draws only as paths, and this profile or draw consumer bakes it");

/// A walk draws what it meets.
const M_DRAW: u8 = 0;
/// A walk of a `<clipPath>`'s content: each shape is kept (`kids`).
const M_CLIP: u8 = 1;

/// Path commands one picture records.
pub const MAX_VCMDS: usize = 8192;
/// Shapes one picture records.
pub const MAX_VSHAPES: usize = 512;

/// Command verbs, as `VideoDraw` paths number them.
pub const V_MOVE: u8 = 0;
pub const V_LINE: u8 = 1;
pub const V_QUAD: u8 = 2;
pub const V_CUBIC: u8 = 3;
pub const V_CLOSE: u8 = 4;

/// One path command: its verb and points (as many as the verb takes), in
/// the viewport's units.
#[derive(Clone, Copy, Default)]
pub struct VCmd {
    pub verb: u8,
    pub p: [(f64, f64); 3],
}

/// How a recorded shape is painted: a colour, or the element's
/// `currentColor` (`current`, its colour the one compiled in).
#[derive(Clone, Copy, Default)]
pub struct VPaint {
    pub colour: [u8; 4],
    pub current: bool,
}

/// One recorded shape: its commands `cmd0 .. cmd0 + ncmd`, and its fill
/// and stroke.
#[derive(Clone, Copy, Default)]
pub struct VShape {
    pub cmd0: u32,
    pub ncmd: u32,
    pub fill: Option<VPaint>,
    pub evenodd: bool,
    pub stroke: Option<VPaint>,
    /// The stroke's width in the viewport's units, join, cap and miter
    /// limit.
    pub width: f64,
    pub join: u8,
    pub cap: u8,
    pub miter: f64,
}

/// The root's facts: its own size and its viewBox.
#[derive(Clone, Copy, Debug)]
pub struct Root {
    pub width: Option<f64>,
    pub height: Option<f64>,
    pub(super) view: Option<[f64; 4]>,
    /// preserveAspectRatio: x and y alignment (0 min, 1 mid, 2 max; `None`
    /// is `none`), and `slice`.
    align: Option<(u8, u8)>,
    slice: bool,
    /// Its box's top left corner is the canvas's (an SVG document's root,
    /// `svgdoc.rs`): what passes its top or left edge is never seen, so a
    /// path drawn there unclipped draws the same.
    pub origin: bool,
}

impl Root {
    /// The size the SVG has when nothing else gives one: its `width` and
    /// `height`, either from the other and the viewBox's ratio.
    pub fn natural(&self) -> Option<(f64, f64)> {
        let ratio = self.view.map(|v| (v[2], v[3]));
        match (self.width, self.height, ratio) {
            (Some(w), Some(h), _) => Some((w, h)),
            (Some(w), None, Some((vw, vh))) if vw > 0.0 => Some((w, w * vh / vw)),
            (None, Some(h), Some((vw, vh))) if vh > 0.0 => Some((h * vw / vh, h)),
            (None, None, Some((vw, vh))) => Some((vw, vh)),
            _ => None,
        }
    }

    /// Whether its `viewBox` keeps its ratio in a viewport of another
    /// (`preserveAspectRatio` other than `none`).
    pub fn keeps_ratio(&self) -> bool {
        self.view.is_some() && self.align.is_some()
    }

    /// The width over the height it keeps when only one side is given:
    /// its `width` and `height`'s where both are lengths, else its
    /// `viewBox`'s (the reference engine's `SVGOuterSVGFrame::GetIntrinsicRatio`).
    pub fn ratio(&self) -> Option<f64> {
        if let (Some(w), Some(h)) = (self.width, self.height) {
            if w > 0.0 && h > 0.0 {
                return Some(w / h);
            }
        }
        if let Some(v) = self.view {
            if v[2] > 0.0 && v[3] > 0.0 {
                return Some(v[2] / v[3]);
            }
        }
        match (self.width, self.height) {
            (Some(w), Some(h)) if h > 0.0 => Some(w / h),
            _ => None,
        }
    }
}

/// One tag of the SVG source.
pub(super) struct Tag<'a> {
    pub(super) at: usize,
    pub(super) name: &'a [u8],
    pub(super) attrs: &'a [u8],
    pub(super) attrs_at: usize,
    pub(super) closing: bool,
    pub(super) empty: bool,
}

/// The next tag at or after `*i`, skipping text, comments, processing
/// instructions, CDATA and the doctype. `None` at the end.
pub(super) fn next_tag<'a>(s: &'a [u8], i: &mut usize) -> Result<Option<Tag<'a>>, Fail> {
    loop {
        while *i < s.len() && s[*i] != b'<' {
            *i += 1;
        }
        if *i >= s.len() {
            return Ok(None);
        }
        let at = *i;
        let rest = crate::document::fixed::at(s, at..);
        let skip_to = |pat: &[u8]| -> Option<usize> {
            rest.windows(pat.len())
                .position(|w| w == pat)
                .map(|p| at + p + pat.len())
        };
        if rest.starts_with(b"<!--") {
            *i = match skip_to(b"-->") {
                Some(e) => e,
                None => return fail(at, msg!(b"unterminated comment in an SVG")),
            };
            continue;
        }
        if rest.starts_with(b"<![CDATA[") {
            *i = match skip_to(b"]]>") {
                Some(e) => e,
                None => return fail(at, msg!(b"unterminated CDATA in an SVG")),
            };
            continue;
        }
        if rest.starts_with(b"<?") || rest.starts_with(b"<!") {
            *i = match skip_to(b">") {
                Some(e) => e,
                None => return fail(at, msg!(b"unterminated declaration in an SVG")),
            };
            continue;
        }
        let closing = rest.get(1).copied() == Some(b'/');
        let ns = at + 1 + closing as usize;
        let mut j = ns;
        while j < s.len() && !is_ws(s[j]) && s[j] != b'>' && s[j] != b'/' {
            j += 1;
        }
        let name = crate::document::fixed::at(s, ns..j);
        let attrs_at = j;
        // The end of the tag, past quoted values.
        let mut q = 0u8;
        while j < s.len() {
            let c = s[j];
            if q != 0 {
                if c == q {
                    q = 0;
                }
            } else if c == b'"' || c == b'\'' {
                q = c;
            } else if c == b'>' {
                break;
            }
            j += 1;
        }
        if j >= s.len() {
            return fail(at, msg!(b"unterminated tag in an SVG"));
        }
        let empty = j > attrs_at && s[j - 1] == b'/';
        let attrs = crate::document::fixed::at(s, attrs_at..if empty { j - 1 } else { j });
        *i = j + 1;
        // A namespace prefix (`svg:path`) names the same element.
        let name = match name.iter().position(|&c| c == b':') {
            Some(p) => crate::document::fixed::at(name, p + 1..),
            None => name,
        };
        // A `foreignObject`'s content is HTML's (`svg_fo.rs`).
        if !closing && !empty && eq_ci(name, b"foreignObject") {
            *i = fo_close(s, *i);
        }
        return Ok(Some(Tag {
            at,
            name,
            attrs,
            attrs_at,
            closing,
            empty,
        }));
    }
}

/// Each attribute of `attrs`: its name, value and offset of its name.
fn each_attr<'a>(
    attrs: &'a [u8],
    base: usize,
    mut f: impl FnMut(&'a [u8], &'a [u8], usize) -> Result<(), Fail>,
) -> Result<(), Fail> {
    let mut i = 0;
    while let Some((name, val, ns)) = next_attr(attrs, &mut i) {
        f(name, val, base + ns)?;
    }
    Ok(())
}

/// The attribute of `attrs` at or after `*i` (its name, value and the
/// offset of its name), `*i` moved past it; `None` at the end. Not generic,
/// so each `each_attr` is only its loop.
#[inline(never)]
pub(super) fn next_attr<'a>(attrs: &'a [u8], i: &mut usize) -> Option<(&'a [u8], &'a [u8], usize)> {
    loop {
        while *i < attrs.len() && is_ws(attrs[*i]) {
            *i += 1;
        }
        if *i >= attrs.len() {
            return None;
        }
        let ns = *i;
        while *i < attrs.len() && !is_ws(attrs[*i]) && attrs[*i] != b'=' {
            *i += 1;
        }
        let name = crate::document::fixed::at(attrs, ns..*i);
        while *i < attrs.len() && is_ws(attrs[*i]) {
            *i += 1;
        }
        let mut val: &[u8] = b"";
        if *i < attrs.len() && attrs[*i] == b'=' {
            *i += 1;
            while *i < attrs.len() && is_ws(attrs[*i]) {
                *i += 1;
            }
            if *i < attrs.len() && (attrs[*i] == b'"' || attrs[*i] == b'\'') {
                let q = attrs[*i];
                let vs = *i + 1;
                *i = vs;
                while *i < attrs.len() && attrs[*i] != q {
                    *i += 1;
                }
                val = crate::document::fixed::at(attrs, vs..*i);
                *i += 1;
            } else {
                let vs = *i;
                while *i < attrs.len() && !is_ws(attrs[*i]) {
                    *i += 1;
                }
                val = crate::document::fixed::at(attrs, vs..*i);
            }
        }
        if !name.is_empty() {
            return Some((name, val, ns));
        }
    }
}

/// An element that draws only where something references it: a paint
/// server, a clip path, a mask or a marker.
pub(super) fn server(name: &[u8]) -> bool {
    eq_ci(name, b"linearGradient")
        || eq_ci(name, b"radialGradient")
        || eq_ci(name, b"pattern")
        || eq_ci(name, b"clipPath")
        || eq_ci(name, b"mask")
        || eq_ci(name, b"marker")
}

/// The value of attribute `want` (case-insensitive) in `attrs`.
pub(super) fn attr<'a>(attrs: &'a [u8], want: &[u8]) -> Option<&'a [u8]> {
    let mut out = None;
    let _ = each_attr(attrs, 0, |n, v, _| {
        if eq_ci(n, want) {
            out = Some(v);
        }
        Ok(())
    });
    out
}

/// The first element of `src`, which must be `svg`: its facts.
pub fn root(src: &[u8]) -> Result<Root, Fail> {
    let mut i = 0;
    let Some(t) = next_tag(src, &mut i)? else {
        return fail(0, msg!(b"an SVG file with no `<svg>` element"));
    };
    if t.closing || !eq_ci(t.name, b"svg") {
        return fail(t.at, msg!(b"an SVG starts with its `<svg>` element"));
    }
    let dim = |name: &[u8]| -> Result<Option<f64>, Fail> {
        match attr(t.attrs, name) {
            None => Ok(None),
            Some(v) if trim(v).ends_with(b"%") || trim(v) == b"auto" => Ok(None),
            Some(v) => match length(v, 0.0) {
                Some(n) if n >= 0.0 => Ok(Some(n)),
                _ => fail(
                    t.at,
                    msg!(b"an SVG's `width` and `height` are numbers or in an absolute unit"),
                ),
            },
        }
    };
    let width = dim(b"width")?;
    let height = dim(b"height")?;
    let (view, align, slice) = viewport(t.attrs, t.at)?;
    Ok(Root {
        width,
        height,
        view,
        align,
        slice,
        origin: false,
    })
}

/// An element's `viewBox` and `preserveAspectRatio`: the box, the x and y
/// alignment (`None` for `none`) and `slice`.
#[allow(clippy::type_complexity, reason = "the three facts a viewport takes")]
fn viewport(attrs: &[u8], at: usize) -> Result<(Option<[f64; 4]>, Option<(u8, u8)>, bool), Fail> {
    let view = match attr(attrs, b"viewbox") {
        None => None,
        Some(v) => {
            let mut k = 0;
            let mut vb = [0.0; 4];
            for slot in vb.iter_mut() {
                *slot = match number(v, &mut k) {
                    Some(n) => n,
                    None => return fail(at, msg!(b"a `viewBox` is four numbers")),
                };
            }
            if vb[2] < 0.0 || vb[3] < 0.0 {
                return fail(at, msg!(b"a `viewBox` has no negative size"));
            }
            Some(vb)
        }
    };
    let mut align = Some((1, 1));
    let mut slice = false;
    if let Some(p) = attr(attrs, b"preserveaspectratio") {
        let mut words = p.split(|&c| is_ws(c)).filter(|w| !w.is_empty());
        let a = words.next().unwrap_or(b"xMidYMid");
        let axis = |s: &[u8]| -> Option<u8> {
            if eq_ci(s, b"min") {
                Some(0)
            } else if eq_ci(s, b"mid") {
                Some(1)
            } else if eq_ci(s, b"max") {
                Some(2)
            } else {
                None
            }
        };
        align = if eq_ci(a, b"none") {
            None
        } else if a.len() == 8 && (a[0] | 0x20) == b'x' && (a[4] | 0x20) == b'y' {
            match (
                axis(crate::document::fixed::at(a, 1..4)),
                axis(crate::document::fixed::at(a, 5..8)),
            ) {
                (Some(x), Some(y)) => Some((x, y)),
                _ => return fail(at, msg!(b"an unknown `preserveAspectRatio`")),
            }
        } else {
            return fail(at, msg!(b"an unknown `preserveAspectRatio`"));
        };
        match words.next() {
            None => {}
            Some(m) if eq_ci(m, b"meet") => {}
            Some(m) if eq_ci(m, b"slice") => slice = true,
            Some(_) => return fail(at, msg!(b"an unknown `preserveAspectRatio`")),
        }
    }
    Ok((view, align, slice))
}

/// The map from a `viewBox` onto a `vw` x `vh` viewport, as
/// `preserveAspectRatio` aligns it; `None` when the box has no area, which
/// disables rendering.
fn fit(vb: [f64; 4], align: Option<(u8, u8)>, slice: bool, vw: f64, vh: f64) -> Option<Tf> {
    if vb[2] <= 0.0 || vb[3] <= 0.0 {
        return None;
    }
    let (sx, sy) = (vw / vb[2], vh / vb[3]);
    Some(match align {
        None => Tf {
            a: sx,
            d: sy,
            e: -vb[0] * sx,
            f: -vb[1] * sy,
            ..ID
        },
        Some((ax, ay)) => {
            let s = if slice { sx.max(sy) } else { sx.min(sy) };
            let off = |a: u8, room: f64| room * a as f64 / 2.0;
            Tf {
                a: s,
                d: s,
                e: -vb[0] * s + off(ax, vw - vb[2] * s),
                f: -vb[1] * s + off(ay, vh - vb[3] * s),
                ..ID
            }
        }
    })
}

/// The tag of the first element in `mem[a..b]` whose `id` is `id`.
fn find_id(mem: &[u8], a: usize, b: usize, id: &[u8]) -> Result<Option<usize>, Fail> {
    let mut i = a;
    while let Some(t) = next_tag(crate::document::fixed::at(mem, ..b), &mut i)? {
        if t.closing {
            continue;
        }
        let mut hit = false;
        each_attr(t.attrs, 0, |n, v, _| {
            hit |= n == b"id" && v == id;
            Ok(())
        })?;
        if hit {
            return Ok(Some(t.at));
        }
    }
    Ok(None)
}

/// Where the element whose start tag `t` ends at `i` ends: past its end
/// tag (or the tag itself, when empty), reading no further than `lim`.
fn element_end(mem: &[u8], lim: usize, t: &Tag, mut i: usize) -> Result<usize, Fail> {
    if t.empty {
        return Ok(i);
    }
    let mut depth = 1usize;
    while let Some(u) = next_tag(crate::document::fixed::at(mem, ..lim), &mut i)? {
        if u.closing {
            depth -= 1;
            if depth == 0 {
                return Ok(i);
            }
        } else if !u.empty {
            depth += 1;
        }
    }
    fail(t.at, msg!(b"an SVG element with no end tag"))
}

/// A URL fragment, `%`-escapes decoded, into `out`: its length, or `None`
/// past `out`'s room.
fn fragment(f: &[u8], out: &mut [u8; MAX_ID]) -> Option<usize> {
    let mut n = 0;
    let mut k = 0;
    while k < f.len() {
        let mut c = f[k];
        if c == b'%' && k + 2 < f.len() {
            if let (Some(h), Some(l)) = (
                super::hex(*crate::document::fixed::at(f, k + 1)),
                super::hex(f[k + 2]),
            ) {
                c = h << 4 | l;
                k += 2;
            }
        }
        if n >= out.len() {
            return None;
        }
        out[n] = c;
        n += 1;
        k += 1;
    }
    Some(n)
}

/// A `<clipPath>` a CSS box's `clip-path: url(#id)` names (CSS Masking 1
/// §6), looked for in `mem[a..b]`: where its content is, its `transform`
/// and whether its units are the box's (`objectBoundingBox`).
pub(super) struct ClipSrc {
    pub inner: (usize, usize),
    pub tf: Option<(usize, usize)>,
    pub obb: bool,
    /// What Prism does not lower for a CSS box: a `<use>` or `<text>`
    /// inside, or a `clip-path` on the `<clipPath>` itself.
    pub refused: bool,
    /// Its `clip-rule` attribute is `evenodd`.
    pub evenodd: bool,
}

/// Whether the element with `id` (a URL fragment) in `mem[a..b]` is a
/// `name` element.
pub(super) fn named(mem: &[u8], a: usize, b: usize, frag: &[u8], name: &[u8]) -> bool {
    let mut buf = [0u8; MAX_ID];
    let Some(n) = fragment(frag, &mut buf) else {
        return false;
    };
    let Ok(Some(at)) = find_id(mem, a, b, crate::document::fixed::at(&buf, ..n)) else {
        return false;
    };
    tag_at(crate::document::fixed::at(mem, ..b), at).is_ok_and(|t| eq_ci(t.name, name))
}

/// Whether the `<mask>` with `id` `frag` in `mem[a..b]` (`named`) is
/// drawn on a CSS box as the reference browser draws it (`mask.rs`): its content in
/// the box's px (`maskContentUnits` `userSpaceOnUse`); its region holding
/// everything the box paints (`objectBoundingBox`, the reference browser's box being
/// the box's ink overflow, which Prism does not know: from 0 to 1 or
/// past) or set in px (`userSpaceOnUse`); no percentage (of the viewport
/// of the `<svg>` holding it), `currentColor` or animation in it.
pub(super) fn css_mask(mem: &[u8], a: usize, b: usize, frag: &[u8]) -> bool {
    let mut buf = [0u8; MAX_ID];
    let Some(n) = fragment(frag, &mut buf) else {
        return false;
    };
    let mem = crate::document::fixed::at(mem, ..b);
    let mut i = match find_id(mem, a, b, crate::document::fixed::at(&buf, ..n)) {
        Ok(Some(at)) => at,
        _ => return false,
    };
    let Ok(Some(t)) = next_tag(mem, &mut i) else {
        return false;
    };
    let Ok(end) = element_end(mem, b, &t, i) else {
        return false;
    };
    let el = crate::document::fixed::at(mem, t.at..end);
    let has = |w: &[u8]| super::find_ci(el, w);
    let is = |n: &[u8], v: &[u8]| attr(t.attrs, n).is_some_and(|u| eq_ci(trim(u), v));
    // A percentage in its content, or in a region in user space (of the
    // holding `<svg>`'s viewport); one of the box's is a fraction.
    let user = is(b"maskUnits", b"userSpaceOnUse");
    #[allow(
        clippy::manual_contains,
        reason = "slice::contains links memchr in a PIC module: a percentage in a mask"
    )]
    let pct = (*crate::document::fixed::at(el, if user { 0 } else { i - t.at }..))
        .iter()
        .any(|&c| c == b'%');
    // Each word a constant: `windows` of a length it cannot see would
    // link its panic.
    if pct
        || has(b"currentcolor")
        || has(b"<animate")
        || has(b"<set")
        || is(b"maskContentUnits", b"objectBoundingBox")
    {
        return false;
    }
    let num = |n: &[u8], d: f64| attr(t.attrs, n).map_or(Some(d), |v| length(v, 1.0));
    let (x, y) = (num(b"x", -0.1), num(b"y", -0.1));
    let (w, h) = (num(b"width", 1.2), num(b"height", 1.2));
    if user {
        return [&b"x"[..], b"y", b"width", b"height"]
            .iter()
            .all(|n| attr(t.attrs, n).is_some());
    }
    matches!((x, y, w, h), (Some(x), Some(y), Some(w), Some(h))
        if x <= 0.0 && y <= 0.0 && x + w >= 1.0 && y + h >= 1.0)
}

/// The `<clipPath>` with `id` (a URL fragment, `%`-escapes decoded) in
/// `mem[a..b]`: `Ok(None)` when no element has it or it is no
/// `<clipPath>`.
pub(super) fn clip_src(
    mem: &[u8],
    a: usize,
    b: usize,
    frag: &[u8],
) -> Result<Option<ClipSrc>, Fail> {
    let mut buf = [0u8; MAX_ID];
    let Some(n) = fragment(frag, &mut buf) else {
        return Ok(None);
    };
    let Some(at) = find_id(mem, a, b, crate::document::fixed::at(&buf, ..n))? else {
        return Ok(None);
    };
    let mem = crate::document::fixed::at(mem, ..b);
    let mut i = at;
    let Some(t) = next_tag(mem, &mut i)? else {
        return Ok(None);
    };
    if !eq_ci(t.name, b"clipPath") {
        return Ok(None);
    }
    let end = element_end(mem, b, &t, i)?;
    // The content: from the start tag's end to the end tag's start.
    let close = if t.empty {
        i
    } else {
        (*crate::document::fixed::at(mem, i..end))
            .iter()
            .rposition(|&c| c == b'<')
            .map_or(i, |p| i + p)
    };
    let body = crate::document::fixed::at(mem, i..close);
    let has = |w: &[u8]| super::find_ci(body, w);
    let tf = attr(t.attrs, b"transform").map(|v| {
        let s = v.as_ptr() as usize - mem.as_ptr() as usize;
        (s, s + v.len())
    });
    Ok(Some(ClipSrc {
        inner: (i, close),
        tf,
        obb: attr(t.attrs, b"clipPathUnits").is_some_and(|u| eq_ci(trim(u), b"objectBoundingBox")),
        refused: has(b"<use") || has(b"<text") || attr(t.attrs, b"clip-path").is_some(),
        evenodd: attr(t.attrs, b"clip-rule").is_some_and(|r| eq_ci(trim(r), b"evenodd")),
    }))
}

/// The file the first `<use>` in `src` that names one reads (`href` or
/// `xlink:href` of the form `file#id`): its name's place in `src`. The
/// compiler reads that file beside the document, as it reads an `<img
/// src>` (one file per `<svg>`; a second is refused where it is drawn).
pub fn use_file(src: &[u8]) -> Option<(usize, usize)> {
    let mut i = 0;
    while let Ok(Some(t)) = next_tag(src, &mut i) {
        if t.closing || !eq_ci(t.name, b"use") {
            continue;
        }
        let Some(h) = attr(t.attrs, b"href").or_else(|| attr(t.attrs, b"xlink:href")) else {
            continue;
        };
        let h = trim(h);
        let n = h.iter().position(|&c| c == b'#').unwrap_or(h.len());
        if n > 0 {
            let at = h.as_ptr() as usize - src.as_ptr() as usize;
            return Some((at, at + n));
        }
    }
    None
}

/// The fragment of the first `<use>` in `src` that names a file
/// (`file#name`): `name`'s place in `src`, as written (not `%`-decoded).
/// What a picture pack entry is looked up by.
pub fn use_frag(src: &[u8]) -> Option<(usize, usize)> {
    let (_, end) = use_file(src)?;
    let rest = crate::document::fixed::at(src, end..);
    if rest.first().copied() != Some(b'#') {
        return None;
    }
    let n = (*crate::document::fixed::at(rest, 1..))
        .iter()
        .position(|&c| c == b'"' || c == b'\'' || c == b'>' || is_ws(c))
        .unwrap_or(rest.len() - 1);
    (n > 0).then_some((end + 1, end + 1 + n))
}

/// Each `<symbol>` of an SVG file that has an `id`, in document order:
/// where its tag is, its `id`'s place in `src`, and its `viewBox` (a
/// picture pack's entries).
pub fn symbols(
    src: &[u8],
    mut f: impl FnMut(usize, (usize, usize), Option<[f64; 4]>),
) -> Result<(), Fail> {
    let mut i = 0;
    while let Some(t) = next_tag(src, &mut i)? {
        if t.closing || !eq_ci(t.name, b"symbol") {
            continue;
        }
        let Some(id) = attr(t.attrs, b"id").map(trim).filter(|v| !v.is_empty()) else {
            continue;
        };
        let at = id.as_ptr() as usize - src.as_ptr() as usize;
        let (view, _, _) = viewport(t.attrs, t.at)?;
        f(t.at, (at, at + id.len()), view);
    }
    Ok(())
}

/// What a fragment does to an SVG file shown by `<img src="file#frag">`
/// (SVG 2 §17.2, as the reference browser draws it): a `view` element's `viewBox` and
/// `preserveAspectRatio` replace the root's; a fragment naming any other
/// element, or nothing, shows the whole document as it is (it could only
/// change what `:target` matches, and a picture holds no stylesheet).
/// `#svgView(...)` is refused. `src` is the file; places are offsets in it.
pub fn view(src: &[u8], frag: &[u8], r: &mut Root) -> Result<(), Fail> {
    if frag.is_empty() {
        return Ok(());
    }
    if frag.starts_with(b"svgView(") {
        return fail(
            0,
            msg!(b"an `#svgView(...)` fragment on an SVG file is not drawn by Prism yet"),
        );
    }
    let mut buf = [0u8; MAX_ID];
    let Some(n) = fragment(frag, &mut buf) else {
        return Ok(());
    };
    let Some(at) = find_id(src, 0, src.len(), crate::document::fixed::at(&buf, ..n))? else {
        return Ok(());
    };
    let mut i = at;
    let Some(t) = next_tag(src, &mut i)? else {
        return Ok(());
    };
    if !eq_ci(t.name, b"view") {
        return Ok(());
    }
    let (v, align, slice) = viewport(t.attrs, t.at)?;
    if v.is_some() {
        r.view = v;
    }
    if attr(t.attrs, b"preserveaspectratio").is_some() {
        r.align = align;
        r.slice = slice;
    }
    Ok(())
}

const ST0: St = St {
    fill: Paint::Rgba([0, 0, 0, 255]),
    stroke: Paint::None,
    fill_op: 1.0,
    stroke_op: 1.0,
    width: 1.0,
    evenodd: false,
    cap: CAP_BUTT,
    join: JOIN_MITER,
    miter: 4.0,
    color: [0, 0, 0, 255],
    own_color: false,
    visible: true,
    clip_evenodd: false,
    linear: false,
    dash: (0, 0),
    dash_off: (0, 0),
    markers: [(0, 0); 3],
    font_size: 0.0,
    anchor: ANCHOR_START,
    text_bad: None,
    order: 0,
    anim: [(0, 0); 5],
    anim2: [(0, 0); 5],
};

/// Text properties Prism does not draw SVG text with, but at their
/// initial values (`normal`, `auto`, `none`, `0`, `ltr`, ...).
pub(super) fn text_property(n: &[u8]) -> bool {
    // One string, not a table of them (a module holds no pointers).
    let names: &[u8] = b"font,font-family,font-weight,font-style,font-variant,font-stretch,\
        font-feature-settings,font-variation-settings,font-kerning,font-size-adjust,\
        font-variant-ligatures,font-variant-caps,font-variant-numeric,font-variant-position,\
        font-variant-east-asian,font-synthesis,font-optical-sizing,letter-spacing,word-spacing,\
        kerning,text-decoration,text-decoration-line,text-transform,writing-mode,direction,\
        unicode-bidi,dominant-baseline,alignment-baseline,baseline-shift,white-space,\
        white-space-collapse,text-rendering,glyph-orientation-vertical,\
        glyph-orientation-horizontal,text-orientation,inline-size,shape-inside";
    names.split(|&c| c == b',').any(|m| eq_ci(trim(m), n))
}

/// What a stylesheet's declaration does to an SVG element:
/// `Ok(true)` applied as `property` applies it (a `style` attribute's,
/// over the presentation attributes), `Ok(false)` nothing the reference browser draws
/// on SVG content (box properties, cursors), `Err` refused. On the root
/// `<svg>` (`root`), `Ok(true)` for the properties its content inherits
/// and that its HTML box does not have; `Ok(false)` for the rest, which
/// are the HTML element's.
pub(super) fn sheet_property(name: &[u8], v: &[u8], root: bool) -> Result<bool, &'static [u8]> {
    let v = trim(v);
    let n = name;
    let pre = |p: &[u8]| n.len() >= p.len() && eq_ci(&n[..p.len()], p);
    // One string, not a table of them (a module holds no pointers).
    let list = |names: &[u8]| names.split(|&c| c == b',').any(|m| eq_ci(m, n));
    let inherited = list(
        b"fill,stroke,fill-opacity,stroke-opacity,stroke-width,fill-rule,stroke-linecap,\
          stroke-linejoin,stroke-miterlimit,stroke-dasharray,stroke-dashoffset,clip-rule,\
          marker,marker-start,marker-mid,marker-end,paint-order,text-anchor",
    );
    if root {
        return Ok(inherited);
    }
    let applied = inherited
        || text_property(n)
        || list(
            b"color,opacity,display,visibility,overflow,clip-path,mask,mask-type,filter,\
              mix-blend-mode,isolation,vector-effect,font-size,stop-color,stop-opacity",
        );
    if applied {
        let keyword = |k: &[u8]| eq_ci(v, k);
        // A text property inherits, and Prism draws SVG text only where
        // the SVG sets none (`St::text_bad`): `inherit` changes nothing.
        if text_property(n) && (keyword(b"inherit") || keyword(b"unset")) {
            return Ok(false);
        }
        if keyword(b"inherit")
            || keyword(b"initial")
            || keyword(b"unset")
            || keyword(b"revert")
            || keyword(b"revert-layer")
            || super::find_ci(v, b"var(")
        {
            return Err(msg!(b"a CSS-wide keyword or `var()` given to SVG content by a stylesheet is not applied by Prism yet"));
        }
        return Ok(true);
    }
    if eq_ci(n, b"outline") || eq_ci(n, b"outline-style") || eq_ci(n, b"outline-width") {
        if eq_ci(v, b"none") || v == b"0" {
            return Ok(false);
        }
        return Err(msg!(
            b"an `outline` on SVG content is not drawn by Prism yet"
        ));
    }
    let ignored = pre(b"margin")
        || pre(b"padding")
        || pre(b"border")
        || pre(b"min-")
        || pre(b"max-")
        || pre(b"background")
        || pre(b"transition")
        || pre(b"list-style")
        || pre(b"counter-")
        || pre(b"inset")
        || pre(b"-webkit-")
        || pre(b"-moz-")
        || pre(b"flex")
        || pre(b"grid")
        || pre(b"align-")
        || pre(b"justify-")
        || pre(b"place-")
        || pre(b"column")
        || pre(b"scroll-")
        || pre(b"overscroll-")
        || pre(b"page-break-")
        || pre(b"break-")
        || pre(b"outline-")
        || list(
            b"box-sizing,cursor,user-select,pointer-events,touch-action,line-height,\
              text-align,vertical-align,float,clear,position,top,left,right,bottom,z-index,\
              box-shadow,content,quotes,text-size-adjust,will-change,overflow-wrap,\
              word-break,hyphens,tab-size,caret-color,accent-color,resize,appearance,\
              image-rendering,color-scheme,orphans,widows,order,gap,row-gap,aspect-ratio,\
              contain,text-overflow,clip,table-layout,border-collapse,border-spacing,\
              caption-side,empty-cells,object-fit,object-position,text-indent",
        );
    if ignored {
        return Ok(false);
    }
    if list(b"x,y,cx,cy,r,rx,ry,d,width,height") {
        return Err(msg!(b"a geometry property (`x`, `y`, `cx`, `cy`, `r`, `rx`, `ry`, `d`, `width`, `height`) given to SVG content by a stylesheet is not applied by Prism yet"));
    }
    if pre(b"transform") || eq_ci(n, b"translate") || eq_ci(n, b"rotate") || eq_ci(n, b"scale") {
        return Err(msg!(b"a CSS transform given to SVG content by a stylesheet is not applied by Prism yet (a `transform` attribute is)"));
    }
    if pre(b"animation") {
        if eq_ci(v, b"none") {
            return Ok(false);
        }
        return Err(msg!(
            b"CSS animations and transitions in an SVG are not run by Prism yet"
        ));
    }
    Err(msg!(
        b"this property, given to SVG content by a stylesheet, is not applied by Prism yet"
    ))
}

/// Per-element properties that are not inherited.
struct Own {
    opacity: f64,
    tf: Tf,
    display_none: bool,
    /// `overflow` is `visible` or `auto`: a viewport it sets (a
    /// `symbol`'s) does not clip.
    overflow_visible: bool,
    /// `transform-origin` (CSS Transforms 1 §6), across then down: user
    /// units, or a fraction of the reference box, the nearest viewport
    /// (`transform-box: view-box`, SVG's initial value).
    origin: Option<[(f64, bool); 2]>,
    /// `clip-path` and `mask` as `url(...)` (empty: none).
    clip: Raw,
    mask: Raw,
}

/// Apply one property to `st` / `own`. Unknown properties do nothing, as
/// in SVG; known ones Prism cannot draw are refused.
fn property(name: &[u8], v: &[u8], at: usize, st: &mut St, own: &mut Own) -> Result<(), Fail> {
    let v = trim(v);
    let num = |v: &[u8]| -> Result<f64, Fail> {
        let mut i = 0;
        match number(v, &mut i) {
            Some(n)
                if trim(crate::document::fixed::at(v, i..)).is_empty()
                    || trim(crate::document::fixed::at(v, i..)) == b"px" =>
            {
                Ok(n)
            }
            Some(n) if trim(crate::document::fixed::at(v, i..)) == b"%" => Ok(n / 100.0),
            _ => fail(at, msg!(b"an SVG property needs a number here")),
        }
    };
    let paint = |v: &[u8]| -> Result<Option<Paint>, Fail> {
        if eq_ci(v, b"none") {
            Ok(Some(Paint::None))
        } else if eq_ci(v, b"currentcolor") {
            Ok(Some(Paint::Current))
        } else if eq_ci(v, b"context-fill") || eq_ci(v, b"context-stroke") {
            Ok(Some(Paint::Context(eq_ci(v, b"context-fill"))))
        } else if eq_ci(v, b"inherit") {
            Ok(None)
        } else if v.len() > 4 && eq_ci(crate::document::fixed::at(v, ..4), b"url(") {
            Ok(Some(Paint::Url(raw(v))))
        } else {
            match colour(v) {
                Some(c) => Ok(Some(Paint::Rgba(c))),
                None => fail(at, msg!(b"an SVG colour Prism does not read")),
            }
        }
    };
    let lname: &[u8] = name;
    // Set here, it is not inherited, nor its animations (`St::anim`).
    if eq_ci(lname, b"fill") {
        if let Some(p) = paint(v)? {
            st.fill = p;
            st.anim[0] = (0, 0);
        }
    } else if eq_ci(lname, b"stroke") {
        if let Some(p) = paint(v)? {
            st.stroke = p;
            st.anim[1] = (0, 0);
        }
    } else if eq_ci(lname, b"color") {
        if !eq_ci(v, b"inherit") && !eq_ci(v, b"currentcolor") {
            match colour(v) {
                Some(c) => {
                    st.color = c;
                    st.own_color = true;
                }
                None => return fail(at, msg!(b"an SVG colour Prism does not read")),
            }
        }
    } else if eq_ci(lname, b"fill-opacity") {
        st.fill_op = num(v)?.clamp(0.0, 1.0);
        st.anim[2] = (0, 0);
    } else if eq_ci(lname, b"stroke-opacity") {
        st.stroke_op = num(v)?.clamp(0.0, 1.0);
        st.anim[3] = (0, 0);
    } else if eq_ci(lname, b"opacity") {
        own.opacity = num(v)?.clamp(0.0, 1.0);
    } else if eq_ci(lname, b"stroke-width") {
        st.width = num(v)?.max(0.0);
        if trim(v).ends_with(b"%") {
            return fail(at, msg!(b"a `stroke-width` is a number or px"));
        }
    } else if eq_ci(lname, b"fill-rule") {
        st.evenodd = if eq_ci(v, b"evenodd") {
            true
        } else if eq_ci(v, b"nonzero") {
            false
        } else {
            return fail(at, msg!(b"`fill-rule` is `nonzero` or `evenodd`"));
        };
    } else if eq_ci(lname, b"stroke-linecap") {
        st.cap = if eq_ci(v, b"butt") {
            CAP_BUTT
        } else if eq_ci(v, b"round") {
            CAP_ROUND
        } else if eq_ci(v, b"square") {
            CAP_SQUARE
        } else {
            return fail(at, msg!(b"`stroke-linecap` is `butt`, `round` or `square`"));
        };
    } else if eq_ci(lname, b"stroke-linejoin") {
        st.join = if eq_ci(v, b"miter") {
            JOIN_MITER
        } else if eq_ci(v, b"round") {
            JOIN_ROUND
        } else if eq_ci(v, b"bevel") {
            JOIN_BEVEL
        } else {
            return fail(
                at,
                msg!(b"`stroke-linejoin` is `miter`, `round` or `bevel`"),
            );
        };
    } else if eq_ci(lname, b"stroke-miterlimit") {
        st.miter = num(v)?.max(1.0);
    } else if eq_ci(lname, b"display") {
        own.display_none = eq_ci(v, b"none");
    } else if eq_ci(lname, b"overflow") {
        own.overflow_visible = if eq_ci(v, b"visible") || eq_ci(v, b"auto") {
            true
        } else if eq_ci(v, b"hidden") || eq_ci(v, b"scroll") || eq_ci(v, b"clip") {
            false
        } else {
            return fail(at, msg!(b"an `overflow` Prism does not read"));
        };
    } else if eq_ci(lname, b"visibility") && !eq_ci(v, b"inherit") {
        st.visible = !(eq_ci(v, b"hidden") || eq_ci(v, b"collapse"));
        st.anim[4] = (0, 0);
    } else if eq_ci(lname, b"transform") {
        own.tf = transform(v, at)?;
    } else if eq_ci(lname, b"transform-origin") {
        match transform_origin(v) {
            Some(o) => own.origin = Some(o),
            None => {
                return fail(
                    at,
                    msg!(b"a `transform-origin` Prism does not read (keywords, lengths and percentages, two at most)"),
                )
            }
        }
    } else if eq_ci(lname, b"stroke-dasharray") {
        if !eq_ci(v, b"inherit") {
            st.dash = if eq_ci(v, b"none") { (0, 0) } else { raw(v) };
        }
    } else if eq_ci(lname, b"stroke-dashoffset") {
        if !eq_ci(v, b"inherit") {
            st.dash_off = raw(v);
        }
    } else if eq_ci(lname, b"clip-rule") {
        st.clip_evenodd = eq_ci(v, b"evenodd");
    } else if eq_ci(lname, b"clip-path") || eq_ci(lname, b"mask") {
        let r = if eq_ci(v, b"none") {
            (0, 0)
        } else if v.len() > 4 && eq_ci(crate::document::fixed::at(v, ..4), b"url(") {
            raw(v)
        } else {
            return fail(
                at,
                msg!(b"a `clip-path` or `mask` other than `url(#id)` is not drawn by Prism yet"),
            );
        };
        if eq_ci(lname, b"mask") {
            own.mask = r;
        } else {
            own.clip = r;
        }
    } else if eq_ci(lname, b"marker")
        || eq_ci(lname, b"marker-start")
        || eq_ci(lname, b"marker-mid")
        || eq_ci(lname, b"marker-end")
    {
        let r = if eq_ci(v, b"none") {
            (0, 0)
        } else if url_ref(v).is_some_and(|(_, rest)| rest.is_empty()) {
            raw(v)
        } else if eq_ci(v, b"inherit") {
            return Ok(());
        } else {
            return fail(at, msg!(b"a marker other than `url(#id)` or `none`"));
        };
        // `marker` (a shorthand: only in CSS) sets all three.
        // One string, not a table of them (a module holds no pointers).
        let names: &[u8] = b"marker-start,marker-mid,marker-end";
        for (k, n) in names.split(|&c| c == b',').enumerate() {
            if lname.len() == 6 || eq_ci(lname, n) {
                (*crate::document::fixed::at_mut(&mut st.markers[..], k)) = r;
            }
        }
    } else if eq_ci(lname, b"filter") {
        if !eq_ci(v, b"none") {
            return fail(at, msg!(b"filters in an SVG are not drawn by Prism yet"));
        }
    } else if eq_ci(lname, b"paint-order") {
        // The layers named, then the rest in the usual order (fill,
        // stroke, markers); each named once, `normal` alone.
        let mut seq = [0u8; 3];
        let (mut n, mut named) = (0, 0u8);
        let names: &[u8] = b"fill,stroke,markers";
        if !eq_ci(v, b"normal") && !eq_ci(v, b"inherit") {
            for w in v.split(|&c| is_ws(c)).filter(|w| !w.is_empty()) {
                let Some(k) = names.split(|&c| c == b',').position(|m| eq_ci(m, w)) else {
                    return fail(at, msg!(b"a `paint-order` Prism does not read"));
                };
                if named & 1 << k != 0 {
                    return fail(at, msg!(b"a `paint-order` Prism does not read"));
                }
                named |= 1 << k;
                (*crate::document::fixed::at_mut(&mut seq[..], n)) = k as u8;
                n += 1;
            }
        }
        if !eq_ci(v, b"inherit") {
            for k in 0..3u8 {
                if named & 1 << k == 0 {
                    (*crate::document::fixed::at_mut(&mut seq[..], n)) = k;
                    n += 1;
                }
            }
            let pos = |k: u8| seq.iter().position(|&x| x == k).unwrap_or(0);
            st.order = 0;
            if pos(1) < pos(0) {
                st.order |= PO_STROKE_FIRST;
            }
            if pos(2) != 2 {
                st.order |= PO_MARKERS_EARLY;
            }
        }
    } else if eq_ci(lname, b"vector-effect") {
        if !eq_ci(v, b"none") {
            return fail(at, msg!(b"`vector-effect` is not drawn by Prism yet"));
        }
    } else if eq_ci(lname, b"mix-blend-mode") || eq_ci(lname, b"isolation") {
        if !eq_ci(v, b"normal") && !eq_ci(v, b"auto") {
            return fail(at, msg!(b"blending in an SVG is not drawn by Prism yet"));
        }
    } else if eq_ci(lname, b"font-size") {
        if !eq_ci(v, b"inherit") {
            match length(v, -1.0) {
                Some(n) if n > 0.0 && !v.ends_with(b"%") => st.font_size = n,
                _ => {
                    st.text_bad = Some(Fail {
                        at,
                        msg: msg!(b"an SVG `font-size` other than a number or an absolute length is not drawn by Prism yet"),
                    })
                }
            }
        }
    } else if eq_ci(lname, b"color-interpolation") {
        if !eq_ci(v, b"inherit") {
            st.linear = eq_ci(v, b"linearrgb");
        }
    } else if eq_ci(lname, b"text-anchor") {
        if eq_ci(v, b"start") {
            st.anchor = ANCHOR_START;
        } else if eq_ci(v, b"middle") {
            st.anchor = ANCHOR_MIDDLE;
        } else if eq_ci(v, b"end") {
            st.anchor = ANCHOR_END;
        } else if !eq_ci(v, b"inherit") {
            return fail(at, msg!(b"`text-anchor` is `start`, `middle` or `end`"));
        }
    } else if eq_ci(lname, b"xml:space") {
        if !eq_ci(v, b"default") {
            st.text_bad = Some(Fail {
                at,
                msg: msg!(b"`xml:space=\"preserve\"` in SVG text is not drawn by Prism yet"),
            });
        }
    } else if text_property(lname) {
        let initial = eq_ci(v, b"normal")
            || eq_ci(v, b"auto")
            || eq_ci(v, b"none")
            || v == b"0"
            || eq_ci(v, b"ltr")
            || eq_ci(v, b"inherit")
            || eq_ci(v, b"initial");
        let ok = initial
            || (eq_ci(lname, b"font-weight") && eq_ci(v, b"400"))
            || (eq_ci(lname, b"writing-mode")
                && (eq_ci(v, b"horizontal-tb") || eq_ci(v, b"lr") || eq_ci(v, b"lr-tb")))
            || (eq_ci(lname, b"white-space") && eq_ci(v, b"nowrap"));
        if !ok {
            st.text_bad = Some(Fail {
                at,
                msg: msg!(b"this text property is not drawn in SVG text by Prism yet (SVG text is drawn in the `<svg>` element's font: its family, weight and style)"),
            });
        }
    } else if (lname.len() >= 9 && eq_ci(crate::document::fixed::at(lname, ..9), b"animation"))
        || (lname.len() >= 10 && eq_ci(crate::document::fixed::at(lname, ..10), b"transition"))
    {
        // CSS animations run on HTML boxes (`anim.rs`), not SVG content.
        if !eq_ci(v, b"none") {
            return fail(
                at,
                msg!(b"CSS animations and transitions in an SVG are not run by Prism yet"),
            );
        }
    }
    Ok(())
}

/// What an inline `<svg>` whose `overflow` is visible draws past its box.
const PAST_BOX: &[u8] =
    msg!(b"an `<svg>` whose `overflow` is visible, drawing past its box: not drawn by Prism yet");

/// `style`'s `outer`: an inline `<svg>`, an HTML element whose `style` is
/// its box's (`compile.rs` `style_attributes`): only what its content
/// inherits is read from it here, as from a stylesheet's rule
/// (`sheet_property`).
pub const OUTER_STYLE: u8 = 1;
/// And its presentation attributes that style its box (`box_attribute`)
/// are its box's (`compile.rs` `svg_box_attributes`; not an SVG
/// document's root, which its page writes as attributes).
pub const OUTER_BOX: u8 = 2;
/// The root of an SVG document drawn as a picture (`<img>`, a file):
/// The reference browser paints its background over the picture's viewport
/// (`doc_background`, `Canvas::doc_bg`).
pub const OUTER_DOC: u8 = 4;

/// A background on a picture document's root (`OUTER_DOC`): the root's is
/// the canvas's, which the reference browser paints over the whole picture under its
/// content. A colour (`background-color`, `background` of a colour alone)
/// into `bg`; any other refused unless it draws nothing.
fn doc_background(outer: u8, n: &[u8], v: &[u8], at: usize, bg: &mut [u8; 4]) -> Result<(), Fail> {
    let v = trim(v);
    if outer & OUTER_DOC == 0
        || n.len() < 10
        || !eq_ci(crate::document::fixed::at(n, ..10), b"background")
    {
        return Ok(());
    }
    let (rest, clear) = (
        crate::document::fixed::at(n, 10..),
        eq_ci(v, b"none") || eq_ci(v, b"initial"),
    );
    if rest.is_empty() || eq_ci(rest, b"-color") {
        if let Some(c) = colour(v).or(if clear { Some([0; 4]) } else { None }) {
            *bg = c;
            return Ok(());
        }
    } else if clear || eq_ci(v, b"transparent") {
        return Ok(());
    }
    fail(
        at,
        msg!(b"a background on an SVG document's root other than a colour: not drawn by Prism yet"),
    )
}

/// An inline `<svg>`'s presentation attribute that styles its HTML box in
/// The reference browser (`visibility` too, which its content inherits).
pub(super) fn box_attribute(n: &[u8]) -> bool {
    [
        &b"opacity"[..],
        b"transform",
        b"display",
        b"clip-path",
        b"mask",
        b"filter",
    ]
    .iter()
    .any(|&b| eq_ci(n, b))
}

/// The element's attributes, then the declarations the document's
/// stylesheets give it (`hits`, in cascade order), then its `style`
/// declarations, onto `st`. A `class` and an `id` draw nothing. `outer`:
/// `OUTER_STYLE`, `OUTER_BOX`, `OUTER_DOC` (its background colour back).
fn style(
    hits: &[Hit],
    mem: &[u8],
    t: &Tag,
    st: &mut St,
    own: &mut Own,
    outer: u8,
) -> Result<[u8; 4], Fail> {
    let (attrs, base) = (t.attrs, t.attrs_at);
    let mut style_at = None;
    let mut bg = [0; 4];
    each_attr(attrs, base, |n, v, at| {
        // `marker` is a property, not a presentation attribute (the reference browser);
        // what styles an inline `<svg>`'s box is its box's (`OUTER_BOX`).
        if eq_ci(n, b"class")
            || eq_ci(n, b"id")
            || eq_ci(n, b"marker")
            || (outer & OUTER_BOX != 0 && box_attribute(n))
        {
            Ok(())
        } else if eq_ci(n, b"style") {
            style_at = Some((v, at));
            Ok(())
        } else {
            property(n, v, at, st, own)
        }
    })?;
    for h in hits_of(hits, t.at) {
        doc_background(
            outer,
            hit_bytes(mem, h.prop),
            hit_bytes(mem, h.val),
            h.val.0 as usize,
            &mut bg,
        )?;
        property(
            hit_bytes(mem, h.prop),
            hit_bytes(mem, h.val),
            h.val.0 as usize,
            st,
            own,
        )?;
    }
    if let Some((s, at)) = style_at {
        for decl in s.split(|&c| c == b';') {
            let Some(colon) = decl.iter().position(|&c| c == b':') else {
                continue;
            };
            let (n, v) = (
                trim(crate::document::fixed::at(decl, ..colon)),
                trim(crate::document::fixed::at(decl, colon + 1..)),
            );
            let v = v.strip_suffix(b"!important").map(trim).unwrap_or(v);
            doc_background(outer, n, v, at, &mut bg)?;
            if outer & OUTER_STYLE != 0 && !matches!(sheet_property(n, v, true), Ok(true)) {
                continue;
            }
            property(n, v, at, st, own)?;
        }
    }
    Ok(bg)
}

/// A `transform-origin`: one or two of `left`, `center`, `right`, `top`,
/// `bottom`, a length or a percentage (CSS Transforms 1 §6; a third, a
/// depth, only 0), as (value, a fraction of the box) across then down.
fn transform_origin(v: &[u8]) -> Option<[(f64, bool); 2]> {
    const CENTER: (f64, bool) = (0.5, true);
    // Each value: its position, and its axis where a keyword fixes one
    // (0 across, 1 down, 2 either).
    let mut vals = [(CENTER, 2u8); 3];
    let mut n = 0;
    for w in v.split(|&c| is_ws(c)).filter(|w| !w.is_empty()) {
        if n == 3 {
            return None;
        }
        vals[n] = if eq_ci(w, b"left") {
            ((0.0, true), 0)
        } else if eq_ci(w, b"right") {
            ((1.0, true), 0)
        } else if eq_ci(w, b"top") {
            ((0.0, true), 1)
        } else if eq_ci(w, b"bottom") {
            ((1.0, true), 1)
        } else if eq_ci(w, b"center") {
            (CENTER, 2)
        } else if w.ends_with(b"%") {
            let mut i = 0;
            let x = number(w, &mut i)?;
            if i != w.len() - 1 {
                return None;
            }
            ((x / 100.0, true), 2)
        } else {
            ((length(w, 0.0)?, false), 2)
        };
        n += 1;
    }
    if n == 0 || (n == 3 && (vals[2].1 != 2 || vals[2].0 != (0.0, false))) {
        return None;
    }
    if n == 1 {
        return Some(if vals[0].1 == 1 {
            [CENTER, vals[0].0]
        } else {
            [vals[0].0, CENTER]
        });
    }
    let (a, b) = (vals[0], vals[1]);
    if a.1 == b.1 && a.1 != 2 {
        return None;
    }
    // Keywords may come down first (`top left`); a length or percentage
    // first is across.
    Some(if a.1 == 1 || b.1 == 0 {
        [b.0, a.0]
    } else {
        [a.0, b.0]
    })
}

/// A `transform` list.
fn transform(v: &[u8], at: usize) -> Result<Tf, Fail> {
    let mut t = ID;
    let mut i = 0;
    let bad = || fail(at, msg!(b"a `transform` Prism does not read"));
    loop {
        while i < v.len() && (is_ws(v[i]) || v[i] == b',') {
            i += 1;
        }
        if i >= v.len() {
            return Ok(t);
        }
        let ns = i;
        while i < v.len() && v[i].is_ascii_alphabetic() {
            i += 1;
        }
        let name = crate::document::fixed::at(v, ns..i);
        while i < v.len() && is_ws(v[i]) {
            i += 1;
        }
        if i >= v.len() || v[i] != b'(' {
            return bad();
        }
        i += 1;
        let mut a = [0.0; 6];
        let mut n = 0;
        while n < 6 {
            match number(v, &mut i) {
                Some(x) => {
                    a[n] = x;
                    n += 1;
                }
                None => break,
            }
        }
        while i < v.len() && is_ws(v[i]) {
            i += 1;
        }
        if i >= v.len() || v[i] != b')' {
            return bad();
        }
        i += 1;
        let m = if eq_ci(name, b"matrix") && n == 6 {
            Tf {
                a: a[0],
                b: a[1],
                c: a[2],
                d: a[3],
                e: a[4],
                f: a[5],
            }
        } else if eq_ci(name, b"translate") && (n == 1 || n == 2) {
            Tf {
                e: a[0],
                f: if n == 2 { a[1] } else { 0.0 },
                ..ID
            }
        } else if eq_ci(name, b"scale") && (n == 1 || n == 2) {
            Tf {
                a: a[0],
                d: if n == 2 { a[1] } else { a[0] },
                ..ID
            }
        } else if eq_ci(name, b"rotate") && (n == 1 || n == 3) {
            let (s, c) = sincos(a[0] * PI / 180.0);
            let r = Tf {
                a: c,
                b: s,
                c: -s,
                d: c,
                e: 0.0,
                f: 0.0,
            };
            if n == 3 {
                Tf {
                    e: a[1],
                    f: a[2],
                    ..ID
                }
                .then(r)
                .then(Tf {
                    e: -a[1],
                    f: -a[2],
                    ..ID
                })
            } else {
                r
            }
        } else if eq_ci(name, b"skewx") && n == 1 {
            let (s, c) = sincos(a[0] * PI / 180.0);
            Tf { c: s / c, ..ID }
        } else if eq_ci(name, b"skewy") && n == 1 {
            let (s, c) = sincos(a[0] * PI / 180.0);
            Tf { b: s / c, ..ID }
        } else {
            return bad();
        };
        t = t.then(m);
    }
}

impl Canvas {
    /// Draw `s` (an SVG whose first element is `svg`) into a `w` x `h`
    /// pixel picture, at `scale` device pixels per CSS pixel, with
    /// `currentColor` the element's `color`. The picture's CSS size is
    /// `w / scale` x `h / scale`.
    pub fn draw(
        &mut self,
        s: &Src,
        r: &Root,
        w: usize,
        h: usize,
        color: [u8; 4],
    ) -> Result<(), Fail> {
        if !fits(w, h) {
            // What in it a path cannot draw either, if anything, says more
            // than its size does.
            if let Err(f) = self.vectors(s, r, w as f64, h as f64, color, false) {
                if !self.vec_fail {
                    return Err(f);
                }
            }
            return fail(
                s.at,
                msg!(b"an SVG drawn larger than Prism holds (512 device pixels a side)"),
            );
        }
        self.w = w;
        self.h = h;
        (*crate::document::fixed::at_mut(&mut self.px[..], ..w * h * 4)).fill(0);
        self.in_layer = false;
        self.full = false;
        self.vec = false;
        self.vec_fail = false;
        self.walk(s, r, w as f64, h as f64, color)
    }

    /// Record `s`'s shapes as paths instead of drawing them: each shape's
    /// outline as commands (curves kept, arcs as cubics) in a `w` x `h`
    /// viewport (fx of the picture's CSS size), with its fill and stroke
    /// (`vshapes`, `vcmds`). Fails on what a path cannot say: an opacity
    /// layer, a stroke under a transform that is not a similarity, a shape
    /// passing the picture's box (a path drawn is not clipped there).
    pub fn vectors(
        &mut self,
        s: &Src,
        r: &Root,
        w: f64,
        h: f64,
        color: [u8; 4],
        clip_views: bool,
    ) -> Result<(), Fail> {
        self.in_layer = false;
        self.full = false;
        self.vec = true;
        self.vec_fail = false;
        self.nvcmd = 0;
        self.nvshapes = 0;
        self.clip_views = clip_views;
        let out = self.walk(s, r, w, h, color);
        self.vec = false;
        self.vec_err = out.err();
        out
    }

    /// Walk `s` in a `vw` x `vh` viewport, drawing or recording each
    /// shape. A `<use>` is drawn by reading its element where it is (in
    /// this SVG, another of the document, or the file), then reading on
    /// after the `use`.
    fn walk(&mut self, s: &Src, r: &Root, vw: f64, vh: f64, color: [u8; 4]) -> Result<(), Fail> {
        // The viewport, in device pixels, and the viewBox mapped onto it.
        let root_tf = match r.view {
            Some(vb) => match fit(vb, r.align, r.slice, vw, vh) {
                Some(m) => m,
                None => return Ok(()),
            },
            None => {
                // No viewBox: user units are CSS pixels.
                let (nw, nh) = r.natural().unwrap_or((vw, vh));
                Tf {
                    a: vw / nw.max(1e-9),
                    d: vh / nh.max(1e-9),
                    ..ID
                }
            }
        };
        // Percentages of the viewport, in user units.
        let pct = match r.view {
            Some(vb) => (vb[2], vb[3]),
            None => r.natural().unwrap_or((vw, vh)),
        };
        let top = Frame {
            st: ST0,
            ctm: root_tf,
            layer: None,
            hidden: false,
            inert: false,
            pct,
            using: None,
            clips: false,
            switch: SW_NONE,
            alpha: false,
            ends: 0,
            end_bits: 0,
        };
        self.nprog = 0;
        self.progged = false;
        self.ops = 0;
        self.retry = 0;
        self.nsmil = 0;
        self.smil_n = 0;
        self.smil_end = 0;
        self.nsm = 0;
        self.smil_ck = smil::check(s)?;
        if self.smil_ck != 0 && !(self.vec && self.smil_ok) {
            if let Some(f) = self.vec_err.filter(|_| self.smil_ok) {
                return Err(f);
            }
            return fail(
                s.at,
                msg!(b"SVG animation (SMIL) is run by Prism only on a picture drawn as paths in a profile that animates, which this profile or draw consumer is not"),
            );
        }
        self.view = (vw, vh);
        (self.root_visible, self.past) = (false, false);
        self.groups = 0;
        self.masks = 0;
        self.live_clips = 0;
        self.depth = 0;
        self.live = [0; 3];
        self.peak = [0; 4];
        self.mode = M_DRAW;
        self.in_pattern = 0;
        self.ctx = None;
        self.in_marker = 0;
        self.nclip = 0;
        self.instances = 0;
        // What an animated transform moves may pass the box anywhere: the
        // box clips it (the reference browser), as a program's clip.
        let src = crate::document::fixed::at(s.mem, s.at..s.end);
        let has = |w: &[u8]| super::find_ci(src, w);
        let geo = self.smil_ck & smil::CK_GEO != 0;
        if self.vec && self.smil_ok && (has(b"<animatetransform") || has(b"<animatemotion") || geo)
        {
            self.clip_views = true;
        }
        if self.vec {
            // The picture's box, which a baked picture's canvas clips to.
            self.clips[0] = Clip {
                inv: ID,
                w: vw,
                h: vh,
                soft: !self.clip_views,
                origin: r.origin,
            };
            self.nclip = 1;
            // The program's colour, which the session replaces with the
            // element's (`currentColor`), then the box as a clip.
            self.put(vd::KIND_CURRENT_COLOR, 0, &color);
            if self.clip_views {
                self.progged = true;
                let mut b = [0u8; 16];
                for (k, v) in [0.0, 0.0, vw, vh].into_iter().enumerate() {
                    put_i32(&mut b, 4 * k, (v + 0.5) as i32);
                }
                self.put(vd::KIND_CLIP_RECT, 0, &b);
            }
        }
        self.run(s, s.at, s.end, 0, top, color, true)?;
        if self.past {
            return fail(s.at, PAST_BOX);
        }
        if self.vec_fail {
            return fail(s.at, msg!(b"an SVG a path cannot draw (an opacity layer, a stroke under a skew or a non-uniform scale, or a shape past its box)"));
        }
        if self.full {
            return fail(s.at, msg!(b"an SVG with more detail than Prism holds"));
        }
        if self.retry != 0 {
            return fail(
                s.at,
                msg!(b"a shape passing the viewport of the `<symbol>` or `<svg>` that holds it, which clips it there: Prism draws no clip yet (`overflow=\"visible\"` draws it whole)"),
            );
        }
        Ok(())
    }

    /// Walk the element at `at` (the picture's root, `root`, or what a
    /// clip, mask or pattern draws) and what it holds, reading no further
    /// than `lim` in document `doc`, as a child of `top`.
    #[allow(
        clippy::too_many_arguments,
        reason = "a walk's source, start, end, document, parent frame, colour and whether it is the root"
    )]
    fn run(
        &mut self,
        s: &Src,
        at: usize,
        lim: usize,
        doc: u8,
        top: Frame,
        color: [u8; 4],
        root: bool,
    ) -> Result<(), Fail> {
        let mut stack = [top; MAX_DEPTH];
        let mut depth = 0usize;
        let mem = s.mem;
        let mut i = at;
        let mut lim = lim;
        let mut doc = doc;
        let mut seen_root = false;
        loop {
            let Some(t) = next_tag(crate::document::fixed::at(mem, ..lim), &mut i)? else {
                if let Some(u) = (*crate::document::fixed::at(&stack[..], ..depth))
                    .iter()
                    .rev()
                    .find_map(|f| f.using)
                {
                    return fail(
                        u.target,
                        msg!(b"an SVG element a `<use>` draws has no end tag"),
                    );
                }
                // An inline SVG HTML ended with elements open (a parent's
                // end tag, a tag HTML breaks out for, the file's end):
                // they end here.
                while depth > 0 {
                    depth -= 1;
                    let f = *crate::document::fixed::at(&stack[..], depth);
                    self.leave(&f);
                }
                break;
            };
            if t.closing {
                if depth == 0 {
                    return fail(t.at, msg!(b"a closing tag that matches nothing in an SVG"));
                }
                depth -= 1;
                let f = *crate::document::fixed::at(&stack[..], depth);
                self.leave(&f);
                if depth == 0 {
                    break;
                }
                self.end_uses(&stack, &mut depth, &mut i, &mut lim, &mut doc);
                continue;
            }
            let parent = if depth > 0 {
                *crate::document::fixed::at(&stack[..], depth - 1)
            } else {
                top
            };
            let name = t.name;
            let mut st = parent.st;
            let mut own = Own {
                opacity: 1.0,
                tf: ID,
                display_none: false,
                overflow_visible: false,
                origin: None,
                clip: (0, 0),
                mask: (0, 0),
            };
            let first = !seen_root;
            seen_root = true;
            let root_el = root && first;
            // What a clip, mask or pattern draws: its element is a group.
            let sub_root = !root && first;
            if root_el {
                // The root's color is the document's; its own properties
                // apply, but not its sizes (already the viewport).
                st.color = color;
                st.fill = ST0.fill;
            }
            // The element a `use` draws (its instance's root), if this is.
            let instance = parent.using;
            let symbol = eq_ci(name, b"symbol");
            let is_use = eq_ci(name, b"use");
            // An animation element animates its parent, read there
            // (`smil::scan`); `smil::check` refused it where it is not.
            let animates = smil::is_anim(name);
            // An inline SVG's `<style>` is one of its HTML document's
            // stylesheets (`svgcss.rs`); an SVG file's styles the file.
            let sheet = eq_ci(name, b"style");
            if sheet && (s.doc.is_empty() || self.doc != 0) {
                return fail(
                    t.at,
                    msg!(b"a `<style>` in an SVG file is not applied by Prism yet"),
                );
            }
            // HTML's (`svg_fo.rs`): its content is not read here.
            let fo = eq_ci(name, b"foreignObject");
            if fo {
                self.fo_at(
                    s,
                    crate::document::fixed::at(&stack, ..depth),
                    &t,
                    &parent,
                    root,
                )?;
            }
            let inert = parent.inert
                || fo
                || animates
                || sheet
                || eq_ci(name, b"title")
                || eq_ci(name, b"desc")
                || eq_ci(name, b"metadata")
                || eq_ci(name, b"view")
                || eq_ci(name, b"defs")
                || (symbol && instance.is_none())
                || (!sub_root && server(name));
            if !inert {
                // An inline `<svg>`'s `style` is its HTML box's.
                let outer = if root_el && !s.doc.is_empty() && self.doc == 0 {
                    OUTER_STYLE | if self.box_attrs { OUTER_BOX } else { 0 }
                } else if root_el && self.doc == 0 {
                    OUTER_DOC
                } else {
                    0
                };
                let bg = style(
                    crate::document::fixed::at(&self.hits, ..self.nhits),
                    s.mem,
                    &t,
                    &mut st,
                    &mut own,
                    outer,
                )?;
                self.context(&mut st, t.at)?;
                if bg[3] != 0 {
                    self.doc_bg(s, &own, &st, bg, t.at)?;
                }
                if root_el {
                    self.root_visible =
                        outer & OUTER_STYLE != 0 && (own.overflow_visible || self.root_overflow);
                }
            }
            if sub_root {
                // Its own opacity, clip and mask are the caller's; only a
                // `clipPath`'s transform is its content's.
                if !eq_ci(name, b"clipPath") {
                    own.tf = ID;
                }
                own.opacity = 1.0;
                own.clip = (0, 0);
                own.mask = (0, 0);
            }
            if let Some(o) = own.origin.filter(|_| !own.tf.is_id()) {
                // The transform about its origin, in the nearest viewport.
                let at = |(v, frac): (f64, bool), of: f64| if frac { v * of } else { v };
                let (ox, oy) = (at(o[0], parent.pct.0), at(o[1], parent.pct.1));
                own.tf = Tf { e: ox, f: oy, ..ID }.then(own.tf).then(Tf {
                    e: -ox,
                    f: -oy,
                    ..ID
                });
            }
            if root_el && own.tf.a != 1.0 {
                // A transform on the root svg is a CSS transform there.
                return fail(
                    t.at,
                    msg!(b"a `transform` on the root `<svg>` is not drawn by Prism yet"),
                );
            }
            let is_text = eq_ci(name, b"text");
            let shape = eq_ci(name, b"path")
                || eq_ci(name, b"rect")
                || eq_ci(name, b"circle")
                || eq_ci(name, b"ellipse")
                || eq_ci(name, b"line")
                || eq_ci(name, b"polyline")
                || eq_ci(name, b"polygon");
            // An `<svg>` inside an SVG: a viewport where it is.
            let nested = !root_el && eq_ci(name, b"svg");
            // `a` without a link is a group; `switch` is a group that
            // draws its first child (SVG 2 §5.8.1).
            let anchor = eq_ci(name, b"a");
            if anchor
                && !inert
                && (attr(t.attrs, b"href").is_some() || attr(t.attrs, b"xlink:href").is_some())
            {
                return fail(
                    t.at,
                    msg!(b"a link (`<a href>`) inside an SVG is not followed by Prism yet"),
                );
            }
            let known = shape
                || is_text
                || inert
                || is_use
                || symbol
                || nested
                || anchor
                || eq_ci(name, b"switch")
                || eq_ci(name, b"g")
                || sub_root
                || (root_el && eq_ci(name, b"svg"));
            if !known {
                return fail(
                    t.at,
                    msg!(b"this SVG element is not drawn by Prism yet (shapes, paths, `g`, `use` and `symbol` are)"),
                );
            }
            // Its SMIL animations (`smil.rs`): read where the walk draws
            // the picture itself, as paths.
            // A shape's are the animations of what it inherits from the
            // groups holding it (`St::anim`), then its own; a group's of
            // what its content inherits are where its content finds them.
            let mut nsm = 0;
            if root && self.vec && !inert && self.in_pattern == 0 && self.in_marker == 0 {
                let hrefs = self.smil_ck & smil::CK_HREF != 0;
                // The outer groups' first: the inner's are over them.
                for lv in [st.anim2, st.anim] {
                    let on = |j: usize| {
                        crate::document::fixed::at(&lv[..], j).0 != 0 && st.anim[j].0 != 0
                    };
                    for k in 0..5 {
                        let (g, gl) = lv[k];
                        if !shape || !on(k) || (0..k).any(|j| on(j) && lv[j].0 == g) {
                            continue;
                        }
                        let keep = (k..5)
                            .filter(|&j| on(j) && lv[j].0 == g)
                            .fold(0u16, |m, j| m | 1 << if j < 4 { j + 1 } else { 7 });
                        let gt = tag_at(mem, g as usize)?;
                        let out = &mut self.sm[nsm..];
                        nsm +=
                            smil::scan(s, doc, gl as usize, &gt, Some(st.color), keep, hrefs, out)?;
                    }
                }
                let out = &mut self.sm[nsm..];
                nsm += smil::scan(s, doc, lim, &t, Some(st.color), !0, hrefs, out)?;
            }
            for a in self.sm[..nsm].iter().filter(|_| !shape) {
                if let Some(k) = smil::inherited(a.what) {
                    if st.anim[k].0 as usize == t.at {
                        continue;
                    }
                    if st.anim[k].0 != 0 && st.anim2[k].0 != 0 {
                        return fail(
                            a.at,
                            msg!(b"an SVG animation of an inherited paint property (fill, stroke, their opacities, visibility) on a group inside two others animating it is not run by Prism yet"),
                        );
                    }
                    st.anim2[k] = st.anim[k];
                    st.anim[k] = (t.at as u32, lim as u32);
                }
            }
            if (is_text || fo) && st.anim.iter().any(|a| a.0 != 0) {
                return fail(
                    t.at,
                    msg!(b"an SVG animation of an inherited paint property (fill, stroke, their opacities, visibility) reaching text, a `foreignObject`, a paint server, a marker, a mask or a clip path is not run by Prism yet"),
                );
            }
            let sm_has = |c: &Canvas, w: u8| c.sm[..nsm].iter().any(|a| a.what == w);
            let sm_display = sm_has(self, smil::W_DISPLAY);
            let sm_opacity = sm_has(self, smil::W_OPACITY);
            let sm_paint = (smil::W_FILL..=smil::W_STROKE_OP).any(|w| sm_has(self, w));
            if nsm > 0 && (root_el || own.origin.is_some() && sm_has(self, smil::W_TRANSFORM)) {
                return fail(
                    self.sm[0].at,
                    msg!(b"an SVG animation of the root `<svg>`, or of a transform about a `transform-origin`, is not run by Prism yet"),
                );
            }
            // An element whose `display` animates is drawn, hidden or not
            // by its `ALPHA`.
            let mut hidden = parent.hidden || (own.display_none && !sm_display);
            // A clip path draws its shapes and the shapes its `use`s name
            // (SVG 2 §14.3.5); a group there draws nothing.
            if self.mode == M_CLIP && !sub_root && !shape && !is_use {
                hidden = true;
            }
            if parent.switch != SW_NONE && depth > 0 {
                // A `switch` draws its first child whose conditions hold:
                // each element that takes them (not `title`, `desc` or
                // `metadata`); Prism evaluates none (`svgdoc.rs` leaves
                // out an element with `requiredExtensions`).
                let takes =
                    !(eq_ci(name, b"title") || eq_ci(name, b"desc") || eq_ci(name, b"metadata"));
                if takes && parent.switch == SW_OPEN {
                    if attr(t.attrs, b"systemLanguage").is_some()
                        || attr(t.attrs, b"requiredExtensions").is_some()
                    {
                        return fail(
                            t.at,
                            msg!(b"conditional processing in a `<switch>` (`systemLanguage`, `requiredExtensions`) is not evaluated by Prism yet"),
                        );
                    }
                    crate::document::fixed::at_mut(&mut stack[..], depth - 1).switch = SW_DONE;
                } else if takes {
                    hidden = true;
                }
            }
            let mut ctm = parent.ctm.then(own.tf);
            let mut pct = parent.pct;
            let mut clips = false;
            let mut vclip = None;
            if ((symbol && instance.is_some()) || nested) && !inert && !hidden {
                // A symbol a `use` draws, or an `<svg>` inside an SVG: a
                // viewport at the use's size (where a `use` draws it), else
                // its own, else 100%; an `<svg>` at its `x` and `y`, after
                // its `transform` (SVG 2 §5.1.2, §5.6).
                if symbol && !own.tf.is_id() {
                    return fail(
                        t.at,
                        msg!(b"a `transform` on a `<symbol>` is not drawn by Prism yet"),
                    );
                }
                let mut at_xy = [0.0f64; 2];
                for (k, n) in [&b"x"[..], &b"y"[..]].into_iter().enumerate() {
                    let of = if k == 0 { parent.pct.0 } else { parent.pct.1 };
                    let Some(v) = attr(t.attrs, n) else {
                        continue;
                    };
                    match length(v, of) {
                        Some(v) if nested => {
                            (*crate::document::fixed::at_mut(&mut at_xy[..], k)) = v
                        }
                        Some(0.0) => {}
                        _ if nested => return fail(
                            t.at,
                            msg!(b"an SVG length is a number, a percentage or in an absolute unit"),
                        ),
                        _ => {
                            return fail(
                                t.at,
                                msg!(b"`x` and `y` on a `<symbol>` are not drawn by Prism yet"),
                            )
                        }
                    }
                }
                ctm = ctm.then(Tf {
                    e: at_xy[0],
                    f: at_xy[1],
                    ..ID
                });
                let (uw, uh) = instance.map_or((None, None), |u| (u.w, u.h));
                let side = |n: &[u8], given: Option<f64>, of: f64| -> Result<f64, Fail> {
                    if let Some(v) = given {
                        return Ok(v);
                    }
                    match attr(t.attrs, n) {
                        None => Ok(of),
                        Some(v) if eq_ci(trim(v), b"auto") => Ok(of),
                        Some(v) => match length(v, of) {
                            Some(l) if l >= 0.0 => Ok(l),
                            _ => fail(
                                t.at,
                                msg!(
                                    b"a `<symbol>`'s or `<svg>`'s `width` and `height` are lengths"
                                ),
                            ),
                        },
                    }
                };
                let w = side(b"width", uw, parent.pct.0)?;
                let h = side(b"height", uh, parent.pct.1)?;
                let (vb, align, slice) = viewport(t.attrs, t.at)?;
                let vp = ctm;
                if w <= 0.0 || h <= 0.0 {
                    hidden = true;
                } else if let Some(vb) = vb {
                    match fit(vb, align, slice, w, h) {
                        Some(m) => {
                            ctm = ctm.then(m);
                            pct = (vb[2], vb[3]);
                        }
                        None => hidden = true,
                    }
                } else {
                    pct = (w, h);
                }
                if !hidden && !own.overflow_visible {
                    match vp.inverse() {
                        Some(inv) if self.nclip < self.clips.len() => {
                            self.clips[self.nclip] = Clip {
                                inv,
                                w,
                                h,
                                soft: false,
                                origin: false,
                            };
                            self.nclip += 1;
                            clips = true;
                            vclip = Some((vp, w, h));
                        }
                        Some(_) => {
                            return fail(
                                t.at,
                                msg!(b"`<symbol>` and `<svg>` viewports one inside another deeper than Prism holds"),
                            )
                        }
                        None => hidden = true,
                    }
                }
            }
            let mut layer = None;
            if !hidden && !inert && (own.opacity < 1.0 || sm_opacity) && self.mode != M_CLIP {
                let both =
                    shape && st.fill != Paint::None && st.stroke != Paint::None && st.width > 0.0;
                // Its markers are drawn in its group (the reference browser).
                let marked = shape && st.markers.iter().any(|m| m.1 > 0);
                // An animated opacity is its group's alpha; an animated
                // paint keeps its own opacity.
                if !shape || both || marked || sm_opacity || sm_paint {
                    let o = self.nprog;
                    self.begin_layer(own.opacity, t.at)?;
                    layer = Some(own.opacity);
                    let place = smil::Place::bytes(o, 4 + 16, 1);
                    let conv = smil::Conv {
                        src: [0; 4],
                        k: [255.0, 0.0, 0.0, 0.0],
                        add: [0.0; 4],
                    };
                    let base = [own.opacity, 0.0, 0.0, 0.0];
                    self.smil_slots(nsm, smil::W_OPACITY, &place, base, &conv, false)?;
                } else {
                    st.fill_op *= own.opacity;
                    st.stroke_op *= own.opacity;
                }
            }
            // A group's clip and mask, then a viewport's clip.
            let mut ends = (0u8, 0u32);
            self.doc = doc;
            let mut alpha_open = parent.alpha;
            let sm_vis = shape && sm_has(self, smil::W_VISIBILITY);
            let sm_tf = sm_has(self, smil::W_TRANSFORM);
            let sm_geo = self.sm[..nsm].iter().find(|a| a.what >= smil::W_X);
            if let Some(a) = sm_geo.filter(|_| sm_tf || !shape) {
                return fail(
                    a.at,
                    msg!(b"an SVG animation of a shape's geometry beside an `animateTransform` or `animateMotion` of it, or of an element other than a shape, is not run by Prism yet"),
                );
            }
            let sm_geo = sm_geo.is_some();
            if !hidden && !inert && self.mode != M_CLIP && (sm_display || sm_vis || sm_tf || sm_geo)
            {
                self.put(vd::KIND_SAVE, 0, &[]);
                push_end(&mut ends, END_RESTORE);
                if sm_display || sm_vis {
                    if alpha_open || (sm_display && sm_vis) {
                        return fail(
                            self.sm[0].at,
                            msg!(b"SVG animations of `display` or `visibility` one inside another are not run by Prism yet"),
                        );
                    }
                    alpha_open = true;
                    let w = if sm_vis {
                        smil::W_VISIBILITY
                    } else {
                        smil::W_DISPLAY
                    };
                    let shown = if sm_vis {
                        st.visible
                    } else {
                        !own.display_none
                    };
                    let o = self.nprog;
                    self.put(vd::KIND_ALPHA, 0, &[if shown { 255 } else { 0 }, 0, 0, 0]);
                    let base = [if shown { 255.0 } else { 0.0 }, 0.0, 0.0, 0.0];
                    let place = smil::Place::bytes(o, 4, 1);
                    self.smil_slots(nsm, w, &place, base, &smil::IDENT, false)?;
                }
                if sm_tf {
                    self.smil_transforms(nsm, parent.ctm, own.tf, mem)?;
                }
                if sm_geo {
                    let fx = own.clip.1 != 0 || own.mask.1 != 0;
                    self.geo_k = self.smil_geometry(nsm, name, t.attrs, &st, fx, ctm, pct)?;
                }
            }
            if !shape && !hidden && !inert && self.mode != M_CLIP {
                let fx = (own.clip, own.mask);
                if !self.effects(s, fx, ctm, None, pct, t.at, color, &mut ends)? {
                    hidden = true;
                }
            }
            if let Some((vp, w, h)) = vclip.filter(|_| self.vec && self.clip_views && !hidden) {
                let id = self.rect_path(0.0, 0.0, w, h, &vp);
                self.clip_by(id, false, &ID, &mut ends);
            }
            // What `defs` or an unused `symbol` holds is drawn only where a
            // `use` draws it.
            // A split SVG's other pictures draw what is outside this one's.
            let away = self.out_of_win(crate::document::fixed::at(&stack, ..depth), t.at);
            if shape && !hidden && !away && !inert && (st.visible || sm_vis) {
                let fx = (own.clip, own.mask);
                if root {
                    self.nsm = if sm_paint { nsm } else { 0 };
                }
                let drawn = self.shape(s, name, t.attrs, t.at, &st, ctm, pct, fx, color);
                if root {
                    self.nsm = 0;
                    self.geo_k = 1.0;
                }
                drawn?;
            }
            if is_text && !inert {
                // Its characters and `tspan`s are read and drawn here.
                let resume = element_end(mem, lim, &t, i)?;
                if self.mode == M_CLIP {
                    return fail(
                        t.at,
                        msg!(b"text in a `<clipPath>` is not drawn by Prism yet"),
                    );
                }
                if !hidden && !away {
                    self.text(s, &t, i, resume, &st, ctm, pct)?;
                }
                self.close_ends(ends);
                if let Some(op) = layer {
                    self.end_layer(op);
                }
                i = resume;
                self.end_uses(&stack, &mut depth, &mut i, &mut lim, &mut doc);
                continue;
            }
            if is_use && !inert {
                // Its children are not drawn: read on past them.
                let resume = element_end(mem, lim, &t, i)?;
                let target = if hidden {
                    None
                } else {
                    Self::target(s, &t, doc)?
                };
                if let Some((at, end, in_doc)) = target {
                    if at == t.at
                        || (*crate::document::fixed::at(&stack[..], ..depth))
                            .iter()
                            .any(|f| f.using.is_some_and(|u| u.target == at))
                    {
                        return fail(
                            t.at,
                            msg!(b"a `<use>` that draws itself (it names an element holding it, or a cycle of `use`s)"),
                        );
                    }
                    if (*crate::document::fixed::at(&stack[..], ..depth))
                        .iter()
                        .filter(|f| f.using.is_some())
                        .count()
                        >= MAX_USES
                    {
                        return fail(
                            t.at,
                            msg!(b"`<use>` inside `<use>` deeper than Prism holds (8)"),
                        );
                    }
                    self.instances += 1;
                    if self.instances > MAX_INSTANCES {
                        return fail(
                            t.at,
                            msg!(b"more `<use>` instances in one SVG than Prism holds (256)"),
                        );
                    }
                    let len = |n: &[u8], of: f64| -> Result<Option<f64>, Fail> {
                        match attr(t.attrs, n) {
                            None => Ok(None),
                            Some(v) if eq_ci(trim(v), b"auto") => Ok(None),
                            Some(v) => match length(v, of) {
                                Some(l) => Ok(Some(l)),
                                None => fail(
                                    t.at,
                                    msg!(b"an SVG length is a number, a percentage or in an absolute unit"),
                                ),
                            },
                        }
                    };
                    let x = len(b"x", pct.0)?.unwrap_or(0.0);
                    let y = len(b"y", pct.1)?.unwrap_or(0.0);
                    let w = len(b"width", pct.0)?.filter(|&v| v >= 0.0);
                    let h = len(b"height", pct.1)?.filter(|&v| v >= 0.0);
                    if depth >= MAX_DEPTH {
                        return fail(t.at, msg!(b"an SVG nests too deeply"));
                    }
                    stack[depth] = Frame {
                        st,
                        ctm: ctm.then(Tf { e: x, f: y, ..ID }),
                        layer,
                        hidden: false,
                        inert: false,
                        pct,
                        using: Some(Using {
                            target: at,
                            resume,
                            lim,
                            doc,
                            w,
                            h,
                        }),
                        clips: false,
                        switch: SW_NONE,
                        alpha: alpha_open,
                        ends: ends.0,
                        end_bits: ends.1,
                    };
                    depth += 1;
                    i = at;
                    lim = end;
                    doc = in_doc;
                    continue;
                }
                // It draws nothing.
                self.close_ends(ends);
                if let Some(op) = layer {
                    self.end_layer(op);
                }
                i = resume;
                self.end_uses(&stack, &mut depth, &mut i, &mut lim, &mut doc);
                continue;
            }
            let f = Frame {
                st,
                ctm,
                layer,
                hidden,
                // A shape's children are not drawn (SVG 2 §9.1: shapes
                // hold descriptive and animation elements only).
                inert: inert || shape,
                pct,
                using: None,
                clips,
                switch: if eq_ci(name, b"switch") {
                    SW_OPEN
                } else {
                    SW_NONE
                },
                alpha: alpha_open,
                ends: ends.0,
                end_bits: ends.1,
            };
            if t.empty {
                self.leave(&f);
                if depth == 0 {
                    break;
                }
                self.end_uses(&stack, &mut depth, &mut i, &mut lim, &mut doc);
                continue;
            }
            if depth >= MAX_DEPTH {
                return fail(t.at, msg!(b"an SVG nests too deeply"));
            }
            stack[depth] = f;
            depth += 1;
        }
        Ok(())
    }

    /// An element closes: its layer is composited, its clip dropped.
    fn leave(&mut self, f: &Frame) {
        self.close_ends((f.ends, f.end_bits));
        if let Some(op) = f.layer {
            self.end_layer(op);
        }
        if f.clips {
            self.nclip -= 1;
        }
    }

    /// Each `use` whose instance has just been drawn closes, and reading
    /// goes on after it (a `use` may itself be what an outer one draws).
    fn end_uses(
        &mut self,
        stack: &[Frame],
        depth: &mut usize,
        i: &mut usize,
        lim: &mut usize,
        doc: &mut u8,
    ) {
        while *depth > 0 {
            let f = *crate::document::fixed::at(stack, *depth - 1);
            let Some(u) = f.using else {
                break;
            };
            *depth -= 1;
            self.leave(&f);
            *i = u.resume;
            *lim = u.lim;
            *doc = u.doc;
        }
    }

    /// The element `use` tag `t` names, read from document `doc`: its tag,
    /// the end of the span holding it, and its document. `None` when it
    /// names nothing (no `href`, or no element has the `id`), which draws
    /// nothing.
    fn target(s: &Src, t: &Tag, doc: u8) -> Result<Option<(usize, usize, u8)>, Fail> {
        // SVG 2: `href` wins over `xlink:href`.
        let Some(h) = attr(t.attrs, b"href")
            .or_else(|| attr(t.attrs, b"xlink:href"))
            .map(trim)
        else {
            return Ok(None);
        };
        if h.is_empty() {
            return Ok(None);
        }
        let (file, frag) = match h.iter().position(|&c| c == b'#') {
            Some(p) => (
                crate::document::fixed::at(h, ..p),
                crate::document::fixed::at(h, p + 1..),
            ),
            None => (h, &b""[..]),
        };
        if frag.is_empty() {
            return fail(
                t.at,
                msg!(b"a `<use>` names an element by its `#id` (a whole document is not drawn by Prism yet)"),
            );
        }
        let mut buf = [0u8; MAX_ID];
        let Some(n) = fragment(frag, &mut buf) else {
            return fail(
                t.at,
                msg!(b"a `<use>` names an `#id` longer than Prism holds (128 bytes)"),
            );
        };
        let id = crate::document::fixed::at(&buf, ..n);
        let found = |a: usize, b: usize, d: u8| -> Result<Option<(usize, usize, u8)>, Fail> {
            Ok(find_id(s.mem, a, b, id)?.map(|at| (at, b, d)))
        };
        match (file.is_empty(), doc, s.file) {
            (true, 1, Some((_, a, b))) => found(a, b, 1),
            (true, _, _) if s.doc.is_empty() => found(s.at, s.end, 0),
            (true, _, _) => {
                for &(a, b) in s.doc {
                    if let Some(hit) = found(a, b, 0)? {
                        return Ok(Some(hit));
                    }
                }
                Ok(None)
            }
            (false, 0, Some((name, a, b))) if name == file => found(a, b, 1),
            (false, 0, Some(_)) => fail(
                t.at,
                msg!(b"a second SVG file named by `<use>` in one picture is not read by Prism yet (one file per `<svg>`)"),
            ),
            _ => fail(
                t.at,
                msg!(b"a `<use>` naming a file from an SVG file is not read by Prism yet"),
            ),
        }
    }

    /// The root's background colour `c` (`doc_background`) over the whole
    /// picture, under its content, as the reference browser paints a canvas's.
    fn doc_bg(&mut self, s: &Src, own: &Own, st: &St, c: [u8; 4], at: usize) -> Result<(), Fail> {
        if own.opacity < 1.0 || own.clip.1 > 0 || own.mask.1 > 0 || own.display_none || !st.visible
        {
            return fail(
                at,
                msg!(b"a background on an SVG document's root with an opacity, clip, mask, `display` or `visibility` of its own: not drawn by Prism yet"),
            );
        }
        let (w, h) = self.view;
        if self.out_of_win(&[], at) {
            return Ok(());
        }
        if self.vec {
            let id = self.rect_path(0.0, 0.0, w, h, &ID);
            if let Some(v) = self.vshapes.get_mut(id as usize) {
                v.fill = Some(VPaint {
                    colour: c,
                    current: false,
                });
            }
            let d = Draw {
                id,
                tf: ID,
                stroke: false,
                rule: 0,
                width: 0.0,
                dash: None,
            };
            return self.paint(
                s,
                Paint::Rgba(c),
                1.0,
                &ST0,
                &[0.0, 0.0, w, h],
                (w, h),
                at,
                c,
                &d,
            );
        }
        for p in (*crate::document::fixed::at_mut(&mut self.px[..], ..self.w * self.h * 4))
            .chunks_exact_mut(4)
        {
            p.copy_from_slice(&c);
        }
        Ok(())
    }

    fn begin_layer(&mut self, op: f64, at: usize) -> Result<(), Fail> {
        if self.vec {
            return self.group(vd::LAYER_GROUP, op, at);
        }
        if self.in_layer {
            return fail(
                at,
                msg!(b"`opacity` inside an SVG group that already has one is drawn only as paths, which this profile or draw consumer does not do"),
            );
        }
        let n = self.w * self.h * 4;
        (*crate::document::fixed::at_mut(&mut self.layer[..], ..n)).fill(0);
        self.in_layer = true;
        Ok(())
    }

    /// Composite the layer onto the picture at `op`.
    fn end_layer(&mut self, op: f64) {
        self.in_layer = false;
        if self.vec {
            self.close_ends((1, END_GROUP));
            return;
        }
        let k = (op * 255.0 + 0.5) as u32;
        for p in 0..self.w * self.h {
            let o = p * 4;
            let la = ((*crate::document::fixed::at(&self.layer[..], o + 3)) as u32 * k + 127) / 255;
            if la == 0 {
                continue;
            }
            for c in 0..4 {
                let s =
                    ((*crate::document::fixed::at(&self.layer[..], o + c)) as u32 * k + 127) / 255;
                let d = self.px[o + c] as u32;
                self.px[o + c] = (s + (d * (255 - la) + 127) / 255).min(255) as u8;
            }
        }
    }

    /// Draw one shape element.
    #[allow(
        clippy::too_many_arguments,
        reason = "a shape, its style and its viewport"
    )]
    fn shape(
        &mut self,
        s: &Src,
        name: &[u8],
        attrs: &[u8],
        at: usize,
        st: &St,
        ctm: Tf,
        pct: (f64, f64),
        fx: (Raw, Raw),
        color: [u8; 4],
    ) -> Result<(), Fail> {
        let (pw, ph) = pct;
        self.np = 0;
        self.nsub = 0;
        self.bb = [f64::MAX, f64::MAX, f64::MIN, f64::MIN];
        // Markers: on a path, line, polyline or polygon (not in a clip
        // path); none inside a marker's content.
        let markable = eq_ci(name, b"path")
            || eq_ci(name, b"line")
            || eq_ci(name, b"polyline")
            || eq_ci(name, b"polygon");
        self.marking = false;
        // `pathLength`: a negative one is an error, ignored.
        self.plen = attr(attrs, b"pathLength")
            .and_then(|v| {
                let (v, mut i) = (trim(v), 0);
                number(v, &mut i).filter(|_| i == v.len())
            })
            .unwrap_or(-1.0);
        if markable && self.mode != M_CLIP && st.markers.iter().any(|m| m.1 > 0) {
            if self.in_marker >= MAX_MARKER_NEST {
                return fail(
                    at,
                    msg!(b"markers one inside another deeper than Prism holds (4)"),
                );
            }
            self.marking = true;
            self.mk_epoch = self.mk_epoch.wrapping_add(1);
            self.nmarks = 0;
            self.mk_prev = 0;
            self.mk_angle = 0.0;
            self.mk_first = 0;
            self.mk_start = 0.0;
        }
        self.vtf = ctm;
        if self.vec
            && self.mode != M_CLIP
            && st.width > 0.0
            && st.stroke != Paint::None
            && !similar(&ctm)
        {
            // A stroke under a skew or a non-uniform scale: its path in
            // user units (scaled to the viewport's), the rest of the
            // transform its record's, which strokes with the pen it maps
            // (a program draws it).
            let k = sqrt(abs(ctm.a * ctm.d - ctm.b * ctm.c));
            if k < 1e-12 {
                return Ok(());
            }
            self.vtf = Tf { a: k, d: k, ..ID };
            self.progged = true;
        }
        let cmd0 = self.nvcmd;
        let tol = TOL / (ctm.scale() * self.geo_k.max(1.0));
        let pd = sqrt((pw * pw + ph * ph) / 2.0);
        let len = |n: &[u8], of: f64| -> Result<f64, Fail> {
            match attr(attrs, n) {
                None => Ok(0.0),
                Some(v) => match length(v, of) {
                    Some(x) => Ok(x),
                    None => fail(
                        at,
                        msg!(b"an SVG length is a number, a percentage or in an absolute unit"),
                    ),
                },
            }
        };
        let mut closed_shape = false;
        if eq_ci(name, b"path") {
            let d = attr(attrs, b"d").unwrap_or(b"");
            self.path(d, tol, at)?;
            self.marks_done();
        } else if eq_ci(name, b"rect") {
            let (x, y) = (len(b"x", pw)?, len(b"y", ph)?);
            let (w, h) = (len(b"width", pw)?, len(b"height", ph)?);
            if w <= 0.0 || h <= 0.0 {
                return Ok(());
            }
            let rx_a = attr(attrs, b"rx").filter(|v| !eq_ci(trim(v), b"auto"));
            let ry_a = attr(attrs, b"ry").filter(|v| !eq_ci(trim(v), b"auto"));
            let mut rx = match rx_a {
                Some(_) => len(b"rx", pw)?,
                None => -1.0,
            };
            let mut ry = match ry_a {
                Some(_) => len(b"ry", ph)?,
                None => -1.0,
            };
            if rx < 0.0 && ry < 0.0 {
                rx = 0.0;
                ry = 0.0;
            } else if rx < 0.0 {
                rx = ry;
            } else if ry < 0.0 {
                ry = rx;
            }
            rx = rx.min(w / 2.0);
            ry = ry.min(h / 2.0);
            let (mut x, mut y, mut w, mut h) = (x, y, w, h);
            let stroked =
                st.width > 0.0 && self.resolve(st.stroke, st.stroke_op, st.color).is_some();
            // One that an animated transform moves is not where it is cut.
            let moving = self.moving & ((1u16 << self.depth) - 1) as u8 != 0;
            if (rx <= 0.0 || ry <= 0.0) && !stroked && !moving && !matches!(st.fill, Paint::Url(_))
            {
                // A filled rectangle square to the viewports that clip it
                // is clipped exactly: what lies inside them, a rectangle.
                // Not by the box an `<svg>` draws past (`root_visible`).
                let from = (self.vec && self.root_visible) as usize;
                for c in from..self.nclip {
                    let k = *crate::document::fixed::at(&self.clips[..], c);
                    let m = k.inv.then(ctm);
                    if abs(m.b) > 1e-12 || abs(m.c) > 1e-12 || abs(m.a) < 1e-12 || abs(m.d) < 1e-12
                    {
                        continue;
                    }
                    let (x0, x1) = ((0.0 - m.e) / m.a, (k.w - m.e) / m.a);
                    let (y0, y1) = ((0.0 - m.f) / m.d, (k.h - m.f) / m.d);
                    let (x0, x1) = (x0.min(x1), x0.max(x1));
                    let (y0, y1) = (y0.min(y1), y0.max(y1));
                    let (l, r) = (x.max(x0), (x + w).min(x1));
                    let (t, b) = (y.max(y0), (y + h).min(y1));
                    if r <= l || b <= t {
                        // Wholly outside: nothing is drawn.
                        return Ok(());
                    }
                    (x, y, w, h) = (l, t, r - l, b - t);
                }
            }
            if rx <= 0.0 || ry <= 0.0 {
                self.begin(x, y);
                self.line_to(x + w, y);
                self.line_to(x + w, y + h);
                self.line_to(x, y + h);
            } else {
                self.begin(x + rx, y);
                self.line_to(x + w - rx, y);
                self.arc_center(x + w - rx, y + ry, rx, ry, -PI / 2.0, PI / 2.0, tol);
                self.line_to(x + w, y + h - ry);
                self.arc_center(x + w - rx, y + h - ry, rx, ry, 0.0, PI / 2.0, tol);
                self.line_to(x + rx, y + h);
                self.arc_center(x + rx, y + h - ry, rx, ry, PI / 2.0, PI / 2.0, tol);
                self.line_to(x, y + ry);
                self.arc_center(x + rx, y + ry, rx, ry, PI, PI / 2.0, tol);
            }
            closed_shape = true;
        } else if eq_ci(name, b"circle") || eq_ci(name, b"ellipse") {
            let (cx, cy) = (len(b"cx", pw)?, len(b"cy", ph)?);
            let (rx, ry) = if eq_ci(name, b"circle") {
                let r = len(b"r", pd)?;
                (r, r)
            } else {
                // SVG 2: a radius that is `auto`, not given, or negative
                // (invalid, so its initial `auto`) is the other's.
                let radius = |n: &[u8], of: f64| -> Result<Option<f64>, Fail> {
                    match attr(attrs, n) {
                        None => Ok(None),
                        Some(v) if eq_ci(trim(v), b"auto") => Ok(None),
                        Some(_) => len(n, of).map(|r| (r >= 0.0).then_some(r)),
                    }
                };
                match (radius(b"rx", pw)?, radius(b"ry", ph)?) {
                    (Some(rx), Some(ry)) => (rx, ry),
                    (Some(r), None) | (None, Some(r)) => (r, r),
                    (None, None) => (0.0, 0.0),
                }
            };
            if rx <= 0.0 || ry <= 0.0 {
                return Ok(());
            }
            self.begin(cx + rx, cy);
            self.arc_center(cx, cy, rx, ry, 0.0, 2.0 * PI, tol);
            closed_shape = true;
        } else if eq_ci(name, b"line") {
            let (x1, y1) = (len(b"x1", pw)?, len(b"y1", ph)?);
            let (x2, y2) = (len(b"x2", pw)?, len(b"y2", ph)?);
            self.begin(x1, y1);
            self.line_to(x2, y2);
            let a = angle_of(x2 - x1, y2 - y1);
            self.mark(MK_MOVE, (x1, y1), a, a);
            self.mark(MK_SEG, (x2, y2), a, a);
            self.marks_done();
        } else {
            // polyline, polygon
            let pts = attr(attrs, b"points").unwrap_or(b"");
            let mut k = 0;
            let mut first = true;
            let (mut px, mut py) = (0.0, 0.0);
            while let Some(x) = number(pts, &mut k) {
                let Some(y) = number(pts, &mut k) else { break };
                if first {
                    self.begin(x, y);
                    self.mark(MK_MOVE, (x, y), 0.0, 0.0);
                    first = false;
                } else {
                    self.line_to(x, y);
                    let a = angle_of(x - px, y - py);
                    self.mark(MK_SEG, (x, y), a, a);
                }
                (px, py) = (x, y);
            }
            self.marks_done();
            if self.nmarks == 1 {
                // The reference browser: a polyline's one vertex is its end.
                self.marks[0].3 = MK_END;
            }
            closed_shape = eq_ci(name, b"polygon");
            if closed_shape && self.marking && self.nmarks > 0 {
                // The reference browser: the closing side turns the last and first
                // vertices, the last is a middle one, and the end is drawn
                // again at the first.
                let n = self.nmarks - 1;
                let (x0, y0) = (self.marks[0].0, self.marks[0].1);
                let a = angle_of(x0 - self.marks[n].0, y0 - self.marks[n].1);
                self.marks[n].3 = MK_MID;
                self.marks[n].2 = bisect(a, self.marks[n].2);
                self.marks[0].2 = bisect(a, self.marks[0].2);
                if self.nmarks < MAX_MARKS {
                    self.marks[self.nmarks] = (x0, y0, self.marks[0].2, MK_END);
                    self.nmarks += 1;
                }
            }
        }
        if closed_shape {
            self.close();
        }
        let fill_ok = !eq_ci(name, b"line");
        if self.nclip > 0 && self.mode != M_CLIP && !(self.vec && self.clip_views) {
            self.inside_clips(st, &ctm, tol, fill_ok, at)?;
        }
        if self.vec {
            // A paint server's content, drawn in `record`, walks shapes of
            // its own: the marks are kept across it.
            let (marking, n, epoch) = (self.marking, self.nmarks, self.mk_epoch);
            self.record(s, st, &ctm, cmd0, fill_ok, at, pct, fx, color)?;
            if marking && self.mk_epoch != epoch {
                return fail(
                    at,
                    msg!(b"markers on a shape whose paint server draws markers of its own are not drawn by Prism yet"),
                );
            }
            (self.marking, self.nmarks) = (marking, n);
            return self.markers(s, st, &ctm, pct, fx, at, color);
        }
        let url = |p: Paint| matches!(p, Paint::Url(_));
        if fx.0 .1 > 0
            || fx.1 .1 > 0
            || st.dash.1 > 0
            || (fill_ok && url(st.fill))
            || (st.width > 0.0 && url(st.stroke))
        {
            return fail(at, PATHS_ONLY);
        }
        // The fill and the stroke, in `paint-order`.
        for k in 0..2 {
            if (k == 0) == (st.order & PO_STROKE_FIRST == 0) {
                if !fill_ok {
                    continue;
                }
                if let Some(c) = self.resolve(st.fill, st.fill_op, st.color) {
                    self.ne = 0;
                    for s in 0..self.nsub {
                        let sub = self.subs[s];
                        self.polygon_from(sub.start as usize, sub.len as usize, &ctm, false);
                    }
                    self.fill(st.evenodd, c);
                }
            } else if st.width > 0.0 {
                if let Some(c) = self.resolve(st.stroke, st.stroke_op, st.color) {
                    self.ne = 0;
                    self.stroke(st, &ctm, tol);
                    self.fill(false, c);
                }
            }
        }
        self.markers(s, st, &ctm, pct, fx, at, color)
    }

    /// Draw the markers of the shape just drawn at the vertices `marks`
    /// holds (SVG 2 §13.7): each kind's `marker` element's content, in
    /// its viewport (`markerWidth`, `markerHeight`, `viewBox`,
    /// `preserveAspectRatio`) clipped to its view box unless its
    /// `overflow` is visible, its `refX`, `refY` on the vertex, turned by
    /// `orient` and scaled by the stroke width (`markerUnits`), as the reference browser
    /// draws them.
    #[allow(
        clippy::too_many_arguments,
        reason = "the marked shape's source, style, transform, viewport, clip and mask, place and colour"
    )]
    fn markers(
        &mut self,
        s: &Src,
        st: &St,
        ctm: &Tf,
        pct: (f64, f64),
        fx: (Raw, Raw),
        at: usize,
        color: [u8; 4],
    ) -> Result<(), Fail> {
        if !self.marking {
            return Ok(());
        }
        self.marking = false;
        if self.nmarks > 0 && (fx.0 .1 > 0 || fx.1 .1 > 0) {
            return fail(
                at,
                msg!(b"markers on a shape with a `clip-path` or `mask` are not drawn by Prism yet"),
            );
        }
        if self.nmarks > 0 && st.order & PO_MARKERS_EARLY != 0 {
            return fail(
                at,
                msg!(b"a `paint-order` drawing markers before the fill or the stroke is not drawn by Prism yet"),
            );
        }
        // A marker's content may draw markers of its own, which mark
        // their shapes here: the vertices are kept aside.
        let nm = self.nmarks;
        let mut marks = [(0.0, 0.0, 0.0, 0u8); MAX_MARKS];
        (*crate::document::fixed::at_mut(&mut marks[..], ..nm))
            .copy_from_slice(crate::document::fixed::at(&self.marks, ..nm));
        for &(x, y, angle, kind) in crate::document::fixed::at(&marks, ..nm) {
            let r = *crate::document::fixed::at(&st.markers[..], kind as usize);
            let Some((href, _)) = url_ref(at_raw(s.mem, r)) else {
                continue;
            };
            let Some(el) = Self::lookup(s, href, self.doc, at)? else {
                continue;
            };
            let t = tag_at(s.mem, el.1)?;
            if !eq_ci(t.name, b"marker")
                || self.mk_using[..self.in_marker]
                    .iter()
                    .any(|&m| m as usize == el.1)
            {
                continue;
            }
            let mut mst = ST0;
            let mut own = Own {
                opacity: 1.0,
                tf: ID,
                display_none: false,
                overflow_visible: false,
                origin: None,
                clip: (0, 0),
                mask: (0, 0),
            };
            style(
                crate::document::fixed::at(&self.hits, ..self.nhits),
                s.mem,
                &t,
                &mut mst,
                &mut own,
                0,
            )?;
            // A marker `display: none`, or inside one, draws nothing
            // (the reference browser).
            if own.display_none || self.ancestors(s, el, color)?.1 {
                continue;
            }
            // Lengths in the referencing viewport; a size given as zero
            // or less draws nothing, one that is not a length is the
            // initial 3.
            let num = |n: &[u8], init: f64, of: f64| -> Option<f64> {
                match attr(t.attrs, n) {
                    None => Some(init),
                    Some(v) => match length(v, of) {
                        Some(l) if init == 0.0 || l > 0.0 => Some(l),
                        Some(_) => None,
                        None => Some(init),
                    },
                }
            };
            let (Some(mw), Some(mh)) = (
                num(b"markerWidth", 3.0, pct.0),
                num(b"markerHeight", 3.0, pct.1),
            ) else {
                continue;
            };
            let rx = num(b"refX", 0.0, pct.0).unwrap_or(0.0);
            let ry = num(b"refY", 0.0, pct.1).unwrap_or(0.0);
            let (vb, align, slice) = viewport(t.attrs, t.at)?;
            let view = vb.unwrap_or([0.0, 0.0, mw, mh]);
            if view[2] <= 0.0 || view[3] <= 0.0 {
                continue;
            }
            let Some(vbt) = fit(view, align, slice, mw, mh) else {
                continue;
            };
            let (refx, refy) = vbt.apply(rx, ry);
            let user = attr(t.attrs, b"markerUnits").is_some_and(|u| trim(u) == b"userSpaceOnUse");
            let sc = if user { 1.0 } else { st.width };
            let orient = attr(t.attrs, b"orient").map_or(&b""[..], trim);
            let turn = if orient == b"auto" {
                angle
            } else if orient == b"auto-start-reverse" {
                angle + if kind == MK_START { PI } else { 0.0 }
            } else {
                orient_angle(orient)
            };
            let (sn, cs) = sincos(turn);
            let place = Tf {
                a: cs * sc,
                b: sn * sc,
                c: -sn * sc,
                d: cs * sc,
                e: x,
                f: y,
            };
            let to_user = place.then(Tf {
                e: -refx,
                f: -refy,
                ..ID
            });
            let cctm = ctm.then(to_user).then(vbt);
            // Its clip: the view box, where the content's units are.
            let vp = cctm.then(Tf {
                e: view[0],
                f: view[1],
                ..ID
            });
            let saved = (self.nclip, self.mode, self.doc);
            let mut ends = (0u8, 0u32);
            if !own.overflow_visible {
                match vp.inverse() {
                    Some(inv) if self.nclip < self.clips.len() => {
                        self.clips[self.nclip] = Clip {
                            inv,
                            w: view[2],
                            h: view[3],
                            soft: false,
                            origin: false,
                        };
                        self.nclip += 1;
                        if self.vec && self.clip_views {
                            let id = self.rect_path(0.0, 0.0, view[2], view[3], &vp);
                            self.clip_by(id, false, &ID, &mut ends);
                        }
                    }
                    Some(_) => {
                        return fail(
                            at,
                            msg!(b"viewports one inside another deeper than Prism holds"),
                        );
                    }
                    None => continue,
                }
            }
            let inh = self.inherited(s, el, color)?;
            let top = self.top(inh, cctm, (view[2], view[3]));
            self.mode = M_DRAW;
            self.mk_using[self.in_marker] = el.1 as u32;
            self.in_marker += 1;
            // The shape is the context element of what the marker draws.
            let cur = |p: Paint| {
                if p == Paint::Current {
                    Paint::Rgba(st.color)
                } else {
                    p
                }
            };
            let outer = self.ctx;
            self.ctx = Some(([cur(st.fill), cur(st.stroke)], [st.fill_op, st.stroke_op]));
            let r = self.run(s, el.1, el.2, el.3, top, color, false);
            self.ctx = outer;
            self.in_marker -= 1;
            self.close_ends(ends);
            (self.nclip, self.mode, self.doc) = saved;
            r?;
        }
        Ok(())
    }

    /// Refuse a shape that passes a viewport that clips (a `symbol`'s):
    /// Prism draws no clip. What is tested is what the rasteriser fills,
    /// the fill's outline and the stroke's pieces, each edge's ends mapped
    /// into each clip's space.
    fn inside_clips(
        &mut self,
        st: &St,
        ctm: &Tf,
        tol: f64,
        fill_ok: bool,
        at: usize,
    ) -> Result<(), Fail> {
        self.ne = 0;
        if fill_ok && self.resolve(st.fill, st.fill_op, st.color).is_some() {
            for s in 0..self.nsub {
                let sub = self.subs[s];
                self.polygon_from(sub.start as usize, sub.len as usize, ctm, false);
            }
        }
        if st.width > 0.0 && self.resolve(st.stroke, st.stroke_op, st.color).is_some() {
            self.stroke(st, ctm, tol);
        }
        for c in 0..self.nclip {
            let k = *crate::document::fixed::at(&self.clips[..], c);
            let eps = 1e-6 * (1.0 + k.w + k.h);
            for e in 0..self.ne {
                let g = self.edges[e];
                for (x, y) in [(g.x0, g.y0), (g.x1, g.y1)] {
                    let (u, v) = k.inv.apply(x, y);
                    let before = !k.origin && (u < -eps || v < -eps);
                    if before || u > k.w + eps || v > k.h + eps {
                        if k.soft && self.root_visible {
                            self.vec_final = true;
                            return fail(at, PAST_BOX);
                        }
                        if k.soft {
                            self.vec_fail = true;
                            self.retry |= RETRY_BOX;
                            continue;
                        }
                        if self.vec {
                            // Recorded again with the viewports' clips.
                            self.retry |= RETRY_VIEW;
                            continue;
                        }
                        self.ne = 0;
                        return fail(
                            at,
                            msg!(b"a shape passing the viewport of the `<symbol>` or `<svg>` that holds it, which clips it there: Prism draws no clip yet (`overflow=\"visible\"` draws it whole)"),
                        );
                    }
                }
            }
        }
        self.ne = 0;
        Ok(())
    }

    /// Record the shape whose commands start at `cmd0`: its path (one of
    /// `vshapes`), its paint as the shape list says it, and its program's
    /// records (clip, mask, fill, stroke). In a clip path's walk, its
    /// path alone (`kids`).
    #[allow(
        clippy::too_many_arguments,
        reason = "a shape's source, style, transform, commands, place, viewport, clip and mask, colour"
    )]
    fn record(
        &mut self,
        s: &Src,
        st: &St,
        ctm: &Tf,
        cmd0: usize,
        fill_ok: bool,
        at: usize,
        pct: (f64, f64),
        fx: (Raw, Raw),
        color: [u8; 4],
    ) -> Result<(), Fail> {
        let vtf = self.vtf;
        let Some(inv) = vtf.inverse().filter(|_| self.nvcmd > cmd0) else {
            self.nvcmd = cmd0;
            return Ok(());
        };
        // The path's units onto the viewport's, and how many path units a
        // user unit is.
        let tf = ctm.then(inv);
        let k = sqrt(abs(vtf.a * vtf.d - vtf.b * vtf.c));
        if self.mode == M_CLIP {
            if fx.0 .1 > 0 || fx.1 .1 > 0 {
                return fail(
                    at,
                    msg!(b"a `clip-path` or `mask` on a shape inside a `<clipPath>` is not drawn by Prism yet"),
                );
            }
            if self.nkids >= MAX_KIDS {
                return fail(
                    at,
                    msg!(b"a `<clipPath>` holding more shapes than Prism holds (16)"),
                );
            }
            let id = self.hold(cmd0, None, None, st, 0.0);
            self.kids[self.nkids] = (id, st.clip_evenodd, tf);
            self.nkids += 1;
            return Ok(());
        }
        // `currentColor` at full opacity is the element's colour when
        // drawn; at less it is the colour compiled in, at that alpha;
        // where the SVG sets `color` itself, that colour.
        let shown = |c: &Canvas, p: Paint, op: f64| -> Option<VPaint> {
            if matches!(p, Paint::Url(_)) {
                return None;
            }
            Some(VPaint {
                colour: c.resolve(p, op, st.color)?,
                current: p == Paint::Current && op >= 1.0 && !st.own_color,
            })
        };
        let fill_p = if fill_ok { st.fill } else { Paint::None };
        let mut stroke_p = if st.width > 0.0 {
            st.stroke
        } else {
            Paint::None
        };
        let fill = shown(self, fill_p, st.fill_op);
        let stroke = shown(self, stroke_p, st.stroke_op);
        let url = |p: Paint| matches!(p, Paint::Url(_));
        let mut dash = if stroke_p == Paint::None {
            None
        } else {
            self.dashes(s, st, k, pct, at)?
        };
        if self.plen == 0.0 {
            // Every dash is infinitely long: the stroke is solid.
            dash = None;
        } else if let Some(d) = dash.as_mut().filter(|_| self.plen > 0.0) {
            // Dashes in `pathLength`'s units over the path's length.
            let f = self.path_len(cmd0) / (k * self.plen);
            for l in d.len[..d.n].iter_mut() {
                *l = round(*l as f64 * f);
            }
            d.off = round(d.off as f64 * f);
        }
        // Dashes are cut here, measured as the reference browser measures them (curves
        // by their arc length), and the runs stroked solid: the renderer
        // measures its flattening, short by up to ~1 degree round a
        // circle, and loses a little at each segment.
        let n1 = self.nvcmd;
        let cut = match dash.take() {
            Some(d) => {
                self.cut_dashes(cmd0, &d);
                true
            }
            None => false,
        };
        // A stroke drawn under the fill is drawn by the program (a path
        // the session draws itself fills, then strokes).
        let both = fill_p != Paint::None && stroke_p != Paint::None;
        if url(fill_p)
            || url(stroke_p)
            || fx.0 .1 > 0
            || fx.1 .1 > 0
            || (both && st.order & PO_STROKE_FIRST != 0)
        {
            self.progged = true;
        }
        if fill.is_none() && stroke.is_none() && !url(fill_p) && !url(stroke_p) && self.nsm == 0 {
            self.nvcmd = cmd0;
            return Ok(());
        }
        let width = st.width * k;
        if (stroke.is_some() || url(stroke_p) || self.nsm > 0) && self.doubles_back(cmd0, n1) {
            // The renderer adds the coverage of a stroke's overlapping
            // pieces: darker on their edges than the reference browser draws them.
            return fail(
                at,
                msg!(b"a stroke that turns straight back on itself is not drawn by Prism yet"),
            );
        }
        let (id, sid) = if cut {
            // The fill's path, then the stroke's: the runs (none, no stroke).
            let n2 = self.nvcmd;
            self.nvcmd = n1;
            let id = self.hold(cmd0, fill, None, st, width);
            self.nvcmd = n2;
            if n2 == n1 {
                stroke_p = Paint::None;
                (id, id)
            } else {
                (id, self.hold(n1, None, stroke, st, width))
            }
        } else {
            let id = self.hold(cmd0, fill, stroke, st, width);
            (id, id)
        };
        let bb = self.bb;
        if self.root_visible {
            let pen = if stroke_p != Paint::None {
                st.width * st.miter.max(core::f64::consts::SQRT_2) / 2.0
            } else {
                0.0
            };
            let [x0, y0, x1, y1] = bounds(ctm, bb, pen);
            let (vw, vh) = self.view;
            if x0 < -1e-6 || y0 < -1e-6 || x1 > vw + 1e-6 || y1 > vh + 1e-6 {
                self.vec_final = true;
                return fail(at, PAST_BOX);
            }
        }
        if self.box_inner {
            // A CSS box's `<mask>`: what it shows past the picture's square
            // (`mask.rs`) would not be drawn.
            let pen = if st.stroke != Paint::None {
                st.width * st.miter.max(core::f64::consts::SQRT_2) / 2.0
            } else {
                0.0
            };
            let [x0, y0, x1, y1] = bounds(ctm, bb, pen);
            let c = self.box_clip;
            let (x0, y0, x1, y1) = (x0.max(c[0]), y0.max(c[1]), x1.min(c[2]), y1.min(c[3]));
            let (vw, vh) = self.view;
            if x0 < x1 && y0 < y1 && (x0 < 0.0 || y0 < 0.0 || x1 > vw || y1 > vh) {
                return fail(
                    at,
                    msg!(b"a `<mask>` a CSS box's `mask-image` names, drawing more than 11,264 px right of or below the box's corner, or 1,024 px left of or above it, is not drawn by Prism yet"),
                );
            }
        }
        let mut ends = (0u8, 0u32);
        if self.effects(s, fx, *ctm, Some(bb), pct, at, color, &mut ends)? {
            self.vtf = vtf;
            let d = Draw {
                id,
                tf,
                stroke: false,
                rule: st.evenodd as u8,
                width,
                dash,
            };
            let ds = Draw {
                stroke: true,
                id: sid,
                ..d
            };
            if st.order & PO_STROKE_FIRST != 0 {
                self.smil_paint(s, stroke_p, st.stroke_op, st, &bb, pct, at, color, &ds)?;
                self.smil_paint(s, fill_p, st.fill_op, st, &bb, pct, at, color, &d)?;
            } else {
                self.smil_paint(s, fill_p, st.fill_op, st, &bb, pct, at, color, &d)?;
                self.smil_paint(s, stroke_p, st.stroke_op, st, &bb, pct, at, color, &ds)?;
            }
        }
        self.close_ends(ends);
        Ok(())
    }

    /// The dashes `d` cuts from the commands `cmd0..` (path units), each
    /// "on" run an open subpath of its own, appended after them (where
    /// they fit, else `full`): measured as STROKE_PATH_DASHED measures
    /// (each subpath from the offset; a boundary at a segment's end taken
    /// at the next one's start), but curves by their arc length, as
    /// The reference browser measures them, and cut at it.
    fn cut_dashes(&mut self, cmd0: usize, d: &Dash) {
        const N: usize = 64;
        let n1 = self.nvcmd;
        let len = |i: usize| d.len[i].max(0) as f64;
        let period: f64 = (0..d.n).map(len).sum();
        let first = || -> (usize, f64) {
            let off = d.off as f64;
            let mut pos = off - floor(off / period) * period;
            for i in 0..d.n {
                let l = len(i);
                if pos < l || (l == 0.0 && pos == 0.0) {
                    return (i, l - pos);
                }
                pos -= l;
            }
            (0, len(0))
        };
        let (mut entry, mut rem) = (0, 0.0);
        let (mut at, mut start, mut open) = ((0.0, 0.0), (0.0, 0.0), false);
        // Where the subpath's runs start, and where its first run ends
        // when it begins at the subpath's start.
        let (mut sub, mut first_end) = (0, None);
        for i in cmd0..n1 {
            let c = self.vcmds[i];
            if c.verb == V_MOVE || !open {
                // A subpath after a close starts where that one did.
                if c.verb == V_MOVE {
                    (at, start) = (c.p[0], c.p[0]);
                }
                open = true;
                (entry, rem) = first();
                (sub, first_end) = (self.nvcmd, None);
                if entry.is_multiple_of(2) {
                    first_end = Some(usize::MAX);
                    self.push_vcmd(V_MOVE, [at; 3]);
                }
                if c.verb == V_MOVE {
                    continue;
                }
            }
            // The segment as a cubic (a line's control points on it).
            let (p0, e) = match c.verb {
                V_QUAD => (at, c.p[1]),
                V_CUBIC => (at, c.p[2]),
                V_LINE => (at, c.p[0]),
                _ => (at, start),
            };
            let (c1, c2) = match c.verb {
                V_QUAD => (lerp(p0, c.p[0], 2.0 / 3.0), lerp(e, c.p[0], 2.0 / 3.0)),
                V_CUBIC => (c.p[0], c.p[1]),
                _ => (lerp(p0, e, 1.0 / 3.0), lerp(p0, e, 2.0 / 3.0)),
            };
            let curve = c.verb == V_QUAD || c.verb == V_CUBIC;
            let pt = |t: f64| cubic_at([p0, c1, c2, e], t);
            // Arc length by N chords, each point's distance along.
            let mut cum = [0.0f64; N + 1];
            let n = if curve { N } else { 1 };
            let mut prev = p0;
            for j in 1..=n {
                let q = pt(j as f64 / n as f64);
                (*crate::document::fixed::at_mut(&mut cum[..], j)) =
                    (*crate::document::fixed::at(&cum[..], j - 1))
                        + hypot(q.0 - prev.0, q.1 - prev.1);
                prev = q;
            }
            let total = cum[n];
            let param = |g: f64| -> f64 {
                let j = (1..=n)
                    .find(|&j| (*crate::document::fixed::at(&cum[..], j)) >= g)
                    .unwrap_or(n);
                let span = (*crate::document::fixed::at(&cum[..], j))
                    - (*crate::document::fixed::at(&cum[..], j - 1));
                let f = if span > 0.0 {
                    (g - cum[j - 1]) / span
                } else {
                    1.0
                };
                ((j - 1) as f64 + f.clamp(0.0, 1.0)) / n as f64
            };
            let (mut g, mut t0) = (0.0, 0.0);
            loop {
                // A boundary at the segment's end within rounding (a
                // turned path's lengths are not exact) is at its end:
                // The reference browser dashes the path before it is turned.
                if rem >= total - g - 1e-9 * (total + period) {
                    rem = (rem - (total - g)).max(0.0);
                    if entry.is_multiple_of(2) {
                        self.dash_piece([p0, c1, c2, e], t0, 1.0, curve);
                    }
                    break;
                }
                g += rem;
                let t = param(g);
                if entry.is_multiple_of(2) {
                    self.dash_piece([p0, c1, c2, e], t0, t, curve);
                    if first_end == Some(usize::MAX) {
                        first_end = Some(self.nvcmd);
                    }
                }
                entry = (entry + 1) % d.n.max(1);
                rem = len(entry);
                if entry.is_multiple_of(2) {
                    self.push_vcmd(V_MOVE, [pt(t); 3]);
                }
                t0 = t;
            }
            at = e;
            if c.verb == V_CLOSE {
                open = false;
                // A closed subpath begun and ended in runs: the last run
                // goes on into the first (as the reference browser joins them).
                if let Some(f) = first_end.filter(|&f| f != usize::MAX && !self.full) {
                    if entry.is_multiple_of(2) && f < self.nvcmd {
                        let end = self.nvcmd;
                        // The first run after the rest (by reversals,
                        // which cannot fail), its move then dropped.
                        let v = &mut self.vcmds;
                        v[sub..f].reverse();
                        v[f..end].reverse();
                        v[sub..end].reverse();
                        let m = end - (f - sub);
                        v[m..end].reverse();
                        v[m..end - 1].reverse();
                        self.nvcmd -= 1;
                    }
                }
            }
        }
    }

    /// Whether the commands `cmd0..n1` turn straight back anywhere: a
    /// segment leaving a vertex the way the one before came in.
    fn doubles_back(&self, cmd0: usize, n1: usize) -> bool {
        let back = |a: (f64, f64), b: (f64, f64)| {
            let dot = a.0 * b.0 + a.1 * b.1;
            dot < -0.99999 * hypot(a.0, a.1) * hypot(b.0, b.1)
        };
        let (mut at, mut start) = ((0.0, 0.0), (0.0, 0.0));
        // The direction the last segment came in by, the first went out by.
        let mut prev: Option<(f64, f64)> = None;
        let mut first: Option<(f64, f64)> = None;
        for c in crate::document::fixed::at(&self.vcmds, cmd0..n1) {
            let pts: &[(f64, f64)] = match c.verb {
                V_MOVE => {
                    (at, start, prev, first) = (c.p[0], c.p[0], None, None);
                    continue;
                }
                V_LINE => crate::document::fixed::at(&c.p, ..1),
                V_QUAD => crate::document::fixed::at(&c.p, ..2),
                V_CUBIC => crate::document::fixed::at(&c.p, ..3),
                _ => core::slice::from_ref(&start),
            };
            let end = pts[pts.len() - 1];
            let out = pts
                .iter()
                .find(|&&q| q != at)
                .map(|&q| (q.0 - at.0, q.1 - at.1));
            let inn = pts
                .iter()
                .rev()
                .chain(core::iter::once(&at))
                .find(|&&q| q != end)
                .map(|&q| (end.0 - q.0, end.1 - q.1));
            if let (Some(o), Some(i)) = (out, inn) {
                if prev.is_some_and(|p| back(p, o)) {
                    return true;
                }
                first = first.or(Some(o));
                prev = Some(i);
            }
            at = end;
            if c.verb == V_CLOSE {
                if let (Some(p), Some(f)) = (prev, first) {
                    if back(p, f) {
                        return true;
                    }
                }
                (prev, first) = (None, None);
            }
        }
        false
    }

    /// The part `t0..t1` of cubic `b` as the next command of an open run:
    /// a line to its end where it is no curve or has no length.
    fn dash_piece(&mut self, b: [(f64, f64); 4], t0: f64, t1: f64, curve: bool) {
        if !curve || t1 <= t0 {
            self.push_vcmd(V_LINE, [cubic_at(b, t1); 3]);
            return;
        }
        // Split at t1, then the first part at t0 / t1.
        let [a, b1, c1, d1, ..] = split_cubic(b, t1);
        let [_, _, _, _, b2, c2, d2] = split_cubic([a, b1, c1, d1], t0 / t1);
        self.push_vcmd(V_CUBIC, [b2, c2, d2]);
    }

    fn push_vcmd(&mut self, verb: u8, p: [(f64, f64); 3]) {
        if self.nvcmd >= MAX_VCMDS {
            self.full = true;
            return;
        }
        self.vcmds[self.nvcmd] = VCmd { verb, p };
        self.nvcmd += 1;
    }

    /// The length of the commands from `cmd0` (path units), curves by 32
    /// chords each.
    fn path_len(&self, cmd0: usize) -> f64 {
        let (mut at, mut start, mut sum) = ((0.0, 0.0), (0.0, 0.0), 0.0);
        let d = |a: (f64, f64), b: (f64, f64)| hypot(b.0 - a.0, b.1 - a.1);
        for c in crate::document::fixed::at(&self.vcmds, cmd0..self.nvcmd) {
            let end = match c.verb {
                V_MOVE => {
                    start = c.p[0];
                    c.p[0]
                }
                V_LINE => {
                    sum += d(at, c.p[0]);
                    c.p[0]
                }
                V_CLOSE => {
                    sum += d(at, start);
                    start
                }
                _ => {
                    let quad = c.verb == V_QUAD;
                    let e = if quad { c.p[1] } else { c.p[2] };
                    let mut prev = at;
                    for i in 1..=32 {
                        let t = i as f64 / 32.0;
                        let u = 1.0 - t;
                        let q = if quad {
                            (
                                u * u * at.0 + 2.0 * u * t * c.p[0].0 + t * t * e.0,
                                u * u * at.1 + 2.0 * u * t * c.p[0].1 + t * t * e.1,
                            )
                        } else {
                            (
                                u * u * u * at.0
                                    + 3.0 * u * u * t * c.p[0].0
                                    + 3.0 * u * t * t * c.p[1].0
                                    + t * t * t * e.0,
                                u * u * u * at.1
                                    + 3.0 * u * u * t * c.p[0].1
                                    + 3.0 * u * t * t * c.p[1].1
                                    + t * t * t * e.1,
                            )
                        };
                        sum += d(prev, q);
                        prev = q;
                    }
                    e
                }
            };
            at = end;
        }
        sum
    }

    /// Keep the commands from `cmd0` as a shape, with its paint for the
    /// shape list (none: a path the program alone draws): its index.
    fn hold(
        &mut self,
        cmd0: usize,
        fill: Option<VPaint>,
        stroke: Option<VPaint>,
        st: &St,
        width: f64,
    ) -> u16 {
        if self.nvshapes >= MAX_VSHAPES {
            self.full = true;
            return 0;
        }
        self.vshapes[self.nvshapes] = VShape {
            cmd0: cmd0 as u32,
            ncmd: (self.nvcmd - cmd0) as u32,
            fill,
            evenodd: if self.clip_rules {
                st.clip_evenodd
            } else {
                st.evenodd
            },
            stroke: stroke.filter(|_| width > 0.0),
            width,
            join: st.join,
            cap: st.cap,
            miter: st.miter,
        };
        self.nvshapes += 1;
        (self.nvshapes - 1) as u16
    }

    /// A rectangle in the space `tf` maps to the viewport's, kept as a
    /// shape the program draws or clips with: its index.
    fn rect_path(&mut self, x: f64, y: f64, w: f64, h: f64, tf: &Tf) -> u16 {
        let vtf = self.vtf;
        self.vtf = *tf;
        let cmd0 = self.nvcmd;
        self.vcmd(V_MOVE, &[(x, y)]);
        self.vcmd(V_LINE, &[(x + w, y)]);
        self.vcmd(V_LINE, &[(x + w, y + h)]);
        self.vcmd(V_LINE, &[(x, y + h)]);
        self.vcmd(V_CLOSE, &[]);
        self.vtf = vtf;
        self.hold(cmd0, None, None, &ST0, 0.0)
    }

    // --- The program ----------------------------------------------------------

    /// One record: its kind, flags and payload.
    fn put(&mut self, kind: u8, flags: u8, body: &[u8]) {
        let n = 4 + body.len();
        if self.nprog + n > MAX_PROG {
            self.full = true;
            return;
        }
        self.ops |= match kind {
            vd::KIND_TRANSLATE => vd::OP_TRANSLATE,
            vd::KIND_ALPHA => vd::OP_ALPHA,
            vd::KIND_TRANSFORM => vd::OP_TRANSFORM,
            // Under the session's transform, a clip rectangle is a path.
            vd::KIND_CLIP_RECT => vd::OP_CLIP_RECT | vd::OP_CLIP_PATH,
            vd::KIND_CLIP_PATH => vd::OP_CLIP_PATH,
            vd::KIND_LAYER_BEGIN if (*crate::document::fixed::at(body, 18)) == vd::LAYER_GROUP => {
                vd::OP_LAYER
            }
            vd::KIND_LAYER_BEGIN => vd::OP_LAYER | vd::OP_MASK,
            vd::KIND_PAINT if (*crate::document::fixed::at(body, 0)) == vd::PAINT_RADIAL => {
                vd::OP_GRADIENT_RADIAL
            }
            vd::KIND_PAINT => vd::OP_GRADIENT_LINEAR,
            vd::KIND_STROKE_PATH_DASHED => vd::OP_DASH | vd::OP_STROKE_PATH,
            vd::KIND_FILL_PATH => vd::OP_FILL_PATH,
            vd::KIND_STROKE_PATH => vd::OP_STROKE_PATH,
            _ => 0,
        };
        // SAVE levels, a group's among them: the session's two (its clip
        // and its transform) and the program's within the stream's.
        match kind {
            vd::KIND_SAVE | vd::KIND_LAYER_BEGIN => {
                if self.depth >= MAX_SAVES {
                    self.full = true;
                    return;
                }
                let group = if kind == vd::KIND_LAYER_BEGIN {
                    1 + body[18]
                } else {
                    0
                };
                self.lv[self.depth] = (self.live[2], group);
                self.moving &= !(1 << self.depth);
                self.depth += 1;
                self.live[0] += (group != 0) as u8;
                self.live[1] += (group > 1) as u8;
            }
            vd::KIND_RESTORE | vd::KIND_LAYER_END if self.depth > 0 => {
                self.depth -= 1;
                let (clips, group) = *crate::document::fixed::at(&self.lv[..], self.depth);
                self.live[2] = clips;
                self.live[0] -= (group != 0) as u8;
                self.live[1] -= (group > 1) as u8;
            }
            vd::KIND_CLIP_PATH | vd::KIND_CLIP_RECT => {
                // Past `MAX_CLIPS` live (viewport rectangles among them),
                // the session could not draw the program (`fits`): it is
                // refused, never sent to draw blank.
                if self.vec && self.live[2] as usize >= MAX_CLIPS {
                    self.full = true;
                    return;
                }
                self.live[2] = self.live[2].saturating_add(1)
            }
            _ => {}
        }
        let now = [self.depth as u8, self.live[0], self.live[1], self.live[2]];
        for (p, n) in self.peak.iter_mut().zip(now) {
            *p = (*p).max(n);
        }
        let o = self.nprog;
        self.prog[o] = kind;
        self.prog[o + 1] = flags;
        crate::document::fixed::put(&mut self.prog, o + 2, &(body.len() as u16).to_le_bytes());
        crate::document::fixed::put(&mut self.prog, o + 4, body);
        self.nprog += n;
    }

    /// `tf` as a record's transform at `out[at..at + 24]`; a transform past
    /// the contract's range leaves the picture to its baked variants.
    fn put_tf(&mut self, out: &mut [u8], at: usize, tf: &Tf) {
        let lin = |v: f64| v * vd::MATRIX_ONE as f64;
        for (k, v) in [lin(tf.a), lin(tf.b), lin(tf.c), lin(tf.d), tf.e, tf.f]
            .into_iter()
            .enumerate()
        {
            let lim = if k < 4 {
                vd::MATRIX_MAX as f64
            } else {
                vd::PLACE_MAX as f64
            };
            if v.is_nan() || abs(v) > lim {
                self.vec_fail = true;
            }
            put_i32(out, at + 4 * k, round(v.max(-lim).min(lim)));
        }
    }

    /// A shape's fill or stroke record (`d`), painted `colour` with
    /// `flags` (the current colour, the paint).
    fn draw_rec(&mut self, d: &Draw, st: &St, flags: u8, colour: [u8; 4]) {
        let mut b = [0u8; 48 + 4 * vd::DASH_MAX];
        put16(&mut b, 0, d.id);
        crate::document::fixed::put(&mut b, 4, &colour);
        self.put_tf(&mut b, 8, &d.tf);
        if !d.stroke {
            b[2] = d.rule;
            self.put(
                vd::KIND_FILL_PATH,
                flags,
                crate::document::fixed::at(&b, ..32),
            );
            return;
        }
        let width = round(d.width).clamp(0, vd::STROKE_WIDTH_MAX);
        if width == 0 {
            return;
        }
        b[2] = st.join;
        b[3] = st.cap;
        put_i32(&mut b, 32, width);
        let miter = round(st.miter * 256.0).clamp(vd::MITER_MIN as i32, vd::MITER_MAX as i32);
        put16(&mut b, 36, miter as u16);
        match d.dash {
            None => self.put(
                vd::KIND_STROKE_PATH,
                flags,
                crate::document::fixed::at(&b, ..40),
            ),
            Some(ref dash) => {
                put_i32(&mut b, 40, dash.off);
                put16(&mut b, 44, dash.n as u16);
                for (j, &l) in dash.len[..dash.n].iter().enumerate() {
                    put_i32(&mut b, 48 + 4 * j, l);
                }
                self.put(
                    vd::KIND_STROKE_PATH_DASHED,
                    flags,
                    crate::document::fixed::at(&b, ..48 + 4 * dash.n),
                );
            }
        }
    }

    /// Paint `d` with `p` at opacity `op`: a colour, `currentColor`, or
    /// what a `url(...)` names (a gradient, a pattern, its fallback).
    #[allow(
        clippy::too_many_arguments,
        reason = "a paint and what it is drawn on: style, box, viewport, place, colour, shape"
    )]
    fn paint(
        &mut self,
        s: &Src,
        p: Paint,
        op: f64,
        st: &St,
        bb: &[f64; 4],
        pct: (f64, f64),
        at: usize,
        color: [u8; 4],
        d: &Draw,
    ) -> Result<(), Fail> {
        let lin = |c: [u8; 4]| c[3] == 255 && !matches!(p, Paint::Url(_));
        match p {
            Paint::None | Paint::Context(_) => Ok(()),
            _ if self.lin_lum => match self.resolve(p, op, st.color) {
                Some(c) if lin(c) => {
                    self.draw_rec(d, st, 0, lin_grey(c));
                    Ok(())
                }
                _ => {
                    self.vec_final = true;
                    fail(at, LIN_MASK)
                }
            },
            Paint::Rgba(_) | Paint::Current => {
                if let Some(c) = self.resolve(p, op, st.color) {
                    if p == Paint::Current && op >= 1.0 && !st.own_color {
                        self.draw_rec(d, st, vd::FLAG_CURRENT_COLOR, [0; 4]);
                    } else {
                        self.draw_rec(d, st, 0, c);
                    }
                }
                Ok(())
            }
            Paint::Url(r) => match self.server(s, r, bb, pct, at, color)? {
                Srv::None => Ok(()),
                Srv::Colour(q) => self.paint(s, q, op, st, bb, pct, at, color, d),
                Srv::Paint => {
                    let a = round(op * 255.0).clamp(0, 255) as u8;
                    if a > 0 {
                        self.draw_rec(d, st, vd::FLAG_PAINT, [0, 0, 0, a]);
                    }
                    Ok(())
                }
                Srv::Pattern(el) => self.pattern(s, el, d, st, op, bb, pct, at, color),
            },
        }
    }

    /// What paint `url(...)` (with any fallback) `r` is, for a shape whose
    /// box is `bb`: a gradient's PAINT is written here.
    fn server(
        &mut self,
        s: &Src,
        r: Raw,
        bb: &[f64; 4],
        pct: (f64, f64),
        at: usize,
        color: [u8; 4],
    ) -> Result<Srv, Fail> {
        let Some((href, rest)) = url_ref(at_raw(s.mem, r)) else {
            return fail(at, msg!(b"an SVG paint Prism does not read"));
        };
        // SVG 2 §13.2: the fallback where the reference is not a paint
        // server; none where there is no fallback.
        let fallback = if rest.is_empty() || eq_ci(rest, b"none") {
            Srv::None
        } else if eq_ci(rest, b"currentcolor") {
            Srv::Colour(Paint::Current)
        } else {
            match colour(rest) {
                Some(c) => Srv::Colour(Paint::Rgba(c)),
                None => return fail(at, msg!(b"an SVG colour Prism does not read")),
            }
        };
        let Some(el) = Self::lookup(s, href, self.doc, at)? else {
            return Ok(fallback);
        };
        let t = tag_at(s.mem, el.1)?;
        let pattern = eq_ci(t.name, b"pattern");
        if !pattern && !eq_ci(t.name, b"linearGradient") && !eq_ci(t.name, b"radialGradient") {
            return Ok(fallback);
        }
        // A transform that cannot be inverted: the fallback (the reference browser).
        let name: &[u8] = if pattern {
            b"patternTransform"
        } else {
            b"gradientTransform"
        };
        if Self::chained(s, el, name)?.is_some_and(|(g, at)| {
            transform(g, at).is_ok_and(|m| abs(m.a * m.d - m.b * m.c) < 1e-12)
        }) {
            return Ok(fallback);
        }
        // The reference browser turns the server's transform about its `transform-origin`.
        let mut own = Own {
            opacity: 1.0,
            tf: ID,
            display_none: false,
            overflow_visible: false,
            origin: None,
            clip: (0, 0),
            mask: (0, 0),
        };
        let mut sst = ST0;
        style(
            crate::document::fixed::at(&self.hits, ..self.nhits),
            s.mem,
            &t,
            &mut sst,
            &mut own,
            0,
        )?;
        if own.origin.is_some() {
            return fail(
                t.at,
                msg!(b"a `transform-origin` on a gradient or pattern is not drawn by Prism yet"),
            );
        }
        // In the box's units with no box to map onto: the fallback
        // (the reference browser), else nothing.
        let units = |n: &[u8], want: &[u8]| -> Result<bool, Fail> {
            Ok(Self::chained(s, el, n)?.is_some_and(|(u, _)| eq_ci(trim(u), want)))
        };
        let boxed = bb[2] - bb[0] > 0.0 && bb[3] - bb[1] > 0.0;
        if pattern {
            let user = units(b"patternUnits", b"userSpaceOnUse")?
                && !units(b"patternContentUnits", b"objectBoundingBox")?;
            if !(user || boxed) {
                return Ok(fallback);
            }
            return Ok(Srv::Pattern(el));
        }
        if !(units(b"gradientUnits", b"userSpaceOnUse")? || boxed) {
            return Ok(fallback);
        }
        self.gradient(s, el, bb, pct, at, color)
    }

    /// Attribute `name` of paint server `el`, else of the servers its
    /// `href`s name (an empty one is not given); where it is.
    fn chained<'a>(s: &Src<'a>, el: El, name: &[u8]) -> Result<Option<(&'a [u8], usize)>, Fail> {
        let mut cur = el;
        for hop in 0..MAX_CHAIN {
            let t = tag_at(s.mem, cur.1)?;
            if let Some(v) = attr(t.attrs, name).filter(|v| !trim(v).is_empty()) {
                return Ok(Some((v, t.at)));
            }
            let Some(h) = attr(t.attrs, b"href").or_else(|| attr(t.attrs, b"xlink:href")) else {
                break;
            };
            match Self::lookup(s, h, cur.3, t.at)? {
                Some(n) if n.1 != el.1 && hop + 1 < MAX_CHAIN => cur = n,
                _ => break,
            }
        }
        Ok(None)
    }

    /// The gradient `el` (with what its `href`s lend it: SVG 2 §14.2.4) as
    /// the paint state's PAINT, for a shape whose box is `bb`; a colour
    /// where it paints one.
    fn gradient(
        &mut self,
        s: &Src,
        el: El,
        bb: &[f64; 4],
        pct: (f64, f64),
        at: usize,
        color: [u8; 4],
    ) -> Result<Srv, Fail> {
        let radial = eq_ci(tag_at(s.mem, el.1)?.name, b"radialGradient");
        // One string, not a table of them (a module holds no pointers).
        let names: &[u8] = if radial {
            b"cx,cy,r,fx,fy,fr"
        } else {
            b"x1,y1,x2,y2"
        };
        let mut user: Option<bool> = None;
        let mut gt: Option<Tf> = None;
        let mut spread: Option<u8> = None;
        let mut v: [Option<&[u8]>; 6] = [None; 6];
        let mut stops: Option<El> = None;
        let mut cur = el;
        for hop in 0..MAX_CHAIN {
            let t = tag_at(s.mem, cur.1)?;
            let lin = eq_ci(t.name, b"linearGradient");
            if !lin && !eq_ci(t.name, b"radialGradient") {
                break;
            }
            if user.is_none() {
                user = attr(t.attrs, b"gradientUnits").and_then(|u| {
                    let u = trim(u);
                    if eq_ci(u, b"userSpaceOnUse") {
                        Some(true)
                    } else {
                        eq_ci(u, b"objectBoundingBox").then_some(false)
                    }
                });
            }
            if gt.is_none() {
                if let Some(g) = attr(t.attrs, b"gradientTransform").filter(|g| !trim(g).is_empty())
                {
                    gt = Some(transform(g, t.at)?);
                }
            }
            if spread.is_none() {
                spread = attr(t.attrs, b"spreadMethod").and_then(|m| {
                    let m = trim(m);
                    if eq_ci(m, b"reflect") {
                        Some(vd::EXTEND_REFLECT)
                    } else if eq_ci(m, b"repeat") {
                        Some(vd::EXTEND_REPEAT)
                    } else {
                        eq_ci(m, b"pad").then_some(vd::EXTEND_PAD)
                    }
                });
            }
            if lin != radial {
                for (k, n) in names.split(|&c| c == b',').enumerate() {
                    if (*crate::document::fixed::at(&v[..], k)).is_none() {
                        v[k] = attr(t.attrs, n);
                    }
                }
            }
            if stops.is_none() {
                let mut any = false;
                children(s.mem, cur.1, cur.2, |u| {
                    any |= eq_ci(u.name, b"stop");
                    Ok(())
                })?;
                if any {
                    stops = Some(cur);
                }
            }
            let Some(h) = attr(t.attrs, b"href").or_else(|| attr(t.attrs, b"xlink:href")) else {
                break;
            };
            match Self::lookup(s, h, cur.3, t.at)? {
                Some(n) if n.1 != el.1 && hop + 1 < MAX_CHAIN => cur = n,
                _ => break,
            }
        }
        let user = user == Some(true);
        let (bw, bh) = (bb[2] - bb[0], bb[3] - bb[1]);
        if !user && (bw.is_nan() || bh.is_nan() || bw <= 0.0 || bh <= 0.0) {
            // No box to map onto: nothing is painted.
            return Ok(Srv::None);
        }
        let diag = sqrt((pct.0 * pct.0 + pct.1 * pct.1) / 2.0);
        let (pw, ph, pd) = if user {
            (pct.0, pct.1, diag)
        } else {
            (1.0, 1.0, 1.0)
        };
        let num = |k: usize, dflt: f64, of: f64| -> Result<f64, Fail> {
            match v[k] {
                None => Ok(dflt),
                Some(x) => match length(x, of) {
                    Some(n) => Ok(n),
                    None => fail(
                        at,
                        msg!(b"a gradient's coordinates are numbers, lengths or percentages"),
                    ),
                },
            }
        };
        let mut g = [0.0f64; 6];
        let mut lift = 0.0;
        if radial {
            let (cx, cy) = (num(0, 0.5 * pw, pw)?, num(1, 0.5 * ph, ph)?);
            // A negative radius is an error: the default (the reference browser).
            let r = num(2, 0.5 * pd, pd)?;
            let r = if r < 0.0 { 0.5 * pd } else { r };
            let (fx, fy) = (num(3, cx, pw)?, num(4, cy, ph)?);
            let fr = num(5, 0.0, pd)?;
            if fr < 0.0 {
                return Ok(Srv::None);
            }
            // The reference browser moves a focal point on or past the end circle just
            // inside it, where the renderer's cone is not exact.
            if hypot(fx - cx, fy - cy) > (r - 1.0 / 128.0).max(0.0) {
                return fail(
                    at,
                    msg!(b"a radial gradient whose focal point is on or outside its end circle is not drawn by Prism yet"),
                );
            }
            g = [fx, fy, fr, cx, cy, r];
            // Concentric, padded: a focal radius is the stops moved out
            // from it (`lift`), which the renderer draws as the reference browser does.
            if fx == cx
                && fy == cy
                && fr > 0.0
                && fr < r
                && spread.unwrap_or(vd::EXTEND_PAD) == vd::EXTEND_PAD
            {
                lift = fr / r;
                g[2] = 0.0;
            }
        } else {
            g[..4].copy_from_slice(&[
                num(0, 0.0, pw)?,
                num(1, 0.0, ph)?,
                num(2, pw, pw)?,
                num(3, 0.0, ph)?,
            ]);
        }
        // The stops, offsets clamped and never decreasing.
        let mut sb = [0u8; MAX_STOPS * vd::PAINT_STOP];
        let mut n = 0usize;
        let mut last = (0.0f64, [0u8; 4]);
        let mut first = 0i32;
        if let Some(se) = stops {
            // `currentColor` in a stop is the `color` where the stop is
            // (its gradient's ancestors, the gradient, the stop).
            let mut cs = self.inherited(s, se, color)?;
            let mut own = Own {
                opacity: 1.0,
                tf: ID,
                display_none: false,
                overflow_visible: false,
                origin: None,
                clip: (0, 0),
                mask: (0, 0),
            };
            let t = tag_at(s.mem, se.1)?;
            let _ = style(
                crate::document::fixed::at(&self.hits, ..self.nhits),
                s.mem,
                &t,
                &mut cs,
                &mut own,
                0,
            );
            children(s.mem, se.1, se.2, |u| {
                if !eq_ci(u.name, b"stop") {
                    return Ok(());
                }
                if n >= MAX_STOPS {
                    return fail(
                        u.at,
                        msg!(b"a gradient with more stops than Prism holds (32)"),
                    );
                }
                let mut off = prop_of(
                    crate::document::fixed::at(&self.hits, ..self.nhits),
                    s.mem,
                    u,
                    b"offset",
                )
                .map_or(0.0, |o| {
                    let mut i = 0;
                    let o = trim(o);
                    // A number or a percentage, else 0 (the reference browser).
                    match number(o, &mut i) {
                        Some(x) if o.get(i).copied() == Some(b'%') && i + 1 == o.len() => x / 100.0,
                        Some(x) if i == o.len() => x,
                        _ => 0.0,
                    }
                });
                off = (lift + off.clamp(0.0, 1.0) * (1.0 - lift)).max(last.0);
                let mut c = match prop_of(
                    crate::document::fixed::at(&self.hits, ..self.nhits),
                    s.mem,
                    u,
                    b"stop-color",
                )
                .map(trim)
                {
                    None => [0, 0, 0, 255],
                    Some(v) if eq_ci(v, b"currentcolor") => {
                        let mut st = cs;
                        let _ = style(
                            crate::document::fixed::at(&self.hits, ..self.nhits),
                            s.mem,
                            u,
                            &mut st,
                            &mut own,
                            0,
                        );
                        st.color
                    }
                    Some(v) => colour(v).unwrap_or([0, 0, 0, 255]),
                };
                if let Some(o) = prop_of(
                    crate::document::fixed::at(&self.hits, ..self.nhits),
                    s.mem,
                    u,
                    b"stop-opacity",
                ) {
                    let mut i = 0;
                    let o = trim(o);
                    let a = match number(o, &mut i) {
                        Some(x) if o.get(i).copied() == Some(b'%') => x / 100.0,
                        Some(x) => x,
                        None => 1.0,
                    };
                    c[3] = round(c[3] as f64 * a.clamp(0.0, 1.0)) as u8;
                }
                let at = n * vd::PAINT_STOP;
                // Stops at the first's offset just after it, so the pad
                // before it takes the first stop's colour (the reference browser), not
                // the last of them (the renderer's STOPS rule).
                let mut q = round(off * 65536.0);
                if n > 0 && q <= first {
                    q = first + 1;
                } else if n == 0 {
                    first = q;
                }
                put_i32(&mut sb, at, q);
                crate::document::fixed::put(&mut sb, at + 8, &c);
                last = (off, c);
                n += 1;
                Ok(())
            })?;
        }
        if n == 0 {
            return Ok(Srv::None);
        }
        let flat = if radial {
            g[5] <= 0.0
        } else {
            g[0] == g[2] && g[1] == g[3]
        };
        if n == 1 || flat {
            return Ok(Srv::Colour(Paint::Rgba(last.1)));
        }
        // Paint space onto the path's: the gradient's units onto user
        // space, then the path's; scaled so its coordinates keep their
        // precision as fx.
        let b = if user {
            ID
        } else {
            Tf {
                a: bw,
                d: bh,
                e: bb[0],
                f: bb[1],
                ..ID
            }
        };
        let l = self.vtf.then(b).then(gt.unwrap_or(ID));
        let k = abs(l.a).max(abs(l.b)).max(abs(l.c)).max(abs(l.d));
        if k.is_nan() || k <= 1e-12 {
            return Ok(Srv::None);
        }
        let p = l.then(Tf {
            a: 1.0 / k,
            d: 1.0 / k,
            ..ID
        });
        let mut body = [0u8; vd::PAINT_FIXED + MAX_STOPS * vd::PAINT_STOP];
        body[0] = if radial {
            vd::PAINT_RADIAL
        } else {
            vd::PAINT_LINEAR
        };
        body[1] = spread.unwrap_or(vd::EXTEND_PAD);
        body[3] = n as u8;
        self.put_tf(&mut body, 4, &p);
        for (j, q) in g[..if radial { 6 } else { 4 }].iter().enumerate() {
            let q = q * k;
            if q.is_nan() || abs(q) >= vd::PATH_COORD_MAX as f64 {
                return fail(
                    at,
                    msg!(b"a gradient Prism cannot place (its coordinates are too large)"),
                );
            }
            put_i32(&mut body, 28 + 4 * j, round(q));
        }
        let len = vd::PAINT_FIXED + n * vd::PAINT_STOP;
        crate::document::fixed::put(
            &mut body,
            vd::PAINT_FIXED,
            crate::document::fixed::at(&sb, ..n * vd::PAINT_STOP),
        );
        self.put(vd::KIND_PAINT, 0, crate::document::fixed::at(&body, ..len));
        Ok(Srv::Paint)
    }

    /// Fill `d`'s path with the pattern `el` (SVG 2 §14.3): clipped to the
    /// path, its content drawn once per tile over the shape's box, each
    /// tile clipped to its rectangle.
    #[allow(
        clippy::too_many_arguments,
        reason = "a pattern and what it fills: shape, opacity, box, viewport, place, colour"
    )]
    fn pattern(
        &mut self,
        s: &Src,
        el: El,
        d: &Draw,
        st: &St,
        op: f64,
        bb: &[f64; 4],
        pct: (f64, f64),
        at: usize,
        color: [u8; 4],
    ) -> Result<(), Fail> {
        // Attributes, nearest first, and the first in the chain with
        // content.
        let names: &[u8] =
            b"patternUnits,patternContentUnits,patternTransform,x,y,width,height,viewBox,preserveAspectRatio";
        let mut v: [Option<(&[u8], usize)>; 9] = [None; 9];
        let mut content: Option<El> = None;
        let mut cur = el;
        for hop in 0..MAX_CHAIN {
            let t = tag_at(s.mem, cur.1)?;
            if !eq_ci(t.name, b"pattern") {
                break;
            }
            for (k, n) in names.split(|&c| c == b',').enumerate() {
                if (*crate::document::fixed::at(&v[..], k)).is_none() {
                    // An empty attribute is not given (it lets the chain
                    // lend one).
                    v[k] = attr(t.attrs, n)
                        .filter(|x| !trim(x).is_empty())
                        .map(|x| (x, t.at));
                }
            }
            if content.is_none() {
                let mut any = false;
                children(s.mem, cur.1, cur.2, |_| {
                    any = true;
                    Ok(())
                })?;
                if any {
                    content = Some(cur);
                }
            }
            let Some(h) = attr(t.attrs, b"href").or_else(|| attr(t.attrs, b"xlink:href")) else {
                break;
            };
            match Self::lookup(s, h, cur.3, t.at)? {
                Some(n) if n.1 != el.1 && hop + 1 < MAX_CHAIN => cur = n,
                _ => break,
            }
        }
        let is = |k: usize, want: &[u8]| v[k].is_some_and(|(x, _)| eq_ci(trim(x), want));
        let user = is(0, b"userSpaceOnUse");
        let content_box = is(1, b"objectBoundingBox");
        let (bw, bh) = (bb[2] - bb[0], bb[3] - bb[1]);
        if (!user || content_box) && !(bw > 0.0 && bh > 0.0) {
            return Ok(());
        }
        let len = |k: usize, of: f64| -> Result<f64, Fail> {
            match v[k] {
                None => Ok(0.0),
                Some((x, _)) => match length(x, if user { of } else { 1.0 }) {
                    Some(n) => Ok(n),
                    None => fail(
                        at,
                        msg!(b"a pattern's place and size are numbers, lengths or percentages"),
                    ),
                },
            }
        };
        let (mut x, mut y) = (len(3, pct.0)?, len(4, pct.1)?);
        let (mut w, mut h) = (len(5, pct.0)?, len(6, pct.1)?);
        if !user {
            x = bb[0] + x * bw;
            y = bb[1] + y * bh;
            w *= bw;
            h *= bh;
        }
        let Some(content) = content.filter(|_| w > 0.0 && h > 0.0) else {
            return Ok(());
        };
        // A pattern drawn inside its own tile paints a clear tile there.
        let using = crate::document::fixed::at(&self.pat_using, ..self.in_pattern);
        #[allow(
            clippy::manual_contains,
            reason = "`contains` links `memchr`, absent at opt z: a pattern in its own tile"
        )]
        if using.iter().any(|&u| u == content.1 as u32) {
            return Ok(());
        }
        if self.in_pattern >= MAX_PATTERN_NEST {
            return fail(
                at,
                msg!(b"patterns one inside another's tile deeper than Prism holds (2)"),
            );
        }
        let pt = match v[2] {
            Some((g, gat)) => transform(g, gat)?,
            None => ID,
        };
        // The content's units in the tile.
        let ctf = match v[7] {
            Some((_, vat)) => {
                let t = tag_at(s.mem, vat)?;
                let (vb, align, slice) = viewport(t.attrs, t.at)?;
                match vb {
                    Some(vb) => match fit(vb, align, slice, w, h) {
                        Some(m) => m,
                        None => return Ok(()),
                    },
                    None => ID,
                }
            }
            _ if content_box => Tf { a: bw, d: bh, ..ID },
            _ => ID,
        };
        // The element's user space onto the viewport's, and the pattern's.
        let ctm = d.tf.then(self.vtf);
        let pspace = ctm.then(pt);
        // The tiles over the shape's box, in pattern space.
        let Some(pinv) = pt.inverse() else {
            return Ok(());
        };
        // A stroke's tiles cover its box grown by how far its pen
        // reaches past the outline (a miter, a square cap's corner).
        let pad = if d.stroke {
            let reach = if st.join == JOIN_MITER {
                st.miter.max(1.5)
            } else {
                1.5
            };
            st.width * 0.5 * reach
        } else {
            0.0
        };
        let (mut u0, mut v0, mut u1, mut v1) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
        for (px, py) in [
            (bb[0] - pad, bb[1] - pad),
            (bb[2] + pad, bb[1] - pad),
            (bb[0] - pad, bb[3] + pad),
            (bb[2] + pad, bb[3] + pad),
        ] {
            let (u, vv) = pinv.apply(px, py);
            u0 = u0.min(u);
            u1 = u1.max(u);
            v0 = v0.min(vv);
            v1 = v1.max(vv);
        }
        let (i0, i1) = (floor((u0 - x) / w), ceil((u1 - x) / w));
        let (j0, j1) = (floor((v0 - y) / h), ceil((v1 - y) / h));
        let tiles = (i1 - i0) * (j1 - j0);
        if tiles.is_nan() || tiles > MAX_TILES as f64 {
            return fail(
                at,
                msg!(b"a pattern of more tiles than Prism draws (1,024 over a shape)"),
            );
        }
        // The tile takes a clip path; a fill takes another for its shape
        // where one is left (`MAX_CLIPS` already leaves the session's),
        // else (in another pattern's tile) the mask a stroke takes.
        let masked = d.stroke || self.live_clips + 2 > MAX_CLIPS;
        if self.live_clips + 1 > MAX_CLIPS {
            return fail(
                at,
                msg!(b"clip paths one inside another deeper than Prism holds"),
            );
        }
        let mut ends = (0u8, 0u32);
        if masked {
            // Masked by the shape's coverage (the renderer's pen or
            // fill), in a group at the paint's opacity.
            self.group(vd::LAYER_MASK_ALPHA, 1.0, at)?;
            self.draw_rec(d, st, 0, [0, 0, 0, 255]);
            self.close_ends((1, END_GROUP));
            self.group(vd::LAYER_GROUP, op.min(1.0), at)?;
            push_end(&mut ends, END_MASKED);
        } else {
            // Clipped to the shape, in a group at the fill's opacity.
            self.clip_by(d.id, d.rule != 0, &d.tf, &mut ends);
            if op < 1.0 {
                self.group(vd::LAYER_GROUP, op, at)?;
                push_end(&mut ends, END_GROUP);
            }
        }
        let tile = self.rect_path(x, y, w, h, &pspace);
        let mut tb = [0u8; 28];
        put16(&mut tb, 0, tile);
        self.put_tf(&mut tb, 4, &ID);
        // The content, once, at the first tile, then copied to each; first
        // inside a tile's level and clip, so that what it holds live is
        // counted as each tile holds it.
        let ps = self.nprog;
        self.put(vd::KIND_SAVE, 0, &[]);
        self.put(vd::KIND_CLIP_PATH, 0, &tb);
        let p0 = self.nprog;
        let st = self.inherited(s, content, color)?;
        let top = self.top(st, pspace.then(Tf { e: x, f: y, ..ID }).then(ctf), pct);
        let saved = (self.mode, self.nclip, self.doc);
        self.mode = M_DRAW;
        self.nclip = 0;
        self.pat_using[self.in_pattern] = content.1 as u32;
        self.in_pattern += 1;
        // The tile's clip is live while its content draws.
        self.live_clips += 1;
        let r = self.run(s, content.1, content.2, content.3, top, color, false);
        self.live_clips -= 1;
        self.in_pattern -= 1;
        (self.mode, self.nclip, self.doc) = saved;
        r?;
        let n = self.nprog - p0;
        if n > MAX_TILE {
            return fail(
                at,
                msg!(b"a pattern whose content is larger than Prism draws"),
            );
        }
        crate::document::fixed::put(
            &mut self.tile,
            0,
            crate::document::fixed::at(&self.prog, p0..p0 + n),
        );
        self.put(vd::KIND_RESTORE, 0, &[]);
        self.nprog = ps;
        let mut i = i0;
        while i < i1 {
            let mut j = j0;
            while j < j1 {
                let (dx, dy) = (
                    pspace.a * i * w + pspace.c * j * h,
                    pspace.b * i * w + pspace.d * j * h,
                );
                let mut b = [0u8; 8];
                put_i32(&mut b, 0, round(dx));
                put_i32(&mut b, 4, round(dy));
                self.put(vd::KIND_SAVE, 0, &[]);
                self.put(vd::KIND_TRANSLATE, 0, &b);
                self.put(vd::KIND_CLIP_PATH, 0, &tb);
                if self.nprog + n > MAX_PROG {
                    self.full = true;
                    return Ok(());
                }
                crate::document::fixed::put(
                    &mut self.prog,
                    self.nprog,
                    crate::document::fixed::at(&self.tile, ..n),
                );
                self.nprog += n;
                self.put(vd::KIND_RESTORE, 0, &[]);
                j += 1.0;
            }
            i += 1.0;
        }
        self.close_ends(ends);
        Ok(())
    }

    /// A parent frame for what a clip, mask or pattern draws.
    fn top(&self, st: St, ctm: Tf, pct: (f64, f64)) -> Frame {
        Frame {
            st,
            ctm,
            layer: None,
            hidden: false,
            inert: false,
            pct,
            using: None,
            clips: false,
            switch: SW_NONE,
            alpha: false,
            ends: 0,
            end_bits: 0,
        }
    }

    /// An element's `clip-path` and `mask` (`fx`), in its user space
    /// `ctm`, its box `bb` where it is a shape: what they open is added to
    /// `ends`. False where nothing of it is left to draw.
    #[allow(
        clippy::too_many_arguments,
        reason = "the element's clip and mask, transform, box, viewport, place and colour, and what closes them"
    )]
    fn effects(
        &mut self,
        s: &Src,
        fx: (Raw, Raw),
        ctm: Tf,
        bb: Option<[f64; 4]>,
        pct: (f64, f64),
        at: usize,
        color: [u8; 4],
        ends: &mut (u8, u32),
    ) -> Result<bool, Fail> {
        if fx.0 .1 == 0 && fx.1 .1 == 0 {
            return Ok(true);
        }
        if !self.vec {
            return fail(at, PATHS_ONLY);
        }
        self.progged = true;
        let vtf = self.vtf;
        let mut out = fx.0 .1 == 0 || self.clip(s, fx.0, ctm, bb, pct, at, color, ends, 0)?;
        if out && fx.1 .1 > 0 {
            out = self.mask(s, fx.1, ctm, bb, pct, at, color, ends)?;
        }
        self.vtf = vtf;
        Ok(out)
    }

    /// Clip by the `<clipPath>` `r` names (CSS Masking §6): one shape as
    /// a clip path; more, their union, as an alpha mask of them filled.
    /// The clip path's own `clip-path` clips it first. False where it
    /// leaves nothing; a name matching no `clipPath` clips nothing.
    #[allow(
        clippy::too_many_arguments,
        reason = "a clip reference and the element it clips: transform, box, viewport, place, colour, what closes it, nesting"
    )]
    fn clip(
        &mut self,
        s: &Src,
        r: Raw,
        ctm: Tf,
        bb: Option<[f64; 4]>,
        pct: (f64, f64),
        at: usize,
        color: [u8; 4],
        ends: &mut (u8, u32),
        nest: usize,
    ) -> Result<bool, Fail> {
        if nest >= MAX_CHAIN {
            return fail(
                at,
                msg!(b"clip paths one inside another deeper than Prism holds"),
            );
        }
        let Some((href, _)) = url_ref(at_raw(s.mem, r)) else {
            return fail(at, msg!(b"a `clip-path` Prism does not read"));
        };
        let Some(el) = Self::lookup(s, href, self.doc, at)? else {
            return Ok(true);
        };
        let t = tag_at(s.mem, el.1)?;
        // A `<clipPath>` that is `display: none` clips nothing (the reference browser).
        if !eq_ci(t.name, b"clipPath")
            || prop_of(
                crate::document::fixed::at(&self.hits, ..self.nhits),
                s.mem,
                &t,
                b"display",
            )
            .is_some_and(|v| eq_ci(trim(v), b"none"))
        {
            return Ok(true);
        }
        let units_box =
            attr(t.attrs, b"clipPathUnits").is_some_and(|u| eq_ci(trim(u), b"objectBoundingBox"));
        let base = if units_box {
            let Some(b) = bb else {
                return fail(
                    at,
                    msg!(b"a clip path in `objectBoundingBox` units on a group is not drawn by Prism yet"),
                );
            };
            if !(b[2] > b[0] && b[3] > b[1]) {
                return Ok(false);
            }
            ctm.then(Tf {
                a: b[2] - b[0],
                d: b[3] - b[1],
                e: b[0],
                f: b[1],
                ..ID
            })
        } else {
            ctm
        };
        if let Some(own) = prop_of(
            crate::document::fixed::at(&self.hits, ..self.nhits),
            s.mem,
            &t,
            b"clip-path",
        )
        .filter(|v| !eq_ci(trim(v), b"none"))
        {
            if !self.clip(s, raw(own), ctm, bb, pct, at, color, ends, nest + 1)? {
                return Ok(false);
            }
        }
        let st = self.inherited(s, el, color)?;
        let top = self.top(st, base, if units_box { (1.0, 1.0) } else { pct });
        let saved = (self.mode, self.nclip, self.doc);
        self.mode = M_CLIP;
        self.nclip = 0;
        self.nkids = 0;
        let out = self.run(s, el.1, el.2, el.3, top, color, false);
        (self.mode, self.nclip, self.doc) = saved;
        out?;
        let n = self.nkids;
        if n == 0 {
            return Ok(false);
        }
        if n == 1 {
            let (id, eo, tf) = self.kids[0];
            self.clip_by(id, eo, &tf, ends);
            return Ok(true);
        }
        let kids = self.kids;
        self.group(vd::LAYER_MASK_ALPHA, 1.0, at)?;
        for &(id, eo, tf) in crate::document::fixed::at(&kids, ..n) {
            let d = Draw {
                id,
                tf,
                stroke: false,
                rule: eo as u8,
                width: 0.0,
                dash: None,
            };
            self.draw_rec(&d, &ST0, 0, [0, 0, 0, 255]);
        }
        self.close_ends((1, END_GROUP));
        self.group(vd::LAYER_GROUP, 1.0, at)?;
        push_end(ends, END_MASKED);
        Ok(true)
    }

    /// SAVE, then clip to shape `id` (rule even-odd `eo`, transform `tf`).
    fn clip_by(&mut self, id: u16, eo: bool, tf: &Tf, ends: &mut (u8, u32)) {
        if self.live_clips >= MAX_CLIPS {
            self.full = true;
            return;
        }
        let mut b = [0u8; 28];
        put16(&mut b, 0, id);
        b[2] = eo as u8;
        self.put_tf(&mut b, 4, tf);
        self.put(vd::KIND_SAVE, 0, &[]);
        self.put(vd::KIND_CLIP_PATH, 0, &b);
        self.live_clips += 1;
        push_end(ends, END_RESTORE | 1 << 2);
    }

    /// Mask by the `<mask>` `r` names (CSS Masking §7.2): its content, in
    /// its region, drawn into a luminance (or alpha, `mask-type`) mask
    /// over what follows. A name matching no `mask` masks nothing.
    #[allow(
        clippy::too_many_arguments,
        reason = "a mask reference and the element it masks: transform, box, viewport, place, colour, what closes it"
    )]
    fn mask(
        &mut self,
        s: &Src,
        r: Raw,
        ctm: Tf,
        bb: Option<[f64; 4]>,
        pct: (f64, f64),
        at: usize,
        color: [u8; 4],
        ends: &mut (u8, u32),
    ) -> Result<bool, Fail> {
        let Some((href, _)) = url_ref(at_raw(s.mem, r)) else {
            return fail(at, msg!(b"a `mask` Prism does not read"));
        };
        // A name matching no `<mask>` masks nothing (the reference browser).
        let Some(el) = Self::lookup(s, href, self.doc, at)? else {
            return Ok(true);
        };
        let t = tag_at(s.mem, el.1)?;
        if !eq_ci(t.name, b"mask") {
            return Ok(true);
        }
        if prop_of(
            crate::document::fixed::at(&self.hits, ..self.nhits),
            s.mem,
            &t,
            b"mask",
        )
        .is_some_and(|v| !eq_ci(trim(v), b"none"))
        {
            return fail(
                at,
                msg!(b"a `mask` on a `<mask>` is not drawn by Prism yet"),
            );
        }
        let is = |n: &[u8], want: &[u8]| attr(t.attrs, n).is_some_and(|u| eq_ci(trim(u), want));
        let user = is(b"maskUnits", b"userSpaceOnUse");
        let content_box = is(b"maskContentUnits", b"objectBoundingBox");
        let b = match bb {
            Some(b) => b,
            None if user && !content_box => [0.0; 4],
            None => {
                return fail(
                    at,
                    msg!(
                        b"a mask in `objectBoundingBox` units on a group is not drawn by Prism yet"
                    ),
                )
            }
        };
        let (bw, bh) = (b[2] - b[0], b[3] - b[1]);
        if (!user || content_box) && !(bw > 0.0 && bh > 0.0) {
            return Ok(false);
        }
        let len = |n: &[u8], dflt: f64, of: f64| -> Result<f64, Fail> {
            match attr(t.attrs, n) {
                None => Ok(dflt),
                Some(x) => match length(x, if user { of } else { 1.0 }) {
                    Some(v) => Ok(v),
                    None => fail(
                        at,
                        msg!(b"a mask's place and size are numbers, lengths or percentages"),
                    ),
                },
            }
        };
        let (fw, fh) = if user { pct } else { (1.0, 1.0) };
        let (mut x, mut y) = (len(b"x", -0.1 * fw, pct.0)?, len(b"y", -0.1 * fh, pct.1)?);
        let (mut w, mut h) = (
            len(b"width", 1.2 * fw, pct.0)?,
            len(b"height", 1.2 * fh, pct.1)?,
        );
        if !user {
            x = b[0] + x * bw;
            y = b[1] + y * bh;
            w *= bw;
            h *= bh;
        }
        if !(w > 0.0 && h > 0.0) {
            return Ok(false);
        }
        let kind = if prop_of(
            crate::document::fixed::at(&self.hits, ..self.nhits),
            s.mem,
            &t,
            b"mask-type",
        )
        .is_some_and(|m| eq_ci(trim(m), b"alpha"))
        {
            vd::LAYER_MASK_ALPHA
        } else {
            vd::LAYER_MASK_LUMINANCE
        };
        let (st, hidden) = self.ancestors(s, el, color)?;
        if self.box_mask
            && (hidden
                || prop_of(
                    crate::document::fixed::at(&self.hits, ..self.nhits),
                    s.mem,
                    &t,
                    b"display",
                )
                .is_some_and(|v| eq_ci(trim(v), b"none")))
        {
            return Ok(false);
        }
        // A CSS box's (`box_mask`): its content alone, drawn as the
        // picture, whose luminance or alpha (`box_alpha`) is the box's mask
        // layer; the box's mask layer holds no other mask.
        let boxed = self.box_mask;
        if self.box_inner {
            return fail(
                at,
                msg!(b"a mask inside the `<mask>` a CSS box's `mask-image` names is not drawn by Prism yet"),
            );
        }
        // The reference browser takes the luminance of one in `linearRGB` in linear
        // light (0x80 to 0.216): its content's colours as greys of that
        // luminance (`lin_grey`).
        let linear = prop_of(
            crate::document::fixed::at(&self.hits, ..self.nhits),
            s.mem,
            &t,
            b"color-interpolation",
        )
        .map(trim)
        .filter(|v| !eq_ci(v, b"inherit"))
        .map_or(st.linear, |v| eq_ci(v, b"linearrgb"));
        let lin = self.lin_lum;
        if boxed {
            self.box_alpha = kind == vd::LAYER_MASK_ALPHA;
            // Its region, where its content shows: the picture's whole
            // square but for one in px.
            self.box_clip = [f64::MIN, f64::MIN, f64::MAX, f64::MAX];
            if user {
                self.box_clip = bounds(&ctm, [x, y, x + w, y + h], 0.0);
            }
        } else {
            self.group(kind, 1.0, at)?;
        }
        let region = self.rect_path(x, y, w, h, &ctm);
        let mut inner = (0u8, 0u32);
        self.clip_by(region, false, &ID, &mut inner);
        let cctm = if content_box {
            ctm.then(Tf {
                a: bw,
                d: bh,
                e: b[0],
                f: b[1],
                ..ID
            })
        } else {
            ctm
        };
        let top = self.top(st, cctm, pct);
        let saved = (self.mode, self.nclip, self.doc);
        self.mode = M_DRAW;
        self.nclip = 0;
        (self.box_mask, self.box_inner) = (false, boxed);
        self.lin_lum = linear && kind == vd::LAYER_MASK_LUMINANCE;
        let out = self.run(s, el.1, el.2, el.3, top, color, false);
        (self.box_mask, self.box_inner, self.lin_lum) = (boxed, false, lin);
        (self.mode, self.nclip, self.doc) = saved;
        out?;
        self.close_ends(inner);
        if boxed {
            // What it masks (a white square) is not drawn.
            return Ok(false);
        }
        self.close_ends((1, END_GROUP));
        self.group(vd::LAYER_GROUP, 1.0, at)?;
        push_end(ends, END_MASKED);
        Ok(true)
    }

    /// Open a group (`kind`: a layer, or an alpha or luminance mask) at
    /// `alpha`, over the whole viewport and well past it (a pattern's
    /// tiles move what it draws).
    fn group(&mut self, kind: u8, alpha: f64, at: usize) -> Result<(), Fail> {
        if self.lin_lum {
            self.vec_final = true;
            return fail(at, LIN_MASK);
        }
        if kind != vd::LAYER_GROUP && self.css_layer {
            self.vec_final = true;
            return fail(
                at,
                msg!(b"a mask, or a clip path drawn as one, in an SVG file a `mask-image` draws is not drawn by Prism yet (the box's mask holds no other)"),
            );
        }
        if self.groups >= MAX_GROUPS || (kind != vd::LAYER_GROUP && self.masks >= MAX_MASKS) {
            return fail(
                at,
                msg!(b"groups (opacity, masks, clip paths of many shapes) one inside another deeper than Prism holds"),
            );
        }
        self.progged = true;
        let (vw, vh) = self.view;
        let mut b = [0u8; vd::LAYER_BEGIN_LEN];
        for (k, v) in [-vw, -vh, 3.0 * vw, 3.0 * vh].into_iter().enumerate() {
            put_i32(&mut b, 4 * k, round(v));
        }
        b[16] = round(alpha * 255.0).clamp(0, 255) as u8;
        b[18] = kind;
        self.put(vd::KIND_LAYER_BEGIN, 0, &b);
        self.groups += 1;
        if kind != vd::LAYER_GROUP {
            self.masks += 1;
        }
        Ok(())
    }

    /// Close what `ends` opened, last first.
    fn close_ends(&mut self, ends: (u8, u32)) {
        for k in (0..ends.0 as u32).rev() {
            let code = ends.1 >> (4 * k) & 15;
            match code & 3 {
                END_RESTORE => {
                    self.put(vd::KIND_RESTORE, 0, &[]);
                    self.live_clips = self.live_clips.saturating_sub((code >> 2) as usize);
                }
                c => {
                    self.put(vd::KIND_LAYER_END, 0, &[]);
                    self.groups = self.groups.saturating_sub(1);
                    if c == END_MASKED {
                        self.masks = self.masks.saturating_sub(1);
                    }
                }
            }
        }
    }

    /// The properties the element at `el` inherits: its ancestors'
    /// styles, from its document's root down (what a clip, mask or
    /// pattern draws inherits from where it is, not from what uses it).
    fn inherited(&self, s: &Src, el: El, color: [u8; 4]) -> Result<St, Fail> {
        Ok(self.ancestors(s, el, color)?.0)
    }

    /// `inherited`, and whether an ancestor is `display: none`.
    fn ancestors(&self, s: &Src, el: El, color: [u8; 4]) -> Result<(St, bool), Fail> {
        let mut path = [0usize; MAX_DEPTH];
        let mut n = 0usize;
        let mut i = el.0;
        while let Some(t) = next_tag(crate::document::fixed::at(s.mem, ..el.1), &mut i)? {
            if t.closing {
                n = n.saturating_sub(1);
            } else if !t.empty {
                if n < MAX_DEPTH {
                    path[n] = t.at;
                }
                n += 1;
            }
        }
        let mut st = ST0;
        st.color = color;
        let mut hidden = false;
        let mut own = Own {
            opacity: 1.0,
            tf: ID,
            display_none: false,
            overflow_visible: false,
            origin: None,
            clip: (0, 0),
            mask: (0, 0),
        };
        for &p in crate::document::fixed::at(&path[..], ..n.min(MAX_DEPTH)) {
            let mut j = p;
            if let Some(t) = next_tag(s.mem, &mut j)? {
                let hrefs = self.smil_ck & smil::CK_HREF != 0;
                let inh = match self.smil_ck {
                    0 => None,
                    _ => smil::inherited_at(s, el.3, el.2, &t, hrefs)?,
                };
                if let Some(a) = inh {
                    return fail(
                        a,
                        msg!(b"an SVG animation of an inherited paint property (fill, stroke, their opacities, visibility) reaching text, a `foreignObject`, a paint server, a marker, a mask or a clip path is not run by Prism yet"),
                    );
                }
                // An ancestor Prism would refuse styles nothing here.
                let _ = style(
                    crate::document::fixed::at(&self.hits, ..self.nhits),
                    s.mem,
                    &t,
                    &mut st,
                    &mut own,
                    0,
                );
                hidden |= own.display_none;
                own.display_none = false;
            }
        }
        Ok((st, hidden))
    }

    /// The stroke's dashes (`stroke-dasharray`, `stroke-dashoffset`), in
    /// path units (`k` a user unit's): none where it strokes solid.
    fn dashes(
        &self,
        s: &Src,
        st: &St,
        k: f64,
        pct: (f64, f64),
        at: usize,
    ) -> Result<Option<Dash>, Fail> {
        let v = trim(at_raw(s.mem, st.dash));
        if v.is_empty() {
            return Ok(None);
        }
        let diag = sqrt((pct.0 * pct.0 + pct.1 * pct.1) / 2.0);
        let mut d = Dash {
            off: 0,
            n: 0,
            len: crate::document::fixed::Arr([0; vd::DASH_MAX]),
        };
        let mut sum = 0.0;
        let mut vals = [0.0f64; vd::DASH_MAX];
        let mut n = 0;
        for item in v
            .split(|&c| c == b',' || is_ws(c))
            .filter(|x| !x.is_empty())
        {
            let Some(l) = length(item, diag) else {
                return fail(at, msg!(b"a `stroke-dasharray` Prism does not read"));
            };
            if l < 0.0 {
                // Invalid: the stroke is solid.
                return Ok(None);
            }
            if n >= vd::DASH_MAX / 2 {
                return fail(
                    at,
                    msg!(b"a `stroke-dasharray` longer than Prism draws (16)"),
                );
            }
            vals[n] = l;
            sum += l;
            n += 1;
        }
        if n == 0 || sum.is_nan() || sum <= 0.0 {
            return Ok(None);
        }
        // An odd list is repeated (SVG 2 §13.5.6).
        let m = if n % 2 == 1 { 2 * n } else { n };
        // No gaps: a solid stroke, joined (as the reference browser draws it).
        if !(1..m)
            .step_by(2)
            .any(|j| (*crate::document::fixed::at(&vals[..], j % n)) > 0.0)
        {
            return Ok(None);
        }
        for j in 0..m {
            d.len[j] = round((*crate::document::fixed::at(&vals[..], j % n)) * k);
        }
        d.n = m;
        let off = trim(at_raw(s.mem, st.dash_off));
        if !off.is_empty() {
            let Some(o) = length(off, diag) else {
                return fail(at, msg!(b"a `stroke-dashoffset` Prism does not read"));
            };
            d.off = round(o * k);
        }
        Ok(Some(d))
    }

    /// The element `h` (`#id`, or `file#id`) names, looked for from
    /// document `doc` (0 the picture's own and its HTML document's other
    /// SVGs, 1 the file): where the span holding it starts, its tag, the
    /// span's end, its document. `None` where nothing has the name.
    fn lookup(s: &Src, h: &[u8], doc: u8, at: usize) -> Result<Option<El>, Fail> {
        let h = trim(h);
        let (file, frag) = match h.iter().position(|&c| c == b'#') {
            Some(p) => (
                crate::document::fixed::at(h, ..p),
                crate::document::fixed::at(h, p + 1..),
            ),
            None => (h, &b""[..]),
        };
        if frag.is_empty() {
            return Ok(None);
        }
        let mut buf = [0u8; MAX_ID];
        let Some(n) = fragment(frag, &mut buf) else {
            return fail(
                at,
                msg!(b"an SVG reference names an `#id` longer than Prism holds (128 bytes)"),
            );
        };
        let id = crate::document::fixed::at(&buf, ..n);
        let found = |a: usize, b: usize, d: u8| -> Result<Option<El>, Fail> {
            Ok(find_id(s.mem, a, b, id)?.map(|at| (a, at, b, d)))
        };
        match (file.is_empty(), doc, s.file) {
            (true, 1, Some((_, a, b))) => found(a, b, 1),
            (true, _, _) if s.doc.is_empty() => found(s.at, s.end, 0),
            (true, _, _) => {
                for &(a, b) in s.doc {
                    if let Some(hit) = found(a, b, 0)? {
                        return Ok(Some(hit));
                    }
                }
                Ok(None)
            }
            (false, 0, Some((name, a, b))) if name == file => found(a, b, 1),
            (false, 0, Some(_)) => fail(
                at,
                msg!(b"a second SVG file named in one picture is not read by Prism yet (one file per `<svg>`)"),
            ),
            _ => fail(
                at,
                msg!(b"an SVG file naming another file is not read by Prism yet"),
            ),
        }
    }

    /// `context-fill` and `context-stroke` in `st` as the paints they
    /// take (`ctx`).
    fn context(&self, st: &mut St, at: usize) -> Result<(), Fail> {
        for k in 0..2 {
            let p = if k == 0 { st.fill } else { st.stroke };
            let Paint::Context(fill) = p else { continue };
            let p = match self.ctx {
                None if k == 0 => ST0.fill,
                None => ST0.stroke,
                Some((paints, ops)) => {
                    let c = paints[!fill as usize];
                    if matches!(c, Paint::Url(_)) || ops[!fill as usize] < 1.0 {
                        return fail(
                            at,
                            msg!(b"`context-fill` or `context-stroke` taking a paint server or an opacity is not drawn by Prism yet"),
                        );
                    }
                    c
                }
            };
            if k == 0 {
                st.fill = p;
            } else {
                st.stroke = p;
            }
        }
        Ok(())
    }

    fn resolve(&self, p: Paint, op: f64, current: [u8; 4]) -> Option<[u8; 4]> {
        let c = match p {
            Paint::None | Paint::Context(_) => return None,
            Paint::Rgba(c) => c,
            Paint::Current => current,
            // What a paint server paints is the program's.
            Paint::Url(_) => [0, 0, 0, 255],
        };
        let a = (c[3] as f64 * op + 0.5) as u32;
        if a == 0 {
            return None;
        }
        Some([c[0], c[1], c[2], a.min(255) as u8])
    }

    // --- Paths ---------------------------------------------------------------

    /// Record a command, its points mapped through the shape's transform.
    fn vcmd(&mut self, verb: u8, pts: &[(f64, f64)]) {
        if self.nvcmd >= MAX_VCMDS {
            self.full = true;
            return;
        }
        let mut c = VCmd {
            verb,
            ..VCmd::default()
        };
        for (k, &(x, y)) in pts.iter().enumerate().take(3) {
            c.p[k] = self.vtf.apply(x, y);
        }
        self.vcmds[self.nvcmd] = c;
        self.nvcmd += 1;
    }

    fn begin(&mut self, x: f64, y: f64) {
        if self.vec {
            self.vcmd(V_MOVE, &[(x, y)]);
        }
        if self.nsub >= MAX_SUBPATHS {
            self.full = true;
            return;
        }
        self.subs[self.nsub] = Sub {
            start: self.np as u32,
            len: 0,
            closed: false,
        };
        self.nsub += 1;
        self.point(x, y);
    }

    fn point(&mut self, x: f64, y: f64) {
        if self.nsub == 0 {
            return;
        }
        self.grow(x, y);
        if self.np >= MAX_PTS {
            self.full = true;
            return;
        }
        self.pts[self.np] = P { x, y };
        self.np += 1;
        self.subs[self.nsub - 1].len += 1;
    }

    fn line_to(&mut self, x: f64, y: f64) {
        if self.vec {
            self.vcmd(V_LINE, &[(x, y)]);
        }
        self.point(x, y);
    }

    fn close(&mut self) {
        if self.vec && self.nsub > 0 && !self.subs[self.nsub - 1].closed {
            self.vcmd(V_CLOSE, &[]);
        }
        if self.nsub > 0 {
            self.subs[self.nsub - 1].closed = true;
        }
    }

    /// The shape's box takes in `(x, y)`.
    fn grow(&mut self, x: f64, y: f64) {
        self.bb = [
            self.bb[0].min(x),
            self.bb[1].min(y),
            self.bb[2].max(x),
            self.bb[3].max(y),
        ];
    }

    /// The shape's box takes in a cubic's turning points.
    fn grow_cubic(&mut self, p0: (f64, f64), p1: (f64, f64), p2: (f64, f64), p3: (f64, f64)) {
        let at = |t: f64| {
            let u = 1.0 - t;
            let (a, b, c, d) = (u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t);
            (
                a * p0.0 + b * p1.0 + c * p2.0 + d * p3.0,
                a * p0.1 + b * p1.1 + c * p2.1 + d * p3.1,
            )
        };
        for (q0, q1, q2, q3) in [(p0.0, p1.0, p2.0, p3.0), (p0.1, p1.1, p2.1, p3.1)] {
            // The derivative over 3: a t² + b t + c.
            let a = -q0 + 3.0 * q1 - 3.0 * q2 + q3;
            let b = 2.0 * (q0 - 2.0 * q1 + q2);
            let c = q1 - q0;
            let mut ts = [-1.0f64; 2];
            if abs(a) < 1e-12 {
                if abs(b) > 1e-12 {
                    ts[0] = -c / b;
                }
            } else {
                let disc = b * b - 4.0 * a * c;
                if disc >= 0.0 {
                    let r = sqrt(disc);
                    ts = [(-b + r) / (2.0 * a), (-b - r) / (2.0 * a)];
                }
            }
            for t in ts {
                if t > 0.0 && t < 1.0 {
                    let (x, y) = at(t);
                    self.grow(x, y);
                }
            }
        }
    }

    fn last(&self) -> (f64, f64) {
        if self.np == 0 {
            return (0.0, 0.0);
        }
        let p = self.pts[self.np - 1];
        (p.x, p.y)
    }

    fn cubic(&mut self, p1: (f64, f64), p2: (f64, f64), p3: (f64, f64), tol: f64) {
        self.grow_cubic(self.last(), p1, p2, p3);
        if self.vec {
            self.vcmd(V_CUBIC, &[p1, p2, p3]);
            self.point(p3.0, p3.1);
            return;
        }
        let p0 = self.last();
        let dd = hypot(p0.0 - 2.0 * p1.0 + p2.0, p0.1 - 2.0 * p1.1 + p2.1)
            .max(hypot(p1.0 - 2.0 * p2.0 + p3.0, p1.1 - 2.0 * p2.1 + p3.1));
        let n = ceil(sqrt(0.75 * dd / tol)).clamp(1.0, 512.0) as usize;
        for k in 1..=n {
            let t = k as f64 / n as f64;
            let u = 1.0 - t;
            let (a, b, c, d) = (u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t);
            self.line_to(
                a * p0.0 + b * p1.0 + c * p2.0 + d * p3.0,
                a * p0.1 + b * p1.1 + c * p2.1 + d * p3.1,
            );
        }
    }

    fn quad(&mut self, p1: (f64, f64), p2: (f64, f64), tol: f64) {
        let p0 = self.last();
        // The curve's turning points, for the shape's box.
        for (a, b, c) in [(p0.0, p1.0, p2.0), (p0.1, p1.1, p2.1)] {
            let den = a - 2.0 * b + c;
            if abs(den) > 1e-12 {
                let t = (a - b) / den;
                if t > 0.0 && t < 1.0 {
                    let u = 1.0 - t;
                    self.grow(
                        u * u * p0.0 + 2.0 * u * t * p1.0 + t * t * p2.0,
                        u * u * p0.1 + 2.0 * u * t * p1.1 + t * t * p2.1,
                    );
                }
            }
        }
        if self.vec {
            self.vcmd(V_QUAD, &[p1, p2]);
            self.point(p2.0, p2.1);
            return;
        }
        let p0 = self.last();
        let dd = hypot(p0.0 - 2.0 * p1.0 + p2.0, p0.1 - 2.0 * p1.1 + p2.1);
        let n = ceil(sqrt(0.25 * dd / tol)).clamp(1.0, 512.0) as usize;
        for k in 1..=n {
            let t = k as f64 / n as f64;
            let u = 1.0 - t;
            self.line_to(
                u * u * p0.0 + 2.0 * u * t * p1.0 + t * t * p2.0,
                u * u * p0.1 + 2.0 * u * t * p1.1 + t * t * p2.1,
            );
        }
    }

    /// An elliptical arc about `(cx, cy)` from angle `a0` through `da`
    /// (radians), the ellipse's axes along x and y. The start point is
    /// assumed to be current.
    #[allow(
        clippy::too_many_arguments,
        reason = "an axis-aligned arc in centre form: centre, two radii, start, sweep and the flattening tolerance"
    )]
    fn arc_center(&mut self, cx: f64, cy: f64, rx: f64, ry: f64, a0: f64, da: f64, tol: f64) {
        self.arc_rot(cx, cy, rx, ry, 1.0, 0.0, a0, da, tol);
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "a rotated arc in centre form: centre, radii, the rotation's cosine and sine, start, sweep and tolerance"
    )]
    fn arc_rot(
        &mut self,
        cx: f64,
        cy: f64,
        rx: f64,
        ry: f64,
        cphi: f64,
        sphi: f64,
        a0: f64,
        da: f64,
        tol: f64,
    ) {
        if self.vec {
            // Cubics of at most a quarter turn each, from the unit circle's
            // (`k` the handle length), mapped onto the rotated ellipse.
            let n = ceil(abs(da) / (PI / 2.0)).clamp(1.0, 8.0) as usize;
            let step = da / n as f64;
            let (sh, ch) = sincos(step / 4.0);
            let k = 4.0 / 3.0 * sh / ch;
            let on = |a: f64, dx: f64| {
                let (s, c) = sincos(a);
                // The point at angle `a`, moved `dx` handle lengths along
                // its tangent.
                let (x, y) = (rx * (c - dx * s), ry * (s + dx * c));
                (cx + cphi * x - sphi * y, cy + sphi * x + cphi * y)
            };
            for i in 0..n {
                let a = a0 + step * i as f64;
                let b = a + step;
                let p1 = on(a, k);
                let p2 = on(b, -k);
                let p3 = on(b, 0.0);
                self.grow_cubic(self.last(), p1, p2, p3);
                self.vcmd(V_CUBIC, &[p1, p2, p3]);
                self.point(p3.0, p3.1);
            }
            return;
        }
        let r = rx.max(ry).max(1e-9);
        let step = sqrt(8.0 * tol / r).clamp(1e-3, PI / 4.0);
        let n = ceil(abs(da) / step).clamp(1.0, 1024.0) as usize;
        for k in 1..=n {
            let a = a0 + da * k as f64 / n as f64;
            let (s, c) = sincos(a);
            let (x, y) = (rx * c, ry * s);
            self.line_to(cx + cphi * x - sphi * y, cy + sphi * x + cphi * y);
        }
    }

    /// SVG's endpoint arc (`A`), to `(x, y)` (SVG 1.1 F.6.5, F.6.6).
    #[allow(clippy::too_many_arguments, reason = "the arc command's parameters")]
    fn arc_to(
        &mut self,
        mut rx: f64,
        mut ry: f64,
        rot: f64,
        large: bool,
        sweep: bool,
        x: f64,
        y: f64,
        tol: f64,
    ) {
        let (x1, y1) = self.last();
        if x1 == x && y1 == y {
            return;
        }
        rx = abs(rx);
        ry = abs(ry);
        if rx == 0.0 || ry == 0.0 {
            self.line_to(x, y);
            return;
        }
        let (sphi, cphi) = sincos(rot * PI / 180.0);
        let (dx, dy) = ((x1 - x) / 2.0, (y1 - y) / 2.0);
        let x1p = cphi * dx + sphi * dy;
        let y1p = -sphi * dx + cphi * dy;
        let lambda = (x1p * x1p) / (rx * rx) + (y1p * y1p) / (ry * ry);
        if lambda > 1.0 {
            let s = sqrt(lambda);
            rx *= s;
            ry *= s;
        }
        let num = rx * rx * ry * ry - rx * rx * y1p * y1p - ry * ry * x1p * x1p;
        let den = rx * rx * y1p * y1p + ry * ry * x1p * x1p;
        let mut co = if den > 0.0 {
            sqrt((num / den).max(0.0))
        } else {
            0.0
        };
        if large == sweep {
            co = -co;
        }
        let cxp = co * rx * y1p / ry;
        let cyp = -co * ry * x1p / rx;
        let cx = cphi * cxp - sphi * cyp + (x1 + x) / 2.0;
        let cy = sphi * cxp + cphi * cyp + (y1 + y) / 2.0;
        let ang = |ux: f64, uy: f64, vx: f64, vy: f64| atan2(ux * vy - uy * vx, ux * vx + uy * vy);
        let ux = (x1p - cxp) / rx;
        let uy = (y1p - cyp) / ry;
        let vx = (-x1p - cxp) / rx;
        let vy = (-y1p - cyp) / ry;
        let a0 = ang(1.0, 0.0, ux, uy);
        let mut da = ang(ux, uy, vx, vy);
        if !sweep && da > 0.0 {
            da -= 2.0 * PI;
        } else if sweep && da < 0.0 {
            da += 2.0 * PI;
        }
        self.arc_rot(cx, cy, rx, ry, cphi, sphi, a0, da, tol);
        // Land exactly on the end point.
        if self.np > 0 {
            self.pts[self.np - 1] = P { x, y };
        }
        if self.vec && self.nvcmd > 0 && self.vcmds[self.nvcmd - 1].verb == V_CUBIC {
            self.vcmds[self.nvcmd - 1].p[2] = self.vtf.apply(x, y);
        }
    }

    /// Path data (`d`).
    fn path(&mut self, d: &[u8], tol: f64, at: usize) -> Result<(), Fail> {
        let mut i = 0;
        let mut cmd = 0u8;
        let (mut sx, mut sy) = (0.0, 0.0);
        let (mut cx, mut cy) = (0.0, 0.0);
        // The last control point, for S and T.
        let mut ctl: Option<(f64, f64)> = None;
        let mut prev = 0u8;
        let mut after_z = false;
        let bad = || fail(at, msg!(b"malformed path data in an SVG"));
        loop {
            while i < d.len() && (is_ws(d[i]) || d[i] == b',') {
                i += 1;
            }
            if i >= d.len() {
                break;
            }
            if d[i].is_ascii_alphabetic() {
                cmd = d[i];
                i += 1;
            } else if cmd == 0 {
                return bad();
            }
            let rel = cmd.is_ascii_lowercase();
            let up = cmd.to_ascii_uppercase();
            let (ox, oy) = if rel { (cx, cy) } else { (0.0, 0.0) };
            if after_z && up != b'M' {
                self.begin(sx, sy);
                after_z = false;
            }
            let mut num = || number(d, &mut i);
            match up {
                b'Z' => {
                    self.close();
                    let a = angle_of(sx - cx, sy - cy);
                    self.mark(MK_CLOSE, (sx, sy), a, a);
                    cx = sx;
                    cy = sy;
                    // A drawing command after Z starts a new subpath at
                    // the closed one's start.
                    after_z = true;
                    ctl = None;
                    prev = up;
                    cmd = 0;
                    continue;
                }
                b'M' => {
                    let (Some(x), Some(y)) = (num(), num()) else {
                        return bad();
                    };
                    let a = angle_of(ox + x - cx, oy + y - cy);
                    cx = ox + x;
                    cy = oy + y;
                    sx = cx;
                    sy = cy;
                    after_z = false;
                    self.begin(cx, cy);
                    self.mark(MK_MOVE, (cx, cy), a, a);
                    // Further pairs are lines.
                    cmd = if rel { b'l' } else { b'L' };
                    ctl = None;
                }
                b'L' => {
                    let (Some(x), Some(y)) = (num(), num()) else {
                        return bad();
                    };
                    let a = angle_of(ox + x - cx, oy + y - cy);
                    cx = ox + x;
                    cy = oy + y;
                    self.line_to(cx, cy);
                    self.mark(MK_SEG, (cx, cy), a, a);
                    ctl = None;
                }
                b'H' => {
                    let Some(x) = num() else { return bad() };
                    let a = angle_of(ox + x - cx, 0.0);
                    cx = ox + x;
                    self.line_to(cx, cy);
                    self.mark(MK_SEG, (cx, cy), a, a);
                    ctl = None;
                }
                b'V' => {
                    let Some(y) = num() else { return bad() };
                    let a = angle_of(0.0, oy + y - cy);
                    cy = oy + y;
                    self.line_to(cx, cy);
                    self.mark(MK_SEG, (cx, cy), a, a);
                    ctl = None;
                }
                b'C' => {
                    let mut v = [0.0; 6];
                    for slot in v.iter_mut() {
                        *slot = match num() {
                            Some(n) => n,
                            None => return bad(),
                        };
                    }
                    let p1 = (ox + v[0], oy + v[1]);
                    let p2 = (ox + v[2], oy + v[3]);
                    let p3 = (ox + v[4], oy + v[5]);
                    self.cubic(p1, p2, p3, tol);
                    self.mark_curve((cx, cy), p1, p2, p3);
                    ctl = Some(p2);
                    cx = p3.0;
                    cy = p3.1;
                }
                b'S' => {
                    let mut v = [0.0; 4];
                    for slot in v.iter_mut() {
                        *slot = match num() {
                            Some(n) => n,
                            None => return bad(),
                        };
                    }
                    let p1 = match (prev, ctl) {
                        (b'C' | b'S', Some((kx, ky))) => (2.0 * cx - kx, 2.0 * cy - ky),
                        _ => (cx, cy),
                    };
                    let p2 = (ox + v[0], oy + v[1]);
                    let p3 = (ox + v[2], oy + v[3]);
                    self.cubic(p1, p2, p3, tol);
                    self.mark_curve((cx, cy), p1, p2, p3);
                    ctl = Some(p2);
                    cx = p3.0;
                    cy = p3.1;
                }
                b'Q' => {
                    let mut v = [0.0; 4];
                    for slot in v.iter_mut() {
                        *slot = match num() {
                            Some(n) => n,
                            None => return bad(),
                        };
                    }
                    let p1 = (ox + v[0], oy + v[1]);
                    let p2 = (ox + v[2], oy + v[3]);
                    self.quad(p1, p2, tol);
                    self.mark_curve((cx, cy), p1, p1, p2);
                    ctl = Some(p1);
                    cx = p2.0;
                    cy = p2.1;
                }
                b'T' => {
                    let (Some(x), Some(y)) = (num(), num()) else {
                        return bad();
                    };
                    let p1 = match (prev, ctl) {
                        (b'Q' | b'T', Some((kx, ky))) => (2.0 * cx - kx, 2.0 * cy - ky),
                        _ => (cx, cy),
                    };
                    let p2 = (ox + x, oy + y);
                    self.quad(p1, p2, tol);
                    self.mark_curve((cx, cy), p1, p1, p2);
                    ctl = Some(p1);
                    cx = p2.0;
                    cy = p2.1;
                }
                b'A' => {
                    let (Some(rx), Some(ry), Some(rot)) = (num(), num(), num()) else {
                        return bad();
                    };
                    let (Some(large), Some(sweep)) = (flag(d, &mut i), flag(d, &mut i)) else {
                        return bad();
                    };
                    let (Some(x), Some(y)) = (number(d, &mut i), number(d, &mut i)) else {
                        return bad();
                    };
                    let (ex, ey) = (ox + x, oy + y);
                    if (ex, ey) != (cx, cy) {
                        let (a0, a1) = arc_angles((cx, cy), (ex, ey), rot, large, sweep, rx, ry);
                        self.mark(MK_SEG, (ex, ey), a0, a1);
                    }
                    self.arc_to(rx, ry, rot, large, sweep, ex, ey, tol);
                    cx = ex;
                    cy = ey;
                    ctl = None;
                }
                _ => return bad(),
            }
            prev = up;
        }
        Ok(())
    }

    /// A segment of kind `kind` ending at `end`, its directions where it
    /// starts and ends: a marker vertex there (the reference browser's
    /// `GetMarkerPositioningData`).
    fn mark(&mut self, kind: u8, end: (f64, f64), a0: f64, a1: f64) {
        if !self.marking {
            return;
        }
        let prev = self.mk_prev;
        if let Some(last) = self.nmarks.checked_sub(1) {
            if kind != MK_MOVE && prev == MK_MOVE {
                // A subpath's first segment.
                self.mk_start = a0;
                self.marks[last].2 = a0;
            } else if kind == MK_MOVE && prev != MK_MOVE {
                if prev != MK_CLOSE {
                    self.marks[last].2 = self.mk_angle;
                }
            } else if !(kind == MK_CLOSE && prev == MK_CLOSE) {
                self.marks[last].2 = bisect(self.mk_angle, a0);
            }
        }
        if kind == MK_MOVE {
            self.mk_first = self.nmarks;
        }
        if self.nmarks >= MAX_MARKS {
            self.full = true;
            return;
        }
        self.marks[self.nmarks] = (end.0, end.1, 0.0, MK_MID);
        self.nmarks += 1;
        if kind == MK_CLOSE && prev != MK_CLOSE {
            let a = bisect(a1, self.mk_start);
            self.marks[self.nmarks - 1].2 = a;
            self.marks[self.mk_first].2 = a;
        }
        self.mk_prev = kind;
        self.mk_angle = a1;
    }

    /// A cubic from `p0` (a quadratic given its control point twice): its
    /// directions from the first control point that is not where it
    /// starts, and into its end from the last that is not where it ends.
    fn mark_curve(&mut self, p0: (f64, f64), p1: (f64, f64), p2: (f64, f64), p3: (f64, f64)) {
        let from = if p1 != p0 {
            p1
        } else if p1 != p2 {
            p2
        } else {
            p3
        };
        let to = if p2 != p3 {
            p2
        } else if p1 != p2 {
            p1
        } else {
            p0
        };
        self.mark(
            MK_SEG,
            p3,
            angle_of(from.0 - p0.0, from.1 - p0.1),
            angle_of(p3.0 - to.0, p3.1 - to.1),
        );
    }

    /// The last vertex takes the last direction and is the end; the first
    /// is the start.
    fn marks_done(&mut self) {
        if let Some(last) = self.nmarks.checked_sub(1) {
            if self.mk_prev != MK_CLOSE {
                self.marks[last].2 = self.mk_angle;
            }
            self.marks[last].3 = MK_END;
            self.marks[0].3 = MK_START;
        }
    }

    // --- Edges ---------------------------------------------------------------

    fn edge(&mut self, a: (f64, f64), b: (f64, f64), sign: i8) {
        if a.1 == b.1 {
            return;
        }
        if self.ne >= MAX_EDGES {
            self.full = true;
            return;
        }
        let (e, dir) = if a.1 < b.1 {
            (
                Edge {
                    x0: a.0,
                    y0: a.1,
                    x1: b.0,
                    y1: b.1,
                    dir: 0,
                },
                1,
            )
        } else {
            (
                Edge {
                    x0: b.0,
                    y0: b.1,
                    x1: a.0,
                    y1: a.1,
                    dir: 0,
                },
                -1,
            )
        };
        self.edges[self.ne] = Edge {
            dir: dir * sign,
            ..e
        };
        self.ne += 1;
    }

    /// The closed polygon `pts[start..start + len]` mapped by `ctm`, as
    /// edges; `oriented` makes its winding positive whichever way it runs.
    fn polygon_from(&mut self, start: usize, len: usize, ctm: &Tf, oriented: bool) {
        if len < 2 {
            return;
        }
        let sign = if oriented {
            let mut area = 0.0;
            for k in 0..len {
                let p = self.pts[start + k];
                let q = self.pts[start + (k + 1) % len];
                let (a, b) = (ctm.apply(p.x, p.y), ctm.apply(q.x, q.y));
                area += a.0 * b.1 - b.0 * a.1;
            }
            if area < 0.0 {
                -1
            } else {
                1
            }
        } else {
            1
        };
        for k in 0..len {
            let p = self.pts[start + k];
            let q = self.pts[start + (k + 1) % len];
            self.edge(ctm.apply(p.x, p.y), ctm.apply(q.x, q.y), sign);
        }
    }

    /// Edges for an oriented polygon given directly (user space).
    fn piece(&mut self, pts: &[(f64, f64)], ctm: &Tf) {
        let n = pts.len();
        if n < 3 {
            return;
        }
        let mut area = 0.0;
        for k in 0..n {
            let a = ctm.apply(pts[k].0, pts[k].1);
            let b = ctm.apply(pts[(k + 1) % n].0, pts[(k + 1) % n].1);
            area += a.0 * b.1 - b.0 * a.1;
        }
        let sign = if area < 0.0 { -1 } else { 1 };
        for k in 0..n {
            let a = ctm.apply(pts[k].0, pts[k].1);
            let b = ctm.apply(pts[(k + 1) % n].0, pts[(k + 1) % n].1);
            self.edge(a, b, sign);
        }
    }

    /// A disc of radius `r` about `(x, y)`, user space.
    fn disc(&mut self, x: f64, y: f64, r: f64, ctm: &Tf, tol: f64) {
        let step = sqrt(8.0 * tol / r.max(1e-9)).clamp(1e-3, PI / 4.0);
        let n = (ceil(2.0 * PI / step) as usize).clamp(8, 256);
        let mut ring = [(0.0, 0.0); 256];
        for (k, slot) in ring.iter_mut().enumerate().take(n) {
            let (s, c) = sincos(2.0 * PI * k as f64 / n as f64);
            *slot = (x + r * c, y + r * s);
        }
        self.piece(crate::document::fixed::at(&ring, ..n), ctm);
    }

    /// The stroke of every subpath, as oriented pieces.
    fn stroke(&mut self, st: &St, ctm: &Tf, tol: f64) {
        let hw = st.width / 2.0;
        for s in 0..self.nsub {
            let sub = self.subs[s];
            let (start, mut len) = (sub.start as usize, sub.len as usize);
            // A closed subpath that returns to its start: that point once.
            if sub.closed && len > 1 {
                let (a, b) = (self.pts[start], self.pts[start + len - 1]);
                if a.x == b.x && a.y == b.y {
                    len -= 1;
                }
            }
            // Distinct points: one alone strokes as a cap shape.
            let mut n_unique = 0usize;
            let mut prev: Option<(f64, f64)> = None;
            for k in 0..len {
                let p = self.pts[start + k];
                if prev != Some((p.x, p.y)) {
                    n_unique += 1;
                }
                prev = Some((p.x, p.y));
            }
            if n_unique == 1 {
                // A lone point: a cap shape at it (SVG draws one for
                // round and square caps).
                let p = self.pts[start];
                match st.cap {
                    CAP_ROUND => self.disc(p.x, p.y, hw, ctm, tol),
                    CAP_SQUARE => self.piece(
                        &[
                            (p.x - hw, p.y - hw),
                            (p.x + hw, p.y - hw),
                            (p.x + hw, p.y + hw),
                            (p.x - hw, p.y + hw),
                        ],
                        ctm,
                    ),
                    _ => {}
                }
                continue;
            }
            // Walk the segments.
            let at = |c: &Canvas, k: usize| {
                let p = c.pts[start + k % len];
                (p.x, p.y)
            };
            let mut first_dir: Option<(f64, f64)> = None;
            let mut last_dir: Option<(f64, f64)> = None;
            let mut prev_dir: Option<(f64, f64)> = None;
            let mut first_pt = at(self, 0);
            let mut last_pt = first_pt;
            let segs = if sub.closed { len } else { len - 1 };
            let mut started = false;
            for k in 0..segs {
                let a = at(self, k);
                let b = at(self, k + 1);
                let (dx, dy) = (b.0 - a.0, b.1 - a.1);
                let l = hypot(dx, dy);
                if l == 0.0 {
                    continue;
                }
                let d = (dx / l, dy / l);
                if !started {
                    first_pt = a;
                    first_dir = Some(d);
                    started = true;
                }
                // The join at `a` with the segment before it.
                if let Some(pd) = prev_dir {
                    self.join(a, pd, d, hw, st, ctm, tol);
                }
                let (nx, ny) = (-d.1 * hw, d.0 * hw);
                self.piece(
                    &[
                        (a.0 + nx, a.1 + ny),
                        (b.0 + nx, b.1 + ny),
                        (b.0 - nx, b.1 - ny),
                        (a.0 - nx, a.1 - ny),
                    ],
                    ctm,
                );
                prev_dir = Some(d);
                last_dir = Some(d);
                last_pt = b;
            }
            let (Some(fd), Some(ld)) = (first_dir, last_dir) else {
                continue;
            };
            if sub.closed {
                // The join where the subpath closes.
                self.join(first_pt, ld, fd, hw, st, ctm, tol);
            } else {
                self.cap(first_pt, (-fd.0, -fd.1), hw, st.cap, ctm, tol);
                self.cap(last_pt, ld, hw, st.cap, ctm, tol);
            }
        }
    }

    /// The cap at end point `p` of a stroke leaving in direction `d`.
    fn cap(&mut self, p: (f64, f64), d: (f64, f64), hw: f64, cap: u8, ctm: &Tf, tol: f64) {
        match cap {
            CAP_ROUND => self.disc(p.0, p.1, hw, ctm, tol),
            CAP_SQUARE => {
                let (nx, ny) = (-d.1 * hw, d.0 * hw);
                let (ex, ey) = (d.0 * hw, d.1 * hw);
                self.piece(
                    &[
                        (p.0 + nx, p.1 + ny),
                        (p.0 + nx + ex, p.1 + ny + ey),
                        (p.0 - nx + ex, p.1 - ny + ey),
                        (p.0 - nx, p.1 - ny),
                    ],
                    ctm,
                );
            }
            _ => {}
        }
    }

    /// The join at `p` between a segment arriving in direction `d0` and
    /// one leaving in `d1`.
    #[allow(clippy::too_many_arguments, reason = "a join's geometry and style")]
    fn join(
        &mut self,
        p: (f64, f64),
        d0: (f64, f64),
        d1: (f64, f64),
        hw: f64,
        st: &St,
        ctm: &Tf,
        tol: f64,
    ) {
        let cross = d0.0 * d1.1 - d0.1 * d1.0;
        let dot = d0.0 * d1.0 + d0.1 * d1.1;
        if abs(cross) < 1e-12 && dot > 0.0 {
            return;
        }
        if st.join == JOIN_ROUND {
            self.disc(p.0, p.1, hw, ctm, tol);
            return;
        }
        // The outer side: away from the turn.
        let s = if cross > 0.0 { -1.0 } else { 1.0 };
        let n0 = (-d0.1 * hw * s, d0.0 * hw * s);
        let n1 = (-d1.1 * hw * s, d1.0 * hw * s);
        let a = (p.0 + n0.0, p.1 + n0.1);
        let b = (p.0 + n1.0, p.1 + n1.1);
        if st.join == JOIN_MITER {
            // The miter length over the stroke width is 1 / sin(theta/2),
            // theta the angle between the segments.
            let cos_t = (-dot).clamp(-1.0, 1.0);
            let sin_half = sqrt(((1.0 - cos_t) / 2.0).max(0.0));
            if sin_half > 0.0 && 1.0 / sin_half <= st.miter {
                // The miter point: along the bisector of the two normals.
                let (bx, by) = (n0.0 + n1.0, n0.1 + n1.1);
                let bl = hypot(bx, by);
                if bl > 0.0 {
                    let m = hw / sin_half;
                    let tip = (p.0 + bx / bl * m, p.1 + by / bl * m);
                    self.piece(&[p, a, tip, b], ctm);
                    return;
                }
            }
        }
        self.piece(&[p, a, b], ctm);
    }

    // --- Coverage ------------------------------------------------------------

    /// Fill the edges with colour `c` (straight alpha), by the even-odd
    /// or the non-zero rule, onto the picture or its layer.
    fn fill(&mut self, evenodd: bool, c: [u8; 4]) {
        if self.ne == 0 {
            return;
        }
        let (w, h) = (self.w, self.h);
        let mut ymin = f64::MAX;
        let mut ymax = f64::MIN;
        for e in crate::document::fixed::at(&self.edges, ..self.ne) {
            ymin = ymin.min(e.y0);
            ymax = ymax.max(e.y1);
        }
        if self.root_visible && !self.in_layer {
            let out = |v: f64, m: usize| v < -1e-6 || v > m as f64 + 1e-6;
            self.past |= out(ymin, h) || out(ymax, h);
            for e in crate::document::fixed::at(&self.edges, ..self.ne) {
                self.past |= out(e.x0, w) || out(e.x1, w);
            }
        }
        let y0 = (floor(ymin).max(0.0) as usize).min(h);
        let y1 = (ceil(ymax).max(0.0) as usize).min(h);
        for py in y0..y1 {
            // The edges this row meets.
            let (top, bot) = (py as f64, (py + 1) as f64);
            let mut nrow = 0;
            for k in 0..self.ne {
                let e = self.edges[k];
                if e.y0 < bot && e.y1 > top {
                    self.row[nrow] = k as u32;
                    nrow += 1;
                }
            }
            if nrow == 0 {
                continue;
            }
            (*crate::document::fixed::at_mut(&mut self.acc[..], ..w + 1)).fill(0);
            let mut lo = w;
            let mut hi = 0;
            for line in 0..LINES {
                let sy = top + (line as f64 + 0.5) / LINES as f64;
                let mut nc = 0;
                for r in 0..nrow {
                    let e = self.edges[self.row[r] as usize];
                    if e.y0 <= sy && sy < e.y1 && nc < self.cross.len() {
                        let x = e.x0 + (sy - e.y0) * (e.x1 - e.x0) / (e.y1 - e.y0);
                        self.cross[nc] = (x, e.dir);
                        nc += 1;
                    }
                }
                // Insertion sort by x.
                for a in 1..nc {
                    let v = *crate::document::fixed::at(&self.cross[..], a);
                    let mut b = a;
                    while b > 0 && self.cross[b - 1].0 > v.0 {
                        self.cross[b] = self.cross[b - 1];
                        b -= 1;
                    }
                    self.cross[b] = v;
                }
                let mut wind = 0i32;
                let mut from = 0.0;
                for k in 0..nc {
                    let (x, d) = *crate::document::fixed::at(&self.cross[..], k);
                    let was = if evenodd { wind & 1 != 0 } else { wind != 0 };
                    wind += d as i32;
                    let is = if evenodd { wind & 1 != 0 } else { wind != 0 };
                    if !was && is {
                        from = x;
                    } else if was && !is {
                        let (a, b) = self.span(from, x);
                        lo = lo.min(a);
                        hi = hi.max(b);
                    }
                }
            }
            if lo > hi {
                continue;
            }
            for px in lo..=hi.min(w - 1) {
                let cov = (*crate::document::fixed::at(&self.acc[..], px))
                    .clamp(0, (LINES as i64 * ACROSS) as i32) as u32;
                if cov == 0 {
                    continue;
                }
                let full = (LINES as i64 * ACROSS) as u32;
                let a = (c[3] as u32 * cov + full / 2) / full;
                if a == 0 {
                    continue;
                }
                let o = (py * w + px) * 4;
                let buf = if self.in_layer {
                    &mut self.layer
                } else {
                    &mut self.px
                };
                let na = 255 - a;
                for k in 0..3 {
                    let d = (*crate::document::fixed::at(&buf[..], o + k)) as u32;
                    buf[o + k] = ((c[k] as u32 * a + d * na + 127) / 255) as u8;
                }
                let d = (*crate::document::fixed::at(&buf[..], o + 3)) as u32;
                buf[o + 3] = ((255 * a + d * na + 127) / 255) as u8;
            }
        }
    }

    /// Add the span `[xa, xb)` of one sample line to the row's coverage;
    /// returns the pixels it touched.
    fn span(&mut self, xa: f64, xb: f64) -> (usize, usize) {
        let w = self.w as f64;
        // `max`/`min`: `f64::clamp` is outlined with its panic at opt z.
        let xa = xa.max(0.0).min(w);
        let xb = xb.max(0.0).min(w);
        if xb <= xa {
            return (self.w, 0);
        }
        let a = (xa * ACROSS as f64 + 0.5) as i64;
        let b = (xb * ACROSS as f64 + 0.5) as i64;
        let (ia, ib) = ((a / ACROSS) as usize, (b / ACROSS) as usize);
        if ia == ib {
            (*crate::document::fixed::at_mut(&mut self.acc[..], ia)) += (b - a) as i32;
        } else {
            (*crate::document::fixed::at_mut(&mut self.acc[..], ia)) +=
                ((ia as i64 + 1) * ACROSS - a) as i32;
            for p in ia + 1..ib {
                (*crate::document::fixed::at_mut(&mut self.acc[..], p)) += ACROSS as i32;
            }
            if ib < self.w {
                (*crate::document::fixed::at_mut(&mut self.acc[..], ib)) +=
                    (b - ib as i64 * ACROSS) as i32;
            }
        }
        (ia, ib.min(self.w - 1))
    }
}

/// An element found by its name: where the span holding it starts, its
/// tag, the span's end, and its document (0 the picture's own, 1 the
/// file).
type El = (usize, usize, usize, u8);

/// What a `url(...)` paint is.
#[derive(Clone, Copy)]
enum Srv {
    None,
    /// A colour (a fallback, a gradient of one colour).
    Colour(Paint),
    /// A gradient, now the paint state's.
    Paint,
    Pattern(El),
}

/// One fill or stroke record of a shape: its path, the path's transform
/// to the viewport, and for a stroke its width (path units) and dashes.
#[derive(Clone, Copy)]
struct Draw {
    id: u16,
    tf: Tf,
    stroke: bool,
    rule: u8,
    width: f64,
    dash: Option<Dash>,
}

#[derive(Clone, Copy)]
struct Dash {
    off: i32,
    n: usize,
    len: crate::document::fixed::Arr<i32, { vd::DASH_MAX }>,
}

/// Why a luminance mask in `linearRGB` is not drawn: what its content's
/// colours cannot say as greys (`lin_grey`).
const LIN_MASK: &[u8] = msg!(b"a luminance mask in `color-interpolation: linearRGB` is drawn by Prism where its content is opaque colours: a translucent paint, a gradient, a pattern or a group in it is not drawn yet");

/// Opaque colour `c` as the grey whose luminance is `c`'s in linear light
/// (the reference browser's `ComputeLinearRGBLuminanceMask`: its 8-bit sRGB to linear
/// table, weights 55, 183 and 18 of 256).
fn lin_grey(c: [u8; 4]) -> [u8; 4] {
    let t = |v: u8| {
        let x = v as f64 / 255.0;
        let l = if x <= 0.04045 {
            x / 12.92
        } else {
            spow((x + 0.055) / 1.055, 2.4)
        };
        round(l * 255.0) as u32
    };
    let g = ((55 * t(c[0]) + 183 * t(c[1]) + 18 * t(c[2])) >> 8) as u8;
    [g, g, g, 255]
}

fn push_end(ends: &mut (u8, u32), code: u32) {
    if ends.0 < 8 {
        ends.1 |= code << (4 * ends.0);
        ends.0 += 1;
    }
}

fn put_i32(b: &mut [u8], at: usize, v: i32) {
    crate::document::fixed::put(b, at, &v.to_le_bytes());
}

fn put16(b: &mut [u8], at: usize, v: u16) {
    crate::document::fixed::put(b, at, &v.to_le_bytes());
}

/// The box `b` (x0, y0, x1, y1) grown by `pen` on each side, through
/// `tf`: the bounds of its corners.
fn bounds(tf: &Tf, b: [f64; 4], pen: f64) -> [f64; 4] {
    let mut r = [f64::MAX, f64::MAX, f64::MIN, f64::MIN];
    for (x, y) in [
        (b[0] - pen, b[1] - pen),
        (b[2] + pen, b[1] - pen),
        (b[0] - pen, b[3] + pen),
        (b[2] + pen, b[3] + pen),
    ] {
        let (x, y) = tf.apply(x, y);
        r = [r[0].min(x), r[1].min(y), r[2].max(x), r[3].max(y)];
    }
    r
}

/// `v` to the nearest integer, halves away from zero, within `i32`.
fn round(v: f64) -> i32 {
    let r = if v >= 0.0 { v + 0.5 } else { v - 0.5 };
    r.clamp(i32::MIN as f64, i32::MAX as f64) as i32
}

/// Whether `t` scales the same way in every direction.
fn similar(t: &Tf) -> bool {
    abs(t.a - t.d) < 1e-9 && abs(t.b + t.c) < 1e-9 || abs(t.a + t.d) < 1e-9 && abs(t.b - t.c) < 1e-9
}

/// The tag at `at`.
fn tag_at(mem: &[u8], at: usize) -> Result<Tag<'_>, Fail> {
    let mut i = at;
    match next_tag(mem, &mut i)? {
        Some(t) => Ok(t),
        None => fail(at, msg!(b"an SVG element Prism cannot read")),
    }
}

/// Each child element of the element at `at`, reading no further than
/// `lim`.
fn children<'a>(
    mem: &'a [u8],
    at: usize,
    lim: usize,
    mut f: impl FnMut(&Tag<'a>) -> Result<(), Fail>,
) -> Result<(), Fail> {
    let mem = crate::document::fixed::at(mem, ..lim);
    let mut i = at;
    let Some(t) = next_tag(mem, &mut i)? else {
        return Ok(());
    };
    if t.empty {
        return Ok(());
    }
    let mut depth = 0usize;
    while let Some(u) = next_tag(mem, &mut i)? {
        if u.closing {
            if depth == 0 {
                break;
            }
            depth -= 1;
            continue;
        }
        if depth == 0 {
            f(&u)?;
        }
        if !u.empty {
            depth += 1;
        }
    }
    Ok(())
}

/// A property of an element as its `style` attribute, else its
/// presentation attribute, gives it.
fn prop_of<'a>(hits: &[Hit], mem: &'a [u8], t: &Tag<'a>, name: &[u8]) -> Option<&'a [u8]> {
    let attrs = t.attrs;
    if let Some(s) = attr(attrs, b"style") {
        for decl in s.split(|&c| c == b';').rev() {
            if let Some(colon) = decl.iter().position(|&c| c == b':') {
                if eq_ci(trim(crate::document::fixed::at(decl, ..colon)), name) {
                    let v = trim(crate::document::fixed::at(decl, colon + 1..));
                    return Some(v.strip_suffix(b"!important").map(trim).unwrap_or(v));
                }
            }
        }
    }
    if let Some(h) = hits_of(hits, t.at)
        .iter()
        .rev()
        .find(|h| eq_ci(hit_bytes(mem, h.prop), name))
    {
        return Some(trim(hit_bytes(mem, h.val)));
    }
    attr(attrs, name)
}

/// `url(...)` and what follows it: the reference (quotes taken off) and
/// the rest (a fallback paint), trimmed.
/// The direction of `(dx, dy)`, radians; 0 for none (the reference browser's
/// `AngleOfVector`).
fn angle_of(dx: f64, dy: f64) -> f64 {
    if dx == 0.0 && dy == 0.0 {
        0.0
    } else {
        atan2(dy, dx)
    }
}

/// A marker's `orient` angle (a number of degrees, or an angle in `deg`,
/// `rad`, `grad` or `turn`), radians; 0 where it is not one.
fn orient_angle(v: &[u8]) -> f64 {
    let mut i = 0;
    let Some(n) = number(v, &mut i) else {
        return 0.0;
    };
    let unit = trim(crate::document::fixed::at(v, i..));
    let deg = if unit.is_empty() || eq_ci(unit, b"deg") {
        n
    } else if eq_ci(unit, b"rad") {
        n * 180.0 / PI
    } else if eq_ci(unit, b"grad") {
        n * 0.9
    } else if eq_ci(unit, b"turn") {
        n * 360.0
    } else {
        0.0
    };
    deg * PI / 180.0
}

/// The angle halfway round from `a1` to `a2`, on the side of the smaller
/// arc between them (the reference browser's `AngleBisect`).
fn bisect(a1: f64, a2: f64) -> f64 {
    let turn = 2.0 * PI;
    let d = a2 - a1;
    let d = d - turn * floor(d / turn);
    let r = a1 + d / 2.0;
    if d >= PI {
        r + PI
    } else {
        r
    }
}

/// An endpoint arc's (`A`) directions where it starts and ends (SVG 1.1
/// F.6.5, F.6.6), as the reference browser places markers on it.
#[allow(
    clippy::too_many_arguments,
    reason = "the arc command's parameters and where it starts"
)]
fn arc_angles(
    p0: (f64, f64),
    p1: (f64, f64),
    rot: f64,
    large: bool,
    sweep: bool,
    rx: f64,
    ry: f64,
) -> (f64, f64) {
    let (mut rx, mut ry) = (abs(rx), abs(ry));
    if rx == 0.0 || ry == 0.0 {
        let a = angle_of(p1.0 - p0.0, p1.1 - p0.1);
        return (a, a);
    }
    let (sa, ca) = sincos(rot * PI / 180.0);
    let x1p = ca * (p0.0 - p1.0) / 2.0 + sa * (p0.1 - p1.1) / 2.0;
    let y1p = -sa * (p0.0 - p1.0) / 2.0 + ca * (p0.1 - p1.1) / 2.0;
    let num = rx * rx * ry * ry - rx * rx * y1p * y1p - ry * ry * x1p * x1p;
    let root = if num >= 0.0 {
        let r = sqrt(num / (rx * rx * y1p * y1p + ry * ry * x1p * x1p));
        if large == sweep {
            -r
        } else {
            r
        }
    } else {
        let s = sqrt(1.0 - num / (rx * rx * ry * ry));
        rx *= s;
        ry *= s;
        0.0
    };
    let cxp = root * rx * y1p / ry;
    let cyp = -root * ry * x1p / rx;
    let theta = angle_of((x1p - cxp) / rx, (y1p - cyp) / ry);
    let mut delta = angle_of((-x1p - cxp) / rx, (-y1p - cyp) / ry) - theta;
    if !sweep && delta > 0.0 {
        delta -= 2.0 * PI;
    } else if sweep && delta < 0.0 {
        delta += 2.0 * PI;
    }
    let tangent = |t: f64| {
        let (st, ct) = sincos(t);
        let (x, y) = (-ca * rx * st - sa * ry * ct, -sa * rx * st + ca * ry * ct);
        if delta < 0.0 {
            atan2(-y, -x)
        } else {
            atan2(y, x)
        }
    };
    (tangent(theta), tangent(theta + delta))
}

fn url_ref(v: &[u8]) -> Option<(&[u8], &[u8])> {
    let v = trim(v);
    if v.len() < 5 || !eq_ci(crate::document::fixed::at(v, ..4), b"url(") {
        return None;
    }
    let close = v.iter().position(|&c| c == b')')?;
    let mut r = trim(crate::document::fixed::at(v, 4..close));
    if r.len() >= 2 && (r[0] == b'"' || r[0] == b'\'') && r[r.len() - 1] == r[0] {
        r = &r[1..r.len() - 1];
    }
    Some((r, trim(crate::document::fixed::at(v, close + 1..))))
}

// --- Text -------------------------------------------------------------------

/// Why text is refused where a picture is drawn as paths.
const TEXT_BAKED: &[u8] = msg!(b"text in an SVG is drawn by Prism only into a picture baked at its device size (512 device pixels a side at most, with no gradient, pattern, clip path, mask or dash)");

/// Refuse what Prism does not place text by: per-glyph rotation and the
/// text's length adjusted.
const TEXT_LENGTH: &[u8] =
    msg!(b"a `textLength` is a number, a percentage or a length in an absolute unit");

/// `textLength` is the reference browser's on a `<text>` only (`root`; on a `<tspan>`
/// it and `lengthAdjust` are ignored), by spacing.
fn text_attrs(t: &Tag, root: bool) -> Result<(), Fail> {
    if attr(t.attrs, b"rotate").is_some() {
        return fail(
            t.at,
            msg!(b"`rotate` on SVG text is not drawn by Prism yet"),
        );
    }
    if root
        && attr(t.attrs, b"textLength").is_some()
        && attr(t.attrs, b"lengthAdjust").is_some_and(|v| eq_ci(trim(v), b"spacingAndGlyphs"))
    {
        return fail(
            t.at,
            msg!(b"`lengthAdjust=\"spacingAndGlyphs\"` on SVG text is not drawn by Prism yet (glyphs drawn from strikes are not stretched)"),
        );
    }
    Ok(())
}

/// The character a reference at `s` (starting `&`) names, and its length:
/// the XML entities, `&nbsp;` and numeric references.
fn char_ref(s: &[u8]) -> Option<(u32, usize)> {
    let end = s.iter().take(12).position(|&c| c == b';')?;
    let name = crate::document::fixed::at(s, 1..end);
    let cp = if let Some(num) = name.strip_prefix(b"#") {
        let (digits, radix) = match num {
            [b'x' | b'X', rest @ ..] => (rest, 16),
            _ => (num, 10),
        };
        if digits.is_empty() {
            return None;
        }
        let mut v = 0u32;
        for &d in digits {
            v = v
                .checked_mul(radix)?
                .checked_add((d as char).to_digit(radix)?)?;
        }
        v
    } else if name == b"amp" {
        0x26
    } else if name == b"lt" {
        0x3C
    } else if name == b"gt" {
        0x3E
    } else if name == b"quot" {
        0x22
    } else if name == b"apos" {
        0x27
    } else if name == b"nbsp" {
        0xA0
    } else {
        return None;
    };
    Some((cp, end + 1))
}

/// Item `k` of the list `v` (numbers or lengths, separated by white space
/// or commas), a length in user units.
fn list_item(v: &[u8], k: usize, pct_of: f64) -> Option<Option<f64>> {
    v.split(|&c| is_ws(c) || c == b',')
        .filter(|w| !w.is_empty())
        .nth(k)
        .map(|item| length(item, pct_of))
}

impl Canvas {
    /// Draw `<text>` tag `t`, whose content runs from `body` to `end` (past
    /// its end tag): its characters and `tspan`s, white space collapsed
    /// on one line as CSS collapses it (SVG 2 §11.4, as the reference browser does);
    /// each character placed by the `x`, `y`, `dx` and `dy` of the nearest
    /// element that gives one for it (SVG 2 §11.8.3), each anchored chunk
    /// moved by its `text-anchor`; shaped in the `<svg>` element's font
    /// and drawn from its glyph strike at the device size, each glyph at
    /// its origin rounded to a whole pixel, as Prism draws HTML text. Only
    /// into a baked picture, under a translation and a uniform scale that
    /// make the size a whole number of device pixels.
    #[allow(
        clippy::too_many_arguments,
        reason = "a text element's source, tag, content span, style, transform and viewport"
    )]
    fn text(
        &mut self,
        s: &Src,
        t: &Tag,
        body: usize,
        end: usize,
        st: &St,
        ctm: Tf,
        pct: (f64, f64),
    ) -> Result<(), Fail> {
        if self.vec {
            return fail(t.at, TEXT_BAKED);
        }
        if self.in_pattern > 0 || self.in_marker > 0 {
            return fail(
                t.at,
                msg!(b"text in a pattern or marker is not drawn by Prism yet"),
            );
        }
        text_attrs(t, true)?;
        // `textLength` (SVG 2 §11.10.1, as the reference browser reads it): a length or a
        // percentage of the viewport's normalised diagonal; one below 0
        // is ignored.
        let diag = sqrt((pct.0 * pct.0 + pct.1 * pct.1) / 2.0);
        let mut goal = None;
        if let Some(v) = attr(t.attrs, b"textLength") {
            let Some(l) = length(v, diag) else {
                return fail(t.at, TEXT_LENGTH);
            };
            goal = Some(l).filter(|&l| l >= 0.0);
        }
        self.tlead = false;
        let font = s.font;
        font_fail(t.at, &font)?;
        let Some(pack) = font.pack else {
            return Ok(());
        };
        let mem = s.mem;
        // The text element is span 0; `open` holds the spans open now.
        self.tspans[0] = TSpan {
            start: 0,
            end: 0,
            attrs: (t.attrs_at, t.attrs_at + t.attrs.len()),
        };
        let mut nsp = 1usize;
        let mut open = [0usize; MAX_SPANS];
        let mut sts = [*st; MAX_SPANS];
        let mut depth = 1usize;
        let mut nch = 0usize;
        let mut size = 0.0f64;
        // A collapsible space waiting for the next character: its style
        // and the span it began in.
        let mut space: Option<(St, usize)> = None;
        let mut i = body;
        while i < end && depth > 0 {
            let rest = crate::document::fixed::at(mem, i..end);
            let cur = *crate::document::fixed::at(&open[..], depth - 1);
            let cst = sts[depth - 1];
            let (cp, used) = if rest[0] == b'<' {
                let skip = |pat: &[u8]| rest.windows(pat.len()).position(|w| w == pat);
                if rest.starts_with(b"<!--") {
                    i += skip(b"-->").map_or(rest.len(), |p| p + 3);
                    continue;
                }
                if rest.starts_with(b"<![CDATA[") {
                    let Some(e) = skip(b"]]>") else {
                        return fail(i, msg!(b"unterminated CDATA in an SVG"));
                    };
                    // Its characters, as written.
                    let mut k = 9;
                    while k < e {
                        let (cp, used) = shape::utf8(crate::document::fixed::at(rest, k..e));
                        self.tchar(cp, i + k, &cst, cur, &mut nch, &mut size, &mut space, font)?;
                        k += used.max(1);
                    }
                    i += e + 3;
                    continue;
                }
                if rest.starts_with(b"<?") || rest.starts_with(b"<!") {
                    i += rest
                        .iter()
                        .position(|&c| c == b'>')
                        .map_or(rest.len(), |p| p + 1);
                    continue;
                }
                let mut j = i;
                let Some(u) = next_tag(crate::document::fixed::at(mem, ..end), &mut j)? else {
                    break;
                };
                i = j;
                // A collapsible space waiting belongs to the span it began
                // in: after a span that starts now, inside one that ends.
                let pending = space.is_some() as usize;
                if u.closing {
                    depth -= 1;
                    let k = open[depth];
                    let held = space.is_some_and(|(_, sp)| sp >= k) as usize;
                    self.tspans[k].end = nch + held;
                    continue;
                }
                if eq_ci(u.name, b"title") || eq_ci(u.name, b"desc") || eq_ci(u.name, b"metadata") {
                    i = element_end(mem, end, &u, i)?;
                    continue;
                }
                if eq_ci(u.name, b"textPath") {
                    return fail(u.at, msg!(b"`<textPath>` is not drawn by Prism yet"));
                }
                if !eq_ci(u.name, b"tspan") {
                    return fail(
                        u.at,
                        msg!(
                            b"this element inside SVG text is not drawn by Prism yet (`tspan` is)"
                        ),
                    );
                }
                text_attrs(&u, false)?;
                if nsp == MAX_SPANS || depth == MAX_SPANS {
                    return fail(
                        u.at,
                        msg!(b"more `<tspan>`s in one `<text>` than Prism holds (31)"),
                    );
                }
                let mut sst = cst;
                let mut own = Own {
                    opacity: 1.0,
                    tf: ID,
                    display_none: false,
                    overflow_visible: false,
                    origin: None,
                    clip: (0, 0),
                    mask: (0, 0),
                };
                style(
                    crate::document::fixed::at(&self.hits, ..self.nhits),
                    s.mem,
                    &u,
                    &mut sst,
                    &mut own,
                    0,
                )?;
                self.context(&mut sst, u.at)?;
                if own.opacity < 1.0
                    || !own.tf.is_id()
                    || own.clip.1 > 0
                    || own.mask.1 > 0
                    || own.display_none
                {
                    return fail(
                        u.at,
                        msg!(b"`opacity`, `transform`, `clip-path`, `mask` or `display: none` on a `<tspan>` is not drawn by Prism yet"),
                    );
                }
                self.tspans[nsp] = TSpan {
                    start: nch + pending,
                    end: nch + pending,
                    attrs: (u.attrs_at, u.attrs_at + u.attrs.len()),
                };
                if !u.empty {
                    open[depth] = nsp;
                    sts[depth] = sst;
                    depth += 1;
                }
                nsp += 1;
                continue;
            } else if rest[0] == b'&' {
                match char_ref(rest) {
                    Some(r) => r,
                    None => {
                        return fail(
                            i,
                            msg!(b"a character reference in SVG text other than `&amp;`, `&lt;`, `&gt;`, `&quot;`, `&apos;`, `&nbsp;` or a number"),
                        )
                    }
                }
            } else {
                let (cp, used) = shape::utf8(rest);
                (cp, used.max(1))
            };
            self.tchar(cp, i, &cst, cur, &mut nch, &mut size, &mut space, font)?;
            i += used;
        }
        if nch == 0 {
            return Ok(());
        }
        // Shaped as one run: one font, one size, one script.
        let mut script = shape::Script::Common;
        for k in 0..nch {
            let cp = self.tch[k].cp;
            self.tcps[k] = cp;
            let sc = shape::script_of(cp);
            let drawn = matches!(
                sc,
                shape::Script::Common
                    | shape::Script::Latin
                    | shape::Script::Greek
                    | shape::Script::Cyrillic
            );
            if !drawn
                || (sc != shape::Script::Common && script != shape::Script::Common && sc != script)
            {
                return fail(
                    t.at,
                    msg!(b"SVG text in a script other than Latin, Greek or Cyrillic, or mixing them, is not drawn by Prism yet"),
                );
            }
            if sc != shape::Script::Common {
                script = sc;
            }
            if !pack.has(cp) {
                return fail(
                    t.at,
                    msg!(b"a character in SVG text its font has no glyph for (a browser would draw it from another font)"),
                );
            }
        }
        let face = shape::Face::new(pack);
        shape::shape_run(
            &face,
            crate::document::fixed::at(&self.tcps, ..nch),
            script,
            &shape::Features::defaults(),
            &mut self.tbuf,
        );
        if self.tbuf.overflowed {
            return fail(
                t.at,
                msg!(b"more glyphs in one SVG `<text>` than Prism holds (256)"),
            );
        }
        let unit = size / pack.units_per_em.max(1) as f64;
        // Each character's advance: its cluster's, on its first character.
        let mut starts = [false; MAX_TEXT];
        for j in 0..self.tbuf.len {
            let g = self.tbuf.glyphs[j];
            let k = (g.cluster as usize).min(nch - 1);
            (*crate::document::fixed::at_mut(&mut starts[..], k)) = true;
            self.tch[k].adv += g.x_advance as f64 * unit;
        }
        // `textLength` as the reference browser spaces it: what it lacks of the
        // advances' sum, shared among the characters after the first
        // (each of them where the text starts with white space, which
        // collapses away), added to each advance.
        let mut adj = 0.0;
        if let Some(l) = goal {
            if starts[..nch].iter().any(|&f| !f) {
                return fail(
                    t.at,
                    msg!(b"`textLength` on SVG text with a ligature or cluster is not drawn by Prism yet"),
                );
            }
            let gaps = nch - 1 + self.tlead as usize;
            if gaps > 0 {
                let sum: f64 = self.tch[..nch].iter().map(|c| c.adv).sum();
                adj = (l - sum) / gaps as f64;
            }
        }
        // Positions (SVG 2 §11.8.3), and where each anchored chunk starts.
        let (mut cx, mut cy) = (0.0f64, 0.0f64);
        for (k, &first) in starts.iter().enumerate().take(nch) {
            let x = self.text_pos(mem, nsp, k, b"x", pct.0)?;
            let y = self.text_pos(mem, nsp, k, b"y", pct.1)?;
            let dx = self.text_pos(mem, nsp, k, b"dx", pct.0)?;
            let dy = self.text_pos(mem, nsp, k, b"dy", pct.1)?;
            let placed = x.is_some() || y.is_some() || dx.is_some() || dy.is_some();
            if !first && placed {
                return fail(
                    t.at,
                    msg!(b"a position given to a character inside a ligature or cluster in SVG text is not drawn by Prism yet"),
                );
            }
            if let Some(x) = x {
                cx = x;
            }
            if let Some(y) = y {
                cy = y;
            }
            cx += dx.unwrap_or(0.0);
            cy += dy.unwrap_or(0.0);
            let c = &mut self.tch[k];
            c.chunk = k == 0 || x.is_some() || y.is_some();
            c.x = cx;
            c.y = cy;
            cx += c.adv + adj;
        }
        // Anchoring (SVG 2 §11.8.3, "Apply anchoring").
        let mut k0 = 0;
        while k0 < nch {
            let mut k1 = k0 + 1;
            while k1 < nch && !self.tch[k1].chunk {
                k1 += 1;
            }
            let (mut a, mut b) = (f64::MAX, f64::MIN);
            for c in crate::document::fixed::at(&self.tch, k0..k1) {
                a = a.min(c.x).min(c.x + c.adv);
                b = b.max(c.x).max(c.x + c.adv);
            }
            let x0 = self.tch[k0].x;
            let shift = match self.tch[k0].anchor {
                ANCHOR_MIDDLE => x0 - (a + b) / 2.0,
                ANCHOR_END => x0 - b,
                _ => x0 - a,
            };
            for c in &mut self.tch[k0..k1] {
                c.x += shift;
            }
            k0 = k1;
        }
        // Drawn from the strike at the device size.
        if ctm.b != 0.0 || ctm.c != 0.0 || ctm.a <= 0.0 || abs(ctm.a - ctm.d) > 1e-9 * ctm.a {
            return fail(
                t.at,
                msg!(b"SVG text under a rotation, skew, flip or non-uniform scale is not drawn by Prism yet"),
            );
        }
        let dev = size * ctm.a;
        let ppem = floor(dev + 0.5);
        if ppem < 1.0 || ppem > u16::MAX as f64 || abs(dev - ppem) > 1e-6 * ppem {
            return fail(
                t.at,
                msg!(b"SVG text whose size is not a whole number of device pixels at a scale the build serves (glyph strikes are whole pixels per em)"),
            );
        }
        let Some(strike) = pack.strike(ppem as u16) else {
            return fail(
                t.at,
                msg!(b"a glyph pack SVG text uses has no strike at its device size at a scale the build serves: add the size to the pack's `sizes` (and the scale to its `scales`)"),
            );
        };
        let format = pack.format;
        if format != gp::FORMAT_A1 && format != gp::FORMAT_A8 {
            return fail(
                t.at,
                msg!(b"SVG text in a colour font is not drawn by Prism yet"),
            );
        }
        let a1 = format == gp::FORMAT_A1;
        let (w, h) = (self.w as i64, self.h as i64);
        let mut pen = 0i32;
        for j in 0..self.tbuf.len {
            let g = self.tbuf.glyphs[j];
            if j == 0 || self.tbuf.glyphs[j - 1].cluster != g.cluster {
                pen = 0;
            }
            let ch = self.tch[(g.cluster as usize).min(nch - 1)];
            let gx = ch.x + (pen + g.x_offset) as f64 * unit;
            let gy = ch.y - g.y_offset as f64 * unit;
            pen += g.x_advance;
            let Some(c) = ch.colour else {
                continue;
            };
            let Some(b) = strike.bitmap(g.id, format) else {
                continue;
            };
            if b.w == 0 || b.h == 0 {
                continue;
            }
            let (dx, dy) = ctm.apply(gx, gy);
            let ox = floor(dx + 0.5) as i64 + b.left as i64;
            let oy = floor(dy + 0.5) as i64 - b.top as i64;
            let (bw, bh) = (b.w as i64, b.h as i64);
            // A viewport that clips (a `symbol`'s): Prism draws no clip.
            for cl in crate::document::fixed::at(&self.clips, ..self.nclip) {
                let eps = 1e-6 * (1.0 + cl.w + cl.h);
                for (px, py) in [(ox, oy), (ox + bw, oy), (ox, oy + bh), (ox + bw, oy + bh)] {
                    let (u, v) = cl.inv.apply(px as f64, py as f64);
                    let before = !cl.origin && (u < -eps || v < -eps);
                    if before || u > cl.w + eps || v > cl.h + eps {
                        return fail(
                            t.at,
                            msg!(b"text passing the viewport of the `<symbol>` or `<svg>` that holds it, which clips it there: Prism draws no clip yet (`overflow=\"visible\"` draws it whole)"),
                        );
                    }
                }
            }
            let row_bytes = if a1 {
                (bw as usize).div_ceil(8)
            } else {
                bw as usize
            };
            let buf = if self.in_layer {
                &mut self.layer
            } else {
                &mut self.px
            };
            for gy in 0..bh {
                let py = oy + gy;
                if py < 0 || py >= h {
                    continue;
                }
                let src = gy as usize * row_bytes;
                for gx in 0..bw {
                    let px = ox + gx;
                    if px < 0 || px >= w {
                        continue;
                    }
                    let cov = if a1 {
                        let byte = *crate::document::fixed::at(b.data, src + gx as usize / 8);
                        if byte & (0x80 >> (gx % 8)) != 0 {
                            255
                        } else {
                            0
                        }
                    } else {
                        (*crate::document::fixed::at(b.data, src + gx as usize)) as u32
                    };
                    let a = (c[3] as u32 * cov + 127) / 255;
                    if a == 0 {
                        continue;
                    }
                    let o = ((py * w + px) * 4) as usize;
                    let na = 255 - a;
                    for k in 0..3 {
                        let d = (*crate::document::fixed::at(&buf[..], o + k)) as u32;
                        buf[o + k] = ((c[k] as u32 * a + d * na + 127) / 255) as u8;
                    }
                    let d = (*crate::document::fixed::at(&buf[..], o + 3)) as u32;
                    buf[o + 3] = ((255 * a + d * na + 127) / 255) as u8;
                }
            }
        }
        Ok(())
    }

    /// One character of a `<text>`, in style `st`, inside span `span`:
    /// white space collapsed (a run of it is one space, none at the
    /// start; one at the end is dropped by never being followed).
    #[allow(
        clippy::too_many_arguments,
        reason = "a character, its place, style and span, and the text's running state"
    )]
    fn tchar(
        &mut self,
        cp: u32,
        at: usize,
        st: &St,
        span: usize,
        nch: &mut usize,
        size: &mut f64,
        space: &mut Option<(St, usize)>,
        font: TextFont,
    ) -> Result<(), Fail> {
        if matches!(cp, 0x20 | 0x09 | 0x0A | 0x0D) {
            if *nch > 0 && space.is_none() {
                *space = Some((*st, span));
            }
            self.tlead |= *nch == 0;
            return Ok(());
        }
        if let Some((sst, _)) = space.take() {
            self.tput(0x20, at, &sst, nch, size, font)?;
        }
        self.tput(cp, at, st, nch, size, font)
    }

    /// Append character `cp` in style `st`.
    fn tput(
        &mut self,
        cp: u32,
        at: usize,
        st: &St,
        nch: &mut usize,
        size: &mut f64,
        font: TextFont,
    ) -> Result<(), Fail> {
        if let Some(f) = st.text_bad {
            return Err(f);
        }
        if matches!(cp, 0x061C | 0x200E | 0x200F | 0x202A..=0x202E | 0x2066..=0x2069) {
            return fail(
                at,
                msg!(b"a bidi control in SVG text is not laid out by Prism yet"),
            );
        }
        if matches!(st.fill, Paint::Url(_)) {
            return fail(
                at,
                msg!(b"SVG text painted with a gradient or pattern is not drawn by Prism yet"),
            );
        }
        if st.stroke != Paint::None && st.width > 0.0 && st.stroke_op > 0.0 {
            return fail(at, msg!(b"a stroke on SVG text is not drawn by Prism yet"));
        }
        let sz = if st.font_size > 0.0 {
            st.font_size
        } else {
            font.size
        };
        if *nch == 0 {
            *size = sz;
        } else if sz != *size {
            return fail(
                at,
                msg!(b"a `font-size` that changes inside SVG text is not drawn by Prism yet"),
            );
        }
        if *nch == MAX_TEXT {
            return fail(
                at,
                msg!(b"more characters in one SVG `<text>` than Prism holds (256)"),
            );
        }
        let colour = if st.visible {
            self.resolve(st.fill, st.fill_op, st.color)
        } else {
            None
        };
        self.tch[*nch] = TChar {
            cp,
            colour,
            anchor: st.anchor,
            ..TChar::default()
        };
        *nch += 1;
        Ok(())
    }

    /// Character `k`'s `name` (`x`, `y`, `dx`, `dy`): from the innermost
    /// span holding it whose list has an item for it.
    fn text_pos(
        &self,
        mem: &[u8],
        nsp: usize,
        k: usize,
        name: &[u8],
        pct_of: f64,
    ) -> Result<Option<f64>, Fail> {
        for sp in self.tspans[..nsp].iter().rev() {
            if k < sp.start || k >= sp.end {
                continue;
            }
            let Some(v) = attr(
                crate::document::fixed::at(mem, sp.attrs.0..sp.attrs.1),
                name,
            ) else {
                continue;
            };
            match list_item(v, k - sp.start, pct_of) {
                Some(Some(l)) => return Ok(Some(l)),
                Some(None) => {
                    return fail(
                        sp.attrs.0,
                        msg!(b"an SVG text position is a list of numbers, lengths or percentages"),
                    )
                }
                None => {}
            }
        }
        Ok(None)
    }
}

impl super::C {
    /// The font an SVG's text is drawn in, as [`TextFont`] holds it: the
    /// first face of what element `e` (an inline `<svg>`) inherits, else
    /// (an SVG file, an image) the user agent's initial font. Its pack
    /// (`NO_FACE`: none), size in CSS px, and why it cannot be drawn.
    pub(super) fn svg_font(&self, e: Option<u16>) -> (u8, f64, u8) {
        use super::fonts::{COMPUTED0, FS_NORMAL};
        const NO_FACE: u8 = super::super::document::NO_FACE;
        let f = e.map_or(COMPUTED0, |e| self.els[e as usize].font);
        let size = f.size as f64 / 64.0;
        let Some((wmax, style, pack, rule)) = self.first_face(&f).filter(|x| x.2 != NO_FACE) else {
            return (NO_FACE, size, FONT_NO_FAMILY);
        };
        let why = if f.weight >= 600 && wmax < 600 && f.synth_weight {
            FONT_BOLD
        } else if f.style != FS_NORMAL && style == FS_NORMAL && f.synth_style {
            FONT_SLANT
        } else if f.flags != 0 || f.settings.n > 0 || self.ranged(rule) {
            FONT_FEATURES
        } else {
            FONT_OK
        };
        (pack, size, why)
    }
}
