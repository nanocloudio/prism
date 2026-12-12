//! SVG documents: the SVG front end.
//!
//! A file whose root element is `<svg>` in the SVG namespace is an SVG
//! document, not HTML ([`Front::sniff`]: by its content; by a `.svg` name
//! only where the content says nothing). It is parsed as XML (`xml.rs`):
//! namespaces and prefixes, the entities its internal subset declares,
//! CDATA, case-sensitive names, and well-formedness errors that are fatal,
//! each with its line and column. No HTML user-agent stylesheet and no
//! quirks apply. The document's own CSS does: `<style>` elements (type
//! `text/css`) and `<?xml-stylesheet?>` sheets in the prolog, matched on its
//! elements (type, universal, class, id and attribute selectors, `:root`,
//! `:first-child`, `:last-child`, `:only-child`, and the four combinators),
//! with presentation attributes at their place in the cascade (author
//! level, specificity 0, before every sheet), `style` attributes after the
//! sheets, and `!important`.
//!
//! The front end stops at the compiler: it lowers the
//! document to a page the HTML front end already compiles. The page's
//! canvas is transparent and its body is the viewport with no margin. It
//! holds the root `<svg>` as one picture, clipped to the root's box, at
//! the size the root takes in the viewport: its `width` and `height`
//! (100% by default) against the viewport the build gives (the driver's
//! `viewport`; without one, the root's own size, else its `viewBox`'s,
//! else 300 x 150, as a rasterising tool chooses its surface). `viewBox`
//! and `preserveAspectRatio` map the drawing into it. Each element of the
//! picture carries its cascaded properties as presentation attributes, so
//! `svg.rs` draws it as it draws inline SVG, with the same geometry,
//! painting and refusals, and the session draws it unchanged: as paths at
//! any size where a path can draw it (`SHARP_RUNTIME`; a ratio past the
//! baking canvas, 512 device pixels a side, is left to the paths), else
//! baked (a root past the canvas refused there). The root's box is the
//! canvas's top left corner (`C::svg_doc`), so a shape passing its top or
//! left edge still draws as paths.
//!
//! Elements that never draw by themselves (`title`, `desc`, `metadata`,
//! `defs`, `symbol`, filters, `view`) and elements in other namespaces
//! (WPT's `<html:link>`) are left out: whatever references one is refused
//! where the reference is (`use`, `filter`, ...), so leaving them out
//! changes nothing that is drawn. Paint servers, clip paths, masks and
//! markers are written wherever they are (inside a `defs` where an
//! ancestor is left out), with what they hold, for the `url(#...)` that
//! names one to find; what `use` names, likewise.
//!
//! Every diagnostic names the SVG document, or the stylesheet, and the
//! line and column (in characters) there: the compiler maps its
//! diagnostics on the lowered page back through the table `emit` records
//! ([`Front::write_map`], `front_page.rs`).
//!
//! It runs in `prism_svgdoc`, the module in front of the compiler
//! (`mod.rs`), which hands the page on: the compiler links none of it.

use super::front_page;
use super::word::as_word;
use super::xml::{self, Event, Fault, Parser, Store};
use super::C;

/// The SVG namespace.
pub const SVG_NS: &[u8] = b"http://www.w3.org/2000/svg";
/// The XLink namespace: `xlink:href` on `<use>`.
const XLINK_NS: &[u8] = b"http://www.w3.org/1999/xlink";

/// The largest SVG document, decoded to UTF-8.
pub const MAX_DOC: usize = 64 * 1024;
const DTD: usize = 16 * 1024;
const TEXT: usize = 64 * 1024;
const NAMES: usize = 4 * 1024;
const ARENA: usize = 96 * 1024;
const MAX_ELS: usize = 1024;
const MAX_ATTS: usize = 4096;
/// Stylesheet text: `<style>` contents and the linked sheets.
pub const CSS: usize = 48 * 1024;
/// Sheets: `<style>` elements, `<?xml-stylesheet?>` links and a restyle.
pub const MAX_SHEETS: usize = front_page::MAX_NAMES - 1;
const MAX_RULES: usize = 512;
const MAX_SELS: usize = 1024;
const MAX_COMPS: usize = 2048;
const MAX_SIMPLES: usize = 4096;
const MAX_DECLS: usize = 2048;
/// Compound selectors one complex selector chains.
const MAX_CHAIN: usize = 16;
/// Declarations that reach one element (attributes, rules, `style`).
const MAX_CAND: usize = 128;
/// The page, its map, and the longest file name: what the compiler takes.
const OUT: usize = front_page::PAGE_MAX;
const MAX_MAP: usize = front_page::MAX_MAP;
const PATH: usize = front_page::NAME_MAX;
const NO: u16 = u16::MAX;
/// A diagnostic names a file by its whole name, as the compiler's own do.
const NAME_SHOWN: usize = front_page::NAME_SHOWN;

/// Properties `svg.rs` reads (or refuses) as presentation attributes.
const P_DRAW: &[u8] = b"fill,stroke,color,fill-opacity,stroke-opacity,opacity,stroke-width,\
fill-rule,stroke-linecap,stroke-linejoin,stroke-miterlimit,display,visibility,transform,\
stroke-dasharray,clip-path,mask,filter,marker,marker-start,marker-mid,marker-end,\
paint-order,vector-effect,mix-blend-mode,isolation,overflow,stop-color,stop-opacity,\
clip-rule,mask-type,stroke-dashoffset";
/// Geometry properties (SVG 2): attributes `svg.rs` reads per element.
const P_GEOM: &[u8] = b"x,y,width,height,cx,cy,r,rx,ry,d";
/// Properties that change nothing `svg.rs` admits: text and font
/// properties (`text` is refused), gradient stops and filter lights
/// (refused where referenced), hints, interaction, and the dash offset of
/// a dash array that is refused. Accepted and dropped.
const P_NONE: &[u8] = b"font,font-family,font-size,font-size-adjust,font-stretch,font-style,\
font-variant,font-weight,font-kerning,font-feature-settings,letter-spacing,word-spacing,\
text-anchor,text-decoration,text-rendering,dominant-baseline,alignment-baseline,\
baseline-shift,direction,unicode-bidi,writing-mode,glyph-orientation-horizontal,\
glyph-orientation-vertical,kerning,flood-color,flood-opacity,\
lighting-color,color-interpolation,color-interpolation-filters,color-rendering,\
color-profile,image-rendering,pointer-events,cursor,\
enable-background,white-space,line-height,text-overflow,user-select,inline-size,\
shape-inside,shape-subtract,shape-padding,shape-margin,text-decoration-line,\
text-decoration-style,text-decoration-color,font-variant-ligatures,font-variant-caps,\
font-variant-numeric,font-variant-east-asian,font-optical-sizing,font-synthesis,\
text-orientation";
/// Properties of inherited value: `inherit` is what `svg.rs` does anyway.
const P_INHERITED: &[u8] = b"fill,stroke,color,fill-opacity,stroke-opacity,stroke-width,\
fill-rule,stroke-linecap,stroke-linejoin,stroke-miterlimit,visibility,paint-order,clip-rule,\
stroke-dasharray,stroke-dashoffset,marker-start,marker-mid,marker-end";
/// Elements that never draw by themselves: left out with what they hold.
const NO_DRAW: &[u8] = b"title,desc,metadata,defs,symbol,filter,view,style";
/// Elements that draw only where a property names them (paint servers,
/// clip paths, masks, markers): written with what they hold wherever they
/// are, for `svg.rs` to find.
const SERVERS: &[u8] = b"linearGradient,radialGradient,pattern,clipPath,mask,marker";

/// Content in a `foreignObject`, which an inline SVG's HTML front end
/// builds and this one does not.
const HTML_IN_FO: &[u8] =
    b"content in an SVG document's `foreignObject` (HTML a browser lays out there) is not laid out by Prism yet";

/// What a shadow tree's clone (`El::clone`) adds to its root's `id`.
const CLONE_ID: &[u8] = b"__prism-use-clone";

/// The canvas when the root sets no background: transparent,
/// white where a consumer cannot hold alpha.
const CANVAS: &[u8] = b"#ffffff00";

fn listed(list: &[u8], name: &[u8]) -> bool {
    list.split(|&c| c == b',').any(|w| w == name)
}

/// Whether `b` holds `c` (a loop: `<[u8]>::contains` calls `memchr`,
/// which a PIC module does not link).
fn holds(b: &[u8], c: u8) -> bool {
    for &x in b {
        if x == c {
            return true;
        }
    }
    false
}

fn is_ws(c: u8) -> bool {
    matches!(c, b' ' | b'\t' | b'\n' | b'\r' | b'\x0c')
}

fn trim(mut s: &[u8]) -> &[u8] {
    while let [c, r @ ..] = s {
        if !is_ws(*c) {
            break;
        }
        s = r;
    }
    while let [r @ .., c] = s {
        if !is_ws(*c) {
            break;
        }
        s = r;
    }
    s
}

/// A run of bytes of one of the front end's buffers.
#[derive(Clone, Copy, Default)]
struct Sp {
    a: u32,
    n: u32,
}

/// A value's bytes: the stylesheet text (`buf` 0) or the arena (1).
#[derive(Clone, Copy, Default)]
struct Vs {
    buf: u8,
    a: u32,
    n: u32,
}

/// A place in a source: the document (`src` 0) or sheet `src - 1`'s own
/// file (a linked sheet or a restyle).
#[derive(Clone, Copy, Default)]
struct Loc {
    src: u8,
    at: u32,
}

const NS_SVG: u8 = 1;
const NS_OTHER: u8 = 2;

#[derive(Clone, Copy)]
struct El {
    /// Its local name (arena).
    name: Sp,
    ns: u8,
    parent: u16,
    prev: u16,
    next: u16,
    last: u16,
    /// Where its tag is in the document.
    pos: u32,
    att0: u16,
    natt: u16,
    /// Left out of the picture, with everything it holds.
    out: bool,
    /// Left out for what it is, whatever holds it: another namespace, a
    /// `requiredExtensions`, an element that never draws.
    own_out: bool,
    /// A `<use>` names it: the root of a use-element shadow tree.
    inst: bool,
    /// An `<mpath>` names it: written wherever it is, with its id.
    path: bool,
    /// The selectors style something it holds differently in its shadow
    /// tree than where it is written: its shadow tree is written as a
    /// clone of its own (`tree`), which each `use` naming it names.
    clone: bool,
    /// How it is written to the page: not (`EMIT_NONE`), as itself, or as
    /// an empty `<defs>` that holds what a `use` names (`EMIT_WRAP`).
    emit: u8,
}

const EMIT_NONE: u8 = 0;
const EMIT_SELF: u8 = 1;
const EMIT_WRAP: u8 = 2;

const EL0: El = El {
    name: Sp { a: 0, n: 0 },
    ns: 0,
    parent: NO,
    prev: NO,
    next: NO,
    last: NO,
    pos: 0,
    att0: 0,
    natt: 0,
    out: false,
    own_out: false,
    inst: false,
    path: false,
    clone: false,
    emit: EMIT_NONE,
};

/// An attribute in no namespace: its local name and value (arena), where
/// its name is, and where its value starts when the value is the source's
/// bytes as written (else `u32::MAX`).
#[derive(Clone, Copy, Default)]
struct Att {
    name: Sp,
    val: Sp,
    pos: u32,
    vpos: u32,
}

/// A stylesheet: its text (`css`), where that text came from, and whether
/// each of its bytes is at the same offset in its source (else every
/// place in it is `fixed`).
#[derive(Clone, Copy, Default)]
struct Sheet {
    text: Sp,
    src: u8,
    base: u32,
    mapped: bool,
    fixed: u32,
    /// A link still to read (its `href` in the arena), or one read.
    link: bool,
    loaded: bool,
    href: Sp,
}

const S_TYPE: u8 = 0;
const S_ANY: u8 = 1;
const S_CLASS: u8 = 2;
const S_ID: u8 = 3;
const S_ATTR: u8 = 4;
const S_ROOT: u8 = 5;
const S_FIRST: u8 = 6;
const S_LAST: u8 = 7;
const S_ONLY: u8 = 8;

/// Attribute selector operators.
const A_HAS: u8 = 0;
const A_EQ: u8 = 1;
const A_WORD: u8 = 2;
const A_DASH: u8 = 3;
const A_PREFIX: u8 = 4;
const A_SUFFIX: u8 = 5;
const A_SUB: u8 = 6;

#[derive(Clone, Copy, Default)]
struct Simple {
    kind: u8,
    op: u8,
    name: Sp,
    val: Sp,
}

const C_NONE: u8 = 0;
const C_DESC: u8 = 1;
const C_CHILD: u8 = 2;
const C_NEXT: u8 = 3;
const C_SIB: u8 = 4;

/// A compound selector and the combinator before it.
#[derive(Clone, Copy, Default)]
struct Comp {
    comb: u8,
    s0: u16,
    ns: u16,
    /// Matches no SVG element (a pseudo-element).
    never: bool,
}

