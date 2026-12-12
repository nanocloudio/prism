//! The HTML input stream (HTML §13.2.3), the compiler's part: the tree
//! builder's. A document's bytes are decoded to UTF-8 and preprocessed
//! before the compiler sees them, by the document front end
//! (`prism_svgdoc`, wired to the compiler's `front`), which hands it the
//! text and what it found (`html_input.rs`: the encoding, how it was
//! found, whether it is tentative). A `<meta>` the tree builder meets while
//! the encoding is tentative may change it or make it certain (§13.2.6.4.4),
//! and a document read in the encoding a `<meta>` past the prescan names
//! must hold that `<meta>` in its tree: those are here.

use super::encoding::{self as enc, *};
use super::html_input::{self as hi, BY_META};
use super::*;

/// `front_page::ENV_UNKNOWN` (this file is mounted where `front_page` is
/// not): a document whose sheets' encoding Prism does not know.
const ENV_UNKNOWN: u8 = 0xFF;

impl C {
    /// The document's encoding as the front end found it (`html_input.rs`).
    pub fn set_found(&mut self, f: hi::Found) {
        self.doc_enc = f.enc;
        self.enc_by = f.by;
        self.doc_ascii = f.ascii;
        self.enc_tentative = f.tentative;
        self.enc_late = f.late;
    }

    /// The document's encoding, once its tree is built: its sheets'.
    pub fn doc_encoding(&self) -> u8 {
        self.doc_enc
    }

    /// A `<meta>` element `e` the tree builder inserts while the encoding
    /// is tentative (HTML §13.2.6.4.4, "in head"): its `charset`, or the
    /// `charset=` of its `content` under `http-equiv=content-type`,
    /// changes the encoding (§13.2.3.4). The same encoding makes it
    /// certain; another is taken where the document reads the same in it
    /// (all ASCII, both encodings ASCII's supersets), and refused where it
    /// would be read again differently.
    pub(super) fn meta_encoding(&mut self, e: u16, pos: u32) {
        let new = if let Some(c) = self.attr(e, b"charset") {
            enc::label(self.bytes(c.val))
        } else {
            None
        };
        let new = new.or_else(|| {
            let h = self.attr(e, b"http-equiv")?;
            if !self.bytes(h.val).eq_ignore_ascii_case(b"content-type") {
                return None;
            }
            hi::meta_charset(self.bytes(self.attr(e, b"content")?.val))
        });
        let Some(new) = new else {
            return;
        };
        let new = match new {
            E_UTF_16BE | E_UTF_16LE => E_UTF_8,
            E_X_USER_DEFINED => E_WINDOWS_1252,
            n => n,
        };
        let old = self.doc_enc;
        self.enc_tentative = false;
        if matches!(old, E_UTF_16BE | E_UTF_16LE) || new == old {
            self.enc_late = false;
            return;
        }
        let ascii = |x: u8| !matches!(x, E_UTF_16BE | E_UTF_16LE | E_ISO_2022_JP | E_REPLACEMENT);
        if self.doc_ascii && ascii(old) && ascii(new) && !self.enc_late {
            self.doc_enc = new;
            self.enc_by = BY_META;
            return;
        }
        self.err(pos);
        self.dm(msg!(b"this `<meta>` declares "));
        self.dw(enc::name(new));
        self.dm(msg!(b", which the document was not read in ("));
        self.dw(enc::name(old));
        self.dm(msg!(
            b"; a declaration counts in its first 1,024 bytes): move it to the start of `<head>`\n"
        ));
    }

    /// After the tree is built: a document decoded by a `<meta>` past the
    /// prescan must have that `<meta>` in its tree.
    pub(super) fn encoding_settled(&mut self, file: Span) {
        if self.enc_late {
            self.enc_late = false;
            self.err(file.s);
            self.dm(msg!(b"the document was read in "));
            self.dw(enc::name(self.doc_enc));
            self.dm(msg!(b" by a `<meta>` past its first 1,024 bytes that is not an element: declare the encoding at the start of `<head>`\n"));
        }
    }

    /// The input stream's preprocessing (§13.2.3.5) of `file` (the file
    /// read last), in place: CR LF and CR become LF. Its new span.
    pub fn preprocess(&mut self, file: Span) -> Span {
        let a = file.s as usize;
        let n = hi::preprocess(&mut self.mem[a..a + file.n as usize]);
        self.resize_last(file, n)
    }

    /// The stylesheet link `i` loaded as the file read last, decoded to
    /// UTF-8 in place (CSS Syntax 3 §3.2, as the reference browser reads it): by its
    /// byte order mark, else its `@charset "label";` (exactly its first
    /// bytes), else the link's `charset`, else `env`, the document's
    /// encoding (`ENV_UNKNOWN`: an ASCII sheet only). UTF-16 labels are
    /// UTF-8. False, with a located error, where it is refused.
    pub fn decode_sheet(&mut self, i: usize, env: u8) -> bool {
        let file = self.last_file();
        let (a, n) = (file.s as usize, file.n as usize);
        let s = fixed::at(&self.mem, a..a + n);
        let named = |l: &[u8]| match enc::label(l) {
            Some(E_UTF_16BE | E_UTF_16LE) => Some(E_UTF_8),
            e => e,
        };
        let rule = || {
            let head = &s[..n.min(1024)];
            if !head.starts_with(b"@charset \"") {
                return None;
            }
            let r = fixed::at(head, 10..);
            let q = r.iter().position(|&c| c == b'"')?;
            if q + 1 < r.len() && r[q + 1] == b';' {
                named(fixed::at(r, ..q))
            } else {
                None
            }
        };
        let (e, bom) = if s.starts_with(b"\xEF\xBB\xBF") {
            (E_UTF_8, 3)
        } else if s.starts_with(b"\xFE\xFF") {
            (E_UTF_16BE, 2)
        } else if s.starts_with(b"\xFF\xFE") {
            (E_UTF_16LE, 2)
        } else if let Some(e) = rule().or_else(|| named(self.bytes(self.link_cs[i]))) {
            (e, 0)
        } else {
            (env, 0)
        };
        if e == ENV_UNKNOWN {
            if let Some(k) = s.iter().position(|&c| c >= 0x80) {
                self.error((a + k) as u32, msg!(b"a stylesheet that is not ASCII names no encoding (a byte order mark or `@charset`), and its document's (UTF-16) is not one Prism reads sheets in: declare it"));
                return false;
            }
            return true;
        }
        match hi::decode_to(&mut self.mem[a..], bom, n, e) {
            Ok(len) => {
                self.resize_last(file, len);
                true
            }
            Err(r) => {
                self.bounded |= r.bounded();
                self.err((a + r.at()) as u32);
                r.message(|m| self.dm(m));
                false
            }
        }
    }

    /// The file read last, now `n` bytes.
    pub(super) fn resize_last(&mut self, file: Span, n: usize) -> Span {
        if self.nfiles == 0 || self.files[self.nfiles - 1].start != file.s {
            return file;
        }
        let end = file.s as usize + n;
        self.ml = end;
        self.files[self.nfiles - 1].end = end as u32;
        Span {
            s: file.s,
            n: n as u32,
        }
    }
}
