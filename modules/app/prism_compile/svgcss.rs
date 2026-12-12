//! The document's stylesheets on its inline SVGs.
//!
//! An inline `<svg>`'s content makes no elements of the document tree
//! (`compile.rs` hands its source to `svg.rs` whole), but in the reference browser it is
//! part of the document, and every author rule whose selectors match one of
//! its elements styles it, as a declaration above the element's
//! presentation attributes and below its `style` attribute (SVG 2 §6.4).
//! Here the SVGs' elements are listed (`SvgEl`), each author rule's
//! selectors matched on them (type, class, id, universal, the structural
//! pseudo-classes, `:is()`, `:where()`, `:not()`, `:link`, the four
//! combinators, crossing into the HTML tree above the `<svg>`), and the
//! declarations that apply recorded as `svg::Hit`s, which `svg.rs` applies
//! where it styles each element. Declarations the reference browser draws nothing with
//! on SVG content (box properties, cursors) are dropped; what Prism cannot
//! apply exactly is refused, at the declaration (`svg::sheet_property`), or
//! at the element where the match itself is not static (a media query, a
//! state) or not known (a type selector whose case the parser lowered).
//!
//! The `<svg>` element itself is an HTML element: the rules matching it
//! are the document tree's; those of its declarations its content inherits
//! (`fill`, `stroke` ...) are recorded for it too.
//!
//! An element a `<use>` draws is matched in its use-element shadow tree
//! (its ancestors there end at the element the `use` names, which has no
//! siblings), as `prism_svgdoc` matches SVG documents; where that gives it
//! other declarations than where it is written, it is refused. What only a
//! `use` draws (in a `symbol`, or in `defs` outside a paint server, clip
//! path, mask or marker, or in the SVG file a `use` names) is matched in
//! its shadow trees alone. (the reference browser, checked: `.t defs path` does not reach
//! a clone, nor does a rule naming the `use`; the page's `path` does reach
//! the clone of a file's.)
//!
//! An inline SVG's `<style>` elements are document stylesheets
//! (`svg_styles`), in document order with the HTML `<style>`s.

use super::svg::{self, Hit, SvgEl, MAX_HITS, MAX_SVG_ELS};
use super::{Cond, Sel, Simple, Span, C, C_CHILD, C_DESC, C_NEXT, C_SIB, NO};
use super::{IS_NOT, LINK_VISITED, NTH_LAST, NTH_ONLY, NTH_TYPE};
use super::{S_ANY, S_CLASS, S_EMPTY, S_FOCUS, S_ID, S_IS, S_LINK, S_NTH, S_OR, S_ROOT, S_TYPE};

/// `Simple::f` of an `S_TYPE` written with a capital letter (its name is
/// lowered where it is parsed).
pub(super) const TYPE_UPPER: u8 = 1;

/// Words of a bit per rule.
const W: usize = super::MAX_RULES / 64;

/// Declarations one element takes from the stylesheets, in one tree.
const MAX_EL_DECLS: usize = 64;

/// What matching a selector met that Prism does not decide statically.
const W_STATE: u8 = 1;
const W_CASE: u8 = 2;

