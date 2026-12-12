//! The HTML input stream (HTML §13.2.3): a document's bytes become the
//! UTF-8 the compiler reads. The document front end (`prism_svgdoc`, in
//! front of the compiler on its `front` input) does it for every HTML
//! document, before the compiler sees it, and hands the compiler the text
//! and what it found (`front_page.rs` `TEXT`); the parser conformance
//! fixtures do it in place. The compiler keeps only the tree builder's
//! part, a `<meta>` it inserts while the encoding is tentative
//! (`prism_compile/input.rs`), which reads [`meta_charset`] here.
//!
//! - **Encoding** (§13.2.3.1, the Encoding Standard): a byte order mark
//!   (UTF-8, UTF-16BE, UTF-16LE), else the prescan of the first 1,024
//!   bytes for `<meta charset>` or `<meta http-equiv=content-type
//!   content="...charset=...">` (§13.2.3.2), labels read by the Encoding
//!   Standard's table (`encoding.rs`). A document with neither is read as
//!   the reference browser reads a file with neither, as UTF-8 when all of it is UTF-8;
//!   one that is not is read in the encoding a `<meta>` further on names
//!   (the tree builder would change to it, §13.2.6.4.4; the tree must
//!   then hold that `<meta>`), else refused at its first byte that is not
//!   UTF-8 (the encoding the reference browser would then guess is its detector's, not
//!   the standard's). Until a `<meta>` the tree builder meets makes it
//!   certain, the encoding is tentative: a `<meta>` naming another one
//!   changes it where the document reads the same in both (all ASCII),
//!   and is refused where it would be read again differently.
//! - **Decoding** by the standard's decoders, errors as U+FFFD: UTF-8
//!   (one U+FFFD a maximal subpart), UTF-16BE and LE, the single-byte
//!   encodings, x-user-defined, replacement. The multi-byte legacy
//!   encodings (gb18030 and GBK, Big5, EUC-JP, ISO-2022-JP, Shift_JIS,
//!   EUC-KR) are decoded where they are ASCII, and Shift_JIS where it
//!   needs no index; any other byte is refused where it stands, Prism
//!   carrying none of their indexes (`multi_byte`).
//! - **Preprocessing** (§13.2.3.5): CR LF and lone CR become LF. U+0000 is
//!   the tokenizer's to handle by its state (`decode` in the compiler's
//!   `compile.rs`): U+FFFD in tag and attribute names and values, RCDATA
//!   and RAWTEXT, dropped from text by the tree builder, U+FFFD in
//!   foreign content.
//!
//! Mounted beside `encoding` (`super::encoding`); names nothing else.

use super::encoding::{self as enc, *};
use super::word::as_word;

/// How a document's encoding was found.
pub const BY_BOM: u8 = 1;
pub const BY_META: u8 = 2;
/// Neither: all of it is UTF-8.
pub const BY_CONTENT: u8 = 3;
/// The transport's: the `charset` of the `Content-Type` it was served
/// with (§13.2.3.2 step 3), certain.
pub const BY_HTTP: u8 = 4;

/// The bytes the prescan reads (§13.2.3.2).
const PRESCAN: usize = 1024;

/// What reading a document found, as the tree builder starts with it:
/// its encoding (`E_*`; 0 and `by` 0 where none was settled), how it was
/// found (`BY_*`), whether its bytes are all ASCII, whether the encoding
/// is tentative (a `<meta>` may change it) and whether a `<meta>` past
/// the prescan chose it (the tree must then hold it).
#[derive(Clone, Copy, Default)]
pub struct Found {
    pub enc: u8,
    pub by: u8,
    pub ascii: bool,
    pub tentative: bool,
    pub late: bool,
}

impl Found {
    /// `ascii`, `tentative` and `late` as bits, for a verdict's header.
    pub fn flags(&self) -> u8 {
        self.ascii as u8 | (self.tentative as u8) << 1 | (self.late as u8) << 2
    }

