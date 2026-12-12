//! `foreignObject` in an SVG : the picture's side.
//!
//! HTML builds a `foreignObject`'s content as HTML elements (`foreign.rs`
//! finds where it ends, `compile.rs` builds it), so no walk of the SVG's
//! source reads it: [`fo_close`] is where [`next_tag`] goes on from a
//! `foreignObject`'s start tag. The compiler lays the content out as a
//! block (an absolutely positioned box at the object's `x`, `y`, `width`
//! and `height`, a stacking context that clips to its box, as the reference browser's
//! UA sheet has it), and splits the picture at each `foreignObject`: the
//! shapes before it in one picture, those after it in the next, drawn
//! over the block (`Canvas::win`, the walk's window of source offsets).
//!
//! The block is placed in CSS px where the SVG's walk would put the
//! object, which the compiler takes from the source ([`fo_place`], before
//! anything is laid out) and the walk checks against the transform it
//! draws with ([`Canvas::fo_at`]): admitted only where the object's
//! transform to the `<svg>` box is a translation by whole pixels (a
//! `viewBox` drawn 1:1, `translate` on its `g` ancestors), inside the box,
//! with no group around it (opacity, a clip, a mask), in nothing a
//! stylesheet or a presentation attribute styles that its HTML would
//! inherit (the `g`s around it hold only `transform`, `id` and `class`;
//! no rule reaches them or the object); else refused, located.

use super::*;

/// The `foreignObject`s an image holds.
pub const MAX_FO: usize = 16;

/// Where the `foreignObject` whose start tag ends at `i` ends: the `<` of
/// its end tag (the first `</foreignObject` closing no `foreignObject`
/// opened inside it), or the end of `s`.
pub fn fo_close(s: &[u8], mut i: usize) -> usize {
    let mut depth = 1usize;
    while i < s.len() {
        if s[i] != b'<' {
            i += 1;
            continue;
        }
        let close = s.get(i + 1).copied() == Some(b'/');
        let n = i + 1 + close as usize;
        let ne = n + 13;
        let named = ne <= s.len()
            && eq_ci(crate::document::fixed::at(s, n..ne), b"foreignObject")
            && s.get(ne)
                .is_none_or(|&c| is_ws(c) || c == b'>' || c == b'/');
        if named && close {
            depth -= 1;
            if depth == 0 {
                return i;
            }
        } else if named {
            let mut j = ne;
            while j < s.len() && s[j] != b'>' {
                j += 1;
            }
            if (*crate::document::fixed::at(s, j - 1)) != b'/' {
                depth += 1;
            }
        }
        i += 1;
    }
    s.len()
}

/// Where a `foreignObject`'s block is drawn: `m` (a, b, c, d, e, f) from
/// its user space to CSS px of the `<svg>` box, and its `x`, `y`, `width`
/// and `height` in that space.
#[derive(Clone, Copy, Default)]
pub struct FoPlace {
    pub m: [f64; 6],
    pub b: [f64; 4],
    /// Placed (else refused where it is: `C::fo_walk`).
    pub ok: bool,
}

/// A declaration the HTML in a `foreignObject` inherits from the SVG
/// around it: its property and value (offsets and lengths in
/// the document), where it is written, how deep (0 the `<svg>`, a
/// presentational hint of it; then each `g`, the object last) and whether
/// it is a bare number a presentation attribute reads as px.
#[derive(Clone, Copy, Default)]
pub struct Inh {
    pub name: (u32, u32),
    pub val: (u32, u32),
    pub pos: u32,
    pub level: u8,
    pub px: bool,
}

/// Declarations one object's HTML inherits from its SVG, at most.
pub const MAX_INH: usize = 12;

/// What an object's HTML inherits from its SVG (`fo_place`), and where
/// the SVG sets a property only its shapes read (`paint`, `u32::MAX`
/// none), which an `<svg>` in the HTML would inherit.
#[derive(Clone, Copy)]
pub struct Inherit {
    pub l: crate::document::fixed::Arr<Inh, MAX_INH>,
    pub n: usize,
    pub paint: u32,
}

