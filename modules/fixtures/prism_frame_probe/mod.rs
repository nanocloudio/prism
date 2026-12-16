//! Frame probe (fixture PIC module).
//!
//! Renders the session's frame for the surface its params describe, writes
//! the SRF1 header and its pixels to `frame` (RGB565 LE, or RGBA8 with
//! `format` 1, as the session's `format` param), and finishes. Running it on a
//! host and running prism_session in a browser at the same surface must give
//! the same bytes.

#![cfg_attr(any(target_os = "none", target_arch = "wasm32"), no_std)]

use core::ffi::c_void;
use core::ptr;

use abi::SyscallTable;
use fluxor_abi as abi;

use fluxor_rt::*;

#[path = "../../common/anim.rs"]
pub mod anim;
#[path = "../demo.rs"]
pub mod demo;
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
#[path = "../../common/model.rs"]
pub mod model;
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

/// Largest document image the probe reads.
const DOC_BYTES: usize = caps::HOST[caps::C_DOC_BYTES] as usize;
/// The largest path pack held.
const PATHS_BYTES: usize = 256 * 1024;
const MAX_W: i32 = 1280;
const MAX_H: i32 = 1024;
const MAX_SCALE: i32 = 3;
const BAND_ROWS: i32 = 32;
const BAND_BYTES: usize = (MAX_W * MAX_SCALE * BAND_ROWS * 4) as usize;
const SRF1_HDR_LEN: usize = 10;
const CHUNK_BYTES: usize = 1024;

#[repr(C)]
struct Probe {
    syscalls: *const SyscallTable,
    out: i32,
    width: i32,
    height: i32,
    /// Device pixel ratio (1 to 3), and the device size it gives.
    scale: i32,
    dev_w: i32,
    dev_h: i32,
    /// The stand-in application's state, as a session would hold it after
    /// some input: albums and tracks plus one, 0 for none.
    open: u32,
    album: u32,
    track: u32,
    playing: bool,
    /// The node with a visible focus ring: its verb's index in
    /// `demo::verb_name` order (0 none) and its argument.
    focus: u32,
    focus_arg: u32,
    /// The album grid or list's scroll offset, in pixels.
    scroll_albums: u32,
    /// The viewport's (the root scroller's) vertical offset, in pixels.
    scroll_root: u32,
    /// The document timeline's time for the frame, in ms: the page is
    /// composed at 0 (its animations and transitions start) and then at
    /// this time (`anim.rs`).
    time_ms: u32,
    /// The sidebar section, and the game running plus one (0 none).
    section: u32,
    game: u32,
    /// The library's length (12 unless a graph says).
    albums: u32,
    /// A device pixel ratio in eighths, over `scale` when set.
    dpr8: i32,
    /// The frame's raster format (`video_raster::FORMAT_*`), in the
    /// header's ninth byte.
    format: u8,
    /// Fluxor's rasteriser, on the heap (`render.rs`).
    renderer: *mut render::Renderer,
    video: [u8; demo::VIDEO_W * demo::VIDEO_H * 2],
    model: model::Model,
    /// The document image, read from `document` before the first render.
    loader: doc_load::Loader,
    doc_len: usize,
    /// The document's path pack (`paths`, the compiler's `emit: paths`),
    /// held by the renderer as a panel's driver holds it; on the heap.
    paths_loader: doc_load::Loader,
    paths_len: usize,
    paths: *mut u8,
    /// A picture pack (`pictures`, the compiler's `emit: pictures` of a
    /// sprite), held by the renderer as a panel's driver holds it; on the
    /// heap.
    pictures_loader: doc_load::Loader,
    pictures_len: usize,
    pictures: *mut u8,
    doc: [u8; DOC_BYTES],
    /// The glyph packs, from `fonts`.
    fonts: fonts::Fonts,
    clear: draw::Rgba,
    focus_color: draw::Rgba,
    focus_w: i32,
    images: images::Images,
    rendered: bool,
    cursor: usize,
    hdr: [u8; SRF1_HDR_LEN],
    /// Streaming, as the session does: the next band's first device row,
    /// and the current band's length and bytes sent.
    next_row: i32,
    band_len: usize,
    band_sent: usize,
    tree: Tree,
    work: layout::Work,
    list: DrawList,
    band: [u8; BAND_BYTES],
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

const STATE_SIZE: usize = core::mem::size_of::<Probe>();
fluxor_rt::module_facts! { state: Probe, arena: ARENA_BYTES }

/// The heap holds the glyph packs.
const ARENA_BYTES: u32 = 64 * 1024 * 1024;

mod params_def {
    use super::p_u32;
    use super::Probe;

