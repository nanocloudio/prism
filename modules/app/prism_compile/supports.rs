//! `@supports` (CSS Conditional 3 §6, 4 §2, 5 §3), answered when the
//! sheet compiles as the reference browser answers it (`CSS.supports`): `not`,
//! `and`, `or` (one of them in a run, as the reference browser parses them); a
//! declaration, true where the reference browser parses its property and value;
//! `selector()`, `font-format()` and `font-tech()`; anything else in
//! parentheses or a function is false (`<general-enclosed>`); a condition
//! The reference browser does not parse drops the rule. A true condition's rules are
//! the sheet's, as if written without it.
//!
//! The reference browser's answer for a declaration is known (`decl`): false for what
//! is dropped at parse (`unparsed`, `negative_invalid`); a CSS-wide keyword
//! or a value with `var(--…)` of a property known here; a colour property
//! (`colour.rs`, which parses colours as the reference browser does, and the reference browser's system
//! colours); a property in `KEYWORDS`, whose value the reference browser parses from
//! those keywords alone (every keyword it takes, found by asking it of each
//! identifier in WPT's sources and its own binary); a property of
//! `LENGTHS`, one to four lengths, percentages or its keywords as it takes
//! them, unitless numbers in quirks mode where the reference browser allows them; a
//! hashless colour in quirks mode (`hashless`); a custom property. A
//! `selector()` of types, classes, ids and common pseudo-classes and
//! -elements is true (`sel_known`). Any other declaration, a value with a
//! function Prism does not resolve, a string or an escape in the
//! condition, and a declaration in a quirks-mode document that would be
//! false, of another property whose parsing quirks mode changes, leave
//! The reference browser's answer unknown, and the rule is refused, located.
//! What a true condition's rules use is admitted or refused as anywhere.

use super::*;

/// An answer: false, true, or one Prism does not know.
const NO_: u8 = 0;
const YES: u8 = 1;
const UNKNOWN: u8 = 2;

/// Properties whose value the reference browser parses from these keywords alone:
/// `name,name:keyword keyword;` (one string, not a table of them: a module
/// holds no pointers). `font-synthesis` and `overflow` take several
/// (`decl`); `display` the common ones of its keywords, its others and
/// its two-value syntax not answered.
const KEYWORDS: &[u8] = b"font-kerning:auto none normal;\
font-synthesis-weight,font-synthesis-small-caps,font-synthesis-position,font-optical-sizing:auto none;\
font-synthesis-style:auto none oblique-only;\
font-synthesis:none weight style oblique-only small-caps position;\
box-sizing:border-box content-box;visibility:collapse hidden visible;\
position:absolute fixed relative static sticky;\
float:inline-end inline-start left none right;\
overflow,overflow-x,overflow-y,overflow-block,overflow-inline:auto clip hidden overlay scroll visible;\
writing-mode:horizontal-tb vertical-rl vertical-lr sideways-rl sideways-lr lr lr-tb rl rl-tb tb tb-rl;\
text-orientation:mixed upright sideways sideways-right;text-combine-upright:none all;\
display:block contents flex flow flow-root grid inline inline-block inline-flex inline-grid inline-table \
list-item none ruby ruby-base ruby-base-container ruby-text ruby-text-container table table-caption \
table-cell table-column table-column-group table-footer-group table-header-group table-row \
table-row-group -webkit-box -webkit-flex -webkit-inline-box -webkit-inline-flex";

