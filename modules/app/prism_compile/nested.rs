//! Nested documents: an
//! `<iframe>`'s document, its `srcdoc` or a file beside the document its
//! `src` names, compiled into the same image.
//!
//! The nested document is parsed into the element arrays as a document
//! of its own (`El::doc`): its root `html` is the iframe's one box child,
//! with no parent in the document tree, so selectors and inheritance stop
//! at it, and its stylesheets (`Rule::doc`) style its elements alone. The
//! iframe is a replaced box, 300 x 150 unless sized, with the reference browser's
//! `border: 2px inset` (the user agent sheet), and a scroll container:
//! its scrollport is the nested document's viewport, whose initial
//! containing block is the iframe's content box. The root is a block
//! formatting context (`display: flow-root`), as a viewport's root is,
//! and the canvas's background (the root's, else `body`'s; CSS
//! Backgrounds 3 §2.11.2) is the iframe's, the element it came from
//! painting none. So the session lays out and scrolls an iframe's
//! document as any scroll container, with no code of its own, and every
//! consumer draws it.
//!
//! What would read the iframe's viewport rather than the image's is
//! refused where it stands until the session keeps a viewport per
//! document: media queries and viewport units inside it, `position:
//! fixed`, an absolutely positioned box placed against its initial
//! containing block, `overflow` on its root or `body` (which go to its
//! viewport), an iframe inside it. So are an `auto` or percentage height
//! and an `auto` width on an iframe (a replaced box's 300 x 150, not
//! the content's), and a background on an iframe whose document paints
//! its canvas.
//!
//! Capability `nested` (`profile::CAP_NESTED`): the panel profile
//! lacks it.

use super::*;

/// Nested documents one image holds.
pub const MAX_DOCS: usize = 8;

/// A nested document.
#[derive(Clone, Copy)]
pub struct Nested {
    /// The `<iframe>` showing it, and its `html` and `body` once parsed
    /// (NO until then, or when it has none).
    frame: u16,
    html: u16,
    body: u16,
    /// Its root's font size, fx: what `rem` is inside it (0 until
    /// computed: the initial 16px).
    root_fx: i32,
    /// A file beside the document (its `src`), else the `srcdoc`; and
    /// whether the file has been read (or refused).
    path: Span,
    file: bool,
    read: bool,
    /// Its `src` is a `data:` URL, decoded as a file of its own
    /// (`parse_frames`).
    data: bool,
}

impl C {
    /// An `<iframe>` element `e`, as the tree builder inserts it: the
    /// document it shows is noted, to be parsed when the document's own
    /// is (`parse_frames`) or its file is read (`frame_loaded`).
    pub(super) fn frame_seen(&mut self, e: u16) {
        let pos = self.els[e as usize].pos;
        // Admitted by the profile when the image is compiled
        // (`frame_checks`): the `profile` param is read after the parse.
        self.needs |= profile::CAP_NESTED;
        if self.cur_doc != 0 {
            self.error(
                pos,
                msg!(b"an iframe inside an iframe's document is not admitted yet"),
            );
            return;
        }
        if self.ndocs >= MAX_DOCS {
            self.bounded = true;
            self.error(pos, msg!(b"more iframes than an image holds (8)"));
            return;
        }
        let mut d = Nested {
            frame: e,
            html: NO,
            body: NO,
            root_fx: 0,
            path: Span::default(),
            file: false,
            read: true,
            data: false,
        };
        // `srcdoc` wins over `src` (HTML §4.8.5, "process the iframe
        // attributes").
        if self.attr(e, b"srcdoc").is_none() {
            let Some(a) = self.attr(e, b"src") else {
                // No document: about:blank, a transparent viewport.
                return;
            };
            let v = trim(self.bytes(a.val));
            if v.is_empty() || v.eq_ignore_ascii_case(b"about:blank") {
                return;
            }
            d.path = a.val;
            if v.get(..5).is_some_and(|h| h.eq_ignore_ascii_case(b"data:")) {
                d.data = true;
            } else if self.beside_doc(a) {
                d.file = true;
                d.read = false;
            } else {
                return;
            }
        }
        self.docs[self.ndocs] = d;
        self.ndocs += 1;
    }

