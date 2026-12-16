//! Capabilities and capacities: what a session can do, what it holds, and
//! what a document needs of both.
//!
//! A capability (`CAP_*`) is something a build has code for or has not. It
//! is fixed when the module is built, by the features of its variant
//! (`built.rs`). A capacity (`C_*`) is how much of something an instance
//! holds. Its graph states it, as a param of `prism_session` (`tables.rs`);
//! of one it does not state, a session on a host holds `HOST`'s.
//!
//! The compiler checks a document against the capability set its `session`
//! param names and the capacities its `capacities` param states (`HOST`'s, of
//! what it does not), and records in the image what the document needs of
//! each. A session admits an image when it has every capability and holds
//! every capacity the image records (`admit`), and refuses it naming what it
//! lacks. So an image runs wherever there is enough for it, whatever it was
//! compiled for: a kiosk with sound and no tables, and a panel with tables
//! and no sound, each refuse only the documents that use what they lack.
//!
//! Self-contained, with no pointer fields, so a position-independent module
//! can hold it.

/// What a build can do at all, as bits of what it has (`built::CAPS`) and of
/// what an image needs (`document::H_NEEDS`). A capability a build lacks is
/// compiled out of it.
///
/// - `CAP_TABLES`: lays out tables (`table.rs`).
/// - `CAP_TEXT`: draws text from glyph packs.
/// - `CAP_COMPILES`: takes its document while it runs from a compiler
///   module wired to it (`prism_compile` serving the graph, which the
///   session calls over `exchange`, `call.rs`), not only an image compiled
///   at build time. The compiler is never in the session: the capability
///   is the requesting side and room for a second image while one is
///   received.
/// - `CAP_MEDIA`: `<audio>` and `<video src>` as element state, with a
///   decoder in the graph.
/// - `CAP_SCRIPT`: runs a document's script.
/// - `CAP_CELLS`: draws to a character-cell grid.
/// - `CAP_ANIMATIONS`: runs CSS animations and transitions on the
///   document timeline (`anim.rs`).
/// - `CAP_SHAPING`: shapes the scripts of the complex shapers (Arabic,
///   Indic, the Universal Shaping Engine: `shapers.rs`).
/// - `CAP_NESTED`, `CAP_EMBED`: an `<iframe>`'s document; `<object>` and
///   `<embed>`. Every build shows them, compiled into the image as the
///   boxes they are, so no image records either as a need. The bits are
///   kept, and claimed, for images that did.
/// - `CAP_PAGED`: an image laid out in pages (`@page`, forced breaks),
///   which the CLI and the WPT runner draw a page at a time.
/// - `CAP_RASTER`: draws decoded pixels: a raster image, a background or
///   mask image, and `background-clip` (a background layer too).
/// - `CAP_FALLBACK`: loads more than one glyph pack.
/// - `CAP_FLOAT_WRAP`: wraps lines of text beside floats.
/// - `CAP_BIDI_LAYOUT`: mirrors right-to-left flex, grid and table
///   containers, scrolls right-to-left ones, and places boxes, atomic
///   inlines and line breaks in a reordered paragraph, or a long one.
/// - `CAP_SNAP`: snaps scrolls.
/// - `CAP_GROUPS`: masks, and `clip-path`'s reference boxes.
/// - `CAP_SMIL`: runs a picture's SVG animations (with `CAP_ANIMATIONS`).
/// - `CAP_RUN_PICTURES`: colour glyphs that are pictures (COLR), drawn
///   from their pack as the frame is.
///
/// What a build's features hold and no document can ask for has no bit:
/// the accessibility tree (`access`) is asked for by a graph's wiring,
/// and a build without it has no port to wire.
pub const CAP_TABLES: u32 = 1 << 0;
pub const CAP_TEXT: u32 = 1 << 1;
pub const CAP_COMPILES: u32 = 1 << 2;
pub const CAP_MEDIA: u32 = 1 << 3;
pub const CAP_SCRIPT: u32 = 1 << 4;
pub const CAP_CELLS: u32 = 1 << 5;
pub const CAP_ANIMATIONS: u32 = 1 << 6;
pub const CAP_SHAPING: u32 = 1 << 7;
pub const CAP_NESTED: u32 = 1 << 8;
pub const CAP_EMBED: u32 = 1 << 9;
pub const CAP_PAGED: u32 = 1 << 10;
pub const CAP_RASTER: u32 = 1 << 11;
pub const CAP_FALLBACK: u32 = 1 << 12;
pub const CAP_FLOAT_WRAP: u32 = 1 << 13;
pub const CAP_BIDI_LAYOUT: u32 = 1 << 14;
pub const CAP_SNAP: u32 = 1 << 15;
pub const CAP_GROUPS: u32 = 1 << 16;
pub const CAP_SMIL: u32 = 1 << 17;
pub const CAP_RUN_PICTURES: u32 = 1 << 18;
/// How many capabilities have a bit.
const CAPABILITIES: usize = 19;
// Each capability's name, in bit order, then each capacity's an image
// records, in the record's order (`C_*`): a table of offsets, not pointers,
// so a position-independent module can hold it.
fluxor_rt::name_table!(
    NAMES = [
        b"tables",
        b"text",
        b"compiles",
        b"media",
        b"script",
        b"cells",
        b"animations",
        b"shaping",
        b"nested",
        b"embed",
        b"paged",
        b"raster",
        b"fallback",
        b"float_wrap",
        b"bidi_layout",
        b"snap",
        b"groups",
        b"smil",
        b"run_pictures",
        b"max_nodes",
        b"max_text",
        b"max_ext",
        b"max_splits",
        b"max_flex",
        b"max_floats",
        b"max_depth",
        b"max_ops",
        b"max_glyphs",
        b"gradient_stops",
        b"effect_entries",
        b"max_items",
        b"item_text",
        b"max_faces",
        b"text_fonts",
        b"max_shaped",
        b"segment",
        b"max_images",
        b"image_side",
        b"max_media",
        b"doc_bytes"
    ]
);