impl C {
    /// Note the `<style>` elements of the inline SVG at `mem[a..b]` as
    /// document stylesheets. HTML parses their content as foreign content:
    /// text (a character reference decoded) and CDATA sections; a tag there
    /// would be an element. Text with a reference or a tag is refused.
    pub(super) fn svg_styles(&mut self, a: usize, b: usize) {
        let mut i = a;
        loop {
            let t = match svg::next_tag(crate::document::fixed::at(&self.mem, ..b), &mut i) {
                Ok(Some(t)) => t,
                _ => return,
            };
            if t.closing || t.empty || !t.name.eq_ignore_ascii_case(b"style") {
                continue;
            }
            let pos = t.at as u32;
            let ty = svg::attr(t.attrs, b"type").map(svg::trim);
            let css = ty.is_none_or(|v| v.is_empty() || v.eq_ignore_ascii_case(b"text/css"));
            let media = svg::attr(t.attrs, b"media").map(svg::trim);
            let all = media.is_none_or(|m| m.is_empty() || m.eq_ignore_ascii_case(b"all"));
            // Its content: up to `</style`, a CDATA section as its text.
            let start = i;
            let mut k = start;
            let mut ok = true;
            while k < b && self.mem[k] != b'<' {
                ok &= self.mem[k] != b'&';
                k += 1;
            }
            let (mut s, mut e) = (start, k);
            if self.mem[k..b].starts_with(b"<![CDATA[")
                && svg::trim(crate::document::fixed::at(&self.mem, start..k)).is_empty()
            {
                let body = k + 9;
                match self.mem[body..b].windows(3).position(|w| w == b"]]>") {
                    Some(end) => {
                        (s, e) = (body, body + end);
                        k = body + end + 3;
                        while k < b
                            && svg::trim(crate::document::fixed::at(&self.mem, k..k + 1)).is_empty()
                        {
                            k += 1;
                        }
                    }
                    None => ok = false,
                }
            }
            let closes = self.mem[k..b].len() >= 7
                && self.mem[k + 2..k + 7].eq_ignore_ascii_case(b"style")
                && self.mem[k + 1] == b'/';
            if !ok || !closes {
                self.error(
                    pos,
                    msg!(b"an SVG `<style>` holding a character reference or a tag is not applied by Prism yet"),
                );
                continue;
            }
            i = k;
            if !css {
                continue;
            }
            if !all {
                self.error(
                    pos,
                    msg!(b"an SVG `<style>` with a `media` is not applied by Prism yet"),
                );
                continue;
            }
            self.add_sheet(Span {
                s: s as u32,
                n: (e - s) as u32,
            });
        }
    }

    /// Match the document's author rules on its inline SVGs' elements and
    /// record what they give each (`svg.hits`), before any is drawn.
    pub(super) fn svg_sheet(&mut self) {
        self.reverts_off();
        self.svg.nhits = 0;
        self.svg.nels = 0;
        // Only rules some of whose declarations draw anything on SVG
        // content are matched: those (`.0`), and those whose refusals were
        // reported (`.1`).
        let mut seen = ([0u64; W], [0u64; W]);
        for r in 0..self.nrules {
            if self.svg_rule(r, false) != 0 {
                (*crate::document::fixed::at_mut(&mut seen.0[..], r / 64)) |= 1 << (r % 64);
            }
        }
        if seen.0.iter().all(|&w| w == 0) {
            return;
        }
        if !self.svg_list() {
            return;
        }
        let mut decls = [(0u16, 0u16); MAX_EL_DECLS];
        let mut other = [(0u16, 0u16); MAX_EL_DECLS];
        for i in 0..self.svg.nels {
            let el = self.svg.els[i];
            if el.root {
                self.svg_root(i);
                continue;
            }
            // The trees it is matched in: the document where it is drawn
            // in place, and each use-element shadow tree holding it.
            let mut n = None;
            let mut differs = false;
            let mut p = i as u16;
            if !el.symbol && !el.file {
                n = self.svg_decls(i, NO, &mut decls, &mut seen);
            }
            while p != NO {
                if self.svg.els[p as usize].target {
                    let into = if n.is_none() { &mut decls } else { &mut other };
                    let m = self.svg_decls(i, p, into, &mut seen);
                    match (n, m) {
                        (None, _) => n = m,
                        (Some(a), Some(b)) => {
                            differs |= (*crate::document::fixed::at(&decls[..], ..a))
                                != (*crate::document::fixed::at(&other[..], ..b))
                        }
                        _ => {}
                    }
                }
                p = self.svg.els[p as usize].parent;
            }
            let Some(n) = n else { continue };
            if differs {
                self.error(
                    el.at,
                    msg!(b"the document's stylesheets style an SVG element a `<use>` draws differently where it is and in its use-element shadow tree, which Prism does not draw yet"),
                );
                continue;
            }
            for &(_, d) in crate::document::fixed::at(&decls, ..n) {
                self.svg_hit(el.at, d);
            }
        }
        // By element, as `svg.rs` looks them up (a sprite's elements come
        // after the document's).
        let h = &mut self.svg.hits[..self.svg.nhits];
        for k in 1..h.len() {
            let mut j = k;
            while j > 0 && h[j - 1].el > h[j].el {
                h.swap(j - 1, j);
                j -= 1;
            }
        }
    }

