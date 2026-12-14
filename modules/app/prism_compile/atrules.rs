//! `@import` (CSS Cascade 5 §2), `@layer` (§6.4) and `@namespace` (CSS
//! Namespaces 3), lowered when the document compiles as the reference browser reads
//! them:
//!
//! - an `@import` at a sheet's head (after `@charset` and `@layer`
//!   statements; anywhere else the reference browser ignores it) is a stylesheet the page
//!   names, read as a `<link>`'s is: under its media query list, if
//!   its `supports()` holds (unknown: refused), in its layer, its rules
//!   where the `@import` is in the cascade (`sheet_tree`);
//! - cascade layers: named (dotted, nested), anonymous, by statement or
//!   block, ordered where each is first declared, a layer's sublayers
//!   before its own rules and unlayered rules after every layer: the layer's
//!   rank is the top byte of each selector's specificity (`layer_ranks`);
//!   one first declared under a media query is refused only where the
//!   queries could order it differently from a sibling;
//!   `revert-layer` takes the value the layers below give the property
//!   (`revert_layers`); refused over a condition or a shorthand there;
//! - `@namespace`: a default namespace and prefixes; type and universal
//!   selectors (`ns|E`, `*|E`, `|E`) match by the element's namespace
//!   (HTML, SVG for `<svg>` and its content, MathML for `<math>`), a
//!   compound with neither by the default one (not inside `:is()`,
//!   `:where()` and `:not()`); an undeclared prefix drops the rule.
//!   `!important` is refused anywhere, so layers never reverse.

use super::*;

/// A namespace a type or universal selector matches (`Simple::a`): any,
/// HTML, SVG, MathML, or one no element Prism reads is in.
pub(super) const NS_ANY: i32 = 0;
const NS_SVG: i32 = 2;
const NS_OTHER: i32 = 4;

/// Most cascade layers a document declares.
pub(super) const MAX_LAYERS: usize = 32;
/// Most `revert-layer` declarations.
pub(super) const MAX_RL: usize = 8;
/// Most namespace prefixes a sheet declares.
pub(super) const MAX_NS: usize = 4;

/// A cascade layer: its name (empty: anonymous), the layer it is in (1 +
/// its index; 0 none), its rank, and where it is declared in cascade
/// order (`C::layer_seq`): first, under media query `cond` (`C::layer_cond`),
/// then first and last under another, and first under none.
#[derive(Clone, Copy, Default)]
pub(super) struct Layer {
    name: Span,
    par: u8,
    rank: u8,
    first: u16,
    next: u16,
    last: u16,
    plain: u16,
    cond: u32,
}

/// Rank of unlayered rules: above every layer.
const UNLAYERED: u32 = 0xFE;

/// Whether `h` begins with at-rule (or function) name `w`, in any case.
#[inline(never)]
pub(super) fn at_rule(h: &[u8], w: &[u8]) -> bool {
    h.len() >= w.len()
        && h[..w.len()].eq_ignore_ascii_case(w)
        && h.get(w.len())
            .is_none_or(|&c| w.ends_with(b"(") || !is_ident(c))
}

impl C {
    /// The URL at `mem[j..b]`, a string or a `url()`, and where it ends
    /// (white space around it is no part of it, as the URL parser takes
    /// it).
    #[inline(never)]
    fn url_at(&self, j: usize, b: usize) -> Option<(Span, usize)> {
        let m = fixed::at(&self.mem, ..b);
        let f = at_rule(fixed::at(m, j..), b"url(") as usize;
        let close = if f > 0 { b')' } else { *m.get(j)? };
        let s = j + 1 + 3 * f;
        let e = s + m.get(s..)?.iter().position(|&c| c == close)?;
        let mut t = trim(fixed::at(m, s..e));
        if f > 0 && t.len() > 1 && matches!(t[0], b'"' | b'\'') {
            t = &t[1..t.len() - 1];
        } else if f == 0 && close != b'"' && close != b'\'' {
            return None;
        }
        let at = t.as_ptr() as usize - m.as_ptr() as usize;
        Some((
            Span {
                s: at as u32,
                n: t.len() as u32,
            },
            e + 1,
        ))
    }

