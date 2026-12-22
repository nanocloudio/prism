//! Prism document session (PIC module).
//!
//! Holds an application's model and its document, a compiled image
//! (`document.rs`) named by the `document` param. On each commit or
//! surface change it instantiates the image with the model for the viewport
//! `SurfaceTraits` reports (`instance.rs`), lays it out, paints it into a
//! draw list, rasterises the list one band per step, and streams the frame
//! to a display sink as `VideoRaster` regions, one a band, in RGB565 or, where
//! the display takes it (`format: rgba8`), RGBA8. Pointer and gamepad input is
//! hit-tested against the tree on screen; activations go out as FMP
//! commands for the application to act on.
//!
//! # Ports
//! - in[0]  `traits`   — `input::surface_traits` 24-byte records
//! - in[1]  `pointer`  — `input::pointer` 16-byte records
//! - in[2]  `nav`      — `input::gamepad` 16-byte records
//! - in[3]  `model`    — `model.rs` FMP messages from the application
//! - in[4]  `video0`   — `VideoRaster` regions of a running source's frames
//!   (a game's renderer), shown as the image `VIDEO_KEY` once each is whole;
//!   in[8] `video1` is a second source for the same image. Each input keeps
//!   its own region framing: a source holds the frame buffer from its first
//!   header byte to its frame's last region, and an idle session takes the
//!   next frame from whichever source has one, the sources in turn
//! - in[5]  `style`    — FMP edits to a document compiled while the
//!   session runs (below): `document.style`, `document.html`,
//!   `document.open`, each sent to the compiler as a call
//! - in[11] `compiled` — the compiler's answers (`exchange` responses)
//! - out[0] `pixels`   — `VideoRaster` regions (`video_raster`): a band
//!   each, its header then its rows in the `format` param's raster format
//!   (RGB565 LE by default, or RGBA8), tiling the frame
//! - out[1] `commands` — FMP messages: the activated node's verb, with its
//!   argument as a u16 LE payload when it has one; a link's
//!   (`document::LINK`, `link.follow`) carries its `href` as written
//! - out[2] `gamepad`  — `input::gamepad` records for an on-screen pad: a
//!   virtual gamepad, id `gamepad_id` (param, default 3), connected
//!   while a pad is on screen
//! - out[6] `compile`  — calls to the compiler (`exchange` requests)
//! - out[7] `decode`   — calls to an image decoder (`exchange` requests),
//!   in[12] `decoded` its answers: the document's raster images
//!   (`read_rasters`)
//!
//! # Documents compiled while running
//! In a build with the `compiles` capability the session can take its
//! document from a front end running beside it:
//! with no `document` param and `compile` and `compiled` wired, it asks
//! `prism_compile` serving the graph for its image over Fluxor's
//! `exchange` (`call.rs`, `front_end.rs`): first
//! `document.open` with no body (the compiler's `input`), then a call for
//! each edit on `style`, its FMP payload streamed as the request body,
//! one call at a time. Any front end the compiler has serves (HTML, SVG
//! documents). The image is the answer's body, taken whole into a second
//! buffer, and takes the old one's place between frames, the model,
//! scroll offsets and focus kept; it is checked as any image is. A
//! failure's outcome is logged with its diagnostics, and the document on
//! screen stays.
//!
//! # Frame cycle
//! A surface change marks the session dirty. The next idle step rebuilds and
//! lays out the tree and paints the draw list; following steps rasterise a
//! band, stream it, and move to the next, so no frame is ever held. Geometry from a
//! traits record that arrives mid-frame is held until the frame has been
//! flushed, so the sink never receives a frame whose header and pixels
//! disagree.
#![allow(
    clippy::manual_clamp,
    reason = "`Ord::clamp` is outlined with its panic at opt level z, which a PIC module cannot link: surface and scale clamps"
)]
#![cfg_attr(any(target_os = "none", target_arch = "wasm32"), no_std)]

use core::ffi::c_void;
use core::ptr;

use abi::contracts::accessibility as ax;
use abi::contracts::input::text as tx;
use abi::contracts::video_raster as vr;
use abi::SyscallTable;
use fluxor_abi as abi;

use fluxor_rt::*;

#[path = "../../common/anim.rs"]
pub mod anim;
#[path = "../../common/draw.rs"]
pub mod draw;
#[path = "../../common/fonts.rs"]
pub mod fonts;
#[path = "../../common/images.rs"]
pub mod images;
#[path = "../../common/interact.rs"]
pub mod interact;
#[path = "../../common/layout.rs"]
pub mod layout;
// What the build has, from the model contract that mounts it.
use model::{built, caps, tables};
#[path = "../../common/render.rs"]
pub mod render;
#[path = "../../common/shape.rs"]
pub mod shape;
#[path = "../../common/video_draw.rs"]
pub mod video_draw;

#[path = "../../common/doc_load.rs"]
pub mod doc_load;
#[path = "../../common/document.rs"]
pub mod document;
// Images a front end sends while the session runs (`style`), in a build
// with the `compiles` capability. The compiler is a module of its own
// (`prism_compile` as a service): an fmod boundary for size and placement,
// so every front end it has is live and none
// is in the session.
#[path = "../../common/call.rs"]
pub mod call;
#[path = "../../common/front_end.rs"]
pub mod front_end;
/// Whether this build takes images while it runs (`CAP_COMPILES`).
const LIVE: bool = built::has(caps::CAP_COMPILES);
/// The record buffer of the call to the compiler.
const CALL_REC: usize = if LIVE {
    abi::contracts::exchange::RECORD_MAX
} else {
    0
};
// A call says this many figures of the session.
const _: () = assert!(front_end::HOLDS_BYTES == 4 * (1 + caps::CAPACITIES));
/// The edits on `style`, FMP messages named as the calls they become.
const EDIT_STYLE: u32 = fnv1a32(front_end::STYLE);
const EDIT_HTML: u32 = fnv1a32(front_end::HTML);
const EDIT_OPEN: u32 = fnv1a32(front_end::OPEN);
/// The document timeline's time on `clock` (`prism_ticker`).
const CLOCK_TIME: u32 = fnv1a32(b"clock.time");
/// An ask for the timeline's next time, on `clock_ask` (`prism_ticker`).
const CLOCK_ASK: u32 = fnv1a32(b"clock.ask");
#[path = "../../common/instance.rs"]
pub mod instance;
#[path = "../../common/media.rs"]
pub mod media;
#[path = "../../common/model.rs"]
pub mod model;
// URLs, schemes and capability names: the grants a document's static
// needs are checked against.
#[path = "../../common/resource.rs"]
pub mod resource;

use abi::contracts::input::surface_traits as st;
use draw::{fixed, Arr, DrawList, FX};
use interact::{Interaction, Target};
use layout::Tree;
use model::{Applied, Model};
use tables::{Block, Table};

// --- Frame geometry ------------------------------------------------------

// No frame is held: each band is rasterised, converted and streamed before
// the next, so memory is a band, not a frame. Small targets take smaller
// frames and bands.

/// Size used until a traits record arrives, no wider than `frame_device_w`.
const DEFAULT_W: i32 = built::FIRST_SIZE.0;
const DEFAULT_H: i32 = built::FIRST_SIZE.1;
const BAND_ROWS: i32 = built::BAND_ROWS;

/// The widest frame a build draws, in device pixels: the most an
/// instance's `frame_device_w` may be. Where the session draws pixels, its
/// renderer's bands are this wide; where it sends a draw list, the bound is
/// `MAX_DEV_H`'s.
const MAX_DEV_W: u32 = if built::RASTERISES {
    render::MAX_WIDTH as u32
} else {
    i16::MAX as u32
};
/// The tallest frame, in device pixels: a pointer's place on it is an
/// `i16` (`input::pointer`). Its height sizes nothing here, a band being
/// held at a time.
const MAX_DEV_H: i32 = i16::MAX as i32;

// A session that does not draw pixels itself (the panel's: its driver
// draws the list) holds no band. One that does draws with Fluxor's
// rasteriser (`render.rs`, on the heap) into this band: `BAND_ROWS` rows
// of the widest frame in RGB565, half as many in RGBA8, so the format
// costs no memory.
const BAND_BYTES_A_PX: usize = if built::RASTERISES {
    BAND_ROWS as usize * 2
} else {
    0
};
/// The renderer's heap block, where the session draws pixels.
const RENDER_BYTES: u32 = if built::RASTERISES {
    render::Renderer::SIZE as u32
} else {
    0
};

// Each band goes out as one `VideoRaster` region: the contract's header
// (`video_raster`), then its rows, both in `band`; the bands tile
// the surface and the last ends the frame.
const REGION_HDR: usize = vr::HEADER;
const CHUNK_BYTES: usize = 4096;
/// Bytes of a running source's row read at once.
const ROW_BYTES: usize = 512;

const TRAITS_BYTES: usize = st::EVENT_SIZE;
const INPUT_BYTES: usize = 16;

/// The `video` inputs: `video0` (in[4]) and `video1` (in[8]).
const VIDEO_INPUTS: usize = 2;
/// `Session::video_src` while no source holds the frame buffer.
const NO_VIDEO_SOURCE: u8 = 0xFF;

/// A media element's state (`media.rs`): its model values,
/// what was last reported, and whether its `media.open` (and, autoplaying,
/// its `media.play`) has gone out.
#[derive(Clone, Copy)]
struct MediaEl {
    values: media::Values,
    flags: u8,
    /// Its candidates (resources `first..first + sources`), and the one
    /// being tried (HTML's resource selection, `media.rs`).
    first: u8,
    sources: u8,
    cand: u8,
    state: u8,
    time: u32,
    duration: u32,
    opened: bool,
}

/// The grants a document's static needs are checked against: the
/// loader's `roots` and `origins`, as the graph gives them to both.
const GRANTS_BYTES: usize = 256;

#[repr(C)]
struct Session {
    syscalls: *const SyscallTable,
    traits_in: i32,
    pointer_in: i32,
    nav_in: i32,
    pixels_out: i32,
    commands_out: i32,
    /// Text fields and the accessibility tree: `text` and `actions` in,
    /// `a11y` out, and their buffers on the heap (`Access`) when wired.
    text_in: i32,
    actions_in: i32,
    /// `keys`: key records (`input::key`): a focused text field's caret
    /// and selection, else focus moves and activation.
    keys_in: i32,
    a11y_out: i32,
    access: *mut Access,
    field: Field,
    /// `draw`: the frame as a `VideoDraw` stream, written on the heap.
    draw_out: i32,
    draw: *mut DrawOut,
    /// Fluxor's rasteriser, where the session draws pixels (`pixels`).
    renderer: *mut render::Renderer,
    /// The consumer's limits the stream keeps to (`draw_*` params).
    draw_limits: video_draw::Limits,
    /// The game's frames go to the consumer's raster input 0, not to
    /// `video`: the draw list places them (`SURFACE`).
    draw_surface: bool,
    /// The raster format `pixels` carries (`video_raster::FORMAT_*`, the
    /// `format` param): what the display takes in full, as it declares.
    format: u8,
    /// The last window asked for (`model.want`): its list and first record.
    asked: (u32, u32),
    gamepad_out: i32,
    /// The virtual gamepad: its id, whether its connection and state have
    /// gone out as they now are, and what was last sent.
    gamepad_id: u8,
    pad_present: bool,
    pad_bits: u16,
    pad_sent_present: bool,
    model_in: i32,
    /// `media` out (requests) and `media_state` in (reports), and the
    /// document's media elements.
    media_out: i32,
    media_in: i32,
    media: Table<MediaEl>,
    nmedia: usize,
    /// `roots` and `origins`: what the graph's loader grants, the
    /// ceiling the document's static needs must lie within.
    roots: Arr<u8, GRANTS_BYTES>,
    roots_len: usize,
    origins: Arr<u8, GRANTS_BYTES>,
    origins_len: usize,
    video_in: Arr<i32, VIDEO_INPUTS>,
    /// The `video` input whose frame is being received (`NO_VIDEO_SOURCE`
    /// between frames), and the one that sent the last.
    video_src: u8,
    video_last: u8,
    /// The frame being received, and how much of it.
    video_fill: usize,
    /// The region being read on `video`: its header, and bytes of it read.
    video_hdr: [u8; vr::HEADER],
    video_hdr_fill: usize,
    video_buf: Table<u8>,

    model: Model,
    /// The document image, loaded from `document` before the first frame;
    /// its clear colour and focus ring.
    loader: doc_load::Loader,
    doc_len: usize,
    doc_failed: bool,
    /// The document comes from the compiler (`compile`, `compiled`), not
    /// `document`; whether the first call has gone; the edits (`style`),
    /// and the bytes of the one being sent still in its channel; the
    /// calls made; the call whose answer is received into `stage`, and the
    /// length of an image received whole that waits for the frame on
    /// screen to finish.
    live: bool,
    opened: bool,
    style_in: i32,
    edit_left: usize,
    compile_out: i32,
    compiled_in: i32,
    calls: u32,
    call: call::Call<CALL_REC>,
    staged: usize,
    stage: Table<u8>,
    /// The glyph packs the document's text is drawn with, from `fonts`.
    fonts: fonts::Fonts,
    doc: Table<u8>,
    clear: draw::Rgba,
    focus: draw::Rgba,
    focus_w: i32,
    input: Interaction,
    msg_buf: [u8; images::HEADER + images::CHUNK],
    images: images::Images,
    /// `decode` and `decoded`, and the decoding of the document's raster
    /// images on the heap (`Rasters`) when they are wired.
    decode_out: i32,
    decoded_in: i32,
    rasters: *mut Rasters,

    /// Geometry of the frame being composed or flushed: CSS size, device
    /// pixel ratio, and device size.
    width: i32,
    height: i32,
    scale: i32,
    dev_w: i32,
    dev_h: i32,
    size_class: u8,
    /// Whether the size wanted was refused, and said (`too_large`).
    refused_size: bool,
    /// Geometry most recently reported, applied at the next frame start.
    want_w: i32,
    want_h: i32,
    want_scale: i32,
    want_class: u8,

    dirty: bool,
    /// The phase of the frame being made (`MAKE_*`, `begin_frame`), its
    /// composition, the node its focus rings, and whether the timeline
    /// alone asked for it.
    making: u8,
    composing: instance::Composing,
    /// What reads the frames (`SINK_*`, `module_new`).
    sink: u8,
    ring: u16,
    frame_tick: bool,
    /// A frame is going out: the next band's first row, and the current
    /// band's length (its region header and rows) and bytes sent.
    in_frame: bool,
    next_row: i32,
    band_len: u32,
    band_sent: u32,

    /// `clock` (in[13]): the document timeline's time (`anim.rs`), and
    /// whether this step's frame is the timeline's alone (`read_clock`).
    /// With `damage`, such a frame redraws only the rows its animated
    /// boxes cover now or covered last (`rows`), up to `end_row`, as
    /// damage regions.
    clock_in: i32,
    /// `clock_ask` (out[8]): asks the clock for a time (`ask_clock`). With
    /// it wired, a frame waits for a time newer than the last frame's
    /// (`fresh`), so a transition a change starts runs from the time it
    /// starts at; `clock_asked` while an ask is unanswered.
    clock_ask_out: i32,
    fresh: bool,
    clock_asked: bool,
    tick: bool,
    damage: u8,
    damaged: bool,
    rows: (i32, i32),
    end_row: i32,
    traits_buf: [u8; TRAITS_BYTES],
    input_buf: [u8; INPUT_BYTES],

    tree: Tree,
    #[cfg(feature = "raster")]
    work: layout::Work,
    list: DrawList,
    band: Table<u8>,
    /// Each node published to the accessibility tree: its id, or 0.
    ids: Table<u32>,
    /// What the instance holds of each capacity (`caps::C_*`, then
    /// `H_*`), from its params.
    holds: [u32; HELD],
}

/// What sizes the instance and no document's record names, after the
/// record's capacities in `Session::holds`: bytes of the application's
/// images (and of a running source's frame), of every list's items and of
/// the draw stream, the widest frame drawn, in device pixels, and bytes of
/// glyph packs read from files.
const H_IMAGE_BYTES: usize = caps::CAPACITIES;
const H_ITEM_BYTES: usize = caps::CAPACITIES + 1;
const H_DRAW_BYTES: usize = caps::CAPACITIES + 2;
const H_FRAME_W: usize = caps::CAPACITIES + 3;
const H_PACK_BYTES: usize = caps::CAPACITIES + 4;
const HELD: usize = caps::CAPACITIES + 5;

/// Bytes of the instance's heap for one of each it holds: what the
/// manifest's `heap_per_param` charges for one (`CHARGED`). All but the
/// glyph packs', a block each as it is read, are in the instance's block.
const EACH: [u32; HELD] = {
    let mut e = [0; HELD];
    let parts = [Tree::EACH, WORK_EACH, DrawList::EACH, images::Images::EACH];
    let mut k = 0;
    while k < caps::CAPACITIES {
        let mut p = 0;
        while p < parts.len() {
            e[k] += parts[p][k];
            p += 1;
        }
        k += 1;
    }
    if ACCESS {
        // The accessibility tree's `ids`.
        e[caps::C_NODES] += 4;
    }
    e[caps::C_MEDIA] = core::mem::size_of::<MediaEl>() as u32;
    // The image on screen, and one being received.
    e[caps::C_DOC_BYTES] = 1 + LIVE as u32;
    e[H_IMAGE_BYTES] = 1;
    e[H_ITEM_BYTES] = 1;
    e[H_DRAW_BYTES] = 1;
    e[H_FRAME_W] = BAND_BYTES_A_PX as u32;
    e[H_PACK_BYTES] = 1;
    e
};