/// The name of the lowest capability in `bits`, as a refusal gives it.
pub fn cap_name(bits: u32) -> &'static [u8] {
    name_at(bits.trailing_zeros() as usize)
}

/// The name of capacity `C_*`, as a refusal gives it: the
/// param of `prism_session` that states it.
pub fn capacity_name(k: usize) -> &'static [u8] {
    name_at(CAPABILITIES + k)
}

#[inline(never)]
fn name_at(i: usize) -> &'static [u8] {
    NAMES.get(i)
}

// What an image records of each capacity its document needs
// (`document::H_CAPACITIES`, a u32 each, in this order), at its templates'
// `data-max` bounds; how the compiler measures each is in
// `prism_compile/compile.rs` (`emit`).

/// Nodes one tree holds (`layout.rs`).
pub const C_NODES: usize = 0;
/// Text bytes over all its text nodes.
pub const C_TEXT: usize = 1;
/// Its nodes with edges or limits.
pub const C_EXT: usize = 2;
/// Blocks of text with a background or border of their own, in block flows,
/// that paint their box and their text apart (CSS 2.1 Appendix E:
/// backgrounds first, then text): each takes a second paint-order entry.
pub const C_SPLITS: usize = 3;
/// Items in one flex container.
pub const C_FLEX: usize = 4;
/// Floats in one formatting context. Layout works in one table of these and
/// one of flex items (`layout::Work`), however deep the tree.
pub const C_FLOATS: usize = 5;
/// How deeply elements nest: the block flows one inside another that layout
/// keeps (`layout::Work`), and those the document is instantiated through.
/// Nothing recurses, so the stack a step takes does not grow with it.
pub const C_DEPTH: usize = 6;
/// Draw operations in one frame (`draw.rs`).
pub const C_OPS: usize = 7;
/// Glyphs over all runs of one frame.
pub const C_GLYPHS: usize = 8;
/// Stops one gradient paints with (`stops`).
pub const C_STOPS: usize = 9;
/// Different gradients, shadow lists, clip shapes and transforms (each) a
/// tree holds.
pub const C_EFFECTS: usize = 10;
/// Items a model list holds (`model.rs`).
pub const C_ITEMS: usize = 11;
/// Bytes an item's field holds.
pub const C_ITEM_TEXT: usize = 12;
/// Glyph packs loaded (`faces`).
pub const C_FACES: usize = 13;
/// Fonts the document's text uses (`inline.rs`).
pub const C_FONTS: usize = 14;
/// Characters shaped, over all its text at once.
pub const C_SHAPED: usize = 15;
/// The longest stretch shaped at once (`segment`).
pub const C_SEGMENT: usize = 16;
/// Application images (`model.image`) held.
pub const C_IMAGES: usize = 17;
/// The longest side of one, in pixels.
pub const C_IMAGE_SIDE: usize = 18;
/// Media elements (`<audio>`, `<video src>`). The session keeps eight model
/// values for each (`media.rs`).
pub const C_MEDIA: usize = 19;
/// The document image, in bytes.
pub const C_DOC_BYTES: usize = 20;
pub const CAPACITIES: usize = 21;