    /// The condition of a `<style>`'s or `<link>`'s sheet, its `media`:
    /// `None` when it is false.
    pub(super) fn media_attr(&mut self, e: u16) -> Option<Option<X>> {
        let Some(a) = self.attr(e, b"media") else {
            return Some(None);
        };
        let c = self.media(a.val, a.pos);
        self.under(None, c)
    }

    /// A sheet added (its document, where it stands, its link: 1 + its
    /// index, 0 none; its condition): comments out, then its `@import`s
    /// noted as links.
    pub(super) fn push_sheet(&mut self, s: Span, doc: u8, at: u32, link: u8, media: Option<X>) {
        let n = self.nsheets;
        if n >= MAX_FILES {
            self.bounded = true;
            self.error(at, msg!(b"more stylesheets than an image holds (16)"));
            return;
        }
        self.sheets[n] = s;
        self.sheet_doc[n] = doc;
        self.sheet_at[n] = at;
        self.sheet_link[n] = link;
        self.sheet_media[n] = media;
        self.nsheets += 1;
        let (mut i, end) = (s.s as usize, (s.s + s.n) as usize);
        self.blank_comments(i, end);
        loop {
            i = self.skip_ws(i, end);
            let semi = css_until(&self.mem, i, end, b';');
            if semi >= end || css_until(&self.mem, i, semi, b'{') < semi {
                return;
            }
            let pos = i as u32;
            let head = fixed::at(&self.mem, i..semi);
            if at_rule(head, b"@charset") || at_rule(head, b"@layer") {
                i = semi + 1;
                continue;
            }
            if !at_rule(head, b"@import") {
                return;
            }
            let j = self.skip_ws(i + 7, semi);
            i = semi + 1;
            let Some((url, after)) = self.url_at(j, semi) else {
                continue;
            };
            let mut j = self.skip_ws(after, semi);
            // `layer` or `layer(name)`: its sheet in that layer.
            let mut layer = Span::default();
            let rest = fixed::at(&self.mem, j..semi);
            if at_rule(rest, b"layer") || at_rule(rest, b"layer(") {
                layer = Span { s: j as u32, n: 0 };
                j += 5;
                if self.mem[j] == b'(' {
                    let c = j + close_paren(fixed::at(&self.mem, j..semi)).unwrap_or(0);
                    layer = Span {
                        s: j as u32 + 1,
                        n: c.saturating_sub(j + 1) as u32,
                    };
                    j = c + 1;
                }
            }
            j = self.skip_ws(j, semi);
            let rest = fixed::at(&self.mem, j..semi);
            if at_rule(rest, b"supports(") {
                let c = j + 8 + close_paren(fixed::at(&self.mem, j + 8..semi)).unwrap_or(0);
                match self.supports(j + 8, c + 1) {
                    0 => continue,
                    1 => {}
                    _ => {
                        self.error(
                            pos,
                            msg!(
                                b"an `@supports` condition Prism cannot answer as the browser does"
                            ),
                        );
                        continue;
                    }
                }
                j = c + 1;
            }
            let media = match self.media(
                Span {
                    s: j as u32,
                    n: (semi - j) as u32,
                },
                pos,
            ) {
                Cond::False => continue,
                Cond::True => None,
                Cond::Expr(x) => Some(x),
            };
            if !self.bg_beside(pos, url) {
                continue;
            }
            let l = self.nlinks;
            if l >= MAX_FILES {
                self.bounded = true;
                self.error(pos, msg!(b"more stylesheets than an image holds (16)"));
                return;
            }
            self.links[l] = url;
            self.link_pos[l] = url.s;
            self.link_cs[l] = Span::default();
            self.link_doc[l] = doc;
            self.link_imp[l] = n as u8 + 1;
            self.link_media[l] = media;
            self.link_layer[l] = layer;
            self.nlinks += 1;
        }
    }