    pub fn from_bits(enc: u8, by: u8, flags: u8) -> Found {
        Found {
            enc,
            by,
            ascii: flags & 1 != 0,
            tentative: flags & 2 != 0,
            late: flags & 4 != 0,
        }
    }
}

/// Why a document is refused: at an offset in its bytes.
pub enum Refused {
    /// A byte that is not UTF-8 where nothing declares an encoding.
    Undeclared(usize),
    /// A byte the encoding's decoder is refused at, and why (after the
    /// encoding's name).
    At(usize, u8, &'static [u8]),
    /// The document, decoded, does not fit the room it has: a bound.
    Full,
}

impl Refused {
    /// The offset in the document's bytes it is refused at.
    pub fn at(&self) -> usize {
        match *self {
            Refused::Undeclared(k) | Refused::At(k, _, _) => k,
            Refused::Full => 0,
        }
    }

    /// Whether it is a bound (of room), not of meaning.
    pub fn bounded(&self) -> bool {
        matches!(self, Refused::Full)
    }

    /// The diagnostic's message, after `file:line:col: error: `, with its
    /// newline, in parts.
    pub fn message(&self, mut put: impl FnMut(&[u8])) {
        match *self {
            Refused::Undeclared(_) => put(msg!(b"this byte is not UTF-8, and the document declares no encoding (no byte order mark or `<meta charset>`): declare it")),
            Refused::At(_, e, what) => {
                put(b"a character in ");
                put(enc::name(e));
                put(what);
            }
            Refused::Full => put(msg!(b"the document, decoded, does not fit the compiler's memory")),
        }
        put(b"\n");
    }
}

/// Read the document `buf[..len]` as the input stream does: decoded to
/// UTF-8 and preprocessed, in place at the start of `buf` (whose length is
/// the room it may take; a decode writes past `len` first, as the compiler
/// did in its own memory). What it found, and the text's new length or
/// why it is refused (`buf[..len]` then as it was).
pub fn read(buf: &mut [u8], len: usize) -> (Found, Result<usize, Refused>) {
    let src = &buf[..len];
    let (e, by, bom) = if src.starts_with(b"\xEF\xBB\xBF") {
        (E_UTF_8, BY_BOM, 3)
    } else if src.starts_with(b"\xFE\xFF") {
        (E_UTF_16BE, BY_BOM, 2)
    } else if src.starts_with(b"\xFF\xFE") {
        (E_UTF_16LE, BY_BOM, 2)
    } else if let Some(e) = prescan(&src[..src.len().min(PRESCAN)]) {
        (e, BY_META, 0)
    } else {
        (E_UTF_8, BY_CONTENT, 0)
    };
    let mut found = Found {
        ascii: src.iter().all(|&c| c < 0x80),
        tentative: by != BY_BOM,
        ..Found::default()
    };
    let (mut e, mut by) = (e, by);
    if e == E_UTF_8 {
        // UTF-8 that is all UTF-8 needs no decoding.
        let at = invalid_utf8(&src[bom..]).map(|k| k + bom);
        if let Some(k) = at.filter(|_| by == BY_CONTENT) {
            // Not UTF-8 and nothing in the first 1,024 bytes says what it
            // is: a `<meta>` further on, which the tree builder would
            // change the encoding to (§13.2.6.4.4), or a refusal.
            let Some(m) = prescan(src).filter(|&m| m != E_UTF_8) else {
                return (found, Err(Refused::Undeclared(k)));
            };
            (e, by) = (m, BY_META);
            found.late = true;
        } else if at.is_none() {
            found.enc = e;
            found.by = by;
            move_within(buf, bom, len, 0);
            return (found, Ok(preprocess(&mut buf[..len - bom])));
        }
    }
    found.enc = e;
    found.by = by;
    // (`split_at_mut` would panic with a message, which a PIC module
    // cannot hold.)
    let Some((head, tail)) = buf.split_at_mut_checked(len) else {
        return (found, Err(Refused::Full));
    };
    let mut out = Out { d: tail, n: 0 };
    match decode(e, &head[bom..], &mut out) {
        Ok(()) => {
            let n = out.n;
            move_within(buf, len, len + n, 0);
            (found, Ok(preprocess(&mut buf[..n])))
        }
        Err(Stop::At(k, what)) => (found, Err(Refused::At(bom + k, e, what))),
        Err(Stop::Full) => (found, Err(Refused::Full)),
    }
}

/// [`read`] for a document its transport says is in encoding `e` (the
/// `charset` of its `Content-Type`): the byte order mark still wins
/// (§13.2.3.2 step 1), else it is read in `e`, certain, with no prescan.
pub fn read_in(buf: &mut [u8], len: usize, e: u8) -> (Found, Result<usize, Refused>) {
    let src = &buf[..len];
    if src.starts_with(b"\xEF\xBB\xBF")
        || src.starts_with(b"\xFE\xFF")
        || src.starts_with(b"\xFF\xFE")
    {
        return read(buf, len);
    }
    let found = Found {
        enc: e,
        by: BY_HTTP,
        ascii: src.iter().all(|&c| c < 0x80),
        ..Found::default()
    };
    match decode_to(buf, 0, len, e) {
        Ok(n) => (found, Ok(preprocess(&mut buf[..n]))),
        Err(r) => (found, Err(r)),
    }
}

/// `buf[from..len]`, bytes in encoding `e` with no byte order mark,
/// decoded to UTF-8 at the start of `buf` (whose length is the room it
/// may take), as [`read`] decodes a document once its encoding is known:
/// the text's length, or why it is refused (`buf[..len]` then as it was;
/// an offset from the start of `buf`). Not preprocessed.
pub fn decode_to(buf: &mut [u8], from: usize, len: usize, e: u8) -> Result<usize, Refused> {
    if e == E_UTF_8 && invalid_utf8(&buf[from..len]).is_none() {
        move_within(buf, from, len, 0);
        return Ok(len - from);
    }
    let Some((head, tail)) = buf.split_at_mut_checked(len) else {
        return Err(Refused::Full);
    };
    let mut out = Out { d: tail, n: 0 };
    match decode(e, &head[from..], &mut out) {
        Ok(()) => {
            let n = out.n;
            move_within(buf, len, len + n, 0);
            Ok(n)
        }
        Err(Stop::At(k, what)) => Err(Refused::At(from + k, e, what)),
        Err(Stop::Full) => Err(Refused::Full),
    }
}

/// The input stream's preprocessing (§13.2.3.5) of `b`, in place: CR LF
/// and CR become LF. Its new length.
pub fn preprocess(b: &mut [u8]) -> usize {
    let n = b.len();
    let mut w = 0;
    let mut r = 0;
    while r < n {
        let c = b[r];
        r += 1;
        if c == b'\r' {
            b[w] = b'\n';
            if r < n && b[r] == b'\n' {
                r += 1;
            }
        } else {
            b[w] = c;
        }
        w += 1;
    }
    w
}

/// `m[from..to]` moved to start at `dest`, as `copy_within` does (whose
/// panic message would be a table of pointers in a PIC module).
pub fn move_within(m: &mut [u8], from: usize, to: usize, dest: usize) {
    if dest <= from {
        for k in 0..to.saturating_sub(from) {
            m[dest + k] = m[from + k];
        }
    } else {
        for k in (0..to.saturating_sub(from)).rev() {
            m[dest + k] = m[from + k];
        }
    }
}

/// Why a decode stopped: at a byte it refuses (an offset in the source and
/// what), or out of room.
enum Stop {
    At(usize, &'static [u8]),
    Full,
}

/// Decoded UTF-8 being written.
struct Out<'a> {
    d: &'a mut [u8],
    n: usize,
}

impl Out<'_> {
    fn cp(&mut self, c: u32) -> Result<(), Stop> {
        let mut b = [0u8; 4];
        let k = utf8_put(c, &mut b);
        if self.n + k > self.d.len() {
            return Err(Stop::Full);
        }
        self.d[self.n..self.n + k].copy_from_slice(&b[..k]);
        self.n += k;
        Ok(())
    }
}

