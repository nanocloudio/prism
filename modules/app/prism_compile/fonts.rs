//! Fonts: `@font-face`, the glyph packs the graph
//! gives the compiler, and each element's font through the cascade.
//!
//! A document names its fonts as a web page does: `@font-face` rules whose
//! `src` is a font file. The graph bakes each file into a glyph pack and
//! passes the packs as the `fonts` param; a rule binds to the pack baked
//! from its file, matched by the file's SHA-256 (the module reads and hashes
//! each `src`). Then every element's font is computed statically: its
//! family list, size, weight, style and feature controls. CSS font matching
//! picks, for each family, the face a browser would, and the element's font
//! is the faces of its leading families that the document supplies.
//!
//! The user agent's settings (`ua_generic`) may give a generic
//! family (`serif`, `monospace`, ...) and the initial font faces, each a
//! glyph pack named by its font file's SHA-256: which font a generic
//! family is, is the user agent's choice under CSS, so a document using it
//! conforms. Without one, the generic family is refused as before.
//!
//! Refused, with the location of the declaration or element: a family the
//! document does not supply (a generic family the user agent's settings do
//! not give, or a font the user agent may have); a style a browser would
//! synthesise (a skew; synthetic bold is drawn, `inline.rs`); a size that is
//! not a whole pixel or has no strike at a scale the build serves; static
//! text a face cannot draw, in a script Prism cannot shape, or needing
//! Unicode normalisation; and font properties under a condition.

use super::super::abi::contracts::glyph_pack as gp;
use super::super::shape::segment;
// The code point at a byte: the one UTF-8 decoder.
use super::super::shape::utf8;
use super::*;

#[path = "lang_data.rs"]
mod lang_data;

/// Why a glyph of a colour font is refused when its pack has no drawing
/// for it.
const GRADIENT: &[u8] = msg!(b"a glyph its colour font has no colour drawing for in its pack (`font_bake` leaves out what it cannot draw yet: a gradient, until Fluxor's F-6), which a browser draws");

/// The most code points of a grapheme cluster checked as one (the longest
/// emoji ZWJ sequences have ten); a longer one is checked in pieces.
const CLUSTER: usize = 32;

/// Most `@font-face` rules.
pub const MAX_FACE_RULES: usize = 16;
/// Bytes of glyph packs the compiler holds.
pub const PACKS_MEM: usize = 32 * 1024 * 1024;
pub const MAX_PATH: usize = 240;
const MAX_FAMILIES: usize = 8;
const MAX_SCALES: usize = 8;
/// Faces the user agent's settings give in all (`ua_generic`).
const MAX_UA: usize = 16;

// The generic families the user agent's settings may give (CSS Fonts 4
// §4.2, in this order), and `default`: the initial `font-family`.
fluxor_rt::name_table!(
    GENERICS = [
        b"serif",
        b"sans-serif",
        b"monospace",
        b"cursive",
        b"fantasy",
        b"system-ui",
        b"math",
        b"emoji",
        b"fangsong",
        b"ui-serif",
        b"ui-sans-serif",
        b"ui-monospace",
        b"ui-rounded",
        b"default",
        // The reference browser's bullets' face (html.css), a list marker's (`marker.rs`).
        b"-moz-bullet-font",
    ]
);
const UA_DEFAULT: u8 = 13;

/// `font-style`.
pub const FS_NORMAL: u8 = 0;
pub const FS_ITALIC: u8 = 1;
pub const FS_OBLIQUE: u8 = 2;

/// One `@font-face` rule.
#[derive(Clone, Copy)]
pub struct FaceRule {
    /// The family name it defines, as written (unquoted).
    family: Span,
    /// The file its `src` names, resolved against its stylesheet.
    path: [u8; MAX_PATH],
    path_len: usize,
    wmin: u16,
    wmax: u16,
    style: u8,
    /// `font-stretch`, a range in 64ths of a percent, as the reference engine holds it.
    smin: u16,
    smax: u16,
    /// `unicode-range`: `nr` ranges of code points (none: every one).
    ranges: [(u32, u32); MAX_RANGES],
    nr: u8,
    /// The pack baked from its file (`NO_FACE` until matched).
    pack: u8,
    pos: u32,
}

/// Most ranges of one `unicode-range`.
const MAX_RANGES: usize = 8;
/// `font-stretch: normal`, in 64ths of a percent.
const STRETCH_NORMAL: u16 = 6400;

const FACE_RULE0: FaceRule = FaceRule {
    family: Span { s: 0, n: 0 },
    path: [0; MAX_PATH],
    path_len: 0,
    wmin: 400,
    wmax: 400,
    style: FS_NORMAL,
    smin: STRETCH_NORMAL,
    smax: STRETCH_NORMAL,
    ranges: [(0, 0); MAX_RANGES],
    nr: 0,
    pack: NO_FACE,
    pos: 0,
};

/// The fonts part of the compiler.
pub struct Fonts {
    pub rules: [FaceRule; MAX_FACE_RULES],
    pub nrules: usize,
    /// The packs, in the `fonts` param's order: their bytes.
    pub mem: [u8; PACKS_MEM],
    pub ml: usize,
    pub packs: [(usize, usize); MAX_FACES],
    pub npacks: usize,
    /// The device scales the build serves (`scales` param).
    pub scales: [u16; MAX_SCALES],
    pub nscales: usize,
    /// The image's fonts.
    pub table: [Font; MAX_FONTS],
    pub ntable: usize,
    /// The `@font-face` rule each face of each font is (`NO_FACE`: a face
    /// of the user agent's): their `unicode-range`s, which the compiler
    /// checks the text against (`check_cluster`).
    pub table_rules: [[u8; FONT_FACES]; MAX_FONTS],
    /// Where an absolute `src` path (`/fonts/Ahem.ttf`) resolves: the
    /// driver's `root` (`driver.rs`), without its trailing `/`. Empty: an
    /// absolute `src` is refused.
    pub root: [u8; MAX_PATH],
    pub root_len: usize,
    /// The user agent's faces for generic families (`ua_generic`): each a
    /// position in `GENERICS` and the pack it is drawn from.
    pub ua: [(u8, u8); MAX_UA],
    pub nua: usize,
}

/// An element's computed font properties.
#[derive(Clone, Copy)]
pub struct Computed {
    /// The `font-family` value it inherits or sets (a span of `mem`), and
    /// whether it is the initial one (the user agent's default font).
    pub family: Span,
    pub family_initial: bool,
    pub size: i32,
    pub weight: u16,
    pub style: u8,
    /// `font-stretch`, in 64ths of a percent.
    pub stretch: u16,
    pub flags: u8,
    /// `font-feature-settings` (a span; empty is `normal`).
    pub settings: Span,
    /// `font-synthesis`: weight and style allowed.
    pub synth_weight: bool,
    pub synth_style: bool,
    /// `line-height`: `normal` (0, 0), a length (fx, 0), or a number
    /// (0, thousandths), which inherits as the number.
    pub lh_fx: i32,
    pub lh_num: i32,
}

pub const COMPUTED0: Computed = Computed {
    family: Span { s: 0, n: 0 },
    family_initial: true,
    size: 16 * FX,
    weight: 400,
    style: FS_NORMAL,
    stretch: STRETCH_NORMAL,
    flags: 0,
    settings: Span { s: 0, n: 0 },
    synth_weight: true,
    synth_style: true,
    lh_fx: 0,
    lh_num: 0,
};

impl Fonts {
    pub fn init(&mut self) {
        self.nrules = 0;
        self.ml = 0;
        self.npacks = 0;
        self.ntable = 0;
        self.nua = 0;
        self.nscales = 1;
        self.scales[0] = 8;
    }

    pub fn pack(&self, k: usize) -> Option<gp::Pack<'_>> {
        let (o, n) = *self.packs.get(k)?;
        gp::Pack::parse(fixed::at(&self.mem, o..o + n))
    }

    /// Whether pack `k + 1` is pack `k` emboldened as the reference browser on Linux
    /// emboldens a face for synthetic bold (FreeType grows each outline by
    /// a 48th of the size, right and up): `font_bake` `embolden: 48`, which
    /// widens every advance by a 48th of an em to the nearest unit. Baked
    /// from the same file, and each of its strikes holds the glyphs pack
    /// `k`'s strike at that size does.
    pub fn emboldened(&self, k: usize) -> bool {
        let (Some(p), Some(q)) = (self.pack(k), self.pack(k + 1)) else {
            return false;
        };
        k + 1 < self.npacks
            && p.source_digest().is_some()
            && p.source_digest() == q.source_digest()
            && q.advance(0) as u32 == p.advance(0) as u32 + (p.units_per_em as u32 + 24) / 48
            && (0..q.strikes()).all(|i| {
                q.strike_ppem(i)
                    .is_some_and(|s| p.strike(s).map(|t| t.len()) == q.strike(s).map(|t| t.len()))
            })
    }
}

const FX: i32 = 64;

/// The CSS absolute-size keywords at a 16px medium (CSS Fonts 4 §2.5).
fn keyword_size(v: &[u8]) -> Option<i32> {
    Some(match as_word(v) {
        "xx-small" => 9,
        "x-small" => 10,
        "small" => 13,
        "medium" => 16,
        "large" => 18,
        "x-large" => 24,
        "xx-large" => 32,
        "xxx-large" => 48,
        _ => return None,
    })
}

/// A decimal number in thousandths: `1.5` is 1500.
pub fn milli(v: &[u8]) -> Option<i32> {
    let (neg, v) = match v.strip_prefix(b"-") {
        Some(r) => (true, r),
        None => (false, v),
    };
    let (whole, frac) = match v.iter().position(|&c| c == b'.') {
        Some(p) => (fixed::at(v, ..p), fixed::at(v, p + 1..)),
        None => (v, &b""[..]),
    };
    if (whole.is_empty() && frac.is_empty()) || frac.len() > 3 {
        return None;
    }
    let mut w: i32 = 0;
    for &c in whole {
        if !c.is_ascii_digit() || w > 100_000 {
            return None;
        }
        w = w * 10 + (c - b'0') as i32;
    }
    let mut f = 0;
    for k in 0..3 {
        f = f * 10
            + match frac.get(k) {
                Some(&c) if c.is_ascii_digit() => (c - b'0') as i32,
                Some(_) => return None,
                None => 0,
            };
    }
    let r = w * 1000 + f;
    Some(if neg { -r } else { r })
}

/// A `font-size` against the parent's size and the root's: px, em, rem,
/// %, a keyword, `larger` or `smaller`; fx. `None` when malformed.
fn font_size(v: &[u8], parent: i32, root: i32) -> Option<i32> {
    // `calc()` and the like of em, rem, px and percentages, all known.
    if find(v, b"(").is_some() && !has_ch(v) && !has_unit(v, b"ex") {
        let (mut a, mut b) = ([0u8; 288], [0u8; 288]);
        let n = em_to_px(v, parent, root, (None, None), &mut a)?;
        let n = math_values(fixed::at(&a, ..n), &mut b, parent as f64 / FX as f64)??;
        return font_size(fixed::at(&b, ..n), parent, root);
    }
    if let Some(px) = keyword_size(v) {
        return Some(px * FX);
    }
    match as_word(v) {
        "larger" => return Some(parent * 6 / 5),
        "smaller" => return Some(parent * 5 / 6),
        _ => {}
    }
    // A length of 0 needs no unit (CSS Values 4 §6).
    let (num, base) = if v == b"0" {
        (v, None)
    } else if let Some(n) = v.strip_suffix(b"rem") {
        (n, Some(root))
    } else if let Some(n) = v.strip_suffix(b"em") {
        (n, Some(parent))
    } else if let Some(n) = v.strip_suffix(b"%") {
        return milli(n)
            .filter(|&m| m >= 0)
            .map(|m| (parent as i64 * m as i64 / 100_000) as i32);
    } else if let Some(n) = v.strip_suffix(b"px") {
        (n, None)
    } else {
        return abs_len(v)?.filter(|&s| s >= 0);
    };
    let m = milli(num).filter(|&m| m >= 0)?;
    Some(match base {
        Some(b) => (b as i64 * m as i64 / 1000) as i32,
        None => (m as i64 * FX as i64 / 1000) as i32,
    })
}

/// A `font-weight` against the parent's (CSS Fonts 4 §2.4: `bolder` and
/// `lighter` by the table there).
fn font_weight(v: &[u8], parent: u16) -> Option<u16> {
    Some(match as_word(v) {
        "normal" => 400,
        "bold" => 700,
        "bolder" => match parent {
            0..=349 => 400,
            350..=549 => 700,
            550..=899 => 900,
            _ => parent,
        },
        "lighter" => match parent {
            0..=99 => parent,
            100..=549 => 100,
            550..=749 => 400,
            _ => 700,
        },
        _ => {
            let m = milli(v)?;
            if m % 1000 != 0 || !(1000..=1_000_000).contains(&m) {
                return None;
            }
            (m / 1000) as u16
        }
    })
}