/// What layout works in is, in a session that draws no pixels, its draw
/// stream (`DrawOut::work`).
#[cfg(not(feature = "raster"))]
const WORK_EACH: [u32; caps::CAPACITIES] = [0; caps::CAPACITIES];
#[cfg(feature = "raster")]
const WORK_EACH: [u32; caps::CAPACITIES] = layout::Work::EACH;

/// Bytes of the block no capacity scales: a band's header, and what
/// aligning its tables takes.
const BLOCK_BASE: usize = REGION_HDR + tables::PADS;

/// Take the instance's block from the heap and carve its tables from it;
/// whether it could, said when not.
#[inline(never)]
fn carve(s: &mut Session) -> bool {
    let h = s.holds;
    let Some((record, _)) = h.split_first_chunk::<{ caps::CAPACITIES }>() else {
        return false;
    };
    // What its images and items take is a product of two capacities each, and
    // what one that draws no pixels lays out in is its draw stream: a param of its own for
    // each, held to the capacities it is for.
    let side = images::slot_bytes(h[caps::C_IMAGE_SIDE] as usize);
    let images = images::Images::pixel_bytes(record).saturating_add(side);
    let items = Model::item_bytes(record);
    #[cfg(not(feature = "raster"))]
    let layout = layout::Work::EACH
        .iter()
        .zip(record)
        .fold(WORK_PADS, |n, (&e, &v)| {
            n.saturating_add((v as usize).saturating_mul(e as usize))
        });
    #[cfg(feature = "raster")]
    let layout = 0;
    for (what, name, needs, k) in [
        (
            &b"its images need"[..],
            &b"image_bytes"[..],
            images,
            H_IMAGE_BYTES,
        ),
        (b"its lists' items need", b"item_bytes", items, H_ITEM_BYTES),
        (b"laying out needs", b"draw_bytes", layout, H_DRAW_BYTES),
    ] {
        if needs > h[k] as usize {
            short(s, what, name, needs as u32, h[k]);
            return false;
        }
    }
    let bytes = h
        .iter()
        .zip(&EACH)
        .take(H_PACK_BYTES)
        .fold(BLOCK_BASE, |n, (&v, &e)| {
            n.saturating_add((v as usize).saturating_mul(e as usize))
        });
    let at = zeroed(
        s,
        bytes,
        b"[prism] the heap cannot hold the capacities its params state",
    );
    // SAFETY: zeroed and this instance's alone, for as long as it lives;
    // zeros are a value of every entry.
    let mut b = unsafe { Block::new(at, bytes, record) };
    let b = &mut b;
    s.tree.carve(b);
    s.list.carve(b);
    s.model.carve(b);
    s.images.carve(b);
    b.fill(&mut s.media, caps::C_MEDIA);
    b.fill(&mut s.doc, caps::C_DOC_BYTES);
    #[cfg(feature = "raster")]
    s.work.carve(b);
    #[cfg(feature = "compiles")]
    b.fill(&mut s.stage, caps::C_DOC_BYTES);
    #[cfg(feature = "access")]
    b.fill(&mut s.ids, caps::C_NODES);
    #[cfg(feature = "raster")]
    b.take(
        &mut s.band,
        REGION_HDR + h[H_FRAME_W] as usize * BAND_BYTES_A_PX,
    );
    b.take(&mut s.video_buf, side);
    if !s.draw.is_null() {
        let d = unsafe { &mut *s.draw };
        b.take(&mut d.buf, h[H_DRAW_BYTES] as usize);
        #[cfg(not(feature = "raster"))]
        {
            // SAFETY: the stream's own bytes, which `DrawOut::work` lends
            // only while none waits to be sent. Any bytes are a `Work`.
            let mut w = unsafe { Block::new(d.buf.as_mut_ptr(), d.buf.len(), record) };
            d.work.carve(&mut w);
            if !w.whole() {
                return false;
            }
        }
    }
    b.whole()
}

/// What aligning the tables of a `layout::Work` takes.
#[cfg(not(feature = "raster"))]
const WORK_PADS: usize = 64;

/// Log that `what` needs more of `name` than the session holds.
#[inline(never)]
fn short(s: &Session, what: &[u8], name: &[u8], needs: u32, holds: u32) {
    let mut digits = [0u8; 12];
    let mut m = Arr([0u8; 160]);
    let mut o = resource::Out::new(&mut m);
    o.put(b"[prism] ");
    o.put(what);
    o.put(b" `");
    o.put(name);
    o.put(b"` ");
    o.put(instance::decimal(
        needs.min(i32::MAX as u32) as i32,
        &mut digits,
    ));
    o.put(b"; this session holds ");
    o.put(instance::decimal(holds as i32, &mut digits));
    let n = o.len;
    log(s, &m[..n]);
}

const STATE_SIZE: usize = core::mem::size_of::<Session>();
// The build measures the stack a step takes, and the facts carry none:
// nothing a step calls recurses, however deep the document, and no table a
// capacity sizes is on the stack. Fluxor admits the measured figure plus
// the filesystem's providers' against the 40 KiB an RP2350 module gets; its
// scheduler's stack fence reports the depth reached on the device.
fluxor_rt::module_facts! { state: Session, arena: ARENA_BYTES }

/// The heap the accessibility tree and text fields take, in a build with
/// `access` (a platform mirror beside it, as a browser's). A build without
/// keeps 1 KB for `text` where it is wired, which its graph's heap must
/// have room for.
const ACCESS_ARENA: u32 = if ACCESS { ACCESS_BYTES } else { 0 };

/// What the allocator adds to the blocks above: each block's header, its
/// rounding to 16 bytes and its canary (Fluxor's heap).
const HEAP_SLACK: u32 = 256;

const ARENA_BYTES: u32 =
    BLOCK_BASE as u32 + DRAW_OUT_BYTES + ACCESS_ARENA + RENDER_BYTES + RASTER_ARENA + HEAP_SLACK;

/// The raster images' heap: the decoding (`Rasters`) and the pixels held,
/// a block an image.
const RASTER_ARENA: u32 = if images::RASTER_BYTES != 0 {
    (core::mem::size_of::<Rasters>() + images::RASTER_BYTES) as u32
        + images::MAX_HELD as u32 * HEAP_SLACK
} else {
    0
};

/// Decoding the document's raster images: one at a time, in
/// document order, each asked of the loader (`prism_loader`) by its URL,
/// which reads it under its grants, sniffs its type and has the decoder
/// it wires answer with a `VideoRaster` record at its natural size,
/// straight-alpha RGBA8: its
/// header first, into `hdr` (the call asks for those bytes alone), then,
/// in a block of the image's own size, its pixels. A held image is drawn
/// scaled to its box (`layout::RASTER`). An image that cannot be read,
/// is refused or fails to decode is logged and draws nothing.
struct Rasters {
    call: call::Call<{ abi::contracts::exchange::RECORD_MAX }>,
    /// The resource being decoded, the phase, and the resources done
    /// with (a bit each).
    at: usize,
    phase: u8,
    done: u32,
    calls: u32,
    /// Each resource's URL hash (`url_hash`), for keeping its image when
    /// a new document names the same URL.
    hash: [u64; 32],
    /// Pixel bytes held, against `images::RASTER_BYTES`.
    used: usize,
    hdr: [u8; vr::HEADER],
    /// The block the pixels are received into (`vr::HEADER` and the
    /// pixels), and its length.
    px: *mut u8,
    px_len: usize,
}

const R_IDLE: u8 = 0;
const R_HEAD: u8 = 2;
const R_PIXELS: u8 = 3;

/// The `draw` output's encoder and the frame's stream: `len` bytes of
/// `buf` (`draw_bytes`), `sent` of them written.
struct DrawOut {
    enc: video_draw::Encoder,
    len: usize,
    sent: usize,
    buf: Table<u8>,
    /// What it lays out in: tables in `buf`'s own bytes.
    #[cfg(not(feature = "raster"))]
    work: layout::Work,
}

#[cfg(not(feature = "raster"))]
impl DrawOut {
    /// The stream's bytes as what layout works in: free once the last
    /// frame's are sent, until the next frame's are written over them
    /// (`encode_draw`). `None` while any is still to send.
    fn work(&mut self) -> Option<&mut layout::Work> {
        (self.sent >= self.len).then_some(&mut self.work)
    }
}

/// What layout works in: where the session draws no pixels, its draw
/// stream while nothing of it waits to be sent, so it holds no memory of
/// its own for it; elsewhere the session's.
#[cfg(not(feature = "raster"))]
macro_rules! work {
    ($s:expr) => {
        unsafe { $s.draw.as_mut() }.and_then(DrawOut::work)
    };
}
#[cfg(feature = "raster")]
macro_rules! work {
    ($s:expr) => {
        Some(&mut $s.work)
    };
}

const DRAW_OUT_BYTES: u32 = core::mem::size_of::<DrawOut>() as u32;

/// Whether the session publishes an accessibility tree and takes what its
/// mirror sends back; a build without `access` has neither port. Text
/// fields are every build's.
const ACCESS: bool = cfg!(feature = "access");
/// Bytes one accessibility batch holds (a node of its control's name, for
/// every control on screen).
const TREE_BYTES: usize = if ACCESS { 32 * 1024 } else { 0 };
/// The longest name a control is published with.
const NAME_BYTES: usize = 128;

/// The text field being edited: the model text it shows, its caret and
/// the selection's other end (scalar offsets into its value), and a
/// composition in progress over the value as it stood when it began.
#[derive(Clone, Copy)]
struct Field {
    key: u32,
    caret: u32,
    anchor: u32,
    composing: bool,
    preedit: Arr<u8, 64>,
    preedit_len: usize,
    value: Arr<u8, { model::VALUE_TEXT }>,
    value_len: usize,
}

impl Field {
    const NONE: Field = Field {
        key: 0,
        caret: 0,
        anchor: 0,
        composing: false,
        preedit: Arr([0; 64]),
        preedit_len: 0,
        value: Arr([0; model::VALUE_TEXT]),
        value_len: 0,
    };
}

/// Text fields and the accessibility tree.
struct Access {
    /// Text records read and not yet whole.
    carry: Arr<u8, { tx::MAX_RECORD }>,
    carry_len: usize,
    /// An action record read in part.
    act: [u8; ax::ACTION_SIZE],
    act_len: usize,
    /// The batch being sent, its digest, and the last batch's (a batch is
    /// sent when it differs, or when the mirror asks).
    tree: Arr<u8, TREE_BYTES>,
    tree_len: usize,
    tree_sent: usize,
    digest: u32,
    revision: u32,
    resync: bool,
}

const ACCESS_BYTES: u32 = core::mem::size_of::<Access>() as u32;

// Each build budgets the session's state, near what it takes, so that
// growth is noticed; on the RP2350 every module shares a 240 KB state arena.
// A build made only to be measured states no heap charge and has no budget.
const _: () = assert!(
    CHARGED[0] == u32::MAX || STATE_SIZE <= built::STATE_MAX,
    "prism_session state exceeds its build's budget"
);

/// What an instance holds of what its graph leaves unset: on a
/// microcontroller little more than an empty document's, since each graph
/// states its documents' figures; on a host generous ones. The target
/// decides, never the variant, but for the three a build fixes.
const DEFAULTS: [u32; HELD] = {
    let mut record = if cfg!(target_arch = "arm") {
        let mut r = [0; caps::CAPACITIES];
        r[caps::C_NODES] = 8;
        r[caps::C_TEXT] = 64;
        r[caps::C_DEPTH] = 4;
        r[caps::C_OPS] = 32;
        r[caps::C_GLYPHS] = 64;
        r[caps::C_FONTS] = 1;
        r[caps::C_SHAPED] = 64;
        r[caps::C_DOC_BYTES] = 1024;
        r
    } else {
        caps::HOST
    };
    record[caps::C_STOPS] = built::STOPS as u32;
    record[caps::C_FACES] = built::FACES as u32;
    record[caps::C_SEGMENT] = u32::MAX;
    let mut d = [0; HELD];
    let mut k = 0;
    while k < record.len() {
        d[k] = record[k];
        k += 1;
    }
    d[H_IMAGE_BYTES] = (images::Images::pixel_bytes(&record)
        + images::slot_bytes(record[caps::C_IMAGE_SIDE] as usize)) as u32;
    d[H_ITEM_BYTES] = Model::item_bytes(&record) as u32;
    if cfg!(target_arch = "arm") {
        d[H_DRAW_BYTES] = 1024;
        d[H_FRAME_W] = 480;
    } else {
        // A first frame defines its strikes: about 400 KB for a 16 px face
        // of a monospace font with a full character set.
        d[H_DRAW_BYTES] = 4 << 20;
        d[H_FRAME_W] = 3840;
        d[H_PACK_BYTES] = 64 << 20;
    }
    d
};

/// The first of the params that set what the instance holds; the rest
/// follow it, in `HOLD_PARAMS`' order.
const HOLD_TAG: u8 = 21;
const HOLD_PARAMS: [u8; 23] = [
    caps::C_NODES as u8,
    caps::C_TEXT as u8,
    caps::C_EXT as u8,
    caps::C_SPLITS as u8,
    caps::C_FLEX as u8,
    caps::C_FLOATS as u8,
    caps::C_DEPTH as u8,
    caps::C_OPS as u8,
    caps::C_GLYPHS as u8,
    caps::C_EFFECTS as u8,
    caps::C_ITEMS as u8,
    caps::C_ITEM_TEXT as u8,
    caps::C_FONTS as u8,
    caps::C_SHAPED as u8,
    caps::C_IMAGES as u8,
    caps::C_IMAGE_SIDE as u8,
    caps::C_MEDIA as u8,
    caps::C_DOC_BYTES as u8,
    H_IMAGE_BYTES as u8,
    H_ITEM_BYTES as u8,
    H_DRAW_BYTES as u8,
    H_FRAME_W as u8,
    H_PACK_BYTES as u8,
];

/// What the manifest charges for one of each (`heap_per_param`, a term a
/// line: its tag first, `bytes_each` last), by tag: the module's own terms,
/// restated by the variant's that draws no pixels after them; `u32::MAX`,
/// no term: a
/// figure the block holds nothing for by itself. At 0, the rule's `base`
/// for a build that states none of its own (wasm's). A drifted figure
/// would size every instance's heap wrong.
const CHARGED: [u32; 64] = {
    const fn after(m: &[u8], i: usize, key: &[u8]) -> Option<u32> {
        let mut k = 0;
        while k < key.len() {
            if i + k >= m.len() || m[i + k] != key[k] {
                return None;
            }
            k += 1;
        }
        let (mut i, mut v) = (i + k, 0);
        while i < m.len() && m[i].is_ascii_digit() {
            v = v * 10 + (m[i] - b'0') as u32;
            i += 1;
        }
        Some(v)
    }
    let m = include_bytes!("manifest.toml");
    let (mut each, mut tag, mut i) = ([u32::MAX; 64], 0, 0);
    while i < m.len() {
        if m[i] == b't' {
            if let Some(t) = after(m, i, b"tag = ") {
                tag = t as usize;
            }
        } else if m[i] == b'b' {
            let mut b = after(m, i, b"bytes_each = ");
            if let Some(base) = after(m, i, b"base = { default = ") {
                (tag, b) = (0, Some(base));
            }
            if let Some(b) = b {
                if each[tag] == u32::MAX || cfg!(not(feature = "raster")) {
                    each[tag] = b;
                }
            }
        }
        i += 1;
    }
    each
};
const _: () = {
    // A manifest that states no charge is one made to measure a build's
    // code, which nothing instantiates (`tests/e2e/capability.sh`).
    let stated = CHARGED[0] != u32::MAX;
    // The build checks the other targets' bases itself.
    assert!(!stated || !cfg!(target_arch = "wasm32") || CHARGED[0] == ARENA_BYTES);
    let mut k = 0;
    while stated && k < HOLD_PARAMS.len() {
        let charged = CHARGED[HOLD_TAG as usize + k];
        assert!(
            EACH[HOLD_PARAMS[k] as usize] == if charged == u32::MAX { 0 } else { charged },
            "a `heap_per_param` term of the manifest is not what `carve` takes"
        );
        k += 1;
    }
};

/// Set what the instance holds from the params that say: one loop, since
/// each is a figure kept as it came.
#[inline(never)]
fn hold(holds: &mut [u32; HELD], params: &[u8]) {
    for (tag, value) in params_tlv::entries(params) {
        let k = HOLD_PARAMS.get(tag.wrapping_sub(HOLD_TAG) as usize);
        if let (Some(&k), Some(v)) = (k, value.first_chunk()) {
            *fixed::at_mut(holds, k as usize) = u32::from_le_bytes(*v);
        }
    }
}

