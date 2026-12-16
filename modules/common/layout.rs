//! The bounded box model.
//!
//! The vocabulary is Truffle's content-plane layout, grown in Prism
//! toward CSS: `Column`, `Row`, `Grid` and `Stack` containers, and `Text`,
//! `Box` and `Image` leaves. A row or column is a CSS flex container, one
//! line or, when it wraps, lines: each child has a main size, a basis,
//! grow and shrink factors and limits, and each line's free space is
//! resolved as CSS's flexible lengths are, freezing items at their limits.
//! Boxes are border boxes, with padding, borders and margins by side.
//!
//! Three rules bound it:
//! - **Two passes.** Nodes are stored in the order they were added and a
//!   parent is always added before its children. A backward walk gives
//!   each node its content size from its children's (CSS's max-content
//!   contribution), and a forward walk places every node after its parent.
//!   Nothing is measured more than that.
//! - **No allocation.** Nodes, text and box edges live in fixed arrays
//!   owned by the caller. A tree that does not fit is truncated and says
//!   so.
//! - **One direction.** The bounds are an input; a laid-out size never
//!   resizes them.
//!
//! Positions are in `fx` (1/64 pixel), as Blink's layout units are, so
//! shares and grid columns split exactly and rounding happens once, at
//! paint. Text is measured with the built-in monospace font and elided at
//! paint to the width its node was given.
//!
//! Where it differs from CSS on purpose: a flex item's automatic minimum
//! size is 0, not its content's (documents write `min-width: 0`, as the
//! fixture does); a grid's tracks are equal columns of at least a minimum
//! width; and a percentage of an indefinite height behaves as `auto`
//! (`definite_h`).
#![allow(
    clippy::manual_clamp,
    reason = "`Ord::clamp` is outlined with its panic at opt level z, which a PIC module cannot link: box and index clamps"
)]

use super::document::{
    Decor, Grad, Shadow, Stop, CPF_EVENODD, CPF_X_PCT, CPF_Y_PCT, CP_CIRCLE, CP_INSET, CP_PATH,
    FLOW_REVERSE, FLOW_WRAP, FLOW_WRAP_REVERSE, JC_AROUND, JC_BETWEEN, JC_CENTER, JC_END,
    JC_EVENLY, JC_START, JC_STRETCH, KW_SHIFT, MAX_DECORS, MAX_HELD, MAX_LINES, MAX_MONO,
    MAX_SHADOWS, MAX_STOPS, STOP_HINT, WS_BREAK_SPACES, WS_COLLAPSE, WS_NORMAL, WS_NOWRAP,
    WS_PRE_LINE, WS_PRE_WRAP,
};
#[cfg(feature = "raster")]
use super::document::{
    Sz, BG_CLIP, BG_CONTAIN, BG_COVER, BG_END, BG_FIXED, BG_ORIGIN, BG_PICTURE, BG_RX, BG_RY,
    BR_NONE, BR_ROUND, GK_IMAGE, SZ_AUTO, SZ_PCT, SZ_PX,
};
#[cfg(feature = "groups")]
use super::document::{CPB_CONTENT, CPB_MARGIN, CPB_PADDING, GK_LUMINANCE};
use super::draw::fixed::quot;
use super::draw::{dev, snap, Arr, DrawList, Op, Rect, Rgba, FX, FX_LAYER, FX_SAVE, SIDE_ALL};
#[cfg(feature = "groups")]
use super::draw::{FX_MASK, FX_MASK_LUM};
use super::profile::{CAPACITIES, C_EFFECTS, C_EXT, C_FLEX, C_FLOATS, C_NODES, C_SPLITS, C_TEXT};
use super::tables::{Block, Table};
use core::cell::Cell;
use core::mem::size_of;

#[path = "block.rs"]
mod block;
#[path = "gradient.rs"]
pub mod gradient;
pub use gradient::Gradient;
#[path = "inline.rs"]
mod inline;
#[cfg(feature = "snap")]
#[path = "snap.rs"]
mod snap;
#[cfg(feature = "snap")]
pub use snap::{Anchors, Bindings, Intent, Snap, SNAP0};
#[path = "sizes.rs"]
mod sizes;
#[path = "table.rs"]
mod table;
#[path = "used.rs"]
pub mod used;
pub use inline::{Metrics, Text};
// The line break rule and the UAX #14 it applies, for the UCD oracle
// (`prism_ucd`).
pub use inline::{linebreak, opportunity, Item, Opportunity};

/// A paint-order entry's marks: paint only the node's background and
/// borders, or only its content (text or image). Unmarked, both.
const BOX_ONLY: u16 = 0x8000;
const CONTENT_ONLY: u16 = 0x4000;
const ID_MASK: u16 = 0x3FFF;

pub const NONE: u16 = u16::MAX;

/// An index into the tree's shaped text.
type Ix = u16;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    /// A flex line along the vertical axis.
    Column,
    /// A flex line along the horizontal axis.
    Row,
    /// Children in equal cells, row by row; the column count follows the
    /// width and `min_cell`.
    Grid,
    /// Every child gets the whole content box, later children on top.
    Stack,
    /// A block of inline content: its own text, or `Run` children, cut
    /// into lines (`inline.rs`).
    Text,
    /// A box with no children of its own; without a background it is empty
    /// space (an empty element in a document).
    Box,
    /// An application image, scaled to fill the box.
    Image,
    /// Inline content inside a `Text` block: an inline element, a run of
    /// text, or a line break. Its box is its fragments' union.
    Run,
    /// A block container: block-level children stacked down its content
    /// box, each as wide as it less its margins unless sized, their
    /// vertical margins collapsing (`block.rs`). Flex factors, alignment
    /// and gaps do not apply.
    Block,
    /// A table: row groups of rows of cells, its `gap` the spacing between
    /// cells (`table.rs`).
    Table,
    /// A table's row group (`<tbody>`), placed by its table.
    RowGroup,
    /// A table row, placed by its table with its cells.
    TableRow,
}

/// CSS `white-space` (`document::WS_*`, its two longhands): whether
/// spaces collapse, newlines are kept, and lines wrap.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct WhiteSpace(pub u8);

impl WhiteSpace {
    pub const NORMAL: WhiteSpace = WhiteSpace(WS_NORMAL);

    fn collapse(self) -> u8 {
        self.0 & WS_COLLAPSE
    }

    /// Spaces and tabs collapse (`collapse`, `preserve-breaks`).
    pub fn collapses(self) -> bool {
        matches!(self.collapse(), WS_NORMAL | WS_PRE_LINE)
    }

    /// Segment breaks are forced breaks (`preserve`, `preserve-breaks`,
    /// `break-spaces`); under `preserve-spaces` they are spaces.
    pub fn keeps_newlines(self) -> bool {
        matches!(self.collapse(), WS_PRE_WRAP | WS_PRE_LINE | WS_BREAK_SPACES)
    }

    pub fn wraps(self) -> bool {
        self.0 & WS_NOWRAP == 0
    }

    /// `break-spaces`: preserved white space takes its width at a line's
    /// end too, and a line may break after each space (CSS Text 3 §4.1.3).
    pub fn breaks_spaces(self) -> bool {
        self.collapse() == WS_BREAK_SPACES
    }
}

/// A length that may depend on the parent: `AUTO` (for a basis, the main
/// size; for a size, the content's; for a maximum, none), fx, hundredths
/// of a percent of the parent's content box on that axis, or `CONTENT`.
/// Packed in one i32, a two-bit kind under the value, since every node and
/// edge record holds several and the RP2350 counts every byte.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Size(i32);

impl Size {
    pub const AUTO: Size = Size(0);
    pub const CONTENT: Size = Size(3);

    pub const fn px(fx: i32) -> Size {
        Size(fx << 2 | 1)
    }

    pub const fn pct(hundredths: i32) -> Size {
        Size(hundredths << 2 | 2)
    }

    /// Its length, when it is one in fx.
    pub fn fixed(self) -> Option<i32> {
        if self.0 & 3 == 1 {
            Some(self.0 >> 2)
        } else {
            None
        }
    }

    pub fn is_pct(self) -> bool {
        self.0 & 3 == 2
    }

    /// Resolved against `basis` fx, which is `definite` or not; `None`
    /// when it is not a length, or is a percentage of an indefinite size
    /// (CSS Sizing §5.2.1: it then behaves as `auto`).
    ///
    /// Out of line: resolved at dozens of sites, each copy carried its own
    /// i64 division.
    #[inline(never)]
    pub fn of_if(self, basis: i32, definite: bool) -> Option<i32> {
        if self.is_pct() && !definite {
            None
        } else {
            self.of(basis)
        }
    }

    /// Resolved against `basis` fx; `None` when it is not a length.
    ///
    /// Out of line, as `of_if` is.
    #[inline(never)]
    pub fn of(self, basis: i32) -> Option<i32> {
        match self.0 & 3 {
            1 => Some(self.0 >> 2),
            2 => Some((basis.max(0) as i64 * (self.0 >> 2) as i64 / 10_000) as i32),
            _ => None,
        }
    }
}

/// A child's placement across its parent's main axis.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Align {
    Start,
    Center,
    End,
    /// The whole cross extent, less margins, unless the node has a cross
    /// size.
    Stretch,
    /// A row's item: its first baseline on its line's (CSS flexbox 8.3);
    /// elsewhere as `Start`.
    Baseline,
}

/// CSS `text-align` for one line of left-to-right text. A line wider
/// than its box is start-aligned, as CSS Text says; `justify` start-aligns
/// a block's last line and a line a forced break ends (`text-align-last:
/// auto`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TextAlign {
    Start,
    Center,
    End,
    Justify,
}

/// `Node::dir` bits.
pub const DIR_RTL: u8 = 1;
pub const DIR_RESOLVED: u8 = 2;
/// Bidi levels the compiler resolved follow the node's text in the tree's
/// text (`document::N_LEVELS`, `Tree::text_levels`).
pub const DIR_LEVELS: u8 = 4;

/// CSS `position`: in the flow; in the flow but offset by its `top`,
/// `right`, `bottom` and `left`; out of the flow, placed by them against
/// the nearest positioned ancestor's padding box (the root's box if none);
/// out of the flow against the layout viewport, which its scrolling does
/// not move (`Fixed`); or in the flow and kept by its offsets inside the
/// scrollport of its nearest scroll container, or the viewport, within its
/// parent's content box (`Sticky`, resolved after the scroll is applied,
/// with no second layout).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Position {
    Static,
    Relative,
    Absolute,
    Fixed,
    Sticky,
}

impl Position {
    /// Out of its parent's flow: absolutely positioned or fixed.
    pub fn out_of_flow(self) -> bool {
        matches!(self, Position::Absolute | Position::Fixed)
    }
}

/// The scroll offset key of the viewport, the root scroller (CSS Overflow 3
/// §3.3): it scrolls the whole document when it is taller or wider than the
/// layout viewport.
pub const ROOT_SCROLL: u32 = 0x524F_4F54;

/// What a scroll container, or the viewport, does not do (`Node::overflow`,
/// `Tree::set_viewport`; the image's `VP_*` bits): an axis the user cannot
/// scroll (`hidden`), where a wheel or drag chain stops
/// (`overscroll-behavior: contain | none`), no scrollbar drawn.
pub const NO_X: u8 = 1;
pub const NO_Y: u8 = 2;
pub const STOP_X: u8 = 4;
pub const STOP_Y: u8 = 8;
pub const NO_BAR: u8 = 16;

/// What few nodes have: padding, borders and margins by side (top, right,
/// bottom, left), the size across the parent's axis, and limits on both.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Ext {
    pub pad: [i32; 4],
    pub border: [i32; 4],
    pub border_color: [Rgba; 4],
    /// The border's dash style (`document::DASH_*`, 0 solid).
    pub dash: u8,
    pub margin: [i32; 4],
    /// The margins that are `auto` (bit per side, as `Sided`): 0 in
    /// `margin`, resolved where CSS gives them meaning (`margin_auto`).
    pub margin_auto: u8,
    /// `float` (`document::FL_*`) and `clear` (`CL_*`), in a block.
    pub float: u8,
    pub clear: u8,
    /// A table cell's `vertical-align` (0 top, 1 middle, 2 bottom), and how
    /// far down its content sits, which its table sets (`table.rs`).
    #[cfg(feature = "tables")]
    pub valign: u8,
    #[cfg(feature = "tables")]
    pub shift: i32,
    /// How far `vertical-align` raises an atomic inline or an inline box
    /// off its line's baseline, fx (`M_RAISE`).
    #[cfg(feature = "raise")]
    pub raise: i32,
    pub cross: Size,
    pub min_main: Size,
    pub max_main: Size,
    pub min_cross: Size,
    pub max_cross: Size,
    /// Corner radii in fx: top left, top right, bottom right, bottom left.
    pub radius: [i32; 4],
    /// A positioned node's offsets (top, right, bottom, left) and
    /// `z-index`.
    pub offset: [Size; 4],
    pub z: i32,
    /// `z-index` is not `auto`: on a positioned box or a flex or grid
    /// item, it makes a stacking context.
    pub z_set: bool,
    /// Its `background-image`, a gradient: 1 + its entry in the tree's
    /// gradients (`Tree::gradient`), or 0 for none.
    pub grad: u8,
    /// `transform`'s translation across and down: px, or a percentage of
    /// its own border box.
    pub translate: [Size; 2],
    /// `clip: rect()`: `document::CLIP_*` bits and the sides' offsets in
    /// fx from the border box's top or left edge.
    pub clip: u8,
    pub clip_v: [i32; 4],
    /// The text decoration lines its text draws (`document::M_DECOR`),
    /// outermost box's first: each 1 + its entry in the tree's lines
    /// (`Tree::decoration`), 0 past the last.
    pub decor: [u8; MAX_LINES],
    /// `opacity` (255: none), and its `transform` matrix and origin: 1 +
    /// its entry in the tree's (`Tree::transform`), or 0 for none. Either
    /// makes it a group (`Op::Begin`) and a stacking context.
    pub opacity: u8,
    pub xf: u8,
    /// Its `box-shadow`: 1 + its entry in the tree's (`Tree::shadow`), or
    /// 0 for none.
    pub sh: u8,
    /// Its `clip-path`: 1 + its entry in the tree's (`Tree::clip_shape`),
    /// or 0 for none. It makes it a group.
    pub cp: u8,
    /// Its scroll snapping (`snap.rs`): 1 + its entry in the tree's
    /// (`Tree::snap_entry`), or 0 for none.
    #[cfg(feature = "snap")]
    pub snap: u8,
    /// Its `mask-image`: 1 + its layer's entry in the tree's gradients
    /// (`GK_MASK`), or 0 for none. It makes it a group.
    #[cfg(feature = "groups")]
    pub mask: u8,
}

impl Ext {
    pub const NONE: Ext = Ext {
        pad: [0; 4],
        border: [0; 4],
        border_color: [Rgba::NONE; 4],
        dash: 0,
        margin: [0; 4],
        margin_auto: 0,
        float: 0,
        clear: 0,
        #[cfg(feature = "tables")]
        valign: 0,
        #[cfg(feature = "tables")]
        shift: 0,
        #[cfg(feature = "raise")]
        raise: 0,
        cross: Size::AUTO,
        min_main: Size::AUTO,
        max_main: Size::AUTO,
        min_cross: Size::AUTO,
        max_cross: Size::AUTO,
        radius: [0; 4],
        offset: [Size::AUTO; 4],
        z: 0,
        z_set: false,
        grad: 0,
        translate: [Size::AUTO; 2],
        clip: 0,
        clip_v: [0; 4],
        decor: [0; MAX_LINES],
        opacity: 255,
        xf: 0,
        sh: 0,
        cp: 0,
        #[cfg(feature = "snap")]
        snap: 0,
        #[cfg(feature = "groups")]
        mask: 0,
    };

    /// Whether this is no different from having none.
    pub fn is_none(&self) -> bool {
        *self == Ext::NONE
    }

    /// Border and padding, by side.
    fn inner(&self) -> [i32; 4] {
        let (b, p) = (self.border, self.pad);
        [b[0] + p[0], b[1] + p[1], b[2] + p[2], b[3] + p[3]]
    }
}

/// No `Ext`.
const NO_EXT: u16 = u16::MAX;

/// Entry `k` of `t`, counted from 1, or its last where it has fewer.
fn last_of<T>(t: &Table<T>, k: usize) -> &T {
    &t[k.min(t.len()).wrapping_sub(1)]
}

/// A clip that cuts nothing: inside a transformed box (CSS fx).
const UNCLIPPED: Rect = Rect {
    x: -(1 << 24),
    y: -(1 << 24),
    w: 1 << 25,
    h: 1 << 25,
};

/// `Node::pe`: `pointer-events` inherited, `auto`, `none`.
pub const PE_INHERIT: u8 = 0;
pub const PE_AUTO: u8 = 1;
pub const PE_NONE: u8 = 2;

/// What a box's specified size adds to become its border-box size, and
/// the least that size can be (`Tree::box_extra`).
#[derive(Clone, Copy, Debug, Default)]
struct Extra {
    add: i32,
    floor: i32,
}

impl Extra {
    fn of(self, v: i32) -> i32 {
        (v + self.add).max(self.floor)
    }
}

/// `Node::image` of a picture that is a raster image.
pub const RASTER: u32 = 1 << 31;

#[derive(Clone, Copy, Debug)]
pub struct Node {
    pub kind: Kind,
    /// The size along the parent's axis (CSS `width` or `height`), the
    /// flex basis, and the grow and shrink factors.
    pub size: Size,
    pub basis: Size,
    pub grow: u16,
    pub shrink: u16,
    pub align: Align,
    /// Space between children, or between grid cells, in fx.
    pub gap: i32,
    /// Grid: narrowest cell, in fx.
    pub min_cell: i32,
    /// Grid: cell height in fx; 0 makes it the cell width plus `cell_extra`.
    pub cell_h: i32,
    pub cell_extra: i32,
    /// Content size in fx: for text, its run; for an image, its natural
    /// size (for `contain`); for a container, after layout's first pass,
    /// its children's. Both include the node's own borders and padding.
    pub nat_w: i32,
    pub nat_h: i32,
    pub bg: Rgba,
    /// Text colour.
    pub fg: Rgba,
    /// Clip descendants to this node's padding box.
    pub clip: bool,
    /// It clips as `overflow: clip` does, making no scroll container.
    pub clip_only: bool,
    /// A flex container's flow (`FLOW_*`), `justify-content` and
    /// `align-content` (`JC_*`).
    pub flow: u8,
    pub justify: u8,
    pub content: u8,
    /// A scroll container: its content is shifted up and left by its
    /// offsets, kept by the session under this key. 0 is none.
    pub scroll_key: u32,
    /// After layout: the vertical offset applied, and the largest there
    /// could be (its scrollable overflow less its scrollport); then the
    /// same across.
    pub scroll: i32,
    pub scroll_max: i32,
    pub scroll_x: i32,
    pub scroll_max_x: i32,
    /// What it does not do, as `NO_X` and the rest.
    pub overflow: u8,
    /// What activating this node does: an FMP verb (the FNV-1a hash of its
    /// name) and an argument. 0 means the node is not interactive.
    pub verb: u32,
    pub arg: u16,
    /// The argument is part of the command (`open 3`), not just an
    /// identity (`toggle`).
    pub has_arg: bool,
    /// A text field: the model text key it edits (0 for none).
    pub edit: u32,
    /// Its role to assistive technology (`document::R_*`).
    pub role: u8,
    /// For an `Image`, the key of the image it shows; whether it keeps its
    /// aspect inside the box (CSS `object-fit: contain`, from `nat_w` x
    /// `nat_h`), and whether it scales without smoothing (CSS
    /// `image-rendering: pixelated`).
    pub image: u32,
    /// `image` is a picture of the document image (an SVG the compiler
    /// drew), not an application image's key. With `RASTER` set it is a
    /// raster image, laid out as picture `image & 0xFFFF` and drawn
    /// as the decoded image of resource `image >> 16 & 0x7FFF`.
    pub picture: bool,
    pub contain: bool,
    pub pixelated: bool,
    /// Interactive as a held key rather than a click: a press sends the
    /// verb at once and a release sends `interact::RELEASE` with the same
    /// argument.
    pub hold: bool,
    /// Where directional focus starts when nothing is focused, as HTML's
    /// `autofocus`.
    pub autofocus: bool,
    pub hidden: bool,
    /// `pointer-events`: `PE_INHERIT` (the parent's decides), `PE_AUTO`
    /// or `PE_NONE` (neither it nor what inherits it is hit).
    pub pe: u8,
    pub position: Position,
    /// Where it came from: its node in the document image and the list
    /// item it was instantiated for (`index << 16 | node`), which a
    /// rebuild keeps; scroll anchoring (`snap.rs`) finds its anchor by it.
    #[cfg(feature = "snap")]
    pub src: u32,
    /// Absolutely positioned, inline-level before it was blockified
    /// (`document::NP_INLINE`): its static position in a block's flow is
    /// an empty line's.
    pub static_inline: bool,
    pub text_align: TextAlign,
    /// `text-align-last`: how its last line and lines a forced break ends
    /// are aligned (`inline.rs` `align`); 0 `auto`, else one more than its
    /// `document::TA_*` side.
    #[cfg(feature = "align_last")]
    pub align_last: u8,
    /// Bidi (UAX #9): `DIR_RTL` for `direction: rtl` (`document::TA_RTL`),
    /// `DIR_LEVELS` where the compiler resolved a block's levels, and
    /// `DIR_RESOLVED` once `shape_text` has given them to its items (each
    /// item's `inline::Ch::level`; its paragraph level is `DIR_RTL`).
    pub dir: u8,
    pub white_space: WhiteSpace,
    /// Line breaking (`document::LB_*`).
    pub line_break: u8,
    /// `text-overflow: ellipsis` (drawn when the block also clips).
    pub ellipsis: bool,
    /// `line-height` in fx; 0 is `normal`.
    pub line_height: i16,
    /// A `Run` that is a line break (`<br>`).
    pub brk: bool,
    /// A run that is a part of an inline split around a block: the edges
    /// (`document::CUT_*`) it does not draw, where another part goes on.
    pub cut: u8,
    /// The font, an index into the document's fonts.
    pub font: u8,
    /// A `Text` block's shaped stream: its first item and glyph in the
    /// tree's shaped text, and how many of each.
    item0: Ix,
    nitems: Ix,
    glyph0: Ix,
    nglyphs: Ix,
    /// No element: anonymous text (a `Run`), or an anonymous block of text
    /// the compiler made (a `Text`). Not reported as a box.
    pub anon: bool,
    /// `box-sizing: border-box`; else sizes, bases and limits are of the
    /// content box, and padding and borders are added to them.
    pub border_box: bool,
    /// `min-width` or `min-height` along the parent's axis is `auto`: a
    /// flex item that does not clip is no smaller than its content (CSS
    /// flexbox 4.5). A length in `Ext::min_main` clears it.
    pub min_auto: bool,
    /// A windowed list's container: its entry in the tree's windows
    /// (`Tree::set_window`), or `NO_WINDOW`.
    win: u8,
    /// Its entry in the tree's `Ext`s, or `NO_EXT`.
    ext: u16,
    /// The laid-out border box, and the clip it paints within.
    pub rect: Rect,
    pub clip_rect: Rect,
    text_start: u16,
    text_len: u16,
    parent: u16,
    first: u16,
    last: u16,
    next: u16,
}

impl Node {
    /// CSS's initial values: sized by content, not growing, shrinking by
    /// 1, stretched across.
    pub const fn of(kind: Kind) -> Node {
        Node {
            kind,
            size: Size::AUTO,
            basis: Size::AUTO,
            grow: 0,
            shrink: 1,
            align: Align::Stretch,
            gap: 0,
            min_cell: 0,
            cell_h: 0,
            cell_extra: 0,
            nat_w: 0,
            nat_h: 0,
            bg: Rgba::NONE,
            fg: Rgba::NONE,
            clip: false,
            clip_only: false,
            flow: 0,
            justify: JC_START,
            content: JC_STRETCH,
            scroll_key: 0,
            scroll: 0,
            scroll_max: 0,
            scroll_x: 0,
            scroll_max_x: 0,
            overflow: 0,
            verb: 0,
            arg: 0,
            has_arg: false,
            edit: 0,
            role: 0,
            image: 0,
            picture: false,
            cut: 0,
            contain: false,
            pixelated: false,
            hold: false,
            autofocus: false,
            hidden: false,
            pe: PE_INHERIT,
            position: Position::Static,
            #[cfg(feature = "snap")]
            src: 0,
            static_inline: false,
            text_align: TextAlign::Start,
            #[cfg(feature = "align_last")]
            align_last: 0,
            dir: 0,
            white_space: WhiteSpace::NORMAL,
            line_break: 0,
            ellipsis: false,
            line_height: 0,
            brk: false,
            font: 0,
            item0: 0,
            nitems: 0,
            glyph0: 0,
            nglyphs: 0,
            anon: false,
            border_box: false,
            min_auto: true,
            win: NO_WINDOW,
            ext: NO_EXT,
            rect: Rect::ZERO,
            clip_rect: Rect::ZERO,
            text_start: 0,
            text_len: 0,
            parent: NONE,
            first: NONE,
            last: NONE,
            next: NONE,
        }
    }
}

/// No window: a node that is not a windowed list's container.
const NO_WINDOW: u8 = u8::MAX;

/// A windowed list's container: its children are items `first..` of
/// `total` uniform ones, placed where they would be with every item
/// present, and its extent is all of them. After layout, `want_first` and
/// `want_count` are the items to instantiate for what is in view, with a
/// row to spare on either side for directional focus; `pitch` (fx) and
/// `cols` are an item row's height and how many items it holds.
#[derive(Clone, Copy, Default)]
struct Win {
    node: u16,
    /// The model list it shows.
    list: u32,
    first: i32,
    total: i32,
    want_first: i32,
    want_count: i32,
    pitch: i32,
    cols: i32,
    /// Its container's content height (width, `across`), as last laid
    /// out.
    view: i32,
    /// A row: its items run across, scrolled across.
    across: bool,
}

/// An item of the flex container whose lines are being resolved
/// (`Tree::flex_lines`), and line `k`, as many as there are items.
struct FlexItem {
    /// Its node, whether its main size is settled, and which limit the
    /// last round held it to (CSS flexbox 9.7).
    id: Cell<u16>,
    frozen: Cell<u8>,
    held: Cell<i8>,
    /// Its flex base size, its limits, its padding and borders and its
    /// margins along the axis, and its main size.
    base: Cell<i32>,
    lo: Cell<i32>,
    hi: Cell<i32>,
    pad: Cell<i32>,
    outer: Cell<i32>,
    target: Cell<i32>,
    /// Its content's size across.
    nat: Cell<i32>,
    /// Line `k`: one past its last item, its size across and how far down
    /// it its items' baseline is.
    end: Cell<u16>,
    size: Cell<i32>,
    asc: Cell<i32>,
}

