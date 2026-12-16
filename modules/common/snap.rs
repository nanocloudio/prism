//! Scroll snapping (CSS Scroll Snap 1), as the reference browser does it.
//!
//! A scroll container (or the viewport) with `scroll-snap-type` on an axis
//! (`VP_SNAP_X`, `VP_SNAP_Y` in its `overflow` bits) has snap positions on
//! it: one for each snap area whose nearest scroll container it is, at the
//! offset that aligns the area (its border box grown by `scroll-margin`)
//! with the snapport (the padding box shrunk by `scroll-padding`) by the
//! area's `scroll-snap-align` on that axis, clamped to the offsets the
//! container has (§6.2). The axes snap apart.
//!
//! - **After layout** (§5.4, re-snapping): each snapping container moves to
//!   its snap position nearest the offset it has. The reference browser does this after
//!   the first layout too, so a container starts snapped.
//! - **After a wheel or a drag's end** (§6.2's intended direction and end):
//!   the nearest snap position to where the scroll ended that lies past
//!   where it began, in its direction; with none that way, the nearest.
//!   While a drag holds, nothing snaps.
//! - **`proximity`**: a snap position counts only within 0.3 of the
//!   snapport's size on that axis, inclusive (measured in the reference browser:
//!   30 px snaps in a 100 px port, 31 does not); `mandatory` always snaps.
//!
//! Scroll positions bound to the model (`Bindings`) and scroll anchoring
//! (`Anchors`) are here too.
//!
//! All under the capability `snap`: an image that snaps needs it
//! (`profile::CAP_SNAP`); one that only names an anchor or a scroll
//! behaviour does not.

use super::super::document::{
    SF_NO_ANCHOR, SF_SMOOTH, SNAP_CENTER, SNAP_END, SNAP_NONE, SNAP_START, VP_SNAP_PROX, VP_SNAP_X,
    VP_SNAP_Y,
};
use super::super::draw::{Arr, FX};
use super::{Scrolls, Tree, NONE, NO_EXT, NO_X, NO_Y, ROOT_SCROLL};

/// Distinct snap records (`Tree::snap_entry`) a tree holds.
pub const MAX_SNAPS: usize = 16;

/// A snap area's `scroll-snap-align` (across in bits 0-1, down in 2-3)
/// and `scroll-margin`, and a container's `scroll-padding` (top, right,
/// bottom, left, fx).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Snap {
    pub align: u8,
    /// `SF_NO_ANCHOR`, `SF_SMOOTH`.
    pub flags: u8,
    pub pad: [i32; 4],
    pub margin: [i32; 4],
}

pub const SNAP0: Snap = Snap {
    align: SNAP_NONE,
    flags: 0,
    pad: [0; 4],
    margin: [0; 4],
};

/// The scroll a wheel or drag made, for the snap after it: the
/// container's key, the offsets it began at, and whether a drag still
/// holds it.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Intent {
    pub key: u32,
    pub from: (i32, i32),
    pub hold: bool,
}

impl Tree {
    /// The entry (1 + its index) of snap record `s`, added unless the tree
    /// has it; 0 when the tree's are full (it is then overflowed).
    pub fn snap_entry(&mut self, s: Snap) -> u8 {
        if s == SNAP0 {
            return 0;
        }
        if let Some(k) = self.snaps[..self.nsnaps].iter().position(|h| *h == s) {
            return k as u8 + 1;
        }
        if self.nsnaps >= MAX_SNAPS {
            self.overflowed = true;
            return 0;
        }
        self.snaps[self.nsnaps] = s;
        self.nsnaps += 1;
        self.nsnaps as u8
    }

    fn snap_of(&self, i: usize) -> Snap {
        let e = self.nodes[i].ext;
        if e == NO_EXT {
            return SNAP0;
        }
        match self.exts[e as usize].snap as usize {
            0 => SNAP0,
            k => self.snaps[(k - 1).min(MAX_SNAPS - 1)],
        }
    }