    /// Sheet `k`'s rules under `media`: those of the sheets it imports
    /// first, each in its layer, where its `@import` is.
    pub(super) fn sheet_tree(&mut self, k: usize, media: Option<X>) {
        let mut at = self.sheets[k].s as usize;
        for c in 0..self.nsheets {
            let l = self.sheet_link[c] as usize;
            if l == 0 || self.link_imp[l - 1] as usize != k + 1 {
                continue;
            }
            // `@layer` statements before the `@import` declare their
            // layers before its one.
            self.layer_cond = media.map_or(0, |x| x.off + 1);
            at = self.head_layers(at, self.link_pos[l - 1] as usize);
            let m = match (media, self.sheet_media[c]) {
                (Some(a), Some(b)) => Some(self.xjoin(a, b, X_AND)),
                (a, b) => a.or(b),
            };
            let outer = self.cur_layer;
            let ly = self.link_layer[l - 1];
            if ly.s != 0 {
                self.layer_cond = m.map_or(0, |x| x.off + 1);
                self.cur_layer = self.layer_name(ly).unwrap_or(outer);
            }
            self.sheet_tree(c, m);
            self.cur_layer = outer;
        }
        let s = self.sheets[k];
        self.cur_doc = self.sheet_doc[k];
        self.ns_def = NS_ANY;
        self.nns = 0;
        self.ns_open = true;
        self.parse_block(s.s as usize, (s.s + s.n) as usize, media, false);
    }

    /// The `@layer` statements from `i` to an `@import`'s URL at `b`,
    /// declared; where that `@import` starts.
    fn head_layers(&mut self, mut i: usize, b: usize) -> usize {
        loop {
            i = self.skip_ws(i, b);
            let Some(n) = fixed::at(&self.mem, i..b).iter().position(|&c| c == b';') else {
                return i;
            };
            if at_rule(fixed::at(&self.mem, i..b), b"@layer") {
                self.layer_statement(i + 6, i + n);
            }
            i += n + 1;
        }
    }

    /// The layer named at `s` (dotted; empty: a new anonymous one) in the
    /// current one, declared where it is first met: 1 + its index; `None`
    /// for a name the reference browser does not parse (the rule is dropped).
    pub(super) fn layer_name(&mut self, s: Span) -> Option<u8> {
        let mut cur = self.cur_layer;
        self.layer_seq += 1;
        let seq = self.layer_seq;
        let name = trim_span(&self.mem, s);
        let (mut i, end) = (name.s as usize, (name.s + name.n) as usize);
        loop {
            let a = i;
            while i < end && self.mem[i] != b'.' {
                i += 1;
            }
            let seg = Span {
                s: a as u32,
                n: (i - a) as u32,
            };
            let t = self.bytes(seg);
            let bad = t.first().is_some_and(|c| c.is_ascii_digit())
                || t.iter().any(|&c| !is_ident(c) && c < 0x80);
            if bad || (t.is_empty() && name.n > 0) {
                return None;
            }
            let found = (0..self.nlayers).find(|&l| {
                let ly = self.layers[l];
                ly.par == cur && ly.name.n > 0 && self.bytes(ly.name) == t
            });
            cur = match found {
                Some(l) => l as u8 + 1,
                None if self.nlayers < MAX_LAYERS => {
                    self.layers[self.nlayers] = Layer {
                        name: seg,
                        par: cur,
                        first: seq,
                        next: u16::MAX,
                        plain: u16::MAX,
                        cond: self.layer_cond,
                        ..Layer::default()
                    };
                    self.nlayers += 1;
                    self.nlayers as u8
                }
                None => {
                    self.error(s.s, msg!(b"more than 32 cascade layers"));
                    return None;
                }
            };
            let (ly, c) = (&mut self.layers[cur as usize - 1], self.layer_cond);
            if c != ly.cond {
                ly.next = ly.next.min(seq);
                ly.last = seq;
            }
            if c == 0 {
                ly.plain = ly.plain.min(seq);
            }
            if i >= end {
                return Some(cur);
            }
            i += 1;
        }
    }

