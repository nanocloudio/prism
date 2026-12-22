//! WPT reftest oracle (fixture PIC module).
//!
//! Reads a batch of reftest cases on `cases`, a line each, and answers a
//! verdict line per case on `report`, in order. A case is a list of
//! comparisons, each a pair of files and whether they must match or must
//! not, with the WPT `fuzzy` the pair allows. The driver
//! resolves `rel="match"` chains and per-reference `fuzzy` into that list.
//!
//! Each file is compiled by `prism_compile` running beside it as a service
//! as a session's document is compiled while it
//! runs: the oracle calls it over `exchange` (`call.rs`, `front_end.rs`),
//! `document.open` with the file's path on `compile`, and takes the
//! answer on `compiled`: the image as its body, or a failure's outcome
//! with the diagnostics. The graph sets the compiler up for the
//! build's capabilities, at device pixel ratio 1 and WPT's viewport, with the
//! WPT checkout as its `root` (`/fonts/ahem.css` resolves under it). Each
//! image is laid out on an 800 x 600 surface, WPT's reftest viewport;
//! painted; and drawn by Fluxor's rasteriser (`render.rs`) as 8-bit red,
//! green and blue, which is what is compared: exactly, or within the
//! pair's `fuzzy`. Compiler and renderer are two modules, as they are
//! beside a session (`prism_compile` as a service).
//!
//! Each file is compiled as written: WPT's metadata links
//! (`<link rel="help|author|reviewer|match|mismatch">`) carry nothing a
//! renderer draws, and the compiler admits them as HTML does.
//!
//! An SVG document (`.svg`, the svg suite)
//! is compiled through the SVG front end before the compiler
//! (`prism_svgdoc`, the graph's `svgdoc`) in the same 800 x 600 viewport; its metadata (`<html:link>`) is in another
//! namespace and draws nothing, so it is compiled as written.
//!
//! The two files of the last comparison are kept drawn, so a test compared
//! with several references, and a reference chain, draw each file once.
//!
//! A suite whose references are stored images (the resvg suite)
//! asks for a file's pixels instead: a line
//! `D <ratio> <width> <height> <path>` draws the file at device pixel ratio
//! `<ratio>` (eighths, `draw::K1`) on a surface `<width>` x `<height>`
//! device pixels (its CSS size that over the ratio), and answers `P <width>
//! <height> ` and the frame's 8-bit red, green and blue, row after row, as
//! runs: `rrggbb` (hex) for one pixel, `rrggbb*n` for `n` alike, separated
//! by `,`; or the verdict drawing it came to (`R`, `T`, `F`) with its
//! detail. The lane compares (`wpt.py`, `--suite resvg`).

#![cfg_attr(any(target_os = "none", target_arch = "wasm32"), no_std)]

use core::ffi::c_void;
use core::ptr;

use abi::SyscallTable;
use fluxor_abi as abi;

use fluxor_rt::*;

#[path = "../../common/anim.rs"]
pub mod anim;
#[path = "../../common/doc_load.rs"]
pub mod doc_load;
#[path = "../../common/document.rs"]
pub mod document;
#[path = "../../common/draw.rs"]
pub mod draw;
#[path = "../../common/fonts.rs"]
pub mod fonts;
#[path = "../../common/images.rs"]
pub mod images;
#[path = "../../common/instance.rs"]
pub mod instance;
#[path = "../../common/interact.rs"]
pub mod interact;
#[path = "../../common/layout.rs"]
pub mod layout;
#[path = "../../common/media.rs"]
pub mod media;
#[path = "../../common/model.rs"]
pub mod model;
// What the build has, from the model contract that mounts it.
use model::{built, caps, tables};
#[path = "../../common/call.rs"]
pub mod call;
#[path = "../../common/front_end.rs"]
pub mod front_end;
#[path = "../../common/render.rs"]
pub mod render;
#[path = "../../common/resource.rs"]
pub mod resource;
#[path = "../../common/shape.rs"]
pub mod shape;
#[path = "../../common/video_draw.rs"]
pub mod video_draw;

use abi::contracts::exchange as ex;
use abi::contracts::storage::fs;
use abi::contracts::video_raster as vr;
use call::Event;
use draw::DrawList;
use layout::Tree;

/// WPT's reftest viewport, in CSS pixels, drawn at ratio 1.
const VIEW_W: i32 = 800;
const VIEW_H: i32 = 600;
const BAND_ROWS: i32 = 32;
/// A paged image's frame (`draw_pages`): as wide, and tall enough for
/// eight of WPT's 5 x 3 in pages one under another.
const PAGES_H: i32 = 2400;
const FRAME_BYTES: usize = (VIEW_W * PAGES_H) as usize * 3;
/// Largest document image held (and the diagnostics of a refusal).
const DOC_BYTES: usize = caps::HOST[caps::C_DOC_BYTES] as usize;
/// The longest path a case names.
const MAX_PATH: usize = 240;
/// Bytes of the case stream staged, and the longest case line.
const IN_BYTES: usize = 16 * 1024;
const LINE_BYTES: usize = 8 * 1024;
/// Most comparisons a case makes.
const MAX_CMP: usize = 16;
const OUT_BYTES: usize = 16 * 1024;
const DETAIL: usize = 240;
/// The heap holds the renderer, the two frames and the glyph packs.
const ARENA_BYTES: u32 = 192 * 1024 * 1024;

const PH_FONTS: u8 = 0;
const PH_READ: u8 = 1;
const PH_CASE: u8 = 2;
const PH_SUMMARY: u8 = 3;
const PH_EXIT: u8 = 4;
const PH_DONE: u8 = 5;
/// A `D` case's pixels going out.
const PH_DUMP: u8 = 6;

/// How drawing a file ended.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Outcome {
    Drawn,
    /// Refused by the compiler, every error with a location (`R`).
    Refused,
    /// Stopped on a bound (`T`).
    Bound,
    /// Anything else: a refusal without a location, a file that cannot be
    /// read, an image the session would not take (`F`).
    Failed,
}

#[derive(Clone, Copy)]
struct Cmp {
    mismatch: bool,
    max_lo: u32,
    max_hi: u32,
    tot_lo: u32,
    tot_hi: u32,
    /// Spans of `line`.
    lhs: (usize, usize),
    rhs: (usize, usize),
}

