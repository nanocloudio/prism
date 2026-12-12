//! `::first-letter` and `::first-line` (CSS Pseudo-Elements 4 §3), lowered
//! by the compiler to inline boxes, as `::before` and `::after` are
//! (`generate_pseudos`), so the session lays them out and paints them as
//! any element and needs no code for them. What they cover is what the reference browser
//! 150 covers:
//!
//! - Only a block container originates them (`display` block, list-item,
//!   inline-block, flow-root, table-cell, table-caption), and only for
//!   the inline content it holds itself: the reference browser carries neither into a
//!   child block, and a first line or letter after one is none.
//! - `::first-letter` is in the first text of that content (generated
//!   `::before` text counts) that is not collapsible white space, in that
//!   text alone: its leading punctuation (any P*) and space separators
//!   (Zs but U+3000), then one grapheme cluster that is not a control, a
//!   format character, U+3000 or a mark, then the punctuation that follows
//!   it (P* but Ps and Pd). With no letter there, the punctuation alone.
//!   An inline element is looked into; `display: none`, floats and
//!   positioned boxes are passed over; a `<br>`, an image, an inline
//!   block or a block ends the search with no letter. The box wraps those
//!   characters inside the innermost element holding them and inherits
//!   from it (the fictional tag sequence).
//! - `::first-line` wraps what is on the first line, which the compiler
//!   knows only where that line cannot wrap: under `nowrap` or `pre`, or
//!   where it holds nothing UAX #14 could break at before the first forced
//!   break (`<br>`, a preserved newline), the first child block or the
//!   end: no white space before a character, only Latin letters and
//!   digits, and punctuation (`.,!?:;)"'`) only at its end. That is
//!   checked without the line breaking tables (`linebreak.rs`, which
//!   would not fit the compiler's module), so it refuses some lines
//!   layout would not wrap either. Elsewhere it is refused at the element, as is
//!   a first line ending inside an inline element. What it wraps inherits
//!   from it (`El::inh`), selectors still match the document tree.
//!
//! Each takes only the properties the reference browser applies to it; the rest are
//! dropped from its rules as the reference browser ignores them (`pseudo_decls`).
//! `initial-letter` is dropped at parse, as the reference browser parses none
//! (`compile.rs` `unparsed`). A floated first letter is refused: text
//! does not wrap around floats in Prism.

use super::super::shape::segment;
// The code point at a byte: the one UTF-8 decoder (`shape::utf8`).
use super::super::shape::utf8 as decode;
use super::*;

#[path = "punct_data.rs"]
mod punct_data;

/// The most items of a first line its wrap opportunities are checked over.
const LINE_ITEMS: usize = 256;
/// The most code points of a first letter's grapheme cluster.
const CLUSTER: usize = 16;

/// How an element takes part in the line its parent's content makes, from
/// its unconditional rules.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Flow {
    Inline,
    Contents,
    None,
    /// A block container (`display` block, list-item, inline-block, ...).
    Container,
    /// Any other box (flex, grid, table, ...).
    Other,
    /// Floated or absolutely positioned: out of the line.
    Out,
    /// It may change while the document runs (a condition, a template,
    /// `data-show`, `data-hide`).
    Unknown,
}

/// What a search for the first letter found.
enum Find {
    /// Nothing yet: go on after this.
    Next,
    /// No first letter.
    Stop,
    /// Bytes `start..end` of text run `run`.
    Found(u16, u32, u32),
}

/// A first line's items, as layout makes them (`inline.rs`), each an
/// `IT_*` kind: enough to know that UAX #14 finds no opportunity in it.
struct Items {
    kind: crate::document::fixed::Arr<u8, LINE_ITEMS>,
    n: usize,
    over: bool,
    /// A character came (collapsible spaces before it are removed).
    started: bool,
}

/// An inline box's edge.
const IT_EDGE: u8 = 0;
/// A space or preserved tab.
const IT_SPACE: u8 = 1;
/// A Latin letter or digit (Line_Break AL or NU).
const IT_LETTER: u8 = 2;
/// Punctuation no break comes before (QU, CL, CP, EX, IS).
const IT_PUNCT: u8 = 3;
/// Any other character.
const IT_OTHER: u8 = 4;

impl Items {
    fn push(&mut self, kind: u8) {
        if self.n >= LINE_ITEMS {
            self.over = true;
            return;
        }
        self.kind[self.n] = kind;
        self.n += 1;
        self.started |= kind >= IT_LETTER;
    }

    /// Whether the line may wrap anywhere, for all this can show: any
    /// character but a Latin letter or digit, a space before a character
    /// (UAX #14 LB18), or punctuation before a letter. Letters and digits
    /// do not break between them (LB23, LB28), nor before the
    /// punctuation (LB13, LB19), nor at an edge between characters
    /// (`inline::opportunity`).
    fn may_wrap(&self) -> bool {
        let (mut space, mut punct) = (false, false);
        self.over
            || self.kind[..self.n].iter().any(|&k| match k {
                IT_SPACE => {
                    space = true;
                    false
                }
                IT_PUNCT => {
                    punct = true;
                    space
                }
                IT_LETTER => space || punct,
                IT_OTHER => true,
                _ => false,
            })
    }
}

