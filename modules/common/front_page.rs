//! A front end's verdict on a document, as `prism_svgdoc` hands it to
//! `prism_compile` on the compiler's `front` input.
//!
//! The document front end is a module of its own, in front of the
//! compiler: it reads the document the compiler is about to compile (the
//! build's `input`, or what a request asks for, relayed on to the
//! compiler) and sniffs it. An HTML document it reads as the HTML input
//! stream does (`html_input.rs`: decoded to UTF-8, preprocessed); an SVG
//! document it parses, cascades its sheets and lowers to the page the
//! compiler compiles. One verdict a compile, in order, each naming the
//! exchange it is for (all zero at build time):
//!
//! - [`PASS`]: the compiler reads the file itself (a sprite it builds a
//!   picture pack of, or a file the front end cannot read).
//! - [`TEXT`]: an HTML document; the body is its text, UTF-8, and the
//!   header carries the encoding it was read in, how that was found and
//!   whether it is tentative (`html_input::Found`).
//! - [`FAIL`]: a document refused (an SVG document, or HTML whose bytes
//!   cannot be decoded); the body is the diagnostics, in the compiler's
//!   form.
//! - [`PAGE`]: the page an SVG document is lowered to, then the names of
//!   its sources (the document, then its sheets by source number) and the
//!   place in them each run of the page came from, so the compiler maps
//!   its diagnostics on the page back to the SVG. A page's `enc[0]` says
//!   what it is: [`PAGE_SVG`], or [`PAGE_HTML`], an HTML document a front
//!   end lowered another type to (Markdown, XHTML, text; `html_page.rs`),
//!   compiled as HTML is, UTF-8 and certain.
//! - [`MSGS`]: before its first verdict, once, a front end sends the
//!   compiler's message catalog as the body (`messages.rs`), named by
//!   no exchange; the compiler keeps it and writes its diagnostics by it.
//! - [`BASE`]: before a document's verdict, named by its exchange, when
//!   the document was read by an http(s) URL whose redirects ended at
//!   another: the body is that URL, the document's name and the base its
//!   URLs resolve against from then on.
//!
//! A verdict is [`HDR`] bytes, then `body_len` bytes, `names_len` bytes
//! (`[len u8][name]` for source 0 to [`MAX_NAMES`]` - 1`), `map_len`
//! bytes ([`ENTRY`] each: page offset, line, column (u32 LE), source) and
//! `refs_len` bytes: for a text or a page, the named character references
//! its text could hold, resolved (`char_refs.rs`; at most `REFS_MAX`), by
//! which the compiler reads them.
//!
//! Self-contained: names no other module.

/// The compiler reads its input itself.
pub const PASS: u8 = 0;
/// A document refused: the body is its diagnostics.
pub const FAIL: u8 = 1;
/// An SVG document lowered: the body is the page.
pub const PAGE: u8 = 2;
/// An HTML document read: the body is its text.
pub const TEXT: u8 = 3;
/// The compiler's message catalog (`messages.rs`): the body is it.
pub const MSGS: u8 = 4;
/// The URL a document read by URL came from: the body is it.
pub const BASE: u8 = 5;

/// A `PAGE`'s document, in `enc[0]`: an SVG document's page (its root a
/// picture at the canvas's corner), or an HTML document's.
pub const PAGE_SVG: u8 = 0;
pub const PAGE_HTML: u8 = 1;
/// A `PAGE_HTML` page's `enc[1]`: the encoding (`E_*`) its sheets fall
/// back to (its document's: CSS Syntax 3 §3.2), or this where Prism does
/// not know it (a UTF-16 document).
pub const ENV_UNKNOWN: u8 = 0xFF;
/// A `PAGE_HTML` page's `enc[2]`: 1 where the page is an XHTML document's,
/// whose table parts stay where XML put them (CSS's anonymous table boxes
/// stand for what HTML's parser would insert: `ctable.rs`).
pub const XML_TABLES: u8 = 1;

