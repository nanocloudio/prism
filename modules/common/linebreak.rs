//! The Unicode Line Breaking Algorithm (UAX #14), as CSS Text 3 uses it
//! (§5.2, §5.3), and its tailorings for `word-break` and `line-break`.
//!
//! The rules of UAX #14 §6 in order (LB4 to LB31), over a sequence of
//! Line_Break values the caller reads by position (`between`), with the
//! default resolution of LB1 (`linebreak_data.rs`, generated from the UCD;
//! `data::UNICODE` names its
//! version). Untailored (`rules` 0: `line-break: auto|strict`,
//! `word-break: normal`), it follows every case of the UCD's
//! `LineBreakTest.txt`. The tailorings are the reference browser's
//! (ICU4X's line segmenter), measured pair by pair (`R_*`, `loose`).
//!
//! A position whose value is `SKIP` is not there for the algorithm (an
//! inline box's edge, to the line breaker): the boundary between two
//! positions is the boundary between the nearest real ones around it.
//! Looking back and ahead is a scan over the caller's positions, so the
//! algorithm holds no state and allocates nothing.

#[path = "linebreak_data.rs"]
mod data;

pub use data::UNICODE;
use data::*;
// The values themselves are in the character table, with the segmentation
// properties (`char_data.rs`).
use super::super::super::shape::fixed::at;
use super::super::super::shape::segment::{char_entry, chars::CHAR_LB};

/// Whether a line may break at a boundary.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Opportunity {
    None,
    Allowed,
    /// It must (a forced break).
    Forced,
}

/// A position the algorithm does not see.
pub const SKIP: u8 = 0xFF;
/// The values of a space, a preserved tab and a line feed.
pub const SPACE: u8 = SP;
pub const TAB: u8 = BA;
pub const LINE_FEED: u8 = LF;

/// The Line_Break value of `cp`: its class (resolved as LB1 does by
/// default, but CJ, PO_EAW and PR_EAW, which `fold` resolves) and its
/// flags.
pub fn value(cp: u32) -> u8 {
    *at(&CHAR_LB, char_entry(cp))
}

/// Tailorings (`between`'s and `loose`'s `rules`): CJ as ID
/// (`line-break: normal` or `loose`, `word-break: break-all`), AL and NU
/// before a boundary as ID (`break-all`), no break between letters
/// (`keep-all`); `line-break: normal` or `loose`, `loose`, and text in
/// Chinese or Japanese (`lang`).
pub const R_CJ_ID: u8 = 1;
pub const R_BREAK_ALL: u8 = 2;
pub const R_KEEP_ALL: u8 = 4;
pub const R_NORMAL: u8 = 8;
pub const R_LOOSE: u8 = 16;
pub const R_JA_ZH: u8 = 32;
/// UAX #14 untailored after a space (`LineBreakTest`): without it, a
/// boundary after a space is an opportunity whatever follows, as the reference engine's
/// the reference engine makes one after every breakable space (so before
/// `)`, `!`, `,` or `/`, and after `( `), where LB11-LB17 forbid it; and
/// after a hyphen that starts a word, before a letter (LB20a).
pub const R_UAX14: u8 = 64;

/// Class `c` as the rules see it: CJ as NS, or as ID; PO_EAW and PR_EAW
/// as PO and PR.
fn fold(c: u8, cj: u8) -> u8 {
    match c {
        CJ => cj,
        PO_EAW => PO,
        PR_EAW => PR,
        _ => c,
    }
}

/// `line-break: normal` and `loose` (CSS Text 3 §5.3) between `l` and `r`
/// where they decide it, as the reference browser does: before U+301C and U+30A0 in
/// Chinese or Japanese, and, `loose`, before U+2010 and U+2013 after an
/// ideograph (or what `rules` make one); before iteration marks and
/// inseparables (IN); before centred punctuation, PO_EAW and after
/// PR_EAW, but only in Chinese or Japanese (and never elsewhere). Else
/// UAX #14 decides.
pub fn loose(l: u32, r: u32, rules: u8) -> Option<bool> {
    let ja_zh = rules & R_JA_ZH != 0;
    if rules & R_NORMAL == 0 {
        return None;
    }
    if matches!(r, 0x301C | 0x30A0) && ja_zh {
        return Some(true);
    }
    if rules & R_LOOSE == 0 {
        return None;
    }
    let (lc, rc) = (value(l) & CLASS, value(r) & CLASS);
    let l_id = lc == ID || lc == CJ || (rules & R_BREAK_ALL != 0 && matches!(lc, AL | NU));
    if (l_id && matches!(r, 0x2010 | 0x2013))
        || rc == IN
        || matches!(r, 0x3005 | 0x303B | 0x309D | 0x309E | 0x30FD | 0x30FE)
    {
        return Some(true);
    }
    let centred = matches!(
        r,
        0x203C | 0x2047..=0x2049 | 0x30FB | 0xFF01 | 0xFF1A | 0xFF1B
    );
    if centred || matches!(r, 0x301C | 0x30A0 | 0xFF1F | 0xFF65) || rc == PO_EAW || lc == PR_EAW {
        return Some(ja_zh);
    }
    None
}