/// What layout works in (`Tree::layout`), and what painting the laid-out
/// tree reads of it: whoever holds the tree lends it for both, unchanged
/// between them, and may use the memory for something else from then to the
/// next layout. All integers, each written before it is read, so any bytes
/// are a `Work`.
///
/// In this order in memory, as `Tree` is.
#[repr(C)]
pub struct Work {
    /// Each node's sizes as last asked for, and what is asked for and not
    /// known (`sizes.rs`).
    memo: sizes::Memos,
    asked: sizes::Asked,
    /// The items of the flex container whose lines are being laid out.
    items: Table<FlexItem>,
    /// The flow being laid out (`block.rs`).
    flowing: block::FlowState,
}

impl Work {
    /// Bytes its tables take for one of each capacity (`profile::C_*`).
    pub const EACH: [u32; CAPACITIES] = {
        let mut e = block::FlowState::EACH;
        e[C_NODES] = size_of::<sizes::Memo>() as u32;
        e[C_FLEX] += size_of::<FlexItem>() as u32;
        e
    };

    /// Take its tables from `b`.
    pub fn carve(&mut self, b: &mut Block) {
        b.fill(&mut self.memo, C_NODES);
        b.fill(&mut self.items, C_FLEX);
        self.flowing.carve(b);
    }
}

/// In this order in memory: what every pass over it reads is first, within
/// the reach of an instruction's shortest form.
#[repr(C)]
pub struct Tree {
    nodes: Table<Node>,
    len: usize,
    exts: Table<Ext>,
    nexts: usize,
    text: Table<u8>,
    text_len: usize,
    /// After layout: node ids in paint order (`stack_order`), each perhaps
    /// marked to paint only its box (`BOX_ONLY`) or only its content
    /// (`CONTENT_ONLY`); `order_len` of them. Every node once, and a second
    /// entry for each of up to `max_splits` blocks of text in a block flow
    /// with a background or border of their own, which paint their box and
    /// their text apart (`emit_flow`). The compiler admits no document that
    /// may need more; were one to, the rest would paint whole, with the
    /// backgrounds.
    order: Table<u16>,
    order_len: usize,
    /// The layout viewport (the initial containing block) as last laid out.
    vp: Rect,
    /// Every block's text, shaped, and the faces and fonts it uses.
    shaped: Text,
    wins: Arr<Win, MAX_SCROLLS>,
    nwins: usize,
    /// The gradients the tree's boxes paint, each once.
    grads: Table<Gradient>,
    /// The transforms the tree's boxes draw through (`Effect::m` and
    /// `origin`), each once.
    xforms: Table<Xform>,
    nxforms: usize,
    /// The document timeline's time it was built at (µs, `DrawList::now`).
    #[cfg(feature = "smil")]
    pub now: i64,
    /// The shadow lists the tree's boxes cast, each once.
    shadows: Table<Shadows>,
    nshadows: usize,
    /// The `clip-path` shapes (`document::CP_*` and lengths), each once.
    clips: Table<ClipShape>,
    nclips: usize,
    ngrads: usize,
    /// The scroll snap records (`snap.rs`), each once.
    #[cfg(feature = "snap")]
    snaps: Arr<Snap, { snap::MAX_SNAPS }>,
    #[cfg(feature = "snap")]
    nsnaps: usize,
    /// The text decoration lines the tree's text draws, each once.
    decors: Arr<Decor, MAX_DECORS>,
    ndecors: usize,
    /// Set when an add was refused because the tree, its text or its edges
    /// were full.
    pub overflowed: bool,
    /// Text the model binds was refused while shaping: right-to-left
    /// characters outside a paragraph whose bidi levels the compiler
    /// resolved (`inline::rtl_char`). Its block's glyphs are not drawn.
    pub refused: bool,
    /// The root scroller: what it does not do (`NO_X` and the rest), its
    /// offsets applied (`vp_x`, `vp_y`) and the largest they could be.
    vp_flags: u8,
    /// `html`'s margins, padding and border (fx; top, right, bottom, left;
    /// below, its padding and border alone): the root's place in the
    /// viewport, and what the viewport scrolls to below it.
    vp_inset: [i32; 4],
    /// The page a paged layout lays out (`document::Doc::pages`; the CLI
    /// and prism_wpt: `PAGED`, never a session): the boxes whose document
    /// nodes are `page[0]` up to `page[1]`, and the parts of those broken
    /// across it (`on_page`; `page[1]` 0: to the end; all
    /// zero, as a zeroed state holds it, is the whole document), the page area's
    /// corner (fx), and whether the margins at the page's top and at its
    /// end are truncated (the reference browser truncates both after a forced break as
    /// at its end, and the root's are sliced off: CSS Fragmentation §5).
    pub page: [u16; 2],
    pub page_at: [i32; 2],
    pub page_cut: [bool; 2],
    vp_x: i32,
    vp_y: i32,
    vp_max_x: i32,
    vp_max_y: i32,
    /// The blocks whose top margin does not collapse with their parent's,
    /// as they have clearance (CSS 2.2 §8.3.1, §9.5.2: each clears floats,
    /// or keeps off them, and its margin collapsed into where they are),
    /// the rest `NONE`; `ARMED` while a layout looks for them (`block.rs`;
    /// the compiler admits no more, `document::MAX_SEPS`).
    sep: [Cell<u16>; super::document::MAX_SEPS],
    /// The blocks of text beside floats, as their flow last laid them
    /// out (`block.rs` `Wrap`; the compiler admits no more).
    #[cfg(feature = "float_wrap")]
    wraps: [block::Wrap; super::document::MAX_WRAPS],
    /// The line whose characters are being put in visual order.
    bidi: inline::Bidi,
    /// A page after an unforced break (`page_end`): how far down its
    /// part of the flow begins (fx; the flow is moved up by it), and the
    /// band (tree coordinates, top and end; none while empty, as zeroed)
    /// its text and the boxes that begin in it keep; boxes broken across
    /// its edges draw clipped to the page.
    pub page_y: i32,
    pub band: [i32; 2],
    /// The innermost box below the root that draws (a background or
    /// borders) and that a forced break ends this page's part inside
    /// (`page_edges`), or `NONE`: it and the boxes it is in fill the
    /// page to its end.
    page_fill: u16,
    /// The monolithic boxes (`Doc::page_mono`): their document nodes, as
    /// the consumer sets them, and the tree's nodes for them
    /// (`page_edges`), `NONE` where not laid out.
    pub page_mono: [u16; MAX_MONO],
    mono: [u16; MAX_MONO],
}

/// A page whose end `Tree::page_end` does not break yet.
#[derive(Clone, Copy, Debug)]
pub struct Unbroken;

/// Whether this build lays out pages (`Tree::page`): every
/// module but the session, which never draws a paged image, so its paged
/// paths fold away.
#[allow(
    unexpected_cfgs,
    reason = "`session` is prism_session's feature; the paged layout's consumers (the CLI, prism_wpt) and the other modules mounting layout.rs do not declare it"
)]
pub const PAGED: bool = !cfg!(feature = "session");

/// `Tree::sep` while a layout's first placing looks for clearance.
const ARMED: u16 = NONE - 1;

/// A transform (`Effect::m` and `origin`), a box's shadows, and a
/// `clip-path` shape (`document::CP_*` and lengths), as the tree holds them.
type Xform = ([i32; 10], [Size; 2]);
type Shadows = [Shadow; MAX_SHADOWS];
type ClipShape = (u8, [Size; 5]);

impl Tree {
    /// Bytes its tables take for one of each capacity (`profile::C_*`).
    pub const EACH: [u32; CAPACITIES] = {
        let mut e = Text::EACH;
        e[C_NODES] = (size_of::<Node>() + size_of::<u16>()) as u32;
        e[C_SPLITS] = size_of::<u16>() as u32;
        e[C_EXT] = size_of::<Ext>() as u32;
        e[C_TEXT] = 1;
        e[C_EFFECTS] = (size_of::<Gradient>()
            + size_of::<Xform>()
            + size_of::<Shadows>()
            + size_of::<ClipShape>()) as u32;
        e[C_FLOATS] = block::WRAP_FLOAT;
        e
    };

    /// Take its tables from `b`.
    pub fn carve(&mut self, b: &mut Block) {
        b.fill(&mut self.nodes, C_NODES);
        b.fill(&mut self.exts, C_EXT);
        b.fill(&mut self.grads, C_EFFECTS);
        b.fill(&mut self.xforms, C_EFFECTS);
        b.fill(&mut self.shadows, C_EFFECTS);
        b.fill(&mut self.clips, C_EFFECTS);
        b.take(&mut self.order, b.held(C_NODES) + b.held(C_SPLITS));
        b.fill(&mut self.text, C_TEXT);
        self.shaped.carve(b);
        #[cfg(feature = "float_wrap")]
        for w in &mut self.wraps {
            w.carve(b);
        }
    }

    /// What the viewport does not do, from the document (`NO_X` and the
    /// rest): kept until set again.
    pub fn set_viewport(&mut self, flags: u8, inset: [i32; 4]) {
        self.vp_flags = flags;
        self.vp_inset = inset;
    }

    /// Whether document node `i`, whose subtree ends before node `end`,
    /// is on the page being laid out (wholly, or the part of a box broken
    /// across pages).
    pub fn on_page(&self, i: usize, end: usize) -> bool {
        (self.page[0] as usize) < end && (self.page[1] == 0 || i < self.page[1] as usize)
    }

    /// Box `id`, document node `i` whose subtree ends before node `end`,
    /// broken across its page's part (a forced break inside it), as
    /// The reference browser prints it (measured): its edges at a break are left
    /// out (`box-decoration-break: slice`), and on a page it continues
    /// after, it fills the page to its end (`page_fill`).
    pub fn page_edges(&mut self, id: u16, i: usize, end: usize, x: &mut Ext) {
        for k in 0..MAX_MONO {
            if self.page_mono[k] as usize == i {
                self.mono[k] = id;
            }
        }
        let (a, b) = (self.page[0] as usize, self.page[1] as usize);
        if i < a && a < end {
            x.border[0] = 0;
            x.pad[0] = 0;
            x.margin[0] = 0;
        }
        if id != 0 && i < b && b < end {
            x.border[2] = 0;
            x.pad[2] = 0;
            x.margin[2] = 0;
            if self.nodes[id as usize].bg.3 != 0 || x.border != [0; 4] {
                self.page_fill = id;
            }
        }
    }

    /// The boxes a forced break ends this page's part inside, to the
    /// page's end (`page_edges`).
    fn fill_page(&mut self) {
        let end = self.vp.y + self.vp.h;
        let mut i = self.page_fill as usize;
        while i != 0 && i < self.len {
            let r = &mut self.nodes[i].rect;
            r.h = r.h.max(end - r.y);
            i = self.nodes[i].parent as usize;
        }
    }

    /// Slice the root's margins off where they fall on another page.
    pub fn cut_root(&mut self) {
        let e = self.nodes[0].ext;
        if self.len == 0 || e == NO_EXT {
            return;
        }
        let x = &mut self.exts[e as usize];
        if self.page_cut[0] {
            x.margin[0] = 0;
            x.margin_auto &= !1;
        }
        if self.page_cut[1] {
            x.margin[2] = 0;
            x.margin_auto &= !4;
        }
    }

    /// Whether node `i` is wholly outside the band of a page after an
    /// unforced break (`band`): it begins below it (a later page) or ends
    /// above it (an earlier one).
    fn off_band(&self, i: usize) -> bool {
        let [a, b] = self.band;
        let r = self.nodes[i].rect;
        a < b && (r.y >= b || r.y < a && r.y + r.h <= a)
    }

    /// Where the page laid out ends, as the reference browser prints an unforced
    /// break (measured; CSS Fragmentation 3 §4): `None` when its flow fits
    /// it; else the tree's y the next page begins at. A box without
    /// in-flow children is sliced at the page's end, as is the empty space
    /// of a box; margins there are truncated (the next page begins at the
    /// next box's border edge); a line or image that does not fit goes to
    /// the next page, with each box it is the first content of, its
    /// parents still drawn to the page's end. `Err` for what this does not
    /// break yet: a box of another kind, or a float or positioned box,
    /// across the end; an end in a box's bottom padding or border; nothing
    /// that fits; a sized box broken where a line was moved on (the reference browser
    /// spends its height on the page's room).
    pub fn page_end(&self, wk: &Work) -> Result<Option<i32>, Unbroken> {
        self.page_break(wk).map_err(|()| Unbroken)
    }