/// A frame drawn from a file, kept for the next comparison.
struct Slot {
    path: [u8; MAX_PATH],
    len: usize,
    outcome: Outcome,
    /// The bytes of its frame drawn.
    bytes: usize,
}

#[repr(C)]
struct State {
    syscalls: *const SyscallTable,
    cases_in: i32,
    report_out: i32,
    exit_out: i32,
    /// The compiler: `document.open` requests out, transfers in.
    requests_out: i32,
    images_in: i32,
    phase: u8,
    /// The case stream, staged until a whole line is in.
    inbuf: [u8; IN_BYTES],
    in_len: usize,
    hung: bool,
    /// The case in hand: its line, comparisons, and the one being made.
    line: [u8; LINE_BYTES],
    line_len: usize,
    cmps: [Cmp; MAX_CMP],
    ncmp: usize,
    at: usize,
    /// The surface a file is drawn on: CSS px, the ratio (eighths) and
    /// device px; WPT's 800 x 600 at 1 but for a `D` case.
    css: (i32, i32),
    scale: i32,
    dev: (i32, i32),
    /// A `D` case: its pixels are the answer; the next pixel to write.
    dump: bool,
    dump_at: usize,
    dump_slot: usize,
    /// Two frames on the heap and the file each was drawn from.
    frames: *mut u8,
    slots: [Slot; 2],
    /// What the case has come to, and why.
    detail: [u8; DETAIL],
    detail_len: usize,
    /// Verdict lines waiting for `report`.
    out: [u8; OUT_BYTES],
    out_len: usize,
    out_sent: usize,
    /// Cases by verdict: P F R T.
    counts: [u32; 4],
    exit_sent: bool,
    /// A file asked of the compiler and the slot it will be drawn in;
    /// whether the call has gone, and the calls made; the call.
    pending: bool,
    pend_slot: usize,
    asked: bool,
    calls: u32,
    call: call::Call<{ ex::RECORD_MAX }>,
    renderer: *mut render::Renderer,
    fonts: fonts::Fonts,
    model: model::Model,
    images: images::Images,
    /// `decoded`: the directory of the lane's decodes of the corpus's
    /// raster images (`<fnv64 of the file>.srf`, `wpt.py`), or none.
    decoded: [u8; MAX_PATH],
    decoded_len: usize,
    /// `root`: the compiler's, which a root-relative image is read under.
    root: [u8; MAX_PATH],
    root_len: usize,
    doc_len: usize,
    doc: [u8; DOC_BYTES],
    tree: Tree,
    work: layout::Work,
    list: DrawList,
    /// What the tables of the above are carved from.
    held: tables::Held<HELD>,
}

const HELD: usize = tables::bytes(
    &[
        Tree::EACH,
        layout::Work::EACH,
        DrawList::EACH,
        images::Images::EACH,
    ],
    images::Images::pixel_bytes(&tables::HOLDS) + model::Model::item_bytes(&tables::HOLDS),
);

const STATE_SIZE: usize = core::mem::size_of::<State>();
fluxor_rt::module_facts! { state: State, arena: ARENA_BYTES }

mod params_def {
    use super::State;

    fluxor_rt::define_params! {
        State;

        // Chunked: a list of glyph pack paths outgrows one 255-byte entry.
        1, fonts, str_chunked, 0, max super::fonts::MAX_FONTS_PARAM
            => |s, d, len| { s.fonts.append_param(core::slice::from_raw_parts(d, len)); };
        2, decoded, str, 0
            => |s, d, len| {
                let n = len.min(super::MAX_PATH);
                core::ptr::copy_nonoverlapping(d, s.decoded.as_mut_ptr(), n);
                s.decoded_len = n;
            };
        3, root, str, 0
            => |s, d, len| {
                let n = len.min(super::MAX_PATH);
                core::ptr::copy_nonoverlapping(d, s.root.as_mut_ptr(), n);
                s.root_len = n;
            };
    }
}

fn log(s: &State, msg: &[u8]) {
    unsafe { dev_log(&*s.syscalls, 3, msg.as_ptr(), msg.len()) };
}

// --- The case stream ------------------------------------------------------

/// Stage what `cases` has; true once a whole line is in `line`.
fn next_line(s: &mut State) -> bool {
    let sys = unsafe { &*s.syscalls };
    loop {
        if let Some(nl) = s.inbuf[..s.in_len].iter().position(|&c| c == b'\n') {
            let n = nl.min(LINE_BYTES);
            s.line[..n].copy_from_slice(&s.inbuf[..n]);
            s.line_len = n;
            s.inbuf.copy_within(nl + 1..s.in_len, 0);
            s.in_len -= nl + 1;
            return true;
        }
        if s.in_len == IN_BYTES {
            // A line longer than the stage: drop it whole, as a bad case.
            s.in_len = 0;
            s.line_len = 0;
            return true;
        }
        let poll = unsafe { (sys.channel_poll)(s.cases_in, POLL_IN | POLL_HUP) };
        if poll <= 0 {
            return false;
        }
        let poll = poll as u32;
        if poll & POLL_IN != 0 {
            let room = &mut s.inbuf[s.in_len..];
            let r = unsafe { (sys.channel_read)(s.cases_in, room.as_mut_ptr(), room.len()) };
            if r > 0 {
                s.in_len += r as usize;
                continue;
            }
        }
        if poll & POLL_HUP != 0 {
            s.hung = true;
        }
        return false;
    }
}

fn number(t: &[u8]) -> Option<u32> {
    if t.is_empty() || t.len() > 9 {
        return None;
    }
    let mut v = 0u32;
    for &c in t {
        if !c.is_ascii_digit() {
            return None;
        }
        v = v * 10 + (c - b'0') as u32;
    }
    Some(v)
}

