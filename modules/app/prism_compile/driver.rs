//! The compiler's driver: reads a document's files through the FS contract
//! and compiles them (`compile.rs`) into a document image, one step at a
//! time. `prism_compile` runs it on the build host as a build-time stack;
//! `prism_session` has it run beside it to compile a document
//! while it runs, again with an extra author
//! stylesheet to restyle it (`style`), and again with new HTML in place of
//! the file's (`html`), its links still beside `input`.
//!
//! A document is the document front end's (`prism_svgdoc`, in front of
//! the compiler on its `front` input; `front_page.rs`): each compile first
//! takes its verdict on the document. An HTML document comes as its text,
//! decoded to UTF-8 and preprocessed (`html_input.rs`), with the encoding
//! it was read in; an SVG document as the page it is lowered to, whose
//! diagnostics are mapped back to the SVG. Either is the document's file
//! in the steps below. Without the front end, only a sprite (`emit:
//! pictures`) is read.
//!
//! Steps: the HTML; the stylesheets it links; the SVG files its `<img src>`
//! names; the glyph packs the `fonts` param names; the files the
//! `@font-face` rules name (hashed, to find the packs baked from them); the
//! compile. Each step does one file's worth of work.
//!
//! Mounted by a module root that has `abi` (`fluxor_abi`), `document`,
//! `caps` and `shape` beside it: the compiler's sources reach them
//! through this module.

use super::abi::SyscallTable;
use super::step_read::Got;
use fluxor_sdk::crypto::sha256::Sha256;

pub(crate) use super::{abi, caps, document, front_end, media, messages, shape};

#[path = "compile.rs"]
pub mod compile;
// A URL with an http(s) scheme, read through the loader.
#[path = "fetch.rs"]
pub mod fetch;
// What the document front end (`prism_svgdoc`) hands the
// compiler.
#[path = "../../common/front_page.rs"]
pub mod front_page;

use compile::word::as_word;
use compile::C;

pub const MAX_PATH: usize = 240;
/// `fetch.rs`'s exchange ids start with this, and it keeps no answer's
/// URL: a document's own redirects are the front end's (`BASE`).
const FETCH_TAG: &[u8; 4] = b"pcmp";
const URL_KEEP: usize = 0;
const READ_CHUNK: usize = 4096;
pub const MAX_FONTS_PARAM: usize = 1024;
/// The longest `ua_generic` param (sixteen faces by digest, and names).
pub const MAX_UA_PARAM: usize = 1280;
/// The longest extra stylesheet a restyle carries.
pub const MAX_STYLE: usize = 16 * 1024;
/// The longest HTML that takes the file's place (a `document.html` body).
pub const MAX_HTML: usize = 64 * 1024;

const PH_HTML: u8 = 0;
const PH_LINKS: u8 = 1;
const PH_PICS: u8 = 2;
const PH_PACKS: u8 = 3;
const PH_FACES: u8 = 4;
const PH_COMPILE: u8 = 5;
const PH_DONE: u8 = 6;
/// Waiting for the document front end's verdict on the document.
const PH_FRONT: u8 = 7;
/// The picture packs the `pictures` param names.
const PH_PPKS: u8 = 8;
/// The longest `pictures` param.
pub const MAX_PICTURES_PARAM: usize = 255;

/// What a step left.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Progress {
    Working,
    /// Waiting for the document front end's verdict: no work done.
    Waiting,
    /// Compiled: 0 with an image in `c.out`, else the errors in `c.diag`
    /// (2: the input could not be read).
    Done(i32),
}

/// The longest `capacities` param: every figure an image records.
pub const MAX_CAPACITIES_PARAM: usize = 400;

pub struct Driver {
    /// The HTML file, the glyph packs (`fonts`, comma-separated paths),
    /// the device scales the build serves and the session's capability set
    /// (`session`).
    pub input: [u8; MAX_PATH],
    pub input_len: usize,
    pub fonts: [u8; MAX_FONTS_PARAM],
    pub fonts_len: usize,
    pub scales: [u8; 64],
    pub scales_len: usize,
    pub session: [u8; 32],
    pub session_len: usize,
    /// The `capacities` param: the session's figures, where its graph
    /// states them.
    pub capacities: [u8; MAX_CAPACITIES_PARAM],
    pub capacities_len: usize,
    /// What the call in hand says of the session (`front_end::HOLDS`), as
    /// it has them, where it does (`held`).
    pub holds: [u8; front_end::HOLDS_BYTES],
    pub held: bool,
    /// The `ops` param: the draw consumer's operations.
    pub ops: [u8; 256],
    pub ops_len: usize,
    /// The `layer_depth` param plus 1 (0: not given).
    pub layer_depth: u8,
    /// The `paged` param (`pages.rs`).
    pub paged: [u8; 32],
    pub paged_len: usize,
    /// The `ua_generic` param: the user agent's faces for generic families
    /// (`fonts.rs`), set once the packs are in.
    pub ua_generic: [u8; MAX_UA_PARAM],
    pub ua_generic_len: usize,
    /// An author stylesheet after the document's own (a restyle).
    pub style: [u8; MAX_STYLE],
    pub style_len: usize,
    /// HTML in place of `input`'s file (empty: the file).
    pub html: [u8; MAX_HTML],
    pub html_len: usize,
    /// The directory an absolute URL path (`/fonts/ahem.css`) is resolved
    /// under, without its trailing `/` (empty: such a URL is refused). A web server maps `/` to its document root; this is that
    /// mapping, and nothing more: no scheme, host, query or `..` handling
    /// beyond what the file system does. The WPT oracle (`prism_wpt`) sets
    /// it to the WPT checkout, whose tests name `/fonts/` and
    /// `/css/support/` so; it applies to stylesheet links, `<img src>`
    /// and `@font-face` `src` (`fonts.rs`).
    pub root: [u8; MAX_PATH],
    pub root_len: usize,
    /// The `pictures` param: picture packs (comma-separated paths) whose
    /// entries the document's `<use>`s may be drawn as.
    pub pictures: [u8; MAX_PICTURES_PARAM],
    pub pictures_len: usize,
    /// `emit: pictures`: `input` is a sprite, compiled to a picture pack.
    pub emit_pictures: bool,
    /// `placeholders: images`: an `<img src>` naming a raster file is laid
    /// out at its natural size and drawn as an empty box (`placeholder`).
    pub placeholder_images: bool,
    /// `images: decode`: an `<img src>` naming a raster file is laid out
    /// at its natural size and drawn from its pixels, which the session
    /// has an image decoder the graph wires decode while it runs.
    pub decode_images: bool,
    /// The document front end's verdicts (`front`, in[1]; negative: not
    /// wired), and the exchange the compile in hand is for (all zero at
    /// build time).
    pub front_in: i32,
    pub front_id: [u8; 14],
    front: Verdict,
    item: usize,
    phase: u8,
    link: usize,
    /// The encoding the document's sheets fall back to (its own).
    env: u8,
    code: i32,
    chunk: [u8; READ_CHUNK],
    /// The file being read across steps, whose bytes a
    /// `fetch()`-backed provider may not have yet; `waiting` while they
    /// are on their way, so the step is the provider's, not the compile's;
    /// `face` the hash of an `@font-face` file being read. A URL with an
    /// http(s) scheme is the loader's (`fetch.rs`).
    pub rd: fetch::Reader,
    waiting: bool,
    face: Sha256,
    pub c: C,
}