#[derive(Clone, Copy, Default)]
struct Sel {
    c0: u16,
    nc: u16,
    spec: u32,
    rule: u16,
}

#[derive(Clone, Copy, Default)]
struct Rule {
    d0: u16,
    nd: u16,
}

#[derive(Clone, Copy, Default)]
struct Decl {
    prop: Sp,
    val: Sp,
    imp: bool,
    at: u32,
}

/// A declaration that reaches an element, and its place in the cascade.
#[derive(Clone, Copy, Default)]
struct Cand {
    prop: Vs,
    val: Vs,
    key: u64,
    loc: Loc,
}

/// A refusal: where, why, and the bytes it names (arena or css, or none).
#[derive(Clone, Copy)]
struct Refusal {
    loc: Loc,
    msg: &'static [u8],
    detail: Vs,
}

/// A refusal of scope (a capacity), not of meaning.
const BOUND: &[u8] = b"the SVG document holds more than Prism's SVG front end does";

/// The SVG front end's state: the document, its tree and sheets, and the
/// page it is lowered to. All-zero is a valid (inactive) state.
pub struct Front {
    /// The input is an SVG document (set once it is sniffed as one).
    pub active: bool,
    name: [u8; PATH],
    name_len: usize,
    doc: [u8; MAX_DOC],
    doc_len: usize,
    encoding: u8,
    /// What made the document unreadable before parsing (decoding), its
    /// line and column.
    early: Option<&'static [u8]>,
    early_at: (u32, u32),
    early_bound: bool,
    dtd: [u8; DTD],
    text: [u8; TEXT],
    names: [u8; NAMES],
    entities: [xml::Entity; 64],
    attdefs: [xml::AttDef; 64],
    notations: [xml::NotationDef; 16],
    open: [xml::Open; 128],
    xattrs: [xml::AttrSlot; 128],
    bindings: [xml::Binding; 64],
    arena: [u8; ARENA],
    arena_len: usize,
    els: [El; MAX_ELS],
    nel: usize,
    atts: [Att; MAX_ATTS],
    natt: usize,
    css: [u8; CSS],
    css_len: usize,
    sheets: [Sheet; MAX_SHEETS],
    nsheet: usize,
    /// Each linked sheet's file name, for its diagnostics.
    paths: [[u8; PATH]; MAX_SHEETS],
    path_len: [usize; MAX_SHEETS],
    rules: [Rule; MAX_RULES],
    nrule: usize,
    sels: [Sel; MAX_SELS],
    nsel: usize,
    comps: [Comp; MAX_COMPS],
    ncomp: usize,
    simples: [Simple; MAX_SIMPLES],
    nsimple: usize,
    decls: [Decl; MAX_DECLS],
    ndecl: usize,
    cands: [Cand; MAX_CAND],
    out: [u8; OUT],
    out_len: usize,
    map_at: [u32; MAX_MAP],
    map_loc: [Loc; MAX_MAP],
    nmap: usize,
    over: bool,
    /// Selectors match in the use-element shadow tree rooted at element
    /// `shadow - 1` (0: in the document): that element has no parent and
    /// no siblings, and is not the root (SVG 2 §5.6.4).
    shadow: u16,
    /// The shadow tree being written as a clone (`El::clone`): its root
    /// `cloning - 1` (0: none).
    cloning: u16,
    /// The element being written is a `use` (1) or a `symbol` (2), whose
    /// `width` and `height` are attributes, not properties.
    kind: u8,
}

const KIND_USE: u8 = 1;
const KIND_SYMBOL: u8 = 2;
/// An `<svg>` inside the root: a viewport that clips, as a `symbol`'s.
const KIND_SVG: u8 = 3;
/// A `<marker>`: a viewport that clips too.
const KIND_MARKER: u8 = 4;

impl Front {
    /// Forget the last document.
    pub fn reset(&mut self) {
        self.active = false;
        self.name_len = 0;
        self.doc_len = 0;
        self.early = None;
        self.early_bound = false;
        self.arena_len = 0;
        self.nel = 0;
        self.natt = 0;
        self.css_len = 0;
        self.nsheet = 0;
        self.nrule = 0;
        self.nsel = 0;
        self.ncomp = 0;
        self.nsimple = 0;
        self.ndecl = 0;
        self.out_len = 0;
        self.nmap = 0;
        self.over = false;
    }

    // --- Sniffing -------------------------------------------------------------

    /// Whether the file `name` holding `raw` is an SVG document: its root
    /// element is `svg` in the SVG namespace; or, where its content does not
    /// say (not XML up to a root element), its name ends `.svg` and it does
    /// not start as HTML does. A `.html` or `.htm` name is HTML whatever it
    /// holds, the type a file system gives it (an `.svg` holding HTML is
    /// HTML).
    pub fn sniff(&mut self, name: &[u8], raw: &[u8]) -> bool {
        let ends = |ext: &[u8]| {
            name.len() > ext.len() && name[name.len() - ext.len()..].eq_ignore_ascii_case(ext)
        };
        if ends(b".html") || ends(b".htm") {
            return false;
        }
        let svg_name = ends(b".svg");
        let mut i = 0;
        if raw.starts_with(&[0xEF, 0xBB, 0xBF]) {
            i = 3;
        }
        while i < raw.len() && is_ws(raw[i]) {
            i += 1;
        }
        let rest = &raw[i..];
        let html = |sig: &[u8]| {
            rest.len() > sig.len()
                && rest[..sig.len()].eq_ignore_ascii_case(sig)
                && (is_ws(rest[sig.len()]) || rest[sig.len()] == b'>')
        };
        if html(b"<!doctype html") || html(b"<html") || html(b"<head") || html(b"<body") {
            return false;
        }
        match self.root_is_svg(raw) {
            Some(svg) => svg,
            None => svg_name,
        }
    }

    /// Whether the root element is `svg` in the SVG namespace; `None` when
    /// the document fails before its root.
    fn root_is_svg(&mut self, raw: &[u8]) -> Option<bool> {
        let Front {
            doc,
            dtd,
            text,
            names,
            entities,
            attdefs,
            notations,
            open,
            xattrs,
            bindings,
            ..
        } = self;
        let (d, encoding) = xml::decode(raw, doc).ok()?;
        let store = Store {
            dtd,
            text,
            names,
            entities,
            attdefs,
            notations,
            open,
            attrs: xattrs,
            bindings,
        };
        let opts = xml::Options {
            encoding,
            ..xml::Options::DEFAULT
        };
        let mut p = Parser::new(d, store, opts);
        loop {
            match p.next_event() {
                Ok(Some(Event::Start(el))) => {
                    return Some(
                        el.name.local == b"svg" && el.name.ns.is_some_and(|n| *n == *SVG_NS),
                    );
                }
                Ok(Some(_)) => {}
                _ => return None,
            }
        }
    }

    // --- Reading --------------------------------------------------------------

    /// Take the document `raw`, named `name`, as UTF-8.
    pub fn begin(&mut self, name: &[u8], raw: &[u8]) {
        self.reset();
        self.active = true;
        let n = name.len().min(PATH);
        self.name[..n].copy_from_slice(&name[..n]);
        self.name_len = n;
        let bom = if raw.starts_with(&[0xEF, 0xBB, 0xBF]) {
            3
        } else {
            0
        };
        match xml::decode(raw, &mut self.doc) {
            Ok((d, enc)) => {
                let len = d.len();
                self.encoding = match enc {
                    xml::Encoding::Utf8 => 0,
                    xml::Encoding::Utf16Le => 1,
                    xml::Encoding::Utf16Be => 2,
                    xml::Encoding::Single => 3,
                };
                if enc == xml::Encoding::Utf8 {
                    // The decoder returned the input itself.
                    let body = &raw[bom..];
                    if body.len() > MAX_DOC {
                        self.early =
                            Some(b"the SVG document is larger than Prism's SVG front end holds");
                        self.early_at = (1, 1);
                        self.early_bound = true;
                        return;
                    }
                    self.doc[..body.len()].copy_from_slice(body);
                    self.doc_len = body.len();
                } else {
                    self.doc_len = len;
                }
            }
            Err(e) => {
                self.early = Some(e.msg);
                self.early_at = (e.line, e.column);
                self.early_bound = e.fault == Fault::Bound;
            }
        }
    }

    fn enc(&self) -> xml::Encoding {
        match self.encoding {
            1 => xml::Encoding::Utf16Le,
            2 => xml::Encoding::Utf16Be,
            3 => xml::Encoding::Single,
            _ => xml::Encoding::Utf8,
        }
    }

    fn arena(&self, s: Sp) -> &[u8] {
        &self.arena[s.a as usize..(s.a + s.n) as usize]
    }

    fn css_of(&self, s: Sp) -> &[u8] {
        &self.css[s.a as usize..(s.a + s.n) as usize]
    }

    fn vs(&self, v: Vs) -> &[u8] {
        let s = Sp { a: v.a, n: v.n };
        if v.buf == 0 {
            self.css_of(s)
        } else {
            self.arena(s)
        }
    }

    /// Parse the document into its tree and collect its sheets. False
    /// when it is refused (the errors in `c.diag`).
    pub fn parse(&mut self, c: &mut C) -> bool {
        if let Some(msg) = self.early {
            let (l, col) = self.early_at;
            self.line(c, b"", l, col, msg, &[]);
            c.bounded |= self.early_bound;
            return false;
        }
        match self.parse_tree() {
            Ok(()) => {}
            Err(Stop::Xml(e)) => {
                let m = e.msg;
                self.line(c, b"", e.line, e.column, m, &[]);
                c.bounded |= e.fault == Fault::Bound;
                return false;
            }
            Err(Stop::Refused(r)) => {
                self.refuse(c, r);
                return false;
            }
        }
        if self.over {
            self.refuse(
                c,
                Refusal {
                    loc: Loc::default(),
                    msg: BOUND,
                    detail: Vs::default(),
                },
            );
            c.bounded = true;
            return false;
        }
        true
    }

