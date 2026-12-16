//! Paged media (CSS Paged Media 3, CSS Fragmentation 3): a document compiled `paged` is laid out in pages, as
//! The reference browser prints it, by a consumer that renders pages (the CLI's
//! `--pages`, the WPT `page` lane), never a session.
//!
//! What is laid out, all decided here, so the image carries it:
//!
//! - Each page's box: the `size` (px, `in`, `letter`) and `margin` (px or
//!   `in`) of the `@page` rules that match it, unnamed, by its page name or
//!   `:first` (the document's first page), by specificity then order;
//!   else the `paged` param's (the paper). The page area is the box less
//!   its margins; the root's background covers the page area, as the reference browser
//!   paints it, and nothing paints the margins. The reference browser prints every
//!   page on a sheet the unnamed page's size, turned to the page's
//!   orientation, the page box at its corner (`page_boxes`); it draws no
//!   page box `border`, `background`, `padding` and the like, admitted as
//!   nothing.
//! - Forced breaks and page names, at any depth of block flow from
//!   `body` (`page_walk`), as the reference browser prints them: every
//!   `break-before` (and CSS 2's `page-break-*`) `page` or `always` begins
//!   a page, even at the document's start or right after another break (a
//!   blank page, measured); the `break-after`s ending at one place begin
//!   one, and so does a change of page name between siblings (CSS Paged
//!   Media 3 §4.2's start and end page values; `page`), unless nothing with
//!   a block size is on the page yet. A box broken across pages is laid
//!   out on each page with its children there; margins at a later page's
//!   top and at every page's end are truncated (the reference browser truncates a
//!   box's top margin after a forced break, where CSS Fragmentation 3 §5.2
//!   keeps it: measured by printing), and `body`'s top margin is on the
//!   first page only.
//!
//! Refused with a location: an `@page` selector other than a name and
//! `:first`, a margin box (`@top-left` and the rest), another property in
//! `@page`, a page size that is not whole CSS px, a page box larger than
//! its sheet (the reference browser scales it down), a viewport-percentage length where
//! a page area is not the paper's (the reference browser resolves it against the
//! paper's), a forced break to a `left`,
//! `right`, `recto` or `verso` page (a blank page between), one under a
//! condition or in a template, a forced break or page name outside block
//! flow (in flex, grid, table, inline or float boxes; a page name on a
//! flex item, or on or in an inline-block, is not used, as in the reference browser
//! 150), a box broken across
//! pages that draws or sizes a box (padding, borders, a background, a
//! height) or makes a formatting context, a fixed box or an absolutely
//! positioned one whose containing block is not on its page alone,
//! `html`'s margins, and `body`'s padding or border across
//! pages, and avoiding a break (`avoid`). Content taller than its page
//! is broken where pages are laid out (`Tree::page_end`, an unforced
//! break as the reference browser prints it), or refused there when it is known.
//!
//! Capability `paged` (`profile::CAP_PAGED`): the command line and the WPT
//! runner have it. No session does, so each refuses a paged image.
//!
//! On a screen, `@page` and the break properties do nothing (the reference browser
//! ignores them there), and are admitted as such; `@media print` holds on
//! a page and `@media screen` on a screen, and the other is refused.

use super::super::document::MAX_MONO;
use super::*;

/// Page boxes a document breaks into.
pub const MAX_PAGES: usize = super::super::document::MAX_PAGES;

/// `st_break` bits: a forced break before and after the element.
pub(super) const BRK_BEFORE: u8 = 1;
pub(super) const BRK_AFTER: u8 = 2;

/// A whole number of CSS px in fx from a page length: px or an absolute
/// unit (`abs_len`).
fn page_len(v: &[u8]) -> Option<i32> {
    if *v == *b"0" {
        return Some(0);
    }
    let fx = match abs_len(v)? {
        Some(fx) => fx,
        None => px_fx(v)?,
    };
    (fx & 63 == 0).then_some(fx)
}

/// Whether `v` is a page name (an identifier, not a CSS-wide keyword).
fn page_ident(v: &[u8]) -> bool {
    v.first()
        .is_some_and(|c| c.is_ascii_alphabetic() || *c == b'_')
        && v.iter()
            .all(|c| c.is_ascii_alphanumeric() || *c == b'-' || *c == b'_')
        && !matches!(as_word(v), "inherit" | "initial" | "unset" | "revert")
}

/// A page name's hash (FNV-1a; never 0, which is no name).
fn name_hash(v: &[u8]) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for &b in v {
        h = (h ^ b as u64).wrapping_mul(0x100_0000_01b3);
    }
    h | 1
}

/// `@page` rules a document holds.
pub const MAX_PAGE_RULES: usize = 16;

/// An `@page` rule: its page name (a hash, 0 for none), whether it is
/// `:first`'s, and the page box values it sets (`set`: a bit for each of
/// `v`'s width, height and margins).
#[derive(Clone, Copy, Default)]
pub(super) struct PageRule {
    name: u64,
    first: bool,
    set: u8,
    v: [i32; 6],
}

