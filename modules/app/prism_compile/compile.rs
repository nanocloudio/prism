//! The compiler proper: HTML and the CSS subset in, a document
//! image (`document.rs`) out, or diagnostics with a source location.
//!
//! Passes, all over fixed arrays (nothing allocates):
//! 1. `html`: elements, attributes and text, entities decoded; linked and
//!    inline stylesheets noted.
//! 2. `css`: rules, selectors and declarations; `@media` conditions as
//!    expressions on the surface.
//! 3. `cascade`: for each element, the rules that match it, in specificity
//!    and source order, each under the condition it matches on (a media
//!    query, a class toggled by `data-class-*`, a `:nth-child` of a template
//!    item). Each becomes a style row; `color` is inherited and a parent's
//!    `align-items` is a child's default, as rows taken from the ancestor.
//! 4. `emit`: nodes in pre-order with their bindings, rows, expressions and
//!    strings, and the admission facts.
//!
//! It admits what the engine does; anything
//! else is an error naming the file, line and column.

use super::document::*;
use super::media;
use super::messages;
use super::profile::{
    self, Profile, C_DEPTH, C_DOC_BYTES, C_EFFECTS, C_EXT, C_FACES, C_FLEX, C_FLOATS, C_FONTS,
    C_GLYPHS, C_IMAGES, C_IMAGE_SIDE, C_ITEMS, C_ITEM_TEXT, C_MEDIA, C_NODES, C_OPS, C_SEGMENT,
    C_SHAPED, C_SPLITS, C_STOPS, C_TEXT,
};
use fluxor_abi::contracts::video_draw as vd;

pub const MEM: usize = 256 * 1024;
pub const MAX_FILES: usize = 16;
/// Files a document reads in all: itself, its stylesheets and its SVGs.
pub const MAX_SOURCES: usize = 48;
/// Pictures (SVGs) one document draws, and the bytes they take.
pub const MAX_PICS: usize = 32;
pub const PIC_OUT: usize = 768 * 1024;
/// Bytes of the vectors section (pictures as paths), and shapes it holds.
pub const VEC_OUT: usize = 256 * 1024;
pub const MAX_VEC_SHAPES: usize = 1024;
/// Picture packs a document draws entries of (`pictures`), and entries a
/// pack the compiler builds (`emit: pictures`) holds.
pub const MAX_PPKS: usize = 4;
pub const MAX_PACK_ENTRIES: usize = 256;
const MAX_VARIANTS: usize = MAX_PICS * 8;
pub const MAX_EL: usize = 1024;
pub const MAX_ATTR: usize = 4096;
pub const MAX_RULES: usize = 512;
pub const MAX_SEL: usize = 1024;
pub const MAX_COMP: usize = 2048;
pub const MAX_SIMPLE: usize = 4096;
pub const MAX_DECL: usize = 4096;
pub const MAX_ROWS: usize = 4096;
pub const XS: usize = 256 * 1024;
pub const OUT: usize = 1024 * 1024;
pub const DIAG: usize = 16 * 1024;
const MAX_MATCH: usize = 64;
const MAX_DEPTH: usize = 64;

const FX: i32 = 64;
/// Most text bytes a bound model value can bring (the model's value text
/// capacity, the same in every profile); an item field brings at most the
/// profile's `item_text`.
const VALUE_TEXT: u32 = 64;
/// What a windowed list needs more of for each item in view, which the
/// surface decides (`H_OPEN`).
const WINDOWED: u32 = 1 << C_NODES
    | 1 << C_TEXT
    | 1 << C_EXT
    | 1 << C_SPLITS
    | 1 << C_FLEX
    | 1 << C_OPS
    | 1 << C_GLYPHS
    | 1 << C_EFFECTS
    | 1 << C_ITEMS
    | 1 << C_SHAPED
    | 1 << C_IMAGES;
const _: () = assert!(CAPACITIES == profile::CAPACITIES);

/// Raise recorded capacity `k` to `v`.
fn most(caps: &mut [u32; CAPACITIES], k: usize, v: u32) {
    caps[k] = caps[k].max(v);
}

/// Whether a style row gives its node edges or limits (an `Ext` in the
/// tree), as `instance.rs` applies it: a non-zero padding, margin or radius;
/// any border or positioning; a limit other than `auto` (a zero minimum
/// along the main axis needs none).
fn row_ext(r: &Style) -> bool {
    let m = r.mask;
    let lim = r.limits;
    let set = |s: Sz| s.kind != SZ_AUTO;
    (m & M_PAD != 0 && r.pad.v != [0; 4])
        || (m & M_MARGIN != 0 && r.margin.v != [0; 4])
        || (m & M_RADIUS != 0 && r.radius.v != [0; 4])
        || m & (M_BORDER | M_POS | M_FLOAT) != 0
        || (m & M_GRADIENT != 0 && r.grad_n != 0)
        || (m & M_SHIFT != 0 && r.shift != [Sz::AUTO; 2])
        || (m & M_CLIP_RECT != 0 && r.clip != 0)
        || m & (M_DECOR | M_EFFECT | M_TIME | M_SNAP | M_RAISE) != 0
        || (m & M_LIMITS != 0
            && ((lim & LIM_CROSS != 0 && set(r.cross))
                || (lim & LIM_MIN_MAIN != 0 && set(r.min_main) && r.min_main != Sz::px(0))
                || (lim & LIM_MAX_MAIN != 0 && set(r.max_main))
                || (lim & LIM_MIN_CROSS != 0 && set(r.min_cross))
                || (lim & LIM_MAX_CROSS != 0 && set(r.max_cross))))
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct Span {
    pub s: u32,
    pub n: u32,
}

/// A picture: the element showing it and its SVG's source (an inline
/// `<svg>`'s, or the file an `<img src>` names once it is read).
#[derive(Clone, Copy, Default)]
pub struct Pic {
    el: u16,
    src: Span,
    /// The file to read, relative to the document: an `<img src>`'s (its
    /// fragment apart, `frag`), or the sprite an inline `<svg>`'s `<use
    /// href="file#id">` names (`sprite`).
    pub path: Span,
    /// A file is read for it (`path`).
    pub file: bool,
    frag: Span,
    /// The file is an inline `<svg>`'s sprite, read into `ext`; `src`
    /// stays the inline SVG.
    pub sprite: bool,
    ext: Span,
    /// A raster `<img src>` the session has decoded (`images: decode`):
    /// `src` is an empty SVG of its natural size.
    pub raster: bool,
    /// An `<img src>` that is broken (`pic_broken`): `BROKEN_ICON` with
    /// no `alt`, `BROKEN_BOX` with `alt=""`; 0 otherwise.
    broken: u8,
    /// The density `srcset` chose it at (`picture.rs`), `num / den`; its
    /// natural size is its pixels' over it ((0, 0): 1x).
    pub dens: (u32, u32),
    /// An SVG file a stylesheet names (`clip-path`, `mask-image`; `el` is
    /// the root): read for the `<clipPath>` or `<mask>` it holds, or drawn
    /// as a mask's image; no element shows it.
    pub css: bool,
    /// A `css` picture fetched from another origin than its document's:
    /// a mask's image alone, no `<clipPath>` or `<mask>` read in it.
    pub cross: bool,
    /// A `css` picture a `mask-image` draws: compiled as a picture.
    pub shown: bool,
    /// An inline SVG split at its `foreignObject`s (`svg_fo.rs`): the
    /// source offsets this picture draws (`.1 == 0`: all), and whether it
    /// is a later part (`after`), drawn over the `foreignObject` before
    /// it, its element a child of the `<svg>`'s.
    win: (u32, u32),
    after: bool,
    /// A `css` picture a `mask-image` may draw at a size other than its
    /// own: that declaration's position + 1 (0: none). Its baked pixels
    /// would be resampled, so it is drawn as paths or refused.
    pub scaled: u32,
    /// A `css` picture drawing the `<mask>` a `mask-image` names
    /// (`mask.rs`): `src` an SVG of its own masking a white square by it,
    /// which finds it in the document's SVGs, or in the file (`path` its
    /// name, `ext` its bytes).
    pub wrap: bool,
    /// A `css` picture drawn in a `mask-image` tile of another ratio,
    /// sized in px (fx; 0: its own size): compiled at that size, its
    /// `viewBox` fitted there as the reference browser fits it in each tile (`mask.rs`).
    pub tile: (i32, i32),
}

/// A broken `<img>` with no `alt`: the reference browser's bordered box, with Prism's own icon.
const BROKEN_ICON: u8 = 1;
/// A broken `<img alt="">`: the bordered box alone, nothing unsized.
const BROKEN_BOX: u8 = 2;

#[derive(Clone, Copy, Default)]
struct File {
    start: u32,
    end: u32,
    name: Span,
}

#[derive(Clone, Copy)]
struct El {
    tag: Span,
    parent: u16,
    first: u16,
    last: u16,
    next: u16,
    attrs: u16,
    nattr: u16,
    text: Span,
    has_text: bool,
    elems: u16,
    pos: u32,
    // Computed.
    kind: u8,
    /// The innermost enclosing template, or NO.
    tmpl: u16,
    /// Excluded from the image (head, html, style, link, ...).
    skip: bool,
    row_first: u16,
    row_count: u16,
    /// Static style, folded from unconditional rows: the flex size (px,
    /// when one is set), grow and shrink factors, gap, padding, borders and
    /// margins, and whether it is the square of a grid cell.
    st_size: Option<i32>,
    st_basis_set: bool,
    st_grow: u16,
    st_shrink: u16,
    st_gap: i32,
    st_pad: [i32; 4],
    st_border: [i32; 4],
    st_margin: [i32; 4],
    /// The sides of `st_pad` (bits 0-3) and `st_margin` (4-7) that are
    /// viewport-percentage lengths (`vp_edge`): unknown here, each held as
    /// 1 px of its sign.
    st_vp: u8,
    st_aspect: bool,
    /// `box-sizing: border-box`, unconditionally.
    st_border_box: bool,
    /// Placed at `grid-area: 1 / 1` unconditionally.
    st_cell11: bool,
    /// Anonymous text (a chunk of character data), not an element.
    anon: bool,
    /// An anonymous block box (also `anon`): the text Prism wraps around a
    /// run of inline content beside blocks, or around text in a flex or
    /// grid container. Selectors see through it.
    wrap: bool,
    /// A `<br>` run.
    is_br: bool,
    /// An element whose `direction` is `rtl`, its own or inherited
    /// (`text_rtl`).
    st_rtl: bool,
    /// `white-space` and `line-height` its own rules set unconditionally
    /// (WS_* and fx; NO_WS and -1 when they do not).
    st_ws: u8,
    st_lh: i32,
    /// Line breaking values (`LB_*`) its own rules set unconditionally,
    /// and which.
    st_lb: u8,
    st_lb_set: u8,
    /// Clips (any `overflow` but visible) or has corner radii, under any
    /// condition.
    any_clip: bool,
    any_radius: bool,
    /// Paints a gradient (`background-image`), under any condition.
    any_gradient: bool,
    /// Paints a raster background image, or its colour cut by
    /// `background-clip` (`bg.rs`), under any condition.
    any_bg_image: bool,
    /// The paint effects (`EF_*`) its rows set, under any condition.
    any_fx: u8,
    /// Its `color` is animated or transitioned (`anim.rs`), so what
    /// takes `currentColor` from it is not static (`static_color`).
    fg_anim: bool,
    /// Its rows' background colours: bit 0 one opaque under no
    /// condition, bit 1 one not opaque.
    bg_fill: u8,
    /// CSS `position`: P_STATIC, P_RELATIVE, P_ABSOLUTE, P_FIXED or
    /// P_STICKY.
    st_position: u8,
    /// `position` is set under a condition too, within its class
    /// (`flip.rs`).
    st_pos_cond: bool,
    /// Forced page breaks before and after it (`pages::BRK_*`).
    st_break: u8,
    /// Its `overflow` on each axis (`OV_*`), unconditional, and where its
    /// scroll chain stops and whether it has no scrollbar (`VP_*`).
    st_ox: u8,
    st_oy: u8,
    st_over: u8,
    out: u16,
    /// Its computed font properties, and its font in the image's fonts.
    font: fonts::Computed,
    font_ix: u8,
    /// The picture it shows (an `<svg>`, or an `<img>` naming an SVG
    /// file), or NO; the CSS width and height its rules set under no
    /// condition (fx), and whether a condition sets either.
    pic: u16,
    pic_w: Option<i32>,
    pic_h: Option<i32>,
    pic_cond: bool,
    /// An inline `<svg>` on a line whose `width` is a percentage (its
    /// height `auto`): the layout sizes it, from its `viewBox`'s ratio,
    /// and it is drawn as paths at that size.
    pic_fluid: bool,
    /// `float` as its rules set it under any condition (FL_* bits seen),
    /// `clear` as they set it under no condition, and whether it has a
    /// width under no condition.
    any_float: u8,
    st_clear: u8,
    st_width: bool,
    /// Its intrinsic size keywords for `width`, `min-width` and
    /// `max-width` (`KW_*` at 0, 2 and 4), `KW_PX_MIN` / `KW_PX_MAX` for
    /// other limits, as its rules set them under no condition; and whether
    /// a rule under a condition sets any of them (`sizing.rs`).
    st_kw: u8,
    kw_cond: bool,
    /// `vertical-align` as its rules set it under no condition: 0 unset,
    /// else VA_*.
    st_valign: u8,
    /// A flex container's `FLOW_*` (with `FLOW_FLEX`), from `kind_of`.
    st_flow: u8,
    /// The document tree, as the HTML made it: what selectors match and
    /// what inherits from what. The links above are the box tree, which
    /// anonymous boxes and split inlines rearrange; these never change.
    /// An anonymous box is no node of it (its `dparent` is the box it was
    /// made in, for inheritance).
    dparent: u16,
    dfirst: u16,
    dlast: u16,
    dnext: u16,
    /// The second part of an inline element split around a block (CSS 2.1
    /// §9.2.1.1): the element it continues, whose rules and attributes are
    /// its own. NO for an element.
    split_of: u16,
    /// A table row's or row group's colour, its cells' (`ctable.rs`).
    lay_bg: [u8; 4],
    /// A `::before` or `::after` box (`PE_*`) its parent generates (CSS
    /// Pseudo-Elements 4 §4): only those rules match it, on its parent.
    /// A `::first-letter` or `::first-line` box (`pseudo.rs`) is matched on
    /// its `dparent`, the element originating it.
    pseudo: u8,
    /// What it inherits from where that is not its `dparent`: the
    /// first-letter box's innermost element, or the first-line box it is
    /// in (`inh_parent`). NO otherwise.
    inh: u16,
    /// Its computed `text-transform` (`transform.rs`).
    tt: u8,
    /// Its computed `visibility` and how it is drawn (`vis.rs`, `VIS_*`).
    vis: u8,
    /// A split inline's edges that are not its own: `CUT_START` (it
    /// continues an earlier part) and `CUT_END` (a later part continues
    /// it).
    cut: u8,
    /// `display: contents` (`contents_boxes`): no box, and skipped, but
    /// in the document tree it still passes on what it inherits.
    contents: bool,
    /// `display: flow-root`: a block making a formatting context of its
    /// own (`float_scan`).
    flow_root: bool,
    /// A broken `<img>` shown as its alt text (`pic_broken`): a `span`
    /// in the box tree, still `img` to type selectors.
    was_img: bool,
    /// The document it is in: 0 the image's own, else 1 + a nested
    /// document's index (`nested.rs`).
    doc: u8,
}

const EL0: El = El {
    tag: Span { s: 0, n: 0 },
    parent: NO,
    first: NO,
    last: NO,
    next: NO,
    attrs: 0,
    nattr: 0,
    text: Span { s: 0, n: 0 },
    has_text: false,
    elems: 0,
    pos: 0,
    kind: K_BOX,
    tmpl: NO,
    skip: false,
    row_first: 0,
    row_count: 0,
    st_size: None,
    st_basis_set: false,
    st_grow: 0,
    st_shrink: 1,
    st_gap: 0,
    st_pad: [0; 4],
    st_border: [0; 4],
    st_margin: [0; 4],
    st_vp: 0,
    st_aspect: false,
    st_border_box: false,
    st_cell11: false,
    anon: false,
    wrap: false,
    is_br: false,
    st_ws: NO_WS,
    st_lb: 0,
    st_lb_set: 0,
    st_lh: -1,
    any_clip: false,
    any_radius: false,
    any_gradient: false,
    any_bg_image: false,
    any_fx: 0,
    fg_anim: false,
    bg_fill: 0,
    st_position: P_STATIC,
    st_pos_cond: false,
    st_break: 0,
    st_ox: OV_VISIBLE,
    st_oy: OV_VISIBLE,
    st_over: 0,
    out: NO,
    font: fonts::COMPUTED0,
    font_ix: 0,
    pic: NO,
    pic_w: None,
    pic_h: None,
    pic_cond: false,
    pic_fluid: false,
    any_float: 0,
    st_clear: 0,
    st_width: false,
    st_kw: 0,
    kw_cond: false,
    st_valign: 0,
    st_flow: 0,
    st_rtl: false,
    dparent: NO,
    dfirst: NO,
    dlast: NO,
    dnext: NO,
    split_of: NO,
    lay_bg: [0; 4],
    cut: 0,
    pseudo: PE_NONE,
    inh: NO,
    tt: 0,
    vis: 0,
    contents: false,
    flow_root: false,
    was_img: false,
    doc: 0,
};

#[derive(Clone, Copy, Default)]
struct Attr {
    name: Span,
    val: Span,
    pos: u32,
}

/// An expression in the scratch arena, without its end marker.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct X {
    off: u32,
    len: u32,
    /// It reads `$index`, so it means something only inside its template.
    index: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Cond {
    False,
    True,
    Expr(X),
}

#[derive(Clone, Copy, Default)]
struct Rule {
    sel: u16,
    nsel: u16,
    decl: u16,
    ndecl: u16,
    media: Option<X>,
    order: u16,
    /// From the user-agent stylesheet: below every author rule.
    ua: bool,
    /// The declarations of an element's `style` attribute (one plus the
    /// element), which apply to it alone and above every selector (CSS
    /// Style Attributes §3, CSS Cascade 4 §6.2); 0 for a stylesheet's rule.
    owner: u16,
    /// An owner's rule that is its presentational hints (HTML §15.3.1):
    /// author origin, below every selector (`nested.rs`).
    hint: bool,
    /// The document whose stylesheet it is (`El::doc`): it matches only
    /// that document's elements (`nested.rs`).
    doc: u8,
    /// Its cascade layer (`atrules.rs`): 1 + its index; 0 none.
    layer: u8,
}

#[derive(Clone, Copy, Default)]
struct Sel {
    comp: u16,
    ncomp: u16,
    spec: u32,
    focus: bool,
    pos: u32,
    /// The pseudo-element it selects (`PE_*`): none, or the `::before` or
    /// `::after` of the element its compounds match.
    pseudo: u8,
}

/// Pseudo-elements a selector ends in, and that a generated box is.
const PE_NONE: u8 = 0;
const PE_BEFORE: u8 = 1;
const PE_AFTER: u8 = 2;
const PE_FIRST_LETTER: u8 = 3;
const PE_FIRST_LINE: u8 = 4;
/// Not a pseudo-element: a `Sel` that is one complex selector of an
/// `:nth-*(An+B of S)` list, its compounds a run of `simples` from `comp`
/// to `spec` (`comp_of`).
const PE_RUN: u8 = 255;

const C_NONE: u8 = 0;
const C_DESC: u8 = 1;
const C_CHILD: u8 = 2;
/// `+` and `~` (Selectors 4 §16.3, §16.4).
const C_NEXT: u8 = 3;
const C_SIB: u8 = 4;

#[derive(Clone, Copy, Default)]
struct Comp {
    comb: u8,
    simple: u16,
    nsimple: u16,
}

const S_TYPE: u8 = 0;
const S_CLASS: u8 = 1;
const S_ID: u8 = 2;
const S_ANY: u8 = 3;
const S_NTH: u8 = 4;
const S_FOCUS: u8 = 5;
/// `:root`, `:empty`; `:is()`, `:where()` and `:not()` (`IS_NOT`), their
/// compounds a run of `simples` from `a`, `b` long, `S_OR` between them.
const S_ROOT: u8 = 6;
const S_EMPTY: u8 = 7;
const S_IS: u8 = 8;
const S_OR: u8 = 9;
const IS_NOT: u8 = 1;
/// `:link` and `:any-link` (Selectors 4 §8.2): an `<a>` with an `href`.
/// Prism keeps no history, so every link is unvisited and `:visited`
/// (`f` `LINK_VISITED`) matches nothing, as for a new profile.
const S_LINK: u8 = 10;
const LINK_VISITED: u8 = 1;
/// A combinator (`f`) between compounds of an `of S` run.
const S_COMB: u8 = 11;
/// `:lang()` (its argument `name`) and `:dir()` (`f`), `langdir.rs`.
const S_LANG: u8 = 12;
const S_DIR: u8 = 13;
/// `:has()` (Selectors 4 §9.3.1): its relative selectors a run from `a`,
/// `b` long, as `of S`'s, each from an `S_SCOPE` (the element `:has()` is
/// on, `scope`) and the combinator before its first compound.
const S_HAS: u8 = 14;
const S_SCOPE: u8 = 15;
/// An `S_NTH`'s count: from the last sibling, among siblings of its type,
/// and as the only one (first and last); `of S` (Selectors 4 §14.4.1):
/// its `name` the run of `simples` S is (`S_OR` between its complex
/// selectors, `S_COMB` between their compounds).
const NTH_LAST: u8 = 1;
const NTH_TYPE: u8 = 2;
const NTH_ONLY: u8 = 4;
/// Text that is not white space counts as a sibling (`:-moz-first-node`).
const NTH_NODE: u8 = 8;

#[derive(Clone, Copy, Default)]
struct Simple {
    kind: u8,
    /// `NTH_*` or `IS_NOT`.
    f: u8,
    name: Span,
    a: i32,
    b: i32,
}

#[derive(Clone, Copy, Default)]
struct Decl {
    prop: Span,
    val: Span,
    pos: u32,
    /// A side a flow-relative property set as the inline start or end
    /// (`logical`): left to right, which a right-to-left element would
    /// mirror (refused there, `declaration`).
    flip: bool,
}

/// A style row as it is built: its condition and its fields.
#[derive(Clone, Copy)]
struct Row {
    cond: Option<X>,
    st: Style,
}

impl core::ops::Deref for Row {
    type Target = Style;
    fn deref(&self) -> &Style {
        &self.st
    }
}

impl core::ops::DerefMut for Row {
    fn deref_mut(&mut self) -> &mut Style {
        &mut self.st
    }
}

const ROW0: Row = Row {
    cond: None,
    st: STYLE0,
};

#[derive(Clone, Copy)]
struct Match {
    spec: u32,
    order: u16,
    rule: u16,
    cond: Cond,
}

/// Static facts about a container: its kind, and a grid's narrowest cell
/// and fixed row height.
#[derive(Clone, Copy, Default)]
struct Layout {
    display: u8,
    /// Inline-level and atomic: `inline-block`, `inline-flex`,
    /// `inline-grid` (CSS Display 3 §2.4).
    atomic: bool,
    column: bool,
    /// `FLOW_*`: `flex-direction` reversed, `flex-wrap`.
    flow: u8,
    min_cell: i32,
    rows: i32,
    position: u8,
    /// `overflow-x` and `overflow-y` (`OV_*`), and `overscroll-behavior`
    /// and `scrollbar-width` as the image's `VP_STOP_*` and `VP_NO_BAR`.
    ox: u8,
    oy: u8,
    over: u8,
    /// `flex-direction` is set under a condition too (`flip.rs`).
    flow_cond: bool,
    /// So is `position` (`flip.rs`, `position_cond`).
    pos_cond: bool,
    /// The table part `display` makes it (`ctable.rs`).
    part: u8,
}

/// No `white-space` of its own.
const NO_WS: u8 = 0xFF;

/// A table cell's `vertical-align`, as `st_valign` holds it.
const VA_TOP: u8 = 1;
const VA_MIDDLE: u8 = 2;
const VA_BOTTOM: u8 = 3;
const VA_BASE: u8 = 4;

const P_STATIC: u8 = 0;
const P_RELATIVE: u8 = 1;
const P_ABSOLUTE: u8 = 2;
const P_FIXED: u8 = 3;
const P_STICKY: u8 = 4;

/// Out of its parent's flow: absolutely positioned or fixed.
fn out_of_flow(p: u8) -> bool {
    p == P_ABSOLUTE || p == P_FIXED
}

/// `overflow` on one axis (CSS Overflow 3 §3.1).
const OV_VISIBLE: u8 = 0;
const OV_HIDDEN: u8 = 1;
const OV_CLIP: u8 = 2;
const OV_SCROLL: u8 = 3;
const OV_AUTO: u8 = 4;

/// Scroll offsets a session keeps: element scroll containers past this,
/// with the viewport's, are refused (layout's `MAX_SCROLLS`).
const MAX_SCROLL_BOXES: usize = SCROLLS - 1;

// `display`: 0 is unset.
const D_FLEX: u8 = 1;
const D_GRID: u8 = 2;
const D_OTHER: u8 = 3;
const D_INLINE: u8 = 4;
/// `display: contents`: no box (`contents_boxes`).
const D_CONTENTS: u8 = 5;

#[path = "entity.rs"]
mod entity;
// Words matched as text: `match as_word(x)` on string patterns.
#[path = "../../common/word.rs"]
pub mod word;
use word::as_word;
// The document's named character references, as the front end resolved
// them; the standard's table they come from, for the parser fixtures.
#[path = "../../common/char_refs.rs"]
pub mod char_refs;
#[path = "../../common/entities.rs"]
pub mod entities;
#[path = "fonts.rs"]
mod fonts;
#[path = "pseudo.rs"]
mod pseudo;
// Text decoration lines.
#[path = "anim.rs"]
mod anim;
#[path = "bg.rs"]
mod bg;
#[path = "bgsvg.rs"]
mod bgsvg;
#[path = "decor.rs"]
mod decor;
#[path = "levels.rs"]
mod levels;
#[path = "mask.rs"]
mod mask;
#[path = "picture.rs"]
mod picture;
#[path = "svg.rs"]
mod svg;
// Paged media: `@page`, forced breaks.
#[path = "pages.rs"]
mod pages;
// The document's stylesheets on its inline SVGs.
#[path = "svgcss.rs"]
mod svgcss;
#[path = "transform.rs"]
mod transform;
// An `<iframe>`'s document, compiled into the image.
#[path = "nested.rs"]
mod nested;
// An inline `<svg>`'s extent as HTML's foreign content rules have it.
#[path = "../../common/encoding.rs"]
pub mod encoding;
#[path = "foreign.rs"]
mod foreign;
#[path = "input.rs"]
pub mod input;
// The input stream's decoding, which the front end does (`prism_svgdoc`);
// the compiler reads `meta_charset` of it, the parser fixtures all of it.
#[path = "../../common/html_input.rs"]
pub mod html_input;
// `flex-direction` under a condition.
#[path = "flip.rs"]
mod flip;
mod pct_height;
// `aspect-ratio` on a box in a block's flow.
mod aspect;
// Intrinsic size keywords.
mod sizing;
// `order` on flex items; `text-indent`.
mod indent;
// List markers.
mod marker;
mod order;
// `visibility`.
mod vis;
// Quirks mode.
mod quirks;
// `@supports`; `:lang()` and `:dir()`.
mod langdir;
// `@import`, `@layer`, `@namespace`.
mod atrules;
mod supports;
use supports::words;
// Colours: CSS Color 4 and 5's syntax.
mod colour;
use colour::{color, find_ci};
// `display: table` and its parts, onto `<table>`'s layout.
#[path = "ctable.rs"]
mod ctable;
// What the parsers read, for the parser conformance lanes (`prism_parsing`).
#[path = "probe.rs"]
pub mod probe;
// URLs and their schemes: what a static need is.
#[path = "../../common/resource.rs"]
pub mod resource;
/// The longest URL a resource is recorded with, resolved.
const URL_BYTES: usize = 1024;

pub struct C {
    /// Fonts: `@font-face` rules, the glyph packs, the image's fonts.
    pub f: fonts::Fonts,
    pub mem: fixed::Arr<u8, MEM>,
    pub ml: usize,
    files: fixed::Arr<File, MAX_SOURCES>,
    nfiles: usize,
    els: fixed::Arr<El, MAX_EL>,
    nel: usize,
    attrs: fixed::Arr<Attr, MAX_ATTR>,
    nattr: usize,
    /// Stylesheets to parse: spans of `mem`.
    sheets: fixed::Arr<Span, MAX_FILES>,
    nsheets: usize,
    /// Linked stylesheets still to load: href spans, and where they were.
    pub links: fixed::Arr<Span, MAX_FILES>,
    pub link_pos: fixed::Arr<u32, MAX_FILES>,
    /// Each link's `charset` (empty: none), which the reference browser reads a sheet in
    /// after its `@charset` (`input.rs` `decode_sheet`).
    link_cs: fixed::Arr<Span, MAX_FILES>,
    pub nlinks: usize,
    rules: fixed::Arr<Rule, MAX_RULES>,
    nrules: usize,
    sels: fixed::Arr<Sel, MAX_SEL>,
    nsel: usize,
    comps: fixed::Arr<Comp, MAX_COMP>,
    ncomp: usize,
    simples: fixed::Arr<Simple, MAX_SIMPLE>,
    nsimple: usize,
    /// Simple selectors inside `:is()`, `:where()` and `:not()`, at the
    /// top of `simples` (`selector_list`).
    ntail: usize,
    decls: fixed::Arr<Decl, MAX_DECL>,
    ndecl: usize,
    rows: fixed::Arr<Row, MAX_ROWS>,
    nrows: usize,
    xs: fixed::Arr<u8, XS>,
    xl: usize,
    pub out: fixed::Arr<u8, OUT>,
    pub out_len: usize,
    em: Emit,
    pub diag: fixed::Arr<u8, DIAG>,
    /// The document's named character references (`char_refs.rs`).
    pub refs: char_refs::Refs,
    /// The messages a token in `diag`'s place stands for (`messages.rs`),
    /// as the front end sent them: kept across compiles.
    pub msgs: messages::Catalog,
    pub diag_len: usize,
    pub errors: u32,
    /// Warnings written to `diag` (which an image goes out with).
    pub warnings: u32,
    /// Whether a bound stopped the compile (elements, attributes, depth,
    /// memory, or a capacity of the profile): a refusal of scope, not of
    /// meaning, which a conformance batch counts as `T`.
    pub bounded: bool,
    /// The document is in quirks mode (no doctype, or not `html`'s), and
    /// where its HTML starts.
    quirks: bool,
    doc_pos: u32,
    /// A selector the reference browser does not parse was met (`langdir.rs`): its rule
    /// is dropped.
    bad_sel: bool,
    /// A selector of the rule was an unknown `::-webkit-*` (`simple_at`).
    wk_sel: bool,
    /// Parsing a `:has()`'s argument; the element a `:has()` is matched on.
    in_has: bool,
    scope: u16,
    /// The document's encoding (`input.rs`), how it was found, whether it
    /// is tentative (a `<meta>` may change it), whether the document's
    /// bytes were all ASCII, and whether a `<meta>` past the prescan chose
    /// it (which the tree must then hold).
    doc_enc: u8,
    enc_by: u8,
    enc_tentative: bool,
    doc_ascii: bool,
    enc_late: bool,
    body: u16,
    html: u16,
    /// An absolutely positioned block that splitting a positioned inline
    /// moved out of it (`hoist`), or NO.
    split_abs: u16,
    clear: [u8; 4],
    focus: [u8; 4],
    focus_w: i32,
    /// While the user-agent stylesheet is parsed, its rules are marked.
    parsing_ua: bool,
    /// The root's facts: `html` set a background; `html` is the
    /// viewport's height (`100%`), so `body`'s percentage heights are of
    /// it, or has another height; `html`'s `overflow` (`OV_*`) and its
    /// scroll chain and scrollbar bits; the viewport's overflow (`VP_*`),
    /// and whether `body`'s `overflow` went to it; whether `body` is
    /// `display: none`; `body`'s unconditional background, and whether one
    /// is set under a condition.
    html_bg: bool,
    /// Declarations kept as written, signs and all (`probe::css_decls`,
    /// which shows their values), not as `unsign` rewrites them.
    raw_values: bool,
    /// `html`'s margins, and its padding and border widths (fx;
    /// `root_margin`, `html_border`).
    root_margin: [i32; 4],
    root_pad: [i32; 4],
    /// Paged media (the `paged` param; `pages.rs`): the page box and its
    /// margins (fx: width, height, top, right, bottom, left), and the
    /// children of `body` that begin each page after the first.
    pub paged: bool,
    page: [i32; 6],
    page_param: [i32; 6],
    npage_starts: usize,
    page_starts: fixed::Arr<u16, { pages::MAX_PAGES }>,
    prules: pages::PageRules,
    ptable: pages::PageTable,
    html_screen: bool,
    html_height: bool,
    html_ox: u8,
    html_oy: u8,
    html_over: u8,
    viewport: u8,
    body_to_viewport: bool,
    body_none: bool,
    body_bg: Option<[u8; 4]>,
    body_bg_cond: bool,
    /// While one of its declarations is applied, the element it applies
    /// to, so a refusal names the element (else NO).
    ua_el: u16,
    /// Text decoration (`decor.rs`): each element's own lines (1 + an
    /// index of `dec_own`, 0 none), and the distinct lines texts draw.
    dec_of: fixed::Arr<u8, MAX_EL>,
    dec_own: fixed::Arr<decor::Own, { decor::MAX_OWN }>,
    ndec_own: usize,
    dec_lines: fixed::Arr<Decor, MAX_DECORS>,
    ndec_lines: usize,
    /// The `url()`s backgrounds name (`bg.rs`), read by the driver.
    pub bgs: fixed::Arr<bg::BgImg, { bg::MAX_BGS }>,
    pub nbgs: usize,
    /// Table column (group) colours (`ctable.rs` `col_bg`): table, first
    /// and end column, 0 a group or 1 a column, colour.
    col_bgs: fixed::Arr<(u16, u16, u16, u8, [u8; 4]), 16>,
    ncol_bg: usize,
    /// The root element's font size, fx: what `rem` is (set by `fonts`).
    pub root_fx: i32,
    /// The tier profile the image is compiled for (`profile.rs`): the
    /// session capacities it must fit.
    pub profile: Profile,
    /// That profile as it is named, before what the session the image is
    /// for has (`set_capacities`, `set_holds`) narrowed it: which of the
    /// two a refusal is for.
    named: Profile,
    /// What the session the image is for holds of each capacity, where its
    /// graph or its call says (`set_capacities`, `set_holds`; else no
    /// bound): at most this and the profile's.
    held: [u32; profile::CAPACITIES],
    /// The capabilities the document needs (`profile::CAP_*`), recorded in
    /// the image (`H_NEEDS`).
    pub needs: u32,
    /// Whether a box that scrolls has a `scroll-snap-type`, and where the
    /// first `scroll-snap-align` stands: scrolls snap only where a document
    /// has both, so only then does it need `CAP_SNAP`.
    snap_type: bool,
    snap_align: Option<u32>,
    /// The draw consumer's operations (`ops` param, `video_draw::OP_*`;
    /// every one by default). What it lacks is lowered (pictures baked,
    /// `currentColor` resolved) or refused where it stands.
    pub ops: u64,
    /// The draw consumer's `layer_depth` plus 1 (`layer_depth` param; 0:
    /// not given, every nesting admitted): `opacity` groups nested deeper
    /// are refused where they stand.
    pub layer_depth: u8,
    /// The media elements, in document order (`document::MEDIA`).
    media: fixed::Arr<MediaEl, MAX_MEDIA>,
    nmedia: usize,
    /// The URLs the document loads while it runs, its static needs
    /// (`document::RESOURCE`): the media elements' candidates first.
    res: fixed::Arr<Res, MAX_RESOURCES>,
    nres: usize,
    /// Resources an `<img loading=lazy>` shows, and those something else
    /// draws (a background or mask layer, an eager `<img>`): lazy are the
    /// first not the second (`RS_LAZY`).
    lazy: u32,
    eager: u32,
    /// Pictures: what each shows, the canvas they are drawn on, and the
    /// pictures section as it is built.
    pub pics: fixed::Arr<Pic, MAX_PICS>,
    pub npics: usize,
    /// The inline SVGs' `foreignObject`s (`foreign.rs`).
    fos: fixed::Arr<foreign::Fo, { svg::MAX_FO }>,
    nfos: usize,
    /// The page is an SVG document's (`svgdoc.rs`): its first picture is
    /// the root, its box at the canvas's top left corner.
    pub svg_doc: bool,
    /// The page is an XHTML document's: its table parts are where XML put
    /// them (`ctable.rs`).
    pub xml_tables: bool,
    svg: svg::Canvas,
    pic_out: fixed::Arr<u8, PIC_OUT>,
    pic_len: usize,
    /// Pictures as paths: each picture's shapes, the shape records, the
    /// paths, and the section they are assembled into.
    vec_pics: fixed::Arr<(u32, u32), MAX_PICS>,
    vec_shapes: fixed::Arr<[u8; VEC_SHAPE], MAX_VEC_SHAPES>,
    vec_nshapes: usize,
    vec_paths: fixed::Arr<u8, VEC_OUT>,
    vec_paths_len: usize,
    vec_out: fixed::Arr<u8, VEC_OUT>,
    vec_len: usize,
    /// The document's path pack (`VideoDraw` PATH_PACK): its paths, shape
    /// `i` path `i + 1`, for a consumer to hold in place (`emit: paths`).
    pub pack_out: fixed::Arr<u8, VEC_OUT>,
    pub pack_len: usize,
    /// Picture packs the `pictures` param names, held in the
    /// glyph packs' memory: where each is and its SHA-256. The entry that
    /// draws each picture, where one does: its pack, its entry and where
    /// its view box maps to (fx of the picture's CSS size).
    ppks: fixed::Arr<(usize, usize, [u8; 32]), MAX_PPKS>,
    nppks: usize,
    vec_refs: fixed::Arr<(u16, u32, [i32; 4]), MAX_PICS>,
    /// `emit: pictures`: each symbol's tag, `id` and viewBox, each
    /// entry's offset in its section, and each path's place in
    /// `vec_paths`.
    ppk_syms: fixed::Arr<(usize, usize, usize, [f64; 4]), MAX_PACK_ENTRIES>,
    ppk_ents: fixed::Arr<u32, MAX_PACK_ENTRIES>,
    ppk_paths: fixed::Arr<(u32, u32), MAX_VEC_SHAPES>,
    /// `@keyframes` and the rows' timing payloads (`anim.rs`).
    anims: anim::Anims,
    /// `clip-path: polygon()` values (`clip_polygon`), each once: the
    /// vector shapes `pictures` puts first in the vectors section.
    cpolys: fixed::Arr<Span, MAX_CPOLYS>,
    ncpolys: usize,
    /// Nested documents (`nested.rs`): each `<iframe>`'s, the one being
    /// parsed (`El::doc`), and the document of each sheet and link.
    docs: fixed::Arr<nested::Nested, { nested::MAX_DOCS }>,
    ndocs: usize,
    cur_doc: u8,
    sheet_doc: fixed::Arr<u8, MAX_FILES>,
    /// Where each sheet is in its document (its `<style>`'s text, its
    /// `<link>`'s tag): the cascade's order of appearance.
    sheet_at: fixed::Arr<u32, MAX_FILES>,
    link_doc: fixed::Arr<u8, MAX_FILES>,
    /// `@import`s (`atrules.rs`): each link's importing sheet (1 + its
    /// index; 0 none), media and layer (`s` 0: none; `n` 0: anonymous);
    /// each sheet's link (1 + its index; 0 none).
    link_imp: fixed::Arr<u8, MAX_FILES>,
    link_media: fixed::Arr<Option<X>, MAX_FILES>,
    sheet_media: fixed::Arr<Option<X>, MAX_FILES>,
    link_layer: fixed::Arr<Span, MAX_FILES>,
    sheet_link: fixed::Arr<u8, MAX_FILES>,
    /// Cascade layers, and the one being parsed (1 + its index; 0 none).
    layers: fixed::Arr<atrules::Layer, { atrules::MAX_LAYERS }>,
    nlayers: usize,
    cur_layer: u8,
    layer_cond: u32,
    layer_seq: u16,
    /// The sheet being parsed: its default namespace, its prefixes, and
    /// whether an `@namespace` may still come.
    ns_def: i32,
    nsp: fixed::Arr<(Span, i32), { atrules::MAX_NS }>,
    nns: usize,
    ns_open: bool,
    /// `revert-layer` declarations: each one and its value.
    rls: fixed::Arr<(u16, Span), { atrules::MAX_RL }>,
    nrl: usize,
    /// List markers (`marker.rs`), and `-moz-bullet-font` in `mem`.
    mks: fixed::Arr<marker::Mk, { marker::MAX_MARKERS }>,
    nmk: usize,
    bullet_family: Span,
}

/// Most different `clip-path` polygons a document cuts.
const MAX_CPOLYS: usize = 16;
/// The longest user-agent stylesheet.
const UA_MAX: usize = 4096;

/// The user-agent stylesheet: the HTML specification's rendering section
/// (and the reference browser's forms sheet for buttons), for the elements Prism admits,
/// in longhands so an author's shorthand or longhand overrides each part.
/// What Prism cannot honour here is refused unless the author overrides it:
/// a button's colours are the reference browser's `ButtonBorder`, `ButtonFace` and
/// `ButtonText`, but the reference browser draws its own themed button (`appearance:
/// auto`) unless the author sets a border or background, and sizes it
/// otherwise than Prism, so here they are a colour Prism does not resolve.
/// A text of the front end's catalog (`msg!`), as the compiler's messages are.
const UA_SHEET: &[u8] = msg!(
    b"
html, body, div, header, nav, main, footer, section, aside, article, p, ul, ol, h1, h2, h3, h4, pre, dl, dt, dd { display: block; }
style { display: none; }
pre { white-space: pre; } pre, code, tt, kbd, samp { font-family: monospace; }
li { display: list-item; }
span, b, strong, i, em, a, u, ins, s, strike, del, bdi, bdo, picture, code, tt, kbd, samp { display: inline; }
bdi { unicode-bidi: isolate; }
bdo { unicode-bidi: isolate-override; }
:link { color: #0000EE; text-decoration-line: underline; }
u, ins { text-decoration-line: underline; }
s, strike, del { text-decoration-line: line-through; }
b, strong { font-weight: bolder; }
i, em { font-style: italic; }
img { display: inline; }
svg { display: inline; }
video { display: inline; }
table { box-sizing: border-box; border-spacing: 2px; }
tbody, thead, tfoot, table > tr { vertical-align: middle; }
caption { text-align: center; }
td, th { padding-top: 1px; padding-right: 1px; padding-bottom: 1px; padding-left: 1px; }
th { font-weight: bold; text-align: center; }
button { display: inline-block; }
object, embed { display: inline; }
iframe {
  display: inline-block; width: 300px; height: 150px; overflow: auto;
  border-top: 2px inset; border-right: 2px inset; border-bottom: 2px inset; border-left: 2px inset;
}
body { margin-top: 8px; margin-right: 8px; margin-bottom: 8px; margin-left: 8px; }
p, dl, pre, ul, ol { margin-top: 1em; margin-bottom: 1em; }
dd { margin-left: 40px; }
h1 { font-size: 2em; font-weight: bold; margin-top: 0.67em; margin-bottom: 0.67em; }
h2 { font-size: 1.5em; font-weight: bold; margin-top: 0.83em; margin-bottom: 0.83em; }
h3 { font-size: 1.17em; font-weight: bold; margin-top: 1em; margin-bottom: 1em; }
h4 { font-weight: bold; margin-top: 1.33em; margin-bottom: 1.33em; }
ul, ol { padding-left: 40px; }
:is(ul, ol) :is(ul, ol) { margin-top: 0; margin-bottom: 0; }
ol { list-style-type: decimal; }
:is(ul, ol) ul { list-style-type: circle; }
:is(ul, ol) :is(ul, ol) ul { list-style-type: square; }
::marker { text-transform: none; unicode-bidi: isolate; }
button {
  padding-top: 1px; padding-bottom: 1px; padding-left: 8px; padding-right: 8px;
  border-top: 2px outset -moz-buttondefault; border-right: 2px outset -moz-buttondefault;
  border-bottom: 2px outset -moz-buttondefault; border-left: 2px outset -moz-buttondefault;
  background-color: -moz-buttondefault; color: -moz-buttondefault; font-family: -moz-button;
  text-align: center;
}
table, button, input, select, textarea { text-indent: 0; }
hr {
  color: gray; display: block; overflow: hidden;
  border-top: 1px inset; border-right: 1px inset; border-bottom: 1px inset; border-left: 1px inset;
  margin-top: 0.5em; margin-bottom: 0.5em; margin-left: auto; margin-right: auto;
}
"
);

/// How `decode` takes U+0000 (HTML §13.2.5, by tokenizer state): dropped
/// from text by the tree builder, U+FFFD in an attribute value, RCDATA or
/// a name (where character references are not decoded either), kept in
/// the data state's tokens (the tokenizer probe).
const D_TEXT: u8 = 0;
const D_ATTR: u8 = 1;
const D_RCDATA: u8 = 2;
const D_DATA: u8 = 3;
const D_NAME: u8 = 4;

fn lower(b: u8) -> u8 {
    b.to_ascii_lowercase()
}

/// The bytes of `s` that are white space from its start, a character
/// reference to white space (`&#10;`, `&#x20;`) among them: the tokenizer
/// gives the tree builder the character, which is white space there.
fn space_len(s: &[u8]) -> usize {
    let mut i = 0;
    while i < s.len() {
        if is_space(s[i]) {
            i += 1;
            continue;
        }
        if s[i] != b'&' || !matches!(s.get(i + 1), Some(b'#')) {
            break;
        }
        let hex = matches!(s.get(i + 2), Some(b'x' | b'X'));
        let mut j = i + 2 + hex as usize;
        let mut v = 0u32;
        let start = j;
        while j < s.len() && v < 0x100 {
            let Some(d) = (s[j] as char).to_digit(if hex { 16 } else { 10 }) else {
                break;
            };
            v = v * if hex { 16 } else { 10 } + d;
            j += 1;
        }
        if j == start || !matches!(v, 9 | 10 | 12 | 13 | 32) {
            break;
        }
        i = j + matches!(s.get(j), Some(b';')) as usize;
    }
    i
}

fn is_space(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | b'\r' | 0x0c)
}

impl C {
    /// Reset for a compile. The struct is large: it is zeroed in place by
    /// the module, so this only sets what is not zero.
    pub fn init(&mut self) {
        self.f.init();
        self.ncpolys = 0;
        self.ndocs = 0;
        self.cur_doc = 0;
        self.ml = 0;
        self.nfiles = 0;
        self.nel = 0;
        self.nattr = 0;
        self.nsheets = 0;
        self.nlinks = 0;
        self.nlayers = 0;
        self.layer_seq = 0;
        self.cur_layer = 0;
        self.nrl = 0;
        self.nmk = 0;
        self.bullet_family = Span::default();
        self.ns_def = 0;
        self.nrules = 0;
        self.nsel = 0;
        self.ncomp = 0;
        self.nsimple = 0;
        self.ntail = 0;
        self.ndecl = 0;
        self.nrows = 0;
        self.xl = 0;
        self.out_len = 0;
        self.diag_len = 0;
        self.errors = 0;
        self.warnings = 0;
        self.bounded = false;
        self.svg_doc = false;
        self.xml_tables = false;
        self.quirks = false;
        self.doc_pos = 0;
        self.doc_enc = 0;
        self.enc_by = 0;
        self.enc_tentative = false;
        self.enc_late = false;
        self.refs.clear();
        self.body = NO;
        self.html = NO;
        self.split_abs = NO;
        self.clear = [0, 0, 0, 0xFF];
        self.focus = [0xFF, 0xFF, 0xFF, 0xFF];
        self.focus_w = 0;
        self.parsing_ua = false;
        self.ua_el = NO;
        self.ndec_own = 0;
        self.ndec_lines = 0;
        self.nbgs = 0;
        self.ncol_bg = 0;
        self.root_fx = 16 * FX;
        self.html_bg = false;
        self.root_margin = [0; 4];
        self.root_pad = [0; 4];
        self.npage_starts = 0;
        self.prules = pages::PageRules::default();
        self.ptable = pages::PageTable::default();
        self.page = self.page_param;
        self.html_screen = false;
        self.html_height = false;
        self.html_ox = OV_VISIBLE;
        self.html_oy = OV_VISIBLE;
        self.html_over = 0;
        self.viewport = 0;
        self.body_to_viewport = false;
        self.body_none = false;
        self.body_bg = None;
        self.body_bg_cond = false;
        self.profile = profile::INTERACTIVE;
        self.named = profile::INTERACTIVE;
        self.held = [u32::MAX; profile::CAPACITIES];
        self.needs = 0;
        (self.snap_type, self.snap_align) = (false, None);
        self.ops = vd::OPS_ALL;
        self.layer_depth = 0;
        self.nmedia = 0;
        self.nres = 0;
        (self.lazy, self.eager) = (0, 0);
        self.npics = 0;
        self.nfos = 0;
        self.pic_len = 0;
        self.nppks = 0;
        self.anims.reset();
    }

    /// The `profile` param: the tier the image is compiled for (empty:
    /// `interactive`).
    pub fn set_profile(&mut self, v: &[u8]) {
        let v = v.trim_ascii();
        if v.is_empty() {
            return;
        }
        match profile::by_name(v) {
            Some(p) => (self.profile, self.named) = (p, p),
            None => self.error(u32::MAX, msg!(b"`profile` is `panel` or `interactive`")),
        }
    }

    /// The `capacities` param: what the session the image is for holds of
    /// each capacity its graph states (`<name>=<figure>`, comma-separated,
    /// as the session's params are named), at most the profile's.
    pub fn set_capacities(&mut self, v: &[u8]) {
        for w in v.split(|&c| c == b',').map(<[u8]>::trim_ascii) {
            if w.is_empty() {
                continue;
            }
            let n = w.iter().position(|&c| c == b'=').unwrap_or(w.len());
            let name = fixed::at(w, ..n);
            let figure = int(fixed::at(w, (n + 1).min(w.len())..));
            let k = (0..profile::CAPACITIES).find(|&k| profile::capacity_name(k) == name);
            let set = match (k, figure) {
                (Some(k), Some(v)) if v >= 0 => profile::state(&mut self.profile, k, v as u32),
                _ => false,
            };
            if !set {
                self.err(u32::MAX);
                self.dw(b"`capacities` gives `");
                self.dw(w);
                self.dw(b"`: not a capacity and a figure its profile holds\n");
            }
            self.held = profile::capacities(&self.profile);
        }
    }

    /// What the call says of the session the image is for
    /// (`front_end.rs`, `HOLDS`): its capabilities, then what it holds of each
    /// capacity.
    pub fn set_holds(&mut self, v: &[u8]) {
        let mut at = v
            .chunks_exact(4)
            .map(|w| w.try_into().map_or(0, u32::from_le_bytes));
        self.profile.caps &= at.next().unwrap_or(0);
        for (h, v) in self.held.iter_mut().zip(at) {
            *h = v.min(*h);
        }
        profile::limit(&mut self.profile, &self.held);
    }

    /// Whether a figure of the profile the image is held to, `cap`, is the
    /// session's own, below what its profile has.
    fn sessions(&self, cap: u32) -> bool {
        let own = profile::capacities(&self.named);
        own.iter().zip(&self.held).any(|(&p, &h)| h == cap && h < p)
    }

    /// The `ops` param: the operations the draw consumer declares (its
    /// port's `ops` facts, by name, separated by commas or spaces; empty:
    /// every one).
    pub fn set_ops(&mut self, v: &[u8]) {
        let v = v.trim_ascii();
        if v.is_empty() {
            return;
        }
        let mut ops = 0u64;
        for name in v.split(|&c| c == b',' || c == b' ').map(|n| n.trim_ascii()) {
            if name.is_empty() {
                continue;
            }
            match op_bit(name) {
                Some(bit) => ops |= bit,
                None => self.error(
                    u32::MAX,
                    msg!(b"`ops` names an operation `VideoDraw` does not have"),
                ),
            }
        }
        self.ops = ops;
    }

    /// Whether the draw consumer has every operation in `ops`.
    fn draws(&self, ops: u64) -> bool {
        self.ops & ops == ops
    }

    /// Refuse what needs operation `op`, which the draw consumer lacks:
    /// "the draw consumer lacks `fill_rrect`: a rounded background".
    fn consumer_lacks(&mut self, pos: u32, op: u64, what: &[u8]) {
        self.err(pos);
        self.dm(msg!(b"the draw consumer lacks `"));
        self.dw(OP_NAMES.get(op.trailing_zeros() as usize));
        self.dw(b"` (`ops`): ");
        self.dm(what);
        self.dw(b"\n");
    }

    /// Record that the document needs capability `cap`, for `what` at
    /// `pos`; `false`, and refused there, where the profile lacks it.
    pub(super) fn takes(&mut self, pos: u32, cap: u32, what: &[u8]) -> bool {
        self.needs |= cap;
        let has = self.profile.has(cap);
        if !has {
            self.lacks(pos, cap, what);
        }
        has
    }

    /// Refuse what needs capability `cap`, which the profile lacks,
    /// naming both: "the `panel` profile lacks `tables`: it lays out no
    /// tables"; or the session, where its profile has it.
    fn lacks(&mut self, pos: u32, cap: u32, what: &[u8]) {
        self.err(pos);
        if self.named.has(cap) {
            self.dw(b"the session lacks `");
        } else {
            self.dw(b"the `");
            let name = profile::name(&self.profile);
            self.dw(name);
            self.dm(msg!(b"` profile lacks `"));
        }
        self.dw(profile::cap_name(cap));
        self.dw(b"`: ");
        self.dm(what);
        self.dw(b"\n");
    }

    /// A refusal for exceeding the profile: `what` needs `need`; the
    /// profile's session, or the one the image is for, holds `cap`.
    fn over_profile(&mut self, pos: u32, what: &[u8], need: u32, cap: usize) {
        let cap = cap.min(u32::MAX as usize) as u32;
        self.bounded = true;
        self.err(pos);
        self.dm(what);
        self.dw(b" (");
        self.dnum(need);
        if self.sessions(cap) {
            self.dw(b"); the session holds ");
        } else {
            self.dw(b"); the `");
            let name = profile::name(&self.profile);
            self.dw(name);
            self.dm(msg!(b"` profile holds "));
        }
        self.dnum(cap);
        self.dw(b"\n");
    }

    /// Parse the user-agent stylesheet, the cascade's lowest origin.
    pub fn parse_ua(&mut self) {
        self.ua_sheet(UA_SHEET);
        // Quirks mode: the reference browser's quirk sheet after it (`quirks.rs`).
        if self.quirks {
            self.ua_sheet(quirks::QUIRK_SHEET);
        }
    }

    /// Parse user-agent stylesheet `ua`.
    fn ua_sheet(&mut self, ua: &[u8]) {
        if !self.begin_file(b"(user agent stylesheet)") {
            return;
        }
        let start = self.ml;
        // Its text is the front end's, as a message's is (`messages.rs`).
        let mut sheet = [0u8; UA_MAX];
        let n = match messages::code(ua).and_then(|h| self.msgs.text(h)) {
            Some(t) if t.len() <= UA_MAX => {
                fixed::put(&mut sheet, 0, t);
                t.len()
            }
            Some(_) => 0,
            None => {
                let n = ua.len().min(UA_MAX);
                fixed::put(&mut sheet, 0, fixed::at(ua, ..n));
                n
            }
        };
        if !self.push_src(fixed::at(&sheet, ..n)) {
            return;
        }
        let end = self.ml;
        self.parsing_ua = true;
        self.parse_block(start, end, None, false);
        self.parsing_ua = false;
    }

    /// Whether the HTML gave elements to compile.
    pub fn body_parsed(&self) -> bool {
        self.nel > 0
    }

    // --- Memory and files ----------------------------------------------------

    fn bytes(&self, s: Span) -> &[u8] {
        let a = (s.s as usize).min(self.ml);
        let b = (a + s.n as usize).min(self.ml);
        fixed::at(&self.mem, a..b)
    }

    fn push_mem(&mut self, b: &[u8]) -> bool {
        if self.ml + b.len() > MEM {
            return false;
        }
        fixed::put(&mut self.mem, self.ml, b);
        self.ml += b.len();
        true
    }

    /// Start a source file called `name`; its bytes follow with `push_src`.
    pub fn begin_file(&mut self, name: &[u8]) -> bool {
        if self.nfiles >= MAX_SOURCES {
            return false;
        }
        let ns = self.ml as u32;
        if !self.push_mem(name) {
            return false;
        }
        let start = self.ml as u32;
        self.files[self.nfiles] = File {
            start,
            end: start,
            name: Span {
                s: ns,
                n: name.len() as u32,
            },
        };
        self.nfiles += 1;
        true
    }

    /// Append bytes to the file begun last.
    pub fn push_src(&mut self, b: &[u8]) -> bool {
        if self.nfiles == 0 || !self.push_mem(b) {
            return false;
        }
        self.files[self.nfiles - 1].end = self.ml as u32;
        true
    }

    /// The span of the file begun last.
    pub fn last_file(&self) -> Span {
        let f = self.files[self.nfiles.saturating_sub(1)];
        Span {
            s: f.start,
            n: f.end - f.start,
        }
    }

    /// Room left for source bytes.
    pub fn room(&self) -> usize {
        MEM - self.ml
    }

    // --- Diagnostics ---------------------------------------------------------

    pub fn dw(&mut self, b: &[u8]) {
        let n = b.len().min(DIAG - self.diag_len);
        copy(
            &mut self.diag[self.diag_len..self.diag_len + n],
            fixed::at(b, ..n),
        );
        self.diag_len += n;
    }

    /// Write message `m`: its text, where it is a token (`msg!`), which
    /// the front end's catalog gives.
    pub fn dm(&mut self, m: &[u8]) {
        let Some(h) = messages::code(m) else {
            return self.dw(m);
        };
        match self.msgs.text(h) {
            Some(t) => {
                let n = t.len().min(DIAG - self.diag_len);
                copy(
                    &mut self.diag[self.diag_len..self.diag_len + n],
                    fixed::at(t, ..n),
                );
                self.diag_len += n;
            }
            None => {
                self.dw(b"(message 0x");
                let mut x = [0u8; 8];
                for (k, d) in x.iter_mut().enumerate() {
                    let v = (h >> (28 - 4 * k)) as u8 & 0xF;
                    *d = if v < 10 { b'0' + v } else { b'a' + v - 10 };
                }
                self.dw(&x);
                self.dw(b")");
            }
        }
    }

    fn dnum(&mut self, v: u32) {
        let mut d = [0u8; 10];
        let mut i = d.len();
        let mut v = v;
        loop {
            i -= 1;
            (*fixed::at_mut(&mut d[..], i)) = b'0' + (v % 10) as u8;
            v /= 10;
            if v == 0 {
                break;
            }
        }
        let tmp = d;
        self.dw(fixed::at(&tmp, i..));
    }

    fn dspan(&mut self, s: Span) {
        let a = (s.s as usize).min(self.ml);
        let b = (a + s.n as usize).min(self.ml).min(a + 60);
        let mut tmp = [0u8; 60];
        let n = b - a;
        fixed::put(&mut tmp, 0, fixed::at(&self.mem, a..b));
        self.dw(fixed::at(&tmp, ..n));
    }

    /// Begin an error at source position `pos`: `file:line:col: error: `.
    fn err(&mut self, pos: u32) {
        self.errors += 1;
        self.locate(pos, b"error: ");
    }

    /// Begin a warning at `pos`, which leaves the image as it is:
    /// `file:line:col: warning: `.
    fn warn(&mut self, pos: u32) {
        self.warnings += 1;
        self.locate(pos, b"warning: ");
    }

    /// `file:line:col: ` for source position `pos`, then `what`.
    fn locate(&mut self, pos: u32, what: &[u8]) {
        let mut fi = NO as usize;
        for i in 0..self.nfiles {
            if pos >= self.files[i].start && pos <= self.files[i].end {
                fi = i;
            }
        }
        if fi == NO as usize {
            self.dw(b"<document>: ");
            self.dw(what);
            return;
        }
        let f = self.files[fi];
        let (mut line, mut col) = (1u32, 1u32);
        for i in f.start..pos.min(f.end) {
            if self.mem[i as usize] == b'\n' {
                line += 1;
                col = 1;
            } else {
                col += 1;
            }
        }
        // The file's name, whole (`dspan` writes 60 bytes at a time).
        let mut k = 0;
        while k < f.name.n {
            self.dspan(Span {
                s: f.name.s + k,
                n: f.name.n - k,
            });
            k += 60;
        }
        self.dw(b":");
        self.dnum(line);
        self.dw(b":");
        self.dnum(col);
        self.dw(b": ");
        self.dw(what);
    }

    fn error(&mut self, pos: u32, msg: &[u8]) {
        self.err(pos);
        self.dm(msg);
        self.dw(b"\n");
    }

    fn error_span(&mut self, pos: u32, msg: &[u8], s: Span, tail: &[u8]) {
        self.err(pos);
        self.dm(msg);
        self.dw(b"`");
        self.dspan(s);
        self.dw(b"`");
        self.dm(tail);
        self.dw(b"\n");
    }

    // --- HTML ------------------------------------------------------------------

    fn new_el(&mut self, tag: Span, parent: u16, pos: u32) -> u16 {
        if self.nel >= MAX_EL {
            self.bounded = true;
            self.error(pos, msg!(b"too many elements"));
            return NO;
        }
        let id = self.nel as u16;
        self.els[self.nel] = El {
            tag,
            parent,
            dparent: parent,
            pos,
            doc: self.cur_doc,
            ..EL0
        };
        self.nel += 1;
        if parent != NO {
            let p = parent as usize;
            if self.els[p].first == NO {
                self.els[p].first = id;
            } else {
                let l = self.els[p].last as usize;
                self.els[l].next = id;
            }
            self.els[p].last = id;
            self.els[p].elems += 1;
            if self.els[p].dfirst == NO {
                self.els[p].dfirst = id;
            } else {
                let l = self.els[p].dlast as usize;
                self.els[l].dnext = id;
            }
            self.els[p].dlast = id;
        }
        id
    }

    /// The element `e` is: itself, or for a split inline's later part,
    /// the element it continues.
    fn orig(&self, e: u16) -> u16 {
        match self.els.get(e as usize) {
            Some(el) if el.split_of != NO => el.split_of,
            _ => e,
        }
    }

    fn tag_is(&self, e: u16, t: &[u8]) -> bool {
        e != NO && self.bytes(self.els[e as usize].tag) == t
    }

    fn attr(&self, e: u16, name: &[u8]) -> Option<Attr> {
        let el = &self.els[e as usize];
        (el.attrs as usize..(el.attrs + el.nattr) as usize)
            .map(|i| self.attrs[i])
            .find(|a| self.bytes(a.name) == name)
    }

    /// Decode `src`'s character references (`entity.rs`; as in an
    /// attribute value for `D_ATTR`) onto the end of `mem`, U+0000 as the
    /// tokenizer state `mode` takes it (`D_*`).
    fn decode(&mut self, src: Span, mode: u8) -> Span {
        let start = self.ml as u32;
        let mut i = src.s as usize;
        let end = (src.s + src.n) as usize;
        while i < end {
            let b = self.mem[i];
            if b == 0 && mode != D_DATA {
                if mode != D_TEXT {
                    self.push_mem("\u{FFFD}".as_bytes());
                }
                i += 1;
                continue;
            }
            if b == b'&' && mode != D_NAME {
                if let Some((used, cp, second)) =
                    entity::reference(fixed::at(&self.mem, i..end), mode == D_ATTR, &self.refs)
                {
                    for c in [cp, second] {
                        let mut enc = [0u8; 4];
                        let n = if c == 0 { 0 } else { utf8(c, &mut enc) };
                        self.push_mem(fixed::at(&enc, ..n));
                    }
                    i += used;
                    continue;
                }
            }
            self.push_mem(&[b]);
            i += 1;
        }
        Span {
            s: start,
            n: self.ml as u32 - start,
        }
    }

    /// `s`, or a copy of it on the end of `mem` with U+0000 as U+FFFD
    /// (the tokenizer's tag and attribute names, RAWTEXT, PLAINTEXT).
    #[allow(
        clippy::manual_contains,
        reason = "a NUL is looked for byte by byte: `contains` would bring in `memchr`, not in the image"
    )]
    fn nul_free(&mut self, s: Span) -> Span {
        if !self.bytes(s).iter().any(|&c| c == 0) {
            return s;
        }
        self.decode(s, D_NAME)
    }

    /// The end tags a start tag implies (HTML's "in body" insertion mode,
    /// for the elements Prism admits): an `li` closes the open `li` (a `dd`
    /// or `dt` the open `dd` or `dt`), a block
    /// closes an open `p`, a heading closes a heading that is the current
    /// node, a `button` closes an open `button`; in quirks mode a `table`
    /// does not close a `p`. Returns the new depth.
    fn implied_end(
        &self,
        tag: Span,
        stack: &[u16; MAX_DEPTH],
        mut depth: usize,
        quirks: bool,
    ) -> usize {
        let t = self.bytes(tag);
        let at = |d: usize| self.bytes(self.els[(*fixed::at(&stack[..], d - 1)) as usize].tag);
        let heading = is_heading;
        if t == b"li" {
            let mut k = depth;
            while k > 0 {
                let n = at(k);
                if n == b"li" {
                    depth = k - 1;
                    break;
                }
                // A special element other than address, div and p stops
                // the search; span and the formatting elements are not
                // special.
                if !matches!(as_word(n), "div" | "p" | "span" | "address") && !formatting(n) {
                    break;
                }
                k -= 1;
            }
        }
        if t == b"button" {
            let mut k = depth;
            while k > 0 {
                let n = at(k);
                if n == b"button" {
                    depth = k - 1;
                    break;
                }
                if matches!(as_word(n), "html" | "template") {
                    break;
                }
                k -= 1;
            }
        }
        if t == b"dd" || t == b"dt" {
            let mut k = depth;
            while k > 0 {
                let n = at(k);
                if n == b"dd" || n == b"dt" {
                    depth = k - 1;
                    break;
                }
                if !matches!(as_word(n), "div" | "p" | "span" | "address") && !formatting(n) {
                    break;
                }
                k -= 1;
            }
        }
        let closes_p = words(b"address article aside blockquote center dd details dialog dir div dl dt fieldset figcaption figure footer form header hgroup hr listing main menu nav ol p plaintext search section summary ul li pre xmp", t) || (t == b"table" && !quirks)
            || heading(t);
        if closes_p {
            // A `p` in button scope.
            let mut k = depth;
            while k > 0 {
                let n = at(k);
                if n == b"p" {
                    depth = k - 1;
                    break;
                }
                if matches!(as_word(n), "button" | "html" | "template" | "table") {
                    break;
                }
                k -= 1;
            }
        }
        if heading(t) && depth > 0 && heading(at(depth)) {
            depth -= 1;
        }
        depth
    }

    /// Refuse a tag that closes open formatting elements other than the
    /// one it names (stack entries `from..=to`, 1-based, but the `from`th):
    /// HTML keeps them active and reopens them, a tree Prism does not build.
    fn closes_formatting(&mut self, stack: &[u16; MAX_DEPTH], from: usize, to: usize, pos: u32) {
        for d in from + 1..=to {
            let t = self.els[(*fixed::at(&stack[..], d - 1)) as usize].tag;
            if formatting(self.bytes(t)) {
                self.error_span(
                    pos,
                    msg!(b"this tag closes "),
                    t,
                    msg!(b", which HTML would reopen after it: close it first"),
                );
                return;
            }
        }
    }

    /// Parse the HTML file `file` (a span of `mem`) into elements and
    /// text, as HTML's tokenizer and tree construction do for what Prism
    /// admits (HTML §13.2): the document's structure by its insertion modes
    /// (`html`, `head` and `body` implied where the source leaves them out;
    /// text and elements after `</body>` in the body), comments and bogus
    /// comments (`<?…>`, `<!…>`, `</…>` not starting a tag) dropped, raw
    /// text and RCDATA elements read to their end tag, an end tag that
    /// closes nothing ignored. What it would build differently is refused
    /// where it stands.
    pub fn parse_html(&mut self, file: Span) {
        let mut t = Tree {
            stack: [NO; MAX_DEPTH],
            depth: 0,
            mode: M_INITIAL,
            head: NO,
        };
        self.quirks = false;
        self.doc_pos = file.s;
        let i = file.s as usize;
        let end = (file.s + file.n) as usize;
        // A byte order mark was the encoding's (`input.rs`), taken out.
        if self.html_run(&mut t, i, end).is_none() {
            return;
        }
        // The end of the file: what is still implied is made.
        self.reach_body(&mut t, end as u32);
        // A nested document's encoding is its file's (`nested.rs`).
        if self.cur_doc == 0 {
            self.encoding_settled(file);
            self.parse_frames();
        }
    }

    /// The tree builder over `mem[i..end]`, from the state `t` holds: where
    /// it stopped (`end`, or past it where an inline SVG it holds goes
    /// on), or `None` where an error stops the parse.
    fn html_run(&mut self, t: &mut Tree, i: usize, end: usize) -> Option<usize> {
        let mut i = i;
        let mut text_start = i;
        while i < end {
            if self.mem[i] != b'<' {
                i += 1;
                continue;
            }
            // What the `<` starts, and where that ends (`TK_*`).
            let (kind, next) = markup(fixed::at(&self.mem, i..end));
            let next = i + next;
            if kind == TK_TEXT {
                i = next;
                continue;
            }
            self.chars(t, text_start, i);
            let pos = i as u32;
            if kind == TK_DOCTYPE {
                if t.mode == M_INITIAL {
                    self.doctype(pos, i + 9, next);
                    t.mode = M_BEFORE_HTML;
                }
                i = next;
            } else if kind == TK_SKIP {
                i = next;
            } else {
                let closing = kind == TK_END;
                let Some((tag, j)) = self.tag_token(i, end, closing) else {
                    // The file ends inside the tag: HTML drops it.
                    text_start = end;
                    break;
                };
                i = j;
                if closing {
                    self.nattr = tag.attrs as usize;
                    self.end_tag(t, &tag);
                } else {
                    i = self.start_tag(t, &tag, i, end)?;
                }
            }
            text_start = i;
        }
        self.chars(t, text_start, end);
        Some(i)
    }

    /// A doctype's name and identifiers (`mem[a..b]`, after `<!DOCTYPE`):
    /// `<!DOCTYPE html>` is no-quirks mode, and so are the identifiers
    /// `no_quirks` knows to be; another name is quirks mode; other
    /// identifiers are refused (quirks or limited-quirks mode, or a list
    /// Prism does not keep).
    fn doctype(&mut self, pos: u32, a: usize, b: usize) {
        let b = if b > a && self.mem[b - 1] == b'>' {
            b - 1
        } else {
            b
        };
        let (html, ids) = {
            let body = trim(fixed::at(&self.mem, a..b));
            let n = body.iter().position(|&c| is_space(c)).unwrap_or(body.len());
            let (name, rest) = (fixed::at(body, ..n), trim(fixed::at(body, n..)));
            (
                name.eq_ignore_ascii_case(b"html"),
                !rest.is_empty() && !no_quirks(rest),
            )
        };
        if !html {
            self.quirks = true;
            return;
        }
        if ids {
            self.error(
                pos,
                msg!(b"a doctype with public or system identifiers: Prism takes `<!DOCTYPE html>`"),
            );
        }
    }

    /// A tag's token at `mem[i]` (`<name ...>` or `</name ...>`): its
    /// name (lowercased in place) and attributes (pushed at `nattr`, the
    /// later of two with one name dropped), and where it ends. `None` when
    /// the file ends inside it.
    fn tag_token(&mut self, i: usize, end: usize, closing: bool) -> Option<(Tag, usize)> {
        let pos = i as u32;
        let mut j = i + 1 + closing as usize;
        let ts = j;
        while j < end && !is_space(self.mem[j]) && !matches!(self.mem[j], b'/' | b'>') {
            self.mem[j] = lower(self.mem[j]);
            j += 1;
        }
        let mut tag = Tag {
            name: self.nul_free(Span {
                s: ts as u32,
                n: (j - ts) as u32,
            }),
            pos,
            attrs: self.nattr as u16,
            nattr: 0,
            self_closing: false,
        };
        loop {
            while j < end && is_space(self.mem[j]) {
                j += 1;
            }
            if j >= end {
                self.nattr = tag.attrs as usize;
                return None;
            }
            match self.mem[j] {
                b'>' => return Some((tag, j + 1)),
                b'/' => {
                    if self.mem.get(j + 1).copied() == Some(b'>') && j + 1 < end {
                        tag.self_closing = true;
                        return Some((tag, j + 2));
                    }
                    j += 1;
                    continue;
                }
                _ => {}
            }
            let apos = j as u32;
            let ns = j;
            // A name's first character may be `=`.
            j += 1;
            self.mem[ns] = lower(self.mem[ns]);
            while j < end && !is_space(self.mem[j]) && !matches!(self.mem[j], b'=' | b'>' | b'/') {
                self.mem[j] = lower(self.mem[j]);
                j += 1;
            }
            let name = self.nul_free(Span {
                s: ns as u32,
                n: (j - ns) as u32,
            });
            while j < end && is_space(self.mem[j]) {
                j += 1;
            }
            let mut val = Span { s: j as u32, n: 0 };
            if j < end && self.mem[j] == b'=' {
                j += 1;
                while j < end && is_space(self.mem[j]) {
                    j += 1;
                }
                if j < end && (self.mem[j] == b'"' || self.mem[j] == b'\'') {
                    let q = self.mem[j];
                    let vs = j + 1;
                    j = vs;
                    while j < end && self.mem[j] != q {
                        j += 1;
                    }
                    if j >= end {
                        self.nattr = tag.attrs as usize;
                        return None;
                    }
                    val = Span {
                        s: vs as u32,
                        n: (j - vs) as u32,
                    };
                    j += 1;
                } else {
                    let vs = j;
                    while j < end && !is_space(self.mem[j]) && self.mem[j] != b'>' {
                        j += 1;
                    }
                    val = Span {
                        s: vs as u32,
                        n: (j - vs) as u32,
                    };
                }
            }
            let first = tag.attrs as usize;
            let dup =
                (first..self.nattr).any(|k| self.bytes(self.attrs[k].name) == self.bytes(name));
            if dup || closing {
                continue;
            }
            if self.nattr >= MAX_ATTR {
                self.bounded = true;
                self.error(apos, msg!(b"too many attributes"));
                continue;
            }
            let val = self.decode(val, D_ATTR);
            self.attrs[self.nattr] = Attr {
                name,
                val,
                pos: apos,
            };
            self.nattr += 1;
            tag.nattr += 1;
        }
    }

    /// Character data `mem[a..b]` in the current insertion mode: white
    /// space before `head` is nothing, in and after `head` it stays there;
    /// other text implies the elements up to `body`.
    fn chars(&mut self, t: &mut Tree, a: usize, b: usize) {
        if a >= b {
            return;
        }
        let mut a = a;
        if t.mode < M_IN_BODY {
            let ws = space_len(fixed::at(&self.mem, a..b));
            if t.mode >= M_IN_HEAD && ws > 0 {
                self.text(a, a + ws, t.current(), D_TEXT);
            }
            a += ws;
            if a >= b {
                return;
            }
            self.reach_body(t, a as u32);
        }
        if t.mode == M_AFTER_BODY && space_len(fixed::at(&self.mem, a..b)) < b - a {
            t.mode = M_IN_BODY;
        }
        self.table_text(t, a, b);
        self.text(a, b, t.current(), D_TEXT);
    }

    /// Make what is implied up to the `body` insertion mode ("anything
    /// else" in each mode before it).
    fn reach_body(&mut self, t: &mut Tree, pos: u32) {
        loop {
            match t.mode {
                M_INITIAL => {
                    // No doctype: quirks mode.
                    self.quirks = true;
                    t.mode = M_BEFORE_HTML;
                }
                M_BEFORE_HTML => {
                    self.implied(t, b"html", pos);
                    t.mode = M_BEFORE_HEAD;
                }
                M_BEFORE_HEAD => {
                    t.head = self.implied(t, b"head", pos);
                    t.mode = M_IN_HEAD;
                }
                M_IN_HEAD_NOSCRIPT => {
                    t.depth = t.depth.saturating_sub(1);
                    t.mode = M_IN_HEAD;
                }
                M_IN_HEAD => {
                    t.depth = t.depth.saturating_sub(1);
                    t.mode = M_AFTER_HEAD;
                }
                M_AFTER_HEAD => {
                    self.implied(t, b"body", pos);
                    t.mode = M_IN_BODY;
                }
                _ => return,
            }
        }
    }

    /// An element the source leaves out, made at the current node and
    /// opened.
    fn implied(&mut self, t: &mut Tree, name: &[u8], pos: u32) -> u16 {
        let s = self.ml as u32;
        self.push_mem(name);
        let tag = Span {
            s,
            n: name.len() as u32,
        };
        let e = self.new_el(tag, t.current(), pos);
        if e != NO {
            self.els[e as usize].attrs = self.nattr as u16;
            (*fixed::at_mut(&mut t.stack[..], t.depth)) = e;
            t.depth += 1;
        }
        e
    }

    /// A start tag in the current insertion mode. Returns where parsing
    /// goes on (past a raw text element's content), or `None` to stop.
    fn start_tag(&mut self, t: &mut Tree, tag: &Tag, i: usize, end: usize) -> Option<usize> {
        let (nb, n) = self.short_name(tag.name);
        let name = fixed::at(&nb, ..n);
        let in_head = words(
            b"base basefont bgsound link meta noframes script style title",
            name,
        );
        loop {
            match t.mode {
                M_INITIAL => {
                    self.quirks = true;
                    t.mode = M_BEFORE_HTML;
                }
                M_BEFORE_HTML => {
                    if name == b"html" {
                        t.mode = M_BEFORE_HEAD;
                        return self.insert(t, tag, i, end, NO);
                    }
                    self.implied(t, b"html", tag.pos);
                    t.mode = M_BEFORE_HEAD;
                }
                M_BEFORE_HEAD if name == b"head" => {
                    t.mode = M_IN_HEAD;
                    let j = self.insert(t, tag, i, end, NO);
                    t.head = t.current();
                    return j;
                }
                M_BEFORE_HEAD if name != b"html" => {
                    t.head = self.implied(t, b"head", tag.pos);
                    t.mode = M_IN_HEAD;
                }
                M_IN_HEAD if in_head || name == b"noscript" => {
                    if name == b"noscript" {
                        t.mode = M_IN_HEAD_NOSCRIPT;
                    }
                    return self.insert(t, tag, i, end, NO);
                }
                M_IN_HEAD_NOSCRIPT if words(b"basefont bgsound link meta noframes style", name) => {
                    return self.insert(t, tag, i, end, NO);
                }
                M_IN_HEAD | M_AFTER_HEAD if name == b"template" => {
                    self.error(tag.pos, msg!(b"a `<template>` in `head` is not admitted"));
                    self.nattr = tag.attrs as usize;
                    return Some(i);
                }
                M_IN_HEAD | M_IN_HEAD_NOSCRIPT | M_AFTER_HEAD if name == b"head" => {
                    self.nattr = tag.attrs as usize;
                    return Some(i);
                }
                M_IN_HEAD_NOSCRIPT if name == b"noscript" => {
                    self.nattr = tag.attrs as usize;
                    return Some(i);
                }
                M_IN_HEAD_NOSCRIPT if name != b"html" => {
                    t.depth = t.depth.saturating_sub(1);
                    t.mode = M_IN_HEAD;
                }
                M_IN_HEAD if name != b"html" => {
                    t.depth = t.depth.saturating_sub(1);
                    t.mode = M_AFTER_HEAD;
                }
                M_AFTER_HEAD if name == b"body" => {
                    t.mode = M_IN_BODY;
                    return self.insert(t, tag, i, end, NO);
                }
                M_AFTER_HEAD if in_head => {
                    // Into the head, which is no longer open.
                    return self.insert(t, tag, i, end, t.head);
                }
                M_AFTER_HEAD if name != b"html" => {
                    self.implied(t, b"body", tag.pos);
                    t.mode = M_IN_BODY;
                }
                M_AFTER_BODY => t.mode = M_IN_BODY,
                _ => {
                    // In body (or `html` anywhere after it is made).
                    if name == b"html" || name == b"body" {
                        self.merge_root(t, tag, name == b"body");
                        return Some(i);
                    }
                    if name == b"head" {
                        self.nattr = tag.attrs as usize;
                        return Some(i);
                    }
                    match self.table_start(t, tag, name) {
                        ctable::TS_INSERT => {}
                        ctable::TS_AGAIN => continue,
                        _ => return Some(i),
                    }
                    if matches!(as_word(name), "frameset" | "frame") {
                        self.error(tag.pos, msg!(b"frames are not admitted"));
                        self.nattr = tag.attrs as usize;
                        return Some(i);
                    }
                    if name == b"math" {
                        // Foreign content: its own namespace and its
                        // attributes' case, which Prism's tree does not keep.
                        self.error(tag.pos, msg!(b"MathML is not admitted"));
                        self.nattr = tag.attrs as usize;
                        return Some(i);
                    }
                    if name == b"image" {
                        // HTML reads `<image>` as `<img>`.
                        let s = self.ml as u32;
                        self.push_mem(b"img");
                        let img = Tag {
                            name: Span { s, n: 3 },
                            ..*tag
                        };
                        return self.start_tag(t, &img, i, end);
                    }
                    if matches!(as_word(name), "a" | "nobr") && self.in_scope(t, name, b"") != 0 {
                        self.error_span(
                            tag.pos,
                            b"a ",
                            tag.name,
                            msg!(b" inside an open one: HTML's adoption agency closes the first, which Prism does not do: close it first"),
                        );
                    }
                    if !in_head {
                        let before = t.depth;
                        t.depth = self.implied_end(tag.name, &t.stack, t.depth, self.quirks);
                        if t.depth < before {
                            self.closes_formatting(&t.stack, t.depth, before, tag.pos);
                        }
                    }
                    return self.insert(t, tag, i, end, NO);
                }
            }
        }
    }

    /// A second `<html>` or `<body>` start tag: HTML adds its attributes
    /// to the element's. One that adds none is nothing; one that would is
    /// refused.
    fn merge_root(&mut self, t: &Tree, tag: &Tag, body: bool) {
        let target = if body {
            match t.stack.get(1) {
                Some(&b) if t.depth > 1 && self.tag_is(b, b"body") => b,
                _ => NO,
            }
        } else {
            t.stack[0]
        };
        let first = tag.attrs as usize;
        let adds = target != NO
            && (first..first + tag.nattr as usize)
                .any(|k| self.attr(target, self.bytes(self.attrs[k].name)).is_none());
        self.nattr = first;
        if adds {
            self.error_span(
                tag.pos,
                b"a second ",
                tag.name,
                msg!(b" start tag adds attributes to the first: write them there"),
            );
        }
    }

    /// Insert the element `tag` names at the current node (or under
    /// `parent`, which is not opened), its attributes with it; read a raw
    /// text or RCDATA element's content; open what is neither void nor
    /// self-closed. Returns where parsing goes on, or `None` to stop.
    fn insert(
        &mut self,
        t: &mut Tree,
        tag: &Tag,
        i: usize,
        end: usize,
        parent: u16,
    ) -> Option<usize> {
        let pos = tag.pos;
        let parent = if parent != NO { parent } else { t.current() };
        let e = self.new_el(tag.name, parent, pos);
        if e == NO {
            return None;
        }
        self.els[e as usize].attrs = tag.attrs;
        self.els[e as usize].nattr = tag.nattr;
        let mut i = i;
        let t_name = tag.name;
        let (nb, nn) = self.short_name(t_name);
        let tn = fixed::at(&nb, ..nn);
        if tn == b"meta" && self.enc_tentative {
            self.meta_encoding(e, pos);
        }
        if tn == b"svg" {
            // The SVG, to its end tag, is the compiler's to draw: its
            // content is not HTML, and makes no elements.
            // Where HTML's foreign content rules end it (`foreign.rs`).
            if tag.nattr as usize > foreign::ATTRS {
                self.error(
                    pos,
                    msg!(b"an SVG element with more attributes than Prism holds"),
                );
                return None;
            }
            let mut fos = ([(0, 0, 0); svg::MAX_FO], 0);
            let stop = if tag.self_closing {
                i
            } else {
                match self.svg_end(t, i, end, &mut fos) {
                    Ok(stop) => stop,
                    Err((at, why)) => {
                        self.error(at as u32, why);
                        return None;
                    }
                }
            };
            let src = Span {
                s: pos,
                n: (stop - pos as usize) as u32,
            };
            if nested::web(self.url_base(pos)) {
                // In a document nested over http(s), the reference browser draws a
                // `<mask>`'s masking off by the frame's offset (`mask.rs`).
                let b = fixed::at(&self.mem, pos as usize..stop);
                let mask = (0..b.len().saturating_sub(5)).find(|&k| {
                    b[k] == b'<'
                        && (*fixed::at(b, k + 1..k + 5)).eq_ignore_ascii_case(b"mask")
                        && !(*fixed::at(b, k + 5)).is_ascii_alphanumeric()
                });
                if let Some(k) = mask {
                    self.error(
                        pos + k as u32,
                        msg!(b"a `<mask>` in a document nested over http(s) is drawn by the browser off by the frame's offset: not drawn by Prism"),
                    );
                }
            }
            self.add_pic(e, src, Span::default(), false, pos);
            self.svg_styles(pos as usize, stop);
            if fos.1 > 0 && !self.html_in_fo(e, src, &fos) {
                return None;
            }
            return Some(stop);
        }
        if tn == b"img" {
            // Its `src`, or what its `<picture>` or `srcset` chooses.
            self.img_source(e);
        }
        if matches!(as_word(tn), "object" | "embed") {
            // A picture, a nested document or its fallback (`nested.rs`).
            self.embed_seen(e);
        }
        let void = words(b"area base basefont bgsound br col embed hr img input keygen link meta param source track wbr", tn);
        // Raw text (to the end tag, as it stands) and RCDATA (entities
        // decoded): the element's one text child.
        let raw = words(b"style script xmp iframe noembed noframes plaintext", tn);
        let rcdata = matches!(as_word(tn), "title" | "textarea");
        if raw || rcdata {
            let is_style = tn == b"style";
            let is_script = tn == b"script";
            if tn == b"textarea" {
                i += newline_at(fixed::at(&self.mem, ..end), i);
            }
            let (k, close) = if tn == b"plaintext" {
                (end, end)
            } else {
                raw_end(fixed::at(&self.mem, ..end), i, tn)
            };
            let content = Span {
                s: i as u32,
                n: (k - i) as u32,
            };
            if is_script {
                self.error(pos, msg!(b"`<script>` is not admitted"));
            } else if tn == b"iframe" {
                // Its document is its `srcdoc` or `src` (`nested.rs`);
                // what it holds is never shown, but is in the tree dump.
                self.frame_seen(e);
                self.els[e as usize].text = content;
            } else if is_style {
                if self.nsheets < MAX_FILES {
                    // Its `media` false: no sheet (`atrules.rs`).
                    if let Some(m) = self.media_attr(e) {
                        self.push_sheet(content, self.cur_doc, content.s, 0, m);
                    }
                } else {
                    self.bounded = true;
                    self.error(pos, msg!(b"more stylesheets than an image holds (16)"));
                }
                // Its text, for the tree dump (`has_text` stays false: it
                // is a stylesheet, not content).
                self.els[e as usize].text = content;
            } else if k > i && rcdata {
                self.text(i, k, e, D_RCDATA);
            } else if k > i {
                self.raw_text(i, k, e);
            }
            return Some(close);
        }
        if tn == b"link" {
            self.link(e);
        }
        // A newline just after `<pre>` or `<listing>` is not content.
        if matches!(as_word(tn), "pre" | "listing") {
            i += newline_at(fixed::at(&self.mem, ..end), i);
        }
        // `/>` closes only a void element (or a foreign one): on any other
        // HTML element it is nothing.
        if !void {
            if t.depth >= MAX_DEPTH {
                self.bounded = true;
                self.error(pos, msg!(b"elements nest too deeply"));
                return None;
            }
            // Text inside the element is one level more.
            if t.depth + 2 > self.profile.max_depth {
                self.over_profile(
                    pos,
                    msg!(b"elements nest more deeply than a session lays out"),
                    (t.depth + 2) as u32,
                    self.profile.max_depth,
                );
            }
            (*fixed::at_mut(&mut t.stack[..], t.depth)) = e;
            t.depth += 1;
        }
        Some(i)
    }

    /// An end tag in the current insertion mode.
    fn end_tag(&mut self, t: &mut Tree, tag: &Tag) {
        let (nb, n) = self.short_name(tag.name);
        let name = fixed::at(&nb, ..n);
        let structural = matches!(as_word(name), "head" | "body" | "html" | "br");
        loop {
            match t.mode {
                M_INITIAL => {
                    self.quirks = true;
                    t.mode = M_BEFORE_HTML;
                }
                M_BEFORE_HTML | M_BEFORE_HEAD if !structural => return,
                M_BEFORE_HTML => {
                    self.implied(t, b"html", tag.pos);
                    t.mode = M_BEFORE_HEAD;
                }
                M_BEFORE_HEAD => {
                    t.head = self.implied(t, b"head", tag.pos);
                    t.mode = M_IN_HEAD;
                }
                M_IN_HEAD_NOSCRIPT if name == b"noscript" => {
                    t.depth = t.depth.saturating_sub(1);
                    t.mode = M_IN_HEAD;
                    return;
                }
                M_IN_HEAD_NOSCRIPT if name == b"br" => {
                    t.depth = t.depth.saturating_sub(1);
                    t.mode = M_IN_HEAD;
                }
                M_IN_HEAD_NOSCRIPT => return,
                M_IN_HEAD if name == b"head" => {
                    t.depth = t.depth.saturating_sub(1);
                    t.mode = M_AFTER_HEAD;
                    return;
                }
                M_IN_HEAD | M_AFTER_HEAD if !matches!(as_word(name), "body" | "html" | "br") => {
                    return
                }
                M_IN_HEAD => {
                    t.depth = t.depth.saturating_sub(1);
                    t.mode = M_AFTER_HEAD;
                }
                M_AFTER_HEAD => {
                    self.implied(t, b"body", tag.pos);
                    t.mode = M_IN_BODY;
                }
                M_AFTER_BODY if name == b"html" => return,
                M_AFTER_BODY => t.mode = M_IN_BODY,
                _ => {
                    self.body_end_tag(t, tag, name);
                    return;
                }
            }
        }
    }

    /// An end tag in the `body` insertion mode.
    fn body_end_tag(&mut self, t: &mut Tree, tag: &Tag, name: &[u8]) {
        if self.table_end(t, tag, name) {
            return;
        }
        let heading = is_heading;
        match as_word(name) {
            "template" => self.close_named(t, tag),
            "body" | "html" => {
                if self.in_scope(t, b"body", b"") != 0 {
                    t.mode = M_AFTER_BODY;
                }
            }
            "br" => {
                // As `<br>` with no attributes.
                let e = self.new_el(tag.name, t.current(), tag.pos);
                if e != NO {
                    self.els[e as usize].attrs = self.nattr as u16;
                }
            }
            "p" => {
                if self.in_scope(t, b"p", b"button") == 0 {
                    // No `p` to close: an empty one is made.
                    let e = self.new_el(tag.name, t.current(), tag.pos);
                    if e != NO {
                        self.els[e as usize].attrs = self.nattr as u16;
                    }
                    return;
                }
                self.close_named(t, tag);
            }
            "li" => {
                if self.in_scope(t, b"li", b"ol ul") != 0 {
                    self.close_named(t, tag);
                }
            }
            _ if heading(name) => {
                let k = self.in_scope(t, b"", b"");
                if k != 0 {
                    self.closes_formatting(&t.stack, k, t.depth, tag.pos);
                    t.depth = k - 1;
                }
            }
            _ if scoped_end(name) => {
                if self.in_scope(t, name, b"") != 0 {
                    self.close_named(t, tag);
                }
            }
            _ if formatting(name) => {
                // The adoption agency: what it does when the element is
                // not the current node and an element HTML treats as
                // special stands above it, Prism does not do.
                let k = self.in_scope(t, name, b"");
                if k == 0 {
                    return;
                }
                for d in k + 1..=t.depth {
                    let n = self.els[(*fixed::at(&t.stack[..], d - 1)) as usize].tag;
                    if special(self.bytes(n)) {
                        self.error_span(
                            tag.pos,
                            msg!(b"this end tag would move "),
                            n,
                            msg!(b" out of the formatting element it closes (HTML's adoption agency): close it first"),
                        );
                        return;
                    }
                }
                self.closes_formatting(&t.stack, k, t.depth, tag.pos);
                t.depth = k - 1;
            }
            _ => {
                // Any other end tag: the nearest open element with its
                // name, unless an element HTML treats as special comes
                // first.
                let mut k = t.depth;
                while k > 0 {
                    let n = self.bytes(self.els[(*fixed::at(&t.stack[..], k - 1)) as usize].tag);
                    if n == name {
                        self.closes_formatting(&t.stack, k, t.depth, tag.pos);
                        t.depth = k - 1;
                        return;
                    }
                    if special(n) {
                        return;
                    }
                    k -= 1;
                }
            }
        }
    }

    /// Close the nearest open element named as `tag` is (known to be in
    /// scope), and what is open above it.
    fn close_named(&mut self, t: &mut Tree, tag: &Tag) {
        let mut k = t.depth;
        while k > 0
            && self.bytes(self.els[(*fixed::at(&t.stack[..], k - 1)) as usize].tag)
                != self.bytes(tag.name)
        {
            k -= 1;
        }
        if k > 0 {
            self.closes_formatting(&t.stack, k, t.depth, tag.pos);
            t.depth = k - 1;
        }
    }

    /// The stack position (1-based) of the nearest open element `name`
    /// (empty: any heading), if it is in scope (HTML's "has an element in
    /// scope", with the space-separated names `extra` as further limits);
    /// 0 if not.
    fn in_scope(&self, t: &Tree, name: &[u8], extra: &[u8]) -> usize {
        let is = |n: &[u8]| {
            if name.is_empty() {
                is_heading(n)
            } else {
                n == name
            }
        };
        let mut k = t.depth;
        while k > 0 {
            let n = self.bytes(self.els[(*fixed::at(&t.stack[..], k - 1)) as usize].tag);
            if is(n) {
                return k;
            }
            let limit = words(
                b"applet caption html table td th marquee object template",
                n,
            ) || extra.split(|&c| c == b' ').any(|x| x == n);
            if limit {
                return 0;
            }
            k -= 1;
        }
        0
    }

    /// A tag name as a copy, to match while `self` changes; empty when it
    /// is longer than any Prism matches.
    fn short_name(&self, s: Span) -> ([u8; 16], usize) {
        let mut nb = [0u8; 16];
        let b = self.bytes(s);
        if b.len() > nb.len() {
            return (nb, 0);
        }
        fixed::put(&mut nb, 0, b);
        (nb, b.len())
    }

    /// Text of a raw text element (`mem[a..b]`, entities not decoded): an
    /// anonymous text child of `parent`.
    fn raw_text(&mut self, a: usize, b: usize, parent: u16) {
        let text = self.nul_free(Span {
            s: a as u32,
            n: (b - a) as u32,
        });
        let tag = self.push_text_tag();
        let e = self.new_el(tag, parent, a as u32);
        if e == NO {
            return;
        }
        self.els[parent as usize].elems -= 1;
        let el = &mut self.els[e as usize];
        el.anon = true;
        el.has_text = true;
        el.text = text;
        el.kind = K_RUN;
    }

    /// The document tree the HTML front end built, in html5lib-tests'
    /// `#document` form: a line a node, `| ` and two spaces a level;
    /// elements as `<tag>` with their attributes beneath, sorted by name;
    /// text in double quotes, adjacent chunks as one node (as the DOM has
    /// them); a `template`'s children under `content`; a `style`'s text as
    /// its child. Prism's tree has no comment or doctype nodes: nothing it
    /// admits observes them. Run after `parse_html`, before the passes that
    /// rearrange the box tree (it follows the document tree's links).
    /// Returns the bytes written, or `None` when `out` is too small.
    pub fn tree_dump(&self, out: &mut [u8]) -> Option<usize> {
        let mut w = Dump {
            out,
            n: 0,
            full: false,
        };
        for e in 0..self.nel {
            if self.els[e].dparent == NO && !self.els[e].anon {
                self.dump_el(e as u16, 0, &mut w);
            }
        }
        (!w.full).then_some(w.n)
    }

    fn dump_el(&self, e: u16, depth: usize, w: &mut Dump) {
        // An inline SVG: its elements, as HTML makes them.
        if self.dump_svg(e, depth, w) {
            return;
        }
        let el = self.els[e as usize];
        w.line(depth);
        w.put(b"<");
        w.put(self.bytes(el.tag));
        w.put(b">\n");
        // Attributes by name (then by order, should two share one).
        let range = el.attrs as usize..(el.attrs + el.nattr) as usize;
        let mut last: Option<(&[u8], usize)> = None;
        loop {
            let mut best: Option<(&[u8], usize)> = None;
            for k in range.clone() {
                let key = (self.bytes(self.attrs[k].name), k);
                if last.is_some_and(|l| key <= l) {
                    continue;
                }
                if best.is_none_or(|b| key < b) {
                    best = Some(key);
                }
            }
            let Some((name, k)) = best else {
                break;
            };
            w.line(depth + 1);
            w.put(name);
            w.put(b"=\"");
            w.put(self.bytes(self.attrs[k].val));
            w.put(b"\"\n");
            last = best;
        }
        let mut inner = depth + 1;
        if self.bytes(el.tag) == b"template" {
            w.line(inner);
            w.put(b"content\n");
            inner += 1;
        }
        if !el.anon && !el.has_text && el.text.n > 0 {
            w.line(inner);
            w.put(b"\"");
            w.put(self.bytes(el.text));
            w.put(b"\"\n");
        }
        let mut c = el.dfirst;
        while c != NO {
            if !self.els[c as usize].anon {
                self.dump_el(c, inner, w);
                c = self.els[c as usize].dnext;
                continue;
            }
            w.line(inner);
            w.put(b"\"");
            while c != NO && self.els[c as usize].anon {
                w.put(self.bytes(self.els[c as usize].text));
                c = self.els[c as usize].dnext;
            }
            w.put(b"\"\n");
        }
    }

    /// A chunk of character data: an anonymous text child of `parent`,
    /// kept with its white space (the layout collapses it as `white-space`
    /// says). Whitespace outside any element is nothing.
    fn text(&mut self, a: usize, b: usize, parent: u16, mode: u8) {
        if a >= b {
            return;
        }
        let blank = self.mem[a..b].iter().all(|&c| is_space(c));
        if parent == NO {
            if !blank {
                self.error(a as u32, msg!(b"text outside any element"));
            }
            return;
        }
        let t = self.decode(
            Span {
                s: a as u32,
                n: (b - a) as u32,
            },
            mode,
        );
        // Text of nothing but U+0000, which the tree builder drops.
        if t.n == 0 {
            return;
        }
        let tag = self.push_text_tag();
        let e = self.new_el(tag, parent, a as u32);
        if e == NO {
            return;
        }
        self.els[parent as usize].elems -= 1;
        let el = &mut self.els[e as usize];
        el.anon = true;
        el.has_text = true;
        el.text = t;
        el.kind = K_RUN;
    }

    /// The tag anonymous text carries, `#text`.
    fn push_text_tag(&mut self) -> Span {
        let s = self.ml as u32;
        self.push_mem(b"#text");
        Span { s, n: 5 }
    }

    /// An element whose only content is one chunk of text holds it
    /// itself; a blank one is dropped.
    fn fold_text(&mut self, e: usize) {
        let el = self.els[e];
        let c = el.first;
        if c == NO || self.els[c as usize].next != NO || !self.els[c as usize].anon {
            return;
        }
        // Text a `display: contents` element left here inherits from it,
        // so it stays a run of its own.
        let from = self.els[c as usize].dparent;
        let own = if el.wrap { el.dparent } else { e as u16 };
        if from != NO && own != NO && self.orig(from) != self.orig(own) {
            return;
        }
        let t = self.els[c as usize].text;
        self.els[c as usize].skip = true;
        if el.kind == K_RUN || !self.blank(t) || self.keeps_blank(e as u16, t, el.pos) {
            self.els[e].has_text = true;
            self.els[e].text = t;
        }
    }

    /// Whether `e`'s `white-space` keeps blank text `t` (`pre`,
    /// `pre-wrap`, `break-spaces`, `preserve-spaces`; `pre-line` when it
    /// holds a newline), by unconditional rules on it or the nearest
    /// ancestor setting its collapse: the text alone is then lines, as in
    /// The reference browser. A condition that would keep it is refused at `pos`.
    fn keeps_blank(&mut self, e: u16, t: Span, pos: u32) -> bool {
        #[allow(
            clippy::manual_contains,
            reason = "a newline pre-line keeps in blank text: no memchr in a PIC module"
        )]
        let nl = self.bytes(t).iter().any(|&b| b == b'\n');
        let mut ms = [Match {
            spec: 0,
            order: 0,
            rule: 0,
            cond: Cond::True,
        }; MAX_MATCH];
        let mut a = e;
        while a != NO {
            let (n, mut c) = (self.matches(a, &mut ms), None);
            for m in fixed::at(&ms, ..n) {
                let rule = self.rules[m.rule as usize];
                for d in rule.decl..rule.decl + rule.ndecl {
                    let decl = self.decls[d as usize];
                    let w = white_space(self.bytes(decl.prop), self.bytes(decl.val));
                    let Some(w) = w.filter(|w| w & WS_KEEP_COLLAPSE == 0) else {
                        continue;
                    };
                    let keep = kept_blank(w, nl);
                    if m.cond != Cond::True && keep {
                        self.error(pos, msg!(b"an element holding only white space whose `white-space` keeps it under a condition is not laid out yet"));
                    }
                    if m.cond == Cond::True {
                        c = Some(keep);
                    }
                }
            }
            if let Some(k) = c {
                return k;
            }
            a = self.els[a as usize].dparent;
        }
        false
    }

    /// Whether `e` is a block of text alone: a `K_TEXT` element whose
    /// children (its text, folded into it) are all skipped, so no inline
    /// element, generated content or line break.
    pub(super) fn text_alone(&self, e: u16) -> bool {
        let el = self.els[e as usize];
        let mut c = el.first;
        while c != NO {
            if !self.els[c as usize].skip {
                return false;
            }
            c = self.els[c as usize].next;
        }
        el.kind == K_TEXT
    }

    /// Whether `t` is only white space.
    fn blank(&self, t: Span) -> bool {
        self.bytes(t).iter().all(|&c| is_space(c))
    }

    /// Whether element `c` is inline-level: anonymous text, a `span` (or
    /// the like) or `br` that is `display: inline`, or an atomic inline.
    fn inline_level(&mut self, c: u16) -> bool {
        let el = self.els[c as usize];
        if el.anon {
            return true;
        }
        let t = self.bytes(el.tag);
        t == b"br"
            || t == b"wbr"
            || ((phrasing(t) || el.pseudo != PE_NONE) && self.quiet_layout(c).display == D_INLINE)
            || self.atomic(c)
    }

    /// `layout_of(c)`, asked before its kind is decided: `kind_of`
    /// reports its layout.
    fn quiet_layout(&mut self, c: u16) -> Layout {
        let (diag, errors) = (self.diag_len, self.errors);
        let l = self.layout_of(c);
        self.diag_len = diag;
        self.errors = errors;
        l
    }

    /// Whether element `c` is an atomic inline (CSS 2 §9.2.2): an
    /// `inline-block`, `inline-flex` or `inline-grid` box, or an image
    /// that is `display: inline` (a replaced element).
    fn atomic(&mut self, c: u16) -> bool {
        let el = self.els[c as usize];
        let l = self.quiet_layout(c);
        !el.anon
            && (l.atomic
                || ((matches!(as_word(self.bytes(el.tag)), "img" | "svg" | "video")
                    || self.embeds_picture(c))
                    && l.display == D_INLINE))
    }

    /// Element `e` shows a picture: inline source `src`, or the SVG file
    /// at `path`.
    fn add_pic(&mut self, e: u16, src: Span, path: Span, file: bool, pos: u32) {
        if self.npics >= MAX_PICS {
            self.error(pos, msg!(b"more pictures (SVGs) than a document holds"));
            return;
        }
        // An `<img src>`'s fragment is the picture's, not the file's name.
        let (path, frag) = match self.bytes(path).iter().position(|&c| c == b'#') {
            Some(h) => (
                Span {
                    s: path.s,
                    n: h as u32,
                },
                Span {
                    s: path.s + h as u32 + 1,
                    n: path.n - h as u32 - 1,
                },
            ),
            None => (path, Span::default()),
        };
        let mut pic = Pic {
            el: e,
            src,
            path,
            file,
            frag,
            ..Pic::default()
        };
        // An inline `<svg>` whose `<use>` names a file (a sprite): that file
        // is read beside the document, as an `<img src>` is.
        if !file {
            if let Some((a, b)) = svg::use_file(self.bytes(src)) {
                pic.path = Span {
                    s: src.s + a as u32,
                    n: (b - a) as u32,
                };
                pic.file = true;
                pic.sprite = true;
            }
        }
        self.pics[self.npics] = pic;
        self.els[e as usize].pic = self.npics as u16;
        self.npics += 1;
    }

    /// The path of picture `k`'s file, for loading.
    pub fn pic_path(&self, k: usize) -> &[u8] {
        self.bytes(self.pics[k].path)
    }

    /// Picture `k`'s file has been read as the last file.
    pub fn pic_loaded(&mut self, k: usize) {
        let f = self.last_file();
        if self.pics[k].sprite {
            self.pics[k].ext = f;
        } else {
            self.pics[k].src = f;
        }
    }

    /// A warning about picture `k`'s `<img src>`, its file named.
    pub fn pic_warning(&mut self, k: usize, msg: &[u8]) {
        let (e, p) = (self.pics[k].el, self.pics[k].path);
        let pos = self
            .attr(e, b"src")
            .map_or(self.els[e as usize].pos, |a| a.pos);
        self.warn(pos);
        self.dm(msg);
        self.dw(b"`");
        self.dspan(p);
        self.dw(b"`\n");
    }

    /// The memory past what is held: room to read into that is not kept.
    pub fn scratch(&mut self) -> &mut [u8] {
        let at = self.ml;
        &mut self.mem[at..]
    }

    /// Element `e`'s name to type selectors: its tag, or `img` for a
    /// broken image shown as its alt text.
    fn type_name(&self, e: u16) -> &[u8] {
        let el = &self.els[e as usize];
        if el.was_img {
            b"img"
        } else {
            self.bytes(el.tag)
        }
    }

    /// Picture `k`'s `<img src>` cannot be read or holds no image: HTML's
    /// broken state, which the reference browser draws as a non-empty
    /// `alt`'s text, an inline run in the element's style (not a
    /// replaced box, so its `width` and `height` attributes do nothing);
    /// with no `alt`, a box of the size its rules and attributes give
    /// (24 x 24, ratio 1, when they give none) with a recessed border and
    /// Prism's own broken-image icon (`broken_svg`, D35 amended); with `alt=""` the same box
    /// with no icon, and no box at all when nothing sizes it. `src` is
    /// already the 24 x 24 empty SVG the driver made.
    pub fn pic_broken(&mut self, k: usize) {
        let e = self.pics[k].el;
        if self.embeds_picture(e) {
            // The reference browser shows an `<object>`'s fallback, an empty `<embed>`.
            self.pic_error(
                k,
                msg!(b"an `<object>` or `<embed>` whose picture cannot be read is not admitted yet: "),
            );
            return;
        }
        self.pic_warning(
            k,
            msg!(b"this image cannot be read or is no image: it is drawn as a broken image: "),
        );
        let alt = self.attr(e, b"alt");
        let Some(a) = alt.filter(|a| a.val.n > 0) else {
            self.pics[k].broken = if alt.is_some() {
                BROKEN_BOX
            } else {
                BROKEN_ICON
            };
            return;
        };
        let pos = self.els[e as usize].pos;
        let s = self.ml as u32;
        let tag = self.push_text_tag();
        if !self.push_mem(b"span") {
            return;
        }
        let c = self.new_el(tag, e, pos);
        if c == NO {
            return;
        }
        self.pics[k].src = Span::default();
        let el = &mut self.els[e as usize];
        el.pic = NO;
        el.tag = Span { s: s + 5, n: 4 };
        el.was_img = true;
        el.elems -= 1;
        let t = &mut self.els[c as usize];
        t.anon = true;
        t.has_text = true;
        t.text = a.val;
        t.kind = K_RUN;
    }

    pub fn pic_error(&mut self, k: usize, msg: &[u8]) {
        let (e, p) = (self.pics[k].el, self.pics[k].path);
        if self.pics[k].sprite {
            // The driver's words are an `<img>`'s: say what was read.
            self.error_span(
                p.s,
                msg!(b"the SVG file a `<use>` names cannot be read (a relative path, beside the document, to a `.svg` file): "),
                p,
                b"",
            );
            return;
        }
        let pos = self
            .attr(e, b"src")
            .map_or(self.els[e as usize].pos, |a| a.pos);
        self.error_span(pos, msg, p, b"");
    }

    /// A `<link>`: a stylesheet (`rel` has `stylesheet`, an `href`, and
    /// neither `alternate` nor `disabled`) is read and applied; any other
    /// link (`help`, `author`, `icon`, a reftest's `match`, an alternate or
    /// disabled stylesheet, one with no `href`) makes no box and applies
    /// nothing a document renders, so it is admitted and left alone.
    fn link(&mut self, e: u16) {
        let Some(rel) = self.attr(e, b"rel").map(|a| a.val) else {
            return;
        };
        let (sheet, alternate) = {
            let tokens = || self.bytes(rel).split(|&c| is_space(c));
            (
                tokens().any(|t| t.eq_ignore_ascii_case(b"stylesheet")),
                tokens().any(|t| t.eq_ignore_ascii_case(b"alternate")),
            )
        };
        let href = self.attr(e, b"href");
        if !sheet || alternate || self.attr(e, b"disabled").is_some() {
            return;
        }
        let Some(h) = href else {
            return;
        };
        let Some(m) = self.media_attr(e) else {
            return;
        };
        if self.nlinks < MAX_FILES {
            self.link_media[self.nlinks] = m;
            self.links[self.nlinks] = h.val;
            self.link_pos[self.nlinks] = self.els[e as usize].pos;
            self.link_cs[self.nlinks] = self
                .attr(e, b"charset")
                .map_or(Span { s: 0, n: 0 }, |a| a.val);
            self.link_doc[self.nlinks] = self.cur_doc;
            self.link_imp[self.nlinks] = 0;
            self.nlinks += 1;
        } else {
            self.bounded = true;
            let pos = self.els[e as usize].pos;
            self.error(pos, msg!(b"more stylesheets than an image holds (16)"));
        }
    }

    /// Note a linked stylesheet that has been loaded as the last file.
    pub fn add_sheet(&mut self, s: Span) {
        self.push_sheet(s, 0, s.s, 0, None);
    }

    /// Note link `i`'s stylesheet, loaded as the last file `s`, for the
    /// document that links it.
    pub fn add_link_sheet(&mut self, i: usize, s: Span) {
        let m = self.link_media[i];
        self.push_sheet(s, self.link_doc[i], self.link_pos[i], i as u8 + 1, m);
    }

    pub fn link_href(&self, i: usize) -> &[u8] {
        self.bytes(self.links[i])
    }

    pub fn link_error(&mut self, i: usize, msg: &[u8]) {
        let (pos, h) = (self.link_pos[i], self.links[i]);
        self.error_span(pos, msg, h, b"");
    }

    // --- Expressions -----------------------------------------------------------

    fn xbyte(&mut self, b: u8) {
        if self.xl < XS {
            self.xs[self.xl] = b;
            self.xl += 1;
        } else if self.xl == XS {
            self.xl += 1;
            self.error(
                0,
                msg!(b"the document's expressions do not fit the compiler"),
            );
        }
    }

    fn xu32(&mut self, v: u32) {
        for b in v.to_le_bytes() {
            self.xbyte(b);
        }
    }

    fn xconst(&mut self, v: i32) -> X {
        let off = self.xl as u32;
        self.xbyte(X_CONST);
        self.xu32(v as u32);
        X {
            off,
            len: (self.xl.min(XS) as u32).saturating_sub(off),
            index: false,
        }
    }

    /// `a` then `b` then `op`, as a new expression.
    fn xjoin(&mut self, a: X, b: X, op: u8) -> X {
        let off = self.xl as u32;
        for k in 0..a.len {
            let v = self.xs[(a.off + k) as usize];
            self.xbyte(v);
        }
        for k in 0..b.len {
            let v = self.xs[(b.off + k) as usize];
            self.xbyte(v);
        }
        self.xbyte(op);
        X {
            off,
            len: (self.xl.min(XS) as u32).saturating_sub(off),
            index: a.index || b.index,
        }
    }

    fn and(&mut self, a: Cond, b: Cond) -> Cond {
        match (a, b) {
            (Cond::False, _) | (_, Cond::False) => Cond::False,
            (Cond::True, c) | (c, Cond::True) => c,
            (Cond::Expr(x), Cond::Expr(y)) => Cond::Expr(self.xjoin(x, y, X_AND)),
        }
    }

    fn or(&mut self, a: Cond, b: Cond) -> Cond {
        match (a, b) {
            (Cond::True, _) | (_, Cond::True) => Cond::True,
            (Cond::False, c) | (c, Cond::False) => c,
            (Cond::Expr(x), Cond::Expr(y)) => Cond::Expr(self.xjoin(x, y, X_OR)),
        }
    }

    /// Compile a binding expression (`data-show`, `data-arg`, ...):
    /// `||` over `&&` over comparisons over `+`/`-` of model ints,
    /// integers and `$index`, with parentheses.
    /// `expr` for an attribute of element `e`: `$index` only inside a
    /// template.
    fn expr_on(&mut self, e: u16, a: Attr) -> Option<X> {
        let x = self.expr(a)?;
        if x.index && self.els[e as usize].tmpl == NO {
            self.error(
                a.pos,
                msg!(b"`$index` is only defined inside a `data-each` template"),
            );
            return None;
        }
        Some(x)
    }

    fn expr(&mut self, a: Attr) -> Option<X> {
        let src = a.val;
        let mut p = Parser {
            i: src.s as usize,
            end: (src.s + src.n) as usize,
            ok: true,
            index: false,
        };
        let off = self.xl as u32;
        self.x_or(&mut p);
        p.ws(&self.mem);
        if !p.ok || p.i != p.end {
            self.error_span(a.pos, msg!(b"malformed expression "), src, b"");
            return None;
        }
        Some(X {
            off,
            len: (self.xl.min(XS) as u32).saturating_sub(off),
            index: p.index,
        })
    }

    fn x_or(&mut self, p: &mut Parser) {
        self.x_and(p);
        while p.ok && p.eat(&self.mem, b"||") {
            self.x_and(p);
            self.xbyte(X_OR);
        }
    }

    fn x_and(&mut self, p: &mut Parser) {
        self.x_cmp(p);
        while p.ok && p.eat(&self.mem, b"&&") {
            self.x_cmp(p);
            self.xbyte(X_AND);
        }
    }

    fn x_cmp(&mut self, p: &mut Parser) {
        self.x_add(p);
        let ops: [(&[u8], u8); 6] = [
            (b"==", X_EQ),
            (b"!=", X_NE),
            (b"<=", X_LE),
            (b">=", X_GE),
            (b"<", X_LT),
            (b">", X_GT),
        ];
        for (t, op) in ops {
            if p.ok && p.eat(&self.mem, t) {
                self.x_add(p);
                self.xbyte(op);
                return;
            }
        }
    }

    fn x_add(&mut self, p: &mut Parser) {
        self.x_primary(p);
        loop {
            if p.ok && p.eat(&self.mem, b"+") {
                self.x_primary(p);
                self.xbyte(X_ADD);
            } else if p.ok && p.eat(&self.mem, b"-") {
                self.x_primary(p);
                self.xbyte(X_SUB);
            } else {
                return;
            }
        }
    }

    fn x_primary(&mut self, p: &mut Parser) {
        p.ws(&self.mem);
        if p.i >= p.end {
            p.ok = false;
            return;
        }
        let c = self.mem[p.i];
        if c == b'(' {
            p.i += 1;
            self.x_or(p);
            if !p.eat(&self.mem, b")") {
                p.ok = false;
            }
        } else if c == b'!' {
            p.i += 1;
            self.x_primary(p);
            self.xbyte(X_NOT);
        } else if c == b'-' || c.is_ascii_digit() {
            let neg = c == b'-';
            if neg {
                p.i += 1;
            }
            let mut v: i64 = 0;
            let s = p.i;
            while p.i < p.end && self.mem[p.i].is_ascii_digit() {
                v = (v * 10 + (self.mem[p.i] - b'0') as i64).min(i32::MAX as i64);
                p.i += 1;
            }
            if p.i == s {
                p.ok = false;
                return;
            }
            self.xbyte(X_CONST);
            self.xu32((if neg { -v } else { v }) as i32 as u32);
        } else if self.mem[p.i..p.end].starts_with(b"$index") {
            p.i += 6;
            p.index = true;
            self.xbyte(X_INDEX);
        } else if c.is_ascii_alphabetic() {
            let s = p.i;
            while p.i < p.end && is_name(self.mem[p.i]) {
                p.i += 1;
            }
            let k = fnv(fixed::at(&self.mem, s..p.i));
            self.xbyte(X_INT);
            self.xu32(k);
        } else {
            p.ok = false;
        }
    }

    // --- CSS -----------------------------------------------------------------

    /// Parse every stylesheet noted, inline and linked, in document order:
    /// inline sheets first as they were met, then linked ones.
    pub fn parse_sheets(&mut self) {
        // Presentational hints first: below every author rule.
        self.frame_hints();
        // In order of appearance (CSS Cascade 4 §6.5): a `<link>`'s sheet,
        // loaded after the document is read, where its tag is.
        let mut order = [0u8; MAX_FILES];
        let mut n = 0;
        for k in 0..self.nsheets {
            // An imported sheet is its importer's (`sheet_tree`).
            let l = self.sheet_link[k] as usize;
            if l > 0 && self.link_imp[l - 1] > 0 {
                continue;
            }
            let mut j = n;
            n += 1;
            while j > 0
                && self.sheet_at[(*fixed::at(&order[..], j - 1)) as usize] > self.sheet_at[k]
            {
                (*fixed::at_mut(&mut order[..], j)) = order[j - 1];
                j -= 1;
            }
            (*fixed::at_mut(&mut order[..], j)) = k as u8;
        }
        for &k in fixed::at(&order, ..n) {
            let k = k as usize;
            self.sheet_tree(k, self.sheet_media[k]);
        }
        self.layer_ranks();
        self.cur_doc = 0;
        self.style_attributes();
        self.svg_box_attributes();
        self.fo_inherit();
        self.frame_canvases();
    }

    /// An inline `<svg>`'s presentation attributes that style its box in
    /// The reference browser (SVG 2 §6.6: they map to the element's own style, which is
    /// its HTML box's): `opacity`, `transform` (its SVG syntax written as
    /// CSS's), `display`, `visibility`, `clip-path`, `mask` and `filter`,
    /// each a presentational hint of the `<svg>` (below every author rule),
    /// where it is: what the box does not take is refused there. Its
    /// picture reads none of them but `visibility`, which its content
    /// inherits (`svg::OUTER_BOX`). An SVG document's page writes its
    /// root's properties as such attributes (`prism_svgdoc`) and is drawn
    /// as one picture: not mapped.
    fn svg_box_attributes(&mut self) {
        if self.svg_doc {
            return;
        }
        for e in 0..self.nel as u16 {
            if !self.tag_is(e, b"svg") {
                continue;
            }
            // One string, not a table of them (a module holds no pointers).
            let list: &[u8] = b"opacity,transform,display,visibility,clip-path,mask,filter";
            for name in list.split(|&c| c == b',') {
                let Some(a) = self.attr(e, name) else {
                    continue;
                };
                let mut t = [0u8; 320];
                fixed::put(&mut t, 0, name);
                (*fixed::at_mut(&mut t[..], name.len())) = b':';
                let at = name.len() + 1;
                let v = trim(self.bytes(a.val));
                let n = if name == b"transform" {
                    svg_transform(v, fixed::at_mut(&mut t[..], at..))
                } else {
                    let n = v.len();
                    t.get_mut(at..at + n).map(|o| {
                        o.copy_from_slice(v);
                        n
                    })
                };
                match n {
                    Some(n) => self.owner_rule(e, fixed::at(&t, ..at + n), true, a.pos),
                    None => self.error(
                        a.pos,
                        msg!(b"an `<svg>`'s `transform` (or another presentation attribute of its box) Prism does not read: SVG's transform functions, numbers each"),
                    ),
                }
            }
        }
    }

    /// Take the comments out of `mem[a..b]` in place: CSS Syntax §4.3.2
    /// consumes a comment wherever a token may start and makes nothing of
    /// it, so `a/**/b` is two tokens with no white space between them. A
    /// comment with white space beside it becomes white space (keeping its
    /// newlines), which makes the same tokens. Else it is cut out and the
    /// rest of its line moved up, spaces then its newlines filling in before
    /// the line's end (white space there is nothing a token reads, so later
    /// lines hold their places) - unless the tokens either side would join
    /// without it (`a/**/b`, `|/**/=`), which is refused. In a declaration's
    /// value (after a `:` in a block, up to its `;` or `}`) every comment
    /// becomes white space, the value grammars reading two tokens alike with
    /// white space between or none (`rgb(10/**/20/**/30)`), but beside a
    /// `+` or `-` (`calc()` needs white space around them); one made white
    /// space in what a `{` then shows a selector is refused. A comment runs
    /// to `*/` or the end of the sheet; `/*` inside a string or an unquoted
    /// `url()` is theirs.
    fn blank_comments(&mut self, a: usize, b: usize) {
        let mut i = a;
        let mut quote = 0u8;
        // Block depth; whether in a declaration's value; a comment made
        // white space there, refused if the value proves a selector.
        let (mut depth, mut value, mut spaced) = (0u32, false, None);
        while i < b {
            let c = self.mem[i];
            if quote == 0 && matches!(c, b'{' | b'}' | b';' | b':') {
                if c == b'{' {
                    if let Some(at) = spaced {
                        self.error(at as u32, JOINS);
                    }
                    depth += 1;
                } else if c == b'}' {
                    depth = depth.saturating_sub(1);
                }
                value = c == b':' && depth > 0;
                if !value {
                    spaced = None;
                }
            }
            if quote != 0 {
                if c == b'\\' {
                    i += 1;
                } else if c == quote || c == b'\n' {
                    quote = 0;
                }
                i += 1;
                continue;
            }
            if c == b'"' || c == b'\'' {
                quote = c;
                i += 1;
                continue;
            }
            if c == b'('
                && i >= a + 3
                && self.mem[i - 3..i].eq_ignore_ascii_case(b"url")
                && (i == a + 3 || !name_char(self.mem[i - 4], 0))
            {
                let mut j = i + 1;
                while j < b && is_space(self.mem[j]) {
                    j += 1;
                }
                if j < b && self.mem[j] != b'"' && self.mem[j] != b'\'' {
                    while j < b && self.mem[j] != b')' {
                        j += 1 + (self.mem[j] == b'\\') as usize;
                    }
                }
                i = j.min(b);
                continue;
            }
            if c == b'/' && i + 1 < b && self.mem[i + 1] == b'*' {
                let end = find(fixed::at(&self.mem, i + 2..b), b"*/").map_or(b, |k| i + 2 + k + 2);
                let ws = i == a || end >= b || is_space(self.mem[i - 1]) || is_space(self.mem[end]);
                let join = !ws && joins(self.mem[i - 1], self.mem[end]);
                // In a value white space is nothing too, but beside a sign.
                let sign = |x: u8| x == b'+' || x == b'-';
                let sign = !ws && (sign(self.mem[i - 1]) || sign(self.mem[end]));
                if !ws && value && !sign {
                    spaced = spaced.or(Some(i));
                }
                if ws || value && !sign {
                    for m in &mut self.mem[i..end] {
                        if *m != b'\n' {
                            *m = b' ';
                        }
                    }
                    i = end;
                    continue;
                }
                if join {
                    self.error(i as u32, JOINS);
                    i = end;
                    continue;
                }
                let eol = find(fixed::at(&self.mem, end..b), b"\n").map_or(b, |k| end + k);
                if eol > end && self.mem[eol - 1] == b'\\' {
                    // Spaces after it would make `\` an escape.
                    self.error(
                        i as u32,
                        msg!(b"a comment on a line ending in `\\`: end the line otherwise"),
                    );
                    i = end;
                    continue;
                }
                let lines = self.mem[i..end].iter().filter(|&&c| c == b'\n').count();
                let n = end - i;
                html_input::move_within(&mut self.mem, end, eol, i);
                for (k, m) in self.mem[eol - n..eol].iter_mut().enumerate() {
                    *m = if k >= n - lines { b'\n' } else { b' ' };
                }
                continue;
            }
            i += 1;
        }
    }

    fn skip_ws(&self, mut i: usize, end: usize) -> usize {
        loop {
            while i < end && is_space(self.mem[i]) {
                i += 1;
            }
            if i + 1 < end && self.mem[i] == b'/' && self.mem[i + 1] == b'*' {
                match find(fixed::at(&self.mem, i + 2..end), b"*/") {
                    Some(k) => i = i + 2 + k + 2,
                    None => return end,
                }
                continue;
            }
            return i;
        }
    }

    /// Rules and `@media` blocks between `i` and `end`; returns where it
    /// stopped (at a `}` when `nested`).
    fn parse_block(&mut self, mut i: usize, end: usize, media: Option<X>, nested: bool) -> usize {
        loop {
            i = self.skip_ws(i, end);
            if i >= end {
                return end;
            }
            // CDO and CDC at a stylesheet's top level are nothing (CSS
            // Syntax 3 §5.4.1), as an HTML comment around a `<style>`'s
            // rules is.
            let rest = fixed::at(&self.mem, i..end);
            if !nested && (rest.starts_with(b"<!--") || rest.starts_with(b"-->")) {
                i += 3 + rest.starts_with(b"<") as usize;
                continue;
            }
            if self.mem[i] == b'}' {
                if nested {
                    return i;
                }
                self.error(i as u32, b"unbalanced `}`");
                i += 1;
                continue;
            }
            let pos = i as u32;
            // Prelude up to `{`.
            let ps = i;
            while i < end && self.mem[i] != b'{' && self.mem[i] != b';' {
                i += 1;
            }
            if i >= end {
                self.error(pos, msg!(b"rule without a block"));
                return end;
            }
            let at = |w: &[u8]| atrules::at_rule(fixed::at(&self.mem, ps..i), w);
            let (layer, ns) = (at(b"@layer"), at(b"@namespace"));
            let head = layer || ns || at(b"@import") || at(b"@charset");
            // The media query a layer is declared under orders it where
            // that holds (`atrules.rs` `layer_ranks`).
            self.layer_cond = media.map_or(0, |x| x.off + 1);
            if self.mem[i] == b';' {
                // `@charset` chose the sheet's encoding (`decode_sheet`)
                // and is no rule (CSS Syntax 3 §3.2); an `@import` was
                // read with the sheet, or is ignored (`atrules.rs`).
                if layer {
                    self.layer_statement(ps + 6, i);
                } else if ns {
                    self.namespace(ps + 10, i);
                } else if !head {
                    self.error(pos, msg!(b"this at-rule is not admitted"));
                }
                self.ns_open &= head;
                i += 1;
                continue;
            }
            self.ns_open = false;
            let prelude = Span {
                s: ps as u32,
                n: (i - ps) as u32,
            };
            i += 1;
            if self.mem[ps] == b'@' {
                if self.mem[ps..i].starts_with(b"@media") {
                    let m = self.media(
                        Span {
                            s: prelude.s + 6,
                            n: prelude.n - 6,
                        },
                        pos,
                    );
                    match self.under(media, m) {
                        Some(m) => {
                            i = self.parse_block(i, end, m, true);
                            i += (i < end) as usize;
                        }
                        None => i = skip_block(&self.mem, i, end),
                    }
                } else if self.mem[ps..i].starts_with(b"@keyframes")
                    || self.mem[ps..i].starts_with(b"@-webkit-keyframes")
                {
                    i = self.keyframes(prelude, i, end, media.is_some(), pos);
                } else if layer {
                    let outer = self.cur_layer;
                    match self.layer_name(Span {
                        s: ps as u32 + 6,
                        n: prelude.n - 6,
                    }) {
                        Some(l) => {
                            self.cur_layer = l;
                            i = self.parse_block(i, end, media, true);
                            i += (i < end) as usize;
                        }
                        None => i = skip_block(&self.mem, i, end),
                    }
                    self.cur_layer = outer;
                } else if self.mem[ps..i].starts_with(b"@supports") {
                    let v = self.supports(ps + 9, ps + prelude.n as usize);
                    if v == 1 {
                        i = self.parse_block(i, end, media, true);
                        i += (i < end) as usize;
                    } else {
                        if v > 1 {
                            self.error(
                                pos,
                                msg!(
                                    b"an `@supports` condition Prism cannot answer as the browser does"
                                ),
                            );
                        }
                        i = skip_block(&self.mem, i, end);
                    }
                } else if self.mem[ps..i].starts_with(b"@page") {
                    // On a screen it does nothing (`pages.rs`).
                    let ds = i;
                    i = skip_block(&self.mem, i, end);
                    let body = Span {
                        s: ds as u32,
                        n: (i.max(ds + 1) - 1 - ds) as u32,
                    };
                    let sel = Span {
                        s: prelude.s + 5,
                        n: prelude.n - 5,
                    };
                    self.page_rule(sel, body, media.is_some(), pos);
                } else if self.mem[ps..i].starts_with(b"@font-face") {
                    let ds = i;
                    while i < end && self.mem[i] != b'}' {
                        i += 1;
                    }
                    let body = Span {
                        s: ds as u32,
                        n: (i - ds) as u32,
                    };
                    if i < end {
                        i += 1;
                    }
                    if media.is_some() {
                        self.error(pos, msg!(b"`@font-face` inside `@media` is not admitted"));
                    } else {
                        self.font_face(body, pos);
                    }
                } else {
                    self.error(pos, msg!(b"this at-rule is not admitted"));
                    i = skip_block(&self.mem, i, end);
                }
                continue;
            }
            // Declarations up to the matching `}`.
            let ds = i;
            i = css_until(&self.mem, i, end, b'}');
            let body = Span {
                s: ds as u32,
                n: (i - ds) as u32,
            };
            if i < end {
                i += 1;
            }
            self.rule(prelude, body, media, pos);
        }
    }

    /// A media query list (`screen, (max-width: 599px) and (min-height:
    /// 400px)`): queries joined by commas, each a media type (`all`,
    /// `screen` or `print` as the surface is; any other matches nothing)
    /// and width and height limits on the surface, joined by `and`.
    fn media(&mut self, s: Span, pos: u32) -> Cond {
        let mut i = s.s as usize;
        let end = (s.s + s.n) as usize;
        let mut list = Cond::False;
        let mut acc = Cond::True;
        loop {
            i = self.skip_ws(i, end);
            if i >= end || self.mem[i] == b',' {
                list = self.or(list, acc);
                acc = Cond::True;
                if i >= end {
                    break;
                }
                i += 1;
                continue;
            }
            if self.mem[i] != b'(' {
                let w = i;
                while i < end && is_ident(self.mem[i]) {
                    i += 1;
                }
                let mut lw = [0u8; 40];
                let word = supports::low(fixed::at(&self.mem, w..i), &mut lw);
                // A page is `print`, a screen `screen` (`pages.rs`).
                let ty: &[u8] = if self.paged { b"print" } else { b"screen" };
                if i == w || word == b"not" {
                    self.error(pos, msg!(b"media query: expected `(feature: value)`"));
                    return Cond::False;
                }
                if !(word == ty || words(b"all only and", word)) {
                    acc = Cond::False;
                }
                continue;
            }
            let Some(k) = find(fixed::at(&self.mem, i..end), b")") else {
                self.error(pos, msg!(b"media query: unbalanced `(`"));
                return Cond::False;
            };
            let inner = fixed::at(&self.mem, i + 1..i + k);
            let Some(colon) = inner.iter().position(|&c| c == b':') else {
                self.error(pos, msg!(b"media query: expected `(feature: value)`"));
                return Cond::False;
            };
            let feat = trim(fixed::at(inner, ..colon));
            let val = trim(fixed::at(inner, colon + 1..));
            let (dim, op) = match as_word(feat) {
                "max-width" => (X_WIDTH, X_LE),
                "min-width" => (X_WIDTH, X_GE),
                "max-height" => (X_HEIGHT, X_LE),
                "min-height" => (X_HEIGHT, X_GE),
                _ => {
                    self.error(
                        pos,
                        msg!(b"media query: only width and height limits are admitted"),
                    );
                    return Cond::False;
                }
            };
            // In a media query `em` and `rem` are the initial font size,
            // 16px (Media Queries 4 §1.3).
            let em = match val.strip_suffix(b"rem").or_else(|| val.strip_suffix(b"em")) {
                Some(n) => fonts::milli(n)
                    .filter(|&m| m >= 0 && (m * 16) % 1000 == 0)
                    .map(|m| m * 16 / 1000),
                None => None,
            };
            let abs = || {
                abs_len(val)
                    .flatten()
                    .filter(|&f| f >= 0 && f & (FX - 1) == 0)
            };
            let Some(px) = em.or_else(|| px_int(val)).or_else(|| abs().map(|f| f >> 6)) else {
                self.error(
                    pos,
                    msg!(b"media query: a limit is whole px, or em or an absolute length giving whole px"),
                );
                return Cond::False;
            };
            let off = self.xl as u32;
            self.xbyte(dim);
            self.xbyte(X_CONST);
            self.xu32(px as u32);
            self.xbyte(op);
            let x = X {
                off,
                len: (self.xl.min(XS) as u32).saturating_sub(off),
                index: false,
            };
            acc = self.and(acc, Cond::Expr(x));
            i += k + 1;
        }
        list
    }

    /// The condition of rules under `media` and `c` too: `None` when they
    /// never apply.
    fn under(&mut self, media: Option<X>, c: Cond) -> Option<Option<X>> {
        match (media, c) {
            (_, Cond::False) => None,
            (m, Cond::True) => Some(m),
            (None, Cond::Expr(x)) => Some(Some(x)),
            (Some(a), Cond::Expr(x)) => Some(Some(self.xjoin(a, x, X_AND))),
        }
    }

    fn rule(&mut self, prelude: Span, body: Span, media: Option<X>, pos: u32) {
        if self.bad_pseudo(prelude.s as usize, (prelude.s + prelude.n) as usize, false) {
            return;
        }
        if self.nrules >= MAX_RULES {
            self.error(pos, b"too many rules");
            return;
        }
        let r = Rule {
            sel: self.nsel as u16,
            decl: self.ndecl as u16,
            media,
            order: self.nrules as u16,
            ua: self.parsing_ua,
            doc: self.cur_doc,
            layer: self.cur_layer,
            ..Rule::default()
        };
        if media.is_some() && self.cur_doc != 0 {
            self.error(
                pos,
                msg!(b"a rule under a condition in an iframe's document is not admitted yet (its media queries are of the iframe)"),
            );
        }
        // Selectors, split on top-level commas.
        let mut i = prelude.s as usize;
        let end = (prelude.s + prelude.n) as usize;
        let mut nsel = 0u16;
        self.bad_sel = false;
        self.wk_sel = false;
        while i < end {
            let s = i;
            let mut paren = 0;
            while i < end && !(self.mem[i] == b',' && paren == 0) {
                match self.mem[i] {
                    b'(' => paren += 1,
                    b')' => paren -= 1,
                    _ => {}
                }
                i += 1;
            }
            if self.selector(s, i) {
                nsel += 1;
            }
            i += 1;
        }
        // The reference browser drops the rule; or no selector of it matches.
        if self.bad_sel || (nsel == 0 && self.wk_sel) {
            self.nsel = r.sel as usize;
            return;
        }
        let ndecl = self.declarations(body, None);
        self.rules[self.nrules] = Rule { nsel, ndecl, ..r };
        self.pseudo_decls(self.nrules);
        self.nrules += 1;
    }

    /// The declarations of a block (a rule's, or a `style` attribute's)
    /// onto `decls`; how many. `at`, for a block decoded out of place, is
    /// where its diagnostics point.
    fn declarations(&mut self, body: Span, at: Option<u32>) -> u16 {
        let mut i = body.s as usize;
        let end = (body.s + body.n) as usize;
        let mut ndecl = 0u16;
        while i < end {
            i = self.skip_ws(i, end);
            if i >= end {
                break;
            }
            let ps = i;
            let loc = at.unwrap_or(ps as u32);
            if self.mem[i] == b'@'
                && self
                    .mem
                    .get(i + 1)
                    .is_some_and(|&c| is_ident(c) || c >= 0x80)
            {
                // An at-rule (CSS Syntax 3 §5.4.5): to its `;`, or through
                // its block.
                let semi = css_until(&self.mem, i, end, b';');
                let open = css_until(&self.mem, i, end, b'{');
                i = if open < semi {
                    skip_block(&self.mem, open + 1, end)
                } else {
                    semi + 1
                };
                self.error(loc, msg!(b"an at-rule among declarations is not admitted"));
                continue;
            }
            // An empty declaration (`;;`, `{;`) is nothing (CSS Syntax 3
            // §5.4.4).
            if self.mem[i] == b';' {
                i += 1;
                continue;
            }
            while i < end && self.mem[i] != b':' && self.mem[i] != b';' {
                i += 1;
            }
            if i >= end || self.mem[i] == b';' {
                self.error(loc, msg!(b"declaration without a value"));
                i += 1;
                continue;
            }
            let prop = trim_span(
                &self.mem,
                Span {
                    s: ps as u32,
                    n: (i - ps) as u32,
                },
            );
            i += 1;
            // A property's name is an identifier (CSS Syntax 3 §5.4.6):
            // `c+: d` or `#a: b` is no declaration.
            let name = self.bytes(prop);
            let ident = name.first().is_some_and(|&c| !c.is_ascii_digit())
                && name.iter().all(|&c| is_ident(c) || c >= 0x80);
            if !ident {
                self.error(loc, msg!(b"a property's name is an identifier"));
                i = css_until(&self.mem, i, end, b';') + 1;
                continue;
            }
            let vs = i;
            i = css_until(&self.mem, i, end, b';');
            let val = trim_span(
                &self.mem,
                Span {
                    s: vs as u32,
                    n: (i - vs) as u32,
                },
            );
            let val = if self.raw_values {
                val
            } else {
                unsign(&mut self.mem, val)
            };
            i += 1;
            // `!important`, in any case, white space after the `!`.
            let important = {
                let v = self.bytes(val);
                let k = v.len().saturating_sub(9);
                (*fixed::at(v, k..)).eq_ignore_ascii_case(b"important")
                    && trim(fixed::at(v, ..k)).ends_with(b"!")
            };
            if important {
                self.error(loc, msg!(b"`!important` is not admitted"));
                continue;
            }
            if self.ndecl >= MAX_DECL {
                self.error(loc, msg!(b"too many declarations"));
                return ndecl;
            }
            for k in 0..prop.n {
                let a = (prop.s + k) as usize;
                self.mem[a] = lower(self.mem[a]);
            }
            // The prefixed flexbox names browsers alias to the standard
            // ones (Compatibility Standard §5).
            let mut prop = prop;
            if let Some(rest) = self.bytes(prop).strip_prefix(b"-webkit-") {
                if words(b"align-content align-items align-self flex flex-basis flex-direction flex-flow flex-grow flex-shrink flex-wrap justify-content order", rest) {
                    prop.s += 8;
                    prop.n -= 8;
                }
            }
            // A negative length where CSS admits none is invalid: the
            // declaration is dropped as it is parsed (CSS Syntax 3 §5.4.6,
            // CSS 2 §4.2), so the cascade never sees it.
            if negative_invalid(self.bytes(prop), self.bytes(val))
                || unparsed(self.bytes(prop), self.bytes(val))
            {
                // What quirks mode takes there (`quirks.rs`).
                if self.quirks
                    && !self.parsing_ua
                    && quirks::quirky(self.bytes(prop), self.bytes(val))
                {
                    self.error(loc, quirks::QUIRK);
                }
                continue;
            }
            if let Some(k) = self.logical(prop, val, loc) {
                ndecl += k;
                continue;
            }
            self.decls[self.ndecl] = Decl {
                prop,
                val,
                pos: loc,
                flip: false,
            };
            self.note_revert(self.ndecl, loc);
            self.ndecl += 1;
            ndecl += 1;
        }
        ndecl
    }

    /// A flow-relative property (CSS Logical 1 §4, §5) as the physical
    /// declarations it is in horizontal, left-to-right text, the one writing
    /// mode and direction Prism admits (`writing-mode`, `direction` and
    /// `dir` are refused): block start is top, inline start left. `inset`
    /// is the four offsets, as `margin` is the four margins. How many
    /// declarations it became; `None` when it is not one.
    fn logical(&mut self, prop: Span, val: Span, loc: u32) -> Option<u16> {
        let mut pb = [0u8; 32];
        let p = self.bytes(prop);
        if p.len() > pb.len() {
            return None;
        }
        fixed::put(&mut pb, 0, p);
        let p = fixed::at(&pb[..], ..p.len());
        let mut name = [0u8; 32];
        // `[min-|max-]block-size` and `inline-size`.
        let limit = p.len() > 4 && matches!(as_word(fixed::at(p, ..4)), "min-" | "max-");
        let size: &[u8] = match as_word(fixed::at(p, if limit { 4 } else { 0 }..)) {
            "block-size" => b"height",
            "inline-size" => b"width",
            _ => b"",
        };
        if !size.is_empty() {
            let k = if limit { 4 } else { 0 };
            fixed::put(&mut name, 0, fixed::at(p, ..k));
            fixed::put(&mut name, k, size);
            return Some(self.physical(fixed::at(&name[..], ..k + size.len()), val, loc));
        }
        let fam = if p.starts_with(b"margin-") {
            7
        } else if p.starts_with(b"padding-") {
            8
        } else if p.starts_with(b"scroll-margin-") {
            14
        } else if p.starts_with(b"scroll-padding-") {
            15
        } else if p.starts_with(b"inset") {
            (p.len() > 5) as usize + 5
        } else {
            return None;
        };
        // The sides it sets, as digits: 0 top, 1 right, 2 bottom, 3 left.
        let sides: &[u8] = match as_word(fixed::at(p, fam..)) {
            "" => b"0123",
            "block" => b"02",
            "inline" => b"31",
            "block-start" => b"0",
            "block-end" => b"2",
            "inline-start" => b"3",
            "inline-end" => b"1",
            _ => return None,
        };
        let fam = if p[0] == b'i' { 0 } else { fam };
        fixed::put(&mut name, 0, fixed::at(p, ..fam));
        // Its values, a function's arguments kept whole: CSS's one to four
        // by side, or a pair's start then end.
        let mut ts = [val; 4];
        let mut n = 0;
        if sides.len() > 1 {
            let v = self.bytes(val);
            let mut i = 0;
            while let Some(t) = word(v, &mut i) {
                if n < 4 {
                    ts[n] = Span {
                        s: val.s + (i - t.len()) as u32,
                        n: t.len() as u32,
                    };
                }
                n += 1;
            }
            if n == 0 || n > sides.len() {
                self.error(
                    loc,
                    msg!(b"a flow-relative shorthand takes one value a side"),
                );
                return Some(0);
            }
        }
        for (k, &d) in sides.iter().enumerate() {
            let side: &[u8] = match d {
                b'0' => b"top",
                b'1' => b"right",
                b'2' => b"bottom",
                _ => b"left",
            };
            fixed::put(&mut name, fam, side);
            let j = match n {
                0 | 1 => 0,
                3 => [0, 1, 2, 1][k],
                2 if sides.len() == 4 => k & 1,
                _ => k,
            };
            if self.physical(
                fixed::at(&name[..], ..fam + side.len()),
                *fixed::at(&ts[..], j),
                loc,
            ) == 0
            {
                return Some(k as u16);
            }
            self.decls[self.ndecl - 1].flip = d == b'1' || d == b'3';
        }
        Some(sides.len() as u16)
    }

    /// Declaration `name: val` at `loc`; 1, or 0 when it does not fit.
    fn physical(&mut self, name: &[u8], val: Span, loc: u32) -> u16 {
        let s = self.ml as u32;
        if self.ndecl >= MAX_DECL || !self.push_mem(name) {
            self.error(loc, msg!(b"too many declarations"));
            return 0;
        }
        self.decls[self.ndecl] = Decl {
            prop: Span {
                s,
                n: name.len() as u32,
            },
            val,
            pos: loc,
            flip: false,
        };
        self.ndecl += 1;
        1
    }

    /// Each element's `style` attribute, a rule of its own (CSS Style
    /// Attributes §2): its declarations, author origin, above every
    /// selector's specificity. An inline `<svg>`'s too: the `<svg>` is an
    /// HTML element, styled as a stylesheet's rule matching it styles it;
    /// its picture takes from it only what its content inherits (`svg.rs`
    /// `style`, as `svgcss.rs` from a rule).
    fn style_attributes(&mut self) {
        for e in 0..self.nel {
            let Some(a) = self.attr(e as u16, b"style") else {
                continue;
            };
            if self.nrules >= MAX_RULES {
                self.error(a.pos, b"too many rules");
                return;
            }
            // The value as written, where it is the decoded one (no
            // character references): its diagnostics then point into it.
            let (body, at) = match self.raw_value(a) {
                Some(raw) => (raw, None),
                None => (a.val, Some(a.pos)),
            };
            self.blank_comments(body.s as usize, (body.s + body.n) as usize);
            let decl = self.ndecl as u16;
            let ndecl = self.declarations(body, at);
            self.rules[self.nrules] = Rule {
                decl,
                ndecl,
                order: self.nrules as u16,
                owner: e as u16 + 1,
                doc: self.els[e].doc,
                ..Rule::default()
            };
            self.nrules += 1;
        }
    }

    /// Attribute `a`'s value in the source, when it reads as its decoded
    /// value does.
    fn raw_value(&self, a: Attr) -> Option<Span> {
        let m = &self.mem;
        let mut j = a.pos as usize;
        while j < m.len() && m[j] != b'=' {
            if m[j] == b'>' {
                return None;
            }
            j += 1;
        }
        j += 1;
        while j < m.len() && is_space(m[j]) {
            j += 1;
        }
        if j < m.len() && (m[j] == b'"' || m[j] == b'\'') {
            j += 1;
        }
        let raw = Span {
            s: j as u32,
            n: a.val.n,
        };
        ((j + a.val.n as usize) <= m.len() && self.bytes(raw) == self.bytes(a.val)).then_some(raw)
    }

    /// One complex selector between `a` and `b`; returns whether it was
    /// admitted.
    fn selector(&mut self, a: usize, b: usize) -> bool {
        let pos = a as u32;
        if self.nsel >= MAX_SEL {
            self.error(pos, msg!(b"too many selectors"));
            return false;
        }
        let mut sel = Sel {
            comp: self.ncomp as u16,
            pos,
            ..Sel::default()
        };
        let mut i = a;
        let mut comb = C_NONE;
        let mut cnt = [0u32; 3];
        loop {
            let ws = i;
            i = self.skip_ws(i, b);
            if i >= b {
                break;
            }
            if let Some(c) = match self.mem[i] {
                b'>' => Some(C_CHILD),
                b'+' => Some(C_NEXT),
                b'~' => Some(C_SIB),
                _ => None,
            } {
                comb = c;
                i += 1;
                continue;
            }
            if sel.ncomp > 0 && comb == C_NONE && i > ws {
                comb = C_DESC;
            }
            if self.ncomp >= MAX_COMP {
                self.error(pos, msg!(b"too many selectors"));
                return false;
            }
            let mut comp = Comp {
                comb,
                simple: self.nsimple as u16,
                nsimple: 0,
            };
            comb = C_NONE;
            // Compound: simple selectors until whitespace or a combinator.
            while i < b && !is_space(self.mem[i]) && !matches!(self.mem[i], b'>' | b'+' | b'~') {
                let s = match self.simple_at(&mut i, b, &mut sel, &mut cnt, false) {
                    Ok(Some(s)) => s,
                    Ok(None) => continue,
                    Err(()) => return false,
                };
                if self.nsimple + self.ntail >= MAX_SIMPLE {
                    self.error(pos, msg!(b"too many selectors"));
                    return false;
                }
                self.simples[self.nsimple] = s;
                self.nsimple += 1;
                comp.nsimple += 1;
            }
            // A compound with no type selector is of the default namespace
            // (`atrules.rs`).
            let k = comp.simple as usize;
            if self.ns_def != atrules::NS_ANY
                && !self.simples[k..k + comp.nsimple as usize]
                    .iter()
                    .any(|s| s.kind == S_TYPE || s.kind == S_ANY)
                && self.nsimple + self.ntail < MAX_SIMPLE
            {
                self.simples[self.nsimple] = Simple {
                    kind: S_ANY,
                    a: self.ns_def,
                    ..Simple::default()
                };
                self.nsimple += 1;
                comp.nsimple += 1;
            }
            self.comps[self.ncomp] = comp;
            self.ncomp += 1;
            sel.ncomp += 1;
        }
        if sel.ncomp == 0 || comb != C_NONE {
            self.error(pos, b"empty selector");
            return false;
        }
        let [ids, classes, types] = cnt;
        sel.spec = (ids.min(255) << 16) | (classes.min(255) << 8) | types.min(255);
        self.sels[self.nsel] = sel;
        self.nsel += 1;
        true
    }

    /// The simple selector at `mem[*i..b]`, past it; its specificity added
    /// to `cnt` (ids, classes, types). `None` for a pseudo-element, which
    /// `sel` records; `Err` once refused. `nested`: inside `:is()`,
    /// `:where()` or `:not()`, where no pseudo-element is.
    fn simple_at(
        &mut self,
        i: &mut usize,
        b: usize,
        sel: &mut Sel,
        cnt: &mut [u32; 3],
        nested: bool,
    ) -> Result<Option<Simple>, ()> {
        let mut c = self.mem[*i];
        let mut s = Simple::default();
        // Its namespace (`atrules.rs`), past a prefix.
        if c == b'*' || c == b'|' || c.is_ascii_alphabetic() {
            let Some(ns) = self.ns_prefix(i, b) else {
                self.bad_sel = !nested;
                if nested {
                    self.error(*i as u32, msg!(b"this selector is not admitted"));
                }
                return Err(());
            };
            s.a = ns;
            let at = *i;
            c = *self.mem.get(at).unwrap_or(&b' ');
            if c != b'*' && !c.is_ascii_alphabetic() && self.mem[at - 1] == b'|' {
                self.error(at as u32, msg!(b"this selector is not admitted"));
                return Err(());
            }
        }
        if c == b'*' {
            s.kind = S_ANY;
            *i += 1;
        } else if c == b'.' || c == b'#' || c.is_ascii_alphabetic() {
            let st = if c.is_ascii_alphabetic() { *i } else { *i + 1 };
            *i = st;
            while *i < b && is_ident(self.mem[*i]) {
                *i += 1;
            }
            s.name = Span {
                s: st as u32,
                n: (*i - st) as u32,
            };
            s.kind = match c {
                b'.' => S_CLASS,
                b'#' => S_ID,
                _ => {
                    // An SVG element matches by its name as written
                    // (`svgcss.rs`).
                    if self.mem[st..*i].iter().any(|c| c.is_ascii_uppercase()) {
                        s.f = svgcss::TYPE_UPPER;
                    }
                    for k in st..*i {
                        self.mem[k] = lower(self.mem[k]);
                    }
                    S_TYPE
                }
            };
        } else if c == b':' {
            // A pseudo-element: `::name`, or CSS 2's four with one colon
            // (Selectors 4 §16).
            let at = *i;
            let double = at + 1 < b && self.mem[at + 1] == b':';
            let ns = at + 1 + double as usize;
            let mut k = ns;
            let mut lb = [0u8; 20];
            while k < b && is_ident(self.mem[k]) {
                if k - ns < lb.len() {
                    lb[k - ns] = lower(self.mem[k]);
                }
                k += 1;
            }
            let long = k - ns > lb.len();
            let lname = &lb[..(k - ns).min(lb.len())];
            let pe = match as_word(lname) {
                "before" => PE_BEFORE,
                "after" => PE_AFTER,
                "first-letter" => PE_FIRST_LETTER,
                "first-line" => PE_FIRST_LINE,
                "marker" => marker::PE_MARKER,
                _ => PE_NONE,
            };
            let pe = if long { PE_NONE } else { pe };
            let legacy = matches!(as_word(lname), "first-line" | "first-letter");
            if double || pe != PE_NONE || legacy {
                // The reference browser parses an unknown `::-webkit-*` ending its
                // selector, which then matches nothing (`bad_pseudo`).
                if double && !nested && lname.starts_with(b"-webkit-") && self.skip_ws(k, b) >= b {
                    self.wk_sel = true;
                    return Err(());
                }
                if pe == PE_NONE || nested {
                    self.error(
                        at as u32,
                        if nested {
                            msg!(b"a pseudo-element inside `:is()`, `:where()` or `:not()` matches nothing")
                        } else {
                            msg!(b"pseudo-elements other than `::before`, `::after`, `::marker`, `::first-letter` and `::first-line` are not admitted")
                        },
                    );
                    return Err(());
                }
                let rest = self.skip_ws(k, b);
                if sel.focus {
                    self.error(
                        at as u32,
                        msg!(b"the focus ring (`:focus-visible`) has no pseudo-elements in Prism"),
                    );
                    return Err(());
                }
                if rest < b {
                    self.error(
                        rest as u32,
                        msg!(b"a pseudo-element ends its selector in Prism (no pseudo-class after it)"),
                    );
                    return Err(());
                }
                sel.pseudo = pe;
                cnt[2] += 1;
                *i = k;
                return Ok(None);
            }
            *i = k;
            let arg = if *i < b && self.mem[*i] == b'(' {
                let Some(close) = close_paren(fixed::at(&self.mem, *i..b)) else {
                    self.error(*i as u32, b"unbalanced `(`");
                    return Err(());
                };
                let arg = (*i + 1, *i + close);
                *i += close + 1;
                Some(arg)
            } else {
                None
            };
            // Structural pseudo-classes (Selectors 4 §14), matched on the
            // document tree when the document compiles.
            let (kind, f, nb) = match (as_word(lname), arg.is_some()) {
                ("focus-visible", false) if !nested => {
                    sel.focus = true;
                    (S_FOCUS, 0, 0)
                }
                ("first-child", false) => (S_NTH, 0, 1),
                ("last-child", false) => (S_NTH, NTH_LAST, 1),
                ("only-child", false) => (S_NTH, NTH_ONLY, 1),
                ("first-of-type", false) => (S_NTH, NTH_TYPE, 1),
                ("last-of-type", false) => (S_NTH, NTH_TYPE | NTH_LAST, 1),
                ("only-of-type", false) => (S_NTH, NTH_TYPE | NTH_ONLY, 1),
                ("nth-child", true) => (S_NTH, 0, 0),
                ("nth-last-child", true) => (S_NTH, NTH_LAST, 0),
                ("nth-of-type", true) => (S_NTH, NTH_TYPE, 0),
                ("nth-last-of-type", true) => (S_NTH, NTH_TYPE | NTH_LAST, 0),
                ("root", false) => (S_ROOT, 0, 0),
                ("empty", false) => (S_EMPTY, 0, 0),
                // The reference browser's quirk sheet's (`quirks.rs`): first and last
                // counting text.
                ("-moz-first-node", false) if self.parsing_ua => (S_NTH, NTH_NODE, 1),
                ("-moz-last-node", false) if self.parsing_ua => (S_NTH, NTH_NODE | NTH_LAST, 1),
                ("link" | "any-link", false) => (S_LINK, 0, 0),
                ("visited", false) => (S_LINK, LINK_VISITED, 0),
                ("is" | "where", true) => (S_IS, 0, 0),
                ("not", true) => (S_IS, IS_NOT, 0),
                ("lang", true) => (S_LANG, 0, 0),
                ("dir", true) => (S_DIR, 0, 0),
                ("has", true) => (S_HAS, 0, 0),
                _ => {
                    self.error(at as u32, msg!(b"this pseudo-class is not admitted"));
                    return Err(());
                }
            };
            s = Simple {
                kind,
                f,
                a: 0,
                b: nb,
                ..s
            };
            if let (S_NTH, Some((x, mut y))) = (kind, arg) {
                // `An+B of S`: `of` after white space (the reference browser, for
                // `:nth-child()` and `:nth-last-child()`).
                let of = (x + 1..y.saturating_sub(2)).find(|&k| {
                    is_space(self.mem[k - 1])
                        && lower(self.mem[k]) == b'o'
                        && lower(self.mem[k + 1]) == b'f'
                        && !is_ident(self.mem[k + 2])
                });
                if let Some(k) = of.filter(|_| f & NTH_TYPE == 0) {
                    let mut inner = [0u32; 3];
                    let (start, len) = self.selector_list(k + 2, y, sel, &mut inner, 1)?;
                    s.name = Span {
                        s: start as u32,
                        n: len as u32,
                    };
                    for k in 0..3 {
                        cnt[k] += inner[k];
                    }
                    y = k;
                }
                let mut ab = [0u8; 24];
                let t = trim(fixed::at(&self.mem, x..y));
                let n = t.len().min(ab.len());
                for (d, &c) in ab.iter_mut().zip(t) {
                    *d = lower(c);
                }
                let Some((na, nb)) = nth(fixed::at(&ab, ..n)).filter(|_| t.len() <= ab.len())
                else {
                    self.error(
                        x as u32,
                        msg!(b"an `:nth-*()` pseudo-class takes `An+B`, `odd` or `even` (`of S` in `:nth-child()`, `:nth-last-child()`)"),
                    );
                    return Err(());
                };
                s.a = na;
                s.b = nb;
            }
            if let (S_LANG | S_DIR, Some((x, y))) = (kind, arg) {
                if !self.lang_dir_arg(&mut s, x, y) {
                    if nested {
                        self.error(at as u32, msg!(b"this pseudo-class is not admitted"));
                    }
                    self.bad_sel = !nested;
                    return Err(());
                }
            }
            if kind == S_IS || kind == S_HAS {
                let (x, y) = arg.unwrap_or((0, 0));
                let mut inner = [0u32; 3];
                // The reference browser parses no `:has()` in a `:has()`.
                if kind == S_HAS && self.in_has {
                    self.bad_sel = true;
                    return Err(());
                }
                self.in_has = kind == S_HAS;
                let r = self.selector_list(x, y, sel, &mut inner, if self.in_has { 2 } else { 0 });
                self.in_has = false;
                let (start, len) = r?;
                s.a = start as i32;
                s.b = len as i32;
                // `:where()` weighs nothing; `:is()` and `:not()` their
                // most specific argument.
                if lname != b"where" {
                    for k in 0..3 {
                        cnt[k] += inner[k];
                    }
                }
                return Ok(Some(s));
            }
        } else {
            self.error(*i as u32, msg!(b"this selector is not admitted"));
            return Err(());
        }
        match s.kind {
            S_ID => cnt[0] += 1,
            S_CLASS | S_NTH | S_FOCUS | S_ROOT | S_EMPTY | S_LINK | S_LANG | S_DIR => cnt[1] += 1,
            S_TYPE => cnt[2] += 1,
            _ => {}
        }
        Ok(Some(s))
    }

    /// The compound selectors of `:is()`, `:where()` or `:not()` between
    /// `a` and `b`, comma-separated, as one run of simple selectors (an
    /// `S_OR` between compounds) at the top of `simples`, which grows down
    /// (`ntail`): where it starts and how long it is. `cnt`: the most
    /// specific compound's specificity. `complex`: complex selectors (an
    /// `of S`), an `S_COMB` between their compounds; 2, relative ones (a
    /// `:has()`'s), each from an `S_SCOPE` and its first combinator.
    fn selector_list(
        &mut self,
        a: usize,
        b: usize,
        sel: &mut Sel,
        cnt: &mut [u32; 3],
        complex: u8,
    ) -> Result<(usize, usize), ()> {
        let mut buf = [Simple::default(); 32];
        let mut n = 0;
        let mut i = a;
        loop {
            i = self.skip_ws(i, b);
            let mut one = [0u32; 3];
            let start = n;
            if complex == 2 && n + 2 < buf.len() {
                let comb = match self.mem.get(i) {
                    Some(b'>') => C_CHILD,
                    Some(b'+') => C_NEXT,
                    Some(b'~') => C_SIB,
                    _ => C_DESC,
                };
                if comb != C_DESC {
                    i = self.skip_ws(i + 1, b);
                }
                buf[n].kind = S_SCOPE;
                buf[n + 1] = Simple {
                    kind: S_COMB,
                    f: comb,
                    ..Simple::default()
                };
                n += 2;
            }
            loop {
                let cs = n;
                while i < b && self.mem[i] != b',' && !is_space(self.mem[i]) {
                    if matches!(self.mem[i], b'>' | b'+' | b'~') {
                        break;
                    }
                    let s = self.simple_at(&mut i, b, sel, &mut one, true)?;
                    let Some(s) = s else { continue };
                    if n + 1 >= buf.len() {
                        self.error(
                            a as u32,
                            msg!(b"too many selectors inside `:is()`, `:where()` or `:not()`"),
                        );
                        return Err(());
                    }
                    (*fixed::at_mut(&mut buf[..], n)) = s;
                    n += 1;
                }
                let ws = i;
                i = self.skip_ws(i, b);
                if complex == 0 || n == cs || i >= b {
                    break;
                }
                let comb = match self.mem[i] {
                    b'>' => C_CHILD,
                    b'+' => C_NEXT,
                    b'~' => C_SIB,
                    b',' => break,
                    _ if i > ws => C_DESC,
                    _ => break,
                };
                if comb != C_DESC {
                    i = self.skip_ws(i + 1, b);
                }
                (*fixed::at_mut(&mut buf[..], n)) = Simple {
                    kind: S_COMB,
                    f: comb,
                    ..Simple::default()
                };
                n += 1;
            }
            if n == start
                || fixed::at(&buf[..], n - 1).kind == S_COMB
                || (i < b && self.mem[i] != b',')
            {
                self.error(
                    i.min(b) as u32,
                    msg!(b"`:is()`, `:where()` and `:not()` take compound selectors (no combinators) in Prism"),
                );
                return Err(());
            }
            if (one[0], one[1], one[2]) > (cnt[0], cnt[1], cnt[2]) {
                *cnt = one;
            }
            if i >= b {
                break;
            }
            i += 1;
            (*fixed::at_mut(&mut buf[..], n)) = Simple {
                kind: S_OR,
                ..Simple::default()
            };
            n += 1;
        }
        if self.nsimple + self.ntail + n >= MAX_SIMPLE {
            self.error(a as u32, msg!(b"too many selectors"));
            return Err(());
        }
        self.ntail += n;
        let start = MAX_SIMPLE - self.ntail;
        self.simples[start..start + n].copy_from_slice(fixed::at(&buf, ..n));
        Ok((start, n))
    }

    // --- Matching ------------------------------------------------------------

    fn has_class(&self, e: u16, name: &[u8]) -> bool {
        let Some(a) = self.attr(e, b"class") else {
            return false;
        };
        // Quirks mode: ASCII case-insensitively (`quirks.rs`).
        self.bytes(a.val)
            .split(|&c| is_space(c))
            .any(|w| w == name || self.quirks && w.eq_ignore_ascii_case(name))
    }

    /// Whether simple selector `s` matches element `e`, and on what.
    fn simple(&mut self, s: Simple, e: u16) -> Cond {
        match s.kind {
            S_ANY if !self.ns_is(e, s.a) => Cond::False,
            S_ANY | S_FOCUS => Cond::True,
            S_TYPE => {
                if self.type_name(e) == self.bytes(s.name) && self.ns_is(e, s.a) {
                    Cond::True
                } else {
                    Cond::False
                }
            }
            S_ID => match self.attr(e, b"id") {
                Some(a)
                    if self.bytes(a.val) == self.bytes(s.name)
                        || self.quirks
                            && self.bytes(a.val).eq_ignore_ascii_case(self.bytes(s.name)) =>
                {
                    Cond::True
                }
                _ => Cond::False,
            },
            S_CLASS => {
                let name = s.name;
                let mut nb = [0u8; 64];
                let n = (name.n as usize).min(64);
                fixed::put(&mut nb, 0, fixed::at(self.bytes(name), ..n));
                if self.has_class(e, fixed::at(&nb, ..n)) {
                    return Cond::True;
                }
                // `data-class-<name>="expr"` toggles the class.
                let mut attr = [0u8; 80];
                fixed::put(&mut attr, 0, b"data-class-");
                let m = n.min(attr.len() - 11);
                fixed::put(&mut attr, 11, fixed::at(&nb, ..m));
                match self.attr(e, fixed::at(&attr, ..11 + m)) {
                    Some(a) => match self.expr_on(e, a) {
                        Some(x) => Cond::Expr(x),
                        None => Cond::False,
                    },
                    None => Cond::False,
                }
            }
            S_NTH => self.nth_cond(e, s),
            S_ROOT => {
                if self.orig(e) == self.html || self.nested_root(self.orig(e)) {
                    Cond::True
                } else {
                    Cond::False
                }
            }
            S_EMPTY => self.empty_cond(e, s.f),
            S_LANG => self.lang_cond(e, s),
            S_DIR => self.dir_cond(e, s),
            S_SCOPE => {
                if e == self.scope {
                    Cond::True
                } else {
                    Cond::False
                }
            }
            S_HAS => {
                // An element after `e` in the document its relative
                // selectors match, `e` their scope.
                let (keep, pos) = (self.scope, self.els[e as usize].pos);
                self.scope = self.orig(e);
                let t = Simple {
                    name: Span {
                        s: s.a as u32,
                        n: s.b as u32,
                    },
                    ..s
                };
                let mut hit = Some(false);
                for x in self.scope + 1..self.nel as u16 {
                    let xe = self.els[x as usize];
                    if hit == Some(false) && !xe.anon && xe.pseudo == PE_NONE && xe.split_of == NO {
                        hit = self.of_match(t, x, pos);
                    }
                }
                self.scope = keep;
                if hit == Some(true) {
                    Cond::True
                } else {
                    Cond::False
                }
            }
            S_LINK => {
                if s.f & LINK_VISITED == 0 && self.is_link(e) {
                    Cond::True
                } else {
                    Cond::False
                }
            }
            S_IS => {
                // Any compound of the list (`S_OR` between them), negated
                // for `:not()`.
                let (mut any, mut one) = (Cond::False, Cond::True);
                for k in s.a as usize..(s.a + s.b) as usize {
                    let t = self.simples[k];
                    if t.kind == S_OR {
                        any = self.or(any, one);
                        one = Cond::True;
                    } else if one != Cond::False {
                        let m = self.simple(t, e);
                        one = self.and(one, m);
                    }
                }
                let any = self.or(any, one);
                if s.f & IS_NOT == 0 {
                    return any;
                }
                match any {
                    Cond::True => Cond::False,
                    Cond::False => Cond::True,
                    Cond::Expr(x) => {
                        let off = self.xl as u32;
                        for k in 0..x.len {
                            let v = self.xs[(x.off + k) as usize];
                            self.xbyte(v);
                        }
                        self.xbyte(X_NOT);
                        Cond::Expr(X {
                            off,
                            len: (self.xl.min(XS) as u32).saturating_sub(off),
                            index: x.index,
                        })
                    }
                }
            }
            _ => Cond::False,
        }
    }

    /// `:empty` on `e`: no element or text among its children (generated
    /// boxes are none); refused where its text is bound or a template's
    /// items alone would be its children.
    /// Whether `e` is a link (`:link`, `:any-link`): an `<a>` with an
    /// `href`.
    fn is_link(&self, e: u16) -> bool {
        self.bytes(self.els[e as usize].tag) == b"a" && self.attr(e, b"href").is_some()
    }

    fn empty_cond(&mut self, e: u16, ws: u8) -> Cond {
        let e = self.orig(e);
        let el = self.els[e as usize];
        if self.attr(e, b"data-text").is_some() || self.attr(e, b"data-field").is_some() {
            self.error(
                el.pos,
                msg!(b"`:empty` on an element whose text is bound is not static"),
            );
            return Cond::False;
        }
        let (mut c, mut items) = (el.dfirst, false);
        while c != NO {
            let ce = self.els[c as usize];
            if ce.kind == K_EACH && !ce.anon {
                items = true;
            } else if ce.pseudo == PE_NONE
                && (!ce.anon || ce.text.n > 0 && (ws == 0 || !self.blank(ce.text)))
            {
                return Cond::False;
            }
            c = ce.dnext;
        }
        if items {
            self.error(
                el.pos,
                msg!(b"`:empty` on an element holding a template (`data-each`) is not static"),
            );
            return Cond::False;
        }
        Cond::True
    }

    /// A structural pseudo-class (`S_NTH`, Selectors 4 §14.3, §14.4) on
    /// `e`: counted among its element siblings in the document tree (not
    /// generated boxes), from the first or the last, of any type or of its
    /// own, when the document compiles; `:nth-child()` on a template's item
    /// on `$index`. Refused where a template's items are counted otherwise.
    fn nth_cond(&mut self, e: u16, s: Simple) -> Cond {
        let e = self.orig(e);
        let (a, b, f) = (s.a, s.b, s.f);
        let hit = |n: i32| match a {
            0 => n == b,
            _ if a > 0 => n >= b && (n - b) % a == 0,
            _ => n <= b && (b - n) % -a == 0,
        };
        let pos = self.els[e as usize].pos;
        // `of S`: `e` and the siblings counted match S.
        if s.name.n > 0 && self.of_match(s, e, pos) != Some(true) {
            return Cond::False;
        }
        let p = self.els[e as usize].dparent;
        if p == NO {
            // The root, the document's only element.
            return if f & NTH_ONLY != 0 || hit(1) {
                Cond::True
            } else {
                Cond::False
            };
        }
        let in_template = self.els[p as usize].kind == K_EACH && self.tag_is(p, b"template");
        // The element's 1-based position, or for an item, the position of the
        // template's first item.
        let host = if in_template {
            self.els[p as usize].dparent
        } else {
            p
        };
        let target = if in_template { p } else { e };
        let (mut before, mut after, mut seen) = (0i32, 0i32, false);
        let mut c = if host == NO {
            NO
        } else {
            self.els[host as usize].dfirst
        };
        // Elements only (no text, no generated box), in the document tree.
        while c != NO {
            let ce = self.els[c as usize];
            if c == target {
                seen = true;
            } else if (!ce.anon || f & NTH_NODE != 0 && !self.blank(ce.text))
                && ce.pseudo == PE_NONE
            {
                // A template's items are counted where they stand.
                let counted = f & NTH_ONLY != 0 || seen == (f & NTH_LAST != 0);
                if ce.kind == K_EACH && counted {
                    self.error(
                        self.els[e as usize].pos,
                        msg!(b"a structural pseudo-class counting a template's items (`data-each`) is not static"),
                    );
                    return Cond::False;
                }
                let of = s.name.n == 0 || !counted || {
                    match self.of_match(s, c, pos) {
                        Some(m) => m,
                        None => return Cond::False,
                    }
                };
                if of && (f & NTH_TYPE == 0 || self.type_name(c) == self.type_name(e)) {
                    if seen {
                        after += 1;
                    } else {
                        before += 1;
                    }
                }
            }
            c = ce.dnext;
        }
        if !in_template {
            let yes = if f & NTH_ONLY != 0 {
                before == 0 && after == 0
            } else {
                hit(if f & NTH_LAST != 0 {
                    after + 1
                } else {
                    before + 1
                })
            };
            return if yes { Cond::True } else { Cond::False };
        }
        if f != 0 || a < 0 || s.name.n > 0 {
            self.error(
                self.els[e as usize].pos,
                msg!(b"only `:nth-child()` and `:first-child` with A >= 0 are matched on a template's items"),
            );
            return Cond::False;
        }
        // n = $index + 1 + before; it matches when k = n - b is a
        // non-negative multiple of a (0 when a is 0): (k % a == 0) && k >= 0.
        let k = (1 + before - b) as u32;
        let off = self.xl as u32;
        self.xbyte(X_INDEX);
        self.xbyte(X_CONST);
        self.xu32(k);
        self.xbyte(X_ADD);
        if a == 0 {
            self.xbyte(X_CONST);
            self.xu32(0);
            self.xbyte(X_EQ);
        } else {
            self.xbyte(X_CONST);
            self.xu32(a as u32);
            self.xbyte(X_MOD);
            self.xbyte(X_CONST);
            self.xu32(0);
            self.xbyte(X_EQ);
            self.xbyte(X_INDEX);
            self.xbyte(X_CONST);
            self.xu32(k);
            self.xbyte(X_ADD);
            self.xbyte(X_CONST);
            self.xu32(0);
            self.xbyte(X_GE);
            self.xbyte(X_AND);
        }
        Cond::Expr(X {
            off,
            len: (self.xl.min(XS) as u32).saturating_sub(off),
            index: true,
        })
    }

    fn compound(&mut self, c: Comp, e: u16) -> Cond {
        let mut acc = Cond::True;
        for k in c.simple..c.simple + c.nsimple {
            let s = self.simples[k as usize];
            let m = self.simple(s, e);
            acc = self.and(acc, m);
            if acc == Cond::False {
                return acc;
            }
        }
        acc
    }

    /// Compound `ci` of `sel`: of a run (`PE_RUN`), the `ci`th between its
    /// `S_COMB`s, its combinator the one before it.
    fn comp_of(&self, sel: Sel, ci: u16) -> Comp {
        if sel.pseudo != PE_RUN {
            return self.comps[(sel.comp + ci) as usize];
        }
        let mut c = Comp {
            comb: C_NONE,
            simple: sel.comp,
            nsimple: 0,
        };
        let mut left = ci;
        for k in sel.comp..sel.spec as u16 {
            let t = self.simples[k as usize];
            if t.kind != S_COMB {
                c.nsimple += 1;
            } else if left == 0 {
                break;
            } else {
                left -= 1;
                c = Comp {
                    comb: t.f,
                    simple: k + 1,
                    nsimple: 0,
                };
            }
        }
        c
    }

    /// Whether element `x` matches an `of S` (`s.name`, its complex
    /// selectors with `S_OR` between them), static or refused.
    fn of_match(&mut self, s: Simple, x: u16, pos: u32) -> Option<bool> {
        let (mut acc, mut from) = (Cond::False, s.name.s);
        let end = s.name.s + s.name.n;
        for k in s.name.s..=end {
            if k < end && self.simples[k as usize].kind != S_OR {
                continue;
            }
            let run = (from..k).map(|j| self.simples[j as usize].kind);
            let ncomp = 1 + run.filter(|&t| t == S_COMB).count() as u16;
            let sel = Sel {
                comp: from as u16,
                ncomp,
                spec: k,
                pos,
                pseudo: PE_RUN,
                ..Sel::default()
            };
            let m = self.match_from(sel, ncomp - 1, x);
            acc = self.or(acc, m);
            from = k + 1;
        }
        match acc {
            Cond::True => Some(true),
            Cond::False => Some(false),
            Cond::Expr(_) => {
                self.error(
                    pos,
                    msg!(b"an `of S` or `:has()` that matches on a binding is not static"),
                );
                None
            }
        }
    }

    /// Whether selector `sel`'s compounds up to `ci` match with the last of
    /// them on `e`.
    fn match_from(&mut self, sel: Sel, ci: u16, e: u16) -> Cond {
        // A split inline's later part is its element.
        let e = self.orig(e);
        let c = self.comp_of(sel, ci);
        let here = self.compound(c, e);
        if here == Cond::False || ci == 0 {
            return here;
        }
        // Up the document tree.
        let mut p = self.els[e as usize].dparent;
        let rest = if matches!(c.comb, C_NEXT | C_SIB) {
            // Back along its element siblings: the one before (`+`), or any
            // (`~`). A template's items are not static siblings.
            let mut acc = Cond::False;
            let mut k = if p == NO {
                NO
            } else {
                self.els[p as usize].dfirst
            };
            let mut prev = NO;
            while p != NO && k != e && k != NO {
                let ke = self.els[k as usize];
                if !ke.anon && ke.pseudo == PE_NONE {
                    prev = k;
                    if ke.kind == K_EACH && c.comb == C_SIB {
                        break;
                    }
                }
                k = ke.dnext;
            }
            let each = |x: u16| x != NO && self.els[x as usize].kind == K_EACH;
            if each(p) || each(prev) {
                self.error(
                    sel.pos,
                    msg!(b"a sibling combinator across a template's items (`data-each`) is not static"),
                );
                return Cond::False;
            }
            k = if p == NO {
                NO
            } else {
                self.els[p as usize].dfirst
            };
            while c.comb == C_SIB && k != e && k != NO {
                let ke = self.els[k as usize];
                if !ke.anon && ke.pseudo == PE_NONE {
                    let m = self.match_from(sel, ci - 1, k);
                    acc = self.or(acc, m);
                }
                k = ke.dnext;
            }
            if c.comb == C_NEXT && prev != NO {
                acc = self.match_from(sel, ci - 1, prev);
            }
            acc
        } else if c.comb == C_CHILD {
            // A template is transparent to selectors: its items are its
            // parent's children.
            while p != NO && (self.els[p as usize].kind == K_EACH || self.els[p as usize].wrap) {
                p = self.els[p as usize].dparent;
            }
            if p == NO {
                Cond::False
            } else {
                self.match_from(sel, ci - 1, p)
            }
        } else {
            let mut acc = Cond::False;
            while p != NO {
                if self.els[p as usize].kind != K_EACH && !self.els[p as usize].wrap {
                    let m = self.match_from(sel, ci - 1, p);
                    acc = self.or(acc, m);
                    if acc == Cond::True {
                        break;
                    }
                }
                p = self.els[p as usize].dparent;
            }
            acc
        };
        self.and(here, rest)
    }

    /// The rules matching `e`, sorted by specificity then source order.
    fn matches(&mut self, e: u16, out: &mut [Match; MAX_MATCH]) -> usize {
        let mut n = 0usize;
        self.reverts_off();
        // An anonymous box is no element, nor is text: no rule matches
        // either (`*` matches elements alone).
        if self.els[e as usize].wrap || self.els[e as usize].anon {
            return 0;
        }
        let e = self.orig(e);
        // A generated box matches its pseudo-element's selectors, on the
        // element that generates it.
        let pseudo = self.els[e as usize].pseudo;
        let on = if pseudo == PE_NONE {
            e
        } else {
            self.els[e as usize].dparent
        };
        let doc = if on == NO {
            0
        } else {
            self.els[on as usize].doc
        };
        for r in 0..self.nrules {
            let rule = self.rules[r];
            // A document's sheets style its elements alone.
            if !rule.ua && rule.doc != doc {
                continue;
            }
            let mut best: Option<(u32, Cond)> = None;
            if rule.owner != 0 && rule.owner - 1 == e && pseudo == PE_NONE {
                best = Some((if rule.hint { 0 } else { u32::MAX }, Cond::True));
            }
            for s in rule.sel..rule.sel + rule.nsel {
                let sel = self.sels[s as usize];
                if sel.focus || sel.pseudo != pseudo {
                    continue;
                }
                let m = self.match_from(sel, sel.ncomp - 1, on);
                if m == Cond::False {
                    continue;
                }
                best = Some(match best {
                    Some((spec, c)) if spec >= sel.spec => {
                        let c = self.or(c, m);
                        (spec, c)
                    }
                    _ => (sel.spec, m),
                });
            }
            let Some((spec, cond)) = best else { continue };
            let cond = match rule.media {
                Some(x) => self.and(Cond::Expr(x), cond),
                None => cond,
            };
            if cond == Cond::False {
                continue;
            }
            if n >= MAX_MATCH {
                self.error(
                    self.els[e as usize].pos,
                    msg!(b"too many rules match this element"),
                );
                break;
            }
            // Insert keeping (origin, spec, order) ascending: the user
            // agent's rules lose to every author rule.
            let m = Match {
                spec,
                order: rule.order,
                rule: r as u16,
                cond,
            };
            let key = |m: &Match, c: &C| (!c.rules[m.rule as usize].ua, m.spec, m.order);
            let mk = key(&m, self);
            let mut k = n;
            while k > 0 && key(&out[k - 1], self) > mk {
                out[k] = out[k - 1];
                k -= 1;
            }
            out[k] = m;
            n += 1;
        }
        if self.nrl > 0 {
            self.revert_layers(out, n);
        }
        n
    }

    // --- Structure -------------------------------------------------------------

    /// Find `html` and `body`, and mark what is not part of the image.
    pub fn structure(&mut self) {
        for e in 0..self.nel {
            let tag = self.els[e].tag;
            let (body, html, template) = {
                let t = self.bytes(tag);
                (t == b"body", t == b"html", t == b"template")
            };
            if body && self.body == NO {
                self.body = e as u16;
            }
            if html && self.html == NO {
                self.html = e as u16;
            }
            if template {
                self.els[e].kind = K_EACH;
            }
        }
        if self.body == NO {
            self.error(0, msg!(b"the document has no `<body>`"));
            return;
        }
        self.generate_pseudos();
        self.first_letters_and_lines();
        // Everything outside body is skipped; inside, templates mark their
        // descendants.
        for e in 0..self.nel {
            let mut p = e as u16;
            let mut inside = false;
            while p != NO {
                if p == self.body {
                    inside = true;
                    break;
                }
                p = self.els[p as usize].parent;
            }
            // A `<style>` in the body is a stylesheet (read with the
            // head's) and, `display: none`, no box.
            self.els[e].skip = !inside
                || (self.bytes(self.els[e].tag) == b"style" && self.boxless(e as u16))
                || self.outside_nested_body(e as u16);
            let mut t = self.els[e].parent;
            while t != NO && self.els[t as usize].kind != K_EACH {
                t = self.els[t as usize].parent;
            }
            self.els[e].tmpl = t;
        }
        // After templates are known: matching an element compiles its
        // conditional classes.
        self.list_markers();
        // `html` is laid out as no box, as `display: contents` is: `body`
        // inherits from it (`chrome` admits what it may set).
        if self.html != NO {
            self.els[self.html as usize].contents = true;
        }
    }

    /// Each element's `::before` and `::after` boxes (CSS Pseudo-Elements
    /// 4 §4, CSS Content 3 §2): a box is generated where the cascaded
    /// `content` is a string, as the element's first or last child, an
    /// inline box holding the text unless its rules say otherwise. It
    /// exists or not when the document compiles, so `content` applies under
    /// no condition. Replaced and void elements generate none (as the reference browser).
    fn generate_pseudos(&mut self) {
        if !self.sels[..self.nsel].iter().any(|s| s.pseudo != PE_NONE) {
            return;
        }
        let n = self.nel;
        for e in 0..n {
            let el = self.els[e];
            if el.anon || el.kind == K_EACH {
                continue;
            }
            let t = self.bytes(el.tag);
            let replaced = words(b"img svg video audio input br textarea select", t);
            if replaced || el.pic != NO {
                continue;
            }
            let html = e as u16 == self.html;
            let mut p = e as u16;
            while p != NO && p != self.body {
                p = self.els[p as usize].parent;
            }
            let inside = p == self.body;
            for pe in [PE_BEFORE, PE_AFTER] {
                let Some((text, pos)) = self.pseudo_content(e as u16, pe) else {
                    continue;
                };
                if html {
                    self.error(
                        pos,
                        msg!(b"`html`'s `::before` and `::after` are not laid out yet"),
                    );
                    continue;
                }
                // Outside `body` is `head` and what it holds: not rendered.
                if !inside {
                    continue;
                }
                let bound = self.attr(e as u16, b"data-text").is_some()
                    || self.attr(e as u16, b"data-field").is_some();
                if bound {
                    self.error(
                        pos,
                        msg!(b"an element whose text is bound (`data-text`, `data-field`) has no `::before` or `::after` in Prism"),
                    );
                    continue;
                }
                self.pseudo_box(e as u16, pe, text, pos);
            }
        }
    }

    /// The `pe` box of `parent` holding `text`, linked first (`::before`)
    /// or last (`::after`) among its children in both trees.
    fn pseudo_box(&mut self, parent: u16, pe: u8, text: Span, pos: u32) {
        let tag = self.ml as u32;
        let name: &[u8] = match pe {
            PE_BEFORE => b"::before",
            PE_AFTER => b"::after",
            _ => b"::marker",
        };
        if !self.push_mem(name) {
            return;
        }
        let tag = Span {
            s: tag,
            n: name.len() as u32,
        };
        let p = parent as usize;
        let (first, last, dfirst, dlast) = (
            self.els[p].first,
            self.els[p].last,
            self.els[p].dfirst,
            self.els[p].dlast,
        );
        let id = self.new_el(tag, parent, pos);
        if id == NO {
            return;
        }
        self.els[id as usize].pseudo = pe;
        if pe != PE_AFTER && first != NO {
            self.els[last as usize].next = NO;
            self.els[id as usize].next = first;
            self.els[p].first = id;
            self.els[p].last = last;
            self.els[dlast as usize].dnext = NO;
            self.els[id as usize].dnext = dfirst;
            self.els[p].dfirst = id;
            self.els[p].dlast = dlast;
        }
        if text.n > 0 {
            let tt = self.push_text_tag();
            let c = self.new_el(tt, id, pos);
            if c == NO {
                return;
            }
            self.els[id as usize].elems -= 1;
            let ce = &mut self.els[c as usize];
            ce.anon = true;
            ce.has_text = true;
            ce.text = text;
            ce.kind = K_RUN;
        }
    }

    /// The text of element `e`'s `pe` box: its cascaded `content` when that
    /// is a string, decoded onto `mem`, with the declaration's location;
    /// `None` when no box is generated (`none`, `normal`, or no `content`)
    /// or the value is refused.
    fn pseudo_content(&mut self, e: u16, pe: u8) -> Option<(Span, u32)> {
        let d = self.content_decl(e, pe)?;
        self.content_text(d)
    }

    /// Element `e`'s `pe` box's cascaded `content` declaration, if any
    /// (refused under a condition).
    fn content_decl(&mut self, e: u16, pe: u8) -> Option<Decl> {
        // The winning `content`: (specificity, order, declaration, under a
        // condition). Only author rules select pseudo-elements.
        let mut best: Option<(u32, u16, Decl, bool)> = None;
        self.reverts_off();
        for r in 0..self.nrules {
            let rule = self.rules[r];
            if rule.ua || rule.owner != 0 {
                continue;
            }
            let mut decl = None;
            for d in rule.decl..rule.decl + rule.ndecl {
                let dd = self.decls[d as usize];
                if self.bytes(dd.prop) == b"content" {
                    decl = Some(dd);
                }
            }
            let Some(decl) = decl else { continue };
            let mut hit: Option<(u32, Cond)> = None;
            for s in rule.sel..rule.sel + rule.nsel {
                let sel = self.sels[s as usize];
                if sel.focus || sel.pseudo != pe {
                    continue;
                }
                let m = self.match_from(sel, sel.ncomp - 1, e);
                if m == Cond::False {
                    continue;
                }
                hit = Some(match hit {
                    Some((spec, c)) if spec >= sel.spec => (spec, self.or(c, m)),
                    _ => (sel.spec, m),
                });
            }
            let Some((spec, cond)) = hit else { continue };
            let cond = match rule.media {
                Some(x) => self.and(Cond::Expr(x), cond),
                None => cond,
            };
            if cond == Cond::False {
                continue;
            }
            if best.is_none_or(|b| (spec, rule.order) > (b.0, b.1)) {
                best = Some((spec, rule.order, decl, cond != Cond::True));
            }
        }
        let (_, _, decl, conditional) = best?;
        if conditional {
            self.error(
                decl.pos,
                msg!(b"a pseudo-element's `content` applies under no condition in Prism (it decides whether the box exists)"),
            );
            return None;
        }
        Some(decl)
    }

    /// `content`'s value as generated text: a string, or strings one after
    /// another (CSS Content 3 §2), escapes decoded (CSS Syntax 3 §4.3.7);
    /// `None` for `none`, `normal` and the keywords that compute to it.
    #[inline(never)]
    fn content_text(&mut self, d: Decl) -> Option<(Span, u32)> {
        let v = trim_span(&self.mem, d.val);
        if matches!(
            as_word(self.bytes(v)),
            "none" | "normal" | "initial" | "unset"
        ) {
            return None;
        }
        let refuse = |c: &mut C| {
            c.error(
                d.pos,
                msg!(b"`content` is a string, `none` or `normal` in Prism: no `counter()`, `attr()`, quotes or images yet"),
            );
            None
        };
        let start = self.ml;
        let (mut i, end) = (v.s as usize, (v.s + v.n) as usize);
        while i < end {
            let q = self.mem[i];
            if q != b'"' && q != b'\'' {
                self.ml = start;
                return refuse(self);
            }
            i += 1;
            loop {
                if i >= end || self.mem[i] == b'\n' {
                    self.ml = start;
                    return refuse(self);
                }
                let c = self.mem[i];
                i += 1;
                if c == q {
                    break;
                }
                if c != b'\\' {
                    if !self.push_mem(&[c]) {
                        return None;
                    }
                    continue;
                }
                if i >= end {
                    continue;
                }
                let h = self.mem[i];
                if h == b'\n' {
                    i += 1;
                    continue;
                }
                if hex(h).is_none() {
                    // Any other character stands for itself.
                    i += 1;
                    if !self.push_mem(&[h]) {
                        return None;
                    }
                    continue;
                }
                let mut cp = 0u32;
                let mut k = 0;
                while k < 6 && i < end {
                    match hex(self.mem[i]) {
                        Some(x) => cp = cp * 16 + x as u32,
                        None => break,
                    }
                    i += 1;
                    k += 1;
                }
                if i < end && is_space(self.mem[i]) {
                    i += 1;
                }
                if cp == 0 || (0xD800..=0xDFFF).contains(&cp) || cp > 0x10FFFF {
                    cp = 0xFFFD;
                }
                let mut b = [0u8; 4];
                let n = utf8(cp, &mut b);
                if !self.push_mem(fixed::at(&b, ..n)) {
                    return None;
                }
            }
            while i < end && is_space(self.mem[i]) {
                i += 1;
            }
        }
        Some((
            Span {
                s: start as u32,
                n: (self.ml - start) as u32,
            },
            d.pos,
        ))
    }

    /// The static layout facts of `e` from its unconditional rules, and
    /// whether a condition tries to change them.
    fn layout_of(&mut self, e: u16) -> Layout {
        let mut ms = [Match {
            spec: 0,
            order: 0,
            rule: 0,
            cond: Cond::True,
        }; MAX_MATCH];
        let n = self.matches(e, &mut ms);
        let mut l = Layout::default();
        // A generated box is `display: inline` initially.
        if self.els[e as usize].pseudo != PE_NONE {
            l.display = D_INLINE;
        }
        for m in fixed::at(&ms, ..n) {
            let rule = self.rules[m.rule as usize];
            for d in rule.decl..rule.decl + rule.ndecl {
                let decl = self.decls[d as usize];
                let p = self.bytes(decl.prop);
                let v = self.bytes(decl.val);
                let structural = words(b"display flex-direction flex-wrap flex-flow grid-template-columns grid-auto-rows position", p);
                if !structural && scrolling_property(p) {
                    if m.cond != Cond::True {
                        self.error(
                            decl.pos,
                            msg!(b"`overflow`, `overscroll-behavior`, `scrollbar-width` and `scroll-snap-type` cannot change under a condition"),
                        );
                    } else if !scrolling(p, v, &mut l.ox, &mut l.oy, &mut l.over) {
                        let k = scroll_kind(p);
                        self.scrolling_error(decl.pos, k);
                    }
                    continue;
                }
                if !structural || (p == b"display" && v == b"none") {
                    continue;
                }
                if m.cond != Cond::True {
                    // A flex container's axis may (`flip.rs`): its row
                    // sets it where the condition holds. So may its
                    // wrapping (checked with its row), and `display` where
                    // it shows a box as its own.
                    if p == b"flex-direction" {
                        l.flow_cond = true;
                        continue;
                    }
                    if *p == *b"position" {
                        l.pos_cond = true;
                        continue;
                    }
                    // A `display` not its own: below, once its own is known.
                    if matches!(as_word(p), "flex-wrap" | "flex-flow" | "display") {
                        continue;
                    }
                    self.error(
                        decl.pos,
                        msg!(b"grid tracks cannot change under a condition (`flex-direction`, `flex-wrap`, `flex-flow`, `position` within its class and `display` can, as `flip.rs` admits)"),
                    );
                    continue;
                }
                match as_word(p) {
                    "display" => {
                        // An inline-level grid container is admitted only
                        // where it is blockified (`declaration`).
                        l.atomic = matches!(
                            as_word(v),
                            "inline-block"
                                | "inline-flex"
                                | "-webkit-inline-flex"
                                | "inline-grid"
                                | "inline-table"
                        );
                        l.part = ctable::part_of(v);
                        l.display = match as_word(v) {
                            "flex" | "-webkit-flex" | "inline-flex" | "-webkit-inline-flex" => {
                                D_FLEX
                            }
                            "grid" | "inline-grid" => D_GRID,
                            "inline" => D_INLINE,
                            "contents" => D_CONTENTS,
                            _ => D_OTHER,
                        }
                    }
                    "position" => {
                        l.position = match as_word(v) {
                            "static" => P_STATIC,
                            "relative" => P_RELATIVE,
                            "absolute" => P_ABSOLUTE,
                            "fixed" => P_FIXED,
                            "sticky" => P_STICKY,
                            _ => {
                                self.error(
                                    decl.pos,
                                    msg!(b"`position` is `static`, `relative`, `absolute`, `fixed` or `sticky`"),
                                );
                                P_STATIC
                            }
                        }
                    }
                    // `flex-flow` is both, each it leaves out initial.
                    "flex-direction" | "flex-wrap" | "flex-flow" => {
                        let allow = match *fixed::at(p, 5) {
                            b'd' => 1,
                            b'w' => 2,
                            _ => 3,
                        };
                        let (mut col, mut flow) = if allow == 3 {
                            (false, 0)
                        } else {
                            (l.column, l.flow)
                        };
                        let (mut set, mut bad) = (0u8, false);
                        for t in v.split(|&c| c == b' ').filter(|t| !t.is_empty()) {
                            let k = flex_word(t).wrapping_sub(16).min(7);
                            let g = if k < 4 { 1 } else { 2 << (k / 7) };
                            bad |= set & g != 0 || g & allow == 0;
                            set |= g;
                            if k < 4 {
                                col = k >= 2;
                                flow = (flow & !FLOW_REVERSE) | (k & 1) as u8;
                            } else {
                                flow = (flow & FLOW_REVERSE) | (((1u8 << (k & 7)) >> 4) & 6);
                            }
                        }
                        if bad || set == 0 {
                            self.error(decl.pos, msg!(b"unknown `flex-direction` or `flex-wrap`"));
                            continue;
                        }
                        l.column = col;
                        l.flow = flow;
                    }
                    "grid-template-columns" => match auto_cells(v) {
                        Some(px) => l.min_cell = px * FX,
                        None => self.error(
                            decl.pos,
                            msg!(b"grid columns are `repeat(auto-fit, minmax(<px>, 1fr))`"),
                        ),
                    },
                    _ => match px_int(v) {
                        Some(px) => l.rows = px * FX,
                        None => self.error(decl.pos, msg!(b"`grid-auto-rows` is whole px")),
                    },
                }
            }
        }
        // A `flex-flow` under a condition giving another direction
        // changes the axis as `flex-direction` does; a `display` under one
        // is the element's own, or `block` on a flex row whose children
        // stack as a column would (`flip.rs`).
        for m in (*fixed::at(&ms[..], ..n))
            .iter()
            .filter(|m| m.cond != Cond::True)
        {
            let rule = self.rules[m.rule as usize];
            for d in rule.decl..rule.decl + rule.ndecl {
                let decl = self.decls[d as usize];
                let p = self.bytes(decl.prop);
                let (flow, display) = (p == b"flex-flow", p == b"display");
                if flow {
                    let w = flip::flow_words(self.bytes(decl.val), l.column, l.flow);
                    l.flow_cond |= w.is_some_and(|w| w.2);
                } else if display
                    && self.bytes(decl.val) != b"none"
                    && !self.own_display_is(e, decl.val)
                {
                    let own = self.own_display(e);
                    let v = self.bytes(decl.val);
                    let to_flex = matches!(as_word(v), "flex" | "-webkit-flex")
                        && l.display == D_OTHER
                        && self.bytes(own) == b"block";
                    if !to_flex && (self.bytes(decl.val) != b"block" || l.display != D_FLEX) {
                        self.error(decl.pos, msg!(b"a `display` under a condition is the element's own, `none`, `block` on a flex row or `flex` on a block: Prism decided its kind for its own"));
                    } else if !self.flex_as_block(e, &l) {
                        self.error(decl.pos, msg!(b"a flex row given `display: block` under a condition, or a block given `display: flex`, is laid out where its children stack as a column would: blocks not replaced, holding inline content and blocks without vertical margins, with no size, limit, float, flex, order or alignment, in a container with no gap, height, limit or alignment"));
                    } else if to_flex {
                        // Laid out as a column, which its row turns.
                        l.display = D_FLEX;
                        l.column = true;
                    }
                }
            }
        }
        l
    }

    /// Decide each element's kind.
    pub fn kinds(&mut self) {
        self.picture_sources();
        self.media_elements();
        self.contents_boxes();
        self.split_inlines();
        // Parents first (in the box tree, which this pass rearranges), the
        // next element taken once this one is done.
        let mut cur = self.pre_first();
        while cur != NO {
            let e = cur as usize;
            if self.els[e].skip || self.els[e].kind == K_EACH || self.els[e].wrap {
                cur = self.pre_next(cur);
                continue;
            }
            self.kind_of(e);
            cur = self.pre_next(cur);
        }
    }

    /// `display: contents` (CSS Display 3 §2.5): the element generates no
    /// box, its children (and pseudo-elements) taking its place in its
    /// parent's. It stays, skipped and empty, before them, so its font is
    /// computed before theirs (`fonts` walks the box tree); selectors and
    /// inheritance follow the document tree, which does not change.
    fn contents_boxes(&mut self) {
        for e in 0..self.nel {
            let el = self.els[e];
            let e16 = e as u16;
            if el.skip || el.anon || el.kind == K_EACH || el.parent == NO || e16 == self.body {
                continue;
            }
            // `kind_of` reads (and reports) its layout again.
            let (diag, errors) = (self.diag_len, self.errors);
            let d = self.layout_of(e16).display;
            self.diag_len = diag;
            self.errors = errors;
            if d != D_CONTENTS {
                continue;
            }
            // Its own errors, as `kind_of` would have reported them.
            self.layout_of(e16);
            let t = self.bytes(el.tag);
            let plain = el.pseudo != PE_NONE
                || words(b"div span header nav main footer section p ul ol li h1 h2 h3 b strong i em u ins s strike del", t);
            let bound = (0..el.nattr).any(|a| {
                let n = self.attrs[(el.attrs + a) as usize].name;
                self.bytes(n).starts_with(b"data-")
            });
            if !plain || bound || self.els[el.parent as usize].kind == K_EACH {
                self.error(
                    el.pos,
                    msg!(b"`display: contents` is laid out on an element with no bindings of its own, not a template's, replaced, form or table element"),
                );
                continue;
            }
            let p = el.parent;
            // Its text is runs that inherit from it (`fold_text` leaves
            // them), but `white-space` is the block's in Prism, and the
            // block around them inherits from the parent.
            let mut text = false;
            let mut c = el.first;
            while c != NO {
                let ce = self.els[c as usize];
                text |= ce.anon && !self.blank(ce.text);
                c = ce.next;
            }
            if text && self.sets_any(e16, ws_property) {
                self.error(
                    el.pos,
                    msg!(b"`display: contents` with text of its own sets `white-space`, which Prism takes from the block the text is set in"),
                );
                continue;
            }
            let mut c = el.first;
            while c != NO {
                self.els[c as usize].parent = p;
                c = self.els[c as usize].next;
            }
            if el.first != NO {
                self.els[el.last as usize].next = el.next;
                self.els[e].next = el.first;
                if self.els[p as usize].last == e16 {
                    self.els[p as usize].last = el.last;
                }
            }
            let pe = &mut self.els[p as usize];
            pe.elems = pe.elems.saturating_sub(1) + el.elems;
            let me = &mut self.els[e];
            me.first = NO;
            me.last = NO;
            me.elems = 0;
            me.skip = true;
            me.contents = true;
        }
    }

    /// Split every inline element that holds a block around it (CSS 2.1
    /// §9.2.1.1): the block becomes its inline ancestors' sibling in the
    /// block container, the inline's content before it stays in the
    /// element, and what follows goes to a new part of it (`split_of`),
    /// nested inlines splitting with it. The parts lose the edges on the
    /// sides where they continue (`cut`); the anonymous blocks around them
    /// are made with the container's kind.
    fn split_inlines(&mut self) {
        // What this pass reads (`layout_of`) reports its own errors when
        // `kinds` reads it again: none here.
        let (diag, errors) = (self.diag_len, self.errors);
        self.split_walk();
        self.diag_len = diag;
        self.errors = errors;
        if self.split_abs != NO {
            let pos = self.els[self.split_abs as usize].pos;
            self.error(pos, msg!(b"an absolutely positioned box in a positioned inline element that holds blocks: Prism splits the inline around its blocks, and the box would lose it as its containing block"));
        }
        if self.nel >= MAX_EL {
            let pos = self.els[self.body as usize].pos;
            self.error(pos, msg!(b"too many elements"));
        }
    }

    fn split_walk(&mut self) {
        let mut cur = self.pre_first();
        while cur != NO {
            let e = cur;
            let el = self.els[e as usize];
            if !el.skip
                && !el.anon
                && el.kind != K_EACH
                && (!self.inline_level(e) || self.atomic(e))
            {
                let d = self.layout_of(e).display;
                if !matches!(d, D_FLEX | D_GRID) {
                    let mut c = el.first;
                    while c != NO {
                        let next = self.els[c as usize].next;
                        if !self.els[c as usize].anon && self.inline_level(c) && self.holds_block(c)
                        {
                            // The parts and blocks it becomes lie before
                            // `next`.
                            self.hoist(c);
                        }
                        c = next;
                    }
                }
            }
            cur = self.pre_next(cur);
        }
    }

    /// Whether inline element `i` holds a block-level element, directly or
    /// in an inline inside it.
    fn holds_block(&mut self, i: u16) -> bool {
        // An atomic inline's content is its own.
        if self.atomic(i) {
            return false;
        }
        let mut c = self.els[i as usize].first;
        while c != NO {
            let ce = self.els[c as usize];
            if !ce.anon && !ce.skip && (!self.inline_level(c) || self.holds_block(c)) {
                return true;
            }
            c = ce.next;
        }
        false
    }

    /// Split inline element `i` in its parent around each block-level
    /// element it holds (an inline inside it split first), leaving `i`,
    /// the blocks and `i`'s new parts as siblings, in order.
    fn hoist(&mut self, i: u16) {
        let mut part = i;
        let mut c = self.els[part as usize].first;
        while c != NO {
            let ce = self.els[c as usize];
            if ce.anon || ce.skip || (self.inline_level(c) && !self.holds_block(c)) {
                c = ce.next;
                continue;
            }
            if self.inline_level(c) {
                // A nested inline holding a block: split it in `part`, then
                // carry on from its first block.
                self.hoist(c);
                c = self.els[c as usize].next;
                continue;
            }
            // An absolutely positioned one whose containing block is the
            // inline (or an inline around it) is refused (`split_inlines`).
            if self.split_abs == NO && self.layout_of(c).position == P_ABSOLUTE {
                let mut a = i;
                while a != NO && self.inline_level(a) {
                    if self.layout_of(a).position != P_STATIC {
                        self.split_abs = c;
                        break;
                    }
                    a = self.els[a as usize].parent;
                }
            }
            // A block: `part` ends before it; a new part takes what follows.
            match self.split_at(part, c) {
                Some(np) => {
                    part = np;
                    c = self.els[part as usize].first;
                }
                None => return,
            }
        }
    }

    /// Cut inline `i` at its child `c`, a block: `c` and a new part of `i`
    /// holding `c`'s later siblings follow `i` in `i`'s parent. Returns the
    /// new part.
    fn split_at(&mut self, i: u16, c: u16) -> Option<u16> {
        if self.nel >= MAX_EL {
            self.error(self.els[i as usize].pos, msg!(b"too many elements"));
            return None;
        }
        let ie = self.els[i as usize];
        let p = ie.parent;
        // `c`'s earlier sibling, and what follows it.
        let mut prev = NO;
        let mut k = ie.first;
        while k != NO && k != c {
            prev = k;
            k = self.els[k as usize].next;
        }
        let after = self.els[c as usize].next;
        let moved_last = if after == NO { NO } else { ie.last };
        // The new part: the element again, with no document links of its
        // own, holding `c`'s later siblings.
        let np = self.nel as u16;
        self.nel += 1;
        self.els[np as usize] = El {
            parent: p,
            first: after,
            last: moved_last,
            next: NO,
            elems: 0,
            text: Span::default(),
            has_text: false,
            dfirst: NO,
            dlast: NO,
            dnext: NO,
            split_of: self.orig(i),
            cut: CUT_START | (ie.cut & CUT_END),
            ..ie
        };
        let mut moved = 0u16;
        let mut m = after;
        while m != NO {
            self.els[m as usize].parent = np;
            if !self.els[m as usize].anon {
                moved += 1;
            }
            m = self.els[m as usize].next;
        }
        self.els[np as usize].elems = moved;
        // `i` ends before `c`.
        if prev == NO {
            self.els[i as usize].first = NO;
            self.els[i as usize].last = NO;
        } else {
            self.els[prev as usize].next = NO;
            self.els[i as usize].last = prev;
        }
        self.els[i as usize].cut |= CUT_END;
        let ielems = &mut self.els[i as usize].elems;
        *ielems = ielems.saturating_sub(1 + moved);
        // In the parent: i, c, the new part.
        let old_next = self.els[i as usize].next;
        self.els[i as usize].next = c;
        self.els[c as usize].parent = p;
        self.els[c as usize].next = np;
        self.els[np as usize].next = old_next;
        if p != NO {
            if self.els[p as usize].last == i {
                self.els[p as usize].last = np;
            }
            self.els[p as usize].elems += 2;
        }
        Some(np)
    }

    /// A split inline's later part takes its element's rows and static
    /// facts (`styles`), keeping its own place in the box tree.
    fn copy_facts(&mut self, e: u16) {
        let o = self.els[self.orig(e) as usize];
        let k = self.els[e as usize];
        self.els[e as usize] = El {
            tag: k.tag,
            parent: k.parent,
            first: k.first,
            last: k.last,
            next: k.next,
            elems: k.elems,
            text: k.text,
            has_text: k.has_text,
            kind: k.kind,
            dparent: k.dparent,
            dfirst: k.dfirst,
            dlast: k.dlast,
            dnext: k.dnext,
            split_of: k.split_of,
            cut: k.cut,
            skip: k.skip,
            is_br: k.is_br,
            out: k.out,
            ..o
        };
    }

    /// Media elements: element state and
    /// requests, played by other modules. An `<audio>` is no box (it draws
    /// no controls), so it leaves the box tree with its content; a
    /// `<video>` is also the image its frames show in (`kind_of`), its
    /// content its fallback, not shown. Each names itself (`data-media`:
    /// the model values its state is bound by) and its candidates: `src`,
    /// or its `<source src>` children in order, which the session tries in
    /// turn (HTML's resource selection). Admission is by the `media`
    /// capability alone: whether the graph plays a source is learnt
    /// in-band; one it cannot play moves the session to the next, and when
    /// none plays the element has an error (`src`) or no source
    /// (`<source>`), as HTML says. Each candidate is a resource, a static
    /// need.
    fn media_elements(&mut self) {
        for e in 0..self.nel {
            let el = self.els[e];
            if el.anon || el.skip {
                continue;
            }
            let t = self.bytes(el.tag);
            let audio = t == b"audio";
            if !audio && t != b"video" {
                continue;
            }
            let (e16, pos) = (e as u16, el.pos);
            self.skip_within(e16);
            if audio {
                self.els[e].skip = true;
                if el.parent != NO {
                    let p = &mut self.els[el.parent as usize];
                    p.elems = p.elems.saturating_sub(1);
                }
            } else {
                // Its content is fallback: the element holds no text.
                self.els[e].has_text = false;
                self.els[e].elems = 0;
            }
            self.needs |= profile::CAP_MEDIA;
            if !self.profile.has(profile::CAP_MEDIA) {
                let what: &[u8] = if audio {
                    msg!(b"`<audio>` is played by a decoder in the graph")
                } else {
                    msg!(b"`<video src>` is played by a decoder in the graph")
                };
                self.lacks(pos, profile::CAP_MEDIA, what);
                continue;
            }
            if el.tmpl != NO {
                self.error(
                    pos,
                    msg!(b"a media element is not admitted inside a `data-each` template"),
                );
                continue;
            }
            if self.attr(e16, b"controls").is_some() {
                self.error(
                    pos,
                    msg!(b"Prism draws no media controls (`controls`): bind the element's state (`<name>.playing`, `.clock`) and play it with `media.*` commands"),
                );
            }
            let Some(name) = self.attr(e16, b"data-media").map(|a| a.val) else {
                self.error(
                    pos,
                    msg!(b"a media element names itself with `data-media`: the model values its state is bound to"),
                );
                continue;
            };
            let nb = self.bytes(name);
            if nb.is_empty() || !nb[0].is_ascii_alphabetic() || !nb.iter().all(|&c| is_name(c)) {
                self.error(
                    pos,
                    msg!(
                        b"`data-media` is a name: a letter, then letters, digits, `.`, `_` or `-`"
                    ),
                );
                continue;
            }
            let dup = self.media[..self.nmedia]
                .iter()
                .any(|m| self.bytes(m.name) == self.bytes(name));
            if dup {
                self.error_span(pos, msg!(b"two media elements are named "), name, b"");
                continue;
            }
            let Some((src, sources, children)) = self.media_sources(e16) else {
                continue;
            };
            let mut flags = if audio { 0 } else { MF_VIDEO };
            if children {
                flags |= MF_CHILDREN;
            }
            for (attr, f) in [
                (&b"autoplay"[..], MF_AUTOPLAY),
                (&b"loop"[..], MF_LOOP),
                (&b"muted"[..], MF_MUTED),
            ] {
                if self.attr(e16, attr).is_some() {
                    flags |= f;
                }
            }
            if !audio
                && self.media[..self.nmedia]
                    .iter()
                    .any(|m| m.flags & MF_VIDEO != 0)
            {
                self.error(
                    pos,
                    msg!(b"one `<video>` a document: its frames are the session's one video image (`video`)"),
                );
                continue;
            }
            if self.nmedia >= self.profile.max_media.min(MAX_MEDIA) {
                self.over_profile(
                    pos,
                    msg!(b"more media elements than a session holds"),
                    self.nmedia as u32 + 1,
                    self.profile.max_media,
                );
                continue;
            }
            // Its candidates, each a resource in order.
            let first = self.nres;
            if first + sources > MAX_RESOURCES {
                self.error(
                    pos,
                    msg!(b"more media sources than an image names: sixteen resources at most"),
                );
                continue;
            }
            let dest = if audio {
                resource::dest::AUDIO
            } else {
                resource::dest::VIDEO
            };
            if !children {
                self.res[self.nres] = Res { dest, url: src };
                self.nres += 1;
            }
            let mut c = self.els[e].first;
            while children && c != NO {
                let at = c;
                let ce = self.els[at as usize];
                c = ce.next;
                if ce.anon || self.bytes(ce.tag) != b"source" {
                    continue;
                }
                if let Some(a) = self.attr(at, b"src") {
                    self.res[self.nres] = Res { dest, url: a.val };
                    self.nres += 1;
                }
            }
            // Over http(s), the reference browser fetches a `crossorigin` element's
            // media under CORS; the session's fetch is not.
            if self.attr(e16, b"crossorigin").is_some()
                && (!self.url_base(pos).is_empty()
                    || (first..self.nres).any(|k| nested::web(self.bytes(self.res[k].url))))
            {
                self.error(
                    pos,
                    msg!(b"a media element's `crossorigin` over http(s) (the browser fetches it under CORS) is not judged by Prism yet"),
                );
                continue;
            }
            self.media[self.nmedia] = MediaEl {
                name,
                src,
                flags,
                first: first as u8,
                sources: sources as u8,
            };
            self.nmedia += 1;
        }
    }

    /// Element `e`'s candidates (HTML's resource selection):
    /// `src` alone when it has one (its `<source>`
    /// children are then not candidates), else each `<source src>` child in
    /// order. The first's URL, how many, and whether they are children.
    fn media_sources(&mut self, e: u16) -> Option<(Span, usize, bool)> {
        if let Some(a) = self.attr(e, b"src") {
            return Some((a.val, 1, false));
        }
        let mut found: Option<Span> = None;
        let mut n = 0usize;
        let mut c = self.els[e as usize].first;
        while c != NO {
            let at = c;
            let ce = self.els[at as usize];
            c = ce.next;
            if ce.anon || self.bytes(ce.tag) != b"source" {
                continue;
            }
            let Some(src) = self.attr(at, b"src") else {
                self.error(ce.pos, msg!(b"a `<source>` names its file with `src`"));
                return None;
            };
            found = found.or(Some(src.val));
            n += 1;
        }
        if found.is_none() {
            self.error(
                self.els[e as usize].pos,
                msg!(b"a media element names its source: `src`, or a `<source src>` child"),
            );
        }
        found.map(|f| (f, n, true))
    }

    /// Whether element `e`, or one it is in up to `body`, makes no box
    /// under any condition (`boxless`).
    fn unboxed(&mut self, mut e: u16) -> bool {
        while e != NO {
            if self.boxless(e) {
                return true;
            }
            e = if e == self.body {
                NO
            } else {
                self.els[e as usize].parent
            };
        }
        false
    }

    /// Whether element `e` makes no box under any condition: left out, or
    /// `display: none` by its `hidden` attribute or by rules none of which
    /// sets `display` under a condition.
    fn boxless(&mut self, e: u16) -> bool {
        // The `hidden` attribute's row comes after every rule.
        if self.els[e as usize].skip || self.attr(e, b"hidden").is_some() {
            return true;
        }
        let mut ms = [Match {
            spec: 0,
            order: 0,
            rule: 0,
            cond: Cond::True,
        }; MAX_MATCH];
        let n = self.matches(e, &mut ms);
        let mut none = false;
        for m in fixed::at(&ms, ..n) {
            let rule = self.rules[m.rule as usize];
            for d in rule.decl..rule.decl + rule.ndecl {
                let decl = self.decls[d as usize];
                if self.bytes(decl.prop) == b"display" {
                    if m.cond != Cond::True {
                        return false;
                    }
                    none = self.bytes(decl.val) == b"none";
                }
            }
        }
        none
    }

    /// Mark everything inside `e` as left out.
    fn skip_within(&mut self, e: u16) {
        let mut c = self.els[e as usize].first;
        while c != NO && self.within(c, e) {
            self.els[c as usize].skip = true;
            c = self.pre_next(c);
        }
    }

    /// Decide element `e`'s kind (`kinds`).
    fn kind_of(&mut self, e: usize) {
        {
            let el = self.els[e];
            let tag = el.tag;
            let pos = el.pos;
            let parent = el.parent;
            let pk = if parent == NO {
                NO as u8
            } else {
                self.els[parent as usize].kind
            };
            let in_line = pk == K_TEXT || pk == K_RUN;
            // Anonymous text: a run in a line of text. Beside a flex or
            // grid container's items it is an item of its own, an
            // anonymous block of text (CSS Flexbox §4, Grid §6); blank, it
            // is nothing. (A block's text was wrapped when the block's kind
            // was decided.)
            if el.anon {
                if in_line {
                    return;
                }
                let container = matches!(pk, K_ROW | K_COLUMN | K_GRID | K_STACK);
                if container && !self.blank(el.text) && !self.els[parent as usize].skip {
                    // One item for the text that follows with only
                    // elements that make no box between (Flexbox §4: a
                    // `display: none` element is not there to split it).
                    let (mut z, mut c) = (e as u16, el.next);
                    while c != NO && (self.els[c as usize].anon || self.boxless(c)) {
                        if self.els[c as usize].anon {
                            z = c;
                        } else {
                            // Never drawn: left out, as it is no run.
                            self.els[c as usize].skip = true;
                            self.skip_within(c);
                        }
                        c = self.els[c as usize].next;
                    }
                    self.wrap(parent, e as u16, z);
                    return;
                }
                if !self.blank(el.text) && !self.els[parent as usize].skip {
                    self.error(
                        pos,
                        msg!(b"text here is not laid out; wrap it in an element"),
                    );
                }
                self.els[e].skip = true;
                return;
            }
            // The reference browser keeps a `<br>` in the anonymous item of the text
            // around it; Prism makes items apart.
            if matches!(pk, K_ROW | K_COLUMN | K_GRID | K_STACK) && self.bytes(tag) == b"br" {
                self.error(pos, msg!(b"a `<br>` in a flex or grid container"));
            }
            // Inside a line of text: an inline element is a run; an atomic
            // inline is a box of its own kind on the line.
            if in_line && !self.atomic(e as u16) {
                if self.inline_level(e as u16) {
                    let br = self.bytes(tag) == b"br";
                    self.els[e].kind = K_RUN;
                    self.els[e].is_br = br;
                    self.fold_text(e);
                    if self.bytes(tag) == b"wbr" {
                        self.wbr(e, parent);
                    }
                } else {
                    // `split_inlines` leaves no block in a line but where
                    // an inline holds one in a flex or grid container.
                    self.error(
                        pos,
                        msg!(b"a block inside an inline element that is a flex or grid item is not laid out yet"),
                    );
                    self.els[e].kind = K_RUN;
                }
                return;
            }
            let t = self.bytes(tag);
            // A `<video>` is the image its frames show in
            // (`media_elements`).
            // `#svg`: a later part of an SVG split at a `foreignObject`.
            let is_img = t == b"img"
                || t == b"svg"
                || t == b"#svg"
                || t == b"video"
                || self.embeds_picture(e as u16);
            let is_input = t == b"input";
            // Table parts (CSS 2.1 §17; `ctable.rs`) among them.
            let admitted = words(
                b"body div span header nav main footer section aside article hr h1 h2 h3 h4 p pre dl dt dd ul ol li button img svg td th table tbody thead tfoot tr caption br b strong i em u ins s strike del code tt kbd samp input video a bdi bdo picture #svg foreignobject",
                t,
            ) || el.pseudo != PE_NONE
                || self.nested_admits(e as u16);
            if !admitted {
                self.error_span(pos, b"element ", tag, msg!(b" is not admitted"));
            }
            // HTML maps these onto an `<hr>`'s margins, size and colour.
            if self.bytes(tag) == b"hr"
                && (self.attr(e as u16, b"align").is_some()
                    || self.attr(e as u16, b"color").is_some()
                    || self.attr(e as u16, b"noshade").is_some()
                    || self.attr(e as u16, b"size").is_some()
                    || self.attr(e as u16, b"width").is_some())
            {
                self.error(
                    pos,
                    msg!(b"an `<hr>`'s `align`, `color`, `noshade`, `size` or `width`"),
                );
            }
            if self.css_table(e as u16) {
                return;
            }
            if el.has_text && el.elems > 0 {
                self.error(pos, msg!(b"an element holds text or elements, not both"));
            }
            let bound_text = self.attr(e as u16, b"data-text").is_some()
                || self.attr(e as u16, b"data-field").is_some();
            if is_input && self.attr(e as u16, b"data-text").is_none() {
                self.error(
                    pos,
                    msg!(b"a text field (`<input>`) takes `data-text`: the model text it edits"),
                );
            }
            // Structural facts, read once: they decide the kind and how
            // the element's sizes map (`position`).
            let l = self.layout_of(e as u16);
            self.els[e].st_position = l.position;
            self.els[e].st_pos_cond = l.pos_cond;
            self.els[e].st_ox = l.ox;
            self.els[e].st_oy = l.oy;
            self.els[e].st_over = l.over;
            if bound_text {
                // The content is a preview the binding replaces.
                let mut c = el.first;
                while c != NO {
                    self.els[c as usize].skip = true;
                    c = self.els[c as usize].next;
                }
            } else if e as u16 != self.body {
                self.fold_text(e);
            }
            let el = self.els[e];
            // Inline content (text or inline elements) in anything that is
            // not a flex or grid container makes a block of text.
            let mut inline_content = false;
            let mut all_inline = true;
            let mut c = el.first;
            while c != NO {
                if !self.els[c as usize].skip {
                    let ce = self.els[c as usize];
                    if ce.anon {
                        inline_content |= self.kept_text(e as u16, c);
                    } else if self.inline_level(c)
                        && !self.out_of_line(c)
                        && (matches!(l.display, D_FLEX | D_GRID) || !self.floats_out(c))
                    {
                        inline_content = true;
                    } else {
                        all_inline = false;
                    }
                }
                c = self.els[c as usize].next;
            }
            let container = matches!(l.display, D_FLEX | D_GRID);
            // The body is the tree's root, which is a block: text directly
            // in it goes in an anonymous block of text, as any block's
            // beside its blocks does.
            let root_text = e as u16 == self.body && !container && inline_content;
            if is_img && l.display == D_INLINE && !in_line && !self.floats_out(e as u16) {
                // CSS sets an inline image on a line box (an atomic
                // inline); as a flex or grid item it is blockified, and
                // absolutely positioned too (CSS 2 §9.7), where its static
                // position is a block's (the reference browser's, measured: first,
                // after blocks, padded, right to left, before text).
                let p = self.layout_parent(e as u16);
                let flows = p == NO || !matches!(self.layout_of(p).display, D_FLEX | D_GRID);
                if flows && (!out_of_flow(l.position) || l.pos_cond) {
                    self.error(
                        pos,
                        msg!(b"an image out of its line (`display: inline`, positioned) is not laid out yet; make it `display: block`"),
                    );
                }
            }
            let kind = if is_img {
                K_IMAGE
            } else if !root_text
                && (el.has_text || bound_text || (!container && inline_content && all_inline))
            {
                K_TEXT
            } else if el.elems == 0 && !root_text {
                K_BOX
            } else {
                match l.display {
                    D_FLEX if l.column => K_COLUMN,
                    D_FLEX => K_ROW,
                    D_GRID if l.min_cell > 0 => K_GRID,
                    D_GRID => K_STACK,
                    // A block container (`display: block`, the default for
                    // most elements): normal flow. Inline content beside
                    // its blocks goes in anonymous blocks of text.
                    _ => {
                        if inline_content {
                            self.anonymous_blocks(e as u16);
                        }
                        K_BLOCK
                    }
                }
            };
            // A flex container of text alone is laid out as its block of
            // text: the same where its one anonymous item would start both
            // ways and stretch across.
            if kind == K_TEXT && l.display == D_FLEX && !self.text_item_plain(e as u16) {
                self.error(
                    pos,
                    msg!(b"a flex container holding only text, its item aligned otherwise than its lines would be in a block (it is not laid out as an item yet)"),
                );
            }
            self.els[e].kind = kind;
            if l.display == D_FLEX {
                self.els[e].st_flow = l.flow | FLOW_FLEX;
            }
        }
    }

    /// Whether flex container `e`'s one anonymous item, under any
    /// condition, puts its lines where its block of text would (`kind_of`).
    fn text_item_plain(&mut self, e: u16) -> bool {
        let mut ms = [Match {
            spec: 0,
            order: 0,
            rule: 0,
            cond: Cond::True,
        }; MAX_MATCH];
        let n = self.matches(e, &mut ms);
        // Directions seen (1 row, 2 column) and `align-items` classes (1
        // stretch, 2 start, 4 centre, 8 end), under any condition.
        let (mut dirs, mut al) = (0u8, 0u8);
        for m in fixed::at(&ms, ..n) {
            let rule = self.rules[m.rule as usize];
            for k in rule.decl..rule.decl + rule.ndecl {
                let d = self.decls[k as usize];
                let (p, v) = (self.bytes(d.prop), self.bytes(d.val));
                let start = matches!(
                    as_word(v),
                    "normal" | "stretch" | "flex-start" | "start" | "initial"
                );
                match as_word(p) {
                    "align-items" => {
                        al |= match as_word(v) {
                            "normal" | "stretch" | "initial" => 1,
                            "flex-start" | "start" => 2,
                            "center" => 4,
                            "flex-end" | "end" => 8,
                            _ => return false,
                        }
                    }
                    "justify-content" | "place-items" | "place-content" if !start => return false,
                    "flex-direction" | "flex-flow" | "flex-wrap" if v.ends_with(b"reverse") => {
                        return false
                    }
                    "flex-direction" | "flex-flow" => {
                        dirs |= if v.starts_with(b"column") { 2 } else { 1 };
                    }
                    _ => {}
                }
            }
        }
        // Its item starts its line in a row, no wider than its lines; in
        // a column it is the container's width stretched, else as wide as
        // its lines and aligned so: the same where `text-align` agrees.
        // `text-align`: 0 a start, 1 centre, 2 the end, 3 another.
        let (mut a, mut t) = (e, 0u8);
        while a != NO {
            if let Some(v) = self.own_value(a, b"text-align") {
                t = match as_word(v) {
                    "start" | "left" | "initial" => 0,
                    "center" => 1,
                    "right" | "end" => 2,
                    _ => 3,
                };
                break;
            }
            a = self.els[a as usize].dparent;
        }
        // `text-align-last` other than `auto`: as another.
        let mut a = e;
        while a != NO {
            if let Some(v) = self.own_value(a, b"text-align-last") {
                if !matches!(as_word(v), "auto" | "initial") {
                    t = 3;
                }
                break;
            }
            a = self.els[a as usize].dparent;
        }
        match (dirs, al) {
            (2, 0 | 1) => true,
            (2, 4) => t == 1,
            (2, 8) => t == 2,
            (2, 2) | (0 | 1, 0..=3) => t == 0,
            _ => false,
        }
    }

    /// Whether anonymous text `c` in block `b` is content: not blank, or
    /// blank white space `b`'s `white-space` keeps (`keeps_blank`), which
    /// The reference browser lays out as a line of its own between blocks.
    fn kept_text(&mut self, b: u16, c: u16) -> bool {
        let ce = self.els[c as usize];
        !self.blank(ce.text) || self.keeps_blank(b, ce.text, ce.pos)
    }

    /// Wrap each run of block `b`'s inline-level children (text and inline
    /// elements) in an anonymous block of text (CSS 2.1 §9.2.1.1). White
    /// space between blocks, and at a run's ends, is nothing, unless
    /// `white-space` keeps it (`kept_text`).
    fn anonymous_blocks(&mut self, b: u16) {
        let mut c = self.els[b as usize].first;
        let (mut first, mut last) = (NO, NO);
        loop {
            let at = c;
            let block = if at == NO {
                true
            } else {
                let ce = self.els[at as usize];
                c = ce.next;
                if ce.skip {
                    continue;
                }
                if ce.anon {
                    if self.kept_text(b, at) {
                        if first == NO {
                            first = at;
                        }
                        last = at;
                    }
                    false
                } else if self.floats_out(at) {
                    // Blockified (CSS 2 §9.7): before or after the run.
                    if first != NO && self.inline_after(b, at) {
                        self.error(
                            self.els[at as usize].pos,
                            msg!(b"a float amid inline content"),
                        );
                    }
                    true
                } else if self.out_of_line(at) {
                    // Out of the line, it splits no run: it goes before
                    // the run's block, so its static position is the
                    // block's first line (`out_before`).
                    if first != NO {
                        self.out_before(b, at, first);
                    }
                    false
                } else if self.inline_level(at) {
                    if first == NO {
                        first = at;
                    }
                    last = at;
                    false
                } else {
                    // A positioned block splits no line in the reference
                    // browser: the text after it goes on the line before
                    // it, which Prism's split would break.
                    if first != NO
                        && out_of_flow(self.layout_of(at).position)
                        && self.inline_after(b, at)
                    {
                        self.error(
                            self.els[at as usize].pos,
                            msg!(b"a positioned block amid inline content"),
                        );
                    }
                    true
                }
            };
            if block && first != NO {
                self.wrap(b, first, last);
                first = NO;
            }
            if at == NO {
                break;
            }
        }
        // What is left directly in the block is blank text.
        let mut c = self.els[b as usize].first;
        while c != NO {
            if self.els[c as usize].anon && !self.els[c as usize].wrap {
                self.els[c as usize].skip = true;
            }
            c = self.els[c as usize].next;
        }
    }

    /// A `<wbr>` (`e`, child of `parent`) on a line: a break opportunity,
    /// lowered to U+200B ZERO WIDTH SPACE, which a line may break after
    /// (UAX #14 LB8) and which draws nothing (its fonts' glyph is checked
    /// as the text's). Beside no text it is refused: the reference browser makes no line
    /// for a `<wbr>` alone, and U+200B would make one.
    fn wbr(&mut self, e: usize, parent: u16) {
        let mut c = self.els[parent as usize].first;
        let mut text = false;
        while c != NO {
            let ce = self.els[c as usize];
            text |= ce.anon && !ce.skip && !self.blank(ce.text);
            c = ce.next;
        }
        if !text {
            self.error(self.els[e].pos, msg!(b"a `<wbr>` with no text beside it"));
            return;
        }
        let s = self.ml as u32;
        self.push_mem("\u{200B}".as_bytes());
        // Its text is the line's, as anonymous text is: no box of its own
        // (as `<br>`).
        let el = &mut self.els[e];
        el.text = Span { s, n: 3 };
        el.has_text = true;
        el.anon = true;
    }

    /// Whether `c` is an inline-level element positioned out of the flow
    /// (`absolute`, `fixed`): blockified (CSS 2.1 §9.7), it takes no room
    /// on its line (CSS Text 3 §5: no break opportunity either).
    fn out_of_line(&mut self, c: u16) -> bool {
        let el = self.els[c as usize];
        !el.anon
            && self.bytes(el.tag) != b"br"
            && self.inline_level(c)
            && out_of_flow(self.layout_of(c).position)
    }

    /// Whether inline-level child `c` of a block floats (`left`, `right`
    /// under no condition, not positioned out of the flow): blockified
    /// (CSS 2 §9.7), it splits the block's inline content as a block does
    /// (`anonymous_blocks`; a float in an inline stays refused).
    fn floats_out(&mut self, c: u16) -> bool {
        let el = self.els[c as usize];
        !el.anon
            && el.pseudo == PE_NONE
            && self.bytes(el.tag) != b"br"
            && self.inline_level(c)
            && self
                .own_value(c, b"float")
                .is_some_and(|v| matches!(as_word(v), "left" | "right"))
            && !self.sets(c, true, true, |p, _| p == b"float")
            && !out_of_flow(self.layout_of(c).position)
    }

    /// Whether inline content of block `b` follows float `f` in its run.
    fn inline_after(&mut self, b: u16, f: u16) -> bool {
        let mut c = self.els[f as usize].next;
        while c != NO {
            let ce = self.els[c as usize];
            if !ce.skip && !self.boxless(c) {
                if ce.anon {
                    if self.kept_text(b, c) {
                        return true;
                    }
                } else if !self.floats_out(c) {
                    return self.inline_level(c);
                }
            }
            c = ce.next;
        }
        false
    }

    /// Whether `a` draws anything: content, or a background, border,
    /// outline or shadow. An image draws itself (its static position
    /// across is the line's, after what comes before it: the reference browser,
    /// measured).
    fn draws_box(&mut self, a: u16) -> bool {
        let el = self.els[a as usize];
        el.first != NO
            || self.bytes(el.tag) == b"img"
            || self.sets_any(a, |p| {
                p.starts_with(b"background")
                    || p.starts_with(b"border")
                    || p.starts_with(b"outline")
                    || p.starts_with(b"box-shadow")
            })
    }

    /// Move `p`'s child `a`, out of the line its run `first..` makes,
    /// before `first`: its static position is the run's first line, at
    /// its start. Where it would be on that line, after the run's text, is
    /// refused unless an offset makes it moot (it draws something): across
    /// unless `left` or `right` is set, down unless `top` or `bottom` is or
    /// no break opportunity can come before it (text without white space
    /// or characters past Latin, Greek and Cyrillic).
    fn out_before(&mut self, p: u16, a: u16, first: u16) {
        let el = self.els[a as usize];
        let (mut text_before, mut break_before) = (false, false);
        let mut c = first;
        while c != a {
            let ce = self.els[c as usize];
            if ce.anon {
                let t = self.bytes(ce.text);
                text_before |= !t.is_empty();
                break_before |= t.iter().any(|&b| is_space(b) || b >= 0xE0);
            } else if !self.boxless(c) {
                text_before = true;
                break_before = true;
            }
            c = ce.next;
        }
        if self.draws_box(a) && text_before {
            if !self.sets_any(a, |p| {
                matches!(as_word(p), "left" | "right") || p.starts_with(b"inset")
            }) {
                self.error(
                    el.pos,
                    msg!(b"an absolutely positioned element after text on its line is placed at its static position across, which Prism does not find yet: set `left` or `right`"),
                );
            }
            if break_before
                && !self.sets_any(a, |p| {
                    matches!(as_word(p), "top" | "bottom") || p.starts_with(b"inset")
                })
            {
                self.error(
                    el.pos,
                    msg!(b"an absolutely positioned element after a break opportunity on its line is placed at its static position down, which Prism does not find yet: set `top` or `bottom`"),
                );
            }
        }
        // Unlink `a`, then link it in before `first`.
        let mut prev = NO;
        let mut c = self.els[p as usize].first;
        while c != NO && c != a {
            prev = c;
            c = self.els[c as usize].next;
        }
        if prev == NO {
            self.els[p as usize].first = el.next;
        } else {
            self.els[prev as usize].next = el.next;
        }
        if self.els[p as usize].last == a {
            self.els[p as usize].last = prev;
        }
        let mut prev = NO;
        let mut c = self.els[p as usize].first;
        while c != first {
            prev = c;
            c = self.els[c as usize].next;
        }
        if prev == NO {
            self.els[p as usize].first = a;
        } else {
            self.els[prev as usize].next = a;
        }
        self.els[a as usize].next = first;
    }

    /// Whether a rule of `e`, under any condition, sets a property `is`
    /// names.
    fn sets_any(&mut self, e: u16, is: fn(&[u8]) -> bool) -> bool {
        let mut ms = [Match {
            spec: 0,
            order: 0,
            rule: 0,
            cond: Cond::True,
        }; MAX_MATCH];
        let n = self.matches(e, &mut ms);
        (*fixed::at(&ms[..], ..n)).iter().any(|m| {
            let rule = self.rules[m.rule as usize];
            (rule.decl..rule.decl + rule.ndecl).any(|d| is(self.bytes(self.decls[d as usize].prop)))
        })
    }

    /// Move `p`'s children `a` to `z` (siblings in order) into a new
    /// anonymous block of text in their place.
    fn wrap(&mut self, p: u16, a: u16, z: u16) {
        if self.nel >= MAX_EL {
            self.error(self.els[a as usize].pos, msg!(b"too many elements"));
            return;
        }
        let w = self.nel as u16;
        self.nel += 1;
        let tag = self.push_anon_tag();
        let after = self.els[z as usize].next;
        self.els[w as usize] = El {
            tag,
            parent: p,
            dparent: p,
            first: a,
            last: z,
            next: after,
            pos: self.els[a as usize].pos,
            kind: K_TEXT,
            tmpl: self.els[a as usize].tmpl,
            anon: true,
            wrap: true,
            ..EL0
        };
        // Relink: what pointed at `a` points at the box.
        if self.els[p as usize].first == a {
            self.els[p as usize].first = w;
        } else {
            let mut c = self.els[p as usize].first;
            while self.els[c as usize].next != a {
                c = self.els[c as usize].next;
            }
            self.els[c as usize].next = w;
        }
        if self.els[p as usize].last == z {
            self.els[p as usize].last = w;
        }
        self.els[z as usize].next = NO;
        let mut c = a;
        let mut elems = 0u16;
        while c != NO {
            self.els[c as usize].parent = w;
            if !self.els[c as usize].anon {
                elems += 1;
            }
            c = self.els[c as usize].next;
        }
        self.els[w as usize].elems = elems;
        let pe = &mut self.els[p as usize].elems;
        *pe = *pe - elems.min(*pe) + 1;
    }

    /// The tag an anonymous box carries, `#anon`.
    fn push_anon_tag(&mut self) -> Span {
        let s = self.ml as u32;
        self.push_mem(b"#anon");
        Span { s, n: 5 }
    }

    /// The element after `e` in document order (pre-order), every element
    /// included: what passes that need parents first walk, since an
    /// anonymous box is made after its children.
    pub(crate) fn pre_next(&self, e: u16) -> u16 {
        let el = &self.els[e as usize];
        if el.first != NO {
            return el.first;
        }
        let mut a = e;
        loop {
            let ae = &self.els[a as usize];
            if ae.next != NO {
                return ae.next;
            }
            if ae.parent == NO {
                // The next root.
                return (a as usize + 1..self.nel)
                    .find(|&r| self.els[r].parent == NO)
                    .map_or(NO, |r| r as u16);
            }
            a = ae.parent;
        }
    }

    /// The first element in document order.
    pub(crate) fn pre_first(&self) -> u16 {
        if self.nel == 0 {
            NO
        } else {
            0
        }
    }

    // --- Rows ------------------------------------------------------------------

    /// Alignment `v` of item `e` (`align`), or `Err` where a column's
    /// `wrap-reverse` lines align `baseline` items as a group, their
    /// line-left edges together at the line's cross end (the reference browser).
    fn item_align(&self, e: u16, v: &[u8]) -> Result<Option<u8>, &'static [u8]> {
        let flip = self.flips(e);
        let p = self.layout_parent(e);
        match align(v, flip) {
            Some(ALIGN_BASELINE) if flip && p != NO && self.els[p as usize].kind == K_COLUMN => {
                Err(msg!(
                    b"`baseline` items of a column's `wrap-reverse` lines: "
                ))
            }
            // Its first baseline: the reference browser takes a `wrap-reverse`
            // container's from its cross-start line, Prism its first.
            Some(ALIGN_BASELINE) if self.els[e as usize].st_flow & FLOW_WRAP_REVERSE != 0 => Err(
                msg!(b"a `wrap-reverse` flex container aligned by its baseline (Prism takes its first line's): "),
            ),
            a => Ok(a),
        }
    }

    /// Whether flex container `e` or one of its children aligns items by
    /// their baselines (`align-items` or `align-self`).
    fn baseline_items(&mut self, e: u16) -> bool {
        let base = |v: Option<&[u8]>| {
            v.is_some_and(|v| v.windows(8).any(|w| matches!(as_word(w), "baseline")))
        };
        if base(self.own_value(e, b"align-items")) {
            return true;
        }
        let mut c = self.els[e as usize].first;
        while c != NO {
            if base(self.own_value(c, b"align-self")) {
                return true;
            }
            c = self.els[c as usize].next;
        }
        false
    }

    /// Whether `e`'s flex container stacks its lines from the cross end
    /// (`wrap-reverse`), which swaps `flex-start` and `flex-end` across.
    fn flips(&self, e: u16) -> bool {
        let p = self.layout_parent(e);
        p != NO && self.els[p as usize].st_flow & FLOW_WRAP_REVERSE != 0
    }

    /// The kind of the layout parent of `e`: its parent, or the parent of
    /// the template it is an item of.
    fn layout_parent(&self, e: u16) -> u16 {
        let mut p = self.els[e as usize].parent;
        while p != NO && self.els[p as usize].kind == K_EACH {
            p = self.els[p as usize].parent;
        }
        p
    }

    fn push_row(&mut self, r: Row, pos: u32) {
        if self.nrows >= MAX_ROWS {
            self.error(pos, msg!(b"too many style rows"));
            return;
        }
        self.rows[self.nrows] = r;
        self.nrows += 1;
    }

    /// A condition from an ancestor's rule, applied to a descendant `e`:
    /// refused when it reads `$index` from outside `e`'s template.
    fn carried(&mut self, cond: Cond, from: u16, e: u16, pos: u32) -> Cond {
        if let Cond::Expr(x) = cond {
            // `from` in another template than `e`: its `$index` is not `e`'s.
            if x.index && self.els[from as usize].tmpl != self.els[e as usize].tmpl {
                self.error(
                    pos,
                    msg!(b"a condition on `$index` cannot reach into a nested template"),
                );
                return Cond::False;
            }
        }
        cond
    }

    /// Build every element's style rows.
    pub fn styles(&mut self) {
        if self.body != NO {
            self.html_facts();
        }
        self.visibility();
        self.decor_skipped(self.html);
        // `html` is laid out as no box, but `body` inherits its direction
        // (its `dir`; `text_rtl`), and so does the viewport (`layout.rs`).
        if self.html != NO {
            let h = self.html;
            self.els[h as usize].st_rtl = self.text_rtl(h);
        }
        for e in 0..self.nel {
            if self.els[e].contents && e as u16 != self.html {
                self.decor_skipped(e as u16);
            }
        }
        let any_dir = self.any_dir();
        let mut next = self.pre_first();
        while next != NO {
            let e = next as usize;
            next = self.pre_next(next);
            let el = self.els[e];
            if el.skip || el.kind == K_EACH {
                continue;
            }
            if el.split_of != NO {
                // A split inline's later part: its element's rows and
                // static facts (computed already: it comes first).
                self.copy_facts(e as u16);
                self.dec_of[e] = self.dec_of[el.split_of as usize];
                continue;
            }
            self.els[e].row_first = self.nrows as u16;
            let e16 = e as u16;
            let parent = self.layout_parent(e16);
            let pkind = if parent == NO || e16 == self.body {
                NO as u8
            } else {
                self.els[parent as usize].kind
            };
            self.wrapper_rows(e16, pkind);
            // Its row's and row group's backgrounds (`ctable.rs`).
            let (lay, lay_own) = (self.cell_layers(e16), self.nrows);
            let axis = pkind == K_ROW || pkind == K_COLUMN;
            // Inherited colour and alignment (text only) and the parent's
            // `align-items`, outermost first, as rows of the ancestors'
            // rules. A default colour Prism cannot draw (a system colour)
            // is refused unless something nearer sets one.
            let mut ua_bad_fg = false;
            let mut own_fg = false;
            // A picture paints its `currentColor` in its element's colour,
            // so it inherits colour as text does (and nothing else).
            let is_pic = el.kind == K_IMAGE && el.pic != NO;
            // A right-to-left element's alignment starts on the right
            // (`text-align: start`), under everything inherited: a text
            // element's lines, a block's inline-level static positions
            // (`block.rs`); its `TA_RTL` is the session's `DIR_RTL` (an
            // inline box's: its start edge is its right, `inline.rs`).
            let rtl = self.text_rtl(e16);
            self.els[e].st_rtl = rtl;
            // A right-to-left flex, grid or table container's items are
            // its left-to-right placement mirrored (`layout.rs`, `mirror`):
            // not with what that would place wrongly, an item with an
            // `auto` inline margin (checked with its rows) or one out of
            // flow (its static position).
            let flow = |k: u8| matches!(k, K_ROW | K_COLUMN | K_GRID | K_STACK);
            if rtl && (flow(el.kind) || el.kind == K_TABLE) {
                self.takes(el.pos, profile::CAP_BIDI_LAYOUT, msg!(b"it does not mirror a flex, grid or table container whose `direction` is `rtl` (its own or inherited)"));
            }
            let parent_rtl = parent != NO && self.els[parent as usize].st_rtl;
            // Over-constrained in a right-to-left block: `right` wins (CSS
            // 2 §9.4.3), where layout takes `left`.
            if parent_rtl
                && el.st_position == P_RELATIVE
                && self.sets(e16, false, false, |p, v| p == b"left" && v != b"auto")
                && self.sets(e16, false, false, |p, v| p == b"right" && v != b"auto")
            {
                self.error(el.pos, msg!(b"a relatively positioned box with both `left` and `right` in a right-to-left block: Prism takes `left`, CSS `right`"));
            }
            if parent_rtl && flow(pkind) && matches!(el.st_position, P_ABSOLUTE | P_FIXED) {
                self.error(el.pos, msg!(b"an absolutely positioned child of a right-to-left flex or grid container: Prism mirrors its items, not a static position"));
            }
            if rtl {
                let r = Row {
                    cond: None,
                    st: Style {
                        mask: M_TEXT,
                        text: TX_ALIGN,
                        text_align: TA_END | TA_RTL,
                        ..STYLE0
                    },
                };
                self.push_row(r, el.pos);
            }
            // A direction it inherits under a condition (`flip.rs`).
            if let Some((a, x, r)) = any_dir.then(|| self.dir_inherited(e16)).flatten() {
                if let Cond::Expr(x) = self.carried(Cond::Expr(x), a, e16, el.pos) {
                    let mut row = Row {
                        cond: Some(x),
                        st: STYLE0,
                    };
                    if self.dir_row(e16, r, false, &mut row) {
                        self.push_row(row, el.pos);
                    }
                }
            }
            // CSS's initial colour, under everything inherited (a run's
            // too: no colour on any ancestor leaves it this, not none).
            if el.kind == K_TEXT || el.kind == K_RUN || is_pic {
                let r = Row {
                    cond: None,
                    st: Style {
                        mask: M_FG,
                        fg: [0, 0, 0, 0xFF],
                        ..STYLE0
                    },
                };
                self.push_row(r, el.pos);
            }
            // Inheritance follows the document tree (through a first-letter
            // or first-line box, `inh_parent`).
            let mut chain = [NO; MAX_DEPTH];
            let mut nc = 0;
            let mut p = self.inh_parent(self.orig(e16));
            while p != NO && nc < MAX_DEPTH {
                let pe = self.els[p as usize];
                if pe.kind != K_EACH && (!pe.skip || pe.contents) {
                    chain[nc] = p;
                    nc += 1;
                }
                p = self.fg_parent(p);
            }
            // What `th`'s UA `text-align` meets (the reference browser's
            // `-moz-center-or-inherit`: centre only where it inherits
            // `start`): 0 `start` (or none), 1 another, 2 a conditional one.
            let mut ta_in = 0u8;
            for k in (0..nc).rev() {
                let a = *fixed::at(&chain[..], k);
                let inherit_fg = el.kind == K_TEXT || el.kind == K_RUN;
                let inherit_color = inherit_fg || is_pic;
                let align_items = a == parent && axis;
                if !inherit_color && !align_items {
                    continue;
                }
                let mut ms = [Match {
                    spec: 0,
                    order: 0,
                    rule: 0,
                    cond: Cond::True,
                }; MAX_MATCH];
                let n = self.matches(a, &mut ms);
                for m in fixed::at(&ms, ..n) {
                    let rule = self.rules[m.rule as usize];
                    let mut row = ROW0;
                    for d in rule.decl..rule.decl + rule.ndecl {
                        let decl = self.decls[d as usize];
                        let prop = self.bytes(decl.prop);
                        if inherit_color && prop == b"color" {
                            let mut vb = [0u8; 256];
                            let v = self.bytes(decl.val);
                            let vn = v.len().min(256);
                            fixed::put(&mut vb, 0, fixed::at(v, ..vn));
                            if let Some(c) = self.fg_at(a, fixed::at(&vb, ..vn)) {
                                row.fg = c;
                                row.mask |= M_FG;
                                if m.cond == Cond::True {
                                    ua_bad_fg = false;
                                }
                            } else if rule.ua && !self.author_overrides(a, decl.prop) {
                                ua_bad_fg = true;
                            }
                        } else if align_items && prop == b"align-items" {
                            match self.item_align(e16, self.bytes(decl.val)) {
                                Ok(Some(a)) => {
                                    row.align = a;
                                    row.mask |= M_ALIGN;
                                }
                                Ok(None) => {}
                                Err(why) => self.error(el.pos, why),
                            }
                        } else if inherit_fg && el.kind == K_TEXT && ws_property(prop) {
                            if let Some(w) = white_space(prop, self.bytes(decl.val)) {
                                ws_row(&mut row, w);
                            }
                        } else if inherit_fg && prop == b"text-align" {
                            let v = self.bytes(decl.val);
                            let ae = self.els[a as usize];
                            if rule.ua && !ae.anon && matches!(as_word(self.bytes(ae.tag)), "th") {
                                if ta_in == 2 {
                                    self.error(ae.pos, msg!(b"a `th` under a `text-align` set under a condition is not laid out yet"));
                                }
                                if ta_in != 0 {
                                    continue;
                                }
                                ta_in = 1;
                            } else if m.cond != Cond::True {
                                ta_in = 2;
                            } else if matches!(as_word(v), "start" | "initial") {
                                ta_in = 0;
                            } else if text_align(v, false).is_some() {
                                ta_in = 1;
                            }
                            if let Some(t) = text_align(self.bytes(decl.val), rtl) {
                                row.text |= TX_ALIGN;
                                row.text_align = row.text_align & TAL_MASK | t;
                                row.mask |= M_TEXT;
                            }
                        } else if inherit_fg && prop == b"text-align-last" {
                            if let Some(t) = text_align_last(self.bytes(decl.val), rtl) {
                                last_row(&mut row, t);
                            }
                        } else if inherit_fg && el.kind == K_TEXT {
                            if let Some((v, set)) = line_break(prop, self.bytes(decl.val)) {
                                lb_row(&mut row, v, set);
                            }
                        }
                    }
                    if row.mask != 0 {
                        let cond = self.carried(m.cond, a, e16, el.pos);
                        if cond == Cond::False {
                            continue;
                        }
                        row.cond = if let Cond::Expr(x) = cond {
                            Some(x)
                        } else {
                            None
                        };
                        self.push_row(row, el.pos);
                    }
                }
            }
            // Own rules.
            let mut ms = [Match {
                spec: 0,
                order: 0,
                rule: 0,
                cond: Cond::True,
            }; MAX_MATCH];
            let n = self.matches(e16, &mut ms);
            let plan = self.timing_plan(e16, fixed::at(&ms, ..n));
            let timed_from = self.nrows;
            self.timing_base(&plan, el.pos);
            let mut borders = self.border_plan(e16, fixed::at(&ms, ..n));
            // A `url()` background or its longhands: cascaded whole.
            let bgp = self.bg_plan(e16, fixed::at(&ms, ..n));
            if let (Some(p), true) = (&bgp, n == 0 || ms[0].cond != Cond::True) {
                let mut r = ROW0;
                self.bg_base(e16, p, &mut r);
                self.push_row(r, el.pos);
            }
            // `mask-image` and its longhands: a row of their own.
            if let Some(r) = self.mask_row(e16, fixed::at(&ms, ..n)) {
                self.push_row(r, el.pos);
            }
            let mut own = [decor::OWN0; 2];
            if let Some(base) = borders.base {
                if n == 0 || ms[0].cond != Cond::True {
                    self.els[e].st_border = base.st.border.v;
                    self.push_row(base, el.pos);
                }
            }
            for (i, m) in ms.iter().take(n).copied().enumerate() {
                let mut row = ROW0;
                row.cond = if let Cond::Expr(x) = m.cond {
                    Some(x)
                } else {
                    None
                };
                if i == 0 && m.cond == Cond::True {
                    if let Some(base) = borders.base {
                        row.mask |= M_BORDER;
                        row.st.border = base.st.border;
                        row.st.border_set = base.st.border_set;
                        row.st.border_color = base.st.border_color;
                    }
                    if let Some(p) = &bgp {
                        self.bg_base(e16, p, &mut row);
                    }
                } else if let Some(p) = &bgp {
                    self.bg_cond(e16, p, i, &m, &mut row);
                }
                let rule = self.rules[m.rule as usize];
                for d in rule.decl..rule.decl + rule.ndecl {
                    let decl = self.decls[d as usize];
                    if decor::decor_prop(self.bytes(decl.prop)) {
                        self.decor_decl(e16, decl, m.cond, rule.ua, &mut own);
                        continue;
                    }
                    if bgp.is_some() && bg::layer_prop(self.bytes(decl.prop)) {
                        self.bg_colour(e16, decl, &mut row);
                        continue;
                    }
                    if mask::mask_prop(self.bytes(decl.prop)) {
                        continue;
                    }
                    // Borders are cascaded whole (`border_plan`).
                    if border_prop(self.bytes(decl.prop)).is_some() {
                        if m.cond != Cond::True && !rule.ua && !matches!(el.kind, K_TGROUP | K_TROW)
                        {
                            self.border_cond(e16, i, decl, &mut borders, &mut row);
                        }
                        continue;
                    }
                    if rule.ua {
                        // A default the author overrides everywhere is not
                        // the document's concern; nor is a colour on what
                        // has no text of its own (its text checks what it
                        // inherits).
                        if self.author_overrides(e16, decl.prop)
                            || (el.kind != K_TEXT
                                && el.kind != K_RUN
                                && self.bytes(decl.prop) == b"color")
                        {
                            continue;
                        }
                        // `th`'s centre, where it inherits another
                        // `text-align` (above).
                        if ta_in != 0
                            && self.bytes(decl.prop) == b"text-align"
                            && !el.anon
                            && matches!(as_word(self.bytes(el.tag)), "th")
                        {
                            if ta_in == 2 {
                                self.error(el.pos, msg!(b"a `th` under a `text-align` set under a condition is not laid out yet"));
                            }
                            continue;
                        }
                        self.ua_el = e16;
                        self.declaration(e16, pkind, decl, &mut row);
                        self.ua_el = NO;
                    } else {
                        if self.bytes(decl.prop) == b"color" && m.cond == Cond::True {
                            own_fg = true;
                        }
                        self.declaration(e16, pkind, decl, &mut row);
                    }
                }
                let mut keys = [(0u16, 0u8); MAX_KEYS * 4];
                let nk = self.timing_row(&plan, fixed::at(&ms, ..n), i, &mut row, &mut keys);
                if parent_rtl
                    && flow(pkind)
                    && row.mask & M_MARGIN != 0
                    && [1, 3].iter().any(|&k| {
                        row.margin.set & (1 << k) != 0
                            && (*fixed::at(&row.margin.v[..], k)) == MARGIN_AUTO
                    })
                {
                    self.error(el.pos, msg!(b"an `auto` inline margin on an item of a right-to-left flex or grid container: Prism mirrors its items' left-to-right placement"));
                }
                if row.mask != 0 {
                    if m.cond == Cond::True {
                        let el = &mut self.els[e];
                        if row.mask & M_MAIN != 0 {
                            if row.flex & FLEX_SIZE != 0 {
                                el.st_size = if row.size.kind == SZ_PX {
                                    Some(row.size.v)
                                } else {
                                    None
                                };
                            }
                            if row.flex & FLEX_BASIS != 0 {
                                el.st_basis_set = row.basis.kind != SZ_AUTO;
                            }
                            if row.flex & FLEX_GROW != 0 {
                                el.st_grow = row.grow;
                            }
                            if row.flex & FLEX_SHRINK != 0 {
                                el.st_shrink = row.shrink;
                            }
                        }
                        if row.mask & M_GAP != 0 {
                            el.st_gap = row.gap;
                        }
                        if row.mask & M_PAD != 0 {
                            row.pad.onto(&mut el.st_pad);
                            el.st_vp = vp_sides(&mut el.st_pad, el.st_vp, row.pad.set);
                        }
                        if row.mask & M_BORDER != 0 {
                            row.border.onto(&mut el.st_border);
                        }
                        if row.mask & M_MARGIN != 0 {
                            row.margin.onto(&mut el.st_margin);
                            el.st_vp = vp_sides(&mut el.st_margin, el.st_vp, row.margin.set << 4);
                            // Static sums count an `auto` margin as 0.
                            for v in el.st_margin.iter_mut() {
                                if *v == MARGIN_AUTO {
                                    *v = 0;
                                }
                            }
                        }
                    }
                    if row.mask & M_SCROLL != 0
                        || (row.mask & M_CLIP != 0 && row.flags & RF_CLIP != 0)
                    {
                        self.els[e].any_clip = true;
                    }
                    if row.mask & M_RADIUS != 0 && row.radius.v != [0; 4] {
                        self.els[e].any_radius = true;
                    }
                    if row.mask & M_EFFECT != 0 {
                        self.els[e].any_fx |= row.fx.set;
                    }
                    if row.mask & M_BG != 0 {
                        self.els[e].bg_fill |= if row.bg[3] != 255 {
                            2
                        } else {
                            (m.cond == Cond::True) as u8
                        };
                    }
                    self.push_row(row, el.pos);
                }
                self.keyframe_rows(e16, pkind, &plan, fixed::at(&keys, ..nk), el.pos);
            }
            self.timing_check(&plan, timed_from, el.pos);
            // `aspect-ratio`'s sizes, or the ratio for the layout.
            self.aspect_row(e16, pkind);
            // Intrinsic size keywords, for the layout (`sizing.rs`).
            self.keyword_row(e16, pkind);
            // An indent box's margin (`indent.rs`), a marker's
            // (`marker.rs`).
            self.indent_row(e16);
            self.marker_row(e16);
            self.cell_dir_row(e16, rtl, any_dir);
            // A box laid out as a block or a flex row under a condition,
            // and its children: margins as the block collapses them.
            self.flip_margins(e16, el.pos);
            // An iframe as a flex item: its natural size (`nested.rs`).
            self.frame_item(e16, el.pos);
            // A block of text that is one inline element and nothing else
            // breaks its lines as that element's `white-space` says: none
            // of the text is the block's own (CSS Text 3 §3).
            let c = el.first;
            if el.kind == K_TEXT
                && c != NO
                && self.els[c as usize].next == NO
                && self.els[c as usize].kind == K_RUN
                && !self.els[c as usize].anon
            {
                let (n, mut row) = (self.matches(c, &mut ms), ROW0);
                for m in (*fixed::at(&ms[..], ..n))
                    .iter()
                    .filter(|m| m.cond == Cond::True)
                {
                    let rule = self.rules[m.rule as usize];
                    for d in rule.decl..rule.decl + rule.ndecl {
                        let decl = self.decls[d as usize];
                        if let Some(w) = white_space(self.bytes(decl.prop), self.bytes(decl.val)) {
                            self.els[e].st_ws = ws_onto(self.eff_ws(e16), w);
                            ws_row(&mut row, w);
                        }
                    }
                }
                if row.mask != 0 {
                    self.push_row(row, el.pos);
                }
            }
            // Its font and line height, computed statically (`fonts.rs`).
            // And whether it is Chinese or Japanese, which `line-break`
            // reads (the reference browser).
            if el.kind == K_TEXT || el.kind == K_RUN {
                let jz = el.kind == K_TEXT
                    && self.language_systems(e16).is_some_and(|l| {
                        l.len() == 4 || l.first() == Some(&super::shape::tag(b"JAN "))
                    });
                let r = Row {
                    cond: None,
                    st: Style {
                        mask: M_TEXT,
                        text: TX_FONT | TX_LINE_HEIGHT | if jz { TX_BREAK } else { 0 },
                        font: el.font_ix,
                        line_height: el.st_lh.max(0),
                        line_break: LB_JA_ZH,
                        line_break_set: LB_JA_ZH,
                        ..STYLE0
                    },
                };
                self.push_row(r, el.pos);
            }
            if ua_bad_fg && !own_fg && el.kind == K_TEXT {
                self.error(
                    el.pos,
                    msg!(b"its text inherits a default (user agent) colour Prism cannot draw; set `color`"),
                );
            }
            // A table cell's `vertical-align`, its own or (a `<td>`'s, which
            // inherits it) its row's, a `<tr>`'s its group's (the UA's
            // `middle`), for its table to place its content.
            if self.cell(e16) {
                let p = self.els[e].parent;
                let own = self.els[e].st_valign;
                let va = if own != 0 {
                    own
                } else if p != NO && matches!(as_word(self.bytes(el.tag)), "td" | "th") {
                    let (r, g) = (self.els[p as usize], self.els[p as usize].parent);
                    if r.st_valign == 0 && g != NO && matches!(as_word(self.bytes(r.tag)), "tr") {
                        self.els[g as usize].st_valign
                    } else {
                        r.st_valign
                    }
                } else {
                    0
                };
                // None: a CSS cell's `baseline`, initial (`table.rs`).
                let code = match va {
                    VA_TOP => 0,
                    VA_MIDDLE => 1,
                    VA_BOTTOM => 2,
                    _ => 3,
                };
                let r = Row {
                    cond: None,
                    st: Style {
                        mask: M_FLOAT,
                        float_clear: code << 6,
                        ..STYLE0
                    },
                };
                self.push_row(r, el.pos);
            }
            self.decor_own(e16, own);
            if el.kind == K_TEXT || el.kind == K_RUN {
                self.decor_text(e16);
            }
            // The `hidden` attribute is `display: none`.
            if self.attr(e16, b"hidden").is_some() {
                let r = Row {
                    cond: None,
                    st: Style {
                        mask: M_DISPLAY,
                        flags: RF_NONE,
                        ..STYLE0
                    },
                };
                self.push_row(r, el.pos);
            }
            self.cell_bg(e16, lay, lay_own);
            self.hidden_row(e16);
            // A box of blank text in chunks (comments split it; one chunk
            // `fold_text` keeps) whose spaces are kept and whose height is
            // its content's: the reference browser gives it lines, Prism none.
            if el.kind == K_BOX && self.own_value(e16, b"height").is_none_or(|v| v == b"auto") {
                let ws = self.eff_ws(e16);
                let mut c = el.first;
                while c != NO {
                    let ce = self.els[c as usize];
                    #[allow(
                        clippy::manual_contains,
                        reason = "a kept newline in chunked blank text: no memchr in a PIC module"
                    )]
                    let nl = self.bytes(ce.text).iter().any(|&b| b == b'\n');
                    if ce.anon && ce.text.n > 0 && kept_blank(ws, nl) {
                        self.error(ce.pos, msg!(b"an element holding only white space in chunks (split by comments) that it keeps (`pre`, `pre-wrap`, `break-spaces`; `pre-line` with a newline), with no height of its own, is not laid out as lines yet"));
                        break;
                    }
                    c = ce.next;
                }
            }
            self.els[e].row_count = (self.nrows - self.els[e].row_first as usize) as u16;
        }
        self.quirk_checks();
        self.refusals();
        self.grids();
    }

    /// Whether element `e` is a scroll container by its static `overflow`
    /// (`overflow_row`): a box the user can scroll, not `body` when its
    /// `overflow` went to the viewport.
    fn scroller(&self, e: usize) -> bool {
        let el = &self.els[e];
        let flat = |v: u8| v == OV_VISIBLE || v == OV_CLIP;
        let hidden = |v: u8| v == OV_HIDDEN || v == OV_CLIP;
        let snaps = el.st_over & (VP_SNAP_X | VP_SNAP_Y) != 0;
        let clips_only =
            (flat(el.st_ox) && flat(el.st_oy)) || (hidden(el.st_ox) && hidden(el.st_oy) && !snaps);
        let to_viewport = e == self.body as usize && self.body_to_viewport;
        !(clips_only || to_viewport)
    }

    /// Refuse what transformed element `e` holds that `VideoDraw` cannot
    /// draw through a matrix (Amendment C: FILL_RRECT, BORDER and bitmap
    /// GLYPHS fault under one): text, rounded corners, borders of several
    /// colours; and absolutely positioned or fixed boxes, whose containing
    /// block it would become.
    fn check_transformed(&mut self, e: u16) {
        for c in 0..self.nel {
            let mut a = c as u16;
            while a != NO && a != e {
                a = self.els[a as usize].parent;
            }
            if a != e {
                continue;
            }
            let el = self.els[c];
            if el.skip {
                continue;
            }
            let rows = &self.rows[el.row_first as usize..(el.row_first + el.row_count) as usize];
            // Dots are FILL_RRECTs too.
            let rings = rows.iter().any(|r| {
                r.mask & M_BORDER != 0
                    && (r.border_color.iter().any(|&k| k != r.border_color[0])
                        || r.border_set >> 4 == DASH_DOTTED)
            });
            let pos = self.els[e as usize].pos;
            // Its text: an anonymous run's, or an element's own.
            if (el.anon || el.has_text) && !trim(self.bytes(el.text)).is_empty() {
                self.error(pos, msg!(b"text in a transformed box is not drawn: glyph strikes are pixel grids `VideoDraw` places unrotated and unscaled"));
            } else if el.any_radius || rings || el.any_fx & (EF_SHADOW | EF_CLIP) != 0 {
                self.error(pos, msg!(b"rounded corners, borders of several colours, shadows and clip paths in a transformed box are not drawn: `VideoDraw` draws them axis-aligned"));
            } else if c as u16 != e && out_of_flow(el.st_position) {
                self.error(pos, msg!(b"an absolutely positioned or fixed box in a transformed one, which would be its containing block, is not laid out"));
            } else {
                continue;
            }
            return;
        }
    }

    /// Refuse group element `e` where the groups open around it, its own
    /// among them, are more than `video_draw` nests (`MAX_GROUPS`: deeper
    /// ones would draw ungrouped) or its `opacity` layers more than the
    /// draw consumer's `layer_depth` holds (it would not be drawn).
    fn check_groups(&mut self, e: u16) {
        let (mut groups, mut layers, mut own, mut masks) = (0, 0, false, 0);
        let mut a = e;
        while a != NO {
            let el = self.els[a as usize];
            let rows = &self.rows[el.row_first as usize..(el.row_first + el.row_count) as usize];
            let fx = |f: u8| {
                rows.iter()
                    .any(|r| r.mask & M_EFFECT != 0 && r.fx.set & f != 0)
            };
            let layer = rows.iter().any(|r| {
                r.mask & M_EFFECT != 0
                    && r.fx.set & EF_OPACITY != 0
                    && r.fx.opacity != 255
                    && r.fx.opacity != 0
            });
            let masked = el.any_fx & mask::EF_MASKED != 0;
            let n = layer as u32 + fx(EF_CLIP) as u32 + fx(EF_TRANSFORM) as u32 + masked as u32;
            if a == e {
                own = layer;
            } else if masked && self.els[e as usize].any_fx & mask::EF_MASKED != 0 {
                masks += 1;
            }
            groups += n;
            layers += layer as u32;
            a = el.parent;
        }
        let pos = self.els[e as usize].pos;
        if masks > 0 {
            self.error(
                pos,
                msg!(b"a `mask` inside another is not drawn by Prism yet"),
            );
        }
        // `video_draw::MAX_GROUPS`.
        if groups > 3 {
            self.error(
                pos,
                msg!(b"`opacity`, `clip-path` and `transform` groups nest at most three deep in Prism (a deeper one would draw ungrouped)"),
            );
        } else if own && self.layer_depth != 0 && layers >= self.layer_depth as u32 {
            self.error(
                pos,
                msg!(b"an `opacity` group nested deeper than the draw consumer's `layer_depth` holds is not drawn"),
            );
        }
    }

    /// Whether inline element `e` (a run) is relatively or stickily
    /// positioned where that would move it or what it holds: a run is laid
    /// out where its line puts it whatever its `position` (`kind_of` reads
    /// no layout for it), which is CSS's for `relative` with no offset and
    /// no absolutely positioned box inside.
    fn moved_inline(&mut self, e: u16) -> bool {
        let p = self.quiet_layout(e).position;
        if p != P_RELATIVE && p != P_STICKY {
            return false;
        }
        let offset = |p: &[u8]| {
            matches!(as_word(p), "top" | "right" | "bottom" | "left") || p.starts_with(b"inset")
        };
        if p == P_STICKY || self.sets_any(e, offset) {
            return true;
        }
        let mut c = self.els[e as usize].first;
        while c != NO && self.within(c, e) {
            if out_of_flow(self.els[c as usize].st_position) {
                return true;
            }
            c = self.pre_next(c);
        }
        false
    }

    /// What the rows allow but Prism cannot draw or lay out as CSS would.
    fn refusals(&mut self) {
        self.float_refusals();
        let mut scrollers = 0;
        for e in 0..self.nel {
            let el = self.els[e];
            if el.skip || el.kind == K_EACH {
                continue;
            }
            if el.st_pos_cond {
                self.position_cond(e as u16);
            }
            if e as u16 == self.body {
                self.pages();
            }
            if el.kind != K_RUN && self.scroller(e) {
                scrollers += 1;
                if scrollers == MAX_SCROLL_BOXES + 1 {
                    self.error(
                        el.pos,
                        msg!(b"Prism keeps the offsets of seven scroll containers and the viewport's: this is the eighth"),
                    );
                }
            }
            // A flex container lays out as many items as the profile holds
            // (`layout.rs` `flex_line`); the rest would not be drawn.
            if matches!(el.kind, K_ROW | K_COLUMN) {
                let n = self.flex_items(e as u16, false);
                if n as usize > self.profile.max_flex {
                    let cap = self.profile.max_flex;
                    self.over_profile(el.pos, msg!(b"items in one flex container"), n, cap);
                }
            }
            // A flex row's image sized through its ratio from a height
            // its percentage gives (`layout.rs` `row_img_w`: px only).
            let p = self.layout_parent(e as u16);
            if el.kind == K_IMAGE
                && p != NO
                && self.els[p as usize].kind == K_ROW
                && [b"height".as_slice(), b"min-height", b"max-height"]
                    .iter()
                    .any(|k| {
                        self.own_value(e as u16, k)
                            .is_some_and(|v| v.ends_with(b"%"))
                    })
            {
                self.error(
                    el.pos,
                    msg!(b"a flex row's image whose height (or its limit) is a percentage is not sized through its ratio yet"),
                );
            }
            if el.kind == K_IMAGE
                && p != NO
                && self.els[p as usize].kind == K_ROW
                && self.fit_stretched_img(e as u16, p)
            {
                self.error(
                    el.pos,
                    msg!(b"an image stretched across a flex row of a definite height whose width follows its content: Prism counts its natural width there, the browser the width its ratio gives the row's height"),
                );
            }
            if el.kind == K_RUN && !el.anon && self.split_blanks(e as u16) {
                self.error(
                    el.pos,
                    msg!(b"an inline element with an inline-side margin, border or padding ending in an atomic inline and blank text that comments split three times: the browser gives a shrink-to-fit box around it another line"),
                );
            }
            // An atomic inline paints after what comes before it on its
            // line and under what comes after (`layout.rs` `paint`, line by
            // line), not in tree order within the line.
            let pk = if el.parent == NO {
                K_BLOCK
            } else {
                self.els[el.parent as usize].kind
            };
            if matches!(pk, K_TEXT | K_RUN)
                && !el.anon
                && el.kind != K_RUN
                && (el.st_margin[1] < 0 || el.st_margin[3] < 0)
                && self.followed_on_line(e as u16)
            {
                self.error(
                    el.pos,
                    msg!(b"an atomic inline with a negative inline margin, followed on its line: the browser paints what follows over it, which Prism does not do yet"),
                );
            }
            if el.kind == K_TEXT {
                let (mut a, mut n) = (el.parent, 1);
                while a != NO {
                    n += (self.els[a as usize].kind == K_TEXT) as u32;
                    a = self.els[a as usize].parent;
                }
                if n > MAX_HELD as u32 {
                    self.over_profile(
                        el.pos,
                        msg!(b"blocks of text, one in another's atomic inline"),
                        n,
                        MAX_HELD,
                    );
                }
            }
            if el.kind == K_RUN && !el.anon && self.moved_inline(e as u16) {
                self.error(
                    el.pos,
                    msg!(b"a relatively positioned inline element is drawn where its line puts it: Prism does not move it by `top`, `right`, `bottom` or `left`, keep it `sticky`, or place absolutely positioned boxes in it yet"),
                );
            }
            // Out of flow in an inline element, drawing or taking room:
            // Prism keeps it on the line (a run's `st_position` is not set:
            // `kind_of` returns first).
            let lp = self.layout_parent(e as u16);
            if !el.anon
                && lp != NO
                && self.els[lp as usize].kind == K_RUN
                && out_of_flow(self.quiet_layout(e as u16).position)
                && (self.draws_box(e as u16)
                    || self.sets_any(e as u16, |p| {
                        p.starts_with(b"margin") || p.starts_with(b"padding")
                    }))
            {
                self.error(
                    el.pos,
                    msg!(b"an absolutely positioned element in an inline element is laid out on its line by Prism, not out of it"),
                );
            }
            if el.kind == K_RUN && !el.anon {
                if self.attr(e as u16, b"data-command").is_some() {
                    self.error(
                        el.pos,
                        msg!(b"an inline element cannot take a command yet; use a flex item"),
                    );
                }
                let root = self.text_root(e as u16);
                if self.eff_ws(e as u16) != self.eff_ws(root) {
                    self.error(
                        el.pos,
                        msg!(b"an inline element's `white-space` must be its block's"),
                    );
                }
                if self.eff_lb(e as u16) != self.eff_lb(root) {
                    self.error(
                        el.pos,
                        msg!(b"an inline element's `word-break`, `overflow-wrap`, `line-break` and `hyphens` must be its block's"),
                    );
                }
            }
            if el.any_fx & EF_TRANSFORM != 0 {
                self.check_transformed(e as u16);
            }
            if el.any_fx & (EF_OPACITY | EF_CLIP | EF_TRANSFORM | mask::EF_MASKED) != 0 {
                self.check_groups(e as u16);
            }
            if el.any_fx & EF_TRANSFORM != 0 && el.any_fx & mask::EF_MASKED != 0 {
                self.error(
                    el.pos,
                    msg!(b"a `mask` on a transformed box is not drawn by Prism yet"),
                );
            }
            // Outside a rounded box the shadow is drawn whole, under it.
            if el.any_fx & EF_SHADOW != 0 && el.any_radius {
                let rows =
                    &self.rows[el.row_first as usize..(el.row_first + el.row_count) as usize];
                let radius = rows
                    .iter()
                    .filter(|r| r.mask & M_RADIUS != 0)
                    .flat_map(|r| r.radius.v)
                    .max()
                    .unwrap_or(0);
                let shadows = || {
                    rows.iter()
                        .filter(|r| r.mask & M_EFFECT != 0 && r.fx.set & EF_SHADOW != 0)
                        .flat_map(|r| {
                            (*fixed::at(&r.fx.shadows[..], ..r.fx.nshadow as usize)).iter()
                        })
                };
                let blur = shadows().map(|h| h.blur).min().unwrap_or(0);
                // An inset shadow is cut to the padding box by one
                // CLIP_RRECT, each corner its own radii (the border box's
                // less the borders beside it).
                if el.bg_fill != 1 && shadows().any(|h| !h.inset) {
                    self.error(
                        el.pos,
                        msg!(b"a `box-shadow` on a box with rounded corners is drawn only under an opaque `background-color`"),
                    );
                } else if radius > blur {
                    // SHADOW_RRECT samples a corner's blur at four rows:
                    // banded where the corner is sharper than the blur.
                    self.error(
                        el.pos,
                        msg!(b"a `box-shadow` on rounded corners is drawn only with a blur radius at least the corner radius"),
                    );
                }
            }
            if el.any_radius {
                let rows =
                    &self.rows[el.row_first as usize..(el.row_first + el.row_count) as usize];
                if rows.iter().any(|r| {
                    r.mask & M_BORDER != 0 && matches!(r.border_set >> 4, DASH_DASHED | DASH_DOTTED)
                }) {
                    self.error(
                        el.pos,
                        msg!(b"a `dashed` or `dotted` border with rounded corners is not drawn by Prism yet"),
                    );
                }
            }
            // Over a layer the sides are drawn as bands (`layout::
            // paint_border`), the top and bottom holding the corners;
            // The reference browser mixes them on the mitre (`inset`: a side at a time).
            // Rounded: the ring's mitre, not the reference engine's.
            let rows = &self.rows[el.row_first as usize..(el.row_first + el.row_count) as usize];
            let corner = |r: &Row| {
                let on =
                    |k: usize| r.border_set >> k & 1 != 0 && (*fixed::at(&r.border.v[..], k)) != 0;
                r.mask & M_BORDER != 0
                    && (0..4).any(|k| {
                        let j = (k + 1) % 4;
                        on(k) && on(j) && r.border_color[k] != r.border_color[j]
                    })
            };
            if (el.any_gradient || el.any_bg_image) && rows.iter().any(corner) {
                self.error(
                    el.pos,
                    msg!(b"a border whose sides meet in different colours over a gradient, a background image or a `background-clip` is not drawn as the browser draws its corners"),
                );
            } else if el.any_radius
                && rows
                    .iter()
                    .any(|r| corner(r) && r.border_set >> 4 == BORDER_RELIEF)
            {
                self.error(
                    el.pos,
                    msg!(b"an `inset` or `outset` border with rounded corners is not drawn as the browser draws its corners"),
                );
            }
            if el.any_gradient && el.any_radius {
                self.error(
                    el.pos,
                    msg!(b"a gradient is not yet clipped to rounded corners: `border-radius` and a gradient background together are refused"),
                );
            }
            if el.any_bg_image && el.any_radius {
                self.error(
                    el.pos,
                    msg!(b"a background image or `background-clip` is not yet clipped to rounded corners: `border-radius` with a `url()` background or a `background-clip` but `border-box` is refused"),
                );
            }
            if el.any_clip && el.any_radius {
                self.error(
                    el.pos,
                    msg!(b"children are not yet clipped to rounded corners: `overflow` and `border-radius` together are refused"),
                );
            }
            // A grid without tracks puts each child in a row of its own;
            // Prism draws only children sharing the one cell.
            if el.kind == K_STACK {
                let mut n = 0;
                let mut all = true;
                let mut c = el.first;
                while c != NO {
                    let ch = self.els[c as usize];
                    if !ch.skip && !out_of_flow(ch.st_position) {
                        n += 1;
                        all &= ch.st_cell11;
                    }
                    c = ch.next;
                }
                if n > 1 && !all {
                    self.error(
                        el.pos,
                        msg!(b"a grid without tracks places each child in a row of its own; Prism admits it only with every child at `grid-area: 1 / 1`"),
                    );
                }
            }
        }
    }

    /// Floats are laid out in their formatting context's flow, through the
    /// blocks in it and beside the boxes that keep off them (`block.rs`).
    /// What Prism does not do is wrap text around one: a float is
    /// block-level, and no text in its context follows it until a box
    /// clears it. Each context places as many floats as the profile holds.
    fn float_refusals(&mut self) {
        self.keyword_floats();
        self.spaces_fit();
        // Blocks of text beside floats, over the document.
        let (mut wraps, mut seps) = (0, 0);
        for b in 0..self.nel {
            let be = self.els[b];
            if !be.skip && be.kind == K_BLOCK && !self.in_flow_of(b) {
                let mut n = (0, 0, seps);
                self.float_scan(b, 0, &mut n, false, false);
                wraps += n.1;
                seps = n.2;
            }
        }
        if wraps > MAX_WRAPS {
            let at = self.els[self.body as usize].pos;
            self.over_profile(
                at,
                msg!(b"blocks of text beside floats"),
                wraps as u32,
                MAX_WRAPS,
            );
        }
    }

    /// Text keeping two white space characters in a row under
    /// `break-spaces` in a box sized to its content (a float, an atomic
    /// inline, a flex item, a cell or a positioned box with no width):
    /// The reference browser's min-content counts such runs otherwise than Prism's.
    fn spaces_fit(&mut self) {
        for e in 0..self.nel {
            let el = self.els[e];
            let runs = (el.anon || el.has_text)
                && self
                    .bytes(el.text)
                    .windows(2)
                    .any(|w| matches!(w, [b' ' | b'\t', b' ' | b'\t']));
            if el.skip
                || !runs
                || self.eff_ws(e as u16) & WS_COLLAPSE != WS_BREAK_SPACES
                || self.fixed_up(e as u16)
            {
                continue;
            }
            self.error(
                el.pos,
                msg!(
                    b"preserved spaces in a row under `break-spaces` in a box sized to its content"
                ),
            );
        }
    }

    /// Whether `e` and the boxes around it are sized apart from their
    /// content (`spaces_fit`), up to one with a width.
    fn fixed_up(&self, e: u16) -> bool {
        let mut a = e;
        while a != NO {
            let ae = &self.els[a as usize];
            let pk = if ae.parent == NO {
                NO as u8
            } else {
                self.els[ae.parent as usize].kind
            };
            // A cell's width is its least (the reference browser widens it to its content).
            if ae.st_width && pk != K_TROW {
                return true;
            }
            if ae.any_float != 0
                || out_of_flow(ae.st_position)
                || ae.kind != K_RUN && !ae.anon && matches!(pk, K_TEXT | K_RUN)
                || matches!(pk, K_ROW | K_COLUMN | K_GRID | K_STACK | K_TROW)
            {
                return false;
            }
            a = ae.parent;
        }
        true
    }

    /// Whether element `e` is a block in its parent block's flow, which
    /// makes no formatting context of its own (`block.rs` `own_context`).
    fn in_flow_of(&self, e: usize) -> bool {
        let el = &self.els[e];
        let p = self.layout_parent(e as u16);
        el.kind == K_BLOCK
            && p != NO
            && self.els[p as usize].kind == K_BLOCK
            && el.any_float == 0
            && !el.flow_root
            && !out_of_flow(el.st_position)
            && el.st_ox == OV_VISIBLE
            && el.st_oy == OV_VISIBLE
    }

    /// Check block `b`'s flow, beside floats on the sides `live` (FL_*),
    /// for text a float would wrap: a float adds its side, a box that
    /// clears takes its sides away, a block in the flow is checked through.
    /// `n` counts the context's floats and the blocks of text beside them.
    /// Returns the sides after it.
    /// `inset`: the flow is in a block with an inline margin entered
    /// beside floats.
    /// `n.2` counts, over the document, the boxes in a nested flow (`nest`)
    /// that clear or keep off floats and whose top margin may collapse
    /// with their parent's (no top padding or border on it, nothing that
    /// cannot collapse through before them): a layout separates
    /// `MAX_SEPS` such boxes' top margins from their parents'
    /// (`layout.rs` `Tree::sep`).
    fn float_scan(
        &mut self,
        b: usize,
        mut live: u8,
        n: &mut (usize, usize, usize),
        inset: bool,
        nest: bool,
    ) -> u8 {
        let mut c = self.els[b].first;
        // The last box in the flow was a line of inline content.
        let mut after_line = false;
        // A box before in the flow that margins cannot collapse through,
        // or edges atop the block: no later box's margin adjoins its.
        let be = &self.els[b];
        let mut closed = be.st_pad[0] | be.st_border[0] != 0;
        while c != NO {
            let ce = self.els[c as usize];
            let ci = c as usize;
            c = ce.next;
            if ce.skip || out_of_flow(ce.st_position) {
                continue;
            }
            if ce.any_float != 0 {
                // A picture's width from its content: not through height
                // limits, nor with edges (the reference browser's differ).
                let edges = (0..4).any(|k| ce.st_pad[k] | ce.st_border[k] != 0);
                if ce.pic != NO
                    && !ce.st_width
                    && (edges
                        || self.sets_any(ci as u16, |p| {
                            matches!(as_word(p), "min-height" | "max-height")
                        }))
                {
                    self.error(
                        ce.pos,
                        msg!(b"a floated picture with edges or height limits"),
                    );
                }
                if ce.kind == K_RUN || ce.anon {
                    self.error(
                        ce.pos,
                        msg!(b"only a block-level element floats in Prism (give it `display: block`)"),
                    );
                } else if after_line && self.too_wide(ci as u16, b as u16) {
                    // Below the line, and the floats after it with it.
                    after_line = false;
                } else if after_line {
                    self.error(
                        ce.pos,
                        msg!(b"a float after inline content goes on that content's last line where it fits, which Prism does not do yet: Prism places it below (a float as wide as its block is admitted)"),
                    );
                }
                n.0 += 1;
                if n.0 == self.profile.max_floats + 1 {
                    let cap = self.profile.max_floats;
                    self.over_profile(
                        ce.pos,
                        msg!(b"floats in one formatting context"),
                        n.0 as u32,
                        cap,
                    );
                }
                live |= ce.any_float;
                continue;
            }
            live &= !ce.st_clear;
            // Nothing to clear (the reference browser gives it no clearance): Prism's
            // flow moves what follows a cleared box in a padded block.
            if n.0 == 0 && ce.st_clear != 0 {
                for r in ce.row_first..ce.row_first + ce.row_count {
                    let row = &mut self.rows[r as usize];
                    if row.cond.is_none() {
                        row.st.float_clear &= !12;
                    }
                }
            }
            after_line = (ce.anon || ce.wrap) && self.on_line(ci as u16);
            let m = ce.st_margin;
            let flow = self.in_flow_of(ci);
            // (Its top margin, or margins collapsing into it, held up.)
            let held = m[0] != 0 || flow && ce.kind == K_BLOCK;
            if nest
                && n.0 > 0
                && held
                && !closed
                && (ce.st_clear != 0
                    || !flow
                        && (!matches!(ce.kind, K_TEXT | K_BOX)
                            || ce.flow_root
                            || ce.st_ox != OV_VISIBLE
                            || ce.st_oy != OV_VISIBLE))
            {
                n.2 += 1;
                if n.2 == MAX_SEPS + 1 {
                    self.error(
                        ce.pos,
                        msg!(b"more boxes clearing floats in nested flows than a layout holds (4)"),
                    );
                }
            }
            // (`block.rs` `empty`, `cleared`.)
            closed |= ce.st_clear != 0 && n.0 > 0
                || !matches!(ce.kind, K_BLOCK | K_BOX | K_TEXT)
                || ce.flow_root
                || ce.st_ox != OV_VISIBLE
                || ce.st_oy != OV_VISIBLE
                || ce.st_pad[0] | ce.st_pad[2] | ce.st_border[0] | ce.st_border[2] != 0
                || ce.st_size.is_some_and(|v| v > 0);
            if flow {
                let inset = inset || live != 0 && m[1] | m[3] != 0;
                live = self.float_scan(ci, live, n, inset, true);
            } else if live != 0
                && ce.st_kw & 3 == KW_FIT
                && (ce.flow_root
                    || ce.st_ox != OV_VISIBLE
                    || ce.st_oy != OV_VISIBLE
                    || matches!(ce.kind, K_ROW | K_COLUMN | K_GRID | K_STACK))
            {
                // The reference browser fits it to its containing block, then places
                // it where that width clears them; Prism fits it beside.
                self.error(
                    ce.pos,
                    msg!(b"a `fit-content` box that keeps off floats beside them"),
                );
            } else if live != 0 && ce.st_ox == OV_CLIP && ce.st_oy == OV_CLIP && !ce.flow_root {
                // `clip` makes no formatting context: the reference browser lays its
                // flow among the floats; Prism keeps its box off them.
                self.error(ce.pos, msg!(b"an `overflow: clip` box beside floats"));
            } else if live != 0 && ce.kind == K_TEXT && ce.st_flow & FLOW_FLEX != 0 {
                // Laid out as its block of text (`kind_of`), not as the
                // formatting context the reference browser keeps off them.
                self.error(
                    ce.pos,
                    msg!(b"a flex container holding only text beside floats"),
                );
            } else if live != 0 && self.flip_cond(ci as u16).is_some() {
                // Its block's lines would go beside them (`flip.rs`).
                self.error(ce.pos, msg!(b"a box laid out as a block or a flex row under a condition beside floats: Prism keeps the block it lays out as a column off them"));
            } else if live != 0
                && (inset || live == FL_RIGHT && m[3] < 0 || live == FL_LEFT && m[1] < 0)
                && (ce.flow_root
                    || ce.st_ox != OV_VISIBLE
                    || ce.st_oy != OV_VISIBLE
                    || matches!(ce.kind, K_ROW | K_COLUMN | K_GRID | K_STACK))
            {
                // Where the reference browser places such a box is neither CSS 2's
                // nor Prism's (floats-wrap-bfc-with-margin-006..009).
                self.error(
                    ce.pos,
                    msg!(b"a box that keeps off floats, with a negative inline margin on the side away from them or in a block with an inline margin beside them, is placed by the browser as CSS 2 does not say"),
                );
            } else if live != 0
                && (ce.anon || ce.wrap || ce.kind == K_TEXT)
                && !ce.flow_root
                && ce.st_ox == OV_VISIBLE
                && ce.st_oy == OV_VISIBLE
                && self.on_line(ci as u16)
            {
                // Its lines go in the bands the floats leave, one line
                // height for all (`block.rs` `Wrap`).
                if self.profile.has(profile::CAP_FLOAT_WRAP) {
                    match self.wrap_refusal(ci as u16) {
                        Some(why) => self.error(ce.pos, why),
                        None => {
                            self.needs |= profile::CAP_FLOAT_WRAP;
                            n.1 += 1;
                        }
                    }
                } else {
                    self.lacks(
                        ce.pos,
                        profile::CAP_FLOAT_WRAP,
                        msg!(b"text beside a float would wrap around it: give the text `clear` or `display: flow-root`"),
                    );
                }
            }
        }
        live
    }

    /// Whether inline `e` has an edge on an inline side and ends in an
    /// atomic inline and three or more chunks of blank text (comments
    /// between them): grandchild-span-height, where the reference browser adds a
    /// line.
    fn split_blanks(&self, e: u16) -> bool {
        let el = &self.els[e as usize];
        if [1, 3]
            .iter()
            .all(|&k| (*fixed::at(&el.st_pad[..], k)) | el.st_border[k] | el.st_margin[k] == 0)
        {
            return false;
        }
        let (mut blanks, mut c) = (0, el.first);
        let mut atom = false;
        while c != NO {
            let ce = &self.els[c as usize];
            if ce.anon && self.blank(ce.text) {
                blanks += 1;
            } else if !ce.skip {
                atom = !ce.anon && ce.kind != K_RUN;
                blanks = 0;
            }
            c = ce.next;
        }
        atom && blanks >= 3
    }

    /// Whether float `f` is no narrower than its flow `b` by their own px
    /// widths, so it fits beside no line and goes below, as in Prism.
    fn too_wide(&mut self, f: u16, b: u16) -> bool {
        let w = |c: &mut Self, e| c.own_value(e, b"width").and_then(px_fx);
        matches!((w(self, f), w(self, b)), (Some(x), Some(y)) if x >= y)
    }

    /// `vertical-align` length `v` (px by now, signed) or percentage of
    /// `e`'s own `line-height`, in fx: `None` for another value, or a
    /// percentage of an element whose line height the compiler does not
    /// hold (not text), or a raise that is not whole quarter px.
    fn raise_of(&self, e: u16, v: &[u8]) -> Option<i32> {
        let (neg, m) = match v.strip_prefix(b"-") {
            Some(m) => (true, m),
            None => (false, v),
        };
        let fx = match pct(m) {
            Some(p) if matches!(self.els[e as usize].kind, K_TEXT | K_RUN) => {
                let n = self.line_box(e) as i64 * p as i64;
                if n <= 0 && p != 0 || n % 10_000 != 0 {
                    return None;
                }
                (n / 10_000) as i32
            }
            Some(_) => return None,
            None => px_fx(m)?,
        };
        // Whole quarter px, which the reference browser's 60ths hold too.
        (fx % 16 == 0).then_some(if neg { -fx } else { fx })
    }

    /// Whether the width of a box holding in-flow `e`, up to one with a
    /// width of its own, comes from its content: a flex or grid item, a
    /// float, an absolutely positioned box, an inline-level box, a table
    /// cell, a keyword width.
    fn content_sized(&mut self, e: u16) -> bool {
        // Out of flow, it sizes nothing holding it.
        if out_of_flow(self.els[e as usize].st_position) {
            return false;
        }
        let mut x = e;
        loop {
            let p = self.layout_parent(x);
            if p == NO {
                return false;
            }
            if x != e && matches!(self.layout_of(p).display, D_FLEX | D_GRID) {
                return true;
            }
            let pe = self.els[p as usize];
            if pe.st_width {
                return false;
            }
            if pe.st_kw & 3 != 0
                || pe.any_float != 0
                || out_of_flow(pe.st_position)
                || (!pe.anon && self.quiet_layout(p).atomic)
                || self.tag_is(p, b"td")
                || self.tag_is(p, b"th")
            {
                return true;
            }
            x = p;
        }
    }

    /// Why block of text `t` beside floats is not laid out around them:
    /// the session's lines beside floats are all the block's line height;
    /// `None` where it is.
    fn wrap_refusal(&mut self, t: u16) -> Option<&'static [u8]> {
        let el = self.els[t as usize];
        if el.kind != K_TEXT {
            return Some(msg!(b"text beside a float would wrap around it, which Prism does not do yet: give the text `clear` or `display: flow-root`"));
        }
        let atoms = self.atom_in(t);
        let mut a = el.parent;
        while a != NO {
            let ae = self.els[a as usize];
            if ae.kind == K_EACH {
                return Some(msg!(
                    b"text beside a float is laid out around it outside templates only"
                ));
            }
            // Its width from its content: Prism's max-content leaves out
            // the floats (intrinsic-size-float-and-line).
            let inline =
                ae.parent != NO && matches!(self.els[ae.parent as usize].kind, K_TEXT | K_RUN);
            if atoms
                && !ae.st_width
                && (ae.st_kw & 3 != 0 || ae.any_float != 0 || out_of_flow(ae.st_position) || inline)
            {
                return Some(msg!(b"text beside a float is laid out around it with atomic inlines in a box sized to its content only where the box has a width"));
            }
            a = ae.parent;
        }
        // The reference browser ends an elided line at the band's edge, Prism at the
        // block's.
        let host = if el.anon { el.parent } else { t };
        if self.sets(host, false, false, |p, v| {
            p == b"text-overflow" && v != b"clip"
        }) {
            return Some(msg!(b"an ellipsis on lines beside a float"));
        }
        if self.eff_lb(t) & (LB_WRAP | LB_WORD) != 0 {
            return Some(msg!(b"text beside a float is laid out around it where words break only at opportunities: not with `overflow-wrap` or `word-break: break-word`"));
        }
        let mut c = el.first;
        while c != NO && self.within(c, t) {
            let ce = self.els[c as usize];
            let clears = ce.is_br
                && (self.attr(c, b"clear").is_some()
                    || self.own_value(c, b"clear").is_some_and(|v| v != b"none"));
            if !ce.skip && clears {
                return Some(msg!(b"text beside a float is laid out around it with no `<br>` that clears floats in it yet"));
            }
            c = self.pre_next(c);
        }
        None
    }

    /// Whether anything on a line comes after `e` in its block of text.
    fn followed_on_line(&self, mut e: u16) -> bool {
        loop {
            let el = &self.els[e as usize];
            let mut c = el.next;
            while c != NO {
                if self.on_line(c) {
                    return true;
                }
                c = self.els[c as usize].next;
            }
            if el.parent == NO || self.els[el.parent as usize].kind != K_RUN {
                return false;
            }
            e = el.parent;
        }
    }

    /// Whether an atomic inline is on `e`'s lines: a child that is no
    /// run nor text, or one in a run.
    fn atom_in(&self, e: u16) -> bool {
        let mut c = self.els[e as usize].first;
        while c != NO {
            let ce = &self.els[c as usize];
            if !ce.skip && !ce.anon && (ce.kind != K_RUN || self.atom_in(c)) {
                return true;
            }
            c = ce.next;
        }
        false
    }

    /// Whether `e` puts anything on a line (CSS 2.2 §9.4.2): text or white
    /// space kept, a break, an atomic inline, an inline box with an edge
    /// across.
    /// A line with none is phantom: nothing a float would wrap.
    fn on_line(&self, e: u16) -> bool {
        let el = &self.els[e as usize];
        if el.skip {
            return false;
        }
        let kept = self.eff_ws(e) & WS_COLLAPSE != WS_NORMAL;
        if (el.anon || el.has_text) && el.text.n > 0 && (kept || !self.blank(el.text))
            || el.is_br
            || [1, 3]
                .iter()
                .any(|&k| (*fixed::at(&el.st_pad[..], k)) | el.st_border[k] | el.st_margin[k] != 0)
        {
            return true;
        }
        let mut c = el.first;
        while c != NO {
            let ce = &self.els[c as usize];
            // An atomic inline (an image, an inline block) is on it.
            if !ce.skip && !ce.anon && ce.kind != K_RUN || self.on_line(c) {
                return true;
            }
            c = ce.next;
        }
        false
    }

    /// Whether `e` is a table cell: a row's child (`<td>`, `<th>`, a CSS
    /// cell or an anonymous one).
    fn cell(&self, e: u16) -> bool {
        let el = &self.els[e as usize];
        el.parent != NO && self.els[el.parent as usize].kind == K_TROW
    }

    /// The block of text run `e` is in.
    fn text_root(&self, e: u16) -> u16 {
        let mut a = e;
        while a != NO && self.els[a as usize].kind == K_RUN {
            a = self.els[a as usize].parent;
        }
        a
    }

    /// Line breaking values (`LB_*`) as set on `e` or inherited (by
    /// unconditional rules).
    pub(super) fn eff_lb(&self, e: u16) -> u8 {
        let (mut v, mut have) = (0, 0);
        let mut a = e;
        while a != NO {
            let el = &self.els[a as usize];
            let take = el.st_lb_set & !have;
            v |= el.st_lb & take;
            have |= take;
            a = el.dparent;
        }
        v
    }

    /// `white-space` and `line-height` as set on `e` or inherited (by
    /// unconditional rules).
    /// Whether element `e`'s `direction` is `rtl`: its own rules'
    /// `direction` under no condition (an author's over the `dir`
    /// attribute's presentational hint), else its `dir` (`auto`, on an
    /// element of text alone: the first strong character of its text,
    /// HTML's auto-directionality, P2 of UAX #9), else its parent's
    /// (inherited; the parent's is set first, `st_rtl`). A condition on
    /// either is refused (`declaration`, `bindings`).
    fn text_rtl(&mut self, e: u16) -> bool {
        let mut p = self.inh_parent(self.orig(e));
        while p != NO && self.els[p as usize].kind == K_EACH {
            p = self.inh_parent(p);
        }
        let inherited = p != NO && self.els[p as usize].st_rtl;
        let mut ms = [Match {
            spec: 0,
            order: 0,
            rule: 0,
            cond: Cond::True,
        }; MAX_MATCH];
        let n = self.matches(e, &mut ms);
        let mut css = None;
        for m in fixed::at(&ms, ..n) {
            if m.cond != Cond::True {
                continue;
            }
            let rule = self.rules[m.rule as usize];
            for d in rule.decl..rule.decl + rule.ndecl {
                let decl = self.decls[d as usize];
                if self.bytes(decl.prop) == b"direction" {
                    match as_word(self.bytes(decl.val)) {
                        "rtl" => css = Some(true),
                        "ltr" => css = Some(false),
                        _ => {}
                    }
                }
            }
        }
        if let Some(v) = css {
            return v;
        }
        if let Some(a) = self.attr(e, b"dir") {
            let v = self.bytes(a.val);
            if v.eq_ignore_ascii_case(b"rtl") {
                return true;
            }
            if v.eq_ignore_ascii_case(b"ltr") {
                return false;
            }
        }
        // `dir="auto"` (and `<bdi>` without `dir`) on an element of text
        // alone or an inline element (`levels.rs`, `first_strong`).
        if !self.auto_dir(e) || !self.text_alone(e) && self.els[e as usize].kind != K_RUN {
            return inherited;
        }
        self.first_strong(e).unwrap_or(false)
    }

    fn eff_ws(&self, e: u16) -> u8 {
        let mut a = e;
        while a != NO {
            let w = self.els[a as usize].st_ws;
            if w != NO_WS {
                return w;
            }
            a = self.els[a as usize].dparent;
        }
        WS_NORMAL
    }

    /// Whether `e`'s own author rules unconditionally set `prop`, or a
    /// shorthand that includes it.
    fn author_overrides(&mut self, e: u16, prop: Span) -> bool {
        let mut pb = [0u8; 40];
        let pn = (prop.n as usize).min(40);
        fixed::put(&mut pb, 0, fixed::at(self.bytes(prop), ..pn));
        let want = fixed::at(&pb, ..pn);
        let mut ms = [Match {
            spec: 0,
            order: 0,
            rule: 0,
            cond: Cond::True,
        }; MAX_MATCH];
        let n = self.matches(e, &mut ms);
        for m in fixed::at(&ms, ..n) {
            let rule = self.rules[m.rule as usize];
            if rule.ua || m.cond != Cond::True {
                continue;
            }
            for d in rule.decl..rule.decl + rule.ndecl {
                let have = self.bytes(self.decls[d as usize].prop);
                if have == want || covers(have, want) {
                    return true;
                }
            }
        }
        false
    }

    /// The value of property `p` the last of `e`'s rules sets under no
    /// condition, if any does (as written: no shorthand is read).
    fn own_value(&mut self, e: u16, p: &[u8]) -> Option<&[u8]> {
        let mut ms = [Match {
            spec: 0,
            order: 0,
            rule: 0,
            cond: Cond::True,
        }; MAX_MATCH];
        let n = self.matches(e, &mut ms);
        let mut found = None;
        for m in fixed::at(&ms, ..n) {
            if m.cond != Cond::True {
                continue;
            }
            let rule = self.rules[m.rule as usize];
            for d in rule.decl..rule.decl + rule.ndecl {
                let decl = self.decls[d as usize];
                if self.bytes(decl.prop) == p {
                    found = Some(decl.val);
                }
            }
        }
        found.map(|v| self.bytes(v))
    }

    /// A border declaration `d` of element `e` parsed, its lengths in px;
    /// `None` when it is not one Prism reads (reported when `report`).
    fn border_parsed(&mut self, e: u16, d: Decl, ua: bool, report: bool) -> Option<Bd> {
        let mut pb = [0u8; 32];
        let mut pn = (d.prop.n as usize).min(32);
        fixed::put(&mut pb, 0, fixed::at(self.bytes(d.prop), ..pn));
        // `border-inline-start` and `-end` of a right-to-left element.
        if self.els[e as usize].st_rtl
            && (*fixed::at(&pb[..], ..pn))
                .windows(7)
                .any(|w| w == b"inline-")
        {
            pn = rtl_side(&mut pb, pn);
        }
        let mut vb = [0u8; 96];
        let vn = (d.val.n as usize).min(96);
        fixed::put(&mut vb, 0, fixed::at(self.bytes(d.val), ..vn));
        let mut eb = [0u8; 128];
        let at = self.diag_len;
        let errors = self.errors;
        let bd = match self.em_value(e, d, fixed::at(&pb, ..pn), fixed::at(&vb, ..vn), &mut eb) {
            Ok(Some(n)) => border_decl(fixed::at(&pb, ..pn), fixed::at(&eb, ..n)),
            Ok(None) => border_decl(fixed::at(&pb, ..pn), fixed::at(&vb, ..vn)),
            Err(()) => {
                if !report {
                    self.diag_len = at;
                    self.errors = errors;
                }
                return None;
            }
        };
        if bd.is_none() && report {
            if ua {
                let pos = self.els[e as usize].pos;
                self.error_span(
                    pos,
                    msg!(b"a default (user agent) style Prism cannot honour; set it: "),
                    d.prop,
                    b"",
                );
            } else {
                self.error_span(
                    d.pos,
                    msg!(b"a border is a width (px, `thin`, `medium` or `thick`), a style and a colour: "),
                    d.prop,
                    b"",
                );
            }
        }
        bd
    }

    /// Element `e`'s borders from its rules `ms` under no condition,
    /// pushed as one row (each side's used width and drawn colour), so a
    /// longhand meets the others whichever rule sets it; conditional
    /// declarations are applied over them by `border_cond`.
    fn border_plan(&mut self, e: u16, ms: &[Match]) -> BPlan {
        let mut b = BPlan {
            style: [BS_NONE; 4],
            width: [3 * FX; 4],
            colour: [None; 4],
            last: [[-1; 4]; 3],
            pos: [self.els[e as usize].pos; 4],
            cond: [0; 4],
            fg: None,
            err: u32::MAX,
            base: None,
        };
        let mut any = false;
        // Rows and row groups have no borders in the separated model
        // (CSS 2.1 §17.6.1), the only one Prism admits.
        let n = if matches!(self.els[e as usize].kind, K_TGROUP | K_TROW) {
            0
        } else {
            ms.len()
        };
        let ms = fixed::at(ms, ..n);
        for (i, m) in ms.iter().enumerate() {
            let rule = self.rules[m.rule as usize];
            for d in rule.decl..rule.decl + rule.ndecl {
                let decl = self.decls[d as usize];
                if border_prop(self.bytes(decl.prop)).is_none()
                    || (rule.ua && self.author_overrides(e, decl.prop))
                {
                    continue;
                }
                let Some(bd) = self.border_parsed(e, decl, rule.ua, true) else {
                    continue;
                };
                for k in 0..4 {
                    let touches =
                        bd.style[k].is_some() || bd.width[k].is_some() || bd.colour[k].is_some();
                    if !touches {
                        continue;
                    }
                    if m.cond != Cond::True {
                        b.cond[k] = b.cond[k].saturating_add(1);
                        continue;
                    }
                    any = true;
                    b.pos[k] = decl.pos;
                    if let Some(s) = bd.style[k] {
                        b.style[k] = s;
                        b.last[0][k] = i as i16;
                    }
                    if let Some(w) = bd.width[k] {
                        b.width[k] = w;
                        b.last[1][k] = i as i16;
                    }
                    if let Some(c) = bd.colour[k] {
                        b.colour[k] = c;
                        b.last[2][k] = i as i16;
                    }
                }
            }
        }
        if !any {
            return b;
        }
        let mut row = ROW0;
        row.mask = M_BORDER;
        row.st.border.set = 15;
        for k in 0..4 {
            let need = b.cond[k] != 0;
            let mut fg = (b.fg, b.err);
            let (w, c) = self.border_side(
                e,
                &mut fg,
                (b.style[k], b.width[k], b.colour[k]),
                k,
                b.pos[k],
                need,
            );
            (b.fg, b.err) = fg;
            row.st.border.v[k] = w;
            // A side with no width draws no colour.
            if w != 0 || need {
                row.st.border_set |= 1 << k;
                row.st.border_color[k] = c;
            }
        }
        let dash = self.border_dash(e, &b, &row);
        // Every side `inset` or `outset`: its corners as the reference engine draws them.
        let relief = b.style.iter().all(|&s| s == BS_INSET || s == BS_OUTSET);
        let dash = if dash == 0 && relief {
            BORDER_RELIEF
        } else {
            dash
        };
        row.st.border_set |= dash << 4;
        self.check_corners(&b, &row, relief);
        b.base = Some(row);
        b
    }

    /// Refuse the corners of element `e`'s borders `b` (drawn as `row`)
    /// that Prism draws other than the reference browser does: where two sides of
    /// different colours meet and one is `inset` or `outset`, the reference engine draws
    /// a side at a time (`layout::relief`, only where every side is one
    /// of them, one width, top and left one colour and right and bottom
    /// another); where two one-pixel `solid` sides
    /// meet, the corner's pixel is one side's (Prism mixes them).
    fn check_corners(&mut self, b: &BPlan, row: &Row, relief: bool) {
        let w = row.st.border.v;
        let c = row.st.border_color;
        let set = row.st.border_set & 15;
        let rel = |s: u8| s == BS_INSET || s == BS_OUTSET;
        let on = |k: usize| set >> k & 1 != 0 && (*fixed::at(&w[..], k)) != 0;
        // Sides of several colours (a side with no width is transparent)
        // are drawn as rings, whose widths are at most 255 device pixels
        // (`layout::paint_rounded`): a wider one would be cut short.
        let most = (*fixed::at(&self.f.scales[..], ..self.f.nscales))
            .iter()
            .fold(8, |a, &k| a.max(k as i32));
        if c.iter().any(|&v| v != c[0])
            && w.iter()
                .any(|&v| v as i64 * most as i64 > 255 * 8 * FX as i64)
        {
            self.error(
                b.pos[(0..4).find(|&k| w[k] as i64 * most as i64 > 255 * 8 * FX as i64).unwrap_or(0)],
                msg!(b"a border side wider than 255 device pixels beside sides of other colours (or none) is not drawn whole by Prism"),
            );
        }
        for k in 0..4 {
            let j = (k + 1) % 4;
            if !on(k) || !on(j) || c[k] == c[j] {
                continue;
            }
            let pos = b.pos[k];
            if rel(b.style[k]) || rel(b.style[j]) {
                let even = c[0] == c[3] && c[1] == c[2] && w.iter().all(|&v| v == w[0]);
                if !relief || !even {
                    self.error(
                        pos,
                        msg!(b"an `inset` or `outset` border whose sides meet in another style, width or colour is not drawn as the browser draws its corners: Prism draws them where all sides are `inset` or `outset`, one width, top and left one colour, right and bottom another"),
                    );
                } else {
                    continue;
                }
                return;
            }
            if b.style[k] == BS_SOLID && b.style[j] == BS_SOLID && w[k] == FX && w[j] == FX {
                self.error(
                    pos,
                    msg!(b"one px `solid` sides of different colours meeting at a corner are not drawn as the browser draws them: it gives the corner's pixel to one side"),
                );
                return;
            }
        }
    }

    /// The dash style element `e`'s borders `b` (drawn as `row`) take:
    /// 0 none, `document::DASH_DASHED` or `DASH_DOTTED`, cut by the
    /// session as the reference browser cuts them (`draw::dashed_border`). Refused
    /// (located) where the reference browser's cut is not the one Prism reproduces: a
    /// side of another style, width or colour, a missing side, thinner
    /// than 3 px (the reference browser draws those apart), on an inline box or under a
    /// condition. Transparent sides draw nothing and need none of it.
    fn border_dash(&mut self, e: u16, b: &BPlan, row: &Row) -> u8 {
        let dashed = |k: usize| b.style[k] == BS_DASHED || b.style[k] == BS_DOTTED;
        let shows = |k: usize| row.st.border.v[k] != 0 && row.st.border_color[k][3] != 0;
        let Some(k0) = (0..4).find(|&k| dashed(k) && shows(k)) else {
            return 0;
        };
        let same = (0..4).all(|k| {
            b.style[k] == b.style[k0]
                && row.st.border.v[k] == row.st.border.v[k0]
                && row.st.border_color[k] == row.st.border_color[k0]
        });
        let pos = b.pos[k0];
        // Each refusal its own call: a `match` or `if` choosing among
        // byte strings lowers to a table of absolute pointers.
        if !same {
            self.error(pos, msg!(b"a `dashed` or `dotted` border is drawn only where all four sides have its style, width and colour"));
        } else if row.st.border.v[k0] < 3 * FX {
            self.error(pos, msg!(b"a `dashed` or `dotted` border is drawn only 3 px wide or wider (the browser draws thinner ones apart)"));
        } else if self.els[e as usize].kind == K_RUN {
            self.error(
                pos,
                msg!(b"a `dashed` or `dotted` border on an inline box is not drawn by Prism yet"),
            );
        } else if b.cond.iter().any(|&c| c != 0) {
            self.error(pos, msg!(b"a `dashed` or `dotted` border whose sides change under a condition is not drawn by Prism yet"));
        } else if b.style[k0] == BS_DASHED {
            return DASH_DASHED;
        } else {
            return DASH_DOTTED;
        }
        0
    }

    /// Side `k`'s used width and the colour Prism draws it in, for style
    /// `st`, width `w` and colour `c` (`None`: `currentColor`); refused
    /// (at `pos`) where Prism cannot draw it. `need`: draw the colour
    /// though the width is 0 (a condition may give it one).
    fn border_side(
        &mut self,
        e: u16,
        fg: &mut (Option<Option<[u8; 4]>>, u32),
        (st, w, c): (u8, i32, Option<[u8; 4]>),
        k: usize,
        pos: u32,
        need: bool,
    ) -> (i32, [u8; 4]) {
        let w = if st == BS_NONE || st == BS_HIDDEN {
            0
        } else {
            w
        };
        if w == 0 && !need {
            return (0, [0; 4]);
        }
        let c = match c {
            Some(c) => c,
            None => {
                if fg.0.is_none() {
                    fg.0 = Some(self.static_color(e));
                }
                match fg.0 {
                    Some(Some(c)) => c,
                    _ => {
                        if fg.1 != pos {
                            fg.1 = pos;
                            self.error(
                                pos,
                                msg!(b"a border in `currentColor` whose `color` changes under a condition or is animated"),
                            );
                        }
                        return (w, [0; 4]);
                    }
                }
            }
        };
        if st == BS_OTHER && c[3] != 0 && w != 0 && fg.1 != pos {
            fg.1 = pos;
            self.error(
                pos,
                msg!(b"a `double`, `groove` or `ridge` border is drawn only transparent in Prism (it draws `solid`, `dashed`, `dotted`, `inset` and `outset`)"),
            );
        }
        (w, border_shade(c, st, k))
    }

    /// Border declaration `d` of element `e`, the `i`th of its matches,
    /// under a condition: what it changes over `b` (the unconditional
    /// borders), into `row`. A part a later unconditional declaration
    /// sets is that one's. A style may change only where the declaration
    /// sets all of a side and nothing else conditional touches it.
    fn border_cond(&mut self, e: u16, i: usize, d: Decl, b: &mut BPlan, row: &mut Row) {
        let Some(bd) = self.border_parsed(e, d, false, false) else {
            return;
        };
        let i = i as i16;
        for k in 0..4 {
            let s = bd.style[k].filter(|_| b.last[0][k] < i);
            let w = bd.width[k].filter(|_| b.last[1][k] < i);
            let c = bd.colour[k].filter(|_| b.last[2][k] < i);
            let none = |x: u8| x == BS_NONE || x == BS_HIDDEN;
            let mut st = b.style[k];
            if let Some(s) = s {
                if s != st && !(none(s) && none(st)) {
                    if w.is_none() || c.is_none() || b.cond[k] > 1 {
                        self.error(
                            d.pos,
                            msg!(b"a border's style changes under a condition only where the declaration sets the side's width and colour too"),
                        );
                        continue;
                    }
                    st = s;
                }
            }
            let restyled = st != b.style[k];
            let rel = |x: u8| x == BS_INSET || x == BS_OUTSET;
            if (rel(st) || rel(b.style[k])) && (w.is_some() || c.is_some() || restyled) {
                // Its row under the condition draws the corners mixed.
                self.error(
                    d.pos,
                    msg!(b"an `inset` or `outset` border changed under a condition is not drawn as the browser draws its corners"),
                );
                return;
            }
            if w.is_some() || restyled {
                let ww = if none(st) { 0 } else { w.unwrap_or(b.width[k]) };
                row.mask |= M_BORDER;
                row.st.border.set |= 1 << k;
                row.st.border.v[k] = ww;
            }
            if c.is_some() || restyled {
                let mut fg = (b.fg, b.err);
                let (_, cc) = self.border_side(
                    e,
                    &mut fg,
                    (st, 1, c.unwrap_or(b.colour[k])),
                    k,
                    d.pos,
                    true,
                );
                (b.fg, b.err) = fg;
                row.mask |= M_BORDER;
                row.st.border_set |= 1 << k;
                row.st.border_color[k] = cc;
            }
        }
    }

    /// Value `v` of declaration `d` (property `p`) on element `e` with its
    /// `em`, `rem` and `ch` lengths in px, written to `out`: `Ok(None)`
    /// when it has none, `Err` when one is refused (reported here).
    fn em_value(
        &mut self,
        e: u16,
        d: Decl,
        p: &[u8],
        v: &[u8],
        out: &mut [u8],
    ) -> Result<Option<usize>, ()> {
        if fonts::font_property(p) || p == b"content" || !has_em(v) {
            return Ok(None);
        }
        let em = self.els[e as usize].font.size;
        let ch = if has_ch(v) {
            let z = self.zero_advance(e);
            if z.is_none() {
                self.error_span(
                    d.pos,
                    msg!(b"`ch` is the advance of `0` in the first font, which Prism takes only from a face that has a `0` and is not made bold synthetically: "),
                    d.prop,
                    b"",
                );
                return Err(());
            }
            z
        } else {
            None
        };
        let ex = if has_unit(v, b"ex") {
            let x = self.ex_size(e);
            if x.is_none() {
                self.error_span(
                    d.pos,
                    msg!(b"`ex` is the x-height of the first font, which Prism takes only from a face the build supplies: "),
                    d.prop,
                    b"",
                );
                return Err(());
            }
            x
        } else {
            None
        };
        match em_to_px(v, em, self.rem_of(e), (ch, ex), out) {
            Some(n) => Ok(Some(n)),
            None => {
                self.error_span(
                    d.pos,
                    if has_abs(v) {
                        msg!(b"a length in `in`, `cm`, `mm`, `Q`, `pt` or `pc` is a whole number of quarter px in Prism (the browser keeps lengths in 60ths of a px, Prism in 64ths): ")
                    } else {
                        msg!(b"an `em`, `rem` or `ch` length is malformed: ")
                    },
                    d.prop,
                    b"",
                );
                Err(())
            }
        }
    }

    /// Apply one declaration to `row` for element `e` whose layout parent is
    /// of kind `pkind`.
    fn declaration(&mut self, e: u16, pkind: u8, d: Decl, row: &mut Row) {
        if !self.frame_declaration(e, d) {
            return;
        }
        let kind = self.els[e as usize].kind;
        let root = e == self.body;
        let mut pb = [0u8; 32];
        let mut pn = (d.prop.n as usize).min(32);
        fixed::put(&mut pb, 0, fixed::at(self.bytes(d.prop), ..pn));
        // A flow-relative inline side (`logical`) of a right-to-left
        // element is the other physical side.
        if d.flip && self.els[e as usize].st_rtl {
            pn = rtl_side(&mut pb, pn);
        }
        let p = fixed::at(&pb, ..pn);
        let mut vb = [0u8; 256];
        if d.val.n as usize > vb.len() {
            self.error_span(
                d.pos,
                msg!(b"a value is at most 256 bytes in Prism: "),
                d.prop,
                b"",
            );
            return;
        }
        let src = self.bytes(d.val);
        let vn = src.len();
        fixed::put(&mut vb, 0, src);
        // `em` and `rem` resolve against the element's computed font size
        // and the root's, and `ch` against the advance of `0` in its first
        // font, all known when the document compiles (fonts apply under no
        // condition), so a length leaves here in px.
        let mut eb = [0u8; 288];
        let v: &[u8] = match self.em_value(e, d, p, fixed::at(&vb, ..vn), &mut eb) {
            Ok(Some(n)) => fixed::at(&eb, ..n),
            Ok(None) => fixed::at(&vb, ..vn),
            Err(()) => return,
        };
        // `calc()`, `min()`, `max()` and `clamp()` of px alone or of
        // percentages alone are that px or percentage (CSS Values 4 §10).
        let mut mb = [0u8; 288];
        // (`font-size`'s are resolved in `fonts.rs`, against its parent's.)
        let v: &[u8] = match if colour::colour_prop(p) || p == b"font-size" {
            Some(None)
        } else {
            math_values(v, &mut mb, f64::NAN)
        } {
            Some(Some(n)) => fixed::at(&mb, ..n),
            Some(None) => v,
            // Px and percentages: px where the percentage's basis is known
            // when the document compiles (`calc_basis`), or the initial
            // value where it is an indefinite height.
            None => {
                let b = match math_values(v, &mut mb, 0.0) {
                    Some(_) => self.calc_basis(e, p),
                    None => Err(()),
                };
                let r = match b {
                    Ok(Some(b)) => math_values(v, &mut mb, b),
                    _ => None,
                };
                match (b, r) {
                    // An indefinite height's: the initial value.
                    (Ok(None), _) => match as_word(p) {
                        "height" => b"auto",
                        "min-height" => b"0",
                        _ => b"none",
                    },
                    (_, Some(Some(n))) => fixed::at(&mb, ..n),
                    _ => {
                        self.error_span(
                            d.pos,
                            msg!(b"`calc()`, `min()`, `max()` and `clamp()` are resolved to px, or to a percentage in hundredths, from px, percentages and numbers; px and percentages together only where the percentage's basis is known when the document compiles and the result is whole quarter px: "),
                            d.prop,
                            b"",
                        );
                        return;
                    }
                }
            }
        };
        if self.paged {
            self.page_units(d.pos, v);
        }
        // An absolutely positioned box is out of its parent's flow: its
        // width is its own main size and its height its cross size.
        let position = self.els[e as usize].st_position;
        let abs = out_of_flow(position);
        let row_parent = pkind == K_ROW || abs;
        // A table's rows and cells take sizes as a block's children do:
        // width across, height along; so do the root (`body`, a block in
        // `html`) and an atomic inline (a box on a line).
        let atom = kind != K_RUN && matches!(pkind, K_TEXT | K_RUN);
        let col_parent =
            (matches!(pkind, K_COLUMN | K_BLOCK | K_TGROUP | K_TROW) || root || atom) && !abs;
        // `body`'s percentage height (and limits) is of `html`'s: the
        // viewport's when `html` is `height: 100%`, so as many `vh`; else
        // `html`'s is automatic and the percentage behaves as `auto` (and
        // a limit as none), which is to write nothing.
        let mut hb = [0u8; 16];
        let v: &[u8] = if root
            && matches!(as_word(p), "height" | "min-height" | "max-height")
            && v.ends_with(b"%")
        {
            if !self.html_screen {
                if self.html_height {
                    self.error_span(
                            d.pos,
                            msg!(b"`body`'s percentage height is of `html`'s, which Prism takes only as `100%`: "),
                            d.prop,
                            b"",
                        );
                }
                return;
            }
            let n = (v.len() - 1).min(13);
            fixed::put(&mut hb, 0, fixed::at(v, ..n));
            hb[n] = b'v';
            hb[n + 1] = b'h';
            fixed::at(&hb, ..n + 2)
        } else {
            v
        };
        // A margin or padding that is a percentage (of the containing
        // block's width) or `inherit` (the parent's computed one), as px
        // where known when the document compiles (`mp_value`).
        let mut qb = [0u8; 96];
        #[allow(
            clippy::manual_contains,
            reason = "slice::contains links memchr, which a module cannot: a percentage in a margin"
        )]
        let in_pct = v.iter().any(|&c| c == b'%');
        let v: &[u8] = if words(b"margin margin-top margin-right margin-bottom margin-left padding padding-top padding-right padding-bottom padding-left", p) && (in_pct || v.eq_ignore_ascii_case(b"inherit"))
        {
            match self.mp_value(e, p, v, &mut qb) {
                Ok(n) => fixed::at(&qb, ..n),
                Err(why) => {
                    self.error_span(d.pos, why, d.prop, b"");
                    return;
                }
            }
        } else {
            v
        };
        let bad = |c: &mut C, msg: &[u8]| {
            if c.ua_el != NO {
                let pos = c.els[c.ua_el as usize].pos;
                c.error_span(
                    pos,
                    msg!(b"a default (user agent) style Prism cannot honour; set it: "),
                    d.prop,
                    b"",
                );
            } else {
                c.error_span(d.pos, msg, d.prop, b"")
            }
        };
        if kind == K_RUN {
            let edge = p.starts_with(b"margin")
                || p.starts_with(b"padding")
                || (p.starts_with(b"border") && !p.ends_with(b"radius"));
            // An inline box's edges are space on its line at its start and
            // end, and paint above and below its text (CSS 2.1 §10.8.1):
            // its margins may not take space away (be negative) or be
            // `auto`. Rounded corners are not drawn on a fragment.
            if edge && p.starts_with(b"margin") {
                let ok = v
                    .split(|&c| c == b' ')
                    .filter(|t| !t.is_empty())
                    .all(|t| !t.starts_with(b"-") && t != b"auto");
                if !ok {
                    bad(
                        self,
                        msg!(b"an inline element's margins are not negative or `auto`: "),
                    );
                    return;
                }
            }
            if p.starts_with(b"border") && p.ends_with(b"radius") {
                let zero = v
                    .split(|&c| c == b' ')
                    .filter(|t| !t.is_empty())
                    .all(|t| matches!(as_word(t), "0" | "0px"));
                if !zero {
                    bad(self, msg!(b"an inline element's corners are not rounded: "));
                }
                return;
            }
            if p == b"display" && v != b"inline" {
                bad(
                    self,
                    msg!(b"inside a line of text, an element is `display: inline`: "),
                );
                return;
            }
            if matches!(
                as_word(p),
                "overflow" | "overflow-x" | "overflow-y" | "z-index" | "text-overflow"
            ) {
                // No effect on an inline box, or refused by position.
                return;
            }
        }
        match as_word(p) {
            // Its marker is made apart (`marker.rs`).
            "display" if v == b"list-item" => {}
            // Bidi (UAX #9, CSS Writing Modes 3 §2): Prism lays out a
            // right-to-left paragraph of text alone (`levels.rs`,
            // `inline.rs` `take_levels`) and a right-to-left block
            // (`block.rs`: its children's over-constrained margins and
            // static positions); flex, grid and table containers and
            // inline boxes are left to right only.
            "direction" => match as_word(v) {
                // Taken whole when the element's rows are built
                // (`text_rtl`, `st_rtl`), where the kinds whose items
                // Prism does not mirror are refused; a paragraph with
                // inline elements is refused by its text (`check_text`).
                "ltr" | "rtl" if row.cond.is_none() => {}
                // Under a condition: a row switching it (`flip.rs`).
                "ltr" | "rtl" => {
                    self.dir_decl(e, v == b"rtl", row);
                }
                _ => bad(self, msg!(b"`direction` is `ltr` or `rtl`: ")),
            },
            // An embedding or isolate on a block changes no level its
            // text takes; on an inline element each value stands for the
            // controls its paragraph's levels are resolved with
            // (`levels.rs`, `para_levels`), under no condition.
            "unicode-bidi" => match as_word(v) {
                "normal" => {}
                "isolate" | "embed" if kind != K_RUN => {}
                "isolate" | "embed" | "bidi-override" | "isolate-override" | "plaintext"
                    if kind == K_RUN && row.cond.is_none() => {}
                _ => bad(
                    self,
                    msg!(b"`unicode-bidi` is `normal`, `isolate` or `embed` on a block, and any value under no condition on an inline element: Prism overrides no block's text: "),
                ),
            },
            "text-align" => match text_align(v, self.els[e as usize].st_rtl) {
                Some(t) => {
                    row.mask |= M_TEXT;
                    row.text |= TX_ALIGN;
                    row.text_align = row.text_align & TAL_MASK | t;
                }
                None => bad(
                    self,
                    msg!(b"`text-align` is start, end, left, right, center or justify: "),
                ),
            },
            // Its last line's and those a forced break ends (`inline.rs`
            // `align`).
            "text-align-last" => match text_align_last(v, self.els[e as usize].st_rtl) {
                Some(t) => last_row(row, t),
                // As before it was admitted (the catalog is full).
                _ => bad(self, msg!(b"this property is not admitted: ")),
            },
            // Read by the markers it reaches (`marker.rs`).
            "list-style" | "list-style-type" | "list-style-position" | "list-style-image" => {}
            "display" => {
                if v == b"none" {
                    // Only where it is the cascaded value (`flip.rs`): its
                    // own row, or a row of its own under that condition.
                    let own = row.cond.map_or(Cond::True, Cond::Expr);
                    let c = self.none_cond(e, d, own);
                    // A `body` not rendered gives the canvas nothing (CSS
                    // Backgrounds 3 §2.11.2).
                    if root && c == Cond::True {
                        self.body_none = true;
                    }
                    if c == own {
                        row.mask |= M_DISPLAY;
                        row.flags |= RF_NONE;
                    } else if let Cond::Expr(x) = c {
                        let mut none = ROW0;
                        none.cond = Some(x);
                        none.mask = M_DISPLAY;
                        none.flags = RF_NONE;
                        self.push_row(none, d.pos);
                    }
                } else if row.cond.is_some()
                    && matches!(kind, K_ROW | K_COLUMN)
                    && !self.own_display_is(e, d.val)
                {
                    // A flex row whose children stack as a column would,
                    // or a block laid out as that column (`flip.rs`,
                    // checked by `layout_of`): its axis turns.
                    row.mask |= M_FLOW;
                    row.flow[0] = (self.els[e as usize].st_flow & !FLOW_FLEX)
                        | FLOW_AXIS
                        | if kind == K_ROW { FLOW_COLUMN } else { 0 };
                } else if kind == K_BOX && row.cond.is_none() && matches!(as_word(v), "flex" | "-webkit-flex" | "grid") {
                    // An empty flex or grid container (a box) makes a
                    // formatting context of its own, as `flow-root` does:
                    // it keeps off its parent's floats (CSS Flexbox §3,
                    // Grid §3).
                    row.mask |= M_CONTAIN;
                    row.flags |= RF_CONTAIN;
                    self.els[e as usize].flow_root = true;
                } else if v == b"flow-root" {
                    // A block making a formatting context of its own (CSS
                    // Display 3 §2): its flow holds its floats, and its
                    // box keeps off its parent's (`block.rs`). The session
                    // reads `contain` on a box that is no image so.
                    if self.els[e as usize].kind != K_IMAGE {
                        row.mask |= M_CONTAIN;
                        row.flags |= RF_CONTAIN;
                        self.els[e as usize].flow_root = true;
                    }
                } else if matches!(as_word(v), "inline-flex" | "-webkit-inline-flex" | "inline-grid") {
                    // Blockified (CSS Display 3 §2.7): a flex or grid item,
                    // or out of flow; there an inline-level flex or grid
                    // container is a block-level one.
                    let item = matches!(pkind, K_ROW | K_COLUMN | K_GRID | K_STACK);
                    let floated = pkind == K_BLOCK
                        && matches!(self.own_value(e, b"float").map(as_word), Some("left" | "right"));
                    // On a line, an inline-level flex container is an
                    // atomic inline.
                    let flex = atom && v != b"inline-grid";
                    if !(item || abs || floated || flex) {
                        bad(
                            self,
                            msg!(b"an inline-level grid container is laid out only where it is blockified (a flex or grid item, floated or absolutely positioned): "),
                        );
                    } else if !(item || abs || floated)
                        && self.els[e as usize].st_flow & FLOW_WRAP_REVERSE != 0
                        && !self.baseline_items(e)
                    {
                        // On its line by its first baseline: with no
                        // `baseline` item, the reference browser's first item's on its
                        // cross-start line, Prism's on its first line.
                        bad(
                            self,
                            msg!(b"a `wrap-reverse` flex container aligned by its baseline (Prism takes its first line's): "),
                        );
                    }
                } else if v == b"contents" && root {
                    bad(
                        self,
                        msg!(b"`body` generates a box in Prism (the root of its layout): "),
                    );
                } else if v.starts_with(b"table") || v == b"inline-table" {
                    if !self.table_display(e, kind) {
                        bad(
                            self,
                            msg!(b"table display types are not laid out (Prism lays out tables from their elements): "),
                        );
                    } else if kind == K_BLOCK && row.cond.is_none() && self.els[e as usize].flow_root {
                        // A captioned table's wrapper box (`ctable.rs`).
                        row.mask |= M_CONTAIN;
                        row.flags |= RF_CONTAIN;
                    }
                } else if !words(b"flex -webkit-flex grid block inline inline-block contents", v) {
                    if matches!(as_word(v), "-webkit-box" | "-webkit-inline-box") {
                        // The reference browser's legacy flex box, or with
                        // `-webkit-box-orient: vertical` and a
                        // `-webkit-line-clamp` a flow root it clamps.
                        bad(self, msg!(b"`display: -webkit-box` (a legacy flex box, or a box `-webkit-line-clamp` clamps) is not laid out: "));
                    } else {
                        bad(self, msg!(b"this display is not admitted: "));
                    }
                }
            }
            "flex-direction" | "flex-wrap" | "flex-flow" => {
                let f = self.els[e as usize].st_flow;
                // Lines break at a definite height, or else at
                // `max-height` (CSS flexbox 9.3 step 5), which Prism does
                // not do.
                let capped = kind == K_COLUMN
                    && f & (FLOW_WRAP | FLOW_WRAP_REVERSE) != 0
                    && self.own_value(e, b"max-height").is_some_and(|v| v != b"none")
                    && self.own_value(e, b"height").is_none();
                if capped {
                    bad(self, msg!(b"a wrapping column's `max-height` is not laid out: "));
                } else if matches!(kind, K_ROW | K_COLUMN) {
                    row.mask |= M_FLOW;
                    // Its wrapping and axis where a condition may change
                    // them (`flip.rs`).
                    match self.flow_row(e, f, p, fixed::at(&vb, ..vn), row.cond.is_some()) {
                        Ok(w) => row.flow[0] = w,
                        Err(why) => bad(self, why),
                    }
                } else if kind == K_TEXT && f & FLOW_REVERSE != 0 {
                    bad(self, msg!(b"reversed text alone is not laid out: "));
                }
            }
            "justify-content" | "align-content" => {
                let jc = (*fixed::at(p, 0)) == b'j';
                let f = self.els[e as usize].st_flow;
                // `start`, `end`, `left` and `right` are physical (in
                // horizontal left-to-right text); the rest follow the flow
                // (CSS Box Alignment 3 §5.1, Flexbox §8.2).
                let flip = f & if jc { FLOW_REVERSE } else { FLOW_WRAP_REVERSE } != 0;
                let (s, en) = if flip { (JC_END, JC_START) } else { (JC_START, JC_END) };
                let across = kind == K_COLUMN;
                let val = match flex_word(v) {
                    0 | 1 if jc => JC_START,
                    0 | 1 => JC_STRETCH,
                    2 => JC_START,
                    3 => JC_END,
                    4 => s,
                    5 => en,
                    6 if jc => s,
                    7 if jc && across => s,
                    7 if jc => en,
                    k @ 8..=11 => k as u8 - 6,
                    _ => {
                        bad(self, msg!(b"unknown, `safe` or baseline alignment: "));
                        return;
                    }
                };
                if matches!(kind, K_ROW | K_COLUMN) {
                    row.mask |= M_FLOW;
                    row.flow[2 - jc as usize] = val;
                } else if kind != K_BOX
                    && val != if jc { JC_START } else { JC_STRETCH }
                    && !(jc && kind == K_BLOCK)
                    && (jc || f & (FLOW_WRAP | FLOW_WRAP_REVERSE) != 0 || f == 0)
                {
                    bad(self, msg!(b"content alignment needs element flex items: "));
                }
            }
            "position" if row.cond.is_some() => {
                // Checked by `position_cond`.
                row.mask |= M_POS;
                row.st.pos |= POS_SET | if matches!(as_word(v), "relative" | "fixed") { POS_ALT } else { 0 };
            }
            "grid-template-columns" | "grid-auto-rows" | "position" => {}
            "top" | "right" | "bottom" | "left" => {
                // Valid and of no effect on a box that is not positioned
                // (under any condition).
                if position == P_STATIC && !self.els[e as usize].st_pos_cond {
                    return;
                }
                let sz = match len_fx(v) {
                    Some(fx) => Some(Sz::px(fx)),
                    None => size_value(v),
                };
                let Some(sz) = sz else {
                    bad(
                        self,
                        msg!(b"an offset is px (may be negative), a percentage or `auto`: "),
                    );
                    return;
                };
                let side = side_of(p);
                row.mask |= M_POS;
                row.st.pos |= 1 << side;
                row.st.offset[side] = sz;
            }
            "float" => {
                let f = match as_word(v) {
                    "none" => FL_NONE,
                    "left" => FL_LEFT,
                    "right" => FL_RIGHT,
                    _ => {
                        bad(self, msg!(b"`float` is `left`, `right` or `none`: "));
                        return;
                    }
                };
                // In a line of text CSS floats it out of the line, which
                // Prism does not do.
                if matches!(pkind, K_TEXT | K_RUN) && f != FL_NONE && !abs {
                    bad(
                        self,
                        msg!(b"only a block-level element floats in Prism (give it `display: block`): "),
                    );
                    return;
                }
                // Only in a block (CSS ignores it on a flex or grid item,
                // and on an absolutely positioned box).
                if pkind != K_BLOCK || abs {
                    return;
                }
                row.mask |= M_FLOAT;
                row.st.float_clear = (row.st.float_clear & !(3 | FC_FLOAT)) | f | FC_FLOAT;
                self.els[e as usize].any_float |= f;
            }
            "clear" => {
                let c = match as_word(v) {
                    "none" => 0,
                    "left" => CL_LEFT,
                    "right" => CL_RIGHT,
                    "both" => CL_LEFT | CL_RIGHT,
                    _ => {
                        bad(self, msg!(b"`clear` is `left`, `right`, `both` or `none`: "));
                        return;
                    }
                };
                if pkind != K_BLOCK || abs {
                    return;
                }
                row.mask |= M_FLOAT;
                row.st.float_clear = (row.st.float_clear & !(12 | FC_CLEAR)) | c << 2 | FC_CLEAR;
                if row.cond.is_none() {
                    self.els[e as usize].st_clear = c;
                }
            }
            "z-index" => {
                // It stacks a positioned box, and a flex or grid item even
                // if static; elsewhere it does nothing.
                if position == P_STATIC
                    && !self.els[e as usize].st_pos_cond
                    && !matches!(pkind, K_ROW | K_COLUMN | K_GRID | K_STACK)
                {
                    return;
                }
                let z = if v == b"auto" { Some(0) } else { int(v) };
                match z {
                    Some(z) => {
                        row.mask |= M_POS;
                        row.st.pos |= POS_Z;
                        row.st.z = z;
                    }
                    None => bad(self, msg!(b"`z-index` is a whole number or `auto`: ")),
                }
            }
            "grid-area" | "grid-row" | "grid-column" => {
                if pkind != K_STACK || !matches!(as_word(v), "1 / 1" | "1/1" | "1") {
                    bad(
                        self,
                        msg!(b"only `grid-area: 1 / 1` (children sharing one cell) is admitted: "),
                    );
                } else if row.cond.is_none() {
                    self.els[e as usize].st_cell11 = true;
                }
            }
            "width" | "height" => {
                if pkind == K_STACK && v == b"100%" {
                    return;
                }
                if !(row_parent || col_parent) {
                    bad(
                        self,
                        msg!(b"a size is admitted on a flex item (or `100%` in a stack): "),
                    );
                    return;
                }
                let along = (p == b"width") == row_parent;
                let sz = match self.keyword_size(e, p, v, (pkind, abs, atom), row.cond.is_some(), 0) {
                    Ok(z) => z.or_else(|| size_value(v)),
                    Err(why) => {
                        bad(self, why);
                        return;
                    }
                };
                let Some(sz) = sz else {
                    bad(self, msg!(b"a size is px, a percentage or `auto`: "));
                    return;
                };
                // But an inline `<svg>`'s percentage width (CSS Images 3
                // §5.2: its height then from its ratio).
                let fluid = atom
                    && sz.kind == SZ_PCT
                    && p == b"width"
                    && row.cond.is_none()
                    && self.els[e as usize].pic != NO
                    && (self.tag_is(e, b"svg") || self.pics[self.els[e as usize].pic as usize].raster);
                // A percentage height of its containing block's
                // (`pct_height.rs`).
                let in_block = pkind == K_BLOCK && !abs;
                let sz = if (atom || in_block) && sz.kind == SZ_PCT && p == b"height" {
                    match self.pct_height(e, sz) {
                        Ok(z) if in_block && z.kind == SZ_AUTO && sz.v > 0 && !self.holds_content(e) && self.margins_meet(e) => {
                            bad(self, msg!(b"an empty block whose percentage height behaves as `auto`: the browser collapses no margins through it, as CSS 2 does: "));
                            return;
                        }
                        Ok(z) => z,
                        Err(why) => {
                            bad(self, why);
                            return;
                        }
                    }
                } else {
                    sz
                };
                if atom && sz.kind == SZ_PCT && !fluid {
                    bad(self, msg!(b"an atomic inline's width is px or `auto` in Prism (an inline `<svg>`'s may be a percentage): "));
                    return;
                }
                if p == b"width" && row.cond.is_none() {
                    self.els[e as usize].st_width = !matches!(sz.kind, SZ_AUTO | SZ_CONTENT);
                }
                if self.els[e as usize].pic != NO {
                    // A picture is drawn at the size it will have.
                    let el = &mut self.els[e as usize];
                    let fixed = if sz.kind == SZ_PX { Some(sz.v) } else { None };
                    if fluid {
                        el.pic_fluid = true;
                        el.pic_w = None;
                    } else if row.cond.is_some() || (sz.kind != SZ_PX && sz.kind != SZ_AUTO) {
                        el.pic_cond = true;
                    } else if p == b"width" {
                        el.pic_w = fixed;
                    } else {
                        el.pic_h = fixed;
                    }
                }
                if along {
                    row.mask |= M_MAIN;
                    row.flex |= FLEX_SIZE;
                    row.size = sz;
                } else {
                    row.mask |= M_LIMITS;
                    row.limits |= LIM_CROSS;
                    row.cross = sz;
                }
            }
            "min-width" | "min-height" | "max-width" | "max-height" => {
                let min = p.starts_with(b"min");
                let neutral = if min {
                    matches!(as_word(v), "0" | "auto")
                } else {
                    v == b"none"
                };
                if !(row_parent || col_parent) {
                    if !neutral {
                        bad(self, msg!(b"limits are admitted on a flex item: "));
                    }
                    return;
                }
                let slot = if min { 2 } else { 4 };
                let sz = match self.keyword_size(e, p, v, (pkind, abs, atom), row.cond.is_some(), slot) {
                    Ok(Some(z)) => Some(z),
                    Ok(None) if v == b"none" && !min => Some(Sz::AUTO),
                    Ok(None) => size_value(v),
                    Err(why) => {
                        bad(self, why);
                        return;
                    }
                };
                let Some(sz) = sz else {
                    bad(self, msg!(b"a limit is px, a percentage, `auto` or `none`: "));
                    return;
                };
                // A percentage height limit of its containing block's
                // (`pct_height.rs`).
                let in_block = pkind == K_BLOCK && !abs;
                if in_block && kind == K_IMAGE && sz.kind == SZ_PCT && p.ends_with(b"height") {
                    bad(self, msg!(b"a block-level image's percentage height limit would bend its ratio, which Prism does not do: "));
                    return;
                }
                let sz = if (atom || in_block) && kind != K_IMAGE && sz.kind == SZ_PCT && p.ends_with(b"height") {
                    match self.pct_height(e, sz) {
                        Ok(z) if in_block && min && z.kind == SZ_AUTO && sz.v > 0 && !self.holds_content(e) && self.margins_meet(e) => {
                            bad(self, msg!(b"an empty block whose percentage height behaves as `auto`: the browser collapses no margins through it, as CSS 2 does: "));
                            return;
                        }
                        Ok(z) => z,
                        Err(why) => {
                            bad(self, why);
                            return;
                        }
                    }
                } else {
                    sz
                };
                // An inline image's limits would bend its ratio (CSS 2
                // §10.4's table), which Prism does not do.
                if atom && (sz.kind == SZ_PCT || (kind == K_IMAGE && !neutral)) {
                    bad(self, msg!(b"an atomic inline's limits are px (none on an image) in Prism: "));
                    return;
                }
                let along = p.ends_with(b"width") == row_parent;
                row.mask |= M_LIMITS;
                let (bit, slot) = match (min, along) {
                    (true, true) => (LIM_MIN_MAIN, &mut row.st.min_main),
                    (false, true) => (LIM_MAX_MAIN, &mut row.st.max_main),
                    (true, false) => (LIM_MIN_CROSS, &mut row.st.min_cross),
                    (false, false) => (LIM_MAX_CROSS, &mut row.st.max_cross),
                };
                *slot = sz;
                row.st.limits |= bit;
            }
            "flex" | "flex-grow" | "flex-shrink" | "flex-basis" => {
                // On anything but a flex item these are valid and do
                // nothing, as in CSS.
                if !(row_parent || col_parent) {
                    return;
                }
                let ok = match as_word(p) {
                    "flex" => flex_shorthand(v, row),
                    "flex-grow" | "flex-shrink" => match int(v) {
                        Some(n) if (0..=0xFFFF).contains(&n) => {
                            if p == b"flex-grow" {
                                row.flex |= FLEX_GROW;
                                row.grow = n as u16;
                            } else {
                                row.flex |= FLEX_SHRINK;
                                row.shrink = n as u16;
                            }
                            true
                        }
                        _ => false,
                    },
                    _ => match basis_value(v) {
                        Some(sz) => {
                            row.flex |= FLEX_BASIS;
                            row.basis = sz;
                            true
                        }
                        None => false,
                    },
                };
                if ok {
                    row.mask |= M_MAIN;
                } else {
                    bad(
                        self,
                        msg!(b"flex factors are whole numbers, a basis px, a percentage, `auto` or `content`: "),
                    );
                }
            }
            "aspect-ratio" => {
                // A grid cell's column child of ratio 1 (below); else the
                // ratio sizes the box (`aspect.rs`, after its rows).
                let cell = pkind == K_COLUMN && {
                    let up = self.layout_parent(self.layout_parent(e));
                    up != NO && self.els[up as usize].kind == K_GRID
                };
                if !cell || row.cond.is_some() || !matches!(as_word(v), "1" | "1 / 1" | "1/1") || atom {
                    return;
                }
                // The column's free space, which the cell's height leaves
                // exactly square (`cell_extra`).
                row.mask |= M_MAIN;
                row.flex |= FLEX_GROW | FLEX_BASIS;
                row.grow = 1;
                row.basis = Sz::px(0);
                self.els[e as usize].st_aspect = true;
            }
            // Of no effect on an inline-level box (`vertical-align` aligns
            // it).
            "align-self" if atom || kind == K_RUN => {}
            "align-self" if v == b"auto" => {}
            "align-self" => match self.item_align(e, v) {
                Ok(Some(a)) => {
                    row.mask |= M_ALIGN;
                    row.align = a;
                }
                Ok(None) => bad(self, msg!(b"unknown alignment for ")),
                Err(why) => bad(self, why),
            },
            "align-items" => {
                if align(v, false).is_none() {
                    bad(self, msg!(b"unknown alignment for "));
                }
            }
            // Viewport units resolved by the session (`vp_edge`): not on
            // pages, whose viewport the reference browser takes otherwise.
            "padding" | "margin" => match sides(v, p == b"margin", self.vp_edges()) {
                Some(e) => {
                    let to = if p == b"padding" {
                        row.mask |= M_PAD;
                        &mut row.st.pad
                    } else {
                        row.mask |= M_MARGIN;
                        &mut row.st.margin
                    };
                    to.set = 15;
                    to.v = e;
                }
                None => bad(
                    self,
                    msg!(b"one to four px values (margins may be negative or `auto`): "),
                ),
            },
            _ if words(
                b"padding-top padding-right padding-bottom padding-left margin-top margin-right margin-bottom margin-left",
                p,
            ) => {
                let pad = p.starts_with(b"padding");
                let side = side_of(p);
                let val = if pad {
                    px_fx(v)
                } else if v == b"auto" {
                    Some(MARGIN_AUTO)
                } else {
                    len_fx(v)
                }
                .or_else(|| edge_vp(v, !pad, self.vp_edges()));
                match val {
                    Some(fx) => {
                        let to = if pad {
                            row.mask |= M_PAD;
                            &mut row.st.pad
                        } else {
                            row.mask |= M_MARGIN;
                            &mut row.st.margin
                        };
                        to.set |= 1 << side;
                        to.v[side] = fx;
                    }
                    None => bad(self, msg!(b"a px value (margins may be negative or `auto`): ")),
                }
            }
            "border-radius" => match sides(v, false, false) {
                Some(e) => {
                    row.mask |= M_RADIUS;
                    row.st.radius = Sided { set: 15, v: e };
                }
                None => bad(self, msg!(b"one to four px radii (circular corners): ")),
            },
            "border-top-left-radius"
            | "border-top-right-radius"
            | "border-bottom-right-radius"
            | "border-bottom-left-radius" => match px_fx(v) {
                Some(fx) => {
                    let corner = match as_word(p) {
                        "border-top-left-radius" => 0,
                        "border-top-right-radius" => 1,
                        "border-bottom-right-radius" => 2,
                        _ => 3,
                    };
                    row.mask |= M_RADIUS;
                    row.st.radius.set |= 1 << corner;
                    row.st.radius.v[corner] = fx;
                }
                None => bad(self, msg!(b"a px radius (circular corners): ")),
            },
            "border-spacing" => {
                if kind != K_TABLE {
                    return;
                }
                let mut vals = v.split(|&c| c == b' ').filter(|t| !t.is_empty());
                let (a, b) = (vals.next(), vals.next());
                match (a.and_then(px_fx), b.map(px_fx)) {
                    (Some(x), None) => {
                        row.mask |= M_GAP;
                        row.gap = x;
                    }
                    (Some(x), Some(Some(y))) if x == y => {
                        row.mask |= M_GAP;
                        row.gap = x;
                    }
                    _ => bad(
                        self,
                        msg!(b"`border-spacing` is one px value here (the same across and down): "),
                    ),
                }
            }
            // Read where a caption is placed (`ctable.rs`, `captioned`).
            "caption-side" => {
                if !matches!(as_word(v), "top" | "bottom" | "inherit") {
                    bad(self, msg!(b"`caption-side` is `top` or `bottom`: "));
                }
            }
            // The reference browser lays a table of `width: auto` out automatically.
            "table-layout" => {
                if kind == K_TABLE && v == b"fixed" && !self.fixed_ok(e, row.cond.is_some()) {
                    bad(self, msg!(b"`table-layout: fixed` on a table with a width is laid out only where each row holds at most one cell, all empty: "));
                }
            }
            "border-collapse" => {
                if v != b"separate" {
                    bad(
                        self,
                        msg!(b"collapsed table borders are not drawn by Prism yet: "),
                    );
                }
            }
            "vertical-align" if matches!(kind, K_TGROUP | K_TROW) || self.cell(e) => {
                let a = match as_word(v) {
                    "top" => VA_TOP,
                    "middle" => VA_MIDDLE,
                    "bottom" => VA_BOTTOM,
                    // Initial on a CSS cell; an HTML one's is its row's.
                    "baseline" if !matches!(as_word(self.bytes(self.els[e as usize].tag)), "td" | "th" | "tr" | "tbody" | "thead" | "tfoot") || self.xml_tables => VA_BASE,
                    _ => {
                        bad(self, msg!(b"a table cell's `vertical-align` is `top`, `middle` or `bottom` in Prism: "));
                        return;
                    }
                };
                if row.cond.is_some() {
                    bad(
                        self,
                        msg!(b"a table cell's `vertical-align` cannot change under a condition: "),
                    );
                    return;
                }
                self.els[e as usize].st_valign = a;
            }
            // An atomic inline, or an inline element holding only text, on
            // its line's baseline, or at the line's top or bottom (CSS 2
            // §10.8.1): the session reads it as the alignment it has no
            // other use for there.
            "vertical-align"
                if (atom || kind == K_RUN && self.els[e as usize].elems == 0)
                    && (matches!(as_word(v), "top" | "bottom" | "baseline" | "initial") || zero_len(v)) =>
            {
                row.mask |= M_ALIGN;
                row.align = match as_word(v) {
                    "top" => ALIGN_START,
                    "bottom" => ALIGN_END,
                    _ => ALIGN_STRETCH,
                };
            }
            // A length raises it off the baseline; a percentage is of its
            // own `line-height` (CSS 2 §10.8.1). The session lifts it by
            // `Ext::raise`.
            "vertical-align"
                if (atom || kind == K_RUN && self.els[e as usize].elems == 0)
                    && self.raise_of(e, v).is_some() =>
            {
                row.mask |= M_ALIGN | M_RAISE;
                row.align = ALIGN_CENTER;
                row.raise = self.raise_of(e, v).unwrap_or(0);
            }
            // The baseline, where Prism sets every inline-level box (CSS
            // Inline 3 §4.2); on a box that is not inline-level (a block, a
            // flex or grid item) it does nothing.
            "vertical-align"
                if matches!(as_word(v), "baseline" | "initial") || zero_len(v) || !(kind == K_RUN || atom) => {}
            // No effect on a block container (CSS Box Alignment 3 §8.1).
            "gap" if kind == K_BLOCK => {}
            "gap" => match px_fx(v) {
                Some(fx) => {
                    row.mask |= M_GAP;
                    row.gap = fx;
                }
                None => bad(self, msg!(b"`gap` is one px value: ")),
            },
            "background-image" => {
                self.background_image(e, root, v, row, d);
            }
            // The shorthand: a colour, an image (`none` or a gradient), or
            // both, in either order; its other parts are their initial
            // values, which are what Prism draws.
            "background" if color(v).is_none() => {
                let mut i = 0;
                let (a, b) = (word(v, &mut i), word(v, &mut i));
                let more = word(v, &mut i).is_some();
                let (img, c) = match (a, b) {
                    (Some(a), Some(b)) if !more && color(a).is_some() => (b, color(a)),
                    (Some(a), Some(b)) if !more => (a, color(b)),
                    (Some(a), None) => (a, Some([0; 4])),
                    _ => (v, None),
                };
                match c {
                    Some(c) if self.background_image(e, root, img, row, d) => {
                        row.mask |= M_BG;
                        row.bg = c;
                    }
                    Some(_) => {}
                    None => bad(
                        self,
                        msg!(b"a background is a colour and an image (`none` or a gradient) in Prism, its other parts their initial values: "),
                    ),
                }
            }
            "background" | "background-color" => match color(v).or_else(|| {
                // `currentColor` (the icon pattern under a `mask`): the
                // element's `color`, which must not change; and the
                // CSS-wide keywords.
                (p == b"background-color")
                    .then(|| self.bg_keyword(e, v))
                    .flatten()
            }) {
                Some(c) => {
                    // The shorthand sets `background-image` to `none` too:
                    // written where a gradient may be cascaded over.
                    if p == b"background" && self.uses_gradients() {
                        row.mask |= M_GRADIENT;
                        row.grad_n = 0;
                    }
                    if root && self.ua_el == NO {
                        if row.cond.is_none() {
                            self.body_bg = Some(c);
                        } else {
                            self.body_bg_cond = true;
                        }
                    }
                    row.mask |= M_BG;
                    row.bg = c;
                }
                None => bad(
                    self,
                    msg!(b"a colour is resolved to 8-bit sRGB as the browser draws it where that is certain when the document compiles (no `none` outside sRGB, `hsl()` and `hwb()`, at most two colours mixed, no result on a rounding edge): "),
                ),
            },
            "color" => match self.fg_at(self.orig(e), v) {
                Some(c) => {
                    row.mask |= M_FG;
                    row.fg = c;
                }
                None => bad(
                    self,
                    msg!(b"a colour is resolved to 8-bit sRGB as the browser draws it where that is certain when the document compiles (no `none` outside sRGB, `hsl()` and `hwb()`, at most two colours mixed, no result on a rounding edge): "),
                ),
            },
            // Right to left, the origin is at the right (`layout.rs`,
            // `scroll_ends`).
            // A static fact (`layout_of`), applied whole by each
            // unconditional declaration of it.
            "overflow" | "overflow-x" | "overflow-y" | "overflow-inline" | "overflow-block" => {
                if self.els[e as usize].st_rtl
                    && v.split(|&c| c == b' ').any(|w| w == b"auto" || w == b"scroll")
                    && !self.takes(
                        d.pos,
                        profile::CAP_BIDI_LAYOUT,
                        msg!(b"it does not scroll a container whose `direction` is `rtl` (its scroll origin is at the right)"),
                    )
                {
                    return;
                }
                if row.cond.is_none() {
                    self.overflow_row(e, d.pos, row);
                }
            }
            _ if words(
                b"overscroll-behavior overscroll-behavior-x overscroll-behavior-y overscroll-behavior-inline overscroll-behavior-block scrollbar-width",
                p,
            ) => {}
            // A static fact too (`scrolling`).
            "scroll-snap-type" => {}
            _ if words(
                b"scroll-snap-align scroll-snap-stop scroll-padding scroll-margin scroll-padding-top scroll-padding-right scroll-padding-bottom scroll-padding-left scroll-margin-top scroll-margin-right scroll-margin-bottom scroll-margin-left",
                p,
            ) => {
                let ok = snap_row(p, v, row);
                if ok && p == b"scroll-snap-align" && row.snap_align != SNAP_NONE {
                    self.snap_align.get_or_insert(d.pos);
                }
                if !ok {
                    bad(
                        self,
                        msg!(b"`scroll-snap-align` is one or two of `none`, `start`, `end` and `center`, `scroll-snap-stop` `normal` or `always`, `scroll-padding` px or `auto` and `scroll-margin` px, one to four: "),
                    );
                }
            }
            // How a scroll container moves when the model sets its offset
            // (`snap.rs`), and whether it or a box in it anchors
            // (CSS Scroll Anchoring 1). Without `snap` a session binds no
            // offsets and anchors nothing, as it does with no declaration:
            // the document needs nothing for either.
            "scroll-behavior" | "overflow-anchor"
                if self.profile.has(profile::CAP_SNAP) && snap_row(p, v, row) => {}
            "overflow-anchor" if !self.profile.has(profile::CAP_SNAP) && matches!(as_word(v), "auto" | "none") => {}
            "overflow-anchor" => bad(self, msg!(b"`overflow-anchor` is `auto` or `none`: ")),
            // Prism's scrollbars are overlay scrollbars, which take no
            // space, so a gutter is never reserved (CSS Overflow 4 §6.1).
            "scrollbar-gutter" | "scroll-behavior" | "scrollbar-color" | "overflow-clip-margin" => {
                if !matches!(
                    (as_word(p), as_word(v)),
                    ("scrollbar-gutter", "auto" | "stable" | "stable both-edges")
                        | ("scroll-behavior", "auto" | "smooth")
                        | ("scrollbar-color", "auto")
                        | ("overflow-clip-margin", "0" | "0px")
                ) {
                    bad(
                        self,
                        msg!(b"Prism takes `scrollbar-gutter` and `scroll-behavior` as written, `scrollbar-color: auto` and `overflow-clip-margin: 0`: "),
                    );
                }
            }
            // Of no effect but on an image (a replaced element); on a block
            // `contain` is `flow-root`.
            "object-fit" if self.els[e as usize].kind != K_IMAGE => {}
            "object-fit" => match as_word(v) {
                "contain" => {
                    if self.attr(e, b"data-width").is_none()
                        || self.attr(e, b"data-height").is_none()
                    {
                        bad(
                            self,
                            msg!(b"`object-fit: contain` takes the natural size from `data-width` and `data-height`: "),
                        );
                        return;
                    }
                    row.mask |= M_CONTAIN;
                    row.flags |= RF_CONTAIN;
                }
                "fill" => row.mask |= M_CONTAIN,
                _ => bad(self, msg!(b"`object-fit` is `contain` or `fill`: ")),
            },
            "image-rendering" => match as_word(v) {
                "pixelated" | "crisp-edges" => {
                    row.mask |= M_PIXELATED;
                    row.flags |= RF_PIXELATED;
                }
                "auto" => row.mask |= M_PIXELATED,
                _ => bad(self, msg!(b"unknown value for ")),
            },
            // What the one built-in font and single-line text already are.
            _ if ws_property(p) => {
                match white_space(p, v) {
                    Some(w) => {
                        let ws = ws_onto(self.eff_ws(e), w);
                        if row.cond.is_none() {
                            self.els[e as usize].st_ws = ws;
                        }
                        if ws == WS_BREAK_SPACES | WS_NOWRAP {
                            // The reference browser still breaks after its spaces.
                            bad(self, msg!(b"`break-spaces` with `nowrap` is not laid out as the browser does it: "));
                        }
                        ws_row(row, w);
                        if p == b"text-wrap" && v.split(|&b| is_space(b)).any(|t| wrap_style(t) == Some(false)) {
                            bad(self, msg!(b"`text-wrap-style: balance` is not laid out yet: "));
                        }
                    }
                    None => bad(
                        self,
                        msg!(b"`white-space` is normal, pre, pre-wrap, pre-line or its longhands' values (`collapse`, `preserve`, `preserve-breaks`, `preserve-spaces`, `break-spaces`; `wrap`, `nowrap`): "),
                    ),
                }
            }
            "text-wrap-style" => match wrap_style(v) {
                Some(true) => {}
                Some(false) => bad(self, msg!(b"`text-wrap-style: balance` is not laid out yet: ")),
                None => bad(self, msg!(b"`text-wrap-style` is `auto`, `stable` or `balance`: ")),
            },
            "text-overflow" => match as_word(v) {
                // Which atomic inline an ellipsis hides or clips is not
                // The reference browser's in Prism (text-overflow-009).
                "ellipsis" if kind == K_TEXT && self.atom_in(e) => bad(
                    self,
                    msg!(b"an ellipsis on lines holding an atomic inline (an inline block, an image) is not drawn as the browser does: "),
                ),
                "clip" | "ellipsis" => {
                    row.mask |= M_TEXT;
                    row.text |= TX_OVERFLOW;
                    row.ellipsis = (v == b"ellipsis") as u8;
                }
                _ => bad(self, msg!(b"`text-overflow` is clip or ellipsis: ")),
            },
            "outline" if v == b"0" || v == b"none" => {}
            "box-sizing" => match as_word(v) {
                "border-box" | "content-box" => {
                    row.mask |= M_BOX_SIZING;
                    if v == b"border-box" {
                        row.flags |= RF_BORDER_BOX;
                    }
                    if row.cond.is_none() {
                        self.els[e as usize].st_border_box = v == b"border-box";
                    }
                }
                _ => bad(self, msg!(b"`box-sizing` is `content-box` or `border-box`: ")),
            },
            // Line breaking (CSS Text 3 §5, `inline::opportunity`).
            "word-break" | "overflow-wrap" | "word-wrap" | "line-break" | "hyphens" => {
                match line_break(p, v) {
                    Some((val, set)) => {
                        lb_row(row, val, set);
                        if row.cond.is_none() {
                            let el = &mut self.els[e as usize];
                            el.st_lb = el.st_lb & !set | val;
                            el.st_lb_set |= set;
                        }
                    }
                    // `hyphens: auto` needs hyphenation dictionaries.
                    None if v == b"auto" => bad(self, msg!(b"`hyphens: auto` is not laid out: ")),
                    None => bad(self, msg!(b"unknown value for ")),
                }
            }
            // Hit testing (CSS UI 4 §6.2 for HTML: any value but `none` is
            // `auto`); inherited, so a row that sets neither leaves it to
            // the parent (`layout::hit_testable`).
            "pointer-events" => {
                let f = match as_word(v) {
                    "none" => RF_NO_HIT,
                    "auto" | "initial" | "unset" => RF_HIT,
                    "inherit" => 0,
                    _ => {
                        bad(self, msg!(b"`pointer-events` is `auto` or `none` on HTML: "));
                        return;
                    }
                };
                row.mask |= M_POINTER;
                row.flags = row.flags & !(RF_NO_HIT | RF_HIT) | f;
            }
            // `opacity` below 1: the box and what it holds drawn as a
            // group, composited at its alpha (CSS Color 4 §15; a stacking
            // context, `layout.rs`).
            "clip-path" => {
                // A shape and its reference box, either first; or the box
                // alone; or a `<clipPath>` by `url()`.
                let (cb, v) = clip_box(v);
                if cb != 0
                    && !self.takes(
                        d.pos,
                        profile::CAP_GROUPS,
                        msg!(b"a `clip-path` reference box other than the border box"),
                    )
                {
                    return;
                }
                if starts_ci(v, b"url(") && cb == 0 {
                    if kind == K_RUN || root {
                        bad(self, msg!(b"`clip-path` on an inline box or `body` is not drawn by Prism yet: "));
                    } else if !self.draws(vd::OP_CLIP_PATH) {
                        self.consumer_lacks(d.pos, vd::OP_CLIP_PATH, msg!(b"`clip-path: url()` is drawn as CLIP_PATH"));
                    } else {
                        self.clip_url(d, v, row);
                    }
                    return;
                }
                if starts_ci(v, b"polygon(") || starts_ci(v, b"path(") {
                    match clip_shape_path(v) {
                        Ok(_) if kind == K_RUN || root => {
                            bad(self, msg!(b"`clip-path` on an inline box or `body` is not drawn by Prism yet: "));
                        }
                        Ok(_) if !self.draws(vd::OP_CLIP_PATH) => {
                            self.consumer_lacks(d.pos, vd::OP_CLIP_PATH, msg!(b"`clip-path: polygon()` is drawn as CLIP_PATH"));
                        }
                        Ok((_, flags)) => {
                            if let Some(j) = self.clip_poly(v) {
                                row.mask |= M_EFFECT;
                                row.st.fx.set |= EF_CLIP;
                                row.st.fx.clip_kind = CP_PATH | cb;
                                row.st.fx.clip = [Sz::px(j as i32), Sz::px(flags), Sz::AUTO, Sz::AUTO, Sz::AUTO];
                            } else {
                                bad(self, msg!(b"a document cuts more different `clip-path` polygons than Prism holds (16): "));
                            }
                        }
                        Err(msg) => bad(self, msg),
                    }
                    return;
                }
                match clip_shape(v) {
                    Ok((shape, c)) => {
                        if shape != CP_NONE && kind == K_RUN {
                            bad(self, msg!(b"`clip-path` on an inline box is not drawn by Prism yet: "));
                            return;
                        }
                        if root && shape != CP_NONE {
                            bad(self, msg!(b"`clip-path` on `body` would cut the canvas, which Prism does not: "));
                            return;
                        }
                        if shape != CP_NONE && !self.draws(vd::OP_CLIP_RRECT) {
                            self.consumer_lacks(d.pos, vd::OP_CLIP_RRECT, msg!(b"`clip-path` is drawn as CLIP_RRECT"));
                            return;
                        }
                        row.mask |= M_EFFECT;
                        row.st.fx.set |= EF_CLIP;
                        row.st.fx.clip_kind = shape | if shape != CP_NONE { cb } else { 0 };
                        row.st.fx.clip = c;
                    }
                    Err(msg) => bad(self, msg),
                }
            }
            "box-shadow" => match box_shadow(v) {
                Ok((n, mut l, current)) => {
                    if current != 0 {
                        // `currentColor`: the element's `color`, which must
                        // not change under a condition.
                        let Some(c) = self.static_color(e) else {
                            bad(self, msg!(b"a `box-shadow` in `currentColor` whose `color` changes under a condition or is animated is not drawn: "));
                            return;
                        };
                        for (k, h) in l.iter_mut().enumerate() {
                            if current >> k & 1 != 0 {
                                h.color = c;
                            }
                        }
                    }
                    if n != 0 && kind == K_RUN {
                        bad(self, msg!(b"a `box-shadow` on an inline box (sliced across its lines) is not drawn by Prism yet: "));
                        return;
                    }
                    if n != 0 && !self.draws(vd::OP_SHADOW) {
                        self.consumer_lacks(d.pos, vd::OP_SHADOW, msg!(b"`box-shadow` is drawn as SHADOW_RRECT"));
                        return;
                    }
                    row.mask |= M_EFFECT;
                    row.st.fx.set |= EF_SHADOW;
                    row.st.fx.nshadow = n;
                    row.st.fx.shadows = l;
                }
                Err(msg) => bad(self, msg),
            },
            "opacity" => {
                let Some(a) = opacity_value(v) else {
                    bad(self, msg!(b"`opacity` is a number or a percentage: "));
                    return;
                };
                if root {
                    if a != 255 {
                        bad(self, msg!(b"`opacity` on `body` would leave the canvas undimmed, which Prism does not draw apart yet: "));
                    }
                    return;
                }
                if a != 255 && kind == K_RUN {
                    bad(self, msg!(b"`opacity` on an inline box is not drawn by Prism yet: "));
                    return;
                }
                if a != 255 && !self.draws(vd::OP_LAYER) {
                    self.consumer_lacks(d.pos, vd::OP_LAYER, msg!(b"`opacity` is drawn as a group"));
                    return;
                }
                row.mask |= M_EFFECT;
                row.st.fx.set |= EF_OPACITY;
                row.st.fx.opacity = a;
            }
            "transform-origin" => {
                let mut i = 0;
                let mut w = [&b""[..]; 3];
                let mut n = 0;
                while let Some(t) = word(v, &mut i) {
                    if n == 3 {
                        n = 4;
                        break;
                    }
                    w[n] = t;
                    n += 1;
                }
                // A third value (z) is 0 in 2D.
                let z0 = n < 3 || len_fx(w[2]) == Some(0);
                match self::position(&w[..n.min(2)]).filter(|_| z0 && n <= 3) {
                    Some(o) => {
                        row.mask |= M_EFFECT;
                        row.st.fx.set |= EF_ORIGIN;
                        row.st.fx.origin = o;
                    }
                    None => bad(self, msg!(b"`transform-origin` is a position (px, percentages or keywords) in 2D: ")),
                }
            }
            // A translation: an offset where the box is painted and hit, as
            // `position: relative`'s; any other 2D transform a matrix the
            // box and what it holds are drawn through (`TRANSFORM`).
            "transform" => {
                // An element animating a transform that is not a
                // translation draws all of its as matrices (`anim.rs`).
                let t = match translation(v).and_then(|t| {
                    if self.anims.matrix == e {
                        Err(&b""[..])
                    } else {
                        Ok(t)
                    }
                }) {
                    Ok(t) => t,
                    Err(why) => {
                        match transform_matrix(v) {
                            Ok(m) => {
                                if kind == K_RUN || root {
                                    if root {
                                        bad(self, msg!(b"a `transform` on `body` is not drawn: "));
                                    }
                                    return;
                                }
                                if !self.draws(vd::OP_TRANSFORM) {
                                    self.consumer_lacks(
                                        d.pos,
                                        vd::OP_TRANSFORM,
                                        msg!(b"a `transform` is drawn through a matrix"),
                                    );
                                    return;
                                }
                                row.mask = (row.mask | M_EFFECT) & !M_SHIFT;
                                row.st.fx.set |= EF_TRANSFORM;
                                row.st.fx.m = m;
                            }
                            Err(Some(why2)) => bad(self, why2),
                            Err(None) => bad(self, why),
                        }
                        return;
                    }
                };
                // Not on an inline box (CSS Transforms 1: not transformable).
                if kind == K_RUN {
                    return;
                }
                if t.is_some() {
                    // A transformed box stacks as a positioned one with
                    // `z-index: 0` and contains its fixed descendants:
                    // admitted where it is positioned (the stacking then
                    // as Prism's) and holds none.
                    if root || position == P_STATIC {
                        bad(
                            self,
                            msg!(b"a `transform` on a box that is not positioned (or on `body`) is not laid out: it would stack as a positioned one; give it `position: relative`: "),
                        );
                        return;
                    }
                    let fixed = (0..self.nel).any(|c| {
                        (self.els[c].st_position == P_FIXED
                            || self.els[c].st_pos_cond && out_of_flow(self.els[c].st_position))
                            && {
                            let mut a = self.els[c].parent;
                            while a != NO && a != e {
                                a = self.els[a as usize].parent;
                            }
                            a == e
                        }
                    });
                    if fixed {
                        bad(
                            self,
                            msg!(b"a `transform` on a box holding a `position: fixed` one, which it would contain, is not laid out: "),
                        );
                        return;
                    }
                    if self.own_value(e, b"z-index").is_none() {
                        row.mask |= M_POS;
                        row.st.pos |= POS_Z;
                        row.st.z = 0;
                    }
                }
                // It replaces a matrix an earlier declaration here set.
                row.st.fx.set &= !EF_TRANSFORM;
                row.mask |= M_SHIFT;
                row.st.shift = t.unwrap_or([Sz::AUTO; 2]);
            }
            // CSS 2's `clip` (deprecated, as the reference browser still applies it): on
            // an absolutely positioned box alone.
            "clip" => {
                let Some(c) = clip_rect(v) else {
                    bad(
                        self,
                        msg!(b"`clip` is `auto` or `rect()` of four px lengths or `auto`: "),
                    );
                    return;
                };
                if !abs {
                    return;
                }
                row.mask |= M_CLIP_RECT;
                row.st.clip = c.0;
                row.st.clip_v = c.1;
            }
            // Applied to the text it rewrites (`transform.rs`).
            "text-transform" | "visibility" => {}
            // Forced page breaks (`pages.rs`); the rest only choose where
            // an unforced break falls, which a page never has yet.
            _ if words(
                b"break-before break-after break-inside page-break-before page-break-after page-break-inside page",
                p,
            ) => {
                if let Err(m) = self.break_decl(e, p, v, row.cond.is_some()) {
                    bad(self, m);
                }
            }
            "orphans" | "widows" if int(v).is_some_and(|n| n > 0) => {}
            // Read where items are sorted (`order.rs`) and indent boxes made
            // (`indent.rs`).
            "order" | "text-indent" => {}
            // A page prints its backgrounds (as WPT's print reftests ask
            // The reference browser to); on a screen it does nothing.
            "print-color-adjust" | "-webkit-print-color-adjust" | "color-adjust"
                if matches!(as_word(v), "exact" | "economy") => {}
            // No effect on what is drawn.
            "cursor" | "user-select" | "-webkit-user-select" => {}
            // The light scheme, the reference browser's under the oracle's (light)
            // preference: its own colours (`light_scheme`).
            "color-scheme" if light_scheme(v) => {}
            // Horizontal, as every box Prism lays out is (any other mode is
            // refused here), and so of no effect; nor are the orientations
            // in horizontal text (the reference browser draws them alike).
            "writing-mode" | "text-orientation" | "text-combine-upright"
                if words(
                    b"horizontal-tb lr lr-tb rl rl-tb mixed upright sideways sideways-right none all inherit initial unset revert revert-layer",
                    supports::low(v, &mut [0; 40]),
                ) => {}
            // What a `display: -webkit-box` (which is not admitted) clamps
            // and how it lays out its children: the reference browser clamps no other
            // box (layout.css.webkit-line-clamp.block.enabled is false).
            "-webkit-line-clamp"
                if matches!(as_word(v), "none") || int(v).is_some_and(|n| n > 0) => {}
            "-webkit-box-orient"
                if matches!(as_word(v), "horizontal" | "vertical" | "inline-axis" | "block-axis") => {}
            // What it holds, generated already (`generate_pseudos`).
            "content" if self.els[e as usize].pseudo != PE_NONE => {}
            // Size containment on a page (`pages.rs`).
            _ if matches!(as_word(p), "contain") => {
                if !self.page_contain(e, v, row.cond.is_some()) {
                    bad(self, msg!(b"`contain` is laid out only as `size`, under no condition, on an empty box when paged: "));
                }
            }
            // Fonts and line heights are computed statically (`fonts.rs`).
            _ if fonts::font_property(p) => {}
            // Run on the document timeline (`anim.rs`).
            _ if anim::timing_property(p) => {}
            // What an inline `<svg>`'s content inherits (`svgcss.rs`).
            _ if self.els[e as usize].pic != NO
                && self.tag_is(e, b"svg")
                && matches!(svg::sheet_property(p, v, true), Ok(true)) => {}
            _ => {
                let _ = kind;
                bad(self, msg!(b"this property is not admitted: "));
            }
        }
    }

    /// Whether a margin or padding may be a viewport-percentage length
    /// (`edge_vp`).
    fn vp_edges(&self) -> bool {
        !self.paged
    }

    /// Grid rows: a fixed `grid-auto-rows`, or the cell's width plus what
    /// its column's other children need, as CSS's auto rows give when one
    /// child is square.
    fn grids(&mut self) {
        for e in 0..self.nel {
            if self.els[e].skip || self.els[e].kind != K_GRID {
                continue;
            }
            let l = self.layout_of(e as u16);
            let mut row = Row {
                cond: None,
                st: Style {
                    mask: M_GRID,
                    min_cell: l.min_cell,
                    cell_h: l.rows,
                    ..STYLE0
                },
            };
            if l.rows == 0 {
                match self.cell_extra(e as u16) {
                    Some(x) => row.cell_extra = x,
                    None => {
                        self.error(self.els[e].pos, msg!(b"grid rows need `grid-auto-rows`, or cells that are columns with one square (`aspect-ratio: 1`) child and the rest fixed or text"));
                        continue;
                    }
                }
            }
            // The grid's rows end with this one: insert it at the element's
            // end by appending and widening its range when it is the last.
            let el = self.els[e];
            if el.row_first as usize + el.row_count as usize == self.nrows {
                self.push_row(row, el.pos);
                self.els[e].row_count += 1;
            } else {
                // Rows of later elements follow: move this element's rows to
                // the end with the grid row after them.
                let first = el.row_first as usize;
                let count = el.row_count as usize;
                let start = self.nrows;
                for k in 0..count {
                    let r = self.rows[first + k];
                    self.push_row(r, el.pos);
                }
                self.push_row(row, el.pos);
                self.els[e].row_first = start as u16;
                self.els[e].row_count = (count + 1) as u16;
            }
        }
    }

    fn cell_extra(&mut self, grid: u16) -> Option<i32> {
        // The first cell: a child, or a template's first child.
        let mut c = self.first_kept(grid);
        if c != NO && self.els[c as usize].kind == K_EACH {
            c = self.first_kept(c);
        }
        if c == NO {
            return Some(0);
        }
        let cell = self.els[c as usize];
        if cell.kind != K_COLUMN || cell.st_vp != 0 {
            return None;
        }
        // The cell is `cell_h` tall and its square as wide as the cell
        // less the horizontal edges around it; everything else in the
        // column, with the vertical edges, is the extra.
        let v = |e: [i32; 4]| e[0] + e[2];
        let h = |e: [i32; 4]| e[1] + e[3];
        let mut extra = v(cell.st_margin) + v(cell.st_pad) + v(cell.st_border)
            - h(cell.st_margin)
            - h(cell.st_pad)
            - h(cell.st_border);
        let (mut n, mut squares) = (0i32, 0);
        let mut k = cell.first;
        while k != NO {
            let ch = self.els[k as usize];
            if ch.skip {
                k = ch.next;
                continue;
            }
            if ch.st_vp != 0 {
                return None;
            }
            if ch.st_aspect {
                squares += 1;
                extra += v(ch.st_margin) - h(ch.st_margin);
            } else if ch.st_grow != 0 {
                return None;
            } else if let Some(px) = ch.st_size {
                let edges = if ch.st_border_box {
                    0
                } else {
                    v(ch.st_pad) + v(ch.st_border)
                };
                extra += px + edges + v(ch.st_margin);
            } else if ch.kind == K_TEXT {
                let lh = self.line_box(k);
                extra += lh + v(ch.st_pad) + v(ch.st_border) + v(ch.st_margin);
            } else {
                return None;
            }
            n += 1;
            k = ch.next;
        }
        if squares != 1 {
            return None;
        }
        Some(extra + cell.st_gap * (n - 1).max(0))
    }

    /// The document's clear colour (`html`'s background) and focus ring
    /// (`:focus-visible`'s outline).
    /// Refuse a malformed value of a scrolling property of kind `k`
    /// (`scroll_kind`) at `pos`.
    fn scrolling_error(&mut self, pos: u32, k: u8) {
        if k == 0 {
            self.error(
                pos,
                msg!(b"`overflow` is `visible`, `hidden`, `clip`, `scroll` or `auto` (two values in the shorthand: across, then down)"),
            );
        } else if k == 1 {
            self.error(
                pos,
                msg!(b"`overscroll-behavior` is `auto`, `contain` or `none` (two values in the shorthand)"),
            );
        } else if k == 3 {
            self.error(
                pos,
                msg!(b"`scroll-snap-type` is `none`, or `x`, `y`, `block`, `inline` or `both` then perhaps `mandatory` or `proximity`"),
            );
        } else {
            self.error(pos, msg!(b"`scrollbar-width` is `auto`, `thin` or `none`"));
        }
    }

    /// Whether `sel` is a rule on `html` Prism takes `html`'s own styles
    /// from (`html_facts`, `chrome`): one compound of `html` and `:root`; or
    /// one with a structural pseudo-class, `:is()`, `:where()` or `:not()`
    /// that matches `html`. (Other selectors reaching `html` set what
    /// `body` sets too.)
    fn html_sel(&mut self, sel: Sel) -> bool {
        if sel.focus || sel.pseudo != PE_NONE || sel.ncomp != 1 || self.html == NO {
            return false;
        }
        let c = self.comps[sel.comp as usize];
        let (mut plain, mut structural) = (c.nsimple > 0, false);
        for k in c.simple..c.simple + c.nsimple {
            let s = self.simples[k as usize];
            plain &= s.kind == S_ROOT || (s.kind == S_TYPE && self.bytes(s.name) == b"html");
            structural |= matches!(s.kind, S_NTH | S_ROOT | S_IS | S_LANG | S_DIR | S_HAS);
        }
        plain || (structural && self.match_from(sel, 0, self.html) != Cond::False)
    }

    /// The `html` facts the body's styles depend on, from rules of the
    /// selector `html` alone, last one winning: its height (`100%` or
    /// `100vh` is the viewport's, which `body`'s percentage heights are
    /// then of), and its `overflow`, `overscroll-behavior` and
    /// `scrollbar-width`, which go to the viewport (CSS Overflow 3 §3.3);
    /// then whether `body`'s `overflow` goes there instead (`html`'s is
    /// `visible`, `body`'s is not), and the viewport's bits.
    fn html_facts(&mut self) {
        self.reverts_off();
        for r in 0..self.nrules {
            let rule = self.rules[r];
            if rule.ua || rule.doc != 0 {
                continue;
            }
            // `html`'s own `style` attribute is a rule on `html`.
            let owned = rule.owner != 0 && rule.owner - 1 == self.html;
            for s in rule.sel..rule.sel + if owned { 1 } else { rule.nsel } {
                let html = owned || self.html_sel(self.sels[s as usize]);
                if !html {
                    continue;
                }
                for d in rule.decl..rule.decl + rule.ndecl {
                    let decl = self.decls[d as usize];
                    let mut pb = [0u8; 32];
                    let pn = (decl.prop.n as usize).min(32);
                    fixed::put(&mut pb, 0, fixed::at(self.bytes(decl.prop), ..pn));
                    let p = fixed::at(&pb, ..pn);
                    if p != b"height" && !scrolling_property(p) {
                        continue;
                    }
                    if rule.media.is_some() {
                        self.error(
                            decl.pos,
                            msg!(b"`html`'s height and `overflow` cannot change under a condition"),
                        );
                        continue;
                    }
                    let mut vb = [0u8; 64];
                    let vn = (decl.val.n as usize).min(64);
                    fixed::put(&mut vb, 0, fixed::at(self.bytes(decl.val), ..vn));
                    let v = fixed::at(&vb, ..vn);
                    if p == b"height" {
                        self.html_screen = matches!(as_word(v), "100%" | "100vh");
                        self.html_height = v != b"auto";
                        continue;
                    }
                    let (mut ox, mut oy, mut over) = (self.html_ox, self.html_oy, self.html_over);
                    if scrolling(p, v, &mut ox, &mut oy, &mut over) {
                        (self.html_ox, self.html_oy, self.html_over) = (ox, oy, over);
                    } else {
                        self.scrolling_error(decl.pos, scroll_kind(p));
                    }
                }
            }
        }
        let body = self.els[self.body as usize];
        let visible = |x: u8, y: u8| x == OV_VISIBLE && y == OV_VISIBLE;
        self.body_to_viewport =
            visible(self.html_ox, self.html_oy) && !visible(body.st_ox, body.st_oy);
        let (vx, vy) = if self.body_to_viewport {
            (body.st_ox, body.st_oy)
        } else {
            (self.html_ox, self.html_oy)
        };
        let mut vp = self.html_over;
        if matches!(vx, OV_HIDDEN | OV_CLIP) {
            vp |= VP_NO_X;
        }
        if matches!(vy, OV_HIDDEN | OV_CLIP) {
            vp |= VP_NO_Y;
        }
        self.viewport = vp;
    }

    pub fn chrome(&mut self) {
        // `html`'s rules in cascade order (`matches`), then every rule for
        // the focus ring.
        let mut ms = [Match {
            spec: 0,
            order: 0,
            rule: 0,
            cond: Cond::True,
        }; MAX_MATCH];
        let nm = if self.html == NO {
            0
        } else {
            self.matches(self.html, &mut ms)
        };
        // What `html` sets that does not inherit (`html_family`).
        let mut fam = 0;
        for i in 0..nm + self.nrules {
            let on_html = i < nm;
            let (r, cond) = match ms.get(i) {
                Some(m) if on_html => (m.rule as usize, m.cond != Cond::True),
                _ => (i - nm, false),
            };
            let rule = self.rules[r];
            if rule.ua || rule.doc != 0 {
                continue;
            }
            let owned = rule.owner != 0 && rule.owner - 1 == self.html;
            for s in rule.sel..rule.sel + if owned { 1 } else { rule.nsel } {
                let sel = if owned {
                    Sel::default()
                } else {
                    self.sels[s as usize]
                };
                let html = on_html && (owned || self.html_sel(sel));
                // Another rule reaching `html` (`*`) sets what `body`'s
                // does too, but its margins and padding are `html`'s.
                let wild = on_html && !html;
                let focus = !on_html && sel.focus;
                if !focus && !on_html {
                    continue;
                }
                if focus && (sel.ncomp != 1 || rule.media.is_some()) {
                    self.error(
                        sel.pos,
                        msg!(b"`:focus-visible` is the document's one focus ring: write it alone, unconditionally"),
                    );
                    continue;
                }
                for d in rule.decl..rule.decl + rule.ndecl {
                    let decl = self.decls[d as usize];
                    let p = self.bytes(decl.prop);
                    let edge = words(b"margin margin-top margin-right margin-bottom margin-left padding padding-top padding-right padding-bottom padding-left", p);
                    if html || wild && edge {
                        fam |= html_family(p);
                    }
                    if wild && !edge {
                        continue;
                    }
                    if html && matches!(as_word(p), "background" | "background-color") {
                        match color(self.bytes(decl.val)) {
                            Some(c) => {
                                // A transparent one lets `body`'s through
                                // (CSS Backgrounds 3 §2.11.2).
                                self.clear = c;
                                self.html_bg = c[3] != 0;
                            }
                            None => self.error(decl.pos, b"unknown colour"),
                        }
                    } else if focus && p == b"outline" {
                        // `<px> solid <colour>`
                        let v = self.bytes(decl.val);
                        let mut parts = v.split(|&c| c == b' ').filter(|w| !w.is_empty());
                        let w = parts.next().and_then(px_fx);
                        let style = parts.next();
                        let col = parts.next().and_then(color);
                        match (w, style.map(as_word), col) {
                            (Some(w), Some("solid"), Some(c)) => {
                                self.focus_w = w;
                                self.focus = c;
                            }
                            _ => self.error(
                                decl.pos,
                                msg!(b"the focus ring is `outline: <px> solid <colour>`"),
                            ),
                        }
                    } else if focus && p == b"outline-offset" {
                    } else if focus {
                        self.error(decl.pos, msg!(b"`:focus-visible` sets only `outline`"));
                    } else if html
                        && matches!(
                            as_word(p),
                            "print-color-adjust" | "-webkit-print-color-adjust" | "color-adjust"
                        )
                        && matches!(as_word(self.bytes(decl.val)), "exact" | "economy")
                    {
                    } else if on_html && edge {
                        self.root_margin(decl, cond);
                    } else if html
                        && p == b"color"
                        && color(self.bytes(decl.val)).is_none()
                        && colour::fg_word(self.bytes(decl.val), colour::BLACK).is_none()
                    {
                        // As on any element (`declaration`, `fg_at`).
                        self.error_span(
                            decl.pos,
                            msg!(b"a colour is resolved to 8-bit sRGB as the browser draws it where that is certain when the document compiles (no `none` outside sRGB, `hsl()` and `hwb()`, at most two colours mixed, no result on a rounding edge): "),
                            decl.prop,
                            b"",
                        );
                    } else if html && !self.html_admits(p, decl.val) {
                        self.error_span(
                            decl.pos,
                            msg!(b"Prism lays out `html` as no box: it takes its margins, padding, background, borders in the canvas's colour and what `body` inherits, not "),
                            decl.prop,
                            b"",
                        );
                    }
                }
                if on_html {
                    break;
                }
            }
        }
        // `body` inheriting it would take `html`'s value, which Prism
        // does not keep.
        if fam != 0 && self.body != NO {
            let n = self.matches(self.body, &mut ms);
            for m in fixed::at(&ms, ..n) {
                let rule = self.rules[m.rule as usize];
                for d in rule.decl..rule.decl + rule.ndecl {
                    let decl = self.decls[d as usize];
                    if matches!(as_word(self.bytes(decl.val)), "inherit")
                        && html_family(self.bytes(decl.prop)) & fam != 0
                    {
                        self.error_span(
                            decl.pos,
                            msg!(b"`inherit` on `body` of what `html` sets is not taken from `html` yet: "),
                            decl.prop,
                            b"",
                        );
                    }
                }
            }
        }
    }

    /// Whether `html` may declare `p: v`: what is laid out for it already
    /// (its height, `overflow` and fonts, `html_facts`, `fonts.rs`), its
    /// borders (`html_border`), and the inherited properties Prism takes
    /// through it as through any ancestor (its `contents`: `styles`,
    /// `static_color`, `indent.rs`, `transform.rs`).
    fn html_admits(&self, p: &[u8], v: Span) -> bool {
        let v = self.bytes(v);
        fonts::font_property(p)
            || ws_property(p)
            || line_break(p, b"inherit").is_some()
            || border_prop(p).is_some()
            || scrolling_property(p)
            || decor::decor_prop(p)
            || words(b"height box-sizing color text-align text-align-last text-indent text-transform visibility cursor scrollbar-gutter scroll-behavior", p)
            || (p == b"color-scheme" && light_scheme(v))
            || matches!(
                (as_word(p), as_word(v)),
                ("background-image", "none") | ("display", "block") | ("width", "auto")
            )
    }

    /// `html`'s `margin` or `padding` or one side of either, lengths
    /// against its own font, a margin's `auto` as 0 (its width is the
    /// viewport's): kept for layout (`document::H_ROOT_MARGIN`), or
    /// refused.
    fn root_margin(&mut self, d: Decl, cond: bool) {
        let fx = self.root_fx;
        let mut b = [0u8; 64];
        let p = self.bytes(d.prop);
        let pad = (*fixed::at(p, 0)) == b'p';
        let side = p.len() > 6 + pad as usize;
        let k0 = side_of(p);
        let got = em_to_px(self.bytes(d.val), fx, fx, (None, None), &mut b)
            .and_then(|n| sides(fixed::at(&b, ..n), !pad, false));
        match got {
            Some(v) if !cond => {
                for (k, &m) in v.iter().enumerate() {
                    if !side || k == k0 {
                        let m = if m == MARGIN_AUTO { 0 } else { m };
                        if pad {
                            (*fixed::at_mut(&mut self.root_pad[..], k)) = m;
                        } else {
                            (*fixed::at_mut(&mut self.root_margin[..], k)) = m;
                        }
                    }
                }
            }
            _ => self.error(
                d.pos,
                msg!(b"`html`'s margins and padding are lengths (px, em, rem; a margin `auto` too), set unconditionally"),
            ),
        }
    }

    /// `background-image` `v` of element `e` into `row`, or its refusal;
    /// whether it was taken. A gradient on `body` (the root) would paint
    /// the canvas, which Prism does not yet; one with rounded corners is
    /// refused where the element is checked (`any_radius`).
    fn background_image(&mut self, e: u16, root: bool, v: &[u8], row: &mut Row, d: Decl) -> bool {
        match gradient(v) {
            Ok((_, n, _)) if n > 0 && root => {
                self.error_span(
                    d.pos,
                    msg!(
                        b"a gradient on `body` paints the canvas, which Prism does not draw yet: "
                    ),
                    d.prop,
                    b"",
                );
                false
            }
            Ok((geo, n, stops)) => {
                if n > 0 {
                    self.els[e as usize].any_gradient = true;
                }
                row.mask |= M_GRADIENT;
                row.grad_geo = geo;
                row.grad_n = n;
                row.grad = stops;
                true
            }
            Err(msg) => {
                if self.ua_el == NO {
                    self.error_span(d.pos, msg, d.prop, b"");
                }
                false
            }
        }
    }

    /// Whether any declaration may give an element a `background-image`:
    /// then a `background` shorthand that sets only a colour resets it.
    fn uses_gradients(&self) -> bool {
        self.decls[..self.ndecl].iter().any(|x| {
            let p = self.bytes(x.prop);
            p == b"background-image"
                || p == b"background" && find(self.bytes(x.val), b"gradient(").is_some()
        })
    }

    /// The row for element `e`'s `overflow` (its static `st_ox` and
    /// `st_oy`, CSS Overflow 3 §3.1): `visible` on both axes, or `clip` on
    /// both, clips or not; otherwise `visible` computes to `auto` and
    /// `clip` to `hidden`, and both `hidden` clips (only script would
    /// scroll it), else it is a scroll container: its offsets are kept
    /// under its `data-scroll` name, or a key of its own, with the axes the
    /// user cannot scroll and where its chain stops. `body`'s, when it
    /// went to the viewport, is `visible`.
    fn overflow_row(&mut self, e: u16, pos: u32, row: &mut Row) {
        let el = self.els[e as usize];
        if e == self.body && self.body_to_viewport {
            return;
        }
        let (ox, oy) = (el.st_ox, el.st_oy);
        let flat = |v: u8| v == OV_VISIBLE || v == OV_CLIP;
        row.mask |= M_CLIP;
        if flat(ox) && flat(oy) {
            if ox != oy {
                self.error(
                    pos,
                    msg!(b"`overflow: clip` on one axis with the other `visible` is not supported yet"),
                );
            } else if ox == OV_CLIP {
                row.flags |= RF_CLIP | RF_CLIP_ONLY;
            }
            return;
        }
        let used = |v: u8| match v {
            OV_VISIBLE => OV_AUTO,
            OV_CLIP => OV_HIDDEN,
            v => v,
        };
        let (ux, uy) = (used(ox), used(oy));
        // Hidden on both axes, only script would scroll it, unless it
        // snaps (`snap.rs`): then it starts at its snap position.
        if ux == OV_HIDDEN && uy == OV_HIDDEN && el.st_over & (VP_SNAP_X | VP_SNAP_Y) == 0 {
            row.flags |= RF_CLIP;
            return;
        }
        let key = match self.attr(e, b"data-scroll") {
            Some(a) => fnv(self.bytes(a.val)),
            None if el.tmpl != NO => {
                self.error(
                    pos,
                    msg!(b"a scroll container in a template names its offset with `data-scroll`"),
                );
                return;
            }
            // Its `#id`, which the CLI's `--scroll '#id=y'` names.
            None => match self.attr(e, b"id") {
                Some(a) => media::fnv_from(fnv(b"#"), self.bytes(a.val)),
                None => fnv(b"scroll#") ^ (e as u32 + 1).wrapping_mul(0x9E37_79B9) | 1,
            },
        };
        row.mask = (row.mask & !M_CLIP) | M_SCROLL;
        row.scroll = key;
        let mut bits = el.st_over;
        if ux == OV_HIDDEN {
            bits |= VP_NO_X;
        }
        if uy == OV_HIDDEN {
            bits |= VP_NO_Y;
        }
        self.snap_type |= bits & (VP_SNAP_X | VP_SNAP_Y) != 0;
        if bits != 0 {
            row.mask |= M_OVERFLOW;
            row.overflow = bits;
        }
    }

    /// The canvas: `html`'s background, else `body`'s (CSS backgrounds 2.11.2),
    /// else white. The document is as tall as `body` makes it: the viewport
    /// scrolls it (`layout.rs`, the root scroller).
    pub fn canvas(&mut self) {
        self.frame_checks();
        if self.body == NO {
            return;
        }
        if !self.html_bg {
            if self.body_bg_cond {
                self.error(
                    self.els[self.body as usize].pos,
                    msg!(b"without an `html` background, `body`'s paints the canvas; a conditional one is refused"),
                );
            }
            self.clear = self
                .body_bg
                .filter(|_| !self.body_none)
                .unwrap_or([0xFF, 0xFF, 0xFF, 0xFF]);
        }
        // The canvas is drawn opaque: a background with alpha shows over
        // the user agent's white backdrop, as a browser draws it.
        let [r, g, b, a] = self.clear;
        if a < 0xFF {
            let over =
                |c: u8| ((c as u32 * a as u32 + 0xFF * (0xFF - a as u32) + 127) / 0xFF) as u8;
            self.clear = [over(r), over(g), over(b), 0xFF];
        }
        self.html_border();
        self.page_root_margin();
    }

    /// `html`'s border, drawn over the canvas: its widths hold `body` in
    /// as its padding does (`root_pad`); drawn only where it shows
    /// nothing, in the canvas's colour or transparent. Its padding or
    /// border above or below with a `height` on `html` is refused: the
    /// viewport would scroll to a box Prism does not lay out.
    fn html_border(&mut self) {
        let h = self.html;
        if h == NO {
            return;
        }
        let mut ms = [Match {
            spec: 0,
            order: 0,
            rule: 0,
            cond: Cond::True,
        }; MAX_MATCH];
        let n = self.matches(h, &mut ms);
        let b = self.border_plan(h, fixed::at(&ms, ..n));
        if let Some(row) = b.base {
            for k in 0..4 {
                let (w, c) = (row.st.border.v[k], row.st.border_color[k]);
                if b.cond[k] != 0 || w != 0 && c[3] != 0 && c != self.clear {
                    self.error(
                        b.pos[k],
                        msg!(b"`html`'s border is drawn by Prism only where it shows nothing: in the canvas's colour or transparent, set unconditionally"),
                    );
                    return;
                }
                self.root_pad[k] += w;
            }
        }
        if self.html_height && self.root_pad[0] | self.root_pad[2] != 0 {
            self.error(
                self.els[h as usize].pos,
                msg!(b"`html`'s padding or border above or below with a `height` on `html` is not laid out yet"),
            );
        }
    }

    // --- Bindings and emission ------------------------------------------------

    /// Check the attributes of `e` and return its node record's bindings.
    fn bindings(&mut self, e: u16, rec: &mut [u8; NODE]) {
        let el = self.els[e as usize];
        // Its role to assistive technology, by element.
        rec[N_ROLE] = match as_word(self.bytes(el.tag)) {
            "h1" => R_H1,
            "h2" => R_H1 + 1,
            "h3" => R_H3,
            "p" => R_P,
            "ul" | "ol" => R_LIST,
            "li" => R_ITEM,
            _ => R_NONE,
        };
        let (s, n) = (el.attrs as usize, el.nattr as usize);
        let mut flags = 0u8;
        for i in s..s + n {
            let a = self.attrs[i];
            let mut nb = [0u8; 64];
            let nn = (a.name.n as usize).min(64);
            fixed::put(&mut nb, 0, fixed::at(self.bytes(a.name), ..nn));
            let name = fixed::at(&nb, ..nn);
            // A picture's own attributes (an `<svg>`'s presentation
            // attributes, an `<img>`'s `width` and `height`) are the
            // picture's: `pictures` reads them.
            if el.pic != NO
                && !name.starts_with(b"data-")
                && !matches!(as_word(name), "class" | "id" | "hidden")
            {
                continue;
            }
            match as_word(name) {
                _ if words(b"class id lang title alt src role tabindex type", name) => {}
                // A list's numbers (`marker.rs`).
                "start" | "reversed" if self.tag_is(e, b"ol") => {}
                "value" if self.tag_is(e, b"li") => {}
                // A rule of its own (`style_attributes`).
                "style" => {}
                // A broken image shown as its alt text: not
                // replaced, so its size attributes do nothing (the reference browser).
                "width" | "height" if el.was_img => {}
                _ if name.starts_with(b"aria-") => {}
                _ if name.starts_with(b"data-class-") => {}
                "data-each" | "data-max" if el.kind == K_EACH => {}
                "hidden" | "data-scroll" | "data-width" | "data-height" => {}
                // A media element's own (`media_elements`), and its target
                // on a `media.*` command (below).
                "data-media" => {}
                _ if words(b"autoplay loop muted preload playsinline controls", name)
                    && self.bytes(el.tag) == b"video" => {}
                // A link's (`link_binding`); where it opens and what it is
                // to the page it opens are the host's, passed along with
                // the URL or not at all: nothing Prism draws.
                "href" | "target" | "rel" | "hreflang" | "referrerpolicy"
                    if self.bytes(el.tag) == b"a" => {}
                // An `<iframe>`'s, an `<object>`'s and an `<embed>`'s
                // (`nested.rs`).
                _ if words(
                    b"srcdoc width height scrolling frameborder name marginwidth marginheight",
                    name,
                ) && self.bytes(el.tag) == b"iframe" => {}
                // A `body`'s margins (`nested.rs` `body_margins`).
                _ if words(
                    b"marginwidth marginheight leftmargin rightmargin topmargin bottommargin",
                    name,
                ) && self.bytes(el.tag) == b"body" => {}
                "data" | "width" | "height" | "name"
                    if matches!(as_word(self.bytes(el.tag)), "object" | "embed") => {}
                "data-show" | "data-hide" => {
                    if let Some(x) = self.expr_on(e, a) {
                        let x = if name == b"data-hide" {
                            self.xnot(x)
                        } else {
                            x
                        };
                        let prev = u16_at(rec, N_SHOW);
                        let off = self.put_expr(x);
                        if prev != NO {
                            self.error(
                                a.pos,
                                msg!(b"one of `data-show` or `data-hide` per element"),
                            );
                        }
                        put16(rec, N_SHOW, off);
                    }
                }
                "data-text" => {
                    if el.kind != K_TEXT && el.kind != K_RUN {
                        self.error(
                            a.pos,
                            msg!(b"`data-text` is for an element that holds only text"),
                        );
                        continue;
                    }
                    let v = self.bytes(a.val);
                    let plain = !v.is_empty()
                        && v.iter().all(|&c| is_name(c))
                        && v[0].is_ascii_alphabetic();
                    let input = self.bytes(el.tag) == b"input";
                    if plain {
                        rec[N_TEXT_KIND] = T_MODEL;
                        put32(rec, N_TEXT, fnv(v));
                        if input {
                            // A text field: it edits that model text.
                            put32(rec, N_VERB, edit_verb(fnv(v)));
                        }
                    } else if input {
                        self.error(a.pos, msg!(b"a text field's `data-text` names a model text (a name), which it edits"));
                    } else if let Some(x) = self.expr_on(e, a) {
                        rec[N_TEXT_KIND] = T_EXPR;
                        let off = self.put_expr(x);
                        put32(rec, N_TEXT, off as u32);
                    }
                }
                "data-field" => {
                    if el.tmpl == NO {
                        self.error(
                            a.pos,
                            msg!(b"`data-field` is for an element inside a `data-each` template"),
                        );
                        continue;
                    }
                    match int(self.bytes(a.val)) {
                        Some(f) if f >= 0 => {
                            rec[N_TEXT_KIND] = T_FIELD;
                            put32(rec, N_TEXT, f as u32);
                        }
                        _ => self.error(a.pos, msg!(b"`data-field` is a field number")),
                    }
                }
                "data-command" => {
                    if self.bytes(a.val).starts_with(b"link.") {
                        self.error(
                            a.pos,
                            msg!(b"`link.*` commands are links' own: write `<a href>`"),
                        );
                        continue;
                    }
                    if self.is_link(e) {
                        self.error(
                            a.pos,
                            msg!(b"a link's command is following its `href`: no `data-command`"),
                        );
                        continue;
                    }
                    if self.bytes(el.tag) == b"input" {
                        self.error(
                            a.pos,
                            msg!(b"a text field's command is its editing: no `data-command`"),
                        );
                        continue;
                    }
                    put32(rec, N_VERB, fnv(self.bytes(a.val)));
                }
                "data-arg" => {
                    if let Some(x) = self.expr_on(e, a) {
                        let off = self.put_expr(x);
                        put16(rec, N_ARG, off);
                        flags |= F_HAS_ARG;
                    }
                }
                "data-hold" => flags |= F_HOLD,
                "data-gamepad-button" => match int(self.bytes(a.val)) {
                    Some(b) if (0..16).contains(&b) => {
                        put32(rec, N_VERB, fnv(b"gamepad"));
                        let x = self.xconst(b);
                        let off = self.put_expr(x);
                        put16(rec, N_ARG, off);
                        flags |= F_HAS_ARG | F_HOLD;
                    }
                    _ => self.error(
                        a.pos,
                        msg!(b"`data-gamepad-button` is a W3C standard button, 0 to 15"),
                    ),
                },
                "autofocus" => {
                    let x = self.xconst(1);
                    let off = self.put_expr(x);
                    put16(rec, N_AUTOFOCUS, off);
                }
                "data-autofocus" => {
                    if let Some(x) = self.expr_on(e, a) {
                        let off = self.put_expr(x);
                        put16(rec, N_AUTOFOCUS, off);
                    }
                }
                "data-image" => {
                    if el.kind != K_IMAGE {
                        self.error(a.pos, msg!(b"`data-image` is for `<img>`"));
                        continue;
                    }
                    let v = self.bytes(a.val);
                    if let Some(base) = v.strip_suffix(b":$index") {
                        put32(rec, N_IMAGE, fnv(base));
                        flags |= F_INDEXED_IMAGE;
                    } else {
                        put32(rec, N_IMAGE, fnv(v));
                    }
                }
                // HTML's `dir` (a presentational hint for `direction`, and
                // an isolate on an inline element): `ltr` and `rtl` on any
                // other element (`text_rtl`), `auto` on an element of text
                // alone.
                "dir" => {
                    let v = self.bytes(a.val);
                    let auto = v.eq_ignore_ascii_case(b"auto");
                    let alone = self.text_alone(e);
                    if el.kind == K_RUN {
                        // An isolate (`para_levels`).
                    } else if auto && !alone {
                        self.error(a.pos, msg!(b"`dir=\"auto\"` is admitted only on an element of text alone (no inline elements): Prism takes its direction from the element's own text"));
                    } else if auto && el.kind == K_TEXT && !el.has_text {
                        self.error(a.pos, msg!(b"`dir=\"auto\"` takes its direction from static text: on bound text it would change with the model"));
                    }
                }
                _ => self.error_span(a.pos, b"attribute ", a.name, msg!(b" is not admitted")),
            }
        }
        if flags & F_HOLD != 0 && u32_at(rec, N_VERB) == 0 {
            self.error(el.pos, msg!(b"`data-hold` needs a `data-command`"));
        }
        let video = self.bytes(el.tag) == b"video";
        let target = self.attr(e, b"data-media");
        if media::is_verb(u32_at(rec, N_VERB)) {
            // A `media.*` command: its argument is the element it plays.
            match target {
                Some(t) if !video => {
                    let at = self.media[..self.nmedia]
                        .iter()
                        .position(|m| self.bytes(m.name) == self.bytes(t.val));
                    match at {
                        Some(k) if flags & F_HAS_ARG == 0 => {
                            let x = self.xconst(k as i32);
                            let off = self.put_expr(x);
                            put16(rec, N_ARG, off);
                            flags |= F_HAS_ARG;
                        }
                        Some(_) => self.error(
                            t.pos,
                            msg!(b"a `media.*` command's argument is its element (`data-media`): no `data-arg`"),
                        ),
                        None => self.error_span(t.pos, msg!(b"no media element is named "), t.val, b""),
                    }
                }
                _ => self.error(
                    el.pos,
                    msg!(b"a `media.*` command names the element it plays with `data-media`"),
                ),
            }
        } else if let (Some(t), false) = (target, video) {
            self.error(
                t.pos,
                msg!(b"`data-media` names a media element, or the one a `media.*` command plays"),
            );
        }
        if video {
            // Its frames are the session's video image.
            if u32_at(rec, N_IMAGE) != 0 {
                self.error(
                    el.pos,
                    msg!(b"a `<video>`'s pixels are its frames: no `data-image`"),
                );
            }
            put32(rec, N_IMAGE, fnv(b"video"));
            put32(rec, N_NAT_W, fnv(b"video.w"));
            put32(rec, N_NAT_H, fnv(b"video.h"));
        } else if el.kind == K_IMAGE && el.pic != NO {
            if u32_at(rec, N_IMAGE) != 0 {
                self.error(
                    el.pos,
                    msg!(b"a picture's pixels come from its SVG; it has no `data-image`"),
                );
            }
            rec[N_SOURCE] = IMG_PICTURE;
            put32(rec, N_IMAGE, el.pic as u32);
            let p = self.pics[el.pic as usize];
            // A session without `raster` decodes none: its driver draws the
            // list from buffers (`draw_bytes`) no image at natural size is
            // sure to fit.
            if p.raster
                && self.takes(
                    el.pos,
                    profile::CAP_RASTER,
                    msg!(b"a raster image; lay it out with `placeholders: images`"),
                )
            {
                // Its pixels: a resource the session has decoded,
                // one for each URL.
                let url = self.bytes(p.path);
                let k = (0..self.nres)
                    .find(|&k| {
                        self.res[k].dest == resource::dest::IMAGE
                            && self.bytes(self.res[k].url) == url
                    })
                    .unwrap_or(self.nres);
                if k >= MAX_RESOURCES {
                    self.error(
                        el.pos,
                        msg!(b"more images and media sources than an image names: sixteen resources at most"),
                    );
                } else {
                    if k == self.nres {
                        self.res[k] = Res {
                            dest: resource::dest::IMAGE,
                            url: p.path,
                        };
                        self.nres += 1;
                    }
                    rec[N_SOURCE] = IMG_RASTER;
                    put32(rec, N_NAT_W, k as u32);
                    let lazy = self
                        .attr(e, b"loading")
                        .is_some_and(|a| trim(self.bytes(a.val)).eq_ignore_ascii_case(b"lazy"));
                    if lazy {
                        self.lazy |= 1 << k;
                    } else {
                        self.eager |= 1 << k;
                    }
                }
            }
        } else if el.kind == K_IMAGE {
            if u32_at(rec, N_IMAGE) == 0 {
                self.error(
                    el.pos,
                    msg!(b"an `<img>` names its application image with `data-image`"),
                );
            }
            if let (Some(w), Some(h)) = (self.attr(e, b"data-width"), self.attr(e, b"data-height"))
            {
                put32(rec, N_NAT_W, fnv(self.bytes(w.val)));
                put32(rec, N_NAT_H, fnv(self.bytes(h.val)));
            }
        }
        if self.is_link(e) {
            flags |= self.link_binding(e, rec);
        }
        rec[N_FLAGS] = flags;
    }

    /// A link's record (`document::LINK`): its `href` in the strings, and
    /// the flag its argument (its node's index, written as the node is,
    /// `emit`) needs. A link in SVG is refused where the SVG is drawn.
    fn link_binding(&mut self, e: u16, rec: &mut [u8; NODE]) -> u8 {
        let Some(h) = self.attr(e, b"href") else {
            return 0;
        };
        if h.val.n as usize > MAX_HREF {
            self.error(
                h.pos,
                msg!(b"a link's `href` is at most 160 bytes in Prism"),
            );
            return 0;
        }
        if u32_at(rec, N_VERB) != 0 || u32_at(rec, N_IMAGE) != 0 {
            self.error(
                h.pos,
                msg!(b"a link is not also a command, a text field or an image"),
            );
            return 0;
        }
        let off = self.put_string(h.val);
        put32(rec, N_VERB, LINK);
        put32(rec, N_HREF, off as u32);
        put16(rec, N_HREF_LEN, h.val.n as u16);
        F_HAS_ARG
    }

    fn xnot(&mut self, x: X) -> X {
        let off = self.xl as u32;
        for k in 0..x.len {
            let v = self.xs[(x.off + k) as usize];
            self.xbyte(v);
        }
        self.xbyte(X_NOT);
        X {
            off,
            len: (self.xl.min(XS) as u32).saturating_sub(off),
            index: x.index,
        }
    }

    /// Write the image. Returns its length, or 0 when there were errors.
    /// Every node's bindings are checked even when earlier passes found
    /// errors, so one run reports them all; no image is written then.
    pub fn emit(&mut self) -> usize {
        if self.body == NO {
            return 0;
        }
        self.em.nlist = 0;
        self.em.rows_len = 0;
        self.em.nrow = 0;
        self.em.xs_len = 0;
        self.em.nx = 0;
        self.em.slen = 0;
        // Pre-order over body, templates included as K_EACH.
        let mut order = [NO; MAX_EL];
        let mut count = 0usize;
        self.preorder(self.body, &mut order, &mut count);
        let nodes_off = HEADER;
        if nodes_off + count * NODE > OUT / 2 {
            self.error(0, msg!(b"the image is too large"));
            return 0;
        }
        let (mut max_nodes, mut max_text, mut max_ext) = (0u32, 0u32, 0u32);
        let mut max_splits = 0u32;
        // What the image records (`document::H_CAPACITIES`), and which of
        // it is a floor (`H_OPEN`).
        let mut caps = [0u32; CAPACITIES];
        let mut open = 0u32;
        // The subtrees open at a node, by their ends: how deep it is.
        let mut above = fixed::Arr([0u16; 2 * MAX_DEPTH]);
        let mut depth = 0;
        // The matrices and origins `Tree::transform` holds apart, and the
        // animated ones, each its own.
        let mut mats = [([0i32; 10], [Sz::AUTO; 2]); MAX_GRADIENTS];
        let (mut nmats, mut moving) = (0, 0u32);
        // For the draw-list bound, by pre-order position: each node's own
        // text bytes, its instances, its box's operations, its subtree's
        // end, whether it is a block of text, and a decorated run's
        // operations per fragment.
        let mut own_text = [0u32; MAX_EL];
        let mut mults = [0u32; MAX_EL];
        let mut box_ops = [0u32; MAX_EL];
        let mut ends = [0u16; MAX_EL];
        let mut kinds = [0u8; MAX_EL];
        // A block of text that does not wrap has a line for each `<br>`
        // more than one; `brs` counts them, `wraps` says which blocks wrap.
        let mut brs = [0u8; MAX_EL];
        let mut wraps = [false; MAX_EL];
        // How many times more a node's text is drawn, its face emboldened
        // by striking it again (`inline.rs` `Run`).
        let mut struck = [0u8; MAX_EL];
        // The different gradients (`layout::Tree::gradient`).
        let mut grads = [(GRAD0, 0u8, [STOP0; MAX_STOPS]); MAX_GRADIENTS];
        let mut ngrads = 0;
        let mut shadows = [[SHADOW0; MAX_SHADOWS]; MAX_BOX_SHADOWS];
        let mut nshadows = 0;
        let mut cuts = [(CP_NONE, [Sz::AUTO; 5]); MAX_CLIP_SHAPES];
        let mut ncuts = 0;
        // What the profile's tree holds of each (`Profile::effect_entries`).
        let cap = (self.profile.effect_entries as usize)
            .min(MAX_GRADIENTS)
            .min(MAX_BOX_SHADOWS)
            .min(MAX_CLIP_SHAPES);
        for k in 0..count {
            let e = *fixed::at(&order[..], k);
            let el = self.els[e as usize];
            let mut rec = [0u8; NODE];
            rec[N_KIND] = el.kind;
            put16(&mut rec, N_SHOW, NO);
            put16(&mut rec, N_AUTOFOCUS, NO);
            put16(&mut rec, N_ARG, NO);
            // End: one past the last pre-order entry inside this subtree.
            let mut end = k + 1;
            while end < count && self.within(*fixed::at(&order[..], end), e) {
                end += 1;
            }
            put16(&mut rec, N_END, end as u16);
            while depth > 0 && above[depth - 1] as usize <= k {
                depth -= 1;
            }
            if depth < 2 * MAX_DEPTH {
                above[depth] = end as u16;
                depth += 1;
            }
            most(&mut caps, C_DEPTH, depth as u32);
            if el.kind == K_EACH {
                let list = self.attr(e, b"data-each");
                let max = self.attr(e, b"data-max");
                match (list, max) {
                    (Some(l), Some(m)) => {
                        put32(&mut rec, N_LIST, fnv(self.bytes(l.val)));
                        // A windowed list holds a window of its model list
                        // and instantiates what is in view: any length.
                        let windowed = self.windowed(e);
                        match int(self.bytes(m.val)) {
                            Some(v)
                                if v as usize > self.profile.max_items
                                    && v <= 0xFFFF
                                    && !windowed =>
                            {
                                self.over_profile(
                                    m.pos,
                                    msg!(b"`data-max` is more items than a model list holds"),
                                    v as u32,
                                    self.profile.max_items,
                                );
                            }
                            Some(v) if (1..=0xFFFF).contains(&v) => {
                                put16(&mut rec, N_MAX, v as u16);
                                if windowed {
                                    open |= WINDOWED;
                                } else {
                                    most(&mut caps, C_ITEMS, v as u32);
                                }
                            }
                            _ => self.error(m.pos, msg!(b"`data-max` is a count, 1 or more")),
                        }
                    }
                    _ => self.error(
                        el.pos,
                        msg!(b"a `<template>` is `data-each=\"<list>\"` with a `data-max` bound"),
                    ),
                }
            } else {
                if el.row_count > 255 {
                    self.error(el.pos, msg!(b"too many rules apply to this element"));
                }
                rec[N_ROW_COUNT] = el.row_count.min(255) as u8;
                put16(&mut rec, N_FIRST_ROW, self.em.nlist as u16);
                for r in 0..el.row_count.min(255) as usize {
                    let row = self.rows[el.row_first as usize + r];
                    self.put_row(&row);
                }
                if (el.kind == K_TEXT || el.kind == K_RUN) && el.has_text {
                    self.check_text(e, el.text);
                    let off = self.put_string(el.text);
                    rec[N_TEXT_KIND] = T_STATIC;
                    put32(&mut rec, N_TEXT, off as u32);
                    put16(&mut rec, N_TEXT_LEN, el.text.n as u16);
                }
            }
            self.bidi_levels(e, &mut rec);
            self.bindings(e, &mut rec);
            if rec[N_TEXT_KIND] > T_STATIC && self.font_ranged(el.font_ix) {
                self.error(
                    el.pos,
                    msg!(b"bound text in a font with a `unicode-range` face (Prism checks static text against it)"),
                );
            }
            // Focus would reach it (`vis.rs`).
            if u32_at(&rec, N_VERB) != 0 && el.vis & vis::VIS_HIDDEN != 0 {
                self.error(
                    el.pos,
                    msg!(b"an interactive element (a link, a control or a command) under `visibility: hidden` is not admitted yet: focus would reach it"),
                );
            }
            if u32_at(&rec, N_VERB) == LINK {
                // A link's argument is its own node: where its `href` is.
                let x = self.xconst(k as i32);
                let off = self.put_expr(x);
                put16(&mut rec, N_ARG, off);
            }
            if el.kind == K_EACH && self.windowed(e) {
                rec[N_FLAGS] |= F_WINDOWED;
            }
            if el.kind == K_RUN {
                rec[N_CUT] = el.cut;
                // A line break is no box to report either.
                if el.anon || el.is_br {
                    rec[N_FLAGS] |= F_ANON;
                }
                if el.is_br {
                    rec[N_FLAGS] |= F_BREAK;
                }
            }
            rec[N_FLAGS] |= match el.st_position {
                P_RELATIVE | P_STICKY => F_RELATIVE,
                P_ABSOLUTE | P_FIXED => F_ABSOLUTE,
                _ => 0,
            };
            rec[N_POSITION] = match el.st_position {
                P_FIXED => NP_FIXED,
                P_STICKY => NP_STICKY,
                P_ABSOLUTE if self.inline_static(e) => NP_INLINE,
                _ => 0,
            };
            if el.wrap {
                rec[N_FLAGS] |= F_ANON;
            }
            if el.kind == K_TEXT && rec[N_TEXT_KIND] == T_NONE {
                rec[N_TEXT_KIND] = T_STATIC;
            }
            // Admission: each node counts once per instance of every
            // template around it.
            // A windowed template counts once: how many of its items are
            // instantiated follows the surface, not `data-max`.
            let mut mult = 1u32;
            let mut t = el.tmpl;
            while t != NO {
                let m = if self.windowed(t) {
                    1
                } else {
                    self.attr(t, b"data-max")
                        .and_then(|a| int(self.bytes(a.val)))
                        .unwrap_or(1)
                        .max(1)
                };
                mult = mult.saturating_mul(m as u32);
                t = self.els[t as usize].tmpl;
            }
            if el.kind != K_EACH {
                max_nodes = max_nodes.saturating_add(mult);
                let text = match rec[N_TEXT_KIND] {
                    T_STATIC => u16_at(&rec, N_TEXT_LEN) as u32,
                    T_MODEL => VALUE_TEXT,
                    T_FIELD => self.profile.item_text as u32,
                    T_EXPR => 11,
                    _ => 0,
                };
                max_text = max_text.saturating_add(mult.saturating_mul(text));
                let (r0, rn) = (el.row_first as usize, el.row_count as usize);
                if self.rows[r0..r0 + rn].iter().any(|r| row_ext(r)) {
                    max_ext = max_ext.saturating_add(mult);
                }
                // A block of text in a block flow with a background or
                // border, under any condition, paints its box and text
                // apart: a second paint-order entry.
                let p = self.layout_parent(e);
                let in_flow = p == NO
                    || !matches!(
                        self.els[p as usize].kind,
                        K_ROW | K_COLUMN | K_GRID | K_STACK
                    );
                let decorated = self.rows[r0..r0 + rn].iter().any(|r| {
                    (r.mask & M_BG != 0 && r.bg[3] != 0)
                        || (r.mask & M_BORDER != 0 && r.border.v.iter().any(|&w| w != 0))
                        || (r.mask & M_GRADIENT != 0 && r.grad_n != 0)
                });
                if el.kind == K_TEXT && in_flow && el.st_position == P_STATIC && decorated {
                    max_splits = max_splits.saturating_add(mult);
                }
                // A flex container's items, and the boxes a block places.
                if matches!(el.kind, K_ROW | K_COLUMN | K_BLOCK) {
                    let n = self.flex_items(e, el.kind == K_BLOCK);
                    most(&mut caps, C_FLEX, n);
                }
                if rec[N_TEXT_KIND] == T_FIELD {
                    caps[C_ITEM_TEXT] = text;
                }
                // An application image a template instance, or one.
                if el.kind == K_IMAGE
                    && !matches!(rec[N_SOURCE], IMG_PICTURE | IMG_RASTER)
                    && u32_at(&rec, N_IMAGE) != 0
                {
                    let own = rec[N_FLAGS] & F_INDEXED_IMAGE != 0;
                    caps[C_IMAGES] = caps[C_IMAGES].saturating_add(if own { mult } else { 1 });
                    if caps[C_IMAGES] > self.profile.max_images as u32 {
                        open |= 1 << C_IMAGES;
                    }
                }
                let rows = fixed::at(&self.rows, r0..r0 + rn);
                let rounded = rows
                    .iter()
                    .any(|r| r.mask & M_RADIUS != 0 && r.radius.v != [0; 4]);
                let clips = rows
                    .iter()
                    .any(|r| r.mask & M_CLIP != 0 && r.flags & RF_CLIP != 0);
                let bg = rows.iter().any(|r| r.mask & M_BG != 0 && r.bg[3] != 0) as u32;
                let border = rows
                    .iter()
                    .any(|r| r.mask & M_BORDER != 0 && r.border.v.iter().any(|&w| w != 0))
                    as u32;
                own_text[k] = text;
                brs[k] = el.is_br as u8;
                let font = *fixed::at(&self.f.table[..], el.font_ix as usize);
                if font.bold != 0 && font.bold & BOLD_PACKS == 0 {
                    let most = (*fixed::at(&self.f.scales[..], ..self.f.nscales))
                        .iter()
                        .fold(8, |a, &s| a.max(s as i32));
                    let ppem = (font.size / FX * most + 4) / 8;
                    struck[k] = ((ppem + 24) / 48).clamp(1, 8) as u8;
                }
                // `pre` keeps a model's newlines: as wrapping, a line a byte.
                let ws = self.eff_ws(e);
                wraps[k] =
                    el.kind == K_TEXT && ws != WS_NOWRAP && ws != WS_PRESERVE_SPACES | WS_NOWRAP;
                mults[k] = mult;
                // A gradient is a paint and a fill per tile of the
                // padding box the border box shows: up to nine.
                let grad = 9 * rows
                    .iter()
                    .any(|r| r.mask & M_GRADIENT != 0 && r.grad_n != 0)
                    as u32;
                if grad != 0 {
                    for j in r0..r0 + rn {
                        let r = self.rows[j];
                        if r.mask & M_GRADIENT == 0 || r.grad_n == 0 {
                            continue;
                        }
                        let op = match r.grad_geo.kind & 3 {
                            GK_LINEAR => vd::OP_GRADIENT_LINEAR,
                            GK_RADIAL => vd::OP_GRADIENT_RADIAL,
                            GK_IMAGE => vd::OP_PATTERN,
                            _ => vd::OP_GRADIENT_SWEEP,
                        };
                        if !self.draws(op as _) {
                            self.consumer_lacks(
                                el.pos,
                                op as _,
                                msg!(b"a gradient is drawn as a paint"),
                            );
                        }
                        let need = gradient_need(&r);
                        most(&mut caps, C_STOPS, need);
                        if need > self.profile.gradient_stops as u32 {
                            self.over_profile(
                                el.pos,
                                msg!(b"a gradient paints with more stops (its colour hints nine each) than its draw consumer takes"),
                                need,
                                self.profile.gradient_stops as usize,
                            );
                        }
                    }
                    for j in r0..r0 + rn {
                        let r = &self.rows[j];
                        let g = (r.grad_geo, r.grad_n, r.grad);
                        if r.mask & M_GRADIENT != 0
                            && r.grad_n != 0
                            && !(*fixed::at(&grads[..], ..ngrads)).contains(&g)
                        {
                            if ngrads == cap {
                                self.over_profile(
                                    el.pos,
                                    msg!(b"a document draws more different gradients than its tree holds"),
                                    ngrads as u32 + 1,
                                    cap,
                                );
                            } else {
                                (*fixed::at_mut(&mut grads[..], ngrads)) = g;
                                ngrads += 1;
                            }
                        }
                    }
                }
                // A group opens and closes (and a transform sets its
                // matrix); a shadow is drawn in up to four bands.
                let mut fx = 0;
                for j in r0..r0 + rn {
                    let f = self.rows[j].fx;
                    if self.rows[j].mask & M_EFFECT == 0 {
                        continue;
                    }
                    fx = fx.max(
                        2 * (f.set & EF_OPACITY != 0) as u32
                            + 3 * (f.set & (EF_TRANSFORM | EF_CLIP) != 0) as u32
                            + 4 * f.nshadow as u32,
                    );
                    let cut = (f.clip_kind, f.clip);
                    if f.set & EF_CLIP != 0
                        && f.clip_kind != CP_NONE
                        && !(*fixed::at(&cuts[..], ..ncuts)).contains(&cut)
                    {
                        if ncuts == cap {
                            self.over_profile(
                                el.pos,
                                msg!(b"a document cuts more different `clip-path` shapes than its tree holds"),
                                ncuts as u32 + 1,
                                cap,
                            );
                        } else {
                            (*fixed::at_mut(&mut cuts[..], ncuts)) = cut;
                            ncuts += 1;
                        }
                    }
                    if f.nshadow != 0
                        && !(*fixed::at(&shadows[..], ..nshadows)).contains(&f.shadows)
                    {
                        if nshadows == cap {
                            self.over_profile(
                                el.pos,
                                msg!(b"a document casts more different `box-shadow`s than its tree holds"),
                                nshadows as u32 + 1,
                                cap,
                            );
                        } else {
                            (*fixed::at_mut(&mut shadows[..], nshadows)) = f.shadows;
                            nshadows += 1;
                        }
                    }
                }
                let rows = fixed::at(&self.rows, r0..r0 + rn);
                // The matrix and origin it shows: its own when animated, one
                // for each way its conditions fall, or one shared with
                // what shows the same.
                if el.any_fx & EF_TRANSFORM != 0 {
                    let (mut of, mut ways, mut timed) = (EFFECT0, 0, false);
                    for r in rows {
                        timed |= r.mask & M_TIME != 0;
                        let set = r.fx.set & (EF_TRANSFORM | EF_ORIGIN);
                        if r.mask & M_EFFECT == 0 || set == 0 {
                            continue;
                        }
                        ways += r.cond.is_some() as u32;
                        if set & EF_TRANSFORM != 0 {
                            of.m = r.fx.m;
                        }
                        if set & EF_ORIGIN != 0 {
                            of.origin = r.fx.origin;
                        }
                    }
                    let of = (of.m, of.origin);
                    if timed || ways != 0 {
                        let ways = if timed { 31 } else { ways.min(31) };
                        moving = moving.saturating_add(mult.min(1 << ways));
                    } else if of.0 != EFFECT0.m && !(*fixed::at(&mats[..], ..nmats)).contains(&of) {
                        if nmats < MAX_GRADIENTS {
                            (*fixed::at_mut(&mut mats[..], nmats)) = of;
                            nmats += 1;
                        } else {
                            moving = moving.saturating_add(1);
                        }
                    }
                }
                // Lines drawn a dash, a dot or a wave at a time.
                if rows.iter().any(|r| {
                    r.mask & M_BORDER != 0 && r.border_set >> 4 != 0
                        || r.mask & M_DECOR != 0 && r.decor.dash != 0
                }) {
                    open |= 1 << C_OPS;
                }
                box_ops[k] = bg + 4 * border + (el.kind == K_IMAGE) as u32 + grad + fx;
                ends[k] = end as u16;
                kinds[k] = el.kind;
                if text > 0 {
                    self.needs |= profile::CAP_TEXT;
                    if !self.profile.has(profile::CAP_TEXT) {
                        self.lacks(el.pos, profile::CAP_TEXT, msg!(b"it draws no text"));
                    }
                    // A glyph run is drawn under a clip to its line.
                    if !self.draws(vd::OP_GLYPHS) {
                        self.consumer_lacks(
                            el.pos,
                            vd::OP_GLYPHS,
                            msg!(b"text is drawn as glyphs"),
                        );
                    } else if !self.draws(vd::OP_CLIP_RECT) {
                        self.consumer_lacks(
                            el.pos,
                            vd::OP_CLIP_RECT,
                            msg!(b"a run of text is drawn clipped to its line"),
                        );
                    }
                }
                // Backgrounds, borders and images, by the operation each
                // is drawn with.
                let fill = if rounded {
                    vd::OP_FILL_RRECT
                } else {
                    vd::OP_FILL_RECT
                };
                if bg != 0 && !self.draws(fill) {
                    let what: &[u8] = if rounded {
                        msg!(b"a rounded background")
                    } else {
                        b"a background"
                    };
                    self.consumer_lacks(el.pos, fill, what);
                }
                if border != 0 && !self.draws(vd::OP_BORDER) {
                    self.consumer_lacks(el.pos, vd::OP_BORDER, b"a border");
                }
                if el.kind == K_IMAGE && !self.draws(vd::OP_PIXMAP) {
                    self.consumer_lacks(
                        el.pos,
                        vd::OP_PIXMAP,
                        msg!(b"an image is drawn as a pixmap"),
                    );
                }
                if clips && !self.draws(vd::OP_CLIP_RECT) {
                    self.consumer_lacks(
                        el.pos,
                        vd::OP_CLIP_RECT,
                        msg!(b"a box that clips its content"),
                    );
                }
            }
            let o = nodes_off + k * NODE;
            copy(&mut self.out[o..o + NODE], &rec);
        }
        // The draw list: every box's background, borders and image; for a
        // block of text, a glyph for each byte of its text and an ellipsis,
        // and a glyph run for each glyph and each line (a run breaks at a
        // line or a change of face, size or colour); for an inline run with
        // a background or border, that box again on each line it reaches,
        // which is no more lines than items in it; and the focus ring.
        //
        // Shaping: every character of a block of text, and each element in
        // it at its start and at its end (its margin, border and padding),
        // over the whole tree at once (`inline::MAX_SHAPED`).
        let fits = |v: u64| v.min(u32::MAX as u64) as u32;
        let (mut ops, mut glyphs, mut shaped) = (4u64, 0u64, 0u64);
        // What striking faces again adds to the record: admission here
        // does not count it.
        let (mut more_ops, mut more_glyphs) = (0u64, 0u64);
        let faces = self.f.npacks.max(1) as u64;
        // The block of text the runs being visited are in, its lines, and
        // whether its levels were resolved (`levels.rs`).
        let (mut root_end, mut root_lines, mut root_bidi) = (0usize, 1u64, false);
        for k in 0..count {
            let m = (*fixed::at(&mults[..], k)) as u64;
            ops += m * box_ops[k] as u64;
            let range = k..ends[k] as usize;
            let sub: u64 = range
                .clone()
                .map(|j| (*fixed::at(&own_text[..], j)) as u64)
                .sum();
            let runs = range
                .clone()
                .filter(|&j| (*fixed::at(&kinds[..], j)) == K_RUN)
                .count() as u64;
            if kinds[k] == K_TEXT {
                let lines = if wraps[k] {
                    sub + 1
                } else {
                    1 + range
                        .clone()
                        .map(|j| (*fixed::at(&brs[..], j)) as u64)
                        .sum::<u64>()
                };
                let o = nodes_off + k * NODE + N_LEVELS;
                let bidi = self.out[o] | self.out[o + 1] != 0;
                (root_end, root_lines, root_bidi) = (ends[k] as usize, lines, bidi);
                // What is struck again, each time a run and its glyphs,
                // and perhaps an ellipsis a line.
                let (mut bold, mut times) = (0u64, 0u64);
                for j in range.clone() {
                    let s = struck[j] as u64;
                    bold += s * own_text[j] as u64;
                    times = times.max(s);
                }
                glyphs += m * (sub + lines);
                more_glyphs += m * (bold + times * lines);
                let items = sub + 2 * (ends[k] as usize - k) as u64;
                shaped += m * items;
                most(&mut caps, C_SEGMENT, fits(items));
                // A glyph run per line and style, at most one a glyph; and
                // an ellipsis a line.
                ops += m * ((2 * sub + 1).min(lines * (runs + 1) * faces) + lines);
                more_ops += m
                    * ((2 * bold + times).min(times * lines * (runs + 1) * faces) + times * lines);
                // Its inline boxes and atomic inlines, each placed in a
                // slot of its own (`inline::place_runs`); an atomic
                // inline's own boxes take none.
                let (mut j, mut slots) = (k + 1, 0u64);
                while j < ends[k] as usize {
                    slots += (*fixed::at(&mults[..], j)) as u64;
                    j = if matches!(kinds[j], K_RUN | K_EACH) {
                        j + 1
                    } else {
                        ends[j] as usize
                    };
                }
                if slots > MAX_RUNS as u64 {
                    let pos = self.els[order[k] as usize].pos;
                    self.over_profile(pos, msg!(b"a block of text may place more inline boxes and atomic inlines than a tree holds"), slots.min(u32::MAX as u64) as u32, MAX_RUNS);
                }
            } else if kinds[k] == K_RUN && box_ops[k] > 0 && k < root_end {
                // A box is split per bidi run in a resolved paragraph:
                // a fragment an item at most, not a line.
                let fragments = (sub + 2 * runs).max(1);
                let fragments = if root_bidi {
                    fragments
                } else {
                    fragments.min(root_lines)
                };
                ops += m * box_ops[k] as u64 * fragments;
            }
        }
        // Admission against the profile: at every template's `data-max`
        // the instance must fit the session's tree.
        let at = self.els[self.body as usize].pos;
        let p = self.profile;
        if max_nodes as usize > p.max_nodes {
            self.over_profile(at, msg!(b"at its templates' `data-max` bounds the document may need more nodes than a tree holds"), max_nodes, p.max_nodes);
        }
        if max_text as usize > p.max_text {
            self.over_profile(at, msg!(b"at its templates' `data-max` bounds the document may need more text bytes than a tree holds"), max_text, p.max_text);
        }
        if ops > p.max_ops as u64 {
            self.over_profile(at, msg!(b"at its templates' `data-max` bounds the document may need more draw operations in a frame than a session holds"), fits(ops), p.max_ops);
        }
        if glyphs > p.max_glyphs as u64 {
            self.over_profile(at, msg!(b"at its templates' `data-max` bounds the document may need more glyphs in a frame than a session draws"), fits(glyphs), p.max_glyphs);
        }
        if shaped > p.max_shaped as u64 {
            self.over_profile(at, msg!(b"at its templates' `data-max` bounds the document may shape more characters than a tree holds"), fits(shaped), p.max_shaped);
        }
        if max_splits as usize > p.max_splits {
            self.over_profile(at, msg!(b"at its templates' `data-max` bounds the document may have more blocks of text with backgrounds or borders in block flows than a tree paints in CSS's order"), max_splits, p.max_splits);
        }
        if max_ext as usize > p.max_ext {
            self.over_profile(at, msg!(b"at its templates' `data-max` bounds the document may need more boxes with edges or limits than a tree holds"), max_ext, p.max_ext);
        }
        if self.f.npacks > 0 && !p.has(profile::CAP_TEXT) {
            self.over_profile(
                u32::MAX,
                msg!(b"`fonts` names glyph packs"),
                self.f.npacks as u32,
                0,
            );
        } else if self.f.npacks > 1
            && !self.takes(
                u32::MAX,
                profile::CAP_FALLBACK,
                msg!(b"`fonts` names more than one glyph pack"),
            )
        {
        } else if self.f.npacks > p.max_faces {
            self.over_profile(
                u32::MAX,
                msg!(b"`fonts` names more glyph packs than a session loads"),
                self.f.npacks as u32,
                p.max_faces,
            );
        }
        // A session loads every pack the image names, drawn from or not.
        if self.errors == 0 && self.f.pictured() {
            self.takes(
                u32::MAX,
                profile::CAP_RUN_PICTURES,
                msg!(b"a glyph pack of pictures (`format: picture`, COLR)"),
            );
        }
        // Scrolls snap (`Tree::snap_all`) where something that scrolls has
        // a type and something has an alignment.
        self.snap_type |= self.viewport & (VP_SNAP_X | VP_SNAP_Y) != 0;
        if let Some(at) = self.snap_align.filter(|_| self.snap_type) {
            self.takes(at, profile::CAP_SNAP, msg!(b"it does not snap scrolls"));
        }
        // At one ratio, only 1x is built.
        if p.max_scale == 1 && (self.f.nscales != 1 || self.f.scales[0] != 8) {
            self.err(u32::MAX);
            self.dw(b"the `");
            self.dw(profile::name(&p));
            self.dm(msg!(
                b"` profile draws at one device pixel ratio, 1x: `scales` names others\n"
            ));
        }
        for k in 0..self.f.nscales {
            // Eighths against whole ratios.
            let v = (*fixed::at(&self.f.scales[..], k)) as i32;
            if v > p.max_scale * 8 {
                self.over_profile(
                    u32::MAX,
                    msg!(b"`scales` names a device pixel ratio above the largest a session draws (in eighths)"),
                    v as u32,
                    p.max_scale as usize * 8,
                );
            }
        }
        if self.errors > 0 {
            return 0;
        }
        // The media elements' names and sources, among the strings.
        let mut mrec = [[0u8; MEDIA]; MAX_MEDIA];
        for (k, r) in mrec.iter_mut().enumerate().take(self.nmedia) {
            let m = self.media[k];
            r[0] = m.flags;
            r[1] = m.first;
            r[2] = m.sources;
            let at = self.put_string(m.name);
            put32(r, 4, at as u32);
            put16(r, 8, m.name.n as u16);
            let at = self.put_string(m.src);
            put32(r, 10, at as u32);
            put16(r, 14, m.src.n as u16);
        }
        let mut rrec = [[0u8; RESOURCE]; MAX_RESOURCES];
        for (k, r) in rrec.iter_mut().enumerate().take(self.nres) {
            *r = self.resource_record(k);
        }
        // Sections after the nodes: row list, rows, expressions, strings.
        let list_off = nodes_off + count * NODE;
        let rows_off = list_off + self.em.nlist * 2;
        let exprs_off = rows_off + self.em.rows_len;
        let strings_off = exprs_off + self.em.xs_len;
        let fonts_off = (strings_off + self.em.slen + 3) & !3;
        let fonts_len = 4 + self.f.npacks * 32 + self.f.ntable * FONT;
        let pictures_off = (fonts_off + fonts_len + 3) & !3;
        let vectors_off = (pictures_off + self.pic_len + 3) & !3;
        let media_off = (vectors_off + self.vec_len + 3) & !3;
        let media_len = if self.nmedia > 0 || self.nres > 0 {
            4 + self.nmedia * MEDIA + self.nres * RESOURCE
        } else {
            0
        };
        let (mut pg, mut psec) = ([0u8; H_CAPACITIES - H_PAGE], [0u8; pages::PAGES_SECTION]);
        let pages_off = (media_off + media_len + 3) & !3;
        let pages_len = self.page_header(fixed::at(&order, ..count), &mut pg, &mut psec);
        let total = pages_off + pages_len;
        if total > OUT {
            self.error(0, msg!(b"the image is too large"));
            return 0;
        }
        if total > self.profile.doc_bytes {
            self.over_profile(
                u32::MAX,
                msg!(b"the image is larger than a session holds, in bytes"),
                total as u32,
                self.profile.doc_bytes,
            );
            return 0;
        }
        for k in 0..self.em.nlist {
            let v = *fixed::at(&self.em.list[..], k);
            put16(&mut self.out, list_off + 2 * k, v);
        }
        copy(
            &mut self.out[rows_off..exprs_off],
            fixed::at(&self.em.rows, ..self.em.rows_len),
        );
        copy(
            &mut self.out[exprs_off..strings_off],
            fixed::at(&self.em.xs, ..self.em.xs_len),
        );
        copy(
            &mut self.out[strings_off..strings_off + self.em.slen],
            fixed::at(&self.em.strings, ..self.em.slen),
        );
        let mut fonts = [0u8; 4 + MAX_FACES * 32 + MAX_FONTS * FONT];
        let n = self.fonts_section(&mut fonts);
        copy(
            &mut self.out[fonts_off..fonts_off + fonts_len],
            fixed::at(&fonts, ..n),
        );
        for b in &mut self.out[fonts_off + fonts_len..pictures_off] {
            *b = 0;
        }
        let pl = self.pic_len;
        copy(
            &mut self.out[pictures_off..pictures_off + pl],
            fixed::at(&self.pic_out, ..pl),
        );
        for b in &mut self.out[pictures_off + pl..vectors_off] {
            *b = 0;
        }
        let vl = self.vec_len;
        copy(
            &mut self.out[vectors_off..vectors_off + vl],
            fixed::at(&self.vec_out, ..vl),
        );
        for b in &mut self.out[vectors_off + vl..total] {
            *b = 0;
        }
        if media_len > 0 {
            self.out[media_off] = self.nmedia as u8;
            self.out[media_off + 1] = self.nres as u8;
            for (k, r) in mrec.iter().enumerate().take(self.nmedia) {
                let at = media_off + 4 + k * MEDIA;
                copy(&mut self.out[at..at + MEDIA], r);
            }
            for (k, r) in rrec.iter().enumerate().take(self.nres) {
                let at = media_off + 4 + self.nmedia * MEDIA + k * RESOURCE;
                copy(&mut self.out[at..at + RESOURCE], r);
            }
        }
        copy(
            &mut self.out[pages_off..total],
            fixed::at(&psec, ..pages_len),
        );
        // The floats of one formatting context: each context's among its
        // subtree, an instance of it apart.
        box_ops = [0; MAX_EL];
        for k in 0..count {
            let e = *fixed::at(&order[..], k);
            if self.els[e as usize].any_float == 0 {
                continue;
            }
            let mut r = e;
            loop {
                let p = self.layout_parent(r);
                if p == NO {
                    break;
                }
                r = p;
                if !self.in_flow_of(r as usize) {
                    break;
                }
            }
            if let Some(j) = order[..k].iter().position(|&o| o == r) {
                let n = fixed::at_mut(&mut box_ops[..], j);
                let each = fixed::at(&mults[..], k).checked_div(*fixed::at(&mults[..], j));
                *n = n.saturating_add(each.unwrap_or(1));
                most(&mut caps, C_FLOATS, *n);
            }
        }
        caps[C_NODES] = max_nodes;
        caps[C_TEXT] = max_text;
        caps[C_EXT] = max_ext;
        caps[C_SPLITS] = max_splits;
        caps[C_OPS] = fits(ops + more_ops);
        caps[C_GLYPHS] = fits(glyphs + more_glyphs);
        caps[C_EFFECTS] = (nmats as u32)
            .saturating_add(moving)
            .max(ngrads.max(nshadows).max(ncuts) as u32);
        caps[C_FACES] = self.f.npacks as u32;
        caps[C_FONTS] = self.f.ntable as u32;
        caps[C_SHAPED] = fits(shaped);
        // The store keeps the last images sent, so a document may show
        // more in turn; and it has no say in their size: what the profile
        // holds of each.
        if caps[C_IMAGES] != 0 {
            caps[C_IMAGES] = caps[C_IMAGES].min(p.max_images as u32);
            caps[C_IMAGE_SIDE] = p.image_side as u32;
        }
        caps[C_MEDIA] = self.nmedia as u32;
        caps[C_DOC_BYTES] = total as u32;
        // What nothing above refuses with a place of its own.
        for (k, &v) in caps.iter().enumerate() {
            let most = *fixed::at(&self.held, k);
            if v > most {
                self.err(at);
                self.dw(b"the document needs `");
                self.dw(profile::capacity_name(k));
                self.dw(b"` ");
                self.dnum(v);
                self.dw(b"; the session holds ");
                self.dnum(most);
                self.dw(b"\n");
            }
        }
        if self.errors > 0 {
            return 0;
        }
        let h = &mut self.out[..HEADER];
        h.fill(0);
        fixed::put(h, 0, &MAGIC);
        fixed::put(h, H_CLEAR, &self.clear);
        fixed::put(h, H_FOCUS, &self.focus);
        put32(h, H_FOCUS_WIDTH, self.focus_w as u32);
        put16(h, H_NODE_COUNT, count as u16);
        put16(h, H_ROW_COUNT, self.em.nlist as u16);
        put32(h, H_NODES, nodes_off as u32);
        put32(h, H_ROW_LIST, list_off as u32);
        put32(h, H_ROWS, rows_off as u32);
        put32(h, H_ROWS_LEN, self.em.rows_len as u32);
        put32(h, H_EXPRS, exprs_off as u32);
        put32(h, H_EXPRS_LEN, self.em.xs_len as u32);
        put32(h, H_STRINGS, strings_off as u32);
        put32(h, H_STRINGS_LEN, self.em.slen as u32);
        put32(h, H_NEEDS, self.needs);
        put32(h, H_OPEN, open);
        for (k, &v) in caps.iter().enumerate() {
            put32(h, H_CAPACITIES + 4 * k, v);
        }
        put32(h, H_FONTS, fonts_off as u32);
        put32(h, H_FONTS_LEN, fonts_len as u32);
        h[H_VIEWPORT] = self.viewport;
        // Its margin below moves nothing (as the reference browser: the viewport scrolls
        // to `html`'s border box).
        for (k, &m) in self.root_margin.iter().enumerate() {
            let m = if k == 2 { 0 } else { m };
            put32(h, H_ROOT_MARGIN + 4 * k, (m + self.root_pad[k]) as u32);
        }
        fixed::put(h, H_PAGE, &pg);
        put32(h, H_PAGES, if pages_len > 0 { pages_off as u32 } else { 0 });
        for k in 0..self.f.nscales.min(MAX_SCALES) {
            h[H_SCALES + k] = self.f.scales[k].min(255) as u8;
        }
        put32(h, H_PICTURES, pictures_off as u32);
        put32(h, H_PICTURES_LEN, self.pic_len as u32);
        put32(h, H_VECTORS, vectors_off as u32);
        put32(h, H_VECTORS_LEN, self.vec_len as u32);
        put32(h, H_MEDIA, media_off as u32);
        put32(h, H_MEDIA_LEN, media_len as u32);
        self.out_len = total;
        total
    }

    /// The `color` element `e` has under every condition, or `None` when a
    /// condition changes it: what an SVG's `currentColor` is.
    fn static_color(&mut self, e: u16) -> Option<[u8; 4]> {
        self.static_col(e).map(colour::bytes)
    }

    /// `static_color` unrounded (`colour::Col`).
    fn static_col(&mut self, e: u16) -> Option<colour::Col> {
        let mut chain = [NO; MAX_DEPTH];
        let mut nc = 0;
        let mut varies = false;
        let mut p = e;
        while p != NO && nc < MAX_DEPTH {
            let el = self.els[p as usize];
            if el.kind != K_EACH && (!el.skip || el.contents) {
                chain[nc] = p;
                nc += 1;
            }
            // An animated `color` is not static: what reads it as
            // `currentColor` would stay put while the reference browser's moves.
            varies |= el.fg_anim;
            p = self.fg_parent(p);
        }
        let mut c = colour::BLACK;
        let mut ms = [Match {
            spec: 0,
            order: 0,
            rule: 0,
            cond: Cond::True,
        }; MAX_MATCH];
        for k in (0..nc).rev() {
            let pc = c;
            let n = self.matches(*fixed::at(&chain[..], k), &mut ms);
            for m in fixed::at(&ms, ..n) {
                let rule = self.rules[m.rule as usize];
                for d in rule.decl..rule.decl + rule.ndecl {
                    let decl = self.decls[d as usize];
                    if self.bytes(decl.prop) != b"color" {
                        continue;
                    }
                    if let Some(col) = colour::fg_word(self.bytes(decl.val), pc) {
                        if m.cond == Cond::True {
                            c = col;
                        } else {
                            varies = true;
                        }
                    }
                }
            }
        }
        if varies {
            None
        } else {
            Some(c)
        }
    }

    /// `color: v` on element `e` as drawn: a colour, or `currentColor`,
    /// a CSS-wide keyword or a colour function of `currentColor`, which
    /// take the parent's colour where it is static.
    fn fg_at(&mut self, e: u16, v: &[u8]) -> Option<[u8; 4]> {
        if let Some(c) = color(v) {
            return Some(c);
        }
        let p = self.inh_parent(e);
        let pc = if p == NO {
            colour::BLACK
        } else {
            self.static_col(p)?
        };
        colour::fg_word(v, pc).map(colour::bytes)
    }

    /// `background-color: v` on element `e` as drawn: a colour, or one of
    /// `currentColor` (the element's static colour), `initial`, `unset`,
    /// or `inherit` (the parent's value where it is set under no
    /// condition, `currentColor` in it then the element's).
    fn bg_keyword(&mut self, e: u16, v: &[u8]) -> Option<[u8; 4]> {
        let mut vb = [0u8; 256];
        let mut vn = v.len().min(256);
        fixed::put(&mut vb, 0, fixed::at(v, ..vn));
        let mut up = e;
        let mut ms = [Match {
            spec: 0,
            order: 0,
            rule: 0,
            cond: Cond::True,
        }; MAX_MATCH];
        let mut depth = 0;
        while vb[..vn].eq_ignore_ascii_case(b"inherit") {
            up = self.els[up as usize].dparent;
            depth += 1;
            if up == NO || depth > 8 {
                return None;
            }
            let n = self.matches(up, &mut ms);
            let mut won: Option<Span> = None;
            for m in fixed::at(&ms, ..n) {
                let rule = self.rules[m.rule as usize];
                for d in rule.decl..rule.decl + rule.ndecl {
                    let decl = self.decls[d as usize];
                    let p = self.bytes(decl.prop);
                    if p == b"background" && color(self.bytes(decl.val)).is_none() {
                        return None;
                    }
                    if p == b"background" || p == b"background-color" {
                        if m.cond != Cond::True {
                            return None;
                        }
                        won = Some(decl.val);
                    }
                }
            }
            let Some(w) = won else {
                return Some([0; 4]);
            };
            let w = self.bytes(w);
            vn = w.len().min(256);
            fixed::put(&mut vb, 0, fixed::at(w, ..vn));
        }
        let v = fixed::at(&vb, ..vn);
        if v.eq_ignore_ascii_case(b"initial") || v.eq_ignore_ascii_case(b"unset") {
            return Some([0; 4]);
        }
        let cur = self.static_col(e)?;
        colour::colour(v, Some(cur)).ok().map(colour::bytes)
    }

    /// Broken picture `k` (`pic_broken`) as the SVG the reference browser's
    /// broken-image box draws: its size the
    /// rules' or attributes', else a side the other one (ratio 1), else
    /// 24 x 24 (0 x 0 for `alt=""`); a one-pixel recessed border (top and
    /// left #4c4c4c, right and bottom #b2b2b2, the corners they share
    /// theirs) where both sides are at least 2 px; with no `alt`, the
    /// 16 x 16 icon at (4, 4), cut to the box less 4 px a side. False when
    /// it does not fit (refused).
    fn broken_svg(&mut self, k: usize) -> bool {
        let e = self.pics[k].el;
        let el = self.els[e as usize];
        let attr_fx = |c: &C, name: &[u8]| -> Option<i32> {
            let a = c.attr(e, name)?;
            let v = trim(c.bytes(a.val));
            px_fx(v).or_else(|| int(v).filter(|&n| n >= 0).map(|n| n * FX))
        };
        let w = el.pic_w.or_else(|| attr_fx(self, b"width"));
        let h = el.pic_h.or_else(|| attr_fx(self, b"height"));
        let icon = self.pics[k].broken == BROKEN_ICON;
        let (w, h) = match (w, h) {
            (Some(w), Some(h)) => (w, h),
            (Some(v), None) | (None, Some(v)) => (v, v),
            (None, None) if icon => (24 * FX, 24 * FX),
            (None, None) => (0, 0),
        };
        let mut out = [0u8; 2048];
        let mut n = 0;
        let mut put = |b: &[u8]| {
            let m = b.len().min(out.len() - n);
            fixed::put(&mut out, n, fixed::at(b, ..m));
            n += m;
        };
        put(b"<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"");
        put(fx_dec(w).as_bytes());
        put(b"\" height=\"");
        put(fx_dec(h).as_bytes());
        put(b"\">");
        // A rectangle, in fx, as a path's subpath.
        let rect = |put: &mut dyn FnMut(&[u8]), x0: i32, y0: i32, x1: i32, y1: i32| {
            if x1 <= x0 || y1 <= y0 {
                return;
            }
            for (i, (x, y)) in [(x0, y0), (x1, y0), (x1, y1), (x0, y1)]
                .into_iter()
                .enumerate()
            {
                put(&b"ML"[(i > 0) as usize..][..1]);
                put(fx_dec(x).as_bytes());
                put(b" ");
                put(fx_dec(y).as_bytes());
            }
            put(b"Z");
        };
        if w >= 2 * FX && h >= 2 * FX {
            put(b"<path fill=\"#4c4c4c\" d=\"");
            rect(&mut put, 0, 0, w - FX, FX);
            rect(&mut put, 0, FX, FX, h - FX);
            put(b"\"/><path fill=\"#b2b2b2\" d=\"");
            rect(&mut put, w - FX, 0, w, h);
            rect(&mut put, 0, h - FX, w - FX, h);
            put(b"\"/>");
            let (cx0, cy0, cx1, cy1) = (4 * FX, 4 * FX, w - 4 * FX, h - 4 * FX);
            for ci in 0..3 * icon as usize {
                put(b"<path fill=\"#");
                put(&b"b1b1b1ffffffe5e5e5"[ci * 6..ci * 6 + 6]);
                put(b"\" d=\"");
                for (y, row) in BROKEN_IMAGE.iter().enumerate() {
                    let mut x = 0;
                    while x < 16 {
                        let mut r = 0;
                        while x + r < 16 && row[x + r] == b"123"[ci] {
                            r += 1;
                        }
                        if r == 0 {
                            x += 1;
                            continue;
                        }
                        let (x0, y0) = (cx0 + x as i32 * FX, cy0 + y as i32 * FX);
                        rect(
                            &mut put,
                            x0,
                            y0,
                            (x0 + r as i32 * FX).min(cx1),
                            (y0 + FX).min(cy1),
                        );
                        x += r;
                    }
                }
                put(b"\"/>");
            }
        }
        put(b"</svg>");
        if n >= out.len()
            || !self.begin_file(b"(broken image)")
            || !self.push_src(fixed::at(&out, ..n))
        {
            self.error(
                el.pos,
                msg!(b"the pictures are larger than a document holds"),
            );
            return false;
        }
        self.pics[k].src = self.last_file();
        true
    }

    /// Draw every picture at each scale the build serves into the
    /// pictures section (`document.rs`). A picture's CSS size is what its
    /// rules set, else its attributes (an `<img>`'s, or the SVG's own),
    /// the missing side following the SVG's aspect ratio.
    pub fn pictures(&mut self) {
        self.pic_len = 0;
        self.vec_len = 0;
        self.pack_len = 0;
        self.vec_nshapes = 0;
        self.vec_paths_len = 0;
        self.vec_pics.0 = [(0, 0); MAX_PICS];
        self.vec_refs.0 = [(NO, 0, [0; 4]); MAX_PICS];
        self.clip_polygons();
        if self.npics == 0 {
            if self.vec_nshapes > 0 {
                self.vectors_section(0);
            }
            return;
        }
        // What the stylesheets give the inline SVGs' elements.
        self.svg_sheet();
        let n = self.npics;
        let head = 4 + n * PIC;
        let mut sizes = [(0i32, 0i32); MAX_PICS];
        let mut variants = [(0u16, 0u8, 0u16, 0u16, 0u32); MAX_VARIANTS];
        let mut nv = 0usize;
        // Pixels are written after the tables, which are sized once every
        // variant is known: offsets are relative to the data for now.
        let mut data = 0usize;
        let data_room = PIC_OUT - head - MAX_VARIANTS * VARIANT;
        // The document's inline SVGs, in order: where a `<use href="#id">`
        // looks for its element (`svg::Src`).
        let mut doc = [(0usize, 0usize); MAX_PICS];
        let mut ndoc = 0;
        for p in fixed::at(&self.pics, ..n) {
            // Inline: not an `<img src>`'s file.
            if (p.sprite || !p.file) && p.src.n > 0 {
                (*fixed::at_mut(&mut doc[..], ndoc)) =
                    (p.src.s as usize, (p.src.s + p.src.n) as usize);
                ndoc += 1;
            }
        }
        for (k, slot) in sizes.iter_mut().enumerate().take(n) {
            let p = self.pics[k];
            // A later part of a split SVG is sized and coloured as the
            // `<svg>` is (`svg_fo.rs`).
            let e = if p.after {
                self.els[p.el as usize].parent
            } else {
                p.el
            };
            let el = self.els[e as usize];
            // A stylesheet's SVG (`mask.rs`) stands for no element.
            if (el.skip && !p.css) || p.src.n == 0 || (p.css && !p.shown) {
                continue;
            }
            if p.broken != 0 && !self.broken_svg(k) {
                continue;
            }
            let p = self.pics[k];
            // An `<img src>`'s file, not an inline SVG.
            let img = p.file && !p.sprite;
            let src_at = p.src.s as usize;
            let src_end = src_at + p.src.n as usize;
            let mut root = match svg::root(fixed::at(&self.mem, src_at..src_end)) {
                Ok(r) => r,
                Err(f) => {
                    self.svg_error(f.at + src_at, f);
                    continue;
                }
            };
            root.origin = self.svg_doc && k == 0;
            if let Err(f) = svg::view(
                fixed::at(&self.mem, src_at..src_end),
                self.bytes(p.frag),
                &mut root,
            ) {
                // `#svgView(...)` is the `src`'s; anything else the file's.
                let at = if f.at == 0 {
                    self.attr(e, b"src").map_or(el.pos, |a| a.pos)
                } else {
                    (f.at + src_at) as u32
                };
                self.error(at, f.msg);
                continue;
            }
            // The sprite file's name (as its `href` writes it) and bytes.
            let file = ((p.sprite || p.wrap) && p.ext.n > 0).then_some((
                p.path.s as usize,
                (p.path.s + p.path.n) as usize,
                p.ext.s as usize,
                (p.ext.s + p.ext.n) as usize,
            ));
            let ndoc_k = if img && !p.wrap { 0 } else { ndoc };
            // The font its text inherits (`svg.rs`, `<text>`).
            let tfont = self.svg_font(if img { None } else { Some(e) });
            // The SVG and what its references may name (built where it is
            // used: it borrows `mem`).
            macro_rules! src {
                () => {
                    svg::Src {
                        mem: fixed::at(&self.mem, ..),
                        at: src_at,
                        end: src_end,
                        doc: fixed::at(&doc, ..ndoc_k),
                        file: file.map(|(na, nb, a, b)| (fixed::at(&self.mem, na..nb), a, b)),
                        font: svg::TextFont {
                            pack: self.f.pack(tfont.0 as usize),
                            size: tfont.1,
                            why: tfont.2,
                        },
                    }
                };
            }
            // Sizes in CSS px: the rules', else the attributes'.
            let attr_px = |c: &C, name: &[u8]| -> Option<f64> {
                let a = c.attr(e, name)?;
                let v = trim(c.bytes(a.val));
                px_fx(v)
                    .or_else(|| int(v).filter(|&n| n >= 0).map(|n| n * FX))
                    .map(|f| f as f64 / FX as f64)
            };
            let (hint_w, hint_h) = if img {
                (attr_px(self, b"width"), attr_px(self, b"height"))
            } else {
                (root.width, root.height)
            };
            // HTML maps a percentage (or `10abc`'s 10) too, which Prism
            // does not: refused where no rule sets the size.
            for (name, hint, css) in [
                (&b"width"[..], hint_w, el.pic_w),
                (b"height", hint_h, el.pic_h),
            ] {
                if let Some(a) = self
                    .attr(e, name)
                    .filter(|_| img && hint.is_none() && css.is_none())
                {
                    self.error_span(
                        a.pos,
                        msg!(b"an `<img>`'s size attribute is a number of px in Prism (HTML maps a percentage too): "),
                        a.name,
                        b"",
                    );
                }
            }
            // An author's `auto` overrides the attribute's hint (an
            // `<svg>`'s too: its ratio then sizes it).
            let (hint_w, hint_h) = (
                hint_w.filter(|_| self.own_value(e, b"width").is_none()),
                hint_h.filter(|_| self.own_value(e, b"height").is_none()),
            );
            // An `<svg>`'s viewport is its content box: a `border-box`
            // size less its padding and borders.
            if el.st_border_box && !img && el.st_vp & 15 != 0 {
                self.error(el.pos, VP_STATIC);
                continue;
            }
            let edge = |a: usize| {
                if el.st_border_box {
                    (el.st_pad[a] + el.st_pad[a + 2] + el.st_border[a] + el.st_border[a + 2]) as f64
                        / FX as f64
                } else {
                    0.0
                }
            };
            let inner = |f: i32, a: usize| {
                (f as f64 / FX as f64 - if img { 0.0 } else { edge(a) }).max(0.0)
            };
            let w = el.pic_w.map(|f| inner(f, 1)).or(hint_w);
            let h = el.pic_h.map(|f| inner(f, 0)).or(hint_h);
            if img
                && (w.is_some_and(|v| v == 0.0) || h.is_some_and(|v| v == 0.0))
                && (self.own_value(e, b"min-width").is_some()
                    || self.own_value(e, b"min-height").is_some())
            {
                self.error(
                    el.pos,
                    msg!(b"an image 0 px on a side with a `min-width` or `min-height`: Prism draws it 0 x 0, losing the ratio its limit would size it by"),
                );
                continue;
            }
            let nat = root.natural();
            let mut ratio = root.ratio();
            // `aspect-ratio`'s, sizing a side from the other (`aspect.rs`):
            // where that side is whole quarter px, as Prism holds it.
            let ar = match self.picture_ratio(e, ratio.is_some()) {
                Ok(ar) => ar,
                Err(why) => {
                    self.error(el.pos, why);
                    continue;
                }
            };
            // A ratio without `auto` is of the `border-box` (CSS Sizing 4
            // §5.1): its edges on each axis, to size by.
            let mut edges = (0.0, 0.0);
            if let Some((p, q, boxed)) = ar {
                if boxed {
                    edges = (edge(1), edge(0));
                }
                let side = |v: Option<f64>, a: i64, b: i64| {
                    v.is_some_and(|v| ((v * FX as f64) as i64 * b).checked_rem(a * 16) != Some(0))
                };
                let off = match (w, h) {
                    (Some(_), Some(_)) => false,
                    (Some(v), None) => side(Some(v + edges.0), p, q),
                    (None, Some(v)) => side(Some(v + edges.1), q, p),
                    (None, None) => true,
                };
                if off {
                    self.error(
                        el.pos,
                        msg!(b"`aspect-ratio` on a picture with neither a width nor a height, or giving a side Prism holds only where it is whole quarter px"),
                    );
                    continue;
                }
                ratio = Some(p as f64 / q as f64);
            }
            // A file with no ratio and no height of its own is the default
            // object size's height, 150 (CSS 2 §10.6.2).
            let dflt_h = (img && ratio.is_none()).then(|| root.height.unwrap_or(150.0));
            let own_w = root.width.filter(|_| img);
            // An inline `<svg>` with no ratio: the default object size,
            // 300 by 150 (CSS 2 §10.3.2, §10.6.2), on each side neither an
            // attribute nor a rule sizes (the reference browser's `SVGOuterSVGFrame`
            // takes a missing `width` or `height` as `100%`: no size).
            let no_size = |c: &mut C, side: &[u8]| {
                c.attr(e, side).is_none()
                    && c.own_value(e, side)
                        .is_none_or(|v| v.eq_ignore_ascii_case(b"auto"))
            };
            // Not where a rule overrides an attribute's size: the reference browser's
            // viewport is then the rule's, which Prism would scale to.
            // (An XHTML `<svg>`'s attributes reach the cascade as hints:
            // a rule of the attribute's own px overrides nothing.)
            let overrides = |c: &mut C, side: &[u8], css: Option<i32>, own: Option<f64>| {
                c.attr(e, side).is_some()
                    && c.own_value(e, side)
                        .is_some_and(|v| !v.eq_ignore_ascii_case(b"auto"))
                    && (css.is_none() || css.map(|f| f as f64 / FX as f64) != own)
            };
            let svg_dflt = !img
                && !p.css
                && ratio.is_none()
                && nat.is_none()
                && !overrides(self, b"width", el.pic_w, root.width)
                && !overrides(self, b"height", el.pic_h, root.height);
            let dflt_w = (svg_dflt && no_size(self, b"width")).then_some(300.0);
            let dflt_h = dflt_h.or((svg_dflt && no_size(self, b"height")).then_some(150.0));
            // The reference browser gives an `<svg>` with no width (100%, CSS Sizing 3
            // §5.2.1) no least width: a box sized to its content holding it
            // is narrower than its 300 px.
            // A flex row's item too, which the reference browser shrinks from its 300 px
            // (no least width): but a bare one stretched across a row of
            // a height, which Prism sizes alike.
            let fp = self.layout_parent(e);
            let row_item = fp != NO && self.els[fp as usize].kind == K_ROW;
            let stretched = |v: Option<&[u8]>| {
                v.is_none_or(|v| matches!(as_word(v), "auto" | "normal" | "stretch"))
            };
            let stretched_bare = row_item
                && w.is_none()
                && h.is_none()
                && self.own_value(fp, b"height").is_some()
                && stretched(self.own_value(e, b"align-self"))
                && stretched(self.own_value(fp, b"align-items"));
            if dflt_w.is_some() && row_item && !stretched_bare {
                self.error(
                    el.pos,
                    msg!(b"an `<svg>` with no width as a flex row's item, which the browser shrinks from its 300 px: not laid out yet"),
                );
                continue;
            }
            if dflt_w.is_some() && self.content_sized(e) {
                self.error(
                    el.pos,
                    msg!(b"an `<svg>` with no width in a box sized to its content (a float, an inline-block, a flex, grid or table item, an absolutely positioned box), which the browser sizes without it: not laid out yet"),
                );
                continue;
            }
            // A stylesheet's SVG (`mask.rs`): its own size, else its
            // `viewBox`'s, else the default object size.
            let (w, h) = match nat.or(Some((300.0, 150.0))) {
                _ if p.tile.0 > 0 => {
                    let px = |v: i32| Some(v as f64 / FX as f64);
                    (px(p.tile.0), px(p.tile.1))
                }
                Some(n) if p.css => (Some(n.0), Some(n.1)),
                _ => (w, h),
            };
            let size = match (w, h) {
                // A file with no width of its own and none set: the reference browser
                // sizes what holds the `<img>` as if it had no width (its
                // contribution 0), which Prism does not.
                (None, _) if img && own_w.is_none() => None,
                (Some(w), Some(h)) => Some((w, h)),
                (Some(w), None) => ratio
                    .map(|r| (w, (w + edges.0) / r - edges.1))
                    .or(nat.map(|n| (w, n.1)))
                    .or(dflt_h.map(|h| (w, h))),
                (None, Some(h)) => ratio
                    .map(|r| ((h + edges.1) * r - edges.0, h))
                    .or(nat.map(|n| (n.0, h)))
                    .or(own_w.or(dflt_w).map(|w| (w, h))),
                // A file's own size, when it has one.
                (None, None) if img => nat.or(own_w.zip(dflt_h)),
                (None, None) => dflt_w.zip(dflt_h),
            };
            // A percentage width on a line: the layout sizes it at its
            // `viewBox`'s ratio, so its size here is the `viewBox`'s (to
            // scale from), and it is drawn as paths alone (below).
            // A raster's pixels are drawn at its box (no paths to scale).
            let size = if !el.pic_fluid || p.raster {
                size
            } else {
                match (root.ratio(), root.natural()) {
                    (Some(_), Some(n))
                        if root.width.is_none() && root.height.is_none() && el.pic_h.is_none() =>
                    {
                        Some(n)
                    }
                    _ => {
                        self.error(
                            el.pos,
                            msg!(b"an `<svg>` whose width is a percentage is laid out by its `viewBox`'s ratio, with no `width` or `height` attribute and its height `auto`"),
                        );
                        continue;
                    }
                }
            };
            let Some((cw, ch)) = size else {
                self.error(
                    el.pos,
                    msg!(b"a picture needs its size: `width` and `height` attributes, CSS sizes in px, or (for a file) the SVG's own"),
                );
                continue;
            };
            if el.pic_cond {
                self.error(
                    el.pos,
                    msg!(b"a picture's size changes with a condition; Prism draws a picture once, at one size"),
                );
                continue;
            }
            let lp = self.layout_parent(e);
            let line = lp != NO && matches!(self.els[lp as usize].kind, K_TEXT | K_RUN);
            // On a line, an `<svg>` with a zero side (its ratio then its
            // `viewBox`'s, CSS Sizing 4 §5.1) is not laid out as CSS does.
            // One with no box (`display: none`, or in an element that is)
            // is not laid out (the reference browser draws nothing).
            if line && self.tag_is(e, b"svg") && (cw == 0.0 || ch == 0.0) && !self.unboxed(e) {
                self.error(
                    el.pos,
                    msg!(
                        b"an `<svg>` on a line with a zero `width` or `height` is not laid out yet"
                    ),
                );
                continue;
            }
            // What the layout sizes as CSS does: in block flow and on a
            // line, any `<img>` (a replaced box, `Tree::replaced`); as a
            // flex or grid item, borders and padding only around a size
            // set both ways (else they are taken out of the size its ratio
            // gives).
            // An `<svg>` too, where a side is its ratio's.
            let svg_ratio = !img && (w.is_none() || h.is_none());
            if img || svg_ratio {
                let item = lp != NO && matches!(self.layout_of(lp).display, D_FLEX | D_GRID);
                let edges = el.st_pad.iter().chain(&el.st_border).any(|&v| v != 0);
                let sized = el.pic_w.is_some() && el.pic_h.is_some();
                if item && edges && (!sized || svg_ratio) {
                    self.error(
                        el.pos,
                        msg!(b"this `<img>` or `<svg>` is not laid out at its CSS size yet: as a flex or grid item with borders or padding, give it a `width` and a `height`"),
                    );
                    continue;
                }
            }
            // A flex item stretched across (`align-self` stretch, its cross
            // size auto): the reference browser draws the SVG at the size the line gives
            // it (its `viewBox` kept within), which Prism does not know when
            // it draws it; but a `viewBox` that fills its box (`none`).
            if !p.raster && lp != NO && (root.view.is_none() || root.keeps_ratio()) {
                let pk = self.els[lp as usize].kind;
                let cross = if pk == K_ROW { h } else { w };
                let stretch = |v: Option<&[u8]>| {
                    v.is_none_or(|v| matches!(as_word(v), "auto" | "normal" | "stretch"))
                };
                // A row's line is as tall as its one item, unless sized.
                let alone = pk == K_ROW
                    && self.flex_items(lp, false) == 1
                    && self.own_value(lp, b"height").is_none()
                    && self.own_value(lp, b"min-height").is_none();
                // (Left: an `<svg>` sized neither way, with no viewBox,
                // as WPT draws it; a gap, not refused.)
                let bare = !img && root.view.is_none() && w.is_none() && h.is_none();
                if matches!(pk, K_ROW | K_COLUMN)
                    && !alone
                    && !bare
                    && cross.is_none()
                    && stretch(self.own_value(e, b"align-self"))
                    && stretch(self.own_value(lp, b"align-items"))
                {
                    self.error(
                        el.pos,
                        msg!(b"an SVG picture a flex line stretches across, which the browser draws at the size the line gives it: not laid out yet (give it its size across, or another `align-self`)"),
                    );
                    continue;
                }
            }
            // In it, or in what its `<use>`s may draw.
            let src_has_current = {
                let has = |a: usize, b: usize| {
                    self.mem[a..b]
                        .windows(12)
                        .any(|w| w.eq_ignore_ascii_case(b"currentcolor"))
                };
                let uses = self.mem[src_at..src_end]
                    .windows(4)
                    .any(|w| w.eq_ignore_ascii_case(b"<use"));
                has(src_at, src_end)
                    || (uses
                        && (*fixed::at(&doc[..], ..ndoc_k))
                            .iter()
                            .any(|&(a, b)| has(a, b)))
                    || file.is_some_and(|(_, _, a, b)| has(a, b))
            };
            let color = match self.static_color(e) {
                Some(c) => c,
                None if src_has_current => {
                    self.error(
                        el.pos,
                        msg!(b"this SVG draws in `currentColor`, which a condition or an animation changes here; Prism draws a picture once"),
                    );
                    continue;
                }
                None => [0, 0, 0, 0xFF],
            };
            let (fw, fh) = ((cw * FX as f64 + 0.5) as i32, (ch * FX as f64 + 0.5) as i32);
            *slot = (fw, fh);
            // With no viewBox, user units are CSS px: a side with no size
            // of its own is the box's; an inline `<svg>`'s are its box's
            // (the reference browser scales a file's to its box, an `<svg>`'s not).
            if root.view.is_none() && !img && !p.css && p.tile.0 == 0 {
                (root.width, root.height) = (Some(cw), Some(ch));
            } else if root.natural().is_none() {
                root.width.get_or_insert(cw);
                root.height.get_or_insert(ch);
            }
            // A split SVG: what this part draws, and where its
            // `foreignObject`s' blocks are (`svg_fo.rs`).
            self.fo_walk(k, e, (cw, ch));
            let errs = self.errors;
            if el.pic_fluid && self.svg.nfo_want > 0 {
                self.error(
                    el.pos,
                    msg!(b"an `<svg>` holding a `foreignObject` is laid out at a size in px in Prism, not a percentage"),
                );
                continue;
            }
            // As paths too, where a path can draw it: drawn at whatever
            // ratio the surface has; the variants below stay for consumers
            // that cannot take every path.
            // A consumer without paths takes the variants alone: the picture
            // baked at the profile's ratios.
            let mut as_paths = false;
            let (vw, vh) = (fw as f64, fh as f64);
            // SMIL runs where the session runs it and its timeline.
            const SMIL: u32 = profile::CAP_ANIMATIONS | profile::CAP_SMIL;
            self.svg.smil_ok = self.profile.has(SMIL);
            (self.svg.box_mask, self.svg.box_alpha) = (p.wrap, false);
            self.svg.css_layer = p.css && !p.wrap;
            self.svg.vec_final = false;
            self.svg.box_attrs = !self.svg_doc && (!p.file || p.sprite);
            // Its box's `overflow`, where an author's rule makes it visible
            // (the reference browser's own sheet hides it).
            self.svg.root_overflow = !img
                && el.st_ox == OV_VISIBLE
                && el.st_oy == OV_VISIBLE
                && [&b"overflow"[..], b"overflow-x", b"overflow-y"]
                    .iter()
                    .any(|p| self.own_value(e, p).is_some());
            let mut ok = self.draws(vd::OP_FILL_PATH | vd::OP_STROKE_PATH)
                && self
                    .svg
                    .vectors(&src!(), &root, vw, vh, color, false)
                    .is_ok();
            // A shape passing a viewport that clips it is drawn with the
            // viewports' clips as clip paths (a program); one passing only
            // the picture's box, so where no baked variant holds it, or
            // none may be drawn (a mask's tile at another size).
            let retry = self.svg.retry;
            let baked = p.scaled == 0
                && (*fixed::at(&self.f.scales[..], ..self.f.nscales))
                    .iter()
                    .all(|&e| {
                        let at = |v: f64| (v * e as f64 / (8 * FX) as f64 + 0.5) as usize;
                        svg::fits(at(vw), at(vh))
                    });
            if !ok && (retry & svg::RETRY_VIEW != 0 || (retry != 0 && !baked)) {
                ok = self
                    .svg
                    .vectors(&src!(), &root, vw, vh, color, true)
                    .is_ok();
            }
            // What it would not be drawn for baked either (a mask in an SVG
            // file a `mask-image` draws, a `linearRGB` mask).
            if self.svg.vec_final {
                if let Some(f) = self.svg.vec_err {
                    self.svg_error(f.at, f);
                }
                continue;
            }
            // A program needs what it draws with, and the transform that
            // places it.
            let prog = vd::OP_TRANSFORM | vd::OP_CURRENT_COLOR;
            if ok && (!self.svg.progged || self.draws(self.svg.ops | prog)) {
                self.record_vectors(k);
                as_paths = self.svg.nvshapes == 0 || self.vec_pics[k].1 > 0;
                if self.svg.smil_n > 0 {
                    self.needs |= SMIL;
                }
                if let Some((_, _, a, b)) = file.filter(|_| self.svg.smil_n == 0) {
                    self.pack_ref(k, (fw as f64, fh as f64), (src_at, src_end), (a, b));
                }
            }
            // Where pictures are drawn at run time one kept as paths is
            // drawn at any size: a ratio too large to bake (an SVG
            // document's root at its viewport) is left to the paths.
            // Elsewhere each is baked too, so its canvas stays the limit:
            // a graph may not say (`ops`) that its consumer draws no paths.
            // No need is recorded: every session sends the paths, and
            // whether they are drawn is its consumer's.
            let paths_only = as_paths && self.profile.has(profile::CAP_RUN_PICTURES);
            if p.css && p.scaled != 0 && !paths_only {
                match self.svg.vec_err.filter(|_| p.wrap) {
                    // Where its `<mask>` is not drawn.
                    Some(f) => self.svg_error(f.at, f),
                    None => self.error(
                        p.scaled - 1,
                        msg!(b"an SVG `mask-image` or background image drawn at a size other than its own, or naming a `<mask>`, is drawn as paths, which this picture, profile or draw consumer does not do"),
                    ),
                }
                continue;
            }
            if p.wrap && self.svg.box_alpha {
                // Its `<mask>` is an alpha mask (`mask-type`): the layer's
                // alpha, not its luminance (`mask.rs`).
                for r in &mut self.rows[..self.nrows] {
                    let g = &mut r.st.grad_geo;
                    if g.kind & GK_MASK != 0 && g.a & BG_PICTURE != 0 && (g.a & 0xFF) as usize == k
                    {
                        g.kind &= !GK_LUMINANCE;
                    }
                }
            }
            if el.pic_fluid && !paths_only && !p.raster {
                self.error(
                    el.pos,
                    msg!(b"an `<svg>` whose width is a percentage is drawn as paths at the size it is laid out at, which this profile or draw consumer does not do"),
                );
                continue;
            }
            for si in 0..self.f.nscales {
                // In eighths: the picture's device size at that ratio.
                let scale = (*fixed::at(&self.f.scales[..], si)) as i32;
                let at =
                    |v: i32| (((v as i64 * scale as i64 + 4).div_euclid(8)) as i32 + FX / 2) / FX;
                let dw = at(fw).max(1) as usize;
                let dh = at(fh).max(1) as usize;
                if paths_only && (el.pic_fluid || !svg::fits(dw, dh)) {
                    continue;
                }
                let r = self.svg.draw(&src!(), &root, dw, dh, color);
                if let Err(f) = r {
                    // Drawn as paths at run time, it needs no variant.
                    if paths_only {
                        continue;
                    }
                    self.svg_error(f.at, f);
                    break;
                }
                if nv >= MAX_VARIANTS {
                    self.error(el.pos, msg!(b"more pictures (SVGs) than a document holds"));
                    break;
                }
                // Row offsets, then the rows' runs.
                let at = data;
                let base = head + MAX_VARIANTS * VARIANT;
                let rows_bytes = dh * 4;
                if data + rows_bytes > data_room {
                    self.error(
                        el.pos,
                        msg!(b"the pictures are larger than a document holds"),
                    );
                    return;
                }
                data += rows_bytes;
                for y in 0..dh {
                    put32(&mut self.pic_out, base + at + y * 4, data as u32);
                    let mut x = 0;
                    // The colour alpha runs take, once a colour run sets it.
                    let mut tint: Option<[u8; 3]> = None;
                    while x < dw {
                        let o = (y * dw + x) * 4;
                        let px = [
                            (*fixed::at(&self.svg.px[..], o)),
                            self.svg.px[o + 1],
                            self.svg.px[o + 2],
                            self.svg.px[o + 3],
                        ];
                        let mut run = 1;
                        while x + run < dw && run < 128 {
                            let q = (y * dw + x + run) * 4;
                            if (*fixed::at(&self.svg.px[..], q..q + 4)) != px {
                                break;
                            }
                            run += 1;
                        }
                        let alpha = tint.is_some_and(|t| run_colour(t, px[3]) == px);
                        let size = if alpha { 2 } else { 5 };
                        if data + size > data_room {
                            self.error(
                                el.pos,
                                msg!(b"the pictures are larger than a document holds"),
                            );
                            return;
                        }
                        if alpha {
                            self.pic_out[base + data] = 0x80 | (run - 1) as u8;
                            self.pic_out[base + data + 1] = px[3];
                        } else {
                            self.pic_out[base + data] = (run - 1) as u8;
                            for (c, &v) in px.iter().enumerate() {
                                self.pic_out[base + data + 1 + c] = v;
                            }
                            tint = Some(run_base(px));
                        }
                        data += size;
                        x += run;
                    }
                }
                variants[nv] = (k as u16, scale as u8, dw as u16, dh as u16, at as u32);
                nv += 1;
            }
            self.fo_drawn(k, errs);
        }
        if self.errors > 0 {
            return;
        }
        self.vectors_section(n);
        // Close up: tables, then the data moved down after them, with
        // every offset made relative to the section.
        let tables = head + nv * VARIANT;
        let base = head + MAX_VARIANTS * VARIANT;
        // Down, so a forward copy never overwrites what it has yet to read.
        for i in 0..data {
            self.pic_out[tables + i] = self.pic_out[base + i];
        }
        let shift = tables as u32;
        put16(&mut self.pic_out, 0, n as u16);
        put16(&mut self.pic_out, 2, nv as u16);
        for (k, &(w, h)) in sizes.iter().enumerate().take(n) {
            put32(&mut self.pic_out, 4 + k * PIC, w as u32);
            put32(&mut self.pic_out, 8 + k * PIC, h as u32);
        }
        for (v, &(pic, scale, w, h, at)) in variants.iter().enumerate().take(nv) {
            let o = head + v * VARIANT;
            put16(&mut self.pic_out, o, pic);
            self.pic_out[o + 2] = scale;
            self.pic_out[o + 3] = 0;
            put16(&mut self.pic_out, o + 4, w);
            put16(&mut self.pic_out, o + 6, h);
            put32(&mut self.pic_out, o + 8, at + shift);
            for y in 0..h as usize {
                let ro = tables + at as usize + y * 4;
                let r = u32_at(&self.pic_out, ro);
                put32(&mut self.pic_out, ro, r + shift);
            }
        }
        self.pic_len = tables + data;
    }

    /// The vector shape (`cpolys`) clip shape `v` (a `polygon()`, a
    /// `path()`) is, kept once; `None` when the document cuts more than
    /// Prism holds.
    fn clip_poly(&mut self, v: &[u8]) -> Option<usize> {
        let at = self.cpolys[..self.ncpolys]
            .iter()
            .position(|&q| self.bytes(q) == v);
        match at {
            Some(j) => Some(j),
            // Kept as resolved (`em`, `calc()`), for `pictures`.
            None if self.ncpolys < MAX_CPOLYS && self.push_mem(v) => {
                let n = v.len() as u32;
                self.cpolys[self.ncpolys] = Span {
                    s: self.ml as u32 - n,
                    n,
                };
                self.ncpolys += 1;
                Some(self.ncpolys - 1)
            }
            None => None,
        }
    }

    /// The `clip-path` polygons and paths as the first vector shapes,
    /// shape `j` value `j` (`CP_PATH`): paths alone, no paint.
    fn clip_polygons(&mut self) {
        for j in 0..self.ncpolys {
            let mut cmds = [svg::VCmd::default(); MAX_CPOLY_POINTS];
            let v = self.cpolys[j];
            let (s, e) = (v.s as usize, (v.s + v.n) as usize);
            let at = self.vec_paths_len;
            let len = if starts_ci(fixed::at(&self.mem, s..e), b"<svg") {
                let Ok((c0, n, _)) = self.clip_svg(v) else {
                    self.error(v.s, msg!(b"a `<clipPath>` larger than Prism holds"));
                    return;
                };
                encode_path(
                    fixed::at(&self.svg.vcmds, c0..c0 + n),
                    &mut self.vec_paths[at..],
                )
            } else if starts_ci(fixed::at(&self.mem, s..e), b"path(") {
                let Some((c0, n)) = self.css_path(v) else {
                    self.error(v.s, msg!(b"a `clip-path: path()`'s data is malformed, or more than Prism draws as one path"));
                    return;
                };
                encode_path(
                    fixed::at(&self.svg.vcmds, c0..c0 + n),
                    &mut self.vec_paths[at..],
                )
            } else {
                let Ok((n, _)) = polygon_into(fixed::at(&self.mem, s..e), &mut cmds) else {
                    continue;
                };
                encode_path(fixed::at(&cmds, ..n), &mut self.vec_paths[at..])
            };
            let ok = len.is_some_and(|l| {
                fluxor_abi::contracts::video_draw::path::Path::check(fixed::at(
                    &self.vec_paths,
                    at..at + l,
                ))
                .is_ok()
            });
            match len.filter(|_| ok && self.vec_nshapes < MAX_VEC_SHAPES) {
                Some(len) => {
                    let mut r = [0u8; VEC_SHAPE];
                    put32(&mut r, 0, at as u32);
                    put32(&mut r, 4, len as u32);
                    put16(&mut r, 24, 256);
                    self.vec_shapes[self.vec_nshapes] = r;
                    self.vec_nshapes += 1;
                    self.vec_paths_len += len;
                }
                None => {
                    self.error(
                        v.s,
                        msg!(b"this `clip-path` polygon is outside the range a path holds"),
                    );
                    return;
                }
            }
        }
    }

    /// `clip-path: path()` `v` (in `mem`) as path commands in fx of CSS
    /// px: its data drawn as the one `<path>` of an SVG whose user units
    /// are px (`svg.vectors`, so every command SVG's `d` has, arcs as
    /// cubics), unclipped; where they are in `svg.vcmds`.
    fn css_path(&mut self, v: Span) -> Option<(usize, usize)> {
        let (s, e) = (v.s as usize, (v.s + v.n) as usize);
        let (q0, q1) = path_data(fixed::at(&self.mem, s..e))?;
        let svg_at = self.ml;
        let ok = self.push_mem(b"<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"16384\" height=\"16384\" overflow=\"visible\"><path d=\"")
            && (0..q1 - q0).all(|k| {
                let c = self.mem[s + q0 + k];
                self.push_mem(&[c])
            })
            && self.push_mem(b"\"/></svg>");
        if !ok {
            return None;
        }
        let end = self.ml;
        let root = svg::root(fixed::at(&self.mem, svg_at..end)).ok()?;
        let src = svg::Src {
            mem: fixed::at(&self.mem, ..),
            at: svg_at,
            end,
            doc: &[],
            file: None,
            font: svg::TextFont {
                pack: None,
                size: 16.0,
                why: svg::FONT_OK,
            },
        };
        let w = 16384.0 * FX as f64;
        self.svg
            .vectors(&src, &root, w, w, [0, 0, 0, 255], false)
            .ok()?;
        if self.svg.nvshapes != 1 || self.svg.retry != 0 {
            return None;
        }
        let sh = self.svg.vshapes[0];
        Some((sh.cmd0 as usize, sh.ncmd as usize))
    }

    /// Keep the shapes `svg.vectors` recorded as picture `k`'s: each path
    /// in `VideoDraw`'s PATH_FX form, and its paint. A picture whose shapes
    /// do not fit, or whose points leave a path's range, keeps none.
    fn record_vectors(&mut self, k: usize) {
        // A consumer without CURRENT_COLOR takes the colour compiled in
        // (each shape carries it): the element's, which no condition
        // changes (else it is refused above), so the picture is the same.
        let resolve = !self.draws(vd::OP_CURRENT_COLOR);
        // A program paints the shapes, which are its paths alone.
        let prog = self.svg.progged;
        let first = self.vec_nshapes;
        let paths_at = self.vec_paths_len;
        for si in 0..self.svg.nvshapes {
            let sh = self.svg.vshapes[si];
            let cmds = &self.svg.vcmds[sh.cmd0 as usize..(sh.cmd0 + sh.ncmd) as usize];
            let at = self.vec_paths_len;
            let len = encode_path(cmds, &mut self.vec_paths[at..]);
            // The contract's own check: a path it would refuse is not kept.
            let ok = len.is_some_and(|n| {
                fluxor_abi::contracts::video_draw::path::Path::check(fixed::at(
                    &self.vec_paths,
                    at..at + n,
                ))
                .is_ok()
            });
            let Some(len) = len.filter(|_| ok) else {
                self.vec_nshapes = first;
                self.vec_paths_len = paths_at;
                return;
            };
            if self.vec_nshapes >= MAX_VEC_SHAPES {
                self.vec_nshapes = first;
                self.vec_paths_len = paths_at;
                return;
            }
            let mut r = [0u8; VEC_SHAPE];
            put32(&mut r, 0, self.vec_paths_len as u32);
            put32(&mut r, 4, len as u32);
            let mut flags = 0;
            if let Some(f) = sh.fill.filter(|_| !prog) {
                let current = f.current && !resolve;
                flags |= VS_FILL | if current { VS_FILL_CURRENT } else { 0 };
                fixed::put(&mut r, 12, &f.colour);
            }
            if let Some(st) = sh.stroke.filter(|_| !prog) {
                let current = st.current && !resolve;
                flags |= VS_STROKE | if current { VS_STROKE_CURRENT } else { 0 };
                fixed::put(&mut r, 16, &st.colour);
            }
            r[8] = flags;
            r[9] = sh.evenodd as u8;
            r[10] = sh.join;
            r[11] = sh.cap;
            // Width in fx, the contract's range; miter limit 8.8 in 1..=16.
            let width = (sh.width + 0.5).clamp(0.0, 65536.0) as i32;
            put32(&mut r, 20, width as u32);
            let miter = (sh.miter * 256.0 + 0.5).clamp(256.0, 4096.0) as u16;
            put16(&mut r, 24, miter);
            self.vec_shapes[self.vec_nshapes] = r;
            self.vec_nshapes += 1;
            self.vec_paths_len += len;
        }
        if prog {
            // The program, an entry of its own after the paths; its SMIL
            // slots after its records (`VS_SMIL`).
            let (np, at) = (self.svg.nprog, self.vec_paths_len);
            let ns = if self.svg.smil_n > 0 {
                1 + self.svg.nsmil
            } else {
                0
            };
            let n = np + ns;
            if self.vec_nshapes >= MAX_VEC_SHAPES || at + n > VEC_OUT {
                self.vec_nshapes = first;
                self.vec_paths_len = paths_at;
                return;
            }
            fixed::put(&mut self.vec_paths, at, fixed::at(&self.svg.prog, ..np));
            let mut r = [0u8; VEC_SHAPE];
            put32(&mut r, 0, at as u32);
            put32(&mut r, 4, n as u32);
            r[8] = VS_PROG;
            if ns > 0 {
                self.vec_paths[at + np] = self.svg.smil_n;
                fixed::put(
                    &mut self.vec_paths,
                    at + np + 1,
                    fixed::at(&self.svg.smil, ..ns - 1),
                );
                r[8] |= VS_SMIL;
                put32(&mut r, 20, np as u32);
                put32(&mut r, 16, self.svg.smil_end);
            }
            // What it holds live at once, where a shape's fill is.
            fixed::put(&mut r, 12, &self.svg.peak);
            self.vec_shapes[self.vec_nshapes] = r;
            self.vec_nshapes += 1;
            self.vec_paths_len += n;
        }
        // A picture drawn before with the same shapes (an icon used again
        // at the same size) shares them: one path pack entry, many draws.
        let count = self.vec_nshapes - first;
        for j in 0..k {
            let (f2, c2) = self.vec_pics[j];
            let (f2, c2) = (f2 as usize, c2 as usize);
            if c2 != count || count == 0 {
                continue;
            }
            // A paint in the current colour is the element's when drawn:
            // the colour compiled in (the record's) need not match.
            let same = (0..count).all(|i| {
                let (a, b) = (&self.vec_shapes[f2 + i], &self.vec_shapes[first + i]);
                let (pa, pb) = (u32_at(a, 0) as usize, u32_at(b, 0) as usize);
                let len = u32_at(a, 4) as usize;
                let paint = |at: usize, current: u8| {
                    a[8] & current != 0
                        || (*fixed::at(&a[..], at..at + 4)) == (*fixed::at(&b[..], at..at + 4))
                };
                a[4..12] == b[4..12]
                    && paint(12, VS_FILL_CURRENT)
                    && paint(16, VS_STROKE_CURRENT)
                    && a[20..] == b[20..]
                    && self.vec_paths[pa..pa + len] == self.vec_paths[pb..pb + len]
            });
            if same {
                self.vec_nshapes = first;
                self.vec_paths_len = paths_at;
                self.vec_pics[k] = self.vec_pics[j];
                return;
            }
        }
        self.vec_pics[k] = (first as u32, count as u32);
    }

    /// Assemble the vectors section for `n` pictures: the tables, then the
    /// paths, offsets from the section's start.
    fn vectors_section(&mut self, n: usize) {
        // The path pack, empty when there are no paths.
        let count = self.vec_nshapes;
        let index = 4 + 4 * count;
        if index + self.vec_paths_len > VEC_OUT {
            self.error(
                0,
                msg!(b"the pictures' paths are larger than a document holds"),
            );
            return;
        }
        put32(&mut self.pack_out, 0, count as u32);
        for i in 0..count {
            let at = u32_at(&self.vec_shapes[i], 0) as usize;
            put32(&mut self.pack_out, 4 + 4 * i, (index + at) as u32);
        }
        self.pack_out[index..index + self.vec_paths_len]
            .copy_from_slice(fixed::at(&self.vec_paths, ..self.vec_paths_len));
        self.pack_len = index + self.vec_paths_len;
        if self.vec_nshapes == 0 {
            return;
        }
        let digest = fluxor_sdk::crypto::sha256::sha256(fixed::at(&self.pack_out, ..self.pack_len));
        // The picture packs' digests and each picture's entry, when an
        // entry draws any picture.
        let refs = self.vec_refs[..n].iter().any(|r| r.0 != NO);
        let packs = if refs { self.nppks } else { 0 };
        let shapes_end = VEC_HEAD + n * VEC_PIC + self.vec_nshapes * VEC_SHAPE;
        let tables = shapes_end + if refs { packs * 32 + n * VEC_REF } else { 0 };
        let total = tables + self.vec_paths_len;
        if total > VEC_OUT {
            self.error(
                0,
                msg!(b"the pictures' paths are larger than a document holds"),
            );
            return;
        }
        let out = &mut self.vec_out;
        put16(out, 0, n as u16);
        put16(out, 2, packs as u16);
        put32(out, 4, self.vec_nshapes as u32);
        fixed::put(out, 8, &digest);
        for k in 0..n {
            let (first, count) = self.vec_pics[k];
            put32(out, VEC_HEAD + k * VEC_PIC, first);
            put32(out, VEC_HEAD + 4 + k * VEC_PIC, count);
        }
        let shapes = VEC_HEAD + n * VEC_PIC;
        for i in 0..self.vec_nshapes {
            let mut r = self.vec_shapes[i];
            let at = u32_at(&r, 0) + tables as u32;
            put32(&mut r, 0, at);
            fixed::put(out, shapes + i * VEC_SHAPE, &r);
        }
        if refs {
            for p in 0..packs {
                let o = shapes_end + p * 32;
                fixed::put(out, o, &self.ppks[p].2);
            }
            for (k, &(pack, entry, dst)) in self.vec_refs[..n].iter().enumerate() {
                let o = shapes_end + packs * 32 + k * VEC_REF;
                out[o..o + VEC_REF].fill(0);
                put16(out, o, pack);
                put32(out, o + 4, entry);
                for (j, v) in dst.iter().enumerate() {
                    put32(out, o + 8 + 4 * j, *v as u32);
                }
            }
        }
        fixed::put(
            out,
            tables,
            fixed::at(&self.vec_paths, ..self.vec_paths_len),
        );
        self.vec_len = total;
    }

    // --- Picture packs --------------------------------------------------

    /// Room for the next picture pack the `pictures` param names.
    pub fn ppk_room(&mut self) -> &mut [u8] {
        self.pack_room()
    }

    /// The next picture pack is the `n` bytes just written into
    /// `ppk_room`. Whether it is one (a `picture_pack` with its source's
    /// digest and its names, which a document's `<use>` is looked up by).
    pub fn add_ppk(&mut self, n: usize) -> bool {
        use fluxor_abi::contracts::picture_pack as pp;
        if self.nppks == MAX_PPKS {
            self.error(u32::MAX, msg!(b"more than 4 picture packs (`pictures`)"));
            return true;
        }
        let o = self.f.ml;
        let b = fixed::at(&self.f.mem, o..o + n);
        let Ok(pack) = pp::Pack::parse(b) else {
            return false;
        };
        if pack.source_digest().is_none() || pack.names().next().is_none() {
            return false;
        }
        self.ppks[self.nppks] = (o, n, fluxor_sdk::crypto::sha256::sha256(b));
        self.nppks += 1;
        self.f.ml = (o + n + 7) & !7;
        true
    }

    /// Picture `k` (of CSS size `size`, fx) draws a symbol of a sprite
    /// (`mem[sprite.0..sprite.1]`) through `<use href="file#name">` in
    /// `mem[src.0..src.1]`, and its shapes are `svg`'s: where a picture pack made from that sprite (its
    /// source digest) holds `name`, and its entry draws exactly those
    /// shapes (`pack_dst`), the picture is that entry (`vec_refs`). A
    /// consumer holding the pack then draws it by reference (`PICTURE`).
    #[allow(
        clippy::manual_contains,
        reason = "`slice::contains` links `memchr`, which a module image does not hold"
    )]
    fn pack_ref(
        &mut self,
        k: usize,
        size: (f64, f64),
        src: (usize, usize),
        sprite: (usize, usize),
    ) {
        use fluxor_abi::contracts::picture_pack as pp;
        if self.nppks == 0 || !self.draws(vd::OP_PICTURE | vd::OP_FILL_PATH) {
            return;
        }
        let Some((fa, fb)) = svg::use_frag(fixed::at(&self.mem, src.0..src.1)) else {
            return;
        };
        let name = fixed::at(&self.mem, src.0 + fa..src.0 + fb);
        if name.iter().any(|&c| c == b'%') {
            return;
        }
        let digest = fluxor_sdk::crypto::sha256::sha256(fixed::at(&self.mem, sprite.0..sprite.1));
        for p in 0..self.nppks {
            let (o, n, _) = self.ppks[p];
            let Some(pack) = pp::Pack::read(fixed::at(&self.f.mem, o..o + n)) else {
                continue;
            };
            if pack.source_digest() != Some(fixed::at(&digest, ..)) {
                continue;
            }
            if pack.flags & pp::FLAG_STROKES != 0 && !self.draws(vd::OP_STROKE_PATH) {
                return;
            }
            let found = pack
                .lookup(name)
                .and_then(|e| Some((e, self.pack_dst(&pack, &pack.entry(e)?, size)?)));
            if let Some((e, dst)) = found {
                self.vec_refs[k] = (p as u16, e, dst);
            }
            return;
        }
    }

    /// Where `entry`'s view box maps to, when its layers draw what the
    /// shapes `svg` recorded for a picture of CSS size `size` (fx) draw:
    /// the same paths, in order, a fill and then a stroke each, with the
    /// same rules and paints, under one scale and translation (within a
    /// rounding of either). The mappings tried: the view box onto the
    /// whole picture, then fitted into it centred (`xMidYMid meet`), then
    /// what the paths' bounds give.
    fn pack_dst(
        &self,
        pack: &fluxor_abi::contracts::picture_pack::Pack,
        entry: &fluxor_abi::contracts::picture_pack::Entry,
        size: (f64, f64),
    ) -> Option<[i32; 4]> {
        let mut b = [[f64::MAX; 2], [f64::MIN; 2], [f64::MAX; 2], [f64::MIN; 2]];
        let strokes = self.pack_walk(pack, entry, None, &mut b)?;
        let vb = entry.view_box;
        let (vx, vy, vw, vh) = (vb.x as f64, vb.y as f64, vb.w as f64, vb.h as f64);
        let (sx, sy) = (size.0 / vw, size.1 / vh);
        let s = sx.min(sy);
        let scale = |a: usize| {
            let e = b[3][a] - b[2][a];
            (e > 0.0).then(|| (b[1][a] - b[0][a]) / e)
        };
        let bounds = match (scale(0), scale(1)) {
            (Some(x), Some(y)) => Some((x, y)),
            (Some(x), None) => Some((x, x)),
            (None, Some(y)) => Some((y, y)),
            (None, None) => None,
        }
        .map(|(x, y)| [x, y, b[0][0] - x * b[2][0], b[0][1] - y * b[2][1]]);
        let tries = [
            Some([sx, sy, -sx * vx, -sy * vy]),
            Some([
                s,
                s,
                (size.0 - s * vw) / 2.0 - s * vx,
                (size.1 - s * vh) / 2.0 - s * vy,
            ]),
            bounds,
        ];
        let m = tries.into_iter().flatten().find(|m| {
            m[0] > 0.0
                && m[1] > 0.0
                && (!strokes || (m[0] - m[1]).abs() <= 1e-3 * m[0])
                && self.pack_walk(pack, entry, Some(*m), &mut b).is_some()
        })?;
        let r = |v: f64| {
            let t = v + 0.5;
            let i = t as i32;
            i - ((i as f64) > t) as i32
        };
        let (x, y) = (m[0] * vx + m[2], m[1] * vy + m[3]);
        Some([r(x), r(y), r(x + m[0] * vw) - r(x), r(y + m[1] * vh) - r(y)])
    }

    /// Walk `entry`'s layers beside the shapes `svg` recorded: with no
    /// mapping, check their structure and gather both bounds into `b`
    /// (the shapes' low and high, the entry's low and high); with mapping
    /// `m` (`[sx, sy, tx, ty]`, the entry's coordinates into the
    /// picture's), check every point and stroke width under it. Whether
    /// some layer strokes, or `None` where they differ.
    fn pack_walk(
        &self,
        pack: &fluxor_abi::contracts::picture_pack::Pack,
        entry: &fluxor_abi::contracts::picture_pack::Entry,
        m: Option<[f64; 4]>,
        b: &mut [[f64; 2]; 4],
    ) -> Option<bool> {
        use fluxor_abi::contracts::picture_pack as pp;
        use vd::path::Command;
        let sv = &self.svg;
        let mut li = 0;
        let mut strokes = false;
        let tol = m.map_or(0.0, |m| 2.0 + m[0].max(m[1]));
        for sh in fixed::at(&sv.vshapes, ..sv.nvshapes) {
            let cmds = &sv.vcmds[sh.cmd0 as usize..(sh.cmd0 + sh.ncmd) as usize];
            for (paint, stroke) in [(sh.fill, false), (sh.stroke, true)] {
                let Some(paint) = paint else {
                    continue;
                };
                let l = entry.layer(li)?;
                li += 1;
                let mode = if stroke {
                    pp::MODE_STROKE
                } else if sh.evenodd {
                    pp::MODE_EVENODD
                } else {
                    pp::MODE_NONZERO
                };
                let current = l.paint == pp::PAINT_CURRENT;
                if l.mode != mode
                    || current != paint.current
                    || (!current && l.colour != paint.colour)
                {
                    return None;
                }
                if stroke {
                    strokes = true;
                    let miter = (sh.miter * 256.0 + 0.5).clamp(256.0, 4096.0) as u16;
                    if l.join != sh.join || l.cap != sh.cap || l.miter_limit != miter {
                        return None;
                    }
                    if let Some(m) = m {
                        if (l.width as f64 * m[0] - sh.width).abs() > tol - 1.0 {
                            return None;
                        }
                    }
                }
                let mut pc = pack.path(l.path)?.commands();
                for c in cmds {
                    let pcmd = pc.next()?;
                    let verb = match pcmd {
                        Command::Move(_) => svg::V_MOVE,
                        Command::Line(_) => svg::V_LINE,
                        Command::Quad(..) => svg::V_QUAD,
                        Command::Cubic(..) => svg::V_CUBIC,
                        Command::Close => svg::V_CLOSE,
                    };
                    if verb != c.verb {
                        return None;
                    }
                    let (pts, n) = pcmd.points();
                    for (j, pt) in pts.iter().enumerate().take(n) {
                        let d = [c.p[j].0, c.p[j].1];
                        let p = [pt[0] as f64, pt[1] as f64];
                        for a in 0..2 {
                            match m {
                                None => {
                                    b[0][a] = b[0][a].min(d[a]);
                                    b[1][a] = b[1][a].max(d[a]);
                                    b[2][a] = b[2][a].min(p[a]);
                                    b[3][a] = b[3][a].max(p[a]);
                                }
                                Some(m) if (m[a] * p[a] + m[2 + a] - d[a]).abs() > tol => {
                                    return None
                                }
                                Some(_) => {}
                            }
                        }
                    }
                }
                if pc.next().is_some() {
                    return None;
                }
            }
        }
        (li == entry.layers() && li > 0).then_some(strokes)
    }

    /// Symbol `i`'s `id` (`emit: pictures`).
    fn ppk_name(&self, i: u16) -> &[u8] {
        let (_, ia, ib, _) = self.ppk_syms[i as usize];
        fixed::at(&self.mem, ia..ib)
    }

    /// `emit: pictures`: compile the sprite `file` (an SVG) into a picture
    /// pack (`picture_pack`, PPK1) in `pack_out`: an entry for each
    /// `<symbol id>`, in document order, drawn as `<svg><use
    /// href="file#id"/></svg>` at its `viewBox`'s size draws it (the same
    /// lowering as a document's picture, so a document's `<use>` of it is
    /// its entry scaled), its view box that size in fx; paths shared
    /// between entries; named by `id`; the sprite's SHA-256 as its source
    /// digest, which a document's compile matches the sprite it reads to.
    /// What a path cannot draw is refused where its symbol is.
    pub fn picture_pack(&mut self, file: Span) {
        use fluxor_abi::contracts::picture_pack as pp;
        self.pack_len = 0;
        self.vec_paths_len = 0;
        let (a, b) = (file.s as usize, (file.s + file.n) as usize);
        let mut n = 0usize;
        let mut over = false;
        let syms = &mut self.ppk_syms;
        let found = svg::symbols(fixed::at(&self.mem, a..b), |tag, (ia, ib), view| {
            if n == MAX_PACK_ENTRIES {
                over = true;
                return;
            }
            syms[n] = (a + tag, a + ia, a + ib, view.unwrap_or([0.0; 4]));
            n += 1;
        });
        if let Err(f) = found {
            self.svg_error(a + f.at, f);
            return;
        }
        if over {
            self.error(
                file.s,
                msg!(b"more symbols than a picture pack Prism builds holds (256)"),
            );
            return;
        }
        if n == 0 {
            self.error(
                file.s,
                msg!(b"a picture pack is built from the `<symbol id>`s of an SVG, and this one has none"),
            );
            return;
        }
        let mut npaths = 0usize;
        // The entries' bodies, built in `vec_out`; the paths in `vec_paths`.
        let mut body = 0usize;
        for e in 0..n {
            let (tag, ia, ib, v) = self.ppk_syms[e];
            let pos = tag as u32;
            if v[2] <= 0.0 || v[3] <= 0.0 {
                self.error(
                    pos,
                    msg!(b"a `<symbol>` in a picture pack needs a `viewBox` of some size: it is the entry's view box"),
                );
                continue;
            }
            let mut id = [0u8; 128];
            let idn = ib - ia;
            let id_ok = idn <= id.len()
                && self.mem[ia..ib].iter().all(|&c| {
                    c > b' ' && !matches!(c, b'"' | b'\'' | b'<' | b'>' | b'&' | b'%' | b'#')
                });
            if !id_ok {
                self.error(
                    pos,
                    msg!(b"a picture pack names an entry by its `<symbol>`'s `id`, which here is too long or has a character a name cannot"),
                );
                continue;
            }
            fixed::put(&mut id, 0, fixed::at(&self.mem, ia..ib));
            // `<svg><use href="p#id" width="w" height="h"/></svg>`, at the
            // viewBox's size.
            let (fw, fh) = (
                (v[2] * FX as f64 + 0.5) as i32,
                (v[3] * FX as f64 + 0.5) as i32,
            );
            let syn = self.ml;
            let mut wnum = [0u8; 24];
            let mut hnum = [0u8; 24];
            let wn = fmt_num(v[2], &mut wnum);
            let hn = fmt_num(v[3], &mut hnum);
            let pushed = self.push_mem(b"<svg><use href=\"p#")
                && self.push_mem(fixed::at(&id, ..idn))
                && self.push_mem(b"\" width=\"")
                && self.push_mem(fixed::at(&wnum, ..wn))
                && self.push_mem(b"\" height=\"")
                && self.push_mem(fixed::at(&hnum, ..hn))
                && self.push_mem(b"\"/></svg>");
            if !pushed || fw <= 0 || fh <= 0 {
                self.error(pos, msg!(b"a picture pack larger than Prism holds"));
                return;
            }
            let end = self.ml;
            let Ok(mut root) = svg::root(fixed::at(&self.mem, syn..end)) else {
                continue;
            };
            root.width = Some(v[2]);
            root.height = Some(v[3]);
            let src = svg::Src {
                mem: fixed::at(&self.mem, ..),
                at: syn,
                end,
                doc: &[],
                file: Some((b"p", a, b)),
                font: svg::NO_FONT,
            };
            let drawn = self
                .svg
                .vectors(&src, &root, fw as f64, fh as f64, [0, 0, 0, 0xFF], false);
            // What it drew needing a program (known once drawn).
            let carried = if self.svg.progged {
                Err(svg::Fail {
                    at: pos as usize,
                    msg: msg!(b"a picture pack symbol with a gradient, pattern, clip path, mask, dash or nested opacity, which a picture pack does not carry yet"),
                })
            } else {
                Ok(())
            };
            if let Err(f) = drawn.and(carried) {
                // Where in the sprite, else at the symbol.
                let at = if (a..b).contains(&f.at) {
                    f.at as u32
                } else {
                    pos
                };
                self.error(at, f.msg);
                continue;
            }
            // The entry: its view box, then a layer for each fill and each
            // stroke.
            let at = body;
            let mut layers = 0usize;
            body += pp::ENTRY_HEADER;
            for si in 0..self.svg.nvshapes {
                let sh = self.svg.vshapes[si];
                let cmds = &self.svg.vcmds[sh.cmd0 as usize..(sh.cmd0 + sh.ncmd) as usize];
                let pat = self.vec_paths_len;
                let len = encode_path(cmds, &mut self.vec_paths[pat..]).filter(|&len| {
                    vd::path::Path::check(fixed::at(&self.vec_paths, pat..pat + len)).is_ok()
                });
                let Some(len) = len else {
                    self.error(
                        pos,
                        msg!(b"a picture pack's path that `VideoDraw` cannot hold"),
                    );
                    return;
                };
                // One path for every entry that draws it.
                let path = match (0..npaths).find(|&i| {
                    let (o, l) = self.ppk_paths[i];
                    let (o, l) = (o as usize, l as usize);
                    l == len && self.vec_paths[o..o + l] == self.vec_paths[pat..pat + len]
                }) {
                    Some(i) => i,
                    None => {
                        if npaths == MAX_VEC_SHAPES {
                            self.error(
                                pos,
                                msg!(b"more paths than a picture pack Prism builds holds (1024)"),
                            );
                            return;
                        }
                        self.ppk_paths[npaths] = (pat as u32, len as u32);
                        self.vec_paths_len += len;
                        npaths += 1;
                        npaths - 1
                    }
                };
                for (paint, stroke) in [(sh.fill, false), (sh.stroke, true)] {
                    let Some(paint) = paint else {
                        continue;
                    };
                    if body + pp::LAYER > VEC_OUT {
                        self.error(pos, msg!(b"a picture pack larger than Prism holds"));
                        return;
                    }
                    let l = &mut self.vec_out[body..body + pp::LAYER];
                    l.fill(0);
                    put32(l, pp::LAYER_PATH, path as u32);
                    l[pp::LAYER_MODE] = if stroke {
                        pp::MODE_STROKE
                    } else if sh.evenodd {
                        pp::MODE_EVENODD
                    } else {
                        pp::MODE_NONZERO
                    };
                    if paint.current {
                        l[pp::LAYER_PAINT] = pp::PAINT_CURRENT;
                    } else {
                        fixed::put(l, pp::LAYER_COLOUR, &paint.colour);
                    }
                    if stroke {
                        l[pp::LAYER_JOIN] = sh.join;
                        l[pp::LAYER_CAP] = sh.cap;
                        let width = (sh.width + 0.5).clamp(0.0, 65536.0) as i32;
                        put32(l, pp::LAYER_WIDTH, width as u32);
                        let miter = (sh.miter * 256.0 + 0.5).clamp(256.0, 4096.0) as u16;
                        put16(l, pp::LAYER_MITER, miter);
                    }
                    body += pp::LAYER;
                    layers += 1;
                }
            }
            let h = &mut self.vec_out[at..at + pp::ENTRY_HEADER];
            h.fill(0);
            put32(h, 8, fw as u32);
            put32(h, 12, fh as u32);
            put16(h, pp::ENTRY_LAYERS, layers as u16);
            self.ppk_ents[e] = at as u32;
        }
        if self.errors > 0 {
            return;
        }
        // The names, sorted by their bytes, no two alike.
        let mut order = [0u16; MAX_PACK_ENTRIES];
        for (i, o) in order.iter_mut().enumerate().take(n) {
            *o = i as u16;
        }
        for i in 1..n {
            let mut j = i;
            while j > 0 && self.ppk_name(*fixed::at(&order[..], j)) < self.ppk_name(order[j - 1]) {
                order.swap(j, j - 1);
                j -= 1;
            }
        }
        for i in 1..n {
            if self.ppk_name(*fixed::at(&order[..], i)) == self.ppk_name(order[i - 1]) {
                let tag = self.ppk_syms[order[i].max(order[i - 1]) as usize].0;
                self.error(
                    tag as u32,
                    msg!(b"two `<symbol>`s of a picture pack with one `id`"),
                );
                return;
            }
        }
        // The sections, in tag order: `ents`, `name`, `path`, `srcd`.
        let align = |v: usize| (v + 3) & !3;
        let ents_len = 4 + 4 * n + body;
        let names_len = align(
            4 + (0..n)
                .map(|i| pp::NAME_RECORD + self.ppk_name(i as u16).len())
                .sum::<usize>(),
        );
        let path_len = 4 + 4 * npaths + self.vec_paths_len;
        let ents_at = pp::HEADER + 4 * pp::DIR_ENTRY;
        let names_at = align(ents_at + ents_len);
        let path_at = names_at + names_len;
        let srcd_at = align(path_at + path_len);
        let total = srcd_at + 32;
        if total > VEC_OUT {
            self.error(file.s, msg!(b"a picture pack larger than Prism holds"));
            return;
        }
        let digest = fluxor_sdk::crypto::sha256::sha256(fixed::at(&self.mem, a..b));
        let out = &mut self.pack_out;
        out[..total].fill(0);
        fixed::put(out, 0, &pp::MAGIC);
        out[pp::OFF_FLAGS] = if (0..n).any(|e| {
            let at = self.ppk_ents[e] as usize;
            let layers = u16_at(&self.vec_out, at + pp::ENTRY_LAYERS) as usize;
            (0..layers).any(|k| {
                self.vec_out[at + pp::ENTRY_HEADER + k * pp::LAYER + pp::LAYER_MODE]
                    == pp::MODE_STROKE
            })
        }) {
            pp::FLAG_STROKES
        } else {
            0
        };
        put16(out, pp::OFF_SECTIONS, 4);
        put32(out, pp::OFF_ENTRIES, n as u32);
        for (i, (t, at, len)) in [
            (pp::TAG_ENTRIES, ents_at, ents_len),
            (pp::TAG_NAMES, names_at, names_len),
            (pp::TAG_PATHS, path_at, path_len),
            (pp::TAG_SOURCE_DIGEST, srcd_at, 32),
        ]
        .into_iter()
        .enumerate()
        {
            let d = pp::HEADER + i * pp::DIR_ENTRY;
            put32(out, d, t);
            put32(out, d + 4, at as u32);
            put32(out, d + 8, len as u32);
        }
        put32(out, ents_at, n as u32);
        for e in 0..n {
            put32(
                out,
                ents_at + 4 + 4 * e,
                (4 + 4 * n) as u32 + self.ppk_ents[e],
            );
        }
        fixed::put(out, ents_at + 4 + 4 * n, fixed::at(&self.vec_out, ..body));
        put32(out, names_at, n as u32);
        let mut at = names_at + 4;
        for &i in fixed::at(&order, ..n) {
            let (_, ia, ib, _) = self.ppk_syms[i as usize];
            put32(out, at, i as u32);
            put16(out, at + 4, (ib - ia) as u16);
            at += pp::NAME_RECORD;
            fixed::put(out, at, fixed::at(&self.mem, ia..ib));
            at += ib - ia;
        }
        put32(out, path_at, npaths as u32);
        for i in 0..npaths {
            put32(
                out,
                path_at + 4 + 4 * i,
                (4 + 4 * npaths) as u32 + self.ppk_paths[i].0,
            );
        }
        out[path_at + 4 + 4 * npaths..path_at + path_len]
            .copy_from_slice(fixed::at(&self.vec_paths, ..self.vec_paths_len));
        fixed::put(out, srcd_at, &digest);
        if pp::Pack::parse(fixed::at(out, ..total)).is_err() {
            self.error(
                file.s,
                msg!(b"the picture pack Prism built does not hold together"),
            );
            return;
        }
        self.pack_len = total;
    }

    /// A picture refused: where in the document, or in the file it read,
    /// `at` is (an offset into `mem`).
    fn svg_error(&mut self, at: usize, f: svg::Fail) {
        self.error(at as u32, f.msg);
    }

    /// How many in-flow items container `e` may hold: each child, each of
    /// a template's at its `data-max` (a windowed one once, as admission
    /// counts it); with `all`, the boxes out of its flow too (a block
    /// places them where its flow had reached).
    fn flex_items(&self, e: u16, all: bool) -> u32 {
        let mut n = 0u32;
        let mut c = self.els[e as usize].first;
        while c != NO {
            let ch = &self.els[c as usize];
            if ch.kind == K_EACH {
                let m = if self.windowed(c) {
                    1
                } else {
                    self.attr(c, b"data-max")
                        .and_then(|a| int(self.bytes(a.val)))
                        .unwrap_or(1)
                        .max(1) as u32
                };
                n = n.saturating_add(m.saturating_mul(self.flex_items(c, all)));
            } else if !ch.skip && (all || !out_of_flow(ch.st_position)) {
                n = n.saturating_add(1);
            }
            c = ch.next;
        }
        n
    }

    /// Whether template `t` can be windowed: it is the only child of a
    /// scroll container that is a grid, or a column whose items all have
    /// the same fixed height; and it has one item root, always shown.
    fn windowed(&self, t: u16) -> bool {
        let p = self.els[t as usize].parent;
        if p == NO || self.attr(p, b"data-scroll").is_none() {
            return false;
        }
        let pk = self.els[p as usize].kind;
        // A row scrolled across on one line, from its start.
        let flow = self.els[p as usize].st_flow;
        let row = pk == K_ROW && flow & (FLOW_WRAP | FLOW_WRAP_REVERSE | FLOW_REVERSE) == 0;
        if pk != K_GRID && pk != K_COLUMN && !row {
            return false;
        }
        if self.only_child(p) != Some(t) {
            return false;
        }
        let Some(item) = self.only_child(t) else {
            return false;
        };
        if self.attr(item, b"data-show").is_some() || self.attr(item, b"data-hide").is_some() {
            return false;
        }
        let it = self.els[item as usize];
        // A column's items must all be the same height (a row's the same
        // width): a fixed one that neither grows nor shrinks.
        if (pk == K_COLUMN || row)
            && !(it.st_size.is_some() && !it.st_basis_set && it.st_grow == 0 && it.st_shrink == 0)
        {
            return false;
        }
        // No condition may hide an item or change its height.
        (it.row_first as usize..it.row_first as usize + it.row_count as usize).all(|r| {
            let row = self.rows[r];
            row.cond.is_none() || row.mask & (M_MAIN | M_DISPLAY) == 0
        })
    }

    /// The first child of `e` that is in the image, or NO.
    fn first_kept(&self, e: u16) -> u16 {
        let mut c = self.els[e as usize].first;
        while c != NO && self.els[c as usize].skip {
            c = self.els[c as usize].next;
        }
        c
    }

    /// The one child of `e` that is in the image, if it has exactly one.
    fn only_child(&self, e: u16) -> Option<u16> {
        let mut one = None;
        let mut c = self.els[e as usize].first;
        while c != NO {
            if !self.els[c as usize].skip {
                if one.is_some() {
                    return None;
                }
                one = Some(c);
            }
            c = self.els[c as usize].next;
        }
        one
    }

    fn within(&self, e: u16, anc: u16) -> bool {
        let mut p = self.els[e as usize].parent;
        while p != NO {
            if p == anc {
                return true;
            }
            p = self.els[p as usize].parent;
        }
        false
    }

    fn preorder(&self, e: u16, order: &mut [u16; MAX_EL], count: &mut usize) {
        if *count >= MAX_EL {
            return;
        }
        order[*count] = e;
        *count += 1;
        let mut c = self.els[e as usize].first;
        while c != NO {
            if !self.els[c as usize].skip {
                self.preorder(c, order, count);
            }
            c = self.els[c as usize].next;
        }
    }
}

const EM_BYTES: usize = 64 * 1024;
const EM_ITEMS: usize = 2048;

/// The image's shared sections while they are written: the row list, the
/// rows and expressions (each kept once), and the strings.
pub struct Emit {
    list: [u16; MAX_ROWS],
    nlist: usize,
    rows: [u8; EM_BYTES],
    rows_len: usize,
    row_at: [u16; EM_ITEMS],
    nrow: usize,
    xs: [u8; EM_BYTES],
    xs_len: usize,
    x_at: [(u16, u16); EM_ITEMS],
    nx: usize,
    strings: [u8; EM_BYTES],
    slen: usize,
}

impl C {
    /// Expression `x` in the image, with its end marker: its offset. An
    /// expression already there is shared.
    fn put_expr(&mut self, x: X) -> u16 {
        let n = x.len as usize;
        let a = x.off as usize;
        for k in 0..self.em.nx {
            let (o, l) = *fixed::at(&self.em.x_at[..], k);
            if l as usize == n + 1
                && (*fixed::at(&self.em.xs[..], o as usize..o as usize + n)) == self.xs[a..a + n]
            {
                return o;
            }
        }
        let off = self.em.xs_len;
        if off + n + 1 > EM_BYTES || off + n + 1 > 0xFFFE || self.em.nx >= EM_ITEMS {
            self.error(0, msg!(b"too many expressions"));
            return NO;
        }
        for k in 0..n {
            (*fixed::at_mut(&mut self.em.xs[..], off + k)) = self.xs[a + k];
        }
        (*fixed::at_mut(&mut self.em.xs[..], off + n)) = X_END;
        self.em.xs_len += n + 1;
        (*fixed::at_mut(&mut self.em.x_at[..], self.em.nx)) = (off as u16, (n + 1) as u16);
        self.em.nx += 1;
        off as u16
    }

    /// Append style row `r` to the row list, sharing an identical row.
    fn put_row(&mut self, r: &Row) {
        let cond = match r.cond {
            Some(x) => self.put_expr(x),
            None => NO,
        };
        let mut b = [0u8; ROW_MAX + 2 + anim::PAY_MAX];
        let mut n = r.st.encode(cond, &mut b);
        if n > ROW_MAX {
            self.error(0, msg!(b"a style row is too long"));
            return;
        }
        if r.mask & M_TIME != 0 {
            let p = self.anims.payload(r.time);
            fixed::put(&mut b, n, &(p.len() as u16).to_le_bytes());
            fixed::put(&mut b, n + 2, p);
            n += 2 + p.len();
        }
        let mut at = NO;
        for k in 0..self.em.nrow {
            let o = (*fixed::at(&self.em.row_at[..], k)) as usize;
            if o + n <= self.em.rows_len
                && (*fixed::at(&self.em.rows[..], o..o + n)) == (*fixed::at(&b[..], ..n))
                && Style::decode(fixed::at(&self.em.rows, o..self.em.rows_len)).map(|r| r.2)
                    == Some(n)
            {
                at = o as u16;
                break;
            }
        }
        if at == NO {
            let o = self.em.rows_len;
            if o + n > EM_BYTES || o + n > 0xFFFE || self.em.nrow >= EM_ITEMS {
                self.error(0, msg!(b"too many style rows"));
                return;
            }
            copy(
                fixed::at_mut(&mut self.em.rows[..], o..o + n),
                fixed::at(&b, ..n),
            );
            self.em.rows_len += n;
            (*fixed::at_mut(&mut self.em.row_at[..], self.em.nrow)) = o as u16;
            self.em.nrow += 1;
            at = o as u16;
        }
        if self.em.nlist >= MAX_ROWS {
            self.error(0, msg!(b"too many style rows"));
            return;
        }
        self.em.list[self.em.nlist] = at;
        self.em.nlist += 1;
    }

    /// Resource `k`'s record (`document::RESOURCE`), its URLs put among
    /// the strings: its static need, from its URL resolved against
    /// the document's (`file:` and the HTML's path, when that path is
    /// absolute, as a build step's `input` is; a graph asset's `asset://`
    /// URL or a document's http(s) URL as it is, its reads a file's).
    fn resource_record(&mut self, k: usize) -> [u8; RESOURCE] {
        let r = self.res[k];
        let mut rec = [0u8; RESOURCE];
        rec[0] = r.dest;
        let mut base = [0u8; URL_BYTES];
        let mut b = resource::Out::new(&mut base);
        let doc = self.files[0].name;
        if self.nfiles > 0 && self.bytes(doc).first().copied() == Some(b'/') {
            b.put(b"file://");
            for &c in self.bytes(doc) {
                if c.is_ascii_alphanumeric() || fluxor_rt::has_byte(b"/-._~!$&'()*+,;=:@", c) {
                    b.push(c);
                } else {
                    const HEX: &[u8; 16] = b"0123456789ABCDEF";
                    b.push(b'%');
                    b.push(HEX[(c >> 4) as usize]);
                    b.push(HEX[(c & 15) as usize]);
                }
            }
        } else if self.nfiles > 0
            && (self.bytes(doc).starts_with(b"asset://") || nested::web(self.bytes(doc)))
        {
            // A graph asset's page, or a document read by URL:
            // its URL is its own.
            b.put(self.bytes(doc));
        }
        let base_len = if b.over { 0 } else { b.len };
        let mut out = [0u8; URL_BYTES];
        let mut o = resource::Out::new(&mut out);
        let url = self.bytes(r.url);
        // Unresolved (a relative document path, or a URL that is not
        // one): only its own scheme is known.
        let resolved =
            base_len > 0 && resource::resolve(fixed::at(&base, ..base_len), url, &mut o).is_ok();
        let n = if resolved { o.len } else { 0 };
        let scheme = if resolved {
            resource::split(fixed::at(&out, ..n)).scheme
        } else {
            resource::split(url).scheme
        }
        .map_or(resource::scheme::OTHER, resource::scheme_kind);
        // A URL with no scheme is relative: a file beside the document.
        let relative = !resolved && resource::split(url).scheme.is_none();
        rec[1] = if relative {
            resource::scheme::FILE
        } else {
            scheme
        };
        rec[2] = match rec[1] {
            resource::scheme::FILE | resource::scheme::ASSET => NEED_FILES,
            resource::scheme::HTTP | resource::scheme::HTTPS => NEED_HTTP,
            _ => NEED_NONE,
        };
        let at = self.put_string(r.url);
        put32(&mut rec, 4, at as u32);
        put16(&mut rec, 8, r.url.n as u16);
        let at = self.put_bytes(fixed::at(&out, ..n));
        put32(&mut rec, 10, at as u32);
        put16(&mut rec, 14, n as u16);
        if (self.lazy & !self.eager) >> k & 1 != 0 {
            rec[3] = RS_LAZY;
        }
        rec
    }

    /// Put bytes the compiler made among the strings.
    fn put_bytes(&mut self, b: &[u8]) -> usize {
        let off = self.em.slen;
        if off + b.len() > EM_BYTES {
            self.error(0, b"too much text");
            return 0;
        }
        fixed::put(&mut self.em.strings, off, b);
        self.em.slen += b.len();
        off
    }

    fn put_string(&mut self, s: Span) -> usize {
        let off = self.em.slen;
        let n = s.n as usize;
        if off + n > EM_BYTES {
            self.error(0, b"too much text");
            return 0;
        }
        let a = s.s as usize;
        for k in 0..n {
            (*fixed::at_mut(&mut self.em.strings[..], off + k)) = self.mem[a + k];
        }
        self.em.slen += n;
        off
    }
}

/// Whether a doctype's identifiers (`rest`: `PUBLIC "p" ["s"]` or
/// `SYSTEM "s"`) are ones that leave the document in no-quirks mode (HTML
/// §13.2.6.4.1): a W3C public identifier that no quirks or limited-quirks
/// prefix begins (each W3C one is an HTML 2.0-4.0 or `W3 HTML` DTD, or an
/// XHTML 1.0 Frameset or Transitional one) or HTML 4.01 Strict's, and a
/// system identifier at w3.org (not the one quirks list names) or
/// `about:legacy-compat`. What is not certainly no-quirks is `false`.
fn no_quirks(rest: &[u8]) -> bool {
    let starts = |s: &[u8], p: &[u8]| s.len() >= p.len() && s[..p.len()].eq_ignore_ascii_case(p);
    let public = starts(rest, b"public");
    if !public && !starts(rest, b"system") {
        return false;
    }
    let mut ids: [&[u8]; 2] = [b"", b""];
    let mut n = 0;
    let mut r = trim(fixed::at(rest, 6..));
    while let Some(&q) = r.first() {
        let k = (*fixed::at(r, 1..)).iter().position(|&c| c == q);
        let (Some(k), true) = (k, (q == b'"' || q == b'\'') && n < 2) else {
            return false;
        };
        ids[n] = fixed::at(r, 1..1 + k);
        n += 1;
        r = trim(fixed::at(r, k + 2..));
    }
    let (p, s) = if public {
        (Some(ids[0]), ids[1])
    } else {
        (None, ids[0])
    };
    let quirky = |p: &[u8]| {
        [
            &b"-//w3c//dtd html "[..],
            b"-//w3c//dtd w3 html//",
            b"-//w3c//dtd xhtml 1.0 frameset//",
            b"-//w3c//dtd xhtml 1.0 transitional//",
        ]
        .iter()
        .any(|q| starts(p, q))
    };
    n > 0
        && n <= 1 + public as usize
        && p.is_none_or(|p| {
            starts(p, b"-//w3c//dtd html 4.01//") || (starts(p, b"-//w3c//dtd") && !quirky(p))
        })
        && ((n < 2 && public)
            || starts(s, b"http://www.w3.org/")
            || (!public && matches!(as_word(s), "about:legacy-compat")))
}

/// What a `<` starts: text, a comment or other markup skipped, a doctype,
/// a start tag, an end tag.
const TK_TEXT: u8 = 0;
const TK_SKIP: u8 = 1;
const TK_DOCTYPE: u8 = 2;
const TK_START: u8 = 3;
const TK_END: u8 = 4;

/// What the `<` at the start of `m` starts (`TK_*`), and the bytes up to
/// where that ends: to its `>` for markup skipped (the end of `m` when
/// there is none), none for a tag (`tag_token` reads it), one for a `<`
/// that is text.
fn markup(m: &[u8]) -> (u8, usize) {
    let at = |k: usize| m.get(k).copied();
    let alpha = |c: Option<u8>| c.is_some_and(|c| c.is_ascii_alphabetic());
    let to_gt = |from: usize| find(fixed::at(m, from..), b">").map_or(m.len(), |k| from + k + 1);
    if m.starts_with(b"<!--") {
        (TK_SKIP, comment_end(m).unwrap_or(m.len()))
    } else if m.len() >= 9 && m[2..9].eq_ignore_ascii_case(b"doctype") {
        (TK_DOCTYPE, to_gt(9))
    } else if at(1) == Some(b'!') || at(1) == Some(b'?') {
        // A bogus comment, to the next `>`.
        (TK_SKIP, to_gt(2))
    } else if at(1) == Some(b'/') && at(2) == Some(b'>') {
        // `</>`: nothing.
        (TK_SKIP, 3)
    } else if at(1) == Some(b'/') && at(2).is_some() && !alpha(at(2)) {
        // `</` and no tag name: a bogus comment.
        (TK_SKIP, to_gt(2))
    } else if alpha(at(1)) {
        (TK_START, 0)
    } else if at(1) == Some(b'/') && alpha(at(2)) {
        (TK_END, 0)
    } else {
        // A `<` that starts no markup is text (`a < b`, `<3`, `</` at the
        // end).
        (TK_TEXT, 1)
    }
}

/// HTML's insertion modes for a document's structure (§13.2.6.4), in
/// order: `after body` stands for `after after body` too.
const M_INITIAL: u8 = 0;
const M_BEFORE_HTML: u8 = 1;
const M_BEFORE_HEAD: u8 = 2;
const M_IN_HEAD: u8 = 3;
const M_IN_HEAD_NOSCRIPT: u8 = 4;
const M_AFTER_HEAD: u8 = 5;
const M_IN_BODY: u8 = 6;
const M_AFTER_BODY: u8 = 7;

/// The tree being built: the stack of open elements, the insertion mode,
/// and the `head` element.
struct Tree {
    stack: [u16; MAX_DEPTH],
    depth: usize,
    mode: u8,
    head: u16,
}

impl Tree {
    /// The current node (NO before `html`).
    fn current(&self) -> u16 {
        if self.depth > 0 {
            *fixed::at(&self.stack[..], self.depth - 1)
        } else {
            NO
        }
    }
}

/// A tag token: its name, where it starts, its attributes (`nattr` from
/// `attrs`), and whether it ends `/>`.
#[derive(Clone, Copy)]
struct Tag {
    name: Span,
    pos: u32,
    attrs: u16,
    nattr: u16,
    self_closing: bool,
}

/// Where the comment at the start of `m` (`<!--`) ends: after `-->`,
/// `--!>`, or at once for `<!-->` and `<!--->`; `None` when it runs to the
/// end of the file.
fn comment_end(m: &[u8]) -> Option<usize> {
    let body = fixed::at(m, 4..);
    if body.starts_with(b">") {
        return Some(5);
    }
    if body.starts_with(b"->") {
        return Some(6);
    }
    (0..body.len()).find_map(|k| {
        if (*fixed::at(body, k..)).starts_with(b"-->") {
            Some(4 + k + 3)
        } else if (*fixed::at(body, k..)).starts_with(b"--!>") {
            Some(4 + k + 4)
        } else {
            None
        }
    })
}

/// A raw text element's content from `m[i]`: where its end tag
/// (`</name`, any case, then white space, `/` or `>`) starts, and where
/// that tag ends; the end of `m` for both when it has none.
fn raw_end(m: &[u8], i: usize, name: &[u8]) -> (usize, usize) {
    let mut k = i;
    while k + 2 + name.len() <= m.len() {
        if (*fixed::at(m, k)) == b'<'
            && (*fixed::at(m, k + 1)) == b'/'
            && (*fixed::at(m, k + 2..k + 2 + name.len())).eq_ignore_ascii_case(name)
        {
            // `</name` at the end of the file is text: no tag begins.
            let after = m.get(k + 2 + name.len()).copied();
            if after.is_some_and(|c| is_space(c) || c == b'/' || c == b'>') {
                let close = find(fixed::at(m, k..), b">").map_or(m.len(), |z| k + z + 1);
                return (k, close);
            }
        }
        k += 1;
    }
    (m.len(), m.len())
}

/// The bytes of a newline at `m[i]` (LF, or CR LF), else 0.
fn newline_at(m: &[u8], i: usize) -> usize {
    match m.get(i..) {
        Some([b'\n', ..]) => 1,
        Some([b'\r', b'\n', ..]) => 2,
        _ => 0,
    }
}

/// HTML's special elements (§13.2.4.2), which an end tag for another
/// element does not close past.
fn special(t: &[u8]) -> bool {
    words(b"address applet area article aside base basefont bgsound blockquote body br button caption center col colgroup dd details dir div dl dt embed fieldset figcaption figure footer form frame frameset h1 h2 h3 h4 h5 h6 head header hgroup hr html iframe img input keygen li link listing main marquee menu meta nav noembed noframes noscript object ol p param plaintext pre script search section select source style summary table tbody td template textarea tfoot th thead title tr track ul wbr xmp", t)
}

/// The end tags HTML closes only when their element is in scope, popping
/// what is open above it (and ignores otherwise).
fn scoped_end(t: &[u8]) -> bool {
    words(b"address applet article aside blockquote button center dd details dialog dir div dl dt fieldset figcaption figure footer form header hgroup listing main marquee menu nav object ol pre search section summary ul", t)
}

/// Where `tree_dump` writes.
struct Dump<'a> {
    out: &'a mut [u8],
    n: usize,
    full: bool,
}

impl Dump<'_> {
    fn put(&mut self, b: &[u8]) {
        match self.out.get_mut(self.n..self.n + b.len()) {
            Some(d) => {
                d.copy_from_slice(b);
                self.n += b.len();
            }
            None => self.full = true,
        }
    }

    /// Start a line `depth` levels down.
    fn line(&mut self, depth: usize) {
        self.put(b"| ");
        for _ in 0..depth {
            self.put(b"  ");
        }
    }
}

struct Parser {
    i: usize,
    end: usize,
    ok: bool,
    index: bool,
}

impl Parser {
    fn ws(&mut self, m: &[u8]) {
        while self.i < self.end && is_space(*fixed::at(m, self.i)) {
            self.i += 1;
        }
    }

    fn eat(&mut self, m: &[u8], t: &[u8]) -> bool {
        self.ws(m);
        if (*fixed::at(m, self.i..self.end)).starts_with(t) {
            self.i += t.len();
            true
        } else {
            false
        }
    }
}

/// Copy as much of `s` as fits into `d`. (A length mismatch panic links
/// nothing a module can carry.)
fn copy(d: &mut [u8], s: &[u8]) {
    for (a, b) in d.iter_mut().zip(s) {
        *a = *b;
    }
}

/// `cmds` as a `VideoDraw` path (PATH_FX): its box and counts, then each
/// verb and its points, in fx rounded to the nearest. `None` when it does
/// not fit `out`, a point leaves the contract's range, or it has too many
/// commands or segments.
/// An SVG `transform` attribute `v` (SVG 1.1 §7.6: `matrix`, `translate`,
/// `scale`, `rotate`, `skewX`, `skewY`, their numbers separated by white
/// space or commas) as a CSS `transform` into `out`: lengths in px, angles
/// in degrees, `rotate(a x y)` about its point; empty, `none`. Its length,
/// or `None` where it is not one or `out` is short.
fn svg_transform(v: &[u8], out: &mut [u8]) -> Option<usize> {
    let mut n = 0;
    let mut put = |b: &[u8], n: &mut usize| -> Option<()> {
        out.get_mut(*n..*n + b.len())?.copy_from_slice(b);
        *n += b.len();
        Some(())
    };
    let sep = |c: u8| is_space(c) || c == b',';
    let mut i = 0;
    loop {
        while i < v.len() && sep(v[i]) {
            i += 1;
        }
        if i == v.len() {
            break;
        }
        let f = i;
        while i < v.len() && v[i].is_ascii_alphabetic() {
            i += 1;
        }
        let name = fixed::at(v, f..i);
        while i < v.len() && is_space(v[i]) {
            i += 1;
        }
        if v.get(i) != Some(&b'(') {
            return None;
        }
        let close = i + (*fixed::at(v, i..)).iter().position(|&c| c == b')')?;
        // Its numbers.
        let mut a = [&b""[..]; 6];
        let mut k = 0;
        for w in (*fixed::at(v, i + 1..close))
            .split(|&c| sep(c))
            .filter(|w| !w.is_empty())
        {
            let ok = w
                .iter()
                .all(|&c| c.is_ascii_digit() || matches!(c, b'.' | b'-' | b'+' | b'e' | b'E'));
            if k == 6 || !ok {
                return None;
            }
            a[k] = w;
            k += 1;
        }
        i = close + 1;
        if n > 0 {
            put(b" ", &mut n)?;
        }
        match (as_word(name), k) {
            ("matrix", 6) => {
                put(b"matrix(", &mut n)?;
                for (j, w) in a.iter().enumerate() {
                    put(if j > 0 { b"," } else { b"" }, &mut n)?;
                    put(w, &mut n)?;
                }
                put(b")", &mut n)?;
            }
            ("translate", 1 | 2) => {
                put(b"translate(", &mut n)?;
                put(a[0], &mut n)?;
                put(b"px,", &mut n)?;
                put(if k == 2 { a[1] } else { b"0" }, &mut n)?;
                put(b"px)", &mut n)?;
            }
            ("scale", 1 | 2) => {
                put(b"scale(", &mut n)?;
                put(a[0], &mut n)?;
                put(b",", &mut n)?;
                put(a[k - 1], &mut n)?;
                put(b")", &mut n)?;
            }
            ("rotate" | "skewX" | "skewY", 1) | ("rotate", 3) => {
                if k == 3 {
                    put(b"translate(", &mut n)?;
                    put(a[1], &mut n)?;
                    put(b"px,", &mut n)?;
                    put(a[2], &mut n)?;
                    put(b"px) ", &mut n)?;
                }
                put(name, &mut n)?;
                put(b"(", &mut n)?;
                put(a[0], &mut n)?;
                put(b"deg)", &mut n)?;
                if k == 3 {
                    put(b" translate(", &mut n)?;
                    for (j, w) in [a[1], a[2]].iter().enumerate() {
                        // Negated: its sign turned.
                        let (sign, digits): (&[u8], &[u8]) = match w.first() {
                            Some(b'-') => (b"", fixed::at(w, 1..)),
                            Some(b'+') => (b"-", fixed::at(w, 1..)),
                            _ => (b"-", w),
                        };
                        put(sign, &mut n)?;
                        put(digits, &mut n)?;
                        put(if j == 0 { b"px," } else { b"px)" }, &mut n)?;
                    }
                }
            }
            _ => return None,
        }
    }
    if n == 0 {
        put(b"none", &mut n)?;
    }
    Some(n)
}

fn encode_path(cmds: &[svg::VCmd], out: &mut [u8]) -> Option<usize> {
    // The contract's limits: coordinates within 2^20 fx, 65,535 commands,
    // 65,536 flattened segments (a curve may take 64).
    const COORD_MAX: i64 = 1 << 20;
    let round = |v: f64| -> Option<i32> {
        let r = if v >= 0.0 { v + 0.5 } else { v - 0.5 } as i64;
        (r.abs() <= COORD_MAX).then_some(r as i32)
    };
    let (mut x0, mut y0, mut x1, mut y1) = (i32::MAX, i32::MAX, i32::MIN, i32::MIN);
    let mut len = 24;
    let mut edges: u64 = 0;
    for c in cmds {
        let n = match c.verb {
            svg::V_MOVE | svg::V_LINE => 1,
            svg::V_QUAD => 2,
            svg::V_CUBIC => 3,
            _ => 0,
        };
        edges += match c.verb {
            svg::V_MOVE | svg::V_LINE => 1,
            svg::V_QUAD | svg::V_CUBIC => 64,
            _ => 0,
        };
        len += 1 + 8 * n;
        for &(x, y) in fixed::at(&c.p, ..n) {
            let (x, y) = (round(x)?, round(y)?);
            x0 = x0.min(x);
            y0 = y0.min(y);
            x1 = x1.max(x);
            y1 = y1.max(y);
        }
    }
    if cmds.is_empty() || cmds.len() > 65_535 || edges > 65_536 || len > out.len() {
        return None;
    }
    put32(out, 0, x0 as u32);
    put32(out, 4, y0 as u32);
    put32(out, 8, x1 as u32);
    put32(out, 12, y1 as u32);
    put32(out, 16, cmds.len() as u32);
    put32(out, 20, edges as u32);
    let mut at = 24;
    for c in cmds {
        (*fixed::at_mut(&mut out[..], at)) = c.verb;
        at += 1;
        let n = match c.verb {
            svg::V_MOVE | svg::V_LINE => 1,
            svg::V_QUAD => 2,
            svg::V_CUBIC => 3,
            _ => 0,
        };
        for &(x, y) in fixed::at(&c.p, ..n) {
            put32(out, at, round(x)? as u32);
            put32(out, at + 4, round(y)? as u32);
            at += 8;
        }
    }
    Some(at)
}

/// `v` (above zero) as a decimal, to four places, trailing zeros dropped.
fn fmt_num(v: f64, out: &mut [u8; 24]) -> usize {
    let scaled = (v * 10_000.0 + 0.5) as u64;
    let (int, mut frac) = (scaled / 10_000, scaled % 10_000);
    let mut digits = [0u8; 20];
    let mut k = 0;
    let mut i = int;
    loop {
        (*fixed::at_mut(&mut digits[..], k)) = b'0' + (i % 10) as u8;
        k += 1;
        i /= 10;
        if i == 0 {
            break;
        }
    }
    let mut n = 0;
    while k > 0 {
        k -= 1;
        out[n] = digits[k];
        n += 1;
    }
    if frac > 0 {
        (*fixed::at_mut(&mut out[..], n)) = b'.';
        n += 1;
        for _ in 0..4 {
            frac *= 10;
            (*fixed::at_mut(&mut out[..], n)) = b'0' + (frac / 10_000) as u8;
            n += 1;
            frac %= 10_000;
        }
        while (*fixed::at(&out[..], n - 1)) == b'0' {
            n -= 1;
        }
    }
    n
}

fn put16(b: &mut [u8], o: usize, v: u16) {
    fixed::put(b, o, &v.to_le_bytes());
}

fn put32(b: &mut [u8], o: usize, v: u32) {
    fixed::put(b, o, &v.to_le_bytes());
}

fn utf8(cp: u32, out: &mut [u8; 4]) -> usize {
    if cp < 0x80 {
        out[0] = cp as u8;
        1
    } else if cp < 0x800 {
        out[0] = 0xC0 | (cp >> 6) as u8;
        out[1] = 0x80 | (cp & 0x3F) as u8;
        2
    } else if cp < 0x10000 {
        out[0] = 0xE0 | (cp >> 12) as u8;
        out[1] = 0x80 | ((cp >> 6) & 0x3F) as u8;
        out[2] = 0x80 | (cp & 0x3F) as u8;
        3
    } else {
        out[0] = 0xF0 | (cp >> 18) as u8;
        out[1] = 0x80 | ((cp >> 12) & 0x3F) as u8;
        out[2] = 0x80 | ((cp >> 6) & 0x3F) as u8;
        out[3] = 0x80 | (cp & 0x3F) as u8;
        4
    }
}

/// Where the `)` closing the `(` at `v[0]` is, nested ones skipped.
fn close_paren(v: &[u8]) -> Option<usize> {
    let mut depth = 0u32;
    for (k, &c) in v.iter().enumerate() {
        match c {
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(k);
                }
            }
            _ => {}
        }
    }
    None
}

fn find(h: &[u8], n: &[u8]) -> Option<usize> {
    if n.is_empty() || h.len() < n.len() {
        return None;
    }
    (0..=h.len() - n.len()).find(|&i| fixed::at(h, i..i + n.len()) == n)
}

/// Where `stop` first stands in `m[i..end]` outside strings and nested
/// blocks (`()`, `[]`, `{}`), `end` when it does not: CSS Syntax §5.4
/// reads a string or a block whole, so a `;` or `}` inside one
/// (`url('data:image/png;base64,...')`) ends nothing. A string runs to its
/// quote, its unescaped newline or `end`.
fn css_until(m: &[u8], mut i: usize, end: usize, stop: u8) -> usize {
    let mut depth = 0u32;
    while i < end {
        let c = *fixed::at(m, i);
        if depth == 0 && c == stop {
            return i;
        }
        match c {
            b'"' | b'\'' => {
                i += 1;
                while i < end && (*fixed::at(m, i)) != c && m[i] != b'\n' {
                    i += 1 + (m[i] == b'\\') as usize;
                }
            }
            b'\\' => i += 1,
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth = depth.saturating_sub(1),
            _ => {}
        }
        i += 1;
    }
    end
}

fn skip_block(m: &[u8], mut i: usize, end: usize) -> usize {
    let mut depth = 1;
    while i < end && depth > 0 {
        match *fixed::at(m, i) {
            b'{' => depth += 1,
            b'}' => depth -= 1,
            _ => {}
        }
        i += 1;
    }
    i
}

fn trim(b: &[u8]) -> &[u8] {
    let s = b.iter().position(|&c| !is_space(c)).unwrap_or(b.len());
    let e = b.iter().rposition(|&c| !is_space(c)).map_or(s, |p| p + 1);
    fixed::at(b, s..e)
}

/// Whether the reference browser parses no declaration of property `p` with value
/// `v` (`CSS.supports` false there): CSS Overflow 4's `line-clamp`,
/// `max-lines`, `block-ellipsis` and `continue`, CSS Inline 3's `text-box`
/// family and `initial-letter`, `margin-trim`, CSS Text 4's
/// `word-space-transform`, `white-space-trim`, `text-spacing`,
/// `hanging-punctuation`, `text-fit` and the like; a value naming a keyword
/// or function the reference browser does not parse for its property (`unparsed_value`);
/// a `-webkit-line-clamp`
/// that is a number but no positive integer, or a word but `none`; a size
/// or limit `fit-content(…)` or `stretch` (`sizing.rs`); an `order` that
/// is no integer (`order.rs`); a colour value the reference browser does not parse
/// (`colour::colour_invalid`). Dropped as parsed, as there.
fn unparsed(p: &[u8], v: &[u8]) -> bool {
    let bare = p
        .strip_prefix(b"min-")
        .or_else(|| p.strip_prefix(b"max-"))
        .unwrap_or(p);
    if unparsed_value(p, bare, v) {
        return true;
    }
    // The reference browser parses none of these (CSS.supports false).
    if words(
        b"line-clamp max-lines block-ellipsis continue hanging-punctuation initial-letter \
initial-letter-align initial-letter-wrap text-fit text-autospace-size text-decoration-skip \
text-decoration-skip-spaces -webkit-text-decoration-skip -webkit-box-decoration-break \
flex-line-count text-box text-box-trim text-box-edge margin-trim word-space-transform \
wrap-inside wrap-before wrap-after white-space-trim text-spacing-trim text-spacing \
line-padding text-group-align line-fit-edge scroll-marker-group scroll-target-group column-wrap \
column-height interactivity scroll-initial-target",
        p,
    ) {
        return true;
    }
    match as_word(p) {
        _ if matches!(
            as_word(bare),
            "width" | "height" | "inline-size" | "block-size"
        ) =>
        {
            v.starts_with(b"fit-content(") || v == b"stretch" || v.starts_with(b"stretch(")
        }
        // A colour the reference browser does not parse (`colour.rs`).
        _ if colour::colour_prop(p) => colour::colour_invalid(v),
        // As `order.rs` reads it.
        "order" => find(v, b"var(").is_none() && order::order_value(v).is_none(),
        "-webkit-line-clamp" => {
            let d = v.strip_prefix(b"+").unwrap_or(v);
            let number = !d.is_empty()
                && d.iter()
                    .all(|&c| c.is_ascii_digit() || matches!(c, b'.' | b'e' | b'E' | b'-' | b'+'))
                && d.first()
                    .is_some_and(|c| c.is_ascii_digit() || matches!(c, b'.' | b'-'));
            let word = !v.is_empty() && v.iter().all(|&c| c.is_ascii_alphabetic() || c == b'-');
            (number && int(d).is_none_or(|n| n <= 0))
                || (word && !words(b"none inherit initial unset revert revert-layer", v))
        }
        _ => false,
    }
}

/// Whether value `v` of property `p` (`bare`: without `min-`/`max-`) names
/// what the reference browser does not parse for `p` (`CSS.supports` false): a
/// keyword its parser lacks (`word-break: auto-phrase`, `flex-wrap:
/// balance`, `background-clip: border-area`, the `alignment-baseline`
/// values servo skips, a `float` but its five keywords), `calc-size()`,
/// `attr()` outside `content` (`layout.css.attr.enabled` false) or a
/// size that is a number without a unit. A value with `var()` is left to
/// the cascade, as the reference browser parses it there.
fn unparsed_value(p: &[u8], bare: &[u8], v: &[u8]) -> bool {
    if find(v, b"var(").is_some() {
        return false;
    }
    let size = matches!(as_word(bare), "width" | "height");
    if find(v, b"calc-size(").is_some()
        || supports::mixed_math(v)
        || (find(v, b"attr(").is_some() && !matches!(as_word(p), "content"))
        || (size
            && v.first().is_some_and(u8::is_ascii_digit)
            && v.iter().all(|&c| c.is_ascii_digit() || c == b'.')
            && v.iter().any(|&c| matches!(c, b'1'..=b'9')))
    {
        return true;
    }
    let mut lw = [0u8; 16];
    let word = |t: &[u8], lw: &mut [u8; 16]| -> usize {
        let n = if t.len() > lw.len() { 0 } else { t.len() };
        for (d, c) in lw.iter_mut().zip(fixed::at(t, ..n)) {
            *d = c.to_ascii_lowercase();
        }
        n
    };
    if matches!(as_word(p), "float") {
        let n = word(v, &mut lw);
        return !words(
            b"left right none inline-start inline-end inherit initial unset revert revert-layer",
            fixed::at(&lw, ..n),
        );
    }
    v.split(|&c| matches!(c, b' ' | b',' | b'/')).any(|t| {
        let n = word(t, &mut lw);
        matches!(
            (as_word(p), as_word(fixed::at(&lw, ..n))),
            ("word-break", "auto-phrase")
                | ("flex-wrap" | "flex-flow", "balance")
                | (
                    "background-clip" | "-webkit-background-clip" | "background",
                    "border-area"
                )
                | (
                    "alignment-baseline",
                    "alphabetic" | "ideographic" | "central" | "mathematical" | "hanging"
                )
        )
    })
}

/// Whether value `v` of property `p` holds a negative number where `p`
/// admits none: padding, sizes and their limits, `line-height`,
/// `font-size` and `background-size` (a `calc()` is clamped instead, so not read here). Also a
/// `display` naming `run-in` (CSS Display 3 §2.1), a keyword the reference browser
/// does not parse: the declaration is as invalid there.
fn negative_invalid(p: &[u8], v: &[u8]) -> bool {
    if matches!(as_word(p), "display")
        && v.split(|&c| c == b' ')
            .any(|t| t.eq_ignore_ascii_case(b"run-in"))
    {
        return true;
    }
    let nonneg = match p.strip_prefix(b"padding-") {
        Some(side) => matches!(as_word(side), "top" | "right" | "bottom" | "left"),
        None => {
            let p = p
                .strip_prefix(b"min-")
                .or_else(|| p.strip_prefix(b"max-"))
                .unwrap_or(p);
            words(
                b"padding width height line-height font-size background-size",
                p,
            )
        }
    };
    nonneg
        && v.split(|&c| c == b' ')
            .any(|t| t.len() > 1 && t[0] == b'-' && (t[1].is_ascii_digit() || t[1] == b'.'))
}

/// Whether `v` is a zero length or percentage (`0`, `0px`, `0.0em`,
/// `0%`; its sign dropped at parse): as `vertical-align`, the
/// baseline, raised by nothing.
fn zero_len(v: &[u8]) -> bool {
    let n = v
        .iter()
        .take_while(|c| c.is_ascii_digit() || **c == b'.')
        .count();
    let mut u = [0u8; 4];
    let k = v.len() - n;
    if k > u.len() {
        return false;
    }
    for (d, c) in u.iter_mut().zip(fixed::at(v, n..)) {
        *d = c.to_ascii_lowercase();
    }
    n > 0
        && v[..n].iter().all(|&c| c == b'0' || c == b'.')
        && v[..n].iter().any(u8::is_ascii_digit)
        && (k == 0 || words(b"% px em ex ch rem in cm mm q pt pc", fixed::at(&u, ..k)))
}

/// Whether tag `x` is `h1` to `h6`.
#[inline(never)]
pub(super) fn is_heading(x: &[u8]) -> bool {
    matches!(x, [b'h', b'1'..=b'6'])
}

/// Value `s` with each number's `+` sign and each zero's `-` sign dropped
/// (`+96px` is `96px`, `-0%` is `0%`: CSS Syntax 3 §4.3.12, the same
/// number), in place; outside strings and `url()`. The span it becomes.
fn unsign(m: &mut [u8], s: Span) -> Span {
    let (a, b) = (s.s as usize, (s.s + s.n) as usize);
    let (mut w, mut q, mut url) = (a, 0u8, false);
    let mut r = a;
    while r < b {
        let c = *fixed::at(&m[..], r);
        // Against what is kept so far (`m[a..w]`).
        let start = w == a || matches!(*fixed::at(&m[..], w - 1), b' ' | b'(' | b',' | b'/');
        let num = |k: usize| {
            k < b
                && ((*fixed::at(&m[..], k)).is_ascii_digit()
                    || m[k] == b'.' && k + 1 < b && (*fixed::at(&m[..], k + 1)).is_ascii_digit())
        };
        let mut drop = false;
        if q != 0 {
            if c == q {
                q = 0;
            }
        } else if matches!(c, b'"' | b'\'') {
            q = c;
        } else if c == b'(' {
            url = w >= a + 3 && (*fixed::at(&m[..], w - 3..w)).eq_ignore_ascii_case(b"url");
        } else if c == b')' {
            url = false;
        } else if start && !url && num(r + 1) {
            let k = (r + 1..b)
                .find(|&k| !((*fixed::at(&m[..], k)).is_ascii_digit() || m[k] == b'.'))
                .unwrap_or(b);
            drop = c == b'+'
                || c == b'-'
                    && (*fixed::at(&m[..], r + 1..k))
                        .iter()
                        .all(|&d| d == b'0' || d == b'.');
        }
        if q != 0 && c == b'\\' && r + 1 < b {
            (*fixed::at_mut(&mut m[..], w)) = c;
            w += 1;
            r += 1;
        }
        if !drop {
            (*fixed::at_mut(&mut m[..], w)) = *fixed::at(&m[..], r);
            w += 1;
        }
        r += 1;
    }
    (*fixed::at_mut(&mut m[..], w..b)).fill(b' ');
    Span {
        s: a as u32,
        n: (w - a) as u32,
    }
}

fn trim_span(m: &[u8], s: Span) -> Span {
    let (mut a, mut b) = (s.s as usize, (s.s + s.n) as usize);
    while a < b && is_space(*fixed::at(m, a)) {
        a += 1;
    }
    while b > a && is_space(*fixed::at(m, b - 1)) {
        b -= 1;
    }
    Span {
        s: a as u32,
        n: (b - a) as u32,
    }
}

fn is_ident(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'-' || c == b'_'
}

/// Model names: letters, digits, `.`, `_` and `-`.
fn is_name(c: u8) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b'-')
}

fn int(v: &[u8]) -> Option<i32> {
    let (neg, d) = match v.first() {
        Some(b'-') => (true, fixed::at(v, 1..)),
        _ => (false, v),
    };
    if d.is_empty() || d.len() > 9 || !d.iter().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let mut n = 0i32;
    for &c in d {
        n = n * 10 + (c - b'0') as i32;
    }
    Some(if neg { -n } else { n })
}

fn px_int(v: &[u8]) -> Option<i32> {
    if v == b"0" {
        return Some(0);
    }
    int(v.strip_suffix(b"px")?)
}

/// A px length to fx, to the nearest 1/64.
fn px_fx(v: &[u8]) -> Option<i32> {
    if v == b"0" {
        return Some(0);
    }
    let d = v.strip_suffix(b"px")?;
    let (whole, frac) = match d.iter().position(|&c| c == b'.') {
        Some(p) => (fixed::at(d, ..p), fixed::at(d, p + 1..)),
        None => (d, &b""[..]),
    };
    let w = int(whole)?;
    if w < 0 || frac.len() > 6 || !frac.iter().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let mut f = 0i64;
    let mut scale = 1i64;
    for &c in frac {
        f = f * 10 + (c - b'0') as i64;
        scale *= 10;
    }
    Some(w * FX + ((f * FX as i64 + scale / 2) / scale.max(1)) as i32)
}

/// An absolute length unit (CSS Values 4 §6.2) in fx, a fraction: 96 px
/// an inch, 2.54 cm an inch, 10 mm a cm, 40 Q a cm, 72 pt an inch, 12 pt
/// a pica.
fn abs_unit(u: &[u8]) -> Option<(i64, i64)> {
    Some(match as_word(u) {
        "in" => (6144, 1),
        "cm" => (307_200, 127),
        "mm" => (30_720, 127),
        "Q" | "q" => (7_680, 127),
        "pt" => (256, 3),
        "pc" => (1024, 1),
        _ => return None,
    })
}

/// `m` thousandths of an absolute unit `u` (`abs_unit`) in fx, where it is
/// a whole number of quarter px: the finest a length is that the reference browser (60ths
/// of a px) and Prism (64ths) both hold exactly; `None` otherwise.
fn abs_fx(m: i32, (num, den): (i64, i64)) -> Option<i32> {
    let p = m as i64 * num;
    let d = 1000 * den;
    let q = p.checked_div(d)?;
    (q * d == p && q % 16 == 0).then_some(i32::try_from(q).ok()?)
}

/// A length `v` in an absolute unit in fx: `Some(None)` when it is in
/// none; `None` when its number is malformed or it is not quarter px.
fn abs_len(v: &[u8]) -> Option<Option<i32>> {
    let k = if v.ends_with(b"Q") || v.ends_with(b"q") {
        1
    } else {
        2
    };
    let Some(u) = v
        .len()
        .checked_sub(k)
        .and_then(|s| abs_unit(fixed::at(v, s..)))
    else {
        return Some(None);
    };
    abs_fx(fonts::milli(&v[..v.len() - k])?, u).map(Some)
}

fn hex(c: u8) -> Option<u8> {
    match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    }
}

/// A `background-image` Prism draws: `none` (no stops) or one gradient
/// (CSS Images 3 §3, 4 §3.3): `linear-gradient()` (an angle, or `to` a
/// side or corner), `radial-gradient()` (a circle or an ellipse, its size
/// a keyword or lengths, `at` a position), `conic-gradient()` (`from` an
/// angle, `at` a position), or a `repeating-` form of one; then two to
/// `MAX_STOPS` colour stops and colour hints, each stop a colour and
/// none, one or two positions (px or percentages; angles or percentages
/// in a conic gradient). What it refuses, the reason (each ends `: `, the
/// property named after it).
fn gradient(v: &[u8]) -> Result<(Grad, u8, [Stop; MAX_STOPS]), &'static [u8]> {
    const STOP: &[u8] = msg!(
        b"a gradient's colour stop is a colour and up to two positions, in px or percentages: "
    );
    const MANY: &[u8] = msg!(b"a gradient has at most eight colour stops and hints in Prism: ");
    let none = (GRAD0, 0, [STOP0; MAX_STOPS]);
    if v.eq_ignore_ascii_case(b"none") {
        return Ok(none);
    }
    let open = v
        .iter()
        .position(|&c| c == b'(')
        .ok_or(&b"a background image is `none` or a gradient in Prism: "[..])?;
    let mut nb = [0u8; 26];
    let name = fixed::at(v, ..open);
    for (d, &c) in nb.iter_mut().zip(name) {
        *d = c.to_ascii_lowercase();
    }
    let lname = &nb[..name.len().min(26)];
    let (repeat, base) = match lname.strip_prefix(b"repeating-") {
        Some(b) => (GK_REPEAT, b),
        None => (0, lname),
    };
    let kind = match as_word(base) {
        "linear-gradient" => GK_LINEAR,
        "radial-gradient" => GK_RADIAL,
        "conic-gradient" => GK_CONIC,
        _ => {
            return Err(msg!(
                b"an image as a background is not drawn by Prism yet (only gradients): "
            ))
        }
    };
    if close_paren(v) != Some(v.len() - 1) {
        return Err(msg!(b"a gradient is the whole of its layer, one layer: "));
    }
    let body = fixed::at(v, open + 1..v.len() - 1);
    // Its arguments: split at commas outside parentheses.
    let mut args = [&b""[..]; MAX_STOPS + 1];
    let (mut na, mut depth, mut s0) = (0usize, 0u32, 0usize);
    for (k, &c) in body
        .iter()
        .enumerate()
        .chain(core::iter::once((body.len(), &b',')))
    {
        match c {
            b'(' => depth += 1,
            b')' => depth = depth.saturating_sub(1),
            b',' if depth == 0 => {
                if na == args.len() {
                    return Err(MANY);
                }
                (*fixed::at_mut(&mut args[..], na)) = trim(fixed::at(body, s0..k));
                na += 1;
                s0 = k + 1;
            }
            _ => {}
        }
    }
    let mut geo = GRAD0;
    geo.kind = kind | repeat;
    let conic = kind == GK_CONIC;
    if conic {
        geo.b = -TURN;
    }
    if kind == GK_RADIAL {
        // An ellipse to the farthest corner, unless the prelude says.
        geo.a = GR_FARTHEST_CORNER << 1;
    }
    // The prelude: a first argument that does not start with a colour.
    let a0 = args[0];
    let mut first = 0;
    let mut i0 = 0;
    if word(a0, &mut i0).is_some_and(|w| color(w).is_none()) {
        first = 1;
        gradient_prelude(&mut geo, a0)?;
    }
    let mut stops = [STOP0; MAX_STOPS];
    let mut n = 0usize;
    let mut colours = 0;
    for arg in fixed::at(&args, first..na) {
        let mut i = 0;
        let Some(c) = word(arg, &mut i) else {
            return Err(STOP);
        };
        let Some(c) = color(c) else {
            // A colour hint: a position alone, between two colour stops.
            let at = stop_pos(c, conic).ok_or(STOP)?;
            if n == MAX_STOPS {
                return Err(MANY);
            }
            if word(arg, &mut i).is_some()
                || n == 0
                || fixed::at(&stops[..], n - 1).at.kind & STOP_HINT != 0
            {
                return Err(STOP);
            }
            stops[n] = Stop {
                at: Sz {
                    kind: at.kind | STOP_HINT,
                    v: at.v,
                },
                c: [0; 4],
            };
            n += 1;
            continue;
        };
        colours += 1;
        let mut placed = 0;
        while let Some(w) = word(arg, &mut i) {
            let at = stop_pos(w, conic).ok_or(STOP)?;
            if placed == 2 {
                return Err(STOP);
            }
            if n == MAX_STOPS {
                return Err(MANY);
            }
            (*fixed::at_mut(&mut stops[..], n)) = Stop { at, c };
            n += 1;
            placed += 1;
        }
        if placed == 0 {
            if n == MAX_STOPS {
                return Err(MANY);
            }
            (*fixed::at_mut(&mut stops[..], n)) = Stop { at: Sz::AUTO, c };
            n += 1;
        }
    }
    if n > 0 && fixed::at(&stops[..], n - 1).at.kind & STOP_HINT != 0 {
        return Err(STOP);
    }
    if colours < 2 {
        return Err(msg!(b"a gradient has at least two colour stops: "));
    }
    Ok((geo, n as u8, stops))
}

/// A gradient's first argument, when it is not a colour stop, into `geo`
/// (its kind already set): a linear gradient's direction, a radial one's
/// shape, size and centre, a conic one's start and centre.
fn gradient_prelude(geo: &mut Grad, a0: &[u8]) -> Result<(), &'static [u8]> {
    const BAD: &[u8] = msg!(b"a gradient's first argument is its direction, shape or centre, as CSS Images 4 writes them: ");
    let mut i = 0;
    let mut words = [&b""[..]; 8];
    let mut nw = 0;
    while let Some(w) = word(a0, &mut i) {
        if nw == words.len() {
            return Err(BAD);
        }
        words[nw] = w;
        nw += 1;
    }
    let words = fixed::at(&words, ..nw);
    if words.iter().any(|w| w.eq_ignore_ascii_case(b"in")) {
        return Err(msg!(
            b"a gradient's colour interpolation method (`in`) is not drawn by Prism yet: "
        ));
    }
    // `at <position>`, wherever it is allowed: the words after `at`.
    let at = words.iter().position(|w| w.eq_ignore_ascii_case(b"at"));
    let (head, tail) = match at {
        Some(k) => (fixed::at(words, ..k), Some(fixed::at(words, k + 1..))),
        None => (words, None),
    };
    match geo.kind & 3 {
        GK_LINEAR => {
            if tail.is_some() {
                return Err(BAD);
            }
            match head {
                [w] => {
                    let t = angle_turns(w).ok_or(BAD)?;
                    (geo.a, geo.b) = direction(t);
                }
                [to, side @ ..] if to.eq_ignore_ascii_case(b"to") && !side.is_empty() => {
                    let mut h = None;
                    let mut v = None;
                    for w in side {
                        let w = *w;
                        let (slot, val) = if w.eq_ignore_ascii_case(b"left") {
                            (&mut h, 0)
                        } else if w.eq_ignore_ascii_case(b"right") {
                            (&mut h, 1)
                        } else if w.eq_ignore_ascii_case(b"top") {
                            (&mut v, 0)
                        } else if w.eq_ignore_ascii_case(b"bottom") {
                            (&mut v, 2)
                        } else {
                            return Err(BAD);
                        };
                        if slot.is_some() {
                            return Err(BAD);
                        }
                        *slot = Some(val);
                    }
                    match (h, v) {
                        (Some(h), Some(v)) => {
                            geo.kind |= GK_CORNER;
                            geo.a = h | v;
                        }
                        (Some(h), None) => (geo.a, geo.b) = (if h == 1 { TURN } else { -TURN }, 0),
                        (None, Some(v)) => (geo.a, geo.b) = (0, if v == 2 { TURN } else { -TURN }),
                        _ => return Err(BAD),
                    }
                }
                _ => return Err(BAD),
            }
        }
        GK_RADIAL => {
            let mut shape = None;
            let mut size = None;
            let mut lens = [Sz::AUTO; 2];
            let mut nl = 0;
            for w in head {
                let w = *w;
                let key = |k: &[u8]| w.eq_ignore_ascii_case(k);
                if key(b"circle") || key(b"ellipse") {
                    if shape.is_some() {
                        return Err(BAD);
                    }
                    shape = Some(key(b"circle"));
                } else if let Some(k) = size_keyword(w) {
                    if size.is_some() || nl > 0 {
                        return Err(BAD);
                    }
                    size = Some(k);
                } else {
                    let l = stop_pos(w, false).ok_or(BAD)?;
                    if nl == 2 || size.is_some() || l.v < 0 {
                        return Err(BAD);
                    }
                    (*fixed::at_mut(&mut lens[..], nl)) = l;
                    nl += 1;
                }
            }
            let circle = shape.unwrap_or(nl == 1);
            if nl > 0 && (circle != (nl == 1) || circle && lens[0].kind == SZ_PCT) {
                return Err(BAD);
            }
            geo.a = (circle as i32 * GR_CIRCLE)
                | (if nl > 0 {
                    GR_EXPLICIT
                } else {
                    size.unwrap_or(GR_FARTHEST_CORNER)
                }) << 1;
            geo.size = lens;
        }
        _ => match head {
            [] => {}
            [from, w] if from.eq_ignore_ascii_case(b"from") => {
                let t = angle_turns(w).ok_or(BAD)?;
                (geo.a, geo.b) = direction(t);
            }
            _ => return Err(BAD),
        },
    }
    if let Some(t) = tail {
        geo.at = position(t).ok_or(BAD)?;
    }
    Ok(())
}

/// A radial gradient's size keyword (`GR_*`).
fn size_keyword(w: &[u8]) -> Option<i32> {
    let key = |k: &[u8]| w.eq_ignore_ascii_case(k);
    if key(b"closest-side") {
        Some(GR_CLOSEST_SIDE)
    } else if key(b"farthest-side") {
        Some(GR_FARTHEST_SIDE)
    } else if key(b"closest-corner") {
        Some(GR_CLOSEST_CORNER)
    } else if key(b"farthest-corner") {
        Some(GR_FARTHEST_CORNER)
    } else {
        None
    }
}

/// The unit vector of angle `t` (turns clockwise from up), in 1/65,536:
/// (sin, -cos), y down.
fn direction(t: f64) -> (i32, i32) {
    let (s, c) = svg::sincos(t * 2.0 * core::f64::consts::PI);
    let q = |v: f64| {
        let v = v * TURN as f64;
        (if v < 0.0 { v - 0.5 } else { v + 0.5 }) as i32
    };
    (q(s), q(-c))
}

/// An angle (`deg`, `grad`, `rad`, `turn`, or a unitless 0), in turns.
fn angle_turns(v: &[u8]) -> Option<f64> {
    if v == b"0" {
        return Some(0.0);
    }
    let (neg, t) = match v.strip_prefix(b"-") {
        Some(r) => (true, r),
        None => (false, v.strip_prefix(b"+").unwrap_or(v)),
    };
    let unit_at = t.iter().position(|c| c.is_ascii_alphabetic())?;
    let (num, unit) = (fixed::at(t, ..unit_at), fixed::at(t, unit_at..));
    let m = milli(num)? as f64 / 1000.0;
    let is = |u: &[u8]| unit.eq_ignore_ascii_case(u);
    let turns = if is(b"deg") {
        m / 360.0
    } else if is(b"grad") {
        m / 400.0
    } else if is(b"turn") {
        m
    } else if is(b"rad") {
        m / (2.0 * core::f64::consts::PI)
    } else {
        return None;
    };
    Some(if neg { -turns } else { turns })
}

/// A gradient's centre (CSS Values 4 `<position>`, one or two values):
/// each axis px or a percentage from the left (top) edge.
fn position(w: &[&[u8]]) -> Option<[Sz; 2]> {
    let one = |v: &[u8]| -> Option<(Sz, u8)> {
        // The value, and its axis: 1 across, 2 down, 3 either.
        let k = |p: i32| Sz { kind: SZ_PCT, v: p };
        Some(if v.eq_ignore_ascii_case(b"left") {
            (k(0), 1)
        } else if v.eq_ignore_ascii_case(b"right") {
            (k(10_000), 1)
        } else if v.eq_ignore_ascii_case(b"top") {
            (k(0), 2)
        } else if v.eq_ignore_ascii_case(b"bottom") {
            (k(10_000), 2)
        } else if v.eq_ignore_ascii_case(b"center") {
            (k(5_000), 3)
        } else {
            (stop_pos(v, false)?, 4)
        })
    };
    let centre = Sz {
        kind: SZ_PCT,
        v: 5_000,
    };
    match *w {
        [a] => {
            let (v, axis) = one(a)?;
            Some(if axis == 2 { [centre, v] } else { [v, centre] })
        }
        [a, b] => {
            let ((x, ax), (y, ay)) = (one(a)?, one(b)?);
            if ax == 2 || ay == 1 {
                // Keywords in the other order (`top left`); a length
                // cannot be first then.
                (ax != 4 && ay != 4 && ax != 1 && ay != 2).then_some([y, x])
            } else {
                (ax != 2 && ay != 1).then_some([x, y])
            }
        }
        _ => None,
    }
}

/// A colour stop's or hint's position: px or a percentage, or in a
/// conic gradient an angle (`SZ_PX` in 1/65,536 turn) or a percentage.
fn stop_pos(w: &[u8], conic: bool) -> Option<Sz> {
    if conic && !w.ends_with(b"%") {
        let t = angle_turns(w)? * TURN as f64;
        return Some(Sz::px((if t < 0.0 { t - 0.5 } else { t + 0.5 }) as i32));
    }
    stop_at(w)
}

/// The stops gradient row `r` paints with once its hints are resolved
/// (nine each, as the reference engine draws them) and its ends padded or a conic
/// gradient's turn closed (two more): what the draw consumer's
/// `gradient_stops` must hold.
fn gradient_need(r: &Style) -> u32 {
    let n = (r.grad_n as usize).min(MAX_STOPS);
    let hints = (*fixed::at(&r.grad[..], ..n))
        .iter()
        .filter(|s| s.at.kind & STOP_HINT != 0)
        .count() as u32;
    // A padded gradient's ends are stops of their own; a conic one's turn
    // is closed by two.
    let ends = r.grad_geo.kind & 3 == GK_CONIC || r.grad_geo.kind & GK_REPEAT == 0;
    n as u32 - hints + 9 * hints + 2 * ends as u32
}

/// A colour stop's position: px (fx) or a percentage (hundredths), either
/// perhaps negative.
fn stop_at(w: &[u8]) -> Option<Sz> {
    if w.ends_with(b"%") {
        let (neg, d) = match w.strip_prefix(b"-") {
            Some(r) => (true, r),
            None => (false, w),
        };
        let h = pct(d)?;
        return Some(Sz {
            kind: SZ_PCT,
            v: if neg { -h } else { h },
        });
    }
    len_fx(w).map(Sz::px)
}

/// A non-negative decimal number in thousandths (rounded).
fn milli(t: &[u8]) -> Option<i64> {
    let (whole, frac) = match t.iter().position(|&c| c == b'.') {
        Some(p) => (fixed::at(t, ..p), fixed::at(t, p + 1..)),
        None => (t, &b""[..]),
    };
    if whole.len() + frac.len() == 0
        || whole.len() > 6
        || !whole.iter().chain(frac).all(|c| c.is_ascii_digit())
    {
        return None;
    }
    let mut m = 0i64;
    for &c in whole {
        m = m * 10 + (c - b'0') as i64;
    }
    let mut f = 0i64;
    for (k, &c) in frac.iter().take(4).enumerate() {
        // Ten-thousandths.
        f += (c - b'0') as i64 * [1000, 100, 10, 1][k];
    }
    Some(m * 1000 + (f + 5) / 10)
}

/// The next value of a space-separated list at `v[*i..]`, a function's
/// arguments kept whole.
fn word<'a>(v: &'a [u8], i: &mut usize) -> Option<&'a [u8]> {
    while *i < v.len() && is_space(v[*i]) {
        *i += 1;
    }
    let s = *i;
    let mut depth = 0u8;
    while *i < v.len() && (depth > 0 || !is_space(v[*i])) {
        match v[*i] {
            b'(' => depth += 1,
            b')' => depth = depth.saturating_sub(1),
            _ => {}
        }
        *i += 1;
    }
    (*i > s).then(|| fixed::at(v, s..*i))
}

/// `border-style` values (CSS Backgrounds 3 §3.2).
const BS_NONE: u8 = 0;
const BS_HIDDEN: u8 = 1;
const BS_SOLID: u8 = 2;
const BS_INSET: u8 = 3;
const BS_OUTSET: u8 = 4;
// Drawn by Prism only in a transparent colour: double, groove, ridge.
const BS_OTHER: u8 = 5;
// Cut by the session as the reference browser (the reference engine) cuts them (`draw::dashed_border`).
const BS_DASHED: u8 = 6;
const BS_DOTTED: u8 = 7;

fn border_style(t: &[u8]) -> Option<u8> {
    Some(match as_word(t) {
        "none" => BS_NONE,
        "hidden" => BS_HIDDEN,
        "solid" => BS_SOLID,
        "inset" => BS_INSET,
        "outset" => BS_OUTSET,
        "dashed" => BS_DASHED,
        "dotted" => BS_DOTTED,
        "double" | "groove" | "ridge" => BS_OTHER,
        _ => return None,
    })
}

/// A `border-width` value (§3.3), fx: px or a keyword (the reference browser's thin,
/// medium and thick are 1, 3 and 5 px).
fn border_width(t: &[u8]) -> Option<i32> {
    match as_word(t) {
        "thin" => Some(FX),
        "medium" => Some(3 * FX),
        "thick" => Some(5 * FX),
        // The reference browser floors a width to whole CSS px, at least one, at
        // every device pixel ratio (1.7px draws 1px at 1x, 2px at 2x).
        _ => px_fx(t).map(|w| if w > 0 { (w & !(FX - 1)).max(FX) } else { w }),
    }
}

/// A border colour: a colour, or `currentColor` (`None` inside).
fn border_colour(t: &[u8]) -> Option<Option<[u8; 4]>> {
    if t.eq_ignore_ascii_case(b"currentcolor") {
        Some(None)
    } else {
        color(t).map(Some)
    }
}

/// What one border declaration sets, by side (top, right, bottom, left):
/// style, width (fx) and colour (`Some(None)` is `currentColor`).
#[derive(Clone, Copy)]
struct Bd {
    style: [Option<u8>; 4],
    width: [Option<i32>; 4],
    colour: [Option<Option<[u8; 4]>>; 4],
}

/// An element's borders under no condition (CSS Backgrounds 3 §3), its
/// longhands cascaded: style, width and colour by side, where each was
/// last set (the match's index; -1 never), the declaration that set each
/// side last, and how many conditional declarations touch each side.
#[derive(Clone, Copy)]
struct BPlan {
    style: [u8; 4],
    width: [i32; 4],
    colour: [Option<[u8; 4]>; 4],
    last: [[i16; 4]; 3],
    pos: [u32; 4],
    cond: [u8; 4],
    /// `color` under every condition, once asked (`Some(None)`: it varies).
    fg: Option<Option<[u8; 4]>>,
    /// Where an error was last reported (one per declaration, not side).
    err: u32,
    /// The row of the unconditional borders, applied before the element's
    /// own rows (in the first, where that is unconditional).
    base: Option<Row>,
}

/// Property name `p[..n]` for a right-to-left element where it names a
/// flow-relative inline side (CSS Logical 1 §4): `left` and `right` (what
/// `logical` made of one) swapped, and `inline-start` and `inline-end`; its
/// new length.
fn rtl_side(p: &mut [u8; 32], n: usize) -> usize {
    // One call per pair, not a table of them: a table of `&[u8]` holds
    // absolute pointers (PIC).
    for i in 0..n {
        if i > 0 && (*fixed::at(&p[..], i - 1)) != b'-' {
            continue;
        }
        let mut m = swap_word(p, n, i, b"left", b"right");
        if m == 0 {
            m = swap_word(p, n, i, b"right", b"left");
        }
        if m == 0 {
            m = swap_word(p, n, i, b"inline-start", b"inline-end");
        }
        if m == 0 {
            m = swap_word(p, n, i, b"inline-end", b"inline-start");
        }
        if m != 0 {
            return m;
        }
    }
    n
}

/// `rtl_side`'s step: the whole word `from` at `p[i..n]` replaced by `to`,
/// giving the new length; 0 where it is not there (or would not fit).
#[inline(never)]
fn swap_word(p: &mut [u8; 32], n: usize, i: usize, from: &[u8], to: &[u8]) -> usize {
    let rest = fixed::at(&p[..], i..n);
    let whole = rest.starts_with(from)
        && (rest.len() == from.len() || (*fixed::at(rest, from.len())) == b'-');
    if !whole || i + to.len() + rest.len() - from.len() > 32 {
        return 0;
    }
    let m = i + to.len() + rest.len() - from.len();
    let mut out = [0u8; 32];
    fixed::put(&mut out, 0, fixed::at(p, ..i));
    fixed::put(&mut out, i, to);
    fixed::put(&mut out, i + to.len(), fixed::at(rest, from.len()..));
    *p = out;
    m
}

/// The sides (bits, top first) and part (0 all three, 1 width, 2 style,
/// 3 colour) border property `p` sets: physical and, for horizontal
/// left-to-right text, logical.
fn border_prop(p: &[u8]) -> Option<(u8, u8)> {
    let rest = p.strip_prefix(b"border")?;
    let (rest, part) = if let Some(r) = rest.strip_suffix(b"-width") {
        (r, 1)
    } else if let Some(r) = rest.strip_suffix(b"-style") {
        (r, 2)
    } else if let Some(r) = rest.strip_suffix(b"-color") {
        (r, 3)
    } else {
        (rest, 0)
    };
    let sides = match as_word(rest) {
        "" => 15,
        "-top" | "-block-start" => 1,
        "-right" | "-inline-end" => 2,
        "-bottom" | "-block-end" => 4,
        "-left" | "-inline-start" => 8,
        "-block" => 5,
        "-inline" => 10,
        _ => return None,
    };
    Some((sides, part))
}

/// Border declaration `p: v`, its omitted parts their initial values.
fn border_decl(p: &[u8], v: &[u8]) -> Option<Bd> {
    let (sides, part) = border_prop(p)?;
    let mut bd = Bd {
        style: [None; 4],
        width: [None; 4],
        colour: [None; 4],
    };
    let initial = matches!(as_word(v), "initial" | "unset");
    let mut i = 0;
    if part == 0 {
        let (mut w, mut st, mut c) = (None, None, None);
        while let Some(t) = if initial { None } else { word(v, &mut i) } {
            if w.is_none() && border_width(t).is_some() {
                w = border_width(t);
            } else if st.is_none() && border_style(t).is_some() {
                st = border_style(t);
            } else if c.is_none() {
                c = Some(border_colour(t)?);
            } else {
                return None;
            }
        }
        if !initial && w.is_none() && st.is_none() && c.is_none() {
            return None;
        }
        for k in 0..4 {
            if sides & (1 << k) != 0 {
                bd.style[k] = Some(st.unwrap_or(BS_NONE));
                bd.width[k] = Some(w.unwrap_or(3 * FX));
                bd.colour[k] = Some(c.unwrap_or(None));
            }
        }
        return Some(bd);
    }
    let mut ts = [&b""[..]; 4];
    let mut n = 0;
    while let Some(t) = word(v, &mut i) {
        if n == 4 {
            return None;
        }
        ts[n] = t;
        n += 1;
    }
    let most = match sides {
        15 => 4,
        5 | 10 => 2,
        _ => 1,
    };
    if n == 0 || n > most {
        return None;
    }
    for k in 0..4 {
        if sides & (1 << k) == 0 {
            continue;
        }
        // Which value side `k` takes: top, right, bottom, left as CSS's
        // one to four values; a logical pair's start then end.
        let j = match (sides, n) {
            (15, _) => [[0, 0, 0, 0], [0, 1, 0, 1], [0, 1, 2, 1], [0, 1, 2, 3]][n - 1][k],
            (5, 2) => (k == 2) as usize,
            (10, 2) => (k == 1) as usize,
            _ => 0,
        };
        let t = *fixed::at(&ts[..], j);
        match part {
            1 => bd.width[k] = Some(if initial { 3 * FX } else { border_width(t)? }),
            2 => bd.style[k] = Some(if initial { BS_NONE } else { border_style(t)? }),
            _ => bd.colour[k] = Some(if initial { None } else { border_colour(t)? }),
        }
    }
    Some(bd)
}

/// The colour `inset` and `outset` borders draw side `k` in, as the reference browser
/// does: the darker sides two thirds of each channel, the lighter the
/// colour itself; black is 30% and 70% grey.
fn border_shade(c: [u8; 4], style: u8, k: usize) -> [u8; 4] {
    if style != BS_INSET && style != BS_OUTSET {
        return c;
    }
    // Top and left are dark in `inset`, bottom and right in `outset`.
    let dark = (k == 0 || k == 3) == (style == BS_INSET);
    if c[..3] == [0, 0, 0] {
        let g = if dark { 76 } else { 178 };
        return [g, g, g, c[3]];
    }
    if !dark {
        return c;
    }
    let d = |x: u8| (x as u32 * 2 / 3) as u8;
    [d(c[0]), d(c[1]), d(c[2]), c[3]]
}

/// CSS Color 4's named colours (§6.1), comma-separated, and their sRGB
/// values in the same order (one string, not a table of slices: a module's
/// data holds no pointers).
const COLOUR_NAMES: &[u8] = b"aliceblue,antiquewhite,aqua,aquamarine,azure,beige,bisque,black,blanchedalmond,blue,blueviolet,brown,burlywood,cadetblue,chartreuse,chocolate,coral,cornflowerblue,cornsilk,crimson,cyan,darkblue,darkcyan,darkgoldenrod,darkgray,darkgreen,darkgrey,darkkhaki,darkmagenta,darkolivegreen,darkorange,darkorchid,darkred,darksalmon,darkseagreen,darkslateblue,darkslategray,darkslategrey,darkturquoise,darkviolet,deeppink,deepskyblue,dimgray,dimgrey,dodgerblue,firebrick,floralwhite,forestgreen,fuchsia,gainsboro,ghostwhite,gold,goldenrod,gray,green,greenyellow,grey,honeydew,hotpink,indianred,indigo,ivory,khaki,lavender,lavenderblush,lawngreen,lemonchiffon,lightblue,lightcoral,lightcyan,lightgoldenrodyellow,lightgray,lightgreen,lightgrey,lightpink,lightsalmon,lightseagreen,lightskyblue,lightslategray,lightslategrey,lightsteelblue,lightyellow,lime,limegreen,linen,magenta,maroon,mediumaquamarine,mediumblue,mediumorchid,mediumpurple,mediumseagreen,mediumslateblue,mediumspringgreen,mediumturquoise,mediumvioletred,midnightblue,mintcream,mistyrose,moccasin,navajowhite,navy,oldlace,olive,olivedrab,orange,orangered,orchid,palegoldenrod,palegreen,paleturquoise,palevioletred,papayawhip,peachpuff,peru,pink,plum,powderblue,purple,rebeccapurple,red,rosybrown,royalblue,saddlebrown,salmon,sandybrown,seagreen,seashell,sienna,silver,skyblue,slateblue,slategray,slategrey,snow,springgreen,steelblue,tan,teal,thistle,tomato,turquoise,violet,wheat,white,whitesmoke,yellow,yellowgreen,accentcolor,accentcolortext,activeborder,activecaption,activetext,appworkspace,background,buttonborder,buttonface,buttonhighlight,buttonshadow,buttontext,canvas,canvastext,captiontext,field,fieldtext,graytext,highlight,highlighttext,inactiveborder,inactivecaption,inactivecaptiontext,infobackground,infotext,linktext,mark,marktext,menu,menutext,scrollbar,selecteditem,selecteditemtext,threeddarkshadow,threedface,threedhighlight,threedlightshadow,threedshadow,visitedtext,window,windowframe,windowtext";
const COLOUR_VALUES: [u32; 190] = [
    0xF0F8FF, 0xFAEBD7, 0x00FFFF, 0x7FFFD4, 0xF0FFFF, 0xF5F5DC, 0xFFE4C4, 0x000000, 0xFFEBCD,
    0x0000FF, 0x8A2BE2, 0xA52A2A, 0xDEB887, 0x5F9EA0, 0x7FFF00, 0xD2691E, 0xFF7F50, 0x6495ED,
    0xFFF8DC, 0xDC143C, 0x00FFFF, 0x00008B, 0x008B8B, 0xB8860B, 0xA9A9A9, 0x006400, 0xA9A9A9,
    0xBDB76B, 0x8B008B, 0x556B2F, 0xFF8C00, 0x9932CC, 0x8B0000, 0xE9967A, 0x8FBC8F, 0x483D8B,
    0x2F4F4F, 0x2F4F4F, 0x00CED1, 0x9400D3, 0xFF1493, 0x00BFFF, 0x696969, 0x696969, 0x1E90FF,
    0xB22222, 0xFFFAF0, 0x228B22, 0xFF00FF, 0xDCDCDC, 0xF8F8FF, 0xFFD700, 0xDAA520, 0x808080,
    0x008000, 0xADFF2F, 0x808080, 0xF0FFF0, 0xFF69B4, 0xCD5C5C, 0x4B0082, 0xFFFFF0, 0xF0E68C,
    0xE6E6FA, 0xFFF0F5, 0x7CFC00, 0xFFFACD, 0xADD8E6, 0xF08080, 0xE0FFFF, 0xFAFAD2, 0xD3D3D3,
    0x90EE90, 0xD3D3D3, 0xFFB6C1, 0xFFA07A, 0x20B2AA, 0x87CEFA, 0x778899, 0x778899, 0xB0C4DE,
    0xFFFFE0, 0x00FF00, 0x32CD32, 0xFAF0E6, 0xFF00FF, 0x800000, 0x66CDAA, 0x0000CD, 0xBA55D3,
    0x9370DB, 0x3CB371, 0x7B68EE, 0x00FA9A, 0x48D1CC, 0xC71585, 0x191970, 0xF5FFFA, 0xFFE4E1,
    0xFFE4B5, 0xFFDEAD, 0x000080, 0xFDF5E6, 0x808000, 0x6B8E23, 0xFFA500, 0xFF4500, 0xDA70D6,
    0xEEE8AA, 0x98FB98, 0xAFEEEE, 0xDB7093, 0xFFEFD5, 0xFFDAB9, 0xCD853F, 0xFFC0CB, 0xDDA0DD,
    0xB0E0E6, 0x800080, 0x663399, 0xFF0000, 0xBC8F8F, 0x4169E1, 0x8B4513, 0xFA8072, 0xF4A460,
    0x2E8B57, 0xFFF5EE, 0xA0522D, 0xC0C0C0, 0x87CEEB, 0x6A5ACD, 0x708090, 0x708090, 0xFFFAFA,
    0x00FF7F, 0x4682B4, 0xD2B48C, 0x008080, 0xD8BFD8, 0xFF6347, 0x40E0D0, 0xEE82EE, 0xF5DEB3,
    0xFFFFFF, 0xF5F5F5, 0xFFFF00, 0x9ACD32,
    // The system colours (CSS Color 4 §6.2, §6.3) as the reference browser computes
    // them, light scheme, default settings (getComputedStyle, measured).
    0x0060DF, 0xFFFFFF, 0x8F8F9D, 0xFFFFFF, 0xEE0000, 0xFFFFFF, 0xFFFFFF, 0x8F8F9D, 0xE9E9ED,
    0xE9E9ED, 0xE9E9ED, 0x000000, 0xFFFFFF, 0x000000, 0x000000, 0xFFFFFF, 0x000000, 0x6D6D6D,
    0x3399FF, 0xFFFFFF, 0x8F8F9D, 0xFFFFFF, 0x6D6D6D, 0xFFFFFF, 0x000000, 0x0000EE, 0xFFFF00,
    0x000000, 0xFFFFFF, 0x000000, 0xFFFFFF, 0x3399FF, 0xFFFFFF, 0x8F8F9D, 0xE9E9ED, 0x8F8F9D,
    0x8F8F9D, 0x8F8F9D, 0x551A8B, 0xFFFFFF, 0x8F8F9D, 0x000000,
];

/// A named colour's sRGB value (any case).
fn named_colour(v: &[u8]) -> Option<u32> {
    COLOUR_NAMES
        .split(|&c| c == b',')
        .position(|n| n.eq_ignore_ascii_case(v))
        .map(|k| *fixed::at(&COLOUR_VALUES[..], k))
}

/// An item's alignment across its line: `flex-start` and `flex-end`
/// swapped when its container's lines run from the cross end (`flip`,
/// `wrap-reverse`), where `baseline` is refused; `start` and `end` are
/// physical.
fn align(v: &[u8], flip: bool) -> Option<u8> {
    let (s, e) = if flip {
        (ALIGN_END, ALIGN_START)
    } else {
        (ALIGN_START, ALIGN_END)
    };
    match flex_word(v) {
        4 | 12 => Some(ALIGN_START),
        5 | 13 => Some(ALIGN_END),
        2 => Some(s),
        3 => Some(e),
        8 => Some(ALIGN_CENTER),
        0 | 1 => Some(ALIGN_STRETCH),
        // First baselines, the group at the line's top in `wrap-reverse`
        // too, as the reference browser (WPT `flexbox-align-self-baseline-horiz-005`).
        14 | 15 => Some(ALIGN_BASELINE),
        _ => None,
    }
}

/// A flex container's flow is a flex container's (`st_flow`).
const FLOW_FLEX: u8 = 0x80;

// The flex and alignment keywords: `justify-content` and `align-content`
// values (0-11, the last four `JC_*` from `JC_CENTER` in order), more
// `align-self` ones (12-15), then `flex-direction`'s (16-19:
// `row-reverse` and `column-reverse` odd, the columns from 18) and
// `flex-wrap`'s (20-22, `FLOW_*` bits `1 << (k - 20)`).
fluxor_rt::name_table!(
    FLEX_WORDS = [
        b"normal",
        b"stretch",
        b"flex-start",
        b"flex-end",
        b"start",
        b"end",
        b"left",
        b"right",
        b"center",
        b"space-between",
        b"space-around",
        b"space-evenly",
        b"self-start",
        b"self-end",
        b"baseline",
        b"first baseline",
        b"row",
        b"row-reverse",
        b"column",
        b"column-reverse",
        b"nowrap",
        b"wrap",
        b"wrap-reverse",
    ]
);

/// `v`'s index in `FLEX_WORDS` (an `unsafe` prefix dropped), else 23.
fn flex_word(v: &[u8]) -> usize {
    let v = v.strip_prefix(b"unsafe ").unwrap_or(v);
    (0..23).find(|&k| FLEX_WORDS.get(k) == v).unwrap_or(23)
}

/// `repeat(auto-fit, minmax(<px>, 1fr))`: the narrowest cell in px.
fn auto_cells(v: &[u8]) -> Option<i32> {
    let mut b = [0u8; 96];
    let mut n = 0;
    for &c in v {
        if !is_space(c) && n < b.len() {
            b[n] = c;
            n += 1;
        }
    }
    let s = fixed::at(&b, ..n);
    let s = s
        .strip_prefix(b"repeat(auto-fit,minmax(")
        .or_else(|| s.strip_prefix(b"repeat(auto-fill,minmax("))?;
    let s = s.strip_suffix(b",1fr))")?;
    px_int(s)
}

/// `An+B`, `B`, `odd` or `even` (CSS Syntax 3 §6; `v` trimmed and in
/// lower case): white space only either side of B's sign, which `+` may
/// also be on A or B alone (`+2n+1`, `+3`).
fn nth(v: &[u8]) -> Option<(i32, i32)> {
    match as_word(v) {
        "odd" => return Some((2, 1)),
        "even" => return Some((2, 2)),
        _ => {}
    }
    // An integer with an optional sign, nothing between them.
    let signed = |s: &[u8]| match s {
        [b'+', b'-', ..] => None,
        [b'+', rest @ ..] => int(rest),
        _ => int(s),
    };
    match v.iter().position(|&c| c == b'n') {
        None => Some((0, signed(v)?)),
        Some(p) => {
            let a = match fixed::at(v, ..p) {
                b"" | b"+" => 1,
                b"-" => -1,
                x => signed(x)?,
            };
            // B: digits after its sign, no second sign.
            let unsigned = |d: &[u8]| {
                let d = trim(d);
                d.first()
                    .filter(|c| c.is_ascii_digit())
                    .and_then(|_| int(d))
            };
            let bb = match trim(fixed::at(v, p + 1..)) {
                [] => 0,
                [b'+', d @ ..] => unsigned(d)?,
                [b'-', d @ ..] => -unsigned(d)?,
                _ => return None,
            };
            Some((a, bb))
        }
    }
}

/// Whether a value has an `em`, `rem`, `ch` or absolute unit after a digit.
fn has_em(v: &[u8]) -> bool {
    has_ch(v)
        || has_unit(v, b"ex")
        || has_abs(v)
        || v.windows(3)
            .any(|w| w[0].is_ascii_digit() && w[1] == b'e' && w[2] == b'm')
        || v.windows(4)
            .any(|w| w[0].is_ascii_digit() && w[1] == b'r' && w[2] == b'e' && w[3] == b'm')
}

/// Whether `v` holds a `<n>ch` length.
fn has_ch(v: &[u8]) -> bool {
    has_unit(v, b"ch")
}

/// Whether `v` holds a number followed by two-letter unit `u`.
fn has_unit(v: &[u8], u: &[u8]) -> bool {
    v.windows(3)
        .any(|w| w[0].is_ascii_digit() && (*fixed::at(w, 1..)) == *u)
}

/// Whether `v` holds a length in an absolute unit (`abs_unit`).
fn has_abs(v: &[u8]) -> bool {
    (1..v.len()).any(|k| v[k - 1].is_ascii_digit() && abs_unit(word_at(v, k)).is_some())
}

/// The letters at `v[k..]`.
fn word_at(v: &[u8], k: usize) -> &[u8] {
    let r = fixed::at(v, k..);
    &r[..r
        .iter()
        .position(|c| !c.is_ascii_alphabetic())
        .unwrap_or(r.len())]
}

/// A `ch` and an `ex` as fx fractions (numerator, denominator), where
/// known (`em_to_px`).
type ChEx = (Option<(i64, i64)>, Option<(i64, i64)>);

/// `v` with each `<n>em`, `<n>rem`, `<n>ch` and `<n>ex` written as px
/// against `em` and `rem` (fx) and `ch` and `ex` (`ChEx`), and each length
/// in an absolute unit as px (`abs_fx`), into `out`; the bytes written. `None`
/// when a number before the unit is malformed, a `ch` has no measure, an
/// absolute length is not quarter px, or the result does not fit.
fn em_to_px(v: &[u8], em: i32, rem: i32, (ch, ex): ChEx, out: &mut [u8]) -> Option<usize> {
    let sep = |c: u8| matches!(c, b' ' | b'(' | b')' | b',' | b'/');
    let mut i = 0;
    let mut n = 0;
    while i < v.len() {
        let start = i == 0 || sep(v[i - 1]);
        let mut j = i;
        if start {
            if j < v.len() && matches!(v[j], b'-' | b'+') {
                j += 1;
            }
            while j < v.len() && (v[j].is_ascii_digit() || v[j] == b'.') {
                j += 1;
            }
        }
        let num = fixed::at(v, i..j);
        // The unit's length, its measure in fx as a fraction, and whether
        // it is absolute.
        let unit = if j > i && num.iter().any(|c| c.is_ascii_digit()) {
            if (*fixed::at(v, j..)).starts_with(b"rem") {
                Some((3, (rem as i64, 1), false))
            } else if (*fixed::at(v, j..)).starts_with(b"em") {
                Some((2, (em as i64, 1), false))
            } else if (*fixed::at(v, j..)).starts_with(b"ch") {
                Some((2, ch.unwrap_or((0, 0)), false))
            } else if (*fixed::at(v, j..)).starts_with(b"ex") {
                Some((2, ex.unwrap_or((0, 0)), false))
            } else {
                let w = word_at(v, j);
                abs_unit(w).map(|u| (w.len(), u, true))
            }
        } else {
            None
        };
        let end = unit.map(|(k, _, _)| j + k);
        match (unit, end) {
            (Some((_, (base, per), abs)), Some(end))
                if end == v.len() || sep(*fixed::at(v, end)) =>
            {
                if per == 0 {
                    return None;
                }
                let num = num.strip_prefix(b"+").unwrap_or(num);
                let m = fonts::milli(num)?;
                let p = base * m as i64;
                let d = 1000 * per;
                let fx = if abs {
                    abs_fx(m, (base, per))? as i64
                } else if p < 0 {
                    -(-2 * p + d).checked_div(2 * d)?
                } else {
                    (2 * p + d).checked_div(2 * d)?
                };
                n = put_px(fx, out, n)?;
                i = end;
            }
            _ => {
                *out.get_mut(n)? = v[i];
                n += 1;
                i += 1;
            }
        }
    }
    Some(n)
}

/// `v` with each `calc()`, `min()`, `max()` and `clamp()` in it written as
/// the px length or percentage it is (CSS Values 4 §10), into `out`: the
/// bytes written, `Some(None)` when it holds none, `None` when one is
/// malformed, mixes px with percentages without a basis `b` (the px a
/// percentage is of, NaN when none is known), is a percentage finer than
/// hundredths, resolves against `b` to px that are not whole quarter px, or
/// the result does not fit. Lengths reach here in px (`em_to_px`).
fn math_values(v: &[u8], out: &mut [u8], b: f64) -> Option<Option<usize>> {
    // A math function's name at `v[i..]`, at the start of a value.
    let at = |i: usize| {
        let r = fixed::at(v, i..);
        let k = r
            .iter()
            .position(|&c| !c.is_ascii_alphabetic())
            .unwrap_or(0);
        let mut nb = [0u8; 5];
        for (d, &c) in nb.iter_mut().zip(&r[..k.min(5)]) {
            *d = c | 0x20;
        }
        (i == 0 || matches!(v[i - 1], b' ' | b',' | b'(' | b'/'))
            && k <= 5
            && r.get(k).copied() == Some(b'(')
            && matches!(
                as_word(fixed::at(&nb, ..k)),
                "calc" | "min" | "max" | "clamp"
            )
    };
    if v.iter().any(|&c| c == b'"' || c == b'\'') || !(0..v.len()).any(at) {
        return Some(None);
    }
    let (mut i, mut n) = (0, 0);
    while i < v.len() {
        if at(i) {
            let q = math_term(v, &mut i, b)?;
            let x = q.v * 4.0;
            if !b.is_nan() && !(-1e-6..=1e-6).contains(&(x - nearest(x) as f64)) {
                return None;
            }
            n = match q.kind {
                Q_PX => put_px(nearest(q.v * FX as f64), out, n)?,
                Q_PCT => {
                    let h = q.v * 100.0;
                    let r = nearest(h);
                    if !(-1e-6..=1e-6).contains(&(h - r as f64)) || r < 0 {
                        return None;
                    }
                    put_pct(r, out, n)?
                }
                _ => return None,
            };
        } else {
            *out.get_mut(n)? = v[i];
            n += 1;
            i += 1;
        }
    }
    Some(Some(n))
}

/// A math expression's value: a number, px or a percentage.
#[derive(Clone, Copy)]
struct Q {
    v: f64,
    kind: u8,
}
const Q_NUM: u8 = 0;
const Q_PX: u8 = 1;
const Q_PCT: u8 = 2;

/// A sum (`a + b - c`) at `v[*i..]`.
fn math_sum(v: &[u8], i: &mut usize, bs: f64) -> Option<Q> {
    let mut acc = math_product(v, i, bs)?;
    loop {
        let k = skip_sp(v, *i);
        let Some(&op @ (b'+' | b'-')) = v.get(k) else {
            return Some(acc);
        };
        *i = k + 1;
        let b = math_product(v, i, bs)?;
        if b.kind != acc.kind {
            return None;
        }
        acc.v += if op == b'+' { b.v } else { -b.v };
    }
}

/// A product (`a * b / c`), one side of each a number.
fn math_product(v: &[u8], i: &mut usize, bs: f64) -> Option<Q> {
    let mut acc = math_term(v, i, bs)?;
    loop {
        let k = skip_sp(v, *i);
        let Some(&op @ (b'*' | b'/')) = v.get(k) else {
            return Some(acc);
        };
        *i = k + 1;
        let b = math_term(v, i, bs)?;
        if op == b'*' && acc.kind == Q_NUM {
            acc = Q {
                v: acc.v * b.v,
                kind: b.kind,
            };
        } else if b.kind == Q_NUM && (op == b'*' || b.v != 0.0) {
            acc.v = if op == b'*' { acc.v * b.v } else { acc.v / b.v };
        } else {
            return None;
        }
    }
}

/// A number, px, percentage, parenthesised sum or math function.
fn math_term(v: &[u8], i: &mut usize, bs: f64) -> Option<Q> {
    *i = skip_sp(v, *i);
    let r = fixed::at(v, *i..);
    let open = r.iter().position(|&c| c == b'(');
    if let Some(o) = open.filter(|&o| r[..o].iter().all(|c| c.is_ascii_alphabetic())) {
        let mut name = [0u8; 5];
        if o > name.len() {
            return None;
        }
        for (d, &c) in name.iter_mut().zip(fixed::at(r, ..o)) {
            *d = c.to_ascii_lowercase();
        }
        *i += o + 1;
        let mut args = [Q {
            v: 0.0,
            kind: Q_NUM,
        }; 32];
        let mut n = 0;
        loop {
            let a = math_sum(v, i, bs)?;
            if n == 32 || (n > 0 && a.kind != args[0].kind) {
                return None;
            }
            args[n] = a;
            n += 1;
            *i = skip_sp(v, *i);
            match v.get(*i) {
                Some(b',') => *i += 1,
                Some(b')') => {
                    *i += 1;
                    break;
                }
                _ => return None,
            }
        }
        let a = fixed::at(&args, ..n);
        let fold = |f: fn(f64, f64) -> f64| Q {
            v: (*fixed::at(a, 1..)).iter().fold(a[0].v, |x, y| f(x, y.v)),
            kind: a[0].kind,
        };
        return match (as_word(fixed::at(&name, ..o)), n) {
            ("" | "calc", 1) => Some(a[0]),
            ("min", _) => Some(fold(f64::min)),
            ("max", _) => Some(fold(f64::max)),
            ("clamp", 3) => Some(Q {
                v: a[0].v.max(a[1].v.min(a[2].v)),
                kind: a[0].kind,
            }),
            _ => None,
        };
    }
    // A number: sign, digits, a point, digits; then `px` or `%`.
    let mut k = 0;
    if matches!(r.first(), Some(b'+' | b'-')) {
        k = 1;
    }
    let (mut x, mut scale, mut point, mut digits) = (0f64, 1f64, false, 0);
    while let Some(&c) = r.get(k) {
        if c.is_ascii_digit() {
            x = x * 10.0 + (c - b'0') as f64;
            if point {
                scale *= 10.0;
            }
            digits += 1;
        } else if c == b'.' && !point && r.get(k + 1).is_some_and(|d| d.is_ascii_digit()) {
            // A point is a number's only with a digit after it (`90.%`
            // is no number).
            point = true;
        } else {
            break;
        }
        k += 1;
    }
    if digits == 0 {
        return None;
    }
    x /= scale;
    // An exponent (`1e2`, `5E-1`): `e`, perhaps a sign, digits.
    if matches!(r.get(k), Some(b'e' | b'E')) {
        let neg = matches!(r.get(k + 1), Some(b'-'));
        let s = (k + 1 + matches!(r.get(k + 1), Some(b'+' | b'-')) as usize).min(r.len());
        let d = (*fixed::at(r, s..))
            .iter()
            .take_while(|c| c.is_ascii_digit())
            .count();
        if d > 0 {
            let e = (*fixed::at(r, s..s + d))
                .iter()
                .fold(0u32, |e, c| (e * 10 + (c - b'0') as u32).min(400));
            for _ in 0..e {
                x = if neg { x / 10.0 } else { x * 10.0 };
            }
            k = s + d;
        }
    }
    if (*fixed::at(r, 0)) == b'-' {
        x = -x;
    }
    let kind = if (*fixed::at(r, k..)).starts_with(b"px") {
        k += 2;
        Q_PX
    } else if (*fixed::at(r, k..)).starts_with(b"%") {
        k += 1;
        // Of a basis known when the document compiles (`calc_basis`).
        if bs.is_nan() {
            Q_PCT
        } else {
            x *= bs / 100.0;
            Q_PX
        }
    } else {
        Q_NUM
    };
    if r.get(k).is_some_and(|c| c.is_ascii_alphabetic()) {
        return None;
    }
    *i += k;
    Some(Q { v: x, kind })
}

/// `x` to the nearest whole number, halves away from zero.
fn nearest(x: f64) -> i64 {
    if x < 0.0 {
        -((0.5 - x) as i64)
    } else {
        (x + 0.5) as i64
    }
}

fn skip_sp(v: &[u8], mut i: usize) -> usize {
    while i < v.len() && is_space(v[i]) {
        i += 1;
    }
    i
}

/// `h` hundredths of a percent as `<n>.<nn>%` at `out[n..]`.
fn put_pct(h: i64, out: &mut [u8], n: usize) -> Option<usize> {
    let mut d = [0u8; 24];
    let mut k = 0;
    let mut x = h;
    loop {
        (*fixed::at_mut(&mut d[..], k)) = b'0' + (x % 10) as u8;
        k += 1;
        x /= 10;
        if x == 0 && k > 2 {
            break;
        }
    }
    let mut n = n;
    while k > 0 {
        k -= 1;
        *out.get_mut(n)? = d[k];
        n += 1;
        if k == 2 {
            *out.get_mut(n)? = b'.';
            n += 1;
        }
    }
    *out.get_mut(n)? = b'%';
    Some(n + 1)
}

/// `fx` as a px length (exact: a 1/64 has six decimal places) at `out[n..]`.
fn put_px(fx: i64, out: &mut [u8], mut n: usize) -> Option<usize> {
    let mut push = |n: &mut usize, c: u8| -> Option<()> {
        *out.get_mut(*n)? = c;
        *n += 1;
        Some(())
    };
    let a = if fx < 0 {
        push(&mut n, b'-')?;
        -fx
    } else {
        fx
    };
    let w = a / FX as i64;
    let mut d = [0u8; 20];
    let mut k = 0;
    let mut x = w;
    loop {
        (*fixed::at_mut(&mut d[..], k)) = b'0' + (x % 10) as u8;
        k += 1;
        x /= 10;
        if x == 0 {
            break;
        }
    }
    while k > 0 {
        k -= 1;
        push(&mut n, d[k])?;
    }
    // Six places, by constant divisors (a PIC module carries no division
    // by a variable).
    let f = (a % FX as i64) * (1_000_000 / FX as i64);
    let places = [
        f / 100_000,
        f / 10_000 % 10,
        f / 1_000 % 10,
        f / 100 % 10,
        f / 10 % 10,
        f % 10,
    ];
    let mut last = 0;
    for (k, &p) in places.iter().enumerate() {
        if p != 0 {
            last = k + 1;
        }
    }
    if last > 0 {
        push(&mut n, b'.')?;
        for &p in places.iter().take(last) {
            push(&mut n, b'0' + p as u8)?;
        }
    }
    push(&mut n, b'p')?;
    push(&mut n, b'x')?;
    Some(n)
}

/// A length in fx that may be negative.
fn len_fx(v: &[u8]) -> Option<i32> {
    match v.strip_prefix(b"-") {
        Some(rest) => px_fx(rest).map(|f| -f),
        None => px_fx(v),
    }
}

/// `transform` as a translation (CSS Transforms 1 §9; 2 §13 for
/// `translate`'s and its axes' functions): across and down, each px or a
/// percentage of the box's own border box, summed over the functions;
/// `None` for `none`. Refused: any other function, and px and a
/// percentage on one axis.
fn translation(v: &[u8]) -> Result<Option<[Sz; 2]>, &'static [u8]> {
    const OTHER: &[u8] = msg!(b"only a translation (`translate()`, `translateX()`, `translateY()` of px or percentages) is laid out until Fluxor's VideoDraw takes matrices: ");
    if v == b"none" {
        return Ok(None);
    }
    // Per axis: px, hundredths of a percent, and which it is.
    let mut sum = [(0i32, 0i32, 0u8); 2];
    let mut rest = v;
    loop {
        while let [c, tail @ ..] = rest {
            if !is_space(*c) {
                break;
            }
            rest = tail;
        }
        if rest.is_empty() {
            break;
        }
        // The function's name, then its arguments (a loop, not
        // `position`, which a module cannot link as `memchr`).
        let (mut open, mut close) = (rest.len(), rest.len());
        for (k, &c) in rest.iter().enumerate() {
            if c == b'(' && open == rest.len() {
                open = k;
            } else if c == b')' {
                close = k;
                break;
            }
        }
        if open >= close || close == rest.len() {
            return Err(OTHER);
        }
        let name = fixed::at(rest, ..open);
        let args = fixed::at(rest, open + 1..close);
        rest = fixed::at(rest, close + 1..);
        // The axes its arguments move along, from the first.
        let (axis0, axes) = if name.eq_ignore_ascii_case(b"translate") {
            (0, 2)
        } else if name.eq_ignore_ascii_case(b"translatex") {
            (0, 1)
        } else if name.eq_ignore_ascii_case(b"translatey") {
            (1, 1)
        } else {
            return Err(OTHER);
        };
        let mut n = 0;
        for a in args
            .split(|&c| c == b',' || is_space(c))
            .filter(|a| !a.is_empty())
        {
            if n >= axes {
                return Err(OTHER);
            }
            let (neg, mag) = match a.strip_prefix(b"-") {
                Some(m) => (true, m),
                None => (false, a),
            };
            let (val, kind) = if let Some(p) = pct(mag) {
                (p, 2)
            } else if let Some(f) = px_fx(mag) {
                (f, 1)
            } else {
                return Err(OTHER);
            };
            let val = if neg { -val } else { val };
            let s = fixed::at_mut(&mut sum[..], axis0 + n);
            if val != 0 {
                if s.2 != 0 && s.2 != kind {
                    return Err(msg!(
                        b"a translation of px and a percentage along one axis is not laid out: "
                    ));
                }
                s.2 = kind;
            }
            if kind == 2 {
                s.1 += val;
            } else {
                s.0 += val;
            }
            n += 1;
        }
        // `translate(x)` moves across alone; `translateX()` takes one.
        if n == 0 {
            return Err(OTHER);
        }
    }
    let sz = |s: (i32, i32, u8)| {
        if s.2 == 2 {
            Sz {
                kind: SZ_PCT,
                v: s.1,
            }
        } else {
            Sz::px(s.0)
        }
    };
    Ok(Some([sz(sum[0]), sz(sum[1])]))
}

/// A signed decimal number (`[+-]digits[.digits]`, an exponent refused).
fn decimal(v: &[u8]) -> Option<f64> {
    let (neg, t) = match v.strip_prefix(b"-") {
        Some(r) => (true, r),
        None => (false, v.strip_prefix(b"+").unwrap_or(v)),
    };
    let m = milli(t)? as f64 / 1000.0;
    Some(if neg { -m } else { m })
}
/// Whether `v` starts with `p`, in any case.
fn starts_ci(v: &[u8], p: &[u8]) -> bool {
    v.len() >= p.len() && v[..p.len()].eq_ignore_ascii_case(p)
}

/// `clip-path: polygon()` `v` (CSS Shapes 1 §3.1.4, its reference box the
/// border box) as path commands, `MOVE` then `LINE`s then `CLOSE`, in
/// `CP_PATH`'s units (fx of px, or 1/16,384 of the box on an axis whose
/// every point is a percentage; 0 is either), into `out` when given; its
/// `CPF_*` flags. Refused: an axis mixing px and percentages (no single
/// placing scales both), `calc()`, a box other than `border-box`.
fn polygon(v: &[u8]) -> Result<(usize, i32), &'static [u8]> {
    polygon_into(v, &mut [])
}

#[allow(
    clippy::manual_contains,
    reason = "slice::contains links memchr in a PIC module: a polygon axis seen as both px and percentage"
)]
fn polygon_into(v: &[u8], out: &mut [svg::VCmd]) -> Result<(usize, i32), &'static [u8]> {
    const POLY: &[u8] = msg!(b"a `clip-path: polygon()` is `[nonzero | evenodd,]` and px or percentage points, each axis all px or all percentages, on the border box, in Prism: ");
    let close = close_paren(v).ok_or(POLY)?;
    let tail = trim(fixed::at(v, close + 1..));
    if !(tail.is_empty() || tail.eq_ignore_ascii_case(b"border-box")) {
        return Err(POLY);
    }
    let body = fixed::at(v, b"polygon(".len()..close);
    let mut flags = 0;
    // Each axis: bit 0 a px point other than 0 seen, bit 1 a percentage.
    let mut seen = [0u8; 2];
    let mut n = 0usize;
    for (k, item) in body.split(|&c| c == b',').enumerate() {
        let item = trim(item);
        if k == 0 && item.eq_ignore_ascii_case(b"evenodd") {
            flags |= CPF_EVENODD;
            continue;
        }
        if k == 0 && item.eq_ignore_ascii_case(b"nonzero") {
            continue;
        }
        let mut i = 0;
        let (Some(x), Some(y), None) = (word(item, &mut i), word(item, &mut i), word(item, &mut i))
        else {
            return Err(POLY);
        };
        let mut p = [0.0f64; 2];
        for (a, t) in [x, y].into_iter().enumerate() {
            let sz = stop_at(t).ok_or(POLY)?;
            p[a] = if sz.kind == SZ_PCT {
                (*fixed::at_mut(&mut seen[..], a)) |= 2;
                // Hundredths of a percent to 1/16,384 of the side.
                sz.v as f64 * 16384.0 / 10000.0
            } else {
                (*fixed::at_mut(&mut seen[..], a)) |= (sz.v != 0) as u8;
                sz.v as f64
            };
        }
        if let Some(c) = out.get_mut(n) {
            *c = svg::VCmd {
                verb: if n == 0 { svg::V_MOVE } else { svg::V_LINE },
                p: [(p[0], p[1]), (0.0, 0.0), (0.0, 0.0)],
            };
        }
        n += 1;
    }
    if n < 3 || seen.iter().any(|&s| s == 3) || n + 1 > MAX_CPOLY_POINTS {
        return Err(POLY);
    }
    if let Some(c) = out.get_mut(n) {
        *c = svg::VCmd {
            verb: svg::V_CLOSE,
            ..svg::VCmd::default()
        };
    }
    if seen[0] == 2 {
        flags |= CPF_X_PCT;
    }
    if seen[1] == 2 {
        flags |= CPF_Y_PCT;
    }
    Ok((n + 1, flags))
}

/// `clip-path: polygon()` or `path()` `v`: its commands (a polygon's)
/// and `CPF_*` flags. `path([nonzero | evenodd,] "<d>") [border-box]`:
/// its data in px of the border box, read in `css_path`.
fn clip_shape_path(v: &[u8]) -> Result<(usize, i32), &'static [u8]> {
    const PATH: &[u8] = msg!(b"a `clip-path: path()` is `[nonzero | evenodd,]` and a string of SVG path data, on the border box, in Prism: ");
    if !starts_ci(v, b"path(") {
        return polygon(v);
    }
    path_data(v).ok_or(PATH)?;
    let body = fixed::at(v, b"path(".len()..);
    let evenodd = starts_ci(trim(body), b"evenodd");
    Ok((0, if evenodd { CPF_EVENODD } else { 0 }))
}

/// Where `path(...)` value `v`'s string's content is (`v[a..b]`), its
/// fill rule and box checked; `None` when it is not that.
fn path_data(v: &[u8]) -> Option<(usize, usize)> {
    let close = close_paren(v)?;
    let tail = trim(fixed::at(v, close + 1..));
    if !(tail.is_empty() || tail.eq_ignore_ascii_case(b"border-box")) {
        return None;
    }
    let q0 = v.iter().position(|&c| c == b'"' || c == b'\'')?;
    let quote = v[q0];
    let q1 = q0
        + 1
        + (*fixed::at(v, q0 + 1..close))
            .iter()
            .position(|&c| c == quote)?;
    // Before the string: nothing, or a fill rule and a comma.
    let head = trim(fixed::at(v, b"path(".len()..q0));
    let rule = head
        .strip_suffix(b",")
        .map(trim)
        .is_some_and(|r| r.eq_ignore_ascii_case(b"evenodd") || r.eq_ignore_ascii_case(b"nonzero"));
    if !(head.is_empty() || rule) || !trim(fixed::at(v, q1 + 1..close)).is_empty() {
        return None;
    }
    let d = fixed::at(v, q0 + 1..q1);
    if d.is_empty() || d.iter().any(|&c| c == b'<' || c == b'&' || c == b'"') {
        return None;
    }
    Some((q0 + 1, q1))
}

/// `clip-path` value `v` as its reference box (`CPB_*`; CSS Masking 1
/// §3.1: `<basic-shape> || <geometry-box>`, the box before or after the
/// shape) and the rest: the shape, or empty for a box alone. `fill-box`
/// is a CSS box's content box, `stroke-box` and `view-box` its border box.
fn clip_box(v: &[u8]) -> (u8, &[u8]) {
    // A box keyword's code, `None` for anything else.
    let code = |w: &[u8]| {
        let is = |n: &[u8]| w.eq_ignore_ascii_case(n);
        if is(b"border-box") || is(b"stroke-box") || is(b"view-box") {
            Some(0)
        } else if is(b"padding-box") {
            Some(CPB_PADDING)
        } else if is(b"content-box") || is(b"fill-box") {
            Some(CPB_CONTENT)
        } else if is(b"margin-box") {
            Some(CPB_MARGIN)
        } else {
            None
        }
    };
    let first = v.iter().position(|&c| is_space(c)).unwrap_or(v.len());
    if let Some(cb) = code(fixed::at(v, ..first)) {
        return (cb, trim(fixed::at(v, first..)));
    }
    let last = v.iter().rposition(|&c| is_space(c)).map_or(0, |p| p + 1);
    match code(fixed::at(v, last..)) {
        Some(cb) if last > 0 => (cb, trim(fixed::at(v, ..last))),
        _ => (0, v),
    }
}

/// Most points a `clip-path: polygon()` has, its close among them.
const MAX_CPOLY_POINTS: usize = 32;

/// `clip-path` `v` (CSS Masking 1 §3.1) as a shape a rounded rectangle
/// draws: `none`, `inset()` with one corner radius, `circle()` or
/// `ellipse()` (CSS Shapes 1 §3.1), of the border box; its `CP_*` and
/// lengths, or the refusal.
fn clip_shape(v: &[u8]) -> Result<(u8, [Sz; 5]), &'static [u8]> {
    const SHAPE: &[u8] = msg!(b"a `clip-path` is `none`, `inset()` with one corner radius, `circle()` or `ellipse()` (px or percentages, keywords but `closest-side` refused) in Prism: ");
    let mut c = [Sz::AUTO; 5];
    if v.eq_ignore_ascii_case(b"none") {
        return Ok((CP_NONE, c));
    }
    if v.is_empty() {
        // A box alone: the box, square, as the reference browser cuts it whatever
        // `border-radius` says (the border box too).
        return Ok((CP_INSET, [Sz::px(0); 5]));
    }
    let open = v.iter().position(|&b| b == b'(').ok_or(SHAPE)?;
    if close_paren(v) != Some(v.len() - 1) {
        return Err(SHAPE);
    }
    let name = fixed::at(v, ..open);
    let body = fixed::at(v, open + 1..v.len() - 1);
    let mut w = [&b""[..]; 8];
    let (mut n, mut i) = (0, 0);
    while let Some(t) = word(body, &mut i) {
        if n == w.len() {
            return Err(SHAPE);
        }
        w[n] = t;
        n += 1;
    }
    let w = fixed::at(&w, ..n);
    let len = |t: &[u8]| stop_at(t).ok_or(SHAPE);
    if name.eq_ignore_ascii_case(b"inset") {
        let k = w
            .iter()
            .position(|t| t.eq_ignore_ascii_case(b"round"))
            .unwrap_or(n);
        let sides = fixed::at(w, ..k);
        if sides.is_empty() || sides.len() > 4 || !(k == n || k + 2 == n) {
            return Err(SHAPE);
        }
        let mut s = [Sz::px(0); 4];
        for (j, t) in sides.iter().enumerate() {
            (*fixed::at_mut(&mut s[..], j)) = len(t)?;
        }
        // CSS's sides: one for all, then top and bottom, then right and
        // left, the fourth left from the second.
        let m = sides.len();
        let s = [
            s[0],
            if m > 1 { s[1] } else { s[0] },
            if m > 2 { s[2] } else { s[0] },
            match m {
                4 => s[3],
                1 => s[0],
                _ => s[1],
            },
        ];
        c[..4].copy_from_slice(&s);
        c[4] = if k < n {
            len(fixed::at(w, k + 1))?
        } else {
            Sz::px(0)
        };
        if c[4].kind == SZ_PCT {
            return Err(SHAPE);
        }
        return Ok((CP_INSET, c));
    }
    let kind = if name.eq_ignore_ascii_case(b"circle") {
        CP_CIRCLE
    } else if name.eq_ignore_ascii_case(b"ellipse") {
        CP_ELLIPSE
    } else {
        return Err(SHAPE);
    };
    let k = w
        .iter()
        .position(|t| t.eq_ignore_ascii_case(b"at"))
        .unwrap_or(n);
    let radii = fixed::at(w, ..k);
    let want = if kind == CP_CIRCLE { 1 } else { 2 };
    if !(radii.is_empty() || radii.len() == want) {
        return Err(SHAPE);
    }
    for (j, t) in radii.iter().enumerate() {
        if !t.eq_ignore_ascii_case(b"closest-side") {
            (*fixed::at_mut(&mut c[..], j)) = len(t)?;
        }
    }
    if k < n {
        let [x, y] = position(fixed::at(w, k + 1..)).ok_or(SHAPE)?;
        c[3] = x;
        c[4] = y;
    }
    Ok((kind, c))
}

/// `box-shadow` `v` (CSS Backgrounds 3 §7.1): up to `MAX_SHADOWS`
/// shadows, each two to four lengths (blur not negative), a colour before
/// or after them and `inset` anywhere; and the shadows (bits) that take
/// `currentColor`, theirs or by default, whose colour the caller sets.
fn box_shadow(v: &[u8]) -> Result<(u8, [Shadow; MAX_SHADOWS], u8), &'static [u8]> {
    const ONE: &[u8] = msg!(b"a `box-shadow` is two to four px lengths, a colour and `inset`: ");
    let mut l = [SHADOW0; MAX_SHADOWS];
    if v.eq_ignore_ascii_case(b"none") {
        return Ok((0, l, 0));
    }
    let (mut n, mut current) = (0, 0u8);
    let mut depth = 0u32;
    let mut s0 = 0;
    for (k, &c) in v
        .iter()
        .enumerate()
        .chain(core::iter::once((v.len(), &b',')))
    {
        match c {
            b'(' => depth += 1,
            b')' => depth = depth.saturating_sub(1),
            b',' if depth == 0 => {
                if n == MAX_SHADOWS {
                    return Err(msg!(
                        b"a `box-shadow` lists at most four shadows in Prism: "
                    ));
                }
                let (mut i, mut nl) = (0, 0);
                let mut len = [0i32; 4];
                let mut colour = None;
                let mut inset = false;
                // The lengths run together: 0 before, 1 in, 2 after.
                let mut run = 0;
                let one = fixed::at(v, s0..k);
                while let Some(w) = word(one, &mut i) {
                    if w.eq_ignore_ascii_case(b"inset") && !inset {
                        inset = true;
                        run += run & 1;
                        continue;
                    }
                    match (len_fx(w), color(w)) {
                        (Some(f), _) if run < 2 && nl < 4 => {
                            len[nl] = f;
                            nl += 1;
                            run = 1;
                        }
                        (None, Some(c)) if colour.is_none() => {
                            colour = Some(Some(c));
                            run += run & 1;
                        }
                        (None, None)
                            if colour.is_none() && w.eq_ignore_ascii_case(b"currentcolor") =>
                        {
                            colour = Some(None);
                            run += run & 1;
                        }
                        _ => return Err(ONE),
                    }
                }
                if nl < 2 || len[2] < 0 {
                    return Err(ONE);
                }
                let color = match colour {
                    Some(Some(c)) => c,
                    _ => {
                        current |= 1 << n;
                        [0; 4]
                    }
                };
                (*fixed::at_mut(&mut l[..], n)) = Shadow {
                    x: len[0],
                    y: len[1],
                    blur: len[2],
                    spread: len[3],
                    color,
                    inset,
                };
                n += 1;
                s0 = k + 1;
            }
            _ => {}
        }
    }
    Ok((n as u8, l, current))
}

/// `opacity` (CSS Color 4 §15): a number or a percentage, clamped to
/// [0, 1], as an alpha 0-255.
fn opacity_value(v: &[u8]) -> Option<u8> {
    let f = match v.strip_suffix(b"%") {
        Some(p) => decimal(p)? / 100.0,
        None => decimal(v)?,
    };
    Some((f.clamp(0.0, 1.0) * 255.0 + 0.5) as u8)
}

/// `transform` as one 2D matrix (CSS Transforms 1 §12, 2 §13: `matrix`,
/// `translate`, `scale`, `rotate`, `skew` and their axes' functions),
/// written as `Effect::m`: the linear part in 16.16, the translation in fx
/// plus shares of the border box's width and height (a percentage
/// translation moved through the functions after it). `Err(None)`: not a
/// transform list of these functions (the caller's refusal stands);
/// `Err(Some(why))`: one it refuses.
fn transform_matrix(v: &[u8]) -> Result<[i32; 10], Option<&'static [u8]>> {
    const THREE_D: &[u8] = msg!(b"3D transforms are not drawn (2D `VideoDraw` matrices only): ");
    const ARGS: &[u8] =
        msg!(b"a transform function's arguments are numbers, angles, or px and percentages: ");
    // [a b c d] and the translation, each [px, share of W, share of H].
    let mut l = [1.0f64, 0.0, 0.0, 1.0];
    let mut t = [[0.0f64; 3]; 2];
    let mut rest = v;
    loop {
        while let [c, tail @ ..] = rest {
            if !is_space(*c) {
                break;
            }
            rest = tail;
        }
        if rest.is_empty() {
            break;
        }
        let (mut open, mut close) = (rest.len(), rest.len());
        for (k, &c) in rest.iter().enumerate() {
            if c == b'(' && open == rest.len() {
                open = k;
            } else if c == b')' {
                close = k;
                break;
            }
        }
        if open >= close || close == rest.len() {
            return Err(None);
        }
        let mut nb = [0u8; 12];
        let raw = fixed::at(rest, ..open);
        if raw.len() > nb.len() {
            return Err(None);
        }
        for (d, &c) in nb.iter_mut().zip(raw) {
            *d = c.to_ascii_lowercase();
        }
        let name = &nb[..raw.len()];
        let body = fixed::at(rest, open + 1..close);
        rest = fixed::at(rest, close + 1..);
        let mut args = [&b""[..]; 6];
        let mut na = 0;
        for a in body
            .split(|&c| c == b',' || is_space(c))
            .filter(|a| !a.is_empty())
        {
            if na == 6 {
                return Err(Some(ARGS));
            }
            args[na] = a;
            na += 1;
        }
        let args = fixed::at(&args, ..na);
        let num = |a: &[u8]| decimal(a).ok_or(Some(ARGS));
        let ang = |a: &[u8]| {
            angle_turns(a)
                .map(|t| t * 2.0 * core::f64::consts::PI)
                .ok_or(Some(ARGS))
        };
        // A translation's argument: [px, share of W, share of H] along
        // axis `ax`.
        let len = |a: &[u8], ax: usize| -> Result<[f64; 3], Option<&'static [u8]>> {
            let (neg, mag) = match a.strip_prefix(b"-") {
                Some(m) => (-1.0, m),
                None => (1.0, a),
            };
            if let Some(p) = pct(mag) {
                let mut r = [0.0; 3];
                r[1 + ax] = neg * p as f64 / 10_000.0;
                Ok(r)
            } else if let Some(f) = px_fx(mag) {
                Ok([neg * f as f64, 0.0, 0.0])
            } else {
                Err(Some(ARGS))
            }
        };
        // This function as [a b c d] and its translation.
        let mut m = [1.0f64, 0.0, 0.0, 1.0];
        let mut mt = [[0.0f64; 3]; 2];
        match (as_word(name), args.len()) {
            ("matrix", 6) => {
                for k in 0..4 {
                    m[k] = num(args[k])?;
                }
                mt[0][0] = num(args[4])? * 64.0;
                mt[1][0] = num(args[5])? * 64.0;
            }
            ("translate", 1 | 2) => {
                mt[0] = len(args[0], 0)?;
                if args.len() == 2 {
                    mt[1] = len(args[1], 1)?;
                }
            }
            ("translatex", 1) => mt[0] = len(args[0], 0)?,
            ("translatey", 1) => mt[1] = len(args[0], 1)?,
            ("scale", 1 | 2) => {
                m[0] = num(args[0])?;
                m[3] = if args.len() == 2 { num(args[1])? } else { m[0] };
            }
            ("scalex", 1) => m[0] = num(args[0])?,
            ("scaley", 1) => m[3] = num(args[0])?,
            ("rotate", 1) => {
                let (sn, cs) = svg::sincos(ang(args[0])?);
                m = [cs, sn, -sn, cs];
            }
            ("skew", 1 | 2) => {
                let tan = |a: &[u8]| -> Result<f64, Option<&'static [u8]>> {
                    let (sn, cs) = svg::sincos(ang(a)?);
                    Ok(sn / cs)
                };
                m[2] = tan(args[0])?;
                if args.len() == 2 {
                    m[1] = tan(args[1])?;
                }
            }
            ("skewx", 1) => {
                let (sn, cs) = svg::sincos(ang(args[0])?);
                m[2] = sn / cs;
            }
            ("skewy", 1) => {
                let (sn, cs) = svg::sincos(ang(args[0])?);
                m[1] = sn / cs;
            }
            (f, _)
                if words(
                    b"matrix3d translate3d translatez scale3d scalez rotate3d rotatex rotatey rotatez perspective",
                    f.as_bytes(),
                ) =>
            {
                return Err(Some(THREE_D))
            }
            _ => return Err(None),
        }
        // Total ← total · this: L' = L m, t' = L mt + t.
        for k in 0..3 {
            let (x, y) = (mt[0][k], mt[1][k]);
            t[0][k] += l[0] * x + l[2] * y;
            t[1][k] += l[1] * x + l[3] * y;
        }
        l = [
            l[0] * m[0] + l[2] * m[1],
            l[1] * m[0] + l[3] * m[1],
            l[0] * m[2] + l[2] * m[3],
            l[1] * m[2] + l[3] * m[3],
        ];
    }
    let q = |v: f64, s: f64| {
        let v = v * s;
        (if v < 0.0 { v - 0.5 } else { v + 0.5 }) as i32
    };
    let one = 65_536.0;
    if l.iter().any(|v| *v > 32.0 || *v < -32.0) {
        return Err(Some(msg!(
            b"a transform scales by at most 32 in `VideoDraw`: "
        )));
    }
    Ok([
        q(l[0], one),
        q(l[1], one),
        q(l[2], one),
        q(l[3], one),
        q(t[0][0], 1.0),
        q(t[0][1], one),
        q(t[0][2], one),
        q(t[1][0], 1.0),
        q(t[1][1], one),
        q(t[1][2], one),
    ])
}

/// `clip` (CSS 2 §11.1.2): `auto`, or `rect()` of four lengths or `auto`
/// (top, right, bottom, left; commas or spaces between): its `CLIP_*`
/// bits and the lengths in fx.
fn clip_rect(v: &[u8]) -> Option<(u8, [i32; 4])> {
    if v == b"auto" {
        return Some((0, [0; 4]));
    }
    let args = v.strip_prefix(b"rect(")?.strip_suffix(b")")?;
    // Commas between all four, or none (a mix is invalid).
    let commas = args.iter().filter(|&&c| c == b',').count();
    if commas != 0 && commas != 3 {
        return None;
    }
    let mut out = (CLIP_ON, [0; 4]);
    let mut n = 0;
    for a in args
        .split(|&c| c == b',' || is_space(c))
        .filter(|a| !a.is_empty())
    {
        if n == 4 {
            return None;
        }
        if a != b"auto" {
            (*fixed::at_mut(&mut out.1[..], n)) = len_fx(a)?;
            out.0 |= 1 << n;
        }
        n += 1;
    }
    (n == 4).then_some(out)
}

/// `<n>%` in hundredths of a percent.
fn pct(v: &[u8]) -> Option<i32> {
    let d = v.strip_suffix(b"%")?;
    let (whole, frac) = match d.iter().position(|&c| c == b'.') {
        Some(p) => (fixed::at(d, ..p), fixed::at(d, p + 1..)),
        None => (d, &b""[..]),
    };
    let w = int(whole)?;
    if !(0..=10_000).contains(&w) || frac.len() > 2 || !frac.iter().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let mut f = 0;
    for (k, &c) in frac.iter().enumerate() {
        f += (c - b'0') as i32 * if k == 0 { 10 } else { 1 };
    }
    Some(w * 100 + f)
}

/// The properties that make an element a scroll container or say how it
/// scrolls: static facts, as `position` is (`Layout`): `overflow` and
/// `overscroll-behavior` with their longhands, and `scrollbar-width`.
fn scrolling_property(p: &[u8]) -> bool {
    let rest = match (
        p.strip_prefix(b"overflow"),
        p.strip_prefix(b"overscroll-behavior"),
    ) {
        (Some(r), _) | (_, Some(r)) => r,
        _ => return p == b"scrollbar-width" || p == b"scroll-snap-type",
    };
    matches!(as_word(rest), "" | "-x" | "-y" | "-inline" | "-block")
}

/// Write declaration `p: v` of a snap area's or container's
/// `scroll-snap-align`, `scroll-snap-stop`, `scroll-padding` or
/// `scroll-margin` (or a side of the last two) into `row` (`M_SNAP`);
/// false when the value is not one Prism takes. `scroll-snap-stop` changes
/// nothing: a scroll snaps to the nearest position past where it began
/// (`snap.rs`), so it never passes one. Percentages are refused.
fn snap_row(p: &[u8], v: &[u8], row: &mut Row) -> bool {
    let mut parts = v.split(|&c| c == b' ').filter(|t| !t.is_empty());
    if p == b"scroll-snap-stop" {
        return matches!(as_word(v), "normal" | "always");
    }
    let flag = match (as_word(p), as_word(v)) {
        ("overflow-anchor", "auto") => Some((SF_SET_ANCHOR, 0)),
        ("overflow-anchor", "none") => Some((SF_SET_ANCHOR, SF_NO_ANCHOR)),
        ("scroll-behavior", "auto") => Some((SF_SET_SMOOTH, 0)),
        ("scroll-behavior", "smooth") => Some((SF_SET_SMOOTH, SF_SMOOTH)),
        ("overflow-anchor" | "scroll-behavior", _) => return false,
        _ => None,
    };
    if let Some((set, on)) = flag {
        row.mask |= M_SNAP;
        let bit = set >> 1;
        row.st.snap_flags = row.st.snap_flags & !bit | set | on;
        return true;
    }
    if p == b"scroll-snap-align" {
        let one = |t: &[u8]| match as_word(t) {
            "none" => Some(SNAP_NONE),
            "start" => Some(SNAP_START),
            "end" => Some(SNAP_END),
            "center" => Some(SNAP_CENTER),
            _ => None,
        };
        // Block axis first (down), then inline (across); one is both.
        let (Some(Some(block)), inline) = (parts.next().map(one), parts.next().map(one)) else {
            return false;
        };
        let inline = match inline {
            None => block,
            Some(Some(i)) => i,
            Some(None) => return false,
        };
        if parts.next().is_some() {
            return false;
        }
        row.mask |= M_SNAP;
        row.st.snap_align = inline | block << 2;
        return true;
    }
    let pad = p.starts_with(b"scroll-padding");
    let len = |t: &[u8]| {
        if pad {
            if t == b"auto" {
                Some(0)
            } else {
                px_fx(t)
            }
        } else {
            len_fx(t)
        }
    };
    let mut vals = [0i32; 4];
    let set = if p == b"scroll-padding" || p == b"scroll-margin" {
        let mut n = 0;
        for t in parts {
            if n == 4 {
                return false;
            }
            let Some(x) = len(t) else {
                return false;
            };
            vals[n] = x;
            n += 1;
        }
        vals = match n {
            1 => [vals[0]; 4],
            2 => [vals[0], vals[1], vals[0], vals[1]],
            3 => [vals[0], vals[1], vals[2], vals[1]],
            4 => vals,
            _ => return false,
        };
        15
    } else {
        let side = side_of(p);
        let (Some(t), None) = (parts.next(), parts.next()) else {
            return false;
        };
        let Some(x) = len(t) else {
            return false;
        };
        vals[side] = x;
        1 << side
    };
    row.mask |= M_SNAP;
    let to = if pad {
        &mut row.st.snap_pad
    } else {
        &mut row.st.snap_margin
    };
    for (k, &x) in vals.iter().enumerate() {
        if set & (1 << k) != 0 {
            to.set |= 1 << k;
            (*fixed::at_mut(&mut to.v[..], k)) = x;
        }
    }
    true
}

/// Which scrolling property `p` is: 0 an `overflow`, 1 an
/// `overscroll-behavior`, 2 `scrollbar-width`.
fn scroll_kind(p: &[u8]) -> u8 {
    if p.starts_with(b"overflow") {
        0
    } else if p.starts_with(b"overscroll") {
        1
    } else if p == b"scroll-snap-type" {
        3
    } else {
        2
    }
}

/// One `overflow` value (CSS Overflow 3 §3.1).
fn overflow_value(v: &[u8]) -> Option<u8> {
    Some(match as_word(v) {
        "visible" => OV_VISIBLE,
        "hidden" => OV_HIDDEN,
        "clip" => OV_CLIP,
        "scroll" => OV_SCROLL,
        "auto" => OV_AUTO,
        _ => return None,
    })
}

/// Apply declaration `p: v` of a scrolling property (`scrolling_property`)
/// onto `ox`, `oy` and the `VP_*` bits `over`; false when the value is not
/// one. Writing modes are horizontal, so inline is x and block is y. A
/// shorthand takes one value for both axes or two, across then down.
/// `overscroll-behavior` `contain` and `none` both stop the chain (Prism
/// draws no overscroll effect for `contain` to keep).
fn scrolling(p: &[u8], v: &[u8], ox: &mut u8, oy: &mut u8, over: &mut u8) -> bool {
    let mut parts = v.split(|&c| c == b' ').filter(|t| !t.is_empty());
    let (Some(a), b) = (parts.next(), parts.next()) else {
        return false;
    };
    if parts.next().is_some() {
        return false;
    }
    if p == b"scrollbar-width" {
        match (as_word(a), b) {
            ("auto" | "thin", None) => *over &= !VP_NO_BAR,
            ("none", None) => *over |= VP_NO_BAR,
            _ => return false,
        }
        return true;
    }
    // `none | [x | y | block | inline | both] [mandatory | proximity]?`
    // (CSS Scroll Snap 1 §5.1): `proximity` when left out; horizontal
    // writing, so inline is x and block is y.
    if p == b"scroll-snap-type" {
        let axes = match as_word(a) {
            "none" if b.is_none() => 0,
            "x" | "inline" => VP_SNAP_X,
            "y" | "block" => VP_SNAP_Y,
            "both" => VP_SNAP_X | VP_SNAP_Y,
            _ => return false,
        };
        let prox = match b.map(as_word) {
            None | Some("proximity") => VP_SNAP_PROX,
            Some("mandatory") => 0,
            _ => return false,
        };
        *over &= !(VP_SNAP_X | VP_SNAP_Y | VP_SNAP_PROX);
        if axes != 0 {
            *over |= axes | prox;
        }
        return true;
    }
    let ov = p.starts_with(b"overflow");
    let rest = p.get(if ov { 8 } else { 19 }..).unwrap_or(b"");
    let (x, y) = match as_word(rest) {
        "" => (true, true),
        "-x" | "-inline" => (true, false),
        _ => (false, true),
    };
    let val = |t: &[u8]| {
        if ov {
            overflow_value(t)
        } else {
            match as_word(t) {
                "auto" => Some(0),
                "contain" | "none" => Some(1),
                _ => None,
            }
        }
    };
    let (Some(va), vb) = (val(a), b.map(val)) else {
        return false;
    };
    let vb = match vb {
        None => va,
        Some(Some(v)) if x && y => v,
        _ => return false,
    };
    if ov {
        if x {
            *ox = va;
        }
        if y {
            *oy = vb;
        }
    } else {
        for (on, w, bit) in [(x, va, VP_STOP_X), (y, vb, VP_STOP_Y)] {
            if on {
                *over = if w != 0 { *over | bit } else { *over & !bit };
            }
        }
    }
    true
}

/// A viewport-percentage length (CSS Values 4 §6.1.2): `vw`, `vh`,
/// `vmin`, `vmax`, `vi` and `vb` (horizontal writing: `vi` is `vw`, `vb`
/// `vh`), and their small (`s`), large (`l`) and dynamic (`d`) forms, which
/// are the same until a surface reports dynamic insets; resolved when the
/// image is instantiated for a surface (`instance.rs`). Its number has up
/// to two decimals.
fn viewport_len(v: &[u8]) -> Option<Sz> {
    let n = v.iter().rposition(|c| c.is_ascii_digit() || *c == b'.')? + 1;
    let (num, unit) = (v.get(..n)?, v.get(n..)?);
    let unit = match unit {
        [b's' | b'l' | b'd', b'v', ..] => fixed::at(unit, 1..),
        u => u,
    };
    let kind = match as_word(unit) {
        "vw" | "vi" => SZ_VW,
        "vh" | "vb" => SZ_VH,
        "vmin" => SZ_VMIN,
        "vmax" => SZ_VMAX,
        _ => return None,
    };
    let mut pc = [0u8; 16];
    let k = num.len().min(15);
    fixed::put(&mut pc, 0, fixed::at(num, ..k));
    pc[k] = b'%';
    pct(fixed::at(&pc, ..k + 1)).map(|h| Sz { kind, v: h })
}

/// A size: px, a percentage, a viewport-percentage length, or `auto`.
fn size_value(v: &[u8]) -> Option<Sz> {
    if v == b"auto" {
        return Some(Sz::AUTO);
    }
    if let Some(p) = pct(v) {
        return Some(Sz { kind: SZ_PCT, v: p });
    }
    if let Some(z) = viewport_len(v) {
        return Some(z);
    }
    px_fx(v).map(Sz::px)
}

/// A flex basis: a size, or `content`.
fn basis_value(v: &[u8]) -> Option<Sz> {
    if v == b"content" {
        return Some(Sz {
            kind: SZ_CONTENT,
            v: 0,
        });
    }
    size_value(v)
}

/// The `flex` shorthand onto `row`: `none`, `auto`, `initial`, or grow,
/// then shrink, then basis, as CSS reads them (a lone number's basis is 0).
fn flex_shorthand(v: &[u8], row: &mut Row) -> bool {
    let (grow, shrink, basis) = match as_word(v) {
        "none" => (0, 0, Sz::AUTO),
        "auto" => (1, 1, Sz::AUTO),
        "initial" => (0, 1, Sz::AUTO),
        _ => {
            let mut nums = [0i32; 2];
            let mut nn = 0;
            let mut basis = None;
            for t in v.split(|&c| c == b' ').filter(|t| !t.is_empty()) {
                match int(t) {
                    Some(n) if nn < 2 && basis.is_none() && (0..=0xFFFF).contains(&n) => {
                        nums[nn] = n;
                        nn += 1;
                    }
                    _ if basis.is_none() => match basis_value(t) {
                        Some(b) => basis = Some(b),
                        None => return false,
                    },
                    _ => return false,
                }
            }
            match nn {
                0 => (1, 1, basis.unwrap_or(Sz::px(0))),
                1 => (nums[0], 1, basis.unwrap_or(Sz::px(0))),
                _ => (nums[0], nums[1], basis.unwrap_or(Sz::px(0))),
            }
        }
    };
    row.flex |= FLEX_GROW | FLEX_SHRINK | FLEX_BASIS;
    row.grow = grow as u16;
    row.shrink = shrink as u16;
    row.basis = basis;
    true
}

/// One to four lengths, by side as CSS expands them; viewport-percentage
/// lengths too where `vp` (`edge_vp`).
pub(super) fn sides(v: &[u8], negative: bool, vp: bool) -> Option<[i32; 4]> {
    let mut vals = [0i32; 4];
    let mut n = 0;
    for t in v.split(|&c| c == b' ').filter(|t| !t.is_empty()) {
        if n == 4 {
            return None;
        }
        vals[n] = if negative && t == b"auto" {
            MARGIN_AUTO
        } else {
            match if negative { len_fx(t) } else { px_fx(t) } {
                Some(x) => x,
                None => edge_vp(t, negative, vp)?,
            }
        };
        n += 1;
    }
    match n {
        1 => Some([vals[0]; 4]),
        2 => Some([vals[0], vals[1], vals[0], vals[1]]),
        3 => Some([vals[0], vals[1], vals[2], vals[1]]),
        4 => Some(vals),
        _ => None,
    }
}

/// Whether a `color-scheme` value leaves the light scheme used (CSS Color
/// Adjust 1 §2): `normal`, or a list naming `light`, which a user who
/// prefers light (the reference browser as the oracle runs it) is given; its system
/// colours and `light-dark()` are then the light ones Prism resolves.
fn light_scheme(v: &[u8]) -> bool {
    v.eq_ignore_ascii_case(b"normal")
        || v.split(|&c| c == b' ')
            .any(|t| t.eq_ignore_ascii_case(b"light"))
}

/// Why a lowering that needs a box's margins or paddings in px refuses
/// one in viewport units (`El::st_vp`).
pub(super) const VP_STATIC: &[u8] =
    msg!(b"a margin or padding in viewport units, needed in px here: ");

/// A margin (`negative`) or padding side that is a viewport-percentage
/// length, as a row holds it (`vp_edge`), where `vp`.
fn edge_vp(t: &[u8], negative: bool, vp: bool) -> Option<i32> {
    let (neg, u) = match t.strip_prefix(b"-") {
        Some(r) if negative => (true, r),
        _ => (false, t),
    };
    let z = viewport_len(u).filter(|z| vp && z.v < VP_BIAS)?;
    Some(match (z.v, neg) {
        (0, _) => 0,
        (h, true) => vp_edge(z.kind, -h),
        (h, false) => vp_edge(z.kind, h),
    })
}

/// Static edges `e` (`El::st_pad` or `st_margin`, the sides `set` names
/// just set: bits 0-3 or 4-7) with each side that is a viewport-percentage
/// length as 1 px of its sign; returns `vp` with those sides' bits set and
/// the other sides `set` names cleared.
fn vp_sides(e: &mut [i32; 4], vp: u8, set: u8) -> u8 {
    let at = if set > 15 { 4 } else { 0 };
    let mut vp = vp & !set;
    for (k, v) in e.iter_mut().enumerate() {
        if is_vp_edge(*v) {
            vp |= 1 << (at + k);
            let neg = (v.wrapping_sub(VP_EDGE) as u32 & 0x3FF_FFFF) < VP_BIAS as u32;
            *v = if neg { -FX } else { FX };
        }
    }
    vp
}

/// The kind of property `p` is of those `html` may set that do not
/// inherit (bits: margins, padding, borders, backgrounds, its size and
/// box), else 0.
fn html_family(p: &[u8]) -> u8 {
    if p.starts_with(b"margin") {
        1
    } else if p.starts_with(b"padding") {
        2
    } else if p.starts_with(b"border") {
        4
    } else if p.starts_with(b"background") {
        8
    } else if matches!(as_word(p), "width" | "height" | "display" | "box-sizing")
        || scrolling_property(p)
    {
        16
    } else {
        0
    }
}

/// The side a `-top`, `-right`, `-bottom` or `-left` property names.
fn side_of(p: &[u8]) -> usize {
    if p.ends_with(b"top") {
        0
    } else if p.ends_with(b"right") {
        1
    } else if p.ends_with(b"bottom") {
        2
    } else {
        3
    }
}

/// HTML's formatting elements, which the parser reopens when another tag
/// closes them.
fn formatting(t: &[u8]) -> bool {
    words(b"a b big code em font i nobr s small strike strong tt u", t)
}

/// The inline elements Prism admits.
/// A media element: its name, source and `MF_*` flags.
#[derive(Clone, Copy)]
struct MediaEl {
    name: Span,
    src: Span,
    flags: u8,
    /// Its candidates: resources `first..first + sources`.
    first: u8,
    sources: u8,
}

/// A URL the document loads while it runs (`document::RESOURCE`).
#[derive(Clone, Copy, Default)]
struct Res {
    dest: u8,
    url: Span,
}

fn phrasing(t: &[u8]) -> bool {
    words(b"span picture a b strong i em u ins s strike del bdi bdo code tt kbd samp div section header nav main footer aside article", t)
}

/// Whether shorthand `short` sets longhand `long`.
fn covers(short: &[u8], long: &[u8]) -> bool {
    let family = |prefix: &[u8]| long.starts_with(prefix) && long.len() > prefix.len();
    match as_word(short) {
        "margin" => family(b"margin-"),
        "padding" => family(b"padding-"),
        "scroll-margin" => family(b"scroll-margin-"),
        "scroll-padding" => family(b"scroll-padding-"),
        "background" => matches!(as_word(long), "background-color" | "background-image"),
        "text-decoration" => long.starts_with(b"text-decoration-"),
        "list-style" => long == b"list-style-type",
        "font" => matches!(
            as_word(long),
            "font-size" | "font-weight" | "font-family" | "font-style" | "line-height"
        ),
        // Not a table's `border-spacing` or `border-collapse`.
        "border" => {
            family(b"border-")
                && !long.ends_with(b"radius")
                && !matches!(as_word(long), "border-spacing" | "border-collapse")
        }
        "border-width" | "border-color" | "border-style" => {
            let kind = fixed::at(short, 6..);
            family(b"border-") && long.ends_with(kind)
        }
        "border-top" | "border-right" | "border-bottom" | "border-left" => {
            long.starts_with(short) && !long.ends_with(b"radius")
        }
        _ => false,
    }
}

/// `text-align` resolved to a side (`TA_START` left, `TA_END` right) for
/// text of `direction` `rtl` or not, which `TA_RTL` carries.
fn text_align(v: &[u8], rtl: bool) -> Option<u8> {
    let t = match as_word(v) {
        "left" => TA_START,
        "right" => TA_END,
        "start" if rtl => TA_END,
        "end" if rtl => TA_START,
        "start" => TA_START,
        "end" => TA_END,
        "justify" => TA_JUSTIFY,
        "center" => TA_CENTER,
        _ => return None,
    };
    Some(if rtl { t | TA_RTL } else { t })
}

/// Row `row` sets `text-align-last` to `t` (`text_align_last`); with
/// no `text-align` of its own it keeps the side (`TA_KEEP`).
fn last_row(row: &mut Row, t: u8) {
    if row.text & TX_ALIGN == 0 {
        row.text |= TX_ALIGN;
        row.text_align = TA_KEEP;
    }
    row.mask |= M_TEXT;
    row.text |= TX_LAST;
    row.text_align = row.text_align & !TAL_MASK | t;
}

/// `text-align-last` as its bits of `Style::text_align` (`TAL_SHIFT`):
/// 0 for `auto`, else one more than its side (`text_align`).
fn text_align_last(v: &[u8], rtl: bool) -> Option<u8> {
    if matches!(as_word(v), "auto") {
        return Some(0);
    }
    Some(((text_align(v, rtl)? & 3) + 1) << TAL_SHIFT)
}

/// A row's `white-space` byte (`WS_*`) for property `p`, as the reference browser
/// parses it (CSS Text 4 §3): `white-space` is a legacy keyword or
/// `<white-space-collapse> || <text-wrap-mode>`, the other longhand
/// initial; `white-space-collapse`, `text-wrap-mode` and `text-wrap`
/// (`<text-wrap-mode> || <text-wrap-style>`, the style checked apart:
/// `wrap_style`) set their longhand and keep the other. `None` when `p` is
/// none of these or the value is not one.
fn white_space(p: &[u8], v: &[u8]) -> Option<u8> {
    let legacy = match as_word(v) {
        "pre" => Some(WS_PRE),
        "pre-wrap" => Some(WS_PRE_WRAP),
        "pre-line" => Some(WS_PRE_LINE),
        "normal" => Some(WS_NORMAL),
        _ => None,
    };
    if p == b"white-space" && legacy.is_some() {
        return legacy;
    }
    let (mut c, mut w) = (None, None);
    for t in v.split(|&b| is_space(b)).filter(|t| !t.is_empty()) {
        let (slot, val) = match as_word(t) {
            "collapse" => (&mut c, WS_NORMAL),
            "preserve" => (&mut c, WS_PRE_WRAP),
            "preserve-breaks" => (&mut c, WS_PRE_LINE),
            "preserve-spaces" => (&mut c, WS_PRESERVE_SPACES),
            "break-spaces" => (&mut c, WS_BREAK_SPACES),
            "wrap" => (&mut w, WS_NORMAL),
            "nowrap" => (&mut w, WS_NOWRAP),
            _ if p == b"text-wrap" && wrap_style(t).is_some() => continue,
            _ => return None,
        };
        if slot.replace(val).is_some() {
            return None;
        }
    }
    match as_word(p) {
        "white-space" if c.is_some() || w.is_some() => Some(c.unwrap_or(0) | w.unwrap_or(0)),
        "white-space-collapse" if w.is_none() => Some(c? | WS_KEEP_WRAP),
        "text-wrap-mode" if c.is_none() => Some(w? | WS_KEEP_COLLAPSE),
        "text-wrap" if c.is_none() => Some(w.unwrap_or(0) | WS_KEEP_COLLAPSE),
        _ => None,
    }
}

/// A row's line breaking values and which it sets (`LB_*`) for property
/// `p` and value `v`; `inherit` and `unset` set none (each property
/// inherits). `None` when `p` is none of them or `v` is not one Prism lays
/// out. `line-break: auto` is `strict`, as the reference browser breaks it.
fn line_break(p: &[u8], v: &[u8]) -> Option<(u8, u8)> {
    let set = match as_word(p) {
        "word-break" => LB_WORD,
        "overflow-wrap" | "word-wrap" => LB_WRAP,
        "line-break" => LB_LINE,
        "hyphens" => LB_NO_HYPHENS,
        _ => return None,
    };
    if matches!(as_word(v), "inherit" | "unset") {
        return Some((0, 0));
    }
    // Each keyword (`LB_NAMES`): the properties it is a value of, and its
    // values there.
    const KEYS: [(u8, u8); 11] = [
        (0xFF, 0),
        (LB_WORD | LB_WRAP | LB_LINE, LB_LINE_NORMAL),
        (LB_WORD, LB_BREAK_ALL),
        (LB_WORD, LB_KEEP_ALL),
        (LB_WORD | LB_WRAP, LB_WORD | LB_WRAP_BREAK_WORD),
        (LB_WRAP | LB_LINE, LB_WRAP_ANYWHERE | LB_LINE),
        (LB_LINE, 0),
        (LB_LINE, 0),
        (LB_LINE, LB_LINE_LOOSE),
        (LB_NO_HYPHENS, 0),
        (LB_NO_HYPHENS, LB_NO_HYPHENS),
    ];
    for (i, &(of, val)) in KEYS.iter().enumerate() {
        if of & set != 0 && LB_NAMES.get(i) == v {
            return Some((val & set, set));
        }
    }
    None
}

fluxor_rt::name_table!(
    LB_NAMES = [
        b"initial",
        b"normal",
        b"break-all",
        b"keep-all",
        b"break-word",
        b"anywhere",
        b"auto",
        b"strict",
        b"loose",
        b"manual",
        b"none"
    ]
);

/// Row `row` sets line breaking values `v`, those `set` names.
fn lb_row(row: &mut Row, v: u8, set: u8) {
    row.line_break = row.line_break & !set | v;
    row.line_break_set |= set;
    row.text |= TX_BREAK;
    row.mask |= M_TEXT;
}

/// Whether `white-space` byte `w` keeps blank text (holding a newline
/// when `nl`) as lines, as the reference browser does in standards mode: spaces kept,
/// or newlines kept and one there.
fn kept_blank(w: u8, nl: bool) -> bool {
    match w & WS_COLLAPSE {
        WS_PRE_WRAP | WS_BREAK_SPACES | WS_PRESERVE_SPACES => true,
        WS_PRE_LINE => nl,
        _ => false,
    }
}

/// Whether `p` is `white-space`, a longhand, or `text-wrap`.
fn ws_property(p: &[u8]) -> bool {
    matches!(
        as_word(p),
        "white-space" | "white-space-collapse" | "text-wrap-mode" | "text-wrap"
    )
}

/// Row `row` sets `white-space` byte `w` too: a longhand after the other
/// in one rule sets both.
fn ws_row(row: &mut Row, w: u8) {
    let keep = WS_KEEP_COLLAPSE | WS_KEEP_WRAP;
    let old = if row.text & TX_WHITE_SPACE != 0 {
        row.white_space
    } else {
        keep
    };
    row.white_space = ws_onto(old, w) | (old & w & keep);
    row.text |= TX_WHITE_SPACE;
    row.mask |= M_TEXT;
}

/// A `text-wrap-style` keyword the reference browser parses: whether Prism lays it out
/// (`auto`, and `stable`, which differs only while text is edited; not
/// `balance`).
fn wrap_style(t: &[u8]) -> Option<bool> {
    match as_word(t) {
        "auto" | "stable" => Some(true),
        "balance" => Some(false),
        _ => None,
    }
}

// `VideoDraw` operations by name, in bit order (`video_draw::OP_*`), as a
// consumer's `ops` facts name them: offsets, not pointers.
fluxor_rt::name_table!(
    OP_NAMES = [
        b"fill_rect",
        b"fill_rrect",
        b"border",
        b"pixmap",
        b"glyphs",
        b"clip_rect",
        b"clip_rrect",
        b"translate",
        b"surface",
        b"res_ref",
        b"fill_path",
        b"stroke_path",
        b"current_color"
    ]
);

/// The `OP_*` bit an operation's name is.
fn op_bit(name: &[u8]) -> Option<u64> {
    (0..vd::OP_COUNT as usize)
        .find(|&i| OP_NAMES.get(i) == name)
        .map(|i| 1u64 << i)
}

/// A comment `blank_comments` cannot take out.
const JOINS: &[u8] =
    msg!(b"a comment between two tokens that would join without it: put white space beside it");

/// Whether a character ending a token and one starting the next, with
/// nothing between, read as one token or as another (CSS Syntax §4.3).
fn joins(l: u8, r: u8) -> bool {
    (name_char(l, b'\\')
        && (name_char(r, b'\\') || r == b'(' || r == b'%' || (l.is_ascii_digit() && r == b'.')))
        || (matches!(l, b'#' | b'@' | b'.' | b'+') && name_char(r, b'\\'))
        || (matches!(l, b'$' | b'*' | b'^' | b'|' | b'~') && r == b'=')
        || (l == b'|' && r == b'|')
        || (l == b'<' && r == b'!')
        || (l == b'!' && r == b'-')
        || (l == b'-' && r == b'>')
        || (l == b'/' && r == b'*')
}

/// A name character (CSS Syntax §4.2), or `also`.
fn name_char(c: u8, also: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'-' || c == b'_' || c >= 0x80 || (also != 0 && c == also)
}

/// The icon drawn where an image cannot be read, 16 x 16: Prism's own (a
/// picture frame), not the reference browser's, which is MPL-2.0 (D35
/// amended, register #134). `0` clear, `1` #b1b1b1, `2` #ffffff, `3`
/// #e5e5e5, every pixel opaque or clear.
const BROKEN_IMAGE: [[u8; 16]; 16] = [
    *b"0000000000000000",
    *b"0000000000000000",
    *b"0111111011111110",
    *b"0122222022222210",
    *b"0122222202222210",
    *b"0122222202332210",
    *b"0122222022332210",
    *b"0122222022222210",
    *b"0123322202222210",
    *b"0123333202222210",
    *b"0123333033333310",
    *b"0123333033333310",
    *b"0123333303333310",
    *b"0111111101111110",
    *b"0000000000000000",
    *b"0000000000000000",
];

/// `v` (fx) as a decimal of CSS px, exact (FX is 64: six places at most).
fn fx_dec(v: i32) -> Dec {
    let mut d = Dec { b: [0; 20], n: 0 };
    if v < 0 {
        d.push(b'-');
    }
    let v = v.unsigned_abs();
    let (int, mut frac) = (v / FX as u32, v % FX as u32);
    let mut digits = [0u8; 10];
    let mut k = 0;
    let mut i = int;
    loop {
        (*fixed::at_mut(&mut digits[..], k)) = b'0' + (i % 10) as u8;
        k += 1;
        i /= 10;
        if i == 0 {
            break;
        }
    }
    while k > 0 {
        k -= 1;
        d.push(digits[k]);
    }
    if frac > 0 {
        d.push(b'.');
        while frac > 0 {
            frac *= 10;
            d.push(b'0' + (frac / FX as u32) as u8);
            frac %= FX as u32;
        }
    }
    d
}

/// A short decimal (`fx_dec`).
struct Dec {
    b: [u8; 20],
    n: usize,
}

impl Dec {
    fn push(&mut self, c: u8) {
        if let Some(o) = self.b.get_mut(self.n) {
            *o = c;
            self.n += 1;
        }
    }

    fn as_bytes(&self) -> &[u8] {
        fixed::at(&self.b, ..self.n)
    }
}
