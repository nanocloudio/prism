//! Unicode text segmentation (UAX #29): extended grapheme cluster and word
//! boundaries.
//!
//! The rules of UAX #29 §3.1.1 (GB3 to GB999) and §4.1.1 (WB3 to WB999)
//! in order, over a sequence of code points the caller reads by position,
//! with the property values of `segment_data.rs` (generated from the UCD;
//! `data::UNICODE` names its version).
//! Looking back and ahead is a scan, so nothing is held or allocated.
//! Both follow the UCD's `GraphemeBreakTest` and `WordBreakTest`.
//!
//! Grapheme clusters choose the face an emoji is drawn from (`inline.rs`,
//! and the compiler's check of static text): a cluster is drawn from one
//! face, and a presentation selector in it (`requested`) decides whether a
//! colour face or a text face is wanted. Its default presentation
//! (`presentation`, UTS #51 with the emoji properties of `emoji-data.txt`)
//! is what a fully-qualified sequence must have.
//! Both follow `emoji-test.txt`:
//! every sequence there is one cluster, and each fully-qualified one (and
//! each component) presents as emoji. Word boundaries are exposed for a
//! caret and editing; nothing uses them yet.

#[path = "char_data.rs"]
pub mod chars;
#[path = "segment_data.rs"]
pub mod data;

use super::fixed::Slice;
use chars::*;
pub use data::UNICODE;
use data::*;

/// The row of a range table (`segment_data.rs`) that holds `cp`.
fn lookup(bmp_start: &[u16], bmp_value: &[u8], sup: &[u32], cp: u32) -> u8 {
    if cp < 0x10000 {
        let i = bmp_start.partition_point(|&s| s as u32 <= cp);
        bmp_value[i.saturating_sub(1)]
    } else {
        let i = sup.partition_point(|&r| r >> 8 <= cp);
        (sup[i.saturating_sub(1)] & 0xFF) as u8
    }
}

/// `cp`'s entry in the character table's palette (`char_data.rs`): its
/// Line_Break, Grapheme_Cluster_Break and emoji values are `CHAR_LB`,
/// `CHAR_GCB` and `CHAR_EMOJI` there. The rows of `cp`'s block (256 code
/// points in the BMP, a plane past it) are searched for the last that
/// starts at or below it: a block's first row starts at its first code
/// point, or the row before it holds those below.
pub fn char_entry(cp: u32) -> usize {
    // Past U+10FFFF, as the last code point (one row holds both).
    let cp = cp.min(0x10_FFFF);
    if cp < 0x1_0000 {
        let b = (cp >> 8) as usize;
        let blocks = Slice(&CHAR_BLOCKS);
        let lo = blocks[b] as usize;
        let rows = Slice(&CHAR_LOW).at(lo..blocks[b + 1] as usize);
        Slice(&CHAR_ROW)[lo + rows.partition_point(|&l| l as u32 <= cp & 0xFF) - 1] as usize
    } else {
        let p = (cp >> 16) as usize;
        let planes = Slice(&CHAR_PLANES);
        let lo = planes[p] as usize;
        let rows = Slice(&CHAR_SUP_LOW).at(lo..planes[p + 1] as usize);
        Slice(&CHAR_SUP_ROW)[lo + rows.partition_point(|&l| l as u32 <= cp & 0xFFFF) - 1] as usize
    }
}

/// `cp`'s Grapheme_Cluster_Break (low four bits), Indic_Conjunct_Break
/// (bits 4 and 5) and Extended_Pictographic (`EXT_PICT`).
pub fn grapheme_value(cp: u32) -> u8 {
    Slice(&CHAR_GCB)[char_entry(cp)]
}

/// `cp`'s Word_Break (low five bits) and Extended_Pictographic.
pub fn word_value(cp: u32) -> u8 {
    lookup(&WB_BMP_START, &WB_BMP_VALUE, &WB_SUP, cp)
}