    /// Whether URL attribute `a` names a file beside the document (a name
    /// in its directory, without a query or fragment); refused otherwise.
    /// In the same directory, the nested document's own URLs (stylesheets,
    /// pictures, fonts) resolve as the document's do.
    fn beside_doc(&mut self, a: Attr) -> bool {
        let v = trim(self.bytes(a.val));
        // An http(s) URL, fetched through the loader, less a
        // fragment (which would scroll the nested document to it).
        #[allow(
            clippy::manual_contains,
            reason = "slice::contains links memchr; a remote nested document's fragment"
        )]
        let fragment = v.iter().any(|&c| c == b'#');
        if web(v) && !fragment {
            return true;
        }
        let odd = v
            .iter()
            .any(|&c| matches!(c, b'?' | b'#' | b'\\' | b'/' | b':'));
        if matches!(v, [] | [b'.'] | [b'.', b'.']) || odd {
            self.error_span(
                a.pos,
                msg!(b"a nested document is a file in the document's directory (its name, without a query or fragment); another URL is the user agent's to load: "),
                a.val,
                b"",
            );
            return false;
        }
        true
    }

    /// An `<object>` or `<embed>` element `e`, as the tree builder inserts
    /// it: by its `type`, else its URL's extension (the reference browser has no plugins,
    /// so these are what it shows), a picture as `<img src>` is (an SVG,
    /// or a raster image through the decoder the graph wires), an HTML
    /// file as a nested document in a 300 x 150 box with no border, else,
    /// for an `<object>`, its fallback content, and for an `<embed>` an
    /// empty inline box. Media and PDF are refused: they wait on Fluxor's
    /// media control (F-3) and a handler's run-time answer.
    pub(super) fn embed_seen(&mut self, e: u16) {
        let pos = self.els[e as usize].pos;
        self.needs |= profile::CAP_EMBED;
        let object = self.tag_is(e, b"object");
        let url = if object {
            self.attr(e, b"data")
        } else {
            self.attr(e, b"src")
        };
        let mut ty = [0u8; 32];
        let tn = match self.attr(e, b"type") {
            Some(t) => {
                let v = trim(self.bytes(t.val));
                let v = &v[..v.iter().position(|&c| c == b';').unwrap_or(v.len())];
                let v = trim(v);
                let n = v.len().min(ty.len());
                for (d, c) in ty.iter_mut().zip(v) {
                    *d = c.to_ascii_lowercase();
                }
                n
            }
            None => 0,
        };
        // A `data:` URL's type where no `type` gives one (Fetch §4.5).
        let data = url.map_or(&b""[..], |a| trim(self.bytes(a.val)));
        let tn = if tn == 0 && data.len() > 5 && data[..5].eq_ignore_ascii_case(b"data:") {
            let m = fixed::at(data, 5..);
            let end = m.iter().position(|&c| c == b',' || c == b';');
            let m = &m[..end.unwrap_or(m.len())];
            for (d, c) in ty.iter_mut().zip(m) {
                *d = c.to_ascii_lowercase();
            }
            m.len().min(ty.len())
        } else {
            tn
        };
        let ty = fixed::at(&ty, ..tn);
        // No data: an `<object>`'s fallback; an `<embed>` is an empty
        // inline box, as the reference browser lays it out (no line of its own).
        let Some(a) = url else {
            return;
        };
        let path = trim(self.bytes(a.val));
        let file = &path[..path
            .iter()
            .position(|&c| matches!(c, b'?' | b'#'))
            .unwrap_or(path.len())];
        let ext = |x: &[u8]| {
            file.len() > x.len()
                && (*fixed::at(file, file.len() - x.len()..)).eq_ignore_ascii_case(x)
        };
        let picture = if tn > 0 {
            matches!(
                as_word(ty),
                "image/svg+xml" | "image/png" | "image/jpeg" | "image/gif" | "image/webp"
            )
        } else {
            ext(b".svg")
                || ext(b".png")
                || ext(b".jpg")
                || ext(b".jpeg")
                || ext(b".gif")
                || ext(b".webp")
        };
        let html = if tn > 0 {
            ty == b"text/html"
        } else {
            ext(b".html") || ext(b".htm")
        };
        let media = ty.starts_with(b"audio/")
            || ty.starts_with(b"video/")
            || ty == b"application/pdf"
            || ext(b".pdf")
            || ext(b".mp4")
            || ext(b".webm")
            || ext(b".ogg")
            || ext(b".mp3")
            || ext(b".wav");
        if picture {
            self.add_pic(e, Span::default(), a.val, true, a.pos);
            return;
        }
        if html {
            if self.cur_doc != 0 {
                self.error(
                    pos,
                    msg!(b"a nested document inside an iframe's document is not admitted yet"),
                );
                return;
            }
            if self.ndocs >= MAX_DOCS {
                self.bounded = true;
                self.error(pos, msg!(b"more nested documents than an image holds (8)"));
                return;
            }
            if !self.beside_doc(a) {
                return;
            }
            self.needs |= profile::CAP_NESTED;
            self.docs[self.ndocs] = Nested {
                frame: e,
                html: NO,
                body: NO,
                root_fx: 0,
                path: a.val,
                file: true,
                read: false,
                data: false,
            };
            self.ndocs += 1;
            return;
        }
        if media {
            self.error_span(
                a.pos,
                msg!(b"what this shows is a handler's (media and PDF wait on Fluxor's media control, F-3): not admitted yet: "),
                a.val,
                b"",
            );
        }
        // The reference browser has no handler for it: the `<object>`'s fallback, or an
        // empty inline `<embed>` (no line of its own, the reference browser).
    }

    /// Whether `e` is an `<object>` or `<embed>` showing a picture.
    pub(super) fn embeds_picture(&self, e: u16) -> bool {
        self.els[e as usize].pic != NO
            && matches!(
                as_word(self.bytes(self.els[e as usize].tag)),
                "object" | "embed"
            )
    }

    /// Whether `e` is an `<object>` or `<embed>` showing what it names (a
    /// picture or a document), not its fallback.
    fn embeds(&self, e: u16) -> bool {
        self.embeds_picture(e)
            || (matches!(
                as_word(self.bytes(self.els[e as usize].tag)),
                "object" | "embed"
            ) && (0..self.ndocs).any(|k| self.docs[k].frame == e))
    }

    /// Parse each `srcdoc` noted, once the document's own HTML is parsed:
    /// in place where its value reads as written (its diagnostics then
    /// point into the document), else decoded, as a file of its own named
    /// after the attribute.
    pub(super) fn parse_frames(&mut self) {
        for k in 0..self.ndocs {
            let d = self.docs[k];
            if d.data {
                self.data_doc(k);
                continue;
            }
            if d.file {
                continue;
            }
            let Some(a) = self.attr(d.frame, b"srcdoc") else {
                continue;
            };
            let file = match self.raw_value(a) {
                Some(raw) => raw,
                None => match self.srcdoc_file(a) {
                    Some(f) => f,
                    None => {
                        self.bounded = true;
                        self.error(
                            a.pos,
                            msg!(b"the iframe's `srcdoc` does not fit the compiler's memory"),
                        );
                        continue;
                    }
                },
            };
            self.parse_child(k, file);
        }
    }

    /// Nested document `k`'s `data:` URL (Fetch §4.5) decoded as a file
    /// of its own (`DATA_DOC`), read as one fetched (`frame_loaded`) with
    /// its type's `charset`. Refused: a type other than `text/html`, a
    /// fragment, a tab or newline the URL parser would drop.
    fn data_doc(&mut self, k: usize) {
        let path = self.docs[k].path;
        let pos = self.frame_pos(k);
        let raw = self.bytes(path);
        let url = trim(raw);
        let u0 = path.s as usize + (url.as_ptr() as usize - raw.as_ptr() as usize);
        let u1 = u0 + url.len();
        let odd = url
            .iter()
            .any(|&c| matches!(c, b'#' | b'\t' | b'\n' | b'\r'));
        let mut ty = [0u8; 64];
        let mut o = resource::Out::new(&mut ty);
        let parsed = resource::DataUrl::parse(url).filter(|_| !odd);
        if let Some(d) = parsed {
            d.supplied(url, &mut o);
        }
        let n = o.len;
        let Some(d) = parsed else {
            self.error_span(pos, msg!(b"a `data:` URL document has no fragment, tab or newline, and its base64 decodes: "), path, b"");
            return;
        };
        let t = fixed::at(&ty, ..n);
        if t.split(|&c| c == b';').next().unwrap_or(t) != b"text/html" {
            self.error_span(pos, msg!(b"a `data:` URL document is `text/html` (the browser makes another type a document of its own): "), path, b"");
            return;
        }
        let mut cs = [0u8; 24];
        let csn = t
            .split(|&c| c == b';')
            .find_map(|p| p.strip_prefix(b"charset="))
            .map_or(0, |v| {
                let m = v.len().min(cs.len());
                fixed::put(&mut cs, 0, fixed::at(v, ..m));
                m
            });
        if !self.begin_file(DATA_DOC) || self.room() < d.len {
            self.bounded = true;
            self.error(
                pos,
                msg!(b"the document does not fit the compiler's memory"),
            );
            return;
        }
        let ml = self.ml;
        let Some((head, room)) = self.mem.split_at_mut_checked(ml) else {
            return;
        };
        let mut r = d.reader();
        self.ml += r.read(fixed::at(head, u0..u1), room);
        let last = self.nfiles - 1;
        self.files[last].end = self.ml as u32;
        self.frame_loaded(k, Some(fixed::at(&cs, ..csn)));
    }

    /// `srcdoc` attribute `a`'s decoded value as a file of its own, named
    /// `<document>:<line>:<col> srcdoc`.
    fn srcdoc_file(&mut self, a: Attr) -> Option<Span> {
        let mut name = [0u8; 96];
        let mut n = 0;
        let mut fi = NO as usize;
        for i in 0..self.nfiles {
            if a.pos >= self.files[i].start && a.pos <= self.files[i].end {
                fi = i;
            }
        }
        if fi != NO as usize {
            let f = self.files[fi];
            let nm = self.bytes(f.name);
            let nm = fixed::at(nm, nm.len().saturating_sub(60)..);
            fixed::put(&mut name, 0, nm);
            n = nm.len();
            let (mut line, mut col) = (1u32, 1u32);
            for i in f.start..a.pos {
                if self.mem[i as usize] == b'\n' {
                    line += 1;
                    col = 1;
                } else {
                    col += 1;
                }
            }
            for v in [line, col] {
                (*fixed::at_mut(&mut name[..], n)) = b':';
                n += 1;
                let mut digits = [0u8; 10];
                let mut k = 0;
                let mut v = v;
                loop {
                    (*fixed::at_mut(&mut digits[..], k)) =
                        b'0' + v.checked_rem(10).unwrap_or(0) as u8;
                    k += 1;
                    v = v.checked_div(10).unwrap_or(0);
                    if v == 0 {
                        break;
                    }
                }
                while k > 0 {
                    k -= 1;
                    (*fixed::at_mut(&mut name[..], n)) = digits[k];
                    n += 1;
                }
            }
        }
        let tail = b" srcdoc";
        fixed::put(&mut name, n, tail);
        n += tail.len();
        let (s, len) = (a.val.s as usize, a.val.n as usize);
        if !self.begin_file(fixed::at(&name, ..n)) || self.room() < len {
            return None;
        }
        // Byte by byte: `copy_within` panics with a message held by
        // pointer, which a module cannot link.
        for i in s..s + len {
            self.mem[self.ml] = self.mem[i];
            self.ml += 1;
        }
        let f = self.nfiles - 1;
        self.files[f].end = self.ml as u32;
        Some(self.last_file())
    }

    /// Parse `file` as nested document `k`, and hang its root under its
    /// iframe. A `srcdoc` document is never in quirks mode (HTML
    /// §13.2.6.4.1); a file without `<!DOCTYPE html>` is, and is refused
    /// as the document would be.
    fn parse_child(&mut self, k: usize, file: Span) {
        let (quirks, doc_pos, tentative) = (self.quirks, self.doc_pos, self.enc_tentative);
        self.enc_tentative = false;
        self.cur_doc = k as u8 + 1;
        let first = self.nel;
        self.parse_html(file);
        let child_quirks = self.quirks;
        (self.quirks, self.doc_pos, self.enc_tentative) = (quirks, doc_pos, tentative);
        self.cur_doc = 0;
        if (self.docs[k].file || self.docs[k].data) && child_quirks {
            self.error(
                file.s,
                msg!(b"a nested document in quirks mode is not rendered by Prism yet"),
            );
        }
        let (mut html, mut body) = (NO, NO);
        for e in first..self.nel {
            let el = self.els[e];
            if html == NO && el.parent == NO && self.tag_is(e as u16, b"html") {
                html = e as u16;
            } else if body == NO
                && html != NO
                && el.parent == html
                && self.tag_is(e as u16, b"body")
            {
                body = e as u16;
            }
        }
        if html == NO {
            return;
        }
        // The root is the iframe's one box; in the document tree it has
        // no parent.
        let f = self.docs[k].frame;
        self.els[html as usize].parent = f;
        let fe = self.els[f as usize];
        if fe.first == NO {
            self.els[f as usize].first = html;
        } else {
            self.els[fe.last as usize].next = html;
        }
        self.els[f as usize].last = html;
        self.els[f as usize].elems += 1;
        self.docs[k].html = html;
        self.docs[k].body = body;
    }

    /// The next `<iframe src>` whose file is to be read, if any.
    pub fn frame_to_read(&self) -> Option<usize> {
        (0..self.ndocs).find(|&k| !self.docs[k].read)
    }

    /// Nested document `k`'s file, relative to the document.
    pub fn frame_path(&self, k: usize) -> &[u8] {
        self.bytes(self.docs[k].path)
    }

    /// Whether nested document `k` is an `<object>`'s or `<embed>`'s
    /// (Fetch's destination `object`), not an `<iframe>`'s.
    pub fn frame_object(&self, k: usize) -> bool {
        !self.tag_is(self.docs[k].frame, b"iframe")
    }

    /// Where a reference stands in the sources (`url_base`, `doc_base`):
    /// link `i`'s element (a decoded attribute value is in no file).
    pub fn link_at(&self, i: usize) -> u32 {
        self.link_pos[i]
    }

    /// Picture `k`'s element, or a stylesheet's `url()`.
    pub fn pic_at(&self, k: usize) -> u32 {
        let p = self.pics[k];
        if p.css {
            p.path.s
        } else {
            self.els[p.el as usize].pos
        }
    }

    /// The CORS settings (`crossorigin`) of the element at `at`
    /// (`link_at`, `pic_at`), as `fetch::Reader::cors` takes them: 0 none,
    /// 2 `use-credentials`, 1 any other value (`anonymous`).
    pub fn cors_at(&self, at: u32) -> u8 {
        let Some(e) = (0..self.nel).find(|&e| self.els[e].pos == at) else {
            return 0;
        };
        self.attr(e as u16, b"crossorigin").map_or(0, |a| {
            1 + self.bytes(a.val).eq_ignore_ascii_case(b"use-credentials") as u8
        })
    }

    /// Nested document `k`'s URL attribute.
    pub fn frame_at(&self, k: usize) -> u32 {
        self.frame_pos(k)
    }

    /// Background image `k`'s declaration or attribute.
    pub fn bg_at(&self, k: usize) -> u32 {
        self.bgs[k].pos
    }

    /// The file source offset `at` is in: its name.
    fn file_at(&self, at: u32) -> &[u8] {
        self.files[..self.nfiles]
            .iter()
            .rev()
            .find(|f| at >= f.start && at <= f.end)
            .map_or(&[][..], |f| self.bytes(f.name))
    }

    /// The http(s) URL a relative reference at `at` resolves against: the
    /// file it is in when that was fetched over http(s) (a stylesheet, a
    /// nested document; CSS and HTML resolve against them); empty
    /// otherwise (beside the document, as before).
    ///
    /// A reference in no file (an attribute value decoded on its own)
    /// cannot say which document it is in: while any nested document is
    /// fetched over http(s) it gets `:`, which resolves nothing (refused).
    pub fn url_base(&self, at: u32) -> &[u8] {
        let name = self.file_at(at);
        if name.is_empty()
            && (0..self.ndocs).any(|k| self.docs[k].file && web(self.bytes(self.docs[k].path)))
        {
            return b":";
        }
        if web(name) {
            name
        } else if name.starts_with(DATA_DOC) {
            // A `data:` URL resolves no relative reference.
            b":"
        } else {
            &[]
        }
    }

    /// The URL of the document a reference at `at` is fetched for, when it
    /// is a nested document fetched over http(s) (its stylesheets' own
    /// references included): the `base` the loader judges mixed content
    /// and CORS by. Empty: the compiled document.
    pub fn doc_base(&self, at: u32) -> &[u8] {
        let d = match (0..self.nsheets).find(|&k| {
            let s = self.sheets[k];
            at >= s.s && at <= s.s + s.n
        }) {
            Some(k) => self.sheet_doc[k] as usize,
            None => {
                let f = self.file_at(at);
                (0..self.ndocs)
                    .find(|&k| {
                        let h = self.docs[k].html;
                        h != NO && self.file_at(self.els[h as usize].pos).as_ptr() == f.as_ptr()
                    })
                    .map_or(0, |k| k + 1)
            }
        };
        let Some(h) = d
            .checked_sub(1)
            .map(|k| self.docs[k].html)
            .filter(|&h| h != NO)
        else {
            return &[];
        };
        self.url_base(self.els[h as usize].pos)
    }

    /// Where nested document `k`'s URL attribute is (`src`, an
    /// `<object>`'s `data`).
    fn frame_pos(&self, k: usize) -> u32 {
        let e = self.docs[k].frame;
        self.attr(e, b"src")
            .or_else(|| self.attr(e, b"data"))
            .map_or(0, |a| a.pos)
    }

    /// Nested document `k`'s file could not be read.
    pub fn frame_error(&mut self, k: usize, msg: &[u8]) {
        self.docs[k].read = true;
        let pos = self.frame_pos(k);
        self.error_span(pos, msg, self.docs[k].path, b"");
    }

    /// Nested document `k`'s file is the last file read: preprocessed as
    /// HTML's input stream is (a UTF-8 byte order mark dropped, CR LF and
    /// CR as LF), read as UTF-8 (the document's own encoding, which a
    /// same-origin iframe without a declaration inherits, when that is
    /// UTF-8), and parsed.
    ///
    /// One fetched over http(s) (`net`: its `content-type`'s `charset`,
    /// empty for none) is never another document's encoding: it is read
    /// as UTF-8 when it says so (or has the byte order mark), and is ASCII
    /// otherwise, which every encoding it could name or the reference browser could
    /// guess reads alike.
    pub fn frame_loaded(&mut self, k: usize, net: Option<&[u8]>) {
        self.docs[k].read = true;
        let f = self.last_file();
        let (mut s, end) = (f.s as usize, (f.s + f.n) as usize);
        if self.mem[s..end].starts_with(b"\xEF\xBB\xBF") {
            s += 3;
        }
        let mut w = s;
        let mut i = s;
        while i < end {
            let c = self.mem[i];
            i += 1;
            if c == b'\r' {
                if i < end && self.mem[i] == b'\n' {
                    i += 1;
                }
                self.mem[w] = b'\n';
            } else {
                self.mem[w] = c;
            }
            w += 1;
        }
        self.ml = w;
        let last = self.nfiles - 1;
        self.files[last].start = s as u32;
        self.files[last].end = w as u32;
        let text = fixed::at(&self.mem, s..w);
        let ascii = text.is_ascii();
        let bom = s > f.s as usize;
        let (utf8_doc, odd) = match net {
            None => (
                encoding::label(b"utf-8").is_some_and(|u| u == self.doc_enc),
                false,
            ),
            // A label naming UTF-16 or another encoding that is not ASCII's
            // reads even ASCII otherwise.
            Some(cs) => match encoding::label(cs) {
                _ if bom => (true, false),
                Some(encoding::E_UTF_8) => (true, false),
                Some(e) => (false, !encoding::single(e)),
                None => (false, false),
            },
        };
        if !utf8_valid(text) || (!ascii && !utf8_doc) || odd {
            let pos = self.frame_pos(k);
            let why: &[u8] = if self.docs[k].data {
                msg!(b"a `data:` URL document is read as UTF-8 when its type says `charset=utf-8`, and is ASCII otherwise; the browser would read it as windows-1252: ")
            } else if net.is_some() {
                msg!(b"a nested document fetched over http(s) is read as UTF-8 when its `content-type` says `charset=utf-8` (or it has the byte order mark), and is ASCII otherwise; the browser would guess its encoding: ")
            } else {
                msg!(b"an iframe's file is read as UTF-8, in a document that is UTF-8 itself, until a nested document has an encoding of its own: ")
            };
            self.error_span(pos, why, self.docs[k].path, b"");
            return;
        }
        let file = Span {
            s: s as u32,
            n: (w - s) as u32,
        };
        self.parse_child(k, file);
    }

    /// The nested document `e` is in, if any.
    fn nested_of(&self, e: u16) -> Option<Nested> {
        match self.els.get(e as usize) {
            Some(el) if el.doc != 0 => self.docs.get(el.doc as usize - 1).copied(),
            _ => None,
        }
    }

    /// Whether `e` is a nested document's root (what `:root` matches
    /// there).
    pub(super) fn nested_root(&self, e: u16) -> bool {
        self.nested_of(e).is_some_and(|d| d.html == e)
    }

    /// Whether `e` is in a nested document outside its `body` (its `head`
    /// and what that holds): no box, as the document's own are not.
    pub(super) fn outside_nested_body(&self, e: u16) -> bool {
        // An `<object>`'s fallback, when it shows what it names.
        let mut p = self.els[e as usize].parent;
        while p != NO && self.els[p as usize].doc == self.els[e as usize].doc {
            if self.embeds(p) {
                return true;
            }
            p = self.els[p as usize].parent;
        }
        let Some(d) = self.nested_of(e) else {
            return false;
        };
        let mut p = e;
        while p != NO {
            if p == d.body {
                return false;
            }
            if p == d.html {
                return p != e;
            }
            p = self.els[p as usize].parent;
        }
        true
    }

    /// Elements admitted for nested documents: the iframe, and a nested
    /// document's root, a block.
    pub(super) fn nested_admits(&self, e: u16) -> bool {
        matches!(
            as_word(self.bytes(self.els[e as usize].tag)),
            "iframe" | "object" | "embed"
        ) || self.nested_root(e)
    }

    /// `rem` for a font property of `e`: the document's root font size
    /// (`root`, in the document's own), the initial 16px on a nested root.
    pub(super) fn nested_rem(&self, e: u16, root: i32) -> i32 {
        match self.nested_of(e) {
            None => root,
            Some(d) if d.html == e || d.root_fx == 0 => 16 * FX,
            Some(d) => d.root_fx,
        }
    }

    /// `rem` for any other property of `e`.
    pub(super) fn rem_of(&self, e: u16) -> i32 {
        match self.nested_of(e) {
            None => self.root_fx,
            Some(d) if d.root_fx == 0 => 16 * FX,
            Some(d) => d.root_fx,
        }
    }

    /// A nested root's computed font size: its document's `rem`.
    pub(super) fn set_nested_rem(&mut self, e: u16, size: i32) {
        let doc = self.els[e as usize].doc as usize;
        if doc > 0 && self.docs[doc - 1].html == e {
            self.docs[doc - 1].root_fx = size;
        }
    }

    /// A rule of element `e`'s own (`Rule::owner`), its declarations
    /// `text`: presentational hints (`hint`, below every author rule), or
    /// above every rule. Its diagnostics point at `at`.
    pub(super) fn owner_rule(&mut self, e: u16, text: &[u8], hint: bool, at: u32) {
        if self.nrules >= MAX_RULES {
            self.error(at, b"too many rules");
            return;
        }
        let s = self.ml as u32;
        if !self.push_mem(text) {
            self.bounded = true;
            self.error(at, msg!(b"the document does not fit the compiler's memory"));
            return;
        }
        let body = Span {
            s,
            n: text.len() as u32,
        };
        let decl = self.ndecl as u16;
        let ndecl = self.declarations(body, Some(at));
        self.rules[self.nrules] = Rule {
            decl,
            ndecl,
            order: self.nrules as u16,
            owner: e + 1,
            hint,
            doc: self.els[e as usize].doc,
            ..Rule::default()
        };
        self.nrules += 1;
    }

    /// Each iframe's presentational hints (HTML §15.4.3, and the reference engine's
    /// mapping of `frameborder`): `width` and `height` as dimension
    /// values, `frameborder="0"` or `"no"` no border; and each nested
    /// root's `display: flow-root`, as a viewport's root is a formatting
    /// context of its own.
    pub(super) fn frame_hints(&mut self) {
        for e in 0..self.nel as u16 {
            if self.els[e as usize].pic != NO && self.tag_is(e, b"svg") {
                self.svg_size_hints(e);
                continue;
            }
            let frame = self.tag_is(e, b"iframe");
            let document = !frame && (0..self.ndocs).any(|k| self.docs[k].frame == e);
            if document {
                // The reference browser's box for an `<object>` or `<embed>` showing a
                // document: an iframe's, without its border.
                let at = self.els[e as usize].pos;
                self.owner_rule(
                    e,
                    b"display:inline-block;width:300px;height:150px;overflow:auto",
                    true,
                    at,
                );
            }
            if !frame && !document {
                continue;
            }
            self.size_hint(e, b"width", b"width:");
            self.size_hint(e, b"height", b"height:");
            if let Some(a) = self.attr(e, b"frameborder") {
                let v = trim(self.bytes(a.val));
                if v == b"0" || v.eq_ignore_ascii_case(b"no") {
                    self.owner_rule(
                        e,
                        b"border-top-width:0;border-right-width:0;border-bottom-width:0;border-left-width:0",
                        true,
                        a.pos,
                    );
                }
            }
        }
        for k in 0..self.ndocs {
            let html = self.docs[k].html;
            if html != NO {
                let at = self.els[html as usize].pos;
                self.owner_rule(html, b"display:flow-root", false, at);
            }
            let f = self.docs[k].frame;
            if self.tag_is(f, b"iframe") {
                self.body_margins(self.docs[k].body, f);
            }
        }
        // The document's own `body` (`structure` finds it later).
        let body = (0..self.nel as u16)
            .find(|&e| self.els[e as usize].doc == 0 && self.tag_is(e, b"body"));
        self.body_margins(body.unwrap_or(NO), NO);
    }

    /// A `body`'s margins as presentational hints (HTML §15.3.3, as
    /// The reference browser maps them): `marginheight` top and bottom, else
    /// `topmargin` and `bottommargin`, else its iframe's `marginheight`
    /// (`frame`); `marginwidth`, `leftmargin`, `rightmargin` and the
    /// iframe's `marginwidth` across. Each a non-negative integer, px.
    fn body_margins(&mut self, body: u16, frame: u16) {
        if body == NO {
            return;
        }
        let mut t = [0u8; 128];
        let mut n = 0;
        // Each side its own call: a table of names would hold absolute
        // pointers.
        n += self.side_margin(
            body,
            frame,
            b"marginheight",
            b"topmargin",
            b"margin-top:",
            fixed::at_mut(&mut t[..], n..),
        );
        n += self.side_margin(
            body,
            frame,
            b"marginwidth",
            b"rightmargin",
            b"margin-right:",
            fixed::at_mut(&mut t[..], n..),
        );
        n += self.side_margin(
            body,
            frame,
            b"marginheight",
            b"bottommargin",
            b"margin-bottom:",
            fixed::at_mut(&mut t[..], n..),
        );
        n += self.side_margin(
            body,
            frame,
            b"marginwidth",
            b"leftmargin",
            b"margin-left:",
            fixed::at_mut(&mut t[..], n..),
        );
        if n > 0 {
            let at = self.els[body as usize].pos;
            self.owner_rule(body, fixed::at(&t, ..n - 1), true, at);
        }
    }

    /// One side of `body_margins`: `body`'s attribute `both`, else `own`,
    /// else `frame`'s `both`, as `prop` in px written to `t`; its length.
    fn side_margin(
        &self,
        body: u16,
        frame: u16,
        both: &[u8],
        own: &[u8],
        prop: &[u8],
        t: &mut [u8],
    ) -> usize {
        let v = self
            .px_attr(body, both)
            .or_else(|| self.px_attr(body, own))
            .or_else(|| (frame != NO).then(|| self.px_attr(frame, both)).flatten());
        let Some(mut v) = v else {
            return 0;
        };
        fixed::put(t, 0, prop);
        let mut n = prop.len();
        let mut digits = [0u8; 10];
        let mut k = 0;
        loop {
            (*fixed::at_mut(&mut digits[..], k)) = b'0' + v.checked_rem(10).unwrap_or(0) as u8;
            k += 1;
            v = v.checked_div(10).unwrap_or(0);
            if v == 0 {
                break;
            }
        }
        while k > 0 {
            k -= 1;
            (*fixed::at_mut(&mut t[..], n)) = digits[k];
            n += 1;
        }
        fixed::put(t, n, b"px;");
        n + 3
    }

    /// Element `e`'s attribute `name` as HTML's rules for parsing
    /// non-negative integers read it (§2.3.4.2: ASCII white space, a `+`,
    /// digits, anything after them ignored); `None` when it is absent or
    /// not one (or more than the reference browser takes, 2^31 - 1).
    pub(super) fn px_attr(&self, e: u16, name: &[u8]) -> Option<u32> {
        let v = self.bytes(self.attr(e, name)?.val);
        let mut i = v
            .iter()
            .take_while(|&&c| matches!(c, b' ' | b'\t' | b'\n' | b'\r' | 0x0C))
            .count();
        if matches!(v.get(i), Some(b'+')) {
            i += 1;
        }
        let digits = (*fixed::at(v, i..))
            .iter()
            .take_while(|c| c.is_ascii_digit())
            .count();
        if digits == 0 {
            return None;
        }
        let mut n = 0u64;
        for &c in fixed::at(v, i..i + digits) {
            n = (n * 10 + (c - b'0') as u64).min(1 << 32);
        }
        (n <= i32::MAX as u64).then_some(n as u32)
    }

    /// An inline `<svg>`'s `width` and `height` attributes in px (a
    /// number, or one in `px`) as its CSS `width` and `height`, as the reference browser
    /// maps them (SVG 2 §8.6, geometry properties): so a flex item keeps
    /// its height in a row that stretches, and its padding and borders
    /// go around that size. Any other value is left as it was read.
    fn svg_size_hints(&mut self, e: u16) {
        let mut t = [0u8; 64];
        let mut n = 0;
        for name in [&b"width"[..], b"height"] {
            let Some(a) = self.attr(e, name) else {
                continue;
            };
            let v = trim(self.bytes(a.val));
            let v = v.strip_suffix(b"px").unwrap_or(v);
            let digits = v.iter().take_while(|c| c.is_ascii_digit()).count();
            let frac = match v.get(digits) {
                Some(b'.') => {
                    (*fixed::at(v, digits + 1..)).iter().all(u8::is_ascii_digit)
                        && v.len() > digits + 1
                }
                None => true,
                _ => false,
            };
            if digits == 0 || !frac || v.len() > 16 {
                continue;
            }
            for part in [name, b":", v, b"px;"] {
                fixed::put(&mut t, n, part);
                n += part.len();
            }
        }
        if n > 0 {
            let at = self.els[e as usize].pos;
            self.owner_rule(e, fixed::at(&t, ..n - 1), true, at);
        }
    }

    /// Element `e`'s `name` attribute (`width` or `height`) as a
    /// presentational hint for property `prop` (with its colon).
    fn size_hint(&mut self, e: u16, name: &[u8], prop: &[u8]) {
        let Some(a) = self.attr(e, name) else {
            return;
        };
        let mut t = [0u8; 48];
        fixed::put(&mut t, 0, prop);
        if let Some(n) = dimension(self.bytes(a.val), fixed::at_mut(&mut t[..], prop.len()..)) {
            self.owner_rule(e, fixed::at(&t[..], ..prop.len() + n), true, a.pos);
        }
    }

    /// Each nested document's canvas: the background colour of its root,
    /// else of its `body`, unconditional, painted by the iframe, the
    /// element it came from painting none.
    pub(super) fn frame_canvases(&mut self) {
        for k in 0..self.ndocs {
            let d = self.docs[k];
            if d.html == NO {
                continue;
            }
            let mut src = NO;
            let mut colour = [0u8; 4];
            for e in [d.html, d.body] {
                if e == NO {
                    continue;
                }
                match self.own_background(e) {
                    Ok(Some(c)) => {
                        src = e;
                        colour = c;
                        break;
                    }
                    Ok(None) => {}
                    Err(()) => {
                        src = NO;
                        break;
                    }
                }
            }
            if src == NO {
                continue;
            }
            let at = self.els[d.frame as usize].pos;
            if self.own_background(d.frame).is_ok_and(|c| c.is_some()) {
                self.error(
                    at,
                    msg!(b"a background on an iframe whose document paints its canvas is not admitted yet"),
                );
                continue;
            }
            let hex = b"0123456789abcdef";
            let mut t = *b"background-color:#00000000";
            for (i, &c) in colour.iter().enumerate() {
                t[18 + 2 * i] = hex[(c >> 4) as usize];
                t[19 + 2 * i] = hex[(c & 15) as usize];
            }
            self.owner_rule(d.frame, &t, false, at);
            let at = self.els[src as usize].pos;
            self.owner_rule(src, b"background-color:transparent", false, at);
        }
    }

    /// Element `e`'s background colour as its rules set it (a colour that
    /// is not transparent), `None` when they set none; refused (and
    /// `Err`) where it is set under a condition or with an image.
    fn own_background(&mut self, e: u16) -> Result<Option<[u8; 4]>, ()> {
        let mut ms = [Match {
            spec: 0,
            order: 0,
            rule: 0,
            cond: Cond::True,
        }; MAX_MATCH];
        let n = self.matches(e, &mut ms);
        let mut got = None;
        for m in ms.iter().take(n).copied() {
            let rule = self.rules[m.rule as usize];
            for d in rule.decl..rule.decl + rule.ndecl {
                let decl = self.decls[d as usize];
                let p = self.bytes(decl.prop);
                if !matches!(
                    as_word(p),
                    "background" | "background-color" | "background-image"
                ) {
                    continue;
                }
                let v = trim(self.bytes(decl.val));
                let c = if v == b"none" && p != b"background-color" {
                    Some([0; 4])
                } else if p == b"background-image" {
                    None
                } else {
                    color(v)
                };
                if m.cond != Cond::True || c.is_none() {
                    if self.nested_of(e).is_some() {
                        self.error(
                            decl.pos,
                            msg!(b"the canvas of an iframe's document takes the background colour of its root or `body`, set unconditionally, and no image"),
                        );
                        return Err(());
                    }
                    got = Some([0, 0, 0, 0xFF]);
                    continue;
                }
                if p != b"background-image" {
                    got = c;
                }
            }
        }
        Ok(got.filter(|c| c[3] != 0))
    }

    /// Whether declaration `d` applies to `e` as Prism lays a nested
    /// document out; refused where it stands otherwise.
    pub(super) fn frame_declaration(&mut self, e: u16, d: Decl) -> bool {
        let el = self.els[e as usize];
        if el.doc == 0 && !self.tag_is(e, b"iframe") {
            return true;
        }
        let v = trim(self.bytes(d.val));
        if el.doc != 0 && viewport_unit(v) {
            self.error_span(
                d.pos,
                msg!(b"a viewport unit in an iframe's document is not admitted yet (it is of the iframe): "),
                d.prop,
                b"",
            );
            return false;
        }
        let p = self.bytes(d.prop);
        let root = self
            .nested_of(e)
            .is_some_and(|n| n.html == e || n.body == e);
        if root && scrolling_property(p) && !matches!(as_word(v), "visible" | "auto") {
            self.error_span(
                d.pos,
                msg!(b"an iframe's document's root and `body` take no `overflow` yet (it goes to the iframe's viewport): "),
                d.prop,
                b"",
            );
            return false;
        }
        if self.tag_is(e, b"iframe") && p == b"box-sizing" && v != b"content-box" {
            // The reference browser sizes an iframe without a width or height as
            // 300 x 150 of content; Prism holds that as `width`/`height`.
            self.error_span(
                d.pos,
                msg!(b"an iframe's `box-sizing` other than `content-box`: "),
                d.prop,
                b"",
            );
            return false;
        }
        if self.tag_is(e, b"iframe")
            && (matches!(as_word(p), "width" | "height") && v == b"auto"
                || p == b"height" && v.ends_with(b"%"))
        {
            self.error_span(
                d.pos,
                msg!(b"an iframe's `auto` size is 300 x 150, and a percentage height of an `auto` one its 150: not admitted yet: "),
                d.prop,
                b"",
            );
            return false;
        }
        true
    }

    /// Each iframe, `<object>` and `<embed>` admitted by the profile
    /// (capabilities `nested` and `embed`; the panel has neither). Then
    /// what the layout of nested documents does not do yet, refused where
    /// it stands: an iframe shown inline (not as an atomic inline or a
    /// block), and inside a nested document `position: fixed` and an
    /// absolutely positioned box with no positioned ancestor there.
    pub(super) fn frame_checks(&mut self) {
        for e in 0..self.nel {
            let el = self.els[e];
            // Each refusal its own call: a branch yielding a literal can
            // lower to a table of absolute pointers.
            if self.tag_is(e as u16, b"iframe") && !self.profile.has(profile::CAP_NESTED) {
                self.lacks(
                    el.pos,
                    profile::CAP_NESTED,
                    msg!(b"it shows no iframe's document"),
                );
                continue;
            }
            let embed = self.tag_is(e as u16, b"object") || self.tag_is(e as u16, b"embed");
            if embed && !self.profile.has(profile::CAP_EMBED) {
                self.lacks(
                    el.pos,
                    profile::CAP_EMBED,
                    msg!(b"it shows no `<object>` or `<embed>`"),
                );
                continue;
            }
            if el.skip || el.anon {
                continue;
            }
            if self.tag_is(e as u16, b"iframe") && el.kind == K_RUN {
                self.error(
                    el.pos,
                    msg!(b"an iframe is `display: inline-block` (as the browser shows it inline) or `block` in Prism"),
                );
            }
            // Its 300 x 150 is a natural size with no ratio in the reference browser,
            // which a flex container stretches; an iframe's is taken as
            // that (`frame_item`), an `<object>`'s not, nor a grid item's.
            let iframe = self.tag_is(e as u16, b"iframe");
            let shows = iframe || (0..self.ndocs).any(|k| self.docs[k].frame == e as u16);
            let p = el.parent;
            let pk = if p == NO {
                NO as u8
            } else {
                self.els[p as usize].kind
            };
            if shows && (pk == K_GRID || !iframe && matches!(pk, K_ROW | K_COLUMN)) {
                self.error(
                    el.pos,
                    msg!(b"an iframe as a grid item, or an `<object>` showing a document as a flex or grid item, is not admitted yet"),
                );
            }
            let Some(d) = self.nested_of(e as u16) else {
                continue;
            };
            let fixed = el.st_position == P_FIXED;
            let mut placed = el.st_position != P_ABSOLUTE;
            let mut p = el.parent;
            while !placed && p != NO && p != d.frame {
                placed = self.els[p as usize].st_position != P_STATIC;
                p = self.els[p as usize].parent;
            }
            if fixed || !placed {
                self.error(
                    el.pos,
                    msg!(b"a fixed box, or an absolutely positioned one placed against the viewport, in an iframe's document is not admitted yet"),
                );
            }
        }
    }
}

