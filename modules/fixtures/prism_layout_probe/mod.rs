//! Layout probe (fixture PIC module).
//!
//! Lays out the session's tree for the surface its params describe and
//! writes the result as text, so a layout change shows up as a readable diff
//! rather than a changed frame digest:
//!
//! ```text
//! column 0,0 1024x768
//!   row 0,0 1024x56
//!     text 56,18+32/64 50x19 "Prism"
//! ```
//!
//! Coordinates are pixels, with any remainder in 1/64 pixel after a `+`.
//! A hidden node prints `hidden` in place of its box. A text node also
//! prints its run as painted, in UTF-8 with the ellipsis written `...`, and an
//! interactive node what activating it sends, after `->`.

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
// The tier profile, from the model contract that mounts it.
use model::{profile, tables, tier};
#[path = "../../common/shape.rs"]
pub mod shape;
#[path = "../../common/text_out.rs"]
pub mod text_out;

use draw::FX;
use layout::{Kind, Tree, NONE};
use text_out::Out;

/// Largest document image the probe reads.
const DOC_BYTES: usize = profile::INTERACTIVE.doc_bytes;
const OUT_BYTES: usize = 256 * 1024;
const MAX_DEPTH: usize = 32;

fluxor_rt::name_table!(
    KINDS = [
        b"column", b"row", b"grid", b"stack", b"text", b"box", b"image", b"run", b"block",
        b"table", b"tbody", b"tr"
    ]
);

#[repr(C)]
struct Probe {
    syscalls: *const SyscallTable,
    out: i32,
    width: i32,
    height: i32,
    /// Album whose tracks to show, plus one; 0 the grid.
    open: u32,
    /// The sidebar section, and the game running plus one (0 none).
    section: u32,
    game: u32,
    /// Albums in the library, and the album grid's scroll offset in px.
    albums: u32,
    scroll: u32,
    /// The viewport's (the root scroller's) vertical offset in px.
    scroll_root: u32,
    /// The model text `text`, from the param `text` (a value a document
    /// binds with `data-text="text"`); unset when empty.
    text: [u8; 255],
    text_len: usize,
    model: model::Model,
    /// The document image, read from `document` before the first render.
    loader: doc_load::Loader,
    doc_len: usize,
    doc: [u8; DOC_BYTES],
    /// The glyph packs, from `fonts`.
    fonts: fonts::Fonts,
    clear: draw::Rgba,
    focus_color: draw::Rgba,
    focus_w: i32,
    rendered: bool,
    len: usize,
    cursor: usize,
    tree: Tree,
    work: layout::Work,
    buf: [u8; OUT_BYTES],
    /// What the tables of the above are carved from.
    held: tables::Held<HELD>,
}

/// What it holds of each capacity: as a session on a host whose graph does
/// not say, or the panel profile's.
static HOLDS: [u32; profile::CAPACITIES] = if cfg!(feature = "panel") {
    profile::capacities(&profile::PANEL)
} else {
    profile::HOST
};

const HELD: usize = tables::bytes_of(
    &HOLDS,
    &[Tree::EACH, layout::Work::EACH],
    model::Model::item_bytes(&HOLDS),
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
        5, section, u32, 0
            => |s, d, len| { s.section = p_u32(d, len, 0, 0); };
        6, game, u32, 0
            => |s, d, len| { s.game = p_u32(d, len, 0, 0); };
        7, document, str, 0
            => |s, d, len| { s.loader.set_path(core::slice::from_raw_parts(d, len)); };
        8, albums, u32, 12
            => |s, d, len| { s.albums = p_u32(d, len, 0, 12); };
        9, scroll, u32, 0
            => |s, d, len| { s.scroll = p_u32(d, len, 0, 0); };
        // Chunked: a list of glyph pack paths outgrows one 255-byte entry.
        10, fonts, str_chunked, 0, max super::fonts::MAX_FONTS_PARAM
            => |s, d, len| { s.fonts.append_param(core::slice::from_raw_parts(d, len)); };
        11, scroll_root, u32, 0
            => |s, d, len| { s.scroll_root = p_u32(d, len, 0, 0); };
        12, text, str, 0
            => |s, d, len| {
                let n = len.min(s.text.len());
                s.text[..n].copy_from_slice(&core::slice::from_raw_parts(d, len)[..n]);
                s.text_len = n;
            };
    }
}