/// `cp` as UTF-8 in `out`: its length.
fn utf8_put(cp: u32, out: &mut [u8; 4]) -> usize {
    if cp < 0x80 {
        out[0] = cp as u8;
        1
    } else if cp < 0x800 {
        out[0] = 0xC0 | (cp >> 6) as u8;
        out[1] = 0x80 | (cp & 0x3F) as u8;
        2
    } else if cp < 0x10000 {
        out[0] = 0xE0 | (cp >> 12) as u8;
        out[1] = 0x80 | ((cp >> 6) & 0x3F) as u8;
        out[2] = 0x80 | (cp & 0x3F) as u8;
        3
    } else {
        out[0] = 0xF0 | (cp >> 18) as u8;
        out[1] = 0x80 | ((cp >> 12) & 0x3F) as u8;
        out[2] = 0x80 | ((cp >> 6) & 0x3F) as u8;
        out[3] = 0x80 | (cp & 0x3F) as u8;
        4
    }
}

/// The UTF-8 decoder's next code point in `s` (not empty) and the bytes
/// it takes: U+FFFD for each maximal subpart of an ill-formed sequence
/// (Encoding Standard, as `shape::utf8`).
fn utf8_at(s: &[u8]) -> (u32, usize) {
    let b = s[0];
    // The length, the lead byte's bits, and the range the second byte
    // must be in.
    let (len, init, lo, hi) = match b {
        0x00..=0x7F => return (b as u32, 1),
        0xC2..=0xDF => (2, (b & 0x1F) as u32, 0x80, 0xBF),
        0xE0 => (3, 0, 0xA0, 0xBF),
        0xED => (3, 0x0D, 0x80, 0x9F),
        0xE1..=0xEF => (3, (b & 0x0F) as u32, 0x80, 0xBF),
        0xF0 => (4, 0, 0x90, 0xBF),
        0xF4 => (4, 4, 0x80, 0x8F),
        0xF1..=0xF3 => (4, (b & 0x07) as u32, 0x80, 0xBF),
        _ => return (0xFFFD, 1),
    };
    let mut cp = init;
    for k in 1..len {
        let (l, h) = if k == 1 { (lo, hi) } else { (0x80, 0xBF) };
        match s.get(k) {
            Some(&c) if (l..=h).contains(&c) => cp = cp << 6 | (c & 0x3F) as u32,
            _ => return (0xFFFD, k),
        }
    }
    (cp, len)
}

