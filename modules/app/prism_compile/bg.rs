//! Raster background images (CSS Backgrounds 3 §2-§3), as the reference browser
//! draws them: one `url()` layer with `background-repeat`, `-position`,
//! `-size`, `-origin`, `-clip` and `-attachment`, cascaded whole when the
//! document compiles (`bg_plan`), as borders are, and written as one
//! `GK_IMAGE` layer (`document::GK_IMAGE`) in the gradient's place; the
//! session paints it as a `pattern` paint of the decoded image
//! (`layout.rs`), its tile's origin on the nearest device pixel and its
//! size exact, sampled across tile seams as the reference browser samples
//! a repeated image.
//!
//! The driver reads each `url()` a background names for its natural size
//! (`driver.rs`, after the stylesheets); one that cannot be read or is no
//! image draws nothing, as the reference browser draws nothing for it, with a warning.
//!
//! Refused, where they stand: more than one layer; `space`; `local`;
//! `background-clip: text`; a gradient with any longhand not at its
//! initial value; the canvas (`body`'s or `html`'s image); an inline box;
//! rounded corners; background longhands under more than one condition;
//! a relative `url()` in a stylesheet of another directory; a profile
//! whose session does not rasterise.

use super::*;

/// The `url()`s a document's backgrounds name.
pub const MAX_BGS: usize = 8;

/// A `url()` a background names, and what its file is.
#[derive(Clone, Copy, Default)]
pub struct BgImg {
    /// Its text where it was found, before the sheets are parsed (which
    /// may move it: `blank_comments`), and that text hashed (`fnv`).
    pub url: Span,
    pub hash: u64,
    /// Where it is reported: its text in a sheet, its `style` attribute.
    pub pos: u32,
    pub w: u16,
    pub h: u16,
    pub state: u8,
}
/// URL text `u` hashed (64-bit FNV-1a): a background image's name once
/// its sheet is parsed.
pub(super) fn fnv(u: &[u8]) -> u64 {
    u.iter().fold(0xcbf2_9ce4_8422_2325, |h, &c| {
        (h ^ c as u64).wrapping_mul(0x0100_0000_01b3)
    })
}

/// `BgImg::state`: an image, or nothing to draw (0: not read yet).
pub const BG_OK: u8 = 1;
pub const BG_NONE: u8 = 2;

/// The longhands a declaration sets (`plan` bits).
const L_IMAGE: u8 = 1;
const L_REPEAT: u8 = 2;
const L_POS_X: u8 = 4;
const L_POS_Y: u8 = 8;
const L_SIZE: u8 = 16;
const L_ORIGIN: u8 = 32;
const L_CLIP: u8 = 64;
const L_ATTACH: u8 = 128;
const L_ALL: u8 = 255;

/// One layer as the cascade builds it: its image (the value's bytes: a
/// `url()`, a gradient, or empty for `none`) and its longhands.
#[derive(Clone, Copy)]
pub struct Layer {
    pub(super) img: Span,
    /// `GK_IMAGE`'s `a` bits for the repeat, origin, clip, attachment and
    /// `contain` / `cover`.
    pub(super) rx: i32,
    pub(super) ry: i32,
    pub(super) pos: [Sz; 2],
    pub(super) size: [Sz; 2],
    pub(super) fit: i32,
    pub(super) origin: i32,
    pub(super) clip: i32,
    pub(super) fixed: bool,
    /// Where the image was set, for refusals.
    pub(super) at: u32,
}

pub(super) const LAYER0: Layer = Layer {
    img: Span { s: 0, n: 0 },
    rx: BR_REPEAT,
    ry: BR_REPEAT,
    pos: [Sz { kind: SZ_PCT, v: 0 }; 2],
    size: [Sz::AUTO; 2],
    fit: 0,
    origin: 1,
    clip: 0,
    fixed: false,
    at: 0,
};

/// An element's background layer from its rules: under no condition
/// (`base`), the last match setting each longhand so (`last`), and which
/// matches under a condition set any.
pub struct Plan {
    base: Layer,
    last: [i16; 8],
    cond: u64,
}

/// Whether `p` is a property of the background layer.
pub fn layer_prop(p: &[u8]) -> bool {
    words(b"background background-image background-repeat background-position background-position-x background-position-y background-size background-origin background-clip background-attachment", p)
}

/// Whether `v` names an image by `url(`, in any case.
fn has_url(v: &[u8]) -> bool {
    find_ci(v, b"url(")
}

/// The bytes a `url(...)` at `v[0]` names (quotes and white space off),
/// as offsets in `v`.
pub(super) fn url_in(v: &[u8]) -> Option<(usize, usize)> {
    if v.len() < 5 || !v[..4].eq_ignore_ascii_case(b"url(") {
        return None;
    }
    let close = close_paren(fixed::at(v, 3..))? + 3;
    let (mut a, mut b) = (4, close);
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
    Some((a, b))
}

