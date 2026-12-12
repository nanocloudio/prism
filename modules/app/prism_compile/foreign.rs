//! An inline `<svg>` as HTML parses it: foreign content (HTML §13.2.6.5).
//!
//! The SVG is the compiler's to draw (`svg.rs` reads its source), so the
//! HTML front end makes no elements for its content; what it must find is
//! where HTML ends the SVG element, which is not always its `</svg>`:
//!
//! - an end tag closes the nearest open SVG element of its name (any case),
//!   and the SVG with its own;
//! - a start tag HTML breaks out for (`<div>`, `<p>`, `<span>`, `<img>`,
//!   `<font>` with `color`, `face` or `size`, ...), a `</p>` or `</br>`,
//!   or an end tag that closes an open HTML element (`</div>`, with the
//!   `<div>` holding the SVG in scope) ends it before that tag, which HTML
//!   then takes as its own;
//! - the end of the file ends it.
//!
//! HTML integration points (§13.2.6.4): a `title` or `desc` holds HTML
//! (start tags and text there are HTML's, by its "in body" rules): phrasing
//! and block elements (`p` among them, not inside another), nested and
//! closed in order or left open at the file's end, `<br/>`, `<wbr/>` and
//! `<img/>`;
//! none of it is drawn (the picture skips both elements), the html5lib
//! dump shows it as HTML elements.
//!
//! Refused, where the picture would not hold the elements HTML makes: an
//! end tag that closes SVG elements left open inside its own (the picture
//! ends one element a tag), one HTML ignores (it matches nothing open),
//! HTML in a `foreignObject` (block layout inside a picture), in a `title`
//! or `desc` any HTML element but those (others change the tokenizer's
//! state or the tree in ways the picture's reader does not follow), a void
//! one without `/>` or another with it, an end tag closing other than the
//! HTML element last opened, CDATA in HTML; more nesting than [`DEPTH`].
//!
//! The html5lib-tests fixture dumps the SVG's elements as HTML builds
//! them: `<svg name>` with HTML's case for SVG tag and attribute names,
//! and the foreign attributes (`xlink:href`) as their namespace and name.

use super::*;

/// The `foreignObject`s of an inline SVG, as `svg_end` finds them: each
/// one's tag, the start and the end of its content (its end tag's `<`).
pub(super) type FoSpans = ([(usize, usize, usize); svg::MAX_FO], usize);

/// An element whose content HTML reads as text to its end tag.
fn raw_text(name: &[u8]) -> bool {
    let is = |w: &[u8]| name.eq_ignore_ascii_case(w);
    is(b"style")
        || is(b"script")
        || is(b"textarea")
        || is(b"title")
        || is(b"xmp")
        || is(b"iframe")
        || is(b"noembed")
        || is(b"noframes")
        || is(b"noscript")
        || is(b"plaintext")
}

/// The most SVG elements open one inside another.
const DEPTH: usize = 32;
/// The longest SVG element name held for matching end tags.
pub(super) const NAME: usize = 24;
/// The most attributes an SVG element has (more are refused).
pub(super) const ATTRS: usize = 128;

/// A token of the SVG's content, from a `<` (or text up to one).
enum Tok {
    /// Text up to `.0` (the next markup, or the end).
    Text(usize),
    /// A comment, a bogus comment, a doctype, an ignored `</>`: what
    /// follows it.
    Skip(usize),
    /// A CDATA section's text, `a..b`, then what follows it.
    Cdata(usize, usize, usize),
    /// A start tag: its name, its attributes' bytes, `/>`, what follows.
    Start(usize, usize, usize, usize, bool, usize),
    /// An end tag: its name and what follows it.
    End(usize, usize, usize),
    Eof,
}

/// The token at `z` in `m` (HTML's tokenizer, in the states foreign
/// content reaches).
fn token(m: &[u8], z: usize) -> Tok {
    let n = m.len();
    if z >= n {
        return Tok::Eof;
    }
    let to = |pat: &[u8], from: usize| {
        (*fixed::at(m, from..))
            .windows(pat.len())
            .position(|w| w == pat)
            .map_or(n, |p| from + p + pat.len())
    };
    let alpha = |k: usize| m.get(k).is_some_and(|c| c.is_ascii_alphabetic());
    if m[z] != b'<' || !(alpha(z + 1) || matches!(m.get(z + 1), Some(b'/' | b'!' | b'?'))) {
        let mut k = z + 1;
        while k < n {
            if m[k] == b'<' && (alpha(k + 1) || matches!(m.get(k + 1), Some(b'/' | b'!' | b'?'))) {
                break;
            }
            k += 1;
        }
        return Tok::Text(k);
    }
    let rest = fixed::at(m, z..);
    if rest.starts_with(b"<!--") {
        return Tok::Skip(comment_end(rest).map_or(n, |e| z + e));
    }
    if rest.starts_with(b"<![CDATA[") {
        let a = z + 9;
        let e = to(b"]]>", a);
        let b = if e == n && !m.ends_with(b"]]>") {
            n
        } else {
            e - 3
        };
        return Tok::Cdata(a, b.max(a), e);
    }
    if rest.starts_with(b"<!") || rest.starts_with(b"<?") {
        return Tok::Skip(to(b">", z));
    }
    let closing = rest[1] == b'/';
    if closing && !alpha(z + 2) {
        // `</>` is nothing; `</` and another character a bogus comment.
        return Tok::Skip(to(b">", z));
    }
    let ns = z + 1 + closing as usize;
    let mut j = ns;
    while j < n && !is_space(m[j]) && m[j] != b'>' && m[j] != b'/' {
        j += 1;
    }
    let ne = j;
    // The end of the tag, past quoted values (as `svg.rs` reads it).
    let mut q = 0u8;
    while j < n {
        let c = m[j];
        if q != 0 {
            if c == q {
                q = 0;
            }
        } else if c == b'"' || c == b'\'' {
            q = c;
        } else if c == b'>' {
            break;
        }
        j += 1;
    }
    if j >= n {
        // The file ends in the tag: HTML drops it.
        return Tok::Eof;
    }
    if closing {
        return Tok::End(ns, ne, j + 1);
    }
    let empty = j > ne && m[j - 1] == b'/';
    Tok::Start(ns, ne, ne, if empty { j - 1 } else { j }, empty, j + 1)
}