    /// `page_end`, `Err` for an end not broken yet.
    fn page_break(&self, wk: &Work) -> Result<Option<i32>, ()> {
        if !PAGED || self.vp_max_y == 0 || self.len == 0 {
            return Ok(None);
        }
        // A part a forced break ends inside a box, past one page: the box
        // would fill the page it ends on (not laid out yet).
        if self.page_fill != NONE {
            return Err(());
        }
        let end = self.vp.y + self.vp.h;
        // A box moved from its place in the flow is drawn on the page its
        // place is on (not here yet).
        if self.nodes[..self.len]
            .iter()
            .any(|n| !n.hidden && n.position != Position::Static)
        {
            return Err(());
        }
        let mut p = 0;
        let push = 'walk: loop {
            let content = self.content_box(p);
            if end >= content.y + content.h {
                if end < self.nodes[p].rect.y + self.nodes[p].rect.h {
                    return Err(());
                }
                // After its content, in its height: empty space, sliced.
                return self.page_slice(wk, end);
            }
            if end < content.y {
                break p;
            }
            let mut c = self.nodes[p].first;
            while c != NONE {
                let ci = c as usize;
                let n = &self.nodes[ci];
                c = n.next;
                let r = n.rect;
                if n.hidden || n.kind == Kind::Run {
                    continue;
                }
                if !self.in_flow(ci) {
                    if r.y < end && end < r.y + r.h {
                        return Err(());
                    }
                    continue;
                }
                if r.y >= end {
                    // In margins: the next page begins at this box.
                    return Ok(Some(r.y));
                }
                if r.y + r.h <= end {
                    continue;
                }
                // A monolithic box: moved on whole as a line is (the reference browser
                // 150, measured).
                if self.mono_of(ci) {
                    break 'walk ci;
                }
                // Across the end: a box that clips, scrolls, is moved
                // from its place or transforms what it draws.
                let x = self.ext_of(ci);
                let flows = self.flows(ci);
                if n.clip
                    || n.scroll_key != 0
                    || n.position != Position::Static
                    || x.xf != 0 && (flows || n.bg.3 != 0 || x.border != [0; 4] || x.sh != 0)
                {
                    return Err(());
                }
                match n.kind {
                    Kind::Block | Kind::Box if !flows => return self.page_slice(wk, end),
                    Kind::Block | Kind::Text if end < self.content_box(ci).y => break 'walk ci,
                    Kind::Block => {
                        p = ci;
                        continue 'walk;
                    }
                    // A flex row of one item a line: its lines broken as
                    // a block's children (the reference browser, measured).
                    Kind::Row if self.stacked(ci) => {
                        p = ci;
                        continue 'walk;
                    }
                    Kind::Table => return self.page_table(wk, ci, end),
                    Kind::Text => match self.line_across(wk, ci, end) {
                        // A line taller than the page from its top: it
                        // overflows, sliced at each page's end (the reference browser
                        // 150 continues monolithic overflow; measured).
                        Some((top, _)) if top <= self.vp.y => return Ok(Some(end)),
                        Some((_, true)) => break 'walk ci,
                        Some((top, false)) => return self.page_gap(top),
                        None if end >= self.content_box(ci).y + self.content_box(ci).h => {
                            return Err(())
                        }
                        None => return self.page_slice(wk, end),
                    },
                    // A block-level image is split across pages
                    // (the reference engine's image box when paginated; measured).
                    Kind::Image if self.nodes[p].kind == Kind::Block => {
                        return self.page_slice(wk, end)
                    }
                    _ => return Err(()),
                }
            }
            // Its children end above: the rest of its content box is empty.
            return self.page_slice(wk, end);
        };
        // A box that goes to the next page whole, with each box it is the
        // first content of (no break between a box's top and its first
        // child: CSS Fragmentation 3 §4.1, class A).
        let mut c = push;
        while c != 0 {
            let p = self.nodes[c].parent as usize;
            if self.flows_from(p) != c || p == 0 {
                break;
            }
            c = p;
        }
        let y = self.nodes[c].rect.y;
        if y >= end {
            return Ok(Some(y));
        }
        // Nothing before it on the page: a first line or a monolithic
        // box taller than the page overflows it, sliced at each page's
        // end (the reference browser continues monolithic overflow; measured).
        let p = &self.nodes[push];
        if y <= self.vp.y
            && (self.mono_of(push) || p.kind == Kind::Text && end > self.content_box(push).y)
        {
            return Ok(Some(end));
        }
        self.page_gap(y)
    }

    /// Whether node `i` is a monolithic box (`page_mono`).
    fn mono_of(&self, i: usize) -> bool {
        self.mono.iter().any(|&m| m as usize == i)
    }

    /// A page ending at the page area's end, `y`, slicing the boxes
    /// across it: not where a line or an image other than a block's is
    /// across it (one that overflows its box).
    fn page_slice(&self, wk: &Work, y: i32) -> Result<Option<i32>, ()> {
        for i in 0..self.len {
            let n = &self.nodes[i];
            if !n.hidden
                && n.rect.y < y
                && y < n.rect.y + n.rect.h
                && (n.kind == Kind::Image && self.nodes[n.parent as usize].kind != Kind::Block
                    || n.kind == Kind::Text && self.line_across(wk, i, y).is_some()
                    || self.mono_of(i))
            {
                return Err(());
            }
        }
        Ok(Some(y))
    }

    /// Node `p`'s first in-flow child, or `NONE`.
    fn flows_from(&self, p: usize) -> usize {
        let mut f = self.nodes[p].first;
        while f != NONE && !self.in_flow(f as usize) {
            f = self.nodes[f as usize].next;
        }
        f as usize
    }

    /// Whether node `p` holds an in-flow child.
    fn flows(&self, p: usize) -> bool {
        self.flows_from(p) != NONE as usize
    }

    /// A page ending at `y`, above the page area's end: the boxes broken
    /// there are drawn to the page's end; one with a height is refused.
    fn page_gap(&self, y: i32) -> Result<Option<i32>, ()> {
        if y <= self.vp.y {
            return Err(());
        }
        for i in 0..self.len {
            let n = &self.nodes[i];
            let x = self.ext_of(i);
            // Its height: a flex row's item's is its cross size.
            let h = if i > 0 && self.nodes[n.parent as usize].kind == Kind::Row {
                [x.cross, x.min_cross, x.max_cross]
            } else {
                [n.size, x.min_main, x.max_main]
            };
            if !n.hidden && n.rect.y < y && y < n.rect.y + n.rect.h && h != [Size::AUTO; 3] {
                return Err(());
            }
        }
        Ok(Some(y))
    }

    /// Whether flex row `p`'s in-flow items each fill a line of their
    /// own, edge to edge down its content box (no margins or gaps
    /// between them), as a block's children without margins do.
    fn stacked(&self, p: usize) -> bool {
        let mut y = self.content_box(p).y;
        let mut c = self.nodes[p].first;
        while c != NONE {
            let ci = c as usize;
            let r = self.nodes[ci].rect;
            c = self.nodes[ci].next;
            if self.in_flow(ci) {
                if r.y != y {
                    return false;
                }
                y += r.h;
            }
        }
        true
    }

    /// A page ending inside table `t`, at the area's end `y`, as the reference browser
    /// 150 prints it (measured): a row across it is split, each cell's
    /// content sliced there (`cut`); not in its spacing, borders or
    /// padding.
    fn page_table(&self, wk: &Work, t: usize, y: i32) -> Result<Option<i32>, ()> {
        let mut g = self.nodes[t].first;
        while g != NONE {
            let mut r = self.nodes[g as usize].first;
            while r != NONE {
                let ri = r as usize;
                let rr = self.nodes[ri].rect;
                r = self.nodes[ri].next;
                if rr.y < y && y < rr.y + rr.h {
                    let mut c = self.nodes[ri].first;
                    while c != NONE {
                        let ci = c as usize;
                        c = self.nodes[ci].next;
                        if !self.cut(wk, ci, y) {
                            return Err(());
                        }
                    }
                    return self.page_slice(wk, y);
                }
            }
            g = self.nodes[g as usize].next;
        }
        Err(())
    }

    /// Whether `y`, inside box `i`'s content box, slices its content as
    /// a page's window cuts it: in a box without in-flow children, or in
    /// empty space after them, or in a child of which that is true; not
    /// in a box's edges, at a margin between boxes or across a float.
    fn cut(&self, wk: &Work, mut i: usize, y: i32) -> bool {
        loop {
            let n = &self.nodes[i];
            let b = self.content_box(i);
            if !(b.y < y && y < b.y + b.h)
                || self.mono_of(i)
                || n.clip
                || n.scroll_key != 0
                || n.position != Position::Static
                || self.ext_of(i).xf != 0
            {
                return false;
            }
            match n.kind {
                Kind::Text => return self.line_across(wk, i, y).is_none(),
                Kind::Box => return true,
                Kind::Block => {}
                _ => return false,
            }
            // Its first child that ends below `y`.
            let mut c = n.first;
            while c != NONE {
                let ch = &self.nodes[c as usize];
                if !ch.hidden && ch.rect.y + ch.rect.h > y {
                    break;
                }
                c = ch.next;
            }
            if c == NONE {
                return true;
            }
            i = c as usize;
            let top = self.nodes[i].rect.y;
            if !self.in_flow(i) || top >= y {
                return self.in_flow(i) && top == y;
            }
        }
    }

    /// Where a page that `page_end` ended at `y` broke, to find it again
    /// in a layout at another width: the node whose border edge is at
    /// `y` (the outermost), or the box without in-flow children sliced
    /// there, and how far into it (fx). `None` where a line or anything
    /// else is broken there.
    pub fn page_mark(&self, y: i32) -> Option<(u16, i32)> {
        let mut sliced = None;
        for i in 1..self.len {
            let n = &self.nodes[i];
            if n.hidden || n.kind == Kind::Run || !self.in_flow(i) {
                continue;
            }
            let r = n.rect;
            if r.y == y && self.nodes[n.parent as usize].kind == Kind::Block {
                return Some((i as u16, 0));
            }
            if r.y < y && y < r.y + r.h {
                sliced = match n.kind {
                    Kind::Block | Kind::Box if !self.flows(i) => Some((i as u16, y - r.y)),
                    Kind::Block => sliced,
                    _ => return None,
                };
            }
        }
        sliced
    }

    /// The tree's y of node `i`'s border edge.
    pub fn node_y(&self, i: u16) -> i32 {
        self.nodes[i as usize].rect.y
    }

    /// The layout viewport as last laid out.
    pub fn viewport(&self) -> Rect {
        self.vp
    }

    pub fn clear(&mut self) {
        self.len = 0;
        self.order_len = 0;
        self.nexts = 0;
        self.nwins = 0;
        self.ngrads = 0;
        self.nxforms = 0;
        self.nshadows = 0;
        self.nclips = 0;
        #[cfg(feature = "snap")]
        {
            self.nsnaps = 0;
        }
        self.ndecors = 0;
        self.text_len = 0;
        self.overflowed = false;
        self.refused = false;
        if PAGED {
            self.page_fill = NONE;
            self.mono = [NONE; MAX_MONO];
        }
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn node(&self, id: u16) -> &Node {
        &self.nodes[id as usize]
    }

    /// First child of `id`, or `NONE`.
    pub fn first_child(&self, id: u16) -> u16 {
        self.nodes[id as usize].first
    }

    /// Parent of `id`, or `NONE`.
    pub fn parent_of(&self, id: u16) -> u16 {
        self.nodes[id as usize].parent
    }

    /// Next sibling of `id`, or `NONE`.
    pub fn next_sibling(&self, id: u16) -> u16 {
        self.nodes[id as usize].next
    }

    pub fn text_of(&self, n: &Node) -> &[u8] {
        &self.text[n.text_start as usize..(n.text_start + n.text_len) as usize]
    }

    /// Node `id`'s edges and limits.
    pub fn ext(&self, id: u16) -> &Ext {
        self.ext_of(id as usize)
    }

    /// Whether node `i`'s height is definite (CSS Sizing §2.1, Flexbox
    /// §9.8): the root's is when it has a height (a viewport unit is one);
    /// a fixed height is; a percentage is when its
    /// parent's is; a column's items (after flexing) and a stack's children
    /// are when their container's is; a row's stretched items are (Flexbox
    /// §9.8 rule 4: once its line's cross size is known); a grid
    /// cell's always is, as is an absolutely positioned box's against its
    /// containing block, or one with `top` and `bottom`. Content heights
    /// are not.
    pub fn definite_h(&self, i: usize) -> bool {
        let mut i = i;
        loop {
            if i >= self.len {
                return true;
            }
            if i == 0 {
                // `body`'s height: a percentage of `html`'s automatic one
                // behaves as `auto` (the compiler leaves it out).
                return self.nodes[0].size.fixed().is_some();
            }
            let n = &self.nodes[i];
            let x = self.ext_of(i);
            let p = n.parent as usize;
            if n.position.out_of_flow() {
                return x.cross != Size::AUTO
                    || (x.offset[0] != Size::AUTO && x.offset[2] != Size::AUTO);
            }
            let pk = self.nodes[p].kind;
            let own = if pk == Kind::Row { x.cross } else { n.size };
            if own.fixed().is_some() {
                return true;
            }
            match pk {
                Kind::Grid => return true,
                Kind::Column | Kind::Stack => i = p,
                Kind::Row if own == Size::AUTO && n.align == Align::Stretch => return true,
                Kind::Row if own.is_pct() => i = p,
                _ if own.is_pct() => i = p,
                _ => return false,
            }
        }
    }

    /// Node `i`'s edges and limits; none when it has none. Out of line:
    /// one copy rather than one per caller.
    #[inline(never)]
    fn ext_of(&self, i: usize) -> &Ext {
        // `NO_EXT` is past every entry.
        match self
            .nodes
            .get(i)
            .and_then(|n| self.exts.get(n.ext as usize))
        {
            Some(x) => x,
            None => &Ext::NONE,
        }
    }

    /// Give node `id` edges and limits. When the tree's are all taken the
    /// node keeps none and the tree is marked overflowed.
    /// The entry (1 + its index) of transform `m` about `origin`
    /// (`document::Effect`), added unless the tree has it already; 0 when
    /// the tree's are full (the tree is then overflowed).
    pub fn transform(&mut self, m: [i32; 10], origin: [Size; 2]) -> u8 {
        let t = (m, origin);
        if let Some(k) = self.xforms[..self.nxforms].iter().position(|h| *h == t) {
            return k as u8 + 1;
        }
        if self.nxforms >= self.xforms.len() {
            self.overflowed = true;
            return 0;
        }
        self.xforms[self.nxforms] = t;
        self.nxforms += 1;
        self.nxforms as u8
    }

    /// The entry (1 + its index) of shadow list `l` (unused entries
    /// `SHADOW0`), added unless the tree has it already; 0 when the tree's
    /// are full (the tree is then overflowed).
    pub fn shadow(&mut self, l: [Shadow; MAX_SHADOWS]) -> u8 {
        if let Some(k) = self.shadows[..self.nshadows].iter().position(|h| *h == l) {
            return k as u8 + 1;
        }
        if self.nshadows >= self.shadows.len() {
            self.overflowed = true;
            return 0;
        }
        self.shadows[self.nshadows] = l;
        self.nshadows += 1;
        self.nshadows as u8
    }

    /// The entry (1 + its index) of `clip-path` shape `c`, added unless the
    /// tree has it already; 0 when the tree's are full (the tree is then
    /// overflowed).
    pub fn clip_shape(&mut self, c: (u8, [Size; 5])) -> u8 {
        if let Some(k) = self.clips[..self.nclips].iter().position(|h| *h == c) {
            return k as u8 + 1;
        }
        if self.nclips >= self.clips.len() {
            self.overflowed = true;
            return 0;
        }
        self.clips[self.nclips] = c;
        self.nclips += 1;
        self.nclips as u8
    }

    /// Node `i`'s `clip-path` at ratio `k` as the operation that cuts to
    /// it: a polygon's path placed on the border box (a percentage axis
    /// scaled by its length, a px one by the ratio), else `clip_path`'s
    /// rounded rectangle.
    fn clip_op(&self, i: usize, k: i32) -> Op {
        let x = self.ext_of(i);
        let (kind, v) = *last_of(&self.clips, x.cp as usize);
        if kind & 15 != CP_PATH {
            let (rect, rx, ry) = self.clip_path(i, k);
            return Op::ClipShape { rect, rx, ry };
        }
        let b = self.clip_box(i, kind).scaled(k);
        let f = v[1].of(0).unwrap_or(0);
        // A percentage axis is in 1/16,384 of the box: its length x 4.
        let unit = |pct: i32, len: i32| {
            if f & pct != 0 {
                len << 2
            } else {
                k << 13
            }
        };
        Op::ClipPath {
            shape: v[0].of(0).unwrap_or(0) as u16,
            evenodd: f & CPF_EVENODD != 0,
            m: [unit(CPF_X_PCT, b.w), 0, 0, unit(CPF_Y_PCT, b.h), b.x, b.y],
        }
    }

    /// Open node `i`'s `mask-image` (CSS Masking 1 §7) within `clip`: its
    /// layer drawn into a mask (by alpha, or luminance), then the group
    /// it masks, which its box and content draw in (closed by the caller).
    /// A raster or picture layer as a background's (`paint_layer`), with
    /// `mask-origin` and `-clip` the border box by default; a gradient
    /// over the border box.
    #[cfg(feature = "groups")]
    fn paint_mask(&self, list: &mut DrawList, i: usize, x: &Ext, clip: Rect, k: i32) {
        let n = &self.nodes[i];
        let g = last_of(&self.grads, x.mask as usize);
        let area = clip.intersect(self.vp.scaled(k).snapped());
        let lum = g.geo.kind & GK_LUMINANCE != 0;
        list.push(Op::Begin {
            kind: if lum { FX_MASK_LUM } else { FX_MASK },
            alpha: 255,
            rect: area,
            clip,
        });
        // A layer drawn from an image needs `raster` too.
        #[cfg(feature = "raster")]
        let image = g.geo.kind & 3 == GK_IMAGE;
        #[cfg(not(feature = "raster"))]
        let image = false;
        if image {
            #[cfg(feature = "raster")]
            paint_layer(list, g, (n.rect, self.vp), x, area, k, (n.pixelated, n.fg));
        } else {
            paint_gradient(list, g, n.rect, &Ext::NONE, area, k);
        }
        list.push(Op::End);
        list.push(Op::Begin {
            kind: FX_LAYER,
            alpha: 255,
            rect: area,
            clip,
        });
    }

    /// Node `i`'s `clip-path` reference box: without `groups` the border
    /// box (the compiler refuses another).
    #[cfg(not(feature = "groups"))]
    fn clip_box(&self, i: usize, _: u8) -> Rect {
        self.nodes[i].rect
    }

    /// Node `i`'s `clip-path` reference box (`CPB_*` in `kind`).
    #[cfg(feature = "groups")]
    fn clip_box(&self, i: usize, kind: u8) -> Rect {
        let x = self.ext_of(i);
        let m = x.margin;
        let e = match kind & CPB_MARGIN {
            CPB_PADDING => x.border,
            CPB_CONTENT => x.inner(),
            CPB_MARGIN => [-m[0], -m[1], -m[2], -m[3]],
            _ => [0; 4],
        };
        self.nodes[i].rect.inset4(e)
    }

    /// Node `i`'s `clip-path` in device fx at ratio `k`: the rectangle it
    /// cuts to and its corners' radii across and down (`Op::ClipShape`).
    fn clip_path(&self, i: usize, k: i32) -> (Rect, i32, i32) {
        let x = self.ext_of(i);
        let (kind, v) = *last_of(&self.clips, x.cp as usize);
        let b = self.clip_box(i, kind);
        let kind = kind & 15;
        let at = |s: Size, basis: i32| s.of(basis).unwrap_or(basis / 2);
        let (r, rx, ry) = if kind == CP_INSET {
            let t = v[0].of(b.h).unwrap_or(0);
            let rt = v[1].of(b.w).unwrap_or(0);
            let bt = v[2].of(b.h).unwrap_or(0);
            let l = v[3].of(b.w).unwrap_or(0);
            let round = v[4].of(b.w).unwrap_or(0);
            let r = Rect {
                x: b.x + l,
                y: b.y + t,
                w: (b.w - l - rt).max(0),
                h: (b.h - t - bt).max(0),
            };
            (r, round, round)
        } else {
            let (cx, cy) = (b.x + at(v[3], b.w), b.y + at(v[4], b.h));
            // Closest side, by default; a circle's percentage is of the
            // box's diagonal over root 2.
            let side = |c: i32, lo: i32, len: i32| (c - lo).min(lo + len - c).max(0);
            let (sx, sy) = (side(cx, b.x, b.w), side(cy, b.y, b.h));
            let (rx, ry) = if kind == CP_CIRCLE {
                let d =
                    gradient::isqrt((b.w as i64 * b.w as i64 + b.h as i64 * b.h as i64) / 2) as i32;
                let r = v[0].of(d).unwrap_or(sx.min(sy));
                (r, r)
            } else {
                (v[0].of(b.w).unwrap_or(sx), v[1].of(b.h).unwrap_or(sy))
            };
            (
                Rect {
                    x: cx - rx,
                    y: cy - ry,
                    w: 2 * rx,
                    h: 2 * ry,
                },
                rx,
                ry,
            )
        };
        (r.scaled(k), dev(rx, k), dev(ry, k))
    }

    /// Node `i`'s transform as a device matrix at ratio `k` (`Op::Transform`):
    /// `M` about its origin, `T(o) M T(-o)`, with its translation, its
    /// percentages of its border box resolved.
    fn device_matrix(&self, i: usize, k: i32) -> [i32; 6] {
        let x = self.ext_of(i);
        let (m, origin) = *last_of(&self.xforms, x.xf as usize);
        let r = self.nodes[i].rect;
        let (w, h) = (r.w as i64, r.h as i64);
        let share = |a: i32, b: i32| (a as i64 * w + b as i64 * h) >> 16;
        let e = m[4] as i64 + share(m[5], m[6]);
        let f = m[7] as i64 + share(m[8], m[9]);
        let ox = (r.x + origin[0].of(r.w).unwrap_or(r.w / 2)) as i64;
        let oy = (r.y + origin[1].of(r.h).unwrap_or(r.h / 2)) as i64;
        let dev = |v: i64| v * k as i64 / 8;
        let (ox, oy) = (dev(ox), dev(oy));
        let (a, b, c, d) = (m[0] as i64, m[1] as i64, m[2] as i64, m[3] as i64);
        let tx = ox - ((a * ox + c * oy + (1 << 15)) >> 16) + dev(e);
        let ty = oy - ((b * ox + d * oy + (1 << 15)) >> 16) + dev(f);
        let fit = |v: i64| v.max(i32::MIN as i64).min(i32::MAX as i64) as i32;
        [m[0], m[1], m[2], m[3], fit(tx), fit(ty)]
    }

    /// Node `i`'s outer `box-shadow`s (`Op::Shadow`), the last listed
    /// first, under its background. A shadow shows only outside the
    /// border box: where the box is not opaque the shadow is drawn in the
    /// four bands around it (the compiler admits rounded corners only on
    /// an opaque box, `check_shadowed`).
    ///
    /// With `inset`, its inset shadows instead (`Op::InsetShadow`), over
    /// the background and under the border, in the padding box (whose
    /// corners the compiler admits only all one radius, with no border).
    fn paint_shadows(
        &self,
        list: &mut DrawList,
        i: usize,
        x: &Ext,
        clip: Rect,
        k: i32,
        inset: bool,
    ) {
        let n = &self.nodes[i];
        let b = n.rect.scaled(k).snapped();
        let px = |v: i32| (snap(dev(v, k)) / FX).max(0).min(255) as u8;
        let radii = x.radius.map(px);
        let l = last_of(&self.shadows, x.sh as usize);
        let opaque =
            n.bg.3 == 255 && (0..4).all(|s| x.border[s] == 0 || x.border_color[s].3 == 255);
        let bands = if opaque {
            [clip, Rect::ZERO, Rect::ZERO, Rect::ZERO]
        } else {
            let (x0, y0, x1, y1) = (clip.x, clip.y, clip.x + clip.w, clip.y + clip.h);
            let (bx1, by1) = (b.x + b.w, b.y + b.h);
            [
                Rect {
                    x: x0,
                    y: y0,
                    w: clip.w,
                    h: b.y - y0,
                },
                Rect {
                    x: x0,
                    y: by1,
                    w: clip.w,
                    h: y1 - by1,
                },
                Rect {
                    x: x0,
                    y: b.y,
                    w: b.x - x0,
                    h: b.h,
                },
                Rect {
                    x: bx1,
                    y: b.y,
                    w: x1 - bx1,
                    h: b.h,
                },
            ]
        };
        let fx16 = |v: i32| v.max(i16::MIN as i32).min(i16::MAX as i32) as i16;
        for h in l.iter().rev() {
            if h.inset != inset || h.color[3] == 0 {
                continue;
            }
            let (dx, dy) = (dev(h.x, k), dev(h.y, k));
            let sigma = fx16(dev(h.blur, k) / 2);
            let spread = fx16(dev(h.spread, k));
            let color = Rgba(h.color[0], h.color[1], h.color[2], h.color[3]);
            if inset {
                // The padding box's corners: the border box's less the
                // borders beside each (CSS Backgrounds 3 §5.2).
                let side = |c: usize, s: usize| px(x.radius[c] - x.border[s]);
                list.push(Op::InsetShadow {
                    pad: n.rect.inset4(x.border).scaled(k).snapped(),
                    clip,
                    r: [
                        [side(0, 3), side(0, 0)],
                        [side(1, 1), side(1, 0)],
                        [side(2, 1), side(2, 2)],
                        [side(3, 3), side(3, 2)],
                    ],
                    dx: fx16(dx),
                    dy: fx16(dy),
                    sigma,
                    spread,
                    color,
                });
                continue;
            }
            let rect = Rect {
                x: b.x + dx,
                y: b.y + dy,
                ..b
            };
            for band in bands {
                let band = band.intersect(clip);
                if !band.is_empty() {
                    list.push(Op::Shadow {
                        rect,
                        clip: band,
                        radii,
                        sigma,
                        spread,
                        color,
                    });
                }
            }
        }
    }

    /// Whether node `i` is `a` or inside it.
    fn within(&self, mut i: usize, a: usize) -> bool {
        while i != a {
            match self.nodes[i].parent {
                NONE => return false,
                p => i = p as usize,
            }
        }
        true
    }

    /// Inside a transformed box clips are drawn through its matrix: what
    /// limits it from outside (its own `clip_rect`) is applied once,
    /// before the matrix (`Op::Begin`), so its descendants keep only clips
    /// of their own inside it.
    fn unclip_transformed(&mut self) {
        for i in 0..self.len {
            if self.ext_of(i).xf == 0 {
                continue;
            }
            let outer = self.nodes[i].clip_rect;
            let mut j = i + 1;
            while j < self.len && self.within(j, i) {
                if self.nodes[j].clip_rect == outer {
                    self.nodes[j].clip_rect = UNCLIPPED;
                }
                j += 1;
            }
        }
    }

    /// The entry (1 + its index) of a gradient of geometry `geo` through
    /// `stops`, added unless the tree has it already; 0 when the tree's
    /// gradients are full (the tree is then overflowed) or it has no stops.
    pub fn gradient(&mut self, geo: Grad, stops: &[Stop]) -> u8 {
        if stops.is_empty() {
            return 0;
        }
        let mut g = Gradient::NONE;
        g.geo = geo;
        g.n = stops.len().min(MAX_STOPS) as u8;
        g.stops[..g.n as usize].copy_from_slice(&stops[..g.n as usize]);
        if let Some(k) = self.grads[..self.ngrads].iter().position(|h| *h == g) {
            return k as u8 + 1;
        }
        if self.ngrads >= self.grads.len() {
            self.overflowed = true;
            return 0;
        }
        self.grads[self.ngrads] = g;
        self.ngrads += 1;
        self.ngrads as u8
    }

    /// Add decoration line `d` to `x`'s (`Ext::decor`), the line kept in
    /// the tree's once; the tree is overflowed when they are full.
    pub fn decoration(&mut self, x: &mut Ext, d: &Decor) {
        let k = match self.decors[..self.ndecors].iter().position(|h| h == d) {
            Some(k) => k,
            None if self.ndecors < MAX_DECORS => {
                self.decors[self.ndecors] = *d;
                self.ndecors += 1;
                self.ndecors - 1
            }
            None => {
                self.overflowed = true;
                return;
            }
        };
        match x.decor.iter_mut().find(|s| **s == 0) {
            Some(s) => *s = k as u8 + 1,
            None => self.overflowed = true,
        }
    }

    pub fn set_ext(&mut self, id: u16, e: &Ext) {
        if id as usize >= self.len || e.is_none() {
            return;
        }
        if self.nexts >= self.exts.len() {
            self.overflowed = true;
            return;
        }
        self.exts[self.nexts] = *e;
        self.nodes[id as usize].ext = self.nexts as u16;
        self.nexts += 1;
    }

    /// Add `node` as the last child of `parent`, or as the root when
    /// `parent` is `NONE`. Returns its id, or `NONE` when the tree is full;
    /// children added to `NONE` after that become further roots, which are
    /// never laid out, so a truncated tree loses whole subtrees.
    pub fn add(&mut self, parent: u16, node: Node) -> u16 {
        if self.len >= self.nodes.len() || (parent == NONE && self.len > 0) {
            self.overflowed = true;
            return NONE;
        }
        let id = self.len as u16;
        let mut node = node;
        node.parent = parent;
        node.first = NONE;
        node.last = NONE;
        node.next = NONE;
        node.win = NO_WINDOW;
        node.ext = NO_EXT;
        self.nodes[self.len] = node;
        self.len += 1;
        if parent != NONE {
            let p = &mut self.nodes[parent as usize];
            let before = core::mem::replace(&mut p.last, id);
            if before == NONE {
                p.first = id;
            } else {
                self.nodes[before as usize].next = id;
            }
        }
        id
    }

    /// Make node `id` a windowed list's container holding items
    /// `first..` of `total` (see `Win`). A list past `MAX_SCROLLS`
    /// windowed ones is laid out as it is.
    pub fn set_window(&mut self, id: u16, list: u32, first: i32, total: i32) {
        if id as usize >= self.len || self.nwins >= MAX_SCROLLS {
            return;
        }
        self.wins[self.nwins] = Win {
            node: id,
            list,
            first,
            total,
            want_first: 0,
            want_count: 0,
            pitch: 0,
            cols: 1,
            view: 0,
            across: false,
        };
        self.nodes[id as usize].win = self.nwins as u8;
        self.nwins += 1;
    }

    fn win(&self, i: usize) -> Option<Win> {
        let w = self.nodes[i].win;
        if w == NO_WINDOW {
            None
        } else {
            Some(self.wins[w as usize])
        }
    }

    /// Take the windows the laid-out tree wants into `w`. A window moves
    /// only when the items in view are not all in it; returns whether one
    /// moved, so the tree must be built again.
    /// Each shown window's list, total, and the items it wants in view
    /// (after layout): `(list, total, first, count)`.
    pub fn windows_in_view(&self, mut f: impl FnMut(u32, usize, usize, usize)) {
        for win in &self.wins[..self.nwins] {
            let n = &self.nodes[win.node as usize];
            if n.hidden || n.scroll_key == 0 {
                continue;
            }
            let total = win.total.max(0) as usize;
            let first = (win.want_first.max(0) as usize).min(total);
            let count = (win.want_count.max(0) as usize).min(total - first);
            f(win.list, total, first, count);
        }
    }

    pub fn want_windows(&self, w: &mut Windows) -> bool {
        let mut moved = false;
        for win in &self.wins[..self.nwins] {
            let n = &self.nodes[win.node as usize];
            if n.hidden || n.scroll_key == 0 {
                continue;
            }
            if win.pitch > 0 {
                w.measure(
                    n.scroll_key,
                    win.pitch,
                    win.cols,
                    win.view,
                    win.total,
                    win.across,
                );
            }
            let have_end = win.first + self.child_count(n);
            let want_end = win.want_first + win.want_count;
            if win.want_first < win.first || want_end > have_end {
                w.set(n.scroll_key, win.want_first, win.want_count);
                moved = true;
            }
        }
        moved
    }

    /// Add a line of text in `color` that fits its parent's main axis.
    pub fn text(&mut self, parent: u16, s: &[u8], color: Rgba) -> u16 {
        let mut n = Node::of(Kind::Text);
        n.fg = color;
        self.text_node(parent, n, s)
    }

    /// Add a node with text, configured by the caller: a `Text` block, or
    /// a `Run` inside one. `s` is UTF-8, stored as it is.
    pub fn text_node(&mut self, parent: u16, node: Node, s: &[u8]) -> u16 {
        if parent == NONE {
            self.overflowed = true;
            return NONE;
        }
        let start = self.text_len;
        let mut len = s.len().min(self.text.len() - start);
        // Never split a character.
        while len < s.len() && len > 0 && s[len] & 0xC0 == 0x80 {
            len -= 1;
        }
        if len < s.len() {
            self.overflowed = true;
        }
        super::draw::fixed::put(&mut self.text, start, super::draw::fixed::at(s, ..len));
        let mut n = node;
        if n.kind != Kind::Run {
            n.kind = Kind::Text;
        }
        n.text_start = start as u16;
        n.text_len = len as u16;
        let id = self.add(parent, n);
        if id != NONE {
            self.text_len += len;
        }
        id
    }

    /// The last `levels` of the `len` bytes text node `id` was given are
    /// its bidi levels (`document::N_LEVELS`), not text: they stay after
    /// its text for `shape_text`. Unless the text was cut short.
    pub fn text_levels(&mut self, id: u16, len: usize, levels: usize) {
        if let Some(n) = self.nodes.get_mut(id as usize) {
            if levels > 0 && levels <= len && n.text_len as usize == len {
                n.text_len -= levels as u16;
                n.dir |= DIR_LEVELS;
            }
        }
    }

    fn seps(&self, v: u16) {
        for c in &self.sep {
            c.set(v);
        }
    }

    /// Lay out the tree rooted at node 0 into the layout viewport `bounds`,
    /// the viewport and scroll containers at the offsets `scrolls` holds for
    /// them. An offset past what its content now allows (the content
    /// shrank, or a wheel ran past its end) is clamped, which takes a
    /// second pass. What `wk` held before does not matter.
    pub fn layout(&mut self, wk: &mut Work, bounds: Rect, scrolls: &Scrolls) {
        let wk = &*wk;
        if self.len == 0 {
            return;
        }
        self.seps(NONE);
        #[cfg(feature = "float_wrap")]
        for c in &self.wraps {
            c.node.set(NONE);
        }
        for m in &wk.memo[..self.len] {
            m.reset();
        }
        wk.asked.reset();
        self.measure(wk);
        self.vp = bounds;
        // Placed again when a block is found to have clearance whose
        // margin collapsed with its parent's (as the reference browser reflows).
        self.seps(ARMED);
        let mut clamped = self.place(wk, bounds, scrolls);
        let found = self.sep[0].get() != ARMED;
        for c in &self.sep {
            if c.get() == ARMED {
                c.set(NONE);
            }
        }
        if found {
            for m in &wk.memo[..self.len] {
                m.forget();
            }
            clamped = self.place(wk, bounds, scrolls);
        }
        if clamped {
            let mut s = *scrolls;
            self.applied(&mut s);
            self.place(wk, bounds, &s);
        }
        // Snapping containers to their snap positions (`snap.rs`).
        #[cfg(feature = "snap")]
        if self.snap_all(scrolls.intent) {
            let mut s = *scrolls;
            self.applied(&mut s);
            self.place(wk, bounds, &s);
        }
        if PAGED && self.page_fill != NONE {
            self.fill_page();
        }
        self.unclip_transformed();
        self.stack_order();
    }

    /// Place every node at the offsets `s` holds; returns whether one was
    /// past its end (and is now clamped in the tree, not yet applied).
    fn place(&mut self, wk: &Work, bounds: Rect, s: &Scrolls) -> bool {
        // The root (`body`) in the initial containing block, the viewport:
        // inset by its margins across, or as wide as it says (centred by
        // `auto` margins), and as tall as it says or as its content; moved
        // down by its top margin (a block root's collapses with its first
        // children's), and up and left by the viewport's scroll.
        // `html`'s margins (`vp_inset`) hold it in from the viewport, and
        // never collapse with its own.
        let [it, ir, _, il] = self.vp_inset;
        let bounds = Rect {
            x: bounds.x + il,
            y: bounds.y + it,
            w: bounds.w - il - ir,
            h: bounds.h,
        };
        let x = self.ext_of(0);
        let m = x.margin;
        let top = if self.nodes[0].kind == Kind::Block {
            self.top_margins(0).value()
        } else {
            m[0]
        };
        // A page after the first truncates the margins at its top, the
        // root's and those collapsing through it (as the reference browser prints).
        let top = if PAGED && self.page_cut[0] { 0 } else { top };
        let (bw, bh) = self.box_extra(0);
        let avail = (bounds.w - m[1] - m[3]).max(0);
        let across = |v: Size| v.of(bounds.w).map(|v| bw.of(v));
        let w = across(x.cross)
            .unwrap_or(avail)
            .min(across(x.max_cross).unwrap_or(i32::MAX))
            .max(across(x.min_cross).unwrap_or(0));
        let free = (avail - w).max(0);
        let left = match (x.margin_auto & 8 != 0, x.margin_auto & 2 != 0) {
            (true, true) => free / 2,
            (true, false) => free,
            _ => 0,
        };
        let h = match self.nodes[0].size.fixed() {
            Some(v) => bh.of(v),
            None => self.height_at(wk, 0, w),
        };
        let h = h
            .min(x.max_main.fixed().map_or(i32::MAX, |v| bh.of(v)))
            .max(x.min_main.fixed().map_or(0, |v| bh.of(v)));
        let (ox, oy) = s.get_xy(ROOT_SCROLL);
        // The viewport's direction is the root's (`body`'s; CSS Writing
        // Modes 3 §8): right to left, its offsets across are negative
        // (`scroll_ends`), as the reference browser's `scrollX`.
        self.vp_x = if self.nodes[0].dir & DIR_RTL != 0 {
            ox.min(0)
        } else {
            ox.max(0)
        };
        self.vp_y = oy.max(0);
        let root = &mut self.nodes[0];
        root.rect = Rect {
            x: bounds.x + m[3] + left - self.vp_x,
            y: bounds.y + top - self.vp_y - if PAGED { self.page_y } else { 0 },
            w,
            h,
        };
        let Rect { x, y, w, h } = self.vp;
        root.clip_rect = Rect { x, y, w, h };
        for i in 0..self.len {
            let n = &self.nodes[i];
            let ext = n.ext;
            if n.hidden {
                self.hide_children(i);
                continue;
            }
            if i > 0 {
                match n.position {
                    Position::Relative => self.offset_relative(i),
                    Position::Sticky => self.stick(i),
                    _ => {}
                }
                if ext != NO_EXT {
                    self.translate_and_clip(i);
                }
            }
            // Again while a size it asks for was not known (`sizes.rs`).
            let extent = loop {
                let v = self.place_in(wk, i);
                if self.settled(wk) {
                    break v;
                }
            };
            #[cfg(feature = "bidi_layout")]
            if self.nodes[i].dir & DIR_RTL != 0 {
                self.mirror(i);
            }
            self.place_absolute(wk, i);
            let n = &mut self.nodes[i];
            let win = n.win;
            if n.scroll_key != 0 {
                // The flow's extent, until `scroll_ends` makes it the
                // largest offset.
                n.scroll_max = extent;
                self.scroll_children(i, s);
            }
            if win != NO_WINDOW {
                self.want_window(i);
            }
        }
        self.scroll_ends()
    }

    /// Place what node `i` holds in its flow: how far it goes along the
    /// container's axis.
    fn place_in(&mut self, wk: &Work, i: usize) -> i32 {
        match self.nodes[i].kind {
            Kind::Column | Kind::Row => return self.place_axis(wk, i),
            Kind::Block => return self.place_block(wk, i),
            Kind::Grid => return self.place_grid(i),
            Kind::Table => return self.place_table(wk, i),
            Kind::Stack => self.place_stack(i),
            Kind::Text => self.place_runs(wk, i),
            Kind::Box | Kind::Image | Kind::Run | Kind::RowGroup | Kind::TableRow => {}
        }
        0
    }

    /// Each scroll container's and the viewport's largest offsets, from
    /// their scrollable overflow (CSS Overflow 3 §2.2): their flow with
    /// their end padding, and the border boxes of what they contain and do
    /// not clip; for the viewport, the root's margin box. Offsets past them
    /// are clamped; returns whether one was.
    fn scroll_ends(&mut self) -> bool {
        let mut clamped = false;
        for i in 0..self.len {
            let n = self.nodes[i];
            if n.hidden || n.scroll_key == 0 {
                continue;
            }
            let port = self.padding_box(i);
            let content = self.content_box(i);
            let pad = self.ext_of(i).pad;
            let (l, r, b) = self.overflow_in(i);
            // In the container's own coordinates, before its scroll.
            let mut right = r.saturating_add(n.scroll_x).max(port.x + port.w);
            let mut bottom = b.saturating_add(n.scroll).max(port.y + port.h);
            if n.kind == Kind::Row {
                right = right.max(content.x + n.scroll_max + pad[1]);
            } else {
                bottom = bottom.max(content.y + n.scroll_max + pad[2]);
            }
            let my = (bottom - (port.y + port.h)).max(0);
            #[allow(
                unused_mut,
                reason = "no right-to-left scroll containers without `bidi_layout`"
            )]
            let mut mx = (right - (port.x + port.w)).max(0);
            // Right to left, the origin is at the right: what overflows to
            // the left is reached by negative offsets (the reference browser's
            // `scrollLeft`), down to `-mx`, held as a negative largest.
            #[cfg(feature = "bidi_layout")]
            if n.dir & DIR_RTL != 0 {
                let mut left = l.saturating_add(n.scroll_x).min(port.x);
                if n.kind == Kind::Row {
                    left = left.min(content.x + content.w - n.scroll_max - pad[3]);
                }
                mx = left - port.x;
            }
            #[cfg(not(feature = "bidi_layout"))]
            let _ = l;
            let nn = &mut self.nodes[i];
            nn.scroll_max = my;
            nn.scroll_max_x = mx;
            let x = span(nn.scroll_x, mx);
            if nn.scroll > my || nn.scroll_x != x {
                nn.scroll = nn.scroll.min(my);
                nn.scroll_x = x;
                clamped = true;
            }
        }
        // The viewport: the root's border box with its bottom margin (which
        // `html` holds) and `html`'s padding and border below, and what
        // overflows it unless the root clips.
        let root = self.nodes[0].rect;
        let below = if self.nodes[0].kind == Kind::Block {
            self.bottom_margins(0).value()
        } else {
            self.ext_of(0).margin[2]
        };
        // A page's end truncates the margins there (as the reference browser prints).
        let below = if PAGED && self.page_cut[1] { 0 } else { below };
        let (l, r, b) = if self.nodes[0].clip {
            (i32::MAX, i32::MIN, i32::MIN)
        } else {
            self.overflow_in(0)
        };
        // `html`'s padding and border below (else refused).
        #[cfg(feature = "root_edges")]
        let below = below + self.vp_inset[2];
        let bottom = (root.y + root.h + below).max(b).saturating_add(self.vp_y);
        let right = (root.x + root.w).max(r).saturating_add(self.vp_x);
        let vp = self.vp;
        self.vp_max_y = (bottom - (vp.y + vp.h)).max(0);
        // Right to left (`place`), what overflows to the left, held as a
        // negative largest; what overflows to the right is not reached.
        self.vp_max_x = if self.nodes[0].dir & DIR_RTL != 0 {
            (root.x.min(l).saturating_add(self.vp_x) - vp.x).min(0)
        } else {
            (right - (vp.x + vp.w)).max(0)
        };
        let x = span(self.vp_x, self.vp_max_x);
        if self.vp_y > self.vp_max_y || self.vp_x != x {
            self.vp_y = self.vp_y.min(self.vp_max_y);
            self.vp_x = x;
            clamped = true;
        }
        clamped
    }

    /// The offsets the tree holds, after `scroll_ends`, into `s`.
    fn applied(&self, s: &mut Scrolls) {
        s.set_xy(ROOT_SCROLL, self.vp_x, self.vp_y);
        for n in &self.nodes[..self.len] {
            if n.scroll_key != 0 && !n.hidden {
                s.set_xy(n.scroll_key, n.scroll_x, n.scroll);
            }
        }
    }

    /// The left, right and bottom edges of the border boxes inside node
    /// `i` that overflow into it: not hidden, not fixed, not inside a box
    /// that clips (whose own box counts), and, for an absolutely positioned
    /// one, with its containing block inside `i` (or `i` itself, when
    /// positioned). `i32::MAX` and `i32::MIN` when there are none.
    fn overflow_in(&self, i: usize) -> (i32, i32, i32) {
        let end = self.subtree_end(i);
        let (mut l, mut r, mut b) = (i32::MAX, i32::MIN, i32::MIN);
        let mut j = i + 1;
        while j < end {
            let n = &self.nodes[j];
            if n.hidden || n.position == Position::Fixed || !self.contained(j, i) {
                j = self.subtree_end(j);
                continue;
            }
            l = l.min(n.rect.x);
            r = r.max(n.rect.x + n.rect.w);
            b = b.max(n.rect.y + n.rect.h);
            j = if n.clip || n.scroll_key != 0 {
                self.subtree_end(j)
            } else {
                j + 1
            };
        }
        (l, r, b)
    }

    /// Whether node `j`, inside node `i`, has its containing block in `i`'s
    /// subtree: always, unless it is absolutely positioned and its nearest
    /// positioned ancestor is above `i` (the root always contains).
    fn contained(&self, j: usize, i: usize) -> bool {
        if i == 0 || self.nodes[j].position != Position::Absolute {
            return true;
        }
        let mut a = self.nodes[j].parent as usize;
        while a > i && self.nodes[a].position == Position::Static {
            a = self.nodes[a].parent as usize;
        }
        a > i || (a == i && self.nodes[i].position != Position::Static)
    }

    /// Keep a sticky node inside its scrollport (its nearest scroll
    /// container's padding box, or the viewport) by its offsets, as far as
    /// its margin box stays in its parent's content box (CSS Positioned
    /// Layout 3 §3.4). Its children are placed after it, so they follow.
    fn stick(&mut self, i: usize) {
        let x = self.ext_of(i);
        let mut port = self.vp;
        let mut a = self.nodes[i].parent;
        while a != NONE {
            // A scroll container, scrolled or not (`overflow: hidden`).
            let n = &self.nodes[a as usize];
            if n.scroll_key != 0 || n.clip && !n.clip_only {
                port = self.padding_box(a as usize);
                break;
            }
            a = self.nodes[a as usize].parent;
        }
        let cb = self.content_box(self.nodes[i].parent as usize);
        let r = self.nodes[i].rect;
        let (o, m) = (x.offset, x.margin);
        // One axis: the start inset pulls the box forward to the port's
        // start, no further than its parent's end allows; else the end
        // inset pushes it back from the port's end, no further than its
        // parent's start.
        let shift = |start: Option<i32>,
                     end: Option<i32>,
                     at: i32,
                     len: i32,
                     p0: i32,
                     plen: i32,
                     c0: i32,
                     clen: i32,
                     ms: i32,
                     me: i32| {
            if let Some(t) = start {
                let want = p0 + t;
                if at < want {
                    return (want - at).min(c0 + clen - me - (at + len)).max(0);
                }
            }
            if let Some(e) = end {
                let want = p0 + plen - e;
                if at + len > want {
                    return -(at + len - want).min(at - ms - c0).max(0);
                }
            }
            0
        };
        let dy = shift(
            o[0].of(port.h),
            o[2].of(port.h),
            r.y,
            r.h,
            port.y,
            port.h,
            cb.y,
            cb.h,
            m[0],
            m[2],
        );
        let dx = shift(
            o[3].of(port.w),
            o[1].of(port.w),
            r.x,
            r.w,
            port.x,
            port.w,
            cb.x,
            cb.w,
            m[3],
            m[1],
        );
        self.nodes[i].rect.x += dx;
        self.nodes[i].rect.y += dy;
    }

    /// Whether node `i` takes part in its parent's flow.
    fn in_flow(&self, i: usize) -> bool {
        let n = &self.nodes[i];
        !n.hidden && !n.position.out_of_flow() && !self.floats(i)
    }

    /// Whether node `i` floats (in a block: the compiler sets it nowhere
    /// else).
    pub(super) fn floats(&self, i: usize) -> bool {
        self.ext_of(i).float != 0
    }

    /// Shift a relatively positioned node from where the flow put it:
    /// `left` over `right`, `top` over `bottom`, percentages of its
    /// parent's content box (on the vertical axis, of a definite height
    /// only: else `auto`).
    fn offset_relative(&mut self, i: usize) {
        let x = self.ext_of(i);
        let p = self.nodes[i].parent;
        let cb = if p == NONE {
            self.nodes[0].rect
        } else {
            self.content_box(p as usize)
        };
        let o = x.offset;
        let dx = match (o[3].of(cb.w), o[1].of(cb.w)) {
            (Some(l), _) => l,
            (None, Some(r)) => -r,
            _ => 0,
        };
        let def = p == NONE || self.definite_h(p as usize);
        #[allow(unused_mut, reason = "no tables without `tables`")]
        let mut h = cb.h;
        // A table or row grows past its height: the height it was given.
        #[cfg(feature = "tables")]
        if p != NONE && matches!(self.nodes[p as usize].kind, Kind::Table | Kind::TableRow) {
            if let Some(v) = self.nodes[p as usize].size.fixed() {
                h = h.min(v);
            }
        }
        let dy = match (o[0].of_if(h, def), o[2].of_if(h, def)) {
            (Some(t), _) => t,
            (None, Some(b)) => -b,
            _ => 0,
        };
        self.nodes[i].rect.x += dx;
        self.nodes[i].rect.y += dy;
    }

    /// Move node `i` by its `transform`'s translation (percentages of its
    /// own border box), as a relative offset moves it: what it holds is
    /// placed from there, and it is painted and hit there. Then limit what
    /// it and its descendants paint to its `clip: rect()`, which moves with
    /// it: each side's offset from its border box's top or left edge, an
    /// `auto` side that edge.
    fn translate_and_clip(&mut self, i: usize) {
        let n = &mut self.nodes[i];
        let x = &self.exts[n.ext as usize];
        let r = &mut n.rect;
        r.x += x.translate[0].of(r.w).unwrap_or(0);
        r.y += x.translate[1].of(r.h).unwrap_or(0);
        if x.clip & super::document::CLIP_ON != 0 {
            let side = |k: usize, auto: i32| {
                if x.clip & (1 << k) != 0 {
                    x.clip_v[k]
                } else {
                    auto
                }
            };
            let (t, rt, b, l) = (side(0, 0), side(1, r.w), side(2, r.h), side(3, 0));
            let c = Rect {
                x: r.x + l,
                y: r.y + t,
                w: (rt - l).max(0),
                h: (b - t).max(0),
            };
            n.clip_rect = n.clip_rect.intersect(c);
        }
    }

    /// How far the `transform` translations of node `i` and its ancestors
    /// move it, fx (`translate_and_clip`).
    fn translated(&self, i: usize) -> (i32, i32) {
        let (mut tx, mut ty) = (0, 0);
        let mut a = i as u16;
        while a != NONE {
            let n = &self.nodes[a as usize];
            if n.ext != NO_EXT {
                let x = &self.exts[n.ext as usize];
                tx += x.translate[0].of(n.rect.w).unwrap_or(0);
                ty += x.translate[1].of(n.rect.h).unwrap_or(0);
            }
            a = n.parent;
        }
        (tx, ty)
    }

    /// Whether node `i` is hit where it is painted: its `pointer-events`,
    /// else its nearest ancestor's that sets one, else `auto`.
    fn hit_testable(&self, i: usize) -> bool {
        let mut a = i as u16;
        while a != NONE {
            match self.nodes[a as usize].pe {
                PE_NONE => return false,
                PE_AUTO => return true,
                _ => a = self.nodes[a as usize].parent,
            }
        }
        true
    }

    /// Place node `i`'s absolutely positioned and fixed children against
    /// their containing block: for an absolutely positioned one, the
    /// padding box of the nearest positioned ancestor, from `i` up, or the
    /// initial containing block (the viewport's size at the document's
    /// origin, so it scrolls with it); for a fixed one, the layout viewport
    /// itself, which clips it and does not scroll. With both offsets on an
    /// axis and no size, the size is what they leave; otherwise its own,
    /// else its content's. Without either offset it stays at `i`'s content
    /// box's start, as CSS's static position would put a first child (a
    /// fixed one where it is with the viewport unscrolled).
    /// `direction: rtl` on a flex, grid, stack or table container: its
    /// in-flow items, placed left to right, mirrored across its content
    /// box with their margins; a table's cells across the table's.
    #[cfg(feature = "bidi_layout")]
    fn mirror(&mut self, i: usize) {
        let table = self.nodes[i].kind == Kind::Table;
        if !table
            && !matches!(
                self.nodes[i].kind,
                Kind::Row | Kind::Column | Kind::Grid | Kind::Stack
            )
        {
            return;
        }
        let b = self.content_box(i);
        let mut c = self.nodes[i].first;
        while c != NONE {
            let ci = c as usize;
            c = self.nodes[ci].next;
            let n = &self.nodes[ci];
            if n.hidden || n.position.out_of_flow() {
                continue;
            }
            if table && matches!(n.kind, Kind::RowGroup | Kind::TableRow) {
                // Rows span the table: their cells are what moves.
                let mut r = n.first;
                while r != NONE {
                    let ri = r as usize;
                    r = self.nodes[ri].next;
                    if self.nodes[ri].kind == Kind::TableRow {
                        let mut k = self.nodes[ri].first;
                        while k != NONE {
                            let ki = k as usize;
                            k = self.nodes[ki].next;
                            self.flip_x(ki, b);
                        }
                    } else {
                        self.flip_x(ri, b);
                    }
                }
                continue;
            }
            self.flip_x(ci, b);
        }
    }

    /// Node `c`'s margin box reflected across `b`'s vertical centre line.
    #[cfg(feature = "bidi_layout")]
    fn flip_x(&mut self, c: usize, b: Rect) {
        let m = self.ext_of(c).margin;
        let r = &mut self.nodes[c].rect;
        r.x = 2 * b.x + b.w - r.x - r.w - m[1] + m[3];
    }

    fn place_absolute(&mut self, wk: &Work, i: usize) {
        let mut c = self.nodes[i].first;
        while c != NONE {
            let ci = c as usize;
            c = self.nodes[ci].next;
            if self.nodes[ci].hidden || !self.nodes[ci].position.out_of_flow() {
                continue;
            }
            let fixed = self.nodes[ci].position == Position::Fixed;
            let mut a = i;
            while a != 0 && self.nodes[a].position == Position::Static {
                a = self.nodes[a].parent as usize;
            }
            let vp = self.vp;
            let cb = if fixed {
                vp
            } else if a == 0 && self.nodes[0].position == Position::Static {
                Rect {
                    x: vp.x - self.vp_x,
                    y: vp.y - self.vp_y,
                    ..vp
                }
            } else {
                self.padding_box(a)
            };
            // The static position: as the sole item of a flex parent's
            // content box, aligned on its cross axis by `align-self` and
            // along it by `justify-content`; in a grid, its padding box.
            let pk = self.nodes[i].kind;
            let along = {
                let p = &self.nodes[i];
                match p.justify {
                    JC_CENTER | JC_AROUND | JC_EVENLY => Align::Center,
                    j if (j == JC_END) != (p.flow & FLOW_REVERSE != 0) => Align::End,
                    _ => Align::Start,
                }
            };
            let mut start = if matches!(pk, Kind::Grid | Kind::Stack) {
                self.padding_box(i)
            } else {
                self.content_box(i)
            };
            // In a block, below the flow before it (`block_flow`); an
            // inline-level box where an empty line would start: its left
            // there, its right in a right-to-left block, whose block-level
            // boxes' static positions are at its right too (CSS 2.1
            // §10.3.7).
            let rtl = pk == Kind::Block && self.nodes[i].dir & DIR_RTL != 0;
            if pk == Kind::Block {
                let (x, y) = (self.nodes[ci].rect.x, self.nodes[ci].rect.y);
                start.h -= y - start.y;
                start.y = y;
                if self.nodes[ci].static_inline && rtl {
                    start.w = x - start.x;
                } else if self.nodes[ci].static_inline {
                    start.w -= x - start.x;
                    start.x = x;
                }
            }
            if fixed {
                start.x += self.vp_x;
                start.y += self.vp_y;
            }
            let n = self.nodes[ci];
            let x = self.ext_of(ci);
            let m = x.margin;
            let (bw, bh) = self.box_extra(ci);
            // A replaced box keeps its natural size between two offsets
            // (CSS 2.1 §10.3.8, §10.6.5): auto margins centre it.
            let img = n.kind == Kind::Image && n.nat_w > 0;
            let (l, r) = (x.offset[3].of(cb.w), x.offset[1].of(cb.w));
            // Shrink-to-fit (§10.3.7): no wider than what its offset or
            // static position and its margins leave of the block.
            let room = match (l, r) {
                (Some(s), _) | (None, Some(s)) => cb.w - s,
                _ if rtl => start.x + start.w - cb.x,
                _ => cb.x + cb.w - start.x,
            };
            let (w, left) = abs_axis(
                l,
                r,
                n.size.of(cb.w).map(|v| bw.of(v)).or(img.then_some(n.nat_w)),
                x.min_main.of(cb.w).map(|v| bw.of(v)),
                x.max_main.of(cb.w).map(|v| bw.of(v)),
                n.nat_w.min((room - m[3] - m[1]).max(self.least_w(wk, ci))),
                cb.x,
                cb.w,
                (
                    start.x,
                    start.w,
                    match pk {
                        Kind::Column => n.align,
                        _ if rtl => Align::End,
                        _ => along,
                    },
                ),
                m[3],
                m[1],
                (x.margin_auto & 8 != 0, x.margin_auto & 2 != 0),
                self.nodes[a].dir & DIR_RTL != 0,
                false,
            );
            let nat_h = self.height_at(wk, ci, w);
            let (h, top) = abs_axis(
                x.offset[0].of(cb.h),
                x.offset[2].of(cb.h),
                // An intrinsic size keyword (`Size::CONTENT`): the
                // content's height, not stretched (`sizing.rs`).
                x.cross
                    .of(cb.h)
                    .map(|v| bh.of(v))
                    .or((img || x.cross == Size::CONTENT).then_some(nat_h)),
                x.min_cross
                    .of(cb.h)
                    .map(|v| bh.of(v))
                    .or((x.min_cross == Size::CONTENT).then_some(nat_h)),
                x.max_cross
                    .of(cb.h)
                    .map(|v| bh.of(v))
                    .or((x.max_cross == Size::CONTENT).then_some(nat_h)),
                nat_h,
                cb.y,
                cb.h,
                (
                    start.y,
                    start.h,
                    if pk == Kind::Column { along } else { n.align },
                ),
                m[0],
                m[2],
                (x.margin_auto & 1 != 0, x.margin_auto & 4 != 0),
                false,
                true,
            );
            let clip = if fixed { vp } else { self.child_clip(a) };
            self.set_child(
                ci,
                Rect {
                    x: left,
                    y: top,
                    w,
                    h,
                },
                clip,
            );
        }
    }

    /// Whether node `i` makes a stacking context: the root, a fixed or
    /// sticky box (whatever its `z-index`), and a box with a `z-index` that
    /// is positioned or a flex or grid item.
    fn context(&self, i: usize) -> bool {
        if i == 0 {
            return true;
        }
        let n = &self.nodes[i];
        if matches!(n.position, Position::Fixed | Position::Sticky) || self.group(i) {
            return true;
        }
        if !self.ext_of(i).z_set {
            return false;
        }
        let p = self.nodes[n.parent as usize].kind;
        n.position != Position::Static
            || matches!(p, Kind::Row | Kind::Column | Kind::Grid | Kind::Stack)
    }

    /// Whether node `i` draws as a group: `opacity` or a transform.
    fn group(&self, i: usize) -> bool {
        let x = self.ext_of(i);
        #[cfg(feature = "groups")]
        let masked = x.mask != 0;
        #[cfg(not(feature = "groups"))]
        let masked = false;
        x.opacity != 255 || x.xf != 0 || x.cp != 0 || masked
    }

    fn z_of(&self, i: usize) -> i32 {
        self.ext_of(i).z
    }

    /// Whether node `i` paints whole where it is in the flow it is in, its
    /// own flow inside it: an item, a float or an atomic inline.
    fn atomic(&self, i: usize) -> bool {
        let p = self.nodes[i].parent;
        p != NONE
            && matches!(
                self.nodes[p as usize].kind,
                Kind::Row | Kind::Column | Kind::Grid | Kind::Stack | Kind::Text | Kind::Run
            )
            || self.floats(i)
    }

    /// The order nodes paint in, as CSS stacks them (CSS 2 appendix E):
    /// in each stacking context, the root; then child contexts with a
    /// negative `z-index`; then its flow; then positioned boxes with `z-index:
    /// auto` (each with its flow) and child contexts at 0, in tree order;
    /// then child contexts with a positive `z-index`. Hit testing reads it
    /// backwards, so what is on top is hit.
    ///
    /// The walk keeps no stack: where it goes on after what is inside a
    /// box is read off the tree (`painted`).
    fn stack_order(&mut self) {
        self.order_len = 0;
        // How many blocks of text may still be painted in two parts.
        let mut spare = self.order.len() - self.len;
        let mut at = self.open(0);
        loop {
            at = match at {
                Paint::Around(c, above, last) => match self.beside(c, above, last) {
                    Some(j) => self.open(j),
                    None if !above => self.enter(c),
                    None if c == 0 => return,
                    None => self.painted(c),
                },
                Paint::Flow(r, content, j) => self.emit_flow(r, content, j, &mut spare),
                Paint::Level(c, j) => self.emit_level(c, j),
            };
        }
    }

    /// Append `v` to the paint order, while there is room.
    fn emit(&mut self, v: usize) {
        if self.order_len < self.order.len() {
            self.order[self.order_len] = v as u16;
            self.order_len += 1;
        }
    }

    /// Paint stacking context `c` next.
    fn open(&mut self, c: usize) -> Paint {
        self.emit(c);
        Paint::Around(c, false, NONE)
    }

    /// Paint the flow inside box `r` next, its own first where it is a
    /// picture's (`in_picture`).
    fn enter(&mut self, r: usize) -> Paint {
        match self.picture_box(self.nodes[r].first) {
            Some(c) => self.open(c),
            None => Paint::Flow(r, false, r + 1),
        }
    }

    /// The first of a picture's boxes from `c` on that shows.
    fn picture_box(&self, mut c: u16) -> Option<usize> {
        while c != NONE && self.in_picture(c as usize) {
            if !self.nodes[c as usize].hidden {
                return Some(c as usize);
            }
            c = self.nodes[c as usize].next;
        }
        None
    }

    /// Where the walk goes on after box `i`, painted with all inside it.
    fn painted(&mut self, i: usize) -> Paint {
        let n = &self.nodes[i];
        let p = n.parent as usize;
        if self.in_picture(i) {
            // The picture's next box, then what follows the picture.
            return match self.picture_box(n.next) {
                Some(c) => self.open(c),
                None => Paint::Flow(self.around(p, true), false, p + 1),
            };
        }
        let end = self.subtree_end(i);
        if self.context(i) {
            let c = self.around(p, false);
            return match self.z_of(i) {
                0 => Paint::Level(c, end),
                z => Paint::Around(c, z > 0, i as u16),
            };
        }
        if n.position != Position::Static {
            return Paint::Level(self.around(p, false), i + 1);
        }
        Paint::Flow(self.around(p, true), true, end)
    }

    /// The stacking context (`flow`: the box whose flow) node `i` paints
    /// in: itself, or the nearest it is inside.
    fn around(&self, mut i: usize, flow: bool) -> usize {
        while !(self.context(i)
            || self.in_picture(i)
            || flow && (self.nodes[i].position != Position::Static || self.atomic(i)))
        {
            i = self.nodes[i].parent as usize;
        }
        i
    }

    /// The next of context `c`'s child contexts below its flow (`above`:
    /// above it) after context `last`: lowest first, ties in tree order.
    fn beside(&self, c: usize, above: bool, last: u16) -> Option<usize> {
        let stop = self.subtree_end(c);
        let mut best: Option<(i32, usize)> = None;
        let last = (last != NONE).then(|| (self.z_of(last as usize), last as usize));
        let mut j = c + 1;
        while j < stop {
            let inner = self.context(j);
            if inner && !self.nodes[j].hidden {
                let k = (self.z_of(j), j);
                let wanted = if above { k.0 > 0 } else { k.0 < 0 };
                if wanted && last.is_none_or(|l| k > l) && best.is_none_or(|b| k < b) {
                    best = Some(k);
                }
            }
            j = if inner || self.nodes[j].hidden {
                self.subtree_end(j)
            } else {
                j + 1
            };
        }
        best.map(|b| b.1)
    }

    /// Context `c`'s positioned `auto` boxes, each with its flow, and its
    /// child contexts at 0, in tree order from node `j` on.
    fn emit_level(&mut self, c: usize, mut j: usize) -> Paint {
        let stop = self.subtree_end(c);
        while j < stop {
            let own = !self.in_picture(j);
            if self.context(j) {
                if own && self.z_of(j) == 0 {
                    return self.open(j);
                }
                j = self.subtree_end(j);
                continue;
            }
            if own && self.nodes[j].position != Position::Static {
                self.emit(j);
                return self.enter(j);
            }
            j += 1;
        }
        Paint::Around(c, true, NONE)
    }

    /// Emit the flow inside node `r` (`r` itself is emitted) from node `j`
    /// on: as CSS 2 appendix E paints it, the backgrounds and borders of its
    /// block-level boxes first, in tree order, then their content (text,
    /// with its inline boxes; `content`). A flex or grid item paints
    /// atomically, as an atomic inline does: at its place among the content,
    /// its own box and then its own flow, the same way. A replaced box (an
    /// image) paints whole with the backgrounds. A block of text with no
    /// background or border paints with the content; one with them paints
    /// its box with the backgrounds and its text with the content, while
    /// `spare` entries last.
    fn emit_flow(&mut self, r: usize, content: bool, mut j: usize, spare: &mut usize) -> Paint {
        let stop = self.subtree_end(r);
        while j < stop {
            let n = &self.nodes[j];
            if n.position != Position::Static || self.context(j) {
                // Painted by the context this flow is in.
                j = self.subtree_end(j);
                continue;
            }
            if n.kind == Kind::Run {
                j += 1;
                continue;
            }
            if self.atomic(j) {
                if content {
                    self.emit(j);
                    return self.enter(j);
                }
                j = self.subtree_end(j);
                continue;
            }
            if n.kind != Kind::Text {
                if !content {
                    self.emit(j);
                    if let Some(c) = self.picture_box(self.nodes[j].first) {
                        return self.open(c);
                    }
                }
                j += 1;
                continue;
            }
            let decorated = n.bg.3 != 0 || self.ext_of(j).border != [0; 4];
            let both = j | BOX_ONLY as usize;
            if !decorated {
                if content {
                    self.emit(j);
                }
            } else if !content {
                if *spare > 0 {
                    *spare -= 1;
                    self.emit(both);
                } else {
                    self.emit(j);
                }
            } else if self.order[..self.order_len]
                .iter()
                .any(|&o| o as usize == both)
            {
                self.emit(j | CONTENT_ONLY as usize);
            }
            j += 1;
        }
        if !content {
            Paint::Flow(r, true, r + 1)
        } else if self.context(r) || self.in_picture(r) {
            Paint::Level(r, r + 1)
        } else {
            self.painted(r)
        }
    }

    /// Whether node `j` is in a picture: a split SVG's `foreignObject`
    /// block or a later part of its picture (`svg_fo.rs`), each a stacking
    /// context or positioned, which paint with the picture, in tree order:
    /// SVG paints a `foreignObject` among its shapes, all of it where the
    /// `<svg>` paints.
    fn in_picture(&self, j: usize) -> bool {
        #[cfg(feature = "foreign")]
        return j != 0 && self.nodes[self.nodes[j].parent as usize].kind == Kind::Image;
        #[cfg(not(feature = "foreign"))]
        {
            let _ = j;
            false
        }
    }

    /// The first pass, backward: every node's content size, children
    /// before parents. A leaf's is its text or nothing; a row's or
    /// column's is its children's outer sizes along its axis, with gaps,
    /// and the largest across; a stack's the largest of each. Grids have
    /// none (their columns follow their width). Borders and padding are
    /// included.
    fn measure(&mut self, wk: &Work) {
        let mut i = self.len;
        while i > 0 {
            i -= 1;
            let n = self.nodes[i];
            if matches!(n.kind, Kind::Image | Kind::Run) {
                continue;
            }
            let (w, h) = loop {
                let v = self.content_size(wk, i);
                if self.settled(wk) {
                    break v;
                }
            };
            let e = self.ext_of(i).inner();
            self.nodes[i].nat_w = w + e[1] + e[3];
            self.nodes[i].nat_h = h + e[0] + e[2];
            if n.cell_extra >> KW_SHIFT != 0 && n.cell_h == 0 && n.kind != Kind::Grid {
                self.keywords(wk, i);
                wk.memo[i].reset();
            }
        }
    }

    /// Node `i`'s content size (`measure`).
    fn content_size(&self, wk: &Work, i: usize) -> (i32, i32) {
        let n = &self.nodes[i];
        match n.kind {
            Kind::Text => {
                // Its max-content width, and its height on one such
                // line (an empty block has no line box).
                let max = self.text_width(wk, i, false);
                (max, self.text_height(wk, i, max))
            }
            // One column at its narrowest: an auto-fit grid's size
            // without a definite width.
            Kind::Grid => (n.min_cell, 0),
            // As wide as its columns at their most, and as tall.
            Kind::Table => {
                let (_, w, h) = self.table_grid(wk, i, None, false);
                (w, h)
            }
            Kind::Column | Kind::Row | Kind::Stack => self.content_of(i),
            // As wide as its widest child, and as tall as its flow is
            // at that width.
            Kind::Block => {
                let (w, _) = self.content_of(i);
                (w, self.block_flow(wk, i, w).0)
            }
            // A group and a row are placed by their table.
            _ => (0, 0),
        }
    }

    /// Node `i`'s height at width `w` (`hfw`), worked out if it is not
    /// known.
    fn height_at(&self, wk: &Work, i: usize, w: i32) -> i32 {
        loop {
            let h = self.hfw(wk, i, w);
            if self.settled(wk) {
                return h;
            }
        }
    }

    /// Node `i`'s min-content width (`min_w`), worked out if it is not
    /// known.
    fn least_w(&self, wk: &Work, i: usize) -> i32 {
        loop {
            let w = self.min_w(wk, i);
            if self.settled(wk) {
                return w;
            }
        }
    }

    /// Box `i`'s intrinsic size keywords (`document::KW_SHIFT`), from its
    /// content widths (border box): `min-content` its least, `max-content`
    /// its most (`nat_w`); a `fit-content` width is `auto` within both (and
    /// its keyword limits), a `fit-content` minimum the least and maximum
    /// the most (`sizing.rs`). Written over the sizes they replace (a row's
    /// item's and an absolutely positioned box's main ones) at each layout,
    /// children's before their parents' content widths are measured.
    fn keywords(&mut self, wk: &Work, i: usize) {
        let n = self.nodes[i];
        let k = n.cell_extra >> KW_SHIFT;
        let (lo, hi) = (self.least_w(wk, i), n.nat_w);
        let (bw, _) = self.box_extra(i);
        let px = |t: i32| Size::px(if n.border_box { t } else { t - bw.floor });
        let min = match k >> 2 & 3 {
            0 => 0,
            2 => hi,
            _ => lo,
        };
        let max = match k >> 4 & 3 {
            0 => i32::MAX / 8,
            1 => lo,
            _ => hi,
        };
        let (fit, mut a, mut b) = (k & 3 == 3, min, max);
        if fit {
            a = lo.min(max).max(min);
            b = hi.min(max).max(min);
        }
        let row = n.position.out_of_flow()
            || self
                .nodes
                .get(n.parent as usize)
                .is_some_and(|p| p.kind == Kind::Row);
        let w = match k & 3 {
            1 => Some(px(lo)),
            2 => Some(px(hi)),
            _ => None,
        };
        if let (Some(w), true) = (w, row) {
            self.nodes[i].size = w;
        }
        if n.ext == NO_EXT {
            return;
        }
        let x = &mut self.exts[n.ext as usize];
        if let (Some(w), false) = (w, row) {
            x.cross = w;
        }
        let (lo_s, hi_s) = if row {
            (&mut x.min_main, &mut x.max_main)
        } else {
            (&mut x.min_cross, &mut x.max_cross)
        };
        if fit || k & 12 != 0 {
            *lo_s = px(a);
        }
        if fit || k & 48 != 0 {
            *hi_s = px(b);
        }
    }

    /// A container's content size from its visible children's outer
    /// sizes (their own size when fixed, else their content's; clamped to
    /// their fixed limits; with margins).
    fn content_of(&self, i: usize) -> (i32, i32) {
        let n = &self.nodes[i];
        let kind = n.kind;
        let gap = n.gap.max(0) as i64;
        let vert = matches!(kind, Kind::Column | Kind::Block);
        let (mut main, mut cross, mut count) = (0i64, 0i64, 0i64);
        // A block's floats side by side since the last line they could
        // not be beside.
        let mut run = 0i64;
        let mut c = n.first;
        while c != NONE {
            let ci = c as usize;
            let ch = &self.nodes[ci];
            c = ch.next;
            let float = !ch.hidden && self.floats(ci);
            if !self.in_flow(ci) && !float {
                continue;
            }
            let x = self.ext_of(ci);
            // An image in a block: its size with no width to fill.
            let (nat_w, nat_h) = if ch.kind == Kind::Image && kind == Kind::Block && ch.nat_w > 0 {
                self.replaced(ci, None)
            } else {
                (ch.nat_w, ch.nat_h)
            };
            // In a stack, width and height are the child's own; along an
            // axis, main is the axis.
            let (nat_main, nat_cross) = if vert || kind == Kind::Stack {
                (nat_h, nat_w)
            } else {
                (nat_w, nat_h)
            };
            let m = x.margin;
            let (m_main, m_cross) = if vert || kind == Kind::Stack {
                (m[0] + m[2], m[1] + m[3])
            } else {
                (m[1] + m[3], m[0] + m[2])
            };
            let (bw, bh) = self.box_extra(ci);
            let (be_main, be_cross) = if vert || kind == Kind::Stack {
                (bh, bw)
            } else {
                (bw, bh)
            };
            let fixed = |s: Size, extra: Extra| s.fixed().map(|v| extra.of(v));
            let own_main = fixed(ch.size, be_main).filter(|_| kind != Kind::Stack);
            let mm = nat_main.max(0);
            let mm = own_main.unwrap_or(mm);
            let mm = mm
                .min(fixed(x.max_main, be_main).unwrap_or(i32::MAX))
                .max(fixed(x.min_main, be_main).unwrap_or(0));
            let own_cross = fixed(x.cross, be_cross).unwrap_or(nat_cross);
            let cc = own_cross
                .min(fixed(x.max_cross, be_cross).unwrap_or(i32::MAX))
                .max(fixed(x.min_cross, be_cross).unwrap_or(0));
            // As the reference browser sizes a block: floats on a line until one clears
            // them, a box that avoids them beside them, then a new line.
            let outer = (cc + m_cross) as i64;
            let line = if x.clear == 0 && (float || self.avoids(ci)) {
                run
            } else {
                0
            };
            if float {
                run = line + outer;
                cross = cross.max(run);
                continue;
            }
            run = 0;
            if kind == Kind::Stack {
                main = main.max((mm + m_main) as i64);
            } else {
                main += (mm + m_main) as i64;
            }
            cross = cross.max(line + outer);
            count += 1;
        }
        if kind != Kind::Stack && count > 1 {
            main += gap * (count - 1);
        }
        let (main, cross) = (main as i32, cross as i32);
        if vert || kind == Kind::Stack {
            (cross, main)
        } else {
            (main, cross)
        }
    }

    /// What node `i`'s specified sizes leave out on each axis (its padding
    /// and borders under `content-box`, nothing under `border-box`), and
    /// the least a size can be (its padding and borders: CSS floors the
    /// content box at zero, so a `border-box` size below them is them). A
    /// size resolved from the style is a border-box size once applied.
    fn box_extra(&self, i: usize) -> (Extra, Extra) {
        let e = self.ext_of(i).inner();
        let (w, h) = (e[1] + e[3], e[0] + e[2]);
        let add = |v: i32| if self.nodes[i].border_box { 0 } else { v };
        (
            Extra {
                add: add(w),
                floor: w,
            },
            Extra {
                add: add(h),
                floor: h,
            },
        )
    }

    /// Image `i`'s border box in a block's flow, `cb` wide (`None`: an
    /// indefinite width, as when its max-content contribution is asked,
    /// where a percentage limits nothing), as CSS 2.1 sizes a replaced
    /// element (§10.3.2, §10.4, §10.6.2, §10.7): a width and height of its
    /// own, else from its natural size by its ratio, within its limits; with
    /// neither, the table of §10.4. Its width is across (`Ext::cross`) and
    /// its height along (`size`), as in a block.
    pub(crate) fn replaced(&self, i: usize, cb: Option<i32>) -> (i32, i32) {
        let n = &self.nodes[i];
        let x = self.ext_of(i);
        let (ew, eh) = self.box_extra(i);
        let (nw, nh) = (n.nat_w.max(1) as i64, n.nat_h.max(1) as i64);
        let wide = |s: Size| match (s.fixed(), cb) {
            (Some(v), _) => Some((ew.of(v) - ew.floor) as i64),
            (None, Some(w)) if s.is_pct() => s.of(w).map(|v| (ew.of(v) - ew.floor) as i64),
            _ => None,
        };
        let tall = |s: Size| s.fixed().map(|v| (eh.of(v) - eh.floor) as i64);
        let (lo_w, hi_w) = (
            wide(x.min_cross).unwrap_or(0),
            wide(x.max_cross).unwrap_or(i64::MAX),
        );
        let (lo_h, hi_h) = (
            tall(x.min_main).unwrap_or(0),
            tall(x.max_main).unwrap_or(i64::MAX),
        );
        // A maximum below the minimum is the minimum.
        let (hi_w, hi_h) = (hi_w.max(lo_w), hi_h.max(lo_h));
        let fit_w = |v: i64| v.min(hi_w).max(lo_w);
        let fit_h = |v: i64| v.min(hi_h).max(lo_h);
        let (w, h) = match (wide(x.cross), tall(n.size)) {
            (Some(w), Some(h)) => (fit_w(w), fit_h(h)),
            (Some(w), None) => {
                let w = fit_w(w);
                (w, fit_h(w * nh / nw))
            }
            (None, Some(h)) => {
                let h = fit_h(h);
                (fit_w(h * nw / nh), h)
            }
            (None, None) => {
                // §10.4's table, from the natural size: the width it
                // gives; the height is then the ratio's within its limits,
                // which is the table's in every row.
                let (w0, h0) = (nw, nh);
                let w = if w0 > hi_w && h0 > hi_h {
                    if hi_w * h0 <= hi_h * w0 {
                        hi_w
                    } else {
                        lo_w.max(hi_h * w0 / h0)
                    }
                } else if w0 < lo_w && h0 < lo_h {
                    if lo_w * h0 <= lo_h * w0 {
                        hi_w.min(lo_h * w0 / h0)
                    } else {
                        lo_w
                    }
                } else if w0 < lo_w || w0 > hi_w {
                    fit_w(w0)
                } else if h0 > hi_h {
                    lo_w.max(hi_h * w0 / h0)
                } else if h0 < lo_h {
                    hi_w.min(lo_h * w0 / h0)
                } else {
                    w0
                };
                (w, fit_h(w * nh / nw))
            }
        };
        (w as i32 + ew.floor, h as i32 + eh.floor)
    }

    /// Whether image `i`'s min-content contribution is none: a percentage
    /// width or maximum width makes a replaced box compressible (CSS
    /// Sizing 3 §5.2.2), as the reference browser takes it.
    pub(crate) fn compressible(&self, i: usize) -> bool {
        let x = self.ext_of(i);
        x.cross.is_pct() || x.max_cross.is_pct()
    }

    /// Node `i`'s padding box (inside its borders) and content box.
    pub fn padding_box(&self, i: usize) -> Rect {
        self.nodes[i].rect.inset4(self.ext_of(i).border)
    }

    fn content_box(&self, i: usize) -> Rect {
        let x = self.ext_of(i);
        #[allow(unused_mut, reason = "no table cells without `tables`")]
        let mut r = self.nodes[i].rect.inset4(x.inner());
        // A table cell's content, aligned down its row.
        #[cfg(feature = "tables")]
        {
            r.y += x.shift;
            r.h = (r.h - x.shift).max(0);
        }
        r
    }

    /// Shift a scroll container's children up and left by its offsets
    /// (`scroll_ends` clamps them to its content). Descendants are placed
    /// after their parents, so they follow; a fixed child, and an
    /// absolutely positioned one whose containing block is outside the
    /// container, do not scroll with it.
    fn scroll_children(&mut self, i: usize, scrolls: &Scrolls) {
        let n = self.nodes[i];
        let (ox, oy) = scrolls.get_xy(n.scroll_key);
        // Right to left, offsets across are negative (`scroll_ends`).
        #[cfg(feature = "bidi_layout")]
        let ox = if n.dir & DIR_RTL != 0 {
            ox.min(0)
        } else {
            ox.max(0)
        };
        #[cfg(not(feature = "bidi_layout"))]
        let ox = ox.max(0);
        let oy = oy.max(0);
        let own = &mut self.nodes[i];
        own.scroll = oy;
        own.scroll_x = ox;
        if ox == 0 && oy == 0 {
            return;
        }
        let mut c = n.first;
        while c != NONE {
            let ci = c as usize;
            let ch = &mut self.nodes[ci];
            c = ch.next;
            let p = ch.position;
            if p == Position::Fixed || (p == Position::Absolute && n.position == Position::Static) {
                continue;
            }
            ch.rect.x -= ox;
            ch.rect.y -= oy;
        }
    }

    fn child_count(&self, n: &Node) -> i32 {
        let mut k = 0;
        let mut c = n.first;
        while c != NONE {
            k += 1;
            c = self.nodes[c as usize].next;
        }
        k
    }

    /// Which items a windowed container needs for what is in view at its
    /// scroll offset: whole rows, one more on either side.
    fn want_window(&mut self, i: usize) {
        let n = self.nodes[i];
        let w = n.win as usize;
        let win = self.wins[w];
        let total = win.total.max(0);
        let cols = win.cols.max(1);
        let content = self.content_box(i);
        let (view, at) = if win.across {
            // Right to left, items run leftward and offsets are negative.
            #[cfg(feature = "bidi_layout")]
            let at = n.scroll_x.abs();
            #[cfg(not(feature = "bidi_layout"))]
            let at = n.scroll_x;
            (content.w.max(0), at)
        } else {
            (content.h.max(0), n.scroll)
        };
        let (first, count) = if win.pitch <= 0 || total == 0 {
            // Nothing placed to measure by: ask for the first items.
            (0, total.min(cols.max(DEFAULT_WINDOW)))
        } else {
            window_at(at, view, win.pitch, cols, total)
        };
        self.wins[w].want_first = first;
        self.wins[w].want_count = count;
        self.wins[w].view = view;
    }

    fn hide_children(&mut self, i: usize) {
        let mut c = self.nodes[i].first;
        while c != NONE {
            let n = &mut self.nodes[c as usize];
            n.hidden = true;
            c = n.next;
        }
    }

    /// The clip a child of node `i` paints within: its padding box, when
    /// it clips.
    fn child_clip(&self, i: usize) -> Rect {
        let p = &self.nodes[i];
        if p.clip {
            p.clip_rect.intersect(self.padding_box(i))
        } else {
            p.clip_rect
        }
    }

    fn set_child(&mut self, c: usize, rect: Rect, clip: Rect) {
        let n = &mut self.nodes[c];
        n.rect = rect;
        n.clip_rect = clip;
    }

    /// How tall the content of column `i` is in a grid's row as tall as its
    /// content, when the column is a cell of one and its content `w` wide:
    /// what its square (`aspect-ratio: 1`, `cell_extra`) grows in, however
    /// far the row is stretched. Any other column's is not limited.
    fn cell_main(&self, i: usize, w: i32) -> i32 {
        match self.nodes.get(self.nodes[i].parent as usize) {
            Some(g) if g.kind == Kind::Grid && g.cell_h == 0 => {
                let x = self.ext_of(i);
                let (m, e) = (x.margin, x.inner());
                w + m[1] + m[3] + e[1] + e[3] + g.cell_extra - m[0] - m[2] - e[0] - e[2]
            }
            _ => i32::MAX,
        }
    }

    /// Resolve the flex lines of row or column `i` with content box
    /// `content` (CSS flexbox 9.2-9.7) into `Tree::items`: each in-flow
    /// item's node and main size, and where each line ends.
    /// A container that wraps breaks a line before the item that would
    /// overflow it (§9.3; a column only at a definite height); one that
    /// does not is one line. Then what is across them (`line_cross`,
    /// `cross_def`: that size is definite). Returns how many lines, and
    /// their sum across.
    fn flex_lines(&self, wk: &Work, i: usize, content: Rect, cross_def: bool) -> (usize, i64) {
        let items = &wk.items;
        let parent = &self.nodes[i];
        let vert = parent.kind == Kind::Column;
        let main = if vert {
            content.h.min(self.cell_main(i, content.w))
        } else {
            content.w
        };
        // A column's main size is its height: a percentage of it means
        // something only when it is definite.
        let def = !vert || self.definite_h(i);
        let (cross0, cross) = if vert {
            (content.x, content.w)
        } else {
            (content.y, content.h)
        };
        let gap = parent.gap.max(0) as i64;

        // Each item's base size, limits, factors and margins along the
        // axis (CSS flexbox 9.2-9.7), its padding and borders there: an item
        // shrinks by its inner base size (§9.7 step 4c) and never below
        // them.
        let mut n = 0usize;
        let mut c = parent.first;
        while c != NONE {
            let ci = c as usize;
            let ch = &self.nodes[ci];
            c = ch.next;
            if !self.in_flow(ci) || n >= wk.items.len() {
                continue;
            }
            let x = self.ext_of(ci);
            let mut nat = ch.nat_w;
            if !vert && ch.kind == Kind::Image {
                // Stretched across a single line of a definite height,
                // its height is the line's, its width the ratio's (CSS
                // flexbox 9.8 item 1).
                let m = x.margin;
                let stretch = x.cross == Size::AUTO
                    && ch.align == Align::Stretch
                    && x.margin_auto & 5 == 0
                    && parent.flow & (FLOW_WRAP | FLOW_WRAP_REVERSE) == 0
                    && cross > 0
                    && self.definite_h(i);
                nat = self.row_img_w(ci, stretch.then_some(cross - m[0] - m[2]));
            }
            if vert {
                // A height follows the width, which a column knows before
                // it shares out heights.
                let m = x.margin;
                let (bw, _) = self.box_extra(ci);
                let fit = self.fit_w(wk, ci, cross - m[3] - m[1]);
                let (_, w) = cross_place(ch.align, x, bw, fit, cross0, cross, m[3], m[1], true);
                nat = self.hfw(wk, ci, w);
            }
            let (b, l, h) = self.flex_base(wk, ci, vert, main, def, nat);
            let (bw, bh) = self.box_extra(ci);
            let m = x.margin;
            let t = &items[n];
            t.id.set(ci as u16);
            t.pad.set(if vert { bh } else { bw }.floor);
            t.base.set(b);
            t.lo.set(l);
            t.hi.set(h);
            t.target.set(clamp(b, l, h));
            t.outer.set(if vert { m[0] + m[2] } else { m[1] + m[3] });
            n += 1;
        }
        let main = main as i64;
        let wrap = parent.flow & (FLOW_WRAP | FLOW_WRAP_REVERSE) != 0 && def;
        let (mut lines, mut a) = (0usize, 0usize);
        while a < n {
            // The line: items while their outer hypothetical sizes fit.
            let long = |k: usize| (items[k].target.get() + items[k].outer.get()) as i64;
            let mut b = a + 1;
            let mut used = long(a);
            while b < n && !(wrap && used + gap + long(b) > main) {
                used += gap + long(b);
                b += 1;
            }
            items[lines].end.set(b as u16);
            lines += 1;
            let growing = main - used > 0;
            let line = &items[a..b];
            // How much of the free space an item takes, of its line's.
            let weigh = |t: &FlexItem| {
                let ch = &self.nodes[t.id.get() as usize];
                if growing {
                    ch.grow as i64
                } else {
                    ch.shrink as i64 * (t.base.get() - t.pad.get()).max(0) as i64
                }
            };
            // Items that cannot flex keep their hypothetical size.
            let mut flexes = false;
            for t in line {
                let ch = &self.nodes[t.id.get() as usize];
                let factor = if growing { ch.grow } else { ch.shrink };
                let (base, target) = (t.base.get(), t.target.get());
                let held = factor == 0
                    || if growing {
                        base > target
                    } else {
                        base < target
                    };
                t.frozen.set(held as u8);
                flexes |= !held;
            }
            // Resolve the flexible lengths: share out the free space,
            // freeze the items it pushes past a limit, and again; each
            // round freezes at least one, so there are at most `n` + 1; none
            // where no item flexes.
            for _ in a..if flexes { b + 1 } else { a } {
                let mut used = gap * (b - a - 1) as i64;
                let mut weight = 0i64;
                let mut loose = false;
                for t in line {
                    used += t.outer.get() as i64;
                    if t.frozen.get() != 0 {
                        used += t.target.get() as i64;
                    } else {
                        loose = true;
                        used += t.base.get() as i64;
                        weight += weigh(t);
                    }
                }
                if !loose {
                    break;
                }
                let free = main - used;
                // Cumulative shares, so rounding never leaves a seam.
                // What is taken from items goes to the nearest fx: their
                // weights are sizes, so a share may be any fraction, and an
                // edge near half a pixel must fall where it does exactly.
                let near = if free < 0 { weight >> 1 } else { 0 };
                let (mut cum, mut before) = (0i64, 0i64);
                let mut violation = 0i64;
                for t in line {
                    if t.frozen.get() != 0 {
                        continue;
                    }
                    cum += weigh(t);
                    // The last takes what is left of it.
                    let upto = if cum == weight && weight != 0 {
                        free
                    } else {
                        quot(free * cum - near, weight).unwrap_or(0)
                    };
                    // Its share may take it below nothing: what its edges
                    // and limits give back counts as a violation.
                    let raw = t.base.get() as i64 + upto - before;
                    before = upto;
                    let v = raw
                        .min(t.hi.get() as i64)
                        .max(t.lo.get().max(t.pad.get()) as i64);
                    violation += v - raw;
                    t.held.set((v > raw) as i8 - (v < raw) as i8);
                    t.target.set(v as i32);
                }
                for t in line {
                    if t.frozen.get() == 0 {
                        let held = t.held.get();
                        let over = if violation > 0 { held > 0 } else { held < 0 };
                        t.frozen.set((violation == 0 || over) as u8);
                    }
                }
                // Every item is frozen.
                if violation == 0 {
                    break;
                }
            }
            a = b;
        }
        (
            lines,
            self.line_cross(wk, vert, cross, cross_def, gap, lines),
        )
    }

    /// Item `ci`'s flex base size and its least and most main size (CSS
    /// flexbox 9.2 step 3, 4.5), `nat` its content's size along the axis,
    /// in a container `main` long (`def`: definite).
    fn flex_base(
        &self,
        wk: &Work,
        ci: usize,
        vert: bool,
        main: i32,
        def: bool,
        nat: i32,
    ) -> (i32, i32, i32) {
        let ch = &self.nodes[ci];
        let x = self.ext_of(ci);
        let (bw, bh) = self.box_extra(ci);
        let be = if vert { bh } else { bw };
        let b = match ch.basis.of_if(main, def) {
            Some(v) => be.of(v),
            // A percentage of an indefinite container is `content`
            // (CSS flexbox 7.2.3), not the item's own size.
            None if ch.basis == Size::CONTENT || ch.basis.is_pct() => nat,
            None => ch.size.of_if(main, def).map_or(nat, |v| be.of(v)),
        };
        // The automatic minimum: the content's size, or the item's own
        // size if that is smaller; none for a scroll container (one that
        // clips as `overflow: clip` does is not one).
        let h = x.max_main.of_if(main, def).map_or(i32::MAX, |v| be.of(v));
        // The automatic minimum is no more than a definite maximum
        // (CSS flexbox 4.5).
        let l = if ch.min_auto && (!ch.clip || ch.clip_only) {
            // A row's image: the width its ratio gives (`flex_line`),
            // its stretched height's where it has one.
            let content = if vert || ch.kind == Kind::Image {
                nat
            } else {
                self.min_w(wk, ci)
            };
            let own = ch.size.of_if(main, def).map_or(content, |v| be.of(v));
            content.min(own).min(h)
        } else {
            x.min_main.of_if(main, def).map_or(0, |v| be.of(v))
        };
        (b.max(0), l.max(0), h)
    }

    /// Each item's content size across (`nat`), and each line's cross
    /// size: its items' largest outer hypothetical cross size, or more
    /// to hold those aligned by their baselines, and how far down that
    /// baseline is (`asc`) (CSS flexbox 9.4 step 8). Returns the lines'
    /// sum, `gap` between them.
    fn line_cross(
        &self,
        wk: &Work,
        vert: bool,
        cross: i32,
        def: bool,
        gap: i64,
        lines: usize,
    ) -> i64 {
        let items = &wk.items;
        let (mut a, mut sum) = (0usize, -gap);
        for l in 0..lines {
            let b = items[l].end.get() as usize;
            // Below a baseline, an item's end may be above it (negative).
            let (mut most, mut up, mut down) = (0, 0, i32::MIN / 2);
            for it in &items[a..b] {
                let idx = it.id.get() as usize;
                let target = it.target.get();
                let x = self.ext_of(idx);
                let m = x.margin;
                let (bw, bh) = self.box_extra(idx);
                let (be, cs, ce) = if vert {
                    (bw, m[3], m[1])
                } else {
                    (bh, m[0], m[2])
                };
                // Across a column, not stretched: fit-content in the
                // space there is (CSS flexbox 9.4 step 11).
                // A picture: the width its ratio gives its height (step 7).
                let n = &self.nodes[idx];
                let picture = vert && n.kind == Kind::Image && n.picture;
                let ratio = || quot(target as i64 * n.nat_w as i64, n.nat_h as i64);
                let nat = if let Some(w) = picture.then(ratio).flatten() {
                    w as i32
                } else if vert {
                    self.fit_w(wk, idx, cross.saturating_sub(cs + ce))
                } else {
                    self.hfw(wk, idx, target)
                };
                it.nat.set(nat);
                let (_, c) = cross_place(Align::Start, x, be, nat, 0, cross, cs, ce, def);
                most = most.max(c + cs + ce);
                if !vert && self.nodes[idx].align == Align::Baseline {
                    let base = cs + self.first_base(wk, idx, target, c);
                    up = up.max(base);
                    down = down.max(c + cs + ce - base);
                }
            }
            let size = most.max(up + down);
            items[l].size.set(size);
            items[l].asc.set(up);
            sum += size as i64 + gap;
            a = b;
        }
        sum.max(0)
    }

    /// How far below the top of item `i`'s border box, `w` by `h`, its
    /// first baseline is: its content's, else its bottom edge (CSS flexbox
    /// 8.5).
    fn first_base(&self, wk: &Work, i: usize, w: i32, h: i32) -> i32 {
        self.baseline(wk, i, w, h, false).unwrap_or(h)
    }

    /// Place a row's or column's children as CSS flex lines; returns the
    /// main-axis extent of what was placed, margins and gaps included.
    fn place_axis(&mut self, wk: &Work, i: usize) -> i32 {
        if let Some(win) = self.win(i) {
            return self.place_window_line(i, win, self.nodes[i].kind == Kind::Column);
        }
        let parent = self.nodes[i];
        let vert = parent.kind == Kind::Column;
        let content = self.content_box(i);
        let clip = self.child_clip(i);
        let (cross0, cross) = if vert {
            (content.x, content.w)
        } else {
            (content.y, content.h)
        };
        let gap = parent.gap.max(0) as i64;
        // A row's cross size is its height.
        let def = vert || self.definite_h(i);
        let (lines, sum) = self.flex_lines(wk, i, content, def);
        // A single line is as wide across as the container; lines share
        // what they leave by `align-content`, `stretch` growing each alike
        // (CSS flexbox 9.4 step 15, 9.6 step 13).
        let mut free = 0i64;
        if parent.flow & (FLOW_WRAP | FLOW_WRAP_REVERSE) == 0 {
            wk.items[0].size.set(cross);
        } else {
            free = cross as i64 - sum;
            if parent.content == JC_STRETCH && free > 0 {
                let n = (lines as i64).max(1);
                for (l, t) in (0i64..).zip(&wk.items[..lines]) {
                    let more = free * (l + 1) / n - free * l / n;
                    t.size.set(t.size.get() + more as i32);
                }
                free = 0;
            }
        }
        // Main-axis margins from the main start, flipped when reversed.
        let rev = parent.flow & FLOW_REVERSE != 0;
        let (mut sb, mut eb) = if vert { (1u8, 4u8) } else { (8u8, 2u8) };
        if rev {
            core::mem::swap(&mut sb, &mut eb);
        }
        let main = if vert { content.h } else { content.w } as i64;
        let (mut a, mut at, mut extent) = (0usize, cross0 as i64, 0i64);
        for l in 0..lines {
            let FlexItem { end, size, asc, .. } = &wk.items[l];
            let (b, line, asc) = (end.get() as usize, size.get(), asc.get());
            let mut band = at + spread(parent.content, free, l, lines);
            at += line as i64 + gap;
            if parent.flow & FLOW_WRAP_REVERSE != 0 {
                band = 2 * cross0 as i64 + cross as i64 - band - line as i64;
            }
            // Auto margins along the axis share what the items leave
            // (CSS flexbox 8.1), else `justify-content` places them (§8.2).
            let (mut used, mut autos) = (gap * (b - a - 1) as i64, 0i64);
            for t in &wk.items[a..b] {
                let x = self.ext_of(t.id.get() as usize);
                used += (t.target.get() + t.outer.get()) as i64;
                autos += (x.margin_auto & sb != 0) as i64 + (x.margin_auto & eb != 0) as i64;
            }
            let room = main - used;
            let (share, room) = if autos > 0 && room > 0 {
                (room / autos.max(1), 0)
            } else {
                (0, room)
            };
            // Place: margins and gaps along the axis; across, the cross
            // size, or stretched, or the content's, by alignment.
            let mut pos = 0i64;
            let mut lead = 0i64;
            for k in a..b {
                let FlexItem {
                    id, target, nat, ..
                } = &wk.items[k];
                let (idx, target, nat) = (id.get() as usize, target.get(), nat.get());
                let ch = self.nodes[idx];
                let x = self.ext_of(idx);
                let (m, auto) = (x.margin, x.margin_auto);
                // Auto margins across align the item, unstretched: both
                // centre it, one pushes it to the other side (CSS flexbox
                // 8.1).
                let (cs_bit, ce_bit) = if vert { (8u8, 2u8) } else { (1u8, 4u8) };
                let align = match (auto & cs_bit != 0, auto & ce_bit != 0) {
                    (true, true) => Align::Center,
                    (true, false) => Align::End,
                    (false, true) => Align::Start,
                    _ => ch.align,
                };
                let (mut ms, mut me, cs, ce) = if vert {
                    (m[0], m[2], m[3], m[1])
                } else {
                    (m[3], m[1], m[0], m[2])
                };
                if rev {
                    core::mem::swap(&mut ms, &mut me);
                }
                let (bw, bh) = self.box_extra(idx);
                let be_cross = if vert { bw } else { bh };
                // Across a column's line of another size than the
                // container's, fit-content again in the line; the height
                // stays (csswg-drafts#11784, as the reference browser).
                let fit = if vert && line != cross {
                    self.fit_w(wk, idx, line.saturating_sub(cs + ce))
                } else {
                    nat
                };
                let (mut off, csize) =
                    cross_place(align, x, be_cross, fit, band as i32, line, cs, ce, def);
                // Lines stacked from the cross end start there: an item
                // not stretched to its line's size sits at its end.
                if align == Align::Stretch && parent.flow & FLOW_WRAP_REVERSE != 0 {
                    off = band as i32 + line - ce - csize;
                }
                if align == Align::Baseline && !vert {
                    off = band as i32 + asc - self.first_base(wk, idx, target, csize);
                }
                // Auto margins across an item past its line are zero at the
                // start side, the other takes the rest (CSS Flexbox §9.6).
                if auto & (cs_bit | ce_bit) != 0 && csize > line - cs - ce {
                    off = band as i32 + cs;
                }
                pos += ms as i64;
                if auto & sb != 0 {
                    pos += share;
                }
                lead = spread(parent.justify, room, k - a, b - a);
                let ext = target as i64;
                let start = if rev {
                    main - pos - lead - ext
                } else {
                    pos + lead
                };
                let m0 = (if vert { content.y } else { content.x }) + start as i32;
                let rect = if vert {
                    Rect {
                        x: off,
                        y: m0,
                        w: csize,
                        h: ext as i32,
                    }
                } else {
                    Rect {
                        x: m0,
                        y: off,
                        w: ext as i32,
                        h: csize,
                    }
                };
                self.set_child(idx, rect, clip);
                pos += ext + me as i64 + gap;
                if auto & eb != 0 {
                    pos += share;
                }
            }
            extent = extent.max(pos - gap + lead);
            a = b;
        }
        extent.max(0) as i32
    }

    /// Place a windowed column's (`vert`) or row's items: each at its
    /// index's place among `total` items as long as the first along the
    /// axis (with its margins). Returns all of their extent.
    fn place_window_line(&mut self, i: usize, win: Win, vert: bool) -> i32 {
        let content = self.content_box(i);
        let clip = self.child_clip(i);
        let gap = self.nodes[i].gap.max(0);
        let total = win.total.max(0);
        let first = self.nodes[i].first;
        // Along the axis: the content's start and length, and an item's
        // margins before and after.
        let (main0, main) = if vert {
            (content.y, content.h)
        } else {
            (content.x, content.w)
        };
        let (ms, me) = if vert { (0, 2) } else { (3, 1) };
        let (item, m) = if first == NONE {
            (0, [0; 4])
        } else {
            let n = &self.nodes[first as usize];
            let (extra, nat) = if vert {
                (self.box_extra(first as usize).1, n.nat_h)
            } else {
                (self.box_extra(first as usize).0, n.nat_w)
            };
            let item = n.size.of(main).map_or(nat, |v| extra.of(v)).max(0);
            (item, self.ext_of(first as usize).margin)
        };
        let pitch = item + m[ms] + m[me] + gap;
        let w = self.nodes[i].win as usize;
        self.wins[w].pitch = pitch;
        self.wins[w].cols = 1;
        self.wins[w].across = !vert;
        let definite = vert || self.definite_h(i);
        let mut k = win.first;
        let mut c = first;
        while c != NONE {
            let idx = c as usize;
            let n = self.nodes[idx];
            let x = self.ext_of(idx);
            let (be, (nat, c0, clen, cs, ce)) = if vert {
                let b = self.box_extra(idx).0;
                (b, (n.nat_w, content.x, content.w, x.margin[3], x.margin[1]))
            } else {
                let b = self.box_extra(idx).1;
                (b, (n.nat_h, content.y, content.h, x.margin[0], x.margin[2]))
            };
            let (x0, wd) = cross_place(n.align, x, be, nat, c0, clen, cs, ce, definite);
            let at = main0 + k * pitch + m[ms];
            let rect = if vert {
                Rect {
                    x: x0,
                    y: at,
                    w: wd,
                    h: item,
                }
            } else {
                Rect {
                    x: at,
                    y: x0,
                    w: item,
                    h: wd,
                }
            };
            self.set_child(idx, rect, clip);
            k += 1;
            c = n.next;
        }
        if total == 0 {
            0
        } else {
            total * pitch - gap
        }
    }

    /// Place a grid's cells; returns the height of the rows placed. An
    /// item fills its cell, less its margins. Rows as tall as their content
    /// share what they leave of the grid's height alike (`align-content`'s
    /// initial `normal`, CSS Grid 2 §11.8, the only value the compiler
    /// admits on a grid); rows of a fixed height do not.
    fn place_grid(&mut self, i: usize) -> i32 {
        let parent = self.nodes[i];
        let content = self.content_box(i);
        let clip = self.child_clip(i);
        let gap = parent.gap.max(0);

        let mut count = 0i32;
        let mut c = parent.first;
        while c != NONE {
            if self.in_flow(c as usize) {
                count += 1;
            }
            c = self.nodes[c as usize].next;
        }
        // A windowed grid's cells are items `first..` of `total`.
        let win = self.win(i);
        let first = match win {
            Some(w) => {
                count = w.total;
                w.first
            }
            None => 0,
        };
        if count == 0 {
            return 0;
        }
        let (cols, avail, cell_h) = grid_tracks(&parent, content.w, count);
        let n = cols as i64;
        if win.is_some() {
            let w = parent.win as usize;
            self.wins[w].pitch = cell_h + gap;
            self.wins[w].cols = cols;
        }

        let rows = (count + cols - 1) / cols.max(1);
        let mut used = rows * (cell_h + gap) - gap;
        let free = if parent.cell_h == 0 {
            (content.h - used).max(0)
        } else {
            0
        };
        used += free;
        // The top of row `r`, of what is left over.
        let more = |r: i32| {
            if free == 0 {
                0
            } else {
                quot(free as i64 * r as i64, rows as i64).unwrap_or(0) as i32
            }
        };

        let mut k = first;
        let mut c = parent.first;
        while c != NONE {
            let idx = c as usize;
            let next = self.nodes[idx].next;
            if self.in_flow(idx) {
                let col = k % cols.max(1);
                let row = k / cols.max(1);
                let x0 = (avail * col as i64 / n.max(1)) as i32 + col * gap;
                let x1 = (avail * (col + 1) as i64 / n.max(1)) as i32 + col * gap;
                let cell = Rect {
                    x: content.x + x0,
                    y: content.y + row * (cell_h + gap) + more(row),
                    w: x1 - x0,
                    h: cell_h + more(row + 1) - more(row),
                };
                let m = self.ext_of(idx).margin;
                self.set_child(idx, cell.inset4(m), clip);
                k += 1;
            }
            c = next;
        }
        used
    }

    /// Node `i`'s height (border box) when it is `w` fx wide (border box),
    /// from its children's (`hfw`): its content's, which for text and anything holding it depends on
    /// the width. A column stacks its items at their own heights, a row
    /// resolves its flex line at that width and takes its tallest item.
    fn height_of(&self, wk: &Work, i: usize, w: i32) -> i32 {
        let n = &self.nodes[i];
        let e = self.ext_of(i).inner();
        let cw = (w - e[1] - e[3]).max(0);
        let h = match n.kind {
            Kind::Text => self.text_height(wk, i, cw),
            Kind::Box | Kind::Run | Kind::RowGroup | Kind::TableRow => 0,
            Kind::Table => self.table_grid(wk, i, Some(cw), false).2,
            // A picture at another width than its own: as tall as its
            // ratio makes it (CSS flexbox 9.4 step 7, a flex item's
            // hypothetical cross size through its aspect ratio).
            Kind::Image if n.picture && n.nat_w > 0 && cw != n.nat_w => {
                return (n.nat_h as i64 * cw as i64 / n.nat_w as i64) as i32;
            }
            Kind::Image => return n.nat_h,
            Kind::Grid => self.grid_height(i, cw),
            Kind::Block => self.block_flow(wk, i, cw).0,
            Kind::Stack | Kind::Column => {
                let stack = n.kind == Kind::Stack;
                let gap = if stack { 0 } else { n.gap.max(0) };
                let (mut sum, mut max, mut count) = (0i32, 0i32, 0i32);
                let mut c = n.first;
                while c != NONE {
                    let ci = c as usize;
                    c = self.nodes[ci].next;
                    if !self.in_flow(ci) {
                        continue;
                    }
                    let ch = &self.nodes[ci];
                    let x = self.ext_of(ci);
                    let m = x.margin;
                    let (bw, bh) = self.box_extra(ci);
                    let width = if stack {
                        cw - m[1] - m[3]
                    } else {
                        let fit = self.fit_w(wk, ci, cw - m[3] - m[1]);
                        cross_place(ch.align, x, bw, fit, 0, cw, m[3], m[1], true).1
                    };
                    let hh = if stack {
                        self.hfw(wk, ci, width)
                            .min(x.max_main.fixed().map_or(i32::MAX, |v| bh.of(v)))
                            .max(x.min_main.fixed().map_or(0, |v| bh.of(v)))
                    } else {
                        // Its hypothetical size: its flex base size within
                        // its limits, the column's height indefinite (CSS
                        // flexbox 9.2 step 3). Its content's matters unless
                        // it has a height and no basis.
                        let sized = ch.basis == Size::AUTO && ch.size.fixed().is_some();
                        let nat = if sized { 0 } else { self.hfw(wk, ci, width) };
                        let (b, l, h) = self.flex_base(wk, ci, true, 0, false, nat);
                        clamp(b, l, h)
                    };
                    let outer = hh + m[0] + m[2];
                    sum += outer;
                    max = max.max(outer);
                    count += 1;
                }
                if stack {
                    max
                } else {
                    sum + gap * (count - 1).max(0)
                }
            }
            // Its lines resolved at that width, each as tall as its
            // tallest item.
            Kind::Row => {
                let content = Rect {
                    w: cw,
                    ..Rect::ZERO
                };
                self.flex_lines(wk, i, content, false).1 as i32
            }
        };
        // A height `aspect-ratio` gives (`block.rs`).
        self.ratio_h(i, w, h + e[0] + e[2])
    }

    /// Node `i`'s shrink-to-fit width (border box) in `avail` (CSS 2.2
    /// §10.3.5): its max-content width, but no wider than `avail` unless
    /// its min-content width is.
    pub(super) fn fit_w(&self, wk: &Work, i: usize, avail: i32) -> i32 {
        self.nodes[i].nat_w.min(avail.max(self.min_w(wk, i)))
    }

    /// Image `i`'s width as a flex row's item: the width its ratio gives
    /// the height its own size or px limits fix, else its natural width
    /// (CSS flexbox 9.2 step 3, 4.5: a size transferred), or the height
    /// `stretched` (border box) when it is stretched to one.
    fn row_img_w(&self, i: usize, stretched: Option<i32>) -> i32 {
        let n = &self.nodes[i];
        let x = self.ext_of(i);
        let (_, bh) = self.box_extra(i);
        let tall = |s: Size| s.fixed().map(|v| bh.of(v) - bh.floor);
        let h = tall(x.cross)
            .or(stretched.map(|v| v - bh.floor))
            .unwrap_or(n.nat_h)
            .min(tall(x.max_cross).unwrap_or(i32::MAX))
            .max(tall(x.min_cross).unwrap_or(0));
        if h == n.nat_h {
            return n.nat_w;
        }
        quot(h as i64 * n.nat_w as i64, n.nat_h as i64).map_or(n.nat_w, |w| w as i32)
    }

    /// Node `i`'s min-content width (border box), from its children's
    /// (`min_w`).
    fn min_of(&self, wk: &Work, i: usize) -> i32 {
        let n = &self.nodes[i];
        let e = self.ext_of(i).inner();
        let eh = e[1] + e[3];
        let w = match n.kind {
            Kind::Text => self.text_width(wk, i, true),
            Kind::Box | Kind::Run | Kind::RowGroup | Kind::TableRow => 0,
            // Its columns at their least.
            Kind::Table => self.table_grid(wk, i, Some(0), true).1,
            Kind::Image if n.parent != NONE && self.nodes[n.parent as usize].kind == Kind::Row => {
                return self.row_img_w(i, None)
            }
            Kind::Image => return n.nat_w,
            Kind::Grid => n.min_cell,
            Kind::Row | Kind::Column | Kind::Stack | Kind::Block => {
                let row = n.kind == Kind::Row;
                let (mut sum, mut max, mut count) = (0i32, 0i32, 0i32);
                let mut c = n.first;
                while c != NONE {
                    let ci = c as usize;
                    c = self.nodes[ci].next;
                    // A block's floats count, each on its own.
                    let ch = &self.nodes[ci];
                    if ch.hidden || ch.position.out_of_flow() {
                        continue;
                    }
                    let x = self.ext_of(ci);
                    let (bw, _) = self.box_extra(ci);
                    let own = if row { ch.size } else { x.cross };
                    let image = ch.kind == Kind::Image && n.kind == Kind::Block && ch.nat_w > 0;
                    // A flex item that is a compressible image (a
                    // percentage width or `max-width`; CSS Sizing 3
                    // §5.2.2): none either.
                    let (size_pct, limit_pct) = match n.kind {
                        Kind::Row => (ch.size.is_pct(), x.max_main.is_pct()),
                        Kind::Column => (x.cross.is_pct(), x.max_cross.is_pct()),
                        _ => (false, false),
                    };
                    let item = ch.kind == Kind::Image && ch.nat_w > 0 && (size_pct || limit_pct);
                    let ww = match own.fixed() {
                        // A percentage limit resolves against none.
                        _ if item && limit_pct => bw.floor,
                        Some(v) => bw.of(v),
                        // An image in a block: none when compressible, else
                        // its size with no width to fill.
                        None if (image && self.compressible(ci)) || item => bw.floor,
                        None if image => self.replaced(ci, None).0,
                        None => self.min_w(wk, ci),
                    };
                    // Within its px limits, as a contribution is.
                    let (lo, hi) = if row {
                        (x.min_main, x.max_main)
                    } else {
                        (x.min_cross, x.max_cross)
                    };
                    let ww = ww
                        .min(hi.fixed().map_or(i32::MAX, |v| bw.of(v)))
                        .max(lo.fixed().map_or(0, |v| bw.of(v)));
                    let outer = ww + x.margin[1] + x.margin[3];
                    sum += outer;
                    max = max.max(outer);
                    count += 1;
                }
                // A row that wraps is its widest item (CSS flexbox 9.9.1).
                if row && n.flow & (FLOW_WRAP | FLOW_WRAP_REVERSE) == 0 {
                    sum + n.gap.max(0) * (count - 1).max(0)
                } else {
                    max
                }
            }
        };
        w + eh
    }

    /// The height of grid `i`'s rows when its content box is `w` wide.
    fn grid_height(&self, i: usize, w: i32) -> i32 {
        let g = &self.nodes[i];
        let count = match self.win(i) {
            Some(win) => win.total,
            None => {
                let mut k = 0;
                let mut c = g.first;
                while c != NONE {
                    if self.in_flow(c as usize) {
                        k += 1;
                    }
                    c = self.nodes[c as usize].next;
                }
                k
            }
        };
        if count == 0 {
            return 0;
        }
        let (cols, _, cell_h) = grid_tracks(g, w, count);
        let rows = (count + cols - 1) / cols.max(1);
        rows * (cell_h + g.gap.max(0)) - g.gap.max(0)
    }

    /// Every child of a stack gets its content box, less its margins.
    fn place_stack(&mut self, i: usize) {
        let content = self.content_box(i);
        let clip = self.child_clip(i);
        let mut c = self.nodes[i].first;
        while c != NONE {
            if self.in_flow(c as usize) {
                let m = self.ext_of(c as usize).margin;
                self.set_child(c as usize, content.inset4(m), clip);
            }
            c = self.nodes[c as usize].next;
        }
    }

    /// Emit the draw list: each visible node's background, then its
    /// borders, snapped to whole pixels, then its image or text, in tree
    /// order, each limited to its clip. `k` is the device pixel ratio:
    /// layout is in CSS pixels, the draw list in device pixels, so every
    /// box is scaled by `k` (eighths, `draw::dev`) and text drawn from the
    /// strike for its size at `k`.
    pub fn paint(&self, wk: &Work, list: &mut DrawList, k: i32) {
        #[cfg(feature = "smil")]
        {
            list.now = self.now;
        }
        // The groups open (`Op::Begin`): each node, and how many it opened.
        let mut open = Arr([(0u16, 0u8); MAX_OPEN]);
        let mut nopen = 0;
        // Blocks of text whose lines paint as their atomic inlines come
        // (`paint_text`): each node, and its lines painted so far.
        let mut held = Arr([(0u16, 0u32); MAX_HELD]);
        let mut nheld = 0;
        // The order, then `NONE`: the end, which closes everything.
        for entry in self.order[..self.order_len].iter().copied().chain([NONE]) {
            let i = (entry & ID_MASK) as usize;
            // Close what `i` is not in, the deeper first: a group, or a
            // block of text, its lines left painted (`i` is not in its
            // flow: past it, or positioned or a context inside it).
            loop {
                let g = if nopen > 0 { open[nopen - 1].0 } else { 0 };
                let (h, _) = if nheld > 0 { held[nheld - 1] } else { (0, 0) };
                if nheld > 0 && h >= g {
                    if entry != NONE && self.flows_in(i, h as usize) {
                        break;
                    }
                    nheld -= 1;
                    self.paint_text(wk, h as usize, list, k, &mut held[nheld].1, NO_ATOM);
                } else if nopen > 0 && (entry == NONE || !self.within(i, g as usize)) {
                    nopen -= 1;
                    for _ in 0..open[nopen].1 {
                        list.push(Op::End);
                    }
                } else {
                    break;
                }
            }
            if entry == NONE {
                break;
            }
            // An atomic inline of the block of text held: its lines
            // through the atomic inline's paint first.
            if nheld > 0 {
                let mut p = self.nodes[i].parent;
                while p != NONE && self.nodes[p as usize].kind == Kind::Run {
                    p = self.nodes[p as usize].parent;
                }
                if p == held[nheld - 1].0 {
                    self.paint_text(wk, p as usize, list, k, &mut held[nheld - 1].1, i);
                }
            }
            let n = &self.nodes[i];
            if n.hidden || n.kind == Kind::Run || PAGED && self.off_band(i) {
                continue;
            }
            if entry & (CONTENT_ONLY | BOX_ONLY) == 0 && self.group(i) && nopen < MAX_OPEN {
                let x = self.ext_of(i);
                let clip = n.clip_rect.scaled(k).snapped();
                let mut opened = 0;
                if x.opacity != 255 {
                    let bounds = clip.intersect(self.vp.scaled(k).snapped());
                    list.push(Op::Begin {
                        kind: FX_LAYER,
                        alpha: x.opacity,
                        rect: bounds,
                        clip,
                    });
                    opened += 1;
                }
                if x.cp != 0 {
                    list.push(Op::Begin {
                        kind: FX_SAVE,
                        alpha: 255,
                        rect: clip,
                        clip,
                    });
                    list.push(self.clip_op(i, k));
                    opened += 1;
                }
                #[cfg(feature = "groups")]
                if x.mask != 0 {
                    self.paint_mask(list, i, x, clip, k);
                    opened += 1;
                }
                if x.xf != 0 {
                    list.push(Op::Begin {
                        kind: FX_SAVE,
                        alpha: 255,
                        rect: clip,
                        clip,
                    });
                    list.push(Op::Transform(self.device_matrix(i, k)));
                    opened += 1;
                }
                open[nopen] = (i as u16, opened);
                nopen += 1;
            }
            // Its text, held (above).
            let text = n.kind == Kind::Text && entry & BOX_ONLY == 0;
            // Past MAX_HELD (the compiler refuses it) unpainted.
            if text && nheld < MAX_HELD {
                held[nheld] = (i as u16, 0);
                nheld += 1;
            }
            if entry & CONTENT_ONLY != 0 {
                continue;
            }
            let clip = n.clip_rect.scaled(k).snapped();
            let x = self.ext_of(i);
            if x.sh != 0 {
                self.paint_shadows(list, i, x, clip, k, false);
            }
            let one_colour = x.border_color.iter().all(|&c| c == x.border_color[0]);
            // A gradient is on a box without rounded corners (the compiler
            // refuses both): its ring of sides in several colours still
            // joins on the diagonals.
            let rings = x.radius != [0; 4] || (x.border != [0; 4] && !one_colour);
            let inset = x.sh != 0 && {
                let l = last_of(&self.shadows, x.sh as usize);
                l.iter().any(|h| h.inset)
            };
            if rings && x.grad == 0 {
                if inset {
                    // The background, the inset shadows, then the border.
                    let bare = Ext {
                        border: [0; 4],
                        ..*x
                    };
                    paint_rounded(list, n, &bare, clip, k);
                    self.paint_shadows(list, i, x, clip, k, true);
                    let mut edge = *n;
                    edge.bg = Rgba::NONE;
                    paint_rounded(list, &edge, x, clip, k);
                } else {
                    paint_rounded(list, n, x, clip, k);
                }
            } else {
                // An opaque gradient hides the colour under it (which a
                // transformed box would show at its edges).
                let hidden = x.grad != 0 && {
                    let g = last_of(&self.grads, x.grad as usize);
                    super::draw::fixed::at(&g.stops, ..(g.n as usize).min(MAX_STOPS))
                        .iter()
                        .all(|s| s.at.kind & STOP_HINT != 0 || s.c[3] == 255)
                };
                // A raster layer (`GK_IMAGE`): its `background-clip`
                // cuts the colour too.
                #[cfg(feature = "raster")]
                let layer = (x.grad != 0)
                    .then(|| *last_of(&self.grads, x.grad as usize))
                    .filter(|g| g.geo.kind & 3 == GK_IMAGE);
                #[cfg(feature = "raster")]
                let cut = layer.map_or(0, |g| g.geo.a >> BG_CLIP & 3);
                #[cfg(not(feature = "raster"))]
                let cut = 0;
                if n.bg.3 != 0 && !hidden {
                    let r = bg_box(n.rect, x, cut).scaled(k).snapped().intersect(clip);
                    if !r.is_empty() {
                        list.push(Op::FillRect(r, n.bg));
                    }
                }
                if x.grad != 0 {
                    let g = last_of(&self.grads, x.grad as usize);
                    let area = clip.intersect(self.vp.scaled(k).snapped());
                    #[cfg(feature = "raster")]
                    if let Some(g) = layer {
                        let vp = self.vp;
                        paint_layer(list, &g, (n.rect, vp), x, area, k, (n.pixelated, n.fg));
                    } else {
                        paint_gradient(list, g, n.rect, x, area, k);
                    }
                    #[cfg(not(feature = "raster"))]
                    paint_gradient(list, g, n.rect, x, area, k);
                }
                if inset {
                    self.paint_shadows(list, i, x, clip, k, true);
                }
                if rings {
                    let mut edge = *n;
                    edge.bg = Rgba::NONE;
                    paint_rounded(list, &edge, x, clip, k);
                } else if x.dash != 0 && x.dash != super::document::BORDER_RELIEF {
                    let o = n.rect.scaled(k).snapped();
                    let i = n.rect.inset4(x.border).scaled(k).snapped();
                    let dotted = x.dash == super::document::DASH_DOTTED;
                    super::draw::dashed_border(list, o, i, dotted, x.border_color[0], clip);
                } else if x.border != [0; 4] {
                    paint_border(list, n.rect, x, clip, k);
                }
            }
            if n.kind == Kind::Image && n.picture && n.image & RASTER != 0 {
                // Scaled to fill the content box (`object-fit: fill`);
                // nothing until the session holds its pixels.
                list.push(Op::Image {
                    rect: self.content_box(i).scaled(k),
                    clip: n.clip_rect.scaled(k),
                    key: super::images::raster_key((n.image >> 16 & 0x7FFF) as usize),
                    smooth: !n.pixelated,
                });
            } else if n.kind == Kind::Image && n.picture {
                // Its origin snapped to device pixels, as the reference browser snaps an
                // image's destination, in the space of the translations it
                // is under (a `transform` moves the snapped picture by its
                // exact amount).
                let r = self.content_box(i).scaled(k);
                let (tx, ty) = self.translated(i);
                let (dx, dy) = (dev(tx, k), dev(ty, k));
                list.push(Op::Picture {
                    rect: Rect {
                        x: snap(r.x - dx) + dx,
                        y: snap(r.y - dy) + dy,
                        ..r
                    },
                    clip: n.clip_rect.scaled(k),
                    id: n.image as u16,
                    k: k as u8,
                    color: n.fg,
                });
            } else if n.kind == Kind::Image && n.image != 0 {
                let mut r = self.content_box(i);
                if n.contain && n.nat_w > 0 && n.nat_h > 0 {
                    // The largest rectangle of the image's aspect that fits.
                    let (iw, ih) = (n.nat_w as i64, n.nat_h as i64);
                    let (bw, bh) = (r.w as i64, r.h as i64);
                    let (w, h) = if bw * ih <= bh * iw {
                        (bw, bw * ih / iw.max(1))
                    } else {
                        (bh * iw / ih.max(1), bh)
                    };
                    r = Rect {
                        x: r.x + ((bw - w) / 2) as i32,
                        y: r.y + ((bh - h) / 2) as i32,
                        w: w as i32,
                        h: h as i32,
                    };
                }
                list.push(Op::Image {
                    rect: r.scaled(k),
                    clip: n.clip_rect.scaled(k),
                    key: n.image,
                    smooth: !n.pixelated,
                });
            }
        }
    }

    /// Whether node `i` is in the flow of block of text `t` (`paint`): in
    /// it, under no positioned box or stacking context but a picture's.
    fn flows_in(&self, mut i: usize, t: usize) -> bool {
        while i != t {
            let n = &self.nodes[i];
            if n.parent == NONE
                || (n.position != Position::Static || self.context(i)) && !self.in_picture(i)
            {
                return false;
            }
            i = n.parent as usize;
        }
        true
    }
}

