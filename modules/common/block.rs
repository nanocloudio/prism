//! Block layout: normal flow in a block formatting context (CSS 2.1
//! §9.4.1, widths §10.3.3, heights §10.6.3) and the collapsing of vertical
//! margins (§8.3.1).
//!
//! A `Block` node's in-flow children stack down its content box. Each is as
//! wide as the content box less its horizontal margins unless it has a
//! width (clamped by its limits), and as tall as its content unless it has
//! a height. Flex factors, alignment and gaps do not apply.
//!
//! Vertical margins that adjoin collapse into one: the largest positive
//! plus the most negative. Two siblings' facing margins adjoin; a block's
//! top margin adjoins its first in-flow child's when no border or padding
//! separates them, and its bottom margin its last child's when it also has
//! no height (or minimum height) of its own; and an empty box's own top and
//! bottom margins adjoin each other, so margins collapse through it. A box
//! that makes a formatting context of its own (a flex or grid container, a
//! flex or grid item, a box that clips or scrolls, an absolutely positioned
//! box) keeps its children's margins inside it.
//!
//! Floats (CSS 2.2 §9.5) belong to a block formatting context: its root's
//! flow and the flows of the blocks in it that make no context of their
//! own, which are laid out among the floats placed before them, theirs
//! joining them. A float leaves the flow and goes as high as it may, from
//! the current position and no higher than an earlier float, below the
//! floats it clears, then as far left (or right) as earlier floats on that
//! side allow; where it does not fit beside them, below the first that
//! ends. Its margins do not collapse; with no width it shrinks to fit. A
//! block that clears floats (`clear`) has its border edge put below them,
//! and margins do not collapse across that clearance. A box that makes a
//! context of its own, a table or a replaced box keeps its border box off
//! the floats: beside them, narrowed to fit unless it has a width, or below
//! them. A context's root holds its floats; `body`'s are `html`'s. The
//! compiler admits floats where no text would wrap around one.

use super::super::document::{AR_BORDER_BOX, AR_CONTENT, CL_LEFT, CL_RIGHT, FL_LEFT};
use super::super::draw::{fixed::at, Rect};
use super::{cross_place, Align, Kind, TextAlign, Tree, ARMED, DIR_RTL, MAX_FLEX, NONE};

/// Floats one formatting context places; past that, a float sits where the
/// flow is (the compiler refuses more).
const MAX_FLOATS: usize = super::super::tier::ACTIVE.max_floats;

/// The floats placed so far in a block formatting context: their margin
/// boxes (x0, y0, x1, y1) and sides, in the frame of the context's root's
/// content box.
#[derive(Clone, Copy)]
pub(super) struct Floats {
    r: [(i32, i32, i32, i32, u8); MAX_FLOATS],
    n: usize,
}

/// A block of text beside floats (`Tree::wraps`): its node, the content
/// width its lines are laid at, and the floats of its formatting context
/// with its content box's corner in their frame. Its lines go in the
/// bands the floats leave (`inline::Breaker::band`). Not on a panel.
#[cfg(not(feature = "panel"))]
#[derive(Clone, Copy)]
pub(super) struct Wrap {
    pub node: u16,
    pub w: i32,
    pub ox: i32,
    pub oy: i32,
    pub fl: Floats,
}

#[cfg(not(feature = "panel"))]
pub(super) const WRAP0: Wrap = Wrap {
    node: NONE,
    w: 0,
    ox: 0,
    oy: 0,
    fl: Floats::NONE,
};

/// A block formatting context's floats as its flow places them, and the
/// block whose place in it `place_block` wants: when the flow reaches it,
/// how many floats there were and its content box's corner in their frame.
struct Ctx {
    fl: Floats,
    want: usize,
    got: Option<(usize, i32, i32)>,
}

impl Floats {
    const NONE: Floats = Floats {
        r: [(0, 0, 0, 0, 0); MAX_FLOATS],
        n: 0,
    };

