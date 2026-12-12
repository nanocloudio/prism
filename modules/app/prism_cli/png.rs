//! PNG decoding for `prism diff`: a file's bytes to RGBA8
//! pixels, exactly. Spectra's image decoder answers RGB565 (a raster for a
//! display), which loses what a pixel diff compares, so the CLI reads its
//! goldens itself.
//!
//! Read: 8-bit greyscale, RGB, palette (with `tRNS`), greyscale with alpha
//! and RGBA, not interlaced; the zlib stream of the `IDAT` chunks inflated
//! (RFC 1950, 1951) and each row unfiltered (PNG §9). Refused with a
//! reason: other bit depths, Adam7 interlacing, a malformed stream. Chunk
//! CRCs and the Adler-32 are not checked: a diff reads its own goldens.

/// Why a file was not read.
pub type Why = &'static [u8];

/// A PNG's header: its size and how its rows are laid out.
#[derive(Clone, Copy)]
pub struct Info {
    pub w: usize,
    pub h: usize,
    /// Colour type (0, 2, 3, 4, 6) and the bytes of a pixel.
    color: u8,
    bpp: usize,
}

impl Info {
    /// The bytes the rows inflate to: each row's filter byte and pixels.
    pub fn raw_len(&self) -> usize {
        self.h * (1 + self.w * self.bpp)
    }
}

fn be32(b: &[u8], at: usize) -> usize {
    (b[at] as usize) << 24
        | (b[at + 1] as usize) << 16
        | (b[at + 2] as usize) << 8
        | b[at + 3] as usize
}

/// Chunk types, as `be32` reads them.
const IHDR: usize = 0x4948_4452;
const PLTE: usize = 0x504C_5445;
const TRNS: usize = 0x7452_4E53;
const IDAT: usize = 0x4944_4154;
const IEND: usize = 0x4945_4E44;

/// Each chunk of `png`: its offset, type and data, until `f` says stop
/// (true).
fn chunks(png: &[u8], mut f: impl FnMut(usize, usize, &[u8]) -> bool) -> Result<(), Why> {
    let mut at = 8;
    while at + 12 <= png.len() {
        let n = be32(png, at);
        let end = at + 12 + n;
        if end > png.len() {
            return Err(b"a chunk runs past the end of the file");
        }
        if f(at, be32(png, at + 4), &png[at + 8..at + 8 + n]) {
            return Ok(());
        }
        at = end;
    }
    Err(b"the file ends before IEND")
}

/// The header of `png`.
pub fn info(png: &[u8]) -> Result<Info, Why> {
    if png.len() < 33
        || be32(png, 0) != 0x8950_4E47
        || be32(png, 4) != 0x0D0A_1A0A
        || be32(png, 12) != IHDR
    {
        return Err(b"not a PNG file");
    }
    let (w, h, depth, color) = (be32(png, 16), be32(png, 20), png[24], png[25]);
    let ch = match color {
        0 | 3 => 1,
        2 => 3,
        4 => 2,
        6 => 4,
        _ => return Err(b"an unknown PNG colour type"),
    };
    if depth != 8 {
        return Err(b"a PNG of other than 8 bits a channel is not read");
    }
    if png[28] != 0 {
        return Err(b"an interlaced PNG is not read");
    }
    if w == 0 || h == 0 {
        return Err(b"a PNG with no pixels");
    }
    Ok(Info {
        w,
        h,
        color,
        bpp: ch,
    })
}

/// Decode `png` (whose header is `i`) into `out`, RGBA8, `i.w * i.h * 4`
/// bytes, using `raw` (`i.raw_len()` bytes) for its inflated rows.
pub fn decode(png: &[u8], i: &Info, raw: &mut [u8], out: &mut [u8]) -> Result<(), Why> {
    let mut plte = [[0u8, 0, 0, 255]; 256];
    let mut z = Inflate {
        out: raw,
        len: 0,
        src: png,
        at: 0,
        end: 0,
        next: 8,
        bits: 0,
        nbits: 0,
    };
    let mut err: Option<Why> = None;
    // The palette and its alpha first, then the stream across the IDATs.
    chunks(png, |at, t, d| {
        match t {
            PLTE => {
                for (k, c) in d.chunks_exact(3).take(256).enumerate() {
                    plte[k] = [c[0], c[1], c[2], 255];
                }
            }
            TRNS if i.color == 3 => {
                for (k, &a) in d.iter().take(256).enumerate() {
                    plte[k][3] = a;
                }
            }
            IDAT => {
                z.next = at;
                return true;
            }
            IEND => {
                err = Some(b"a PNG with no IDAT");
                return true;
            }
            _ => {}
        }
        false
    })?;
    if let Some(e) = err {
        return Err(e);
    }
    z.zlib()?;
    if z.len != i.raw_len() {
        return Err(b"the PNG's pixel data is not as long as its header says");
    }
    unfilter(raw, i)?;
    let stride = 1 + i.w * i.bpp;
    for y in 0..i.h {
        let row = &raw[y * stride + 1..(y + 1) * stride];
        let o = &mut out[y * i.w * 4..(y + 1) * i.w * 4];
        for x in 0..i.w {
            let p = &row[x * i.bpp..(x + 1) * i.bpp];
            let px = match i.color {
                0 => [p[0], p[0], p[0], 255],
                2 => [p[0], p[1], p[2], 255],
                3 => plte[p[0] as usize],
                4 => [p[0], p[0], p[0], p[1]],
                _ => [p[0], p[1], p[2], p[3]],
            };
            o[x * 4..x * 4 + 4].copy_from_slice(&px);
        }
    }
    Ok(())
}