/// Where a read's bytes go (`Reader::read`'s `take`), one type for every
/// read the driver makes: one copy of the read loop serves them all.
enum Sink<'s> {
    /// A new source file of the compiler's, named.
    Src(&'s mut C, &'s [u8]),
    /// `html`, as much as it holds.
    Html(&'s mut [u8; MAX_HTML]),
    /// A room the read's limit keeps it in.
    Room(&'s mut [u8]),
    /// A room the read stops at, `Over`, when it would go past it.
    Fit(&'s mut [u8]),
    /// A digest of the bytes.
    Digest(&'s mut Sha256),
}

impl Sink<'_> {
    /// Take bytes `b`, at `at` in the file; false to stop the read.
    fn take(&mut self, at: usize, b: &[u8]) -> bool {
        match self {
            Sink::Src(c, name) => {
                (at > 0 || c.begin_file(name)) && c.room() >= b.len() && c.push_src(b)
            }
            Sink::Html(html) => {
                let end = (at + b.len()).min(MAX_HTML);
                (*crate::document::fixed::at_mut(&mut html[..], at.min(end)..end))
                    .copy_from_slice(crate::document::fixed::at(b, ..end - at.min(end)));
                true
            }
            Sink::Room(room) => {
                crate::document::fixed::put(room, at, b);
                true
            }
            Sink::Fit(room) => room
                .get_mut(at..at + b.len())
                .map(|d| d.copy_from_slice(b))
                .is_some(),
            Sink::Digest(face) => {
                face.update(b);
                true
            }
        }
    }
}

/// `rd.read` of `path` into `sink`.
fn read(
    rd: &mut fetch::Reader,
    sys: &SyscallTable,
    path: &[u8],
    chunk: &mut [u8],
    limit: usize,
    mut sink: Sink<'_>,
) -> Got {
    rd.read(sys, path, chunk, limit, |at, b| sink.take(at, b))
}

impl Driver {
    /// Start over: every file is read again (they may have changed).
    pub fn start(&mut self) {
        self.c.init();
        self.c.f.root = self.root;
        self.c.f.root_len = self.root_len;
        let input = self.input;
        self.rd.set_base(crate::document::fixed::at(
            &input[..],
            ..self.input_len.min(MAX_PATH),
        ));
        self.front.got = 0;
        self.front.page = false;
        self.phase = if self.front_in >= 0 {
            PH_FRONT
        } else {
            PH_HTML
        };
        self.item = 0;
        self.link = 0;
        self.env = compile::encoding::E_UTF_8;
        self.code = 0;
    }

    /// Set the extra stylesheet a restyle applies (empty: none).
    pub fn set_style(&mut self, css: &[u8]) -> bool {
        if css.len() > MAX_STYLE {
            return false;
        }
        crate::document::fixed::put(&mut self.style, 0, css);
        self.style_len = css.len();
        true
    }

    /// Do one step's work.
    pub fn step(&mut self, sys: &SyscallTable) -> Progress {
        // What a URL read is for (Fetch's destination).
        self.rd.dest = match self.phase {
            PH_LINKS => compile::resource::dest::STYLE,
            PH_FACES => compile::resource::dest::FONT,
            _ => compile::resource::dest::IMAGE,
        };
        // Not under CORS unless the read says so (a font is, `fetch.rs`).
        self.rd.cors = 0;
        match self.phase {
            PH_HTML | PH_LINKS | PH_PICS => self.step_load(sys),
            PH_FRONT => {
                self.step_front(sys);
                if self.phase == PH_FRONT {
                    return Progress::Waiting;
                }
            }
            PH_PACKS => self.step_packs(sys),
            PH_PPKS => self.step_ppks(sys),
            PH_FACES => self.step_faces(sys),
            PH_COMPILE => self.compile(),
            _ => {}
        }
        if core::mem::take(&mut self.waiting) {
            return Progress::Waiting;
        }
        if self.phase == PH_DONE {
            Progress::Done(self.code)
        } else {
            Progress::Working
        }
    }

    fn finish(&mut self, code: i32) {
        self.code = code;
        self.phase = PH_DONE;
    }

    /// Read the file at `path` into the compiler as a new source file
    /// named `name`, across steps: `Pending` while its bytes are on their
    /// way (`waiting`; call again with the same path), `Over` when it does
    /// not fit.
    fn load(&mut self, sys: &SyscallTable, path: &[u8], name: &[u8]) -> Got {
        let Driver { rd, chunk, c, .. } = self;
        let got = read(rd, sys, path, chunk, usize::MAX, Sink::Src(c, name));
        self.waiting = got == Got::Pending;
        if got == Got::Done(0) && !self.c.begin_file(name) {
            return Got::Over;
        }
        got
    }

    /// Read the file `input` names into `html` (`document.open`), across
    /// steps: `Done` with its length, `MAX_HTML + 1` when it is larger.
    pub fn read_html(&mut self, sys: &SyscallTable) -> Got {
        let Driver {
            rd,
            chunk,
            input,
            input_len,
            html,
            ..
        } = self;
        let input = crate::document::fixed::at(&input[..], ..*input_len);
        let got = read(rd, sys, input, chunk, MAX_HTML + 1, Sink::Html(html));
        self.waiting = got == Got::Pending;
        got
    }

    /// The directory part of `input`, with its trailing `/`.
    fn dir_len(&self) -> usize {
        (*crate::document::fixed::at(&self.input[..], ..self.input_len))
            .iter()
            .rposition(|&c| c == b'/')
            .map_or(0, |p| p + 1)
    }

    /// Whether the document is a graph asset's (`${asset:<name>}`).
    fn asset_doc(&self) -> bool {
        (*crate::document::fixed::at(&self.input[..], ..self.input_len)).starts_with(b"asset://")
    }

    /// `dir(input)` + `rel` in `out`; its length, or `None` when it is
    /// empty or too long, or absolute with no `root` to resolve it under.
    ///
    /// `at` is where the reference stands in the compiler's sources: in a
    /// file fetched over http(s) (a stylesheet, a nested document) it is
    /// resolved against that file's URL, as the URL Standard resolves it,
    /// and its request goes for the document it serves.
    fn beside(&mut self, at: u32, rel: &[u8], out: &mut [u8; MAX_PATH]) -> Option<usize> {
        self.rd.set_doc(self.c.doc_base(at));
        let base = self.c.url_base(at);
        if !base.is_empty() && !fetch::is_net(rel) {
            // What the URL parser would rewrite first is not resolved here.
            if rel.iter().any(|&c| c <= b' ' || c >= 0x7F || c == b'\\') {
                return None;
            }
            // The URL parser's own rewrites against the base's scheme, as
            // the loader makes them (`///x` is `//x`, `http:` the base).
            let mut r = [0u8; MAX_PATH];
            r.get_mut(..rel.len())?.copy_from_slice(rel);
            let scheme = compile::resource::split(base).scheme.unwrap_or(&[]);
            let rn = compile::resource::url_preprocess(&mut r, rel.len(), scheme);
            let mut o = compile::resource::Out::new(out);
            compile::resource::resolve(base, crate::document::fixed::at(&r, ..rn), &mut o).ok()?;
            let n = o.len;
            return fetch::is_net(crate::document::fixed::at(&out[..], ..n)).then_some(n);
        }
        if fetch::is_net(rel) && rel.len() <= MAX_PATH {
            // An http(s) URL, as it is: the loader's (`fetch.rs`).
            (*crate::document::fixed::at_mut(&mut out[..], ..rel.len())).copy_from_slice(rel);
            return Some(rel.len());
        }
        if self.asset_doc() {
            // A page read from a graph asset (Fluxor's `asset://<name>`,
            // `asset://<dir>/<path>` under a directory asset): its URLs
            // resolve against it as the URL Standard resolves them, so a
            // file beside it lies in the same directory asset.
            let mut o = compile::resource::Out::new(out);
            compile::resource::resolve(
                crate::document::fixed::at(&self.input, ..self.input_len),
                rel,
                &mut o,
            )
            .ok()?;
            return Some(o.len);
        }
        if rel.first().copied() == Some(b'/') && self.root_len > 0 {
            let r = self.root_len;
            if r + rel.len() > MAX_PATH {
                return None;
            }
            crate::document::fixed::put(out, 0, crate::document::fixed::at(&self.root, ..r));
            (*crate::document::fixed::at_mut(&mut out[..], r..r + rel.len())).copy_from_slice(rel);
            return Some(r + rel.len());
        }
        let d = self.dir_len();
        if rel.is_empty() || rel[0] == b'/' || d + rel.len() > MAX_PATH {
            return None;
        }
        crate::document::fixed::put(out, 0, crate::document::fixed::at(&self.input, ..d));
        (*crate::document::fixed::at_mut(&mut out[..], d..d + rel.len())).copy_from_slice(rel);
        Some(d + rel.len())
    }

    /// What to say of what could not be read: `plain` for a file, the
    /// loader's reason for an http(s) URL (`fetch.rs`).
    fn why(&self, plain: [u8; messages::TOKEN]) -> [u8; messages::TOKEN] {
        use super::abi::contracts::exchange::outcome;
        use fetch::Why;
        match self.rd.why {
            Why::None if self.asset_doc() => *msg!(b"cannot read this from the graph's assets: a page read as an asset reads what it names under its own asset, so the page and its files are one directory asset the graph's `assets:` declares, the page named `${asset:<dir>}/<page>`: "),
            Why::None => plain,
            Why::Unwired => *msg!(b"an http(s) URL is fetched through the loader, which this graph does not wire (`prism render`, `check`, `compile` or `inspect` with `--net`): "),
            Why::Outcome(outcome::DENIED) => *msg!(b"the loader's grant does not reach this URL (its `origins`, as `--allow` narrows them): "),
            Why::Outcome(outcome::REFUSED) => *msg!(b"the loader refuses this URL: what only a user agent does exactly (cookies, credentials, a redirect under CORS from a document fetched over http(s)), or a scheme it does not fetch: "),
            Why::Outcome(outcome::TOO_LARGE) => *msg!(b"this URL's resource is larger than the loader serves (`max_bytes`): "),
            Why::Relay => *msg!(b"nothing answers on the relay route the loader asks through: "),
            _ => *msg!(b"the loader could not fetch this URL (nothing there, or a network error, as the browser's): "),
        }
    }

    /// Whether the last URL was not fetched by the graph's or the grant's
    /// choice (unwired, denied, refused, too large) rather than as the reference browser
    /// fails a fetch.
    fn policy(&self) -> bool {
        use super::abi::contracts::exchange::outcome;
        use fetch::Why;
        matches!(
            self.rd.why,
            Why::Unwired
                | Why::Relay
                | Why::Outcome(outcome::DENIED | outcome::REFUSED | outcome::TOO_LARGE)
        )
    }

    fn step_load(&mut self, sys: &SyscallTable) {
        match self.phase {
            PH_HTML => {
                let input = self.input;
                let n = self.input_len;
                let read = if self.html_len > 0 {
                    // New HTML in the file's place, under its name.
                    let html = crate::document::fixed::at(&self.html, ..self.html_len);
                    self.c.begin_file(crate::document::fixed::at(&input, ..n))
                        && self.c.room() >= html.len()
                        && html.chunks(READ_CHUNK).all(|ch| self.c.push_src(ch))
                } else if n == 0 {
                    false
                } else {
                    match self.load(
                        sys,
                        crate::document::fixed::at(&input, ..n),
                        crate::document::fixed::at(&input, ..n),
                    ) {
                        Got::Pending => return,
                        Got::Over => {
                            // Past the compiler's source memory: refused,
                            // named, not a silent unreadable file.
                            self.refuse_input(b"the document is larger than Prism reads: its name and text fill the compiler's 256 KiB source memory (`compile.rs` `MEM`)");
                            self.finish(super::CODE_ERRORS);
                            return;
                        }
                        got => matches!(got, Got::Done(_)),
                    }
                };
                if !read {
                    self.c.errors += 1;
                    self.finish(super::CODE_UNREADABLE);
                    return;
                }
                // A sprite, read as it is; a document is the front end's
                // (`TEXT` or `PAGE`, `take_verdict`), refused below.
                let file = self.c.last_file();
                if self.emit_pictures {
                    self.c.picture_pack(file);
                    let code = if self.c.errors == 0 {
                        0
                    } else {
                        super::CODE_ERRORS
                    };
                    self.finish(code);
                    return;
                }
                // The front end reads every document it can (HTML decoded,
                // SVG lowered): without it, or past what it holds, none.
                self.refuse_input(b"a document is read through the document front end, `prism_svgdoc`, wired to the compiler's `front`, which decodes HTML and lowers SVG");
                self.finish(super::CODE_ERRORS);
            }
            PH_LINKS => {
                // An `<iframe src>`'s file first: its document may link
                // more (`nested.rs`).
                if let Some(k) = self.c.frame_to_read() {
                    let mut rel = [0u8; MAX_PATH];
                    let rn = self.c.frame_path(k).len().min(MAX_PATH);
                    crate::document::fixed::put(
                        &mut rel,
                        0,
                        crate::document::fixed::at(self.c.frame_path(k), ..rn),
                    );
                    let mut path = [0u8; MAX_PATH];
                    let at = self.c.frame_at(k);
                    let Some(n) =
                        self.beside(at, crate::document::fixed::at(&rel, ..rn), &mut path)
                    else {
                        self.c
                            .frame_error(k, msg!(b"an `<iframe src>` is a relative path: "));
                        return;
                    };
                    // Fetch's destination: `document` for an iframe's
                    // (the loader's `Accept`), `object` for the others'.
                    self.rd.dest = if self.c.frame_object(k) {
                        compile::resource::dest::OBJECT
                    } else {
                        compile::resource::dest::DOCUMENT
                    };
                    let got = self.load(
                        sys,
                        crate::document::fixed::at(&path, ..n),
                        crate::document::fixed::at(&path, ..n),
                    );
                    match self.rd.net_type() {
                        // Shown as the reference browser shows what is not HTML (text,
                        // an image, a download): not by Prism.
                        Some(t) if got != Got::Pending && !t.eq_ignore_ascii_case(b"text/html") => self
                            .c
                            .frame_error(k, msg!(b"a nested document fetched over http(s) that is not served as `text/html` is not shown by Prism: ")),
                        _ => match got {
                            Got::Pending => {}
                            Got::Done(_) => {
                                let net = self.rd.net_type().map(|_| self.rd.net_charset().unwrap_or(b""));
                                let mut cs = [0u8; 32];
                                let net = net.map(|v| {
                                    let n = v.len().min(cs.len());
                                    crate::document::fixed::put(&mut cs, 0, crate::document::fixed::at(v, ..n));
                                    crate::document::fixed::at(&cs, ..n)
                                });
                                self.c.frame_loaded(k, net)
                            }
                            _ => {
                                let why = self.why(*msg!(b"cannot read the iframe's document "));
                                self.c.frame_error(k, &why)
                            }
                        },
                    }
                    return;
                }
                if self.link >= self.c.nlinks {
                    // The restyle's sheet comes after the document's own;
                    // then what it imports (`item` 1: it is read).
                    if self.style_len > 0 && self.item == 0 && self.c.begin_file(b"(restyle)") {
                        self.item = 1;
                        let style = crate::document::fixed::at(&self.style, ..self.style_len);
                        if self.c.room() >= style.len() {
                            let mut ok = true;
                            for chunk in style.chunks(READ_CHUNK) {
                                ok &= self.c.push_src(chunk);
                            }
                            if ok {
                                let sheet = self.c.last_file();
                                self.c.add_sheet(sheet);
                            }
                        }
                        return;
                    }
                    self.phase = PH_PICS;
                    self.item = 0;
                    self.c.bg_urls();
                    self.c.css_svgs();
                    return;
                }
                let i = self.link;
                self.link += 1;
                let mut href = [0u8; MAX_PATH];
                let hn = self.c.link_href(i).len().min(MAX_PATH);
                crate::document::fixed::put(
                    &mut href,
                    0,
                    crate::document::fixed::at(self.c.link_href(i), ..hn),
                );
                let mut path = [0u8; MAX_PATH];
                let at = self.c.link_at(i);
                let Some(n) = self.beside(at, crate::document::fixed::at(&href, ..hn), &mut path)
                else {
                    self.c
                        .link_error(i, msg!(b"a stylesheet is a relative path: "));
                    return;
                };
                self.rd.cors = self.c.cors_at(at);
                let got = self.load(
                    sys,
                    crate::document::fixed::at(&path, ..n),
                    crate::document::fixed::at(&path, ..n),
                );
                if got == Got::Pending {
                    self.link = i;
                    return;
                }
                let css = self
                    .rd
                    .net_type()
                    .is_none_or(|t| t.eq_ignore_ascii_case(b"text/css"));
                if matches!(got, Got::Done(_)) && !css {
                    // Not CSS: a standards-mode document ignores it.
                    self.c.link_error(i, msg!(b"a stylesheet fetched over http(s) that is not served as `text/css` is ignored by the browser; Prism refuses it: "));
                } else if matches!(got, Got::Done(_)) {
                    if self.c.decode_sheet(i, self.env) {
                        let sheet = self.c.last_file();
                        self.c.add_link_sheet(i, sheet);
                    }
                } else {
                    let why = self.why(*msg!(b"cannot read the stylesheet "));
                    self.c.link_error(i, &why);
                }
            }
            PH_PICS => {
                // The next picture read from a file.
                while self.item < self.c.npics && !self.c.pics[self.item].file {
                    self.item += 1;
                }
                if self.item >= self.c.npics {
                    // Then each background image's header (`bg.rs`).
                    let b = self.item - self.c.npics;
                    if b < self.c.nbgs {
                        self.item += 1;
                        self.bg_header(sys, b);
                        return;
                    }
                    self.phase = PH_PPKS;
                    self.item = 0;
                    return;
                }
                let k = self.item;
                self.item += 1;
                if self.c.pics[k].css {
                    // An SVG file a stylesheet names (`mask.rs`).
                    let mut href = [0u8; MAX_PATH];
                    let hn = self.c.pic_path(k).len().min(MAX_PATH);
                    crate::document::fixed::put(
                        &mut href,
                        0,
                        crate::document::fixed::at(self.c.pic_path(k), ..hn),
                    );
                    let mut path = [0u8; MAX_PATH];
                    let at = self.c.pic_at(k);
                    let n = self.beside(at, crate::document::fixed::at(&href, ..hn), &mut path);
                    // Over http(s) from another origin than its document's
                    // (a `file:` document's is any), the reference browser reads no
                    // `<clipPath>` or `<mask>` in it (an external resource
                    // is same-origin only): it is a mask's image, fetched
                    // under CORS (`Pic::cross`).
                    self.rd.cors = 1;
                    match n.map(|n| {
                        self.load(
                            sys,
                            crate::document::fixed::at(&path, ..n),
                            crate::document::fixed::at(&path, ..n),
                        )
                    }) {
                        Some(Got::Pending) => self.item = k,
                        Some(Got::Done(_)) => {
                            self.c.pic_loaded(k);
                            self.c.pics[k].cross = self.rd.cross;
                        }
                        Some(Got::Failed) if self.policy() => {
                            let why = self.why(*msg!(b"cannot read the picture "));
                            self.c.css_svg_refused(k, &why);
                        }
                        _ => self.c.css_svg_missing(k),
                    }
                    return;
                }
                if self.data_raster(k) {
                    return;
                }
                match self.data_pic(k) {
                    Some(true) => {
                        self.c.pic_loaded(k);
                        return;
                    }
                    Some(false) => {
                        self.c.pic_error(
                            k,
                            msg!(b"an SVG `data:` URL is its file, whole (a `#` would cut it short): "),
                        );
                        return;
                    }
                    None => {}
                }
                let mut href = [0u8; MAX_PATH];
                let hn = self.c.pic_path(k).len().min(MAX_PATH);
                crate::document::fixed::put(
                    &mut href,
                    0,
                    crate::document::fixed::at(self.c.pic_path(k), ..hn),
                );
                let mut path = [0u8; MAX_PATH];
                let at = self.c.pic_at(k);
                let Some(n) = self.beside(at, crate::document::fixed::at(&href, ..hn), &mut path)
                else {
                    self.c
                        .pic_error(k, msg!(b"an `<img src>` is a relative path: "));
                    return;
                };
                // `crossorigin`: under CORS (`fetch.rs`), failing as a
                // network error does (a broken image).
                self.rd.cors = self.c.cors_at(at);
                let svg = hn > 4
                    && (*crate::document::fixed::at(&href[..], hn - 4..hn))
                        .eq_ignore_ascii_case(b".svg");
                let ext = |e: &[u8]| {
                    hn > e.len()
                        && (*crate::document::fixed::at(&href[..], hn - e.len()..hn))
                            .eq_ignore_ascii_case(e)
                };
                let raster =
                    ext(b".png") || ext(b".jpg") || ext(b".jpeg") || ext(b".gif") || ext(b".webp");
                if raster && !self.placeholder_images && !self.decode_images {
                    self.c.pic_error(
                        k,
                        msg!(b"a raster image (PNG, JPEG, GIF, WebP) is drawn from a decoder the graph wires (the `images: decode` build param), or laid out as an empty box (`placeholders: images`); neither is set: "),
                    );
                    return;
                }
                if raster {
                    if self.placeholder(sys, k, crate::document::fixed::at(&path, ..n)) {
                        self.item = k;
                    }
                    return;
                }
                if !svg {
                    self.c.pic_error(
                        k,
                        msg!(b"an `<img src>` that is not an SVG file is not drawn (application images use `data-image`): "),
                    );
                    return;
                }
                let got = self.load(
                    sys,
                    crate::document::fixed::at(&path, ..n),
                    crate::document::fixed::at(&path, ..n),
                );
                match self.rd.net_type() {
                    // An image fetched over http(s) is SVG by its type
                    // alone (SVG is never sniffed): another is no SVG
                    // image, which the reference browser shows broken.
                    Some(t) if got != Got::Pending && !t.eq_ignore_ascii_case(b"image/svg+xml") => {
                        if t.len() > 6 && t[..6].eq_ignore_ascii_case(b"image/") {
                            self.c.pic_error(k, msg!(b"an `.svg` URL served as a raster image is not drawn by Prism yet: "));
                        } else {
                            self.broken(k, crate::document::fixed::at(&path, ..n));
                        }
                    }
                    _ => match got {
                        Got::Pending => self.item = k,
                        Got::Done(_) => self.c.pic_loaded(k),
                        // Not fetched as the reference browser would not leave it: the
                        // graph's or the grant's doing, refused.
                        Got::Failed if self.policy() => {
                            let why = self.why(*msg!(b"cannot read the picture "));
                            self.c.pic_error(k, &why);
                        }
                        Got::Failed => self.broken(k, crate::document::fixed::at(&path, ..n)),
                        _ => self.c.pic_error(k, msg!(b"cannot read the picture ")),
                    },
                }
            }
            _ => {}
        }
    }

    /// Picture `k`'s raster file at `path`: its natural size read from its
    /// header (`raster_size`) becomes an empty SVG of that size, which the
    /// compiler sizes as any `<img src>` (a natural size and ratio). With
    /// `placeholders: images` it draws nothing, and a warning says so;
    /// with `images: decode` it is a raster image (`Pic::raster`), drawn
    /// from the pixels a decoder answers the session with.
    ///
    /// True while its bytes are on their way (call again next step).
    fn placeholder(&mut self, sys: &SyscallTable, k: usize, path: &[u8]) -> bool {
        let Driver { rd, chunk, c, .. } = self;
        let room = c.scratch();
        let take = room.len().min(4 << 20);
        let got = read(rd, sys, path, chunk, take, Sink::Room(room));
        match got {
            Got::Pending => {
                self.waiting = true;
                return true;
            }
            Got::Done(len) => self.raster_pic(k, len, path),
            Got::Failed => self.broken(k, path),
            _ => self.c.pic_error(k, msg!(b"cannot read the image ")),
        }
        false
    }

    /// Background image `b`'s natural size, from its file's header or its
    /// `data:` URL's (`bg.rs`); with no decoder the graph wires, refused
    /// (or, under `placeholders: images`, drawn as nothing).
    fn bg_header(&mut self, sys: &SyscallTable, b: usize) {
        let mut href = [0u8; MAX_PATH];
        let hn = self.c.bg_url(b).len().min(MAX_PATH);
        crate::document::fixed::put(
            &mut href,
            0,
            crate::document::fixed::at(self.c.bg_url(b), ..hn),
        );
        if !self.decode_images {
            if self.placeholder_images {
                self.c.bg_read(
                    b,
                    None,
                    msg!(b"a background image awaits raster decoding (`images: decode`): it is drawn as nothing: "),
                );
            } else {
                self.c.bg_refuse(
                    b,
                    msg!(b"a raster background image is drawn from a decoder the graph wires (the `images: decode` build param): "),
                );
            }
            return;
        }
        let bad: &[u8] = msg!(
            b"this background image cannot be read or is no image: the browser draws nothing for it: "
        );
        if hn > 5 && href[..5].eq_ignore_ascii_case(b"data:") {
            if hn > DATA_IMAGE_MAX {
                self.c.bg_refuse(
                    b,
                    msg!(b"a raster `data:` URL is at most 7,680 bytes in Prism: "),
                );
                return;
            }
            let Some(comma) = (*crate::document::fixed::at(&href[..], ..hn))
                .iter()
                .position(|&c| c == b',')
            else {
                self.c.bg_read(b, None, bad);
                return;
            };
            let b64 = (*crate::document::fixed::at(&href[..], 5..comma))
                .split(|&c| c == b';')
                .any(|t| trim(t).eq_ignore_ascii_case(b"base64"));
            let n = data_decode(
                crate::document::fixed::at(&href, comma + 1..hn),
                b64,
                self.c.scratch(),
            );
            self.bg_size(b, n, bad);
            return;
        }
        let mut path = [0u8; MAX_PATH];
        let at = self.c.bg_at(b);
        // The file without its fragment (an SVG view, which is refused as
        // markup in `bg_size`).
        let hn = (*crate::document::fixed::at(&href[..], ..hn))
            .iter()
            .position(|&c| c == b'#')
            .unwrap_or(hn);
        let Some(n) = self.beside(at, crate::document::fixed::at(&href, ..hn), &mut path) else {
            self.c.bg_read(b, None, bad);
            return;
        };
        let Driver { rd, chunk, c, .. } = self;
        let room = c.scratch();
        let take = room.len().min(4 << 20);
        let got = read(
            rd,
            sys,
            crate::document::fixed::at(&path, ..n),
            chunk,
            take,
            Sink::Room(room),
        );
        match got {
            Got::Pending => {
                self.waiting = true;
                self.item -= 1;
            }
            Got::Done(len) => self.bg_size(b, len, bad),
            _ => self.c.bg_read(b, None, bad),
        }
    }

    /// Background image `b`'s natural size from its first `n` bytes in
    /// scratch. Markup (an SVG document, which the reference browser draws) is refused,
    /// not drawn as nothing as a file that is no image is.
    fn bg_size(&mut self, b: usize, n: usize, bad: &[u8]) {
        let bytes = &self.c.scratch()[..n];
        let size = raster_size(bytes).ok();
        let markup = bytes
            .iter()
            .find(|&&c| !matches!(c, b' ' | b'\t' | b'\n' | b'\r' | 0xEF | 0xBB | 0xBF))
            .is_some_and(|&c| c == b'<');
        if size.is_none() && markup {
            self.c.bg_refuse(
                b,
                msg!(b"an SVG background image is not drawn by Prism yet: "),
            );
        } else {
            self.c.bg_read(b, size, bad);
        }
    }

    /// Picture `k`, an `<img src>` that cannot be read or holds no image
    /// (HTML's broken state), named `name`: an empty SVG of
    /// The reference browser's broken-image size, 24 x 24, which the compiler makes its
    /// alt text or its broken-image box (`pic_broken`).
    fn broken(&mut self, k: usize, name: &[u8]) {
        if self.c.pics[k].sprite {
            self.c.pic_error(k, msg!(b"cannot read the picture "));
        } else if self.stub(k, 24_000, 24_000, name) {
            self.c.pic_broken(k);
        }
    }

    /// Picture `k` as an empty SVG of `w` x `h` pixels (thousandths),
    /// read as a file named `name`; false (refused) when it does not fit.
    fn stub(&mut self, k: usize, w: u32, h: u32, name: &[u8]) -> bool {
        let mut svg = [0u8; 112];
        let mut n = 0;
        let mut num = [0u8; 10];
        put(
            &mut svg,
            &mut n,
            b"<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"",
        );
        for (i, v) in [w, h].into_iter().enumerate() {
            if i == 1 {
                put(&mut svg, &mut n, b"\" height=\"");
            }
            put(&mut svg, &mut n, decimal(v / 1000, &mut num));
            if v % 1000 != 0 {
                put(&mut svg, &mut n, b".");
                put(&mut svg, &mut n, &decimal(1000 + v % 1000, &mut num)[1..]);
            }
        }
        put(&mut svg, &mut n, b"\"/>");
        if self.c.begin_file(name) && self.c.push_src(crate::document::fixed::at(&svg, ..n)) {
            self.c.pic_loaded(k);
            return true;
        }
        self.c.pic_error(k, msg!(b"cannot read the image "));
        false
    }

    /// Picture `k`, a raster image whose bytes (or their start) are the
    /// first `len` of the scratch, named `name` in diagnostics: laid out
    /// at its natural size (`placeholder`).
    fn raster_pic(&mut self, k: usize, len: usize, name: &[u8]) {
        let path = name;
        let (w, h) = match raster_size(&self.c.scratch()[..len]) {
            Ok(s) => s,
            // A JPEG's resolution is Prism's limit; anything else is no
            // image, which the reference browser shows broken.
            Err(why) if why.starts_with(b"its EXIF") => {
                self.c.pic_error(k, why);
                return;
            }
            Err(_) => {
                self.broken(k, path);
                return;
            }
        };
        if self.decode_images && animated(&self.c.scratch()[..len]) {
            // A decoder answers one still (Spectra's `codec` its last
            // frame), where the reference browser shows the frame the document
            // timeline is at.
            self.c.pic_error(k, msg!(b"an animated image (a GIF, PNG or WebP of more than one frame) is not run on the document timeline by Prism yet: "));
            return;
        }
        // At the density `srcset` chose it at, its pixels over it.
        let (num, den) = match self.c.pics[k].dens {
            (0, _) | (_, 0) => (1, 1),
            d => d,
        };
        let at = |v: u32| {
            (v as u64 * 1000 * den as u64)
                .checked_div(num as u64)
                .unwrap_or(0) as u32
        };
        if self.stub(k, at(w), at(h), path) {
            if self.decode_images {
                // Its pixels are decoded while the session runs.
                self.c.pics[k].raster = true;
                return;
            }
            self.c.pic_warning(k, msg!(b"this image's pixels await raster decoding in Prism: it is laid out at its natural size and drawn as an empty box: "));
        }
    }

    /// Picture `k`'s `<img src>` as a raster `data:` URL (Fetch §4.5):
    /// its bytes decoded (percent-escapes, then base64) into the
    /// scratch for its header's size, and its pixels, like a file's,
    /// decoded while the session runs: the session asks the loader for the
    /// URL, which decodes it again (no grant is needed). False: not a
    /// `data:` URL, or an SVG one (`data_pic`).
    fn data_raster(&mut self, k: usize) -> bool {
        let p = self.c.pics[k].path;
        let (a, b) = (p.s as usize, (p.s + p.n) as usize);
        let url = crate::document::fixed::at(&self.c.mem, a..b);
        if url.len() < 5 || !url[..5].eq_ignore_ascii_case(b"data:") {
            return false;
        }
        let Some(comma) = url.iter().position(|&c| c == b',') else {
            return false;
        };
        let mut meta = (*crate::document::fixed::at(url, 5..comma))
            .split(|&c| c == b';')
            .map(trim);
        if meta
            .next()
            .is_some_and(|t| t.eq_ignore_ascii_case(b"image/svg+xml"))
        {
            return false;
        }
        let b64 = meta.any(|t| t.eq_ignore_ascii_case(b"base64"));
        if !self.placeholder_images && !self.decode_images {
            self.c.pic_error(
                k,
                msg!(b"a raster image (PNG, JPEG, GIF, WebP) is drawn from a decoder the graph wires (the `images: decode` build param), or laid out as an empty box (`placeholders: images`); neither is set: "),
            );
            return true;
        }
        if url.len() > DATA_IMAGE_MAX {
            self.c.pic_error(
                k,
                msg!(b"a raster `data:` URL is at most 7,680 bytes in Prism (the loader's request carries it whole): "),
            );
            return true;
        }
        let ml = self.c.ml;
        // Checked: a split that cannot panic (a panic's message is a
        // pointer table, which a module cannot hold).
        let Some((head, room)) = self.c.mem.split_at_mut_checked(ml) else {
            return true;
        };
        let n = data_decode(
            crate::document::fixed::at(head, a + comma + 1..b),
            b64,
            room,
        );
        self.raster_pic(k, n, b"(data: URL)");
        true
    }

    /// Picture `k`'s `<img src>` as a `data:` URL (Fetch §4.5): an
    /// `image/svg+xml` one is its SVG file, decoded (percent-escapes, then
    /// base64) into the compiler as a source file. `None`: not an SVG
    /// `data:` URL; `Some(false)`: a `#` (which cuts the content short in
    /// a browser: a broken image), or no room.
    fn data_pic(&mut self, k: usize) -> Option<bool> {
        let p = self.c.pics[k].path;
        let (a, b) = (p.s as usize, (p.s + p.n) as usize);
        let url = crate::document::fixed::at(&self.c.mem, a..b);
        if url.len() < 5 || !url[..5].eq_ignore_ascii_case(b"data:") {
            return None;
        }
        let Some(comma) = url.iter().position(|&c| c == b',') else {
            return Some(false);
        };
        let mut meta = (*crate::document::fixed::at(url, 5..comma))
            .split(|&c| c == b';')
            .map(trim);
        if !meta.next()?.eq_ignore_ascii_case(b"image/svg+xml") {
            // A raster image: refused below as any other.
            return None;
        }
        let b64 = meta.any(|t| t.eq_ignore_ascii_case(b"base64"));
        if self.c.mem.get(b).copied() == Some(b'#') || !self.c.begin_file(b"(data: URL)") {
            return Some(false);
        }
        let (mut n, mut acc, mut bits) = (0usize, 0u32, 0u32);
        let mut i = a + comma + 1;
        let hex = |c: u8| (c as char).to_digit(16);
        while i < b {
            let mut c = self.c.mem[i];
            i += 1;
            if c == b'%' && i + 1 < b {
                if let (Some(h), Some(l)) = (hex(self.c.mem[i]), hex(self.c.mem[i + 1])) {
                    c = (h << 4 | l) as u8;
                    i += 2;
                }
            }
            if b64 {
                // Padding and white space carry no bits.
                let v = match c {
                    b'A'..=b'Z' => c - b'A',
                    b'a'..=b'z' => c - b'a' + 26,
                    b'0'..=b'9' => c - b'0' + 52,
                    b'+' => 62,
                    b'/' => 63,
                    _ => continue,
                };
                acc = (acc << 6 | v as u32) & 0xFFFF;
                bits += 6;
                if bits < 8 {
                    continue;
                }
                bits -= 8;
                c = (acc >> bits) as u8;
            }
            (*crate::document::fixed::at_mut(&mut self.chunk[..], n)) = c;
            n += 1;
            if n == READ_CHUNK {
                if !self.c.push_src(&self.chunk) {
                    return Some(false);
                }
                n = 0;
            }
        }
        Some(
            self.c
                .push_src(crate::document::fixed::at(&self.chunk, ..n)),
        )
    }

    /// Take the document front end's verdict on the document, as it
    /// comes: verdicts for other exchanges (calls answered without a
    /// compile) are passed by. HTML: its text, decoded. Refused: its
    /// diagnostics. Lowered: its page in place of the HTML, its sources
    /// and map kept to map the diagnostics back. Passed: the file read
    /// here (a sprite).
    fn step_front(&mut self, sys: &SyscallTable) {
        loop {
            let f = &self.front;
            let need = if f.got < front_page::HDR {
                front_page::HDR - f.got
            } else {
                front_page::HDR + f.head.rest() - f.got
            };
            if need == 0 {
                self.front.got = 0;
                if self.take_verdict() {
                    return;
                }
                continue;
            }
            let p = unsafe { (sys.channel_poll)(self.front_in, super::abi::poll::IN) };
            if p <= 0 || (p as u32 & super::abi::poll::IN) == 0 {
                return;
            }
            let r = unsafe {
                (sys.channel_read)(self.front_in, self.chunk.as_mut_ptr(), need.min(READ_CHUNK))
            };
            if r <= 0 {
                return;
            }
            let chunk = self.chunk;
            self.front_bytes(crate::document::fixed::at(&chunk, ..r as usize));
        }
    }

    /// Bytes of the verdict being taken, where it has reached.
    fn front_bytes(&mut self, mut b: &[u8]) {
        use front_page::HDR;
        while !b.is_empty() {
            let f = &mut self.front;
            if f.got < HDR {
                let k = (HDR - f.got).min(b.len());
                crate::document::fixed::put(&mut f.hdr, f.got, crate::document::fixed::at(b, ..k));
                f.got += k;
                b = crate::document::fixed::at(b, k..);
                if f.got == HDR {
                    f.head = front_page::Head::read(&f.hdr);
                    // The message catalog is every compile's (`messages.rs`).
                    f.mine = f.head.id == self.front_id || f.head.kind == front_page::MSGS;
                    if f.mine && matches!(f.head.kind, front_page::PAGE | front_page::TEXT) {
                        // The page or text is the document's file.
                        let n = self.input_len;
                        let len = f.head.body_len;
                        f.fits = self
                            .c
                            .begin_file(crate::document::fixed::at(&self.input, ..n))
                            && self.c.room() >= len;
                    }
                }
                continue;
            }
            let h = f.head;
            let at = f.got - HDR;
            let (bn, tn) = (h.body_len, h.body_len + h.names_len + h.map_len);
            // The section `at` is in, and where in it.
            let (k, sec, i) = if at < bn {
                (bn - at, 0, 0)
            } else if at < bn + h.names_len {
                (bn + h.names_len - at, 1, at - bn)
            } else if at < tn {
                (tn - at, 1, front_page::NAMES_MAX + at - bn - h.names_len)
            } else {
                (h.rest() - at, 2, at - tn)
            };
            let k = k.min(b.len());
            f.got += k;
            if f.mine {
                let c = &mut self.c;
                match sec {
                    // Names, then the map, past them.
                    1 if i + k <= front_page::NAMES_MAX + front_page::MAP_MAX => {
                        crate::document::fixed::put(
                            &mut f.tables,
                            i,
                            crate::document::fixed::at(b, ..k),
                        );
                    }
                    // The references, indexed once whole (`take_verdict`).
                    2 if i + k <= c.refs.buf.len() => {
                        crate::document::fixed::put(
                            &mut c.refs.buf,
                            i,
                            crate::document::fixed::at(b, ..k),
                        );
                        c.refs.len = i + k;
                    }
                    1 | 2 => f.fits = false,
                    // The document's URL, its redirects followed: its name.
                    _ if h.kind == front_page::BASE => {
                        if at + k <= MAX_PATH {
                            crate::document::fixed::put(
                                &mut self.input,
                                at,
                                crate::document::fixed::at(b, ..k),
                            );
                        }
                    }
                    _ if h.kind == front_page::MSGS => {
                        let m = &mut c.msgs;
                        let n = k.min(m.buf.len().saturating_sub(at));
                        if let Some(d) = m.buf.get_mut(at..at + n) {
                            d.copy_from_slice(crate::document::fixed::at(b, ..n));
                            m.len = m.len.max(at + n);
                        }
                    }
                    _ if h.kind == front_page::PAGE || h.kind == front_page::TEXT => {
                        f.fits = f.fits && c.push_src(crate::document::fixed::at(b, ..k));
                    }
                    _ => {
                        let n = k.min(compile::DIAG - c.diag_len);
                        crate::document::fixed::put(
                            &mut c.diag,
                            c.diag_len,
                            crate::document::fixed::at(b, ..n),
                        );
                        c.diag_len += n;
                    }
                }
            }
            b = crate::document::fixed::at(b, k..);
        }
    }

    /// The verdict is whole: act on it if it is this compile's. True when
    /// the compile moved on.
    fn take_verdict(&mut self) -> bool {
        let (h, mine, fits) = (self.front.head, self.front.mine, self.front.fits);
        // The catalog in, the verdict follows.
        if !mine || h.kind == front_page::MSGS {
            return false;
        }
        let fits = fits && self.c.refs.index();
        if h.kind == front_page::BASE {
            if h.body_len <= MAX_PATH {
                self.input_len = h.body_len;
                let input = self.input;
                self.rd
                    .set_base(crate::document::fixed::at(&input[..], ..h.body_len));
            }
            return false;
        }
        match h.kind {
            front_page::FAIL => {
                self.c.errors += h.errors;
                self.c.bounded |= h.bounded;
                self.finish(super::CODE_ERRORS);
            }
            front_page::PAGE if !fits || h.names_len > front_page::NAMES_MAX => {
                // The page's kind: an SVG document's, or the HTML a front
                // end (XHTML, text, Markdown) wrote for its document.
                let why: &[u8] = if h.enc[0] == front_page::PAGE_SVG {
                    msg!(b"the SVG document holds more than Prism's SVG front end does")
                } else {
                    msg!(b"the HTML page the document's front end wrote holds more than the compiler takes from a front end")
                };
                self.refuse_input(why);
                self.c.bounded = true;
                self.finish(super::CODE_ERRORS);
            }
            front_page::TEXT if !fits => {
                self.refuse_input(msg!(
                    b"the document, decoded, does not fit the compiler's memory"
                ));
                self.c.bounded = true;
                self.finish(super::CODE_ERRORS);
            }
            front_page::TEXT => {
                let [e, by, flags] = h.enc;
                self.c
                    .set_found(compile::html_input::Found::from_bits(e, by, flags));
                let file = self.c.last_file();
                // The scales first: `srcset` chooses by them (`picture.rs`).
                let scales = self.scales;
                self.c
                    .set_scales(crate::document::fixed::at(&scales, ..self.scales_len));
                self.c.parse_html(file);
                self.env = self.c.doc_encoding();
                self.phase = PH_LINKS;
                self.link = 0;
            }
            front_page::PAGE => {
                self.front.page = true;
                // An SVG document's root is the page's first picture, at
                // the canvas's corner; an HTML page (Markdown, XHTML, text)
                // is HTML, UTF-8 and certain.
                self.c.svg_doc = h.enc[0] == front_page::PAGE_SVG;
                self.c.xml_tables = h.enc[2] == front_page::XML_TABLES;
                self.env = h.enc[1];
                let file = self.c.last_file();
                let scales = self.scales;
                self.c
                    .set_scales(crate::document::fixed::at(&scales, ..self.scales_len));
                self.c.parse_html(file);
                self.phase = PH_LINKS;
                self.link = 0;
            }
            _ => self.phase = PH_HTML,
        }
        true
    }

    /// An error at the start of the document, `input:1:1`.
    fn refuse_input(&mut self, msg: &[u8]) {
        let n = self.input_len;
        let name = crate::document::fixed::at(
            &self.input[..],
            n.saturating_sub(front_page::NAME_SHOWN)..n,
        );
        let c = &mut self.c;
        let mut w = Writer {
            buf: &mut c.diag,
            len: &mut c.diag_len,
        };
        w.put(name);
        w.put(b":1:1: error: ");
        c.dm(msg);
        c.dw(b"\n");
        c.errors += 1;
    }

    /// The `k`th path of the `fonts` param.
    fn font_path(&self, k: usize) -> Option<([u8; MAX_PATH], usize)> {
        let p = (*crate::document::fixed::at(&self.fonts[..], ..self.fonts_len))
            .split(|&c| c == b',')
            .map(trim)
            .filter(|p| !p.is_empty())
            .nth(k)?;
        let mut out = [0u8; MAX_PATH];
        let n = p.len().min(MAX_PATH);
        crate::document::fixed::put(&mut out, 0, crate::document::fixed::at(p, ..n));
        Some((out, n))
    }

    /// Load the next picture pack the `pictures` param names.
    fn step_ppks(&mut self, sys: &SyscallTable) {
        let Some(p) = (*crate::document::fixed::at(&self.pictures[..], ..self.pictures_len))
            .split(|&c| c == b',')
            .map(trim)
            .filter(|p| !p.is_empty())
            .nth(self.item)
        else {
            self.phase = PH_PACKS;
            self.item = 0;
            return;
        };
        let mut path = [0u8; MAX_PATH];
        let n = p.len().min(MAX_PATH);
        crate::document::fixed::put(&mut path, 0, crate::document::fixed::at(p, ..n));
        let Driver { rd, chunk, c, .. } = self;
        let room = c.ppk_room();
        let got = read(
            rd,
            sys,
            crate::document::fixed::at(&path, ..n),
            chunk,
            usize::MAX,
            Sink::Fit(room),
        );
        if got == Got::Pending {
            self.waiting = true;
            return;
        }
        self.item += 1;
        match if let Got::Done(len) = got { Some(len) } else { None } {
            Some(len) if self.c.add_ppk(len) => {}
            Some(_) => self.c.fail(
                msg!(b"a file the `pictures` param names is not a picture pack built from a sprite (`emit: pictures`)"),
            ),
            None => self
                .c
                .fail(msg!(b"cannot read a picture pack the `pictures` param names (or it does not fit)")),
        }
    }

    /// Load the next glyph pack the `fonts` param names.
    fn step_packs(&mut self, sys: &SyscallTable) {
        let Some((path, n)) = self.font_path(self.item) else {
            let session = self.session;
            self.c
                .set_session(crate::document::fixed::at(&session, ..self.session_len));
            self.c.set_capacities(crate::document::fixed::at(
                &self.capacities,
                ..self.capacities_len,
            ));
            if self.held {
                self.c.set_holds(&self.holds);
            }
            let ops = self.ops;
            self.c
                .set_ops(crate::document::fixed::at(&ops, ..self.ops_len));
            self.c.layer_depth = self.layer_depth;
            let paged = self.paged;
            self.c
                .set_paged(crate::document::fixed::at(&paged, ..self.paged_len));
            let ua = self.ua_generic;
            self.c
                .set_ua_generic(crate::document::fixed::at(&ua, ..self.ua_generic_len));
            // The sheets name the font files; read them.
            if self.c.body_parsed() {
                self.c.parse_ua();
                self.c.parse_sheets();
            }
            self.phase = PH_FACES;
            self.item = 0;
            return;
        };
        let Driver { rd, chunk, c, .. } = self;
        let room = c.pack_room();
        let limit = room.len();
        let got = read(
            rd,
            sys,
            crate::document::fixed::at(&path, ..n),
            chunk,
            limit,
            Sink::Room(room),
        );
        let len = match got {
            Got::Pending => {
                self.waiting = true;
                return;
            }
            Got::Done(len) => len,
            _ => {
                self.item += 1;
                self.c
                    .fail(msg!(b"cannot read a glyph pack the `fonts` param names"));
                return;
            }
        };
        self.item += 1;
        if !self.c.add_pack(len) {
            self.c.fail(msg!(
                b"a file the `fonts` param names is not a glyph pack (or it does not fit)"
            ));
        }
    }

    /// Hash the next `@font-face` rule's file, to find the pack baked from
    /// it.
    fn step_faces(&mut self, sys: &SyscallTable) {
        if self.item >= self.c.face_rules() {
            self.phase = PH_COMPILE;
            return;
        }
        let k = self.item;
        let mut p = [0u8; MAX_PATH];
        let path = self.c.face_path(k);
        let n = path.len().min(MAX_PATH);
        // None of its `src` entries loads: nothing to read.
        if n == 0 {
            self.item += 1;
            return;
        }
        crate::document::fixed::put(&mut p, 0, crate::document::fixed::at(path, ..n));
        // A nested document's font goes for it (CORS against its origin).
        self.rd.set_doc(self.c.doc_base(self.c.face_pos(k)));
        if self.rd.fresh(crate::document::fixed::at(&p, ..n)) {
            self.face = Sha256::new();
        }
        let Driver {
            rd, chunk, face, ..
        } = self;
        let got = read(
            rd,
            sys,
            crate::document::fixed::at(&p, ..n),
            chunk,
            usize::MAX,
            Sink::Digest(face),
        );
        if got == Got::Pending {
            self.waiting = true;
            return;
        }
        self.item += 1;
        let face = core::mem::replace(&mut self.face, Sha256::new());
        // A file not there fails as the reference browser fails a load
        // (`face_digest`: the next `src` entry); an http(s) fetch that fails
        // is refused, as the network need not fail for the browser.
        if got == Got::Failed && self.rd.why != fetch::Why::None {
            let why = self.why(*msg!(b"cannot read the picture "));
            self.c.face_error(k, &why);
            return;
        }
        let digest = matches!(got, Got::Done(_)).then(|| face.finalize());
        if self.c.face_digest(k, digest) {
            self.item = k;
        }
    }

    fn compile(&mut self) {
        let c = &mut self.c;
        // Every pass runs, so one compile reports every error it can find;
        // the passes after the HTML need its elements, so a malformed
        // document stops there.
        if c.body_parsed() {
            c.structure();
            c.kinds();
            c.hidden_text();
            c.transforms();
            c.fonts();
            c.flex_order();
            c.text_indents();
            c.styles();
            c.pictures();
            c.chrome();
            c.canvas();
            c.emit();
        }
        let code = if c.errors == 0 && c.out_len > 0 {
            0
        } else {
            super::CODE_ERRORS
        };
        // An SVG document's diagnostics name places in it, not in its page.
        if self.front.page {
            self.front.remap(&mut self.c);
        }
        self.finish(code);
    }
}

/// The longest raster `data:` URL taken: what the loader's request record
/// carries whole as its target (`prism_loader`'s `TARGET_MAX`).
pub const DATA_IMAGE_MAX: usize = 7680;

/// A `data:` URL's content `src` decoded into `out` (Fetch §4.5: its
/// percent-escapes, then base64 when `b64`, padding and white space
/// carrying no bits): the bytes written, at most `out`'s length.
fn data_decode(src: &[u8], b64: bool, out: &mut [u8]) -> usize {
    let hex = |c: u8| (c as char).to_digit(16);
    let (mut n, mut acc, mut bits, mut i) = (0usize, 0u32, 0u32, 0usize);
    while i < src.len() && n < out.len() {
        let mut c = src[i];
        i += 1;
        if c == b'%' && i + 1 < src.len() {
            if let (Some(h), Some(l)) = (hex(*crate::document::fixed::at(src, i)), hex(src[i + 1]))
            {
                c = (h << 4 | l) as u8;
                i += 2;
            }
        }
        if b64 {
            let v = match c {
                b'A'..=b'Z' => c - b'A',
                b'a'..=b'z' => c - b'a' + 26,
                b'0'..=b'9' => c - b'0' + 52,
                b'+' => 62,
                b'/' => 63,
                _ => continue,
            };
            acc = (acc << 6 | v as u32) & 0xFFFF;
            bits += 6;
            if bits < 8 {
                continue;
            }
            bits -= 8;
            c = (acc >> bits) as u8;
        }
        out[n] = c;
        n += 1;
    }
    n
}

/// A raster image's natural size in pixels, as the reference browser takes it, from
/// the start of its file (`b`): a PNG's `IHDR`; a GIF's logical screen; a
/// JPEG's frame header (`SOFn`), its sides swapped when its EXIF
/// orientation turns it a quarter (`image-orientation: from-image`); a
/// WebP's `VP8 `, `VP8L` or `VP8X` header. Refused, with the reason: what
/// none of these is, a header past `b`, and a JPEG whose EXIF gives a
/// resolution other than 72 per inch (which the reference browser sizes it by).
pub fn raster_size(b: &[u8]) -> Result<(u32, u32), &'static [u8]> {
    let be16 = |i: usize| {
        b.get(i..i + 2)
            .map(|s| u16::from_be_bytes([s[0], s[1]]) as u32)
    };
    let le16 = |i: usize| {
        b.get(i..i + 2)
            .map(|s| u16::from_le_bytes([s[0], s[1]]) as u32)
    };
    let le24 = |i: usize| {
        b.get(i..i + 3)
            .map(|s| s[0] as u32 | (s[1] as u32) << 8 | (s[2] as u32) << 16)
    };
    const SHORT: &[u8] = b"its header is cut short: ";
    let sized = |w: Option<u32>, h: Option<u32>| match (w, h) {
        (Some(w), Some(h)) if w > 0 && h > 0 => Ok((w, h)),
        (Some(_), Some(_)) => Err(&b"it has no pixels: "[..]),
        _ => Err(SHORT),
    };
    if b.starts_with(b"\x89PNG\r\n\x1a\n") {
        if b.get(12..16).is_none_or(|s| s != b"IHDR") {
            return Err(SHORT);
        }
        let be32 = |i: usize| {
            b.get(i..i + 4)
                .map(|s| u32::from_be_bytes([s[0], s[1], s[2], s[3]]))
        };
        return sized(be32(16), be32(20));
    }
    if b.starts_with(b"GIF87a") || b.starts_with(b"GIF89a") {
        return sized(le16(6), le16(8));
    }
    if b.starts_with(b"RIFF") && b.get(8..12).is_some_and(|s| s == b"WEBP") {
        return match b.get(12..16).map(as_word) {
            Some("VP8 ")
                if b.get(23..26)
                    .is_some_and(|s| s[0] == 0x9d && s[1] == 0x01 && s[2] == 0x2a) =>
            {
                sized(le16(26).map(|v| v & 0x3fff), le16(28).map(|v| v & 0x3fff))
            }
            Some("VP8L") if b.get(20).copied() == Some(0x2f) => {
                let v = b
                    .get(21..25)
                    .map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]));
                sized(
                    v.map(|v| (v & 0x3fff) + 1),
                    v.map(|v| (v >> 14 & 0x3fff) + 1),
                )
            }
            Some("VP8X") => sized(le24(24).map(|v| v + 1), le24(27).map(|v| v + 1)),
            _ => Err(SHORT),
        };
    }
    if !b.starts_with(&[0xFF, 0xD8]) {
        return Err(b"it is not a PNG, JPEG, GIF or WebP file: ");
    }
    // JPEG: segments from after SOI to the first frame header.
    let mut i = 2;
    let mut turned = false;
    loop {
        while b.get(i).copied() == Some(0xFF) && b.get(i + 1).copied() == Some(0xFF) {
            i += 1;
        }
        let (Some(&0xFF), Some(&m)) = (b.get(i), b.get(i + 1)) else {
            return Err(SHORT);
        };
        if matches!(m, 0x01 | 0xD0..=0xD7) {
            i += 2;
            continue;
        }
        let len = be16(i + 2).ok_or(SHORT)? as usize;
        let seg = i + 4;
        if matches!(m, 0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF) {
            let (h, w) = (be16(seg + 1), be16(seg + 3));
            return sized(w, h).map(|(w, h)| if turned { (h, w) } else { (w, h) });
        }
        if m == 0xD9 || m == 0xDA {
            return Err(SHORT);
        }
        if m == 0xE1 && b.get(seg..seg + 6).is_some_and(|s| s == b"Exif\0\0") {
            let t = b.get(seg + 6..(i + 2 + len).min(b.len())).ok_or(SHORT)?;
            turned = exif_turned(t)?;
        }
        i += 2 + len;
    }
}

