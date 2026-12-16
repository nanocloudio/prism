//! Prism's draw list as a `VideoDraw` stream: the records
//! Fluxor's rasteriser (a panel driver's) draws, so a frame leaves the session as a few
//! kilobytes of records instead of pixels.
//!
//! An `Encoder` keeps one stream's resources across frames: the glyph
//! strikes, images and pictures a frame draws are defined (or referenced)
//! before its `FRAME`, kept while later frames draw them, and dropped when
//! one does not. When a frame needs more than the stream's limits hold, the
//! stream starts again (a new `STREAM` and generation) with only what that
//! frame needs.
//!
//! How each operation is written:
//!
//! - `FillRect`: `FILL_RECT`.
//! - `RoundRect` with no widths: `FILL_RRECT`, circular radii.
//! - `RoundRect` with widths: `BORDER`; a run of per-side operations over
//!   the same box is one `BORDER` with each side's colour (a side not in
//!   the run transparent).
//! - `Glyphs`: `GLYPHS` from the face's strike at its ppem, each glyph
//!   named by its position in the strike's entry table, its origin carried
//!   as the step from the glyph before; a run is split where a record is
//!   full or a step leaves `i16`. A colour face's strike is `rgba8`, sent as
//!   any strike is. A colour face of pictures (`glyph_pack` format
//!   `picture`, COLR) has no strikes: in a build that draws them
//!   (`run_pictures`) it is referenced whole (`RES_REF` of the pack, any ppem),
//!   which the consumer holds, and each glyph, named by its position in the
//!   pack's colour glyph table, draws its picture's layers, a layer in the
//!   text's colour where the font says the foreground (CPAL 0xFFFF).
//! - `Image`: `PIXMAP` of an RGB565 pixmap (an application's) or a
//!   straight-alpha RGBA8 one (a document's), nearest or bilinear, into the
//!   snapped rectangle, or, for the image a session places as another
//!   producer's raster (`Encoder::surface`: a game's frames), `SURFACE` of
//!   the consumer's raster input 0; `Picture`: `PIXMAP` of an RGBA8 pixmap (the
//!   variant's runs unpremultiplied), nearest.
//!
//! An operation with a clip that does not hold all it draws is wrapped in
//! `SAVE`, `CLIP_RECT`, `RESTORE`.
#![allow(
    clippy::manual_clamp,
    reason = "`Ord::clamp` is outlined with its panic at opt level z, which a PIC module cannot link: encoder field clamps"
)]

use super::abi::contracts::glyph_pack as gp;
use super::abi::contracts::video_draw as vd;
use super::document::{
    run_base, Picture, Pictures, VS_FILL, VS_FILL_CURRENT, VS_PROG, VS_STROKE, VS_STROKE_CURRENT,
};
use super::draw::{
    fixed::{at, put},
    snap, Arr, DrawList, Op, PaintDef, Rect, Rgba, Slice, FX, FX_SAVE, PAINT_STOPS, SIDE_ALL,
};
use super::fonts::MAX_FACES;
use super::images::Images;
use fluxor_sdk::crypto::sha256::Sha256;

/// Resources an encoder can hold at once; a stream holds at most its
/// consumer's `max_resources` (`draw_raster` and `st7701s` take 16).
pub const MAX_RES: usize = 64;
/// Words the strike subsets an encoder holds at once share: each subset
/// takes a bit for every glyph its strike has.
const SETS: usize = 1024;
/// Pictures one frame draws as paths.
const MAX_PATH_PICS: usize = 32;

/// Whether this build draws colour glyphs that are pictures (the
/// `run_pictures` capability). Elsewhere a `picture`
/// face is refused by the compiler and the session, and this folds away.
const COLOUR_PICTURES: bool = super::built::has(super::caps::CAP_RUN_PICTURES);

/// Whether `pack`'s glyphs are pictures drawn from the pack itself, which
/// the consumer holds: no strike of it is ever defined.
fn pictured(pack: &gp::Pack) -> bool {
    COLOUR_PICTURES && pack.format == gp::FORMAT_PICTURE
}

/// Bytes of the held glyph packs hashed a step (`Encoder::digest_packs`):
/// what `draw_raster` hashes of the packs it holds a step, a few
/// milliseconds on an RP2350.
pub const HASH_BYTES_PER_STEP: usize = 4096;

/// Glyph packs by face, as the rasteriser reads them.
pub type Packs = [Option<gp::Pack<'static>>; MAX_FACES];

/// What a resource holds.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Key {
    Free,
    /// Face, ppem.
    Strike(u8, u16),
    /// Image key, width, height.
    Image(u32, u16, u16),
    /// Picture id, the scale the operation asks for.
    Picture(u16, u8),
    /// A shape of the pictures' paths: pictures that share a shape (an
    /// icon drawn many times) share its resource.
    Path(u16),
    /// A picture pack the image names (its index there), held by the
    /// consumer: every picture drawn from it shares the one reference.
    Pack(u16),
}

/// Strike positions, a bit each: the glyphs a defined strike holds.
type Set = Arr<u32, SET_WORDS>;
const SET_WORDS: usize = 128;
/// Glyphs a strike may have and still be sent as a subset; a larger one is
/// defined whole.
const SET_BITS: usize = SET_WORDS * 32;

#[derive(Clone, Copy)]
struct Res {
    key: Key,
    bytes: u32,
    /// Named by the frame being written.
    used: bool,
    /// Dropped: free after this frame's COMMIT.
    dropping: bool,
    /// A defined strike: the positions of the font's strike it holds, in
    /// order (its own positions are their ranks; the `words` of `sets`
    /// from `set`), or all of it (`whole`).
    set: u16,
    words: u8,
    whole: bool,
    /// A strike subset placed this frame, to be defined.
    pending: bool,
}

const FREE: Res = Res {
    key: Key::Free,
    bytes: 0,
    used: false,
    dropping: false,
    set: 0,
    words: 0,
    whole: false,
    pending: false,
};

/// The operations the encoder sends: every one but filter groups, filter
/// areas, arc bands and borders drawn side by side. What writes and reads
/// its streams is compiled for these alone.
pub const OPS: u64 =
    vd::OPS_ALL & !(vd::OP_FILTER | vd::OP_FILTER_AREA | vd::OP_ARC_BAND | vd::OP_BORDER_SIDES);

/// Bytes written so far into `buf`; `over` once one did not fit (the
/// stream is then not to be sent).
pub struct Out<'a> {
    pub buf: &'a mut [u8],
    pub len: usize,
    pub over: bool,
}

impl<'a> Out<'a> {
    /// Records already written (a picture's program).
    fn bytes(&mut self, b: &[u8]) {
        match self.buf.get_mut(self.len..self.len + b.len()) {
            Some(d) if !self.over => {
                put(d, 0, b);
                self.len += b.len();
            }
            _ => self.over = true,
        }
    }