/// A start tag HTML leaves foreign content for (HTML §13.2.6.5).
fn breaks_out(name: &[u8], attrs: &[u8]) -> bool {
    let mut b = [0u8; 12];
    if name.len() > b.len() {
        return false;
    }
    for (d, &c) in b.iter_mut().zip(name) {
        *d = lower(c);
    }
    match &b[..name.len()] {
        b"font" => {
            let mut hit = false;
            each_attr(attrs, |n, _| {
                let a = fixed::at(attrs, n.0..n.1);
                hit |= a.eq_ignore_ascii_case(b"color")
                    || a.eq_ignore_ascii_case(b"face")
                    || a.eq_ignore_ascii_case(b"size");
            });
            hit
        }
        n => words(b"b big blockquote body br center code dd div dl dt em embed h1 h2 h3 h4 h5 h6 head hr i img li listing menu meta nobr ol p pre ruby s small span strong strike sub sup table tt u ul var", n),
    }
}

/// An HTML integration point among SVG elements (HTML §13.2.6.4).
fn integration(name: &[u8]) -> bool {
    matches!(as_word(name), "foreignobject" | "desc" | "title")
}

/// HTML start tag `name` (any case) inside a `title` or `desc` that Prism
/// admits: `Some(H_VOID)` a void element; `Some(H_PHRASE)` a phrasing one
/// whose "in body" rule only inserts it (or a formatting element's, the
/// same while it is closed in order); `Some(H_BLOCK)` one that closes an
/// open `p` first (in button scope, which the integration point bounds);
/// `None` any other.
fn html_inside(name: &[u8]) -> Option<u8> {
    let mut b = [0u8; 10];
    if name.len() > b.len() {
        return None;
    }
    for (d, &c) in b.iter_mut().zip(name) {
        *d = lower(c);
    }
    let w = &b[..name.len()];
    if words(b"br wbr img", w) {
        Some(H_VOID)
    } else if words(
        b"abbr b bdi bdo big cite code data del dfn em font i ins kbd mark q s samp small span strike strong sub sup time tt u var",
        w,
    ) {
        Some(H_PHRASE)
    } else if words(
        b"address article aside blockquote center details dialog dir div dl fieldset figcaption figure footer header hgroup main menu nav ol p search section summary ul",
        w,
    ) {
        Some(H_BLOCK)
    } else {
        None
    }
}

const H_VOID: u8 = 0;
const H_PHRASE: u8 = 1;
const H_BLOCK: u8 = 2;

/// Each attribute of a tag's attribute bytes: its name's and value's
/// spans (offsets into `attrs`).
fn each_attr(attrs: &[u8], mut f: impl FnMut((usize, usize), (usize, usize))) {
    let mut i = 0;
    let n = attrs.len();
    while i < n {
        while i < n && (is_space(attrs[i]) || attrs[i] == b'/') {
            i += 1;
        }
        if i >= n {
            break;
        }
        let ns = i;
        // A name's first character may be `=` (HTML takes it as one).
        i += 1;
        while i < n && !is_space(attrs[i]) && attrs[i] != b'=' && attrs[i] != b'/' {
            i += 1;
        }
        let name = (ns, i);
        while i < n && is_space(attrs[i]) {
            i += 1;
        }
        let mut val = (i, i);
        if i < n && attrs[i] == b'=' {
            i += 1;
            while i < n && is_space(attrs[i]) {
                i += 1;
            }
            if i < n && (attrs[i] == b'"' || attrs[i] == b'\'') {
                let q = attrs[i];
                let vs = i + 1;
                i = vs;
                while i < n && attrs[i] != q {
                    i += 1;
                }
                val = (vs, i);
                i += 1;
            } else {
                let vs = i;
                while i < n && !is_space(attrs[i]) {
                    i += 1;
                }
                val = (vs, i);
            }
        }
        f(name, val);
    }
}

/// The open SVG elements' names, lowercased, the SVG's own first.
struct Open {
    names: crate::document::fixed::Arr<[u8; NAME], DEPTH>,
    lens: crate::document::fixed::Arr<u8, DEPTH>,
    depth: usize,
}

impl Open {
    fn new() -> Open {
        let mut o = Open {
            names: crate::document::fixed::Arr([[0; NAME]; DEPTH]),
            lens: crate::document::fixed::Arr([0; DEPTH]),
            depth: 0,
        };
        o.push(b"svg");
        o
    }

    fn push(&mut self, name: &[u8]) -> bool {
        if self.depth == DEPTH {
            return false;
        }
        let n = name.len().min(NAME);
        for (d, &c) in self.names[self.depth].iter_mut().zip(fixed::at(name, ..n)) {
            *d = lower(c);
        }
        // A longer name never matches an end tag (none in SVG is).
        self.lens[self.depth] = if name.len() > NAME { 0 } else { n as u8 };
        self.depth += 1;
        true
    }

    fn name(&self, k: usize) -> &[u8] {
        &self.names[k][..self.lens[k] as usize]
    }

    /// The nearest open element an end tag `name` closes.
    fn find(&self, name: &[u8]) -> Option<usize> {
        (0..self.depth).rev().find(|&k| {
            let o = self.name(k);
            !o.is_empty() && o.len() == name.len() && o.eq_ignore_ascii_case(name)
        })
    }
}

impl C {
    /// Where the inline `<svg>` whose start tag ends at `i` ends, the
    /// HTML tree `t` holding it (see the module's notes); or the place
    /// and reason it is refused.
    pub(super) fn svg_end(
        &self,
        t: &Tree,
        i: usize,
        end: usize,
        fos: &mut FoSpans,
    ) -> Result<usize, (usize, &'static [u8])> {
        let (stop, own) = self.svg_span(t, i, end, fos)?;
        // Ended other than by its own end tag inside a table or a
        // `select`, HTML's table and select rules decide what follows.
        if !own {
            let held = (1..=t.depth).any(|k| {
                matches!(
                    as_word(self.bytes(self.els[(*fixed::at(&t.stack[..], k - 1)) as usize].tag)),
                    "table" | "select"
                )
            });
            if held {
                return Err((
                    stop,
                    msg!(b"an `<svg>` inside a table or a `select` ends here without its `</svg>`: close it"),
                ));
            }
        }
        Ok(stop)
    }

