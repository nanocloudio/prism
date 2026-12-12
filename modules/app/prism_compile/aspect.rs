//! `aspect-ratio` (CSS Sizing 4 §5) on a non-replaced block container:
//! a block-level box, a float or an atomic inline (`inline-block`) in a
//! block's flow, a flex item, or an absolutely positioned box.
//!
//! The reference browser sizes such a box
//! so: with a width and a height of its own the ratio does nothing; with
//! a height (definite) and no width, the width is the ratio's of the
//! height, within the limits the height's transfer and its own, and no
//! narrower than its content's least width (the automatic minimum,
//! §5.2) unless it scrolls or has a `min-width`; with no height, the
//! height is the ratio's of the width it was given (stretched, shrunk to
//! fit or its own), within its limits, and where `min-height` is `auto`
//! and it does not scroll, no shorter than its content (with its last
//! child's margin, which it then keeps: block layout carries out no
//! margin of a block whose height a ratio set). A ratio of zero or
//! infinity, or `auto` alone, is none. The ratio is of the content box,
//! or of the border box under `box-sizing: border-box` unless `auto` is
//! given with it. A flex item's base size and automatic minimum follow
//! from its cross size through the ratio (flex layout): its
//! own or the row's height it is stretched to, its own width or the
//! column's it is stretched across. An absolutely positioned box's ratio
//! wins over offsets on both sides.
//!
//! What the compiler knows it writes as sizes: a width from a height, a
//! row item's base size and minimum, a height from a width where the
//! content cannot raise it. Where the height follows a width the layout
//! decides, the row carries the ratio to the session in the grid fields
//! no other box reads (`block.rs` `ratio_h`): `min_cell` the width's
//! part, `cell_h` the height's, `cell_extra` the `AR_*` flags. The reference browser
//! computes in app units (60ths of a px) by a float ratio, rounded; a
//! size computed here is admitted where it is whole quarter px, which
//! Prism's 64ths hold.
//!
//! Refused, located: a ratio on a replaced element, a grid or table item,
//! a flex, grid or table container; set or sized under a condition; a
//! width from a height where the content's least width is not known when
//! the document compiles; limits that transfer to a width the layout
//! decides; an absolutely positioned box with neither size, a percentage
//! one, or content between offsets on both sides; a column's item whose
//! width is not known before layout; a percentage height in a box whose
//! height the ratio sets.

use super::pct_height::pct_of;
use super::*;

/// A ratio as written: its width and height parts as whole numbers in
/// the same scale, the reference browser's float (width over height), and whether
/// `box-sizing` picks its box (no `auto`).
#[derive(Clone, Copy)]
pub(super) struct Ratio {
    p: i64,
    q: i64,
    r: f32,
    boxed: bool,
}

/// A `<number [0,∞]>` as digits and a decimal scale, and as the reference browser reads
/// it (a float).
fn number(v: &[u8]) -> Option<(i64, u32, f32)> {
    let (mut m, mut scale, mut dot, mut any) = (0i64, 0u32, false, false);
    for &c in v {
        match c {
            b'0'..=b'9' => {
                m = m.checked_mul(10)?.checked_add((c - b'0') as i64)?;
                any = true;
                if dot {
                    scale += 1;
                }
            }
            b'.' if !dot => dot = true,
            _ => return None,
        }
    }
    if !any || scale > 6 || m > 1 << 40 {
        return None;
    }
    let f = m as f64 / [1.0, 1e1, 1e2, 1e3, 1e4, 1e5, 1e6][scale as usize];
    Some((m, scale, f as f32))
}

/// `s` without the white space it begins and ends with.
fn trim(s: &[u8]) -> &[u8] {
    let a = s.iter().position(|&c| !is_space(c)).unwrap_or(s.len());
    let b = s.iter().rposition(|&c| !is_space(c)).map_or(a, |b| b + 1);
    s.get(a..b.max(a)).unwrap_or(b"")
}

