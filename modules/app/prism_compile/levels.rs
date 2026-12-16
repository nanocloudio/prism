//! Bidi embedding levels (UAX #9) resolved when the document compiles.
//!
//! A paragraph of static text alone with right-to-left text (Bidi_Class R,
//! AL or AN) or `direction: rtl` (`check_text` admits it) is given its
//! levels here (`bidi::resolve_implicit`: `check_text` refuses explicit
//! embedding, override and isolate characters there, so one isolating run
//! sequence is the whole algorithm's answer), over the items
//! the session's stream makes of it (`inline.rs`: white space collapsed to
//! one space between characters, none at either end). They follow its text
//! in the strings (`document::N_LEVELS`); the session reorders each line by
//! them (L1, L2) and mirrors paired brackets (L4), and resolves nothing.
//!
//! Refused, at the binding: text the model binds (`data-text`,
//! `data-field`) in a right-to-left paragraph, whose levels are not known
//! until it runs.

use super::super::shape::{self, bidi, utf8};
use super::*;

/// The most items a paragraph resolved here holds (`inline::BIDI_MAX`, of
/// the larger profile; `check_text` refuses more for either).
const MAX: usize = 512;

const _: () = assert!(LEVEL_NONE == bidi::NO_LEVEL);

impl C {
    /// The levels of text element `e`'s static text, just put in the
    /// strings (`rec`'s `N_TEXT`), where the session lays it out by them:
    /// put after it and counted in `N_TEXT_LEN` and `N_LEVELS`. Out of
    /// line: inlined into `emit`, it cost more.
    #[inline(never)]
    pub(super) fn bidi_levels(&mut self, e: u16, rec: &mut [u8; NODE]) {
        let el = self.els[e as usize];
        if el.kind != K_TEXT || !self.profile.has(profile::CAP_TEXT) {
            return;
        }
        if !self.text_alone(e) {
            self.para_levels(e, rec);
            return;
        }
        if el.st_rtl {
            for name in [&b"data-text"[..], b"data-field"] {
                if let Some(a) = self.attr(e, name) {
                    self.error(a.pos, msg!(b"text the model binds in a right-to-left paragraph (`direction: rtl`): Prism resolves bidi levels (UAX #9) when the document compiles, for static text"));
                }
            }
        }
        if rec[N_TEXT_KIND] != T_STATIC {
            return;
        }
        let mut orig = [0u8; MAX];
        let mut cps = [0u32; MAX];
        let mut n = 0;
        let mut needs = el.st_rtl;
        let s = self.bytes(el.text);
        let (mut i, mut space) = (0, false);
        while i < s.len() {
            let (cp, used) = utf8(fixed::at(s, i..));
            i += used.max(1);
            if matches!(cp, 0x20 | 0x09 | 0x0A | 0x0C | 0x0D) {
                space = n > 0;
                continue;
            }
            if n + 2 > MAX {
                // Refused by `check_text`.
                return;
            }
            if space {
                (*fixed::at_mut(&mut orig[..], n)) = bidi::WS;
                cps[n] = 0x20;
                n += 1;
                space = false;
            }
            (*fixed::at_mut(&mut orig[..], n)) = shape::bidi_class(cp);
            needs |= matches!(orig[n], bidi::R | bidi::AL | bidi::AN);
            cps[n] = cp;
            n += 1;
        }
        if !needs || n == 0 {
            return;
        }
        let mut levels = [0u8; MAX];
        implicit(
            fixed::at(&orig, ..n),
            fixed::at(&cps, ..n),
            el.st_rtl as u8,
            fixed::at_mut(&mut levels[..], ..n),
        );
        levels[n - 1] |= LEVELS_END;
        self.put_bytes(fixed::at(&levels, ..n));
        let len = u16_at(rec, N_TEXT_LEN).saturating_add(n as u16);
        put16(rec, N_TEXT_LEN, len);
        put16(rec, N_LEVELS, n as u16);
    }
}

