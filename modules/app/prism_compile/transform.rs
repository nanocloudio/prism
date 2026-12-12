//! `text-transform` (CSS Text 3 §2.1), applied to static text when the
//! document compiles, as the reference browser applies it.
//!
//! The value is computed for each element, parents first, from its rules
//! (it is inherited); one that applies under a condition is refused, as
//! is a transform of text a binding replaces (`data-text`, `data-field`).
//! Each text run is then rewritten onto `mem`:
//!
//! - `uppercase` and `lowercase`: the Unicode case mappings, full where
//!   SpecialCasing has more than one character (`ß` is `SS`), and the
//!   final form of capital sigma lowercased at a word's end (Unicode's
//!   Final_Sigma).
//! - `capitalize`: the first letter or number of each word in titlecase,
//!   words as the reference browser finds them (`case_data::WORD`), across the inline
//!   elements of one block.
//! - `full-width`: each character's `<wide>` form, or its `<narrow>`
//!   decomposition's; refused on white space, which the reference browser converts only
//!   after collapsing it.
//! - `full-size-kana`: CSS Text 3's table of small kana.
//!
//! The language (`lang`) tailors case as the reference browser tailors it (measured):
//! Turkish casing (`tr`, `az`, `ba`, `crh`, `tt`: `i` and `İ`, `ı` and
//! `I`) is applied; the characters Lithuanian (`lt`: dots kept over `i`
//! and `j`), Greek (`el`: accents dropped in uppercase), Dutch (`nl`:
//! `IJ` capitalized together) and Irish (`ga`: prefixes kept lowercase in
//! uppercase) tailor are refused.
//!
//! Case mappings are read for the scripts Prism shapes; text in any other
//! is refused where it is drawn.

use super::*;

#[path = "case_data.rs"]
mod case_data;
use case_data::*;

/// Computed `text-transform`: a case transform in the low bits, then the
/// width and kana flags.
const TT_UPPER: u8 = 1;
const TT_LOWER: u8 = 2;
const TT_CAPITALIZE: u8 = 3;
const TT_CASE: u8 = 3;
const TT_FULL_WIDTH: u8 = 4;
const TT_KANA: u8 = 8;
/// `inherit` (also `unset`), resolved against the parent.
const TT_INHERIT: u8 = 0x80;

/// A `text-transform` value, `None` when it is not one Prism applies.
fn tt_value(v: &[u8]) -> Option<u8> {
    match as_word(v) {
        "none" | "initial" => return Some(0),
        "inherit" | "unset" => return Some(TT_INHERIT),
        _ => {}
    }
    let mut tt = 0;
    for w in v.split(|&c| is_space(c)).filter(|w| !w.is_empty()) {
        let (bit, mask) = match as_word(w) {
            "uppercase" => (TT_UPPER, TT_CASE),
            "lowercase" => (TT_LOWER, TT_CASE),
            "capitalize" => (TT_CAPITALIZE, TT_CASE),
            "full-width" => (TT_FULL_WIDTH, TT_FULL_WIDTH),
            "full-size-kana" => (TT_KANA, TT_KANA),
            _ => return None,
        };
        if tt & mask != 0 {
            return None;
        }
        tt |= bit;
    }
    (tt != 0).then_some(tt)
}