pub const INHERIT0: Inherit = Inherit {
    l: crate::document::fixed::Arr(
        [Inh {
            name: (0, 0),
            val: (0, 0),
            pos: 0,
            level: 0,
            px: false,
        }; MAX_INH],
    ),
    n: 0,
    paint: u32::MAX,
};

/// What a property set on the `<svg>`, a `g` around a `foreignObject` or
/// the object does to its HTML, as the reference browser passes it: inherited by it
/// (`K_PASS`: presentation attributes; a `style` attribute's text and
/// list properties too), read by the shapes alone (`K_SHAPES`), an
/// effect of the group the walk draws (`K_GROUP`), or else unknown.
const K_PASS: u8 = 1;
const K_SHAPES: u8 = 2;
const K_GROUP: u8 = 3;
fn fo_kind(n: &[u8], style: bool) -> u8 {
    // One string, not a table of them (a module holds no pointers).
    let list = |names: &[u8]| names.split(|&c| c == b',').any(|m| eq_ci(m, n));
    if list(
        b"color,cursor,direction,font-family,font-size,font-size-adjust,font-stretch,\
          font-style,font-variant,font-weight,letter-spacing,pointer-events,text-rendering,\
          visibility,word-spacing,writing-mode,image-rendering",
    ) || style
        && (n.len() >= 4 && eq_ci(&n[..4], b"font")
            || list(
                b"line-height,text-align,text-align-last,text-indent,text-transform,\
                    white-space,word-break,overflow-wrap,word-wrap,line-break,hyphens,tab-size,\
                    quotes,list-style,list-style-type,list-style-position,list-style-image,\
                    text-shadow,caret-color,border-collapse,border-spacing,empty-cells,\
                    caption-side",
            ))
    {
        K_PASS
    } else if list(
        b"fill,fill-opacity,fill-rule,stroke,stroke-width,stroke-opacity,stroke-linecap,\
          stroke-linejoin,stroke-miterlimit,stroke-dasharray,stroke-dashoffset,marker,\
          marker-start,marker-mid,marker-end,paint-order,text-anchor,clip-rule,\
          dominant-baseline,alignment-baseline,baseline-shift,color-interpolation,\
          color-interpolation-filters,color-rendering,shape-rendering,vector-effect,\
          stop-color,stop-opacity,flood-color,flood-opacity,lighting-color",
    ) {
        K_SHAPES
    } else if list(b"opacity,clip-path,mask,filter,display") {
        K_GROUP
    } else {
        0
    }
}

/// Whether value `v` is relative to the parent's value of its property or
/// to the font size: a percentage, a function, a font-relative unit, or a
/// keyword taking from the parent.
fn fo_relative(v: &[u8]) -> bool {
    let mut i = 0;
    while i < v.len() {
        let c = v[i];
        if c == b'%' || c == b'(' {
            return true;
        }
        if !c.is_ascii_alphabetic() {
            i += 1;
            continue;
        }
        let s = i;
        while i < v.len() && (v[i].is_ascii_alphabetic() || v[i] == b'-') {
            i += 1;
        }
        let w = crate::document::fixed::at(v, s..i);
        let unit = s > 0 && (v[s - 1].is_ascii_digit() || v[s - 1] == b'.');
        let list = |names: &[u8]| names.split(|&c| c == b',').any(|m| eq_ci(m, w));
        if unit && list(b"em,ex,ch,cap,ic,lh")
            || !unit
                && list(
                    b"larger,smaller,bolder,lighter,currentcolor,inherit,unset,revert,revert-layer",
                )
        {
            return true;
        }
    }
    false
}

