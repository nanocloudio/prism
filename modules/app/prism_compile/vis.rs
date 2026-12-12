//! `visibility` (CSS Display 3 §4, CSS 2 §11.2): a `hidden` box is laid
//! out but draws nothing of its own and is not hit; it inherits, so a
//! descendant that is `visible` draws (and is hit) again. `collapse` is
//! `hidden` on what is not a table part or a flex item.
//!
//! The compiler lowers it into rows, no session code (`hidden_row`): the
//! topmost hidden box of a subtree with nothing visible in it is drawn at
//! `opacity: 0` (nothing of it shows: its text, borders, pictures, list
//! markers, shadows); a hidden inline box, `body`, or a box holding
//! something visible draws its background, borders and text transparent;
//! the topmost hidden box is not hit (`pointer-events: none`), a visible
//! box under it is again (`auto`). The reference browser draws the canvas from
//! `html`'s or `body`'s background though they are hidden (measured), as
//! Prism does: the canvas is no box's.
//!
//! Refused, located: `visibility` under a condition; `collapse` on a table
//! part or a flex item; a value Prism does not know; a hidden box drawn
//! transparent with a background image, effects, a picture or a text
//! decoration; a hidden box that is interactive (a link, a control or a
//! command: focus would reach it), scrolls, is animated, or is an `<svg>`
//! (its content may show itself); a visible box under a hidden one in a
//! document that sets `pointer-events`.

use super::*;

/// `El::vis`: its computed `visibility` is `hidden`.
pub(super) const VIS_HIDDEN: u8 = 1;
/// An ancestor is hidden.
const VIS_UNDER: u8 = 2;
/// A box under it is visible under a hidden one.
const VIS_SHOWS: u8 = 4;
/// It, or a box it is in, is drawn at `opacity: 0`.
const VIS_COVER: u8 = 8;
/// It is the box drawn at `opacity: 0`.
const VIS_OPA: u8 = 16;
/// Its computed `visibility` is `collapse`.
const VIS_COLLAPSE: u8 = 32;

impl C {
    /// Whether `e` is a table part or a flex item (where `collapse` is
    /// not `hidden`).
    fn vis_part(&self, e: u16) -> bool {
        let lp = self.layout_parent(e);
        let pk = if lp == NO {
            NO as u8
        } else {
            self.els[lp as usize].kind
        };
        matches!(self.els[e as usize].kind, K_TABLE | K_TGROUP | K_TROW)
            || matches!(pk, K_TROW | K_ROW | K_COLUMN)
    }

    /// Every element's computed `visibility`, parents first (as `fonts`),
    /// then which boxes hold a visible one, then which are drawn at
    /// `opacity: 0`.
    pub(super) fn visibility(&mut self) {
        if !self.decls[..self.ndecl]
            .iter()
            .any(|d| self.bytes(d.prop) == b"visibility")
        {
            return;
        }
        let mut ms = [Match {
            spec: 0,
            order: 0,
            rule: 0,
            cond: Cond::True,
        }; MAX_MATCH];
        let mut next = self.pre_first();
        while next != NO {
            let e = next;
            next = self.pre_next(next);
            let el = self.els[e as usize];
            if el.split_of != NO {
                self.els[e as usize].vis = self.els[el.split_of as usize].vis;
                continue;
            }
            let p = self.inh_parent(e);
            let pv = if p == NO { 0 } else { self.els[p as usize].vis };
            let mut hidden = pv & VIS_HIDDEN != 0;
            let mut collapse = pv & VIS_COLLAPSE != 0;
            let mut said = false;
            let n = if el.anon { 0 } else { self.matches(e, &mut ms) };
            for m in ms.iter().take(n).copied() {
                let rule = self.rules[m.rule as usize];
                for d in rule.decl..rule.decl + rule.ndecl {
                    let decl = self.decls[d as usize];
                    if self.bytes(decl.prop) != b"visibility" {
                        continue;
                    }
                    let part = self.vis_part(e);
                    let msg: &[u8] = match as_word(self.bytes(decl.val)) {
                        _ if m.cond != Cond::True => msg!(b"`visibility` applies under no condition in Prism (it is lowered when the document compiles)"),
                        "visible" | "initial" => {
                            (hidden, collapse) = (false, false);
                            continue;
                        }
                        "collapse" if part => msg!(b"`visibility: collapse` on a table part or a flex item is not laid out yet"),
                        "hidden" | "collapse" => {
                            hidden = true;
                            collapse = matches!(as_word(self.bytes(decl.val)), "collapse");
                            continue;
                        }
                        "inherit" | "unset" => {
                            hidden = pv & VIS_HIDDEN != 0;
                            collapse = pv & VIS_COLLAPSE != 0;
                            continue;
                        }
                        _ => msg!(b"`visibility` is `visible`, `hidden` or `collapse`"),
                    };
                    said = true;
                    self.error(decl.pos, msg);
                }
            }
            // `collapse` inherited by a table part or a flex item collapses
            // it too.
            if collapse && !said && !el.anon && self.vis_part(e) {
                self.error(
                    el.pos,
                    msg!(b"`visibility: collapse` on a table part or a flex item is not laid out yet"),
                );
            }
            let under = pv & (VIS_HIDDEN | VIS_UNDER) != 0;
            self.els[e as usize].vis = (hidden as u8 * VIS_HIDDEN)
                | (under as u8 * VIS_UNDER)
                | (collapse as u8 * VIS_COLLAPSE);
        }
        // The boxes holding a visible box under a hidden one.
        for e in 0..self.nel {
            if self.els[e].vis & (VIS_HIDDEN | VIS_UNDER) == VIS_UNDER {
                let mut a = self.els[e].parent;
                while a != NO {
                    self.els[a as usize].vis |= VIS_SHOWS;
                    a = self.els[a as usize].parent;
                }
            }
        }
        // The topmost hidden box of a subtree showing nothing: at
        // `opacity: 0`, where `opacity` is drawn (a box of the image, not
        // an inline box, nor the root; a table's parts draw their own).
        let layer = self.draws(vd::OP_LAYER);
        let mut next = self.pre_first();
        while next != NO {
            let e = next as usize;
            next = self.pre_next(next);
            let el = self.els[e];
            let p = el.parent;
            if p != NO && self.els[p as usize].vis & VIS_COVER != 0 {
                self.els[e].vis |= VIS_COVER;
            } else if el.vis & (VIS_HIDDEN | VIS_SHOWS) == VIS_HIDDEN
                && layer
                && !el.skip
                && e as u16 != self.body
                && !matches!(el.kind, K_RUN | K_TABLE | K_TGROUP | K_TROW)
            {
                self.els[e].vis |= VIS_COVER | VIS_OPA;
            }
        }
        if self.decls[..self.ndecl]
            .iter()
            .any(|d| self.bytes(d.prop) == b"pointer-events")
        {
            for e in 0..self.nel {
                if self.els[e].vis & (VIS_HIDDEN | VIS_UNDER) == VIS_UNDER {
                    self.error(
                        self.els[e].pos,
                        msg!(b"a visible box under a `visibility: hidden` one, in a document that sets `pointer-events`, is not hit as the browser hits it"),
                    );
                    break;
                }
            }
        }
    }

