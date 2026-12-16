//! OpenType shaping: a run of characters in one face to positioned
//! glyphs, over the face's `GDEF`, `GSUB`, `GPOS` and `kern` tables as its
//! glyph pack carries them.
//!
//! It is HarfBuzz's (13.1.1) `hb-ot-shape`, which
//! is what the reference browser shapes with, ported step for step:
//!
//! - A plan (`hb-ot-map`): the features of the run's script and direction,
//!   its shaper's and the style's, each given mask bits; their lookups in
//!   stages, sorted and merged, with the shaper's pauses between stages.
//! - Glyphs from the `cmap`, glyph classes from `GDEF` (or from the
//!   characters' General_Category when it has none), feature masks.
//! - `GSUB` then `GPOS`, every lookup type, with HarfBuzz's skipping
//!   iterator (lookup flags, mark filtering sets, joiners and default
//!   ignorables, masks, syllables), ligature component bookkeeping and
//!   attachment chains. A face whose `GPOS` has no `kern` feature for the
//!   script applies its `kern` table instead.
//! - Marks zeroed by `GDEF` as the shaper says; attachment offsets
//!   propagated; default ignorables hidden.
//!
//! Right-to-left runs (`Features::rtl`) are shaped in logical order and
//! positioned for right-to-left drawing, as HarfBuzz positions them before
//! it reverses the buffer: the glyphs stay in logical order here and the
//! caller draws them reversed. Positions are font units; the caller scales
//! them.
//!
//! The complex shapers (Arabic, Indic, the Universal Shaping Engine) are in
//! `shapers.rs`, with their character tables (`shape_data.rs`); a
//! build without `shaping` has none of them, and the compiler refuses it
//! text in the scripts they shape.

#![allow(
    unexpected_cfgs,
    reason = "`shaping` is a feature of the modules that shape; the others that mount shape.rs do not declare it"
)]

use super::abi::contracts::glyph_pack as gp;

/// Grapheme clusters and emoji presentation (UAX #29, UTS #51): which face
/// a cluster is drawn from.
#[path = "segment.rs"]
pub mod segment;

/// The Unicode Bidirectional Algorithm (UAX #9), over the character
/// table's Bidi_Class (`bidi_class`).
#[path = "bidi.rs"]
pub mod bidi;

#[allow(
    clippy::duplicate_mod,
    reason = "fixed.rs is generic types only; shape.rs mounts its own copy so this file stays self-contained"
)]
#[path = "fixed.rs"]
pub mod fixed;
use fixed::Arr;

/// The complex shapers' character tables, generated.
#[cfg(feature = "shaping")]
#[path = "shape_data.rs"]
mod data;

/// The Arabic, Indic and USE shapers.
#[cfg(feature = "shaping")]
#[path = "shapers.rs"]
mod shapers;

/// Whether this build has the complex shapers.
pub const COMPLEX: bool = cfg!(feature = "shaping");

// --- Reading ------------------------------------------------------------

#[inline]
fn u16be(t: &[u8], at: usize) -> u16 {
    match t.get(at..at + 2) {
        Some(s) => u16::from_be_bytes([s[0], s[1]]),
        None => 0,
    }
}

#[inline]
fn i16be(t: &[u8], at: usize) -> i16 {
    u16be(t, at) as i16
}

#[inline]
fn u32be(t: &[u8], at: usize) -> u32 {
    match t.get(at..at + 4) {
        Some(s) => u32::from_be_bytes([s[0], s[1], s[2], s[3]]),
        None => 0,
    }
}

/// An offset from `base`, or `None` for a null offset.
#[inline]
fn off16(t: &[u8], base: usize, at: usize) -> Option<usize> {
    match u16be(t, at) {
        0 => None,
        o => Some(base + o as usize),
    }
}

/// The coverage index of `g`, if covered.
fn coverage(t: &[u8], at: usize, g: u16) -> Option<usize> {
    match u16be(t, at) {
        1 => {
            let n = u16be(t, at + 2) as usize;
            let (mut lo, mut hi) = (0, n);
            while lo < hi {
                let mid = lo.midpoint(hi);
                let v = u16be(t, at + 4 + mid * 2);
                if v == g {
                    return Some(mid);
                }
                if v < g {
                    lo = mid + 1;
                } else {
                    hi = mid;
                }
            }
            None
        }
        2 => {
            let n = u16be(t, at + 2) as usize;
            let (mut lo, mut hi) = (0, n);
            while lo < hi {
                let mid = lo.midpoint(hi);
                let r = at + 4 + mid * 6;
                let (s, e) = (u16be(t, r), u16be(t, r + 2));
                if g < s {
                    hi = mid;
                } else if g > e {
                    lo = mid + 1;
                } else {
                    return Some(u16be(t, r + 4) as usize + (g - s) as usize);
                }
            }
            None
        }
        _ => None,
    }
}

/// The class `g` has in a class definition table (0 when unlisted).
fn class_of(t: &[u8], at: usize, g: u16) -> u16 {
    match u16be(t, at) {
        1 => {
            let start = u16be(t, at + 2);
            let n = u16be(t, at + 4);
            if g >= start && g - start < n {
                u16be(t, at + 6 + (g - start) as usize * 2)
            } else {
                0
            }
        }
        2 => {
            let n = u16be(t, at + 2) as usize;
            let (mut lo, mut hi) = (0, n);
            while lo < hi {
                let mid = lo.midpoint(hi);
                let r = at + 4 + mid * 6;
                let (s, e) = (u16be(t, r), u16be(t, r + 2));
                if g < s {
                    hi = mid;
                } else if g > e {
                    lo = mid + 1;
                } else {
                    return u16be(t, r + 4);
                }
            }
            0
        }
        _ => 0,
    }
}

// --- Features -------------------------------------------------------------

pub const fn tag(b: &[u8; 4]) -> u32 {
    u32::from_be_bytes(*b)
}

/// The features a run is shaped with, and their values (1 on, 0 off; an
/// alternate number for `salt` and the like).
#[derive(Clone, Copy)]
pub struct Features {
    pub tags: Arr<u32, MAX_FEATURES>,
    pub values: Arr<u16, MAX_FEATURES>,
    pub len: usize,
    /// The OpenType language systems to shape with, by their tags, in
    /// the order HarfBuzz tries them (a browser picks them by the text's
    /// `lang`); 0 past the last, none for the default system.
    pub lang: [u32; MAX_LANGS],
    /// The run's direction: right to left at an odd bidi level.
    pub rtl: bool,
}

pub const MAX_FEATURES: usize = 32;
/// The most language systems a language maps to (HarfBuzz's table).
pub const MAX_LANGS: usize = 3;

/// The features a browser applies by default to horizontal text: what
/// HarfBuzz enables whatever the style says, so a setting of one of them
/// to 1 is no setting at all (`shape` passes the others on, as the
/// browser passes the style's).
const DEFAULT_ON: [u32; 17] = [
    tag(b"rvrn"),
    tag(b"ltra"),
    tag(b"ltrm"),
    tag(b"ccmp"),
    tag(b"locl"),
    tag(b"rlig"),
    tag(b"liga"),
    tag(b"clig"),
    tag(b"calt"),
    tag(b"rclt"),
    tag(b"kern"),
    tag(b"mark"),
    tag(b"mkmk"),
    tag(b"curs"),
    tag(b"dist"),
    tag(b"abvm"),
    tag(b"blwm"),
];

impl Features {
    /// The defaults: what `font-feature-settings: normal` with
    /// `font-kerning` and `font-variant-ligatures` at their initial values
    /// gives.
    pub fn defaults() -> Features {
        let mut f = Features {
            tags: Arr([0; MAX_FEATURES]),
            values: Arr([0; MAX_FEATURES]),
            len: 0,
            lang: [0; MAX_LANGS],
            rtl: false,
        };
        for t in DEFAULT_ON {
            f.set(t, 1);
        }
        f
    }

    /// Set a feature, replacing an earlier setting of it.
    pub fn set(&mut self, t: u32, v: u16) {
        for i in 0..self.len {
            if self.tags[i] == t {
                self.values[i] = v;
                return;
            }
        }
        if self.len < MAX_FEATURES {
            self.tags[self.len] = t;
            self.values[self.len] = v;
            self.len += 1;
        }
    }

    pub fn value(&self, t: u32) -> u16 {
        for i in 0..self.len {
            if self.tags[i] == t {
                return self.values[i];
            }
        }
        0
    }
}

// --- Scripts --------------------------------------------------------------

/// The scripts this shaper is complete for, and `Common` for characters
/// that take the script of the text around them. The order to `Braille`
/// is the character table's (`CHAR_SCRIPT`); the complex scripts
/// after it are told by their blocks (`complex_script`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Script {
    Common,
    Latin,
    Greek,
    Cyrillic,
    /// Han, Hiragana and Katakana (OpenType `hani`; both kana are `kana`),
    /// Bopomofo and Hangul syllables: horizontal text that needs no shaper
    /// of its own, mapped through the `cmap` with the default features.
    Han,
    Kana,
    Bopomofo,
    Hangul,
    /// Ethiopic, Hebrew (no joining: HarfBuzz's Hebrew shaper differs from
    /// the default one only in composing marks, which the compiler refuses)
    /// and Braille: the default shaper too.
    Ethiopic,
    Hebrew,
    Braille,
    /// The Arabic shaper's (`shapers.rs`).
    Arabic,
    /// The Indic shaper's, or the USE's for a face with the scripts'
    /// third-generation (`dev3`, ...) tags.
    Devanagari,
    Bengali,
    Gurmukhi,
    Gujarati,
    Oriya,
    Tamil,
    Telugu,
    Kannada,
    Malayalam,
    /// The Universal Shaping Engine's.
    Balinese,
    TaiTham,
    /// A script this shaper does not shape as a browser would (a complex
    /// script not listed here, or one not listed at all).
    Other,
}

/// `Script` by its number in the character table.
const SCRIPTS: [Script; 12] = [
    Script::Common,
    Script::Latin,
    Script::Greek,
    Script::Cyrillic,
    Script::Han,
    Script::Kana,
    Script::Bopomofo,
    Script::Hangul,
    Script::Ethiopic,
    Script::Hebrew,
    Script::Braille,
    Script::Other,
];

/// The script of `cp`: Unicode 18.0.0's `Scripts.txt`, generated into the
/// character table (`char_data.rs`): Common and Inherited are `Common`,
/// Hiragana and Katakana `Kana`, a script not listed `Other`; and so is
/// what HarfBuzz would shape apart in Hangul: its conjoining jamo and tone
/// marks (the Hangul shaper composes them) and its fillers U+3164 and
/// U+FFA0 (default ignorable, hidden). The combining marks (Inherited) are
/// `Common`; the compiler refuses static text with them. A character of a complex script (`Other` in the table)
/// takes its script from its block.
pub fn script_of(cp: u32) -> Script {
    let v = *fixed::at(&segment::chars::CHAR_SCRIPT, segment::char_entry(cp));
    match SCRIPTS.get(v as usize).copied() {
        Some(Script::Other) | None => complex_script(cp),
        Some(s) => s,
    }
}

/// The complex script of a character the table calls `Other`, by its block
/// (the blocks' Common and Inherited characters are not `Other`).
fn complex_script(cp: u32) -> Script {
    match cp {
        0x0600..=0x06FF
        | 0x0750..=0x077F
        | 0x0870..=0x08FF
        | 0xFB50..=0xFDFF
        | 0xFE70..=0xFEFF
        | 0x10EC0..=0x10EFF => Script::Arabic,
        0x0900..=0x097F | 0xA8E0..=0xA8FF => Script::Devanagari,
        0x0980..=0x09FF => Script::Bengali,
        0x0A00..=0x0A7F => Script::Gurmukhi,
        0x0A80..=0x0AFF => Script::Gujarati,
        0x0B00..=0x0B7F => Script::Oriya,
        0x0B80..=0x0BFF => Script::Tamil,
        0x0C00..=0x0C7F => Script::Telugu,
        0x0C80..=0x0CFF => Script::Kannada,
        0x0D00..=0x0D7F => Script::Malayalam,
        0x1B00..=0x1B7F => Script::Balinese,
        0x1A20..=0x1AAF => Script::TaiTham,
        _ => Script::Other,
    }
}

#[allow(
    unused_imports,
    reason = "`classes` is empty in the layout session (feature `session`)"
)]
pub use classes::*;
#[allow(
    unexpected_cfgs,
    reason = "`session` is prism_session's feature; the other modules that mount shape.rs do not declare it"
)]
mod classes {
    /// `cp`'s Bidi_Class (UAX #9; `bidi.rs`'s numbering), from the
    /// character table. Not in the layout session (feature `session`),
    /// whose table has none: the compiler resolves bidi levels
    /// (`document::N_LEVELS`).
    #[cfg(not(feature = "session"))]
    pub fn bidi_class(cp: u32) -> u8 {
        super::segment::chars::CHAR_BIDI[super::segment::char_entry(cp)]
    }
}

/// The shapers (HarfBuzz's `hb_ot_shaper_t`s) this port has.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Shaper {
    Default,
    Arabic,
    Indic,
    Use,
}

impl Script {
    /// OpenType script tags to try, in order (then `DFLT`, `dflt`, `latn`):
    /// HarfBuzz's `hb_ot_all_tags_from_script`, the third and second
    /// generation Indic tags before the first.
    fn tags(self) -> [u32; 3] {
        let one = |t: &[u8; 4]| [tag(t), 0, 0];
        let indic = |t: &[u8; 4], old: &[u8; 4]| {
            let n = tag(t) & !0xFF;
            [n | b'3' as u32, n | b'2' as u32, tag(old)]
        };
        match self {
            Script::Latin => one(b"latn"),
            Script::Greek => one(b"grek"),
            Script::Cyrillic => one(b"cyrl"),
            Script::Han => one(b"hani"),
            Script::Kana => one(b"kana"),
            Script::Bopomofo => one(b"bopo"),
            Script::Hangul => one(b"hang"),
            Script::Ethiopic => one(b"ethi"),
            Script::Hebrew => one(b"hebr"),
            Script::Braille => one(b"brai"),
            Script::Arabic => one(b"arab"),
            Script::Devanagari => indic(b"dev ", b"deva"),
            Script::Bengali => indic(b"bng ", b"beng"),
            Script::Gurmukhi => indic(b"gur ", b"guru"),
            Script::Gujarati => indic(b"gjr ", b"gujr"),
            Script::Oriya => indic(b"ory ", b"orya"),
            Script::Tamil => indic(b"tml ", b"taml"),
            Script::Telugu => indic(b"tel ", b"telu"),
            Script::Kannada => indic(b"knd ", b"knda"),
            Script::Malayalam => indic(b"mlm ", b"mlym"),
            Script::Balinese => one(b"bali"),
            Script::TaiTham => one(b"lana"),
            Script::Common | Script::Other => one(b"DFLT"),
        }
    }