/// A `font-stretch` keyword or percentage (CSS Fonts 4 §2.3), in 64ths
/// of a percent as the reference engine holds it (`FontStretch`), at most 1000%.
fn stretch_of(v: &[u8]) -> Option<u16> {
    let m = match as_word(v) {
        "ultra-condensed" => 50_000,
        "extra-condensed" => 62_500,
        "condensed" => 75_000,
        "semi-condensed" => 87_500,
        "normal" => 100_000,
        "semi-expanded" => 112_500,
        "expanded" => 125_000,
        "extra-expanded" => 150_000,
        "ultra-expanded" => 200_000,
        _ => milli(v.strip_suffix(b"%")?)?,
    };
    (0..=1_000_000)
        .contains(&m)
        .then_some(((m * 64 + 500) / 1000) as u16)
}

/// The reference engine's distance of a face's stretch range from the wanted stretch
/// (`StretchDistance`, CSS Fonts 4 §5.2): narrower first at or below
/// 100%, wider first above it, the other way 1000% further.
fn stretch_rank(want: u16, lo: u16, hi: u16) -> u64 {
    let (w, lo, hi) = (want as u64, lo as u64, hi as u64);
    let far = |away: bool| if away { 64_000 } else { 0 };
    if w < lo {
        lo - w + far(w <= STRETCH_NORMAL as u64)
    } else if w > hi {
        w - hi + far(w > STRETCH_NORMAL as u64)
    } else {
        0
    }
}

/// A `unicode-range` (CSS Fonts 4 §4.5): comma-separated `U+` code
/// points, ranges and `?` wildcards; how many.
fn ranges_of(v: &[u8], out: &mut [(u32, u32); MAX_RANGES]) -> Option<u8> {
    // `?`s last, as 0 or F; none in a range (`wild` past U+10FFFF).
    let cp = |d: &[u8], wild: u32| {
        let (mut x, mut q) = (0u32, false);
        for &c in d {
            let h = match c {
                b'?' => wild,
                _ if q => return None,
                _ => super::hex(c)? as u32,
            };
            q |= c == b'?';
            x = x << 4 | h;
        }
        (!d.is_empty() && d.len() <= 6).then_some(x)
    };
    let mut n = 0;
    for part in v.split(|&c| c == b',') {
        let p = trim(part);
        let p = p.strip_prefix(b"U+").or_else(|| p.strip_prefix(b"u+"))?;
        let (a, b) = match p.iter().position(|&c| c == b'-') {
            Some(k) => (cp(fixed::at(p, ..k), !0)?, cp(fixed::at(p, k + 1..), !0)?),
            None => (cp(p, 0)?, cp(p, 15)?),
        };
        if a > b || b > 0x10FFFF || n == MAX_RANGES {
            return None;
        }
        out[n] = (a, b);
        n += 1;
    }
    Some(n as u8)
}

fn font_style(v: &[u8]) -> Option<u8> {
    match as_word(v) {
        "normal" => Some(FS_NORMAL),
        "italic" => Some(FS_ITALIC),
        "oblique" => Some(FS_OBLIQUE),
        _ => None,
    }
}

/// A `line-height`: `normal`, a number, a length or a percentage, as
/// (fx, thousandths) against `size`. Zero is 1 fx (a 64th of a px), as
/// (0, 0) is `normal` to the session.
fn line_height_of(v: &[u8], size: i32) -> Option<(i32, i32)> {
    if v == b"normal" {
        return Some((0, 0));
    }
    let l = if let Some(n) = v.strip_suffix(b"px") {
        let m = milli(n).filter(|&m| m >= 0)?;
        ((m as i64 * FX as i64 / 1000) as i32, 0)
    } else if let Some(n) = v.strip_suffix(b"em") {
        let m = milli(n).filter(|&m| m >= 0)?;
        ((size as i64 * m as i64 / 1000) as i32, 0)
    } else if let Some(n) = v.strip_suffix(b"%") {
        let m = milli(n).filter(|&m| m >= 0)?;
        ((size as i64 * m as i64 / 100_000) as i32, 0)
    } else if let Some(l) = abs_len(v)? {
        (Some(l).filter(|&l| l >= 0)?, 0)
    } else {
        (0, milli(v).filter(|&m| m >= 0)?)
    };
    Some(if l == (0, 0) { (1, 0) } else { l })
}

/// Whether a family name (unquoted) is a CSS generic family.
fn generic(name: &[u8]) -> bool {
    words(b"serif sans-serif monospace cursive fantasy system-ui math emoji fangsong ui-serif ui-sans-serif ui-monospace ui-rounded", name) || name.starts_with(b"-moz-")
        || name.starts_with(b"-webkit-")
}

/// The families of a `font-family` list: each as (name span, quoted).
fn families(c: &C, v: Span, out: &mut [(Span, bool); MAX_FAMILIES]) -> Option<usize> {
    let bytes = c.bytes(v);
    let mut n = 0;
    let mut i = 0;
    while i < bytes.len() {
        while i < bytes.len() && (is_space(bytes[i]) || bytes[i] == b',') {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let (s, e, quoted, next) = if bytes[i] == b'"' || bytes[i] == b'\'' {
            let q = bytes[i];
            let close = (*fixed::at(bytes, i + 1..)).iter().position(|&c| c == q)? + i + 1;
            (i + 1, close, true, close + 1)
        } else {
            let end = (*fixed::at(bytes, i..))
                .iter()
                .position(|&c| c == b',')
                .map_or(bytes.len(), |p| i + p);
            let mut e = end;
            while e > i && is_space(*fixed::at(bytes, e - 1)) {
                e -= 1;
            }
            (i, e, false, end)
        };
        if n == MAX_FAMILIES {
            return None;
        }
        out[n] = (
            Span {
                s: v.s + s as u32,
                n: (e - s) as u32,
            },
            quoted,
        );
        n += 1;
        i = next;
        while i < bytes.len() && is_space(bytes[i]) {
            i += 1;
        }
        if i < bytes.len() && bytes[i] != b',' {
            return None;
        }
    }
    (n > 0).then_some(n)
}

/// ASCII case-insensitive equality, as CSS compares family names.
fn same_name(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.eq_ignore_ascii_case(y))
}

/// The weight a face's range offers for a desired weight, by CSS Fonts 4
/// §5.2's order, as a rank (lower is better).
fn weight_rank(want: u16, lo: u16, hi: u16) -> u32 {
    if (lo..=hi).contains(&want) {
        return 0;
    }
    let w = want as u32;
    let (lo, hi) = (lo as u32, hi as u32);
    if (400..=500).contains(&w) {
        // Heavier up to 500, then lighter, then heavier past 500.
        if lo > w && lo <= 500 {
            return 1 + (lo - w);
        }
        if hi < w {
            return 2_000 + (w - hi);
        }
        return 4_000 + (lo - w);
    }
    if w < 400 {
        if hi < w {
            return 1 + (w - hi);
        }
        return 2_000 + (lo - w);
    }
    if lo > w {
        return 1 + (lo - w);
    }
    2_000 + (w - hi)
}

/// The style a face offers for a desired style, as a rank. The reference engine
/// (`StyleDistance`) takes a normal face as `oblique 0deg`, nearer an
/// oblique than an italic one is.
fn style_rank(want: u8, have: u8) -> u32 {
    let order: [u8; 3] = match want {
        FS_ITALIC => [FS_ITALIC, FS_OBLIQUE, FS_NORMAL],
        FS_OBLIQUE => [FS_OBLIQUE, FS_NORMAL, FS_ITALIC],
        _ => [FS_NORMAL, FS_OBLIQUE, FS_ITALIC],
    };
    order.iter().position(|&s| s == have).unwrap_or(3) as u32
}

impl C {
    /// An `@font-face` rule: its descriptors, `src` resolved against the
    /// stylesheet it is in.
    pub(super) fn font_face(&mut self, body: Span, pos: u32) {
        if self.f.nrules == MAX_FACE_RULES {
            self.error(pos, msg!(b"too many `@font-face` rules"));
            return;
        }
        let mut r = FACE_RULE0;
        r.pos = pos;
        let mut have_family = false;
        let mut have_src = false;
        let mut i = body.s as usize;
        let end = (body.s + body.n) as usize;
        while i < end {
            let Some(colon) = self.mem[i..end].iter().position(|&c| c == b':') else {
                break;
            };
            let name = Span {
                s: i as u32,
                n: colon as u32,
            };
            let vs = i + colon + 1;
            // The value ends at a `;` outside quotes and parentheses.
            let mut j = vs;
            let mut quote = 0u8;
            let mut depth = 0;
            while j < end {
                let c = self.mem[j];
                if quote != 0 {
                    if c == quote {
                        quote = 0;
                    }
                } else if c == b'"' || c == b'\'' {
                    quote = c;
                } else if c == b'(' {
                    depth += 1;
                } else if c == b')' {
                    depth -= 1;
                } else if c == b';' && depth == 0 {
                    break;
                }
                j += 1;
            }
            let val = self.trim_span(Span {
                s: vs as u32,
                n: (j - vs) as u32,
            });
            let name = self.trim_span(name);
            let dpos = name.s;
            i = j + 1;
            let v = self.bytes(val);
            match as_word(self.bytes(name)) {
                "font-family" => {
                    let mut fams = [(Span::default(), false); MAX_FAMILIES];
                    match families(self, val, &mut fams) {
                        Some(1) if fams[0].1 || !generic(self.bytes(fams[0].0)) => {
                            r.family = fams[0].0;
                            have_family = true;
                        }
                        _ => self.error(
                            dpos,
                            msg!(b"`@font-face` names one family, not a generic one"),
                        ),
                    }
                }
                "src" => {
                    // The first `url(...)`: the file the graph bakes.
                    match url_of(v) {
                        Some((a, b)) => {
                            let url = Span {
                                s: val.s + a as u32,
                                n: (b - a) as u32,
                            };
                            have_src = self.resolve(url, pos, &mut r);
                        }
                        None => self.error(
                            dpos,
                            msg!(b"`src` names a font file with `url(...)` (`local()` names a font the user agent may have)"),
                        ),
                    }
                }
                "font-weight" => {
                    let mut parts = v.split(|&c| is_space(c)).filter(|p| !p.is_empty());
                    let a = parts.next().and_then(|p| font_weight(p, 400));
                    let b = match parts.next() {
                        Some(p) => font_weight(p, 400),
                        None => a,
                    };
                    match (a, b) {
                        (Some(a), Some(b))
                            if a <= b && !matches!(as_word(v), "bolder" | "lighter") =>
                        {
                            r.wmin = a;
                            r.wmax = b;
                        }
                        _ => self.error(
                            dpos,
                            msg!(b"`font-weight` in `@font-face` is a weight or a range"),
                        ),
                    }
                }
                "font-style" => match font_style(v) {
                    Some(s) => r.style = s,
                    None => self.error(
                        dpos,
                        msg!(b"`font-style` in `@font-face` is normal, italic or oblique"),
                    ),
                },
                "font-stretch" => {
                    let mut parts = v.split(|&c| is_space(c)).filter(|p| !p.is_empty());
                    let a = parts.next().and_then(stretch_of);
                    let b = parts.next().map_or(a, stretch_of);
                    match (a, b, parts.next()) {
                        (Some(a), Some(b), None) if a <= b => (r.smin, r.smax) = (a, b),
                        _ => self.error(
                            dpos,
                            msg!(b"`font-stretch` in `@font-face` is a width or a range"),
                        ),
                    }
                }
                "unicode-range" => match ranges_of(v, &mut r.ranges) {
                    Some(n) => r.nr = n,
                    None => self.error(
                        dpos,
                        msg!(b"`unicode-range` is at most 8 `U+` code points or ranges"),
                    ),
                },
                // Loading behaviour, not rendering: the packs are there.
                // `size-adjust: 100%` scales nothing.
                "font-display" => {}
                "size-adjust" if v == b"100%" => {}
                "" => {}
                _ => self.error_span(
                    dpos,
                    msg!(b"this `@font-face` descriptor is not admitted: "),
                    name,
                    b"",
                ),
            }
        }
        if !have_family || !have_src {
            if !have_family {
                self.error(pos, msg!(b"`@font-face` needs `font-family`"));
            }
            if !have_src {
                self.error(pos, msg!(b"`@font-face` needs a `src` with a `url(...)`"));
            }
            return;
        }
        (*fixed::at_mut(&mut self.f.rules[..], self.f.nrules)) = r;
        self.f.nrules += 1;
    }