/// The transform an `<svg>` (its tag `t`) draws its user space with, in
/// CSS px of its box, as its `width` and `height` attributes size it (the
/// walk checks the box it is drawn at: `Canvas::fo_at`).
fn fo_view(t: &Tag) -> Result<Tf, Fail> {
    let (vb, align, slice) = viewport(t.attrs, t.at)?;
    let Some(vb) = vb else {
        return Ok(ID);
    };
    let dim = |n: &[u8]| {
        attr(t.attrs, n)
            .and_then(|v| length(v, f64::NAN))
            .filter(|v| v.is_finite() && *v > 0.0)
    };
    let (w, h) = match (dim(b"width"), dim(b"height")) {
        (Some(w), Some(h)) => (w, h),
        (Some(w), None) if vb[2] > 0.0 => (w, w * vb[3] / vb[2]),
        (None, Some(h)) if vb[3] > 0.0 => (h * vb[2] / vb[3], h),
        _ => (vb[2], vb[3]),
    };
    Ok(fit(vb, align, slice, w, h).unwrap_or(Tf {
        e: -vb[0],
        f: -vb[1],
        ..ID
    }))
}

/// The block of the `foreignObject` whose tag is at `fo` in the `<svg>`
/// starting at `at` (`s` ends where the SVG does), and what its HTML
/// inherits from the SVG (`inh`): the `<svg>`'s presentation attributes
/// HTML inherits, and the `g`s' and the object's, and their `style`
/// attributes' inherited properties, in order. Refused, located, where it
/// is inside an element other than a `g`, or the SVG sets what Prism does
/// not pass to its HTML as the reference browser does.
pub fn fo_place(s: &[u8], at: usize, fo: usize, inh: &mut Inherit) -> Result<FoPlace, Fail> {
    // The open elements' tags, the `<svg>`'s first and the object's last.
    let mut open = [0usize; 32];
    let mut depth = 0usize;
    let mut i = at;
    loop {
        let Some(t) = next_tag(s, &mut i)? else {
            return fail(
                fo,
                msg!(b"a `foreignObject` Prism does not find in its SVG"),
            );
        };
        if t.closing {
            depth = depth.saturating_sub(1);
            continue;
        }
        if depth == open.len() {
            return fail(t.at, msg!(b"an SVG nests too deeply"));
        }
        (*crate::document::fixed::at_mut(&mut open[..], depth)) = t.at;
        if t.at == fo {
            depth += 1;
            break;
        }
        depth += !t.empty as usize;
    }
    *inh = INHERIT0;
    let mut m = ID;
    let mut b = [0.0f64; 4];
    for (level, &o) in (*crate::document::fixed::at(&open[..], ..depth))
        .iter()
        .enumerate()
    {
        let mut k = o;
        let Some(t) = next_tag(s, &mut k)? else {
            break;
        };
        let last = level + 1 == depth;
        if level == 0 {
            m = fo_view(&t)?;
        } else if !last && !eq_ci(t.name, b"g") {
            return fail(
                t.at,
                msg!(b"a `foreignObject` inside an SVG element other than a `g` or the `<svg>` is not laid out by Prism yet"),
            );
        }
        let lv = level as u8;
        each_attr(t.attrs, t.attrs_at, |n, v, a| {
            let is = |w: &[u8]| eq_ci(n, w);
            let vat = a + (v.as_ptr() as usize - n.as_ptr() as usize);
            let kind = fo_kind(n, false);
            if level == 0 {
                if is(b"text-decoration") || is(b"unicode-bidi") {
                    return fail(a, msg!(b"an SVG's `text-decoration` or `unicode-bidi` around a `foreignObject` is not passed to its HTML by Prism yet"));
                }
                if kind == K_SHAPES {
                    inh.paint = inh.paint.min(a as u32);
                } else if kind == K_PASS && !is(b"visibility") {
                    // `visibility` is the `<svg>` box's already.
                    fo_inh(inh, (n, a), (v, vat), a, 0, true)?;
                }
                return Ok(());
            }
            let xywh = [&b"x"[..], b"y", b"width", b"height"]
                .iter()
                .position(|w| is(w))
                .filter(|_| last);
            if let Some(j) = xywh {
                match length(v, f64::NAN) {
                    Some(l) if l == floor(l) && (j < 2 || l >= 0.0) => b[j] = l,
                    _ => {
                        return fail(a, msg!(b"a `foreignObject`'s `x`, `y`, `width` and `height` are whole CSS pixels in Prism (no percentage)"));
                    }
                }
            } else if is(b"transform") {
                m = m.then(transform(v, a)?);
            } else if is(b"style") {
                fo_style(inh, v, vat, lv, last)?;
            } else if kind == K_PASS {
                fo_inh(inh, (n, a), (v, vat), a, lv, true)?;
            } else if kind == K_SHAPES {
                inh.paint = inh.paint.min(a as u32);
            } else if !(is(b"id") || is(b"class") || kind == K_GROUP && !last) {
                return fail(a, msg!(b"this attribute on a `foreignObject` or a `g` around it is not applied to its HTML by Prism yet"));
            }
            Ok(())
        })?;
    }
    // Every declaration is the object's (`fo_inherit`), the deeper later:
    // what reads its parent's value, or the font size, then reads the
    // object's, which is right unless an element between sets it.
    let l = &inh.l[..inh.n];
    let font = |n: (u32, u32)| {
        let w = crate::document::fixed::at(s, n.0 as usize..(n.0 + n.1) as usize);
        eq_ci(w, b"font") || eq_ci(w, b"font-size")
    };
    for (j, d) in l.iter().enumerate().filter(|(_, d)| d.level > 0) {
        let name = crate::document::fixed::at(s, d.name.0 as usize..(d.name.0 + d.name.1) as usize);
        if !fo_relative(crate::document::fixed::at(
            s,
            d.val.0 as usize..(d.val.0 + d.val.1) as usize,
        )) {
            continue;
        }
        let same = |e: &Inh| {
            let w =
                crate::document::fixed::at(s, e.name.0 as usize..(e.name.0 + e.name.1) as usize);
            eq_ci(w, name)
                || (eq_ci(w, b"font") || eq_ci(name, b"font"))
                    && w.len() >= 4
                    && eq_ci(&w[..4], b"font")
                    && name.len() >= 4
                    && eq_ci(&name[..4], b"font")
        };
        let before = (*crate::document::fixed::at(l, ..j))
            .iter()
            .any(|e| e.level > 0 && e.level < d.level && same(e));
        let after = !font(d.name) && l[j..].iter().any(|e| e.level > d.level && font(e.name));
        if before || after {
            return fail(
                d.pos as usize,
                msg!(b"a relative value (a percentage, `em`, `bolder`, `inherit`, ...) on a `g` around a `foreignObject`, or on it, where an element between sets its property or the font size, is not passed to its HTML by Prism yet"),
            );
        }
    }
    // The reference browser snaps the edges of what an axis-aligned transform draws to
    // device pixels, which Prism's renderer does not: such a transform is
    // admitted where whole pixels stay whole (a whole scale, a translation
    // to a whole pixel).
    let (tx, ty) = m.apply(b[0], b[1]);
    let whole = |v: f64| v == floor(v);
    if m.b == 0.0 && m.c == 0.0 && !(whole(m.a) && whole(m.d) && whole(tx) && whole(ty)) {
        return fail(
            fo,
            msg!(b"a `foreignObject` under a scale that is not a whole number, or moved by part of a pixel, is not laid out by Prism yet (the browser snaps its edges to pixels)"),
        );
    }
    Ok(FoPlace {
        m: [m.a, m.b, m.c, m.d, m.e, m.f],
        b,
        ok: true,
    })
}