    pub fn new(buf: &'a mut [u8]) -> Out<'a> {
        Out {
            buf,
            len: 0,
            over: false,
        }
    }

    fn put(&mut self, r: &vd::Record<'_>) {
        if self.over {
            return;
        }
        let Some(rest) = self.buf.get_mut(self.len..) else {
            self.over = true;
            return;
        };
        match vd::write_for::<OPS>(rest, r) {
            Some(n) => self.len += n,
            None => self.over = true,
        }
    }
}

/// The consumer's limits a stream is written within.
#[derive(Clone, Copy)]
pub struct Limits {
    /// Bytes of defined resources live at once (`resource_bytes`).
    pub resource_bytes: u32,
    /// The largest record the consumer reads, header included
    /// (`record_bytes`): RES_DATA and GLYPHS records stay within it.
    pub record_bytes: u32,
    /// The consumer holds the faces' packs in place: strikes are named by
    /// `RES_REF` of the pack (a panel's `pack` params), not defined.
    pub packs_held: bool,
    /// Resources the consumer holds at once (`max_resources`), at most
    /// `MAX_RES`.
    pub max_resources: u16,
    /// The consumer holds the document's path pack in place (a panel's
    /// `pack` param given the compiler's `emit: paths` asset): pictures'
    /// paths are named by `RES_REF` of it, not defined.
    pub paths_held: bool,
    /// The consumer holds the picture packs the image names in place and
    /// draws `PICTURE` (a panel's `pack` params given the compiler's
    /// `emit: pictures` assets): a picture an entry draws is that entry.
    pub pictures_held: bool,
    /// Whether the consumer draws paths: its `ops` have FILL_PATH,
    /// STROKE_PATH and CURRENT_COLOR. Without, every picture goes as its
    /// pixmap.
    pub paths: bool,
    /// The consumer's `layer_depth`, `mask_depth` and `clip_paths`: a
    /// picture's program draws only within them (none: never).
    pub groups: [u8; 3],
}

pub struct Encoder {
    pub limits: Limits,
    /// An image placed as the consumer's raster input 0 (`SURFACE`), not
    /// sent: its key and its raster's size. The raster reaches the
    /// consumer on an edge of its own (a game's frames).
    pub surface: Option<(u32, u16, u16)>,
    generation: u32,
    revision: u32,
    extent: (u16, u16),
    open: bool,
    res: Arr<Res, MAX_RES>,
    sets: Arr<u32, SETS>,
    /// The pictures this frame draws as paths (the rest as pixmaps).
    path_pics: Arr<u16, MAX_PATH_PICS>,
    npath_pics: usize,
    /// Each face's pack digest, for `RES_REF`: known before a frame is
    /// encoded (`digest_packs`).
    digests: [[u8; 32]; MAX_FACES],
    digested: Arr<bool, MAX_FACES>,
    /// The face being hashed and the bytes of it hashed so far.
    sha: Sha256,
    hashed: usize,
    /// Streams started for want of room (not counting the first).
    pub restarts: u32,
    /// Groups with `opacity` not drawn because the consumer's
    /// `layer_depth` holds no more layers (set by `frame`, read and
    /// cleared by the caller, which says so).
    pub layers_refused: bool,
    /// What the groups open around the operation being written hold:
    /// SAVE levels, groups, and clips that may be paths (`program`).
    around: [u8; 3],
    /// The frame's time on the document timeline (`DrawList::now`), what
    /// pictures' SMIL animations are drawn at.
    #[cfg(feature = "smil")]
    now: i64,
}

/// The stream's deepest SAVE nesting: a clip inside `MAX_GROUPS` groups,
/// each a SAVE and a LAYER_BEGIN, and one more (a picture's program's
/// levels are what the groups around it leave).
const MAX_DEPTH: u8 = 1 + 2 * MAX_GROUPS as u8 + 1;
/// The most `layer_depth`, `mask_depth` and `clip_paths` a picture's
/// program and the groups open around it are given (the session's
/// renderer's), whatever the consumer's (`Limits::groups`).
const PROG_LAYERS: u8 = 4;
const PROG_MASKS: u8 = 1;
const PROG_CLIPS: u8 = 4;
/// Groups (`Op::Begin`) open at once.
pub const MAX_GROUPS: usize = 3;

/// The index past the group `ops[i]` opens: past its `End`, or the end.
fn skip_group(ops: &[Op], mut i: usize) -> usize {
    let mut nest = 0usize;
    while i < ops.len() {
        match ops[i] {
            Op::Begin { .. } => nest += 1,
            Op::End => {
                nest = nest.saturating_sub(1);
                if nest == 0 {
                    return i + 1;
                }
            }
            _ => {}
        }
        i += 1;
    }
    i
}

/// Close group `depth` of `open`: its layer, then its SAVE.
fn close(out: &mut Out, open: &Arr<bool, MAX_GROUPS>, depth: usize) {
    if depth < MAX_GROUPS {
        if open[depth] {
            out.put(&vd::Record::LayerEnd);
        }
        out.put(&vd::Record::Restore);
    }
}

impl Encoder {
    pub const fn new(limits: Limits) -> Encoder {
        Encoder {
            limits,
            surface: None,
            generation: 0,
            revision: 0,
            extent: (0, 0),
            open: false,
            res: Arr([FREE; MAX_RES]),
            sets: Arr([0; SETS]),
            path_pics: Arr([0; MAX_PATH_PICS]),
            npath_pics: 0,
            digests: [[0; 32]; MAX_FACES],
            digested: Arr([false; MAX_FACES]),
            sha: Sha256::new(),
            hashed: 0,
            restarts: 0,
            layers_refused: false,
            around: [0; 3],
            #[cfg(feature = "smil")]
            now: 0,
        }
    }

    /// Hash at most `budget` bytes of the packs whose strikes are named by
    /// `RES_REF` (all of them for a consumer that holds the packs, else
    /// those of pictures): whether it hashed any. Called until it answers
    /// `false`, before the first frame is encoded; a pack is hashed once,
    /// as the instance holds it for its life.
    pub fn digest_packs(&mut self, packs: &Packs, mut budget: usize) -> bool {
        let mut worked = false;
        for f in 0..MAX_FACES {
            let Some(pack) = packs[f] else {
                continue;
            };
            if self.digested[f] || !(self.limits.packs_held || pictured(&pack)) {
                continue;
            }
            if budget == 0 {
                return true;
            }
            worked = true;
            let bytes = pack.bytes();
            let take = (bytes.len() - self.hashed).min(budget);
            self.sha.update(at(bytes, self.hashed..self.hashed + take));
            self.hashed += take;
            budget -= take;
            if self.hashed < bytes.len() {
                return true;
            }
            self.digests[f] = core::mem::take(&mut self.sha).finalize();
            self.digested[f] = true;
            self.hashed = 0;
        }
        worked
    }

    /// Start the next frame on a new stream (after the consumer restarted,
    /// or to resend every resource).
    pub fn reset(&mut self) {
        self.open = false;
    }

    fn start(&mut self, out: &mut Out, w: u16, h: u16) {
        self.generation = self.generation.wrapping_add(1);
        self.revision = 0;
        self.extent = (w, h);
        self.open = true;
        self.res = Arr([FREE; MAX_RES]);
        out.put(&vd::Record::Stream(vd::Stream {
            width: w,
            height: h,
            band_rows: 0,
            max_depth: MAX_DEPTH,
            max_resources: self.ids() as u16,
            resource_bytes: self.limits.resource_bytes,
            generation: self.generation,
        }));
    }

    /// Resource ids the stream has.
    fn ids(&self) -> usize {
        (self.limits.max_resources as usize).max(1).min(MAX_RES)
    }

    fn find(&self, k: Key) -> Option<usize> {
        (0..self.ids()).find(|&i| self.res[i].key == k && !self.res[i].dropping)
    }

    fn free_id(&self) -> Option<usize> {
        (0..self.ids()).find(|&i| self.res[i].key == Key::Free)
    }

    /// The held picture pack entry that draws picture operation `op`: the
    /// pack's index in the image, the entry and where its view box maps to
    /// (fx of the picture's CSS size). None where the consumer holds no
    /// pack, the image names none for it, or the element has no colour of
    /// its own to paint `currentColor` in.
    fn pack_of(&self, op: &Op, pics: Pictures) -> Option<(u16, u32, [i32; 4])> {
        match *op {
            Op::Picture { id, color, .. } if self.limits.pictures_held && color.3 != 0 => {
                pics.v.pack_ref(id as usize)
            }
            _ => None,
        }
    }

    /// Whether picture `id` is drawn as paths this frame.
    fn as_paths(&self, id: u16) -> bool {
        self.path_pics[..self.npath_pics].contains(&id)
    }

    /// Decide which pictures this frame draws as paths: each that has
    /// shapes, while its shapes fit the ids the rest of the frame leaves,
    /// in the order the frame draws them; the others as pixmaps.
    fn choose_paths(&mut self, list: &DrawList, images: &Images, pics: Pictures, packs: &Packs) {
        self.npath_pics = 0;
        if !self.limits.paths {
            return;
        }
        // The ids strikes and images take.
        let mut others = Arr([Key::Free; MAX_RES]);
        let mut n = 0;
        for op in list.ops() {
            if matches!(op, Op::Picture { .. }) {
                continue;
            }
            self.keys(op, images, pics, packs, &mut |k, _| {
                if n < MAX_RES && !others[..n].contains(&k) {
                    others[n] = k;
                    n += 1;
                }
            });
        }
        let mut budget = self.ids() as i64 - n as i64;
        for op in list.ops() {
            let Op::Picture { id, .. } = *op else {
                continue;
            };
            if self.as_paths(id) || self.pack_of(op, pics).is_some() {
                continue;
            }
            let (first, count) = pics.v.shapes(id as usize);
            // A program the consumer cannot draw goes as its pixmap.
            let fits = count
                .checked_sub(1)
                .and_then(|l| pics.v.shape(first + l))
                .filter(|sh| sh.flags & VS_PROG != 0)
                .is_none_or(|sh| self.fits(sh.fill, [0; 3]));
            if fits && count > 0 && (count as i64) <= budget && self.npath_pics < MAX_PATH_PICS {
                self.path_pics[self.npath_pics] = id;
                self.npath_pics += 1;
                budget -= count as i64;
            } else {
                budget -= 1;
            }
        }
    }

