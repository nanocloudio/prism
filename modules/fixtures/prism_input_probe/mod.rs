//! Input probe (fixture PIC module).
//!
//! Plays a fixed script of pointer and gamepad records against the
//! session's tree through `interact::Interaction`, applying activations to
//! the demo state and rebuilding the tree after each change, as the session
//! does. Writes one line per record:
//!
//! ```text
//! down 523,162: focus open 1
//! up 523,162: activate open 1; showing album 1; repaint
//! pad right: focus open 2 visible; repaint
//! ```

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
#[path = "../../common/shape.rs"]
pub mod shape;
#[path = "../../common/text_out.rs"]
pub mod text_out;

use interact::{Interaction, Outcome, Target};
use layout::Tree;
use text_out::Out;

const W: i32 = 1024;
const H: i32 = 768;
const OUT_BYTES: usize = 8 * 1024;
/// Largest document image the probe reads.
const DOC_BYTES: usize = caps::HOST[caps::C_DOC_BYTES] as usize;

// Script records: [source, kind or buttons, x, y]. Source 0 is a pointer
// (kind as input::pointer, primary button held on a down); 1 is a gamepad
// snapshot whose button bits are the second field.
const P: i32 = 0;
const G: i32 = 1;
/// A wheel turn: `[WHEEL, dy CSS px, x, y]`; across, `[HWHEEL, dx, x, y]`.
const WHEEL: i32 = 2;
const HWHEEL: i32 = 3;
const DOWN: i32 = interact::KIND_DOWN as i32;
const UP: i32 = interact::KIND_UP as i32;
const MOVE: i32 = interact::KIND_MOVE as i32;
const CANCEL: i32 = interact::KIND_CANCEL as i32;
const RIGHT: i32 = interact::PAD_RIGHT as i32;
const LEFT: i32 = interact::PAD_LEFT as i32;
const DOWN_PAD: i32 = interact::PAD_DOWN as i32;
const UP_PAD: i32 = interact::PAD_UP as i32;
const A: i32 = interact::PAD_A as i32;

const ROWS: usize = 62;
const SCRIPT: [[i32; 4]; ROWS] = [
    // A click on the second album opens it.
    [P, DOWN, 523, 162],
    [P, UP, 523, 162],
    // A click on its third track plays it.
    [P, DOWN, 500, 208],
    [P, UP, 500, 208],
    // Press on one track, release on the next: nothing.
    [P, DOWN, 500, 242],
    [P, UP, 500, 276],
    // Back to the grid.
    [P, DOWN, 256, 92],
    [P, UP, 256, 92],
    // A click on the header, which is not interactive.
    [P, DOWN, 500, 28],
    [P, UP, 500, 28],
    // Play/pause in the transport bar.
    [P, DOWN, 512, 736],
    [P, UP, 512, 736],
    // The visible top of a clipped third-row album, then back; then the
    // same column just below the clip, which is the transport bar's
    // padding.
    [P, DOWN, 300, 680],
    [P, UP, 300, 680],
    [P, DOWN, 256, 92],
    [P, UP, 256, 92],
    [P, DOWN, 300, 710],
    [P, UP, 300, 710],
    // A press that is cancelled.
    [P, DOWN, 523, 162],
    [P, CANCEL, 523, 162],
    // The cancelled press focused the second album without showing a ring;
    // the D-pad shows it and moves on from there.
    [G, RIGHT, 0, 0],
    [G, 0, 0, 0],
    [G, RIGHT, 0, 0],
    [G, 0, 0, 0],
    [G, DOWN_PAD, 0, 0],
    [G, 0, 0, 0],
    // A opens that album; its tracks replace the focused tile, so the
    // next press only places focus, on the autofocus node: the first
    // track, since nothing on this album is playing.
    [G, A, 0, 0],
    [G, 0, 0, 0],
    [G, DOWN_PAD, 0, 0],
    [G, 0, 0, 0],
    [G, DOWN_PAD, 0, 0],
    [G, 0, 0, 0],
    // A direction and A together: move, then activate. Holding the
    // direction afterwards is not another press.
    [G, UP_PAD | A, 0, 0],
    [G, UP_PAD, 0, 0],
    [G, 0, 0, 0],
    // Up to the back button, and back to the grid, where focus lands on
    // the album now playing.
    [G, UP_PAD, 0, 0],
    [G, 0, 0, 0],
    [G, A, 0, 0],
    [G, 0, 0, 0],
    [G, DOWN_PAD, 0, 0],
    [G, 0, 0, 0],
    // The next pointer press hides the ring.
    [P, DOWN, 40, 400],
    [P, UP, 40, 400],
    // A drag on the grid: under 8 px it is still a press; past that it
    // scrolls (as far as the third row allows) and activates nothing.
    [P, DOWN, 523, 400],
    [P, MOVE, 523, 396],
    [P, MOVE, 523, 340],
    [P, MOVE, 523, 300],
    [P, UP, 523, 300],
    // The wheel over the grid: down past its end (kept to its content when
    // laid out), then back up a little.
    [WHEEL, 400, 523, 400],
    [WHEEL, -60, 523, 400],
    // D-pad up from the focused album to one the scroll has hidden under
    // the top edge: it is scrolled back into view.
    [G, UP_PAD, 0, 0],
    [G, 0, 0, 0],
    // The Games section, and the first game.
    [P, DOWN, 40, 135],
    [P, UP, 40, 135],
    [P, DOWN, 326, 162],
    [P, UP, 326, 162],
    // The pad is a virtual gamepad: press LEFT (W3C button 14), slide
    // through the gap (let go) onto UP (button 12), lift.
    [P, DOWN, 257, 622],
    [P, MOVE, 280, 600],
    [P, MOVE, 302, 577],
    [P, UP, 302, 577],
    // Exit the game.
    [P, DOWN, 256, 92],
    [P, UP, 256, 92],
];

