//! Prism's other document types: an XHTML
//! document, a text document and an image opened as the document, each
//! lowered to the HTML page the reference browser's own reading of it comes to
//! (`front_page.rs` `PAGE_HTML`, one line: `html_page.rs`), or refused
//! where that page would not render as the reference browser renders the document.
//!
//! A file's type is its name's, as a file system gives it (`.xhtml`,
//! `.xht`; `.txt`; an image's extension), or for an image its signature.
//!
//! - **Text** (`text/plain`): the reference browser makes `<pre>` of it, styled by its
//!   its plain-text stylesheet (`white-space: pre-wrap; word-wrap: break-word`). The
//!   page is that `pre`, the text in it escaped. Refused: a byte that is
//!   not UTF-8 (the reference browser would guess another encoding), a control character
//!   (the reference browser draws them, `-moz-control-character-visibility: visible`),
//!   right-to-left text or a bidi control (`unicode-bidi: plaintext`,
//!   which the compiler does not have).
//! - **Image**: the reference browser's image document: the image centred over the
//!   fixed noise background (the reference browser's stylesheet), shrunk to fit
//!   the viewport as its script shrinks it (`image`).
//! - **XHTML**: parsed as XML (`xml.rs`), its tree written as the HTML
//!   that HTML's parser builds the same tree from, where that is so:
//!   refused where it is not (an element HTML's parser would close, move
//!   or wrap; a name whose case it would change; a sheet whose selectors
//!   match by case otherwise in HTML), and MathML, which Prism draws none
//!   of. Its map takes each element's place in the page back to its tag.

use super::front_page;
use super::svgdoc::{Room, Writer};
use super::word::as_word;
use super::xml::{self, Event};
use super::C;

pub const NONE: u8 = 0;
pub const XHTML: u8 = 1;
pub const TEXT: u8 = 2;
pub const IMAGE: u8 = 3;

const XHTML_NS: &[u8] = b"http://www.w3.org/1999/xhtml";
const SVG_NS: &[u8] = b"http://www.w3.org/2000/svg";
const MATHML_NS: &[u8] = b"http://www.w3.org/1998/Math/MathML";
const XLINK_NS: &[u8] = b"http://www.w3.org/1999/xlink";
const XML_NS: &[u8] = b"http://www.w3.org/XML/1998/namespace";

/// Sheets an XHTML document links, whose selectors are read for case.
pub const MAX_LINKS: usize = 8;
const PATH: usize = front_page::NAME_MAX;

/// The sheets an XHTML document links: each `href` and its tag's place.
pub struct Links {
    pub n: usize,
    pub href: [[u8; PATH]; MAX_LINKS],
    pub len: [usize; MAX_LINKS],
    pub at: [(u32, u32); MAX_LINKS],
    /// The document's encoding (`E_*`), the sheets' fallback (CSS Syntax
    /// 3 §3.2), or `front_page::ENV_UNKNOWN`.
    pub enc: u8,
}

const IMAGE_EXT: &[u8] = b"png,apng,jpg,jpeg,jfif,pjpeg,pjp,gif,webp,bmp,ico,cur,avif";
const TEXT_EXT: &[u8] = b"txt,text";
const XHTML_EXT: &[u8] = b"xhtml,xht";

fn listed(list: &[u8], name: &[u8]) -> bool {
    !name.is_empty() && list.split(|&c| c == b',').any(|n| n == name)
}

fn listed_ci(list: &[u8], name: &[u8]) -> bool {
    !name.is_empty()
        && list
            .split(|&c| c == b',')
            .any(|n| n.eq_ignore_ascii_case(name))
}

fn ns_is(ns: Option<&[u8]>, want: &[u8]) -> bool {
    ns.is_some_and(|n| n == want)
}

fn has_upper(s: &[u8]) -> bool {
    s.iter().any(|c| c.is_ascii_uppercase())
}

/// The type of the file `name` holding `raw`: `NONE` for one the SVG
/// front end and the HTML input stream take (`svgdoc.rs` `sniff`).
pub fn kind(name: &[u8], raw: &[u8]) -> u8 {
    let ext = match name.iter().rposition(|&c| c == b'.' || c == b'/') {
        Some(p) if name[p] == b'.' => &name[p + 1..],
        _ => &[][..],
    };
    if listed_ci(XHTML_EXT, ext) {
        return XHTML;
    }
    if listed_ci(TEXT_EXT, ext) {
        return TEXT;
    }
    let sig = raw.starts_with(b"\x89PNG\r\n\x1a\n")
        || raw.starts_with(b"GIF87a")
        || raw.starts_with(b"GIF89a")
        || raw.starts_with(&[0xFF, 0xD8, 0xFF])
        || (raw.len() >= 12 && raw.starts_with(b"RIFF") && &raw[8..12] == b"WEBP");
    if sig || listed_ci(IMAGE_EXT, ext) {
        return IMAGE;
    }
    NONE
}

/// One diagnostic in the compiler's form, `file:line:col: error: msg`.
pub fn refuse(c: &mut C, name: &[u8], l: u32, col: u32, msg: &[u8], detail: &[u8]) {
    let name = &name[name.len().saturating_sub(front_page::NAME_SHOWN)..];
    let mut w = Writer {
        buf: &mut c.diag,
        len: &mut c.diag_len,
    };
    w.put(name);
    w.put(b":");
    w.num(l);
    w.put(b":");
    w.num(col);
    w.put(b": error: ");
    w.put(msg);
    if !detail.is_empty() {
        w.put(b"`");
        w.put(&detail[..detail.len().min(64)]);
        w.put(b"`");
    }
    w.put(b"\n");
    c.errors += 1;
}

/// The page being written, in the front end's page buffer.
struct Page<'a> {
    out: &'a mut [u8],
    len: usize,
    over: bool,
}

impl Page<'_> {
    fn put(&mut self, b: &[u8]) {
        if self.len + b.len() > self.out.len() {
            self.over = true;
            return;
        }
        self.out[self.len..self.len + b.len()].copy_from_slice(b);
        self.len += b.len();
    }

    /// Text as HTML's data reads it back: `&`, `<` and line feeds escaped.
    fn text(&mut self, s: &[u8]) {
        let mut from = 0;
        for (i, &c) in s.iter().enumerate() {
            let esc: &[u8] = match c {
                b'&' => b"&amp;",
                b'<' => b"&lt;",
                b'\n' => b"&#10;",
                _ => continue,
            };
            self.put(&s[from..i]);
            self.put(esc);
            from = i + 1;
        }
        self.put(&s[from..]);
    }

    /// An attribute's value, double-quoted.
    fn value(&mut self, s: &[u8]) {
        self.put(b"\"");
        let mut from = 0;
        for (i, &c) in s.iter().enumerate() {
            let esc: &[u8] = match c {
                b'&' => b"&amp;",
                b'"' => b"&quot;",
                b'\n' => b"&#10;",
                b'\r' => b"&#13;",
                _ => continue,
            };
            self.put(&s[from..i]);
            self.put(esc);
            from = i + 1;
        }
        self.put(&s[from..]);
        self.put(b"\"");
    }
}