    fn parse_tree(&mut self) -> Result<(), Stop> {
        let enc = self.enc();
        let Front {
            doc,
            doc_len,
            dtd,
            text,
            names,
            entities,
            attdefs,
            notations,
            open,
            xattrs,
            bindings,
            arena,
            arena_len,
            els,
            nel,
            atts,
            natt,
            css,
            css_len,
            sheets,
            nsheet,
            over,
            ..
        } = self;
        let doc: &[u8] = &doc[..*doc_len];
        let store = Store {
            dtd,
            text,
            names,
            entities,
            attdefs,
            notations,
            open,
            attrs: xattrs,
            bindings,
        };
        let opts = xml::Options {
            encoding: enc,
            ..xml::Options::DEFAULT
        };
        let mut a = Arena {
            buf: arena,
            len: arena_len,
            over,
        };
        let mut p = Parser::new(doc, store, opts);
        let mut stack = [NO; 128];
        let mut depth = 0usize;
        let mut seen_root = false;
        // The `<style>` being read: its element, where its content starts in
        // the document (once known: the place the next event starts), and
        // where its text starts in `css`.
        let mut style: Option<(u16, usize, usize)> = None;
        // The `foreignObject` open (drawn), whose content Prism refuses.
        let mut fo = NO;
        let mut prev = 0;
        loop {
            if p.dropped_reference() {
                return Err(Stop::refused(
                    prev as u32,
                    b"an attribute value refers to an entity Prism does not read (external)",
                ));
            }
            // Where the next event starts (in the document; inside an
            // entity, where its reference ends).
            let before = p.position().min(doc.len());
            prev = before;
            if let Some((_, start, _)) = style.as_mut() {
                if *start == usize::MAX {
                    *start = before;
                }
            }
            let Some(ev) = p.next_event().map_err(Stop::Xml)? else {
                break;
            };
            match ev {
                Event::Pi { target, data } if !seen_root && target == b"xml-stylesheet" => {
                    let at = doc[before..]
                        .windows(2)
                        .position(|w| w == b"<?")
                        .map_or(before, |k| before + k) as u32;
                    let ty = xml::pseudo_attr(data, b"type");
                    let alternate = xml::pseudo_attr(data, b"alternate") == Some(&b"yes"[..]);
                    if ty.is_some_and(|t| !t.eq_ignore_ascii_case(b"text/css")) || alternate {
                        continue;
                    }
                    if let Some(m) = xml::pseudo_attr(data, b"media") {
                        if !media_all(m) {
                            return Err(Stop::refused(
                                at,
                                b"an `<?xml-stylesheet?>` for a medium Prism does not evaluate",
                            ));
                        }
                    }
                    let Some(href) = xml::pseudo_attr(data, b"href") else {
                        return Err(Stop::refused(at, b"an `<?xml-stylesheet?>` with no `href`"));
                    };
                    if *nsheet >= MAX_SHEETS {
                        *a.over = true;
                        continue;
                    }
                    let Some(h) = a.put(href) else { continue };
                    sheets[*nsheet] = Sheet {
                        src: (*nsheet + 1) as u8,
                        link: true,
                        href: h,
                        fixed: at,
                        ..Sheet::default()
                    };
                    *nsheet += 1;
                }
                Event::Skipped(_) => {
                    let at = doc[before..]
                        .iter()
                        .position(|&c| c == b'&')
                        .map_or(before, |k| before + k) as u32;
                    return Err(Stop::refused(
                        at,
                        b"a reference to an external entity, which Prism does not read",
                    ));
                }
                Event::Start(el) => {
                    seen_root = true;
                    if *nel >= MAX_ELS || depth >= stack.len() {
                        *a.over = true;
                        return Ok(());
                    }
                    let e = *nel;
                    *nel += 1;
                    let parent = if depth > 0 { stack[depth - 1] } else { NO };
                    let svg = el.name.ns.is_some_and(|n| *n == *SVG_NS);
                    let local = el.name.local;
                    let pos = el.at as u32;
                    if parent == fo && fo != NO {
                        return Err(Stop::refused(pos, HTML_IN_FO));
                    }
                    if svg && local == b"script" {
                        return Err(Stop::refused(
                            pos,
                            b"script in an SVG document is not run by Prism yet",
                        ));
                    }
                    if !svg && local == b"style" {
                        return Err(Stop::refused(pos, b"a `<style>` outside the SVG namespace in an SVG document is not applied by Prism"));
                    }
                    // An XHTML `<link>` stylesheet is read and applied, in
                    // tree order among the `<style>`s, as the reference browser does; an
                    // alternate or disabled one, or another type, is not.
                    let rel = |t: &[u8]| {
                        el.attr(None, b"rel").is_some_and(|r| {
                            r.split(|&c| is_ws(c)).any(|w| w.eq_ignore_ascii_case(t))
                        })
                    };
                    if el.name.ns == Some(&b"http://www.w3.org/1999/xhtml"[..])
                        && local == b"link"
                        && rel(b"stylesheet")
                        && !rel(b"alternate")
                        && el.attr(None, b"disabled").is_none()
                        && el
                            .attr(None, b"type")
                            .is_none_or(|t| t.is_empty() || t.eq_ignore_ascii_case(b"text/css"))
                    {
                        if let Some(href) = el.attr(None, b"href") {
                            if !el.attr(None, b"media").is_none_or(media_all) {
                                return Err(Stop::refused(
                                    pos,
                                    b"a `<link>` for a medium Prism does not evaluate",
                                ));
                            }
                            if *nsheet >= MAX_SHEETS {
                                *a.over = true;
                            } else if let Some(h) = a.put(href) {
                                sheets[*nsheet] = Sheet {
                                    src: (*nsheet + 1) as u8,
                                    link: true,
                                    href: h,
                                    fixed: pos,
                                    ..Sheet::default()
                                };
                                *nsheet += 1;
                            }
                        }
                    }
                    let name = a.put(local).unwrap_or_default();
                    let parent_out = parent != NO && els[parent as usize].out;
                    // Conditional processing (SVG 2 §5.8.2): Prism supports
                    // no extension, so a `requiredExtensions` is false and
                    // the element is not rendered; `systemLanguage` needs
                    // the user's languages, which Prism does not choose.
                    if svg && el.attr(None, b"systemLanguage").is_some() && !parent_out {
                        return Err(Stop::refused(
                            pos,
                            b"`systemLanguage` (the user's languages) is not evaluated by Prism yet",
                        ));
                    }
                    let ext = if svg {
                        el.attr(None, b"requiredExtensions")
                    } else {
                        None
                    };
                    // Browsers support the XHTML and MathML namespaces as
                    // extensions (`foreignObject` content), which Prism
                    // does not draw: not false there, so refused.
                    if !parent_out
                        && ext.is_some_and(|v| {
                            v.split(|&c| is_ws(c)).any(|w| {
                                w == b"http://www.w3.org/1999/xhtml"
                                    || w == b"http://www.w3.org/1998/Math/MathML"
                            })
                        })
                    {
                        return Err(Stop::refused(
                            pos,
                            b"`requiredExtensions` naming XHTML or MathML (content a browser draws in `foreignObject`) is not evaluated by Prism yet",
                        ));
                    }
                    let unsupported = ext.is_some();
                    let out = parent_out || !svg || unsupported || listed(NO_DRAW, local);
                    // `defs` and `symbol` hold what a `use` draws.
                    let own_out = !svg
                        || unsupported
                        || (listed(NO_DRAW, local) && local != b"defs" && local != b"symbol");
                    let att0 = *natt;
                    for at in el.attrs() {
                        // `xlink:href` (whatever its prefix) is kept as
                        // `xlink:href`; other namespaced attributes do
                        // nothing Prism draws.
                        let xlink_href =
                            at.name.ns.is_some_and(|n| *n == *XLINK_NS) && at.name.local == b"href";
                        if at.xmlns || (at.name.ns.is_some() && !xlink_href) {
                            continue;
                        }
                        if *natt >= MAX_ATTS {
                            *a.over = true;
                            break;
                        }
                        let (npos, vpos, raw_len) = attr_place(doc, el.at, at.name.raw);
                        let n = a
                            .put(if xlink_href {
                                &b"xlink:href"[..]
                            } else {
                                at.name.local
                            })
                            .unwrap_or_default();
                        let v = a.put(at.value).unwrap_or_default();
                        let vpos = if raw_len == Some(at.value.len()) {
                            vpos
                        } else {
                            u32::MAX
                        };
                        atts[*natt] = Att {
                            name: n,
                            val: v,
                            pos: npos.unwrap_or(pos),
                            vpos,
                        };
                        *natt += 1;
                    }
                    els[e] = El {
                        name,
                        ns: if svg { NS_SVG } else { NS_OTHER },
                        parent,
                        pos,
                        att0: att0 as u16,
                        natt: (*natt - att0) as u16,
                        out,
                        own_out,
                        ..EL0
                    };
                    if parent != NO {
                        let pl = els[parent as usize].last;
                        if pl != NO {
                            els[pl as usize].next = e as u16;
                            els[e].prev = pl;
                        }
                        els[parent as usize].last = e as u16;
                    }
                    stack[depth] = e as u16;
                    depth += 1;
                    if svg && local == b"foreignObject" && !out {
                        fo = e as u16;
                    }
                    if svg && local == b"text" && !parent_out {
                        // Its characters are not written to the page (only
                        // elements are): `svg.rs` draws text in an HTML
                        // page's `<svg>` and an SVG image, not here yet.
                        return Err(Stop::refused(
                            pos,
                            b"text in an SVG document is not drawn by Prism yet (in an HTML page's `<svg>` and an SVG image it is)",
                        ));
                    }
                    if svg && local == b"style" && !parent_out {
                        let ty = el.attr(None, b"type").map(trim);
                        if ty.is_none_or(|t| t.is_empty() || t.eq_ignore_ascii_case(b"text/css")) {
                            if let Some(m) = el.attr(None, b"media") {
                                if !media_all(m) {
                                    return Err(Stop::refused(
                                        pos,
                                        b"a `<style>` for a medium Prism does not evaluate",
                                    ));
                                }
                            }
                            style = Some((e as u16, usize::MAX, *css_len));
                        }
                    }
                }
                Event::Text(t) | Event::CData(t) => {
                    if fo != NO
                        && depth > 0
                        && stack[depth - 1] == fo
                        && !t.iter().all(|&c| is_ws(c))
                    {
                        return Err(Stop::refused(
                            p.position().min(doc.len()) as u32,
                            HTML_IN_FO,
                        ));
                    }
                    if style.is_some() {
                        if *css_len + t.len() > CSS {
                            *a.over = true;
                        } else {
                            css[*css_len..*css_len + t.len()].copy_from_slice(t);
                            *css_len += t.len();
                        }
                    }
                }
                Event::End(_) => {
                    if depth == 0 {
                        continue;
                    }
                    depth -= 1;
                    let e = stack[depth];
                    if e == fo {
                        fo = NO;
                    }
                    if let Some((se, start, at)) = style {
                        if se == e {
                            style = None;
                            if *nsheet >= MAX_SHEETS {
                                *a.over = true;
                                continue;
                            }
                            // The content as written, when the parser read it
                            // from the document itself and it holds no
                            // reference: its places are then the source's.
                            let raw = (start <= before && doc[before..].starts_with(b"</"))
                                .then(|| &doc[start..before]);
                            let mut sheet = Sheet {
                                src: 0,
                                fixed: els[e as usize].pos,
                                ..Sheet::default()
                            };
                            match raw {
                                Some(raw) if !holds(raw, b'&') && at + raw.len() <= CSS => {
                                    css[at..at + raw.len()].copy_from_slice(raw);
                                    blank_markup(&mut css[at..at + raw.len()]);
                                    *css_len = at + raw.len();
                                    sheet.mapped = true;
                                    sheet.base = start as u32;
                                }
                                _ => {}
                            }
                            sheet.text = Sp {
                                a: at as u32,
                                n: (*css_len - at) as u32,
                            };
                            sheets[*nsheet] = sheet;
                            *nsheet += 1;
                        }
                    }
                }
                _ => {}
            }
        }
        if *nel == 0 {
            return Err(Stop::refused(0, b"an SVG document with no root element"));
        }
        let root = els[0];
        if root.ns != NS_SVG
            || &a.buf[root.name.a as usize..(root.name.a + root.name.n) as usize] != b"svg"
        {
            return Err(Stop::refused(
                root.pos,
                b"the root element of an SVG document is `<svg>` in the SVG namespace",
            ));
        }
        Ok(())
    }

    // --- Linked sheets --------------------------------------------------------

    /// How many sheets the document links (`<?xml-stylesheet?>`, XHTML
    /// `<link>`).
    pub fn links(&self) -> usize {
        self.sheets[..self.nsheet].iter().filter(|s| s.link).count()
    }

    fn link_index(&self, k: usize) -> Option<usize> {
        let mut seen = 0;
        for (i, s) in self.sheets[..self.nsheet].iter().enumerate() {
            if s.link {
                if seen == k {
                    return Some(i);
                }
                seen += 1;
            }
        }
        None
    }

    /// The `href` of the `k`th linked sheet.
    pub fn link_href(&self, k: usize) -> &[u8] {
        match self.link_index(k) {
            Some(i) => self.arena(self.sheets[i].href),
            None => &[],
        }
    }

    /// Room for the next sheet's text.
    pub fn css_room(&mut self) -> &mut [u8] {
        let at = self.css_len;
        &mut self.css[at..]
    }

    /// The `k`th linked sheet has been read into `css_room()`, `len`
    /// bytes, from the file `path`.
    pub fn link_loaded(&mut self, k: usize, len: usize, path: &[u8]) {
        let Some(i) = self.link_index(k) else { return };
        let at = self.css_len;
        let len = len.min(CSS - at);
        self.css_len += len;
        let s = &mut self.sheets[i];
        s.text = Sp {
            a: at as u32,
            n: len as u32,
        };
        s.loaded = true;
        s.mapped = true;
        s.base = 0;
        let src = s.src as usize - 1;
        let n = path.len().min(PATH);
        self.paths[src][..n].copy_from_slice(&path[..n]);
        self.path_len[src] = n;
    }

    /// The `k`th linked sheet cannot be read.
    pub fn link_failed(&mut self, c: &mut C, k: usize, msg: &'static [u8]) {
        let Some(i) = self.link_index(k) else { return };
        let s = self.sheets[i];
        self.refuse(
            c,
            Refusal {
                loc: Loc {
                    src: 0,
                    at: s.fixed,
                },
                msg,
                detail: Vs {
                    buf: 1,
                    a: s.href.a,
                    n: s.href.n,
                },
            },
        );
    }

    /// A restyle (`style`, the session's): an author sheet after the
    /// document's own.
    pub fn add_restyle(&mut self, css: &[u8]) {
        if self.nsheet >= MAX_SHEETS || self.css_len + css.len() > CSS {
            self.over = true;
            return;
        }
        let at = self.css_len;
        self.css[at..at + css.len()].copy_from_slice(css);
        self.css_len += css.len();
        let src = self.nsheet + 1;
        let name = b"(restyle)";
        self.paths[src - 1][..name.len()].copy_from_slice(name);
        self.path_len[src - 1] = name.len();
        self.sheets[self.nsheet] = Sheet {
            text: Sp {
                a: at as u32,
                n: css.len() as u32,
            },
            src: src as u8,
            mapped: true,
            ..Sheet::default()
        };
        self.nsheet += 1;
    }

    // --- Stylesheets ----------------------------------------------------------

    /// Where byte `at` of `css` came from.
    fn css_loc(&self, at: u32) -> Loc {
        for s in &self.sheets[..self.nsheet] {
            if at >= s.text.a && at <= s.text.a + s.text.n {
                return if s.mapped {
                    Loc {
                        src: s.src,
                        at: s.base + (at - s.text.a),
                    }
                } else {
                    Loc {
                        src: s.src,
                        at: s.fixed,
                    }
                };
            }
        }
        Loc::default()
    }