/// The script for a library past the stand-in's twelve albums (param
/// `albums`): directional focus across a windowed list.
const NAV_ROWS: usize = 40;
const NAV: [[i32; 4]; NAV_ROWS] = [
    // From the top of a 64-album grid (four a row), down past the rows
    // instantiated at first: the first press places focus on album 0, the
    // next fifteen reach album 60 in the last row, each scrolling it into
    // view; then right to album 63, the last, and open it.
    [G, DOWN_PAD, 0, 0],
    [G, 0, 0, 0],
    [G, DOWN_PAD, 0, 0],
    [G, 0, 0, 0],
    [G, DOWN_PAD, 0, 0],
    [G, 0, 0, 0],
    [G, DOWN_PAD, 0, 0],
    [G, 0, 0, 0],
    [G, DOWN_PAD, 0, 0],
    [G, 0, 0, 0],
    [G, DOWN_PAD, 0, 0],
    [G, 0, 0, 0],
    [G, DOWN_PAD, 0, 0],
    [G, 0, 0, 0],
    [G, DOWN_PAD, 0, 0],
    [G, 0, 0, 0],
    [G, DOWN_PAD, 0, 0],
    [G, 0, 0, 0],
    [G, DOWN_PAD, 0, 0],
    [G, 0, 0, 0],
    [G, DOWN_PAD, 0, 0],
    [G, 0, 0, 0],
    [G, DOWN_PAD, 0, 0],
    [G, 0, 0, 0],
    [G, DOWN_PAD, 0, 0],
    [G, 0, 0, 0],
    [G, DOWN_PAD, 0, 0],
    [G, 0, 0, 0],
    [G, DOWN_PAD, 0, 0],
    [G, 0, 0, 0],
    [G, DOWN_PAD, 0, 0],
    [G, 0, 0, 0],
    [G, RIGHT, 0, 0],
    [G, 0, 0, 0],
    [G, RIGHT, 0, 0],
    [G, 0, 0, 0],
    [G, RIGHT, 0, 0],
    [G, 0, 0, 0],
    [G, A, 0, 0],
    [G, 0, 0, 0],
];

/// The script for the scrolling page (param
/// `chain`): wheels and drags along scroll chains. Its outer container is
/// `scroll.albums` (200 px of room down, 192 across), the inner one
/// `scroll.tracks` (300 px, `overscroll-behavior: contain`), and the
/// viewport has 966 px.
const CHAIN_ROWS: usize = 19;
const CHAIN: [[i32; 4]; CHAIN_ROWS] = [
    // Over the outer container: it takes the wheel, kept to its end.
    [WHEEL, 100, 500, 400],
    [WHEEL, 300, 500, 400],
    // At its end it passes the wheel to the viewport.
    [WHEEL, 100, 500, 400],
    // Over the inner one (now at 326-426 px down): it scrolls to its end,
    // and there its `overscroll-behavior` stops the chain.
    [WHEEL, 50, 100, 380],
    [WHEEL, 1000, 100, 380],
    [WHEEL, 50, 100, 380],
    [WHEEL, -50, 100, 380],
    // Across, over the outer container beside the inner one.
    [HWHEEL, 100, 600, 300],
    // A drag up over the page below the containers scrolls the viewport
    // down; the press activates nothing.
    [P, DOWN, 500, 600],
    [P, MOVE, 500, 596],
    [P, MOVE, 500, 400],
    [P, UP, 500, 400],
    // A drag down over the outer container scrolls it back toward its
    // start, and across with the pointer.
    [P, DOWN, 600, 200],
    [P, MOVE, 600, 300],
    [P, MOVE, 650, 300],
    [P, UP, 650, 300],
    // The wheel up over the outer container at its start: the viewport.
    [WHEEL, -400, 600, 200],
    [WHEEL, -100, 600, 200],
    [WHEEL, -1000, 600, 200],
];

