//! Layout-mode properties under a condition, each set where its condition
//! holds when the image is instantiated for a surface (`instance.rs`), as
//! every conditional value is.
//!
//! `flex-direction` (`@media (max-width: 600px) { .bar { flex-direction:
//! column } }`): a flex container's axis, set by a row (`FLOW_AXIS`). The
//! compiler resolves its items' `width` and `height` (and limits) to main
//! and cross sizes along their parent's axis once, so an axis that changes
//! is admitted where that makes no difference: no in-flow item sets a size
//! or a limit (they are content-sized, as CSS then lays them out along
//! either axis). Refused besides: a direction whose reversal differs from
//! the container's own (`justify-content`'s start and end were resolved
//! for it), `justify-content: left` or `right` (physical, so per axis), and
//! a container that wraps.
//!
//! `flex-wrap` between `nowrap` and `wrap`: the flow row's wrap bits (the
//! session lays lines out from them). `flex-flow` changes one of the two,
//! as that longhand would, the other staying the container's own. Refused: `wrap-reverse` on either
//! side (cross-axis alignment was resolved for its direction), a direction
//! that changes too, a column capped by `max-height`, and an unconditional
//! `flex-direction` that cascades after it (its row writes the whole flow).
//!
//! `position` within its class: `static` and `relative`, or `absolute`
//! and `fixed` (a row's `POS_SET`, `POS_ALT`): the box stays in or out of
//! the flow, so its kind and sizes stand, and the session finds containing
//! blocks and stacking from the node's scheme as laid out. Refused: a
//! change of class, `sticky`, an inline box (laid out where its line puts
//! it), `body`, a box with a `transform`, an inline-level box's static
//! position (resolved for `absolute` alone), and an unconditional
//! `position` that cascades after one under a condition.
//!
//! `direction`: a block or text element whose direction a
//! condition switches, and what inherits it, gets a row under the
//! condition writing `TA_RTL` and the start side's alignment, which the
//! session reads as the node's direction and alignment (`instance.rs`).
//! What the compiler resolved for one direction is refused: a flex, grid,
//! table, inline or replaced box; `text-align`, `text-indent` and
//! flow-relative properties; a box out of flow or scrolling; text with
//! inline elements or bound text, and text whose bidi levels (UAX #9)
//! order it otherwise in the other direction; `html` and `body` (the
//! viewport's direction); two conditions; the panel.
//!
//! `display`: a `display: none` row holds only where it is the cascaded
//! value, so a `display` that cascades after it (under a condition or not)
//! shows the box again; and a value under a condition is admitted where it
//! is the element's own (its kind was decided for it).

use super::super::shape::{self, bidi, utf8};
use super::*;

/// Whether `p: v` sizes or limits an item along an axis: a size, or a
/// limit, other than the value that leaves it sized by its content.
fn axis_value(p: &[u8], v: &[u8]) -> bool {
    match as_word(p) {
        "width" | "height" => v != b"auto",
        "min-width" | "min-height" => !matches!(as_word(v), "auto" | "0"),
        "max-width" | "max-height" => v != b"none",
        _ => false,
    }
}

/// Whether `p` is `margin` or one of its physical longhands. (Sides and
/// lengths, not a match on the names: one of names of distinct lengths
/// lowers to a table of absolute pointers.)
fn margin_prop(p: &[u8]) -> bool {
    p == b"margin"
        || p.starts_with(b"margin-")
            && matches!((side_of(p), p.len()), (0, 10) | (1, 12) | (2, 13) | (3, 11))
}

/// Whether `p: v` sets a block's vertical margin to other than 0.
fn block_margin(p: &[u8], v: &[u8]) -> bool {
    let zero = |t: &[u8]| matches!(as_word(t), "" | "0" | "0px");
    if p == b"margin" {
        !v.split(|&c| c == b' ')
            .filter(|t| !t.is_empty())
            .step_by(2)
            .all(zero)
    } else {
        p.starts_with(b"margin") && !(margin_prop(p) && side_of(p) & 1 == 1) && !zero(v)
    }
}

/// A `flex-flow`'s direction and wrapping words, and whether each turns
/// or wraps its container (`flow_words`).
type FlowWords<'a> = (Option<&'a [u8]>, Option<&'a [u8]>, bool, bool);

