//! Colours (CSS Color 4 §4-§10, CSS Color 5 §2-§4) as the reference browser parses
//! and draws them: hex colours, named colours, `transparent`; `rgb()`,
//! `hsl()`, `hwb()`, `lab()`, `lch()`, `oklab()`, `oklch()` and `color()`
//! in either syntax (the legacy comma one for `rgb` and `hsl` alone), each
//! component a number, a percentage, an angle (`deg`, `grad`, `rad`,
//! `turn`) at a hue, `none` (0), or a math function; relative colours
//! (`from <colour>`, the origin's channels by keyword); `color-mix()` of
//! one or more colours in any space the reference browser mixes in, hues as asked;
//! `light-dark()`, the light colour (the caller refuses it where a
//! `color-scheme` is set). Out of gamut channels are clipped when drawn
//! (`bytes`), as the reference browser draws them.
//!
//! A colour Prism does not resolve is either one the reference browser drops as invalid
//! (`Err(true)`: a hex colour of the wrong length or digits; a colour
//! function's arguments in no form the reference browser takes, `CSS.supports` false
//! there), which the parser drops (`colour_invalid`), or one Prism refuses
//! (`Err(false)`: system colours, `currentColor` where it is not known, a
//! math function Prism does not evaluate, `none` mixed).

use super::*;

/// A colour: gamma-encoded sRGB red, green and blue, then alpha, each in
/// 0..255, unclipped until drawn.
pub(super) type Col = [f64; 4];

type M = [[f64; 3]; 3];

// Spaces: `color()`'s ten (0..9, in `SPACES` order), then the functions'.
const SP_LAB: u8 = 10;
const SP_LCH: u8 = 11;
const SP_OKLAB: u8 = 12;
const SP_OKLCH: u8 = 13;
const SP_HSL: u8 = 14;
const SP_HWB: u8 = 15;
/// `rgb()`: sRGB in 0..255.
const SP_RGB: u8 = 16;
/// `color()`, its space the first argument.
const SP_COLOR: u8 = 17;

/// One string, not a table of them (a module holds no pointers).
const SPACES: &[u8] = b"srgb,srgb-linear,display-p3,a98-rgb,prophoto-rgb,rec2020,xyz,xyz-d50,xyz-d65,display-p3-linear,lab,lch,oklab,oklch,hsl,hwb";

fn space(name: &[u8]) -> Option<u8> {
    SPACES
        .split(|&c| c == b',')
        .position(|n| n.eq_ignore_ascii_case(name))
        .map(|k| k as u8)
}

/// `v` as eight bits a channel, as the reference browser draws it; `None` where it is
/// no colour Prism resolves.
pub(super) fn color(v: &[u8]) -> Option<[u8; 4]> {
    colour(v, None).ok().map(bytes)
}

/// A colour clipped and rounded to eight bits a channel, halves up.
pub(super) fn bytes(c: Col) -> [u8; 4] {
    c.map(|x| nearest(x.clamp(0.0, 255.0)) as u8)
}

/// CSS's initial `color` (the reference browser's default foreground).
pub(super) const BLACK: Col = [0.0, 0.0, 0.0, 255.0];

/// `color: v` where the parent's colour is `pc`: `inherit`, `unset` and
/// `currentColor` are it, `initial` black.
pub(super) fn fg_word(v: &[u8], pc: Col) -> Option<Col> {
    if v.eq_ignore_ascii_case(b"inherit") || v.eq_ignore_ascii_case(b"unset") {
        return Some(pc);
    }
    if v.eq_ignore_ascii_case(b"initial") {
        return Some(BLACK);
    }
    colour(v, Some(pc)).ok()
}

/// Whether property `p` is a colour, whose math functions are the
/// colour's (not lengths).
pub(super) fn colour_prop(p: &[u8]) -> bool {
    p == b"color" || p.ends_with(b"-color")
}

/// Whether the reference browser drops colour value `v` as invalid (`CSS.supports`
/// false): one of its colours (a shorthand's, `border-color: a b`, are
/// several) is.
pub(super) fn colour_invalid(v: &[u8]) -> bool {
    let (mut depth, mut s) = (0u8, 0);
    for i in 0..=v.len() {
        let c = v.get(i).copied().unwrap_or(b' ');
        if c == b'(' {
            depth += 1;
        } else if c == b')' {
            depth = depth.saturating_sub(1);
        } else if depth == 0 && is_space(c) {
            if i > s && matches!(colour(fixed::at(v, s..i), None), Err(true)) {
                return true;
            }
            s = i + 1;
        }
    }
    false
}