    /// `svg_end`'s walk: where the SVG ends, and whether at its own end
    /// tag.
    fn svg_span(
        &self,
        t: &Tree,
        i: usize,
        end: usize,
        fos: &mut FoSpans,
    ) -> Result<(usize, bool), (usize, &'static [u8])> {
        let m = fixed::at(&self.mem, ..end);
        fos.1 = 0;
        let mut open = Open::new();
        // The HTML elements open inside a `title` or `desc`.
        let mut html = Open::new();
        html.depth = 0;
        let mut z = i;
        loop {
            match token(m, z) {
                Tok::Eof => return Ok((end, false)),
                Tok::Cdata(..) if html.depth > 0 => {
                    return Err((z, msg!(b"CDATA inside HTML inside an SVG's `title` or `desc` (a bogus comment there) is not admitted")));
                }
                Tok::Text(n) | Tok::Skip(n) | Tok::Cdata(_, _, n) => z = n,
                // HTML's, to its end tag (`html_in_fo`).
                Tok::Start(a, b, _, _, false, n)
                    if html.depth == 0
                        && !integration(open.name(open.depth - 1))
                        && (*fixed::at(m, a..b)).eq_ignore_ascii_case(b"foreignObject") =>
                {
                    let c = svg::fo_close(m, n);
                    self.fo_scan(m, n, c, &open)?;
                    if fos.1 == svg::MAX_FO {
                        return Err((z, msg!(b"more `foreignObject`s than an image holds (16)")));
                    }
                    (*fixed::at_mut(&mut fos.0[..], fos.1)) = (z, n, c);
                    fos.1 += 1;
                    if !open.push(fixed::at(m, a..b)) {
                        return Err((z, msg!(b"SVG elements nested deeper than Prism holds")));
                    }
                    z = c;
                }
                Tok::Start(a, b, _, _, empty, n)
                    if html.depth > 0 || integration(open.name(open.depth - 1)) =>
                {
                    let p_open = (0..html.depth).any(|k| html.name(k) == b"p");
                    match html_inside(fixed::at(m, a..b)) {
                        Some(H_VOID) if empty => {}
                        Some(H_BLOCK) if p_open => {
                            return Err((z, msg!(b"this HTML element inside an SVG's `title` or `desc` closes the `p` open there (HTML's implied end), which the picture's reader does not follow: close it first")));
                        }
                        Some(H_PHRASE | H_BLOCK) if !empty => {
                            if !html.push(fixed::at(m, a..b)) {
                                return Err((z, msg!(b"HTML elements nested deeper than Prism holds inside an SVG's `title` or `desc`")));
                            }
                        }
                        Some(H_VOID) => {
                            return Err((z, msg!(b"a void HTML element inside an SVG's `title` or `desc` is written with `/>` in Prism (the picture's reader takes it as an open element)")));
                        }
                        Some(_) => {
                            return Err((z, msg!(b"`/>` on this HTML element inside an SVG's `title` or `desc` does not close it (HTML ignores it), which the picture's reader does not follow")));
                        }
                        None => {
                            return Err((z, msg!(b"this HTML element inside an SVG's `title` or `desc` is not admitted: phrasing and block elements are (`span`, `b`, `div`, `p`, ...), `br`, `wbr` and `img`")));
                        }
                    }
                    z = n;
                }
                Tok::End(a, b, n)
                    if html.depth > 0
                        && !(*fixed::at(m, a..b)).eq_ignore_ascii_case(b"br")
                        && (!m[a..b].eq_ignore_ascii_case(b"p")
                            || html.name(html.depth - 1) == b"p") =>
                {
                    if !m[a..b].eq_ignore_ascii_case(html.name(html.depth - 1)) {
                        return Err((z, msg!(b"an end tag inside an SVG's `title` or `desc` that does not close the HTML element last opened there is not admitted")));
                    }
                    html.depth -= 1;
                    z = n;
                }
                Tok::Start(a, b, aa, ab, empty, n) => {
                    if breaks_out(fixed::at(m, a..b), fixed::at(m, aa..ab)) {
                        return Ok((z, false));
                    }
                    if !empty && !open.push(fixed::at(m, a..b)) {
                        return Err((z, msg!(b"SVG elements nested deeper than Prism holds")));
                    }
                    let mut count = 0;
                    each_attr(fixed::at(m, aa..ab), |_, _| count += 1);
                    if count > ATTRS {
                        return Err((
                            z,
                            msg!(b"an SVG element with more attributes than Prism holds"),
                        ));
                    }
                    z = n;
                }
                Tok::End(a, b, n) => {
                    let name = fixed::at(m, a..b);
                    if name.eq_ignore_ascii_case(b"p") || name.eq_ignore_ascii_case(b"br") {
                        if (0..open.depth).any(|k| integration(open.name(k))) {
                            return Err((z, msg!(b"this end tag inside an SVG's `title`, `desc` or `foreignObject` is not admitted")));
                        }
                        return Ok((z, false));
                    }
                    match open.find(name) {
                        Some(0) => return Ok((n, true)),
                        Some(k) if k + 1 == open.depth => {
                            open.depth = k;
                            z = n;
                        }
                        Some(_) => {
                            return Err((
                                z,
                                msg!(b"this end tag closes SVG elements left open inside its own, which Prism's picture does not: close them first"),
                            ));
                        }
                        None => {
                            let into = (0..open.depth).any(|k| integration(open.name(k)));
                            if !into && self.html_end_closes(t, name) {
                                if name.eq_ignore_ascii_case(b"body")
                                    || name.eq_ignore_ascii_case(b"html")
                                {
                                    // HTML leaves the SVG open after
                                    // `</body>`: nothing may follow.
                                    let mut k = n;
                                    loop {
                                        match token(m, k) {
                                            Tok::Eof => break,
                                            Tok::Text(e) if (*fixed::at(m, k..e)).iter().all(|&c| is_space(c)) => k = e,
                                            Tok::Skip(e) | Tok::End(_, _, e) => k = e,
                                            _ => return Err((k, msg!(b"content after `</body>` with an `<svg>` left open, which HTML puts in the SVG"))),
                                        }
                                    }
                                }
                                return Ok((z, false));
                            }
                            return Err((
                                z,
                                msg!(b"an end tag that matches no open element inside an `<svg>`: HTML ignores it, Prism's picture would not"),
                            ));
                        }
                    }
                }
            }
        }
    }