/// No atomic inline: `paint_text` paints every line left.
const NO_ATOM: usize = usize::MAX;

/// Groups open at once while painting (deeper ones draw as none; the
/// compiler refuses them).
const MAX_OPEN: usize = 8;

/// What the paint-order walk (`Tree::stack_order`) does next.
#[derive(Clone, Copy)]
enum Paint {
    /// A stacking context's child contexts below its flow (above it,
    /// `true`) after the one given.
    Around(usize, bool, u16),
    /// A box's flow, its content (`true`) after its boxes, from the node
    /// given.
    Flow(usize, bool, usize),
    /// A context's positioned boxes and contexts at 0, from the node
    /// given.
    Level(usize, usize),
}

/// One axis of an absolutely positioned box: its size and where it
/// starts, from its offsets from the containing block's edges (`start`
/// and `end`, `None` for `auto`), its own size, its limits, its content's
/// size, the block (`cb0`, `cb`), the static position and its margins;
/// `rtl` where the axis is the inline axis of a right-to-left containing
/// block, which solves an over-constrained box from its end.
#[allow(
    clippy::too_many_arguments,
    reason = "one axis of CSS's absolute placement"
)]
fn abs_axis(
    start: Option<i32>,
    end: Option<i32>,
    own: Option<i32>,
    lo: Option<i32>,
    hi: Option<i32>,
    nat: i32,
    cb0: i32,
    cb: i32,
    stat: (i32, i32, Align),
    ms: i32,
    me: i32,
    auto: (bool, bool),
    rtl: bool,
    vert: bool,
) -> (i32, i32) {
    let raw = match (own, start, end) {
        (Some(v), _, _) => v,
        (None, Some(s), Some(e)) => cb - s - e - ms - me,
        _ => nat,
    };
    let limited = raw.min(hi.unwrap_or(i32::MAX)).max(lo.unwrap_or(0));
    let size = limited.max(0);
    // A size its limits changed is solved again as that size (CSS 2.1
    // §10.4, §10.7), so auto margins share what it leaves (WPT
    // `absolute-non-replaced-width-025`).
    let sized = own.is_some() || limited != raw;
    let pos = match (start, end) {
        // Both offsets and the size: auto margins take what is left (CSS
        // 2.1 §10.3.7, §10.6.4), half each when both are, none when it is
        // negative across (down, half of it even then).
        (Some(s), Some(e)) if sized && (auto.0 || auto.1) => {
            let free = cb - s - e - ms - me - size;
            cb0 + s
                + ms
                + match auto {
                    (true, true) if vert => free / 2,
                    (true, true) if rtl && free < 0 => free,
                    (true, true) => free.max(0) / 2,
                    (true, false) => free,
                    _ => 0,
                }
        }
        (Some(_), Some(e)) if sized && rtl => cb0 + cb - e - me - size,
        (Some(s), _) => cb0 + s + ms,
        (None, Some(e)) => cb0 + cb - e - me - size,
        _ => {
            let (s0, len, align) = stat;
            let free = len - ms - me - size;
            s0 + ms
                + match align {
                    Align::Center => free / 2,
                    Align::End => free,
                    _ => 0,
                }
        }
    };
    (size, pos)
}