mod params_def {
    use super::document::HEADER;
    use super::Session;
    use super::{caps, p_u32, p_u8};

    fluxor_rt::define_params! {
        Session;

        1, gamepad_id, u32, 3
            => |s, d, len| { s.gamepad_id = p_u32(d, len, 0, 3) as u8; };
        2, document, str, 0
            => |s, d, len| { s.loader.set_path(core::slice::from_raw_parts(d, len)); };
        3, fonts, str, 0
            => |s, d, len| { s.fonts.set_param(core::slice::from_raw_parts(d, len)); };
        5, draw_resource_bytes, u32, 16384
            => |s, d, len| { s.draw_limits.resource_bytes = p_u32(d, len, 0, 16384); };
        6, draw_record_bytes, u32, 2048
            => |s, d, len| { s.draw_limits.record_bytes = p_u32(d, len, 0, 2048); };
        7, draw_packs_held, u32, 0
            => |s, d, len| { s.draw_limits.packs_held = p_u32(d, len, 0, 0) != 0; };
        8, draw_surface, u32, 0
            => |s, d, len| { s.draw_surface = p_u32(d, len, 0, 0) != 0; };
        16, format, u8, 0, enum { rgb565 = 0, rgba8 = 1 }
            => |s, d, len| { s.format = p_u8(d, len, 0, 0).min(super::vr::FORMAT_RGBA8); };
        9, draw_max_resources, u32, 16
            => |s, d, len| { s.draw_limits.max_resources = p_u32(d, len, 0, 16) as u16; };
        10, draw_paths_held, u32, 0
            => |s, d, len| { s.draw_limits.paths_held = p_u32(d, len, 0, 0) != 0; };
        11, draw_paths, u32, 1
            => |s, d, len| { s.draw_limits.paths = p_u32(d, len, 0, 1) != 0; };
        12, draw_pictures_held, u32, 0
            => |s, d, len| { s.draw_limits.pictures_held = p_u32(d, len, 0, 0) != 0; };
        // The consumer's `layer_depth`, `mask_depth` and `clip_paths`
        // (none by default): a picture's program needing more is not sent.
        17, draw_layer_depth, u8, 0
            => |s, d, len| { s.draw_limits.groups[0] = p_u8(d, len, 0, 0); };
        18, draw_mask_depth, u8, 0
            => |s, d, len| { s.draw_limits.groups[1] = p_u8(d, len, 0, 0); };
        19, draw_clip_paths, u8, 0
            => |s, d, len| { s.draw_limits.groups[2] = p_u8(d, len, 0, 0); };
        // The display keeps its frame (`regions` `damage`): a frame only
        // the timeline changed goes as damage regions.
        20, damage, u8, 0
            => |s, d, len| { s.damage = p_u8(d, len, 0, 0); };
        // One parameter entry each (255 bytes): `roots` takes an asset's
        // file, which a chunked param cannot.
        14, roots, str, 0
            => |s, d, len| {
                let n = len.min(super::GRANTS_BYTES);
                core::ptr::copy_nonoverlapping(d, s.roots.as_mut_ptr(), n);
                s.roots_len = n;
            };
        15, origins, str, 0
            => |s, d, len| {
                let n = len.min(super::GRANTS_BYTES);
                core::ptr::copy_nonoverlapping(d, s.origins.as_mut_ptr(), n);
                s.origins_len = n;
            };

        // What the instance holds (`Session::holds`): `hold` reads them.
        21, max_nodes, u32, super::DEFAULTS[caps::C_NODES], range 1..=0x3FFF
            => |s, d, len| {};
        22, max_text, u32, super::DEFAULTS[caps::C_TEXT], max 65535
            => |s, d, len| {};
        23, max_ext, u32, super::DEFAULTS[caps::C_EXT], max 65534
            => |s, d, len| {};
        24, max_splits, u32, super::DEFAULTS[caps::C_SPLITS]
            => |s, d, len| {};
        25, max_flex, u32, super::DEFAULTS[caps::C_FLEX]
            => |s, d, len| {};
        26, max_floats, u32, super::DEFAULTS[caps::C_FLOATS]
            => |s, d, len| {};
        27, max_depth, u32, super::DEFAULTS[caps::C_DEPTH]
            => |s, d, len| {};
        28, max_ops, u32, super::DEFAULTS[caps::C_OPS]
            => |s, d, len| {};
        29, max_glyphs, u32, super::DEFAULTS[caps::C_GLYPHS], max 65535
            => |s, d, len| {};
        30, effect_entries, u32, super::DEFAULTS[caps::C_EFFECTS], max 254
            => |s, d, len| {};
        31, max_items, u32, super::DEFAULTS[caps::C_ITEMS], max 65535
            => |s, d, len| {};
        32, item_text, u32, super::DEFAULTS[caps::C_ITEM_TEXT], max 64
            => |s, d, len| {};
        33, text_fonts, u32, super::DEFAULTS[caps::C_FONTS], max 32
            => |s, d, len| {};
        34, max_shaped, u32, super::DEFAULTS[caps::C_SHAPED], max 65535
            => |s, d, len| {};
        35, max_images, u32, super::DEFAULTS[caps::C_IMAGES], max 4096
            => |s, d, len| {};
        36, image_side, u32, super::DEFAULTS[caps::C_IMAGE_SIDE], max 2048
            => |s, d, len| {};
        37, max_media, u32, super::DEFAULTS[caps::C_MEDIA], max 4
            => |s, d, len| {};
        38, doc_bytes, u32, super::DEFAULTS[caps::C_DOC_BYTES], range HEADER..=0xFF_FFFF
            => |s, d, len| {};
        39, image_bytes, u32, super::DEFAULTS[super::H_IMAGE_BYTES]
            => |s, d, len| {};
        40, item_bytes, u32, super::DEFAULTS[super::H_ITEM_BYTES]
            => |s, d, len| {};
        41, draw_bytes, u32, super::DEFAULTS[super::H_DRAW_BYTES]
            => |s, d, len| {};
        42, frame_device_w, u32, super::DEFAULTS[super::H_FRAME_W], range 1..=super::MAX_DEV_W
            => |s, d, len| {};
        43, pack_bytes, u32, super::DEFAULTS[super::H_PACK_BYTES]
            => |s, d, len| {};
    }
}

/// The phases of making a frame (`Session::making`): none, painting next,
/// encoding next, laying out next, building again next.
const MAKE_NONE: u8 = 0;
const MAKE_PAINT: u8 = 1;
const MAKE_FINISH: u8 = 2;
const MAKE_LAYOUT: u8 = 3;
const MAKE_BUILD: u8 = 4;

/// What reads the frames (`Session::sink`): nothing, so none is made; the
/// laid-out page alone (input is hit-tested against it, the accessibility
/// tree is written from it), so it is not painted; a display.
const SINK_NONE: u8 = 0;
const SINK_LAYOUT: u8 = 1;
const SINK_FRAME: u8 = 2;

fn log(s: &Session, msg: &[u8]) {
    unsafe { dev_log(&*s.syscalls, 3, msg.as_ptr(), msg.len()) };
}

/// A zeroed block of `size` bytes from the heap; null, said as `what`,
/// when the heap cannot hold it.
#[inline(never)]
fn zeroed(s: &Session, size: usize, what: &[u8]) -> *mut u8 {
    let block = unsafe { ((*s.syscalls).heap_alloc)(size as u32) };
    if block.is_null() {
        log(s, what);
    } else {
        unsafe { ptr::write_bytes(block, 0, size) };
    }
    block
}

/// Start a frame: adopt pending geometry and rebuild the tree. The frame
/// is made a phase a step (`making`): this one, then laying the tree out
/// (`layout_frame`; a windowed list may want it built again, `build_frame`,
/// and laid out again), then painting (`paint_frame`), then the draw
/// list's encoding or rasterising (`finish_frame`). On the RP2350 the
/// panel menu's first frame builds in about 12 ms, lays out in 11, paints
/// in 4 and encodes in 7, each a step under its 40 ms deadline; the held
/// glyph pack is hashed before it, a few milliseconds a step
/// (`digest_packs`).
#[inline(never)]
fn begin_frame(s: &mut Session) {
    let Some(k) = frame_scale(s) else {
        s.dirty = false;
        return;
    };
    s.width = s.want_w;
    s.height = s.want_h;
    s.size_class = s.want_class;
    if k != s.scale {
        say_scale(s, k);
    }
    s.scale = k;
    s.dev_w = device_px(s.width, k);
    s.dev_h = device_px(s.height, k);

    // What changes from here on asks for the next frame, and for a time
    // newer than this one's.
    s.dirty = false;
    s.fresh = false;
    s.frame_tick = s.tick;
    s.composing = instance::Composing::begin(&s.tree, &mut s.input, s.width, s.height);
    build_frame(s);
}

/// `v` CSS pixels at ratio `k` (eighths), in whole device pixels.
fn device_px(v: i32, k: i32) -> i32 {
    (v * k + 4) / 8
}

/// The device pixel ratio, in eighths (`draw::K1`), of a frame of the size
/// the surface reports; none when it gets no frame.
///
/// The layout is always the surface's own size. The ratio is the nearest the
/// document serves (glyph strikes and pictures exist there), or the largest
/// it serves at which the frame fits: a lower ratio changes how finely the
/// frame is drawn, never where its boxes are. A surface too large at every
/// one gets no frame, and one with no area (a window folded away) has
/// nowhere to draw one: what was drawn last stays until the surface changes.
#[inline(never)]
fn frame_scale(s: &mut Session) -> Option<i32> {
    let (w, h) = (s.want_w, s.want_h);
    if w == 0 || h == 0 {
        return None;
    }
    let most = s.holds[H_FRAME_W] as i32;
    let fits = |k: i32| device_px(w, k) <= most && device_px(h, k) <= MAX_DEV_H;
    match document::scale_within(&s.doc[..s.doc_len], s.want_scale, fits) {
        Ok(k) => Some(k),
        Err(least) => {
            too_large(s, device_px(w, least), most);
            None
        }
    }
}

/// Say, once for each size the surface has, that it gets no frame: its
/// width `needs` device pixels at the lowest ratio the document serves and
/// the session draws `most`, or else it is too tall.
#[cold]
#[inline(never)]
fn too_large(s: &mut Session, needs: i32, most: i32) {
    if core::mem::replace(&mut s.refused_size, true) {
        return;
    }
    if needs > most {
        short(
            s,
            b"the surface needs",
            b"frame_device_w",
            needs as u32,
            most as u32,
        );
    } else {
        log(
            s,
            b"[prism] the surface is taller than 32767 device pixels: no frame is drawn",
        );
    }
}

/// Build the tree from the document and the model.
#[inline(never)]
fn build_frame(s: &mut Session) {
    s.making = MAKE_LAYOUT;
    match doc(&s.doc, s.doc_len) {
        Ok(doc) => s.composing.build(&doc, &mut s.tree, &s.model, &mut s.input),
        Err(_) => {
            s.tree.clear();
            composed(s, layout::NONE);
        }
    }
}

/// Lay the built tree out (`inline(never)`, as every other part of
/// making a frame is).
#[inline(never)]
fn layout_frame(s: &mut Session) {
    let Some(work) = work!(s) else {
        // Not while the last frame waits to be sent (a frame is begun after
        // it has been): that first.
        advance_frame(s);
        return;
    };
    match s.composing.layout(&mut s.tree, work, &mut s.input) {
        Some(ring) => composed(s, ring),
        None => s.making = MAKE_BUILD,
    }
}

/// The frame is composed, its focus ring on `ring`: ask for the records
/// and say the offsets it needs, and paint it next.
fn composed(s: &mut Session, ring: u16) {
    s.ring = ring;
    ask_for_records(s);
    #[cfg(feature = "snap")]
    say_scrolls(s);
    s.making = MAKE_PAINT;
}

/// The frame's second phase: paint the laid-out tree into the draw list
/// and write its accessibility tree.
#[inline(never)]
fn paint_frame(s: &mut Session) {
    // Painted only for a display (`sink`).
    if s.sink == SINK_FRAME {
        paint(s, s.ring);
        // A focused text field shows its caret, ring or not.
        let (field, key) = focused_field(s);
        if field != layout::NONE {
            let (caret, anchor) = if key == s.field.key {
                // While composing, the caret after the composition.
                let p = scalars(&s.field.preedit[..s.field.preedit_len]);
                let lo = s.field.caret.min(s.field.anchor);
                if s.field.composing {
                    (Some(lo + p), None)
                } else {
                    (Some(s.field.caret), Some(s.field.anchor))
                }
            } else {
                (None, None)
            };
            if let Some(work) = work!(s) {
                s.tree
                    .paint_caret(work, &mut s.list, field, caret, anchor, s.scale);
            }
        }
    }
    build_tree(s);
    if s.tree.overflowed || s.list.overflowed {
        truncated(s);
    }
    if s.tree.refused {
        log(s, b"[prism] refused: text the model binds holds right-to-left characters outside a paragraph whose bidi levels the document compiled with (UAX #9); not drawn");
    }
    s.making = MAKE_FINISH;
}

/// Say that the frame on screen is cut short, and which capacity cut it: a
/// larger surface shows more of a long list, and takes more of each.
#[cold]
#[inline(never)]
fn truncated(s: &Session) {
    for (name, k, n) in [
        (&b"max_nodes"[..], caps::C_NODES, s.tree.len()),
        (b"max_ops", caps::C_OPS, s.list.held()),
    ] {
        if n >= s.holds[k] as usize {
            short(
                s,
                b"frame truncated: it needs more than",
                name,
                n as u32,
                s.holds[k],
            );
            return;
        }
    }
    log(
        s,
        b"[prism] frame truncated: the text, edges, glyphs or paints it needs are more than the session holds",
    );
}

/// The frame's last phase: encode the draw list for the draw output, or
/// read it into the renderer, and start sending.
#[inline(never)]
fn finish_frame(s: &mut Session) {
    s.making = MAKE_NONE;
    // Nowhere to send it (`sink`): the frame is dropped.
    s.in_frame = s.sink == SINK_FRAME;
    s.next_row = 0;
    s.end_row = s.dev_h;
    s.damaged = false;
    if anim::ON {
        // Whether the timeline alone asked for the frame, as it was when
        // the frame began.
        let tick = core::mem::replace(&mut s.tick, s.frame_tick);
        damage_rows(s);
        s.tick = tick;
    }
    s.band_len = 0;
    s.band_sent = 0;
    if s.draw_out >= 0 {
        encode_draw(s);
    } else if built::RASTERISES && s.pixels_out >= 0 {
        draw_pixels(s);
    }
}

/// Hash a slice of the packs the draw consumer names by digest: whether
/// any was left to hash.
#[inline(never)]
fn digest_packs(s: &mut Session) -> bool {
    let d = unsafe { &mut *s.draw };
    d.enc
        .digest_packs(s.fonts.packs(), video_draw::HASH_BYTES_PER_STEP)
}

/// The document the session holds, parsed (one call for every reader).
#[inline(never)]
fn doc(b: &Table<u8>, n: usize) -> Result<document::Doc<'_>, document::Invalid> {
    document::Doc::parse(&b[..n])
}

/// Paint the laid-out tree into the draw list, the overlay scrollbar of
/// what is being scrolled, and the focus ring.
#[inline(never)]
fn paint(s: &mut Session, ring: u16) {
    s.list.clear();
    let Some(work) = work!(s) else {
        return;
    };
    s.tree.paint(work, &mut s.list, s.scale);
    s.tree
        .paint_scrollbar(&mut s.list, s.input.scrolling, s.scale);
    s.tree
        .paint_focus(&mut s.list, ring, s.focus_w, s.focus, s.scale);
}

/// Read the frame into the renderer, so its bands can be drawn (made on
/// the heap the first time).
#[inline(never)]
fn draw_pixels(s: &mut Session) {
    if s.renderer.is_null() {
        let block = zeroed(
            s,
            render::Renderer::SIZE,
            b"[prism] the heap cannot hold the renderer",
        );
        if block.is_null() {
            return;
        }
        unsafe {
            s.renderer = render::Renderer::init(block, None, None, s.fonts.packs());
        }
    }
    let r = unsafe { &mut *s.renderer };
    let drawn = r.frame(
        s.dev_w as u16,
        s.dev_h as u16,
        s.clear,
        &s.list,
        &s.images,
        document::pictures_of(&s.doc[..s.doc_len]),
        s.fonts.packs(),
    );
    match drawn {
        Ok(()) => {}
        Err(render::Refused::TooLarge) => log(
            s,
            b"[prism] a frame's stream is larger than the renderer holds",
        ),
        Err(render::Refused::Faulted) => log(s, b"[prism] the rasteriser refused a frame's stream"),
    }
}