    /// Whether the script is written right to left.
    pub fn rtl(self) -> bool {
        matches!(self, Script::Arabic | Script::Hebrew)
    }

    /// Whether a complex shaper shapes the script (in a face with tables
    /// for it).
    pub fn complex(self) -> bool {
        matches!(
            self,
            Script::Arabic
                | Script::Devanagari
                | Script::Bengali
                | Script::Gurmukhi
                | Script::Gujarati
                | Script::Oriya
                | Script::Tamil
                | Script::Telugu
                | Script::Kannada
                | Script::Malayalam
                | Script::Balinese
                | Script::TaiTham
        )
    }

    /// The shaper HarfBuzz picks for the script, given the script tag its
    /// `GSUB` was read with (`hb_ot_shaper_categorize`).
    fn shaper(self, gsub_tag: u32) -> Shaper {
        let default_tag = gsub_tag == tag(b"DFLT") || gsub_tag == tag(b"latn");
        match self {
            Script::Arabic => Shaper::Arabic,
            Script::Balinese | Script::TaiTham if !default_tag => Shaper::Use,
            Script::Devanagari
            | Script::Bengali
            | Script::Gurmukhi
            | Script::Gujarati
            | Script::Oriya
            | Script::Tamil
            | Script::Telugu
            | Script::Kannada
            | Script::Malayalam
                if !default_tag =>
            {
                if gsub_tag & 0xFF == b'3' as u32 {
                    Shaper::Use
                } else {
                    Shaper::Indic
                }
            }
            _ => Shaper::Default,
        }
    }
}

// --- Colour faces ----------------------------------------------------------

/// Whether `pack` draws `cp` in colour: every glyph of an `rgba8`
/// pack (a colour bitmap strike), and a glyph of a `picture` pack that has
/// a colour drawing (`cglf`; one `font_bake` could not draw is left out).
pub fn colour_for(pack: &gp::Pack, cp: u32) -> bool {
    match pack.format {
        gp::FORMAT_RGBA8 => true,
        gp::FORMAT_PICTURE => pack
            .colour_glyphs()
            .is_some_and(|c| c.position(pack.glyph(cp)).is_some()),
        _ => false,
    }
}

/// The face a grapheme cluster starting with `cp`, presented as `p`
/// (`segment::presentation`), is drawn from: among `order` (faces in the
/// font's fallback order, `pack` giving each one's pack), the first that
/// has `cp` in the style asked for (colour for `Emoji`, not colour for
/// `Text`), as a browser prefers it; else the first that has it at all,
/// with `false` (the style differs). `None` when none has it.
pub fn face_for<'a>(
    order: impl Iterator<Item = u8> + Clone,
    pack: impl Fn(u8) -> Option<gp::Pack<'a>>,
    cp: u32,
    p: segment::Presentation,
) -> Option<(u8, bool)> {
    let want = match p {
        segment::Presentation::Any => None,
        segment::Presentation::Text => Some(false),
        segment::Presentation::Emoji => Some(true),
    };
    let mut first = None;
    for x in order {
        let Some(k) = pack(x).filter(|k| k.has(cp)) else {
            continue;
        };
        match want {
            Some(w) if colour_for(&k, cp) != w => {
                if first.is_none() {
                    first = Some((x, false));
                }
            }
            _ => return Some((x, true)),
        }
    }
    first
}

// --- The face -------------------------------------------------------------

/// A face's tables, as a glyph pack carries them.
#[derive(Clone, Copy)]
pub struct Face<'a> {
    pub pack: gp::Pack<'a>,
    gdef: &'a [u8],
    gsub: &'a [u8],
    gpos: &'a [u8],
    kern: &'a [u8],
}

/// A section of `pack`, empty when it has none: `gp::Pack::section` from
/// one call site. Called four times inline, opt level `z` on Thumb loads
/// its address once through the GOT, which a module cannot use.
#[inline(never)]
fn section<'a>(pack: &gp::Pack<'a>, tag: u32) -> &'a [u8] {
    pack.section(tag).unwrap_or(&[])
}

impl<'a> Face<'a> {
    pub fn new(pack: gp::Pack<'a>) -> Face<'a> {
        Face {
            pack,
            gdef: section(&pack, gp::TAG_GDEF),
            gsub: section(&pack, gp::TAG_GSUB),
            gpos: section(&pack, gp::TAG_GPOS),
            kern: section(&pack, gp::TAG_KERN),
        }
    }

    /// Whether `GDEF` classes the glyphs.
    fn has_classes(&self) -> bool {
        off16(self.gdef, 0, 4).is_some()
    }

    /// Whether it has a `GPOS`, which HarfBuzz applies, lookups or none
    /// (`hb_ot_layout_has_positioning`).
    pub fn has_gpos(&self) -> bool {
        u32be(self.gpos, 0) != 0
    }

    /// HarfBuzz's glyph properties from `GDEF`: base, ligature, or mark
    /// with its mark attachment class in the high byte; 0 unclassified.
    fn glyph_props(&self, g: u16) -> u16 {
        let class = match off16(self.gdef, 0, 4) {
            Some(at) => class_of(self.gdef, at, g),
            None => 0,
        };
        match class {
            1 => P_BASE,
            2 => P_LIGATURE,
            3 => {
                let attach = match off16(self.gdef, 0, 10) {
                    Some(at) => class_of(self.gdef, at, g),
                    None => 0,
                };
                P_MARK | attach << 8
            }
            _ => 0,
        }
    }

    /// Whether `g` is in `GDEF` mark glyph set `set` (GDEF 1.2).
    fn in_mark_set(&self, set: u16, g: u16) -> bool {
        if u16be(self.gdef, 2) < 2 {
            return false;
        }
        let Some(sets) = off16(self.gdef, 0, 12) else {
            return false;
        };
        if set >= u16be(self.gdef, sets + 2) {
            return false;
        }
        let cov = sets + u32be(self.gdef, sets + 4 + set as usize * 4) as usize;
        coverage(self.gdef, cov, g).is_some()
    }

    fn table(&self, gpos: bool) -> &'a [u8] {
        if gpos {
            self.gpos
        } else {
            self.gsub
        }
    }
}

// --- The buffer -----------------------------------------------------------

/// Glyph properties (HarfBuzz's `hb_ot_layout_glyph_props_flags_t`); a
/// mark's attachment class is in the high byte.
const P_BASE: u16 = 0x02;
const P_LIGATURE: u16 = 0x04;
const P_MARK: u16 = 0x08;
const P_SUBSTITUTED: u16 = 0x10;
const P_LIGATED: u16 = 0x20;
const P_MULTIPLIED: u16 = 0x40;
const P_PRESERVE: u16 = 0x70;

/// Character flags (HarfBuzz's `unicode_props`).
const U_IGNORABLE: u8 = 0x01;
const U_HIDDEN: u8 = 0x02;
const U_ZWNJ: u8 = 0x04;
const U_ZWJ: u8 = 0x08;
const U_CONTINUATION: u8 = 0x10;

/// Attachment types.
const ATTACH_MARK: u8 = 1;
const ATTACH_CURSIVE: u8 = 2;

/// Ligature properties: the ligature's id in the top three bits; for a
/// ligature, `IS_LIG_BASE` and its component count; for a mark or a
/// component, its component.
const IS_LIG_BASE: u8 = 0x10;

/// A glyph being shaped.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct Glyph {
    pub id: u16,
    /// The index of the first character this glyph came from. Glyphs stay in
    /// character order; a glyph covers characters up to the next glyph's
    /// cluster.
    pub cluster: u16,
    /// Font units.
    pub x_advance: i32,
    pub y_advance: i32,
    pub x_offset: i32,
    pub y_offset: i32,
    /// The character, before the glyph is mapped.
    cp: u32,
    mask: u32,
    props: u16,
    lig: u8,
    syllable: u8,
    /// The complex shapers' category and position of the character.
    cat: u8,
    pos: u8,
    /// General_Category (HarfBuzz's numbering) and modified combining
    /// class.
    gc: u8,
    mcc: u8,
    uflags: u8,
    /// Attachment: the glyph this one is attached to, relative, and how.
    chain: i16,
    attach: u8,
}

impl Glyph {
    fn is_mark(&self) -> bool {
        self.props & P_MARK != 0
    }
    fn is_base(&self) -> bool {
        self.props & P_BASE != 0
    }
    fn is_ligature(&self) -> bool {
        self.props & P_LIGATURE != 0
    }
    fn multiplied(&self) -> bool {
        self.props & P_MULTIPLIED != 0
    }
    fn substituted(&self) -> bool {
        self.props & P_SUBSTITUTED != 0
    }
    fn lig_id(&self) -> u8 {
        self.lig >> 5
    }
    fn lig_comp(&self) -> u8 {
        if self.lig & IS_LIG_BASE != 0 {
            0
        } else {
            self.lig & 0x0F
        }
    }
    fn lig_num_comps(&self) -> u8 {
        if self.is_ligature() && self.lig & IS_LIG_BASE != 0 {
            self.lig & 0x0F
        } else {
            1
        }
    }
    /// A default ignorable character not substituted.
    fn ignorable(&self) -> bool {
        self.uflags & U_IGNORABLE != 0 && !self.substituted()
    }
    fn is_zwnj(&self) -> bool {
        self.uflags & U_ZWNJ != 0
    }
    fn is_zwj(&self) -> bool {
        self.uflags & U_ZWJ != 0
    }
    #[cfg(feature = "shaping")]
    fn unicode_mark(&self) -> bool {
        matches!(self.gc, GC_MC | GC_ME | GC_MN)
    }
}

/// A run's glyphs: a `Buffer<N>` holds `N`, a `Run` borrows a buffer's of
/// any capacity. The shaper is generic over them: a module that shapes
/// into buffers of more than one size shapes each as a `Run`
/// (`shape_run`), so it builds one copy of the shaper, where one that
/// shapes into one size (`shape`) keeps its capacity a constant.
pub struct Glyphs<G> {
    pub glyphs: Ix<G>,
    pub len: usize,
    /// Set when the run had more glyphs than the buffer holds; the rest are
    /// dropped.
    pub overflowed: bool,
    serial: u32,
}

/// A run's glyphs, `N` of them at most.
pub type Buffer<const N: usize> = Glyphs<[Glyph; N]>;

/// A run being shaped, in a `Buffer` of any capacity.
pub type Run<'b> = Glyphs<&'b mut [Glyph]>;

impl<const N: usize> Buffer<N> {
    pub const fn new() -> Buffer<N> {
        Glyphs {
            glyphs: Ix([Glyph {
                id: 0,
                cluster: 0,
                x_advance: 0,
                y_advance: 0,
                x_offset: 0,
                y_offset: 0,
                cp: 0,
                mask: 0,
                props: 0,
                lig: 0,
                syllable: 0,
                cat: 0,
                pos: 0,
                gc: 0,
                mcc: 0,
                uflags: 0,
                chain: 0,
                attach: 0,
            }; N]),
            len: 0,
            overflowed: false,
            serial: 0,
        }
    }

    pub fn as_slice(&self) -> &[Glyph] {
        &self.glyphs[..self.len]
    }
}

impl<const N: usize> Default for Buffer<N> {
    fn default() -> Self {
        Self::new()
    }
}

/// The glyph array of a run: a buffer's own (`[Glyph; N]`), or one of any
/// capacity borrowed (a `Run`'s).
pub trait Store {
    fn all(&self) -> &[Glyph];
    fn all_mut(&mut self) -> &mut [Glyph];
}

impl<const N: usize> Store for [Glyph; N] {
    #[inline(always)]
    fn all(&self) -> &[Glyph] {
        self
    }
    #[inline(always)]
    fn all_mut(&mut self) -> &mut [Glyph] {
        self
    }
}

impl Store for &mut [Glyph] {
    #[inline(always)]
    fn all(&self) -> &[Glyph] {
        self
    }
    #[inline(always)]
    fn all_mut(&mut self) -> &mut [Glyph] {
        self
    }
}

/// A run's glyph array, indexed as `Arr` indexes it.
#[repr(transparent)]
pub struct Ix<A: ?Sized>(A);

impl<A: ?Sized + Store> core::ops::Deref for Ix<A> {
    type Target = [Glyph];
    #[inline(always)]
    fn deref(&self) -> &[Glyph] {
        self.0.all()
    }
}

impl<A: ?Sized + Store> core::ops::DerefMut for Ix<A> {
    #[inline(always)]
    fn deref_mut(&mut self) -> &mut [Glyph] {
        self.0.all_mut()
    }
}

impl<A: ?Sized + Store, I: core::slice::SliceIndex<[Glyph]>> core::ops::Index<I> for Ix<A> {
    type Output = I::Output;
    #[inline(always)]
    fn index(&self, i: I) -> &I::Output {
        match self.0.all().get(i) {
            Some(v) => v,
            None => fixed::out_of_range(),
        }
    }
}

impl<A: ?Sized + Store, I: core::slice::SliceIndex<[Glyph]>> core::ops::IndexMut<I> for Ix<A> {
    #[inline(always)]
    fn index_mut(&mut self, i: I) -> &mut I::Output {
        match self.0.all_mut().get_mut(i) {
            Some(v) => v,
            None => fixed::out_of_range(),
        }
    }
}

