//! Inline formatting: the lines of a block of text (CSS Text 3, CSS Inline 3).
//!
//! A `Text` node is a block container whose content is inline: its own text,
//! or `Run` children (an inline element, an anonymous run of text, or a
//! line break), nested as the inline elements are. Its characters, from
//! every run in order, pass through white-space processing into one stream
//! of items.
//!
//! After an instance is built, `shape_text` shapes every block's stream once:
//! each item takes its run's font, each character the first face in
//! that font's fallback list that has it, and each stretch of one font, face
//! and script is shaped with the face's OpenType tables (`shape.rs`). Every
//! item then has an advance in fx and the glyphs it draws.
//!
//! A greedy line breaker cuts the stream into lines at CSS's break
//! opportunities (UAX #14, `linebreak.rs`), measuring with the advances. A
//! line's box is as tall as the strut (the block's own font and
//! `line-height`) and every inline box on it need, aligned on their
//! baselines. Layout asks for lines at a width and for the content sizes;
//! paint walks the lines and draws the glyphs from the faces' strikes.
#![allow(
    clippy::manual_clamp,
    reason = "`Ord::clamp` is outlined with its panic at opt level z, which a PIC module cannot link: line and glyph clamps"
)]

use super::super::abi::contracts::glyph_pack::METRIC_USE_TYPO;
use super::super::document::{
    Font, BOLD_PACKS, CUT_END, CUT_START, DASH_DOTTED, DL_LINE, DL_OVER, DL_THROUGH, DL_UNDER,
    FF_DISCRETIONARY, FF_HISTORICAL, FF_NO_COMMON_LIGATURES, FF_NO_CONTEXTUAL, FF_NO_KERNING,
    FLOW_REVERSE, FLOW_WRAP, FLOW_WRAP_REVERSE, FONT0, JC_STRETCH, LB_BREAK_ALL, LB_JA_ZH,
    LB_KEEP_ALL, LB_LINE, LB_LINE_LOOSE, LB_LINE_NORMAL, LB_NO_HYPHENS, LB_WORD, LB_WRAP,
    LB_WRAP_ANYWHERE, LEVELS_END, LEVEL_APART, MAX_DECORS, MAX_FONTS, MAX_RUNS, NO_FACE,
};
use super::super::draw::fixed;
use super::super::draw::{
    dev, floor_div, snap, Arr, DrawList, Glyph as DrawGlyph, Op, Rect, Rgba, Slice, FX,
};
use super::super::fonts::MAX_FACES;
use super::super::shape::segment::{self, Presentation};
use super::super::shape::{self, Face, Features, Script};
#[cfg(not(feature = "panel"))]
use super::block::Wrap;
use core::cell::Cell;
// The code point at a byte: the one UTF-8 decoder (`shape::utf8`).
use super::super::shape::utf8 as decode;
use super::{
    cross_place, paint_border, spread, Align, Ext, Ix, Kind, Node, Size, TextAlign, Tree, Work,
    DIR_LEVELS, DIR_RESOLVED, DIR_RTL, MAX_FLEX, NONE, NO_ATOM, NO_EXT, PAGED,
};

/// UAX #14, which the line break rule (`opportunity`) applies.
#[path = "linebreak.rs"]
pub mod linebreak;

/// Stream items and shaped glyphs one tree may hold, over all blocks; the
/// most characters shaped at once (a longer stretch is shaped in pieces,
/// cut after a space where there is one); and the most fonts a document's
/// text uses, from the build's tier profile. The panel profile draws no
/// text until glyph packs can be read in place from flash (S1.6), so it
/// holds next to no shaping state.
pub const MAX_SHAPED: usize = super::super::tier::ACTIVE.max_shaped;
const SEGMENT: usize = super::super::tier::ACTIVE.segment;
const TEXT_FONTS: usize = super::super::tier::ACTIVE.text_fonts;
const _: () = assert!(TEXT_FONTS <= MAX_FONTS && MAX_SHAPED <= super::MAX_TEXT);

/// What the stream yields.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Item {
    /// A character that draws, and the code point.
    Glyph(u32),
    /// A space that remains after white-space processing.
    Space,
    /// A preserved tab (`white-space: pre` and `pre-wrap`): it reaches the
    /// next tab stop (`Tree::tab`). Shaped as a space, whose advance its
    /// own records.
    Tab,
    /// A forced line break (`<br>`, or a preserved newline).
    Break,
    /// An inline box's start (`true`) or end edge: its margin, border and
    /// padding on that side, as space on the line. It draws nothing and is
    /// glued to the text beside it: no line breaks at it.
    Edge(bool),
    /// An atomic inline (`inline-block`, `inline-flex`, an inline image):
    /// its margin box, one unbreakable piece of the line, as wide as
    /// `Tree::atom` makes it on that line.
    Atom,
}

/// One item of a block's stream and the run (or the block) it came from.
#[derive(Clone, Copy)]
pub struct Ch {
    pub node: u16,
    /// Its bidi embedding level (UAX #9) in a block whose levels the
    /// compiler resolved (`Node::dir`, `take_levels`); 0 elsewhere.
    pub level: u8,
    /// It continues a glyph cluster an earlier item started (a ligature
    /// over several characters, `share_ligatures`): no line breaks before
    /// it, as the reference browser breaks no ligature (a character within a cluster is
    /// not a cluster start in `gfxTextRun`).
    pub joined: bool,
    pub item: Item,
}

/// A shaped glyph: its face, its id there, its font, the item (in the
/// block's stream) it belongs to, its offset from the pen, and how far it
/// moves the pen; fx.
#[derive(Clone, Copy, Default)]
pub struct Shaped {
    pub id: u16,
    pub face: u8,
    pub font: u8,
    pub item: u16,
    pub y: i16,
    pub x: i32,
    pub adv: i32,
}

/// A font's vertical metrics at its size, fx: the ascent and descent of
/// its first face (its content area) and its `normal` line height.
#[derive(Clone, Copy, Default)]
pub struct Metrics {
    pub ascent: i32,
    pub descent: i32,
    pub normal: i32,
}

/// The shaped text of every block, and the faces and fonts it is shaped
/// with.
pub struct Text {
    pub faces: [Option<Face<'static>>; MAX_FACES],
    pub fonts: [Font; TEXT_FONTS],
    pub metrics: [Metrics; TEXT_FONTS],
    pub nfonts: usize,
    items: Arr<Ch, MAX_SHAPED>,
    adv: Arr<i32, MAX_SHAPED>,
    nitems: usize,
    glyphs: Arr<Shaped, MAX_SHAPED>,
    nglyphs: usize,
    buf: shape::Buffer<SEGMENT>,
}

/// The most items a block whose levels are resolved (`take_levels`)
/// holds; a longer one is laid out left to right, and the compiler refuses
/// static text that would need it.
pub const BIDI_MAX: usize = if MAX_SHAPED < 1024 { 64 } else { 512 };

/// A line's items in visual order (UAX #9 L2), as last worked out: their
/// indexes from its start and, where `Tree::bidi_order` places inline
/// boxes' edges among them, each one's advance and the order of all.
pub(super) struct Bidi {
    order: Arr<Cell<u16>, BIDI_MAX>,
    #[cfg(not(feature = "panel"))]
    w: Arr<Cell<i32>, BIDI_MAX>,
    #[cfg(not(feature = "panel"))]
    keys: Arr<Cell<u32>, BIDI_MAX>,
}

impl Bidi {
    pub const fn new() -> Bidi {
        Bidi {
            order: Arr([const { Cell::new(0) }; BIDI_MAX]),
            #[cfg(not(feature = "panel"))]
            w: Arr([const { Cell::new(0) }; BIDI_MAX]),
            #[cfg(not(feature = "panel"))]
            keys: Arr([const { Cell::new(0) }; BIDI_MAX]),
        }
    }
}

impl Text {
    /// The entries it holds: items or glyphs, whichever are more.
    pub fn held(&self) -> usize {
        self.nitems.max(self.nglyphs)
    }

    pub const fn new() -> Text {
        Text {
            faces: [None; MAX_FACES],
            fonts: [FONT0; TEXT_FONTS],
            metrics: [Metrics {
                ascent: 0,
                descent: 0,
                normal: 0,
            }; TEXT_FONTS],
            nfonts: 0,
            items: Arr([Ch {
                node: 0,
                level: 0,
                joined: false,
                item: Item::Space,
            }; MAX_SHAPED]),
            adv: Arr([0; MAX_SHAPED]),
            nitems: 0,
            glyphs: Arr([Shaped {
                id: 0,
                face: 0,
                font: 0,
                item: 0,
                y: 0,
                x: 0,
                adv: 0,
            }; MAX_SHAPED]),
            nglyphs: 0,
            buf: shape::Buffer::new(),
        }
    }
}

impl Default for Text {
    fn default() -> Self {
        Self::new()
    }
}

/// `units` of a face with `upem` units per em, at `size` fx, in fx,
/// rounded to nearest.
///
/// Out of line: called at many sites, each copy carries its own i64
/// division.
#[inline(never)]
fn scale(units: i32, size: i32, upem: u16) -> i32 {
    let n = units as i64 * size as i64;
    let d = upem.max(1) as i64;
    let v = fixed::quot(2 * n.abs() + d, 2 * d).unwrap_or(0) as i32;
    if n >= 0 {
        v
    } else {
        -v
    }
}

/// Rounded to a whole pixel, in fx (a mask floors as `floor_div` does).
fn round_px(v: i32) -> i32 {
    (v + FX / 2) & !(FX - 1)
}

/// Rounded up to a whole pixel, in fx.
fn ceil_px(v: i32) -> i32 {
    (v + FX - 1) & !(FX - 1)
}

/// What synthetic bold adds to each glyph's advance in font `f` when face
/// `face` is drawn bold (`Font::bold`), fx; else 0. The reference browser on Linux
/// emboldens with FreeType: the outline grows by a 48th of the size in
/// 26.6 fixed point, rounded down, and every advance with it (measured
/// against the reference browser: 1/3 px at 16 px, 1 px at 48 px). An fx is a 64th, as
/// 26.6 is.
///
/// Out of line: one copy rather than one per caller.
#[inline(never)]
fn bold_extra(f: &Font, face: u8) -> i32 {
    match f.faces.iter().position(|&x| x == face) {
        // A size is never negative: unsigned, no sign fix-up.
        Some(k) if (f.bold >> k) & 1 != 0 => (f.size as u32 / 48) as i32,
        _ => 0,
    }
}

/// A face's metrics at `size` fx: its ascent and descent (`OS/2` typo
/// metrics when the face asks for them, else `hhea`), each rounded up to a
/// whole pixel as the reference browser does, and its normal line height,
/// their sum and the line gap (the typo metrics' only: the reference browser on
/// Linux leaves out `hhea`'s).
fn metrics_of(face: &Face, size: i32) -> Metrics {
    let m = face.pack.metrics();
    let upem = face.pack.units_per_em;
    let (a, d, g) = if m.flags & METRIC_USE_TYPO != 0 {
        (m.typo_ascent, -m.typo_descent, m.typo_line_gap)
    } else {
        (m.hhea_ascent, -m.hhea_descent, 0)
    };
    let ascent = ceil_px(scale(a as i32, size, upem));
    let descent = ceil_px(scale(d as i32, size, upem));
    let gap = round_px(scale(g.max(0) as i32, size, upem));
    Metrics {
        ascent,
        descent,
        normal: ascent + descent + gap,
    }
}

/// The OpenType features font `f` is shaped with.
fn features(f: &Font) -> Features {
    let mut s = Features::defaults();
    if f.flags & FF_NO_KERNING != 0 {
        s.set(shape::tag(b"kern"), 0);
    }
    if f.flags & FF_NO_COMMON_LIGATURES != 0 {
        s.set(shape::tag(b"liga"), 0);
        s.set(shape::tag(b"clig"), 0);
    }
    if f.flags & FF_NO_CONTEXTUAL != 0 {
        s.set(shape::tag(b"calt"), 0);
    }
    if f.flags & FF_DISCRETIONARY != 0 {
        s.set(shape::tag(b"dlig"), 1);
    }
    if f.flags & FF_HISTORICAL != 0 {
        s.set(shape::tag(b"hlig"), 1);
    }
    for &(t, v) in fixed::at(&f.settings, ..f.nsettings as usize) {
        s.set(t, v.min(u16::MAX as u32) as u16);
    }
    s.lang = f.lang;
    s
}

/// A line: the stream items `start..end` of its block, its width in fx,
/// where the white space that hangs at its end starts (`hang..end`:
/// preserved white space, drawn only as far as the line's end; collapsible
/// white space ending a line is not in it), whether a soft wrap ends
/// it (`text-align: justify` justifies it), and whether it ends at a soft
/// hyphen, which then shows a hyphen (its width in `width`). Beside
/// floats (`block::Wrap`), the band it is in: how far it is moved down
/// past the line before (`dy`), where it starts across the content box
/// (`x`) and how wide it is (`avail`, else the width it was broken at).
#[derive(Clone, Copy, Default)]
pub struct Line {
    pub start: u32,
    pub end: u32,
    pub hang: u32,
    pub width: i32,
    pub soft: bool,
    pub hyphen: bool,
    pub dy: i32,
    pub x: i32,
    pub avail: i32,
}

/// The line breaker's state (`Tree::lines`): the line being filled, and
/// the segment read since the last break opportunity, which goes on it or
/// starts the next.
struct Breaker<'t> {
    wrap: bool,
    collapses: bool,
    /// `break-spaces`: preserved white space is content, and a line may
    /// break after each space or tab.
    breaks_spaces: bool,
    /// `overflow-wrap: anywhere` or `break-word`: a segment no line holds
    /// breaks between its grapheme clusters.
    emergency: bool,
    /// The min-content pass (`Tree::text_width`): the start edges of
    /// inline boxes opening after white space on a line with content are a
    /// piece of their own, on neither the line before nor the text they
    /// open (the reference browser's min-content, measured with borders, paddings
    /// and margins after text and atomic inlines: the reference engine breaks before them
    /// and again before their text).
    min: bool,
    max: i32,
    line: Line,
    line_empty: bool,
    /// Where the segment's content starts and ends, its width to the end
    /// of its content (white space inside it included), how many items of
    /// content it has, and the white space after its content so far.
    seg_start: u32,
    seg_end: u32,
    seg: i32,
    seg_items: u32,
    trail: i32,
    /// The white space hanging after the line's content, before the
    /// segment.
    spaces: i32,
    /// One past the last other space separator (U+3000) in the white
    /// space after the segment's content and in `spaces`, 0 for none: it
    /// is not removed where collapsible spaces are, so it hangs on the
    /// line, drawn (CSS Text 3 §4.1.2: unconditionally).
    keep: u32,
    spaces_keep: u32,
    /// How many of the segment's items are preserved white space starting
    /// a line: content, not hanging (CSS Text 3 §4.1.3 hangs only white
    /// space that ends a line).
    lead: u32,
    /// The hyphen a soft hyphen ending the segment shows if the line
    /// breaks there, and the one ending the line's content; fx, 0 for
    /// none.
    hy: i32,
    line_hy: i32,
    /// The end borders and paddings of the inline boxes open after the
    /// segment: room its line keeps for them (the reference engine's
    /// the reference browser takes them off the width a box's
    /// content is placed in).
    pend: i32,
    /// The closing edges after the segment's content and white space, or
    /// after an atomic inline, and those after the line's: on the line
    /// whatever follows, but not in the room their content needs (the reference engine
    /// breaks before them, at the end of the text or atom they close on,
    /// and lets a box that ends there end on the line: an end margin
    /// overflows, a space before them is trimmed).
    tedge: i32,
    ledge: i32,
    /// The boxes closing after the collapsible white space after an
    /// atomic inline: how wide, and where the first is. A line's first
    /// content they do not fit after ends it, and they start the next.
    sedge: i32,
    sat: u32,
    /// The lines a step ended.
    out: Arr<Line, 2>,
    nout: usize,
    /// Beside floats: their record, the block and its tree (a line's
    /// height), the height the line's band is taken across (0, a point,
    /// until the line is laid: then its height, never less, as the reference engine's
    /// `PlaceLine` redoes a line whose band its height narrows), one past
    /// the start of a line to lay again (0 for none), the line's top,
    /// where its band starts and how far it was moved down.
    #[cfg(not(feature = "panel"))]
    fl: Option<&'t Wrap>,
    #[cfg(not(feature = "panel"))]
    t: &'t Tree,
    #[cfg(not(feature = "panel"))]
    wk: &'t Work,
    #[cfg(feature = "panel")]
    t: core::marker::PhantomData<&'t Tree>,
    #[cfg(not(feature = "panel"))]
    root: usize,
    #[cfg(not(feature = "panel"))]
    hc: i32,
    #[cfg(not(feature = "panel"))]
    redo: u32,
    #[cfg(not(feature = "panel"))]
    y: i32,
    #[cfg(not(feature = "panel"))]
    bx: i32,
    #[cfg(not(feature = "panel"))]
    dy: i32,
    /// How much narrower than nothing the band is (0 or less): a
    /// right-to-left line starts at its right, the float there.
    #[cfg(not(feature = "panel"))]
    neg: i32,
}