    /// What floats leave of `[l, r)` across `[y, y + h)`: the band's
    /// edges, the first float bottom below `y` there (`i32::MAX` if none),
    /// and whether any float is beside it. A float with an empty margin
    /// box is not, as in the reference browser.
    pub(super) fn band(&self, y: i32, h: i32, l: i32, r: i32) -> (i32, i32, i32, bool) {
        let (mut left, mut right, mut next) = (l, r, i32::MAX);
        for f in at(&self.r, ..self.n) {
            if f.0 < f.2 && f.1 < f.3 && f.1 < y + h.max(1) && f.3 > y {
                if f.4 == FL_LEFT {
                    left = left.max(f.2);
                } else {
                    right = right.min(f.0);
                }
                next = next.min(f.3);
            }
        }
        (left, right, next, next != i32::MAX)
    }

    /// Where a float `ow` x `oh` (its margin box) on `side` goes in a
    /// containing block across `[l, r)`, no higher than `y`: its margin
    /// box's corner. It fits where the band the floats leave of `[l, r)`
    /// is as wide, or where no float narrows `[l, r)` at all: floats
    /// outside the containing block do not count, on either side
    /// (the reference engine's `CanPlaceFloat` and `GetFlowArea`; the reference browser fails
    /// WPT `floats-rule3-outside-*-002` and `floats-rule7-outside-*` so).
    fn place(&mut self, side: u8, ow: i32, oh: i32, y: i32, l: i32, r: i32) -> (i32, i32) {
        // No higher than an earlier float's top.
        let mut y = at(&self.r, ..self.n).iter().fold(y, |y, f| y.max(f.1));
        loop {
            let (left, right, next, _) = self.band(y, oh, l, r);
            if right - left >= ow || (left == l && right == r) {
                let x = if side == FL_LEFT { left } else { right - ow };
                if self.n < MAX_FLOATS {
                    self.r[self.n] = (x, y, x + ow, y + oh, side);
                    self.n += 1;
                }
                return (x, y);
            }
            y = next;
        }
    }

    /// The bottom of the floats on the sides `clear` names (CL_*), or of
    /// all of them with `all`.
    fn bottom(&self, clear: u8, all: bool) -> i32 {
        let mut b = i32::MIN;
        for f in at(&self.r, ..self.n) {
            let side = if f.4 == FL_LEFT { CL_LEFT } else { CL_RIGHT };
            if all || clear & side != 0 {
                b = b.max(f.3);
            }
        }
        b
    }
}

/// A set of adjoining margins: the largest positive and the most negative,
/// fx. Collapsed, they are one margin of their sum.
#[derive(Clone, Copy)]
pub(super) struct Margins {
    pos: i32,
    neg: i32,
}

impl Margins {
    const NONE: Margins = Margins { pos: 0, neg: 0 };

    fn with(self, m: i32) -> Margins {
        Margins {
            pos: self.pos.max(m),
            neg: self.neg.min(m),
        }
    }

    fn and(self, o: Margins) -> Margins {
        Margins {
            pos: self.pos.max(o.pos),
            neg: self.neg.min(o.neg),
        }
    }

    pub(super) fn value(self) -> i32 {
        self.pos + self.neg
    }
}

/// One child's place in a block: its id and border box, relative to the
/// block's content box.
pub(super) type Placed = (u16, Rect);

impl Tree {
    /// Whether node `i` is laid out in its parent's block formatting
    /// context: its parent is a block (the root's is: the context is the
    /// document's).
    fn in_block(&self, i: usize) -> bool {
        let p = self.nodes[i].parent;
        p == NONE || self.nodes[p as usize].kind == Kind::Block
    }

    /// Whether node `i` lays out no block flow its parent's floats enter
    /// (CSS 2.2 §9.4.1): it is not a block, or it makes a formatting
    /// context of its own (it clips or scrolls, is `flow-root`, floats, is
    /// out of flow, or is a flex, grid or table item).
    pub(super) fn own_context(&self, i: usize) -> bool {
        let n = &self.nodes[i];
        n.kind != Kind::Block
            || n.clip
            || n.scroll_key != 0
            || n.contain
            || n.position.out_of_flow()
            || !self.in_block(i)
            || self.floats(i)
    }

    /// Whether node `i`, in a block's flow, keeps its border box off the
    /// floats beside it (CSS 2.2 §9.5): a formatting context's root, a
    /// table or a replaced box, not a block of text or an empty box.
    pub(super) fn avoids(&self, i: usize) -> bool {
        let n = &self.nodes[i];
        self.own_context(i)
            && (!matches!(n.kind, Kind::Text | Kind::Box)
                || n.clip
                || n.scroll_key != 0
                || n.contain)
    }

