//! Document images.
//!
//! A document image is what `prism_compile` makes of an application's HTML
//! and CSS: a flat little-endian blob read in place, with nothing to parse
//! at run time. `build` instantiates it with a model into a layout `Tree`,
//! once per commit or surface change. The cascade, selector matching and
//! inheritance ran in the compiler; here a node applies its style rows in
//! order, each under a condition, and takes its bindings from the model.
//!
//! # Layout
//!
//! ```text
//! header    HEADER bytes, below
//! nodes     node_count x NODE bytes, in pre-order: a parent before its
//!           children, and `end` one past a node's last descendant
//! row list  row_count x u16: each node's rows, a run of this list, as
//!           offsets into the rows
//! rows      style deltas, applied in order; shared between nodes, and as
//!           long as the fields they set (`Style`)
//! exprs     expression bytecode, addressed by byte offset; shared
//! strings   UTF-8 literal text, addressed by offset and length
//! fonts     the glyph packs the image was compiled against and the fonts
//!           its elements use (below)
//! pictures  the SVGs the compiler drew, at each device scale (below)
//! vectors   the pictures as paths (below)
//! media     the media elements and the resources it loads (below)
//! ```
//!
//! Header: magic `PDIB`; the clear colour, focus ring colour and focus ring
//! width (fx); node and row counts; each section's offset and length; the
//! admission facts, the capabilities the document needs and what it needs
//! of each capacity given each template's `data-max` (`H_CAPACITIES`); the
//! tier profile it was compiled for (`profile.rs`); and the device pixel
//! ratios it was compiled for.
//!
//! Fonts: `[faces u8][fonts u8][0 u16]`, then each face's pack
//! digest (the SHA-256 of the font file it was baked from, 32 bytes; a
//! session's `fonts` param names the packs in this order), then each font
//! (`FONT` bytes): its size in fx (u32), the faces it falls back through in
//! `font-family` order (`FONT_FACES` u8s, `NO_FACE` past the last), its
//! `FF_*` flags (u8), its feature settings' count (u8), two zero bytes,
//! then `FONT_SETTINGS` settings of `[tag u32][value u32]`
//! (`font-feature-settings`, in order), then `FONT_LANGS` OpenType
//! language system tags (u32, 0 past the last: the systems its `lang`
//! maps to, in the order HarfBuzz tries them). A text style row names a font by
//! its index (`TX_FONT`).
//!
//! Pictures: `[pictures u16][variants u16]`, then
//! each picture's CSS size in fx (`PIC` bytes: width, height, u32 each),
//! then each variant (`VARIANT` bytes): the picture it draws (u16), its
//! device pixel ratio in eighths (u8, 8 is 1x), a zero byte, its size in device pixels (u16 each) and
//! where its pixels start (u32, from the section's start). A variant's
//! pixels are `h` row offsets (u32, from the section's start), then each
//! row as runs whose counts add up to `w`, in premultiplied sRGB:
//! `[0nnnnnnn][r g b a]` is n + 1 pixels of that colour, and
//! `[1nnnnnnn][a]` n + 1 pixels of the last such run's colour at alpha
//! `a` (`run_colour`): the antialiased edge of a shape costs two bytes a
//! run. A `K_IMAGE` node whose `N_SOURCE` is `IMG_PICTURE`
//! shows picture `N_IMAGE`; one whose `N_SOURCE` is `IMG_RASTER` (a PNG,
//! JPEG, GIF or WebP `<img src>`) is sized as picture `N_IMAGE`, an
//! empty one of the image's natural size, and shows resource `N_NAT_W`
//! once the session has had it decoded.
//!
//! Media and resources:
//! `[elements u8][resources u8][0 u8; 2]`, then each media element (`MEDIA`
//! bytes), in document order: its `MF_*` flags (u8), its first source (u8:
//! the index of its first candidate among the resources), how many
//! candidates it has (u8: one for `src`, else its `<source>` children in
//! order, which the session tries in turn as HTML's resource selection
//! does), a zero byte (the image names no codec; what plays is learnt
//! in-band), its name (`data-media`: offset u32 and length u16 in the
//! strings), its first candidate's URL (likewise), then four zero bytes.
//! An element's index is how the session's `media` requests and `media.*`
//! commands name it; a `<video>` is also the `K_IMAGE` that shows its
//! frames (the image `video`).
//!
//! Then each resource (`RESOURCE` bytes): a URL the document names that is
//! loaded while it runs, its static need. Its
//! destination (u8, `resource::dest`), its scheme (u8, `resource::scheme`),
//! the capability it needs (`NEED_*`), its flags (`RS_LAZY`), the URL as written
//! (offset u32 and length u16 in the strings), and the URL resolved against
//! the document's own at build time (likewise; empty when the document's
//! path was not absolute, so the URL could not be resolved). The media
//! elements' candidates come first, in element order: a candidate's index
//! is its place in the graph's list of sources (`prism_media`'s `sources`).
//! A session refuses an image whose needs its grants do not reach, naming
//! the capability. An image with neither media nor resources has no
//! section.
//!
//! Colours are four bytes, r g b a. Every index that may be absent is
//! `NO` (0xFFFF).
//!
//! Self-contained: the compiler mounts this file to write images, so the
//! writer and reader share one definition. Instantiating an image with a
//! model is `instance.rs`.

#[allow(
    clippy::duplicate_mod,
    reason = "fixed.rs is generic types only; document.rs mounts its own copy so the compiler can mount this file alone"
)]
#[path = "fixed.rs"]
pub mod fixed;
use fixed::Slice;

/// The format and, in its last character, the version: a reader takes only
/// its own (`Doc::parse`).
pub const MAGIC: [u8; 4] = *b"PDIB";
pub const NO: u16 = 0xFFFF;

// --- Header ----------------------------------------------------------------

pub const HEADER: usize = H_CAPACITIES + 4 * CAPACITIES;
pub const H_CLEAR: usize = 4;
pub const H_FOCUS: usize = 8;
pub const H_FOCUS_WIDTH: usize = 12;
pub const H_NODE_COUNT: usize = 16;
pub const H_ROW_COUNT: usize = 18;
pub const H_NODES: usize = 20;
pub const H_ROWS: usize = 24;
pub const H_EXPRS: usize = 28;
pub const H_EXPRS_LEN: usize = 32;
pub const H_STRINGS: usize = 36;
pub const H_STRINGS_LEN: usize = 40;
/// The capabilities the document needs (u32, `profile::CAP_*`).
pub const H_NEEDS: usize = 44;
/// The capacities the record below gives a floor for, not a bound (u32, bit
/// `k` for entry `k`): how many items of a windowed list are instantiated,
/// and how many dashes, dots or waves a line is drawn as, the surface
/// decides; and an image store smaller than a document's images keeps the
/// last ones sent. A frame that needs more than its session holds is
/// reported as it is composed.
pub const H_OPEN: usize = 48;
pub const H_ROW_LIST: usize = 52;
pub const H_ROWS_LEN: usize = 56;
pub const H_FONTS: usize = 60;
pub const H_FONTS_LEN: usize = 64;
/// The tier profile's id (u8). A session admits the image by it, the needs
/// and the capacities (`profile::admit`).
pub const H_PROFILE: usize = 68;
/// What the viewport (the root scroller, CSS Overflow 3 §3.3) takes from
/// the root's or `body`'s `overflow`, `overscroll-behavior` and
/// `scrollbar-width`: 0 is CSS's initial `visible`, which the viewport
/// takes as `auto` (scrollable on both axes, chaining, a scrollbar while it
/// scrolls).
pub const H_VIEWPORT: usize = 70;
/// An axis the user cannot scroll (`hidden` or `clip`).
pub const VP_NO_X: u8 = 1;
pub const VP_NO_Y: u8 = 2;
/// `overscroll-behavior` `contain` or `none` on an axis: nothing chains
/// past it (the viewport ends every chain; the bit is kept for reports).
pub const VP_STOP_X: u8 = 4;
pub const VP_STOP_Y: u8 = 8;
/// `scrollbar-width: none`: no scrollbar drawn.
pub const VP_NO_BAR: u8 = 16;
/// `scroll-snap-type` (CSS Scroll Snap 1 §5.1): the axes it snaps, and
/// `proximity` (else `mandatory`).
pub const VP_SNAP_X: u8 = 32;
pub const VP_SNAP_Y: u8 = 64;
pub const VP_SNAP_PROX: u8 = 128;
/// The scroll offsets a session keeps, the viewport's among them (layout's
/// `MAX_SCROLLS`): the compiler refuses more scroll containers.
pub const SCROLLS: usize = 8;
pub const H_PICTURES: usize = 72;
pub const H_PICTURES_LEN: usize = 76;
/// The device pixel ratios the image was compiled for, in eighths (u8
/// each, 0 past the last): its glyph strikes and pictures serve these, and
/// a session draws at the nearest of them (`nearest_scale`).
pub const H_SCALES: usize = 80;
pub const MAX_SCALES: usize = 8;
/// The vectors section: pictures as paths (below).
pub const H_VECTORS: usize = 88;
pub const H_VECTORS_LEN: usize = 92;
/// The media section (below).
pub const H_MEDIA: usize = 96;
pub const H_MEDIA_LEN: usize = 100;
/// `html`'s margins with its padding and border (i32 fx each; top, right,
/// bottom, left; below, padding and border alone: its margin there moves
/// nothing): they hold the root (`body`) in from the viewport and never
/// collapse (CSS 2.2 §8.3.1).
pub const H_ROOT_MARGIN: usize = 104;
/// A paged document's pages (CSS Paged Media 3; `prism_compile/pages.rs`),
/// for a consumer that lays out pages (never a session): the unnamed
/// page's box and its margins (i32 fx each: width, height, top, right,
/// bottom, left), the page count (u16; 0 for a document not compiled
/// paged), then where the pages section is (u32; `H_PAGES`).
pub const H_PAGE: usize = 120;
pub const H_PAGE_COUNT: usize = 144;
/// The pages section: for each part of the pages (the pages from one
/// forced break or page name change to the next; `H_PAGE_COUNT` of them),
/// its first node (u16, ascending; 0 for the first part; a repeat is a
/// blank page) and its pages' box (u16, an index into the boxes); then
/// the document's first page's box (u16) and the box count (u16); then
/// the boxes, each as `H_PAGE`'s (the sheet a page is printed on, its
/// margins reaching the sheet's edges: `Doc::page_box`); then the
/// monolithic boxes' count (u16) and nodes (u16 each; `Doc::page_mono`).
/// A part holds the nodes from its first node to the next part's, and
/// the boxes broken across it (`layout::Tree::on_page`).
pub const H_PAGES: usize = 148;
pub const MAX_PAGES: usize = 32;
/// What the document needs of each capacity, at its templates' `data-max`
/// bounds: one record, a u32 each, in the order of `profile::C_*`.
pub const H_CAPACITIES: usize = 152;
pub const CAPACITIES: usize = 21;
/// The most monolithic boxes (`contain: size`) a paged document holds.
pub const MAX_MONO: usize = 8;

// --- Media -----------------------------------------------------------------

pub const MEDIA: usize = 20;
/// The most media elements an image holds (a profile holds fewer:
/// `Profile::max_media`).
pub const MAX_MEDIA: usize = 4;
pub const MF_AUTOPLAY: u8 = 1;
pub const MF_LOOP: u8 = 2;
pub const MF_MUTED: u8 = 4;
/// A `<video>`: its frames are the image `video`.
pub const MF_VIDEO: u8 = 8;
/// Its candidates are `<source>` children, not `src`: when none plays the
/// element has no source (`NETWORK_NO_SOURCE`), but no error.
pub const MF_CHILDREN: u8 = 16;

pub const RESOURCE: usize = 16;
/// The most resources an image names.
pub const MAX_RESOURCES: usize = 16;
/// What a resource needs granted: nothing (`data:`, or a scheme no
/// loader fetches, which fails as a network error does), reading files
/// (`wasi:filesystem/types`), or the network (`wasi:http/outgoing-handler`).
pub const NEED_NONE: u8 = 0;
pub const NEED_FILES: u8 = 1;
pub const NEED_HTTP: u8 = 2;
/// A resource's flag: only `<img loading=lazy>` shows it, so a session
/// decodes it once its box comes within 600 px of the viewport.
pub const RS_LAZY: u8 = 1;

/// One media element of an image.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Media<'a> {
    pub flags: u8,
    /// Its candidates: resources `first..first + sources`.
    pub first: u8,
    pub sources: u8,
    pub name: &'a [u8],
    pub src: &'a [u8],
}

/// One resource of an image: a URL it loads while it runs.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Resource<'a> {
    pub dest: u8,
    pub scheme: u8,
    pub need: u8,
    pub url: &'a [u8],
    pub resolved: &'a [u8],
}

// --- Pictures --------------------------------------------------------------

pub const PIC: usize = 8;
pub const VARIANT: usize = 12;

// --- Fonts -----------------------------------------------------------------

pub const MAX_FACES: usize = 8;
pub const MAX_FONTS: usize = 32;
pub const FONT_FACES: usize = 4;
pub const FONT_SETTINGS: usize = 8;
pub const FONT: usize = 12 + FONT_SETTINGS * 8 + 4 * FONT_LANGS;
/// The OpenType language systems a font's text is shaped with
/// (`shape::Features::lang`).
pub const FONT_LANGS: usize = 3;
pub const NO_FACE: u8 = 0xFF;
/// Font flags: `font-kerning: none`; the `font-variant-ligatures` groups
/// turned off (common: `liga` and `clig`; contextual: `calt`) and on
/// (discretionary: `dlig`; historical: `hlig`).
pub const FF_NO_KERNING: u8 = 1;
pub const FF_NO_COMMON_LIGATURES: u8 = 2;
pub const FF_NO_CONTEXTUAL: u8 = 4;
pub const FF_DISCRETIONARY: u8 = 8;
pub const FF_HISTORICAL: u8 = 16;
/// `Font::bold`: its synthetic bold faces are drawn from their emboldened
/// packs, each the face after its own (`fonts.rs` `emboldened`).
pub const BOLD_PACKS: u8 = 0x80;

/// One font an element uses: a size, the faces it falls back through, and
/// the OpenType features it is shaped with.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Font {
    pub size: i32,
    pub faces: [u8; FONT_FACES],
    pub flags: u8,
    pub settings: [(u32, u32); FONT_SETTINGS],
    pub nsettings: u8,
    /// The faces drawn synthetic bold (CSS Fonts 4 §5.5, `font-synthesis`):
    /// bit `k` for `faces[k]`, a face lighter than 600 asked for 600 or
    /// more (`inline.rs` widens and strikes it); with `BOLD_PACKS`, each is
    /// drawn from the emboldened pack after it instead of struck.
    pub bold: u8,
    /// The language systems its text is shaped with, by its `lang`
    /// (0 past the last; none for the default system).
    pub lang: [u32; FONT_LANGS],
}

pub const FONT0: Font = Font {
    size: 16 * 64,
    faces: [NO_FACE; FONT_FACES],
    flags: 0,
    settings: [(0, 0); FONT_SETTINGS],
    nsettings: 0,
    bold: 0,
    lang: [0; FONT_LANGS],
};