/// The capabilities of the two builds a module ships in, by the names of
/// their variants: `whole`, every one Prism has code for, and `text_media`,
/// the least a build has. The features of each are in its manifest
/// (`capabilities.sh` holds the two to one another). `paged` is of the
/// modules that draw pages; the session has no code for it.
pub const WHOLE: u32 = CAP_TABLES
    | CAP_TEXT
    | CAP_COMPILES
    | CAP_MEDIA
    | CAP_ANIMATIONS
    | CAP_SHAPING
    | CAP_NESTED
    | CAP_EMBED
    | CAP_PAGED
    | CAP_RASTER
    | CAP_FALLBACK
    | CAP_FLOAT_WRAP
    | CAP_BIDI_LAYOUT
    | CAP_SNAP
    | CAP_GROUPS
    | CAP_SMIL
    | CAP_RUN_PICTURES;
pub const TEXT_MEDIA: u32 = CAP_TEXT | CAP_MEDIA | CAP_NESTED | CAP_EMBED;

/// The capabilities of the set `name`.
pub fn set(name: &[u8]) -> Option<u32> {
    match name {
        b"whole" => Some(WHOLE),
        b"text_media" => Some(TEXT_MEDIA),
        _ => None,
    }
}

// The three capacities a build fixes, which no graph states: each sizes
// arrays on the stack, or state every glyph reads. Of a build with the
// capabilities `caps`:

/// Most stops one gradient paints with, its colour hints and ends resolved:
/// what the draw consumer takes (`draw_raster`'s `gradient_stops`, 16 in its
/// `panel` build).
pub const fn stops(caps: u32) -> u32 {
    if caps & CAP_RASTER != 0 {
        32
    } else {
        16
    }
}
/// Most glyph packs loaded.
pub const fn faces(caps: u32) -> u32 {
    if caps & CAP_FALLBACK != 0 {
        8
    } else {
        1
    }
}
/// The longest stretch of text shaped at once. A longer one is shaped in
/// parts, cut after a space, so no image is refused for it.
pub const fn segment(caps: u32) -> u32 {
    if caps & CAP_SHAPING != 0 {
        128
    } else {
        32
    }
}

/// What a session on a host (Linux, the browser) holds where its graph does
/// not say, whichever its build (but for what that fixes), and so what a
/// document is compiled for where nothing says: enough for text-heavy
/// pages, and for a 3840 x 2160 surface full of a list's tiles.
pub const HOST: [u32; CAPACITIES] = {
    let mut c = [0; CAPACITIES];
    c[C_NODES] = 4096;
    c[C_TEXT] = 32 * 1024;
    // Every node may have edges, and may paint in two parts.
    c[C_EXT] = 4096;
    c[C_SPLITS] = 4096;
    c[C_FLEX] = 512;
    c[C_FLOATS] = 64;
    c[C_DEPTH] = 64;
    c[C_OPS] = 8192;
    c[C_GLYPHS] = 32 * 1024;
    c[C_STOPS] = stops(WHOLE);
    c[C_EFFECTS] = 32;
    c[C_ITEMS] = 512;
    c[C_ITEM_TEXT] = 64;
    c[C_FACES] = faces(WHOLE);
    c[C_FONTS] = 32;
    c[C_SHAPED] = 32 * 1024;
    c[C_SEGMENT] = u32::MAX;
    c[C_IMAGES] = 16;
    c[C_IMAGE_SIDE] = 256;
    c[C_MEDIA] = 2;
    // Room for pictures (SVGs drawn at each scale).
    c[C_DOC_BYTES] = 512 * 1024;
    c
};