impl<G: Store> Glyphs<G> {
    /// Make room for `n` glyphs at `at`, copies of the glyph there; how
    /// many it made (fewer when the buffer is full).
    fn insert(&mut self, at: usize, n: usize) -> usize {
        let n = n.min(self.glyphs.len() - self.len);
        if n == 0 {
            self.overflowed = true;
            return 0;
        }
        move_within(&mut self.glyphs, at, self.len, at + n);
        self.len += n;
        let g = self.glyphs[at + n];
        for slot in &mut self.glyphs[at..at + n] {
            *slot = g;
        }
        n
    }

    /// Remove the glyph at `at`.
    fn remove(&mut self, at: usize) {
        move_within(&mut self.glyphs, at + 1, self.len, at);
        self.len -= 1;
    }

    /// A new ligature id (HarfBuzz's `_hb_allocate_lig_id`).
    fn lig_id(&mut self) -> u8 {
        loop {
            let s = if self.serial == 0 {
                self.serial = 2;
                1
            } else {
                self.serial += 1;
                self.serial - 1
            };
            if s & 7 != 0 {
                return (s & 7) as u8;
            }
        }
    }

    /// Give glyphs `start..end` one cluster, the least of theirs, and the
    /// glyphs around them that shared one of theirs
    /// (`hb_buffer_t::merge_clusters`).
    fn merge_clusters(&mut self, mut start: usize, mut end: usize) {
        if end <= start + 1 {
            return;
        }
        let mut cluster = self.glyphs[start].cluster;
        for g in &self.glyphs[start + 1..end] {
            cluster = cluster.min(g.cluster);
        }
        while end < self.len && self.glyphs[end - 1].cluster == self.glyphs[end].cluster {
            end += 1;
        }
        while start > 0 && self.glyphs[start - 1].cluster == self.glyphs[start].cluster {
            start -= 1;
        }
        for g in &mut self.glyphs[start..end] {
            g.cluster = cluster;
        }
    }
}

/// `v[from..to]` moved to start at `dest`, as `copy_within` does (whose
/// panic message would be a table of pointers in a PIC module).
fn move_within<T: Copy>(v: &mut [T], from: usize, to: usize, dest: usize) {
    if dest <= from {
        for k in 0..to.saturating_sub(from) {
            *fixed::at_mut(v, dest + k) = *fixed::at(v, from + k);
        }
    } else {
        for k in (0..to.saturating_sub(from)).rev() {
            *fixed::at_mut(v, dest + k) = *fixed::at(v, from + k);
        }
    }
}

// --- Characters -------------------------------------------------------------

/// General_Category values the shaper tests (HarfBuzz's numbering, as
/// `shape_data.rs` has it).
const GC_LO: u8 = 7;
const GC_MC: u8 = 10;
const GC_ME: u8 = 11;
const GC_MN: u8 = 12;
const GC_ND: u8 = 13;
#[cfg(feature = "shaping")]
const GC_SO: u8 = 26;

/// `cp`'s General_Category and modified combining class, and the complex
/// shapers' table row: from `shape_data.rs` for its blocks; elsewhere the
/// combining marks are `Mn` and the digits `Nd`.
fn char_props(cp: u32) -> (u8, u8) {
    #[cfg(feature = "shaping")]
    {
        use data as d;
        let row = prop_row(cp);
        let gc = *fixed::at(&d::PROP_GC, row);
        if gc != GC_SO {
            return (gc, *fixed::at(&d::PROP_MCC, row));
        }
    }
    let gc = if combining(cp) || matches!(cp, 0xFE00..=0xFE0F | 0xE0100..=0xE01EF) {
        GC_MN
    } else if (0x30..=0x39).contains(&cp) {
        GC_ND
    } else {
        GC_LO
    };
    (gc, 0)
}

/// `cp`'s row in `shape_data.rs`'s property palette.
#[cfg(feature = "shaping")]
fn prop_row(cp: u32) -> usize {
    use data as d;
    let cp = cp.min(0x10_FFFF);
    if cp < 0x1_0000 {
        let b = (cp >> 8) as usize;
        let lo = *fixed::at(&d::PROP_BLOCKS, b) as usize;
        let rows = fixed::at(
            &d::PROP_LOW,
            lo..*fixed::at(&d::PROP_BLOCKS, b + 1) as usize,
        );
        *fixed::at(
            &d::PROP_ROW,
            lo + rows.partition_point(|&l| l as u32 <= cp & 0xFF) - 1,
        ) as usize
    } else {
        let p = (cp >> 16) as usize;
        let lo = *fixed::at(&d::PROP_PLANES, p) as usize;
        let rows = fixed::at(
            &d::PROP_SUP_LOW,
            lo..*fixed::at(&d::PROP_PLANES, p + 1) as usize,
        );
        *fixed::at(
            &d::PROP_SUP_ROW,
            lo + rows.partition_point(|&l| l as u32 <= cp & 0xFFFF) - 1,
        ) as usize
    }
}

/// Whether HarfBuzz takes `cp` for a default ignorable
/// (`hb_unicode_funcs_t::is_default_ignorable`).
fn default_ignorable(cp: u32) -> bool {
    matches!(
        cp,
        0xAD | 0x34F
            | 0x61C
            | 0x17B4..=0x17B5
            | 0x180B..=0x180E
            | 0x200B..=0x200F
            | 0x202A..=0x202E
            | 0x2060..=0x206F
            | 0xFE00..=0xFE0F
            | 0xFEFF
            | 0xFFF0..=0xFFF8
            | 0x1D173..=0x1D17A
            | 0xE0000..=0xE0FFF
    )
}

/// A glyph for character `cp`, its properties set as HarfBuzz's
/// `_hb_glyph_info_set_unicode_props` sets them.
fn char_glyph(cp: u32, cluster: u16) -> Glyph {
    let (gc, mcc) = char_props(cp);
    let mut flags = 0;
    if default_ignorable(cp) {
        flags |= U_IGNORABLE;
        match cp {
            0x200C => flags |= U_ZWNJ,
            0x200D => flags |= U_ZWJ,
            0x180B..=0x180D | 0x180F | 0xE0020..=0xE007F | 0x34F => flags |= U_HIDDEN,
            _ => {}
        }
    }
    let mark = matches!(gc, GC_MC | GC_ME | GC_MN);
    if mark {
        flags |= U_CONTINUATION;
    }
    Glyph {
        cp,
        cluster,
        gc,
        mcc: if mark { mcc } else { 0 },
        uflags: flags,
        ..Glyph::default()
    }
}

// --- Plans ----------------------------------------------------------------

/// Feature flags (HarfBuzz's `hb_ot_map_feature_flags_t`).
const F_GLOBAL: u8 = 0x01;
const F_HAS_FALLBACK: u8 = 0x02;
const F_MANUAL_ZWNJ: u8 = 0x04;
const F_MANUAL_ZWJ: u8 = 0x08;
#[allow(
    dead_code,
    reason = "the Indic and USE features ask for manual joiners; a build without `shaping` has no complex shaper"
)]
const F_MANUAL_JOINERS: u8 = F_MANUAL_ZWNJ | F_MANUAL_ZWJ;
#[allow(
    dead_code,
    reason = "per-syllable lookups are the Indic and USE shapers' only; a build without `shaping` has neither"
)]
const F_PER_SYLLABLE: u8 = 0x40;

/// A lookup's flags in a plan.
const L_AUTO_ZWNJ: u8 = 0x01;
const L_AUTO_ZWJ: u8 = 0x02;
const L_PER_SYLLABLE: u8 = 0x08;

/// Most features one plan has.
const MAX_MAP: usize = 48;
/// Most stages a table's lookups are applied in.
const MAX_STAGES: usize = 32;
/// The global mask bit.
const GLOBAL_BIT: u32 = 1 << 31;

/// A feature asked for, before the plan is made.
#[derive(Clone, Copy, Default)]
struct Info {
    tag: u32,
    max: u16,
    default: u16,
    flags: u8,
    stage: [u8; 2],
    seq: u8,
}

/// The features a shaper asks for, and the stages and pauses of its two
/// tables (`hb_ot_map_builder_t`).
pub struct Builder {
    infos: Arr<Info, MAX_MAP>,
    n: usize,
    stage: [u8; 2],
    pauses: [Arr<u8, MAX_STAGES>; 2],
}

impl Builder {
    /// `add_feature`: `F_GLOBAL` in `flags` enables it.
    fn add(&mut self, t: u32, flags: u8, value: u16) {
        if self.n == MAX_MAP {
            return;
        }
        self.infos[self.n] = Info {
            tag: t,
            max: value,
            default: if flags & F_GLOBAL != 0 { value } else { 0 },
            flags,
            stage: self.stage,
            seq: self.n as u8,
        };
        self.n += 1;
    }

    fn enable(&mut self, t: &[u8; 4], flags: u8) {
        self.add(tag(t), flags | F_GLOBAL, 1);
    }

    /// End a stage of table `table` (0 `GSUB`, 1 `GPOS`) with pause `id`
    /// (0: none; the complex shapers' otherwise).
    fn pause(&mut self, table: usize, id: u8) {
        let s = self.stage[table] as usize;
        if s < MAX_STAGES - 1 {
            self.pauses[table][s] = id;
            self.stage[table] += 1;
        }
    }
}

/// A feature of a plan (`hb_ot_map_t::feature_map_t`).
#[derive(Clone, Copy, Default)]
struct FeatureMap {
    tag: u32,
    /// Its index in each table's feature list (`NONE`: not there).
    index: [u16; 2],
    stage: [u8; 2],
    flags: u8,
    shift: u8,
    mask: u32,
}

const NONE: u16 = 0xFFFF;

/// A run's plan (`hb_ot_shape_plan_t`).
pub struct Plan {
    map: Arr<FeatureMap, MAX_MAP>,
    nmap: usize,
    global_mask: u32,
    stages: [u8; 2],
    pauses: [Arr<u8, MAX_STAGES>; 2],
    /// Each table's language system (its offset), required feature and the
    /// stage it applies in.
    langsys: [Option<usize>; 2],
    required: [u16; 2],
    required_stage: [u8; 2],
    /// The script tag `GSUB` was read with.
    #[allow(
        dead_code,
        reason = "the Indic shaper reads the GSUB script tag; a build without `shaping` has none"
    )]
    gsub_tag: u32,
    pub script: Script,
    pub shaper: Shaper,
    pub rtl: bool,
    apply_gpos: bool,
    apply_kern: bool,
    fallback_classes: bool,
}

/// Where `t`'s (a `GSUB` or `GPOS`) script table for `script` starts, and
/// the tag it has: the run's script's, else `DFLT`, `dflt`, `latn`, as
/// HarfBuzz picks one (`hb_ot_layout_table_select_script`).
fn script_table(t: &[u8], script: Script) -> Option<(usize, u32)> {
    let sl = off16(t, 0, 4)?;
    let n = u16be(t, sl) as usize;
    let find = |want: u32| (0..n).find(|&k| want != 0 && u32be(t, sl + 2 + k * 6) == want);
    let [a, b, c] = script.tags();
    for want in [a, b, c, tag(b"DFLT"), tag(b"dflt"), tag(b"latn")] {
        if let Some(k) = find(want) {
            return Some((sl + u16be(t, sl + 2 + k * 6 + 4) as usize, want));
        }
    }
    None
}

/// The first of language systems `lang` (0 past the last) the script
/// table at `script_at` has, else its `dflt` one, else its default one
/// (`hb_ot_layout_script_select_language`).
fn lang_table(t: &[u8], script_at: usize, lang: &[u32; MAX_LANGS]) -> Option<usize> {
    let find = |want: u32| {
        (0..u16be(t, script_at + 2) as usize)
            .map(|k| script_at + 4 + k * 6)
            .find(|&rec| u32be(t, rec) == want)
    };
    let asked = lang
        .iter()
        .take_while(|&&l| l != 0)
        .find_map(|&l| find(l))
        .or_else(|| find(tag(b"dflt")));
    match asked {
        Some(rec) => off16(t, script_at, rec + 4),
        None => off16(t, script_at, script_at),
    }
}

/// The index in its table's feature list of the language system's first
/// feature tagged `want`.
fn find_feature(t: &[u8], langsys: Option<usize>, want: u32) -> u16 {
    let (Some(ls), Some(fl)) = (langsys, off16(t, 0, 6)) else {
        return NONE;
    };
    let nf = u16be(t, fl);
    for q in 0..u16be(t, ls + 4) as usize {
        let fi = u16be(t, ls + 6 + q * 2);
        if fi < nf && u32be(t, fl + 2 + fi as usize * 6) == want {
            return fi;
        }
    }
    NONE
}

