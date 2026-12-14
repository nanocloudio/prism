//! The complex shapers: HarfBuzz 13.1.1's Arabic
//! (`hb-ot-shaper-arabic.cc`), Indic (`hb-ot-shaper-indic.cc`) and
//! Universal Shaping Engine (`hb-ot-shaper-use.cc`) shapers, with the
//! normalizer they shape after (`hb-ot-shape-normalize.cc`), the vowel
//! constraints they break with dotted circles
//! (`hb-ot-shaper-vowel-constraints.cc`) and their syllable machines, over
//! the tables `shape_data.rs` generates. `shape.rs` runs them: their
//! features and pauses go into its plan, and it calls them at the points
//! HarfBuzz's `hb_ot_shape` does.
//!
//! What is not here, the compiler refuses: Arabic shaped without the
//! face's joining features or without `GPOS` (HarfBuzz falls back to the
//! presentation forms and to glyph extents), and `stch`.

use super::data as d;
use super::fixed::at;
use super::{
    char_glyph, class_of, coverage, off16, prop_row, tag, u16be, Builder, Face, Glyph, Glyphs,
    Plan, Script, Shaper, Store, F_GLOBAL, F_HAS_FALLBACK, F_MANUAL_JOINERS, F_MANUAL_ZWJ,
    F_PER_SYLLABLE, GC_MN, NONE, P_LIGATED, P_MULTIPLIED, P_SUBSTITUTED,
};

// Pauses (`shape.rs` calls `pause` with these).
const SETUP_INDIC: u8 = 1;
const INITIAL_INDIC: u8 = 2;
const FINAL_INDIC: u8 = 3;
const CLEAR_SYLLABLES: u8 = 4;
const SETUP_USE: u8 = 5;
const CLEAR_SUBSTITUTION: u8 = 6;
const RECORD_RPHF: u8 = 7;
const RECORD_PREF: u8 = 8;
const REORDER_USE: u8 = 9;

// --- Features ------------------------------------------------------------------

/// The shaper's features and pauses (`collect_features_*`); `has` says
/// whether the face has a feature for the run.
pub(super) fn collect_features(s: Shaper, b: &mut Builder, has: impl Fn(u32) -> bool) {
    match s {
        Shaper::Default => {}
        Shaper::Arabic => {
            b.enable(b"stch", 0);
            b.pause(0, 0);
            b.enable(b"ccmp", F_MANUAL_ZWJ);
            b.enable(b"locl", F_MANUAL_ZWJ);
            b.pause(0, 0);
            for t in ARABIC_FEATURES {
                b.add(t, F_MANUAL_ZWJ | F_HAS_FALLBACK, 1);
                b.pause(0, 0);
            }
            b.pause(0, 0);
            b.enable(b"rlig", F_MANUAL_ZWJ | F_HAS_FALLBACK);
            b.pause(0, 0);
            b.enable(b"calt", F_MANUAL_ZWJ);
            if !has(tag(b"rclt")) {
                b.pause(0, 0);
            }
            b.enable(b"liga", F_MANUAL_ZWJ);
            b.enable(b"clig", F_MANUAL_ZWJ);
            b.enable(b"mset", F_MANUAL_ZWJ);
        }
        Shaper::Indic => {
            b.pause(0, SETUP_INDIC);
            b.enable(b"locl", F_PER_SYLLABLE);
            b.enable(b"ccmp", F_PER_SYLLABLE);
            b.pause(0, INITIAL_INDIC);
            for (k, (t, global)) in INDIC_FEATURES.iter().enumerate() {
                let flags = F_MANUAL_JOINERS | F_PER_SYLLABLE | if *global { F_GLOBAL } else { 0 };
                b.add(*t, flags, 1);
                if k < INDIC_BASIC {
                    b.pause(0, 0);
                }
                if k + 1 == INDIC_BASIC {
                    b.pause(0, FINAL_INDIC);
                }
            }
        }
        Shaper::Use => {
            b.pause(0, SETUP_USE);
            b.enable(b"locl", F_PER_SYLLABLE);
            b.enable(b"ccmp", F_PER_SYLLABLE);
            b.enable(b"nukt", F_PER_SYLLABLE);
            b.enable(b"akhn", F_MANUAL_ZWJ | F_PER_SYLLABLE);
            b.pause(0, CLEAR_SUBSTITUTION);
            b.add(tag(b"rphf"), F_MANUAL_ZWJ | F_PER_SYLLABLE, 1);
            b.pause(0, RECORD_RPHF);
            b.pause(0, CLEAR_SUBSTITUTION);
            b.enable(b"pref", F_MANUAL_ZWJ | F_PER_SYLLABLE);
            b.pause(0, RECORD_PREF);
            for t in [
                tag(b"rkrf"),
                tag(b"abvf"),
                tag(b"blwf"),
                tag(b"half"),
                tag(b"pstf"),
                tag(b"vatu"),
                tag(b"cjct"),
            ] {
                b.add(t, F_MANUAL_ZWJ | F_PER_SYLLABLE | F_GLOBAL, 1);
            }
            b.pause(0, REORDER_USE);
            b.pause(0, CLEAR_SYLLABLES);
            for t in USE_TOPOGRAPHICAL {
                b.add(t, 0, 1);
            }
            b.pause(0, 0);
            for t in [
                tag(b"abvs"),
                tag(b"blws"),
                tag(b"haln"),
                tag(b"pres"),
                tag(b"psts"),
            ] {
                b.add(t, F_MANUAL_ZWJ | F_GLOBAL, 1);
            }
        }
    }
}

/// `override_features_*`.
pub(super) fn override_features(s: Shaper, b: &mut Builder) {
    if s == Shaper::Indic {
        b.add(tag(b"liga"), F_GLOBAL, 0);
        b.pause(0, CLEAR_SYLLABLES);
    }
}

/// `preprocess_text_*`: the vowel constraints.
pub(super) fn preprocess<G: Store>(plan: &Plan, _face: &Face, buf: &mut Glyphs<G>) {
    if !matches!(plan.shaper, Shaper::Indic | Shaper::Use) {
        return;
    }
    let script = match plan.script {
        Script::Devanagari => d::IS_DEVANAGARI,
        Script::Bengali => d::IS_BENGALI,
        Script::Gurmukhi => d::IS_GURMUKHI,
        Script::Gujarati => d::IS_GUJARATI,
        Script::Oriya => d::IS_ORIYA,
        Script::Tamil => d::IS_TAMIL,
        Script::Telugu => d::IS_TELUGU,
        Script::Kannada => d::IS_KANNADA,
        Script::Malayalam => d::IS_MALAYALAM,
        _ => return,
    };
    let mut i = 0;
    while i + 1 < buf.len {
        let mut matched = 0;
        let mut k = 0;
        while k < d::INVALID_SEQUENCES.len() {
            let head = d::INVALID_SEQUENCES[k];
            let n = (head & 0xFF) as usize;
            let seq = at(&d::INVALID_SEQUENCES, k + 1..k + 1 + n);
            k += 1 + n;
            if head >> 8 != script || i + n > buf.len {
                continue;
            }
            if seq
                .iter()
                .enumerate()
                .all(|(j, &c)| buf.glyphs[i + j].cp == c as u32)
            {
                matched = n;
                break;
            }
        }
        if matched == 0 {
            i += 1;
            continue;
        }
        // A dotted circle before the sequence's last character, as a copy
        // of it (`_output_dotted_circle`).
        let at = i + matched - 1;
        if buf.insert(at, 1) == 1 {
            let g = &mut buf.glyphs[at];
            g.cp = 0x25CC;
            g.uflags &= !super::U_CONTINUATION;
        }
        i += matched + 1;
    }
}