/// ASCII white space. (Not `slice::contains`, which is `memchr`, which a
/// module does not link.)
fn ws(c: u8) -> bool {
    matches!(c, b'\t' | b'\n' | 0x0C | b'\r' | b' ')
}

/// Where `s` first is not UTF-8.
fn invalid_utf8(s: &[u8]) -> Option<usize> {
    let mut i = 0;
    while i < s.len() {
        if s[i] < 0x80 {
            i += 1;
            continue;
        }
        let (c, k) = utf8_at(&s[i..]);
        if c == 0xFFFD && !s[i..].starts_with("\u{FFFD}".as_bytes()) {
            return Some(i);
        }
        i += k;
    }
    None
}

/// Decode `s` from encoding `e` (no byte order mark) into `out` (Encoding
/// Standard, its decoders in replacement mode).
fn decode(e: u8, s: &[u8], out: &mut Out) -> Result<(), Stop> {
    const FFFD: u32 = 0xFFFD;
    let n = s.len();
    let mut i = 0;
    if e == E_UTF_8 {
        while i < n {
            let (c, k) = utf8_at(&s[i..]);
            out.cp(c)?;
            i += k;
        }
    } else if enc::single(e) {
        for &b in s {
            out.cp(single_byte(e, b).unwrap_or(FFFD))?;
        }
    } else if e == E_X_USER_DEFINED {
        for &b in s {
            out.cp(if b < 0x80 {
                b as u32
            } else {
                0xF780 + b as u32 - 0x80
            })?;
        }
    } else if e == E_REPLACEMENT {
        if n > 0 {
            out.cp(FFFD)?;
        }
    } else if e == E_UTF_16BE || e == E_UTF_16LE {
        let be = e == E_UTF_16BE;
        let mut lead: Option<u32> = None;
        while i + 1 < n {
            let (x, y) = (s[i] as u32, s[i + 1] as u32);
            let u = if be { x << 8 | y } else { y << 8 | x };
            i += 2;
            if let Some(l) = lead.take() {
                if (0xDC00..0xE000).contains(&u) {
                    out.cp(0x10000 + ((l - 0xD800) << 10) + (u - 0xDC00))?;
                    continue;
                }
                // The unit is read again.
                out.cp(FFFD)?;
                i -= 2;
                continue;
            }
            if (0xD800..0xDC00).contains(&u) {
                lead = Some(u);
            } else if (0xDC00..0xE000).contains(&u) {
                out.cp(FFFD)?;
            } else {
                out.cp(u)?;
            }
        }
        // A lone byte or a lead surrogate at the end: one error.
        if i < n || lead.is_some() {
            out.cp(FFFD)?;
        }
    } else {
        multi_byte(e, s, out)?;
    }
    Ok(())
}