    /// Whether block `i`'s margin on its top (or bottom) side adjoins its
    /// children's: it makes no formatting context of its own, nothing
    /// separates them, and at the bottom it has no height of its own.
    fn adjoins(&self, i: usize, top: bool) -> bool {
        if self.own_context(i) {
            return false;
        }
        let n = &self.nodes[i];
        let x = self.ext_of(i);
        let side = if top { 0 } else { 2 };
        if x.border[side] + x.pad[side] != 0 {
            return false;
        }
        // A minimum or maximum height that changes the content's is the
        // parent's to see (`block_h`); the root's, its own. A height its
        // ratio gives keeps them (`ratio_h`).
        top || (n.size.of(0).is_none() && n.cell_h == 0 && (i != 0 || x.min_main.of(0).is_none()))
    }

    /// Child `ci`'s border-box height at border-box width `cw`: its own,
    /// else its content's, within its limits; and whether the limits
    /// changed its content's, which keeps the margins inside it from
    /// collapsing through its bottom (as the reference browser does: CSS 2.1 §8.3.1
    /// names only `height`).
    /// `raw`, when given, is its content's (with its padding and borders).
    fn block_h(&self, ci: usize, cw: i32, raw: Option<i32>) -> (i32, bool) {
        let x = self.ext_of(ci);
        let (_, bh) = self.box_extra(ci);
        let own = self.nodes[ci].size.fixed().map(|v| bh.of(v));
        let n = &self.nodes[ci];
        // An image's height follows its width by its ratio.
        let ratio = (n.kind == Kind::Image && n.nat_w > 0).then(|| {
            let (bw, _) = self.box_extra(ci);
            ((cw - bw.floor).max(0) as i64 * n.nat_h as i64)
                .checked_div(n.nat_w as i64)
                .unwrap_or(0) as i32
                + bh.floor
        });
        let raw = own
            .or(raw.map(|r| self.ratio_h(ci, cw, r)))
            .or(ratio)
            .unwrap_or_else(|| self.hfw(ci, cw));
        let mut h = raw
            .min(x.max_main.fixed().map_or(i32::MAX, |v| bh.of(v)))
            .max(x.min_main.fixed().map_or(0, |v| bh.of(v)))
            .max(bh.of(0));
        // No table is shorter than its rows (CSS 2.1 §17.5.3).
        if n.kind == Kind::Table
            && own.is_some()
            && super::super::tier::ACTIVE.has(super::super::profile::CAP_TABLES)
        {
            h = h.max(self.hfw(ci, cw));
        }
        (h, own.is_none() && h != raw)
    }

    /// Box `i`'s border-box height at border-box width `w` where its
    /// `aspect-ratio` gives it (no height of its own; CSS Sizing 4 §5),
    /// from its content's, `h`: the ratio's, rounded to the nearest app
    /// unit and then fx, or no less than the content's where the automatic
    /// minimum applies (`AR_CONTENT`, §5.2). The compiler sets the ratio in
    /// the grid fields, which no box but a grid reads
    /// (`document::AR_BORDER_BOX`).
    pub(super) fn ratio_h(&self, i: usize, w: i32, h: i32) -> i32 {
        let n = &self.nodes[i];
        if n.cell_h == 0 || n.kind == Kind::Grid {
            return h;
        }
        let e = self.ext_of(i).inner();
        let (ew, eh) = if n.cell_extra & AR_BORDER_BOX != 0 {
            (0, 0)
        } else {
            (e[1] + e[3], e[0] + e[2])
        };
        // In app units, as the reference browser rounds it:
        // a 64th is 15/16 of one.
        let p = n.min_cell as i64;
        let au = ((w - ew).max(0) as i64 * 15 + 8) / 16;
        let r = (au * n.cell_h as i64 * 2 + p)
            .checked_div(2 * p)
            .unwrap_or(0);
        let r = ((r * 32 + 15) / 30) as i32 + eh;
        let r = r.max(e[0] + e[2]);
        if n.cell_extra & AR_CONTENT != 0 {
            r.max(h)
        } else {
            r
        }
    }

