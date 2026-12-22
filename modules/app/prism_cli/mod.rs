//! The `prism` command line's module: argv arrives as params
//! (Fluxor's applet verbs, F7), and this module runs the verb the graph
//! was chosen for. It owns no drawing: the document is compiled by
//! `prism_compile` (behind `prism_svgdoc`) in the same graph, laid out and
//! painted by the session's own code (`instance.rs`, `layout.rs`), drawn by
//! Fluxor's rasteriser (`render.rs`) as the frame probe draws it, and PNG
//! is Spectra's `encode_image`.
//!
//! Modes (`mode`):
//!
//! - `render`: one frame per job (each `--scale`, each `--each` record),
//!   written to `output` as PNG (through the encoder), PPM, PAM, raw RGBA
//!   or SRF. The compiler's refusal exits 1 with its diagnostics.
//! - `check`: the compiler's verdict alone: its diagnostics, exit 0 or 1.
//! - `compile`: the document image itself, written to `output`.
//! - `diff`: two PNG files (`input`, `other`) compared pixel for pixel
//!   (`png.rs` decodes them); the count of pixels differing by more than
//!   `threshold` in a channel, the most any channel differs, and their
//!   bounds on stdout; with `output`, a delta PNG (those pixels red, the
//!   rest the second file's at a third). Exit 0 when none differ, 1 when
//!   some do or the sizes differ.
//!
//! Exit codes: 0 every output written; 1 the document was
//! refused; 2 a usage error (a value the launcher could not check); 3 an
//! input or output could not be read or written; 4 a run-time refusal (a
//! capacity exceeded).

#![cfg_attr(any(target_os = "none", target_arch = "wasm32"), no_std)]

use core::ffi::c_void;
use core::ptr;

use abi::contracts::storage::fs;
use abi::contracts::video_raster as vr;
use abi::SyscallTable;
use fluxor_abi as abi;

use fluxor_rt::*;

#[path = "../../common/anim.rs"]
pub mod anim;
#[path = "data.rs"]
pub mod data;
#[path = "../../common/doc_load.rs"]
pub mod doc_load;
#[path = "../../common/document.rs"]
pub mod document;
#[path = "../../common/draw.rs"]
pub mod draw;
#[path = "events.rs"]
mod events;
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
#[path = "../../common/model.rs"]
pub mod model;
#[path = "png.rs"]
mod png;
// What the build has, from the model contract that mounts it.
use model::{built, caps, tables};
#[path = "../../common/render.rs"]
pub mod render;
#[path = "../../common/shape.rs"]
pub mod shape;
#[path = "../../common/text_out.rs"]
pub mod text_out;
#[path = "../../common/video_draw.rs"]
pub mod video_draw;

use draw::DrawList;
use layout::Tree;

/// Largest document image held.
const DOC_BYTES: usize = caps::HOST[caps::C_DOC_BYTES] as usize;
/// Largest model or records file read.
const DATA_BYTES: usize = 64 * 1024;
/// Scales one run renders.
const MAX_SCALES: usize = 8;
/// Times one run renders (`--time`, `--frames`): one frame each.
const MAX_TIMES: usize = 1024;
/// Offsets one `--scroll` sets: the viewport and its scroll containers.
const MAX_SCROLL_ARGS: usize = layout::MAX_SCROLLS + 1;
/// The widest frame, in device pixels: the rasteriser's band.
const MAX_DEV_W: i32 = render::MAX_WIDTH as i32;
/// The tallest frame, in device pixels.
const MAX_DEV_H: i32 = 16384;
/// The largest CSS viewport edge.
const MAX_CSS: i32 = 16384;
/// The largest frame the PNG graph's encoder takes, a side (its
/// `max_width` and `max_height`: an RGBA8 surface of it fills most of
/// its 32 MiB arena).
const PNG_MAX: i32 = 2560;
/// Rows a band holds.
const BAND_ROWS: i32 = 32;
const BAND_BYTES: usize = render::MAX_WIDTH * BAND_ROWS as usize * 4;
/// Room before a band for a raster record's header.
const HDR: usize = vr::HEADER;
/// An SRF1 file's header (the frame probe's): magic, width, height,
/// format, flags.
const SRF_HDR: usize = 10;
/// Paths (`fs` takes at most 255 bytes).
const PATH: usize = 255;
/// HTML's default viewport: 1280 wide, as tall as the
/// content.
const HTML_W: i32 = 1280;

const MODE_RENDER: u8 = 0;
const MODE_CHECK: u8 = 1;
const MODE_COMPILE: u8 = 2;
/// `inspect layout`: the laid-out box tree as JSON.
const MODE_INSPECT: u8 = 3;
/// `diff`: two PNG files compared.
const MODE_DIFF: u8 = 4;
/// The largest PNG file `diff` reads, and the most pixels an image has.
const DIFF_FILE: usize = 32 * 1024 * 1024;
const DIFF_PIXELS: usize = 4 * 1024 * 1024;

/// Output formats (`format`).
const F_PNG: u8 = 0;
const F_PPM: u8 = 1;
const F_PAM: u8 = 2;
const F_RGBA: u8 = 3;
const F_SRF: u8 = 4;

/// A height or width the content gives.
const AUTO: i32 = -1;

const EXIT_OK: i32 = 0;
const EXIT_REFUSED: i32 = 1;
const EXIT_USAGE: i32 = 2;
const EXIT_IO: i32 = 3;
const EXIT_CAPACITY: i32 = 4;

const PH_COMPILE: u8 = 0;
const PH_LOAD: u8 = 1;
const PH_JOB: u8 = 2;
const PH_OPEN: u8 = 3;
const PH_BANDS: u8 = 4;
const PH_ENCODED: u8 = 5;
const PH_CLOSE: u8 = 6;
const PH_EXIT: u8 = 7;
const PH_DONE: u8 = 8;
/// `compile`: the image to `output`.
const PH_COPY: u8 = 9;
/// `inspect`: the box tree to `output`, a node at a time.
const PH_INSPECT: u8 = 10;
/// `diff`: the files read and compared.
const PH_DIFF: u8 = 11;

/// Queue a line for stderr, `prism: <parts>`. A macro, not a slice of
/// parts: an array of literal slices is promoted to a table of pointers,
/// which a module image cannot hold.
macro_rules! say {
    ($s:expr, $($part:expr),+ $(,)?) => {{
        $s.add(b"prism: ");
        $( $s.add($part); )+
        $s.add(b"\n");
    }};
}

/// Stop with `code`, after a line on stderr.
macro_rules! fail {
    ($s:expr, $code:expr, $($part:expr),+ $(,)?) => {{
        say!($s, $($part),+);
        $s.finish($code);
    }};
}

#[repr(C)]
struct Cli {
    syscalls: *const SyscallTable,
    // Ports.
    doc_in: i32,
    status_in: i32,
    diag_in: i32,
    enc_in: i32,
    stdout: i32,
    stderr: i32,
    exit_out: i32,
    raster_out: i32,
    /// A frame went to the encoder. Until one has, the raster stream is
    /// held open to the end: its end with no frame is the encoder's
    /// E_TRUNCATED on stderr, though nothing was asked of it.
    encoded: bool,
    // Params.
    mode: u8,
    format: u8,
    /// The raster format frames are drawn in (`video_raster::FORMAT_*`).
    pixels: u8,
    /// 0 sniffed from the input's name, 1 HTML, 2 SVG.
    doc_type: u8,
    width: i32,
    height: i32,
    /// A usage error found reading the params, reported once running.
    bad: &'static [u8],
    scales: [i32; MAX_SCALES],
    scale_text: [[u8; 8]; MAX_SCALES],
    scale_len: [u8; MAX_SCALES],
    nscales: usize,
    /// The document timeline's times, µs, a frame each (`--time`, or
    /// `--frames` at `--fps`; plan W6): 0 alone by default.
    times: [i64; MAX_TIMES],
    ntimes: usize,
    frames: u32,
    fps: u32,
    /// Scroll offsets, CSS px (`--scroll`): the viewport's or a
    /// container's by its key, across and down, clamped to its overflow
    /// as a wheel's are (and snapped, where it snaps).
    scroll: [(u32, i32, i32); MAX_SCROLL_ARGS],
    nscroll: usize,
    /// The job's scroll offsets and timeline, kept over its layouts.
    ui: interact::Interaction,
    /// `inspect`: the nodes written so far.
    inode: usize,
    /// `diff`: the second file, the largest channel difference that is no
    /// difference, the file read now (0 or 1), the heap's file buffer,
    /// inflated rows and each file's pixels, and the exit it comes to.
    other: [u8; PATH],
    other_len: usize,
    threshold: u32,
    diff_loader: doc_load::Loader,
    diff_file: usize,
    diff_buf: *mut u8,
    diff_raw: *mut u8,
    diff_raw_len: usize,
    diff_px: [*mut u8; 2],
    diff_w: [usize; 2],
    diff_h: [usize; 2],
    diff_exit: i32,
    input: [u8; PATH],
    input_len: usize,
    output: [u8; PATH],
    output_len: usize,
    model_loader: doc_load::Loader,
    each_loader: doc_load::Loader,
    /// `--events`: the script (`events.rs`), and `--commands -`: the
    /// commands it made, for stdout.
    events_loader: doc_load::Loader,
    events_len: usize,
    commands: bool,
    cmd_len: usize,
    cmd_sent: usize,
    // The compile.
    status: [u8; 4],
    status_len: usize,
    code: i32,
    doc_len: usize,
    doc_over: bool,
    // Data.
    model_len: usize,
    each_len: usize,
    header: data::Header,
    /// The next CSV record's offset, the records in all, and the current
    /// record's offset.
    each_at: usize,
    records: usize,
    row_at: usize,
    // Jobs: every record at every scale, each page of a paged document.
    job: usize,
    jobs: usize,
    npages: usize,
    page: usize,
    phase: u8,
    exit_code: i32,
    exit_sent: usize,
    /// Messages for stderr, and diagnostics being relayed.
    msg: [u8; 1024],
    msg_len: usize,
    msg_sent: usize,
    diag: [u8; 512],
    diag_len: usize,
    diag_sent: usize,
    // The frame.
    css_w: i32,
    css_h: i32,
    scale: i32,
    dev_w: i32,
    dev_h: i32,
    next_row: i32,
    clear: draw::Rgba,
    // The output.
    path: [u8; PATH + 1],
    path_len: usize,
    fd: i32,
    to_stdout: bool,
    written: usize,
    /// `compile`: the image's bytes handed to the sink.
    copied: usize,
    /// Bytes waiting for the sink (`obuf[opos..olen]`).
    opos: usize,
    olen: usize,
    renderer: *mut render::Renderer,
    model: model::Model,
    fonts: fonts::Fonts,
    images: images::Images,
    tree: Tree,
    work: layout::Work,
    list: DrawList,
    doc: [u8; DOC_BYTES],
    model_buf: [u8; DATA_BYTES],
    each_buf: [u8; DATA_BYTES],
    events_buf: [u8; events::EVENTS_BYTES],
    cmd: [u8; events::COMMANDS_BYTES],
    obuf: [u8; HDR + BAND_BYTES],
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

const STATE_SIZE: usize = core::mem::size_of::<Cli>();
fluxor_rt::module_facts! { state: Cli, arena: ARENA_BYTES }

/// The heap holds the glyph packs and the rasteriser.
const ARENA_BYTES: u32 = 96 * 1024 * 1024;

/// Copy a param's bytes into a fixed buffer; its length.
unsafe fn take(dst: &mut [u8], d: *const u8, len: usize) -> usize {
    let n = len.min(dst.len());
    dst[..n].copy_from_slice(core::slice::from_raw_parts(d, n));
    n
}

mod params_def {
    use super::p_u32;
    use super::Cli;

