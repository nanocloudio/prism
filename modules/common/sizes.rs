//! The sizes layout asks for, worked out without recursion.
//!
//! A box's height at a width, its min-content width and its baseline come
//! from its children's, theirs from their own children's, as deep as the
//! document. Each is kept by node (`Memo`), as last asked for. What works
//! one out (`Tree::height_of`, `min_of`, `base_of`) asks for its children's
//! (`hfw`, `min_w`, `baseline`): one that is known is the answer; one that
//! is not is noted, the answer meanwhile 0, and what asked is worked out
//! again once it is. `Tree::settled` works out what was noted, the last
//! node first: nodes are in document order, so a box's descendants come
//! before it, with no stack of the boxes waiting. What places boxes calls
//! it, and places them again while it found anything.
//!
//! Every round knows at least one answer more than the one before it: it
//! asks the same up to the first answer it lacked. So that this holds, a
//! box is asked for at one size in a round, or goes on from where the last
//! round was (`Memo::beside`); and no height or baseline is asked for at a
//! width that rests on an answer not known (`Tree::vague`).

use core::cell::Cell;

use super::super::tables::Table;
use super::{Kind, Tree, Work, NONE};

/// What of a node is asked for: its min-content width, its height, its
/// first baseline or its last.
const MIN: u8 = 1;
const HEIGHT: u8 = 2;
const BASE: u8 = 4;
const LAST: u8 = 8;

/// No answer, and no size one is asked for at.
const UNKNOWN: i32 = i32::MIN;

/// What `Memo::beside` holds of a row's item: the baseline before `base`.
const OTHER: u16 = NONE - 1;

/// One node's sizes (fx, border box) as last asked for.
pub(super) struct Memo {
    asks: Cell<u8>,
    /// What `beside` is of.
    whose: Cell<u16>,
    /// Where a box that keeps off the floats beside it was when its height
    /// was last asked for (`Tree::flow`): the flow, the width that flow has,
    /// the box's top there and the height its band is taken across. Of a
    /// row's item, which is in no flow, a second baseline (`OTHER`, as
    /// `base`): its line is sized by one at the item's size in the row, and
    /// places it by one at its size in the line.
    beside: Cell<(i32, i32, i32)>,
    min: Cell<i32>,
    /// A width, and the height at it.
    height: Cell<(i32, i32)>,
    /// A width and height, and the baseline at them (`UNKNOWN`: none).
    base: Cell<(i32, i32, i32)>,
}

impl Memo {
    /// Nothing known, and nothing asked for.
    pub fn reset(&self) {
        self.asks.set(0);
        self.min.set(UNKNOWN);
        self.forget();
    }

    /// What `keep` kept for `whose`.
    pub fn kept(&self, whose: u16) -> Option<(i32, i32, i32)> {
        (self.whose.get() == whose).then(|| self.beside.get())
    }

    /// Keep `v` in `beside`, for `whose`.
    pub fn keep(&self, whose: u16, v: (i32, i32, i32)) {
        self.whose.set(whose);
        self.beside.set(v);
    }

    /// Forget the heights and baselines, which a change of where margins
    /// collapse or what floats are beside may change.
    pub fn forget(&self) {
        self.whose.set(NONE);
        if self.asks.get() == 0 {
            self.height.set((UNKNOWN, 0));
            self.base.set((UNKNOWN, 0, 0));
        }
    }
}

/// What is asked for and not known yet: one past the last node of it (0:
/// nothing), the first, and whether a width rests on it.
pub(super) struct Asked {
    top: Cell<u16>,
    low: Cell<u16>,
    vague: Cell<u8>,
}

impl Asked {
    /// Nothing asked for.
    pub fn reset(&self) {
        self.top.set(0);
        self.low.set(NONE);
        self.vague.set(0);
    }
}

pub(super) type Memos = Table<Memo>;

