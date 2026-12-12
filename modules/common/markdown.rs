//! Markdown: CommonMark 0.31.2 and the GitHub Flavored Markdown extensions
//! (tables, strikethrough, extended autolinks, task list items), turned
//! into the HTML the CommonMark specification defines as its meaning, in
//! the reference renderer's form (cmark, commonmark.js), so the spec's
//! examples compare byte for byte.
//!
//! The front end that binds Markdown (`prism_markdown`) hands this HTML to
//! Prism's compiler, which renders it as the reference browser renders that HTML; the
//! conformance fixture (`prism_commonmark`) compares it with the spec's.
//!
//! The algorithm is the specification's appendix ("A parsing strategy"),
//! as commonmark.js and cmark implement it: a line at a time, the open
//! blocks matched, new blocks started, the line added to the tip; link
//! reference definitions taken as each paragraph closes; then the inline
//! content of each leaf, its emphasis resolved by the delimiter stack.
//!
//! No allocation and no recursion: blocks, lines, inline nodes, delimiters,
//! brackets and reference definitions are fixed tables in [`Md`], a tree is
//! walked by its links, and a table that fills stops the conversion with
//! [`Bound`] and the source line it was at (a refusal, never a different
//! result).
//!
//! Unicode: punctuation (General_Category P and S) and the full case
//! folding link labels match by are generated tables (`markdown_data.rs`); named character references are
//! the HTML standard's table (`entities.rs`).
//!
//! Mounted beside `entities` and `char_refs` (`super::entities`).

#[path = "markdown_data.rs"]
mod markdown_data;
use markdown_data::*;

use super::entities;

/// Blocks a document holds.
pub const MAX_BLOCKS: usize = 8192;
/// Lines of leaf content.
pub const MAX_LINES: usize = 32768;
/// Inline nodes of one leaf.
pub const MAX_INL: usize = 8192;
const MAX_DELIMS: usize = 4096;
const MAX_BRACKETS: usize = 1024;
pub const MAX_REFS: usize = 1024;
const REF_ARENA: usize = 64 * 1024;
/// One leaf's content, assembled.
pub const LEAF: usize = 128 * 1024;
/// One leaf's inline text.
const ITEXT: usize = 160 * 1024;
/// Places in the output a block starts at, with its source line.
pub const MAX_MARKS: usize = 8192;
/// Table columns.
const MAX_COLS: usize = 128;

const NO: u16 = u16::MAX;

/// A table filled: the conversion stopped at this source line (from 1).
#[derive(Clone, Copy, Debug)]
pub struct Bound {
    pub line: u32,
}

// Block kinds.
const B_DOC: u8 = 0;
const B_QUOTE: u8 = 1;
const B_LIST: u8 = 2;
const B_ITEM: u8 = 3;
const B_PARA: u8 = 4;
const B_HEADING: u8 = 5;
const B_BREAK: u8 = 6;
const B_CODE: u8 = 7;
const B_HTML: u8 = 8;
const B_TABLE: u8 = 9;

#[derive(Clone, Copy)]
struct Block {
    kind: u8,
    open: bool,
    parent: u16,
    first: u16,
    last: u16,
    prev: u16,
    next: u16,
    start_line: u32,
    end_line: u32,
    /// Its lines: `line0..line0 + nlines` of `Md::lines`.
    line0: u32,
    nlines: u32,
    // A list or item.
    ordered: bool,
    bullet: u8,
    delim: u8,
    start: u32,
    tight: bool,
    marker_offset: u32,
    padding: u32,
    // A heading's level; a setext heading is a paragraph's lines.
    level: u8,
    setext: bool,
    // A fenced code block.
    fenced: bool,
    fence_char: u8,
    fence_len: u32,
    fence_offset: u32,
    html_type: u8,
    /// A paragraph or setext heading: bytes of its assembled content that
    /// link reference definitions took.
    skip: u32,
    /// A table's columns.
    cols: u16,
}

const BLOCK0: Block = Block {
    kind: B_DOC,
    open: true,
    parent: NO,
    first: NO,
    last: NO,
    prev: NO,
    next: NO,
    start_line: 1,
    end_line: 0,
    line0: 0,
    nlines: 0,
    ordered: false,
    bullet: 0,
    delim: 0,
    start: 0,
    tight: true,
    marker_offset: 0,
    padding: 0,
    level: 0,
    setext: false,
    fenced: false,
    fence_char: 0,
    fence_len: 0,
    fence_offset: 0,
    html_type: 0,
    skip: 0,
    cols: 0,
};

/// A line of a leaf: source bytes `start..end`, after `pad` spaces (a tab
/// partly consumed by indentation).
#[derive(Clone, Copy, Default)]
struct Line {
    start: u32,
    end: u32,
    pad: u8,
}

/// A link reference definition: its normalised label, destination and
/// title, in `rarena`.
#[derive(Clone, Copy, Default)]
struct Ref {
    label: (u32, u32),
    dest: (u32, u32),
    title: (u32, u32),
}

// Inline kinds.
const I_ROOT: u8 = 0;
const I_TEXT: u8 = 1;
const I_SOFT: u8 = 2;
const I_HARD: u8 = 3;
const I_CODE: u8 = 4;
const I_EMPH: u8 = 5;
const I_STRONG: u8 = 6;
const I_DEL: u8 = 7;
const I_LINK: u8 = 8;
const I_IMAGE: u8 = 9;
const I_HTML: u8 = 10;

#[derive(Clone, Copy)]
struct Inl {
    kind: u8,
    parent: u16,
    first: u16,
    last: u16,
    prev: u16,
    next: u16,
    /// Text, code or raw HTML: bytes of `itext`.
    text: (u32, u32),
    /// A link's destination and title, in `itext`.
    dest: (u32, u32),
    title: (u32, u32),
}

const INL0: Inl = Inl {
    kind: I_ROOT,
    parent: NO,
    first: NO,
    last: NO,
    prev: NO,
    next: NO,
    text: (0, 0),
    dest: (0, 0),
    title: (0, 0),
};

#[derive(Clone, Copy)]
struct Delim {
    node: u16,
    ch: u8,
    num: u32,
    orig: u32,
    prev: u16,
    next: u16,
    can_open: bool,
    can_close: bool,
}

#[derive(Clone, Copy)]
struct Bracket {
    node: u16,
    prev: u16,
    prev_delim: u16,
    /// Where its label starts in the subject (after `[`).
    index: u32,
    image: bool,
    active: bool,
    bracket_after: bool,
}

/// HTML being written: the buffer, its length, and whether it filled.
pub struct Out<'a> {
    pub buf: &'a mut [u8],
    pub len: usize,
    pub over: bool,
}

impl Out<'_> {
    fn put(&mut self, b: &[u8]) {
        for &c in b {
            self.byte(c);
        }
    }

    fn byte(&mut self, c: u8) {
        if c == 0 {
            // U+0000 is U+FFFD (CommonMark §2.3).
            self.raw(&[0xEF, 0xBF, 0xBD]);
            return;
        }
        if self.len < self.buf.len() {
            self.buf[self.len] = c;
            self.len += 1;
        } else {
            self.over = true;
        }
    }

    fn raw(&mut self, b: &[u8]) {
        if self.len + b.len() <= self.buf.len() {
            self.buf[self.len..self.len + b.len()].copy_from_slice(b);
            self.len += b.len();
        } else {
            self.over = true;
        }
    }

    /// A line ending, unless the output ends with one (or is empty).
    fn cr(&mut self) {
        if self.len > 0 && self.buf[self.len - 1] != b'\n' {
            self.byte(b'\n');
        }
    }

    /// Text, escaped as HTML.
    fn esc(&mut self, b: &[u8]) {
        for &c in b {
            match c {
                b'&' => self.raw(b"&amp;"),
                b'<' => self.raw(b"&lt;"),
                b'>' => self.raw(b"&gt;"),
                b'"' => self.raw(b"&quot;"),
                _ => self.byte(c),
            }
        }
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
        let n = d.len() - i;
        let mut t = [0u8; 10];
        t[..n].copy_from_slice(&d[i..]);
        self.raw(&t[..n]);
    }

    /// A URL, normalised as the reference renderers do (mdurl's `encode`):
    /// a `%` and two hex digits kept, every other byte outside the URL's
    /// safe set percent-encoded; then escaped as HTML.
    fn url(&mut self, b: &[u8]) {
        let mut i = 0;
        while i < b.len() {
            let c = b[i];
            if c == b'%' && i + 2 < b.len() && hex(b[i + 1]) && hex(b[i + 2]) {
                self.raw(&b[i..i + 3]);
                i += 3;
                continue;
            }
            if c.is_ascii_alphanumeric() || has(b";/?:@=+$,-_.!~*'()#", c) {
                self.byte(c);
            } else if c == b'&' {
                self.raw(b"&amp;");
            } else if c == 0 {
                self.raw(b"%EF%BF%BD");
            } else {
                const H: &[u8; 16] = b"0123456789ABCDEF";
                self.raw(&[b'%', H[(c >> 4) as usize], H[(c & 15) as usize]]);
            }
            i += 1;
        }
    }
}

/// Whether `s` holds byte `b`.
#[allow(
    clippy::manual_contains,
    reason = "markdown.rs's byte search: `slice::contains` is memchr, which a module does not link"
)]
fn has(s: &[u8], b: u8) -> bool {
    s.iter().any(|&c| c == b)
}

fn hex(c: u8) -> bool {
    c.is_ascii_hexdigit()
}

// --- Characters ---------------------------------------------------------------

/// The code point at `i` and its length; a byte that does not start one is
/// U+FFFD, one byte.
fn cp_at(s: &[u8], i: usize) -> (u32, usize) {
    let c = s[i] as u32;
    let (n, init) = match c {
        0..=0x7F => return (c, 1),
        0xC2..=0xDF => (2, c & 0x1F),
        0xE0..=0xEF => (3, c & 0x0F),
        0xF0..=0xF4 => (4, c & 0x07),
        _ => return (0xFFFD, 1),
    };
    if i + n > s.len() {
        return (0xFFFD, 1);
    }
    let mut v = init;
    for k in 1..n {
        let b = s[i + k];
        if b & 0xC0 != 0x80 {
            return (0xFFFD, 1);
        }
        v = (v << 6) | (b & 0x3F) as u32;
    }
    (v, n)
}

/// The code point that ends at `i` (`'\n'` at the start).
fn cp_before(s: &[u8], i: usize) -> u32 {
    if i == 0 {
        return b'\n' as u32;
    }
    let mut j = i - 1;
    while j > 0 && i - j < 4 && s[j] & 0xC0 == 0x80 {
        j -= 1;
    }
    let (c, n) = cp_at(s, j);
    if j + n == i {
        c
    } else {
        0xFFFD
    }
}

/// Unicode whitespace (§2.1): Zs, tab, line feed, form feed, carriage
/// return.
fn is_uws(c: u32) -> bool {
    matches!(
        c,
        9 | 10 | 12 | 13 | 0x20 | 0xA0 | 0x1680 | 0x2000..=0x200A | 0x202F | 0x205F | 0x3000
    )
}

/// Unicode punctuation (§2.1): General_Category P or S.
fn is_upunct(c: u32) -> bool {
    let (mut lo, mut hi) = (0usize, MD_PUNCT.len());
    while lo < hi {
        let mid = (lo + hi) / 2;
        let [a, b] = MD_PUNCT[mid];
        if c < a {
            hi = mid;
        } else if c > b {
            lo = mid + 1;
        } else {
            return true;
        }
    }
    false
}

fn is_ascii_punct(c: u8) -> bool {
    c.is_ascii_punctuation()
}

fn is_sp_tab(c: u8) -> bool {
    c == b' ' || c == b'\t'
}