    fluxor_rt::define_params! {
        Cli;

        1, mode, str, 0
            => |s, d, len| { s.set_mode(core::slice::from_raw_parts(d, len)); };
        2, input, str, 0
            => |s, d, len| { s.input_len = super::take(&mut s.input, d, len); };
        3, output, str, 0
            => |s, d, len| {
                s.output_len = super::take(&mut s.output, d, len);
                // The applet's default (`-o` not given), which names the
                // format PNG for `-f`'s default_from: the default naming.
                let dflt = *b"{stem}.png";
                if s.output_len == dflt.len() && s.output.iter().zip(dflt.iter()).all(|(a, b)| a == b) {
                    s.output_len = 0;
                }
            };
        4, format, str, 0
            => |s, d, len| { s.set_format(core::slice::from_raw_parts(d, len)); };
        5, width, u32, 0
            => |s, d, len| { s.width = p_u32(d, len, 0, 0).min(super::MAX_CSS as u32) as i32; };
        6, height, str, 0
            => |s, d, len| { s.set_height(core::slice::from_raw_parts(d, len)); };
        7, size, str, 0
            => |s, d, len| { s.set_size(core::slice::from_raw_parts(d, len)); };
        8, scale, str, 0
            => |s, d, len| { s.set_scales(core::slice::from_raw_parts(d, len)); };
        9, pixels, str, 0
            => |s, d, len| { s.set_pixels(core::slice::from_raw_parts(d, len)); };
        10, doc_type, str, 0
            => |s, d, len| { s.set_type(core::slice::from_raw_parts(d, len)); };
        11, model, str, 0
            => |s, d, len| {
                if len > 0 {
                    s.model_loader.set_path(core::slice::from_raw_parts(d, len));
                }
            };
        12, each, str, 0
            => |s, d, len| {
                if len > 0 {
                    s.each_loader.set_path(core::slice::from_raw_parts(d, len));
                }
            };
        // Chunked: a list of glyph pack paths outgrows one 255-byte entry.
        13, fonts, str_chunked, 0, max super::fonts::MAX_FONTS_PARAM
            => |s, d, len| { s.fonts.append_param(core::slice::from_raw_parts(d, len)); };
        // `fonts` given a list asset (`${asset:<list>}`): the same packs; a
        // graph gives one of the two.
        22, font_packs, str_chunked, 0, max super::fonts::MAX_FONTS_PARAM
            => |s, d, len| { s.fonts.append_param(core::slice::from_raw_parts(d, len)); };
        14, time, str, 0
            => |s, d, len| { s.set_times(core::slice::from_raw_parts(d, len)); };
        15, frames, u32, 0
            => |s, d, len| { s.frames = p_u32(d, len, 0, 0); };
        16, fps, u32, 30
            => |s, d, len| { s.fps = p_u32(d, len, 0, 30); };
        17, scroll, str, 0
            => |s, d, len| { s.set_scroll(core::slice::from_raw_parts(d, len)); };
        18, events, str, 0
            => |s, d, len| {
                if len > 0 {
                    s.events_loader.set_path(core::slice::from_raw_parts(d, len));
                }
            };
        19, commands, str, 0
            => |s, d, len| {
                match super::trim(core::slice::from_raw_parts(d, len)) {
                    b"" => {}
                    b"-" => s.commands = true,
                    _ => s.bad = b"--commands: `-` (stdout); a file is not offered yet",
                }
            };
        20, other, str, 0
            => |s, d, len| { s.other_len = super::take(&mut s.other, d, len); };
        21, threshold, u32, 0
            => |s, d, len| { s.threshold = p_u32(d, len, 0, 0); };
    }
}

fn trim(mut s: &[u8]) -> &[u8] {
    while let [b' ', rest @ ..] = s {
        s = rest;
    }
    while let [rest @ .., b' '] = s {
        s = rest;
    }
    s
}

/// A whole number of at most 5 digits.
fn number(s: &[u8]) -> Option<i32> {
    let s = trim(s);
    if s.is_empty() || s.len() > 5 || !s.iter().all(u8::is_ascii_digit) {
        return None;
    }
    Some(s.iter().fold(0i32, |n, &c| n * 10 + (c - b'0') as i32))
}

/// A device pixel ratio in eighths (`1`, `1.25`, `1.5`, `2`, …); `None`
/// for a value that is not a whole number of eighths from 1 to 4 (never
/// rounded).
fn eighths(s: &[u8]) -> Option<i32> {
    let s = trim(s);
    let (whole, frac) = match s.iter().position(|&c| c == b'.') {
        Some(p) => (&s[..p], &s[p + 1..]),
        None => (s, &b""[..]),
    };
    let w = number(whole)?;
    if frac.len() > 6 || !frac.iter().all(u8::is_ascii_digit) {
        return None;
    }
    // The fraction in millionths, which an eighth is a whole number of.
    let mut f = 0i32;
    for k in 0..6 {
        f = f * 10 + frac.get(k).map_or(0, |&c| (c - b'0') as i32);
    }
    if f % 125_000 != 0 {
        return None;
    }
    let e = w * 8 + f / 125_000;
    (8..=32).contains(&e).then_some(e)
}

impl Cli {
    fn set_mode(&mut self, v: &[u8]) {
        self.mode = match trim(v) {
            b"" | b"render" => MODE_RENDER,
            b"check" => MODE_CHECK,
            b"compile" => MODE_COMPILE,
            b"inspect" => MODE_INSPECT,
            b"diff" => MODE_DIFF,
            _ => {
                self.bad = b"mode: not render, check, compile, inspect or diff";
                MODE_RENDER
            }
        };
    }

    fn set_format(&mut self, v: &[u8]) {
        self.format = match trim(v) {
            b"" | b"png" => F_PNG,
            b"ppm" => F_PPM,
            b"pam" => F_PAM,
            b"rgba" => F_RGBA,
            b"srf" => F_SRF,
            _ => {
                self.bad = b"--format: not png, ppm, pam, rgba or srf";
                F_PNG
            }
        };
    }

    fn set_pixels(&mut self, v: &[u8]) {
        self.pixels = match trim(v) {
            b"" | b"rgba8" => vr::FORMAT_RGBA8,
            b"rgb565" => vr::FORMAT_RGB565,
            _ => {
                self.bad = b"--pixels: not rgba8 or rgb565";
                vr::FORMAT_RGBA8
            }
        };
    }

    fn set_type(&mut self, v: &[u8]) {
        self.doc_type = match trim(v) {
            b"" | b"auto" => 0,
            b"html" => 1,
            b"svg" => 2,
            _ => {
                self.bad = b"--type: not html or svg";
                0
            }
        };
    }

    fn set_height(&mut self, v: &[u8]) {
        let v = trim(v);
        if v.is_empty() {
            return;
        }
        if v == b"auto" {
            self.height = AUTO;
            return;
        }
        match number(v) {
            Some(h) if h > 0 && h <= MAX_CSS => self.height = h,
            _ => self.bad = b"--height: not a whole number of CSS pixels or `auto`",
        }
    }