impl Breaker<'_> {
    fn emit(&mut self, mut l: Line) {
        l.avail = self.max;
        #[cfg(not(feature = "panel"))]
        {
            if self.redo != 0 {
                return;
            }
            (l.x, l.dy) = (self.bx, self.dy);
            if self.t.nodes[self.root].dir & DIR_RTL != 0 {
                l.x += self.neg;
            }
            if let Some(v) = self.fl {
                let (vw, ox, oy) = v.at.get();
                // The band across the line's height: narrower, the line
                // is laid again in it (its edges never move out).
                let (a, b) = self.t.line_reach(self.wk, self.root, &l, vw);
                self.hc = self.hc.max(a + b);
                let (lo, hi, _, _) = v.fl.band(oy + self.y, self.hc, ox, ox + vw);
                let lo = (lo - ox).max(self.bx);
                let w = (hi - ox).min(self.bx + self.max + self.neg) - lo;
                if lo > self.bx || w < self.max && self.max > 0 {
                    (self.bx, self.max, self.neg) = (lo, w.max(0), w.min(0));
                    self.redo = l.start + 1;
                    return;
                }
                self.y += a + b;
            }
            self.dy = 0;
            self.hc = 0;
            self.band();
        }
        if self.nout < self.out.len() {
            self.out[self.nout] = l;
            self.nout += 1;
        }
    }

    /// Beside floats, the band the line at `y` is in, its height the
    /// line's (CSS 2.2 §9.5: a line box beside a float is shortened):
    /// where it starts and how wide it is.
    #[cfg(not(feature = "panel"))]
    fn band(&mut self) {
        if let Some(v) = self.fl {
            let (w, ox, oy) = v.at.get();
            let (l, r, _, _) = v.fl.band(oy + self.y, self.hc, ox, ox + w);
            (self.bx, self.max, self.neg) = (l - ox, (r - l).max(0), (r - l).min(0));
        }
    }

    /// Beside floats, a line that wraps whose first content, `need` wide,
    /// does not fit its band goes down past the floats until it fits or no
    /// float is beside it (the reference browser's `RedoNextBand`; a line that does not
    /// wrap stays beside them, overflowing).
    #[cfg(not(feature = "panel"))]
    fn drop_down(&mut self, need: i32) {
        while need > self.max && self.redo == 0 {
            let Some(v) = self.fl else { return };
            let (w, ox, oy) = v.at.get();
            let (_, _, next, any) = v.fl.band(oy + self.y, self.hc, ox, ox + w);
            if !any {
                return;
            }
            let d = next - oy - self.y;
            self.y += d;
            self.dy += d;
            self.hc = 0;
            self.band();
        }
    }

    /// Lay the line from item `at` again (`redo`), in its narrower band.
    #[cfg(not(feature = "panel"))]
    fn restart(&mut self, at: u32) {
        self.line = Line {
            start: at,
            end: at,
            ..Line::default()
        };
        self.line_empty = true;
        (self.seg, self.seg_items, self.trail, self.spaces) = (0, 0, 0, 0);
        (self.keep, self.spaces_keep, self.lead) = (0, 0, 0);
        (self.hy, self.line_hy, self.tedge, self.ledge) = (0, 0, 0, 0);
        self.redo = 0;
    }

    /// If the segment's content does not fit after the line's, the line
    /// ends before it (where the last opportunity was). Content of no
    /// width fits on a line whose content does (the reference engine's `CanPlaceFrame`:
    /// empty frames; past a line that overflows, the first opportunity).
    fn fit(&mut self) {
        let w = self.line.width + self.spaces + self.ledge;
        if self.wrap
            && !self.line_empty
            && self.seg_items > 0
            && (self.seg + self.hy != 0 || w > self.max)
            && w + self.seg + self.hy + self.pend > self.max
        {
            self.wrap_at(self.seg_start);
        }
    }

    /// End the line with a soft wrap before item `at`.
    fn wrap_at(&mut self, at: u32) {
        // Preserved white space hangs on the line it ends, drawn (a box
        // around it shows) though it takes no width.
        self.line.hang = self.line.end;
        if !self.collapses {
            self.line.end = at;
        }
        self.line.end = self.line.end.max(self.spaces_keep);
        self.line.soft = true;
        self.line.width += self.line_hy + self.ledge;
        self.line.hyphen = self.line_hy != 0;
        self.emit(self.line);
        self.line = Line {
            start: at,
            end: at,
            ..Line::default()
        };
        self.line_empty = true;
        self.spaces = 0;
        self.ledge = 0;
        self.spaces_keep = 0;
        self.line_hy = 0;
    }

    /// The segment, longer than a line, breaks before item `idx`
    /// (`emergency`): on a line of its own, after the line's content.
    fn split(&mut self, idx: u32) {
        if !self.line_empty {
            self.wrap_at(self.seg_start);
        }
        self.commit();
        self.wrap_at(idx);
    }

    /// Put the segment on the line.
    fn commit(&mut self) {
        self.fit();
        #[cfg(not(feature = "panel"))]
        if self.wrap && self.line_empty && self.seg_items > 0 {
            self.drop_down(self.spaces + self.seg + self.hy + self.pend);
        }
        if self.wrap && self.line_empty && self.sedge != 0 && self.seg + self.pend > self.max {
            let (e, end) = (self.sedge, self.seg_end);
            self.line.width += self.seg - e;
            self.line.end = self.sat;
            self.wrap_at(self.sat);
            (self.seg, self.seg_start, self.seg_end, self.trail) = (e, self.sat, end, 0);
        }
        self.sedge = 0;
        if self.seg_items > 0 {
            self.line.width += self.spaces + self.ledge + self.seg;
            self.line.end = self.seg_end;
            self.line_empty = false;
            self.spaces = self.trail;
            self.ledge = self.tedge;
            self.spaces_keep = self.keep;
            self.line_hy = self.hy;
            self.hy = 0;
        } else {
            self.spaces += self.trail;
            self.ledge += self.tedge;
            self.spaces_keep = self.spaces_keep.max(self.keep);
        }
        self.tedge = 0;
        self.seg = 0;
        self.seg_items = 0;
        self.trail = 0;
        self.keep = 0;
        self.lead = 0;
    }

    /// Item `idx`, `adv` wide, joins the segment's content.
    fn content(&mut self, idx: u32, adv: i32) {
        if self.seg_items == 0 {
            self.seg_start = idx;
        }
        self.seg += self.trail + self.tedge + adv;
        self.trail = 0;
        self.tedge = 0;
        self.sedge = 0;
        self.keep = 0;
        self.seg_items += 1;
        self.seg_end = idx + 1;
    }

    /// Whether preserved white space here starts a line.
    fn leads(&self) -> bool {
        self.line_empty && self.seg_items == self.lead && !self.collapses
    }

    /// End the line at a forced break or the block's end, item `end`:
    /// preserved white space before it is on the line, hanging only where
    /// it passes the line's end (CSS Text 3 §4.1.3: conditionally).
    /// Text that does not wrap hangs nothing: its white space is content.
    fn close(&mut self, end: u32) {
        self.line_hy = 0;
        self.line.hang = self.line.end;
        self.line.end = self.line.end.max(self.spaces_keep);
        self.line.width += self.ledge;
        if !self.collapses {
            self.line.end = end;
            self.line.width += if self.wrap {
                self.spaces.min(self.max - self.line.width).max(0)
            } else {
                self.line.hang = end;
                self.spaces
            };
        }
        self.emit(self.line);
    }
}

/// The characters of block `root` after white-space processing.
struct Stream<'t> {
    nodes: Slice<'t, Node>,
    text: Slice<'t, u8>,
    root: usize,
    stop: usize,
    /// The node whose text is being read, and the byte offset in it.
    node: usize,
    off: usize,
    collapse: bool,
    keep_newlines: bool,
    /// A collapsible space waits for the next glyph, from this node.
    pending: Option<u16>,
    /// Nothing has drawn since the start of the block or the last break,
    /// so a collapsible space there is removed.
    at_start: bool,
    exts: Slice<'t, Ext>,
    /// Edges of the inline boxes entered and left on the way to the next
    /// leaf, to read before it.
    trans: Arr<Ch, EDGES>,
    ntrans: usize,
    trans_at: usize,
    /// Edges met while a collapsible space waits: they follow it.
    deferred: Arr<Ch, EDGES>,
    ndeferred: usize,
    /// Items to yield, in order, before reading on.
    out: Arr<Ch, { EDGES + 2 }>,
    nout: usize,
    out_at: usize,
    /// A forced break waits for the edges of the boxes it ends, which
    /// close before it, on its line (a `<br>` ending its box leaves it
    /// complete: the reference engine's inline reflow); what came
    /// after them, read.
    brk: Option<u16>,
    held: Option<Raw>,
}

/// Inline boxes nested in one block that have edges, and edges queued at
/// once.
const DEPTH: usize = 8;
const EDGES: usize = 2 * DEPTH;
const CH0: Ch = Ch {
    node: 0,
    level: 0,
    joined: false,
    item: Item::Space,
};

/// The inline box `n`'s start and end edges, fx: margin, border and padding
/// on each side (0, 0 for a node with none); a right-to-left box starts
/// on the right.
fn edges_of(nodes: &[Node], exts: &[Ext], n: usize) -> (i32, i32) {
    let node = fixed::at(nodes, n);
    if node.kind != Kind::Run || node.hidden || node.ext == NO_EXT {
        return (0, 0);
    }
    let x = fixed::at(exts, node.ext as usize);
    let side = |k: usize| x.margin[k] + x.border[k] + x.pad[k];
    if node.dir & DIR_RTL != 0 {
        (side(1), side(3))
    } else {
        (side(3), side(1))
    }
}

/// What a stream reads for an atomic inline: past every code point.
const ATOM: u32 = u32::MAX;

/// What a stream reads next: a character, a `<br>`, or an inline box's edge.
#[derive(Clone, Copy)]
enum Raw {
    Char(u16, u32),
    Brk(u16),
    Edge(u16, bool),
}

/// One past the last node of `i`'s subtree (nodes are in pre-order): the
/// next sibling of `i` or of its nearest ancestor that has one.
fn subtree_end(nodes: &[Node], len: usize, i: usize) -> usize {
    let mut a = i;
    loop {
        let next = fixed::at(nodes, a).next;
        if next != NONE {
            return next as usize;
        }
        let p = nodes[a].parent;
        if p == NONE {
            return len;
        }
        a = p as usize;
    }
}

impl<'t> Stream<'t> {
    fn new(
        nodes: &'t [Node],
        exts: &'t [Ext],
        text: &'t [u8],
        len: usize,
        root: usize,
    ) -> Stream<'t> {
        let mode = fixed::at(nodes, root).white_space;
        Stream {
            nodes: Slice(nodes),
            text: Slice(text),
            root,
            stop: subtree_end(nodes, len, root),
            node: root,
            off: 0,
            collapse: mode.collapses(),
            keep_newlines: mode.keeps_newlines(),
            pending: None,
            at_start: true,
            exts: Slice(exts),
            trans: Arr([CH0; EDGES]),
            ntrans: 0,
            trans_at: 0,
            deferred: Arr([CH0; EDGES]),
            ndeferred: 0,
            out: Arr([CH0; EDGES + 2]),
            nout: 0,
            out_at: 0,
            brk: None,
            held: None,
        }
    }

    fn edged(&self, n: usize) -> bool {
        edges_of(&self.nodes, &self.exts, n) != (0, 0)
    }

    /// Whether node `n` is an empty inline box whose `line-height` or font
    /// is not its parent's: on its line all the same (CSS 2 §10.8), so it
    /// is a leaf with a start edge of no width, which `line_reach` meets.
    fn strut(&self, n: usize) -> bool {
        let r = &self.nodes[n];
        let p = &self.nodes[r.parent as usize];
        r.kind == Kind::Run
            && r.first == NONE
            && r.text_len == 0
            && !r.brk
            && (r.line_height != p.line_height || r.font != p.font)
    }

    /// Whether node `n`, in the block, is an atomic inline.
    fn atom(&self, n: usize) -> bool {
        n != self.root && self.nodes[n].kind != Kind::Run
    }

    /// The inline boxes from `n` up to the block, innermost first.
    fn boxes_up(&self, mut n: usize, out: &mut Arr<usize, { DEPTH * 4 }>) -> usize {
        let mut k = 0;
        while n != self.root && n < self.stop && k < out.len() {
            out[k] = n;
            k += 1;
            n = self.nodes[n].parent as usize;
        }
        k
    }

    /// Queue the edges crossed going from leaf `a` to leaf `b` (`stop` for
    /// the end): the ends of the boxes left, innermost first, then the
    /// starts of the boxes entered, outermost first.
    fn cross(&mut self, a: usize, b: usize) {
        let mut ca = Arr([0usize; DEPTH * 4]);
        let mut cb = Arr([0usize; DEPTH * 4]);
        let mut i = self.boxes_up(a, &mut ca);
        let mut j = self.boxes_up(b, &mut cb);
        while i > 0 && j > 0 && ca[i - 1] == cb[j - 1] {
            i -= 1;
            j -= 1;
        }
        self.ntrans = 0;
        self.trans_at = 0;
        // A part of an inline split around a block has no edge on the
        // side where another part continues it (`Node::cut`); nor has a
        // box with no margin, border or padding on that side, so text is
        // shaped across it (CSS Text 3 §7.3: no formatting change there).
        for &n in ca.iter().take(i) {
            let end = edges_of(&self.nodes, &self.exts, n).1 != 0;
            if end && self.nodes[n].cut & CUT_END == 0 && self.ntrans < EDGES {
                self.trans[self.ntrans] = Ch {
                    node: n as u16,
                    level: 0,
                    joined: false,
                    item: Item::Edge(false),
                };
                self.ntrans += 1;
            }
        }
        for &n in cb.iter().take(j).rev() {
            let start = edges_of(&self.nodes, &self.exts, n).0 != 0 || self.strut(n);
            if start && self.nodes[n].cut & CUT_START == 0 && self.ntrans < EDGES {
                self.trans[self.ntrans] = Ch {
                    node: n as u16,
                    level: 0,
                    joined: false,
                    item: Item::Edge(true),
                };
                self.ntrans += 1;
            }
        }
    }

    fn text_of(&self, n: &Node) -> &'t [u8] {
        self.text
            .at(n.text_start as usize..(n.text_start + n.text_len) as usize)
    }

    /// The next node holding text or a break, after `node`.
    /// An inline box with edges is a leaf even when it holds no text: its
    /// edges are on the line. Any other box is an atomic inline: a leaf
    /// whose subtree is its own.
    fn next_leaf(&mut self) -> bool {
        let from = self.node;
        let mut n = if self.atom(from) {
            subtree_end(&self.nodes, self.stop, from)
        } else {
            from + 1
        };
        while n < self.stop {
            let r = &self.nodes[n];
            if self.atom(n) {
                if !r.hidden {
                    self.cross(from, n);
                    self.node = n;
                    self.off = 0;
                    return true;
                }
                n = subtree_end(&self.nodes, self.stop, n);
                continue;
            }
            if !r.hidden && (r.text_len > 0 || r.brk || self.edged(n) || self.strut(n)) {
                self.cross(from, n);
                self.node = n;
                self.off = 0;
                return true;
            }
            n += 1;
        }
        self.cross(from, self.stop);
        self.node = self.stop;
        false
    }

    /// The next raw character: its node, code point, or a `<br>` (`None`
    /// as the code point). `None` at the end.
    fn raw(&mut self) -> Option<Raw> {
        loop {
            if self.trans_at < self.ntrans {
                let c = self.trans[self.trans_at];
                self.trans_at += 1;
                if let Item::Edge(open) = c.item {
                    return Some(Raw::Edge(c.node, open));
                }
            }
            if self.node >= self.stop {
                return None;
            }
            let n = &self.nodes[self.node];
            if self.atom(self.node) {
                if self.off == 0 {
                    self.off = 1;
                    return Some(Raw::Char(self.node as u16, ATOM));
                }
            } else if self.node != self.root || self.nodes[self.root].first == NONE {
                if n.brk && self.off == 0 {
                    self.off = 1;
                    return Some(Raw::Brk(self.node as u16));
                }
                let s = self.text_of(n);
                if !n.brk && self.off < s.len() {
                    let (cp, used) = decode(fixed::at(s, self.off..));
                    self.off += used;
                    return Some(Raw::Char(self.node as u16, cp));
                }
            }
            self.next_leaf();
        }
    }

    /// Queue `c` to yield.
    fn emit(&mut self, c: Ch) {
        if self.nout < self.out.len() {
            self.out[self.nout] = c;
            self.nout += 1;
        }
    }

    /// Queue the edges that waited for a space.
    fn emit_deferred(&mut self) {
        for k in 0..self.ndeferred {
            let c = self.deferred[k];
            self.emit(c);
        }
        self.ndeferred = 0;
    }
}