    fn trim_span(&self, s: Span) -> Span {
        let mut a = s.s as usize;
        let mut b = (s.s + s.n) as usize;
        while a < b && is_space(self.mem[a]) {
            a += 1;
        }
        while b > a && is_space(self.mem[b - 1]) {
            b -= 1;
        }
        Span {
            s: a as u32,
            n: (b - a) as u32,
        }
    }

    /// Resolve a `src` url against the file `pos` is in.
    fn resolve(&mut self, url: Span, pos: u32, r: &mut FaceRule) -> bool {
        let u = self.bytes(url);
        let rl = self.f.root_len;
        if u.first().copied() == Some(b'/') && rl > 0 && find(u, b":").is_none() {
            // An absolute path, under the root the driver maps `/` to.
            if rl + u.len() > MAX_PATH {
                self.error(pos, msg!(b"the font file's path is too long"));
                return false;
            }
            let mut path = [0u8; MAX_PATH];
            fixed::put(&mut path, 0, fixed::at(&self.f.root, ..rl));
            fixed::put(&mut path, rl, u);
            r.path = path;
            r.path_len = rl + u.len();
            return true;
        }
        if nested::web(u) && u.len() <= MAX_PATH {
            // An http(s) URL, as it is: the loader fetches it under CORS.
            let mut path = [0u8; MAX_PATH];
            fixed::put(&mut path, 0, u);
            r.path = path;
            r.path_len = u.len();
            return true;
        }
        const WHERE: &[u8] =
            msg!(b"a `src` url is an http(s) URL or a path relative to its stylesheet");
        if u.is_empty() || find(u, b":").is_some() {
            self.error(pos, WHERE);
            return false;
        }
        let Some(f) = (0..self.nfiles).find(|&k| {
            let f = &self.files[k];
            pos >= f.start && pos <= f.end
        }) else {
            return false;
        };
        let name = self.bytes(self.files[f].name);
        let root = matches!(u, [b'/', ..]);
        if nested::web(name) || (!root && name.starts_with(b"asset://")) {
            // A graph asset's sheet, or one (or a document) fetched over
            // http(s): against its URL (`/x` against its origin), as the
            // URL Standard resolves it (`driver.rs` beside).
            let mut path = [0u8; MAX_PATH];
            let mut o = resource::Out::new(&mut path);
            let ok = resource::resolve(name, u, &mut o).is_ok();
            r.path_len = o.len;
            r.path = path;
            if !ok {
                self.error(pos, msg!(b"the font file's path is too long"));
            }
            return ok;
        }
        if root {
            self.error(pos, WHERE);
            return false;
        }
        let dir = name.iter().rposition(|&c| c == b'/').map_or(0, |p| p + 1);
        if dir + u.len() > MAX_PATH {
            self.error(pos, msg!(b"the font file's path is too long"));
            return false;
        }
        let mut path = [0u8; MAX_PATH];
        fixed::put(&mut path, 0, fixed::at(name, ..dir));
        fixed::put(&mut path, dir, u);
        r.path = path;
        r.path_len = dir + u.len();
        true
    }

    /// An error about the build step's params, not a place in the document.
    pub fn fail(&mut self, msg: &[u8]) {
        self.error(u32::MAX, msg);
    }

    /// The number of `@font-face` rules; the module reads and hashes each
    /// one's file.
    pub fn face_rules(&self) -> usize {
        self.f.nrules
    }

    pub fn face_path(&self, k: usize) -> &[u8] {
        &fixed::at(&self.f.rules[..], k).path[..self.f.rules[k].path_len]
    }

    /// Where rule `k` stands.
    pub fn face_pos(&self, k: usize) -> u32 {
        self.f.rules[k].pos
    }

    /// Rule `k`'s file could not be fetched: `why`, the
    /// driver's words, then its URL.
    pub fn face_error(&mut self, k: usize, why: &[u8]) {
        let r = self.f.rules[k];
        self.err(r.pos);
        self.dm(why);
        self.dw(b"`");
        self.dw(fixed::at(&r.path, ..r.path_len));
        self.dw(b"`\n");
    }

    /// Rule `k`'s file hashes to `digest` (None: it could not be read).
    pub fn face_digest(&mut self, k: usize, digest: Option<[u8; 32]>) {
        let pos = self.f.rules[k].pos;
        let Some(d) = digest else {
            self.error(pos, msg!(b"cannot read the font file `src` names"));
            return;
        };
        for p in 0..self.f.npacks {
            if self.f.pack(p).and_then(|pk| pk.source_digest()) == Some(fixed::at(&d, ..)) {
                self.f.rules[k].pack = p as u8;
                return;
            }
        }
        // A profile that draws no text loads no packs; its text is refused
        // where it stands.
        if !self.profile.has(profile::CAP_TEXT) {
            return;
        }
        self.error(
            pos,
            msg!(b"no glyph pack the compiler was given is baked from this `src`: bake it (`build: \"@font_baker\"`) and pass it in the document asset's `params: { fonts: ... }`"),
        );
    }

    /// Room for the next pack's bytes.
    pub fn pack_room(&mut self) -> &mut [u8] {
        let ml = self.f.ml;
        fixed::at_mut(&mut self.f.mem[..], ml..)
    }

    /// The next pack is the `n` bytes just written into `pack_room`.
    /// Whether it is a glyph pack.
    pub fn add_pack(&mut self, n: usize) -> bool {
        if self.f.npacks == MAX_FACES {
            self.error(0, msg!(b"more than 8 glyph packs"));
            return false;
        }
        let o = self.f.ml;
        if gp::Pack::parse(fixed::at(&self.f.mem, o..o + n)).is_none() {
            return false;
        }
        (*fixed::at_mut(&mut self.f.packs[..], self.f.npacks)) = (o, n);
        let k = self.f.npacks;
        self.f.npacks += 1;
        self.f.ml = (o + n + 7) & !7;
        // A pack baked from an earlier one's file is that one emboldened,
        // right after it: `@font-face` binds the first.
        let d = self.f.pack(k).and_then(|p| p.source_digest());
        if d.is_some()
            && (0..k).any(|q| self.f.pack(q).and_then(|p| p.source_digest()) == d)
            && !(k > 0 && self.f.emboldened(k - 1))
        {
            self.fail(msg!(b"a glyph pack the `fonts` param names is baked from the font file of an earlier one, and is not that one emboldened by a 48th (`embolden: 48`) right after it"));
        }
        true
    }

    /// The `scales` param: the device pixel ratios the build serves, as
    /// decimals in eighths (`1`, `1.5`, `2.25`), held in eighths (8 is 1x,
    /// as `draw::K1`).
    pub fn set_scales(&mut self, v: &[u8]) {
        let mut n = 0;
        for p in v.split(|&c| c == b',') {
            let p = trim(p);
            if p.is_empty() {
                continue;
            }
            match eighths(p) {
                Some(k) if (8..=64).contains(&k) && n < MAX_SCALES => {
                    self.f.scales[n] = k as u16;
                    n += 1;
                }
                _ => self.error(
                    u32::MAX,
                    msg!(b"`scales` are device pixel ratios in eighths: 1, 1.25, 1.5, ... up to 8"),
                ),
            }
        }
        if n > 0 {
            self.f.nscales = n;
        }
    }

    /// The `ua_generic` param: the user agent's faces for generic
    /// families, after the packs are in. Entries separated by commas,
    /// each `<generic>[+<generic>...]=<digest>[+<digest>...]`: generic
    /// family names (or `default`, the initial `font-family`), all given
    /// the same faces (a param is short), and the SHA-256 (hex) of each
    /// font file whose glyph pack the `fonts` param gives, as `@font-face`
    /// binds a `src`. A generic family with several faces matches
    /// among them by the packs' weights and styles. Empty: every generic
    /// family is refused.
    pub fn set_ua_generic(&mut self, v: &[u8]) {
        for entry in v.split(|&c| c == b',').map(trim) {
            if entry.is_empty() {
                continue;
            }
            let Some(eq) = entry.iter().position(|&c| c == b'=') else {
                self.fail(msg!(
                    b"`ua_generic` entries are `<generic>=<font file SHA-256>`"
                ));
                return;
            };
            for key in entry[..eq].split(|&c| c == b'+').map(trim) {
                let Some(g) =
                    (0..=UA_DEFAULT as usize + 1).find(|&i| same_name(GENERICS.get(i), key))
                else {
                    self.fail(msg!(b"`ua_generic` names a family that is not a CSS generic family (or `default`)"));
                    return;
                };
                if !self.ua_faces(g as u8, fixed::at(entry, eq + 1..)) {
                    return;
                }
            }
        }
    }

    /// Give generic `g` the faces `digests` names (`+`-separated); false
    /// when one is refused.
    fn ua_faces(&mut self, g: u8, digests: &[u8]) -> bool {
        for d in digests.split(|&c| c == b'+').map(trim) {
            let mut digest = [0u8; 32];
            let ok = d.len() == 64
                && (0..32).all(|k| match (hex(d[2 * k]), hex(d[2 * k + 1])) {
                    (Some(a), Some(b)) => {
                        digest[k] = a << 4 | b;
                        true
                    }
                    _ => false,
                });
            let pack = (0..self.f.npacks).find(|&p| {
                self.f.pack(p).and_then(|pk| pk.source_digest()) == Some(fixed::at(&digest, ..))
            });
            match pack {
                Some(p) if ok && self.f.nua < MAX_UA => {
                    self.f.ua[self.f.nua] = (g, p as u8);
                    self.f.nua += 1;
                }
                _ if !ok => {
                    self.fail(msg!(
                        b"`ua_generic` names a font file by its SHA-256, 64 hex digits"
                    ));
                    return false;
                }
                Some(_) => {
                    self.fail(msg!(b"`ua_generic` gives more than 16 faces"));
                    return false;
                }
                None => {
                    self.fail(msg!(b"`ua_generic` names a font file no glyph pack the `fonts` param gives was baked from"));
                    return false;
                }
            }
        }
        true
    }

    /// The face the user agent's settings give generic `g` for `style`
    /// and `weight`, by CSS font matching among its faces: its heaviest
    /// weight, its style and its pack.
    fn ua_face(&self, g: u8, style: u8, weight: u16) -> Option<(u16, u8, u8)> {
        let mut best: Option<(u32, (u16, u8, u8))> = None;
        for &(k, p) in fixed::at(&self.f.ua, ..self.f.nua) {
            if k != g {
                continue;
            }
            let (_, _, w, st) = self.f.pack(p as usize)?.name();
            let st = match st {
                gp::STYLE_ITALIC => FS_ITALIC,
                gp::STYLE_OBLIQUE => FS_OBLIQUE,
                _ => FS_NORMAL,
            };
            let rank = style_rank(style, st) * 100_000 + weight_rank(weight, w, w);
            if best.is_none_or(|b| rank < b.0) {
                best = Some((rank, (w, st, p)));
            }
        }
        best.map(|b| b.1)
    }

    // --- The cascade -----------------------------------------------------

    /// Every element's font, computed from its parent's and its own rules,
    /// parents first; then the faces each one's text is drawn with.
    pub fn fonts(&mut self) {
        let mut root_size = 16 * FX;
        let mut next = self.pre_first();
        while next != NO {
            let e = next as usize;
            next = self.pre_next(next);
            if self.els[e].split_of != NO {
                // A split inline's later part: its element's font.
                let o = self.els[e].split_of as usize;
                self.els[e].font = self.els[o].font;
                self.els[e].font_ix = self.els[o].font_ix;
                continue;
            }
            // Inheritance follows the document tree (`inh_parent`).
            let p = self.inh_parent(e as u16);
            let parent = if p == NO {
                COMPUTED0
            } else {
                self.els[p as usize].font
            };
            let mut f = parent;
            // `line-height` as a length does not scale with a child's size;
            // as a number it does.
            let mut ms = [Match {
                spec: 0,
                order: 0,
                rule: 0,
                cond: Cond::True,
            }; MAX_MATCH];
            let n = if self.els[e].anon {
                0
            } else {
                self.matches(e as u16, &mut ms)
            };
            // `line-height` last: a percentage or `em` is of the element's
            // own font size, wherever that is set.
            let mut lh = None;
            for m in ms.iter().take(n).copied() {
                let rule = self.rules[m.rule as usize];
                for d in rule.decl..rule.decl + rule.ndecl {
                    let decl = self.decls[d as usize];
                    let prop = self.bytes(decl.prop);
                    if !font_property(prop) {
                        continue;
                    }
                    if m.cond != Cond::True {
                        self.error_span(
                            decl.pos,
                            msg!(b"a font property applies under no condition (Prism computes fonts when it compiles): "),
                            decl.prop,
                            b"",
                        );
                        continue;
                    }
                    if prop == b"line-height" {
                        lh = Some(decl);
                        continue;
                    }
                    if prop == b"font" {
                        // It sets `line-height` too, after any before it.
                        lh = None;
                    }
                    let rem = self.nested_rem(e as u16, root_size);
                    self.font_decl(e, decl, &parent, rem, &mut f);
                }
            }
            if let Some(decl) = lh {
                let rem = self.nested_rem(e as u16, root_size);
                self.font_decl(e, decl, &parent, rem, &mut f);
            }
            self.marker_font(e as u16, &mut f);
            if !self.els[e].anon && self.bytes(self.els[e].tag) == b"html" {
                if self.els[e].doc == 0 {
                    root_size = f.size;
                    self.root_fx = f.size;
                } else {
                    // A nested document's root: its `rem` (`nested.rs`).
                    self.set_nested_rem(e as u16, f.size);
                }
            }
            self.els[e].font = f;
        }
        // Faces, for each element with text.
        for e in 0..self.nel {
            let el = self.els[e];
            if el.skip || !(el.kind == K_TEXT || el.kind == K_RUN) {
                continue;
            }
            let idx = self.font_index(e as u16);
            self.els[e].font_ix = idx;
            let f = el.font;
            self.els[e].st_lh = if f.lh_num > 0 {
                (f.size as i64 * f.lh_num as i64 / 1000) as i32
            } else if f.lh_fx > 0 {
                f.lh_fx
            } else {
                self.normal_line(idx)
            };
        }
    }