#[repr(C)]
struct Probe {
    syscalls: *const SyscallTable,
    out: i32,
    rendered: bool,
    len: usize,
    cursor: usize,
    app: demo::Demo,
    /// Albums in the library; past 12 the probe plays `NAV`.
    albums: u32,
    /// Play `CHAIN` (non-zero), on the scrolling page.
    chain: u32,
    model: model::Model,
    /// The document image, read from `document` before the script runs.
    loader: doc_load::Loader,
    doc_len: usize,
    doc: [u8; DOC_BYTES],
    /// The glyph packs, from `fonts`.
    fonts: fonts::Fonts,
    input: Interaction,
    tree: Tree,
    work: layout::Work,
    buf: [u8; OUT_BYTES],
    /// What the tables of the above are carved from.
    held: tables::Held<HELD>,
}

const HELD: usize = tables::bytes(
    &[Tree::EACH, layout::Work::EACH],
    model::Model::item_bytes(&tables::HOLDS),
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

        1, document, str, 0
            => |s, d, len| { s.loader.set_path(core::slice::from_raw_parts(d, len)); };
        2, albums, u32, 12
            => |s, d, len| { s.albums = p_u32(d, len, 0, 12); };
        3, fonts, str, 0
            => |s, d, len| { s.fonts.set_param(core::slice::from_raw_parts(d, len)); };
        4, chain, u32, 0
            => |s, d, len| { s.chain = p_u32(d, len, 0, 0); };
    }
}

fn rebuild(
    doc: &[u8],
    tree: &mut Tree,
    work: &mut layout::Work,
    md: &mut model::Model,
    app: &demo::Demo,
    ui: &mut Interaction,
) {
    app.publish(md);
    tree.clear();
    if let Ok(doc) = document::Doc::parse(doc) {
        instance::compose(&doc, tree, work, md, W, H, ui);
    }
}

/// The stand-in application's state, in one line.
fn state(out: &mut Out, app: &demo::Demo) {
    if app.open >= 0 {
        out.bytes(b"showing album ");
        out.int(app.open);
    } else {
        out.bytes(b"showing grid");
    }
    if app.game >= 0 {
        out.bytes(b", game ");
        out.int(app.game);
    }
    if app.album >= 0 {
        out.bytes(b", album ");
        out.int(app.album);
        out.bytes(b" track ");
        out.int(app.track);
        out.bytes(if app.playing { b" playing" } else { b" paused" });
    }
}

fn target(out: &mut Out, t: Target) {
    out.bytes(demo::verb_name(t.verb));
    if t.has_arg {
        out.bytes(b" ");
        out.uint(t.arg as u32);
    }
}

fn pad_name(out: &mut Out, bits: i32) {
    if bits == 0 {
        out.bytes(b"release");
        return;
    }
    let mut first = true;
    for (bit, name) in [
        (UP_PAD, 0usize),
        (DOWN_PAD, 1),
        (LEFT, 2),
        (RIGHT, 3),
        (A, 4),
    ] {
        if bits & bit != 0 {
            if !first {
                out.bytes(b"+");
            }
            first = false;
            out.bytes(PAD_NAMES.get(name));
        }
    }
}

/// The offsets the transcript reports: `scroll.albums` and `scroll.tracks`
/// down, `scroll.albums` across, and the viewport down.
fn offsets(ui: &Interaction) -> (i32, i32, i32, i32) {
    let (ax, ay) = ui.scrolls.get_xy(model::key(b"scroll.albums"));
    (
        ay,
        ui.scrolls.get(model::key(b"scroll.tracks")),
        ax,
        ui.scrolls.get(layout::ROOT_SCROLL),
    )
}

fluxor_rt::name_table!(PAD_NAMES = [b"up", b"down", b"left", b"right", b"a"]);
fluxor_rt::name_table!(POINTER_NAMES = [b"", b"down", b"up", b"move", b"cancel"]);