    fn css_refusal(&self, at: usize, msg: &'static [u8]) -> Refusal {
        Refusal {
            loc: self.css_loc(at as u32),
            msg,
            detail: Vs::default(),
        }
    }

    /// Parse every sheet, in the cascade's order, into rules.
    fn parse_sheets(&mut self) -> Result<(), Refusal> {
        for k in 0..self.nsheet {
            let s = self.sheets[k];
            if s.link && !s.loaded {
                continue;
            }
            let (a, b) = (s.text.a as usize, (s.text.a + s.text.n) as usize);
            blank_comments(&mut self.css[a..b]);
            self.parse_sheet(a, b)?;
        }
        Ok(())
    }

    fn parse_sheet(&mut self, a: usize, b: usize) -> Result<(), Refusal> {
        let mut i = a;
        loop {
            while i < b && is_ws(self.css[i]) {
                i += 1;
            }
            if i >= b {
                return Ok(());
            }
            // The tokens HTML-era sheets wrap themselves in.
            if self.css[i..b].starts_with(b"<!--") {
                i += 4;
                continue;
            }
            if self.css[i..b].starts_with(b"-->") {
                i += 3;
                continue;
            }
            if self.css[i] == b'@' {
                let ns = i + 1;
                let mut j = ns;
                while j < b && (self.css[j].is_ascii_alphanumeric() || self.css[j] == b'-') {
                    j += 1;
                }
                let name = &self.css[ns..j];
                let skip = name.eq_ignore_ascii_case(b"font-face")
                    || name.eq_ignore_ascii_case(b"page")
                    || name.eq_ignore_ascii_case(b"keyframes")
                    || name.eq_ignore_ascii_case(b"-webkit-keyframes");
                let charset = name.eq_ignore_ascii_case(b"charset");
                if !skip && !charset {
                    return Err(self.css_refusal(
                        i,
                        b"an at-rule Prism does not apply in an SVG document (`@media`, `@import`, `@namespace`, ...)",
                    ));
                }
                // To the end of its block or statement.
                let end = block_end(&self.css[..b], j);
                i = end;
                continue;
            }
            let Some(open) = find_top(&self.css[..b], i, b'{') else {
                return Err(self.css_refusal(i, b"a CSS rule with no `{`"));
            };
            let close = block_end(&self.css[..b], open);
            let body_end = if close > open + 1 && self.css[close - 1] == b'}' {
                close - 1
            } else {
                close
            };
            if self.nrule >= MAX_RULES {
                self.over = true;
                return Ok(());
            }
            let rule = self.nrule as u16;
            let d0 = self.ndecl;
            self.parse_decls(open + 1, body_end)?;
            self.rules[self.nrule] = Rule {
                d0: d0 as u16,
                nd: (self.ndecl - d0) as u16,
            };
            self.nrule += 1;
            self.parse_selectors(i, open, rule)?;
            i = close;
        }
    }

    fn parse_decls(&mut self, a: usize, b: usize) -> Result<(), Refusal> {
        let mut i = a;
        while i < b {
            let end = find_top(&self.css[..b], i, b';').unwrap_or(b);
            if let Some((prop, val, imp)) = declaration(&self.css, i, end) {
                if self.ndecl >= MAX_DECLS {
                    self.over = true;
                    return Ok(());
                }
                self.decls[self.ndecl] = Decl {
                    prop,
                    val,
                    imp,
                    at: prop.a,
                };
                self.ndecl += 1;
            }
            i = end + 1;
        }
        Ok(())
    }

    fn parse_selectors(&mut self, a: usize, b: usize, rule: u16) -> Result<(), Refusal> {
        let mut i = a;
        while i < b {
            let end = find_top(&self.css[..b], i, b',').unwrap_or(b);
            self.parse_selector(i, end, rule)?;
            i = end + 1;
        }
        Ok(())
    }

    fn parse_selector(&mut self, a: usize, b: usize, rule: u16) -> Result<(), Refusal> {
        let bad = |f: &Front, at: usize| {
            Err(f.css_refusal(
                at,
                b"a selector Prism does not match in an SVG document (type, `*`, class, id, attribute, `:root`, `:first-child`, `:last-child`, `:only-child` and combinators are matched)",
            ))
        };
        let mut i = a;
        while i < b && is_ws(self.css[i]) {
            i += 1;
        }
        if i >= b {
            return bad(self, a);
        }
        if self.nsel >= MAX_SELS {
            self.over = true;
            return Ok(());
        }
        let c0 = self.ncomp;
        let mut spec = 0u32;
        let mut comb = C_NONE;
        loop {
            // One compound.
            if self.ncomp >= MAX_COMPS || self.ncomp - c0 >= MAX_CHAIN {
                if self.ncomp - c0 >= MAX_CHAIN {
                    return bad(self, i);
                }
                self.over = true;
                return Ok(());
            }
            let s0 = self.nsimple;
            let mut never = false;
            let start = i;
            while i < b {
                let ch = self.css[i];
                let simple = if ch == b'*' {
                    i += 1;
                    Simple {
                        kind: S_ANY,
                        ..Simple::default()
                    }
                } else if is_ident_start(ch) {
                    let n = ident(&self.css, i, b);
                    let s = Simple {
                        kind: S_TYPE,
                        name: Sp {
                            a: i as u32,
                            n: (n - i) as u32,
                        },
                        ..Simple::default()
                    };
                    i = n;
                    spec += 1;
                    s
                } else if ch == b'.' || ch == b'#' {
                    let n = ident(&self.css, i + 1, b);
                    if n == i + 1 {
                        return bad(self, i);
                    }
                    let s = Simple {
                        kind: if ch == b'.' { S_CLASS } else { S_ID },
                        name: Sp {
                            a: (i + 1) as u32,
                            n: (n - i - 1) as u32,
                        },
                        ..Simple::default()
                    };
                    spec += if ch == b'#' { 1 << 16 } else { 1 << 8 };
                    i = n;
                    s
                } else if ch == b'[' {
                    let Some(s) = attr_selector(&self.css, i, b) else {
                        return bad(self, i);
                    };
                    i = s.1;
                    spec += 1 << 8;
                    s.0
                } else if ch == b':' {
                    if self.css.get(i + 1).copied() == Some(b':') {
                        // A pseudo-element: SVG elements have none.
                        let n = ident(&self.css, i + 2, b);
                        i = n;
                        never = true;
                        spec += 1;
                        continue;
                    }
                    let n = ident(&self.css, i + 1, b);
                    let name = &self.css[i + 1..n];
                    let kind = if name.eq_ignore_ascii_case(b"root") {
                        S_ROOT
                    } else if name.eq_ignore_ascii_case(b"first-child") {
                        S_FIRST
                    } else if name.eq_ignore_ascii_case(b"last-child") {
                        S_LAST
                    } else if name.eq_ignore_ascii_case(b"only-child") {
                        S_ONLY
                    } else if name.eq_ignore_ascii_case(b"before")
                        || name.eq_ignore_ascii_case(b"after")
                        || name.eq_ignore_ascii_case(b"first-line")
                        || name.eq_ignore_ascii_case(b"first-letter")
                    {
                        i = n;
                        never = true;
                        spec += 1;
                        continue;
                    } else {
                        return bad(self, i);
                    };
                    i = n;
                    spec += 1 << 8;
                    Simple {
                        kind,
                        ..Simple::default()
                    }
                } else {
                    break;
                };
                if self.nsimple >= MAX_SIMPLES {
                    self.over = true;
                    return Ok(());
                }
                self.simples[self.nsimple] = simple;
                self.nsimple += 1;
            }
            if i == start {
                return bad(self, i);
            }
            self.comps[self.ncomp] = Comp {
                comb,
                s0: s0 as u16,
                ns: (self.nsimple - s0) as u16,
                never,
            };
            self.ncomp += 1;
            // A combinator, or the end.
            let mut ws = false;
            while i < b && is_ws(self.css[i]) {
                i += 1;
                ws = true;
            }
            if i >= b {
                break;
            }
            comb = match self.css[i] {
                b'>' => C_CHILD,
                b'+' => C_NEXT,
                b'~' => C_SIB,
                _ if ws => C_DESC,
                _ => return bad(self, i),
            };
            if comb != C_DESC {
                i += 1;
                while i < b && is_ws(self.css[i]) {
                    i += 1;
                }
                if i >= b {
                    return bad(self, i);
                }
            }
        }
        self.sels[self.nsel] = Sel {
            c0: c0 as u16,
            nc: (self.ncomp - c0) as u16,
            spec,
            rule,
        };
        self.nsel += 1;
        Ok(())
    }

    // --- Matching -------------------------------------------------------------

    fn attr_of(&self, e: u16, name: &[u8]) -> Option<Sp> {
        let el = self.els[e as usize];
        let (s, n) = (el.att0 as usize, el.natt as usize);
        self.atts[s..s + n]
            .iter()
            .find(|a| self.arena(a.name) == name)
            .map(|a| a.val)
    }

    fn match_simple(&self, s: Simple, e: u16) -> bool {
        let el = self.els[e as usize];
        match s.kind {
            S_ANY => true,
            S_TYPE => self.arena(el.name) == self.css_of(s.name),
            S_CLASS => self.attr_of(e, b"class").is_some_and(|v| {
                let want = self.css_of(s.name);
                self.arena(v).split(|&c| is_ws(c)).any(|w| w == want)
            }),
            S_ID => self
                .attr_of(e, b"id")
                .is_some_and(|v| self.arena(v) == self.css_of(s.name)),
            S_ATTR => {
                let Some(v) = self.attr_of(e, self.css_of(s.name)) else {
                    return false;
                };
                let v = self.arena(v);
                let want = unquote(self.css_of(s.val));
                match s.op {
                    A_HAS => true,
                    A_EQ => v == want,
                    A_WORD => !want.is_empty() && v.split(|&c| is_ws(c)).any(|w| w == want),
                    A_DASH => {
                        v == want
                            || (v.len() > want.len()
                                && v.starts_with(want)
                                && v[want.len()] == b'-')
                    }
                    A_PREFIX => !want.is_empty() && v.starts_with(want),
                    A_SUFFIX => !want.is_empty() && v.ends_with(want),
                    A_SUB => !want.is_empty() && v.windows(want.len()).any(|w| w == want),
                    _ => false,
                }
            }
            S_ROOT => el.parent == NO && !self.is_shadow(e),
            // The shadow tree's root is its shadow root's only child (as
            // The reference browser matches it).
            S_FIRST | S_LAST | S_ONLY if self.is_shadow(e) => true,
            S_FIRST => el.parent != NO && el.prev == NO,
            S_LAST => el.parent != NO && el.next == NO,
            S_ONLY => el.parent != NO && el.prev == NO && el.next == NO,
            _ => false,
        }
    }

    /// Whether `e` is the root of the shadow tree matched in.
    fn is_shadow(&self, e: u16) -> bool {
        self.shadow != 0 && e == self.shadow - 1
    }

    /// `e`'s parent, previous sibling or next, as the tree matched in has
    /// them.
    fn up(&self, e: u16) -> u16 {
        if self.is_shadow(e) {
            NO
        } else {
            self.els[e as usize].parent
        }
    }

    fn before(&self, e: u16) -> u16 {
        if self.is_shadow(e) {
            NO
        } else {
            self.els[e as usize].prev
        }
    }

    fn match_comp(&self, ci: usize, e: u16) -> bool {
        let c = self.comps[ci];
        !c.never
            && self.simples[c.s0 as usize..(c.s0 + c.ns) as usize]
                .iter()
                .all(|&s| self.match_simple(s, e))
    }

    /// Whether compounds `c0 ..= c0 + k` of a selector match with the last
    /// on `e` (right to left; a descendant or sibling combinator tries each
    /// candidate, at most `MAX_CHAIN` deep).
    fn match_from(&self, c0: usize, k: usize, e: u16) -> bool {
        if !self.match_comp(c0 + k, e) {
            return false;
        }
        if k == 0 {
            return true;
        }
        match self.comps[c0 + k].comb {
            C_CHILD => self.up(e) != NO && self.match_from(c0, k - 1, self.up(e)),
            C_NEXT => self.before(e) != NO && self.match_from(c0, k - 1, self.before(e)),
            C_DESC => {
                let mut p = self.up(e);
                while p != NO {
                    if self.match_from(c0, k - 1, p) {
                        return true;
                    }
                    p = self.up(p);
                }
                false
            }
            C_SIB => {
                let mut p = self.before(e);
                while p != NO {
                    if self.match_from(c0, k - 1, p) {
                        return true;
                    }
                    p = self.before(p);
                }
                false
            }
            _ => false,
        }
    }

    // --- The cascade ----------------------------------------------------------