    /// The row lowering element `e`'s `visibility` (see the module's
    /// comment), last of its rows; refused where Prism would draw or hit
    /// what the reference browser does not.
    pub(super) fn hidden_row(&mut self, e: u16) {
        let el = self.els[e as usize];
        let v = el.vis;
        let p = el.parent;
        let pv = if p == NO { 0 } else { self.els[p as usize].vis };
        let mut r = ROW0;
        if v & VIS_HIDDEN == 0 {
            // Visible under a hidden box: hit again.
            if v & VIS_UNDER != 0 && pv & VIS_HIDDEN != 0 {
                r.mask = M_POINTER;
                r.flags = RF_HIT;
                self.push_row(r, el.pos);
            }
            return;
        }
        let what: &[u8] = if self.sets_any(e, super::ctable::animated) {
            msg!(b"an animated or transitioned box under `visibility: hidden` is not drawn by Prism yet")
        } else if self.scroller(e as usize) || self.tag_is(e, b"svg") {
            msg!(b"a scroll container or an `<svg>` under `visibility: hidden` is not drawn by Prism yet")
        } else if v & VIS_COVER == 0
            && (el.any_bg_image
                || el.any_fx != 0
                || el.pic != NO
                || !matches!(
                    el.kind,
                    K_TEXT
                        | K_RUN
                        | K_BLOCK
                        | K_BOX
                        | K_ROW
                        | K_COLUMN
                        | K_GRID
                        | K_TROW
                        | K_TGROUP
                        | K_TABLE
                )
                || (matches!(el.kind, K_TEXT | K_RUN) && {
                    let mut set = [DECOR0; MAX_LINES];
                    self.decor_set(e, &mut set) != 0
                }))
        {
            msg!(b"a box under `visibility: hidden` holding a visible one, or an inline box, is drawn by Prism only where it has no background image, effect, picture or text decoration")
        } else {
            b""
        };
        if !what.is_empty() {
            self.error(el.pos, what);
            return;
        }
        if v & VIS_OPA != 0 {
            r.mask |= M_EFFECT;
            r.st.fx.set = EF_OPACITY;
            r.st.fx.opacity = 0;
        } else if v & VIS_COVER == 0 {
            // A row's or group's colour is its cells' (`cell_layers`).
            r.mask |= M_BORDER | M_FG;
            if !matches!(el.kind, K_TROW | K_TGROUP) {
                r.mask |= M_BG;
            }
            r.st.bg = [0; 4];
            r.st.fg = [0; 4];
            r.st.border_set = 15;
            if self.uses_gradients() {
                r.mask |= M_GRADIENT;
                r.grad_n = 0;
            }
        }
        if pv & VIS_HIDDEN == 0 {
            r.mask |= M_POINTER;
            r.flags = RF_NO_HIT;
        }
        self.push_row(r, el.pos);
    }
}