impl Plan {
    /// The plan for a run of `script` in `face` with `features`
    /// (`hb_ot_shape_plan_t::init0`, `hb_ot_shape_collect_features`,
    /// `hb_ot_map_builder_t::compile`).
    fn new(face: &Face, script: Script, features: &Features) -> Plan {
        let mut langsys = [None, None];
        let mut gsub_tag = 0;
        for (k, slot) in langsys.iter_mut().enumerate() {
            let t = face.table(k == 1);
            if let Some((at, tg)) = script_table(t, script) {
                *slot = lang_table(t, at, &features.lang);
                if k == 0 {
                    gsub_tag = tg;
                }
            }
        }
        let shaper = if COMPLEX {
            script.shaper(gsub_tag)
        } else {
            Shaper::Default
        };
        let mut b = Builder {
            infos: Arr([Info::default(); MAX_MAP]),
            n: 0,
            stage: [0, 0],
            pauses: [Arr([0; MAX_STAGES]), Arr([0; MAX_STAGES])],
        };
        b.enable(b"rvrn", 0);
        b.pause(0, 0);
        if features.rtl {
            b.enable(b"rtla", 0);
            b.add(tag(b"rtlm"), 0, 1);
        } else {
            b.enable(b"ltra", 0);
            b.enable(b"ltrm", 0);
        }
        b.add(tag(b"frac"), 0, 1);
        b.add(tag(b"numr"), 0, 1);
        b.add(tag(b"dnom"), 0, 1);
        #[cfg(feature = "shaping")]
        shapers::collect_features(shaper, &mut b, |t| {
            find_feature(face.gsub, langsys[0], t) != NONE
                || find_feature(face.gpos, langsys[1], t) != NONE
        });
        for t in [tag(b"abvm"), tag(b"blwm"), tag(b"ccmp"), tag(b"locl")] {
            b.add(t, F_GLOBAL, 1);
        }
        b.enable(b"mark", F_MANUAL_ZWNJ | F_MANUAL_ZWJ);
        b.enable(b"mkmk", F_MANUAL_ZWNJ | F_MANUAL_ZWJ);
        b.enable(b"rlig", 0);
        for t in [tag(b"calt"), tag(b"clig"), tag(b"curs"), tag(b"dist")] {
            b.add(t, F_GLOBAL, 1);
        }
        b.enable(b"kern", F_HAS_FALLBACK);
        b.enable(b"liga", 0);
        b.enable(b"rclt", 0);
        // The style's features: those it sets otherwise than the defaults.
        for i in 0..features.len {
            let (t, v) = (features.tags[i], features.values[i]);
            #[allow(
                clippy::manual_contains,
                reason = "slice::contains links memchr, which a PIC module cannot (default features)"
            )]
            if !(v == 1 && DEFAULT_ON.iter().any(|&d| d == t)) {
                b.add(t, F_GLOBAL, v);
            }
        }
        #[cfg(feature = "shaping")]
        shapers::override_features(shaper, &mut b);

        let mut plan = Plan {
            map: Arr([FeatureMap::default(); MAX_MAP]),
            nmap: 0,
            global_mask: GLOBAL_BIT,
            stages: [0, 0],
            pauses: [Arr([0; MAX_STAGES]), Arr([0; MAX_STAGES])],
            langsys,
            required: [NONE, NONE],
            required_stage: [0, 0],
            gsub_tag,
            script,
            shaper,
            rtl: features.rtl,
            apply_gpos: false,
            apply_kern: false,
            fallback_classes: !face.has_classes(),
        };
        plan.compile(face, &mut b);

        let kern = plan.feature(tag(b"kern"));
        let has_gpos_kern = kern.is_some_and(|f| f.index[1] != NONE);
        plan.apply_gpos = face.has_gpos();
        if (!has_gpos_kern || !plan.apply_gpos) && u16be(face.kern, 2) > 0 {
            plan.apply_kern = fallback_position(shaper);
        }
        plan
    }

    fn compile(&mut self, face: &Face, b: &mut Builder) {
        for k in 0..2 {
            if let Some(ls) = self.langsys[k] {
                let t = face.table(k == 1);
                let fl = off16(t, 0, 6).map_or(0, |fl| u16be(t, fl));
                let r = u16be(t, ls + 2);
                if r < fl {
                    self.required[k] = r;
                }
            }
        }
        // Sort by tag (then order asked) and merge duplicates.
        let infos = &mut b.infos[..b.n];
        for i in 1..infos.len() {
            let mut j = i;
            while j > 0 && (infos[j - 1].tag, infos[j - 1].seq) > (infos[j].tag, infos[j].seq) {
                infos.swap(j - 1, j);
                j -= 1;
            }
        }
        let mut n = 0usize;
        for i in 0..infos.len() {
            if n > 0 && infos[i].tag == fixed::at(infos, n - 1).tag {
                let (fi, fj) = (infos[i], fixed::at_mut(infos, n - 1));
                if fi.flags & F_GLOBAL != 0 {
                    fj.flags |= F_GLOBAL;
                    fj.max = fi.max;
                    fj.default = fi.default;
                } else {
                    fj.flags &= !F_GLOBAL;
                    fj.max = fj.max.max(fi.max);
                }
                fj.flags |= fi.flags & F_HAS_FALLBACK;
                fj.stage[0] = fj.stage[0].min(fi.stage[0]);
                fj.stage[1] = fj.stage[1].min(fi.stage[1]);
            } else {
                *fixed::at_mut(infos, n) = infos[i];
                n += 1;
            }
        }
        // Allocate mask bits.
        let mut next_bit = 2u32;
        for info in fixed::at(infos, ..n) {
            let global1 = info.flags & F_GLOBAL != 0 && info.max == 1;
            let bits = if global1 {
                0
            } else {
                (16 - info.max.leading_zeros()).min(8)
            };
            if info.max == 0 || next_bit + bits >= 31 {
                continue;
            }
            let mut index = [NONE; 2];
            for (k, slot) in index.iter_mut().enumerate() {
                let t = face.table(k == 1);
                if self.required[k] != NONE
                    && off16(t, 0, 6).is_some_and(|fl| {
                        u32be(t, fl + 2 + self.required[k] as usize * 6) == info.tag
                    })
                {
                    self.required_stage[k] = info.stage[k];
                }
                *slot = find_feature(t, self.langsys[k], info.tag);
            }
            let found = index[0] != NONE || index[1] != NONE;
            if (!found && info.flags & F_HAS_FALLBACK == 0) || self.nmap == MAX_MAP {
                continue;
            }
            let mut flags = 0;
            if info.flags & F_MANUAL_ZWNJ == 0 {
                flags |= L_AUTO_ZWNJ;
            }
            if info.flags & F_MANUAL_ZWJ == 0 {
                flags |= L_AUTO_ZWJ;
            }
            #[cfg(feature = "shaping")]
            if info.flags & F_PER_SYLLABLE != 0 {
                flags |= L_PER_SYLLABLE;
            }
            let (shift, mask) = if global1 {
                (31, GLOBAL_BIT)
            } else {
                let m = (1u32 << (next_bit + bits)) - (1u32 << next_bit);
                let s = next_bit;
                next_bit += bits;
                self.global_mask |= ((info.default as u32) << s) & m;
                (s as u8, m)
            };
            self.map[self.nmap] = FeatureMap {
                tag: info.tag,
                index,
                stage: info.stage,
                flags,
                shift,
                mask,
            };
            self.nmap += 1;
        }
        b.pause(0, 0);
        b.pause(1, 0);
        self.stages = b.stage;
        self.pauses = b.pauses;
    }

    fn feature(&self, t: u32) -> Option<&FeatureMap> {
        self.map[..self.nmap].iter().find(|f| f.tag == t)
    }

    /// A feature's mask (0 when the plan does not have it).
    pub fn mask(&self, t: &[u8; 4]) -> u32 {
        self.feature(tag(t)).map_or(0, |f| f.mask)
    }

    /// A feature's mask for value 1 (`get_1_mask`).
    pub fn mask1(&self, t: &[u8; 4]) -> u32 {
        self.mask1_of(tag(t))
    }

    /// `mask1` by tag.
    pub fn mask1_of(&self, t: u32) -> u32 {
        self.feature(t).map_or(0, |f| (1u32 << f.shift) & f.mask)
    }

    /// Whether `GSUB` has feature `t` for the run.
    #[allow(
        dead_code,
        reason = "the Indic shaper's `would_substitute` reads a feature's GSUB index; a build without `shaping` has none"
    )]
    fn gsub_index(&self, t: &[u8; 4]) -> u16 {
        self.feature(tag(t)).map_or(NONE, |f| f.index[0])
    }
}

/// Whether the shaper positions marks itself when a face has no `GPOS`
/// (`fallback_position`), which is also whether it applies a `kern` table.
fn fallback_position(s: Shaper) -> bool {
    matches!(s, Shaper::Default | Shaper::Arabic)
}

/// How the shaper zeroes marks' advances: 0 never, 1 before `GPOS`, 2
/// after.
fn zero_marks(s: Shaper) -> u8 {
    match s {
        Shaper::Indic => 0,
        Shaper::Use => 1,
        Shaper::Default | Shaper::Arabic => 2,
    }
}

// --- Applying lookups --------------------------------------------------------

/// Lookup flags.
const RIGHT_TO_LEFT: u32 = 0x0001;
const IGNORE_MARKS: u32 = 0x0008;
const IGNORE_FLAGS: u32 = 0x000E;
const USE_MARK_FILTERING_SET: u32 = 0x0010;
const MARK_ATTACHMENT_TYPE: u32 = 0xFF00;

/// Most lookup applications one plan stage holds.
const MAX_LOOKUPS: usize = 512;
/// Most glyphs a contextual rule matches (`HB_MAX_CONTEXT_LENGTH`).
const MAX_CONTEXT: usize = 64;
/// How deep contextual lookups may nest (`HB_MAX_NESTING_LEVEL`).
const MAX_NESTING: usize = 64;

/// Most glyphs the contextual rules being applied, one in another, hold
/// the places of.
const MAX_NESTED: usize = 4 * MAX_CONTEXT;

/// A contextual rule being applied (`Ctx::run_rules`).
#[derive(Clone, Copy, Default)]
struct Rule {
    /// Its nested lookups still to apply: where they are, how many.
    records: u32,
    left: u16,
    /// The glyphs it matched, in `Nest::places`: the first, and how many.
    first: u16,
    count: u16,
    /// Which of them the lookup being applied is at, and how many glyphs
    /// the buffer had before it.
    at: u16,
    len: u16,
    /// Where its match ends.
    end: u16,
    /// The props of the lookup it is in.
    props: u32,
}

/// The contextual rules being applied, each nested in the one before it,
/// and the places of the glyphs they matched: one for a run's tables, so
/// that a lookup costs nothing to start.
struct Nest {
    rules: Arr<Rule, MAX_NESTING>,
    open: usize,
    places: Arr<u16, MAX_NESTED>,
}

impl Nest {
    fn new() -> Nest {
        Nest {
            rules: Arr([Rule::default(); MAX_NESTING]),
            open: 0,
            places: Arr([0; MAX_NESTED]),
        }
    }
}

/// Whether a skipping iterator skips a glyph (`may_skip_t`).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Skip {
    No,
    Yes,
    Maybe,
}

/// What a skipping iterator makes of a glyph (`match_t`).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Step {
    Match,
    NotMatch,
    Skip,
}

/// A skipping iterator's settings (`matcher_t`).
#[derive(Clone, Copy)]
struct Matcher {
    props: u32,
    mask: u32,
    ignore_zwnj: bool,
    ignore_zwj: bool,
    ignore_hidden: bool,
    per_syllable: bool,
    syllable: u8,
}

/// A table being applied: `GSUB` or `GPOS` (`hb_ot_apply_context_t`).
struct Ctx<'f, 'a, G: Store> {
    face: &'f Face<'a>,
    t: &'a [u8],
    gpos: bool,
    buf: &'f mut Glyphs<G>,
    /// The cursor: glyphs before it are done (HarfBuzz's output buffer),
    /// from it on to be done.
    idx: usize,
    lookups: usize,
    nest: &'f mut Nest,
    ops: i32,
    props: u32,
    mask: u32,
    auto_zwnj: bool,
    auto_zwj: bool,
    per_syllable: bool,
    rtl: bool,
}

impl<'f, 'a, G: Store> Ctx<'f, 'a, G> {
    fn new(
        face: &'f Face<'a>,
        gpos: bool,
        buf: &'f mut Glyphs<G>,
        nest: &'f mut Nest,
        rtl: bool,
    ) -> Self {
        let t = face.table(gpos);
        let lookups = off16(t, 0, 8).map_or(0, |l| u16be(t, l) as usize);
        let ops = (buf.len as i32 * 64).max(16384);
        Ctx {
            face,
            t,
            gpos,
            buf,
            idx: 0,
            lookups,
            nest,
            ops,
            props: 0,
            mask: 1,
            auto_zwnj: true,
            auto_zwj: true,
            per_syllable: false,
            rtl,
        }
    }

    /// Where lookup `index` starts, and its props (flags, and its mark
    /// filtering set in the high half).
    fn lookup(&self, index: u16) -> Option<(usize, u32)> {
        if index as usize >= self.lookups {
            return None;
        }
        let list = off16(self.t, 0, 8)?;
        let at = list + u16be(self.t, list + 2 + index as usize * 2) as usize;
        let flags = u16be(self.t, at + 2) as u32;
        let subs = u16be(self.t, at + 4) as usize;
        let filter = if flags & USE_MARK_FILTERING_SET != 0 {
            u16be(self.t, at + 6 + subs * 2) as u32
        } else {
            0
        };
        Some((at, flags | filter << 16))
    }

    /// `check_glyph_property`: whether lookup props `props` take glyph `g`.
    fn takes(&self, g: &Glyph, props: u32) -> bool {
        let p = g.props as u32;
        if p & props & IGNORE_FLAGS != 0 {
            return false;
        }
        if p & P_MARK as u32 != 0 {
            if props & USE_MARK_FILTERING_SET != 0 {
                return self.face.in_mark_set((props >> 16) as u16, g.id);
            }
            if props & MARK_ATTACHMENT_TYPE != 0 {
                return props & MARK_ATTACHMENT_TYPE == p & MARK_ATTACHMENT_TYPE;
            }
        }
        true
    }

    /// The iterator for input (`context` false) or context glyphs at the
    /// cursor.
    fn matcher(&self, context: bool) -> Matcher {
        let syllable = if self.idx < self.buf.len {
            self.buf.glyphs[self.idx].syllable
        } else {
            0
        };
        Matcher {
            props: self.props,
            mask: if context { u32::MAX } else { self.mask },
            ignore_zwnj: self.gpos || (context && self.auto_zwnj),
            ignore_zwj: context || self.auto_zwj,
            ignore_hidden: self.gpos,
            per_syllable: !self.gpos && self.per_syllable,
            syllable,
        }
    }

    fn may_skip(&self, m: &Matcher, g: &Glyph) -> Skip {
        if !self.takes(g, m.props) {
            return Skip::Yes;
        }
        if g.ignorable()
            && (m.ignore_zwnj || !g.is_zwnj())
            && (m.ignore_zwj || !g.is_zwj())
            && (m.ignore_hidden || g.uflags & U_HIDDEN == 0)
        {
            return Skip::Maybe;
        }
        Skip::No
    }

    /// What iterator `m` makes of glyph `i`, `f` testing its glyph id
    /// (`None`: no test).
    fn step(&self, m: &Matcher, i: usize, f: &impl Fn(u16) -> Option<bool>) -> Step {
        let g = &self.buf.glyphs[i];
        let skip = self.may_skip(m, g);
        if skip == Skip::Yes {
            return Step::Skip;
        }
        // 0 no, 1 yes, 2 maybe.
        let mm = if g.mask & m.mask == 0
            || (m.per_syllable && m.syllable != 0 && m.syllable != g.syllable)
        {
            0
        } else {
            match f(g.id) {
                Some(true) => 1,
                Some(false) => 0,
                None => 2,
            }
        };
        if mm == 1 || (mm == 2 && skip == Skip::No) {
            return Step::Match;
        }
        if skip == Skip::No {
            return Step::NotMatch;
        }
        Step::Skip
    }

