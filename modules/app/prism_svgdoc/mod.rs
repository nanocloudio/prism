//! Prism's document front end (PIC module),
//! named for its first work, SVG documents.
//!
//! Runs in front of the document compiler, `prism_compile`, and hands it
//! its verdict on each document it compiles on `front` (`front_page.rs`):
//! an HTML document's text, read as the HTML input stream reads it
//! (`html_input.rs`: its encoding found, decoded to UTF-8, newlines made
//! LF) with what it found; an SVG document refused (its diagnostics), or
//! the page it is lowered to (`svgdoc.rs`: parsed as XML, its own
//! stylesheets cascaded, its root one picture), with the map the compiler
//! takes its diagnostics on the page back through; or an HTML document
//! whose bytes cannot be decoded, refused where. With a text or a page go
//! the named character references it could hold, resolved from the
//! standard's table (`entities.rs`, `char_refs.rs`), which the compiler's
//! tokenizer reads by. It is a module of its own so the compiler links no
//! XML parser, no SVG cascade, no decoder and none of the standard's
//! tables (2026-12-05: 92 KB of the compiler's image for SVG, 21 KB for
//! the input stream and the references).
//!
//! At build time (`request_in` not wired) the document is `input`: it is
//! read once, judged, and the module finishes. The `prism_compile` stack
//! wires it so (`packaging/stack/prism_compile.yaml`).
//!
//! As a service (`request_in` wired) the requests meant for the compiler
//! come here first: every record is relayed unchanged on `request_out` to
//! the compiler's `request_in`, which answers the requester itself. A
//! request collected whole is also played on a copy of the compiler's
//! document (`input`, its text, the restyle; `front_end.rs`), with the
//! compiler's own rules, and a call the compiler will compile gets its
//! verdict, named by its exchange. One requester at a time, as the
//! compiler serves: a call the compiler answers `BUSY` still moves the
//! copy.
//!
//! Params: `input` (the document), `viewport` (`<width>x<height>` CSS px,
//! an SVG document's viewport; default the root's own size), `root` (the
//! directory an absolute URL path resolves under), `emit` (`pictures`: the
//! input is a sprite the compiler reads itself).

#![cfg_attr(any(target_os = "none", target_arch = "wasm32"), no_std)]

use core::ffi::c_void;
use core::ptr;

use abi::contracts::exchange as ex;
use abi::SyscallTable;
use fluxor_abi as abi;

use fluxor_rt::*;

/// The compiler's diagnostic messages in the sources shared with it, as
/// their text: the front end writes its own refusals (`messages.rs`).
macro_rules! msg {
    ($s:literal) => {
        $s
    };
}

#[path = "../../common/char_refs.rs"]
pub mod char_refs;
#[path = "doctypes.rs"]
pub mod doctypes;
#[path = "../../common/encoding.rs"]
pub mod encoding;
#[path = "../../common/entities.rs"]
pub mod entities;
#[path = "../../common/front_end.rs"]
pub mod front_end;
#[path = "../../common/front_page.rs"]
pub mod front_page;
#[path = "../../common/html_input.rs"]
pub mod html_input;
#[path = "../../common/messages.rs"]
pub mod messages;
#[path = "../../common/messages_data.rs"]
pub mod messages_data;
#[path = "../../common/step_read.rs"]
pub mod step_read;
// URLs resolved as the compiler resolves an asset page's (`driver.rs`).
#[path = "../../common/resource.rs"]
pub mod resource;
#[path = "svgdoc.rs"]
pub mod svgdoc;
#[path = "../../common/xml.rs"]
pub mod xml;
// Words matched as text.
#[path = "../../common/word.rs"]
pub mod word;
// Bounds-checked slices, for the loader's reader (`fetch.rs`).
#[path = "../../common/fixed.rs"]
pub mod fixed;
pub mod document {
    pub use super::fixed;
}
pub mod compile {
    pub use super::resource;
}
// A document named by an http(s) URL is read through the loader by the
// compiler's own reader.
#[path = "../prism_compile/fetch.rs"]
pub mod fetch;
/// The reader's exchange ids, and the URL an answer came from, kept: a
/// document's redirects end at its name.
const FETCH_TAG: &[u8; 4] = b"pfnt";
const URL_KEEP: usize = MAX_PATH;