fn render(s: &mut Probe) {
    s.app = demo::Demo {
        albums: (s.albums as usize).min(model::MAX_ITEMS),
        ..demo::Demo::default()
    };
    let chain = s.chain != 0;
    let script: &[[i32; 4]] = if chain {
        &CHAIN
    } else if s.app.albums > demo::ALBUM_COUNT {
        &NAV
    } else {
        &SCRIPT
    };
    rebuild(
        &s.doc[..s.doc_len],
        &mut s.tree,
        &mut s.work,
        &mut s.model,
        &s.app,
        &mut s.input,
    );
    let mut out = Out {
        buf: &mut s.buf,
        len: 0,
    };
    for rec in script {
        let scrolled_before = offsets(&s.input);
        let pad_before = s.input.gamepad_buttons();
        let before = s.input.focus;
        let before_visible = s.input.focus_visible;
        let o: Outcome = if rec[0] == P {
            out.bytes(POINTER_NAMES.get(rec[1] as usize));
            out.bytes(b" ");
            out.int(rec[2]);
            out.bytes(b",");
            out.int(rec[3]);
            let buttons = if rec[1] == DOWN || rec[1] == MOVE {
                interact::BTN_PRIMARY
            } else {
                0
            };
            s.input
                .pointer(&s.tree, rec[1] as u8, buttons, rec[2], rec[3])
        } else if rec[0] == WHEEL {
            out.bytes(b"wheel ");
            out.int(rec[1]);
            out.bytes(b" at ");
            out.int(rec[2]);
            out.bytes(b",");
            out.int(rec[3]);
            let (fx, fy) = (
                rec[2] * draw::FX + draw::FX / 2,
                rec[3] * draw::FX + draw::FX / 2,
            );
            s.input.wheel(&s.tree, fx, fy, 0, rec[1] * draw::FX)
        } else if rec[0] == HWHEEL {
            out.bytes(b"wheel across ");
            out.int(rec[1]);
            out.bytes(b" at ");
            out.int(rec[2]);
            out.bytes(b",");
            out.int(rec[3]);
            let (fx, fy) = (
                rec[2] * draw::FX + draw::FX / 2,
                rec[3] * draw::FX + draw::FX / 2,
            );
            s.input.wheel(&s.tree, fx, fy, rec[1] * draw::FX, 0)
        } else {
            out.bytes(b"pad ");
            pad_name(&mut out, rec[1]);
            s.input.pad(&s.tree, rec[1] as u16)
        };
        out.bytes(b":");
        let mut said = false;
        let sep = |out: &mut Out, said: &mut bool| {
            out.bytes(if *said { b"; " } else { b" " });
            *said = true;
        };
        let mut changed = false;
        // Gamepad buttons send no commands; report the pad's state instead.
        let o = Outcome {
            activated: if o.activated.verb == interact::GAMEPAD {
                Target::NONE
            } else {
                o.activated
            },
            released: if o.released.verb == interact::GAMEPAD {
                Target::NONE
            } else {
                o.released
            },
            ..o
        };
        let pad = s.input.gamepad_buttons();
        if pad != pad_before {
            sep(&mut out, &mut said);
            out.bytes(b"gamepad buttons ");
            out.uint(pad as u32);
        }
        if !o.released.is_none() {
            sep(&mut out, &mut said);
            target(
                &mut out,
                Target {
                    verb: interact::RELEASE,
                    ..o.released
                },
            );
        }
        if !o.activated.is_none() {
            sep(&mut out, &mut said);
            out.bytes(b"activate ");
            target(&mut out, o.activated);
            if s.app.apply(o.activated) {
                changed = true;
                out.bytes(b"; ");
                state(&mut out, &s.app);
            }
        }
        if s.input.focus != before || s.input.focus_visible != before_visible {
            sep(&mut out, &mut said);
            out.bytes(b"focus ");
            target(&mut out, s.input.focus);
            if s.input.focus_visible {
                out.bytes(b" visible");
            }
        }
        if o.repaint || changed {
            sep(&mut out, &mut said);
            out.bytes(b"repaint");
        }
        if !said {
            out.bytes(b" -");
        }
        out.bytes(b"\n");
        if changed || o.repaint {
            let before = scrolled_before;
            rebuild(
                &s.doc[..s.doc_len],
                &mut s.tree,
                &mut s.work,
                &mut s.model,
                &s.app,
                &mut s.input,
            );
            let after = offsets(&s.input);
            if after != before {
                out.bytes(b"  scrolled: albums ");
                if chain {
                    out.fx(after.2);
                    out.bytes(b",");
                }
                out.fx(after.0);
                out.bytes(b", tracks ");
                out.fx(after.1);
                if chain {
                    out.bytes(b", viewport ");
                    out.fx(after.3);
                }
                out.bytes(b"\n");
            }
        }
    }
    s.len = out.len;
    s.rendered = true;
}

/// # Safety
/// Kernel module-ABI entry point: `state` is the loader-owned instance block
/// of `state_size` bytes and `syscalls` the kernel's syscall table.
#[cfg_attr(any(target_os = "none", target_arch = "wasm32"), no_mangle)]
#[cfg_attr(
    any(target_os = "none", target_arch = "wasm32"),
    link_section = ".text.module_new"
)]
#[allow(
    clippy::too_many_arguments,
    reason = "prism_input_probe's module_new is the kernel's fixed eight-argument entry point"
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