fn dump(t: &Tree, work: &layout::Work, out: &mut Out) {
    if t.is_empty() {
        return;
    }
    // Depth-first, children in order, with an explicit stack.
    let mut stack = [NONE; MAX_DEPTH];
    let mut depth = 0usize;
    // How many of the nodes on the stack are reported: the indent.
    let mut shown = [0usize; MAX_DEPTH + 1];
    let mut id = 0u16;
    loop {
        let n = t.node(id);
        // Anonymous text, and an anonymous block, is no element: not
        // reported.
        // A part of an inline split around a block is not either: the
        // oracle has one element where Prism has its parts.
        let report = !n.anon && n.cut == 0;
        for _ in 0..shown[depth] {
            if report {
                out.bytes(b"  ");
            }
        }
        if !report {
            // Skip to the next node without printing.
        } else {
            out.bytes(KINDS.get(n.kind as usize));
            if n.hidden {
                out.bytes(b" hidden");
            } else {
                out.bytes(b" ");
                out.fx(n.rect.x);
                out.bytes(b",");
                out.fx(n.rect.y);
                out.bytes(b" ");
                out.fx(n.rect.w);
                out.bytes(b"x");
                out.fx(n.rect.h);
                if n.kind == Kind::Text {
                    // The lines as painted, separated by ` | `.
                    out.bytes(b" \"");
                    let mut first = true;
                    let mut buf = [0u8; 256];
                    t.painted_lines(work, id as usize, &mut buf, |line, elided| {
                        if !first {
                            out.bytes(b" | ");
                        }
                        first = false;
                        out.bytes(line);
                        if elided {
                            out.bytes(b"...");
                        }
                    });
                    out.bytes(b"\"");
                }
                if n.verb != 0 {
                    out.bytes(b" -> ");
                    out.bytes(demo::verb_name(n.verb));
                    if n.has_arg {
                        out.bytes(b" ");
                        out.uint(n.arg as u32);
                    }
                }
            }
            out.bytes(b"\n");
        }

        // Next node: first child, else the next sibling of this node or of
        // the nearest ancestor that has one.
        let child = t.first_child(id);
        if child != NONE && depth + 1 < MAX_DEPTH {
            stack[depth] = id;
            shown[depth + 1] = shown[depth] + report as usize;
            depth += 1;
            id = child;
            continue;
        }
        let mut cur = id;
        loop {
            let sib = t.next_sibling(cur);
            if sib != NONE {
                id = sib;
                break;
            }
            if depth == 0 {
                return;
            }
            depth -= 1;
            cur = stack[depth];
        }
    }
}

fn render(s: &mut Probe) {
    s.width = s.width.max(1);
    s.height = s.height.max(1);
    s.tree.clear();
    let mut app = demo::Demo {
        open: s.open as i32 - 1,
        section: s.section as u16,
        game: s.game as i32 - 1,
        albums: s.albums as usize,
        ..demo::Demo::default()
    };
    app.publish(&mut s.model);
    if s.text_len > 0 {
        s.model.set_text(model::key(b"text"), &s.text[..s.text_len]);
    }
    if let Ok(doc) = document::Doc::parse(&s.doc[..s.doc_len]) {
        let mut ui = interact::Interaction::default();
        // Only when scrolled: an entry holds one of the offsets a document
        // has (layout::MAX_SCROLLS), which one without the list needs.
        if s.scroll != 0 {
            ui.scrolls
                .set(model::key(b"scroll.albums"), s.scroll as i32 * FX);
        }
        ui.scrolls
            .set(layout::ROOT_SCROLL, s.scroll_root as i32 * FX);
        // As a session and its application would: compose, and while a
        // windowed list in view needs records the model does not hold,
        // ask for them (`model.want`) and compose again with the answer.
        for _ in 0..3 {
            instance::compose(
                &doc,
                &mut s.tree,
                &mut s.work,
                &s.model,
                s.width,
                s.height,
                &mut ui,
            );
            let mut moved = false;
            instance::wants(&s.tree, &s.model, |list, first, n, _| {
                moved |= app.want(list, first, n);
            });
            if !moved {
                break;
            }
            app.publish(&mut s.model);
        }
        let (clear, focus, focus_w) = instance::chrome(&doc);
        s.clear = clear;
        s.focus_color = focus;
        s.focus_w = focus_w;
    }
    let mut out = Out {
        buf: &mut s.buf,
        len: 0,
    };
    dump(&s.tree, &s.work, &mut out);
    if s.tree.overflowed {
        out.bytes(b"overflowed\n");
    }
    if s.tree.refused {
        out.bytes(b"refused\n");
    }
    s.len = out.len;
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
    reason = "prism_layout_probe's module_new is the kernel's fixed eight-argument entry point"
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
        let mut b = s.held.block_of(&HOLDS);
        s.tree.carve(&mut b);
        s.work.carve(&mut b);
        s.model.carve(&mut b);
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
    if !s.rendered {
        render(s);
        return StepReturn::Continue;
    }
    let sys = unsafe { &*s.syscalls };
    while s.cursor < s.len {
        let n = (s.len - s.cursor).min(1024);
        let w = unsafe { (sys.channel_write)(s.out, s.buf.as_ptr().add(s.cursor), n) };
        if w <= 0 {
            return StepReturn::Continue;
        }
        s.cursor += w as usize;
    }
    StepReturn::Done
}

fluxor_rt::wasm_entry!();
