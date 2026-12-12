//! List markers (CSS Lists 3, CSS Pseudo-Elements 4 §3.5 `::marker`), as
//! The reference browser draws them, lowered by the compiler to an inline box first
//! in the item's first line (`PE_MARKER`, made as `::before` is), so the
//! session lays it out and paints it with no code of its own.
//!
//! - A box with `display: list-item` has a marker unless its `::marker`'s
//!   `content` is `none`, or `normal` under `list-style-type: none`. Its
//!   text is the `content` string, a `list-style-type` string, a bullet
//!   (disc U+2022, circle U+25E6, square U+25AA) and a space, or the
//!   item's `list-item` counter in a counter style and ". "
//!   (as the reference browser counts): `decimal`,
//!   `decimal-leading-zero`, `lower-`/`upper-alpha`/`latin`/`roman`,
//!   `lower-greek`, outside its range `decimal`.
//! - Counters (CSS Lists 3 §4, HTML's presentational hints): `ul` and `ol`
//!   reset `list-item` (`ol start`, `reversed`: from the items' count),
//!   each list item increments it (by -1 when reversed), `li value` sets
//!   it; an item with no counter in scope instantiates one, which its
//!   following siblings share. `type` on `ol`, `ul` and `li` is
//!   `list-style-type` below every author rule.
//! - A bullet is drawn from the reference browser's `-moz-bullet-font` (its html.css
//!   data: font), which the build gives as a user agent face
//!   (`ua_generic`): the marker's family unless its `::marker` rules set
//!   one, with no synthetic bold or italic (servo's
//!   `adjust_for_marker_pseudo`).
//! - `inside`: the box as it is. `outside` (the initial value;
//!   the reference browser's outside marker): its inline end at the item's
//!   border box start, on the first line's baseline and in its height
//!   (an empty item's line is the marker's): the box takes no room on the
//!   line, its start margin less its text's width, the item's start
//!   border and padding, its end margin those and its text's trailing
//!   spaces, left out of the text (no break after them). The width is
//!   measured as layout measures text (`inline.rs` `shape_block`).
//! - `::marker` takes what the reference browser applies to it (servo's
//!   `PropertyRestrictions::marker`); the rest is dropped from its rules
//!   (`pseudo_decls`). The user agent's `::marker` style is `white-space:
//!   pre`, `text-transform: none`, `unicode-bidi: isolate` and
//!   `font-variant-numeric: tabular-nums`, which changes nothing in a face
//!   with no `tnum` (refused in one that has it).
//!
//! Refused, located: other counter styles, `list-style-image`, a
//! `list-style` under a condition; a counted marker whose number a
//! condition, a template or a reversed list's later siblings change; an
//! item with `::first-letter` or `::first-line`, right to left, under a
//! text decoration, or a quirks-mode `li` outside a list; an outside
//! marker whose item's first line is in a child block, moved by
//! `text-align`, in a box sized to its content, or whose item's start
//! edges change under a condition; marker text with a tab or a newline.

use super::super::shape;
use super::supports::which;
use super::*;

/// What a generated marker box is (`El::pseudo`).
pub(super) const PE_MARKER: u8 = 6;
/// Most markers a document holds.
pub(super) const MAX_MARKERS: usize = 512;
/// The longest marker text.
const TEXT_MAX: usize = 64;

/// A marker box: its element, its item, whether it is outside and a
/// bullet, and its whole text (an outside marker's box holds it without
/// its trailing spaces).
#[derive(Clone, Copy, Default)]
pub(super) struct Mk {
    el: u16,
    item: u16,
    outside: bool,
    bullet: bool,
    full: Span,
}

// `list-style-type`.
const T_NONE: u8 = 0;
const T_DISC: u8 = 1;
const T_CIRCLE: u8 = 2;
const T_SQUARE: u8 = 3;
const T_DECIMAL: u8 = 4;
const T_LZ: u8 = 5;
const T_LALPHA: u8 = 6;
const T_UALPHA: u8 = 7;
const T_LROMAN: u8 = 8;
const T_UROMAN: u8 = 9;
const T_GREEK: u8 = 10;
const T_STRING: u8 = 11;

/// A list item's `list-style`: its type (and string), position and
/// whether it has an image.
#[derive(Clone, Copy)]
struct Ls {
    ty: u8,
    s: Span,
    outside: bool,
}

/// A list style type and its string (`T_STRING`).
type Ty = (u8, Span);

/// One element's own `list-style` parts: unset, inherited or a value.
#[derive(Clone, Copy, PartialEq)]
enum Part<T> {
    Unset,
    Inherit,
    Is(T),
}