use svgdoc::Front;

/// The compiler's bounds a request meets (`prism_compile` `driver.rs`):
/// a path, a document's text in place of its file, a restyle.
const MAX_PATH: usize = 240;
const MAX_HTML: usize = 64 * 1024;
const MAX_STYLE: usize = 16 * 1024;
const READ_CHUNK: usize = 4096;
const WRITE_CHUNK: usize = 4096;
/// Records taken a step.
const STEP_RECORDS: usize = 8;

/// The compiler's requests, collected as it collects them.
type Requests = ex::Collector<ex::Plain, 1, 32, 256, MAX_HTML>;

const PH_START: u8 = 0;
const PH_IDLE: u8 = 1;
const PH_DONE: u8 = 2;

/// Where a judgement stands (`State::stage`): its files are read across
/// steps, so one waiting on a `fetch()`-backed file goes on from
/// there next step. From the start; reading the file `document.open`
/// names; an SVG document's linked sheets; an XHTML document's.
const S_START: u8 = 0;
const S_OPEN: u8 = 1;
const S_LINKS: u8 = 2;
const S_SHEETS: u8 = 3;
/// `lower`'s answers besides a verdict's kind: waiting on a file's bytes,
/// and no verdict (a file `document.open` names that cannot be read: the
/// compiler refuses it itself).
const K_PENDING: u8 = 0xFE;
const K_NONE: u8 = 0xFF;

/// A refused document's diagnostics, in the compiler's form
/// (`file:line:col: error: message`), as `svgdoc.rs` writes them.
pub struct C {
    pub diag: [u8; front_page::DIAG_MAX],
    pub diag_len: usize,
    pub errors: u32,
    pub bounded: bool,
}

#[repr(C)]
struct State {
    syscalls: *const SyscallTable,
    front_out: i32,
    req_in: i32,
    req_out: i32,
    phase: u8,
    /// The document as the compiler holds it: its file, its text in
    /// place of the file's (empty: the file's), the restyle.
    input: [u8; MAX_PATH],
    input_len: usize,
    html: [u8; MAX_HTML],
    html_len: usize,
    style: [u8; MAX_STYLE],
    style_len: usize,
    root: [u8; MAX_PATH],
    root_len: usize,
    viewport: [u32; 2],
    pictures: bool,
    /// The verdict going out: its header, its body (the diagnostics or
    /// the page), the sources' names and the map; bytes sent.
    head: [u8; front_page::HDR],
    /// The verdict's kind; an HTML document's text (in `raw`) and what
    /// reading it found.
    kind: u8,
    text_len: usize,
    found: html_input::Found,
    /// The named character references the text or page could hold.
    refs: char_refs::Refs,
    names: [u8; front_page::NAMES_MAX],
    map: [u8; front_page::MAP_MAX],
    total: usize,
    sent: usize,
    /// The compiler's message catalog, sent before the first verdict
    /// (`messages.rs`): bytes of it away.
    msgs_sent: usize,
    /// A document read by URL whose redirects ended at another: that URL
    /// goes ahead of the verdict (`front_page.rs` `BASE`), its bytes away.
    base_len: usize,
    base_sent: usize,
    reqs: Requests,
    rin: [u8; ex::RECORD_MAX],
    /// The record being relayed, held until it is placed.
    fwd: [u8; ex::RECORD_MAX],
    outbox: ExchangeOutbox,
    chunk: [u8; READ_CHUNK],
    /// A document read from its file: the compiler's source memory, less
    /// its name.
    raw: [u8; front_page::SRC_MAX],
    c: C,
    front: Front,
    /// A page of another type (`doctypes.rs`, an HTML page): its sources'
    /// names and map lengths, the sheets it links.
    other: bool,
    /// The page is an XHTML document's (`front_page.rs` `XML_TABLES`).
    xhtml: bool,
    other_names: usize,
    other_map: usize,
    links: doctypes::Links,
    /// The judgement under way (`S_*`), the exchange it is for, the next
    /// linked sheet, and the file being read.
    stage: u8,
    judging: bool,
    judge_id: [u8; 14],
    lk: usize,
    rd: fetch::Reader,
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
        2, viewport, str, 0
            => |s, d, len| {
                s.viewport = super::viewport(core::slice::from_raw_parts(d, len));
            };
        3, root, str, 0
            => |s, d, len| {
                let mut n = len.min(MAX_PATH);
                let p = core::slice::from_raw_parts(d, n);
                // Without its trailing `/`: a URL path brings its own.
                while n > 0 && p[n - 1] == b'/' {
                    n -= 1;
                }
                s.root[..n].copy_from_slice(&p[..n]);
                s.root_len = n;
            };
        4, emit, str, 0
            => |s, d, len| {
                s.pictures = core::slice::from_raw_parts(d, len) == b"pictures";
            };
    }
}