/// Colour `v`, `cur` the current colour where it is known (`currentColor`).
pub(super) fn colour(v: &[u8], cur: Option<Col>) -> Result<Col, bool> {
    let v = trim(v);
    if v.eq_ignore_ascii_case(b"transparent") {
        return Ok([0.0; 4]);
    }
    if v.eq_ignore_ascii_case(b"currentcolor") {
        return cur.ok_or(false);
    }
    if let Some(h) = v.strip_prefix(b"#") {
        let k = match h.len() {
            3 | 4 => 1,
            6 | 8 => 2,
            _ => return Err(true),
        };
        let mut out = [255.0; 4];
        for (j, o) in out.iter_mut().enumerate().take(h.len() / k) {
            let d = |i: usize| hex(*fixed::at(h, i)).map(|x| x as f64).ok_or(true);
            *o = if k == 1 {
                d(j)? * 17.0
            } else {
                d(2 * j)? * 16.0 + d(2 * j + 1)?
            };
        }
        return Ok(out);
    }
    let Some(open) = v.iter().position(|&c| c == b'(') else {
        let rgb = named_colour(v).ok_or(false)?;
        return Ok([
            (rgb >> 16 & 255) as f64,
            (rgb >> 8 & 255) as f64,
            (rgb & 255) as f64,
            255.0,
        ]);
    };
    if !v.ends_with(b")") {
        return Err(false);
    }
    colour_fn(
        fixed::at(v, ..open),
        fixed::at(v, open + 1..v.len() - 1),
        cur,
    )
}

/// A colour function's arguments at the top level: up to eight parts and
/// the separator before each (` `, `,` or `/`), and how many.
type Parts<'a> = (fixed::Arr<&'a [u8], 8>, fixed::Arr<u8, 8>, usize);

#[inline(never)]
fn parts(body: &[u8]) -> Result<Parts<'_>, bool> {
    let mut p = fixed::Arr::<&[u8], 8>([&[]; 8]);
    let mut sep = fixed::Arr([b' '; 8]);
    let (mut n, mut s, mut depth, mut pend) = (0, 0, 0u8, b' ');
    for i in 0..=body.len() {
        let c = body.get(i).copied().unwrap_or(b' ');
        if c == b'(' {
            depth += 1;
        } else if c == b')' {
            depth = depth.checked_sub(1).ok_or(true)?;
        }
        if depth > 0 || !(is_space(c) || c == b',' || c == b'/') {
            continue;
        }
        if i > s {
            *p.get_mut(n).ok_or(false)? = fixed::at(body, s..i);
            sep[n] = pend;
            n += 1;
            pend = b' ';
        }
        if c != b' ' && !is_space(c) {
            if n == 0 || pend != b' ' {
                return Err(true);
            }
            pend = c;
        }
        s = i + 1;
    }
    if pend != b' ' || depth > 0 {
        return Err(true);
    }
    Ok((p, sep, n))
}

/// A component: its value and kind (0 a number, 1 a percentage, 2 an
/// angle in degrees, 3 `none`). `env`: a relative colour's channels and
/// their keywords.
#[inline(never)]
fn comp(t: &[u8], hue: bool, env: Option<(&[f64; 4], &[u8])>) -> Result<(f64, u8), bool> {
    if t.eq_ignore_ascii_case(b"none") {
        return Ok((0.0, 3));
    }
    if let Some((e, names)) = env {
        if let Some(k) = names
            .split(|&c| c == b' ')
            .position(|n| n.eq_ignore_ascii_case(t))
        {
            return Ok((*fixed::at(e, k), 0));
        }
    }
    #[allow(
        clippy::manual_contains,
        reason = "slice::contains links memchr; a math function in a colour channel"
    )]
    let math = t.iter().any(|&c| c == b'(');
    if math {
        let mut i = 0;
        let q = math_term(t, &mut i, f64::NAN).ok_or(false)?;
        if i != t.len() {
            return Err(false);
        }
        return match q.kind {
            Q_NUM => Ok((q.v, 0)),
            Q_PCT => Ok((q.v, 1)),
            _ => Err(true),
        };
    }
    let u = t.len()
        - t.iter()
            .rev()
            .take_while(|c| c.is_ascii_alphabetic() || **c == b'%')
            .count();
    let (num, unit) = (fixed::at(t, ..u), fixed::at(t, u..));
    let mut i = 0;
    let q = math_term(num, &mut i, f64::NAN)
        .filter(|q| i == num.len() && q.kind == Q_NUM)
        .ok_or(true)?;
    if unit.is_empty() {
        return Ok((q.v, 0));
    }
    if unit == b"%" {
        return Ok((q.v, 1));
    }
    let per = match b"deg,grad,rad,turn"
        .split(|&c| c == b',')
        .position(|u| u.eq_ignore_ascii_case(unit))
    {
        Some(0) => 1.0,
        Some(1) => 0.9,
        Some(2) => 180.0 / core::f64::consts::PI,
        Some(3) => 360.0,
        _ => return Err(true),
    };
    if !hue {
        return Err(true);
    }
    Ok((q.v * per, 2))
}