/// A counter instance: its value, step and the parent of the element that
/// made it (its scope ends with that parent's subtree).
#[derive(Clone, Copy)]
struct Inst {
    val: i32,
    step: i32,
    scope: u16,
}

/// Most counter instances in scope at once.
const MAX_INST: usize = 32;

/// A `list-style-type` keyword or `type` attribute's type.
fn type_of(v: &[u8]) -> Option<u8> {
    // In `T_` order, then the aliases.
    match which(b"none disc circle square decimal decimal-leading-zero lower-alpha upper-alpha lower-roman upper-roman lower-greek lower-latin upper-latin", v) {
        0 => None,
        12 => Some(T_LALPHA),
        13 => Some(T_UALPHA),
        k => Some(k as u8 - 1),
    }
}

/// HTML's rules for parsing integers (§2.3.4.1): leading white space, a
/// sign, digits; what follows them ignored.
fn html_int(v: &[u8]) -> Option<i32> {
    let mut i = 0;
    while i < v.len() && is_space(v[i]) {
        i += 1;
    }
    let neg = matches!(v.get(i), Some(b'-'));
    if matches!(v.get(i), Some(b'-' | b'+')) {
        i += 1;
    }
    let s = i;
    let mut n = 0i64;
    while i < v.len() && v[i].is_ascii_digit() && n < 1 << 40 {
        n = n * 10 + (v[i] - b'0') as i64;
        i += 1;
    }
    if i == s {
        return None;
    }
    let n = if neg { -n } else { n };
    Some(n.clamp(i32::MIN as i64, i32::MAX as i64) as i32)
}

/// `n` in counter style `ty` into `out` (falling back to `decimal` out of
/// the style's range), then its suffix: the bytes written.
fn counter_text(ty: u8, n: i32, out: &mut [u8; TEXT_MAX]) -> usize {
    let mut k = 0;
    let mut push = |b: u8| {
        if let Some(x) = out.get_mut(k) {
            *x = b;
        }
        k += 1;
    };
    if matches!(ty, T_LROMAN | T_UROMAN) && (1..4000).contains(&n) {
        // Each decimal digit from its one, five and ten letters.
        let upper = if ty == T_UROMAN { 0x20 } else { 0 };
        let letters = b"ivxlcdm";
        let mut v = n as usize;
        for (place, p) in [(3, 1000), (2, 100), (1, 10), (0, 1)] {
            let d = v.checked_div(p).unwrap_or(0);
            v = v.checked_rem(p).unwrap_or(0);
            let at = |j: usize| letters.get(2 * place + j).copied().unwrap_or(b'm') - upper;
            let (one, five, ten) = (at(0), at(1), at(2));
            match d {
                9 => (push(one), push(ten)),
                4 => (push(one), push(five)),
                _ => {
                    if d >= 5 {
                        push(five);
                    }
                    for _ in 0..d % 5 {
                        push(one);
                    }
                    ((), ())
                }
            };
        }
    } else {
        // Decimal, or bijective base 26 (24 for Greek, no final sigma),
        // most significant first.
        let alpha = matches!(ty, T_LALPHA | T_UALPHA | T_GREEK) && n >= 1;
        let base = match ty {
            _ if !alpha => 10,
            T_GREEK => 24,
            _ => 26,
        };
        if n < 0 {
            push(b'-');
        }
        let mut digits = [0u8; 10];
        let (mut v, mut d) = (n.unsigned_abs(), 0);
        while (d == 0 && !alpha || v > 0) && d < 10 {
            v -= alpha as u32;
            digits[d] = v.checked_rem(base).unwrap_or(0) as u8;
            v = v.checked_div(base).unwrap_or(0);
            d += 1;
        }
        // `decimal-leading-zero` pads to two, its sign counted.
        if ty == T_LZ && d + ((n < 0) as usize) < 2 {
            push(b'0');
        }
        for &g in fixed::at(&digits, ..d).iter().rev() {
            if !alpha {
                push(b'0' + g);
            } else if ty == T_GREEK {
                // α (U+03B1) to ω, past ς (U+03C2).
                let cp = 0x3B1 + g as u32 + (g >= 17) as u32;
                push(0xCE | (cp >= 0x3C0) as u8);
                push(0x80 | (cp & 0x3F) as u8);
            } else {
                push(g + if ty == T_UALPHA { b'A' } else { b'a' });
            }
        }
    }
    push(b'.');
    push(b' ');
    k
}

