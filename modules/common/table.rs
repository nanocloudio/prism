//! Tables (CSS 2.1 §17), in what the compiler admits: a `Table` holds row
//! groups (`<tbody>`), a group holds rows (`<tr>`), a row holds cells
//! (`<td>`, `<th>`, each a block, a block of text or a box), one cell a
//! column; borders separate (`border-spacing`, the table's `gap`).
//!
//! Automatic layout (§17.5.2.2, as the reference engine's `BasicTableLayoutStrategy`): a
//! column's least width is the widest of its cells' min-content widths,
//! and its most the widest of their max-content widths, or, where a cell
//! gives a width of its own, the widest of those widths (each at least its
//! cell's min-content) and the other cells' least. A table with a width
//! shares it out: past the columns' most widths, the rest in proportion to
//! them; between their least and most, each column its least and a share
//! of the difference in proportion to its own, the columns with a width
//! first, then the others; never below the least. Past the most, the rest
//! goes to the columns no cell gives a width (all, if every one has one),
//! in proportion to their most, as the reference browser shares it. A table with none takes
//! its columns' most widths when they fit the space it has, else what it
//! has, never below their least: it shrinks to fit. A row is as tall as
//! its tallest cell at its column's width (or its own height), and every
//! cell in it as tall as the row, its content at the top, middle or bottom
//! (`vertical-align`, `Ext::valign`), which `Ext::shift` records.

use super::super::draw::{Arr, Rect};
use super::{Kind, Tree, Work, NONE};

/// Rows and columns one table lays out; past that, cells are not placed. A
/// tier that lays out no tables (`profile::tables`) holds none: the grid
/// is on the stack while a table is laid out.
pub(super) const MAX_ROWS: usize =
    if super::super::tier::ACTIVE.has(super::super::profile::CAP_TABLES) {
        64
    } else {
        1
    };
pub(super) const MAX_COLS: usize =
    if super::super::tier::ACTIVE.has(super::super::profile::CAP_TABLES) {
        16
    } else {
        1
    };

/// A table laid out: its columns' widths, its rows' heights and nodes, and
/// its groups' first and last rows.
pub(super) struct Grid {
    pub cols: Arr<i32, MAX_COLS>,
    pub ncols: usize,
    pub rows: Arr<i32, MAX_ROWS>,
    pub row_ids: Arr<u16, MAX_ROWS>,
    /// Each row's baseline below its top (its cells aligned on theirs).
    pub bases: Arr<i32, MAX_ROWS>,
    pub nrows: usize,
    /// Each group's node and its rows `[first, end)`.
    pub groups: [(u16, u16, u16); MAX_ROWS],
    pub ngroups: usize,
}

impl Tree {
    /// The cells of row `r`, in order.
    fn cells(&self, r: usize, mut f: impl FnMut(usize, usize)) {
        let mut c = self.nodes[r].first;
        let mut col = 0;
        while c != NONE {
            let ci = c as usize;
            c = self.nodes[ci].next;
            if self.nodes[ci].hidden {
                continue;
            }
            f(col, ci);
            col += 1;
        }
    }

    /// A cell's least and most widths (border box): its min-content width
    /// and its max-content width, or its own width (at least its
    /// min-content: the reference engine's `GetISizeInfo`); and whether it has one.
    fn cell_widths(&self, wk: &Work, ci: usize) -> (i32, i32, bool) {
        let min = self.min_w(wk, ci);
        let (bw, _) = self.box_extra(ci);
        let own = self.ext_of(ci).cross.fixed();
        let w = own.map_or(self.nodes[ci].nat_w, |v| bw.of(v));
        (min, w.max(min), own.is_some())
    }