/// `setup_masks_*`.
pub(super) fn setup_masks<G: Store>(plan: &Plan, _face: &Face, buf: &mut Glyphs<G>) {
    match plan.shaper {
        Shaper::Default => {}
        Shaper::Arabic => arabic_joining(plan, buf),
        Shaper::Indic => {
            for g in buf.glyphs[..buf.len].iter_mut() {
                let row = prop_row(g.cp);
                g.cat = *at(&d::PROP_ICAT, row);
                g.pos = d::PROP_IPOS[row];
            }
        }
        Shaper::Use => {
            for g in buf.glyphs[..buf.len].iter_mut() {
                g.cat = *at(&d::PROP_UCAT, prop_row(g.cp));
            }
        }
    }
}

/// Run pause `id`'s function.
pub(super) fn pause<G: Store>(id: u8, plan: &Plan, face: &Face, buf: &mut Glyphs<G>) {
    match id {
        SETUP_INDIC => find_syllables(buf, false),
        INITIAL_INDIC => initial_reordering(plan, face, buf),
        FINAL_INDIC => final_reordering(plan, face, buf),
        CLEAR_SYLLABLES => {
            for g in buf.glyphs[..buf.len].iter_mut() {
                g.syllable = 0;
            }
        }
        SETUP_USE => setup_syllables_use(plan, buf),
        CLEAR_SUBSTITUTION => {
            for g in buf.glyphs[..buf.len].iter_mut() {
                g.props &= !P_SUBSTITUTED;
            }
        }
        RECORD_RPHF => {
            let mask = plan.mask1(b"rphf");
            if mask == 0 {
                return;
            }
            each_syllable(buf, |b, start, end| {
                let mut i = start;
                while i < end && b.glyphs[i].mask & mask != 0 {
                    if b.glyphs[i].substituted() {
                        b.glyphs[i].cat = d::U_R;
                        break;
                    }
                    i += 1;
                }
            });
        }
        RECORD_PREF => each_syllable(buf, |b, start, end| {
            for g in &mut b.glyphs[start..end] {
                if g.substituted() {
                    g.cat = d::U_VPRE;
                    break;
                }
            }
        }),
        REORDER_USE => {
            insert_dotted_circles(
                face,
                buf,
                d::USE_USE_BROKEN_CLUSTER,
                d::U_B,
                Some(d::U_R),
                None,
            );
            each_syllable(buf, reorder_syllable_use);
        }
        _ => {}
    }
}

/// `f(buf, start, end)` for each syllable (`foreach_syllable`).
fn each_syllable<G: Store>(buf: &mut Glyphs<G>, mut f: impl FnMut(&mut Glyphs<G>, usize, usize)) {
    let mut start = 0;
    while start < buf.len {
        let s = buf.glyphs[start].syllable;
        let mut end = start + 1;
        while end < buf.len && buf.glyphs[end].syllable == s {
            end += 1;
        }
        f(buf, start, end);
        start = end;
    }
}

// --- Normalization ---------------------------------------------------------------

/// `cp`'s canonical decomposition, one step (`decompose_unicode`, the
/// Indic shaper's exceptions): (a, b), b 0 for a singleton.
fn decompose_char(s: Shaper, cp: u32) -> Option<(u32, u32)> {
    if s == Shaper::Indic && matches!(cp, 0x0931 | 0x09DC | 0x09DD | 0x0B94) {
        return None;
    }
    if cp > 0xFFFF {
        return None;
    }
    let k = d::DECOMP.binary_search(&(cp as u16)).ok()?;
    Some((*at(&d::DECOMP_A, k) as u32, *at(&d::DECOMP_B, k) as u32))
}

/// The canonical composition of `a` and `b` (`compose_unicode`, the Indic
/// and USE shapers' exceptions).
fn compose_char(s: Shaper, a: u32, b: u32) -> Option<u32> {
    if matches!(s, Shaper::Indic | Shaper::Use) {
        let (gc, _) = super::char_props(a);
        if matches!(gc, super::GC_MC | super::GC_ME | super::GC_MN) {
            return None;
        }
        if s == Shaper::Indic && a == 0x09AF && b == 0x09BC {
            return Some(0x09DF);
        }
    }
    (0..d::DECOMP.len())
        .find(|&k| {
            d::DECOMP_COMPOSES[k] != 0 && d::DECOMP_A[k] as u32 == a && d::DECOMP_B[k] as u32 == b
        })
        .map(|k| d::DECOMP[k] as u32)
}

/// Decompose `ab` into `out` (`decompose`): how many characters.
fn decompose(
    face: &Face,
    s: Shaper,
    shortest: bool,
    ab: u32,
    out: &mut [u32; 8],
    n: &mut usize,
) -> usize {
    let Some((a, b)) = decompose_char(s, ab) else {
        return 0;
    };
    if b != 0 && !face.pack.has(b) {
        return 0;
    }
    let has_a = face.pack.has(a);
    let mut push = |c: u32, n: &mut usize| {
        if *n < out.len() {
            out[*n] = c;
            *n += 1;
        }
    };
    if shortest && has_a {
        push(a, n);
        if b != 0 {
            push(b, n);
            return 2;
        }
        return 1;
    }
    let ret = decompose(face, s, shortest, a, out, n);
    if ret > 0 {
        if b != 0 {
            if *n < 8 {
                out[*n] = b;
                *n += 1;
            }
            return ret + 1;
        }
        return ret;
    }
    if has_a {
        let mut push = |c: u32, n: &mut usize| {
            if *n < out.len() {
                out[*n] = c;
                *n += 1;
            }
        };
        push(a, n);
        if b != 0 {
            push(b, n);
            return 2;
        }
        return 1;
    }
    0
}

/// Decompose the character at `i` (`decompose_current_character`): how
/// many glyphs it is now.
fn decompose_current<G: Store>(
    face: &Face,
    s: Shaper,
    buf: &mut Glyphs<G>,
    i: usize,
    shortest: bool,
) -> usize {
    let g = buf.glyphs[i];
    let u = g.cp;
    if shortest && face.pack.has(u) {
        buf.glyphs[i].id = face.pack.glyph(u);
        return 1;
    }
    let mut out = [0u32; 8];
    let mut n = 0;
    if decompose(face, s, shortest, u, &mut out, &mut n) > 0 && n > 0 {
        let made = buf.insert(i, n - 1) + 1;
        for (k, &c) in out.iter().enumerate().take(made) {
            let mut x = char_glyph(c, g.cluster);
            x.mask = g.mask;
            x.id = face.pack.glyph(c);
            buf.glyphs[i + k] = x;
        }
        return made;
    }
    let id = if face.pack.has(u) {
        face.pack.glyph(u)
    } else if g.gc == 29 && face.pack.has(0x20) {
        // A space the face lacks shows as its space (the fallback widths
        // of HarfBuzz's `_hb_ot_shape_fallback_spaces` are not applied).
        face.pack.glyph(0x20)
    } else if u == 0x2011 && face.pack.has(0x2010) {
        face.pack.glyph(0x2010)
    } else {
        face.pack.glyph(u)
    };
    buf.glyphs[i].id = id;
    1
}