/// A character's `IT_*` kind.
fn item_kind(cp: u32) -> u8 {
    let latin = matches!(cp, 0x30..=0x39 | 0x41..=0x5A | 0x61..=0x7A | 0xC0..=0x17F)
        && cp != 0xD7
        && cp != 0xF7;
    if latin {
        IT_LETTER
    } else if matches!(
        cp,
        0x21 | 0x22 | 0x27 | 0x29 | 0x2C | 0x2E | 0x3A | 0x3B | 0x3F
    ) {
        IT_PUNCT
    } else {
        IT_OTHER
    }
}

/// `cp`'s group in `punct_data` (0, `PRECEDES`, `PUNCT`, `SPACE`).
fn punct(cp: u32) -> u8 {
    use punct_data::*;
    if cp < 0x10000 {
        let i = PUNCT_BMP_START.partition_point(|&s| s as u32 <= cp);
        *fixed::at(&PUNCT_BMP_VALUE[..], i.saturating_sub(1))
    } else {
        let i = PUNCT_SUP.partition_point(|&r| r >> 8 <= cp);
        ((*fixed::at(&PUNCT_SUP[..], i.saturating_sub(1))) & 0xFF) as u8
    }
}

/// The bytes of `t` that are first-letter text, as the reference browser finds it,
/// under white space collapse `collapse` (`WS_*` low bits), in Dutch
/// (`dutch`: the digraph IJ is one letter): `None` when `t` is
/// collapsible white space only, `Some(None)` when there is no letter.
fn letter_span(t: &[u8], collapse: u8, dutch: bool) -> Option<Option<(u32, u32)>> {
    let skip = |b: u8| match collapse {
        WS_NORMAL => matches!(b, b' ' | b'\t' | b'\n' | b'\r' | 0x0C),
        WS_PRE_LINE => matches!(b, b' ' | b'\t'),
        _ => false,
    };
    let n = t.len();
    let mut i = 0;
    while i < n && skip(t[i]) {
        i += 1;
    }
    if i == n {
        return None;
    }
    let start = i;
    // Punctuation and spaces before the letter.
    while i < n {
        let (cp, l) = decode(fixed::at(t, i..));
        match punct(cp) {
            punct_data::PRECEDES | punct_data::PUNCT => i += l,
            punct_data::SPACE if cp != 0x3000 => i += l,
            _ => break,
        }
    }
    if i == n {
        return Some(Some((start as u32, n as u32)));
    }
    // The letter: one grapheme cluster, not starting with a control, a
    // format character, a mark or U+3000.
    let (cp, _) = decode(fixed::at(t, i..));
    let g = segment::grapheme_value(cp) & 0x0F;
    if cp == 0x3000
        || matches!(
            g,
            segment::data::G_CONTROL
                | segment::data::G_CR
                | segment::data::G_LF
                | segment::data::G_EXTEND
                | segment::data::G_ZWJ
                | segment::data::G_SPACINGMARK
        )
    {
        return Some(None);
    }
    let mut cps = [0u32; CLUSTER];
    let mut ends = [0usize; CLUSTER];
    let mut m = 0;
    let mut j = i;
    while j < n && m < CLUSTER {
        let (c, l) = decode(fixed::at(t, j..));
        cps[m] = c;
        j += l;
        ends[m] = j;
        m += 1;
    }
    let k = (1..m).find(|&k| cluster_break(&cps, m, k)).unwrap_or(m);
    i = *fixed::at(&ends[..], k - 1);
    // The reference browser takes `ij` or `IJ` (not `Ij`) as one letter in Dutch, the
    // `j` with any marks its cluster holds.
    if dutch && k == 1 && t.get(i).copied() == Some(cp as u8 + 1) && matches!(cp, 0x49 | 0x69) {
        let (mut m, mut j) = (0, i);
        while j < n && m < CLUSTER {
            let (c, l) = decode(fixed::at(t, j..));
            cps[m] = c;
            j += l;
            ends[m] = j;
            m += 1;
        }
        let k = (1..m).find(|&k| cluster_break(&cps, m, k)).unwrap_or(m);
        i = *fixed::at(&ends[..], k - 1);
    }
    // Punctuation after it.
    while i < n {
        let (cp, l) = decode(fixed::at(t, i..));
        if punct(cp) != punct_data::PUNCT {
            break;
        }
        i += l;
    }
    Some(Some((start as u32, i as u32)))
}

/// Whether `p` applies to `::first-letter` in the reference browser (what
/// `getComputedStyle` reflects on it); a custom or prefixed property is
/// left to the cascade.
fn first_letter_applies(p: &[u8]) -> bool {
    p.starts_with(b"-")
        || p.starts_with(b"font")
        || p.starts_with(b"background")
        || p.starts_with(b"margin")
        || p.starts_with(b"padding")
        || (p.starts_with(b"border") && !matches!(as_word(p), "border-collapse" | "border-spacing"))
        || p.starts_with(b"text-decoration")
        || p.starts_with(b"shape-")
        || words(b"color line-height letter-spacing word-spacing text-transform vertical-align float opacity box-shadow text-shadow", p)
}