    /// `@layer a, b.c;`: each declared.
    pub(super) fn layer_statement(&mut self, a: usize, b: usize) {
        let (mut i, mut k) = (a, a);
        while i <= b {
            if i == b || self.mem[i] == b',' {
                if self
                    .layer_name(Span {
                        s: k as u32,
                        n: (i - k) as u32,
                    })
                    .is_none()
                {
                    return;
                }
                k = i + 1;
            }
            i += 1;
        }
    }

    /// Ranks for the layers (post order: a layer's sublayers below it),
    /// then each rule's selectors weighed by its layer's rank first.
    pub(super) fn layer_ranks(&mut self) {
        if self.nlayers == 0 {
            return;
        }
        // The reference browser orders a layer where it is first declared under a media
        // query that holds. A layer `a` first declared under one keeps its
        // place before a sibling `b` declared later unless `b` is declared
        // under another query (or none) before a declaration of `a` under
        // another and before `a`'s first under none: then the queries can
        // order them either way (queries taken as independent).
        for a in 0..self.nlayers {
            let x = self.layers[a];
            if (0..self.nlayers).any(|b| {
                let y = self.layers[b];
                let at = if y.cond == x.cond { y.next } else { y.first };
                y.par == x.par && x.first < y.first && at < x.last && at < x.plain
            }) {
                self.error(
                    x.name.s,
                    msg!(b"a cascade layer a media query reorders is not admitted"),
                );
                return;
            }
        }
        let mut r = 0;
        self.rank_in(0, &mut r);
        for k in 0..self.nrules {
            let rule = self.rules[k];
            let rank = match rule.layer {
                0 => UNLAYERED,
                l => self.layers[l as usize - 1].rank as u32,
            };
            for s in rule.sel..rule.sel + rule.nsel {
                self.sels[s as usize].spec |= rank << 24;
            }
        }
    }

    fn rank_in(&mut self, par: u8, r: &mut u8) {
        for l in 0..self.nlayers {
            if self.layers[l].par == par {
                self.rank_in(l as u8 + 1, r);
                *r += 1;
                self.layers[l].rank = *r;
            }
        }
    }

    /// `@namespace [prefix] url|string` at `mem[a..b]` (past the name),
    /// where the reference browser takes it: before any rule but `@charset`, `@import`
    /// and `@layer` statements.
    pub(super) fn namespace(&mut self, a: usize, b: usize) {
        if !self.ns_open {
            return;
        }
        let a = self.skip_ws(a, b);
        let mut k = a;
        while k < b && is_ident(self.mem[k]) {
            k += 1;
        }
        // A prefix, or `url(` (an identifier, then a parenthesis).
        let (p, k) = if k < b && self.mem[k] == b'(' {
            (a..a, a)
        } else {
            (a..k, self.skip_ws(k, b))
        };
        let Some((u, _)) = self.url_at(k, b) else {
            return;
        };
        let u = self.bytes(u);
        let ns = match supports::which(
            b"http://www.w3.org/1999/xhtml http://www.w3.org/2000/svg http://www.w3.org/1998/Math/MathML",
            u,
        ) {
            0 => NS_OTHER,
            n => n as i32,
        };
        if p.is_empty() {
            self.ns_def = ns;
        } else if self.nns < MAX_NS {
            let s = Span {
                s: p.start as u32,
                n: p.len() as u32,
            };
            self.nsp[self.nns] = (s, ns);
            self.nns += 1;
        } else {
            self.error(a as u32, msg!(b"more than 4 namespace prefixes"));
        }
    }