/// What a refusal of a byte needing a multi-byte decoder says, after the
/// encoding's name.
const NO_INDEX: &[u8] = msg!(
    b" that Prism does not decode (only ASCII, and Shift_JIS's one-byte \
      characters and user-defined area): save the document as UTF-8"
);

/// The multi-byte decoders (gb18030 and GBK, Big5, EUC-JP, ISO-2022-JP,
/// Shift_JIS, EUC-KR) where they need no index: ASCII, and Shift_JIS's
/// one-byte characters, user-defined area and errors (U+FFFD). Any other
/// byte is refused where it stands, as is ISO-2022-JP's escape (and its
/// shifts, errors the decoder would make U+FFFD).
fn multi_byte(e: u8, s: &[u8], out: &mut Out) -> Result<(), Stop> {
    const FFFD: u32 = 0xFFFD;
    let sjis = e == E_SHIFT_JIS;
    let mut i = 0;
    while i < s.len() {
        let b = s[i];
        if b < 0x80 && !(e == E_ISO_2022_JP && matches!(b, 0x0E | 0x0F | 0x1B)) {
            out.cp(b as u32)?;
        } else if !sjis {
            return Err(Stop::At(i, NO_INDEX));
        } else if b == 0x80 || (0xA1..=0xDF).contains(&b) {
            out.cp(if b == 0x80 {
                0x80
            } else {
                0xFF61 - 0xA1 + b as u32
            })?;
        } else if !matches!(b, 0x81..=0x9F | 0xE0..=0xFC) {
            out.cp(FFFD)?;
        } else if let Some(&t) = s.get(i + 1) {
            // Shift_JIS: a lead byte and its trail.
            if !matches!(t, 0x40..=0x7E | 0x80..=0xFC) {
                // No pointer: an error, and an ASCII trail read again.
                out.cp(FFFD)?;
                i += (t >= 0x80) as usize;
            } else {
                let p = (b as u32 - if b < 0xA0 { 0x81 } else { 0xC1 }) * 188 + t as u32
                    - if t < 0x7F { 0x40 } else { 0x41 };
                if !(8836..=10715).contains(&p) {
                    return Err(Stop::At(i, NO_INDEX));
                }
                out.cp(0xE000 - 8836 + p)?;
                i += 1;
            }
        } else {
            // A lead byte at the end.
            out.cp(FFFD)?;
        }
        i += 1;
    }
    Ok(())
}

/// The encoding the prescan (HTML §13.2.3.2) of `s` finds: a UTF-16 XML
/// declaration's, a `<meta>`'s, else the XML declaration's `encoding`
/// ("get an XML encoding").
fn prescan(s: &[u8]) -> Option<u8> {
    if s.starts_with(b"<\0?\0x\0") {
        return Some(E_UTF_16LE);
    }
    if s.starts_with(b"\0<\0?\0x") {
        return Some(E_UTF_16BE);
    }
    metas(s).or_else(|| xml_encoding(s))
}