/// The function `name(body)`.
fn colour_fn(name: &[u8], body: &[u8], cur: Option<Col>) -> Result<Col, bool> {
    let mut nb = [0u8; 10];
    if name.len() > nb.len() {
        return Err(false);
    }
    for (d, &c) in nb.iter_mut().zip(name) {
        *d = c.to_ascii_lowercase();
    }
    let fs = match as_word(&nb[..name.len()]) {
        "color-mix" => return mix(body, cur),
        "light-dark" => {
            let (a, b) = match split_commas(body)? {
                (p, 2) => (p[0], p[1]),
                _ => return Err(true),
            };
            colour(b, cur)?;
            return colour(a, cur);
        }
        "rgb" | "rgba" => SP_RGB,
        "hsl" | "hsla" => SP_HSL,
        "hwb" => SP_HWB,
        "lab" => SP_LAB,
        "lch" => SP_LCH,
        "oklab" => SP_OKLAB,
        "oklch" => SP_OKLCH,
        "color" => SP_COLOR,
        _ => return Err(false),
    };
    let (p, sep, n) = parts(body)?;
    #[allow(
        clippy::manual_contains,
        reason = "slice::contains links memchr; a comma between colour channels"
    )]
    let legacy = sep[..n].iter().any(|&c| c == b',');
    let mut k = 0;
    let mut origin = None;
    if n > 2 && p[0].eq_ignore_ascii_case(b"from") && !legacy && sep[1] == b' ' {
        origin = Some(colour(p[1], cur)?);
        k = 2;
    }
    let mut s = fs;
    if fs == SP_COLOR {
        s = space(p[k]).filter(|&s| s < SP_LAB).ok_or(true)?;
        k += 1;
    }
    let m = n - k.min(n);
    let ok = (m == 3 || m == 4)
        && (1..m).all(|j| {
            sep[k + j]
                == if legacy {
                    b','
                } else if j == 3 {
                    b'/'
                } else {
                    b' '
                }
        })
        && sep[k] == b' '
        && (!legacy || matches!(fs, SP_RGB | SP_HSL));
    if !ok {
        return Err(true);
    }
    // A relative colour's channels, by keyword.
    let xyz = matches!(s, 6..=8);
    // One string, not a table of them (a module holds no pointers).
    let names = b"h s l alpha,h w b alpha,l a b alpha,l c h alpha,x y z alpha,r g b alpha"
        .split(|&c| c == b',')
        .nth(match s {
            SP_HSL => 0,
            SP_HWB => 1,
            SP_LAB | SP_OKLAB => 2,
            SP_LCH | SP_OKLCH => 3,
            _ if xyz => 4,
            _ => 5,
        })
        .unwrap_or(&[]);
    let mut env = [0f64; 4];
    if let Some(o) = origin {
        let c = to_space(s, o);
        if risky(s, o, c, p[1]) {
            return Err(false);
        }
        env = [c[0], c[1], c[2], o[3] / 255.0].map(|x| if x.is_nan() { 0.0 } else { x });
    }
    let hue = match s {
        SP_HSL | SP_HWB => 0,
        SP_LCH | SP_OKLCH => 2,
        _ => 9,
    };
    let full = fixed::Arr::<f64, 3>(match s {
        SP_RGB => [255.0; 3],
        SP_HSL | SP_HWB => [0.0, 100.0, 100.0],
        SP_LAB => [100.0, 125.0, 125.0],
        SP_LCH => [100.0, 150.0, 0.0],
        SP_OKLAB => [1.0, 0.4, 0.4],
        SP_OKLCH => [1.0, 0.4, 0.0],
        _ => [1.0; 3],
    });
    // A relative colour's alpha is its origin's unless given.
    let mut c = fixed::Arr([0.0, 0.0, 0.0, if origin.is_some() { env[3] } else { 1.0 }]);
    let mut first = 0;
    for j in 0..m {
        let (v, kind) = comp(p[k + j], j == hue, origin.map(|_| (&env, names)))?;
        if kind == 3 && legacy
            || kind == 1 && j == hue
            || legacy && fs == SP_HSL && (j == 1 || j == 2) && kind != 1
            || legacy && fs == SP_RGB && j < 3 && j > 0 && kind != first
        {
            return Err(true);
        }
        // The reference browser draws `none` in these spaces black or grey.
        if kind == 3 && j < 3 && !matches!(s, 0 | SP_RGB | SP_HSL | SP_HWB) {
            return Err(false);
        }
        if j == 0 {
            first = kind;
        }
        c[j] = match (kind, j) {
            (1, 3) => v / 100.0,
            (1, _) => v * full[j] / 100.0,
            _ => v,
        };
    }
    if matches!(s, SP_HSL | SP_HWB) {
        if origin.is_none() {
            c[1] = c[1].clamp(0.0, 100.0);
            c[2] = c[2].clamp(0.0, 100.0);
        } else if s == SP_HWB && (c[1] < 0.0 || c[2] < 0.0 || c[1] > 100.0 || c[2] > 100.0) {
            return Err(false);
        }
    }
    let rgb = if s == SP_RGB {
        [c[0], c[1], c[2]]
    } else {
        from_space(s, [c[0], c[1], c[2]])
    };
    let out = [rgb[0], rgb[1], rgb[2], c[3].clamp(0.0, 1.0) * 255.0];
    if origin.is_some() {
        return guard(out);
    }
    // The reference browser keeps `rgb()` as eight bits a channel.
    Ok(if s == SP_RGB {
        let b = bytes(out);
        [b[0] as f64, b[1] as f64, b[2] as f64, out[3]]
    } else {
        out
    })
}