/// The tokens of a background value: words split at white space and at a
/// `/` outside parentheses (the `/` its own token).
pub(super) fn tokens<'a>(v: &'a [u8], out: &mut [&'a [u8]; 16]) -> Option<usize> {
    let mut n = 0;
    let mut i = 0;
    while let Some(w) = word(v, &mut i) {
        let mut rest = w;
        loop {
            let mut depth = 0u32;
            let cut = rest.iter().position(|&c| {
                match c {
                    b'(' => depth += 1,
                    b')' => depth = depth.saturating_sub(1),
                    _ => {}
                }
                c == b'/' && depth == 0
            });
            let (head, tail) = match cut {
                Some(k) => (fixed::at(rest, ..k), Some(fixed::at(rest, k + 1..))),
                None => (rest, None),
            };
            for t in [head, if tail.is_some() { &b"/"[..] } else { &b""[..] }] {
                if !t.is_empty() {
                    if n == out.len() {
                        return None;
                    }
                    (*fixed::at_mut(&mut out[..], n)) = t;
                    n += 1;
                }
            }
            match tail {
                Some(t) => rest = t,
                None => break,
            }
        }
    }
    Some(n)
}

/// A `background-repeat` keyword: across and down.
pub(super) fn repeat_word(w: &[u8]) -> Option<(i32, i32)> {
    let one = |r: i32| Some((r, r));
    if w.eq_ignore_ascii_case(b"repeat-x") {
        Some((BR_REPEAT, BR_NONE))
    } else if w.eq_ignore_ascii_case(b"repeat-y") {
        Some((BR_NONE, BR_REPEAT))
    } else if w.eq_ignore_ascii_case(b"repeat") {
        one(BR_REPEAT)
    } else if w.eq_ignore_ascii_case(b"no-repeat") {
        one(BR_NONE)
    } else if w.eq_ignore_ascii_case(b"round") {
        one(BR_ROUND)
    } else if w.eq_ignore_ascii_case(b"space") {
        one(-1)
    } else {
        None
    }
}

/// A box keyword: 0 the border box, 1 the padding box, 2 the content box
/// (3: `text`).
pub(super) fn box_word(w: &[u8]) -> Option<i32> {
    if w.eq_ignore_ascii_case(b"border-box") {
        Some(0)
    } else if w.eq_ignore_ascii_case(b"padding-box") {
        Some(1)
    } else if w.eq_ignore_ascii_case(b"content-box") {
        Some(2)
    } else if w.eq_ignore_ascii_case(b"text") {
        Some(3)
    } else {
        None
    }
}

/// A position keyword: its percentage and axis (1 across, 2 down, 3
/// either).
pub(super) fn pos_keyword(w: &[u8]) -> Option<(i32, u8)> {
    if w.eq_ignore_ascii_case(b"left") {
        Some((0, 1))
    } else if w.eq_ignore_ascii_case(b"right") {
        Some((10_000, 1))
    } else if w.eq_ignore_ascii_case(b"top") {
        Some((0, 2))
    } else if w.eq_ignore_ascii_case(b"bottom") {
        Some((10_000, 2))
    } else if w.eq_ignore_ascii_case(b"center") {
        Some((5_000, 3))
    } else {
        None
    }
}

/// `background-position` (CSS Backgrounds 3 §3.6, its `<bg-position>`):
/// one to four words; an offset from the right or bottom edge is
/// `BG_END` (a percentage is taken from 100%).
pub(super) fn bg_position(w: &[&[u8]]) -> Option<[Sz; 2]> {
    if w.len() <= 2 {
        return position(w);
    }
    // Three or four: keywords, each but `center` perhaps with an offset.
    let mut out = [Sz {
        kind: SZ_PCT,
        v: 5_000,
    }; 2];
    let mut seen = 0u8;
    let mut i = 0;
    while i < w.len() {
        let (p, axis) = pos_keyword(w[i])?;
        i += 1;
        let off = match w.get(i).copied().and_then(stop_at) {
            Some(o) if p != 5_000 => {
                i += 1;
                Some(o)
            }
            _ => None,
        };
        // `center` takes the axis the other keyword leaves.
        let ax = match axis {
            3 if seen & 1 == 0 => 1,
            3 => 2,
            a => a,
        };
        if seen & ax != 0 {
            return None;
        }
        seen |= ax;
        let k = (ax - 1) as usize;
        (*fixed::at_mut(&mut out[..], k)) = match off {
            None => Sz { kind: SZ_PCT, v: p },
            Some(o) if p == 0 => o,
            Some(o) if o.kind == SZ_PCT => Sz {
                kind: SZ_PCT,
                v: 10_000 - o.v,
            },
            Some(o) => Sz {
                kind: SZ_PX | BG_END,
                v: o.v,
            },
        };
    }
    (seen == 3).then_some(out)
}