/// Parse `line` into `cmps`; false when it is not a case.
fn parse_case(s: &mut State) -> bool {
    let line = &s.line[..s.line_len];
    let mut toks = [(0usize, 0usize); 1 + MAX_CMP * 7];
    let mut nt = 0;
    let mut i = 0;
    while i < line.len() {
        while i < line.len() && line[i] == b' ' {
            i += 1;
        }
        let a = i;
        while i < line.len() && line[i] != b' ' {
            i += 1;
        }
        if i > a {
            if nt == toks.len() {
                return false;
            }
            toks[nt] = (a, i);
            nt += 1;
        }
    }
    let tok = |k: usize| &line[toks[k].0..toks[k].1];
    s.dump = false;
    s.css = (VIEW_W, VIEW_H);
    s.scale = draw::K1;
    s.dev = (VIEW_W, VIEW_H);
    if nt == 5 && tok(0) == b"D" {
        let (Some(k), Some(w), Some(h)) = (number(tok(1)), number(tok(2)), number(tok(3))) else {
            return false;
        };
        let (k, w, h) = (k as i32, w as i32, h as i32);
        // A whole CSS size on the frame the oracle holds.
        if !(draw::K1..=8 * draw::K1).contains(&k)
            || w <= 0
            || h <= 0
            || w > VIEW_W
            || h > VIEW_H
            || (w * 8) % k != 0
            || (h * 8) % k != 0
        {
            return false;
        }
        s.dump = true;
        s.css = (w * 8 / k, h * 8 / k);
        s.scale = k;
        s.dev = (w, h);
        // Frames drawn at another size are not this case's.
        s.slots[0].len = 0;
        s.slots[1].len = 0;
        s.cmps[0] = Cmp {
            mismatch: false,
            max_lo: 0,
            max_hi: 0,
            tot_lo: 0,
            tot_hi: 0,
            lhs: toks[4],
            rhs: toks[4],
        };
        s.ncmp = 1;
        s.at = 0;
        return true;
    }
    let Some(n) = (nt > 0).then(|| number(tok(0))).flatten() else {
        return false;
    };
    let n = n as usize;
    if n == 0 || n > MAX_CMP || nt != 1 + n * 7 {
        return false;
    }
    for k in 0..n {
        let b = 1 + k * 7;
        let mismatch = match tok(b) {
            b"==" => false,
            b"!=" => true,
            _ => return false,
        };
        let (Some(max_lo), Some(max_hi), Some(tot_lo), Some(tot_hi)) = (
            number(tok(b + 1)),
            number(tok(b + 2)),
            number(tok(b + 3)),
            number(tok(b + 4)),
        ) else {
            return false;
        };
        s.cmps[k] = Cmp {
            mismatch,
            max_lo,
            max_hi,
            tot_lo,
            tot_hi,
            lhs: toks[b + 5],
            rhs: toks[b + 6],
        };
    }
    s.ncmp = n;
    s.at = 0;
    true
}

// --- Verdicts --------------------------------------------------------------

fn put_detail(s: &mut State, parts: &[&[u8]]) {
    s.detail_len = 0;
    for p in parts {
        for &c in *p {
            if s.detail_len < DETAIL && c != b'\n' {
                s.detail[s.detail_len] = c;
                s.detail_len += 1;
            }
        }
    }
}

fn put_out(s: &mut State, b: &[u8]) {
    let n = b.len().min(OUT_BYTES - s.out_len);
    s.out[s.out_len..s.out_len + n].copy_from_slice(&b[..n]);
    s.out_len += n;
}

fn verdict(s: &mut State, v: u8) {
    let k = match v {
        b'P' => 0,
        b'F' => 1,
        b'R' => 2,
        _ => 3,
    };
    s.counts[k] += 1;
    put_out(s, &[v]);
    if v != b'P' && s.detail_len > 0 {
        put_out(s, b" ");
        let d = s.detail;
        let n = s.detail_len;
        put_out(s, &d[..n]);
    }
    put_out(s, b"\n");
    s.detail_len = 0;
}

fn decimal(mut v: u32, out: &mut [u8; 10]) -> usize {
    let mut tmp = [0u8; 10];
    let mut n = 0;
    loop {
        tmp[n] = b'0' + (v % 10) as u8;
        n += 1;
        v /= 10;
        if v == 0 {
            break;
        }
    }
    for i in 0..n {
        out[i] = tmp[n - 1 - i];
    }
    n
}

/// Push staged verdict lines; true when none are left.
fn flush(s: &mut State) -> bool {
    if s.out_sent >= s.out_len {
        s.out_len = 0;
        s.out_sent = 0;
        return true;
    }
    let sys = unsafe { &*s.syscalls };
    let w = unsafe {
        (sys.channel_write)(
            s.report_out,
            s.out.as_ptr().add(s.out_sent),
            s.out_len - s.out_sent,
        )
    };
    if w > 0 {
        s.out_sent += w as usize;
    }
    if s.out_sent >= s.out_len {
        s.out_len = 0;
        s.out_sent = 0;
        return true;
    }
    false
}

// --- Drawing a file ---------------------------------------------------------

/// `resource::dest::IMAGE`: a document's raster image.
const DEST_IMAGE: u8 = 2;

/// The whole file at `path` in a heap block, and its length.
fn read_all(sys: &SyscallTable, path: &[u8]) -> Option<(*mut u8, usize)> {
    let mut p = [0u8; MAX_PATH + 32];
    let n = path.len().min(p.len());
    p[..n].copy_from_slice(&path[..n]);
    let fd = unsafe { (sys.provider_call)(-1, fs::OPEN, p.as_mut_ptr(), n, ptr::null_mut(), 0) };
    if fd < 0 {
        return None;
    }
    let mut st = [0u8; fs::stat::LEN];
    let r =
        unsafe { (sys.provider_call)(fd, fs::STAT, st.as_mut_ptr(), st.len(), ptr::null_mut(), 0) };
    let size = match fs::Stat::decode(&st) {
        Some(stat) if r == 0 => stat.size as usize,
        _ => 0,
    };
    let block = unsafe { (sys.heap_alloc)(size.max(1) as u32) };
    let mut got = 0;
    let mut tries = 0;
    while !block.is_null() && got < size && tries < 1 << 16 {
        let r = unsafe {
            (sys.provider_call)(fd, fs::READ, ptr::null_mut(), 0, block.add(got), size - got)
        };
        match r {
            r if r > 0 => got += r as usize,
            0 => break,
            _ => tries += 1,
        }
    }
    unsafe { (sys.provider_call)(fd, fs::CLOSE, ptr::null_mut(), 0, ptr::null_mut(), 0) };
    if got < size {
        if !block.is_null() {
            unsafe { (sys.heap_free)(block) };
        }
        return None;
    }
    Some((block, size))
}