impl Font {
    pub fn write(&self, out: &mut [u8; FONT]) {
        out.fill(0);
        out[0..4].copy_from_slice(&(self.size as u32).to_le_bytes());
        out[4..8].copy_from_slice(&self.faces);
        out[8] = self.flags;
        out[9] = self.nsettings;
        out[10] = self.bold;
        for (k, &(t, v)) in self.settings.iter().enumerate() {
            out[12 + k * 8..16 + k * 8].copy_from_slice(&t.to_le_bytes());
            out[16 + k * 8..20 + k * 8].copy_from_slice(&v.to_le_bytes());
        }
        for (k, &l) in self.lang.iter().enumerate() {
            let at = 12 + FONT_SETTINGS * 8 + k * 4;
            out[at..at + 4].copy_from_slice(&l.to_le_bytes());
        }
    }

    pub fn read(b: &[u8]) -> Option<Font> {
        let b: &[u8; FONT] = b.first_chunk()?;
        let u = |at: usize| match b.get(at..).and_then(|w| w.first_chunk()) {
            Some(w) => u32::from_le_bytes(*w),
            None => fixed::out_of_range(),
        };
        let mut f = Font {
            size: u(0) as i32,
            faces: [b[4], b[5], b[6], b[7]],
            flags: b[8],
            settings: [(0, 0); FONT_SETTINGS],
            nsettings: b[9].min(FONT_SETTINGS as u8),
            bold: b[10],
            lang: [0; FONT_LANGS],
        };
        for k in 0..f.nsettings as usize {
            f.settings[k] = (u(12 + k * 8), u(16 + k * 8));
        }
        for (k, l) in f.lang.iter_mut().enumerate() {
            *l = u(12 + FONT_SETTINGS * 8 + k * 4);
        }
        Some(f)
    }
}

// --- Nodes -----------------------------------------------------------------

pub const NODE: usize = 40;
/// Node kinds: the layout kinds, in `layout::Kind` order, then a template.
pub const K_COLUMN: u8 = 0;
pub const K_ROW: u8 = 1;
pub const K_GRID: u8 = 2;
pub const K_STACK: u8 = 3;
pub const K_TEXT: u8 = 4;
pub const K_BOX: u8 = 5;
pub const K_IMAGE: u8 = 6;
/// `<template data-each>`: its children are instantiated once per item of
/// the list `list`, at most `max` times, into the template's parent.
pub const K_EACH: u8 = 7;
/// Inline content in a `K_TEXT` block: an inline element, a run of text,
/// or a line break.
pub const K_RUN: u8 = 8;
/// A block container (CSS 2.1 §9.4.1): block-level children stacked down
/// its content box, filling its width, their vertical margins collapsing
/// (§8.3.1).
pub const K_BLOCK: u8 = 9;
/// A table, its row groups and rows (CSS 2.1 §17): a row's children are
/// its cells, each of its own kind.
pub const K_TABLE: u8 = 10;
pub const K_TGROUP: u8 = 11;
pub const K_TROW: u8 = 12;

pub const N_KIND: usize = 0;
pub const N_FLAGS: usize = 1;
pub const N_ROW_COUNT: usize = 2;
pub const N_TEXT_KIND: usize = 3;
pub const N_END: usize = 4;
/// The node's first entry in the row list.
pub const N_FIRST_ROW: usize = 6;
/// Expression: instantiate only while it is non-zero (`data-show`).
pub const N_SHOW: usize = 8;
/// Expression: `autofocus` while it is non-zero.
pub const N_AUTOFOCUS: usize = 10;
/// Expression: the command's argument (`data-arg`).
pub const N_ARG: usize = 12;
pub const N_TEXT_LEN: usize = 14;
pub const N_TEXT: usize = 16;
pub const N_VERB: usize = 20;
/// On a `K_IMAGE`: where its pixels come from (`IMG_*`).
pub const N_SOURCE: usize = 3;
/// An application image: `N_IMAGE` is its key.
pub const IMG_APP: u8 = 0;
/// A picture the compiler drew (an SVG): `N_IMAGE` is its index.
pub const IMG_PICTURE: u8 = 1;
/// A raster image the session has decoded while it runs: laid out
/// as picture `N_IMAGE` (an empty one of the image's natural size), its
/// pixels resource `N_NAT_W` (`dest` image), decoded over `exchange`.
pub const IMG_RASTER: u8 = 2;
/// An image's key or picture, or a template's list.
pub const N_IMAGE: usize = 24;
pub const N_LIST: usize = 24;
/// Model ints giving an image's natural size, for `object-fit: contain`.
pub const N_NAT_W: usize = 28;
pub const N_NAT_H: usize = 32;
pub const N_MAX: usize = 36;
/// On a `K_RUN`: the edges that are not its own (`CUT_*`): a part of an
/// inline element split around a block (CSS 2.1 §9.2.1.1).
pub const N_CUT: usize = 36;
pub const CUT_START: u8 = 1;
pub const CUT_END: u8 = 2;
/// On a `K_TEXT` of static text: how many of its `N_TEXT_LEN` bytes, after
/// its text, are the bidi embedding levels (UAX #9) the compiler resolved
/// for it (u16; 0 for none): a paragraph with right-to-left text or
/// `direction: rtl`, or whose inline elements embed or isolate (its
/// levels its only text, then). A byte an item of its stream
/// (`inline.rs`), as the session collapses its white space: the level,
/// `LEVEL_NONE` where rule X9 removes the character, `LEVEL_APART` added
/// where shaping breaks before it (a control an inline element stands for
/// lies between), the last with `LEVELS_END` set.
pub const N_LEVELS: usize = 36;
pub const LEVEL_NONE: u8 = 0x7F;
pub const LEVEL_APART: u8 = 0x40;
pub const LEVELS_END: u8 = 0x80;
/// What the element is to assistive technology (`R_*`): its heading level,
/// a paragraph, a list or one of its items; 0 for none.
pub const N_ROLE: usize = 38;
pub const R_NONE: u8 = 0;
/// Headings: `R_H1 + level - 1` for `h1` to `h3`.
pub const R_H1: u8 = 1;
pub const R_H3: u8 = 3;
pub const R_P: u8 = 4;
pub const R_LIST: u8 = 5;
pub const R_ITEM: u8 = 6;
/// The positioning schemes `F_RELATIVE` and `F_ABSOLUTE` do not name
/// (`NP_*`, u8): CSS Positioned Layout 3's `fixed` (out of the flow, against
/// the viewport) and `sticky` (in the flow, kept inside its scrollport by
/// its offsets at paint time).
pub const N_POSITION: usize = 39;
pub const NP_FIXED: u8 = 1;
pub const NP_STICKY: u8 = 2;
/// With `F_ABSOLUTE` (not fixed): an inline-level box (`display: inline`
/// and the like before it was blockified), whose static position in a
/// block's flow is that of an empty line there (CSS 2.2 §10.3.7: beside
/// floats, by `text-align`), as the reference browser places it.
pub const NP_INLINE: u8 = 4;

/// The command a text field (`<input data-text="key">`) carries: `EDIT`
/// mixed with the model text key it edits, so each field is a target of its
/// own and the session knows it for a field without the key's name.
pub const EDIT: u32 = 0x7E57_ED17;
pub const fn edit_verb(key: u32) -> u32 {
    EDIT ^ key
}

/// The command a link (`<a href>`) carries: its argument is its own node's
/// index, whose `N_HREF` (u32, an offset in the strings) and `N_HREF_LEN`
/// (u16) are its `href` as written. A session sends it on `commands` as
/// this verb with the URL as its payload (`MAX_HREF` bytes at most), for
/// the host to follow. (FNV-1a of `link.follow`, as `model::key`.)
pub const LINK: u32 = fnv(b"link.follow");
pub const N_HREF: usize = 24;
pub const N_HREF_LEN: usize = 28;
pub const MAX_HREF: usize = 160;

/// The command has an argument.
pub const F_HAS_ARG: u8 = 1;
/// A held key: press sends the verb, release `interact::RELEASE`.
pub const F_HOLD: u8 = 2;
/// The image key is per item: `image ^ index * 0x9E3779B9 | 1`.
pub const F_INDEXED_IMAGE: u8 = 4;
/// On a template (`K_EACH`): its items are uniform and fill a scroll
/// container alone, so only the ones in view are instantiated (`Window`).
pub const F_WINDOWED: u8 = 8;
/// `position: relative`: offset from where the flow puts it.
pub const F_RELATIVE: u8 = 16;
/// `position: absolute`: out of the flow, placed against the nearest
/// positioned ancestor's padding box.
pub const F_ABSOLUTE: u8 = 32;
/// No element: on a `K_RUN`, anonymous text; on a `K_TEXT`, an anonymous
/// block of text (around inline content beside blocks, or text in a flex or
/// grid container).
pub const F_ANON: u8 = 64;
/// On a `K_RUN`: a line break (`<br>`).
pub const F_BREAK: u8 = 128;

/// Where a text node's text comes from: none, a literal (`N_TEXT` is its
/// offset in the strings), a model text value (`N_TEXT` its key), a field
/// of the current list item (`N_TEXT` the field), or an int expression
/// written in decimal (`N_TEXT` its offset in the expressions).
pub const T_NONE: u8 = 0;
pub const T_STATIC: u8 = 1;
pub const T_MODEL: u8 = 2;
pub const T_FIELD: u8 = 3;
pub const T_EXPR: u8 = 4;

// --- Style rows ------------------------------------------------------------
//
// A row is its condition (u16 expression offset, or NO), its mask (u32),
// then the fields the mask names, in this order and no others:
//   flags     u8, when any of M_CLIP, M_PIXELATED, M_CONTAIN, M_DISPLAY
//   flex      u8 of FLEX_* bits, then the size and basis (`Sz`, 5 bytes
//             each) and the grow and shrink factors (u16 each) it names,
//             for M_MAIN
//   align     u8, for M_ALIGN
//   pad       sided (below), for M_PAD; a side may be a viewport-percentage
//             length (`vp_edge`), as a margin's may
//   gap       i32, for M_GAP
//   grid      min_cell, cell_h, cell_extra, i32 each, for M_GRID
//   bg, fg    r g b a, for M_BG, M_FG
//   scroll    u32 key, for M_SCROLL
//   border    sided widths, then a u8 of sides and a colour for each, for
//             M_BORDER
//   margin    sided, for M_MARGIN; a side that is `auto` is `MARGIN_AUTO`
//   limits    u8 of LIM_* bits, then a `Sz` for each, for M_LIMITS
//   radius    sided, by corner (top left, top right, bottom right, bottom
//             left), for M_RADIUS
//   position  u8 of POS_* bits, then a `Sz` for each offset and an i32
//             `z-index` it names, for M_POS
//   float     u8: `float` (FL_*) in bits 0-1, `clear` (CL_*) in 2-3, for
//             M_FLOAT
//   overflow  u8 of `VP_*` bits: a scroll container's axes the user cannot
//             scroll, where its chain stops, no scrollbar; for M_OVERFLOW
//   flow      u8 `FLOW_*` bits, u8 `justify-content`, u8 `align-content`
//             (`JC_*`), each `KEEP` to leave it; for M_FLOW
//   gradient  u8 kind (`GK_*`), i32 `a` and `b` (`Grad`), then for a
//             radial or conic gradient its size and centre (four `Sz`),
//             u8 stop count (0: `none`), then each stop: a u8 `SZ_AUTO`,
//             `SZ_PX` or `SZ_PCT` (with `STOP_HINT`), an i32 position
//             unless auto, and a colour; for M_GRADIENT
//   shift     `transform`'s translation: a `Sz` across, then down (a
//             percentage of the box's own border box), for M_SHIFT
//   clip      `clip`: a u8 of CLIP_* bits, then an i32 for each side set,
//             for M_CLIP_RECT
//   decor     a text decoration line (`Decor`): u8 `DL_*`/`DS_*`/`DT_*`/
//             `DU_*` flags, u8 font, a colour, the thickness and the
//             underline offset (i16 fx each), then where it is drawn
//             (`Decor::place`, three i16), for M_DECOR; one row a line,
//             each adding to the node's lines
//   text      u8 of TX_* bits, then what they name: a u8 `text-align`
//             (TA_*), a u8 `white-space` (WS_*), a u8 `text-overflow` (1
//             ellipsis), an i32 `line-height` in fx (0 normal), a u8 font
//             index, a u8 of line breaking values (LB_*) and a u8 of
//             which of them it sets, for M_TEXT
//   effect    u8 of EF_* bits, then what they name: a u8 opacity, ten
//             i32 of a matrix (`Effect::m`), two `Sz` of an origin, a u8
//             count of shadows each four i32 (x, y, blur, spread) and an
//             RGBA, a u8 clip shape (CP_*) and five `Sz`; for M_EFFECT
//   (then M_SNAP's fields, below, and)
//   raise     i32 fx, for M_RAISE
//
// Sided values are a u8 of sides (bit 0 top, 1 right, 2 bottom, 3 left, as
// CSS orders them) and an i32 (fx) for each side set. Main and cross are
// along and across the parent's flex axis; the compiler resolves `width`
// and `height` to them, since an element's parent kind never changes.
// Every length is fx (1/64 px), every percentage hundredths of a percent.