    /// The namespace a type or universal selector at `*i` matches, past
    /// its prefix (`ns|`, `*|`, `|`) where it has one; `None` for an
    /// undeclared prefix.
    pub(super) fn ns_prefix(&self, i: &mut usize, b: usize) -> Option<i32> {
        let m = &self.mem;
        let s = *i;
        let mut k = s + (m[s] == b'*') as usize;
        if m[s] != b'*' {
            while k < b && is_ident(m[k]) {
                k += 1;
            }
        }
        if k + 1 >= b || m[k] != b'|' || m[k + 1] == b'=' {
            return Some(self.ns_def);
        }
        let p = fixed::at(m, s..k);
        let ns = if p == b"*" {
            NS_ANY
        } else if p.is_empty() {
            NS_OTHER
        } else {
            let f = (0..self.nns).find(|&j| self.bytes(self.nsp[j].0) == p)?;
            self.nsp[f].1
        };
        *i = k + 1;
        Some(ns)
    }

    /// Whether element `e` is in namespace `ns` (`NS_ANY`: any).
    pub(super) fn ns_is(&self, e: u16, ns: i32) -> bool {
        ns == NS_ANY
            || ns
                == if self.tag_is(e, b"svg") {
                    NS_SVG
                } else if self.tag_is(e, b"math") {
                    3
                } else {
                    1
                }
    }

    /// Note declaration `d` if its value is `revert-layer`.
    pub(super) fn note_revert(&mut self, d: usize, loc: u32) {
        let v = self.decls[d].val;
        if !self.bytes(v).eq_ignore_ascii_case(b"revert-layer") {
            return;
        }
        if self.nrl >= MAX_RL {
            self.error(loc, msg!(b"too many declarations"));
            return;
        }
        self.rls[self.nrl] = (d as u16, v);
        self.nrl += 1;
    }

    /// Every `revert-layer` declaration as written: what a reader of the
    /// rules that are not an element's matches sees (`revert_layers`).
    pub(super) fn reverts_off(&mut self) {
        for t in 0..self.nrl {
            let (d, v) = self.rls[t];
            self.decls[d as usize].val = v;
        }
    }

    /// Each `revert-layer` declaration of the rules matching an element
    /// (`out`, in cascade order) given the value the layers below its own
    /// give its property, kept where none does (the user agent's).
    pub(super) fn revert_layers(&mut self, out: &[Match], n: usize) {
        // A layer's rank is its specificity's top byte; a `style`
        // attribute's (`u32::MAX`) is above the unlayered rules, as in
        // The reference browser.
        let rank = |m: &Match| m.spec >> 24;
        for k in 0..n {
            let rule = self.rules[fixed::at(out, k).rule as usize];
            for t in 0..self.nrl {
                let (d, orig) = self.rls[t];
                if d < rule.decl || d >= rule.decl + rule.ndecl {
                    continue;
                }
                let prop = self.decls[d as usize].prop;
                let mut val = orig;
                let rk = rank(&out[k]);
                'below: for j in (0..k).rev() {
                    let m = out[j];
                    let r = self.rules[m.rule as usize];
                    if r.ua {
                        break;
                    }
                    if rank(&m) >= rk {
                        continue;
                    }
                    for e in (r.decl..r.decl + r.ndecl).rev() {
                        let de = self.decls[e as usize];
                        let (a, b) = (self.bytes(prop), self.bytes(de.prop));
                        let seg = |x: &[u8]| {
                            let s = &x[..x.iter().position(|&c| c == b'-').unwrap_or(x.len())];
                            words(b"all inset gap place columns white", s) || x == b"font"
                        };
                        let first = |x: &[u8]| {
                            x.split(|&c| c == b'-').next() == a.split(|&c| c == b'-').next()
                        };
                        if a != b && !first(b) && !seg(a) && !seg(b) {
                            continue;
                        }
                        if a != b || m.cond != Cond::True || r.hint {
                            self.error(
                                self.decls[d as usize].pos,
                                msg!(b"`revert-layer` over a condition or a shorthand is not resolved by Prism yet"),
                            );
                            break 'below;
                        }
                        val = de.val;
                        break 'below;
                    }
                }
                self.decls[d as usize].val = val;
            }
        }
    }
}