/// Whether the frame draws a held raster image of more than one colour at
/// another size than its own (an `<img>` or a raster background tile):
/// The reference browser filters such an image otherwise than Prism does (measured:
/// `background-size-cover.xht`, `background-size-contain.xht`).
fn scaled_raster(list: &DrawList, images: &images::Images) -> bool {
    let several = |px: &[u8]| px.chunks_exact(4).any(|c| c != &px[..4]);
    list.ops().iter().any(|op| match *op {
        draw::Op::Image { rect, key, .. } if rect.w != 0 || rect.h != 0 => {
            images.get(key).is_some_and(|i| {
                (rect.w != i.w * draw::FX || rect.h != i.h * draw::FX) && several(i.px)
            })
        }
        draw::Op::Gradient { paint, .. } => {
            let p = list.paint(paint);
            p.kind == 3
                && (p.m[0] != 1 << 16 || p.m[3] != 1 << 16)
                && images.get(p.geo[0] as u32).is_some_and(|i| several(i.px))
        }
        _ => false,
    })
}

/// Hold the pixels of the compiled image's raster images, as the
/// session holds what its decoder answers: each file's decode, which the
/// lane writes ahead (`decoded`, keyed by the file's 64-bit FNV-1a, a
/// `VideoRaster` record at natural size, straight-alpha RGBA8). The last
/// document's are let go first. A raster image the lane has no decode
/// for is refused, never drawn as nothing; one past what a session holds
/// stops the case on a bound.
fn hold_rasters(s: &mut State, name: &[u8]) -> Result<(), Outcome> {
    let sys = unsafe { &*s.syscalls };
    s.images.release(
        |_, _, _| 0,
        |px| unsafe { (sys.heap_free)(px.sub(vr::HEADER) as *mut u8) },
    );
    let Ok(doc) = document::Doc::parse(&s.doc[..s.doc_len]) else {
        return Ok(());
    };
    let mut used = 0;
    for k in 0..doc.resource_count() {
        let res = doc.resource(k);
        if res.dest != DEST_IMAGE {
            continue;
        }
        let url = if res.resolved.is_empty() {
            res.url
        } else {
            res.resolved
        };
        let path = url.strip_prefix(b"file://").unwrap_or(url);
        // A `data:` image has no file to name its decode by.
        if path.len() > 5 && path[..5].eq_ignore_ascii_case(b"data:") {
            put_detail(
                s,
                &[name, b": the lane has no decode of a `data:` raster image"],
            );
            return Err(Outcome::Refused);
        }
        // An image that cannot be read is the compiler's broken image; a
        // root-relative one (`/images/…`) the compiler read under its
        // `root`, as the oracle does.
        let rooted = res.url.starts_with(b"/") && !res.url.starts_with(b"//");
        let mut under = [0u8; 2 * MAX_PATH];
        let (r, u) = (s.root_len, res.url.len().min(MAX_PATH));
        under[..r].copy_from_slice(&s.root[..r]);
        under[r..r + u].copy_from_slice(&res.url[..u]);
        let found = read_all(sys, path).or_else(|| {
            if rooted && r > 0 {
                read_all(sys, &under[..r + u])
            } else {
                None
            }
        });
        let Some((bytes, len)) = found else {
            if rooted {
                put_detail(
                    s,
                    &[
                        name,
                        b": the lane does not find a root-relative raster image",
                    ],
                );
                return Err(Outcome::Refused);
            }
            continue;
        };
        let file = unsafe { core::slice::from_raw_parts(bytes, len) };
        let h = file.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, &c| {
            (h ^ c as u64).wrapping_mul(0x0100_0000_01b3)
        });
        unsafe { (sys.heap_free)(bytes) };
        let mut p = [0u8; MAX_PATH + 32];
        let d = s.decoded_len;
        p[..d].copy_from_slice(&s.decoded[..d]);
        p[d] = b'/';
        for i in 0..16 {
            p[d + 1 + i] = b"0123456789abcdef"[(h >> (60 - 4 * i)) as usize & 15];
        }
        p[d + 17..d + 21].copy_from_slice(b".srf");
        let raster = if d > 0 {
            read_all(sys, &p[..d + 21])
        } else {
            None
        };
        let Some((block, len)) = raster else {
            let mut f = [0u8; 64];
            let b = base(path);
            let m = b.len().min(64);
            f[..m].copy_from_slice(&b[..m]);
            put_detail(
                s,
                &[
                    name,
                    b": the lane has no decode of the raster image `",
                    &f[..m],
                    b"` (`wpt.py` decodes PNG without partial transparency)",
                ],
            );
            return Err(Outcome::Refused);
        };
        let hd = unsafe { core::slice::from_raw_parts(block, len.min(vr::HEADER)) };
        let hd = vr::Header::decode(hd).ok().filter(|hd| {
            hd.format == vr::FORMAT_RGBA8 && len == vr::HEADER + hd.w as usize * hd.h as usize * 4
        });
        let Some(hd) = hd else {
            unsafe { (sys.heap_free)(block) };
            put_detail(s, &[name, b": a raster image's decode does not read"]);
            return Err(Outcome::Failed);
        };
        used += len - vr::HEADER;
        let px = unsafe { block.add(vr::HEADER) };
        if used > images::RASTER_BYTES || !s.images.hold(images::raster_key(k), hd.w, hd.h, px) {
            unsafe { (sys.heap_free)(block) };
            put_detail(s, &[name, b": more raster images than a session holds"]);
            return Err(Outcome::Bound);
        }
    }
    Ok(())
}

/// The file name of `path`, for details.
fn base(path: &[u8]) -> &[u8] {
    let at = path.iter().rposition(|&c| c == b'/').map_or(0, |p| p + 1);
    &path[at..]
}