/// Write the frame's draw list as `VideoDraw` records into the draw
/// output's buffer, to be sent by `send_draw`.
#[inline(never)]
fn encode_draw(s: &mut Session) {
    let d = unsafe { &mut *s.draw };
    d.enc.surface = if s.draw_surface {
        let (w, h) = (s.model.int(model::VIDEO_W), s.model.int(model::VIDEO_H));
        Some((model::VIDEO_KEY, w.max(0) as u16, h.max(0) as u16))
    } else {
        None
    };
    let mut out = video_draw::Out::new(&mut d.buf);
    d.enc.frame(
        &mut out,
        s.dev_w as u16,
        s.dev_h as u16,
        s.clear,
        &s.list,
        &s.images,
        document::pictures_of(&s.doc[..s.doc_len]),
        s.fonts.packs(),
    );
    d.sent = 0;
    if core::mem::take(&mut d.enc.layers_refused) {
        log(
            s,
            b"[prism] an `opacity` group is not drawn: the draw consumer's `layer_depth` (`draw_layer_depth`) holds no more layers",
        );
    }
    if out.over {
        // Not sent: the next frame starts a stream of its own.
        d.len = 0;
        d.enc.reset();
        log(
            s,
            b"[prism] a frame's draw list is longer than `draw_bytes`",
        );
    } else {
        d.len = out.len;
        if !built::RASTERISES {
            say_digest(s);
        }
    }
}

/// A build that sends records and draws no pixels of its own (a panel's)
/// says what each frame sends: its draw stream's FNV-1a digest and
/// length, for the on-chip lane to compare with the same graph on a host.
#[inline(never)]
fn say_digest(s: &Session) {
    let d = unsafe { &*s.draw };
    let h = document::fnv(&d.buf[..d.len]);
    let mut m = *b"[prism] frame digest=00000000 bytes=0000000000";
    for k in 0..8 {
        m[28 - k] = b"0123456789abcdef"[(h >> (k * 4)) as usize & 15];
    }
    // The length's digits end at `e`, written from there back.
    let (mut e, mut v) = (36, d.len);
    loop {
        e += 1;
        v /= 10;
        if v == 0 {
            break;
        }
    }
    let (mut i, mut v) = (e, d.len);
    loop {
        i -= 1;
        *fixed::at_mut(&mut m, i) = b'0' + (v % 10) as u8;
        v /= 10;
        if v == 0 {
            break;
        }
    }
    log(s, fixed::at(&m, ..e));
}

/// Send the frame's draw stream on; whether anything moved. The frame is
/// done when all of it has gone.
fn send_draw(s: &mut Session) -> bool {
    let sys = unsafe { &*s.syscalls };
    let d = unsafe { &mut *s.draw };
    let mut moved = false;
    while d.sent < d.len {
        let n = (d.len - d.sent).min(CHUNK_BYTES);
        let w = unsafe { (sys.channel_write)(s.draw_out, d.buf.as_ptr().add(d.sent), n) };
        if w <= 0 {
            return moved;
        }
        d.sent += w as usize;
        moved = true;
    }
    s.in_frame = false;
    true
}

/// Move the frame on: send what is pending, rasterising the next band
/// when the last has gone. At most one band is rasterised per call, and
/// sending stops when the sink pushes back. Returns whether anything moved.
#[inline(never)]
fn advance_frame(s: &mut Session) -> bool {
    if !s.draw.is_null() {
        return send_draw(s);
    }
    // A build that draws no pixels never has a frame here (`module_step`
    // drops it): the band path and the rasteriser fold away.
    if !built::RASTERISES {
        s.in_frame = false;
        return false;
    }
    let sys = unsafe { &*s.syscalls };
    let mut moved = false;
    let mut rendered = false;
    loop {
        if s.band_sent < s.band_len {
            let len = ((s.band_len - s.band_sent) as usize).min(CHUNK_BYTES);
            let w = unsafe {
                (sys.channel_write)(s.pixels_out, s.band.as_ptr().add(s.band_sent as usize), len)
            };
            if w <= 0 {
                return moved;
            }
            s.band_sent += w as u32;
            moved = true;
            continue;
        }
        if s.next_row >= s.end_row {
            s.in_frame = false;
            return true;
        }
        if rendered {
            return moved;
        }
        // As many rows as the band holds in the frame's format: RGBA8
        // takes twice RGB565's bytes, so its bands are shorter when wide.
        let bpp = vr::bytes_per_pixel(s.format).unwrap_or(2) as i32;
        let rows = BAND_ROWS.min(s.end_row - s.next_row).min(
            (s.band.len() as i32 - REGION_HDR as i32)
                .checked_div(s.dev_w * bpp)
                .unwrap_or(0),
        );
        if !s.renderer.is_null() {
            let r = unsafe { &mut *s.renderer };
            r.band(
                s.next_row,
                rows,
                s.dev_w,
                &mut s.band[REGION_HDR..],
                s.format,
            );
        }
        let header = vr::Header {
            surface_w: s.dev_w as u16,
            surface_h: s.dev_h as u16,
            format: s.format,
            flags: if s.next_row + rows >= s.end_row {
                vr::FLAG_LAST
            } else {
                0
            } | if s.damaged { vr::FLAG_DAMAGE } else { 0 },
            x: 0,
            y: s.next_row as u16,
            w: s.dev_w as u16,
            h: rows as u16,
        };
        if let Ok(h) = header.encode() {
            for (k, b) in h.iter().enumerate() {
                s.band[k] = *b;
            }
        }
        s.band_len = (REGION_HDR + (s.dev_w * rows * bpp) as usize) as u32;
        s.band_sent = 0;
        s.next_row += rows;
        rendered = true;
        moved = true;
    }
}

/// The document timeline's time from `clock` (`clock.time`, µs): a frame
/// when what is shown changes with it. Read after every other input, so
/// a frame nothing else asked for is the timeline's alone (`tick`).
#[inline(never)]
fn read_clock(s: &mut Session) {
    if !anim::ON || s.clock_in < 0 {
        return;
    }
    let sys = unsafe { &*s.syscalls };
    let mut b = [0u8; 8];
    let mut got = false;
    loop {
        let poll = unsafe { (sys.channel_poll)(s.clock_in, POLL_IN) };
        if poll <= 0 || (poll as u32 & POLL_IN) == 0 {
            break;
        }
        let (ty, len) = unsafe { msg_read(sys, s.clock_in, b.as_mut_ptr(), b.len()) };
        if ty == 0 {
            break;
        }
        got |= ty == CLOCK_TIME && len >= 8;
    }
    if got {
        s.fresh = true;
        s.clock_asked = false;
        s.input.time.now = u64::from_le_bytes(b) as i64;
        if s.input.time.active {
            s.tick = !s.dirty;
            s.dirty = true;
        }
    }
}

/// A frame the timeline alone changed, to a display keeping its frame:
/// only the rows the animated boxes cover, now or in the last frame (a
/// transformed or shadowed box, its whole clip), as damage regions.
#[inline(never)]
fn damage_rows(s: &mut Session) {
    let t = &s.input.time;
    let (mut y0, mut y1) = (i32::MAX, i32::MIN);
    for &id in fixed::at(&t.boxes, ..t.nboxes) {
        let n = s.tree.node(id);
        let x = s.tree.ext(id);
        let mut r = n.rect;
        if x.xf != 0 || x.sh != 0 || x.translate != [layout::Size::AUTO; 2] {
            r = n.clip_rect;
        }
        y0 = y0.min(r.y);
        y1 = y1.max(r.y + r.h);
        // What it holds.
        let mut c = s.tree.first_child(id);
        while c != layout::NONE && c != id {
            let k = s.tree.node(c).rect;
            y0 = y0.min(k.y);
            y1 = y1.max(k.y + k.h);
            let f = s.tree.first_child(c);
            c = if f != layout::NONE {
                f
            } else {
                next_in(&s.tree, c, id)
            };
        }
    }
    let k = s.scale;
    let now = if y0 < y1 {
        (
            (draw::dev(y0, k) / draw::FX - 2).max(0),
            (draw::dev(y1, k) / draw::FX + 3).min(s.dev_h),
        )
    } else {
        (0, 0)
    };
    if s.tick && s.damage != 0 && s.draw.is_null() {
        s.damaged = true;
        s.next_row = now.0.min(s.rows.0);
        s.end_row = now.1.max(s.rows.1);
        if s.next_row >= s.end_row {
            s.in_frame = false;
        }
    }
    s.rows = now;
}

/// The node after `c` in pre-order within `root`'s subtree, or `NONE`.
fn next_in(t: &Tree, mut c: u16, root: u16) -> u16 {
    loop {
        let n = t.next_sibling(c);
        if n != layout::NONE {
            return n;
        }
        c = t.parent_of(c);
        if c == layout::NONE || c == root {
            return layout::NONE;
        }
    }
}

/// Read the document image on until it is whole; then take its chrome and
/// draw.
#[inline(never)]
fn load_document(s: &mut Session) {
    if s.doc_len > 0 || s.doc_failed {
        return;
    }
    let sys = unsafe { &*s.syscalls };
    match s.fonts.poll(sys) {
        fonts::Load::Pending => return,
        fonts::Load::Done => {}
        fonts::Load::Failed(_) => {
            s.doc_failed = true;
            log(s, b"[prism] cannot read a glyph pack `fonts` names");
            return;
        }
    }
    if s.live {
        // Images come from the compiler (`read_images`).
        return;
    }
    match s.loader.poll(sys, &mut s.doc) {
        doc_load::Load::Pending => {}
        doc_load::Load::Failed => {
            s.doc_failed = true;
            // Its start is there when it is larger than the session holds.
            if !refused_image(s) {
                log(s, b"[prism] cannot read the document image");
            }
        }
        doc_load::Load::Done(n) => accept(s, n),
    }
}

/// Read `buf.len()` bytes of an FMP message already in `chan`.
fn read_exact(sys: &SyscallTable, chan: i32, buf: &mut [u8]) -> bool {
    let mut got = 0;
    while got < buf.len() {
        let r = unsafe { (sys.channel_read)(chan, buf.as_mut_ptr().add(got), buf.len() - got) };
        if r <= 0 {
            return false;
        }
        got += r as usize;
    }
    true
}

/// A call's request body, read from `chan` as it is sent, `left` counting
/// it down: the one body every call takes (one copy of `Call::ask` and
/// `pump`); a call without one never reads it.
fn body_from<'a>(
    sys: &'a SyscallTable,
    chan: i32,
    left: &'a mut usize,
) -> impl FnMut(&mut [u8]) + 'a {
    move |dst| {
        read_exact(sys, chan, dst);
        *left -= dst.len();
    }
}

/// Drop `n` bytes of an FMP message's payload.
fn skip(sys: &SyscallTable, chan: i32, mut n: usize) {
    let mut scratch = [0u8; 64];
    while n > 0 {
        let k = n.min(scratch.len());
        if !read_exact(sys, chan, fixed::at_mut(&mut scratch[..], ..k)) {
            return;
        }
        n -= k;
    }
}

/// The next edit on `style`: its call's target and its payload's length.
/// Messages of other types are dropped.
fn next_edit(sys: &SyscallTable, chan: i32) -> Option<(&'static [u8], usize)> {
    loop {
        let p = unsafe { (sys.channel_poll)(chan, abi::poll::IN) };
        if p <= 0 || (p as u32 & abi::poll::IN) == 0 {
            return None;
        }
        let mut h = [0u8; 6];
        if !read_exact(sys, chan, &mut h) {
            return None;
        }
        let ty = u32::from_le_bytes([h[0], h[1], h[2], h[3]]);
        let len = u16::from_le_bytes([h[4], h[5]]) as usize;
        let target = match ty {
            EDIT_STYLE => front_end::STYLE,
            EDIT_HTML => front_end::HTML,
            EDIT_OPEN => front_end::OPEN,
            _ => {
                skip(sys, chan, len);
                continue;
            }
        };
        return Some((target, len));
    }
}

/// Ask the compiler for images (`call.rs`): the document at first, then
/// one call for each edit on `style`, once the glyph packs are in (an
/// image binds them); take an answer whole into `stage`, and an image so
/// taken between frames, as the document on screen.
#[inline(never)]
fn read_images(s: &mut Session) {
    if !LIVE || !s.live {
        return;
    }
    let sys = unsafe { &*s.syscalls };
    if s.fonts.poll(sys) != fonts::Load::Done {
        return;
    }
    let (req, edits) = (s.compile_out, s.style_in);
    if s.staged == 0 {
        let ev = s
            .call
            .poll(sys, req, s.compiled_in, &mut s.stage, front_end::IMAGE_TYPE);
        match ev {
            call::Event::None => {}
            call::Event::Answer {
                outcome,
                typed,
                len,
            } if outcome == abi::contracts::exchange::outcome::OK => {
                if typed {
                    s.staged = len;
                } else {
                    log(s, b"[prism] the compiler's answer is not a document image");
                }
            }
            call::Event::Answer { len, .. } => {
                log(s, b"[prism] the document does not compile:");
                // The first lines of the diagnostics.
                let n = len.min(512);
                log(s, &s.stage[..n]);
                if s.doc_len == 0 {
                    s.doc_failed = true;
                }
            }
            call::Event::TooLarge => log(
                s,
                b"[prism] the compiled document is larger than this session holds",
            ),
            call::Event::Broken => log(
                s,
                b"[prism] an answer from the compiler ended incomplete: the document on screen stays",
            ),
        }
    }
    // The edit being sent, as the compiler grants room for it.
    s.call
        .pump(sys, req, body_from(sys, edits, &mut s.edit_left));
    if !s.call.open() && s.edit_left > 0 {
        // Answered before all of it went: the rest is not wanted.
        skip(sys, edits, s.edit_left);
        s.edit_left = 0;
    }
    if s.staged == 0 && s.call.idle() {
        let (target, len) = if !s.opened {
            (front_end::OPEN, 0)
        } else if edits < 0 {
            (&[][..], 0)
        } else {
            next_edit(sys, edits).unwrap_or((&[], 0))
        };
        if !target.is_empty() {
            s.opened = true;
            s.calls = s.calls.wrapping_add(1);
            let mut id = [0u8; abi::contracts::exchange::ID_LEN];
            fixed::put(&mut id, 0, &s.calls.to_le_bytes());
            s.edit_left = len;
            // What this session is, so the compiler refuses what it would.
            let mut meta = [0u8; front_end::HOLDS_BYTES + 16];
            let mut w = abi::contracts::exchange::MetaWriter::new(&mut meta);
            w.begin(front_end::HOLDS);
            for v in core::iter::once(&built::CAPS).chain(&s.holds[..caps::CAPACITIES]) {
                w.push(&v.to_le_bytes());
            }
            w.end();
            let n = w.finish().unwrap_or(0);
            s.call.ask(
                sys,
                req,
                id,
                target,
                fixed::at(&meta, ..n),
                len,
                s.stage.len(),
                body_from(sys, edits, &mut s.edit_left),
            );
        }
    }
    if s.staged > 0 && !s.in_frame && s.making == MAKE_NONE {
        let n = s.staged;
        s.staged = 0;
        fixed::put(&mut s.doc, 0, &s.stage[..n]);
        accept(s, n);
    }
}

/// The answer a call's record was refused with (`call.rs`): the compiler's,
/// then the decoder's; 0 while none was.
fn calls_refused(s: &Session) -> i32 {
    let rc = s.call.refused();
    if rc != 0 || s.rasters.is_null() {
        return rc;
    }
    unsafe { (*s.rasters).call.refused() }
}

/// A new document: an answer still coming for an image is given up, the
/// last document's images this one names by the same URL are kept (a live
/// edit), the rest let go, and this one's others decoded.
/// Without a decoder wired its raster images are laid out and not drawn,
/// which is logged.
#[inline(never)]
fn reset_rasters(s: &mut Session) {
    let sys = unsafe { &*s.syscalls };
    if images::RASTER_BYTES == 0 || s.rasters.is_null() {
        let raster = doc(&s.doc, s.doc_len).is_ok_and(|d| {
            (0..d.resource_count()).any(|k| d.resource(k).dest == resource::dest::IMAGE)
        });
        if raster {
            log(
                s,
                b"[prism] the document's raster images are not drawn: no loader is wired to `decode`",
            );
        }
        return;
    }
    let r = unsafe { &mut *s.rasters };
    if r.phase >= R_HEAD {
        r.call.abort(
            sys,
            s.decode_out,
            abi::contracts::exchange::abort::UNDELIVERABLE,
        );
    }
    unsafe { (sys.heap_free)(r.px) };
    r.px = ptr::null_mut();
    let doc = doc(&s.doc, s.doc_len).ok();
    let (old, mut hash, mut done, mut used) = (r.hash, [0u64; 32], 0u32, 0usize);
    s.images.release(
        |key, w, h| {
            let was = old[key.wrapping_sub(images::DOC_KEY) as usize & 31];
            let Some(k) = doc.as_ref().and_then(|d| {
                (0..d.resource_count().min(32)).find(|&k| {
                    d.resource(k).dest == resource::dest::IMAGE && url_hash(d.resource(k)) == was
                })
            }) else {
                return 0;
            };
            hash[k] = was;
            done |= 1 << k;
            used += w as usize * h as usize * 4;
            images::raster_key(k)
        },
        |px| unsafe { (sys.heap_free)(px.sub(vr::HEADER) as *mut u8) },
    );
    r.at = 0;
    r.phase = R_IDLE;
    r.hash = hash;
    r.done = done;
    r.used = used;
}