/// The map: a page offset for each place in the source, counted on from
/// the last (line, column in characters, as `xml::line_col` counts).
struct Map<'a> {
    map: &'a mut [u8],
    n: usize,
    from: usize,
    line: u32,
    col: u32,
}

impl Map<'_> {
    fn place(&mut self, doc: &[u8], at: usize) -> (u32, u32) {
        let end = at.min(doc.len());
        if end < self.from {
            self.from = 0;
            self.line = 1;
            self.col = 1;
        }
        let mut i = self.from;
        while i < end {
            let c = doc[i];
            if c == b'\n' || (c == b'\r' && doc.get(i + 1).copied() != Some(b'\n')) {
                self.line += 1;
                self.col = 1;
            } else if c != b'\r' && c & 0xC0 != 0x80 {
                self.col += 1;
            }
            i += 1;
        }
        self.from = end;
        (self.line, self.col)
    }

    fn mark(&mut self, page_at: usize, (l, col): (u32, u32)) {
        if self.n < front_page::MAX_MAP && (self.n + 1) * front_page::ENTRY <= self.map.len() {
            front_page::put_entry(self.map, self.n, page_at as u32, l, col, 0);
            self.n += 1;
        }
    }
}

const BOUND: &[u8] = b"the document's page is larger than Prism's front end holds";

// --- Images ------------------------------------------------------------------

/// The image document's noise textures, drawn for Prism: the page's fixed
/// background, and a transparent image's.
const DARK_NOISE: &[u8] = include_bytes!("imagedoc/imagedoc-darknoise.png");
const LIGHT_NOISE: &[u8] = include_bytes!("imagedoc/imagedoc-lightnoise.png");

/// An image file's natural size and whether its format carries
/// transparency (the reference browser's decoders report it so: a PNG of colour type 4
/// or 6 or with `tRNS`, a GIF frame with a transparent index or short of
/// the screen, a WebP with alpha; never a JPEG), from its header; `None`
/// where it is not read here (an EXIF orientation, a short header).
fn image_facts(b: &[u8]) -> Option<(u32, u32, bool)> {
    let be32 = |i: usize| {
        b.get(i..i + 4)
            .map(|s| u32::from_be_bytes([s[0], s[1], s[2], s[3]]))
    };
    let le16 = |i: usize| b.get(i..i + 2).map(|s| s[0] as u32 | (s[1] as u32) << 8);
    let le24 = |i: usize| {
        le16(i)
            .zip(b.get(i + 2))
            .map(|(v, &c)| v | (c as u32) << 16)
    };
    if b.starts_with(b"\x89PNG\r\n\x1a\n") {
        let (w, h) = (be32(16)?, be32(20)?);
        let mut alpha = matches!(b.get(25).copied()?, 4 | 6);
        // The chunks before the image data: a `tRNS`.
        let mut i = 8;
        while let (Some(len), Some(t)) = (be32(i), b.get(i + 4..i + 8)) {
            if t == b"IDAT" {
                break;
            }
            alpha |= t == b"tRNS";
            i += 12 + len as usize;
        }
        return Some((w, h, alpha));
    }
    if b.starts_with(b"GIF87a") || b.starts_with(b"GIF89a") {
        let (w, h) = (le16(6)?, le16(8)?);
        let flags = *b.get(10)?;
        let mut i = 13
            + if flags & 0x80 != 0 {
                3 << ((flags & 7) + 1)
            } else {
                0
            };
        let mut alpha = false;
        // Extensions up to the first image: a graphic control's
        // transparent index; then the frame's bounds.
        loop {
            match b.get(i).copied()? {
                0x21 => {
                    if b.get(i + 1).copied()? == 0xF9 {
                        alpha |= b.get(i + 3).copied()? & 1 != 0;
                    }
                    i += 2;
                    loop {
                        let n = *b.get(i)? as usize;
                        i += 1 + n;
                        if n == 0 {
                            break;
                        }
                    }
                }
                0x2C => {
                    let (x, y, fw, fh) = (le16(i + 1)?, le16(i + 3)?, le16(i + 5)?, le16(i + 7)?);
                    alpha |= x > 0 || y > 0 || x + fw < w || y + fh < h;
                    return Some((w, h, alpha));
                }
                _ => return None,
            }
        }
    }
    if b.starts_with(b"RIFF") && b.get(8..12)? == b"WEBP" {
        return match as_word(b.get(12..16)?) {
            "VP8 " => Some((le16(26)? & 0x3fff, le16(28)? & 0x3fff, false)),
            "VP8L" => {
                let v = le16(21)? | le16(23)? << 16;
                Some(((v & 0x3fff) + 1, (v >> 14 & 0x3fff) + 1, v >> 28 & 1 != 0))
            }
            "VP8X" => Some((le24(24)? + 1, le24(27)? + 1, *b.get(20)? & 0x10 != 0)),
            _ => None,
        };
    }
    if !b.starts_with(&[0xFF, 0xD8]) {
        return None;
    }
    // JPEG: the first frame header; an EXIF segment first is refused.
    let mut i = 2;
    loop {
        if *b.get(i)? != 0xFF {
            return None;
        }
        let m = *b.get(i + 1)?;
        if m == 0xFF {
            i += 1;
            continue;
        }
        let len = (*b.get(i + 2)? as usize) << 8 | *b.get(i + 3)? as usize;
        if matches!(m, 0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF) {
            let be16 = |k: usize| b.get(k..k + 2).map(|s| (s[0] as u32) << 8 | s[1] as u32);
            return Some((be16(i + 7)?, be16(i + 5)?, false));
        }
        if m == 0xE1 || m == 0xDA || m == 0xD9 {
            return None;
        }
        i += 2 + len;
    }
}

/// `bytes` in base64 (RFC 4648 §4), as a `data:` URL carries them.
fn base64(p: &mut Page, bytes: &[u8]) {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    for ch in bytes.chunks(3) {
        let v = (ch[0] as u32) << 16
            | (ch.get(1).copied().unwrap_or(0) as u32) << 8
            | ch.get(2).copied().unwrap_or(0) as u32;
        let mut q = [b'='; 4];
        for (k, d) in q.iter_mut().enumerate().take(ch.len() + 1) {
            *d = A[(v >> (18 - 6 * k) & 63) as usize];
        }
        p.put(&q);
    }
}