    /// Snap every snapping container and the viewport, after a layout
    /// placed them (`intent`: the input that scrolled one). Returns
    /// whether an offset moved; the tree must then be placed again.
    pub(super) fn snap_all(&mut self, intent: Intent) -> bool {
        let mut moved = false;
        for c in 0..self.len {
            let n = self.nodes[c];
            if n.hidden
                || n.scroll_key == 0
                || n.overflow & (VP_SNAP_X | VP_SNAP_Y) == 0
                || (intent.hold && intent.key == n.scroll_key)
            {
                continue;
            }
            let at = (n.scroll_x, n.scroll);
            let to = self.snap_point(c, at, intent_for(intent, n.scroll_key));
            if to != at {
                let nn = &mut self.nodes[c];
                (nn.scroll_x, nn.scroll) = to;
                moved = true;
            }
        }
        if self.vp_flags & (VP_SNAP_X | VP_SNAP_Y) != 0
            && !(intent.hold && intent.key == ROOT_SCROLL)
        {
            let at = (self.vp_x, self.vp_y);
            let to = self.snap_point(NONE as usize, at, intent_for(intent, ROOT_SCROLL));
            if to != at {
                (self.vp_x, self.vp_y) = to;
                moved = true;
            }
        }
        moved
    }

    /// Where container `c` (`NONE`: the viewport), now at `at`, snaps:
    /// on each axis it snaps, the nearest snap position to `at`, past
    /// `from` in the scroll's direction when an input scrolled it.
    fn snap_point(&self, c: usize, at: (i32, i32), from: Option<(i32, i32)>) -> (i32, i32) {
        let vp = c == NONE as usize;
        // Right to left, `start` and `end` across are the right and left.
        // The viewport's is the root's (`place`).
        let rtl = self.nodes[if vp { 0 } else { c }].dir & super::DIR_RTL != 0;
        let (flags, port, max, pad, first, end) = if vp {
            (
                self.vp_flags,
                self.vp,
                (self.vp_max_x, self.vp_max_y),
                [0; 4],
                0,
                self.len,
            )
        } else {
            let n = &self.nodes[c];
            (
                n.overflow,
                self.padding_box(c),
                (n.scroll_max_x, n.scroll_max),
                self.snap_of(c).pad,
                c + 1,
                self.subtree_end(c),
            )
        };
        // The snapport, in the coordinates the boxes are placed in.
        let (x0, y0) = (port.x + pad[3], port.y + pad[0]);
        let (w, h) = (
            (port.w - pad[1] - pad[3]).max(0),
            (port.h - pad[0] - pad[2]).max(0),
        );
        // Best on each axis: (distance, offset), and the same past `from`.
        let mut best = Arr([(i32::MAX, 0); 2]);
        let mut ahead = [(i32::MAX, 0); 2];
        let mut j = first;
        while j < end {
            let n = &self.nodes[j];
            if n.hidden || n.position == super::Position::Fixed {
                j = self.subtree_end(j);
                continue;
            }
            let s = self.snap_of(j);
            if s.align != SNAP_NONE {
                let m = s.margin;
                let r = n.rect;
                let area = [
                    (r.x - m[3], r.w + m[1] + m[3], x0, w, at.0, max.0),
                    (r.y - m[0], r.h + m[0] + m[2], y0, h, at.1, max.1),
                ];
                for (k, &(a0, alen, p0, plen, cur, top)) in area.iter().enumerate() {
                    let on = if k == 0 { VP_SNAP_X } else { VP_SNAP_Y };
                    if flags & on == 0 {
                        continue;
                    }
                    let mut a = s.align >> (2 * k) & 3;
                    if rtl && k == 0 && matches!(a, SNAP_START | SNAP_END) {
                        a ^= SNAP_START ^ SNAP_END;
                    }
                    let off = match a {
                        SNAP_NONE => continue,
                        SNAP_END => a0 + alen - (p0 + plen),
                        SNAP_CENTER => a0 + alen / 2 - (p0 + plen / 2),
                        _ => a0 - p0,
                    };
                    let pos = super::span(off.saturating_add(cur), top);
                    let d = (pos - cur).abs();
                    if d < best[k].0 {
                        best[k] = (d, pos);
                    }
                    if let Some(f) = from {
                        let start = if k == 0 { f.0 } else { f.1 };
                        let ahead_of = (pos - start).signum() == (cur - start).signum();
                        if cur != start && pos != start && ahead_of && d < ahead[k].0 {
                            ahead[k] = (d, pos);
                        }
                    }
                }
            }
            // A nested scroll container is a snap area here, but what it
            // holds snaps in it.
            j = if n.scroll_key != 0 {
                self.subtree_end(j)
            } else {
                j + 1
            };
        }
        let mut out = at;
        for k in 0..2 {
            let pick = if ahead[k].0 != i32::MAX {
                ahead[k]
            } else {
                best[k]
            };
            if pick.0 == i32::MAX {
                continue;
            }
            let size = if k == 0 { w } else { h };
            // Proximity: within 3/10 of the snapport, inclusive.
            if flags & VP_SNAP_PROX != 0 && pick.0 as i64 * 10 > size as i64 * 3 {
                continue;
            }
            if k == 0 {
                out.0 = pick.1;
            } else {
                out.1 = pick.1;
            }
        }
        out
    }
}