/// Which fields a row sets.
pub const M_MAIN: u32 = 1 << 0;
pub const M_ALIGN: u32 = 1 << 1;
pub const M_PAD: u32 = 1 << 2;
pub const M_GAP: u32 = 1 << 3;
pub const M_GRID: u32 = 1 << 4;
pub const M_BG: u32 = 1 << 5;
pub const M_FG: u32 = 1 << 6;
pub const M_CLIP: u32 = 1 << 7;
pub const M_SCROLL: u32 = 1 << 8;
pub const M_PIXELATED: u32 = 1 << 9;
pub const M_CONTAIN: u32 = 1 << 10;
pub const M_DISPLAY: u32 = 1 << 11;
pub const M_BORDER: u32 = 1 << 12;
/// `Style::border_set`'s dash styles (bits 4-5): the reference engine's dashes and dots.
pub const DASH_DASHED: u8 = 1;
pub const DASH_DOTTED: u8 = 2;
/// `Decor::dash` only: a `wavy` line (the reference browser's wave).
pub const DASH_WAVY: u8 = 3;
/// `Style::border_set` only: every side `inset` or `outset`, whose
/// corners the reference engine draws a side at a time (`layout::relief`).
pub const BORDER_RELIEF: u8 = 3;
pub const M_MARGIN: u32 = 1 << 13;
/// A margin that is `auto`, as its value in a row.
pub const MARGIN_AUTO: i32 = i32::MIN;
/// A margin or padding side that is a viewport-percentage length, as its
/// value in a row: `VP_EDGE`, plus its kind less `SZ_VW` times 2^26, plus
/// its hundredths of a percent biased by 2^25 (`vp_edge`); resolved to px
/// with the row's sizes (`instance::viewport_units`).
pub const VP_EDGE: i32 = i32::MIN + 1;
pub const VP_BIAS: i32 = 1 << 25;
pub const fn vp_edge(kind: u8, hund: i32) -> i32 {
    VP_EDGE + (((kind - SZ_VW) as i32) << 26) + hund + VP_BIAS
}
/// Whether a side's value is a viewport-percentage length (`vp_edge`).
pub const fn is_vp_edge(v: i32) -> bool {
    (v.wrapping_sub(VP_EDGE) as u32) < 4 << 26
}
pub const M_LIMITS: u32 = 1 << 14;
pub const M_RADIUS: u32 = 1 << 15;
pub const M_POS: u32 = 1 << 16;
pub const M_TEXT: u32 = 1 << 17;
/// `box-sizing`, in the flags byte (RF_BORDER_BOX).
pub const M_BOX_SIZING: u32 = 1 << 18;
/// `float` and `clear` (CSS 2.1 §9.5).
pub const M_FLOAT: u32 = 1 << 19;
/// What a scroll container (`M_SCROLL`) does not do, as the viewport's
/// `VP_*` bits: without it, both axes scroll and chain.
pub const M_OVERFLOW: u32 = 1 << 20;
/// A flex container's `flex-direction` and `flex-wrap` (`FLOW_*`),
/// `justify-content` and `align-content` (`JC_*`); `KEEP` leaves one as
/// it was.
pub const M_FLOW: u32 = 1 << 21;
/// `background-image`: one gradient (CSS Images 3 §3, 4 §3.3: linear,
/// radial or conic, perhaps repeating; `Grad`), or none. Its stops keep
/// their positions as written (a length, a percentage of the gradient
/// line, or none); the line's length is the box's, so they are resolved
/// where it is painted (`gradient.rs`). A row of no stops is `none`.
pub const M_GRADIENT: u32 = 1 << 22;
/// `pointer-events`, in the flags byte: `RF_NO_HIT` (`none`), `RF_HIT`
/// (`auto`), or neither (inherited: the parent's decides).
pub const M_POINTER: u32 = 1 << 23;
/// `transform` as a translation alone (CSS Transforms 1 §9): the box,
/// with what it holds, painted and hit where it is moved, as a relative
/// offset moves it; percentages are of its own border box.
pub const M_SHIFT: u32 = 1 << 24;
/// `clip: rect()` on an absolutely positioned box (CSS 2 §11.1.2): it and
/// what it holds paint and are hit only inside the rectangle.
pub const M_CLIP_RECT: u32 = 1 << 25;
/// A text decoration line (CSS Text Decoration 4) the node's text draws,
/// added to those of earlier rows (`Decor`).
pub const M_DECOR: u32 = 1 << 26;
/// Paint effects drawn through `VideoDraw`'s Amendment C operations
/// (`Effect`): the parts a row sets (`EF_*`), each kept from the last row
/// that sets it.
pub const M_EFFECT: u32 = 1 << 27;
/// What the row times (plan W6, `anim.rs`): after its fields, a payload
/// `[len u16]` of records `[tag u8 (T_*)][len u16][body]`: the node's
/// animations (`T_ANIMS`), its transitions (`T_TRANS`), its `transform`
/// as functions (`T_FUNCS`). `Style::time` is where the payload starts.
pub const M_TIME: u32 = 1 << 28;
/// Scrolling a box takes part in: a snap area's `scroll-snap-align`
/// (CSS Scroll Snap 1; `SNAP_*`, across in bits 0-1, down in 2-3; `KEEP`
/// to leave it), a u8 of `SF_*` flags, then `scroll-padding` (a scroll
/// container's snapport) and `scroll-margin` (a snap area's outset), each
/// sided. The container's `scroll-snap-type` is a static fact, in its
/// `VP_SNAP_*` bits.
pub const M_SNAP: u32 = 1 << 29;
/// `vertical-align` as a length (CSS 2 §10.8.1): how far an atomic inline
/// or an inline box holding only text is raised off its line's baseline,
/// i32 fx (`Ext::raise`; its `align` `ALIGN_CENTER` marks it). Not on a
/// panel.
pub const M_RAISE: u32 = 1 << 30;
/// `overflow-anchor: none` (CSS Scroll Anchoring 1: no anchor in it, or
/// for it as a scroll container), and that a row sets it.
pub const SF_NO_ANCHOR: u8 = 1;
pub const SF_SET_ANCHOR: u8 = 2;
/// `scroll-behavior: smooth`, and that a row sets it.
pub const SF_SMOOTH: u8 = 4;
pub const SF_SET_SMOOTH: u8 = 8;
pub const SNAP_NONE: u8 = 0;
pub const SNAP_START: u8 = 1;
pub const SNAP_END: u8 = 2;
pub const SNAP_CENTER: u8 = 3;
pub const T_ANIMS: u8 = 1;
pub const T_TRANS: u8 = 2;
pub const T_FUNCS: u8 = 3;
/// Easing kinds (CSS Easing 2): linear, cubic-bezier(), steps() and its
/// positions, linear() of at most `MAX_LINEAR` points.
pub const E_LINEAR: u8 = 0;
pub const E_BEZIER: u8 = 1;
pub const E_STEPS: u8 = 2;
pub const E_POINTS: u8 = 3;
pub const S_END: u8 = 0;
pub const S_START: u8 = 1;
pub const S_BOTH: u8 = 2;
pub const S_NONE: u8 = 3;
pub const MAX_LINEAR: usize = 8;
/// Keyframes one animation has.
pub const MAX_KEYS: usize = 8;
/// `animation-direction` and `animation-fill-mode`.
pub const D_NORMAL: u8 = 0;
pub const D_REVERSE: u8 = 1;
pub const D_ALTERNATE: u8 = 2;
pub const D_ALTERNATE_REVERSE: u8 = 3;
pub const F_NONE: u8 = 0;
pub const F_FORWARDS: u8 = 1;
pub const F_BACKWARDS: u8 = 2;
pub const F_BOTH: u8 = 3;
/// Transform functions as their primitives (CSS Transforms 2 §10.1):
/// a translation (px fx and share of the border box, across then down),
/// a scale, a rotation and a skew (radians), a matrix (fx translation).
pub const TF_TRANSLATE: u8 = 0;
pub const TF_SCALE: u8 = 1;
pub const TF_ROTATE: u8 = 2;
pub const TF_SKEW: u8 = 3;
pub const TF_MATRIX: u8 = 4;
pub const TF_ARGS: [u8; 5] = [4, 2, 1, 2, 6];
/// `Effect`'s parts: `opacity` (a group, `LAYER_BEGIN`), `transform` that
/// is not a translation alone (`TRANSFORM`), `transform-origin`.
pub const EF_OPACITY: u8 = 1;
pub const EF_TRANSFORM: u8 = 2;
pub const EF_ORIGIN: u8 = 4;
/// `box-shadow` (outer shadows, `SHADOW_RRECT`): `Effect::shadows`.
pub const EF_SHADOW: u8 = 8;
/// `clip-path` as a basic shape a rounded rectangle draws
/// (`CLIP_RRECT`): `Effect::clip_kind` (`CP_*`) and `Effect::clip`.
pub const EF_CLIP: u8 = 16;
/// `clip-path` shapes: `inset()` (`clip` top, right, bottom, left and its
/// corners' radius), `circle()` (its radius, `SZ_AUTO` closest-side, then
/// its centre at 3, 4) and `ellipse()` (its radii, then its centre).
pub const CP_NONE: u8 = 0;
pub const CP_INSET: u8 = 1;
pub const CP_CIRCLE: u8 = 2;
pub const CP_ELLIPSE: u8 = 3;
/// A `polygon()`: `clip` 0 is the vector shape (px, the index itself) its
/// path is, 1 its `CPF_*` flags (px): each axis's points in fx of CSS
/// px, or in 1/16,384 of the border box's side (`CPF_X_PCT`, `CPF_Y_PCT`:
/// 100% is 16,384, so a side up to 8,192 device px stays within
/// `MATRIX_MAX`); drawn as CLIP_PATH.
pub const CP_PATH: u8 = 4;
/// The shape's reference box (CSS Masking 1 §3.1, `<geometry-box>`), in
/// the kind's high bits: the border box (0; also `stroke-box` and
/// `view-box` on a CSS box), the padding box, the content box (also
/// `fill-box`), the margin box.
pub const CPB_PADDING: u8 = 16;
pub const CPB_CONTENT: u8 = 32;
pub const CPB_MARGIN: u8 = 48;
pub const CPF_X_PCT: i32 = 1;
pub const CPF_Y_PCT: i32 = 2;
pub const CPF_EVENODD: i32 = 4;
/// Most different `clip-path` shapes a tree holds; the compiler refuses
/// a document that cuts more.
pub const MAX_CLIP_SHAPES: usize = 32;
/// Most shadows one `box-shadow` lists.
pub const MAX_SHADOWS: usize = 4;
/// Most different `box-shadow` lists a tree holds; the compiler refuses
/// a document that casts more.
pub const MAX_BOX_SHADOWS: usize = 32;
/// A clip row's parts: which sides are lengths (else `auto`, the border
/// box's edge), each an offset from the border box's top or left edge,
/// and `CLIP_ON` (else `clip: auto`, none).
pub const CLIP_TOP: u8 = 1;
pub const CLIP_RIGHT: u8 = 2;
pub const CLIP_BOTTOM: u8 = 4;
pub const CLIP_LEFT: u8 = 8;
pub const CLIP_ON: u8 = 16;
/// Most colour stops a gradient has (two positions make two).
pub const MAX_STOPS: usize = 8;
/// Most gradients a document draws, each told apart by its geometry and
/// stops (the boxes painting one share it): a profile's tree holds its
/// `effect_entries`, and the compiler refuses a document that draws more.
pub const MAX_GRADIENTS: usize = 32;
/// A gradient's kind (CSS Images 3 §3, 4 §3.3), in `Grad::kind` bits 0-1,
/// with `GK_REPEAT` for the `repeating-` forms and `GK_CORNER` for a
/// linear gradient `to` a corner.
pub const GK_LINEAR: u8 = 0;
pub const GK_RADIAL: u8 = 1;
pub const GK_CONIC: u8 = 2;
pub const GK_REPEAT: u8 = 4;
pub const GK_CORNER: u8 = 8;
/// Not a gradient: a raster image layer (CSS Backgrounds 3), its one stop
/// transparent. `a`: bits 0-7 its resource (`images::raster_key`), then
/// `background-repeat` across and down (`BG_RX`, `BG_RY`: `BR_*`),
/// `background-origin` and `-clip` (`BG_ORIGIN`, `BG_CLIP`: 0 border box,
/// 1 padding box, 2 content box; clip 3 none, a `mask-image` naming a
/// `<mask>`), `BG_FIXED`, `BG_CONTAIN`, `BG_COVER`
/// and `BG_PIXELATED`; `b` its natural size in px (width, then height <<
/// 16); `size` `background-size` (auto, px or a percentage of the
/// positioning area); `at` `background-position`, px or a percentage of
/// the room the tile leaves, with `BG_END` from the far edge.
pub const GK_IMAGE: u8 = 3;
pub const BG_RX: u32 = 8;
pub const BG_RY: u32 = 10;
pub const BR_REPEAT: i32 = 0;
pub const BR_NONE: i32 = 1;
pub const BR_ROUND: i32 = 2;
pub const BG_ORIGIN: u32 = 12;
pub const BG_CLIP: u32 = 14;
pub const BG_FIXED: i32 = 1 << 16;
pub const BG_CONTAIN: i32 = 1 << 17;
pub const BG_COVER: i32 = 1 << 18;
pub const BG_PIXELATED: i32 = 1 << 19;
/// A `GK_IMAGE` layer whose image is a picture (`a` bits 0-7 its id): an
/// SVG `mask-image`, drawn a tile at a time.
pub const BG_PICTURE: i32 = 1 << 20;
pub const BG_END: u8 = 0x40;
/// A layer that is the box's `mask-image` (CSS Masking 1 §7), not its
/// background (`Grad::kind`): a gradient, a raster or picture layer, its
/// coverage the mask, by luminance with `GK_LUMINANCE`, else by alpha.
pub const GK_MASK: u8 = 16;
pub const GK_LUMINANCE: u8 = 32;
/// A radial gradient's ending shape and size, in `Grad::a`: `GR_CIRCLE`
/// (else an ellipse) and a size keyword (`GR_*` << 1), or `GR_EXPLICIT`
/// for the lengths in `Grad::size`.
pub const GR_CIRCLE: i32 = 1;
pub const GR_EXPLICIT: i32 = 0;
pub const GR_CLOSEST_SIDE: i32 = 1;
pub const GR_FARTHEST_SIDE: i32 = 2;
pub const GR_CLOSEST_CORNER: i32 = 3;
pub const GR_FARTHEST_CORNER: i32 = 4;
/// A stop that is a colour hint (a position alone between two stops;
/// CSS Images 4 §3.5.3), in `Stop::at.kind`.
pub const STOP_HINT: u8 = 0x80;
/// A turn, in the units of a conic gradient's angles.
pub const TURN: i32 = 1 << 16;

/// A gradient's geometry (`Style::grad_geo`):
///
/// - linear: `a`, `b` the gradient line's direction, a unit vector in
///   1/65,536 (x right, y down; `to bottom` is (0, 65536)); with
///   `GK_CORNER`, `a` is the corner instead (bit 0 right, bit 1 bottom);
/// - radial: `a` the shape and size (`GR_*`), `size` the radii when
///   explicit (px or a percentage of the box's width, then height), `at`
///   the centre;
/// - conic: `a` the angle it starts from, in 1/65,536 turn clockwise from
///   up; `at` the centre; its stops' `SZ_PX` positions are angles in the
///   same unit.
///
/// `at` is px or a percentage of the box's width (height) from its left
/// (top) edge.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Grad {
    pub kind: u8,
    pub a: i32,
    pub b: i32,
    pub size: [Sz; 2],
    pub at: [Sz; 2],
}

pub const GRAD0: Grad = Grad {
    kind: GK_LINEAR,
    a: 0,
    b: TURN,
    size: [Sz::AUTO; 2],
    at: [Sz {
        kind: SZ_PCT,
        v: 5000,
    }; 2],
};

/// A colour stop: its position (`SZ_AUTO` none, `SZ_PX` fx, `SZ_PCT`
/// hundredths of a percent of the gradient line; with `STOP_HINT`, a
/// colour hint) and colour.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Stop {
    pub at: Sz,
    pub c: [u8; 4],
}

pub const STOP0: Stop = Stop {
    at: Sz { kind: 0, v: 0 },
    c: [0; 4],
};
pub const FL_NONE: u8 = 0;
pub const FL_LEFT: u8 = 1;
pub const FL_RIGHT: u8 = 2;
pub const CL_LEFT: u8 = 1;
pub const CL_RIGHT: u8 = 2;
pub const FC_FLOAT: u8 = 16;
pub const FC_CLEAR: u8 = 32;

/// A text row's parts.
pub const TX_ALIGN: u8 = 1;
pub const TX_WHITE_SPACE: u8 = 2;
pub const TX_OVERFLOW: u8 = 4;
pub const TX_LINE_HEIGHT: u8 = 8;
pub const TX_FONT: u8 = 16;
pub const TX_BREAK: u8 = 32;
/// `text-align-last` (`TAL_SHIFT`, in `Style::text_align`); always with
/// `TX_ALIGN`, so the byte is read as before.
pub const TX_LAST: u8 = 64;

