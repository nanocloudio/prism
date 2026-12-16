//! Images an application gives a document: the store, the wire messages,
//! and sampling.
//!
//! Images are RGB565 little-endian, at most `MAX_SIDE` pixels a side, and
//! keyed by a u32 the document binds (for the album browser,
//! `album_browser_model::cover_key`). They travel outside the model's
//! snapshots, since they are large and change rarely: a producer sends an
//! image once, in chunks, and again only when it changes. `model.reset`
//! leaves them alone.
//!
//! # Message
//!
//! | Message | Payload |
//! |---|---|
//! | `model.image` | `[key u32][w u16][h u16][offset u32][RGB565 LE bytes]` |
//!
//! A chunk at offset 0 starts the image afresh at `w` x `h`; later chunks
//! fill it in. The image is drawn once every byte has arrived. When the
//! store is full, the slot least recently started is reused.
//!
//! Imports `model.rs` alone, mounted beside it, so a producer in another
//! project mounts the two from `prism-common`.

pub const MSG_IMAGE: u32 = fnv(b"model.image");

// Indexing through one cold fault (`fixed.rs`), mounted here as
// `model.rs` mounts it.
#[allow(
    clippy::duplicate_mod,
    reason = "fixed.rs is generic types only; images.rs mounts its own copy as every file that indexes does"
)]
#[path = "fixed.rs"]
pub mod fixed;
use fixed::Arr;

/// Bytes of pixels one message carries at most.
pub const CHUNK: usize = 4096;
/// Header before the pixels in a `model.image` payload.
pub const HEADER: usize = 12;

// The capacities and the tables they size are `model.rs`'s: a producer
// mounts the two files side by side.
use super::model::profile::{CAPACITIES, C_IMAGES, C_IMAGE_SIDE};
use super::model::tables::{Block, Table};
use super::model::tier;

/// Bytes of an image `side` pixels a side.
pub const fn slot_bytes(side: usize) -> usize {
    side.saturating_mul(side).saturating_mul(2)
}

/// Document images (`<img src>`): decoded at natural size by a
/// provider the graph wires, as straight-alpha RGBA8, and held by the
/// session in blocks of its own heap (`Images::hold`), apart from the
/// application's slots. At most `MAX_HELD` at once, and `RASTER_BYTES` of
/// pixels in all: the budget a tier that rasterises gives them (a panel,
/// whose driver draws, decodes none). Their keys are `DOC_KEY` plus the
/// document's resource index (`raster_key`).
pub const MAX_HELD: usize = 8;
pub const RASTER_BYTES: usize = if tier::ACTIVE.rasterises { 8 << 20 } else { 0 };
pub const DOC_KEY: u32 = 0x5052_0000;

/// The key of the document image that is resource `k`.
pub const fn raster_key(k: usize) -> u32 {
    DOC_KEY + k as u32
}

const fn fnv(name: &[u8]) -> u32 {
    let mut h: u32 = 0x811c_9dc5;
    let mut i = 0;
    while i < name.len() {
        h ^= name[i] as u32;
        h = h.wrapping_mul(0x0100_0193);
        i += 1;
    }
    h
}

/// An application image held: its key (0: none), size, the bytes of it
/// received, and the order slots were started in, for reuse.
struct Slot {
    key: u32,
    filled: u32,
    age: u32,
    w: u16,
    h: u16,
}

pub struct Images {
    slots: Table<Slot>,
    clock: u32,
    /// The slots' pixels, `side * side * 2` bytes each.
    data: Table<u8>,
    side: usize,
    /// Document images: key, width, height and pixels (RGBA8, `w * h * 4`
    /// bytes at `px`, a block the holder owns); key 0 is a free entry.
    held: Arr<(u32, u16, u16, *const u8), MAX_HELD>,
}

/// One complete image, as the rasteriser samples it.
#[derive(Clone, Copy)]
pub struct Image<'a> {
    pub w: i32,
    pub h: i32,
    pub px: &'a [u8],
    /// Straight-alpha RGBA8 (a document image), not RGB565.
    pub rgba: bool,
}

impl Images {
    /// Bytes its tables take for each image, beside the pixels
    /// (`pixel_bytes`).
    pub const EACH: [u32; CAPACITIES] = {
        let mut e = [0; CAPACITIES];
        e[C_IMAGES] = core::mem::size_of::<Slot>() as u32;
        e
    };