    /// A `foreignObject`'s content, `m[a..c]` (`c` its end tag, the SVG's
    /// elements `open` around it), which the tree builder reads as HTML:
    /// refused where HTML would not end it at `c` as `svg::fo_close`
    /// does, or would close the SVG around it.
    fn fo_scan(
        &self,
        m: &[u8],
        a: usize,
        c: usize,
        open: &Open,
    ) -> Result<(), (usize, &'static [u8])> {
        let mut z = a;
        // `<svg>` elements open inside it (it ends at the file's end
        // where it has no end tag, `c`).
        let mut nsvg = 0usize;
        loop {
            match token(fixed::at(m, ..c), z) {
                Tok::Eof => return Ok(()),
                Tok::Text(n) | Tok::Skip(n) | Tok::Cdata(_, _, n) => z = n,
                Tok::Start(x, y, _, _, empty, n) => {
                    let name = fixed::at(m, x..y);
                    z = n;
                    if name.eq_ignore_ascii_case(b"svg") && !empty {
                        nsvg += 1;
                    } else if nsvg == 0 && raw_text(name) {
                        // Text to its end tag, which must come first.
                        let (k, after) = raw_end(fixed::at(m, ..c), n, name);
                        if k >= c || name.eq_ignore_ascii_case(b"plaintext") {
                            return Err((z, msg!(b"text an element inside a `foreignObject` holds past the object's end tag is not admitted")));
                        }
                        z = after;
                    }
                }
                Tok::End(x, y, n) => {
                    let name = fixed::at(m, x..y);
                    if name.eq_ignore_ascii_case(b"svg") && nsvg > 0 {
                        nsvg -= 1;
                    } else if nsvg == 0 && open.find(name).is_some() {
                        return Err((z, msg!(b"an end tag inside a `foreignObject` closing the SVG around it is not admitted")));
                    }
                    z = n;
                }
            }
        }
    }

    /// Whether HTML's "in body" rules for end tag `name` (any case) close
    /// an open HTML element, the SVG with it, rather than ignore the tag.
    fn html_end_closes(&self, t: &Tree, name: &[u8]) -> bool {
        let mut nb = [0u8; 16];
        if name.len() > nb.len() {
            return false;
        }
        for (d, &c) in nb.iter_mut().zip(name) {
            *d = lower(c);
        }
        let name = &nb[..name.len()];
        let heading = is_heading;
        let tag = |k: usize| self.bytes(self.els[(*fixed::at(&t.stack[..], k - 1)) as usize].tag);
        match as_word(name) {
            "body" | "html" => self.in_scope(t, b"body", b"") != 0,
            "template" => (1..=t.depth).any(|k| tag(k) == b"template"),
            "li" => self.in_scope(t, b"li", b"ol ul") != 0,
            _ if heading(name) => self.in_scope(t, b"", b"") != 0,
            _ if scoped_end(name) || formatting(name) => self.in_scope(t, name, b"") != 0,
            _ => {
                let mut k = t.depth;
                while k > 0 {
                    let n = tag(k);
                    if n == name {
                        return true;
                    }
                    if special(n) {
                        return false;
                    }
                    k -= 1;
                }
                false
            }
        }
    }

    /// Inline SVG `e`'s elements in html5lib-tests' form, `depth` levels
    /// down (`tree_dump`); false when `e` is no inline SVG.
    pub(super) fn dump_svg(&self, e: u16, depth: usize, w: &mut Dump) -> bool {
        let el = &self.els[e as usize];
        if el.pic == NO || self.pics[el.pic as usize].src.n == 0 {
            return false;
        }
        let src = self.pics[el.pic as usize].src;
        let m = &self.mem[..(src.s + src.n) as usize];
        w.line(depth);
        w.put(b"<svg svg>\n");
        // The SVG's own attributes, as the HTML tokenizer read them.
        let mut list = [(0usize, 0usize, 0usize, 0usize); ATTRS];
        let mut n = 0;
        for a in &self.attrs[el.attrs as usize..(el.attrs + el.nattr) as usize] {
            if n < list.len() {
                list[n] = (
                    a.name.s as usize,
                    (a.name.s + a.name.n) as usize,
                    a.val.s as usize,
                    (a.val.s + a.val.n) as usize,
                );
                n += 1;
            }
        }
        self.dump_attrs(fixed::at(&list, ..n), false, false, depth + 1, w);
        let mut z = match token(m, src.s as usize) {
            Tok::Start(.., next) => next,
            _ => return true,
        };
        let mut open = Open::new();
        // HTML elements inside a `title` or `desc` (`svg_span` admits).
        let mut html = Open::new();
        html.depth = 0;
        let mut text = false;
        loop {
            let d = depth + open.depth + html.depth;
            let close_text = |w: &mut Dump, text: &mut bool| {
                if *text {
                    w.put(b"\"\n");
                    *text = false;
                }
            };
            match token(m, z) {
                Tok::Eof => {
                    close_text(w, &mut text);
                    return true;
                }
                Tok::Skip(k) => z = k,
                Tok::Text(k) | Tok::Cdata(_, _, k) => {
                    let (a, b, raw) = match token(m, z) {
                        Tok::Cdata(a, b, _) => (a, b, true),
                        _ => (z, k, false),
                    };
                    if a < b {
                        if !text {
                            w.line(d);
                            w.put(b"\"");
                            text = true;
                        }
                        // HTML's rules for text in an integration point
                        // drop a NUL; foreign content's make it U+FFFD.
                        let drop =
                            !raw && (html.depth > 0 || integration(open.name(open.depth - 1)));
                        self.dump_chars(fixed::at(m, a..b), raw, false, drop, w);
                    }
                    z = k;
                }
                Tok::Start(a, b, aa, ab, empty, k)
                    if html.depth > 0 || integration(open.name(open.depth - 1)) =>
                {
                    close_text(w, &mut text);
                    w.line(d);
                    w.put(b"<");
                    for &c in fixed::at(m, a..b) {
                        w.put(&[lower(c)]);
                    }
                    w.put(b">\n");
                    let mut n = 0;
                    each_attr(fixed::at(m, aa..ab), |name, val| {
                        if n < list.len() {
                            list[n] = (aa + name.0, aa + name.1, aa + val.0, aa + val.1);
                            n += 1;
                        }
                    });
                    self.dump_attrs(fixed::at(&list, ..n), true, true, d + 1, w);
                    if !empty && !html.push(fixed::at(m, a..b)) {
                        return true;
                    }
                    z = k;
                }
                Tok::End(_, _, k) if html.depth > 0 => {
                    close_text(w, &mut text);
                    html.depth -= 1;
                    z = k;
                }
                Tok::Start(a, b, aa, ab, empty, k) => {
                    let z0 = z;
                    close_text(w, &mut text);
                    w.line(d);
                    w.put(b"<svg ");
                    let mut lb = [0u8; NAME];
                    w.put(svg_tag_name(fixed::at(m, a..b), &mut lb));
                    w.put(b">\n");
                    let mut n = 0;
                    each_attr(fixed::at(m, aa..ab), |name, val| {
                        if n < list.len() {
                            list[n] = (aa + name.0, aa + name.1, aa + val.0, aa + val.1);
                            n += 1;
                        }
                    });
                    self.dump_attrs(fixed::at(&list, ..n), true, false, d + 1, w);
                    if !empty && !open.push(fixed::at(m, a..b)) {
                        return true;
                    }
                    z = k;
                    // A `foreignObject`'s HTML: the elements built there.
                    if let Some(f) = self.fos[..self.nfos].iter().find(|f| f.at as usize == z0) {
                        let mut c = self.els[f.el as usize].dfirst;
                        while c != NO {
                            if !self.els[c as usize].anon {
                                self.dump_el(c, d + 1, w);
                                c = self.els[c as usize].dnext;
                                continue;
                            }
                            w.line(d + 1);
                            w.put(b"\"");
                            while c != NO && self.els[c as usize].anon {
                                w.put(self.bytes(self.els[c as usize].text));
                                c = self.els[c as usize].dnext;
                            }
                            w.put(b"\"\n");
                        }
                        z = svg::fo_close(m, k);
                    }
                }
                Tok::End(a, b, k) => {
                    close_text(w, &mut text);
                    match open.find(fixed::at(m, a..b)) {
                        Some(0) => return true,
                        Some(j) => open.depth = j,
                        None => {}
                    }
                    z = k;
                }
            }
        }
    }