impl C {
    /// Generate every list item's marker box (after `::before`, so it
    /// comes first; after templates are marked, its template its item's),
    /// counting `list-item` as it goes in document order.
    pub(super) fn list_markers(&mut self) {
        if self.body == NO {
            return;
        }
        let mut st = [Inst {
            val: 0,
            step: 1,
            scope: NO,
        }; MAX_INST];
        let mut ns = 0usize;
        // A counted item's number is not known when the document
        // compiles: where it was found.
        let mut moving: Option<u32> = None;
        let mut e = self.body;
        while e != NO {
            let el = self.els[e as usize];
            let shown = !el.anon && el.pseudo == PE_NONE && !self.boxless(e);
            if shown {
                if el.kind == K_EACH
                    || self.attr(e, b"data-show").is_some()
                    || self.attr(e, b"data-hide").is_some()
                    || self.sets(e, true, true, |p, _| p == b"display")
                {
                    moving = moving.or(Some(el.pos));
                }
                let t = self.bytes(el.tag);
                if words(b"ul ol", t) {
                    let ol = t == b"ol";
                    let rev = ol && self.attr(e, b"reversed").is_some();
                    let start = if ol {
                        self.attr(e, b"start")
                            .and_then(|a| html_int(self.bytes(a.val)))
                    } else {
                        None
                    };
                    let val = match (rev, start) {
                        (false, s) => s.unwrap_or(1).saturating_sub(1),
                        (true, Some(s)) => s.saturating_add(1),
                        (true, None) => match self.items_in(e) {
                            Some(n) => n + 1,
                            None => {
                                moving = moving.or(Some(el.pos));
                                1
                            }
                        },
                    };
                    let scope = el.dparent;
                    // A later sibling's reset ends an earlier one's scope.
                    if ns > 0 && fixed::at(&st[..], ns - 1).scope == scope {
                        ns -= 1;
                    }
                    if ns < MAX_INST {
                        st[ns] = Inst {
                            val,
                            step: if rev { -1 } else { 1 },
                            scope,
                        };
                        ns += 1;
                    }
                }
                if self.list_item(e) {
                    if ns == 0 {
                        st[0] = Inst {
                            val: 0,
                            step: 1,
                            scope: el.dparent,
                        };
                        ns = 1;
                    }
                    let top = fixed::at_mut(&mut st[..], ns - 1);
                    top.val = top.val.saturating_add(top.step);
                    if self.tag_is(e, b"li") {
                        if let Some(v) = self
                            .attr(e, b"value")
                            .and_then(|a| html_int(self.bytes(a.val)))
                        {
                            top.val = v;
                        }
                    }
                    let n = top.val;
                    self.marker_for(e, n, moving);
                }
            }
            // The next element of the document tree, leaving the subtrees
            // it is done with (and the scopes they end).
            let first = self.els[e as usize].dfirst;
            if shown && first != NO {
                e = first;
                continue;
            }
            let mut x = e;
            loop {
                while ns > 0 && fixed::at(&st[..], ns - 1).scope == x {
                    ns -= 1;
                }
                if x == self.body {
                    e = NO;
                    break;
                }
                let n = self.els[x as usize].dnext;
                if n != NO {
                    e = n;
                    break;
                }
                x = self.els[x as usize].dparent;
                if x == NO {
                    e = NO;
                    break;
                }
            }
        }
    }

    /// Whether `e` is a list item: `display: list-item` (an element whose
    /// box is generated, that is not replaced).
    fn list_item(&mut self, e: u16) -> bool {
        let el = self.els[e as usize];
        if el.pic != NO
            || words(
                b"img svg video audio input br textarea select",
                self.bytes(el.tag),
            )
        {
            return false;
        }
        self.own_value(e, b"display")
            .is_some_and(|v| v == b"list-item")
    }

    /// How many list items increment the counter `ol` `e` resets: its own
    /// descendants' outside nested lists; `None` where a later sibling (in
    /// that counter's scope) is one, or one sets its number (`value`).
    fn items_in(&mut self, e: u16) -> Option<i32> {
        let mut n = 0;
        let mut c = self.els[e as usize].dfirst;
        while c != NO && c != e {
            let ce = self.els[c as usize];
            let mut down = !ce.anon && ce.pseudo == PE_NONE && !self.boxless(c);
            if down {
                if self.list_item(c) {
                    if self.attr(c, b"value").is_some() {
                        return None;
                    }
                    n += 1;
                }
                down = !words(b"ul ol", self.bytes(ce.tag));
            }
            c = if down && ce.dfirst != NO {
                ce.dfirst
            } else {
                let mut x = c;
                loop {
                    if x == e {
                        break NO;
                    }
                    let nx = self.els[x as usize].dnext;
                    if nx != NO {
                        break nx;
                    }
                    x = self.els[x as usize].dparent;
                }
            };
        }
        // Its later siblings are in its counter's scope, up to the next
        // list's.
        let mut s = self.els[e as usize].dnext;
        while s != NO {
            let se = self.els[s as usize];
            if !se.anon && words(b"ul ol", self.bytes(se.tag)) && !self.boxless(s) {
                break;
            }
            if !se.anon && self.within_items(s) {
                return None;
            }
            s = se.dnext;
        }
        Some(n)
    }

