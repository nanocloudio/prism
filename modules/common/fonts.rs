//! The glyph packs a module draws text with: read in place where the
//! node image holds them (`fluxor_rt::asset`, on a microcontroller), else
//! loaded through the FS contract into the module's heap.
//!
//! The `fonts` param names them, comma-separated: files on Linux,
//! `asset://<name>` in the browser. Their order is the order the document was
//! compiled against; the document image records each one's digest, and the
//! session refuses packs that differ.

use super::abi::contracts::glyph_pack as gp;
use super::abi::contracts::storage::fs;
use super::abi::kernel_abi::answer;
use super::abi::SyscallTable;
use super::draw::Arr;

/// Most faces a document uses, and the longest `fonts` param: the build's.
pub const MAX_FACES: usize = super::built::FACES;
pub const MAX_FONTS_PARAM: usize = super::built::FONTS_PARAM;
const CHUNK: usize = 16 * 1024;

/// The glyph formats this build draws, a bit a `glyph_pack` format:
/// coverage strikes (`a1`, `a8`) and colour bitmap strikes (`rgba8`) everywhere, colour glyphs that are pictures (`picture`, COLR)
/// where the build draws them (`run_pictures`). A pack in another format
/// is refused as it loads (the compiler refuses the document first).
pub const GLYPH_FORMATS: u8 = (1 << gp::FORMAT_A1)
    | (1 << gp::FORMAT_A8)
    | (1 << gp::FORMAT_RGBA8)
    | if super::built::has(super::caps::CAP_RUN_PICTURES) {
        1 << gp::FORMAT_PICTURE
    } else {
        0
    };

