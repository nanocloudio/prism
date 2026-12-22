//! Prism document compiler (PIC module).
//!
//! Reads the HTML named by `input` and the files it names through the FS
//! contract, compiles them (`driver.rs`, `compile.rs`) into a document
//! image (`document.rs`), and writes the image to `output`, or the errors
//! to `diagnostics`, then the exit code to `exit`, and finishes. It runs on
//! the build host as a build-time stack.
//!
//! With `response_out` wired it is a service instead: the run-time front end of a graph whose session takes its
//! document while it runs, a provider of Fluxor's `exchange`.
//! Each request on `request_in` is a CALL (no binding) whose `target` is
//! the operation and whose body its argument (`front_end.rs`):
//! `document.open` compiles a file (none: `input`), `document.style`
//! restyles the document, `document.html` replaces its text. Requests are
//! collected whole (`exchange::Collector`), one at a time (another is
//! answered `BUSY`); each is compiled and answered with the image as the
//! response body under the requester's credit, or a failure's outcome
//! with the diagnostics as the body. It never finishes. `slice` is the
//! driver steps a module step may take (default 1, so a compile shares
//! the scheduler with the session's frames); `budget` the most a compile
//! may take (0: no bound), past which it is answered `TOO_LARGE`,
//! `budget`.
//!
//! Documents are the document front end's, `prism_svgdoc`, wired in front
//! of the compiler: its verdict on each document comes on `front` (in[1];
//! `front_page.rs`). An HTML document arrives as its text, decoded to
//! UTF-8 and preprocessed (the input stream, `html_input.rs`), an SVG
//! document as the page it lowers it to. As a service, the requests reach
//! the compiler through it.

#![cfg_attr(any(target_os = "none", target_arch = "wasm32"), no_std)]

use core::ffi::c_void;
use core::ptr;

use abi::contracts::exchange as ex;
use abi::SyscallTable;
use fluxor_abi as abi;

use fluxor_rt::*;

#[path = "../../common/document.rs"]
pub mod document;
/// A diagnostic message, as its token (`messages.rs`): the text is
/// the document front end's, which sends the compiler its catalog.
macro_rules! msg {
    ($s:literal) => {{
        const M: [u8; $crate::messages::TOKEN] = $crate::messages::token($s);
        &M
    }};
}

#[path = "../../common/caps.rs"]
pub mod caps;
#[path = "driver.rs"]
pub mod driver;
#[path = "../../common/front_end.rs"]
pub mod front_end;
#[path = "../../common/media.rs"]
pub mod media;
#[path = "../../common/messages.rs"]
pub mod messages;
#[path = "../../common/shape.rs"]
pub mod shape;
#[path = "../../common/step_read.rs"]
pub mod step_read;

use driver::{Driver, Progress, MAX_FONTS_PARAM, MAX_PATH};

const WRITE_CHUNK: usize = 4096;

const PH_COMPILE: u8 = 0;
const PH_WRITE: u8 = 1;
const PH_EXIT: u8 = 2;
const PH_DONE: u8 = 3;
/// A service between requests.
const PH_IDLE: u8 = 4;
/// A service sending its answer on `response_out`.
const PH_SEND: u8 = 5;
/// After an image, its warnings on `diagnostics`.
const PH_WARN: u8 = 6;
/// A service reading the file `document.open` names, across steps.
const PH_OPEN: u8 = 7;

/// The compile's codes, as `exit` carries them: an image, errors, a file
/// that cannot be read; then a service's bounds.
const CODE_ERRORS: i32 = 1;
const CODE_UNREADABLE: i32 = 2;
const CODE_TOO_LARGE: i32 = 3;
const CODE_BUDGET: i32 = 4;

/// Requests collected whole, one at a time: a target (`front_end.rs`), a
/// little meta, and a body up to the longest (`document.html`).
type Requests = ex::Collector<ex::Plain, 1, 32, 256, { driver::MAX_HTML }>;
/// Records taken a step.
const STEP_RECORDS: usize = 8;