impl Tree {
    /// Note that `what` of node `i` is asked for.
    #[inline(never)]
    fn ask(&self, wk: &Work, i: usize, what: u8) {
        let m = &wk.memo[i];
        m.asks.set(m.asks.get() | what);
        let a = &wk.asked;
        a.top.set(a.top.get().max(i as u16 + 1));
        a.low.set(a.low.get().min(i as u16));
        if what == MIN {
            a.vague.set(1);
        }
    }

    /// Whether nothing asked for since the last round is unknown: what was
    /// worked out stands.
    pub(super) fn known(&self, wk: &Work) -> bool {
        wk.asked.top.get() == 0
    }

    /// Widths from here on rest on answers not known.
    pub(super) fn guess(&self, wk: &Work) {
        wk.asked.vague.set(1);
    }

    /// Node `i`'s min-content width (border box): what it needs with every
    /// line broken at every opportunity (`min_of`).
    pub(super) fn min_w(&self, wk: &Work, i: usize) -> i32 {
        let v = wk.memo[i].min.get();
        if v == UNKNOWN {
            self.ask(wk, i, MIN);
            return 0;
        }
        v
    }

    /// Node `i`'s height (border box) when it is `w` fx wide (border box):
    /// `height_of`.
    pub(super) fn hfw(&self, wk: &Work, i: usize, w: i32) -> i32 {
        let m = &wk.memo[i];
        let (at, h) = m.height.get();
        if at == w && m.asks.get() & HEIGHT == 0 {
            return h;
        }
        if wk.asked.vague.get() == 0 {
            m.height.set((w, 0));
            self.ask(wk, i, HEIGHT);
        }
        0
    }

    /// How far below the top of node `i`'s border box, `w` by `h` fx, its
    /// last (or first) baseline is, if it has one (`base_of`).
    pub(super) fn baseline(&self, wk: &Work, i: usize, w: i32, h: i32, last: bool) -> Option<i32> {
        let m = &wk.memo[i];
        if m.asks.get() & BASE == 0 {
            let had = m.base.get();
            if (had.0, had.1) == (w, h) {
                return (had.2 != UNKNOWN).then_some(had.2);
            }
            let row = self.nodes.get(self.nodes[i].parent as usize);
            if row.is_some_and(|p| p.kind == Kind::Row) {
                if let Some((ow, oh, b)) = m.kept(OTHER) {
                    if (ow, oh) == (w, h) {
                        return (b != UNKNOWN).then_some(b);
                    }
                }
                if self.known(wk) {
                    m.keep(OTHER, had);
                }
            }
        }
        if self.known(wk) {
            m.base.set((w, h, UNKNOWN));
            self.ask(wk, i, if last { BASE | LAST } else { BASE });
        }
        None
    }

    /// Whether every size asked for since it was last called was known;
    /// else what was not is now, and what asked is to ask again.
    pub(super) fn settled(&self, wk: &Work) -> bool {
        let a = &wk.asked;
        let (mut j, low) = (a.top.get(), a.low.get());
        let known = j == 0;
        while j > low {
            a.top.set(0);
            a.vague.set(0);
            self.work_out(wk, j as usize - 1);
            // What it asked for in turn is inside it, so after it.
            j = match a.top.get() {
                0 => j - 1,
                top => top,
            };
        }
        a.reset();
        known
    }

    /// Work out what is asked of node `i`, as far as it rests on what is
    /// known.
    fn work_out(&self, wk: &Work, i: usize) {
        let m = &wk.memo[i];
        let asks = m.asks.get();
        if asks & MIN != 0 {
            let v = self.min_of(wk, i);
            if !self.known(wk) {
                return;
            }
            m.min.set(v);
            m.asks.set(asks & !MIN);
        }
        if asks & HEIGHT != 0 {
            let (w, _) = m.height.get();
            let h = self.height_of(wk, i, w);
            if !self.known(wk) {
                return;
            }
            m.height.set((w, h));
        }
        if asks & BASE != 0 {
            let (w, h, _) = m.base.get();
            let b = self.base_of(wk, i, w, h, asks & LAST != 0);
            if !self.known(wk) {
                return;
            }
            m.base.set((w, h, b.unwrap_or(UNKNOWN)));
        }
        m.asks.set(0);
    }
}
