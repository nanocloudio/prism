//! An HTML document a front end lowers its document to (Markdown, XHTML,
//! text), written as one line (`front_page.rs` `PAGE`, `PAGE_HTML`).
//!
//! The compiler's diagnostics on a page name its first line and a column,
//! the byte offset in the page, which the front end's map takes back to
//! the source (`prism_compile` `driver.rs` `Verdict::remap`). So a page
//! holds no line break where the HTML tokenizer would read it the same
//! without one ([`linearize`]), as the tokenizer reads them:
//!
//! - in text (and RCDATA: `textarea`, `title`) a line feed is `&#10;`, the
//!   same character token;
//! - in a tag, outside a quoted attribute value, a space (both are
//!   whitespace there); inside one, `&#10;`;
//! - in a comment, a doctype, a processing instruction or a bogus comment,
//!   a space (their data is not rendered);
//! - just after a `pre`, `listing` or `textarea` start tag, nothing: the
//!   tree builder drops that line feed, and a `&#10;` there it drops too,
//!   which the compiler does not (it drops a line feed only as written).
//!   A second line feed then follows an empty comment (`<!---->`), which
//!   the tree builder does not drop; in a `textarea` (no comments in
//!   RCDATA) the first stays as written;
//! - in raw text (`style`, `script`, `xmp`, `iframe`, `noembed`,
//!   `noframes`, `plaintext`) it stays: no reference is read there. A
//!   diagnostic past it names the page's line, not the source's.
//!
//! Self-contained: names no other module.

const DATA: u8 = 0;
const TAG: u8 = 1;
const COMMENT: u8 = 2;
const BOGUS: u8 = 3;
const RAW: u8 = 4;
const RCDATA: u8 = 5;

/// Raw text and RCDATA elements' names, comma-separated (no table of
/// pointers in a module).
const RAW_NAMES: &[u8] = b"style,script,xmp,iframe,noembed,noframes,plaintext";
const RCDATA_NAMES: &[u8] = b"textarea,title";
const LF_NAMES: &[u8] = b"pre,listing,textarea";

fn named(list: &[u8], name: &[u8]) -> bool {
    !name.is_empty()
        && list
            .split(|&c| c == b',')
            .any(|n| n.eq_ignore_ascii_case(name))
}

/// Bytes written at `*at` in `out`; false once it is full.
struct W<'a> {
    out: &'a mut [u8],
    at: &'a mut usize,
    ok: bool,
}

impl W<'_> {
    fn put(&mut self, b: &[u8]) {
        if *self.at + b.len() > self.out.len() {
            self.ok = false;
            return;
        }
        self.out[*self.at..*self.at + b.len()].copy_from_slice(b);
        *self.at += b.len();
    }
}