#[repr(C)]
struct State {
    syscalls: *const SyscallTable,
    output: i32,
    diagnostics: i32,
    exit: i32,
    phase: u8,
    /// Bytes of the result (image or diagnostics) written so far.
    sent: usize,
    code: i32,
    exit_sent: usize,
    /// `emit: paths`: the output is the document's path pack, not the
    /// image.
    emit_paths: bool,
    /// A service: `response_out` (out[3]) is wired; `request_in` (in[0])
    /// carries its requests.
    resp_out: i32,
    req_in: i32,
    /// Driver steps a module step may take, and a compile may take (0: no
    /// bound); steps the compile in hand has taken.
    slice: u32,
    budget: u32,
    steps: u32,
    /// A refusal the service answers without compiling (a file it cannot
    /// read or hold), and its text.
    early: i32,
    note: [u8; 160],
    note_len: usize,
    /// The call being answered: its HEAD sent, and the body bytes sent
    /// (`sent`).
    serving: bool,
    head_sent: bool,
    reqs: Requests,
    rin: [u8; ex::RECORD_MAX],
    rout: [u8; ex::RECORD_MAX],
    outbox: ExchangeOutbox,
    /// The answer a record `resp_out` can never carry was refused with, 0
    /// while none was: the step that met it fails.
    refused: i32,
    d: Driver,
}

const STATE_SIZE: usize = core::mem::size_of::<State>();
fluxor_rt::module_facts! { state: State }

mod params_def {
    use super::p_u32;
    use super::State;
    use super::MAX_PATH;

    /// One chunk of `fonts` or `font_packs`, appended.
    unsafe fn fonts_chunk(s: &mut State, d: *const u8, len: usize) {
        let at = s.d.fonts_len;
        let n = len.min(super::MAX_FONTS_PARAM - at);
        core::ptr::copy_nonoverlapping(d, s.d.fonts.as_mut_ptr().add(at), n);
        s.d.fonts_len = at + n;
    }