/// Image resource `r`'s URL as it is asked for (resolved, or as written),
/// hashed (64-bit FNV-1a): what a kept image is known by.
fn url_hash(r: document::Resource) -> u64 {
    let url = if r.resolved.is_empty() {
        r.url
    } else {
        r.resolved
    };
    url.iter().fold(0xcbf2_9ce4_8422_2325, |h, &c| {
        (h ^ c as u64).wrapping_mul(0x0100_0000_01b3)
    })
}

/// Log what became of raster image `k`, its URL named: `why`.
fn raster_log(s: &Session, k: usize, why: &[u8]) {
    let Ok(doc) = doc(&s.doc, s.doc_len) else {
        return;
    };
    let mut m = Arr([0u8; 320]);
    let mut o = resource::Out::new(&mut m);
    o.put(b"[prism] the image `");
    o.put(doc.resource(k).url);
    o.put(b"` is not drawn: ");
    o.put(why);
    let n = o.len;
    log(s, &m[..n]);
}

/// Whether a box showing raster resource `k` is within `m` fx of the
/// viewport, edges inclusive: the reference browser's lazy-load margin is 600 px each
/// side, measured through each box that clips it on the way: a
/// scrollport (`overflow` other than `clip`) with the same margin, an
/// `overflow: clip` box without one.
#[cfg(feature = "raster")]
fn near(t: &Tree, k: usize, m: i32) -> bool {
    use layout::Position as P;
    let cut = |r: &mut [i32; 4], c: draw::Rect, m: i32| {
        r[0] = r[0].max(c.x - m);
        r[1] = r[1].max(c.y - m);
        r[2] = r[2].min(c.x + c.w + m);
        r[3] = r[3].min(c.y + c.h + m);
        r[0] <= r[2] && r[1] <= r[3]
    };
    (0..t.len() as u16).any(|i| {
        let n = t.node(i);
        let mut r = [n.rect.x, n.rect.y, n.rect.x + n.rect.w, n.rect.y + n.rect.h];
        if n.image & layout::RASTER == 0 || (n.image >> 16 & 0x7FFF) as usize != k {
            return false;
        }
        // Up its containing blocks: a fixed box is clipped by the viewport
        // alone, an absolute one by its positioned ancestor's chain.
        let mut a = i;
        while a != 0 && t.node(a).position != P::Fixed {
            let abs = t.node(a).position == P::Absolute;
            a = t.parent_of(a);
            while abs && a != 0 && t.node(a).position == P::Static {
                a = t.parent_of(a);
            }
            let p = t.node(a);
            let m = if p.clip_only { 0 } else { m };
            if a != 0 && p.clip && !cut(&mut r, t.padding_box(a as usize), m) {
                return false;
            }
        }
        cut(&mut r, t.viewport(), m)
    })
}

/// Decode the document's raster images, one at a time in document
/// order (`Rasters`): ask the loader for the next one decoded, take its
/// header and then its pixels, and hold them for the frame.
#[inline(never)]
fn read_rasters(s: &mut Session) {
    use abi::contracts::exchange as ex;
    if images::RASTER_BYTES == 0 || s.rasters.is_null() || s.doc_len == 0 {
        return;
    }
    let sys = unsafe { &*s.syscalls };
    let r = unsafe { &mut *s.rasters };
    let (req, resp) = (s.decode_out, s.decoded_in);
    match r.phase {
        R_IDLE => {
            let Ok(doc) = doc(&s.doc, s.doc_len) else {
                return;
            };
            // A lazy image (`loading=lazy`) once its box is near.
            #[cfg(feature = "raster")]
            let lazy_ok = |k: usize| !doc.resource_lazy(k) || near(&s.tree, k, 600 * FX);
            #[cfg(not(feature = "raster"))]
            let lazy_ok = |_: usize| true;
            // From the first: a lazy one passed over may be near now.
            let Some(k) = (0..doc.resource_count()).find(|&k| {
                doc.resource(k).dest == resource::dest::IMAGE && r.done & 1 << k == 0 && lazy_ok(k)
            }) else {
                return;
            };
            if !r.call.idle() {
                return;
            }
            r.at = k;
            r.done |= 1 << k;
            let res = doc.resource(k);
            r.hash[k & 31] = url_hash(res);
            let mut meta = [0u8; 128];
            let mut w = ex::MetaWriter::new(&mut meta);
            w.put(resource::meta::DESTINATION, b"image");
            w.put(
                ex::META_ACCEPT,
                b"application/vnd.nanocloud.fluxor.video-raster.v1; format=rgba8",
            );
            let ml = w.finish().unwrap_or(0);
            r.calls = r.calls.wrapping_add(1);
            let mut id = *b"prism.image...";
            fixed::put(&mut id, 10, &r.calls.to_le_bytes());
            let url = if res.resolved.is_empty() {
                res.url
            } else {
                res.resolved
            };
            // The header alone first: its size sizes the pixels' block.
            if r.call.ask(
                sys,
                req,
                id,
                url,
                fixed::at(&meta, ..ml),
                0,
                vr::HEADER,
                body_from(sys, -1, &mut 0),
            ) {
                r.phase = R_HEAD;
            } else {
                raster_log(s, k, b"its URL does not fit a request");
            }
        }
        _ => {
            r.call.pump(sys, req, body_from(sys, -1, &mut 0));
            let buf: &mut [u8] = if r.phase == R_HEAD {
                &mut r.hdr
            } else {
                unsafe { core::slice::from_raw_parts_mut(r.px, r.px_len) }
            };
            let ev = r.call.poll(sys, req, resp, buf, vr::MEDIA_TYPE.as_bytes());
            let k = r.at;
            let mut eb = Arr([0u8; 48]);
            let why: &[u8] = match ev {
                call::Event::None if r.phase == R_HEAD && r.call.got() == vr::HEADER => {
                    let h = vr::Header::decode(&r.hdr).ok();
                    let len = h.map_or(0, |h| h.w as usize * h.h as usize * 4);
                    if h.is_none_or(|h| h.format != vr::FORMAT_RGBA8) {
                        b"the decoder's answer is not an RGBA8 raster"
                    } else if r.used + len > images::RASTER_BYTES {
                        b"its pixels pass the 8 MiB the session holds for a document's images"
                    } else {
                        let block = unsafe { (sys.heap_alloc)((vr::HEADER + len) as u32) };
                        if block.is_null() {
                            b"the heap cannot hold its pixels"
                        } else if !r.call.grant(sys, req, len as u32) {
                            unsafe { (sys.heap_free)(block) };
                            return;
                        } else {
                            unsafe { ptr::copy_nonoverlapping(r.hdr.as_ptr(), block, vr::HEADER) };
                            r.px = block;
                            r.px_len = vr::HEADER + len;
                            r.phase = R_PIXELS;
                            return;
                        }
                    }
                }
                call::Event::None => return,
                call::Event::Answer {
                    outcome,
                    typed: true,
                    len,
                } if outcome == ex::outcome::OK && r.phase == R_PIXELS && len == r.px_len => {
                    let h = vr::Header::decode(&r.hdr).ok();
                    let (w, ht) = h.map_or((0, 0), |h| (h.w, h.h));
                    let px = unsafe { r.px.add(vr::HEADER) };
                    if s.images.hold(images::raster_key(k), w, ht, px) {
                        r.used += r.px_len - vr::HEADER;
                        r.px = ptr::null_mut();
                        r.phase = R_IDLE;
                        s.dirty = true;
                        return;
                    }
                    b"the session holds eight images at most"
                }
                call::Event::Answer { .. } if !r.call.error().is_empty() => {
                    // The loader's typed error (`not_found`, `denied`, ...).
                    let mut o = resource::Out::new(&mut eb);
                    o.put(b"the loader answered `");
                    o.put(r.call.error());
                    o.put(b"`");
                    let n = o.len;
                    &eb[..n]
                }
                call::Event::Answer { outcome, .. } if outcome == ex::outcome::REFUSED => {
                    b"the decoder refused its type"
                }
                call::Event::Answer { outcome, .. } if outcome == ex::outcome::TOO_LARGE => {
                    b"the decoder found it too large"
                }
                _ => b"the decoder failed on it (a malformed or truncated image)",
            };
            if r.call.open() {
                r.call.abort(sys, req, ex::abort::UNDELIVERABLE);
            }
            unsafe { (sys.heap_free)(r.px) };
            r.px = ptr::null_mut();
            r.phase = R_IDLE;
            raster_log(s, k, why);
            // Nothing is drawn for it: the next image is asked for in the
            // next step.
            unsafe { dev_wake_self(sys) };
        }
    }
}

/// Whether the session refuses the image in `doc`, of which it may hold
/// only the start, logged: the capability it lacks, or the capacity it
/// holds too little of with both figures, by name.
#[inline(never)]
fn refused_image(s: &Session) -> bool {
    let b = &s.doc[..document::HEADER];
    if b[..4] != document::MAGIC {
        return false;
    }
    let needs = document::u32_at(b, document::H_NEEDS);
    let record = document::capacities(b);
    let Some(holds) = s.holds.first_chunk() else {
        return false;
    };
    let Err(why) = caps::admit(built::CAPS, holds, needs, record) else {
        return false;
    };
    let cap = match why {
        caps::Refusal::Capability(cap) => cap,
        caps::Refusal::Capacity(k, needs) => {
            short(
                s,
                b"the document needs",
                caps::capacity_name(k),
                needs,
                holds[k],
            );
            return true;
        }
    };
    let mut m = Arr([0u8; 160]);
    let mut o = resource::Out::new(&mut m);
    o.put(b"[prism] the document needs `");
    o.put(caps::cap_name(cap));
    o.put(b"`, which this session lacks");
    let n = o.len;
    log(s, &m[..n]);
    true
}

/// The first of the document's static needs its grants do not
/// reach: a file outside every root, an http(s) URL outside every origin,
/// or a URL needing either that could not be resolved when it was
/// compiled. Deny by default: no `roots` grants no file. `None` when every
/// need is granted.
fn ungranted(s: &Session, doc: &document::Doc) -> Option<usize> {
    let origins = &s.origins[..s.origins_len];
    (0..doc.resource_count()).find(|&k| {
        let r = doc.resource(k);
        match r.need {
            document::NEED_FILES => !granted_file(s, r.resolved),
            document::NEED_HTTP => {
                let mut buf = Arr([0u8; 1024]);
                let mut o = resource::Out::new(&mut buf);
                let ok = resource::origin(r.resolved, &mut o) && !o.over;
                let n = if ok { o.len } else { 0 };
                let origin = &buf[..n];
                !ok || !origins.split(|&c| c == b',').any(|g| {
                    let g = resource::trim(g);
                    let g = match g {
                        // `*`: any origin, as the loader's ceiling.
                        [b'*'] => return true,
                        [g @ .., b'/'] => g,
                        g => g,
                    };
                    resource::eq_ci(g, origin)
                })
            }
            _ => false,
        }
    })
}

/// Whether a root grants the file a resource resolved to `url` names: a
/// `file:` URL's path under a directory root, a graph asset's URL (a page
/// read from an asset names `asset://<dir>/<path>`) at or under an asset
/// root (`${asset:<dir>}/<path>`), or either whose last
/// segment is the name of a root that is one asset (`${asset:<name>}`,
/// `asset://<name>` in a browser bundle).
fn granted_file(s: &Session, url: &[u8]) -> bool {
    let mut buf = Arr([0u8; 1024]);
    let mut o = resource::Out::new(&mut buf);
    let path = if url.starts_with(b"asset://") {
        url
    } else {
        let ok = resource::file_path(url, &mut o).is_ok() && !o.over;
        let n = o.len;
        if !ok {
            return false;
        }
        fixed::at(&buf, ..n)
    };
    let name = fixed::at(
        path,
        path.iter().rposition(|&c| c == b'/').map_or(0, |i| i + 1)..,
    );
    s.roots[..s.roots_len]
        .split(|&c| c == b',')
        .map(resource::trim)
        .any(|root| {
            let mut nb = Arr([0u8; GRANTS_BYTES]);
            let mut no = resource::Out::new(&mut nb);
            if let Some(one) = root.strip_prefix(b"asset://") {
                if one == name {
                    return true;
                }
                no.put(root);
            } else if root.starts_with(b"/") {
                resource::normalize(root, &mut no);
            } else {
                return false;
            }
            let (mut n, over) = (no.len, no.over);
            while n > 1 && nb[n - 1] == b'/' {
                n -= 1;
            }
            !over && resource::under(path, &nb[..n])
        })
}

/// Whether the session refuses `doc` for a static need its grants do not
/// reach, logged with the capability, by name, and the URL.
fn refused_need(s: &Session, doc: &document::Doc) -> bool {
    let Some(k) = ungranted(s, doc) else {
        return false;
    };
    let r = doc.resource(k);
    let mut m = Arr([0u8; 320]);
    let mut o = resource::Out::new(&mut m);
    o.put(b"[prism] the document needs `");
    o.put(if r.need == document::NEED_HTTP {
        resource::capability::HTTP
    } else {
        resource::capability::FILESYSTEM
    });
    o.put(b"` for `");
    o.put(if r.resolved.is_empty() {
        r.url
    } else {
        r.resolved
    });
    o.put(b"`, which this session's grants (`");
    o.put(if r.need == document::NEED_HTTP {
        b"origins".as_slice()
    } else {
        b"roots".as_slice()
    });
    o.put(b"`) do not reach");
    let n = o.len;
    log(s, &m[..n]);
    true
}

/// Take the image now in `doc[..n]`: its chrome, admission and fonts.
fn accept(s: &mut Session, n: usize) {
    {
        {
            match document::Doc::parse(&s.doc[..n]) {
                Ok(doc) if refused_image(s) || refused_need(s, &doc) => {
                    s.doc_failed = true;
                }
                Ok(doc) => {
                    (s.clear, s.focus, s.focus_w) = instance::chrome(&doc);
                    // Its rows are another image's: what ran starts over.
                    s.input.time.reset();
                    match instance::bind_fonts(&doc, &s.fonts, &mut s.tree) {
                        Ok(()) => {
                            s.doc_len = n;
                            s.dirty = true;
                            // Its media elements, opened on `media`.
                            s.nmedia = doc.media_count().min(s.media.len());
                            for k in 0..s.nmedia {
                                let m = doc.media(k);
                                s.media[k] = MediaEl {
                                    values: media::Values::of(m.name),
                                    flags: m.flags,
                                    first: m.first,
                                    sources: m.sources,
                                    cand: 0,
                                    state: 0,
                                    time: 0,
                                    duration: 0,
                                    opened: false,
                                };
                            }
                            media_values(s);
                            reset_rasters(s);
                            // A new document's pictures are not the last
                            // one's: the next frame starts a new stream.
                            unsafe {
                                if !s.draw.is_null() {
                                    (*s.draw).enc.reset();
                                }
                                if !s.renderer.is_null() {
                                    (*s.renderer).reset();
                                }
                            }
                        }
                        Err(why) => {
                            s.doc_failed = true;
                            log(
                                s,
                                match why {
                                    instance::FontsMismatch::Count => b"[prism] `fonts` names a different number of glyph packs than the document was compiled with".as_slice(),
                                    instance::FontsMismatch::Digest(_) => b"[prism] a glyph pack in `fonts` was baked from another font file than the document was compiled with",
                                },
                            );
                        }
                    }
                }
                Err(_) => {
                    s.doc_failed = true;
                    log(s, b"[prism] the document is not a document image");
                }
            }
        }
    }
}

/// Drain traits records, keeping the latest geometry.
#[inline(never)]
fn read_traits(s: &mut Session) {
    if s.traits_in < 0 {
        return;
    }
    let sys = unsafe { &*s.syscalls };
    loop {
        let poll = unsafe { (sys.channel_poll)(s.traits_in, POLL_IN) };
        if poll <= 0 || (poll as u32 & POLL_IN) == 0 {
            return;
        }
        let n = unsafe { (sys.channel_read)(s.traits_in, s.traits_buf.as_mut_ptr(), TRAITS_BYTES) };
        if n != TRAITS_BYTES as i32 {
            return;
        }
        let b = &s.traits_buf;
        if b[0] != st::MSG_TRAITS || b[21] == st::DISPLAY_HEADLESS {
            continue;
        }
        let w = u16::from_le_bytes([b[4], b[5]]) as i32;
        let h = u16::from_le_bytes([b[6], b[7]]) as i32;
        // Device pixel ratio x 8 (0 unreported, so 1), kept in eighths.
        let dpr8 = b[22] as i32;
        let k = if dpr8 == 0 { draw::K1 } else { dpr8 };
        if w != s.want_w || h != s.want_h || b[2] != s.want_class || k != s.want_scale {
            s.want_w = w;
            s.want_h = h;
            s.want_scale = k;
            s.want_class = b[2];
            s.refused_size = false;
            s.dirty = true;
        }
    }
}