    fn set_size(&mut self, v: &[u8]) {
        let v = trim(v);
        if v.is_empty() {
            return;
        }
        let Some(x) = v.iter().position(|&c| c == b'x' || c == b'X') else {
            self.bad = b"--size: not <width>x<height>";
            return;
        };
        match (number(&v[..x]), number(&v[x + 1..])) {
            (Some(w), Some(h)) if w > 0 && h > 0 && w <= MAX_CSS && h <= MAX_CSS => {
                self.width = w;
                self.height = h;
            }
            _ => self.bad = b"--size: not <width>x<height> in whole CSS pixels",
        }
    }

    fn set_scales(&mut self, v: &[u8]) {
        self.nscales = 0;
        for part in v.split(|&c| c == b',') {
            let part = trim(part);
            if part.is_empty() {
                continue;
            }
            if self.nscales >= MAX_SCALES {
                self.bad = b"--scale: more than 8 ratios";
                return;
            }
            let Some(e) = eighths(part) else {
                self.bad = b"--scale: a ratio that is not a whole number of eighths from 1 to 4 (1, 1.25, 1.5, ... 4)";
                return;
            };
            let n = part.len().min(8);
            self.scale_text[self.nscales][..n].copy_from_slice(&part[..n]);
            self.scale_len[self.nscales] = n as u8;
            self.scales[self.nscales] = e;
            self.nscales += 1;
        }
    }

    /// `--time`: times on the document timeline, comma-separated, each
    /// `<n>s`, `<n>ms` or `<n>` ms.
    /// `--scroll`: offsets separated by spaces or `;`, each `y` or `x,y`
    /// (the viewport's), or `<name>=y` / `<name>=x,y` (a scroll
    /// container's: its `data-scroll` name, or `#id`); negative across in
    /// a right-to-left one.
    fn set_scroll(&mut self, v: &[u8]) {
        self.nscroll = 0;
        for item in v.split(|&c| c == b' ' || c == b';') {
            let item = trim(item);
            if item.is_empty() {
                continue;
            }
            let (key, at) = match item.iter().rposition(|&c| c == b'=') {
                Some(i) => (model::key(&item[..i]), &item[i + 1..]),
                None => (layout::ROOT_SCROLL, item),
            };
            let mut xy = [0i32; 2];
            let mut n = 0;
            for part in at.split(|&c| c == b',') {
                // A right-to-left container's offset across is negative
                // (`scrollLeft`).
                let part = trim(part);
                let (neg, part) = match part.strip_prefix(b"-") {
                    Some(p) => (true, p),
                    None => (false, part),
                };
                match micros(part, 1) {
                    Some(px) if n < 2 && px <= 1 << 20 => xy[n] = if neg { -px } else { px } as i32,
                    _ => n = 3,
                }
                n += 1;
            }
            if n > 2 || self.nscroll >= MAX_SCROLL_ARGS {
                self.bad = b"--scroll: `y`, `x,y`, `<name>=y` or `<name>=x,y` (a `data-scroll` name or `#id`), whole CSS pixels";
                return;
            }
            // One value is the vertical offset.
            let (x, y) = if n == 1 { (0, xy[0]) } else { (xy[0], xy[1]) };
            self.scroll[self.nscroll] = (key, x, y);
            self.nscroll += 1;
        }
    }

    fn set_times(&mut self, v: &[u8]) {
        self.ntimes = 0;
        for part in v.split(|&c| c == b',') {
            let part = trim(part);
            if part.is_empty() {
                continue;
            }
            let (num, k) = match (part.strip_suffix(b"ms"), part.strip_suffix(b"s")) {
                (Some(n), _) => (n, 1_000),
                (_, Some(n)) => (n, 1_000_000),
                _ => (part, 1_000),
            };
            let Some(us) = micros(num, k) else {
                self.bad = b"--time: a time is a number of seconds (`1.5s`) or milliseconds (`250ms`, `250`), not negative";
                return;
            };
            if self.ntimes >= MAX_TIMES {
                self.bad = b"--time: more than 1024 times";
                return;
            }
            self.times[self.ntimes] = us;
            self.ntimes += 1;
        }
    }

    /// Add `b` to the message for stderr.
    fn add(&mut self, b: &[u8]) {
        let n = b.len().min(self.msg.len() - self.msg_len);
        self.msg[self.msg_len..self.msg_len + n].copy_from_slice(&b[..n]);
        self.msg_len += n;
    }

    fn finish(&mut self, code: i32) {
        self.exit_code = code;
        self.phase = PH_EXIT;
    }

    /// Is the input an SVG document: `--type`, else its name.
    fn is_svg(&self) -> bool {
        match self.doc_type {
            1 => false,
            2 => true,
            _ => {
                let p = &self.input[..self.input_len];
                p.len() >= 4 && p[p.len() - 4..].eq_ignore_ascii_case(b".svg")
            }
        }
    }

    /// The input's file name without its directory and extension; for
    /// an http(s) URL, its path's last segment, its query and
    /// fragment dropped (`index` where the path has none, as `/`).
    fn stem(&self) -> &[u8] {
        let mut p = &self.input[..self.input_len];
        let ci = |s: &[u8], w: &[u8]| s.len() >= w.len() && s[..w.len()].eq_ignore_ascii_case(w);
        if ci(p, b"http://") || ci(p, b"https://") {
            let host = p.iter().position(|&c| c == b':').map_or(0, |i| i + 3);
            let end = p
                .iter()
                .position(|&c| c == b'?' || c == b'#')
                .unwrap_or(p.len());
            p = &p[..end.max(host)];
            let path = p[host..]
                .iter()
                .position(|&c| c == b'/')
                .map_or(p.len(), |i| host + i);
            p = &p[path..];
            if p.iter()
                .rposition(|&c| c == b'/')
                .is_none_or(|i| i + 1 == p.len())
            {
                return b"index";
            }
        }
        let base = match p.iter().rposition(|&c| c == b'/') {
            Some(i) => &p[i + 1..],
            None => p,
        };
        match base.iter().rposition(|&c| c == b'.') {
            Some(0) | None => base,
            Some(i) => &base[..i],
        }
    }

    fn ext(&self) -> &'static [u8] {
        if self.mode == MODE_COMPILE {
            return b"doc";
        }
        if self.mode == MODE_INSPECT {
            return b"json";
        }
        if self.format == F_PPM {
            b"ppm"
        } else if self.format == F_PAM {
            b"pam"
        } else if self.format == F_RGBA {
            b"rgba"
        } else if self.format == F_SRF {
            b"srf"
        } else {
            b"png"
        }
    }
}

// ---------------------------------------------------------------------------
// Channels and the sink
// ---------------------------------------------------------------------------

/// Write what `buf[*pos..len]` holds to `chan`; true once it is all out.
unsafe fn drain(sys: &SyscallTable, chan: i32, buf: &[u8], pos: &mut usize, len: usize) -> bool {
    while *pos < len {
        if chan < 0 {
            *pos = len;
            break;
        }
        let w = (sys.channel_write)(chan, buf.as_ptr().add(*pos), (len - *pos).min(4096));
        if w <= 0 {
            return false;
        }
        *pos += w as usize;
    }
    true
}

/// Relay the compiler's diagnostics to stderr.
unsafe fn relay(s: &mut Cli) {
    let sys = &*s.syscalls;
    loop {
        if s.diag_sent < s.diag_len {
            let mut pos = s.diag_sent;
            let done = drain(sys, s.stderr, &s.diag, &mut pos, s.diag_len);
            s.diag_sent = pos;
            if !done {
                return;
            }
        }
        if s.diag_in < 0 {
            return;
        }
        let r = (sys.channel_read)(s.diag_in, s.diag.as_mut_ptr(), s.diag.len());
        if r <= 0 {
            return;
        }
        s.diag_len = r as usize;
        s.diag_sent = 0;
    }
}

/// Send what `obuf[opos..olen]` holds to the output: stdout, or the file.
/// True once it is all out.
unsafe fn flush(s: &mut Cli) -> Result<bool, ()> {
    let sys = &*s.syscalls;
    while s.opos < s.olen {
        let n = (s.olen - s.opos).min(65536);
        let w = if s.to_stdout {
            (sys.channel_write)(s.stdout, s.obuf.as_ptr().add(s.opos), n)
        } else {
            let r = (sys.provider_call)(
                s.fd,
                fs::WRITE,
                ptr::null_mut(),
                0,
                s.obuf.as_mut_ptr().add(s.opos),
                n,
            );
            if r == answer::RETRY || r == answer::IN_PROGRESS {
                0
            } else if r < 0 {
                return Err(());
            } else {
                r
            }
        };
        if w <= 0 {
            return Ok(false);
        }
        s.opos += w as usize;
        s.written += w as usize;
    }
    s.opos = 0;
    s.olen = 0;
    Ok(true)
}

// ---------------------------------------------------------------------------
// The compile
// ---------------------------------------------------------------------------

/// Take the compiler's image, diagnostics and exit code. True once its
/// verdict is in.
unsafe fn take_compile(s: &mut Cli) -> bool {
    let sys = &*s.syscalls;
    relay(s);
    loop {
        if s.doc_in < 0 {
            break;
        }
        let room = DOC_BYTES - s.doc_len;
        if room == 0 {
            let mut sink = [0u8; 256];
            let r = (sys.channel_read)(s.doc_in, sink.as_mut_ptr(), sink.len());
            if r <= 0 {
                break;
            }
            s.doc_over = true;
            continue;
        }
        let r = (sys.channel_read)(s.doc_in, s.doc.as_mut_ptr().add(s.doc_len), room);
        if r <= 0 {
            break;
        }
        s.doc_len += r as usize;
    }
    while s.status_len < 4 && s.status_in >= 0 {
        let r = (sys.channel_read)(
            s.status_in,
            s.status.as_mut_ptr().add(s.status_len),
            4 - s.status_len,
        );
        if r <= 0 {
            break;
        }
        s.status_len += r as usize;
    }
    if s.status_len < 4 {
        if s.status_in >= 0 && stream_status(sys, s.status_in) != StreamStatus::Open {
            // The compiler stopped without a verdict.
            s.code = -1;
            return true;
        }
        return false;
    }
    s.code = i32::from_le_bytes(s.status);
    // Its image was written before its code: what the channel holds is
    // all of it. Its diagnostics too.
    true
}