    /// Write one frame of `list` on a `w` x `h` surface cleared to `clear`
    /// into `out`.
    #[allow(
        clippy::too_many_arguments,
        reason = "the encoder's frame writes into the caller's Out, then extent, clear colour, draw list and resource tables"
    )]
    pub fn frame(
        &mut self,
        out: &mut Out,
        w: u16,
        h: u16,
        clear: Rgba,
        list: &DrawList,
        images: &Images,
        pics: Pictures,
        packs: &Packs,
    ) {
        #[cfg(feature = "smil")]
        {
            self.now = list.now;
        }
        if !self.open || self.extent != (w, h) {
            self.start(out, w, h);
        }
        // Resources: what this frame names, defined where missing; a frame
        // that does not fit what is live starts the stream again.
        self.choose_paths(list, images, pics, packs);
        if !self.resources(out, list, images, pics, packs) {
            self.restarts += 1;
            self.start(out, w, h);
            if !self.resources(out, list, images, pics, packs) {
                // More than a whole stream holds: not to be sent.
                out.over = true;
                return;
            }
        }
        let revision = self.revision;
        self.revision = self.revision.wrapping_add(1);
        out.put(&vd::Record::Frame {
            generation: self.generation,
            revision,
            damage: vd::PRect { x: 0, y: 0, w, h },
        });
        // The clear: the whole surface, opaque (the stream has no clear of
        // its own; a consumer that keeps no pixels starts from black).
        out.put(&vd::Record::FillRect {
            rect: vd::Rect {
                x: 0,
                y: 0,
                w: w as i32 * FX,
                h: h as i32 * FX,
            },
            colour: [clear.0, clear.1, clear.2, 255],
            current: false,
            paint: false,
        });
        let ops = list.ops();
        let mut i = 0;
        // The groups open (`Op::Begin`), each whether it is a layer.
        let mut open = Arr([false; MAX_GROUPS]);
        let mut depth = 0;
        // A mask's group (bit per depth), and a mask just closed: the
        // group it masks opens at its level, with no record between.
        #[cfg(feature = "groups")]
        let (mut masks, mut masked) = (0u32, false);
        while i < ops.len() {
            match ops[i] {
                Op::Begin {
                    kind,
                    alpha,
                    rect: r,
                    clip,
                } => {
                    let layer = kind != FX_SAVE;
                    let d = depth.min(MAX_GROUPS);
                    let layers = at(&open.0, ..d).iter().filter(|l| **l).count() as u8;
                    // A mask, which the group after it uses.
                    #[cfg(feature = "groups")]
                    let mask = kind > FX_SAVE;
                    #[cfg(not(feature = "groups"))]
                    let mask = false;
                    // A layer the consumer cannot hold is not sent: a
                    // transparent one draws nothing anyway; any other is
                    // refused, its content not drawn (the caller logs it).
                    if layer
                        && (alpha == 0
                            || layers >= self.limits.groups[0]
                            || mask && self.limits.groups[1] == 0)
                    {
                        self.layers_refused |= alpha != 0;
                        i = skip_group(ops, i);
                        if mask {
                            i = skip_group(ops, i);
                        }
                        continue;
                    }
                    // A group past the stream's depth draws as if it were
                    // none (the compiler refuses that nesting).
                    if depth < MAX_GROUPS {
                        open[depth] = layer;
                        #[cfg(feature = "groups")]
                        let again = core::mem::take(&mut masked);
                        #[cfg(not(feature = "groups"))]
                        let again = false;
                        if !again {
                            out.put(&vd::Record::Save);
                            out.put(&vd::Record::ClipRect(rect(clip)));
                        }
                        if layer {
                            out.put(&vd::Record::LayerBegin {
                                bounds: rect(r.intersect(clip)),
                                alpha,
                                // `FX_MASK` (alpha), `FX_MASK_LUM`.
                                #[cfg(feature = "groups")]
                                kind: kind.saturating_sub(1),
                                #[cfg(not(feature = "groups"))]
                                kind: vd::LAYER_GROUP,
                            });
                        }
                        #[cfg(feature = "groups")]
                        if mask {
                            masks |= 1 << depth;
                        }
                    }
                    depth += 1;
                }
                Op::ClipShape { rect: r, rx, ry } if depth <= MAX_GROUPS => {
                    out.put(&vd::Record::ClipRRect {
                        rect: rect(r),
                        radii: vd::Radii([[rx.max(0), ry.max(0)]; 4]),
                    });
                }
                Op::ClipPath { shape, evenodd, m } if depth <= MAX_GROUPS => {
                    // A clip path past the consumer's slots (each group
                    // around may hold one) cannot cut: its content is not
                    // drawn, as a layer it cannot hold is not.
                    let fits = depth < self.limits.groups[2] as usize;
                    match self.find(Key::Path(shape)).filter(|_| fits) {
                        Some(id) => out.put(&vd::Record::ClipPath {
                            path: id as u16,
                            rule: if evenodd {
                                vd::RULE_EVENODD
                            } else {
                                vd::RULE_NONZERO
                            },
                            transform: vd::Transform {
                                a: m[0],
                                b: m[1],
                                c: m[2],
                                d: m[3],
                                tx: m[4],
                                ty: m[5],
                            },
                        }),
                        None => {
                            self.layers_refused = true;
                            // From its group's `Begin`, just before it.
                            i = skip_group(ops, i.saturating_sub(1));
                            depth = depth.saturating_sub(1);
                            close(out, &open, depth);
                            continue;
                        }
                    }
                }
                Op::Transform(m) if depth <= MAX_GROUPS => {
                    out.put(&vd::Record::Transform(vd::Transform {
                        a: m[0],
                        b: m[1],
                        c: m[2],
                        d: m[3],
                        tx: m[4],
                        ty: m[5],
                    }));
                }
                Op::End => {
                    depth = depth.saturating_sub(1);
                    #[cfg(feature = "groups")]
                    if masks >> depth & 1 != 0 {
                        // Its level stays for the group it masks.
                        masks &= !(1 << depth);
                        masked = true;
                        out.put(&vd::Record::LayerEnd);
                        i += 1;
                        continue;
                    }
                    close(out, &open, depth);
                }
                _ => {
                    let d = depth.min(MAX_GROUPS);
                    let layers = at(&open.0, ..d).iter().filter(|l| **l).count();
                    self.around = [(d + layers) as u8, layers as u8, d as u8];
                    i += self.op(out, ops, i, list, images, pics, packs);
                    continue;
                }
            }
            i += 1;
        }
        while depth > 0 {
            depth -= 1;
            close(out, &open, depth);
        }
        out.put(&vd::Record::Commit { revision });
        for r in self.res.iter_mut() {
            if r.dropping {
                *r = FREE;
            }
        }
    }

    /// The resources an operation draws with, and their sizes.
    fn keys(
        &self,
        op: &Op,
        images: &Images,
        pics: Pictures,
        packs: &Packs,
        f: &mut impl FnMut(Key, u32),
    ) {
        if let Some((p, ..)) = self.pack_of(op, pics) {
            f(Key::Pack(p), 0);
            return;
        }
        if let Op::ClipPath { shape, .. } = *op {
            if let Some(sh) = pics.v.shape(shape as usize) {
                f(Key::Path(shape), sh.path.len() as u32);
            }
            return;
        }
        if let Op::Picture { id, .. } = *op {
            if self.as_paths(id) {
                let (first, count) = pics.v.shapes(id as usize);
                for i in first..first + count {
                    if let Some(sh) = pics.v.shape(i).filter(|sh| sh.flags & VS_PROG == 0) {
                        f(Key::Path(i as u16), sh.path.len() as u32);
                    }
                }
                return;
            }
        }
        if let Some((k, n)) = self.key_of(op, images, pics, packs) {
            f(k, n);
        }
    }

    /// The resource an operation draws with, and its size (a picture's
    /// baked variant).
    fn key_of(
        &self,
        op: &Op,
        images: &Images,
        pics: Pictures,
        packs: &Packs,
    ) -> Option<(Key, u32)> {
        match *op {
            Op::Image { key, .. } if self.surface.is_some_and(|(k, ..)| k == key) => None,
            Op::Glyphs { face, ppem, .. } => {
                let pack = packs.get(face as usize).copied().flatten()?;
                if pictured(&pack) {
                    return Some((Key::Strike(face, ppem), 0));
                }
                // No size: a subset's is worked out where it is made, and a
                // held strike counts nothing against the limit. One the
                // stream does not have yet is read through, so that a
                // damaged strike is refused; one it has was read then.
                let k = Key::Strike(face, ppem);
                let bytes = pack.strike_bytes(ppem)?;
                if self.find(k).is_none() {
                    strike_exact(bytes, pack.format)?;
                }
                Some((k, 0))
            }
            Op::Image { key, .. } => {
                let img = images.get(key)?;
                Some((
                    Key::Image(key, img.w as u16, img.h as u16),
                    img.px.len() as u32,
                ))
            }
            Op::Picture { id, k, .. } => {
                let p = pics.get(id as usize, k as i32)?;
                Some((Key::Picture(id, k), (p.w * p.h * 4) as u32))
            }
            _ => None,
        }
    }

    /// Whether `k` is a strike sent as a subset of the glyphs frames draw.
    fn subset(&self, k: Key, packs: &Packs) -> bool {
        match k {
            Key::Strike(face, _) => !self.limits.packs_held && !self.held_face(face, packs),
            _ => false,
        }
    }

    /// Whether face `face` is referenced whole, never defined: a pack of
    /// pictures (`pictured`).
    fn held_face(&self, face: u8, packs: &Packs) -> bool {
        packs
            .get(face as usize)
            .copied()
            .flatten()
            .is_some_and(|p| pictured(&p))
    }

    /// Bytes live, pending definitions included.
    fn live(&self) -> u64 {
        self.res.iter().map(|r| r.bytes as u64).sum()
    }

    /// The glyphs resource `r` holds of its strike.
    fn set(&self, r: &Res) -> &[u32] {
        at(
            &self.sets[..],
            r.set as usize..r.set as usize + r.words as usize,
        )
    }

    /// Where `words` of `sets` that no resource's subset takes start:
    /// at the first of them, or where a subset ends.
    fn free_set(&self, words: usize) -> Option<usize> {
        let taken = || self.res.iter().filter(|r| r.words != 0);
        let free = |from: usize| {
            from + words <= SETS
                && taken().all(|r| {
                    from + words <= r.set as usize || r.set as usize + r.words as usize <= from
                })
        };
        core::iter::once(0)
            .chain(taken().map(|r| r.set as usize + r.words as usize))
            .find(|&from| free(from))
    }

    /// Mark, drop and define this frame's resources. False when they do not
    /// fit beside what is live.
    fn resources(
        &mut self,
        out: &mut Out,
        list: &DrawList,
        images: &Images,
        pics: Pictures,
        packs: &Packs,
    ) -> bool {
        for r in self.res.iter_mut() {
            r.used = false;
            r.pending = false;
        }
        for op in list.ops() {
            let mut found = Arr([0usize; MAX_RES]);
            let mut nf = 0;
            self.keys(op, images, pics, packs, &mut |k, _| {
                // Subsets are kept or replaced below.
                if !self.subset(k, packs) {
                    if let Some(i) = self.find(k) {
                        if nf < MAX_RES {
                            found[nf] = i;
                            nf += 1;
                        }
                    }
                }
            });
            for &i in &found[..nf] {
                self.res[i].used = true;
            }
        }
        // Strikes as subsets: a live one that holds every glyph this frame
        // draws is kept; one that lacks some is replaced by one holding
        // both (its id dropped, a new one defined).
        let ops = list.ops();
        for (n, op) in ops.iter().enumerate() {
            let Op::Glyphs { face, ppem, .. } = *op else {
                continue;
            };
            let k = Key::Strike(face, ppem);
            if !self.subset(k, packs) {
                continue;
            }
            // Each strike once: at its first run.
            let first = !at(ops, ..n).iter().any(
                |o| matches!(*o, Op::Glyphs { face: f, ppem: p, .. } if f == face && p == ppem),
            );
            if !first {
                continue;
            }
            let Some(pack) = packs.get(face as usize).copied().flatten() else {
                continue;
            };
            let Some(bytes) = pack
                .strike_bytes(ppem)
                .and_then(|b| strike_exact(b, pack.format))
            else {
                continue;
            };
            let Some(strike) = gp::Strike::parse(bytes) else {
                continue;
            };
            let whole = strike.len() > SET_BITS;
            let mut need: Set = Arr([0; SET_WORDS]);
            if !whole {
                for o in ops {
                    if let Op::Glyphs {
                        face: f,
                        ppem: p,
                        start,
                        len,
                        ..
                    } = *o
                    {
                        if f == face && p == ppem {
                            for g in list.run(start, len) {
                                if let Some(pos) = strike.position(g.id) {
                                    need[pos / 32] |= 1 << (pos % 32);
                                }
                            }
                        }
                    }
                }
            }
            let live = self.find(k);
            if let Some(i) = live {
                let r = self.res[i];
                let set = self.set(&r);
                let held = |w: usize| set.get(w).copied().unwrap_or(0);
                if r.whole || (0..SET_WORDS).all(|w| need[w] & !held(w) == 0) {
                    self.res[i].used = true;
                    continue;
                }
                for (w, v) in need.iter_mut().enumerate() {
                    *v |= held(w);
                }
                self.res[i].dropping = true;
                out.put(&vd::Record::ResDrop { id: i as u16 });
            }
            // A set for the subset: one no resource holds.
            let words = if whole { 0 } else { strike.len().div_ceil(32) };
            let Some(set) = self.free_set(words) else {
                return false;
            };
            for (d, v) in self.sets[set..set + words].iter_mut().zip(need.iter()) {
                *d = *v;
            }
            let size = if whole {
                bytes.len() as u32
            } else {
                subset_len(bytes, pack.format, &need[..])
            };
            let Some(id) = self.free_id() else {
                return false;
            };
            if self.live() + size as u64 > self.limits.resource_bytes as u64 {
                return false;
            }
            self.res[id] = Res {
                key: k,
                bytes: size,
                used: true,
                dropping: false,
                set: set as u16,
                words: words as u8,
                whole,
                pending: true,
            };
        }
        for i in 0..self.ids() {
            let r = &mut self.res[i];
            if r.key != Key::Free && !r.used && !r.dropping {
                r.dropping = true;
                out.put(&vd::Record::ResDrop { id: i as u16 });
            }
        }
        for id in 0..self.ids() {
            if self.res[id].pending {
                let k = self.res[id].key;
                self.define(out, id as u16, k, images, pics, packs);
            }
        }
        for op in list.ops() {
            let mut want = Arr([(Key::Free, 0u32); MAX_RES]);
            let mut nw = 0;
            self.keys(op, images, pics, packs, &mut |k, n| {
                if nw < MAX_RES {
                    want[nw] = (k, n);
                    nw += 1;
                }
            });
            for &(k, bytes) in &want[..nw] {
                if self.subset(k, packs) || self.find(k).is_some() {
                    continue;
                }
                // A held pack's strike or path costs nothing against the
                // limit.
                let held = (matches!(k, Key::Strike(f, _) if self.limits.packs_held || self.held_face(f, packs)))
                    || (matches!(k, Key::Path(..)) && self.limits.paths_held)
                    || matches!(k, Key::Pack(..));
                let cost = if held { 0 } else { bytes };
                let Some(id) = self.free_id() else {
                    return false;
                };
                if self.live() + cost as u64 > self.limits.resource_bytes as u64 {
                    return false;
                }
                self.res[id] = Res {
                    key: k,
                    bytes: cost,
                    used: true,
                    ..FREE
                };
                self.define(out, id as u16, k, images, pics, packs);
            }
        }
        true
    }

    /// Write resource `id`'s definition (or reference) and its bytes.
    fn define(
        &mut self,
        out: &mut Out,
        id: u16,
        k: Key,
        images: &Images,
        pics: Pictures,
        packs: &Packs,
    ) {
        match k {
            Key::Strike(face, ppem) => {
                let Some(pack) = packs.get(face as usize).copied().flatten() else {
                    return;
                };
                let format = pack.format;
                if self.limits.packs_held || pictured(&pack) {
                    let f = face as usize;
                    out.put(&vd::Record::ResRef(vd::ResRef {
                        id,
                        kind: vd::RES_GLYPH_PACK,
                        format,
                        selector: ppem as u32,
                        digest: self.digests[f],
                    }));
                    return;
                }
                let Some(bytes) = pack
                    .strike_bytes(ppem)
                    .and_then(|b| strike_exact(b, format))
                else {
                    return;
                };
                let r = self.res[id as usize];
                if r.whole {
                    out.put(&vd::Record::ResDef(vd::ResDef {
                        id,
                        kind: vd::RES_GLYPH_STRIKE,
                        format,
                        total_len: bytes.len() as u32,
                        digest: fluxor_sdk::crypto::sha256::sha256(bytes),
                        width: 0,
                        height: 0,
                    }));
                    self.data(out, id, bytes);
                    return;
                }
                // The subset, written twice: for its digest, then as data.
                let set = self.set(&r);
                let mut sha = Sha256::new();
                subset_bytes(bytes, format, set, |b| sha.update(b));
                out.put(&vd::Record::ResDef(vd::ResDef {
                    id,
                    kind: vd::RES_GLYPH_STRIKE,
                    format,
                    total_len: r.bytes,
                    digest: sha.finalize(),
                    width: 0,
                    height: 0,
                }));
                let mut c = Chunker::new(id, self.chunk());
                subset_bytes(bytes, format, set, |b| c.push(out, b));
                c.finish(out);
            }
            Key::Image(key, ..) => {
                let Some(img) = images.get(key) else {
                    return;
                };
                out.put(&vd::Record::ResDef(vd::ResDef {
                    id,
                    kind: vd::RES_PIXMAP,
                    format: if img.rgba {
                        vd::PIXMAP_RGBA8
                    } else {
                        vd::PIXMAP_RGB565
                    },
                    total_len: img.px.len() as u32,
                    digest: fluxor_sdk::crypto::sha256::sha256(img.px),
                    width: img.w as u16,
                    height: img.h as u16,
                }));
                self.data(out, id, img.px);
            }
            Key::Picture(pid, scale) => {
                let Some(p) = pics.get(pid as usize, scale as i32) else {
                    return;
                };
                // The digest first (it opens the definition), then the
                // same pixels again as data: no buffer for the whole.
                let mut sha = Sha256::new();
                let mut row = Arr([0u8; ROW_CHUNK]);
                picture_rgba(&p, |b| sha.update(b), &mut row);
                out.put(&vd::Record::ResDef(vd::ResDef {
                    id,
                    kind: vd::RES_PIXMAP,
                    format: vd::PIXMAP_RGBA8,
                    total_len: (p.w * p.h * 4) as u32,
                    digest: sha.finalize(),
                    width: p.w as u16,
                    height: p.h as u16,
                }));
                let mut c = Chunker::new(id, self.chunk());
                picture_rgba(&p, |b| c.push(out, b), &mut row);
                c.finish(out);
            }
            Key::Path(i) => {
                let Some(sh) = pics.v.shape(i as usize) else {
                    return;
                };
                if self.limits.paths_held {
                    if let Some(digest) = pics.v.pack_digest() {
                        out.put(&vd::Record::ResRef(vd::ResRef {
                            id,
                            kind: vd::RES_PATH_PACK,
                            format: vd::PATH_FX,
                            selector: i as u32 + 1,
                            digest,
                        }));
                    }
                    return;
                }
                out.put(&vd::Record::ResDef(vd::ResDef {
                    id,
                    kind: vd::RES_PATH,
                    format: vd::PATH_FX,
                    total_len: sh.path.len() as u32,
                    digest: fluxor_sdk::crypto::sha256::sha256(sh.path),
                    width: 0,
                    height: 0,
                }));
                self.data(out, id, sh.path);
            }
            Key::Pack(p) => {
                if let Some(digest) = pics.v.picture_pack(p as usize) {
                    out.put(&vd::Record::ResRef(vd::ResRef {
                        id,
                        kind: vd::RES_PICTURE_PACK,
                        format: vd::PICTURE_PPK1,
                        selector: 0,
                        digest,
                    }));
                }
            }
            Key::Free => {}
        }
    }

    /// RES_DATA payload bytes a record carries.
    fn chunk(&self) -> usize {
        (self.limits.record_bytes as usize)
            .saturating_sub(vd::HEADER + vd::RES_DATA_FIXED)
            .max(1)
            .min(vd::RES_DATA_MAX)
    }

    fn data(&self, out: &mut Out, id: u16, bytes: &[u8]) {
        let chunk = self.chunk();
        let mut at = 0;
        while at < bytes.len() {
            let n = (bytes.len() - at).min(chunk);
            out.put(&vd::Record::ResData {
                id,
                offset: at as u32,
                bytes: super::draw::fixed::at(bytes, at..at + n),
            });
            at += n;
        }
    }

    /// Draw picture `pid` as its paths, its CSS size scaled into `r`
    /// (device fx), within `clip`: each shape's fill, then its stroke, in
    /// `color` where it paints in `currentColor`; its SMIL animations at
    /// the frame's time.
    fn picture_paths(
        &self,
        out: &mut Out,
        pics: Pictures,
        pid: u16,
        r: Rect,
        clip: Rect,
        color: Rgba,
    ) {
        let (nw, nh) = pics.size(pid as usize);
        if nw <= 0 || nh <= 0 || r.w <= 0 || r.h <= 0 {
            return;
        }
        // The picture's fx onto the box's: a scale in 16.16, then the box's
        // corner.
        let scale = |to: i32, from: i32| ((to as i64 * vd::MATRIX_ONE as i64) / from as i64) as i32;
        let transform = vd::Transform {
            a: scale(r.w, nw),
            b: 0,
            c: 0,
            d: scale(r.h, nh),
            tx: r.x,
            ty: r.y,
        };
        let (first, count) = pics.v.shapes(pid as usize);
        // `currentColor` takes the element's colour; an element with none
        // of its own keeps the colour compiled in.
        let live = color.3 != 0;
        if let Some(prog) = count
            .checked_sub(1)
            .and_then(|l| pics.v.shape(first + l))
            .filter(|sh| sh.flags & VS_PROG != 0)
        {
            // What it holds live, with what is open around it, within
            // the stream's depth and the consumer's layers, masks and
            // clip paths; a program that does not fit draws nothing.
            if self.fits(prog.fill, self.around) {
                clipped(out, clip, r, |out| {
                    out.put(&vd::Record::Save);
                    out.put(&vd::Record::Transform(transform));
                    // Its records, and its animated slots after them.
                    #[cfg(feature = "smil")]
                    let w = prog.width.max(0) as usize;
                    #[cfg(feature = "smil")]
                    let (recs, tab) = match (prog.path.get(..w), prog.path.get(w..)) {
                        (Some(a), Some(b))
                            if super::anim::ON && prog.flags & super::document::VS_SMIL != 0 =>
                        {
                            (a, b)
                        }
                        _ => (prog.path, &[][..]),
                    };
                    #[cfg(feature = "smil")]
                    self.program(out, recs, first, live.then_some(color), tab);
                    #[cfg(not(feature = "smil"))]
                    self.program(out, prog.path, first, live.then_some(color));
                    out.put(&vd::Record::Restore);
                });
            }
            return;
        }
        let current = live
            && (first..first + count).any(|i| {
                pics.v
                    .shape(i)
                    .is_some_and(|sh| sh.flags & (VS_FILL_CURRENT | VS_STROKE_CURRENT) != 0)
            });
        clipped(out, clip, r, |out| {
            if current {
                out.put(&vd::Record::CurrentColor(colour(color)));
            }
            for i in first..first + count {
                let (Some(sh), Some(id)) = (pics.v.shape(i), self.find(Key::Path(i as u16))) else {
                    continue;
                };
                // A record in the current colour carries none of its own.
                let paint = |c: [u8; 4], current: bool| if current { [0; 4] } else { c };
                if sh.flags & VS_FILL != 0 {
                    let current = live && sh.flags & VS_FILL_CURRENT != 0;
                    out.put(&vd::Record::FillPath {
                        path: id as u16,
                        rule: if sh.rule != 0 {
                            vd::RULE_EVENODD
                        } else {
                            vd::RULE_NONZERO
                        },
                        colour: paint(sh.fill, current),
                        current,
                        paint: false,
                        transform,
                    });
                }
                if sh.flags & VS_STROKE != 0 && sh.width > 0 {
                    let current = live && sh.flags & VS_STROKE_CURRENT != 0;
                    out.put(&vd::Record::StrokePath {
                        path: id as u16,
                        join: sh.join,
                        cap: sh.cap,
                        colour: paint(sh.stroke, current),
                        current,
                        paint: false,
                        transform,
                        width: sh.width,
                        miter_limit: sh.miter.max(vd::MITER_MIN).min(vd::MITER_MAX),
                    });
                }
            }
        });
    }

    /// Whether a picture's program whose peaks are `peaks` (`VS_PROG`'s
    /// fill: SAVE levels, groups, masks, clip paths), with the groups open
    /// around it (`around`), fits the stream's depth and the consumer's
    /// layers, masks and clip paths. One with no group, mask or clip path
    /// draws on any consumer.
    fn fits(&self, peaks: [u8; 4], around: [u8; 3]) -> bool {
        let [levels, layers, masks, clips] = peaks;
        let [a_levels, a_layers, a_clips] = around;
        let [c_layers, c_masks, c_clips] = self.limits.groups;
        a_levels + 2 + levels <= MAX_DEPTH
            && ((layers == 0 && masks == 0 && clips == 0)
                || (a_layers + layers <= PROG_LAYERS.min(c_layers)
                    && masks <= PROG_MASKS.min(c_masks)
                    && (a_clips + clips == 0 || a_clips + 1 + clips <= PROG_CLIPS.min(c_clips))))
    }

    /// A picture's program (`VS_PROG`): its records as the compiler wrote
    /// them, each path named by its shape (`first` onwards) given that
    /// shape's resource, and its first record's colour the element's,
    /// where it has one.
    fn program(
        &self,
        out: &mut Out,
        b: &[u8],
        first: usize,
        color: Option<Rgba>,
        #[cfg(feature = "smil")] tab: &[u8],
    ) {
        let mut at = 0;
        let mut rec = [0u8; 4 + vd::PAINT_FIXED + PAINT_STOPS * vd::PAINT_STOP];
        while let Some(h) = b.get(at..at + 4) {
            let n = 4 + u16::from_le_bytes([h[2], h[3]]) as usize;
            let (Some(r), Some(d)) = (b.get(at..at + n), rec.get_mut(..n)) else {
                return;
            };
            put(d, 0, r);
            if matches!(
                h[0],
                vd::KIND_FILL_PATH
                    | vd::KIND_STROKE_PATH
                    | vd::KIND_STROKE_PATH_DASHED
                    | vd::KIND_CLIP_PATH
            ) && n >= 6
            {
                // A path the frame could not define draws nothing.
                let i = first + u16::from_le_bytes([d[4], d[5]]) as usize;
                let id = self
                    .find(Key::Path(i as u16))
                    .unwrap_or(usize::from(u16::MAX));
                put(d, 4, &(id as u16).to_le_bytes());
            }
            if let Some(c) = color.filter(|_| at == 0 && h[0] == vd::KIND_CURRENT_COLOR && n == 8) {
                put(d, 4, &colour(c));
            }
            #[cfg(feature = "smil")]
            if !tab.is_empty() {
                super::anim::smil(tab, at, d, self.now);
            }
            out.bytes(d);
            at += n;
        }
    }

    /// Write operation `i` (and the per-side operations that follow it into
    /// the same border). Returns how many operations it took.
    #[allow(clippy::too_many_arguments, reason = "an operation and its frame")]
    fn op(
        &self,
        out: &mut Out,
        ops: &[Op],
        i: usize,
        list: &DrawList,
        images: &Images,
        pics: Pictures,
        packs: &Packs,
    ) -> usize {
        if let (
            Some((p, entry, d)),
            Op::Picture {
                rect: r,
                clip,
                id,
                color,
                ..
            },
        ) = (self.pack_of(&ops[i], pics), ops[i])
        {
            // The entry's view box onto its place in the box: the
            // picture's CSS fx scaled to the box's device fx.
            let (nw, nh) = pics.size(id as usize);
            if let Some(res) = self.find(Key::Pack(p)) {
                let at = |v: i32, to: i32, from: i32| {
                    (v as i64 * to as i64).checked_div(from as i64).unwrap_or(0) as i32
                };
                let dst = vd::Rect {
                    x: r.x + at(d[0], r.w, nw),
                    y: r.y + at(d[1], r.h, nh),
                    w: at(d[2], r.w, nw),
                    h: at(d[3], r.h, nh),
                };
                clipped_put(
                    out,
                    clip,
                    r,
                    &vd::Record::Picture {
                        res: res as u16,
                        entry,
                        dst,
                        colour: colour(color),
                        current: false,
                    },
                );
            }
            return 1;
        }
        match ops[i] {
            Op::Shadow {
                rect: r,
                clip,
                radii,
                sigma,
                spread,
                color,
            } => {
                // What it can paint: `r` grown by the spread and 4 sigma.
                let (sigma, spread) = (i32::from(sigma), i32::from(spread));
                let g = spread.max(0) + 4 * sigma + FX;
                let reach = Rect {
                    x: r.x - g,
                    y: r.y - g,
                    w: r.w + 2 * g,
                    h: r.h + 2 * g,
                };
                clipped_put(
                    out,
                    clip,
                    reach,
                    &vd::Record::ShadowRRect {
                        rect: rect(r),
                        radii: round_radii(radii),
                        sigma: sigma.max(0).min(vd::SHADOW_SIGMA_MAX),
                        spread,
                        colour: colour(color),
                        inset: false,
                    },
                );
                1
            }
            Op::Gradient {
                rect: r,
                clip,
                paint,
                ox,
                oy,
            } => {
                #[allow(
                    unused_mut,
                    reason = "a pattern paint's image is named by its resource for the frame with `raster` only"
                )]
                let mut p = *list.paint(paint);
                // A pattern (a raster background, `layout.rs`): its image's
                // key becomes the resource defined for it this frame.
                #[cfg(feature = "raster")]
                if p.kind == vd::PAINT_PATTERN {
                    let key = p.geo[0] as u32;
                    let Some(img) = images.get(key) else {
                        return 1;
                    };
                    // An image of one colour scaled past what a pattern's
                    // matrix holds (MATRIX_MAX, 32 times: a 1 x 1 image
                    // as a 45 px tile) is that colour over the fill.
                    if let (true, &[r0, g0, b0, a0, ..]) = (
                        img.rgba && p.m.iter().any(|m| m.unsigned_abs() > vd::MATRIX_MAX as u32),
                        img.px,
                    ) {
                        if img
                            .px
                            .chunks_exact(4)
                            .all(|c| c[0] == r0 && c[1] == g0 && c[2] == b0 && c[3] == a0)
                        {
                            clipped_put(
                                out,
                                clip,
                                r,
                                &vd::Record::FillRect {
                                    rect: rect(r),
                                    colour: [r0, g0, b0, a0],
                                    current: false,
                                    paint: false,
                                },
                            );
                            return 1;
                        }
                    }
                    let Some(id) = self.find(Key::Image(key, img.w as u16, img.h as u16)) else {
                        return 1;
                    };
                    p.geo = [id as i32, p.geo[1], img.w, img.h, 0, 0];
                }
                clipped(out, clip, r, |out| {
                    put_paint(out, &p, ox, oy);
                    out.put(&vd::Record::FillRect {
                        rect: rect(r),
                        colour: [0, 0, 0, 255],
                        current: false,
                        paint: true,
                    });
                });
                1
            }
            Op::InsetShadow {
                pad,
                clip,
                r,
                dx,
                dy,
                sigma,
                spread,
                color,
            } => {
                // SHADOW_RRECT's inset form paints its rectangle less the
                // blurred shape inset by `spread`: the moved padding box,
                // grown by `g` (at least the move, so it covers the
                // padding box) with `spread` grown alike, gives the same
                // shape; the padding box then cuts it.
                let (dx, dy) = (i32::from(dx), i32::from(dy));
                let g = (dx.abs() + dy.abs()) / FX * FX + 2 * FX;
                let area = clip.intersect(pad);
                if color.3 != 0 && !area.is_empty() {
                    out.put(&vd::Record::Save);
                    out.put(&vd::Record::ClipRect(rect(area)));
                    if r != [[0; 2]; 4] {
                        out.put(&vd::Record::ClipRRect {
                            rect: rect(pad),
                            radii: grown_radii(r, 0),
                        });
                    }
                    out.put(&vd::Record::ShadowRRect {
                        rect: rect(Rect {
                            x: pad.x + dx - g,
                            y: pad.y + dy - g,
                            w: pad.w + 2 * g,
                            h: pad.h + 2 * g,
                        }),
                        radii: grown_radii(r, g),
                        sigma: i32::from(sigma).max(0).min(vd::SHADOW_SIGMA_MAX),
                        spread: i32::from(spread) + g,
                        colour: colour(color),
                        inset: true,
                    });
                    out.put(&vd::Record::Restore);
                }
                1
            }
            Op::Oval {
                rect: r,
                clip,
                color,
            } => {
                if color.3 != 0 {
                    clipped_put(
                        out,
                        clip,
                        r,
                        &vd::Record::FillRRect {
                            rect: rect(r),
                            radii: vd::Radii([[r.w / 2, r.h / 2]; 4]),
                            colour: colour(color),
                            current: false,
                            paint: false,
                        },
                    );
                }
                1
            }
            Op::FillRect(r, c) => {
                if c.3 != 0 && r.w > 0 && r.h > 0 {
                    out.put(&vd::Record::FillRect {
                        rect: rect(r),
                        colour: colour(c),
                        current: false,
                        paint: false,
                    });
                }
                1
            }
            Op::RoundRect {
                rect: r,
                clip,
                radii,
                widths,
                side,
                color,
            } => {
                let rad = round_radii(radii);
                if widths == [0; 4] {
                    if color.3 != 0 {
                        clipped_put(
                            out,
                            clip,
                            r,
                            &vd::Record::FillRRect {
                                rect: rect(r),
                                radii: rad,
                                colour: colour(color),
                                current: false,
                                paint: false,
                            },
                        );
                    }
                    return 1;
                }
                // A border: every side one colour, or the run of per-side
                // operations over this box in ascending side order, each
                // its own (a side again starts another ring:
                // `layout::relief`).
                let mut colours = [[0u8; 4]; 4];
                let mut n = 1;
                if side == SIDE_ALL {
                    colours = [colour(color); 4];
                } else {
                    let mut last = side;
                    colours[(side & 3) as usize] = colour(color);
                    while let Some(&Op::RoundRect {
                        rect: r2,
                        clip: c2,
                        radii: q2,
                        widths: w2,
                        side: s2,
                        color: k2,
                    }) = ops.get(i + n)
                    {
                        let same = r2 == r && c2 == clip && q2 == radii && w2 == widths;
                        if !same || s2 == SIDE_ALL || s2 <= last {
                            break;
                        }
                        last = s2;
                        colours[(s2 & 3) as usize] = colour(k2);
                        n += 1;
                    }
                }
                if colours.iter().any(|c| c[3] != 0) {
                    clipped_put(
                        out,
                        clip,
                        r,
                        &vd::Record::Border {
                            rect: rect(r),
                            radii: rad,
                            widths: widths.map(|v| v as i32 * FX),
                            colours,
                            current: false,
                            paint: false,
                        },
                    );
                }
                n
            }
            Op::Glyphs {
                x,
                y,
                clip,
                color,
                face,
                ppem,
                start,
                len,
            } => {
                let Some(id) = self.find(Key::Strike(face, ppem)) else {
                    return 1;
                };
                let Some(pack) = packs.get(face as usize).copied().flatten() else {
                    return 1;
                };
                // A face of pictures names a glyph by its position in the
                // colour glyph table, a strike by its entry's.
                let table = if pictured(&pack) {
                    pack.colour_glyphs()
                } else {
                    None
                };
                let strike = pack.strike(ppem);
                if strike.is_none() && table.is_none() {
                    return 1;
                }
                // A picture glyph draws at its exact origin; the baseline
                // is put on a device pixel, as a browser puts it (a strike's
                // bitmap is placed at a whole pixel all the same).
                let y = if table.is_some() { snap(y) } else { y };
                if color.3 == 0 {
                    return 1;
                }
                let run = list.run(start, len);
                // Glyphs a record carries: the consumer's record size, and
                // the buffer here.
                let fit = (self.limits.record_bytes as usize)
                    .saturating_sub(vd::HEADER + vd::GLYPHS_FIXED)
                    / vd::GLYPH_ENTRY;
                let fit = fit.max(1).min(RUN);
                // A clip holds the run when it holds the whole surface's
                // worth of its line: written always, the run's extent being
                // unknown without its bitmaps.
                out.put(&vd::Record::Save);
                out.put(&vd::Record::ClipRect(rect(clip)));
                let mut entries = Arr([0u8; RUN * vd::GLYPH_ENTRY]);
                let mut n = 0;
                // The record's origin, and the last glyph's offset in it.
                let mut origin = 0i32;
                let mut prev = 0i32;
                let flush = |out: &mut Out, entries: &[u8], origin: i32| {
                    if let Some(g) =
                        vd::Glyphs::new(id as u16, colour(color), x + origin, y, entries)
                    {
                        out.put(&vd::Record::Glyphs(g));
                    }
                };
                let r = &self.res[id];
                let subset = self.subset(Key::Strike(face, ppem), packs) && !r.whole;
                for g in run {
                    let pos = match (table, strike) {
                        (Some(c), _) => c.position(g.id),
                        (None, Some(st)) => st.position(g.id),
                        _ => None,
                    };
                    let Some(pos) = pos else {
                        continue;
                    };
                    // In a subset, a glyph's index is its rank in the set.
                    let pos = if subset {
                        match rank(self.set(r), pos) {
                            Some(i) => i,
                            None => continue,
                        }
                    } else {
                        pos
                    };
                    let dx = g.x - prev;
                    if n > 0 && (n == fit || dx < i16::MIN as i32 || dx > i16::MAX as i32) {
                        flush(out, &entries[..n * vd::GLYPH_ENTRY], origin);
                        n = 0;
                    }
                    let step = if n == 0 {
                        origin = g.x;
                        0
                    } else {
                        dx
                    };
                    let e = vd::glyph_entry(pos as u16, step as i16, g.y);
                    let o = n * vd::GLYPH_ENTRY;
                    for (k, b) in e.iter().enumerate() {
                        entries[o + k] = *b;
                    }
                    n += 1;
                    prev = g.x;
                }
                if n > 0 {
                    flush(out, &entries[..n * vd::GLYPH_ENTRY], origin);
                }
                out.put(&vd::Record::Restore);
                1
            }
            Op::Image {
                rect: r,
                clip,
                key,
                smooth,
            } if self.surface.is_some_and(|(k, ..)| k == key) => {
                let Some((_, w, h)) = self.surface else {
                    return 1;
                };
                let (r, clip) = (r.snapped(), clip.snapped());
                if w > 0 && h > 0 && r.w > 0 && r.h > 0 {
                    clipped_put(
                        out,
                        clip,
                        r,
                        &vd::Record::Surface {
                            input: 0,
                            filter: if smooth {
                                vd::FILTER_BILINEAR
                            } else {
                                vd::FILTER_NEAREST
                            },
                            src: vd::PRect { x: 0, y: 0, w, h },
                            dst: rect(r),
                        },
                    );
                }
                1
            }
            Op::Image {
                rect: r,
                clip,
                key,
                smooth,
            } => {
                let Some(img) = images.get(key) else {
                    return 1;
                };
                let Some(id) = self.find(Key::Image(key, img.w as u16, img.h as u16)) else {
                    return 1;
                };
                let filter = if smooth {
                    vd::FILTER_BILINEAR
                } else {
                    vd::FILTER_NEAREST
                };
                pixmap(out, id, filter, img.w, img.h, r, clip);
                1
            }
            Op::Picture {
                rect: r,
                clip,
                id: pid,
                color,
                ..
            } if self.as_paths(pid) => {
                self.picture_paths(out, pics, pid, r, clip, color);
                1
            }
            Op::Picture {
                rect: r,
                clip,
                id: pid,
                k,
                ..
            } => {
                let Some(p) = pics.get(pid as usize, k as i32) else {
                    return 1;
                };
                let Some(id) = self.find(Key::Picture(pid, k)) else {
                    return 1;
                };
                pixmap(out, id, vd::FILTER_NEAREST, p.w as i32, p.h as i32, r, clip);
                1
            }
            // Groups and matrices: `frame`.
            Op::Begin { .. }
            | Op::Transform(_)
            | Op::ClipShape { .. }
            | Op::ClipPath { .. }
            | Op::End => 1,
        }
    }
}