/// Read one fixed-size input record from `chan` into `input_buf`.
fn read_record(s: &mut Session, chan: i32) -> bool {
    if chan < 0 {
        return false;
    }
    let sys = unsafe { &*s.syscalls };
    let poll = unsafe { (sys.channel_poll)(chan, POLL_IN) };
    if poll <= 0 || (poll as u32 & POLL_IN) == 0 {
        return false;
    }
    let n = unsafe { (sys.channel_read)(chan, s.input_buf.as_mut_ptr(), INPUT_BYTES) };
    n == INPUT_BYTES as i32
}

/// Act on what an input record did: send the command, apply it, repaint.
fn handle(s: &mut Session, out: interact::Outcome) {
    // Gamepad buttons send no commands: `sync_gamepad` reports them.
    let out = interact::Outcome {
        activated: if out.activated.verb == interact::GAMEPAD {
            Target::NONE
        } else {
            out.activated
        },
        released: if out.released.verb == interact::GAMEPAD {
            Target::NONE
        } else {
            out.released
        },
        ..out
    };
    // A slide releases one held key before pressing the next.
    if !out.released.is_none() {
        emit(
            s,
            Target {
                verb: interact::RELEASE,
                ..out.released
            },
        );
    }
    if !out.activated.is_none() {
        // A text field is focused by activating it; it sends no command.
        let n = s.tree.find(out.activated.verb, out.activated.arg);
        if n != layout::NONE && s.tree.node(n).edit != 0 {
            s.dirty = true;
        } else {
            emit(s, out.activated);
        }
    }
    if out.repaint {
        s.dirty = true;
    }
}

// --- Text fields and the accessibility tree ------------------------------

/// The focused text field's node and the model text it edits, or
/// `(NONE, 0)`.
#[inline(never)]
fn focused_field(s: &Session) -> (u16, u32) {
    let f = s.input.focus;
    if f.is_none() {
        return (layout::NONE, 0);
    }
    let n = s.tree.find(f.verb, f.arg);
    if n == layout::NONE || s.tree.node(n).edit == 0 {
        return (layout::NONE, 0);
    }
    (n, s.tree.node(n).edit)
}

/// A control's identity in the accessibility tree: its command and
/// argument, so it outlives the frame it was drawn in. 1 is the root.
fn access_id(n: &layout::Node) -> u32 {
    let id = n.verb.rotate_left(7) ^ n.arg as u32 ^ if n.has_arg { 0x8000_0000 } else { 0 };
    if id <= 1 || id == ax::NO_NODE {
        id ^ 0x5A5A_0000
    } else {
        id
    }
}

/// The control with accessibility identity `id`, or `NONE`.
fn control_of(s: &Session, id: u32) -> u16 {
    for i in 0..s.tree.len() {
        let n = s.tree.node(i as u16);
        if n.verb != 0 && n.verb != interact::GAMEPAD && access_id(n) == id {
            return i as u16;
        }
    }
    layout::NONE
}

/// Read the text records the platform's text machinery sent and apply them
/// to the field each names (or the focused one).
fn read_text(s: &mut Session) {
    if s.access.is_null() || s.text_in < 0 {
        return;
    }
    let sys = unsafe { &*s.syscalls };
    loop {
        let a = unsafe { &mut *s.access };
        let room = a.carry.len() - a.carry_len;
        let n = if room > 0 {
            unsafe { (sys.channel_read)(s.text_in, a.carry.as_mut_ptr().add(a.carry_len), room) }
        } else {
            0
        };
        if n > 0 {
            a.carry_len += n as usize;
        }
        let mut used = 0;
        // The records as they stand in the carry buffer: their target, what
        // they do, and their text's place in it.
        let mut edits = [(0u32, Edit::Select(0, 0), 0usize, 0usize); 8];
        let mut ne = 0;
        while ne < edits.len() {
            match tx::parse(&a.carry[used..a.carry_len]) {
                tx::Parse::Record { record, consumed } => {
                    used += consumed;
                    let at = |t: &str| t.as_ptr() as usize - a.carry.as_ptr() as usize;
                    edits[ne] = match record {
                        tx::Record::Commit { target, text, .. } => {
                            (target, Edit::Commit, at(text), text.len())
                        }
                        tx::Record::Delete {
                            target,
                            before,
                            after,
                        } => (target, Edit::Delete(before, after), 0, 0),
                        tx::Record::Select {
                            target,
                            anchor,
                            focus,
                        } => (target, Edit::Select(anchor, focus), 0, 0),
                        tx::Record::Compose {
                            target,
                            end,
                            preedit,
                            ..
                        } => (target, Edit::Compose(end), at(preedit), preedit.len()),
                    };
                    ne += 1;
                }
                tx::Parse::NeedMore => break,
                tx::Parse::Fault { skip, .. } => {
                    used = if skip == 0 { a.carry_len } else { used + skip };
                }
            }
        }
        let mut text = Arr([0u8; tx::TEXT_MAX]);
        for &(target, edit, at, len) in fixed::at(&edits, ..ne) {
            let a = unsafe { &*s.access };
            for (d, b) in text.iter_mut().zip(&a.carry[at..at + len]) {
                *d = *b;
            }
            edit_field(s, target, edit, &text[..len]);
        }
        let a = unsafe { &mut *s.access };
        // What is left moves to the front.
        let left = a.carry_len - used;
        for k in 0..left {
            a.carry[k] = a.carry[used + k];
        }
        a.carry_len = left;
        if n <= 0 && ne == 0 {
            return;
        }
    }
}

// W3C `KeyboardEvent.keyCode`s the session acts on.
const KEY_ENTER: u16 = 13;
const KEY_SPACE: u16 = 32;
const KEY_END: u16 = 35;
const KEY_HOME: u16 = 36;
const KEY_LEFT: u16 = 37;
const KEY_UP: u16 = 38;
const KEY_RIGHT: u16 = 39;
const KEY_DOWN: u16 = 40;
const KEY_A: u16 = 65;

/// Read key records. In a focused text field, the keys that move its caret
/// and selection (a key whose effect came as text is the text record's);
/// elsewhere, arrows move focus as the pad does and Enter or Space
/// activates.
fn read_keys(s: &mut Session) {
    use abi::contracts::input::key as k;
    if s.keys_in < 0 {
        return;
    }
    let sys = unsafe { &*s.syscalls };
    loop {
        let mut b = [0u8; k::EVENT_SIZE];
        let n = unsafe { (sys.channel_read)(s.keys_in, b.as_mut_ptr(), b.len()) };
        if n != k::EVENT_SIZE as i32 {
            return;
        }
        let Some(e) = k::decode(&b) else { continue };
        if e.kind != k::KIND_DOWN || e.text {
            continue;
        }
        let (field, key) = focused_field(s);
        if field != layout::NONE {
            if key != s.field.key {
                let n = scalars(s.model.text(key));
                s.field = Field {
                    key,
                    caret: n,
                    anchor: n,
                    ..Field::NONE
                };
            }
            let len = scalars(s.model.text(key));
            let shift = e.modifiers & k::MOD_SHIFT != 0;
            let f = &mut s.field;
            let to = match e.key_code {
                KEY_LEFT if !shift && f.caret != f.anchor => Some(f.caret.min(f.anchor)),
                KEY_RIGHT if !shift && f.caret != f.anchor => Some(f.caret.max(f.anchor)),
                KEY_LEFT => Some(f.caret.saturating_sub(1)),
                KEY_RIGHT => Some((f.caret + 1).min(len)),
                KEY_HOME => Some(0),
                KEY_END => Some(len),
                KEY_A if e.modifiers & (k::MOD_CTRL | k::MOD_META) != 0 => {
                    f.anchor = 0;
                    Some(len)
                }
                _ => None,
            };
            if let Some(c) = to {
                let select_all = e.key_code == KEY_A;
                f.caret = c;
                if !shift && !select_all {
                    f.anchor = c;
                }
                s.dirty = true;
            }
            continue;
        }
        let bits = match e.key_code {
            KEY_UP => interact::PAD_UP,
            KEY_DOWN => interact::PAD_DOWN,
            KEY_LEFT => interact::PAD_LEFT,
            KEY_RIGHT => interact::PAD_RIGHT,
            KEY_ENTER | KEY_SPACE => interact::PAD_A,
            _ => continue,
        };
        // A press and its release, as the pad sends them.
        let out = s.input.pad(&s.tree, bits);
        handle(s, out);
        let out = s.input.pad(&s.tree, 0);
        handle(s, out);
    }
}

/// What a text record does to a field.
#[derive(Clone, Copy)]
enum Edit {
    /// Insert the record's text at the caret, replacing the selection.
    Commit,
    /// Delete the selection, else scalar values before and after the caret.
    Delete(u32, u32),
    /// Move the selection: anchor, caret.
    Select(u32, u32),
    /// The composition in progress (the record's text), or its end.
    Compose(bool),
}

/// Scalar values in `v`.
fn scalars(v: &[u8]) -> u32 {
    v.iter().filter(|&&b| b & 0xC0 != 0x80).count() as u32
}

/// The byte where scalar value `k` of `v` starts (its length past them).
fn byte_of(v: &[u8], k: u32) -> usize {
    let mut seen = 0;
    for (i, &b) in v.iter().enumerate() {
        if b & 0xC0 != 0x80 {
            if seen == k {
                return i;
            }
            seen += 1;
        }
    }
    v.len()
}

/// The longest prefix of `t` of whole scalar values within `room` bytes.
fn fit(t: &[u8], room: usize) -> usize {
    if t.len() <= room {
        return t.len();
    }
    let mut n = room;
    while n > 0 && t[n] & 0xC0 == 0x80 {
        n -= 1;
    }
    n
}

/// Apply one text record to a text field (`target`, or the focused field
/// for `NO_TARGET`): its value is the model text it shows, edited at the
/// caret and selection (scalar offsets), sent to the application after a
/// commit or a deletion (`model.MSG_FIELD`). A composition is drawn in the
/// field while it runs, over the value as it stood when it began.
fn edit_field(s: &mut Session, target: u32, edit: Edit, text: &[u8]) {
    let node = if target == tx::NO_TARGET {
        focused_field(s).0
    } else {
        control_of(s, target)
    };
    if node == layout::NONE || s.tree.node(node).edit == 0 {
        return;
    }
    let key = s.tree.node(node).edit;
    if key != s.field.key {
        // Another field: the caret at its end.
        s.field = Field { key, ..Field::NONE };
        let n = scalars(s.model.text(key));
        s.field.caret = n;
        s.field.anchor = n;
    }
    let mut v = Arr([0u8; model::VALUE_TEXT]);
    let mut n;
    {
        // The value: as it stood when a composition began, while it runs.
        let src: &[u8] = if s.field.composing {
            &s.field.value[..s.field.value_len]
        } else {
            s.model.text(key)
        };
        n = src.len().min(v.len());
        fixed::put(&mut v, 0, fixed::at(src, ..n));
    }
    let len = scalars(&v[..n]);
    let f = &mut s.field;
    f.caret = f.caret.min(len);
    f.anchor = f.anchor.min(len);
    let (lo, hi) = (f.caret.min(f.anchor), f.caret.max(f.anchor));
    let (blo, bhi) = (byte_of(&v[..n], lo), byte_of(&v[..n], hi));
    let mut changed = false;
    match edit {
        Edit::Commit => {
            let room = v.len() - (n - (bhi - blo));
            let t = fixed::at(text, ..fit(text, room));
            let tail = n - bhi;
            let mut tmp = Arr([0u8; model::VALUE_TEXT]);
            fixed::put(&mut tmp, 0, fixed::at(&v, bhi..n));
            fixed::put(&mut v, blo, t);
            fixed::put(&mut v, blo + t.len(), fixed::at(&tmp, ..tail));
            n = blo + t.len() + tail;
            f.caret = lo + scalars(t);
            f.anchor = f.caret;
            changed = true;
        }
        Edit::Delete(before, after) => {
            let (from, to) = if hi > lo {
                (lo, hi)
            } else {
                (lo.saturating_sub(before), (hi + after).min(len))
            };
            let (bf, bt) = (byte_of(&v[..n], from), byte_of(&v[..n], to));
            let tail = n - bt;
            for k in 0..tail {
                v[bf + k] = v[bt + k];
            }
            n = bf + tail;
            f.caret = from;
            f.anchor = from;
            changed = to > from;
        }
        Edit::Select(anchor, focus) => {
            f.anchor = anchor.min(len);
            f.caret = focus.min(len);
        }
        Edit::Compose(end) => {
            if end {
                f.composing = false;
                f.preedit_len = 0;
            } else {
                if !f.composing {
                    f.composing = true;
                    fixed::put(&mut f.value, 0, fixed::at(&v, ..n));
                    f.value_len = n;
                }
                let p = fit(text, f.preedit.len());
                fixed::at_mut(&mut f.preedit, ..p).copy_from_slice(fixed::at(text, ..p));
                f.preedit_len = p;
            }
        }
    }
    // What the field shows: the value, with the composition at the caret.
    let mut shown = Arr([0u8; model::VALUE_TEXT]);
    let f = &s.field;
    let at = byte_of(&v[..n], f.caret.min(f.anchor));
    let p = fit(&f.preedit[..f.preedit_len], shown.len() - n);
    fixed::put(&mut shown, 0, fixed::at(&v, ..at));
    fixed::put(&mut shown, at, fixed::at(&f.preedit, ..p));
    fixed::put(&mut shown, at + p, fixed::at(&v, at..n));
    s.model.set_text(key, &shown[..n + p]);
    s.dirty = true;
    if changed && s.commands_out >= 0 {
        let mut msg = Arr([0u8; 4 + model::VALUE_TEXT]);
        fixed::put(&mut msg, 0, &key.to_le_bytes());
        fixed::put(&mut msg, 4, fixed::at(&v, ..n));
        command(
            s,
            model::MSG_FIELD,
            &msg[..4 + n],
            b"a field's value was not sent",
        );
    }
}

/// Read what the accessibility mirror sends back: a press, a focus move, a
/// request for the whole tree.
fn read_actions(s: &mut Session) {
    if !ACCESS || s.access.is_null() || s.actions_in < 0 {
        return;
    }
    let sys = unsafe { &*s.syscalls };
    loop {
        let a = unsafe { &mut *s.access };
        let n = unsafe {
            (sys.channel_read)(
                s.actions_in,
                a.act.as_mut_ptr().add(a.act_len),
                ax::ACTION_SIZE - a.act_len,
            )
        };
        if n <= 0 {
            return;
        }
        a.act_len += n as usize;
        if a.act_len < ax::ACTION_SIZE {
            continue;
        }
        a.act_len = 0;
        let rec = a.act;
        match ax::decode_action(&rec) {
            Some(ax::Action::Activate { id }) => {
                let c = control_of(s, id);
                if c != layout::NONE {
                    let t = Target::of(&s.tree, c);
                    s.input.focus = t;
                    handle(
                        s,
                        interact::Outcome {
                            activated: t,
                            ..Default::default()
                        },
                    );
                }
            }
            Some(ax::Action::Focus { id }) => {
                let c = control_of(s, id);
                if c != layout::NONE {
                    s.input.focus = Target::of(&s.tree, c);
                    s.input.focus_visible = true;
                    s.dirty = true;
                }
            }
            Some(ax::Action::Resync { .. }) => unsafe { (*s.access).resync = true },
            _ => {}
        }
    }
}