    /// Record declaration `d` for the element at `at`.
    fn svg_hit(&mut self, at: u32, d: u16) {
        let dc = self.decls[d as usize];
        if self.svg.nhits >= MAX_HITS {
            self.error(
                at,
                msg!(b"more stylesheet declarations reach SVG content than Prism holds (1,024)"),
            );
            return;
        }
        self.svg.hits[self.svg.nhits] = Hit {
            el: at,
            prop: (dc.prop.s, dc.prop.n),
            val: (dc.val.s, dc.val.n),
        };
        self.svg.nhits += 1;
    }

    /// Rule `r`'s declarations as SVG content takes them: 0 when none
    /// draws anything there; else 1, with each refused one reported where
    /// it stands when `report`. Author rules of a stylesheet only.
    fn svg_rule(&mut self, r: usize, report: bool) -> u8 {
        let rule = self.rules[r];
        if rule.ua || rule.owner != 0 {
            return 0;
        }
        let mut out = 0;
        for d in rule.decl..rule.decl + rule.ndecl {
            let dc = self.decls[d as usize];
            match svg::sheet_property(self.bytes(dc.prop), self.bytes(dc.val), false) {
                Ok(false) => {}
                Ok(true) => out = 1,
                Err(msg) => {
                    out = 1;
                    if report {
                        self.error(dc.pos, msg);
                    }
                }
            }
        }
        out
    }

    /// The declarations the stylesheets give SVG element `i` in the tree
    /// scoped to `scope` (`NO`: the document), in cascade order, as (rule,
    /// declaration) into `out`; `None`, reported, where that is not
    /// static or not known.
    fn svg_decls(
        &mut self,
        i: usize,
        scope: u16,
        out: &mut [(u16, u16); MAX_EL_DECLS],
        seen: &mut ([u64; W], [u64; W]),
    ) -> Option<usize> {
        let at = self.svg.els[i].at;
        // Matching rules, by (specificity, order).
        let mut m = [(0u32, 0u16, 0u16); MAX_EL_DECLS];
        let mut nm = 0usize;
        for r in 0..self.nrules {
            if (*crate::document::fixed::at(&seen.0[..], r / 64)) & 1 << (r % 64) == 0 {
                continue;
            }
            let rule = self.rules[r];
            let mut best: Option<u32> = None;
            let mut why = 0u8;
            let mut cond = false;
            for s in rule.sel..rule.sel + rule.nsel {
                let sel = self.sels[s as usize];
                if sel.pseudo != super::PE_NONE {
                    continue;
                }
                let mut w = if sel.focus { W_STATE } else { 0 };
                let c = self.svg_match(sel, sel.ncomp - 1, i as u16, scope, &mut w);
                if c == Cond::False {
                    continue;
                }
                why |= w;
                cond |= c != Cond::True;
                best = Some(best.map_or(sel.spec, |b| b.max(sel.spec)));
            }
            let Some(spec) = best else { continue };
            if rule.media.is_some() || cond || why & W_STATE != 0 {
                self.error(
                    at,
                    msg!(b"a stylesheet rule that styles SVG content under a condition (a media query, a state) is not applied by Prism yet"),
                );
                return None;
            }
            if why & W_CASE != 0 {
                self.error(
                    at,
                    msg!(b"a type selector in capitals naming an SVG element whose name has capitals is not matched by Prism yet"),
                );
                return None;
            }
            if nm >= MAX_EL_DECLS {
                self.error(at, msg!(b"too many rules match this SVG element"));
                return None;
            }
            let key = (spec, rule.order, r as u16);
            let mut k = nm;
            while k > 0 && (m[k - 1].0, m[k - 1].1) > (key.0, key.1) {
                m[k] = m[k - 1];
                k -= 1;
            }
            m[k] = key;
            nm += 1;
        }
        let mut n = 0usize;
        for &(_, _, r) in crate::document::fixed::at(&m, ..nm) {
            // Each refused declaration is reported where it stands, once.
            let (w, b) = (r as usize / 64, 1u64 << (r % 64));
            if (*crate::document::fixed::at(&seen.1[..], w)) & b == 0 {
                seen.1[w] |= b;
                self.svg_rule(r as usize, true);
            }
            let rule = self.rules[r as usize];
            for d in rule.decl..rule.decl + rule.ndecl {
                let dc = self.decls[d as usize];
                if !matches!(
                    svg::sheet_property(self.bytes(dc.prop), self.bytes(dc.val), false),
                    Ok(true)
                ) {
                    continue;
                }
                if n >= MAX_EL_DECLS {
                    self.error(
                        at,
                        msg!(b"too many stylesheet declarations reach this SVG element"),
                    );
                    return None;
                }
                out[n] = (r, d);
                n += 1;
            }
        }
        Some(n)
    }

