//! The Unicode Bidirectional Algorithm (UAX #9, Unicode 18.0.0): the
//! embedding levels of a paragraph's characters and the visual order of a
//! line.
//!
//! `resolve` applies rules P2-P3 (or takes the paragraph level given),
//! X1-X10 with isolates, W1-W7, N0 (bracket pairs, BD16, canonical
//! equivalents of U+2329/U+232A), N1-N2 and I1-I2 to one paragraph, over
//! Bidi_Class values the caller reads (the character table's `CHAR_BIDI`,
//! `shape::bidi_class`, or the classes themselves as `BidiTest.txt` gives
//! them); `line_end` applies L1 to a line, `reorder` L2. Nothing is
//! allocated: the caller lends the scratch, a few bytes a character
//! (`Scratch`). It follows the UCD's `BidiTest.txt` and
//! `BidiCharacterTest.txt`.
//!
//! Bidi_Paired_Bracket(_Type) and the characters with a
//! Bidi_Mirroring_Glyph are generated from
//! the UCD (`bidi_data.rs`).

#[path = "bidi_data.rs"]
pub mod data;
pub use data::*;

use core::cell::Cell;

use super::fixed::{Slice, SliceMut};

/// The level of a character X9 removes (embedding and override controls,
/// boundary neutrals): it has none, and no place in the visual order.
/// (Past the deepest level, 126: a document's level byte keeps its top bit
/// for a mark, `document::LEVEL_NONE`.)
pub const NO_LEVEL: u8 = 0x7F;
/// The deepest explicit embedding level (BD2).
const MAX_DEPTH: u8 = 125;
/// The bracket pairs one isolating run sequence may hold open (BD16).
const MAX_OPEN: usize = 63;
const NONE: u16 = u16::MAX;
/// The first entry of an isolating run sequence in `Scratch::seq`.
const FIRST: u16 = 0x8000;
const INDEX: u16 = 0x7FFF;

/// A paired bracket: none, an opening or a closing one.
pub const BRACKET_NONE: u8 = 0;
pub const BRACKET_OPENS: u8 = 1;
pub const BRACKET_CLOSES: u8 = 2;

/// What `resolve` works in, a slot a character each (at most 32,767).
pub struct Scratch<'a> {
    /// The classes as they resolve.
    pub cls: &'a mut [u8],
    /// The isolating run sequences, then the bracket pairs.
    pub seq: &'a mut [u16],
    /// Matching isolate initiators and PDIs, then bracket pairs.
    pub link: &'a mut [u16],
}

#[inline]
fn removed(c: u8) -> bool {
    matches!(c, BN | LRE | RLE | LRO | RLO | PDF)
}

#[inline]
fn initiator(c: u8) -> bool {
    matches!(c, LRI | RLI | FSI)
}

/// The paired bracket `cp` is, and the key two brackets of a pair share
/// (the opening bracket, U+2329 and U+232A taken as their canonical
/// equivalents U+3008 and U+3009).
pub fn bracket(cp: u32) -> (u8, u16) {
    let canon = |c: u16| match c {
        0x2329 => 0x3008,
        c => c,
    };
    if cp > 0xFFFF {
        return (BRACKET_NONE, 0);
    }
    let c = cp as u16;
    if BRACKET_OPEN.binary_search(&c).is_ok() {
        return (BRACKET_OPENS, canon(c));
    }
    match BRACKET_CLOSE.iter().position(|&x| x == c) {
        Some(k) => (BRACKET_CLOSES, canon(BRACKET_OPEN[k])),
        None => (BRACKET_NONE, 0),
    }
}

/// Whether `cp` has a Bidi_Mirroring_Glyph (rule L4 draws its mirror
/// image at an odd level).
pub fn mirrored(cp: u32) -> bool {
    let k = MIRRORED.partition_point(|&r| r >> 8 <= cp);
    k > 0 && cp - (MIRRORED[k - 1] >> 8) <= MIRRORED[k - 1] & 0xFF
}

/// The mirror pairs the layout session draws besides the paired brackets:
/// the commonest mirrored characters of text (the compiler refuses the
/// other mirrored characters in right-to-left text).
const MIRROR_FEW: [[u16; 2]; 4] = [
    [0x3C, 0x3E],
    [0xAB, 0xBB],
    [0x2039, 0x203A],
    [0x2264, 0x2265],
];