    fluxor_rt::define_params! {
        Probe;

        1, width, u32, 960
            => |s, d, len| { s.width = p_u32(d, len, 0, 960) as i32; };
        2, height, u32, 540
            => |s, d, len| { s.height = p_u32(d, len, 0, 540) as i32; };
        4, open, u32, 0
            => |s, d, len| { s.open = p_u32(d, len, 0, 0); };
        5, album, u32, 0
            => |s, d, len| { s.album = p_u32(d, len, 0, 0); };
        6, track, u32, 0
            => |s, d, len| { s.track = p_u32(d, len, 0, 0); };
        7, playing, u32, 0
            => |s, d, len| { s.playing = p_u32(d, len, 0, 0) != 0; };
        8, focus, u32, 0
            => |s, d, len| { s.focus = p_u32(d, len, 0, 0); };
        9, focus_arg, u32, 0
            => |s, d, len| { s.focus_arg = p_u32(d, len, 0, 0); };
        10, scroll_albums, u32, 0
            => |s, d, len| { s.scroll_albums = p_u32(d, len, 0, 0); };
        11, scale, u32, 1
            => |s, d, len| { s.scale = p_u32(d, len, 0, 1) as i32; };
        12, section, u32, 0
            => |s, d, len| { s.section = p_u32(d, len, 0, 0); };
        13, game, u32, 0
            => |s, d, len| { s.game = p_u32(d, len, 0, 0); };
        14, document, str, 0
            => |s, d, len| { s.loader.set_path(core::slice::from_raw_parts(d, len)); };
        // Chunked: a list of glyph pack paths outgrows one 255-byte entry.
        15, fonts, str_chunked, 0, max super::fonts::MAX_FONTS_PARAM
            => |s, d, len| { s.fonts.append_param(core::slice::from_raw_parts(d, len)); };
        16, albums, u32, 12
            => |s, d, len| { s.albums = p_u32(d, len, 0, 12); };
        17, dpr8, u32, 0
            => |s, d, len| { s.dpr8 = p_u32(d, len, 0, 0) as i32; };
        21, format, u32, 0
            => |s, d, len| { s.format = p_u32(d, len, 0, 0).min(1) as u8; };
        19, scroll_root, u32, 0
            => |s, d, len| { s.scroll_root = p_u32(d, len, 0, 0); };
        22, time_ms, u32, 0
            => |s, d, len| { s.time_ms = p_u32(d, len, 0, 0); };
        18, paths, str, 0
            => |s, d, len| {
                if len > 0 {
                    s.paths_loader.set_path(core::slice::from_raw_parts(d, len));
                }
            };
        20, pictures, str, 0
            => |s, d, len| {
                if len > 0 {
                    s.pictures_loader.set_path(core::slice::from_raw_parts(d, len));
                }
            };
    }
}

fn render(s: &mut Probe) {
    s.width = s.width.clamp(1, MAX_W);
    s.height = s.height.clamp(1, MAX_H);
    // `scale` is a whole ratio; `dpr8` any, in eighths (`draw::K1`).
    s.scale = if s.dpr8 > 0 {
        s.dpr8.clamp(draw::K1, MAX_SCALE * draw::K1)
    } else {
        s.scale.clamp(1, MAX_SCALE) * draw::K1
    };
    s.dev_w = (s.width * s.scale + 4) / 8;
    s.dev_h = (s.height * s.scale + 4) / 8;
    s.hdr[0..4].copy_from_slice(&abi::contracts::video_raster::MAGIC);
    s.hdr[4..6].copy_from_slice(&(s.dev_w as u16).to_le_bytes());
    s.hdr[6..8].copy_from_slice(&(s.dev_h as u16).to_le_bytes());
    s.hdr[8] = s.format;
    s.tree.clear();
    let app = demo::Demo {
        open: s.open as i32 - 1,
        album: s.album as i32 - 1,
        track: s.track as i32 - 1,
        playing: s.playing,
        section: s.section as u16,
        game: s.game as i32 - 1,
        albums: s.albums as usize,
        ..demo::Demo::default()
    };
    app.publish(&mut s.model);
    demo::covers(&mut s.images, s.scale);
    if app.game >= 0 {
        demo::video_frame(app.game as usize, &mut s.video);
        s.images
            .put(model::VIDEO_KEY, demo::VIDEO_W, demo::VIDEO_H, 0, &s.video);
    }
    let mut ui = interact::Interaction::default();
    if s.focus > 0 {
        ui.focus = interact::Target {
            verb: demo::verb(s.focus as usize),
            arg: s.focus_arg as u16,
            has_arg: true,
        };
        ui.focus_visible = true;
    }
    ui.scrolls.set(
        model::key(b"scroll.albums"),
        s.scroll_albums as i32 * draw::FX,
    );
    ui.scrolls
        .set(layout::ROOT_SCROLL, s.scroll_root as i32 * draw::FX);
    let mut ring = layout::NONE;
    s.tree.clear();
    if let Ok(doc) = document::Doc::parse(&s.doc[..s.doc_len]) {
        ring = instance::compose(
            &doc,
            &mut s.tree,
            &mut s.work,
            &s.model,
            s.width,
            s.height,
            &mut ui,
        );
        if s.time_ms > 0 {
            ui.time.now = s.time_ms as i64 * 1000;
            ring = instance::compose(
                &doc,
                &mut s.tree,
                &mut s.work,
                &s.model,
                s.width,
                s.height,
                &mut ui,
            );
        }
        let (clear, focus, focus_w) = instance::chrome(&doc);
        s.clear = clear;
        s.focus_color = focus;
        s.focus_w = focus_w;
    }
    s.list.clear();
    s.tree.paint(&s.work, &mut s.list, s.scale);
    s.tree
        .paint_focus(&mut s.list, ring, s.focus_w, s.focus_color, s.scale);
    s.rendered = true;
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
    reason = "prism_frame_probe's module_new is the kernel's fixed eight-argument entry point"
)]
pub unsafe extern "C" fn module_new(
    _in_chan: i32,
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
        let s = &mut *(state as *mut Probe);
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
        s.out = out_chan;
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
    let s = unsafe { &mut *(state as *mut Probe) };
    if s.out < 0 {
        return StepReturn::error(-1);
    }
    if s.doc_len == 0 {
        let sys = unsafe { &*s.syscalls };
        match s.loader.poll(sys, &mut s.doc) {
            doc_load::Load::Pending => return StepReturn::Continue,
            doc_load::Load::Failed => {
                let msg = b"[probe] cannot read the document image";
                unsafe { dev_log(sys, 3, msg.as_ptr(), msg.len()) };
                return StepReturn::error(-1);
            }
            doc_load::Load::Done(n) => s.doc_len = n,
        }
        match s.fonts.poll(sys) {
            fonts::Load::Pending => {
                s.doc_len = 0;
                return StepReturn::Continue;
            }
            fonts::Load::Done => {}
            fonts::Load::Failed(_) => {
                let msg = b"[probe] cannot read a glyph pack";
                unsafe { dev_log(sys, 3, msg.as_ptr(), msg.len()) };
                return StepReturn::error(-1);
            }
        }
        let bound = match document::Doc::parse(&s.doc[..s.doc_len]) {
            Ok(doc) => instance::bind_fonts(&doc, &s.fonts, &mut s.tree).is_ok(),
            Err(_) => false,
        };
        if !bound {
            let msg = b"[probe] the glyph packs are not the document's";
            unsafe { dev_log(sys, 3, msg.as_ptr(), msg.len()) };
            return StepReturn::error(-1);
        }
    }
    if s.paths_loader.path_len > 0 && s.paths_len == 0 {
        let sys = unsafe { &*s.syscalls };
        if s.paths.is_null() {
            s.paths = unsafe { (sys.heap_alloc)(PATHS_BYTES as u32) };
            if s.paths.is_null() {
                return StepReturn::error(-1);
            }
        }
        let buf = unsafe { core::slice::from_raw_parts_mut(s.paths, PATHS_BYTES) };
        match s.paths_loader.poll(sys, buf) {
            doc_load::Load::Pending => return StepReturn::Continue,
            doc_load::Load::Failed => {
                let msg = b"[probe] cannot read the path pack";
                unsafe { dev_log(sys, 3, msg.as_ptr(), msg.len()) };
                return StepReturn::error(-1);
            }
            doc_load::Load::Done(n) => s.paths_len = n,
        }
    }
    if s.pictures_loader.path_len > 0 && s.pictures_len == 0 {
        let sys = unsafe { &*s.syscalls };
        if s.pictures.is_null() {
            s.pictures = unsafe { (sys.heap_alloc)(PATHS_BYTES as u32) };
            if s.pictures.is_null() {
                return StepReturn::error(-1);
            }
        }
        let buf = unsafe { core::slice::from_raw_parts_mut(s.pictures, PATHS_BYTES) };
        match s.pictures_loader.poll(sys, buf) {
            doc_load::Load::Pending => return StepReturn::Continue,
            doc_load::Load::Failed => {
                let msg = b"[probe] cannot read the picture pack";
                unsafe { dev_log(sys, 3, msg.as_ptr(), msg.len()) };
                return StepReturn::error(-1);
            }
            doc_load::Load::Done(n) => s.pictures_len = n,
        }
    }
    if !s.rendered {
        render(s);
        return StepReturn::Continue;
    }
    let sys = unsafe { &*s.syscalls };
    loop {
        if s.cursor < SRF1_HDR_LEN {
            let w = unsafe {
                (sys.channel_write)(s.out, s.hdr.as_ptr().add(s.cursor), SRF1_HDR_LEN - s.cursor)
            };
            if w <= 0 {
                return StepReturn::Continue;
            }
            s.cursor += w as usize;
            continue;
        }
        if s.band_sent < s.band_len {
            let len = (s.band_len - s.band_sent).min(CHUNK_BYTES);
            let w = unsafe { (sys.channel_write)(s.out, s.band.as_ptr().add(s.band_sent), len) };
            if w <= 0 {
                return StepReturn::Continue;
            }
            s.band_sent += w as usize;
            continue;
        }
        if s.next_row >= s.dev_h {
            break;
        }
        let rows = BAND_ROWS.min(s.dev_h - s.next_row);
        if s.renderer.is_null() {
            let sys = unsafe { &*s.syscalls };
            match unsafe { start_renderer(s) } {
                Ok(()) => {}
                Err(msg) => {
                    unsafe { dev_log(sys, 3, msg.as_ptr(), msg.len()) };
                    return StepReturn::error(-1);
                }
            }
        }
        let r = unsafe { &mut *s.renderer };
        r.band(s.next_row, rows, s.dev_w, &mut s.band, s.format);
        s.band_len = (s.dev_w * rows) as usize * if s.format == 0 { 2 } else { 4 };
        s.band_sent = 0;
        s.next_row += rows;
    }
    StepReturn::Done
}

