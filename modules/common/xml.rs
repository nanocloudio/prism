//! XML 1.0 (Fifth Edition) with Namespaces in XML 1.0 (Third Edition): a
//! pull parser over a whole document held in memory, `no_std` and without
//! allocation.
//!
//! The caller owns every buffer ([`Store`]): the bytes the internal subset
//! declares (entity replacement texts, attribute defaults), one event's text,
//! the namespace URIs in scope, and fixed tables for entities, attribute
//! declarations, notations, open elements, one start tag's attributes and
//! namespace bindings. A table or buffer that fills is a [`Fault::Bound`],
//! never a reallocation. The parser holds no recursion: entity expansion runs
//! on an explicit stack of [`MAX_FRAMES`] frames, content models on one of
//! [`MAX_GROUPS`] groups, and element nesting is the `open` table's length,
//! so it runs on the RP2350's small stack.
//!
//! What it is, as the specification names a processor:
//!
//! - **Non-validating.** It reads the internal subset: general and parameter
//!   entities, attribute-list declarations (defaults, and normalisation of
//!   tokenized types) and notations; element declarations are checked for
//!   syntax only. It never loads an external entity or the external subset,
//!   as a non-validating processor may: a reference to an external parsed
//!   entity in content is reported as [`Event::Skipped`], and after a
//!   reference to a parameter entity it did not read, entity and
//!   attribute-list declarations are not processed (§5.1) unless the
//!   document is `standalone="yes"`.
//! - **Well-formedness errors are fatal** ([`Fault::Malformed`]), with the
//!   document offset and line and column (in characters, from 1). An error
//!   inside an entity's replacement text is located at the reference.
//! - **Bounded.** Entity expansion is charged to [`Options::expansion_limit`]
//!   (the bytes of replacement text read, counted again at each reference),
//!   so a "billion laughs" document stops with [`Fault::Bound`] after that
//!   many bytes rather than hanging.
//! - **Encodings.** The parser reads UTF-8. [`decode`] sniffs a document as
//!   Appendix F describes, reads its declaration's label as browsers do
//!   (the WHATWG Encoding Standard's table, `encoding.rs`: `ISO-8859-1`,
//!   `latin1` and `US-ASCII` are windows-1252, `utf8` is UTF-8) and turns
//!   UTF-16 (with its byte order mark) and the single-byte encodings into
//!   UTF-8 in a caller buffer; any other encoding is refused
//!   ([`Fault::Refused`]) at its declaration.
//! - **Namespaces** when [`Options::namespaces`] is set: names are checked as
//!   QNames, prefixes resolved (`xml` bound, `xmlns` reserved), attributes
//!   unique by expanded name, and entity names, PI targets and notation
//!   names free of colons.
//!
//! Events borrow the parser until the next call to [`Parser::next`]. Text is
//! delivered in chunks of at most the text buffer, line ends normalised and
//! references replaced; consecutive [`Event::Text`] and [`Event::CData`]
//! events are one run of character data. An empty element is a
//! [`Event::Start`] with `empty` set, then its [`Event::End`]. Comments are
//! the source's bytes as written. Processing instructions, including
//! `<?xml-stylesheet?>` in the prolog, are events; [`pseudo_attr`] reads
//! the pseudo-attributes of their data.

/// The namespace the `xml` prefix is bound to.
pub const XML_NS: &[u8] = b"http://www.w3.org/XML/1998/namespace";
/// The namespace of `xmlns` attributes, which no prefix may bind.
pub const XMLNS_NS: &[u8] = b"http://www.w3.org/2000/xmlns/";

/// Entities nested deeper than this stop on a bound.
pub const MAX_FRAMES: usize = 16;
/// Content-model groups nested deeper than this stop on a bound.
pub const MAX_GROUPS: usize = 32;

/// How a document failed.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Fault {
    /// Not well-formed (or not namespace-well-formed): the document is in
    /// error, and a conforming processor must stop.
    Malformed,
    /// Well-formed as far as read, but in a form this parser does not read
    /// (an encoding it cannot decode, a conditional section in a parameter
    /// entity). A refusal with a location.
    Refused,
    /// A caller capacity or the expansion limit was reached.
    Bound,
}

/// Why a document stopped: what, and where in the document.
#[derive(Clone, Copy, Debug)]
pub struct Error {
    pub fault: Fault,
    /// Byte offset in the document as parsed (UTF-8).
    pub at: usize,
    /// Line, from 1.
    pub line: u32,
    /// Column in characters, from 1.
    pub column: u32,
    pub msg: &'static [u8],
}

/// The encoding a document arrived in, before [`decode`] made it UTF-8.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Encoding {
    Utf8,
    Utf16Le,
    Utf16Be,
    /// A legacy single-byte encoding (windows-1252, ISO-8859-2, ...).
    Single,
}

/// What the parser does beyond XML 1.0 itself.
#[derive(Clone, Copy, Debug)]
pub struct Options {
    /// Namespaces in XML 1.0 processing.
    pub namespaces: bool,
    /// Bytes of entity replacement text a document may read in all.
    pub expansion_limit: u32,
    /// What [`decode`] found: the encoding declaration must agree with it.
    pub encoding: Encoding,
}

impl Options {
    pub const DEFAULT: Options = Options {
        namespaces: true,
        expansion_limit: 1 << 20,
        encoding: Encoding::Utf8,
    };
}

/// A run of bytes in the document (`src` 0) or the declared bytes (`src` 1).
#[derive(Clone, Copy, Default, Debug)]
struct Span {
    src: u8,
    a: u32,
    b: u32,
}

impl Span {
    const EMPTY: Span = Span { src: 0, a: 0, b: 0 };
    fn len(&self) -> u32 {
        self.b - self.a
    }
}

/// A declared entity (a slot in [`Store::entities`]).
#[derive(Clone, Copy, Default, Debug)]
pub struct Entity {
    name: Span,
    value: Span,
    /// 0 internal, 1 external parsed, 2 unparsed.
    kind: u8,
    pe: bool,
}

impl Entity {
    pub const EMPTY: Entity = Entity {
        name: Span::EMPTY,
        value: Span::EMPTY,
        kind: 0,
        pe: false,
    };
}

/// A declared attribute (a slot in [`Store::attdefs`]).
#[derive(Clone, Copy, Default, Debug)]
pub struct AttDef {
    elem: Span,
    name: Span,
    tokenized: bool,
    /// 0 `#IMPLIED`, 1 `#REQUIRED`, 2 a default, 3 `#FIXED`.
    default: u8,
    value: Span,
}

impl AttDef {
    pub const EMPTY: AttDef = AttDef {
        elem: Span::EMPTY,
        name: Span::EMPTY,
        tokenized: false,
        default: 0,
        value: Span::EMPTY,
    };
}

/// A declared notation (a slot in [`Store::notations`]).
#[derive(Clone, Copy, Default, Debug)]
pub struct NotationDef {
    name: Span,
    public: Span,
    system: Span,
    has_public: bool,
    has_system: bool,
}

impl NotationDef {
    pub const EMPTY: NotationDef = NotationDef {
        name: Span::EMPTY,
        public: Span::EMPTY,
        system: Span::EMPTY,
        has_public: false,
        has_system: false,
    };
}

/// An open element (a slot in [`Store::open`]).
#[derive(Clone, Copy, Default, Debug)]
pub struct Open {
    name: Span,
    frame: u16,
    bindings: u16,
    names_len: u32,
    uri: Uri,
}

impl Open {
    pub const EMPTY: Open = Open {
        name: Span::EMPTY,
        frame: 0,
        bindings: 0,
        names_len: 0,
        uri: Uri::NONE,
    };
}

/// One attribute of the start tag being read (a slot in [`Store::attrs`]).
#[derive(Clone, Copy, Default, Debug)]
pub struct AttrSlot {
    name: Span,
    va: u32,
    vb: u32,
    uri: Uri,
    specified: bool,
    xmlns: bool,
}

impl AttrSlot {
    pub const EMPTY: AttrSlot = AttrSlot {
        name: Span::EMPTY,
        va: 0,
        vb: 0,
        uri: Uri::NONE,
        specified: false,
        xmlns: false,
    };
}

/// A namespace binding in scope (a slot in [`Store::bindings`]).
#[derive(Clone, Copy, Default, Debug)]
pub struct Binding {
    prefix: Span,
    ua: u32,
    ub: u32,
}

impl Binding {
    pub const EMPTY: Binding = Binding {
        prefix: Span::EMPTY,
        ua: 0,
        ub: 0,
    };
}

/// A resolved namespace: none, `xml`, `xmlns`, or bytes of the names buffer.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
struct Uri {
    tag: u8,
    a: u32,
    b: u32,
}

impl Uri {
    const NONE: Uri = Uri { tag: 0, a: 0, b: 0 };
    const XML: Uri = Uri { tag: 1, a: 0, b: 0 };
    const XMLNS: Uri = Uri { tag: 2, a: 0, b: 0 };
}

/// The caller's buffers and tables. Each bounds what a document may hold.
pub struct Store<'b> {
    /// What the internal subset declares: replacement texts, defaults.
    pub dtd: &'b mut [u8],
    /// One event's text: a chunk of character data, a start tag's
    /// attribute values (each whole), a processing instruction's data.
    pub text: &'b mut [u8],
    /// The namespace URIs in scope.
    pub names: &'b mut [u8],
    pub entities: &'b mut [Entity],
    pub attdefs: &'b mut [AttDef],
    pub notations: &'b mut [NotationDef],
    /// Element nesting depth.
    pub open: &'b mut [Open],
    /// Attributes on one element, defaults included.
    pub attrs: &'b mut [AttrSlot],
    pub bindings: &'b mut [Binding],
}

#[derive(Clone, Copy, Default)]
struct Frame {
    src: u8,
    pos: u32,
    end: u32,
    /// The entity this frame reads, or `u16::MAX` for the document.
    entity: u16,
    /// Open elements when it was entered.
    depth: u16,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Begin,
    Prolog,
    Dtd,
    Content,
    Epilog,
    Done,
}

#[derive(Clone, Copy)]
enum Ev {
    Decl,
    Doctype,
    Start(bool, usize),
    End,
    Text(u32),
    CData(u32),
    Comment(Span),
    Pi(Span, u32),
    Skipped(Span),
}

/// A name as written, and what namespace processing made of it.
#[derive(Clone, Copy, Debug)]
pub struct QName<'p> {
    pub raw: &'p [u8],
    /// Empty without a prefix (and without namespace processing).
    pub prefix: &'p [u8],
    pub local: &'p [u8],
    /// The namespace name, `None` for none (or without namespace processing).
    pub ns: Option<&'p [u8]>,
}