/// Line breaking (CSS Text 3 §5): `word-break` (`LB_WORD`: normal,
/// break-all, keep-all, break-word), `overflow-wrap` (`LB_WRAP`: normal,
/// anywhere, break-word), `line-break` (`LB_LINE`: auto or strict, normal,
/// loose, anywhere), `hyphens: none`, and text in Chinese or Japanese
/// (`lang`, which `line-break` reads). A row sets the fields its mask
/// names.
pub const LB_WORD: u8 = 3;
pub const LB_BREAK_ALL: u8 = 1;
pub const LB_KEEP_ALL: u8 = 2;
pub const LB_WRAP: u8 = 12;
pub const LB_WRAP_ANYWHERE: u8 = 4;
pub const LB_WRAP_BREAK_WORD: u8 = 8;
pub const LB_LINE: u8 = 48;
pub const LB_LINE_NORMAL: u8 = 16;
pub const LB_LINE_LOOSE: u8 = 32;
pub const LB_NO_HYPHENS: u8 = 64;
pub const LB_JA_ZH: u8 = 128;

/// `white-space` as its longhands (CSS Text 4 §3): `white-space-collapse`
/// in the low bits (`WS_COLLAPSE`: collapse, preserve, preserve-breaks,
/// preserve-spaces, break-spaces) and `text-wrap-mode: nowrap` as
/// `WS_NOWRAP`; the legacy keywords are their pairs. A row setting one
/// longhand leaves the other as it was (`WS_KEEP_*`, `ws_onto`).
pub const WS_NORMAL: u8 = 0;
pub const WS_PRE_WRAP: u8 = 1;
pub const WS_PRE_LINE: u8 = 2;
pub const WS_PRESERVE_SPACES: u8 = 3;
pub const WS_BREAK_SPACES: u8 = 4;
pub const WS_COLLAPSE: u8 = 7;
pub const WS_NOWRAP: u8 = 8;
pub const WS_PRE: u8 = WS_PRE_WRAP | WS_NOWRAP;
pub const WS_KEEP_COLLAPSE: u8 = 16;
pub const WS_KEEP_WRAP: u8 = 32;

/// `white-space` `w` once a row's `r` applies.
pub const fn ws_onto(w: u8, r: u8) -> u8 {
    let c = if r & WS_KEEP_COLLAPSE != 0 { w } else { r } & WS_COLLAPSE;
    let n = if r & WS_KEEP_WRAP != 0 { w } else { r } & WS_NOWRAP;
    c | n
}

/// `text-align`, resolved to physical sides: left, centre, right,
/// justify (the low bits); with `TA_RTL` the block's `direction` is `rtl`
/// (its paragraphs' base direction, UAX #9).
pub const TA_START: u8 = 0;
pub const TA_RTL: u8 = 0x80;
pub const TA_CENTER: u8 = 1;
pub const TA_END: u8 = 2;
pub const TA_JUSTIFY: u8 = 3;
/// `text-align-last` in bits 2-4 of the same byte (`TX_LAST`): 0 `auto`,
/// else one more than its side as above.
pub const TAL_SHIFT: u8 = 2;
pub const TAL_MASK: u8 = 7 << TAL_SHIFT;
/// With `TX_LAST` on a row with no `text-align` of its own: the side and
/// direction are left as they are.
pub const TA_KEEP: u8 = 0x20;

/// The mask bits carried in a row's flags byte.
pub const M_FLAGS: u32 = M_CLIP | M_PIXELATED | M_CONTAIN | M_DISPLAY | M_BOX_SIZING | M_POINTER;

/// `aspect-ratio` on a box that is not a grid (`M_GRID` there, the grid
/// fields its ratio: `min_cell` the width's part, `cell_h` the height's,
/// `cell_extra` these flags; `layout.rs` `ratio_h`): the ratio is of the
/// border box (else the content box), and the content's height floors
/// the ratio's (the automatic minimum, CSS Sizing 4 §5.2).
pub const AR_BORDER_BOX: i32 = 1;
pub const AR_CONTENT: i32 = 2;

/// Intrinsic size keywords (CSS Sizing 3 §3.2) on a box that is not a grid
/// (`M_GRID` with `cell_h` 0): `cell_extra >> KW_SHIFT` holds a `KW_*`
/// for `width`, `min-width` and `max-width` at bits 0, 2 and 4, which the
/// layout resolves from the box's content widths (`layout.rs` `keywords`).
pub const KW_SHIFT: i32 = 4;
pub const KW_MIN: u8 = 1;
pub const KW_MAX: u8 = 2;
pub const KW_FIT: u8 = 3;

/// A flex row's parts: the main-axis size (`width` or `height` along the
/// parent's axis), `flex-basis`, `flex-grow` and `flex-shrink`.
pub const FLEX_SIZE: u8 = 1;
pub const FLEX_BASIS: u8 = 2;
pub const FLEX_GROW: u8 = 4;
pub const FLEX_SHRINK: u8 = 8;

/// A limits row's parts: the cross-axis size, and the least and most along
/// each axis (`min-width` and so on, resolved to main and cross).
pub const LIM_CROSS: u8 = 1;
pub const LIM_MIN_MAIN: u8 = 2;
pub const LIM_MAX_MAIN: u8 = 4;
pub const LIM_MIN_CROSS: u8 = 8;
pub const LIM_MAX_CROSS: u8 = 16;

/// Positioning parts: `top`, `right`, `bottom`, `left` and `z-index`.
pub const POS_TOP: u8 = 1;
pub const POS_RIGHT: u8 = 2;
pub const POS_BOTTOM: u8 = 4;
pub const POS_LEFT: u8 = 8;
pub const POS_Z: u8 = 16;
/// `position` set under a condition, within its class (`static` and
/// `relative`, or `absolute` and `fixed`): the second of the class with
/// `POS_ALT`, else the first.
pub const POS_SET: u8 = 32;
pub const POS_ALT: u8 = 64;

/// A size's kind: `auto` (for `flex-basis`, the main size; for a maximum,
/// `none`), a length, a percentage of the parent's content box on that
/// axis, or `content`.
pub const SZ_AUTO: u8 = 0;
pub const SZ_PX: u8 = 1;
pub const SZ_PCT: u8 = 2;
pub const SZ_CONTENT: u8 = 3;
/// Viewport-percentage lengths (CSS Values 4 §6.1.2), in hundredths of a
/// percent of the layout viewport's width, height, smaller or larger side:
/// resolved when the image is instantiated for a surface. The small, large
/// and dynamic variants are these until a surface reports dynamic insets.
pub const SZ_VW: u8 = 4;
pub const SZ_VH: u8 = 5;
pub const SZ_VMIN: u8 = 6;
pub const SZ_VMAX: u8 = 7;

/// A size: its kind and value (fx, or hundredths of a percent).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Sz {
    pub kind: u8,
    pub v: i32,
}

impl Sz {
    pub const AUTO: Sz = Sz {
        kind: SZ_AUTO,
        v: 0,
    };

    pub const fn px(fx: i32) -> Sz {
        Sz { kind: SZ_PX, v: fx }
    }

    /// Resolved against `basis` fx, or `None` when it is not a length.
    pub fn resolve(self, basis: i32) -> Option<i32> {
        match self.kind {
            SZ_PX => Some(self.v),
            SZ_PCT => Some((basis.max(0) as i64 * self.v as i64 / 10_000) as i32),
            _ => None,
        }
    }
}

/// Four values by side, top, right, bottom, left; `set` says which a row
/// sets.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Sided {
    pub set: u8,
    pub v: [i32; 4],
}

impl Sided {
    /// Every side `v`.
    pub const fn all(v: i32) -> Sided {
        Sided { set: 15, v: [v; 4] }
    }

    /// Apply the sides this sets onto `to`.
    pub fn onto(&self, to: &mut [i32; 4]) {
        #[allow(
            clippy::needless_range_loop,
            reason = "both arrays indexed by one constant range: no bounds checks, 131 B of session wasm under the zipped form"
        )]
        for k in 0..4 {
            if self.set & (1 << k) != 0 {
                to[k] = self.v[k];
            }
        }
    }
}

/// A row's fields, as the compiler writes them and instantiation applies
/// them: only what `mask` (and each part's own bits) names is meant.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Style {
    pub mask: u32,
    pub flags: u8,
    pub flex: u8,
    pub size: Sz,
    pub basis: Sz,
    pub grow: u16,
    pub shrink: u16,
    pub align: u8,
    pub pad: Sided,
    pub gap: i32,
    pub min_cell: i32,
    pub cell_h: i32,
    pub cell_extra: i32,
    pub bg: [u8; 4],
    pub fg: [u8; 4],
    pub scroll: u32,
    pub border: Sided,
    /// The sides whose colour is set (bits 0-3, top first) and the dash
    /// style every side takes (bits 4-5: `DASH_*`, 0 for none).
    pub border_set: u8,
    pub border_color: [[u8; 4]; 4],
    pub margin: Sided,
    pub limits: u8,
    pub cross: Sz,
    pub min_main: Sz,
    pub max_main: Sz,
    pub min_cross: Sz,
    pub max_cross: Sz,
    pub radius: Sided,
    /// Positioning parts (`POS_*`), the offsets by side and `z-index`.
    pub pos: u8,
    pub offset: [Sz; 4],
    pub z: i32,
    /// Text parts (`TX_*`) and `text-align`.
    pub text: u8,
    pub text_align: u8,
    pub white_space: u8,
    pub ellipsis: u8,
    pub line_height: i32,
    /// The element's font, an index into the image's fonts.
    pub font: u8,
    /// Line breaking (`LB_*`), and which fields the row sets.
    pub line_break: u8,
    pub line_break_set: u8,
    /// `float` in bits 0-1 (FL_*), `clear` in bits 2-3 (CL_* << 2), and
    /// which of them the row sets: `FC_FLOAT`, `FC_CLEAR`.
    pub float_clear: u8,
    /// A scroll container's `VP_*` bits, for M_OVERFLOW.
    pub overflow: u8,
    /// `FLOW_*`, `justify-content` and `align-content` (`JC_*`), for
    /// M_FLOW.
    pub flow: [u8; 3],
    /// A gradient's geometry, stop count (0 for `none`) and stops, for
    /// M_GRADIENT.
    pub grad_geo: Grad,
    pub grad_n: u8,
    pub grad: [Stop; MAX_STOPS],
    /// `transform`'s translation across and down, for M_SHIFT.
    pub shift: [Sz; 2],
    /// `clip`'s `CLIP_*` bits and its sides' offsets (top, right, bottom,
    /// left), for M_CLIP_RECT.
    pub clip: u8,
    pub clip_v: [i32; 4],
    /// A text decoration line, for M_DECOR.
    pub decor: Decor,
    /// Paint effects, for M_EFFECT.
    pub fx: Effect,
    /// The timing payload's start in the row's bytes (`M_TIME`); in the
    /// compiler, its entry among the payloads it builds.
    pub time: u16,
    /// `scroll-snap-align`, `scroll-padding` and `scroll-margin`, for
    /// M_SNAP.
    pub snap_align: u8,
    pub snap_flags: u8,
    pub snap_pad: Sided,
    pub snap_margin: Sided,
    /// How far `vertical-align` raises the box, fx, for M_RAISE.
    pub raise: i32,
}

/// A box's paint effects (`M_EFFECT`): which parts are set (`EF_*`),
/// `opacity` (0-255), `transform` as one 2D matrix (`a b c d` in 16.16;
/// its translation `e`, `f` in fx plus shares of the border box's width
/// and height in 16.16: `e0 ew eh f0 fw fh`), and `transform-origin` (px
/// or a percentage of the border box, from its top left corner).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Effect {
    pub set: u8,
    pub opacity: u8,
    pub m: [i32; 10],
    pub origin: [Sz; 2],
    /// `box-shadow`, first (topmost) first; `nshadow` of them.
    pub nshadow: u8,
    pub shadows: [Shadow; MAX_SHADOWS],
    /// `clip-path` (`CP_*`) and its lengths, of the border box.
    pub clip_kind: u8,
    pub clip: [Sz; 5],
}

/// One `box-shadow`: its offset, blur radius and spread in CSS fx, its
/// colour, and whether it is `inset` (on the wire, the count byte's high
/// bits, one a shadow).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Shadow {
    pub x: i32,
    pub y: i32,
    pub blur: i32,
    pub spread: i32,
    pub color: [u8; 4],
    pub inset: bool,
}

pub const SHADOW0: Shadow = Shadow {
    x: 0,
    y: 0,
    blur: 0,
    spread: 0,
    color: [0; 4],
    inset: false,
};

pub const EFFECT0: Effect = Effect {
    set: 0,
    opacity: 255,
    m: [1 << 16, 0, 0, 1 << 16, 0, 0, 0, 0, 0, 0],
    origin: [Sz {
        kind: SZ_PCT,
        v: 5000,
    }; 2],
    nshadow: 0,
    shadows: [SHADOW0; MAX_SHADOWS],
    clip_kind: CP_NONE,
    clip: [Sz::AUTO; 5],
};

pub const STYLE0: Style = Style {
    mask: 0,
    flags: 0,
    flex: 0,
    size: Sz::AUTO,
    basis: Sz::AUTO,
    grow: 0,
    shrink: 0,
    align: ALIGN_STRETCH,
    pad: Sided { set: 0, v: [0; 4] },
    gap: 0,
    min_cell: 0,
    cell_h: 0,
    cell_extra: 0,
    bg: [0; 4],
    fg: [0; 4],
    scroll: 0,
    border: Sided { set: 0, v: [0; 4] },
    border_set: 0,
    border_color: [[0; 4]; 4],
    margin: Sided { set: 0, v: [0; 4] },
    limits: 0,
    cross: Sz::AUTO,
    min_main: Sz::AUTO,
    max_main: Sz::AUTO,
    min_cross: Sz::AUTO,
    max_cross: Sz::AUTO,
    radius: Sided { set: 0, v: [0; 4] },
    pos: 0,
    offset: [Sz::AUTO; 4],
    z: 0,
    text: 0,
    text_align: TA_START,
    white_space: WS_NORMAL,
    ellipsis: 0,
    line_height: 0,
    font: 0,
    line_break: 0,
    line_break_set: 0,
    float_clear: 0,
    overflow: 0,
    flow: [KEEP; 3],
    grad_geo: GRAD0,
    grad_n: 0,
    grad: [STOP0; MAX_STOPS],
    shift: [Sz::AUTO; 2],
    clip: 0,
    clip_v: [0; 4],
    decor: DECOR0,
    fx: EFFECT0,
    time: 0,
    snap_align: KEEP,
    snap_flags: 0,
    snap_pad: Sided { set: 0, v: [0; 4] },
    snap_margin: Sided { set: 0, v: [0; 4] },
    raise: 0,
};

/// The longest a row can be.
pub const ROW_MAX: usize = 160;

struct Writer<'b> {
    b: &'b mut [u8],
    n: usize,
}