/// Whether the raster file starting `b` animates: a GIF with a second
/// image (GIF89a §20), an APNG (`acTL` before `IDAT`, more than one frame,
/// or a default image that is not its first frame), a WebP with `ANIM`.
/// Read as far as `b` holds.
fn animated(b: &[u8]) -> bool {
    let at = |i: usize| b.get(i).copied().unwrap_or(0) as usize;
    if b.starts_with(b"GIF8") {
        // Past the header, the global colour table, then block by block.
        let colours = |flags: usize| {
            if flags & 0x80 != 0 {
                3 << ((flags & 7) + 1)
            } else {
                0
            }
        };
        let mut i = 13 + colours(at(10));
        let mut images = 0;
        // Sub-blocks to their terminator.
        let blocks = |mut i: usize| {
            while at(i) != 0 {
                i += at(i) + 1;
            }
            i + 1
        };
        while i < b.len() {
            match at(i) {
                0x21 => i = blocks(i + 2),
                0x2C => {
                    images += 1;
                    if images > 1 {
                        return true;
                    }
                    i = blocks(i + 11 + colours(at(i + 9)));
                }
                _ => break,
            }
        }
        return false;
    }
    if b.starts_with(b"\x89PNG") {
        let be32 = |i: usize| at(i) << 24 | at(i + 1) << 16 | at(i + 2) << 8 | at(i + 3);
        let mut i = 8;
        let mut frames = 0;
        let mut control = false;
        while i + 8 <= b.len() {
            match b.get(i + 4..i + 8).map(as_word) {
                Some("acTL") => frames = be32(i + 8),
                Some("fcTL") => control = true,
                Some("IDAT") => break,
                _ => {}
            }
            i += 12 + be32(i);
        }
        return frames > 1 || (frames == 1 && !control);
    }
    // A WebP's extended header flags its animation.
    b.starts_with(b"RIFF") && b.get(12..16).is_some_and(|s| s == b"VP8X") && at(20) & 2 != 0
}