/// `flex-flow: v`'s direction and wrapping words (`None`: left out, so
/// initial), and whether each gives what a container's own (`column`,
/// `flow`) does not; `None` when a word is neither.
pub(super) fn flow_words(v: &[u8], column: bool, flow: u8) -> Option<FlowWords<'_>> {
    let (mut dir, mut wrap, mut col, mut bits) = (None, None, false, 0u8);
    for t in v.split(|&c| c == b' ').filter(|t| !t.is_empty()) {
        // `FLEX_WORDS` 16 to 22: the directions, then the wrappings.
        let k = flex_word(t).wrapping_sub(16);
        if k < 4 && dir.is_none() {
            dir = Some(t);
            col = k >= 2;
            bits |= (k & 1) as u8;
        } else if (4..7).contains(&k) && wrap.is_none() {
            wrap = Some(t);
            bits |= ((1u8 << (k & 7)) >> 4) & 6;
        } else {
            return None;
        }
    }
    let w = FLOW_WRAP | FLOW_WRAP_REVERSE;
    let turns = col != column || (bits ^ flow) & FLOW_REVERSE != 0;
    Some((dir, wrap, turns, (bits ^ flow) & w != 0))
}

impl C {
    /// The flow byte a `p: v` row writes on flex container `e`, whose
    /// flow is `f` unconditionally, under a condition (`cond`) or not: its
    /// wrapping (`wrap_row`) and its axis (`flow_axis`) where a condition
    /// may change them. A `flex-flow` under a condition changes one of
    /// the two; a `flex-wrap` writes no axis (an earlier `flex-direction`
    /// under a condition stands).
    pub(super) fn flow_row(
        &mut self,
        e: u16,
        f: u8,
        p: &[u8],
        v: &[u8],
        cond: bool,
    ) -> Result<u8, &'static [u8]> {
        let own = f & !FLOW_FLEX;
        if p == b"flex-wrap" {
            return if cond {
                self.wrap_row(e, f, v)
            } else {
                Ok(own)
            };
        }
        let l = self.layout_of(e);
        let words = if p == b"flex-flow" {
            flow_words(v, l.column, l.flow)
        } else {
            Some((Some(v), None, true, false))
        };
        let Some((dir, wrap, turns, wraps)) = words else {
            return Err(msg!(b"unknown `flex-flow`: "));
        };
        if cond && turns && wraps {
            return Err(msg!(b"a `flex-flow` under a condition changes its container's direction or its wrapping, not both: "));
        }
        if cond && wraps {
            return self.wrap_row(e, f, wrap.unwrap_or(b"nowrap"));
        }
        if !l.flow_cond {
            return Ok(own);
        }
        Ok(own | self.flow_axis(e, dir.unwrap_or(b"row"), cond && turns)?)
    }

    /// The `FLOW_AXIS` bits of the `flow` row a declaration giving
    /// direction `v` writes on flex container `e` whose `flex-direction` a
    /// condition may set: `v`'s axis under a condition (`cond`), else its
    /// own.
    fn flow_axis(&mut self, e: u16, v: &[u8], cond: bool) -> Result<u8, &'static [u8]> {
        let l = self.layout_of(e);
        let own = FLOW_AXIS | if l.column { FLOW_COLUMN } else { 0 };
        if !cond {
            return Ok(own);
        }
        let (column, reverse) = match as_word(v) {
            "row" => (false, false),
            "row-reverse" => (false, true),
            "column" => (true, false),
            "column-reverse" => (true, true),
            _ => return Err(msg!(b"unknown `flex-direction`: ")),
        };
        if reverse != (l.flow & FLOW_REVERSE != 0) {
            return Err(msg!(b"a `flex-direction` under a condition keeps the container's own reversal (its alignment was resolved for it): "));
        }
        if l.flow & (FLOW_WRAP | FLOW_WRAP_REVERSE) != 0 {
            return Err(msg!(
                b"a wrapping flex container's `flex-direction` cannot change under a condition: "
            ));
        }
        if self
            .own_value(e, b"justify-content")
            .is_some_and(|j| matches!(as_word(j), "left" | "right"))
        {
            return Err(msg!(b"`justify-content: left` or `right` is per axis: its container's `flex-direction` cannot change under a condition: "));
        }
        let mut c = self.els[e as usize].first;
        while c != NO {
            let next = self.els[c as usize].next;
            if !self.els[c as usize].anon
                && !out_of_flow(self.els[c as usize].st_position)
                && self.axis_sized(c)
            {
                return Err(msg!(b"a flex item sets a size or a limit, which is resolved along its container's axis: its `flex-direction` cannot change under a condition: "));
            }
            c = next;
        }
        Ok(FLOW_AXIS | if column { FLOW_COLUMN } else { 0 })
    }

    /// Whether any rule `c` matches, under any condition, sets a size or
    /// a limit other than its initial value.
    fn axis_sized(&mut self, c: u16) -> bool {
        self.sets(c, false, false, axis_value)
    }

    /// Whether any declaration of a rule `c` matches (a UA rule's too with
    /// `ua`), under any condition (under one alone with `cond`), is one
    /// `is` takes.
    pub(super) fn sets(
        &mut self,
        c: u16,
        ua: bool,
        cond: bool,
        is: fn(&[u8], &[u8]) -> bool,
    ) -> bool {
        let mut ms = [Match {
            spec: 0,
            order: 0,
            rule: 0,
            cond: Cond::True,
        }; MAX_MATCH];
        let n = self.matches(c, &mut ms);
        for m in fixed::at(&ms, ..n) {
            let rule = self.rules[m.rule as usize];
            if rule.ua && !ua || cond && m.cond == Cond::True {
                continue;
            }
            for d in rule.decl..rule.decl + rule.ndecl {
                let decl = self.decls[d as usize];
                if is(self.bytes(decl.prop), self.bytes(decl.val)) {
                    return true;
                }
            }
        }
        false
    }

    /// Whether flex row `e` (its static facts `l`), given `display: block`
    /// under a condition, lays its children out there as a column of them
    /// would, so that its row turns the axis (`compile.rs`); or block `e`,
    /// given `display: flex`, is laid out as such a column, its row turning
    /// it a row there. Its children are blocks that are not replaced, with
    /// no size, limit, float, flex, order or alignment of their own,
    /// stacked and stretched as blocks are (CSS 2 §10.3.3), holding inline
    /// content and blocks without vertical margins (no margin collapses
    /// through one); their own vertical margins collapse as blocks' do
    /// (`flip_margins`). The container has no gap, height, limit or
    /// alignment past the initial, and no other flex property under a
    /// condition.
    pub(super) fn flex_as_block(&mut self, e: u16, l: &Layout) -> bool {
        let el = self.els[e as usize];
        let initial = |v: Option<&[u8]>, a: &[u8], b: &[u8]| v.is_none_or(|v| v == a || v == b);
        if l.atomic
            || l.column
            || l.flow != 0
            || l.flow_cond
            || e == self.body
            || el.has_text
            || !initial(self.own_value(e, b"gap"), b"0", b"normal")
            || !initial(self.own_value(e, b"row-gap"), b"0", b"normal")
            || !initial(self.own_value(e, b"align-items"), b"normal", b"stretch")
            || !initial(
                self.own_value(e, b"justify-content"),
                b"normal",
                b"flex-start",
            )
            || !initial(self.own_value(e, b"height"), b"auto", b"auto")
            || !initial(self.own_value(e, b"max-height"), b"none", b"none")
            || self.sets(e, false, false, |p, _| {
                matches!(as_word(p), "flex-wrap" | "flex-flow")
            })
        {
            return false;
        }
        let mut content = false;
        let mut c = el.first;
        while c != NO {
            let ce = self.els[c as usize];
            let block = self.own_display(c);
            if ce.anon
                || ce.pseudo != PE_NONE
                || self.bytes(block) != b"block"
                || self.replaced_tag(c)
                || self.axis_sized(c)
                || self.sets(c, false, true, |p, _| p.starts_with(b"margin"))
                || self.sets(c, true, false, |p, v| {
                    (p.starts_with(b"margin")
                        && (!margin_prop(p) || v.split(|&c| c == b' ').any(|t| t == b"auto")))
                        || (p == b"position" && !matches!(as_word(v), "static" | "relative"))
                        || words(
                            b"float flex flex-grow flex-shrink flex-basis order align-self",
                            p,
                        )
                })
            {
                return false;
            }
            content |= ce.has_text || ce.first != NO;
            // Its content inline, or blocks no margin collapses through,
            // nothing floated.
            let mut d = ce.first;
            while d != NO {
                let de = self.els[d as usize];
                let shown = self.own_display(d);
                let w = as_word(self.bytes(shown));
                let (other, block) = (!matches!(w, "" | "inline" | "block"), matches!(w, "block"));
                if other
                    || self.sets(d, false, false, |p, v| p == b"float" && v != b"none")
                    || block && self.sets(d, true, false, block_margin)
                {
                    return false;
                }
                d = if de.first != NO {
                    de.first
                } else {
                    let mut up = d;
                    while up != c && self.els[up as usize].next == NO {
                        up = self.els[up as usize].parent;
                    }
                    if up == c {
                        NO
                    } else {
                        self.els[up as usize].next
                    }
                };
            }
            c = ce.next;
        }
        // An empty container's margins would collapse through it.
        content
    }

    /// Whether `e` is replaced (or a button), which a column stretches
    /// and a block does not. (Compared one by one: a match on names
    /// lowers to a table of absolute pointers.)
    fn replaced_tag(&self, e: u16) -> bool {
        let t = self.bytes(self.els[e as usize].tag);
        t == b"img"
            || t == b"svg"
            || t == b"video"
            || t == b"input"
            || t == b"button"
            || t == b"iframe"
            || t == b"picture"
    }

    /// The condition under which flex container `e` is laid out as the
    /// other of a flex row and a block (`flex_as_block`), and whether its
    /// own kind is the block (laid out as a column).
    pub(super) fn flip_cond(&mut self, e: u16) -> Option<(X, bool)> {
        let k = self.els[e as usize].kind;
        if !matches!(k, K_ROW | K_COLUMN) {
            return None;
        }
        let mut ms = [Match {
            spec: 0,
            order: 0,
            rule: 0,
            cond: Cond::True,
        }; MAX_MATCH];
        let n = self.matches(e, &mut ms);
        let mut got = Cond::False;
        for m in (*fixed::at(&ms[..], ..n))
            .iter()
            .filter(|m| m.cond != Cond::True)
        {
            let rule = self.rules[m.rule as usize];
            for d in rule.decl..rule.decl + rule.ndecl {
                let x = self.decls[d as usize];
                if self.bytes(x.prop) == b"display"
                    && self.bytes(x.val) != b"none"
                    && !self.own_display_is(e, x.val)
                {
                    got = self.or(got, m.cond);
                }
            }
        }
        match got {
            Cond::Expr(x) => Some((x, k == K_COLUMN)),
            _ => None,
        }
    }

    /// The top and bottom margins (fx) `e`'s unconditional rules give it,
    /// lengths against its own font; `None` for one that is not a length.
    fn vmargins(&mut self, e: u16) -> Option<[i32; 2]> {
        let mut ms = [Match {
            spec: 0,
            order: 0,
            rule: 0,
            cond: Cond::True,
        }; MAX_MATCH];
        let n = self.matches(e, &mut ms);
        let (em, rem) = (self.els[e as usize].font.size, self.rem_of(e));
        let mut v = [0; 4];
        for m in (*fixed::at(&ms[..], ..n))
            .iter()
            .filter(|m| m.cond == Cond::True)
        {
            let rule = self.rules[m.rule as usize];
            for d in rule.decl..rule.decl + rule.ndecl {
                let x = self.decls[d as usize];
                let p = self.bytes(x.prop);
                if !p.starts_with(b"margin") {
                    continue;
                }
                if !margin_prop(p) {
                    return None;
                }
                let (all, side) = (p.len() == 6, side_of(p));
                let mut b = [0u8; 64];
                let s = em_to_px(self.bytes(x.val), em, rem, (None, None), &mut b)
                    .and_then(|n| sides(fixed::at(&b, ..n), true, false))?;
                if all {
                    v = s;
                } else {
                    v[side] = s[0];
                }
            }
        }
        (v[0] != MARGIN_AUTO && v[2] != MARGIN_AUTO).then_some([v[0], v[2]])
    }

    /// The rows giving container `e` (`flip_cond`), or a child of one, the
    /// vertical margins it takes as a block, which the column Prism lays
    /// the block out as does not collapse (CSS 2 §8.3.1): children's
    /// facing margins as one, and a first or last child's with the
    /// container's where nothing separates them. Where the container is a
    /// flex row, rows under the condition; where it is a block, rows of
    /// its own, and rows under the condition giving the flex row's back.
    pub(super) fn flip_margins(&mut self, e: u16, pos: u32) {
        let own = self.flip_cond(e);
        let c = if own.is_some() {
            e
        } else {
            self.layout_parent(e)
        };
        if c == NO || self.els[e as usize].anon || self.els[e as usize].skip {
            return;
        }
        let Some((x, block)) = own.or_else(|| self.flip_cond(c)) else {
            return;
        };
        let ce = self.els[c as usize];
        // Its in-flow children: the first, the last, and the one before
        // `e`.
        let (mut first, mut last, mut prev, mut k) = (NO, NO, NO, ce.first);
        while k != NO {
            let ke = self.els[k as usize];
            if !ke.anon && !ke.skip {
                if first == NO {
                    first = k;
                }
                if k == e {
                    prev = last;
                }
                last = k;
            }
            k = ke.next;
        }
        // Whether nothing separates the container's top (bottom) margin
        // from its first (last) child's in a block's flow.
        let p = self.layout_parent(c);
        let flows = p != NO
            && self.els[p as usize].kind == K_BLOCK
            && !out_of_flow(ce.st_position)
            && ce.any_float == 0
            && !ce.flow_root
            && ce.st_ox == OV_VISIBLE
            && ce.st_oy == OV_VISIBLE;
        let open = |s: usize| flows && ce.st_pad[s] | ce.st_border[s] == 0;
        let collapse = |a: i32, b: i32| a.max(b).max(0) + a.min(b).min(0);
        let (Some(m), Some(mf), Some(ml), Some(pm)) = (
            self.vmargins(e),
            self.vmargins(first),
            self.vmargins(last),
            if prev == NO {
                Some([0; 2])
            } else {
                self.vmargins(prev)
            },
        ) else {
            self.error(pos, msg!(b"a box laid out as a block or a flex row under a condition, or its child, has vertical margins of px, em or rem"));
            return;
        };
        let b = if e == c {
            [
                if open(0) { collapse(m[0], mf[0]) } else { m[0] },
                if open(2) { collapse(m[1], ml[1]) } else { m[1] },
            ]
        } else {
            let top = if e != first {
                collapse(pm[1], m[0]) - pm[1]
            } else if open(0) {
                0
            } else {
                m[0]
            };
            [top, if e == last && open(2) { 0 } else { m[1] }]
        };
        let set = (b[0] != m[0]) as u8 | ((b[1] != m[1]) as u8) << 2;
        if set == 0 {
            return;
        }
        // Margins collapse through an empty box; a container's padding,
        // borders, margins or minimum height (`block.rs`) would change
        // which adjoin.
        let mut k = ce.first;
        while k != NO {
            let ke = self.els[k as usize];
            if !ke.anon && !ke.skip && !self.on_line(k) && ke.first == NO {
                self.error(pos, msg!(b"an empty child of a box laid out as a block or a flex row under a condition, where its siblings have vertical margins"));
                return;
            }
            k = ke.next;
        }
        if self.sets(c, false, true, |p, _| {
            p.starts_with(b"margin") || p.starts_with(b"padding") || p.starts_with(b"border")
        }) || open(2)
            && ml[1] != 0
            && !matches!(
                self.own_value(c, b"min-height").map(as_word),
                None | Some("0" | "auto")
            )
        {
            self.error(pos, msg!(b"a box laid out as a block or a flex row under a condition, whose children have vertical margins, sets margins, padding or borders under a condition, or a minimum height"));
            return;
        }
        let Cond::Expr(x) = self.carried(Cond::Expr(x), c, e, pos) else {
            return;
        };
        let mut row = ROW0;
        row.mask = M_MARGIN;
        row.margin.set = set;
        row.margin.v = [b[0], 0, b[1], 0];
        if block {
            self.push_row(row, pos);
            row.margin.v = [m[0], 0, m[1], 0];
        }
        row.cond = Some(x);
        self.push_row(row, pos);
    }
}