/// Whether colour `o` (written `t`) in space `s` (as `c`) is one where
/// Prism's resolution may part from the reference browser's (which keeps each colour in
/// its own space, in single precision): a colour out of gamut, a relative
/// or mixed one, or the hue of a colour that is grey or nearly, but for an
/// sRGB one exactly grey.
fn risky(s: u8, o: Col, c: [f64; 3], t: &[u8]) -> bool {
    let derived = find_ci(t, b"from") || find_ci(t, b"mix(");
    let polar_src = find_ci(t, b"hsl") || find_ci(t, b"hwb") || find_ci(t, b"lch");
    let grey = o[0] == o[1] && o[1] == o[2] && !polar_src;
    let (mut lo, mut hi) = (o[0], o[0]);
    for &x in fixed::at(&o, 1..3) {
        lo = lo.min(x);
        hi = hi.max(x);
    }
    derived
        || lo < -1e-6
        || hi > 255.0 + 1e-6
        || match s {
            SP_HSL | SP_HWB => !grey && hi - lo < 0.5,
            SP_LCH => !grey && c[1] < 0.5,
            SP_OKLCH => !grey && c[1] < 0.005,
            _ => false,
        }
}

/// `c`, unless a channel is so near a half step that single and double
/// precision may round it apart.
fn guard(c: Col) -> Result<Col, bool> {
    for &x in fixed::at(&c, ..3) {
        let f = x - svg::floor(x);
        if x > 0.0 && x < 255.0 && f > 0.48 && f < 0.52 {
            return Err(false);
        }
    }
    Ok(c)
}

/// `body` split at its top-level commas: up to eight parts, and how many.
#[inline(never)]
fn split_commas(body: &[u8]) -> Result<(fixed::Arr<&[u8], 8>, usize), bool> {
    let mut p = fixed::Arr::<&[u8], 8>([&[]; 8]);
    let (mut n, mut s, mut depth) = (0, 0, 0u8);
    for i in 0..=body.len() {
        match body.get(i).copied().unwrap_or(b',') {
            b'(' => depth += 1,
            b')' => depth = depth.saturating_sub(1),
            b',' if depth == 0 => {
                let t = trim(fixed::at(body, s..i));
                if t.is_empty() {
                    return Err(true);
                }
                *p.get_mut(n).ok_or(false)? = t;
                n += 1;
                s = i + 1;
            }
            _ => {}
        }
    }
    Ok((p, n))
}