/// `aspect-ratio` as written: `Ok(None)` for `auto` or a degenerate ratio
/// (behaving as `auto` on a box that is not replaced), `Err` where it is
/// not a value the reference browser reads.
pub(super) fn ratio_of(v: &[u8]) -> Result<Option<Ratio>, ()> {
    let v = trim(v);
    let (auto, rest) = if v.len() >= 4 && v[..4].eq_ignore_ascii_case(b"auto") {
        (true, trim(fixed::at(v, 4..)))
    } else if v.len() >= 4 && (*fixed::at(v, v.len() - 4..)).eq_ignore_ascii_case(b"auto") {
        (true, trim(&v[..v.len() - 4]))
    } else {
        (false, v)
    };
    if rest.is_empty() {
        return if auto { Ok(None) } else { Err(()) };
    }
    // `auto` and the ratio are apart: `1/2auto` is not a value.
    if auto && rest.len() + 4 == v.len() {
        return Err(());
    }
    let (a, b) = match rest.iter().position(|&c| c == b'/') {
        Some(k) => (trim(fixed::at(rest, ..k)), trim(fixed::at(rest, k + 1..))),
        None => (rest, &b"1"[..]),
    };
    let ((am, asc, af), (bm, bsc, bf)) = (number(a).ok_or(())?, number(b).ok_or(())?);
    if am == 0 || bm == 0 {
        return Ok(None);
    }
    // a / 10^asc over b / 10^bsc.
    let pow = |s: u32| 10i64.pow(s);
    let (mut p, mut q) = (am * pow(bsc), bm * pow(asc));
    let g = gcd(p, q);
    (p, q) = (p.checked_div(g).unwrap_or(p), q.checked_div(g).unwrap_or(q));
    if p > i32::MAX as i64 || q > i32::MAX as i64 {
        return Err(());
    }
    Ok(Some(Ratio {
        p,
        q,
        r: af / bf,
        boxed: !auto,
    }))
}

fn gcd(mut a: i64, mut b: i64) -> i64 {
    while b != 0 {
        (a, b) = (b, a.checked_rem(b).unwrap_or(0));
    }
    a
}

/// `c` times `s` in app units as the reference engine's saturating non-negative multiply:
/// a float product, rounded half up.
fn apply(c: i32, s: f32) -> i32 {
    let t = c as f32 * s + 0.5;
    let i = t as i32;
    if (i as f32) > t {
        i - 1
    } else {
        i
    }
}

/// fx (64ths) as app units (60ths), where it is whole quarter px.
fn au(fx: i32) -> Option<i32> {
    (fx % 16 == 0).then_some(fx / 16 * 15)
}

/// App units as fx, where they are whole quarter px.
fn fx(au: i32) -> Option<i32> {
    (au % 15 == 0).then_some(au / 15 * 16)
}

const WHY_COND: &[u8] =
    msg!(b"`aspect-ratio` on a box whose sizes, limits, edges or ratio change under a condition: ");
const WHY_QUARTER: &[u8] =
    msg!(b"`aspect-ratio` gives a size Prism holds only where it is whole quarter px: ");

impl C {
    /// The row `aspect-ratio` gives element `e` (in a `pkind` parent),
    /// after its own rules' rows: sizes where the compiler knows them, the
    /// ratio for the layout where it does not (the module's doc).
    pub(super) fn aspect_row(&mut self, e: u16, pkind: u8) {
        if self.els[e as usize].st_aspect {
            return;
        }
        // Its declaration under no condition, and whether one is set
        // under a condition.
        let mut ms = [Match {
            spec: 0,
            order: 0,
            rule: 0,
            cond: Cond::True,
        }; MAX_MATCH];
        let n = self.matches(e, &mut ms);
        let mut found: Option<Decl> = None;
        let mut cond = false;
        for m in fixed::at(&ms, ..n) {
            let rule = self.rules[m.rule as usize];
            for k in rule.decl..rule.decl + rule.ndecl {
                let d = self.decls[k as usize];
                let p = self.bytes(d.prop);
                if matches!(as_word(p), "aspect-ratio") {
                    if m.cond == Cond::True {
                        found = Some(d);
                    } else {
                        cond = true;
                    }
                } else if m.cond != Cond::True && sizing(p) {
                    cond = true;
                }
            }
        }
        let Some(d) = found else {
            if cond && self.has_cond_ratio(fixed::at(&ms, ..n)) {
                self.error(self.els[e as usize].pos, WHY_COND);
            }
            return;
        };
        let why = |c: &mut C, m: &[u8]| c.error_span(d.pos, m, d.prop, b"");
        let ratio = match ratio_of(self.bytes(d.val)) {
            Ok(Some(r)) => r,
            Ok(None) => {
                if cond {
                    why(self, WHY_COND);
                }
                return;
            }
            Err(()) => {
                why(
                    self,
                    msg!(b"`aspect-ratio` is `auto`, a ratio (`<number> / <number>`) or both: "),
                );
                return;
            }
        };
        if cond {
            why(self, WHY_COND);
            return;
        }
        match self.aspect_sizes(e, pkind, ratio) {
            Ok(row) => {
                if row.mask != 0 {
                    let pos = self.els[e as usize].pos;
                    self.push_row(row, pos);
                }
            }
            Err(m) => why(self, m),
        }
    }

    /// Whether a rule under a condition sets `aspect-ratio`.
    fn has_cond_ratio(&self, ms: &[Match]) -> bool {
        ms.iter().filter(|m| m.cond != Cond::True).any(|m| {
            let rule = self.rules[m.rule as usize];
            (rule.decl..rule.decl + rule.ndecl).any(|k| {
                matches!(
                    as_word(self.bytes(self.decls[k as usize].prop)),
                    "aspect-ratio"
                )
            })
        })
    }