    fluxor_rt::define_params! {
        State;

        1, input, str, 0
            => |s, d, len| {
                if len == 0 || len > MAX_PATH { return; }
                let mut i = 0usize;
                while i < len {
                    s.d.input[i] = *d.add(i);
                    i += 1;
                }
                s.d.input_len = len;
            };
        // Chunked: a list of glyph pack paths outgrows one 255-byte entry
        // (each chunk appended).
        2, fonts, str_chunked, 0, max super::MAX_FONTS_PARAM
            => |s, d, len| { fonts_chunk(s, d, len); };
        // `fonts` given a list asset (`${asset:<list>}`, a graph param of
        // any number of fonts): the same packs; a graph gives one of the two.
        7, font_packs, str_chunked, 0, max super::MAX_FONTS_PARAM
            => |s, d, len| { fonts_chunk(s, d, len); };
        3, scales, str, 0
            => |s, d, len| {
                let n = len.min(64);
                core::ptr::copy_nonoverlapping(d, s.d.scales.as_mut_ptr(), n);
                s.d.scales_len = n;
            };
        // The capability set of the session the image is for: its variant's
        // name.
        4, session, str, 0
            => |s, d, len| {
                let n = len.min(32);
                core::ptr::copy_nonoverlapping(d, s.d.session.as_mut_ptr(), n);
                s.d.session_len = n;
            };
        5, emit, str, 0
            => |s, d, len| {
                let v = core::slice::from_raw_parts(d, len);
                // `pictures`: the input is a sprite, the output its picture
                // pack (written where the path pack is).
                s.d.emit_pictures = v == b"pictures";
                s.emit_paths = v == b"paths" || s.d.emit_pictures;
            };
        6, ops, str, 0
            => |s, d, len| {
                let n = len.min(256);
                core::ptr::copy_nonoverlapping(d, s.d.ops.as_mut_ptr(), n);
                s.d.ops_len = n;
            };
        // What the session the image is for holds of its capacities, where
        // its graph states them: `<name>=<figure>`, comma-separated.
        18, capacities, str_chunked, 0, max super::driver::MAX_CAPACITIES_PARAM
            => |s, d, len| {
                let at = s.d.capacities_len;
                let n = len.min(super::driver::MAX_CAPACITIES_PARAM - at);
                core::ptr::copy_nonoverlapping(d, s.d.capacities.as_mut_ptr().add(at), n);
                s.d.capacities_len = at + n;
            };
        // `paged`: lay the document out in pages (`pages.rs`): `WxH+M` px,
        // or `letter`; empty for a screen.
        17, paged, str, 0
            => |s, d, len| {
                let n = len.min(32);
                core::ptr::copy_nonoverlapping(d, s.d.paged.as_mut_ptr(), n);
                s.d.paged_len = n;
            };
        // The draw consumer's `layer_depth`: the groups it holds at once.
        // Digits; empty: not given.
        16, layer_depth, str, 0
            => |s, d, len| {
                let v = core::slice::from_raw_parts(d, len.min(8));
                let mut n = 0u32;
                let mut any = false;
                for &c in v.iter().filter(|c| !c.is_ascii_whitespace()) {
                    if !c.is_ascii_digit() {
                        return;
                    }
                    n = (n * 10 + (c - b'0') as u32).min(254);
                    any = true;
                }
                s.d.layer_depth = if any { n as u8 + 1 } else { 0 };
            };
        // Chunked, as `fonts`.
        8, ua_generic, str_chunked, 0, max super::driver::MAX_UA_PARAM
            => |s, d, len| {
                let at = s.d.ua_generic_len;
                let n = len.min(super::driver::MAX_UA_PARAM - at);
                core::ptr::copy_nonoverlapping(d, s.d.ua_generic.as_mut_ptr().add(at), n);
                s.d.ua_generic_len = at + n;
            };
        10, root, str, 0
            => |s, d, len| {
                let mut n = len.min(MAX_PATH);
                let p = core::slice::from_raw_parts(d, n);
                // Without its trailing `/`: a URL path brings its own.
                while n > 0 && p[n - 1] == b'/' {
                    n -= 1;
                }
                crate::document::fixed::put(&mut s.d.root, 0, crate::document::fixed::at(p, ..n));
                s.d.root_len = n;
            };
        11, slice, u32, 1
            => |s, d, len| { s.slice = p_u32(d, len, 0, 1).max(1); };
        12, budget, u32, 0
            => |s, d, len| { s.budget = p_u32(d, len, 0, 0); };
        // `images`: a raster `<img src>` is laid out and not drawn, with a
        // warning (comma-separated kinds; `images` the one there is).
        14, placeholders, str, 0
            => |s, d, len| {
                let v = core::slice::from_raw_parts(d, len);
                s.d.placeholder_images = v.split(|&c| c == b',').any(|w| super::driver::trim_word(w) == b"images");
            };
        // `decode`: a raster `<img src>` is drawn from the pixels an image
        // decoder the graph wires answers the session with.
        15, images, str, 0
            => |s, d, len| {
                let v = core::slice::from_raw_parts(d, len);
                s.d.decode_images = super::driver::trim_word(v) == b"decode";
            };
        13, pictures, str, 0
            => |s, d, len| {
                let n = len.min(super::driver::MAX_PICTURES_PARAM);
                core::ptr::copy_nonoverlapping(d, s.d.pictures.as_mut_ptr(), n);
                s.d.pictures_len = n;
            };
    }
}

fn log(s: &State, msg: &[u8]) {
    unsafe { dev_log(&*s.syscalls, 3, msg.as_ptr(), msg.len()) };
}

/// Offer the `n`-byte record in `rout` to the requester: placed now, or
/// held for the next step. One that can never land is recorded in
/// `refused`, and nothing more is sent this step.
fn send_record(s: &mut State, sys: &SyscallTable, n: usize) {
    if s.refused != 0 {
        return;
    }
    if let Err(rc) = unsafe { s.outbox.send(sys, s.resp_out, &s.rout, n) } {
        s.refused = rc;
    }
}

/// Place the record held for the requester: false while it is held, or
/// when it can never land (recorded in `refused`).
fn flush_record(s: &mut State, sys: &SyscallTable) -> bool {
    match unsafe { s.outbox.flush(sys, s.resp_out, &s.rout) } {
        Ok(clear) => clear,
        Err(rc) => {
            s.refused = rc;
            false
        }
    }
}

/// Write `len` bytes of `buf` from `s.sent` to `chan`; returns whether all
/// of it has gone.
fn send(sys: &SyscallTable, chan: i32, buf: &[u8], sent: &mut usize) -> bool {
    while *sent < buf.len() {
        let w = unsafe {
            (sys.channel_write)(
                chan,
                buf.as_ptr().add(*sent),
                (buf.len() - *sent).min(WRITE_CHUNK),
            )
        };
        if w <= 0 {
            return false;
        }
        *sent += w as usize;
    }
    true
}

