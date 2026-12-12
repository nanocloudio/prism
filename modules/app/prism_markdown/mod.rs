//! Prism's Markdown front end (PIC module).
//!
//! A front end bound by MIME type: the project binds `text/markdown`'s
//! bound name, `front_text_markdown`, to the `prism_markdown` stack under
//! `[uses.stacks]`, and a graph's asset builds a Markdown file through it
//! (`build: "@front_text_markdown"`). It meets the build-step interface
//! `@document_compiler` meets (`input`, `output`, `diagnostics`, `exit`):
//! this module in front of `prism_compile`, handing it a verdict on
//! `front` (`front_page.rs`).
//!
//! The document is read as UTF-8 (a byte order mark dropped; a byte that is
//! not UTF-8 refused where it stands), turned into the HTML CommonMark
//! defines as its meaning (`markdown.rs`: CommonMark 0.31.2 with GFM's
//! tables, task list items, strikethrough and extended autolinks), and
//! handed on as an HTML page (`PAGE`, `PAGE_HTML`): `<!DOCTYPE html>`, then
//! that HTML as the document's body, as one line (`html_page.rs`), with a
//! map from each block to its line in the Markdown. The compiler compiles
//! it as HTML, so it renders as the reference browser renders that HTML, and refuses
//! what it cannot render where the Markdown has it.

#![cfg_attr(any(target_os = "none", target_arch = "wasm32"), no_std)]

use core::ffi::c_void;
use core::ptr;

use abi::contracts::storage::fs;
use abi::SyscallTable;
use fluxor_abi as abi;

use fluxor_rt::*;

#[path = "../../common/char_refs.rs"]
pub mod char_refs;
#[path = "../../common/entities.rs"]
pub mod entities;
#[path = "../../common/front_page.rs"]
pub mod front_page;
#[path = "../../common/html_page.rs"]
pub mod html_page;
#[path = "../../common/markdown.rs"]
pub mod markdown;
#[path = "../../common/messages.rs"]
pub mod messages;
#[path = "../../common/messages_data.rs"]
pub mod messages_data;

const MAX_PATH: usize = front_page::NAME_MAX;
/// The largest Markdown document.
const MAX_DOC: usize = 128 * 1024;
/// The HTML it is turned into, before it is made one line.
const HTML: usize = 256 * 1024;
const READ_CHUNK: usize = 4096;
const WRITE_CHUNK: usize = 4096;

/// What the page holds before and after the document's HTML.
const PAGE_HEAD: &[u8] = b"<!DOCTYPE html><html><head></head><body>";
const PAGE_TAIL: &[u8] = b"</body></html>";

const PH_START: u8 = 0;
const PH_SEND: u8 = 1;

#[repr(C)]
struct State {
    syscalls: *const SyscallTable,
    front_out: i32,
    phase: u8,
    input: [u8; MAX_PATH],
    input_len: usize,
    head: [u8; front_page::HDR],
    kind: u8,
    /// The verdict's body: the page, or the diagnostics.
    body: [u8; front_page::PAGE_MAX],
    body_len: usize,
    names: [u8; 1 + MAX_PATH],
    names_len: usize,
    map: [u8; front_page::MAP_MAX],
    map_len: usize,
    refs: char_refs::Refs,
    total: usize,
    sent: usize,
    /// The compiler's message catalog, sent before the verdict
    /// (`messages.rs`): bytes of it away.
    msgs_sent: usize,
    chunk: [u8; READ_CHUNK],
    doc: [u8; MAX_DOC],
    html: [u8; HTML],
    marks: [u32; markdown::MAX_MARKS],
    md: markdown::Md,
}

const STATE_SIZE: usize = core::mem::size_of::<State>();
fluxor_rt::module_facts! { state: State }

mod params_def {
    use super::State;
    use super::MAX_PATH;

    fluxor_rt::define_params! {
        State;

        1, input, str, 0
            => |s, d, len| {
                if len == 0 || len > MAX_PATH { return; }
                core::ptr::copy_nonoverlapping(d, s.input.as_mut_ptr(), len);
                s.input_len = len;
            };
    }
}

impl State {
    /// A refusal at `line`:`col` of the document, in the compiler's form.
    fn refuse(&mut self, line: u32, col: u32, msg: &[u8], bounded: bool) {
        let n = self.input_len;
        let name = &self.input[n.saturating_sub(front_page::NAME_SHOWN)..n];
        let mut w = Writer {
            buf: &mut self.body[..front_page::DIAG_MAX],
            len: 0,
        };
        w.put(name);
        w.put(b":");
        w.num(line);
        w.put(b":");
        w.num(col);
        w.put(b": error: ");
        w.put(msg);
        w.put(b"\n");
        self.body_len = w.len;
        self.kind = front_page::FAIL;
        self.verdict(1, bounded);
    }

