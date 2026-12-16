//! Model feed (fixture PIC module).
//!
//! The session's built-in stand-in application, moved out of the session
//! and talking to it only over channels: model snapshots out, commands in.
//! It exercises the path a real application such as Truffle takes, with a
//! state whose frames the session's own tests already pin. Covers are sent
//! once, in `model.image` chunks, after the first snapshot.

#![cfg_attr(any(target_os = "none", target_arch = "wasm32"), no_std)]

use core::ffi::c_void;
use core::ptr;

use abi::contracts::video_raster as vr;
use abi::SyscallTable;
use fluxor_abi as abi;

use fluxor_rt::*;

#[path = "../../common/anim.rs"]
pub mod anim;
#[path = "../demo.rs"]
pub mod demo;
#[path = "../../common/document.rs"]
pub mod document;
#[path = "../../common/draw.rs"]
pub mod draw;
#[path = "../../common/fonts.rs"]
pub mod fonts;
#[path = "../../common/images.rs"]
pub mod images;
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

use interact::Target;
use model::{Model, Snapshot, MAX_PAYLOAD};

#[repr(C)]
struct Feed {
    syscalls: *const SyscallTable,
    commands_in: i32,
    model_out: i32,
    app: demo::Demo,
    /// A game running from the start, plus one (0: the library).
    game: u32,
    /// A snapshot is being sent; `stale` asks for another after it.
    sending: bool,
    stale: bool,
    snap: Snapshot,
    buf: [u8; MAX_PAYLOAD],
    /// The cover being sent and how far; covers go once, after the first
    /// snapshot.
    cover: usize,
    cover_off: usize,
    cover_px: [u8; demo::COVER_MAX_BYTES],
    /// The side covers are sent at: the session's ratio's (`surface.scale`).
    cover_side: usize,
    /// out[1]: game frames; the running game's frame is sent once on launch.
    video_out: i32,
    video_game: i32,
    video_off: usize,
    video: [u8; demo::VIDEO_W * demo::VIDEO_H * 2],
    chunk: [u8; images::HEADER + images::CHUNK],
    model: Model,
    /// The library's length, and where its window starts at first (a
    /// library past what a model holds goes as a window of it).
    albums: u32,
    window: u32,
    /// Send a snapshot after a snapshot for ever, as an application whose
    /// state never rests: the next track each time.
    restless: bool,
    /// What the tables of the above are carved from.
    held: tables::Held<HELD>,
}

/// What it holds: as many records as a session on a host whose graph does
/// not say, or the panel profile's.
static HOLDS: [u32; profile::CAPACITIES] = if cfg!(feature = "panel") {
    profile::capacities(&profile::PANEL)
} else {
    profile::HOST
};

const HELD: usize = tables::bytes_of(&HOLDS, &[], Model::item_bytes(&HOLDS));

const STATE_SIZE: usize = core::mem::size_of::<Feed>();
fluxor_rt::module_facts! { state: Feed }

mod params_def {
    use super::p_u32;
    use super::Feed;

    fluxor_rt::define_params! {
        Feed;

        1, albums, u32, 12
            => |s, d, len| { s.albums = p_u32(d, len, 0, 12); };
        2, window, u32, 0
            => |s, d, len| { s.window = p_u32(d, len, 0, 0); };
        3, game, u32, 0
            => |s, d, len| { s.game = p_u32(d, len, 0, 0); };
        4, restless, u32, 0
            => |s, d, len| { s.restless = p_u32(d, len, 0, 0) != 0; };
    }
}

fn read_commands(s: &mut Feed) {
    if s.commands_in < 0 {
        return;
    }
    let sys = unsafe { &*s.syscalls };
    loop {
        let poll = unsafe { (sys.channel_poll)(s.commands_in, POLL_IN) };
        if poll <= 0 || (poll as u32 & POLL_IN) == 0 {
            return;
        }
        let mut arg = [0u8; 16];
        let (verb, len) = unsafe { msg_read(sys, s.commands_in, arg.as_mut_ptr(), 16) };
        if verb == 0 {
            return;
        }
        // The session draws at another ratio: the covers again, at it.
        if verb == model::MSG_SCALE && len == 2 {
            let side = demo::cover_side(u16::from_le_bytes([arg[0], arg[1]]) as i32);
            if side != s.cover_side {
                s.cover_side = side;
                s.cover = 0;
                s.cover_off = 0;
            }
            continue;
        }
        // The session asks for other records of a windowed list.
        if verb == model::MSG_WANT {
            if let Some((list, first, n)) = model::decode_want(&arg[..(len as usize).min(16)]) {
                if s.app.want(list, first, n) {
                    s.stale = true;
                }
            }
            continue;
        }
        let t = Target {
            verb,
            arg: u16::from_le_bytes([arg[0], arg[1]]),
            has_arg: len == 2,
        };
        if s.app.apply(t) {
            s.stale = true;
        }
    }
}