/// `background-size`: `auto`, `contain`, `cover`, or one or two sizes
/// (px, percentages, `auto`; the second `auto` when one is given).
pub(super) fn bg_size(w: &[&[u8]], l: &mut Layer) -> Option<()> {
    let one = |v: &[u8]| -> Option<Sz> {
        if v.eq_ignore_ascii_case(b"auto") {
            return Some(Sz::AUTO);
        }
        let z = stop_at(v)?;
        (z.v >= 0).then_some(z)
    };
    l.fit = 0;
    match *w {
        [a] if a.eq_ignore_ascii_case(b"contain") => {
            l.fit = BG_CONTAIN;
            l.size = [Sz::AUTO; 2];
        }
        [a] if a.eq_ignore_ascii_case(b"cover") => {
            l.fit = BG_COVER;
            l.size = [Sz::AUTO; 2];
        }
        [a] => l.size = [one(a)?, Sz::AUTO],
        [a, b] => l.size = [one(a)?, one(b)?],
        _ => return None,
    }
    Some(())
}

impl C {
    /// Note each `url()` a background names (the driver reads them for
    /// their natural size). Called once the stylesheets are read, before
    /// they are parsed: their text and the `style` attributes are scanned
    /// for `background` and `background-image` declarations.
    pub fn bg_urls(&mut self) {
        self.nbgs = 0;
        for k in 0..self.nsheets {
            let s = self.sheets[k];
            if !self.bg_scan(s, None) {
                return;
            }
        }
        for e in 0..self.nel {
            if let Some(a) = self.attr(e as u16, b"style") {
                if !self.bg_scan(a.val, Some(a.pos)) {
                    return;
                }
            }
        }
    }

    /// The background `url()`s of CSS text `t` noted (`bg_urls`); false
    /// when there are more than Prism draws (refused).
    fn bg_scan(&mut self, t: Span, attr: Option<u32>) -> bool {
        let (s, e) = (t.s as usize, (t.s + t.n) as usize);
        let mut i = s;
        while i + 4 < e {
            if !self.mem[i..i + 4].eq_ignore_ascii_case(b"url(") {
                i += 1;
                continue;
            }
            // The declaration's property: from the last `;` or `{` (or
            // the text's start) to its `:`.
            let mut d = i;
            while d > s && self.mem[d - 1] != b';' && self.mem[d - 1] != b'{' {
                d -= 1;
            }
            let decl = fixed::at(&self.mem, d..i);
            let name = decl
                .iter()
                .position(|&c| c == b':')
                .map(|c| trim(fixed::at(decl, ..c)));
            // A `mask-image`'s raster too (`mask.rs`); its SVG files are
            // pictures (`css_svgs`).
            let mask = name.is_some_and(|n| {
                n.eq_ignore_ascii_case(b"mask") || n.eq_ignore_ascii_case(b"mask-image")
            });
            let bg = mask
                || name.is_some_and(|n| {
                    n.eq_ignore_ascii_case(b"background")
                        || n.eq_ignore_ascii_case(b"background-image")
                });
            let Some((a, b)) = url_in(fixed::at(&self.mem, i..e)) else {
                i += 4;
                continue;
            };
            let url = Span {
                s: (i + a) as u32,
                n: (b - a) as u32,
            };
            i += b;
            let u = self.bytes(url);
            let f = u.iter().position(|&c| c == b'#').unwrap_or(u.len());
            // SVG files are pictures (`css_svgs`, `bgsvg.rs`).
            if !bg || svg_url(u) || mask && f == 0 {
                continue;
            }
            let hash = fnv(self.bytes(url));
            let known = self.bgs[..self.nbgs].iter().any(|g| g.hash == hash);
            if known {
                continue;
            }
            if self.nbgs == MAX_BGS {
                self.error(
                    attr.unwrap_or(url.s),
                    msg!(b"more background images than Prism draws: eight `url()`s at most"),
                );
                return false;
            }
            self.bgs[self.nbgs] = BgImg {
                url,
                hash,
                pos: attr.unwrap_or(url.s),
                ..BgImg::default()
            };
            self.nbgs += 1;
        }
        true
    }

    /// The path of background image `k`'s `url()`, for reading.
    pub fn bg_url(&self, k: usize) -> &[u8] {
        self.bytes(self.bgs[k].url)
    }