/// `cp`'s emoji properties (UTS #51): `EMOJI`, `EMOJI_PRESENTATION` and
/// `EMOJI_MODIFIER` bits.
pub fn emoji_value(cp: u32) -> u8 {
    Slice(&CHAR_EMOJI)[char_entry(cp)]
}

/// How a grapheme cluster asks to be drawn (UTS #51 §4): from a colour
/// face (`Emoji`), from a text face (`Text`), or from whichever face of
/// the font has it first (`Any`: not an emoji character).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Presentation {
    Any,
    Text,
    Emoji,
}

/// U+FE0E VARIATION SELECTOR-15 (text) and U+FE0F VARIATION SELECTOR-16
/// (emoji). U+200D ZERO WIDTH JOINER is written as its code point.
pub const VS15: u32 = 0xFE0E;
pub const VS16: u32 = 0xFE0F;

/// The presentation of one grapheme cluster, the `n` code points `at`
/// reads (UTS #51 ED-8 to ED-17, as a browser picks a face for it):
///
/// - a cluster that does not start with an emoji character: `Any`;
/// - a presentation selector right after the first code point decides:
///   VS15 text (ED-8a), VS16 emoji (ED-9a);
/// - else an `Emoji_Presentation` character is emoji by default (ED-6),
///   and so is an emoji modifier sequence (ED-13), a tag sequence (ED-14a)
///   and a ZWJ sequence (ED-16): each names one emoji;
/// - else text, the default of an emoji character without
///   `Emoji_Presentation` (ED-7), a keycap without VS16 among them.
pub fn presentation(n: usize, at: impl Fn(usize) -> u32) -> Presentation {
    if n == 0 || emoji_value(at(0)) & EMOJI == 0 {
        return Presentation::Any;
    }
    if n > 1 {
        match at(1) {
            VS15 => return Presentation::Text,
            VS16 => return Presentation::Emoji,
            _ => {}
        }
    }
    if emoji_value(at(0)) & EMOJI_PRESENTATION != 0 {
        return Presentation::Emoji;
    }
    for k in 1..n {
        let c = at(k);
        if c == 0x200D || (0xE0020..=0xE007F).contains(&c) || emoji_value(c) & EMOJI_MODIFIER != 0 {
            return Presentation::Emoji;
        }
    }
    Presentation::Text
}

/// The presentation a grapheme cluster asks of font matching, the `n`
/// code points `at` reads: only an explicit request picks a face by colour
/// among a font's faces, as the reference browser picks one: after an emoji
/// character, VS16 asks for colour and VS15 for text (the reference browser,
/// measured with its fonts), and so does an emoji
/// modifier or a tag character for colour (the reference engine's font matching takes
/// them as VS16). Otherwise the first face of the font that has the
/// character draws it, whatever its default presentation (`presentation`).
pub fn requested(n: usize, at: impl Fn(usize) -> u32) -> Presentation {
    if n < 2 || emoji_value(at(0)) & EMOJI == 0 {
        return Presentation::Any;
    }
    match at(1) {
        VS15 => Presentation::Text,
        VS16 | 0xE0020..=0xE007F => Presentation::Emoji,
        c if emoji_value(c) & EMOJI_MODIFIER != 0 => Presentation::Emoji,
        _ => Presentation::Any,
    }
}

/// Whether `cp` draws nothing of its own in an emoji cluster: a variation
/// selector, the zero width joiner, or a tag character (Unicode's
/// Default_Ignorable_Code_Point among these). A shaper hides it, as
/// HarfBuzz does, once a ligature has not taken it.
pub fn emoji_ignorable(cp: u32) -> bool {
    matches!(cp, 0x200D | 0xFE00..=0xFE0F | 0xE0001 | 0xE0020..=0xE007F | 0xE0100..=0xE01EF)
}

fn gcb(v: u8) -> u8 {
    v & 0x0F
}