/// Lay out and draw the compiler's answer for the file at `path` into
/// frame `k`.
fn draw_file(s: &mut State, path: &[u8], k: usize, ev: Event) -> Outcome {
    let name = base(path);
    let n = match ev {
        Event::Answer {
            outcome: ex::outcome::OK,
            typed: true,
            len,
        } => len,
        Event::None => return Outcome::Failed,
        Event::TooLarge => {
            put_detail(s, &[name, b": the image is larger than the oracle holds"]);
            return Outcome::Bound;
        }
        Event::Broken
        | Event::Answer {
            outcome: ex::outcome::OK,
            ..
        } => {
            put_detail(s, &[name, b": the compiler's answer arrived damaged"]);
            return Outcome::Failed;
        }
        Event::Answer {
            outcome: ex::outcome::NOT_FOUND,
            ..
        } => {
            put_detail(s, &[name, b": cannot be read"]);
            return Outcome::Failed;
        }
        Event::Answer {
            outcome: ex::outcome::TOO_LARGE,
            ..
        } => {
            if *s.call.error() == *front_end::error::BUDGET {
                put_detail(s, &[name, b": the compile's step budget ran out"]);
            } else {
                put_detail(s, &[name, b": larger than the compiler's HTML buffer"]);
            }
            return Outcome::Bound;
        }
        Event::Answer { len, .. } => {
            let diag = &s.doc[..len];
            // Every error must say where it is; one that does not is
            // a failure, whatever the others say.
            let unlocated = diag
                .split(|&c| c == b'\n')
                .find(|l| l.starts_with(b"<document>:"));
            let first = diag.split(|&c| c == b'\n').next().unwrap_or(b"");
            let mut line = [0u8; DETAIL];
            let shown = unlocated.unwrap_or(first);
            let m = shown.len().min(DETAIL);
            line[..m].copy_from_slice(&shown[..m]);
            let unlocated = unlocated.is_some();
            put_detail(s, &[&line[..m]]);
            if unlocated || len == 0 {
                return Outcome::Failed;
            }
            return Outcome::Refused;
        }
    };
    s.doc_len = n;
    let Ok(doc) = document::Doc::parse(&s.doc[..n]) else {
        put_detail(s, &[name, b": the compiler's image does not parse"]);
        return Outcome::Failed;
    };
    let admitted = caps::admit(built::CAPS, &tables::HOLDS, doc.needs(), doc.capacities());
    if let Err(caps::Refusal::Capacity(k, needs)) = admitted {
        capacity_detail(s, name, k, (needs, tables::HOLDS[k]));
        return Outcome::Bound;
    }
    if admitted.is_err() {
        put_detail(s, &[name, b": the session refuses the compiler's image"]);
        return Outcome::Failed;
    }
    if instance::bind_fonts(&doc, &s.fonts, &mut s.tree).is_err() {
        put_detail(s, &[name, b": the image's fonts are not the packs"]);
        return Outcome::Failed;
    }
    if let Err(o) = hold_rasters(s, name) {
        return o;
    }
    let Ok(doc) = document::Doc::parse(&s.doc[..n]) else {
        return Outcome::Failed;
    };
    fill_model(&mut s.model, &doc);
    let mut ui = interact::Interaction::default();
    s.tree.clear();
    // The whole document, unless its pages are drawn (`draw_pages`).
    s.tree.page = [0; 2];
    s.tree.page_cut = [false; 2];
    s.tree.page_at = [0; 2];
    s.tree.page_y = 0;
    s.tree.band = [0; 2];
    let ((cw, ch), (dw, mut dh)) = (s.css, s.dev);
    if s.scale != draw::K1 && document::nearest_scale(&s.doc[..n], s.scale) != s.scale {
        put_detail(
            s,
            &[
                name,
                b": the image does not serve the case's device pixel ratio",
            ],
        );
        return Outcome::Failed;
    }
    let (mut clear, _, _) = instance::chrome(&doc);
    s.list.clear();
    if doc.pages().1 > 0 {
        match draw_pages(
            &mut s.tree,
            &mut s.work,
            &mut s.list,
            &s.model,
            s.scale,
            &doc,
        ) {
            Ok(()) => {
                clear = PAPER_GAP;
                dh = PAGES_H;
            }
            Err(Outcome::Bound) => {
                put_detail(s, &[name, b": more pages than the oracle's frame holds"]);
                return Outcome::Bound;
            }
            Err(o) => {
                put_detail(
                    s,
                    &[
                        name,
                        b": a page's content runs past its area where Prism does not break it yet (`Tree::page_end`)",
                    ],
                );
                return o;
            }
        }
    } else {
        instance::compose(&doc, &mut s.tree, &mut s.work, &s.model, cw, ch, &mut ui);
        s.tree.paint(&s.work, &mut s.list, s.scale);
        // The compiler's figures bound what the frame used.
        if let Some((k, used, recorded)) = layout::used::over(&s.tree, &s.list, &doc, n) {
            capacity_detail(s, name, k, (used, recorded));
            return Outcome::Failed;
        }
    }
    // A tree or list past its capacity drops what did not fit: refused,
    // never compared (the compiler's frame estimate counts no dashes,
    // dots or waves, whose number is the laid-out length's).
    if s.tree.overflowed || s.list.overflowed {
        put_detail(
            s,
            &[
                name,
                b": the frame needs more nodes or draw operations than a session holds",
            ],
        );
        return Outcome::Bound;
    }
    if scaled_raster(&s.list, &s.images) {
        put_detail(
            s,
            &[
                name,
                b": a raster image of several colours drawn scaled, which Prism filters otherwise than the browser",
            ],
        );
        return Outcome::Refused;
    }
    let r = unsafe { &mut *s.renderer };
    // A new document: its pictures are not the last one's.
    r.reset();
    match r.frame(
        dw as u16,
        dh as u16,
        clear,
        &s.list,
        &s.images,
        document::pictures_of(&s.doc[..s.doc_len]),
        s.fonts.packs(),
    ) {
        Ok(()) => {}
        Err(render::Refused::TooLarge) => {
            put_detail(s, &[name, b": the frame is larger than the renderer holds"]);
            return Outcome::Bound;
        }
        Err(render::Refused::Faulted) => {
            put_detail(s, &[name, b": the rasteriser refused the frame"]);
            return Outcome::Failed;
        }
    }
    let frame =
        unsafe { core::slice::from_raw_parts_mut(s.frames.add(k * FRAME_BYTES), FRAME_BYTES) };
    // Rows `dw` pixels long, one after another (WPT's fill the frame).
    let row = dw as usize * 3;
    s.slots[k].bytes = row * dh as usize;
    let mut y = 0;
    while y < dh {
        let rows = BAND_ROWS.min(dh - y);
        r.band_rgb(y, rows, dw, &mut frame[y as usize * row..]);
        y += rows;
    }
    Outcome::Drawn
}