/// Write the accessibility tree of the frame just laid out: a root, then
/// each control on screen (a command's node, a text field) with its name
/// (its text), bounds in surface fx and, for a field, its value; then the
/// focus. Sent only when it differs from the last, or when asked.
#[inline(never)]
fn build_tree(s: &mut Session) {
    if !ACCESS || s.access.is_null() || s.a11y_out < 0 {
        return;
    }
    let a = unsafe { &mut *s.access };
    if a.tree_sent < a.tree_len {
        // The last batch is still going out: the next frame's follows it.
        return;
    }
    let buf = &mut a.tree;
    let mut len = 0;
    let put = |r: Option<usize>, len: &mut usize| {
        if let Some(n) = r {
            *len += n;
        }
    };
    put(ax::write_tree(&mut buf[len..]), &mut len);
    let root = ax::Node {
        id: 1,
        parent: ax::NO_NODE,
        order: 0,
        role: ax::ROLE_GROUP,
        live: 0,
        states: 0,
        bounds: ax::Bounds {
            x: 0,
            y: 0,
            w: s.dev_w * FX,
            h: s.dev_h * FX,
        },
        value_min: 0,
        value_max: 0,
        value_now: 0,
        sel_anchor: 0,
        sel_focus: 0,
        name: "",
        value: "",
        description: "",
    };
    put(ax::write_node(&mut buf[len..], &root), &mut len);
    // Each node published: its id, or 0. Nodes come after their parents.
    s.ids.fill(0);
    let mut order = 0u16;
    for i in 0..s.tree.len() {
        let n = s.tree.node(i as u16);
        let control = n.verb != 0 && n.verb != interact::GAMEPAD;
        if (!control && n.role == document::R_NONE) || n.rect.w <= 0 || n.rect.h <= 0 {
            continue;
        }
        let id = if control {
            access_id(n)
        } else {
            // A heading, paragraph or list: by its place and role.
            0x4000_0000 | (i as u32) << 8 | n.role as u32
        };
        s.ids[i] = id;
        // Under the nearest published ancestor, else the root.
        let mut parent = 1;
        let mut p = s.tree.parent_of(i as u16);
        while p != layout::NONE {
            if s.ids[p as usize] != 0 {
                parent = s.ids[p as usize];
                break;
            }
            p = s.tree.parent_of(p);
        }
        let mut name = Arr([0u8; NAME_BYTES]);
        let mut nl = 0;
        if n.edit == 0 && n.role != document::R_LIST {
            s.tree.subtree_text(i as u16, |t| {
                if nl > 0 && nl < name.len() {
                    name[nl] = b' ';
                    nl += 1;
                }
                for &c in t {
                    if nl < name.len() {
                        name[nl] = c;
                        nl += 1;
                    }
                }
            });
        }
        let name = utf8_prefix(&name[..nl]);
        let editing = n.edit != 0 && n.edit == s.field.key;
        let value = if n.edit == 0 {
            ""
        } else if editing && s.field.composing {
            // The value under the composition: the mirror keeps its own.
            utf8_prefix(&s.field.value[..s.field.value_len])
        } else {
            utf8_prefix(s.model.text(n.edit))
        };
        let (role, level) = match n.role {
            _ if n.edit != 0 => (ax::ROLE_TEXTBOX, 0),
            _ if control => (ax::ROLE_BUTTON, 0),
            r @ document::R_H1..=document::R_H3 => {
                (ax::ROLE_HEADING, (r - document::R_H1 + 1) as i32)
            }
            document::R_P => (ax::ROLE_PARAGRAPH, 0),
            document::R_LIST => (ax::ROLE_LIST, 0),
            _ => (ax::ROLE_LISTITEM, 0),
        };
        let mut states = 0;
        if control {
            states |= ax::STATE_FOCUSABLE;
        }
        if n.edit != 0 {
            states |= ax::STATE_EDITABLE | ax::STATE_SELECTION;
        }
        let (anchor, focus) = if editing {
            (s.field.anchor, s.field.caret)
        } else {
            let end = scalars(value.as_bytes());
            (end, end)
        };
        let r = n.rect.scaled(s.scale);
        let node = ax::Node {
            id,
            parent,
            order,
            role,
            live: 0,
            states,
            bounds: ax::Bounds {
                x: r.x,
                y: r.y,
                w: r.w,
                h: r.h,
            },
            value_min: 0,
            value_max: 0,
            value_now: level,
            sel_anchor: anchor,
            sel_focus: focus,
            name,
            value,
            description: "",
        };
        put(ax::write_node(&mut buf[len..], &node), &mut len);
        order = order.wrapping_add(1);
    }
    let f = s.input.focus;
    let fc = if f.is_none() {
        layout::NONE
    } else {
        s.tree.find(f.verb, f.arg)
    };
    let focus = if fc == layout::NONE {
        ax::NO_NODE
    } else {
        access_id(s.tree.node(fc))
    };
    put(ax::write_focus(&mut buf[len..], focus), &mut len);
    let digest = document::fnv(&buf[..len]);
    if digest == a.digest && !a.resync {
        return;
    }
    a.revision = a.revision.wrapping_add(1);
    put(ax::write_apply(&mut buf[len..], a.revision), &mut len);
    a.digest = digest;
    a.resync = false;
    a.tree_len = len;
    a.tree_sent = 0;
}

/// Send the accessibility batch on.
#[inline(never)]
fn send_tree(s: &mut Session) {
    if !ACCESS || s.access.is_null() || s.a11y_out < 0 {
        return;
    }
    let sys = unsafe { &*s.syscalls };
    let a = unsafe { &mut *s.access };
    while a.tree_sent < a.tree_len {
        let n = (a.tree_len - a.tree_sent).min(CHUNK_BYTES);
        let w = unsafe { (sys.channel_write)(s.a11y_out, a.tree.as_ptr().add(a.tree_sent), n) };
        if w <= 0 {
            return;
        }
        a.tree_sent += w as usize;
    }
}

/// The longest prefix of `b` that is whole UTF-8 (a name cut at a byte
/// limit may end inside a character).
fn utf8_prefix(b: &[u8]) -> &str {
    // Checked here: a module links no `core::str::from_utf8`.
    let mut k = 0;
    while k < b.len() {
        let (w, min) = match b[k] {
            0..=0x7F => (1, 0),
            0xC2..=0xDF => (2, 0x80),
            0xE0..=0xEF => (3, 0x800),
            0xF0..=0xF4 => (4, 0x1_0000),
            _ => break,
        };
        if k + w > b.len() || fixed::at(b, k + 1..k + w).iter().any(|&c| c & 0xC0 != 0x80) {
            break;
        }
        let mut v = (b[k] as u32) & (0x7F >> (w - 1).min(3) >> (w > 1) as u32);
        for &c in fixed::at(b, k + 1..k + w) {
            v = v << 6 | (c & 0x3F) as u32;
        }
        if v < min || v > 0x10_FFFF || (0xD800..0xE000).contains(&v) {
            break;
        }
        k += w;
    }
    // SAFETY: `b[..k]` was just checked to be whole, shortest-form UTF-8
    // of scalar values.
    unsafe { core::str::from_utf8_unchecked(fixed::at(b, ..k)) }
}

/// Send the application command `ty`; whether the channel took it, logged
/// as `what` when it is full.
#[inline(never)]
fn command(s: &Session, ty: u32, p: &[u8], what: &[u8]) -> bool {
    let sent = send(unsafe { &*s.syscalls }, s.commands_out, ty, p);
    if !sent {
        commands_full(s, what);
    }
    sent
}

/// Log `what` the commands channel had no room for.
fn commands_full(s: &Session, what: &[u8]) {
    let mut m = [0u8; 64];
    let mut o = resource::Out::new(&mut m);
    o.put(b"[prism] ");
    o.put(what);
    o.put(b": commands channel full");
    let n = o.len;
    log(s, fixed::at(&m, ..n));
}

/// Tell the application the device pixel ratio frames are now drawn at
/// (`surface.scale`, model.rs), so it can send images that need it.
#[inline(never)]
fn say_scale(s: &Session, k: i32) {
    if s.commands_out < 0 {
        return;
    }
    let p = (k as u16).to_le_bytes();
    command(s, model::MSG_SCALE, &p, b"the ratio was not said");
}

/// When a windowed list in view needs records the model does not hold,
/// ask the application for them (`model.want`, `model.rs`), once for each
/// window asked for; and say when more are in view than it holds.
#[inline(never)]
fn ask_for_records(s: &mut Session) {
    let mut want = None;
    instance::wants(&s.tree, &s.model, |list, first, n, shown| {
        if want.is_none() {
            want = Some((list, first, n, shown));
        }
    });
    let Some((list, first, n, shown)) = want else {
        return;
    };
    if s.asked == (list, first as u32) {
        return;
    }
    // A list's records past those held are drawn empty.
    if shown > n {
        short(
            s,
            b"a list shows more records than",
            b"max_items",
            shown as u32,
            s.holds[caps::C_ITEMS],
        );
    }
    if s.commands_out < 0 {
        s.asked = (list, first as u32);
        return;
    }
    let mut p = [0u8; 10];
    let (ty, len) = model::encode_want(&mut p, list, first, n);
    if command(s, ty, fixed::at(&p, ..len), b"records not asked for") {
        s.asked = (list, first as u32);
    }
}

/// Say each scroll offset that changed (`scroll.at`, `model.rs`), so the
/// application can keep it in its model.
#[cfg(feature = "snap")]
#[inline(never)]
fn say_scrolls(s: &mut Session) {
    if s.commands_out < 0 {
        return;
    }
    let sys = unsafe { &*s.syscalls };
    let out = s.commands_out;
    let mut full = false;
    s.input.bound.report(&s.tree, |key, x, y| {
        let mut p = [0u8; 12];
        fixed::put(&mut p, 0, &key.to_le_bytes());
        fixed::put(&mut p, 4, &x.to_le_bytes());
        fixed::put(&mut p, 8, &y.to_le_bytes());
        full |= !send(sys, out, model::MSG_SCROLL_AT, &p);
    });
    if full {
        commands_full(s, b"scroll offset not said");
    }
}

fn emit(s: &mut Session, t: Target) {
    // A document's own media commands are acted on here.
    if media::is_verb(t.verb) {
        media_command(s, t);
        return;
    }
    if t.verb == document::LINK {
        follow_link(s, t);
        return;
    }
    if s.commands_out < 0 {
        return;
    }
    let arg = t.arg.to_le_bytes();
    let p: &[u8] = if t.has_arg { &arg } else { &[] };
    command(s, t.verb, p, b"command dropped");
}

/// A link activated (`document::LINK`): its `href`, as written, goes out
/// on `commands` as the verb's payload for the host to follow, and to the
/// log (a graph with nothing on `commands` still says where it went).
#[inline(never)]
fn follow_link(s: &mut Session, t: Target) {
    let Ok(doc) = doc(&s.doc, s.doc_len) else {
        return;
    };
    if !t.has_arg || t.arg as usize >= doc.node_count() {
        return;
    }
    let n = doc.node(t.arg as usize);
    let url = doc.string(
        document::u32_at(n, document::N_HREF) as usize,
        (document::u16_at(n, document::N_HREF_LEN) as usize).min(document::MAX_HREF),
    );
    const SAYS: &[u8] = b"[prism] link ";
    let mut line = [0u8; SAYS.len() + document::MAX_HREF];
    fixed::put(&mut line, 0, SAYS);
    fixed::put(&mut line, SAYS.len(), url);
    log(s, fixed::at(&line, ..SAYS.len() + url.len()));
    if s.commands_out >= 0 {
        command(s, document::LINK, url, b"link dropped");
    }
}

/// Drain the application's model messages. The document is rebuilt only
/// on a commit, so a half-sent update is never drawn.
#[inline(never)]
fn read_model(s: &mut Session) {
    if s.model_in < 0 {
        return;
    }
    let sys = unsafe { &*s.syscalls };
    loop {
        let poll = unsafe { (sys.channel_poll)(s.model_in, POLL_IN) };
        if poll <= 0 || (poll as u32 & POLL_IN) == 0 {
            return;
        }
        let (ty, len) =
            unsafe { msg_read(sys, s.model_in, s.msg_buf.as_mut_ptr(), s.msg_buf.len()) };
        if ty == 0 {
            return;
        }
        let n = (len as usize).min(s.msg_buf.len());
        let payload = fixed::at(&s.msg_buf[..], ..n);
        if ty == images::MSG_IMAGE {
            if s.images.apply(payload) {
                s.dirty = true;
            }
        } else if s.model.apply(ty, payload) == Applied::Commit {
            s.dirty = true;
            // The application's state does not hold the media's: set it
            // again over whatever it reset.
            media_values(s);
        }
        if s.model.overflowed {
            s.model.overflowed = false;
            log(
                s,
                b"[prism] model update truncated: store capacity exceeded",
            );
        }
    }
}

// --- Media ------------------------------------------------------

/// Set each media element's model values from its state.
fn media_values(s: &mut Session) {
    for k in 0..s.nmedia {
        let m = s.media[k];
        let v = m.values;
        s.model.set_int(v.time, m.time.min(i32::MAX as u32) as i32);
        s.model
            .set_int(v.duration, m.duration.min(i32::MAX as u32) as i32);
        s.model
            .set_int(v.playing, (m.state & media::ST_PLAYING != 0) as i32);
        s.model
            .set_int(v.ended, (m.state & media::ST_ENDED != 0) as i32);
        // HTML: with no candidate left an element has no source; one whose
        // candidate was its `src` has an error too.
        let failed = m.state & media::ST_ERROR != 0;
        let children = m.flags & document::MF_CHILDREN != 0;
        s.model.set_int(v.error, (failed && !children) as i32);
        s.model.set_int(v.nosource, failed as i32);
        let mut c = [0u8; 12];
        let n = media::clock(m.time, &mut c);
        s.model.set_text(v.clock, fixed::at(&c[..], ..n));
        let n = if m.duration > 0 {
            media::clock(m.duration, &mut c)
        } else {
            0
        };
        s.model.set_text(v.length, fixed::at(&c[..], ..n));
    }
}

/// Bytes of payload the session sends in one message at most: a media
/// request's source path is the longest.
const SEND_BYTES: usize = 3 + doc_load::MAX_PATH;
const _: () = assert!(4 + model::VALUE_TEXT <= SEND_BYTES);
const _: () = assert!(document::MAX_HREF <= SEND_BYTES);

/// Write a typed message (FMP) on `chan`: the SDK's `msg_write`, whose
/// buffer holds a whole channel (8 KiB, on the stack of every caller it is
/// inlined into), with one the size of what the session sends. False when
/// the channel does not take it whole.
#[inline(never)]
fn send(sys: &SyscallTable, chan: i32, ty: u32, payload: &[u8]) -> bool {
    let n = payload.len();
    if n > SEND_BYTES {
        return false;
    }
    let mut buf = [0u8; MSG_HDR_SIZE + SEND_BYTES];
    fixed::put(&mut buf, 0, &ty.to_le_bytes());
    fixed::put(&mut buf, 4, &(n as u16).to_le_bytes());
    fixed::put(&mut buf, 6, payload);
    let total = 6 + n;
    unsafe { (sys.channel_write)(chan, buf.as_ptr(), total) >= total as i32 }
}

/// Send one request about element `id`; false when the channel is full.
fn media_request(s: &Session, ty: u32, id: usize, tail: &[u8]) -> bool {
    if s.media_out < 0 {
        return true;
    }
    let sys = unsafe { &*s.syscalls };
    let mut p = [0u8; 3 + doc_load::MAX_PATH];
    p[0] = id as u8;
    let n = tail.len().min(p.len() - 1);
    fixed::put(&mut p, 1, fixed::at(tail, ..n));
    send(sys, s.media_out, ty, &p[..1 + n])
}

/// Open each media element's candidate not yet opened, playing it if it
/// autoplays; what the channel refuses goes next step.
#[inline(never)]
fn open_media(s: &mut Session) {
    if s.media_out < 0 || s.doc_len == 0 {
        return;
    }
    for k in 0..s.nmedia {
        if s.media[k].opened {
            continue;
        }
        let Ok(doc) = doc(&s.doc, s.doc_len) else {
            return;
        };
        let m = doc.media(k);
        let source = s.media[k].first + s.media[k].cand;
        let src = if (source as usize) < doc.resource_count() {
            doc.resource(source as usize).url
        } else {
            m.src
        };
        let mut tail = [0u8; 2 + doc_load::MAX_PATH];
        tail[0] = m.flags;
        tail[1] = source;
        let n = src.len().min(doc_load::MAX_PATH);
        fixed::put(&mut tail, 2, fixed::at(src, ..n));
        if !media_request(s, media::MSG_OPEN, k, &tail[..2 + n]) {
            return;
        }
        if m.flags & document::MF_AUTOPLAY != 0 && !media_request(s, media::MSG_PLAY, k, &[]) {
            log(s, b"[prism] media autoplay dropped: media channel full");
        }
        s.media[k].opened = true;
    }
}

/// A document's `media.*` command: its argument is the element.
fn media_command(s: &mut Session, t: Target) {
    let k = t.arg as usize;
    if !t.has_arg || k >= s.nmedia {
        return;
    }
    let ty = if t.verb == media::VERB_TOGGLE {
        if s.media[k].state & media::ST_PLAYING != 0 {
            media::MSG_PAUSE
        } else {
            media::MSG_PLAY
        }
    } else {
        t.verb
    };
    if !media_request(s, ty, k, &[]) {
        log(s, b"[prism] media command dropped: media channel full");
    }
}

/// Take the reports on `media_state` into the elements' model values.
#[inline(never)]
fn read_media(s: &mut Session) {
    if s.media_in < 0 {
        return;
    }
    let sys = unsafe { &*s.syscalls };
    let mut changed = false;
    loop {
        let poll = unsafe { (sys.channel_poll)(s.media_in, POLL_IN) };
        if poll <= 0 || (poll as u32 & POLL_IN) == 0 {
            break;
        }
        let mut p = [0u8; media::STATE_LEN];
        let (ty, len) = unsafe { msg_read(sys, s.media_in, p.as_mut_ptr(), p.len()) };
        if ty == 0 {
            break;
        }
        if ty != media::MSG_STATE {
            continue;
        }
        let Some(r) = media::State::decode(fixed::at(&p[..], ..(len as usize).min(p.len()))) else {
            continue;
        };
        let k = r.id as usize;
        if k >= s.nmedia {
            continue;
        }
        let m = &mut s.media[k];
        // A report about a candidate left behind is stale.
        if r.source != m.first + m.cand {
            continue;
        }
        // Resource selection: a candidate that failed before it played
        // moves to the next, which is opened (and played, autoplaying) in
        // turn; the element shows no error while one is left.
        if r.state & media::ST_ERROR != 0 && m.cand + 1 < m.sources {
            m.cand += 1;
            m.opened = false;
            (m.state, m.time, m.duration) = (0, 0, 0);
            changed = true;
            continue;
        }
        if (m.state, m.time, m.duration) != (r.state, r.time, r.duration) {
            (m.state, m.time, m.duration) = (r.state, r.time, r.duration);
            changed = true;
        }
    }
    if changed {
        media_values(s);
        s.dirty = true;
    }
}