// --- The document ------------------------------------------------------------

impl State {
    /// `dir(input)` + `rel` in `out`, as the compiler resolves a link:
    /// its length, or `None` when it is empty or too long, or absolute
    /// with no `root` to resolve it under.
    fn beside(&self, rel: &[u8], out: &mut [u8; MAX_PATH]) -> Option<usize> {
        let input = &self.input[..self.input_len];
        if input.starts_with(b"asset://") {
            // A graph asset's page: against its URL, as the compiler.
            let mut o = resource::Out::new(out);
            resource::resolve(input, rel, &mut o).ok()?;
            return Some(o.len);
        }
        if rel.first().copied() == Some(b'/') && self.root_len > 0 {
            let r = self.root_len;
            if r + rel.len() > MAX_PATH {
                return None;
            }
            out[..r].copy_from_slice(&self.root[..r]);
            out[r..r + rel.len()].copy_from_slice(rel);
            return Some(r + rel.len());
        }
        let d = self.input[..self.input_len]
            .iter()
            .rposition(|&c| c == b'/')
            .map_or(0, |p| p + 1);
        if rel.is_empty() || rel[0] == b'/' || d + rel.len() > MAX_PATH {
            return None;
        }
        out[..d].copy_from_slice(&self.input[..d]);
        out[d..d + rel.len()].copy_from_slice(rel);
        Some(d + rel.len())
    }

    /// Judge the document the compiler is about to compile, for exchange
    /// `id`, and make the verdict to send.
    fn judge(&mut self, sys: &SyscallTable, id: [u8; 14]) {
        if !self.judging {
            self.c.diag_len = 0;
            self.c.errors = 0;
            self.c.bounded = false;
        }
        self.judge_id = id;
        let kind = self.lower(sys);
        // Waiting on a file: judged on next step (`module_step`).
        self.judging = kind == K_PENDING;
        if self.judging || kind == K_NONE {
            return;
        }
        // The references the compiler's tokenizer reads by (`char_refs.rs`).
        let text: &[u8] = match kind {
            front_page::PAGE => self.front.page(),
            front_page::TEXT => &self.raw[..self.text_len],
            _ => &[],
        };
        entities::collect(text, &mut self.refs);
        let (body, names, map) = match kind {
            front_page::PAGE if self.other => {
                (self.front.page().len(), self.other_names, self.other_map)
            }
            front_page::PAGE => (
                self.front.page().len(),
                self.front.write_names(&mut self.names),
                self.front.write_map(&mut self.map),
            ),
            front_page::FAIL => (self.c.diag_len, 0, 0),
            front_page::TEXT => (self.text_len, 0, 0),
            _ => (0, 0, 0),
        };
        let f = self.found;
        let head = front_page::Head {
            kind,
            id,
            bounded: self.c.bounded,
            errors: self.c.errors,
            body_len: body,
            names_len: names,
            map_len: map,
            // A page's: what it is (an HTML page is UTF-8 and certain).
            enc: match kind {
                front_page::PAGE if self.other => {
                    [front_page::PAGE_HTML, self.links.enc, self.xhtml as u8]
                }
                front_page::PAGE => [front_page::PAGE_SVG, 0, 0],
                _ => [f.enc, f.by, f.flags()],
            },
            refs_len: self.refs.len,
        };
        head.write(&mut self.head);
        self.kind = kind;
        self.total = front_page::HDR + head.rest();
        self.sent = 0;
    }