/// An image opened as the document, `raw`, lowered to the reference browser's image
/// document (as its stylesheets lay it out) for the viewport `vp` (CSS px): the image
/// centred (`position: absolute; inset: 0; margin: auto`), over the fixed
/// dark noise; a transparent one over the light noise on hsl(0 0% 90%);
/// one larger than the viewport shrunk to fit as the reference browser's script shrinks
/// it (`ShrinkToFit`: each side `floor(ratio * side)`, at least 1, the
/// ratio the smaller of the viewport's to the image's sides, in `float`).
/// The root's fixed background is a fixed box over the viewport, which
/// paints the same pixels since the page never scrolls. Refused with no
/// viewport (the front end's `viewport` param: the classes follow it) and
/// for an image whose header is not read here.
pub(crate) fn image(
    name: &[u8],
    raw: &[u8],
    vp: [u32; 2],
    room: Room,
    c: &mut C,
    map: &mut [u8],
) -> Option<usize> {
    let Some((iw, ih, alpha)) = image_facts(raw).filter(|f| f.0 > 0 && f.1 > 0) else {
        refuse(
            c,
            name,
            1,
            1,
            b"an image opened as the document whose header Prism does not read (an EXIF \
              orientation, or not a PNG, GIF, JPEG or WebP)",
            &[],
        );
        return None;
    };
    if vp[0] == 0 {
        refuse(
            c,
            name,
            1,
            1,
            b"an image opened as the document is laid out for a known viewport (the front \
              end's `viewport`): the reference browser shrinks it to fit the viewport",
            &[],
        );
        return None;
    }
    let mut p = Page {
        out: room.out,
        len: 0,
        over: false,
    };
    let mut m = Map {
        map,
        n: 0,
        from: 0,
        line: 1,
        col: 1,
    };
    m.mark(0, (1, 1));
    p.put(
        b"<!DOCTYPE html><html><head><style>body{margin:0}img{display:block;\
position:absolute}\
.noise{position:fixed;top:0;right:0;bottom:0;left:0;background:url(data:image/png;base64,",
    );
    base64(&mut p, DARK_NOISE);
    p.put(b") fixed}img.transparent{background:#e6e6e6 url(data:image/png;base64,");
    base64(&mut p, LIGHT_NOISE);
    p.put(b")}</style></head><body><div class=\"noise\"></div><img src=");
    let base = &name[name.iter().rposition(|&c| c == b'/').map_or(0, |k| k + 1)..];
    p.value(base);
    p.put(b" alt=");
    p.value(base);
    if alpha {
        p.put(b" class=\"transparent\"");
    }
    // Its size, given even where it fits (the reference browser gives none there, and
    // draws the natural size), and its place: the reference browser's `inset: 0;
    // margin: auto` centring, which Prism does not size a replaced
    // element by.
    let (vw, vh) = (vp[0] as f32, vp[1] as f32);
    let (mut w, mut h) = (iw, ih);
    if iw > vp[0] || ih > vp[1] {
        let r = (vw / iw as f32).min(vh / ih as f32);
        (w, h) = ((r * iw as f32) as u32, (r * ih as f32) as u32);
    }
    let mut num = [0u8; 10];
    p.put(b" width=");
    p.put(xml_decimal(w, &mut num));
    p.put(b" height=");
    p.put(xml_decimal(h, &mut num));
    // Half of what is left either side, in whole and half pixels.
    let half = |p: &mut Page, room: u32, num: &mut [u8; 10]| {
        p.put(xml_decimal_0(room / 2, num));
        if room % 2 == 1 {
            p.put(b".5");
        }
        p.put(b"px");
    };
    p.put(b" style=\"left:");
    half(&mut p, vp[0].saturating_sub(w), &mut num);
    p.put(b";top:");
    half(&mut p, vp[1].saturating_sub(h), &mut num);
    p.put(b"\"");
    p.put(b"></body></html>");
    if p.over {
        refuse(c, name, 1, 1, BOUND, &[]);
        c.bounded = true;
        return None;
    }
    *room.out_len = p.len;
    Some(m.n * front_page::ENTRY)
}

/// `v` in decimal, at least 1.
fn xml_decimal(v: u32, buf: &mut [u8; 10]) -> &[u8] {
    xml_decimal_0(v.max(1), buf)
}

/// `v` in decimal.
fn xml_decimal_0(v: u32, buf: &mut [u8; 10]) -> &[u8] {
    if v == 0 {
        buf[0] = b'0';
        return &buf[..1];
    }
    let mut v = v;
    let mut i = buf.len();
    while v > 0 && i > 0 {
        i -= 1;
        buf[i] = b'0' + (v % 10) as u8;
        v /= 10;
    }
    &buf[i..]
}

// --- Text --------------------------------------------------------------------

/// The reference browser's text document, as its plain-text stylesheet styles it (less its
/// `color-scheme`, a light page's either way, and its rule for a frame of
/// no size).
const TEXT_HEAD: &[u8] = b"<!DOCTYPE html><html><head><style>pre{white-space:pre-wrap;\
word-wrap:break-word}</style></head><body><pre>";
const TEXT_TAIL: &[u8] = b"</pre></body></html>";

/// The code point at the start of `s` (not empty) and its length; `None`
/// where it is not UTF-8 (`str::from_utf8`, which a module does not link).
fn utf8_at(s: &[u8]) -> Option<(u32, usize)> {
    let b = s[0];
    let (len, init, lo, hi) = match b {
        0x00..=0x7F => return Some((b as u32, 1)),
        0xC2..=0xDF => (2, (b & 0x1F) as u32, 0x80, 0xBF),
        0xE0 => (3, 0, 0xA0, 0xBF),
        0xED => (3, 0x0D, 0x80, 0x9F),
        0xE1..=0xEF => (3, (b & 0x0F) as u32, 0x80, 0xBF),
        0xF0 => (4, 0, 0x90, 0xBF),
        0xF4 => (4, 4, 0x80, 0x8F),
        0xF1..=0xF3 => (4, (b & 0x07) as u32, 0x80, 0xBF),
        _ => return None,
    };
    let mut cp = init;
    for k in 1..len {
        let (l, h) = if k == 1 { (lo, hi) } else { (0x80, 0xBF) };
        match s.get(k) {
            Some(&c) if (l..=h).contains(&c) => cp = cp << 6 | (c & 0x3F) as u32,
            _ => return None,
        }
    }
    Some((cp, len))
}

/// Whether `c` is right-to-left (strong R or AL, by block) or a bidi
/// control: `unicode-bidi: plaintext` would set its paragraph's direction.
fn rtl(c: u32) -> bool {
    matches!(c,
        0x0590..=0x08FF
        | 0xFB1D..=0xFDFF
        | 0xFE70..=0xFEFF
        | 0x10800..=0x10FFF
        | 0x1E800..=0x1EFFF
        | 0x200E..=0x200F
        | 0x202A..=0x202E
        | 0x2066..=0x2069)
}