    /// The reference browser's `normal` line height for font `ix` where it is not the
    /// session's (`inline.rs`, `metrics_of`: the first face's ascent and
    /// descent rounded up), else -1. For a face without typo metrics
    /// asked for, gfxFT2FontBase::InitMetrics takes the `OS/2` typo
    /// ascent, descent and line gap summed, at least the rounded-up
    /// ascent and descent, rounded to a pixel; with no internal or
    /// external leading (that height the rounded em) the line is 1.2 em
    /// (the reference browser's normal line height, with leading compensated on Linux).
    /// Measured at 385 sizes, 4 to 100 px, across four faces. A face asking for typo metrics keeps the session's.
    fn normal_line(&self, ix: u8) -> i32 {
        let font = self.f.table.get(ix as usize).copied().unwrap_or(FONT0);
        let Some(pack) = (font.faces[0] != NO_FACE)
            .then(|| self.f.pack(font.faces[0] as usize))
            .flatten()
        else {
            return -1;
        };
        let m = pack.metrics();
        if m.flags & gp::METRIC_USE_TYPO != 0 || m.typo_ascent == 0 {
            return -1;
        }
        let (a, d) = reach(&pack, font.size);
        let units = m.typo_ascent as i64 - m.typo_descent as i64 + m.typo_line_gap.max(0) as i64;
        let upem = pack.units_per_em.max(1) as i64;
        let px = FX as i64 * upem;
        // Rounded to a pixel (half up), in fx.
        let line = (2 * units * font.size as i64 + px)
            .checked_div(2 * px)
            .unwrap_or(0) as i32
            * FX;
        let em = (font.size + FX / 2).div_euclid(FX) * FX;
        let h = if line <= a + d && a + d == em {
            (em * 6 + 2) / 5
        } else {
            line.max(a + d)
        };
        if h == a + d {
            -1
        } else {
            h
        }
    }

    /// Apply one font declaration to `f`.
    fn font_decl(&mut self, e: usize, decl: Decl, parent: &Computed, root: i32, f: &mut Computed) {
        let prop = self.bytes(decl.prop);
        let v = self.bytes(decl.val);
        let pos = decl.pos;
        let wide = matches!(as_word(v), "inherit" | "unset");
        if wide {
            // Every font property is inherited.
            match as_word(prop) {
                "font-family" => {
                    f.family = parent.family;
                    f.family_initial = parent.family_initial;
                }
                "font-size" => f.size = parent.size,
                "font-weight" => f.weight = parent.weight,
                "font-style" => f.style = parent.style,
                "font-stretch" => f.stretch = parent.stretch,
                "line-height" => {
                    f.lh_fx = parent.lh_fx;
                    f.lh_num = parent.lh_num;
                }
                "font" => {
                    let lh = (f.lh_fx, f.lh_num);
                    *f = *parent;
                    (f.lh_fx, f.lh_num) = lh;
                    f.lh_fx = parent.lh_fx;
                    f.lh_num = parent.lh_num;
                }
                _ => {}
            }
            return;
        }
        let v_initial = v == b"initial";
        match as_word(prop) {
            "font-family" => {
                if v_initial {
                    f.family_initial = true;
                    return;
                }
                let mut fams = [(Span::default(), false); MAX_FAMILIES];
                if families(self, decl.val, &mut fams).is_none() {
                    self.error(pos, msg!(b"`font-family` is a list of family names"));
                    return;
                }
                f.family = decl.val;
                f.family_initial = false;
            }
            "font-size" => {
                let v = if v_initial { b"medium" as &[u8] } else { v };
                match font_size(v, parent.size, root) {
                    Some(s) => f.size = s,
                    None => self.error(
                        pos,
                        msg!(b"`font-size` is px, em, rem, a percentage, a keyword or an absolute length in quarter px"),
                    ),
                }
            }
            "font-weight" => {
                let v = if v_initial { b"normal" as &[u8] } else { v };
                match font_weight(v, parent.weight) {
                    Some(w) => f.weight = w,
                    None => self.error(
                        pos,
                        msg!(b"`font-weight` is normal, bold, bolder, lighter or 1 to 1000"),
                    ),
                }
            }
            "font-style" => {
                let v = if v_initial { b"normal" as &[u8] } else { v };
                match font_style(v) {
                    Some(s) => f.style = s,
                    None => self.error(pos, msg!(b"`font-style` is normal, italic or oblique")),
                }
            }
            "line-height" => {
                let v = if v_initial { b"normal" as &[u8] } else { v };
                match line_height_of(v, f.size) {
                    Some((fx, num)) => {
                        f.lh_fx = fx;
                        f.lh_num = num;
                    }
                    None => self.error(
                        pos,
                        msg!(b"`line-height` is normal, a number, a length (an absolute one in quarter px) or a percentage"),
                    ),
                }
            }
            "font-stretch" => match stretch_of(if v_initial { b"normal" } else { v }) {
                Some(s) => f.stretch = s,
                None => self.error(pos, msg!(b"`font-stretch` is a keyword or a percentage up to 1000%")),
            },
            "font-kerning" => match as_word(v) {
                "auto" | "normal" | "initial" => f.flags &= !FF_NO_KERNING,
                "none" => f.flags |= FF_NO_KERNING,
                _ => self.error(pos, msg!(b"`font-kerning` is auto, normal or none")),
            },
            "font-variant-ligatures" => match ligatures(v) {
                Some(bits) => {
                    f.flags = (f.flags
                        & !(FF_NO_COMMON_LIGATURES
                            | FF_NO_CONTEXTUAL
                            | FF_DISCRETIONARY
                            | FF_HISTORICAL))
                        | bits
                }
                None => self.error(
                    pos,
                    msg!(b"`font-variant-ligatures` is normal, none, or ligature keywords"),
                ),
            },
            "font-feature-settings" => {
                if v == b"normal" || v_initial {
                    f.settings = Span::default();
                } else if settings(v, &mut [(0, 0); FONT_SETTINGS]).is_some() {
                    f.settings = decl.val;
                } else {
                    self.error(pos, msg!(b"`font-feature-settings` is normal or `\"tag\" [on | off | n]` settings (at most 8)"));
                }
            }
            "font-synthesis" => {
                let mut w = false;
                let mut s = false;
                let mut ok = true;
                if v != b"none" {
                    for part in v.split(|&c| is_space(c)).filter(|p| !p.is_empty()) {
                        match as_word(part) {
                            "weight" => w = true,
                            "style" => s = true,
                            "small-caps" | "position" => {}
                            _ => ok = false,
                        }
                    }
                }
                if v_initial {
                    (w, s) = (true, true);
                }
                if ok {
                    f.synth_weight = w;
                    f.synth_style = s;
                } else {
                    self.error(
                        pos,
                        msg!(b"`font-synthesis` is none or weight, style, small-caps and position"),
                    );
                }
            }
            "font-synthesis-weight" => match as_word(v) {
                "auto" | "initial" => f.synth_weight = true,
                "none" => f.synth_weight = false,
                _ => self.error(pos, msg!(b"`font-synthesis-weight` is auto or none")),
            },
            "font-synthesis-style" => match as_word(v) {
                "auto" | "initial" => f.synth_style = true,
                "none" => f.synth_style = false,
                _ => self.error(pos, msg!(b"`font-synthesis-style` is auto or none")),
            },
            "font" => self.font_shorthand(e, decl, parent, root, f),
            // What Prism does not do yet: refused unless it has no effect.
            "letter-spacing" | "word-spacing" => {
                if !matches!(as_word(v), "normal" | "0" | "0px" | "initial") {
                    self.error_span(
                        pos,
                        msg!(b"spacing is not yet drawn (only `normal`): "),
                        decl.prop,
                        b"",
                    );
                }
            }
            // `font-variant-emoji` other than `normal` would ask every emoji
            // for a presentation, as a selector does (open);
            // `font-palette` other than `normal` would draw a colour face
            // in another CPAL palette, which its pack does not hold (one
            // palette a pack, Fluxor's F-9).
            _ if words(
                b"font-variant font-variant-caps font-variant-numeric font-variant-east-asian font-variant-position font-variant-alternates font-variant-emoji font-palette font-width font-variation-settings font-size-adjust font-language-override text-rendering font-optical-sizing",
                prop,
            ) => {
                let ok = match as_word(prop) {
                    "font-width" => matches!(as_word(v), "normal" | "100%"),
                    "font-size-adjust" | "font-language-override" => {
                        v == b"none" || v == b"normal"
                    }
                    "text-rendering" => v == b"auto",
                    "font-optical-sizing" => v == b"auto",
                    "font-variant" if v == b"none" => {
                        f.flags |= FF_NO_COMMON_LIGATURES | FF_NO_CONTEXTUAL;
                        f.flags &= !(FF_DISCRETIONARY | FF_HISTORICAL);
                        true
                    }
                    _ => v == b"normal",
                };
                if !ok && !v_initial {
                    self.error_span(
                        pos,
                        msg!(b"only the initial value is admitted yet: "),
                        decl.prop,
                        b"",
                    );
                }
            }
            _ => {}
        }
    }

    /// `font: [style] [variant] [weight] [stretch] size[/line-height]
    /// family`; it resets every other font property to its initial value.
    fn font_shorthand(
        &mut self,
        _e: usize,
        decl: Decl,
        parent: &Computed,
        root: i32,
        f: &mut Computed,
    ) {
        let v = self.bytes(decl.val);
        let pos = decl.pos;
        if words(b"caption icon menu message-box small-caption status-bar", v) {
            self.error(
                pos,
                msg!(b"a system font names a font the user agent chooses"),
            );
            return;
        }
        // The family starts after the size (the first token with a digit or
        // a size keyword), past any `/line-height`.
        let mut style = FS_NORMAL;
        let mut weight = 400u16;
        let mut stretch = STRETCH_NORMAL;
        let mut size: Option<i32> = None;
        let mut lh = (0, 0);
        let mut i = 0;
        let mut family_at = None;
        while i < v.len() {
            while i < v.len() && is_space(v[i]) {
                i += 1;
            }
            let s = i;
            while i < v.len() && !is_space(v[i]) {
                i += 1;
            }
            let tok = fixed::at(v, s..i);
            if tok.is_empty() {
                break;
            }
            if size.is_none() {
                let (sz, l) = match tok.iter().position(|&c| c == b'/') {
                    Some(k) => (fixed::at(tok, ..k), Some(fixed::at(tok, k + 1..))),
                    None => (tok, None),
                };
                if let Some(px) = font_size(sz, parent.size, root).filter(|_| {
                    sz.first().is_some_and(|c| c.is_ascii_digit() || *c == b'.')
                        || keyword_size(sz).is_some()
                        || matches!(as_word(sz), "larger" | "smaller")
                }) {
                    size = Some(px);
                    if let Some(l) = l {
                        match line_height_of(l, px) {
                            Some(x) => lh = x,
                            None => {
                                self.error(
                                    pos,
                                    msg!(b"`font`: the line height after `/` is malformed"),
                                );
                                return;
                            }
                        }
                    }
                    family_at = Some(i);
                    break;
                }
                match as_word(tok) {
                    "normal" => {}
                    "italic" | "oblique" => style = font_style(tok).unwrap_or(FS_NORMAL),
                    "bold" | "bolder" | "lighter" => {
                        weight = font_weight(tok, parent.weight).unwrap_or(400)
                    }
                    _ if tok.iter().all(|c| c.is_ascii_digit()) => match font_weight(tok, 400) {
                        Some(w) => weight = w,
                        None => {
                            self.error(pos, msg!(b"`font`: a weight is 1 to 1000"));
                            return;
                        }
                    },
                    // A width keyword (CSS Fonts 4 §2.8: no percentage).
                    _ if !tok.ends_with(b"%") && stretch_of(tok).is_some() => {
                        stretch = stretch_of(tok).unwrap_or(STRETCH_NORMAL)
                    }
                    _ => {
                        self.error(pos, msg!(b"`font` is [style] [weight] size[/line-height] family (variant only `normal`)"));
                        return;
                    }
                }
            }
        }
        let (Some(size), Some(fa)) = (size, family_at) else {
            self.error(pos, msg!(b"`font` needs a size and a family"));
            return;
        };
        let fam = self.trim_span(Span {
            s: decl.val.s + fa as u32,
            n: (v.len() - fa) as u32,
        });
        let mut fams = [(Span::default(), false); MAX_FAMILIES];
        if families(self, fam, &mut fams).is_none() {
            self.error(pos, msg!(b"`font`: the family list is malformed"));
            return;
        }
        *f = Computed {
            family: fam,
            family_initial: false,
            size,
            weight,
            style,
            stretch,
            flags: 0,
            settings: Span::default(),
            synth_weight: f.synth_weight,
            synth_style: f.synth_style,
            lh_fx: lh.0,
            lh_num: lh.1,
        };
    }