/// Whether `p` applies to `::first-line` in the reference browser.
fn first_line_applies(p: &[u8]) -> bool {
    p.starts_with(b"-")
        || p.starts_with(b"font")
        || p.starts_with(b"background")
        || p.starts_with(b"text-decoration")
        || words(b"color line-height letter-spacing word-spacing text-transform vertical-align opacity text-shadow", p)
}

/// Whether `p` applies to `::marker` in the reference browser (servo's
/// `PropertyRestrictions::marker`).
fn marker_applies(p: &[u8]) -> bool {
    p.starts_with(b"font")
        || p.starts_with(b"animation")
        || p.starts_with(b"transition")
        || p.starts_with(b"text-emphasis")
        || p.starts_with(b"white-space")
        || p.starts_with(b"text-wrap")
        || p.starts_with(b"counter-")
        || words(b"color content cursor direction hyphens line-height quotes text-combine-upright text-orientation text-shadow text-transform unicode-bidi -moz-osx-font-smoothing", p)
}

/// What a `display` value makes an element on a line.
fn display_flow(v: &[u8]) -> Flow {
    match as_word(v) {
        "none" => Flow::None,
        "contents" => Flow::Contents,
        "inline" => Flow::Inline,
        "block" | "list-item" | "inline-block" | "flow-root" | "table-cell" | "table-caption" => {
            Flow::Container
        }
        _ => Flow::Other,
    }
}

/// An element that is replaced (or void): its content is not text.
fn replaced(t: &[u8]) -> bool {
    words(b"img svg video audio input br textarea select", t)
}

/// The pseudo-elements the reference browser parses in a page's style sheets after
/// `::` (the reference release's list: those
/// enabled in content, with the legacy aliases), and the functional ones.
const PE_PLAIN: &[u8] = b"after before marker backdrop first-letter first-line selection \
    target-text view-transition placeholder file-selector-button details-content cue \
    -moz-progress-bar -moz-range-track -moz-range-progress -moz-range-thumb -moz-meter-bar \
    -moz-color-swatch -moz-selection -moz-placeholder -moz-list-bullet -moz-list-number";
const PE_FN: &[u8] = b"highlight part slotted view-transition-group \
    view-transition-image-pair view-transition-old view-transition-new";

impl C {
    /// Whether selector list `mem[a..b]` names, outside parentheses, a
    /// pseudo-element the reference browser does not parse (`::scroll-button`,
    /// `::slider-thumb`, `::marker(x)`, `::-webkit-x:hover`, ...), which
    /// makes it drop the whole rule. An unknown `::-webkit-*` alone
    /// it parses and matches nothing (`simple_at`), except in `@supports
    /// selector()` (`sup`).
    pub(super) fn bad_pseudo(&self, a: usize, b: usize, sup: bool) -> bool {
        let m = &self.mem;
        let (mut i, mut depth, mut q) = (a, 0u32, 0u8);
        while i < b {
            let c = m[i];
            i += 1;
            if c == b'\\' {
                i += 1;
            } else if q != 0 {
                q *= (c != q) as u8;
            } else if c == b'"' || c == b'\'' {
                q = c;
            } else if c == b'(' || c == b'[' {
                depth += 1;
            } else if c == b')' || c == b']' {
                depth = depth.saturating_sub(1);
            } else if c == b':' && depth == 0 && i < b && m[i] == b':' {
                let s = i + 1;
                let mut k = s;
                while k < b && is_ident(m[k]) {
                    k += 1;
                }
                let next = if k < b { m[k] } else { 0 };
                let mut lb = [0u8; 40];
                let name = super::supports::low(fixed::at(m, s..k), &mut lb);
                let ok = if next == b'(' {
                    words(PE_FN, name)
                } else {
                    words(PE_PLAIN, name) || (!sup && name.starts_with(b"-webkit-") && next != b':')
                };
                if k > s && next != b'\\' && next < 0x80 && !ok {
                    return true;
                }
                i = k;
            }
        }
        false
    }

    /// The element `e` inherits from: its document parent, or the
    /// first-letter or first-line box it is in.
    pub(super) fn inh_parent(&self, e: u16) -> u16 {
        let el = &self.els[e as usize];
        if el.inh != NO {
            el.inh
        } else {
            el.dparent
        }
    }