impl Writer<'_> {
    fn u8(&mut self, v: u8) {
        if self.n < self.b.len() {
            self.b[self.n] = v;
        }
        self.n += 1;
    }

    fn u16(&mut self, v: u16) {
        for x in v.to_le_bytes() {
            self.u8(x);
        }
    }

    fn u32(&mut self, v: u32) {
        for x in v.to_le_bytes() {
            self.u8(x);
        }
    }

    fn rgba(&mut self, c: [u8; 4]) {
        for x in c {
            self.u8(x);
        }
    }

    fn sz(&mut self, s: Sz) {
        self.u8(s.kind);
        self.u32(s.v as u32);
    }

    fn sided(&mut self, s: &Sided) {
        self.u8(s.set & 15);
        for k in 0..4 {
            if s.set & (1 << k) != 0 {
                self.u32(s.v[k] as u32);
            }
        }
    }
}

struct Reader<'b> {
    b: &'b [u8],
    n: usize,
    ok: bool,
}

impl Reader<'_> {
    // Not inlined: a style row is read a byte at a time, from a hundred
    // places in `Style::decode`.
    #[inline(never)]
    fn u8(&mut self) -> u8 {
        match self.b.get(self.n) {
            Some(&v) => {
                self.n += 1;
                v
            }
            None => {
                self.ok = false;
                0
            }
        }
    }

    fn u16(&mut self) -> u16 {
        u16::from_le_bytes([self.u8(), self.u8()])
    }

    #[inline(never)]
    fn u32(&mut self) -> u32 {
        u32::from_le_bytes([self.u8(), self.u8(), self.u8(), self.u8()])
    }

    fn rgba(&mut self) -> [u8; 4] {
        [self.u8(), self.u8(), self.u8(), self.u8()]
    }

    fn sz(&mut self) -> Sz {
        let kind = self.u8();
        Sz {
            kind,
            v: self.u32() as i32,
        }
    }

    fn sided(&mut self) -> Sided {
        let set = self.u8() & 15;
        let mut s = Sided { set, v: [0; 4] };
        for k in 0..4 {
            if set & (1 << k) != 0 {
                s.v[k] = self.u32() as i32;
            }
        }
        s
    }
}

impl Style {
    /// Write the row, under condition `cond`, into `b`; returns its length
    /// (more than `b` holds when it does not fit).
    pub fn encode(&self, cond: u16, b: &mut [u8]) -> usize {
        let m = self.mask;
        let mut w = Writer { b, n: 0 };
        w.u16(cond);
        w.u32(m);
        if m & M_FLAGS != 0 {
            w.u8(self.flags);
        }
        if m & M_MAIN != 0 {
            w.u8(self.flex);
            if self.flex & FLEX_SIZE != 0 {
                w.sz(self.size);
            }
            if self.flex & FLEX_BASIS != 0 {
                w.sz(self.basis);
            }
            if self.flex & FLEX_GROW != 0 {
                w.u16(self.grow);
            }
            if self.flex & FLEX_SHRINK != 0 {
                w.u16(self.shrink);
            }
        }
        if m & M_ALIGN != 0 {
            w.u8(self.align);
        }
        if m & M_PAD != 0 {
            w.sided(&self.pad);
        }
        if m & M_GAP != 0 {
            w.u32(self.gap as u32);
        }
        if m & M_GRID != 0 {
            w.u32(self.min_cell as u32);
            w.u32(self.cell_h as u32);
            w.u32(self.cell_extra as u32);
        }
        if m & M_BG != 0 {
            w.rgba(self.bg);
        }
        if m & M_FG != 0 {
            w.rgba(self.fg);
        }
        if m & M_SCROLL != 0 {
            w.u32(self.scroll);
        }
        if m & M_BORDER != 0 {
            w.sided(&self.border);
            w.u8(self.border_set & 0x3F);
            for k in 0..4 {
                if self.border_set & (1 << k) != 0 {
                    w.rgba(self.border_color[k]);
                }
            }
        }
        if m & M_MARGIN != 0 {
            w.sided(&self.margin);
        }
        if m & M_LIMITS != 0 {
            w.u8(self.limits);
            let parts = [
                (LIM_CROSS, self.cross),
                (LIM_MIN_MAIN, self.min_main),
                (LIM_MAX_MAIN, self.max_main),
                (LIM_MIN_CROSS, self.min_cross),
                (LIM_MAX_CROSS, self.max_cross),
            ];
            for (bit, v) in parts {
                if self.limits & bit != 0 {
                    w.sz(v);
                }
            }
        }
        if m & M_RADIUS != 0 {
            w.sided(&self.radius);
        }
        if m & M_POS != 0 {
            w.u8(self.pos);
            for k in 0..4 {
                if self.pos & (1 << k) != 0 {
                    w.sz(self.offset[k]);
                }
            }
            if self.pos & POS_Z != 0 {
                w.u32(self.z as u32);
            }
        }
        if m & M_TEXT != 0 {
            w.u8(self.text);
            if self.text & TX_ALIGN != 0 {
                w.u8(self.text_align);
            }
            if self.text & TX_WHITE_SPACE != 0 {
                w.u8(self.white_space);
            }
            if self.text & TX_OVERFLOW != 0 {
                w.u8(self.ellipsis);
            }
            if self.text & TX_LINE_HEIGHT != 0 {
                w.u32(self.line_height as u32);
            }
            if self.text & TX_FONT != 0 {
                w.u8(self.font);
            }
            if self.text & TX_BREAK != 0 {
                w.u8(self.line_break);
                w.u8(self.line_break_set);
            }
        }
        if m & M_FLOAT != 0 {
            w.u8(self.float_clear);
        }
        if m & M_OVERFLOW != 0 {
            w.u8(self.overflow);
        }
        if m & M_FLOW != 0 {
            for v in self.flow {
                w.u8(v);
            }
        }
        if m & M_GRADIENT != 0 {
            let n = (self.grad_n as usize).min(MAX_STOPS);
            let g = &self.grad_geo;
            w.u8(g.kind);
            w.u32(g.a as u32);
            w.u32(g.b as u32);
            if g.kind & 3 != GK_LINEAR {
                for z in g.size.iter().chain(&g.at) {
                    w.sz(*z);
                }
            }
            w.u8(n as u8);
            for s in &self.grad[..n] {
                w.u8(s.at.kind);
                if s.at.kind != SZ_AUTO {
                    w.u32(s.at.v as u32);
                }
                w.rgba(s.c);
            }
        }
        if m & M_SHIFT != 0 {
            w.sz(self.shift[0]);
            w.sz(self.shift[1]);
        }
        if m & M_CLIP_RECT != 0 {
            w.u8(self.clip);
            for k in 0..4 {
                if self.clip & (1 << k) != 0 {
                    w.u32(self.clip_v[k] as u32);
                }
            }
        }
        if m & M_DECOR != 0 {
            let d = self.decor;
            w.u8(d.flags);
            w.u8(d.dash);
            w.u8(d.font);
            w.rgba(d.color);
            w.u16(d.thick as u16);
            w.u16(d.offset as u16);
            for v in d.place {
                w.u16(v as u16);
            }
        }
        if m & M_EFFECT != 0 {
            let f = &self.fx;
            w.u8(f.set);
            if f.set & EF_OPACITY != 0 {
                w.u8(f.opacity);
            }
            if f.set & EF_TRANSFORM != 0 {
                for v in f.m {
                    w.u32(v as u32);
                }
            }
            if f.set & EF_ORIGIN != 0 {
                w.sz(f.origin[0]);
                w.sz(f.origin[1]);
            }
            if f.set & EF_SHADOW != 0 {
                let l = &f.shadows[..(f.nshadow as usize).min(MAX_SHADOWS)];
                let inset = l
                    .iter()
                    .enumerate()
                    .fold(0, |m, (k, h)| m | (h.inset as u8) << k);
                w.u8(f.nshadow | inset << 4);
                for h in l {
                    for v in [h.x, h.y, h.blur, h.spread] {
                        w.u32(v as u32);
                    }
                    w.rgba(h.color);
                }
            }
            if f.set & EF_CLIP != 0 {
                w.u8(f.clip_kind);
                for v in f.clip {
                    w.sz(v);
                }
            }
        }
        if m & M_SNAP != 0 {
            w.u8(self.snap_align);
            w.u8(self.snap_flags);
            w.sided(&self.snap_pad);
            w.sided(&self.snap_margin);
        }
        if m & M_RAISE != 0 {
            w.u32(self.raise as u32);
        }
        w.n
    }

    /// Read the row at the start of `b`: its condition, its fields and its
    /// length; `None` when it runs past `b`.
    pub fn decode(b: &[u8]) -> Option<(u16, Style, usize)> {
        let mut s = STYLE0;
        s.read(b).map(|(cond, n)| (cond, s, n))
    }

    /// Read the row at the start of `b` into this one: its condition and
    /// its length, or `None` when it runs past `b`. A field the row does not
    /// set (`mask`, and each group's own bits) keeps what it held, so only
    /// those it sets may be used. A style is most of a kilobyte and a row
    /// sets little of it: a reader of many rows reads them into one.
    pub fn read(&mut self, b: &[u8]) -> Option<(u16, usize)> {
        let s = self;
        let mut r = Reader { b, n: 0, ok: true };
        let cond = r.u16();
        let m = r.u32();
        s.mask = m;
        if m & M_FLAGS != 0 {
            s.flags = r.u8();
        }
        if m & M_MAIN != 0 {
            s.flex = r.u8();
            if s.flex & FLEX_SIZE != 0 {
                s.size = r.sz();
            }
            if s.flex & FLEX_BASIS != 0 {
                s.basis = r.sz();
            }
            if s.flex & FLEX_GROW != 0 {
                s.grow = r.u16();
            }
            if s.flex & FLEX_SHRINK != 0 {
                s.shrink = r.u16();
            }
        }
        if m & M_ALIGN != 0 {
            s.align = r.u8();
        }
        if m & M_PAD != 0 {
            s.pad = r.sided();
        }
        if m & M_GAP != 0 {
            s.gap = r.u32() as i32;
        }
        if m & M_GRID != 0 {
            s.min_cell = r.u32() as i32;
            s.cell_h = r.u32() as i32;
            s.cell_extra = r.u32() as i32;
        }
        if m & M_BG != 0 {
            s.bg = r.rgba();
        }
        if m & M_FG != 0 {
            s.fg = r.rgba();
        }
        if m & M_SCROLL != 0 {
            s.scroll = r.u32();
        }
        if m & M_BORDER != 0 {
            s.border = r.sided();
            s.border_set = r.u8() & 0x3F;
            for k in 0..4 {
                if s.border_set & (1 << k) != 0 {
                    s.border_color[k] = r.rgba();
                }
            }
        }
        if m & M_MARGIN != 0 {
            s.margin = r.sided();
        }
        if m & M_LIMITS != 0 {
            s.limits = r.u8();
            if s.limits & LIM_CROSS != 0 {
                s.cross = r.sz();
            }
            if s.limits & LIM_MIN_MAIN != 0 {
                s.min_main = r.sz();
            }
            if s.limits & LIM_MAX_MAIN != 0 {
                s.max_main = r.sz();
            }
            if s.limits & LIM_MIN_CROSS != 0 {
                s.min_cross = r.sz();
            }
            if s.limits & LIM_MAX_CROSS != 0 {
                s.max_cross = r.sz();
            }
        }
        if m & M_RADIUS != 0 {
            s.radius = r.sided();
        }
        if m & M_POS != 0 {
            s.pos = r.u8();
            for k in 0..4 {
                if s.pos & (1 << k) != 0 {
                    s.offset[k] = r.sz();
                }
            }
            if s.pos & POS_Z != 0 {
                s.z = r.u32() as i32;
            }
        }
        if m & M_TEXT != 0 {
            s.text = r.u8();
            if s.text & TX_ALIGN != 0 {
                s.text_align = r.u8();
            }
            if s.text & TX_WHITE_SPACE != 0 {
                s.white_space = r.u8();
            }
            if s.text & TX_OVERFLOW != 0 {
                s.ellipsis = r.u8();
            }
            if s.text & TX_LINE_HEIGHT != 0 {
                s.line_height = r.u32() as i32;
            }
            if s.text & TX_FONT != 0 {
                s.font = r.u8();
            }
            if s.text & TX_BREAK != 0 {
                s.line_break = r.u8();
                s.line_break_set = r.u8();
            }
        }
        if m & M_FLOAT != 0 {
            s.float_clear = r.u8();
        }
        if m & M_OVERFLOW != 0 {
            s.overflow = r.u8();
        }
        if m & M_FLOW != 0 {
            for v in &mut s.flow {
                *v = r.u8();
            }
        }
        if m & M_GRADIENT != 0 {
            let g = &mut s.grad_geo;
            *g = GRAD0;
            g.kind = r.u8();
            g.a = r.u32() as i32;
            g.b = r.u32() as i32;
            if g.kind & 3 != GK_LINEAR {
                g.size = [r.sz(), r.sz()];
                g.at = [r.sz(), r.sz()];
            }
            s.grad_n = r.u8().min(MAX_STOPS as u8);
            for k in 0..s.grad_n as usize {
                let kind = r.u8();
                let v = if kind != SZ_AUTO { r.u32() as i32 } else { 0 };
                s.grad[k] = Stop {
                    at: Sz { kind, v },
                    c: r.rgba(),
                };
            }
        }
        if m & M_SHIFT != 0 {
            s.shift = [r.sz(), r.sz()];
        }
        if m & M_CLIP_RECT != 0 {
            s.clip = r.u8();
            s.clip_v = [0; 4];
            for k in 0..4 {
                if s.clip & (1 << k) != 0 {
                    s.clip_v[k] = r.u32() as i32;
                }
            }
        }
        if m & M_DECOR != 0 {
            s.decor.flags = r.u8();
            s.decor.dash = r.u8();
            s.decor.font = r.u8();
            for c in s.decor.color.iter_mut() {
                *c = r.u8();
            }
            s.decor.thick = r.u16() as i16;
            s.decor.offset = r.u16() as i16;
            for v in s.decor.place.iter_mut() {
                *v = r.u16() as i16;
            }
        }
        if m & M_EFFECT != 0 {
            let f = &mut s.fx;
            f.set = r.u8();
            if f.set & EF_OPACITY != 0 {
                f.opacity = r.u8();
            }
            if f.set & EF_TRANSFORM != 0 {
                for v in f.m.iter_mut() {
                    *v = r.u32() as i32;
                }
            }
            if f.set & EF_ORIGIN != 0 {
                f.origin = [r.sz(), r.sz()];
            }
            if f.set & EF_SHADOW != 0 {
                let b = r.u8();
                f.nshadow = (b & 15).min(MAX_SHADOWS as u8);
                for (k, h) in f.shadows.iter_mut().take(f.nshadow as usize).enumerate() {
                    for v in [&mut h.x, &mut h.y, &mut h.blur, &mut h.spread] {
                        *v = r.u32() as i32;
                    }
                    h.color = r.rgba();
                    h.inset = b >> 4 >> k & 1 != 0;
                }
            }
            if f.set & EF_CLIP != 0 {
                f.clip_kind = r.u8();
                for v in f.clip.iter_mut() {
                    *v = r.sz();
                }
            }
        }
        if m & M_SNAP != 0 {
            s.snap_align = r.u8();
            s.snap_flags = r.u8();
            s.snap_pad = r.sided();
            s.snap_margin = r.sided();
        }
        if m & M_RAISE != 0 {
            s.raise = r.u32() as i32;
        }
        if m & M_TIME != 0 {
            s.time = r.n as u16;
            r.n += r.u16() as usize;
            r.ok &= r.n <= b.len();
        }
        r.ok.then_some((cond, r.n))
    }
}