/// Note declaration `name: val` (each with its offset), written at `pos`
/// on the element `level` deep, for the object's HTML; from a
/// presentation attribute (`attr`), where a bare number is px.
fn fo_inh(
    inh: &mut Inherit,
    name: (&[u8], usize),
    val: (&[u8], usize),
    pos: usize,
    level: u8,
    attr: bool,
) -> Result<(), Fail> {
    let v = trim(val.0);
    let comment = v.windows(2).any(|w| w == b"/*");
    if inh.n == MAX_INH || v.is_empty() || comment || v.iter().any(|&c| c == b'&' || c == b'!') {
        return fail(pos, msg!(b"a value on an SVG element around a `foreignObject` that Prism does not pass to its HTML (a character reference, `!important`, a comment, or more than 12 of them)"));
    }
    let at = val.1 + (v.as_ptr() as usize - val.0.as_ptr() as usize);
    let n = name.0;
    let length = eq_ci(n, b"font-size") || eq_ci(n, b"letter-spacing") || eq_ci(n, b"word-spacing");
    let bare = v
        .iter()
        .all(|&c| c.is_ascii_digit() || c == b'.' || c == b'-' || c == b'+');
    inh.l[inh.n] = Inh {
        name: (name.1 as u32, n.len() as u32),
        val: (at as u32, v.len() as u32),
        pos: pos as u32,
        level,
        px: attr && length && bare,
    };
    inh.n += 1;
    Ok(())
}