    /// The declarations that reach `e`, in `cands`; how many.
    fn cascade(&mut self, e: u16) -> Result<usize, Refusal> {
        let mut n = 0usize;
        let el = self.els[e as usize];
        let mut order = 0u64;
        let full = |f: &Front| Refusal {
            loc: Loc {
                src: 0,
                at: f.els[e as usize].pos,
            },
            msg: BOUND,
            detail: Vs::default(),
        };
        // Presentation attributes: author level, specificity 0, first.
        for k in el.att0 as usize..(el.att0 + el.natt) as usize {
            let a = self.atts[k];
            let name = self.arena(a.name);
            if !presentation(name) {
                continue;
            }
            if n >= MAX_CAND {
                return Err(full(self));
            }
            self.cands[n] = Cand {
                prop: Vs {
                    buf: 1,
                    a: a.name.a,
                    n: a.name.n,
                },
                val: Vs {
                    buf: 1,
                    a: a.val.a,
                    n: a.val.n,
                },
                key: order,
                loc: Loc { src: 0, at: a.pos },
            };
            order += 1;
            n += 1;
        }
        // Rules, by specificity and order.
        for si in 0..self.nsel {
            let s = self.sels[si];
            if !self.match_from(s.c0 as usize, s.nc as usize - 1, e) {
                continue;
            }
            let r = self.rules[s.rule as usize];
            for d in r.d0 as usize..(r.d0 + r.nd) as usize {
                let dc = self.decls[d];
                if n >= MAX_CAND {
                    return Err(full(self));
                }
                self.cands[n] = Cand {
                    prop: Vs {
                        buf: 0,
                        a: dc.prop.a,
                        n: dc.prop.n,
                    },
                    val: Vs {
                        buf: 0,
                        a: dc.val.a,
                        n: dc.val.n,
                    },
                    key: ((dc.imp as u64) << 60) | (1 << 56) | ((s.spec as u64) << 24) | d as u64,
                    loc: self.css_loc(dc.at),
                };
                n += 1;
            }
        }
        // The `style` attribute, after every rule.
        for k in el.att0 as usize..(el.att0 + el.natt) as usize {
            let a = self.atts[k];
            if self.arena(a.name) != b"style" {
                continue;
            }
            let (va, vb) = (a.val.a as usize, (a.val.a + a.val.n) as usize);
            let mut i = va;
            let mut d = 0u64;
            while i < vb {
                let end = find_top(&self.arena[..vb], i, b';').unwrap_or(vb);
                if let Some((prop, val, imp)) = declaration(&self.arena, i, end) {
                    if n >= MAX_CAND {
                        return Err(full(self));
                    }
                    let at = if a.vpos != u32::MAX {
                        a.vpos + (prop.a - a.val.a)
                    } else {
                        a.pos
                    };
                    self.cands[n] = Cand {
                        prop: Vs {
                            buf: 1,
                            a: prop.a,
                            n: prop.n,
                        },
                        val: Vs {
                            buf: 1,
                            a: val.a,
                            n: val.n,
                        },
                        key: ((imp as u64) << 60) | (2 << 56) | d,
                        loc: Loc { src: 0, at },
                    };
                    d += 1;
                    n += 1;
                }
                i = end + 1;
            }
        }
        Ok(n)
    }

    /// Whether candidate `i` of `n` is its property's cascaded value.
    fn wins(&self, i: usize, n: usize) -> bool {
        let c = self.cands[i];
        let p = self.vs(c.prop);
        (0..n).all(|j| {
            let o = self.cands[j];
            j == i
                || !self.vs(o.prop).eq_ignore_ascii_case(p)
                || o.key < c.key
                || (o.key == c.key && j > i)
        })
    }

    // --- Lowering -------------------------------------------------------------

    fn put(&mut self, b: &[u8]) {
        if self.out_len + b.len() > OUT {
            self.over = true;
            return;
        }
        self.out[self.out_len..self.out_len + b.len()].copy_from_slice(b);
        self.out_len += b.len();
    }