/// Where the input that scrolled container `key` began, if one did (a
/// drag that still holds it snaps nothing: `snap_all`).
fn intent_for(i: Intent, key: u32) -> Option<(i32, i32)> {
    (i.key == key && !i.hold).then_some(i.from)
}

// --- Scroll positions and the model --------------------------------

/// Scroll offsets bound to the model by `data-scroll` names (a container's
/// scroll key is the FNV-1a of its name, as a model key is): a model int
/// of that name, in CSS px, sets the container's offset down (across, for
/// one that scrolls only across) when the model's value changes; and each
/// container's offsets, when they change, are said to the application as
/// `scroll.at` (`model.rs`), so it can keep them. A value never sent (0)
/// sets nothing. In a `scroll-behavior: smooth` container a later value
/// glides there on the document timeline (`Glide`).
#[derive(Clone, Copy, Default)]
pub struct Bindings {
    keys: Arr<u32, MAX_BOUND>,
    /// The model's value last applied, and the offsets last said (px).
    model: Arr<i32, MAX_BOUND>,
    said: Arr<(i32, i32), MAX_BOUND>,
    glide: Arr<Glide, MAX_BOUND>,
    len: usize,
}

/// A smooth scroll (CSSOM View §13.1, `scroll-behavior: smooth`) as
/// The reference browser animates one: a unit mass on a spring of constant 250,
/// critically damped, from the offset (fx) and velocity (fx/s) it had
/// when it began (`t0`, µs on the document timeline) to `to`; stepped by
/// RK4 at 120 Hz and read between steps linearly (`AxisPhysicsModel`,
/// `AxisPhysicsMSDModel`).
/// It ends within a CSS pixel of `to`, slower than 2 px/s, there; an
/// offset that moved otherwise (a wheel, a drag) ends it where it is.
#[derive(Clone, Copy, Default)]
struct Glide {
    t0: i64,
    from: i32,
    v0: i32,
    to: i32,
    /// The offset it last set; 0 for none (`on`).
    last: i32,
    on: bool,
}

impl Glide {
    /// Its offset and velocity `us` µs in.
    fn at(&self, us: i64) -> (i32, i32) {
        // The spring is linear, so an RK4 step of 1/120 s is a fixed
        // matrix (in 2^-24) on the distance to `to` and the velocity (in
        // 1/1024 fx): no division, four products a step.
        const M: [i64; 4] = [16_643_741, 122_549, -30_637_214, 12_768_406];
        let mut e = ((self.from - self.to) as i64) << 10;
        let mut v = (self.v0 as i64) << 10;
        let (mut pe, mut pv) = (e, v);
        // Steps taken (5 s at most, long settled), and how far into the
        // last (16.16).
        let q = us.max(0).min(5_000_000) as i32 * 120;
        let n = (q + 999_999).checked_div(1_000_000).unwrap_or(0);
        let f = ((q - (n - 1) * 1_000_000) as i64 * 4_295) >> 16;
        for _ in 0..n {
            (pe, pv) = (e, v);
            (e, v) = ((M[0] * e + M[1] * v) >> 24, (M[2] * e + M[3] * v) >> 24);
        }
        let lerp = |a: i64, b: i64| ((a + (((b - a) * f) >> 16)) >> 10) as i32;
        (self.to + lerp(pe, e), lerp(pv, v))
    }
}