/// Why a session refuses an image.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Refusal {
    /// The image needs a capability the session lacks (`CAP_*`, the
    /// lowest of those it lacks).
    Capability(u32),
    /// The image needs more of capacity `C_*` than the session holds (the
    /// first such in the record's order), and how much.
    Capacity(usize, u32),
}

/// Whether a session with the capabilities `caps`, holding `holds` of each
/// capacity, admits an image that needs the capabilities `needs` and the
/// capacities `record` (as the image has them, a little-endian u32 each):
/// the capabilities first, then the capacities.
pub const fn admit(
    caps: u32,
    holds: &[u32; CAPACITIES],
    needs: u32,
    record: &[u8; 4 * CAPACITIES],
) -> Result<(), Refusal> {
    let lacks = needs & !caps;
    if lacks != 0 {
        return Err(Refusal::Capability(lacks & lacks.wrapping_neg()));
    }
    let mut k = 0;
    while k < CAPACITIES {
        let o = 4 * k;
        let needs = u32::from_le_bytes([record[o], record[o + 1], record[o + 2], record[o + 3]]);
        if needs > holds[k] {
            return Err(Refusal::Capacity(k, needs));
        }
        k += 1;
    }
    Ok(())
}

// Two sessions, neither with all the other has: a kiosk with media and no
// tables, and a panel with tables and no media. Each admits what it can
// draw and refuses the other's, naming what it lacks.
const KIOSK: u32 = CAP_TEXT | CAP_MEDIA;
const TABLED: u32 = CAP_TEXT | CAP_TABLES;
const NOTHING: [u8; 4 * CAPACITIES] = [0; 4 * CAPACITIES];
const _: () = assert!(admit(KIOSK, &HOST, KIOSK, &NOTHING).is_ok());
const _: () = assert!(admit(TABLED, &HOST, TABLED, &NOTHING).is_ok());
const _: () = assert!(matches!(
    admit(KIOSK, &HOST, TABLED, &NOTHING),
    Err(Refusal::Capability(CAP_TABLES))
));
const _: () = assert!(matches!(
    admit(TABLED, &HOST, KIOSK, &NOTHING),
    Err(Refusal::Capability(CAP_MEDIA))
));
// And two that hold different amounts: each admits a document that needs
// all the smaller holds; the smaller refuses one that needs all the larger
// does, for the first capability it lacks, or the first capacity it holds
// less of.
const SMALL: [u32; CAPACITIES] = {
    let mut c = HOST;
    c[C_NODES] = 128;
    c[C_OPS] = 320;
    c
};
const fn record(c: &[u32; CAPACITIES]) -> [u8; 4 * CAPACITIES] {
    let (mut r, mut k) = (NOTHING, 0);
    while k < 4 * CAPACITIES {
        r[k] = c[k / 4].to_le_bytes()[k % 4];
        k += 1;
    }
    r
}
const _: () = assert!(admit(TEXT_MEDIA, &SMALL, TEXT_MEDIA, &record(&SMALL)).is_ok());
const _: () = assert!(admit(WHOLE, &HOST, TEXT_MEDIA, &record(&SMALL)).is_ok());
const _: () = assert!(matches!(
    admit(TEXT_MEDIA, &SMALL, WHOLE, &record(&HOST)),
    Err(Refusal::Capability(CAP_TABLES))
));
const _: () = assert!(matches!(
    admit(TEXT_MEDIA, &SMALL, CAP_TEXT, &record(&HOST)),
    Err(Refusal::Capacity(C_NODES, 4096))
));