/// A strike's bytes as a resource defines them: its header, tables and
/// bitmaps, to the end of the last bitmap (`strike_bytes` runs on to the
/// next strike, padding included, and a defined strike must end exactly
/// where its bitmaps do: `Strike::covers`).
fn strike_exact(b: &[u8], format: u8) -> Option<&[u8]> {
    let u16_at = |o: usize| Some(u16::from_le_bytes([*b.get(o)?, *b.get(o + 1)?]) as usize);
    let u32_at = |o: usize| {
        Some(
            u32::from_le_bytes([*b.get(o)?, *b.get(o + 1)?, *b.get(o + 2)?, *b.get(o + 3)?])
                as usize,
        )
    };
    // [ppem u16][0 u16][glyphs u32][ids u16 × glyphs, padded to 4]
    // [entry × glyphs][bitmap bytes]; an entry [w u16][h u16][left i16]
    // [top i16][offset u32].
    let count = u32_at(4)?;
    let tables = (8 + count.checked_mul(2)? + 3) & !3;
    let bits = tables.checked_add(count.checked_mul(STRIKE_ENTRY)?)?;
    let mut end = 0usize;
    for i in 0..count {
        let e = tables + i * STRIKE_ENTRY;
        let (w, h, off) = (u16_at(e)?, u16_at(e + 2)?, u32_at(e + 8)?);
        end = end.max(off.checked_add(gp::row_bytes(format, w as u16) * h)?);
    }
    b.get(..bits.checked_add(end)?)
}