/// `_hb_ot_shape_normalize` for the complex shapers: decompose, reorder
/// marks, recompose.
pub(super) fn normalize<G: Store>(plan: &Plan, face: &Face, buf: &mut Glyphs<G>) {
    let s = plan.shaper;
    if s == Shaper::Default || buf.len == 0 {
        return;
    }
    // Arabic composes diacritics and may short-circuit; Indic and USE do
    // not short-circuit.
    let might_short_circuit = s == Shaper::Arabic;
    let mark = |g: &Glyph| g.unicode_mark();
    let mut all_simple = true;
    let mut i = 0;
    while i < buf.len {
        let mut end = i + 1;
        while end < buf.len && !mark(&buf.glyphs[end]) {
            end += 1;
        }
        if end < buf.len {
            end -= 1;
        }
        if might_short_circuit {
            while i < end && face.pack.has(buf.glyphs[i].cp) {
                buf.glyphs[i].id = face.pack.glyph(buf.glyphs[i].cp);
                i += 1;
            }
        }
        while i < end {
            let n = decompose_current(face, s, buf, i, might_short_circuit);
            end += n - 1;
            i += n;
        }
        if i >= buf.len {
            break;
        }
        all_simple = false;
        let mut end = i + 1;
        while end < buf.len && mark(&buf.glyphs[end]) {
            end += 1;
        }
        if buf.glyphs[i..end]
            .iter()
            .any(|g| matches!(g.cp, 0xFE00..=0xFE0F | 0xE0100..=0xE01EF))
        {
            // A variation selector: no normalization.
            for g in &mut buf.glyphs[i..end] {
                g.id = face.pack.glyph(g.cp);
            }
            i = end;
            continue;
        }
        while i < end {
            let n = decompose_current(face, s, buf, i, false);
            end += n - 1;
            i += n;
        }
    }
    if all_simple {
        return;
    }
    // Reorder marks by combining class.
    let mut i = 0;
    while i < buf.len {
        if buf.glyphs[i].mcc == 0 {
            i += 1;
            continue;
        }
        let mut end = i + 1;
        while end < buf.len && buf.glyphs[end].mcc != 0 {
            end += 1;
        }
        if end - i <= 32 {
            for k in i + 1..end {
                let mut j = k;
                while j > i && buf.glyphs[j - 1].mcc > buf.glyphs[k].mcc {
                    j -= 1;
                }
                if j == k {
                    continue;
                }
                buf.merge_clusters(j - 1, k + 1);
                let t = buf.glyphs[k];
                super::move_within(&mut buf.glyphs, j, k, j + 1);
                buf.glyphs[j] = t;
            }
            if s == Shaper::Arabic {
                reorder_marks_arabic(buf, i, end);
            }
        }
        i = end;
    }
    for i in 1..buf.len.saturating_sub(1) {
        if buf.glyphs[i].cp == 0x34F
            && (buf.glyphs[i + 1].mcc == 0 || buf.glyphs[i - 1].mcc <= buf.glyphs[i + 1].mcc)
        {
            buf.glyphs[i].uflags &= !super::U_HIDDEN;
        }
    }
    // Recompose marks with their starter.
    let (mut o, mut starter) = (1usize, 0usize);
    for i in 1..buf.len {
        let cur = buf.glyphs[i];
        if cur.unicode_mark() && (starter == o - 1 || buf.glyphs[o - 1].mcc < cur.mcc) {
            if let Some(c) =
                compose_char(s, buf.glyphs[starter].cp, cur.cp).filter(|&c| face.pack.has(c))
            {
                let cluster = buf.glyphs[starter..o]
                    .iter()
                    .fold(cur.cluster, |m, g| m.min(g.cluster));
                for g in &mut buf.glyphs[starter..o] {
                    g.cluster = cluster;
                }
                let old = buf.glyphs[starter];
                let mut x = char_glyph(c, cluster);
                x.mask = old.mask;
                x.id = face.pack.glyph(c);
                buf.glyphs[starter] = x;
                continue;
            }
        }
        buf.glyphs[o] = cur;
        o += 1;
        if cur.mcc == 0 {
            starter = o - 1;
        }
    }
    buf.len = o;
}

// --- Arabic ------------------------------------------------------------------------

// As tags, not `&[u8; 4]` literals: a table of pointers is not position
// independent.
const ARABIC_FEATURES: [u32; 7] = [
    tag(b"isol"),
    tag(b"fina"),
    tag(b"fin2"),
    tag(b"fin3"),
    tag(b"medi"),
    tag(b"med2"),
    tag(b"init"),
];
/// No action (`NONE`): past the features.
const ACT_NONE: u8 = 7;

/// The joining state machine (`arabic_state_table`): for each state, by
/// joining type U, L, R, D, Alaph, Dalath-Rish: the previous glyph's
/// action, this one's, and the next state.
#[rustfmt::skip]
static ARABIC_STATES: [[(u8, u8, u8); 6]; 7] = {
    const N: u8 = ACT_NONE;
    const ISOL: u8 = 0; const FINA: u8 = 1; const FIN2: u8 = 2; const FIN3: u8 = 3;
    const MEDI: u8 = 4; const MED2: u8 = 5; const INIT: u8 = 6;
    [
        [(N, N, 0), (N, ISOL, 2), (N, ISOL, 1), (N, ISOL, 2), (N, ISOL, 1), (N, ISOL, 6)],
        [(N, N, 0), (N, ISOL, 2), (N, ISOL, 1), (N, ISOL, 2), (N, FIN2, 5), (N, ISOL, 6)],
        [(N, N, 0), (N, ISOL, 2), (INIT, FINA, 1), (INIT, FINA, 3), (INIT, FINA, 4), (INIT, FINA, 6)],
        [(N, N, 0), (N, ISOL, 2), (MEDI, FINA, 1), (MEDI, FINA, 3), (MEDI, FINA, 4), (MEDI, FINA, 6)],
        [(N, N, 0), (N, ISOL, 2), (MED2, ISOL, 1), (MED2, ISOL, 2), (MED2, FIN2, 5), (MED2, ISOL, 6)],
        [(N, N, 0), (N, ISOL, 2), (ISOL, ISOL, 1), (ISOL, ISOL, 2), (ISOL, FIN2, 5), (ISOL, ISOL, 6)],
        [(N, N, 0), (N, ISOL, 2), (N, ISOL, 1), (N, ISOL, 2), (N, FIN3, 5), (N, ISOL, 6)],
    ]
};

/// Each glyph's joining form, as feature masks (`arabic_joining`,
/// `setup_masks_arabic_plan`); the run has no context around it.
fn arabic_joining<G: Store>(plan: &Plan, buf: &mut Glyphs<G>) {
    let mut masks = [0u32; 8];
    for (k, &t) in ARABIC_FEATURES.iter().enumerate() {
        masks[k] = plan.mask1_of(t);
    }
    let (mut prev, mut state) = (None::<usize>, 0usize);
    for i in 0..buf.len {
        let jt = *at(&d::PROP_JT, prop_row(buf.glyphs[i].cp));
        if jt == d::JT_T {
            buf.glyphs[i].pos = ACT_NONE;
            continue;
        }
        let (pa, ca, next) = *at(at(&ARABIC_STATES, state), jt as usize);
        if pa != ACT_NONE {
            if let Some(p) = prev {
                buf.glyphs[p].pos = pa;
            }
        }
        buf.glyphs[i].pos = ca;
        prev = Some(i);
        state = next as usize;
    }
    for g in buf.glyphs[..buf.len].iter_mut() {
        g.mask |= masks[g.pos.min(7) as usize];
        g.pos = 0;
    }
}

/// Move the modifier combining marks (MCMs) of a run of marks first
/// (`reorder_marks_arabic`).
fn reorder_marks_arabic<G: Store>(buf: &mut Glyphs<G>, mut start: usize, end: usize) {
    let mcm = |cp: u32| {
        matches!(
            cp,
            0x0654
                | 0x0655
                | 0x0658
                | 0x06DC
                | 0x06E3
                | 0x06E7
                | 0x06E8
                | 0x08CA
                | 0x08CB
                | 0x08CD
                | 0x08CE
                | 0x08CF
                | 0x08D3
                | 0x08F3
        )
    };
    let mut i = start;
    for cc in [220u8, 230] {
        while i < end && buf.glyphs[i].mcc < cc {
            i += 1;
        }
        if i == end {
            break;
        }
        if buf.glyphs[i].mcc > cc {
            continue;
        }
        let mut j = i;
        while j < end && buf.glyphs[j].mcc == cc && mcm(buf.glyphs[j].cp) {
            j += 1;
        }
        if i == j {
            continue;
        }
        buf.merge_clusters(start, j);
        // Rotate [start, j) so that [i, j) comes first.
        let mut tmp = [Glyph::default(); 32];
        let n = (j - i).min(32);
        super::fixed::at_mut(&mut tmp[..], ..n).copy_from_slice(at(&buf.glyphs[..], i..i + n));
        super::move_within(&mut buf.glyphs, start, i, start + n);
        super::fixed::at_mut(&mut buf.glyphs[..], start..start + n)
            .copy_from_slice(at(&tmp[..], ..n));
        let new_start = start + n;
        let new_cc = if cc == 220 { 22 } else { 26 };
        while start < new_start {
            buf.glyphs[start].mcc = new_cc;
            start += 1;
        }
        i = j;
    }
}

