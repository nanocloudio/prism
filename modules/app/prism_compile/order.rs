//! `order` (CSS Flexbox §5.4): a flex container lays its items out, and
//! paints them, in order-modified document order, a stable sort of its
//! children by `order` (the reference browser's `CSSOrderAwareFrameIterator`). The
//! compiler writes the items in that order, so the session meets them
//! sorted: the line breaking, alignment, `*-reverse`, baselines and paint
//! order (positioned descendants too) all follow it.
//!
//! An absolutely positioned child is no flex item: its own `order` is
//! not read (it sorts as 0 among the items, as the reference browser paints it) and its
//! static position is the sole item's, whatever its place. `order` on a
//! child of anything but a flex or grid container does nothing, as in
//! The reference browser. The value is an integer, clamped to 32 bits as the reference browser reads
//! it; a number that is not one is invalid, dropped at parse.
//!
//! Refused, located: `order` under a condition, `inherit` or `calc()`,
//! on a grid item (its auto-placement), on an item whose `position`
//! changes under a condition, in a container holding a template (its
//! items are made as the model changes), and where the items it moves
//! hold a link, a command, a text field or a binding (focus starts at the
//! first interactive node in box order, and a scroll anchor is picked in
//! it, where the reference browser takes document order).

use super::*;

/// `order`'s value as the reference browser parses it: an optional sign and digits,
/// clamped to `i32`; `Some(None)` for `inherit` or `calc()` (valid, not
/// admitted), `None` for what is invalid (dropped).
pub(super) fn order_value(v: &[u8]) -> Option<Option<i32>> {
    match as_word(v) {
        "initial" | "unset" | "revert" | "revert-layer" => return Some(Some(0)),
        "inherit" => return Some(None),
        _ => {}
    }
    if starts_ci(v, b"calc(") {
        return Some(None);
    }
    let (neg, d) = match v.first() {
        Some(b'-') => (true, fixed::at(v, 1..)),
        Some(b'+') => (false, fixed::at(v, 1..)),
        _ => (false, v),
    };
    if d.is_empty() || !d.iter().all(u8::is_ascii_digit) {
        return None;
    }
    let mut n = 0i64;
    for &c in d {
        n = (n * 10 + (c - b'0') as i64).min(1 << 32);
    }
    let n = if neg { -n } else { n };
    Some(Some(n.max(i32::MIN as i64).min(i32::MAX as i64) as i32))
}

impl C {
    /// Sort every flex container's children by `order`, stably.
    pub fn flex_order(&mut self) {
        let mut keys = [0i32; MAX_EL];
        let mut ids = [NO; MAX_EL];
        for p in 0..self.nel {
            let pe = self.els[p];
            if pe.skip || pe.first == NO {
                continue;
            }
            let flex = matches!(pe.kind, K_ROW | K_COLUMN) && pe.st_flow & FLOW_FLEX != 0;
            let grid = matches!(pe.kind, K_GRID | K_STACK);
            if !flex && !grid {
                continue;
            }
            let (mut n, mut moved) = (0, false);
            let mut c = pe.first;
            while c != NO {
                let ce = self.els[c as usize];
                let k = self.order_of(c);
                if k != 0 && grid {
                    self.order_error(
                        c,
                        msg!(b"`order` on a grid item is not laid out (its auto-placement)"),
                    );
                }
                let k = if flex && !ce.skip && !out_of_flow(ce.st_position) {
                    if k != 0 && ce.st_pos_cond {
                        self.order_error(c, msg!(b"`order` on a flex item whose `position` changes under a condition: Prism orders the items when the document compiles"));
                    }
                    k
                } else {
                    0
                };
                moved |= n > 0 && k < (*fixed::at(&keys[..], n - 1));
                (*fixed::at_mut(&mut keys[..], n)) = k;
                ids[n] = c;
                n += 1;
                c = ce.next;
            }
            if !moved {
                continue;
            }
            if (0..n).any(|i| self.interactive_within(*fixed::at(&ids[..], i))) {
                self.order_error(pe.first, msg!(b"`order` moving items that are or hold a template, a link, a command or a text field: templates make items as the model changes, focus takes Prism's box order, the browser document order"));
                continue;
            }
            // Stable insertion sort.
            for i in 1..n {
                let (k, id) = ((*fixed::at(&keys[..], i)), ids[i]);
                let mut j = i;
                while j > 0 && keys[j - 1] > k {
                    keys[j] = keys[j - 1];
                    ids[j] = ids[j - 1];
                    j -= 1;
                }
                keys[j] = k;
                ids[j] = id;
            }
            self.els[p].first = ids[0];
            self.els[p].last = *fixed::at(&ids[..], n - 1);
            for i in 0..n {
                self.els[(*fixed::at(&ids[..], i)) as usize].next = if i + 1 < n {
                    *fixed::at(&ids[..], i + 1)
                } else {
                    NO
                };
            }
        }
    }

    /// Element `e`'s `order`, as its rules set it (0 for none).
    fn order_of(&mut self, e: u16) -> i32 {
        let d = match self.inh_decl(e, b"order", false) {
            Ok(Some((d, _))) => d,
            Ok(None) => return 0,
            Err(pos) => {
                self.error(pos, msg!(b"`order` under a condition: Prism orders a flex container's items when the document compiles"));
                return 0;
            }
        };
        match order_value(self.bytes(d.val)) {
            Some(Some(k)) => k,
            Some(None) => {
                self.error(
                    d.pos,
                    msg!(b"`order` is an integer (not `inherit` or `calc()`) in Prism"),
                );
                0
            }
            None => 0,
        }
    }

    fn order_error(&mut self, e: u16, why: &'static [u8]) {
        self.error(self.els[e as usize].pos, why);
    }

    /// Whether `e` is or holds a template, or something taking focus or
    /// input: a link, a command (`data-command`), a text field (`<input>`,
    /// `data-field`).
    fn interactive_within(&self, e: u16) -> bool {
        let mut c = e;
        while c == e || c != NO && self.within(c, e) {
            if self.els[c as usize].kind == K_EACH
                || !self.els[c as usize].anon
                    && (self.tag_is(c, b"input")
                        || self.attr(c, b"href").is_some()
                        || self.attr(c, b"data-command").is_some()
                        || self.attr(c, b"data-field").is_some())
            {
                return true;
            }
            c = self.pre_next(c);
        }
        false
    }
}
