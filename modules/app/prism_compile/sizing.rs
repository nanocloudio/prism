//! Intrinsic size keywords (CSS Sizing 3 §3.2): `min-content`,
//! `max-content` and `fit-content` (`-moz-fit-content`, its alias in
//! The reference browser) as the reference browser gives them.
//!
//! In the block axis (`height`, `min-height`, `max-height`) the reference browser
//! takes each as the property's initial value (`auto`, or `none` for a
//! maximum) on a box in a block's flow, an atomic inline and a column's
//! item: that is what is written. A row's item (its height across) or an
//! absolutely positioned box (between offsets on both sides) is not
//! stretched by one, which Prism does not do: refused.
//!
//! In the inline axis the layout resolves them, from the content widths it
//! measures before it places anything (`layout.rs` `keywords`): the
//! compiler writes the keywords in the grid fields no other box reads
//! (`document::KW_SHIFT`) and a placeholder in each size they replace.
//! `min-content` and `max-content` are those widths; `fit-content` as a
//! width is `auto` within limits of both (the box stretched, or shrunk to
//! fit, comes out at `min(max-content, max(min-content, available))`), so
//! admitted with no other width limit and not on a row's item, whose base
//! size the reference browser takes from it; as a limit it is `min-content` (minimum) or
//! `max-content` (maximum), which is the same where the width is `auto`
//! (admitted only there). `fit-content(<length>)` and `stretch` the reference browser
//! does not parse (`unparsed`).
//!
//! Refused, located: a keyword width on a replaced element, a table, a grid
//! or a box with `aspect-ratio`, or set under a condition.

use super::*;

const WHY_KIND: &[u8] = msg!(b"an intrinsic size keyword is admitted on a block, a block of text or a flex container (not a replaced element, table or grid): ");
const WHY_COND: &[u8] = msg!(
    b"an intrinsic size keyword on a box whose widths or width limits change under a condition: "
);

/// `v` as an intrinsic size keyword (`KW_*`), or 0.
fn content_kw(v: &[u8]) -> u8 {
    match as_word(v) {
        "min-content" => KW_MIN,
        "max-content" => KW_MAX,
        "fit-content" | "-moz-fit-content" => KW_FIT,
        _ => 0,
    }
}

/// A `min-width` or `max-width` other than a keyword and not neutral.
const KW_PX_MIN: u8 = 64;
const KW_PX_MAX: u8 = 128;