    /// Whether box `i` clears floats before it in its context, so has
    /// clearance (taken as whenever there are any): its margins then do
    /// not collapse through it, nor with its parent's bottom margin (CSS
    /// 2.2 §8.3.1).
    fn cleared(&self, i: usize) -> bool {
        if self.ext_of(i).clear == 0 {
            return false;
        }
        let mut r = self.nodes[i].parent as usize;
        while r != 0 && !self.own_context(r) {
            r = self.nodes[r].parent as usize;
        }
        (r + 1..i).any(|j| self.floats(j))
    }

    /// Whether margins collapse through in-flow node `i` of a block: it is
    /// empty, with no height, padding or borders, and makes no formatting
    /// context.
    fn through(&self, i: usize) -> bool {
        !self.cleared(i) && self.empty(i)
    }

    /// Whether block `i` has no height of its own nor content that is not
    /// empty, clearance aside.
    fn empty(&self, i: usize) -> bool {
        let n = &self.nodes[i];
        let x = self.ext_of(i);
        if x.border[0] + x.pad[0] + x.border[2] + x.pad[2] != 0
            || n.cell_h != 0
            || n.size.of(0).is_some_and(|v| v > 0)
            || x.min_main.of(0).is_some_and(|v| v > 0)
        {
            return false;
        }
        if n.clip || n.scroll_key != 0 || n.contain {
            return false;
        }
        match n.kind {
            Kind::Box => true,
            Kind::Text => n.nitems == 0,
            Kind::Block => {
                let mut c = n.first;
                while c != NONE {
                    let ci = c as usize;
                    c = self.nodes[ci].next;
                    if self.in_flow(ci) && !self.through(ci) {
                        return false;
                    }
                }
                true
            }
            _ => false,
        }
    }

    /// The margins that adjoin node `i`'s top margin from inside it: its
    /// own, and its first children's while they adjoin.
    pub(super) fn top_margins(&self, i: usize) -> Margins {
        let mut s = Margins::NONE.with(self.ext_of(i).margin[0]);
        if self.adjoins(i, true) {
            let mut c = self.nodes[i].first;
            while c != NONE {
                let ci = c as usize;
                c = self.nodes[ci].next;
                if !self.in_flow(ci) {
                    continue;
                }
                // A child with clearance: its margin is its own.
                if self.sep.iter().any(|s| s.get() as usize == ci) {
                    break;
                }
                s = s.and(self.top_margins(ci));
                if !self.through(ci) {
                    break;
                }
                s = s.and(self.bottom_margins(ci));
            }
        }
        s
    }

    /// The margins that adjoin node `i`'s bottom margin from inside it: its
    /// own, and its last children's while they adjoin.
    pub(super) fn bottom_margins(&self, i: usize) -> Margins {
        let mut s = Margins::NONE.with(self.ext_of(i).margin[2]);
        if self.adjoins(i, false) {
            let mut tail = Margins::NONE;
            let mut c = self.nodes[i].first;
            while c != NONE {
                let ci = c as usize;
                c = self.nodes[ci].next;
                if !self.in_flow(ci) {
                    continue;
                }
                tail = if self.through(ci) {
                    tail.and(self.top_margins(ci)).and(self.bottom_margins(ci))
                } else if self.empty(ci) {
                    Margins::NONE
                } else {
                    self.bottom_margins(ci)
                };
            }
            s = s.and(tail);
        }
        s
    }

    /// Lay block `i`'s in-flow children down a content box `w` wide: their
    /// border boxes relative to it (into `out`, when given; as many as it
    /// holds) and the content height. Margins that adjoin the block's own
    /// are not in it: they collapse outside. Its flow's floats are its own.
    pub(super) fn block_flow(
        &self,
        i: usize,
        w: i32,
        out: Option<&mut [Placed; MAX_FLEX]>,
    ) -> (i32, usize) {
        let mut cx = Ctx {
            fl: Floats::NONE,
            want: NONE as usize,
            got: None,
        };
        self.flow(i, w, out, &mut cx, 0, 0)
    }