/// A document's `@page` rules, in order.
#[derive(Clone, Copy, Default)]
pub(super) struct PageRules {
    n: usize,
    r: crate::document::fixed::Arr<PageRule, MAX_PAGE_RULES>,
    /// Where a viewport-percentage length was first given (`page_units`).
    vp: Option<u32>,
}

/// The page boxes the pages section carries (`document::H_PAGES`): each
/// distinct box, and each part's (its pages from one forced break or
/// name change to the next), then the first page's.
#[derive(Clone, Copy)]
pub(super) struct PageTable {
    n: usize,
    boxes: [[i32; 6]; MAX_PAGES + 1],
    of: [u8; MAX_PAGES + 1],
    /// The monolithic boxes (`contain: size`; `page_contain`).
    mono: crate::document::fixed::Arr<u16, MAX_MONO>,
    nmono: usize,
    over: u16,
}

impl Default for PageTable {
    fn default() -> PageTable {
        PageTable {
            n: 0,
            boxes: [[0; 6]; MAX_PAGES + 1],
            of: [0; MAX_PAGES + 1],
            mono: crate::document::fixed::Arr([NO; MAX_MONO]),
            nmono: 0,
            over: NO,
        }
    }
}

impl C {
    /// The `paged` param: empty for a screen; else the page box `WxH` in
    /// px with `+M` its margins (default 0), or `letter` (8.5 x 11 in,
    /// 0.5 in margins, the reference browser's paper).
    pub fn set_paged(&mut self, v: &[u8]) {
        let v = trim(v);
        self.paged = !v.is_empty();
        self.page = [816, 1056, 48, 48, 48, 48].map(|p| p * 64);
        let (size, margin) = match v.iter().position(|&c| c == b'+') {
            Some(k) => (fixed::at(v, ..k), fixed::at(v, k + 1..)),
            None => (v, &b""[..]),
        };
        let px = |t: &[u8]| -> Option<i32> {
            let mut n = 0i32;
            for &c in t {
                if !c.is_ascii_digit() || n > 100_000 {
                    return None;
                }
                n = n * 10 + (c - b'0') as i32;
            }
            (!t.is_empty()).then_some(n * 64)
        };
        if let Some(k) = size.iter().position(|&c| c == b'x') {
            if let (Some(w), Some(h)) = (px(fixed::at(size, ..k)), px(fixed::at(size, k + 1..))) {
                self.page = [w, h, 0, 0, 0, 0];
            }
        }
        if let Some(m) = px(margin) {
            self.page[2..].copy_from_slice(&[m; 4]);
        }
        self.page_param = self.page;
    }