// --- Syllables ---------------------------------------------------------------------

/// Run the Indic (`use_` false) or USE syllable machine over the buffer,
/// setting each glyph's syllable: its serial (1 to 15) in the high bits,
/// its type in the low (`find_syllables_*`). USE skips CGJ, and ZWNJ
/// before a mark.
fn find_syllables<G: Store>(buf: &mut Glyphs<G>, use_: bool) {
    let (cols, class, next, accept): (usize, &[u8], &[u8], &[u8]) = if use_ {
        (d::USE_COLS, &d::USE_CLASS, &d::USE_NEXT, &d::USE_ACCEPT)
    } else {
        (
            d::INDIC_COLS,
            &d::INDIC_CLASS,
            &d::INDIC_NEXT,
            &d::INDIC_ACCEPT,
        )
    };
    let len = buf.len;
    // Whether the machine sees glyph i.
    let seen = |b: &Glyphs<G>, i: usize| -> bool {
        if !use_ {
            return true;
        }
        let g = &b.glyphs[i];
        if g.cat == d::U_CGJ {
            return false;
        }
        if g.cat == d::U_ZWNJ {
            for k in i + 1..b.len {
                if b.glyphs[k].cat != d::U_CGJ {
                    return !b.glyphs[k].unicode_mark();
                }
            }
        }
        true
    };
    let mut serial = 1u8;
    let mut p = 0;
    while p < len && !seen(buf, p) {
        p += 1;
    }
    while p < len {
        // The longest match from p.
        let (mut state, mut q) = (0usize, p);
        let mut last: Option<(usize, u8)> = None;
        while q < len {
            if !seen(buf, q) {
                q += 1;
                continue;
            }
            let cat = buf.glyphs[q].cat as usize;
            let col = class.get(cat).copied().unwrap_or(0) as usize;
            let nx = *at(next, state * cols + col);
            if nx == 255 {
                break;
            }
            state = nx as usize;
            q += 1;
            if *at(accept, state) != 255 {
                last = Some((q, accept[state]));
            }
        }
        let (mut end, kind) = last.unwrap_or((
            p + 1,
            if use_ {
                d::USE_USE_NON_CLUSTER
            } else {
                d::INDIC_INDIC_NON_INDIC_CLUSTER
            },
        ));
        // The glyphs the machine skipped after the syllable are in it.
        while end < len && !seen(buf, end) {
            end += 1;
        }
        for g in &mut buf.glyphs[p..end] {
            g.syllable = serial << 4 | kind;
        }
        serial = if serial == 15 { 1 } else { serial + 1 };
        p = end;
    }
}

/// Insert a dotted circle in each broken syllable, after a repha
/// (`hb_syllabic_insert_dotted_circles`).
fn insert_dotted_circles<G: Store>(
    face: &Face,
    buf: &mut Glyphs<G>,
    broken: u8,
    cat: u8,
    repha: Option<u8>,
    pos: Option<u8>,
) {
    if !buf.glyphs[..buf.len]
        .iter()
        .any(|g| g.syllable & 0x0F == broken && g.syllable != 0)
    {
        return;
    }
    if !face.pack.has(0x25CC) {
        return;
    }
    let id = face.pack.glyph(0x25CC);
    let mut last = 0u8;
    let mut i = 0;
    while i < buf.len {
        let s = buf.glyphs[i].syllable;
        if last != s && s & 0x0F == broken {
            last = s;
            let model = buf.glyphs[i];
            if let Some(r) = repha {
                while i < buf.len && buf.glyphs[i].syllable == last && buf.glyphs[i].cat == r {
                    i += 1;
                }
            }
            if buf.insert(i, 1) == 0 {
                return;
            }
            buf.glyphs[i] = Glyph {
                id,
                cp: 0x25CC,
                cluster: model.cluster,
                mask: model.mask,
                syllable: model.syllable,
                cat,
                pos: pos.unwrap_or(0),
                ..Glyph::default()
            };
        }
        i += 1;
    }
}

// --- The Universal Shaping Engine ----------------------------------------------------

const USE_TOPOGRAPHICAL: [u32; 4] = [tag(b"isol"), tag(b"init"), tag(b"medi"), tag(b"fina")];

fn setup_syllables_use<G: Store>(plan: &Plan, buf: &mut Glyphs<G>) {
    find_syllables(buf, true);
    // The rphf mask on a syllable's first glyphs.
    let rphf = plan.mask1(b"rphf");
    if rphf != 0 {
        each_syllable(buf, |b, start, end| {
            let limit = if b.glyphs[start].cat == d::U_R {
                1
            } else {
                (end - start).min(3)
            };
            for g in &mut b.glyphs[start..start + limit] {
                g.mask |= rphf;
            }
        });
    }
    // Topographical forms by syllable.
    let mut masks = [0u32; 4];
    let mut all = 0;
    for (k, &t) in USE_TOPOGRAPHICAL.iter().enumerate() {
        masks[k] = plan.mask1_of(t);
        if masks[k] == plan.global_mask {
            masks[k] = 0;
        }
        all |= masks[k];
    }
    if all == 0 {
        return;
    }
    let other = !all;
    // Forms: 0 isol, 1 init, 2 medi, 3 fina, 4 none.
    let (mut last_start, mut last_form) = (0usize, 4usize);
    each_syllable(buf, |b, start, end| {
        let kind = b.glyphs[start].syllable & 0x0F;
        if kind == d::USE_USE_HIEROGLYPH_CLUSTER || kind == d::USE_USE_NON_CLUSTER {
            last_form = 4;
        } else {
            let join = last_form == 3 || last_form == 0;
            if join {
                last_form = if last_form == 3 { 2 } else { 1 };
                for g in &mut b.glyphs[last_start..start] {
                    g.mask = (g.mask & other) | masks[last_form];
                }
            }
            last_form = if join { 3 } else { 0 };
            for g in &mut b.glyphs[start..end] {
                g.mask = (g.mask & other) | masks[last_form];
            }
        }
        last_start = start;
    });
}

fn is_halant_use(g: &Glyph) -> bool {
    matches!(g.cat, d::U_H | d::U_HVM | d::U_IS) && g.props & P_LIGATED == 0
}