    /// Lay table `i` out in a content box `w` wide (`None`: as wide as its
    /// columns would be, unconstrained): its grid, its used content width
    /// and its content height (`fit`: as wide as its columns would be and
    /// no wider than `w`, its height not asked).
    pub(super) fn table_grid(
        &self,
        wk: &Work,
        i: usize,
        w: Option<i32>,
        fit: bool,
    ) -> (Grid, i32, i32) {
        let n = &self.nodes[i];
        let s = n.gap.max(0);
        let mut g = Grid {
            cols: Arr([0; MAX_COLS]),
            ncols: 0,
            rows: Arr([0; MAX_ROWS]),
            row_ids: Arr([0; MAX_ROWS]),
            bases: Arr([0; MAX_ROWS]),
            nrows: 0,
            groups: [(0, 0, 0); MAX_ROWS],
            ngroups: 0,
        };
        // A tier without tables admits no document that has one: the
        // layout folds away.
        if !super::super::tier::ACTIVE.has(super::super::profile::CAP_TABLES) {
            return (g, 0, 0);
        }
        let (mut least, mut most) = (Arr([0i32; MAX_COLS]), Arr([0i32; MAX_COLS]));
        // Columns a cell gives a width of its own.
        let mut sized = 0u32;
        // Groups, rows and the columns' least and most widths.
        let mut gc = n.first;
        while gc != NONE {
            let gi = gc as usize;
            gc = self.nodes[gi].next;
            if self.nodes[gi].hidden || self.nodes[gi].kind != Kind::RowGroup {
                continue;
            }
            let first = g.nrows;
            let mut rc = self.nodes[gi].first;
            while rc != NONE {
                let ri = rc as usize;
                rc = self.nodes[ri].next;
                if self.nodes[ri].hidden || g.nrows >= MAX_ROWS {
                    continue;
                }
                g.row_ids[g.nrows] = ri as u16;
                g.nrows += 1;
                self.cells(ri, |col, ci| {
                    if col < MAX_COLS {
                        // A column a cell gives a width takes the most of
                        // those cells and the least of the others (the reference engine's
                        // as the reference browser adds them).
                        let (lo, hi, own) = self.cell_widths(wk, ci);
                        let (l, m, z) = (least[col], most[col], sized >> col & 1 != 0);
                        let m = if own && !z { l } else { m };
                        most[col] = m.max(if z && !own { lo } else { hi });
                        least[col] = l.max(lo);
                        sized |= (own as u32) << col;
                        g.ncols = g.ncols.max(col + 1);
                    }
                });
            }
            if g.ngroups < MAX_ROWS {
                g.groups[g.ngroups] = (gi as u16, first as u16, g.nrows as u16);
                g.ngroups += 1;
            }
        }
        let nc = g.ncols;
        let spacing = s * (nc as i32 + 1);
        let (sum_lo, sum_hi) = (
            least[..nc].iter().map(|&v| v as i64).sum::<i64>(),
            most[..nc].iter().map(|&v| v as i64).sum::<i64>(),
        );
        // The width the columns share.
        let room = w.map(|w| (w - spacing) as i64);
        let target = match (fit, room) {
            // A width it has (its own, or its limits'): all of it.
            (false, Some(r)) => r.max(sum_lo),
            // Shrink to fit.
            (true, Some(r)) => r.min(sum_hi).max(sum_lo),
            (_, None) => sum_hi,
        };
        // Past the most, the rest goes to the columns with no width of
        // their own (all, when every one has), in proportion to their most.
        let free = sized != (1u32 << nc) - 1;
        let takes = |k: usize| !free || sized >> k & 1 == 0;
        // Between, the columns with a width of their own grow first, then
        // the others, each in proportion to its difference (the reference engine's
        // `FLEX_FIX_SMALL`, `FLEX_FLEX_SMALL`).
        let (mut sum_take, mut n_take, mut fix) = (0i64, 0i64, 0i64);
        for k in 0..nc {
            if takes(k) {
                sum_take += most[k] as i64;
                n_take += 1;
            }
            if sized >> k & 1 != 0 {
                fix += (most[k] - least[k]) as i64;
            }
        }
        let span = sum_hi - sum_lo;
        let mut used = spacing;
        for k in 0..nc {
            let c = if target >= sum_hi {
                let extra = target - sum_hi;
                let share = if !takes(k) {
                    0
                } else if sum_take > 0 {
                    extra * most[k] as i64 / sum_take
                } else {
                    extra / n_take.max(1)
                };
                most[k] + share as i32
            } else {
                // (At the least, `target` is `sum_lo`: none grows.)
                let (part, past) = if sized >> k & 1 != 0 {
                    (fix, 0)
                } else {
                    (span - fix, fix)
                };
                let got = (target - sum_lo - past).min(part).max(0);
                least[k] + ((most[k] - least[k]) as i64 * got / part.max(1)) as i32
            };
            g.cols[k] = c;
            used += c;
        }
        // To fit, the width alone is asked.
        if fit {
            return (g, used, 0);
        }
        // Rows: their tallest cell at its column's width, or their own
        // height.
        let mut h = s;
        for r in 0..g.nrows {
            let ri = g.row_ids[r] as usize;
            let (_, bh) = self.box_extra(ri);
            let mut row = self.nodes[ri].size.fixed().map_or(0, |v| bh.of(v));
            // Cells on their baselines (CSS 2 §17.5.3): the row's is the
            // lowest of theirs, and each lowered to it fits in the row.
            let mut base = 0;
            self.cells(ri, |col, ci| {
                if col < MAX_COLS {
                    row = row.max(self.cell_height(wk, ci, g.cols[col]));
                    base = base.max(self.cell_base(wk, ci, g.cols[col]).unwrap_or(0));
                }
            });
            self.cells(ri, |col, ci| {
                if col < MAX_COLS {
                    let w = g.cols[col];
                    if let Some(b) = self.cell_base(wk, ci, w) {
                        row = row.max(base - b + self.cell_height(wk, ci, w));
                    }
                }
            });
            g.bases[r] = base;
            g.rows[r] = row;
            h += row + s;
        }
        let h = if g.nrows == 0 { 0 } else { h };
        (g, used, h)
    }