/// A grid's columns for a content box `w` wide holding `count` cells: how
/// many, the width they share (column `k` spans the cumulative shares
/// `avail * k / cols .. avail * (k + 1) / cols`), and the row height.
/// Every divisor is kept provably non-zero with `.max(1)`: a PIC module
/// links no panic runtime, and the native linker rejects the
/// division-by-zero path that wasm tolerates.
fn grid_tracks(g: &Node, w: i32, count: i32) -> (i32, i64, i32) {
    let gap = g.gap.max(0);
    let step = (g.min_cell + gap).max(1);
    let cols = ((w + gap) / step).min(count).max(1);
    let avail = (w - gap * (cols - 1)).max(0) as i64;
    let cell_h = if g.cell_h > 0 {
        g.cell_h
    } else {
        (avail / (cols as i64).max(1)) as i32 + g.cell_extra
    };
    (cols, avail, cell_h)
}

/// A node's id from its index (the tree never holds more than `NONE`).
/// What `justify-content` or `align-content` `mode` puts before item or
/// line `k` of `n` from `free` space (CSS Box Alignment 3 §5.1): the
/// `space-*` values fall back to the start when there is none to share
/// (`space-around` and `space-evenly` to `safe center`, as the reference browser does).
fn spread(mode: u8, free: i64, k: usize, n: usize) -> i64 {
    let (k, n) = (k as i64, n as i64);
    match mode {
        JC_END => free,
        JC_BETWEEN if free > 0 && n > 1 => free * k / (n - 1).max(1),
        JC_AROUND if free > 0 => free * (2 * k + 1) / (2 * n).max(1),
        JC_EVENLY if free > 0 => free * (k + 1) / (n + 1).max(1),
        JC_CENTER => free / 2,
        _ => 0,
    }
}