/// Draw the frame with Fluxor's rasteriser (`render.rs`), the renderer on
/// the heap.
unsafe fn start_renderer(s: &mut Probe) -> Result<(), &'static [u8]> {
    let sys = &*s.syscalls;
    let size = render::Renderer::SIZE;
    let block = (sys.heap_alloc)(size as u32);
    if block.is_null() {
        return Err(b"[probe] the heap cannot hold the renderer");
    }
    ptr::write_bytes(block, 0, size);
    let paths = if s.paths_len > 0 {
        Some(core::slice::from_raw_parts(
            s.paths as *const u8,
            s.paths_len,
        ))
    } else {
        None
    };
    let pictures = (s.pictures_len > 0)
        .then(|| core::slice::from_raw_parts(s.pictures as *const u8, s.pictures_len));
    s.renderer = render::Renderer::init(block, paths, pictures, s.fonts.packs());
    let r = &mut *s.renderer;
    r.frame(
        s.dev_w as u16,
        s.dev_h as u16,
        s.clear,
        &s.list,
        &s.images,
        document::pictures_of(&s.doc[..s.doc_len]),
        s.fonts.packs(),
    )
    .map_err(|e| match e {
        render::Refused::TooLarge => {
            &b"[probe] the frame's stream is larger than the renderer holds"[..]
        }
        render::Refused::Faulted => &b"[probe] the rasteriser refused the frame's stream"[..],
    })
}

fluxor_rt::wasm_entry!();