/// The levels (UAX #9) of text of classes `orig` and code points `cps`
/// on a base of `dir` (1: right to left), without explicit controls, into
/// `levels`: one instance of the resolver for its callers.
#[inline(never)]
pub(super) fn implicit(orig: &[u8], cps: &[u32], dir: u8, levels: &mut [u8]) {
    let n = orig.len().min(cps.len()).min(levels.len()).min(MAX);
    let (mut cls, mut seq, mut link) = ([0u8; MAX], [0u16; MAX], [0u16; MAX]);
    let mut scratch = bidi::Scratch {
        cls: fixed::at_mut(&mut cls[..], ..n),
        seq: fixed::at_mut(&mut seq[..], ..n),
        link: fixed::at_mut(&mut link[..], ..n),
    };
    bidi::resolve_implicit(
        fixed::at(orig, ..n),
        |k| bidi::bracket(*fixed::at(cps, k)),
        Some(dir),
        fixed::at_mut(&mut levels[..], ..n),
        &mut scratch,
    );
}

/// An inline element's `unicode-bidi` (CSS Writing Modes 3 §2.2), as
/// `C::unicode_bidi` reads it.
const UB_NORMAL: u8 = 0;
const UB_EMBED: u8 = 1;
const UB_ISOLATE: u8 = 2;
const UB_OVERRIDE: u8 = 3;
const UB_ISOLATE_OVERRIDE: u8 = 4;
const UB_PLAINTEXT: u8 = 5;

/// The most entries a paragraph with inline elements resolves: its items
/// and the controls its inline elements stand for.
const PARA: usize = MAX + 64;

/// A paragraph with inline elements as UAX #9 sees it: its items, as the
/// session's stream yields them (`inline.rs`, `Stream`: white space
/// collapsed across the elements, none at either end; an inline box's
/// edges, which take no level, are not counted: `take_levels`), and the
/// controls that an inline element's `unicode-bidi` stands for (the reference engine's
/// the reference browser puts the same characters about its frames), which
/// are no items. A line break (`<br>`) ends a paragraph (the reference engine's
/// `kLineSeparator`, `ResolveParagraphWithinBlock`): the controls open
/// there are closed before it and opened again after.
struct Para {
    orig: crate::document::fixed::Arr<u8, PARA>,
    cps: crate::document::fixed::Arr<u32, PARA>,
    control: crate::document::fixed::Arr<bool, PARA>,
    /// An item the reference browser shapes apart from the item before: a control or a
    /// change of `direction` lies between them (`ContinueTextRunAcrossFrames`:
    /// `precedingControl`, the writing modes).
    apart: crate::document::fixed::Arr<bool, PARA>,
    n: usize,
    /// A collapsible space waits for the next item; controls met while it
    /// waits follow it.
    space: bool,
    started: bool,
    held: [u8; 16],
    nheld: usize,
    cut: bool,
    over: bool,
    /// The controls the open inline elements stand for, outermost first.
    open: [u8; 32],
    nopen: usize,
    /// Where each paragraph a line break ends, ends.
    ends: [u16; 32],
    nends: usize,
    /// The most edges its inline boxes add to the items (`BIDI_MAX`
    /// counts them).
    edges: usize,
}

impl Para {
    fn push(&mut self, cls: u8, cp: u32, control: bool) {
        if self.n == PARA {
            self.over = true;
            return;
        }
        self.orig[self.n] = cls;
        self.cps[self.n] = cp;
        self.control[self.n] = control;
        self.apart[self.n] = !control && self.cut;
        if !control {
            self.cut = false;
        }
        self.n += 1;
    }

    fn control(&mut self, cls: u8) {
        self.cut = true;
        if !self.space {
            self.push(cls, 0, true);
        } else if self.nheld < self.held.len() {
            self.held[self.nheld] = cls;
            self.nheld += 1;
        } else {
            self.over = true;
        }
    }

    /// The controls that waited for a space, now that it is gone or
    /// placed.
    fn flush(&mut self) {
        for k in 0..self.nheld {
            let c = *fixed::at(&self.held[..], k);
            self.push(c, 0, true);
        }
        self.nheld = 0;
    }

    /// An item that draws: a character of class `cls`, or an atomic
    /// inline (U+FFFC, as the reference engine gives one).
    fn item(&mut self, cls: u8, cp: u32) {
        if self.space {
            let cut = self.cut;
            self.cut = false;
            self.push(bidi::WS, 0x20, false);
            self.cut = cut;
            self.space = false;
            self.flush();
        }
        self.started = true;
        self.push(cls, cp, false);
    }