/// Bytes of one strike entry.
const STRIKE_ENTRY: usize = 12;

/// Position `pos`'s index among the set's members, if it is one.
fn rank(set: &[u32], pos: usize) -> Option<usize> {
    let (w, b) = (pos / 32, pos % 32);
    let v = *set.get(w)?;
    if v & (1 << b) == 0 {
        return None;
    }
    let below: u32 = at(set, ..w).iter().map(|v| v.count_ones()).sum();
    Some(below as usize + (v & ((1u32 << b) - 1)).count_ones() as usize)
}

/// A strike's tables: its glyph count, where its entries start, and where
/// its bitmaps start.
fn strike_tables(b: &[u8]) -> Option<(usize, usize, usize)> {
    let count = u32::from_le_bytes([*b.get(4)?, *b.get(5)?, *b.get(6)?, *b.get(7)?]) as usize;
    let tables = (8 + count.checked_mul(2)? + 3) & !3;
    let bits = tables.checked_add(count.checked_mul(STRIKE_ENTRY)?)?;
    (bits <= b.len()).then_some((count, tables, bits))
}

/// Glyph `pos`'s entry fields `(w, h, offset)` and its bitmap's bytes.
fn entry(b: &[u8], tables: usize, format: u8, pos: usize) -> (u16, u16, usize, usize) {
    let e = tables + pos * STRIKE_ENTRY;
    let at = |o: usize, n: usize| {
        let mut v = 0usize;
        for k in (0..n).rev() {
            v = v << 8 | b.get(e + o + k).copied().unwrap_or(0) as usize;
        }
        v
    };
    let (w, h, off) = (at(0, 2) as u16, at(2, 2) as u16, at(8, 4));
    (w, h, off, gp::row_bytes(format, w) * h as usize)
}