/// One attribute of an element.
#[derive(Clone, Copy, Debug)]
pub struct Attribute<'p> {
    pub name: QName<'p>,
    /// Normalised (§3.3.3), references replaced.
    pub value: &'p [u8],
    /// False for a default from an attribute-list declaration.
    pub specified: bool,
    /// A namespace declaration (`xmlns`, `xmlns:p`), with namespaces on.
    pub xmlns: bool,
}

#[derive(Clone, Copy)]
struct View<'p> {
    doc: &'p [u8],
    dtd: &'p [u8],
    text: &'p [u8],
    names: &'p [u8],
}

impl<'p> View<'p> {
    fn span(&self, s: Span) -> &'p [u8] {
        let b = if s.src == 0 { self.doc } else { self.dtd };
        b.get(s.a as usize..s.b as usize).unwrap_or(&[])
    }

    fn uri(&self, u: Uri) -> Option<&'p [u8]> {
        match u.tag {
            1 => Some(XML_NS),
            2 => Some(XMLNS_NS),
            3 => Some(self.names.get(u.a as usize..u.b as usize).unwrap_or(&[])),
            _ => None,
        }
    }

    fn qname(&self, s: Span, u: Uri, ns: bool) -> QName<'p> {
        let raw = self.span(s);
        let (prefix, local) = match raw.iter().position(|&c| c == b':') {
            Some(i) if ns => (&raw[..i], &raw[i + 1..]),
            _ => (&raw[..0], raw),
        };
        QName {
            raw,
            prefix,
            local,
            ns: self.uri(u),
        }
    }
}

/// A start tag.
#[derive(Clone, Copy)]
pub struct Element<'p> {
    pub name: QName<'p>,
    /// Offset of the tag (or of the entity reference that holds it).
    pub at: usize,
    /// Written `<x/>`: an [`Event::End`] follows at once.
    pub empty: bool,
    view: View<'p>,
    attrs: &'p [AttrSlot],
    ns: bool,
}

impl<'p> Element<'p> {
    pub fn attr_count(&self) -> usize {
        self.attrs.len()
    }

    /// The `i`th attribute: as written, then defaults.
    pub fn attr_at(&self, i: usize) -> Option<Attribute<'p>> {
        let a = self.attrs.get(i)?;
        Some(Attribute {
            name: self.view.qname(a.name, a.uri, self.ns),
            value: self
                .view
                .text
                .get(a.va as usize..a.vb as usize)
                .unwrap_or(&[]),
            specified: a.specified,
            xmlns: a.xmlns,
        })
    }

    /// The attributes, in order.
    pub fn attrs(&self) -> Attrs<'p> {
        Attrs { el: *self, i: 0 }
    }

    /// The value of the attribute in namespace `ns` (`None` for none) with
    /// local name `local`. Without namespace processing, `local` is the
    /// whole name.
    pub fn attr(&self, ns: Option<&[u8]>, local: &[u8]) -> Option<&'p [u8]> {
        self.attrs()
            .find(|a| a.name.local == local && a.name.ns == ns && !a.xmlns)
            .map(|a| a.value)
    }
}

/// The attributes of an [`Element`].
pub struct Attrs<'p> {
    el: Element<'p>,
    i: usize,
}

impl<'p> Iterator for Attrs<'p> {
    type Item = Attribute<'p>;
    fn next(&mut self) -> Option<Attribute<'p>> {
        let a = self.el.attr_at(self.i)?;
        self.i += 1;
        Some(a)
    }
}

/// The document type declaration, once its internal subset is read.
#[derive(Clone, Copy, Debug)]
pub struct Doctype<'p> {
    pub name: &'p [u8],
    pub public: Option<&'p [u8]>,
    pub system: Option<&'p [u8]>,
}

/// A declared notation.
#[derive(Clone, Copy, Debug)]
pub struct Notation<'p> {
    pub name: &'p [u8],
    pub public: Option<&'p [u8]>,
    pub system: Option<&'p [u8]>,
}