impl C {
    /// `!c`.
    pub(super) fn not(&mut self, c: Cond) -> Cond {
        match c {
            Cond::True => Cond::False,
            Cond::False => Cond::True,
            Cond::Expr(x) => {
                let off = self.xl as u32;
                for k in 0..x.len {
                    let v = self.xs[(x.off + k) as usize];
                    self.xbyte(v);
                }
                self.xbyte(X_NOT);
                Cond::Expr(X {
                    off,
                    len: (self.xl.min(XS) as u32).saturating_sub(off),
                    index: x.index,
                })
            }
        }
    }

    /// Where the declaration `d` (`display: none`, under `own`) is the
    /// cascaded `display` of `e`: `own`, and no `display` that cascades
    /// after it applies (CSS Cascade 4 §6).
    pub(super) fn none_cond(&mut self, e: u16, d: Decl, own: Cond) -> Cond {
        let mut ms = [Match {
            spec: 0,
            order: 0,
            rule: 0,
            cond: Cond::True,
        }; MAX_MATCH];
        let n = self.matches(e, &mut ms);
        let (mut seen, mut later) = (false, Cond::False);
        for m in fixed::at(&ms, ..n) {
            let rule = self.rules[m.rule as usize];
            for k in rule.decl..rule.decl + rule.ndecl {
                let x = self.decls[k as usize];
                if x.val.s == d.val.s && x.prop.s == d.prop.s {
                    seen = true;
                    continue;
                }
                if seen && self.bytes(x.prop) == b"display" && self.bytes(x.val) != b"none" {
                    later = self.or(later, m.cond);
                }
            }
        }
        let shown = self.not(later);
        self.and(own, shown)
    }