/// Containers (and the viewport) whose offsets are bound or said.
const MAX_BOUND: usize = super::MAX_SCROLLS + 1;

impl Bindings {
    fn slot(&mut self, key: u32) -> Option<usize> {
        if let Some(i) = (0..self.len).find(|&i| self.keys[i] == key) {
            return Some(i);
        }
        if self.len >= MAX_BOUND {
            return None;
        }
        self.keys[self.len] = key;
        self.model[self.len] = 0;
        self.said[self.len] = (0, 0);
        self.glide[self.len].on = false;
        self.len += 1;
        Some(self.len - 1)
    }

    /// Apply the model's ints to the scroll containers `t` has (built, not
    /// yet laid out), where they changed, at `now` (µs): at once the first
    /// time, else gliding in a smooth container. The node that still
    /// glides (the root for more than one), or `NONE`.
    pub fn bind(&mut self, t: &Tree, int: impl Fn(u32) -> i32, s: &mut Scrolls, now: i64) -> u16 {
        let mut on = NONE;
        for (k, n) in t.nodes[..t.len].iter().enumerate() {
            if n.scroll_key == 0 || n.hidden {
                continue;
            }
            let v = int(n.scroll_key);
            let old = self.len;
            let Some(i) = self.slot(n.scroll_key) else {
                continue;
            };
            let (x, y) = s.get_xy(n.scroll_key);
            let across = n.overflow & NO_Y != 0 && n.overflow & NO_X == 0;
            let at = if across { x } else { y };
            let g = &mut self.glide[i];
            if g.on && at != g.last {
                g.on = false;
            }
            let mut to = None;
            if self.model[i] != v {
                self.model[i] = v;
                let px = v.saturating_mul(FX);
                if i < old && t.snap_of(k).flags & SF_SMOOTH != 0 {
                    let (from, v0) = if g.on { g.at(now - g.t0) } else { (at, 0) };
                    *g = Glide {
                        t0: now,
                        from,
                        v0,
                        to: px,
                        last: 0,
                        on: true,
                    };
                } else {
                    g.on = false;
                    to = Some(px);
                }
            }
            if g.on {
                let (p, vel) = g.at(now - g.t0);
                let end = (g.to - p).abs() < FX && vel.abs() <= 2 * FX;
                g.last = if end { g.to } else { p };
                g.on = !end;
                on = match on {
                    NONE => k as u16,
                    _ => 0,
                };
                to = Some(g.last);
            }
            match to {
                Some(px) if across => s.set_xy(n.scroll_key, px, y),
                Some(px) => s.set_xy(n.scroll_key, x, px),
                None => {}
            }
        }
        on
    }

    /// Each offset of `s` that changed since it was last said, in whole
    /// CSS px: `f(key, x, y)`, the viewport's under `ROOT_SCROLL`.
    pub fn report(&mut self, t: &Tree, mut f: impl FnMut(u32, i32, i32)) {
        let px = |v: i32| (v + FX / 2) / FX;
        let mut say = |b: &mut Bindings, key: u32, x: i32, y: i32| {
            let at = (px(x), px(y));
            if let Some(i) = b.slot(key) {
                if b.said[i] != at {
                    b.said[i] = at;
                    f(key, at.0, at.1);
                }
            }
        };
        say(self, ROOT_SCROLL, t.vp_x, t.vp_y);
        for n in &t.nodes[..t.len] {
            if n.scroll_key != 0 && !n.hidden {
                say(self, n.scroll_key, n.scroll_x, n.scroll);
            }
        }
    }
}

// --- Scroll anchoring (CSS Scroll Anchoring 1) ------------------------------

/// Each scrolled container's anchor: a box it holds, kept where it was in
/// the container's content when the layout around it changes (content
/// above it grew or shrank), as the reference browser does: a container scrolled
/// down (not at 0, measured) selects, among what it holds in document
/// order, the first box fully in its scrollport; a box partly in it is
/// looked into, and is the anchor when nothing in it is. Not candidates:
/// a box not laid out, absolutely positioned or fixed, or under
/// `overflow-anchor: none`; a container with `overflow-anchor: none`
/// anchors nothing. Boxes are known across rebuilds by `Node::src`.
/// The reference browser's suppression triggers (a change to the anchor's own
/// `position` or offsets) are not modelled.
#[derive(Clone, Copy)]
pub struct Anchors {
    key: Arr<u32, MAX_BOUND>,
    src: Arr<u32, MAX_BOUND>,
    /// The anchor's top in its container's content (scroll included).
    at: Arr<i32, MAX_BOUND>,
    len: usize,
}

