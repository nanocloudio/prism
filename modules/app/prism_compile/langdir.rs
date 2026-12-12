//! `:lang()` and `:dir()` (Selectors 4 §9.1, §9.2), matched when the
//! document compiles, as the reference browser matches them.
//!
//! `:lang()` takes identifiers and strings (escapes read); an element's
//! language is its nearest `lang` (inherited; `""` is none). The reference browser takes
//! it where it is a well-formed BCP 47 tag (RFC 5646 §2.1, its irregular
//! grandfathered tags too, `_` as `-`) and matches each range by RFC 4647's
//! extended filtering (§3.3.2: `*` subtags, case alike, implicit wildcards
//! up to a singleton), measured. An element with no `lang` above it is of
//! the document's language, which Prism has where no `<meta
//! http-equiv=content-language>` gives one (none: it matches nothing);
//! such a `<meta>` is refused, located. An HTML element's `xml:lang` does
//! nothing (the reference browser, measured).
//!
//! `:dir()` takes one identifier: `ltr`, `rtl`, any other matching
//! nothing. The direction is HTML's directionality (§3.2.6.4): the nearest
//! valid `dir` (`ltr`, `rtl`, `auto` in any case; a `<bdi>` without one is
//! `auto`), `auto` the first strong character of the text in it
//! (`first_strong`), left to right without one; left to right at the root.
//! An SVG element's `dir` does nothing. `dir=auto` on a form control
//! (its value's direction) is refused.
//!
//! A `:lang()` or `:dir()` the reference browser does not parse (a number, an empty
//! argument, two directions) drops its rule (`bad_sel`); inside `:is()`,
//! `:where()` or `:not()` it is refused.

use super::supports::{low, part, tr, which};
use super::*;

/// The reference browser's irregular grandfathered tags (RFC 5646 §2.2.8), lowered.
const IRREGULAR: &[u8] = b"en-gb-oed i-ami i-bnn i-default i-enochian i-hak i-klingon i-lux \
i-mingo i-navajo i-pwn i-tao i-tay i-tsu sgn-be-fr sgn-be-nl sgn-ch-de";

/// One identifier or string from the start of `m` (white space before it
/// skipped), its escapes read, lowered into `out` (its first 40 bytes):
/// its length and where it ends; `None` where it is neither. An escaped
/// code point past ASCII is 0x80, which no well-formed tag holds.
fn css_word(m: &[u8], out: &mut [u8; 40]) -> Option<(usize, usize)> {
    let mut i = m.iter().position(|&c| !is_space(c))?;
    let quote = matches!(m[i], b'"' | b'\'').then(|| m[i]);
    if quote.is_some() {
        i += 1;
    } else {
        // An identifier starts with a name-start character, an escape, or
        // `-` before one of them or `-`.
        let start = |c: u8| c.is_ascii_alphabetic() || c == b'_' || c >= 0x80 || c == b'\\';
        let c1 = *m.get(i + 1).unwrap_or(&0);
        if !(start(m[i]) || m[i] == b'-' && (start(c1) || c1 == b'-')) {
            return None;
        }
    }
    let mut n = 0;
    loop {
        let Some(&c) = m.get(i) else {
            // A string runs to its quote.
            return quote.is_none().then_some((n, i));
        };
        let mut v = c;
        i += 1;
        if Some(c) == quote {
            return Some((n, i));
        } else if c == b'\\' {
            let mut cp = 0u32;
            let h = (*fixed::at(m, i..))
                .iter()
                .take(6)
                .take_while(|c| c.is_ascii_hexdigit())
                .count();
            for &d in fixed::at(m, i..i + h) {
                cp = cp * 16 + hex(d).unwrap_or(0) as u32;
            }
            v = match (h, m.get(i)) {
                (0, None | Some(b'\n')) => return None,
                (0, Some(&x)) => x,
                _ if cp < 0x80 => cp as u8,
                _ => 0x80,
            };
            i += h.max(1);
            i += (h > 0 && m.get(i).is_some_and(|&c| is_space(c))) as usize;
        } else if quote.is_none() && !name_char(c, 0) {
            return Some((n, i - 1));
        } else if c == b'\n' {
            return None;
        }
        if let Some(o) = out.get_mut(n) {
            *o = lower(v);
        }
        n += 1;
    }
}