    /// The `<svg>` element (an HTML element, `els[i].html`): the
    /// declarations its content inherits, from the rules the document tree
    /// matches on it.
    fn svg_root(&mut self, i: usize) {
        let el = self.svg.els[i];
        let e = el.html;
        let mut ms = [super::Match {
            spec: 0,
            order: 0,
            rule: 0,
            cond: Cond::True,
        }; super::MAX_MATCH];
        let n = self.matches(e, &mut ms);
        for m in crate::document::fixed::at(&ms, ..n) {
            let rule = self.rules[m.rule as usize];
            if rule.ua || rule.owner != 0 {
                continue;
            }
            for d in rule.decl..rule.decl + rule.ndecl {
                let dc = self.decls[d as usize];
                if !matches!(
                    svg::sheet_property(self.bytes(dc.prop), self.bytes(dc.val), true),
                    Ok(true)
                ) {
                    continue;
                }
                if m.cond != Cond::True {
                    self.error(
                        dc.pos,
                        msg!(b"a stylesheet rule that styles SVG content under a condition (a media query, a state) is not applied by Prism yet"),
                    );
                    continue;
                }
                self.svg_hit(el.at, d);
            }
        }
    }

    /// List the elements of the document's inline SVGs, and of the SVG
    /// file their `use`s name; mark the elements a `use` names. False,
    /// reported, when there are more than Prism holds.
    fn svg_list(&mut self) -> bool {
        let mut n = 0usize;
        for k in 0..self.npics {
            let p = self.pics[k];
            if (p.file && !p.sprite) || p.src.n == 0 || self.els[p.el as usize].skip {
                continue;
            }
            let (a, b) = (p.src.s as usize, (p.src.s + p.src.n) as usize);
            if !self.svg_list_one(a, b, p.el, false, &mut n) {
                return false;
            }
            // A sprite several pictures read is listed once.
            let again = (0..k).any(|j| self.pics[j].sprite && self.pics[j].ext.s == p.ext.s);
            if p.sprite && p.ext.n > 0 && !again {
                let (a, b) = (p.ext.s as usize, (p.ext.s + p.ext.n) as usize);
                if !self.svg_list_one(a, b, NO, true, &mut n) {
                    return false;
                }
            }
        }
        self.svg.nels = n;
        // The elements `use`s name: by `#id`, the first in the document's
        // SVGs; by `file#id`, the file's.
        for u in 0..n {
            let ue = self.svg.els[u];
            if !self.svg_name_is(u, b"use") {
                continue;
            }
            let attrs = self.el_attrs(&ue);
            let Some(h) = svg::attr(attrs, b"href").or_else(|| svg::attr(attrs, b"xlink:href"))
            else {
                continue;
            };
            let h = svg::trim(h);
            let Some(hash) = h.iter().position(|&c| c == b'#') else {
                continue;
            };
            let in_file = hash > 0 || ue.file;
            let mut id = [0u8; 128];
            let frag = crate::document::fixed::at(h, hash + 1..);
            let len = frag.len().min(id.len());
            crate::document::fixed::put(&mut id, 0, crate::document::fixed::at(frag, ..len));
            let id = crate::document::fixed::at(&id, ..len);
            let hit = (0..n).find(|&k| {
                let ke = self.svg.els[k];
                ke.file == in_file
                    && svg::attr(self.el_attrs(&ke), b"id").is_some_and(|v| svg::trim(v) == id)
            });
            if let Some(k) = hit {
                self.svg.els[k].target = true;
            }
        }
        true
    }