/// `kind`, the exchange id (14), `bounded`, `errors` (u32), then
/// `body_len`, `names_len` and `map_len` (u32 each), then a text's
/// encoding, how it was found and its flags (`html_input::Found`), then
/// `refs_len` (u32).
pub const HDR: usize = 1 + 14 + 1 + 4 + 12 + 3 + 4;
/// A map entry: the page offset a run starts at, the line and column (in
/// characters) of the place it came from, and its source.
pub const ENTRY: usize = 13;
/// Sources: the document and up to eight sheets (`svgdoc.rs` `MAX_SHEETS`).
pub const MAX_NAMES: usize = 9;
/// The longest source name (`MAX_PATH`).
pub const NAME_MAX: usize = 240;
pub const NAMES_MAX: usize = MAX_NAMES * (1 + NAME_MAX);
/// Map entries a page carries (`svgdoc.rs` `MAX_MAP`).
pub const MAX_MAP: usize = 8192;
pub const MAP_MAX: usize = MAX_MAP * ENTRY;
/// The longest page (`svgdoc.rs` `OUT`) and diagnostics (the compiler's
/// `DIAG`).
pub const PAGE_MAX: usize = 160 * 1024;
pub const DIAG_MAX: usize = 16 * 1024;
/// The compiler's source memory (`compile.rs` `MEM`): a document read from
/// a file holds its name and its text in it.
pub const SRC_MAX: usize = 256 * 1024;
/// A diagnostic names a file by its whole name (a name past
/// `NAME_MAX` by its last `NAME_MAX` bytes). It was its last 60 bytes,
/// which named a path not there (`/user/...` for `/home/user/...`).
pub const NAME_SHOWN: usize = NAME_MAX;

/// A verdict's header.
#[derive(Clone, Copy, Default)]
pub struct Head {
    pub kind: u8,
    pub id: [u8; 14],
    pub bounded: bool,
    pub errors: u32,
    pub body_len: usize,
    pub names_len: usize,
    pub map_len: usize,
    /// A text's encoding (`E_*`), how it was found (`BY_*`) and its flags.
    pub enc: [u8; 3],
    pub refs_len: usize,
}

fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

fn put_u32(b: &mut [u8], at: usize, v: u32) {
    b[at..at + 4].copy_from_slice(&v.to_le_bytes());
}

impl Head {
    pub fn write(&self, b: &mut [u8; HDR]) {
        b[0] = self.kind;
        b[1..15].copy_from_slice(&self.id);
        b[15] = self.bounded as u8;
        put_u32(b, 16, self.errors);
        put_u32(b, 20, self.body_len as u32);
        put_u32(b, 24, self.names_len as u32);
        put_u32(b, 28, self.map_len as u32);
        b[32..35].copy_from_slice(&self.enc);
        put_u32(b, 35, self.refs_len as u32);
    }

    pub fn read(b: &[u8; HDR]) -> Head {
        let mut id = [0u8; 14];
        id.copy_from_slice(&b[1..15]);
        Head {
            kind: b[0],
            id,
            bounded: b[15] != 0,
            errors: u32_at(b, 16),
            body_len: u32_at(b, 20) as usize,
            names_len: u32_at(b, 24) as usize,
            map_len: u32_at(b, 28) as usize,
            enc: [b[32], b[33], b[34]],
            refs_len: u32_at(b, 35) as usize,
        }
    }

    /// Bytes after the header.
    pub fn rest(&self) -> usize {
        self.body_len + self.names_len + self.map_len + self.refs_len
    }
}

/// Map entry `k` of `map`: (page offset, line, column, source).
pub fn entry(map: &[u8], k: usize) -> (u32, u32, u32, u8) {
    let at = k * ENTRY;
    (
        u32_at(map, at),
        u32_at(map, at + 4),
        u32_at(map, at + 8),
        map[at + 12],
    )
}

/// Write map entry `k`.
pub fn put_entry(map: &mut [u8], k: usize, page_at: u32, line: u32, col: u32, src: u8) {
    let at = k * ENTRY;
    put_u32(map, at, page_at);
    put_u32(map, at + 4, line);
    put_u32(map, at + 8, col);
    map[at + 12] = src;
}

/// Source `src`'s name in `names`.
pub fn name(names: &[u8], src: u8) -> &[u8] {
    let mut i = 0usize;
    let mut k = 0u8;
    while i < names.len() {
        let n = names[i] as usize;
        let end = (i + 1 + n).min(names.len());
        if k == src {
            return &names[i + 1..end];
        }
        i = end;
        k += 1;
    }
    &[]
}