    /// The `display` of `e` its unconditional rules give, `display: none`
    /// aside (the value its kind is decided from): `inline`, the initial
    /// value, when none sets it.
    pub(super) fn own_display(&mut self, e: u16) -> Span {
        let mut ms = [Match {
            spec: 0,
            order: 0,
            rule: 0,
            cond: Cond::True,
        }; MAX_MATCH];
        let n = self.matches(e, &mut ms);
        let mut v = None;
        for m in (*fixed::at(&ms[..], ..n))
            .iter()
            .filter(|m| m.cond == Cond::True)
        {
            let rule = self.rules[m.rule as usize];
            for k in rule.decl..rule.decl + rule.ndecl {
                let x = self.decls[k as usize];
                if self.bytes(x.prop) == b"display" && self.bytes(x.val) != b"none" {
                    v = Some(x.val);
                }
            }
        }
        v.unwrap_or(Span { s: 0, n: 0 })
    }

    /// Whether `display: v` under a condition on `e` is its own display
    /// (`own_display`): a condition may hide a box and show it, not change
    /// its kind.
    pub(super) fn own_display_is(&mut self, e: u16, v: Span) -> bool {
        let own = self.own_display(e);
        if own.n == 0 {
            self.bytes(v) == b"inline"
        } else {
            self.bytes(own) == self.bytes(v)
        }
    }