// --- Module ABI ----------------------------------------------------------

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
    reason = "prism_compile's module_new is the kernel's fixed eight-argument entry point"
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
        s.syscalls = syscalls as *const SyscallTable;
        s.output = out_chan;
        s.diagnostics = dev_channel_port(&*s.syscalls, 1, 1);
        s.exit = dev_channel_port(&*s.syscalls, 1, 2);
        s.resp_out = dev_channel_port(&*s.syscalls, 1, 3);
        s.req_in = in_chan;
        s.d.front_in = dev_channel_port(&*s.syscalls, 0, 1);
        // The loader, for a URL with an http(s) scheme (`fetch.rs`).
        s.d.rd.req = dev_channel_port(&*s.syscalls, 1, 4);
        s.d.rd.resp = dev_channel_port(&*s.syscalls, 0, 2);
        s.slice = 1;
        // Zeroed is not empty for the owed grant and refusal: take them.
        let _ = s.reqs.take_grant();
        let _ = s.reqs.take_refusal();
        if !params.is_null() && params_len >= 4 && *params == 0xFE && *params.add(1) == 0x01 {
            params_def::parse_tlv(s, params, params_len);
        } else {
            params_def::set_defaults(s);
        }
        if s.resp_out >= 0 {
            // A service: it compiles what it is asked for.
            s.phase = PH_IDLE;
            return 0;
        }
        begin(s);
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
    let sys = unsafe { &*s.syscalls };
    if s.resp_out >= 0 {
        let r = serve(s, sys);
        // A record the response port can never carry fails the step:
        // holding it would wait for a drain that cannot help.
        return if s.refused != 0 {
            StepReturn::error(s.refused)
        } else {
            r
        };
    }
    match s.phase {
        PH_COMPILE => {
            match s.d.step(sys) {
                // A file's reader wakes the compile when its bytes come.
                Progress::Waiting => return StepReturn::Continue,
                Progress::Working => {}
                Progress::Done(code) => {
                    if code == CODE_UNREADABLE {
                        log(s, b"[prism_compile] cannot read the input");
                    }
                    s.code = code;
                    s.sent = 0;
                    s.phase = PH_WRITE;
                }
            }
            again(sys)
        }
        PH_WRITE => {
            let c = &s.d.c;
            let done = if s.code == 0 {
                let out: &[u8] = if s.emit_paths {
                    crate::document::fixed::at(&c.pack_out, ..c.pack_len)
                } else {
                    crate::document::fixed::at(&c.out, ..c.out_len)
                };
                s.output < 0 || send(sys, s.output, out, &mut s.sent)
            } else if s.diagnostics >= 0 {
                send(
                    sys,
                    s.diagnostics,
                    crate::document::fixed::at(&c.diag, ..c.diag_len),
                    &mut s.sent,
                )
            } else {
                let len = c.diag_len.min(512);
                let mut line = [0u8; 512];
                crate::document::fixed::put(
                    &mut line,
                    0,
                    crate::document::fixed::at(&c.diag, ..len),
                );
                log(s, crate::document::fixed::at(&line, ..len));
                true
            };
            if done && s.code == 0 && c.warnings > 0 && s.diagnostics >= 0 {
                s.phase = PH_WARN;
                s.sent = 0;
            } else if done {
                s.phase = PH_EXIT;
                s.exit_sent = 0;
            }
            // Not done: a write was refused, and its drain wakes the step.
            if done {
                return again(sys);
            }
            StepReturn::Continue
        }
        PH_WARN => {
            let c = &s.d.c;
            if send(
                sys,
                s.diagnostics,
                crate::document::fixed::at(&c.diag, ..c.diag_len),
                &mut s.sent,
            ) {
                s.phase = PH_EXIT;
                s.exit_sent = 0;
                return again(sys);
            }
            StepReturn::Continue
        }
        PH_EXIT => {
            let code = s.code.to_le_bytes();
            if s.exit < 0 || send(sys, s.exit, &code, &mut s.exit_sent) {
                s.phase = PH_DONE;
                return StepReturn::Done;
            }
            StepReturn::Continue
        }
        _ => StepReturn::Done,
    }
}

// --- The service ---------------------------------------------------------

/// Start a compile of the document as it now stands.
fn begin(s: &mut State) {
    s.d.start();
    s.steps = 0;
    s.early = 0;
    s.phase = PH_COMPILE;
}