/// Properties of lengths, as `KEYWORDS` (`name,name:flags keyword...;`):
/// flags `%` a percentage, `-` negative, `Q` a number without a unit in
/// quirks mode, `N` a number, `2`/`4` that many
/// values at most (else one); `.` none. Measured in the reference browser with
/// every identifier of its binary and WPT's sources.
const LENGTHS: &[u8] = b"width,height:%Q auto fit-content max-content min-content -moz-available -webkit-fill-available;\
inline-size,block-size:% auto fit-content max-content min-content -moz-available -webkit-fill-available;\
min-width,min-height:%Q auto fit-content max-content min-content -moz-available;\
min-inline-size,min-block-size:% auto fit-content max-content min-content -moz-available;\
max-width,max-height:%Q none fit-content max-content min-content -moz-available;\
max-inline-size,max-block-size:% none fit-content max-content min-content -moz-available;\
margin-top,margin-right,margin-bottom,margin-left,top,right,bottom,left:%-Q auto;margin:%-Q4 auto;\
margin-block-start,margin-block-end,margin-inline-start,margin-inline-end,inset-block-start,\
inset-block-end,inset-inline-start,inset-inline-end:%- auto;\
margin-block,margin-inline,inset-block,inset-inline:%-2 auto;inset:%-4 auto;\
padding-top,padding-right,padding-bottom,padding-left:%Q;padding:%Q4;\
padding-block-start,padding-block-end,padding-inline-start,padding-inline-end:%;\
padding-block,padding-inline:%2;text-indent:%-Q;letter-spacing,word-spacing:%-Q normal;\
font-size:%Q xx-small x-small small medium large x-large xx-large xxx-large larger smaller math;\
border-top-width,border-right-width,border-bottom-width,border-left-width:Q thin medium thick;\
border-width:Q4 thin medium thick;border-block-start-width,border-block-end-width,\
border-inline-start-width,border-inline-end-width,outline-width,column-rule-width:. thin medium thick;\
line-height:%N normal;column-gap,row-gap:% normal;gap:%2 normal;outline-offset:-;border-spacing:Q2";

/// Length units the reference browser parses.
const UNITS: &[u8] =
    b"px in cm mm q pt pc em ex rex ch rch cap rcap ic ric rem lh rlh vw svw lvw dvw \
vh svh lvh dvh vmin svmin lvmin dvmin vmax svmax lvmax dvmax vb svb lvb dvb vi svi lvi dvi cqw cqh \
cqi cqb cqmin cqmax";

/// The properties of one colour, but `color`: each name then `-color`
/// (`caret-color` and `accent-color` take `auto` too).
const COLOUR_PROPS: &[u8] =
    b"background outline text-decoration text-emphasis column-rule caret accent \
flood lighting stop border-top border-right border-bottom border-left border-block-start \
border-block-end border-inline-start border-inline-end -webkit-text-fill -webkit-text-stroke";

/// The part of `s` from `*i` to `sep` or its end, `*i` then past `sep`.
#[inline(never)]
pub(super) fn part<'a>(s: &'a [u8], i: &mut usize, sep: u8) -> &'a [u8] {
    let a = (*i).min(s.len());
    let e = (*fixed::at(s, a..))
        .iter()
        .position(|&c| c == sep)
        .map_or(s.len(), |k| a + k);
    *i = e + 1;
    fixed::at(s, a..e)
}

/// `trim`, as `langdir.rs` calls it.
pub(super) fn tr(b: &[u8]) -> &[u8] {
    trim(b)
}

fn has(h: &[u8], n: &[u8]) -> bool {
    find(h, n).is_some()
}

/// Which of `list`'s parts (`sep` between them) `w` is, from 1; 0 none.
#[inline(never)]
pub(super) fn which_by(list: &[u8], sep: u8, w: &[u8]) -> usize {
    let (mut i, mut k) = (0, 0);
    while i <= list.len() {
        k += 1;
        if part(list, &mut i, sep) == w {
            return k;
        }
    }
    0
}

/// Which of `list`'s words (space between them) `w` is, from 1; 0 none.
pub(super) fn which(list: &[u8], w: &[u8]) -> usize {
    which_by(list, b' ', w)
}

pub(super) fn words(list: &[u8], w: &[u8]) -> bool {
    which(list, w) != 0
}

/// `t` lowered into `out` (its first 40 bytes).
pub(super) fn low<'a>(t: &[u8], out: &'a mut [u8; 40]) -> &'a [u8] {
    let n = t.len().min(40);
    for (d, &c) in out.iter_mut().zip(t) {
        *d = lower(c);
    }
    fixed::at(&out[..], ..n)
}

/// What follows `p`'s `:` in `table` (`KEYWORDS`, `LENGTHS`); empty for
/// none.
fn entry<'a>(table: &'a [u8], p: &[u8]) -> &'a [u8] {
    let mut i = 0;
    while i <= table.len() {
        let e = part(table, &mut i, b';');
        let mut k = 0;
        if which_by(part(e, &mut k, b':'), b',', p) != 0 {
            return fixed::at(e, k..);
        }
    }
    b""
}