    /// Text `s`, character references decoded unless `raw`, NUL as
    /// U+FFFD (foreign content's) or dropped (`drop`, HTML's), into the
    /// dump. Newlines were made LF before tokenizing (`input.rs`).
    fn dump_chars(&self, s: &[u8], raw: bool, attr: bool, drop: bool, w: &mut Dump) {
        let mut i = 0;
        while i < s.len() {
            if !raw && s[i] == b'&' {
                if let Some((used, cp, second)) =
                    entity::reference(fixed::at(s, i..), attr, &self.refs)
                {
                    for c in [cp, second] {
                        let mut enc = [0u8; 4];
                        let k = if c == 0 { 0 } else { utf8(c, &mut enc) };
                        w.put(fixed::at(&enc, ..k));
                    }
                    i += used;
                    continue;
                }
            }
            if s[i] == 0 {
                if !drop {
                    w.put("\u{FFFD}".as_bytes());
                }
            } else {
                w.put(fixed::at(s, i..i + 1));
            }
            i += 1;
        }
    }

    /// Attributes (name and value spans of `mem`), with HTML's names for
    /// them on SVG elements, sorted by name, the first of a name kept.
    /// `decode`: the values are as written (else decoded already).
    fn dump_attrs(
        &self,
        list: &[(usize, usize, usize, usize)],
        decode: bool,
        html: bool,
        depth: usize,
        w: &mut Dump,
    ) {
        let n = list.len();
        let name_of = |k: usize| &self.mem[list[k].0..list[k].1];
        let keep = |k: usize| !(0..k).any(|j| name_of(j).eq_ignore_ascii_case(name_of(k)));
        // Each pass takes the least name above the last one written; the
        // names are made again per pass, so any number of them sort.
        let (mut last, mut last_n, mut last_k) = ([0u8; 32], 0usize, usize::MAX);
        loop {
            let (mut best, mut best_n, mut best_k) = ([0u8; 32], 0usize, usize::MAX);
            for k in (0..n).filter(|&k| keep(k)) {
                let mut buf = [0u8; 32];
                let name = if html {
                    let n = name_of(k).len().min(32);
                    for (d, &c) in buf.iter_mut().zip(&name_of(k)[..n]) {
                        *d = lower(c);
                    }
                    fixed::at(&buf, ..n)
                } else {
                    svg_attr_name(name_of(k), &mut buf)
                };
                let key = (name, k);
                if last_k != usize::MAX && key <= (fixed::at(&last, ..last_n), last_k) {
                    continue;
                }
                if best_k == usize::MAX || key < (fixed::at(&best, ..best_n), best_k) {
                    fixed::put(&mut best, 0, name);
                    best_n = name.len();
                    best_k = k;
                }
            }
            if best_k == usize::MAX {
                break;
            }
            w.line(depth);
            w.put(fixed::at(&best, ..best_n));
            w.put(b"=\"");
            self.dump_chars(
                &self.mem[list[best_k].2..list[best_k].3],
                !decode,
                true,
                false,
                w,
            );
            w.put(b"\"\n");
            (last, last_n, last_k) = (best, best_n, best_k);
        }
    }
}

/// An SVG element's name as HTML has it (lowercased, then HTML's table of
/// SVG names in mixed case).
pub(super) fn svg_tag_name<'a>(name: &[u8], buf: &'a mut [u8; NAME]) -> &'a [u8] {
    let n = name.len().min(NAME);
    for (d, &c) in buf.iter_mut().zip(fixed::at(name, ..n)) {
        *d = lower(c);
    }
    if let Some(k) = (0..SVG_TAGS.ends.len()).find(|&k| {
        SVG_TAGS
            .get(k)
            .eq_ignore_ascii_case(fixed::at(&buf[..], ..n))
    }) {
        (*fixed::at_mut(&mut buf[..], ..n)).copy_from_slice(SVG_TAGS.get(k));
    }
    fixed::at(&buf[..], ..n)
}

/// An attribute's name on an SVG element as HTML has it: SVG's
/// mixed-case names, and a foreign attribute as its namespace and name.
fn svg_attr_name<'a>(name: &[u8], buf: &'a mut [u8; 32]) -> &'a [u8] {
    let n = name.len().min(32);
    for (d, &c) in buf.iter_mut().zip(fixed::at(name, ..n)) {
        *d = lower(c);
    }
    if let Some(k) =
        (0..SVG_ATTRS.ends.len()).find(|&k| SVG_ATTRS.get(k).eq_ignore_ascii_case(&buf[..n]))
    {
        buf[..n].copy_from_slice(SVG_ATTRS.get(k));
        return &buf[..n];
    }
    let l = &buf[..n];
    let foreign = words(b"xlink:actuate xlink:arcrole xlink:href xlink:role xlink:show xlink:title xlink:type xml:lang xml:space xmlns:xlink", l);
    if foreign {
        let mut p = 0;
        while p < n && buf[p] != b':' {
            p += 1;
        }
        buf[p] = b' ';
        return &buf[..n];
    }
    if l == b"xmlns" {
        buf[..11].copy_from_slice(b"xmlns xmlns");
        return &buf[..11];
    }
    &buf[..n]
}