/// From a JPEG's EXIF (a TIFF file): whether its orientation (1-8) turns
/// it a quarter (5-8). Refused: a resolution other than 72 per inch.
fn exif_turned(t: &[u8]) -> Result<bool, &'static [u8]> {
    let le = t.starts_with(b"II");
    let u16_at = |i: usize| {
        t.get(i..i + 2)
            .map(|s| if le { u16::from_le_bytes([s[0], s[1]]) } else { u16::from_be_bytes([s[0], s[1]]) } as u32)
    };
    let u32_at = |i: usize| {
        t.get(i..i + 4).map(|s| {
            let a = [s[0], s[1], s[2], s[3]];
            if le {
                u32::from_le_bytes(a)
            } else {
                u32::from_be_bytes(a)
            }
        })
    };
    let Some(ifd) = u32_at(4) else {
        return Ok(false);
    };
    let ifd = ifd as usize;
    let n = u16_at(ifd).unwrap_or(0) as usize;
    let mut turned = false;
    for k in 0..n {
        let e = ifd + 2 + 12 * k;
        match u16_at(e) {
            Some(0x0112) => turned = u16_at(e + 8).is_some_and(|o| (5..=8).contains(&o)),
            Some(0x011A | 0x011B) => {
                let at = u32_at(e + 8).unwrap_or(0) as usize;
                let (num, den) = (u32_at(at).unwrap_or(72), u32_at(at + 4).unwrap_or(1));
                if num != 72 * den.max(1) {
                    return Err(b"its EXIF gives a resolution, which the browser sizes a JPEG by and Prism does not read yet: ");
                }
            }
            _ => {}
        }
    }
    Ok(turned)
}