/// Write the full case folding of `c` (UTF-8) to `w`.
fn fold(c: u32, w: &mut impl FnMut(u32)) {
    for m in MD_FOLD_MANY.iter() {
        if m[0] == c {
            w(m[1]);
            w(m[2]);
            if m[3] != 0 {
                w(m[3]);
            }
            return;
        }
    }
    let (mut lo, mut hi) = (0usize, MD_FOLD.len());
    while lo < hi {
        let mid = (lo + hi) / 2;
        if MD_FOLD[mid][0] <= c {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    if lo > 0 {
        let [start, count, stride, delta] = MD_FOLD[lo - 1];
        let off = c - start;
        if off.is_multiple_of(stride) && off.checked_div(stride).is_some_and(|q| q < count) {
            w(c.wrapping_add(delta));
            return;
        }
    }
    w(c);
}

fn put_utf8(c: u32, out: &mut [u8], at: &mut usize) -> bool {
    let mut b = [0u8; 4];
    let n = match c {
        0..=0x7F => {
            b[0] = c as u8;
            1
        }
        0x80..=0x7FF => {
            b[0] = 0xC0 | (c >> 6) as u8;
            b[1] = 0x80 | (c & 0x3F) as u8;
            2
        }
        0x800..=0xFFFF => {
            b[0] = 0xE0 | (c >> 12) as u8;
            b[1] = 0x80 | ((c >> 6) & 0x3F) as u8;
            b[2] = 0x80 | (c & 0x3F) as u8;
            3
        }
        _ => {
            b[0] = 0xF0 | (c >> 18) as u8;
            b[1] = 0x80 | ((c >> 12) & 0x3F) as u8;
            b[2] = 0x80 | ((c >> 6) & 0x3F) as u8;
            b[3] = 0x80 | (c & 0x3F) as u8;
            4
        }
    };
    if *at + n > out.len() {
        return false;
    }
    out[*at..*at + n].copy_from_slice(&b[..n]);
    *at += n;
    true
}

/// An entity or numeric character reference at `s[i]` (`&`): its code
/// points and length, as CommonMark §2.5 reads one.
fn entity_at(s: &[u8], i: usize) -> Option<(u32, u32, usize)> {
    let r = &s[i..];
    if r.len() < 3 || r[0] != b'&' {
        return None;
    }
    if r[1] == b'#' {
        let (hexa, from) = if r.len() > 2 && (r[2] == b'x' || r[2] == b'X') {
            (true, 3)
        } else {
            (false, 2)
        };
        let max = if hexa { 6 } else { 7 };
        let mut v: u32 = 0;
        let mut k = from;
        while k < r.len() && k - from < max {
            let d = r[k];
            let dv = if hexa {
                match d {
                    b'0'..=b'9' => d - b'0',
                    b'a'..=b'f' => d - b'a' + 10,
                    b'A'..=b'F' => d - b'A' + 10,
                    _ => break,
                }
            } else if d.is_ascii_digit() {
                d - b'0'
            } else {
                break;
            };
            v = v * if hexa { 16 } else { 10 } + dv as u32;
            k += 1;
        }
        if k == from || r.get(k).copied() != Some(b';') {
            return None;
        }
        let cp = if v == 0 || v > 0x10FFFF || (0xD800..=0xDFFF).contains(&v) {
            0xFFFD
        } else {
            v
        };
        return Some((cp, 0, k + 1));
    }
    if !r[1].is_ascii_alphabetic() {
        return None;
    }
    let mut k = 2;
    while k < r.len() && r[k].is_ascii_alphanumeric() && k - 1 <= 32 {
        k += 1;
    }
    if r.get(k).copied() != Some(b';') || k - 1 > 32 {
        return None;
    }
    let (cp, second, _) = entities::named(&r[1..k])?;
    Some((cp, second, k + 1))
}

/// The HTML block start condition 6's tag names (§4.6), comma-separated
/// (a module holds no table of pointers).
const BLOCK_TAGS: &[u8] = b"address,article,aside,base,basefont,blockquote,body,caption,center,\
col,colgroup,dd,details,dialog,dir,div,dl,dt,fieldset,figcaption,figure,footer,form,frame,frameset,\
h1,h2,h3,h4,h5,h6,head,header,hr,html,iframe,legend,li,link,main,menu,menuitem,nav,noframes,ol,\
optgroup,option,p,param,search,section,summary,table,tbody,td,tfoot,th,thead,title,tr,track,ul";

fn starts_ci(s: &[u8], p: &[u8]) -> bool {
    s.len() >= p.len() && s[..p.len()].eq_ignore_ascii_case(p)
}

fn find(s: &[u8], p: &[u8]) -> bool {
    s.windows(p.len()).any(|w| w == p)
}

fn find_ci(s: &[u8], p: &[u8]) -> bool {
    s.windows(p.len()).any(|w| w.eq_ignore_ascii_case(p))
}

/// HTML whitespace as the spec's tag grammar reads it.
fn is_hws(c: u8) -> bool {
    matches!(c, b' ' | b'\t' | b'\n' | b'\r' | 0x0B | 0x0C)
}

/// An HTML open tag at `s[0]` (`<`): its length (§6.6).
fn open_tag(s: &[u8]) -> Option<usize> {
    let mut i = 1;
    if !s.get(i)?.is_ascii_alphabetic() {
        return None;
    }
    while i < s.len() && (s[i].is_ascii_alphanumeric() || s[i] == b'-') {
        i += 1;
    }
    loop {
        // An attribute: whitespace, a name, an optional value.
        let ws = {
            let mut k = i;
            while k < s.len() && is_hws(s[k]) {
                k += 1;
            }
            k
        };
        let c = *s.get(ws)?;
        if ws > i && (c.is_ascii_alphabetic() || c == b'_' || c == b':') {
            let mut k = ws + 1;
            while k < s.len()
                && (s[k].is_ascii_alphanumeric() || matches!(s[k], b'_' | b'.' | b':' | b'-'))
            {
                k += 1;
            }
            i = k;
            // A value.
            let mut v = i;
            while v < s.len() && is_hws(s[v]) {
                v += 1;
            }
            if s.get(v).copied() == Some(b'=') {
                v += 1;
                while v < s.len() && is_hws(s[v]) {
                    v += 1;
                }
                let q = *s.get(v)?;
                if q == b'"' || q == b'\'' {
                    let end = s[v + 1..].iter().position(|&x| x == q)?;
                    i = v + 1 + end + 1;
                } else {
                    let mut e = v;
                    while e < s.len()
                        && !matches!(s[e], b'"' | b'\'' | b'=' | b'<' | b'>' | b'`')
                        && s[e] > 0x20
                    {
                        e += 1;
                    }
                    if e == v {
                        return None;
                    }
                    i = e;
                }
            }
            continue;
        }
        i = ws;
        if s.get(i).copied() == Some(b'/') {
            i += 1;
        }
        return (s.get(i).copied() == Some(b'>')).then_some(i + 1);
    }
}

/// An HTML closing tag at `s[0]`: its length.
fn close_tag(s: &[u8]) -> Option<usize> {
    if s.get(1).copied() != Some(b'/') || !s.get(2)?.is_ascii_alphabetic() {
        return None;
    }
    let mut i = 3;
    while i < s.len() && (s[i].is_ascii_alphanumeric() || s[i] == b'-') {
        i += 1;
    }
    while i < s.len() && is_hws(s[i]) {
        i += 1;
    }
    (s.get(i).copied() == Some(b'>')).then_some(i + 1)
}

/// Raw HTML at `s[0]` (`<`), inline: its length (§6.6).
fn raw_html(s: &[u8]) -> Option<usize> {
    let c = *s.get(1)?;
    if c.is_ascii_alphabetic() {
        return open_tag(s);
    }
    if c == b'/' {
        return close_tag(s);
    }
    if c == b'?' {
        let end = s[2..].windows(2).position(|w| w == b"?>")?;
        return Some(2 + end + 2);
    }
    if c != b'!' {
        return None;
    }
    if s[2..].starts_with(b"--") {
        let r = &s[4..];
        if r.starts_with(b">") {
            return Some(5);
        }
        if r.starts_with(b"->") {
            return Some(6);
        }
        let end = r.windows(3).position(|w| w == b"-->")?;
        return Some(4 + end + 3);
    }
    if s[2..].starts_with(b"[CDATA[") {
        let end = s[9..].windows(3).position(|w| w == b"]]>")?;
        return Some(9 + end + 3);
    }
    if s.get(2)?.is_ascii_alphabetic() {
        let end = s[2..].iter().position(|&x| x == b'>')?;
        return Some(2 + end + 1);
    }
    None
}

// --- The converter -------------------------------------------------------------

/// The converter's tables. All-zero is not a valid state: [`Md::convert`]
/// starts each document afresh.
pub struct Md {
    blocks: [Block; MAX_BLOCKS],
    nblocks: usize,
    lines: [Line; MAX_LINES],
    nlines: usize,
    refs: [Ref; MAX_REFS],
    nrefs: usize,
    rarena: [u8; REF_ARENA],
    rlen: usize,
    leaf: [u8; LEAF],
    inl: [Inl; MAX_INL],
    ninl: usize,
    itext: [u8; ITEXT],
    ilen: usize,
    delims: [Delim; MAX_DELIMS],
    ndelims: usize,
    dtop: u16,
    brackets: [Bracket; MAX_BRACKETS],
    nbrackets: usize,
    btop: u16,
    /// Where each block's HTML starts in the output, and its source line.
    pub marks: [(u32, u32); MAX_MARKS],
    pub nmarks: usize,
    /// The GFM extensions are on.
    pub gfm: bool,
    over: bool,
    // The line being read.
    ls: usize,
    le: usize,
    line_no: u32,
    offset: usize,
    column: u32,
    next_nonspace: usize,
    next_nonspace_column: u32,
    indent: u32,
    indented: bool,
    blank: bool,
    partial_tab: bool,
    all_closed: bool,
    tip: u16,
    oldtip: u16,
    last_matched: u16,
}

/// What a block start did: nothing, started a container, or a leaf.
const S_NONE: u8 = 0;
const S_CONTAINER: u8 = 1;
const S_LEAF: u8 = 2;

impl Md {
    /// Convert `src` (UTF-8, its byte order mark already gone) to HTML in
    /// `out`. `Err` when a table filled, at the source line it was reading.
    pub fn convert(&mut self, src: &[u8], out: &mut Out) -> Result<(), Bound> {
        self.nblocks = 1;
        self.blocks[0] = BLOCK0;
        self.nlines = 0;
        self.nrefs = 0;
        self.rlen = 0;
        self.nmarks = 0;
        self.over = false;
        self.tip = 0;
        self.oldtip = 0;
        self.line_no = 0;
        // Lines: LF, CR LF or CR end one; a final line ending makes no line.
        let mut i = 0;
        while i < src.len() {
            let mut e = i;
            while e < src.len() && src[e] != b'\n' && src[e] != b'\r' {
                e += 1;
            }
            self.incorporate(src, i, e);
            if self.over {
                return Err(Bound { line: self.line_no });
            }
            i = e;
            if i < src.len() && src[i] == b'\r' {
                i += 1;
            }
            if i < src.len() && src[i] == b'\n' {
                i += 1;
            }
        }
        while self.tip != NO {
            let t = self.tip;
            self.finalize(src, t, self.line_no);
        }
        if self.over {
            return Err(Bound { line: self.line_no });
        }
        self.render(src, out);
        if self.over || out.over {
            return Err(Bound { line: self.line_no });
        }
        Ok(())
    }

    // --- Blocks ---------------------------------------------------------------

    fn b(&self, k: u16) -> &Block {
        &self.blocks[k as usize]
    }

    fn bm(&mut self, k: u16) -> &mut Block {
        &mut self.blocks[k as usize]
    }

    fn peek(&self, src: &[u8], at: usize) -> u8 {
        if self.ls + at < self.le {
            src[self.ls + at]
        } else {
            0xFF
        }
    }

    fn line<'s>(&self, src: &'s [u8]) -> &'s [u8] {
        &src[self.ls..self.le]
    }

    fn find_next_nonspace(&mut self, src: &[u8]) {
        let ln = self.line(src);
        let mut i = self.offset;
        let mut cols = self.column;
        while i < ln.len() {
            match ln[i] {
                b' ' => {
                    i += 1;
                    cols += 1;
                }
                b'\t' => {
                    i += 1;
                    cols += 4 - cols % 4;
                }
                _ => break,
            }
        }
        self.blank = i == ln.len();
        self.next_nonspace = i;
        self.next_nonspace_column = cols;
        self.indent = cols - self.column;
        self.indented = self.indent >= 4;
    }

    fn advance_next_nonspace(&mut self) {
        self.offset = self.next_nonspace;
        self.column = self.next_nonspace_column;
        self.partial_tab = false;
    }

    fn advance_offset(&mut self, src: &[u8], mut count: u32, columns: bool) {
        let ln = &src[self.ls..self.le];
        while count > 0 && self.offset < ln.len() {
            let c = ln[self.offset];
            if c == b'\t' {
                let to_tab = 4 - self.column % 4;
                if columns {
                    self.partial_tab = to_tab > count;
                    let adv = to_tab.min(count);
                    self.column += adv;
                    if !self.partial_tab {
                        self.offset += 1;
                    }
                    count -= adv;
                } else {
                    self.partial_tab = false;
                    self.column += to_tab;
                    self.offset += 1;
                    count -= 1;
                }
            } else {
                self.partial_tab = false;
                self.offset += 1;
                if c & 0xC0 != 0x80 {
                    self.column += 1;
                }
                count -= 1;
            }
        }
    }

    fn add_line_at(&mut self, start: usize, pad: u8) {
        if self.nlines >= MAX_LINES {
            self.over = true;
            return;
        }
        let t = self.tip;
        let n = self.nlines as u32;
        let b = self.bm(t);
        if b.nlines == 0 {
            b.line0 = n;
        }
        b.nlines += 1;
        let (ls, le) = (self.ls, self.le);
        self.lines[self.nlines] = Line {
            start: (ls + start) as u32,
            end: le as u32,
            pad,
        };
        self.nlines += 1;
    }

    fn add_line(&mut self) {
        let mut pad = 0;
        if self.partial_tab {
            self.offset += 1;
            pad = (4 - self.column % 4) as u8;
        }
        self.add_line_at(self.offset, pad);
    }

    fn can_contain(parent: u8, child: u8) -> bool {
        match parent {
            B_DOC | B_QUOTE | B_ITEM => child != B_ITEM,
            B_LIST => child == B_ITEM,
            _ => false,
        }
    }

    fn add_child(&mut self, src: &[u8], kind: u8, offset: usize) -> u16 {
        while !Self::can_contain(self.b(self.tip).kind, kind) {
            let t = self.tip;
            self.finalize(src, t, self.line_no - 1);
        }
        if self.nblocks >= MAX_BLOCKS {
            self.over = true;
            return self.tip;
        }
        let k = self.nblocks as u16;
        self.nblocks += 1;
        let parent = self.tip;
        let mut b = BLOCK0;
        b.kind = kind;
        b.parent = parent;
        b.start_line = self.line_no;
        b.line0 = self.nlines as u32;
        let _ = offset;
        let last = self.b(parent).last;
        b.prev = last;
        self.blocks[k as usize] = b;
        if last == NO {
            self.bm(parent).first = k;
        } else {
            self.bm(last).next = k;
        }
        self.bm(parent).last = k;
        self.tip = k;
        k
    }

    fn unlink(&mut self, k: u16) {
        let Block {
            parent, prev, next, ..
        } = *self.b(k);
        if prev != NO {
            self.bm(prev).next = next;
        } else if parent != NO {
            self.bm(parent).first = next;
        }
        if next != NO {
            self.bm(next).prev = prev;
        } else if parent != NO {
            self.bm(parent).last = prev;
        }
        let b = self.bm(k);
        b.parent = NO;
        b.prev = NO;
        b.next = NO;
    }

    fn close_unmatched(&mut self, src: &[u8]) {
        if !self.all_closed {
            while self.oldtip != self.last_matched {
                let parent = self.b(self.oldtip).parent;
                let t = self.oldtip;
                self.finalize(src, t, self.line_no - 1);
                self.oldtip = parent;
            }
            self.all_closed = true;
        }
    }

    /// Assemble a leaf's lines in `leaf`: each line, its pad first, then a
    /// line feed. Its length.
    fn assemble(&mut self, src: &[u8], k: u16) -> usize {
        let Block { line0, nlines, .. } = *self.b(k);
        let mut n = 0;
        for l in &self.lines[line0 as usize..(line0 + nlines) as usize] {
            let text = &src[l.start as usize..l.end as usize];
            if n + l.pad as usize + text.len() + 1 > LEAF {
                self.over = true;
                return n;
            }
            for _ in 0..l.pad {
                self.leaf[n] = b' ';
                n += 1;
            }
            self.leaf[n..n + text.len()].copy_from_slice(text);
            n += text.len();
            self.leaf[n] = b'\n';
            n += 1;
        }
        n
    }

    fn finalize(&mut self, src: &[u8], k: u16, line: u32) {
        let parent = self.b(k).parent;
        self.bm(k).open = false;
        self.bm(k).end_line = line;
        match self.b(k).kind {
            B_PARA => {
                let n = self.assemble(src, k);
                let mut at = self.b(k).skip as usize;
                while at < n && self.leaf[at] == b'[' {
                    match self.parse_reference(at, n) {
                        Some(p) => at = p,
                        None => break,
                    }
                }
                self.bm(k).skip = at as u32;
                if self.leaf[at..n].iter().all(|&c| is_hws(c)) {
                    self.unlink(k);
                }
            }
            B_ITEM => {
                let last = self.b(k).last;
                self.bm(k).end_line = if last != NO {
                    self.b(last).end_line
                } else {
                    self.b(k).start_line
                };
            }
            B_LIST => {
                let mut tight = true;
                let mut item = self.b(k).first;
                'items: while item != NO {
                    if self.ends_with_blank(item) && self.b(item).next != NO {
                        tight = false;
                        break;
                    }
                    let mut sub = self.b(item).first;
                    while sub != NO {
                        if self.ends_with_blank(sub)
                            && (self.b(item).next != NO || self.b(sub).next != NO)
                        {
                            tight = false;
                            break 'items;
                        }
                        sub = self.b(sub).next;
                    }
                    item = self.b(item).next;
                }
                self.bm(k).tight = tight;
                let last = self.b(k).last;
                if last != NO {
                    self.bm(k).end_line = self.b(last).end_line;
                }
            }
            B_CODE if !self.b(k).fenced => {
                // Trailing blank lines are not content.
                loop {
                    let b = *self.b(k);
                    if b.nlines == 0 {
                        break;
                    }
                    let l = self.lines[(b.line0 + b.nlines - 1) as usize];
                    let text = &src[l.start as usize..l.end as usize];
                    if text.iter().all(|&c| is_sp_tab(c)) {
                        self.bm(k).nlines -= 1;
                    } else {
                        break;
                    }
                }
            }
            _ => {}
        }
        self.tip = parent;
    }

    /// Whether a block is followed, as a sibling, after a blank line.
    fn ends_with_blank(&self, k: u16) -> bool {
        let next = self.b(k).next;
        next != NO && self.b(k).end_line + 1 != self.b(next).start_line
    }

    /// 0: matched; 1: not matched; 2: the line is done (a closing fence).
    fn continues(&mut self, src: &[u8], k: u16) -> u8 {
        let b = *self.b(k);
        match b.kind {
            B_QUOTE => {
                if !self.indented && self.peek(src, self.next_nonspace) == b'>' {
                    self.advance_next_nonspace();
                    self.advance_offset(src, 1, false);
                    if is_sp_tab(self.peek(src, self.offset)) {
                        self.advance_offset(src, 1, true);
                    }
                    0
                } else {
                    1
                }
            }
            B_ITEM => {
                if self.blank {
                    if b.first == NO {
                        return 1;
                    }
                    self.advance_next_nonspace();
                } else if self.indent >= b.marker_offset + b.padding {
                    self.advance_offset(src, b.marker_offset + b.padding, true);
                } else {
                    return 1;
                }
                0
            }
            B_HEADING | B_BREAK => 1,
            B_CODE => {
                if b.fenced {
                    let ln = self.line(src);
                    let nn = self.next_nonspace;
                    if self.indent <= 3 && nn < ln.len() && ln[nn] == b.fence_char {
                        let run = ln[nn..].iter().take_while(|&&c| c == b.fence_char).count();
                        let rest = &ln[nn + run..];
                        if run as u32 >= b.fence_len && rest.iter().all(|&c| is_sp_tab(c)) {
                            self.finalize(src, k, self.line_no);
                            return 2;
                        }
                    }
                    let mut i = b.fence_offset;
                    while i > 0 && is_sp_tab(self.peek(src, self.offset)) {
                        self.advance_offset(src, 1, true);
                        i -= 1;
                    }
                    0
                } else if self.indent >= 4 {
                    self.advance_offset(src, 4, true);
                    0
                } else if self.blank {
                    self.advance_next_nonspace();
                    0
                } else {
                    1
                }
            }
            B_HTML => (self.blank && (b.html_type == 6 || b.html_type == 7)) as u8,
            B_PARA | B_TABLE => self.blank as u8,
            _ => 0,
        }
    }

    fn incorporate(&mut self, src: &[u8], ls: usize, le: usize) {
        self.ls = ls;
        self.le = le;
        self.line_no += 1;
        self.offset = 0;
        self.column = 0;
        self.blank = false;
        self.partial_tab = false;
        let mut container: u16 = 0;
        self.oldtip = self.tip;
        // The open blocks this line continues.
        loop {
            let last = self.b(container).last;
            if last == NO || !self.b(last).open {
                break;
            }
            container = last;
            self.find_next_nonspace(src);
            match self.continues(src, container) {
                0 => {}
                1 => {
                    container = self.b(container).parent;
                    break;
                }
                _ => return,
            }
        }
        self.all_closed = container == self.oldtip;
        self.last_matched = container;
        let mut matched_leaf = matches!(self.b(container).kind, B_CODE | B_HTML);
        // New blocks.
        while !matched_leaf {
            self.find_next_nonspace(src);
            if self.gfm
                && self.b(container).kind == B_PARA
                && !self.indented
                && self.table_start(src, container).is_some()
            {
                return;
            }
            let c = self.peek(src, self.next_nonspace);
            if !self.indented
                && !matches!(
                    c,
                    b'#' | b'`' | b'~' | b'*' | b'+' | b'_' | b'=' | b'<' | b'>' | b'-' | b'0'
                        ..=b'9'
                )
            {
                self.advance_next_nonspace();
                break;
            }
            match self.block_start(src, container) {
                S_CONTAINER => container = self.tip,
                S_LEAF => {
                    container = self.tip;
                    matched_leaf = true;
                }
                _ => {
                    self.advance_next_nonspace();
                    break;
                }
            }
            if self.over {
                return;
            }
        }
        // What is left of the line.
        if !self.all_closed && !self.blank && self.b(self.tip).kind == B_PARA {
            // A lazy continuation line.
            self.add_line();
        } else {
            self.close_unmatched(src);
            let t = self.b(container).kind;
            if t == B_CODE || t == B_HTML || t == B_PARA {
                self.add_line();
                let ht = self.b(container).html_type;
                if t == B_HTML && (1..=5).contains(&ht) {
                    let rest = &src[self.ls + self.offset.min(self.le - self.ls)..self.le];
                    if html_closes(ht, rest) {
                        self.finalize(src, container, self.line_no);
                    }
                }
            } else if t == B_TABLE && !self.blank {
                self.add_line_at(self.offset, 0);
            } else if self.offset < self.le - self.ls && !self.blank {
                self.add_child(src, B_PARA, self.offset);
                self.advance_next_nonspace();
                self.add_line();
            }
        }
    }

    fn block_start(&mut self, src: &[u8], container: u16) -> u8 {
        let ln = self.line(src);
        let nn = self.next_nonspace;
        let rest = &ln[nn.min(ln.len())..];
        let c = rest.first().copied().unwrap_or(0);
        let ck = self.b(container).kind;
        if !self.indented {
            // Block quote.
            if c == b'>' {
                self.advance_next_nonspace();
                self.advance_offset(src, 1, false);
                if is_sp_tab(self.peek(src, self.offset)) {
                    self.advance_offset(src, 1, true);
                }
                self.close_unmatched(src);
                self.add_child(src, B_QUOTE, nn);
                return S_CONTAINER;
            }
            // ATX heading.
            if c == b'#' {
                let h = rest.iter().take_while(|&&x| x == b'#').count();
                if h <= 6 && (h == rest.len() || is_sp_tab(rest[h])) {
                    self.advance_next_nonspace();
                    let sp = rest[h..].iter().take_while(|&&x| is_sp_tab(x)).count();
                    self.advance_offset(src, (h + sp) as u32, false);
                    self.close_unmatched(src);
                    let k = self.add_child(src, B_HEADING, nn);
                    self.bm(k).level = h as u8;
                    // Its content, the closing sequence gone.
                    let body = &ln[self.offset..];
                    let mut e = body.len();
                    while e > 0 && is_sp_tab(body[e - 1]) {
                        e -= 1;
                    }
                    let mut h2 = e;
                    while h2 > 0 && body[h2 - 1] == b'#' {
                        h2 -= 1;
                    }
                    if h2 < e && (h2 == 0 || is_sp_tab(body[h2 - 1])) {
                        e = h2;
                        while e > 0 && is_sp_tab(body[e - 1]) {
                            e -= 1;
                        }
                    }
                    if e > 0 {
                        let start = self.offset;
                        if self.nlines >= MAX_LINES {
                            self.over = true;
                        } else {
                            let ls = self.ls;
                            self.lines[self.nlines] = Line {
                                start: (ls + start) as u32,
                                end: (ls + start + e) as u32,
                                pad: 0,
                            };
                            let nl = self.nlines as u32;
                            let b = self.bm(k);
                            b.line0 = nl;
                            b.nlines = 1;
                            self.nlines += 1;
                        }
                    }
                    self.offset = ln.len();
                    return S_LEAF;
                }
            }
            // Fenced code.
            if c == b'`' || c == b'~' {
                let run = rest.iter().take_while(|&&x| x == c).count();
                if run >= 3 && !(c == b'`' && has(&rest[run..], b'`')) {
                    self.close_unmatched(src);
                    let k = self.add_child(src, B_CODE, nn);
                    let indent = self.indent;
                    let b = self.bm(k);
                    b.fenced = true;
                    b.fence_char = c;
                    b.fence_len = run as u32;
                    b.fence_offset = indent;
                    self.advance_next_nonspace();
                    self.advance_offset(src, run as u32, false);
                    return S_LEAF;
                }
            }
            // HTML block.
            if c == b'<' {
                let lazy = !self.all_closed && !self.blank && self.b(self.tip).kind == B_PARA;
                for t in 1..=7u8 {
                    if html_opens(t, rest) && (t < 7 || (ck != B_PARA && !lazy)) {
                        self.close_unmatched(src);
                        let k = self.add_child(src, B_HTML, self.offset);
                        self.bm(k).html_type = t;
                        return S_LEAF;
                    }
                }
            }
            // Setext heading.
            if ck == B_PARA && (c == b'=' || c == b'-') {
                let run = rest.iter().take_while(|&&x| x == c).count();
                if rest[run..].iter().all(|&x| is_sp_tab(x)) {
                    self.close_unmatched(src);
                    let n = self.assemble(src, container);
                    let mut at = self.b(container).skip as usize;
                    while at < n && self.leaf[at] == b'[' {
                        match self.parse_reference(at, n) {
                            Some(p) => at = p,
                            None => break,
                        }
                    }
                    self.bm(container).skip = at as u32;
                    if at < n {
                        let b = self.bm(container);
                        b.kind = B_HEADING;
                        b.setext = true;
                        b.level = if c == b'=' { 1 } else { 2 };
                        self.offset = ln.len();
                        return S_LEAF;
                    }
                    return S_NONE;
                }
            }
            // Thematic break.
            if matches!(c, b'*' | b'_' | b'-') {
                let mut n = 0;
                let mut ok = true;
                for &x in rest {
                    if x == c {
                        n += 1;
                    } else if !is_sp_tab(x) {
                        ok = false;
                        break;
                    }
                }
                if ok && n >= 3 {
                    self.close_unmatched(src);
                    self.add_child(src, B_BREAK, nn);
                    self.offset = ln.len();
                    return S_LEAF;
                }
            }
        }
        // List item.
        if !self.indented || ck == B_LIST {
            if let Some(d) = self.list_marker(src, container) {
                self.close_unmatched(src);
                let tk = self.b(self.tip).kind;
                let matches = tk == B_LIST && {
                    let t = self.b(self.tip);
                    t.ordered == d.ordered && t.delim == d.delim && t.bullet == d.bullet
                };
                if !matches {
                    let l = self.add_child(src, B_LIST, nn);
                    let b = self.bm(l);
                    b.ordered = d.ordered;
                    b.bullet = d.bullet;
                    b.delim = d.delim;
                    b.start = d.start;
                }
                let it = self.add_child(src, B_ITEM, nn);
                let b = self.bm(it);
                b.ordered = d.ordered;
                b.bullet = d.bullet;
                b.delim = d.delim;
                b.start = d.start;
                b.marker_offset = d.marker_offset;
                b.padding = d.padding;
                return S_CONTAINER;
            }
        }
        // Indented code.
        if self.indented && self.b(self.tip).kind != B_PARA && !self.blank {
            self.advance_offset(src, 4, true);
            self.close_unmatched(src);
            self.add_child(src, B_CODE, self.offset);
            return S_LEAF;
        }
        S_NONE
    }

    fn list_marker(&mut self, src: &[u8], container: u16) -> Option<ListData> {
        if self.indent >= 4 {
            return None;
        }
        let ln = self.line(src);
        let nn = self.next_nonspace;
        let rest = &ln[nn.min(ln.len())..];
        let mut d = ListData {
            ordered: false,
            bullet: 0,
            delim: 0,
            start: 0,
            marker_offset: self.indent,
            padding: 0,
        };
        let ck = self.b(container).kind;
        let mlen;
        match rest.first() {
            Some(&c @ (b'*' | b'+' | b'-')) => {
                d.bullet = c;
                mlen = 1;
            }
            Some(c) if c.is_ascii_digit() => {
                let digits = rest.iter().take_while(|c| c.is_ascii_digit()).count();
                if digits > 9 {
                    return None;
                }
                let delim = *rest.get(digits)?;
                if delim != b'.' && delim != b')' {
                    return None;
                }
                let start = rest[..digits]
                    .iter()
                    .fold(0u32, |v, &c| v * 10 + (c - b'0') as u32);
                if ck == B_PARA && start != 1 {
                    return None;
                }
                d.ordered = true;
                d.start = start;
                d.delim = delim;
                mlen = digits + 1;
            }
            _ => return None,
        }
        let after = rest.get(mlen).copied();
        if !matches!(after, None | Some(b' ') | Some(b'\t')) {
            return None;
        }
        if ck == B_PARA && rest[mlen..].iter().all(|&c| is_sp_tab(c)) {
            return None;
        }
        self.advance_next_nonspace();
        self.advance_offset(src, mlen as u32, true);
        let (sc, so) = (self.column, self.offset);
        loop {
            self.advance_offset(src, 1, true);
            let nc = self.peek(src, self.offset);
            if !(self.column - sc < 5 && is_sp_tab(nc)) {
                break;
            }
        }
        let blank_item = self.offset >= self.le - self.ls;
        let after_marker = self.column - sc;
        if !(1..5).contains(&after_marker) || blank_item {
            d.padding = mlen as u32 + 1;
            self.column = sc;
            self.offset = so;
            if is_sp_tab(self.peek(src, self.offset)) {
                self.advance_offset(src, 1, true);
            }
        } else {
            d.padding = mlen as u32 + after_marker;
        }
        Some(d)
    }

    /// GFM: a delimiter row under a paragraph's last line with as many
    /// cells: the table, its header that line.
    fn table_start(&mut self, src: &[u8], para: u16) -> Option<u16> {
        let ln = self.line(src);
        let row = &ln[self.next_nonspace..];
        // A setext underline is one, as cmark-gfm tries it first.
        if trim_sp(row).iter().all(|&c| c == b'-') {
            return None;
        }
        let ncols = delimiter_row(row)?;
        let b = *self.b(para);
        if b.nlines == 0 {
            return None;
        }
        let hl = self.lines[(b.line0 + b.nlines - 1) as usize];
        let header = &src[hl.start as usize..hl.end as usize];
        let mut cells = [(0usize, 0usize); MAX_COLS];
        if split_row(header, &mut cells) != ncols {
            return None;
        }
        // A header that is part of a link reference definition is not one;
        // the lines before it stay the paragraph.
        self.close_unmatched(src);
        if self.nblocks >= MAX_BLOCKS {
            self.over = true;
            return None;
        }
        let k = self.nblocks as u16;
        self.nblocks += 1;
        let mut t = BLOCK0;
        t.kind = B_TABLE;
        t.parent = b.parent;
        t.start_line = self.line_no - 1;
        t.line0 = b.line0 + b.nlines - 1;
        t.nlines = 1;
        t.cols = ncols as u16;
        t.prev = para;
        t.next = NO;
        self.blocks[k as usize] = t;
        let parent = b.parent;
        if b.nlines == 1 {
            // The paragraph was the header alone: the table takes its place.
            let prev = b.prev;
            self.unlink(para);
            let t = self.bm(k);
            t.prev = prev;
            t.parent = parent;
            if prev == NO {
                self.bm(parent).first = k;
            } else {
                self.bm(prev).next = k;
            }
        } else {
            self.bm(para).nlines -= 1;
            self.bm(para).open = false;
            self.bm(para).end_line = self.line_no - 2;
            let n = self.assemble(src, para);
            let mut at = self.b(para).skip as usize;
            while at < n && self.leaf[at] == b'[' {
                match self.parse_reference(at, n) {
                    Some(p) => at = p,
                    None => break,
                }
            }
            self.bm(para).skip = at as u32;
            self.bm(para).next = k;
            if self.leaf[at..n].iter().all(|&c| is_hws(c)) {
                self.unlink(para);
                let last = self.b(parent).last;
                let t = self.bm(k);
                t.prev = last;
                if last == NO {
                    self.bm(parent).first = k;
                } else {
                    self.bm(last).next = k;
                }
            }
        }
        self.bm(parent).last = k;
        self.tip = k;
        // The delimiter row.
        self.add_line_at(self.next_nonspace, 0);
        Some(k)
    }

    // --- Link reference definitions ---------------------------------------------

    /// A link reference definition at `leaf[at..n]`: recorded (the first
    /// of a label wins), and where it ends.
    fn parse_reference(&mut self, at: usize, n: usize) -> Option<usize> {
        let (la, lb, dest, title, end) = {
            let s = &self.leaf[..n];
            let llen = link_label(s, at)?;
            let (la, lb) = (at, at + llen);
            let mut p = lb;
            if s.get(p).copied() != Some(b':') {
                return None;
            }
            p = spnl(s, p + 1);
            let (dest, dend) = link_dest(s, p)?;
            p = dend;
            let before_title = p;
            p = spnl(s, p);
            let mut title = None;
            if p != before_title {
                if let Some((t, tend)) = link_title(s, p) {
                    title = Some(t);
                    p = tend;
                }
            }
            if title.is_none() {
                p = before_title;
            }
            let at_end = |q0: usize| {
                let mut q = q0;
                while q < s.len() && is_sp_tab(s[q]) {
                    q += 1;
                }
                if q == s.len() {
                    Some(q)
                } else if s[q] == b'\n' {
                    Some(q + 1)
                } else {
                    None
                }
            };
            let end = match at_end(p) {
                Some(e) => e,
                None if title.is_some() => {
                    title = None;
                    at_end(before_title)?
                }
                None => return None,
            };
            (la, lb, dest, title, end)
        };
        // The label, normalised, must hold something.
        let mut norm = [0u8; 1024 * 4];
        let nl = normalize_label(&self.leaf[la + 1..lb - 1], &mut norm)?;
        if nl == 0 {
            return None;
        }
        if self.find_ref(&norm[..nl]).is_none() {
            if self.nrefs >= MAX_REFS {
                self.over = true;
                return None;
            }
            let lab = self.rput_raw(&norm[..nl]);
            let d = self.rput_unescaped(dest);
            let t = match title {
                Some(t) => self.rput_unescaped(t),
                None => (0, 0),
            };
            self.refs[self.nrefs] = Ref {
                label: lab,
                dest: d,
                title: t,
            };
            self.nrefs += 1;
        }
        Some(end)
    }

    fn find_ref(&self, norm: &[u8]) -> Option<Ref> {
        self.refs[..self.nrefs]
            .iter()
            .find(|r| &self.rarena[r.label.0 as usize..(r.label.0 + r.label.1) as usize] == norm)
            .copied()
    }

    fn rput_raw(&mut self, b: &[u8]) -> (u32, u32) {
        let a = self.rlen;
        if a + b.len() > REF_ARENA {
            self.over = true;
            return (0, 0);
        }
        self.rarena[a..a + b.len()].copy_from_slice(b);
        self.rlen += b.len();
        (a as u32, b.len() as u32)
    }

    /// `leaf[r]` with backslash escapes and references resolved, into the
    /// reference arena.
    fn rput_unescaped(&mut self, r: (usize, usize)) -> (u32, u32) {
        let a = self.rlen;
        let mut at = a;
        let ok = unescape(&self.leaf[r.0..r.1], &mut self.rarena, &mut at);
        if !ok {
            self.over = true;
            return (0, 0);
        }
        self.rlen = at;
        (a as u32, (at - a) as u32)
    }

    // --- Rendering --------------------------------------------------------------

    fn mark(&mut self, out: &Out, line: u32) {
        if self.nmarks < MAX_MARKS {
            self.marks[self.nmarks] = (out.len as u32, line);
            self.nmarks += 1;
        }
    }

    fn render(&mut self, src: &[u8], out: &mut Out) {
        let mut k = self.b(0).first;
        if k == NO {
            return;
        }
        let mut entering = true;
        loop {
            if entering {
                self.enter_block(src, k, out);
                let first = self.b(k).first;
                if first != NO && matches!(self.b(k).kind, B_QUOTE | B_LIST | B_ITEM) {
                    k = first;
                    continue;
                }
                if matches!(self.b(k).kind, B_QUOTE | B_LIST | B_ITEM) {
                    self.exit_block(k, out);
                }
            } else {
                self.exit_block(k, out);
            }
            if self.over || out.over {
                return;
            }
            let next = self.b(k).next;
            if next != NO {
                k = next;
                entering = true;
            } else {
                k = self.b(k).parent;
                if k == 0 || k == NO {
                    return;
                }
                entering = false;
            }
        }
    }

    /// Whether paragraph `k` is in a tight list's item.
    fn in_tight(&self, k: u16) -> bool {
        let p = self.b(k).parent;
        if p == NO || self.b(p).kind != B_ITEM {
            return false;
        }
        let gp = self.b(p).parent;
        gp != NO && self.b(gp).kind == B_LIST && self.b(gp).tight
    }

    fn enter_block(&mut self, src: &[u8], k: u16, out: &mut Out) {
        let b = *self.b(k);
        match b.kind {
            B_QUOTE => {
                out.cr();
                self.mark(out, b.start_line);
                out.put(b"<blockquote>");
                out.cr();
            }
            B_LIST => {
                out.cr();
                self.mark(out, b.start_line);
                if b.ordered {
                    out.put(b"<ol");
                    if b.start != 1 {
                        out.put(b" start=\"");
                        out.num(b.start);
                        out.put(b"\"");
                    }
                    out.put(b">");
                } else {
                    out.put(b"<ul>");
                }
                out.cr();
            }
            B_ITEM => {
                self.mark(out, b.start_line);
                out.put(b"<li>");
                if self.gfm {
                    self.task_marker(src, k, out);
                }
            }
            B_PARA => {
                let tight = self.in_tight(k);
                if !tight {
                    out.cr();
                    self.mark(out, b.start_line);
                    out.put(b"<p>");
                }
                let n = self.assemble(src, k);
                let skip = (b.skip as usize).min(n);
                let mut from = skip;
                // A GFM task list item's marker, written by its item.
                if self.gfm && self.task_para(k) {
                    from += task_len(&self.leaf[from..n]).unwrap_or(0);
                }
                self.inlines(from, n, out);
                if !tight {
                    out.put(b"</p>");
                    out.cr();
                }
            }
            B_HEADING => {
                out.cr();
                self.mark(out, b.start_line);
                out.put(b"<h");
                out.num(b.level as u32);
                out.put(b">");
                let n = self.assemble(src, k);
                let skip = (b.skip as usize).min(n);
                self.inlines(skip, n, out);
                out.put(b"</h");
                out.num(b.level as u32);
                out.put(b">");
                out.cr();
            }
            B_BREAK => {
                out.cr();
                self.mark(out, b.start_line);
                out.put(b"<hr />");
                out.cr();
            }
            B_CODE => {
                out.cr();
                self.mark(out, b.start_line);
                let n = self.assemble(src, k);
                let mut body = 0;
                out.put(b"<pre><code");
                if b.fenced {
                    // The info string: the first line, unescaped.
                    let nl = self.leaf[..n].iter().position(|&c| c == b'\n').unwrap_or(n);
                    body = (nl + 1).min(n);
                    let mut a = 0;
                    let mut e = nl;
                    while a < e && is_hws(self.leaf[a]) {
                        a += 1;
                    }
                    while e > a && is_hws(self.leaf[e - 1]) {
                        e -= 1;
                    }
                    let word_end = self.leaf[a..e]
                        .iter()
                        .position(|&c| c == b' ' || c == b'\t')
                        .map_or(e, |p| a + p);
                    if word_end > a {
                        let mut tmp = [0u8; 1024];
                        let mut tl = 0;
                        let w = &self.leaf[a..word_end.min(a + 256)];
                        unescape(w, &mut tmp, &mut tl);
                        out.put(b" class=\"language-");
                        out.esc(&tmp[..tl]);
                        out.put(b"\"");
                    }
                }
                out.put(b">");
                out.esc(&self.leaf[body..n]);
                out.put(b"</code></pre>");
                out.cr();
            }
            B_HTML => {
                out.cr();
                self.mark(out, b.start_line);
                let n = self.assemble(src, k);
                let mut e = n;
                // Trailing blank lines are not part of it.
                loop {
                    let mut f = e;
                    while f > 0 && self.leaf[f - 1] == b' ' {
                        f -= 1;
                    }
                    if f > 0 && self.leaf[f - 1] == b'\n' {
                        e = f - 1;
                    } else {
                        break;
                    }
                }
                out.put(&self.leaf[..e]);
                out.cr();
            }
            B_TABLE => {
                out.cr();
                self.mark(out, b.start_line);
                self.table(src, k, out);
                out.cr();
            }
            _ => {}
        }
    }

    fn exit_block(&mut self, k: u16, out: &mut Out) {
        match self.b(k).kind {
            B_QUOTE => {
                out.cr();
                out.put(b"</blockquote>");
                out.cr();
            }
            B_LIST => {
                out.cr();
                out.put(b"</");
                out.byte(if self.b(k).ordered { b'o' } else { b'u' });
                out.put(b"l>");
                out.cr();
            }
            B_ITEM => {
                out.put(b"</li>");
                out.cr();
            }
            _ => {}
        }
    }

    /// Whether paragraph `k` is the first block of a GFM task list item.
    fn task_para(&mut self, k: u16) -> bool {
        let p = self.b(k).parent;
        p != NO && self.b(p).kind == B_ITEM && self.b(p).first == k
    }

    /// A task list item's checkbox, where its first paragraph starts with a
    /// marker.
    fn task_marker(&mut self, src: &[u8], item: u16, out: &mut Out) {
        let first = self.b(item).first;
        if first == NO || self.b(first).kind != B_PARA {
            return;
        }
        let n = self.assemble(src, first);
        let skip = (self.b(first).skip as usize).min(n);
        let Some(_) = task_len(&self.leaf[skip..n]) else {
            return;
        };
        let checked = self.leaf[skip..n]
            .iter()
            .find(|&&c| c == b'[')
            .and_then(|_| {
                let p = self.leaf[skip..n].iter().position(|&c| c == b'[')?;
                Some(self.leaf[skip + p + 1] != b' ' && self.leaf[skip + p + 1] != b'\t')
            })
            .unwrap_or(false);
        if checked {
            out.put(b"<input checked=\"\" disabled=\"\" type=\"checkbox\"> ");
        } else {
            out.put(b"<input disabled=\"\" type=\"checkbox\"> ");
        }
    }

    fn table(&mut self, src: &[u8], k: u16, out: &mut Out) {
        let b = *self.b(k);
        let ncols = b.cols as usize;
        let mut aligns = [0u8; MAX_COLS];
        {
            let dl = self.lines[(b.line0 + 1) as usize];
            let row = &src[dl.start as usize..dl.end as usize];
            let mut cells = [(0usize, 0usize); MAX_COLS];
            let n = split_row(row, &mut cells);
            for (c, &(a, e)) in cells[..n.min(ncols)].iter().enumerate() {
                let cell = trim_sp(&row[a..e]);
                let left = cell.first().copied() == Some(b':');
                let right = cell.last().copied() == Some(b':');
                aligns[c] = match (left, right) {
                    (true, true) => 2,
                    (true, false) => 1,
                    (false, true) => 3,
                    _ => 0,
                };
            }
        }
        out.put(b"<table>\n<thead>\n");
        for r in 0..b.nlines as usize {
            if r == 1 {
                out.put(b"</thead>\n");
                if b.nlines > 2 {
                    out.put(b"<tbody>\n");
                }
                continue;
            }
            let l = self.lines[b.line0 as usize + r];
            let row = &src[l.start as usize..l.end as usize];
            let mut cells = [(0usize, 0usize); MAX_COLS];
            let n = split_row(row, &mut cells);
            out.put(b"<tr>\n");
            for (c, &align) in aligns[..ncols].iter().enumerate() {
                let cell = if r == 0 { b'h' } else { b'd' };
                out.put(b"<t");
                out.byte(cell);
                match align {
                    1 => out.put(b" align=\"left\""),
                    2 => out.put(b" align=\"center\""),
                    3 => out.put(b" align=\"right\""),
                    _ => {}
                }
                out.put(b">");
                if c < n {
                    // The cell's content, `\|` made `|`.
                    let cell = trim_sp(&row[cells[c].0..cells[c].1]);
                    let mut m = 0;
                    let mut i = 0;
                    while i < cell.len() && m < LEAF {
                        if cell[i] == b'\\' && cell.get(i + 1).copied() == Some(b'|') {
                            i += 1;
                        }
                        self.leaf[m] = cell[i];
                        m += 1;
                        i += 1;
                    }
                    self.inlines(0, m, out);
                }
                out.put(b"</t");
                out.byte(cell);
                out.put(b">\n");
            }
            out.put(b"</tr>\n");
        }
        if b.nlines > 2 {
            out.put(b"</tbody>\n");
        }
        out.put(b"</table>");
    }

    // --- Inlines -----------------------------------------------------------------

    fn n(&self, k: u16) -> &Inl {
        &self.inl[k as usize]
    }

    fn nm(&mut self, k: u16) -> &mut Inl {
        &mut self.inl[k as usize]
    }

    fn new_inl(&mut self, kind: u8) -> u16 {
        if self.ninl >= MAX_INL {
            self.over = true;
            return 0;
        }
        let k = self.ninl as u16;
        self.ninl += 1;
        let mut n = INL0;
        n.kind = kind;
        self.inl[k as usize] = n;
        k
    }

    fn append(&mut self, parent: u16, k: u16) {
        if k == 0 {
            return;
        }
        let last = self.n(parent).last;
        let n = self.nm(k);
        n.parent = parent;
        n.prev = last;
        n.next = NO;
        if last == NO {
            self.nm(parent).first = k;
        } else {
            self.nm(last).next = k;
        }
        self.nm(parent).last = k;
    }

    fn unlink_inl(&mut self, k: u16) {
        let Inl {
            parent, prev, next, ..
        } = *self.n(k);
        if prev != NO {
            self.nm(prev).next = next;
        } else if parent != NO {
            self.nm(parent).first = next;
        }
        if next != NO {
            self.nm(next).prev = prev;
        } else if parent != NO {
            self.nm(parent).last = prev;
        }
        let n = self.nm(k);
        n.parent = NO;
        n.prev = NO;
        n.next = NO;
    }

    fn insert_after(&mut self, at: u16, k: u16) {
        let Inl { parent, next, .. } = *self.n(at);
        let n = self.nm(k);
        n.parent = parent;
        n.prev = at;
        n.next = next;
        self.nm(at).next = k;
        if next != NO {
            self.nm(next).prev = k;
        } else if parent != NO {
            self.nm(parent).last = k;
        }
    }

    fn tput(&mut self, b: &[u8]) -> (u32, u32) {
        let a = self.ilen;
        if a + b.len() > ITEXT {
            self.over = true;
            return (0, 0);
        }
        self.itext[a..a + b.len()].copy_from_slice(b);
        self.ilen += b.len();
        (a as u32, b.len() as u32)
    }

    /// A text node of subject bytes `a..e`.
    fn text_node(&mut self, parent: u16, a: usize, e: usize) -> u16 {
        let k = self.new_inl(I_TEXT);
        let t = self.tput_leaf(a, e);
        self.nm(k).text = t;
        self.append(parent, k);
        k
    }

    fn lit_node(&mut self, parent: u16, b: &[u8]) -> u16 {
        let k = self.new_inl(I_TEXT);
        let t = self.tput(b);
        self.nm(k).text = t;
        self.append(parent, k);
        k
    }

    /// Parse the inline content `leaf[a..e]` (trimmed) and write it.
    fn inlines(&mut self, a: usize, e: usize, out: &mut Out) {
        let mut a = a;
        let mut e = e;
        while a < e && is_hws(self.leaf[a]) {
            a += 1;
        }
        while e > a && is_hws(self.leaf[e - 1]) {
            e -= 1;
        }
        self.ninl = 0;
        self.ilen = 0;
        self.ndelims = 0;
        self.dtop = NO;
        self.nbrackets = 0;
        self.btop = NO;
        let root = self.new_inl(I_ROOT);
        self.parse_inlines(root, a, e);
        self.process_emphasis(NO);
        if self.over {
            return;
        }
        self.consolidate(root);
        self.render_inl(root, out);
    }

    fn parse_inlines(&mut self, root: u16, a: usize, e: usize) {
        let mut pos = a;
        while pos < e && !self.over {
            let c = self.leaf[pos];
            pos = match c {
                b'\n' => self.newline(root, pos, e),
                b'\\' => self.backslash(root, pos, e),
                b'`' => self.backticks(root, pos, e),
                b'*' | b'_' => self.delim(root, pos, e, a),
                b'~' if self.gfm => self.delim(root, pos, e, a),
                b'[' => {
                    let k = self.lit_node(root, b"[");
                    self.push_bracket(k, pos + 1, false);
                    pos + 1
                }
                b'!' => {
                    if pos + 1 < e && self.leaf[pos + 1] == b'[' {
                        let k = self.lit_node(root, b"![");
                        self.push_bracket(k, pos + 2, true);
                        pos + 2
                    } else {
                        self.lit_node(root, b"!");
                        pos + 1
                    }
                }
                b']' => self.close_bracket(root, pos, e, a),
                b'<' => self.angle(root, pos, e),
                b'&' => match entity_at(&self.leaf[..e], pos) {
                    Some((c1, c2, len)) => {
                        let mut b = [0u8; 8];
                        let mut n = 0;
                        put_utf8(c1, &mut b, &mut n);
                        if c2 != 0 {
                            put_utf8(c2, &mut b, &mut n);
                        }
                        self.lit_node(root, &b[..n]);
                        pos + len
                    }
                    None => {
                        self.lit_node(root, b"&");
                        pos + 1
                    }
                },
                _ => {
                    let mut q = pos + 1;
                    while q < e
                        && !matches!(
                            self.leaf[q],
                            b'\n' | b'\\' | b'`' | b'*' | b'_' | b'[' | b'!' | b']' | b'<' | b'&'
                        )
                        && !(self.gfm && self.leaf[q] == b'~')
                    {
                        q += 1;
                    }
                    self.text_node(root, pos, q);
                    q
                }
            };
        }
    }

    fn newline(&mut self, root: u16, pos: usize, e: usize) -> usize {
        let last = self.n(root).last;
        let mut kind = I_SOFT;
        if last != NO && self.n(last).kind == I_TEXT {
            let (ta, tn) = self.n(last).text;
            let t = &self.itext[ta as usize..(ta + tn) as usize];
            if t.last().copied() == Some(b' ') {
                if t.len() >= 2 && t[t.len() - 2] == b' ' {
                    kind = I_HARD;
                }
                let sp = t.iter().rev().take_while(|&&c| c == b' ').count() as u32;
                self.nm(last).text.1 -= sp;
            }
        }
        let k = self.new_inl(kind);
        self.append(root, k);
        let mut p = pos + 1;
        while p < e && (self.leaf[p] == b' ' || self.leaf[p] == b'\t') {
            p += 1;
        }
        p
    }

    fn backslash(&mut self, root: u16, pos: usize, e: usize) -> usize {
        let next = if pos + 1 < e { self.leaf[pos + 1] } else { 0 };
        if next == b'\n' {
            let k = self.new_inl(I_HARD);
            self.append(root, k);
            let mut p = pos + 2;
            while p < e && (self.leaf[p] == b' ' || self.leaf[p] == b'\t') {
                p += 1;
            }
            p
        } else if pos + 1 < e && is_ascii_punct(next) {
            self.text_node(root, pos + 1, pos + 2);
            pos + 2
        } else {
            self.lit_node(root, b"\\");
            pos + 1
        }
    }

    fn backticks(&mut self, root: u16, pos: usize, e: usize) -> usize {
        let run = self.leaf[pos..e].iter().take_while(|&&c| c == b'`').count();
        let after = pos + run;
        let mut q = after;
        while q < e {
            if self.leaf[q] != b'`' {
                q += 1;
                continue;
            }
            let r = self.leaf[q..e].iter().take_while(|&&c| c == b'`').count();
            if r == run {
                // The code span's content: line endings as spaces, one space
                // stripped from each end where both are spaces and it is
                // not all spaces.
                let k = self.new_inl(I_CODE);
                let a0 = self.ilen;
                let mut n = 0;
                for i in after..q {
                    if a0 + n >= ITEXT {
                        self.over = true;
                        return e;
                    }
                    let c = self.leaf[i];
                    self.itext[a0 + n] = if c == b'\n' { b' ' } else { c };
                    n += 1;
                }
                let body = &self.itext[a0..a0 + n];
                let (mut s, mut l) = (a0, n);
                if n >= 2
                    && body[0] == b' '
                    && body[n - 1] == b' '
                    && body.iter().any(|&c| c != b' ')
                {
                    s += 1;
                    l -= 2;
                }
                self.ilen = a0 + n;
                self.nm(k).text = (s as u32, l as u32);
                self.append(root, k);
                return q + r;
            }
            q += r;
        }
        self.text_node(root, pos, after);
        after
    }

    fn delim(&mut self, root: u16, pos: usize, e: usize, a: usize) -> usize {
        let c = self.leaf[pos];
        let run = self.leaf[pos..e].iter().take_while(|&&x| x == c).count();
        let subject = &self.leaf[..e];
        let before = if pos == a {
            b'\n' as u32
        } else {
            cp_before(subject, pos)
        };
        let after = if pos + run < e {
            cp_at(subject, pos + run).0
        } else {
            b'\n' as u32
        };
        let after_ws = is_uws(after);
        let after_p = is_upunct(after);
        let before_ws = is_uws(before);
        let before_p = is_upunct(before);
        let left = !after_ws && (!after_p || before_ws || before_p);
        let right = !before_ws && (!before_p || after_ws || after_p);
        let (can_open, can_close) = if c == b'_' {
            (left && (!right || before_p), right && (!left || after_p))
        } else {
            (left, right)
        };
        let k = self.text_node(root, pos, pos + run);
        let is_delim = c != b'~' || run <= 2;
        if is_delim && (can_open || can_close) {
            if self.ndelims >= MAX_DELIMS {
                self.over = true;
                return e;
            }
            let d = self.ndelims as u16;
            self.ndelims += 1;
            self.delims[d as usize] = Delim {
                node: k,
                ch: c,
                num: run as u32,
                orig: run as u32,
                prev: self.dtop,
                next: NO,
                can_open,
                can_close,
            };
            if self.dtop != NO {
                self.delims[self.dtop as usize].next = d;
            }
            self.dtop = d;
        }
        pos + run
    }

    fn remove_delim(&mut self, d: u16) {
        let Delim { prev, next, .. } = self.delims[d as usize];
        if prev != NO {
            self.delims[prev as usize].next = next;
        }
        if next != NO {
            self.delims[next as usize].prev = prev;
        } else {
            self.dtop = prev;
        }
    }

    fn push_bracket(&mut self, node: u16, index: usize, image: bool) {
        if self.btop != NO {
            self.brackets[self.btop as usize].bracket_after = true;
        }
        if self.nbrackets >= MAX_BRACKETS {
            self.over = true;
            return;
        }
        let k = self.nbrackets as u16;
        self.nbrackets += 1;
        self.brackets[k as usize] = Bracket {
            node,
            prev: self.btop,
            prev_delim: self.dtop,
            index: index as u32,
            image,
            active: true,
            bracket_after: false,
        };
        self.btop = k;
    }

    fn close_bracket(&mut self, root: u16, pos: usize, e: usize, a: usize) -> usize {
        let _ = a;
        let opener = self.btop;
        if opener == NO {
            self.lit_node(root, b"]");
            return pos + 1;
        }
        let o = self.brackets[opener as usize];
        if !o.active {
            self.lit_node(root, b"]");
            self.btop = o.prev;
            return pos + 1;
        }
        let mut p = pos + 1;
        let mut dest: Option<(usize, usize)> = None;
        let mut title: Option<(usize, usize)> = None;
        let mut via_ref: Option<Ref> = None;
        let mut matched = false;
        let s_end = e;
        // An inline link.
        if p < s_end && self.leaf[p] == b'(' {
            let subject = &self.leaf[..s_end];
            let q = spnl(subject, p + 1);
            if let Some((d, dend)) = link_dest(subject, q) {
                let mut r = spnl(subject, dend);
                let mut t = None;
                if r > dend {
                    if let Some((tt, tend)) = link_title(subject, r) {
                        t = Some(tt);
                        r = spnl(subject, tend);
                    }
                }
                if r < s_end && subject[r] == b')' {
                    dest = Some(d);
                    title = t;
                    p = r + 1;
                    matched = true;
                }
            }
        }
        if !matched {
            // A reference link: full, collapsed or shortcut.
            let subject = &self.leaf[..s_end];
            let n = link_label(subject, p).unwrap_or(0);
            let label = if n > 2 {
                Some((p + 1, p + n - 1))
            } else if !o.bracket_after {
                Some((o.index as usize, pos))
            } else {
                None
            };
            if let Some((la, lb)) = label {
                // A label of at most 999 characters.
                if lb - la <= 999 * 4 {
                    let mut norm = [0u8; 1024 * 4];
                    if let Some(nl) = normalize_label(&subject[la..lb], &mut norm) {
                        if nl > 0 {
                            if let Some(r) = self.find_ref(&norm[..nl]) {
                                via_ref = Some(r);
                                matched = true;
                                p = if n > 0 { p + n } else { pos + 1 };
                            }
                        }
                    }
                }
            }
        }
        if !matched {
            self.btop = o.prev;
            self.lit_node(root, b"]");
            return pos + 1;
        }
        let k = self.new_inl(if o.image { I_IMAGE } else { I_LINK });
        if let Some(r) = via_ref {
            let d = (r.dest.0 as usize, (r.dest.0 + r.dest.1) as usize);
            let t = (r.title.0 as usize, (r.title.0 + r.title.1) as usize);
            let mut tmp = [0u8; 0];
            let _ = &mut tmp;
            let da = self.ilen;
            let ok = da + (d.1 - d.0) + (t.1 - t.0) <= ITEXT;
            if ok {
                let rd = &self.rarena[d.0..d.1];
                self.itext[da..da + rd.len()].copy_from_slice(rd);
                let ta = da + rd.len();
                let rt = &self.rarena[t.0..t.1];
                self.itext[ta..ta + rt.len()].copy_from_slice(rt);
                self.ilen = ta + rt.len();
                self.nm(k).dest = (da as u32, (d.1 - d.0) as u32);
                self.nm(k).title = (ta as u32, (t.1 - t.0) as u32);
            } else {
                self.over = true;
            }
        } else {
            let d = dest.unwrap_or((0, 0));
            let da = self.ilen;
            let mut at = da;
            let ok = unescape_within(&self.leaf, d, &mut self.itext, &mut at);
            let ta = at;
            let ok = ok
                && match title {
                    Some(t) => unescape_within(&self.leaf, t, &mut self.itext, &mut at),
                    None => true,
                };
            if !ok {
                self.over = true;
            }
            self.ilen = at;
            self.nm(k).dest = (da as u32, (ta - da) as u32);
            self.nm(k).title = (ta as u32, (at - ta) as u32);
        }
        // The nodes after the opener become the link's.
        let mut t = self.n(o.node).next;
        while t != NO {
            let next = self.n(t).next;
            self.unlink_inl(t);
            self.append(k, t);
            t = next;
        }
        self.append(root, k);
        self.process_emphasis(o.prev_delim);
        self.btop = o.prev;
        self.unlink_inl(o.node);
        if !o.image {
            let mut b = self.btop;
            while b != NO {
                if !self.brackets[b as usize].image {
                    self.brackets[b as usize].active = false;
                }
                b = self.brackets[b as usize].prev;
            }
        }
        p
    }

    fn angle(&mut self, root: u16, pos: usize, e: usize) -> usize {
        let s = &self.leaf[pos..e];
        // An autolink: a URI, or an email address.
        if let Some(n) = uri_autolink(s) {
            let k = self.new_inl(I_LINK);
            let d = self.tput_leaf(pos + 1, pos + n - 1);
            self.nm(k).dest = d;
            self.append(root, k);
            self.text_node(k, pos + 1, pos + n - 1);
            return pos + n;
        }
        if let Some(n) = email_autolink(s) {
            let k = self.new_inl(I_LINK);
            let a0 = self.ilen;
            self.tput(b"mailto:");
            let d = self.tput_leaf(pos + 1, pos + n - 1);
            self.nm(k).dest = (a0 as u32, d.1 + 7);
            self.append(root, k);
            self.text_node(k, pos + 1, pos + n - 1);
            return pos + n;
        }
        if let Some(n) = raw_html(s) {
            let k = self.new_inl(I_HTML);
            let t = self.tput_leaf(pos, pos + n);
            self.nm(k).text = t;
            self.append(root, k);
            return pos + n;
        }
        self.lit_node(root, b"<");
        pos + 1
    }

    fn tput_leaf(&mut self, a: usize, e: usize) -> (u32, u32) {
        let a0 = self.ilen;
        if a0 + (e - a) > ITEXT {
            self.over = true;
            return (0, 0);
        }
        self.itext[a0..a0 + (e - a)].copy_from_slice(&self.leaf[a..e]);
        self.ilen += e - a;
        (a0 as u32, (e - a) as u32)
    }

    fn process_emphasis(&mut self, bottom: u16) {
        // The lowest opener searched, per character, closer-can-open and
        // length mod 3.
        let mut openers_bottom = [[bottom; 6]; 3];
        let ci = |c: u8| match c {
            b'_' => 0,
            b'*' => 1,
            _ => 2,
        };
        // The first delimiter above `bottom`.
        let mut closer = self.dtop;
        while closer != NO && self.delims[closer as usize].prev != bottom {
            closer = self.delims[closer as usize].prev;
        }
        while closer != NO {
            let cd = self.delims[closer as usize];
            if !cd.can_close {
                closer = cd.next;
                continue;
            }
            let obi = (if cd.can_open { 3 } else { 0 }) + (cd.orig % 3) as usize;
            let mut opener = cd.prev;
            let mut found = false;
            while opener != NO && opener != bottom && opener != openers_bottom[ci(cd.ch)][obi] {
                let od = self.delims[opener as usize];
                let odd = (cd.can_open || od.can_close)
                    && !cd.orig.is_multiple_of(3)
                    && (od.orig + cd.orig).is_multiple_of(3);
                if od.ch == cd.ch && od.can_open && (cd.ch == b'~' || !odd) {
                    found = true;
                    break;
                }
                opener = od.prev;
            }
            let old_closer = closer;
            if !found {
                closer = cd.next;
                openers_bottom[ci(cd.ch)][obi] = cd.prev;
                if !cd.can_open {
                    self.remove_delim(old_closer);
                }
                continue;
            }
            let od = self.delims[opener as usize];
            if cd.ch == b'~' {
                if od.num != cd.num {
                    closer = cd.next;
                    continue;
                }
                let k = self.new_inl(I_DEL);
                self.wrap_between(od.node, cd.node, k);
                self.remove_between(opener, closer);
                let next = cd.next;
                self.unlink_inl(od.node);
                self.remove_delim(opener);
                self.unlink_inl(cd.node);
                self.remove_delim(closer);
                closer = next;
                continue;
            }
            let use_delims = if cd.num >= 2 && od.num >= 2 { 2 } else { 1 };
            self.delims[opener as usize].num -= use_delims;
            self.delims[closer as usize].num -= use_delims;
            self.nm(od.node).text.1 -= use_delims;
            self.nm(cd.node).text.1 -= use_delims;
            let k = self.new_inl(if use_delims == 1 { I_EMPH } else { I_STRONG });
            self.wrap_between(od.node, cd.node, k);
            self.remove_between(opener, closer);
            if self.delims[opener as usize].num == 0 {
                self.unlink_inl(od.node);
                self.remove_delim(opener);
            }
            if self.delims[closer as usize].num == 0 {
                self.unlink_inl(cd.node);
                let next = self.delims[closer as usize].next;
                self.remove_delim(closer);
                closer = next;
            }
            if self.over {
                return;
            }
        }
        while self.dtop != NO && self.dtop != bottom {
            let t = self.dtop;
            self.remove_delim(t);
        }
    }

    /// Move the nodes between `a` and `b` into `k`, placed after `a`.
    fn wrap_between(&mut self, a: u16, b: u16, k: u16) {
        let mut t = self.n(a).next;
        while t != NO && t != b {
            let next = self.n(t).next;
            self.unlink_inl(t);
            self.append(k, t);
            t = next;
        }
        self.insert_after(a, k);
    }

    fn remove_between(&mut self, opener: u16, closer: u16) {
        let mut d = self.delims[closer as usize].prev;
        while d != NO && d != opener {
            let prev = self.delims[d as usize].prev;
            self.remove_delim(d);
            d = prev;
        }
    }

    /// Adjacent text nodes become one (as cmark does before its extensions
    /// read the text).
    fn consolidate(&mut self, root: u16) {
        let mut k = root;
        loop {
            if self.n(k).kind == I_TEXT {
                self.merge_from(k);
            }
            let first = self.n(k).first;
            if first != NO {
                k = first;
                continue;
            }
            loop {
                if k == root {
                    return;
                }
                let next = self.n(k).next;
                if next != NO {
                    k = next;
                    break;
                }
                k = self.n(k).parent;
                if k == NO {
                    return;
                }
            }
        }
    }

    /// Merge the text nodes that follow text node `k` into it.
    fn merge_from(&mut self, k: u16) {
        loop {
            let next = self.n(k).next;
            if next == NO || self.n(next).kind != I_TEXT {
                return;
            }
            let (a, n) = self.n(k).text;
            let (b, m) = self.n(next).text;
            if a + n == b {
                self.nm(k).text.1 = n + m;
            } else {
                // Copy both to the end of the arena.
                let at = self.ilen;
                if at + (n + m) as usize > ITEXT {
                    self.over = true;
                    return;
                }
                // By bytes: `copy_within`'s panic message would be a
                // table of pointers in a PIC module.
                for k in 0..n as usize {
                    self.itext[at + k] = self.itext[a as usize + k];
                }
                for k in 0..m as usize {
                    self.itext[at + n as usize + k] = self.itext[b as usize + k];
                }
                self.ilen = at + (n + m) as usize;
                self.nm(k).text = (at as u32, n + m);
            }
            self.unlink_inl(next);
        }
    }

    fn render_inl(&mut self, root: u16, out: &mut Out) {
        let mut k = self.n(root).first;
        if k == NO {
            return;
        }
        // Inside an image: its description is plain text.
        let mut plain = 0u32;
        let mut link_depth = 0u32;
        let mut entering = true;
        loop {
            let n = *self.n(k);
            if entering {
                match n.kind {
                    I_TEXT => {
                        let t = &self.itext[n.text.0 as usize..(n.text.0 + n.text.1) as usize];
                        if self.gfm && link_depth == 0 && plain == 0 {
                            write_autolinked(t, out);
                        } else {
                            out.esc(t);
                        }
                    }
                    I_SOFT => out.byte(b'\n'),
                    I_HARD => {
                        if plain == 0 {
                            out.put(b"<br />");
                        }
                        out.byte(b'\n');
                    }
                    I_CODE => {
                        let t = &self.itext[n.text.0 as usize..(n.text.0 + n.text.1) as usize];
                        if plain == 0 {
                            out.put(b"<code>");
                        }
                        out.esc(t);
                        if plain == 0 {
                            out.put(b"</code>");
                        }
                    }
                    I_HTML => {
                        let t = &self.itext[n.text.0 as usize..(n.text.0 + n.text.1) as usize];
                        out.put(t);
                    }
                    I_EMPH | I_STRONG | I_DEL if plain == 0 => {
                        out.byte(b'<');
                        out.put(emph_name(n.kind));
                        out.byte(b'>');
                    }
                    I_LINK => {
                        link_depth += 1;
                        if plain == 0 {
                            out.put(b"<a href=\"");
                            let d = &self.itext[n.dest.0 as usize..(n.dest.0 + n.dest.1) as usize];
                            out.url(d);
                            out.put(b"\"");
                            if n.title.1 > 0 {
                                out.put(b" title=\"");
                                let t = &self.itext
                                    [n.title.0 as usize..(n.title.0 + n.title.1) as usize];
                                out.esc(t);
                                out.put(b"\"");
                            }
                            out.put(b">");
                        }
                    }
                    I_IMAGE => {
                        if plain == 0 {
                            out.put(b"<img src=\"");
                            let d = &self.itext[n.dest.0 as usize..(n.dest.0 + n.dest.1) as usize];
                            out.url(d);
                            out.put(b"\" alt=\"");
                        }
                        plain += 1;
                    }
                    _ => {}
                }
                if n.first != NO {
                    k = n.first;
                    continue;
                }
                if matches!(n.kind, I_EMPH | I_STRONG | I_DEL | I_LINK | I_IMAGE) {
                    // Empty: closed at once.
                    self.close_inl(k, &mut plain, &mut link_depth, out);
                }
            } else {
                self.close_inl(k, &mut plain, &mut link_depth, out);
            }
            let next = self.n(k).next;
            if next != NO {
                k = next;
                entering = true;
            } else {
                k = self.n(k).parent;
                if k == root || k == NO {
                    return;
                }
                entering = false;
            }
        }
    }

    fn close_inl(&mut self, k: u16, plain: &mut u32, link_depth: &mut u32, out: &mut Out) {
        let n = *self.n(k);
        match n.kind {
            I_EMPH | I_STRONG | I_DEL if *plain == 0 => {
                out.put(b"</");
                out.put(emph_name(n.kind));
                out.byte(b'>');
            }
            I_LINK => {
                *link_depth -= 1;
                if *plain == 0 {
                    out.put(b"</a>");
                }
            }
            I_IMAGE => {
                *plain -= 1;
                if *plain == 0 {
                    out.put(b"\"");
                    if n.title.1 > 0 {
                        out.put(b" title=\"");
                        let t = &self.itext[n.title.0 as usize..(n.title.0 + n.title.1) as usize];
                        out.esc(t);
                        out.put(b"\"");
                    }
                    out.put(b" />");
                }
            }
            _ => {}
        }
    }
}