    fn verdict(&mut self, errors: u32, bounded: bool) {
        let head = front_page::Head {
            kind: self.kind,
            id: [0; 14],
            bounded,
            errors,
            body_len: self.body_len,
            names_len: self.names_len,
            map_len: self.map_len,
            enc: [front_page::PAGE_HTML, 0, 0],
            refs_len: self.refs.len,
        };
        head.write(&mut self.head);
        self.total = front_page::HDR + head.rest();
        self.sent = 0;
    }

    /// Read, convert and lower the document: the verdict to send.
    fn judge(&mut self, sys: &SyscallTable) {
        self.names_len = 0;
        self.map_len = 0;
        self.refs.clear();
        let n = self.input_len;
        let mut path = [0u8; MAX_PATH];
        path[..n].copy_from_slice(&self.input[..n]);
        let Some(len) = read_file(sys, &path[..n], &mut self.doc, &mut self.chunk) else {
            // The compiler reports a file it cannot read itself.
            self.kind = front_page::PASS;
            self.body_len = 0;
            self.verdict(0, false);
            return;
        };
        let bom = if self.doc[..len].starts_with(&[0xEF, 0xBB, 0xBF]) {
            3
        } else {
            0
        };
        if let Some(bad) = markdown::invalid_utf8(&self.doc[bom..len]) {
            let at = bom + bad;
            let (line, col) = place(&self.doc[bom..at]);
            self.refuse(
                line,
                col,
                b"a byte that is not UTF-8: Prism reads a Markdown document as UTF-8",
                false,
            );
            return;
        }
        let State { doc, html, md, .. } = self;
        md.gfm = true;
        let mut out = markdown::Out {
            buf: &mut html[..],
            len: 0,
            over: false,
        };
        let converted = md.convert(&doc[bom..len], &mut out);
        let hl = out.len;
        if let Err(b) = converted {
            self.refuse(
                b.line.max(1),
                1,
                b"the Markdown document holds more than Prism's Markdown front end does",
                true,
            );
            return;
        }
        // The page: one line, its blocks' places marked.
        let nm = self.md.nmarks;
        for k in 0..nm {
            self.marks[k] = self.md.marks[k].0;
        }
        let mut at = 0usize;
        let ok = put(&mut self.body, &mut at, PAGE_HEAD)
            && html_page::linearize(
                &self.html[..hl],
                &mut self.body,
                &mut at,
                &mut self.marks[..nm],
            )
            && put(&mut self.body, &mut at, PAGE_TAIL);
        if !ok {
            self.refuse(
                1,
                1,
                b"the Markdown document's HTML is larger than Prism's compiler takes",
                true,
            );
            return;
        }
        self.body_len = at;
        // The map: the page's head is the document's first line; each block
        // its own.
        let mut entries = 0usize;
        front_page::put_entry(&mut self.map, 0, 0, 1, 1, 0);
        entries += 1;
        for k in 0..nm.min(front_page::MAX_MAP - 1) {
            let line = self.md.marks[k].1;
            front_page::put_entry(&mut self.map, entries, self.marks[k], line, 1, 0);
            entries += 1;
        }
        self.map_len = entries * front_page::ENTRY;
        let shown = n.min(MAX_PATH);
        self.names[0] = shown as u8;
        self.names[1..1 + shown].copy_from_slice(&self.input[..shown]);
        self.names_len = 1 + shown;
        entities::collect(&self.body[..self.body_len], &mut self.refs);
        self.kind = front_page::PAGE;
        self.verdict(0, false);
    }