fn incb(v: u8) -> u8 {
    v >> 4 & 0x03
}

/// Whether an extended grapheme cluster boundary lies before position `i`
/// (0 < `i` < `n`) of the code points `at` reads. The ends of the text are
/// boundaries (GB1, GB2), the caller's. Not inlined: the line breaker
/// asks it from three places.
#[inline(never)]
pub fn grapheme_break(n: usize, at: impl Fn(usize) -> u32, i: usize) -> bool {
    if i == 0 || i >= n {
        return i != 0 || n == 0;
    }
    let g = |k: usize| grapheme_value(at(k));
    let (va, vb) = (g(i - 1), g(i));
    let (a, b) = (gcb(va), gcb(vb));
    // GB3, GB4, GB5.
    if a == G_CR && b == G_LF {
        return false;
    }
    if matches!(a, G_CONTROL | G_CR | G_LF) || matches!(b, G_CONTROL | G_CR | G_LF) {
        return true;
    }
    // GB6, GB7, GB8.
    if (a == G_L && matches!(b, G_L | G_V | G_LV | G_LVT))
        || (matches!(a, G_LV | G_V) && matches!(b, G_V | G_T))
        || (matches!(a, G_LVT | G_T) && b == G_T)
    {
        return false;
    }
    // GB9, GB9a, GB9b.
    if matches!(b, G_EXTEND | G_ZWJ | G_SPACINGMARK) || a == G_PREPEND {
        return false;
    }
    // GB9c: \p{InCB=Linker} \p{InCB=Extend}* × \p{InCB=Consonant}
    if incb(vb) == INCB_CONSONANT {
        let mut k = i - 1;
        loop {
            match incb(g(k)) {
                INCB_LINKER => return false,
                INCB_EXTEND if k > 0 => k -= 1,
                _ => break,
            }
        }
    }
    // GB11: \p{Extended_Pictographic} Extend* ZWJ × \p{Extended_Pictographic}
    if a == G_ZWJ && vb & EXT_PICT != 0 {
        let mut k = i - 1;
        while k > 0 {
            k -= 1;
            let v = g(k);
            if v & EXT_PICT != 0 {
                return false;
            }
            if gcb(v) != G_EXTEND {
                break;
            }
        }
    }
    // GB12, GB13: regional indicators pair.
    if a == G_REGIONAL_INDICATOR && b == G_REGIONAL_INDICATOR {
        let mut k = i - 1;
        let mut odd = true;
        while k > 0 && gcb(g(k - 1)) == G_REGIONAL_INDICATOR {
            odd = !odd;
            k -= 1;
        }
        return !odd;
    }
    // GB999.
    true
}

fn wb(v: u8) -> u8 {
    v & 0x1F
}

/// Word_Break values WB4 makes part of what precedes them.
fn ignorable(w: u8) -> bool {
    matches!(w, W_EXTEND | W_FORMAT | W_ZWJ)
}

/// The code points `at` reads, `n` long, by their Word_Break values.
struct Words<F> {
    n: usize,
    at: F,
}

impl<F: Fn(usize) -> u32> Words<F> {
    fn v(&self, k: usize) -> u8 {
        word_value((self.at)(k))
    }

    fn w(&self, k: usize) -> u8 {
        wb(self.v(k))
    }

    /// The first position of the unit `k` is in (WB4: a character and the
    /// Extend, Format and ZWJ after it, unless it is a newline).
    fn base(&self, k: usize) -> usize {
        let mut j = k;
        while j > 0 && ignorable(self.w(j)) && !matches!(self.w(j - 1), W_CR | W_LF | W_NEWLINE) {
            j -= 1;
        }
        j
    }

    /// The Word_Break value of the unit before `k`'s.
    fn before(&self, k: usize) -> Option<u8> {
        let j = self.base(k);
        (j > 0).then(|| self.w(self.base(j - 1)))
    }