/// Token `t` as a CSS number: whether it is zero, whether negative (and
/// not zero), and its unit (a name, `%` or empty); `None` for no number.
fn number(t: &[u8]) -> Option<(bool, bool, &[u8])> {
    let sign = matches!(t.first(), Some(b'+' | b'-')) as usize;
    let (mut i, mut digits, mut zero, mut dot) = (sign, 0, true, false);
    while let Some(&c) = t.get(i) {
        if c.is_ascii_digit() {
            digits += 1;
            zero &= c == b'0';
        } else if c == b'.' && !dot && t.get(i + 1).is_some_and(u8::is_ascii_digit) {
            dot = true;
        } else {
            break;
        }
        i += 1;
    }
    if digits == 0 {
        return None;
    }
    if matches!(t.get(i), Some(b'e' | b'E')) {
        let j = i + 1 + matches!(t.get(i + 1), Some(b'+' | b'-')) as usize;
        if t.get(j).is_some_and(u8::is_ascii_digit) {
            i = j;
            while t.get(i).is_some_and(u8::is_ascii_digit) {
                i += 1;
            }
        }
    }
    Some((
        zero,
        sign == 1 && (*fixed::at(t, 0)) == b'-' && !zero,
        fixed::at(t, i..),
    ))
}

/// Whether `v`, from a `calc()`, `min()`, `max()` or `clamp()` to its
/// last `)`, holds only numbers, lengths or percentages, `+` and `-`, both
/// numbers and the others (`min(0, 100%)`, `calc(0 + 5px)`): a sum
/// The reference browser does not parse, the declaration dropped.
pub(super) fn mixed_math(v: &[u8]) -> bool {
    let Some(a) = find(v, b"(") else {
        return false;
    };
    let Some(b) = v.iter().rposition(|&c| c == b')').filter(|&b| b > a) else {
        return false;
    };
    let f = fixed::at(v, ..a);
    let mut kinds = 0;
    for t in fixed::at(v, a + 1..b).split(|&c| is_space(c) || matches!(c, b',' | b'(' | b')')) {
        kinds |= match number(t) {
            Some((_, _, u)) => 1 << !u.is_empty() as u8,
            None if matches!(t, b"" | b"+" | b"-") => 0,
            None => 4,
        };
    }
    kinds == 3
        && [&b"calc"[..], b"min", b"max", b"clamp"]
            .iter()
            .any(|n| f.ends_with(n))
}

/// The reference browser's answer for `p: v`, `p` a property of `LENGTHS` (`spec` its
/// entry); unknown for a function.
fn length(spec: &[u8], v: &[u8], quirks: bool) -> u8 {
    let mut k = 0;
    let flags = part(spec, &mut k, b' ');
    let keys = fixed::at(spec, k.min(spec.len())..);
    #[allow(
        clippy::manual_contains,
        reason = "a length's flags: contains would link memchr"
    )]
    let flag = |c: u8| flags.iter().any(|&f| f == c);
    let max = 1 + flag(b'2') as usize + 3 * flag(b'4') as usize;
    let (mut n, mut ok, mut i) = (0, true, 0);
    while i < v.len() {
        if is_space(v[i]) {
            i += 1;
            continue;
        }
        let s = i;
        while i < v.len() && !is_space(v[i]) {
            i += 1;
        }
        let t = fixed::at(v, s..i);
        if has(t, b"(") {
            return UNKNOWN;
        }
        n += 1;
        let mut tb = [0u8; 40];
        ok &= match number(t) {
            Some((zero, neg, u)) => {
                let sign = !neg || flag(b'-');
                let u = low(u, &mut tb);
                if u.is_empty() {
                    zero || sign && (flag(b'N') || quirks && flag(b'Q'))
                } else {
                    sign && (u == b"%" && flag(b'%') || words(UNITS, u))
                }
            }
            None => words(keys, low(t, &mut tb)),
        };
    }
    (ok && n <= max) as u8
}