    /// An `@page` rule: `prelude` after `@page` (none, a page name,
    /// `:first`, or a name and `:first`), its declarations `body`, kept
    /// for the page boxes (`page_boxes`).
    pub(super) fn page_rule(&mut self, prelude: Span, body: Span, cond: bool, pos: u32) {
        if !self.paged {
            return;
        }
        let mut sb = [0u8; 64];
        let sel = trim(self.bytes(prelude));
        let sn = sel.len().min(64);
        fixed::put(&mut sb, 0, fixed::at(sel, ..sn));
        let (name, first) = match (*fixed::at(&sb[..], ..sn)).iter().position(|&c| c == b':') {
            Some(k) if (*fixed::at(&sb[..], k + 1..sn)).eq_ignore_ascii_case(b"first") => {
                (fixed::at(&sb, ..k), true)
            }
            Some(_) => (&b"-"[..], false),
            None => (fixed::at(&sb, ..sn), false),
        };
        let name = match as_word(name) {
            "" => 0,
            _ if page_ident(name) => name_hash(name),
            _ => {
                self.error(
                    pos,
                    msg!(b"`@page` with a selector other than a page name and `:first` (`:left`, `:right`, `:blank`, a list) is not laid out yet"),
                );
                return;
            }
        };
        if cond {
            self.error(pos, msg!(b"`@page` under `@media` is not laid out yet"));
            return;
        }
        if self.prules.n >= MAX_PAGE_RULES {
            self.error(pos, msg!(b"more `@page` rules than a document holds"));
            return;
        }
        let mut rule = PageRule {
            name,
            first,
            set: 0,
            v: [0; 6],
        };
        let d0 = self.ndecl;
        self.declarations(body, None);
        for k in d0..self.ndecl {
            let d = self.decls[k];
            let mut pb = [0u8; 16];
            let pn = (d.prop.n as usize).min(16);
            fixed::put(&mut pb, 0, fixed::at(self.bytes(d.prop), ..pn));
            let p = fixed::at(&pb, ..pn);
            let mut vb = [0u8; 64];
            let vn = (d.val.n as usize).min(64);
            fixed::put(&mut vb, 0, fixed::at(self.bytes(d.val), ..vn));
            let v = fixed::at(&vb, ..vn);
            let mut parts = [0i32; 4];
            let mut n = 0;
            let mut ok = true;
            for t in v.split(|&c| c == b' ').filter(|t| !t.is_empty()) {
                let l = match as_word(t) {
                    "letter" if *p == *b"size" && n == 0 => {
                        parts[1] = 1056 * 64;
                        n = 1;
                        Some(816 * 64)
                    }
                    "portrait" if *p == *b"size" && n == 2 => continue,
                    "auto" if *p == *b"size" && n == 0 => {
                        parts[..2].copy_from_slice(fixed::at(&self.page_param, ..2));
                        n = 2;
                        continue;
                    }
                    _ => page_len(t),
                };
                match l {
                    Some(l) if n < 4 && l >= 0 => {
                        parts[n] = l;
                        n += 1;
                    }
                    _ => ok = false,
                }
            }
            let (set, vals) = match as_word(p) {
                "size" if ok && (n == 1 || n == 2) => {
                    let h = if n == 1 { parts[0] } else { parts[1] };
                    (3, [parts[0], h, 0, 0, 0, 0])
                }
                "margin" if ok && n > 0 => {
                    let m = match n {
                        1 => [parts[0]; 4],
                        2 => [parts[0], parts[1], parts[0], parts[1]],
                        3 => [parts[0], parts[1], parts[2], parts[1]],
                        _ => parts,
                    };
                    (60, [0, 0, m[0], m[1], m[2], m[3]])
                }
                "margin-top" | "margin-right" | "margin-bottom" | "margin-left" if ok && n == 1 => {
                    let mut vals = [0; 6];
                    vals[2 + side_of(p)] = parts[0];
                    (4 << side_of(p), vals)
                }
                // What the reference browser does not draw on a page box (measured):
                // admitted, as nothing.
                _ if p.starts_with(b"border")
                    || p.starts_with(b"background")
                    || p.starts_with(b"padding")
                    || matches!(
                        as_word(p),
                        "visibility" | "color" | "opacity" | "box-shadow"
                    ) =>
                {
                    continue
                }
                _ if words(
                    b"size margin margin-top margin-right margin-bottom margin-left",
                    p,
                ) =>
                {
                    self.error(
                        d.pos,
                        msg!(b"a page's size and margins are whole CSS px (px, in, cm, mm, Q, pt, pc, `letter`)"),
                    );
                    continue;
                }
                _ => {
                    self.error_span(
                        d.pos,
                        msg!(b"`@page` sets only `size` and `margin` yet: "),
                        d.prop,
                        b"",
                    );
                    continue;
                }
            };
            for (b, &x) in vals.iter().enumerate() {
                if set & 1 << b != 0 {
                    (*fixed::at_mut(&mut rule.v[..], b)) = x;
                }
            }
            rule.set |= set;
        }
        self.ndecl = d0;
        self.prules.r[self.prules.n] = rule;
        self.prules.n += 1;
    }

    /// Note a viewport-percentage length (`vw`, `vh` and the rest; small,
    /// large and dynamic forms) in a declaration's value `v` at `pos`:
    /// The reference browser resolves them against the paper's page area (the
    /// `paged` param's; measured), not a page box `@page` sets.
    pub(super) fn page_units(&mut self, pos: u32, v: &[u8]) {
        let mut quoted = 0u8;
        for (k, &c) in v.iter().enumerate() {
            match c {
                b'"' | b'\'' if quoted == 0 => quoted = c,
                _ if c == quoted => quoted = 0,
                b'v' if quoted == 0 && k > 0 => {
                    let mut a = k - 1;
                    if matches!(*fixed::at(v, a), b's' | b'l' | b'd') && a > 0 {
                        a -= 1;
                    }
                    let u = fixed::at(v, k + 1..);
                    let n = u
                        .iter()
                        .position(|c| !c.is_ascii_alphabetic())
                        .unwrap_or(u.len());
                    if ((*fixed::at(v, a)).is_ascii_digit() || v[a] == b'.')
                        && words(b"w h i b min max", fixed::at(u, ..n))
                        && self.prules.vp.is_none()
                    {
                        self.prules.vp = Some(pos);
                    }
                }
                _ => {}
            }
        }
    }

    /// The page box (fx: width, height, then margins top, right, bottom,
    /// left) of a page named `name` (a hash; 0 unnamed), the document's
    /// first page or not: the `paged` param's, under the `@page` rules
    /// that match it by specificity (a name over `:first` over neither,
    /// CSS Paged Media 3 §3.2), then order.
    fn box_of(&self, name: u64, first: bool) -> [i32; 6] {
        let mut b = self.page_param;
        for spec in 0..4u8 {
            for r in fixed::at(&self.prules.r, ..self.prules.n) {
                let s = (r.name != 0) as u8 * 2 + r.first as u8;
                if s == spec && (r.name == 0 || r.name == name) && (!r.first || first) {
                    for (k, v) in b.iter_mut().enumerate() {
                        if r.set & 1 << k != 0 {
                            *v = *fixed::at(&r.v[..], k);
                        }
                    }
                }
            }
        }
        b
    }

