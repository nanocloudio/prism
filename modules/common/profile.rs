//! Tier profiles.
//!
//! Prism is one engine admitted in tiers. A profile is a
//! tier's capacities (the most a document compiled for it may need) and
//! its capabilities (`CAP_*`: what it can do at all). A session has the
//! capabilities of the profile its build variant names (`tier::ACTIVE`),
//! and holds of each capacity what its params say (`tables.rs`); a module
//! with no such params holds its profile's. The compiler checks a document against
//! the profile its `profile` param names and records in the image that
//! profile and the capabilities the document needs. A session admits an
//! image when its own profile contains the image's (`contains`: every
//! capacity at least as large, every capability and the sharpness level
//! too), has every capability the image needs and holds every capacity it
//! records (`C_*`, `admit`), and refuses it naming what it lacks. Profiles
//! are ordered only where one contains the other: a kiosk with sound and no
//! tables and a panel with tables are two profiles, and neither admits the
//! other's images.
//!
//! - `panel`: a microcontroller driving a panel (the RP2350 today).
//!   A 480 x 480 frame at scale 1, and a small tree. Its glyph packs and
//!   document are read in place from flash; it sends its frames to the
//!   panel driver as draw lists (`rasterises: false`).
//! - `interactive`: Linux and the browser (Truffle). The engine as it is.
//!
//! `browser` (live documents and script) is named here when it exists; nothing admits more than `interactive` yet.
//!
//! Self-contained, with no pointer fields, so a profile is plain data in a
//! position-independent module.

/// How sharply a tier draws (resolution independence).
/// Layout is in CSS pixels everywhere; what differs is how the pixels are
/// made at the surface's device pixel ratio.
///
/// - `SHARP_ONE`: one ratio, 1x, baked at build time; nothing scales. A
///   panel.
/// - `SHARP_BAKED`: the ratios a build lists (`scales`), each baked (glyph
///   strikes, pictures); a session draws at the nearest its document serves
///   and the sink scales the rest. Crispness is a build decision.
/// - `SHARP_RUNTIME`: pictures drawn at whatever ratio the surface has, at
///   run time: an SVG a path can draw is kept as its paths (`VideoDraw`
///   FILL_PATH and STROKE_PATH) and drawn sharp at
///   any ratio; what a path cannot draw (an opacity layer) is baked as for
///   `SHARP_BAKED`. Text is still drawn from the strikes the build lists
///   (outline fonts would lift that).
pub const SHARP_ONE: u8 = 0;
pub const SHARP_BAKED: u8 = 1;
pub const SHARP_RUNTIME: u8 = 2;

/// What a tier can do at all, as bits of `Profile::caps` and
/// of an image's needs (`document::H_NEEDS`). A capability a profile lacks
/// is compiled out: the profile is `const`, and its bits fold the code
/// away.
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
///   document timeline (`anim.rs`) for the property classes its
///   `animates` names.
/// - `CAP_SHAPING`: shapes the scripts of the complex shapers (Arabic,
///   Indic, the Universal Shaping Engine: `shapers.rs`; the panel
///   build leaves them out).
/// - `CAP_NESTED`: an `<iframe>`'s document (`srcdoc`, or a file beside
///   the document), compiled into the image as a scroll container that
///   lays it out.
/// - `CAP_EMBED`: `<object>` and `<embed>`.
/// - `CAP_PAGED`: an image laid out in pages (`@page`, forced breaks),
///   which the CLI and the WPT runner draw a page at a time.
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

/// The name of capacity `C_*`, as a refusal gives it: the profile's field.
pub fn capacity_name(k: usize) -> &'static [u8] {
    name_at(CAP_PAGED.trailing_zeros() as usize + 1 + k)
}

#[inline(never)]
fn name_at(i: usize) -> &'static [u8] {
    NAMES.get(i)
}