    /// The faces element `e`'s font falls back through (one per leading
    /// family the document supplies), checked; its index in the image's
    /// fonts.
    pub(super) fn font_index(&mut self, e: u16) -> u8 {
        let el = self.els[e as usize];
        let f = el.font;
        let mut font = FONT0;
        font.size = f.size;
        font.flags = f.flags;
        if f.settings.n > 0 {
            let mut s = [(0u32, 0u32); FONT_SETTINGS];
            let n = settings(self.bytes(f.settings), &mut s).unwrap_or(0);
            font.settings = s;
            font.nsettings = n as u8;
        }
        let wants_text = el.kind == K_TEXT || el.has_text;
        if f.size % FX != 0 {
            if wants_text {
                self.error(
                    el.pos,
                    msg!(b"its font size is not a whole pixel (glyph strikes are whole pixels per em)"),
                );
            }
            return 0;
        }
        // The initial family is the user agent's default font: a face its
        // settings give (`default`), or refused.
        let initial = if f.family_initial {
            match self.ua_face(UA_DEFAULT, f.style, f.weight) {
                Some(face) => Some(face),
                None => {
                    if wants_text {
                        self.error(
                            el.pos,
                            msg!(b"its text is in the user agent's default font: name an `@font-face` family in `font-family`"),
                        );
                    }
                    return 0;
                }
            }
        } else {
            None
        };
        let mut fams = [(Span::default(), false); MAX_FAMILIES];
        let nf = if initial.is_some() {
            1
        } else {
            families(self, f.family, &mut fams).unwrap_or(0)
        };
        let mut nfaces = 0;
        let mut rules = [NO_FACE; FONT_FACES];
        'families: for &(name, quoted) in fixed::at(&fams, ..nf) {
            let nb = self.bytes(name);
            // The faces for this family: each its heaviest weight, its
            // style, its pack and its rule.
            let mut got = [(0, 0, NO_FACE, NO_FACE); FONT_FACES];
            let n = match initial {
                Some((w, s, p)) => {
                    got[0] = (w, s, p, NO_FACE);
                    1
                }
                None => self.family_faces(&f, nb, quoted, &mut got),
            };
            if n == 0 {
                break;
            }
            for &(wmax, style, pack, rule) in fixed::at(&got, ..n) {
                // Synthetic oblique is a skew, which a glyph strike drawn
                // through VideoDraw cannot be given yet (no transform on
                // a glyph run: Fluxor ask F-6).
                if f.style != FS_NORMAL && style == FS_NORMAL && f.synth_style && wants_text {
                    self.error(
                        el.pos,
                        msg!(b"a browser would slant this face (no `@font-face` of the family is italic or oblique), which Prism cannot draw yet (no skew for glyphs, F-6): supply one or set `font-synthesis: none`"),
                    );
                }
                if pack == NO_FACE || nfaces == FONT_FACES {
                    break 'families;
                }
                let taken = (*fixed::at(&font.faces[..], ..nfaces))
                    .iter()
                    .position(|&f| f == pack);
                if let Some(t) = taken {
                    // One file twice: the session draws from it once.
                    if wants_text && (self.ranged(rule) || self.ranged(*fixed::at(&rules[..], t))) {
                        self.error(
                            el.pos,
                            msg!(b"two faces of its font are one font file, one with `unicode-range`"),
                        );
                    }
                    continue;
                }
                // Synthetic bold (CSS Fonts 4 §5.5): a face that is not
                // bold (lighter than 600) asked for 600 or more, as
                // The reference browser decides it (`NeedsSyntheticBold`).
                if f.weight >= 600 && wmax < 600 && f.synth_weight {
                    // Drawn from the face's emboldened pack where the
                    // build gives one after it (`Fonts::emboldened`),
                    // as the reference browser draws it. Else the reference engine's emboldening of
                    // an italic or oblique face (style before weight)
                    // is refused: Prism's strike a pixel right is
                    // darker, and along a slant it shows.
                    if self.f.emboldened(pack as usize) {
                        font.bold |= BOLD_PACKS;
                    } else if style != FS_NORMAL && wants_text {
                        self.error(
                            el.pos,
                            msg!(b"a browser would embolden this italic or oblique face (the family has no `@font-face` bold in its style), which Prism does not draw as the browser yet (FreeType grows each outline by a 48th of the size; Prism strikes the text again 1 px right): supply a bold italic face, bake its emboldened glyph pack (`embolden: 48`, after its own in `fonts`) or set `font-synthesis-weight: none`"),
                        );
                    }
                    font.bold |= 1 << nfaces;
                }
                (*fixed::at_mut(&mut font.faces[..], nfaces)) = pack;
                rules[nfaces] = rule;
                nfaces += 1;
            }
        }
        // The reference browser takes a line's metrics from its first available font,
        // the first face whose `unicode-range` has U+0020 (CSS Fonts 4
        // §5.4); the session from the first face.
        if wants_text && nfaces > 0 && self.out_of_range(rules[0], 0x20) {
            self.error(
                el.pos,
                msg!(b"its first face's `unicode-range` leaves out U+0020 (a browser takes the line's metrics from a later face)"),
            );
        }
        if nfaces == 0 {
            if wants_text && self.profile.has(profile::CAP_TEXT) {
                self.error(
                    el.pos,
                    msg!(b"its `font-family` begins with no family an `@font-face` supplies (a generic or installed font is the user agent's choice)"),
                );
            }
            return 0;
        }
        // Strikes at every scale the build serves.
        if wants_text {
            for (j, &x) in (*fixed::at(&font.faces[..], ..nfaces)).iter().enumerate() {
                // A face drawn bold from its emboldened pack: that pack's.
                // Every bold face is, or none (`BOLD_PACKS`).
                let bold = font.bold >> j & 1 != 0 && font.bold & BOLD_PACKS != 0;
                let x = x + bold as u8;
                if bold && !self.f.emboldened(x as usize - 1) {
                    self.error(
                        el.pos,
                        msg!(b"its fonts draw synthetic bold from emboldened glyph packs (`embolden: 48`) and from a face that has none: bake one for each"),
                    );
                    break;
                }
                for k in 0..self.f.nscales {
                    // As the session picks it (`inline.rs`): the size at
                    // the ratio, to the nearest whole pixel per em.
                    let s8 = (*fixed::at(&self.f.scales[..], k)) as i64;
                    let ppem = (((f.size as i64 * s8 + 4).div_euclid(8) + FX as i64 / 2)
                        / FX as i64) as u32;
                    // A pack of pictures (COLR) draws at any size.
                    let has = self.f.pack(x as usize).is_some_and(|p| {
                        p.format == gp::FORMAT_PICTURE || p.strike(ppem as u16).is_some()
                    });
                    if !has {
                        self.error(
                            el.pos,
                            msg!(b"a glyph pack it uses has no strike at its size at a scale the build serves: add the size to the pack's `sizes` (and the scale to its `scales`)"),
                        );
                        break;
                    }
                }
            }
        }
        // Its language's systems, where a face shapes them apart from the
        // default (else the font is the same as without).
        if let Ok(lang) = self.language(e) {
            let used = |x: &u8| {
                self.f.pack(*x as usize).is_some_and(|p| {
                    super::super::shape::language_used(&super::super::shape::Face::new(p), &lang)
                })
            };
            if lang[0] != 0 && (*fixed::at(&font.faces[..], ..nfaces)).iter().any(used) {
                font.lang = lang;
            }
        }
        // The same font is one entry.
        for k in 0..self.f.ntable {
            if (*fixed::at(&self.f.table[..], k)) == font && self.f.table_rules[k] == rules {
                return k as u8;
            }
        }
        if self.f.ntable == MAX_FONTS {
            self.error(el.pos, msg!(b"more than 32 distinct fonts"));
            return 0;
        }
        (*fixed::at_mut(&mut self.f.table[..], self.f.ntable)) = font;
        (*fixed::at_mut(&mut self.f.table_rules[..], self.f.ntable)) = rules;
        self.f.ntable += 1;
        (self.f.ntable - 1) as u8
    }

    /// The faces family `name` gives font `f`, into `out`, how many: each
    /// its heaviest weight, its style, its pack and its rule (`NO_FACE`:
    /// the user agent's). A generic family is the user agent's settings'
    /// (or none); else the `@font-face` rules defining it, picked by
    /// stretch, style, then weight, and every rule as near as the nearest,
    /// the last defined first (the reference engine's `FindAllFontsForStyle`, its faces
    /// in reverse order, CSS Fonts 4 §4.5).
    fn family_faces(
        &self,
        f: &Computed,
        name: &[u8],
        quoted: bool,
        out: &mut [(u16, u8, u8, u8); FONT_FACES],
    ) -> usize {
        if !quoted && generic(name) {
            let face = (0..=UA_DEFAULT as usize + 1)
                .filter(|&g| g != UA_DEFAULT as usize)
                .find(|&g| same_name(GENERICS.get(g), name))
                .and_then(|g| self.ua_face(g as u8, f.style, f.weight));
            let Some((w, s, p)) = face else { return 0 };
            out[0] = (w, s, p, NO_FACE);
            return 1;
        }
        let rank = |r: &FaceRule| {
            (stretch_rank(f.stretch, r.smin, r.smax) << 20)
                + (style_rank(f.style, r.style) * 100_000 + weight_rank(f.weight, r.wmin, r.wmax))
                    as u64
        };
        let mut best = u64::MAX;
        for r in fixed::at(&self.f.rules, ..self.f.nrules) {
            if same_name(self.bytes(r.family), name) {
                best = best.min(rank(r));
            }
        }
        let mut n = 0;
        for k in (0..self.f.nrules).rev() {
            let r = &self.f.rules[k];
            if n < FONT_FACES && same_name(self.bytes(r.family), name) && rank(r) == best {
                out[n] = (r.wmax, r.style, r.pack, k as u8);
                n += 1;
            }
        }
        n
    }

    /// Whether `@font-face` rule `k` (`NO_FACE`: none) has `unicode-range`
    /// and it leaves `cp` out.
    pub(super) fn ranged(&self, k: u8) -> bool {
        self.f.rules.get(k as usize).is_some_and(|r| r.nr > 0)
    }

    /// Whether font `ix` has a face with `unicode-range`.
    pub(super) fn font_ranged(&self, ix: u8) -> bool {
        self.f
            .table_rules
            .get(ix as usize)
            .is_some_and(|rr| rr.iter().any(|&k| self.ranged(k)))
    }

    pub(super) fn out_of_range(&self, k: u8, cp: u32) -> bool {
        self.f.rules.get(k as usize).is_some_and(|r| {
            r.nr > 0
                && !(*fixed::at(&r.ranges[..], ..r.nr as usize))
                    .iter()
                    .any(|&(a, b)| (a..=b).contains(&cp))
        })
    }

    /// The advance of `0` in element `e`'s first available font, as a
    /// fraction of a px in fx (numerator, denominator): what `1ch` is (CSS
    /// Values 4 §6.1.1), measured as layout measures text (unhinted, at the
    /// font's size) and held as the reference browser holds it, to the nearest 60th of a
    /// px. `None` where Prism cannot say what the reference browser would: no
    /// face, no `0` in it (the reference browser then takes the face's average width, not
    /// CSS's half an em), or a face drawn with synthetic bold.
    pub(super) fn zero_advance(&self, e: u16) -> Option<(i64, i64)> {
        let f = self.els[e as usize].font;
        // The first face with `0` in its `unicode-range` (as the reference browser
        // measures it; its first available font may leave `0` out).
        let (wmax, _, pack, _) = self.face_in_range(&f, 0x30)?;
        if pack == NO_FACE || (f.weight >= 600 && wmax < 600 && f.synth_weight) {
            return None;
        }
        let p = self.f.pack(pack as usize)?;
        let g = p.glyph(0x30);
        if g == 0 {
            return None;
        }
        // The reference browser holds the advance in app units (60ths of a px, to the
        // nearest) before any count of it: `ch` is that, in fx.
        let em = p.units_per_em.max(1) as i64;
        let au = (p.advance(g) as i64 * f.size as i64 * 120 + 64 * em).checked_div(128 * em)?;
        Some((au * 16, 15))
    }

    /// An `ex` of element `e`, as the reference browser holds it: its first face's
    /// `OS/2` x-height (version 2 on, where set), else half an em, at its
    /// computed size, in app units (60ths of a px) to the nearest; as fx
    /// (a fraction), the form `zero_advance` gives.
    pub(super) fn ex_size(&self, e: u16) -> Option<(i64, i64)> {
        let f = self.els[e as usize].font;
        let (_, _, pack, _) = self.first_face(&f)?;
        let p = self.f.pack(pack as usize)?;
        let (xh, em) = match p.metrics().x_height as i64 {
            x if x > 0 => (x, p.units_per_em.max(1) as i64),
            _ => (1, 2),
        };
        let au = (xh * f.size as i64 * 120 + 64 * em).checked_div(128 * em)?;
        Some((au * 16, 15))
    }

    /// Font `f`'s first available font (CSS Fonts 4 §5.4, the reference engine's
    /// `GetFirstValidFont`): the first face of its leading families the
    /// document supplies whose `unicode-range` has U+0020; its heaviest
    /// weight, its style, its pack and its rule (an SVG's text, `svg.rs`).
    pub(super) fn first_face(&self, f: &Computed) -> Option<(u16, u8, u8, u8)> {
        self.face_in_range(f, 0x20)
    }

    /// The first face of font `f` whose `unicode-range` has `cp`.
    fn face_in_range(&self, f: &Computed, cp: u32) -> Option<(u16, u8, u8, u8)> {
        if f.family_initial {
            let (w, s, p) = self.ua_face(UA_DEFAULT, f.style, f.weight)?;
            return Some((w, s, p, NO_FACE));
        }
        let mut fams = [(Span::default(), false); MAX_FAMILIES];
        let nf = families(self, f.family, &mut fams).unwrap_or(0);
        for &(name, quoted) in fixed::at(&fams, ..nf) {
            let mut got = [(0, 0, NO_FACE, NO_FACE); FONT_FACES];
            let n = self.family_faces(f, self.bytes(name), quoted, &mut got);
            if n == 0 {
                return None;
            }
            if let Some(&x) = (*fixed::at(&got[..], ..n))
                .iter()
                .find(|x| !self.out_of_range(x.3, cp))
            {
                return Some(x);
            }
        }
        None
    }

    /// Where font `ix` has a face with `unicode-range`: refused where it
    /// changes the face cluster `c` is drawn from. The reference browser draws it from
    /// the first face that has it in range and has it; the session from
    /// the first that has it. A soft hyphen's hyphen is the first face's.
    fn range_cluster(&self, ix: usize, font: &Font, c: &[u32]) -> Option<&'static [u8]> {
        let rr = *self.f.table_rules.get(ix)?;
        if !rr.iter().any(|&k| self.ranged(k)) {
            return None;
        }
        let pres = segment::requested(c.len(), |k| *fixed::at(c, k));
        let pick = |all: bool| {
            let order = (0..FONT_FACES)
                .take_while(|&j| font.faces[j] != NO_FACE)
                .filter(move |&j| all || !self.out_of_range(rr[j], c[0]))
                .map(|j| font.faces[j]);
            super::super::shape::face_for(
                order,
                |x| self.f.pack(x as usize),
                *fixed::at(c, 0),
                pres,
            )
        };
        ((*fixed::at(c, 0)) == 0xAD || pick(true) != pick(false)).then_some(msg!(
            b"a character a `unicode-range` gives another face than Prism would draw it from"
        ))
    }

    /// Refuse static text element `e`'s characters that its faces cannot
    /// draw, or Prism cannot shape or lay out as a browser would. Text is
    /// checked a grapheme cluster at a time, as it is drawn (`inline.rs`):
    /// a cluster is drawn from one face, picked by its first character and
    /// its presentation (UTS #51; a colour face for an emoji).
    pub(super) fn check_text(&mut self, e: u16, t: Span) {
        if !self.profile.has(profile::CAP_TEXT) {
            return;
        }
        let ix = self.els[e as usize].font_ix as usize;
        let font = self.f.table.get(ix).copied().unwrap_or(FONT0);
        // Right-to-left text, or a right-to-left paragraph, or one whose
        // inline elements embed or isolate: laid out where the session
        // resolves its bidi levels (`bidi_refusal`; a paragraph with
        // inline elements `levels.rs`, `para_levels`).
        let bidi = self.para_bidi(self.para_of(e));
        let s = self.bytes(t);
        if bidi {
            if let Some(msg) = self.bidi_refusal(e, s) {
                let pos = self.els[e as usize].pos;
                self.error(pos, msg);
                return;
            }
        }
        if self.justify_kept(self.para_of(e)) {
            // As before it was admitted (the catalog is full).
            self.err(self.els[e as usize].pos);
            self.dm(msg!(b"this property is not admitted: "));
            self.dw(b"`text-align-last`\n");
            return;
        }
        let text = Context {
            langs: self.language(e).err(),
            apart: self.shaped_apart(e),
            // Its own value `normal` (`st_lh` holds the reference browser's height for it).
            lh_normal: {
                let f = self.els[e as usize].font;
                f.lh_num <= 0 && f.lh_fx <= 0
            },
            bidi,
        };
        let mut i = 0;
        let mut bad: Option<&[u8]> = None;
        let mut cl = [0u32; CLUSTER];
        let mut n = 0;
        let mut start = 0;
        let mut around = [0u32; WINDOW];
        loop {
            let next = (i < s.len()).then(|| utf8(fixed::at(s, i..)));
            let ends = match next {
                None => true,
                Some((cp, _)) => {
                    n == CLUSTER || {
                        (*fixed::at_mut(&mut cl[..], n)) = cp;
                        n > 0 && super::pseudo::cluster_break(&cl, n + 1, n)
                    }
                }
            };
            if ends && n > 0 {
                let w = window(s, start, &mut around);
                if let Some(msg) =
                    self.range_cluster(ix, &font, fixed::at(&cl, ..n))
                        .or_else(|| {
                            self.check_cluster(
                                &font,
                                &text,
                                fixed::at(&cl, ..n),
                                fixed::at(&around, ..w),
                            )
                        })
                {
                    bad = Some(msg);
                    break;
                }
                n = 0;
            }
            let Some((cp, used)) = next else {
                break;
            };
            if n == 0 {
                start = i;
            }
            cl[n] = cp;
            n += 1;
            i += used;
        }
        if let Some(msg) = bad {
            let pos = self.els[e as usize].pos;
            self.error(pos, msg);
        }
        // The complex shapers' scripts need a session built with them.
        let s = self.bytes(t);
        let (mut k, mut complex) = (0, false);
        while k < s.len() && !complex {
            let (cp, used) = utf8(fixed::at(s, k..));
            complex = super::super::shape::script_of(cp).complex();
            k += used.max(1);
        }
        if complex {
            self.needs |= profile::CAP_SHAPING;
        }
    }

    /// Whether block of text `p` sets `text-align-last: justify` (under
    /// any condition) and keeps its spaces (the reference browser spreads the spaces
    /// ending a last line too, which Prism hangs) or holds an atomic
    /// inline (Prism's glyphs after one take no share of the line).
    fn justify_kept(&self, p: u16) -> bool {
        let el = self.els[p as usize];
        let rows = el.row_first as usize..(el.row_first + el.row_count) as usize;
        let (mut last, mut kept) = (false, false);
        for r in rows {
            let st = self.rows[r].st;
            if st.mask & M_TEXT == 0 {
                continue;
            }
            last |=
                st.text & TX_LAST != 0 && st.text_align & TAL_MASK == (TA_JUSTIFY + 1) << TAL_SHIFT;
            kept |= st.text & TX_WHITE_SPACE != 0
                && st.white_space & WS_KEEP_COLLAPSE == 0
                && !matches!(st.white_space & WS_COLLAPSE, WS_NORMAL | WS_PRE_LINE);
        }
        last && (kept
            || (p as usize + 1..self.nel).any(|c| {
                let el = self.els[c];
                el.kind != K_RUN
                    && el.parent != NO
                    && matches!(self.els[el.parent as usize].kind, K_TEXT | K_RUN)
                    && self.para_of(el.parent) == p
            }))
    }

    /// Why text element `e`, with text `s`, cannot be laid out as a
    /// paragraph whose bidi levels the compiler resolves (`levels.rs`) and
    /// the session takes (`inline.rs`, `take_levels`, `paint_bidi`), if it
    /// cannot: it must be a paragraph of text alone, as long as the
    /// profile resolves, drawn glyph after glyph in visual order (nothing a
    /// line spreads, cuts or hangs).
    fn bidi_refusal(&self, e: u16, s: &[u8]) -> Option<&'static [u8]> {
        if !self.text_alone(e) {
            // Its paragraph's (`para_levels`).
            return None;
        }
        let n = s.iter().filter(|&&b| b & 0xC0 != 0x80).count();
        self.para_refusal(e, n, s.windows(2).any(|w| w == [0xC2, 0xAD]))
    }

    /// Why text element `e`, a paragraph of `n` items (`shy`: holding a
    /// soft hyphen), cannot be laid out by bidi levels the compiler
    /// resolves, if it cannot (`bidi_refusal`).
    pub(super) fn para_refusal(&self, e: u16, n: usize, shy: bool) -> Option<&'static [u8]> {
        let el = self.els[e as usize];
        if self.bytes(el.tag) == b"input" {
            return Some(msg!(
                b"right-to-left text in a text field: Prism edits left-to-right text only"
            ));
        }
        // As `inline::BIDI_MAX` for the profile.
        let most = if self.profile.max_shaped < 1024 {
            64
        } else {
            512
        };
        if n > most {
            return Some(msg!(b"a paragraph whose bidi levels Prism resolves (right-to-left text, or a right-to-left paragraph) is at most 512 characters (64 in a profile that shapes less)"));
        }
        if shy {
            return Some(msg!(b"a soft hyphen in a paragraph whose bidi levels Prism resolves: the hyphen a right-to-left line shows is not drawn yet"));
        }
        for r in el.row_first as usize..(el.row_first + el.row_count) as usize {
            let st = self.rows[r].st;
            if st.mask & M_TEXT == 0 {
                continue;
            }
            if st.text & TX_ALIGN != 0 && st.text_align & 3 == TA_JUSTIFY
                || st.text & TX_LAST != 0
                    && st.text_align & TAL_MASK == (TA_JUSTIFY + 1) << TAL_SHIFT
            {
                return Some(msg!(b"`text-align: justify` in a paragraph whose bidi levels Prism resolves: it does not spread a reordered line yet"));
            }
            if st.text & TX_OVERFLOW != 0 && st.ellipsis != 0 {
                return Some(msg!(b"`text-overflow: ellipsis` in a paragraph whose bidi levels Prism resolves: it does not cut a reordered line yet"));
            }
            if st.text & TX_WHITE_SPACE != 0
                && st.white_space & WS_KEEP_COLLAPSE == 0
                && st.white_space & WS_COLLAPSE != WS_NORMAL
            {
                return Some(msg!(b"preserved white space in a paragraph whose bidi levels Prism resolves: its tabs, segment breaks and hanging spaces are not reordered yet (`white-space` `normal` or `nowrap`)"));
            }
        }
        None
    }

    /// Why element `e`'s text would not be shaped with the text beside it
    /// as the reference browser shapes it, if it would not: an inline element whose
    /// language (`lang`) or `text-transform` is not its parent's breaks
    /// shaping at its edges in the reference browser (`ContinueTextRunAcrossFrames`
    /// compares them), where Prism shapes on across an edge with no
    /// margin, border or padding (`inline.rs`, `shape_block`).
    fn shaped_apart(&self, e: u16) -> Option<&'static [u8]> {
        let el = self.els[e as usize];
        let p = el.dparent;
        if el.kind != K_RUN || p == NO {
            return None;
        }
        let lang = |mut a: u16| {
            while a != NO {
                if let Some(at) = self.attr(a, b"lang") {
                    return Some(at.val);
                }
                a = self.els[a as usize].dparent;
            }
            None
        };
        let same = match (lang(e), lang(p)) {
            (Some(x), Some(y)) => self.bytes(x).eq_ignore_ascii_case(self.bytes(y)),
            (x, y) => x.is_none() && y.is_none(),
        };
        if !same {
            return Some(msg!(b"text in a script of the complex shapers in an inline element whose `lang` is not its parent's: a browser shapes it apart from the text beside it, Prism across the element's edges"));
        }
        if el.tt != self.els[p as usize].tt {
            return Some(msg!(b"text in a script of the complex shapers in an inline element whose `text-transform` is not its parent's: a browser shapes it apart from the text beside it, Prism across the element's edges"));
        }
        None
    }

    /// The OpenType language system tags a browser shapes element `e`'s
    /// text with, by its language (`lang`, inherited; HarfBuzz's mapping
    /// for the languages written in the East Asian scripts, and English):
    /// none for no language (the default system), `None` for one Prism
    /// does not map.
    pub(super) fn language_systems(&self, e: u16) -> Option<&'static [u32]> {
        use super::super::shape::tag;
        const ENG: [u32; 1] = [tag(b"ENG ")];
        const JAN: [u32; 1] = [tag(b"JAN ")];
        const KOR: [u32; 1] = [tag(b"KOR ")];
        const ZH: [u32; 4] = [tag(b"ZHS "), tag(b"ZHT "), tag(b"ZHH "), tag(b"ZHTM")];
        let mut a = e;
        while a != NO {
            if let Some(at) = self.attr(a, b"lang") {
                let v = self.bytes(at.val);
                let primary = v.split(|&c| c == b'-' || c == b'_').next().unwrap_or(b"");
                let is = |l: &[u8]| primary.eq_ignore_ascii_case(l);
                return match () {
                    _ if primary.is_empty() => Some(&[]),
                    _ if is(b"en") => Some(&ENG),
                    _ if is(b"ja") => Some(&JAN),
                    _ if is(b"ko") => Some(&KOR),
                    _ if is(b"zh") => Some(&ZH),
                    _ => None,
                };
            }
            a = self.els[a as usize].dparent;
        }
        Some(&[])
    }

    /// Element `e`'s language (`lang`, inherited) as a browser shapes its
    /// text: the OpenType language systems HarfBuzz tries for it, where
    /// Prism maps it exactly (`Font::lang`; `lang_data.rs`); else `Err`
    /// with the systems it might pick (`None`: any). No language is the
    /// default system: the reference browser passes HarfBuzz an element's language only
    /// when a `lang` gives it.
    pub(super) fn language(&self, e: u16) -> Result<[u32; FONT_LANGS], Option<&'static [u32]>> {
        let mut a = e;
        while a != NO {
            if let Some(at) = self.attr(a, b"lang") {
                return language_tags(self.bytes(at.val));
            }
            a = self.els[a as usize].dparent;
        }
        Ok([0; FONT_LANGS])
    }

    /// Why one grapheme cluster of static text in `font` cannot be drawn as
    /// a browser would draw it, if it cannot.
    /// `around` is the text about it (`window`), shaped to see whether its
    /// language changes what it shapes to.
    fn check_cluster(
        &self,
        font: &Font,
        text: &Context,
        c: &[u32],
        around: &[u32],
    ) -> Option<&'static [u8]> {
        use super::super::shape::Script;
        if matches!(*fixed::at(c, 0), 0x20 | 0x09 | 0x0A | 0x0C | 0x0D) {
            return None;
        }
        // A hidden control as `transform::hidden_text` writes it, or a
        // zero width space: the shaper hides them, whatever the face.
        if c.iter().all(|&x| matches!(x, 0x34F | 0x200B)) {
            return None;
        }
        // A soft hyphen draws nothing; a line breaking at it shows U+2010
        // from the first face, or U+002D (`inline::Tree::hyphen`): refused
        // where that face has neither.
        if c[0] == 0xAD {
            let first = self.f.pack(font.faces[0] as usize)?;
            return (!first.has(0x2010) && !first.has(0x2D)).then_some(msg!(
                b"a character none of its fonts has (a browser would draw it from another font)"
            ));
        }
        let pres = segment::requested(c.len(), |k| *fixed::at(c, k));
        let mut east_asian = None;
        let mut complex = None;
        for &cp in c {
            if (0xE0100..=0xE01EF).contains(&cp) {
                return Some(msg!(b"a variation selector of the supplement (VS17-VS256): Prism draws the base character's default glyph, and does not read a font's variation sequences (`cmap` format 14) yet"));
            }
            let script = super::super::shape::script_of(cp);
            if script == Script::Other {
                return Some(msg!(b"a character in a script Prism does not shape yet (it shapes Latin, Greek, Cyrillic, Han, kana, Bopomofo, Hangul syllables, Ethiopic, Hebrew, Braille, Arabic, Devanagari, Bengali, Gurmukhi, Gujarati, Oriya, Tamil, Telugu, Kannada, Malayalam, Balinese and Tai Tham, horizontally)"));
            }
            if script.complex() {
                if !self.profile.has(profile::CAP_SHAPING) {
                    return Some(msg!(b"text in a script of the complex shapers (Arabic, the Indic scripts, Balinese, Tai Tham), which this profile does not shape (its session is built without them)"));
                }
                if let Some(msg) = text.apart {
                    return Some(msg);
                }
                complex = Some(script);
            }
            if !text.bidi && rtl_class(cp) {
                return Some(msg!(b"right-to-left text (a character of Bidi_Class R, AL or AN, or an RLE, RLO or RLI: UAX #9 gives it an odd level or reorders it) outside a paragraph whose bidi levels Prism resolves"));
            }
            if text.bidi && super::super::shape::bidi_class(cp) >= super::super::shape::bidi::LRE {
                return Some(msg!(b"an explicit embedding, override or isolate character (U+202A-202E, U+2066-2069) in a paragraph whose bidi levels Prism resolves: the session resolves implicit levels only (UAX #9 W1-I2, one isolating run sequence)"));
            }
            if text.bidi && super::super::shape::bidi::mirrored(cp) {
                // L4: the session mirrors the paired brackets and a few
                // others (`bidi::mirror_few`), from the face's own glyph.
                let first = self.f.pack(font.faces[0] as usize)?;
                let few = super::super::shape::bidi::mirror_few(cp);
                if few.is_none_or(|m| !first.has(m)) {
                    return Some(msg!(b"a mirrored character (Bidi_Mirrored) other than a paired bracket, < >, \xc2\xab \xc2\xbb, \xe2\x80\xb9 \xe2\x80\xba or \xe2\x89\xa4 \xe2\x89\xa5, or one whose mirror its font lacks, in a paragraph whose bidi levels Prism resolves (HarfBuzz mirrors it at an odd level)"));
                }
            }
            if matches!(
                script,
                Script::Han | Script::Kana | Script::Bopomofo | Script::Hangul
            ) {
                east_asian = Some(script);
            }
            // An emoji keycap's enclosing mark is part of the emoji, drawn
            // by the colour face as one glyph.
            let keycap = cp == 0x20E3 && c.get(1).copied() == Some(segment::VS16);
            if !keycap
                && cp != 0x34F
                && ((0x300..=0x36F).contains(&cp)
                    || (0x1AB0..=0x1AFF).contains(&cp)
                    || (0x1DC0..=0x1DFF).contains(&cp)
                    || (0x20D0..=0x20FF).contains(&cp)
                    || (0x302A..=0x302D).contains(&cp)
                    || (0x3099..=0x309A).contains(&cp)
                    || (0xFE20..=0xFE2F).contains(&cp))
            {
                return Some(msg!(
                    b"a combining mark (Prism does not yet normalise text as a browser does)"
                ));
            }
        }
        let order = font.faces.iter().copied().take_while(|&x| x != NO_FACE);
        let Some((x, styled)) =
            super::super::shape::face_for(order, |x| self.f.pack(x as usize), c[0], pres)
        else {
            return Some(msg!(
                b"a character none of its fonts has (a browser would draw it from another font)"
            ));
        };
        let pack = self.f.pack(x as usize)?;
        if !styled && pack.format == gp::FORMAT_PICTURE && pres == segment::Presentation::Emoji {
            return Some(GRADIENT);
        }
        if !styled {
            return Some(match pres {
                segment::Presentation::Emoji => msg!(b"an emoji asked for in colour (U+FE0F, a modifier or a tag) its fonts have only as text (a browser would use an emoji font of its own): name a colour font (`@font-face`, baked `format: picture` or `rgba8`) in `font-family`"),
                _ => msg!(b"an emoji asked for as text (U+FE0E) its fonts have only in colour (a browser would draw it from a text font of its own): name a text font that has it in `font-family`"),
            });
        }
        // The rest of the cluster is drawn from the same face: what it
        // lacks a browser would draw from another, but an invisible
        // character of an emoji sequence draws nothing.
        if c[1..]
            .iter()
            .any(|&cp| !pack.has(cp) && !segment::emoji_ignorable(cp) && cp != 0x34F)
        {
            return Some(msg!(b"a character of an emoji sequence its emoji font does not have (a browser would draw it from another font)"));
        }
        // Arabic as HarfBuzz shapes it with the face's own forms and
        // positions: its fallback shaping (presentation forms, where the
        // face lacks a joining feature) and fallback mark positioning
        // (where it has no `GPOS`) are not done.
        if complex == Some(Script::Arabic) {
            use super::super::shape::{has_feature, tag, Face};
            let face = Face::new(pack);
            // HarfBuzz falls back only where the face has none of the four
            // (`arabic_plan->do_fallback`); a face without `isol` is
            // usual, its isolated forms being the nominal glyphs.
            let forms = [tag(b"isol"), tag(b"fina"), tag(b"medi"), tag(b"init")]
                .iter()
                .any(|&t| has_feature(&face, Script::Arabic, &font.lang, t));
            if !forms {
                return Some(msg!(b"Arabic text in a face without its joining forms (`isol`, `fina`, `medi` and `init` for the Arabic script, in its language): HarfBuzz shapes it with Unicode's presentation forms, which Prism does not"));
            }
            if c.len() > 1 && !face.has_gpos() {
                return Some(msg!(b"an Arabic cluster with marks in a face without `GPOS`: HarfBuzz places the marks by their combining classes (fallback positioning), which Prism does not"));
            }
        }
        // A browser shapes by the text's language system (`locl` and the
        // rest), as Prism does where it maps the language (`Font::lang`);
        // where it does not, refused where the face shapes the text about
        // the cluster apart in the systems the language might pick (East
        // Asian text) or any of the script's systems differs from the
        // default.
        if let Some(langs) = text.langs {
            use super::super::shape::{shape_run, Buffer, Face, Features};
            let face = Face::new(pack);
            let script = east_asian
                .or(complex)
                .unwrap_or(super::super::shape::script_of(c[0]));
            let apart = match langs {
                Some(tags) if east_asian.is_some() => tags.iter().any(|&lang| {
                    let mut f = Features::defaults();
                    let (mut a, mut b) = (Buffer::<CLUSTER>::new(), Buffer::<CLUSTER>::new());
                    shape_run(&face, around, script, &f, &mut a);
                    f.lang = [lang, 0, 0];
                    shape_run(&face, around, script, &f, &mut b);
                    let key = |g: &super::super::shape::Glyph| {
                        (
                            g.id,
                            g.cluster,
                            g.x_advance,
                            g.y_advance,
                            g.x_offset,
                            g.y_offset,
                        )
                    };
                    a.len != b.len
                        || a.as_slice()
                            .iter()
                            .zip(b.as_slice())
                            .any(|(x, y)| key(x) != key(y))
                }),
                l => super::super::shape::language_matters(&face, script, l),
            };
            if apart {
                return Some(msg!(b"text in a language its font shapes differently from its default (an OpenType language system: `locl` and the like) where Prism does not map the language exactly (a two-letter primary language subtag, with region and script subtags that do not change its systems, as HarfBuzz maps it; `lang_data.rs`)"));
            }
        }
        // With `line-height: normal` a browser's line reaches as far as
        // every face its text draws from (the reference browser, measured);
        // Prism's reaches as far as the first face.
        if text.lh_normal && x != font.faces[0] {
            if let Some(first) = self.f.pack(font.faces[0] as usize) {
                let (a0, d0) = reach(&first, font.size);
                let (a, d) = reach(&pack, font.size);
                if a > a0 || d > d0 {
                    return Some(msg!(b"a character drawn from a later face of its `font-family` that reaches higher or lower than the first, with `line-height: normal`: a browser makes the line taller for it, Prism takes the first face's line (set a `line-height`, or name the taller font first)"));
                }
            }
        }
        if pack.format == gp::FORMAT_PICTURE {
            if self.profile.sharpness != profile::SHARP_RUNTIME {
                return Some(msg!(b"a colour glyph drawn as a picture (a `format: picture` pack, COLR), which this profile does not draw: it draws colour glyphs from bitmap strikes only (`format: rgba8`, CBDT); Fluxor's `font_bake` cannot yet bake COLR to rgba8"));
            }
            // Each glyph the cluster shapes to must have its colour drawing:
            // `font_bake` leaves out one it cannot draw (a gradient, F-6),
            // which a browser draws.
            let face = super::super::shape::Face::new(pack);
            let mut buf = super::super::shape::Buffer::<CLUSTER>::new();
            super::super::shape::shape_run(
                &face,
                c,
                super::super::shape::Script::Common,
                &super::super::shape::Features::defaults(),
                &mut buf,
            );
            let table = pack.colour_glyphs()?;
            if buf.glyphs[..buf.len]
                .iter()
                .any(|g| g.id != super::super::shape::HIDDEN && table.position(g.id).is_none())
            {
                return Some(GRADIENT);
            }
        }
        None
    }

    /// The height of one line of text element `e`: its `line-height`, or
    /// its font's `normal` (the first face's ascent and descent rounded up
    /// and its line gap rounded, as the session computes it).
    pub(super) fn line_box(&self, e: u16) -> i32 {
        let el = self.els[e as usize];
        if el.st_lh > 0 {
            return el.st_lh;
        }
        let font = self
            .f
            .table
            .get(el.font_ix as usize)
            .copied()
            .unwrap_or(FONT0);
        let Some(pack) = (font.faces[0] != NO_FACE)
            .then(|| self.f.pack(font.faces[0] as usize))
            .flatten()
        else {
            return 0;
        };
        let m = pack.metrics();
        let (a, d) = reach(&pack, font.size);
        // The line gap counts only with the typo metrics: the reference browser on
        // Linux leaves out `hhea`'s (measured).
        let g = if m.flags & gp::METRIC_USE_TYPO != 0 {
            m.typo_line_gap
        } else {
            0
        };
        let round = |v: i32| (v + FX / 2).div_euclid(FX) * FX;
        a + d + round(scaled(&pack, g.max(0), font.size))
    }

    /// The fonts section of the image.
    pub(super) fn fonts_section(&self, out: &mut [u8]) -> usize {
        let need = 4 + self.f.npacks * 32 + self.f.ntable * FONT;
        if out.len() < need {
            return 0;
        }
        fixed::put(out, 0, &[self.f.npacks as u8, self.f.ntable as u8, 0, 0]);
        let mut o = 4;
        for k in 0..self.f.npacks {
            let d = self
                .f
                .pack(k)
                .and_then(|p| p.source_digest())
                .unwrap_or(&[0; 32]);
            fixed::put(out, o, d);
            o += 32;
        }
        for k in 0..self.f.ntable {
            let mut b = [0u8; FONT];
            (*fixed::at(&self.f.table[..], k)).write(&mut b);
            fixed::put(out, o, &b);
            o += FONT;
        }
        o
    }
}