/// The members of `set` below `count`, in order.
fn members(set: &[u32], count: usize) -> impl Iterator<Item = usize> + '_ {
    (0..count.min(SET_BITS))
        .filter(move |&p| set.get(p / 32).is_some_and(|w| w & (1 << (p % 32)) != 0))
}

/// Bytes of the strike `b` cut to the glyphs in `set`.
fn subset_len(b: &[u8], format: u8, set: &[u32]) -> u32 {
    let Some((count, tables, _)) = strike_tables(b) else {
        return 0;
    };
    let n = members(set, count).count();
    let bitmaps: usize = members(set, count)
        .map(|p| entry(b, tables, format, p).3)
        .sum();
    (((8 + 2 * n + 3) & !3) + n * STRIKE_ENTRY + bitmaps) as u32
}

/// The strike `b` cut to the glyphs in `set`, handed to `f` a piece at a
/// time: the same layout, its tables holding only those glyphs, in order,
/// and its bitmaps one after another.
fn subset_bytes(b: &[u8], format: u8, set: &[u32], mut f: impl FnMut(&[u8])) {
    let Some((count, tables, bits)) = strike_tables(b) else {
        return;
    };
    let b = Slice(b);
    let n = members(set, count).count();
    f(&b[..4]);
    f(&(n as u32).to_le_bytes());
    for p in members(set, count) {
        f(&b[8 + 2 * p..10 + 2 * p]);
    }
    if n % 2 == 1 {
        f(&[0, 0]);
    }
    let mut off = 0u32;
    for p in members(set, count) {
        let e = tables + p * STRIKE_ENTRY;
        f(&b[e..e + 8]);
        f(&off.to_le_bytes());
        off += entry(b.0, tables, format, p).3 as u32;
    }
    for p in members(set, count) {
        let (_, _, o, len) = entry(b.0, tables, format, p);
        if let Some(bm) = b.get(bits + o..bits + o + len) {
            f(bm);
        }
    }
}