fn reorder_syllable_use<G: Store>(buf: &mut Glyphs<G>, start: usize, end: usize) {
    let kind = buf.glyphs[start].syllable & 0x0F;
    if !matches!(
        kind,
        d::USE_USE_VIRAMA_TERMINATED_CLUSTER
            | d::USE_USE_SAKOT_TERMINATED_CLUSTER
            | d::USE_USE_STANDARD_CLUSTER
            | d::USE_USE_SYMBOL_CLUSTER
            | d::USE_USE_BROKEN_CLUSTER
    ) {
        return;
    }
    let post_base = |c: u8| {
        matches!(
            c,
            d::U_FABV
                | d::U_FBLW
                | d::U_FPST
                | d::U_FMABV
                | d::U_FMBLW
                | d::U_FMPST
                | d::U_MABV
                | d::U_MBLW
                | d::U_MPST
                | d::U_MPRE
                | d::U_VABV
                | d::U_VBLW
                | d::U_VPST
                | d::U_VPRE
                | d::U_VMABV
                | d::U_VMBLW
                | d::U_VMPST
                | d::U_VMPRE
        )
    };
    // A repha moves towards the end, before the first post-base glyph.
    if buf.glyphs[start].cat == d::U_R && end - start > 1 {
        for mut i in start + 1..end {
            let pb = post_base(buf.glyphs[i].cat) || is_halant_use(&buf.glyphs[i]);
            if pb || i == end - 1 {
                if pb {
                    i -= 1;
                }
                buf.merge_clusters(start, i + 1);
                let t = buf.glyphs[start];
                super::move_within(&mut buf.glyphs, start + 1, i + 1, start);
                buf.glyphs[i] = t;
                break;
            }
        }
    }
    // Pre-base vowels move back, to after a halant or to the start.
    let mut j = start;
    for i in start..end {
        let g = buf.glyphs[i];
        if is_halant_use(&g) {
            j = i + 1;
        } else if matches!(g.cat, d::U_VPRE | d::U_VMPRE) && g.lig_comp() == 0 && j < i {
            buf.merge_clusters(j, i + 1);
            super::move_within(&mut buf.glyphs, j, i, j + 1);
            buf.glyphs[j] = g;
        }
    }
}

// --- The Indic shaper ------------------------------------------------------------------

/// The basic features (applied one at a time after the initial
/// reordering), then the others (after the final reordering): each with
/// whether it is global.
const INDIC_FEATURES: [(u32, bool); 17] = [
    (tag(b"nukt"), true),
    (tag(b"akhn"), true),
    (tag(b"rphf"), false),
    (tag(b"rkrf"), true),
    (tag(b"pref"), false),
    (tag(b"blwf"), false),
    (tag(b"abvf"), false),
    (tag(b"half"), false),
    (tag(b"pstf"), false),
    (tag(b"vatu"), true),
    (tag(b"cjct"), true),
    (tag(b"init"), false),
    (tag(b"pres"), true),
    (tag(b"abvs"), true),
    (tag(b"blws"), true),
    (tag(b"psts"), true),
    (tag(b"haln"), true),
];
const INDIC_BASIC: usize = 11;

// Reph positions and modes; below-form modes.
const REPH_AFTER_MAIN: u8 = d::POS_AFTER_MAIN;
const REPH_BEFORE_SUB: u8 = d::POS_BEFORE_SUB;
const REPH_AFTER_SUB: u8 = d::POS_AFTER_SUB;
const REPH_BEFORE_POST: u8 = d::POS_BEFORE_POST;
const REPH_AFTER_POST: u8 = d::POS_AFTER_POST;
const IMPLICIT: u8 = 0;
const EXPLICIT: u8 = 1;
const LOG_REPHA: u8 = 2;
const PRE_AND_POST: bool = false;
const POST_ONLY: bool = true;

/// A script's configuration (`indic_config_t`): its virama, reph position
/// and mode, whether below forms apply only after the base.
struct Config {
    virama: u32,
    reph_pos: u8,
    reph_mode: u8,
    blwf_post_only: bool,
}

fn config(s: Script) -> Config {
    let c = |virama, reph_pos, reph_mode, blwf_post_only| Config {
        virama,
        reph_pos,
        reph_mode,
        blwf_post_only,
    };
    match s {
        Script::Devanagari => c(0x094D, REPH_BEFORE_POST, IMPLICIT, PRE_AND_POST),
        Script::Bengali => c(0x09CD, REPH_AFTER_SUB, IMPLICIT, PRE_AND_POST),
        Script::Gurmukhi => c(0x0A4D, REPH_BEFORE_SUB, IMPLICIT, PRE_AND_POST),
        Script::Gujarati => c(0x0ACD, REPH_BEFORE_POST, IMPLICIT, PRE_AND_POST),
        Script::Oriya => c(0x0B4D, REPH_AFTER_MAIN, IMPLICIT, PRE_AND_POST),
        Script::Tamil => c(0x0BCD, REPH_AFTER_POST, IMPLICIT, PRE_AND_POST),
        Script::Telugu => c(0x0C4D, REPH_AFTER_POST, EXPLICIT, POST_ONLY),
        Script::Kannada => c(0x0CCD, REPH_AFTER_POST, IMPLICIT, POST_ONLY),
        Script::Malayalam => c(0x0D4D, REPH_AFTER_MAIN, LOG_REPHA, PRE_AND_POST),
        _ => c(0, REPH_BEFORE_POST, IMPLICIT, PRE_AND_POST),
    }
}

/// The Indic plan's derived data (`indic_shape_plan_t`).
struct Indic {
    config: Config,
    old_spec: bool,
    zero_context: bool,
    virama: u16,
    rphf: u32,
    pref: u32,
    blwf: u32,
    abvf: u32,
    half: u32,
    pstf: u32,
    init: u32,
}

fn indic(plan: &Plan, face: &Face) -> Indic {
    let config = config(plan.script);
    let old_spec = plan.gsub_tag & 0xFF != b'2' as u32;
    let zero_context = !old_spec && plan.script != Script::Malayalam;
    let virama = if config.virama != 0 && face.pack.has(config.virama) {
        face.pack.glyph(config.virama)
    } else {
        0
    };
    Indic {
        config,
        old_spec,
        zero_context,
        virama,
        rphf: plan.mask1(b"rphf"),
        pref: plan.mask1(b"pref"),
        blwf: plan.mask1(b"blwf"),
        abvf: plan.mask1(b"abvf"),
        half: plan.mask1(b"half"),
        pstf: plan.mask1(b"pstf"),
        init: plan.mask1(b"init"),
    }
}

fn flag(c: u8) -> u64 {
    1u64 << (c & 63)
}

const CONSONANT: u64 = 1 << d::I_C
    | 1 << d::I_CS
    | 1 << d::I_RA
    | 1 << d::I_CM
    | 1 << d::I_V
    | 1 << d::I_PLACEHOLDER
    | 1 << d::I_DOTTEDCIRCLE;
const JOINER: u64 = 1 << d::I_ZWJ | 1 << d::I_ZWNJ;
const MATRA: u64 = 1 << d::I_M | 1 << d::I_MPST;

/// `is_one_of`: not if it ligated.
fn one_of(g: &Glyph, flags: u64) -> bool {
    g.props & P_LIGATED == 0 && flag(g.cat) & flags != 0
}
fn consonant(g: &Glyph) -> bool {
    one_of(g, CONSONANT)
}
fn joiner(g: &Glyph) -> bool {
    one_of(g, JOINER)
}
fn halant(g: &Glyph) -> bool {
    one_of(g, flag(d::I_H))
}

/// Whether any lookup of the `GSUB` stage feature `t` is in would apply to
/// `glyphs` (`hb_indic_would_substitute_feature_t::would_substitute`).
fn would_substitute(
    plan: &Plan,
    face: &Face,
    t: &[u8; 4],
    glyphs: &[u16],
    zero_context: bool,
) -> bool {
    let Some(stage) = plan
        .feature(tag(t))
        .filter(|f| f.index[0] != NONE)
        .map(|f| f.stage[0])
    else {
        return false;
    };
    let g = face.gsub;
    let (Some(fl), Some(ll)) = (off16(g, 0, 6), off16(g, 0, 8)) else {
        return false;
    };
    let lookups = u16be(g, ll);
    let test = |fi: u16| {
        let fat = fl + u16be(g, fl + 2 + fi as usize * 6 + 4) as usize;
        (0..u16be(g, fat + 2) as usize).any(|q| {
            let li = u16be(g, fat + 4 + q * 2);
            li < lookups
                && would_apply(
                    g,
                    ll + u16be(g, ll + 2 + li as usize * 2) as usize,
                    glyphs,
                    zero_context,
                )
        })
    };
    if plan.required[0] != NONE && plan.required_stage[0] == stage && test(plan.required[0]) {
        return true;
    }
    plan.map[..plan.nmap]
        .iter()
        .any(|f| f.stage[0] == stage && f.index[0] != NONE && test(f.index[0]))
}