    fn next(&self, m: &Matcher, mut i: usize, f: impl Fn(u16) -> Option<bool>) -> Option<usize> {
        while i + 1 < self.buf.len {
            i += 1;
            match self.step(m, i, &f) {
                Step::Match => return Some(i),
                Step::NotMatch => return None,
                Step::Skip => {}
            }
        }
        None
    }

    fn prev(&self, m: &Matcher, mut i: usize, f: impl Fn(u16) -> Option<bool>) -> Option<usize> {
        while i > 0 {
            i -= 1;
            match self.step(m, i, &f) {
                Step::Match => return Some(i),
                Step::NotMatch => return None,
                Step::Skip => {}
            }
        }
        None
    }

    /// Each subtable of the lookup at `at`, as (type, offset), extensions
    /// resolved, until `f` applies one.
    fn subtables(&mut self, at: usize, mut f: impl FnMut(&mut Self, u16, usize) -> bool) -> bool {
        let kind = u16be(self.t, at);
        let n = u16be(self.t, at + 4) as usize;
        let ext = if self.gpos { 9 } else { 7 };
        for s in 0..n {
            let mut sub = at + u16be(self.t, at + 6 + s * 2) as usize;
            let mut k = kind;
            if k == ext {
                k = u16be(self.t, sub + 2);
                sub += u32be(self.t, sub + 4) as usize;
            }
            if f(self, k, sub) {
                return true;
            }
        }
        false
    }

    /// Apply the lookup at `at` at the cursor, and the lookups nested in it.
    fn apply_here(&mut self, at: usize) -> bool {
        let applied = self.apply_subtables(at);
        self.run_rules();
        applied
    }

    /// Apply the lookup at `at`'s subtables at the cursor. Where a
    /// contextual one applies, its nested lookups wait (`open_rule`).
    fn apply_subtables(&mut self, at: usize) -> bool {
        let gpos = self.gpos;
        self.subtables(at, |c, kind, sub| {
            if gpos {
                c.pos_subtable(kind, sub)
            } else {
                c.sub_subtable(kind, sub)
            }
        })
    }

    /// Whether the lookup at `at` is a reverse chaining one.
    fn is_reverse(&self, at: usize) -> bool {
        if self.gpos {
            return false;
        }
        let kind = u16be(self.t, at);
        if kind == 7 && u16be(self.t, at + 4) > 0 {
            let sub = at + u16be(self.t, at + 6) as usize;
            return u16be(self.t, sub + 2) == 8;
        }
        kind == 8
    }

    /// Apply lookup `index` over the buffer with the plan's `mask` and
    /// flags (`apply_string`).
    fn apply_lookup(&mut self, index: u16, mask: u32, flags: u8) {
        let Some((at, props)) = self.lookup(index) else {
            return;
        };
        self.props = props;
        self.mask = mask;
        self.auto_zwnj = flags & L_AUTO_ZWNJ != 0;
        self.auto_zwj = flags & L_AUTO_ZWJ != 0;
        self.per_syllable = flags & L_PER_SYLLABLE != 0;
        if self.buf.len == 0 || mask == 0 {
            return;
        }
        if self.is_reverse(at) {
            let mut i = self.buf.len;
            while i > 0 {
                i -= 1;
                self.idx = i;
                let g = self.buf.glyphs[i];
                if g.mask & mask != 0 && self.takes(&g, props) {
                    self.apply_here(at);
                }
            }
            return;
        }
        self.idx = 0;
        while self.idx < self.buf.len && self.ops > 0 {
            self.ops -= 1;
            let g = self.buf.glyphs[self.idx];
            if g.mask & mask != 0 && self.takes(&g, props) && self.apply_here(at) {
                continue;
            }
            self.idx += 1;
        }
    }

    /// Apply the nested lookups of the rules open (`apply_lookup`), the
    /// innermost rule's first, until none is.
    fn run_rules(&mut self) {
        while self.nest.open > 0 {
            let open = self.nest.open;
            let mut r = self.nest.rules[open - 1];
            if r.left == 0 {
                self.idx = r.end as usize;
                self.nest.open -= 1;
                if open > 1 {
                    self.applied_nested();
                }
                continue;
            }
            let (at, index) = (
                u16be(self.t, r.records as usize),
                u16be(self.t, r.records as usize + 2),
            );
            r.records += 4;
            r.left -= 1;
            r.at = at;
            r.len = self.buf.len as u16;
            self.nest.rules[open - 1] = r;
            if at >= r.count || self.nest.places[(r.first + at) as usize] >= r.len || self.ops <= 0
            {
                continue;
            }
            self.idx = self.nest.places[(r.first + at) as usize] as usize;
            self.ops -= 1;
            let Some((at, props)) = self.lookup(index) else {
                continue;
            };
            if self.is_reverse(at) {
                continue;
            }
            self.props = props;
            let applied = self.apply_subtables(at);
            if self.nest.open > open {
                // It opened a rule of its own: this one goes on after it.
                continue;
            }
            if applied {
                self.applied_nested();
            } else {
                self.props = r.props;
            }
        }
    }

    /// A nested lookup of the innermost rule open applied: where the rule's
    /// glyphs are and its match ends, now that the buffer may have more or
    /// fewer glyphs.
    fn applied_nested(&mut self) {
        let k = self.nest.open - 1;
        let mut r = self.nest.rules[k];
        self.props = r.props;
        let (idx, mut count) = (r.at as usize, r.count as usize);
        let pos = fixed::at_mut(&mut self.nest.places.0, r.first as usize..);
        let mut delta = self.buf.len as isize - r.len as isize;
        if delta == 0 {
            return;
        }
        let from = *fixed::at(pos, idx) as isize;
        let mut end = r.end as isize + delta;
        if end < from {
            delta += from - end;
            end = from;
        }
        r.end = end as u16;
        let mut next = idx + 1;
        if delta > 0 {
            if delta as usize + count > pos.len().min(MAX_CONTEXT) {
                r.left = 0;
                self.nest.rules[k] = r;
                return;
            }
        } else {
            delta = delta.max(next as isize - count as isize);
            next = (next as isize - delta) as usize;
        }
        let dest = (next as isize + delta) as usize;
        move_within(pos, next, count, dest);
        next = dest;
        count = (count as isize + delta) as usize;
        for j in idx + 1..next {
            *fixed::at_mut(pos, j) = *fixed::at(pos, j - 1) + 1;
        }
        for p in pos.iter_mut().take(count).skip(next) {
            *p = (*p as isize + delta) as u16;
        }
        r.count = count as u16;
        self.nest.rules[k] = r;
    }

    // --- Context matching ---------------------------------------------------

    /// Match `count` input glyphs from the cursor (the first is the
    /// cursor's), glyph k ≥ 1 accepted by `ok(k, id)`, with HarfBuzz's
    /// rules for ligature components (`match_input`): positions into
    /// `pos`; the end and the components the glyphs have.
    fn match_input(
        &self,
        count: usize,
        pos: &mut Arr<u16, MAX_CONTEXT>,
        ok: impl Fn(usize, u16) -> bool,
    ) -> Option<(usize, u8)> {
        let i0 = self.idx;
        let first = self.buf.glyphs[i0];
        pos[0] = i0 as u16;
        if count == 1 {
            return Some((i0 + 1, first.lig_num_comps()));
        }
        if count == 0 || count > MAX_CONTEXT {
            return None;
        }
        let m = self.matcher(false);
        let (first_id, first_comp) = (first.lig_id(), first.lig_comp());
        // 0 not checked, 1 may not skip, 2 may skip.
        let mut ligbase = 0u8;
        let mut total = 0u32;
        let mut j = i0;
        for k in 1..count {
            j = self.next(&m, j, |g| Some(ok(k, g)))?;
            pos[k] = j as u16;
            let g = &self.buf.glyphs[j];
            let (this_id, this_comp) = (g.lig_id(), g.lig_comp());
            if first_id != 0 && first_comp != 0 {
                if first_id != this_id || first_comp != this_comp {
                    if ligbase == 0 {
                        let mut found = None;
                        let mut b = i0;
                        while b > 0 && self.buf.glyphs[b - 1].lig_id() == first_id {
                            b -= 1;
                            if self.buf.glyphs[b].lig_comp() == 0 {
                                found = Some(b);
                                break;
                            }
                        }
                        ligbase = match found {
                            Some(b) if self.may_skip(&m, &self.buf.glyphs[b]) == Skip::Yes => 2,
                            _ => 1,
                        };
                    }
                    if ligbase == 1 {
                        return None;
                    }
                }
            } else if this_id != 0 && this_comp != 0 && this_id != first_id {
                return None;
            }
            total += g.lig_num_comps() as u32;
        }
        total += first.lig_num_comps() as u32;
        Some((j + 1, total.min(255) as u8))
    }

    /// Match `count` backtrack glyphs before the cursor.
    fn match_backtrack(&self, count: usize, ok: impl Fn(usize, u16) -> bool) -> bool {
        let m = self.matcher(true);
        let mut j = self.idx;
        for k in 0..count {
            match self.prev(&m, j, |g| Some(ok(k, g))) {
                Some(p) => j = p,
                None => return false,
            }
        }
        true
    }

    /// Match `count` lookahead glyphs from `start`.
    fn match_lookahead(&self, count: usize, start: usize, ok: impl Fn(usize, u16) -> bool) -> bool {
        let m = self.matcher(true);
        let mut j = start.saturating_sub(1);
        for k in 0..count {
            match self.next(&m, j, |g| Some(ok(k, g))) {
                Some(n) => j = n,
                None => return false,
            }
        }
        true
    }

    /// A contextual rule matched the `count` glyphs at `pos`, as far as
    /// `end`: its nested lookups (`records` sequence/lookup pairs at `rec`)
    /// are next (`run_rules`); none of one nested past `MAX_NESTING` is.
    fn open_rule(
        &mut self,
        pos: &Arr<u16, MAX_CONTEXT>,
        count: usize,
        rec: usize,
        records: usize,
        end: usize,
    ) {
        let k = self.nest.open;
        let first = match k {
            0 => 0,
            _ => (self.nest.rules[k - 1].first + self.nest.rules[k - 1].count) as usize,
        };
        if k == self.nest.rules.len() || first + count > MAX_NESTED {
            self.idx = end;
            return;
        }
        for (to, &p) in self.nest.places[first..].iter_mut().zip(&pos[..count]) {
            *to = p;
        }
        self.nest.rules[k] = Rule {
            records: rec as u32,
            left: records as u16,
            first: first as u16,
            count: count as u16,
            at: 0,
            len: 0,
            end: end as u16,
            props: self.props,
        };
        self.nest.open = k + 1;
    }

    /// Contextual (GSUB 5, GPOS 7) and chained contextual (GSUB 6, GPOS 8)
    /// subtables, all three formats.
    fn context(&mut self, at: usize, chained: bool) -> bool {
        let t = self.t;
        let g = self.buf.glyphs[self.idx].id;
        let format = u16be(t, at);
        let mut pos = Arr([0u16; MAX_CONTEXT]);
        match format {
            1 => {
                let Some(ci) = coverage(t, at + u16be(t, at + 2) as usize, g) else {
                    return false;
                };
                if ci >= u16be(t, at + 4) as usize {
                    return false;
                }
                let Some(set) = off16(t, at, at + 6 + ci * 2) else {
                    return false;
                };
                let rules = u16be(t, set) as usize;
                for r in 0..rules {
                    let rule = set + u16be(t, set + 2 + r * 2) as usize;
                    if self.rule(&mut pos, rule, chained, |_, a, b| a == b) {
                        return true;
                    }
                }
                false
            }
            2 => {
                if coverage(t, at + u16be(t, at + 2) as usize, g).is_none() {
                    return false;
                }
                let (back_cd, in_cd, ahead_cd, sets_at) = if chained {
                    (
                        at + u16be(t, at + 4) as usize,
                        at + u16be(t, at + 6) as usize,
                        at + u16be(t, at + 8) as usize,
                        at + 10,
                    )
                } else {
                    let cd = at + u16be(t, at + 4) as usize;
                    (cd, cd, cd, at + 6)
                };
                let cls = class_of(t, in_cd, g) as usize;
                if cls >= u16be(t, sets_at) as usize {
                    return false;
                }
                let Some(set) = off16(t, at, sets_at + 2 + cls * 2) else {
                    return false;
                };
                let rules = u16be(t, set) as usize;
                for r in 0..rules {
                    let rule = set + u16be(t, set + 2 + r * 2) as usize;
                    let ok = |which: u8, want: u16, glyph: u16| {
                        let cd = match which {
                            0 => back_cd,
                            1 => in_cd,
                            _ => ahead_cd,
                        };
                        class_of(t, cd, glyph) == want
                    };
                    if self.rule(&mut pos, rule, chained, ok) {
                        return true;
                    }
                }
                false
            }
            3 => self.context3(at, &mut pos, chained),
            _ => false,
        }
    }