/// Undo each row's filter in place (PNG §9.2).
fn unfilter(raw: &mut [u8], i: &Info) -> Result<(), Why> {
    let (bpp, stride) = (i.bpp, 1 + i.w * i.bpp);
    for y in 0..i.h {
        let at = y * stride;
        let f = raw[at];
        for x in 0..stride - 1 {
            let k = at + 1 + x;
            let a = if x >= bpp { raw[k - bpp] as i32 } else { 0 };
            let b = if y > 0 { raw[k - stride] as i32 } else { 0 };
            let c = if y > 0 && x >= bpp {
                raw[k - stride - bpp] as i32
            } else {
                0
            };
            let add = match f {
                0 => 0,
                1 => a,
                2 => b,
                3 => (a + b) >> 1,
                4 => {
                    let p = a + b - c;
                    let (pa, pb, pc) = ((p - a).abs(), (p - b).abs(), (p - c).abs());
                    if pa <= pb && pa <= pc {
                        a
                    } else if pb <= pc {
                        b
                    } else {
                        c
                    }
                }
                _ => return Err(b"an unknown PNG row filter"),
            };
            raw[k] = raw[k].wrapping_add(add as u8);
        }
    }
    Ok(())
}

/// A Huffman code (RFC 1951 §3.2.2): the codes of each length, and the
/// symbols in code order.
struct Huff {
    count: [u16; 16],
    sym: [u16; 288],
}

impl Huff {
    fn new(lens: &[u8]) -> Huff {
        let mut h = Huff {
            count: [0; 16],
            sym: [0; 288],
        };
        for &l in lens {
            h.count[l as usize] += 1;
        }
        h.count[0] = 0;
        let mut offs = [0u16; 16];
        for l in 1..16 {
            offs[l] = offs[l - 1] + h.count[l - 1];
        }
        for (s, &l) in lens.iter().enumerate() {
            if l != 0 {
                h.sym[offs[l as usize] as usize] = s as u16;
                offs[l as usize] += 1;
            }
        }
        h
    }
}

/// An inflater reading the zlib stream that runs across the IDAT chunks of
/// `src` into `out`.
struct Inflate<'a> {
    out: &'a mut [u8],
    len: usize,
    src: &'a [u8],
    /// The IDAT chunk being read: its data `at..end`; `next`, the next
    /// chunk's offset.
    at: usize,
    end: usize,
    next: usize,
    bits: u32,
    nbits: u32,
}

const BAD: Why = b"the PNG's compressed data is malformed";