fn clamp(v: i32, lo: i32, hi: i32) -> i32 {
    // CSS: the minimum wins over the maximum.
    v.min(hi).max(lo)
}

/// A box drawn as rings: its background (rounded), then its border, one
/// ring if every side has the same colour, else one per side, the sides
/// meeting on the diagonals between the outer and inner corners. Radii and
/// widths are in whole device pixels (each at most 255).
fn paint_rounded(list: &mut DrawList, n: &Node, x: &Ext, clip: Rect, k: i32) {
    let rect = n.rect.scaled(k).snapped();
    let px = |v: i32| (snap(dev(v, k)) / FX).max(0).min(255) as u8;
    let radii = x.radius.map(px);
    if n.bg.3 != 0 {
        list.push(Op::RoundRect {
            rect,
            clip,
            radii,
            widths: [0; 4],
            side: SIDE_ALL,
            color: n.bg,
        });
    }
    let widths = x.border.map(px);
    if widths == [0; 4] {
        return;
    }
    let c = x.border_color;
    if c.iter().all(|&v| v == c[0]) {
        list.push(Op::RoundRect {
            rect,
            clip,
            radii,
            widths,
            side: SIDE_ALL,
            color: c[0],
        });
        return;
    }
    #[cfg(feature = "relief")]
    if x.dash == super::document::BORDER_RELIEF
        && radii == [0; 4]
        && c[0] == c[3]
        && c[1] == c[2]
        && widths.iter().all(|&w| w == widths[0])
    {
        relief(list, rect, clip, widths, [c[0], c[1]]);
        return;
    }
    for (side, &color) in c.iter().enumerate() {
        if widths[side] != 0 && color.3 != 0 {
            list.push(Op::RoundRect {
                rect,
                clip,
                radii,
                widths,
                side: side as u8,
                color,
            });
        }
    }
}