    /// Drop from rule `r` (a `::first-letter` or `::first-line` rule) the
    /// declarations its pseudo-elements ignore, as the reference browser does; refuse a
    /// property that applies to one selector of the rule and not another.
    pub(super) fn pseudo_decls(&mut self, r: usize) {
        let rule = self.rules[r];
        let (mut letter, mut line, mut marker, mut other) = (false, false, false, false);
        for s in rule.sel..rule.sel + rule.nsel {
            match self.sels[s as usize].pseudo {
                PE_FIRST_LETTER => letter = true,
                PE_FIRST_LINE => line = true,
                super::marker::PE_MARKER => marker = true,
                _ => other = true,
            }
        }
        if !letter && !line && !marker {
            return;
        }
        let mut keep = rule.decl;
        for d in rule.decl..rule.decl + rule.ndecl {
            let decl = self.decls[d as usize];
            let p = self.bytes(decl.prop);
            let (a, b, m) = (
                first_letter_applies(p),
                first_line_applies(p),
                marker_applies(p),
            );
            if (!letter || a) && (!line || b) && (!marker || m) {
                self.decls[keep as usize] = decl;
                keep += 1;
            } else if other || (letter && a) || (line && b) || (marker && m) {
                self.error(
                    decl.pos,
                    msg!(b"this property applies to some selectors of the rule and not its pseudo-element, which ignores it: give that a rule of its own"),
                );
            }
        }
        self.rules[r].ndecl = keep - rule.decl;
    }

    /// Generate each block container's `::first-letter` and `::first-line`
    /// boxes, after its `::before` and `::after` (whose text counts).
    pub(super) fn first_letters_and_lines(&mut self) {
        let has = |pe: u8, c: &C| c.sels[..c.nsel].iter().any(|s| s.pseudo == pe);
        let (letters, lines) = (has(PE_FIRST_LETTER, self), has(PE_FIRST_LINE, self));
        if !letters && !lines {
            return;
        }
        let n = self.nel;
        for e in 0..n {
            let e = e as u16;
            let el = self.els[e as usize];
            if el.anon || el.kind == K_EACH || el.pseudo != PE_NONE || el.pic != NO {
                continue;
            }
            if replaced(self.bytes(el.tag)) {
                continue;
            }
            let mut p = e;
            while p != NO && p != self.body {
                p = self.els[p as usize].parent;
            }
            if p != self.body {
                continue;
            }
            let letter = letters && self.has_pseudo(e, PE_FIRST_LETTER);
            let line = lines && self.has_pseudo(e, PE_FIRST_LINE);
            if !(letter || line) {
                continue;
            }
            match self.flow_as(e, true) {
                Flow::Container => {}
                Flow::Unknown if el.kind != K_EACH => {
                    self.error(
                        el.pos,
                        msg!(b"whether this element has a `::first-letter` or `::first-line` changes while the document runs (`data-show`, `data-hide` or a condition on `display`, `float` or `position`)"),
                    );
                    continue;
                }
                _ => continue,
            }
            let bound =
                self.attr(e, b"data-text").is_some() || self.attr(e, b"data-field").is_some();
            if bound {
                self.error(
                    el.pos,
                    msg!(b"an element whose text is bound (`data-text`, `data-field`) has no `::first-letter` or `::first-line` in Prism"),
                );
                continue;
            }
            if letter {
                self.first_letter(e);
            }
            if line {
                self.first_line(e);
            }
        }
    }

    /// Whether a rule selects `pe` of `e`, under any condition.
    pub(super) fn has_pseudo(&mut self, e: u16, pe: u8) -> bool {
        for s in 0..self.nsel {
            let sel = self.sels[s];
            if sel.pseudo == pe
                && !sel.focus
                && self.match_from(sel, sel.ncomp - 1, e) != Cond::False
            {
                return true;
            }
        }
        false
    }

    /// How `e` takes part in a line (`Flow`), or with `origin` what it is
    /// as the originating element; its diagnostics left to the passes that
    /// read its rules.
    fn flow(&mut self, e: u16) -> Flow {
        self.flow_as(e, false)
    }

    fn flow_as(&mut self, e: u16, origin: bool) -> Flow {
        let el = self.els[e as usize];
        if el.kind == K_EACH
            || self.attr(e, b"data-show").is_some()
            || self.attr(e, b"data-hide").is_some()
        {
            return Flow::Unknown;
        }
        let mut ms = [Match {
            spec: 0,
            order: 0,
            rule: 0,
            cond: Cond::True,
        }; MAX_MATCH];
        let (diag, errors) = (self.diag_len, self.errors);
        let n = self.matches(e, &mut ms);
        self.diag_len = diag;
        self.errors = errors;
        let (mut d, mut out, mut cond) = (Flow::Inline, false, false);
        let mut float = false;
        for m in fixed::at(&ms, ..n) {
            let rule = self.rules[m.rule as usize];
            for k in rule.decl..rule.decl + rule.ndecl {
                let decl = self.decls[k as usize];
                let (p, v) = (self.bytes(decl.prop), self.bytes(decl.val));
                if !matches!(as_word(p), "display" | "float" | "position") {
                    continue;
                }
                if m.cond != Cond::True {
                    cond = true;
                    continue;
                }
                match as_word(p) {
                    "display" => d = display_flow(v),
                    "float" => float = v != b"none",
                    _ => out = matches!(as_word(v), "absolute" | "fixed"),
                }
            }
        }
        if cond {
            Flow::Unknown
        } else if d == Flow::None {
            d
        } else if float || out {
            // A float or positioned box is blockified: a block container
            // when it originates the pseudo-elements, out of the line when
            // it is in one.
            if origin && matches!(d, Flow::Inline | Flow::Container) {
                Flow::Container
            } else {
                Flow::Out
            }
        } else {
            d
        }
    }