    /// Each page's box, as the reference browser prints it (measured): the sheet
    /// is the unnamed page's box (its size), turned to a page's
    /// orientation; a page whose box is smaller lies at the sheet's
    /// corner (its area as the box's, the rest of the sheet white), as a
    /// box with the same area and margins reaching the sheet's edges. A
    /// page box larger than its sheet (scaled down to it) is refused at
    /// the box that begins the page, as are margins that leave no area.
    fn page_boxes(&mut self) {
        let sheet = self.box_of(0, false);
        self.page = sheet;
        let body = self.body;
        // The monolithic boxes are kept.
        let mut t = PageTable {
            n: 0,
            ..self.ptable
        };
        let n = self.npage_starts + 1;
        let mut raw0 = [0; 6];
        for k in 0..=n {
            // Part `k`'s pages, then (`n`) the document's first page.
            let first = k == n;
            let at = match k {
                0 => body,
                _ if first => body,
                _ => self.page_starts[k - 1],
            };
            let name = self.page_edge(at, false);
            let raw = self.box_of(name, first);
            if k == 0 {
                raw0 = raw;
            }
            let [w, h, mt, mr, mb, ml] = raw;
            let (mut sw, mut sh) = (sheet[0], sheet[1]);
            if (w > h && sw < sh) || (w < h && sw > sh) {
                (sw, sh) = (sh, sw);
            }
            let pos = self.els[at as usize].pos;
            let check = !first || raw != raw0;
            if check && (w > sw || h > sh) {
                self.error(pos, msg!(b"a page box larger than the sheet the browser prints it on (the unnamed page's size, turned to the page's orientation) is scaled down to it, which is not laid out yet"));
            } else if check && (mt + mb >= h || ml + mr >= w) {
                self.error(pos, msg!(b"a page's margins leave no page area"));
            }
            let p = self.page_param;
            if let Some(at) = self
                .prules
                .vp
                .filter(|_| w - ml - mr != p[0] - p[3] - p[5] || h - mt - mb != p[1] - p[2] - p[4])
            {
                self.prules.vp = None;
                self.error(at, msg!(b"a viewport-percentage length (`vw`, `vh` and the rest) on a page whose area is not the paper's (the `paged` param's) is not laid out yet: the browser resolves it against the paper's"));
            }
            let b = [sw, sh, mt, mr + sw - w, mb + sh - h, ml];
            let i = match (*fixed::at(&t.boxes[..], ..t.n))
                .iter()
                .position(|&x| x == b)
            {
                Some(i) => i,
                None => {
                    (*fixed::at_mut(&mut t.boxes[..], t.n)) = b;
                    t.n += 1;
                    t.n - 1
                }
            };
            (*fixed::at_mut(&mut t.of[..], k)) = i as u8;
        }
        self.ptable = t;
        // A block-start margin as tall as a page area or taller: where
        // nothing precedes it on its page the reference browser carries it over
        // pages (measured by printing), where Prism truncates it.
        let t = &self.ptable;
        let h = (0..t.n)
            .map(|k| (*fixed::at(&t.boxes[..], k))[1] - t.boxes[k][2] - t.boxes[k][4])
            .min();
        for e in 0..self.nel {
            let el = self.els[e];
            if !el.skip && h.is_some_and(|h| el.st_margin[0] >= h) {
                self.error(el.pos, msg!(b"a top margin as tall as a page area or taller is not laid out yet: the browser carries it over pages where nothing precedes it on its page"));
                break;
            }
        }
    }