// What an image records of each capacity its document needs
// (`document::H_CAPACITIES`, a u32 each, in this order), at its templates'
// `data-max` bounds. What a figure bounds in a session is the profile
// field it is named for; how the compiler measures it is in
// `prism_compile/compile.rs` (`emit`).
pub const C_NODES: usize = 0;
pub const C_TEXT: usize = 1;
pub const C_EXT: usize = 2;
pub const C_SPLITS: usize = 3;
pub const C_FLEX: usize = 4;
pub const C_FLOATS: usize = 5;
pub const C_DEPTH: usize = 6;
pub const C_OPS: usize = 7;
pub const C_GLYPHS: usize = 8;
pub const C_STOPS: usize = 9;
pub const C_EFFECTS: usize = 10;
pub const C_ITEMS: usize = 11;
pub const C_ITEM_TEXT: usize = 12;
pub const C_FACES: usize = 13;
pub const C_FONTS: usize = 14;
pub const C_SHAPED: usize = 15;
pub const C_SEGMENT: usize = 16;
pub const C_IMAGES: usize = 17;
pub const C_IMAGE_SIDE: usize = 18;
pub const C_MEDIA: usize = 19;
pub const C_DOC_BYTES: usize = 20;
pub const CAPACITIES: usize = 21;

/// A build's code budget, by instruction set: the text and
/// read-only data of `prism_session` built in the profile's variant, in
/// bytes. Every variant and target is checked against it,
/// as the build checks `session_state`; a capability a profile lacks must
/// fold away, and this is what shows it did.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Code {
    /// Thumb (rp2350): `.text` and `.rodata`.
    pub thumb: u32,
    /// AArch64 (linux, bcm2712): `.text` and `.rodata`.
    pub a64: u32,
    /// wasm32 (the browser): the code and data sections.
    pub wasm: u32,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Profile {
    /// Which profile it is, recorded in an image. Not an order: what one
    /// profile admits of another is `contains`.
    pub id: u8,
    /// Its capabilities (`CAP_*`).
    pub caps: u32,

    // Tree (layout.rs).
    /// Most nodes, text bytes over all text nodes, and nodes with edges or
    /// limits one tree holds.
    pub max_nodes: usize,
    pub max_text: usize,
    pub max_ext: usize,
    /// Blocks of text with a background or border of their own, in block
    /// flows, that paint their box and their text apart (CSS 2.1 Appendix
    /// E: backgrounds first, then text): each takes a second paint-order
    /// entry. The compiler refuses a document that may need more.
    pub max_splits: usize,
    /// Items one flex line resolves at once (more are placed at their
    /// hypothetical sizes), and floats one block places (more sit where
    /// the flow is). One table of each is what layout works in
    /// (`layout::Work`), however deep the tree.
    pub max_flex: usize,
    pub max_floats: usize,
    /// How deeply elements nest: the block flows one inside another that
    /// layout keeps (`layout::Work`), and those the document is instantiated
    /// through. Nothing recurses, so the stack a step takes is not its.
    pub max_depth: usize,
    /// How sharply it draws at the surface's device pixel ratio (`SHARP_*`):
    /// what the build must prepare, and what a session can do with a ratio
    /// the build did not.
    pub sharpness: u8,

    // Draw list (draw.rs).
    /// Most operations, and glyphs over all runs, one frame holds.
    pub max_ops: usize,
    pub max_glyphs: usize,
    /// Most stops one gradient paints with once its colour hints and ends
    /// are resolved: the draw consumer's `gradient_stops` (`draw_raster`'s
    /// `panel` build takes 16, its default 32). A build's, never an
    /// instance's: resolving one takes an array of them on the stack.
    pub gradient_stops: u8,
    /// Most different gradients, shadow lists, clip shapes and transforms
    /// (each) a document's tree holds; the compiler refuses more.
    pub effect_entries: u8,

    // Model (model.rs).
    /// Most items a list holds, and bytes an item's field holds.
    pub max_items: usize,
    pub item_text: usize,

    // Fonts (fonts.rs, inline.rs).
    /// Most glyph packs a document uses, and the longest `fonts` param. A
    /// build's, never an instance's: each face is state every glyph reads.
    pub max_faces: usize,
    pub max_fonts_param: usize,
    /// Shaped text entries, the longest segment shaped at once (a build's,
    /// never an instance's: shaping one takes arrays of it on the stack),
    /// and fonts a document's text uses.
    pub max_shaped: usize,
    pub segment: usize,
    pub text_fonts: usize,

    // Session.
    /// Largest document image held, in bytes.
    pub doc_bytes: usize,
    /// Size used until a traits record arrives; rows a band holds; the
    /// largest device pixel ratio a document may be compiled for.
    pub default_w: i32,
    pub default_h: i32,
    pub band_rows: i32,
    pub max_scale: i32,
    /// The session's state budget, in bytes, its tables apart (they are
    /// its heap's): its build fails above it.
    pub session_state: usize,
    /// Whether its session draws pixels itself (`pixels`, a band at a
    /// time) as well as sending its draw list (`draw`, `VideoDraw`). A
    /// panel's driver draws the list at scan-out, so the panel's session
    /// carries no band or scratch: what it sends is records. Not a
    /// document capacity: a document is the same either way.
    pub rasterises: bool,
    /// Application images (`model.image`) a session holds, and the longest
    /// side of one, in pixels.
    pub max_images: usize,
    pub image_side: usize,
    /// Media elements (`<audio>`, `<video src>`) a document may have; the
    /// session keeps eight model values for each (`media.rs`).
    pub max_media: usize,
    /// The property classes animations and transitions may change
    /// (`ANIM_*`), with `CAP_ANIMATIONS`: paint-only ones redraw, layout
    /// ones lay out again each frame.
    pub animates: u8,
    /// The session's code budget (`Code`). Not a document capacity.
    pub code: Code,
}