/// A text document, `raw`, lowered to its page in `room`; the map's length,
/// or `None` when it is refused (the diagnostics in `c`).
pub(crate) fn text(
    name: &[u8],
    raw: &[u8],
    room: Room,
    c: &mut C,
    map: &mut [u8],
) -> Option<usize> {
    let mut body = raw;
    if body.starts_with(&[0xEF, 0xBB, 0xBF]) {
        body = &body[3..];
    } else if body.starts_with(&[0xFF, 0xFE]) || body.starts_with(&[0xFE, 0xFF]) {
        refuse(
            c,
            name,
            1,
            1,
            b"a UTF-16 text document: Prism reads a text document as UTF-8",
            &[],
        );
        return None;
    }
    let mut p = Page {
        out: room.out,
        len: 0,
        over: false,
    };
    let mut m = Map {
        map,
        n: 0,
        from: 0,
        line: 1,
        col: 1,
    };
    p.put(TEXT_HEAD);
    // HTML drops a line feed just after `<pre>`, which the reference browser's text
    // document keeps: a comment first keeps it.
    if matches!(body.first(), Some(b'\n' | b'\r')) {
        p.put(b"<!---->");
    }
    let (mut line, mut col) = (1u32, 1u32);
    m.mark(p.len, (1, 1));
    let mut i = 0;
    while i < body.len() && !p.over {
        let Some((cp, n)) = utf8_at(&body[i..]) else {
            refuse(
                c,
                name,
                line,
                col,
                b"a byte that is not UTF-8: Prism reads a text document as UTF-8 \
                  (the reference browser would guess its encoding)",
                &[],
            );
            return None;
        };
        let control =
            (cp < 0x20 && !matches!(cp, 0x00 | 0x09 | 0x0A | 0x0D)) || (0x7F..=0x9F).contains(&cp);
        if control {
            refuse(
                c,
                name,
                line,
                col,
                b"a control character in a text document: the browser draws it as a box \
                  with its code, which Prism does not",
                &[],
            );
            return None;
        }
        if rtl(cp) {
            refuse(
                c,
                name,
                line,
                col,
                b"right-to-left text or a bidi control in a text document: the browser sets \
                  each paragraph's direction by its text (`unicode-bidi: plaintext`), \
                  which Prism does not",
                &[],
            );
            return None;
        }
        match cp {
            0x0A | 0x0D => {
                // CR LF, a lone CR and LF are one line feed.
                if cp == 0x0D && body.get(i + 1).copied() == Some(b'\n') {
                    i += 1;
                }
                p.put(b"&#10;");
                line += 1;
                col = 1;
                i += 1;
                m.mark(p.len, (line, col));
                continue;
            }
            // HTML's tokenizer reads NUL as U+FFFD.
            0x00 => p.put("\u{FFFD}".as_bytes()),
            0x26 => p.put(b"&amp;"),
            0x3C => p.put(b"&lt;"),
            _ => p.put(&body[i..i + n]),
        }
        col += 1;
        i += n;
    }
    p.put(TEXT_TAIL);
    if p.over {
        refuse(c, name, line, col, BOUND, &[]);
        c.bounded = true;
        return None;
    }
    *room.out_len = p.len;
    Some(m.n * front_page::ENTRY)
}

// --- XHTML -------------------------------------------------------------------

/// HTML's void elements: no content, no end tag.
const VOID: &[u8] = b"area,base,br,col,embed,hr,img,input,link,meta,source,track,wbr,param,\
keygen,basefont,bgsound,frame";
/// What HTML's parser reads otherwise than XML's tree has it: raw text
/// whose children it would not make, its other parsing modes, the
/// elements it renames or makes another namespace's. (An `iframe`'s raw
/// text is read alike where it holds only white space, which it draws
/// in neither.)
const REFUSED: &[u8] = b"noscript,template,frameset,frame,plaintext,xmp,noembed,\
noframes,image,svg,math,isindex";
/// A start tag that closes an open `p` (in button scope).
const P_CLOSERS: &[u8] = b"address,article,aside,blockquote,center,details,dialog,dir,div,dl,\
fieldset,figcaption,figure,footer,form,h1,h2,h3,h4,h5,h6,header,hgroup,hr,main,menu,nav,ol,p,\
pre,listing,search,section,summary,table,ul,li,dd,dt";
/// HTML's special elements (§13.2.4.2), which end a search for an `li`,
/// `dd` or `dt` to close.
const SPECIAL: &[u8] = b"address,applet,area,article,aside,base,basefont,bgsound,blockquote,\
body,br,button,caption,center,col,colgroup,dd,details,dir,div,dl,dt,embed,fieldset,figcaption,\
figure,footer,form,frame,frameset,h1,h2,h3,h4,h5,h6,head,header,hgroup,hr,html,iframe,img,\
input,keygen,li,link,listing,main,marquee,menu,meta,nav,noembed,noframes,noscript,object,ol,p,\
param,plaintext,pre,script,search,section,select,source,style,summary,table,tbody,td,template,\
textarea,tfoot,th,thead,title,tr,track,ul,wbr,xmp";
/// What ends button scope.
const SCOPE: &[u8] = b"applet,caption,html,table,td,th,marquee,object,template,button";
const HEAD_OK: &[u8] = b"title,base,link,meta,style,script";
const HEADINGS: &[u8] = b"h1,h2,h3,h4,h5,h6";
/// Each table part and the parents HTML's parser keeps it in.
const TABLE_PARTS: &[u8] = b"caption,colgroup,col,thead,tbody,tfoot,tr,td,th";
/// Elements whose content HTML's table modes read as table content.
const TABLEISH: &[u8] = b"table,thead,tbody,tfoot,tr,colgroup";
/// SVG's names with capitals, which HTML's parser gives back their case
/// (§13.2.6.5); any other capital it lowers.
const SVG_TAGS: &[u8] = b"altGlyph,altGlyphDef,altGlyphItem,animateColor,animateMotion,\
animateTransform,clipPath,feBlend,feColorMatrix,feComponentTransfer,feComposite,\
feConvolveMatrix,feDiffuseLighting,feDisplacementMap,feDistantLight,feDropShadow,feFlood,\
feFuncA,feFuncB,feFuncG,feFuncR,feGaussianBlur,feImage,feMerge,feMergeNode,feMorphology,\
feOffset,fePointLight,feSpecularLighting,feSpotLight,feTile,feTurbulence,foreignObject,\
glyphRef,linearGradient,radialGradient,textPath";
const SVG_ATTRS: &[u8] = b"attributeName,attributeType,baseFrequency,baseProfile,calcMode,\
clipPathUnits,diffuseConstant,edgeMode,filterUnits,glyphRef,gradientTransform,gradientUnits,\
kernelMatrix,kernelUnitLength,keyPoints,keySplines,keyTimes,lengthAdjust,limitingConeAngle,\
markerHeight,markerUnits,markerWidth,maskContentUnits,maskUnits,numOctaves,pathLength,\
patternContentUnits,patternTransform,patternUnits,pointsAtX,pointsAtY,pointsAtZ,preserveAlpha,\
preserveAspectRatio,primitiveUnits,refX,refY,repeatCount,repeatDur,requiredExtensions,\
requiredFeatures,specularConstant,specularExponent,spreadMethod,startOffset,stdDeviation,\
stitchTiles,surfaceScale,systemLanguage,tableValues,targetX,targetY,textLength,viewBox,\
viewTarget,xChannelSelector,yChannelSelector,zoomAndPan";
const XLINK_ATTRS: &[u8] = b"actuate,arcrole,href,role,show,title,type";
/// The attributes whose values HTML's selectors match without case
/// (Selectors 4 §6.3, HTML §4.16.2): kept lowercase on both sides.
const CI_ATTRS: &[u8] = b"accept,accept-charset,align,alink,axis,bgcolor,charset,checked,clear,\
codetype,color,compact,declare,defer,dir,direction,disabled,enctype,face,frame,hreflang,\
http-equiv,lang,language,link,media,method,multiple,nohref,noresize,noshade,nowrap,readonly,\
rel,rev,rules,scope,scrolling,selected,shape,target,text,type,valign,valuetype,vlink";