/// `em`, `strong` or `del`: offsets into one string, so no table of
/// pointers.
fn emph_name(kind: u8) -> &'static [u8] {
    const NAMES: &[u8] = b"emstrongdel";
    let (a, e) = match kind {
        I_EMPH => (0, 2),
        I_STRONG => (2, 8),
        _ => (8, 11),
    };
    &NAMES[a..e]
}

struct ListData {
    ordered: bool,
    bullet: u8,
    delim: u8,
    start: u32,
    marker_offset: u32,
    padding: u32,
}

fn trim_sp(s: &[u8]) -> &[u8] {
    let mut a = 0;
    let mut e = s.len();
    while a < e && is_sp_tab(s[a]) {
        a += 1;
    }
    while e > a && is_sp_tab(s[e - 1]) {
        e -= 1;
    }
    &s[a..e]
}

/// HTML block start condition `t` (1 to 7) at `s` (§4.6).
fn html_opens(t: u8, s: &[u8]) -> bool {
    let after_name = |s: &[u8], n: usize| match s.get(n) {
        None => true,
        Some(&c) => is_hws(c) || c == b'>',
    };
    match t {
        1 => b"script,pre,textarea,style".split(|&c| c == b',').any(|p| {
            s.len() > p.len() && s[0] == b'<' && starts_ci(&s[1..], p) && after_name(s, p.len() + 1)
        }),
        2 => s.starts_with(b"<!--"),
        3 => s.starts_with(b"<?"),
        4 => s.len() > 2 && s.starts_with(b"<!") && s[2].is_ascii_alphabetic(),
        5 => s.starts_with(b"<![CDATA["),
        6 => {
            let from = if s.get(1).copied() == Some(b'/') {
                2
            } else {
                1
            };
            let n = s[from.min(s.len())..]
                .iter()
                .take_while(|c| c.is_ascii_alphanumeric())
                .count();
            let name = &s[from.min(s.len())..from.min(s.len()) + n];
            let known = BLOCK_TAGS
                .split(|&c| c == b',')
                .any(|t| name.eq_ignore_ascii_case(t));
            known
                && match s.get(from + n) {
                    None => true,
                    Some(&c) if is_hws(c) || c == b'>' => true,
                    Some(&b'/') => s.get(from + n + 1).copied() == Some(b'>'),
                    _ => false,
                }
        }
        7 => {
            let n = if s.get(1).copied() == Some(b'/') {
                close_tag(s)
            } else {
                open_tag(s)
            };
            match n {
                Some(n) => s[n..].iter().all(|&c| is_hws(c)),
                None => false,
            }
        }
        _ => false,
    }
}