    fn el_attrs(&self, e: &SvgEl) -> &[u8] {
        &self.mem[e.attrs.0 as usize..(e.attrs.0 + e.attrs.1) as usize]
    }

    fn svg_name_is(&self, i: usize, name: &[u8]) -> bool {
        let e = self.svg.els[i];
        self.mem[e.name.0 as usize..(e.name.0 + e.name.1) as usize].eq_ignore_ascii_case(name)
    }

    /// List the elements of the SVG at `mem[a..b]` from `*n` on: its root
    /// is HTML element `html` (`NO`: a file's).
    fn svg_list_one(&mut self, a: usize, b: usize, html: u16, file: bool, n: &mut usize) -> bool {
        let mut stack = [NO; 64];
        let mut depth = 0usize;
        let mut last_child = [NO; 64];
        // Open `symbol`s, `defs` and paint servers (clip paths, masks
        // and markers among them), and the depth each `defs` opened at.
        let (mut symbols, mut defs) = (0usize, 0usize);
        let mut servers = [0usize; 64];
        let mut i = a;
        let mut first = true;
        while let Ok(Some(t)) = svg::next_tag(crate::document::fixed::at(&self.mem, ..b), &mut i) {
            if t.closing {
                if depth == 0 {
                    break;
                }
                depth -= 1;
                let k = (*crate::document::fixed::at(&stack[..], depth)) as usize;
                if self.svg_name_is(k, b"symbol") {
                    symbols -= 1;
                }
                if self.svg_name_is(k, b"defs") {
                    defs -= 1;
                }
                servers[depth] = 0;
                if depth == 0 && !file {
                    break;
                }
                continue;
            }
            if *n >= MAX_SVG_ELS || depth >= stack.len() {
                self.error(
                    t.at as u32,
                    msg!(b"an SVG with more elements than Prism matches the document's stylesheets on (1,024)"),
                );
                return false;
            }
            let parent = if depth > 0 { stack[depth - 1] } else { NO };
            let prev = if depth > 0 { last_child[depth - 1] } else { NO };
            let symbol = t.name.eq_ignore_ascii_case(b"symbol");
            let is_defs = t.name.eq_ignore_ascii_case(b"defs");
            // Paint servers draw where they are referenced, styled where
            // they are written.
            let server = svg::server(t.name);
            let in_server = (0..depth).any(|d| servers[d] != 0) || server;
            // Empty: no element and no text before its end tag.
            let empty = t.empty || {
                let mut j = i;
                let mut text = false;
                while j < b && self.mem[j] != b'<' {
                    text = true;
                    j += 1;
                }
                !text && self.mem[j..b].starts_with(b"</")
            };
            let el = SvgEl {
                at: t.at as u32,
                name: ((t.at + 1) as u32, t.name.len() as u32),
                attrs: (t.attrs_at as u32, t.attrs.len() as u32),
                parent,
                prev,
                next: NO,
                html,
                root: first && !file,
                empty,
                symbol: symbols > 0 || symbol || file || (defs > 0 && !in_server),
                file,
                target: false,
            };
            first = false;
            let k = *n as u16;
            self.svg.els[*n] = el;
            *n += 1;
            if prev != NO {
                self.svg.els[prev as usize].next = k;
            }
            if depth > 0 {
                last_child[depth - 1] = k;
            }
            if !t.empty {
                if symbol {
                    symbols += 1;
                }
                if is_defs {
                    defs += 1;
                }
                servers[depth] = server as usize;
                stack[depth] = k;
                last_child[depth] = NO;
                depth += 1;
            }
        }
        true
    }