/// Animated property classes (`Profile::animates`): `opacity`,
/// `transform` and colours; lengths.
pub const ANIM_PAINT: u8 = 1;
pub const ANIM_LAYOUT: u8 = 2;

pub const PANEL: Profile = Profile {
    id: 0,
    // Text and media (by surface; what its graph plays is learnt
    // in-band), no tables, compiles nothing: it takes images.
    caps: CAP_TEXT | CAP_MEDIA,
    max_nodes: 128,
    max_text: 2048,
    max_ext: 40,
    max_splits: 16,
    max_flex: 16,
    max_floats: 4,
    max_depth: 16,
    sharpness: SHARP_ONE,
    max_ops: 320,
    max_glyphs: 1024,
    gradient_stops: 16,
    effect_entries: 8,
    max_items: 32,
    // A tile's worth: a 128 px tile at 16 px shows 13 characters, and a
    // longer field is clipped or ellipsised all the same.
    item_text: 24,
    max_faces: 1,
    // A path long enough for the host's: on the chip the param is
    // `program:<slot>`, on Linux the asset's absolute path. The same build
    // reads both (the tier, not the target, sizes the module).
    max_fonts_param: 256,
    // Every character the document shapes, over all its text at once:
    // the panel menu's nine tiles at `data-max` shape up to 619.
    max_shaped: 640,
    segment: 32,
    text_fonts: 1,
    doc_bytes: 12 * 1024,
    default_w: 480,
    default_h: 480,
    band_rows: 8,
    max_scale: 1,
    // What no capacity sizes is 11.6 KB on Thumb, 12.2 on AArch64.
    session_state: 120 * 1024,
    rasterises: false,
    // A few thumbnails at most.
    max_images: 4,
    // One decoder, one element: a panel plays one sound.
    max_media: 1,
    image_side: 32,
    animates: 0,
    // 2026-11-28, built for size (`opt_level = "s"`) with media: thumb
    // 168,648, a64 198,616, wasm 229,333; about 15% headroom, rounded up
    // to 8 KiB.
    code: Code {
        thumb: 192 * 1024,
        a64: 224 * 1024,
        wasm: 264 * 1024,
    },
};