/// Append `b` to `out[..*n]`, as much as fits.
fn put(out: &mut [u8], n: &mut usize, b: &[u8]) {
    let m = b.len().min(out.len() - *n);
    crate::document::fixed::put(out, *n, crate::document::fixed::at(b, ..m));
    *n += m;
}

/// `v` in decimal, in `out`.
fn decimal(mut v: u32, out: &mut [u8; 10]) -> &[u8] {
    let mut i = out.len();
    loop {
        i -= 1;
        out[i] = b'0' + (v % 10) as u8;
        v /= 10;
        if v == 0 || i == 0 {
            break;
        }
    }
    crate::document::fixed::at(&out[..], i..)
}

/// A comma-separated param's word, without spaces around it.
pub fn trim_word(s: &[u8]) -> &[u8] {
    trim(s)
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

/// The document front end's verdict being taken (`front_page.rs`), and once it
/// is a page, what maps the compiler's diagnostics back to the SVG.
pub struct Verdict {
    hdr: [u8; front_page::HDR],
    /// Bytes of the verdict taken.
    got: usize,
    head: front_page::Head,
    /// It is the compile's own, and its page fits the compiler.
    mine: bool,
    fits: bool,
    /// The compile in hand is of a page.
    page: bool,
    /// The sources' names, then (at `NAMES_MAX`) the map.
    tables: [u8; front_page::NAMES_MAX + front_page::MAP_MAX],
}

impl Verdict {
    /// Rewrite the compiler's diagnostics on the page (the document's own
    /// name, line 1) as places in the SVG document or its sheets.
    fn remap(&self, c: &mut C) {
        use front_page::NAME_SHOWN;
        if c.diag_len == 0 {
            return;
        }
        let names = crate::document::fixed::at(&self.tables, ..self.head.names_len);
        let map = &self.tables[front_page::NAMES_MAX..];
        let nmap = self.head.map_len / front_page::ENTRY;
        let name = front_page::name(names, 0);
        let name = crate::document::fixed::at(name, name.len().saturating_sub(NAME_SHOWN)..);
        let mut prefix = [0u8; NAME_SHOWN + 1];
        crate::document::fixed::put(&mut prefix, 0, name);
        (*crate::document::fixed::at_mut(&mut prefix[..], name.len())) = b':';
        let pl = name.len() + 1;
        let mut out = [0u8; compile::DIAG];
        let mut ol = 0usize;
        let diag = crate::document::fixed::at(&c.diag, ..c.diag_len);
        for line in diag.split(|&ch| ch == b'\n') {
            if line.is_empty() {
                continue;
            }
            let mut w = Writer {
                buf: &mut out,
                len: &mut ol,
            };
            let mapped = line
                .starts_with(crate::document::fixed::at(&prefix, ..pl))
                .then(|| {
                    let rest = crate::document::fixed::at(line, pl..);
                    let (l, i) = digits(rest, 0)?;
                    if rest.get(i).copied() != Some(b':') {
                        return None;
                    }
                    let (col, j) = digits(rest, i + 1)?;
                    (l == 1 && col >= 1).then_some((col - 1, crate::document::fixed::at(rest, j..)))
                });
            match mapped.flatten() {
                Some((at, tail)) => {
                    // The run the page offset is in: where it came from.
                    let (mut l, mut col, mut src) = (1, 1, 0);
                    for k in 0..nmap {
                        let (a, el, ec, es) = front_page::entry(map, k);
                        if a > at {
                            break;
                        }
                        (l, col, src) = (el, ec, es);
                    }
                    let src_name = front_page::name(names, src);
                    w.put(crate::document::fixed::at(
                        src_name,
                        src_name.len().saturating_sub(NAME_SHOWN)..,
                    ));
                    w.put(b":");
                    w.num(l);
                    w.put(b":");
                    w.num(col);
                    w.put(tail);
                }
                None => w.put(line),
            }
            w.put(b"\n");
        }
        crate::document::fixed::put(&mut c.diag, 0, crate::document::fixed::at(&out, ..ol));
        c.diag_len = ol;
    }
}

/// Diagnostics written into a buffer, cut at its end.
struct Writer<'a> {
    buf: &'a mut [u8],
    len: &'a mut usize,
}

impl Writer<'_> {
    fn put(&mut self, b: &[u8]) {
        let n = b.len().min(self.buf.len() - *self.len);
        crate::document::fixed::put(self.buf, *self.len, crate::document::fixed::at(b, ..n));
        *self.len += n;
    }

    fn num(&mut self, v: u32) {
        let mut b = [0u8; 10];
        let mut n = 0;
        let mut v = v;
        loop {
            (*crate::document::fixed::at_mut(&mut b[..], n)) = b'0' + (v % 10) as u8;
            n += 1;
            v /= 10;
            if v == 0 {
                break;
            }
        }
        (*crate::document::fixed::at_mut(&mut b[..], ..n)).reverse();
        self.put(crate::document::fixed::at(&b, ..n));
    }
}

fn digits(s: &[u8], mut i: usize) -> Option<(u32, usize)> {
    let start = i;
    let mut v = 0u32;
    while i < s.len() && s[i].is_ascii_digit() {
        v = v.saturating_mul(10).saturating_add((s[i] - b'0') as u32);
        i += 1;
    }
    (i > start).then_some((v, i))
}