    /// Whether selector `sel`'s compounds up to `ci` match with the last
    /// of them on SVG element `i`, in the tree scoped to `scope` (`NO`:
    /// the document, whose HTML elements hold the root). `why` gathers
    /// what was met that is not static (`W_*`).
    fn svg_match(&mut self, sel: Sel, ci: u16, i: u16, scope: u16, why: &mut u8) -> Cond {
        let c = self.comps[(sel.comp + ci) as usize];
        let mut here = Cond::True;
        for k in c.simple..c.simple + c.nsimple {
            let s = self.simples[k as usize];
            if self.svg_simple(s, i, scope, why) == Cond::False {
                here = Cond::False;
                break;
            }
        }
        if here == Cond::False || ci == 0 {
            return here;
        }
        let el = self.svg.els[i as usize];
        let up = |c: &C, p: u16| -> Option<u16> {
            // Past the root, the HTML element it is (the document's tree).
            if p == NO || (scope == NO && c.svg.els[p as usize].root) {
                None
            } else {
                Some(p)
            }
        };
        match c.comb {
            C_CHILD | C_DESC => {
                if i == scope {
                    return Cond::False;
                }
                let mut p = el.parent;
                let mut acc = Cond::False;
                loop {
                    let m = match up(self, p) {
                        Some(p) => self.svg_match(sel, ci - 1, p, scope, why),
                        None if scope == NO && p != NO => {
                            let html = self.svg.els[p as usize].html;
                            let m = self.match_from(sel, ci - 1, html);
                            acc = self.or(acc, m);
                            break;
                        }
                        None => break,
                    };
                    acc = self.or(acc, m);
                    if c.comb == C_CHILD || acc == Cond::True || p == scope {
                        break;
                    }
                    p = self.svg.els[p as usize].parent;
                }
                acc
            }
            C_NEXT | C_SIB => {
                if i == scope {
                    return Cond::False;
                }
                let mut p = el.prev;
                let mut acc = Cond::False;
                while p != NO {
                    let m = self.svg_match(sel, ci - 1, p, scope, why);
                    acc = self.or(acc, m);
                    if c.comb == C_NEXT || acc == Cond::True {
                        break;
                    }
                    p = self.svg.els[p as usize].prev;
                }
                acc
            }
            _ => Cond::False,
        }
    }