    /// A value, on one line, in quotes it does not hold.
    fn put_value(&mut self, v: Vs) -> Result<(), &'static [u8]> {
        let b = self.vs(v);
        let q = if !holds(b, b'"') {
            b'"'
        } else if !holds(b, b'\'') {
            b'\''
        } else {
            return Err(b"a value holding both quote marks is not read by Prism");
        };
        let len = b.len();
        if self.out_len + len + 2 > OUT {
            self.over = true;
            return Ok(());
        }
        let at = self.out_len;
        self.out[at] = q;
        for k in 0..len {
            let c = self.vs(v)[k];
            self.out[at + 1 + k] = if matches!(c, b'\n' | b'\r' | b'\t') {
                b' '
            } else {
                c
            };
        }
        self.out[at + 1 + len] = q;
        self.out_len += len + 2;
        Ok(())
    }

    fn put_num(&mut self, v: f64) {
        let mut b = [0u8; 24];
        let n = fmt_num(v, &mut b);
        self.put(&b[..n]);
    }

    /// From here on, the page's bytes are at `loc` in the source.
    fn mark(&mut self, loc: Loc) {
        if self.nmap >= MAX_MAP {
            self.over = true;
            return;
        }
        self.map_at[self.nmap] = self.out_len as u32;
        self.map_loc[self.nmap] = loc;
        self.nmap += 1;
    }

    /// Lower the document to a page ([`Front::page`]), in a viewport
    /// `viewport` CSS px (0: the root's own size), which the compiler
    /// takes as the file the document's name names. False when it is
    /// refused.
    pub fn emit(&mut self, c: &mut C, viewport: [u32; 2]) -> bool {
        match self.lower(viewport) {
            Ok(()) if !self.over => {}
            Ok(()) => {
                self.refuse(
                    c,
                    Refusal {
                        loc: Loc {
                            src: 0,
                            at: self.els[0].pos,
                        },
                        msg: BOUND,
                        detail: Vs::default(),
                    },
                );
                c.bounded = true;
                return false;
            }
            Err(r) => {
                self.refuse(c, r);
                return false;
            }
        }
        true
    }

    /// The page `emit` lowered the document to. Its root is the page's
    /// first picture, at the canvas's corner (the compiler's `svg_doc`).
    pub fn page(&self) -> &[u8] {
        &self.out[..self.out_len]
    }

    /// The front end's buffers, forgetting the last document, lent to
    /// another type's lowering (`doctypes.rs`), whose page `page()` then is.
    pub(crate) fn room(&mut self) -> Room<'_> {
        self.reset();
        Room {
            doc: &mut self.doc,
            store: Store {
                dtd: &mut self.dtd,
                text: &mut self.text,
                names: &mut self.names,
                entities: &mut self.entities,
                attdefs: &mut self.attdefs,
                notations: &mut self.notations,
                open: &mut self.open,
                attrs: &mut self.xattrs,
                bindings: &mut self.bindings,
            },
            out: &mut self.out,
            out_len: &mut self.out_len,
        }
    }

    fn lower(&mut self, viewport: [u32; 2]) -> Result<(), Refusal> {
        self.parse_sheets()?;
        let root_loc = Loc {
            src: 0,
            at: self.els[0].pos,
        };
        // The root's size and the canvas, from its cascaded values.
        let n = self.cascade(0)?;
        let mut width: Option<(Vs, Loc)> = None;
        let mut height: Option<(Vs, Loc)> = None;
        let mut bg: Option<(Vs, Loc)> = None;
        for i in 0..n {
            if !self.wins(i, n) {
                continue;
            }
            let c = self.cands[i];
            let p = self.vs(c.prop);
            if p.eq_ignore_ascii_case(b"width") {
                width = Some((c.val, c.loc));
            } else if p.eq_ignore_ascii_case(b"height") {
                height = Some((c.val, c.loc));
            } else if p.eq_ignore_ascii_case(b"background")
                || p.eq_ignore_ascii_case(b"background-color")
            {
                bg = Some((c.val, c.loc));
            }
        }
        let len = |f: &Front, v: Option<(Vs, Loc)>| -> Result<Len, Refusal> {
            match v {
                None => Ok(Len::Pct(100.0)),
                Some((v, loc)) => root_length(f.vs(v)).ok_or(Refusal {
                    loc,
                    msg: b"a root `width` or `height` Prism does not read (a number, an absolute length or a percentage)",
                    detail: Vs::default(),
                }),
            }
        };
        let (lw, lh) = (len(self, width)?, len(self, height)?);
        let vb = self
            .attr_of(0, b"viewBox")
            .and_then(|v| view_box(self.arena(v)));
        let (vw, vh) = if viewport[0] > 0 && viewport[1] > 0 {
            (viewport[0] as f64, viewport[1] as f64)
        } else {
            // A rasterising tool's surface: the root's own size.
            match (lw, lh, vb) {
                (Len::Abs(w), Len::Abs(h), _) => (w, h),
                (Len::Abs(w), _, Some(v)) if v[2] > 0.0 => (w, w * v[3] / v[2]),
                (_, Len::Abs(h), Some(v)) if v[3] > 0.0 => (h * v[2] / v[3], h),
                (_, _, Some(v)) if v[2] > 0.0 && v[3] > 0.0 => (v[2], v[3]),
                (Len::Abs(w), _, _) => (w, 150.0),
                (_, Len::Abs(h), _) => (300.0, h),
                _ => (300.0, 150.0),
            }
        };
        let w = lw.of(vw);
        let h = lh.of(vh);
        // The page: a transparent canvas (or the root's background), the
        // body the viewport, the root a picture in a box that clips it.
        self.mark(root_loc);
        self.put(b"<!DOCTYPE html><html><head><style>html{background:");
        match bg {
            Some((v, loc)) => {
                let mut b = [0u8; 256];
                let t = trim(self.vs(v));
                if t.len() > b.len() || t.iter().any(|&c| matches!(c, b'{' | b'}' | b';' | b'<')) {
                    return Err(Refusal {
                        loc,
                        msg: b"a root `background` Prism does not read",
                        detail: Vs::default(),
                    });
                }
                let n = t.len();
                for (d, &ch) in b.iter_mut().zip(t) {
                    *d = if matches!(ch, b'\n' | b'\r' | b'\t') {
                        b' '
                    } else {
                        ch
                    };
                }
                self.mark(loc);
                self.put(&b[..n]);
                self.mark(root_loc);
            }
            None => self.put(CANVAS),
        }
        self.put(b"}body{margin:0;height:100vh;display:flex;align-items:flex-start}div{overflow:hidden;flex:none;width:");
        self.put_num(w.max(0.0));
        self.put(b"px;height:");
        self.put_num(h.max(0.0));
        self.put(b"px}svg{display:block}</style></head><body>");
        if w > 0.0 && h > 0.0 {
            self.put(b"<div>");
            self.tree(w, h)?;
            self.put(b"</div>");
        }
        self.put(b"</body></html>");
        Ok(())
    }

    /// The picture: each element left in, its cascaded properties as
    /// presentation attributes; then, in a `defs` at the root's end, the
    /// shadow trees written as clones (`El::clone`).
    fn tree(&mut self, w: f64, h: f64) -> Result<(), Refusal> {
        self.mark_uses()?;
        let open = self.write_range(0, self.nel, true, (w, h))?;
        for t in 1..self.nel {
            if !self.els[t].clone {
                continue;
            }
            let mut end = t + 1;
            while end < self.nel && self.holds_el(t as u16, end as u16) {
                end += 1;
            }
            self.put(b"<defs>");
            self.cloning = t as u16 + 1;
            let r = self.write_range(t, end, false, (w, h));
            self.cloning = 0;
            r?;
            self.put(b"</defs>");
        }
        if open {
            self.close(0);
        }
        self.kind = 0;
        Ok(())
    }

    /// Whether element `a` holds element `e`.
    fn holds_el(&self, a: u16, e: u16) -> bool {
        let mut p = self.els[e as usize].parent;
        while p != NO {
            if p == a {
                return true;
            }
            p = self.els[p as usize].parent;
        }
        false
    }

    /// Elements `from..to` (a subtree, or the whole document) written;
    /// with `keep_root`, the root is left open: whether it is. `wh`: the
    /// root's size.
    fn write_range(
        &mut self,
        from: usize,
        to: usize,
        keep_root: bool,
        wh: (f64, f64),
    ) -> Result<bool, Refusal> {
        let mut stack = [NO; 128];
        let mut depth = 0usize;
        for e in from..to {
            let el = self.els[e];
            if el.emit == EMIT_NONE {
                continue;
            }
            while depth > 0 && stack[depth - 1] != el.parent {
                depth -= 1;
                self.close(stack[depth]);
            }
            if depth >= stack.len() {
                self.over = true;
                return Ok(false);
            }
            self.write_el(e, wh)?;
            stack[depth] = e as u16;
            depth += 1;
        }
        let keep = keep_root && depth > 0 && stack[0] == 0;
        while depth > keep as usize {
            depth -= 1;
            self.close(stack[depth]);
        }
        Ok(keep)
    }

    /// Element `e`'s start tag: its own attributes and its cascaded
    /// properties, in the tree it is drawn in.
    fn write_el(&mut self, e: usize, (w, h): (f64, f64)) -> Result<(), Refusal> {
        {
            let el = self.els[e];
            let loc = Loc { src: 0, at: el.pos };
            self.mark(loc);
            if el.emit == EMIT_WRAP {
                // Left out where it is, but it holds what a `use` draws:
                // an empty `defs`, which draws nothing; `display: none`
                // kept, as a marker inside it draws nothing (the reference browser).
                let n = self.cascade(e as u16).unwrap_or(0);
                let none = (0..n).any(|i| {
                    let c = self.cands[i];
                    self.wins(i, n)
                        && self.vs(c.prop).eq_ignore_ascii_case(b"display")
                        && self.vs(c.val).trim_ascii().eq_ignore_ascii_case(b"none")
                });
                self.put(if none {
                    &b"<defs display=\"none\">"[..]
                } else {
                    b"<defs>"
                });
                return Ok(());
            }
            self.put(b"<");
            self.put_sp(el.name);
            let root = e == 0;
            self.kind = match as_word(self.arena(el.name)) {
                "use" => KIND_USE,
                "symbol" => KIND_SYMBOL,
                "svg" if !root => KIND_SVG,
                "marker" => KIND_MARKER,
                _ => 0,
            };
            let id_of = |f: &Self| {
                f.atts[el.att0 as usize..(el.att0 + el.natt) as usize]
                    .iter()
                    .find(|a| f.arena(a.name) == b"id")
                    .copied()
            };
            if self.cloning == e as u16 + 1 {
                // A shadow tree's clone: its root under its own name made
                // the clone's, for the `use`s to name; nothing in it keeps
                // a name (a `url(#id)` finds the element where it is).
                if let Some(id) = id_of(self) {
                    self.put(b" id=\"");
                    self.put_sp(id.val);
                    self.put(CLONE_ID);
                    self.put(b"\"");
                }
            } else if self.cloning == 0
                && (el.inst || el.path || (el.ns == NS_SVG && listed(SERVERS, self.arena(el.name))))
            {
                // What a `use` names keeps its name, and what a `url(#id)`
                // may.
                if let Some(id) = id_of(self) {
                    self.put_attr(
                        id.name,
                        Vs {
                            buf: 1,
                            a: id.val.a,
                            n: id.val.n,
                        },
                        Loc { src: 0, at: id.pos },
                    )?;
                    self.mark(loc);
                }
            }
            if root {
                self.put(b" width=\"");
                self.put_num(w);
                self.put(b"\" height=\"");
                self.put_num(h);
                self.put(b"\"");
            }
            // Its own attributes that are not properties.
            for k in el.att0 as usize..(el.att0 + el.natt) as usize {
                let a = self.atts[k];
                let name = self.arena(a.name);
                // A `use`'s or `symbol`'s `width` and `height` are its
                // attributes, and an inner `svg`'s `x` and `y` too; CSS
                // does not set them (the reference browser, checked).
                let size = (self.kind != 0 && (name == b"width" || name == b"height"))
                    || (self.kind == KIND_SVG && (name == b"x" || name == b"y"));
                if (presentation(name) && !size)
                    || name == b"style"
                    || name == b"class"
                    || name == b"id"
                    || (root && (name == b"x" || name == b"y"))
                {
                    continue;
                }
                // A `use` naming a shadow tree written as a clone names
                // the clone.
                if self.kind == KIND_USE && (name == b"href" || name == b"xlink:href") {
                    if let Some(t) = self.use_target(e as u16).filter(|&t| self.els[t].clone) {
                        self.mark(Loc { src: 0, at: a.pos });
                        self.put(b" ");
                        self.put_sp(a.name);
                        self.put(b"=\"#");
                        let id = self.attr_of(t as u16, b"id").unwrap_or_default();
                        self.put_sp(id);
                        self.put(CLONE_ID);
                        self.put(b"\"");
                        self.mark(loc);
                        continue;
                    }
                }
                self.put_attr(
                    a.name,
                    Vs {
                        buf: 1,
                        a: a.val.a,
                        n: a.val.n,
                    },
                    Loc { src: 0, at: a.pos },
                )?;
                self.mark(loc);
            }
            // Its cascaded properties, in the tree it is drawn in.
            self.shadow = if self.cloning != 0 {
                self.cloning
            } else {
                self.context(e as u16)?
            };
            let n = self.cascade(e as u16);
            self.shadow = 0;
            let n = n?;
            for i in 0..n {
                if !self.wins(i, n) {
                    continue;
                }
                let c = self.cands[i];
                self.property(c, root)?;
                self.mark(loc);
            }
            self.put(b">");
        }
        Ok(())
    }

    /// The end tag of element `e` as written.
    fn close(&mut self, e: u16) {
        let s = self.els[e as usize];
        if s.emit == EMIT_WRAP {
            self.put(b"</defs>");
        } else {
            self.put(b"</");
            self.put_sp(s.name);
            self.put(b">");
        }
    }

    /// What each `<use>` draws (SVG 2 §5.6): the element its `href` names
    /// in this document, written to the page with what it holds (`svg.rs`
    /// draws it where the `use` is); a left-out element holding one is
    /// written as an empty `defs`. A file's element (`file.svg#id`) is the
    /// compiler's to read.
    fn mark_uses(&mut self) -> Result<(), Refusal> {
        for e in 0..self.nel {
            if let Some(t) = self.use_target(e as u16) {
                self.els[t].inst = true;
            }
            if let Some(t) = self.href_target(e as u16, b"mpath") {
                self.els[t].path = true;
            }
        }
        // Paint servers, clip paths and masks are written wherever they
        // are, as what a `use` names is.
        let mut server = [false; MAX_ELS];
        for (e, k) in server.iter_mut().enumerate().take(self.nel) {
            let el = self.els[e];
            *k =
                el.ns == NS_SVG && !el.own_out && (el.path || listed(SERVERS, self.arena(el.name)));
        }
        // The ancestors left out that hold one: written as `defs`.
        for (e, &srv) in server.iter().enumerate().take(self.nel) {
            if !self.els[e].inst && !srv {
                continue;
            }
            let mut p = self.els[e].parent;
            while p != NO && self.els[p as usize].out && self.els[p as usize].emit == EMIT_NONE {
                self.els[p as usize].emit = EMIT_WRAP;
                p = self.els[p as usize].parent;
            }
        }
        let mut under = [false; MAX_ELS];
        for e in 0..self.nel {
            let el = self.els[e];
            let parent = if el.parent == NO {
                EMIT_SELF
            } else {
                self.els[el.parent as usize].emit
            };
            under[e] = el.inst || server[e] || (el.parent != NO && under[el.parent as usize]);
            if !el.out || (under[e] && !el.own_out && parent != EMIT_NONE) {
                self.els[e].emit = EMIT_SELF;
            }
        }
        // The shadow trees that style what they hold differently than it
        // is written (`context`).
        for e in 0..self.nel {
            if self.els[e].emit == EMIT_SELF {
                self.context(e as u16)?;
            }
        }
        Ok(())
    }

    /// The element `use` element `e` names in this document, if any.
    fn use_target(&self, e: u16) -> Option<usize> {
        self.href_target(e, b"use")
    }

    /// The element an SVG element `e` named `name` names by its `href`
    /// in this document, if any.
    fn href_target(&self, e: u16, name: &[u8]) -> Option<usize> {
        let el = self.els[e as usize];
        if el.ns != NS_SVG || self.arena(el.name) != name {
            return None;
        }
        let h = self
            .attr_of(e, b"href")
            .or_else(|| self.attr_of(e, b"xlink:href"))?;
        let mut id = [0u8; 128];
        let n = trim(self.arena(h))
            .strip_prefix(b"#")
            .and_then(|f| unescape(f, &mut id))?;
        let id = &id[..n];
        (0..self.nel).find(|&k| {
            self.attr_of(k as u16, b"id")
                .is_some_and(|v| self.arena(v) == id)
        })
    }

    /// The tree `e`'s selectors are matched in (`shadow`) where it is
    /// written: the document where it is drawn in place, else the shadow
    /// tree of the nearest element a `use` names that holds it. Another
    /// tree it is drawn in that gives it other properties is written as a
    /// clone (`El::clone`), where an id lets a `use` name it; else refused.
    fn context(&mut self, e: u16) -> Result<u16, Refusal> {
        let el = self.els[e as usize];
        let mut trees = [0u16; 16];
        let mut nt = 0;
        if !el.out {
            nt = 1;
        }
        let mut a = e;
        while a != NO && nt < trees.len() {
            if self.els[a as usize].inst {
                trees[nt] = a + 1;
                nt += 1;
            }
            a = self.els[a as usize].parent;
        }
        if nt == 0 || (nt == 1 && trees[0] == 0) {
            return Ok(0);
        }
        let refusal = |msg: &'static [u8]| Refusal {
            loc: Loc { src: 0, at: el.pos },
            msg,
            detail: Vs::default(),
        };
        let mut first = None;
        for &t in &trees[..nt] {
            self.shadow = t;
            let n = self.cascade(e);
            self.shadow = 0;
            let n = n?;
            // The winning declarations, in order.
            let mut sig = 0xcbf2_9ce4_8422_2325u64;
            for i in 0..n {
                if !self.wins(i, n) {
                    continue;
                }
                let c = self.cands[i];
                let p = self.vs(c.prop).iter().map(|b| b.to_ascii_lowercase());
                for b in p
                    .chain([0])
                    .chain(self.vs(c.val).iter().copied())
                    .chain([0])
                {
                    sig = (sig ^ b as u64).wrapping_mul(0x0100_0000_01b3);
                }
            }
            match first {
                None => first = Some(sig),
                Some(f) if f != sig => {
                    let root = t - 1;
                    let named = self.attr_of(root, b"id").is_some_and(|v| {
                        let v = self.arena(v);
                        !v.is_empty()
                            && v.iter().all(|&c| {
                                c > b' ' && !matches!(c, b'%' | b'"' | b'\'' | b'&' | b'<' | b'>')
                            })
                    });
                    if root == 0 || !named || self.els[root as usize].emit != EMIT_SELF {
                        return Err(refusal(b"the document's selectors style an element a `<use>` draws differently where it is and in the use-element shadow tree of an element whose `id` Prism does not write again (`%`, a quote, `&`, `<`, `>` or white space)"));
                    }
                    self.els[root as usize].clone = true;
                }
                _ => {}
            }
        }
        Ok(trees[0])
    }

    fn put_sp(&mut self, s: Sp) {
        if self.out_len + s.n as usize > OUT {
            self.over = true;
            return;
        }
        let (a, n) = (s.a as usize, s.n as usize);
        let at = self.out_len;
        self.out[at..at + n].copy_from_slice(&self.arena[a..a + n]);
        self.out_len += n;
    }

    fn put_attr(&mut self, name: Sp, val: Vs, loc: Loc) -> Result<(), Refusal> {
        self.mark(loc);
        self.put(b" ");
        self.put_sp(name);
        self.put(b"=");
        self.put_value(val).map_err(|msg| Refusal {
            loc,
            msg,
            detail: Vs::default(),
        })
    }

    /// One cascaded property of an element onto the page.
    fn property(&mut self, c: Cand, root: bool) -> Result<(), Refusal> {
        let p = self.vs(c.prop);
        let mut lower = [0u8; 40];
        if p.len() > lower.len() {
            return Err(self.unknown(c));
        }
        for (d, s) in lower.iter_mut().zip(p) {
            *d = s.to_ascii_lowercase();
        }
        let lp = &lower[..p.len()];
        let from_css = ((c.key >> 56) & 0xF) != 0;
        let v = trim(self.vs(c.val));
        if lp.starts_with(b"--") {
            // A custom property applies nothing by itself; `var()` is
            // refused where it is used.
            return Ok(());
        }
        if v.windows(4).any(|w| w.eq_ignore_ascii_case(b"var(")) {
            return Err(Refusal {
                loc: c.loc,
                msg: b"`var()` in an SVG document is not resolved by Prism yet",
                detail: Vs::default(),
            });
        }
        let keyword = |k: &[u8]| v.eq_ignore_ascii_case(k);
        if listed(P_NONE, lp) {
            return Ok(());
        }
        let placed = self.kind == KIND_SVG && (lp == b"x" || lp == b"y");
        if (self.kind != 0 && (lp == b"width" || lp == b"height")) || placed {
            // A `use`'s or `symbol`'s are its attributes (written above).
            return Ok(());
        }
        if lp == b"overflow"
            && self.kind != KIND_SYMBOL
            && self.kind != KIND_SVG
            && self.kind != KIND_MARKER
        {
            // Only a `symbol`, an inner `svg` or a `marker` (of what Prism
            // draws) sets a viewport it could clip; the root's is the
            // page's box.
            return Ok(());
        }
        if lp == b"marker" && !from_css {
            // A property, not a presentation attribute (the reference browser).
            return Ok(());
        }
        if lp == b"background" || lp == b"background-color" {
            // The root's paints the canvas (above); elsewhere it applies
            // to no SVG element.
            return Ok(());
        }
        if lp == b"shape-rendering" {
            return if keyword(b"auto") || keyword(b"geometricprecision") {
                Ok(())
            } else {
                Err(Refusal {
                    loc: c.loc,
                    msg: b"`shape-rendering` other than `auto` is not drawn by Prism yet",
                    detail: Vs::default(),
                })
            };
        }
        if lp == b"clip" {
            return if keyword(b"auto") {
                Ok(())
            } else {
                Err(Refusal {
                    loc: c.loc,
                    msg: b"the `clip` property is not drawn by Prism yet",
                    detail: Vs::default(),
                })
            };
        }
        let geom = listed(P_GEOM, lp);
        if !geom && !listed(P_DRAW, lp) {
            return Err(self.unknown(c));
        }
        if root && (lp == b"width" || lp == b"height" || lp == b"x" || lp == b"y") {
            return Ok(());
        }
        if from_css && lp == b"transform" {
            return Err(Refusal {
                loc: c.loc,
                msg: b"a CSS `transform` in an SVG document is not drawn by Prism yet (the `transform` attribute is)",
                detail: Vs::default(),
            });
        }
        // CSS-wide keywords.
        let inherited = listed(P_INHERITED, lp);
        let value = if keyword(b"inherit") || (keyword(b"unset") && inherited) {
            if inherited {
                return Ok(());
            }
            return Err(Refusal {
                loc: c.loc,
                msg: b"`inherit` on a property that is not inherited is not drawn by Prism yet",
                detail: Vs::default(),
            });
        } else if keyword(b"initial")
            || keyword(b"unset")
            || keyword(b"revert")
            || keyword(b"revert-layer")
        {
            match initial(lp) {
                Some(init) => Some(init),
                None => {
                    return Err(Refusal {
                        loc: c.loc,
                        msg: b"a CSS-wide keyword Prism does not resolve here",
                        detail: Vs::default(),
                    })
                }
            }
        } else {
            None
        };
        if lp == b"marker" {
            // The shorthand: its value written as each longhand's.
            self.mark(c.loc);
            self.put(b" marker-start=");
            let v0 = self.out_len;
            self.property_value(c, value, lp, from_css)?;
            let mut buf = [0u8; 256];
            let n = self.out_len - v0;
            if n > buf.len() {
                return Err(Refusal {
                    loc: c.loc,
                    msg: b"a `marker` longer than Prism holds",
                    detail: Vs::default(),
                });
            }
            buf[..n].copy_from_slice(&self.out[v0..self.out_len]);
            self.put(b" marker-mid=");
            self.put(&buf[..n]);
            self.put(b" marker-end=");
            self.put(&buf[..n]);
            return Ok(());
        }
        self.mark(c.loc);
        self.put(b" ");
        self.put(lp);
        self.put(b"=");
        self.property_value(c, value, lp, from_css)
    }

    /// A property's value as an attribute's: `init` where a CSS-wide
    /// keyword resolved it.
    fn property_value(
        &mut self,
        c: Cand,
        value: Option<&'static [u8]>,
        lp: &[u8],
        from_css: bool,
    ) -> Result<(), Refusal> {
        match value {
            Some(init) => {
                self.put(b"\"");
                self.put(init);
                self.put(b"\"");
                Ok(())
            }
            None => {
                // `d: path("...")` is the path data it quotes.
                let mut val = c.val;
                let raw = self.vs(c.val);
                let t = trim(raw);
                let off = (t.as_ptr() as usize - raw.as_ptr() as usize) as u32;
                val.a += off;
                val.n = t.len() as u32;
                if lp == b"d" && from_css {
                    let t = self.vs(val);
                    if t.len() > 6
                        && t[..5].eq_ignore_ascii_case(b"path(")
                        && t[t.len() - 1] == b')'
                    {
                        let inner = trim(&t[5..t.len() - 1]);
                        let inner = unquote(inner);
                        let o = (inner.as_ptr() as usize - t.as_ptr() as usize) as u32;
                        val.a += o;
                        val.n = inner.len() as u32;
                    }
                }
                self.put_value(val).map_err(|msg| Refusal {
                    loc: c.loc,
                    msg,
                    detail: Vs::default(),
                })
            }
        }
    }

    fn unknown(&self, c: Cand) -> Refusal {
        Refusal {
            loc: c.loc,
            msg: b"a CSS property Prism does not apply in an SVG document: ",
            detail: c.prop,
        }
    }

    // --- Diagnostics ----------------------------------------------------------

    /// The name and text of source `src`.
    fn source(&self, src: u8) -> (&[u8], &[u8]) {
        if src == 0 {
            return (&self.name[..self.name_len], &self.doc[..self.doc_len]);
        }
        let k = src as usize - 1;
        let text = self
            .sheets
            .iter()
            .take(self.nsheet)
            .find(|s| s.src == src)
            .map_or(&[][..], |s| self.css_of(s.text));
        (&self.paths[k][..self.path_len[k]], text)
    }

    fn refuse(&self, c: &mut C, r: Refusal) {
        let (_, text) = self.source(r.loc.src);
        let (l, col) = xml::line_col(text, r.loc.at as usize);
        let mut detail = [0u8; 64];
        let d = self.vs(r.detail);
        let dn = d.len().min(detail.len());
        detail[..dn].copy_from_slice(&d[..dn]);
        let src = r.loc.src;
        if src == 0 {
            self.line(c, b"", l, col, r.msg, &detail[..dn]);
        } else {
            let k = src as usize - 1;
            let mut name = [0u8; PATH];
            let n = self.path_len[k];
            name[..n].copy_from_slice(&self.paths[k][..n]);
            self.line(c, &name[..n], l, col, r.msg, &detail[..dn]);
        }
    }

    /// One diagnostic in the compiler's form, `file:line:col: error: msg`,
    /// naming the document (`name` empty) or another file.
    fn line(&self, c: &mut C, name: &[u8], l: u32, col: u32, msg: &[u8], detail: &[u8]) {
        let name = if name.is_empty() {
            &self.name[..self.name_len]
        } else {
            name
        };
        let name = &name[name.len().saturating_sub(NAME_SHOWN)..];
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
            w.put(detail);
            w.put(b"`");
        }
        w.put(b"\n");
        c.errors += 1;
    }

    /// The sources' names for the compiler (`front_page.rs`): the
    /// document's, then each sheet's by source number. Their length.
    pub fn write_names(&self, out: &mut [u8]) -> usize {
        let mut n = 0;
        for src in 0..front_page::MAX_NAMES {
            let name = if src == 0 {
                &self.name[..self.name_len]
            } else {
                &self.paths[src - 1][..self.path_len[src - 1]]
            };
            out[n] = name.len() as u8;
            out[n + 1..n + 1 + name.len()].copy_from_slice(name);
            n += 1 + name.len();
        }
        n
    }

    /// The page's map for the compiler (`front_page.rs`): where each run
    /// of the page starts and the line and column in its source it came
    /// from. Its length.
    pub fn write_map(&self, out: &mut [u8]) -> usize {
        // Each source's last place, so runs in order are counted on from
        // there rather than from the start each time.
        let mut last = [(0usize, 1u32, 1u32); front_page::MAX_NAMES];
        for k in 0..self.nmap {
            let loc = self.map_loc[k];
            let (_, text) = self.source(loc.src);
            let end = (loc.at as usize).min(text.len());
            let s = loc.src as usize;
            let (from, l0, c0) = if end >= last[s].0 { last[s] } else { (0, 1, 1) };
            let (l, col) = line_col_from(text, from, end, l0, c0);
            last[s] = (end, l, col);
            front_page::put_entry(out, k, self.map_at[k], l, col, loc.src);
        }
        self.nmap * front_page::ENTRY
    }
}