/// Whether the `GSUB` lookup at `at` would apply to `glyphs` as a whole
/// (`would_apply`).
fn would_apply(t: &[u8], at: usize, glyphs: &[u16], zero_context: bool) -> bool {
    let n = glyphs.len();
    if n == 0 {
        return false;
    }
    let kind = u16be(t, at);
    let subs = u16be(t, at + 4) as usize;
    let g0 = glyphs[0];
    // The lookup's coverage must have the first glyph (HarfBuzz's digest).
    let mut covered = false;
    let mut applies = false;
    for s in 0..subs {
        let mut sub = at + u16be(t, at + 6 + s * 2) as usize;
        let mut k = kind;
        if k == 7 {
            k = u16be(t, sub + 2);
            sub += super::u32be(t, sub + 4) as usize;
        }
        let format = u16be(t, sub);
        let cov_at = match (k, format) {
            (5, 3) => sub + u16be(t, sub + 6) as usize,
            (6, 3) => {
                let back = u16be(t, sub + 2) as usize;
                sub + u16be(t, sub + 4 + back * 2 + 2) as usize
            }
            _ => sub + u16be(t, sub + 2) as usize,
        };
        let ci = coverage(t, cov_at, g0);
        covered |= ci.is_some();
        applies |= match k {
            1..=3 | 8 => n == 1 && ci.is_some(),
            4 => ci.is_some_and(|ci| {
                if ci >= u16be(t, sub + 4) as usize {
                    return false;
                }
                let set = sub + u16be(t, sub + 6 + ci * 2) as usize;
                (0..u16be(t, set) as usize).any(|l| {
                    let lig = set + u16be(t, set + 2 + l * 2) as usize;
                    u16be(t, lig + 2) as usize == n
                        && (1..n).all(|c| u16be(t, lig + 4 + (c - 1) * 2) == glyphs[c])
                })
            }),
            5 | 6 => would_apply_context(t, sub, k == 6, ci, glyphs, zero_context),
            _ => false,
        };
    }
    covered && applies
}

fn would_apply_context(
    t: &[u8],
    at: usize,
    chained: bool,
    ci: Option<usize>,
    glyphs: &[u16],
    zero_context: bool,
) -> bool {
    let g0 = glyphs[0];
    match u16be(t, at) {
        1 => {
            let Some(ci) = ci.filter(|&c| c < u16be(t, at + 4) as usize) else {
                return false;
            };
            let Some(set) = off16(t, at, at + 6 + ci * 2) else {
                return false;
            };
            (0..u16be(t, set) as usize).any(|r| {
                rule_would(
                    t,
                    set + u16be(t, set + 2 + r * 2) as usize,
                    chained,
                    glyphs,
                    zero_context,
                    |a, b| a == b,
                )
            })
        }
        2 => {
            let (in_cd, sets_at) = if chained {
                (at + u16be(t, at + 6) as usize, at + 10)
            } else {
                (at + u16be(t, at + 4) as usize, at + 6)
            };
            let cls = class_of(t, in_cd, g0) as usize;
            if cls >= u16be(t, sets_at) as usize {
                return false;
            }
            let Some(set) = off16(t, at, sets_at + 2 + cls * 2) else {
                return false;
            };
            (0..u16be(t, set) as usize).any(|r| {
                rule_would(
                    t,
                    set + u16be(t, set + 2 + r * 2) as usize,
                    chained,
                    glyphs,
                    zero_context,
                    |want, g| class_of(t, in_cd, g) == want,
                )
            })
        }
        3 => {
            let n = glyphs.len();
            let (input, input_at, empty) = if chained {
                let back = u16be(t, at + 2) as usize;
                let input_at = at + 4 + back * 2;
                let input = u16be(t, input_at) as usize;
                let ahead = u16be(t, input_at + 2 + input * 2) as usize;
                (input, input_at + 2, back == 0 && ahead == 0)
            } else {
                (u16be(t, at + 2) as usize, at + 6, true)
            };
            (!zero_context || !chained || empty)
                && input == n
                && (1..n).all(|k| {
                    coverage(t, at + u16be(t, input_at + k * 2) as usize, glyphs[k]).is_some()
                })
        }
        _ => false,
    }
}

/// Whether a format 1 or 2 rule at `rule` would apply to `glyphs`, `ok`
/// comparing a rule's value with a glyph (`would_match_input`).
fn rule_would(
    t: &[u8],
    rule: usize,
    chained: bool,
    glyphs: &[u16],
    zero_context: bool,
    ok: impl Fn(u16, u16) -> bool,
) -> bool {
    let n = glyphs.len();
    let (input, input_at, empty) = if chained {
        let back = u16be(t, rule) as usize;
        let input_at = rule + 2 + back * 2;
        let input = u16be(t, input_at) as usize;
        let ahead = u16be(t, input_at + 2 + input.saturating_sub(1) * 2) as usize;
        (input, input_at + 2, back == 0 && ahead == 0)
    } else {
        (u16be(t, rule) as usize, rule + 4, true)
    };
    (!zero_context || !chained || empty)
        && input == n
        && (1..n).all(|k| ok(u16be(t, input_at + (k - 1) * 2), glyphs[k]))
}

/// The initial reordering's pause: consonant positions from the face, dotted
/// circles, then each syllable (`initial_reordering_indic`).
fn initial_reordering<G: Store>(plan: &Plan, face: &Face, buf: &mut Glyphs<G>) {
    let ip = indic(plan, face);
    if ip.virama != 0 {
        let v = ip.virama;
        let zc = ip.zero_context;
        for i in 0..buf.len {
            if buf.glyphs[i].pos != d::POS_BASE_C {
                continue;
            }
            let c = buf.glyphs[i].id;
            let ws = |t: &[u8; 4], g: &[u16]| would_substitute(plan, face, t, g, zc);
            let pos = if ws(b"blwf", &[v, c])
                || ws(b"blwf", &[c, v])
                || ws(b"vatu", &[v, c])
                || ws(b"vatu", &[c, v])
            {
                d::POS_BELOW_C
            } else if ws(b"pstf", &[v, c])
                || ws(b"pstf", &[c, v])
                || ws(b"pref", &[v, c])
                || ws(b"pref", &[c, v])
            {
                d::POS_POST_C
            } else {
                d::POS_BASE_C
            };
            buf.glyphs[i].pos = pos;
        }
    }
    insert_dotted_circles(
        face,
        buf,
        d::INDIC_INDIC_BROKEN_CLUSTER,
        d::I_DOTTEDCIRCLE,
        Some(d::I_REPHA),
        Some(d::POS_END),
    );
    let mut start = 0;
    while start < buf.len {
        let s = buf.glyphs[start].syllable;
        let mut end = start + 1;
        while end < buf.len && buf.glyphs[end].syllable == s {
            end += 1;
        }
        match s & 0x0F {
            d::INDIC_INDIC_CONSONANT_SYLLABLE
            | d::INDIC_INDIC_VOWEL_SYLLABLE
            | d::INDIC_INDIC_STANDALONE_CLUSTER
            | d::INDIC_INDIC_BROKEN_CLUSTER => {
                initial_consonant_syllable(plan, face, &ip, buf, start, end)
            }
            _ => {}
        }
        start = end;
    }
}

