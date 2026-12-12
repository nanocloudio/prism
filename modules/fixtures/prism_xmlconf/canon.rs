//! One xmlconf case judged: the document decoded and parsed by
//! `modules/common/xml.rs`, its canonical form written, and a verdict.
//!
//! The canonical form is the suite's own (James Clark's, as the `OUTPUT`
//! files hold it): no XML declaration or comments; elements as start and
//! end tags; attributes sorted by name, in double quotes; `&amp;`,
//! `&lt;`, `&gt;`, `&quot;`, `&#9;`, `&#10;` and `&#13;` in text and
//! values; processing instructions as `<?target data?>`. When the document
//! declares notations it is the second canonical form: a document type
//! declaration listing them, sorted by name, comes first.

use super::xml::{self, Event, Fault, Parser, Store};

/// Bytes a case's document may decode to.
pub const DECODED: usize = 640 * 1024;
const DTD: usize = 64 * 1024;
const TEXT: usize = 16 * 1024;
const NAMES: usize = 8 * 1024;
const ENTITIES: usize = 256;
const ATTDEFS: usize = 256;
const NOTATIONS: usize = 64;
const OPEN: usize = 256;
const ATTRS: usize = 128;
const BINDINGS: usize = 128;
/// Bytes a canonical form may take.
pub const CANON: usize = 640 * 1024;
/// Entity replacement text a case may read in all.
const EXPANSION: u32 = 1 << 20;

/// What judging a case needs: the parser's store, and room for the
/// decoded document and its canonical form. Valid all-zero, so it can live
/// in module state.
pub struct Space {
    decoded: [u8; DECODED],
    dtd: [u8; DTD],
    text: [u8; TEXT],
    names: [u8; NAMES],
    entities: [xml::Entity; ENTITIES],
    attdefs: [xml::AttDef; ATTDEFS],
    notations: [xml::NotationDef; NOTATIONS],
    open: [xml::Open; OPEN],
    attrs: [xml::AttrSlot; ATTRS],
    bindings: [xml::Binding; BINDINGS],
    canon: [u8; CANON],
}

/// A case's flags, as the driver sends them.
pub const REJECT: u8 = 1;
pub const NAMESPACES: u8 = 2;
pub const COMPARE: u8 = 4;

/// A verdict, with what the parser said and where.
pub struct Verdict {
    pub letter: u8,
    pub line: u32,
    pub column: u32,
    pub msg: &'static [u8],
}

struct Out<'a> {
    buf: &'a mut [u8],
    len: usize,
    over: bool,
}

impl Out<'_> {
    fn put(&mut self, b: &[u8]) {
        if self.len + b.len() > self.buf.len() {
            self.over = true;
            return;
        }
        self.buf[self.len..self.len + b.len()].copy_from_slice(b);
        self.len += b.len();
    }

    fn escaped(&mut self, s: &[u8]) {
        for &c in s {
            match c {
                b'&' => self.put(b"&amp;"),
                b'<' => self.put(b"&lt;"),
                b'>' => self.put(b"&gt;"),
                b'"' => self.put(b"&quot;"),
                b'\t' => self.put(b"&#9;"),
                b'\n' => self.put(b"&#10;"),
                b'\r' => self.put(b"&#13;"),
                _ => self.put(&[c]),
            }
        }
    }
}

