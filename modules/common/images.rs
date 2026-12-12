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
//! Self-contained (no `super::` imports), like `model.rs`, so a producer in
//! another project mounts it from `prism-common`.

pub const MSG_IMAGE: u32 = fnv(b"model.image");

// Indexing through one cold fault (`fixed.rs`), mounted here as
// `model.rs` mounts it, so this file stays self-contained.
#[allow(
    clippy::duplicate_mod,
    reason = "fixed.rs is generic types only; images.rs mounts its own copy so a producer mounts this file alone"
)]
#[path = "fixed.rs"]
pub mod fixed;
use fixed::Arr;

/// Bytes of pixels one message carries at most.
pub const CHUNK: usize = 4096;
/// Header before the pixels in a `model.image` payload.
pub const HEADER: usize = 12;

// The capacities follow the build's tier profile, as
// `model.rs`'s do: `profile.rs` and `tier.rs` sit beside this file and
// import nothing else, so mounting them here keeps it self-contained.
#[allow(
    clippy::duplicate_mod,
    reason = "profile.rs is consts only; images.rs mounts its own copy beside model.rs's so this file stays self-contained"
)]
#[path = "profile.rs"]
pub mod profile;
#[allow(
    clippy::duplicate_mod,
    reason = "tier.rs selects only the build tier's consts; mounted here beside model.rs's copy so images.rs stands alone"
)]
#[path = "tier.rs"]
pub mod tier;

/// Images held, and the longest side of one: the build's profile's.
pub const MAX_IMAGES: usize = tier::ACTIVE.max_images;
pub const MAX_SIDE: usize = tier::ACTIVE.image_side;

const SLOT_BYTES: usize = MAX_SIDE * MAX_SIDE * 2;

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

pub struct Images {
    keys: Arr<u32, MAX_IMAGES>,
    w: Arr<u16, MAX_IMAGES>,
    h: Arr<u16, MAX_IMAGES>,
    filled: Arr<u32, MAX_IMAGES>,
    /// Order slots were started in, for reuse.
    age: Arr<u32, MAX_IMAGES>,
    clock: u32,
    data: Arr<[u8; SLOT_BYTES], MAX_IMAGES>,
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

impl Default for Images {
    fn default() -> Images {
        Images::new()
    }
}

impl Images {
    pub const fn new() -> Images {
        Images {
            keys: Arr([0; MAX_IMAGES]),
            w: Arr([0; MAX_IMAGES]),
            h: Arr([0; MAX_IMAGES]),
            filled: Arr([0; MAX_IMAGES]),
            age: Arr([0; MAX_IMAGES]),
            clock: 0,
            data: Arr([[0; SLOT_BYTES]; MAX_IMAGES]),
            held: Arr([(0, 0, 0, core::ptr::null()); MAX_HELD]),
        }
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
        (0..MAX_IMAGES).find(|&i| self.keys[i] == key)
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
        let len = self.w[i] as u32 * self.h[i] as u32 * 2;
        if len == 0 || self.filled[i] < len {
            return None;
        }
        Some(Image {
            w: self.w[i] as i32,
            h: self.h[i] as i32,
            px: fixed::at(&self.data[i], ..len as usize),
            rgba: false,
        })
    }

    /// Store pixels at `offset` of image `key`, sized `w` x `h`. Returns
    /// whether the image is now complete.
    pub fn put(&mut self, key: u32, w: usize, h: usize, offset: usize, bytes: &[u8]) -> bool {
        if key == 0 || w == 0 || h == 0 || w > MAX_SIDE || h > MAX_SIDE {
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
                let i = found.unwrap_or_else(|| {
                    (0..MAX_IMAGES)
                        .find(|&i| self.keys[i] == 0)
                        .unwrap_or_else(|| {
                            let mut oldest = 0;
                            for i in 1..MAX_IMAGES {
                                if self.age[i] < self.age[oldest] {
                                    oldest = i;
                                }
                            }
                            oldest
                        })
                });
                self.clock = self.clock.wrapping_add(1);
                self.keys[i] = key;
                self.w[i] = w as u16;
                self.h[i] = h as u16;
                self.filled[i] = 0;
                self.age[i] = self.clock;
                i
            }
        };
        if self.w[i] as usize != w || self.h[i] as usize != h || offset >= len {
            return false;
        }
        let n = bytes.len().min(len - offset);
        fixed::at_mut(&mut self.data[i], offset..offset + n).copy_from_slice(&bytes[..n]);
        // Chunks arrive in order; `filled` is the high-water mark.
        self.filled[i] = self.filled[i].max((offset + n) as u32);
        self.filled[i] as usize >= len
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