    /// Bytes of the pixels of as many images as `holds` says, of the
    /// longest side it says.
    pub const fn pixel_bytes(holds: &[u32; CAPACITIES]) -> usize {
        slot_bytes(holds[C_IMAGE_SIDE] as usize).saturating_mul(holds[C_IMAGES] as usize)
    }

    /// Take its tables from `b`.
    pub fn carve(&mut self, b: &mut Block) {
        self.side = b.held(C_IMAGE_SIDE);
        b.fill(&mut self.slots, C_IMAGES);
        b.take(&mut self.data, Self::pixel_bytes(b.holds));
    }

    /// The longest side of an image held, in pixels.
    pub fn side(&self) -> usize {
        self.side
    }

    /// Hold document image `key`: `w` x `h` RGBA8 pixels at `px`, which
    /// stay valid until `release` hands them back. False when every entry
    /// is taken.
    pub fn hold(&mut self, key: u32, w: u16, h: u16, px: *const u8) -> bool {
        match self.held.iter_mut().find(|e| e.0 == 0) {
            Some(e) => {
                *e = (key, w, h, px);
                true
            }
            None => false,
        }
    }

    /// Give back every document image `keep` does not want: each one's
    /// pixels, for the holder to free. `keep` is given an image's key and
    /// size, and answers the key it is kept under (a new document's
    /// image of the same URL), or 0.
    pub fn release(
        &mut self,
        mut keep: impl FnMut(u32, u16, u16) -> u32,
        mut free: impl FnMut(*const u8),
    ) {
        for e in self.held.iter_mut() {
            if e.0 == 0 {
                continue;
            }
            e.0 = keep(e.0, e.1, e.2);
            if e.0 == 0 {
                free(e.3);
                *e = (0, 0, 0, core::ptr::null());
            }
        }
    }

    fn slot(&self, key: u32) -> Option<usize> {
        if key == 0 {
            return None;
        }
        self.slots.iter().position(|s| s.key == key)
    }

    /// The complete image with this key.
    pub fn get(&self, key: u32) -> Option<Image<'_>> {
        if let Some(&(_, w, h, px)) = self.held.iter().find(|e| key != 0 && e.0 == key) {
            let len = w as usize * h as usize * 4;
            return Some(Image {
                w: w as i32,
                h: h as i32,
                // SAFETY: `hold`'s caller keeps the block until `release`.
                px: unsafe { core::slice::from_raw_parts(px, len) },
                rgba: true,
            });
        }
        let i = self.slot(key)?;
        let s = &self.slots[i];
        let len = s.w as u32 * s.h as u32 * 2;
        if len == 0 || s.filled < len {
            return None;
        }
        let at = i * slot_bytes(self.side);
        Some(Image {
            w: s.w as i32,
            h: s.h as i32,
            px: &self.data[at..at + len as usize],
            rgba: false,
        })
    }

    /// Store pixels at `offset` of image `key`, sized `w` x `h`. Returns
    /// whether the image is now complete.
    pub fn put(&mut self, key: u32, w: usize, h: usize, offset: usize, bytes: &[u8]) -> bool {
        let side = self.side;
        if key == 0 || w == 0 || h == 0 || w > side || h > side {
            return false;
        }
        let len = w * h * 2;
        let i = match self.slot(key) {
            Some(i) if offset > 0 => i,
            found => {
                if offset > 0 {
                    return false;
                }
                // Start afresh: the same slot, a free one, or the oldest.
                let Some(i) = found
                    .or_else(|| self.slots.iter().position(|s| s.key == 0))
                    .or_else(|| (0..self.slots.len()).min_by_key(|&i| self.slots[i].age))
                else {
                    return false;
                };
                self.clock = self.clock.wrapping_add(1);
                self.slots[i] = Slot {
                    key,
                    filled: 0,
                    age: self.clock,
                    w: w as u16,
                    h: h as u16,
                };
                i
            }
        };
        let s = &mut self.slots[i];
        if s.w as usize != w || s.h as usize != h || offset >= len {
            return false;
        }
        let n = bytes.len().min(len - offset);
        let at = i * slot_bytes(side) + offset;
        self.data[at..at + n].copy_from_slice(&bytes[..n]);
        // Chunks arrive in order; `filled` is the high-water mark.
        s.filled = s.filled.max((offset + n) as u32);
        s.filled as usize >= len
    }

    /// Apply a `model.image` payload. Returns whether an image completed.
    pub fn apply(&mut self, p: &[u8]) -> bool {
        if p.len() < HEADER {
            return false;
        }
        let key = u32::from_le_bytes([p[0], p[1], p[2], p[3]]);
        let w = u16::from_le_bytes([p[4], p[5]]) as usize;
        let h = u16::from_le_bytes([p[6], p[7]]) as usize;
        let offset = u32::from_le_bytes([p[8], p[9], p[10], p[11]]) as usize;
        self.put(key, w, h, offset, &p[HEADER..])
    }
}