    /// A length property `p` of `e` under no condition: `None` for `auto`
    /// (or `none`, or a percentage behaving so), else fx of the box
    /// `box-sizing` names. A percentage width is of the containing block's
    /// (known before layout), a height's as `pct_height` resolves it.
    fn ar_len(&mut self, e: u16, p: &[u8]) -> Result<Option<i32>, &'static [u8]> {
        const KIND: &[u8] = msg!(b"`aspect-ratio` on a box whose sizes and limits are px, `em`, absolute lengths or percentages: ");
        let mut vb = [0u8; 64];
        let vn = match self.own_value(e, p) {
            None => return Ok(None),
            Some(v) if matches!(as_word(v), "auto" | "none") => return Ok(None),
            Some(v) if v.len() > 64 => return Err(KIND),
            Some(v) => {
                fixed::put(&mut vb, 0, v);
                v.len()
            }
        };
        let v = fixed::at(&vb, ..vn);
        if let Some(f) = self.height_len(e, v) {
            return Ok(Some(f));
        }
        let h = pct(v).ok_or(KIND)?;
        if out_of_flow(self.els[e as usize].st_position) {
            return Err(msg!(
                b"`aspect-ratio` on an absolutely positioned box with a percentage size or limit: "
            ));
        }
        if p.ends_with(b"width") {
            const PCT_W: &[u8] = msg!(b"`aspect-ratio` on a box whose percentage width is of a containing block in a block's flow whose width is known before layout (px, `em`, an absolute length, a percentage of one, or `auto` in such a block): ");
            let w = self.cb_width(e).map_err(|_| PCT_W)?;
            return Ok(Some(pct_of(w, h).ok_or(WHY_QUARTER)?));
        }
        let z = self.pct_height(e, Sz { kind: SZ_PCT, v: h })?;
        match z.kind {
            SZ_AUTO => Ok(None),
            SZ_PX => Ok(Some(z.v)),
            _ => Err(KIND),
        }
    }

    /// Element `e`'s sizes as its ratio makes them (the module's doc): the
    /// row to add, which may set nothing.
    fn aspect_sizes(&mut self, e: u16, pkind: u8, ar: Ratio) -> Result<Row, &'static [u8]> {
        const LEAST: &[u8] = msg!(b"`aspect-ratio` gives a width no narrower than its content's least width, which Prism knows only for an empty box or one of blocks whose widths are px: ");
        const TRANSFER: &[u8] =
            msg!(b"`aspect-ratio` on a flex item whose height limits transfer to its width: ");
        let el = self.els[e as usize];
        let atom = matches!(pkind, K_TEXT | K_RUN) && el.kind != K_RUN;
        // Of no effect on an inline box or a table's part (CSS Sizing 4
        // §5: not those).
        if el.kind == K_RUN || matches!(el.kind, K_TGROUP | K_TROW) {
            return Ok(ROW0);
        }
        // An SVG picture's ratio, where its size is drawn (`picture_ratio`).
        if el.pic != NO && !self.pics[el.pic as usize].raster && !el.was_img {
            return Ok(ROW0);
        }
        if el.kind == K_IMAGE || el.pic != NO || el.was_img || replaced_tag(self.bytes(el.tag)) {
            return Err(msg!(
                b"`aspect-ratio` on a replaced element is not laid out in Prism: "
            ));
        }
        let abs = out_of_flow(el.st_position);
        let flex = matches!(pkind, K_ROW | K_COLUMN) && !abs;
        if !matches!(el.kind, K_BLOCK | K_TEXT | K_BOX)
            || !(pkind == K_BLOCK || atom || flex || abs)
            || e == self.body
        {
            return Err(msg!(b"`aspect-ratio` is laid out on a block container in a block's flow or a flex container (a block-level box, a float, an `inline-block` or a flex item), not on a flex, grid or table container or a grid or table item: "));
        }
        if el.st_vp != 0 {
            return Err(VP_STATIC);
        }
        let floated = el.any_float != 0;
        let border_box = el.st_border_box;
        let (ew, eh) = (
            el.st_pad[1] + el.st_pad[3] + el.st_border[1] + el.st_border[3],
            el.st_pad[0] + el.st_pad[2] + el.st_border[0] + el.st_border[2],
        );
        // What turns a size of the box `box-sizing` names into the content
        // box's, and the box the ratio is of into it.
        let (sw, sh) = if border_box { (ew, eh) } else { (0, 0) };
        let (rw, rh) = if border_box && ar.boxed {
            (ew, eh)
        } else {
            (0, 0)
        };
        let w = self.ar_len(e, b"width")?;
        let h = self.ar_len(e, b"height")?;
        let lim = [
            self.ar_len(e, b"min-width")?,
            self.ar_len(e, b"max-width")?,
            self.ar_len(e, b"min-height")?,
            self.ar_len(e, b"max-height")?,
        ];
        let scroll = matches!(el.st_ox, OV_HIDDEN | OV_SCROLL | OV_AUTO)
            || matches!(el.st_oy, OV_HIDDEN | OV_SCROLL | OV_AUTO);
        // A flex item's basis and alignment, as its rows have them.
        let (basis, stretch) = self.item_rows(e)?;
        let stretch = stretch && !self.auto_margin(e, pkind == K_ROW);
        if w.is_some() && h.is_some() && !flex {
            return Ok(ROW0);
        }
        // Content-box sizes in app units; limits and sizes as written are
        // of the box `box-sizing` names.
        let q = |v: i32, s: i32| au((v - s).max(0)).ok_or(WHY_QUARTER);
        // The width a height gives, and the height a width (content box).
        let inv = (1.0f32 / ar.r).max(f32::EPSILON);
        let (rw_au, rh_au) = (au(rw).ok_or(WHY_QUARTER)?, au(rh).ok_or(WHY_QUARTER)?);
        let w_of = |hc: i32| apply(hc + rh_au, ar.r) - rw_au;
        let mut row = ROW0;
        if abs {
            // Absolutely positioned: a height from its own width unless
            // offsets on both sides stretch it, as `place_absolute` lays it
            // out; a width from its own height, unless stretched so, as in
            // a block. Its width is its main size (`declaration`).
            let set = |c: &mut C, p: &[u8]| {
                c.own_value(e, p)
                    .is_some_and(|v| !v.eq_ignore_ascii_case(b"auto"))
            };
            let down = set(self, b"top") && set(self, b"bottom");
            let fixed = scroll || lim[2].is_some();
            match (w, h) {
                (Some(_), Some(_)) => return Ok(row),
                (Some(w), None) if down => {
                    // Offsets on both sides would stretch it: the ratio's
                    // height wins (as the reference browser sizes it), its content's
                    // known here only for an empty box.
                    if !fixed && !self.flow_empty(e) {
                        return Err(msg!(b"`aspect-ratio` on an absolutely positioned box with content between offsets on both sides: "));
                    }
                    let wc = (w - sw).max(0);
                    let wc = wc.min(lim[1].map_or(i32::MAX, |v| (v - sw).max(0)));
                    let wc = wc.max(lim[0].map_or(0, |v| (v - sw).max(0)));
                    let hc = apply(au(wc).ok_or(WHY_QUARTER)? + rw_au, inv) - rh_au;
                    row.mask |= M_LIMITS;
                    row.limits |= LIM_CROSS;
                    row.cross = Sz::px(fx(hc.max(0)).ok_or(WHY_QUARTER)? + sh);
                    return Ok(row);
                }
                (Some(_), None) => return self.ratio_rows(row, ar, (rw, rh), fixed, false),
                (None, Some(_)) => {}
                (None, None) => {
                    return Err(msg!(b"`aspect-ratio` on an absolutely positioned box with neither a width nor a height: "));
                }
            }
        }
        if pkind == K_ROW && !abs {
            // Along a row: a height its own or stretched to the line's
            // definite one gives the flex base size (`flex-basis: auto`
            // or `content`, Flexbox 9.2 step 3B), and the automatic
            // minimum (the ratio's width, or the content's least).
            let hc = match h {
                Some(h) => Some(q(h, sh)?),
                None if stretch => match self.stretched_h(e)? {
                    Some(v) => Some(q(v, eh)?),
                    None => None,
                },
                None => None,
            };
            let Some(hc) = hc else {
                return self.ratio_rows(
                    row,
                    ar,
                    (rw, rh),
                    scroll || lim[2].is_some(),
                    lim[2].is_some() || lim[3].is_some(),
                );
            };
            if lim[2].is_some() || lim[3].is_some() {
                return Err(TRANSFER);
            }
            let wc = fx(w_of(hc).max(0)).ok_or(WHY_QUARTER)?;
            if basis.kind == SZ_CONTENT {
                row.mask |= M_MAIN;
                row.flex |= FLEX_BASIS;
                row.basis = Sz::px(wc + sw);
            } else if w.is_none() && basis.kind == SZ_AUTO {
                row.mask |= M_MAIN;
                row.flex |= FLEX_SIZE;
                row.size = Sz::px(wc + sw);
            }
            if lim[0].is_none() && !scroll {
                let least = self.least_w(e).ok_or(LEAST)?;
                let mut m = wc.max(least);
                if let Some(v) = w {
                    m = m.min((v - sw).max(0));
                }
                if let Some(v) = lim[1] {
                    m = m.min((v - sw).max(0));
                }
                row.mask |= M_LIMITS;
                row.limits |= LIM_MIN_MAIN;
                row.min_main = Sz::px(m + sw);
            }
            return Ok(row);
        }
        if pkind == K_COLUMN && !abs {
            // Down a column: the height the ratio gives the width the
            // column gives it (its own, or stretched across a column of
            // a definite width), as the layout finds it: the flex base
            // size (`flex-basis: auto` or `content`, Flexbox 9.2 step
            // 3B) and the automatic minimum (the content's height, at
            // least the ratio's).
            if w.is_none() && !(stretch && self.definite_w(e)?) {
                return Err(msg!(b"`aspect-ratio` on a column's flex item whose width is neither its own nor stretched across a column of a definite width: "));
            }
            let fixed = scroll || lim[2].is_some();
            let based = matches!(basis.kind, SZ_AUTO | SZ_CONTENT)
                && (h.is_none() || basis.kind == SZ_CONTENT);
            if !fixed && !self.flow_empty(e) && (based || lim[0].is_some() || lim[1].is_some()) {
                return Err(msg!(b"`aspect-ratio` on a column's flex item with content whose flex base size or width limits are the ratio's: the browser's content size then differs from the layout's: "));
            }
            if w.is_some() && h.is_some() && fixed && basis.kind != SZ_CONTENT {
                return Ok(row);
            }
            return self.ratio_rows(row, ar, (rw, rh), fixed, false);
        }
        if h.is_none() && w.is_some() {
            // A height from its own width.
            let fixed = scroll || lim[2].is_some();
            if pkind == K_BLOCK && !atom && fixed {
                // Its own width: its height here.
                let wc = (w.unwrap_or(0) - sw).max(0);
                let wc = wc.min(lim[1].map_or(i32::MAX, |v| (v - sw).max(0)));
                let wc = wc.max(lim[0].map_or(0, |v| (v - sw).max(0)));
                let hc = apply(au(wc).ok_or(WHY_QUARTER)? + rw_au, inv) - rh_au;
                row.mask |= M_MAIN;
                row.flex |= FLEX_SIZE;
                row.size = Sz::px(fx(hc.max(0)).ok_or(WHY_QUARTER)? + sh);
                return Ok(row);
            }
            return self.ratio_rows(row, ar, (rw, rh), fixed, false);
        }
        if let Some(h) = h {
            // A height and no width: the width is the ratio's, within
            // what the height's limits transfer and its own.
            let mut wc = w_of(q(h, sh)?);
            if let Some(v) = lim[3] {
                wc = wc.min(w_of(q(v, sh)?));
            }
            if let Some(v) = lim[2] {
                wc = wc.max(w_of(q(v, sh)?));
            }
            if let Some(v) = lim[1] {
                wc = wc.min(q(v, sw)?);
            }
            match lim[0] {
                Some(v) => wc = wc.max(q(v, sw)?),
                None if !scroll => {
                    let least = self.least_w(e).ok_or(LEAST)?;
                    let cap = match lim[1] {
                        Some(v) => q(v, sw)?,
                        None => i32::MAX,
                    };
                    // `least_w` is fx, `wc` app units. In a block sized
                    // to its content (a float, an `inline-block`,
                    // `fit-content`), the reference browser sizes that block by the
                    // ratio's width, not the widened one: admitted where
                    // the containing block's width is known.
                    let la = au(least).ok_or(WHY_QUARTER)?.min(cap);
                    if la > wc && !abs {
                        let cb = self.layout_parent(e);
                        if cb != self.body && self.inner_width(cb, 0).is_err() {
                            return Err(msg!(b"`aspect-ratio` widening a box to its content's least width in a block whose width is not known before layout (the browser sizes a block shrunk to fit by the ratio's): "));
                        }
                    }
                    wc = wc.max(la);
                }
                None => {}
            }
            let wc = fx(wc.max(0)).ok_or(WHY_QUARTER)?;
            if abs {
                row.mask |= M_MAIN;
                row.flex |= FLEX_SIZE;
                row.size = Sz::px(wc + sw);
            } else {
                row.mask |= M_LIMITS;
                row.limits |= LIM_CROSS;
                row.cross = Sz::px(wc + sw);
            }
            return Ok(row);
        }
        // Neither, in a block's flow: the height is the ratio's of the
        // width the layout gives it, within limits on the height, which
        // transfer to that width (known here, or refused).
        let fixed = scroll || lim[2].is_some();
        if lim[2].is_some() || lim[3].is_some() {
            let mut wc = au(self.auto_w(e, floated || atom)?).ok_or(WHY_QUARTER)?;
            if let Some(v) = lim[3] {
                wc = wc.min(w_of(q(v, sh)?));
            }
            if let Some(v) = lim[2] {
                wc = wc.max(w_of(q(v, sh)?));
            }
            if let Some(v) = lim[1] {
                wc = wc.min(q(v, sw)?);
            }
            if let Some(v) = lim[0] {
                wc = wc.max(q(v, sw)?);
            }
            let wc = fx(wc.max(0)).ok_or(WHY_QUARTER)?;
            row.mask |= M_LIMITS;
            row.limits |= LIM_CROSS;
            row.cross = Sz::px(wc + sw);
            if fixed {
                let hc = apply(au(wc).ok_or(WHY_QUARTER)? + rw_au, inv) - rh_au;
                row.mask |= M_MAIN;
                row.flex |= FLEX_SIZE;
                row.size = Sz::px(fx(hc.max(0)).ok_or(WHY_QUARTER)? + sh);
                return Ok(row);
            }
        }
        self.ratio_rows(row, ar, (rw, rh), fixed, false)
    }

    /// `row` with the ratio for the layout (`ratio_h`): the height follows
    /// the width the layout gives the box, floored by its content's
    /// unless `fixed` (a scroll container, or a `min-height`). Refused
    /// where height limits would transfer to that width (`transfer`).
    fn ratio_rows(
        &mut self,
        mut row: Row,
        ar: Ratio,
        (rw, rh): (i32, i32),
        fixed: bool,
        transfer: bool,
    ) -> Result<Row, &'static [u8]> {
        if transfer {
            return Err(msg!(b"`aspect-ratio` with height limits transfers them to a width the layout decides, which Prism does not do: "));
        }
        row.mask |= M_GRID;
        row.min_cell = ar.p as i32;
        row.cell_h = ar.q as i32;
        row.cell_extra =
            if rw != 0 || rh != 0 { AR_BORDER_BOX } else { 0 } | if fixed { 0 } else { AR_CONTENT };
        Ok(row)
    }

    /// Flex item `e`'s `flex-basis` and whether it is stretched across
    /// (`align-self`, or its container's `align-items`), as its rows set
    /// them under no condition; refused where a condition sets either.
    fn item_rows(&self, e: u16) -> Result<(Sz, bool), &'static [u8]> {
        let (mut basis, mut align) = (Sz::AUTO, ALIGN_STRETCH);
        for r in self
            .rows
            .get(self.els[e as usize].row_first as usize..self.nrows)
            .unwrap_or(&[])
        {
            let m = r.mask & (M_ALIGN | M_MAIN);
            if m != 0 && r.cond.is_some() {
                return Err(WHY_COND);
            }
            if r.mask & M_ALIGN != 0 {
                align = r.align;
            }
            if r.mask & M_MAIN != 0 && r.flex & FLEX_BASIS != 0 {
                basis = r.basis;
            }
        }
        Ok((basis, align == ALIGN_STRETCH))
    }

    /// Whether `e` has an `auto` margin across its row's (`row`) or
    /// column's axis, which keeps it from stretching.
    fn auto_margin(&mut self, e: u16, row: bool) -> bool {
        let sides: [&[u8]; 3] = if row {
            [b"margin-top", b"margin-bottom", b"margin-block"]
        } else {
            [b"margin-left", b"margin-right", b"margin-inline"]
        };
        let one = |v: &[u8]| v.eq_ignore_ascii_case(b"auto");
        let all = self.own_value(e, b"margin").is_some_and(|v| {
            let t: [&[u8]; 4] = {
                let mut t: [&[u8]; 4] = [b""; 4];
                for (k, w) in v
                    .split(|&c| c == b' ')
                    .filter(|w| !w.is_empty())
                    .take(4)
                    .enumerate()
                {
                    t[k] = w;
                }
                t
            };
            let n = t.iter().filter(|w| !w.is_empty()).count();
            // Top/bottom, then left/right, by how many values it has.
            let (a, b) = match (n, row) {
                (1, _) => (0, 0),
                (2 | 3, true) => (0, if n == 3 { 2 } else { 0 }),
                (2 | 3, false) => (1, 1),
                (_, true) => (0, 2),
                (_, false) => (1, 3),
            };
            one(t[a]) || one(t[b])
        });
        all || sides.iter().any(|p| {
            self.own_value(e, p)
                .is_some_and(|v| v.split(|&c| c == b' ').any(one))
        })
    }

    /// Whether column item `e`'s column is of a definite width: its own,
    /// or a block-level box's in a block's flow, not floated.
    fn definite_w(&mut self, e: u16) -> Result<bool, &'static [u8]> {
        let p = self.layout_parent(e);
        if p == NO {
            return Ok(false);
        }
        if self.ar_len(p, b"width")?.is_some() {
            return Ok(true);
        }
        let c = self.els[p as usize];
        let up = self.layout_parent(p);
        Ok(up != NO
            && self.els[up as usize].kind == K_BLOCK
            && c.any_float == 0
            && !out_of_flow(c.st_position)
            && !self.inline_static(p))
    }

    /// The height (fx, border box) row item `e` is stretched to where its
    /// row's height is definite before layout: a single line, its own px
    /// height and no limits, less `e`'s margins across.
    fn stretched_h(&mut self, e: u16) -> Result<Option<i32>, &'static [u8]> {
        let p = self.layout_parent(e);
        if p == NO || self.els[p as usize].st_flow & (FLOW_WRAP | FLOW_WRAP_REVERSE) != 0 {
            return Ok(None);
        }
        if self.ar_len(p, b"min-height")?.is_some() || self.ar_len(p, b"max-height")?.is_some() {
            return Err(msg!(
                b"`aspect-ratio` on a flex item stretched across a row with height limits: "
            ));
        }
        let c = self.els[p as usize];
        if c.st_vp | self.els[e as usize].st_vp != 0 {
            return Err(VP_STATIC);
        }
        let up = self.layout_parent(p);
        let item = up != NO && !matches!(self.els[up as usize].kind, K_BLOCK | K_TEXT | K_RUN);
        let Some(h) = self.ar_len(p, b"height")? else {
            if item || out_of_flow(c.st_position) {
                return Err(msg!(b"`aspect-ratio` on a flex item stretched across a row whose height may be definite after layout (a flex or grid item, or absolutely positioned): "));
            }
            return Ok(None);
        };
        let inner = if c.st_border_box {
            h - c.st_pad[0] - c.st_pad[2] - c.st_border[0] - c.st_border[2]
        } else {
            h
        };
        let m = self.els[e as usize].st_margin;
        Ok(Some((inner - m[0] - m[2]).max(0)))
    }

    /// The content box's least width of `e` (its min-content width),
    /// where known before layout: an empty box's, 0; a box of boxes, the
    /// widest of their margin boxes, each its own px width or its
    /// children's least, with no limits (CSS Sizing 3 §5.1).
    fn least_w(&mut self, e: u16) -> Option<i32> {
        self.least_in(e, 0)
    }

    /// Whether `e` holds nothing in flow (no text but white space, no
    /// boxes but absolutely positioned ones): its content height is 0.
    fn flow_empty(&mut self, e: u16) -> bool {
        let el = self.els[e as usize];
        if el.has_text && !self.blank(el.text) {
            return false;
        }
        let mut c = self.first_kept(e);
        while c != NO {
            let ce = self.els[c as usize];
            c = ce.next;
            if !(ce.skip
                || ce.anon && !ce.wrap && self.blank(ce.text)
                || out_of_flow(ce.st_position))
            {
                return false;
            }
        }
        true
    }

    fn least_in(&mut self, e: u16, depth: u8) -> Option<i32> {
        let el = self.els[e as usize];
        if el.has_text && !self.blank(el.text) || depth > 8 {
            return None;
        }
        let mut most = 0;
        let mut c = self.first_kept(e);
        while c != NO {
            let me = c;
            let ce = self.els[c as usize];
            c = ce.next;
            if ce.skip || ce.anon && !ce.wrap && self.blank(ce.text) || out_of_flow(ce.st_position)
            {
                continue;
            }
            // Floats and inline-level boxes sit side by side at the
            // max-content width a float or atomic inline is shrunk to.
            if !matches!(ce.kind, K_BOX | K_BLOCK)
                || ce.anon
                || ce.any_float != 0
                || self.inline_static(me)
            {
                return None;
            }
            for lim in [&b"min-width"[..], b"max-width"] {
                if self
                    .own_value(me, lim)
                    .is_some_and(|v| !matches!(as_word(v), "auto" | "none" | "0" | "0px"))
                {
                    return None;
                }
            }
            // A child is styled after its parent: its edges are not known
            // yet (they read as 0), so it may have none.
            if self.inline_edged(me) {
                return None;
            }
            let edges = ce.st_pad[1] + ce.st_pad[3] + ce.st_border[1] + ce.st_border[3];
            let w = match self.ar_len(me, b"width").ok()? {
                Some(v) if ce.st_border_box => v.max(edges),
                Some(v) => v + edges,
                None => self.least_in(me, depth + 1)? + edges,
            };
            most = most.max(w + ce.st_margin[1] + ce.st_margin[3]);
        }
        Some(most)
    }

    /// Whether a rule (the user agent's too, under any condition) gives
    /// `e` an inline margin, padding or border, or `box-sizing`.
    fn inline_edged(&mut self, e: u16) -> bool {
        let mut ms = [Match {
            spec: 0,
            order: 0,
            rule: 0,
            cond: Cond::True,
        }; MAX_MATCH];
        let (diag, errors) = (self.diag_len, self.errors);
        let n = self.matches(e, &mut ms);
        self.diag_len = diag;
        self.errors = errors;
        for m in fixed::at(&ms, ..n) {
            let rule = self.rules[m.rule as usize];
            for k in rule.decl..rule.decl + rule.ndecl {
                let d = self.decls[k as usize];
                let (p, v) = (self.bytes(d.prop), self.bytes(d.val));
                let zero = |t: &[u8]| matches!(as_word(t), "none" | "auto") || zero_len(t);
                let edged = match as_word(p) {
                    "box-sizing" => true,
                    // The shorthands' inline sides: the second value, and
                    // the fourth or the second (CSS Box 4 §6).
                    "margin" | "padding" => {
                        let mut t = v.split(|&c| c == b' ').filter(|t| !t.is_empty());
                        let (a, b, _, d) = (t.next(), t.next(), t.next(), t.next());
                        let b = b.or(a).unwrap_or(b"");
                        !zero(b) || !zero(d.unwrap_or(b))
                    }
                    _ => {
                        (p.starts_with(b"margin")
                            || p.starts_with(b"padding")
                            || p.starts_with(b"border"))
                            && find(p, b"top").is_none()
                            && find(p, b"bottom").is_none()
                            && find(p, b"block").is_none()
                            && find(p, b"color").is_none()
                            && find(p, b"radius").is_none()
                            && !matches!(as_word(p), "border-collapse" | "border-spacing")
                            && !zero(v)
                    }
                };
                if edged {
                    return true;
                }
            }
        }
        false
    }

    /// The content width (fx) `e`'s `auto` width gives it, where known
    /// before layout: an empty float's or atomic inline's (shrunk to fit:
    /// 0), a block's in a block's flow (`inner_width`).
    fn auto_w(&mut self, e: u16, fit: bool) -> Result<i32, &'static [u8]> {
        const WHY: &[u8] = msg!(b"`aspect-ratio` with height limits transfers them to a width Prism knows only where it is its containing block's (known before layout) or a float's of no content but blocks whose widths are px: ");
        if fit {
            return self.least_w(e).ok_or(WHY);
        }
        let el = self.els[e as usize];
        let cb = self.layout_parent(e);
        if cb == NO {
            return Err(WHY);
        }
        let inner = self.inner_width(cb, 0).map_err(|_| WHY)?;
        if el.st_vp & 0xAA != 0 {
            return Err(VP_STATIC);
        }
        let edges = el.st_pad[1] + el.st_pad[3] + el.st_border[1] + el.st_border[3];
        Ok((inner - el.st_margin[1] - el.st_margin[3] - edges).max(0))
    }

    /// Whether `e` has a ratio its height follows (no height of its own):
    /// a percentage height inside it would be of a height the ratio sets,
    /// which `pct_height` does not resolve.
    /// The ratio (width over height) `aspect-ratio` gives SVG picture `e`
    /// (CSS Sizing 4 §5): its own, unless `auto` comes with it and the
    /// picture has one (`natural`); `None` for none. Sized from a side it
    /// is given (`picture_side`); refused with size limits, which would
    /// transfer through it.
    pub(super) fn picture_ratio(
        &mut self,
        e: u16,
        natural: bool,
    ) -> Result<Option<(i64, i64, bool)>, &'static [u8]> {
        let Some(Ok(Some(ar))) = self.own_value(e, b"aspect-ratio").map(ratio_of) else {
            return Ok(None);
        };
        if !ar.boxed && natural {
            return Ok(None);
        }
        for l in [
            &b"min-width"[..],
            b"max-width",
            b"min-height",
            b"max-height",
        ] {
            if self
                .own_value(e, l)
                .is_some_and(|v| !matches!(as_word(v), "auto" | "none" | "0" | "0px"))
            {
                return Err(msg!(
                    b"`aspect-ratio` on a picture with size limits, which transfer through it: "
                ));
            }
        }
        Ok(Some((ar.p, ar.q, ar.boxed)))
    }

    pub(super) fn ratio_height(&mut self, e: u16) -> bool {
        let has = self
            .own_value(e, b"aspect-ratio")
            .is_some_and(|v| matches!(ratio_of(v), Ok(Some(_))));
        has && self
            .own_value(e, b"height")
            .is_none_or(|v| matches!(as_word(v), "auto"))
    }
}

/// A replaced element's tag (CSS 2 §3): its ratio is its content's.
fn replaced_tag(t: &[u8]) -> bool {
    words(
        b"img svg iframe video audio canvas object embed input textarea select",
        t,
    )
}

/// The properties a ratio reads: sizes, limits, edges and `box-sizing`.
fn sizing(p: &[u8]) -> bool {
    p.ends_with(b"width")
        || p.ends_with(b"height")
        || p.starts_with(b"padding")
        || p.starts_with(b"border")
        || matches!(as_word(p), "box-sizing" | "display")
        || p.starts_with(b"overflow")
}