    /// Read, sniff, parse and lower the document as the compiler's driver
    /// did when it held the front end: its verdict's kind.
    fn lower(&mut self, sys: &SyscallTable) -> u8 {
        match self.stage {
            S_OPEN => match self.read_open(sys) {
                Some(true) => self.stage = S_START,
                Some(false) => {
                    self.stage = S_START;
                    return K_NONE;
                }
                None => return K_PENDING,
            },
            S_LINKS => return self.svg_links(sys),
            S_SHEETS => return self.xhtml_sheets(sys),
            _ => {}
        }
        self.other = false;
        // An HTML page's sheets read as UTF-8 unless an XHTML document's
        // encoding says otherwise.
        self.links.enc = 0;
        let n = self.input_len;
        let in_place = self.html_len > 0;
        let net = !in_place && fetch::is_net(&self.input[..n]);
        if net {
            self.rd.dest = resource::dest::DOCUMENT;
        }
        let text_len = if in_place {
            self.html_len
        } else {
            // What the compiler cannot read it refuses itself.
            let room = front_page::SRC_MAX - n;
            match read_file(
                &mut self.rd,
                sys,
                &self.input[..n],
                &mut self.raw[..room],
                &mut self.chunk,
            ) {
                Some(Some(len)) if n > 0 => len,
                None => return K_PENDING,
                _ if net => return self.net_failed(),
                _ => return front_page::PASS,
            }
        };
        if net {
            return self.read_net(text_len);
        }
        let State {
            input,
            html,
            raw,
            front,
            c,
            pictures,
            ..
        } = self;
        let text: &[u8] = if in_place {
            &html[..text_len]
        } else {
            &raw[..text_len]
        };
        let name = &input[..n];
        if *pictures {
            return front_page::PASS;
        }
        let other = doctypes::kind(name, text);
        if other != doctypes::NONE {
            return self.lower_other(sys, other, text_len, in_place);
        }
        if !front.sniff(name, text) {
            return self.read_html(text_len, in_place);
        }
        front.begin(name, text);
        if !front.parse(c) {
            return front_page::FAIL;
        }
        self.lk = 0;
        self.svg_links(sys)
    }

    /// An SVG document's linked sheets, from the `lk`th, then its page.
    fn svg_links(&mut self, sys: &SyscallTable) -> u8 {
        self.stage = S_LINKS;
        while self.lk < self.front.links() {
            let k = self.lk;
            self.lk += 1;
            let mut href = [0u8; MAX_PATH];
            let hn = self.front.link_href(k).len().min(MAX_PATH);
            href[..hn].copy_from_slice(&self.front.link_href(k)[..hn]);
            let mut path = [0u8; MAX_PATH];
            let Some(pn) = self.beside(&href[..hn], &mut path) else {
                self.front
                    .link_failed(&mut self.c, k, b"a stylesheet is a relative path: ");
                continue;
            };
            let css = self.front.css_room();
            match read_file(&mut self.rd, sys, &path[..pn], css, &mut self.chunk) {
                Some(Some(len)) => self.front.link_loaded(k, len, &path[..pn]),
                Some(None) => {
                    self.front
                        .link_failed(&mut self.c, k, b"cannot read the stylesheet ")
                }
                None => {
                    self.lk = k;
                    return K_PENDING;
                }
            }
        }
        self.stage = S_START;
        if self.c.errors > 0 {
            return front_page::FAIL;
        }
        if self.style_len > 0 {
            self.front.add_restyle(&self.style[..self.style_len]);
        }
        if !self.front.emit(&mut self.c, self.viewport) {
            return front_page::FAIL;
        }
        front_page::PAGE
    }

    /// A document of another type (`doctypes.rs`), `text_len` bytes in
    /// `html` (`in_place`) or `raw`, lowered to an HTML page in the front
    /// end's, or refused; an XHTML document's linked sheets read for the
    /// case of their selectors.
    fn lower_other(&mut self, sys: &SyscallTable, kind: u8, text_len: usize, in_place: bool) -> u8 {
        let State {
            input,
            input_len,
            html,
            raw,
            front,
            c,
            names,
            map,
            links,
            viewport,
            ..
        } = self;
        let text: &[u8] = if in_place {
            &html[..text_len]
        } else {
            &raw[..text_len]
        };
        let name = &input[..*input_len];
        let lowered = match kind {
            doctypes::TEXT => doctypes::text(name, text, front.room(), c, map),
            doctypes::XHTML => doctypes::xhtml(name, text, front.room(), c, map, links),
            _ => doctypes::image(name, text, *viewport, front.room(), c, map),
        };
        let Some(map_len) = lowered else {
            return front_page::FAIL;
        };
        // One source, the document.
        let nn = name.len().min(front_page::NAME_MAX);
        names[0] = nn as u8;
        names[1..1 + nn].copy_from_slice(&name[..nn]);
        self.other_names = 1 + nn;
        self.other_map = map_len;
        self.other = true;
        self.xhtml = kind == doctypes::XHTML;
        if kind == doctypes::XHTML {
            self.lk = 0;
            return self.xhtml_sheets(sys);
        }
        front_page::PAGE
    }