/// What a static text's check needs of its element: the OpenType language
/// systems its language might pick where Prism does not map it exactly
/// (`C::language`: `None` mapped, `Some(None)` any) and whether its
/// `line-height` is `normal`.
struct Context {
    langs: Option<Option<&'static [u32]>>,
    /// Why text of the complex shapers here would be shaped apart from
    /// the text beside it as Prism does not (`C::shaped_apart`).
    apart: Option<&'static [u8]>,
    lh_normal: bool,
    /// In a paragraph whose bidi levels the session resolves.
    bidi: bool,
}

/// Whether UAX #9 could give `cp` an odd level or reorder it in a
/// left-to-right paragraph: Bidi_Class R, AL or AN, or RLE, RLO or RLI.
pub(super) fn rtl_class(cp: u32) -> bool {
    use super::super::shape::bidi;
    matches!(
        super::super::shape::bidi_class(cp),
        bidi::R | bidi::AL | bidi::AN | bidi::RLE | bidi::RLO | bidi::RLI
    )
}

/// The code points a cluster's language check shapes: some before the
/// cluster and the rest after it, as far as a ligature or context reaches.
/// Shaped into a `Buffer<CLUSTER>`, the one the colour check uses: another
/// size would build another copy of the shaper.
const WINDOW: usize = 24;
const _: () = assert!(WINDOW <= CLUSTER);