impl Anchors {
    /// The anchors of tree `t` as last laid out.
    pub fn select(t: &Tree) -> Anchors {
        let mut a = Anchors {
            key: Arr([0; MAX_BOUND]),
            src: Arr([0; MAX_BOUND]),
            at: Arr([0; MAX_BOUND]),
            len: 0,
        };
        if t.len == 0 {
            return a;
        }
        if t.vp_y > 0 {
            a.pick(t, NONE as usize, ROOT_SCROLL);
        }
        for c in 0..t.len {
            let n = &t.nodes[c];
            if n.scroll_key != 0
                && !n.hidden
                && n.scroll > 0
                && t.snap_of(c).flags & SF_NO_ANCHOR == 0
            {
                a.pick(t, c, n.scroll_key);
            }
        }
        a
    }

    fn pick(&mut self, t: &Tree, c: usize, key: u32) {
        if self.len >= MAX_BOUND {
            return;
        }
        let (port, scroll) = t.port(c);
        let (mut j, mut end) = if c == NONE as usize {
            (0, t.len)
        } else {
            (c + 1, t.subtree_end(c))
        };
        let mut found = NONE as usize;
        while j < end {
            let n = &t.nodes[j];
            let skip = n.hidden
                || n.position.out_of_flow()
                || t.snap_of(j).flags & SF_NO_ANCHOR != 0
                || n.rect.w <= 0 && n.rect.h <= 0;
            let r = n.rect;
            let inside = r.y >= port.y
                && r.y + r.h <= port.y + port.h
                && r.x >= port.x
                && r.x + r.w <= port.x + port.w;
            let touches = r.y < port.y + port.h
                && r.y + r.h > port.y
                && r.x < port.x + port.w
                && r.x + r.w > port.x;
            let sub = t.subtree_end(j);
            if skip || !touches {
                j = sub;
            } else if inside || n.scroll_key != 0 || sub == j + 1 {
                found = j;
                break;
            } else {
                // Partly in view: the first in it, else itself.
                found = j;
                end = sub;
                j += 1;
            }
        }
        if found != NONE as usize {
            self.key[self.len] = key;
            self.src[self.len] = t.nodes[found].src;
            self.at[self.len] = t.nodes[found].rect.y - port.y + scroll;
            self.len += 1;
        }
    }

    /// After a layout of `t`: each container whose anchor moved in its
    /// content is scrolled by as much into `s`. Returns whether one was;
    /// the tree must then be laid out again.
    pub fn adjust(&self, t: &Tree, s: &mut Scrolls) -> bool {
        let mut moved = false;
        for k in 0..self.len {
            let key = self.key[k];
            let c = if key == ROOT_SCROLL {
                NONE as usize
            } else {
                match (0..t.len).find(|&i| t.nodes[i].scroll_key == key && !t.nodes[i].hidden) {
                    Some(i) => i,
                    None => continue,
                }
            };
            let (first, end) = if c == NONE as usize {
                (0, t.len)
            } else {
                (c + 1, t.subtree_end(c))
            };
            let Some(j) =
                (first..end).find(|&j| t.nodes[j].src == self.src[k] && !t.nodes[j].hidden)
            else {
                continue;
            };
            let (port, scroll) = t.port(c);
            let d = t.nodes[j].rect.y - port.y + scroll - self.at[k];
            if d != 0 {
                let (x, y) = s.get_xy(key);
                s.set_xy(key, x, (y + d).max(0));
                moved = true;
            }
        }
        moved
    }
}

impl Tree {
    /// Container `c`'s scrollport (`NONE`: the viewport's) and its offset
    /// down.
    fn port(&self, c: usize) -> (super::Rect, i32) {
        if c == NONE as usize {
            (self.vp, self.vp_y)
        } else {
            (self.padding_box(c), self.nodes[c].scroll)
        }
    }
}