    fn text(&mut self, s: &[u8]) {
        let mut i = 0;
        while i < s.len() {
            let (cp, used) = utf8(fixed::at(s, i..));
            i += used.max(1);
            if matches!(cp, 0x20 | 0x09 | 0x0A | 0x0C | 0x0D) {
                self.space |= self.started;
                continue;
            }
            self.item(shape::bidi_class(cp), cp);
        }
    }

    /// A `<br>`: the space before it is removed, and it ends the
    /// paragraph (a line separator, white space).
    fn brk(&mut self) {
        self.space = false;
        self.flush();
        self.push(bidi::WS, 0x2028, false);
        for k in (0..self.nopen).rev() {
            let c = *fixed::at(&self.open[..], k);
            let pop = if matches!(c, bidi::LRI | bidi::RLI | bidi::FSI) {
                bidi::PDI
            } else {
                bidi::PDF
            };
            self.push(pop, 0, true);
        }
        if self.nends < self.ends.len() {
            self.ends[self.nends] = self.n as u16;
            self.nends += 1;
        } else {
            self.over = true;
        }
        for k in 0..self.nopen {
            let c = *fixed::at(&self.open[..], k);
            self.push(c, 0, true);
        }
        self.cut |= self.nopen > 0;
        self.started = false;
    }
}

impl C {
    /// The paragraph (text element) element `e` is in: itself, or the
    /// text element an inline element is in.
    pub(super) fn para_of(&self, e: u16) -> u16 {
        let mut a = e;
        while a != NO && self.els[a as usize].kind == K_RUN {
            a = self.els[a as usize].parent;
        }
        if a == NO {
            e
        } else {
            a
        }
    }

    /// Inline element `e`'s `unicode-bidi`: its own rules' under no
    /// condition, else an isolate where it has a `dir` (HTML's
    /// presentational hint), else `normal`.
    fn unicode_bidi(&mut self, e: u16) -> u8 {
        let mut ms = [Match {
            spec: 0,
            order: 0,
            rule: 0,
            cond: Cond::True,
        }; MAX_MATCH];
        let (diag, errors) = (self.diag_len, self.errors);
        let n = self.matches(e, &mut ms);
        self.diag_len = diag;
        self.errors = errors;
        let mut v = None;
        for m in fixed::at(&ms, ..n) {
            if m.cond != Cond::True {
                continue;
            }
            let rule = self.rules[m.rule as usize];
            for d in rule.decl..rule.decl + rule.ndecl {
                let decl = self.decls[d as usize];
                if self.bytes(decl.prop) == b"unicode-bidi" {
                    v = Some(match as_word(self.bytes(decl.val)) {
                        "embed" => UB_EMBED,
                        "isolate" => UB_ISOLATE,
                        "bidi-override" => UB_OVERRIDE,
                        "isolate-override" => UB_ISOLATE_OVERRIDE,
                        "plaintext" => UB_PLAINTEXT,
                        _ => UB_NORMAL,
                    });
                }
            }
        }
        v.unwrap_or(if self.attr(e, b"dir").is_some() {
            UB_ISOLATE
        } else {
            UB_NORMAL
        })
    }

    /// Whether paragraph `b` is laid out by bidi levels the compiler
    /// resolves: it is right to left, or holds right-to-left text, or an
    /// inline element in it embeds, isolates or overrides, or turns its
    /// direction.
    pub(super) fn para_bidi(&mut self, b: u16) -> bool {
        let el = self.els[b as usize];
        if el.st_rtl {
            return true;
        }
        let rtl = |s: &[u8]| {
            let mut i = 0;
            while i < s.len() {
                let (cp, used) = utf8(fixed::at(s, i..));
                if super::fonts::rtl_class(cp) {
                    return true;
                }
                i += used.max(1);
            }
            false
        };
        if el.has_text && rtl(self.bytes(el.text)) {
            return true;
        }
        let mut c = el.first;
        while c != NO && self.within(c, b) {
            let ce = self.els[c as usize];
            if !ce.skip && ce.kind == K_RUN {
                if ce.has_text && rtl(self.bytes(ce.text)) {
                    return true;
                }
                if !ce.anon && (ce.st_rtl || self.unicode_bidi(c) != UB_NORMAL) {
                    return true;
                }
            }
            c = self.pre_next(c);
        }
        false
    }