/// What is between and after a paged file's pages in its frame.
const PAPER_GAP: draw::Rgba = draw::Rgba(128, 128, 128, 255);

/// Give `model` as much as a document with templates can show: every list
/// as long as its `data-max` allows, every field and bound text as long as
/// the model holds, and every number 1. Other documents bind nothing a
/// suite's page names.
fn fill_model(model: &mut model::Model, doc: &document::Doc) {
    use document::{u16_at, u32_at};
    let kind = |i: usize| doc.node(i)[document::N_KIND];
    if !(0..doc.node_count()).any(|i| kind(i) == document::K_EACH) {
        return;
    }
    model.clear();
    let word = [b'w', b'i', b'd', b'e', b' ', b'W', b'O', b' '];
    let mut text = [0u8; model::VALUE_TEXT];
    for (b, &c) in text.iter_mut().zip(word.iter().cycle()) {
        *b = c;
    }
    for i in 0..doc.node_count() {
        let n = doc.node(i);
        if kind(i) == document::K_EACH {
            let (list, max) = (
                u32_at(n, document::N_LIST),
                u16_at(n, document::N_MAX) as usize,
            );
            let held = max.min(model.max_items()).max(model.count(list));
            model.set_count(list, held);
            for index in 0..held {
                for field in 0..model::MAX_FIELDS {
                    model.set_item(list, index, field, &text[..model.item_text()]);
                }
            }
        } else if n[document::N_TEXT_KIND] == document::T_MODEL {
            model.set_text(u32_at(n, document::N_TEXT), &text);
        }
    }
    let code = doc.exprs();
    for at in 0..code.len() {
        if code[at] == document::X_INT {
            model.set_int(u32_at(code, at + 1), 1);
        }
    }
    model.commit();
}

/// Why a case stops on capacity `k` (`caps::C_*`): it takes `of.0` where
/// the session holds (`T`) or its image records (`F`) `of.1`.
fn capacity_detail(s: &mut State, name: &[u8], k: usize, of: (u32, u32)) {
    let mut b = [0u8; DETAIL];
    let mut o = resource::Out::new(&mut b);
    o.put(name);
    o.put(b": it takes `");
    o.put(caps::capacity_name(k));
    o.put(b"` ");
    resource::put_dec(&mut o, of.0 as u64);
    o.put(b" of ");
    resource::put_dec(&mut o, of.1 as u64);
    let n = o.len;
    put_detail(s, &[&b[..n]]);
}

/// A paged image's pages (the `page` suite), each laid out on its
/// own in its page area, as a print reftest's are: left to right across
/// the frame, each on its sheet (`Doc::page_box`), a row as tall as its
/// tallest, row after row; each page white with the root's background
/// over its area (as the reference browser prints), into `s.list`. A case compares
/// every page, and a page count or size that differs differs.
fn draw_pages(
    tree: &mut Tree,
    work: &mut layout::Work,
    list: &mut DrawList,
    model: &model::Model,
    scale: i32,
    doc: &document::Doc,
) -> Result<(), Outcome> {
    let fx = draw::FX;
    if scale != draw::K1 {
        return Err(Outcome::Bound);
    }
    let (canvas, _, _) = instance::chrome(doc);
    let mut pager = instance::Pager::default();
    let (mut x, mut y, mut row) = (0, 0, 0);
    loop {
        let [pw, ph, mt, mr, mb, ml] = pager.page_box(doc);
        if x > 0 && x + pw > VIEW_W * fx {
            (x, y, row) = (0, y + row, 0);
        }
        // Each page in its place; one past the frame's is bound.
        if pager.done(doc) {
            break;
        }
        if x + pw > VIEW_W * fx || y + ph > PAGES_H * fx {
            return Err(Outcome::Bound);
        }
        if pager.next(doc, tree, work, model, [x, y]).is_err() {
            return Err(Outcome::Refused);
        }
        let page = draw::Rect { x, y, w: pw, h: ph };
        let area = draw::Rect {
            x: x + ml,
            y: y + mt,
            w: pw - ml - mr,
            h: ph - mt - mb,
        };
        let white = draw::Rgba(255, 255, 255, 255);
        list.push(draw::Op::FillRect(page.scaled(scale).snapped(), white));
        list.push(draw::Op::FillRect(area.scaled(scale).snapped(), canvas));
        tree.paint(work, list, scale);
        x += pw;
        row = row.max(ph);
    }
    Ok(())
}

/// Make sure the file at line span `span` is drawn in a slot, not
/// `avoid`: the slot it is in, or `None` while the compiler has yet to
/// answer for it.
fn ensure(s: &mut State, span: (usize, usize), avoid: usize) -> Option<usize> {
    let mut path = [0u8; MAX_PATH];
    let n = (span.1 - span.0).min(MAX_PATH);
    path[..n].copy_from_slice(&s.line[span.0..span.0 + n]);
    // Drawn already (a slot being drawn has no path, so never matches).
    // Looked up even while a request is out: a comparison asks for its
    // first file again while it waits for its second, and the answer on
    // its way is the second's.
    for k in 0..2 {
        if k != avoid && s.slots[k].len == n && s.slots[k].path[..n] == path[..n] {
            return Some(k);
        }
    }
    if !s.pending {
        let k = if avoid == 0 { 1 } else { 0 };
        s.slots[k].len = 0;
        s.pend_slot = k;
        s.pending = true;
        s.asked = false;
    }
    let sys = unsafe { &*s.syscalls };
    if !s.asked {
        let mut id = [0u8; ex::ID_LEN];
        id[..4].copy_from_slice(&s.calls.wrapping_add(1).to_le_bytes());
        // The path goes inline in the HEAD.
        let (open, p) = (front_end::OPEN, &path[..n]);
        let asked = s
            .call
            .ask(sys, s.requests_out, id, open, &[], n, DOC_BYTES, |dst| {
                dst.copy_from_slice(&p[..dst.len()])
            });
        if !asked {
            return None;
        }
        s.calls = s.calls.wrapping_add(1);
        s.asked = true;
    }
    let ty = front_end::IMAGE_TYPE;
    let ev = s
        .call
        .poll(sys, s.requests_out, s.images_in, &mut s.doc, ty);
    if ev == Event::None {
        return None;
    }
    let k = s.pend_slot;
    s.pending = false;
    let o = draw_file(s, &path[..n], k, ev);
    s.slots[k].path[..n].copy_from_slice(&path[..n]);
    s.slots[k].len = n;
    s.slots[k].outcome = o;
    Some(k)
}