/// HTML block end condition `t` (1 to 5) met in `s`.
fn html_closes(t: u8, s: &[u8]) -> bool {
    match t {
        1 => {
            find_ci(s, b"</script>")
                || find_ci(s, b"</pre>")
                || find_ci(s, b"</textarea>")
                || find_ci(s, b"</style>")
        }
        2 => find(s, b"-->"),
        3 => find(s, b"?>"),
        4 => has(s, b'>'),
        5 => find(s, b"]]>"),
        _ => false,
    }
}

/// Optional spaces or tabs, one optional line ending, and more.
fn spnl(s: &[u8], mut p: usize) -> usize {
    while p < s.len() && is_sp_tab(s[p]) {
        p += 1;
    }
    if p < s.len() && s[p] == b'\n' {
        p += 1;
        while p < s.len() && is_sp_tab(s[p]) {
            p += 1;
        }
    }
    p
}

/// A link label at `s[p]` (`[`): its length with the brackets (§4.7).
fn link_label(s: &[u8], p: usize) -> Option<usize> {
    if s.get(p).copied() != Some(b'[') {
        return None;
    }
    let mut i = p + 1;
    let mut chars = 0;
    while i < s.len() {
        match s[i] {
            b']' => return Some(i + 1 - p),
            b'[' => return None,
            b'\\' if i + 1 < s.len() => i += 2,
            _ => i += 1,
        }
        chars += 1;
        if chars > 1000 {
            return None;
        }
    }
    None
}