/// The compiler's code as the command's.
fn compile_exit(code: i32) -> i32 {
    match code {
        0 => EXIT_OK,
        1 => EXIT_REFUSED,
        2 => EXIT_IO,
        _ => EXIT_CAPACITY,
    }
}

// ---------------------------------------------------------------------------
// Jobs and frames
// ---------------------------------------------------------------------------

/// Read the model and records files, and bind the glyph packs.
unsafe fn load(s: &mut Cli) -> Result<bool, ()> {
    let sys = &*s.syscalls;
    match s.fonts.poll(sys) {
        fonts::Load::Pending => return Ok(false),
        fonts::Load::Done => {}
        fonts::Load::Failed(_) => {
            fail!(s, EXIT_IO, b"cannot read a glyph pack");
            return Err(());
        }
    }
    if s.model_loader.path_len > 0 && s.model_len == 0 {
        match s.model_loader.poll(sys, &mut s.model_buf) {
            doc_load::Load::Pending => return Ok(false),
            doc_load::Load::Failed => {
                let p = s.model_loader.path;
                let n = s.model_loader.path_len;
                fail!(
                    s,
                    EXIT_IO,
                    b"--model: cannot read ",
                    &p[..n],
                    b" (or it is over 64 KiB)"
                );
                return Err(());
            }
            doc_load::Load::Done(n) => s.model_len = n,
        }
    }
    if s.each_loader.path_len > 0 && s.each_len == 0 {
        match s.each_loader.poll(sys, &mut s.each_buf) {
            doc_load::Load::Pending => return Ok(false),
            doc_load::Load::Failed => {
                let p = s.each_loader.path;
                let n = s.each_loader.path_len;
                fail!(
                    s,
                    EXIT_IO,
                    b"--each: cannot read ",
                    &p[..n],
                    b" (or it is over 64 KiB)"
                );
                return Err(());
            }
            doc_load::Load::Done(n) => s.each_len = n,
        }
    }
    if s.events_loader.path_len > 0 && s.events_len == 0 {
        match s.events_loader.poll(sys, &mut s.events_buf) {
            doc_load::Load::Pending => return Ok(false),
            doc_load::Load::Failed => {
                let p = s.events_loader.path;
                let n = s.events_loader.path_len;
                fail!(
                    s,
                    EXIT_IO,
                    b"--events: cannot read ",
                    &p[..n],
                    b" (or it is over 16 KiB)"
                );
                return Err(());
            }
            doc_load::Load::Done(n) => s.events_len = n,
        }
    }
    let bound = match document::Doc::parse(&s.doc[..s.doc_len]) {
        Ok(doc) => instance::bind_fonts(&doc, &s.fonts, &mut s.tree).is_ok(),
        Err(_) => {
            fail!(
                s,
                EXIT_CAPACITY,
                b"the compiler's image is not one this session reads"
            );
            return Err(());
        }
    };
    if !bound {
        fail!(
            s,
            EXIT_IO,
            b"the glyph packs are not the document's (--font)"
        );
        return Err(());
    }
    if s.model_len > 0 {
        // Read once to refuse it; each record reads it again.
        let src = &s.model_buf[..s.model_len];
        let read = data::apply_json(src, &mut s.model);
        s.model.clear();
        if let Err(e) = read {
            refusal(s, b"--model", e, false);
            return Err(());
        }
    }
    s.records = 1;
    if s.each_len > 0 {
        let src = &s.each_buf[..s.each_len];
        let mut at = 0usize;
        let mut h = data::Header::new();
        if let Err(e) = h.read(src, &mut at) {
            refusal(s, b"--each", e, true);
            return Err(());
        }
        s.header = h;
        s.each_at = at;
        match data::count_rows(src, at) {
            Ok(0) => {
                fail!(s, EXIT_USAGE, b"--each: the file holds no records");
                return Err(());
            }
            Ok(n) => s.records = n,
            Err(e) => {
                refusal(s, b"--each", e, true);
                return Err(());
            }
        }
    }
    if s.frames > 0 {
        if s.fps == 0 || s.frames as usize > MAX_TIMES {
            fail!(
                s,
                EXIT_USAGE,
                b"--frames: at most 1024 frames, at an --fps of 1 or more"
            );
            return Err(());
        }
        // Frame n at n / fps.
        s.ntimes = s.frames as usize;
        for n in 0..s.ntimes {
            s.times[n] = (n as i64 * 1_000_000)
                .checked_div(s.fps as i64)
                .unwrap_or(0);
        }
    }
    if s.events_len > 0 {
        // A frame for each capture (at the script's own times), or one
        // after the last action.
        match events::check(&s.events_buf[..s.events_len]) {
            Err(line) => {
                let mut d = [0u8; 12];
                let at = data::decimal(line as i32, &mut d);
                fail!(
                    s,
                    EXIT_USAGE,
                    b"--events: line ",
                    at,
                    b" is no action this CLI takes"
                );
                return Err(());
            }
            Ok(_) if s.ntimes > 1 => {
                fail!(
                    s,
                    EXIT_USAGE,
                    b"--events sets its own times: no --time list or --frames with it"
                );
                return Err(());
            }
            Ok(n) => {
                s.ntimes = n.clamp(1, MAX_TIMES);
                let t0 = s.times[0];
                s.times[..s.ntimes].fill(t0);
            }
        }
    } else if s.commands {
        fail!(
            s,
            EXIT_USAGE,
            b"--commands says what --events made the document send: give --events"
        );
        return Err(());
    }
    if s.commands && s.output_len == 1 && s.output[0] == b'-' {
        fail!(s, EXIT_USAGE, b"--commands - and -o - both want stdout");
        return Err(());
    }
    if s.ntimes == 0 {
        s.ntimes = 1;
        s.times[0] = 0;
    }
    s.jobs = s.records * s.nscales * s.ntimes;
    several(s)?;
    Ok(true)
}

/// Refuse what several outputs cannot do: PNG (one file an encoder), and
/// one name for them all.
fn several(s: &mut Cli) -> Result<(), ()> {
    if s.jobs > 1 && s.format == F_PNG {
        fail!(s, EXIT_USAGE, b"several PNG files from one run need Spectra's encode_image to write one file per frame \
(scratchpad wpba/spectra-request.md); give one --scale, one --time, no --each or --frames and a one-page document, or a raw format (ppm, pam, rgba, srf)");
        return Err(());
    }
    if s.jobs > 1 && s.output_len > 0 && !has(&s.output[..s.output_len], b'{') {
        fail!(s, EXIT_USAGE, b"-o names one file for several outputs; name each with {n}, {index}, {scale}, {frame}, {page} or a {field}");
        return Err(());
    }
    if s.jobs > 1 && s.output_len == 1 && s.output[0] == b'-' {
        fail!(
            s,
            EXIT_USAGE,
            b"-o - takes one output; this run makes several"
        );
        return Err(());
    }
    Ok(())
}

/// Report a data refusal, exit 2 (a usage error: the file is the
/// caller's) or 4 (a capacity).
fn refusal(s: &mut Cli, what: &[u8], e: data::Refusal, csv: bool) {
    let mut at = [0u8; 12];
    let at = data::decimal(e.at as i32, &mut at);
    let (ks, kn) = e.key;
    let src: &[u8] = if csv {
        &s.each_buf[..s.each_len]
    } else {
        &s.model_buf[..s.model_len]
    };
    let mut key = [0u8; 64];
    let kn = kn.min(64).min(src.len().saturating_sub(ks));
    key[..kn].copy_from_slice(&src[ks..ks + kn]);
    let capacity = e.msg.windows(5).any(|w| w == b"holds");
    let code = if capacity { EXIT_CAPACITY } else { EXIT_USAGE };
    if kn > 0 {
        fail!(
            s,
            code,
            what,
            b": byte ",
            at,
            b": \"",
            &key[..kn],
            b"\": ",
            e.msg
        );
    } else {
        fail!(s, code, what, b": byte ", at, b": ", e.msg);
    }
}

/// Lay the document out for the job's model at `w` x `h` CSS pixels.
fn compose(s: &mut Cli, w: i32, h: i32) {
    s.tree.clear();
    if let Ok(doc) = document::Doc::parse(&s.doc[..s.doc_len]) {
        instance::compose(&doc, &mut s.tree, &mut s.work, &s.model, w, h, &mut s.ui);
        let (clear, _, _) = instance::chrome(&doc);
        s.clear = clear;
    }
}

/// How far the content runs past a `w` x `h` viewport: whole pixels
/// right and down.
fn overflow(s: &Cli) -> (i32, i32) {
    match s.tree.scroll_state(layout::ROOT_SCROLL) {
        Some((_, _, mx, _, my)) => (
            (mx.max(0) + draw::FX - 1) / draw::FX,
            (my.max(0) + draw::FX - 1) / draw::FX,
        ),
        None => (0, 0),
    }
}

