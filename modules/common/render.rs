//! Drawing a frame into pixels with Fluxor's rasteriser: the frame's
//! draw list is written as a `VideoDraw` stream (`video_draw.rs`), read by
//! `fluxor_sdk::video::raster` as `draw_raster` reads it, and drawn a band
//! at a time in 8-bit channels, then written out in the frame's raster
//! format (RGB565 or RGBA8). So a session's pixels and a panel's are the
//! same bytes: one rasteriser, one reference.
//!
//! The stream runs on from frame to frame, so a frame sends only what is
//! new (a strike subset grown, an image arrived); the reader keeps the
//! stream's resources as a consumer does.
//!
//! Everything is one block on the heap, `Renderer::SIZE` bytes, laid out
//! once by `Renderer::init`; the rasteriser borrows its tables from it for
//! as long as the module lives.

use super::abi::contracts::glyph_pack as gp;
use super::abi::contracts::video_draw as vd;
use super::abi::contracts::video_raster as vr;
use super::document::Pictures;
use super::draw::{DrawList, Rgba};
use super::fonts::MAX_FACES;
use super::images::Images;
use super::video_draw::{self as enc, Encoder, Out, Packs};
use fluxor_sdk::video::raster as fr;

/// One frame's stream, resource definitions included: a document's
/// images (`images::RASTER_BYTES`) may all be defined in one.
const STREAM: usize = (4 << 20) + super::images::RASTER_BYTES;
/// A frame retained, FRAME through COMMIT (two are held).
const FRAME: usize = 1 << 20;
/// Bytes of defined resources live at once.
const RESOURCES: usize = (8 << 20) + super::images::RASTER_BYTES;
/// The largest record read.
const RECORD: usize = 16 << 10;
/// Records one frame's index holds.
const INDEX: usize = 8192;
/// The deepest SAVE nesting.
const DEPTH: usize = 8;
/// The widest band, in pixels, and the most rows a band holds.
pub const MAX_WIDTH: usize = 3840;
pub const MAX_ROWS: usize = 32;

/// What this renderer draws, as `draw_raster`'s default build does: every
/// operation, groups, masks and clip paths in buffers of the band.
const LIMITS: vd::Limits = vd::Limits {
    // The operations Prism's encoder sends: every one but filter groups,
    // filter areas, arc bands and borders drawn side by side, which it does
    // not emit (a painter admitting `filter` needs filter buffers this
    // renderer does not lend).
    ops: vd::OPS_ALL
        & !(vd::OP_FILTER | vd::OP_FILTER_AREA | vd::OP_ARC_BAND | vd::OP_BORDER_SIDES),
    pixmap_formats: (1 << vd::PIXMAP_RGBA8) | (1 << vd::PIXMAP_RGB565),
    // Every glyph format: colour faces as bitmaps (`rgba8`) and as
    // pictures, which this renderer draws at any ratio.
    glyph_formats: (1 << vd::GLYPH_A1)
        | (1 << vd::GLYPH_A8)
        | (1 << vd::GLYPH_PICTURE)
        | (1 << vd::GLYPH_RGBA8),
    max_width: MAX_WIDTH as u16,
    max_height: u16::MAX,
    max_depth: DEPTH as u8,
    max_resources: enc::MAX_RES as u16,
    resource_bytes: RESOURCES as u32,
    frame_bytes: FRAME as u32,
    band_rows: 0,
    damage_full: true,
    surfaces: 0,
    path_commands: vd::PATH_COMMANDS_MAX,
    path_edges: vd::PATH_EDGES_MAX,
    layer_depth: 4,
    mask_depth: 1,
    clip_paths: 4,
    gradient_stops: super::draw::PAINT_STOPS as u8,
    // Prism sends no filter groups: no band widening, no result slots.
    filter_reach: 0,
    filter_results: 0,
};
/// SAVE levels kept (groups push past `DEPTH`), and the paint slots and
/// the group, mask and clip-path buffers of the widest band.
/// The painter's operations: only these are compiled into the session.
const OPS: u64 = LIMITS.ops;
const LEVELS: usize = fr::Painter::stack_levels(&LIMITS);
const PAINTS: usize = fr::Painter::paint_bytes(&LIMITS);
const LAYERS: usize = fr::Painter::layer_bytes(&LIMITS, MAX_WIDTH as u16, MAX_ROWS as u16);
const MASKS: usize = fr::Painter::mask_bytes(&LIMITS, MAX_WIDTH as u16, MAX_ROWS as u16);
const CLIP_PATHS: usize = fr::Painter::clip_path_bytes(&LIMITS, MAX_WIDTH as u16, MAX_ROWS as u16);