    /// `block_flow` among the floats of a formatting context, `cx`, block
    /// `i`'s content box at (`ox`, `oy`) in their frame. A block in the
    /// flow that makes no context of its own is laid out in it, its floats
    /// joining the context's (CSS 2.2 §9.5).
    fn flow(
        &self,
        i: usize,
        w: i32,
        mut out: Option<&mut [Placed; MAX_FLEX]>,
        cx: &mut Ctx,
        ox: i32,
        oy: i32,
    ) -> (i32, usize) {
        let mut absorbing = self.adjoins(i, true);
        let rtl = self.nodes[i].dir & DIR_RTL != 0;
        let mut set = Margins::NONE;
        let mut y = 0i32;
        let mut count = 0usize;
        let mut c = self.nodes[i].first;
        while c != NONE {
            let ci = c as usize;
            c = self.nodes[ci].next;
            let ch = &self.nodes[ci];
            let x = self.ext_of(ci);
            let m = x.margin;
            let (bw, _) = self.box_extra(ci);
            if !ch.hidden && self.floats(ci) {
                // Out of the flow: as high as it may go from here, below
                // the floats it clears; as wide as it says, else shrunk to
                // fit its content (CSS 2.2 §10.3.5).
                let fit = if x.cross.of(w).is_none() {
                    self.fit_w(ci, w - m[3] - m[1])
                } else {
                    0
                };
                let mut cw = cross_place(Align::Start, &x, bw, fit, 0, w, 0, 0, true).1;
                // No table is narrower than its columns' least widths.
                if ch.kind == Kind::Table
                    && super::super::tier::ACTIVE.has(super::super::profile::CAP_TABLES)
                {
                    cw = cw.max(self.min_w(ci));
                }
                let h = self.block_h(ci, cw, None).0;
                let at = if absorbing { 0 } else { set.value() };
                let top = (oy + y + at).max(cx.fl.bottom(x.clear, false));
                let (ow, oh) = (cw + m[3] + m[1], h + m[0] + m[2]);
                let (fx, fy) = cx.fl.place(x.float, ow, oh, top, ox, ox + w);
                let r = Rect {
                    x: fx - ox + m[3],
                    y: fy - oy + m[0],
                    w: cw,
                    h,
                };
                put(&mut out, &mut count, ci, r);
                continue;
            }
            if !self.in_flow(ci) {
                if !ch.hidden && ch.position.out_of_flow() {
                    // Positioned: its static position's top (CSS 2.1
                    // §10.6.4), where the flow has reached, for
                    // `place_absolute`; an inline-level box's left, an
                    // empty line's there, beside the floats and aligned by
                    // `text-align` (§10.3.7, as the reference browser).
                    let at = if absorbing { 0 } else { set.value() };
                    let mut sx = 0;
                    if ch.static_inline {
                        let (l, r, _, _) = cx.fl.band(oy + y + at, 0, ox, ox + w);
                        // An empty line is a last line (`text-align-last`).
                        #[cfg(not(feature = "panel"))]
                        let ta = match self.nodes[i].align_last {
                            0 => self.nodes[i].text_align,
                            2 => TextAlign::Center,
                            3 => TextAlign::End,
                            _ => TextAlign::Start,
                        };
                        #[cfg(feature = "panel")]
                        let ta = self.nodes[i].text_align;
                        sx = match ta {
                            TextAlign::Center => l + (r - l) / 2,
                            TextAlign::End => r,
                            _ => l,
                        } - ox;
                    }
                    let r = Rect {
                        x: sx,
                        y: y + at,
                        w: 0,
                        h: 0,
                    };
                    put(&mut out, &mut count, ci, r);
                }
                continue;
            }
            // Across: within the content box less `s` and `e` (what floats
            // take from it beside a box that avoids them).
            let across = |s: i32, e: i32| {
                let (ms, me) = (m[3] + s, m[1] + e);
                let (mut off, mut cw) =
                    cross_place(Align::Stretch, &x, bw, ch.nat_w, 0, w, ms, me, true);
                // An image is not stretched: its width is a replaced box's
                // (CSS 2.1 §10.3.2, `replaced`).
                if ch.kind == Kind::Image && ch.nat_w > 0 {
                    cw = self.replaced(ci, Some(w - ms - me)).0;
                    off = ms;
                }
                // A table with no width shrinks to fit (CSS 2.1 §17.5.2),
                // within its limits; none is narrower than its columns'
                // least widths (the reference browser).
                if ch.kind == Kind::Table
                    && super::super::tier::ACTIVE.has(super::super::profile::CAP_TABLES)
                {
                    let e = x.inner();
                    if x.cross.fixed().is_none() && !x.cross.is_pct() {
                        let room = w - ms - me - e[1] - e[3];
                        let fit = self.table_grid(ci, Some(room), true).1 + e[1] + e[3];
                        cw = cross_place(Align::Start, &x, bw, fit, 0, w, ms, me, true).1;
                    }
                    cw = cw.max(self.min_w(ci));
                }
                // Auto margins across take what the width leaves (CSS 2.1
                // §10.3.3): both, half each; one, all of it. Else the
                // margin at the end is ignored: the right one, the left in
                // a right-to-left block, which may then be negative.
                let free = w - ms - me - cw;
                match x.margin_auto & 0b1010 {
                    _ if free <= 0 && rtl => off += free,
                    _ if free <= 0 => {}
                    0b1010 => off += free / 2,
                    0b1000 => off += free,
                    0 if rtl => off += free,
                    _ => {}
                }
                (off, cw)
            };
            let (mut off, mut cw) = across(0, 0);
            // A block in this flow: its floats are the flow's.
            let shares = !self.own_context(ci);
            let top = self.top_margins(ci);
            if self.through(ci) {
                // Its margins join the set; it sits where they would put
                // the next box's border edge.
                let at = if absorbing { 0 } else { set.and(top).value() };
                if shares {
                    self.nest(ci, cw, cx, ox + off, oy + y + at);
                }
                let r = Rect {
                    x: off,
                    y: y + at,
                    w: cw,
                    h: 0,
                };
                put(&mut out, &mut count, ci, r);
                set = set.and(top).and(self.bottom_margins(ci));
                continue;
            }
            // Whether its margin collapsed with its parent's, which
            // clearance would undo (`Tree::sep`).
            let held_up = absorbing && top.pos - top.neg != 0;
            let mut at = if absorbing {
                absorbing = false;
                0
            } else {
                set.and(top).value()
            };
            let at0 = at;
            // Clearance: its border edge below the floats it clears.
            if x.clear != 0 {
                let floor = cx.fl.bottom(x.clear, false) - oy;
                if floor > y + at {
                    at = floor - y;
                }
            }
            let (h, held) = if shares {
                let raw = self.nest(ci, cw, cx, ox + off, oy + y + at);
                self.block_h(ci, cw, Some(raw))
            } else if !self.avoids(ci) {
                // A block of text: its lines beside the floats.
                #[cfg(not(feature = "panel"))]
                if ch.kind == Kind::Text {
                    let e = x.inner();
                    let at = (ox + off + e[3], oy + y + at + e[0]);
                    self.wrap(ci, cw - e[1] - e[3], at, &cx.fl);
                }
                self.block_h(ci, cw, None)
            } else {
                // A formatting context's root, a table or a replaced box:
                // its border box beside the floats, not over them, or
                // below them (CSS 2.2 §9.5). Its margins may lie over
                // them, as in the reference browser; it narrows to fit unless sized.
                let (mut t, mut hh) = (oy + y + at, 0);
                loop {
                    let (a, b, next, any) = cx.fl.band(t, hh, ox, ox + w);
                    let (s, e) = if any {
                        (
                            ((a - ox).max(m[3]) - m[3]).max(0),
                            ((ox + w - b).max(m[1]) - m[1]).max(0),
                        )
                    } else {
                        (0, 0)
                    };
                    (off, cw) = across(s, e);
                    let h = self.block_h(ci, cw, None);
                    let fits = !any || (ox + off >= a && ox + off + cw <= b);
                    if !fits && next != i32::MAX {
                        (t, hh) = (next, 0);
                    } else if !fits || h.0 <= hh {
                        at = t - oy - y;
                        break h;
                    } else {
                        hh = h.0;
                    }
                }
            };
            if held_up && at != at0 {
                if let Some(s) = self.sep.iter().find(|s| s.get() == ARMED) {
                    s.set(ci as u16);
                }
            }
            let r = Rect {
                x: off,
                y: y + at,
                w: cw,
                h,
            };
            put(&mut out, &mut count, ci, r);
            y += at + h;
            set = if held {
                Margins::NONE.with(m[2])
            } else {
                self.bottom_margins(ci)
            };
            // An empty box with clearance: its margins collapse together
            // from its top margin's edge, the result its parent's
            // (CSS 2.2 §8.3.1; as the reference browser).
            if h == 0 && at != at0 && self.cleared(ci) {
                y += top.and(set).value() - top.value();
                set = Margins::NONE;
            }
        }
        // The last margins are inside unless they adjoin the block's own.
        // A box whose `aspect-ratio` sets its height keeps neither them
        // nor its floats in the content height its ratio's is weighed
        // against (as the reference browser finalises a block's size).
        let ratio = self.nodes[i].cell_h != 0;
        let h = if absorbing || self.adjoins(i, false) || ratio {
            y
        } else {
            y + set.value()
        };
        // A formatting context's root holds its floats (but `body`: the
        // root element, `html`, does).
        let h = if i != 0 && self.own_context(i) && !ratio {
            h.max(cx.fl.bottom(0, true) - oy)
        } else {
            h
        };
        (h.max(0), count)
    }