/// Start job `s.job`: its model, surface and draw list, and its output's
/// name.
unsafe fn start_job(s: &mut Cli) -> Result<(), ()> {
    s.page = s.job.checked_rem(s.npages).unwrap_or(0);
    let job = s.job.checked_div(s.npages).unwrap_or(0);
    let frame = job.checked_rem(s.ntimes).unwrap_or(0);
    let rest = job.checked_div(s.ntimes).unwrap_or(0);
    let record = rest.checked_div(s.nscales).unwrap_or(0);
    let si = rest.checked_rem(s.nscales).unwrap_or(0);
    s.scale = s.scales[si];
    // A fresh timeline: what runs from the start starts at 0, and the
    // frame is drawn at its time (`compose` below, at the end).
    s.ui = interact::Interaction::default();
    for &(key, x, y) in &s.scroll[..s.nscroll] {
        s.ui.scrolls.set_xy(key, x * draw::FX, y * draw::FX);
    }
    // The model: the file's values, then the record's.
    s.model.clear();
    if s.model_len > 0 {
        let src = &s.model_buf[..s.model_len];
        let _ = data::apply_json(src, &mut s.model);
    }
    if s.each_len > 0 {
        if si == 0 {
            s.row_at = s.each_at;
            let src = &s.each_buf[..s.each_len];
            let mut at = s.each_at;
            if let Err(e) = data::apply_row(src, &mut at, &s.header, &mut s.model) {
                refusal(s, b"--each", e, true);
                return Err(());
            }
            s.each_at = at;
        } else {
            let src = &s.each_buf[..s.each_len];
            let mut at = s.row_at;
            let _ = data::apply_row(src, &mut at, &s.header, &mut s.model);
        }
    }
    s.model.commit();
    // The surface.
    let svg = s.is_svg();
    let mut w = s.width;
    let mut h = s.height;
    if w == 0 {
        w = if svg { AUTO } else { HTML_W };
    }
    if h == 0 {
        h = AUTO;
    }
    let mut pager = instance::Pager::default();
    let paged = page_job(s, &mut pager);
    let unbroken = paged.is_err();
    let paged = paged.unwrap_or(None);
    if let Some((pw, ph, _)) = paged {
        w = pw;
        h = ph;
    }
    if w == AUTO {
        // An SVG document's own size: what its page lays its root out at.
        compose(s, 1, 1);
        let (ox, oy) = overflow(s);
        w = 1 + ox;
        if h == AUTO {
            h = 1 + oy;
        }
    }
    if h == AUTO {
        h = 1;
        for _ in 0..4 {
            compose(s, w, h);
            let (_, oy) = overflow(s);
            if oy == 0 {
                break;
            }
            h += oy;
        }
    }
    if w > MAX_CSS || h > MAX_CSS {
        fail!(
            s,
            EXIT_CAPACITY,
            b"the frame is larger than 16384 CSS pixels a side"
        );
        return Err(());
    }
    // A page lays out in its area; the frame is its whole box.
    let (lw, lh) = match paged {
        Some((_, _, a)) => (px(a.w), px(a.h)),
        None => (w, h),
    };
    compose(s, lw, lh);
    if s.times[frame] != 0 {
        s.ui.time.now = s.times[frame];
        compose(s, lw, lh);
    }
    if s.events_len > 0 {
        events::replay(s, lw, lh, frame);
    }
    if unbroken || paged.is_some() && pager.cut(&mut s.tree, &s.work).is_err() {
        let mut num = [0u8; 12];
        let k = data::decimal(s.page as i32 + 1, &mut num);
        fail!(
            s,
            EXIT_CAPACITY,
            b"page ",
            k,
            b": its content runs past the page area where Prism does not break it yet \
(a box other than a block, text or image, a float or positioned box, or a box's bottom padding \
or border across the page's end, a box with a height broken where a line moves on, or a page of \
another width after a break inside a line)"
        );
        return Err(());
    }
    s.css_w = w;
    s.css_h = h;
    s.dev_w = (w * s.scale + 4) / 8;
    s.dev_h = (h * s.scale + 4) / 8;
    if s.dev_w > MAX_DEV_W || s.dev_h > MAX_DEV_H {
        fail!(
            s,
            EXIT_CAPACITY,
            b"the frame is larger than the rasteriser draws (3840 device pixels wide, 16384 high)"
        );
        return Err(());
    }
    if s.format == F_PNG && (s.dev_w > PNG_MAX || s.dev_h > PNG_MAX) {
        fail!(
            s,
            EXIT_CAPACITY,
            b"the frame is larger than the PNG encoder's surface (2560 x 2560 device pixels; \
encode_image's max_width and max_height); a raw format (ppm, pam, rgba, srf) takes it"
        );
        return Err(());
    }
    if s.mode == MODE_INSPECT {
        s.inode = 0;
        return name_output(s, record, si, frame);
    }
    s.list.clear();
    // A page is white; the root's background covers its area (as
    // The reference browser prints).
    let clear = s.clear;
    if let Some((_, _, a)) = paged {
        s.clear = draw::Rgba(255, 255, 255, 255);
        s.list
            .push(draw::Op::FillRect(a.scaled(s.scale).snapped(), clear));
    }
    s.tree.paint(&s.work, &mut s.list, s.scale);
    // What did not fit was dropped: refused, never drawn short (the
    // compiler's frame estimate counts no dashes, dots or waves, whose
    // number is the laid-out length's).
    if s.tree.overflowed || s.list.overflowed {
        fail!(
            s,
            EXIT_CAPACITY,
            b"the frame needs more nodes or draw operations than a session holds"
        );
        return Err(());
    }
    // The rasteriser, once; each job a frame of its stream.
    let sys = &*s.syscalls;
    if s.renderer.is_null() {
        let size = render::Renderer::SIZE;
        let block = (sys.heap_alloc)(size as u32);
        if block.is_null() {
            fail!(s, EXIT_CAPACITY, b"the heap cannot hold the rasteriser");
            return Err(());
        }
        ptr::write_bytes(block, 0, size);
        s.renderer = render::Renderer::init(block, None, None, s.fonts.packs());
    }
    let r = &mut *s.renderer;
    if r.frame(
        s.dev_w as u16,
        s.dev_h as u16,
        s.clear,
        &s.list,
        &s.images,
        document::pictures_of(&s.doc[..s.doc_len]),
        s.fonts.packs(),
    )
    .is_err()
    {
        fail!(
            s,
            EXIT_CAPACITY,
            b"the frame's draw list is larger than the rasteriser holds"
        );
        return Err(());
    }
    s.next_row = 0;
    name_output(s, record, si, frame)
}

/// A paged document's page for this job, set on the tree: its sheet (CSS
/// px) and its area on it (fx). None for a document compiled for a
/// screen; `Err` where the page cannot be found again at its width.
#[allow(
    clippy::type_complexity,
    reason = "prism_cli's page job: a sheet and an area, or none, or a page not found again"
)]
fn page_job(
    s: &mut Cli,
    pager: &mut instance::Pager,
) -> Result<Option<(i32, i32, draw::Rect)>, ()> {
    let Ok(doc) = document::Doc::parse(&s.doc[..s.doc_len]) else {
        return Ok(None);
    };
    if doc.pages().1 == 0 {
        return Ok(None);
    }
    // The pages before this one, each laid out to find where it ends
    // (`count_pages` counted them).
    for _ in 0..s.page {
        s.tree.clear();
        if !matches!(
            pager.next(&doc, &mut s.tree, &mut s.work, &s.model, [0, 0]),
            Ok(true)
        ) {
            break;
        }
    }
    let Ok(Some([pw, ph, mt, mr, mb, ml])) =
        pager.start(&doc, &mut s.tree, &mut s.work, &s.model, [0, 0])
    else {
        return Err(());
    };
    let area = draw::Rect {
        x: ml,
        y: mt,
        w: pw - ml - mr,
        h: ph - mt - mb,
    };
    Ok(Some((px(pw), px(ph), area)))
}

/// A paged document's pages, each laid out to find where it ends (the
/// model file's values in the model): as many as its forced breaks make
/// and its flow runs past them; a page whose end is not broken yet ends
/// the count, refused when its job lays it out. 0 for a screen.
fn count_pages(s: &mut Cli) -> usize {
    let Ok(doc) = document::Doc::parse(&s.doc[..s.doc_len]) else {
        return 0;
    };
    if doc.pages().1 == 0 {
        return 0;
    }
    s.model.clear();
    if s.model_len > 0 {
        let _ = data::apply_json(&s.model_buf[..s.model_len], &mut s.model);
    }
    let mut pager = instance::Pager::default();
    let mut k = 0;
    while k < MAX_PAGE_JOBS {
        s.tree.clear();
        match pager.next(&doc, &mut s.tree, &mut s.work, &s.model, [0, 0]) {
            Ok(true) => k += 1,
            Ok(false) => break,
            Err(_) => return k + 1,
        }
    }
    k
}

/// The most pages one run draws.
const MAX_PAGE_JOBS: usize = 999;

/// Whole CSS px from fx.
fn px(v: i32) -> i32 {
    v.checked_div(draw::FX).unwrap_or(0)
}

/// `n` (a decimal, at most six places) times `k`, in whole microseconds.
fn micros(n: &[u8], k: i64) -> Option<i64> {
    let (whole, frac) = match n.iter().position(|&c| c == b'.') {
        Some(p) => (&n[..p], &n[p + 1..]),
        None => (n, &b""[..]),
    };
    if whole.len() + frac.len() == 0
        || whole.len() > 9
        || frac.len() > 6
        || !whole.iter().chain(frac).all(|c| c.is_ascii_digit())
    {
        return None;
    }
    let mut v = 0i64;
    for &c in whole.iter().chain(frac) {
        v = v * 10 + (c - b'0') as i64;
    }
    let mut d = 1i64;
    for _ in 0..frac.len() {
        d *= 10;
    }
    (v * k).checked_div(d)
}