    /// An XHTML document's linked sheets, from the `lk`th, read for the
    /// case of their selectors.
    fn xhtml_sheets(&mut self, sys: &SyscallTable) -> u8 {
        self.stage = S_SHEETS;
        while self.lk < self.links.n {
            let k = self.lk;
            self.lk += 1;
            let mut href = [0u8; MAX_PATH];
            let hn = self.links.len[k].min(MAX_PATH);
            href[..hn].copy_from_slice(&self.links.href[k][..hn]);
            let mut path = [0u8; MAX_PATH];
            // A sheet the compiler cannot find it refuses itself.
            let Some(pn) = self.beside(&href[..hn], &mut path) else {
                continue;
            };
            let css = self.front.css_room();
            let len = match read_file(&mut self.rd, sys, &path[..pn], css, &mut self.chunk) {
                Some(Some(len)) => len,
                Some(None) => continue,
                None => {
                    self.lk = k;
                    return K_PENDING;
                }
            };
            if let Some((at, msg)) = doctypes::sheet_case(&self.front.css_room()[..len]) {
                let css = &self.front.css_room()[..at];
                let line = 1 + css.iter().filter(|&&c| c == b'\n').count() as u32;
                let col = 1 + css.iter().rev().take_while(|&&c| c != b'\n').count() as u32;
                doctypes::refuse(&mut self.c, &path[..pn], line, col, msg, &[]);
                self.stage = S_START;
                return front_page::FAIL;
            }
        }
        self.stage = S_START;
        front_page::PAGE
    }

    /// An HTML document, `text_len` bytes in `html` (`in_place`) or `raw`,
    /// read as the HTML input stream does (`html_input.rs`) in `raw`, with
    /// the room the compiler gives it (its memory, less the document's
    /// name): its text, or its refusal in the compiler's form.
    fn read_html(&mut self, text_len: usize, in_place: bool) -> u8 {
        self.read_html_in(text_len, in_place, None)
    }

    /// [`Self::read_html`], in encoding `enc` when its transport names one.
    fn read_html_in(&mut self, text_len: usize, in_place: bool, enc: Option<u8>) -> u8 {
        if in_place {
            self.raw[..text_len].copy_from_slice(&self.html[..text_len]);
        }
        let n = self.input_len;
        let buf = &mut self.raw[..front_page::SRC_MAX - n];
        let (found, read) = match enc {
            Some(e) => html_input::read_in(buf, text_len, e),
            None => html_input::read(buf, text_len),
        };
        self.found = found;
        match read {
            Ok(len) => {
                self.text_len = len;
                front_page::TEXT
            }
            Err(r) => {
                // Where, as the compiler places it: lines and bytes.
                let at = r.at().min(text_len);
                let text = &self.raw[..at];
                let line = 1 + text.iter().filter(|&&c| c == b'\n').count() as u32;
                let col = 1 + text.iter().rev().take_while(|&&c| c != b'\n').count() as u32;
                let name = &self.input[n.saturating_sub(front_page::NAME_SHOWN)..n];
                let c = &mut self.c;
                let mut w = svgdoc::Writer {
                    buf: &mut c.diag,
                    len: &mut c.diag_len,
                };
                w.put(name);
                w.put(b":");
                w.num(line);
                w.put(b":");
                w.num(col);
                w.put(b": error: ");
                r.message(|b| w.put(b));
                c.errors += 1;
                c.bounded = r.bounded();
                front_page::FAIL
            }
        }
    }