pub const INTERACTIVE: Profile = Profile {
    id: 1,
    caps: CAP_TABLES
        | CAP_TEXT
        | CAP_COMPILES
        | CAP_MEDIA
        | CAP_ANIMATIONS
        | CAP_SHAPING
        | CAP_NESTED
        | CAP_EMBED
        | CAP_PAGED,
    max_nodes: 256,
    max_text: 4096,
    max_ext: 256,
    // Every node: no document is refused for it.
    max_splits: 256,
    max_flex: 48,
    max_floats: 32,
    max_depth: 64,
    sharpness: SHARP_RUNTIME,
    // What the compiler's bound on a frame's draw list (every box, a glyph
    // run per line and style) admits for text-heavy documents.
    max_ops: 2048,
    max_glyphs: 8192,
    gradient_stops: 32,
    effect_entries: 32,
    max_items: 64,
    item_text: 64,
    max_faces: 8,
    // Eight faces' paths: a host's asset paths run to about 90 bytes.
    max_fonts_param: 1024,
    max_shaped: 4096,
    segment: 128,
    text_fonts: 32,
    // Room for pictures (SVGs drawn at each scale).
    doc_bytes: 512 * 1024,
    default_w: 960,
    default_h: 540,
    band_rows: 32,
    max_scale: 3,
    // What no capacity sizes is 42.9 KB on Thumb, 44.5 on AArch64.
    session_state: 4 * 1024 * 1024,
    rasterises: true,
    max_images: 16,
    max_media: 2,
    image_side: 256,
    animates: ANIM_PAINT,
    // Budgeted at the measured size plus
    // 4 KiB for Fluxor's reference rasteriser (exact conical
    // gradients and dash lengths in i128, shadow corners in 16 strips, a
    // shader stop table): the same Prism source grows thumb +13,320, a64
    // +4,288, wasm +5,099 with it. Measured (thumb and a64 at `z`, wasm at
    // its own `z`): thumb 383,536, a64 421,536, wasm 516,456.
    // The interactive profile runs on the Pi 5 and in the browser, under Fluxor's 1 MiB module ceiling; no
    // graph puts it on an RP2350 (the panel is that tier's).
    code: Code {
        thumb: 383536 + 4 * 1024,
        a64: 421536 + 4 * 1024,
        wasm: 516456 + 4 * 1024,
    },
};

/// The profile a `profile` param names.
pub fn by_name(name: &[u8]) -> Option<Profile> {
    match name {
        b"panel" => Some(PANEL),
        b"interactive" => Some(INTERACTIVE),
        _ => None,
    }
}

/// The profile an image records.
pub const fn by_id(id: u8) -> Option<Profile> {
    match id {
        0 => Some(PANEL),
        1 => Some(INTERACTIVE),
        _ => None,
    }
}

pub fn name(p: &Profile) -> &'static [u8] {
    match p.id {
        0 => b"panel",
        _ => b"interactive",
    }
}

impl Profile {
    /// Whether it has every capability in `caps`.
    pub const fn has(&self, caps: u32) -> bool {
        self.caps & caps == caps
    }
}

/// Whether profile `b` contains profile `a`: every capacity of `a` at most
/// `b`'s, every capability of `a` one `b` has, and `a`'s sharpness level at
/// most `b`'s. A document compiled for `a` then fits a session built for
/// `b`. Two profiles may each lack something of the other's.
pub const fn contains(b: &Profile, a: &Profile) -> bool {
    b.caps & a.caps == a.caps && holds(b, a)
}

/// Whether every capacity of profile `a` is at most `b`'s, and its
/// sharpness level too: what admitting an image compiled for `a` takes,
/// beside the capabilities the image itself needs (`admit`).
pub const fn holds(b: &Profile, a: &Profile) -> bool {
    a.max_nodes <= b.max_nodes
        && a.max_text <= b.max_text
        && a.max_ext <= b.max_ext
        && a.max_splits <= b.max_splits
        && a.max_flex <= b.max_flex
        && a.max_floats <= b.max_floats
        && a.max_depth <= b.max_depth
        && a.max_images <= b.max_images
        && a.max_media <= b.max_media
        && a.image_side <= b.image_side
        && a.sharpness <= b.sharpness
        && a.max_ops <= b.max_ops
        && a.max_glyphs <= b.max_glyphs
        && a.gradient_stops <= b.gradient_stops
        && a.effect_entries <= b.effect_entries
        && a.max_items <= b.max_items
        && a.item_text <= b.item_text
        && a.max_faces <= b.max_faces
        && a.max_shaped <= b.max_shaped
        && a.text_fonts <= b.text_fonts
        && a.doc_bytes <= b.doc_bytes
        && a.max_scale <= b.max_scale
        && a.animates & !b.animates == 0
}