/// Resource bytes gathered into RES_DATA records of at most `chunk` bytes.
struct Chunker {
    id: u16,
    chunk: usize,
    at: u32,
    n: usize,
    buf: Arr<u8, ROW_CHUNK>,
}

impl Chunker {
    fn new(id: u16, chunk: usize) -> Chunker {
        Chunker {
            id,
            chunk: chunk.min(ROW_CHUNK),
            at: 0,
            n: 0,
            buf: Arr([0; ROW_CHUNK]),
        }
    }

    fn push(&mut self, out: &mut Out, mut b: &[u8]) {
        while !b.is_empty() {
            let take = (self.chunk - self.n).min(b.len());
            for (d, s) in self.buf[self.n..self.n + take].iter_mut().zip(b) {
                *d = *s;
            }
            self.n += take;
            b = at(b, take..);
            if self.n == self.chunk {
                self.finish(out);
            }
        }
    }

    fn finish(&mut self, out: &mut Out) {
        if self.n == 0 {
            return;
        }
        out.put(&vd::Record::ResData {
            id: self.id,
            offset: self.at,
            bytes: &self.buf[..self.n],
        });
        self.at += self.n as u32;
        self.n = 0;
    }
}

/// Glyphs one GLYPHS record is built from here.
const RUN: usize = 64;