    /// A document read by URL, `text_len` bytes in `raw`: HTML
    /// when it is served as `text/html`, read in the `charset` its
    /// `Content-Type` names; refused otherwise. The URL its redirects
    /// ended at becomes its name, and goes to the compiler first.
    fn read_net(&mut self, text_len: usize) -> u8 {
        let html = self
            .rd
            .net_type()
            .is_some_and(|t| t.eq_ignore_ascii_case(b"text/html"));
        if !html {
            let mut t = [0u8; 64];
            let ty = self.rd.net_type().unwrap_or(&[]);
            let tn = ty.len().min(t.len());
            t[..tn].copy_from_slice(&ty[..tn]);
            return self.refuse_start(
                b"a document fetched over http(s) is compiled when it is served as `text/html`; this one is ",
                &t[..tn],
            );
        }
        let url = self.rd.net_url();
        let u = url.len();
        self.base_len = 0;
        if u > 0 && u <= MAX_PATH && url != &self.input[..self.input_len] {
            self.input[..u].copy_from_slice(url);
            self.input_len = u;
            self.base_len = u;
        }
        self.base_sent = 0;
        let enc = self.rd.net_charset().and_then(encoding::label);
        self.read_html_in(text_len, false, enc)
    }

    /// The document named by an http(s) URL was not read: why, at its
    /// start.
    fn net_failed(&mut self) -> u8 {
        use ex::outcome;
        use fetch::Why;
        let why: &[u8] = match self.rd.why {
            Why::None => b"the document is larger than Prism reads: its name and text fill the compiler's 256 KiB source memory",
            Why::Unwired => b"a document named by an http(s) URL is fetched through the loader, which this graph does not wire to the document front end (`fetch_out`, `fetch_in`)",
            Why::Outcome(outcome::DENIED) => b"the loader's grant does not reach this URL (its `origins`, as `--allow` narrows them)",
            Why::Outcome(outcome::REFUSED) => b"the loader refuses this URL: a scheme this graph does not fetch, or what only a user agent does exactly (cookies, credentials)",
            Why::Outcome(outcome::TOO_LARGE) => b"the document is larger than the loader serves (`max_bytes`)",
            Why::Relay => b"the document could not be fetched: nothing answers on the relay route its loader asks through (`relay`; examples/site/url.yaml runs examples/site/relay.yaml beside it)",
            _ => b"the document could not be fetched: nothing there, or a network error (and, in a browser loader with no `relay`, a page on another origin that does not allow it: CORS)",
        };
        self.refuse_start(why, &[])
    }

    /// A refusal at the document's start, `input:1:1`.
    fn refuse_start(&mut self, msg: &[u8], detail: &[u8]) -> u8 {
        let n = self.input_len;
        doctypes::refuse(&mut self.c, &self.input[..n], 1, 1, msg, detail);
        front_page::FAIL
    }

    /// Send the URL a document read by URL came from, ahead of its
    /// verdict, once; true once it is away (or there is none).
    fn send_base(&mut self, sys: &SyscallTable) -> bool {
        if self.base_len == 0 || !matches!(self.kind, front_page::TEXT) {
            return true;
        }
        let mut hdr = [0u8; front_page::HDR];
        front_page::Head {
            kind: front_page::BASE,
            id: self.judge_id,
            body_len: self.base_len,
            ..Default::default()
        }
        .write(&mut hdr);
        let out = self.front_out;
        let url = &self.input[..self.base_len];
        messages::send(&mut self.base_sent, [&hdr, url, &[]], |p| {
            let w = unsafe { (sys.channel_write)(out, p.as_ptr(), p.len().min(WRITE_CHUNK)) };
            w as isize
        })
    }