/// What the service answers: the refusal's text, the diagnostics, or the
/// image (or path pack).
fn body<'a>(d: &'a Driver, note: &'a [u8], early: bool, code: i32, paths: bool) -> &'a [u8] {
    let c = &d.c;
    if early {
        note
    } else if code != 0 {
        crate::document::fixed::at(&c.diag, ..c.diag_len)
    } else if paths {
        crate::document::fixed::at(&c.pack_out, ..c.pack_len)
    } else {
        crate::document::fixed::at(&c.out, ..c.out_len)
    }
}

/// The answer's outcome, `error` field and `content-type` for `code`
/// (`front_end.rs`).
fn answer_of(code: i32, paths: bool) -> (u8, &'static [u8], &'static [u8]) {
    use front_end::error;
    let text = front_end::TEXT_TYPE;
    match code {
        0 if paths => (ex::outcome::OK, b"", front_end::PATHS_TYPE),
        0 => (ex::outcome::OK, b"", front_end::IMAGE_TYPE),
        CODE_UNREADABLE => (ex::outcome::NOT_FOUND, error::NOT_FOUND, text),
        CODE_TOO_LARGE => (ex::outcome::TOO_LARGE, error::TOO_LARGE, text),
        CODE_BUDGET => (ex::outcome::TOO_LARGE, error::BUDGET, text),
        _ => (ex::outcome::FAILED, error::INVALID, text),
    }
}

/// Answer the call in hand with `code`.
fn answer(s: &mut State, code: i32) {
    s.code = code;
    s.sent = 0;
    s.head_sent = false;
    s.phase = PH_SEND;
}

/// Refuse the call in hand without compiling.
fn refuse(s: &mut State, code: i32, what: &[u8]) {
    let mut n = 0;
    for part in [
        crate::document::fixed::at(&s.d.input, ..s.d.input_len),
        what,
    ] {
        for &c in part {
            if n < s.note.len() {
                s.note[n] = c;
                n += 1;
            }
        }
    }
    s.note_len = n;
    s.early = code;
    answer(s, code);
}

/// Read the file at `path` as the document's text (`document.open`): its
/// name becomes `input`, so the files it links are read beside it.
fn open(s: &mut State, sys: &SyscallTable, path: &[u8]) {
    let n = path.len().min(MAX_PATH);
    crate::document::fixed::put(&mut s.d.input, 0, crate::document::fixed::at(path, ..n));
    s.d.input_len = n;
    s.d.style_len = 0;
    s.d.html_len = 0;
    s.phase = PH_OPEN;
    read_open(s, sys);
}

/// Read on the file `document.open` names (`open`): its bytes may arrive
/// over several steps (a `fetch()`-backed provider).
fn read_open(s: &mut State, sys: &SyscallTable) {
    let len = match s.d.read_html(sys) {
        step_read::Got::Pending => return,
        step_read::Got::Done(len) => len,
        _ => {
            refuse(s, CODE_UNREADABLE, b": cannot be read");
            return;
        }
    };
    let over = len > driver::MAX_HTML;
    let mut len = len.min(driver::MAX_HTML);
    if over {
        refuse(
            s,
            CODE_TOO_LARGE,
            b": larger than the compiler's HTML buffer",
        );
        return;
    }
    if len == 0 {
        // An empty file is a document; the driver takes an empty `html`
        // as "read the file": one space is the same document.
        s.d.html[0] = b' ';
        len = 1;
    }
    s.d.html_len = len;
    begin(s);
}

/// Answer `id` with `outcome` and no body, `RAISED`: a request refused
/// before it was taken (`err`, empty for none).
fn raise(s: &mut State, sys: &SyscallTable, id: ex::ExchangeId, outcome: u8, err: &[u8]) {
    let mut w = ex::MetaWriter::new(crate::document::fixed::at_mut(
        &mut s.rout[..],
        ex::response_body_at(0)..,
    ));
    if !err.is_empty() {
        w.put(b"error", err);
    }
    let meta_len = w.finish().unwrap_or(0);
    let n = ex::seal_response_in_place::<ex::Plain>(
        &id,
        ex::flag::RAISED,
        outcome,
        0,
        meta_len,
        0,
        &mut s.rout,
    )
    .unwrap_or(0);
    if n > 0 {
        send_record(s, sys, n);
    }
}