const DEPTH: usize = 128;
const NAME: usize = 24;

#[derive(Clone, Copy)]
struct Open {
    svg: bool,
    name: [u8; NAME],
    len: u8,
    /// Nothing written in it yet.
    fresh: bool,
    /// An SVG element written `<x/>`: its end event writes nothing.
    closed: bool,
}

const OPEN0: Open = Open {
    svg: false,
    name: [0; NAME],
    len: 0,
    fresh: true,
    closed: false,
};

impl Open {
    fn name(&self) -> &[u8] {
        &self.name[..self.len as usize]
    }

    fn is(&self, n: &[u8]) -> bool {
        !self.svg && self.name() == n
    }

    fn in_list(&self, list: &[u8]) -> bool {
        !self.svg && listed(list, self.name())
    }
}

/// A refusal: its place in the document, its message and what it names.
struct No {
    at: usize,
    msg: &'static [u8],
    detail: [u8; 64],
    dn: usize,
}

fn no(at: usize, msg: &'static [u8], detail: &[u8]) -> No {
    let mut d = [0u8; 64];
    let dn = detail.len().min(64);
    d[..dn].copy_from_slice(&detail[..dn]);
    No {
        at,
        msg,
        detail: d,
        dn,
    }
}

/// An XHTML document, `raw`, lowered to its page in `room`, the sheets it
/// links in `links`: the map's length, or `None` when it is refused (the
/// diagnostics in `c`).
pub(crate) fn xhtml(
    name: &[u8],
    raw: &[u8],
    room: Room,
    c: &mut C,
    map: &mut [u8],
    links: &mut Links,
) -> Option<usize> {
    let Room {
        doc,
        store,
        out,
        out_len,
    } = room;
    links.n = 0;
    let (d, enc) = match xml::decode(raw, doc) {
        Ok(x) => x,
        Err(e) => {
            refuse(c, name, e.line, e.column, e.msg, &[]);
            c.bounded |= e.fault == xml::Fault::Bound;
            return None;
        }
    };
    // A UTF-16 document's sheets: Prism does not say how they read.
    links.enc = match enc {
        xml::Encoding::Utf8 => super::encoding::E_UTF_8,
        xml::Encoding::Single => xml::declared_single(raw).unwrap_or(front_page::ENV_UNKNOWN),
        _ => front_page::ENV_UNKNOWN,
    };
    let mut p = Page {
        out,
        len: 0,
        over: false,
    };
    let mut m = Map {
        map,
        n: 0,
        from: 0,
        line: 1,
        col: 1,
    };
    let r = walk(d, enc, store, &mut p, &mut m, links);
    let stop = match r {
        Ok(()) if p.over => Some(no(d.len(), BOUND, &[])),
        Ok(()) => None,
        Err(Stop::No(n)) => Some(n),
        Err(Stop::Xml(e)) => {
            refuse(c, name, e.line, e.column, e.msg, &[]);
            c.bounded |= e.fault == xml::Fault::Bound;
            return None;
        }
    };
    if let Some(n) = stop {
        let (l, col) = xml::line_col(d, n.at);
        refuse(c, name, l, col, n.msg, &n.detail[..n.dn]);
        if *n.msg == *BOUND {
            c.bounded = true;
        }
        return None;
    }
    *out_len = p.len;
    Some(m.n * front_page::ENTRY)
}

/// Whether the reference browser reads its own copy of the XHTML and MathML entities
/// (`res/dtd/htmlmathml-f.ent`) for a document type declaring the public
/// identifier `id`: the reference engine's catalog,
/// matched with `id`'s white space normalised (§4.2.2). Measured against
/// The reference browser: no other identifier (HTML 4, SVG 1.1, XHTML Basic 1.1) and
/// no system identifier alone reads it.
fn known_dtd(id: &[u8]) -> bool {
    let mut b = [0u8; 64];
    let mut n = 0;
    for w in id
        .split(|&c| matches!(c, b' ' | b'\t' | b'\n' | b'\r'))
        .filter(|w| !w.is_empty())
    {
        let k = w.len() + usize::from(n > 0);
        if n + k > b.len() {
            return false;
        }
        if n > 0 {
            b[n] = b' ';
        }
        b[n + k - w.len()..n + k].copy_from_slice(w);
        n += k;
    }
    matches!(
        as_word(&b[..n]),
        "-//W3C//DTD XHTML 1.0 Transitional//EN"
            | "-//W3C//DTD XHTML 1.0 Strict//EN"
            | "-//W3C//DTD XHTML 1.0 Frameset//EN"
            | "-//W3C//DTD XHTML 1.1//EN"
            | "-//W3C//DTD XHTML Basic 1.0//EN"
            | "-//W3C//DTD XHTML 1.1 plus MathML 2.0//EN"
            | "-//W3C//DTD XHTML 1.1 plus MathML 2.0 plus SVG 1.1//EN"
            | "-//W3C//DTD MathML 2.0//EN"
            | "-//WAPFORUM//DTD XHTML Mobile 1.0//EN"
            | "-//WAPFORUM//DTD XHTML Mobile 1.1//EN"
            | "-//WAPFORUM//DTD XHTML Mobile 1.2//EN"
    )
}

/// An entity of `htmlmathml-f.ent`: its names and values are HTML's named
/// references ending in `;` (checked against the reference browser's copy: the same
/// 2,125, each the same one or two characters).
fn dtd_entity(n: &[u8]) -> Option<(u32, u32)> {
    super::entities::named(n).map(|(cp, second, _)| (cp, second))
}

enum Stop {
    No(No),
    Xml(xml::Error),
}

impl From<xml::Error> for Stop {
    fn from(e: xml::Error) -> Stop {
        Stop::Xml(e)
    }
}

fn fail(at: usize, msg: &'static [u8], detail: &[u8]) -> Result<(), Stop> {
    Err(Stop::No(no(at, msg, detail)))
}

