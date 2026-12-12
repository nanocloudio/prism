//! `text-indent` (CSS Text 3 §8.1): the first formatted line of a block
//! container starts the given length, or percentage of the block's own
//! content width, in from its start edge (out, where negative). It
//! inherits, so each block container that does not set it indents its
//! own first line by its parent's (a percentage of its own width).
//!
//! The reference browser adds the indent to the
//! start of a block's line 0 when that is a line of inline content: a
//! block's first line, or the line of text that comes first in it,
//! floats and absolutely positioned boxes not counting, nor content that
//! makes no line (collapsed white space, `display: none`); a line after a
//! block box, even an empty one, is no first line. The line breaks
//! around the indent as around space its content cannot use, it moves
//! where `text-align` puts the line's content as the content's own start
//! would, and it counts in the block's content sizes. `table`, `button`,
//! `input`, `select` and `textarea` reset it to 0 (the reference browser's sheets).
//!
//! That is what an empty inline box with an inline-start margin at the
//! start of the line does in Prism's lines (`inline.rs`): its start and
//! end edges are space glued to what follows them, with no break between,
//! the line's start collapsible white space after them still removed. So
//! the compiler writes such a box (`PE_INDENT`, anonymous, no rule
//! matching it) as the first run of each block of text whose first line
//! is a first formatted line and that has a line at all: no session code.
//!
//! Refused, located: `text-indent` under a condition (on the element or
//! an ancestor it inherits from), `each-line` and `hanging`, a
//! percentage where the block's width is not known before layout, a right-to-left block (the indent is on the right), a block
//! whose only content is empty inline boxes, text the model binds, or
//! content shown under a condition (whether it has a line is not known
//! when the document compiles), a negative indent in a box sized to its
//! content (the reference browser's intrinsic widths add it), a positive one beside two
//! or more floats (the reference browser fits them with the indent counted), a preserved
//! tab on a line `text-align` moves (tab stops from the line's start in
//! The reference browser, from the aligned start in Prism), an inline-level absolutely
//! positioned box's static position on the first line.

use super::pct_height::pct_of;
use super::*;

/// What a generated indent box is (`El::pseudo`).
pub(super) const PE_INDENT: u8 = 5;

/// An indent as computed: a length in fx, or a percentage in hundredths.
#[derive(Clone, Copy)]
enum Indent {
    Fx(i32),
    Pct(i32),
}

impl C {
    /// Put an indent box first in every block of text whose first line is
    /// its block container's first formatted line, under a non-zero
    /// `text-indent`.
    pub fn text_indents(&mut self) {
        let n = self.nel;
        for t in 0..n {
            let te = self.els[t];
            if te.skip || te.kind != K_TEXT {
                continue;
            }
            let Some((ind, pos)) = self.indent_of(t as u16) else {
                continue;
            };
            if matches!(ind, Indent::Fx(0) | Indent::Pct(0)) {
                continue;
            }
            let positive = matches!(ind, Indent::Fx(1..) | Indent::Pct(1..));
            match self.first_formatted(t as u16, positive).and_then(|f| {
                if f {
                    self.indent_line(t as u16)
                } else {
                    Ok(false)
                }
            }) {
                Ok(true) => {}
                Ok(false) => continue,
                Err(why) => {
                    self.error(pos, why);
                    continue;
                }
            }
            if self.text_rtl(t as u16) {
                self.error(
                    pos,
                    msg!(b"`text-indent` on a right-to-left block is not laid out yet"),
                );
                continue;
            }
            self.indent_box(t as u16, ind, pos);
        }
    }