/// A link destination at `s[p]`: its span (unescaped later) and where it
/// ends.
fn link_dest(s: &[u8], p: usize) -> Option<((usize, usize), usize)> {
    if s.get(p).copied() == Some(b'<') {
        let mut i = p + 1;
        while i < s.len() {
            match s[i] {
                b'>' => return Some(((p + 1, i), i + 1)),
                b'<' | b'\n' => return None,
                b'\\' if i + 1 < s.len() => i += 2,
                _ => i += 1,
            }
        }
        return None;
    }
    let mut i = p;
    let mut depth = 0u32;
    while i < s.len() {
        let c = s[i];
        if c == b'\\' && i + 1 < s.len() && is_ascii_punct(s[i + 1]) {
            i += 2;
        } else if c == b'(' {
            depth += 1;
            i += 1;
        } else if c == b')' {
            if depth == 0 {
                break;
            }
            depth -= 1;
            i += 1;
        } else if c <= 0x20 || c == 0x7F {
            break;
        } else {
            i += 1;
        }
    }
    if i == p && s.get(i).copied() != Some(b')') {
        return None;
    }
    if depth != 0 {
        return None;
    }
    Some(((p, i), i))
}

/// A link title at `s[p]`: its span (without delimiters) and where it ends.
fn link_title(s: &[u8], p: usize) -> Option<((usize, usize), usize)> {
    let open = *s.get(p)?;
    let close = match open {
        b'"' => b'"',
        b'\'' => b'\'',
        b'(' => b')',
        _ => return None,
    };
    let mut i = p + 1;
    while i < s.len() {
        let c = s[i];
        if c == b'\\' && i + 1 < s.len() {
            i += 2;
            continue;
        }
        if c == close {
            return Some(((p + 1, i), i + 1));
        }
        if open == b'(' && c == b'(' {
            return None;
        }
        if c == b'\n' && s.get(i + 1).is_some_and(|&n| n == b'\n') {
            return None;
        }
        i += 1;
    }
    None
}