/// An `inset` or `outset` border without rounded corners, every side
/// `widths` device px, top and left in `c[0]`, right and bottom in `c[1]`,
/// as the reference browser draws it: a corner whose
/// sides differ is drawn a side at a time, each antialiased along the
/// mitre, the corner's own side first (the right at the top right, the
/// left at the bottom left) and the other over it, so the mitre's pixels
/// keep some of what is under the border. As `VideoDraw` rings: the right
/// side down to the bottom side's rows, then top and left, then bottom and
/// right in those rows (`video_draw` takes a ring's sides in ascending
/// order, so each part is a ring of its own). One px sides are whole
/// pixels, the right and bottom sides owning the corners they meet.
#[cfg(feature = "relief")]
fn relief(list: &mut DrawList, rect: Rect, clip: Rect, widths: [u8; 4], c: [Rgba; 2]) {
    let w = widths[0] as i32 * FX;
    let low = Rect {
        y: rect.y + rect.h - w,
        h: w,
        ..rect
    };
    let short = rect.w - w;
    let none = Rect { w: 0, ..rect };
    let parts = if widths[0] == 1 {
        [
            (
                SIDE_ALL,
                c[0],
                Rect {
                    w: short,
                    h: rect.h - w,
                    ..rect
                },
            ),
            (
                SIDE_ALL,
                c[1],
                Rect {
                    x: rect.x + short,
                    w,
                    ..rect
                },
            ),
            (SIDE_ALL, c[1], Rect { w: short, ..low }),
            (0, c[0], none),
            (0, c[0], none),
        ]
    } else {
        [
            (
                1,
                c[1],
                Rect {
                    h: rect.h - w,
                    ..rect
                },
            ),
            (0, c[0], rect),
            (3, c[0], rect),
            (1, c[1], low),
            (2, c[1], low),
        ]
    };
    for (side, color, part) in parts {
        if part.w > 0 {
            list.push(Op::RoundRect {
                rect,
                clip: clip.intersect(part),
                radii: [0; 4],
                widths,
                side,
                color,
            });
        }
    }
}

/// Paint gradient `g` as box `rect`'s background (CSS Backgrounds 3 with
/// its initial `background-*` values: the image is the padding box's
/// size, starts at its corner, repeats, and paints the border box), within
/// `area`: one paint (`gradient::paint`) filling the border box a tile at
/// a time, each tile the padding box moved by its size, its edges on
/// whole device pixels, so every pixel takes the gradient at its centre.
fn paint_gradient(list: &mut DrawList, g: &Gradient, rect: Rect, x: &Ext, area: Rect, k: i32) {
    let area = rect.scaled(k).snapped().intersect(area);
    let pad = rect.inset4(x.border);
    // The padding box in device fx, unrounded.
    let (px, py) = (pad.x as i64 * k as i64 / 8, pad.y as i64 * k as i64 / 8);
    let (w, h) = (pad.w as i64 * k as i64 / 8, pad.h as i64 * k as i64 / 8);
    if area.is_empty() || w <= 0 || h <= 0 {
        return;
    }
    let Some(paint) = gradient::paint(g, w, h, k).and_then(|p| list.add_paint(&p)) else {
        list.overflowed = true;
        return;
    };
    let edge = |v: i64| snap(v.max(i32::MIN as i64 / 2).min(i32::MAX as i64 / 2) as i32);
    for j in -1..=1i64 {
        for i in -1..=1i64 {
            let (ox, oy) = (px + i * w, py + j * h);
            let (x0, y0) = (edge(ox), edge(oy));
            let tile = Rect {
                x: x0,
                y: y0,
                w: edge(ox + w) - x0,
                h: edge(oy + h) - y0,
            }
            .intersect(area);
            if tile.is_empty() {
                continue;
            }
            list.push(Op::Gradient {
                rect: tile,
                clip: area,
                paint,
                ox: ox as i32,
                oy: oy as i32,
            });
        }
    }
}

/// Box `which` of border box `rect`: 0 the border box, 1 the padding
/// box, 2 the content box.
fn bg_box(rect: Rect, x: &Ext, which: i32) -> Rect {
    let mut r = rect;
    if which > 0 {
        r = r.inset4(x.border);
    }
    if which > 1 {
        r = r.inset4(x.pad);
    }
    r
}

/// Raster background layer `g` (`GK_IMAGE`, CSS Backgrounds 3 §3) of box
/// `rect` (the viewport `vp` its `fixed` positioning area), within
/// `area`: the tile's size (§3.9: `contain`, `cover`, or the sizes given,
/// `auto` from the natural size and ratio; `round` fitting a whole number
/// of tiles), its place in the positioning area (§3.6), then one fill of
/// the clip box (along an axis that does not repeat, of the one tile)
/// under a `pattern` paint of the decoded image: its origin on the
/// nearest device pixel, as the reference browser places a background tile, and its
/// size exact, sampled across tile seams as the reference browser samples a repeated
/// image. An image op that draws nothing first defines its resource.
#[cfg(feature = "raster")]
fn paint_layer(
    list: &mut DrawList,
    g: &Gradient,
    (rect, vp): (Rect, Rect),
    x: &Ext,
    area: Rect,
    k: i32,
    (pixelated, fg): (bool, Rgba),
) {
    let geo = &g.geo;
    let a = geo.a;
    // Clip 3: none, a `<mask>`'s (what the box paints past it is masked
    // by it too).
    let which = a >> BG_CLIP & 3;
    let clip = if which == 3 {
        area
    } else {
        bg_box(rect, x, which).scaled(k).snapped().intersect(area)
    };
    let pa = if a & BG_FIXED != 0 {
        vp
    } else {
        bg_box(rect, x, a >> BG_ORIGIN & 3)
    };
    let f = FX as i64;
    let (nw, nh) = (
        (geo.b & 0xFFFF) as i64 * f,
        (geo.b >> 16 & 0xFFFF) as i64 * f,
    );
    let (pw, ph) = (pa.w as i64, pa.h as i64);
    if clip.is_empty() || nw == 0 || nh == 0 {
        return;
    }
    let ratio = |v: i64, num: i64, den: i64| (v * num).checked_div(den).unwrap_or(0);
    let len = |s: Sz, of: i64| match s.kind {
        SZ_PX => Some(s.v as i64),
        SZ_PCT => Some(of * s.v as i64 / 10_000),
        _ => None,
    };
    let (mut tw, mut th) = if a & (BG_CONTAIN | BG_COVER) != 0 {
        // The area wider than the image: `cover` fills its width.
        if (pw * nh > ph * nw) == (a & BG_COVER != 0) {
            (pw, ratio(nh, pw, nw))
        } else {
            (ratio(nw, ph, nh), ph)
        }
    } else {
        match (len(geo.size[0], pw), len(geo.size[1], ph)) {
            (Some(w), Some(h)) => (w, h),
            (Some(w), None) => (w, ratio(nh, w, nw)),
            (None, Some(h)) => (ratio(nw, h, nh), h),
            (None, None) => (nw, nh),
        }
    };
    let (rx, ry) = (a >> BG_RX & 3, a >> BG_RY & 3);
    let round = |t: i64, p: i64| {
        let n = (p + t / 2).checked_div(t).unwrap_or(1).max(1);
        p.checked_div(n).unwrap_or(t)
    };
    // `round` on one axis, `auto` on the other: the ratio is kept.
    let keep = a & (BG_CONTAIN | BG_COVER) == 0;
    if rx == BR_ROUND {
        let w = round(tw, pw);
        if ry != BR_ROUND && keep && geo.size[1].kind == SZ_AUTO {
            th = ratio(th, w, tw);
        }
        tw = w;
    }
    if ry == BR_ROUND {
        let h = round(th, ph);
        if rx != BR_ROUND && keep && geo.size[0].kind == SZ_AUTO {
            tw = ratio(tw, h, th);
        }
        th = h;
    }
    let at = |s: Sz, room: i64| {
        let v = s.v as i64;
        if s.kind == SZ_PCT {
            room * v / 10_000
        } else if s.kind & BG_END != 0 {
            room - v
        } else {
            v
        }
    };
    let d = |v: i64| (v * k as i64 / 8) as i32;
    let (dx, dy) = (
        snap(d(pa.x as i64 + at(geo.at[0], pw - tw))),
        snap(d(pa.y as i64 + at(geo.at[1], ph - th))),
    );
    let (dw, dh) = (d(tw), d(th));
    if dw <= 0 || dh <= 0 {
        return;
    }
    let mut fill = clip;
    if rx == BR_NONE {
        fill = fill.intersect(Rect {
            x: dx,
            w: snap(dx + dw) - dx,
            ..fill
        });
    }
    if ry == BR_NONE {
        fill = fill.intersect(Rect {
            y: dy,
            h: snap(dy + dh) - dy,
            ..fill
        });
    }
    if fill.is_empty() {
        return;
    }
    if a & BG_PICTURE != 0 {
        // A picture (a `mask-image`): a tile at a time, from the one at
        // or before the fill's corner along an axis that repeats, until
        // the fill is covered (or the list is full, which is said).
        let back = |d: i32, f: i32, w: i32, r: i32| {
            if r == BR_NONE {
                d
            } else {
                let q = (f - d).checked_div(w).unwrap_or(0) - (f < d) as i32;
                d + q * w
            }
        };
        let (x0, y0) = (back(dx, fill.x, dw, rx), back(dy, fill.y, dh, ry));
        let mut y = y0;
        while y < fill.y + fill.h && !list.overflowed {
            let mut x = x0;
            while x < fill.x + fill.w && !list.overflowed {
                list.push(Op::Picture {
                    rect: Rect { x, y, w: dw, h: dh },
                    clip: fill,
                    id: (a & 0xFF) as u16,
                    k: k as u8,
                    color: fg,
                });
                x += dw;
            }
            y += dh;
        }
        return;
    }
    let key = super::images::raster_key((a & 0xFF) as usize);
    list.push(Op::Image {
        rect: Rect::ZERO,
        clip: Rect::ZERO,
        key,
        smooth: false,
    });
    let mut p = super::draw::PaintDef::NONE;
    // VideoDraw's PAINT_PATTERN, EXTEND_PAD or EXTEND_REPEAT, and the
    // texel filter (FILTER_NEAREST 0, FILTER_BILINEAR 1).
    p.kind = 3;
    p.extend = (rx != BR_NONE || ry != BR_NONE) as u8;
    p.geo[0] = key as i32;
    p.geo[1] = !pixelated as i32;
    p.m = [
        ((dw as i64) << 16).checked_div(nw).unwrap_or(0) as i32,
        0,
        0,
        ((dh as i64) << 16).checked_div(nh).unwrap_or(0) as i32,
    ];
    let Some(paint) = list.add_paint(&p) else {
        return;
    };
    list.push(Op::Gradient {
        rect: fill,
        clip: area,
        paint,
        ox: dx,
        oy: dy,
    });
}

/// Draw the four sides of `rect`'s border, each in its colour: the strip
/// between the snapped border box and the snapped padding box, so edges
/// meet without a seam. Top and bottom span the corners.
fn paint_border(list: &mut DrawList, rect: Rect, x: &Ext, clip: Rect, k: i32) {
    let o = rect.scaled(k).snapped();
    let i = rect.inset4(x.border).scaled(k).snapped();
    let sides = [
        (
            Rect {
                x: o.x,
                y: o.y,
                w: o.w,
                h: i.y - o.y,
            },
            x.border_color[0],
        ),
        (
            Rect {
                x: i.x + i.w,
                y: i.y,
                w: o.x + o.w - (i.x + i.w),
                h: i.h,
            },
            x.border_color[1],
        ),
        (
            Rect {
                x: o.x,
                y: i.y + i.h,
                w: o.w,
                h: o.y + o.h - (i.y + i.h),
            },
            x.border_color[2],
        ),
        (
            Rect {
                x: o.x,
                y: i.y,
                w: i.x - o.x,
                h: i.h,
            },
            x.border_color[3],
        ),
    ];
    for (r, c) in sides {
        let r = r.intersect(clip);
        if c.3 != 0 && !r.is_empty() {
            list.push(Op::FillRect(r, c));
        }
    }
}

/// Directions for spatial navigation.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Dir {
    Up,
    Down,
    Left,
    Right,
}

impl Tree {
    /// The part of node `id` that can be seen and touched: its box within
    /// its clip.
    fn visible(&self, id: usize) -> Rect {
        let n = &self.nodes[id];
        if n.hidden {
            Rect::ZERO
        } else {
            n.rect.intersect(n.clip_rect)
        }
    }

    /// Whether node `id` can take focus: it has a verb and is shown. It may
    /// be scrolled out of view; focusing it scrolls it in.
    fn interactive(&self, id: usize) -> bool {
        let n = &self.nodes[id];
        n.verb != 0 && !n.hidden && !n.rect.is_empty()
    }

    /// The interactive node under the point `(x, y)` in fx: the topmost
    /// node in paint order whose visible box contains it decides, and the
    /// result is it or its nearest interactive ancestor, so an interactive
    /// node's descendants are part of it and a box painted over it hides
    /// it.
    pub fn hit(&self, x: i32, y: i32) -> u16 {
        let mut k = self.order_len;
        while k > 0 {
            k -= 1;
            let i = (self.order[k] & ID_MASK) as usize;
            let r = self.visible(i);
            // Where the point is in the box's own space, under the
            // transforms around it.
            let Some((lx, ly)) = self.local(i, x, y, true) else {
                continue;
            };
            if r.is_empty() || lx < r.x || lx >= r.x + r.w || ly < r.y || ly >= r.y + r.h {
                continue;
            }
            if !self.hit_testable(i) || !self.in_clip_shapes(i, x, y) {
                continue;
            }
            let mut a = i as u16;
            while a != NONE {
                if self.interactive(a as usize) {
                    return a;
                }
                a = self.nodes[a as usize].parent;
            }
            return NONE;
        }
        NONE
    }

    /// The point `(x, y)` (fx) in node `i`'s space: taken back through
    /// every transform that is not a translation alone on its ancestors,
    /// outermost first, and on `i` itself when `own` (CSS Transforms 1
    /// §6, hit testing in the local coordinate system); `None` where one
    /// is singular (nothing in it is hit).
    #[cfg(not(feature = "hit_shapes"))]
    fn local(&self, _: usize, x: i32, y: i32, _: bool) -> Option<(i32, i32)> {
        Some((x, y))
    }
    #[cfg(feature = "hit_shapes")]
    fn local(&self, i: usize, x: i32, y: i32, own: bool) -> Option<(i32, i32)> {
        let mut chain = Arr([NONE; 8]);
        let mut n = 0;
        let mut a = if own { i as u16 } else { self.nodes[i].parent };
        while a != NONE {
            if self.ext_of(a as usize).xf != 0 && n < chain.len() {
                chain[n] = a;
                n += 1;
            }
            a = self.nodes[a as usize].parent;
        }
        let (mut px, mut py) = (x as i64, y as i64);
        for &a in chain[..n].iter().rev() {
            let m = self.device_matrix(a as usize, 8);
            let [ma, mb, mc, md, tx, ty] = m;
            let [ma, mb, mc, md, tx, ty] = [
                ma as i64, mb as i64, mc as i64, md as i64, tx as i64, ty as i64,
            ];
            let det = (ma * md - mb * mc) >> 16;
            let (dx, dy) = (px - tx, py - ty);
            px = (md * dx - mc * dy).checked_div(det)?;
            py = (ma * dy - mb * dx).checked_div(det)?;
        }
        Some((px as i32, py as i32))
    }