impl Iterator for Stream<'_> {
    type Item = Ch;

    fn next(&mut self) -> Option<Ch> {
        loop {
            if self.out_at < self.nout {
                let c = self.out[self.out_at];
                self.out_at += 1;
                return Some(c);
            }
            self.nout = 0;
            self.out_at = 0;
            let raw = match self.held.take() {
                Some(r) => Some(r),
                None => self.raw(),
            };
            if let Some(node) = self.brk {
                if !matches!(raw, Some(Raw::Edge(_, false))) {
                    self.brk = None;
                    self.held = raw;
                    return Some(Ch {
                        node,
                        level: 0,
                        joined: false,
                        item: Item::Break,
                    });
                }
            }
            let Some(raw) = raw else {
                // A space waiting at the end is removed; the edges after
                // it are not.
                self.pending = None;
                if self.ndeferred > 0 {
                    self.emit_deferred();
                    continue;
                }
                return None;
            };
            let (node, cp) = match raw {
                Raw::Edge(node, open) => {
                    let c = Ch {
                        node,
                        level: 0,
                        joined: false,
                        item: Item::Edge(open),
                    };
                    if self.pending.is_some() {
                        // After the space that waits, which is outside
                        // this edge (it came first).
                        if self.ndeferred < EDGES {
                            self.deferred[self.ndeferred] = c;
                            self.ndeferred += 1;
                        }
                        continue;
                    }
                    return Some(c);
                }
                Raw::Brk(node) => (node, None),
                Raw::Char(node, cp) => (node, Some(cp)),
            };
            let newline = cp == Some('\n' as u32);
            if cp.is_none() || (newline && self.keep_newlines) {
                // `<br>` or a kept newline: spaces before it are removed.
                self.pending = None;
                self.at_start = true;
                self.emit_deferred();
                self.brk = Some(node);
                continue;
            }
            let cp = cp.unwrap_or(0x20);
            let white = matches!(cp, 0x20 | 0x09 | 0x0A | 0x0C | 0x0D);
            if white {
                if !self.collapse {
                    self.at_start = false;
                    return Some(Ch {
                        node,
                        level: 0,
                        joined: false,
                        item: if cp == 0x09 { Item::Tab } else { Item::Space },
                    });
                }
                if !self.at_start && self.pending.is_none() {
                    self.pending = Some(node);
                }
                continue;
            }
            self.at_start = false;
            let glyph = Ch {
                node,
                level: 0,
                joined: false,
                item: if cp == ATOM {
                    Item::Atom
                } else {
                    Item::Glyph(cp)
                },
            };
            if let Some(sp) = self.pending.take() {
                self.emit(Ch {
                    node: sp,
                    level: 0,
                    joined: false,
                    item: Item::Space,
                });
                self.emit_deferred();
                self.emit(glyph);
                continue;
            }
            return Some(glyph);
        }
    }
}

pub use linebreak::Opportunity;

/// The line break value (`linebreak::value`) of a stream item: a glyph's
/// code point's; a space's, a preserved tab's (BA, as U+0009) and a forced
/// break's (LF) by what they stand for; an edge is not there for the
/// algorithm.
fn break_value(item: Item) -> u8 {
    match item {
        Item::Glyph(cp) => linebreak::value(cp),
        Item::Space => linebreak::SPACE,
        Item::Tab => linebreak::TAB,
        Item::Break => linebreak::LINE_FEED,
        Item::Edge(_) => linebreak::SKIP,
        // Past the rules `opportunity` applies itself: as an ideograph
        // (ID) is (CSS Text 3 §5.1).
        Item::Atom => linebreak::value(0x4E00),
    }
}

/// The line break rule (CSS Text 3 §5), at the boundary after item `k` of
/// a stream of `n` items `item` reads, by line breaking values `lb`
/// (`document::LB_*`): what `Tree::lines` takes. Its UAX #14
/// rules follow `LineBreakTest` (`linebreak::R_UAX14`).
///
/// - After a forced break (`<br>`, a preserved newline): it must.
/// - Between characters, spaces and tabs: UAX #14 (`linebreak.rs`), every
///   rule, but after a space, which is an opportunity whatever follows
///   (as the reference engine breaks lines). Spaces hang at the end of the line they end.
///   A hard line break UAX #14 finds after a character (U+000B, U+0085,
///   U+2028, U+2029) is only an opportunity: CSS forces breaks only at
///   preserved segment breaks and `<br>`, as the reference browser does.
/// - Not around an inline box's edge where it touches a character (it is
///   glued to the text beside it); between a space and an edge, UAX #14
///   between the space and what follows the edges.
/// - Tailored as the reference browser does (`linebreak::R_*`, `linebreak::loose`):
///   `word-break: break-all` and `keep-all`, `line-break: normal` and
///   `loose`; `line-break: anywhere` breaks between any grapheme clusters
///   and before white space. After a soft hyphen, unless `hyphens: none`.
pub fn opportunity(n: usize, item: impl Fn(usize) -> Item, k: usize, lb: u8) -> Opportunity {
    use linebreak::*;
    let cur = item(k);
    if cur == Item::Break {
        return Opportunity::Forced;
    }
    if k + 1 >= n {
        return Opportunity::None;
    }
    let (word, line) = (lb & LB_WORD, lb & LB_LINE);
    let mut rules = match word {
        LB_BREAK_ALL => R_BREAK_ALL | R_CJ_ID,
        LB_KEEP_ALL => R_KEEP_ALL,
        _ => 0,
    };
    if matches!(line, LB_LINE_NORMAL | LB_LINE_LOOSE) {
        rules |= R_CJ_ID | R_NORMAL;
    }
    if line == LB_LINE_LOOSE {
        rules |= R_LOOSE;
    }
    if lb & LB_JA_ZH != 0 {
        rules |= R_JA_ZH;
    }
    let next = item(k + 1);
    match (cur, next) {
        // Where an atomic inline meets text or another across inline box
        // edges, after the edges that close and before those that open:
        // each is glued to what it closes or opens (the reference browser).
        (Item::Atom | Item::Glyph(_), Item::Edge(true))
        | (Item::Edge(false), Item::Edge(true) | Item::Atom | Item::Glyph(_)) => {
            let (mut a, mut b) = (k, k + 1);
            while a > 0 && matches!(item(a), Item::Edge(_)) {
                a -= 1;
            }
            while b + 1 < n && matches!(item(b), Item::Edge(_)) {
                b += 1;
            }
            match (item(a), item(b)) {
                (Item::Atom, Item::Glyph(_) | Item::Atom) | (Item::Glyph(_), Item::Atom) => {
                    Opportunity::Allowed
                }
                // After white space, the boxes it ends close first.
                (Item::Space | Item::Tab, _) if cur == Item::Edge(false) => {
                    between(n, |i| break_value(item(i)), k + 1, rules)
                }
                // Boxes closing after a forced break and the white space
                // it removed (`Stream`): the reference browser breaks
                // after them, as after that space.
                (Item::Break, _) if (a + 1..=k).all(|i| item(i) == Item::Edge(false)) => {
                    Opportunity::Allowed
                }
                _ => Opportunity::None,
            }
        }
        (Item::Edge(_), _)
        | (Item::Glyph(_) | Item::Atom, Item::Edge(_))
        | (Item::Space | Item::Tab, Item::Edge(false)) => Opportunity::None,
        // Before and after an atomic inline, even where a no-break space, a
        // word joiner or a ZWJ joins it (CSS Text 3 §5.1): the reference browser
        // breaks there too.
        (Item::Atom, Item::Glyph(_) | Item::Atom) | (Item::Glyph(_), Item::Atom) => {
            Opportunity::Allowed
        }
        (Item::Glyph(0xAD), _) if lb & LB_NO_HYPHENS != 0 => Opportunity::None,
        (Item::Glyph(_), Item::Glyph(_) | Item::Space | Item::Tab) if line == LB_LINE => {
            if cluster_break(n, &item, k + 1) {
                Opportunity::Allowed
            } else {
                Opportunity::None
            }
        }
        _ => {
            if let (Item::Glyph(l), Item::Glyph(r)) = (cur, next) {
                if let Some(b) = loose(l, r, rules) {
                    return if b {
                        Opportunity::Allowed
                    } else {
                        Opportunity::None
                    };
                }
            }
            match between(n, |i| break_value(item(i)), k + 1, rules) {
                Opportunity::Forced => Opportunity::Allowed,
                o => o,
            }
        }
    }
}

/// Item `k` of the stream from item `item0` of `t`: one type of reader
/// for every caller, so `cluster_break` is one copy.
fn items_at(t: &Text, item0: usize) -> impl Fn(usize) -> Item + '_ {
    move |k| t.items[item0 + k].item
}

/// Whether a grapheme cluster boundary comes before item `i` of the `n`
/// items `item` reads (`segment::grapheme_break`).
fn cluster_break<F: Fn(usize) -> Item>(n: usize, item: &F, i: usize) -> bool {
    segment::grapheme_break(n, |k| code(item(k)), i)
}

/// The code point an item is shaped as.
fn code(item: Item) -> u32 {
    match item {
        Item::Glyph(cp) => cp,
        _ => 0x20,
    }
}

/// Tab stops are `TAB_SIZE` spaces apart (CSS `tab-size`'s initial value).
const TAB_SIZE: i32 = 8;

impl Tree {
    /// One past the last node of `i`'s subtree.
    pub(super) fn subtree_end(&self, i: usize) -> usize {
        subtree_end(&self.nodes, self.len, i)
    }