    /// One format 1 or 2 rule: `ok(which, want, glyph)` compares a rule's
    /// value with a glyph (which: 0 backtrack, 1 input, 2 lookahead).
    fn rule(
        &mut self,
        pos: &mut Arr<u16, MAX_CONTEXT>,
        rule: usize,
        chained: bool,
        ok: impl Fn(u8, u16, u16) -> bool,
    ) -> bool {
        let t = self.t;
        let (back, back_at, input, input_at, ahead, ahead_at, recs, recs_at) = if chained {
            let back = u16be(t, rule) as usize;
            let input_at = rule + 2 + back * 2;
            let input = u16be(t, input_at) as usize;
            let ahead_at = input_at + 2 + input.saturating_sub(1) * 2;
            let ahead = u16be(t, ahead_at) as usize;
            let recs_at = ahead_at + 2 + ahead * 2;
            (
                back,
                rule + 2,
                input,
                input_at + 2,
                ahead,
                ahead_at + 2,
                u16be(t, recs_at) as usize,
                recs_at + 2,
            )
        } else {
            let input = u16be(t, rule) as usize;
            let recs = u16be(t, rule + 2) as usize;
            let input_at = rule + 4;
            (
                0,
                0,
                input,
                input_at,
                0,
                0,
                recs,
                input_at + input.saturating_sub(1) * 2,
            )
        };
        let Some((end, _)) = self.match_input(input, pos, |k, g| {
            ok(1, u16be(t, input_at + (k - 1) * 2), g)
        }) else {
            return false;
        };
        if !self.match_lookahead(ahead, end, |k, g| ok(2, u16be(t, ahead_at + k * 2), g)) {
            return false;
        }
        if !self.match_backtrack(back, |k, g| ok(0, u16be(t, back_at + k * 2), g)) {
            return false;
        }
        self.open_rule(pos, input, recs_at, recs, end);
        true
    }

    /// Format 3: coverage tables for every position.
    fn context3(&mut self, at: usize, pos: &mut Arr<u16, MAX_CONTEXT>, chained: bool) -> bool {
        let t = self.t;
        let g = self.buf.glyphs[self.idx].id;
        let (back, back_at, input, input_at, ahead, ahead_at, recs, recs_at) = if chained {
            let back = u16be(t, at + 2) as usize;
            let input_at = at + 4 + back * 2;
            let input = u16be(t, input_at) as usize;
            let ahead_at = input_at + 2 + input * 2;
            let ahead = u16be(t, ahead_at) as usize;
            let recs_at = ahead_at + 2 + ahead * 2;
            (
                back,
                at + 4,
                input,
                input_at + 2,
                ahead,
                ahead_at + 2,
                u16be(t, recs_at) as usize,
                recs_at + 2,
            )
        } else {
            let input = u16be(t, at + 2) as usize;
            let recs = u16be(t, at + 4) as usize;
            (0, 0, input, at + 6, 0, 0, recs, at + 6 + input * 2)
        };
        if input == 0 || coverage(t, at + u16be(t, input_at) as usize, g).is_none() {
            return false;
        }
        let cov = |list: usize, k: usize, glyph: u16| {
            coverage(t, at + u16be(t, list + k * 2) as usize, glyph).is_some()
        };
        let Some((end, _)) = self.match_input(input, pos, |k, gl| cov(input_at, k, gl)) else {
            return false;
        };
        if !self.match_lookahead(ahead, end, |k, gl| cov(ahead_at, k, gl)) {
            return false;
        }
        if !self.match_backtrack(back, |k, gl| cov(back_at, k, gl)) {
            return false;
        }
        self.open_rule(pos, input, recs_at, recs, end);
        true
    }

    // --- GSUB ---------------------------------------------------------------

    /// `_set_glyph_class`: the glyph at the cursor becomes `id`.
    fn set_class(&mut self, i: usize, id: u16, guess: u16, ligature: bool, component: bool) {
        let has = self.face.has_classes();
        let g = &mut self.buf.glyphs[i];
        let mut props = g.props | P_SUBSTITUTED;
        if ligature {
            props |= P_LIGATED;
            props &= !P_MULTIPLIED;
        }
        if component {
            props |= P_MULTIPLIED;
        }
        g.props = if has {
            (props & P_PRESERVE) | self.face.glyph_props(id)
        } else if guess != 0 {
            (props & P_PRESERVE) | guess
        } else {
            props
        };
        g.id = id;
    }

    /// Replace the cursor's glyph and step past it.
    fn replace(&mut self, id: u16) {
        self.set_class(self.idx, id, 0, false, false);
        self.idx += 1;
    }

    fn sub_subtable(&mut self, kind: u16, at: usize) -> bool {
        let t = self.t;
        let g = self.buf.glyphs[self.idx].id;
        match kind {
            1 => {
                let Some(ci) = coverage(t, at + u16be(t, at + 2) as usize, g) else {
                    return false;
                };
                let out = match u16be(t, at) {
                    1 => g.wrapping_add(u16be(t, at + 4)),
                    2 if ci < u16be(t, at + 4) as usize => u16be(t, at + 6 + ci * 2),
                    _ => return false,
                };
                self.replace(out);
                true
            }
            2 => {
                let Some(ci) = coverage(t, at + u16be(t, at + 2) as usize, g) else {
                    return false;
                };
                if ci >= u16be(t, at + 4) as usize {
                    return false;
                }
                let seq = at + u16be(t, at + 6 + ci * 2) as usize;
                self.multiple(seq);
                true
            }
            3 => {
                let Some(ci) = coverage(t, at + u16be(t, at + 2) as usize, g) else {
                    return false;
                };
                if ci >= u16be(t, at + 4) as usize {
                    return false;
                }
                let set = at + u16be(t, at + 6 + ci * 2) as usize;
                let n = u16be(t, set) as u32;
                if n == 0 || self.mask == 0 {
                    return false;
                }
                let shift = self.mask.trailing_zeros();
                let alt = (self.mask & self.buf.glyphs[self.idx].mask) >> shift;
                if alt > n || alt == 0 {
                    return false;
                }
                let out = u16be(t, set + 2 + (alt as usize - 1) * 2);
                self.replace(out);
                true
            }
            4 => self.ligature(at),
            5 => self.context(at, false),
            6 => self.context(at, true),
            8 => {
                if self.nest.open > 0 {
                    return false;
                }
                let Some(ci) = coverage(t, at + u16be(t, at + 2) as usize, g) else {
                    return false;
                };
                let back = u16be(t, at + 4) as usize;
                let ahead_at = at + 6 + back * 2;
                let ahead = u16be(t, ahead_at) as usize;
                let subs_at = ahead_at + 2 + ahead * 2;
                let cov = |list: usize, k: usize, glyph: u16| {
                    coverage(t, at + u16be(t, list + k * 2) as usize, glyph).is_some()
                };
                if !self.match_backtrack(back, |k, gl| cov(at + 6, k, gl)) {
                    return false;
                }
                if !self.match_lookahead(ahead, self.idx + 1, |k, gl| cov(ahead_at + 2, k, gl)) {
                    return false;
                }
                if ci >= u16be(t, subs_at) as usize {
                    return false;
                }
                let out = u16be(t, subs_at + 2 + ci * 2);
                self.set_class(self.idx, out, 0, false, false);
                true
            }
            _ => false,
        }
    }

    /// A multiple substitution's sequence at `seq` (`Sequence::apply`).
    fn multiple(&mut self, seq: usize) {
        let t = self.t;
        let n = u16be(t, seq) as usize;
        let i = self.idx;
        match n {
            0 => {
                // The spec disallows this; HarfBuzz deletes the glyph, as
                // Uniscribe does.
                self.buf.remove(i);
            }
            1 => self.replace(u16be(t, seq + 2)),
            _ => {
                let cur = self.buf.glyphs[i];
                let class = if cur.is_ligature() { P_BASE } else { 0 };
                let lig_id = cur.lig_id();
                let made = self.buf.insert(i, n - 1) + 1;
                for k in 0..made {
                    if lig_id == 0 {
                        self.buf.glyphs[i + k].lig = (k & 0x0F) as u8;
                    }
                    let out = u16be(t, seq + 2 + k * 2);
                    self.set_class(i + k, out, class, false, true);
                }
                self.idx = i + made;
            }
        }
    }

    /// A ligature substitution (`LigatureSet::apply`, `Ligature::apply`).
    fn ligature(&mut self, at: usize) -> bool {
        let t = self.t;
        let g = self.buf.glyphs[self.idx].id;
        let Some(ci) = coverage(t, at + u16be(t, at + 2) as usize, g) else {
            return false;
        };
        if ci >= u16be(t, at + 4) as usize {
            return false;
        }
        let set = at + u16be(t, at + 6 + ci * 2) as usize;
        let n = u16be(t, set) as usize;
        let mut pos = Arr([0u16; MAX_CONTEXT]);
        for k in 0..n {
            let lig = set + u16be(t, set + 2 + k * 2) as usize;
            let out = u16be(t, lig);
            let comps = u16be(t, lig + 2) as usize;
            if comps == 0 {
                continue;
            }
            if comps == 1 {
                self.replace(out);
                return true;
            }
            let Some((end, total)) = self.match_input(comps, &mut pos, |c, glyph| {
                u16be(t, lig + 4 + (c - 1) * 2) == glyph
            }) else {
                continue;
            };
            self.ligate(&pos, comps, end, out, total);
            return true;
        }
        false
    }

    /// `ligate_input`: the matched glyphs `pos[..count]` become ligature
    /// `out`; the cursor moves past them.
    fn ligate(
        &mut self,
        pos: &Arr<u16, MAX_CONTEXT>,
        count: usize,
        end: usize,
        out: u16,
        total: u8,
    ) {
        self.buf.merge_clusters(self.idx, end);
        let first = self.buf.glyphs[pos[0] as usize];
        let mut base_lig = first.is_base();
        let mut mark_lig = first.is_mark();
        for &p in &pos[1..count] {
            if !self.buf.glyphs[p as usize].is_mark() {
                base_lig = false;
                mark_lig = false;
                break;
            }
        }
        let is_lig = !base_lig && !mark_lig;
        let class = if is_lig { P_LIGATURE } else { 0 };
        let lig_id = if is_lig { self.buf.lig_id() } else { 0 };
        let mut last_lig_id = first.lig_id();
        let mut last_comps = first.lig_num_comps() as u32;
        let mut so_far = last_comps;
        let i = self.idx;
        if is_lig {
            let c = &mut self.buf.glyphs[i];
            c.lig = lig_id << 5 | IS_LIG_BASE | (total & 0x0F);
            if c.gc == GC_MN {
                c.gc = GC_LO;
            }
        }
        self.set_class(i, out, class, true, false);
        // Walk the input: marks between components stay (renumbered to
        // the ligature's components), the components after the first go.
        // `w`: the next glyph in the input; `removed`: the components
        // taken out so far.
        let mut w = i + 1;
        for (removed, k) in (1..count).enumerate() {
            let target = pos[k] as usize - removed;
            while w < target {
                if is_lig {
                    let g = &mut self.buf.glyphs[w];
                    let mut this = g.lig_comp() as u32;
                    if this == 0 {
                        this = last_comps;
                    }
                    let comp = so_far - last_comps + this.min(last_comps);
                    g.lig = lig_id << 5 | (comp & 0x0F) as u8;
                }
                w += 1;
            }
            let c = self.buf.glyphs[w];
            last_lig_id = c.lig_id();
            last_comps = c.lig_num_comps() as u32;
            so_far += last_comps;
            self.buf.remove(w);
        }
        if !mark_lig && last_lig_id != 0 {
            for g in &mut self.buf.glyphs[w..self.buf.len] {
                if g.lig_id() != last_lig_id {
                    break;
                }
                let this = g.lig_comp() as u32;
                if this == 0 {
                    break;
                }
                let comp = so_far - last_comps + this.min(last_comps);
                g.lig = lig_id << 5 | (comp & 0x0F) as u8;
            }
        }
        self.idx = w;
    }

    // --- GPOS ---------------------------------------------------------------

    /// Add a value record of `format` at `at` to glyph `i` (horizontal:
    /// the y advance and device tables are not applied, as HarfBuzz does
    /// not without a pixel size).
    fn value(&mut self, at: usize, format: u16, i: usize) {
        let t = self.t;
        let mut p = at;
        let g = &mut self.buf.glyphs[i];
        if format & 0x0001 != 0 {
            g.x_offset += i16be(t, p) as i32;
            p += 2;
        }
        if format & 0x0002 != 0 {
            g.y_offset += i16be(t, p) as i32;
            p += 2;
        }
        if format & 0x0004 != 0 {
            g.x_advance += i16be(t, p) as i32;
        }
    }

    fn pos_subtable(&mut self, kind: u16, at: usize) -> bool {
        let t = self.t;
        let i = self.idx;
        let g = self.buf.glyphs[i].id;
        match kind {
            1 => {
                let Some(ci) = coverage(t, at + u16be(t, at + 2) as usize, g) else {
                    return false;
                };
                let vf = u16be(t, at + 4);
                match u16be(t, at) {
                    1 => self.value(at + 6, vf, i),
                    2 => {
                        if ci >= u16be(t, at + 6) as usize {
                            return false;
                        }
                        self.value(at + 8 + ci * value_size(vf), vf, i)
                    }
                    _ => return false,
                }
                self.idx += 1;
                true
            }
            2 => self.pair(at),
            3 => self.cursive(at),
            4 | 5 => self.mark_to_base(at, kind == 5),
            6 => self.mark_to_mark(at),
            7 => self.context(at, false),
            8 => self.context(at, true),
            _ => false,
        }
    }

    fn pair(&mut self, at: usize) -> bool {
        let t = self.t;
        let i = self.idx;
        let g = self.buf.glyphs[i].id;
        let Some(ci) = coverage(t, at + u16be(t, at + 2) as usize, g) else {
            return false;
        };
        let m = self.matcher(false);
        let Some(j) = self.next(&m, i, |_| None) else {
            return false;
        };
        let second = self.buf.glyphs[j].id;
        let (vf1, vf2) = (u16be(t, at + 4), u16be(t, at + 6));
        let (s1, s2) = (value_size(vf1), value_size(vf2));
        let rec = match u16be(t, at) {
            1 => {
                if ci >= u16be(t, at + 8) as usize {
                    return false;
                }
                let set = at + u16be(t, at + 10 + ci * 2) as usize;
                let n = u16be(t, set) as usize;
                let size = 2 + s1 + s2;
                let (mut lo, mut hi) = (0, n);
                let mut found = None;
                while lo < hi {
                    let mid = lo.midpoint(hi);
                    let r = set + 2 + mid * size;
                    let sg = u16be(t, r);
                    if sg == second {
                        found = Some(r + 2);
                        break;
                    }
                    if sg < second {
                        lo = mid + 1;
                    } else {
                        hi = mid;
                    }
                }
                match found {
                    Some(r) => r,
                    None => return false,
                }
            }
            2 => {
                let c1 = class_of(t, at + u16be(t, at + 8) as usize, g) as usize;
                let c2 = class_of(t, at + u16be(t, at + 10) as usize, second) as usize;
                let (n1, n2) = (u16be(t, at + 12) as usize, u16be(t, at + 14) as usize);
                if c1 >= n1 || c2 >= n2 {
                    return false;
                }
                at + 16 + (c1 * n2 + c2) * (s1 + s2)
            }
            _ => return false,
        };
        self.value(rec, vf1, i);
        self.value(rec + s1, vf2, j);
        self.idx = if s2 > 0 { j + 1 } else { j };
        true
    }

