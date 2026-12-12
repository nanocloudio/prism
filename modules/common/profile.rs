//! Tier profiles.
//!
//! Prism is one engine admitted in tiers. A profile is a
//! tier's capacities (what a session built for it holds, and so what a
//! document compiled for it may need) and its capabilities (`CAP_*`: what
//! it can do at all). A session sizes its state from the profile its build
//! variant names (`tier::ACTIVE`); the compiler checks a document against
//! the profile its `profile` param names and records in the image that
//! profile and the capabilities the document needs. A session admits an
//! image when its own profile contains the image's (`contains`: every
//! capacity at least as large, every capability and the sharpness level
//! too) and has every capability the image needs (`admit`), and refuses it
//! naming what it lacks. Profiles are ordered only where one contains the
//! other: a kiosk with sound and no tables and a panel with tables are two
//! profiles, and neither admits the other's images.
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
pub const CAP_TABLES: u16 = 1 << 0;
pub const CAP_TEXT: u16 = 1 << 1;
pub const CAP_COMPILES: u16 = 1 << 2;
pub const CAP_MEDIA: u16 = 1 << 3;
pub const CAP_SCRIPT: u16 = 1 << 4;
pub const CAP_CELLS: u16 = 1 << 5;
pub const CAP_ANIMATIONS: u16 = 1 << 6;
pub const CAP_SHAPING: u16 = 1 << 7;
pub const CAP_NESTED: u16 = 1 << 8;
pub const CAP_EMBED: u16 = 1 << 9;
pub const CAP_PAGED: u16 = 1 << 10;
// Each capability's name, in bit order: a table of offsets, not pointers,
// so a position-independent module can hold it.
fluxor_rt::name_table!(
    CAP_NAMES = [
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
        b"paged"
    ]
);

/// The name of the lowest capability in `bits`, as a refusal gives it.
pub fn cap_name(bits: u16) -> &'static [u8] {
    CAP_NAMES.get(bits.trailing_zeros() as usize)
}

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
    pub caps: u16,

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
    /// the flow is). Layout recurses through the tree holding these per
    /// level, so on a microcontroller they set the stack a step takes.
    pub max_flex: usize,
    pub max_floats: usize,
    /// How deeply elements nest: layout and painting recurse a level each,
    /// so on a microcontroller this bounds the stack a step takes (the
    /// session declares it from this: `prism_session`'s `STACK`).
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
    /// `panel` build takes 16, its default 32).
    pub gradient_stops: u8,
    /// Most different gradients, shadow lists, clip shapes and transforms
    /// (each) a document's tree holds; the compiler refuses more.
    pub effect_entries: u8,

    // Model (model.rs).
    /// Most items a list holds, and bytes an item's field holds.
    pub max_items: usize,
    pub item_text: usize,

    // Fonts (fonts.rs, inline.rs).
    /// Most glyph packs a document uses, and the longest `fonts` param.
    pub max_faces: usize,
    pub max_fonts_param: usize,
    /// Bytes the session's heap holds for glyph packs read from files; 0
    /// where packs are read in place (a host build of the profile, whose
    /// assets are files, still gets room: the session's `PACK_ARENA`).
    pub pack_arena: u32,
    /// Shaped text entries, the longest segment shaped at once, and fonts
    /// a document's text uses.
    pub max_shaped: usize,
    pub segment: usize,
    pub text_fonts: usize,

    // Session.
    /// Largest document image held, in bytes.
    pub doc_bytes: usize,
    /// Size used until a traits record arrives, and the largest frame
    /// composed (a larger viewport renders at this size and the sink
    /// scales it); rows a band holds; the largest device pixel ratio drawn.
    pub default_w: i32,
    pub default_h: i32,
    pub max_w: i32,
    pub max_h: i32,
    pub band_rows: i32,
    pub max_scale: i32,
    /// The session's state budget, in bytes: its build fails above it.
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
    /// Bytes the session's heap holds for one frame's `VideoDraw` stream,
    /// resource definitions included (a strike is defined once a stream,
    /// on the first frame that draws it).
    pub draw_bytes: u32,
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
    pack_arena: 0,
    // Every character the document shapes, over all its text at once:
    // the panel menu's nine tiles at `data-max` shape up to 619.
    max_shaped: 640,
    segment: 32,
    text_fonts: 1,
    doc_bytes: 12 * 1024,
    default_w: 480,
    default_h: 480,
    max_w: 480,
    max_h: 480,
    band_rows: 8,
    max_scale: 1,
    // Every module on the RP2350 shares a 240 KB state arena; the panel
    // driver takes most of the rest.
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
    // Records only: the panel's driver holds the packs (`RES_REF`).
    draw_bytes: 16 * 1024,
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
    pack_arena: 64 * 1024 * 1024,
    max_shaped: 4096,
    segment: 128,
    text_fonts: 32,
    // Room for pictures (SVGs drawn at each scale).
    doc_bytes: 512 * 1024,
    default_w: 960,
    default_h: 540,
    max_w: 1280,
    max_h: 1024,
    band_rows: 32,
    max_scale: 3,
    // 3.2 MB today.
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
    // A first frame defines its strikes: about 400 KB for a 16 px face of
    // a monospace font with a full character set.
    draw_bytes: 4 * 1024 * 1024,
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
    pub const fn has(&self, caps: u16) -> bool {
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
        && a.max_w <= b.max_w
        && a.max_h <= b.max_h
        && a.max_scale <= b.max_scale
        && a.animates & !b.animates == 0
}
/// Why a session refuses an image.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Refusal {
    /// The image names a profile this build does not know.
    Profile,
    /// The image needs a capability the session lacks (`CAP_*`, the
    /// lowest of those it lacks).
    Capability(u16),
    /// The image's profile holds more than the session's somewhere.
    Capacities,
}

/// Whether a session built for `session` admits an image compiled for the
/// profile `id` and needing the capabilities `needs`: the capabilities the
/// image needs, not every one its profile has, and its profile's
/// capacities.
pub const fn admit(session: &Profile, id: u8, needs: u16) -> Result<(), Refusal> {
    let lacks = needs & !session.caps;
    if lacks != 0 {
        return Err(Refusal::Capability(lacks & lacks.wrapping_neg()));
    }
    let Some(p) = by_id(id) else {
        return Err(Refusal::Profile);
    };
    if holds(session, &p) {
        Ok(())
    } else {
        Err(Refusal::Capacities)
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
const _: () = assert!(matches!(admit(&KIOSK, 0, CAP_TEXT | CAP_MEDIA), Ok(())));
const _: () = assert!(matches!(admit(&TABLED, 0, CAP_TEXT | CAP_TABLES), Ok(())));
const _: () = assert!(matches!(
    admit(&KIOSK, 0, CAP_TEXT | CAP_TABLES),
    Err(Refusal::Capability(CAP_TABLES))
));
const _: () = assert!(matches!(
    admit(&TABLED, 0, CAP_MEDIA),
    Err(Refusal::Capability(CAP_MEDIA))
));
// The shipped profiles: a panel refuses an interactive image's capacities
// even when it needs nothing the panel lacks; an unknown id is refused.
const _: () = assert!(matches!(
    admit(&PANEL, 1, CAP_TEXT),
    Err(Refusal::Capacities)
));
const _: () = assert!(matches!(admit(&INTERACTIVE, 0, CAP_TEXT), Ok(())));
const _: () = assert!(matches!(admit(&INTERACTIVE, 9, 0), Err(Refusal::Profile)));