    /// Send what of the verdict the channel takes; true once it is all away.
    fn send(&mut self, sys: &SyscallTable) -> bool {
        use front_page::HDR;
        let mut hdr = [0u8; HDR];
        let catalog = [&messages_data::INDEX[..], messages_data::TEXTS];
        front_page::Head {
            kind: front_page::MSGS,
            body_len: catalog[0].len() + catalog[1].len(),
            ..Default::default()
        }
        .write(&mut hdr);
        let out = self.front_out;
        let away = messages::send(&mut self.msgs_sent, [&hdr, catalog[0], catalog[1]], |p| {
            let w = unsafe { (sys.channel_write)(out, p.as_ptr(), p.len().min(WRITE_CHUNK)) };
            w as isize
        });
        if !away {
            return false;
        }
        while self.sent < self.total {
            let (bn, nn, mn) = (self.body_len, self.names_len, self.map_len);
            let at = self.sent;
            let part: &[u8] = if at < HDR {
                &self.head[at..]
            } else if at < HDR + bn {
                &self.body[at - HDR..bn]
            } else if at < HDR + bn + nn {
                &self.names[at - HDR - bn..nn]
            } else if at < HDR + bn + nn + mn {
                &self.map[at - HDR - bn - nn..mn]
            } else {
                &self.refs.buf[at - HDR - bn - nn - mn..self.refs.len]
            };
            let k = part.len().min(WRITE_CHUNK);
            let w = unsafe { (sys.channel_write)(self.front_out, part.as_ptr(), k) };
            if w <= 0 {
                return false;
            }
            self.sent += w as usize;
        }
        true
    }
}

fn put(buf: &mut [u8], at: &mut usize, b: &[u8]) -> bool {
    if *at + b.len() > buf.len() {
        return false;
    }
    buf[*at..*at + b.len()].copy_from_slice(b);
    *at += b.len();
    true
}

/// The line and column (in characters, from 1) just past `text`.
fn place(text: &[u8]) -> (u32, u32) {
    let line = 1 + text.iter().filter(|&&c| c == b'\n').count() as u32;
    let col = 1 + text
        .iter()
        .rev()
        .take_while(|&&c| c != b'\n')
        .filter(|&&c| c & 0xC0 != 0x80)
        .count() as u32;
    (line, col)
}

/// Diagnostics written into a buffer, cut at its end.
struct Writer<'a> {
    buf: &'a mut [u8],
    len: usize,
}

impl Writer<'_> {
    fn put(&mut self, b: &[u8]) {
        let n = b.len().min(self.buf.len() - self.len);
        self.buf[self.len..self.len + n].copy_from_slice(&b[..n]);
        self.len += n;
    }

    fn num(&mut self, v: u32) {
        let mut d = [0u8; 10];
        let mut i = d.len();
        let mut v = v;
        loop {
            i -= 1;
            d[i] = b'0' + (v % 10) as u8;
            v /= 10;
            if v == 0 {
                break;
            }
        }
        let mut t = [0u8; 10];
        let n = d.len() - i;
        t[..n].copy_from_slice(&d[i..]);
        self.put(&t[..n]);
    }
}

/// Read the file at `path` into `buf`; its length, or `None` when it cannot
/// be opened or does not fit.
fn read_file(
    sys: &SyscallTable,
    path: &[u8],
    buf: &mut [u8],
    chunk: &mut [u8; READ_CHUNK],
) -> Option<usize> {
    let mut p = [0u8; MAX_PATH + 1];
    let n = path.len().min(MAX_PATH);
    p[..n].copy_from_slice(&path[..n]);
    let fd = unsafe { (sys.provider_call)(-1, fs::OPEN, p.as_mut_ptr(), n, ptr::null_mut(), 0) };
    if fd < 0 {
        return None;
    }
    let mut len = 0usize;
    let mut fits = true;
    loop {
        let r = unsafe {
            (sys.provider_call)(
                fd,
                fs::READ,
                ptr::null_mut(),
                0,
                chunk.as_mut_ptr(),
                READ_CHUNK,
            )
        };
        if r <= 0 {
            break;
        }
        let r = r as usize;
        if len + r > buf.len() {
            fits = false;
            break;
        }
        buf[len..len + r].copy_from_slice(&chunk[..r]);
        len += r;
    }
    unsafe { (sys.provider_call)(fd, fs::CLOSE, ptr::null_mut(), 0, ptr::null_mut(), 0) };
    fits.then_some(len)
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
    reason = "prism_markdown's module_new is the kernel's fixed eight-argument entry point"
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
        let s = &mut *(state as *mut State);
        s.syscalls = syscalls as *const SyscallTable;
        s.front_out = out_chan;
        if !params.is_null() && params_len >= 4 && *params == 0xFE && *params.add(1) == 0x01 {
            params_def::parse_tlv(s, params, params_len);
        } else {
            params_def::set_defaults(s);
        }
        s.phase = PH_START;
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
    if s.phase == PH_START {
        s.judge(sys);
        s.phase = PH_SEND;
        return StepReturn::Continue;
    }
    if s.send(sys) {
        StepReturn::Done
    } else {
        StepReturn::Continue
    }
}

fluxor_rt::wasm_entry!();