    /// Record block of text `i`, its content box `w` wide at `at` in the
    /// frame of floats `fl`, as beside them (`Wrap`) where one reaches
    /// below its top; else as not.
    #[cfg(not(feature = "panel"))]
    fn wrap(&self, i: usize, w: i32, (ox, oy): (i32, i32), fl: &Floats) {
        let beside = fl.r.iter().take(fl.n).any(|f| f.3 > oy);
        let v = Wrap {
            node: i as u16,
            w,
            ox,
            oy,
            fl: *fl,
        };
        let mut free = None;
        for c in &self.wraps {
            let node = c.get().node;
            if node == i as u16 {
                c.set(if beside { v } else { WRAP0 });
                return;
            }
            if node == NONE && free.is_none() {
                free = Some(c);
            }
        }
        if let Some(c) = free.filter(|_| beside) {
            c.set(v);
        }
    }

    /// Lay out block `ci`, `cw` wide (border box), in the flow `cx` with
    /// its border box's corner at (`ox`, `oy`): its content's height, with
    /// its padding and borders.
    fn nest(&self, ci: usize, cw: i32, cx: &mut Ctx, ox: i32, oy: i32) -> i32 {
        let e = self.ext_of(ci).inner();
        let (ox, oy) = (ox + e[3], oy + e[0]);
        if ci == cx.want {
            cx.got = Some((cx.fl.n, ox, oy));
        }
        self.flow(ci, (cw - e[1] - e[3]).max(0), None, cx, ox, oy).0 + e[0] + e[2]
    }