/// Whether quirks mode reads `v` as a colour without its `#` (the reference browser's
/// quirky hash colour): an identifier of 3 or 6 hex digits, or a
/// non-negative integer of at most 6 digits with a unit of hex digits
/// after it, 6 in all.
fn hashless(v: &[u8]) -> bool {
    let hex = |s: &[u8]| s.iter().all(u8::is_ascii_hexdigit);
    match number(v) {
        None => matches!(v.len(), 3 | 6) && hex(v),
        Some((_, neg, u)) => {
            let sign = matches!(v[0], b'+' | b'-') as usize;
            let d = fixed::at(v, sign..v.len() - u.len());
            let lead = d
                .iter()
                .take_while(|&&c| c == b'0')
                .count()
                .min(d.len() - 1);
            !neg && d.iter().all(u8::is_ascii_digit) && hex(u) && d.len() - lead + u.len() <= 6
        }
    }
}

/// The reference browser's answer for declaration `p: v` (`p` lowered).
fn decl(p: &[u8], v: &[u8], quirks: bool) -> u8 {
    if p.starts_with(b"--") {
        return YES;
    }
    if v.is_empty() || has(v, b";") {
        return NO_;
    }
    let colour = p == b"color"
        || p.strip_suffix(b"-color")
            .is_some_and(|n| words(COLOUR_PROPS, n));
    let keys = entry(KEYWORDS, p);
    let lens = entry(LENGTHS, p);
    let known = colour || !keys.is_empty() || !lens.is_empty();
    let mut lw = [0u8; 40];
    let word = low(v, &mut lw);
    if has(v, b"var(") {
        return if known && has(v, b"var(--") {
            YES
        } else {
            UNKNOWN
        };
    }
    if known
        && words(
            b"inherit initial unset revert revert-layer revert-rule",
            word,
        )
    {
        return YES;
    }
    // Lengths, and hashless colours in quirks mode, as the reference browser reads them
    // in either mode.
    let quirky_colour = quirks
        && words(
            b"color background-color border-top-color border-right-color border-bottom-color border-left-color",
            p,
        )
        && color(v).is_none()
        && word != b"currentcolor"
        && !has(v, b"(");
    if quirky_colour {
        return hashless(v) as u8;
    }
    if !lens.is_empty() {
        return length(lens, v, quirks);
    }
    let r = if unparsed(p, v) || negative_invalid(p, v) {
        NO_
    } else if colour {
        // (A colour the reference browser drops is `unparsed`.)
        if color(v).is_some() {
            YES
        } else if has(v, b"(") || v[0] == b'-' {
            UNKNOWN
        } else {
            // (A system colour is one `color` resolves.)
            (word == b"currentcolor" || (word == b"auto" && words(b"caret-color accent-color", p)))
                as u8
        }
    } else if !keys.is_empty() {
        // Each keyword one of `keys`; in `font-synthesis` each of weight,
        // style (or oblique-only), small-caps and position once, `none`
        // alone; one or two in `overflow`; one elsewhere.
        let (mut n, mut slots, mut all) = (0, 0u8, true);
        let mut i = 0;
        while i <= v.len() {
            let t = part(v, &mut i, b' ');
            if t.is_empty() {
                continue;
            }
            n += 1;
            let mut tw = [0u8; 40];
            let t = low(t, &mut tw);
            all &= words(keys, t);
            let slot = match t.get(1) {
                Some(b'e') => 1,
                Some(b't' | b'b') => 2,
                Some(b'm') => 4,
                _ if (*fixed::at(t, 0)) == b'p' => 8,
                _ => 15,
            };
            all &= slots & slot == 0 || p != b"font-synthesis";
            slots |= slot;
        }
        if p == b"display" && n > 1 {
            UNKNOWN
        } else if n == 1 || p == b"font-synthesis" || p == b"overflow" && n == 2 {
            all as u8
        } else {
            NO_
        }
    } else {
        UNKNOWN
    };
    // Quirks mode changes what the reference browser parses only for the properties
    // The reference browser parses with quirks (at
    // the reference release: unitless lengths, hashless colours); taken
    // a little wider here.
    let quirky = p.starts_with(b"margin")
        || p.starts_with(b"padding")
        || p.ends_with(b"width")
        || p.ends_with(b"height")
        || (p.starts_with(b"border") && p.ends_with(b"color"))
        || words(
            b"color background-color top right bottom left font-size clip background-position \
border-spacing letter-spacing word-spacing text-indent vertical-align baseline-shift",
            p,
        );
    if quirks && quirky && r == NO_ {
        UNKNOWN
    } else {
        r
    }
}