    /// The Word_Break value of the unit after `k`'s (`k` a unit's base).
    fn after(&self, k: usize) -> Option<u8> {
        let mut j = k + 1;
        while j < self.n && ignorable(self.w(j)) {
            j += 1;
        }
        (j < self.n).then(|| self.w(j))
    }
}

/// Whether a word boundary lies before position `i` (0 < `i` < `n`) of the
/// code points `at` reads. The ends of the text are boundaries (WB1, WB2),
/// the caller's.
pub fn word_break(n: usize, at: impl Fn(usize) -> u32, i: usize) -> bool {
    if i == 0 || i >= n {
        return i != 0 || n == 0;
    }
    let s = Words { n, at };
    let (ra, vb) = (s.w(i - 1), s.v(i));
    let rb = wb(vb);
    // WB3, WB3a, WB3b.
    if ra == W_CR && rb == W_LF {
        return false;
    }
    if matches!(ra, W_NEWLINE | W_CR | W_LF) || matches!(rb, W_NEWLINE | W_CR | W_LF) {
        return true;
    }
    // WB3c, WB3d.
    if (ra == W_ZWJ && vb & EXT_PICT != 0) || (ra == W_WSEGSPACE && rb == W_WSEGSPACE) {
        return false;
    }
    // WB4.
    if ignorable(rb) {
        return false;
    }
    let a = s.w(s.base(i - 1));
    let b = rb;
    let ah = |w: u8| matches!(w, W_ALETTER | W_HEBREW_LETTER);
    let mid_letter = |w: u8| matches!(w, W_MIDLETTER | W_MIDNUMLET | W_SINGLE_QUOTE);
    let mid_num = |w: u8| matches!(w, W_MIDNUM | W_MIDNUMLET | W_SINGLE_QUOTE);
    let next = || s.after(i);
    let prev = || s.before(i - 1);
    // WB5, WB6, WB7.
    if ah(a) && ah(b) {
        return false;
    }
    if ah(a) && mid_letter(b) && next().is_some_and(ah) {
        return false;
    }
    if mid_letter(a) && ah(b) && prev().is_some_and(ah) {
        return false;
    }
    // WB7a, WB7b, WB7c.
    if a == W_HEBREW_LETTER
        && (b == W_SINGLE_QUOTE || (b == W_DOUBLE_QUOTE && next() == Some(W_HEBREW_LETTER)))
    {
        return false;
    }
    if a == W_DOUBLE_QUOTE && b == W_HEBREW_LETTER && prev() == Some(W_HEBREW_LETTER) {
        return false;
    }
    // WB8, WB9, WB10.
    if ((a == W_NUMERIC || ah(a)) && b == W_NUMERIC) || (a == W_NUMERIC && ah(b)) {
        return false;
    }
    // WB11, WB12.
    if (mid_num(a) && b == W_NUMERIC && prev() == Some(W_NUMERIC))
        || (a == W_NUMERIC && mid_num(b) && next() == Some(W_NUMERIC))
    {
        return false;
    }
    // WB13, WB13a, WB13b.
    if (a == W_KATAKANA && b == W_KATAKANA)
        || (matches!(
            a,
            W_ALETTER | W_HEBREW_LETTER | W_NUMERIC | W_KATAKANA | W_EXTENDNUMLET
        ) && b == W_EXTENDNUMLET)
        || (a == W_EXTENDNUMLET && (ah(b) || matches!(b, W_NUMERIC | W_KATAKANA)))
    {
        return false;
    }
    // WB15, WB16: regional indicators pair.
    if a == W_REGIONAL_INDICATOR && b == W_REGIONAL_INDICATOR {
        let mut odd = true;
        let mut k = s.base(i - 1);
        while k > 0 {
            let p = s.base(k - 1);
            if s.w(p) != W_REGIONAL_INDICATOR {
                break;
            }
            odd = !odd;
            k = p;
        }
        return !odd;
    }
    // WB999.
    true
}