impl Inflate<'_> {
    fn byte(&mut self) -> Result<u32, Why> {
        while self.at >= self.end {
            // The next IDAT's data; another chunk ends the stream.
            let n = self.next;
            if n + 12 > self.src.len() || be32(self.src, n + 4) != IDAT {
                return Err(BAD);
            }
            let len = be32(self.src, n);
            self.at = n + 8;
            self.end = (n + 8 + len).min(self.src.len());
            self.next = n + 12 + len;
        }
        self.at += 1;
        Ok(self.src[self.at - 1] as u32)
    }

    fn need(&mut self, n: u32) -> Result<u32, Why> {
        while self.nbits < n {
            self.bits |= self.byte()? << self.nbits;
            self.nbits += 8;
        }
        let v = self.bits & ((1u32 << n) - 1);
        self.bits >>= n;
        self.nbits -= n;
        Ok(v)
    }

    fn decode(&mut self, h: &Huff) -> Result<u16, Why> {
        let (mut code, mut first, mut index) = (0i32, 0i32, 0i32);
        for l in 1..16 {
            code |= self.need(1)? as i32;
            let count = h.count[l] as i32;
            if code - count < first {
                return Ok(h.sym[(index + (code - first)) as usize]);
            }
            index += count;
            first += count;
            first <<= 1;
            code <<= 1;
        }
        Err(BAD)
    }

    fn put(&mut self, b: u8) -> Result<(), Why> {
        let slot = self.out.get_mut(self.len).ok_or(BAD)?;
        *slot = b;
        self.len += 1;
        Ok(())
    }

    /// The zlib header, then every block.
    fn zlib(&mut self) -> Result<(), Why> {
        let (cmf, flg) = (self.byte()?, self.byte()?);
        if cmf & 15 != 8 || (cmf << 8 | flg).checked_rem(31).unwrap_or(1) != 0 || flg & 32 != 0 {
            return Err(BAD);
        }
        loop {
            let last = self.need(1)?;
            match self.need(2)? {
                0 => self.stored()?,
                1 => {
                    let mut l = [0u8; 288];
                    for (k, v) in l.iter_mut().enumerate() {
                        *v = match k {
                            0..=143 => 8,
                            144..=255 => 9,
                            256..=279 => 7,
                            _ => 8,
                        };
                    }
                    let d = [5u8; 30];
                    self.codes(&Huff::new(&l), &Huff::new(&d))?;
                }
                2 => self.dynamic()?,
                _ => return Err(BAD),
            }
            if last == 1 {
                return Ok(());
            }
        }
    }

    fn stored(&mut self) -> Result<(), Why> {
        self.bits = 0;
        self.nbits = 0;
        let n = self.byte()? | self.byte()? << 8;
        let nn = self.byte()? | self.byte()? << 8;
        if n != !nn & 0xFFFF {
            return Err(BAD);
        }
        for _ in 0..n {
            let b = self.byte()? as u8;
            self.put(b)?;
        }
        Ok(())
    }

    fn dynamic(&mut self) -> Result<(), Why> {
        const ORDER: [u8; 19] = [
            16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15,
        ];
        let nlen = self.need(5)? as usize + 257;
        let ndist = self.need(5)? as usize + 1;
        let ncode = self.need(4)? as usize + 4;
        if nlen > 286 || ndist > 30 {
            return Err(BAD);
        }
        let mut lens = [0u8; 320];
        for &o in ORDER.iter().take(ncode) {
            lens[o as usize] = self.need(3)? as u8;
        }
        let lencode = Huff::new(&lens[..19]);
        let mut k = 0;
        while k < nlen + ndist {
            let sym = self.decode(&lencode)?;
            if sym < 16 {
                lens[k] = sym as u8;
                k += 1;
                continue;
            }
            let (v, rep) = match sym {
                16 if k > 0 => (lens[k - 1], 3 + self.need(2)?),
                17 => (0, 3 + self.need(3)?),
                18 => (0, 11 + self.need(7)?),
                _ => return Err(BAD),
            };
            for _ in 0..rep {
                *lens.get_mut(k).filter(|_| k < nlen + ndist).ok_or(BAD)? = v;
                k += 1;
            }
        }
        let l = Huff::new(&lens[..nlen]);
        let d = Huff::new(&lens[nlen..nlen + ndist]);
        self.codes(&l, &d)
    }

    fn codes(&mut self, l: &Huff, d: &Huff) -> Result<(), Why> {
        const LBASE: [u16; 29] = [
            3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99,
            115, 131, 163, 195, 227, 258,
        ];
        const LEXT: [u8; 29] = [
            0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
        ];
        const DBASE: [u16; 30] = [
            1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025,
            1537, 2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
        ];
        const DEXT: [u8; 30] = [
            0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12,
            12, 13, 13,
        ];
        loop {
            let sym = self.decode(l)? as usize;
            if sym < 256 {
                self.put(sym as u8)?;
                continue;
            }
            if sym == 256 {
                return Ok(());
            }
            let s = sym - 257;
            if s >= 29 {
                return Err(BAD);
            }
            let n = LBASE[s] as usize + self.need(LEXT[s] as u32)? as usize;
            let ds = self.decode(d)? as usize;
            if ds >= 30 {
                return Err(BAD);
            }
            let dist = DBASE[ds] as usize + self.need(DEXT[ds] as u32)? as usize;
            if dist > self.len {
                return Err(BAD);
            }
            for _ in 0..n {
                let b = self.out[self.len - dist];
                self.put(b)?;
            }
        }
    }
}