/// Backslash escapes and references of `s` resolved into `out` at `*at`.
fn unescape(s: &[u8], out: &mut [u8], at: &mut usize) -> bool {
    let mut i = 0;
    while i < s.len() {
        let c = s[i];
        if c == b'\\' && i + 1 < s.len() && is_ascii_punct(s[i + 1]) {
            if *at >= out.len() {
                return false;
            }
            out[*at] = s[i + 1];
            *at += 1;
            i += 2;
            continue;
        }
        if c == b'&' {
            if let Some((c1, c2, len)) = entity_at(s, i) {
                if !put_utf8(c1, out, at) || (c2 != 0 && !put_utf8(c2, out, at)) {
                    return false;
                }
                i += len;
                continue;
            }
        }
        if *at >= out.len() {
            return false;
        }
        out[*at] = c;
        *at += 1;
        i += 1;
    }
    true
}

fn unescape_within(leaf: &[u8], r: (usize, usize), out: &mut [u8], at: &mut usize) -> bool {
    unescape(&leaf[r.0..r.1], out, at)
}

/// A link label normalised (§4.7): whitespace collapsed and trimmed, case
/// folded. Its length in `out`; `None` when it does not fit.
fn normalize_label(s: &[u8], out: &mut [u8]) -> Option<usize> {
    let mut n = 0usize;
    let mut space = false;
    let mut ok = true;
    let mut i = 0;
    while i < s.len() {
        let (c, len) = cp_at(s, i);
        i += len;
        if c == b' ' as u32 || c == b'\t' as u32 || c == b'\n' as u32 || c == b'\r' as u32 {
            space = n > 0;
            continue;
        }
        if space {
            if n >= out.len() {
                return None;
            }
            out[n] = b' ';
            n += 1;
            space = false;
        }
        fold(c, &mut |f| {
            if !put_utf8(f, out, &mut n) {
                ok = false;
            }
        });
    }
    ok.then_some(n)
}

