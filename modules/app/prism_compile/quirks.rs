//! Quirks mode (HTML §13.2.6.4.1, the Quirks Mode standard; the reference engine's
//! `eCompatibility_NavQuirks`): a document with no doctype, or one not
//! `html`'s, as the reference browser renders it, lowered when the document compiles
//! (no session code):
//!
//! - the reference browser's quirk sheet (`QUIRK_SHEET`, its quirk stylesheet for the elements
//!   Prism admits): a table resets its font size, weight and style, line
//!   height, white space and alignment; the first node of `body`, `td` and
//!   `th` loses its top margin, a cell's last `p` its bottom one, a list
//!   first in an `li` gains a top padding of 1em; with `:-moz-first-node`
//!   and `:-moz-last-node`, user agent sheet only (`compile.rs`);
//! - class and ID selectors match ASCII case-insensitively (`has_class`);
//! - an HTML `table` that sets no `color` takes `body`'s (`fg_parent`);
//! - text decorations do not reach into an HTML `table` (`decor_set`);
//! - a percentage height whose containing block's height is `auto` is of
//!   the nearest block above with a height, the edges between not counted
//!   (the reference engine's `CalcQuirkContainingBlockHeight`; `pct_height.rs`), `body`'s
//!   of the viewport where `html` has no edges above or below.
//!
//! Refused, located: the line height quirk (a line with no text: an
//! atomic inline; an inline box with no text and no vertical edges of
//! another font, line height or alignment than its parent, or in a block
//! with no text; a `<br>` alone on its line); an `li` outside a list (its marker inside); a table cell's
//! `height` with vertical edges (its border box's there); a hashless
//! colour or unitless size the reference browser takes there; a percentage height that
//! reaches the viewport past `body` or past `html`'s edges. Limited-quirks
//! (almost standards) doctypes stay refused with the other identifiers.

use super::*;

/// The reference browser's quirk stylesheet for the elements Prism admits, after the user
/// agent sheet (`parse_ua`).
pub(super) const QUIRK_SHEET: &[u8] = msg!(b"table{text-align:start;white-space:normal;line-height:normal;font-size:medium;font-weight:400;font-style:normal}:is(body,td,th)>:is(p,dl,h1,h2,h3,h4,pre,ul,ol):-moz-first-node{margin-top:0}:is(td,th)>p:-moz-last-node{margin-bottom:0}li>:is(ul,ol):-moz-first-node{padding-top:1em}");

/// A quirk Prism does not render.
pub(super) const QUIRK: &[u8] = msg!(b"a quirks-mode quirk Prism does not render (line height, `li` marker, cell height, empty block, hashless colour, unitless size, viewport percentage)");

/// Whether the reference browser takes value `v` of property `p`, which standards mode
/// drops (`unparsed`), in quirks mode: a hashless colour (three or six hex
/// digits) or a number where a size is (refused where unsure).
pub(super) fn quirky(p: &[u8], v: &[u8]) -> bool {
    if colour::colour_prop(p) {
        matches!(v.len(), 3 | 6) && v.iter().all(u8::is_ascii_hexdigit)
    } else {
        v.first().is_some_and(u8::is_ascii_digit)
    }
}

impl C {
    /// After every element's rows: the quirks Prism refuses (see the
    /// module's comment).
    pub(super) fn quirk_checks(&mut self) {
        if !self.quirks {
            return;
        }
        for e in 0..self.nel as u16 {
            let el = self.els[e as usize];
            if el.skip || el.anon {
                continue;
            }
            let p = self.layout_parent(e);
            let pe = if p == NO { el } else { self.els[p as usize] };
            let inline = p != NO && matches!(pe.kind, K_TEXT | K_RUN);
            let flat = el.st_pad[0] | el.st_pad[2] | el.st_border[0] | el.st_border[2] == 0;
            // In a line: an atomic inline, a `<br>` alone, an inline box
            // with no text of its own font or alignment, or alone.
            let bad = inline
                && (el.kind != K_RUN && el.any_float == 0 && !out_of_flow(el.st_position)
                    || el.is_br && self.br_alone(p, e)
                    || !el.is_br
                        && flat
                        && !self.has_line(e)
                        && (el.font_ix != pe.font_ix
                            || el.st_lh != pe.st_lh
                            || !self.has_line(self.text_root(e)) && self.on_line(e)
                            || self.sets(e, false, false, |p, _| p == b"vertical-align")))
                || self.bare_first(e)
                || self.cell(e)
                    && !flat
                    && !el.st_border_box
                    && self.sets(e, false, false, |p, v| p == b"height" && v != b"auto");
            if bad {
                self.error(el.pos, QUIRK);
            }
        }
    }

    /// Whether `<br>` `e` in `p` is alone on its line: first in `p`, or
    /// after another `<br>` (blank text between).
    fn br_alone(&self, p: u16, e: u16) -> bool {
        let (mut c, mut alone) = (self.els[p as usize].first, true);
        while c != e && c != NO {
            let ce = self.els[c as usize];
            if !ce.skip && (!ce.anon || !self.blank(ce.text)) {
                alone = ce.is_br;
            }
            c = ce.next;
        }
        alone
    }

    /// Whether `e` is a block the quirk sheet's first and last node rules
    /// take that holds only white space (whose other margin the reference browser drops
    /// too where it is the first or last node: refused).
    fn bare_first(&mut self, e: u16) -> bool {
        let p = self.els[e as usize].parent;
        p != NO
            && words(
                b"p dl h1 h2 h3 h4 pre ul ol",
                self.bytes(self.els[e as usize].tag),
            )
            && matches!(
                as_word(self.bytes(self.els[p as usize].tag)),
                "body" | "td" | "th"
            )
            && self.empty_cond(e, 1) == Cond::True
    }

    /// The element `color` inherits from after `p`: an HTML `table` that
    /// sets none takes `body`'s in quirks mode (the reference engine's
    /// `-moz-inherit-from-body-quirk`), else `p`'s parent.
    pub(super) fn fg_parent(&mut self, p: u16) -> u16 {
        if self.quirks
            && self.body != NO
            && self.tag_is(p, b"table")
            && !self.sets(p, false, false, |p, _| p == b"color")
        {
            return self.body;
        }
        self.inh_parent(p)
    }
}