pub const ALIGN_START: u8 = 0;
pub const ALIGN_CENTER: u8 = 1;
pub const ALIGN_END: u8 = 2;
pub const ALIGN_STRETCH: u8 = 3;
/// `baseline` (`first baseline`): a row's item on its line's baseline.
pub const ALIGN_BASELINE: u8 = 4;

/// A flex container's flow (CSS Flexbox §5): items from the main axis's
/// end (`row-reverse`, `column-reverse`); in lines (`wrap`), stacked from
/// the cross axis's end (`wrap-reverse`).
pub const FLOW_REVERSE: u8 = 1;
pub const FLOW_WRAP: u8 = 2;
pub const FLOW_WRAP_REVERSE: u8 = 4;
/// With `FLOW_AXIS`, a row sets the container's axis too: a column with
/// `FLOW_COLUMN`, else a row (`flex-direction` under a condition).
pub const FLOW_COLUMN: u8 = 8;
pub const FLOW_AXIS: u8 = 16;
/// `justify-content` and `align-content` (CSS Box Alignment 3 §5.1), from
/// the flex-relative start (the compiler resolves `start`, `end`, `left`
/// and `right` against the flow); `stretch` is `align-content`'s `normal`.
pub const JC_START: u8 = 0;
pub const JC_END: u8 = 1;
pub const JC_CENTER: u8 = 2;
pub const JC_BETWEEN: u8 = 3;
pub const JC_AROUND: u8 = 4;
pub const JC_EVENLY: u8 = 5;
pub const JC_STRETCH: u8 = 6;
/// A row part it leaves as it was.
pub const KEEP: u8 = 0xFF;

pub const RF_CLIP: u8 = 1;
pub const RF_PIXELATED: u8 = 2;
pub const RF_CONTAIN: u8 = 4;
/// `display: none`: the node and its subtree are not instantiated.
pub const RF_NONE: u8 = 8;
/// `box-sizing: border-box` (else `content-box`, CSS's initial value).
pub const RF_BORDER_BOX: u8 = 16;
/// With `RF_CLIP`: `overflow: clip`, which clips but makes no scroll
/// container (CSS Overflow 3 §3.1), so a flex item keeps its automatic
/// minimum size.
pub const RF_CLIP_ONLY: u8 = 32;
/// With `M_POINTER`: `pointer-events: none`, and `auto`.
pub const RF_NO_HIT: u8 = 64;
pub const RF_HIT: u8 = 128;

// --- Text decoration ---------------------------------------------------------

/// A text decoration line (CSS Text Decoration 4 §2) as a style row
/// carries it (`M_DECOR`). The compiler resolves each text's lines, its
/// own element's and those its ancestors propagate to it, outermost first,
/// so a node holds every line its text draws.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Decor {
    /// The line (`DL_*`), its style (`DS_DOUBLE`, else solid), its
    /// thickness (`DT_*`, else `auto`) and an underline's position and
    /// offset (`DU_*`, else `auto`).
    pub flags: u8,
    /// `dashed`, `dotted` or `wavy` (`DASH_*`), else 0.
    pub dash: u8,
    /// The decorating box's font: its first face places and sizes the
    /// line.
    pub font: u8,
    pub color: [u8; 4],
    /// `text-decoration-thickness` (`DT_LENGTH`) and
    /// `text-underline-offset` (`DU_OFFSET`), fx.
    pub thick: i16,
    pub offset: i16,
    /// Where it is drawn, as the compiler resolved it from its font's
    /// first face (`decor_place` at a device pixel ratio of 1, which the
    /// session scales whole): its rectangle's top below the baseline, its
    /// height and one line's thickness, CSS pixels. A thickness of 0: the
    /// face has no room for lines, and none is drawn.
    pub place: [i16; 3],
}

/// Most decoration lines one text draws, and most distinct lines a tree
/// holds (the compiler refuses a document past either).
pub const MAX_LINES: usize = 4;
pub const MAX_DECORS: usize = 32;

/// Most inline boxes and atomic inlines one block of text places
/// (`inline::place_runs`; an atomic inline's own boxes are not counted):
/// the compiler refuses a block with more.
pub const MAX_RUNS: usize = 64;

/// Most blocks of text one in another's atomic inline (`layout.rs`
/// `paint` holds each while its lines paint): the compiler refuses more.
pub const MAX_HELD: usize = 8;

/// Most blocks of text one tree lays out beside floats (`layout.rs`
/// `Tree::wraps`): the compiler refuses more.
pub const MAX_WRAPS: usize = 8;

/// Most boxes one layout finds clearance separating their top margin from
/// their parent's (`layout.rs` `Tree::sep`): the compiler refuses more.
pub const MAX_SEPS: usize = 4;

pub const DECOR0: Decor = Decor {
    flags: 0,
    dash: 0,
    font: 0,
    color: [0; 4],
    thick: 0,
    offset: 0,
    place: [0; 3],
};
pub const DL_UNDER: u8 = 1;
pub const DL_OVER: u8 = 2;
pub const DL_THROUGH: u8 = 3;
pub const DL_LINE: u8 = 3;
pub const DS_DOUBLE: u8 = 4;
pub const DT_FROM_FONT: u8 = 8;
pub const DT_LENGTH: u8 = 16;
pub const DU_OFFSET: u8 = 32;
pub const DU_UNDER: u8 = 64;
pub const DU_FROM_FONT: u8 = 128;

/// A face's metrics that place decoration lines, in font units: units per
/// em; ascent and descent (both positive), `OS/2`'s typo metrics
/// (`USE_TYPO_METRICS`) or else `hhea`'s; `post`'s underline position and
/// thickness; `OS/2`'s strikeout position and size and x-height.
#[derive(Clone, Copy, Default)]
pub struct LineMetrics {
    pub upem: i32,
    pub ascent: i32,
    pub descent: i32,
    pub typo: bool,
    pub ul_pos: i32,
    pub ul_size: i32,
    pub so_pos: i32,
    pub so_size: i32,
    pub x_height: i32,
}

/// One device pixel with 22 fraction bits, where FreeType's 16.16 scale
/// times a font unit lands: decoration metrics are worked in it.
pub const Q: i64 = 1 << 22;

/// `floor(v + 0.5)` of `v` (`Q`), in whole pixels.
const fn qround(v: i64) -> i64 {
    (v + Q / 2) >> 22
}

/// Where decoration line `d` is drawn, as the reference browser on Linux draws it
/// (`gfxFT2FontBase::InitMetricsFromPlatform`, `gfxFont::SanitizeMetrics`,
/// the reference browser's decoration line offset and thickness,
/// its decoration rectangle), with its font's
/// first face's metrics `m` at `size` (fx, device pixels) and its lengths
/// at device pixel ratio `k` (eighths): its rectangle's top below the
/// baseline in whole device pixels (up is negative), its height, and one
/// line's thickness (a double line is two, at the rectangle's top and
/// bottom); and the band, `Q` down from the baseline, that a glyph's ink
/// must keep out of for `text-decoration-skip-ink` to skip nothing
/// (`GetPositioning`). `None`: the face has no room for lines.
pub fn decor_place(
    d: &Decor,
    m: &LineMetrics,
    size: i32,
    k: i32,
) -> Option<(i32, i32, i32, i64, i64)> {
    let upem = m.upem.max(1) as i64;
    // FreeType's y scale, FT_DivFix: 16.16 of a 26.6 pixel a unit.
    let ys = (((size as i64) << 16) + upem / 2) / upem;
    let px = |u: i32| u as i64 * ys;
    let em = (size as i64) << 16;
    // gfxFont rounds the ascent and descent up, from 1/1024 px; typo
    // metrics are rounded to nearest first.
    let up = |v: i64| (((v + (1 << 11)) >> 12) + 1023) >> 10;
    let (asc, desc) = if m.typo {
        (qround(px(m.ascent)), qround(px(m.descent)))
    } else {
        (up(px(m.ascent)), up(px(m.descent)))
    };
    if asc < 1 {
        return None;
    }
    // The underline: `post`'s position (its top), else FreeType's (its
    // middle); else a 14th of the em, an em's 14th down.
    let ft = m.ul_pos - m.ul_size / 2;
    let (mut s, mut u) = if ft != 0 && m.ul_size != 0 {
        let s = px(m.ul_size);
        (
            s,
            if m.ul_pos != 0 {
                px(m.ul_pos)
            } else {
                px(ft) + s / 2
            },
        )
    } else {
        (em / 14, -(em / 14))
    };
    // The strikeout, snapped to whole pixels about its middle.
    let (so, ss) = if m.so_size != 0 && m.so_pos != 0 {
        (px(m.so_pos), px(m.so_size))
    } else {
        (em * 409 / 2048 + s / 2, s)
    };
    let mut ssn = qround(ss).max(1);
    let mut so = qround(so - (ss - ssn * Q) / 2) * Q;
    if so == 0 {
        so = if m.x_height > 0 {
            px(m.x_height)
        } else {
            asc * Q * 56 / 100
        } / 2;
    }
    s = s.max(Q);
    u = u.min(-Q);
    let dq = desc * Q;
    if s - u > dq {
        if s > dq {
            s = dq.max(Q);
        }
        u = s - dq;
    }
    let mut half = (ssn + 1) / 2;
    if half * Q + so > asc * Q {
        if ssn > asc {
            ssn = asc.max(1);
            half = (ssn + 1) / 2;
        }
        so = (half * Q).max(asc * Q / 2);
    }
    s = s.min(asc * Q);
    let line = d.flags & DL_LINE;
    let def = if line == DL_THROUGH { ssn * Q } else { s };
    let len = |v: i16| ((v as i64 * k as i64 + 4) >> 3) << 16;
    // `SnapBorderWidth`: whole pixels, down, but at least one.
    let snap = |v: i64| if v <= 0 { 0 } else { (v / Q).max(1) };
    let t = match d.flags & (DT_FROM_FONT | DT_LENGTH) {
        DT_FROM_FONT => snap(s),
        DT_LENGTH => snap(len(d.thick)),
        _ => snap(def),
    };
    let lt = t.max(1);
    let dlt = qround(def).max(1);
    let o = len(d.offset);
    let set = d.flags & DU_OFFSET != 0;
    let off = match line {
        DL_UNDER if d.flags & DU_FROM_FONT != 0 => u - if set { o } else { 0 },
        DL_UNDER if d.flags & DU_UNDER != 0 => -dq - if set { o } else { -u / 2 },
        DL_UNDER if set => -o,
        DL_UNDER => u.min(-em / 16),
        DL_OVER => asc * Q,
        _ => so,
    };
    // A wave is three thicknesses high, four past 2px (the reference engine's
    // a text decoration never lifts).
    let h = if d.flags & DS_DOUBLE != 0 {
        2 * lt + (lt + 1) / 2
    } else if d.dash == DASH_WAVY {
        lt * if lt > 2 { 4 } else { 3 }
    } else {
        lt
    };
    let at = match line {
        DL_UNDER => off,
        DL_OVER => off - dlt * Q + h * Q,
        _ => off - lt * Q + ((h + 1) / 2).max(lt) * Q + (lt - dlt) * Q / 2,
    };
    let css = Q * k as i64 / 8;
    let pad = if t * Q > css {
        (t * Q / 4).min(css * 3 / 4)
    } else {
        0
    };
    let (top, bot) = if line == DL_OVER {
        (def - off - h * Q, def - off)
    } else {
        (-off, h * Q - off)
    };
    Some((
        -qround(at) as i32,
        h as i32,
        lt as i32,
        top - pad,
        bot + pad,
    ))
}

// --- Expressions -------------------------------------------------------------
//
// Postfix bytecode over an i32 stack, ending at `X_END`. Comparisons and
// logic give 0 or 1.

pub const X_END: u8 = 0x00;
/// Followed by an i32.
pub const X_CONST: u8 = 0x01;
/// Followed by a model key (u32): that int.
pub const X_INT: u8 = 0x02;
/// The current item's index in the innermost template.
pub const X_INDEX: u8 = 0x03;
/// The surface's width and height in CSS px, for `@media`.
pub const X_WIDTH: u8 = 0x04;
pub const X_HEIGHT: u8 = 0x05;
pub const X_EQ: u8 = 0x10;
pub const X_NE: u8 = 0x11;
pub const X_LT: u8 = 0x12;
pub const X_LE: u8 = 0x13;
pub const X_GT: u8 = 0x14;
pub const X_GE: u8 = 0x15;
pub const X_AND: u8 = 0x20;
pub const X_OR: u8 = 0x21;
pub const X_NOT: u8 = 0x22;
pub const X_ADD: u8 = 0x30;
pub const X_SUB: u8 = 0x31;
/// Remainder, never negative; by zero gives 0.
pub const X_MOD: u8 = 0x32;
pub const X_NEG: u8 = 0x33;

/// Deepest expression stack an image may need.
pub const X_STACK: usize = 8;

/// FNV-1a, as model keys and command verbs are named (`model::key`).
pub const fn fnv(name: &[u8]) -> u32 {
    let mut h: u32 = 0x811c_9dc5;
    let mut i = 0;
    while i < name.len() {
        h ^= name[i] as u32;
        h = h.wrapping_mul(0x0100_0193);
        i += 1;
    }
    h
}

/// The key of item `index`'s image named `base` (`data-image="cover:$index"`
/// names `fnv("cover")`).
pub const fn indexed_image(base: u32, index: u32) -> u32 {
    base ^ index.wrapping_mul(0x9E37_79B9) | 1
}

pub fn u16_at(b: &[u8], o: usize) -> u16 {
    match b.get(o..o + 2) {
        Some(&[x, y]) => u16::from_le_bytes([x, y]),
        _ => 0,
    }
}

pub fn u32_at(b: &[u8], o: usize) -> u32 {
    match b.get(o..o + 4) {
        Some(&[x, y, z, w]) => u32::from_le_bytes([x, y, z, w]),
        _ => 0,
    }
}

// --- Reading -----------------------------------------------------------------

/// The record of capacities in image `b` (`H_CAPACITIES`), of which a
/// reader may hold only the start: a little-endian u32 each.
pub fn capacities(b: &[u8]) -> &[u8; 4 * CAPACITIES] {
    let r = b.get(H_CAPACITIES..).and_then(|r| r.first_chunk());
    r.unwrap_or(&[0; 4 * CAPACITIES])
}