/// Whether a class takes the combining marks after it (LB9's X).
fn absorbs(c: u8) -> bool {
    !matches!(c, BK | CR | LF | NL | SP | ZW)
}

fn quote(c: u8) -> bool {
    matches!(c, QU | QU_PI | QU_PF)
}

/// AK, U+25CC or AS (LB28a).
fn aksara(c: u8, dotted: bool) -> bool {
    dotted || matches!(c, AK | AS)
}

/// A sequence of values, read through `at`, `n` long, CJ resolved as `cj`.
/// The rules read the few positions around a boundary many times over,
/// and each read is a table search: the last read at each position modulo
/// 8 is kept (`seen`: the position above the value, `u32::MAX` none).
struct Seq<F> {
    n: usize,
    at: F,
    cj: u8,
    seen: [core::cell::Cell<u32>; 8],
}

impl<F: Fn(usize) -> u8> Seq<F> {
    /// The value at `i`, read once while it stays kept.
    fn at(&self, i: usize) -> u8 {
        let e = &self.seen[i & 7];
        let k = e.get();
        if k >> 8 == i as u32 {
            return k as u8;
        }
        let v = (self.at)(i);
        e.set((i as u32) << 8 | v as u32);
        v
    }

    fn class(&self, i: usize) -> u8 {
        fold(self.at(i) & CLASS, self.cj)
    }

    /// The real position before `i`.
    fn prev(&self, i: usize) -> Option<usize> {
        let mut j = i;
        while j > 0 {
            j -= 1;
            if self.at(j) != SKIP {
                return Some(j);
            }
        }
        None
    }

    /// The real position at or after `i`.
    fn real_from(&self, mut i: usize) -> Option<usize> {
        while i < self.n {
            if self.at(i) != SKIP {
                return Some(i);
            }
            i += 1;
        }
        None
    }

    /// The first position of the unit `i` is in (LB9: a character and the
    /// combining marks and joiners after it).
    fn base(&self, i: usize) -> usize {
        let mut j = i;
        loop {
            if !matches!(self.class(j), CM | ZWJ) {
                return j;
            }
            match self.prev(j) {
                Some(k) if absorbs(self.class(k)) => j = k,
                _ => return j,
            }
        }
    }

    /// The value of the unit `i` is in: its base's, or AL's for a mark with
    /// no base (LB10).
    fn unit(&self, i: usize) -> u8 {
        let v = self.at(self.base(i));
        if matches!(v & CLASS, CM | ZWJ) {
            AL
        } else {
            v
        }
    }

    /// The last position of the unit before `i`'s.
    fn before(&self, i: usize) -> Option<usize> {
        self.prev(self.base(i))
    }

    /// The first position of the unit after `i`'s.
    fn after(&self, i: usize) -> Option<usize> {
        let glue = absorbs(self.class(i));
        let mut k = self.real_from(i + 1)?;
        while glue && matches!(self.class(k), CM | ZWJ) {
            k = self.real_from(k + 1)?;
        }
        Some(k)
    }

    /// The class of the unit `i` is in, U+25CC as AL.
    fn c(&self, i: usize) -> u8 {
        let c = fold(self.unit(i) & CLASS, self.cj);
        if c == DOTTED {
            AL
        } else {
            c
        }
    }

    /// From `i`, back over spaces: the unit before them.
    fn over_spaces(&self, i: usize) -> Option<usize> {
        let mut j = i;
        while self.c(j) == SP {
            j = self.before(j)?;
        }
        Some(j)
    }
}