    /// `e`'s `white-space` from its unconditional rules and its
    /// ancestors': `None` where a condition sets it.
    pub(super) fn ws_static(&mut self, e: u16) -> Option<u8> {
        let mut chain = [NO; MAX_DEPTH];
        let (mut n, mut a) = (0, e);
        while a != NO && n < MAX_DEPTH {
            chain[n] = a;
            n += 1;
            a = self.els[a as usize].dparent;
        }
        let mut w = WS_NORMAL;
        let mut ms = [Match {
            spec: 0,
            order: 0,
            rule: 0,
            cond: Cond::True,
        }; MAX_MATCH];
        for &a in (*fixed::at(&chain[..], ..n)).iter().rev() {
            if self.els[a as usize].anon || self.els[a as usize].kind == K_EACH {
                continue;
            }
            let (diag, errors) = (self.diag_len, self.errors);
            let k = self.matches(a, &mut ms);
            self.diag_len = diag;
            self.errors = errors;
            for m in fixed::at(&ms, ..k) {
                let rule = self.rules[m.rule as usize];
                for d in rule.decl..rule.decl + rule.ndecl {
                    let decl = self.decls[d as usize];
                    let (p, v) = (self.bytes(decl.prop), self.bytes(decl.val));
                    if !ws_property(p) {
                        continue;
                    }
                    if m.cond != Cond::True {
                        return None;
                    }
                    if let Some(x) = white_space(p, v) {
                        w = ws_onto(w, x);
                    }
                }
            }
        }
        Some(w)
    }

    /// An element's box with no links but its parents.
    pub(super) fn new_box(&mut self, tag: Span, parent: u16, dparent: u16, pos: u32) -> u16 {
        if self.nel >= MAX_EL {
            self.bounded = true;
            self.error(pos, msg!(b"too many elements"));
            return NO;
        }
        let id = self.nel as u16;
        self.els[self.nel] = El {
            tag,
            parent,
            dparent,
            pos,
            ..EL0
        };
        self.nel += 1;
        id
    }

    /// A text run of `parent` holding `text`, unlinked.
    fn new_run(&mut self, parent: u16, dparent: u16, text: Span, pos: u32) -> u16 {
        let tag = self.push_text_tag();
        let r = self.new_box(tag, parent, dparent, pos);
        if r != NO {
            let el = &mut self.els[r as usize];
            el.anon = true;
            el.has_text = true;
            el.text = text;
            el.kind = K_RUN;
        }
        r
    }

    /// The tag a generated box carries.
    fn pseudo_tag(&mut self, name: &[u8]) -> Option<Span> {
        let s = self.ml as u32;
        self.push_mem(name).then_some(Span {
            s,
            n: name.len() as u32,
        })
    }

    /// Link `c` into `p`'s children after `prev` (first when `NO`).
    fn link_after(&mut self, p: u16, prev: u16, c: u16) {
        let next = if prev == NO {
            self.els[p as usize].first
        } else {
            self.els[prev as usize].next
        };
        self.els[c as usize].next = next;
        self.els[c as usize].parent = p;
        if prev == NO {
            self.els[p as usize].first = c;
        } else {
            self.els[prev as usize].next = c;
        }
        if next == NO {
            self.els[p as usize].last = c;
        }
    }

    /// `c`'s earlier sibling among `p`'s children.
    fn prev_child(&self, p: u16, c: u16) -> u16 {
        let mut prev = NO;
        let mut k = self.els[p as usize].first;
        while k != NO && k != c {
            prev = k;
            k = self.els[k as usize].next;
        }
        prev
    }