    /// The levels of text element `e`'s inline content (it has inline
    /// elements), where its paragraph needs them (`para_bidi`): put after
    /// it in the strings, as its text (`N_TEXT`, which it has not
    /// otherwise), counted by `N_LEVELS`, for the session (`inline.rs`,
    /// `take_levels`). An item the reference browser shapes apart from the one before
    /// (a control between them) carries `LEVEL_APART`.
    pub(super) fn para_levels(&mut self, e: u16, rec: &mut [u8; NODE]) {
        if !self.para_bidi(e) {
            return;
        }
        let mut p = Para {
            orig: crate::document::fixed::Arr([0; PARA]),
            cps: crate::document::fixed::Arr([0; PARA]),
            control: crate::document::fixed::Arr([false; PARA]),
            apart: crate::document::fixed::Arr([false; PARA]),
            n: 0,
            space: false,
            started: false,
            held: [0; 16],
            nheld: 0,
            cut: false,
            over: false,
            open: [0; 32],
            nopen: 0,
            ends: [0; 32],
            nends: 0,
            edges: 0,
        };
        if !self.para_walk(e, &mut p) {
            return;
        }
        // A space waiting at the end is removed (its held controls stay).
        p.flush();
        let items = (0..p.n).filter(|&k| !p.control[k]).count();
        let pos = self.els[e as usize].pos;
        #[allow(
            clippy::manual_contains,
            reason = "slice::contains links memchr into a PIC module; a soft hyphen in a bidi paragraph is looked for by hand"
        )]
        let shy = p.cps[..p.n].iter().any(|&c| c == 0xAD);
        if let Some(msg) = self.para_refusal(e, items + p.edges, shy) {
            self.error(pos, msg);
            return;
        }
        if !self.long_para(pos, items + p.edges) {
            return;
        }
        if p.over || items == 0 {
            if p.over {
                self.error(pos, msg!(b"a paragraph whose bidi levels Prism resolves (right-to-left text, or a right-to-left paragraph) is at most 512 characters"));
            }
            return;
        }
        let n = p.n;
        let mut levels = [0u8; PARA];
        let (mut cls, mut seq, mut link) = ([0u8; PARA], [0u16; PARA], [0u16; PARA]);
        let dir = Some(self.els[e as usize].st_rtl as u8);
        let cps = p.cps;
        // Each paragraph a line break ends, and the last.
        let mut from = 0;
        for k in 0..=p.nends {
            let to = if k < p.nends {
                (*fixed::at(&p.ends[..], k)) as usize
            } else {
                n
            };
            if to > from {
                let mut scratch = bidi::Scratch {
                    cls: fixed::at_mut(&mut cls[..], ..to - from),
                    seq: fixed::at_mut(&mut seq[..], ..to - from),
                    link: fixed::at_mut(&mut link[..], ..to - from),
                };
                bidi::resolve(
                    fixed::at(&p.orig, from..to),
                    |k| bidi::bracket(cps[from + k]),
                    dir,
                    fixed::at_mut(&mut levels[..], from..to),
                    &mut scratch,
                );
            }
            from = to;
        }
        let mut out = [0u8; MAX];
        let mut m = 0;
        for (k, &lv) in levels[..n].iter().enumerate() {
            if p.control[k] {
                continue;
            }
            let mut l = lv;
            if l != LEVEL_NONE && l >= LEVEL_APART - 1 {
                self.error(pos, msg!(b"inline elements embedded deeper than 61 levels: Prism keeps a bit of the level byte for where shaping breaks"));
                return;
            }
            // A left-to-right letter laid out right to left (an override):
            // The reference browser shapes it in its script's own direction, the run
            // reversed (HarfBuzz `hb_ensure_native_direction`), so its
            // kerning and ligatures are visual; Prism's are logical.
            if l != LEVEL_NONE && l & 1 == 1 && p.orig[k] == bidi::L {
                self.error(pos, msg!(b"a left-to-right letter overridden to right to left: the browser shapes it reversed in its own direction (kerning and ligatures in visual order), which Prism does not yet"));
                return;
            }
            if p.apart[k] && l != LEVEL_NONE {
                l |= LEVEL_APART;
            }
            (*fixed::at_mut(&mut out[..], m)) = l;
            m += 1;
        }
        (*fixed::at_mut(&mut out[..], m - 1)) |= LEVELS_END;
        let off = self.put_bytes(fixed::at(&out, ..m));
        rec[N_TEXT_KIND] = T_STATIC;
        put32(rec, N_TEXT, off as u32);
        put16(rec, N_TEXT_LEN, m as u16);
        put16(rec, N_LEVELS, m as u16);
    }

    /// Whether element `e` has a row under a condition that sets any of
    /// `mask`.
    fn cond_sets(&self, e: u16, mask: u32) -> bool {
        let el = self.els[e as usize];
        (el.row_first..el.row_first + el.row_count).any(|r| {
            let row = self.rows[r as usize];
            row.cond.is_some() && row.st.mask & mask != 0
        })
    }

    /// Element `e`'s inline content onto `p`, in the order the session
    /// reads it (its own text, then its children);
    /// `false` (reported) where Prism cannot lay it out by resolved
    /// levels: bound text, an out-of-flow box, an inline element whose
    /// edges or display change under a condition (its items would), or
    /// one that paints a gradient, an effect or a relative offset across
    /// the fragments the reference browser splits it into at each bidi run.
    fn para_walk(&mut self, e: u16, p: &mut Para) -> bool {
        let el = self.els[e as usize];
        let run = el.kind == K_RUN && !el.anon;
        let mut close = [0u8; 2];
        let mut nclose = 0;
        if run {
            if self.attr(e, b"data-text").is_some() || self.attr(e, b"data-field").is_some() {
                self.error(el.pos, msg!(b"bound text in a paragraph whose bidi levels Prism resolves (right-to-left text, or a right-to-left paragraph, or one whose inline elements embed or isolate)"));
                return false;
            }
            let why = (el.row_first..el.row_first + el.row_count)
                .any(|r| self.rows[r as usize].st.mask & (M_GRADIENT | M_SHIFT | M_EFFECT) != 0)
                || self.cond_sets(e, M_PAD | M_BORDER | M_MARGIN | M_DISPLAY);
            if why {
                self.error(el.pos, msg!(b"an inline element with a gradient, an effect or a relative offset, or whose margin, border, padding or display changes under a condition, in a paragraph whose bidi levels Prism resolves: the browser splits it at each bidi run, Prism only its background, borders and decoration"));
                return false;
            }
            let edged = el.st_pad != [0; 4] || el.st_border != [0; 4] || el.st_margin != [0; 4];
            // A session without `bidi_layout` places a resolved block's
            // items in logical order and draws only its glyphs reordered
            // (`inline.rs`).
            if (el.is_br
                || edged
                || (el.row_first..el.row_first + el.row_count).any(|r| {
                    let st = &self.rows[r as usize].st;
                    st.mask & (M_DECOR | M_ALIGN) != 0 || st.mask & M_BG != 0 && st.bg[3] != 0
                }))
                && !self.takes(el.pos, profile::CAP_BIDI_LAYOUT, msg!(b"it does not split an inline element drawing a box (margin, border, padding, background, decoration or alignment), or place a line break, in a paragraph whose bidi levels Prism resolves"))
            {
                return false;
            }
            if el.is_br {
                p.brk();
            }
            p.edges += 2 * edged as usize;
            let rtl = el.st_rtl;
            let turns = el.parent != NO && rtl != self.els[el.parent as usize].st_rtl;
            let (open, shut): (&[u8], &[u8]) = match self.unicode_bidi(e) {
                UB_EMBED if rtl => (&[bidi::RLE], &[bidi::PDF]),
                UB_EMBED => (&[bidi::LRE], &[bidi::PDF]),
                UB_ISOLATE if self.auto_dir(e) => (&[bidi::FSI], &[bidi::PDI]),
                UB_ISOLATE if rtl => (&[bidi::RLI], &[bidi::PDI]),
                UB_ISOLATE => (&[bidi::LRI], &[bidi::PDI]),
                UB_OVERRIDE if rtl => (&[bidi::RLO], &[bidi::PDF]),
                UB_OVERRIDE => (&[bidi::LRO], &[bidi::PDF]),
                UB_ISOLATE_OVERRIDE if rtl => (&[bidi::RLI, bidi::RLO], &[bidi::PDF, bidi::PDI]),
                UB_ISOLATE_OVERRIDE => (&[bidi::LRI, bidi::LRO], &[bidi::PDF, bidi::PDI]),
                UB_PLAINTEXT => (&[bidi::FSI], &[bidi::PDI]),
                _ => (&[], &[]),
            };
            for &c in open {
                p.control(c);
                if p.nopen < p.open.len() {
                    p.open[p.nopen] = c;
                    p.nopen += 1;
                } else {
                    p.over = true;
                }
            }
            nclose = shut.len();
            fixed::put(&mut close, 0, shut);
            p.cut |= turns;
        }
        if el.has_text {
            p.text(self.bytes(el.text));
        }
        let mut c = el.first;
        while c != NO {
            let ce = self.els[c as usize];
            let next = ce.next;
            // An absolutely positioned box whose containing block is an
            // inline element here: its fragments are in visual order.
            if run && el.st_position != P_STATIC && ce.st_position == P_ABSOLUTE {
                self.error(ce.pos, msg!(b"an absolutely positioned box whose containing block is an inline element in a paragraph whose bidi levels Prism resolves"));
                return false;
            }
            if ce.skip || self.boxless(c) {
                c = next;
                continue;
            }
            if ce.kind != K_RUN {
                // An atomic inline: U+FFFC, a neutral (the reference engine's
                // `kObjectSubstitute`).
                if matches!(ce.st_position, P_ABSOLUTE | P_FIXED) || self.cond_sets(c, M_DISPLAY) {
                    self.error(ce.pos, msg!(b"an out-of-flow box, or a box hidden under a condition, in a paragraph whose bidi levels Prism resolves"));
                    return false;
                }
                if !self.takes(ce.pos, profile::CAP_BIDI_LAYOUT, msg!(b"it places no atomic inline in a paragraph whose bidi levels Prism resolves")) {
                    return false;
                }
                p.item(bidi::ON, 0xFFFC);
            } else if !self.para_walk(c, p) {
                return false;
            }
            c = next;
        }
        if run {
            for &k in fixed::at(&close, ..nclose) {
                p.control(k);
            }
            p.nopen = p.nopen.saturating_sub(nclose);
            if el.parent != NO && el.st_rtl != self.els[el.parent as usize].st_rtl {
                p.cut = true;
            }
        }
        true
    }
}