/// What a session of profile `p` holds of each capacity an image records
/// (`C_*`). A longer segment than `segment` is shaped in parts, cut after a
/// space, so an image is not refused for it.
pub const fn capacities(p: &Profile) -> [u32; CAPACITIES] {
    let mut c = [0; CAPACITIES];
    c[C_NODES] = p.max_nodes as u32;
    c[C_TEXT] = p.max_text as u32;
    c[C_EXT] = p.max_ext as u32;
    c[C_SPLITS] = p.max_splits as u32;
    c[C_FLEX] = p.max_flex as u32;
    c[C_FLOATS] = p.max_floats as u32;
    c[C_DEPTH] = p.max_depth as u32;
    c[C_OPS] = p.max_ops as u32;
    c[C_GLYPHS] = p.max_glyphs as u32;
    c[C_STOPS] = p.gradient_stops as u32;
    c[C_EFFECTS] = p.effect_entries as u32;
    c[C_ITEMS] = p.max_items as u32;
    c[C_ITEM_TEXT] = p.item_text as u32;
    c[C_FACES] = p.max_faces as u32;
    c[C_FONTS] = p.text_fonts as u32;
    c[C_SHAPED] = p.max_shaped as u32;
    c[C_SEGMENT] = u32::MAX;
    c[C_IMAGES] = p.max_images as u32;
    c[C_IMAGE_SIDE] = p.image_side as u32;
    c[C_MEDIA] = p.max_media as u32;
    c[C_DOC_BYTES] = p.doc_bytes as u32;
    c
}

/// What a session on a host (Linux, the browser) holds where its graph does
/// not say, whichever its variant: what `INTERACTIVE` admits, and of what a
/// list in view takes enough for a 3840 x 2160 surface full of tiles.
pub const HOST: [u32; CAPACITIES] = {
    let mut c = capacities(&INTERACTIVE);
    c[C_NODES] = 4096;
    c[C_TEXT] = 32 * 1024;
    c[C_EXT] = 4096;
    // Every node.
    c[C_SPLITS] = 4096;
    c[C_FLEX] = 512;
    c[C_FLOATS] = 64;
    c[C_OPS] = 8192;
    c[C_GLYPHS] = 32 * 1024;
    c[C_ITEMS] = 512;
    c[C_SHAPED] = 32 * 1024;
    c
};

/// Give `p` the figure `v` of capacity `C_*`, if it is one a graph states
/// and at most what `p` holds.
pub fn state(p: &mut Profile, k: usize, v: u32) -> bool {
    if k >= CAPACITIES || v > capacities(p)[k] {
        return false;
    }
    let n = v as usize;
    match k {
        C_NODES => p.max_nodes = n,
        C_TEXT => p.max_text = n,
        C_EXT => p.max_ext = n,
        C_SPLITS => p.max_splits = n,
        C_FLEX => p.max_flex = n,
        C_FLOATS => p.max_floats = n,
        C_DEPTH => p.max_depth = n,
        C_OPS => p.max_ops = n,
        C_GLYPHS => p.max_glyphs = n,
        C_EFFECTS => p.effect_entries = v as u8,
        C_ITEMS => p.max_items = n,
        C_ITEM_TEXT => p.item_text = n,
        C_FONTS => p.text_fonts = n,
        C_SHAPED => p.max_shaped = n,
        C_IMAGES => p.max_images = n,
        C_IMAGE_SIDE => p.image_side = n,
        C_MEDIA => p.max_media = n,
        C_DOC_BYTES => p.doc_bytes = n,
        // A build fixes the others.
        _ => return false,
    }
    true
}

/// Give `p` at most the figures `holds` of every capacity a graph states.
pub fn limit(p: &mut Profile, holds: &[u32; CAPACITIES]) {
    for (k, &v) in holds.iter().enumerate() {
        // One `p` holds no more of already is left as it is.
        state(p, k, v);
    }
}

/// Why a session refuses an image.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Refusal {
    /// The image names a profile this build does not know, or one that
    /// holds more than the session's somewhere the image records no need
    /// for: its document may draw with code a smaller build leaves out
    /// and no capability names.
    Profile,
    /// The image needs a capability the session lacks (`CAP_*`, the
    /// lowest of those it lacks).
    Capability(u32),
    /// The image needs more of capacity `C_*` than the session holds (the
    /// first such in the record's order), and how much.
    Capacity(usize, u32),
}

/// What a session of one profile admits, worked out as it is built.
pub struct Admits {
    /// Its capabilities (`CAP_*`).
    caps: u32,
    /// The profiles its own holds (`holds`), a bit for each id.
    ids: u32,
}

pub const fn admits(session: &Profile) -> Admits {
    let (mut ids, mut id) = (0, 0);
    while id < 32 {
        if let Some(p) = by_id(id) {
            ids |= (holds(session, &p) as u32) << id;
        }
        id += 1;
    }
    Admits {
        caps: session.caps,
        ids,
    }
}