impl C {
    fn ws(&self, i: usize, b: usize) -> usize {
        self.skip_ws(i, b)
    }

    /// The reference browser's answer to the `@supports` condition at `mem[a..b]`
    /// (`UNKNOWN` where Prism does not know it); a condition the reference browser does
    /// not parse is false (it drops the rule).
    pub(super) fn supports(&mut self, a: usize, b: usize) -> u8 {
        if self.mem[a..b]
            .iter()
            .any(|&c| matches!(c, b'"' | b'\'' | b'\\'))
        {
            return UNKNOWN;
        }
        let mut i = a;
        match self.sup_cond(&mut i, b) {
            Some(v) if self.ws(i, b) >= b => v,
            _ => NO_,
        }
    }

    /// `not`, `and` or `or` at `i` as the reference browser reads it there (a word, then
    /// white space): 1, 2 or 3, else 0.
    fn sup_kw(&self, i: usize, b: usize) -> usize {
        let mut w = [0u8; 40];
        let m = fixed::at(&self.mem, i..b);
        let n = m.iter().position(|&c| is_space(c)).unwrap_or(0);
        which(b"not and or", low(fixed::at(m, ..n), &mut w))
    }

    /// A `<supports-condition>` from `*i` to `b`, past it; `None` where it
    /// does not parse.
    fn sup_cond(&mut self, i: &mut usize, b: usize) -> Option<u8> {
        *i = self.ws(*i, b);
        if self.sup_kw(*i, b) == 1 {
            *i += 3;
            let v = self.sup_in_parens(i, b)?;
            return Some(if v == UNKNOWN { v } else { 1 - v });
        }
        let mut v = self.sup_in_parens(i, b)?;
        let mut kw = 0;
        loop {
            let j = self.ws(*i, b);
            if j >= b {
                return Some(v);
            }
            let k = self.sup_kw(j, b);
            if k < 2 || (kw != 0 && k != kw) {
                return None;
            }
            kw = k;
            *i = j + 3 - (k == 3) as usize;
            let w = self.sup_in_parens(i, b)?;
            // Or (3): true wins, else unknown; and: false wins.
            let win = (k == 3) as u8;
            v = if v == win || w == win {
                win
            } else if v == w {
                v
            } else {
                UNKNOWN
            };
        }
    }

    /// A `<supports-in-parens>` from `*i`, past it.
    fn sup_in_parens(&mut self, i: &mut usize, b: usize) -> Option<u8> {
        *i = self.ws(*i, b);
        let s = *i;
        let mut k = s;
        while k < b && name_char(self.mem[k], 0) {
            k += 1;
        }
        // A function's name is an identifier (no digit first).
        let digit = |c: u8| c.is_ascii_digit();
        if k >= b
            || self.mem[k] != b'('
            || (k > s && (digit(self.mem[s]) || self.mem[s] == b'-' && digit(self.mem[s + 1])))
        {
            return None;
        }
        let close = k + close_paren(fixed::at(&self.mem, k..b))?;
        *i = close + 1;
        let (x, y) = (k + 1, close);
        let mut nb = [0u8; 40];
        let name = low(fixed::at(&self.mem, s..k), &mut nb);
        let mut wb = [0u8; 40];
        let arg = low(tr(fixed::at(&self.mem, x..y)), &mut wb);
        Some(if name.is_empty() {
            let mut j = x;
            match self.sup_cond(&mut j, y) {
                Some(v) if self.ws(j, y) >= y => v,
                _ => self.sup_decl(x, y),
            }
        } else if name == b"selector" {
            self.sup_selector(x, y)
        } else if name == b"font-format" {
            words(b"woff2 woff truetype opentype", arg) as u8
        } else if name == b"font-tech" {
            words(
                b"color-colrv1 color-colrv0 color-svg features-opentype features-aat \
features-graphite variations palettes",
                arg,
            ) as u8
        } else {
            NO_
        })
    }