/// Parse `doc` to its end, writing its canonical form.
fn canonical(p: &mut Parser, out: &mut Out) -> Result<(), xml::Error> {
    loop {
        let mut doctype = [0u8; 256];
        let mut doctype_len = None;
        match p.next_event()? {
            None => return Ok(()),
            Some(Event::Doctype(d)) => {
                let n = d.name.len().min(doctype.len());
                doctype[..n].copy_from_slice(&d.name[..n]);
                doctype_len = Some(n);
            }
            Some(Event::Start(e)) => {
                out.put(b"<");
                out.put(e.name.raw);
                let mut order = [0u8; ATTRS];
                let n = e.attr_count().min(ATTRS);
                for (i, slot) in order.iter_mut().enumerate().take(n) {
                    *slot = i as u8;
                }
                for i in 1..n {
                    let mut j = i;
                    while j > 0 {
                        let a = e.attr_at(order[j - 1] as usize).map(|a| a.name.raw);
                        let b = e.attr_at(order[j] as usize).map(|a| a.name.raw);
                        if a <= b {
                            break;
                        }
                        order.swap(j - 1, j);
                        j -= 1;
                    }
                }
                for &i in &order[..n] {
                    if let Some(a) = e.attr_at(i as usize) {
                        out.put(b" ");
                        out.put(a.name.raw);
                        out.put(b"=\"");
                        out.escaped(a.value);
                        out.put(b"\"");
                    }
                }
                out.put(b">");
            }
            Some(Event::End(q)) => {
                out.put(b"</");
                out.put(q.raw);
                out.put(b">");
            }
            Some(Event::Text(t)) | Some(Event::CData(t)) => out.escaped(t),
            Some(Event::Pi { target, data }) => {
                out.put(b"<?");
                out.put(target);
                out.put(b" ");
                out.put(data);
                out.put(b"?>");
            }
            Some(_) => {}
        }
        if let Some(n) = doctype_len {
            if p.notation_count() > 0 {
                out.put(b"<!DOCTYPE ");
                out.put(&doctype[..n]);
                out.put(b" [\n");
                notations(p, out);
                out.put(b"]>\n");
            }
        }
    }
}

/// The declared notations, sorted by name.
fn notations(p: &Parser, out: &mut Out) {
    let count = p.notation_count().min(64);
    let mut order = [0u8; 64];
    for (i, slot) in order.iter_mut().enumerate().take(count) {
        *slot = i as u8;
    }
    for i in 1..count {
        let mut j = i;
        while j > 0 {
            let a = p.notation(order[j - 1] as usize).map(|n| n.name);
            let b = p.notation(order[j] as usize).map(|n| n.name);
            if a <= b {
                break;
            }
            order.swap(j - 1, j);
            j -= 1;
        }
    }
    for &i in &order[..count] {
        let Some(n) = p.notation(i as usize) else {
            continue;
        };
        out.put(b"<!NOTATION ");
        out.put(n.name);
        match (n.public, n.system) {
            (Some(pubid), Some(sys)) => {
                out.put(b" PUBLIC '");
                out.put(pubid);
                out.put(b"' '");
                out.put(sys);
                out.put(b"'");
            }
            (Some(pubid), None) => {
                out.put(b" PUBLIC '");
                out.put(pubid);
                out.put(b"'");
            }
            (None, Some(sys)) => {
                out.put(b" SYSTEM '");
                out.put(sys);
                out.put(b"'");
            }
            (None, None) => {}
        }
        out.put(b">\n");
    }
}

/// Judge one case: `raw` is the document's bytes as stored, `expected` its
/// canonical form when `flags` has [`COMPARE`].
pub fn judge(space: &mut Space, raw: &[u8], flags: u8, expected: &[u8]) -> Verdict {
    let reject = flags & REJECT != 0;
    let fault = |e: xml::Error| Verdict {
        letter: match e.fault {
            Fault::Malformed if reject => b'P',
            Fault::Malformed => b'F',
            Fault::Refused => b'R',
            Fault::Bound => b'T',
        },
        line: e.line,
        column: e.column,
        msg: e.msg,
    };
    let Space {
        decoded,
        dtd,
        text,
        names,
        entities,
        attdefs,
        notations,
        open,
        attrs,
        bindings,
        canon,
    } = space;
    let (doc, encoding) = match xml::decode(raw, decoded) {
        Ok(d) => d,
        Err(e) => return fault(e),
    };
    let store = Store {
        dtd,
        text,
        names,
        entities,
        attdefs,
        notations,
        open,
        attrs,
        bindings,
    };
    let opts = xml::Options {
        namespaces: flags & NAMESPACES != 0,
        expansion_limit: EXPANSION,
        encoding,
    };
    let mut parser = Parser::new(doc, store, opts);
    let mut out = Out {
        buf: canon,
        len: 0,
        over: false,
    };
    if let Err(e) = canonical(&mut parser, &mut out) {
        return fault(e);
    }
    let ok = |letter, msg| Verdict {
        letter,
        line: 0,
        column: 0,
        msg,
    };
    if reject {
        return ok(b'F', b"accepted a document that is not well-formed");
    }
    if flags & COMPARE != 0 {
        if out.over {
            return ok(b'T', b"the canonical form is larger than its buffer");
        }
        if &out.buf[..out.len] != expected {
            return ok(b'F', b"the canonical form differs from the suite's");
        }
    }
    ok(b'P', b"")
}