/// Why parsing stopped.
enum Stop {
    Xml(xml::Error),
    Refused(Refusal),
}

impl Stop {
    fn refused(at: u32, msg: &'static [u8]) -> Stop {
        Stop::Refused(Refusal {
            loc: Loc { src: 0, at },
            msg,
            detail: Vs::default(),
        })
    }
}

/// The arena, borrowed while the parser holds the rest of the front end.
struct Arena<'a> {
    buf: &'a mut [u8; ARENA],
    len: &'a mut usize,
    over: &'a mut bool,
}

impl Arena<'_> {
    fn put(&mut self, b: &[u8]) -> Option<Sp> {
        if *self.len + b.len() > ARENA {
            *self.over = true;
            return None;
        }
        let a = *self.len;
        self.buf[a..a + b.len()].copy_from_slice(b);
        *self.len += b.len();
        Some(Sp {
            a: a as u32,
            n: b.len() as u32,
        })
    }
}

/// [`Front::room`]: the document's buffer (a decoded document), the XML
/// parser's, the page's and its length.
pub(crate) struct Room<'a> {
    pub doc: &'a mut [u8],
    pub store: Store<'a>,
    pub out: &'a mut [u8],
    pub out_len: &'a mut usize,
}

pub(crate) struct Writer<'a> {
    pub(crate) buf: &'a mut [u8],
    pub(crate) len: &'a mut usize,
}

impl Writer<'_> {
    pub(crate) fn put(&mut self, b: &[u8]) {
        let n = b.len().min(self.buf.len() - *self.len);
        self.buf[*self.len..*self.len + n].copy_from_slice(&b[..n]);
        *self.len += n;
    }

    pub(crate) fn num(&mut self, v: u32) {
        let mut b = [0u8; 10];
        let mut n = 0;
        let mut v = v;
        loop {
            b[n] = b'0' + (v % 10) as u8;
            n += 1;
            v /= 10;
            if v == 0 {
                break;
            }
        }
        b[..n].reverse();
        self.put(&b[..n]);
    }
}

/// `xml::line_col` counted on from `from` (a place at line `line`,
/// column `col`) to `end`: the same fold, so the same answer.
fn line_col_from(doc: &[u8], from: usize, end: usize, mut line: u32, mut col: u32) -> (u32, u32) {
    let mut i = from;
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

/// Whether a `media` list includes every medium Prism draws for.
fn media_all(m: &[u8]) -> bool {
    let m = trim(m);
    m.is_empty() || m.eq_ignore_ascii_case(b"all") || m.eq_ignore_ascii_case(b"screen")
}

/// Whether `name` is a presentation attribute (or one of the properties
/// the front end reads from attributes).
fn presentation(name: &[u8]) -> bool {
    listed(P_DRAW, name)
        || listed(P_GEOM, name)
        || listed(P_NONE, name)
        || name == b"shape-rendering"
        || name == b"clip"
}

/// The initial value of a property `svg.rs` reads, as it reads it.
fn initial(p: &[u8]) -> Option<&'static [u8]> {
    Some(match as_word(p) {
        "fill" | "color" => b"black",
        "stroke" | "stroke-dasharray" | "clip-path" | "mask" | "filter" | "marker"
        | "marker-start" | "marker-mid" | "marker-end" | "vector-effect" | "transform" => b"none",
        "fill-opacity" | "stroke-opacity" | "opacity" | "stroke-width" => b"1",
        "fill-rule" => b"nonzero",
        "stroke-linecap" => b"butt",
        "stroke-linejoin" => b"miter",
        "stroke-miterlimit" => b"4",
        "display" => b"inline",
        "visibility" => b"visible",
        "paint-order" | "mix-blend-mode" => b"normal",
        "isolation" => b"auto",
        "overflow" => b"visible",
        _ => return None,
    })
}

/// Where attribute `raw` of the tag at `at` is written: its name, its
/// value's first byte, and the value's length as written. `None`s when the
/// tag is not at `at` (it came from an entity).
fn attr_place(doc: &[u8], at: usize, raw: &[u8]) -> (Option<u32>, u32, Option<usize>) {
    let none = (None, u32::MAX, None);
    if doc.get(at).copied() != Some(b'<') {
        return none;
    }
    let mut i = at + 1;
    while i < doc.len() && !is_ws(doc[i]) && doc[i] != b'>' && doc[i] != b'/' {
        i += 1;
    }
    loop {
        while i < doc.len() && is_ws(doc[i]) {
            i += 1;
        }
        if i >= doc.len() || doc[i] == b'>' || doc[i] == b'/' {
            return none;
        }
        let ns = i;
        while i < doc.len() && !is_ws(doc[i]) && doc[i] != b'=' {
            i += 1;
        }
        let name = &doc[ns..i];
        while i < doc.len() && (is_ws(doc[i]) || doc[i] == b'=') {
            i += 1;
        }
        let Some(&q) = doc.get(i) else { return none };
        if q != b'"' && q != b'\'' {
            return none;
        }
        let vs = i + 1;
        let mut j = vs;
        while j < doc.len() && doc[j] != q {
            j += 1;
        }
        if name == raw {
            let len = (!holds(&doc[vs..j], b'&')).then_some(j - vs);
            return (Some(ns as u32), vs as u32, len);
        }
        i = j + 1;
    }
}