impl C {
    /// Whether element `e`'s direction is HTML's auto-directionality:
    /// `dir="auto"`, or a `<bdi>` without `dir` (HTML §3.2.6.4).
    pub(super) fn auto_dir(&self, e: u16) -> bool {
        match self.attr(e, b"dir") {
            Some(a) => self.bytes(a.val).eq_ignore_ascii_case(b"auto"),
            None => self.tag_is(e, b"bdi"),
        }
    }

    /// Whether the first strong character (L, R or AL) of element `e`'s
    /// text, in tree order, is right to left, past the elements with a
    /// `dir` and `<bdi>`s in it, as HTML's auto-directionality finds it;
    /// `None` with none.
    pub(super) fn first_strong(&self, e: u16) -> Option<bool> {
        let el = self.els[e as usize];
        if el.has_text {
            let t = self.bytes(el.text);
            let mut i = 0;
            while i < t.len() {
                let (cp, used) = utf8(fixed::at(t, i..));
                match shape::bidi_class(cp) {
                    bidi::L => return Some(false),
                    bidi::R | bidi::AL => return Some(true),
                    _ => {}
                }
                i += used.max(1);
            }
        }
        let mut c = el.first;
        while c != NO {
            let ce = self.els[c as usize];
            // Past an element with a valid `dir` (HTML §3.2.6.4).
            if !ce.skip && self.dir_word(c) == 0 && !self.tag_is(c, b"bdi") {
                if let Some(v) = self.first_strong(c) {
                    return Some(v);
                }
            }
            c = ce.next;
        }
        None
    }
}