/// Whether `t` (lowered, `-` between subtags) is a well-formed language
/// tag (RFC 5646 §2.1).
fn well_formed(t: &[u8]) -> bool {
    if words(IRREGULAR, t) {
        return true;
    }
    // Next allowed: 1 extlang, 2 script, 3 region, 4 variant, 5 in an
    // extension; extlangs; a singleton waiting for its subtag; private
    // use.
    let (mut stage, mut ext, mut wait, mut private) = (0u8, 0, false, false);
    let mut i = 0;
    while i <= t.len() {
        let k = i;
        let s = part(t, &mut i, b'-');
        let n = s.len();
        let alpha = s.iter().all(u8::is_ascii_alphabetic);
        let digits = s.iter().take(n - 3.min(n)).all(u8::is_ascii_digit);
        if n == 0 || n > 8 || !s.iter().all(u8::is_ascii_alphanumeric) {
            return false;
        }
        if private {
            wait = false;
        } else if k == 0 {
            if !alpha || n == 1 && s != b"x" {
                return false;
            }
            (private, wait, stage) = (n == 1, n == 1, 1 + (n > 3) as u8);
        } else if n == 1 {
            if wait {
                return false;
            }
            (private, wait, stage) = (s == b"x", true, 5);
        } else if stage == 5 {
            wait = false;
        } else if n == 3 && alpha && stage == 1 && ext < 3 {
            ext += 1;
        } else if n == 4 && alpha && stage <= 2 {
            stage = 3;
        } else if (n == 2 && alpha || n == 3 && s.iter().all(u8::is_ascii_digit)) && stage <= 3
            || n >= 5
            || n == 4 && digits
        {
            // A region, then variants.
            stage = 4;
        } else {
            return false;
        }
    }
    !wait
}

/// RFC 4647 §3.3.2: whether language range `r` matches tag `t` (both
/// lowered).
fn filter(r: &[u8], t: &[u8]) -> bool {
    let (mut i, mut j) = (0, 0);
    let (r0, t0) = (part(r, &mut i, b'-'), part(t, &mut j, b'-'));
    if r0 != t0 && r0 != b"*" {
        return false;
    }
    while i <= r.len() {
        let x = part(r, &mut i, b'-');
        if x == b"*" {
            continue;
        }
        loop {
            if j > t.len() {
                return false;
            }
            let y = part(t, &mut j, b'-');
            if y == x {
                break;
            }
            if y.len() == 1 {
                return false;
            }
        }
    }
    true
}

/// `:lang()`'s argument `m` against tag `t` (lowered, `-` between subtags;
/// `None`: none, or not well-formed): 0 the reference browser does not parse it, 1 no
/// match, 2 a match, 3 a range past 40 bytes.
fn lang_scan(m: &[u8], t: Option<&[u8]>) -> u8 {
    let (mut i, mut r) = (0, 1);
    let mut out = [0u8; 40];
    loop {
        let Some((n, e)) = css_word(fixed::at(m, i..), &mut out) else {
            return 0;
        };
        if n > 40 {
            return 3;
        }
        if t.is_some_and(|t| filter(fixed::at(&out, ..n), t)) {
            r = 2;
        }
        i += e;
        match (*fixed::at(m, i..)).iter().position(|&c| !is_space(c)) {
            None => return r,
            Some(k) if (*fixed::at(m, i + k)) == b',' => i += k + 1,
            _ => return 0,
        }
    }
}