/// Take the call collected whole: what it asks changes the document, and
/// a compile starts (or it is answered at once).
fn take_call(s: &mut State, sys: &SyscallTable) {
    let Some(r) = s.reqs.request(0) else {
        return;
    };
    let (id, target, body) = (r.id, r.target, r.body);
    let n = body.len();
    s.serving = true;
    // The SVG front end's verdict on what this call compiles names it.
    s.d.front_id = id.0;
    let holds = ex::meta_get(r.meta, front_end::HOLDS);
    s.d.held = holds.is_some_and(|h| h.len() == s.d.holds.len());
    if s.d.held {
        crate::document::fixed::put(&mut s.d.holds, 0, holds.unwrap_or(&[]));
    } else if holds.is_some() {
        refuse(
            s,
            CODE_ERRORS,
            b": the call's `holds` is not a session's capabilities and capacities",
        );
        return;
    }
    if *target == *front_end::HTML {
        crate::document::fixed::put(&mut s.d.html, 0, body);
        s.d.html_len = n;
        begin(s);
    } else if *target == *front_end::STYLE {
        if n > driver::MAX_STYLE {
            refuse(
                s,
                CODE_TOO_LARGE,
                b": a stylesheet larger than the compiler holds",
            );
            return;
        }
        crate::document::fixed::put(&mut s.d.style, 0, body);
        s.d.style_len = n;
        begin(s);
    } else if *target == *front_end::OPEN {
        if n == 0 {
            // The document the compiler holds.
            if s.d.input_len == 0 {
                refuse(s, CODE_UNREADABLE, b"<document>: no document to open");
                return;
            }
            begin(s);
        } else if n > MAX_PATH {
            refuse(
                s,
                CODE_TOO_LARGE,
                b": a path longer than the compiler holds",
            );
        } else {
            let mut path = [0u8; MAX_PATH];
            crate::document::fixed::put(&mut path, 0, body);
            open(s, sys, crate::document::fixed::at(&path, ..n));
        }
    } else {
        s.serving = false;
        s.reqs.release(0);
        raise(
            s,
            sys,
            id,
            ex::outcome::REFUSED,
            front_end::error::UNSUPPORTED,
        );
    }
}

/// Take what `request_in` has, a few records a step: requests, the
/// requester's credit, an abort.
fn requests(s: &mut State, sys: &SyscallTable) {
    if s.req_in < 0 {
        return;
    }
    for _ in 0..STEP_RECORDS {
        if s.outbox.holding() {
            return;
        }
        let p = unsafe { (sys.channel_poll)(s.req_in, abi::poll::IN) };
        if p <= 0 || (p as u32 & abi::poll::IN) == 0 {
            return;
        }
        let n = unsafe { (sys.channel_read)(s.req_in, s.rin.as_mut_ptr(), ex::RECORD_MAX) };
        if n <= 0 {
            return;
        }
        let taken = s
            .reqs
            .accept(crate::document::fixed::at(&s.rin, ..n as usize));
        if let Some((id, bytes)) = s.reqs.take_grant() {
            let k = ex::write_credit(&id, bytes, &mut s.rout).unwrap_or(0);
            send_record(s, sys, k);
        } else if let Some((id, why)) = s.reqs.take_refusal() {
            let err = if why == ex::Refuse::TooLarge {
                front_end::error::TOO_LARGE
            } else {
                b""
            };
            raise(s, sys, id, why.outcome(), err);
        }
        if s.serving && s.reqs.request(0).is_none() {
            // Aborted: the answer has nowhere to go.
            s.serving = false;
            s.phase = PH_IDLE;
        }
        if let Ok(Some(_)) = taken {
            take_call(s, sys);
        }
    }
    // The step's records ran out with more to take: the rest, unread, wake
    // nothing.
    unsafe { dev_wake_self(sys) };
}