/// Send as much of the current snapshot as the channel takes.
fn send(s: &mut Feed) {
    if !s.sending {
        if !s.stale {
            send_covers(s);
            return;
        }
        s.app.publish(&mut s.model);
        s.snap = Snapshot::new();
        s.sending = true;
        s.stale = false;
    }
    let sys = unsafe { &*s.syscalls };
    while let Some((ty, len)) = s.snap.peek(&s.model, &mut s.buf) {
        if unsafe { msg_write(sys, s.model_out, ty, s.buf.as_ptr(), len as u16) } < 0 {
            return;
        }
        s.snap.advance(&s.model);
    }
    s.sending = false;
    if s.restless {
        s.app.album = 0;
        s.app.track = (s.app.track + 1) % 5;
        s.stale = true;
    }
    send_covers(s);
}

/// Send the running game's frame once, after the snapshot that shows it.
fn send_video(s: &mut Feed) {
    if s.video_out < 0 || s.sending || s.stale {
        return;
    }
    if s.app.game != s.video_game {
        s.video_game = s.app.game;
        s.video_off = 0;
        if s.app.game >= 0 {
            demo::video_frame(s.app.game as usize, &mut s.video);
        }
    }
    if s.video_game < 0 {
        return;
    }
    let sys = unsafe { &*s.syscalls };
    // One region, the whole frame: its header (`video_raster`), then its
    // pixels.
    let header = vr::Header::whole(
        demo::VIDEO_W as u16,
        demo::VIDEO_H as u16,
        vr::FORMAT_RGB565,
    );
    let Ok(h) = header.encode() else {
        return;
    };
    let total = vr::HEADER + s.video.len();
    while s.video_off < total {
        let (p, n) = if s.video_off < vr::HEADER {
            (h[s.video_off..].as_ptr(), vr::HEADER - s.video_off)
        } else {
            let at = s.video_off - vr::HEADER;
            (s.video[at..].as_ptr(), (s.video.len() - at).min(4096))
        };
        let w = unsafe { (sys.channel_write)(s.video_out, p, n) };
        if w <= 0 {
            return;
        }
        s.video_off += w as usize;
    }
}

fn send_covers(s: &mut Feed) {
    let sys = unsafe { &*s.syscalls };
    while s.cover < demo::ALBUM_COUNT {
        if s.cover_off == 0 {
            demo::cover_at(s.cover, s.cover_side, &mut s.cover_px);
        }
        let key = demo::m::cover_key(s.cover);
        let side = s.cover_side;
        let (len, next) = images::encode_chunk(
            &mut s.chunk,
            key,
            side,
            side,
            &s.cover_px[..side * side * 2],
            s.cover_off,
        );
        if unsafe {
            msg_write(
                sys,
                s.model_out,
                images::MSG_IMAGE,
                s.chunk.as_ptr(),
                len as u16,
            )
        } < 0
        {
            return;
        }
        s.cover_off = next;
        if next >= side * side * 2 {
            s.cover += 1;
            s.cover_off = 0;
        }
    }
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
    reason = "prism_model_feed's module_new is the kernel's fixed eight-argument entry point"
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
        let s = &mut *(state as *mut Feed);
        let mut b = s.held.block_of(&HOLDS);
        s.model.carve(&mut b);
        if !b.whole() {
            return -4;
        }
        s.syscalls = syscalls as *const SyscallTable;
        s.commands_in = in_chan;
        s.model_out = out_chan;
        s.video_out = dev_channel_port(&*s.syscalls, 1, 1);
        s.video_game = -1;
        s.cover_side = demo::COVER_SIDE;
        if !params.is_null() && params_len >= 4 && *params == 0xFE && *params.add(1) == 0x01 {
            params_def::parse_tlv(s, params, params_len);
        } else {
            params_def::set_defaults(s);
        }
        s.app = demo::Demo {
            albums: s.albums as usize,
            window: s.window as usize,
            ..demo::Demo::default()
        };
        if s.game > 0 {
            s.app.section = 1;
            s.app.game = s.game as i32 - 1;
        }
        s.stale = true;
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
    let s = unsafe { &mut *(state as *mut Feed) };
    if s.model_out < 0 {
        return StepReturn::error(-1);
    }
    read_commands(s);
    send(s);
    send_video(s);
    StepReturn::Continue
}

fluxor_rt::wasm_entry!();