impl C {
    /// Iframe `e` as a flex item: the reference browser lays it out at its natural
    /// 300 x 150, which has no ratio. A row stretches its height, a column
    /// its width, and along the main axis `min-size: auto` is that size (or
    /// a smaller px size of its own; CSS Flexbox §4.5); a grid keeps it
    /// 300 x 150, as the user agent's `width` and `height` do here. So a
    /// row of its own gives it no cross size where its container
    /// stretches it and the line's cross size is the container's (a row
    /// with a px `height` that does not wrap, a column as wide as its
    /// block), and the main axis' minimum. Refused, located, where it
    /// would take its natural size otherwise.
    pub(super) fn frame_item(&mut self, e: u16, pos: u32) {
        let p = self.layout_parent(e);
        let el = self.els[e as usize];
        if !self.tag_is(e, b"iframe")
            || p == NO
            || out_of_flow(el.st_position)
            || !matches!(self.els[p as usize].kind, K_ROW | K_COLUMN)
        {
            return;
        }
        let row = self.els[p as usize].kind == K_ROW;
        let own = stretches(self.own_value(e, b"align-self"));
        let stretch = if own == 0 {
            stretches(self.own_value(p, b"align-items")).max(1)
        } else {
            own
        };
        // The cross size, the main size, its minimum and its limit, its own.
        let (cross, main, min, max) = if row {
            (
                self.sets(e, false, false, |p, _| p == b"height"),
                self.own_value(e, b"width").map(px_fx),
                self.own_value(e, b"min-width").is_some(),
                self.own_value(e, b"max-width"),
            )
        } else {
            (
                self.sets(e, false, false, |p, _| p == b"width"),
                self.own_value(e, b"height").map(px_fx),
                self.own_value(e, b"min-height").is_some(),
                self.own_value(e, b"max-height"),
            )
        };
        // The main axis' limit clamps the natural size `min-size: auto`
        // takes (CSS Flexbox §4.5), as the reference browser does.
        let max = max.filter(|&v| v != b"none").map(px_fx);
        let natural = if row { 300 * FX } else { 150 * FX };
        let fills = if row {
            self.own_value(p, b"height").and_then(px_fx).is_some()
                && self.els[p as usize].st_flow & (FLOW_WRAP | FLOW_WRAP_REVERSE) == 0
        } else {
            let b = self.layout_parent(p);
            let pe = self.els[p as usize];
            self.own_value(p, b"width").and_then(px_fx).is_some()
                || b != NO
                    && self.els[b as usize].kind == K_BLOCK
                    && pe.any_float == 0
                    && !out_of_flow(pe.st_position)
                    && !self.layout_of(p).atomic
        };
        // Each refusal its own call (a branch yielding a literal can lower
        // to a table of absolute pointers).
        if self.sets(e, false, true, |p, _| {
            p.ends_with(b"width")
                || p.ends_with(b"height")
                || p.starts_with(b"flex")
                || p == b"align-self"
        }) || self.sets(p, false, true, |p, _| {
            p.starts_with(b"flex")
                || p == b"display"
                || p == b"align-items"
                || p == b"height"
                || p == b"width"
        }) {
            self.error(pos, msg!(b"an iframe as a flex item, its sizes, alignment or its container's axis set under a condition: its natural size is not laid out so"));
            return;
        }
        if self
            .own_value(e, b"box-sizing")
            .is_some_and(|v| v != b"content-box")
            || stretch == 3
            || main.is_some_and(|m| m.is_none())
            || max.is_some_and(|m| m.is_none())
        {
            self.error(pos, msg!(b"an iframe as a flex item with `box-sizing: border-box`, baseline alignment or a main size or limit not px: its natural size is not laid out so"));
            return;
        }
        // An `auto` margin across keeps it from stretching (CSS Flexbox
        // §8.3), leaving Prism its content's size.
        let auto = self.sets(e, false, false, |p, v| {
            p.starts_with(b"margin") && v.split(|&c| c == b' ').any(|t| t == b"auto")
        });
        if stretch == 1 && !cross && (!fills || auto) {
            self.error(pos, msg!(b"an iframe a flex container stretches is laid out where the line is the container's own (a row with a px `height` that does not wrap, or a column as wide as its block) and none of its margins is `auto`"));
            return;
        }
        let mut r = ROW0;
        r.mask = M_LIMITS;
        if stretch == 1 && !cross {
            r.limits |= LIM_CROSS;
            r.cross = Sz::AUTO;
        }
        if !min {
            r.limits |= LIM_MIN_MAIN;
            let size = main.flatten().map_or(natural, |m| m.min(natural));
            r.min_main = Sz::px(max.flatten().map_or(size, |m| m.min(size)));
        }
        self.push_row(r, pos);
    }
}