    /// A break property's value on element `e` (`break-before`, `-after`,
    /// `-inside`, CSS 2's `page-break-*`): forced breaks noted in its
    /// `st_break` as the cascade leaves them; or its refusal.
    pub(super) fn break_decl(
        &mut self,
        e: u16,
        p: &[u8],
        v: &[u8],
        cond: bool,
    ) -> Result<(), &'static [u8]> {
        // `page`: `auto` or a name (read back by `page_name`).
        if *p == *b"page" {
            let ident = page_ident(v);
            return match () {
                _ if !ident => Err(msg!(b"a page name is `auto` or a name: ")),
                _ if cond && self.paged => {
                    Err(msg!(b"a page name under a condition is not laid out yet: "))
                }
                _ => Ok(()),
            };
        }
        let inside = p.ends_with(b"inside");
        let forced = match as_word(v) {
            "auto" | "avoid" => false,
            "avoid-page" | "avoid-column" | "avoid-region" if !p.starts_with(b"page-") => false,
            "column" | "region" if !inside && !p.starts_with(b"page-") => false,
            "page" if !inside && !p.starts_with(b"page-") => true,
            "always" if !inside => true,
            "left" | "right" | "recto" | "verso" if !inside => {
                return Err(msg!(b"a forced break to a left or right page (a blank page between) is not laid out yet: "))
            }
            _ => return Err(msg!(b"unknown break value: ")),
        };
        // Unforced breaks are laid out (`Tree::page_end`), but not where
        // they are avoided.
        if self.paged && v.starts_with(b"avoid") {
            return Err(msg!(
                b"avoiding a break (`avoid`) on a page is not laid out yet: "
            ));
        }
        if !self.paged || inside {
            return Ok(());
        }
        if forced && cond {
            return Err(msg!(
                b"a forced page break under a condition is not laid out yet: "
            ));
        }
        if !cond {
            let bit = if p.ends_with(b"before") {
                BRK_BEFORE
            } else {
                BRK_AFTER
            };
            let el = &mut self.els[e as usize];
            el.st_break = if forced {
                el.st_break | bit
            } else {
                el.st_break & !bit
            };
        }
        Ok(())
    }

    /// `contain: v` on `e`: on a page, size containment makes a box
    /// monolithic (CSS Fragmentation 3 §4.4), which the reference browser moves on
    /// whole as a line and slices where it is taller than a page from its
    /// top (measured; `layout::Tree::page_end`). Admitted where it changes
    /// nothing else: `size`, under no condition, paged, on a box with
    /// nothing in it (checked in `pages`).
    /// Past `MAX_MONO` boxes, the first left out is refused in `pages`.
    pub(super) fn page_contain(&mut self, e: u16, v: &[u8], cond: bool) -> bool {
        if !self.paged || cond || !matches!(as_word(v), "size") {
            return false;
        }
        let t = &mut self.ptable;
        if !t.mono[..t.nmono].contains(&e) {
            if t.nmono >= MAX_MONO {
                t.over = t.over.min(e);
            } else {
                t.mono[t.nmono] = e;
                t.nmono += 1;
            }
        }
        true
    }

    /// The node each page after the first starts at (`page_starts`), from
    /// the forced breaks and page names; refusals for what a page cannot
    /// lay out yet.
    pub(super) fn pages(&mut self) {
        if !self.paged || self.body == NO {
            return;
        }
        self.needs |= profile::CAP_PAGED;
        if !self.profile.has(profile::CAP_PAGED) {
            let pos = self.els[self.body as usize].pos;
            self.lacks(pos, profile::CAP_PAGED, msg!(b"it lays out no pages"));
            return;
        }
        let body = self.body;
        self.npage_starts = 0;
        if self.ptable.over != NO {
            let pos = self.els[self.ptable.over as usize].pos;
            self.error(
                pos,
                msg!(b"more boxes with `contain: size` than a document holds"),
            );
        }
        for k in 0..self.ptable.nmono {
            let e = self.ptable.mono[k];
            let el = self.els[e as usize];
            if !el.skip && (!matches!(el.kind, K_BOX | K_BLOCK) || self.page_first(e) != NO) {
                self.error(el.pos, msg!(b"`contain: size` on a box that holds something, or that is not a block, is not laid out yet"));
            }
        }
        for e in 0..self.nel {
            let el = self.els[e];
            if el.skip || e as u16 == body {
                continue;
            }
            // A float's own page name is not used (the reference browser), nor one
            // on or in a positioned box (the reference browser).
            let named = el.any_float == 0
                && !self.page_positioned(e as u16)
                && self.page_name(e as u16) != 0;
            if (el.st_break != 0 || named) && !self.page_flowed(e as u16) {
                self.error(el.pos, msg!(b"a forced page break or page name on a box that is not in a block flow from `body` (in a flex, grid, table, float or inline box) is not laid out yet"));
            } else if (el.st_break != 0 || named) && el.tmpl != NO {
                self.error(
                    el.pos,
                    msg!(b"a forced page break in a template is not laid out yet"),
                );
            }
        }
        if !matches!(self.els[body as usize].kind, K_BLOCK | K_COLUMN) {
            self.page_boxes();
            return;
        }
        let mut w = (false, false);
        self.page_walk(body, &mut w);
        // A positioned box is laid out on its page where its containing
        // block is all on that page: a positioned box not broken across
        // pages, or the first page's area (the initial containing block)
        // before any break. Not a fixed box (on every page), nor one on a
        // page cut by an unforced break (`Tree::page_end`).
        for e in 0..self.nel {
            let el = self.els[e];
            if el.skip || !out_of_flow(el.st_position) {
                continue;
            }
            let mut cb = el.parent;
            while cb != NO && cb != body && self.els[cb as usize].st_position == P_STATIC {
                cb = self.els[cb as usize].parent;
            }
            let held = match cb {
                _ if el.st_position == P_FIXED => false,
                NO => false,
                _ if cb == body => {
                    (self.els[body as usize].st_position == P_STATIC || self.npage_starts == 0)
                        && self.page_starts[..self.npage_starts]
                            .iter()
                            .all(|&s| s as usize > e)
                }
                _ => !self.page_starts[..self.npage_starts].iter().any(|&s| {
                    let mut a = self.els[s as usize].parent;
                    while a != NO && a != cb {
                        a = self.els[a as usize].parent;
                    }
                    a == cb
                }),
            };
            if !held {
                self.error(
                    el.pos,
                    msg!(b"a positioned box on a page is laid out where its containing block is on that page alone: not a fixed box, nor one whose containing block breaks across pages or is the first page's area after a break"),
                );
            }
        }
        if self.npage_starts > 0 {
            let b = self.els[body as usize];
            if b.st_pad[0] | b.st_pad[2] | b.st_border[0] | b.st_border[2] != 0 {
                self.error(
                    b.pos,
                    msg!(b"`body`'s padding or border across pages is not laid out yet"),
                );
            }
        }
        self.page_boxes();
    }

    /// `html`'s margins, padding and border when paged, once they are
    /// known (`chrome` and `canvas`, after `pages`): refused.
    pub(super) fn page_root_margin(&mut self) {
        // `html` may be implied: then at `body`.
        let at = if self.html != NO {
            self.html
        } else {
            self.body
        };
        if self.paged && (self.root_margin != [0; 4] || self.root_pad != [0; 4]) && at != NO {
            self.error(
                self.els[at as usize].pos,
                msg!(b"`html`'s margins, padding or border on a page are not laid out yet"),
            );
        }
    }

    /// Block container `b`'s flow, in order, as the reference browser prints it
    /// (measured): every forced `break-before` begins a page, even at the
    /// document's start or right after another break (a blank page); the
    /// `break-after`s ending at one place begin one, unless nothing with a
    /// block size is on the page yet; and where the page
    /// names of two siblings differ (the earlier's end page value, the
    /// later's start, CSS Paged Media 3 §4.2), a page begins unless
    /// nothing with a block size is on the page yet. `w`: whether the page
    /// holds such content, and whether a `break-after` is pending.
    fn page_walk(&mut self, b: u16, w: &mut (bool, bool)) {
        let mut prev = None;
        // Items a flex line holds (`page_flex`; 1 in a block), the item
        // count, and the line's first: a forced break on an item is its
        // line's (CSS Flexbox 1 §10).
        let n = match self.els[b as usize].kind {
            K_BLOCK => 1,
            _ => self.page_flex(b).unwrap_or(1),
        };
        let (mut j, mut line) = (0, NO);
        let mut c = self.els[b as usize].first;
        while c != NO {
            let ce = self.els[c as usize];
            let ci = c;
            c = ce.next;
            if ce.skip || out_of_flow(ce.st_position) || self.boxless(ci) {
                continue;
            }
            if ce.any_float != 0 {
                w.0 |= self.page_fills(ci);
                continue;
            }
            if j % n == 0 {
                line = ci;
                if w.1 && w.0 {
                    self.page_start(ci);
                    w.0 = false;
                }
                w.1 = false;
            }
            j += 1;
            if ce.st_break & BRK_BEFORE != 0 {
                self.page_start(line);
                w.0 = line != ci;
            }
            let start = self.page_edge(ci, false);
            if prev.is_some_and(|p| p != start) && w.0 {
                // Between flex items: not measured.
                if self.els[b as usize].kind != K_BLOCK {
                    self.error(ce.pos, msg!(b"a forced page break or page name on a box that is not in a block flow from `body` (in a flex, grid, table, float or inline box) is not laid out yet"));
                }
                self.page_start(ci);
                w.0 = false;
            }
            prev = Some(self.page_edge(ci, true));
            if ce.kind == K_BLOCK || self.page_flex(ci).is_some() {
                w.0 |= ce.st_pad[0] | ce.st_border[0] != 0;
                self.page_walk(ci, w);
                w.0 |= self.page_box(ci) == Some(true);
            } else {
                w.0 |= self.page_fills(ci);
            }
            if ce.st_break & BRK_AFTER != 0 {
                w.1 = true;
            }
        }
    }

    /// Whether `e`'s box has a block size whatever it holds (vertical
    /// padding or borders, a `height` or `min-height` other than 0), none
    /// (`height: 0` without them), or neither is known (`None`).
    fn page_box(&mut self, e: u16) -> Option<bool> {
        let el = self.els[e as usize];
        if el.st_pad[0] | el.st_pad[2] | el.st_border[0] | el.st_border[2] != 0
            || self
                .own_value(e, b"min-height")
                .is_some_and(|v| !matches!(as_word(v), "0" | "0px" | "auto"))
        {
            return Some(true);
        }
        match self.own_value(e, b"height").map(as_word) {
            Some("0" | "0px") => Some(false),
            Some("auto") | None => None,
            Some(_) => Some(true),
        }
    }

    /// Whether `e` sets its own `height` or `min-height` (other than
    /// `auto`).
    fn page_sized(&mut self, e: u16) -> bool {
        self.own_value(e, b"min-height")
            .is_some_and(|v| !matches!(as_word(v), "0" | "0px" | "auto"))
            || self
                .own_value(e, b"height")
                .is_some_and(|v| !matches!(as_word(v), "auto"))
    }

    /// `p`'s first in-flow child, or NO.
    fn page_first(&mut self, p: u16) -> u16 {
        let mut c = self.els[p as usize].first;
        while c != NO {
            let ce = self.els[c as usize];
            if !ce.skip && ce.any_float == 0 && !out_of_flow(ce.st_position) && !self.boxless(c) {
                return c;
            }
            c = ce.next;
        }
        NO
    }

    /// Whether box `e` puts something with a block size on its page: its
    /// own size, else what it holds.
    fn page_fills(&mut self, e: u16) -> bool {
        if let Some(f) = self.page_box(e) {
            return f;
        }
        let el = self.els[e as usize];
        if el.has_text || el.kind == K_IMAGE || el.pic != NO {
            return true;
        }
        let mut c = el.first;
        while c != NO {
            let ce = self.els[c as usize];
            if !ce.skip && !self.boxless(c) && (el.kind != K_BLOCK || self.page_fills(c)) {
                return true;
            }
            c = ce.next;
        }
        false
    }

    /// Whether `e` is laid out in block flows down from `body`: it and
    /// each box up to `body` is a block-level box in a block container
    /// or an item of a flex container `page_flex` admits (not a float,
    /// positioned, or in an inline, grid or table box); a float itself
    /// is (its own page name not used).
    fn page_flowed(&mut self, e: u16) -> bool {
        let mut a = e;
        loop {
            let el = self.els[a as usize];
            let p = el.parent;
            if p == NO || el.kind == K_RUN || out_of_flow(el.st_position) {
                return false;
            }
            if p == self.body {
                return true;
            }
            if self.els[p as usize].kind != K_BLOCK && self.page_flex(p).is_none()
                || a != e && el.any_float != 0
            {
                return false;
            }
            a = p;
        }
    }

    /// The items a line of flex container `e` holds where Prism breaks
    /// it between lines as the reference browser prints it (measured; WPT
    /// `*-flex-fragmentation-*`), or `None`: a box in block flow, its
    /// direction not reversed nor set under a condition, its items in
    /// their order without vertical margins; one item (a line), a column
    /// that does not wrap (1), or a row that wraps whose items are each
    /// the same percentage of its width, border-box or without inline
    /// padding or borders, margins or gaps (as many as fit).
    fn page_flex(&mut self, e: u16) -> Option<usize> {
        let el = self.els[e as usize];
        let l = self.quiet_layout(e);
        if !matches!(el.kind, K_ROW | K_COLUMN)
            || l.display != D_FLEX
            || l.flow_cond
            || l.flow & (FLOW_REVERSE | FLOW_WRAP_REVERSE) != 0
            || el.any_float != 0
            || el.st_position != P_STATIC
            || el.st_ox != OV_VISIBLE
            || el.st_oy != OV_VISIBLE
            || el.st_gap != 0
        {
            return None;
        }
        let (mut items, mut share) = (0, None);
        let mut c = el.first;
        while c != NO {
            let ce = self.els[c as usize];
            let ci = c;
            c = ce.next;
            if ce.skip || out_of_flow(ce.st_position) || self.boxless(ci) {
                continue;
            }
            if ce.st_margin[0] | ce.st_margin[2] != 0 || self.own_value(ci, b"order").is_some() {
                return None;
            }
            items += 1;
            let inline = ce.st_margin[1] | ce.st_margin[3] == 0
                && (ce.st_border_box
                    || ce.st_pad[1] | ce.st_pad[3] | ce.st_border[1] | ce.st_border[3] == 0);
            let w = self
                .own_value(ci, b"width")
                .and_then(pct)
                .filter(|_| inline);
            share = match (share, w) {
                (None, Some(w)) if items == 1 => Some(w),
                (Some(p), Some(w)) if p == w => Some(p),
                _ => Some(0),
            };
        }
        match share {
            _ if items <= 1 || el.kind == K_COLUMN && l.flow & FLOW_WRAP == 0 => Some(1),
            Some(p @ 1..=10_000) if el.kind == K_ROW && l.flow & FLOW_WRAP != 0 => {
                Some((10_000 / p) as usize)
            }
            _ => None,
        }
    }

    /// Whether `e` is or is in an absolutely positioned or fixed box.
    fn page_positioned(&self, mut e: u16) -> bool {
        while e != NO {
            if out_of_flow(self.els[e as usize].st_position) {
                return true;
            }
            e = self.els[e as usize].parent;
        }
        false
    }

    /// `e`'s own `page` as a hash of its name (never 0), or 0 for `auto`
    /// and where the reference browser does not use it (measured; WPT
    /// `page-name-flex-*`, `page-name-inline-block-*`): on a flex item,
    /// and on or in an atomic inline (an `inline-block`, monolithic).
    fn page_name(&mut self, e: u16) -> u64 {
        let p = self.els[e as usize].parent;
        if p != NO && p != self.body && self.quiet_layout(p).display == D_FLEX {
            return 0;
        }
        let mut a = e;
        while a != NO && a != self.body {
            if self.atomic(a) {
                return 0;
            }
            a = self.els[a as usize].parent;
        }
        match self.own_value(e, b"page") {
            Some(v) if !matches!(as_word(v), "auto") => name_hash(v),
            _ => 0,
        }
    }

    /// Box `e`'s start page value (or with `end`, its end page value):
    /// that of its first (last) in-flow child, down to a box without
    /// one, whose used page value it is (its `page`, or its parent's
    /// used value for `auto`).
    fn page_edge(&mut self, mut e: u16, end: bool) -> u64 {
        loop {
            let mut pick = NO;
            if self.els[e as usize].kind == K_BLOCK {
                let mut c = self.els[e as usize].first;
                while c != NO {
                    let ce = self.els[c as usize];
                    if !ce.skip
                        && ce.any_float == 0
                        && !out_of_flow(ce.st_position)
                        && !self.boxless(c)
                    {
                        pick = c;
                        if !end {
                            break;
                        }
                    }
                    c = ce.next;
                }
            }
            if pick == NO {
                break;
            }
            e = pick;
        }
        while e != NO {
            let n = self.page_name(e);
            if n != 0 {
                return n;
            }
            e = self.els[e as usize].parent;
        }
        0
    }

    /// Begin a page at `c`, a block-level box in a block flow (a repeat
    /// is a blank page). Each box it is in, below `body`, is broken across
    /// the pages: one that draws or sizes a box there is refused.
    fn page_start(&mut self, c: u16) {
        if self.npage_starts >= MAX_PAGES - 1 {
            self.error(self.els[c as usize].pos, b"too many pages");
            return;
        }
        // A break before a flex container's first item is the
        // container's (CSS Flexbox 1 §10); one before a block's first
        // child breaks inside the block (the reference browser, measured).
        let mut c = c;
        loop {
            let p = self.els[c as usize].parent;
            if p == self.body || p == NO || self.page_first(p) != c || self.page_flex(p).is_none() {
                break;
            }
            c = p;
        }
        self.page_starts[self.npage_starts] = c;
        self.npage_starts += 1;
        let mut a = self.els[c as usize].parent;
        while a != self.body && a != NO {
            let el = self.els[a as usize];
            // Its edges at the break are sliced off and it fills the
            // earlier page (`layout::Tree::page_edges`): not a height,
            // corners, a painted image or effects.
            let p = self.layout_parent(a);
            let flowed = self.in_flow_of(a as usize)
                || self.page_flex(a).is_some() && self.els[p as usize].kind == K_BLOCK
                || self.page_flex(p).is_some() && el.kind == K_BLOCK && !el.flow_root;
            // An item broken beside others on its flex line: not measured.
            let beside =
                self.els[p as usize].kind == K_ROW && self.page_flex(p).is_some_and(|n| n > 1);
            if !flowed
                || beside
                || el.any_radius
                || el.any_gradient
                || el.any_bg_image
                || el.any_fx != 0
                || el.st_position != P_STATIC
                || self.page_sized(a)
            {
                self.error(el.pos, msg!(b"a box broken across pages (a page break inside it) with a height, rounded corners, a background image or gradient, effects, its own formatting context or a position is not laid out yet"));
            }
            a = el.parent;
        }
    }

    /// The page header (`document::H_PAGE` on) into `h`: the unnamed
    /// page's box and the page count; and the pages section
    /// (`document::H_PAGES`) into `sec`, its length returned: each part's
    /// first node, by its place in the image's node `order` (a repeat is
    /// a blank page, and the first node a blank first page), and box,
    /// then the first page's box and the box count, then the boxes.
    pub(super) fn page_header(
        &self,
        order: &[u16],
        h: &mut [u8; H_CAPACITIES - H_PAGE],
        sec: &mut [u8; PAGES_SECTION],
    ) -> usize {
        *h = [0; H_CAPACITIES - H_PAGE];
        if !self.paged {
            return 0;
        }
        for (k, &v) in self.page.iter().enumerate() {
            put32(h, 4 * k, v as u32);
        }
        let t = &self.ptable;
        let mut n = 1;
        put16(sec, 2, t.of[0] as u16);
        for (k, &c) in self.page_starts[..self.npage_starts].iter().enumerate() {
            if let Some(i) = order.iter().position(|&o| o == c) {
                put16(sec, 4 * n, i as u16);
                put16(sec, 4 * n + 2, (*fixed::at(&t.of[..], k + 1)) as u16);
                n += 1;
            }
        }
        put16(h, H_PAGE_COUNT - H_PAGE, n as u16);
        put16(
            sec,
            4 * n,
            (*fixed::at(&t.of[..], self.npage_starts + 1)) as u16,
        );
        let nb = t.n.max(1);
        put16(sec, 4 * n + 2, nb as u16);
        for k in 0..nb {
            let b = if t.n == 0 {
                self.page
            } else {
                *fixed::at(&t.boxes[..], k)
            };
            for (j, &v) in b.iter().enumerate() {
                put32(sec, 4 * n + 4 + 24 * k + 4 * j, v as u32);
            }
        }
        let at = 4 * n + 4 + 24 * nb;
        let mut m = 0;
        for &e in fixed::at(&t.mono, ..t.nmono) {
            if let Some(i) = order.iter().position(|&o| o == e) {
                put16(sec, at + 2 + 2 * m, i as u16);
                m += 1;
            }
        }
        put16(sec, at, m as u16);
        at + 2 + 2 * m
    }
}

/// The most bytes the pages section takes.
pub(super) const PAGES_SECTION: usize = 4 * MAX_PAGES + 4 + 24 * (MAX_PAGES + 1) + 2 + 2 * MAX_MONO;