/// The `[ ]`, `[x]` or `[X]` of a GFM task list item at the start of its
/// paragraph, and the whitespace after: its length.
fn task_len(s: &[u8]) -> Option<usize> {
    let mut i = 0;
    while i < s.len() && s[i] == b' ' {
        i += 1;
    }
    if s.len() < i + 4 || s[i] != b'[' || s[i + 2] != b']' {
        return None;
    }
    if !matches!(s[i + 1], b' ' | b'\t' | b'x' | b'X') {
        return None;
    }
    let after = s[i + 3];
    if !(is_sp_tab(after) || after == b'\n') {
        return None;
    }
    Some(i + 4)
}

/// A GFM delimiter row: its number of cells.
fn delimiter_row(row: &[u8]) -> Option<usize> {
    let row = trim_sp(row);
    if row.is_empty() {
        return None;
    }
    let mut cells = [(0usize, 0usize); MAX_COLS];
    let n = split_row(row, &mut cells);
    if n == 0 {
        return None;
    }
    for &(a, e) in &cells[..n] {
        let c = trim_sp(&row[a..e]);
        let c = c.strip_prefix(b":").unwrap_or(c);
        let c = c.strip_suffix(b":").unwrap_or(c);
        if c.is_empty() || !c.iter().all(|&x| x == b'-') {
            return None;
        }
    }
    Some(n)
}

