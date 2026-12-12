//! Parser probes for the parser conformance lanes: what Prism's own
//! HTML tokenizer and CSS parser read, written out so a suite's expected
//! output can be compared with it, without rendering. Only the fixture
//! `prism_parsing` calls them; nothing here changes what a compile does.
//!
//! Each probe runs on a source file begun with `begin_file` and
//! `push_src`, and writes items to `out`, each a letter, a length in
//! decimal, `:` and that many bytes, so any byte may stand in a field:
//!
//! ```text
//! html_tokens: S<n>:name  a start tag, then A<n>:name V<n>:value per
//!                         attribute and `/` when it is self-closing
//!              E<n>:name  an end tag
//!              C<n>:text  character data, references decoded
//! css_sheet:   R0:        a rule, then its `:nth-*()` arguments as
//!                         N<n>:a,b and its declarations
//!              D<n>:name V<n>:value  a declaration, then K<n>:r,g,b,a
//!                         when it is `color` and the colour parses
//! css_decls:   D, V and K as above, for a declaration list
//! html_document: N<n>:name  the encoding the document was read in, and
//!              B<n>:how  how it was found (`bom`, `meta`, `content`)
//! ```
//!
//! Comments and doctypes are not tokens Prism keeps (its tree has
//! neither), so `html_tokens` writes none.

use super::*;

/// The tokenizer state a case starts in (html5lib-tests `initialStates`).
pub const ST_DATA: u8 = 0;
pub const ST_RCDATA: u8 = 1;
pub const ST_RAWTEXT: u8 = 2;
pub const ST_PLAINTEXT: u8 = 3;

impl Dump<'_> {
    fn item(&mut self, k: u8, b: &[u8]) {
        self.put(&[k]);
        self.num(b.len() as i64);
        self.put(b":");
        self.put(b);
    }

    fn num(&mut self, v: i64) {
        if v < 0 {
            self.put(b"-");
        }
        let mut d = [0u8; 20];
        let mut i = d.len();
        let mut v = v.unsigned_abs();
        loop {
            i -= 1;
            d[i] = b'0' + (v % 10) as u8;
            v /= 10;
            if v == 0 {
                break;
            }
        }
        self.put(fixed::at(&d, i..));
    }

    /// An item of numbers, comma-separated.
    fn nums(&mut self, k: u8, v: &[i64]) {
        let mut b = [0u8; 64];
        let mut w = Dump {
            out: &mut b,
            n: 0,
            full: false,
        };
        for (j, &x) in v.iter().enumerate() {
            if j > 0 {
                w.put(b",");
            }
            w.num(x);
        }
        let n = w.n;
        self.item(k, fixed::at(&b, ..n));
    }
}

impl C {
    /// The tokens of `file` as Prism's HTML front end reads them
    /// (`parse_html`'s scan: `markup`, `tag_token`, `decode`), from
    /// `state`; `last` is the start tag that opened RCDATA or RAWTEXT,
    /// which the content runs to the end tag of (`raw_end`). The tree
    /// builder's own switches (raw text after `<style>`) are not the
    /// tokenizer's, and are not made. `None` when `out` is too small.
    pub fn html_tokens(
        &mut self,
        file: Span,
        state: u8,
        last: &[u8],
        out: &mut [u8],
    ) -> Option<usize> {
        self.resolve_refs(file);
        let mut w = Dump {
            out,
            n: 0,
            full: false,
        };
        let mut i = file.s as usize;
        let end = (file.s + file.n) as usize;
        if state != ST_DATA {
            let (k, close) = if state == ST_PLAINTEXT {
                (end, end)
            } else {
                raw_end(fixed::at(&self.mem, ..end), i, last)
            };
            if k > i {
                let t = Span {
                    s: i as u32,
                    n: (k - i) as u32,
                };
                let t = if state == ST_RCDATA {
                    self.decode(t, D_RCDATA)
                } else {
                    self.nul_free(t)
                };
                w.item(b'C', self.bytes(t));
            }
            // The end tag is a token once its `>` is read; the file
            // ending inside it drops it.
            if k < end && self.mem[close - 1] == b'>' {
                w.item(b'E', last);
            }
            i = close;
        }
        let mut text_start = i;
        while i < end {
            if self.mem[i] != b'<' {
                i += 1;
                continue;
            }
            let (kind, next) = markup(fixed::at(&self.mem, i..end));
            let next = i + next;
            if kind == TK_TEXT {
                i = next;
                continue;
            }
            self.text_item(text_start, i, &mut w);
            if kind == TK_DOCTYPE || kind == TK_SKIP {
                i = next;
            } else {
                let closing = kind == TK_END;
                let Some((tag, j)) = self.tag_token(i, end, closing) else {
                    text_start = end;
                    break;
                };
                i = j;
                w.item(if closing { b'E' } else { b'S' }, self.bytes(tag.name));
                for k in tag.attrs as usize..tag.attrs as usize + tag.nattr as usize {
                    w.item(b'A', self.bytes(self.attrs[k].name));
                    w.item(b'V', self.bytes(self.attrs[k].val));
                }
                if tag.self_closing && !closing {
                    w.put(b"/");
                }
                self.nattr = tag.attrs as usize;
            }
            text_start = i;
        }
        self.text_item(text_start, end, &mut w);
        (!w.full).then_some(w.n)
    }