    fn anchor(&self, at: usize) -> (i32, i32) {
        (i16be(self.t, at + 2) as i32, i16be(self.t, at + 4) as i32)
    }

    /// Cursive attachment: the glyph before the cursor's exit to the
    /// cursor's entry (`CursivePosFormat1::apply`).
    fn cursive(&mut self, at: usize) -> bool {
        let t = self.t;
        let cov = at + u16be(t, at + 2) as usize;
        let n = u16be(t, at + 4) as usize;
        let j = self.idx;
        let Some(cj) = coverage(t, cov, self.buf.glyphs[j].id).filter(|&c| c < n) else {
            return false;
        };
        let Some(entry) = off16(t, at, at + 6 + cj * 4) else {
            return false;
        };
        let m = self.matcher(false);
        let Some(i) = self.prev(&m, j, |_| None) else {
            return false;
        };
        let Some(ci) = coverage(t, cov, self.buf.glyphs[i].id).filter(|&c| c < n) else {
            return false;
        };
        let Some(exit) = off16(t, at, at + 6 + ci * 4 + 2) else {
            return false;
        };
        let (ex, ey) = self.anchor(exit);
        let (nx, ny) = self.anchor(entry);
        let b = &mut self.buf.glyphs;
        if self.rtl {
            let d = ex + b[i].x_offset;
            b[i].x_advance -= d;
            b[i].x_offset -= d;
            b[j].x_advance = nx + b[j].x_offset;
        } else {
            b[i].x_advance = ex + b[i].x_offset;
            let d = nx + b[j].x_offset;
            b[j].x_advance -= d;
            b[j].x_offset -= d;
        }
        let (mut child, mut parent, mut y) = (i, j, ny - ey);
        if self.props & RIGHT_TO_LEFT == 0 {
            core::mem::swap(&mut child, &mut parent);
            y = -y;
        }
        reverse_cursive_minor_offset(b, child, parent);
        let chain = parent as isize - child as isize;
        if chain < i16::MIN as isize || chain > i16::MAX as isize {
            self.idx += 1;
            return true;
        }
        b[child].chain = chain as i16;
        b[child].attach = ATTACH_CURSIVE;
        b[child].y_offset = y;
        if b[parent].chain == -b[child].chain {
            b[parent].chain = 0;
            b[parent].y_offset = 0;
        }
        self.idx += 1;
        true
    }

    /// Attach the cursor's mark (`mark_index` in the mark array at
    /// `marks`) to glyph `base`'s anchor `row` of the anchor matrix at
    /// `matrix` (`MarkArray::apply`).
    fn attach(
        &mut self,
        marks: usize,
        mark_index: usize,
        matrix: usize,
        row: usize,
        classes: usize,
        base: usize,
    ) -> bool {
        let t = self.t;
        if mark_index >= u16be(t, marks) as usize {
            return false;
        }
        let class = u16be(t, marks + 2 + mark_index * 4) as usize;
        let mark_anchor = marks + u16be(t, marks + 2 + mark_index * 4 + 2) as usize;
        if row >= u16be(t, matrix) as usize || class >= classes {
            return false;
        }
        let Some(base_anchor) = off16(t, matrix, matrix + 2 + (row * classes + class) * 2) else {
            return false;
        };
        let (bx, by) = self.anchor(base_anchor);
        let (mx, my) = self.anchor(mark_anchor);
        let i = self.idx;
        let g = &mut self.buf.glyphs[i];
        g.chain = (base as isize - i as isize).max(i16::MIN as isize) as i16;
        g.attach = ATTACH_MARK;
        g.x_offset = bx - mx;
        g.y_offset = by - my;
        self.idx += 1;
        true
    }

    /// Mark-to-base (4) and mark-to-ligature (5).
    fn mark_to_base(&mut self, at: usize, lig: bool) -> bool {
        let t = self.t;
        let i = self.idx;
        let mark = self.buf.glyphs[i];
        let Some(mi) = coverage(t, at + u16be(t, at + 2) as usize, mark.id) else {
            return false;
        };
        let base_cov = at + u16be(t, at + 4) as usize;
        // Search back for a glyph that is not a mark.
        let mut m = self.matcher(false);
        m.props = IGNORE_MARKS;
        let mut j = i;
        let found = loop {
            if j == 0 {
                break None;
            }
            j -= 1;
            let mut step = self.step(&m, j, &|_| None);
            if step == Step::Match
                && !lig
                && !self.accept(j)
                && coverage(t, base_cov, self.buf.glyphs[j].id).is_none()
            {
                step = Step::Skip;
            }
            if step == Step::Match {
                break Some(j);
            }
        };
        let Some(b) = found else {
            return false;
        };
        let base = self.buf.glyphs[b];
        let Some(bi) = coverage(t, base_cov, base.id) else {
            return false;
        };
        let classes = u16be(t, at + 6) as usize;
        let marks = at + u16be(t, at + 8) as usize;
        let bases = at + u16be(t, at + 10) as usize;
        if !lig {
            return self.attach(marks, mi, bases, bi, classes, b);
        }
        if bi >= u16be(t, bases) as usize {
            return false;
        }
        let attach = bases + u16be(t, bases + 2 + bi * 2) as usize;
        let comps = u16be(t, attach) as usize;
        if comps == 0 {
            return false;
        }
        let (lig_id, mark_id, mark_comp) = (base.lig_id(), mark.lig_id(), mark.lig_comp() as usize);
        let comp = if lig_id != 0 && lig_id == mark_id && mark_comp > 0 {
            comps.min(mark_comp) - 1
        } else {
            comps - 1
        };
        self.attach(marks, mi, attach, comp, classes, b)
    }

    /// Whether mark-to-base may attach to glyph `j` (`accept`): the first
    /// of a multiple substitution's glyphs, and others after a mark.
    fn accept(&self, j: usize) -> bool {
        let g = &self.buf.glyphs[j];
        if !g.multiplied() || g.lig_comp() == 0 || j == 0 {
            return true;
        }
        let p = &self.buf.glyphs[j - 1];
        p.is_mark()
            || !p.multiplied()
            || g.lig_id() != p.lig_id()
            || g.lig_comp() != p.lig_comp().wrapping_add(1)
    }

    fn mark_to_mark(&mut self, at: usize) -> bool {
        let t = self.t;
        let i = self.idx;
        let mark = self.buf.glyphs[i];
        let Some(m1) = coverage(t, at + u16be(t, at + 2) as usize, mark.id) else {
            return false;
        };
        let mut m = self.matcher(false);
        m.props = self.props & !IGNORE_FLAGS;
        let Some(j) = self.prev(&m, i, |_| None) else {
            return false;
        };
        let other = self.buf.glyphs[j];
        if !other.is_mark() {
            return false;
        }
        let (id1, id2, c1, c2) = (
            mark.lig_id(),
            other.lig_id(),
            mark.lig_comp(),
            other.lig_comp(),
        );
        let good = if id1 == id2 {
            id1 == 0 || c1 == c2
        } else {
            (id1 > 0 && c1 == 0) || (id2 > 0 && c2 == 0)
        };
        if !good {
            return false;
        }
        let Some(m2) = coverage(t, at + u16be(t, at + 4) as usize, other.id) else {
            return false;
        };
        let classes = u16be(t, at + 6) as usize;
        let marks = at + u16be(t, at + 8) as usize;
        let matrix = at + u16be(t, at + 10) as usize;
        self.attach(marks, m1, matrix, m2, classes, j)
    }
}

fn value_size(format: u16) -> usize {
    (format & 0xFF).count_ones() as usize * 2
}

/// The glyphs of a chain of attachments, from the one it starts at.
type Chain = Arr<u16, { MAX_NESTING + 1 }>;

/// Reverse the cursive chain from glyph `i` so that it hangs from
/// `parent` (`reverse_cursive_minor_offset`).
fn reverse_cursive_minor_offset(b: &mut [Glyph], i: usize, parent: usize) {
    let mut path: Chain = Arr([0; MAX_NESTING + 1]);
    let mut n = 0;
    path[0] = i as u16;
    while n + 1 < path.len() {
        let g = &mut b[path[n] as usize];
        if g.chain == 0 || g.attach & ATTACH_CURSIVE == 0 {
            break;
        }
        let j = (path[n] as isize + g.chain as isize) as usize;
        g.chain = 0;
        if j == parent || j >= b.len() {
            break;
        }
        n += 1;
        path[n] = j as u16;
    }
    // The last first.
    while n > 0 {
        let (i, j) = (path[n - 1] as usize, path[n] as usize);
        let from = *fixed::at(b, i);
        b[j].y_offset = -from.y_offset;
        b[j].chain = (i as isize - j as isize) as _;
        b[j].attach = from.attach;
        n -= 1;
    }
}

/// Add to glyph `i`'s offsets those of the glyph it is attached to, its
/// own added first (`propagate_attachment_offsets`).
fn propagate(b: &mut [Glyph], i: usize, rtl: bool) {
    if fixed::at(b, i).chain == 0 {
        return;
    }
    let mut path: Chain = Arr([0; MAX_NESTING + 1]);
    let mut n = 0;
    path[0] = i as u16;
    loop {
        let g = &mut b[path[n] as usize];
        let j = path[n] as isize + g.chain as isize;
        let end = g.chain == 0 || n + 1 == path.len();
        g.chain = 0;
        if end || j < 0 || j as usize >= b.len() {
            break;
        }
        n += 1;
        path[n] = j as u16;
    }
    while n > 0 {
        hang(b, path[n - 1] as usize, path[n] as usize, rtl);
        n -= 1;
    }
}

/// Add to glyph `i`'s offsets those of glyph `j`, which it is attached to.
fn hang(b: &mut [Glyph], i: usize, j: usize, rtl: bool) {
    let kind = fixed::at(b, i).attach;
    if kind & ATTACH_CURSIVE != 0 {
        b[i].y_offset += b[j].y_offset;
    } else if j < i {
        b[i].x_offset += b[j].x_offset;
        b[i].y_offset += b[j].y_offset;
        if rtl {
            for k in j + 1..=i {
                let a = fixed::at(&b[..], k).x_advance;
                b[i].x_offset += a;
            }
        } else {
            for k in j..i {
                b[i].x_offset -= b[k].x_advance;
            }
        }
    }
}

/// Apply table `gpos` of `plan` to `buf`, stage by stage, the shaper's
/// pauses between (`hb_ot_map_t::apply`).
fn apply_table<G: Store>(
    plan: &Plan,
    face: &Face,
    gpos: bool,
    buf: &mut Glyphs<G>,
    nest: &mut Nest,
) {
    let k = gpos as usize;
    let t = face.table(gpos);
    let fl = off16(t, 0, 6);
    let lookup_count = off16(t, 0, 8).map_or(0, |l| u16be(t, l));
    // Each lookup application: lookup index << 16 | feature slot (0xFF the
    // required feature).
    let mut list = Arr([0u32; MAX_LOOKUPS]);
    for stage in 0..plan.stages[k] {
        let mut n = 0usize;
        let mut push = |fi: u16, slot: u32| {
            let Some(fl) = fl else {
                return;
            };
            let fat = fl + u16be(t, fl + 2 + fi as usize * 6 + 4) as usize;
            for q in 0..u16be(t, fat + 2) as usize {
                let li = u16be(t, fat + 4 + q * 2);
                if li < lookup_count && n < MAX_LOOKUPS {
                    list[n] = (li as u32) << 16 | slot;
                    n += 1;
                }
            }
        };
        if plan.required[k] != NONE && plan.required_stage[k] == stage {
            push(plan.required[k], 0xFF);
        }
        for (s, f) in plan.map[..plan.nmap].iter().enumerate() {
            if f.stage[k] == stage && f.index[k] != NONE {
                push(f.index[k], s as u32);
            }
        }
        sort(&mut list[..n]);
        let mut q = 0;
        while q < n {
            let li = (list[q] >> 16) as u16;
            // Merged: the masks joined, the joiner flags met, the first's
            // per-syllable flag kept.
            let (mut mask, mut flags, mut per) = (0u32, L_AUTO_ZWNJ | L_AUTO_ZWJ, None);
            while q < n && (list[q] >> 16) as u16 == li {
                let slot = (list[q] & 0xFF) as usize;
                let (m, f) = match slot {
                    0xFF => (GLOBAL_BIT, L_AUTO_ZWNJ | L_AUTO_ZWJ),
                    _ => (plan.map[slot].mask, plan.map[slot].flags),
                };
                mask |= m;
                flags &= f;
                per.get_or_insert(f & L_PER_SYLLABLE);
                q += 1;
            }
            flags |= per.unwrap_or(0);
            let mut c = Ctx::new(face, gpos, &mut *buf, &mut *nest, plan.rtl);
            c.apply_lookup(li, mask, flags);
        }
        #[cfg(feature = "shaping")]
        {
            let id = plan.pauses[k][stage as usize];
            if id != 0 {
                shapers::pause(id, plan, face, buf);
            }
        }
    }
}

/// Insertion sort: core's sorts reference a panic PIC modules cannot link.
fn sort(v: &mut [u32]) {
    for i in 1..v.len() {
        let mut j = i;
        while j > 0 && v[j - 1] > v[j] {
            v.swap(j - 1, j);
            j -= 1;
        }
    }
}

// --- Shaping ----------------------------------------------------------------