impl C {
    /// Size or limit `p` of element `e` (a `pkind` parent's child; `abs`
    /// absolutely positioned, `atom` an atomic inline) given `v` by a
    /// row (`cond` under a condition): an intrinsic size keyword's
    /// placeholder (the module's doc), `None` for any other value, whose
    /// width keyword it clears. `slot` is the keyword's place in `st_kw`:
    /// 0 the width, 2 the minimum, 4 the maximum.
    pub(super) fn keyword_size(
        &mut self,
        e: u16,
        p: &[u8],
        v: &[u8],
        (pkind, abs, atom): (u8, bool, bool),
        cond: bool,
        slot: u8,
    ) -> Result<Option<Sz>, &'static [u8]> {
        let k = content_kw(v);
        let el = &mut self.els[e as usize];
        if !p.ends_with(b"width") {
            if k == 0 {
                return Ok(None);
            }
            // Not stretched: its content's height (`Size::CONTENT`, which
            // the layout takes so across a row and between offsets).
            // Between offsets, a limit is its initial value (the reference browser).
            if abs && slot != 0 {
                return Ok(Some(Sz::AUTO));
            }
            if abs || pkind == K_ROW {
                return Ok(Some(Sz {
                    kind: SZ_CONTENT,
                    v: 0,
                }));
            }
            if !(atom || matches!(pkind, K_BLOCK | K_COLUMN)) {
                return Err(msg!(b"an intrinsic size keyword in the block axis is admitted in a block's flow, on a line and on a flex item or an absolutely positioned box: "));
            }
            return Ok(Some(Sz::AUTO));
        }
        if cond {
            el.kw_cond = true;
            return if k == 0 { Ok(None) } else { Err(WHY_COND) };
        }
        let px = match slot {
            2 => KW_PX_MIN,
            4 => KW_PX_MAX,
            _ => 0,
        };
        el.st_kw &= !(3 << slot | px);
        if k == 0 {
            let neutral = matches!(as_word(v), "auto" | "none" | "0" | "0px");
            if !neutral {
                el.st_kw |= px;
            }
            return Ok(None);
        }
        if !matches!(el.kind, K_BLOCK | K_TEXT | K_ROW | K_COLUMN) || el.pic != NO {
            return Err(WHY_KIND);
        }
        if k == KW_FIT && pkind == K_ROW && !abs {
            return Err(msg!(
                b"`fit-content` on a row's flex item, whose base size the browser takes from it: "
            ));
        }
        el.st_kw |= k << slot;
        // A `fit-content` width is `auto` within limits the layout sets.
        Ok(Some(if k == KW_FIT && slot == 0 {
            Sz::AUTO
        } else {
            Sz {
                kind: SZ_CONTENT,
                v: 0,
            }
        }))
    }

    /// The row with element `e`'s intrinsic size keywords for the layout,
    /// after its own rules' rows (the module's doc).
    pub(super) fn keyword_row(&mut self, e: u16, pkind: u8) {
        let el = self.els[e as usize];
        let k = el.st_kw;
        if k & 63 == 0 {
            return;
        }
        let w = k & 3;
        let fit_limit = k >> 2 & 3 == KW_FIT || k >> 4 & 3 == KW_FIT;
        let ratio = self
            .own_value(e, b"aspect-ratio")
            .is_some_and(|v| v != b"auto");
        let why: &[u8] = if el.kw_cond {
            WHY_COND
        } else if ratio {
            msg!(b"an intrinsic size keyword on a box with `aspect-ratio`: ")
        } else if matches!(w, KW_MIN | KW_FIT) && self.leads_preserved(e) {
            msg!(b"`min-content` or `fit-content` on a box whose text starts with preserved white space that wraps: the browser hangs it where a line holds only it, which Prism does not: ")
        } else if w == KW_FIT && k & (KW_PX_MIN | KW_PX_MAX) != 0 {
            msg!(b"`fit-content` as a width with another width limit: ")
        } else if fit_limit
            && (w != 0 || el.st_width || (pkind == K_ROW && !out_of_flow(el.st_position)))
        {
            msg!(b"`fit-content` as a width limit where the width is not `auto`, or on a row's flex item: ")
        } else {
            b""
        };
        if !why.is_empty() {
            self.error(el.pos, why);
            return;
        }
        let mut row = ROW0;
        row.mask = M_GRID;
        row.cell_extra = ((k & 63) as i32) << KW_SHIFT;
        if w == KW_FIT {
            // The limits the layout sets, so the box has them to set.
            let c = Sz {
                kind: SZ_CONTENT,
                v: 0,
            };
            row.mask |= M_LIMITS;
            if pkind == K_ROW || out_of_flow(el.st_position) {
                row.limits |= LIM_MIN_MAIN | LIM_MAX_MAIN;
                (row.min_main, row.max_main) = (c, c);
            } else {
                row.limits |= LIM_MIN_CROSS | LIM_MAX_CROSS;
                (row.min_cross, row.max_cross) = (c, c);
            }
        }
        self.push_row(row, el.pos);
    }

    /// Refuse a `max-content` or `fit-content` keyword on a box holding a
    /// float with inline content after it (`float_text`), once every
    /// element's floats are known (`float_refusals`).
    pub(super) fn keyword_floats(&mut self) {
        for e in 0..self.nel as u16 {
            let el = self.els[e as usize];
            let k = el.st_kw;
            let w = k & 3;
            if !el.skip
                && (matches!(w, KW_MAX | KW_FIT) || k >> 2 & 3 == KW_MAX || k >> 4 & 3 >= KW_MAX)
                && self.float_text(e)
            {
                self.error(el.pos, msg!(b"`max-content` or `fit-content` on a box holding a float with inline content after it, whose widths the browser adds on one line"));
            }
        }
    }

    /// Whether a box in `e` (or `e`) has a float with inline content after
    /// it, no box clearing between them: Prism's content width takes the
    /// wider, the reference browser's their sum (`layout.rs` `content_of`).
    fn float_text(&self, e: u16) -> bool {
        (0..self.nel as u16)
            .filter(|&p| p == e || self.within(p, e))
            .any(|p| {
                let (mut c, mut seen) = (self.els[p as usize].first, false);
                while c != NO {
                    let ce = &self.els[c as usize];
                    c = ce.next;
                    if ce.skip {
                        continue;
                    }
                    if ce.st_clear != 0 {
                        seen = false;
                    }
                    if ce.any_float != 0 {
                        seen = true;
                    } else if seen && (ce.anon || ce.wrap || ce.kind == K_TEXT || ce.kind == K_RUN)
                    {
                        return true;
                    }
                }
                false
            })
    }

    /// Whether element `e`'s first text (down its first children) starts
    /// with white space (or a character reference, which may be) that its
    /// `white-space` preserves and wraps.
    fn leads_preserved(&self, e: u16) -> bool {
        let ws = self.eff_ws(e);
        if matches!(ws & WS_COLLAPSE, WS_NORMAL | WS_PRE_LINE) || ws & WS_NOWRAP != 0 {
            return false;
        }
        let mut a = e;
        for _ in 0..16 {
            let el = &self.els[a as usize];
            if el.has_text {
                return self
                    .bytes(el.text)
                    .first()
                    .is_some_and(|&c| matches!(c, b' ' | b'\t' | b'\n' | b'\r' | b'&'));
            }
            if el.first == NO {
                return false;
            }
            a = el.first;
        }
        false
    }
}