    /// Set the faces (the module's loaded packs, in the document's order)
    /// and the document's fonts, and each font's metrics.
    pub fn set_fonts(&mut self, faces: &[Option<Face<'static>>], fonts: &[Font]) {
        let t = &mut self.shaped;
        for (k, slot) in t.faces.iter_mut().enumerate() {
            *slot = faces.get(k).copied().flatten();
        }
        t.nfonts = fonts.len().min(TEXT_FONTS);
        for (k, f) in fonts.iter().take(TEXT_FONTS).enumerate() {
            t.fonts[k] = *f;
            t.metrics[k] = match f.faces[0] {
                NO_FACE => Metrics::default(),
                x => t
                    .faces
                    .get(x as usize)
                    .copied()
                    .flatten()
                    .map(|face| metrics_of(&face, f.size))
                    .unwrap_or_default(),
            };
        }
    }

    /// The metrics of font `k`.
    pub fn font_metrics(&self, k: u8) -> Metrics {
        self.shaped.metrics[(k as usize).min(TEXT_FONTS - 1)]
    }

    /// Shape every block's text, once the tree is built.
    pub fn shape_text(&mut self) {
        let Tree {
            nodes,
            exts,
            text,
            len,
            shaped,
            overflowed,
            refused,
            ..
        } = self;
        shaped.nitems = 0;
        shaped.nglyphs = 0;
        for root in 0..*len {
            if nodes[root].kind != Kind::Text {
                continue;
            }
            let item0 = shaped.nitems;
            let glyph0 = shaped.nglyphs;
            for c in Stream::new(&nodes[..], &exts[..], &text[..], *len, root) {
                if shaped.nitems == MAX_SHAPED {
                    *overflowed = true;
                    break;
                }
                shaped.items[shaped.nitems] = c;
                // An edge advances by its margin, border and padding; a
                // character by what shaping gives it.
                let (start, end) = edges_of(&nodes[..], &exts[..], c.node as usize);
                shaped.adv[shaped.nitems] = match c.item {
                    Item::Edge(true) => start,
                    Item::Edge(false) => end,
                    _ => 0,
                };
                shaped.nitems += 1;
            }
            let resolved = take_levels(shaped, &nodes[root], &text[..], item0);
            if resolved {
                nodes[root].dir |= DIR_RESOLVED;
            } else {
                nodes[root].dir &= !DIR_RESOLVED;
            }
            // Right-to-left text the compiler did not resolve (text the
            // model binds) is refused: the reference browser would reorder it.
            let rtl = !resolved
                && shaped.items[item0..shaped.nitems]
                    .iter()
                    .any(|c| matches!(c.item, Item::Glyph(cp) if rtl_char(cp)));
            if rtl {
                *refused = true;
            } else {
                shape_block(shaped, &nodes[..], item0, overflowed);
            }
            let n = &mut nodes[root];
            n.item0 = item0 as Ix;
            n.nitems = (shaped.nitems - item0) as Ix;
            n.glyph0 = glyph0 as Ix;
            n.nglyphs = (shaped.nglyphs - glyph0) as Ix;
        }
    }

    /// Item `k` of block `root`'s stream.
    fn item(&self, root: usize, k: u32) -> Ch {
        self.shaped.items[self.nodes[root].item0 as usize + k as usize]
    }

    /// Item `k`'s advance on a line `w` fx wide (an atomic inline's
    /// depends on it).
    fn advance(&self, wk: &Work, root: usize, k: u32, w: i32) -> i32 {
        let c = self.item(root, k);
        if c.item == Item::Atom {
            let m = self.ext_of(c.node as usize).margin;
            return self.atom_box(wk, c.node as usize, w).0 + m[1] + m[3];
        }
        self.shaped.adv[self.nodes[root].item0 as usize + k as usize]
    }

    /// Item `k`'s advance when it starts `at` fx from the content box's
    /// start edge: a tab's reaches the next tab stop, `TAB_SIZE` of its
    /// spaces apart, or the one after when less than half a space would
    /// remain (CSS Text 3 §4.2, which says half a `ch`); anything else's
    /// is its own.
    /// Item `idx`'s advance on line `l` of block `root`, `w` fx wide and
    /// aligned `off` fx in, the pen `at` fx from the content box's start:
    /// white space hanging at the line's end reaches no further than `w`
    /// from the line's start, whatever the alignment (as the reference browser collapses
    /// what would overflow; CSS Text 3 §4.1.3 allows it).
    #[allow(
        clippy::too_many_arguments,
        reason = "an item, its line and where the pen is on it"
    )]
    fn advance_on(
        &self,
        wk: &Work,
        root: usize,
        l: &Line,
        idx: u32,
        at: i32,
        off: i32,
        w: i32,
    ) -> i32 {
        let adv = self.advance_at(wk, root, idx, at, w);
        if self.trimmed(root, l, idx) {
            0
        } else if idx < l.hang
            || matches!(
                self.item(root, idx).item,
                Item::Glyph(0x3000) | Item::Edge(_)
            )
        {
            adv + self.gap(root, l, idx, w)
        } else {
            adv.min(w + off - at).max(0)
        }
    }

    /// Whether item `idx` of line `l` of block `root` is a collapsible
    /// space before the boxes closing at the line's end: trimmed, as
    /// The reference engine's `TrimTrailingWhiteSpace` trims through them.
    fn trimmed(&self, root: usize, l: &Line, idx: u32) -> bool {
        self.item(root, idx).item == Item::Space
            && self.nodes[root].white_space.collapses()
            && idx + 1 < l.end
            && (idx + 1..l.end).all(|k| self.item(root, k).item == Item::Edge(false))
    }

    /// What `text-align: justify` adds to item `idx` of line `l` of block
    /// `root`, `w` fx wide: a line a soft wrap ends shares what it leaves
    /// out among its spaces and no-break spaces, not those hanging at its
    /// end (CSS Text 3 §7.3, as the reference browser justifies text of no CJK language:
    /// between words), each the next part of an even division.
    fn gap(&self, root: usize, l: &Line, idx: u32, w: i32) -> i32 {
        // Beside floats, its band's.
        let w = w.min(l.avail);
        #[cfg(not(feature = "panel"))]
        if self.align(root, l) != TextAlign::Justify || l.width >= w {
            return 0;
        }
        #[cfg(feature = "panel")]
        if self.nodes[root].text_align != TextAlign::Justify || !l.soft || l.width >= w {
            return 0;
        }
        let space = |k: u32| {
            matches!(self.item(root, k).item, Item::Space | Item::Glyph(0xA0))
                && !self.trimmed(root, l, k)
        };
        if !space(idx) {
            return 0;
        }
        let (mut k, mut n) = (0u64, 0u64);
        for j in l.start..l.hang {
            if space(j) {
                k += (j < idx) as u64;
                n += 1;
            }
        }
        let free = (w - l.width) as u64;
        let upto = |k: u64| (free * k).checked_div(n).unwrap_or(0);
        (upto(k + 1) - upto(k)) as i32
    }

    /// The pen's offset (fx, from the start of the line) before item `k`
    /// of text block `root`, along its first line: where a caret at that
    /// character stands in a one-line field. Past its items, its end.
    pub fn pen_before(&self, wk: &Work, root: usize, k: u32) -> i32 {
        let n = self.nodes[root].nitems as u32;
        let mut pos = 0;
        for idx in 0..k.min(n) {
            pos += self.advance_at(wk, root, idx, pos, i32::MAX);
        }
        pos
    }

    /// Items in text block `root`'s stream.
    pub fn item_count(&self, root: usize) -> u32 {
        self.nodes[root].nitems as u32
    }

    fn advance_at(&self, wk: &Work, root: usize, k: u32, at: i32, w: i32) -> i32 {
        let adv = self.advance(wk, root, k, w);
        if self.item(root, k).item != Item::Tab {
            return adv;
        }
        let stop = TAB_SIZE * adv;
        if stop <= 0 {
            return adv;
        }
        let next = (floor_div(at, stop) + 1) * stop;
        let mut w = next - at;
        if w < adv / 2 {
            w += stop;
        }
        w
    }

    /// The glyphs of block `root`.
    fn glyphs(&self, root: usize) -> &[Shaped] {
        let n = &self.nodes[root];
        &self.shaped.glyphs[n.glyph0 as usize..n.glyph0 as usize + n.nglyphs as usize]
    }

    /// Cut block `root`'s stream into lines `w` fx wide (`i32::MAX`: only
    /// forced breaks; 0: every opportunity), calling `f` for each. The
    /// stream is read in segments, each ending at a break opportunity
    /// (`opportunity`): a segment goes on the line if its content fits,
    /// and the white space at its end hangs. Text that may not wrap, or a
    /// segment longer than the line, overflows it. Returns the number of
    /// lines.
    pub fn lines(&self, wk: &Work, root: usize, w: i32, mut f: impl FnMut(Line)) -> u32 {
        let mut b = self.breaker(wk, root, w);
        let mut lines = 0u32;
        // One step past the last item: the end.
        let mut idx = 0;
        while idx <= self.nodes[root].nitems as u32 {
            self.break_step(wk, root, &mut b, idx);
            for &l in &b.out[..b.nout] {
                lines += 1;
                f(l);
            }
            idx += 1;
            #[cfg(not(feature = "panel"))]
            if b.redo != 0 {
                idx = b.redo - 1;
                b.restart(idx);
            }
        }
        lines
    }

    /// The breaker `lines` starts block `root` with at width `w`: apart
    /// from it, so it is built by one copy, not one for each caller's `f`.
    #[inline(never)]
    fn breaker<'a>(&'a self, wk: &'a Work, root: usize, w: i32) -> Breaker<'a> {
        let node = &self.nodes[root];
        let lb = node.line_break;
        #[cfg(feature = "panel")]
        let _ = wk;
        #[allow(unused_mut, reason = "a panel has no float bands to find")]
        let mut b = Breaker {
            wrap: node.white_space.wraps(),
            collapses: node.white_space.collapses(),
            breaks_spaces: node.white_space.breaks_spaces(),
            // `break-word` (either property's) leaves min-content (`w`
            // negative) alone; `anywhere` does not.
            emergency: lb & LB_WRAP == LB_WRAP_ANYWHERE
                || lb & LB_WORD == LB_WORD
                || (lb & LB_WRAP != 0 && w >= 0),
            min: w < 0,
            max: if w == i32::MAX { i32::MAX } else { w.max(0) },
            line: Line::default(),
            line_empty: true,
            seg_start: 0,
            seg_end: 0,
            seg: 0,
            seg_items: 0,
            trail: 0,
            spaces: 0,
            keep: 0,
            spaces_keep: 0,
            lead: 0,
            hy: 0,
            line_hy: 0,
            pend: 0,
            tedge: 0,
            ledge: 0,
            sedge: 0,
            sat: 0,
            out: Arr([Line::default(); 2]),
            nout: 0,
            #[cfg(not(feature = "panel"))]
            fl: self
                .wraps
                .iter()
                .find(|v| v.node.get() == root as u16 && v.at.get().0 == w),
            #[cfg(not(feature = "panel"))]
            t: self,
            #[cfg(not(feature = "panel"))]
            wk,
            #[cfg(feature = "panel")]
            t: core::marker::PhantomData,
            #[cfg(not(feature = "panel"))]
            root,
            #[cfg(not(feature = "panel"))]
            hc: 0,
            #[cfg(not(feature = "panel"))]
            redo: 0,
            #[cfg(not(feature = "panel"))]
            y: 0,
            #[cfg(not(feature = "panel"))]
            bx: 0,
            #[cfg(not(feature = "panel"))]
            dy: 0,
            #[cfg(not(feature = "panel"))]
            neg: 0,
        };
        #[cfg(not(feature = "panel"))]
        b.band();
        b
    }

    /// `lines`' step at item `idx` of block `root` (one past the last: the
    /// end), leaving the lines it ends in `b.out`. Apart from `lines`, so
    /// the breaker is built once, not for each caller's `f`.
    #[inline(never)]
    fn break_step(&self, wk: &Work, root: usize, b: &mut Breaker, idx: u32) {
        b.nout = 0;
        let count = self.nodes[root].nitems as u32;
        if idx >= count {
            // The boxes closing after an atomic inline ending it (`tedge`).
            b.pend = if b.tedge != 0 {
                self.open_ends(root, b.seg_end - 1)
            } else {
                0
            };
            b.commit();
            if !b.line_empty {
                b.close(count);
            }
            return;
        }
        // An atomic inline is sized against the block's width, not the
        // band floats leave (the reference engine's inline-block shrink-to-fit).
        #[cfg(not(feature = "panel"))]
        let full = b.fl.map_or(b.max, |v| v.at.get().0);
        #[cfg(feature = "panel")]
        let full = b.max;
        let adv = self.advance(wk, root, idx, full);
        match self.item(root, idx).item {
            // U+3000 hangs at a line's end as white space does, unless
            // `break-spaces` makes it content; starting a line it is
            // content (it is not removed as a collapsible space is).
            Item::Glyph(0x3000) if !b.breaks_spaces => {
                if b.leads() || (b.line_empty && b.seg_items == b.lead) {
                    b.content(idx, adv);
                    b.lead += 1;
                } else {
                    b.trail += adv;
                    b.keep = idx + 1;
                }
            }
            // A box closing after an atomic inline, or after preserved
            // white space that hangs at the paragraph's end: on its line,
            // out of the room the line's content needs (`Breaker::tedge`).
            Item::Edge(false)
                if b.tedge != 0
                    || match self.item(root, idx.saturating_sub(1)).item {
                        Item::Atom => true,
                        // Of no width after a forced break: nothing on
                        // its line (`opportunity`).
                        Item::Break => adv == 0,
                        Item::Space | Item::Tab => {
                            b.trail != 0
                                && !b.collapses
                                && (idx + 1..count).all(|k| {
                                    matches!(
                                        self.item(root, k).item,
                                        Item::Edge(false) | Item::Space | Item::Tab
                                    )
                                })
                        }
                        _ => false,
                    } =>
            {
                b.tedge += adv;
                b.keep = idx + 1;
            }
            // One closing after collapsible white space: on its line with
            // what it closes if they fit, the space before it out of the
            // room they need (the reference engine's `mTrimmableISize`; `trimmed`).
            Item::Edge(false)
                if b.collapses
                    && b.trail != 0
                    && matches!(
                        self.item(root, idx - 1).item,
                        Item::Space | Item::Edge(false)
                    ) =>
            {
                // After an atomic inline's space: the reference engine's break after the
                // atom is before them (`Breaker::sedge`).
                if b.sedge != 0 || idx >= 2 && self.item(root, idx - 2).item == Item::Atom {
                    if b.sedge == 0 {
                        b.sat = idx;
                    }
                    b.sedge += adv;
                }
                b.seg += adv;
                b.seg_end = idx + 1;
            }
            // An edge is glued to the text beside it.
            Item::Glyph(_) | Item::Edge(_) | Item::Atom => {
                self.emergency(root, b, idx, adv);
                b.content(idx, adv)
            }
            Item::Space | Item::Tab => {
                let adv = if self.item(root, idx).item == Item::Tab {
                    // Preserved, so never removed: to the next stop from
                    // where the line has reached (lines start at the
                    // content box's start edge), once the line the segment
                    // is on is known.
                    b.fit();
                    let at = if b.line_empty { 0 } else { b.line.width }
                        + b.spaces
                        + b.ledge
                        + b.seg
                        + b.trail
                        + b.tedge;
                    self.advance_at(wk, root, idx, at, b.max)
                } else {
                    adv
                };
                if b.breaks_spaces {
                    self.emergency(root, b, idx, adv);
                    b.content(idx, adv);
                    // The boxes closing after it go with it.
                    if b.wrap
                        && (idx + 1 >= count || self.item(root, idx + 1).item != Item::Edge(false))
                    {
                        b.commit();
                    }
                    return;
                } else if b.leads() {
                    b.content(idx, adv);
                    b.lead += 1;
                } else if b.line_empty && b.seg_items == 0 && b.wrap && b.collapses {
                    // A space at the start of a line is removed.
                } else {
                    b.trail += adv;
                }
            }
            Item::Break => {
                b.pend = self.open_ends(root, b.seg_end.saturating_sub(1));
                b.commit();
                b.close(idx);
                b.line = Line {
                    start: idx + 1,
                    end: idx + 1,
                    ..Line::default()
                };
                b.line_empty = true;
                b.spaces = 0;
                b.ledge = 0;
                b.spaces_keep = 0;
                return;
            }
        }
        // Text that does not wrap is one segment between forced breaks.
        // `break-spaces` breaks after every other space separator too, and
        // between an atomic inline and white space after it (the reference engine's
        // break after an atom; the space is content there).
        let sep = match self.item(root, idx).item {
            Item::Glyph(0x1680 | 0x2000..=0x2006 | 0x2008..=0x200A | 0x205F | 0x3000) => true,
            Item::Atom => {
                idx + 1 < count && matches!(self.item(root, idx + 1).item, Item::Space | Item::Tab)
            }
            _ => false,
        };
        // Nor inside a glyph cluster (a ligature), unless after a space
        // (`gfxTextRun::SetPotentialLineBreaks`).
        let joined = idx + 1 < count
            && self.item(root, idx + 1).joined
            && !matches!(self.item(root, idx).item, Item::Space | Item::Tab);
        // Min-content: after the start edges opening after white space
        // (`Breaker::min`).
        let edges = b.min
            && !b.line_empty
            && b.seg_start > 0
            && matches!(
                self.item(root, b.seg_start - 1).item,
                Item::Space | Item::Tab
            )
            && (b.seg_start..idx + 2).all(|k| {
                k == idx + 1 && (k >= count || self.item(root, k).item != Item::Edge(true))
                    || k <= idx && self.item(root, k).item == Item::Edge(true)
            });
        if b.wrap
            && !joined
            && (edges
                || (b.breaks_spaces && sep)
                || opportunity(
                    count as usize,
                    items_at(&self.shaped, self.nodes[root].item0 as usize),
                    idx as usize,
                    self.nodes[root].line_break,
                ) != Opportunity::None)
        {
            if self.item(root, idx).item == Item::Glyph(0xAD) {
                b.hy = self.hyphen(root, idx).map_or(0, |h| h.adv);
            }
            b.pend = self.open_ends(root, b.seg_end.saturating_sub(1));
            b.commit();
        }
    }

    /// The end borders and paddings of the inline boxes of block `root`
    /// still open after item `k`: its own box's (unless `k` is an edge of
    /// it: a box just opened holds nothing yet) and its ancestors'.
    fn open_ends(&self, root: usize, k: u32) -> i32 {
        let c = self.item(root, k);
        let mut n = c.node as usize;
        if matches!(c.item, Item::Edge(_)) || self.nodes[n].kind != Kind::Run {
            n = self.nodes[n].parent as usize;
        }
        let mut s = 0;
        while n != root && self.nodes[n].kind == Kind::Run {
            let node = &self.nodes[n];
            // Its border and padding: not its margin.
            if node.cut & CUT_END == 0 && !node.hidden && node.ext != NO_EXT {
                let x = self.ext_of(n);
                let k = if node.dir & DIR_RTL != 0 { 3 } else { 1 };
                s += x.border[k] + x.pad[k];
            }
            n = node.parent as usize;
        }
        s
    }

    /// Break the segment before item `idx`, `adv` wide, if no line holds
    /// it with the item and an emergency break (`Breaker::emergency`)
    /// may come there.
    fn emergency(&self, root: usize, b: &mut Breaker, idx: u32, adv: i32) {
        if b.emergency
            && b.wrap
            && b.seg_items > 0
            && b.seg + b.trail + adv > b.max
            && self.splits_before(root, idx)
        {
            b.split(idx);
        }
    }

    /// Whether an emergency break (`Breaker::emergency`) may come before
    /// item `idx` of block `root`: between grapheme clusters, not inside
    /// an inline box's edge and the text it is glued to.
    fn splits_before(&self, root: usize, idx: u32) -> bool {
        let at = |k: usize| self.item(root, k as u32).item;
        if self.item(root, idx).joined {
            return false;
        }
        match (at(idx as usize - 1), at(idx as usize)) {
            (Item::Edge(true), _) | (_, Item::Edge(false)) => false,
            (Item::Glyph(_), Item::Glyph(_)) => cluster_break(
                self.nodes[root].nitems as usize,
                &items_at(&self.shaped, self.nodes[root].item0 as usize),
                idx as usize,
            ),
            _ => true,
        }
    }

    /// Visit the stream items `start..end` of block `root`.
    pub fn items(&self, root: usize, start: u32, end: u32, mut f: impl FnMut(u32, Ch)) {
        let count = self.nodes[root].nitems as u32;
        for k in start..end.min(count) {
            f(k, self.item(root, k));
        }
    }

    /// Each item of line `l` of block `root` up to `end`, from `x0`, in
    /// the order it is placed, and where it starts and ends (fx). Where the
    /// block's levels are resolved, in visual order (UAX #9 L1, L2), as
    /// The reference browser places a line's frames:
    /// an inline box is split at each bidi run, its start edge on its
    /// start side (its own direction's) of its first fragment on the line,
    /// if it starts there, and its end edge on the far side of its last.
    /// `Item::Edge(true)` is a box's left edge (its start, left to right).
    fn walk(
        &self,
        wk: &Work,
        root: usize,
        l: &Line,
        end: u32,
        x0: i32,
        mut f: impl FnMut(u32, Ch, i32, i32),
    ) {
        let end = end.min(self.nodes[root].nitems as u32);
        let mut x = x0;
        // A panel places a resolved block's items in logical order (its
        // compiler admits no box, atom or break that would show it), and
        // draws its glyphs reordered (`paint_bidi`).
        #[cfg(not(feature = "panel"))]
        if self.nodes[root].dir & DIR_RESOLVED != 0 {
            let k = self.bidi_order(wk, root, l, end, x0);
            for key in self.bidi.keys[..k].iter().map(Cell::get) {
                let idx = l.start + (key & 0x3FF);
                let w = self.bidi.w[(key & 0x3FF) as usize].get();
                let mut c = self.item(root, idx);
                if let Item::Edge(_) = c.item {
                    c.item = Item::Edge(key >> 31 != 0);
                }
                f(idx, c, x, x + w);
                x += w;
            }
            return;
        }
        let content = self.content_box(root);
        for idx in l.start..end {
            let w = self.advance_on(wk, root, l, idx, x - content.x, x0 - content.x, content.w);
            f(idx, self.item(root, idx), x, x + w);
            x += w;
        }
    }

    /// `walk`'s visual order for a line of a resolved block: each item
    /// (its index from the line's start; bit 31 an edge on the left) in
    /// `Bidi::keys`, its advance in `Bidi::w`. Out of line: `walk` is
    /// inlined at each of its uses.
    #[inline(never)]
    #[cfg(not(feature = "panel"))]
    fn bidi_order(&self, wk: &Work, root: usize, l: &Line, end: u32, x0: i32) -> usize {
        let content = self.content_box(root);
        let adv = |idx: u32, at: i32| {
            self.advance_on(wk, root, l, idx, at - content.x, x0 - content.x, content.w)
        };
        let mut x = x0;
        let n = ((end - l.start) as usize).min(BIDI_MAX);
        let item = |i: usize| self.item(root, l.start + i as u32);
        let Bidi { order, w, keys } = &self.bidi;
        for (i, v) in w[..n].iter().enumerate() {
            v.set(adv(l.start + i as u32, x));
            x += v.get();
        }
        // L1: white space ending the line is at the paragraph's level.
        let mut tail = n;
        while tail > 0 && matches!(item(tail - 1).item, Item::Space | Item::Tab | Item::Edge(_)) {
            tail -= 1;
        }
        let para = self.nodes[root].dir & DIR_RTL;
        let lv = |i: usize| match item(i).item {
            Item::Edge(_) => shape::bidi::NO_LEVEL,
            _ if i >= tail => para,
            _ => bare(item(i).level),
        };
        let m = shape::bidi::reorder(n, lv, &order.0);
        let order = &order[..m];
        for (j, (i, key)) in order.iter().zip(&keys.0).enumerate() {
            key.set((j as u32) << 16 | 1 << 14 | i.get() as u32);
        }
        let mut k = m;
        // The boxes' edges, beside their first and last items: each box's
        // first and last place in visual order.
        // By node (`run_slot`).
        let (mut lo, mut hi) = ([u16::MAX; MAX_RUNS], [0u16; MAX_RUNS]);
        let (mut ids, mut nb) = (Arr([0u16; MAX_RUNS]), 0);
        for (j, i) in order.iter().enumerate() {
            let i = i.get() as usize;
            let mut b = item(i).node as usize;
            // A space trimmed before closing edges is nowhere on the line.
            if item(i).item == Item::Space && w[i].get() == 0 {
                b = root;
            }
            while b > root {
                let s = run_slot(&mut ids, &mut nb, b);
                if let Some(l) = lo.get_mut(s) {
                    *l = (*l).min(j as u16);
                    hi[s] = hi[s].max(j as u16);
                }
                b = self.nodes[b].parent as usize;
            }
        }
        // Sort keys: place (10 bits), side (0 before, 1 the item, 2
        // after), how deep the box of an edge there is (outer boxes
        // outside), item (10 bits).
        for i in 0..n {
            let Item::Edge(open) = item(i).item else {
                continue;
            };
            let b = item(i).node as usize;
            let left = open != (self.nodes[b].dir & DIR_RTL != 0);
            let slot = run_slot(&mut ids, &mut nb, b);
            let mut depth = 0u32;
            let mut a = b;
            while a > root && depth < 15 {
                depth += 1;
                a = self.nodes[a].parent as usize;
            }
            let (j, side, sub) = match lo.get(slot) {
                Some(&j) if j != u16::MAX => {
                    if left {
                        (j, 0, depth)
                    } else {
                        (hi[slot], 2, 15 - depth)
                    }
                }
                // A box with nothing drawn on the line: after the item
                // drawn before it, on that item's end side.
                _ => {
                    let at = |p: usize| order.iter().position(|o| o.get() as usize == p);
                    match (0..i).rev().find_map(|p| at(p).map(|j| (j, lv(p) & 1))) {
                        Some((j, odd)) => (j as u16, 2 - 2 * odd as u32, 0),
                        None => (0, 0, 0),
                    }
                }
            };
            keys[k].set((j as u32) << 16 | side << 14 | sub << 10 | i as u32);
            k += 1;
        }
        // The items are in order; each edge goes in (no `sort`: a PIC
        // module links no slice sort).
        for a in m..k {
            let mut b = a;
            while b > 0 && keys[b - 1] > keys[b] {
                keys[b - 1].swap(&keys[b]);
                b -= 1;
            }
        }
        for key in &keys[..k] {
            let i = key.get() & 0x3FF;
            let c = item(i as usize);
            let left = match c.item {
                Item::Edge(open) => open != (self.nodes[c.node as usize].dir & DIR_RTL != 0),
                _ => false,
            };
            key.set(i | (left as u32) << 31);
        }
        k
    }

    /// The `line-height` of a block or run, in fx: its own, or its font's
    /// `normal`.
    fn line_height_of(&self, n: usize) -> i32 {
        let node = &self.nodes[n];
        if node.line_height > 0 {
            node.line_height as i32
        } else {
            self.font_metrics(node.font).normal
        }
    }

    /// How far the layout box of block or run `n` reaches above and below
    /// the baseline: its content area, plus half the leading its
    /// `line-height` adds (or, negative, takes away) on each side.
    fn reach(&self, n: usize) -> (i32, i32) {
        let m = self.font_metrics(self.nodes[n].font);
        let lh = self.line_height_of(n);
        let above = m.ascent + (lh - (m.ascent + m.descent)) / 2;
        (above, lh - above)
    }

    /// How far line `l` of block `root`, `w` fx wide, reaches above and
    /// below its baseline: the strut's reach, and every inline box's on it
    /// (an atomic inline's, its margin box: CSS 2 §10.8.1); then as far as
    /// a box at its top (`vertical-align: top`, `Align::Start`) or bottom
    /// (`End`) needs, down or up. The boxes a `<br>` ending it is in are
    /// on it.
    fn line_reach(&self, wk: &Work, root: usize, l: &Line, w: i32) -> (i32, i32) {
        let (mut above, mut below) = self.reach(root);
        let (mut top, mut bottom) = (0, 0);
        let mut last = NONE;
        let brk =
            l.end < self.nodes[root].nitems as u32 && self.item(root, l.end).item == Item::Break;
        self.items(root, l.start, l.end + brk as u32, |_, c| {
            if c.node == last {
                return;
            }
            last = c.node;
            let mut n = c.node as usize;
            if c.item == Item::Atom {
                let (_, _, _, asc, desc) = self.atom(wk, n, w);
                match self.nodes[n].align {
                    Align::Start => top = top.max(asc + desc),
                    Align::End => bottom = bottom.max(asc + desc),
                    _ => {
                        let r = self.raise(n);
                        above = above.max(asc + r);
                        below = below.max(desc - r);
                    }
                }
                n = self.nodes[n].parent as usize;
            } else if c.item == Item::Break && l.start < l.end {
                // A `<br>` not alone on its line: its own font and
                // `line-height` are not (the reference engine).
                n = self.nodes[n].parent as usize;
            }
            while n > root {
                let (a, b) = self.reach(n);
                match (self.nodes[n].kind, self.nodes[n].align) {
                    (Kind::Run, Align::Start) => top = top.max(a + b),
                    (Kind::Run, Align::End) => bottom = bottom.max(a + b),
                    _ => {
                        let r = self.raise(n);
                        above = above.max(a + r);
                        below = below.max(b - r);
                    }
                }
                n = self.nodes[n].parent as usize;
            }
        });
        // The reference engine's `VerticalAlignLine`: a taller bottom-aligned box slides
        // the baseline down first; a top-aligned one then only grows the
        // line below.
        above = above.max(bottom - below);
        below = below.max(top - above);
        (above, below)
    }

    /// How far below a line's baseline (the line reaching `above` and
    /// `below` it) inline box `n`'s is: at the line's top or bottom
    /// (`vertical-align`, `Align::Start` or `End`), its own reach from
    /// there; else on it, less what a length raises it.
    fn lift(&self, n: usize, above: i32, below: i32) -> i32 {
        match (self.nodes[n].kind, self.nodes[n].align) {
            (Kind::Run, Align::Start) => self.reach(n).0 - above,
            (Kind::Run, Align::End) => below - self.reach(n).1,
            (Kind::Run, _) => -self.raise(n),
            _ => 0,
        }
    }

    /// How far `vertical-align` raises node `n` off its line's baseline
    /// (`Ext::raise`; none on a panel).
    fn raise(&self, n: usize) -> i32 {
        #[cfg(not(feature = "panel"))]
        return self.ext_of(n).raise;
        #[cfg(feature = "panel")]
        {
            let _ = n;
            0
        }
    }

    /// The height of block `root`'s strut: its own `line-height`.
    pub fn line_height(&self, root: usize) -> i32 {
        self.line_height_of(root)
    }

    /// Block `root`'s content height at content width `w`.
    pub fn text_height(&self, wk: &Work, root: usize, w: i32) -> i32 {
        let mut h = 0;
        self.lines(wk, root, w, |l| {
            let (a, b) = self.line_reach(wk, root, &l, w);
            h += l.dy + a + b;
        });
        h
    }

    /// Block `root`'s min-content width (`min`: its longest unbreakable
    /// piece) or max-content width (its longest line between forced
    /// breaks).
    pub fn text_width(&self, wk: &Work, root: usize, min: bool) -> i32 {
        let mut most = 0;
        self.lines(wk, root, if min { -1 } else { i32::MAX }, |l| {
            most = most.max(l.width)
        });
        most
    }

    /// Lay out block `root`'s runs: each run's box is the union of its
    /// fragments' content areas over the lines (an empty run's, a point at
    /// the start of the block's first line).
    pub(super) fn place_runs(&mut self, wk: &Work, root: usize) {
        let first = self.nodes[root].first;
        if first == NONE {
            return;
        }
        let content = self.content_box(root);
        let stop = self.subtree_end(root);
        // What its lines hold paints within its padding box when it clips.
        let clip = self.child_clip(root);
        let (strut, _) = self.reach(root);
        for n in root + 1..stop {
            let ascent = self.font_metrics(self.nodes[n].font).ascent;
            self.nodes[n].rect = Rect {
                x: content.x,
                y: content.y + strut - ascent,
                w: 0,
                h: 0,
            };
            self.nodes[n].clip_rect = clip;
        }
        // Bounds per run and atomic inline on the lines, by node (`ids`; an
        // atomic inline's own boxes take none): x0, x1, y0, y1 (fx).
        let mut ids = Arr([0u16; MAX_RUNS]);
        let mut k = 0usize;
        let mut ext = Arr([(i32::MAX, i32::MIN, i32::MAX, i32::MIN); MAX_RUNS]);
        let mut top = content.y;
        self.lines(wk, root, content.w, |l| {
            let (above, below) = self.line_reach(wk, root, &l, content.w);
            top += l.dy;
            let baseline = top + above;
            let x0 = content.x + l.x + self.align_offset(root, &l, l.avail);
            self.walk(wk, root, &l, l.end, x0, |_, c, a, b| {
                // The leaf and every run around it below the block: each
                // fragment is its own font's content area. A box's own edge
                // reaches its border, not its margin.
                let mut n = c.node as usize;
                if c.item == Item::Atom {
                    // Its border box, its margin box's top `asc` above
                    // the baseline.
                    let (_, w, h, asc, desc) = self.atom(wk, n, content.w);
                    let m = self.ext_of(n).margin;
                    let y = m[0]
                        + match self.nodes[n].align {
                            Align::Start => baseline - above,
                            Align::End => baseline + below - asc - desc,
                            _ => baseline - asc - self.raise(n),
                        };
                    if let Some(e) = ext.get_mut(run_slot(&mut ids, &mut k, n)) {
                        *e = (a + m[3], a + m[3] + w, y, y + h);
                    }
                    n = self.nodes[n].parent as usize;
                }
                while n > root {
                    let m = self.font_metrics(self.nodes[n].font);
                    let (mut a, mut b) = (a, b);
                    if n == c.node as usize {
                        match c.item {
                            Item::Edge(true) => a += self.ext_of(n).margin[3],
                            Item::Edge(false) => b -= self.ext_of(n).margin[1],
                            _ => {}
                        }
                    }
                    let y = baseline + self.lift(n, above, below);
                    if let Some(e) = ext.get_mut(run_slot(&mut ids, &mut k, n)) {
                        e.0 = e.0.min(a);
                        e.1 = e.1.max(b);
                        e.2 = e.2.min(y - m.ascent);
                        e.3 = e.3.max(y + m.descent);
                    }
                    n = self.nodes[n].parent as usize;
                }
            });
            top += above + below;
        });
        for (j, &id) in ids[..k].iter().enumerate() {
            let (n, e) = (id as usize, ext[j]);
            if e.0 <= e.1 {
                // Its border box: padding and borders above and below the
                // content area, which the line's height does not count (an
                // atomic inline's is its own).
                let x = self.ext_of(n);
                let (above, below) = if self.nodes[n].kind == Kind::Run {
                    (x.border[0] + x.pad[0], x.border[2] + x.pad[2])
                } else {
                    (0, 0)
                };
                self.nodes[n].rect = Rect {
                    x: e.0,
                    y: e.2 - above,
                    w: e.1 - e.0,
                    h: e.3 - e.2 + above + below,
                };
            }
        }
    }

    /// How line `l` of block `root` is aligned: by `text-align`, but a
    /// last line or one a forced break ends by `text-align-last` where it
    /// is set, else as `text-align` with `justify` as start (CSS Text 3
    /// §7.2, as the reference browser).
    #[cfg(not(feature = "panel"))]
    fn align(&self, root: usize, l: &Line) -> TextAlign {
        let n = &self.nodes[root];
        if l.soft {
            return n.text_align;
        }
        match n.align_last {
            0 if n.text_align == TextAlign::Justify => TextAlign::Start,
            0 => n.text_align,
            2 => TextAlign::Center,
            3 => TextAlign::End,
            4 => TextAlign::Justify,
            _ => TextAlign::Start,
        }
    }

    /// Where line `l` starts across a content box `w` wide: by
    /// `text-align`, unless it overflows (then at the start).
    fn align_offset(&self, root: usize, l: &Line, w: i32) -> i32 {
        let free = w - l.width;
        if free <= 0 {
            // A line too wide overflows at its end: on the left in a
            // right-to-left block.
            return if self.nodes[root].dir & DIR_RTL != 0 {
                free
            } else {
                0
            };
        }
        #[cfg(not(feature = "panel"))]
        let a = self.align(root, l);
        #[cfg(feature = "panel")]
        let a = self.nodes[root].text_align;
        match a {
            TextAlign::Center => free / 2,
            TextAlign::End => free,
            TextAlign::Start | TextAlign::Justify => 0,
        }
    }

    /// The ellipsis that ends an elided line of block `root`, in its font:
    /// the glyph and its width.
    fn ellipsis(&self, root: usize) -> Option<Shaped> {
        self.mark(root, 0x2026)
    }

    /// The hyphen a line ending at soft hyphen `idx` of block `root` shows,
    /// in the soft hyphen's font: U+2010 if its first face has it, else
    /// U+002D (as the reference browser picks).
    fn hyphen(&self, root: usize, idx: u32) -> Option<Shaped> {
        let n = self.item(root, idx).node as usize;
        let f = &self.shaped.fonts[(self.nodes[n].font as usize).min(TEXT_FONTS - 1)];
        let has = |cp| {
            self.shaped
                .faces
                .get(f.faces[0] as usize)
                .copied()
                .flatten()
                .is_some_and(|x| x.pack.has(cp))
        };
        self.mark(n, if has(0x2010) { 0x2010 } else { 0x2D })
    }

    /// Code point `cp` drawn alone in node `n`'s font: the glyph and its
    /// width.
    fn mark(&self, n: usize, cp: u32) -> Option<Shaped> {
        let font = (self.nodes[n].font as usize).min(TEXT_FONTS - 1);
        let f = &self.shaped.fonts[font];
        let (x, face) = pick_face(&self.shaped.faces, f, cp, Presentation::Any)?;
        let id = face.pack.glyph(cp);
        let adv =
            scale(face.pack.advance(id) as i32, f.size, face.pack.units_per_em) + bold_extra(f, x);
        Some(Shaped {
            id,
            face: x,
            font: font as u8,
            item: 0,
            y: 0,
            x: 0,
            adv,
        })
    }

    /// How many of line `l`'s items are kept when it is elided to fit `w`:
    /// as many as fit with the ellipsis after them. `None` when the line is
    /// not elided, or when not even its first character fits with the
    /// ellipsis: that character is clipped rather than ellipsed (CSS
    /// Overflow 3 §3.2), and the reference browser then draws no ellipsis at all.
    fn elision(&self, wk: &Work, root: usize, l: &Line, w: i32) -> Option<u32> {
        let n = &self.nodes[root];
        // An anonymous block's lines are its block container's (CSS
        // Overflow 3 §3.2, CSS Display 3 §2.5).
        let o = match n.parent {
            p if n.anon && p != NONE && self.nodes[p as usize].kind == Kind::Block => {
                &self.nodes[p as usize]
            }
            _ => n,
        };
        if !(o.clip && o.ellipsis) || l.width <= w {
            return None;
        }
        let ew = self.ellipsis(root).map_or(0, |e| e.adv);
        let mut width = 0;
        let (mut keep, mut any) = (l.start, false);
        for k in l.start..l.end {
            let adv = self.advance_at(wk, root, k, width, w);
            if width + adv + ew > w {
                break;
            }
            width += adv;
            keep = k + 1;
            any |= !matches!(self.item(root, k).item, Item::Edge(_));
        }
        any.then_some(keep)
    }

    /// Paint the decoration lines of line `l` of block `root` (its items
    /// up to `end`, from `x0`, its baseline at `baseline`, `above` and
    /// `below` its reach; `tail` the width of the hyphen it ends with):
    /// underlines then overlines (`through` false), or line-throughs. As a
    /// The reference browser text frame draws them: each run of one text node on the line
    /// draws the lines of the nearest box holding it that has any (the
    /// compiler gives a box every line its text draws), from its start to
    /// its end, edges on the nearest device pixel; none across an inline
    /// box's margin, border and padding, an atomic inline, or the white
    /// space a line drops.
    #[allow(clippy::too_many_arguments, reason = "a line and where it is drawn")]
    fn paint_decor(
        &self,
        wk: &Work,
        root: usize,
        l: &Line,
        (end, tail): (u32, i32),
        (x0, baseline, above, below): (i32, i32, i32, i32),
        clip: Rect,
        list: &mut DrawList,
        k: i32,
        through: bool,
    ) {
        let (mut node, mut a, mut pos) = (NONE as usize, x0, x0);
        let flush = |node: usize, a: i32, pos: i32, list: &mut DrawList| {
            if node != NONE as usize && pos > a {
                let y = baseline + self.lift(node, above, below);
                self.decor_run(root, node, (a, pos, y), clip, list, k, through);
            }
        };
        self.walk(wk, root, l, end, x0, |_, c, x, b| {
            let leaf = c.node as usize;
            let text = !matches!(c.item, Item::Edge(_) | Item::Atom | Item::Break);
            if !text || leaf != node {
                flush(node, a, pos, list);
                node = if text { leaf } else { NONE as usize };
                a = x;
            }
            pos = b;
        });
        flush(node, a, pos + tail, list);
    }

    /// Text node `n`'s decoration lines (`paint_decor`) from `x0` to `x1`
    /// on baseline `y` (fx, CSS pixels).
    #[allow(clippy::too_many_arguments, reason = "a run and where it is drawn")]
    fn decor_run(
        &self,
        root: usize,
        mut n: usize,
        (x0, x1, y): (i32, i32, i32),
        clip: Rect,
        list: &mut DrawList,
        k: i32,
        through: bool,
    ) {
        let x = loop {
            let x = self.ext_of(n);
            if x.decor[0] != 0 {
                break x;
            }
            if n == root || self.nodes[n].parent == NONE {
                return;
            }
            n = self.nodes[n].parent as usize;
        };
        // The reference browser places the lines in CSS pixels and scales them whole
        // (the compiler admits whole device pixel ratios only).
        let s = k / 8;
        let px = |v: i32| ((v + FX / 2) >> 6) * s;
        let (left, right, base) = (px(x0), px(x1), px(y));
        // Dashes and dots run from the left of the block's border box.
        let origin = px(self.nodes[root].rect.x);
        let (first, last) = if through {
            (DL_THROUGH, DL_THROUGH)
        } else {
            (DL_UNDER, DL_OVER)
        };
        for want in first..=last {
            for &e in x.decor.iter().take_while(|&&e| e != 0) {
                let d = self.decors[(e as usize - 1).min(MAX_DECORS - 1)];
                if d.flags & DL_LINE != want {
                    continue;
                }
                // Placed by the compiler (`document::decor_place`).
                let [top, h, lt] = d.place;
                let [top, h, lt] = [top as i32 * s, h as i32 * s, lt as i32 * s];
                if lt <= 0 {
                    continue;
                }
                let c = Rgba(d.color[0], d.color[1], d.color[2], d.color[3]);
                // No wavy lines on a panel: the compiler refuses them.
                #[cfg(not(feature = "panel"))]
                if d.dash == super::super::document::DASH_WAVY {
                    let line = Rect::px(left, base + top, right - left, h);
                    super::super::draw::wavy_line(list, line, clip, origin, lt, c);
                    continue;
                }
                for t in [top, top + h - lt] {
                    let line = Rect::px(left, base + t, right - left, lt);
                    let r = line.intersect(clip);
                    if d.dash != 0 {
                        let dotted = d.dash == DASH_DOTTED;
                        let at = origin * FX;
                        super::super::draw::dashed_line(list, line, r, at, dotted, c);
                    } else if !r.is_empty() {
                        list.push(Op::FillRect(r, c));
                    }
                    if h == lt {
                        break;
                    }
                }
            }
        }
    }

    /// The top of block `root`'s line that `y` is inside (not at its
    /// top), and whether it is the first line; `None` where no line is.
    pub(super) fn line_across(&self, wk: &Work, root: usize, y: i32) -> Option<(i32, bool)> {
        let content = self.content_box(root);
        let mut top = content.y;
        let mut at = None;
        let mut first = true;
        self.lines(wk, root, content.w, |l| {
            let (above, below) = self.line_reach(wk, root, &l, content.w);
            top += l.dy;
            if at.is_none() && top < y && y < top + above + below {
                at = Some((top, first));
            }
            top += above + below;
            first = false;
        });
        at
    }

    /// Paint block `root`'s text: each run's background behind its
    /// fragments, then the glyphs, line by line, in the run's colour. A
    /// block that clips with `text-overflow: ellipsis` ends an overflowing
    /// line with an ellipsis. Its lines from `*from` on, through the one
    /// holding atomic inline `until` (all, for any other node), and
    /// `*from` past them: a line paints before the atomic inlines on it and
    /// after those on the lines before (CSS 2 appendix E, line by line).
    pub(super) fn paint_text(
        &self,
        wk: &Work,
        root: usize,
        list: &mut DrawList,
        k: i32,
        from: &mut u32,
        until: usize,
    ) {
        let n = &self.nodes[root];
        let content = self.content_box(root);
        let clip = if n.clip {
            n.clip_rect.intersect(self.padding_box(root))
        } else {
            n.clip_rect
        };
        // A page's lines: those in its band (`Tree::band`).
        let clip = match self.band {
            [a, b] if PAGED && a < b => {
                let (a, b) = (a.max(clip.y), b.min(clip.y.saturating_add(clip.h)));
                Rect {
                    y: a,
                    h: (b - a).max(0),
                    ..clip
                }
            }
            _ => clip,
        };
        let has_runs = n.first != NONE;
        let glyphs = self.glyphs(root);
        let mut top = content.y;
        let (mut at_line, mut done) = (0u32, false);
        self.lines(wk, root, content.w, |l| {
            let (above, below) = self.line_reach(wk, root, &l, content.w);
            let baseline = top + l.dy + above;
            top += l.dy + above + below;
            at_line += 1;
            if done {
                return;
            }
            // Through the line holding `until`, even one painted already
            // (an earlier atomic inline on it came first): none after it.
            if until != NO_ATOM {
                self.items(root, l.start, l.end, |_, c| {
                    done |= c.item == Item::Atom && c.node as usize == until;
                });
            }
            if at_line <= *from {
                return;
            }
            *from = at_line;
            let elided = self.elision(wk, root, &l, content.w);
            let end = elided.unwrap_or(l.end);
            let x0 = content.x
                + l.x
                + if elided.is_some() {
                    0
                } else {
                    self.align_offset(root, &l, l.avail)
                };
            // Each inline box's background and borders, per fragment, in
            // tree order (outer boxes under inner ones). A box broken across
            // lines has no border on the side where it continues (CSS
            // `box-decoration-break: slice`).
            if has_runs {
                let clip_dev = clip.scaled(k).snapped();
                for r in root + 1..self.subtree_end(root) {
                    let node = &self.nodes[r];
                    if node.kind != Kind::Run || node.hidden {
                        continue;
                    }
                    let x = self.ext_of(r);
                    if node.bg.3 == 0 && x.border == [0; 4] {
                        continue;
                    }
                    let inside = r..self.subtree_end(r);
                    let m = self.font_metrics(node.font);
                    let y = baseline + self.lift(r, above, below);
                    let (up, down) = (x.border[0] + x.pad[0], x.border[2] + x.pad[2]);
                    // One fragment, from `a` to `b`, with its left and
                    // right borders where it has them.
                    let mut draw = |(a, b, open, close): (i32, i32, bool, bool)| {
                        if b <= a {
                            return;
                        }
                        let rect = Rect {
                            x: a,
                            y: y - m.ascent - up,
                            w: b - a,
                            h: m.ascent + m.descent + up + down,
                        };
                        if node.bg.3 != 0 {
                            let d = rect.scaled(k).snapped().intersect(clip_dev);
                            if !d.is_empty() {
                                list.push(Op::FillRect(d, node.bg));
                            }
                        }
                        if x.border != [0; 4] {
                            let mut sides = *x;
                            if !open {
                                sides.border[3] = 0;
                            }
                            if !close {
                                sides.border[1] = 0;
                            }
                            paint_border(list, rect, &sides, clip_dev, k);
                        }
                    };
                    // Its fragments: runs of its items in the order they
                    // are placed (more than one where bidi reordering
                    // parts them).
                    let mut span: Option<(i32, i32, bool, bool)> = None;
                    self.walk(wk, root, &l, end, x0, |_, c, a, b| {
                        let leaf = c.node as usize;
                        if !inside.contains(&leaf) {
                            if let Some(f) = span.take() {
                                draw(f);
                            }
                            return;
                        }
                        let f = span.get_or_insert((a, b, false, false));
                        f.1 = b;
                        if leaf == r {
                            match c.item {
                                Item::Edge(true) => {
                                    f.0 = a + x.margin[3];
                                    f.2 = true;
                                }
                                Item::Edge(false) => {
                                    f.1 = b - x.margin[1];
                                    f.3 = true;
                                }
                                _ => {}
                            }
                        }
                    });
                    if let Some(f) = span {
                        draw(f);
                    }
                }
            }
            // Underlines and overlines under the glyphs, line-throughs over
            // them (the reference browser's order).
            let tail = match elided {
                None if l.hyphen => self.hyphen(root, l.hang - 1).map_or(0, |h| h.adv),
                _ => 0,
            };
            let decor = self.ndecors > 0;
            let clip_dev = clip.scaled(k).snapped();
            if decor {
                let at = (x0, baseline, above, below);
                self.paint_decor(wk, root, &l, (end, tail), at, clip_dev, list, k, false);
            }
            // Glyphs, in runs of one face, size and colour.
            let mut run = Run::new();
            let mut pen = x0;
            // Edges have no glyphs: the pen steps over each on the way.
            let mut at = l.start;
            let mut step = |to: u32, pen: &mut i32| {
                while at < to {
                    if let Item::Edge(_) | Item::Atom = self.item(root, at).item {
                        *pen += self.advance(wk, root, at, content.w);
                    }
                    at += 1;
                }
            };
            // A block whose levels are resolved draws in visual order.
            let bidi = self.nodes[root].dir & DIR_RESOLVED != 0;
            if bidi {
                let at = (pen, baseline, above, below);
                self.paint_bidi(wk, root, &l, end, at, &mut run, list, clip, k);
            }
            let gs = if bidi { &[][..] } else { glyphs };
            let mut gi = 0;
            while gi < gs.len() {
                let g = &gs[gi];
                gi += 1;
                let item = g.item as u32;
                if item < l.start || item >= end {
                    continue;
                }
                step(item, &mut pen);
                let c = self.item(root, item);
                if c.item == Item::Tab {
                    // A tab draws nothing and reaches its stop.
                    pen += self.advance_at(wk, root, item, pen - content.x, content.w);
                    continue;
                }
                let node = c.node as usize;
                let y = baseline + self.lift(node, above, below);
                if gi == 1 || gs[gi - 2].item != g.item {
                    let mut to = gi;
                    while to < gs.len() && gs[to].item == g.item {
                        to += 1;
                    }
                    let next = gs.get(to).map_or(end, |h| (h.item as u32).min(end));
                    let cl = fixed::at(gs, gi - 1..to);
                    let at = (item, next, pen, y, false);
                    if self.paint_parts(wk, root, cl, at, &mut run, list, clip, k) {
                        pen += cl.iter().map(|h| h.adv).sum::<i32>();
                        gi = to;
                        continue;
                    }
                }
                run.add(self, list, g, pen, y, self.nodes[node].fg, clip, k);
                pen += g.adv;
                if item < l.hang {
                    pen += self.gap(root, &l, item, content.w);
                }
            }
            step(end, &mut pen);
            if elided.is_some() {
                if let Some(e) = self.ellipsis(root) {
                    run.add(self, list, &e, pen, baseline, n.fg, clip, k);
                }
            } else if l.hyphen {
                let at = l.hang - 1;
                if let Some(h) = self.hyphen(root, at) {
                    let fg = self.nodes[self.item(root, at).node as usize].fg;
                    run.add(self, list, &h, pen, baseline, fg, clip, k);
                }
            }
            run.flush(list);
            if decor {
                let at = (x0, baseline, above, below);
                self.paint_decor(wk, root, &l, (end, tail), at, clip_dev, list, k, true);
            }
        });
    }

    /// Draw `gs`, the glyphs of one cluster whose characters are items
    /// `first..next`, from pen `pen` on baseline `y` (`rtl`: a
    /// right-to-left run's, drawn reversed), where those items are in
    /// inline elements of more than one colour (a ligature over their
    /// edge): once for each element's share of the cluster's advance
    /// (`share_ligatures`), in its colour, clipped to that share at whole
    /// device pixels on the sides it shares, as the reference browser draws part of a
    /// ligature (drawn in part). Whether it did.
    #[allow(
        clippy::too_many_arguments,
        reason = "a cluster, where it is drawn and the run it adds to"
    )]
    fn paint_parts(
        &self,
        wk: &Work,
        root: usize,
        gs: &[Shaped],
        (first, next, pen, y, rtl): (u32, u32, i32, i32, bool),
        run: &mut Run,
        list: &mut DrawList,
        clip: Rect,
        k: i32,
    ) -> bool {
        let fg = |i: u32| self.nodes[self.item(root, i).node as usize].fg;
        let w = self.content_box(root).w;
        if (first + 1..next).all(|i| fg(i) == fg(first)) {
            return false;
        }
        let total: i32 = gs.iter().map(|g| g.adv).sum();
        let cut = |v: i32| {
            let d = snap(dev(v, k)) as i64 * 8;
            (d + k as i64 - 1).checked_div(k as i64).unwrap_or(0) as i32
        };
        let (mut i, mut x) = (first, 0);
        while i < next {
            let colour = fg(i);
            let (x0, i0) = (x, i);
            while i < next && fg(i) == colour {
                x += self.advance(wk, root, i, w);
                i += 1;
            }
            // The part's sides, and whether each is shared with another.
            let (l, r, sl, sr) = if rtl {
                (pen + total - x, pen + total - x0, i != next, i0 != first)
            } else {
                (pen + x0, pen + x, i0 != first, i != next)
            };
            let a = if sl { cut(l).max(clip.x) } else { clip.x };
            let b = if sr {
                cut(r).min(clip.x + clip.w)
            } else {
                clip.x + clip.w
            };
            let part = Rect {
                x: a,
                w: (b - a).max(0),
                ..clip
            };
            run.flush(list);
            let mut p = pen;
            let mut each = |g: &Shaped| {
                run.add(self, list, g, p, y, colour, part, k);
                p += g.adv;
            };
            if rtl {
                gs.iter().rev().for_each(&mut each);
            } else {
                gs.iter().for_each(&mut each);
            }
            run.flush(list);
        }
        true
    }

    /// Line `l`'s glyphs (its items to `end`) in a block whose bidi levels
    /// are resolved, in visual order (`walk`) from `at.0` on the line whose
    /// baseline `at.1` is `at.2` below its top and `at.3` above its bottom;
    /// a right-to-left character's glyphs in reverse, as a right-to-left
    /// run shapes, a cluster's glyphs from its first character's far side.
    #[allow(
        clippy::too_many_arguments,
        reason = "a reordered line, where it is drawn and the run it adds to"
    )]
    #[cfg(not(feature = "panel"))]
    fn paint_bidi(
        &self,
        wk: &Work,
        root: usize,
        l: &Line,
        end: u32,
        (x0, baseline, above, below): (i32, i32, i32, i32),
        run: &mut Run,
        list: &mut DrawList,
        clip: Rect,
        k: i32,
    ) {
        let glyphs = self.glyphs(root);
        self.walk(wk, root, l, end, x0, |at, c, a, b| {
            let from = glyphs.partition_point(|g| (g.item as u32) < at);
            let to = glyphs.partition_point(|g| (g.item as u32) <= at);
            let gs = fixed::at(glyphs, from..to);
            let rtl = bare(c.level) & 1 == 1 && c.level != shape::bidi::NO_LEVEL;
            let total: i32 = gs.iter().map(|g| g.adv).sum();
            let mut pen = if rtl { b - total } else { a };
            let y = baseline + self.lift(c.node as usize, above, below);
            // A ligature over inline elements of other colours, in parts.
            let next = glyphs.get(to).map_or(end, |g| (g.item as u32).min(end));
            if gs.is_empty()
                || self.paint_parts(wk, root, gs, (at, next, pen, y, rtl), run, list, clip, k)
            {
                return;
            }
            let fg = self.nodes[c.node as usize].fg;
            let mut each = |g: &Shaped| {
                run.add(self, list, g, pen, y, fg, clip, k);
                pen += g.adv;
            };
            if rtl {
                gs.iter().rev().for_each(&mut each);
            } else {
                gs.iter().for_each(&mut each);
            }
        });
    }

    /// `paint_bidi` on a panel, whose resolved blocks hold text alone
    /// (`walk`): the glyphs in visual order (UAX #9 L1, L2), a pen from
    /// `x0`, on the block's baseline.
    #[cfg(feature = "panel")]
    #[allow(
        clippy::too_many_arguments,
        reason = "a reordered line on a panel, where it is drawn and its run"
    )]
    fn paint_bidi(
        &self,
        wk: &Work,
        root: usize,
        l: &Line,
        end: u32,
        (mut pen, baseline, above, below): (i32, i32, i32, i32),
        run: &mut Run,
        list: &mut DrawList,
        clip: Rect,
        k: i32,
    ) {
        let glyphs = self.glyphs(root);
        let y = baseline + self.lift(root, above, below);
        let para = self.nodes[root].dir & DIR_RTL;
        // L1: white space ending the line is at the paragraph's level.
        let mut tail = end;
        while tail > l.start && matches!(self.item(root, tail - 1).item, Item::Space | Item::Tab) {
            tail -= 1;
        }
        // An edge (an empty box's strut) has no level: it is not drawn.
        let lv = |i: usize| {
            let at = l.start + i as u32;
            match self.item(root, at) {
                c if matches!(c.item, Item::Edge(_)) => shape::bidi::NO_LEVEL,
                _ if at >= tail => para,
                c => bare(c.level),
            }
        };
        let order = &self.bidi.order;
        let n = ((end - l.start) as usize).min(BIDI_MAX);
        let m = shape::bidi::reorder(n, lv, &order.0);
        for i in order[..m].iter().map(Cell::get) {
            let at = l.start + i as u32;
            let from = glyphs.partition_point(|g| (g.item as u32) < at);
            let to = glyphs.partition_point(|g| (g.item as u32) <= at);
            let rtl = lv(i as usize) & 1 == 1;
            // A ligature over inline elements of other colours, in parts.
            let next = glyphs.get(to).map_or(end, |g| (g.item as u32).min(end));
            if from < to
                && self.paint_parts(
                    wk,
                    root,
                    &glyphs[from..to],
                    (at, next, pen, y, rtl),
                    run,
                    list,
                    clip,
                    k,
                )
            {
                pen += glyphs[from..to].iter().map(|g| g.adv).sum::<i32>();
                continue;
            }
            let fg = self.nodes[self.item(root, at).node as usize].fg;
            let mut each = |g: &Shaped| {
                run.add(self, list, g, pen, y, fg, clip, k);
                pen += g.adv;
            };
            if rtl {
                glyphs[from..to].iter().rev().for_each(&mut each);
            } else {
                glyphs[from..to].iter().for_each(&mut each);
            }
        }
    }

    /// The text of block `root` as painted, line by line: each line's
    /// characters as UTF-8 in `buf` (as much as fits) and whether it ends
    /// in an ellipsis.
    pub fn painted_lines(
        &self,
        wk: &Work,
        root: usize,
        buf: &mut [u8],
        mut each: impl FnMut(&[u8], bool),
    ) {
        let content = self.content_box(root);
        self.lines(wk, root, content.w, |l| {
            let elided = self.elision(wk, root, &l, content.w);
            let end = elided.unwrap_or(l.end);
            let mut len = 0usize;
            self.items(root, l.start, end, |_, c| {
                if let Item::Edge(_) | Item::Atom = c.item {
                    return;
                }
                let cp = if c.item == Item::Tab { 9 } else { code(c.item) };
                let ch = char::from_u32(cp).unwrap_or('?');
                let mut tmp = [0u8; 4];
                let e = ch.encode_utf8(&mut tmp).as_bytes();
                if len + e.len() <= buf.len() {
                    buf[len..len + e.len()].copy_from_slice(e);
                    len += e.len();
                }
            });
            each(&buf[..len], elided.is_some());
        });
    }

    /// Atomic inline `a` on a line `w` fx wide (`i32::MAX` for its
    /// max-content contribution, 0 for its min-content one): its margin
    /// box's width, its border box's width and height, and how far its
    /// margin box reaches above and below the baseline (CSS 2 §10.8.1).
    ///
    /// An image is its own size, else its natural one; a side it does not
    /// set follows the other by the natural ratio. Any other box is as wide
    /// as it says, else shrinks to fit (CSS 2 §10.3.9): its max-content
    /// width, but no wider than the line unless its min-content width is;
    /// and as tall as it says or as its content at that width.
    /// On the baseline: an inline-level flex container's first baseline,
    /// an inline-level table's first row's (`table_base`), another box's
    /// last (`baseline`); with none (an image has none), its bottom margin
    /// edge.
    fn atom(&self, wk: &Work, a: usize, w: i32) -> (i32, i32, i32, i32, i32) {
        let n = &self.nodes[a];
        let x = self.ext_of(a);
        let m = x.margin;
        let (_, eh) = self.box_extra(a);
        let (bw, bh) = self.atom_box(wk, a, w);
        let bh = if n.kind == Kind::Image {
            bh
        } else {
            let lim = |s: Size, none: i32| s.fixed().map_or(none, |v| eh.of(v));
            let own = lim(n.size, -1);
            let h = if own < 0 { self.hfw(wk, a, bw) } else { own };
            let h = h.min(lim(x.max_main, i32::MAX)).max(lim(x.min_main, 0));
            // No table is shorter than its rows.
            let tables = super::super::tier::ACTIVE.has(super::super::profile::CAP_TABLES);
            if tables && n.kind == Kind::Table {
                h.max(self.hfw(wk, a, bw))
            } else {
                h
            }
        };
        let last = !matches!(n.kind, Kind::Row | Kind::Column);
        let base = self.baseline(wk, a, bw, bh, last).unwrap_or(bh + m[2]);
        let asc = m[0] + base;
        (bw + m[1] + m[3], bw, bh, asc, bh + m[0] + m[2] - asc)
    }

    /// Atomic inline `a`'s border box's width (`atom`), and an image's
    /// height.
    fn atom_box(&self, wk: &Work, a: usize, w: i32) -> (i32, i32) {
        let n = &self.nodes[a];
        let x = self.ext_of(a);
        let (ew, eh) = self.box_extra(a);
        if n.kind != Kind::Image {
            let fit = self.fit_w(wk, a, w.saturating_sub(x.margin[1] + x.margin[3]));
            return (
                cross_place(Align::Start, x, ew, fit, 0, 0, 0, 0, false).1,
                0,
            );
        }
        let (nw, nh) = (n.nat_w.max(1) as i64, n.nat_h.max(1) as i64);
        // A percentage width (an inline `<svg>`'s) is of the line's
        // block; its min-content contribution is none and its
        // max-content one its natural width (CSS Sizing 3 §5.2.2).
        let own_w = match x.cross.fixed() {
            None if x.cross.is_pct() && w != i32::MAX => x.cross.of(w),
            v => v,
        }
        .map(|v| (ew.of(v) - ew.floor) as i64);
        let own_h = n.size.fixed().map(|v| (eh.of(v) - eh.floor) as i64);
        let cw = own_w.or(own_h.map(|h| h * nw / nh)).unwrap_or(nw);
        let ch = own_h.or(own_w.map(|w| w * nh / nw)).unwrap_or(nh);
        (cw as i32 + ew.floor, ch as i32 + eh.floor)
    }

    /// How far below the top of node `i`'s border box, `w` by `h` fx, its
    /// last (or first) baseline is, from its children's (`baseline`): an
    /// inline-level table's first row's (`table_base`); a block of text's last (first) line's;
    /// a block's last (first) in-flow child's that has one; a row's or
    /// column's first item's, else that item's border box's bottom (CSS
    /// Flexbox §8.5); none for anything else.
    pub(super) fn base_of(&self, wk: &Work, i: usize, w: i32, h: i32, last: bool) -> Option<i32> {
        let n = &self.nodes[i];
        let parent = self.nodes.get(n.parent as usize).map(|p| p.kind);
        if n.kind == Kind::Table && matches!(parent, Some(Kind::Text | Kind::Run)) {
            return self.table_base(wk, i, w);
        }
        let e = self.ext_of(i).inner();
        let (cw, ch) = (w - e[1] - e[3], h - e[0] - e[2]);
        // An inline-block's last line: a box that clips sits on its
        // bottom margin edge (CSS 2 §10.8.1), inside another as itself (as
        // The reference browser has it). A first baseline (a flex container's) is its
        // content's.
        if last && (n.clip || n.scroll_key != 0) {
            return Some(h + self.ext_of(i).margin[2]);
        }
        let off = match n.kind {
            Kind::Text => {
                let (mut top, mut out) = (0, None);
                self.lines(wk, i, cw, |l| {
                    let (a, b) = self.line_reach(wk, i, &l, cw);
                    top += l.dy;
                    if last || out.is_none() {
                        out = Some(top + a);
                    }
                    top += a + b;
                });
                out?
            }
            Kind::Block => {
                let k = self.block_flow(wk, i, cw).1.min(MAX_FLEX);
                let mut found = None;
                for j in 0..k {
                    let (c, r) = wk.flowing.placed[if last { k - 1 - j } else { j }].get();
                    if self.in_flow(c as usize) {
                        found = self
                            .baseline(wk, c as usize, r.w, r.h, last)
                            .map(|b| r.y + b);
                        if found.is_some() {
                            break;
                        }
                    }
                }
                found?
            }
            Kind::Row | Kind::Column => {
                // The first line, placed as `place_axis` places it.
                let content = Rect {
                    x: 0,
                    y: 0,
                    w: cw,
                    h: ch,
                };
                let def = n.kind == Kind::Column || self.definite_h(i);
                let (lines, sum) = self.flex_lines(wk, i, content, def);
                if lines == 0 {
                    return None;
                }
                let one = &wk.items[0];
                let ends = one.end.get() as usize;
                let c = one.id.get() as usize;
                let (main, item) = (one.target.get(), &self.nodes[c]);
                let x = self.ext_of(c);
                let m = x.margin;
                let (bw, bh) = self.box_extra(c);
                let (y, iw, ih) = if n.kind == Kind::Row {
                    // Lines that wrap share what they leave by
                    // `align-content` (place_axis); one line fills it.
                    let (mut band, mut line) = (0i64, ch);
                    if n.flow & (FLOW_WRAP | FLOW_WRAP_REVERSE) != 0 {
                        let free = ch as i64 - sum;
                        line = one.size.get();
                        if n.content == JC_STRETCH && free > 0 {
                            line += (free / lines as i64) as i32;
                        } else {
                            band = spread(n.content, free, 0, lines);
                        }
                        if n.flow & FLOW_WRAP_REVERSE != 0 {
                            band = (ch - line) as i64 - band;
                        }
                    }
                    // Items aligned by their baselines give the line's
                    // (CSS flexbox 8.5).
                    if wk.items[..ends]
                        .iter()
                        .any(|t| self.nodes[t.id.get() as usize].align == Align::Baseline)
                    {
                        return Some(e[0] + band as i32 + one.asc.get());
                    }
                    let (y, ih) = cross_place(
                        item.align,
                        x,
                        bh,
                        one.nat.get(),
                        band as i32,
                        line,
                        m[0],
                        m[2],
                        def,
                    );
                    (y, main, ih)
                } else {
                    // Down its line as `justify-content` or auto margins
                    // put it, from the end when reversed.
                    let rev = n.flow & FLOW_REVERSE != 0;
                    let (mut used, mut autos) = (n.gap.max(0) as i64 * (ends as i64 - 1), 0i64);
                    for t in &wk.items[..ends] {
                        let auto = self.ext_of(t.id.get() as usize).margin_auto;
                        used += (t.target.get() + t.outer.get()) as i64;
                        autos += (auto & 1 != 0) as i64 + (auto & 4 != 0) as i64;
                    }
                    let room = ch as i64 - used;
                    let lead = if autos > 0 && room > 0 {
                        room / autos * (x.margin_auto & if rev { 4 } else { 1 } != 0) as i64
                    } else {
                        spread(n.justify, room, 0, ends)
                    } as i32;
                    let iw = cross_place(item.align, x, bw, item.nat_w, 0, cw, m[3], m[1], true).1;
                    let y = if rev {
                        ch - m[2] - lead - main
                    } else {
                        m[0] + lead
                    };
                    (y, iw, main)
                };
                y + self.baseline(wk, c, iw, ih, false).unwrap_or(ih)
            }
            _ => return None,
        };
        Some(e[0] + off)
    }
}