/// `color-mix()` (CSS Color 5 §2): its colours, each perhaps with a
/// percentage (0 to 100), in a space (Oklab when none is named), hues by
/// the method named; as the reference browser mixes them: weights normalised to their sum
/// (alpha times it where it is under 1), each channel but a hue
/// premultiplied, a missing hue (an achromatic colour's) the others'.
fn mix(body: &[u8], cur: Option<Col>) -> Result<Col, bool> {
    let (args, na) = split_commas(body)?;
    let (mut sp, mut how, mut first) = (SP_OKLAB, 0, 0);
    let (p, _, pn) = parts(args[0])?;
    if p[0].eq_ignore_ascii_case(b"in") {
        sp = space(p[1]).ok_or(true)?;
        if pn == 4 && sp >= SP_LCH && sp != SP_OKLAB && p[3].eq_ignore_ascii_case(b"hue") {
            how = b"shorter,longer,increasing,decreasing"
                .split(|&c| c == b',')
                .position(|m| m.eq_ignore_ascii_case(p[2]))
                .ok_or(true)?;
        } else if pn != 2 {
            return Err(true);
        }
        first = 1;
    }
    let n = na - first;
    // Three or more are mixed pairwise by the reference browser, which Prism does not.
    if n == 0 || n > 2 {
        return Err(n == 0);
    }
    let hue = match sp {
        SP_HSL | SP_HWB => 0,
        SP_LCH | SP_OKLCH => 2,
        _ => 9,
    };
    let mut cs = fixed::Arr([fixed::Arr([0f64; 4]); 2]);
    let mut ws = fixed::Arr([-1f64; 2]);
    for j in 0..n {
        let (q, _, qn) = parts(args[first + j])?;
        let mut col = None;
        for t in fixed::at(&q, ..qn) {
            match comp(t, false, None) {
                Ok((v, 1)) if ws[j] < 0.0 => {
                    if !(0.0..=100.0).contains(&v) {
                        return Err(true);
                    }
                    ws[j] = v / 100.0;
                }
                _ if col.is_none() => {
                    if find_ci(t, b"none") {
                        return Err(false);
                    }
                    col = Some(colour(t, cur)?);
                }
                _ => return Err(true),
            }
        }
        let c = col.ok_or(true)?;
        let v = to_space(sp, c);
        if risky(sp, c, v, args[first + j]) {
            return Err(false);
        }
        cs[j] = fixed::Arr([v[0], v[1], v[2], c[3] / 255.0]);
    }
    // Weights: one not given is the rest of 100%.
    if n == 1 {
        ws[1] = 0.0;
    }
    if ws[1] < 0.0 {
        ws[1] = if ws[0] < 0.0 {
            0.5
        } else {
            (1.0 - ws[0]).max(0.0)
        };
    }
    if ws[0] < 0.0 {
        ws[0] = if n == 1 { 1.0 } else { (1.0 - ws[1]).max(0.0) };
    }
    let total = ws[0] + ws[1];
    if total == 0.0 {
        return Err(true);
    }
    // Hues: a missing one the other's, then fixed by the method.
    if hue < 3 {
        let [h0, h1] = [cs[0][hue], cs[1][hue]].map(|h| h - 360.0 * svg::floor(h / 360.0));
        let (h0, h1) = match (h0.is_nan(), h1.is_nan() || n == 1) {
            (true, true) => (0.0, 0.0),
            (true, false) => (h1, h1),
            (false, true) => (h0, h0),
            _ => (h0, fix_hue(h0, h1, how)),
        };
        cs[0][hue] = h0;
        cs[1][hue] = h1;
    }
    let mut out = [0f64; 4];
    for (c, &w) in cs.iter().zip(ws.iter()) {
        let w = w / total;
        for k in 0..3 {
            out[k] += c[k] * w * if k == hue { 1.0 } else { c[3] };
        }
        out[3] += c[3] * w;
    }
    let al = out[3];
    for (k, o) in out.iter_mut().enumerate().take(3) {
        if k != hue && al != 0.0 {
            *o /= al;
        }
    }
    let rgb = from_space(sp, [out[0], out[1], out[2]]);
    let a = nearest((al * total.min(1.0)).clamp(0.0, 1.0) * 1000.0) as f64 / 1000.0;
    guard([rgb[0], rgb[1], rgb[2], a * 255.0])
}

/// Hue `h` against the previous one `p`, by interpolation method `how`.
fn fix_hue(p: f64, h: f64, how: usize) -> f64 {
    let d = h - p;
    match how {
        0 if d > 180.0 => h - 360.0,
        0 if d < -180.0 => h + 360.0,
        1 if d > 0.0 && d < 180.0 => h - 360.0,
        1 if d > -180.0 && d <= 0.0 => h + 360.0,
        2 if h < p => h + 360.0,
        3 if p < h => h - 360.0,
        _ => h,
    }
}

/// Whether `h` holds `n`, ASCII case ignored.
#[inline(never)]
pub(super) fn find_ci(h: &[u8], n: &[u8]) -> bool {
    h.windows(n.len()).any(|w| w.eq_ignore_ascii_case(n))
}

// --- Conversions ---------------------------------------------------------

/// XYZ to linear sRGB, and D50 to D65 (Bradford).
const XYZ_SRGB: M = [
    [3.2409699419045226, -1.537383177570094, -0.4986107602930034],
    [-0.9692436362808796, 1.8759675015077202, 0.04155505740717559],
    [
        0.05563007969699366,
        -0.20397695888897652,
        1.0569715142428786,
    ],
];
const D50_D65: M = [
    [0.955473421488075, -0.02309845494876471, 0.06325924320057072],
    [
        -0.0283697093338637,
        1.0099953980813041,
        0.021041441191917323,
    ],
    [
        0.012314014864481998,
        -0.020507649298898964,
        1.330365926242124,
    ],
];
const ID: M = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
/// OKLab to cone responses (cube roots), and cone responses to linear sRGB.
const OK_LMS: M = [
    [1.0, 0.3963377773761749, 0.2158037573099136],
    [1.0, -0.1055613458156586, -0.0638541728258133],
    [1.0, -0.0894841775298119, -1.2914855480194092],
];
const OK_RGB: M = [
    [4.0767416621, -3.3077115913, 0.2309699292],
    [-1.2684380046, 2.6097574011, -0.3413193965],
    [-0.0041960863, -0.7034186147, 1.7076147010],
];