#[allow(
    clippy::too_many_lines,
    reason = "doctypes' XHTML walk is one pass over the parser's events, each kind's rules where it is read"
)]
fn walk(
    d: &[u8],
    enc: xml::Encoding,
    store: xml::Store,
    p: &mut Page,
    m: &mut Map,
    links: &mut Links,
) -> Result<(), Stop> {
    let opts = xml::Options {
        encoding: enc,
        ..xml::Options::DEFAULT
    };
    let mut x = xml::Parser::new(d, store, opts);
    let mut stack = [OPEN0; DEPTH];
    let mut depth = 0usize;
    let mut svg_depth = 0usize;
    let mut seen_head = false;
    let mut seen_body = false;
    p.put(b"<!DOCTYPE html>");
    let (mut prev, mut catalog) = (0, false);
    loop {
        if catalog {
            x.read_external(dtd_entity);
            catalog = false;
        }
        if x.dropped_reference() {
            return fail(
                prev,
                b"an attribute value refers to an entity Prism does not read (external)",
                &[],
            );
        }
        let before = x.position().min(d.len());
        prev = before;
        let Some(ev) = x.next_event()? else {
            break;
        };
        match ev {
            Event::Doctype(t) => catalog = t.public.is_some_and(known_dtd),
            Event::Declaration { .. } | Event::Comment(_) => {}
            Event::Skipped(n) => {
                return fail(
                    before,
                    b"a reference to an entity Prism does not read (external): ",
                    n,
                );
            }
            Event::Pi { target, .. } => {
                if target.eq_ignore_ascii_case(b"xml-stylesheet") {
                    return fail(
                        before,
                        b"an `<?xml-stylesheet?>` in an XHTML document: the HTML page Prism \
                          lowers it to has none",
                        &[],
                    );
                }
            }
            Event::Start(el) => {
                let at = el.at;
                let local = el.name.local;
                let ns = el.name.ns;
                if ns_is(ns, MATHML_NS) {
                    return fail(at, b"MathML is not admitted: Prism draws no MathML", &[]);
                }
                let svg = ns_is(ns, SVG_NS);
                if !svg && !ns_is(ns, XHTML_NS) {
                    return fail(
                        at,
                        b"an element outside the XHTML and SVG namespaces, which HTML has no \
                          way to write: ",
                        el.name.raw,
                    );
                }
                if depth == DEPTH {
                    return fail(
                        at,
                        b"elements nested deeper than Prism's front end holds",
                        &[],
                    );
                }
                let parent = if depth > 0 { stack[depth - 1] } else { OPEN0 };
                if depth > 0 && parent.in_list(VOID) {
                    return fail(
                        at,
                        b"an element inside a void element, which HTML's parser closes at its \
                          start tag: ",
                        parent.name(),
                    );
                }
                if depth > 0
                    && (parent.is(b"style") || parent.is(b"script") || parent.is(b"iframe"))
                {
                    return fail(
                        at,
                        b"an element inside raw text, which HTML reads as text: ",
                        local,
                    );
                }
                if depth > 0 && (parent.is(b"title") || parent.is(b"textarea")) {
                    return fail(
                        at,
                        b"an element inside `title` or `textarea`, which HTML reads as text: ",
                        local,
                    );
                }
                let place = m.place(d, at);
                if svg_depth > 0 || svg {
                    if !svg {
                        return fail(
                            at,
                            b"an XHTML element inside SVG: HTML's parser would end the SVG \
                              before it or read it as SVG: ",
                            local,
                        );
                    }
                    if svg_depth == 0 && local != b"svg" {
                        return fail(at, b"an SVG element outside an `svg`: ", local);
                    }
                    if (has_upper(local) && !listed(SVG_TAGS, local)) || local.len() > NAME {
                        return fail(
                            at,
                            b"an SVG element whose name HTML's parser would lower: ",
                            local,
                        );
                    }
                    if depth == 0 {
                        return fail(at, b"an XHTML document's root is `html`", &[]);
                    }
                    m.mark(p.len, place);
                    p.put(b"<");
                    p.put(local);
                    for a in el.attrs() {
                        if a.xmlns {
                            continue;
                        }
                        let an = a.name.local;
                        if a.name.ns.is_none() {
                            if has_upper(an) && !listed(SVG_ATTRS, an) {
                                return fail(
                                    at,
                                    b"an SVG attribute whose name HTML's parser would lower: ",
                                    an,
                                );
                            }
                            p.put(b" ");
                        } else if ns_is(a.name.ns, XLINK_NS) && listed(XLINK_ATTRS, an) {
                            p.put(b" xlink:");
                        } else if ns_is(a.name.ns, XML_NS) && (an == b"space" || an == b"lang") {
                            p.put(b" xml:");
                        } else {
                            return fail(
                                at,
                                b"an attribute in a namespace HTML's parser does not give it: ",
                                a.name.raw,
                            );
                        }
                        p.put(an);
                        p.put(b"=");
                        p.value(a.value);
                    }
                    p.put(if el.empty { b"/>" } else { b">" });
                    if depth > 0 {
                        stack[depth - 1].fresh = false;
                    }
                    // Open until its end event, which `<x/>` has at once.
                    let mut o = OPEN0;
                    o.svg = true;
                    o.closed = el.empty;
                    let n = local.len().min(NAME);
                    o.name[..n].copy_from_slice(&local[..n]);
                    o.len = n as u8;
                    stack[depth] = o;
                    depth += 1;
                    svg_depth += 1;
                    continue;
                }
                // An XHTML element.
                if has_upper(local) {
                    return fail(
                        at,
                        b"an XHTML element named with a capital letter, which HTML's parser \
                          would lower: ",
                        local,
                    );
                }
                if listed(REFUSED, local) {
                    return fail(
                        at,
                        b"an XHTML element HTML's parser reads otherwise (another mode, name \
                          or namespace): ",
                        local,
                    );
                }
                check_place(&stack[..depth], local, at, &mut seen_head, &mut seen_body)?;
                m.mark(p.len, place);
                p.put(b"<");
                p.put(local);
                let mut stylesheet = false;
                let mut href: &[u8] = &[];
                for a in el.attrs() {
                    if a.xmlns {
                        continue;
                    }
                    let an = a.name.local;
                    if a.name.ns.is_some() {
                        return fail(
                            at,
                            b"an XHTML element's attribute in a namespace (`xml:lang`, ...), \
                              which HTML has no way to write: ",
                            a.name.raw,
                        );
                    }
                    if has_upper(an) {
                        return fail(
                            at,
                            b"an XHTML attribute named with a capital letter, which HTML's \
                              parser would lower: ",
                            an,
                        );
                    }
                    // A value's case (`lang="en-US"`), which HTML's attribute
                    // selectors match without and XML's with, is kept: the
                    // compiler admits no attribute selector.
                    if local == b"link" && an == b"rel" {
                        stylesheet = a
                            .value
                            .split(|c| matches!(c, b' ' | b'\t' | b'\n' | b'\r' | 0x0C))
                            .any(|t| t.eq_ignore_ascii_case(b"stylesheet"));
                    }
                    if local == b"link" && an == b"href" {
                        href = a.value;
                    }
                    p.put(b" ");
                    p.put(an);
                    p.put(b"=");
                    p.value(a.value);
                }
                p.put(b">");
                if stylesheet && !href.is_empty() {
                    if links.n == MAX_LINKS || href.len() > PATH {
                        return fail(at, b"more linked sheets than Prism's front end reads", &[]);
                    }
                    let k = links.n;
                    links.href[k][..href.len()].copy_from_slice(href);
                    links.len[k] = href.len();
                    links.at[k] = place;
                    links.n += 1;
                }
                if depth > 0 {
                    stack[depth - 1].fresh = false;
                }
                // Open until its end event (`<div/>` has one at once): HTML
                // closes an element only with its end tag, a void one at
                // its start.
                if local.len() > NAME {
                    return fail(
                        at,
                        b"an XHTML element's name longer than Prism's front end holds: ",
                        local,
                    );
                }
                let mut o = OPEN0;
                o.name[..local.len()].copy_from_slice(local);
                o.len = local.len() as u8;
                stack[depth] = o;
                depth += 1;
            }
            Event::End(_) => {
                if depth == 0 {
                    continue;
                }
                depth -= 1;
                let o = stack[depth];
                if o.svg {
                    svg_depth -= 1;
                    if !o.closed {
                        p.put(b"</");
                        p.put(o.name());
                        p.put(b">");
                    }
                    continue;
                }
                if !listed(VOID, o.name()) {
                    p.put(b"</");
                    p.put(o.name());
                    p.put(b">");
                }
            }
            Event::Text(t) | Event::CData(t) => {
                if depth == 0 {
                    continue;
                }
                let o = stack[depth - 1];
                let ws = t.iter().all(|c| matches!(c, b' ' | b'\t' | b'\n' | b'\r'));
                if o.svg {
                    stack[depth - 1].fresh = false;
                    p.text(t);
                    continue;
                }
                if o.is(b"html") {
                    if !ws {
                        return fail(
                            before,
                            b"text in `html`, which HTML's parser moves into `body`",
                            &[],
                        );
                    }
                    continue;
                }
                if o.in_list(VOID) || o.is(b"iframe") && !ws {
                    return fail(
                        before,
                        b"text inside a void element or an `iframe`: ",
                        o.name(),
                    );
                }
                if o.is(b"head") && !ws {
                    return fail(
                        before,
                        b"text in `head`, which HTML's parser moves into `body`",
                        &[],
                    );
                }
                if o.in_list(TABLEISH) && !ws {
                    return fail(
                        before,
                        b"text in a table's structure, which HTML's parser moves out of the table: in ",
                        o.name(),
                    );
                }
                if o.is(b"style") || o.is(b"script") {
                    if contains_ci(t, b"</style") || contains_ci(t, b"</script") {
                        return fail(before, b"raw text holding its own end tag: ", o.name());
                    }
                    if o.is(b"style") {
                        if let Some((k, msg)) = sheet_case(t) {
                            return fail((before + k).min(d.len()), msg, &[]);
                        }
                    }
                    // A line feed is a space to CSS (a string ends at
                    // either); a script keeps its own.
                    if o.is(b"style") {
                        for &c in t {
                            p.put(&[if c == b'\n' { b' ' } else { c }]);
                        }
                    } else {
                        p.put(t);
                    }
                    stack[depth - 1].fresh = false;
                    continue;
                }
                if o.fresh && t.first().copied() == Some(b'\n') {
                    if o.is(b"textarea") {
                        return fail(
                            before,
                            b"a `textarea` starting with a line feed, which HTML's parser drops",
                            &[],
                        );
                    }
                    if o.is(b"pre") || o.is(b"listing") {
                        // HTML drops a line feed just after the start tag;
                        // a comment first keeps it.
                        p.put(b"<!---->");
                    }
                }
                stack[depth - 1].fresh = false;
                p.text(t);
            }
        }
        if p.over {
            return Ok(());
        }
    }
    if !seen_body {
        return fail(
            d.len(),
            b"an XHTML document with no `body`: HTML's parser would make one",
            &[],
        );
    }
    Ok(())
}