/// The simple mapping of `cp` in a table of runs (`case_data::UPPER`,
/// `LOWER`), or `cp`.
fn simple(table: &[u16], cp: u32) -> u32 {
    if cp > 0xFFFF {
        return cp;
    }
    // The last run starting at or before `cp`.
    let (mut lo, mut hi) = (0, table.len() / 3);
    while lo < hi {
        let mid = (lo + hi) / 2;
        if (*fixed::at(table, mid * 3)) as u32 <= cp {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    if lo == 0 {
        return cp;
    }
    let r = fixed::at(table, (lo - 1) * 3..lo * 3);
    // A stride is 1 or 2 (never 0: no division can fail).
    let (start, len, stride) = (
        r[0] as u32,
        (r[1] & 0xFF) as u32,
        ((r[1] >> 8) as u32).max(1),
    );
    let k = cp - start;
    if !k.is_multiple_of(stride) || k / stride >= len {
        return cp;
    }
    (cp + r[2] as u32) & 0xFFFF
}

/// The full mapping of `cp` to upper (`title` false) or title case into
/// `out`; how many characters.
fn upper_full(cp: u32, title: bool, out: &mut [u32; 3]) -> usize {
    let mut i = 0;
    while i < SPECIAL.len() {
        let (c, h) = (
            SPECIAL[i] as u32,
            (*fixed::at(&SPECIAL[..], i + 1)) as usize,
        );
        let (n, how, m) = (h & 0xF, h >> 4 & 0xF, h >> 8);
        let up = fixed::at(&SPECIAL[..], i + 2..i + 2 + n);
        if c == cp {
            let src = if title && how == 3 {
                fixed::at(&SPECIAL[..], i + 2 + n..i + 2 + n + m)
            } else {
                up
            };
            if title && how == 0 {
                break;
            }
            for (k, &u) in src.iter().enumerate() {
                (*fixed::at_mut(&mut out[..], k)) = if title && how == 1 && k > 0 {
                    simple(&LOWER, u as u32)
                } else {
                    u as u32
                };
            }
            return src.len();
        }
        i += 2 + n + if how == 3 { m } else { 0 };
    }
    out[0] = if title {
        title_simple(cp)
    } else {
        simple(&UPPER, cp)
    };
    1
}

/// The simple titlecase of `cp`: its uppercase, but for `TITLE`'s.
fn title_simple(cp: u32) -> u32 {
    for p in TITLE.chunks(2) {
        if p[0] as u32 == cp {
            return (*fixed::at(p, 1)) as u32;
        }
    }
    simple(&UPPER, cp)
}

/// `cp`'s class for `capitalize` (`case_data::WORD`): 1 a letter or
/// number, 2 the end of a word, 0 neither.
fn word_class(cp: u32) -> u32 {
    let (mut lo, mut hi) = (0, WORD.len());
    while lo < hi {
        let mid = (lo + hi) / 2;
        if (*fixed::at(&WORD[..], mid)) >> 2 <= cp {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    if lo == 0 {
        0
    } else {
        (*fixed::at(&WORD[..], lo - 1)) & 3
    }
}

/// What `cp` is to a final sigma as the reference browser finds it (measured): `CASED`
/// (it has a case mapping), `IGNORABLE` (a combining mark: skipped),
/// `UNCASED`, or `UNKNOWN` (a letter or mark Prism does not class, refused
/// near a sigma). Unlike Unicode's Final_Sigma, the reference browser skips no
/// punctuation: `Α'Σ` lowercases to `α'σ`.
fn cased(cp: u32) -> u8 {
    if matches!(cp, 0x300..=0x36F) {
        return IGNORABLE;
    }
    if simple(&UPPER, cp) != cp || simple(&LOWER, cp) != cp {
        return CASED;
    }
    match cp {
        // ASCII and Latin-1 but their letters, general punctuation, CJK.
        0..=0x40 | 0x5B..=0x60 | 0x7B..=0xBF | 0xD7 | 0xF7 => UNCASED,
        0x2000..=0x206F | 0x3000..=0x9FFF => UNCASED,
        _ => UNKNOWN,
    }
}
const CASED: u8 = 1;
const IGNORABLE: u8 = 2;
const UNCASED: u8 = 0;
const UNKNOWN: u8 = 3;

/// Where a block's text has got to: whether a word starts at the next
/// character (`capitalize`), and what the last character not
/// case-ignorable was (`cased`, for a final sigma).
#[derive(Clone, Copy)]
struct Words {
    start: bool,
    last: u8,
}

/// `cp` in full width: its `<wide>` form, or for a halfwidth form what it
/// narrows (U+FF61..U+FFEE); `cp` itself when it has none.
fn full_width(cp: u32) -> u32 {
    match cp {
        0x21..=0x7E => cp + 0xFEE0,
        0xA2 => 0xFFE0,
        0xA3 => 0xFFE1,
        0xA5 => 0xFFE5,
        0xA6 => 0xFFE4,
        0xAC => 0xFFE2,
        0xAF => 0xFFE3,
        0x20A9 => 0xFFE6,
        0x2985 => 0xFF5F,
        0x2986 => 0xFF60,
        0xFF61..=0xFFEE => match NARROW[(cp - 0xFF61) as usize] {
            0 => cp,
            n => n as u32,
        },
        _ => cp,
    }
}

/// CSS Text 3's full-size kana for small kana `cp` (§2.1.1), else `cp`.
fn full_size(cp: u32) -> u32 {
    const KANA: [u32; 50] = [
        0x3041, 0x3042, 0x3043, 0x3044, 0x3045, 0x3046, 0x3047, 0x3048, 0x3049, 0x304A, 0x3063,
        0x3064, 0x3083, 0x3084, 0x3085, 0x3086, 0x3087, 0x3088, 0x308E, 0x308F, 0x3095, 0x304B,
        0x3096, 0x3051, 0x30A1, 0x30A2, 0x30A3, 0x30A4, 0x30A5, 0x30A6, 0x30A7, 0x30A8, 0x30A9,
        0x30AA, 0x30C3, 0x30C4, 0x30E3, 0x30E4, 0x30E5, 0x30E6, 0x30E7, 0x30E8, 0x30EE, 0x30EF,
        0x30F5, 0x30AB, 0x30F6, 0x30B1, 0xFF6F, 0xFF82,
    ];
    const MORE: [u32; 46] = [
        0x31F0, 0x30AF, 0x31F1, 0x30B7, 0x31F2, 0x30B9, 0x31F3, 0x30C8, 0x31F4, 0x30CC, 0x31F5,
        0x30CF, 0x31F6, 0x30D2, 0x31F7, 0x30D5, 0x31F8, 0x30D8, 0x31F9, 0x30DB, 0x31FA, 0x30E0,
        0x31FB, 0x30E9, 0x31FC, 0x30EA, 0x31FD, 0x30EB, 0x31FE, 0x30EC, 0x31FF, 0x30ED, 0x1B132,
        0x3053, 0x1B150, 0x3090, 0x1B151, 0x3091, 0x1B152, 0x3092, 0x1B155, 0x30B3, 0x1B164,
        0x30F0, 0x1B165, 0x30F1,
    ];
    match cp {
        // Halfwidth small kana: ｧ..ｫ, ｬ..ｮ.
        0xFF67..=0xFF6B => cp + 10,
        0xFF6C..=0xFF6E => cp + 0x28,
        0x1B166 => 0x30F2,
        0x1B167 => 0x30F3,
        _ => KANA
            .chunks(2)
            .chain(MORE.chunks(2))
            .find(|p| (*fixed::at(&p[..], 0)) == cp)
            .map_or(cp, |p| *fixed::at(p, 1)),
    }
}

/// The code point at the start of `s` (UTF-8) and its length.
fn next_cp(s: &[u8]) -> (u32, usize) {
    let b = (*fixed::at(s, 0)) as u32;
    let n = match b {
        0..=0x7F => return (b, 1),
        0xC0..=0xDF => 2,
        0xE0..=0xEF => 3,
        _ => 4,
    };
    let n = n.min(s.len());
    let init = b & (0x7F >> n);
    (
        s[1..n]
            .iter()
            .fold(init, |cp, &c| cp << 6 | (c & 0x3F) as u32),
        n,
    )
}

/// The languages whose case mappings the reference browser tailors (`lang_case`).
const L_TURKISH: u8 = 1;
const L_LITHUANIAN: u8 = 2;
const L_GREEK: u8 = 3;
const L_DUTCH: u8 = 4;
const L_IRISH: u8 = 5;

/// Why transform `case` of `cp` in language `lang` is refused: where
/// The reference browser's tailoring differs from the default mappings (Lithuanian,
/// Greek, Dutch, Irish). `start`: `cp` begins a word.
fn tailored(lang: u8, case: u8, cp: u32, start: bool) -> bool {
    match lang {
        L_LITHUANIAN => {
            matches!(cp, 0x300..=0x36F) || case == TT_LOWER && matches!(cp, 0xCC | 0xCD | 0x128)
        }
        L_GREEK => case == TT_UPPER && matches!(cp, 0x370..=0x3FF | 0x1F00..=0x1FFF),
        L_DUTCH => case == TT_CAPITALIZE && start && cp == 0x69,
        L_IRISH => case == TT_UPPER && matches!(cp, 0x41..=0x5A | 0x61..=0x7A | 0xC0..=0x24F),
        _ => false,
    }
}

impl C {
    /// The case tailoring (`L_*`) of `e`'s language, its nearest `lang`,
    /// by its primary subtag; 0 for none.
    fn lang_case(&self, mut e: u16) -> u8 {
        while e != NO {
            if let Some(a) = self.attr(e, b"lang") {
                let v = self.bytes(a.val);
                let primary = v.split(|&c| c == b'-' || c == b'_').next().unwrap_or(b"");
                let mut lb = [0u8; 3];
                if primary.len() > lb.len() {
                    return 0;
                }
                for (d, &c) in lb.iter_mut().zip(primary) {
                    *d = c.to_ascii_lowercase();
                }
                return match as_word(&lb[..primary.len()]) {
                    "tr" | "az" | "ba" | "crh" | "tt" => L_TURKISH,
                    "lt" => L_LITHUANIAN,
                    "el" => L_GREEK,
                    "nl" => L_DUTCH,
                    "ga" => L_IRISH,
                    _ => 0,
                };
            }
            e = self.els[e as usize].dparent;
        }
        0
    }

    /// Whether `e`'s text is replaced by a binding (`data-text`,
    /// `data-field`).
    fn bound_text(&self, e: u16) -> bool {
        e != NO && (self.attr(e, b"data-text").is_some() || self.attr(e, b"data-field").is_some())
    }

    /// Each element's `text-transform`, then its text rewritten (see the
    /// module's comment). Before fonts are chosen: they must hold the text
    /// as it is drawn.
    pub fn transforms(&mut self) {
        let mut any = false;
        for d in 0..self.ndecl {
            any |= self.bytes(self.decls[d].prop) == b"text-transform";
        }
        if !any {
            return;
        }
        let mut ms = [Match {
            spec: 0,
            order: 0,
            rule: 0,
            cond: Cond::True,
        }; MAX_MATCH];
        // Computed values, parents first in the document tree.
        let mut next = self.pre_first();
        while next != NO {
            let e = next;
            next = self.pre_next(next);
            let el = self.els[e as usize];
            if el.split_of != NO {
                // A split inline's later part: its element's value.
                self.els[e as usize].tt = self.els[el.split_of as usize].tt;
                continue;
            }
            let p = self.inh_parent(e);
            let inherited = if p == NO { 0 } else { self.els[p as usize].tt };
            let mut tt = inherited;
            let n = if el.anon { 0 } else { self.matches(e, &mut ms) };
            for m in ms.iter().take(n).copied() {
                let rule = self.rules[m.rule as usize];
                for d in rule.decl..rule.decl + rule.ndecl {
                    let decl = self.decls[d as usize];
                    if self.bytes(decl.prop) != b"text-transform" {
                        continue;
                    }
                    let msg: &[u8] = match tt_value(self.bytes(decl.val)) {
                        _ if m.cond != Cond::True => msg!(b"`text-transform` applies under no condition in Prism (the text is rewritten when it compiles)"),
                        Some(TT_INHERIT) => {
                            tt = inherited;
                            continue;
                        }
                        Some(v) => {
                            tt = v;
                            continue;
                        }
                        None => msg!(b"`text-transform` is `none`, or `capitalize`, `uppercase` or `lowercase` with `full-width` and `full-size-kana`"),
                    };
                    self.error(decl.pos, msg);
                }
            }
            self.els[e as usize].tt = tt;
            if tt != 0 && !el.anon && self.bound_text(e) {
                self.error(el.pos, msg!(b"`text-transform` of text a binding replaces is not applied in Prism (it rewrites static text when it compiles)"));
            }
        }
        // The text, in order, a word running on across the inline
        // elements of a block.
        let mut block = NO;
        let mut words = Words {
            start: true,
            last: UNCASED,
        };
        let mut next = self.pre_first();
        while next != NO {
            let e = next;
            next = self.pre_next(next);
            let el = self.els[e as usize];
            if el.skip || !el.has_text || el.text.n == 0 {
                continue;
            }
            // Its block: past the inline boxes it is in.
            let mut b = e;
            while b != NO && self.els[b as usize].kind == K_RUN {
                b = self.els[b as usize].parent;
            }
            if b != block {
                block = b;
                words = Words {
                    start: true,
                    last: UNCASED,
                };
            }
            let owner = if el.anon { self.inh_parent(e) } else { e };
            let tt = if owner == NO {
                0
            } else {
                self.els[owner as usize].tt
            };
            if tt != 0 && (self.bound_text(owner) || self.bound_text(el.dparent)) {
                // Refused with the element (`bound_text` above).
                continue;
            }
            let lang = self.lang_case(owner);
            let last =
                el.next == NO && (el.parent == NO || self.els[el.parent as usize].kind != K_RUN);
            match self.transform(el.text, tt, lang, &mut words, last) {
                Ok(Some(t)) => self.els[e as usize].text = t,
                Ok(None) => {}
                Err(msg) => self.error(el.pos, msg),
            }
        }
    }

    /// Text `t` under transform `tt` in language `lang` (`L_*`) onto
    /// `mem`, `None` when it is unchanged (or `tt` is none); `w`: where
    /// its block's text has got to, kept across runs. `last`: no text of
    /// its block follows.
    fn transform(
        &mut self,
        t: Span,
        tt: u8,
        lang: u8,
        w: &mut Words,
        last: bool,
    ) -> Result<Option<Span>, &'static [u8]> {
        let from = self.ml;
        let turkish = lang == L_TURKISH;
        let (mut i, end) = (t.s as usize, (t.s + t.n) as usize);
        while i < end {
            let (cp, used) = next_cp(fixed::at(&self.mem, i..end));
            let class = word_class(cp);
            let mut out = [cp, 0, 0];
            let mut n = 1;
            let case = tt & TT_CASE;
            let start = w.start && class == 1;
            if case != 0 && cp < 0x10000 && NEWER.contains(&(cp as u16)) {
                self.ml = from;
                return Err(msg!(b"`text-transform` of a letter whose case mapping is newer than the browser's Unicode data, which leaves it as it is"));
            }
            if case != 0 && tailored(lang, case, cp, start) {
                self.ml = from;
                return Err(msg!(b"`text-transform` of text whose case mappings its language (`lang`) tailors in the browser: Lithuanian, Greek uppercase, Dutch `ij` and Irish uppercase are not applied in Prism"));
            }
            match case {
                TT_UPPER | TT_CAPITALIZE
                    if turkish && cp == 0x69 && (case == TT_UPPER || start) =>
                {
                    out[0] = 0x130
                }
                TT_UPPER => n = upper_full(cp, false, &mut out),
                TT_CAPITALIZE if start => n = upper_full(cp, true, &mut out),
                TT_LOWER if turkish && matches!(cp, 0x49 | 0x130) => {
                    out[0] = if cp == 0x49 { 0x131 } else { 0x69 }
                }
                TT_LOWER if cp == 0x130 => {
                    out = [0x69, 0x307, 0];
                    n = 2;
                }
                TT_LOWER if cp == 0x3A3 => {
                    // Final_Sigma: after a cased letter and before none,
                    // case-ignorable ones skipped either way.
                    let mut j = i + used;
                    let mut ahead = None;
                    while j < end && ahead.is_none() {
                        let (c, u) = next_cp(fixed::at(&self.mem, j..end));
                        ahead = Some(cased(c)).filter(|&x| x != IGNORABLE);
                        j += u;
                    }
                    if ahead == Some(UNKNOWN) || w.last == UNKNOWN || ahead.is_none() && !last {
                        self.ml = from;
                        return Err(msg!(b"a capital sigma lowercased where Prism cannot tell whether it ends a word"));
                    }
                    out[0] = if w.last == CASED && ahead != Some(CASED) {
                        0x3C2
                    } else {
                        0x3C3
                    };
                }
                TT_LOWER => out[0] = simple(&LOWER, cp),
                _ => {}
            }
            match class {
                1 => w.start = false,
                2 => w.start = true,
                _ => {}
            }
            match cased(cp) {
                IGNORABLE => {}
                x => w.last = x,
            }
            i += used;
            if tt == 0 {
                continue;
            }
            for c in out.iter_mut().take(n) {
                if tt & TT_FULL_WIDTH != 0 {
                    if matches!(*c, 0x20 | 0x09 | 0x0A | 0x0C | 0x0D) {
                        self.ml = from;
                        return Err(msg!(b"`full-width` of white space is not applied in Prism (the browser converts it after collapsing it)"));
                    }
                    *c = full_width(*c);
                }
                if tt & TT_KANA != 0 {
                    *c = full_size(*c);
                }
                let mut b = [0u8; 4];
                let k = utf8(*c, &mut b);
                if !self.push_mem(fixed::at(&b, ..k)) {
                    self.ml = from;
                    return Err(b"too much text");
                }
            }
        }
        let new = Span {
            s: from as u32,
            n: (self.ml - from) as u32,
        };
        if tt == 0 || self.bytes(new) == self.bytes(t) {
            self.ml = from;
            return Ok(None);
        }
        Ok(Some(new))
    }
}

// --- Segment breaks the reference browser removes, control characters it hides ---------
//
// The reference browser's text transform, on static text
// before `text-transform`, within one text run (the reference engine does not look past
// its text node):
//
// - Under `white-space-collapse: collapse` (`normal`, `nowrap`), a run of
//   spaces, tabs and segment breaks holding a segment break is removed
//   where a zero width space is beside it, or the characters about it
//   (default ignorables passed over) are both East Asian Width F, W or H
//   and neither an emoji, Hangul or U+20A9; in Chinese or Japanese
//   (`lang`) also where either is East Asian punctuation. Else the
//   session makes it one space, as the reference engine.
// - A control character (General_Category Cc) other than a tab or a line
//   feed draws nothing and takes no room (release builds hide them,
//   `layout.css.control-characters.visible`), and is no white space: it
//   becomes U+034F (Line_Break CM as most controls, default ignorable,
//   hidden by the shaper). Refused where the reference browser's hiding is not that:
//   between two drawn characters (the reference engine shapes either side apart; the
//   shaper would kern across); U+000B-000D and U+0085, whose line breaks
//   the reference browser takes its own way, but alone in their block (U+034F U+200B)
//   and U+000C or U+000D beside one collapsible space (kept, collapsed
//   into it as before); and the bidi paragraph and segment separators
//   (U+000B, U+000D, U+001C-001F, U+0085) where Prism may resolve the
//   paragraph's bidi levels.

/// The East Asian Width flag (F, W or H) of the character table's
/// Line_Break values (`linebreak_data.rs` `EA`).
const EA_FHW: u8 = 0x40;

/// East Asian Width F, W or H.
fn fhw(cp: u32) -> bool {
    use super::super::shape::segment;
    segment::chars::CHAR_LB[segment::char_entry(cp)] & EA_FHW != 0
}

/// The reference engine's `IsSegmentBreakSkipChar`: F, W or H but an emoji (no emoji is F
/// or H), Hangul (`Scripts.txt`) or U+20A9.
fn break_skip(cp: u32) -> bool {
    use super::super::shape::segment;
    fhw(cp)
        && segment::emoji_value(cp) & segment::data::EMOJI == 0
        && !matches!(
            cp,
            0x1100..=0x11FF
                | 0x20A9
                | 0x302E..=0x302F
                | 0x3131..=0x318E
                | 0x3200..=0x321E
                | 0x3260..=0x327E
                | 0xA960..=0xA97C
                | 0xAC00..=0xD7FB
                | 0xFFA0..=0xFFDC
        )
}

/// The reference engine's `IsEastAsianPunctuation`: F, W or H and punctuation (P*, but
/// U+20A9), U+FF5E or U+3000.
fn ea_punct(cp: u32) -> bool {
    matches!(
        cp,
        0x2329..=0x232A
            | 0x3000..=0x3003
            | 0x3008..=0x3011
            | 0x3014..=0x301F
            | 0x3030
            | 0x303D
            | 0x30A0
            | 0x30FB
            | 0xFE10..=0xFE19
            | 0xFE30..=0xFE52
            | 0xFE54..=0xFE61
            | 0xFE63
            | 0xFE68
            | 0xFE6A..=0xFE6B
            | 0xFF01..=0xFF03
            | 0xFF05..=0xFF0A
            | 0xFF0C..=0xFF0F
            | 0xFF1A..=0xFF1B
            | 0xFF1F..=0xFF20
            | 0xFF3B..=0xFF3D
            | 0xFF3F
            | 0xFF5B
            | 0xFF5D..=0xFF65
            | 0x16FE2
    )
}

/// Default_Ignorable_Code_Point (`DerivedCoreProperties.txt`).
fn default_ignorable(cp: u32) -> bool {
    matches!(
        cp,
        0xAD | 0x34F
            | 0x61C
            | 0x115F..=0x1160
            | 0x17B4..=0x17B5
            | 0x180B..=0x180F
            | 0x200B..=0x200F
            | 0x202A..=0x202E
            | 0x2060..=0x206F
            | 0x3164
            | 0xFE00..=0xFE0F
            | 0xFEFF
            | 0xFFA0
            | 0xFFF0..=0xFFF8
            | 0x1BCA0..=0x1BCA3
            | 0x1D173..=0x1D17A
            | 0xE0000..=0xE0FFF
    )
}

/// The reference engine's discardables inside a white space run: U+00AD and the bidi
/// controls.
fn discardable(cp: u32) -> bool {
    matches!(cp, 0xAD | 0x61C | 0x200E | 0x200F | 0x202A..=0x202E | 0x2066..=0x2069)
}

/// A control character the reference engine hides: Cc but a tab or a line feed.
fn hidden_control(cp: u32) -> bool {
    matches!(cp, 0..=8 | 0x0B..=0x1F | 0x7F..=0x9F)
}

/// Neither drawn nor shaped: white space, a hidden control, or nothing (0
/// past the text of a block).
fn unshaped(cp: Option<u32>) -> bool {
    cp.is_none_or(|c| matches!(c, 0x20 | 0x09 | 0x0A) || hidden_control(c))
}

impl C {
    /// Whether `e`'s language (`lang`) is Chinese or Japanese as the reference engine
    /// tells (`ja` or `zh`, alone or before `-`); `None` without a `lang`:
    /// the user's own language then.
    fn lang_ja_zh(&self, mut e: u16) -> Option<bool> {
        while e != NO {
            if let Some(a) = self.attr(e, b"lang") {
                let v = self.bytes(a.val);
                let two = v.get(..2).is_some_and(|p| {
                    p.eq_ignore_ascii_case(b"ja") || p.eq_ignore_ascii_case(b"zh")
                });
                return Some(two && (v.len() == 2 || v[2] == b'-'));
            }
            e = self.els[e as usize].dparent;
        }
        None
    }

    /// Whether `e`'s paragraph may have its bidi levels resolved: it holds
    /// right-to-left text, or the document sets a `direction` or `dir`
    /// (`st_rtl` is not known yet).
    fn maybe_bidi(&mut self, e: u16) -> bool {
        (0..self.ndecl).any(|d| self.bytes(self.decls[d].prop) == b"direction")
            || (0..self.nel).any(|a| self.attr(a as u16, b"dir").is_some())
            || self.para_bidi(self.para_of(e))
    }

    /// The first character of the static text after element `e` in its
    /// block `block`, `None` past it (or past an atom).
    fn text_after(&self, e: u16, block: u16) -> Option<u32> {
        let mut n = self.pre_next(e);
        while n != NO {
            let el = self.els[n as usize];
            if !el.skip && el.has_text && el.text.n > 0 {
                let mut b = n;
                while b != NO && self.els[b as usize].kind == K_RUN {
                    b = self.els[b as usize].parent;
                }
                let s = el.text.s as usize;
                return (b == block)
                    .then(|| next_cp(fixed::at(&self.mem, s..s + el.text.n as usize)).0);
            }
            n = self.pre_next(n);
        }
        None
    }

    /// Segment breaks the reference browser removes and the control characters it hides,
    /// in static text (see above). Before `text-transform`, as the reference engine.
    pub fn hidden_text(&mut self) {
        let mut block = NO;
        // The last character of the block's text so far.
        let mut prev = None;
        let mut next = self.pre_first();
        while next != NO {
            let e = next;
            next = self.pre_next(next);
            let el = self.els[e as usize];
            if el.skip || !el.has_text || el.text.n == 0 {
                continue;
            }
            let mut b = e;
            while b != NO && self.els[b as usize].kind == K_RUN {
                b = self.els[b as usize].parent;
            }
            if b != block {
                block = b;
                prev = None;
            }
            let (s, end) = (el.text.s as usize, (el.text.s + el.text.n) as usize);
            let t = fixed::at(&self.mem, s..end);
            let any = t.iter().enumerate().any(|(i, &c)| {
                c < 0x20 && c != b'\t'
                    || c == 0x7F
                    || c == 0xC2 && t.get(i + 1).is_some_and(|&d| d < 0xA0)
            });
            let mut last = end - 1;
            while last > s && self.mem[last] & 0xC0 == 0x80 {
                last -= 1;
            }
            let before = prev;
            prev = Some(next_cp(fixed::at(&self.mem, last..end)).0);
            let owner = if el.anon { self.inh_parent(e) } else { e };
            if !any || self.bound_text(owner) || self.bound_text(el.dparent) {
                continue;
            }
            match self.hide(e, owner, block, before) {
                Ok(Some(t)) => self.els[e as usize].text = t,
                Ok(None) => {}
                Err(msg) => self.error(el.pos, msg),
            }
        }
    }

    /// Element `e`'s text rewritten onto `mem` (see `hidden_text`), `None`
    /// when unchanged. `prev`: the block's character before it.
    fn hide(
        &mut self,
        e: u16,
        owner: u16,
        block: u16,
        prev: Option<u32>,
    ) -> Result<Option<Span>, &'static [u8]> {
        let t = self.els[e as usize].text;
        let (s, end) = (t.s as usize, (t.s + t.n) as usize);
        // The text as code points, at most 4 bytes each.
        let cp_at = |m: &[u8], i: usize| next_cp(fixed::at(m, i..end)).0;
        let back = |m: &[u8], mut i: usize| {
            i -= 1;
            while i > s && (*fixed::at(m, i)) & 0xC0 == 0x80 {
                i -= 1;
            }
            i
        };
        let from = self.ml;
        let mut changed = false;
        let mut ws = None;
        let mut i = s;
        while i < end {
            let (cp, used) = next_cp(fixed::at(&self.mem, i..end));
            if matches!(cp, 0x20 | 0x09 | 0x0A) {
                // The run, as the reference engine takes it: white space and the
                // discardables among it, less those at its end.
                let (mut j, mut k, mut nl, mut disc) = (i, i, false, false);
                while j < end {
                    let (c, u) = next_cp(fixed::at(&self.mem, j..end));
                    if matches!(c, 0x20 | 0x09 | 0x0A) {
                        k = j + u;
                        nl |= c == 0x0A;
                    } else if !discardable(c) {
                        break;
                    }
                    j += u;
                }
                disc |= self.mem[i..k].iter().any(|&c| c >= 0x80);
                let mut skip = false;
                if nl && i > s && k < end {
                    let m = &self.mem;
                    let (b0, a0) = (cp_at(m, back(m, i)), cp_at(m, k));
                    skip = b0 == 0x200B || a0 == 0x200B;
                    if !skip {
                        let (mut p, mut b) = (back(m, i), b0);
                        while default_ignorable(b) && p > s {
                            p = back(m, p);
                            b = cp_at(m, p);
                        }
                        let (mut q, mut a) = (k, a0);
                        while default_ignorable(a) && q < end {
                            q += next_cp(fixed::at(m, q..end)).1;
                            if q < end {
                                a = cp_at(m, q);
                            }
                        }
                        skip = break_skip(b) && break_skip(a);
                        if !skip && (ea_punct(b) || ea_punct(a)) {
                            match self.lang_ja_zh(owner) {
                                Some(x) => skip = x,
                                None => {
                                    self.ml = from;
                                    return Err(msg!(b"a segment break beside East Asian punctuation in text without a `lang`: the browser removes it in Chinese or Japanese, the user's language then"));
                                }
                            }
                        }
                    }
                }
                if skip {
                    if ws.is_none() {
                        ws = Some(self.ws_static(e));
                    }
                    match ws {
                        Some(Some(w)) if w & WS_COLLAPSE != WS_NORMAL => skip = false,
                        Some(Some(_)) => {}
                        _ => {
                            self.ml = from;
                            return Err(msg!(b"a segment break the browser removes (between East Asian characters) under `white-space` set under a condition"));
                        }
                    }
                }
                if skip && disc {
                    self.ml = from;
                    return Err(msg!(b"a segment break the browser removes (between East Asian characters) with a soft hyphen or a bidi control beside it"));
                }
                if skip {
                    changed = true;
                } else if !self.copy_mem(i, k) {
                    self.ml = from;
                    return Err(b"too much text");
                }
                i = k;
                continue;
            }
            let mut out = cp;
            if hidden_control(cp) {
                if matches!(cp, 0x0B | 0x0D | 0x1C..=0x1F | 0x85) && self.maybe_bidi(e) {
                    self.ml = from;
                    return Err(msg!(b"a control character separating bidi paragraphs or segments (U+000B, U+000D, U+001C-001F, U+0085) where Prism may resolve its paragraph's bidi levels (right-to-left text, a `direction` or a `dir`): the browser hides it, Prism does not yet"));
                }
                // The drawn characters either side, past other controls.
                let m = &self.mem;
                let mut p = i;
                let mut b = prev;
                while p > s {
                    p = back(m, p);
                    b = Some(cp_at(m, p));
                    if !b.is_some_and(hidden_control) {
                        break;
                    }
                }
                if b.is_some_and(hidden_control) {
                    b = prev;
                }
                let mut q = i + used;
                let mut a = None;
                while q < end {
                    let (c, u) = next_cp(fixed::at(m, q..end));
                    a = Some(c);
                    q += u;
                    if !hidden_control(c) {
                        break;
                    }
                }
                if q >= end && a.is_none_or(hidden_control) {
                    a = self.text_after(e, block);
                }
                if !unshaped(b) && !unshaped(a) {
                    self.ml = from;
                    return Err(msg!(b"a control character between two characters: the browser hides it and shapes the text either side apart, which Prism does not"));
                }
                if matches!(cp, 0x0B..=0x0D | 0x85) {
                    // The reference browser's line breaks about these are its own (an
                    // opportunity after, before after a space, varying
                    // with `white-space`): taken alone in their block, or
                    // U+000C and U+000D beside one collapsible space,
                    // which the session collapses them into as before.
                    let m = &self.mem;
                    let left = if i > s {
                        Some(cp_at(m, back(m, i)))
                    } else {
                        prev
                    };
                    let right = if i + used < end {
                        Some(cp_at(m, i + used))
                    } else {
                        self.text_after(e, block)
                    };
                    let space = |c: Option<u32>| matches!(c, Some(0x20 | 0x09 | 0x0A));
                    let near = |c: Option<u32>| c.is_some_and(hidden_control);
                    if matches!(cp, 0x0C | 0x0D)
                        && space(left) != space(right)
                        && !near(left)
                        && !near(right)
                        && matches!(self.ws_static(e), Some(w) if w & WS_COLLAPSE == WS_NORMAL)
                    {
                        if !self.copy_mem(i, i + used) {
                            self.ml = from;
                            return Err(b"too much text");
                        }
                        i += used;
                        continue;
                    }
                    if left.is_some() || right.is_some() {
                        self.ml = from;
                        return Err(msg!(b"a U+000B, U+000C, U+000D or U+0085 beside text (but U+000C and U+000D beside one collapsible space): the browser hides it with line breaks about it of its own, which Prism does not take"));
                    }
                    // Alone: U+034F U+200B, a line with nothing drawn.
                    if !self.push_mem(&[0xCD, 0x8F]) {
                        self.ml = from;
                        return Err(b"too much text");
                    }
                }
                out = if matches!(cp, 0x0B..=0x0D | 0x85) {
                    0x200B
                } else {
                    0x34F
                };
                changed = true;
            }
            let mut bytes = [0u8; 4];
            let n = utf8(out, &mut bytes);
            if !self.push_mem(fixed::at(&bytes, ..n)) {
                self.ml = from;
                return Err(b"too much text");
            }
            i += used;
        }
        if !changed {
            self.ml = from;
            return Ok(None);
        }
        Ok(Some(Span {
            s: from as u32,
            n: (self.ml - from) as u32,
        }))
    }

    /// Copy `mem[a..b]` onto the end of `mem`.
    fn copy_mem(&mut self, a: usize, b: usize) -> bool {
        // The text is below `ml`; `copy_within` and `split_at_mut` would
        // link formatted panics.
        let Some((lo, hi)) = self.mem.split_at_mut_checked(self.ml) else {
            return false;
        };
        let (Some(src), Some(dst)) = (lo.get(a..b), hi.get_mut(..b - a)) else {
            return false;
        };
        dst.copy_from_slice(src);
        self.ml += b - a;
        true
    }
}