    /// Background image `k` read: natural size `w` x `h`, or `None` (no
    /// image: drawn as nothing, as the reference browser draws it, with `why`).
    pub fn bg_read(&mut self, k: usize, size: Option<(u32, u32)>, why: &[u8]) {
        let g = &mut self.bgs[k];
        match size {
            Some((w, h)) if w > 0 && h > 0 && w <= 0xFFFF && h <= 0xFFFF => {
                g.w = w as u16;
                g.h = h as u16;
                g.state = BG_OK;
            }
            _ => {
                g.state = BG_NONE;
                let (u, pos) = (g.url, g.pos);
                self.warn(pos);
                self.dm(why);
                self.dw(b"`");
                self.dspan(u);
                self.dw(b"`\n");
            }
        }
    }

    /// Background image `k` refused: `msg`, its `url()` named.
    pub fn bg_refuse(&mut self, k: usize, msg: &[u8]) {
        let (u, pos) = (self.bgs[k].url, self.bgs[k].pos);
        self.error_span(pos, msg, u, b"");
    }

    /// Element `e`'s background layer from its matches `ms`, when any of
    /// them names an image by `url()` or sets a longhand past
    /// `background-image` (else `None`: gradients and colours as before).
    pub(super) fn bg_plan(&mut self, e: u16, ms: &[Match]) -> Option<Plan> {
        let mut on = false;
        for m in ms {
            let rule = self.rules[m.rule as usize];
            for d in rule.decl..rule.decl + rule.ndecl {
                let decl = self.decls[d as usize];
                let p = self.bytes(decl.prop);
                if !layer_prop(p) {
                    continue;
                }
                let plain = p == b"background" || p == b"background-image";
                on |= !plain || has_url(self.bytes(decl.val));
            }
        }
        if !on {
            return None;
        }
        let mut plan = Plan {
            base: LAYER0,
            last: [-1; 8],
            cond: 0,
        };
        for (i, m) in ms.iter().enumerate() {
            let rule = self.rules[m.rule as usize];
            let mut l = plan.base;
            let mut set = 0u8;
            for d in rule.decl..rule.decl + rule.ndecl {
                let decl = self.decls[d as usize];
                if !layer_prop(self.bytes(decl.prop))
                    || (rule.ua && self.author_overrides(e, decl.prop))
                {
                    continue;
                }
                if m.cond != Cond::True {
                    plan.cond |= 1 << i.min(63);
                    continue;
                }
                set |= self.layer_decl(e, decl, &mut l);
            }
            if set != 0 {
                plan.base = l;
                for (b, last) in plan.last.iter_mut().enumerate() {
                    if set & (1 << b) != 0 {
                        *last = i as i16;
                    }
                }
            }
        }
        if plan.cond.count_ones() > 1 {
            self.error(
                self.els[e as usize].pos,
                msg!(b"background longhands under more than one condition are not drawn by Prism yet"),
            );
            plan.cond = 0;
        }
        Some(plan)
    }

    /// The layer `plan` draws under match `i`'s condition (it set a
    /// background longhand): the unconditional layer, each longhand a
    /// later unconditional match does not set taken from match `i`.
    pub(super) fn bg_cond(&mut self, e: u16, plan: &Plan, i: usize, m: &Match, row: &mut Row) {
        if plan.cond & (1 << i.min(63)) == 0 {
            return;
        }
        let rule = self.rules[m.rule as usize];
        let mut l = plan.base;
        let mut set = 0u8;
        for d in rule.decl..rule.decl + rule.ndecl {
            let decl = self.decls[d as usize];
            if layer_prop(self.bytes(decl.prop)) {
                set |= self.layer_decl(e, decl, &mut l);
            }
        }
        let mut out = plan.base;
        for b in 0..8 {
            if set & (1 << b) != 0 && plan.last[b] < i as i16 {
                take(&mut out, &l, 1 << b);
            }
        }
        self.layer_row(e, &out, row);
    }

    /// The unconditional layer of `plan` into `row`.
    pub(super) fn bg_base(&mut self, e: u16, plan: &Plan, row: &mut Row) {
        let base = plan.base;
        self.layer_row(e, &base, row);
    }

    /// The `background` shorthand `d`'s colour on element `e` into `row`
    /// (transparent when it names none), as `declaration` takes it; the
    /// layer's longhands are the plan's.
    pub(super) fn bg_colour(&mut self, e: u16, d: Decl, row: &mut Row) {
        if self.bytes(d.prop) != b"background" {
            return;
        }
        let mut w = [&b""[..]; 16];
        let v = self.bytes(d.val);
        let n = tokens(v, &mut w).unwrap_or(0);
        let c = (*fixed::at(&w[..], ..n))
            .iter()
            .filter(|t| url_in(t).is_none())
            .find_map(|t| color(t))
            .unwrap_or([0; 4]);
        if e == self.body && self.ua_el == NO {
            if row.cond.is_none() {
                self.body_bg = Some(c);
            } else {
                self.body_bg_cond = true;
            }
        }
        row.mask |= M_BG;
        row.bg = c;
    }