fn initial_consonant_syllable<G: Store>(
    plan: &Plan,
    face: &Face,
    ip: &Indic,
    buf: &mut Glyphs<G>,
    start: usize,
    end: usize,
) {
    let b = &mut buf.glyphs;
    if plan.script == Script::Kannada
        && start + 3 <= end
        && one_of(&b[start], flag(d::I_RA))
        && one_of(&b[start + 1], flag(d::I_H))
        && one_of(&b[start + 2], flag(d::I_ZWJ))
    {
        buf.merge_clusters(start + 1, start + 3);
        buf.glyphs.swap(start + 1, start + 2);
    }
    let b = &mut buf.glyphs;

    // 1. The base consonant.
    let mut base = end;
    let mut has_reph = false;
    let mut limit = start;
    let mode = ip.config.reph_mode;
    if ip.rphf != 0
        && start + 3 <= end
        && ((mode == IMPLICIT && !joiner(&b[start + 2]))
            || (mode == EXPLICIT && b[start + 2].cat == d::I_ZWJ))
    {
        let g3 = if mode == EXPLICIT { b[start + 2].id } else { 0 };
        let glyphs = [b[start].id, b[start + 1].id, g3];
        if would_substitute(plan, face, b"rphf", &glyphs[..2], ip.zero_context)
            || (mode == EXPLICIT && would_substitute(plan, face, b"rphf", &glyphs, ip.zero_context))
        {
            limit += 2;
            while limit < end && joiner(&b[limit]) {
                limit += 1;
            }
            base = start;
            has_reph = true;
        }
    } else if mode == LOG_REPHA && b[start].cat == d::I_REPHA {
        limit += 1;
        while limit < end && joiner(&b[limit]) {
            limit += 1;
        }
        base = start;
        has_reph = true;
    }
    {
        let mut i = end;
        let mut seen_below = false;
        loop {
            i -= 1;
            if consonant(&b[i]) {
                if b[i].pos != d::POS_BELOW_C && (b[i].pos != d::POS_POST_C || seen_below) {
                    base = i;
                    break;
                }
                if b[i].pos == d::POS_BELOW_C {
                    seen_below = true;
                }
                base = i;
            } else if start < i && b[i].cat == d::I_ZWJ && b[i - 1].cat == d::I_H {
                break;
            }
            if i <= limit {
                break;
            }
        }
    }
    if has_reph && base == start && limit - base <= 2 {
        has_reph = false;
    }

    // 2. Positions.
    for g in &mut b[start..base] {
        g.pos = g.pos.min(d::POS_PRE_C);
    }
    if base < end {
        b[base].pos = d::POS_BASE_C;
    }
    if has_reph {
        b[start].pos = d::POS_RA_TO_BECOME_REPH;
    }
    if ip.old_spec {
        let no_double = plan.script == Script::Kannada;
        for i in base + 1..end {
            if b[i].cat == d::I_H {
                let mut j = end - 1;
                while j > i {
                    if consonant(&b[j]) || (no_double && b[j].cat == d::I_H) {
                        break;
                    }
                    j -= 1;
                }
                if b[j].cat != d::I_H && j > i {
                    let t = b[i];
                    super::move_within(b, i + 1, j + 1, i);
                    b[j] = t;
                }
                break;
            }
        }
    }
    {
        let mut last_pos = d::POS_START;
        for i in start..end {
            let c = b[i].cat;
            if flag(c) & (JOINER | flag(d::I_N) | flag(d::I_RS) | flag(d::I_CM) | flag(d::I_H)) != 0
            {
                b[i].pos = last_pos;
                if c == d::I_H && b[i].pos == d::POS_PRE_M {
                    for j in (start + 1..=i).rev() {
                        if b[j - 1].pos != d::POS_PRE_M {
                            b[i].pos = b[j - 1].pos;
                            break;
                        }
                    }
                }
            } else if b[i].pos != d::POS_SMVD {
                if c == d::I_MPST && i > start && b[i - 1].cat == d::I_SM {
                    b[i - 1].pos = b[i].pos;
                }
                last_pos = b[i].pos;
            }
        }
    }
    {
        let mut last = base;
        for i in base + 1..end {
            if consonant(&b[i]) {
                for j in last + 1..i {
                    if b[j].pos < d::POS_SMVD {
                        b[j].pos = b[i].pos;
                    }
                }
                last = i;
            } else if flag(b[i].cat) & MATRA != 0 {
                last = i;
            }
        }
    }

    // 3. Reorder by position, keeping the original order of equals.
    let syllable = b[start].syllable;
    for i in start..end {
        b[i].syllable = (i - start) as u8;
    }
    for i in start + 1..end {
        let mut j = i;
        while j > start && b[j - 1].pos > b[i].pos {
            j -= 1;
        }
        if j < i {
            let t = b[i];
            super::move_within(b, j, i, j + 1);
            b[j] = t;
        }
    }
    let (mut first_left, mut last_left) = (end, end);
    base = end;
    for i in start..end {
        if b[i].pos == d::POS_BASE_C {
            base = i;
            break;
        } else if b[i].pos == d::POS_PRE_M {
            if first_left == end {
                first_left = i;
            }
            last_left = i;
        }
    }
    if first_left < last_left {
        b[first_left..=last_left].reverse();
        let mut i = first_left;
        for j in first_left..=last_left {
            if flag(b[j].cat) & MATRA != 0 {
                b[i..=j].reverse();
                i = j + 1;
            }
        }
    }
    if ip.old_spec || end - start > 127 {
        buf.merge_clusters(base, end);
    } else {
        for i in base..end {
            if buf.glyphs[i].syllable == 255 {
                continue;
            }
            let (mut min, mut max) = (i, i);
            let mut j = start + buf.glyphs[i].syllable as usize;
            while j != i {
                min = min.min(j);
                max = max.max(j);
                let next = start + buf.glyphs[j].syllable as usize;
                buf.glyphs[j].syllable = 255;
                j = next;
            }
            buf.merge_clusters(base.max(min), max + 1);
        }
    }
    let b = &mut buf.glyphs;
    for g in &mut b[start..end] {
        g.syllable = syllable;
    }

    // 4. Masks.
    let mut i = start;
    while i < end && b[i].pos == d::POS_RA_TO_BECOME_REPH {
        b[i].mask |= ip.rphf;
        i += 1;
    }
    let mut mask = ip.half;
    if !ip.old_spec && !ip.config.blwf_post_only {
        mask |= ip.blwf;
    }
    for g in &mut b[start..base.min(end)] {
        g.mask |= mask;
    }
    let mask = ip.blwf | ip.abvf | ip.pstf;
    for g in &mut b[(base + 1).min(end)..end] {
        g.mask |= mask;
    }
    if ip.old_spec && plan.script == Script::Devanagari {
        let mut i = start;
        while i + 1 < base {
            if b[i].cat == d::I_RA
                && b[i + 1].cat == d::I_H
                && (i + 2 == base || b[i + 2].cat != d::I_ZWJ)
            {
                b[i].mask |= ip.blwf;
                b[i + 1].mask |= ip.blwf;
            }
            i += 1;
        }
    }
    if ip.pref != 0 && base + 2 < end {
        let mut i = base + 1;
        while i + 1 < end {
            let glyphs = [b[i].id, b[i + 1].id];
            if would_substitute(plan, face, b"pref", &glyphs, ip.zero_context) {
                b[i].mask |= ip.pref;
                b[i + 1].mask |= ip.pref;
                break;
            }
            i += 1;
        }
    }
    for i in start + 1..end {
        if joiner(&b[i]) {
            let non_joiner = b[i].cat == d::I_ZWNJ;
            let mut j = i;
            loop {
                j -= 1;
                if non_joiner {
                    b[j].mask &= !ip.half;
                }
                if j <= start || consonant(&b[j]) {
                    break;
                }
            }
        }
    }
}