/// An `align-self` or `align-items`: 0 none (or `auto`), 1 stretching,
/// 3 a baseline, 2 another.
fn stretches(v: Option<&[u8]>) -> u8 {
    match v.map(as_word) {
        None | Some("auto") => 0,
        Some("normal" | "stretch") => 1,
        Some(w) if w.ends_with("baseline") => 3,
        _ => 2,
    }
}

/// The name of a nested document's file decoded from a `data:` URL.
const DATA_DOC: &[u8] = b"data: URL document";

/// HTML's rules for parsing dimension values (§2.3.4.4), as CSS for a
/// presentational hint into `out`: `<n>px` or `<n>%`; its length, or
/// `None` where the value is no dimension.
fn dimension(v: &[u8], out: &mut [u8]) -> Option<usize> {
    let v = trim(v);
    let digits = v.iter().take_while(|c| c.is_ascii_digit()).count();
    if digits == 0 {
        return None;
    }
    let mut n = digits;
    if matches!(v.get(n), Some(b'.')) {
        let frac = (*fixed::at(v, n + 1..))
            .iter()
            .take_while(|c| c.is_ascii_digit())
            .count();
        if frac > 0 {
            n += 1 + frac;
        }
    }
    let unit: &[u8] = if matches!(v.get(n), Some(b'%')) {
        b"%"
    } else {
        b"px"
    };
    let o = out.get_mut(..n + unit.len())?;
    fixed::put(o, 0, fixed::at(v, ..n));
    fixed::put(o, n, unit);
    Some(n + unit.len())
}