    /// Declaration `d` of a background longhand on element `e` applied to
    /// `l`; the longhands it set (0 when refused, reported here). The
    /// shorthand's colour is `declaration`'s.
    fn layer_decl(&mut self, e: u16, d: Decl, l: &mut Layer) -> u8 {
        let mut pb = [0u8; 24];
        let pn = (d.prop.n as usize).min(24);
        fixed::put(&mut pb, 0, fixed::at(self.bytes(d.prop), ..pn));
        let p = fixed::at(&pb, ..pn);
        // The value with its `url()`'s bytes left out (a `data:` URL is
        // long): `url()` stands for `url`, the source's.
        let mut vb = [0u8; 256];
        let mut vn = 0;
        let mut url = Span::default();
        let src = self.bytes(d.val);
        let mut i = 0;
        while i < src.len() {
            let mut c = src[i];
            if url.n == 0
                && (*fixed::at(src, i..)).len() > 4
                && (*fixed::at(src, i..i + 4)).eq_ignore_ascii_case(b"url(")
            {
                if let Some(e) = close_paren(fixed::at(src, i + 3..)) {
                    url = Span {
                        s: d.val.s + i as u32,
                        n: (e + 4) as u32,
                    };
                    i += e + 3;
                    if vn + 4 > vb.len() {
                        break;
                    }
                    fixed::put(&mut vb, vn, b"url(");
                    vn += 4;
                    c = b')';
                }
            }
            if vn == vb.len() {
                self.error(d.pos, msg!(b"a value is at most 256 bytes in Prism"));
                return 0;
            }
            (*fixed::at_mut(&mut vb[..], vn)) = c;
            vn += 1;
            i += 1;
        }
        let mut eb = [0u8; 288];
        let v: &[u8] = match self.em_value(e, d, p, fixed::at(&vb, ..vn), &mut eb) {
            Ok(Some(n)) => fixed::at(&eb, ..n),
            Ok(None) => fixed::at(&vb, ..vn),
            Err(()) => return 0,
        };
        // `min()`, `max()` or `clamp()` of percentages in a position
        // compare their offsets, which follow the sign of the area less
        // the image (the reference browser), not the percentages.
        #[allow(
            clippy::manual_contains,
            reason = "slice::contains links memchr; a percentage in a background position"
        )]
        let pct = v.iter().any(|&c| c == b'%');
        if matches!(
            as_word(p),
            "background"
                | "background-position"
                | "background-position-x"
                | "background-position-y"
        ) && pct
            && v.windows(4).any(|w| {
                matches!(as_word(fixed::at(w, ..3)), "min" | "max" | "amp") && w[3] == b'('
            })
        {
            self.error(
                d.pos,
                msg!(b"`min()`, `max()` or `clamp()` of percentages in a background position: Prism compares the percentages, the browser the offsets they give"),
            );
            return 0;
        }
        let mut mb = [0u8; 288];
        let v: &[u8] = match math_values(v, &mut mb, f64::NAN) {
            Some(Some(n)) => fixed::at(&mb, ..n),
            Some(None) => v,
            None => {
                self.error(
                    d.pos,
                    msg!(b"`calc()` in a background is px alone or percentages alone"),
                );
                return 0;
            }
        };
        if layers(v) > 1 {
            self.error(
                d.pos,
                msg!(b"more than one background layer is not drawn by Prism yet"),
            );
            return 0;
        }
        let mut w = [&b""[..]; 16];
        let Some(n) = tokens(v, &mut w) else {
            self.error(
                d.pos,
                msg!(b"a background value of more than sixteen words"),
            );
            return 0;
        };
        let w = fixed::at(&w, ..n);
        let ok = match as_word(p) {
            "background-image" => self.bg_image(d, v, url, l),
            "background-repeat" => match *w {
                [a] => repeat_word(a).map(|(x, y)| {
                    l.rx = x;
                    l.ry = y;
                }),
                [a, b] => match (repeat_word(a), repeat_word(b)) {
                    (Some((x, x2)), Some((y, y2))) if x == x2 && y == y2 => {
                        l.rx = x;
                        l.ry = y;
                        Some(())
                    }
                    _ => None,
                },
                _ => None,
            },
            "background-position" => bg_position(w).map(|z| l.pos = z),
            "background-position-x" | "background-position-y" => {
                let y = p.ends_with(b"-y") as usize;
                let z = match *w {
                    [a] => match pos_keyword(a) {
                        Some((v, ax)) if ax == 3 || ax == 1 + y as u8 => {
                            Some(Sz { kind: SZ_PCT, v })
                        }
                        Some(_) => None,
                        None => stop_at(a),
                    },
                    _ => None,
                };
                z.map(|z| l.pos[y] = z)
            }
            "background-size" => bg_size(w, l),
            "background-origin" => match *w {
                [a] => box_word(a).filter(|&b| b < 3).map(|b| l.origin = b),
                _ => None,
            },
            "background-clip" => match *w {
                [a] => box_word(a).map(|b| l.clip = b),
                _ => None,
            },
            "background-attachment" => match *w {
                [a] if a.eq_ignore_ascii_case(b"scroll") => {
                    l.fixed = false;
                    Some(())
                }
                [a] if a.eq_ignore_ascii_case(b"fixed") => {
                    l.fixed = true;
                    Some(())
                }
                [a] if a.eq_ignore_ascii_case(b"local") => {
                    self.error(
                        d.pos,
                        msg!(b"`background-attachment: local` is not drawn by Prism yet"),
                    );
                    return 0;
                }
                _ => None,
            },
            _ => self.bg_shorthand(d, w, url, l),
        };
        if ok.is_none() {
            self.error_span(
                d.pos,
                msg!(b"a background value Prism does not read: "),
                d.prop,
                b"",
            );
            return 0;
        }
        if l.rx < 0 || l.ry < 0 {
            self.error(
                d.pos,
                msg!(b"`background-repeat: space` is not drawn by Prism yet"),
            );
            l.rx = BR_REPEAT;
            l.ry = BR_REPEAT;
            return 0;
        }
        if l.clip == 3 {
            self.error(
                d.pos,
                msg!(b"`background-clip: text` is not drawn by Prism yet"),
            );
            l.clip = 0;
            return 0;
        }
        match as_word(p) {
            "background" => L_ALL,
            "background-image" => L_IMAGE,
            "background-repeat" => L_REPEAT,
            "background-position" => L_POS_X | L_POS_Y,
            "background-position-x" => L_POS_X,
            "background-position-y" => L_POS_Y,
            "background-size" => L_SIZE,
            "background-origin" => L_ORIGIN,
            "background-clip" => L_CLIP,
            _ => L_ATTACH,
        }
    }

    /// `background-image` `v` (one image: `none`, a `url()`, a gradient)
    /// into `l`, where it was declared kept for refusals.
    fn bg_image(&mut self, d: Decl, v: &[u8], url: Span, l: &mut Layer) -> Option<()> {
        let v = trim(v);
        l.at = d.pos;
        if v.eq_ignore_ascii_case(b"none") {
            l.img = Span::default();
            return Some(());
        }
        if v.eq_ignore_ascii_case(b"url()") && url.n != 0 {
            l.img = url;
            return Some(());
        }
        // The value's bytes in the declaration (the source span); a
        // gradient rewritten (`em`) is read again from the source.
        let src = self.bytes(d.val);
        l.img = match find(src, v) {
            Some(at) => Span {
                s: d.val.s + at as u32,
                n: v.len() as u32,
            },
            None if !has_url(v) => d.val,
            None => return None,
        };
        Some(())
    }

    /// The `background` shorthand's words `w` (one layer) into `l`: every
    /// longhand reset, then what it names.
    fn bg_shorthand(&mut self, d: Decl, w: &[&[u8]], url: Span, l: &mut Layer) -> Option<()> {
        *l = LAYER0;
        l.at = d.pos;
        let mut boxes = 0;
        let mut i = 0;
        while i < w.len() {
            let t = w[i];
            #[allow(
                clippy::manual_contains,
                reason = "slice::contains links memchr; a background layer word's parenthesis"
            )]
            let call = t.iter().any(|&c| c == b'(');
            if url_in(t).is_some() || call && color(t).is_none() {
                self.bg_image(d, t, url, l)?;
                i += 1;
            } else if t.eq_ignore_ascii_case(b"none") {
                i += 1;
            } else if let Some((x, y)) = repeat_word(t) {
                l.rx = x;
                l.ry = y;
                if let Some((x2, y2)) = w.get(i + 1).copied().and_then(repeat_word) {
                    if x != y || x2 != y2 {
                        return None;
                    }
                    l.ry = x2;
                    i += 1;
                }
                i += 1;
            } else if t.eq_ignore_ascii_case(b"fixed") {
                l.fixed = true;
                i += 1;
            } else if t.eq_ignore_ascii_case(b"scroll") {
                i += 1;
            } else if t.eq_ignore_ascii_case(b"local") {
                self.error(
                    d.pos,
                    msg!(b"`background-attachment: local` is not drawn by Prism yet"),
                );
                return Some(());
            } else if let Some(b) = box_word(t) {
                if boxes == 0 {
                    l.origin = b;
                }
                l.clip = b;
                boxes += 1;
                i += 1;
            } else if pos_keyword(t).is_some() || stop_at(t).is_some() {
                // The position, then perhaps `/` and the size.
                let s = i;
                while i < w.len() && (pos_keyword(w[i]).is_some() || stop_at(w[i]).is_some()) {
                    i += 1;
                }
                l.pos = bg_position(fixed::at(w, s..i))?;
                if w.get(i).is_some_and(|t| *t == b"/") {
                    i += 1;
                    let s = i;
                    while i < w.len()
                        && i < s + 2
                        && (stop_at(w[i]).is_some()
                            || w[i].eq_ignore_ascii_case(b"auto")
                            || w[i].eq_ignore_ascii_case(b"contain")
                            || w[i].eq_ignore_ascii_case(b"cover"))
                    {
                        i += 1;
                    }
                    bg_size(fixed::at(w, s..i), l)?;
                }
            } else if color(t).is_some() {
                i += 1;
            } else {
                return None;
            }
        }
        if l.origin == 3 {
            return None;
        }
        Some(())
    }

    /// Layer `l` of element `e` into `row`: `none`, a gradient (its
    /// longhands initial), or a raster image (`GK_IMAGE`).
    fn layer_row(&mut self, e: u16, l: &Layer, row: &mut Row) {
        row.mask |= M_GRADIENT;
        row.grad_n = 0;
        let v = self.bytes(l.img);
        let el = self.els[e as usize];
        let initial = l.rx == BR_REPEAT
            && l.ry == BR_REPEAT
            && l.pos == LAYER0.pos
            && l.size == LAYER0.size
            && l.fit == 0
            && l.origin == 1
            && !l.fixed;
        if v.is_empty() || !has_url(v) {
            if !v.is_empty() && !initial {
                self.error(
                    l.at,
                    msg!(b"a gradient with `background-repeat`, `-position`, `-size`, `-origin` or `-attachment` is not drawn by Prism yet"),
                );
                return;
            }
            if l.clip != 0 {
                if v.is_empty() {
                    // No image: the clip cuts the colour (a layer with no
                    // resource), which a panel's session does not draw.
                    if !self.profile.rasterises {
                        // Where no image was set, the element.
                        self.error(
                            if l.at != 0 { l.at } else { el.pos },
                            msg!(b"`background-clip` other than `border-box` is not drawn on a profile whose session does not rasterise (a panel)"),
                        );
                        return;
                    }
                    self.els[e as usize].any_bg_image = true;
                    self.layer_geo(l, 0xFF, (0, 0), row);
                } else {
                    self.error(
                        l.at,
                        msg!(b"a gradient with `background-clip` is not drawn by Prism yet"),
                    );
                }
                return;
            }
            if !v.is_empty() {
                let mut vb = [0u8; 256];
                let n = v.len().min(256);
                fixed::put(&mut vb, 0, fixed::at(v, ..n));
                let d = Decl {
                    prop: Span::default(),
                    val: l.img,
                    pos: l.at,
                    flip: false,
                };
                self.background_image(e, e == self.body, fixed::at(&vb, ..n), row, d);
            }
            return;
        }
        if e == self.body {
            self.error(
                l.at,
                msg!(b"a background image on `body` paints the canvas, which Prism does not draw yet"),
            );
            return;
        }
        if el.kind == K_RUN {
            self.error(
                l.at,
                msg!(b"a background image on an inline box is not drawn by Prism yet"),
            );
            return;
        }
        if !self.profile.rasterises {
            self.error(
                l.at,
                msg!(b"a raster background image is not drawn on a profile whose session does not rasterise (a panel)"),
            );
            return;
        }
        let Some((a, b)) = url_in(v) else {
            return;
        };
        let url = Span {
            s: l.img.s + a as u32,
            n: (b - a) as u32,
        };
        if !self.bg_beside(l.at, url) {
            return;
        }
        if svg_url(self.bytes(url)) {
            self.bg_svg(e, l, url, row);
            return;
        }
        if !self.draws(vd::OP_PATTERN) {
            self.consumer_lacks(
                l.at,
                vd::OP_PATTERN,
                msg!(b"a background image is drawn as a pattern paint"),
            );
            return;
        }
        let g = self.bgs[..self.nbgs]
            .iter()
            .copied()
            .find(|g| g.hash == fnv(self.bytes(url)));
        let Some(g) = g.filter(|g| g.state == BG_OK) else {
            // Nothing to draw (warned when it was read).
            if l.clip != 0 {
                self.els[e as usize].any_bg_image = true;
                self.layer_geo(l, 0xFF, (0, 0), row);
            }
            return;
        };
        self.els[e as usize].any_bg_image = true;
        let k = (0..self.nres)
            .find(|&k| {
                self.res[k].dest == resource::dest::IMAGE
                    && self.bytes(self.res[k].url) == self.bytes(url)
            })
            .unwrap_or(self.nres);
        if k >= MAX_RESOURCES {
            self.error(
                l.at,
                msg!(
                    b"more images and media sources than an image names: sixteen resources at most"
                ),
            );
            return;
        }
        if k == self.nres {
            self.res[k] = Res {
                dest: resource::dest::IMAGE,
                url,
            };
            self.nres += 1;
        }
        self.eager |= 1 << k;
        self.layer_geo(l, k as i32, (g.w as i32, g.h as i32), row);
    }

    /// Whether a relative `url()` at `pos` resolves against the document
    /// as Prism resolves it: refused in a stylesheet of another directory
    /// (CSS resolves it against the sheet).
    pub(super) fn bg_beside(&mut self, pos: u32, url: Span) -> bool {
        let u = self.bytes(url);
        let relative = u.first().is_none_or(|&c| c != b'/') && resource::split(u).scheme.is_none();
        // In a file fetched over http(s), against its URL (`driver.rs`).
        if !relative || self.nfiles == 0 || !self.url_base(pos).is_empty() {
            return true;
        }
        let dir = |n: &[u8]| n.iter().rposition(|&c| c == b'/').map_or(0, |p| p + 1);
        let doc = self.files[0].name;
        let Some(f) = self.files[..self.nfiles]
            .iter()
            .find(|f| pos >= f.start && pos <= f.end)
            .map(|f| f.name)
        else {
            return true;
        };
        let (a, b) = (self.bytes(doc), self.bytes(f));
        if (*fixed::at(a, ..dir(a))) == (*fixed::at(b, ..dir(b))) {
            return true;
        }
        self.error(
            pos,
            msg!(b"a relative `url()` in a stylesheet of another directory than the document is not resolved by Prism yet"),
        );
        false
    }

    /// The `GK_IMAGE` layer `l` with resource `k` (0xFF none) of natural
    /// size `nat` into `row`.
    pub(super) fn layer_geo(&mut self, l: &Layer, k: i32, nat: (i32, i32), row: &mut Row) {
        let mut a = k & 0xFF | l.rx << BG_RX | l.ry << BG_RY;
        a |= l.origin << BG_ORIGIN | l.clip << BG_CLIP | l.fit;
        if l.fixed {
            a |= BG_FIXED;
        }
        row.grad_geo = Grad {
            kind: GK_IMAGE,
            a,
            b: nat.0 | nat.1 << 16,
            size: l.size,
            at: l.pos,
        };
        row.grad_n = 1;
        row.grad[0] = STOP0;
    }
}