    /// A cell's height at width `w` (border box): its own, or its
    /// content's.
    fn cell_height(&self, wk: &Work, ci: usize, w: i32) -> i32 {
        let (_, bh) = self.box_extra(ci);
        let own = self.nodes[ci].size.fixed().map(|v| bh.of(v));
        own.unwrap_or(0).max(self.hfw(wk, ci, w))
    }

    /// Place table `i`'s groups, rows and cells. Returns its content
    /// height.
    pub(super) fn place_table(&mut self, wk: &Work, i: usize) -> i32 {
        if !super::super::tier::ACTIVE.has(super::super::profile::CAP_TABLES) {
            return 0;
        }
        let content = self.content_box(i);
        let clip = self.child_clip(i);
        let s = self.nodes[i].gap.max(0);
        let (mut g, used, h) = self.table_grid(wk, i, Some(content.w), false);
        // A table taller than its rows (its own height) gives them the
        // rest in proportion to their heights, evenly where all are 0, as
        // The reference browser does (`DistributeBSizeToRows`): each share rounded
        // in app units (1/60 px), the last row the rest, the edges then
        // in 1/64 px, truncated (one on a half pixel stays on it).
        {
            let n = g.nrows;
            let extra = content.h - h;
            let total = g.rows[..n].iter().map(|&v| v as i64).sum::<i64>();
            let au = (extra * 15) >> 4;
            let (mut used, mut prev) = (0, 0);
            for r in 0..n {
                if extra <= 0 {
                    break;
                }
                let edge = match r + 1 == n {
                    true => extra,
                    false => {
                        let add = (2 * au as i64 * g.rows[r] as i64 + total)
                            .checked_div(2 * total)
                            .or((2 * au as i64 + n as i64).checked_div(2 * n as i64))
                            .unwrap_or(0) as i32;
                        used = (used + add).min(au);
                        used + used / 15
                    }
                };
                g.rows[r] += edge - prev;
                prev = edge;
            }
        }
        let span = used - 2 * s;
        let mut y = content.y + s;
        for k in 0..g.ngroups {
            let (gi, first, end) = *super::super::draw::fixed::at(&g.groups, k);
            let top = y;
            for r in first as usize..end as usize {
                let ri = g.row_ids[r] as usize;
                let rh = g.rows[r];
                self.set_child(
                    ri,
                    Rect {
                        x: content.x + s,
                        y,
                        w: span.max(0),
                        h: rh,
                    },
                    clip,
                );
                let mut x = content.x + s;
                let mut cells = Arr([0usize; MAX_COLS]);
                let mut nc = 0;
                self.cells(ri, |col, ci| {
                    if col < MAX_COLS {
                        cells[col] = ci;
                        nc = col + 1;
                    }
                });
                for (col, &ci) in cells[..nc].iter().enumerate() {
                    let cw = g.cols[col];
                    // The content at the top, middle or bottom of the row:
                    // its own height is room, not content.
                    let natural = self.hfw(wk, ci, cw);
                    let lift = self.cell_base(wk, ci, cw).map_or(0, |b| g.bases[r] - b);
                    self.valign(ci, rh - natural, lift);
                    self.set_child(ci, Rect { x, y, w: cw, h: rh }, clip);
                    x += cw + s;
                }
                y += rh + s;
            }
            let bottom = if end > first { y - s } else { y };
            self.set_child(
                gi as usize,
                Rect {
                    x: content.x + s,
                    y: top,
                    w: span.max(0),
                    h: bottom - top,
                },
                clip,
            );
        }
        h
    }