/// The declarations of a `style` attribute `v` (at `at`) on a `g` around
/// a `foreignObject` (`level` deep), or on the object (`last`).
fn fo_style(inh: &mut Inherit, v: &[u8], at: usize, level: u8, last: bool) -> Result<(), Fail> {
    let mut i = 0;
    while i < v.len() {
        // To the next `;` outside quotes and brackets.
        let st = i;
        let (mut q, mut depth) = (0u8, 0u32);
        while i < v.len() {
            let c = v[i];
            if q != 0 {
                q = if c == q { 0 } else { q };
            } else if c == b'"' || c == b'\'' {
                q = c;
            } else if c == b'(' {
                depth += 1;
            } else if c == b')' {
                depth = depth.saturating_sub(1);
            } else if c == b';' && depth == 0 {
                break;
            }
            i += 1;
        }
        let d = crate::document::fixed::at(v, st..i);
        i += 1;
        let Some(colon) = d.iter().position(|&c| c == b':') else {
            if trim(d).is_empty() {
                continue;
            }
            return fail(at + st, msg!(b"declaration without a value"));
        };
        let name = trim(&d[..colon]);
        let nat = at + (name.as_ptr() as usize - v.as_ptr() as usize);
        let vat = at + st + colon + 1;
        match fo_kind(name, true) {
            K_PASS => fo_inh(
                inh,
                (name, nat),
                (crate::document::fixed::at(d, colon + 1..), vat),
                nat,
                level,
                false,
            )?,
            K_SHAPES => inh.paint = inh.paint.min(nat as u32),
            K_GROUP if !last => {}
            _ => {
                return fail(nat, msg!(b"this property on a `foreignObject` or a `g` around it is not applied to its HTML by Prism yet"));
            }
        }
    }
    Ok(())
}

impl Canvas {
    /// Whether the element at `at` is outside the walk's window (what
    /// this picture of a split SVG draws: `win`, offsets of the source;
    /// `win.1 == 0` is all of it). An element a `use` draws is where the
    /// outermost `use` is.
    pub(super) fn out_of_win(&self, up: &[Frame], at: usize) -> bool {
        if self.win.1 == 0 {
            return false;
        }
        let pos = up
            .iter()
            .find_map(|f| f.using)
            .map_or(at, |u| u.resume.saturating_sub(1));
        pos < self.win.0 || pos >= self.win.1
    }