    /// `( <declaration> )` at `mem[x..y]`: the reference browser's answer, false where
    /// it is no declaration.
    fn sup_decl(&mut self, x: usize, y: usize) -> u8 {
        let t = tr(fixed::at(&self.mem, x..y));
        let Some(colon) = t.iter().position(|&c| c == b':') else {
            return NO_;
        };
        let p = tr(fixed::at(t, ..colon));
        let mut v = tr(fixed::at(t, colon + 1..));
        if p.is_empty() || !p.iter().all(|&c| name_char(c, 0)) || p[0].is_ascii_digit() {
            return NO_;
        }
        if let Some(bang) = find(v, b"!") {
            if !tr(fixed::at(v, bang + 1..)).eq_ignore_ascii_case(b"important") {
                return UNKNOWN;
            }
            v = tr(fixed::at(v, ..bang));
        }
        let mut pb = [0u8; 40];
        if p.len() > 40 {
            return UNKNOWN;
        }
        decl(low(p, &mut pb), v, self.quirks)
    }

    /// `selector()` of `mem[x..y]`: false where the reference browser parses no such
    /// selector (a list, a combinator with no compound on either side,
    /// nothing, a pseudo-element it does not parse), else unknown.
    fn sup_selector(&self, x: usize, y: usize) -> u8 {
        if self.bad_pseudo(x, y, true) {
            return NO_;
        }
        let (mut depth, mut comb) = (0u32, true);
        for &c in fixed::at(&self.mem, x..y) {
            match c {
                b'(' => depth += 1,
                b')' => depth = depth.saturating_sub(1),
                b',' if depth == 0 => return NO_,
                b'>' | b'+' | b'~' if depth == 0 => {
                    if comb {
                        return NO_;
                    }
                    comb = true;
                }
                _ if depth == 0 && !is_space(c) => comb = false,
                _ => {}
            }
        }
        if comb {
            NO_
        } else if sel_known(tr(fixed::at(&self.mem, x..y))) {
            YES
        } else {
            UNKNOWN
        }
    }
}

/// Pseudo-classes and, after `|`, pseudo-elements a `selector()` may
/// name, as the reference browser parses them (a few of each).
const PSEUDO: &[u8] = b"hover active focus focus-visible focus-within visited link any-link \
first-child last-child only-child first-of-type last-of-type only-of-type empty root checked \
disabled enabled target required optional default indeterminate defined | before after \
first-line first-letter marker selection placeholder backdrop";

/// Whether the reference browser parses selector `s`, known for compounds of a type or
/// `*`, classes, ids and `PSEUDO`'s pseudo-classes, a pseudo-element
/// last (CSS 2's four with one colon too), joined by combinators.
fn sel_known(s: &[u8]) -> bool {
    let (mut i, mut start, mut end) = (0, true, false);
    while i < s.len() {
        let c = s[i];
        if end {
            return false;
        }
        if is_space(c) || matches!(c, b'>' | b'+' | b'~') {
            (i, start) = (i + 1, true);
            continue;
        }
        if c == b'*' && start {
            (i, start) = (i + 1, false);
            continue;
        }
        let colons = (*fixed::at(s, i..))
            .iter()
            .take_while(|&&k| k == b':')
            .count();
        let k = i + if matches!(c, b'.' | b'#') { 1 } else { colons };
        let mut j = k;
        while j < s.len() && (s[j].is_ascii_alphanumeric() || matches!(s[j], b'-' | b'_')) {
            j += 1;
        }
        let mut nb = [0u8; 40];
        let id = low(fixed::at(s, k..j), &mut nb);
        let digit = |n: usize| id.get(n).is_some_and(u8::is_ascii_digit);
        if id.is_empty() || id == b"-" || digit(0) || id[0] == b'-' && digit(1) {
            return false;
        }
        let (w, bar) = (which(PSEUDO, id), which(PSEUDO, b"|"));
        let legacy = w > bar && w < bar + 5;
        let ok = match colons {
            0 => k > i || start,
            1 => w != 0 && w < bar || legacy,
            2 => w > bar,
            _ => false,
        };
        if !ok {
            return false;
        }
        end = colons == 2 || colons == 1 && legacy;
        (i, start) = (j, false);
    }
    true
}