/// Blank, in a `<style>`'s content as written, what is not its text:
/// CDATA markers, comments and processing instructions (newlines kept,
/// so places do not move).
fn blank_markup(b: &mut [u8]) {
    let mut i = 0;
    while i < b.len() {
        let (open, close): (&[u8], &[u8]) = if b[i..].starts_with(b"<![CDATA[") {
            (b"<![CDATA[", b"")
        } else if b[i..].starts_with(b"]]>") {
            (b"]]>", b"")
        } else if b[i..].starts_with(b"<!--") {
            (b"<!--", b"-->")
        } else if b[i..].starts_with(b"<?") {
            (b"<?", b"?>")
        } else {
            i += 1;
            continue;
        };
        let mut end = i + open.len();
        if !close.is_empty() {
            while end < b.len() && !b[end..].starts_with(close) {
                end += 1;
            }
            end = (end + close.len()).min(b.len());
        }
        for c in &mut b[i..end] {
            if *c != b'\n' {
                *c = b' ';
            }
        }
        i = end;
    }
}

/// Blank CSS comments (newlines kept).
fn blank_comments(b: &mut [u8]) {
    let mut i = 0;
    let mut q = 0u8;
    while i < b.len() {
        let c = b[i];
        if q != 0 {
            if c == b'\\' {
                i += 2;
                continue;
            }
            if c == q {
                q = 0;
            }
            i += 1;
            continue;
        }
        if c == b'"' || c == b'\'' {
            q = c;
            i += 1;
            continue;
        }
        if b[i..].starts_with(b"/*") {
            let mut end = i + 2;
            while end < b.len() && !b[end..].starts_with(b"*/") {
                end += 1;
            }
            end = (end + 2).min(b.len());
            for c in &mut b[i..end] {
                if *c != b'\n' {
                    *c = b' ';
                }
            }
            i = end;
            continue;
        }
        i += 1;
    }
}

/// The first `want` at or after `i` outside quotes, brackets and
/// parentheses, before `b.len()`.
fn find_top(b: &[u8], mut i: usize, want: u8) -> Option<usize> {
    let mut depth = 0i32;
    let mut q = 0u8;
    while i < b.len() {
        let c = b[i];
        if q != 0 {
            if c == b'\\' {
                i += 2;
                continue;
            }
            if c == q {
                q = 0;
            }
        } else if c == b'"' || c == b'\'' {
            q = c;
        } else if c == want && depth == 0 {
            return Some(i);
        } else if c == b'(' || c == b'[' || (c == b'{' && want != b'{') {
            depth += 1;
        } else if c == b')' || c == b']' || c == b'}' {
            depth -= 1;
        }
        i += 1;
    }
    None
}

/// The end of the at-rule or block starting at `i`: past its `;`, or past
/// the `}` matching its first `{`.
fn block_end(b: &[u8], mut i: usize) -> usize {
    let mut depth = 0i32;
    let mut q = 0u8;
    while i < b.len() {
        let c = b[i];
        if q != 0 {
            if c == b'\\' {
                i += 2;
                continue;
            }
            if c == q {
                q = 0;
            }
        } else if c == b'"' || c == b'\'' {
            q = c;
        } else if c == b';' && depth == 0 {
            return i + 1;
        } else if c == b'{' {
            depth += 1;
        } else if c == b'}' {
            depth -= 1;
            if depth <= 0 {
                return i + 1;
            }
        }
        i += 1;
    }
    b.len()
}

/// One declaration in `b[a..e]`: its property and value (trimmed,
/// `!important` taken off), and whether it is important. `None` for an
/// empty one, or one with no `:` (which CSS ignores).
fn declaration(b: &[u8], a: usize, e: usize) -> Option<(Sp, Sp, bool)> {
    let s = &b[a..e];
    let colon = s.iter().position(|&c| c == b':')?;
    let span = |from: usize, to: usize| -> Sp {
        let mut x = from;
        let mut y = to;
        while x < y && is_ws(b[x]) {
            x += 1;
        }
        while y > x && is_ws(b[y - 1]) {
            y -= 1;
        }
        Sp {
            a: x as u32,
            n: (y - x) as u32,
        }
    };
    let prop = span(a, a + colon);
    let mut val = span(a + colon + 1, e);
    let mut imp = false;
    let v = &b[val.a as usize..(val.a + val.n) as usize];
    if let Some(bang) = v.iter().rposition(|&c| c == b'!') {
        if trim(&v[bang + 1..]).eq_ignore_ascii_case(b"important") {
            imp = true;
            val = span(val.a as usize, val.a as usize + bang);
        }
    }
    if prop.n == 0 {
        return None;
    }
    Some((prop, val, imp))
}

fn is_ident_start(c: u8) -> bool {
    c.is_ascii_alphabetic() || c == b'_' || c == b'-' || c >= 0x80
}

/// The end of the identifier at `i`.
fn ident(b: &[u8], mut i: usize, end: usize) -> usize {
    while i < end && (b[i].is_ascii_alphanumeric() || b[i] == b'_' || b[i] == b'-' || b[i] >= 0x80)
    {
        i += 1;
    }
    i
}

/// An attribute selector at `b[i] == '['`: it, and where it ends.
fn attr_selector(b: &[u8], i: usize, end: usize) -> Option<(Simple, usize)> {
    let mut j = i + 1;
    while j < end && is_ws(b[j]) {
        j += 1;
    }
    let ns = j;
    j = ident(b, j, end);
    if j == ns {
        return None;
    }
    let name = Sp {
        a: ns as u32,
        n: (j - ns) as u32,
    };
    while j < end && is_ws(b[j]) {
        j += 1;
    }
    if b.get(j).copied() == Some(b']') {
        return Some((
            Simple {
                kind: S_ATTR,
                op: A_HAS,
                name,
                ..Simple::default()
            },
            j + 1,
        ));
    }
    let op = match (b.get(j), b.get(j + 1)) {
        (Some(b'='), _) => A_EQ,
        (Some(b'~'), Some(b'=')) => A_WORD,
        (Some(b'|'), Some(b'=')) => A_DASH,
        (Some(b'^'), Some(b'=')) => A_PREFIX,
        (Some(b'$'), Some(b'=')) => A_SUFFIX,
        (Some(b'*'), Some(b'=')) => A_SUB,
        _ => return None,
    };
    j += if op == A_EQ { 1 } else { 2 };
    while j < end && is_ws(b[j]) {
        j += 1;
    }
    let vs = j;
    match b.get(j) {
        Some(&q @ (b'"' | b'\'')) => {
            j += 1;
            while j < end && b[j] != q {
                j += 1;
            }
            j += 1;
        }
        _ => j = ident(b, j, end),
    }
    let val = Sp {
        a: vs as u32,
        n: (j.min(end) - vs) as u32,
    };
    while j < end && is_ws(b[j]) {
        j += 1;
    }
    if b.get(j).copied() != Some(b']') || j > end {
        // Flags (` i`, ` s`) and anything else: not read.
        return None;
    }
    Some((
        Simple {
            kind: S_ATTR,
            op,
            name,
            val,
        },
        j + 1,
    ))
}

/// A URL fragment with its `%`-escapes decoded into `out`: its length,
/// or `None` past `out`'s room.
fn unescape(f: &[u8], out: &mut [u8]) -> Option<usize> {
    let hex = |c: u8| (c as char).to_digit(16).map(|d| d as u8);
    let (mut n, mut k) = (0, 0);
    while k < f.len() {
        let mut c = f[k];
        if c == b'%' && k + 2 < f.len() {
            if let (Some(h), Some(l)) = (hex(f[k + 1]), hex(f[k + 2])) {
                c = h << 4 | l;
                k += 2;
            }
        }
        *out.get_mut(n)? = c;
        n += 1;
        k += 1;
    }
    Some(n)
}

fn unquote(s: &[u8]) -> &[u8] {
    if s.len() >= 2 && (s[0] == b'"' || s[0] == b'\'') && s[s.len() - 1] == s[0] {
        &s[1..s.len() - 1]
    } else {
        s
    }
}

/// A root length: absolute (CSS px) or a percentage of the viewport.
#[derive(Clone, Copy)]
enum Len {
    Abs(f64),
    Pct(f64),
}

impl Len {
    fn of(self, whole: f64) -> f64 {
        match self {
            Len::Abs(v) => v,
            Len::Pct(p) => whole * p / 100.0,
        }
    }
}

/// A number at the start of `s`, and the rest.
fn number(s: &[u8]) -> Option<(f64, &[u8])> {
    let mut i = 0;
    let mut neg = false;
    if i < s.len() && (s[i] == b'-' || s[i] == b'+') {
        neg = s[i] == b'-';
        i += 1;
    }
    let mut v = 0.0f64;
    let mut digits = 0;
    while i < s.len() && s[i].is_ascii_digit() {
        v = v * 10.0 + (s[i] - b'0') as f64;
        i += 1;
        digits += 1;
    }
    if i < s.len() && s[i] == b'.' {
        i += 1;
        let mut scale = 0.1;
        while i < s.len() && s[i].is_ascii_digit() {
            v += (s[i] - b'0') as f64 * scale;
            scale *= 0.1;
            i += 1;
            digits += 1;
        }
    }
    if digits == 0 {
        return None;
    }
    if i < s.len() && (s[i] == b'e' || s[i] == b'E') {
        let mut k = i + 1;
        let mut eneg = false;
        if k < s.len() && (s[k] == b'-' || s[k] == b'+') {
            eneg = s[k] == b'-';
            k += 1;
        }
        if k < s.len() && s[k].is_ascii_digit() {
            let mut e = 0i32;
            while k < s.len() && s[k].is_ascii_digit() {
                e = (e * 10 + (s[k] - b'0') as i32).min(400);
                k += 1;
            }
            for _ in 0..e {
                if eneg {
                    v /= 10.0;
                } else {
                    v *= 10.0;
                }
            }
            i = k;
        }
    }
    Some((if neg { -v } else { v }, &s[i..]))
}

/// The root's `width` or `height`: `auto`, a number, a length in an
/// absolute unit (or `em`, the initial 16 px), or a percentage.
fn root_length(v: &[u8]) -> Option<Len> {
    let v = trim(v);
    if v.eq_ignore_ascii_case(b"auto") {
        return Some(Len::Pct(100.0));
    }
    let (n, unit) = number(v)?;
    if n < 0.0 {
        return None;
    }
    let u = trim(unit);
    let px = |k: f64| Some(Len::Abs(n * k));
    if u.is_empty() || u.eq_ignore_ascii_case(b"px") {
        px(1.0)
    } else if u == b"%" {
        Some(Len::Pct(n))
    } else if u.eq_ignore_ascii_case(b"in") {
        px(96.0)
    } else if u.eq_ignore_ascii_case(b"cm") {
        px(96.0 / 2.54)
    } else if u.eq_ignore_ascii_case(b"mm") {
        px(96.0 / 25.4)
    } else if u.eq_ignore_ascii_case(b"q") {
        px(96.0 / 101.6)
    } else if u.eq_ignore_ascii_case(b"pt") {
        px(96.0 / 72.0)
    } else if u.eq_ignore_ascii_case(b"pc") || u.eq_ignore_ascii_case(b"em") {
        px(16.0)
    } else {
        None
    }
}

/// A `viewBox`: four numbers, separated by white space and commas.
fn view_box(v: &[u8]) -> Option<[f64; 4]> {
    let mut out = [0.0; 4];
    let mut s = v;
    for slot in out.iter_mut() {
        while let [c, r @ ..] = s {
            if !is_ws(*c) && *c != b',' {
                break;
            }
            s = r;
        }
        let (n, rest) = number(s)?;
        *slot = n;
        s = rest;
    }
    Some(out)
}

/// `v` in decimal, to three places, trailing zeros dropped.
fn fmt_num(v: f64, out: &mut [u8; 24]) -> usize {
    let neg = v < 0.0;
    let m = (if neg { -v } else { v } * 1000.0 + 0.5) as u64;
    let (int, frac) = (m / 1000, m % 1000);
    let mut n = 0;
    if neg && m > 0 {
        out[n] = b'-';
        n += 1;
    }
    let mut d = [0u8; 20];
    let mut k = 0;
    let mut x = int;
    loop {
        d[k] = b'0' + (x % 10) as u8;
        k += 1;
        x /= 10;
        if x == 0 {
            break;
        }
    }
    while k > 0 {
        k -= 1;
        out[n] = d[k];
        n += 1;
    }
    if frac > 0 {
        out[n] = b'.';
        n += 1;
        let f = [frac / 100, frac / 10 % 10, frac % 10];
        let mut last = 3;
        while last > 0 && f[last - 1] == 0 {
            last -= 1;
        }
        for &digit in &f[..last] {
            out[n] = b'0' + digit as u8;
            n += 1;
        }
    }
    n
}