/// The linear RGB space `s` (0..9) to linear sRGB, each product taken
/// when Prism builds (the same operations, so the same bits).
#[inline(never)]
fn rgb_m(s: u8) -> M {
    const P3: M = mul_m(
        &XYZ_SRGB,
        &[
            [0.4865709486482162, 0.26566769316909306, 0.1982172852343625],
            [0.2289745640697488, 0.6917385218365064, 0.079286914093745],
            [0.0, 0.04511338185890264, 1.043944368900976],
        ],
    );
    const A98: M = mul_m(
        &XYZ_SRGB,
        &[
            [0.5766690429101305, 0.1855582379065463, 0.1882286462349947],
            [0.29734497525053605, 0.6273635662554661, 0.0752914584939978],
            [0.02703136138641234, 0.07068885253582723, 0.9913375368376388],
        ],
    );
    const PROPHOTO: M = mul_m(
        &XYZ_SRGB,
        &mul_m(
            &D50_D65,
            &[
                [0.7977604896723027, 0.13518583717574031, 0.0313493495815248],
                [
                    0.2880711282292934,
                    0.7118432178101014,
                    0.00008565396060525902,
                ],
                [0.0, 0.0, 0.8251046025104601],
            ],
        ),
    );
    const REC2020: M = mul_m(
        &XYZ_SRGB,
        &[
            [0.6369580483012914, 0.14461690358620832, 0.1688809751641721],
            [0.2627002120112671, 0.6779980715188708, 0.05930171646986196],
            [0.0, 0.028072693049087428, 1.060985057710791],
        ],
    );
    const XYZ: M = mul_m(&XYZ_SRGB, &ID);
    match s {
        0 | 1 => ID,
        2 | 9 => P3,
        3 => A98,
        4 => PROPHOTO,
        5 => REC2020,
        7 => XYZ_D50,
        _ => XYZ,
    }
}

/// XYZ to linear sRGB.
const XYZ_D50: M = mul_m(&XYZ_SRGB, &D50_D65);

/// `a b`, for constants (`mat3`'s operations in its order).
const fn mul_m(a: &M, b: &M) -> M {
    let mut t = [[0.0; 3]; 3];
    let mut i = 0;
    while i < 3 {
        let mut j = 0;
        while j < 3 {
            t[i][j] = a[i][0] * b[0][j] + a[i][1] * b[1][j] + a[i][2] * b[2][j];
            j += 1;
        }
        i += 1;
    }
    t
}

#[inline(never)]
fn inv3(m: &M) -> M {
    let c = |i: usize, j: usize| {
        let (a, b) = ((i + 1) % 3, (i + 2) % 3);
        let (x, y) = ((j + 1) % 3, (j + 2) % 3);
        m[a][x] * m[b][y] - m[a][y] * m[b][x]
    };
    let det = m[0][0] * c(0, 0) + m[0][1] * c(0, 1) + m[0][2] * c(0, 2);
    let mut r = [[0.0; 3]; 3];
    for (i, row) in r.iter_mut().enumerate() {
        for (j, x) in row.iter_mut().enumerate() {
            *x = c(j, i) / det;
        }
    }
    r
}

#[inline(never)]
fn mat3(m: &M, v: [f64; 3]) -> [f64; 3] {
    let mut r = [0.0; 3];
    for i in 0..3 {
        r[i] = m[i][0] * v[0] + m[i][1] * v[1] + m[i][2] * v[2];
    }
    r
}

/// Space `s`'s transfer function, decoding (to linear light) or encoding;
/// odd about zero.
#[inline(never)]
fn tf(s: u8, x: f64, decode: bool) -> f64 {
    let a = if x < 0.0 { -x } else { x };
    const A: f64 = 1.09929682680944;
    const B: f64 = 0.018053968510807;
    let y = match (s, decode) {
        (0 | 2, true) if a <= 0.04045 => a / 12.92,
        (0 | 2, true) => svg::spow((a + 0.055) / 1.055, 2.4),
        (0 | 2, false) => return gamma(x),
        (3, _) => svg::spow(a, if decode { 563.0 / 256.0 } else { 256.0 / 563.0 }),
        (4, true) if a <= 16.0 / 512.0 => a / 16.0,
        (4, true) => svg::spow(a, 1.8),
        (4, false) if a < 1.0 / 512.0 => a * 16.0,
        (4, false) => svg::spow(a, 1.0 / 1.8),
        (5, true) if a < B * 4.5 => a / 4.5,
        (5, true) => svg::spow((a + A - 1.0) / A, 1.0 / 0.45),
        (5, false) if a < B => a * 4.5,
        (5, false) => A * svg::spow(a, 0.45) - (A - 1.0),
        _ => a,
    };
    if x < 0.0 {
        -y
    } else {
        y
    }
}