    /// The `foreignObject` whose tag is `t` (its parent `parent`, the open
    /// elements `up`), met by the walk (of the picture itself: `root`): in
    /// the window that starts at it, checked against where the compiler
    /// placed its block (`fo_want`) and noted as drawn (`fo_seen`).
    pub(super) fn fo_at(
        &mut self,
        s: &Src,
        up: &[Frame],
        t: &Tag,
        parent: &Frame,
        root: bool,
    ) -> Result<(), Fail> {
        if parent.hidden || parent.inert || t.empty {
            return Ok(());
        }
        let k = self.fo_want[..self.nfo_want]
            .iter()
            .position(|w| w.0 == t.at);
        let drawn_here = root
            && self.mode == M_DRAW
            && self.in_pattern == 0
            && self.in_marker == 0
            && up.iter().all(|f| f.using.is_none());
        let Some(k) = k.filter(|_| drawn_here) else {
            return fail(
                t.at,
                msg!(b"a `foreignObject` drawn by a `use`, a pattern, a marker, a clip path or a mask, or in an SVG file, is not laid out by Prism yet"),
            );
        };
        if self.out_of_win(up, t.at) {
            return Ok(());
        }
        if up
            .iter()
            .any(|f| f.layer.is_some() || f.ends != 0 || f.alpha || f.clips || f.switch != SW_NONE)
        {
            return fail(
                t.at,
                msg!(b"a `foreignObject` inside a group with an opacity, a clip, a mask or an animation is not laid out by Prism yet"),
            );
        }
        // No stylesheet reaches it or a `g` around it.
        let hits = &self.hits[..self.nhits];
        let mut i = s.at;
        let mut open = [0usize; 32];
        let mut depth = 0usize;
        while let Some(u) = next_tag(crate::document::fixed::at(s.mem, ..s.end), &mut i)? {
            if u.at == t.at {
                break;
            }
            if u.closing {
                depth = depth.saturating_sub(1);
            } else if !u.empty && depth < open.len() {
                open[depth] = u.at;
                depth += 1;
            }
        }
        if (*crate::document::fixed::at(&open[..], 1..depth.max(1)))
            .iter()
            .chain([&t.at])
            .any(|&a| !hits_of(hits, a).is_empty())
        {
            return fail(
                t.at,
                msg!(b"a stylesheet rule on a `foreignObject` or a `g` around it is not applied by Prism yet"),
            );
        }
        // Where the walk draws it, in CSS px of the `<svg>` box: its own
        // `transform` after its parent's.
        let own = match attr(t.attrs, b"transform") {
            Some(v) => transform(v, t.at)?,
            None => ID,
        };
        let ctm = parent.ctm.then(own);
        let (kx, ky) = (self.fo_css.0 / self.view.0, self.fo_css.1 / self.view.1);
        let m = [
            ctm.a * kx,
            ctm.b * ky,
            ctm.c * kx,
            ctm.d * ky,
            ctm.e * kx,
            ctm.f * ky,
        ];
        let want = self.fo_want[k].1;
        if !want.ok {
            self.fo_seen |= 1 << k;
            return Ok(());
        }
        let near = |a: f64, b: f64| abs(a - b) < 1e-6;
        if !m.iter().zip(want.m).all(|(&a, b)| near(a, b)) {
            return fail(
                t.at,
                msg!(b"a `foreignObject` in an `<svg>` drawn at a size other than its `width` and `height` attributes give it (with a `viewBox`) is not laid out by Prism yet"),
            );
        }
        let [x, y, w, h] = want.b;
        let m = Tf {
            a: m[0],
            b: m[1],
            c: m[2],
            d: m[3],
            e: m[4],
            f: m[5],
        };
        let out = [(x, y), (x + w, y), (x, y + h), (x + w, y + h)]
            .iter()
            .any(|&(u, v)| {
                let (px, py) = m.apply(u, v);
                px < -1e-6 || py < -1e-6 || px > self.fo_css.0 + 1e-6 || py > self.fo_css.1 + 1e-6
            });
        if out {
            return fail(
                t.at,
                msg!(b"a `foreignObject` passing its `<svg>`'s box (which clips it) is not laid out by Prism yet"),
            );
        }
        self.fo_seen |= 1 << k;
        Ok(())
    }
}