/// Write `html` into `out` at `*at` as one line (above). `marks`, offsets
/// in `html` in increasing order, become the offsets in `out` they were
/// written at. False when `out` fills.
pub fn linearize(html: &[u8], out: &mut [u8], at: &mut usize, marks: &mut [u32]) -> bool {
    let mut w = W { out, at, ok: true };
    let mut st = DATA;
    let mut name = [0u8; 16];
    let mut name_len = 0usize;
    let mut named_taken = false;
    let mut end_tag = false;
    let mut quote = 0u8;
    let mut after_eq = false;
    let mut raw = [0u8; 16];
    let mut raw_len = 0usize;
    let mut drop_lf = false;
    let mut mk = 0usize;
    let mut i = 0usize;
    while i < html.len() && w.ok {
        while mk < marks.len() && marks[mk] as usize <= i {
            marks[mk] = *w.at as u32;
            mk += 1;
        }
        let c = html[i];
        let lf_dropped = drop_lf;
        drop_lf = false;
        match st {
            DATA | RCDATA => {
                if c == b'\n' {
                    if !lf_dropped {
                        w.put(b"&#10;");
                    } else if html.get(i + 1).copied() == Some(b'\n') {
                        // The tree builder drops the character after the
                        // start tag if it is a line feed, written or a
                        // reference: the next one keeps its place behind
                        // a comment (in RCDATA, which has none, the
                        // dropped one stays written).
                        w.put(if st == RCDATA { b"\n" } else { b"<!---->" });
                    }
                    i += 1;
                    continue;
                }
                if c != b'<' {
                    w.put(&[c]);
                    i += 1;
                    continue;
                }
                let rest = &html[i..];
                if st == RCDATA {
                    if ends_raw(rest, &raw[..raw_len]) {
                        st = TAG;
                        end_tag = true;
                        named_taken = false;
                        quote = 0;
                        after_eq = false;
                        w.put(b"</");
                        i += 2;
                    } else {
                        w.put(b"<");
                        i += 1;
                    }
                    continue;
                }
                if rest.starts_with(b"<!--") {
                    w.put(b"<!--");
                    i += 4;
                    // `<!-->` and `<!--->` close at once.
                    if html[i..].starts_with(b">") {
                        w.put(b">");
                        i += 1;
                    } else if html[i..].starts_with(b"->") {
                        w.put(b"->");
                        i += 2;
                    } else {
                        st = COMMENT;
                    }
                    continue;
                }
                let next = rest.get(1).copied().unwrap_or(0);
                if next == b'!' || next == b'?' {
                    st = BOGUS;
                    w.put(b"<");
                    i += 1;
                    continue;
                }
                if next == b'/' && rest.get(2).is_some_and(|c| c.is_ascii_alphabetic()) {
                    st = TAG;
                    end_tag = true;
                    named_taken = false;
                    quote = 0;
                    after_eq = false;
                    w.put(b"</");
                    i += 2;
                    continue;
                }
                if next.is_ascii_alphabetic() {
                    st = TAG;
                    end_tag = false;
                    named_taken = false;
                    quote = 0;
                    after_eq = false;
                    w.put(b"<");
                    i += 1;
                    continue;
                }
                w.put(b"<");
                i += 1;
            }
            TAG => {
                if !named_taken {
                    // The tag's name, as written.
                    let mut k = i;
                    while k < html.len()
                        && !matches!(html[k], b' ' | b'\t' | b'\n' | b'\r' | 0x0C | b'/' | b'>')
                    {
                        k += 1;
                    }
                    name_len = (k - i).min(name.len());
                    name[..name_len].copy_from_slice(&html[i..i + name_len]);
                    w.put(&html[i..k]);
                    i = k;
                    named_taken = true;
                    continue;
                }
                if quote != 0 {
                    if c == b'\n' {
                        w.put(b"&#10;");
                    } else {
                        w.put(&[c]);
                        if c == quote {
                            quote = 0;
                        }
                    }
                    i += 1;
                    continue;
                }
                match c {
                    b'\n' => w.put(b" "),
                    b'"' | b'\'' if after_eq => {
                        quote = c;
                        w.put(&[c]);
                    }
                    b'>' => {
                        w.put(b">");
                        st = DATA;
                        let n = &name[..name_len];
                        if !end_tag {
                            if named(RAW_NAMES, n) {
                                st = RAW;
                            } else if named(RCDATA_NAMES, n) {
                                st = RCDATA;
                            }
                            if st != DATA {
                                raw_len = n.len();
                                raw[..raw_len].copy_from_slice(n);
                            }
                            drop_lf = named(LF_NAMES, n);
                        }
                    }
                    _ => w.put(&[c]),
                }
                if c == b'=' {
                    after_eq = true;
                } else if !matches!(c, b' ' | b'\t' | b'\n' | b'\r' | 0x0C) {
                    after_eq = false;
                }
                i += 1;
            }
            COMMENT => {
                if html[i..].starts_with(b"-->") {
                    w.put(b"-->");
                    i += 3;
                    st = DATA;
                } else if html[i..].starts_with(b"--!>") {
                    w.put(b"--!>");
                    i += 4;
                    st = DATA;
                } else {
                    w.put(&[if c == b'\n' { b' ' } else { c }]);
                    i += 1;
                }
            }
            BOGUS => {
                w.put(&[if c == b'\n' { b' ' } else { c }]);
                if c == b'>' {
                    st = DATA;
                }
                i += 1;
            }
            _ => {
                // Raw text: as written, to its end tag.
                if c == b'<' && ends_raw(&html[i..], &raw[..raw_len]) {
                    st = TAG;
                    end_tag = true;
                    named_taken = false;
                    quote = 0;
                    after_eq = false;
                    w.put(b"</");
                    i += 2;
                    continue;
                }
                w.put(&[c]);
                i += 1;
            }
        }
    }
    while mk < marks.len() {
        marks[mk] = *w.at as u32;
        mk += 1;
    }
    w.ok
}

/// Whether `s` starts with the end tag of raw text element `name`.
fn ends_raw(s: &[u8], name: &[u8]) -> bool {
    let n = name.len();
    s.len() >= 2 + n
        && s[0] == b'<'
        && s[1] == b'/'
        && s[2..2 + n].eq_ignore_ascii_case(name)
        && matches!(
            s.get(2 + n),
            None | Some(b' ' | b'\t' | b'\n' | b'\r' | 0x0C | b'/' | b'>')
        )
}