    /// Place block `i`'s children. Returns the extent of its content.
    pub(super) fn place_block(&mut self, i: usize) -> i32 {
        let content = self.content_box(i);
        let clip = self.child_clip(i);
        let mut placed = [(0u16, Rect::ZERO); MAX_FLEX];
        let mut cx = Ctx {
            fl: Floats::NONE,
            want: i,
            got: None,
        };
        let (mut ox, mut oy) = (0, 0);
        // A block in its parent's flow: the floats of its formatting
        // context when the flow reaches it, and where it is among them.
        let mut r = i;
        while !self.own_context(r) && r != 0 {
            r = self.nodes[r].parent as usize;
        }
        if r != i && (r + 1..i).any(|j| self.floats(j)) {
            self.flow(r, self.content_box(r).w, None, &mut cx, 0, 0);
            if let Some((n, x, y)) = cx.got {
                cx.fl.n = n;
                (ox, oy) = (x, y);
            } else {
                cx.fl.n = 0;
            }
        }
        cx.want = NONE as usize;
        let (h, n) = self.flow(i, content.w, Some(&mut placed), &mut cx, ox, oy);
        if n > MAX_FLEX {
            self.overflowed = true;
        }
        for &(id, r) in placed.iter().take(n.min(MAX_FLEX)) {
            let rect = Rect {
                x: content.x + r.x,
                y: content.y + r.y,
                w: r.w,
                h: r.h,
            };
            self.set_child(id as usize, rect, clip);
        }
        h
    }
}

/// Child `ci`'s border box `r` into `out`, when given, as its `count`th.
fn put(out: &mut Option<&mut [Placed; MAX_FLEX]>, count: &mut usize, ci: usize, r: Rect) {
    if let Some(o) = out.as_deref_mut() {
        if *count < o.len() {
            o[*count] = (ci as u16, r);
        }
    }
    *count += 1;
}