/// The opportunity at the boundary before position `i` of a sequence `n`
/// long whose values (`value`, or `SKIP`) `at` reads: between the last real
/// position before `i` and the first at or after it. `None` where either
/// is missing (LB2; LB3 is the caller's, at the end). Tailored by `rules`
/// (`R_*`). Not inlined: the line breaker asks it from two places.
#[inline(never)]
pub fn between(n: usize, at: impl Fn(usize) -> u8, i: usize, rules: u8) -> Opportunity {
    use Opportunity::{Allowed, Forced, None as No};
    let s = Seq {
        n,
        at,
        cj: if rules & R_CJ_ID != 0 { ID } else { NS },
        seen: [const { core::cell::Cell::new(u32::MAX) }; 8],
    };
    let Some(b) = s.real_from(i) else { return No };
    let Some(a) = s.prev(b) else { return No };
    let (ra, rb) = (s.class(a), s.class(b));
    // LB4, LB5: hard line breaks.
    match ra {
        BK | LF | NL => return Forced,
        CR => return if rb == LF { No } else { Forced },
        _ => {}
    }
    // LB6, LB7.
    if matches!(rb, BK | CR | LF | NL | SP | ZW) {
        return No;
    }
    // LB8: ZW SP* ÷
    let mut j = a;
    while s.class(j) == SP {
        match s.prev(j) {
            Some(k) => j = k,
            None => break,
        }
    }
    if s.class(j) == ZW {
        return Allowed;
    }
    // LB8a, LB9.
    if ra == ZWJ || (matches!(rb, CM | ZWJ) && absorbs(ra)) {
        return No;
    }
    // From here on a unit is a character and its marks (LB9), and a mark
    // with no base is AL (LB10).
    let (va, vb) = (s.unit(a), s.unit(b));
    let (ad, bd) = (va & CLASS == DOTTED, vb & CLASS == DOTTED);
    let (mut ca, cb) = (s.c(a), s.c(b));
    // `keep-all`: no break between letters (CJ among them, and a hyphen
    // but after a Latin letter or digit, as the reference browser).
    let letter_unit = |v: u8| {
        matches!(
            v & CLASS,
            AL | DOTTED | ID | NU | HY | H2 | H3 | JL | JV | JT | CJ
        )
    };
    let latin_hy = ca == HY && matches!(s.before(a).map(|k| s.c(k)), Some(AL | HL | NU));
    if rules & R_KEEP_ALL != 0 && letter_unit(va) && letter_unit(vb) && !latin_hy {
        return No;
    }
    // `break-all`: a letter or digit before the boundary is an ideograph
    // (the reference browser: not after it, so IS × AL, CP × AL and PO × NU hold).
    if rules & R_BREAK_ALL != 0 && matches!(ca, AL | NU) {
        ca = ID;
    }
    let (ea, eb) = (va & EA != 0, vb & EA != 0);
    let ea_at = |k: Option<usize>| k.is_some_and(|k| s.unit(k) & EA != 0);
    let class_at = |k: Option<usize>| k.map(|k| s.c(k));
    // The reference engine: after a space, whatever follows (`R_UAX14`).
    if ca == SP && rules & R_UAX14 == 0 {
        return Allowed;
    }
    // LB11, LB12, LB12a.
    if cb == WJ || ca == WJ || ca == GL || (cb == GL && !matches!(ca, SP | HY | HH)) {
        return No;
    }
    // LB13.
    if matches!(cb, CL | CP | EX | SY) {
        return No;
    }
    let past_spaces = s.over_spaces(a);
    let before_spaces = class_at(past_spaces);
    // LB14: OP SP* ×
    if before_spaces == Some(OP) {
        return No;
    }
    // LB15a: (sot | BK | CR | LF | NL | OP | QU | GL | SP | ZW) [\p{Pi}&QU] SP* ×
    if before_spaces == Some(QU_PI) {
        match class_at(past_spaces.and_then(|q| s.before(q))) {
            None => return No,
            Some(c) if quote(c) || matches!(c, BK | CR | LF | NL | OP | GL | SP | ZW) => return No,
            _ => {}
        }
    }
    // LB15b: × [\p{Pf}&QU] ( SP | GL | WJ | CL | QU | CP | EX | IS | SY | BK
    // | CR | LF | NL | ZW | eot )
    if cb == QU_PF {
        match class_at(s.after(b)) {
            None => return No,
            Some(c)
                if quote(c)
                    || matches!(
                        c,
                        SP | GL | WJ | CL | CP | EX | IS | SY | BK | CR | LF | NL | ZW
                    ) =>
            {
                return No
            }
            _ => {}
        }
    }
    // LB15c, LB15d.
    if cb == IS {
        if ca == SP && class_at(s.after(b)) == Some(NU) {
            return Allowed;
        }
        return No;
    }
    // LB16, LB17.
    if (matches!(before_spaces, Some(CL | CP)) && cb == NS)
        || (before_spaces == Some(B2) && cb == B2)
    {
        return No;
    }
    // LB18.
    if ca == SP {
        return Allowed;
    }
    // LB19.
    if matches!(cb, QU | QU_PF) || matches!(ca, QU | QU_PI) {
        return No;
    }
    // LB19a: unless surrounded by East Asian characters.
    if quote(cb) && (!ea || !ea_at(s.after(b))) {
        return No;
    }
    if quote(ca) && (!eb || !ea_at(s.before(a))) {
        return No;
    }
    // LB20.
    if ca == CB || cb == CB {
        return Allowed;
    }
    if matches!(ca, HY | HH) {
        let pre = class_at(s.before(a));
        // LB20a: (sot | BK | CR | LF | NL | SP | ZW | CB | GL) (HY | HH) ×
        // (AL | HL); not in the reference engine, which breaks after such a hyphen
        // (`R_UAX14`).
        if rules & R_UAX14 != 0
            && matches!(cb, AL | HL)
            && matches!(pre, None | Some(BK | CR | LF | NL | SP | ZW | CB | GL))
        {
            return No;
        }
        // LB21a: HL (HY | HH) × [^HL]
        if pre == Some(HL) && cb != HL {
            return No;
        }
    }
    // LB21, LB21b, LB22.
    if matches!(cb, BA | HH | HY | NS | IN) || ca == BB || (ca == SY && cb == HL) {
        return No;
    }
    let letter = |c: u8| matches!(c, AL | HL);
    // LB23, LB23a, LB24.
    if (letter(ca) && cb == NU)
        || (ca == NU && letter(cb))
        || (ca == PR && matches!(cb, ID | EB | EM))
        || (matches!(ca, ID | EB | EM) && cb == PO)
        || (matches!(ca, PR | PO) && letter(cb))
        || (letter(ca) && matches!(cb, PR | PO))
    {
        return No;
    }
    // LB25: numbers.
    let number_before = |mut k: usize| -> bool {
        // NU (SY | IS)* ending at `k`.
        loop {
            match if k == a { ca } else { s.c(k) } {
                NU => return true,
                SY | IS => match s.before(k) {
                    Some(p) => k = p,
                    None => return false,
                },
                _ => return false,
            }
        }
    };
    if matches!(cb, PO | PR) {
        let k = if matches!(ca, CL | CP) {
            s.before(a)
        } else {
            Some(a)
        };
        if k.is_some_and(number_before) {
            return No;
        }
    }
    if matches!(ca, PO | PR) {
        let next = s.after(b);
        if cb == NU
            || (cb == OP
                && match class_at(next) {
                    Some(NU) => true,
                    Some(IS) => class_at(next.and_then(|k| s.after(k))) == Some(NU),
                    _ => false,
                })
        {
            return No;
        }
    }
    if cb == NU && (matches!(ca, HY | IS) || number_before(a)) {
        return No;
    }
    // LB26, LB27: Korean syllable blocks.
    let jamo = |c: u8| matches!(c, JL | JV | JT | H2 | H3);
    if (ca == JL && matches!(cb, JL | JV | H2 | H3))
        || (matches!(ca, JV | H2) && matches!(cb, JV | JT))
        || (matches!(ca, JT | H3) && cb == JT)
        || (jamo(ca) && cb == PO)
        || (ca == PR && jamo(cb))
    {
        return No;
    }
    // LB28.
    if letter(ca) && letter(cb) {
        return No;
    }
    // LB28a: Brahmic orthographic syllables.
    if (ca == AP && aksara(cb, bd))
        || (aksara(ca, ad) && matches!(cb, VF | VI))
        || (ca == VI
            && (cb == AK || bd)
            && s.before(a).is_some_and(|k| {
                let v = s.unit(k) & CLASS;
                aksara(v, v == DOTTED)
            }))
        || (aksara(ca, ad) && aksara(cb, bd) && class_at(s.after(b)) == Some(VF))
    {
        return No;
    }
    // LB29, LB30.
    if (ca == IS && letter(cb))
        || (matches!(ca, AL | HL | NU) && cb == OP && !eb)
        || (ca == CP && !ea && matches!(cb, AL | HL | NU))
    {
        return No;
    }
    // LB30a: regional indicators pair.
    if ca == RI && cb == RI {
        let mut odd = true;
        let mut k = a;
        while let Some(p) = s.before(k) {
            if s.c(p) != RI {
                break;
            }
            odd = !odd;
            k = p;
        }
        if odd {
            return No;
        }
    }
    // LB30b.
    if cb == EM && (ca == EB || va & EPCN != 0) {
        return No;
    }
    // LB31.
    Allowed
}