// HTML's SVG element names in mixed case (§13.2.6.5).
fluxor_rt::name_table!(
    SVG_TAGS = [
        b"altGlyph",
        b"altGlyphDef",
        b"altGlyphItem",
        b"animateColor",
        b"animateMotion",
        b"animateTransform",
        b"clipPath",
        b"feBlend",
        b"feColorMatrix",
        b"feComponentTransfer",
        b"feComposite",
        b"feConvolveMatrix",
        b"feDiffuseLighting",
        b"feDisplacementMap",
        b"feDistantLight",
        b"feDropShadow",
        b"feFlood",
        b"feFuncA",
        b"feFuncB",
        b"feFuncG",
        b"feFuncR",
        b"feGaussianBlur",
        b"feImage",
        b"feMerge",
        b"feMergeNode",
        b"feMorphology",
        b"feOffset",
        b"fePointLight",
        b"feSpecularLighting",
        b"feSpotLight",
        b"feTile",
        b"feTurbulence",
        b"foreignObject",
        b"glyphRef",
        b"linearGradient",
        b"radialGradient",
        b"textPath",
    ]
);

// HTML's SVG attribute names in mixed case (§13.2.6.1, "adjust SVG
// attributes").
fluxor_rt::name_table!(
    SVG_ATTRS = [
        b"attributeName",
        b"attributeType",
        b"baseFrequency",
        b"baseProfile",
        b"calcMode",
        b"clipPathUnits",
        b"diffuseConstant",
        b"edgeMode",
        b"filterUnits",
        b"glyphRef",
        b"gradientTransform",
        b"gradientUnits",
        b"kernelMatrix",
        b"kernelUnitLength",
        b"keyPoints",
        b"keySplines",
        b"keyTimes",
        b"lengthAdjust",
        b"limitingConeAngle",
        b"markerHeight",
        b"markerUnits",
        b"markerWidth",
        b"maskContentUnits",
        b"maskUnits",
        b"numOctaves",
        b"pathLength",
        b"patternContentUnits",
        b"patternTransform",
        b"patternUnits",
        b"pointsAtX",
        b"pointsAtY",
        b"pointsAtZ",
        b"preserveAlpha",
        b"preserveAspectRatio",
        b"primitiveUnits",
        b"refX",
        b"refY",
        b"repeatCount",
        b"repeatDur",
        b"requiredExtensions",
        b"requiredFeatures",
        b"specularConstant",
        b"specularExponent",
        b"spreadMethod",
        b"startOffset",
        b"stdDeviation",
        b"stitchTiles",
        b"surfaceScale",
        b"systemLanguage",
        b"tableValues",
        b"targetX",
        b"targetY",
        b"textLength",
        b"viewBox",
        b"viewTarget",
        b"xChannelSelector",
        b"yChannelSelector",
        b"zoomAndPan",
    ]
);

/// A `foreignObject` of an inline SVG (`svg_fo.rs`): its element, the
/// `<svg>`'s, its tag, where its block is drawn, what its HTML inherits
/// from the SVG, and the picture drawn after it.
#[derive(Clone, Copy)]
pub(super) struct Fo {
    pub(super) el: u16,
    pub(super) svg: u16,
    pub(super) at: u32,
    pub(super) place: svg::FoPlace,
    pub(super) inh: svg::Inherit,
    /// Drawn through a matrix other than a translation by whole pixels.
    pub(super) turned: bool,
    pub(super) pic: u16,
    /// Why it is not laid out (`svg::fo_place`), if it is not.
    pub(super) bad: Option<(u32, &'static [u8])>,
}

impl C {
    /// The `foreignObject`s `fos` of the inline SVG `e` (its source `src`),
    /// as HTML builds them (an HTML integration point, §13.2.6.4): each an
    /// element holding the HTML its content is, styled as the reference browser lays it
    /// out (a block at its place, a stacking context clipping to its box:
    /// the UA sheet's `overflow: hidden` and zero margins, padding and
    /// borders), then a picture of what the SVG draws after it, over it.
    /// False when an error stops the parse.
    pub(super) fn html_in_fo(&mut self, e: u16, src: Span, fos: &FoSpans) -> bool {
        let stop = (src.s + src.n) as usize;
        let first = self.els[e as usize].pic;
        if first == NO {
            return false;
        }
        self.pics[first as usize].win = (src.s, fos.0[0].0 as u32);
        for k in 0..fos.1 {
            let (at, a, c) = *fixed::at(&fos.0[..], k);
            // Where it is drawn, else why not: refused where the pictures
            // are drawn (`fo_walk`), as the tree stands either way.
            let mut inh = svg::INHERIT0;
            let (place, bad) =
                match svg::fo_place(fixed::at(&self.mem, ..stop), src.s as usize, at, &mut inh) {
                    Ok(p) => (p, None),
                    Err(f) => (svg::FoPlace::default(), Some((f.at as u32, f.msg))),
                };
            if self.nfos == svg::MAX_FO {
                self.error(
                    at as u32,
                    msg!(b"more `foreignObject`s than an image holds (16)"),
                );
                return false;
            }
            // `width` or `height` 0 (or `auto`): not rendered. Drawn by a
            // translation by whole pixels, it is placed by its margins;
            // else through its matrix, from the `<svg>` box's
            // corner, as the reference browser draws its user space.
            let mut css = [0u8; 320];
            let mut n = 0;
            let mut put = |b: &[u8]| {
                fixed::put(&mut css, n, b);
                n += b.len();
            };
            let m = place.m;
            let [x, y, w, h] = place.b;
            let tx = m[0] * x + m[2] * y + m[4];
            let ty = m[1] * x + m[3] * y + m[5];
            let whole = |v: f64| v == (v as i64) as f64;
            let turned = !(m[..4] == [1.0, 0.0, 0.0, 1.0] && whole(tx) && whole(ty));
            if w > 0.0 && h > 0.0 {
                put(b"display:block;position:absolute;z-index:0;overflow:hidden;padding:0;border:0;margin:");
                if !turned {
                    css_num(&mut put, ty, b"px 0 0 ");
                    css_num(&mut put, tx, b"px;width:");
                } else {
                    put(b"0;transform-origin:0 0;transform:matrix(");
                    for v in [m[0], m[1], m[2], m[3], tx] {
                        css_num(&mut put, v, b",");
                    }
                    css_num(&mut put, ty, b");width:");
                }
                css_num(&mut put, w, b"px;height:");
                css_num(&mut put, h, b"px");
            } else {
                put(b"display:none");
            }
            let s = self.ml as u32;
            self.push_mem(b"foreignobject");
            let fo = self.synth_el(Span { s, n: 13 }, e, at as u32, fixed::at(&css, ..n));
            if fo == NO {
                return false;
            }
            self.fos[self.nfos] = Fo {
                el: fo,
                svg: e,
                at: at as u32,
                place,
                inh,
                turned,
                pic: NO,
                bad,
            };
            self.nfos += 1;
            // Its content, as HTML builds it there: in body, with the
            // `foreignObject` the stack's bottom (HTML's scopes end there).
            let mut t = Tree {
                stack: [NO; MAX_DEPTH],
                depth: 1,
                mode: M_IN_BODY,
                head: NO,
            };
            t.stack[0] = fo;
            // The file's end closes what is open (no end tag: `c` is
            // where the SVG stops).
            match self.html_run(&mut t, a, c) {
                Some(j) if j == c && (t.depth == 1 || c >= stop) => {}
                Some(_) => {
                    self.error(c as u32, msg!(b"an HTML element open at a `foreignObject`'s end tag (which HTML then ignores) is not admitted: close it"));
                    return false;
                }
                None => return false,
            }
            // What the SVG draws after it.
            let s = self.ml as u32;
            self.push_mem(b"#svg");
            let pe = self.synth_el(
                Span { s, n: 4 },
                e,
                at as u32,
                b"display:block;position:absolute;margin:0;padding:0;border:0;width:auto;height:auto",
            );
            if pe == NO {
                return false;
            }
            self.add_pic(pe, src, Span::default(), false, at as u32);
            let p = self.els[pe as usize].pic;
            if p == NO {
                return false;
            }
            let next = if k + 1 < fos.1 {
                fixed::at(&fos.0[..], k + 1).0 as u32
            } else {
                u32::MAX
            };
            let pic = &mut self.pics[p as usize];
            pic.win = (at as u32, next);
            pic.after = true;
            self.fos[self.nfos - 1].pic = p;
        }
        true
    }