    /// Inline-level table `i`'s baseline below its top, `w` fx wide: its
    /// first row's (CSS 2 §17.5.3), its cells' on theirs, else (no cell
    /// there has a line, none padded or bordered below, as the compiler
    /// admits it) the row's bottom, as the reference browser has it.
    #[cfg(not(feature = "tables"))]
    pub(super) fn table_base(&self, _wk: &Work, _i: usize, _w: i32) -> Option<i32> {
        None
    }

    #[cfg(feature = "tables")]
    pub(super) fn table_base(&self, wk: &Work, i: usize, w: i32) -> Option<i32> {
        let e = self.ext_of(i).inner();
        let g = self.table_grid(wk, i, Some(w - e[1] - e[3]), false).0;
        let b = if g.bases[0] > 0 {
            g.bases[0]
        } else {
            g.rows[0]
        };
        (g.nrows > 0).then(|| e[0] + self.nodes[i].gap.max(0) + b)
    }

    /// Cell `ci`'s first baseline below its top at width `w`, where it is
    /// aligned on it (`Ext::valign` 3): its first line's. One with no line
    /// sits at the top, as the reference browser places it.
    #[cfg(not(feature = "tables"))]
    fn cell_base(&self, _wk: &Work, _ci: usize, _w: i32) -> Option<i32> {
        None
    }

    #[cfg(feature = "tables")]
    fn cell_base(&self, wk: &Work, ci: usize, w: i32) -> Option<i32> {
        let e = self.nodes[ci].ext;
        if e == super::NO_EXT || self.exts[e as usize].valign != 3 {
            return None;
        }
        let h = self.hfw(wk, ci, w);
        self.baseline(wk, ci, w, h, false)
    }

    /// Put cell `ci`'s content `free` fx down its row by its alignment
    /// (`lift` on its baseline).
    #[cfg(not(feature = "tables"))]
    fn valign(&mut self, _ci: usize, _free: i32, _lift: i32) {}

    #[cfg(feature = "tables")]
    fn valign(&mut self, ci: usize, free: i32, lift: i32) {
        let e = self.nodes[ci].ext;
        if e == super::NO_EXT {
            // No alignment of its own: at the top.
            return;
        }
        let x = &mut self.exts[e as usize];
        x.shift = match x.valign {
            1 => free.max(0) / 2,
            2 => free.max(0),
            3 => lift,
            _ => 0,
        };
    }
}