/// Encode the `model.image` chunk of image `key` (`w` x `h`, all of its
/// pixels in `px`) that starts at `offset` into `out`, which must hold
/// `HEADER + CHUNK` bytes. Returns the payload length and the next offset;
/// the image is sent once the next offset reaches `px.len()`.
pub fn encode_chunk(
    out: &mut [u8],
    key: u32,
    w: usize,
    h: usize,
    px: &[u8],
    offset: usize,
) -> (usize, usize) {
    let n = (px.len().saturating_sub(offset)).min(CHUNK);
    out[0..4].copy_from_slice(&key.to_le_bytes());
    out[4..6].copy_from_slice(&(w as u16).to_le_bytes());
    out[6..8].copy_from_slice(&(h as u16).to_le_bytes());
    out[8..12].copy_from_slice(&(offset as u32).to_le_bytes());
    out[HEADER..HEADER + n].copy_from_slice(&px[offset..offset + n]);
    (HEADER + n, offset + n)
}

/// An RGB565 pixel as 8-bit channels, expanded as the canvas sink expands
/// them (`v * 255 / max`).
#[inline]
fn rgb(px: &[u8], i: usize) -> (u32, u32, u32) {
    let v = u16::from_le_bytes([px[i * 2], px[i * 2 + 1]]) as u32;
    (
        (v >> 11) * 255 / 31,
        ((v >> 5) & 63) * 255 / 63,
        (v & 31) * 255 / 31,
    )
}

impl Image<'_> {
    /// The source pixel containing position `(u, v)` in 1/256 pixel.
    pub fn nearest(&self, u: i32, v: i32) -> (u8, u8, u8) {
        let x = ((u.max(0) >> 8) as usize).min(self.w as usize - 1);
        let y = ((v.max(0) >> 8) as usize).min(self.h as usize - 1);
        let (r, g, b) = rgb(self.px, y * self.w as usize + x);
        (r as u8, g as u8, b as u8)
    }

    /// The colour at source position `(u, v)` in 1/256 pixel, sampled
    /// bilinearly between pixel centres with edges clamped. Integer only,
    /// so every target gives the same bytes.
    pub fn sample(&self, u: i32, v: i32) -> (u8, u8, u8) {
        let u = (u - 128).max(0);
        let v = (v - 128).max(0);
        let x0 = ((u >> 8) as usize).min(self.w as usize - 1);
        let y0 = ((v >> 8) as usize).min(self.h as usize - 1);
        let x1 = (x0 + 1).min(self.w as usize - 1);
        let y1 = (y0 + 1).min(self.h as usize - 1);
        let fx = (u & 255) as u32;
        let fy = (v & 255) as u32;
        let w = self.w as usize;
        let (a, b, c, d) = (
            rgb(self.px, y0 * w + x0),
            rgb(self.px, y0 * w + x1),
            rgb(self.px, y1 * w + x0),
            rgb(self.px, y1 * w + x1),
        );
        let mix = |p: u32, q: u32, r: u32, s: u32| -> u8 {
            let top = p * (256 - fx) + q * fx;
            let bottom = r * (256 - fx) + s * fx;
            ((top * (256 - fy) + bottom * fy + 32768) >> 16) as u8
        };
        (
            mix(a.0, b.0, c.0, d.0),
            mix(a.1, b.1, c.1, d.1),
            mix(a.2, b.2, c.2, d.2),
        )
    }
}