/// The code points of `s` about byte `at` (a character's start) into
/// `out`: up to 8 before it and the rest after; how many.
fn window(s: &[u8], at: usize, out: &mut [u32; WINDOW]) -> usize {
    let mut from = at;
    let mut back = 0;
    while from > 0 && back < 8 {
        from -= 1;
        if (*fixed::at(s, from)) & 0xC0 != 0x80 {
            back += 1;
        }
    }
    let (mut i, mut n) = (from, 0);
    while i < s.len() && n < WINDOW {
        let (cp, used) = utf8(fixed::at(s, i..));
        out[n] = cp;
        n += 1;
        i += used.max(1);
    }
    n
}

/// `units` of `pack` at `size` fx, in fx, rounded to nearest (as
/// `inline.rs` scales them).
fn scaled(pack: &gp::Pack, units: i16, size: i32) -> i32 {
    let upem = pack.units_per_em.max(1) as i64;
    let n = units as i64 * size as i64;
    let v = if n >= 0 {
        (2 * n + upem) / (2 * upem)
    } else {
        -((-2 * n + upem) / (2 * upem))
    };
    v as i32
}

/// How far a face reaches above and below the baseline at `size` fx: its
/// ascent and descent (`OS/2` typo metrics when it asks for them, else
/// `hhea`), each rounded up to a whole pixel, as layout has them
/// (`inline.rs`, `metrics_of`).
fn reach(pack: &gp::Pack, size: i32) -> (i32, i32) {
    let m = pack.metrics();
    let (a, d) = if m.flags & gp::METRIC_USE_TYPO != 0 {
        (m.typo_ascent, m.typo_descent)
    } else {
        (m.hhea_ascent, m.hhea_descent)
    };
    let ceil = |v: i32| (v + FX - 1).div_euclid(FX) * FX;
    (ceil(scaled(pack, a, size)), ceil(-scaled(pack, d, size)))
}