    /// Where `b`'s first letter is: in its children, then theirs.
    fn find_letter(&mut self, p: u16) -> Find {
        let mut c = self.els[p as usize].first;
        while c != NO {
            let ce = self.els[c as usize];
            if ce.anon {
                let Some(ws) = self.ws_static(ce.dparent) else {
                    self.error(ce.pos, msg!(b"`white-space` around a `::first-letter` applies under no condition in Prism"));
                    return Find::Stop;
                };
                let dutch = self.dutch(ce.dparent);
                let t = self.bytes(ce.text);
                match letter_span(t, ws & WS_COLLAPSE, dutch) {
                    None => {}
                    Some(None) => {
                        // The reference browser takes a preserved tab into the letter.
                        #[allow(
                            clippy::manual_contains,
                            reason = "slice::contains links memchr into the first-letter tab check"
                        )]
                        let tab = t.iter().any(|&c| c == b'\t');
                        if ws & WS_COLLAPSE != WS_NORMAL && tab {
                            self.error(
                                ce.pos,
                                msg!(b"a `::first-letter` after a preserved tab is not laid out (the browser takes the tab into it)"),
                            );
                        }
                        return Find::Stop;
                    }
                    Some(Some((a, b))) => return Find::Found(c, a, b),
                }
                c = ce.next;
                continue;
            }
            if replaced(self.bytes(ce.tag)) || ce.pic != NO {
                return Find::Stop;
            }
            match self.flow(c) {
                Flow::None | Flow::Out => {}
                Flow::Inline | Flow::Contents => {
                    let bound = self.attr(c, b"data-text").is_some()
                        || self.attr(c, b"data-field").is_some();
                    if bound {
                        self.error(
                            ce.pos,
                            msg!(b"a `::first-letter` would be in bound text (`data-text`, `data-field`), which changes while the document runs"),
                        );
                        return Find::Stop;
                    }
                    match self.find_letter(c) {
                        Find::Next => {}
                        f => return f,
                    }
                }
                Flow::Unknown => {
                    self.error(
                        ce.pos,
                        msg!(b"whether this element comes before a `::first-letter` changes while the document runs (a template, `data-show`, `data-hide` or a condition on `display`, `float` or `position`)"),
                    );
                    return Find::Stop;
                }
                _ => return Find::Stop,
            }
            c = ce.next;
        }
        Find::Next
    }

    /// Whether `e`'s language (its nearest `lang`) is Dutch.
    fn dutch(&self, mut e: u16) -> bool {
        while e != NO {
            if let Some(a) = self.attr(e, b"lang") {
                let v = self.bytes(a.val);
                return v.len() >= 2
                    && v[..2].eq_ignore_ascii_case(b"nl")
                    && (v.len() == 2 || v[2] == b'-');
            }
            e = self.els[e as usize].dparent;
        }
        false
    }

    /// The position of a declaration floating `e`'s `pe` box.
    fn pseudo_float(&mut self, e: u16, pe: u8) -> Option<u32> {
        self.reverts_off();
        for r in 0..self.nrules {
            let rule = self.rules[r];
            let hit = (rule.sel..rule.sel + rule.nsel).any(|s| self.sels[s as usize].pseudo == pe);
            if !hit {
                continue;
            }
            for d in rule.decl..rule.decl + rule.ndecl {
                let decl = self.decls[d as usize];
                if self.bytes(decl.prop) != b"float" || self.bytes(decl.val) == b"none" {
                    continue;
                }
                for s in rule.sel..rule.sel + rule.nsel {
                    let sel = self.sels[s as usize];
                    if sel.pseudo == pe && self.match_from(sel, sel.ncomp - 1, e) != Cond::False {
                        return Some(decl.pos);
                    }
                }
            }
        }
        None
    }

    /// Wrap `b`'s first letter in a `::first-letter` box inside the
    /// innermost element holding it.
    fn first_letter(&mut self, b: u16) {
        let Find::Found(r, start, end) = self.find_letter(b) else {
            return;
        };
        if let Some(pos) = self.pseudo_float(b, PE_FIRST_LETTER) {
            self.error(
                pos,
                msg!(b"a floated `::first-letter` is not laid out yet: text does not wrap around floats in Prism"),
            );
            return;
        }
        let run = self.els[r as usize];
        if start > 0 && self.letter_split(b, decode(&self.bytes(run.text)[start as usize..]).0) {
            self.error(
                run.pos,
                msg!(b"a `::first-letter` after white space in its text, in a right-to-left paragraph or of right-to-left text, is not laid out: the browser draws none there"),
            );
            return;
        }
        let p = run.parent;
        let Some(tag) = self.pseudo_tag(b"::first-letter") else {
            return;
        };
        let fl = self.new_box(tag, p, b, run.pos);
        if fl == NO {
            return;
        }
        self.els[fl as usize].pseudo = PE_FIRST_LETTER;
        self.els[fl as usize].inh = if p == b { NO } else { p };
        let t = run.text;
        let letter = Span {
            s: t.s + start,
            n: end - start,
        };
        let lt = self.new_run(fl, fl, letter, run.pos);
        if lt == NO {
            return;
        }
        self.link_after(fl, NO, lt);
        self.els[p as usize].elems += 1;
        let rest = Span {
            s: t.s + end,
            n: t.n - end,
        };
        if start == 0 {
            // The box takes the run's place; the run keeps the rest.
            let prev = self.prev_child(p, r);
            self.link_after(p, prev, fl);
            if rest.n == 0 {
                // The run leaves the tree (and, parentless, the image): a
                // root of its own with no siblings, or `pre_next` would
                // walk from it back into the tree for ever.
                self.els[fl as usize].next = run.next;
                if run.next == NO {
                    self.els[p as usize].last = fl;
                }
                self.els[r as usize].parent = NO;
                self.els[r as usize].next = NO;
            } else {
                self.els[r as usize].text = rest;
            }
        } else {
            // The run keeps its leading white space.
            self.els[r as usize].text.n = start;
            self.link_after(p, r, fl);
            if rest.n > 0 {
                let rr = self.new_run(p, run.dparent, rest, run.pos);
                if rr == NO {
                    return;
                }
                self.els[rr as usize].inh = run.inh;
                self.link_after(p, fl, rr);
            }
        }
    }

    /// Whether white space before first letter `cp` of block `b`'s text is
    /// another bidi run than the letter: `b`'s paragraph is right-to-left
    /// or the letter is. The reference engine's first-letter frame does not reach past
    /// such a run there and styles nothing (the reference browser, checked). `b`'s
    /// ancestors' directions are set early (`styles` sets them again).
    fn letter_split(&mut self, b: u16, cp: u32) -> bool {
        let mut chain = [NO; MAX_DEPTH];
        let (mut n, mut a) = (0, b);
        while a != NO && n < MAX_DEPTH {
            chain[n] = a;
            n += 1;
            a = self.inh_parent(a);
        }
        let (diag, errors) = (self.diag_len, self.errors);
        for &a in (*fixed::at(&chain[..], ..n)).iter().rev() {
            self.els[a as usize].st_rtl = self.text_rtl(a);
        }
        self.diag_len = diag;
        self.errors = errors;
        self.els[b as usize].st_rtl || super::fonts::rtl_class(cp)
    }

    /// The items of `t`, text of a first line, onto `items`, white space
    /// collapsed (`collapse`) as layout does; the position of its first
    /// preserved newline, which ends the line, if any.
    fn line_text(t: &[u8], collapse: u8, items: &mut Items) -> Option<usize> {
        let breaks = matches!(collapse, WS_PRE_WRAP | WS_PRE_LINE | WS_BREAK_SPACES);
        let mut i = 0;
        while i < t.len() {
            let (cp, l) = decode(fixed::at(t, i..));
            if cp == 0x0A && breaks {
                return Some(i);
            }
            let space = matches!(cp, 0x20 | 0x09 | 0x0A | 0x0D | 0x0C);
            let collapses = match collapse {
                WS_NORMAL => space,
                WS_PRE_LINE => matches!(cp, 0x20 | 0x09),
                _ => false,
            };
            if collapses {
                if items.started {
                    items.push(IT_SPACE);
                }
            } else if cp == 0x20 || cp == 0x09 {
                items.push(IT_SPACE);
            } else {
                items.push(item_kind(cp));
            }
            i += l;
        }
        None
    }

    /// The items of inline element `e`'s content onto `items`; `false`
    /// (reported) where the first line could not be wrapped as a whole:
    /// a forced break inside it, or what is not text or inline.
    fn line_inline(&mut self, e: u16, collapse: u8, items: &mut Items) -> bool {
        let mut next = self.els[e as usize].first;
        while next != NO {
            let c = next;
            let ce = self.els[c as usize];
            next = ce.next;
            if ce.anon {
                let t = self.bytes(ce.text);
                if Self::line_text(t, collapse, items).is_some() {
                    self.error(ce.pos, msg!(b"the first line ends inside an inline element here, which Prism does not split for `::first-line` yet"));
                    return false;
                }
                continue;
            }
            let t = self.bytes(ce.tag);
            if t == b"br" {
                self.error(ce.pos, msg!(b"the first line ends inside an inline element here, which Prism does not split for `::first-line` yet"));
                return false;
            }
            let f = if replaced(t) || ce.pic != NO {
                Flow::Other
            } else {
                self.flow(c)
            };
            let bound =
                self.attr(c, b"data-text").is_some() || self.attr(c, b"data-field").is_some();
            match f {
                Flow::None => {}
                Flow::Inline | Flow::Contents if !bound => {
                    let edge = f == Flow::Inline;
                    if edge {
                        items.push(IT_EDGE);
                    }
                    if !self.line_inline(c, collapse, items) {
                        return false;
                    }
                    if edge {
                        items.push(IT_EDGE);
                    }
                }
                _ => {
                    self.error(
                        ce.pos,
                        msg!(b"`::first-line` here: an image, inline block, float, positioned box, bound text or conditional element on the first line is not laid out with it yet"),
                    );
                    return false;
                }
            }
        }
        true
    }

    /// Wrap what is on `b`'s first line in a `::first-line` box, where
    /// the compiler can prove where that line ends.
    fn first_line(&mut self, b: u16) {
        let pos = self.els[b as usize].pos;
        let Some(ws) = self.ws_static(b) else {
            self.error(pos, msg!(b"`white-space` applies under no condition on an element with a `::first-line` in Prism"));
            return;
        };
        let collapse = ws & WS_COLLAPSE;
        let mut items = Items {
            kind: crate::document::fixed::Arr([0; LINE_ITEMS]),
            n: 0,
            over: false,
            started: false,
        };
        // The children on the first line: `first..=last`, then part of
        // `split` (a run whose preserved newline ends the line) up to `at`.
        let mut last = NO;
        let mut split = None;
        let mut c = self.els[b as usize].first;
        while c != NO {
            let ce = self.els[c as usize];
            if ce.anon {
                let t = self.bytes(ce.text);
                if let Some(at) = Self::line_text(t, collapse, &mut items) {
                    split = Some((c, at as u32));
                    break;
                }
                last = c;
                c = ce.next;
                continue;
            }
            let t = self.bytes(ce.tag);
            if t == b"br" {
                break;
            }
            let f = if replaced(t) || ce.pic != NO {
                Flow::Other
            } else {
                self.flow(c)
            };
            let bound =
                self.attr(c, b"data-text").is_some() || self.attr(c, b"data-field").is_some();
            match f {
                Flow::None => {}
                Flow::Inline | Flow::Contents if !bound => {
                    let edge = f == Flow::Inline;
                    if edge {
                        items.push(IT_EDGE);
                    }
                    if !self.line_inline(c, collapse, &mut items) {
                        return;
                    }
                    if edge {
                        items.push(IT_EDGE);
                    }
                }
                // A block child ends the line (the reference browser carries the first
                // line into none).
                Flow::Container | Flow::Other if !self.inline_box(c) => break,
                _ => {
                    self.error(
                        ce.pos,
                        msg!(b"`::first-line` here: an image, inline block, float, positioned box, bound text or conditional element on the first line is not laid out with it yet"),
                    );
                    return;
                }
            }
            last = c;
            c = ce.next;
        }
        if !items.started {
            return;
        }
        // Breaks between letters (`word-break: break-all`, `line-break:
        // anywhere`, `overflow-wrap`) wrap it anywhere.
        let lb = self.eff_lb(b);
        if ws & WS_NOWRAP == 0
            && (items.may_wrap() || lb & (LB_WRAP | LB_BREAK_ALL) != 0 || lb & LB_LINE == LB_LINE)
        {
            self.error(
                pos,
                msg!(b"`::first-line` where the first line may wrap: Prism admits it where that line cannot wrap (`nowrap`, `pre`, or no wrap opportunity before a forced break, a block or the end)"),
            );
            return;
        }
        let Some(tag) = self.pseudo_tag(b"::first-line") else {
            return;
        };
        let f = self.new_box(tag, b, b, pos);
        if f == NO {
            return;
        }
        self.els[f as usize].pseudo = PE_FIRST_LINE;
        // The part of the split run before its newline.
        let mut tail = NO;
        let mut after = if last == NO {
            self.els[b as usize].first
        } else {
            self.els[last as usize].next
        };
        if let Some((r, at)) = split {
            after = r;
            if at > 0 {
                let run = self.els[r as usize];
                let head = Span {
                    s: run.text.s,
                    n: at,
                };
                tail = self.new_run(f, run.dparent, head, run.pos);
                if tail == NO {
                    return;
                }
                self.els[r as usize].text = Span {
                    s: run.text.s + at,
                    n: run.text.n - at,
                };
            }
        }
        let first = self.els[b as usize].first;
        let mut moved = 0u16;
        let mut k = if last == NO { NO } else { first };
        while k != NO {
            let ke = &mut self.els[k as usize];
            ke.parent = f;
            ke.inh = f;
            moved += !ke.anon as u16;
            if k == last {
                break;
            }
            k = ke.next;
        }
        let fe = &mut self.els[f as usize];
        if last != NO {
            fe.first = first;
            fe.last = last;
        }
        fe.elems = moved;
        if last != NO {
            self.els[last as usize].next = NO;
        }
        if tail != NO {
            self.els[tail as usize].inh = f;
            let l = self.els[f as usize].last;
            self.link_after(f, l, tail);
        }
        let be = &mut self.els[b as usize];
        be.first = f;
        be.elems = be.elems - moved + 1;
        self.els[f as usize].next = after;
        if after == NO {
            self.els[b as usize].last = f;
        }
    }

    /// Whether child `c`, a box other than an inline one, sits on its
    /// parent's line (`inline-block`, `inline-flex`, ...) rather than
    /// being a block.
    fn inline_box(&mut self, c: u16) -> bool {
        let mut ms = [Match {
            spec: 0,
            order: 0,
            rule: 0,
            cond: Cond::True,
        }; MAX_MATCH];
        let (diag, errors) = (self.diag_len, self.errors);
        let n = self.matches(c, &mut ms);
        self.diag_len = diag;
        self.errors = errors;
        let mut inline = false;
        for m in fixed::at(&ms, ..n) {
            let rule = self.rules[m.rule as usize];
            for d in rule.decl..rule.decl + rule.ndecl {
                let decl = self.decls[d as usize];
                if self.bytes(decl.prop) == b"display" {
                    inline = self.bytes(decl.val).starts_with(b"inline");
                }
            }
        }
        inline
    }
}

/// Whether a grapheme cluster boundary lies before position `i` of the
/// first `n` code points of `cps` (`segment::grapheme_break`): one copy
/// of it for the compiler's every cluster.
pub(super) fn cluster_break(cps: &[u32], n: usize, i: usize) -> bool {
    segment::grapheme_break(n, |x| *fixed::at(cps, x), i)
}