/// Whether `url()` text `u` names an SVG file (`file.svg`, perhaps with
/// a fragment).
fn svg_url(u: &[u8]) -> bool {
    let f = u.iter().position(|&c| c == b'#').unwrap_or(u.len());
    f >= 4 && u[f - 4..f].eq_ignore_ascii_case(b".svg")
}

/// Longhands `set` of `from` into `to`.
fn take(to: &mut Layer, from: &Layer, set: u8) {
    if set & L_IMAGE != 0 {
        to.img = from.img;
        to.at = from.at;
    }
    if set & L_REPEAT != 0 {
        to.rx = from.rx;
        to.ry = from.ry;
    }
    if set & L_POS_X != 0 {
        to.pos[0] = from.pos[0];
    }
    if set & L_POS_Y != 0 {
        to.pos[1] = from.pos[1];
    }
    if set & L_SIZE != 0 {
        to.size = from.size;
        to.fit = from.fit;
    }
    if set & L_ORIGIN != 0 {
        to.origin = from.origin;
    }
    if set & L_CLIP != 0 {
        to.clip = from.clip;
    }
    if set & L_ATTACH != 0 {
        to.fixed = from.fixed;
    }
}

/// How many layers a background value has: its commas outside
/// parentheses, plus one.
fn layers(v: &[u8]) -> usize {
    let mut depth = 0u32;
    let mut n = 1;
    for &c in v {
        match c {
            b'(' => depth += 1,
            b')' => depth = depth.saturating_sub(1),
            b',' if depth == 0 => n += 1,
            _ => {}
        }
    }
    n
}