/// Report the on-screen pad as a gamepad: connected while the tree shows
/// one, its buttons whenever they change. A record the channel refuses is
/// tried again next step.
#[inline(never)]
fn sync_gamepad(s: &mut Session) {
    let present = s.tree.has_held(interact::GAMEPAD);
    if !present {
        s.input.release_gamepad();
    }
    s.pad_present = present;
    if s.gamepad_out < 0 {
        return;
    }
    let sys = unsafe { &*s.syscalls };
    let mut rec = [0u8; 16];
    rec[4] = s.gamepad_id;
    if present != s.pad_sent_present {
        // MSG_CONNECTION: [id][connected][mapping 0 standard][pad][vid][pid][pad].
        rec[0] = 0x02;
        rec[5] = present as u8;
        if unsafe { (sys.channel_write)(s.gamepad_out, rec.as_ptr(), 16) } != 16 {
            return;
        }
        s.pad_sent_present = present;
        if !present {
            s.pad_bits = 0;
            return;
        }
    }
    let bits = if present {
        s.input.gamepad_buttons()
    } else {
        0
    };
    if present && bits != s.pad_bits {
        // MSG_STATE: [id][connected][button_bits u16][axes 4 x i16].
        rec[0] = 0x01;
        rec[5] = 1;
        fixed::put(&mut rec, 6, &bits.to_le_bytes());
        if unsafe { (sys.channel_write)(s.gamepad_out, rec.as_ptr(), 16) } == 16 {
            s.pad_bits = bits;
        }
    }
}

/// Receive game frames. Each whole frame replaces the image the game view
/// shows; a frame of a size the model has not given is skipped.
#[inline(never)]
fn read_video(s: &mut Session) {
    let sys = unsafe { &*s.syscalls };
    loop {
        if s.video_src == NO_VIDEO_SOURCE {
            // Between frames: the next source with bytes waiting, starting
            // after the one that sent the last, takes the frame buffer.
            s.video_hdr_fill = 0;
            s.video_fill = 0;
            for k in 1..=VIDEO_INPUTS {
                let i = (s.video_last as usize + k) % VIDEO_INPUTS;
                let ch = s.video_in[i];
                if ch < 0 {
                    continue;
                }
                let n = unsafe { (sys.channel_read)(ch, s.video_hdr.as_mut_ptr(), vr::HEADER) };
                if n > 0 {
                    s.video_hdr_fill = n as usize;
                    s.video_src = i as u8;
                    break;
                }
            }
            if s.video_src == NO_VIDEO_SOURCE {
                return;
            }
        }
        let ch = s.video_in[s.video_src as usize];
        // A region's header (`video_raster`), then its rows into the frame
        // at its place; the frame is shown at its last region.
        if s.video_hdr_fill < vr::HEADER {
            let n = unsafe {
                (sys.channel_read)(
                    ch,
                    s.video_hdr.as_mut_ptr().add(s.video_hdr_fill),
                    vr::HEADER - s.video_hdr_fill,
                )
            };
            if n <= 0 {
                return;
            }
            s.video_hdr_fill += n as usize;
            if s.video_hdr_fill < vr::HEADER {
                return;
            }
            s.video_fill = 0;
        }
        let h = match vr::Header::decode(&s.video_hdr) {
            Ok(h) => h,
            Err(_) => {
                // Lost: the source gives the buffer up and is read on from
                // a header's start.
                s.video_last = s.video_src;
                s.video_src = NO_VIDEO_SOURCE;
                return;
            }
        };
        let (sw, sh) = (h.surface_w as usize, h.surface_h as usize);
        let fits = h.format == vr::FORMAT_RGB565 && sw <= s.images.side() && sh <= s.images.side();
        let len = h.w as usize * h.h as usize * 2;
        let mut row = [0u8; ROW_BYTES];
        while s.video_fill < len {
            // A row at a time, placed at the region's position; one wider
            // than is held, which is passed over, in parts.
            let in_row = s.video_fill % (h.w as usize * 2);
            let want = (h.w as usize * 2 - in_row).min(row.len());
            let n = unsafe { (sys.channel_read)(ch, row.as_mut_ptr(), want) };
            if n <= 0 {
                return;
            }
            if fits {
                let r = s.video_fill / (h.w as usize * 2);
                let at = ((h.y as usize + r) * sw + h.x as usize) * 2 + in_row;
                for (d, b) in s.video_buf[at..at + n as usize].iter_mut().zip(&row) {
                    *d = *b;
                }
            }
            s.video_fill += n as usize;
        }
        s.video_hdr_fill = 0;
        if h.is_last() {
            s.video_last = s.video_src;
            s.video_src = NO_VIDEO_SOURCE;
            if fits
                && s.images
                    .put(model::VIDEO_KEY, sw, sh, 0, &s.video_buf[..sw * sh * 2])
            {
                s.dirty = true;
            }
        }
    }
}

/// Drain pointer and gamepad input, hit-testing against the tree on
/// screen.
#[inline(never)]
fn read_input(s: &mut Session) {
    while read_record(s, s.pointer_in) {
        let b = s.input_buf;
        if b[0] != interact::POINTER_EVENT {
            continue;
        }
        // Device pixels on the canvas, to CSS fx at the pixel's centre.
        let k = s.scale.max(1);
        let x = i16::from_le_bytes([b[8], b[9]]) as i32;
        let y = i16::from_le_bytes([b[10], b[11]]) as i32;
        // `k` is in eighths.
        let (fx, fy) = (
            (2 * x + 1) * FX * 8 / (2 * k),
            (2 * y + 1) * FX * 8 / (2 * k),
        );
        let out = if b[2] == interact::KIND_WHEEL {
            // Motion across and down, to CSS fx: eighths of a device pixel
            // at the ratio drawn, or 1/120 detent of `DETENT_PX`.
            let unit = |d: i32| {
                if b[5] == interact::WHEEL_DETENTS {
                    d * interact::DETENT_PX * FX / 120
                } else {
                    (d * FX).checked_div(k).unwrap_or(0)
                }
            };
            let dx = unit(i16::from_le_bytes([b[12], b[13]]) as i32);
            let dy = unit(i16::from_le_bytes([b[14], b[15]]) as i32);
            s.input.wheel(&s.tree, fx, fy, dx, dy)
        } else {
            s.input.pointer_at(&s.tree, b[1], b[2], b[3], fx, fy)
        };
        handle(s, out);
    }
    read_text(s);
    read_actions(s);
    read_keys(s);
    while read_record(s, s.nav_in) {
        let b = s.input_buf;
        if b[0] != interact::PAD_STATE || b[5] == 0 {
            continue;
        }
        let bits = u16::from_le_bytes([b[6], b[7]]);
        let out = s.input.pad(&s.tree, bits);
        handle(s, out);
    }
}

// --- Module ABI ----------------------------------------------------------

/// The channel wired to port `n` (`dir` 0 in, 1 out); negative when none is.
#[inline(never)]
fn port(s: &Session, dir: u8, n: u8) -> i32 {
    unsafe { dev_channel_port(&*s.syscalls, dir, n) }
}

/// # Safety
/// Kernel module-ABI entry point: `state` is the loader-owned instance block
/// of `state_size` bytes and `syscalls` the kernel's syscall table.
#[cfg_attr(any(target_os = "none", target_arch = "wasm32"), no_mangle)]
#[cfg_attr(
    any(target_os = "none", target_arch = "wasm32"),
    link_section = ".text.module_new"
)]
#[allow(
    clippy::too_many_arguments,
    reason = "prism_session's module_new is the kernel's fixed eight-argument entry point"
)]
pub unsafe extern "C" fn module_new(
    in_chan: i32,
    out_chan: i32,
    _ctrl_chan: i32,
    _params: *const u8,
    _params_len: usize,
    state: *mut u8,
    state_size: usize,
    syscalls: *const c_void,
) -> i32 {
    unsafe {
        if syscalls.is_null() {
            return -2;
        }
        if state.is_null() || state_size < STATE_SIZE {
            return -3;
        }
        ptr::write_bytes(state, 0, STATE_SIZE);
        let s = &mut *(state as *mut Session);
        s.syscalls = syscalls as *const SyscallTable;
        s.traits_in = in_chan;
        s.pointer_in = port(s, 0, 1);
        s.nav_in = port(s, 0, 2);
        s.pixels_out = out_chan;
        s.commands_out = port(s, 1, 1);
        s.gamepad_out = port(s, 1, 2);
        s.draw_out = port(s, 1, 3);
        s.a11y_out = port(s, 1, 4);
        s.text_in = port(s, 0, 6);
        s.actions_in = port(s, 0, 7);
        s.keys_in = port(s, 0, 9);
        s.clock_in = if anim::ON { port(s, 0, 13) } else { -1 };
        s.clock_ask_out = if s.clock_in >= 0 { port(s, 1, 8) } else { -1 };
        if s.a11y_out >= 0 || s.text_in >= 0 || s.actions_in >= 0 {
            s.access = zeroed(
                s,
                core::mem::size_of::<Access>(),
                b"[prism] the heap cannot hold text fields and the accessibility tree",
            ) as *mut Access;
            if s.access.is_null() {
                return -12;
            }
        }
        s.draw_limits = video_draw::Limits {
            resource_bytes: 16384,
            record_bytes: 2048,
            packs_held: false,
            max_resources: 16,
            paths_held: false,
            pictures_held: false,
            paths: true,
            groups: [0; 3],
        };
        s.holds = DEFAULTS;
        if !_params.is_null() && _params_len >= 4 && *_params == 0xFE && *_params.add(1) == 0x01 {
            params_def::parse_tlv(s, _params, _params_len);
            hold(
                &mut s.holds,
                core::slice::from_raw_parts(_params, _params_len),
            );
        } else {
            params_def::set_defaults(s);
        }
        s.model_in = port(s, 0, 3);
        s.media_in = port(s, 0, 10);
        s.media_out = port(s, 1, 5);
        s.video_in = Arr([port(s, 0, 4), port(s, 0, 8)]);
        s.video_src = NO_VIDEO_SOURCE;
        if LIVE {
            s.style_in = port(s, 0, 5);
            s.compiled_in = port(s, 0, 11);
            s.compile_out = port(s, 1, 6);
        }
        if images::RASTER_BYTES != 0 {
            s.decode_out = port(s, 1, 7);
            s.decoded_in = port(s, 0, 12);
            if s.decode_out >= 0 && s.decoded_in >= 0 {
                s.rasters = zeroed(
                    s,
                    core::mem::size_of::<Rasters>(),
                    b"[prism] the heap cannot hold the image decoding",
                ) as *mut Rasters;
                if s.rasters.is_null() {
                    return -12;
                }
            }
        }
        if s.loader.path_len == 0 {
            if LIVE && s.compile_out >= 0 && s.compiled_in >= 0 {
                // The document comes from the compiler.
                s.live = true;
            } else {
                log(
                    s,
                    b"[prism] no document: set the `document` param to a document image",
                );
            }
        }
        s.want_scale = draw::K1;
        s.want_w = DEFAULT_W.min(s.holds[H_FRAME_W] as i32);
        s.want_h = DEFAULT_H;
        s.want_class = st::SIZE_EXPANDED;
        s.dirty = true;
        s.sink = SINK_FRAME;
        // One that draws no pixels lays out in its stream
        // (`DrawOut::work`), wired or not.
        if s.draw_out >= 0 || cfg!(not(feature = "raster")) {
            s.draw = zeroed(
                s,
                core::mem::size_of::<DrawOut>(),
                b"[prism] the heap cannot hold the draw output",
            ) as *mut DrawOut;
            if s.draw.is_null() {
                return -12;
            }
            ptr::write(
                &raw mut (*s.draw).enc,
                video_draw::Encoder::new(s.draw_limits),
            );
        }
        if !carve(s) {
            return -12;
        }
        if s.draw_out < 0 && (s.pixels_out < 0 || !built::RASTERISES) {
            log(
                s,
                if s.pixels_out < 0 {
                    b"[prism] neither pixels nor draw is wired"
                } else {
                    &b"[prism] this session draws no pixels: wire `draw` to the panel"[..]
                },
            );
            // No display: a port unwired is negative, and their `&` is
            // only when all are.
            let reads = s.a11y_out & s.pointer_in & s.nav_in & s.keys_in & s.text_in & s.actions_in;
            s.sink = if reads >= 0 { SINK_LAYOUT } else { SINK_NONE };
        }
        0
    }
}

/// # Safety
/// `state` is the block initialised by `module_new`.
#[cfg_attr(any(target_os = "none", target_arch = "wasm32"), no_mangle)]
#[cfg_attr(
    any(target_os = "none", target_arch = "wasm32"),
    link_section = ".text.module_step"
)]
pub unsafe extern "C" fn module_step(state: *mut c_void) -> StepReturn {
    if state.is_null() {
        return StepReturn::error(-1);
    }
    let s = unsafe { &mut *(state as *mut Session) };
    // A frame being composed is built and laid out a step each, with
    // nothing read in between: what reads the tree (input's hit tests, the
    // gamepad, lazy images) only ever sees it laid out, and the frame is
    // the one composing it in one step would give.
    if s.making > MAKE_FINISH {
        if s.making == MAKE_LAYOUT {
            layout_frame(s);
        } else {
            build_frame(s);
        }
        return StepReturn::Burst;
    }
    // Each phase keeps its own frame (`inline(never)`): the step's stack is
    // the deepest phase's, not every phase's locals at once. A file read
    // (the document, a pack) goes on through the filesystem's providers on
    // this stack, which on an RP2350 with an SD card (`fat32`, `sd`,
    // `spi_pl022`) take most of the 40 KiB a module gets.
    load_document(s);
    read_images(s);
    read_rasters(s);
    read_traits(s);
    read_model(s);
    read_media(s);
    open_media(s);
    read_video(s);
    read_input(s);
    read_clock(s);

    // The packs the draw consumer names by digest are hashed before the
    // first frame, a slice a step; a step that hashes makes no frame.
    let hashing = s.draw_out >= 0 && s.doc_len > 0 && digest_packs(s);
    match s.making {
        MAKE_PAINT => paint_frame(s),
        MAKE_FINISH => finish_frame(s),
        _ if !hashing && !s.in_frame && s.dirty && s.sink != SINK_NONE && timed(s) => {
            begin_frame(s)
        }
        _ => {}
    }
    s.tick = false;
    sync_gamepad(s);
    // Re-step within the tick while the frame moves: each step is one
    // band's work at most. When the sink pushes back, yield.
    // `advance_frame` may finish the frame, so `in_frame` is read again.
    send_tree(s);
    let moved = s.in_frame && advance_frame(s);
    // A call's record the compiler's or the decoder's port can never carry
    // fails the step: holding it would wait for a drain that cannot help.
    let refused = calls_refused(s);
    if refused != 0 {
        return StepReturn::error(refused);
    }
    ask_clock(s);
    // A frame being made is stepped again within the tick when its budget
    // allows, else at the next.
    if hashing || s.making != MAKE_NONE || (moved && s.in_frame) {
        return StepReturn::Burst;
    }
    // What waited for the frame going out goes on in the next step: a
    // frame asked for meanwhile (one that waits for a time is stepped by
    // the clock's answer instead), and a document image taken meanwhile.
    // A frame held back by a full sink is stepped by its drain.
    let frame = s.dirty && s.sink != SINK_NONE && timed(s);
    if !s.in_frame && (frame || s.staged > 0) {
        unsafe { dev_wake_self(&*s.syscalls) };
    }
    StepReturn::Continue
}

/// Whether a frame may begin at the timeline's time: always, unless the
/// session asks a clock for its times (`clock_ask`), when only a time newer
/// than the last frame's will do.
fn timed(s: &Session) -> bool {
    s.clock_ask_out < 0 || s.fresh
}

/// Ask the clock for a time when one is wanted and none is on its way: a
/// frame waits for one (`timed`), or what is shown changes with time
/// (`anim.rs`'s `active`) and the next frame shows it later. Nothing is
/// asked of a document at rest, so its clock is not stepped.
#[inline(never)]
fn ask_clock(s: &mut Session) {
    if s.clock_ask_out < 0 || s.clock_asked || s.fresh {
        return;
    }
    let frame = s.dirty && s.sink != SINK_NONE;
    if !frame && !s.input.time.active {
        return;
    }
    let sys = unsafe { &*s.syscalls };
    // Refused while the channel is full: its drain steps the session again.
    s.clock_asked = unsafe { msg_write_empty(sys, s.clock_ask_out, CLOCK_ASK) } == 0;
}

fluxor_rt::wasm_entry!();