/// Shape `text` (code points, in order) in `face` into `buf`. Clusters are
/// indices into `text`. A right-to-left run (`features.rtl`) keeps its
/// glyphs in logical order, positioned to be drawn reversed.
pub fn shape<G: Store>(
    face: &Face,
    text: &[u32],
    script: Script,
    features: &Features,
    buf: &mut Glyphs<G>,
) {
    buf.len = 0;
    buf.overflowed = false;
    buf.serial = 0;
    for (k, &cp) in text.iter().enumerate() {
        if buf.len == buf.glyphs.len() {
            buf.overflowed = true;
            break;
        }
        buf.glyphs[buf.len] = char_glyph(cp, k as u16);
        buf.len += 1;
    }
    let plan = Plan::new(face, script, features);
    // Clusters stay characters (HarfBuzz's `MONOTONE_CHARACTERS`, which
    // The reference browser shapes at, `gfxHarfBuzzShaper`): a grapheme's glyphs are not
    // merged into one cluster (`hb_form_clusters` does nothing), so a mark
    // or a conjunct's part across an inline element's edge draws in that
    // element's colour.
    #[cfg(feature = "shaping")]
    shapers::preprocess(&plan, face, buf);

    // Substitution: the characters normalized and mapped, masks set.
    #[cfg(feature = "shaping")]
    shapers::normalize(&plan, face, buf);
    let rtlm = plan.mask1(b"rtlm");
    for g in buf.glyphs[..buf.len].iter_mut() {
        g.mask = plan.global_mask;
        if plan.rtl {
            match bidi::mirror_few(g.cp) {
                Some(m) if face.pack.has(m) => {}
                _ => g.mask |= rtlm,
            }
        }
    }
    setup_fractions(&plan, buf);
    #[cfg(feature = "shaping")]
    shapers::setup_masks(&plan, face, buf);
    for g in buf.glyphs[..buf.len].iter_mut() {
        if plan.shaper == Shaper::Default {
            // A non-breaking hyphen the face lacks is its hyphen, as
            // HarfBuzz's normalization draws it (`shapers` likewise); a
            // build of one face has it refused by the compiler instead.
            let nb = COMPLEX && g.cp == 0x2011 && !face.pack.has(g.cp);
            g.id = face.pack.glyph(if nb { 0x2010 } else { g.cp });
        }
        g.props = face.glyph_props(g.id);
        g.lig = 0;
        if plan.fallback_classes {
            g.props = if g.gc != GC_MN || g.ignorable() {
                P_BASE
            } else {
                P_MARK
            };
        }
    }
    let mut nest = Nest::new();
    apply_table(&plan, face, false, buf, &mut nest);

    // Positioning.
    for g in buf.glyphs[..buf.len].iter_mut() {
        g.x_advance = face.pack.advance(g.id) as i32;
        g.y_advance = 0;
        g.x_offset = 0;
        g.y_offset = 0;
        g.chain = 0;
        g.attach = 0;
    }
    // Without `GPOS`, a shaper that does not position marks itself leaves
    // them over the glyph before (HarfBuzz's default and Arabic shapers
    // position them from glyph extents, which a pack has not: the compiler
    // refuses marks there).
    let adjust = !plan.apply_gpos && !plan.rtl && !fallback_position(plan.shaper);
    let zero = zero_marks(plan.shaper);
    if zero == 1 {
        zero_mark_widths(buf, adjust);
    }
    if plan.apply_gpos {
        apply_table(&plan, face, true, buf, &mut nest);
    }
    if plan.apply_kern {
        kern_table(face, plan.mask(b"kern"), buf);
    }
    if zero == 2 {
        zero_mark_widths(buf, adjust);
    }
    for g in buf.glyphs[..buf.len].iter_mut() {
        if g.ignorable() {
            g.x_advance = 0;
            g.y_advance = 0;
            g.x_offset = 0;
        }
    }
    let len = buf.len;
    for i in 0..len {
        propagate(&mut buf.glyphs[..len], i, plan.rtl);
    }
    // Default ignorables no substitution took draw nothing and take no
    // room (`hb_ot_hide_default_ignorables`); a line ending at a soft
    // hyphen shows a hyphen (`inline.rs`).
    for g in buf.glyphs[..buf.len].iter_mut() {
        if g.ignorable() {
            g.id = HIDDEN;
        }
    }
}

/// [`shape`] into `buf` as a `Run`, a run of any capacity: a module that
/// shapes into buffers of more than one size shapes each so, and builds
/// one copy of the shaper.
pub fn shape_run<const N: usize>(
    face: &Face,
    text: &[u32],
    script: Script,
    features: &Features,
    buf: &mut Buffer<N>,
) {
    let all: &mut [Glyph] = &mut buf.glyphs.0;
    let mut run = Glyphs {
        glyphs: Ix(all),
        len: 0,
        overflowed: false,
        serial: 0,
    };
    shape(face, text, script, features, &mut run);
    buf.len = run.len;
    buf.overflowed = run.overflowed;
}

/// Automatic fractions around a fraction slash
/// (`hb_ot_shape_setup_masks_fraction`).
fn setup_fractions<G: Store>(plan: &Plan, buf: &mut Glyphs<G>) {
    let (frac, numr, dnom) = (
        plan.mask1(b"frac"),
        plan.mask1(b"numr"),
        plan.mask1(b"dnom"),
    );
    if frac == 0 && (numr == 0 || dnom == 0) {
        return;
    }
    let (pre, post) = if plan.rtl {
        (frac | dnom, numr | frac)
    } else {
        (numr | frac, frac | dnom)
    };
    let len = buf.len;
    let mut i = 0;
    while i < len {
        if buf.glyphs[i].cp == 0x2044 {
            let (mut start, mut end) = (i, i + 1);
            while start > 0 && buf.glyphs[start - 1].gc == GC_ND {
                start -= 1;
            }
            while end < len && buf.glyphs[end].gc == GC_ND {
                end += 1;
            }
            if start < i && end > i + 1 {
                for g in &mut buf.glyphs[start..i] {
                    g.mask |= pre;
                }
                buf.glyphs[i].mask |= frac;
                for g in &mut buf.glyphs[i + 1..end] {
                    g.mask |= post;
                }
                i = end - 1;
            }
        }
        i += 1;
    }
}

/// Marks advance by nothing (`zero_mark_widths_by_gdef`); with `adjust`
/// they keep their place over the glyph before.
fn zero_mark_widths<G: Store>(buf: &mut Glyphs<G>, adjust: bool) {
    for g in buf.glyphs[..buf.len].iter_mut() {
        if g.is_mark() {
            if adjust {
                g.x_offset -= g.x_advance;
                g.y_offset -= g.y_advance;
            }
            g.x_advance = 0;
            g.y_advance = 0;
        }
    }
}

/// The glyph id of a character shaping hides: no strike or colour table
/// holds it, so nothing draws it.
pub const HIDDEN: u16 = 0xFFFF;

/// The code point at the start of `s` (not empty) and the bytes it takes,
/// as the Encoding Standard's UTF-8 decoder reads them (§8.1.1): an
/// ill-formed sequence is one U+FFFD for its maximal subpart (the lead
/// byte and the continuation bytes valid after it), so the byte that broke
/// it starts the next read; overlong forms, surrogates and code points
/// past U+10FFFF are ill-formed. Prism's one UTF-8 decoder.
pub fn utf8(s: &[u8]) -> (u32, usize) {
    let b = *fixed::at(s, 0);
    // The length, the lead byte's bits, and the range the second byte
    // must be in.
    let (len, init, lo, hi) = match b {
        0x00..=0x7F => return (b as u32, 1),
        0xC2..=0xDF => (2, (b & 0x1F) as u32, 0x80, 0xBF),
        0xE0 => (3, 0, 0xA0, 0xBF),
        0xED => (3, 0x0D, 0x80, 0x9F),
        0xE1..=0xEF => (3, (b & 0x0F) as u32, 0x80, 0xBF),
        0xF0 => (4, 0, 0x90, 0xBF),
        0xF4 => (4, 4, 0x80, 0x8F),
        0xF1..=0xF3 => (4, (b & 0x07) as u32, 0x80, 0xBF),
        _ => return (0xFFFD, 1),
    };
    let mut cp = init;
    for k in 1..len {
        let (l, h) = if k == 1 { (lo, hi) } else { (0x80, 0xBF) };
        match s.get(k) {
            Some(&c) if (l..=h).contains(&c) => cp = cp << 6 | (c & 0x3F) as u32,
            _ => return (0xFFFD, k),
        }
    }
    (cp, len)
}

/// Whether `cp` is a combining mark (the blocks of them in the scripts
/// the default shaper supports).
pub fn combining(cp: u32) -> bool {
    matches!(
        cp,
        0x300..=0x36F
            | 0x483..=0x489
            | 0x1AB0..=0x1AFF
            | 0x1DC0..=0x1DFF
            | 0x20D0..=0x20F0
            | 0x302A..=0x302D
            | 0x3099..=0x309A
            | 0xFE20..=0xFE2F
    )
}

/// The `kern` table (version 0, format 0 subtables, horizontal, not
/// cross-stream), for a face without `GPOS` kerning for the script: each
/// pair of glyphs the `kern` feature's `mask` covers, marks and default
/// ignorables skipped (`hb_kern_machine_t`).
fn kern_table<G: Store>(face: &Face, mask: u32, buf: &mut Glyphs<G>) {
    let t = face.kern;
    if u16be(t, 0) != 0 || mask == 0 {
        return;
    }
    let tables = u16be(t, 2) as usize;
    let mut at = 4;
    for _ in 0..tables {
        let len = u16be(t, at + 2) as usize;
        let coverage = u16be(t, at + 4);
        let horizontal = coverage & 1 != 0;
        let minimum = coverage & 2 != 0;
        let cross = coverage & 4 != 0;
        let format = coverage >> 8;
        if horizontal && !minimum && !cross && format == 0 {
            let n = u16be(t, at + 6) as usize;
            let pairs = at + 14;
            let mut i = 0;
            while i + 1 < buf.len {
                let skip = |g: &Glyph| g.is_mark() || g.ignorable();
                if buf.glyphs[i].mask & mask == 0 {
                    i += 1;
                    continue;
                }
                let mut j = i + 1;
                while j < buf.len && skip(&buf.glyphs[j]) {
                    j += 1;
                }
                if j >= buf.len || buf.glyphs[j].mask & mask == 0 {
                    i += 1;
                    continue;
                }
                let key = (buf.glyphs[i].id as u32) << 16 | buf.glyphs[j].id as u32;
                let (mut lo, mut hi) = (0, n);
                while lo < hi {
                    let mid = lo.midpoint(hi);
                    let k = u32be(t, pairs + mid * 6);
                    if k == key {
                        buf.glyphs[i].x_advance += i16be(t, pairs + mid * 6 + 4) as i32;
                        break;
                    }
                    if k < key {
                        lo = mid + 1;
                    } else {
                        hi = mid;
                    }
                }
                i = j;
            }
        }
        at += len.max(6);
    }
}

/// Whether text in `script` would be shaped in `face` with other features
/// than its default language system's for a text in a language whose
/// OpenType language system tags are `langs` (a browser picks the system
/// by the text's `lang`; `None`: a language Prism does not map, which may
/// pick any). A language system the face does not have is the default, so
/// does not matter.
pub fn language_matters(face: &Face, script: Script, langs: Option<&[u32]>) -> bool {
    [face.gsub, face.gpos].iter().any(|&t| {
        let Some((at, _)) = script_table(t, script) else {
            return false;
        };
        // A language system's features: its required feature, its count
        // and indices, compared as bytes with the default's.
        let feats = |ls: Option<usize>| {
            ls.and_then(|o| t.get(o + 2..o + 6 + 2 * u16be(t, o + 4) as usize))
                .unwrap_or(&[0xFF, 0xFF, 0, 0])
        };
        let default = feats(off16(t, at, at));
        (0..u16be(t, at + 2) as usize).any(|k| {
            let rec = at + 4 + k * 6;
            #[allow(
                clippy::manual_contains,
                reason = "slice::contains links memchr, which a PIC module cannot (language tags)"
            )]
            let listed = langs.is_none_or(|l| l.iter().any(|&x| x == u32be(t, rec)));
            listed && feats(off16(t, at, rec + 4)) != default
        })
    })
}

/// Whether `cp` is an invisible character the reference browser keeps out of shaping,
/// cutting the text about it into words shaped apart
/// (`gfxFontGroup::IsInvalidChar`: the controls, ZWSP, the line and
/// paragraph separators, WJ, ZWNBSP and the bidi controls), so no
/// feature reaches across it, as HarfBuzz's would across a hidden glyph.
pub fn separates_words(cp: u32) -> bool {
    matches!(
        cp,
        0..=0x1F
            | 0x7F..=0x9F
            | 0x200B
            | 0x2028
            | 0x2029
            | 0x2060
            | 0xFEFF
            | 0x061C
            | 0x200E
            | 0x200F
            | 0x202A..=0x202E
            | 0x2066..=0x2069
    )
}

/// Whether `face` has feature `want` for `script` in language systems
/// `lang` (as `Features::lang`), in `GSUB` or `GPOS`, as a plan finds it.
pub fn has_feature(face: &Face, script: Script, lang: &[u32; MAX_LANGS], want: u32) -> bool {
    [face.gsub, face.gpos].iter().any(|&t| {
        script_table(t, script)
            .is_some_and(|(at, _)| find_feature(t, lang_table(t, at, lang), want) != NONE)
    })
}

/// Whether language systems `lang` (as `Features::lang`) pick other
/// features than the default system in any script of `face`'s `GSUB` or
/// `GPOS`: whether text in the language shapes apart in it.
pub fn language_used(face: &Face, lang: &[u32; MAX_LANGS]) -> bool {
    let none = [0; MAX_LANGS];
    [face.gsub, face.gpos].iter().any(|&t| {
        let Some(sl) = off16(t, 0, 4) else {
            return false;
        };
        let feats = |ls: Option<usize>| {
            ls.and_then(|o| t.get(o + 2..o + 6 + 2 * u16be(t, o + 4) as usize))
                .unwrap_or(&[0xFF, 0xFF, 0, 0])
        };
        (0..u16be(t, sl) as usize).any(|k| {
            let at = sl + u16be(t, sl + 2 + k * 6 + 4) as usize;
            feats(lang_table(t, at, lang)) != feats(lang_table(t, at, &none))
        })
    })
}