/// The cells of a table row: their spans, a leading and trailing pipe
/// dropped, `\|` not a separator. Their number (at most `MAX_COLS`).
fn split_row(row: &[u8], cells: &mut [(usize, usize); MAX_COLS]) -> usize {
    let mut a = 0;
    let mut e = row.len();
    while a < e && is_sp_tab(row[a]) {
        a += 1;
    }
    while e > a && is_sp_tab(row[e - 1]) {
        e -= 1;
    }
    if a < e && row[a] == b'|' {
        a += 1;
    }
    if e > a && row[e - 1] == b'|' && !(e >= 2 && row[e - 2] == b'\\') {
        e -= 1;
    }
    let mut n = 0;
    let mut start = a;
    let mut i = a;
    while i < e {
        if row[i] == b'\\' && i + 1 < e {
            i += 2;
            continue;
        }
        if row[i] == b'|' {
            if n < MAX_COLS {
                cells[n] = (start, i);
                n += 1;
            }
            start = i + 1;
        }
        i += 1;
    }
    if n < MAX_COLS && (start < e || a < e || n == 0) {
        cells[n] = (start, e.max(start));
        n += 1;
    }
    n
}

/// A URI autolink at `s[0]` (`<`): its length (§6.5).
fn uri_autolink(s: &[u8]) -> Option<usize> {
    let mut i = 1;
    if !s.get(i)?.is_ascii_alphabetic() {
        return None;
    }
    i += 1;
    while i < s.len() && (s[i].is_ascii_alphanumeric() || matches!(s[i], b'+' | b'.' | b'-')) {
        i += 1;
    }
    let scheme = i - 1;
    if !(2..=32).contains(&scheme) || s.get(i).copied() != Some(b':') {
        return None;
    }
    i += 1;
    while i < s.len() && s[i] > 0x20 && s[i] != b'<' && s[i] != b'>' {
        i += 1;
    }
    (s.get(i).copied() == Some(b'>')).then_some(i + 1)
}

/// An email autolink at `s[0]` (`<`): its length (§6.5).
fn email_autolink(s: &[u8]) -> Option<usize> {
    let mut i = 1;
    while i < s.len()
        && (s[i].is_ascii_alphanumeric() || b".!#$%&'*+/=?^_`{|}~-".iter().any(|&c| c == s[i]))
    {
        i += 1;
    }
    if i == 1 || s.get(i).copied() != Some(b'@') {
        return None;
    }
    i += 1;
    loop {
        // A label: alphanumeric at both ends, hyphens inside, at most 63.
        let st = i;
        while i < s.len() && (s[i].is_ascii_alphanumeric() || s[i] == b'-') {
            i += 1;
        }
        let lab = &s[st..i];
        if lab.is_empty()
            || lab.len() > 63
            || !lab[0].is_ascii_alphanumeric()
            || !lab[lab.len() - 1].is_ascii_alphanumeric()
        {
            return None;
        }
        match s.get(i) {
            Some(&b'.') => i += 1,
            Some(&b'>') => return Some(i + 1),
            _ => return None,
        }
    }
}

// --- GFM extended autolinks -------------------------------------------------------

/// Text, with GFM's extended autolinks (www, http, https and ftp URLs and
/// email addresses) made links (GFM §6.9).
fn write_autolinked(t: &[u8], out: &mut Out) {
    let mut i = 0;
    let mut done = 0;
    while i < t.len() {
        let c = t[i];
        let boundary =
            i == 0 || matches!(t[i - 1], b' ' | b'\t' | b'\n' | b'*' | b'_' | b'~' | b'(');
        let mut link: Option<(usize, usize, &[u8])> = None;
        if boundary && (c == b'w' || c == b'W') && t[i..].starts_with(b"www.") {
            if let Some(e) = ext_url(t, i, i) {
                link = Some((i, e, b"http://"));
            }
        } else if boundary && (c == b'h' || c == b'f') {
            for scheme in b"https://,http://,ftp://".split(|&c| c == b',') {
                if t[i..].starts_with(scheme) {
                    if let Some(e) = ext_url(t, i, i + scheme.len()) {
                        link = Some((i, e, b""));
                    }
                    break;
                }
            }
        } else if c == b'@' {
            if let Some((a, e)) = ext_email(t, i, done) {
                out.esc(&t[done..a]);
                out.put(b"<a href=\"mailto:");
                out.url(&t[a..e]);
                out.put(b"\">");
                out.esc(&t[a..e]);
                out.put(b"</a>");
                done = e;
                i = e;
                continue;
            }
        }
        if let Some((a, e, prefix)) = link {
            out.esc(&t[done..a]);
            out.put(b"<a href=\"");
            out.url(prefix);
            out.url(&t[a..e]);
            out.put(b"\">");
            out.esc(&t[a..e]);
            out.put(b"</a>");
            done = e;
            i = e;
            continue;
        }
        i += 1;
    }
    out.esc(&t[done..]);
}

/// An extended URL starting at `t[a]` whose domain starts at `t[d]`: where
/// it ends.
fn ext_url(t: &[u8], a: usize, d: usize) -> Option<usize> {
    // A valid domain: segments of alphanumerics, `_` and `-` split by `.`,
    // at least one `.` and no `_` in the last two segments.
    let mut i = d;
    let mut dots = 0;
    let mut seg_start = d;
    let mut under = [false; 2];
    let mut seg_under = false;
    while i < t.len() {
        let c = t[i];
        if c.is_ascii_alphanumeric() || c == b'-' || c >= 0x80 {
            i += 1;
        } else if c == b'_' {
            seg_under = true;
            i += 1;
        } else if c == b'.' {
            if i + 1 < t.len()
                && (t[i + 1].is_ascii_alphanumeric()
                    || matches!(t[i + 1], b'-' | b'_')
                    || t[i + 1] >= 0x80)
            {
                dots += 1;
                under = [under[1], seg_under];
                seg_under = false;
                seg_start = i + 1;
                i += 1;
            } else {
                break;
            }
        } else {
            break;
        }
    }
    let _ = seg_start;
    under = [under[1], seg_under];
    if dots == 0 || i == d || under[0] || under[1] {
        return None;
    }
    // The path: up to whitespace or `<`.
    while i < t.len() && !matches!(t[i], b' ' | b'\t' | b'\n' | b'\r' | b'<') {
        i += 1;
    }
    // Trailing punctuation, unbalanced `)` and an entity-like `&x;` are not
    // part of it.
    loop {
        if i <= a {
            return None;
        }
        let c = t[i - 1];
        if matches!(
            c,
            b'?' | b'!' | b'.' | b',' | b':' | b'*' | b'_' | b'~' | b'\'' | b'"'
        ) {
            i -= 1;
            continue;
        }
        if c == b')' {
            let opens = t[a..i].iter().filter(|&&x| x == b'(').count();
            let closes = t[a..i].iter().filter(|&&x| x == b')').count();
            if closes > opens {
                i -= 1;
                continue;
            }
        }
        if c == b';' {
            let mut k = i - 1;
            while k > a && t[k - 1].is_ascii_alphanumeric() {
                k -= 1;
            }
            if k > a && k < i - 1 && t[k - 1] == b'&' {
                i = k - 1;
                continue;
            }
        }
        break;
    }
    (i > d).then_some(i)
}

/// An extended email autolink around the `@` at `t[at]`, not before
/// `t[from]`: its span.
fn ext_email(t: &[u8], at: usize, from: usize) -> Option<(usize, usize)> {
    let mut a = at;
    while a > from
        && (t[a - 1].is_ascii_alphanumeric() || matches!(t[a - 1], b'.' | b'-' | b'_' | b'+'))
    {
        a -= 1;
    }
    if a == at {
        return None;
    }
    if a > 0 && (t[a - 1].is_ascii_alphanumeric() || t[a - 1] >= 0x80 || t[a - 1] == b'/') {
        return None;
    }
    let mut e = at + 1;
    let mut dots = 0;
    while e < t.len() && (t[e].is_ascii_alphanumeric() || matches!(t[e], b'-' | b'_' | b'.')) {
        if t[e] == b'.' {
            if e + 1 < t.len() && t[e + 1].is_ascii_alphanumeric() {
                dots += 1;
            } else {
                break;
            }
        }
        e += 1;
    }
    if e == at + 1 || dots == 0 {
        return None;
    }
    let last = t[e - 1];
    if last == b'-' || last == b'_' {
        return None;
    }
    Some((a, e))
}

/// Where `s` first is not UTF-8 (well-formed sequences only, as
/// `str::from_utf8` judges; which a module does not link).
pub fn invalid_utf8(s: &[u8]) -> Option<usize> {
    let mut i = 0;
    while i < s.len() {
        let b = s[i];
        let (len, lo, hi) = match b {
            0x00..=0x7F => {
                i += 1;
                continue;
            }
            0xC2..=0xDF => (2, 0x80, 0xBF),
            0xE0 => (3, 0xA0, 0xBF),
            0xED => (3, 0x80, 0x9F),
            0xE1..=0xEF => (3, 0x80, 0xBF),
            0xF0 => (4, 0x90, 0xBF),
            0xF4 => (4, 0x80, 0x8F),
            0xF1..=0xF3 => (4, 0x80, 0xBF),
            _ => return Some(i),
        };
        for k in 1..len {
            let (l, h) = if k == 1 { (lo, hi) } else { (0x80, 0xBF) };
            match s.get(i + k) {
                Some(&c) if (l..=h).contains(&c) => {}
                _ => return Some(i),
            }
        }
        i += len;
    }
    None
}