    /// Send what of the verdict the channel takes; true once it is all
    /// away.
    fn send_verdict(&mut self, sys: &SyscallTable) -> bool {
        use front_page::HDR;
        if self.sent < self.total && !(self.send_messages(sys) && self.send_base(sys)) {
            return false;
        }
        while self.sent < self.total {
            let body: &[u8] = match self.kind {
                front_page::PAGE => self.front.page(),
                front_page::TEXT => &self.raw[..self.text_len],
                _ => &self.c.diag[..self.c.diag_len],
            };
            let h = front_page::Head::read(&self.head);
            let names = &self.names[..h.names_len];
            let map = &self.map[..h.map_len];
            let at = self.sent;
            let tn = HDR + body.len() + names.len() + map.len();
            let part: &[u8] = if at < HDR {
                &self.head[at..]
            } else if at < HDR + body.len() {
                &body[at - HDR..]
            } else if at < HDR + body.len() + names.len() {
                &names[at - HDR - body.len()..]
            } else if at < tn {
                &map[at - HDR - body.len() - names.len()..]
            } else {
                &self.refs.buf[at - tn..self.refs.len]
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

    /// Send the compiler's message catalog, once; true once it is away.
    fn send_messages(&mut self, sys: &SyscallTable) -> bool {
        let mut hdr = [0u8; front_page::HDR];
        let catalog = [&messages_data::INDEX[..], messages_data::TEXTS];
        front_page::Head {
            kind: front_page::MSGS,
            body_len: catalog[0].len() + catalog[1].len(),
            ..Default::default()
        }
        .write(&mut hdr);
        let out = self.front_out;
        messages::send(&mut self.msgs_sent, [&hdr, catalog[0], catalog[1]], |p| {
            let w = unsafe { (sys.channel_write)(out, p.as_ptr(), p.len().min(WRITE_CHUNK)) };
            w as isize
        })
    }

    /// Read the file at `path` as the document's text, as the compiler
    /// opens one (`document.open`): its name becomes `input`, and the
    /// restyle and any text in place of the file are dropped. False when
    /// the compiler refuses it (it cannot be read, or is larger than it
    /// holds).
    fn open(&mut self, path: &[u8]) {
        let n = path.len();
        self.input[..n].copy_from_slice(path);
        self.input_len = n;
        self.style_len = 0;
        self.html_len = 0;
        self.stage = S_OPEN;
    }

    /// Read on the file `open` names into `html`: whether it was read
    /// (`None` while its bytes are on their way).
    fn read_open(&mut self, sys: &SyscallTable) -> Option<bool> {
        let n = self.input_len;
        let mut len = match read_file(
            &mut self.rd,
            sys,
            &self.input[..n],
            &mut self.html,
            &mut self.chunk,
        )? {
            Some(len) => len,
            None => return Some(false),
        };
        if len == 0 {
            // An empty file is a document: one space, as the compiler.
            self.html[0] = b' ';
            len = 1;
        }
        self.html_len = len;
        Some(true)
    }

    /// A request collected whole: change the copy of the document as the
    /// compiler changes its own, and judge what it then compiles.
    fn take_call(&mut self, sys: &SyscallTable) {
        let Some(r) = self.reqs.request(0) else {
            return;
        };
        let (id, target, body) = (r.id.0, r.target, r.body);
        let n = body.len();
        let opens = *target == *front_end::OPEN && n > 0;
        let compiles = if *target == *front_end::HTML {
            self.html[..n].copy_from_slice(body);
            self.html_len = n;
            true
        } else if *target == *front_end::STYLE {
            if n <= MAX_STYLE {
                self.style[..n].copy_from_slice(body);
                self.style_len = n;
            }
            n <= MAX_STYLE
        } else if *target == *front_end::OPEN {
            if n == 0 {
                self.input_len > 0
            } else if n > MAX_PATH {
                false
            } else {
                let mut path = [0u8; MAX_PATH];
                path[..n].copy_from_slice(body);
                self.open(&path[..n]);
                true
            }
        } else {
            false
        };
        self.reqs.release(0);
        if compiles {
            self.stage = if opens { S_OPEN } else { S_START };
            self.judging = false;
            self.judge(sys, id);
        }
    }

    /// Relay what `request_in` has, a few records a step, and take a
    /// request once whole and the last verdict is away. `Err` with the
    /// answer when a record can never be placed.
    fn relay(&mut self, sys: &SyscallTable) -> Result<(), i32> {
        for _ in 0..STEP_RECORDS {
            if self.sent < self.total || self.outbox.holding() || self.judging {
                return Ok(());
            }
            if self.reqs.request(0).is_some() {
                self.take_call(sys);
                if !self.judging {
                    // Its verdict is sent in the next step.
                    unsafe { dev_wake_self(sys) };
                    return Ok(());
                }
                continue;
            }
            let p = unsafe { (sys.channel_poll)(self.req_in, abi::poll::IN) };
            if p <= 0 || (p as u32 & abi::poll::IN) == 0 {
                return Ok(());
            }
            let n =
                unsafe { (sys.channel_read)(self.req_in, self.rin.as_mut_ptr(), ex::RECORD_MAX) };
            if n <= 0 {
                return Ok(());
            }
            let n = n as usize;
            self.fwd[..n].copy_from_slice(&self.rin[..n]);
            unsafe { self.outbox.send(sys, self.req_out, &self.fwd, n) }?;
            // The compiler grants and refuses: it answers the requester.
            let _ = self.reqs.accept(&self.rin[..n]);
            let _ = self.reqs.take_grant();
            let _ = self.reqs.take_refusal();
        }
        // The step's records ran out with more to relay: the rest, unread,
        // wake nothing.
        unsafe { dev_wake_self(sys) };
        Ok(())
    }
}

/// The `viewport` param, `<width>x<height>` in CSS px: `[0, 0]` when it is
/// not one (an SVG document then takes its root's own size).
fn viewport(v: &[u8]) -> [u32; 2] {
    let v = trim(v);
    let Some(x) = v.iter().position(|&c| c == b'x' || c == b'X') else {
        return [0, 0];
    };
    let num = |s: &[u8]| -> Option<u32> {
        let s = trim(s);
        if s.is_empty() || s.len() > 6 || !s.iter().all(|c| c.is_ascii_digit()) {
            return None;
        }
        Some(s.iter().fold(0u32, |n, &c| n * 10 + (c - b'0') as u32))
    };
    match (num(&v[..x]), num(&v[x + 1..])) {
        (Some(w), Some(h)) if w > 0 && h > 0 => [w, h],
        _ => [0, 0],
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

/// Read the file at `path` into `buf` (in `chunk`-sized reads) across
/// steps (`rd`): `None` while its bytes are on their way; then its length,
/// or `None` when it cannot be opened or does not fit.
fn read_file(
    rd: &mut fetch::Reader,
    sys: &SyscallTable,
    path: &[u8],
    buf: &mut [u8],
    chunk: &mut [u8; READ_CHUNK],
) -> Option<Option<usize>> {
    let got = rd.read(sys, path, chunk, usize::MAX, |at, b| {
        buf.get_mut(at..at + b.len())
            .map(|d| d.copy_from_slice(b))
            .is_some()
    });
    match got {
        step_read::Got::Pending => None,
        step_read::Got::Done(len) => Some(Some(len)),
        _ => Some(None),
    }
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
    reason = "prism_svgdoc's module_new is the kernel's fixed eight-argument entry point"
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
        s.front_out = out_chan;
        s.req_in = in_chan;
        s.req_out = dev_channel_port(&*s.syscalls, 1, 1);
        // The loader, for a document named by an http(s) URL.
        s.rd.req = dev_channel_port(&*s.syscalls, 1, 2);
        s.rd.resp = dev_channel_port(&*s.syscalls, 0, 1);
        // Zeroed is not empty for the owed grant and refusal: take them.
        let _ = s.reqs.take_grant();
        let _ = s.reqs.take_refusal();
        if !params.is_null() && params_len >= 4 && *params == 0xFE && *params.add(1) == 0x01 {
            params_def::parse_tlv(s, params, params_len);
        } else {
            params_def::set_defaults(s);
        }
        s.phase = if s.req_in >= 0 { PH_IDLE } else { PH_START };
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
    match s.phase {
        PH_START => {
            // The build's one document (its files may take steps, each
            // woken by the file's reader).
            s.judge(sys, [0; 14]);
            if s.judging {
                return StepReturn::Continue;
            }
            s.phase = PH_DONE;
            if s.send_verdict(sys) {
                StepReturn::Done
            } else {
                StepReturn::Continue
            }
        }
        PH_DONE => {
            if s.send_verdict(sys) {
                StepReturn::Done
            } else {
                StepReturn::Continue
            }
        }
        _ => {
            // A record the compiler's port can never carry fails the step.
            match unsafe { s.outbox.flush(sys, s.req_out, &s.fwd) } {
                Ok(true) => {}
                Ok(false) => return StepReturn::Continue,
                Err(rc) => return StepReturn::error(rc),
            }
            if s.judging {
                let id = s.judge_id;
                s.judge(sys, id);
            }
            s.send_verdict(sys);
            match s.relay(sys) {
                Ok(()) => StepReturn::Continue,
                Err(rc) => StepReturn::error(rc),
            }
        }
    }
}

fluxor_rt::wasm_entry!();