    /// Whether simple selector `s` matches SVG element `i` (in the tree
    /// scoped to `scope`).
    fn svg_simple(&mut self, s: Simple, i: u16, scope: u16, why: &mut u8) -> Cond {
        let el = self.svg.els[i as usize];
        let yes = |b: bool| if b { Cond::True } else { Cond::False };
        let name = &self.mem[el.name.0 as usize..(el.name.0 + el.name.1) as usize];
        match s.kind {
            // An SVG element's namespace (`atrules.rs`).
            S_ANY | S_TYPE if s.a != 0 && s.a != 2 => Cond::False,
            S_ANY => Cond::True,
            S_FOCUS => {
                *why |= W_STATE;
                Cond::True
            }
            S_TYPE => {
                // HTML lowers an SVG element's name, then gives some their
                // capitals back (`linearGradient`); a type selector matches
                // an element that is not HTML's by its name as written.
                let want = self.bytes(s.name);
                if !want.eq_ignore_ascii_case(name) {
                    return Cond::False;
                }
                let mut nb = [0u8; super::foreign::NAME];
                let adjusted = super::foreign::svg_tag_name(name, &mut nb);
                let mixed = adjusted.iter().any(|c| c.is_ascii_uppercase());
                let upper = s.f & TYPE_UPPER != 0;
                match (mixed, upper) {
                    (false, false) => Cond::True,
                    (false, true) | (true, false) => Cond::False,
                    (true, true) => {
                        *why |= W_CASE;
                        Cond::True
                    }
                }
            }
            S_ID => {
                let id = svg::attr(self.el_attrs(&el), b"id");
                yes(id.is_some_and(|v| v == self.bytes(s.name)))
            }
            S_CLASS => {
                let want = self.bytes(s.name);
                let cls = svg::attr(self.el_attrs(&el), b"class").unwrap_or(b"");
                yes(cls
                    .split(|&c| super::is_space(c))
                    .any(|w| !w.is_empty() && w == want))
            }
            S_NTH => {
                let (a, b, f) = (s.a, s.b, s.f);
                let hit = |n: i32| match a {
                    0 => n == b,
                    _ if a > 0 => n >= b && (n - b).checked_rem(a) == Some(0),
                    _ => n <= b && (b - n).checked_rem(-a) == Some(0),
                };
                let (mut before, mut after) = (0i32, 0i32);
                if i != scope {
                    let same = |c: &C, k: u16| {
                        let ke = c.svg.els[k as usize];
                        f & NTH_TYPE == 0
                            || c.mem[ke.name.0 as usize..(ke.name.0 + ke.name.1) as usize]
                                .eq_ignore_ascii_case(name_of(c, &el))
                    };
                    let mut k = el.prev;
                    while k != NO {
                        before += same(self, k) as i32;
                        k = self.svg.els[k as usize].prev;
                    }
                    let mut k = el.next;
                    while k != NO {
                        after += same(self, k) as i32;
                        k = self.svg.els[k as usize].next;
                    }
                }
                yes(if f & NTH_ONLY != 0 {
                    before == 0 && after == 0
                } else {
                    hit(if f & NTH_LAST != 0 {
                        after + 1
                    } else {
                        before + 1
                    })
                })
            }
            S_ROOT => Cond::False,
            // Not matched on SVG content: refused where the rest matches.
            super::S_LANG | super::S_DIR | super::S_HAS => {
                *why |= W_STATE;
                Cond::True
            }
            S_EMPTY => yes(el.empty),
            S_LINK => {
                let attrs = self.el_attrs(&el);
                let link = name.eq_ignore_ascii_case(b"a")
                    && (svg::attr(attrs, b"href").is_some()
                        || svg::attr(attrs, b"xlink:href").is_some());
                yes(s.f & LINK_VISITED == 0 && link)
            }
            S_IS => {
                let (mut any, mut one) = (false, true);
                for k in s.a as usize..(s.a + s.b) as usize {
                    let t = self.simples[k];
                    if t.kind == S_OR {
                        any |= one;
                        one = true;
                    } else if one {
                        one = self.svg_simple(t, i, scope, why) == Cond::True;
                    }
                }
                any |= one;
                // (`:not()` of what is not matched: refused too.)
                yes(any != (s.f & IS_NOT != 0) || *why & W_STATE != 0)
            }
            _ => Cond::False,
        }
    }
}

fn name_of<'a>(c: &'a C, e: &SvgEl) -> &'a [u8] {
    &c.mem[e.name.0 as usize..(e.name.0 + e.name.1) as usize]
}
