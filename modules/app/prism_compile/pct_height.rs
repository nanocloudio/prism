//! Percentage heights in a block's flow: on a block-level box in a block
//! container and on an atomic inline (`inline-block`, `inline-flex`, an
//! inline image). CSS 2 §10.5 resolves a percentage `height` (§10.7 a
//! percentage `min-height` and `max-height`) against the height of the
//! containing block, the nearest block container's content box; where that
//! height depends on its content, `height` is `auto` (a limit none).
//!
//! Both are known when the document compiles where the containing block is
//! in normal flow: a px `height` (or one in `em`, `rem` or an absolute
//! unit) set under no condition (its edges too, under `box-sizing:
//! border-box`), a percentage one resolved so in turn against its own
//! containing block, `body`'s percentage of the viewport (`html` at
//! `100%`: as many `vh`), or none at all. The reference browser lays inline content out
//! in its block's own lines (no anonymous block between, as Prism has),
//! so the containing block is the nearest element. Refused besides: a
//! containing block that is a flex, grid or table item (its height may be
//! definite after flexing or stretching), absolutely positioned with no px
//! height, with a percentage or other height or limit, or one whose
//! height, limits or vertical edges change under a condition. A px height
//! is clamped by px limits first. An absolutely positioned box's
//! percentage is of its containing block's padding box, which the layout
//! resolves (not here).
//!
//! Also the other place an inline-level box's containing block decides its
//! geometry in a block's flow: an absolutely positioned box that was
//! inline-level (`inline_static`) takes an empty line's static position.

use super::*;