fn contains_ci(s: &[u8], pat: &[u8]) -> bool {
    s.len() >= pat.len() && s.windows(pat.len()).any(|w| w.eq_ignore_ascii_case(pat))
}

/// Whether XHTML element `local`, a child of `stack`'s top, stands where
/// HTML's parser leaves the element it makes.
fn check_place(
    stack: &[Open],
    local: &[u8],
    at: usize,
    seen_head: &mut bool,
    seen_body: &mut bool,
) -> Result<(), Stop> {
    let depth = stack.len();
    if depth == 0 {
        if local != b"html" {
            return fail(
                at,
                b"an XHTML document's root is `html` in the XHTML namespace",
                &[],
            );
        }
        return Ok(());
    }
    let parent = stack[depth - 1];
    if parent.is(b"html") {
        if local == b"head" && !*seen_head && !*seen_body {
            *seen_head = true;
            return Ok(());
        }
        if local == b"body" && *seen_head && !*seen_body {
            *seen_body = true;
            return Ok(());
        }
        return fail(
            at,
            b"`html` holds its `head`, then its `body`, and nothing else, as HTML's parser \
              makes it: ",
            local,
        );
    }
    if matches!(as_word(local), "html" | "head" | "body") {
        return fail(
            at,
            b"an `html`, `head` or `body` inside another element: ",
            local,
        );
    }
    if parent.is(b"head") {
        if !listed(HEAD_OK, local) {
            return fail(
                at,
                b"in `head`, HTML's parser keeps only title, base, link, meta, style and \
                  script: ",
                local,
            );
        }
        return Ok(());
    }
    // A start tag that closes an open `p`.
    if listed(P_CLOSERS, local) {
        for o in stack.iter().rev() {
            if o.is(b"p") {
                return fail(at, b"HTML's parser closes the open `p` before ", local);
            }
            if o.in_list(SCOPE) {
                break;
            }
        }
    }
    // `li`, `dd`, `dt`: one closes an open one it would find.
    if matches!(as_word(local), "li" | "dd" | "dt") {
        for o in stack.iter().rev() {
            let hit = if local == b"li" {
                o.is(b"li")
            } else {
                o.is(b"dd") || o.is(b"dt")
            };
            if hit {
                return fail(
                    at,
                    b"HTML's parser closes the open list item before ",
                    local,
                );
            }
            if o.in_list(SPECIAL) && !(o.is(b"address") || o.is(b"div") || o.is(b"p")) {
                break;
            }
        }
    }
    if listed(HEADINGS, local) && parent.in_list(HEADINGS) {
        return fail(
            at,
            b"a heading in a heading, which HTML's parser closes: ",
            local,
        );
    }
    if matches!(as_word(local), "a" | "nobr" | "form" | "button")
        && stack.iter().any(|o| o.is(local))
    {
        return fail(
            at,
            b"an element inside one of its own name, which HTML's parser closes (or, a \
              `form`, drops): ",
            local,
        );
    }
    if (local == b"option" || local == b"optgroup")
        && (parent.is(b"option") || (local == b"optgroup" && parent.is(b"optgroup")))
    {
        return fail(
            at,
            b"an option in an option, which HTML's parser closes: ",
            local,
        );
    }
    // Tables, as HTML's table modes keep them, and where CSS's anonymous
    // table boxes stand for what they would insert (the compiler makes
    // those for an XHTML page: `front_page.rs` `XML_TABLES`).
    let ok_in = |parents: &[u8]| listed(parents, parent.name()) && !parent.svg;
    let placed = match as_word(local) {
        "caption" | "colgroup" | "thead" | "tbody" | "tfoot" => ok_in(b"table"),
        "col" => ok_in(b"colgroup,table"),
        "tr" => ok_in(b"table,thead,tbody,tfoot"),
        "td" | "th" => ok_in(b"table,thead,tbody,tfoot,tr"),
        _ => true,
    };
    if !placed && listed(TABLE_PARTS, local) {
        return fail(
            at,
            b"a table part where HTML's parser does not keep it (it adds, moves or drops one): ",
            local,
        );
    }
    if parent.in_list(TABLEISH)
        && !listed(TABLE_PARTS, local)
        && local != b"script"
        && local != b"style"
    {
        return fail(
            at,
            b"an element in a table's structure, which HTML's parser moves out of the table: ",
            local,
        );
    }
    if parent.is(b"select") && !matches!(as_word(local), "option" | "optgroup" | "hr" | "script") {
        return fail(
            at,
            b"an element in a `select` that HTML's parser drops or moves: ",
            local,
        );
    }
    Ok(())
}