    /// An element the tree builder makes for what HTML does not write as
    /// one (`html_in_fo`), with a `style` attribute of `style`.
    fn synth_el(&mut self, tag: Span, parent: u16, pos: u32, style: &[u8]) -> u16 {
        let e = self.new_el(tag, parent, pos);
        if e == NO {
            return NO;
        }
        let a = self.ml as u32;
        if self.nattr >= MAX_ATTR
            || !(self.push_mem(b"style=\"") && self.push_mem(style) && self.push_mem(b"\""))
        {
            self.bounded = true;
            self.error(pos, msg!(b"too many attributes"));
            return NO;
        }
        self.els[e as usize].attrs = self.nattr as u16;
        self.els[e as usize].nattr = 1;
        self.attrs[self.nattr] = Attr {
            name: Span { s: a, n: 5 },
            val: Span {
                s: a + 7,
                n: style.len() as u32,
            },
            // What its declarations do wrong is the tag's.
            pos,
        };
        self.nattr += 1;
        e
    }
}

/// `v` in CSS's number syntax (to six decimals), then `tail`.
fn css_num(put: &mut impl FnMut(&[u8]), v: f64, tail: &[u8]) {
    let x = ((if v < 0.0 { -v } else { v }) * 1e6 + 0.5) as u64;
    if v < 0.0 && x != 0 {
        put(b"-");
    }
    let mut d = [0u8; 28];
    let mut m = d.len();
    let mut i = x / 1_000_000;
    loop {
        m -= 1;
        (*fixed::at_mut(&mut d[..], m)) = b'0' + (i % 10) as u8;
        i /= 10;
        if i == 0 {
            break;
        }
    }
    put(fixed::at(&d, m..));
    let mut frac = x % 1_000_000;
    if frac != 0 {
        let mut f = [b'.'; 7];
        for c in f[1..].iter_mut().rev() {
            *c = b'0' + (frac % 10) as u8;
            frac /= 10;
        }
        let n = f.iter().rposition(|&c| c != b'0').map_or(1, |p| p + 1);
        put(fixed::at(&f, ..n));
    }
    put(tail);
}

impl C {
    /// What each `foreignObject`'s HTML inherits from its SVG
    /// (`svg::fo_place`), after every `style` attribute: the
    /// `<svg>`'s presentation attributes as presentational hints of it
    /// (below every author rule, as the reference browser maps them), then the `g`s'
    /// around it and its own (presentation attributes and `style`
    /// properties) in order, as the object's own declarations (the deeper
    /// after, over the shallower), each located where it is written.
    pub(super) fn fo_inherit(&mut self) {
        for k in 0..self.nfos {
            let f = self.fos[k];
            if f.bad.is_some() {
                continue;
            }
            let first = self.fos[..k].iter().all(|g| g.svg != f.svg);
            for d in fixed::at(&f.inh.l, ..f.inh.n) {
                if d.level == 0 && !first {
                    continue;
                }
                let mut t = [0u8; 256];
                let (n, v) = (d.name.1 as usize, d.val.1 as usize);
                if n + v + 3 > t.len() {
                    self.error(
                        d.pos,
                        msg!(b"a value too long for Prism to pass to a `foreignObject`'s HTML"),
                    );
                    continue;
                }
                let mem = &self.mem;
                fixed::put(&mut t, 0, &mem[d.name.0 as usize..][..n]);
                (*fixed::at_mut(&mut t[..], n)) = b':';
                fixed::put(&mut t, n + 1, &mem[d.val.0 as usize..][..v]);
                let mut end = n + 1 + v;
                if d.px {
                    fixed::put(&mut t, end, b"px");
                    end += 2;
                }
                let el = if d.level == 0 { f.svg } else { f.el };
                self.owner_rule(el, fixed::at(&t, ..end), d.level == 0, d.pos);
            }
            // An `<svg>` in its HTML would inherit what the SVG's shapes
            // read (`fill`, `stroke`, ...), which HTML here does not hold.
            let nested = (0..self.nel as u16).any(|e| {
                let mut a = self.els[e as usize].parent;
                while a != NO && a != f.el {
                    a = self.els[a as usize].parent;
                }
                a == f.el && self.tag_is(e, b"svg")
            });
            if f.inh.paint != u32::MAX && nested {
                self.error(
                    f.inh.paint,
                    msg!(b"an SVG paint or text property (`fill`, `stroke`, `text-anchor`, ...) around a `foreignObject` holding an `<svg>`, which would inherit it, is not passed to that `<svg>` by Prism yet"),
                );
            }
        }
    }
}

impl C {
    /// Before picture `k` of `<svg>` `e` (its box `css`, CSS px) is
    /// walked: what it draws of the source, and its `foreignObject`s.
    pub(super) fn fo_walk(&mut self, k: usize, e: u16, css: (f64, f64)) {
        let p = self.pics[k];
        if !p.after && p.win.1 != 0 && !self.fo_fixed_size(e) {
            self.error(
                self.els[e as usize].pos,
                msg!(b"an `<svg>` holding a `foreignObject` as a grid item, or a flex item that may shrink, grow or stretch (not `flex: none` and aligned) or has size limits, is not laid out by Prism yet"),
            );
        }
        self.svg.win = (p.win.0 as usize, p.win.1 as usize);
        self.svg.fo_css = css;
        self.svg.fo_seen = 0;
        self.svg.nfo_want = 0;
        for i in 0..self.nfos {
            let f = self.fos[i];
            if f.svg != e {
                continue;
            }
            self.svg.fo_want[self.svg.nfo_want] = (f.at as usize, f.place);
            self.svg.nfo_want += 1;
            // Its block as its `style` sets it (its matrix its own),
            // which only a rule marked `!important` overrides (the UA sheet's zero margins, padding
            // and borders are `!important` in the reference browser).
            let el = self.els[f.el as usize];
            let shown = f.place.b[2] > 0.0 && f.place.b[3] > 0.0;
            let plain = el.st_pad == [0; 4]
                && el.st_border == [0; 4]
                && el.st_position == P_ABSOLUTE
                && el.bg_fill == 0
                && !el.any_gradient
                && !el.any_bg_image
                && el.any_fx & !(EF_TRANSFORM | EF_ORIGIN) == 0;
            // Fixed and sticky boxes inside: the reference browser's object is their
            // containing block, Prism's viewport would be.
            let pinned = (0..self.nel).find(|&d| {
                let mut a = self.els[d].parent;
                while a != NO && a != f.el {
                    a = self.els[a as usize].parent;
                }
                a == f.el && matches!(self.els[d].st_position, P_FIXED | P_STICKY)
            });
            // Through a matrix the renderer draws boxes alone.
            let glyphs = (0..self.nel).find(|&d| {
                let el = self.els[d];
                let mut a = el.parent;
                while a != NO && a != f.el {
                    a = self.els[a as usize].parent;
                }
                let text = el.has_text && self.bytes(el.text).iter().any(|&c| !is_space(c));
                let drawn = words(b"img svg video audio canvas iframe object embed input button select textarea li", self.bytes(el.tag));
                f.turned && a == f.el && (text || el.pic != NO || !el.anon && drawn)
            });
            if let Some((at, why)) = f.bad.filter(|_| !p.after) {
                self.error(at, why);
            } else if let Some(d) = pinned.filter(|_| !p.after) {
                self.error(
                    self.els[d].pos,
                    msg!(b"a fixed or sticky box inside a `foreignObject` is not laid out by Prism yet"),
                );
            } else if let Some(d) = glyphs.filter(|_| !p.after) {
                self.error(
                    self.els[d].pos,
                    msg!(b"text or a replaced element in a `foreignObject` under a scale, a rotation or a skew is not drawn by Prism yet (no glyphs or images through a matrix)"),
                );
            } else if !p.after && self.profile.id == profile::PANEL.id {
                self.error(
                    f.at,
                    msg!(b"the `panel` profile does not lay out a `foreignObject` (its session paints no boxes inside a picture)"),
                );
            } else if !p.after && shown && !plain {
                self.error(
                    f.at,
                    msg!(b"a rule marked `!important` giving a `foreignObject` a box of its own (padding, borders, a background, effects) is not applied by Prism"),
                );
            }
        }
    }