/// Whether the session `by` describes, holding `holds` of each capacity,
/// admits an image compiled for the profile `id` that needs the
/// capabilities `needs` and the capacities `record` (as the image has them,
/// a little-endian u32 each): the capabilities first, then the capacities,
/// then that the session's profile holds what the image's does.
pub const fn admit(
    by: &Admits,
    holds: &[u32; CAPACITIES],
    id: u8,
    needs: u32,
    record: &[u8; 4 * CAPACITIES],
) -> Result<(), Refusal> {
    let lacks = needs & !by.caps;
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
    if id < 32 && by.ids >> id & 1 != 0 {
        Ok(())
    } else {
        Err(Refusal::Profile)
    }
}

const _: () = assert!(contains(&INTERACTIVE, &PANEL));
const _: () = assert!(!contains(&PANEL, &INTERACTIVE));
const _: () = assert!(contains(&PANEL, &PANEL) && contains(&INTERACTIVE, &INTERACTIVE));

// Two profiles neither contains: a kiosk with media and no
// tables, and a panel with tables and no media. Each admits its own images
// and refuses the other's, naming what it lacks.
const KIOSK: Profile = Profile {
    caps: CAP_TEXT | CAP_MEDIA,
    ..PANEL
};
const TABLED: Profile = Profile {
    caps: CAP_TEXT | CAP_TABLES,
    ..PANEL
};
const _: () = assert!(!contains(&KIOSK, &TABLED) && !contains(&TABLED, &KIOSK));
const _: () = assert!(contains(&KIOSK, &KIOSK) && contains(&TABLED, &TABLED));
const NOTHING: [u8; 4 * CAPACITIES] = [0; 4 * CAPACITIES];
const fn record(p: &Profile) -> [u8; 4 * CAPACITIES] {
    let (c, mut r) = (capacities(p), NOTHING);
    let mut k = 0;
    while k < 4 * CAPACITIES {
        r[k] = c[k / 4].to_le_bytes()[k % 4];
        k += 1;
    }
    r
}
const _: () = assert!(admit(
    &admits(&KIOSK),
    &capacities(&KIOSK),
    0,
    CAP_TEXT | CAP_MEDIA,
    &NOTHING
)
.is_ok());
const _: () = assert!(admit(
    &admits(&TABLED),
    &capacities(&TABLED),
    0,
    CAP_TEXT | CAP_TABLES,
    &NOTHING
)
.is_ok());
const _: () = assert!(matches!(
    admit(
        &admits(&KIOSK),
        &capacities(&KIOSK),
        0,
        CAP_TEXT | CAP_TABLES,
        &NOTHING
    ),
    Err(Refusal::Capability(CAP_TABLES))
));
const _: () = assert!(matches!(
    admit(
        &admits(&TABLED),
        &capacities(&TABLED),
        0,
        CAP_MEDIA,
        &NOTHING
    ),
    Err(Refusal::Capability(CAP_MEDIA))
));
// The shipped profiles: each holds what it says it does; a panel refuses
// an interactive image for the first capacity it needs more of, and for
// its profile when it needs nothing the panel lacks; an unknown id is
// refused.
const _: () = assert!(admit(&admits(&PANEL), &capacities(&PANEL), 0, 0, &record(&PANEL)).is_ok());
const _: () = assert!(matches!(
    admit(
        &admits(&PANEL),
        &capacities(&PANEL),
        1,
        CAP_TEXT,
        &record(&INTERACTIVE)
    ),
    Err(Refusal::Capacity(C_NODES, 256))
));
const _: () = assert!(matches!(
    admit(&admits(&PANEL), &capacities(&PANEL), 1, CAP_TEXT, &NOTHING),
    Err(Refusal::Profile)
));
const _: () = assert!(admit(
    &admits(&INTERACTIVE),
    &capacities(&INTERACTIVE),
    0,
    CAP_TEXT,
    &record(&PANEL)
)
.is_ok());
const _: () = assert!(matches!(
    admit(
        &admits(&INTERACTIVE),
        &capacities(&INTERACTIVE),
        9,
        0,
        &NOTHING
    ),
    Err(Refusal::Profile)
));