/// "Get an XML encoding" (HTML §13.2.3.2): `<?xml ... encoding="x"`.
fn xml_encoding(s: &[u8]) -> Option<u8> {
    if !s.starts_with(b"<?xml") {
        return None;
    }
    let end = s.iter().position(|&c| c == b'>')?;
    let d = &s[..end];
    let mut i = 5 + d[5..].windows(8).position(|w| w == b"encoding")? + 8;
    while d.get(i).is_some_and(|&c| c <= 0x20) {
        i += 1;
    }
    if d.get(i).copied() != Some(b'=') {
        return None;
    }
    i += 1;
    while d.get(i).is_some_and(|&c| c <= 0x20) {
        i += 1;
    }
    let q = *d.get(i).filter(|&&c| c == b'"' || c == b'\'')?;
    let v = &d[i + 1..];
    let v = &v[..v.iter().position(|&c| c == q)?];
    if v.iter().any(|&c| c <= 0x20) {
        return None;
    }
    match enc::label(v)? {
        E_UTF_16BE | E_UTF_16LE => Some(E_UTF_8),
        e => Some(e),
    }
}

/// The prescan's loop over `<meta>` elements.
fn metas(s: &[u8]) -> Option<u8> {
    let n = s.len();
    let mut i = 0;
    while i < n {
        let rest = &s[i..];
        if rest.starts_with(b"<!--") {
            // To the first `>` after two `-` (those of `<!--` count).
            let mut k = i + 2;
            loop {
                k += 1;
                if k >= n {
                    return None;
                }
                if s[k] == b'>' && s[k - 1] == b'-' && s[k - 2] == b'-' {
                    break;
                }
            }
            i = k + 1;
            continue;
        }
        let meta = rest.len() > 5
            && rest[..5].eq_ignore_ascii_case(b"<meta")
            && (ws(rest[5]) || rest[5] == b'/');
        if meta {
            let mut j = i + 5;
            // The names seen, as a bit each of the three that matter.
            let mut seen = 0u8;
            let mut got_pragma = false;
            let mut need_pragma: Option<bool> = None;
            // None: null; Some(None): failure.
            let mut charset: Option<Option<u8>> = None;
            let mut nb = [0u8; 16];
            let mut vb = [0u8; PRESCAN];
            while let Some((nl, vl, end)) = attribute(s, j, &mut nb, &mut vb)? {
                j = end;
                let name = &nb[..nl.min(nb.len())];
                let val = &vb[..vl.min(vb.len())];
                let bit = match as_word(name) {
                    "http-equiv" if nl == 10 => 1,
                    "content" if nl == 7 => 2,
                    "charset" if nl == 7 => 4,
                    _ => continue,
                };
                if seen & bit != 0 {
                    continue;
                }
                seen |= bit;
                match bit {
                    1 => got_pragma |= vl == 12 && val == b"content-type",
                    2 => {
                        if charset.is_none() {
                            if let Some(e) = meta_charset(&vb[..vl.min(vb.len())]) {
                                charset = Some(Some(e));
                                need_pragma = Some(true);
                            }
                        }
                    }
                    _ => {
                        charset = Some(if vl <= vb.len() {
                            enc::label(val)
                        } else {
                            None
                        });
                        need_pragma = Some(false);
                    }
                }
            }
            let found = match (need_pragma, charset) {
                (Some(np), Some(Some(e))) if !np || got_pragma => Some(e),
                _ => None,
            };
            if let Some(e) = found {
                let e = match e {
                    E_UTF_16BE | E_UTF_16LE => E_UTF_8,
                    E_X_USER_DEFINED => E_WINDOWS_1252,
                    _ => e,
                };
                return Some(e);
            }
            i = j + 1;
            continue;
        }
        let tag = rest.len() > 1
            && (rest[1].is_ascii_alphabetic()
                || (rest[1] == b'/' && rest.get(2).is_some_and(u8::is_ascii_alphabetic)));
        if rest[0] == b'<' && tag {
            let mut j = i + 1;
            while j < n && !ws(s[j]) && s[j] != b'>' {
                j += 1;
            }
            let (mut nb, mut vb) = ([0u8; 16], [0u8; 128]);
            while let Some((_, _, end)) = attribute(s, j, &mut nb, &mut vb)? {
                j = end;
            }
            i = j + 1;
            continue;
        }
        if rest.starts_with(b"<!") || rest.starts_with(b"</") || rest.starts_with(b"<?") {
            i += rest.iter().position(|&c| c == b'>')? + 1;
            continue;
        }
        i += 1;
    }
    None
}