impl C {
    /// Percentage `sz` of the height of in-flow `e`'s containing block:
    /// px (or `vh`), or `auto` where that height is indefinite.
    pub(super) fn pct_height(&mut self, e: u16, sz: Sz) -> Result<Sz, &'static [u8]> {
        let cb = self.height_cb(e)?;
        Ok(match self.cb_height(cb, 0)? {
            None => Sz::AUTO,
            Some(h) => Sz {
                kind: h.kind,
                v: (h.v.max(0) as i64 * sz.v as i64 / 10_000) as i32,
            },
        })
    }

    /// Whether block `e` holds text, an image or a box with a length
    /// height anywhere: where it holds none, a positive percentage height that behaves as `auto` keeps
    /// The reference browser from collapsing margins through it (the reference engine's
    /// `IsSelfEmpty` counts the percentage as a size), which CSS 2 and
    /// Prism do.
    pub(super) fn holds_content(&mut self, e: u16) -> bool {
        let mut c = e;
        while c == e || c != NO && self.within(c, e) {
            let ce = self.els[c as usize];
            if !ce.skip
                && (ce.has_text && !self.blank(ce.text)
                    || ce.kind == K_IMAGE
                    || c != e && !ce.anon && self.sized(c))
            {
                return true;
            }
            c = self.pre_next(c);
        }
        false
    }

    /// Whether a rule gives `e` a `height` or `min-height` that is a
    /// length other than 0 (so `e` is not empty).
    fn sized(&mut self, e: u16) -> bool {
        [&b"height"[..], b"min-height"].into_iter().any(|p| {
            self.own_value(e, p).is_some_and(|v| {
                !v.ends_with(b"%") && !matches!(as_word(v), "0" | "0px" | "auto" | "none")
            })
        })
    }

    /// Whether margins could collapse through empty block `e`, where that
    /// moves something: a margin may meet its top and one its bottom.
    /// A side meets one where `e` sets a margin there, where the element
    /// next to it on that side (or anything in it) sets one, or where it
    /// has none there (its parent's side: taken as meeting one); text
    /// next to it is a line, which no margin crosses.
    pub(super) fn margins_meet(&mut self, e: u16) -> bool {
        let p = self.els[e as usize].parent;
        let mut kids = [NO; 2];
        let mut c = if p == NO {
            NO
        } else {
            self.els[p as usize].first
        };
        let mut before = true;
        while c != NO {
            let ce = self.els[c as usize];
            if c == e {
                before = false;
            } else if !(ce.skip || ce.anon && !ce.wrap && self.blank(ce.text)) {
                if before {
                    kids[0] = c;
                } else if kids[1] == NO {
                    kids[1] = c;
                }
            }
            c = ce.next;
        }
        let mut sides = [false; 2];
        for (k, side) in [&b"margin-top"[..], b"margin-bottom"]
            .into_iter()
            .enumerate()
        {
            let n = *fixed::at(&kids[..], k);
            sides[k] = n == NO
                || self.margined(e, side)
                || !self.els[n as usize].anon && {
                    let mut c = n;
                    let mut any = false;
                    while !any && (c == n || c != NO && self.within(c, n)) {
                        any = self.margined(c, b"margin-top") || self.margined(c, b"margin-bottom");
                        c = self.pre_next(c);
                    }
                    any
                };
        }
        sides[0] && sides[1]
    }

    /// Whether a rule gives `e` a margin on `side` (`margin-top` or
    /// `margin-bottom`) that is not 0, as written, or its shorthands one.
    fn margined(&mut self, e: u16, side: &[u8]) -> bool {
        [
            &b"margin"[..],
            side,
            b"margin-block",
            b"margin-block-start",
            b"margin-block-end",
        ]
        .into_iter()
        .any(|m| {
            self.own_value(e, m).is_some_and(|v| {
                v.split(|&c| c == b' ')
                    .any(|t| !t.is_empty() && !matches!(as_word(t), "0" | "0px"))
            })
        })
    }

    /// The element whose content box is `e`'s containing block.
    fn height_cb(&self, e: u16) -> Result<u16, &'static [u8]> {
        let mut cb = self.layout_parent(e);
        while cb != NO
            && (self.els[cb as usize].anon
                || self.els[cb as usize].skip
                || self.els[cb as usize].kind == K_RUN)
        {
            cb = self.layout_parent(cb);
        }
        if cb == NO {
            return Err(msg!(b"a percentage height with no containing block: "));
        }
        Ok(cb)
    }

    /// A length of `e`'s in fx: px, `em`, `rem` or an absolute unit.
    pub(super) fn height_len(&mut self, e: u16, v: &[u8]) -> Option<i32> {
        let mut b = [0u8; 64];
        let v = if has_em(v) && !has_ch(v) && !has_unit(v, b"ex") {
            let em = self.els[e as usize].font.size;
            let n = em_to_px(v, em, self.rem_of(e), (None, None), &mut b)?;
            fixed::at(&b, ..n)
        } else {
            v
        };
        px_fx(v)
    }

    /// The height of `cb`'s content box when it is definite before layout:
    /// px or `vh`; `None` where it depends on content.
    fn cb_height(&mut self, cb: u16, depth: u8) -> Result<Option<Sz>, &'static [u8]> {
        let root = cb == self.body;
        let up = self.layout_parent(cb);
        let flow =
            root || (up != NO && matches!(self.els[up as usize].kind, K_BLOCK | K_TEXT | K_RUN));
        if !flow || depth > 8 {
            return Err(msg!(b"a percentage height whose containing block is a flex, grid or table item is not resolved in Prism: "));
        }
        if self.ratio_height(cb) {
            return Err(msg!(b"a percentage height whose containing block's height its `aspect-ratio` gives is not resolved in Prism: "));
        }
        // Under no condition: its height, limits and vertical edges.
        let mut ms = [Match {
            spec: 0,
            order: 0,
            rule: 0,
            cond: Cond::True,
        }; MAX_MATCH];
        let n = self.matches(cb, &mut ms);
        for m in (*fixed::at(&ms[..], ..n))
            .iter()
            .filter(|m| m.cond != Cond::True)
        {
            let rule = self.rules[m.rule as usize];
            for k in rule.decl..rule.decl + rule.ndecl {
                let p = self.bytes(self.decls[k as usize].prop);
                if p.ends_with(b"height")
                    || p.starts_with(b"padding")
                    || p.starts_with(b"border")
                    || p == b"box-sizing"
                {
                    return Err(msg!(b"a percentage height whose containing block's height or edges change under a condition: "));
                }
            }
        }
        // Its limits clamp a px height; an auto one stays indefinite.
        let mut lims = [0, i32::MAX];
        for (k, lim) in [&b"min-height"[..], b"max-height"].into_iter().enumerate() {
            let mut vb = [0u8; 64];
            let vn = match self.own_value(cb, lim) {
                Some(v) if !matches!(as_word(v), "auto" | "none") && v.len() <= 64 => {
                    fixed::put(&mut vb, 0, v);
                    v.len()
                }
                Some(v) if v.len() > 64 => usize::MAX,
                _ => continue,
            };
            match vb.get(..vn).and_then(|v| self.height_len(cb, v)) {
                Some(fx) => (*fixed::at_mut(&mut lims[..], k)) = fx,
                None => {
                    return Err(msg!(
                        b"a percentage height whose containing block's height limits are not px: "
                    ))
                }
            }
        }
        let mut vb = [0u8; 64];
        let vn = match self.own_value(cb, b"height") {
            Some(v) if !matches!(as_word(v), "auto") && v.len() <= 64 => {
                fixed::put(&mut vb, 0, v);
                v.len()
            }
            Some(v) if v.len() > 64 => usize::MAX,
            _ => 0,
        };
        let v = vb.get(..vn).unwrap_or(b"?");
        let abs = out_of_flow(self.els[cb as usize].st_position);
        let h = if v.is_empty() {
            if abs {
                return Err(msg!(b"a percentage height whose containing block is absolutely positioned with no px height: "));
            }
            // Quirks mode: the nearest block above with a height, the
            // viewport past `body` (refused; `quirks.rs`).
            if self.quirks {
                if root {
                    return Err(quirks::QUIRK);
                }
                let up = self.height_cb(cb)?;
                return self.cb_height(up, depth + 1);
            }
            return Ok(None);
        } else if let Some(fx) = self.height_len(cb, v) {
            Sz::px(fx)
        } else if let (Some(p), false) = (pct(v), abs) {
            // `body`'s of `html`'s: the viewport's at `100%`, else auto.
            let base = if root {
                if self.html_screen {
                    Some(Sz {
                        kind: SZ_VH,
                        v: 10_000,
                    })
                } else if self.html_height {
                    return Err(msg!(b"`body`'s percentage height is of `html`'s, which Prism takes only as `100%`: "));
                } else if self.quirks {
                    // Quirks mode: the viewport's, less `html`'s edges.
                    if self.root_margin[0]
                        | self.root_margin[2]
                        | self.root_pad[0]
                        | self.root_pad[2]
                        != 0
                    {
                        return Err(quirks::QUIRK);
                    }
                    Some(Sz {
                        kind: SZ_VH,
                        v: 10_000,
                    })
                } else {
                    None
                }
            } else {
                let up = self.height_cb(cb)?;
                self.cb_height(up, depth + 1)?
            };
            let Some(b) = base else {
                return Ok(None);
            };
            Sz {
                kind: b.kind,
                v: (b.v.max(0) as i64 * p as i64 / 10_000) as i32,
            }
        } else {
            return Err(msg!(b"a percentage height is resolved only against a px, `em` or percentage height (or none): "));
        };
        let border_box = matches!(
            self.own_value(cb, b"box-sizing").map(as_word),
            Some("border-box")
        );
        let el = &self.els[cb as usize];
        if border_box && el.st_vp & 15 != 0 {
            return Err(VP_STATIC);
        }
        let edges = if border_box {
            el.st_pad[0] + el.st_pad[2] + el.st_border[0] + el.st_border[2]
        } else {
            0
        };
        if h.kind != SZ_PX {
            // A share of the viewport, less nothing and clamped by nothing.
            if edges != 0 || lims != [0, i32::MAX] {
                return Err(msg!(b"a percentage height of the viewport's is resolved only where no edge or limit changes it: "));
            }
            return Ok(Some(h));
        }
        let h = h.v.min(lims[1]).max(lims[0]);
        Ok(Some(Sz::px((h - edges).max(0))))
    }
}