    /// Whether `e` or anything in it is a list item outside a list.
    fn within_items(&mut self, e: u16) -> bool {
        let mut c = e;
        while c != NO && (c == e || self.within(c, e)) {
            let ce = self.els[c as usize];
            if !ce.anon && words(b"ul ol", self.bytes(ce.tag)) {
                c = self.past(c);
                continue;
            }
            if !ce.anon && self.list_item(c) {
                return true;
            }
            c = self.pre_next(c);
        }
        false
    }

    /// Make list item `e`'s marker, its counter at `n`; `moving` where a
    /// counted marker's number is not known when the document compiles.
    fn marker_for(&mut self, e: u16, n: i32, moving: Option<u32>) {
        let pos = self.els[e as usize].pos;
        // `::marker`'s `content` first.
        let content = self.content_decl(e, PE_MARKER);
        let mut text: Option<Span> = None;
        if let Some(d) = content {
            match which(
                b"none normal initial unset",
                self.bytes(trim_span(&self.mem, d.val)),
            ) {
                1 => return,
                0 => match self.content_text(d) {
                    Some((s, _)) => text = Some(s),
                    None => return,
                },
                _ => {}
            }
        }
        let ls = match self.list_style(e) {
            Ok(ls) => ls,
            Err(at) => {
                self.error(at, STYLE);
                return;
            }
        };
        let mut bullet = false;
        let text = match text {
            Some(s) => s,
            None => match ls.ty {
                T_NONE => return,
                T_STRING => ls.s,
                T_DISC | T_CIRCLE | T_SQUARE => {
                    bullet = true;
                    // U+2022, U+25E6, U+25AA in UTF-8, then a space.
                    let b = if ls.ty == T_DISC {
                        [0xE2, 0x80, 0xA2, b' ']
                    } else if ls.ty == T_CIRCLE {
                        [0xE2, 0x97, 0xA6, b' ']
                    } else {
                        [0xE2, 0x96, 0xAA, b' ']
                    };
                    let s = self.ml as u32;
                    if !self.push_mem(&b) {
                        return;
                    }
                    Span { s, n: 4 }
                }
                ty => {
                    if let Some(at) = moving {
                        self.error(at, MARKER);
                        return;
                    }
                    let mut b = [0u8; TEXT_MAX];
                    let k = counter_text(ty, n, &mut b);
                    let s = self.ml as u32;
                    if !self.push_mem(fixed::at(&b, ..k)) {
                        return;
                    }
                    Span { s, n: k as u32 }
                }
            },
        };
        let t = self.bytes(text);
        #[allow(
            clippy::manual_contains,
            reason = "slice::contains links memchr, which a module cannot: a marker's tab or newline"
        )]
        let ctl = t.iter().any(|&c| c == b'\t' || c == b'\n');
        let quirk = self.quirks
            && !words(
                b"ul ol",
                self.bytes(self.els[self.els[e as usize].dparent as usize].tag),
            );
        if ctl
            || quirk
            || text.n as usize > TEXT_MAX
            || self.has_pseudo(e, PE_FIRST_LETTER)
            || self.has_pseudo(e, PE_FIRST_LINE)
            || self.nmk >= MAX_MARKERS
        {
            self.error(pos, MARKER);
            return;
        }
        // Its box holds its text but trailing spaces (a margin).
        let mut shown = text;
        while shown.n > 0 && self.mem[(shown.s + shown.n - 1) as usize] == b' ' {
            shown.n -= 1;
        }
        let before = self.nel;
        self.pseudo_box(e, PE_MARKER, shown, pos);
        if self.nel == before {
            return;
        }
        let tmpl = self.els[e as usize].tmpl;
        for k in before..self.nel {
            self.els[k].tmpl = tmpl;
        }
        self.mks[self.nmk] = Mk {
            el: before as u16,
            item: e,
            outside: ls.outside,
            bullet,
            full: text,
        };
        self.nmk += 1;
    }

    /// Element `e`'s `list-style`, inherited: `Err` with where a part is
    /// refused (an image, a counter style Prism does not draw, under a
    /// condition).
    fn list_style(&mut self, e: u16) -> Result<Ls, u32> {
        let mut ty: Option<(u8, Span)> = None;
        let mut outside: Option<bool> = None;
        let mut a = e;
        while a != NO && (ty.is_none() || outside.is_none()) {
            let (t, o) = self.own_list_style(a)?;
            if ty.is_none() {
                match t {
                    Part::Is(v) => ty = Some(v),
                    Part::Unset | Part::Inherit => {}
                }
            }
            if outside.is_none() {
                if let Part::Is(v) = o {
                    outside = Some(v);
                }
            }
            a = self.els[a as usize].dparent;
        }
        let (ty, s) = ty.unwrap_or((T_DISC, Span::default()));
        Ok(Ls {
            ty,
            s,
            outside: outside.unwrap_or(true),
        })
    }

    /// The `list-style-type` and `list-style-position` element `e`'s own
    /// rules give it (an `ol`, `ul` or `li` `type` attribute between the
    /// user agent's rules and the author's).
    fn own_list_style(&mut self, e: u16) -> Result<(Part<Ty>, Part<bool>), u32> {
        let mut ty = Part::Unset;
        let mut pos = Part::Unset;
        if self.els[e as usize].anon || self.els[e as usize].pseudo != PE_NONE {
            return Ok((ty, pos));
        }
        let mut ms = [Match {
            spec: 0,
            order: 0,
            rule: 0,
            cond: Cond::True,
        }; MAX_MATCH];
        let n = self.matches(e, &mut ms);
        let mut hint = words(b"ol ul li", self.bytes(self.els[e as usize].tag));
        for m in fixed::at(&ms, ..n) {
            let rule = self.rules[m.rule as usize];
            if hint && !rule.ua {
                hint = false;
                if let Some(t) = self.type_attr(e) {
                    ty = Part::Is((t, Span::default()));
                }
            }
            for d in rule.decl..rule.decl + rule.ndecl {
                let decl = self.decls[d as usize];
                let p = self.bytes(decl.prop);
                if !p.starts_with(b"list-style") {
                    continue;
                }
                if m.cond != Cond::True {
                    return Err(decl.pos);
                }
                self.list_style_decl(decl, &mut ty, &mut pos)?;
            }
        }
        if hint {
            if let Some(t) = self.type_attr(e) {
                ty = Part::Is((t, Span::default()));
            }
        }
        Ok((ty, pos))
    }

    /// The type an `ol`, `ul` or `li` element's `type` attribute gives
    /// (HTML §15.3.8: `1`, `a`, `A`, `i`, `I`, and `ul`'s or `li`'s
    /// bullets any case).
    fn type_attr(&self, e: u16) -> Option<u8> {
        let v = self.bytes(self.attr(e, b"type")?.val);
        // `1`, `a`, `A`, `i`, `I` in `T_` order (the second `1` a gap).
        let k = which(b"1 1 a A i I", v);
        if k > 0 && !self.tag_is(e, b"ul") {
            return Some(k as u8 + T_DECIMAL - 1);
        }
        let k = which(b"none disc circle square", supports::low(v, &mut [0; 40]));
        (k > 0 && !self.tag_is(e, b"ol")).then(|| k as u8 - 1)
    }

    /// One `list-style` declaration onto the parts.
    fn list_style_decl(
        &mut self,
        d: Decl,
        ty: &mut Part<Ty>,
        pos: &mut Part<bool>,
    ) -> Result<(), u32> {
        let k = which(
            b"list-style list-style-type list-style-position",
            self.bytes(d.prop),
        );
        let (is_ty, is_pos) = (k == 1 || k == 2, k == 1 || k == 3);
        let v = trim_span(&self.mem, d.val);
        let (mut t, mut o, mut none) = (None, None, false);
        match which(b"inherit unset initial none", self.bytes(v)) {
            1 | 2 => {
                if is_ty {
                    *ty = Part::Inherit;
                }
                if is_pos {
                    *pos = Part::Inherit;
                }
                return Ok(());
            }
            3 => (t, o) = (Some((T_DISC, Span::default())), Some(true)),
            // `list-style-image`: none or refused.
            4 if k == 0 => return Ok(()),
            _ if k == 0 => return Err(d.pos),
            _ => {
                let mut i = 0;
                loop {
                    let b = self.bytes(v);
                    while b.get(i).is_some_and(|&c| is_space(c)) {
                        i += 1;
                    }
                    let Some(&q) = b.get(i) else { break };
                    let s = i;
                    let quoted = q == b'"' || q == b'\'';
                    if quoted {
                        i += 1;
                        while let Some(&c) = b.get(i) {
                            i += 1 + (c == b'\\') as usize;
                            if c == q {
                                break;
                            }
                        }
                    } else {
                        while b.get(i).is_some_and(|&c| !is_space(c)) {
                            i += 1;
                        }
                    }
                    let tok = Span {
                        s: v.s + s as u32,
                        n: (i.min(b.len()) - s) as u32,
                    };
                    let w = self.bytes(tok);
                    let kw = which(b"inside outside none", w);
                    if quoted && is_ty && t.is_none() {
                        let (sp, _) = self.content_text(Decl { val: tok, ..d }).ok_or(d.pos)?;
                        t = Some((T_STRING, sp));
                    } else if (kw == 1 || kw == 2) && is_pos && o.is_none() {
                        o = Some(kw == 2);
                    } else if kw == 3 && is_ty {
                        none = true;
                    } else {
                        match type_of(w) {
                            Some(x) if is_ty && t.is_none() && !quoted => {
                                t = Some((x, Span::default()))
                            }
                            _ => return Err(d.pos),
                        }
                    }
                }
                // `none` is the type where nothing else is (the image's
                // otherwise).
                if none && t.is_none() {
                    t = Some((T_NONE, Span::default()));
                }
                if k == 1 {
                    t = t.or(Some((T_DISC, Span::default())));
                    o = o.or(Some(true));
                }
            }
        }
        if is_ty {
            *ty = Part::Is(t.ok_or(d.pos)?);
        }
        if is_pos {
            *pos = Part::Is(o.ok_or(d.pos)?);
        }
        Ok(())
    }

    /// Whether `e` is an outside marker's box.
    pub(super) fn outside_marker(&self, e: u16) -> bool {
        e != NO && self.mk_of(e).is_some_and(|m| m.outside)
    }

    /// The marker this element is, if it is one.
    fn mk_of(&self, e: u16) -> Option<Mk> {
        fixed::at(&self.mks, ..self.nmk)
            .iter()
            .find(|m| m.el == e)
            .copied()
    }

    /// A bullet marker's font: `-moz-bullet-font`, with no synthetic bold
    /// or italic, unless its `::marker` rules name a family.
    pub(super) fn marker_font(&mut self, e: u16, f: &mut fonts::Computed) {
        if self.els[e as usize].pseudo != PE_MARKER || !self.mk_of(e).is_some_and(|m| m.bullet) {
            return;
        }
        if self.sets(e, false, false, |p, _| p == b"font-family" || p == b"font") {
            return;
        }
        if self.bullet_family.n == 0 {
            let s = self.ml as u32;
            if !self.push_mem(b"-moz-bullet-font") {
                return;
            }
            self.bullet_family = Span { s, n: 16 };
        }
        f.family = self.bullet_family;
        f.family_initial = false;
        f.synth_weight = false;
        f.synth_style = false;
    }

    /// Where it is a marker, its rows: an outside marker's margins, after
    /// the checks above (`styles`).
    pub(super) fn marker_row(&mut self, e: u16) {
        let Some(mk) = self.mk_of(e) else { return };
        let item = mk.item;
        let pos = self.els[item as usize].pos;
        // Spaces but one at its end are kept as `white-space: pre` keeps
        // them (the user agent's, which Prism's inline boxes do not take).
        let t = self.bytes(mk.full);
        #[allow(
            clippy::manual_contains,
            reason = "slice::contains links memchr, which a module cannot: a marker's inner space"
        )]
        let inner = fixed::at(t, ..t.len().saturating_sub(1))
            .iter()
            .any(|&c| c == b' ');
        let kept = matches!(
            self.eff_ws(e) & WS_COLLAPSE,
            WS_PRE_WRAP | WS_PRESERVE_SPACES | WS_BREAK_SPACES
        );
        // Its text in its font (refused in a face with `tnum`, which the
        // user agent's `tabular-nums` would turn on), and without its
        // trailing spaces (a margin: `white-space: pre` does not wrap).
        let ix = self.els[e as usize].font_ix;
        let shown = Span {
            s: mk.full.s,
            n: self.trimmed_len(mk.full),
        };
        let widths = self.text_width(ix, mk.full).zip(self.text_width(ix, shown));
        // The item's leading collapsible spaces: the reference browser removes them
        // after an outside marker (they start the line) and keeps them
        // after an inside one (its spaces are `white-space: pre`, not
        // collapsed into).
        let lead = self.lead(e, item);
        // No break after it: before a letter or digit, after a bullet or
        // an ASCII letter, digit or symbol UAX 14 joins to one (LB 14, 19,
        // 23, 24, 28 to 30); or nothing, or a space the item's own, after
        // it on the line.
        let last = *self.bytes(shown).last().unwrap_or(&b' ');
        let joins = mk.bullet
            || last.is_ascii_alphanumeric()
            || words(
                b". : , ; ) ] ( [ { * # & < = > @ ^ _ ~ ` \" ' % $ +",
                &[last],
            );
        let edges = |p: &[u8], _: &[u8]| {
            words(b"padding padding-left padding-inline-start border border-left border-inline-start border-width border-left-width border-inline-start-width border-style border-left-style border-inline-start-style", p)
        };
        let t = self.layout_parent(e);
        let (Some((full, w)), Some((run, first)), false) = (
            widths,
            lead,
            self.els[item as usize].st_rtl || inner && !kept || self.decorated(item),
        ) else {
            self.error(pos, MARKER);
            return;
        };
        let spaced = !mk.outside && run != NO;
        if !(spaced || first == b'\n' || first.is_ascii_alphanumeric() && joins)
            || mk.outside
                && (t == NO
                    || self.marker_alone(e, t, item)
                    || !self.start_aligned(t)
                    || self.sets(item, false, true, edges))
        {
            self.error(pos, MARKER);
            return;
        }
        let ie = self.els[item as usize];
        if ie.st_vp & 8 != 0 && mk.outside {
            self.error(pos, VP_STATIC);
            return;
        }
        let bp = (ie.st_border[3] + ie.st_pad[3]) * mk.outside as i32;
        let (start, end) = if mk.outside {
            (-(full + bp), full + bp - w)
        } else {
            (0, full - w)
        };
        self.els[e as usize].st_margin = [0, end, 0, start];
        let mut r = ROW0;
        r.mask = M_MARGIN;
        r.margin.set = (mk.outside as u8) << 3 | 1 << 1;
        r.margin.v[3] = start;
        r.margin.v[1] = end;
        self.push_row(r, pos);
        if mk.outside && run != NO {
            self.strip_lead(run);
        }
    }

    /// The content after marker `m` in item `item` up to its first
    /// character: the text holding the white space before it (`NO` for
    /// none), and that character (a newline for none or a `br`, 0 for an
    /// atomic inline); `None` where it is not known when the document
    /// compiles or its white space is not collapsed as the item's.
    fn lead(&mut self, m: u16, item: u16) -> Option<(u16, u8)> {
        let ws = |p: &[u8], _: &[u8]| words(b"white-space white-space-collapse", p);
        let collapses = self.eff_ws(item) & WS_COLLAPSE == WS_NORMAL;
        let mut run = NO;
        let mut c = self.past(m);
        while c != NO && self.within(c, item) {
            let ce = self.els[c as usize];
            if ce.skip || self.out_of_line(c) || self.boxless(c) || self.floated(c) {
                c = self.past(c);
                continue;
            }
            if self.attr(c, b"data-text").is_some()
                || self.attr(c, b"data-field").is_some()
                || ce.kind == K_EACH
            {
                return None;
            }
            if !ce.anon
                && (self.sets(c, true, false, ws) || self.sets(c, true, true, indent::display_prop))
            {
                return None;
            }
            if ce.has_text {
                let t = self.bytes(ce.text);
                let k = t.iter().take_while(|&&b| is_space(b)).count();
                if k > 0 {
                    if !collapses {
                        return None;
                    }
                    run = c;
                }
                if let Some(&b) = t.get(k) {
                    return Some((run, b));
                }
            }
            if ce.is_br {
                return Some((run, b'\n'));
            }
            if !ce.anon && ce.kind != K_RUN {
                return Some((run, 0));
            }
            c = self.pre_next(c);
        }
        Some((run, b'\n'))
    }

    /// Text `run` less its leading white space (the item's first, `lead`).
    fn strip_lead(&mut self, run: u16) {
        let t = self.els[run as usize].text;
        let k = self.bytes(t).iter().take_while(|&&b| is_space(b)).count() as u32;
        self.els[run as usize].text = Span {
            s: t.s + k,
            n: t.n - k,
        };
    }

    /// `text` less its trailing spaces: its length.
    fn trimmed_len(&self, text: Span) -> u32 {
        let mut n = text.n;
        while n > 0 && self.mem[(text.s + n - 1) as usize] == b' ' {
            n -= 1;
        }
        n
    }

    /// Whether marker `m` is alone in its block of text `t`, which is not
    /// item `item` itself, with blocks after it: the item's first line is
    /// in a child block (the reference browser puts the marker on that line).
    fn marker_alone(&mut self, m: u16, t: u16, item: u16) -> bool {
        if t == item {
            return false;
        }
        let mut c = self.els[m as usize].next;
        while c != NO {
            let ce = self.els[c as usize];
            if !(ce.skip || ce.anon && self.blank(ce.text)) {
                return false;
            }
            c = ce.next;
        }
        self.els[t as usize].next != NO || t != self.els[item as usize].first
    }

    /// Whether block of text `t`'s first line starts where its content
    /// does: `text-align` start, left or justify (its last line start),
    /// under no condition.
    fn start_aligned(&mut self, t: u16) -> bool {
        t != NO
            && (0..2).all(|k| {
                let (p, ok): (&[u8], &[u8]) = if k == 0 {
                    (
                        b"text-align",
                        b"start left justify initial match-parent -moz-left",
                    )
                } else {
                    (b"text-align-last", b"auto start left initial")
                };
                match self.inh_decl(t, p, true) {
                    Ok(Some((d, _))) => words(ok, self.bytes(d.val)),
                    Ok(d) => d.is_none(),
                    Err(_) => false,
                }
            })
    }

    /// Whether a text decoration reaches item `e`'s marker: one on it or
    /// on a box it is in (the reference browser draws none on a marker).
    fn decorated(&mut self, e: u16) -> bool {
        let mut a = e;
        while a != NO {
            let line = |p: &[u8], v: &[u8]| {
                words(b"text-decoration text-decoration-line", p)
                    && !words(b"none initial unset inherit", v)
            };
            if !self.els[a as usize].anon && self.sets(a, true, false, line) {
                return true;
            }
            a = self.els[a as usize].dparent;
        }
        false
    }

    /// Text `text`'s width in font `ix`, in fx, as layout measures it
    /// (`inline.rs` `shape_block`): shaped whole in the face of its first
    /// character, which must draw it all; `None` where it is not one
    /// stretch layout would shape so.
    #[inline(never)]
    fn text_width(&self, ix: u8, text: Span) -> Option<i32> {
        let font = *self.f.table.get(ix as usize)?;
        let b = self.bytes(text);
        let mut cps = [0u32; TEXT_MAX];
        let (mut n, mut i) = (0, 0);
        while i < b.len() && n < TEXT_MAX {
            let (cp, k) = shape::utf8(fixed::at(b, i..));
            cps[n] = cp;
            n += 1;
            i += k.max(1);
        }
        if n == 0 {
            return Some(0);
        }
        let cps = fixed::at(&cps, ..n);
        let (k, pack) = font.faces.iter().enumerate().find_map(|(k, &x)| {
            let p = (x != NO_FACE).then(|| self.f.pack(x as usize)).flatten()?;
            (p.glyph(cps[0]) != 0).then_some((k, p))
        })?;
        if cps
            .iter()
            .any(|&c| pack.glyph(c) == 0 || shape::separates_words(c))
        {
            return None;
        }
        let face = shape::Face::new(pack);
        if shape::has_feature(
            &face,
            shape::script_of(cps[0]),
            &font.lang,
            shape::tag(b"tnum"),
        ) {
            return None;
        }
        let mut script = shape::script_of(cps[0]);
        for &c in cps {
            let s = shape::script_of(c);
            if script == shape::Script::Common {
                script = s;
            } else if s != shape::Script::Common && s != script {
                return None;
            }
        }
        // Features as `inline.rs` sets them where none is set.
        let set = FF_NO_KERNING
            | FF_NO_COMMON_LIGATURES
            | FF_NO_CONTEXTUAL
            | FF_DISCRETIONARY
            | FF_HISTORICAL;
        if font.flags & set != 0 || font.nsettings != 0 {
            return None;
        }
        let mut feats = shape::Features::defaults();
        feats.lang = font.lang;
        let mut buf = shape::Buffer::<32>::new();
        shape::shape_run(&face, cps, script, &feats, &mut buf);
        if buf.overflowed {
            return None;
        }
        let pen: i32 = buf.as_slice().iter().map(|g| g.x_advance).sum();
        let upem = pack.units_per_em.max(1) as i64;
        let v = pen as i64 * font.size as i64;
        let w = if v >= 0 {
            (2 * v + upem) / (2 * upem)
        } else {
            -((-2 * v + upem) / (2 * upem))
        };
        let bold = if (font.bold >> k) & 1 != 0 {
            (font.size as u32 / 48) as i32
        } else {
            0
        };
        Some(w as i32 + bold * buf.len as i32)
    }
}

/// Why a list marker's style is refused.
const STYLE: &[u8] = msg!(
    b"a list marker style Prism does not draw yet (an image, a condition, another counter style)"
);
/// Why a list marker is refused where it is placed.
const MARKER: &[u8] = msg!(b"a list marker Prism does not place as the browser does (decoration, `rtl`, a condition or template, a break after it, a face it cannot measure in; outside: a first line in a child block, `text-align`)");