    /// The flow byte of a `flex-wrap: v` row under a condition on flex
    /// container `e`, whose flow is `f` unconditionally.
    pub(super) fn wrap_row(&mut self, e: u16, f: u8, v: &[u8]) -> Result<u8, &'static [u8]> {
        let bits = match as_word(v) {
            "nowrap" => 0,
            "wrap" => FLOW_WRAP,
            "wrap-reverse" => {
                return Err(msg!(b"`flex-wrap: wrap-reverse` cannot be set under a condition (cross-axis alignment was resolved for its direction): "))
            }
            _ => return Err(msg!(b"unknown `flex-wrap`: ")),
        };
        if f & FLOW_WRAP_REVERSE != 0 {
            return Err(msg!(b"a `wrap-reverse` flex container's `flex-wrap` cannot change under a condition (cross-axis alignment was resolved for its direction): "));
        }
        let l = self.layout_of(e);
        if l.flow_cond {
            return Err(msg!(
                b"`flex-direction` and `flex-wrap` cannot both change under a condition: "
            ));
        }
        if l.column
            && self
                .own_value(e, b"max-height")
                .is_some_and(|v| v != b"none")
            && self.own_value(e, b"height").is_none()
        {
            return Err(msg!(b"a wrapping column's `max-height` is not laid out: "));
        }
        // An unconditional `flex-direction` after it writes the flow whole.
        let mut ms = [Match {
            spec: 0,
            order: 0,
            rule: 0,
            cond: Cond::True,
        }; MAX_MATCH];
        let n = self.matches(e, &mut ms);
        let mut cond_wrap = false;
        for m in fixed::at(&ms, ..n) {
            let rule = self.rules[m.rule as usize];
            for k in rule.decl..rule.decl + rule.ndecl {
                let p = self.bytes(self.decls[k as usize].prop);
                if matches!(as_word(p), "flex-wrap" | "flex-flow") && m.cond != Cond::True {
                    cond_wrap = true;
                } else if cond_wrap && p == b"flex-direction" && m.cond == Cond::True {
                    return Err(msg!(b"an unconditional `flex-direction` cascades after a `flex-wrap` under a condition: "));
                }
            }
        }
        Ok((f & !(FLOW_FLEX | FLOW_WRAP | FLOW_WRAP_REVERSE)) | bits)
    }

    /// Check the `position` values set under a condition on `e`
    /// (`st_pos_cond`) against what a row can switch (above).
    pub(super) fn position_cond(&mut self, e: u16) {
        let el = self.els[e as usize];
        let own = el.st_position;
        let why: Option<&'static [u8]> = if el.kind == K_RUN || e == self.body {
            Some(msg!(
                b"an inline box's or `body`'s `position` cannot change under a condition"
            ))
        } else if own == P_STICKY {
            Some(msg!(
                b"a `sticky` box's `position` cannot change under a condition"
            ))
        } else if self.sets_any(e, |p| *p == *b"transform") {
            Some(msg!(
                b"a transformed box's `position` cannot change under a condition"
            ))
        } else if out_of_flow(own) && self.inline_static(e) {
            Some(msg!(b"an inline-level box's static position is resolved for `absolute` alone: its `position` cannot change under a condition"))
        } else {
            None
        };
        if let Some(why) = why {
            self.error(el.pos, why);
            return;
        }
        let mut ms = [Match {
            spec: 0,
            order: 0,
            rule: 0,
            cond: Cond::True,
        }; MAX_MATCH];
        let n = self.matches(e, &mut ms);
        let mut seen = false;
        for m in fixed::at(&ms, ..n) {
            let rule = self.rules[m.rule as usize];
            for k in rule.decl..rule.decl + rule.ndecl {
                let d = self.decls[k as usize];
                if *self.bytes(d.prop) != *b"position" {
                    continue;
                }
                let v = self.bytes(d.val);
                if m.cond == Cond::True {
                    if seen {
                        self.error(
                            d.pos,
                            msg!(
                                b"an unconditional `position` cascades after one under a condition"
                            ),
                        );
                    }
                    continue;
                }
                seen = true;
                let class = match as_word(v) {
                    "static" | "relative" => !out_of_flow(own) && own != P_STICKY,
                    "absolute" | "fixed" => out_of_flow(own),
                    _ => false,
                };
                if !class {
                    self.error(d.pos, msg!(b"`position` under a condition stays within its class: `static` and `relative`, or `absolute` and `fixed`"));
                }
            }
        }
    }

    /// The `direction` a condition gives element `e` itself, when it is
    /// the one that wins the cascade where its condition holds (after
    /// every unconditional `direction`): the condition, and `rtl`. `Err`
    /// when two conditions set it, one to another than its own.
    fn dir_own(&mut self, e: u16) -> Result<Option<(X, bool)>, ()> {
        let mut ms = [Match {
            spec: 0,
            order: 0,
            rule: 0,
            cond: Cond::True,
        }; MAX_MATCH];
        let n = self.matches(e, &mut ms);
        let own = self.els[e as usize].st_rtl;
        let mut got = None;
        let mut twice = false;
        for m in fixed::at(&ms, ..n) {
            let rule = self.rules[m.rule as usize];
            for k in rule.decl..rule.decl + rule.ndecl {
                let d = self.decls[k as usize];
                if *self.bytes(d.prop) != *b"direction" {
                    continue;
                }
                let rtl = *self.bytes(d.val) == *b"rtl";
                match m.cond {
                    // Two that change it: not one condition.
                    Cond::Expr(x) => {
                        twice |= got.is_some_and(|(_, r)| r != own) || got.is_some() && rtl != own;
                        got = Some((x, rtl));
                    }
                    Cond::True => {
                        got = None;
                        twice = false;
                    }
                    Cond::False => {}
                }
            }
        }
        if twice {
            return Err(());
        }
        Ok(got)
    }

    /// Whether any rule sets `direction`: only then may one switch under
    /// a condition (the walk `dir_inherited` takes is spared otherwise).
    pub(super) fn any_dir(&self) -> bool {
        self.decls[..self.ndecl]
            .iter()
            .any(|d| *self.bytes(d.prop) == *b"direction")
    }

    /// A `direction: ltr | rtl` declaration of element `e` under the
    /// condition of `row`: `row` switches it where that condition holds,
    /// when it wins the cascade there (else it never applies).
    pub(super) fn dir_decl(&mut self, e: u16, rtl: bool, row: &mut Row) {
        match self.dir_own(e) {
            Err(()) => {
                let pos = self.els[e as usize].pos;
                self.error(pos, msg!(b"two conditions set this element's `direction`"));
            }
            Ok(Some((x, r))) if row.cond == Some(x) && r == rtl => {
                if self.dir_up(e).is_some() {
                    let pos = self.els[e as usize].pos;
                    self.error(pos, msg!(b"two conditions set this element's `direction`"));
                    return;
                }
                self.dir_row(e, rtl, true, row);
            }
            _ => {}
        }
    }

    /// Whether `e` sets its own `direction` (a declaration, `dir`).
    fn dir_set(&mut self, e: u16) -> bool {
        if self.attr(e, b"dir").is_some() {
            return true;
        }
        let mut ms = [Match {
            spec: 0,
            order: 0,
            rule: 0,
            cond: Cond::True,
        }; MAX_MATCH];
        let n = self.matches(e, &mut ms);
        (*fixed::at(&ms[..], ..n)).iter().any(|m| {
            let rule = self.rules[m.rule as usize];
            (rule.decl..rule.decl + rule.ndecl)
                .any(|k| *self.bytes(self.decls[k as usize].prop) == *b"direction")
        })
    }

    /// The condition element `e` inherits its `direction` under, from the
    /// nearest ancestor that sets it: that ancestor, the condition, and
    /// `rtl`. None when its direction is static.
    pub(super) fn dir_inherited(&mut self, e: u16) -> Option<(u16, X, bool)> {
        if self.dir_set(e) {
            return None;
        }
        self.dir_up(e)
    }

    /// The condition `e`'s parent's `direction` is under, as
    /// `dir_inherited` finds it.
    fn dir_up(&mut self, e: u16) -> Option<(u16, X, bool)> {
        let mut p = self.inh_parent(self.orig(e));
        while p != NO {
            if self.els[p as usize].kind != K_EACH && self.dir_set(p) {
                let (x, rtl) = self.dir_own(p).ok()??;
                return Some((p, x, rtl));
            }
            p = self.inh_parent(p);
        }
        None
    }

    /// The row a `direction` under condition `x` writes on element `e`
    /// (`rtl` or not): its node's direction, and the start side's
    /// alignment; false, with the error where `e` is, when `e` would not
    /// lay out as the reference browser does in both directions, or when the condition
    /// gives it the direction it has anyway. `own`: `e` sets it.
    pub(super) fn dir_row(&mut self, e: u16, rtl: bool, own: bool, row: &mut Row) -> bool {
        let pos = self.els[e as usize].pos;
        if self.els[e as usize].st_rtl == rtl {
            return false;
        }
        if let Err(why) = self.dir_flips(e, own) {
            self.error(pos, why);
            return false;
        }
        row.mask |= M_TEXT;
        row.text |= TX_ALIGN;
        row.text_align = if rtl { TA_END | TA_RTL } else { TA_START };
        true
    }

    fn dir_flips(&mut self, e: u16, own: bool) -> Result<(), &'static [u8]> {
        let el = self.els[e as usize];
        if self.profile.id == profile::PANEL.id {
            return Err(msg!(b"the `panel` profile lays out an element in one direction: `direction` under a condition"));
        }
        if self.orig(e) == self.html || self.orig(e) == self.body {
            return Err(msg!(b"`direction` under a condition on `html` or `body` (the viewport's direction) is not switched by Prism"));
        }
        if !matches!(el.kind, K_BLOCK | K_BOX | K_TEXT) || out_of_flow(el.st_position) {
            return Err(msg!(b"only a block or text in the flow switches its `direction` under a condition in Prism (a flex, grid, table, inline or replaced box, or one out of flow, was laid out for one direction)"));
        }
        if self.dir_own(e).is_err() {
            return Err(msg!(b"two conditions set this element's `direction`"));
        }
        // What was resolved for one direction: its own, and (where the
        // condition is set) what it inherits.
        let mut a = e;
        while a != NO {
            if self.one_way(a) {
                return Err(msg!(b"`text-align`, `text-indent`, a flow-relative property or a scroll container, where `direction` switches under a condition: Prism resolved them for one direction"));
            }
            if !own {
                break;
            }
            a = self.inh_parent(a);
        }
        if el.kind == K_TEXT {
            if !self.text_alone(e)
                || self.attr(e, b"data-text").is_some()
                || self.attr(e, b"data-field").is_some()
            {
                return Err(msg!(b"text with inline elements or bound text, where `direction` switches under a condition: Prism resolves its bidi levels for one direction"));
            }
            if !self.same_order(e) {
                return Err(msg!(b"text whose bidi levels (UAX #9) order it otherwise in the other direction, where `direction` switches under a condition: Prism resolves them for one"));
            }
        }
        Ok(())
    }

    /// Whether `e`'s rules set what the compiler resolves for one
    /// direction.
    fn one_way(&mut self, e: u16) -> bool {
        let mut ms = [Match {
            spec: 0,
            order: 0,
            rule: 0,
            cond: Cond::True,
        }; MAX_MATCH];
        let n = self.matches(e, &mut ms);
        (*fixed::at(&ms[..], ..n)).iter().any(|m| {
            let rule = self.rules[m.rule as usize];
            (rule.decl..rule.decl + rule.ndecl).any(|k| {
                let d = self.decls[k as usize];
                let (p, v) = (self.bytes(d.prop), self.bytes(d.val));
                let has = |b: &[u8], w: &[u8]| b.windows(w.len()).any(|x| x == w);
                matches!(as_word(p), "text-align" | "text-indent")
                    || has(p, b"inline")
                    || has(v, b"inline-")
                    || p.starts_with(b"overflow") && (has(v, b"auto") || has(v, b"scroll"))
            })
        })
    }

    /// Whether text element `e`'s text is in the same visual order with a
    /// left-to-right and a right-to-left base (UAX #9): its levels in the
    /// one are its levels in the other, plus 0 or 2.
    #[inline(never)]
    fn same_order(&mut self, e: u16) -> bool {
        const MAX: usize = 512;
        let mut orig = [0u8; MAX];
        let mut cps = [0u32; MAX];
        let mut n = 0;
        let s = self.bytes(self.els[e as usize].text);
        let (mut i, mut space) = (0, false);
        while i < s.len() {
            let (cp, used) = utf8(fixed::at(s, i..));
            i += used.max(1);
            if matches!(cp, 0x20 | 0x09 | 0x0A | 0x0C | 0x0D) {
                space = n > 0;
                continue;
            }
            if n + 2 > MAX {
                return false;
            }
            if space {
                (*fixed::at_mut(&mut orig[..], n)) = bidi::WS;
                cps[n] = 0x20;
                n += 1;
                space = false;
            }
            (*fixed::at_mut(&mut orig[..], n)) = shape::bidi_class(cp);
            cps[n] = cp;
            n += 1;
        }
        let mut lv = [[0u8; MAX]; 2];
        for (base, out) in lv.iter_mut().enumerate() {
            super::levels::implicit(
                fixed::at(&orig, ..n),
                fixed::at(&cps, ..n),
                base as u8,
                fixed::at_mut(&mut out[..], ..n),
            );
        }
        let shift = match (lv[0].first(), lv[1].first()) {
            (Some(&a), Some(&b)) if n > 0 => b.wrapping_sub(a),
            _ => return true,
        };
        matches!(shift, 0 | 2)
            && (0..n).all(|k| (*fixed::at(&lv[..], 1))[k] == lv[0][k].wrapping_add(shift))
    }
}