/// A colour in space `s` (its own units: `hsl()`'s degrees and 0..100,
/// `lab()`'s, `color()`'s 0..1) as gamma-encoded sRGB in 0..255,
/// unclipped: `hsl` and `hwb` in single precision as the reference browser computes them.
#[inline(never)]
fn from_space(s: u8, c: [f64; 3]) -> [f64; 3] {
    match s {
        SP_HSL | SP_HWB => {
            let [h, x, y] = c.map(|v| v as f32);
            let v = if s == SP_HWB {
                hwb_rgb(h, x, y)
            } else {
                hsl_rgb(h, x, y)
            };
            v.map(|v| (v.clamp(0.0, 1.0) * 255.0) as f64)
        }
        SP_LAB..=SP_OKLCH => {
            let (l, mut a, mut b) = (c[0], c[1], c[2]);
            if s == SP_LCH || s == SP_OKLCH {
                let (sn, co) = svg::sincos(b * core::f64::consts::PI / 180.0);
                (a, b) = (a.max(0.0) * co, a.max(0.0) * sn);
            }
            let v = if s >= SP_OKLAB {
                oklab_rgb(l.clamp(0.0, 1.0), a, b)
            } else {
                lab_rgb(l.clamp(0.0, 100.0), a, b)
            };
            v.map(|x| x * 255.0)
        }
        0 => c.map(|x| x * 255.0),
        _ => mat3(&rgb_m(s), c.map(|x| tf(s, x, true))).map(|x| gamma(x) * 255.0),
    }
}

/// Colour `o` in space `s`'s units (`from_space`'s inverse); a hue
/// missing (NaN) where the reference browser makes it so: an achromatic colour's.
#[inline(never)]
fn to_space(s: u8, o: Col) -> [f64; 3] {
    let rgb = [o[0] / 255.0, o[1] / 255.0, o[2] / 255.0];
    let lin = rgb.map(|x| tf(0, x, true));
    match s {
        SP_HSL | SP_HWB => {
            let max = rgb[0].max(rgb[1]).max(rgb[2]);
            let min = rgb[0].min(rgb[1]).min(rgb[2]);
            let d = max - min;
            let l = (max + min) / 2.0;
            let h = if d == 0.0 {
                f64::NAN
            } else if max == rgb[0] {
                (rgb[1] - rgb[2]) / d + if rgb[1] < rgb[2] { 6.0 } else { 0.0 }
            } else if max == rgb[1] {
                (rgb[2] - rgb[0]) / d + 2.0
            } else {
                (rgb[0] - rgb[1]) / d + 4.0
            } * 60.0;
            if s == SP_HWB {
                return [h, min * 100.0, (1.0 - max) * 100.0];
            }
            let sat = if d == 0.0 || l == 0.0 || l == 1.0 {
                0.0
            } else {
                (max - l) / l.min(1.0 - l)
            };
            [h, sat * 100.0, l * 100.0]
        }
        SP_LAB | SP_LCH => {
            const K: f64 = 24389.0 / 27.0;
            const E: f64 = 216.0 / 24389.0;
            let xyz = mat3(&inv3(&XYZ_D50), lin);
            let w = [0.3457 / 0.3585, 1.0, (1.0 - 0.3457 - 0.3585) / 0.3585];
            let f = [0, 1, 2].map(|i| {
                let t = (*fixed::at(&xyz[..], i)) / w[i];
                if t > E {
                    cbrt(t)
                } else {
                    (K * t + 16.0) / 116.0
                }
            });
            let lab = [
                116.0 * f[1] - 16.0,
                500.0 * (f[0] - f[1]),
                200.0 * (f[1] - f[2]),
            ];
            if s == SP_LCH {
                polar(lab, 0.001)
            } else {
                lab
            }
        }
        SP_OKLAB | SP_OKLCH => {
            let lms = mat3(&inv3(&OK_RGB), lin).map(cbrt);
            let lab = mat3(&inv3(&OK_LMS), lms);
            if s == SP_OKLCH {
                polar(lab, 1e-5)
            } else {
                lab
            }
        }
        0 => rgb,
        SP_RGB => [o[0], o[1], o[2]],
        _ => mat3(&inv3(&rgb_m(s)), lin).map(|x| tf(s, x, false)),
    }
}