/// The final reordering's pause (`final_reordering_indic`).
fn final_reordering<G: Store>(plan: &Plan, face: &Face, buf: &mut Glyphs<G>) {
    if buf.len == 0 {
        return;
    }
    let ip = indic(plan, face);
    let mut start = 0;
    while start < buf.len {
        let s = buf.glyphs[start].syllable;
        let mut end = start + 1;
        while end < buf.len && buf.glyphs[end].syllable == s {
            end += 1;
        }
        final_syllable(plan, &ip, buf, start, end);
        start = end;
    }
}

fn final_syllable<G: Store>(
    plan: &Plan,
    ip: &Indic,
    buf: &mut Glyphs<G>,
    start: usize,
    end: usize,
) {
    let script = plan.script;
    let b = &mut buf.glyphs;
    if ip.virama != 0 {
        for g in &mut b[start..end] {
            if g.id == ip.virama && g.props & P_LIGATED != 0 && g.props & P_MULTIPLIED != 0 {
                g.cat = d::I_H;
                g.props &= !(P_LIGATED | P_MULTIPLIED);
            }
        }
    }
    let lig_no_mult = |g: &Glyph| g.props & P_LIGATED != 0 && g.props & P_MULTIPLIED == 0;

    // The base.
    let mut try_pref = ip.pref != 0;
    let mut base = start;
    while base < end {
        if b[base].pos >= d::POS_BASE_C {
            if try_pref && base + 1 < end {
                for i in base + 1..end {
                    if b[i].mask & ip.pref != 0 {
                        if !(b[i].substituted() && lig_no_mult(&b[i])) {
                            base = i;
                            while base < end && halant(&b[base]) {
                                base += 1;
                            }
                            if base < end {
                                b[base].pos = d::POS_BASE_C;
                            }
                            try_pref = false;
                        }
                        break;
                    }
                }
                if base == end {
                    break;
                }
            }
            if script == Script::Malayalam {
                let mut i = base + 1;
                while i < end {
                    while i < end && joiner(&b[i]) {
                        i += 1;
                    }
                    if i == end || !halant(&b[i]) {
                        break;
                    }
                    i += 1;
                    while i < end && joiner(&b[i]) {
                        i += 1;
                    }
                    if i < end && consonant(&b[i]) && b[i].pos == d::POS_BELOW_C {
                        base = i;
                        b[base].pos = d::POS_BASE_C;
                    }
                    i += 1;
                }
            }
            if start < base && b[base].pos > d::POS_BASE_C {
                base -= 1;
            }
            break;
        }
        base += 1;
    }
    if base == end && start < base && one_of(&b[base - 1], flag(d::I_ZWJ)) {
        base -= 1;
    }
    if base < end {
        while start < base && one_of(&b[base], flag(d::I_N) | flag(d::I_H)) {
            base -= 1;
        }
    }

    // Pre-base matras.
    if start + 1 < end && start < base {
        let mut new_pos = if base == end { base - 2 } else { base - 1 };
        if script != Script::Malayalam && script != Script::Tamil {
            loop {
                while new_pos > start && !one_of(&b[new_pos], MATRA | flag(d::I_H)) {
                    new_pos -= 1;
                }
                if halant(&b[new_pos]) && b[new_pos].pos != d::POS_PRE_M {
                    if new_pos + 1 < end && b[new_pos + 1].cat == d::I_ZWJ && new_pos > start {
                        new_pos -= 1;
                        continue;
                    }
                } else {
                    new_pos = start;
                }
                break;
            }
        }
        if start < new_pos && b[new_pos].pos != d::POS_PRE_M {
            let mut i = new_pos;
            while i > start {
                if buf.glyphs[i - 1].pos == d::POS_PRE_M {
                    let old = i - 1;
                    if old < base && base <= new_pos {
                        base -= 1;
                    }
                    let t = buf.glyphs[old];
                    super::move_within(&mut buf.glyphs, old + 1, new_pos + 1, old);
                    buf.glyphs[new_pos] = t;
                    buf.merge_clusters(new_pos, end.min(base + 1));
                    new_pos -= 1;
                }
                i -= 1;
            }
        } else {
            for i in start..base {
                if buf.glyphs[i].pos == d::POS_PRE_M {
                    buf.merge_clusters(i, end.min(base + 1));
                    break;
                }
            }
        }
    }

    // Reph.
    let b = &buf.glyphs;
    if start + 1 < end
        && b[start].pos == d::POS_RA_TO_BECOME_REPH
        && ((b[start].cat == d::I_REPHA) ^ lig_no_mult(&b[start]))
    {
        let reph_pos = ip.config.reph_pos;
        let step2 = |b: &[Glyph]| -> Option<usize> {
            let mut p = start + 1;
            while p < base && !halant(at(b, p)) {
                p += 1;
            }
            if p < base && halant(&b[p]) {
                if p + 1 < base && joiner(at(b, p + 1)) {
                    p += 1;
                }
                return Some(p);
            }
            None
        };
        let mut new = None;
        if reph_pos != REPH_AFTER_POST {
            new = step2(b);
            if new.is_none() && reph_pos == REPH_AFTER_MAIN {
                let mut p = base;
                while p + 1 < end && b[p + 1].pos <= d::POS_AFTER_MAIN {
                    p += 1;
                }
                if p < end {
                    new = Some(p);
                }
            }
            if new.is_none() && reph_pos == REPH_AFTER_SUB {
                let mut p = base;
                while p + 1 < end
                    && !matches!(
                        b[p + 1].pos,
                        d::POS_POST_C | d::POS_AFTER_POST | d::POS_SMVD
                    )
                {
                    p += 1;
                }
                if p < end {
                    new = Some(p);
                }
            }
        }
        if new.is_none() {
            new = step2(b);
        }
        let new_reph = new.unwrap_or_else(|| {
            let mut p = end - 1;
            while p > start && b[p].pos == d::POS_SMVD {
                p -= 1;
            }
            if halant(&b[p]) {
                // The bound moves as `p` does, as HarfBuzz's loop has it.
                let mut i = base + 1;
                while i < p {
                    if flag(b[i].cat) & MATRA != 0 {
                        p -= 1;
                    }
                    i += 1;
                }
            }
            p
        });
        buf.merge_clusters(start, new_reph + 1);
        let reph = buf.glyphs[start];
        super::move_within(&mut buf.glyphs, start + 1, new_reph + 1, start);
        buf.glyphs[new_reph] = reph;
        if start < base && base <= new_reph {
            base -= 1;
        }
    }

    // Pre-base-reordering consonants.
    if try_pref && base + 1 < end {
        for i in base + 1..end {
            if buf.glyphs[i].mask & ip.pref != 0 {
                if lig_no_mult(&buf.glyphs[i]) {
                    let b = &buf.glyphs;
                    let mut new_pos = base;
                    if script != Script::Malayalam && script != Script::Tamil {
                        while new_pos > start && !one_of(&b[new_pos - 1], MATRA | flag(d::I_H)) {
                            new_pos -= 1;
                        }
                    }
                    if new_pos > start
                        && halant(&b[new_pos - 1])
                        && new_pos < end
                        && joiner(&b[new_pos])
                    {
                        new_pos += 1;
                    }
                    let old = i;
                    buf.merge_clusters(new_pos, old + 1);
                    let t = buf.glyphs[old];
                    super::move_within(&mut buf.glyphs, new_pos, old, new_pos + 1);
                    buf.glyphs[new_pos] = t;
                    // HarfBuzz bumps `base` here, but nothing reads it after.
                }
                break;
            }
        }
    }

    // `init` on a pre-base matra at the start of a word.
    let b = &mut buf.glyphs;
    if b[start].pos == d::POS_PRE_M && (start == 0 || !(1..=GC_MN).contains(&b[start - 1].gc)) {
        b[start].mask |= ip.init;
    }
}