/// Make comparison `at`; the case's verdict when it ends the case.
fn compare(s: &mut State) -> Option<u8> {
    let c = s.cmps[s.at];
    if s.dump {
        // A `D` case: drawn, its pixels go out (`dump`); else its verdict.
        let a = ensure(s, c.lhs, 2)?;
        if s.slots[a].outcome != Outcome::Drawn {
            return Some(letter(s.slots[a].outcome));
        }
        s.dump_slot = a;
        s.dump_at = 0;
        return Some(b'D');
    }
    let a = ensure(s, c.lhs, 2)?;
    if s.slots[a].outcome != Outcome::Drawn {
        // The detail is the one drawing it left (or left when first drawn).
        if s.detail_len == 0 {
            let mut p = [0u8; MAX_PATH];
            let n = s.slots[a].len;
            p[..n].copy_from_slice(&s.slots[a].path[..n]);
            put_detail(s, &[base(&p[..n]), b": as before"]);
        }
        return Some(letter(s.slots[a].outcome));
    }
    let b = ensure(s, c.rhs, a)?;
    if s.slots[b].outcome != Outcome::Drawn {
        if s.detail_len == 0 {
            let mut p = [0u8; MAX_PATH];
            let n = s.slots[b].len;
            p[..n].copy_from_slice(&s.slots[b].path[..n]);
            put_detail(s, &[base(&p[..n]), b": as before"]);
        }
        return Some(letter(s.slots[b].outcome));
    }
    let (fa, fb) = unsafe {
        (
            core::slice::from_raw_parts(s.frames.add(a * FRAME_BYTES), FRAME_BYTES),
            core::slice::from_raw_parts(s.frames.add(b * FRAME_BYTES), FRAME_BYTES),
        )
    };
    let mut differ = 0u32;
    let mut most = 0u32;
    // By index: a zip of `chunks_exact` divides by the chunk size in a
    // function `opt_level = "z"` outlines with its panic.
    // Frames of other sizes (a paged one and not) differ past the less.
    let (na, nb) = (s.slots[a].bytes, s.slots[b].bytes);
    if na != nb {
        differ = (na.max(nb) - na.min(nb)) as u32 / 3;
        most = 255;
    }
    let mut k = 0;
    while k + 3 <= na.min(nb) {
        let mut d = 0u32;
        for ch in k..k + 3 {
            d = d.max((fa[ch] as i32 - fb[ch] as i32).unsigned_abs());
        }
        if d > 0 {
            differ += 1;
            most = most.max(d);
        }
        k += 3;
    }
    // WPT's rule (wptrunner): with no `fuzzy`, the two are equal when no
    // pixel differs; with one, when the largest channel difference and the
    // pixels differing are both within its ranges (so identical frames
    // fail a range that does not start at 0). A mismatch passes when they
    // are not equal.
    let fuzzy = c.max_hi > 0 || c.tot_hi > 0;
    let matched = if fuzzy {
        (c.max_lo..=c.max_hi).contains(&most) && (c.tot_lo..=c.tot_hi).contains(&differ)
    } else {
        differ == 0
    };
    let pass = matched != c.mismatch;
    s.at += 1;
    if !pass {
        let mut nd = [0u8; 10];
        let mut nm = [0u8; 10];
        let dl = decimal(differ, &mut nd);
        let ml = decimal(most, &mut nm);
        let mut pa = [0u8; MAX_PATH];
        let mut pb = [0u8; MAX_PATH];
        let la = s.slots[a].len;
        let lb = s.slots[b].len;
        pa[..la].copy_from_slice(&s.slots[a].path[..la]);
        pb[..lb].copy_from_slice(&s.slots[b].path[..lb]);
        if c.mismatch {
            put_detail(
                s,
                &[
                    base(&pa[..la]),
                    b" != ",
                    base(&pb[..lb]),
                    b": equal (",
                    &nd[..dl],
                    b" pixels differ)",
                ],
            );
        } else {
            put_detail(
                s,
                &[
                    base(&pa[..la]),
                    b" == ",
                    base(&pb[..lb]),
                    b": ",
                    &nd[..dl],
                    b" pixels differ, by up to ",
                    &nm[..ml],
                ],
            );
        }
        return Some(b'F');
    }
    if s.at >= s.ncmp {
        return Some(b'P');
    }
    None
}

/// Write the next runs of a `D` case's frame while `out` has room; true
/// when the last is written.
fn dump(s: &mut State) -> bool {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let total = (s.dev.0 * s.dev.1) as usize;
    let frame =
        unsafe { core::slice::from_raw_parts(s.frames.add(s.dump_slot * FRAME_BYTES), total * 3) };
    // A run's text: six hex digits, `*`, up to six digits, `,`.
    while s.dump_at < total && OUT_BYTES - s.out_len >= 16 {
        let at = s.dump_at;
        let px = &frame[at * 3..at * 3 + 3];
        let mut n = 1;
        while at + n < total && &frame[(at + n) * 3..(at + n) * 3 + 3] == px {
            n += 1;
        }
        let mut t = [0u8; 16];
        let mut l = 0;
        if at > 0 {
            t[0] = b',';
            l = 1;
        }
        for &c in px {
            t[l] = HEX[(c >> 4) as usize];
            t[l + 1] = HEX[(c & 15) as usize];
            l += 2;
        }
        if n > 1 {
            t[l] = b'*';
            l += 1;
            let mut b = [0u8; 10];
            let k = decimal(n as u32, &mut b);
            t[l..l + k].copy_from_slice(&b[..k]);
            l += k;
        }
        put_out(s, &t[..l]);
        s.dump_at += n;
    }
    s.dump_at >= total
}

fn letter(o: Outcome) -> u8 {
    match o {
        Outcome::Drawn => b'P',
        Outcome::Refused => b'R',
        Outcome::Bound => b'T',
        Outcome::Failed => b'F',
    }
}