/// Bytes of a picture's pixels handed on at a time.
const ROW_CHUNK: usize = 1024;

/// Picture `p`'s pixels as straight RGBA8, rows top to bottom, handed to
/// `f` at most `buf.len()` bytes at a time.
fn picture_rgba(p: &Picture, mut f: impl FnMut(&[u8]), buf: &mut Arr<u8, ROW_CHUNK>) {
    let mut n = 0;
    for y in 0..p.h {
        let runs = p.row(y);
        let (mut at, mut x) = (0usize, 0usize);
        let mut base = [0u8; 3];
        while x < p.w {
            let Some(&t) = runs.get(at) else {
                return;
            };
            let count = (t & 0x7F) as usize + 1;
            let px = if t & 0x80 != 0 {
                let a = runs.get(at + 1).copied().unwrap_or(0);
                at += 2;
                [base[0], base[1], base[2], a]
            } else {
                let Some(q) = runs.get(at + 1..at + 5) else {
                    return;
                };
                let pre = [q[0], q[1], q[2], q[3]];
                base = run_base(pre);
                at += 5;
                [base[0], base[1], base[2], pre[3]]
            };
            for _ in 0..count.min(p.w - x) {
                let px = if px[3] == 0 { [0; 4] } else { px };
                for b in px {
                    buf[n] = b;
                    n += 1;
                }
                if n == ROW_CHUNK {
                    f(&buf[..]);
                    n = 0;
                }
            }
            x += count;
        }
    }
    if n > 0 {
        f(&buf[..n]);
    }
}

/// Circular corner radii in whole pixels, in fx.
fn round_radii(r: [u8; 4]) -> vd::Radii {
    let [a, b, c, d] = r;
    grown_radii([[a; 2], [b; 2], [c; 2], [d; 2]], 0)
}

/// Corner radii across and down in whole pixels, in fx, each that is not
/// 0 grown by `g`.
#[inline(never)]
fn grown_radii(r: [[u8; 2]; 4], g: i32) -> vd::Radii {
    // Written out: an array `map` costs a `drain_array_with` of its own.
    let mut o = [[0; 2]; 4];
    #[allow(
        clippy::needless_range_loop,
        reason = "fixed bounds index both corner arrays with no iterator adapter (smaller than a map or zip)"
    )]
    for i in 0..4 {
        for j in 0..2 {
            let v = r[i][j];
            if v != 0 {
                o[i][j] = v as i32 * FX + g;
            }
        }
    }
    vd::Radii(o)
}

fn rect(r: Rect) -> vd::Rect {
    vd::Rect {
        x: r.x,
        y: r.y,
        w: r.w.max(0),
        h: r.h.max(0),
    }
}

fn colour(c: Rgba) -> vd::Colour {
    [c.0, c.1, c.2, c.3]
}

/// PAINT `p` (`draw::PaintDef`), its space placed at `(ox, oy)` fx: what
/// the records flagged `paint` after it take.
pub fn put_paint(out: &mut Out, p: &PaintDef, ox: i32, oy: i32) {
    let mut bytes = [0u8; PAINT_STOPS * vd::PAINT_STOP];
    let n = (p.n as usize).min(PAINT_STOPS);
    for (e, &(offset, c)) in bytes.chunks_exact_mut(vd::PAINT_STOP).zip(&p.stops[..n]) {
        put(
            e,
            0,
            &vd::stop_entry(&vd::Stop {
                offset,
                kind: vd::STOP_RGBA,
                index: 0,
                colour: c,
            }),
        );
    }
    let g = p.geo;
    let geometry = match p.kind {
        vd::PAINT_RADIAL => vd::Geometry::Radial {
            cx0: g[0],
            cy0: g[1],
            r0: g[2],
            cx1: g[3],
            cy1: g[4],
            r1: g[5],
        },
        vd::PAINT_SWEEP => vd::Geometry::Sweep {
            cx: g[0],
            cy: g[1],
            start: g[2],
            end: g[3],
        },
        #[cfg(feature = "raster")]
        vd::PAINT_PATTERN => vd::Geometry::Pattern {
            res: g[0] as u16,
            filter: g[1] as u8,
            tile: vd::PRect {
                x: 0,
                y: 0,
                w: g[2] as u16,
                h: g[3] as u16,
            },
        },
        _ => vd::Geometry::Linear {
            x0: g[0],
            y0: g[1],
            x1: g[2],
            y1: g[3],
        },
    };
    let transform = vd::Transform {
        a: p.m[0],
        b: p.m[1],
        c: p.m[2],
        d: p.m[3],
        tx: ox.saturating_add(p.at[0]),
        ty: oy.saturating_add(p.at[1]),
    };
    if let Some(paint) = vd::Paint::new(
        p.extend,
        p.premul,
        transform,
        geometry,
        &bytes[..n * vd::PAINT_STOP],
    ) {
        out.put(&vd::Record::Paint(paint));
    }
}

/// Whether `clip` holds all of `r`.
fn holds(clip: Rect, r: Rect) -> bool {
    clip.x <= r.x && clip.y <= r.y && clip.x + clip.w >= r.x + r.w && clip.y + clip.h >= r.y + r.h
}

/// Write `draw` under `clip`, wrapped only when the clip cuts `r`.
fn clipped(out: &mut Out, clip: Rect, r: Rect, draw: impl FnOnce(&mut Out)) {
    if holds(clip, r) {
        draw(out);
        return;
    }
    out.put(&vd::Record::Save);
    out.put(&vd::Record::ClipRect(rect(clip)));
    draw(out);
    out.put(&vd::Record::Restore);
}

/// One record, as `clipped` draws: one function for every op that draws
/// one, rather than a copy for each.
#[inline(never)]
fn clipped_put(out: &mut Out, clip: Rect, r: Rect, record: &vd::Record) {
    clipped(out, clip, r, |out| out.put(record));
}

/// A pixmap of `w` x `h` into `r` snapped, within `clip` snapped, as the
/// rasteriser draws images and pictures.
fn pixmap(out: &mut Out, id: usize, filter: u8, w: i32, h: i32, r: Rect, clip: Rect) {
    if w <= 0 || h <= 0 {
        return;
    }
    let (r, clip) = (r.snapped(), clip.snapped());
    if r.w <= 0 || r.h <= 0 {
        return;
    }
    clipped_put(
        out,
        clip,
        r,
        &vd::Record::Pixmap {
            id: id as u16,
            filter,
            src: vd::PRect {
                x: 0,
                y: 0,
                w: w as u16,
                h: h as u16,
            },
            dst: rect(r),
        },
    );
}