pub struct Renderer {
    enc: Encoder,
    stream: [u8; STREAM],
    resources: [vd::Resource; enc::MAX_RES],
    saves: [vd::Saved; LEVELS],
    slots: [fr::Slot; enc::MAX_RES],
    index: [fr::Entry; INDEX],
    stack: [fr::Saved; LEVELS],
    clips: [fr::Shape; DEPTH],
    paints: [u8; PAINTS],
    layers: [u8; LAYERS],
    masks: [u8; MASKS],
    clip_masks: [u8; CLIP_PATHS],
    ingest: Option<fr::Ingest<'static>>,
    painter: Option<fr::Painter<'static, OPS>>,
    carry: [u8; RECORD * 2],
    frame_a: [u8; FRAME],
    frame_b: [u8; FRAME],
    arena: [u8; RESOURCES],
    band: [u8; MAX_WIDTH * MAX_ROWS * fr::BAND_BPP],
    /// The cells paths are drawn through: a band's pixels, so a path is
    /// drawn a band at a time.
    cells: [i32; MAX_WIDTH * MAX_ROWS],
    /// Byte strings the renderer holds in place, as a panel's driver
    /// holds its assets: the document's path pack, its paths referenced
    /// rather than sent, a picture pack, its entries drawn by reference
    /// (`PICTURE`), and the glyph packs whose glyphs are pictures (colour
    /// faces of `picture` format), referenced whole.
    held: [fr::Held<'static>; 2 + MAX_FACES],
    /// Faults the reader found (a frame refused is not drawn).
    pub faults: u32,
    /// Whether a frame has been read and can be drawn.
    ready: bool,
}

/// Why a frame was not drawn.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Refused {
    /// Its stream is larger than the renderer holds.
    TooLarge,
    /// The reader refused the stream (a fault).
    Faulted,
}

impl Renderer {
    /// Bytes the heap block takes.
    pub const SIZE: usize = core::mem::size_of::<Renderer>();