impl C {
    /// Whether absolutely positioned `e` was inline-level before it was
    /// blockified (CSS Display 3 §2.7): its static position is an inline
    /// box's (`document::NP_INLINE`). `display` under no condition: a
    /// condition sets only the element's own.
    pub(super) fn inline_static(&mut self, e: u16) -> bool {
        matches!(
            self.own_value(e, b"display").map(as_word),
            None | Some(
                "inline" | "inline-block" | "inline-flex" | "-webkit-inline-flex" | "inline-grid"
            )
        )
    }
}

/// Percentage `h` (hundredths) of `base` fx as the reference browser takes it: in
/// app units (60ths of a px), floored; `None`
/// unless `base` and the result are whole quarter px, which Prism's 64ths
/// hold exactly.
pub(super) fn pct_of(base: i32, h: i32) -> Option<i32> {
    let au = (base as i64)
        .checked_div(16)
        .filter(|q| q * 16 == base as i64)?
        * 15;
    let r = (au * h as i64).div_euclid(10_000);
    (r.rem_euclid(15) == 0).then_some((r / 15 * 16) as i32)
}

impl C {
    /// Margin or padding `v` of `e` (property `p`) where it is a
    /// percentage or `inherit`, as px into `out`: the bytes written. A
    /// percentage is of the width of `e`'s containing block (CSS 2 §8.3,
    /// §8.4, on every side), resolved here where that width is known
    /// (`cb_width`). `inherit` takes the parent's computed value: its px
    /// (its `em` resolved at the parent), where every margin and padding
    /// it has is a length set under no condition.
    pub(super) fn mp_value(
        &mut self,
        e: u16,
        p: &[u8],
        v: &[u8],
        out: &mut [u8],
    ) -> Result<usize, &'static [u8]> {
        const LONG: &[u8] = msg!(b"a margin or padding is at most four values: ");
        const QUARTER: &[u8] = msg!(b"a percentage margin or padding is resolved where it and its containing block's width are whole quarter px: ");
        let pad = p.starts_with(b"padding");
        let mut n = 0;
        if v.eq_ignore_ascii_case(b"inherit") {
            let up = self.els[e as usize].dparent;
            if up == NO || !self.mp_plain(up, 0) {
                return Err(msg!(b"`inherit` of a margin or padding is resolved where the parent's margins and paddings are lengths under no condition (not percentages or `auto`): "));
            }
            let el = &self.els[up as usize];
            if el.st_vp != 0 {
                return Err(VP_STATIC);
            }
            let src = if pad { el.st_pad } else { el.st_margin };
            let all = matches!(as_word(p), "margin" | "padding");
            let sides = if all {
                0..4
            } else {
                side_of(p)..side_of(p) + 1
            };
            for s in sides {
                if n > 0 {
                    *out.get_mut(n).ok_or(LONG)? = b' ';
                    n += 1;
                }
                n = put_px((*fixed::at(&src[..], s)) as i64, out, n).ok_or(LONG)?;
            }
            return Ok(n);
        }
        let w = self.cb_width(e)?;
        for (k, t) in v.split(|&c| c == b' ').enumerate() {
            if k > 0 {
                *out.get_mut(n).ok_or(LONG)? = b' ';
                n += 1;
            }
            let (neg, u) = match t.strip_prefix(b"-") {
                Some(u) => (true, u),
                None => (false, t),
            };
            n = match pct(u) {
                Some(h) => {
                    let fx = pct_of(w, h).ok_or(QUARTER)?;
                    put_px(if neg { -fx } else { fx } as i64, out, n).ok_or(LONG)?
                }
                None => {
                    let d = out.get_mut(n..n + t.len()).ok_or(LONG)?;
                    d.copy_from_slice(t);
                    n + t.len()
                }
            };
        }
        Ok(n)
    }

    /// Whether every margin and padding `e`'s rules set is a length (or
    /// inherits one) under no condition: its `st_margin` and `st_pad` are
    /// what a child inherits.
    fn mp_plain(&mut self, e: u16, depth: u8) -> bool {
        let mut ms = [Match {
            spec: 0,
            order: 0,
            rule: 0,
            cond: Cond::True,
        }; MAX_MATCH];
        let n = self.matches(e, &mut ms);
        let mut inherits = false;
        for m in fixed::at(&ms, ..n) {
            let rule = self.rules[m.rule as usize];
            for k in rule.decl..rule.decl + rule.ndecl {
                let d = self.decls[k as usize];
                let p = self.bytes(d.prop);
                if !(p.starts_with(b"margin") || p.starts_with(b"padding")) {
                    continue;
                }
                let v = self.bytes(d.val);
                if m.cond != Cond::True
                    || v.split(|&c| c == b' ')
                        .any(|t| t.ends_with(b"%") || t.eq_ignore_ascii_case(b"auto"))
                {
                    return false;
                }
                inherits |= v.eq_ignore_ascii_case(b"inherit");
            }
        }
        let up = self.els[e as usize].dparent;
        !inherits || depth < 8 && up != NO && self.mp_plain(up, depth + 1)
    }

    /// The width of the containing block of `e` (in a block's flow, not
    /// absolutely positioned) when it is known before layout, fx.
    pub(super) fn cb_width(&mut self, e: u16) -> Result<i32, &'static [u8]> {
        let el = self.els[e as usize];
        if out_of_flow(el.st_position)
            || !matches!(el.kind, K_BLOCK | K_TEXT | K_RUN | K_BOX | K_IMAGE)
        {
            return Err(msg!(b"a percentage margin or padding is resolved only on a box in a block's flow (not a table part, flex or grid item, or absolutely positioned): "));
        }
        let cb = self.height_cb(e).map_err(|_| CB_WIDTH)?;
        self.inner_width(cb, 0)
    }

    /// The width of `cb`'s content box when it is known before layout: a
    /// px (`em`, absolute) width, a percentage of a known one, or `auto`
    /// on a block in a block's flow (its containing block's less its
    /// margins, borders and padding), with no limit and nothing of it set
    /// under a condition.
    pub(super) fn inner_width(&mut self, cb: u16, depth: u8) -> Result<i32, &'static [u8]> {
        let c = self.els[cb as usize];
        let up = self.layout_parent(cb);
        let upk = if up == NO {
            NO as u8
        } else {
            self.els[up as usize].kind
        };
        // Its horizontal sides (`El::st_vp`).
        if c.st_vp & 0xAA != 0 {
            return Err(VP_STATIC);
        }
        if depth > 8 || !matches!(c.kind, K_BLOCK | K_TEXT) || !matches!(upk, K_BLOCK | K_TEXT) {
            return Err(CB_WIDTH);
        }
        let mut ms = [Match {
            spec: 0,
            order: 0,
            rule: 0,
            cond: Cond::True,
        }; MAX_MATCH];
        let n = self.matches(cb, &mut ms);
        for m in fixed::at(&ms, ..n) {
            let rule = self.rules[m.rule as usize];
            for k in rule.decl..rule.decl + rule.ndecl {
                let p = self.bytes(self.decls[k as usize].prop);
                let v = self.bytes(self.decls[k as usize].val);
                let limit = p.ends_with(b"-width")
                    && matches!(as_word(p), "min-width" | "max-width")
                    && !matches!(as_word(v), "auto" | "none" | "0" | "0px");
                if limit
                    || m.cond != Cond::True
                        && (p.ends_with(b"width")
                            || p.starts_with(b"padding")
                            || p.starts_with(b"border")
                            || p.starts_with(b"margin")
                            || p == b"box-sizing")
                {
                    return Err(CB_WIDTH);
                }
            }
        }
        let mut vb = [0u8; 64];
        let vn = match self.own_value(cb, b"width") {
            Some(v) if !matches!(as_word(v), "auto") && v.len() <= 64 => {
                fixed::put(&mut vb, 0, v);
                v.len()
            }
            Some(v) if v.len() > 64 => return Err(CB_WIDTH),
            _ => 0,
        };
        let edges = c.st_pad[1] + c.st_pad[3] + c.st_border[1] + c.st_border[3];
        let w = if vn == 0 {
            // `auto`: a block-level box in a block's flow, not floated.
            if cb == self.body || upk != K_BLOCK || c.any_float != 0 || out_of_flow(c.st_position) {
                return Err(CB_WIDTH);
            }
            let outer = self.height_cb(cb).map_err(|_| CB_WIDTH)?;
            self.inner_width(outer, depth + 1)? - c.st_margin[1] - c.st_margin[3] - edges
        } else {
            let v = fixed::at(&vb, ..vn);
            let w = match self.height_len(cb, v) {
                Some(fx) => fx,
                None => {
                    let h = pct(v).ok_or(CB_WIDTH)?;
                    let outer = self.height_cb(cb).map_err(|_| CB_WIDTH)?;
                    let base = self.inner_width(outer, depth + 1)?;
                    pct_of(base, h).ok_or(CB_WIDTH)?
                }
            };
            if c.st_border_box {
                w - edges
            } else {
                w
            }
        };
        Ok(w.max(0))
    }
}