/// Rectangular `[l, a, b]` as `[l, chroma, hue]`, the hue missing where
/// the chroma is under `e`.
#[inline(never)]
fn polar(c: [f64; 3], e: f64) -> [f64; 3] {
    let ch = svg::sqrt(c[1] * c[1] + c[2] * c[2]);
    let h = if ch < e {
        f64::NAN
    } else {
        let mut h = svg::atan2(c[2], c[1]) * 180.0 / core::f64::consts::PI;
        if h < 0.0 {
            h += 360.0;
        }
        h
    };
    [c[0], ch, h]
}

/// The cube root, from the exponent and Newton's method; odd about zero.
#[inline(never)]
fn cbrt(p: f64) -> f64 {
    if p == 0.0 {
        return 0.0;
    }
    let a = if p < 0.0 { -p } else { p };
    let mut x = f64::from_bits(a.to_bits() / 3 + (0x3FF0_0000_0000_0000u64 / 3) * 2);
    for _ in 0..8 {
        x -= (x * x * x - a) / (3.0 * x * x);
    }
    if p < 0.0 {
        -x
    } else {
        x
    }
}

/// HSL to sRGB in [0, 1], as the reference browser computes it, in single
/// precision: the reference browser's channels at a half step round as its do.
#[inline(never)]
fn hsl_rgb(h: f32, s: f32, l: f32) -> [f32; 3] {
    let (s, l) = (s / 100.0, l / 100.0);
    let t2 = if l <= 0.5 {
        l * (s + 1.0)
    } else {
        l + s - l * s
    };
    let t1 = l * 2.0 - t2;
    let channel = |h: f32| {
        let q = h / 360.0;
        let fl = q as i64 as f32;
        let h = h - 360.0 * if fl > q { fl - 1.0 } else { fl };
        if h * 6.0 < 360.0 {
            t1 + (t2 - t1) * h / 60.0
        } else if h * 2.0 < 360.0 {
            t2
        } else if h * 3.0 < 720.0 {
            t1 + (t2 - t1) * (240.0 - h) / 60.0
        } else {
            t1
        }
    };
    [channel(h + 120.0), channel(h), channel(h - 120.0)]
}

/// HWB to sRGB in [0, 1], as the reference browser computes it.
fn hwb_rgb(h: f32, w: f32, b: f32) -> [f32; 3] {
    let (w, b) = (w.max(0.0) / 100.0, b.max(0.0) / 100.0);
    if w + b >= 1.0 {
        return [w / (w + b); 3];
    }
    let [r, g, bl] = hsl_rgb(h, 100.0, 50.0);
    let x = 1.0 - w - b;
    [r * x + w, g * x + w, bl * x + w]
}

/// CIE Lab to gamma-encoded sRGB, unclipped (CSS Color 4 §18).
#[inline(never)]
fn lab_rgb(l: f64, a: f64, b: f64) -> [f64; 3] {
    const K: f64 = 24389.0 / 27.0;
    const E: f64 = 216.0 / 24389.0;
    let f1 = (l + 16.0) / 116.0;
    let (f0, f2) = (a / 500.0 + f1, f1 - b / 200.0);
    let inv = |f: f64| {
        if f * f * f > E {
            f * f * f
        } else {
            (116.0 * f - 16.0) / K
        }
    };
    let y = if l > K * E { f1 * f1 * f1 } else { l / K };
    let d50 = [
        0.3457 / 0.3585 * inv(f0),
        y,
        (1.0 - 0.3457 - 0.3585) / 0.3585 * inv(f2),
    ];
    mat3(&XYZ_SRGB, mat3(&D50_D65, d50)).map(gamma)
}

/// OKLab to gamma-encoded sRGB, unclipped (CSS Color 4 §18).
#[inline(never)]
fn oklab_rgb(l: f64, a: f64, b: f64) -> [f64; 3] {
    let lms = mat3(&OK_LMS, [l, a, b]).map(|x| x * x * x);
    mat3(&OK_RGB, lms).map(gamma)
}

/// Linear light to the sRGB transfer function, odd about zero: `1.055
/// x^(1/2.4) - 0.055` above 0.0031308, where `x^(5/12)` is `(x^5)^(1/3)`
/// then two square roots.
#[inline(never)]
fn gamma(c: f64) -> f64 {
    let a = if c < 0.0 { -c } else { c };
    let g = if a > 0.0031308 {
        1.055 * svg::sqrt(svg::sqrt(cbrt(a * a * a * a * a))) - 0.055
    } else {
        12.92 * a
    };
    if c < 0.0 {
        -g
    } else {
        g
    }
}