/// A pack, parsed, when this build draws its format.
fn drawable(bytes: &'static [u8]) -> Option<gp::Pack<'static>> {
    gp::Pack::parse(bytes).filter(|p| GLYPH_FORMATS & (1 << p.format) != 0)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Load {
    Pending,
    /// Every pack is loaded and well formed.
    Done,
    /// A pack could not be opened or read, did not fit, or is malformed:
    /// which one.
    Failed(u8),
}

#[repr(C)]
pub struct Fonts {
    param: Arr<u8, MAX_FONTS_PARAM>,
    param_len: usize,
    count: usize,
    /// Each pack's bytes in the heap.
    ptr: Arr<*mut u8, MAX_FACES>,
    len: Arr<usize, MAX_FACES>,
    cap: Arr<usize, MAX_FACES>,
    /// Each pack, parsed once it is whole.
    parsed: Arr<Option<gp::Pack<'static>>, MAX_FACES>,
    /// Loading: which pack, and its file.
    at: usize,
    fd: i32,
    state: u8,
}

const ST_IDLE: u8 = 0;
const ST_OPEN: u8 = 1;
const ST_DONE: u8 = 2;
const ST_FAILED: u8 = 3;

impl Fonts {
    /// Set the `fonts` param.
    pub fn set_param(&mut self, p: &[u8]) {
        let n = p.len().min(MAX_FONTS_PARAM);
        self.param[..n].copy_from_slice(&p[..n]);
        self.param_len = n;
        self.fd = -1;
    }

    /// Append a chunk of the `fonts` param: a module declaring it
    /// `str_chunked` (a param past one 255-byte TLV entry arrives in
    /// several) appends each, in order. Past `MAX_FONTS_PARAM` is refused
    /// at build by the param's declared `max`.
    pub fn append_param(&mut self, p: &[u8]) {
        let at = self.param_len;
        let n = p.len().min(MAX_FONTS_PARAM - at);
        self.param[at..at + n].copy_from_slice(&p[..n]);
        self.param_len = at + n;
        self.fd = -1;
    }

    /// The param as set.
    pub fn param(&self) -> &[u8] {
        &self.param[..self.param_len]
    }

    /// The `k`th path in the param.
    fn path(&self, k: usize) -> Option<&[u8]> {
        self.param[..self.param_len]
            .split(|&c| c == b',')
            .map(|s| {
                let mut s = s;
                while let [b' ', rest @ ..] = s {
                    s = rest;
                }
                while let [rest @ .., b' '] = s {
                    s = rest;
                }
                s
            })
            .filter(|s| !s.is_empty())
            .nth(k)
    }

    /// The number of packs the param names.
    pub fn named(&self) -> usize {
        (0..MAX_FACES)
            .take_while(|&k| self.path(k).is_some())
            .count()
    }

    /// Read on. Call each step until it is not `Pending`.
    pub fn poll(&mut self, sys: &SyscallTable) -> Load {
        loop {
            match self.state {
                ST_DONE => return Load::Done,
                ST_FAILED => return Load::Failed(self.at as u8),
                ST_IDLE => {
                    let Some(path) = self.path(self.at) else {
                        self.count = self.at;
                        self.state = ST_DONE;
                        return Load::Done;
                    };
                    if self.at >= MAX_FACES {
                        self.state = ST_FAILED;
                        continue;
                    }
                    // A pack the node image keeps readable: parsed where
                    // it is, nothing read or held.
                    match unsafe { fluxor_rt::asset::open(sys, path) } {
                        Ok(fluxor_rt::asset::Asset::InPlace(bytes)) => {
                            match drawable(bytes) {
                                Some(pack) => {
                                    self.parsed[self.at] = Some(pack);
                                    self.at += 1;
                                }
                                None => self.state = ST_FAILED,
                            }
                            continue;
                        }
                        Ok(fluxor_rt::asset::Asset::Fs(_)) => {}
                        // A program this target cannot hand over in place.
                        _ => {
                            self.state = ST_FAILED;
                            continue;
                        }
                    }
                    let mut p = [0u8; 256];
                    let n = path.len().min(p.len() - 1);
                    super::draw::fixed::put(&mut p, 0, super::draw::fixed::at(path, ..n));
                    let fd = unsafe {
                        (sys.provider_call)(
                            -1,
                            fs::OPEN,
                            p.as_mut_ptr(),
                            n,
                            core::ptr::null_mut(),
                            0,
                        )
                    };
                    if pending(fd) {
                        return Load::Pending;
                    }
                    if fd < 0 {
                        self.state = ST_FAILED;
                        continue;
                    }
                    self.fd = fd;
                    let mut st = [0u8; fs::stat::LEN];
                    let r = unsafe {
                        (sys.provider_call)(
                            fd,
                            fs::STAT,
                            st.as_mut_ptr(),
                            st.len(),
                            core::ptr::null_mut(),
                            0,
                        )
                    };
                    let size = match fs::Stat::decode(&st) {
                        Some(stat) if r == 0 => stat.size as usize,
                        _ => 0,
                    };
                    let cap = size.max(CHUNK) + CHUNK;
                    let buf = unsafe { (sys.heap_alloc)(cap as u32) };
                    if buf.is_null() {
                        self.close(sys);
                        self.state = ST_FAILED;
                        continue;
                    }
                    self.ptr[self.at] = buf;
                    self.cap[self.at] = cap;
                    self.len[self.at] = 0;
                    self.state = ST_OPEN;
                }
                _ => {
                    let k = self.at;
                    if self.len[k] + CHUNK > self.cap[k] {
                        let cap = self.cap[k] * 2;
                        let p = unsafe { (sys.heap_realloc)(self.ptr[k], cap as u32) };
                        if p.is_null() {
                            self.close(sys);
                            self.state = ST_FAILED;
                            continue;
                        }
                        self.ptr[k] = p;
                        self.cap[k] = cap;
                    }
                    let r = unsafe {
                        (sys.provider_call)(
                            self.fd,
                            fs::READ,
                            core::ptr::null_mut(),
                            0,
                            self.ptr[k].add(self.len[k]),
                            CHUNK,
                        )
                    };
                    if pending(r) {
                        return Load::Pending;
                    }
                    if r < 0 {
                        self.close(sys);
                        self.state = ST_FAILED;
                        continue;
                    }
                    if r > 0 {
                        self.len[k] += r as usize;
                        continue;
                    }
                    self.close(sys);
                    // SAFETY: the heap block lives as long as the module
                    // instance and is never written again.
                    let bytes = unsafe { core::slice::from_raw_parts(self.ptr[k], self.len[k]) };
                    self.parsed[k] = drawable(bytes);
                    if self.parsed[k].is_none() {
                        self.state = ST_FAILED;
                        continue;
                    }
                    self.at += 1;
                    self.state = ST_IDLE;
                }
            }
        }
    }

    fn close(&mut self, sys: &SyscallTable) {
        if self.fd >= 0 {
            unsafe {
                (sys.provider_call)(
                    self.fd,
                    fs::CLOSE,
                    core::ptr::null_mut(),
                    0,
                    core::ptr::null_mut(),
                    0,
                )
            };
        }
        self.fd = -1;
    }

    /// How many packs are loaded.
    pub fn count(&self) -> usize {
        self.count
    }

    /// Pack `k`, read in place.
    pub fn pack(&self, k: usize) -> Option<gp::Pack<'static>> {
        *self.parsed.get(k)?
    }

    /// Every loaded pack, by face.
    pub fn packs(&self) -> &[Option<gp::Pack<'static>>; MAX_FACES] {
        &self.parsed.0
    }
}

/// Whether an FS answer is "not yet": the provider wakes the caller when
/// it has moved.
fn pending(r: i32) -> bool {
    r == answer::RETRY || r == answer::BUSY || r == answer::IN_PROGRESS
}