/// A validated image.
#[derive(Clone, Copy)]
pub struct Doc<'a> {
    b: Slice<'a, u8>,
    nodes: usize,
    node_count: usize,
    list: usize,
    row_count: usize,
    rows: usize,
    rows_len: usize,
    exprs: usize,
    exprs_len: usize,
    strings: usize,
    strings_len: usize,
    fonts: usize,
    fonts_len: usize,
    pictures: usize,
    pictures_len: usize,
    vectors: usize,
    vectors_len: usize,
    media: usize,
    media_len: usize,
}

/// Why an image was refused.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Invalid {
    Magic,
    Bounds,
}

impl<'a> Doc<'a> {
    /// Check the header and that every section lies inside `b`.
    pub fn parse(b: &'a [u8]) -> Result<Doc<'a>, Invalid> {
        if b.len() < HEADER || b[..4] != MAGIC {
            return Err(Invalid::Magic);
        }
        let d = Doc {
            b: Slice(b),
            nodes: u32_at(b, H_NODES) as usize,
            node_count: u16_at(b, H_NODE_COUNT) as usize,
            list: u32_at(b, H_ROW_LIST) as usize,
            row_count: u16_at(b, H_ROW_COUNT) as usize,
            rows: u32_at(b, H_ROWS) as usize,
            rows_len: u32_at(b, H_ROWS_LEN) as usize,
            exprs: u32_at(b, H_EXPRS) as usize,
            exprs_len: u32_at(b, H_EXPRS_LEN) as usize,
            strings: u32_at(b, H_STRINGS) as usize,
            strings_len: u32_at(b, H_STRINGS_LEN) as usize,
            fonts: u32_at(b, H_FONTS) as usize,
            fonts_len: u32_at(b, H_FONTS_LEN) as usize,
            pictures: u32_at(b, H_PICTURES) as usize,
            pictures_len: u32_at(b, H_PICTURES_LEN) as usize,
            vectors: u32_at(b, H_VECTORS) as usize,
            vectors_len: u32_at(b, H_VECTORS_LEN) as usize,
            media: u32_at(b, H_MEDIA) as usize,
            media_len: u32_at(b, H_MEDIA_LEN) as usize,
        };
        let sections = [
            (d.nodes, d.node_count * NODE),
            (d.list, d.row_count * 2),
            (d.rows, d.rows_len),
            (d.exprs, d.exprs_len),
            (d.strings, d.strings_len),
            (d.fonts, d.fonts_len),
            (d.pictures, d.pictures_len),
            (d.vectors, d.vectors_len),
            (d.media, d.media_len),
        ];
        let outside = |&(off, len): &(usize, usize)| off.saturating_add(len) > b.len();
        if d.node_count == 0 || sections.iter().any(outside) {
            return Err(Invalid::Bounds);
        }
        // The media table holds what its count says, its strings inside
        // the strings.
        let (nm, nr) = (d.media_count(), d.resource_count());
        if nm > MAX_MEDIA
            || nr > MAX_RESOURCES
            || ((nm > 0 || nr > 0) && d.media_len < 4 + nm * MEDIA + nr * RESOURCE)
        {
            return Err(Invalid::Bounds);
        }
        for k in 0..nm {
            let m = d.media + 4 + k * MEDIA;
            if !d.has_string(m + 4, m + 8)
                || !d.has_string(m + 10, m + 14)
                || d.b[m + 1] as usize + d.b[m + 2] as usize > nr
            {
                return Err(Invalid::Bounds);
            }
        }
        for k in 0..nr {
            let r = d.media + 4 + nm * MEDIA + k * RESOURCE;
            if !d.has_string(r + 4, r + 8) || !d.has_string(r + 10, r + 14) {
                return Err(Invalid::Bounds);
            }
        }
        if !d.pictures().valid() || !d.pictures().v.valid() {
            return Err(Invalid::Bounds);
        }
        // The font table holds what its counts say, and every font names
        // faces the table has.
        let (faces, fonts) = (d.face_count(), d.font_count());
        if faces > MAX_FACES || fonts > MAX_FONTS || d.fonts_len < 4 + faces * 32 + fonts * FONT {
            return Err(Invalid::Bounds);
        }
        for k in 0..fonts {
            let f = d.font(k);
            if f.faces.iter().any(|&x| x != NO_FACE && x as usize >= faces) {
                return Err(Invalid::Bounds);
            }
        }
        // Every node's subtree, rows and literal text must lie inside the
        // image, so instantiation needs no further checks.
        for i in 0..d.node_count {
            let n = d.nodes + i * NODE;
            let end = u16_at(b, n + N_END) as usize;
            let first = u16_at(b, n + N_FIRST_ROW) as usize;
            let rows = d.b[n + N_ROW_COUNT] as usize;
            if end <= i || end > d.node_count || first + rows > d.row_count {
                return Err(Invalid::Bounds);
            }
            let src = d.b[n + N_SOURCE];
            if d.b[n + N_KIND] == K_IMAGE
                && (src == IMG_PICTURE || src == IMG_RASTER)
                && (u32_at(b, n + N_IMAGE) as usize >= d.pictures().count()
                    || src == IMG_RASTER && u32_at(b, n + N_NAT_W) as usize >= nr)
            {
                return Err(Invalid::Bounds);
            }
            if d.b[n + N_KIND] != K_IMAGE
                && d.b[n + N_TEXT_KIND] == T_STATIC
                && !d.has_string(n + N_TEXT, n + N_TEXT_LEN)
            {
                return Err(Invalid::Bounds);
            }
        }
        if u16_at(b, d.nodes + N_END) as usize != d.node_count {
            return Err(Invalid::Bounds);
        }
        // Every row the list names lies inside the rows.
        let mut row = STYLE0;
        for i in 0..d.row_count {
            let off = u16_at(b, d.list + 2 * i) as usize;
            if off > d.rows_len || row.read(&d.b[d.rows + off..d.rows + d.rows_len]).is_none() {
                return Err(Invalid::Bounds);
            }
        }
        Ok(d)
    }

    /// Whether the string whose offset (u32) is at byte `at` of the image
    /// and length (u16) at `len` lies inside the strings.
    #[inline(never)]
    fn has_string(&self, at: usize, len: usize) -> bool {
        let off = u32_at(&self.b, at) as usize;
        off + u16_at(&self.b, len) as usize <= self.strings_len
    }

    pub fn clear(&self) -> [u8; 4] {
        let o = H_CLEAR;
        [self.b[o], self.b[o + 1], self.b[o + 2], self.b[o + 3]]
    }

    pub fn focus(&self) -> [u8; 4] {
        let o = H_FOCUS;
        [self.b[o], self.b[o + 1], self.b[o + 2], self.b[o + 3]]
    }

    /// The focus ring's width in fx.
    pub fn focus_width(&self) -> i32 {
        u32_at(&self.b, H_FOCUS_WIDTH) as i32
    }

    /// The id of the tier profile the image was compiled for.
    pub fn profile(&self) -> u8 {
        self.b[H_PROFILE]
    }

    /// The capabilities the document needs (`profile::CAP_*`).
    pub fn needs(&self) -> u32 {
        u32_at(&self.b, H_NEEDS)
    }

    /// What the document needs of capacity `k` (`H_CAPACITIES`).
    pub fn capacity(&self, k: usize) -> u32 {
        u32_at(&self.b, H_CAPACITIES + 4 * k)
    }

    /// The capacities whose figure is a floor (`H_OPEN`).
    pub fn open_capacities(&self) -> u32 {
        u32_at(&self.b, H_OPEN)
    }

    /// What the document needs of each capacity (`H_CAPACITIES`).
    pub fn capacities(&self) -> &[u8; 4 * CAPACITIES] {
        capacities(self.b.0)
    }

    /// The viewport's overflow (`VP_*`).
    pub fn viewport(&self) -> u8 {
        self.b[H_VIEWPORT]
    }

    /// `html`'s margins, padding and border (`H_ROOT_MARGIN`).
    pub fn root_margin(&self) -> [i32; 4] {
        let m = |k: usize| u32_at(&self.b, H_ROOT_MARGIN + 4 * k) as i32;
        [m(0), m(1), m(2), m(3)]
    }

    /// A paged document's page box and margins and its page count
    /// (`H_PAGE`); a count of 0 for one compiled for a screen.
    pub fn pages(&self) -> ([i32; 6], usize) {
        let mut g = [0i32; 6];
        for (k, v) in g.iter_mut().enumerate() {
            *v = u32_at(&self.b, H_PAGE + 4 * k) as i32;
        }
        (g, (u16_at(&self.b, H_PAGE_COUNT) as usize).min(MAX_PAGES))
    }

    /// The first node of part `k` of the pages (`H_PAGES`; 0 for the
    /// first part): the box its first page begins with.
    pub fn page_start(&self, k: usize) -> usize {
        u16_at(&self.b, u32_at(&self.b, H_PAGES) as usize + 4 * k) as usize
    }

    /// The box (as `pages`') of the pages of part `k`, or with `first`
    /// the document's first page's.
    pub fn page_box(&self, k: usize, first: bool) -> [i32; 6] {
        let at = u32_at(&self.b, H_PAGES) as usize;
        let n = self.pages().1;
        let e = if first { 4 * n } else { 4 * k + 2 };
        let i = u16_at(&self.b, at + e);
        let o = at + 4 * n + 4 + 24 * i as usize;
        let mut g = [0i32; 6];
        for (j, v) in g.iter_mut().enumerate() {
            *v = u32_at(&self.b, o + 4 * j) as i32;
        }
        g
    }

    /// The nodes of the monolithic boxes (CSS Fragmentation 3 §4.4:
    /// `contain: size`), `NONE` past the last (`H_PAGES`).
    pub fn page_mono(&self) -> [u16; MAX_MONO] {
        let at = u32_at(&self.b, H_PAGES) as usize;
        let n = self.pages().1;
        let o = at + 4 * n + 4 + 24 * u16_at(&self.b, at + 4 * n + 2) as usize;
        let k = (u16_at(&self.b, o) as usize).min(MAX_MONO);
        let mut m = [u16::MAX; MAX_MONO];
        for (j, v) in m[..k].iter_mut().enumerate() {
            *v = u16_at(&self.b, o + 2 + 2 * j);
        }
        m
    }

    pub fn node(&self, i: usize) -> &'a [u8; NODE] {
        let o = self.nodes + i * NODE;
        match self.b.0.get(o..).and_then(|n| n.first_chunk()) {
            Some(n) => n,
            None => fixed::out_of_range(),
        }
    }

    /// Row `i` of the row list: its condition and fields (`parse` has
    /// checked that every row decodes).
    pub fn row(&self, i: usize) -> (u16, Style) {
        let mut s = STYLE0;
        (self.read_row(i, &mut s), s)
    }

    /// Row `i` read into `s` (`Style::read`): its condition.
    pub fn read_row(&self, i: usize, s: &mut Style) -> u16 {
        let o = self.rows + u16_at(&self.b, self.list + 2 * i) as usize;
        match s.read(&self.b[o..self.rows + self.rows_len]) {
            Some((cond, _)) => cond,
            None => {
                s.mask = 0;
                0
            }
        }
    }

    /// Row `i`'s timing payload (`M_TIME`): its records, or none.
    pub fn timed(&self, i: usize) -> &'a [u8] {
        let o = self.rows + u16_at(&self.b, self.list + 2 * i) as usize;
        match Style::decode(&self.b[o..self.rows + self.rows_len]) {
            Some((_, s, _)) if s.mask & M_TIME != 0 => {
                let p = o + s.time as usize;
                let n = u16_at(&self.b, p) as usize;
                self.b.0.get(p + 2..p + 2 + n).unwrap_or(&[])
            }
            _ => &[],
        }
    }

    pub fn string(&self, off: usize, len: usize) -> &'a [u8] {
        let s = self.strings + off;
        self.b.at(s..s + len)
    }

    /// The glyph packs the image was compiled against.
    pub fn face_count(&self) -> usize {
        if self.fonts_len < 4 {
            return 0;
        }
        self.b[self.fonts] as usize
    }

    /// Face `k`'s pack digest: the SHA-256 of its font file.
    pub fn face_digest(&self, k: usize) -> &'a [u8] {
        let o = self.fonts + 4 + k * 32;
        self.b.at(o..o + 32)
    }

    pub fn font_count(&self) -> usize {
        if self.fonts_len < 4 {
            return 0;
        }
        self.b[self.fonts + 1] as usize
    }

    /// Font `k` (`parse` has checked it lies inside the image).
    pub fn font(&self, k: usize) -> Font {
        let o = self.fonts + 4 + self.face_count() * 32 + k * FONT;
        Font::read(self.b.get(o..).unwrap_or(&[])).unwrap_or(FONT0)
    }
}

impl<'a> Doc<'a> {
    pub fn node_count(&self) -> usize {
        self.node_count
    }

    /// The expression bytecode section.
    pub fn exprs(&self) -> &'a [u8] {
        self.b.at(self.exprs..self.exprs + self.exprs_len)
    }

    /// How many media elements the image has.
    pub fn media_count(&self) -> usize {
        if self.media_len < 4 {
            return 0;
        }
        self.b[self.media] as usize
    }

    /// Media element `k` (`k < media_count()`).
    pub fn media(&self, k: usize) -> Media<'a> {
        let m = self.media + 4 + k * MEDIA;
        let b = self.b;
        let s = |o: usize, l: usize| {
            self.string(u32_at(&b, m + o) as usize, u16_at(&b, m + l) as usize)
        };
        Media {
            flags: b[m],
            first: b[m + 1],
            sources: b[m + 2],
            name: s(4, 8),
            src: s(10, 14),
        }
    }

    /// Whether resource `k` is decoded once near the viewport (`RS_LAZY`).
    pub fn resource_lazy(&self, k: usize) -> bool {
        let r = self.media + 4 + self.media_count() * MEDIA + k * RESOURCE;
        self.b[r + 3] & RS_LAZY != 0
    }

    /// How many resources the image names.
    pub fn resource_count(&self) -> usize {
        if self.media_len < 4 {
            return 0;
        }
        self.b[self.media + 1] as usize
    }

    /// Resource `k` (`k < resource_count()`).
    pub fn resource(&self, k: usize) -> Resource<'a> {
        let r = self.media + 4 + self.media_count() * MEDIA + k * RESOURCE;
        let b = self.b;
        let s = |o: usize, l: usize| {
            self.string(u32_at(&b, r + o) as usize, u16_at(&b, r + l) as usize)
        };
        Resource {
            dest: b[r],
            scheme: b[r + 1],
            need: b[r + 2],
            url: s(4, 8),
            resolved: s(10, 14),
        }
    }

    /// The pictures section.
    pub fn pictures(&self) -> Pictures<'a> {
        Pictures {
            b: self.b.at(self.pictures..self.pictures + self.pictures_len),
            v: Vectors {
                b: self.b.at(self.vectors..self.vectors + self.vectors_len),
            },
        }
    }
}