    /// `file` as a document: its encoding found and decoded, preprocessed
    /// (`html_input.rs`, as the front end reads it), then through
    /// `parse_html` unless refused; writes `N<n>:name`, the encoding's name
    /// as the tree builder left it, and `B<n>:how` (`bom`, `meta`,
    /// `content`).
    pub fn html_document(&mut self, file: Span, out: &mut [u8]) -> Option<usize> {
        let a = file.s as usize;
        let (found, read) = html_input::read(&mut self.mem[a..], file.n as usize);
        self.set_found(found);
        match read {
            Ok(n) => {
                let file = self.resize_last(file, n);
                self.resolve_refs(file);
                self.parse_html(file);
            }
            Err(r) => {
                self.bounded |= r.bounded();
                self.err((a + r.at()) as u32);
                r.message(|b| self.dm(b));
            }
        }
        // As the tree left it: a `<meta>` may have changed it.
        let (e, by) = (self.doc_enc, self.enc_by);
        let mut w = Dump {
            out,
            n: 0,
            full: false,
        };
        w.item(b'N', super::encoding::name(e));
        // One item a branch: a `match` giving byte strings would be a table
        // of pointers, which a position-independent module cannot hold.
        if by == html_input::BY_BOM {
            w.item(b'B', b"bom");
        } else if by == html_input::BY_META {
            w.item(b'B', b"meta");
        } else {
            w.item(b'B', b"content");
        }
        (!w.full).then_some(w.n)
    }

    /// The named character references `file` could hold, resolved from the
    /// standard's table as the front end resolves a document's
    /// (`entities.rs`).
    pub fn resolve_refs(&mut self, file: Span) {
        let (a, b) = (file.s as usize, (file.s + file.n) as usize);
        entities::collect(fixed::at(&self.mem, a..b), &mut self.refs);
    }

    fn text_item(&mut self, a: usize, b: usize, w: &mut Dump) {
        if a < b {
            let t = self.decode(
                Span {
                    s: a as u32,
                    n: (b - a) as u32,
                },
                D_DATA,
            );
            w.item(b'C', self.bytes(t));
        }
    }

    /// `file` as a stylesheet (`parse_sheets`: comments blanked, then
    /// `parse_block`): the rules and declarations Prism records.
    pub fn css_sheet(&mut self, file: Span, out: &mut [u8]) -> Option<usize> {
        self.add_sheet(file);
        self.parse_sheets();
        let mut w = Dump {
            out,
            n: 0,
            full: false,
        };
        for r in 0..self.nrules {
            let rule = self.rules[r];
            w.item(b'R', b"");
            for s in rule.sel as usize..(rule.sel + rule.nsel) as usize {
                let sel = self.sels[s];
                for c in sel.comp as usize..(sel.comp + sel.ncomp) as usize {
                    let comp = self.comps[c];
                    for k in comp.simple as usize..(comp.simple + comp.nsimple) as usize {
                        let sm = self.simples[k];
                        if sm.kind == S_NTH {
                            w.nums(b'N', &[sm.a as i64, sm.b as i64]);
                        }
                    }
                }
            }
            self.decl_items(
                rule.decl as usize,
                (rule.decl + rule.ndecl) as usize,
                &mut w,
            );
        }
        (!w.full).then_some(w.n)
    }

    /// `file` as a declaration list (`declarations`, after the comments
    /// are blanked as a stylesheet's are).
    pub fn css_decls(&mut self, file: Span, out: &mut [u8]) -> Option<usize> {
        self.blank_comments(file.s as usize, (file.s + file.n) as usize);
        let first = self.ndecl;
        self.raw_values = true;
        self.declarations(file, None);
        self.raw_values = false;
        let mut w = Dump {
            out,
            n: 0,
            full: false,
        };
        self.decl_items(first, self.ndecl, &mut w);
        (!w.full).then_some(w.n)
    }

    fn decl_items(&self, a: usize, b: usize, w: &mut Dump) {
        for d in fixed::at(&self.decls, a..b) {
            w.item(b'D', self.bytes(d.prop));
            w.item(b'V', self.bytes(d.val));
            if self.bytes(d.prop) == b"color" {
                if let Some(c) = color(self.bytes(d.val)) {
                    w.nums(b'K', &[c[0] as i64, c[1] as i64, c[2] as i64, c[3] as i64]);
                }
            }
        }
    }
}