    /// Lay a renderer out in `block`, `SIZE` bytes, zeroed. The block must
    /// live, unmoved, as long as the renderer is used.
    ///
    /// `paths`, when given, is the document's path pack, held: pictures'
    /// paths are referenced from it (`RES_REF`), as a consumer that holds
    /// the pack in place draws them. `pictures`, when given, is a picture
    /// pack, held: pictures its entries draw are drawn by reference.
    /// `fonts` are the faces' glyph packs: those of `picture` format are
    /// held, as their glyphs are drawn from the pack itself.
    ///
    /// # Safety
    /// `block` is at least `SIZE` bytes, aligned for `Renderer`, zeroed, and
    /// outlives every use of the returned reference; so does `paths`.
    pub unsafe fn init(
        block: *mut u8,
        paths: Option<&'static [u8]>,
        pictures: Option<&'static [u8]>,
        fonts: &Packs,
    ) -> *mut Renderer {
        let me = block as *mut Renderer;
        let mut nheld = 0;
        let colour = fonts
            .iter()
            .flatten()
            .filter(|p| p.format == gp::FORMAT_PICTURE)
            .map(|p| p.bytes());
        for bytes in [paths, pictures].into_iter().flatten().chain(colour) {
            core::ptr::write(&raw mut (*me).held[nheld], fr::Held::new(bytes));
            nheld += 1;
        }
        core::ptr::write(
            &raw mut (*me).enc,
            Encoder::new(enc::Limits {
                resource_bytes: RESOURCES as u32,
                record_bytes: RECORD as u32,
                packs_held: false,
                max_resources: enc::MAX_RES as u16,
                paths_held: paths.is_some(),
                pictures_held: pictures.is_some(),
                paths: true,
                groups: [LIMITS.layer_depth, LIMITS.mask_depth, LIMITS.clip_paths],
            }),
        );
        let limits = LIMITS;
        // The tables live in the block: the rasteriser borrows them
        // through `me` for the block's life.
        let sequence = vd::Sequence::new(limits, &mut (*me).resources, &mut (*me).saves);
        let held: &mut [fr::Held<'static>; 2 + MAX_FACES] = &mut (*me).held;
        let store = fr::Store::new(
            &mut (*me).slots,
            &mut (*me).arena,
            super::draw::fixed::at_mut(held, ..nheld),
        );
        core::ptr::write(
            &raw mut (*me).ingest,
            Some(fr::Ingest::new(
                sequence,
                store,
                &mut (*me).carry,
                [&mut (*me).frame_a, &mut (*me).frame_b],
                fr::Index::new(&mut (*me).index),
            )),
        );
        core::ptr::write(
            &raw mut (*me).painter,
            fr::Painter::<OPS>::admitting(&mut (*me).stack, &mut (*me).clips)
                .with_paths(&mut (*me).cells)
                .with_paints(&mut (*me).paints)
                .with_layers(&mut (*me).layers)
                .with_masks(&mut (*me).masks)
                .with_clip_paths(&mut (*me).clip_masks)
                .admit(&LIMITS, MAX_WIDTH as u16, MAX_ROWS as u16)
                .ok(),
        );
        me
    }

    /// Start the next frame on a new stream: every resource sent again
    /// (a new document, whose pictures are not the last one's).
    pub fn reset(&mut self) {
        self.enc.reset();
    }

    /// Write a `w` x `h` frame of `list`, cleared to `clear`, and read it,
    /// so `band` draws it.
    #[allow(
        clippy::too_many_arguments,
        reason = "Stream::frame: extent, clear colour, the draw list and its three resource tables, encoded into its own stream"
    )]
    pub fn frame(
        &mut self,
        w: u16,
        h: u16,
        clear: Rgba,
        list: &DrawList,
        images: &Images,
        pics: Pictures,
        packs: &Packs,
    ) -> Result<(), Refused> {
        let mut out = Out::new(&mut self.stream);
        self.enc
            .frame(&mut out, w, h, clear, list, images, pics, packs);
        if out.over {
            // The next frame starts a stream of its own.
            self.enc.reset();
            return Err(Refused::TooLarge);
        }
        let len = out.len;
        let (Some(ingest), Some(painter)) = (self.ingest.as_mut(), self.painter.as_mut()) else {
            return Err(Refused::Faulted);
        };
        // Held byte strings are hashed before any stream is read.
        while !ingest.prepare(usize::MAX) {}
        let mut at = 0;
        loop {
            let space = ingest.space();
            let n = space.len().min(len - at);
            for (d, b) in super::draw::fixed::at_mut(space, ..n)
                .iter_mut()
                .zip(super::draw::fixed::at(&self.stream, at..at + n))
            {
                *d = *b;
            }
            ingest.filled(n);
            at += n;
            loop {
                match ingest.advance() {
                    fr::Event::NeedMore => break,
                    fr::Event::Committed => {
                        ingest.present(painter);
                        self.ready = true;
                        return Ok(());
                    }
                    fr::Event::Faulted { .. } => {
                        self.faults += 1;
                        self.enc.reset();
                        return Err(Refused::Faulted);
                    }
                    _ => {}
                }
            }
            if n == 0 && at >= len {
                // The stream ended before its frame committed.
                self.enc.reset();
                return Err(Refused::Faulted);
            }
        }
    }

    /// Draw rows `y .. y + rows` of the frame read last, `w` pixels wide,
    /// into `out` row after row in raster format `format`
    /// (`video_raster::FORMAT_RGB565`, LE, or `FORMAT_RGBA8`). Nothing is
    /// drawn before a frame has been read.
    pub fn band(&mut self, y: i32, rows: i32, w: i32, out: &mut [u8], format: u8) {
        self.draw_band(
            y,
            rows,
            w,
            out,
            if format == vr::FORMAT_RGB565 { 2 } else { 4 },
        );
    }

    /// As `band`, but as 8-bit red, green and blue, three bytes a pixel:
    /// the rasteriser's own precision. What a conformance oracle compares
    /// (`prism_wpt`).
    pub fn band_rgb(&mut self, y: i32, rows: i32, w: i32, out: &mut [u8]) {
        self.draw_band(y, rows, w, out, fr::BAND_BPP);
    }

    /// Out `bpp` bytes a pixel: 2 RGB565, 3 the band's RGB, 4 RGBA8.
    fn draw_band(&mut self, y: i32, rows: i32, w: i32, out: &mut [u8], bpp: usize) {
        let region = vd::PRect {
            x: 0,
            y: y as u16,
            w: w as u16,
            h: rows as u16,
        };
        let (Some(ingest), Some(painter)) = (self.ingest.as_ref(), self.painter.as_mut()) else {
            return;
        };
        let Some((frame, index)) = ingest.frame().filter(|_| self.ready) else {
            return;
        };
        let Some(mut band) = fr::Band::new(&mut self.band, region) else {
            return;
        };
        let painted = index
            .backdrop()
            .is_some_and(|d| fr::intersect(d, region) == Some(region));
        if !painted {
            band.clear();
        }
        fr::replay(
            frame,
            index,
            painter,
            &mut band,
            ingest.store(),
            &fr::NoSurfaces,
        );
        let row = w as usize * bpp;
        for r in 0..rows as usize {
            let (py, Some(dst)) = (y + r as i32, out.get_mut(r * row..(r + 1) * row)) else {
                continue;
            };
            match bpp {
                2 => band.row_rgb565(py, dst),
                4 => band.row_rgba8(py, dst),
                _ => band.row(py).map(|src| {
                    dst.copy_from_slice(&src[..row]);
                    row
                }),
            };
        }
    }
}