/// Whether `v` has a viewport-percentage length (`vw`, `vh`, `vi`, `vb`,
/// `vmin`, `vmax`, and their `s`, `l` and `d` forms).
fn viewport_unit(v: &[u8]) -> bool {
    let mut i = 1;
    while i < v.len() {
        let after_number = v[i - 1].is_ascii_digit() || v[i - 1] == b'.';
        if after_number {
            let mut j = i;
            if matches!(v[j], b's' | b'l' | b'd') {
                j += 1;
            }
            if matches!(v.get(j), Some(b'v'))
                && matches!(v.get(j + 1), Some(b'w' | b'h' | b'i' | b'b' | b'm'))
            {
                return true;
            }
        }
        i += 1;
    }
    false
}

/// Whether `v` is an http(s) URL.
pub(super) fn web(v: &[u8]) -> bool {
    resource::split(v).scheme.is_some_and(|s| {
        matches!(
            resource::scheme_kind(s),
            resource::scheme::HTTP | resource::scheme::HTTPS
        )
    })
}

/// Whether `b` is well-formed UTF-8 (Unicode §3.9, table 3-7).
fn utf8_valid(b: &[u8]) -> bool {
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        let (n, lo, hi) = match c {
            0x00..=0x7F => (0, 0x80, 0xBF),
            0xC2..=0xDF => (1, 0x80, 0xBF),
            0xE0 => (2, 0xA0, 0xBF),
            0xE1..=0xEC | 0xEE..=0xEF => (2, 0x80, 0xBF),
            0xED => (2, 0x80, 0x9F),
            0xF0 => (3, 0x90, 0xBF),
            0xF1..=0xF3 => (3, 0x80, 0xBF),
            0xF4 => (3, 0x80, 0x8F),
            _ => return false,
        };
        for k in 1..=n {
            let Some(&d) = b.get(i + k) else {
                return false;
            };
            let (l, h) = if k == 1 { (lo, hi) } else { (0x80, 0xBF) };
            if d < l || d > h {
                return false;
            }
        }
        i += 1 + n;
    }
    true
}