/// Of the device pixel ratios image `b` was compiled for (eighths), the
/// nearest to `want` (ties to the larger): what a session draws at, so a
/// ratio the build does not serve is drawn at one it does and the sink
/// scales the frame. 8 (1x) when the image names none.
pub fn nearest_scale(b: &[u8], want: i32) -> i32 {
    let mut best = 0i32;
    if b.len() >= HEADER && b[..4] == MAGIC {
        for &s in &b[H_SCALES..H_SCALES + MAX_SCALES] {
            let s = s as i32;
            if s == 0 {
                break;
            }
            let (d, bd) = ((s - want).abs(), (best - want).abs());
            if best == 0 || d < bd || (d == bd && s > best) {
                best = s;
            }
        }
    }
    if best == 0 {
        8
    } else {
        best
    }
}

/// The ratio a session draws image `b` at on a surface that reports
/// `want`: the nearest it serves, or, where a frame of that ratio does not
/// fit, the largest it serves that does. When none fits, the least it
/// serves. (`fits` holds of every ratio below one it holds of.)
pub fn scale_within(b: &[u8], want: i32, fits: impl Fn(i32) -> bool) -> Result<i32, i32> {
    let near = nearest_scale(b, want);
    if fits(near) {
        return Ok(near);
    }
    let (mut best, mut least) = (0, near);
    if b.len() >= HEADER && b[..4] == MAGIC {
        for &k in &b[H_SCALES..H_SCALES + MAX_SCALES] {
            let k = k as i32;
            if k == 0 {
                break;
            }
            least = least.min(k);
            if k > best && fits(k) {
                best = k;
            }
        }
    }
    if best == 0 {
        Err(least)
    } else {
        Ok(best)
    }
}

/// The pictures section of an image `Doc::parse` has accepted, read from
/// the header alone (for each band, without parsing the image again).
pub fn pictures_of(b: &[u8]) -> Pictures<'_> {
    if b.len() < HEADER || b[..4] != MAGIC {
        return Pictures::NONE;
    }
    let section = |at: usize, len: usize| -> &[u8] {
        let (at, len) = (u32_at(b, at) as usize, u32_at(b, len) as usize);
        match at.checked_add(len) {
            Some(end) if end <= b.len() => &b[at..end],
            _ => &[],
        }
    };
    Pictures {
        b: section(H_PICTURES, H_PICTURES_LEN),
        v: Vectors {
            b: section(H_VECTORS, H_VECTORS_LEN),
        },
    }
}

/// The straight colour a `[0nnnnnnn][r g b a]` run (premultiplied) gives
/// the alpha runs after it.
pub fn run_base(p: [u8; 4]) -> [u8; 3] {
    let a = p[3] as u32;
    if a == 0 {
        return [0, 0, 0];
    }
    let un = |c: u8| {
        (c as u32 * 255 + a / 2)
            .checked_div(a)
            .unwrap_or(0)
            .min(255) as u8
    };
    [un(p[0]), un(p[1]), un(p[2])]
}

/// The premultiplied pixel an alpha run gives: `base` at alpha `a`.
pub fn run_colour(base: [u8; 3], a: u8) -> [u8; 4] {
    let m = |c: u8| ((c as u32 * a as u32 + 127) / 255) as u8;
    [m(base[0]), m(base[1]), m(base[2]), a]
}

/// The pictures an image holds (the pictures section, above).
#[derive(Clone, Copy)]
pub struct Pictures<'a> {
    pub b: &'a [u8],
    /// The same pictures as paths, where a path can draw them.
    pub v: Vectors<'a>,
}

// --- Vectors ---------------------------------------------------------------
//
// Pictures as paths: an SVG a path can draw is also
// kept as its shapes, so a session draws it at whatever ratio the surface
// has (`VideoDraw` FILL_PATH and STROKE_PATH) instead of the baked variant
// nearest it. `[pictures u16][picture packs u16][shapes u32][pack digest
// 32]`, then
// each picture's
// `[first u32][count u32]` of the shape table (count 0: baked only), then
// each shape (`VEC_SHAPE` bytes): `[path u32][path_len u32][flags u8]
// [rule u8][join u8][cap u8][fill colour][stroke colour][width i32]
// [miter u16][0 u16][0 u32]`, then the paths: each `VideoDraw`'s PATH_FX
// data, in fx of the picture's CSS size. Offsets are from the section's
// start. A shape fills and/or strokes its path (`VS_*`); a paint flagged
// current takes the element's `color` when drawn (`currentColor`). The
// stroke's width is fx; its miter limit 8.8; rule, join and cap are
// `VideoDraw`'s numbers.
//
// The same paths are the document's path pack (`VideoDraw` PATH_PACK:
// `[count u32][offset u32 × count]` then the paths, shape `i` its path
// `i + 1`), which the compiler writes as an asset of its own
// (`emit: paths`) for a consumer to hold in place; `pack digest` is that
// pack's SHA-256, what a `RES_REF` names it by.
//
// Picture packs: the header's second u16 is how many picture
// packs (`picture_pack`, PPK1, built once from a sprite by the compiler's
// `emit: pictures`) the image draws entries of; 0 for none, when nothing
// below is present. Otherwise the shape table is followed by each pack's
// SHA-256 (32 bytes, what a `RES_REF` of kind PICTURE_PACK names it by),
// then each picture's `VEC_REF` bytes: `[pack u16][0 u16][entry u32]
// [dst x, y, w, h i32 × 4]`, `pack` `NO` for a picture no pack draws, and
// `dst` the rectangle the entry's view box maps onto, fx of the picture's
// CSS size. The compiler records an entry only where it draws what the
// picture's own shapes draw; the shapes stay for consumers that do not
// hold the pack.

pub const VEC_PIC: usize = 8;
pub const VEC_REF: usize = 24;
/// Bytes before the vectors section's picture table.
pub const VEC_HEAD: usize = 40;
pub const VEC_SHAPE: usize = 32;
pub const VS_FILL: u8 = 1;
pub const VS_STROKE: u8 = 2;
pub const VS_FILL_CURRENT: u8 = 4;
pub const VS_STROKE_CURRENT: u8 = 8;
/// Not a path: the picture's program, `VideoDraw` records in fx
/// of the picture's CSS size, its last entry. The picture's other entries
/// are then paths alone (no flags), which the program's FILL_PATH,
/// STROKE_PATH, STROKE_PATH_DASHED and CLIP_PATH records name by their
/// index among the picture's entries; a session draws it under a
/// TRANSFORM placing the picture, its first record (CURRENT_COLOR) given
/// the element's colour. Its fill bytes are what it holds live at once:
/// SAVE levels (groups among them), groups, masks and clip paths.
pub const VS_PROG: u8 = 16;
/// On `VS_PROG`: its records end at its width (bytes), and SMIL's
/// animated slots follow them (`anim::smil`); where a shape's stroke
/// colour is, a u32: when the last slot stops changing (ms on the
/// document timeline, `u32::MAX` never), so a session asks for frames
/// until then.
pub const VS_SMIL: u8 = 32;
/// A SMIL slot's kind (`anim::smil`): comps written as bytes (1 to
/// `SK_BYTES`), or a transform function.
pub const SK_BYTES: u8 = 4;
pub const SK_TRANSLATE: u8 = 5;
pub const SK_SCALE: u8 = 6;
pub const SK_ROTATE: u8 = 7;
pub const SK_SKEW_X: u8 = 8;
pub const SK_SKEW_Y: u8 = 9;
pub const SK_MOTION: u8 = 10;
/// `flags`: calcMode (discrete, linear or spline), then the parts present.
pub const SC_LINEAR: u8 = 1;
pub const SC_SPLINE: u8 = 2;
pub const SF_FREEZE: u8 = 4;
pub const SF_ACC: u8 = 8;

/// The vectors section.
#[derive(Clone, Copy)]
pub struct Vectors<'a> {
    pub b: &'a [u8],
}

/// One shape: its path's bytes and its paint.
#[derive(Clone, Copy)]
pub struct VecShape<'a> {
    pub path: &'a [u8],
    pub flags: u8,
    pub rule: u8,
    pub join: u8,
    pub cap: u8,
    pub fill: [u8; 4],
    pub stroke: [u8; 4],
    pub width: i32,
    pub miter: u16,
}

impl<'a> Vectors<'a> {
    fn count(&self) -> usize {
        u16_at(self.b, 0) as usize
    }

    fn total(&self) -> usize {
        u32_at(self.b, 4) as usize
    }

    /// The SHA-256 of the document's path pack (`emit: paths`).
    pub fn pack_digest(&self) -> Option<[u8; 32]> {
        let d = self.b.get(8..40)?;
        let mut out = [0u8; 32];
        for (o, b) in out.iter_mut().zip(d) {
            *o = *b;
        }
        Some(out)
    }

    /// Picture packs the image names.
    fn packs(&self) -> usize {
        if self.b.len() < VEC_HEAD {
            return 0;
        }
        u16_at(self.b, 2) as usize
    }

    /// Where the pack digests start.
    fn refs_at(&self) -> usize {
        VEC_HEAD + self.count() * VEC_PIC + self.total() * VEC_SHAPE
    }

    /// The SHA-256 of picture pack `p`.
    pub fn picture_pack(&self, p: usize) -> Option<[u8; 32]> {
        if p >= self.packs() {
            return None;
        }
        let o = self.refs_at() + p * 32;
        self.b.get(o..o + 32)?.try_into().ok()
    }

    /// The picture pack entry that draws picture `id`: its pack, entry and
    /// destination (fx of the picture's CSS size).
    pub fn pack_ref(&self, id: usize) -> Option<(u16, u32, [i32; 4])> {
        let n = self.packs();
        if n == 0 || id >= self.count() {
            return None;
        }
        let o = self.refs_at() + n * 32 + id * VEC_REF;
        let b = self.b.get(o..o + VEC_REF)?;
        let pack = u16_at(b, 0);
        if pack as usize >= n {
            return None;
        }
        let at = |k: usize| u32_at(b, 8 + 4 * k) as i32;
        Some((pack, u32_at(b, 4), [at(0), at(1), at(2), at(3)]))
    }

    /// Picture `id`'s shapes, `first .. first + count` (count 0: none).
    pub fn shapes(&self, id: usize) -> (usize, usize) {
        if self.b.is_empty() || id >= self.count() {
            return (0, 0);
        }
        let o = VEC_HEAD + id * VEC_PIC;
        (u32_at(self.b, o) as usize, u32_at(self.b, o + 4) as usize)
    }

    /// Shape `i`.
    pub fn shape(&self, i: usize) -> Option<VecShape<'a>> {
        if i >= self.total() {
            return None;
        }
        let o = VEC_HEAD + self.count() * VEC_PIC + i * VEC_SHAPE;
        let b = self.b;
        let at = u32_at(b, o) as usize;
        let len = u32_at(b, o + 4) as usize;
        let path = b.get(at..at.checked_add(len)?)?;
        // Its bytes 8 .. 20 (out of range is a fault, as it was by byte).
        let r: &[u8; 12] = match b.get(o + 8..).and_then(|r| r.first_chunk()) {
            Some(r) => r,
            None => fixed::out_of_range(),
        };
        Some(VecShape {
            path,
            flags: r[0],
            rule: r[1],
            join: r[2],
            cap: r[3],
            fill: [r[4], r[5], r[6], r[7]],
            stroke: [r[8], r[9], r[10], r[11]],
            width: u32_at(b, o + 20) as i32,
            miter: u16_at(b, o + 24),
        })
    }

    /// Every table lies inside the section and every shape's path too.
    fn valid(&self) -> bool {
        if self.b.is_empty() {
            return true;
        }
        if self.b.len() < VEC_HEAD {
            return false;
        }
        let (n, total) = (self.count(), self.total());
        let refs = self.packs();
        let tables = VEC_HEAD
            + n * VEC_PIC
            + total * VEC_SHAPE
            + if refs > 0 { refs * 32 + n * VEC_REF } else { 0 };
        if self.b.len() < tables {
            return false;
        }
        (0..n).all(|k| {
            let (first, count) = self.shapes(k);
            first.checked_add(count).is_some_and(|e| e <= total)
        }) && (0..total).all(|i| self.shape(i).is_some())
    }
}

/// One variant of a picture: its size in device pixels and its rows.
#[derive(Clone, Copy)]
pub struct Picture<'a> {
    pub w: usize,
    pub h: usize,
    b: &'a [u8],
    rows: usize,
}

impl<'a> Pictures<'a> {
    pub const NONE: Pictures<'static> = Pictures {
        b: &[],
        v: Vectors { b: &[] },
    };

    pub fn count(&self) -> usize {
        u16_at(self.b, 0) as usize
    }

    fn variants(&self) -> usize {
        u16_at(self.b, 2) as usize
    }

    /// Picture `id`'s CSS size, in fx.
    pub fn size(&self, id: usize) -> (i32, i32) {
        let o = 4 + id * PIC;
        (u32_at(self.b, o) as i32, u32_at(self.b, o + 4) as i32)
    }

    fn variant(&self, k: usize) -> (usize, u8, Picture<'a>) {
        let o = 4 + self.count() * PIC + k * VARIANT;
        let b = self.b;
        (
            u16_at(b, o) as usize,
            b.get(o + 2).copied().unwrap_or(0),
            Picture {
                w: u16_at(b, o + 4) as usize,
                h: u16_at(b, o + 6) as usize,
                b,
                rows: u32_at(b, o + 8) as usize,
            },
        )
    }

    /// Picture `id` drawn for device scale `k`: that scale's variant, else
    /// the largest below it, else the smallest.
    pub fn get(&self, id: usize, k: i32) -> Option<Picture<'a>> {
        let mut best: Option<(u8, Picture<'a>)> = None;
        for v in 0..self.variants() {
            let (pic, scale, p) = self.variant(v);
            if pic != id {
                continue;
            }
            let better = match best {
                None => true,
                Some((s, _)) => {
                    let (s, scale) = (s as i32, scale as i32);
                    if scale <= k {
                        s > k || scale > s
                    } else {
                        s > k && scale < s
                    }
                }
            };
            if better {
                best = Some((scale, p));
            }
        }
        best.map(|(_, p)| p)
    }

    /// Every table entry and row lies inside the section, and every row's
    /// runs add up to its width.
    fn valid(&self) -> bool {
        let b = self.b;
        if b.is_empty() {
            return true;
        }
        let (n, nv) = (self.count(), self.variants());
        if b.len() < 4 + n * PIC + nv * VARIANT {
            return false;
        }
        for v in 0..nv {
            let (pic, _, p) = self.variant(v);
            if pic >= n || p.rows + p.h * 4 > b.len() {
                return false;
            }
            for y in 0..p.h {
                let mut o = u32_at(b, p.rows + y * 4) as usize;
                let mut x = 0;
                while x < p.w {
                    let Some(&t) = b.get(o) else {
                        return false;
                    };
                    let size = if t & 0x80 != 0 { 2 } else { 5 };
                    if o + size > b.len() {
                        return false;
                    }
                    x += (t & 0x7F) as usize + 1;
                    o += size;
                }
                if x != p.w {
                    return false;
                }
            }
        }
        true
    }
}

impl<'a> Picture<'a> {
    /// Row `y`'s runs: `[count][r g b a]` from its start.
    pub fn row(&self, y: usize) -> &'a [u8] {
        let o = u32_at(self.b, self.rows + y * 4) as usize;
        self.b.get(o..).unwrap_or(&[])
    }
}