/// Send the answer: its HEAD (outcome, type, length, and the first bytes),
/// then the body under the requester's credit.
fn send_answer(s: &mut State, sys: &SyscallTable) {
    for _ in 0..STEP_RECORDS {
        if s.outbox.holding() {
            return;
        }
        let Some(r) = s.reqs.request(0) else {
            s.serving = false;
            s.phase = PH_IDLE;
            return;
        };
        let (id, granted) = (r.id, r.resp_credit as usize);
        let b = body(
            &s.d,
            crate::document::fixed::at(&s.note, ..s.note_len),
            s.early != 0,
            s.code,
            s.emit_paths,
        );
        let total = b.len();
        let credit = granted.saturating_sub(s.sent);
        let n = if !s.head_sent {
            let (outcome, err, ty) = answer_of(s.code, s.emit_paths);
            let mut dec = [0u8; 12];
            let mut k = dec.len();
            let mut v = total;
            loop {
                k -= 1;
                (*crate::document::fixed::at_mut(&mut dec[..], k)) = b'0' + (v % 10) as u8;
                v /= 10;
                if v == 0 {
                    break;
                }
            }
            let mut w = ex::MetaWriter::new(crate::document::fixed::at_mut(
                &mut s.rout[..],
                ex::response_body_at(0)..,
            ));
            w.put(ex::META_CONTENT_TYPE, ty);
            w.put(b"content-length", crate::document::fixed::at(&dec, k..));
            if !err.is_empty() {
                w.put(b"error", err);
            }
            let meta_len = w.finish().unwrap_or(0);
            let at = ex::response_body_at(meta_len);
            let inline = total.min(ex::RECORD_MAX - at).min(credit);
            crate::document::fixed::put(&mut s.rout, at, crate::document::fixed::at(b, ..inline));
            let mut flags = if inline < total { ex::flag::MORE } else { 0 };
            if outcome != ex::outcome::OK {
                flags |= ex::flag::RAISED;
            }
            s.head_sent = true;
            s.sent = inline;
            ex::seal_response_in_place::<ex::Plain>(
                &id,
                flags,
                outcome,
                0,
                meta_len,
                inline,
                &mut s.rout,
            )
            .unwrap_or(0)
        } else {
            let k = (total - s.sent).min(ex::BODY_MAX).min(credit);
            if k == 0 {
                return;
            }
            crate::document::fixed::put(
                &mut s.rout,
                ex::HDR,
                crate::document::fixed::at(b, s.sent..s.sent + k),
            );
            s.sent += k;
            let more = if s.sent < total { ex::flag::MORE } else { 0 };
            ex::seal_body(&id, more, k, &mut s.rout).unwrap_or(0)
        };
        send_record(s, sys, n);
        if s.sent == total {
            // Whole: the next call may come.
            s.reqs.release(0);
            s.serving = false;
            s.phase = PH_IDLE;
            return;
        }
    }
    unsafe { dev_wake_self(sys) };
}

/// A service's step: a record that waits placed, requests in, a compile's
/// slice, its answer out.
fn serve(s: &mut State, sys: &SyscallTable) -> StepReturn {
    if !flush_record(s, sys) {
        return StepReturn::Continue;
    }
    requests(s, sys);
    if s.phase == PH_SEND {
        send_answer(s, sys);
        return StepReturn::Continue;
    }
    if s.phase == PH_OPEN {
        read_open(s, sys);
        // Read: the compile, or the refusal, goes on at once; else the
        // file's reader wakes the step.
        if s.phase != PH_OPEN {
            return again(sys);
        }
        return StepReturn::Continue;
    }
    if s.phase != PH_COMPILE {
        return StepReturn::Continue;
    }
    for _ in 0..s.slice {
        match s.d.step(sys) {
            // Its steps are the compile's own work: waiting is not, and
            // what it waits on (a file, the front end) wakes it.
            Progress::Waiting => return StepReturn::Continue,
            Progress::Working => {
                s.steps += 1;
                if s.budget > 0 && s.steps > s.budget {
                    refuse(s, CODE_BUDGET, b": the compile's step budget ran out");
                    return StepReturn::Burst;
                }
            }
            Progress::Done(code) => {
                if code != 0 {
                    log(s, b"[prism_compile] the document does not compile");
                }
                answer(s, code);
                return StepReturn::Burst;
            }
        }
    }
    // Every slice did work: the compile goes on in the next step.
    again(sys)
}

/// Step again in the next pass: work is left that no input, drain or
/// answer wakes the module for.
fn again(sys: &SyscallTable) -> StepReturn {
    unsafe { dev_wake_self(sys) };
    StepReturn::Continue
}

fluxor_rt::wasm_entry!();