/// Glyphs gathered into one draw operation: one face, size and colour.
struct Run {
    face: u8,
    ppem: u16,
    /// Extra strikes, one device pixel apart rightwards, for synthetic
    /// bold.
    strikes: u8,
    color: Rgba,
    x: i32,
    y: i32,
    clip: Rect,
    glyphs: Arr<DrawGlyph, RUN>,
    len: usize,
}

const RUN: usize = 64;

impl Run {
    fn new() -> Run {
        Run {
            face: NO_FACE,
            ppem: 0,
            strikes: 0,
            color: Rgba::NONE,
            x: 0,
            y: 0,
            clip: Rect::ZERO,
            glyphs: Arr([DrawGlyph { id: 0, y: 0, x: 0 }; RUN]),
            len: 0,
        }
    }

    /// Add glyph `g` with the pen at `pen` on `baseline` (layout fx),
    /// drawn at device scale `k`.
    #[allow(clippy::too_many_arguments, reason = "a glyph and where it is drawn")]
    fn add(
        &mut self,
        t: &Tree,
        list: &mut DrawList,
        g: &Shaped,
        pen: i32,
        baseline: i32,
        color: Rgba,
        clip: Rect,
        k: i32,
    ) {
        let font = &t.shaped.fonts[(g.font as usize).min(TEXT_FONTS - 1)];
        // Strikes are whole pixels per em: the nearest.
        // (A shift: a negative one is 0 either way.)
        let ppem = ((dev(font.size, k) + FX / 2) >> 6)
            .max(0)
            .min(u16::MAX as i32) as u16;
        // Synthetic bold is drawn from the face's emboldened pack where the
        // image gives one (grown as FreeType grows the outline for the reference browser
        // on Linux), else as the reference browser's multi-strike draws it: the run
        // again, a device pixel further right each time, as many times as
        // the emboldening is device pixels, at least once.
        let mut face = g.face;
        let strikes = if bold_extra(font, g.face) > 0 {
            if MAX_FACES > 1 && font.bold & BOLD_PACKS != 0 {
                face += 1;
                0
            } else {
                // A 48th of the size, to the nearest device pixel.
                ((ppem as u32 + 24) / 48).max(1).min(8) as u8
            }
        } else {
            0
        };
        if self.len == RUN
            || self.face != face
            || self.ppem != ppem
            || self.strikes != strikes
            || self.color != color
            || self.y != dev(baseline, k)
        {
            self.flush(list);
            self.face = face;
            self.ppem = ppem;
            self.strikes = strikes;
            self.color = color;
            self.x = dev(pen, k);
            self.y = dev(baseline, k);
            self.clip = clip.scaled(k);
        }
        self.glyphs[self.len] = DrawGlyph {
            id: g.id,
            y: dev(g.y as i32, k).max(i16::MIN as i32).min(i16::MAX as i32) as i16,
            x: dev(pen + g.x, k) - self.x,
        };
        self.len += 1;
    }