impl C {
    /// Read `:lang(...)` / `:dir(...)`'s argument `mem[x..y]` into `s`
    /// (`S_LANG`: its span; `S_DIR`: `f` 1 `ltr`, 2 `rtl`, 3 another);
    /// false where the reference browser does not parse it.
    pub(super) fn lang_dir_arg(&mut self, s: &mut Simple, x: usize, y: usize) -> bool {
        let m = fixed::at(&self.mem, x..y);
        s.name = Span {
            s: x as u32,
            n: (y - x) as u32,
        };
        if s.kind == S_LANG {
            return lang_scan(m, None) != 0;
        }
        // One identifier.
        let mut out = [0u8; 40];
        let Some((n, e)) = css_word(m, &mut out) else {
            return false;
        };
        s.f = match which(b"ltr rtl", fixed::at(&out[..], ..n.min(40))) {
            0 => 3,
            d => d as u8,
        };
        tr(m).first().is_some_and(|c| !matches!(c, b'"' | b'\''))
            && tr(fixed::at(m, e..)).is_empty()
    }

    /// `:lang()` on `e`.
    pub(super) fn lang_cond(&mut self, e: u16, s: Simple) -> Cond {
        let mut a = self.orig(e);
        let doc = self.els[a as usize].doc;
        let pos = self.els[a as usize].pos;
        let mut tag = None;
        while a != NO && self.els[a as usize].doc == doc {
            tag = self.attr(a, b"lang");
            if tag.is_some() {
                break;
            }
            a = self.els[a as usize].dparent;
        }
        let bad = tag.is_none()
            && (0..self.nel as u16).any(|m| {
                self.tag_is(m, b"meta")
                    && self.attr(m, b"http-equiv").is_some_and(|h| {
                        self.bytes(h.val).eq_ignore_ascii_case(b"content-language")
                    })
            });
        let mut tb = [0u8; 40];
        let v = tag.map_or(&b""[..], |t| self.bytes(t.val));
        for (d, &c) in tb.iter_mut().zip(v) {
            *d = if c == b'_' { b'-' } else { lower(c) };
        }
        let t = fixed::at(&tb[..], ..v.len().min(40));
        let ok = tag.is_some() && v.len() <= 40 && well_formed(t);
        let m = &self.mem[s.name.s as usize..(s.name.s + s.name.n) as usize];
        let r = lang_scan(m, ok.then_some(t));
        if bad || r == 3 || v.len() > 40 {
            self.error(
                pos,
                msg!(b"a `:lang()` Prism does not match: the language a `<meta>` gives, or past 40 bytes"),
            );
        }
        if r == 2 && !bad {
            Cond::True
        } else {
            Cond::False
        }
    }

    /// `e`'s `dir`: 1 `ltr`, 2 `rtl`, 3 `auto`, 0 none or another.
    pub(super) fn dir_word(&self, e: u16) -> usize {
        let mut out = [0u8; 40];
        self.attr(e, b"dir").map_or(0, |at| {
            which(b"ltr rtl auto", low(self.bytes(at.val), &mut out))
        })
    }

    /// `:dir()` on `e`: HTML's directionality.
    pub(super) fn dir_cond(&mut self, e: u16, s: Simple) -> Cond {
        let mut a = self.orig(e);
        let mut rtl = false;
        while a != NO {
            let mut d = self.dir_word(a);
            if d == 0 && self.tag_is(a, b"bdi") {
                d = 3;
            }
            if d != 0 && !self.tag_is(a, b"svg") {
                let tag = self.bytes(self.els[a as usize].tag);
                if d == 3 && words(b"input textarea", tag) {
                    self.error(
                        self.els[a as usize].pos,
                        msg!(b"`:dir()` of a form control's `dir=auto`"),
                    );
                }
                rtl = d == 2 || d == 3 && self.first_strong(a).unwrap_or(false);
                break;
            }
            a = self.els[a as usize].dparent;
        }
        if s.f == 1 + rtl as u8 {
            Cond::True
        } else {
            Cond::False
        }
    }
}