impl C {
    /// What a percentage in a math function of property `p` of `e` is of,
    /// in px, where it is known when the document compiles and whole
    /// quarter px (CSS Values 4 §10.9: the containing block's width for
    /// widths, margins, paddings and horizontal offsets, its height for
    /// heights; the block's own width for `text-indent`); `Ok(None)` for a
    /// height whose containing block's height is indefinite (the
    /// percentage behaves as `auto`, CSS 2 §10.5).
    pub(super) fn calc_basis(&mut self, e: u16, p: &[u8]) -> Result<Option<f64>, ()> {
        let el = self.els[e as usize];
        let fx = match as_word(p) {
            "height" | "min-height" | "max-height" => {
                if out_of_flow(el.st_position) {
                    return Err(());
                }
                let cb = self.height_cb(e).map_err(|_| ())?;
                match self.cb_height(cb, 0).map_err(|_| ())? {
                    None => return Ok(None),
                    Some(h) if h.kind == SZ_PX => h.v,
                    _ => return Err(()),
                }
            }
            "text-indent" => self.inner_width(e, 0).map_err(|_| ())?,
            "width" | "min-width" | "max-width" | "left" | "right" => {
                self.cb_width(e).map_err(|_| ())?
            }
            _ if p.starts_with(b"margin") || p.starts_with(b"padding") => {
                self.cb_width(e).map_err(|_| ())?
            }
            _ => return Err(()),
        };
        if fx & 15 != 0 {
            return Err(());
        }
        Ok(Some(fx as f64 / FX as f64))
    }
}

/// Why a percentage margin or padding's containing block width is not
/// known before layout.
const CB_WIDTH: &[u8] = msg!(b"a percentage margin or padding is resolved against a containing block in a block's flow whose width is px, `em`, an absolute length, a percentage of one, or `auto` in such a block, with no limit or condition: ");