/// Whether `s` holds byte `b`.
#[allow(
    clippy::manual_contains,
    reason = "prism_cli's byte search: `slice::contains` links memchr, which a PIC module cannot"
)]
fn has(s: &[u8], b: u8) -> bool {
    s.iter().any(|&c| c == b)
}

/// The output's path for the job: `-o` with its fields expanded, or
/// `<stem>.<ext>`.
fn name_output(s: &mut Cli, record: usize, si: usize, frame: usize) -> Result<(), ()> {
    let mut tpl = [0u8; PATH];
    let tn = if s.output_len > 0 {
        tpl[..s.output_len].copy_from_slice(&s.output[..s.output_len]);
        s.output_len
    } else {
        let mut n = 0;
        let mut put = |b: &[u8]| {
            let k = b.len().min(PATH - n);
            tpl[n..n + k].copy_from_slice(&b[..k]);
            n += k;
        };
        put(b"{stem}");
        if s.nscales > 1 {
            put(b"@{scale}x");
        }
        if s.records > 1 {
            put(b"-{n}");
        }
        if s.ntimes > 1 {
            put(b"-{frame}");
        }
        if s.npages > 1 {
            put(b"-{page}");
        }
        put(b".");
        put(s.ext());
        n
    };
    if tn == 1 && tpl[0] == b'-' {
        s.to_stdout = true;
        s.path_len = 0;
        return Ok(());
    }
    s.to_stdout = false;
    let mut out = [0u8; PATH + 1];
    let mut n = 0usize;
    let mut i = 0usize;
    let mut over = false;
    while i < tn {
        let c = tpl[i];
        if c != b'{' {
            if n < PATH {
                out[n] = c;
                n += 1;
            } else {
                over = true;
            }
            i += 1;
            continue;
        }
        let Some(end) = tpl[i..tn].iter().position(|&c| c == b'}') else {
            fail!(s, EXIT_USAGE, b"-o: a `{` with no `}`");
            return Err(());
        };
        let name = &tpl[i + 1..i + end];
        let mut v = [0u8; 64];
        let vn: usize;
        let mut num = [0u8; 12];
        if name == b"stem" {
            let st = s.stem();
            vn = st.len().min(64);
            v[..vn].copy_from_slice(&st[..vn]);
        } else if name == b"n" || name == b"index" {
            let k = if name == b"n" { record + 1 } else { record };
            let d = data::decimal(k as i32, &mut num);
            vn = d.len();
            v[..vn].copy_from_slice(d);
        } else if name == b"frame" {
            // Four digits at least, so the files sort in time order.
            let d = data::decimal(frame as i32, &mut num);
            let pad = 4usize.saturating_sub(d.len());
            v[..pad].fill(b'0');
            v[pad..pad + d.len()].copy_from_slice(d);
            vn = pad + d.len();
        } else if name.iter().eq(b"page".iter()) {
            // From 1, as a printed page is numbered.
            let d = data::decimal(s.page as i32 + 1, &mut num);
            vn = d.len();
            v[..vn].copy_from_slice(d);
        } else if name == b"scale" {
            vn = s.scale_len[si] as usize;
            v[..vn].copy_from_slice(&s.scale_text[si][..vn]);
        } else if s.each_len > 0 && (0..s.header.count).any(|c| s.header.name(c) == name) {
            let src = &s.each_buf[..s.each_len];
            vn = data::cell(src, s.row_at, &s.header, name, &mut v);
            // A field names a file: no directory may come from data.
            if has(&v[..vn], b'/') || vn == 0 || v[..vn] == *b".." {
                fail!(
                    s,
                    EXIT_USAGE,
                    b"-o: the field {",
                    name,
                    b"} is empty or holds a `/` in a record"
                );
                return Err(());
            }
        } else {
            fail!(
                s,
                EXIT_USAGE,
                b"-o: {",
                name,
                b"} is not stem, n, index, scale, frame, page or a column of --each"
            );
            return Err(());
        }
        for &b in &v[..vn] {
            if n < PATH {
                out[n] = b;
                n += 1;
            } else {
                over = true;
            }
        }
        i += end + 1;
    }
    if over || n == 0 {
        fail!(
            s,
            EXIT_USAGE,
            b"-o: the path is empty or longer than 255 bytes"
        );
        return Err(());
    }
    s.path = out;
    s.path_len = n;
    Ok(())
}

/// Open the job's output file (truncated). True once it is open.
unsafe fn open_output(s: &mut Cli) -> Result<bool, ()> {
    if s.to_stdout {
        return Ok(true);
    }
    let sys = &*s.syscalls;
    let mut p = s.path;
    // A file the run replaces: gone first, so a shorter one leaves no tail.
    let u = (sys.provider_call)(
        -1,
        fs::UNLINK,
        p.as_mut_ptr(),
        s.path_len,
        ptr::null_mut(),
        0,
    );
    if u == answer::RETRY || u == answer::IN_PROGRESS {
        return Ok(false);
    }
    let fd = (sys.provider_call)(
        -1,
        fs::OPEN_CREATE,
        p.as_mut_ptr(),
        s.path_len,
        ptr::null_mut(),
        0,
    );
    if fd == answer::RETRY || fd == answer::IN_PROGRESS {
        return Ok(false);
    }
    if fd < 0 {
        let path = s.path;
        let n = s.path_len;
        fail!(s, EXIT_IO, b"cannot write ", &path[..n]);
        return Err(());
    }
    s.fd = fd;
    s.written = 0;
    Ok(true)
}

/// Put the raw format's header in the output buffer.
fn raw_header(s: &mut Cli) {
    let mut n = 0usize;
    let mut put = |s: &mut Cli, b: &[u8]| {
        s.obuf[n..n + b.len()].copy_from_slice(b);
        n += b.len();
    };
    let mut wd = [0u8; 12];
    let mut hd = [0u8; 12];
    let wt = data::decimal(s.dev_w, &mut wd);
    let ht = data::decimal(s.dev_h, &mut hd);
    match s.format {
        F_PPM => {
            put(s, b"P6\n");
            put(s, wt);
            put(s, b" ");
            put(s, ht);
            put(s, b"\n255\n");
        }
        F_PAM => {
            put(s, b"P7\nWIDTH ");
            put(s, wt);
            put(s, b"\nHEIGHT ");
            put(s, ht);
            put(s, b"\nDEPTH 4\nMAXVAL 255\nTUPLTYPE RGB_ALPHA\nENDHDR\n");
        }
        F_SRF => {
            let mut h = [0u8; SRF_HDR];
            h[0..4].copy_from_slice(&vr::MAGIC);
            h[4..6].copy_from_slice(&(s.dev_w as u16).to_le_bytes());
            h[6..8].copy_from_slice(&(s.dev_h as u16).to_le_bytes());
            h[8] = s.pixels;
            put(s, &h);
        }
        _ => {}
    }
    s.opos = 0;
    s.olen = n;
}

fluxor_rt::name_table!(
    KINDS = [
        b"column", b"row", b"grid", b"stack", b"text", b"box", b"image", b"run", b"block",
        b"table", b"tbody", b"tr"
    ]
);

/// The next of the laid-out tree as JSON into the output buffer (`inspect
/// layout`): an object of the viewport and `boxes`, each node
/// in document order (the order the reference browser oracle compares) with its
/// depth, kind and border box in CSS px, a scroll container's offsets,
/// `hidden` for one not laid out. `s.inode` counts the nodes written; one
/// past the last is the end.
fn inspect_some(s: &mut Cli) {
    let cap = s.obuf.len() - 256;
    let mut o = Put {
        b: &mut s.obuf,
        n: 0,
    };
    let len = s.tree.len();
    let mut dd = [0u8; 12];
    let mut d = [0u8; 24];
    if s.inode == 0 {
        o.put(b"{\"width\":");
        o.put(data::decimal(s.css_w, &mut dd));
        o.put(b",\"height\":");
        o.put(data::decimal(s.css_h, &mut dd));
        o.put(b",\"boxes\":[");
    }
    while s.inode < len && o.n < cap {
        let id = s.inode as u16;
        let node = *s.tree.node(id);
        let mut depth = 0;
        let mut p = s.tree.parent_of(id);
        while p != layout::NONE && depth < 64 {
            depth += 1;
            p = s.tree.parent_of(p);
        }
        o.put(if s.inode == 0 { b"\n{" } else { b",\n{" });
        o.put(b"\"depth\":");
        o.put(data::decimal(depth, &mut dd));
        o.put(b",\"kind\":\"");
        o.put(KINDS.get(node.kind as usize));
        o.put(b"\"");
        if node.hidden {
            o.put(b",\"hidden\":true");
        } else {
            let r = node.rect;
            o.put(b",\"x\":");
            o.put(px_text(r.x, &mut d));
            o.put(b",\"y\":");
            o.put(px_text(r.y, &mut d));
            o.put(b",\"w\":");
            o.put(px_text(r.w, &mut d));
            o.put(b",\"h\":");
            o.put(px_text(r.h, &mut d));
            if node.scroll_key != 0 {
                o.put(b",\"scroll\":[");
                o.put(px_text(node.scroll_x, &mut d));
                o.put(b",");
                o.put(px_text(node.scroll, &mut d));
                o.put(b"]");
            }
        }
        o.put(b"}");
        s.inode += 1;
    }
    if s.inode == len {
        o.put(b"\n]}\n");
        s.inode += 1;
    }
    let n = o.n;
    s.opos = 0;
    s.olen = n;
}