/// The prescan's "get an attribute" at `s[i]`: `Some(None)` when there is
/// none (at `>`), else the name's and value's lengths (lower case, the
/// first bytes of each in `nb` and `vb`) and where it ended; `None` when
/// `s` ends first.
#[allow(
    clippy::type_complexity,
    reason = "the prescan's get-an-attribute has three outcomes: an attribute, none at `>`, or the end of the bytes"
)]
fn attribute(
    s: &[u8],
    mut i: usize,
    nb: &mut [u8],
    vb: &mut [u8],
) -> Option<Option<(usize, usize, usize)>> {
    let at = |i: usize| s.get(i).copied();
    let put = |b: &mut [u8], l: &mut usize, c: u8| {
        if *l < b.len() {
            b[*l] = c.to_ascii_lowercase();
        }
        *l += 1;
    };
    while ws(at(i)?) || at(i)? == b'/' {
        i += 1;
    }
    if at(i)? == b'>' {
        return Some(None);
    }
    let (mut nl, mut vl) = (0, 0);
    loop {
        let c = at(i)?;
        if c == b'=' && nl > 0 {
            i += 1;
            break;
        }
        if ws(c) {
            while ws(at(i)?) {
                i += 1;
            }
            if at(i)? != b'=' {
                return Some(Some((nl, 0, i)));
            }
            i += 1;
            break;
        }
        if c == b'/' || c == b'>' {
            return Some(Some((nl, 0, i)));
        }
        put(nb, &mut nl, c);
        i += 1;
    }
    while ws(at(i)?) {
        i += 1;
    }
    let c = at(i)?;
    if c == b'"' || c == b'\'' {
        loop {
            i += 1;
            let d = at(i)?;
            if d == c {
                return Some(Some((nl, vl, i + 1)));
            }
            put(vb, &mut vl, d);
        }
    }
    if c == b'>' {
        return Some(Some((nl, 0, i)));
    }
    loop {
        let d = at(i)?;
        if ws(d) || d == b'>' {
            return Some(Some((nl, vl, i)));
        }
        put(vb, &mut vl, d);
        i += 1;
    }
}

/// "Extracting a character encoding from a `meta` element" (HTML
/// §2.6.5... `content`'s `charset=`).
pub fn meta_charset(v: &[u8]) -> Option<u8> {
    let n = v.len();
    let mut i = 0;
    loop {
        let k = i + v[i..]
            .windows(7)
            .position(|w| w.eq_ignore_ascii_case(b"charset"))?;
        let mut j = k + 7;
        while j < n && ws(v[j]) {
            j += 1;
        }
        if j >= n || v[j] != b'=' {
            i = j;
            continue;
        }
        j += 1;
        while j < n && ws(v[j]) {
            j += 1;
        }
        let c = *v.get(j)?;
        if c == b'"' || c == b'\'' {
            let e = v[j + 1..].iter().position(|&d| d == c)?;
            return enc::label(&v[j + 1..j + 1 + e]);
        }
        let e = v[j..]
            .iter()
            .position(|&d| ws(d) || d == b';')
            .map_or(n, |e| j + e);
        return enc::label(&v[j..e]);
    }
}