/// The renderer and frames on the heap, once.
unsafe fn start(s: &mut State) -> Result<(), &'static [u8]> {
    let sys = &*s.syscalls;
    let size = render::Renderer::SIZE;
    let block = (sys.heap_alloc)(size as u32);
    if block.is_null() {
        return Err(b"[wpt] the heap cannot hold the renderer");
    }
    ptr::write_bytes(block, 0, size);
    s.renderer = render::Renderer::init(block, None, None, s.fonts.packs());
    let frames = (sys.heap_alloc)((2 * FRAME_BYTES) as u32);
    if frames.is_null() {
        return Err(b"[wpt] the heap cannot hold two frames");
    }
    s.frames = frames;
    Ok(())
}

fn summary(s: &mut State) {
    let mut b = [0u8; 10];
    put_out(s, b"prism-wpt:");
    for k in 0..4 {
        put_out(s, b" ");
        let n = decimal(s.counts[k], &mut b);
        put_out(s, &b[..n]);
        // One by one: a table of names would hold absolute pointers.
        match k {
            0 => put_out(s, b" passed"),
            1 => put_out(s, b" failed"),
            2 => put_out(s, b" refused"),
            _ => put_out(s, b" stopped"),
        }
    }
    put_out(s, b"\n");
}

/// # Safety
/// Kernel module-ABI entry point: `state` is the loader-owned instance block
/// of `state_size` bytes, `syscalls` the kernel's syscall table, and `params`
/// the config TLV blob of `params_len` bytes.
#[cfg_attr(any(target_os = "none", target_arch = "wasm32"), no_mangle)]
#[cfg_attr(
    any(target_os = "none", target_arch = "wasm32"),
    link_section = ".text.module_new"
)]
#[allow(
    clippy::too_many_arguments,
    reason = "prism_wpt's module_new is the kernel's fixed eight-argument entry point"
)]
pub unsafe extern "C" fn module_new(
    in_chan: i32,
    out_chan: i32,
    _ctrl_chan: i32,
    params: *const u8,
    params_len: usize,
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
        let s = &mut *(state as *mut State);
        let mut b = s.held.block();
        s.tree.carve(&mut b);
        s.work.carve(&mut b);
        s.list.carve(&mut b);
        s.model.carve(&mut b);
        s.images.carve(&mut b);
        if !b.whole() {
            return -4;
        }
        s.syscalls = syscalls as *const SyscallTable;
        s.cases_in = in_chan;
        s.report_out = out_chan;
        s.exit_out = dev_channel_port(&*s.syscalls, 1, 1);
        s.requests_out = dev_channel_port(&*s.syscalls, 1, 2);
        s.images_in = dev_channel_port(&*s.syscalls, 0, 1);
        if !params.is_null() && params_len >= 4 && *params == 0xFE && *params.add(1) == 0x01 {
            params_def::parse_tlv(s, params, params_len);
        } else {
            params_def::set_defaults(s);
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
    let s = unsafe { &mut *(state as *mut State) };
    if s.cases_in < 0 || s.report_out < 0 || s.requests_out < 0 || s.images_in < 0 {
        return StepReturn::error(-1);
    }
    let sys = unsafe { &*s.syscalls };
    // Verdicts leave before anything else, so the stream stays in order.
    if !flush(s) {
        return StepReturn::Continue;
    }
    match s.phase {
        PH_FONTS => match s.fonts.poll(sys) {
            fonts::Load::Pending => StepReturn::Continue,
            fonts::Load::Done => {
                if let Err(msg) = unsafe { start(s) } {
                    log(s, msg);
                    return StepReturn::error(-1);
                }
                s.phase = PH_READ;
                again(sys)
            }
            fonts::Load::Failed(_) => {
                log(s, b"[wpt] cannot read a glyph pack `fonts` names");
                StepReturn::error(-1)
            }
        },
        PH_READ => {
            if next_line(s) {
                if s.line_len > 0 {
                    if parse_case(s) {
                        s.detail_len = 0;
                        s.phase = PH_CASE;
                    } else {
                        let line = b"not a case line";
                        put_detail(s, &[&line[..]]);
                        verdict(s, b'F');
                    }
                }
                return again(sys);
            }
            if s.hung {
                s.phase = PH_SUMMARY;
                return again(sys);
            }
            StepReturn::Continue
        }
        PH_CASE => {
            let at = s.at;
            let verdict_due = compare(s);
            let moved = verdict_due.is_some() || s.at != at;
            match verdict_due {
                Some(b'D') => {
                    s.counts[0] += 1;
                    let mut b = [0u8; 10];
                    put_out(s, b"P ");
                    let n = decimal(s.dev.0 as u32, &mut b);
                    put_out(s, &b[..n]);
                    put_out(s, b" ");
                    let n = decimal(s.dev.1 as u32, &mut b);
                    put_out(s, &b[..n]);
                    put_out(s, b" ");
                    s.phase = PH_DUMP;
                }
                Some(v) => {
                    verdict(s, v);
                    s.phase = PH_READ;
                }
                None => {}
            }
            // A request record the compiler's port can never carry fails
            // the step.
            if s.call.refused() != 0 {
                return StepReturn::error(s.call.refused());
            }
            // A comparison made, or a verdict: the next goes on at once;
            // else a file's answer is awaited.
            if moved {
                return again(sys);
            }
            StepReturn::Continue
        }
        PH_DUMP => {
            // What `out` could not hold goes on once it has gone.
            if dump(s) {
                put_out(s, b"\n");
                s.phase = PH_READ;
            }
            again(sys)
        }
        PH_SUMMARY => {
            summary(s);
            s.phase = PH_EXIT;
            again(sys)
        }
        PH_EXIT => {
            if s.exit_out >= 0 && !s.exit_sent {
                let code = 0i32.to_le_bytes();
                let w = unsafe { (sys.channel_write)(s.exit_out, code.as_ptr(), 4) };
                if w != 4 {
                    return StepReturn::Continue;
                }
                s.exit_sent = true;
            }
            s.phase = PH_DONE;
            StepReturn::Done
        }
        _ => StepReturn::Done,
    }
}

/// Step again in the next pass: work is left that no input, drain or
/// answer wakes the module for.
fn again(sys: &SyscallTable) -> StepReturn {
    unsafe { dev_wake_self(sys) };
    StepReturn::Continue
}

fluxor_rt::wasm_entry!();