/// Whether `p` is a font property the font pass computes.
pub fn font_property(p: &[u8]) -> bool {
    p.starts_with(b"font")
        || matches!(
            as_word(p),
            "line-height" | "letter-spacing" | "word-spacing" | "text-rendering"
        )
}

/// `font-variant-ligatures` as `FF_*` bits.
fn ligatures(v: &[u8]) -> Option<u8> {
    match as_word(v) {
        "normal" | "initial" => return Some(0),
        "none" => return Some(FF_NO_COMMON_LIGATURES | FF_NO_CONTEXTUAL),
        _ => {}
    }
    let mut bits = 0;
    for part in v.split(|&c| is_space(c)).filter(|p| !p.is_empty()) {
        bits |= match as_word(part) {
            "common-ligatures" => 0,
            "no-common-ligatures" => FF_NO_COMMON_LIGATURES,
            "discretionary-ligatures" => FF_DISCRETIONARY,
            "no-discretionary-ligatures" => 0,
            "historical-ligatures" => FF_HISTORICAL,
            "no-historical-ligatures" => 0,
            "contextual" => 0,
            "no-contextual" => FF_NO_CONTEXTUAL,
            _ => return None,
        };
    }
    Some(bits)
}

/// `font-feature-settings`: `"tag" [on | off | n], ...`.
fn settings(v: &[u8], out: &mut [(u32, u32); FONT_SETTINGS]) -> Option<usize> {
    let mut n = 0;
    for item in v.split(|&c| c == b',') {
        let item = trim(item);
        if item.len() < 6 || !(item[0] == b'"' || item[0] == b'\'') || item[5] != item[0] {
            return None;
        }
        let t = fixed::at(item, 1..5);
        if !t.iter().all(|&c| (0x20..=0x7E).contains(&c)) {
            return None;
        }
        let rest = trim(fixed::at(item, 6..));
        let value = match as_word(rest) {
            "" | "on" => 1,
            "off" => 0,
            _ => {
                let m = milli(rest)?;
                if m % 1000 != 0 || m < 0 {
                    return None;
                }
                (m / 1000) as u32
            }
        };
        if n == FONT_SETTINGS {
            return None;
        }
        out[n] = (u32::from_be_bytes([t[0], t[1], t[2], t[3]]), value);
        n += 1;
    }
    Some(n)
}

/// The first `url(...)` of a `src` value: the bounds of what it names.
fn url_of(v: &[u8]) -> Option<(usize, usize)> {
    let s = find(v, b"url(")? + 4;
    let e = (*fixed::at(v, s..)).iter().position(|&c| c == b')')? + s;
    let (mut a, mut b) = (s, e);
    while a < b && is_space(*fixed::at(v, a)) {
        a += 1;
    }
    while b > a && is_space(*fixed::at(v, b - 1)) {
        b -= 1;
    }
    if b > a + 1 && ((*fixed::at(v, a)) == b'"' || v[a] == b'\'') && (*fixed::at(v, b - 1)) == v[a]
    {
        a += 1;
        b -= 1;
    }
    (b > a).then_some((a, b))
}

/// A decimal ratio in eighths (`1.5` is 12), when it is a whole number of
/// them.
fn eighths(p: &[u8]) -> Option<i32> {
    let (whole, frac) = match p.iter().position(|&c| c == b'.') {
        Some(d) => (fixed::at(p, ..d), fixed::at(p, d + 1..)),
        None => (p, &b""[..]),
    };
    if whole.is_empty() || frac.len() > 3 || !whole.iter().chain(frac).all(u8::is_ascii_digit) {
        return None;
    }
    let mut w = 0i32;
    for &c in whole {
        w = w.checked_mul(10)?.checked_add((c - b'0') as i32)?;
    }
    // Thousandths, then eighths when they divide.
    let mut f = 0i32;
    for k in 0..3 {
        f = f * 10 + frac.get(k).map_or(0, |&c| (c - b'0') as i32);
    }
    if (f * 8) % 1000 != 0 {
        return None;
    }
    w.checked_mul(8)?.checked_add(f * 8 / 1000)
}

/// The OpenType language systems HarfBuzz tries for BCP 47 tag `v`
/// (`C::language`): a two-letter primary subtag with region and script
/// subtags that do not change it, by `lang_data.rs`; an extended language,
/// a variant, a private use or another tag is `Err(None)`.
fn language_tags(v: &[u8]) -> Result<[u32; FONT_LANGS], Option<&'static [u32]>> {
    let mut subs = v.split(|&c| c == b'-' || c == b'_');
    let primary = subs.next().unwrap_or(b"");
    if primary.is_empty() {
        return Ok([0; FONT_LANGS]);
    }
    let code = [
        primary[0].to_ascii_lowercase(),
        primary.get(1).map_or(0, u8::to_ascii_lowercase),
    ];
    let row = match lang_data::LANGUAGES.iter().find(|r| r.0 == code) {
        Some(r) if primary.len() == 2 => r,
        _ => return Err(None),
    };
    let mut plain = true;
    // HarfBuzz reads no subtag from the first singleton on (`tr-TR-u-nu-latn`
    // is `tr-TR`), save the private use `-x-hbot…`/`-x-hbsc…` that name tags.
    let (mut ended, mut private) = (false, false);
    for sub in subs {
        if sub.len() == 1 {
            ended = true;
            private |= sub.eq_ignore_ascii_case(b"x");
            continue;
        }
        if ended {
            let named = sub.len() > 4
                && (sub[..4].eq_ignore_ascii_case(b"hbot")
                    || sub[..4].eq_ignore_ascii_case(b"hbsc"));
            if private && named {
                return Err(None);
            }
            continue;
        }
        let alpha = sub.iter().all(u8::is_ascii_alphabetic);
        let ok = match sub.len() {
            2 => alpha,
            3 => sub.iter().all(u8::is_ascii_digit),
            4 => {
                alpha
                    && !lang_data::SPECIAL
                        .iter()
                        .any(|x| x.eq_ignore_ascii_case(sub))
            }
            _ => false,
        };
        if !ok {
            return Err(None);
        }
        plain = false;
    }
    match lang_data::VARIES.iter().find(|r| r.0 == code) {
        Some(r) if !plain => Err(Some(fixed::at(&r.1, ..))),
        _ => Ok(row.1),
    }
}