    /// Whether block of text `t` starts its block container's first
    /// formatted line: it is the container, or an anonymous block that
    /// is the first box in its flow (floats, absolutely positioned boxes
    /// and boxes `display: none` not counting), or a flex or grid
    /// container's anonymous item. `Err` where that is not known when the
    /// document compiles, or the line holds the static position of an
    /// absolutely positioned box that was inline-level (Prism's is the
    /// line's start, before the indent), or, for a `positive` indent, the
    /// line is beside two or more floats.
    fn first_formatted(&mut self, t: u16, positive: bool) -> Result<bool, &'static [u8]> {
        let te = self.els[t as usize];
        if !te.wrap {
            return Ok(true);
        }
        let p = te.parent;
        if p == NO || self.els[p as usize].kind != K_BLOCK {
            return Ok(true);
        }
        let (mut first, mut before, mut floats) = (true, true, 0);
        let mut c = self.els[p as usize].first;
        while c != NO {
            let ce = self.els[c as usize];
            let next = ce.next;
            if c == t {
                before = false;
            } else if out_of_flow(ce.st_position) && self.inline_static(c) {
                return Err(msg!(b"`text-indent` on a first line holding the static position of an absolutely positioned box that was inline-level is not laid out: Prism places it at the line's start"));
            } else if before && !ce.skip && !out_of_flow(ce.st_position) && !self.boxless(c) {
                if self.floated(c) {
                    floats += 1;
                    c = next;
                    continue;
                }
                if self.sets(c, true, true, display_prop) {
                    return Err(msg!(b"`text-indent` after a box shown under a condition is not laid out: whether a line is its block's first is not known when the document compiles"));
                }
                first = false;
            }
            c = next;
        }
        // The reference browser fits a float after the first beside the line with the
        // indent counted; Prism places floats before the line.
        if first && positive && floats > 1 {
            return Err(msg!(b"a positive `text-indent` on a first line beside two or more floats is not laid out: the browser fits the floats with the indent counted, Prism without it"));
        }
        Ok(first)
    }

    /// The `text-indent` block `t` computes, and where it is declared:
    /// its own rules' or the nearest ancestor's it inherits from. `None`
    /// for 0 or where it is refused (reported).
    fn indent_of(&mut self, t: u16) -> Option<(Indent, u32)> {
        let (d, at) = match self.inh_decl(t, b"text-indent", true) {
            Ok(found) => found?,
            Err(pos) => {
                self.error(pos, msg!(b"`text-indent` under a condition is not laid out: Prism places the indent when the document compiles"));
                return None;
            }
        };
        if matches!(
            as_word(self.bytes(d.val)),
            "initial" | "revert" | "revert-layer"
        ) {
            return None;
        }
        self.indent_value(at, d).map(|i| (i, d.pos))
    }

    /// The declaration property `p` of element `e` takes, its own rules'
    /// or, where `p` inherits, the nearest ancestor's past `inherit` and
    /// `unset`, and the element declaring it. `Err` with where a rule sets
    /// it under a condition on the way.
    pub(super) fn inh_decl(
        &mut self,
        e: u16,
        p: &[u8],
        inherits: bool,
    ) -> Result<Option<(Decl, u16)>, u32> {
        let mut ms = [Match {
            spec: 0,
            order: 0,
            rule: 0,
            cond: Cond::True,
        }; MAX_MATCH];
        let mut a = self.orig(e);
        while a != NO {
            let ae = self.els[a as usize];
            let n = if ae.kind == K_EACH || ae.skip && !ae.contents {
                0
            } else {
                self.matches(a, &mut ms)
            };
            let mut found = None;
            for m in fixed::at(&ms, ..n) {
                let rule = self.rules[m.rule as usize];
                for d in rule.decl..rule.decl + rule.ndecl {
                    let decl = self.decls[d as usize];
                    if self.bytes(decl.prop) == p {
                        if m.cond != Cond::True {
                            return Err(decl.pos);
                        }
                        found = Some(decl);
                    }
                }
            }
            if let Some(d) = found {
                if !inherits || !matches!(as_word(self.bytes(d.val)), "inherit" | "unset") {
                    return Ok(Some((d, a)));
                }
            }
            if !inherits {
                break;
            }
            a = self.inh_parent(a);
        }
        Ok(None)
    }

    /// Declaration `d` on element `e` as an indent: `em` and the like
    /// resolved against `e`'s font.
    fn indent_value(&mut self, e: u16, d: Decl) -> Option<Indent> {
        let mut vb = [0u8; 64];
        let src = self.bytes(d.val);
        if src.len() > vb.len() {
            self.error(
                d.pos,
                msg!(b"`text-indent` is one length or percentage in Prism"),
            );
            return None;
        }
        let vn = src.len();
        fixed::put(&mut vb, 0, src);
        if (*fixed::at(&vb[..], ..vn))
            .split(|&c| c == b' ')
            .any(|w| matches!(as_word(w), "each-line" | "hanging"))
        {
            self.error(
                d.pos,
                msg!(b"`text-indent`'s `each-line` and `hanging` are not laid out yet"),
            );
            return None;
        }
        let mut eb = [0u8; 288];
        let v: &[u8] = match self.em_value(e, d, b"text-indent", fixed::at(&vb, ..vn), &mut eb) {
            Ok(Some(n)) => fixed::at(&eb, ..n),
            Ok(None) => fixed::at(&vb, ..vn),
            Err(()) => return None,
        };
        let (neg, u) = match v.strip_prefix(b"-") {
            Some(u) => (true, u),
            None => (false, v),
        };
        let sign = if neg { -1 } else { 1 };
        if let Some(fx) = px_fx(u) {
            return Some(Indent::Fx(sign * fx));
        }
        if let Some(h) = pct(u) {
            return Some(Indent::Pct(sign * h));
        }
        self.error(d.pos, msg!(b"`text-indent` is a px length (or one `em`, `rem`, `ch` or an absolute unit resolve to) or a percentage"));
        None
    }

    /// Whether block of text `t` has a line: text white-space processing
    /// keeps, a `<br>` or an atomic inline, under no condition. `Err` where
    /// that is not known when the document compiles.
    fn indent_line(&mut self, t: u16) -> Result<bool, &'static [u8]> {
        const UNKNOWN: &[u8] = msg!(b"`text-indent` on a block whose lines depend on empty inline boxes, text the model binds or content shown under a condition is not laid out: Prism places the indent where the block has a line when the document compiles");
        let mut inline_box = false;
        let mut c = t;
        while c == t || c != NO && self.within(c, t) {
            let ce = self.els[c as usize];
            if ce.skip || c != t && (self.out_of_line(c) || self.boxless(c) || self.floated(c)) {
                c = self.past(c);
                continue;
            }
            if self.attr(c, b"data-text").is_some()
                || self.attr(c, b"data-field").is_some()
                || ce.kind == K_EACH
            {
                return Err(UNKNOWN);
            }
            let text = ce.has_text
                && (!self.blank(ce.text)
                    || self.keeps_blank(if c == t { t } else { ce.parent }, ce.text, ce.pos));
            let atom = c != t && ce.kind != K_RUN;
            if text || ce.is_br || atom {
                // Shown under no condition, all the way up.
                let mut a = c;
                while a != NO && a != t {
                    if !self.els[a as usize].anon && self.sets(a, true, true, display_prop) {
                        return Err(UNKNOWN);
                    }
                    a = self.els[a as usize].parent;
                }
                return Ok(true);
            }
            inline_box |= c != t && !ce.anon;
            c = self.pre_next(c);
        }
        if inline_box {
            Err(UNKNOWN)
        } else {
            Ok(false)
        }
    }

    /// Whether element `c` floats (its own rules; `any_float` is set
    /// later, by `styles`).
    pub(super) fn floated(&mut self, c: u16) -> bool {
        !self.els[c as usize].anon
            && self.own_value(c, b"float").is_some_and(|v| {
                matches!(as_word(v), "left" | "right" | "inline-start" | "inline-end")
            })
    }

    /// The element after `c`'s subtree in pre-order.
    pub(super) fn past(&self, c: u16) -> u16 {
        let mut n = self.pre_next(c);
        while n != NO && self.within(n, c) {
            n = self.pre_next(n);
        }
        n
    }

    /// Make `t`'s indent box, its first run: the text `t` holds itself
    /// becomes a run after it.
    fn indent_box(&mut self, t: u16, ind: Indent, pos: u32) {
        if self.nel >= MAX_EL {
            self.error(pos, msg!(b"too many elements"));
            return;
        }
        let te = self.els[t as usize];
        if te.has_text {
            // The text it folded (`fold_text`): its run again.
            let c = te.first;
            if c == NO || !self.els[c as usize].anon || self.els[c as usize].next != NO {
                self.error(
                    pos,
                    msg!(b"`text-indent` on this block of text is not laid out yet"),
                );
                return;
            }
            let ce = &mut self.els[c as usize];
            ce.skip = false;
            ce.has_text = true;
            ce.text = te.text;
            ce.kind = K_RUN;
            // Skipped, it took no font (`fonts`): its block's.
            ce.font = te.font;
            ce.font_ix = te.font_ix;
            ce.st_lh = te.st_lh;
            ce.tt = te.tt;
            self.els[t as usize].has_text = false;
        }
        let tag = self.push_anon_tag();
        let i = self.new_box(tag, t, t, pos);
        let (fx, pct) = match ind {
            Indent::Fx(fx) => (fx, None),
            Indent::Pct(h) => (0, Some(h)),
        };
        let mut first = self.els[t as usize].first;
        // After an outside marker, which the indent does not move.
        let after = self.outside_marker(first);
        if after {
            first = self.els[first as usize].next;
        }
        let b = &mut self.els[i as usize];
        b.next = first;
        b.kind = K_RUN;
        b.tmpl = te.tmpl;
        b.anon = true;
        b.pseudo = PE_INDENT;
        b.font = te.font;
        b.font_ix = te.font_ix;
        b.st_lh = te.st_lh;
        b.tt = te.tt;
        b.doc = te.doc;
        b.st_margin[3] = fx;
        b.st_size = pct;
        if self.els[t as usize].last == NO || after && first == NO {
            self.els[t as usize].last = i;
        }
        if after {
            let m = self.els[t as usize].first;
            self.els[m as usize].next = i;
        } else {
            self.els[t as usize].first = i;
        }
    }

    /// The margin row of indent box `e` (`styles`): its percentage of its
    /// block's content width resolved where that is known before layout.
    pub(super) fn indent_row(&mut self, e: u16) {
        let el = self.els[e as usize];
        if el.kind == K_TEXT {
            self.tab_check(e);
        }
        if el.pseudo != PE_INDENT {
            return;
        }
        let fx = match el.st_size {
            None => el.st_margin[3],
            Some(h) => {
                // A flex container of text alone: its item's width.
                let flex = self.els[el.parent as usize].st_flow & FLOW_FLEX != 0;
                let fx = match self.inner_width(el.parent, 0) {
                    Ok(w) if !flex => pct_of(w, h.abs()),
                    _ => None,
                };
                let Some(fx) = fx else {
                    self.error(el.pos, msg!(b"a percentage `text-indent` is resolved where its block's width is known before layout (px, `em`, an absolute length, a percentage of one, or `auto` in a block's flow, with no limit or condition) and both are whole quarter px"));
                    return;
                };
                fx * h.signum()
            }
        };
        // The reference browser's intrinsic widths add a negative indent to the first
        // line's; Prism's leave a negative margin out.
        if fx < 0 && self.content_sized(e) {
            self.error(el.pos, msg!(b"a negative `text-indent` in a box sized to its content is not laid out: the browser narrows the box by it, Prism does not"));
            return;
        }
        self.els[e as usize].st_margin = [0, 0, 0, fx];
        self.els[e as usize].st_size = None;
        let mut r = ROW0;
        r.mask = M_MARGIN;
        r.margin.set = 1 << 3;
        r.margin.v[3] = fx;
        self.push_row(r, el.pos);
    }

    /// Refuse, in block of text `e` whose lines `text-align` moves, a
    /// preserved tab (the reference browser sets tab stops from the line's start
    /// before it is aligned, Prism's session from where the aligned line
    /// starts) and, where lines wrap, preserved spaces on both sides of an
    /// inline box's edge (the reference browser hangs every space ending a line, Prism
    /// those after the edge alone).
    fn tab_check(&mut self, e: u16) {
        let ws = self.eff_ws(e);
        if !matches!(
            ws & WS_COLLAPSE,
            WS_PRE_WRAP | WS_PRESERVE_SPACES | WS_BREAK_SPACES
        ) {
            return;
        }
        let hangs = ws & WS_NOWRAP == 0 && ws & WS_COLLAPSE != WS_BREAK_SPACES;
        let (mut tab, mut edge) = (None, None);
        // The text before, where it ends in a space.
        let mut sp = NO;
        let mut c = e;
        while c == e || c != NO && self.within(c, e) {
            let ce = &self.els[c as usize];
            if ce.has_text && !ce.skip {
                let t = self.bytes(ce.text);
                if find(t, b"\t").is_some() {
                    tab = Some(ce.pos);
                    break;
                }
                if hangs
                    && sp != NO
                    && matches!(t.first(), Some(b' '))
                    && self.box_between(sp, c, e)
                {
                    edge = edge.or(Some(ce.pos));
                }
                sp = if matches!(t.last(), Some(b' ')) {
                    c
                } else {
                    NO
                };
            }
            c = self.pre_next(c);
        }
        let Some(pos) = tab.or(edge) else { return };
        let (moved, justify) = match self.inh_decl(e, b"text-align", true) {
            Ok(Some((d, _))) => {
                let w = as_word(self.bytes(d.val));
                (
                    !matches!(w, "left" | "start" | "initial" | "revert" | "revert-layer"),
                    matches!(w, "justify"),
                )
            }
            Ok(None) => (false, false),
            Err(_) => (true, false),
        };
        if tab.is_some() && moved && !justify {
            self.error(pos, msg!(b"a preserved tab on a line `text-align` moves is not laid out: the browser sets tab stops from the line's start before aligning it, Prism from the aligned start"));
        } else if tab.is_none() && moved {
            self.error(pos, msg!(b"preserved spaces on both sides of an inline box's edge, on lines `text-align` moves, are not laid out: the browser hangs every space ending a line, Prism only those after the edge"));
        }
    }

    /// Whether an inline box below block `e` opens or closes between text
    /// elements `a` and `b` (`a` first).
    fn box_between(&self, a: u16, b: u16, e: u16) -> bool {
        for (x, y) in [(a, b), (b, a)] {
            let xe = &self.els[x as usize];
            let mut f = if xe.anon { xe.parent } else { x };
            while f != e && f != NO {
                if !self.within(y, f) {
                    return true;
                }
                f = self.els[f as usize].parent;
            }
        }
        false
    }
}

/// `display`, for `C::sets`.
pub(super) fn display_prop(p: &[u8], _: &[u8]) -> bool {
    p == b"display"
}