    fn flush(&mut self, list: &mut DrawList) {
        if self.len > 0 && self.color.3 != 0 {
            for s in 0..=self.strikes as i32 {
                list.push_glyphs(
                    self.x + s * FX,
                    self.y,
                    self.clip,
                    self.color,
                    self.face,
                    self.ppem,
                    &self.glyphs[..self.len],
                );
            }
        }
        self.len = 0;
    }
}

/// The face of `font` that draws `cp`, the first character of a grapheme
/// cluster asking for presentation `p` (`segment::requested`): the first in
/// its fallback list that has it in the style `p` asks for (a colour face
/// for VS16), else the first that has it, a character every script shares
/// (a space, punctuation) too, whatever face the text before is in (the
/// reference browser, measured: D18); the first face, to draw `.notdef`,
/// when none has it. With one face there is no choice to make.
fn pick_face(
    faces: &[Option<Face<'static>>; MAX_FACES],
    font: &Font,
    cp: u32,
    p: Presentation,
) -> Option<(u8, Face<'static>)> {
    let face = |x: u8| faces.get(x as usize).copied().flatten();
    let order = font.faces.iter().copied().take_while(|&x| x != NO_FACE);
    if MAX_FACES == 1 {
        let x = order.clone().find(|&x| face(x).is_some())?;
        return face(x).map(|f| (x, f));
    }
    if let Some((x, _)) = shape::face_for(order.clone(), |x| face(x).map(|f| f.pack), cp, p) {
        return face(x).map(|f| (x, f));
    }
    let x = order.clone().find(|&x| face(x).is_some())?;
    face(x).map(|f| (x, f))
}

/// Whether item `k` of a block (its items `item0..end`) starts a grapheme
/// cluster: a cluster is drawn from one face. Every item does where a
/// font has one face.
fn starts_cluster(t: &Text, item0: usize, end: usize, k: usize) -> bool {
    if MAX_FACES == 1 || k <= item0 {
        return true;
    }
    let glyph = |i: usize| matches!(t.items[i].item, Item::Glyph(_));
    if !glyph(k) || !glyph(k - 1) {
        return true;
    }
    cluster_break(end - item0, &items_at(t, item0), k - item0)
}

/// The presentation the grapheme cluster that starts at item `k` asks for
/// (`segment::requested`).
fn cluster_presentation(t: &Text, item0: usize, end: usize, k: usize) -> Presentation {
    if MAX_FACES == 1 {
        return Presentation::Any;
    }
    let mut n = 1;
    while k + n < end && n < CLUSTER && !starts_cluster(t, item0, end, k + n) {
        n += 1;
    }
    segment::requested(n, |i| code(t.items[k + i].item))
}

/// The most code points of a cluster read for its presentation (the
/// longest emoji ZWJ sequences have ten).
const CLUSTER: usize = 32;

/// Give block `n`'s items from `item0` the bidi levels (UAX #9) the
/// compiler resolved (`document::N_LEVELS`), kept after its text in the
/// tree's `text`: one for each item but an inline box's edge (which has
/// none: `Tree::walk` places it), the last marked; at most `BIDI_MAX`
/// items, as the compiler refuses more. Whether it did.
fn take_levels(t: &mut Text, n: &Node, text: &[u8], item0: usize) -> bool {
    let items = &mut t.items[item0..t.nitems];
    let edge = |c: &Ch| matches!(c.item, Item::Edge(_));
    let count = items.iter().filter(|c| !edge(c)).count();
    let at = n.text_start as usize + n.text_len as usize;
    if n.dir & DIR_LEVELS == 0 || items.len() > BIDI_MAX || count == 0 {
        return false;
    }
    let Some(lv) = text.get(at..at + count) else {
        return false;
    };
    if lv.iter().position(|&b| b & LEVELS_END != 0) != Some(count - 1) {
        return false;
    }
    let mut k = 0;
    for c in items.iter_mut() {
        c.level = if edge(c) {
            shape::bidi::NO_LEVEL
        } else {
            k += 1;
            fixed::at(lv, k - 1) & !LEVELS_END
        };
    }
    true
}

/// Level `l` without `LEVEL_APART` (`LEVEL_NONE` kept).
fn bare(l: u8) -> u8 {
    if l == shape::bidi::NO_LEVEL {
        l
    } else {
        l & !LEVEL_APART
    }
}

/// Whether `cp` may give text a right-to-left level (UAX #9) in a
/// left-to-right paragraph: the blocks whose default Bidi_Class is R or AL
/// (DerivedBidiClass.txt's `@missing` ranges, which hold every R and AL
/// character but RLM), less U+FEFF, and RLM, RLE, RLO and RLI. A few of
/// the blocks' characters are neutral or weak: refused with the rest.
fn rtl_char(cp: u32) -> bool {
    matches!(
        cp,
        0x0590..=0x08FF
            | 0xFB1D..=0xFDFF
            | 0xFE70..=0xFEFE
            | 0x1_0800..=0x1_0FFF
            | 0x1_E800..=0x1_EFFF
            | 0x200F
            | 0x202B
            | 0x202E
            | 0x2067
    )
}

/// Shape the items of one block, from `item0` to the last item.
fn shape_block(t: &mut Text, nodes: &[Node], item0: usize, overflowed: &mut bool) {
    let end = t.nitems;
    let last_font = TEXT_FONTS as u8 - 1;
    let mut k = item0;
    while k < end {
        let c = t.items[k];
        if c.item == Item::Break {
            k += 1;
            continue;
        }
        if let Item::Edge(_) | Item::Atom = c.item {
            // Shaping does not reach across an inline box's edge, nor an
            // atomic inline.
            k += 1;
            continue;
        }
        let font = fixed::at(nodes, c.node as usize).font.min(last_font);
        let f = t.fonts[font as usize];
        let pres = cluster_presentation(t, item0, end, k);
        // A joiner (ZWJ, ZWNJ) opening a stretch, as after a change of
        // font, takes the face and level of the character it joins: it
        // stays in that character's run, where it shapes the joining form
        // (X9 gives it no level of its own).
        let mut lv = c.level;
        let mut pick = code(c.item);
        if matches!(pick, 0x200C | 0x200D) {
            let next = t.items[k + 1..end]
                .iter()
                .take_while(|d| !matches!(d.item, Item::Break | Item::Atom))
                .find(|d| {
                    matches!(d.item, Item::Glyph(_)) && !matches!(code(d.item), 0x200C | 0x200D)
                });
            if let Some(d) =
                next.filter(|d| fixed::at(nodes, d.node as usize).font.min(last_font) == font)
            {
                pick = code(d.item);
                if lv == shape::bidi::NO_LEVEL {
                    lv = d.level;
                }
            }
        }
        let Some((face_ix, face)) = pick_face(&t.faces, &f, pick, pres) else {
            // No face at all: nothing draws, nothing advances.
            k += 1;
            continue;
        };
        // The stretch: one font, face and script, no break, at most a
        // segment's worth (ending after a space when it must be cut).
        let mut script = shape::script_of(pick);
        let mut seg = k + 1;
        let mut last_space = None;
        // The character before `seg` (edges between are passed over).
        let mut before = k;
        while seg < end && seg - k < SEGMENT {
            let d = t.items[seg];
            if let Item::Edge(open) = d.item {
                // The reference browser breaks shaping at an inline box's edge with
                // margin, border or padding only where the box holds the
                // character on its side (`ContinueTextRunAcrossFrames`): an
                // empty box's edges lie between two characters it does not
                // hold.
                let mut j = seg;
                let near = loop {
                    j = if open { j + 1 } else { j - 1 };
                    match t.items.get(j).filter(|_| j < end) {
                        Some(c) if matches!(c.item, Item::Edge(_)) => {}
                        other => break other.copied(),
                    }
                };
                let b = d.node as usize;
                if near.is_none_or(|c| {
                    (b..subtree_end(nodes, nodes.len(), b)).contains(&(c.node as usize))
                }) {
                    break;
                }
                seg += 1;
                continue;
            }
            let pd = t.items[before].node as usize;
            // Nor across the edge of a box aligned to the line's top or
            // bottom (`vertical-align`, `ContinueTextRunAcrossFrames`).
            let lifted = |n: usize| {
                fixed::at(nodes, n).kind == Kind::Run
                    && matches!(
                        fixed::at(nodes, n).align,
                        Align::Start | Align::End | Align::Center
                    )
            };
            if matches!(d.item, Item::Break | Item::Atom)
                || fixed::at(nodes, d.node as usize).font.min(last_font) != font
                || d.level != shape::bidi::NO_LEVEL && bare(d.level) != bare(lv)
                || d.level != shape::bidi::NO_LEVEL && d.level & LEVEL_APART != 0
                || d.node as usize != pd && (lifted(pd) || lifted(d.node as usize))
            {
                break;
            }
            let cp = code(d.item);
            // The reference browser shapes no word across an invisible separator.
            if shape::separates_words(cp) || shape::separates_words(code(t.items[before].item)) {
                break;
            }
            // The rest of a cluster is drawn from its first character's
            // face; a cluster's start picks its own.
            if starts_cluster(t, item0, end, seg) {
                let pres = cluster_presentation(t, item0, end, seg);
                match pick_face(&t.faces, &f, cp, pres) {
                    Some((x, _)) if x == face_ix => {}
                    _ => break,
                }
            }
            let s = shape::script_of(cp);
            if s != Script::Common {
                if script == Script::Common {
                    script = s;
                } else if s != script {
                    break;
                }
            }
            if matches!(d.item, Item::Space | Item::Tab) {
                last_space = Some(seg);
            }
            before = seg;
            seg += 1;
        }
        if seg - k == SEGMENT && seg < end {
            if let Some(sp) = last_space {
                seg = sp + 1;
            }
        }
        // The stretch's characters, and the item each is (edges an empty
        // box puts between them are passed over).
        let mut cps = Arr([0u32; SEGMENT]);
        let mut at = Arr([0u16; SEGMENT]);
        let mut n = 0;
        for i in k..seg {
            if let Item::Edge(_) = t.items[i].item {
                continue;
            }
            let mut cp = code(t.items[i].item);
            // L4: a mirrored character at an odd level draws its mirror
            // image where the face has it (as HarfBuzz shapes a
            // right-to-left run).
            if lv & 1 == 1 && lv != shape::bidi::NO_LEVEL {
                if let Some(m) = shape::bidi::mirror_few(cp).filter(|&m| face.pack.has(m)) {
                    cp = m;
                }
            }
            cps[n] = cp;
            at[n] = i as u16;
            n += 1;
        }
        let mut feats = features(&f);
        // An odd level shapes right to left (glyphs in logical order,
        // drawn reversed: `paint_bidi`).
        feats.rtl = lv & 1 == 1 && lv != shape::bidi::NO_LEVEL;
        shape::shape(&face, &cps[..n], script, &feats, &mut t.buf);
        let upem = face.pack.units_per_em;
        let bold = bold_extra(&f, face_ix);
        let glyph0 = t.nglyphs;
        // Advances are differences of the rounded pen position, so a line's
        // width is its exact width to within a rounding, however long.
        let mut pen = 0i32;
        for j in 0..t.buf.len {
            let g = t.buf.glyphs[j];
            if t.nglyphs == MAX_SHAPED {
                *overflowed = true;
                break;
            }
            let item = at[(g.cluster as usize).min(n - 1)] as usize;
            let adv = scale(pen + g.x_advance, f.size, upem) - scale(pen, f.size, upem) + bold;
            pen += g.x_advance;
            t.adv[item] += adv;
            let y = -scale(g.y_offset, f.size, upem);
            t.glyphs[t.nglyphs] = Shaped {
                id: g.id,
                face: face_ix,
                font,
                item: (item - item0) as u16,
                y: y.max(i16::MIN as i32).min(i16::MAX as i32) as i16,
                x: scale(g.x_offset, f.size, upem),
                adv,
            };
            t.nglyphs += 1;
        }
        share_ligatures(t, item0, end, glyph0, &at[..n]);
        k = seg;
    }
}

/// Share the advance of each glyph cluster a stretch shaped (its items
/// `at`, its glyphs from `glyph0`) that holds more than one grapheme
/// cluster among its characters, a ligature, evenly among them, as the reference browser
/// measures part of a ligature (`gfxTextRun::ComputeLigatureData`): an
/// inline element holding some of its characters is as wide as its share.
fn share_ligatures(t: &mut Text, item0: usize, end: usize, glyph0: usize, at: &[u16]) {
    for &i in at {
        t.items[i as usize].joined = false;
    }
    let mut g = glyph0;
    while g < t.nglyphs {
        let first = item0 + t.glyphs[g].item as usize;
        while g < t.nglyphs && item0 + t.glyphs[g].item as usize == first {
            g += 1;
        }
        // The cluster's characters: up to the next that has glyphs.
        let next = if g < t.nglyphs {
            item0 + t.glyphs[g].item as usize
        } else {
            at.last().map_or(first, |&x| x as usize + 1)
        };
        let starts = |t: &Text, i: usize| {
            i != first
                && !matches!(t.items[i].item, Item::Edge(_))
                && starts_cluster(t, item0, end, i)
        };
        for i in first + 1..next {
            if !matches!(t.items[i].item, Item::Edge(_)) {
                t.items[i].joined = true;
            }
        }
        let parts = 1 + (first..next).filter(|&i| starts(t, i)).count() as i32;
        if parts > 1 {
            let each = t.adv[first].checked_div(parts).unwrap_or(0);
            t.adv[first] -= each * (parts - 1);
            for i in first..next {
                if starts(t, i) {
                    t.adv[i] += each;
                }
            }
        }
    }
}

/// The slot of run or atomic inline `n` among `ids[..k]`, taken if new;
/// `MAX_RUNS` when every one is taken.
fn run_slot(ids: &mut Arr<u16, MAX_RUNS>, k: &mut usize, n: usize) -> usize {
    let j = ids[..*k]
        .iter()
        .position(|&v| v as usize == n)
        .unwrap_or(*k);
    if j == *k && j < MAX_RUNS {
        ids[j] = n as u16;
        *k += 1;
    }
    j
}