/// What the parser read.
pub enum Event<'p> {
    /// The XML declaration.
    Declaration {
        version: &'p [u8],
        encoding: Option<&'p [u8]>,
        standalone: Option<bool>,
    },
    Doctype(Doctype<'p>),
    Start(Element<'p>),
    End(QName<'p>),
    /// Character data, line ends normalised, references replaced.
    Text(&'p [u8]),
    /// A CDATA section's contents (or a chunk of them).
    CData(&'p [u8]),
    /// A comment as written (line ends not normalised).
    Comment(&'p [u8]),
    Pi {
        target: &'p [u8],
        data: &'p [u8],
    },
    /// A reference to an entity the parser did not read: external, or
    /// declared where declarations are not processed. Its name.
    Skipped(&'p [u8]),
}

/// The entities an external subset declares (see
/// [`Parser::read_external`]): a name's one or two code points (the second
/// 0 if none).
pub type External = fn(&[u8]) -> Option<(u32, u32)>;

/// The pull parser.
pub struct Parser<'s, 'b> {
    doc: &'s [u8],
    st: Store<'b>,
    opts: Options,
    frames: [Frame; MAX_FRAMES],
    nframes: usize,
    phase: Phase,
    validated: bool,
    dtd_len: usize,
    tlen: usize,
    names_len: usize,
    n_entities: usize,
    n_attdefs: usize,
    n_notations: usize,
    depth: usize,
    n_attrs: usize,
    n_bindings: usize,
    expanded: u64,
    standalone: Option<bool>,
    external_subset: bool,
    pe_refs: bool,
    skip_decls: bool,
    external: Option<External>,
    dropped: bool,
    seen_doctype: bool,
    pending_end: bool,
    in_cdata: bool,
    last: Open,
    doctype: [Span; 3],
    doctype_has: [bool; 2],
    decl: [Span; 2],
    decl_has_encoding: bool,
}

// --- Characters ---------------------------------------------------------------

fn is_s(c: u8) -> bool {
    matches!(c, b' ' | b'\t' | b'\n' | b'\r')
}

/// XML 1.0 `Char`.
pub fn is_char(c: u32) -> bool {
    matches!(c, 0x9 | 0xA | 0xD | 0x20..=0xD7FF | 0xE000..=0xFFFD | 0x10000..=0x10FFFF)
}

/// Fifth Edition `NameStartChar`.
pub fn is_name_start(c: u32) -> bool {
    matches!(c,
        0x3A | 0x41..=0x5A | 0x5F | 0x61..=0x7A | 0xC0..=0xD6 | 0xD8..=0xF6
        | 0xF8..=0x2FF | 0x370..=0x37D | 0x37F..=0x1FFF | 0x200C..=0x200D
        | 0x2070..=0x218F | 0x2C00..=0x2FEF | 0x3001..=0xD7FF | 0xF900..=0xFDCF
        | 0xFDF0..=0xFFFD | 0x10000..=0xEFFFF)
}

/// Fifth Edition `NameChar`.
pub fn is_name_char(c: u32) -> bool {
    is_name_start(c)
        || matches!(c, 0x2D | 0x2E | 0x30..=0x39 | 0xB7 | 0x300..=0x36F | 0x203F..=0x2040)
}

fn is_pubid(c: u8) -> bool {
    c.is_ascii_alphanumeric() || fluxor_rt::has_byte(b" \r\n-'()+,./:=?;!*#@$_%", c)
}

/// The code point at `b[i]` and its length, strictly: `None` for an
/// ill-formed, overlong or surrogate sequence.
fn decode_utf8(b: &[u8], i: usize) -> Option<(u32, usize)> {
    let c0 = *b.get(i)? as u32;
    if c0 < 0x80 {
        return Some((c0, 1));
    }
    let (n, min, init) = match c0 {
        0xC2..=0xDF => (2, 0x80, c0 & 0x1F),
        0xE0..=0xEF => (3, 0x800, c0 & 0x0F),
        0xF0..=0xF4 => (4, 0x10000, c0 & 0x07),
        _ => return None,
    };
    let mut c = init;
    for k in 1..n {
        let x = *b.get(i + k)? as u32;
        if x & 0xC0 != 0x80 {
            return None;
        }
        c = (c << 6) | (x & 0x3F);
    }
    if c < min || c > 0x10FFFF || (0xD800..=0xDFFF).contains(&c) {
        return None;
    }
    Some((c, n))
}

/// The code point at `b[i]` of text already validated.
fn char_at(b: &[u8], i: usize) -> (u32, usize) {
    decode_utf8(b, i).unwrap_or((0xFFFF_FFFF, 1))
}

fn encode_utf8(c: u32, out: &mut [u8; 4]) -> usize {
    if c < 0x80 {
        out[0] = c as u8;
        1
    } else if c < 0x800 {
        out[0] = 0xC0 | (c >> 6) as u8;
        out[1] = 0x80 | (c & 0x3F) as u8;
        2
    } else if c < 0x10000 {
        out[0] = 0xE0 | (c >> 12) as u8;
        out[1] = 0x80 | ((c >> 6) & 0x3F) as u8;
        out[2] = 0x80 | (c & 0x3F) as u8;
        3
    } else {
        out[0] = 0xF0 | (c >> 18) as u8;
        out[1] = 0x80 | ((c >> 12) & 0x3F) as u8;
        out[2] = 0x80 | ((c >> 6) & 0x3F) as u8;
        out[3] = 0x80 | (c & 0x3F) as u8;
        4
    }
}

/// The end of the `Name` starting at `b[i]` (before `end`), if one does.
fn scan_name(b: &[u8], i: usize, end: usize) -> Option<usize> {
    if i >= end {
        return None;
    }
    let (c, n) = char_at(b, i);
    if !is_name_start(c) {
        return None;
    }
    let mut j = i + n;
    while j < end {
        let (c, n) = char_at(b, j);
        if !is_name_char(c) {
            break;
        }
        j += n;
    }
    Some(j)
}

/// The end of the `Nmtoken` starting at `b[i]`, if one does.
fn scan_nmtoken(b: &[u8], i: usize, end: usize) -> Option<usize> {
    let mut j = i;
    while j < end {
        let (c, n) = char_at(b, j);
        if !is_name_char(c) {
            break;
        }
        j += n;
    }
    (j > i).then_some(j)
}

/// A character reference at `b[i]` (`&#…;`): its code point and the index
/// past it, if it is well-formed and names a `Char`.
fn scan_char_ref(b: &[u8], i: usize, end: usize) -> Option<(u32, usize)> {
    let mut j = i + 2;
    let hex = b.get(j).copied() == Some(b'x');
    if hex {
        j += 1;
    }
    let start = j;
    let mut v: u32 = 0;
    while j < end {
        let c = b[j];
        let d = match c {
            b'0'..=b'9' => (c - b'0') as u32,
            b'a'..=b'f' if hex => (c - b'a' + 10) as u32,
            b'A'..=b'F' if hex => (c - b'A' + 10) as u32,
            _ => break,
        };
        v = v.checked_mul(if hex { 16 } else { 10 })?.checked_add(d)?;
        if v > 0x10FFFF {
            return None;
        }
        j += 1;
    }
    if j == start || j >= end || b[j] != b';' || !is_char(v) {
        return None;
    }
    Some((v, j + 1))
}

/// Whether `name` is a `QName` (a Name with at most one colon, between two
/// non-empty parts, the second starting as a name does).
fn is_qname(name: &[u8]) -> bool {
    match name.iter().position(|&c| c == b':') {
        None => true,
        Some(i) => {
            let local = &name[i + 1..];
            i > 0
                && !local.is_empty()
                && !fluxor_rt::has_byte(local, b':')
                && is_name_start(char_at(local, 0).0)
        }
    }
}

fn predefined(name: &[u8]) -> Option<u8> {
    match name {
        b"lt" => Some(b'<'),
        b"gt" => Some(b'>'),
        b"amp" => Some(b'&'),
        b"apos" => Some(b'\''),
        b"quot" => Some(b'"'),
        _ => None,
    }
}

/// Line and column (characters, from 1) of byte `at` of `doc`.
pub fn line_col(doc: &[u8], at: usize) -> (u32, u32) {
    let mut line = 1u32;
    let mut col = 1u32;
    let mut i = 0;
    let end = at.min(doc.len());
    while i < end {
        let c = doc[i];
        if c == b'\n' || (c == b'\r' && doc.get(i + 1).copied() != Some(b'\n')) {
            line += 1;
            col = 1;
        } else if c != b'\r' && c & 0xC0 != 0x80 {
            col += 1;
        }
        i += 1;
    }
    (line, col)
}

fn eq_ci(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.eq_ignore_ascii_case(y))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Family {
    Utf8,
    Utf16,
    Single(u8),
    Other,
}

/// What a declaration's label names, by the Encoding Standard's table.
fn family(label: &[u8]) -> Family {
    use super::encoding as e;
    match e::label(label) {
        Some(e::E_UTF_8) => Family::Utf8,
        Some(e::E_UTF_16BE | e::E_UTF_16LE) => Family::Utf16,
        Some(k) if e::single(k) => Family::Single(k),
        _ => Family::Other,
    }
}

/// The single-byte encoding (`E_*`) a document's XML declaration names:
/// the one [`decode`] read it in where it answered [`Encoding::Single`].
pub fn declared_single(raw: &[u8]) -> Option<u8> {
    let (a, b) = sniff_label(raw)?;
    match family(&raw[a..b]) {
        Family::Single(e) => Some(e),
        _ => None,
    }
}

/// The encoding label in an ASCII-compatible XML declaration, and its offset.
fn sniff_label(raw: &[u8]) -> Option<(usize, usize)> {
    if !raw.starts_with(b"<?xml") || !raw.get(5).is_some_and(|&c| is_s(c)) {
        return None;
    }
    let end = raw.windows(2).position(|w| w == b"?>")?;
    let head = &raw[..end];
    let k = head.windows(8).position(|w| w == b"encoding")?;
    let mut i = k + 8;
    while i < end && is_s(raw[i]) {
        i += 1;
    }
    if raw.get(i).copied() != Some(b'=') {
        return None;
    }
    i += 1;
    while i < end && is_s(raw[i]) {
        i += 1;
    }
    let q = *raw.get(i)?;
    if q != b'"' && q != b'\'' {
        return None;
    }
    let a = i + 1;
    let b = a + head.get(a..)?.iter().position(|&c| c == q)?;
    Some((a, b))
}

/// Whether `label` is an `EncName`.
fn enc_name(label: &[u8]) -> bool {
    label.first().is_some_and(u8::is_ascii_alphabetic)
        && label
            .iter()
            .all(|&c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b'-'))
}

fn decode_error(fault: Fault, doc: &[u8], at: usize, msg: &'static [u8]) -> Error {
    let (line, column) = line_col(doc, at);
    Error {
        fault,
        at,
        line,
        column,
        msg,
    }
}

/// The document as UTF-8, and the encoding it came in: `raw` itself less a
/// byte order mark when it is UTF-8, else `raw` transcoded into `out`
/// (UTF-16 with its mark, or a single-byte encoding by its declaration's
/// label, the Encoding Standard's). Any other encoding is refused at its
/// declaration.
pub fn decode<'a>(raw: &'a [u8], out: &'a mut [u8]) -> Result<(&'a [u8], Encoding), Error> {
    if raw.starts_with(&[0xEF, 0xBB, 0xBF]) {
        let doc = &raw[3..];
        if let Some((a, b)) = sniff_label(doc) {
            if family(&doc[a..b]) != Family::Utf8 && enc_name(&doc[a..b]) {
                return Err(decode_error(
                    Fault::Malformed,
                    doc,
                    a,
                    b"a document with a UTF-8 byte order mark declaring another encoding",
                ));
            }
        }
        return Ok((doc, Encoding::Utf8));
    }
    let le = raw.starts_with(&[0xFF, 0xFE]);
    if le || raw.starts_with(&[0xFE, 0xFF]) {
        let mut n = 0usize;
        let mut i = 2usize;
        let mut buf = [0u8; 4];
        while i < raw.len() {
            let unit = |k: usize| -> Option<u32> {
                let (x, y) = (*raw.get(k)? as u32, *raw.get(k + 1)? as u32);
                Some(if le { x | (y << 8) } else { (x << 8) | y })
            };
            let at = n;
            let Some(u) = unit(i) else {
                return Err(decode_error(
                    Fault::Malformed,
                    &out[..n],
                    at,
                    b"a UTF-16 document ends mid-character",
                ));
            };
            i += 2;
            let c = if (0xD800..0xDC00).contains(&u) {
                match unit(i) {
                    Some(v) if (0xDC00..0xE000).contains(&v) => {
                        i += 2;
                        0x10000 + ((u - 0xD800) << 10) + (v - 0xDC00)
                    }
                    _ => {
                        return Err(decode_error(
                            Fault::Malformed,
                            &out[..n],
                            at,
                            b"an unpaired UTF-16 surrogate",
                        ));
                    }
                }
            } else if (0xDC00..0xE000).contains(&u) {
                return Err(decode_error(
                    Fault::Malformed,
                    &out[..n],
                    at,
                    b"an unpaired UTF-16 surrogate",
                ));
            } else {
                u
            };
            let k = encode_utf8(c, &mut buf);
            if n + k > out.len() {
                return Err(decode_error(
                    Fault::Bound,
                    &out[..n],
                    at,
                    b"the document is larger than the decoding buffer",
                ));
            }
            out[n..n + k].copy_from_slice(&buf[..k]);
            n += k;
        }
        let enc = if le {
            Encoding::Utf16Le
        } else {
            Encoding::Utf16Be
        };
        return Ok((&out[..n], enc));
    }
    if raw.starts_with(&[0x00, 0x3C, 0x00, 0x3F]) || raw.starts_with(&[0x3C, 0x00, 0x3F, 0x00]) {
        return Err(decode_error(
            Fault::Malformed,
            raw,
            0,
            b"a UTF-16 document without a byte order mark",
        ));
    }
    if raw.starts_with(&[0x4C, 0x6F, 0xA7, 0x94])
        || raw.starts_with(&[0x00, 0x00, 0x00, 0x3C])
        || raw.starts_with(&[0x3C, 0x00, 0x00, 0x00])
        || raw.starts_with(&[0x00, 0x00, 0xFE, 0xFF])
        || raw.starts_with(&[0xFF, 0xFE, 0x00, 0x00])
    {
        return Err(decode_error(
            Fault::Refused,
            raw,
            0,
            b"an encoding this parser does not read (UCS-4 or EBCDIC)",
        ));
    }
    let Some((a, b)) = sniff_label(raw).filter(|&(a, b)| enc_name(&raw[a..b])) else {
        // No declaration, or a malformed one the parser reports.
        return Ok((raw, Encoding::Utf8));
    };
    match family(&raw[a..b]) {
        Family::Utf8 | Family::Utf16 => Ok((raw, Encoding::Utf8)),
        Family::Single(e) => {
            let mut n = 0usize;
            let mut buf = [0u8; 4];
            for &c in raw {
                let cp = super::encoding::single_byte(e, c).unwrap_or(0xFFFD);
                let k = encode_utf8(cp, &mut buf);
                if n + k > out.len() {
                    return Err(decode_error(
                        Fault::Bound,
                        raw,
                        0,
                        b"the document is larger than the decoding buffer",
                    ));
                }
                out[n..n + k].copy_from_slice(&buf[..k]);
                n += k;
            }
            Ok((&out[..n], Encoding::Single))
        }
        Family::Other => Err(decode_error(
            Fault::Refused,
            raw,
            a,
            b"an encoding this parser does not read",
        )),
    }
}

/// The value of pseudo-attribute `name` in a processing instruction's data
/// (`<?xml-stylesheet href="a.css" type="text/css"?>`), as written.
pub fn pseudo_attr<'a>(data: &'a [u8], name: &[u8]) -> Option<&'a [u8]> {
    let mut i = 0;
    let n = data.len();
    loop {
        while i < n && is_s(data[i]) {
            i += 1;
        }
        if i >= n {
            return None;
        }
        let ns = i;
        while i < n && !is_s(data[i]) && data[i] != b'=' {
            i += 1;
        }
        let key = &data[ns..i];
        while i < n && is_s(data[i]) {
            i += 1;
        }
        if data.get(i).copied() != Some(b'=') {
            return None;
        }
        i += 1;
        while i < n && is_s(data[i]) {
            i += 1;
        }
        let q = *data.get(i)?;
        if q != b'"' && q != b'\'' {
            return None;
        }
        let vs = i + 1;
        let ve = vs + data[vs..].iter().position(|&c| c == q)?;
        if key == name {
            return Some(&data[vs..ve]);
        }
        i = ve + 1;
    }
}

type R<T> = Result<T, Error>;

impl<'s, 'b> Parser<'s, 'b> {
    /// A parser over `doc` (UTF-8, as [`decode`] returns it).
    pub fn new(doc: &'s [u8], st: Store<'b>, opts: Options) -> Self {
        let mut frames = [Frame::default(); MAX_FRAMES];
        frames[0] = Frame {
            src: 0,
            pos: 0,
            end: doc.len() as u32,
            entity: u16::MAX,
            depth: 0,
        };
        Parser {
            doc,
            st,
            opts,
            frames,
            nframes: 1,
            phase: Phase::Begin,
            validated: false,
            dtd_len: 0,
            tlen: 0,
            names_len: 0,
            n_entities: 0,
            n_attdefs: 0,
            n_notations: 0,
            depth: 0,
            n_attrs: 0,
            n_bindings: 0,
            expanded: 0,
            standalone: None,
            external_subset: false,
            pe_refs: false,
            skip_decls: false,
            external: None,
            dropped: false,
            seen_doctype: false,
            pending_end: false,
            in_cdata: false,
            last: Open::EMPTY,
            doctype: [Span::EMPTY; 3],
            doctype_has: [false; 2],
            decl: [Span::EMPTY; 2],
            decl_has_encoding: false,
        }
    }

    /// The next event, or `None` at the end of a well-formed document.
    pub fn next_event(&mut self) -> R<Option<Event<'_>>> {
        let ev = self.step()?;
        Ok(ev.map(|e| self.event(e)))
    }

    /// Line and column (characters, from 1) of a document offset.
    pub fn line_col(&self, at: usize) -> (u32, u32) {
        line_col(self.doc, at)
    }

    /// The document offset the parser has reached.
    pub fn position(&self) -> usize {
        self.frames[0].pos as usize
    }

    /// `standalone` from the XML declaration.
    pub fn standalone(&self) -> Option<bool> {
        self.standalone
    }

    /// Read the external subset as `ents` declares it: internal general
    /// entities of one or two characters each, as a browser maps a public
    /// identifier it knows to its own copy of the DTD (the reference engine's catalog).
    /// Called at the document type declaration's event, it is read after
    /// the internal subset (whose declarations come first), and not after
    /// a parameter entity the parser did not read nor in a standalone
    /// document. A reference it declares is then replaced, in content and
    /// attribute values (white space there a space, §3.3.3).
    pub fn read_external(&mut self, ents: External) {
        self.external = Some(ents);
    }

    /// Whether an attribute value left out a reference to an entity the
    /// parser did not read (undeclared after an external subset or a
    /// parameter entity it did not read), as a non-validating processor
    /// may: content reports one as [`Event::Skipped`].
    pub fn dropped_reference(&self) -> bool {
        self.dropped
    }

    /// The external subset's entity `n` (see [`Parser::read_external`]).
    fn external_entity(&self, n: Span) -> Option<(u32, u32)> {
        if self.skip_decls || self.standalone == Some(true) {
            return None;
        }
        self.external.and_then(|f| f(self.span(n)))
    }

    pub fn notation_count(&self) -> usize {
        self.n_notations
    }

    pub fn notation(&self, i: usize) -> Option<Notation<'_>> {
        if i >= self.n_notations {
            return None;
        }
        let n = self.st.notations[i];
        let v = self.view();
        Some(Notation {
            name: v.span(n.name),
            public: n.has_public.then(|| v.span(n.public)),
            system: n.has_system.then(|| v.span(n.system)),
        })
    }

    fn view(&self) -> View<'_> {
        View {
            doc: self.doc,
            dtd: &self.st.dtd[..self.dtd_len],
            text: &self.st.text[..],
            names: &self.st.names[..],
        }
    }

    fn event(&self, e: Ev) -> Event<'_> {
        let v = self.view();
        let ns = self.opts.namespaces;
        match e {
            Ev::Decl => Event::Declaration {
                version: v.span(self.decl[0]),
                encoding: self.decl_has_encoding.then(|| v.span(self.decl[1])),
                standalone: self.standalone,
            },
            Ev::Doctype => Event::Doctype(Doctype {
                name: v.span(self.doctype[0]),
                public: self.doctype_has[0].then(|| v.span(self.doctype[1])),
                system: self.doctype_has[1].then(|| v.span(self.doctype[2])),
            }),
            Ev::Start(empty, at) => {
                let o = self.st.open[self.depth - 1];
                Event::Start(Element {
                    name: v.qname(o.name, o.uri, ns),
                    at,
                    empty,
                    view: v,
                    attrs: &self.st.attrs[..self.n_attrs],
                    ns,
                })
            }
            Ev::End => Event::End(v.qname(self.last.name, self.last.uri, ns)),
            Ev::Text(n) => Event::Text(&self.st.text[..n as usize]),
            Ev::CData(n) => Event::CData(&self.st.text[..n as usize]),
            Ev::Comment(s) => Event::Comment(v.span(s)),
            Ev::Pi(t, n) => Event::Pi {
                target: v.span(t),
                data: &self.st.text[..n as usize],
            },
            Ev::Skipped(s) => Event::Skipped(v.span(s)),
        }
    }

    // --- Reading ----------------------------------------------------------

    fn error(&self, fault: Fault, msg: &'static [u8]) -> Error {
        let at = self.frames[0].pos as usize;
        decode_error(fault, self.doc, at, msg)
    }

    fn fail<T>(&self, msg: &'static [u8]) -> R<T> {
        Err(self.error(Fault::Malformed, msg))
    }

    fn bound<T>(&self, msg: &'static [u8]) -> R<T> {
        Err(self.error(Fault::Bound, msg))
    }

    fn src(&self, src: u8) -> &[u8] {
        if src == 0 {
            self.doc
        } else {
            &self.st.dtd[..]
        }
    }

    fn span(&self, s: Span) -> &[u8] {
        self.src(s.src)
            .get(s.a as usize..s.b as usize)
            .unwrap_or(&[])
    }

    fn fr(&self) -> Frame {
        self.frames[self.nframes - 1]
    }

    fn rest(&self) -> &[u8] {
        let f = self.fr();
        self.src(f.src)
            .get(f.pos as usize..f.end as usize)
            .unwrap_or(&[])
    }

    fn peek(&self) -> Option<u8> {
        self.rest().first().copied()
    }

    fn peek_at(&self, k: usize) -> Option<u8> {
        self.rest().get(k).copied()
    }

    fn at(&self, s: &[u8]) -> bool {
        self.rest().starts_with(s)
    }

    fn adv(&mut self, n: usize) {
        let f = &mut self.frames[self.nframes - 1];
        f.pos = (f.pos + n as u32).min(f.end);
    }

    /// Whether the current frame is the document's own text, whose line ends
    /// are raw (a replacement text is stored normalised).
    fn raw_lines(&self) -> bool {
        self.fr().src == 0
    }

    fn skip_s(&mut self) -> bool {
        let r = self.rest();
        let n = r.iter().take_while(|&&c| is_s(c)).count();
        self.adv(n);
        n > 0
    }

    /// Required white space inside a markup declaration.
    fn req_s(&mut self) -> R<()> {
        if self.skip_s() {
            return Ok(());
        }
        self.decl_fail(b"white space is required here")
    }

    fn decl_fail<T>(&self, msg: &'static [u8]) -> R<T> {
        if self.phase == Phase::Dtd && self.peek() == Some(b'%') {
            return self.fail(
                b"a parameter-entity reference inside a markup declaration in the internal subset",
            );
        }
        self.fail(msg)
    }

    fn expect(&mut self, s: &[u8], msg: &'static [u8]) -> R<()> {
        if self.at(s) {
            self.adv(s.len());
            Ok(())
        } else {
            self.decl_fail(msg)
        }
    }

    fn name(&mut self) -> R<Span> {
        let f = self.fr();
        let b = self.src(f.src);
        match scan_name(b, f.pos as usize, f.end as usize) {
            Some(j) => {
                let s = Span {
                    src: f.src,
                    a: f.pos,
                    b: j as u32,
                };
                self.frames[self.nframes - 1].pos = j as u32;
                Ok(s)
            }
            None => self.decl_fail(b"a name is expected here"),
        }
    }

    /// A name that must be a QName under namespace processing.
    fn qname(&mut self) -> R<Span> {
        let s = self.name()?;
        if self.opts.namespaces && !is_qname(self.span(s)) {
            return self.fail(b"a name with a misplaced colon (Namespaces: not a QName)");
        }
        Ok(s)
    }

    /// A name that must hold no colon under namespace processing.
    fn ncname(&mut self) -> R<Span> {
        let s = self.name()?;
        if self.opts.namespaces && fluxor_rt::has_byte(self.span(s), b':') {
            return self.fail(
                b"a colon in an entity, notation or processing-instruction name (Namespaces)",
            );
        }
        Ok(s)
    }

    /// A quoted literal in the current frame: its contents.
    fn literal(&mut self) -> R<Span> {
        let f = self.fr();
        let q = match self.peek() {
            Some(q @ (b'"' | b'\'')) => q,
            _ => return self.decl_fail(b"a quoted literal is expected here"),
        };
        let r = &self.rest()[1..];
        let Some(n) = r.iter().position(|&c| c == q) else {
            return self.fail(b"an unterminated literal");
        };
        let s = Span {
            src: f.src,
            a: f.pos + 1,
            b: f.pos + 1 + n as u32,
        };
        self.adv(n + 2);
        Ok(s)
    }

    fn eq(&mut self) -> R<()> {
        self.skip_s();
        self.expect(b"=", b"`=` is expected here")?;
        self.skip_s();
        Ok(())
    }

    // --- Buffers ----------------------------------------------------------

    fn tpush(&mut self, bytes: &[u8]) -> R<()> {
        let n = bytes.len();
        if self.tlen + n > self.st.text.len() {
            return self.bound(b"a value is larger than the text buffer");
        }
        self.st.text[self.tlen..self.tlen + n].copy_from_slice(bytes);
        self.tlen += n;
        Ok(())
    }

    fn tpush_char(&mut self, c: u32) -> R<()> {
        let mut b = [0u8; 4];
        let n = encode_utf8(c, &mut b);
        self.tpush(&b[..n])
    }

    fn dpush(&mut self, bytes: &[u8]) -> R<()> {
        let n = bytes.len();
        if self.dtd_len + n > self.st.dtd.len() {
            return self.bound(b"the internal subset declares more than its buffer holds");
        }
        self.st.dtd[self.dtd_len..self.dtd_len + n].copy_from_slice(bytes);
        self.dtd_len += n;
        Ok(())
    }

    /// Copy `s` into the declared bytes, so it outlives the frame it is in.
    fn keep(&mut self, s: Span) -> R<Span> {
        if s.src == 1 {
            return Ok(s);
        }
        let a = self.dtd_len as u32;
        let (x, y) = (s.a as usize, s.b as usize);
        let n = y - x;
        if self.dtd_len + n > self.st.dtd.len() {
            return self.bound(b"the internal subset declares more than its buffer holds");
        }
        self.st.dtd[self.dtd_len..self.dtd_len + n].copy_from_slice(&self.doc[x..y]);
        self.dtd_len += n;
        Ok(Span {
            src: 1,
            a,
            b: a + n as u32,
        })
    }

    // --- Entities ---------------------------------------------------------

    fn find_entity(&self, name: &[u8], pe: bool) -> Option<usize> {
        (0..self.n_entities).find(|&i| {
            let e = self.st.entities[i];
            e.pe == pe && self.span(e.name) == name
        })
    }

    /// Whether the Entity Declared constraint is a well-formedness one here.
    fn wfc_declared(&self) -> bool {
        self.standalone == Some(true) || (!self.external_subset && !self.pe_refs)
    }

    fn charge(&mut self, n: u32) -> R<()> {
        self.expanded += n as u64 + 1;
        if self.expanded > self.opts.expansion_limit as u64 {
            return self.bound(b"entity expansion is larger than the bound");
        }
        Ok(())
    }

    fn push_entity(&mut self, ent: usize) -> R<()> {
        if self.frames[1..self.nframes]
            .iter()
            .any(|f| f.entity as usize == ent)
        {
            return self.fail(b"an entity refers to itself");
        }
        if self.nframes >= MAX_FRAMES {
            return self.bound(b"entities nest deeper than the bound");
        }
        let v = self.st.entities[ent].value;
        self.charge(v.len())?;
        self.frames[self.nframes] = Frame {
            src: 1,
            pos: v.a,
            end: v.b,
            entity: ent as u16,
            depth: self.depth as u16,
        };
        self.nframes += 1;
        Ok(())
    }

    // --- Steps --------------------------------------------------------------

    fn validate(&self) -> R<()> {
        let d = self.doc;
        let mut i = 0;
        while i < d.len() {
            if d[i] < 0x80 {
                if !is_char(d[i] as u32) {
                    return Err(decode_error(
                        Fault::Malformed,
                        d,
                        i,
                        b"a character XML does not allow",
                    ));
                }
                i += 1;
                continue;
            }
            match decode_utf8(d, i) {
                Some((c, n)) if is_char(c) => i += n,
                Some(_) => {
                    return Err(decode_error(
                        Fault::Malformed,
                        d,
                        i,
                        b"a character XML does not allow",
                    ))
                }
                None => {
                    return Err(decode_error(
                        Fault::Malformed,
                        d,
                        i,
                        b"bytes that are not UTF-8",
                    ))
                }
            }
        }
        Ok(())
    }

    fn step(&mut self) -> R<Option<Ev>> {
        if !self.validated {
            self.validate()?;
            self.validated = true;
        }
        if self.pending_end {
            self.pending_end = false;
            return Ok(Some(self.close()));
        }
        loop {
            match self.phase {
                Phase::Begin => {
                    self.phase = Phase::Prolog;
                    if self.at(b"<?xml") && self.peek_at(5).is_some_and(is_s) {
                        self.xml_decl()?;
                        return Ok(Some(Ev::Decl));
                    }
                }
                Phase::Prolog | Phase::Epilog => {
                    if let Some(e) = self.misc()? {
                        return Ok(Some(e));
                    }
                }
                Phase::Dtd => {
                    self.dtd()?;
                    return Ok(Some(Ev::Doctype));
                }
                Phase::Content => return self.content().map(Some),
                Phase::Done => return Ok(None),
            }
        }
    }

    fn xml_decl(&mut self) -> R<()> {
        self.adv(5);
        self.skip_s();
        self.expect(
            b"version",
            b"the XML declaration must give its version first",
        )?;
        self.eq()?;
        let v = self.literal()?;
        let ver = self.span(v);
        if ver.len() < 3 || !ver.starts_with(b"1.") || !ver[2..].iter().all(u8::is_ascii_digit) {
            return self.fail(b"an XML version other than 1.x");
        }
        self.decl[0] = v;
        let mut ws = self.skip_s();
        if self.at(b"encoding") {
            if !ws {
                return self.fail(b"white space is required before `encoding`");
            }
            self.adv(8);
            self.eq()?;
            let e = self.literal()?;
            let label = self.span(e);
            if !enc_name(label) {
                return self.fail(b"an encoding name that is not one");
            }
            let fam = family(label);
            let transport = self.opts.encoding;
            let utf16 = matches!(transport, Encoding::Utf16Le | Encoding::Utf16Be);
            match fam {
                Family::Utf16 if !utf16 => {
                    return self.fail(b"a document declared UTF-16 that is not")
                }
                Family::Utf8 | Family::Single(_) if utf16 => {
                    return self.fail(b"a UTF-16 document declaring another encoding");
                }
                // Read as UTF-8 (its declaration malformed), it reads the
                // same if it is all ASCII, as every single-byte one has.
                Family::Single(_)
                    if transport != Encoding::Single && self.doc.iter().any(|&c| c >= 0x80) =>
                {
                    return Err(self.error(
                        Fault::Refused,
                        b"a document declared in a single-byte encoding that was not decoded",
                    ));
                }
                Family::Other => {
                    return Err(
                        self.error(Fault::Refused, b"an encoding this parser does not read")
                    );
                }
                _ => {}
            }
            self.decl[1] = e;
            self.decl_has_encoding = true;
            ws = self.skip_s();
        }
        if self.at(b"standalone") {
            if !ws {
                return self.fail(b"white space is required before `standalone`");
            }
            self.adv(10);
            self.eq()?;
            let s = self.literal()?;
            self.standalone = match self.span(s) {
                b"yes" => Some(true),
                b"no" => Some(false),
                _ => return self.fail(b"`standalone` must be \"yes\" or \"no\""),
            };
            self.skip_s();
        }
        self.expect(b"?>", b"the XML declaration is not closed by `?>`")
    }

    fn misc(&mut self) -> R<Option<Ev>> {
        self.skip_s();
        if self.rest().is_empty() {
            if self.phase == Phase::Prolog {
                return self.fail(b"the document has no root element");
            }
            self.phase = Phase::Done;
            return Ok(None);
        }
        if self.at(b"<?") {
            return self.pi().map(Some);
        }
        if self.at(b"<!--") {
            return self.comment().map(Some);
        }
        if self.phase == Phase::Prolog {
            if self.at(b"<!DOCTYPE") {
                if self.seen_doctype {
                    return self.fail(b"a second document type declaration");
                }
                self.doctype_head()?;
                if self.phase == Phase::Prolog {
                    return Ok(Some(Ev::Doctype));
                }
                return Ok(None);
            }
            if self.peek() == Some(b'<') {
                let f = self.fr();
                let b = self.src(f.src);
                if scan_name(b, f.pos as usize + 1, f.end as usize).is_some() {
                    self.phase = Phase::Content;
                    return self.start_tag().map(Some);
                }
            }
        }
        if self.phase == Phase::Epilog && self.peek() == Some(b'<') {
            return self.fail(b"markup after the root element");
        }
        self.fail(b"only comments, processing instructions and white space may stand outside the root element")
    }

    fn comment(&mut self) -> R<Ev> {
        self.adv(4);
        let f = self.fr();
        let r = self.rest();
        let Some(p) = r.windows(2).position(|w| w == b"--") else {
            return self.fail(b"an unterminated comment");
        };
        if r.get(p + 2).copied() != Some(b'>') {
            self.adv(p);
            return self.fail(b"`--` inside a comment");
        }
        self.adv(p + 3);
        Ok(Ev::Comment(Span {
            src: f.src,
            a: f.pos,
            b: f.pos + p as u32,
        }))
    }

    fn pi(&mut self) -> R<Ev> {
        self.adv(2);
        let t = self.ncname()?;
        if eq_ci(self.span(t), b"xml") {
            return self.fail(b"the target `xml` is reserved (an XML declaration must come first)");
        }
        self.tlen = 0;
        if self.at(b"?>") {
            self.adv(2);
            return Ok(Ev::Pi(t, 0));
        }
        if !self.skip_s() {
            return self.fail(b"white space must follow a processing instruction's target");
        }
        let Some(p) = self.rest().windows(2).position(|w| w == b"?>") else {
            return self.fail(b"an unterminated processing instruction");
        };
        self.copy_normalised(p)?;
        self.adv(2);
        Ok(Ev::Pi(t, self.tlen as u32))
    }

    /// Copy the next `n` bytes of the frame into the text buffer, line ends
    /// normalised, and step past them.
    fn copy_normalised(&mut self, n: usize) -> R<()> {
        let raw = self.raw_lines();
        let mut k = 0;
        while k < n {
            let c = self.rest()[k];
            if c == b'\r' && raw {
                self.tpush(b"\n")?;
                if self.rest().get(k + 1).copied() == Some(b'\n') {
                    k += 1;
                }
            } else {
                self.tpush(&[c])?;
            }
            k += 1;
        }
        self.adv(n);
        Ok(())
    }

    fn external_id(&mut self, public_alone: bool) -> R<(Option<Span>, Option<Span>)> {
        if self.at(b"SYSTEM") {
            self.adv(6);
            self.req_s()?;
            let s = self.literal()?;
            return Ok((None, Some(s)));
        }
        if self.at(b"PUBLIC") {
            self.adv(6);
            self.req_s()?;
            let p = self.literal()?;
            if !self.span(p).iter().all(|&c| is_pubid(c)) {
                return self.fail(b"a character a public identifier may not hold");
            }
            if public_alone {
                let ws = self.skip_s();
                if !matches!(self.peek(), Some(b'"' | b'\'')) {
                    return Ok((Some(p), None));
                }
                if !ws {
                    return self.fail(
                        b"white space is required between the public and system identifiers",
                    );
                }
            } else {
                self.req_s()?;
            }
            let s = self.literal()?;
            return Ok((Some(p), Some(s)));
        }
        self.decl_fail(b"`SYSTEM` or `PUBLIC` is expected here")
    }

    fn doctype_head(&mut self) -> R<()> {
        self.adv(9);
        self.req_s()?;
        let n = self.qname()?;
        self.doctype[0] = n;
        let ws = self.skip_s();
        if self.at(b"SYSTEM") || self.at(b"PUBLIC") {
            if !ws {
                return self.fail(b"white space is required before the external identifier");
            }
            let (p, s) = self.external_id(false)?;
            if let Some(p) = p {
                self.doctype[1] = p;
                self.doctype_has[0] = true;
            }
            if let Some(s) = s {
                self.doctype[2] = s;
                self.doctype_has[1] = true;
            }
            self.external_subset = true;
            self.skip_s();
        }
        self.seen_doctype = true;
        if self.peek() == Some(b'[') {
            self.adv(1);
            self.phase = Phase::Dtd;
            return Ok(());
        }
        self.expect(b">", b"the document type declaration is not closed by `>`")
    }

    /// The internal subset, to its end.
    fn dtd(&mut self) -> R<()> {
        loop {
            self.skip_s();
            if self.rest().is_empty() {
                if self.nframes > 1 {
                    self.nframes -= 1;
                    continue;
                }
                return self.fail(b"the internal subset is not closed by `]>`");
            }
            if self.at(b"]") {
                if self.nframes > 1 {
                    return self.fail(b"a parameter entity's text closes the internal subset");
                }
                self.adv(1);
                self.skip_s();
                self.expect(b">", b"the document type declaration is not closed by `>`")?;
                self.phase = Phase::Prolog;
                return Ok(());
            }
            if self.at(b"%") {
                self.pe_reference()?;
            } else if self.at(b"<!--") {
                self.comment()?;
            } else if self.at(b"<?") {
                self.pi()?;
            } else if self.at(b"<!ELEMENT") {
                self.element_decl()?;
            } else if self.at(b"<!ATTLIST") {
                self.attlist_decl()?;
            } else if self.at(b"<!ENTITY") {
                self.entity_decl()?;
            } else if self.at(b"<!NOTATION") {
                self.notation_decl()?;
            } else if self.at(b"<![") {
                if self.nframes > 1 {
                    return Err(self.error(
                        Fault::Refused,
                        b"a conditional section in a parameter entity",
                    ));
                }
                return self.fail(b"a conditional section outside the external subset");
            } else {
                return self.fail(b"a markup declaration is expected here");
            }
        }
    }

    fn pe_reference(&mut self) -> R<()> {
        self.adv(1);
        let n = self.name()?;
        self.expect(b";", b"a parameter-entity reference is not closed by `;`")?;
        self.pe_refs = true;
        let unread = match self.find_entity(self.span(n), true) {
            None => {
                if self.standalone == Some(true) {
                    return self.fail(b"a reference to an undeclared parameter entity");
                }
                true
            }
            Some(e) if self.st.entities[e].kind != 0 => true,
            Some(e) => {
                self.push_entity(e)?;
                false
            }
        };
        if unread && self.standalone != Some(true) {
            self.skip_decls = true;
        }
        Ok(())
    }

    fn element_decl(&mut self) -> R<()> {
        self.adv(9);
        self.req_s()?;
        self.qname()?;
        self.req_s()?;
        if self.at(b"EMPTY") {
            self.adv(5);
        } else if self.at(b"ANY") {
            self.adv(3);
        } else if self.at(b"(") {
            self.adv(1);
            self.content_model()?;
        } else {
            return self.decl_fail(b"a content specification is expected here");
        }
        self.skip_s();
        self.expect(b">", b"an element declaration is not closed by `>`")
    }

    fn suffix(&mut self) {
        if matches!(self.peek(), Some(b'?' | b'*' | b'+')) {
            self.adv(1);
        }
    }

    /// A content model after its first `(`.
    fn content_model(&mut self) -> R<()> {
        self.skip_s();
        if self.at(b"#PCDATA") {
            self.adv(7);
            self.skip_s();
            if self.at(b")") {
                self.adv(1);
                if self.at(b"*") {
                    self.adv(1);
                }
                return Ok(());
            }
            loop {
                self.skip_s();
                if self.at(b"|") {
                    self.adv(1);
                    self.skip_s();
                    self.qname()?;
                } else if self.at(b")*") {
                    self.adv(2);
                    return Ok(());
                } else {
                    return self.decl_fail(b"mixed content must be `(#PCDATA | a | b)*`");
                }
            }
        }
        let mut seps = [0u8; MAX_GROUPS];
        let mut level = 1usize;
        let mut item = true;
        loop {
            self.skip_s();
            if item {
                if self.at(b"(") {
                    if level >= MAX_GROUPS {
                        return self.bound(b"content-model groups nest deeper than the bound");
                    }
                    self.adv(1);
                    seps[level] = 0;
                    level += 1;
                    continue;
                }
                self.qname()?;
                self.suffix();
                item = false;
                continue;
            }
            match self.peek() {
                Some(c @ (b'|' | b',')) => {
                    let s = &mut seps[level - 1];
                    if *s == 0 {
                        *s = c;
                    } else if *s != c {
                        return self.fail(b"a content-model group mixes `|` and `,`");
                    }
                    self.adv(1);
                    item = true;
                }
                Some(b')') => {
                    self.adv(1);
                    self.suffix();
                    level -= 1;
                    if level == 0 {
                        return Ok(());
                    }
                }
                _ => return self.decl_fail(b"a content model is malformed here"),
            }
        }
    }

    fn attlist_decl(&mut self) -> R<()> {
        self.adv(9);
        self.req_s()?;
        let elem = self.qname()?;
        loop {
            let ws = self.skip_s();
            if self.at(b">") {
                self.adv(1);
                return Ok(());
            }
            if !ws {
                return self.decl_fail(b"white space is required before an attribute definition");
            }
            let name = self.qname()?;
            self.req_s()?;
            let tokenized = !self.at(b"CDATA");
            // Longest first; a keyword is a length, not a table of names
            // (a module holds no pointers in data).
            let keyword = if !tokenized {
                5
            } else if self.at(b"IDREFS") {
                6
            } else if self.at(b"IDREF") {
                5
            } else if self.at(b"ID") {
                2
            } else if self.at(b"ENTITIES") {
                8
            } else if self.at(b"ENTITY") {
                6
            } else if self.at(b"NMTOKENS") {
                8
            } else if self.at(b"NMTOKEN") {
                7
            } else {
                0
            };
            if keyword > 0 {
                self.adv(keyword);
            } else if self.at(b"NOTATION") {
                self.adv(8);
                self.req_s()?;
                self.expect(b"(", b"a notation type lists its notations in `(...)`")?;
                self.enumeration(true)?;
            } else if self.at(b"(") {
                self.adv(1);
                self.enumeration(false)?;
            } else {
                return self.decl_fail(b"an attribute type is expected here");
            }
            self.req_s()?;
            let default = if self.at(b"#REQUIRED") {
                self.adv(9);
                1
            } else if self.at(b"#IMPLIED") {
                self.adv(8);
                0
            } else {
                let fixed = self.at(b"#FIXED");
                if fixed {
                    self.adv(6);
                    self.req_s()?;
                }
                if fixed {
                    3
                } else {
                    2
                }
            };
            let store = !self.skip_decls
                && !(0..self.n_attdefs).any(|i| {
                    let d = self.st.attdefs[i];
                    self.span(d.elem) == self.span(elem) && self.span(d.name) == self.span(name)
                });
            let mut value = Span::EMPTY;
            if default >= 2 {
                if !matches!(self.peek(), Some(b'"' | b'\'')) {
                    return self.decl_fail(b"an attribute default is expected here");
                }
                self.tlen = 0;
                let (a, mut b) = self.att_value(store)?;
                if tokenized {
                    b = collapse(&mut self.st.text[..], a, b);
                }
                if store {
                    let start = self.dtd_len as u32;
                    let mut tmp = [0u8; 64];
                    let mut k = a;
                    while k < b {
                        let n = ((b - k) as usize).min(64);
                        tmp[..n].copy_from_slice(&self.st.text[k as usize..k as usize + n]);
                        self.dpush(&tmp[..n])?;
                        k += n as u32;
                    }
                    value = Span {
                        src: 1,
                        a: start,
                        b: self.dtd_len as u32,
                    };
                }
            }
            if store {
                if self.n_attdefs >= self.st.attdefs.len() {
                    return self.bound(b"more attribute declarations than the table holds");
                }
                let elem = self.keep(elem)?;
                let name = self.keep(name)?;
                self.st.attdefs[self.n_attdefs] = AttDef {
                    elem,
                    name,
                    tokenized,
                    default,
                    value,
                };
                self.n_attdefs += 1;
            }
        }
    }

    /// `( a | b | c )` after its `(`: names for a notation type, else
    /// name tokens.
    fn enumeration(&mut self, names: bool) -> R<()> {
        loop {
            self.skip_s();
            if names {
                self.ncname()?;
            } else {
                let f = self.fr();
                match scan_nmtoken(self.src(f.src), f.pos as usize, f.end as usize) {
                    Some(j) => self.frames[self.nframes - 1].pos = j as u32,
                    None => return self.decl_fail(b"a name token is expected here"),
                }
            }
            self.skip_s();
            if self.at(b")") {
                self.adv(1);
                return Ok(());
            }
            self.expect(b"|", b"`|` or `)` is expected here")?;
        }
    }

    fn entity_decl(&mut self) -> R<()> {
        self.adv(8);
        self.req_s()?;
        let pe = self.at(b"%");
        if pe {
            self.adv(1);
            self.req_s()?;
        }
        let name = self.ncname()?;
        self.req_s()?;
        let store = !self.skip_decls && self.find_entity(self.span(name), pe).is_none();
        let mut ent = Entity {
            name,
            value: Span::EMPTY,
            kind: 0,
            pe,
        };
        if matches!(self.peek(), Some(b'"' | b'\'')) {
            ent.value = self.entity_value(store)?;
        } else {
            self.external_id(false)?;
            ent.kind = 1;
            let ws = self.skip_s();
            if self.at(b"NDATA") {
                if !ws {
                    return self.fail(b"white space is required before `NDATA`");
                }
                if pe {
                    return self.fail(b"a parameter entity cannot be unparsed (`NDATA`)");
                }
                self.adv(5);
                self.req_s()?;
                self.ncname()?;
                ent.kind = 2;
            }
        }
        self.skip_s();
        self.expect(b">", b"an entity declaration is not closed by `>`")?;
        if store {
            if self.n_entities >= self.st.entities.len() {
                return self.bound(b"more entity declarations than the table holds");
            }
            ent.name = self.keep(name)?;
            self.st.entities[self.n_entities] = ent;
            self.n_entities += 1;
        }
        Ok(())
    }

    /// An entity's literal value: its replacement text, stored when `store`
    /// (character references replaced, general references kept, line ends
    /// normalised).
    fn entity_value(&mut self, store: bool) -> R<Span> {
        let q = self.peek().unwrap_or(b'"');
        self.adv(1);
        let start = self.dtd_len as u32;
        let raw = self.raw_lines();
        loop {
            let Some(c) = self.peek() else {
                return self.fail(b"an unterminated entity value");
            };
            if c == q {
                self.adv(1);
                break;
            }
            match c {
                b'%' => {
                    return self.fail(b"a parameter-entity reference inside a markup declaration in the internal subset");
                }
                b'&' => {
                    let f = self.fr();
                    let b = self.src(f.src);
                    let (i, end) = (f.pos as usize, f.end as usize);
                    if b.get(i + 1).copied() == Some(b'#') {
                        let Some((v, j)) = scan_char_ref(b, i, end) else {
                            return self.fail(b"a malformed character reference, or one to a character XML does not allow");
                        };
                        self.frames[self.nframes - 1].pos = j as u32;
                        if store {
                            let mut e = [0u8; 4];
                            let n = encode_utf8(v, &mut e);
                            self.dpush(&e[..n])?;
                        }
                    } else {
                        let ok =
                            scan_name(b, i + 1, end).filter(|&j| b.get(j).copied() == Some(b';'));
                        let Some(j) = ok else {
                            return self.fail(b"`&` that does not begin a reference");
                        };
                        if store {
                            let mut k = i;
                            while k <= j {
                                let x = self.src(f.src)[k];
                                self.dpush(&[x])?;
                                k += 1;
                            }
                        }
                        self.frames[self.nframes - 1].pos = j as u32 + 1;
                    }
                }
                b'\r' if raw => {
                    self.adv(1);
                    if self.peek() == Some(b'\n') {
                        self.adv(1);
                    }
                    if store {
                        self.dpush(b"\n")?;
                    }
                }
                _ => {
                    self.adv(1);
                    if store {
                        self.dpush(&[c])?;
                    }
                }
            }
        }
        Ok(Span {
            src: 1,
            a: start,
            b: if store { self.dtd_len as u32 } else { start },
        })
    }

    fn notation_decl(&mut self) -> R<()> {
        self.adv(10);
        self.req_s()?;
        let name = self.ncname()?;
        self.req_s()?;
        let (p, s) = self.external_id(true)?;
        self.skip_s();
        self.expect(b">", b"a notation declaration is not closed by `>`")?;
        let first =
            !(0..self.n_notations).any(|i| self.span(self.st.notations[i].name) == self.span(name));
        if first {
            if self.n_notations >= self.st.notations.len() {
                return self.bound(b"more notation declarations than the table holds");
            }
            let name = self.keep(name)?;
            let public = match p {
                Some(p) => self.keep(p)?,
                None => Span::EMPTY,
            };
            let system = match s {
                Some(s) => self.keep(s)?,
                None => Span::EMPTY,
            };
            self.st.notations[self.n_notations] = NotationDef {
                name,
                public,
                system,
                has_public: p.is_some(),
                has_system: s.is_some(),
            };
            self.n_notations += 1;
        }
        Ok(())
    }

    /// A quoted attribute value in the current frame, normalised (§3.3.3)
    /// into the text buffer: its range there. Entities are expanded when
    /// `expand` (else only checked for syntax).
    fn att_value(&mut self, expand: bool) -> R<(u32, u32)> {
        let f = self.fr();
        let q = self.peek().unwrap_or(b'"');
        let Some(n) = self.rest()[1..].iter().position(|&c| c == q) else {
            return self.fail(b"an unterminated attribute value");
        };
        let start = self.tlen as u32;
        // The literal, then each entity it refers to: (src, pos, end, entity).
        let mut stk = [(0u8, 0u32, 0u32, u16::MAX); MAX_FRAMES];
        stk[0] = (f.src, f.pos + 1, f.pos + 1 + n as u32, u16::MAX);
        let mut k = 1usize;
        while k > 0 {
            let (src, pos, end, _) = stk[k - 1];
            if pos >= end {
                k -= 1;
                continue;
            }
            let b = self.src(src);
            let (i, e) = (pos as usize, end as usize);
            let c = b[i];
            match c {
                b'<' => {
                    if k == 1 {
                        self.frames[self.nframes - 1].pos = pos;
                    }
                    return self.fail(b"`<` in an attribute value");
                }
                b'&' if b.get(i + 1).copied() == Some(b'#') => {
                    let Some((v, j)) = scan_char_ref(b, i, e) else {
                        return self.fail(b"a malformed character reference, or one to a character XML does not allow");
                    };
                    stk[k - 1].1 = j as u32;
                    self.tpush_char(v)?;
                }
                b'&' => {
                    let ok = scan_name(b, i + 1, e).filter(|&j| b.get(j).copied() == Some(b';'));
                    let Some(j) = ok else {
                        return self.fail(b"`&` that does not begin a reference");
                    };
                    stk[k - 1].1 = j as u32 + 1;
                    let name = Span {
                        src,
                        a: pos + 1,
                        b: j as u32,
                    };
                    if let Some(p) = predefined(self.span(name)) {
                        self.tpush(&[p])?;
                        continue;
                    }
                    if !expand {
                        continue;
                    }
                    match self.find_entity(self.span(name), false) {
                        None => {
                            if self.wfc_declared() {
                                return self.fail(b"a reference to an undeclared entity");
                            }
                            let Some((a, b)) = self.external_entity(name) else {
                                self.dropped = true;
                                continue;
                            };
                            for c in [a, b] {
                                if matches!(c, 9 | 10 | 13) {
                                    self.tpush(b" ")?;
                                } else if c != 0 {
                                    self.tpush_char(c)?;
                                }
                            }
                        }
                        Some(x) if self.st.entities[x].kind != 0 => {
                            return self.fail(
                                b"an attribute value refers to an external or unparsed entity",
                            );
                        }
                        Some(x) => {
                            if stk[..k].iter().any(|s| s.3 as usize == x)
                                || self.frames[1..self.nframes]
                                    .iter()
                                    .any(|f| f.entity as usize == x)
                            {
                                return self.fail(b"an entity refers to itself");
                            }
                            if k >= MAX_FRAMES {
                                return self.bound(b"entities nest deeper than the bound");
                            }
                            let v = self.st.entities[x].value;
                            self.charge(v.len())?;
                            stk[k] = (1, v.a, v.b, x as u16);
                            k += 1;
                        }
                    }
                }
                b' ' | b'\t' | b'\n' => {
                    stk[k - 1].1 += 1;
                    self.tpush(b" ")?;
                }
                b'\r' => {
                    stk[k - 1].1 += 1;
                    if src == 0 && b.get(i + 1).copied() == Some(b'\n') && i + 1 < e {
                        stk[k - 1].1 += 1;
                    }
                    self.tpush(b" ")?;
                }
                _ => {
                    stk[k - 1].1 += 1;
                    self.tpush(&[c])?;
                }
            }
        }
        self.adv(n + 2);
        Ok((start, self.tlen as u32))
    }

    fn start_tag(&mut self) -> R<Ev> {
        let at = self.frames[0].pos as usize;
        self.adv(1);
        let name = self.name()?;
        self.tlen = 0;
        self.n_attrs = 0;
        let empty;
        loop {
            let ws = self.skip_s();
            match self.peek() {
                Some(b'>') => {
                    self.adv(1);
                    empty = false;
                    break;
                }
                Some(b'/') if self.peek_at(1) == Some(b'>') => {
                    self.adv(2);
                    empty = true;
                    break;
                }
                None => return self.fail(b"an unterminated start tag"),
                _ => {}
            }
            if !ws {
                return self.fail(b"white space is required between attributes");
            }
            let an = self.name()?;
            self.skip_s();
            self.expect(b"=", b"an attribute needs `=` and a value")?;
            self.skip_s();
            if !matches!(self.peek(), Some(b'"' | b'\'')) {
                return self.fail(b"an attribute value must be quoted");
            }
            let dup = (0..self.n_attrs).any(|i| self.span(self.st.attrs[i].name) == self.span(an));
            if dup {
                return self.fail(b"an attribute is given twice");
            }
            let (va, vb) = self.att_value(true)?;
            if self.n_attrs >= self.st.attrs.len() {
                return self.bound(b"more attributes than the table holds");
            }
            self.st.attrs[self.n_attrs] = AttrSlot {
                name: an,
                va,
                vb,
                uri: Uri::NONE,
                specified: true,
                xmlns: false,
            };
            self.n_attrs += 1;
        }
        self.defaults(name)?;
        if self.depth >= self.st.open.len() {
            return self.bound(b"elements nest deeper than the bound");
        }
        let bindings = self.n_bindings as u16;
        let names_len = self.names_len as u32;
        let uri = if self.opts.namespaces {
            self.namespaces(name)?
        } else {
            Uri::NONE
        };
        self.st.open[self.depth] = Open {
            name,
            frame: (self.nframes - 1) as u16,
            bindings,
            names_len,
            uri,
        };
        self.depth += 1;
        self.pending_end = empty;
        Ok(Ev::Start(empty, at))
    }

    /// Declared attributes: tokenized values normalised, defaults added.
    fn defaults(&mut self, elem: Span) -> R<()> {
        for d in 0..self.n_attdefs {
            let def = self.st.attdefs[d];
            if self.span(def.elem) != self.span(elem) {
                continue;
            }
            let given = (0..self.n_attrs)
                .find(|&i| self.span(self.st.attrs[i].name) == self.span(def.name));
            match given {
                Some(i) => {
                    if def.tokenized {
                        let a = self.st.attrs[i];
                        self.st.attrs[i].vb = collapse(&mut self.st.text[..], a.va, a.vb);
                    }
                }
                None if def.default >= 2 => {
                    let va = self.tlen as u32;
                    let (x, y) = (def.value.a as usize, def.value.b as usize);
                    let n = y - x;
                    if self.tlen + n > self.st.text.len() {
                        return self.bound(b"a value is larger than the text buffer");
                    }
                    self.st.text[self.tlen..self.tlen + n].copy_from_slice(&self.st.dtd[x..y]);
                    self.tlen += n;
                    if self.n_attrs >= self.st.attrs.len() {
                        return self.bound(b"more attributes than the table holds");
                    }
                    self.st.attrs[self.n_attrs] = AttrSlot {
                        name: def.name,
                        va,
                        vb: self.tlen as u32,
                        uri: Uri::NONE,
                        specified: false,
                        xmlns: false,
                    };
                    self.n_attrs += 1;
                }
                None => {}
            }
        }
        Ok(())
    }

    fn resolve(&self, prefix: &[u8]) -> Option<Uri> {
        if prefix == b"xml" {
            return Some(Uri::XML);
        }
        for i in (0..self.n_bindings).rev() {
            let b = self.st.bindings[i];
            if self.span(b.prefix) == prefix {
                if b.ua == b.ub {
                    return Some(Uri::NONE);
                }
                return Some(Uri {
                    tag: 3,
                    a: b.ua,
                    b: b.ub,
                });
            }
        }
        if prefix.is_empty() {
            Some(Uri::NONE)
        } else {
            None
        }
    }

    /// Namespace processing of the start tag just read: bindings, then the
    /// element's and attributes' namespaces, then uniqueness.
    fn namespaces(&mut self, name: Span) -> R<Uri> {
        for i in 0..self.n_attrs {
            let a = self.st.attrs[i];
            let qn = self.span(a.name);
            let prefix = if qn == b"xmlns" {
                Span {
                    b: a.name.a,
                    ..a.name
                }
            } else if qn.starts_with(b"xmlns:") {
                if qn.len() == 6 {
                    return self.fail(b"`xmlns:` declares no prefix");
                }
                Span {
                    a: a.name.a + 6,
                    ..a.name
                }
            } else {
                continue;
            };
            self.st.attrs[i].xmlns = true;
            self.st.attrs[i].uri = Uri::XMLNS;
            let p = self.span(prefix);
            let v = &self.st.text[a.va as usize..a.vb as usize];
            if !p.is_empty() {
                if fluxor_rt::has_byte(p, b':') || !is_name_start(char_at(p, 0).0) {
                    return self.fail(b"a namespace prefix that is not an NCName");
                }
                if p == b"xmlns" {
                    return self.fail(b"the prefix `xmlns` cannot be declared");
                }
                if v.is_empty() {
                    return self.fail(b"a prefix cannot be undeclared in Namespaces 1.0");
                }
            }
            if p == b"xml" && *v != *XML_NS {
                return self.fail(b"the prefix `xml` is bound only to its namespace");
            }
            if p != b"xml" && *v == *XML_NS {
                return self.fail(b"the XML namespace is bound only to `xml`");
            }
            if *v == *XMLNS_NS {
                return self.fail(b"the `xmlns` namespace cannot be bound");
            }
            if p == b"xml" {
                continue;
            }
            let n = v.len();
            if self.names_len + n > self.st.names.len() {
                return self.bound(b"the namespaces in scope are larger than the names buffer");
            }
            let ua = self.names_len as u32;
            self.st
                .names
                .get_mut(self.names_len..self.names_len + n)
                .unwrap_or(&mut [])
                .copy_from_slice(&self.st.text[a.va as usize..a.vb as usize]);
            self.names_len += n;
            if self.n_bindings >= self.st.bindings.len() {
                return self.bound(b"more namespace declarations in scope than the table holds");
            }
            self.st.bindings[self.n_bindings] = Binding {
                prefix,
                ua,
                ub: self.names_len as u32,
            };
            self.n_bindings += 1;
        }
        let qn = self.span(name);
        if !is_qname(qn) {
            return self.fail(b"a name with a misplaced colon (Namespaces: not a QName)");
        }
        let prefix = qn
            .iter()
            .position(|&c| c == b':')
            .map(|i| &qn[..i])
            .unwrap_or(&[]);
        if prefix == b"xmlns" {
            return self.fail(b"an element cannot have the prefix `xmlns`");
        }
        let Some(uri) = self.resolve(prefix) else {
            return self.fail(b"an element's namespace prefix is not declared");
        };
        for i in 0..self.n_attrs {
            let a = self.st.attrs[i];
            if a.xmlns {
                continue;
            }
            let qn = self.span(a.name);
            if !is_qname(qn) {
                return self.fail(b"a name with a misplaced colon (Namespaces: not a QName)");
            }
            if let Some(c) = qn.iter().position(|&c| c == b':') {
                let Some(u) = self.resolve(&qn[..c]) else {
                    return self.fail(b"an attribute's namespace prefix is not declared");
                };
                self.st.attrs[i].uri = u;
            }
        }
        let v = self.view();
        for i in 0..self.n_attrs {
            let a = self.st.attrs[i];
            if a.uri.tag == 0 || a.xmlns {
                continue;
            }
            let qa = v.qname(a.name, a.uri, true);
            for j in i + 1..self.n_attrs {
                let b = self.st.attrs[j];
                if b.uri.tag == 0 || b.xmlns {
                    continue;
                }
                let qb = v.qname(b.name, b.uri, true);
                if qa.local == qb.local && qa.ns == qb.ns {
                    return self.fail(b"two attributes with the same namespace and local name");
                }
            }
        }
        Ok(uri)
    }

    fn close(&mut self) -> Ev {
        let o = self.st.open[self.depth - 1];
        self.depth -= 1;
        self.n_bindings = o.bindings as usize;
        self.names_len = o.names_len as usize;
        self.last = o;
        if self.depth == 0 {
            self.phase = Phase::Epilog;
        }
        Ev::End
    }

    fn content(&mut self) -> R<Ev> {
        self.tlen = 0;
        if self.in_cdata {
            return self.cdata();
        }
        loop {
            if self.rest().is_empty() {
                if self.nframes > 1 {
                    if self.depth != self.fr().depth as usize {
                        return self.fail(b"an element begun in an entity does not end in it");
                    }
                    self.nframes -= 1;
                    continue;
                }
                return self.fail(b"the document ends inside an element");
            }
            if self.tlen + 4 > self.st.text.len() {
                return Ok(Ev::Text(self.tlen as u32));
            }
            let c = self.peek().unwrap_or(0);
            if c == b'<' {
                if self.tlen > 0 {
                    return Ok(Ev::Text(self.tlen as u32));
                }
                return self.markup();
            }
            if c == b'&' {
                let f = self.fr();
                let b = self.src(f.src);
                let (i, end) = (f.pos as usize, f.end as usize);
                if b.get(i + 1).copied() == Some(b'#') {
                    let Some((v, j)) = scan_char_ref(b, i, end) else {
                        return self.fail(b"a malformed character reference, or one to a character XML does not allow");
                    };
                    self.frames[self.nframes - 1].pos = j as u32;
                    self.tpush_char(v)?;
                    continue;
                }
                let ok = scan_name(b, i + 1, end).filter(|&j| b.get(j).copied() == Some(b';'));
                let Some(j) = ok else {
                    return self.fail(b"`&` that does not begin a reference");
                };
                let name = Span {
                    src: f.src,
                    a: f.pos + 1,
                    b: j as u32,
                };
                if let Some(p) = predefined(self.span(name)) {
                    self.frames[self.nframes - 1].pos = j as u32 + 1;
                    self.tpush(&[p])?;
                    continue;
                }
                let found = self.find_entity(self.span(name), false);
                let skip = match found {
                    None => {
                        if self.wfc_declared() {
                            return self.fail(b"a reference to an undeclared entity");
                        }
                        if let Some((a, b)) = self.external_entity(name) {
                            self.frames[self.nframes - 1].pos = j as u32 + 1;
                            self.tpush_char(a)?;
                            if b != 0 {
                                self.tpush_char(b)?;
                            }
                            continue;
                        }
                        true
                    }
                    Some(x) => match self.st.entities[x].kind {
                        2 => return self.fail(b"a reference to an unparsed entity in content"),
                        1 => true,
                        _ => false,
                    },
                };
                if skip {
                    if self.tlen > 0 {
                        return Ok(Ev::Text(self.tlen as u32));
                    }
                    self.frames[self.nframes - 1].pos = j as u32 + 1;
                    return Ok(Ev::Skipped(name));
                }
                self.frames[self.nframes - 1].pos = j as u32 + 1;
                if let Some(x) = found {
                    self.push_entity(x)?;
                }
                continue;
            }
            if c == b']' && self.at(b"]]>") {
                return self.fail(b"`]]>` in character data");
            }
            if c == b'\r' && self.raw_lines() {
                self.adv(1);
                if self.peek() == Some(b'\n') {
                    self.adv(1);
                }
                self.tpush(b"\n")?;
                continue;
            }
            let f = self.fr();
            let n = if c < 0x80 {
                1
            } else {
                char_at(self.src(f.src), f.pos as usize).1
            };
            let i = f.pos as usize;
            let mut tmp = [0u8; 4];
            tmp[..n].copy_from_slice(&self.src(f.src)[i..i + n]);
            self.adv(n);
            self.tpush(&tmp[..n])?;
        }
    }

    fn cdata(&mut self) -> R<Ev> {
        let raw = self.raw_lines();
        loop {
            if self.at(b"]]>") {
                self.adv(3);
                self.in_cdata = false;
                return Ok(Ev::CData(self.tlen as u32));
            }
            let Some(c) = self.peek() else {
                return self.fail(b"an unterminated CDATA section");
            };
            if self.tlen + 4 > self.st.text.len() {
                return Ok(Ev::CData(self.tlen as u32));
            }
            if c == b'\r' && raw {
                self.adv(1);
                if self.peek() == Some(b'\n') {
                    self.adv(1);
                }
                self.tpush(b"\n")?;
            } else {
                self.adv(1);
                self.tpush(&[c])?;
            }
        }
    }

    fn markup(&mut self) -> R<Ev> {
        if self.at(b"</") {
            self.adv(2);
            let n = self.name()?;
            self.skip_s();
            self.expect(b">", b"an end tag is not closed by `>`")?;
            let top = self.st.open[self.depth - 1];
            if self.span(top.name) != self.span(n) {
                return self.fail(b"an end tag that does not match its start tag");
            }
            if top.frame as usize != self.nframes - 1 {
                return self.fail(b"an element's start and end tags are in different entities");
            }
            return Ok(self.close());
        }
        if self.at(b"<!--") {
            return self.comment();
        }
        if self.at(b"<![CDATA[") {
            self.adv(9);
            self.in_cdata = true;
            return self.cdata();
        }
        if self.at(b"<?") {
            return self.pi();
        }
        if self.at(b"<!") {
            return self.fail(b"a markup declaration inside an element");
        }
        self.start_tag()
    }
}

/// Collapse the spaces of `buf[a..b]` (§3.3.3, a tokenized type): no
/// leading or trailing space, single spaces between. The new end.
fn collapse(buf: &mut [u8], a: u32, b: u32) -> u32 {
    let (a, b) = (a as usize, b as usize);
    let mut w = a;
    let mut space = false;
    for r in a..b {
        let c = buf[r];
        if c == b' ' {
            space = w > a;
            continue;
        }
        if space {
            buf[w] = b' ';
            w += 1;
            space = false;
        }
        buf[w] = c;
        w += 1;
    }
    w as u32
}