    /// Whether the `<svg>` `e` is laid out at the size its picture is
    /// drawn at, whatever holds it: blocks and lines keep a replaced
    /// box's size; a flex item keeps it only with `flex: none`, aligned,
    /// and no limits (its padding and borders around it, as the reference browser's);
    /// a grid item is stretched.
    /// Whether flex item `e` (of `lp`) is aligned without stretching:
    /// every `align-self` on it, or with none every `align-items` on `lp`,
    /// a value other than `stretch` and `normal`, none of it conditional.
    fn fo_unstretched(&mut self, e: u16, lp: u16) -> bool {
        let mut ms = [Match {
            spec: 0,
            order: 0,
            rule: 0,
            cond: Cond::True,
        }; MAX_MATCH];
        for item in [true, false] {
            let (el, prop): (u16, &[u8]) = if item {
                (e, b"align-self")
            } else {
                (lp, b"align-items")
            };
            let n = self.matches(el, &mut ms);
            let mut any = false;
            for m in fixed::at(&ms, ..n) {
                let rule = self.rules[m.rule as usize];
                for d in rule.decl..rule.decl + rule.ndecl {
                    let decl = self.decls[d as usize];
                    if self.bytes(decl.prop) != prop {
                        continue;
                    }
                    let v = self.bytes(decl.val);
                    if m.cond != Cond::True || matches!(as_word(v), "stretch" | "normal") {
                        return false;
                    }
                    any |= v != b"auto";
                }
            }
            if any {
                return true;
            }
        }
        false
    }

    fn fo_fixed_size(&mut self, e: u16) -> bool {
        let lp = self.layout_parent(e);
        if lp == NO {
            return true;
        }
        let d = self.layout_of(lp).display;
        let el = self.els[e as usize];
        let limits = |p: &[u8]| {
            words(b"min-width max-width min-height max-height min-inline-size max-inline-size min-block-size max-block-size", p)
        };
        match d {
            D_GRID => false,
            D_FLEX => {
                el.st_shrink == 0
                    && el.st_grow == 0
                    && !self.sets_any(e, limits)
                    && self.fo_unstretched(e, lp)
            }
            _ => true,
        }
    }

    /// After picture `k` is walked with no error past `errors`: the
    /// `foreignObject` it is drawn over was met where it is drawn, else
    /// its block would show what the reference browser does not.
    pub(super) fn fo_drawn(&mut self, k: usize, errors: u32) {
        if self.errors != errors || !self.pics[k].after {
            return;
        }
        let Some(f) = self.fos[..self.nfos].iter().find(|f| f.pic == k as u16) else {
            return;
        };
        let at = f.at;
        let j = self.svg.fo_want[..self.svg.nfo_want]
            .iter()
            .position(|w| w.0 == at as usize)
            .unwrap_or(0);
        if self.svg.fo_seen & (1 << j) == 0 {
            self.error(
                at,
                msg!(b"a `foreignObject` its SVG does not draw where it is (inside `defs`, a `switch`, a hidden or unused element) is not laid out by Prism yet"),
            );
        }
    }
}