/// Bytes put one after another into a buffer.
struct Put<'a> {
    b: &'a mut [u8],
    n: usize,
}

impl Put<'_> {
    fn put(&mut self, x: &[u8]) {
        let k = x.len().min(self.b.len() - self.n);
        self.b[self.n..self.n + k].copy_from_slice(&x[..k]);
        self.n += k;
    }
}

/// `v` fx as CSS px, exactly: whole, or with up to six decimals.
fn px_text(v: i32, out: &mut [u8; 24]) -> &[u8] {
    let neg = v < 0;
    let a = v.unsigned_abs();
    let (whole, frac) = (a / draw::FX as u32, a % draw::FX as u32);
    let mut n = 0;
    if neg {
        out[0] = b'-';
        n = 1;
    }
    let mut d = [0u8; 12];
    let w = data::decimal(whole as i32, &mut d);
    out[n..n + w.len()].copy_from_slice(w);
    n += w.len();
    if frac != 0 {
        // A 64th is 15625 millionths.
        let mut f = frac * 15625;
        out[n] = b'.';
        n += 1;
        let mut k = 0;
        while f != 0 && k < 6 {
            out[n] = b'0' + (f / 100_000) as u8;
            f = f % 100_000 * 10;
            n += 1;
            k += 1;
        }
    }
    &out[..n]
}

/// Draw the next band into the output buffer: a raster record for the
/// encoder, or the raw format's pixels.
unsafe fn next_band(s: &mut Cli) {
    let rows = BAND_ROWS.min(s.dev_h - s.next_row);
    let png = s.format == F_PNG;
    // The pixels' format: the encoder's and SRF's as asked; RGBA8 for the
    // rest.
    let fmt = if png || s.format == F_SRF {
        s.pixels
    } else {
        vr::FORMAT_RGBA8
    };
    let bpp = if fmt == vr::FORMAT_RGB565 { 2 } else { 4 };
    let at = if png { HDR } else { 0 };
    if s.mode == MODE_DIFF {
        // The delta's rows.
        let n = (s.dev_w * rows) as usize * 4;
        let from = core::slice::from_raw_parts(
            s.diff_px[1].add(s.next_row as usize * s.dev_w as usize * 4),
            n,
        );
        s.obuf[at..at + n].copy_from_slice(from);
    } else {
        let r = &mut *s.renderer;
        r.band(s.next_row, rows, s.dev_w, &mut s.obuf[at..], fmt);
    }
    let mut len = (s.dev_w * rows) as usize * bpp;
    if png {
        let h = vr::Header {
            surface_w: s.dev_w as u16,
            surface_h: s.dev_h as u16,
            format: fmt,
            flags: if s.next_row + rows >= s.dev_h {
                vr::FLAG_LAST
            } else {
                0
            },
            x: 0,
            y: s.next_row as u16,
            w: s.dev_w as u16,
            h: rows as u16,
        };
        let _ = h.write(&mut s.obuf[..HDR]);
        len += HDR;
    } else if s.format == F_PPM {
        // RGB: alpha dropped (PAM keeps it).
        let px = (s.dev_w * rows) as usize;
        for i in 0..px {
            s.obuf[i * 3] = s.obuf[i * 4];
            s.obuf[i * 3 + 1] = s.obuf[i * 4 + 1];
            s.obuf[i * 3 + 2] = s.obuf[i * 4 + 2];
        }
        len = px * 3;
    }
    s.opos = 0;
    s.olen = len;
    s.next_row += rows;
}

/// Send the band in hand to the encoder; true once it is all out.
unsafe fn send_raster(s: &mut Cli) -> bool {
    let sys = &*s.syscalls;
    let mut pos = s.opos;
    let done = drain(sys, s.raster_out, &s.obuf, &mut pos, s.olen);
    s.opos = pos;
    s.encoded = true;
    if done {
        s.opos = 0;
        s.olen = 0;
    }
    done
}

unsafe fn close_output(s: &mut Cli) {
    if s.fd >= 0 {
        let sys = &*s.syscalls;
        (sys.provider_call)(s.fd, fs::CLOSE, ptr::null_mut(), 0, ptr::null_mut(), 0);
        s.fd = -1;
    }
}

// ---------------------------------------------------------------------------
// The module
// ---------------------------------------------------------------------------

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
    reason = "prism_cli's module_new is the kernel's fixed eight-argument entry point"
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
        let s = &mut *(state as *mut Cli);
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
        let sys = &*s.syscalls;
        s.doc_in = in_chan;
        s.status_in = dev_channel_port(sys, 0, 1);
        s.diag_in = dev_channel_port(sys, 0, 2);
        s.enc_in = dev_channel_port(sys, 0, 3);
        s.stdout = out_chan;
        s.stderr = dev_channel_port(sys, 1, 1);
        s.exit_out = dev_channel_port(sys, 1, 2);
        s.raster_out = dev_channel_port(sys, 1, 3);
        s.fd = -1;
        s.pixels = vr::FORMAT_RGBA8;
        if !params.is_null() && params_len >= 4 && *params == 0xFE && *params.add(1) == 0x01 {
            params_def::parse_tlv(s, params, params_len);
        } else {
            params_def::set_defaults(s);
        }
        if s.nscales == 0 && s.bad.is_empty() {
            s.set_scales(b"1");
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
    let s = unsafe { &mut *(state as *mut Cli) };
    unsafe { step(s) }
}

unsafe fn step(s: &mut Cli) -> StepReturn {
    if !s.bad.is_empty() && s.phase < PH_EXIT {
        let bad = s.bad;
        s.bad = b"";
        fail!(s, EXIT_USAGE, bad);
    }
    for _ in 0..64 {
        match s.phase {
            PH_COMPILE if s.mode == MODE_DIFF => s.phase = PH_DIFF,
            PH_DIFF => match diff(s) {
                Ok(true) if s.output_len > 0 => s.phase = PH_OPEN,
                Ok(true) => s.finish(s.diff_exit),
                Ok(false) => return StepReturn::Continue,
                Err(()) => {}
            },
            PH_COMPILE => {
                if !take_compile(s) {
                    return StepReturn::Continue;
                }
                relay(s);
                if s.code != 0 {
                    let code = if s.code < 0 {
                        say!(s, b"the compiler stopped without a verdict");
                        EXIT_CAPACITY
                    } else {
                        compile_exit(s.code)
                    };
                    s.finish(code);
                    continue;
                }
                if s.doc_over {
                    fail!(
                        s,
                        EXIT_CAPACITY,
                        b"the document image is larger than the session holds"
                    );
                    continue;
                }
                match s.mode {
                    MODE_CHECK => s.finish(EXIT_OK),
                    MODE_COMPILE => {
                        if name_output(s, 0, 0, 0).is_ok() {
                            s.phase = PH_COPY;
                        }
                    }
                    _ => s.phase = PH_LOAD,
                }
            }
            PH_COPY => {
                if s.fd < 0 && !s.to_stdout {
                    match open_output(s) {
                        Ok(false) => return StepReturn::Continue,
                        Err(()) => continue,
                        Ok(true) => {}
                    }
                }
                match flush(s) {
                    Ok(true) => {}
                    Ok(false) => return StepReturn::Continue,
                    Err(()) => {
                        let path = s.path;
                        let n = s.path_len;
                        fail!(s, EXIT_IO, b"cannot write ", &path[..n]);
                        continue;
                    }
                }
                if s.copied >= s.doc_len {
                    s.phase = PH_CLOSE;
                    continue;
                }
                let n = (s.doc_len - s.copied).min(65536);
                let (a, b) = (s.copied, s.copied + n);
                s.obuf[..n].copy_from_slice(&s.doc[a..b]);
                s.opos = 0;
                s.olen = n;
                s.copied = b;
            }
            PH_LOAD => match load(s) {
                Ok(true) => {
                    // A paged document (`--pages`): each page a job.
                    s.npages = count_pages(s).max(1);
                    s.jobs *= s.npages;
                    if several(s).is_ok() {
                        s.job = 0;
                        s.phase = PH_JOB;
                    }
                }
                Ok(false) => return StepReturn::Continue,
                Err(()) => {}
            },
            PH_JOB => {
                if start_job(s).is_ok() {
                    s.phase = PH_OPEN;
                }
            }
            PH_OPEN => match open_output(s) {
                Ok(true) if s.mode == MODE_INSPECT => s.phase = PH_INSPECT,
                Ok(true) => {
                    if s.format != F_PNG {
                        raw_header(s);
                    }
                    s.phase = PH_BANDS;
                }
                Ok(false) => return StepReturn::Continue,
                Err(()) => {}
            },
            PH_BANDS => {
                if s.format == F_PNG {
                    if !send_raster(s) {
                        return StepReturn::Continue;
                    }
                    if s.next_row >= s.dev_h {
                        s.phase = PH_ENCODED;
                        continue;
                    }
                } else {
                    match flush(s) {
                        Ok(true) => {}
                        Ok(false) => return StepReturn::Continue,
                        Err(()) => {
                            let path = s.path;
                            let n = s.path_len;
                            fail!(s, EXIT_IO, b"cannot write ", &path[..n]);
                            continue;
                        }
                    }
                    if s.next_row >= s.dev_h {
                        s.phase = PH_CLOSE;
                        continue;
                    }
                }
                next_band(s);
            }
            PH_INSPECT => {
                match flush(s) {
                    Ok(true) => {}
                    Ok(false) => return StepReturn::Continue,
                    Err(()) => {
                        let path = s.path;
                        let n = s.path_len;
                        fail!(s, EXIT_IO, b"cannot write ", &path[..n]);
                        continue;
                    }
                }
                if s.inode > s.tree.len() {
                    s.phase = PH_CLOSE;
                    continue;
                }
                inspect_some(s);
            }
            PH_ENCODED => {
                match flush(s) {
                    Ok(true) => {}
                    Ok(false) => return StepReturn::Continue,
                    Err(()) => {
                        let path = s.path;
                        let n = s.path_len;
                        fail!(s, EXIT_IO, b"cannot write ", &path[..n]);
                        continue;
                    }
                }
                if s.enc_in < 0 {
                    s.phase = PH_CLOSE;
                    continue;
                }
                let sys = &*s.syscalls;
                let r = (sys.channel_read)(s.enc_in, s.obuf.as_mut_ptr(), 65536);
                if r > 0 {
                    s.opos = 0;
                    s.olen = r as usize;
                    continue;
                }
                match stream_status(sys, s.enc_in) {
                    StreamStatus::Open => return StepReturn::Continue,
                    StreamStatus::Ended => s.phase = PH_CLOSE,
                    StreamStatus::Failed => {
                        fail!(
                            s,
                            EXIT_IO,
                            b"the PNG encoder stopped before the end of the frame (encode_image's log says why)"
                        );
                    }
                    StreamStatus::NeverStarted => {
                        fail!(
                            s,
                            EXIT_CAPACITY,
                            b"the PNG encoder refused the frame (encode_image's log says why)"
                        );
                    }
                }
            }
            PH_CLOSE => {
                close_output(s);
                s.job += 1;
                if s.mode == MODE_RENDER && s.job < s.jobs {
                    s.phase = PH_JOB;
                } else if s.mode == MODE_DIFF {
                    s.finish(s.diff_exit);
                } else {
                    s.finish(EXIT_OK);
                }
            }
            PH_EXIT => {
                close_output(s);
                relay(s);
                let sys = &*s.syscalls;
                // `--commands -`: what the script made the document send.
                let mut pos = s.cmd_sent;
                let out = drain(sys, s.stdout, &s.cmd, &mut pos, s.cmd_len);
                s.cmd_sent = pos;
                if !out {
                    return StepReturn::Continue;
                }
                let mut pos = s.msg_sent;
                let out = drain(sys, s.stderr, &s.msg, &mut pos, s.msg_len);
                s.msg_sent = pos;
                if !out {
                    return StepReturn::Continue;
                }
                let code = s.exit_code.to_le_bytes();
                let mut pos = s.exit_sent;
                if !drain(sys, s.exit_out, &code, &mut pos, 4) {
                    s.exit_sent = pos;
                    return StepReturn::Continue;
                }
                s.exit_sent = pos;
                s.phase = PH_DONE;
            }
            // The exit record ends the run (cli_out); an encoder given no
            // frame is left waiting rather than told the frame ended short.
            _ if !s.encoded && s.raster_out >= 0 => return StepReturn::Continue,
            _ => return StepReturn::Done,
        }
    }
    // The step's turns ran out with the run still moving: it goes on in
    // the next pass.
    dev_wake_self(&*s.syscalls);
    StepReturn::Continue
}