/// `cp`'s Bidi_Mirroring_Glyph when `cp` is a paired bracket or one of
/// [`MIRROR_FEW`] (paired brackets mirror to each other).
pub fn mirror_few(cp: u32) -> Option<u32> {
    if cp > 0xFFFF {
        return None;
    }
    let c = cp as u16;
    if let Ok(k) = BRACKET_OPEN.binary_search(&c) {
        return Some(*super::fixed::at(&BRACKET_CLOSE, k) as u32);
    }
    if let Some(k) = BRACKET_CLOSE.iter().position(|&x| x == c) {
        return Some(BRACKET_OPEN[k] as u32);
    }
    MIRROR_FEW
        .iter()
        .find(|m| m[0] == c || m[1] == c)
        .map(|m| (m[0] ^ m[1] ^ c) as u32)
}

/// The direction of the first strong character of `orig[from..to]`,
/// skipping isolates (P2): 0 for L, 1 for R or AL.
fn first_strong(orig: &[u8], link: &[u16], from: usize, to: usize) -> Option<u8> {
    let (orig, link) = (Slice(orig), Slice(link));
    let mut i = from;
    while i < to {
        match orig[i] {
            L => return Some(0),
            R | AL => return Some(1),
            B => return None,
            c if initiator(c) => {
                if link[i] == NONE {
                    return None;
                }
                i = link[i] as usize;
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// Resolve one paragraph: `orig` its characters' Bidi_Class values (B, if
/// any, last), `bracket(i)` character `i`'s paired bracket (`bracket`;
/// `BRACKET_NONE` for each when there are none), `dir` the paragraph
/// direction (`None`: P2-P3, left to right with no strong character).
/// Fills `levels` (`NO_LEVEL` where X9 removes the character) and returns
/// the paragraph level. L1 is `line_end`'s, per line.
pub fn resolve(
    orig: &[u8],
    bracket: impl Fn(usize) -> (u8, u16),
    dir: Option<u8>,
    levels: &mut [u8],
    s: &mut Scratch,
) -> u8 {
    resolve_in::<true>(orig, bracket, dir, levels, s)
}

/// [`resolve`] for a paragraph with no explicit embedding, override or
/// isolate characters (Bidi_Class LRE, RLE, LRO, RLO, PDF, LRI, RLI, FSI or
/// PDI; the caller has refused them): one isolating run sequence at the
/// paragraph level, without the code of X1-X10. The compiler's
/// (`prism_compile/levels.rs`), where it is the same as `resolve`.
pub fn resolve_implicit(
    orig: &[u8],
    bracket: impl Fn(usize) -> (u8, u16),
    dir: Option<u8>,
    levels: &mut [u8],
    s: &mut Scratch,
) -> u8 {
    resolve_in::<false>(orig, bracket, dir, levels, s)
}

fn resolve_in<const EXPLICIT: bool>(
    orig: &[u8],
    bracket: impl Fn(usize) -> (u8, u16),
    dir: Option<u8>,
    levels: &mut [u8],
    s: &mut Scratch,
) -> u8 {
    let n = orig.len().min(INDEX as usize);
    let (orig, mut levels) = (Slice(orig), SliceMut(levels));
    let (mut cls, mut seq, mut link) = (
        SliceMut(&mut *s.cls),
        SliceMut(&mut *s.seq),
        SliceMut(&mut *s.link),
    );
    // BD9: each isolate initiator's matching PDI and back, stacked
    // through `link` itself.
    let mut top = NONE;
    for i in 0..n {
        link[i] = NONE;
        if !EXPLICIT {
            continue;
        }
        match orig[i] {
            c if initiator(c) => {
                link[i] = top;
                top = i as u16;
            }
            PDI if top != NONE => {
                let t = top as usize;
                top = link[t];
                link[t] = i as u16;
                link[i] = t as u16;
            }
            _ => {}
        }
    }
    while top != NONE {
        let t = top as usize;
        top = link[t];
        link[t] = NONE;
    }
    let para = match dir {
        Some(d) => d & 1,
        None => first_strong(&orig, &link, 0, n).unwrap_or(0),
    };
    let m = if EXPLICIT {
        explicit(&orig, para, &mut levels, &mut cls, &mut seq, &link, n)
    } else {
        // Every character at the paragraph level, in one sequence.
        let mut m = 0;
        for i in 0..n {
            cls[i] = orig[i];
            levels[i] = para;
            if !removed(orig[i]) {
                seq[m] = i as u16 | if m == 0 { FIRST } else { 0 };
                m += 1;
            }
        }
        m
    };

    // `link` now holds bracket pairs, by place in `seq`.
    let mut a = 0;
    while a < m {
        let mut b = a + 1;
        while b < m && seq[b] & FIRST == 0 {
            b += 1;
        }
        run_sequence(
            &orig,
            &bracket,
            para,
            &mut levels,
            &mut cls,
            &seq[a..b],
            &mut link[a..b],
            n,
        );
        a = b;
    }
    // I1-I2, once every sequence has its classes (a sequence's sos and
    // eos are of the embedding levels).
    for i in 0..n {
        levels[i] = if removed(orig[i]) {
            NO_LEVEL
        } else {
            levels[i]
                + match (levels[i] & 1, cls[i]) {
                    (0, R) => 1,
                    (0, AN | EN) => 2,
                    (1, L | EN | AN) => 1,
                    _ => 0,
                }
        };
    }
    para
}

/// X1-X10: the embedding levels and classes of explicit embeddings,
/// overrides and isolates, and the isolating run sequences in `seq`, how
/// many entries.
fn explicit(
    orig: &[u8],
    para: u8,
    levels: &mut [u8],
    cls: &mut [u8],
    seq: &mut [u16],
    link: &[u16],
    n: usize,
) -> usize {
    let (orig, mut levels, mut cls) = (Slice(orig), SliceMut(levels), SliceMut(cls));
    let (mut seq, link) = (SliceMut(seq), Slice(link));
    // X1-X8: the directional status stack, `[level, flags]` an entry:
    // override L (1) or R (2), and isolate (4).
    let mut st = super::fixed::Arr([[0u8; 2]; MAX_DEPTH as usize + 2]);
    st[0] = [para, 0];
    let mut sp = 1;
    let (mut over_iso, mut over_emb, mut valid_iso) = (0u32, 0u32, 0u32);
    for i in 0..n {
        let c = orig[i];
        cls[i] = c;
        let [lv, fl] = st[sp - 1];
        let next = |rtl: bool| if rtl { (lv + 1) | 1 } else { (lv + 2) & !1 };
        let forced = |c: u8| match fl & 3 {
            1 => L,
            2 => R,
            _ => c,
        };
        levels[i] = lv;
        match c {
            RLE | LRE | RLO | LRO => {
                let nl = next(c == RLE || c == RLO);
                if nl <= MAX_DEPTH && over_iso == 0 && over_emb == 0 {
                    st[sp] = [
                        nl,
                        if c == LRO {
                            1
                        } else if c == RLO {
                            2
                        } else {
                            0
                        },
                    ];
                    sp += 1;
                } else if over_iso == 0 {
                    over_emb += 1;
                }
            }
            RLI | LRI | FSI => {
                cls[i] = forced(c);
                let rtl = c == RLI
                    || (c == FSI && {
                        let end = if link[i] == NONE { n } else { link[i] as usize };
                        first_strong(&orig, &link, i + 1, end) == Some(1)
                    });
                let nl = next(rtl);
                if nl <= MAX_DEPTH && over_iso == 0 && over_emb == 0 {
                    valid_iso += 1;
                    st[sp] = [nl, 4];
                    sp += 1;
                } else {
                    over_iso += 1;
                }
            }
            PDI => {
                if over_iso > 0 {
                    over_iso -= 1;
                } else if valid_iso > 0 {
                    over_emb = 0;
                    while st[sp - 1][1] & 4 == 0 {
                        sp -= 1;
                    }
                    sp -= 1;
                    valid_iso -= 1;
                }
                let [lv, fl] = st[sp - 1];
                levels[i] = lv;
                cls[i] = match fl & 3 {
                    1 => L,
                    2 => R,
                    _ => c,
                };
            }
            PDF => {
                if over_iso > 0 {
                } else if over_emb > 0 {
                    over_emb -= 1;
                } else if fl & 4 == 0 && sp >= 2 {
                    sp -= 1;
                }
            }
            B => levels[i] = para,
            BN => {}
            _ => cls[i] = forced(c),
        }
    }

    // X9-X10: the isolating run sequences, one after another in `seq`,
    // each in the order of its first character, its first entry marked.
    // A level run starts where the level changes (removed characters left
    // out); one that starts with a matched PDI continues its initiator's.
    let next_kept = |from: usize| (from..n).find(|&j| !removed(orig[j]));
    let mut m = 0;
    let mut prev_level = NONE;
    for i in 0..n {
        if removed(orig[i]) {
            continue;
        }
        let starts = levels[i] as u16 != prev_level;
        prev_level = levels[i] as u16;
        if !starts || (orig[i] == PDI && link[i] != NONE) {
            continue;
        }
        let mut j = i;
        let mut first = FIRST;
        loop {
            // The level run from j.
            let lv = levels[j];
            let mut last = j;
            let mut k = Some(j);
            while let Some(x) = k {
                if levels[x] != lv {
                    break;
                }
                seq[m] = x as u16 | first;
                first = 0;
                m += 1;
                last = x;
                k = next_kept(x + 1);
            }
            if initiator(orig[last]) && link[last] != NONE {
                j = link[last] as usize;
            } else {
                break;
            }
        }
    }
    // A PDI whose initiator does not end its level run (an overflow
    // isolate) does not continue it: it starts a sequence if it starts a
    // run. Such a PDI is at its initiator's level with no other level
    // between, so it never starts a run, and is in a sequence already.
    m
}

#[inline]
fn dir_of(level: u8) -> u8 {
    if level & 1 == 1 {
        R
    } else {
        L
    }
}

/// The strong direction a resolved class counts as in N0 and N1 (EN and
/// AN as R), or `ON` for a neutral.
#[inline]
fn strong(c: u8) -> u8 {
    match c {
        L => L,
        R | AL | EN | AN => R,
        _ => ON,
    }
}

/// W1-I2 on one isolating run sequence (`seq`, indices with the first
/// marked), `pair` its scratch for bracket pairs.
#[allow(
    clippy::too_many_arguments,
    reason = "one sequence of a paragraph and the paragraph's arrays"
)]
fn run_sequence(
    orig: &[u8],
    bracket: &impl Fn(usize) -> (u8, u16),
    para: u8,
    levels: &mut [u8],
    cls: &mut [u8],
    seq: &[u16],
    pair: &mut [u16],
    n: usize,
) {
    let (orig, levels, mut cls) = (Slice(orig), Slice(levels), SliceMut(cls));
    let (seq, mut pair) = (Slice(seq), SliceMut(pair));
    let m = seq.len();
    let at = |k: usize| (seq[k] & INDEX) as usize;
    let first = at(0);
    let last = at(m - 1);
    let level = levels[first];
    let before = (0..first).rev().find(|&j| !removed(orig[j]));
    let after = (last + 1..n).find(|&j| !removed(orig[j]));
    let sos = dir_of(level.max(before.map_or(para, |j| levels[j])));
    let eos = dir_of(level.max(match after {
        Some(j) if !initiator(orig[last]) => levels[j],
        _ => para,
    }));
    let e = dir_of(level);

    // W1-W7.
    let mut prev = sos;
    for k in 0..m {
        let i = at(k);
        if cls[i] == NSM {
            cls[i] = if matches!(prev, LRI | RLI | FSI | PDI) {
                ON
            } else {
                prev
            };
        }
        prev = cls[i];
    }
    let mut last_strong = sos;
    for k in 0..m {
        let i = at(k);
        match cls[i] {
            L | R => last_strong = cls[i],
            AL => {
                last_strong = AL;
                cls[i] = R;
            }
            EN if last_strong == AL => cls[i] = AN,
            _ => {}
        }
    }
    for k in 1..m.saturating_sub(1) {
        let (p, c, x) = (cls[at(k - 1)], cls[at(k)], cls[at(k + 1)]);
        if (c == ES && p == EN && x == EN) || (c == CS && p == x && (p == EN || p == AN)) {
            cls[at(k)] = p;
        }
    }
    let mut k = 0;
    while k < m {
        if cls[at(k)] != ET {
            k += 1;
            continue;
        }
        let mut j = k;
        while j < m && cls[at(j)] == ET {
            j += 1;
        }
        if (k > 0 && cls[at(k - 1)] == EN) || (j < m && cls[at(j)] == EN) {
            for q in k..j {
                cls[at(q)] = EN;
            }
        }
        k = j;
    }
    let mut last_strong = sos;
    for k in 0..m {
        let i = at(k);
        match cls[i] {
            ES | ET | CS => cls[i] = ON,
            L | R => last_strong = cls[i],
            EN if last_strong == L => cls[i] = L,
            _ => {}
        }
    }

    // N0: bracket pairs (BD16), then each pair in order of its opening.
    let mut keys = [0u16; MAX_OPEN];
    let mut opens = [0u16; MAX_OPEN];
    let mut sp = 0;
    let mut any = false;
    for p in pair.iter_mut() {
        *p = NONE;
    }
    for k in 0..m {
        let i = at(k);
        if cls[i] != ON {
            continue;
        }
        match bracket(i) {
            (BRACKET_OPENS, key) => {
                if sp == MAX_OPEN {
                    break;
                }
                keys[sp] = key;
                opens[sp] = k as u16;
                sp += 1;
            }
            (BRACKET_CLOSES, key) => {
                if let Some(j) = (0..sp).rev().find(|&j| keys[j] == key) {
                    pair[opens[j] as usize] = k as u16;
                    any = true;
                    sp = j;
                }
            }
            _ => {}
        }
    }
    if any {
        for (k, &c) in pair.iter().enumerate() {
            if c == NONE {
                continue;
            }
            let c = c as usize;
            let (mut same, mut other) = (false, false);
            for q in k + 1..c {
                match strong(cls[at(q)]) {
                    ON => {}
                    s if s == e => same = true,
                    _ => other = true,
                }
            }
            let t = if same {
                e
            } else if other {
                let ctx = (0..k)
                    .rev()
                    .map(|q| strong(cls[at(q)]))
                    .find(|&s| s != ON)
                    .unwrap_or(sos);
                if ctx != e {
                    ctx
                } else {
                    e
                }
            } else {
                continue;
            };
            for b in [k, c] {
                cls[at(b)] = t;
                let mut q = b + 1;
                while q < m && orig[at(q)] == NSM {
                    cls[at(q)] = t;
                    q += 1;
                }
            }
        }
    }

    // N1-N2: neutrals and isolate formatting characters between strong
    // types (EN and AN as R) of one direction take it; the rest the
    // embedding direction.
    let mut k = 0;
    while k < m {
        if strong(cls[at(k)]) != ON {
            k += 1;
            continue;
        }
        let mut j = k;
        while j < m && strong(cls[at(j)]) == ON {
            j += 1;
        }
        let p = if k == 0 { sos } else { strong(cls[at(k - 1)]) };
        let x = if j == m { eos } else { strong(cls[at(j)]) };
        let t = if p == x { p } else { e };
        for q in k..j {
            cls[at(q)] = t;
        }
        k = j;
    }
}

/// L1 on the line `orig[from..to]` of a paragraph at level `para`: a
/// segment or paragraph separator, and white space and isolate formatting
/// characters before one or at the line's end, go to the paragraph level.
pub fn line_end(orig: &[u8], levels: &mut [u8], para: u8, from: usize, to: usize) {
    let mut trailing = true;
    for i in (from..to).rev() {
        let c = orig[i];
        if matches!(c, S | B) {
            levels[i] = para;
            trailing = true;
        } else if matches!(c, WS | LRI | RLI | FSI | PDI) || removed(c) {
            if trailing && levels[i] != NO_LEVEL {
                levels[i] = para;
            }
        } else {
            trailing = false;
        }
    }
}

/// L2: the characters `0..n` of a line, character `i` at level `lv(i)`
/// (`NO_LEVEL` ones left out), in visual order, left to right, into
/// `out`; how many.
pub fn reorder(n: usize, lv: impl Fn(usize) -> u8, out: &[Cell<u16>]) -> usize {
    let mut m = 0;
    let (mut hi, mut lo) = (0u8, u8::MAX);
    for i in 0..n {
        let l = lv(i);
        if l == NO_LEVEL || m == out.len() {
            continue;
        }
        super::fixed::at(out, m).set(i as u16);
        m += 1;
        hi = hi.max(l);
        if l & 1 == 1 {
            lo = lo.min(l);
        }
    }
    let level = |k: usize| lv(super::fixed::at(out, k).get() as usize);
    let mut at = hi;
    while at >= lo && at > 0 {
        let mut k = 0;
        while k < m {
            if level(k) < at {
                k += 1;
                continue;
            }
            let mut j = k;
            while j < m && level(j) >= at {
                j += 1;
            }
            let (mut a, mut b) = (k, j);
            while a + 1 < b {
                b -= 1;
                super::fixed::at(out, a).swap(super::fixed::at(out, b));
                a += 1;
            }
            k = j;
        }
        at -= 1;
    }
    m
}