// --- Sheets ------------------------------------------------------------------

/// Whether a sheet's selectors match as they would in XHTML: a type or
/// attribute name with a capital, or a value with one for an attribute
/// HTML matches without case, would match otherwise in HTML. `None`, or
/// the offset in `css` of the first that would not and what it is.
pub fn sheet_case(css: &[u8]) -> Option<(usize, &'static [u8])> {
    let n = css.len();
    let mut i = 0;
    // Brace depth; the depths at which a block holds declarations.
    let mut depth = 0usize;
    let mut decl_at = [false; 32];
    let mut prelude = 0usize;
    while i < n {
        let c = css[i];
        if css[i..].starts_with(b"/*") {
            i = css[i + 2..]
                .windows(2)
                .position(|w| w == b"*/")
                .map_or(n, |k| i + 2 + k + 2);
            continue;
        }
        if c == b'"' || c == b'\'' {
            i = skip_string(css, i);
            continue;
        }
        let in_decls = depth > 0 && decl_at[depth.min(31)];
        match c {
            b'{' => {
                let pre = &css[prelude..i];
                let at_rule = trim_ws(pre).first().copied() == Some(b'@');
                if !in_decls && !at_rule {
                    if let Some(r) = selector_case(css, prelude, i) {
                        return Some(r);
                    }
                }
                if !in_decls && at_rule && contains_ci(pre, b"@import") {
                    return Some((prelude, b"an `@import` in an XHTML document's sheet"));
                }
                let t = trim_ws(pre);
                let group = at_rule
                    && GROUP_RULES
                        .split(|&c| c == b',')
                        .any(|k| t.len() >= k.len() && t[..k.len()].eq_ignore_ascii_case(k));
                depth += 1;
                decl_at[depth.min(31)] = in_decls || !group;
                prelude = i + 1;
            }
            b'}' => {
                depth = depth.saturating_sub(1);
                prelude = i + 1;
            }
            b';' if !in_decls => {
                if contains_ci(&css[prelude..i], b"@import") {
                    return Some((prelude, b"an `@import` in an XHTML document's sheet"));
                }
                prelude = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// At-rules whose block holds rules, not declarations.
const GROUP_RULES: &[u8] = b"@media,@supports,@layer,@container,@document,@scope,@-moz-document";

fn trim_ws(mut s: &[u8]) -> &[u8] {
    while let [b' ' | b'\t' | b'\n' | b'\r' | 0x0C, rest @ ..] = s {
        s = rest;
    }
    s
}

fn skip_string(css: &[u8], i: usize) -> usize {
    let q = css[i];
    let mut k = i + 1;
    while k < css.len() && css[k] != q && css[k] != b'\n' {
        if css[k] == b'\\' {
            k += 1;
        }
        k += 1;
    }
    (k + 1).min(css.len())
}

fn ident_char(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'-' || c == b'_' || c == b'\\' || c >= 0x80
}

/// A selector list, `css[a..b]`: its first name that matches by case
/// otherwise in HTML (above).
fn selector_case(css: &[u8], a: usize, b: usize) -> Option<(usize, &'static [u8])> {
    let mut i = a;
    let mut prev = b' ';
    while i < b {
        let c = css[i];
        if css[i..b].starts_with(b"/*") {
            i = css[i + 2..b]
                .windows(2)
                .position(|w| w == b"*/")
                .map_or(b, |k| i + 2 + k + 2);
            continue;
        }
        if c == b'[' {
            // `[name op value flags]`.
            let end = css[i..b]
                .iter()
                .position(|&c| c == b']')
                .map_or(b, |k| i + k);
            let inner = trim_ws(&css[i + 1..end]);
            let nl = inner
                .iter()
                .position(|&c| !ident_char(c))
                .unwrap_or(inner.len());
            let an = &inner[..nl];
            if has_upper(an) {
                return Some((
                    i,
                    b"an attribute selector naming an attribute with a capital letter",
                ));
            }
            if listed_ci(CI_ATTRS, an) {
                let rest = &inner[nl..];
                let flagged = rest
                    .iter()
                    .rposition(|&c| !matches!(c, b' ' | b'\t' | b'\n'))
                    .is_some_and(|k| {
                        matches!(rest[k], b's' | b'S' | b'i' | b'I')
                            && k > 0
                            && matches!(rest[k - 1], b' ' | b'\t' | b'\n' | b'"' | b'\'')
                    });
                if has_upper(rest) && !flagged {
                    return Some((
                        i,
                        b"an attribute selector's value with a capital letter, which HTML \
                          matches without case",
                    ));
                }
            }
            i = end + 1;
            prev = b']';
            continue;
        }
        if c == b'"' || c == b'\'' {
            i = skip_string(css, i);
            continue;
        }
        if ident_char(c) && !c.is_ascii_digit() && !ident_char(prev) {
            let s = i;
            while i < b && ident_char(css[i]) {
                i += 1;
            }
            let word = &css[s..i];
            // A type selector: not a class, id, pseudo-class or function
            // name, nor a number's unit.
            let typed =
                !matches!(prev, b'.' | b'#' | b':' | b'%') && css.get(i).copied() != Some(b'(');
            if typed && has_upper(word) {
                return Some((
                    s,
                    b"a type selector with a capital letter, which HTML matches without case",
                ));
            }
            prev = css[i - 1];
            continue;
        }
        prev = c;
        i += 1;
    }
    None
}