// ---------------------------------------------------------------------------
// diff
// ---------------------------------------------------------------------------

/// `diff`: read and decode each file, then compare them; true when done
/// (`diff_exit` set, the result on stdout, the delta in `diff_px[1]` and
/// the frame's size and name set for `output`).
unsafe fn diff(s: &mut Cli) -> Result<bool, ()> {
    let sys = &*s.syscalls;
    if s.diff_buf.is_null() {
        s.diff_buf = (sys.heap_alloc)(DIFF_FILE as u32);
        if s.diff_buf.is_null() {
            fail!(s, EXIT_CAPACITY, b"the heap cannot hold the files");
            return Err(());
        }
        s.format = F_PNG;
        s.pixels = vr::FORMAT_RGBA8;
    }
    while s.diff_file < 2 {
        let k = s.diff_file;
        let (path, n) = if k == 0 {
            (s.input, s.input_len)
        } else {
            (s.other, s.other_len)
        };
        if s.diff_loader.path_len == 0 {
            ptr::write_bytes(&mut s.diff_loader as *mut doc_load::Loader, 0, 1);
            s.diff_loader.set_path(&path[..n]);
        }
        let buf = core::slice::from_raw_parts_mut(s.diff_buf, DIFF_FILE);
        let len = match s.diff_loader.poll(sys, buf) {
            doc_load::Load::Pending => return Ok(false),
            doc_load::Load::Failed => {
                fail!(
                    s,
                    EXIT_IO,
                    b"cannot read ",
                    &path[..n],
                    b" (or it is over 32 MiB)"
                );
                return Err(());
            }
            doc_load::Load::Done(len) => len,
        };
        let file = &buf[..len];
        let why = match png::info(file) {
            Ok(i) if i.w * i.h > DIFF_PIXELS => {
                Err(&b"an image of more than 4 Mi pixels is not compared"[..])
            }
            Ok(i) => {
                if i.raw_len() > s.diff_raw_len {
                    s.diff_raw = (sys.heap_alloc)(i.raw_len() as u32);
                    s.diff_raw_len = i.raw_len();
                }
                let px = (sys.heap_alloc)((i.w * i.h * 4) as u32);
                if s.diff_raw.is_null() || px.is_null() {
                    fail!(s, EXIT_CAPACITY, b"the heap cannot hold the images");
                    return Err(());
                }
                s.diff_px[k] = px;
                s.diff_w[k] = i.w;
                s.diff_h[k] = i.h;
                let raw = core::slice::from_raw_parts_mut(s.diff_raw, i.raw_len());
                let out = core::slice::from_raw_parts_mut(px, i.w * i.h * 4);
                png::decode(file, &i, raw, out)
            }
            Err(e) => Err(e),
        };
        if let Err(why) = why {
            fail!(s, EXIT_IO, &path[..n], b": ", why);
            return Err(());
        }
        s.diff_loader.path_len = 0;
        s.diff_file += 1;
    }
    let mut t = Put {
        b: &mut s.cmd,
        n: 0,
    };
    let mut d = [0u8; 12];
    let (w, h) = (s.diff_w[0], s.diff_h[0]);
    if (w, h) != (s.diff_w[1], s.diff_h[1]) {
        for k in 0..2 {
            t.put(if k == 0 { b"sizes differ: " } else { b" and " });
            t.put(data::decimal(s.diff_w[k] as i32, &mut d));
            t.put(b"x");
            t.put(data::decimal(s.diff_h[k] as i32, &mut d));
        }
        t.put(b"\n");
        s.cmd_len = t.n;
        s.output_len = 0;
        s.diff_exit = 1;
        return Ok(true);
    }
    let a = core::slice::from_raw_parts(s.diff_px[0], w * h * 4);
    let b = core::slice::from_raw_parts_mut(s.diff_px[1], w * h * 4);
    let (mut count, mut most) = (0i32, 0i32);
    let (mut x0, mut y0, mut x1, mut y1) = (w, h, 0, 0);
    let mut row = 0;
    for p in 0..w * h {
        let (x, y) = (p - w * row, row);
        if x + 1 == w {
            row += 1;
        }
        let q = &mut b[p * 4..p * 4 + 4];
        let mut m = 0;
        for c in 0..4 {
            m = m.max((a[p * 4 + c] as i32 - q[c] as i32).abs());
        }
        if m > s.threshold as i32 {
            count += 1;
            most = most.max(m);
            (x0, y0, x1, y1) = (x0.min(x), y0.min(y), x1.max(x), y1.max(y));
            q.copy_from_slice(&[255, 0, 0, 255]);
        } else {
            // A third: 85/256, so nothing divides.
            let dim = |v: u8| ((v as u32 * 85) >> 8) as u8;
            q.copy_from_slice(&[dim(q[0]), dim(q[1]), dim(q[2]), 255]);
        }
    }
    if count == 0 {
        t.put(b"identical\n");
    } else {
        t.put(data::decimal(count, &mut d));
        t.put(b" pixels differ, by at most ");
        t.put(data::decimal(most, &mut d));
        t.put(b", in x ");
        t.put(data::decimal(x0 as i32, &mut d));
        t.put(b"-");
        t.put(data::decimal(x1 as i32, &mut d));
        t.put(b", y ");
        t.put(data::decimal(y0 as i32, &mut d));
        t.put(b"-");
        t.put(data::decimal(y1 as i32, &mut d));
        t.put(b"\n");
    }
    s.cmd_len = t.n;
    s.diff_exit = (count > 0) as i32;
    if s.output_len > 0 {
        if w as i32 > PNG_MAX || h as i32 > PNG_MAX {
            fail!(
                s,
                EXIT_CAPACITY,
                b"-o: the delta is larger than the PNG encoder's surface (2560 x 2560)"
            );
            return Err(());
        }
        s.dev_w = w as i32;
        s.dev_h = h as i32;
        s.next_row = 0;
        let n = s.output_len;
        s.path[..n].copy_from_slice(&s.output[..n]);
        s.path_len = n;
        s.to_stdout = n == 1 && s.output[0] == b'-';
        if s.to_stdout {
            // The PNG is stdout's: the verdict goes to stderr.
            let n = s.cmd_len;
            s.cmd_len = 0;
            s.msg[..n].copy_from_slice(&s.cmd[..n]);
            s.msg_len = n;
        }
    }
    Ok(true)
}

fluxor_rt::wasm_entry!();