    /// Whether `(x, y)` (fx) is inside every `clip-path` shape on `i` and
    /// its ancestors, each taken in the space its box is placed in, before
    /// its own transform (a polygon's path is the vectors
    /// section's, which the tree does not hold: its border box stands for
    /// it).
    #[cfg(not(feature = "hit_shapes"))]
    fn in_clip_shapes(&self, _: usize, _: i32, _: i32) -> bool {
        true
    }
    #[cfg(feature = "hit_shapes")]
    fn in_clip_shapes(&self, i: usize, x: i32, y: i32) -> bool {
        let mut a = i as u16;
        while a != NONE {
            if self.ext_of(a as usize).cp != 0 {
                let Some((px, py)) = self.local(a as usize, x, y, false) else {
                    return false;
                };
                if let Op::ClipShape { rect: r, rx, ry } = self.clip_op(a as usize, 8) {
                    if !in_rrect(r, rx, ry, px, py) {
                        return false;
                    }
                }
            }
            a = self.nodes[a as usize].parent;
        }
        true
    }

    /// The interactive node with this verb and argument, or `NONE`.
    pub fn find(&self, verb: u32, arg: u16) -> u16 {
        if verb == 0 {
            return NONE;
        }
        for i in 0..self.len {
            if self.nodes[i].verb == verb && self.nodes[i].arg == arg && self.interactive(i) {
                return i as u16;
            }
        }
        NONE
    }

    /// Whether the tree shows a held key with this verb (for a gamepad
    /// verb: a pad is on screen).
    pub fn has_held(&self, verb: u32) -> bool {
        self.nodes[..self.len]
            .iter()
            .any(|n| n.hold && n.verb == verb && !n.hidden)
    }

    /// Where focus starts when nothing is focused: the first interactive
    /// node marked `autofocus`, else the first interactive node, else
    /// `NONE`.
    pub fn initial_focus(&self) -> u16 {
        let mut first = NONE;
        for i in 0..self.len {
            if self.interactive(i) {
                if self.nodes[i].autofocus {
                    return i as u16;
                }
                if first == NONE {
                    first = i as u16;
                }
            }
        }
        first
    }

    /// The interactive node to move to from `from` in direction `dir`, or
    /// `NONE` when there is none that way.
    ///
    /// A candidate must lie wholly beyond `from`'s edge in that direction.
    /// Among those, the nearest wins, scoring the gap along the direction
    /// plus twice the offset between centres across it, so a node in line
    /// beats a nearer one off to the side. Ties go to the earlier node.
    pub fn navigate(&self, from: u16, dir: Dir) -> u16 {
        if from == NONE || from as usize >= self.len {
            return NONE;
        }
        let f = self.nodes[from as usize].rect;
        let mut best = NONE;
        let mut best_score = i64::MAX;
        for i in 0..self.len {
            if i == from as usize || !self.interactive(i) {
                continue;
            }
            let c = self.nodes[i].rect;
            let (gap, across) = match dir {
                Dir::Right => (c.x - (f.x + f.w), centre(c.y, c.h) - centre(f.y, f.h)),
                Dir::Left => (f.x - (c.x + c.w), centre(c.y, c.h) - centre(f.y, f.h)),
                Dir::Down => (c.y - (f.y + f.h), centre(c.x, c.w) - centre(f.x, f.w)),
                Dir::Up => (f.y - (c.y + c.h), centre(c.x, c.w) - centre(f.x, f.w)),
            };
            if gap < 0 {
                continue;
            }
            let score = gap as i64 + 2 * (across as i64).abs();
            if score < best_score {
                best_score = score;
                best = i as u16;
            }
        }
        best
    }

    /// Draw a text field's caret before character `caret` (its end when
    /// `None`), one CSS pixel wide and as tall as its content box, in its
    /// text colour; and, when `anchor` differs from the caret, the selection
    /// between them under a band of that colour. Within its clip.
    pub fn paint_caret(
        &self,
        wk: &Work,
        list: &mut DrawList,
        id: u16,
        caret: Option<u32>,
        anchor: Option<u32>,
        k: i32,
    ) {
        if id == NONE || id as usize >= self.len || self.nodes[id as usize].edit == 0 {
            return;
        }
        let i = id as usize;
        let n = &self.nodes[i];
        let content = self.content_box(i);
        let end = self.item_count(i);
        let at = |c: u32| content.x + self.pen_before(wk, i, c.min(end));
        let clip = n.clip_rect.scaled(k).snapped();
        let c = caret.unwrap_or(end);
        if let Some(a) = anchor.filter(|&a| a != c) {
            let (lo, hi) = (at(a.min(c)), at(a.max(c)));
            let band = Rect {
                x: lo,
                y: content.y,
                w: hi - lo,
                h: content.h,
            };
            let r = band.scaled(k).snapped().intersect(clip);
            if !r.is_empty() {
                list.push(Op::FillRect(r, Rgba(n.fg.0, n.fg.1, n.fg.2, 0x50)));
            }
        }
        let x = at(c).min(content.x + content.w - FX).max(content.x);
        let caret = Rect {
            x,
            y: content.y,
            w: FX,
            h: content.h,
        };
        let r = caret.scaled(k).snapped().intersect(clip);
        if !r.is_empty() {
            list.push(Op::FillRect(r, n.fg));
        }
    }

    /// The text of node `id` and its descendants, in document order, a node
    /// at a time.
    pub fn subtree_text(&self, id: u16, mut f: impl FnMut(&[u8])) {
        if id == NONE || id as usize >= self.len {
            return;
        }
        // Depth first with no recursion: down to the first child, else on
        // to the next sibling, else up until there is one.
        let mut at = id;
        loop {
            let n = &self.nodes[at as usize];
            if n.text_len > 0 {
                f(self.text_of(n));
            }
            if n.first != NONE {
                at = n.first;
                continue;
            }
            loop {
                if at == id {
                    return;
                }
                let n = &self.nodes[at as usize];
                if n.next != NONE {
                    at = n.next;
                    break;
                }
                at = n.parent;
                if at == NONE {
                    return;
                }
            }
        }
    }

    /// Draw a focus ring of `width` fx just outside node `id`'s box, as a
    /// CSS outline is, within the node's clip.
    pub fn paint_focus(&self, list: &mut DrawList, id: u16, width: i32, color: Rgba, k: i32) {
        if id == NONE || id as usize >= self.len {
            return;
        }
        let n = &self.nodes[id as usize];
        let w = snap(dev(width.max(0), k));
        let r = n.rect.scaled(k).snapped().inset(-w);
        let clip = n.clip_rect.scaled(k).snapped();
        let edges = [
            Rect {
                x: r.x,
                y: r.y,
                w: r.w,
                h: w,
            },
            Rect {
                x: r.x,
                y: r.y + r.h - w,
                w: r.w,
                h: w,
            },
            Rect {
                x: r.x,
                y: r.y + w,
                w,
                h: r.h - 2 * w,
            },
            Rect {
                x: r.x + r.w - w,
                y: r.y + w,
                w,
                h: r.h - 2 * w,
            },
        ];
        for e in edges {
            let e = e.intersect(clip);
            if !e.is_empty() {
                list.push(Op::FillRect(e, color));
            }
        }
    }
}

impl Tree {
    /// The topmost node under `(x, y)` in fx whose visible box holds it,
    /// in paint order, or `NONE`.
    fn top_at(&self, x: i32, y: i32) -> u16 {
        let mut k = self.order_len;
        while k > 0 {
            k -= 1;
            let i = (self.order[k] & ID_MASK) as usize;
            let r = self.visible(i);
            if x >= r.x && x < r.x + r.w && y >= r.y && y < r.y + r.h {
                return i as u16;
            }
        }
        NONE
    }

    /// The scroll container a wheel or drag at `(x, y)` in fx moving
    /// `(dx, dy)` (toward the end: positive is down and right) scrolls:
    /// along the scroll chain from the topmost node there (its scroll
    /// container ancestors, innermost first, then the viewport; a fixed
    /// box's chain goes straight to the viewport), the first that the user
    /// can scroll on an axis of the motion and that has room that way. A
    /// container at its edge passes the motion on unless its
    /// `overscroll-behavior` on that axis stops the chain (CSS Overscroll
    /// Behavior 1 §3). With `any`, the first the user can scroll that way
    /// at all, room or not. Its key (`ROOT_SCROLL` for the viewport), or 0.
    pub fn scroll_target(&self, x: i32, y: i32, dx: i32, dy: i32, any: bool) -> u32 {
        let moves = |flags: u8, sx: i32, mx: i32, sy: i32, my: i32| {
            // Right to left, `mx` is negative and offsets run up to 0.
            let (lo, hi) = (mx.min(0), mx.max(0));
            let ax = dx != 0 && flags & NO_X == 0 && hi > lo;
            let ay = dy != 0 && flags & NO_Y == 0 && my > 0;
            if any {
                return ax || ay;
            }
            (ax && ((dx > 0 && sx < hi) || (dx < 0 && sx > lo)))
                || (ay && ((dy > 0 && sy < my) || (dy < 0 && sy > 0)))
        };
        let mut j = self.top_at(x, y);
        while j != NONE {
            let n = &self.nodes[j as usize];
            if n.position == Position::Fixed {
                break;
            }
            if n.scroll_key != 0 && !n.hidden {
                if moves(
                    n.overflow,
                    n.scroll_x,
                    n.scroll_max_x,
                    n.scroll,
                    n.scroll_max,
                ) {
                    return n.scroll_key;
                }
                let stop =
                    (dx != 0 && n.overflow & STOP_X != 0) || (dy != 0 && n.overflow & STOP_Y != 0);
                if stop {
                    return 0;
                }
            }
            j = n.parent;
        }
        if moves(
            self.vp_flags,
            self.vp_x,
            self.vp_max_x,
            self.vp_y,
            self.vp_max_y,
        ) {
            ROOT_SCROLL
        } else {
            0
        }
    }

    /// The scroll container with `key` (`ROOT_SCROLL`, the viewport), as
    /// laid out: what it does not do (`NO_X` and the rest), its offsets
    /// applied and the largest they could be, `(flags, x, max_x, y,
    /// max_y)`; `None` when the tree has none.
    pub fn scroll_state(&self, key: u32) -> Option<(u8, i32, i32, i32, i32)> {
        if key == ROOT_SCROLL {
            return Some((
                self.vp_flags,
                self.vp_x,
                self.vp_max_x,
                self.vp_y,
                self.vp_max_y,
            ));
        }
        self.nodes[..self.len]
            .iter()
            .find(|n| n.scroll_key == key && !n.hidden)
            .map(|n| {
                (
                    n.overflow,
                    n.scroll_x,
                    n.scroll_max_x,
                    n.scroll,
                    n.scroll_max,
                )
            })
    }

    /// Change the offsets of the scroll container holding node `id` (or,
    /// with none, the viewport's, unless the node is fixed) so the node is
    /// inside its scrollport, on both axes. Returns whether an offset
    /// changed; the tree must then be laid out again.
    pub fn reveal(&self, id: u16, scrolls: &mut Scrolls) -> bool {
        if id == NONE || id as usize >= self.len {
            return false;
        }
        let r = self.nodes[id as usize].rect;
        // One axis: the offset that brings `[at, at + len)` inside `[v0,
        // v0 + vlen)`, within `[0, max]`.
        let into = |off: i32, at: i32, len: i32, v0: i32, vlen: i32, max: i32| {
            let off = if at < v0 {
                off - (v0 - at)
            } else if at + len > v0 + vlen {
                off + (at + len) - (v0 + vlen)
            } else {
                off
            };
            span(off, max)
        };
        let mut p = self.nodes[id as usize].parent;
        let mut fixed = self.nodes[id as usize].position == Position::Fixed;
        while p != NONE {
            let n = &self.nodes[p as usize];
            fixed |= n.position == Position::Fixed;
            if n.scroll_key != 0 {
                let view = self.content_box(p as usize);
                let y = into(n.scroll, r.y, r.h, view.y, view.h, n.scroll_max);
                let x = into(n.scroll_x, r.x, r.w, view.x, view.w, n.scroll_max_x);
                if (x, y) != (n.scroll_x, n.scroll) {
                    scrolls.set_xy(n.scroll_key, x, y);
                    return true;
                }
                return false;
            }
            p = n.parent;
        }
        if fixed {
            return false;
        }
        let v = self.vp;
        let y = into(self.vp_y, r.y, r.h, v.y, v.h, self.vp_max_y);
        let x = into(self.vp_x, r.x, r.w, v.x, v.w, self.vp_max_x);
        if (x, y) != (self.vp_x, self.vp_y) {
            scrolls.set_xy(ROOT_SCROLL, x, y);
            return true;
        }
        false
    }

    /// Paint the overlay scrollbars of the scroll container with `key`
    /// (`ROOT_SCROLL`, the viewport) while it is being scrolled
    /// (`Interaction::scrolling`): a thumb on each axis it overflows, inside
    /// its scrollport's end edges, taking no layout space (CSS leaves the
    /// scrollbar to the user agent; Prism's are overlay scrollbars, as the
    /// The reference browser oracle's are). None with `scrollbar-width: none`.
    pub fn paint_scrollbar(&self, list: &mut DrawList, key: u32, k: i32) {
        if key == 0 {
            return;
        }
        // A right-to-left container's vertical thumb is at its left
        // (the reference browser: a scroll container's scrollbar side is its direction's).
        let (port, clip, rtl) = if key == ROOT_SCROLL {
            (self.vp, self.vp, false)
        } else {
            match self.nodes[..self.len]
                .iter()
                .position(|n| n.scroll_key == key && !n.hidden)
            {
                Some(i) => (
                    self.padding_box(i),
                    self.nodes[i].clip_rect,
                    cfg!(feature = "bidi_layout") && self.nodes[i].dir & DIR_RTL != 0,
                ),
                None => return,
            }
        };
        let Some((flags, x, mx, y, my)) = self.scroll_state(key) else {
            return;
        };
        if flags & NO_BAR != 0 {
            return;
        }
        // A thumb as long as the share of the content in view (at least
        // 16 px), 6 px thick, 2 px in from the edges.
        let (thick, inset) = (6 * FX, 2 * FX);
        let thumb = |len: i32, off: i32, max: i32| {
            let track = len - 2 * inset;
            let t = (track as i64 * len as i64)
                .checked_div(len as i64 + max as i64)
                .unwrap_or(0) as i32;
            let t = t.max(16 * FX).min(track);
            let at = ((track - t) as i64 * off as i64)
                .checked_div(max as i64)
                .unwrap_or(0) as i32;
            (at + inset, t)
        };
        let color = Rgba(0x80, 0x80, 0x80, 0xB0);
        let clip = clip.intersect(port);
        if my > 0 && flags & NO_Y == 0 {
            let (at, t) = thumb(port.h, y, my);
            let r = Rect {
                x: port.x + if rtl { inset } else { port.w - inset - thick },
                y: port.y + at,
                w: thick,
                h: t,
            };
            let r = r.intersect(clip).scaled(k).snapped();
            if !r.is_empty() {
                list.push(Op::FillRect(r, color));
            }
        }
        if mx != 0 && flags & NO_X == 0 {
            // Right to left, offsets run from `mx` (negative) up to 0.
            let (at, t) = if mx < 0 {
                thumb(port.w, x - mx, -mx)
            } else {
                thumb(port.w, x, mx)
            };
            let r = Rect {
                x: port.x + at,
                y: port.y + port.h - inset - thick,
                w: t,
                h: thick,
            };
            let r = r.intersect(clip).scaled(k).snapped();
            if !r.is_empty() {
                list.push(Op::FillRect(r, color));
            }
        }
    }

    /// The offsets `(x, y)` applied to the scroll container with `key`
    /// (`ROOT_SCROLL`, the viewport), if the tree has one.
    pub fn scroll_of(&self, key: u32) -> Option<(i32, i32)> {
        self.scroll_state(key).map(|(_, x, _, y, _)| (x, y))
    }
}

/// Offset `x` within what a scroll container allows: `[0, m]`, or `[m, 0]`
/// for a right-to-left one's across (`m` negative, `scroll_ends`).
pub fn span(x: i32, m: i32) -> i32 {
    x.max(m.min(0)).min(m.max(0))
}

pub const MAX_SCROLLS: usize = 8;

/// Scroll offsets, in fx, by container key (`ROOT_SCROLL` for the
/// viewport), vertical and across. Held by whoever owns the interaction
/// state, so offsets survive the tree being rebuilt.
#[derive(Clone, Copy, Default)]
pub struct Scrolls {
    keys: Arr<u32, MAX_SCROLLS>,
    offs: Arr<i32, MAX_SCROLLS>,
    offs_x: Arr<i32, MAX_SCROLLS>,
    len: usize,
    /// The wheel or drag that last scrolled a container, which the next
    /// layout snaps after (`snap.rs`); a layout's `sync` spends it.
    #[cfg(feature = "snap")]
    pub intent: Intent,
}

impl Scrolls {
    /// The vertical offset of `key`.
    pub fn get(&self, key: u32) -> i32 {
        self.get_xy(key).1
    }

    /// Both offsets of `key`, `(x, y)`.
    pub fn get_xy(&self, key: u32) -> (i32, i32) {
        (0..self.len)
            .find(|&i| self.keys[i] == key)
            .map_or((0, 0), |i| (self.offs_x[i], self.offs[i]))
    }

    /// Set the vertical offset of `key`, keeping its other.
    pub fn set(&mut self, key: u32, off: i32) {
        let x = self.get_xy(key).0;
        self.set_xy(key, x, off);
    }

    pub fn set_xy(&mut self, key: u32, x: i32, y: i32) {
        if let Some(i) = (0..self.len).find(|&i| self.keys[i] == key) {
            self.offs[i] = y;
            self.offs_x[i] = x;
        } else if self.len < MAX_SCROLLS {
            self.keys[self.len] = key;
            self.offs[self.len] = y;
            self.offs_x[self.len] = x;
            self.len += 1;
        }
    }

    /// Keep only the containers `t` has, at the offsets it applied, so an
    /// over-scroll does not accumulate and a container that comes back
    /// starts at the top.
    pub fn sync(&mut self, t: &Tree) {
        let mut j = 0;
        for i in 0..self.len {
            if let Some((x, y)) = t.scroll_of(self.keys[i]) {
                self.keys[j] = self.keys[i];
                self.offs[j] = y;
                self.offs_x[j] = x;
                j += 1;
            }
        }
        self.len = j;
        #[cfg(feature = "snap")]
        if !self.intent.hold {
            self.intent = Intent::default();
        }
    }
}

/// Items a windowed list instantiates before its first layout has
/// measured it.
pub const DEFAULT_WINDOW: i32 = 8;

/// The items each windowed list instantiates, by its container's scroll
/// key: the first and how many. Held with the scroll offsets, so a window
/// survives the tree being rebuilt; a list it does not know gets the
/// first `DEFAULT_WINDOW` items.
///
/// Each also keeps its list's geometry as last laid out (its row pitch,
/// columns, view height and length), so `place` can choose the window for
/// a new scroll offset before the tree is built: a scrolled frame is then
/// built once, not built, laid out and built again for what came into view.
#[derive(Clone, Copy, Default)]
pub struct Windows {
    keys: Arr<u32, MAX_SCROLLS>,
    first: Arr<i32, MAX_SCROLLS>,
    count: Arr<i32, MAX_SCROLLS>,
    pitch: Arr<i32, MAX_SCROLLS>,
    cols: Arr<i32, MAX_SCROLLS>,
    view: Arr<i32, MAX_SCROLLS>,
    total: Arr<i32, MAX_SCROLLS>,
    across: Arr<bool, MAX_SCROLLS>,
    len: usize,
}

/// The items a list of `total` in `cols` columns, rows `pitch` fx apart,
/// needs in view `view` fx tall at offset `scroll`: whole rows, one more on
/// either side.
/// (Divisions checked: a module links no panics; callers pass a positive
/// pitch and columns.)
fn window_at(scroll: i32, view: i32, pitch: i32, cols: i32, total: i32) -> (i32, i32) {
    let div = |a: i32, b: i32| a.checked_div(b).unwrap_or(0);
    let rows = div(total + cols - 1, cols);
    let first_row = (div(scroll, pitch) - 1).max(0);
    let last_row = (div(scroll + view, pitch) + 1).min(rows - 1);
    let first = first_row * cols;
    let end = ((last_row + 1) * cols).min(total);
    (first, (end - first).max(0))
}

impl Windows {
    /// Record list `key`'s geometry from a layout (`Tree::want_windows`).
    fn measure(&mut self, key: u32, pitch: i32, cols: i32, view: i32, total: i32, across: bool) {
        if !(0..self.len).any(|i| self.keys[i] == key) {
            // A list still at its first window, as `get` gives it.
            self.set(key, 0, DEFAULT_WINDOW);
        }
        if let Some(i) = (0..self.len).find(|&i| self.keys[i] == key) {
            self.pitch[i] = pitch;
            self.cols[i] = cols.max(1);
            self.view[i] = view;
            self.total[i] = total;
            self.across[i] = across;
        }
    }

    /// Move each measured window to what is in view at the offsets
    /// `scrolls` now holds, where it does not cover it: a guess from the
    /// last layout, which `instance::compose` checks against the new one
    /// (a list whose rows or length changed is built again).
    pub fn place(&mut self, scrolls: &Scrolls) {
        for i in 0..self.len {
            let (pitch, total) = (self.pitch[i], self.total[i]);
            if pitch <= 0 || total <= 0 {
                continue;
            }
            let cols = self.cols[i].max(1);
            let rows = (total + cols - 1).checked_div(cols).unwrap_or(0);
            let max = (rows * pitch - self.view[i]).max(0);
            let (x, y) = scrolls.get_xy(self.keys[i]);
            let scroll = if self.across[i] { x } else { y }.max(0).min(max);
            let (first, count) = window_at(scroll, self.view[i], pitch, cols, total);
            if first < self.first[i] || first + count > self.first[i] + self.count[i] {
                self.first[i] = first;
                self.count[i] = count;
            }
        }
    }

    pub fn get(&self, key: u32) -> (i32, i32) {
        (0..self.len)
            .find(|&i| self.keys[i] == key)
            .map_or((0, DEFAULT_WINDOW), |i| (self.first[i], self.count[i]))
    }

    pub fn set(&mut self, key: u32, first: i32, count: i32) {
        if let Some(i) = (0..self.len).find(|&i| self.keys[i] == key) {
            self.first[i] = first;
            self.count[i] = count;
        } else if self.len < MAX_SCROLLS {
            self.keys[self.len] = key;
            self.first[self.len] = first;
            self.count[self.len] = count;
            self.len += 1;
        } else {
            // Full: the oldest gives way.
            for i in 1..MAX_SCROLLS {
                self.keys[i - 1] = self.keys[i];
                self.first[i - 1] = self.first[i];
                self.count[i - 1] = self.count[i];
                self.pitch[i - 1] = self.pitch[i];
                self.cols[i - 1] = self.cols[i];
                self.view[i - 1] = self.view[i];
                self.total[i - 1] = self.total[i];
                self.across[i - 1] = self.across[i];
            }
            let last = MAX_SCROLLS - 1;
            self.keys[last] = key;
            self.first[last] = first;
            self.count[last] = count;
            self.pitch[last] = 0;
        }
    }
}

fn centre(p: i32, extent: i32) -> i32 {
    p + extent / 2
}

/// Offset and size across the main axis, within `[cross0, cross0 +
/// cross)` less the margins `ms` and `me`: the node's cross size if it has
/// one, else the whole of it when stretched, else its content's; within
/// its cross limits; then placed by alignment. Nothing is clamped to the
/// space, as CSS does not. When `cross` is not `definite`, percentages
/// behave as `auto` (limits as 0 and none), and a percentage size is not
/// stretched (its computed value is not `auto`).
#[allow(clippy::too_many_arguments, reason = "one item's cross-axis facts")]
fn cross_place(
    align: Align,
    x: &Ext,
    extra: Extra,
    natural: i32,
    cross0: i32,
    cross: i32,
    ms: i32,
    me: i32,
    definite: bool,
) -> (i32, i32) {
    let avail = cross - ms - me;
    let own = x.cross.of_if(cross, definite).map(|v| extra.of(v));
    let size = match own {
        Some(v) => v,
        // An intrinsic size keyword across (`Size::CONTENT`): not
        // stretched, and its limits the content's (`sizing.rs`).
        None if align == Align::Stretch && !x.cross.is_pct() && x.cross != Size::CONTENT => avail,
        None => natural,
    };
    let kw = |s: Size, none: i32| if s == Size::CONTENT { natural } else { none };
    let lo = x
        .min_cross
        .of_if(cross, definite)
        .map_or(kw(x.min_cross, 0), |v| extra.of(v));
    let hi = x
        .max_cross
        .of_if(cross, definite)
        .map_or(kw(x.max_cross, i32::MAX), |v| extra.of(v));
    // Never narrower than its borders and padding (a content box is not
    // negative, CSS 2.1 §10.3.3; WPT `blocks-011`).
    let size = size.min(hi).max(lo).max(extra.floor).max(0);
    let off = match align {
        Align::Start | Align::Stretch | Align::Baseline => ms,
        Align::Center => ms + (avail - size) / 2,
        Align::End => cross - me - size,
    };
    (cross0 + off, size)
}

/// Whether `(x, y)` lies in `r` with every corner rounded `rx` across and
/// `ry` down (all fx), to the pixel.
#[cfg(feature = "hit_shapes")]
fn in_rrect(r: Rect, rx: i32, ry: i32, x: i32, y: i32) -> bool {
    if x < r.x || x >= r.x + r.w || y < r.y || y >= r.y + r.h {
        return false;
    }
    let (rx, ry) = ((rx / FX).max(0) as i64, (ry / FX).max(0) as i64);
    if rx == 0 || ry == 0 {
        return true;
    }
    // From the nearer corner's centre, in px.
    let near = |v: i32, lo: i32, len: i32, rad: i64| {
        let (v, lo, hi) = ((v / FX) as i64, (lo / FX) as i64, ((lo + len) / FX) as i64);
        if v < lo + rad {
            lo + rad - v
        } else if v >= hi - rad {
            v - (hi - rad) + 1
        } else {
            0
        }
    };
    let (dx, dy) = (near(x, r.x, r.w, rx), near(y, r.y, r.h, ry));
    dx == 0 || dy == 0 || (dx * ry) * (dx * ry) + (dy * rx) * (dy * rx) <= (rx * ry) * (rx * ry)
}
