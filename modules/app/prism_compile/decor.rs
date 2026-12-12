//! Text decoration lines (CSS Text Decoration 4 §2-§4), resolved when the
//! document compiles, as the reference browser draws them
//! (as the reference browser collects them):
//!
//! - A box's lines (`text-decoration-line`, its style, colour and
//!   thickness) are drawn across the text of the box and of its in-flow
//!   descendants, not into an atomic inline (an inline block, an image) or
//!   a float or an absolutely positioned box, which draw their own. Each
//!   line takes its place and thickness from the decorating box's font
//!   (its first face's `post` and `OS/2` metrics, `document::decor_place`)
//!   and its colour from that box (`currentColor` is its `color`); its
//!   underline's position and offset are the decorating box's
//!   (`text-underline-position`, `text-underline-offset`, inherited).
//! - Each text node is given every line its text draws, outermost box's
//!   first (`M_DECOR` rows); the session draws them per run of one text
//!   node on a line, as a reference browser text frame does (`inline.rs`).
//!
//! - `dashed` and `dotted` lines are cut as the reference browser cuts them: dashes three
//!   thicknesses long and as far apart, dots one thickness across two
//!   apart (round past 2px, else square), all from the left edge of the
//!   border box of the block the line is laid out in, on the nearest
//!   device pixel (`inline.rs`).
//!
//! `wavy`: the reference browser's wave, three thicknesses
//! high, its cycles from the same left edge (`draw::wavy_line`).
//!
//! Refused, at the declaration or the text: a line under a condition;
//! `wavy` thicker than 2 device pixels (the reference browser antialiases the wave
//! then), and `dotted` thicker than
//! 64px (the reference browser tiles its dots across the line then); a line propagated onto text a `vertical-align` lifts off
//! its line's baseline; more than `MAX_LINES` lines on a text; and an
//! underline or overline that `text-decoration-skip-ink` (`auto`, the
//! initial value) would cut: where a glyph's ink reaches into the band
//! about the line the reference browser keeps clear (`decor_place`), judged from the
//! glyph's bitmap in the strike the session draws (exact for `a8`, a
//! pixel's margin for `a1`), and for text the model binds, whose glyphs
//! the compiler cannot see. CJK text, which the reference browser does not skip under
//! `auto`, is drawn through.

use super::super::abi::contracts::glyph_pack as gp;
use super::super::shape::{self, segment};
use super::*;

/// The most elements whose own rules draw lines.
pub const MAX_OWN: usize = 254;

/// Which longhands a declaration set (`Own::set`).
const L_LINE: u8 = 1;
const L_STYLE: u8 = 2;
const L_COLOR: u8 = 4;
const L_THICK: u8 = 8;
/// `Own::lines`: underline, overline, line-through.
const UNDER: u8 = 1;
const OVER: u8 = 2;
const THROUGH: u8 = 4;
/// `Own::style`.
const ST_SOLID: u8 = 0;
const ST_DOUBLE: u8 = 1;
const ST_DASHED: u8 = 2;
const ST_DOTTED: u8 = 3;
const ST_WAVY: u8 = 4;
/// The thickest `dotted` line drawn, CSS pixels: the reference browser's dot is at
/// most 64px across (`line_dec.rs`), tiled down a thicker line. A dash is
/// three thicknesses long at any thickness (`draw::dashed_line`).
const DOT_MAX: i16 = 64;
/// `Own::thick`'s kind: `auto`, `from-font`, fx, hundredths of a percent.
const T_AUTO: u8 = 0;
const T_FONT: u8 = 1;
const T_PX: u8 = 2;
const T_PCT: u8 = 3;

/// An element's own decoration longhands, as its unconditional rules set
/// them; `pos` the declaration that set its lines, `bad` once refused.
#[derive(Clone, Copy)]
pub struct Own {
    set: u8,
    lines: u8,
    style: u8,
    color: Option<[u8; 4]>,
    thick: (u8, i32),
    pos: u32,
    bad: bool,
}

pub const OWN0: Own = Own {
    set: 0,
    lines: 0,
    style: ST_SOLID,
    color: None,
    thick: (T_AUTO, 0),
    pos: 0,
    bad: false,
};

/// Whether `p` is a property this pass resolves.
pub fn decor_prop(p: &[u8]) -> bool {
    p.starts_with(b"text-decoration") || p.starts_with(b"text-underline-")
}

impl Own {
    /// Apply `text-decoration` or one of its longhands, `v` its value with
    /// lengths in px; `false` when it is malformed.
    fn apply(&mut self, p: &[u8], v: &[u8], pos: u32) -> bool {
        let short = p == b"text-decoration";
        let mut o = *self;
        if short {
            o.set = L_LINE | L_STYLE | L_COLOR | L_THICK;
            (o.lines, o.style, o.color, o.thick) = (0, ST_SOLID, None, (T_AUTO, 0));
        } else if p == b"text-decoration-line" {
            o.lines = 0;
        }
        let mut i = 0;
        let mut seen = 0u8;
        while let Some(w) = word(v, &mut i) {
            let line = match as_word(w) {
                "underline" => UNDER,
                "overline" => OVER,
                "line-through" => THROUGH,
                // The reference browser draws no spelling or grammar error lines in text
                // no spell checker reads.
                "blink" | "none" | "spelling-error" | "grammar-error" => 0,
                _ => 0xFF,
            };
            let style = match as_word(w) {
                "solid" => Some(ST_SOLID),
                "double" => Some(ST_DOUBLE),
                "dashed" => Some(ST_DASHED),
                "dotted" => Some(ST_DOTTED),
                "wavy" => Some(ST_WAVY),
                _ => None,
            };
            if (short || p == b"text-decoration-line") && line != 0xFF {
                // `none` and the error lines stand alone.
                let alone = line == 0 && w != b"blink";
                if seen & L_LINE != 0 && (alone || seen & 0x80 != 0) {
                    return false;
                }
                o.lines |= line;
                o.set |= L_LINE;
                seen |= L_LINE | if alone { 0x80 } else { 0 };
                if line != 0 {
                    o.pos = pos;
                }
            } else if (short || *p == *b"text-decoration-style") && style.is_some() {
                o.style = style.unwrap_or(ST_SOLID);
                o.set |= L_STYLE;
                seen |= L_STYLE;
            } else if (short || *p == *b"text-decoration-thickness") && thickness(w).is_some() {
                o.thick = thickness(w).unwrap_or((T_AUTO, 0));
                o.set |= L_THICK;
                seen |= L_THICK;
            } else if (short || *p == *b"text-decoration-color")
                && (w.eq_ignore_ascii_case(b"currentcolor") || color(w).is_some())
            {
                o.color = color(w);
                o.set |= L_COLOR;
                seen |= L_COLOR;
            } else {
                return false;
            }
        }
        *self = o;
        true
    }

    /// `self` with the longhands `over` sets taken from it.
    fn under(self, over: Own) -> Own {
        let mut o = self;
        if over.set & L_LINE != 0 {
            (o.lines, o.pos) = (over.lines, over.pos);
        }
        if over.set & L_STYLE != 0 {
            o.style = over.style;
        }
        if over.set & L_COLOR != 0 {
            o.color = over.color;
        }
        if over.set & L_THICK != 0 {
            o.thick = over.thick;
        }
        o.set |= over.set;
        o
    }
}

/// `text-decoration-thickness`: `auto`, `from-font`, px or a percentage.
fn thickness(w: &[u8]) -> Option<(u8, i32)> {
    if w.eq_ignore_ascii_case(b"auto") {
        Some((T_AUTO, 0))
    } else if w.eq_ignore_ascii_case(b"from-font") {
        Some((T_FONT, 0))
    } else if let Some(p) = pct(w) {
        Some((T_PCT, p))
    } else {
        px_fx(w).map(|f| (T_PX, f))
    }
}

/// A length that may be negative, px, or a percentage (`true`, in
/// hundredths).
fn signed(w: &[u8]) -> Option<(bool, i32)> {
    let (neg, r) = match w.strip_prefix(b"-") {
        Some(r) => (true, r),
        None => (false, w),
    };
    let s = if neg { -1 } else { 1 };
    pct(r)
        .map(|p| (true, s * p))
        .or_else(|| px_fx(r).map(|f| (false, s * f)))
}

impl C {
    /// A decoration declaration `d` of element `e`, in a rule `ua` or not,
    /// under `cond`, folded into its own longhands (`own`: the user
    /// agent's, then the author's). Inherited ones (`text-underline-*`,
    /// `-skip-ink`) are read where they are used (`inherited`); here they
    /// are only checked.
    pub(super) fn decor_decl(&mut self, e: u16, d: Decl, cond: Cond, ua: bool, own: &mut [Own; 2]) {
        let mut buf = [0u8; 128];
        let Some(n) = self.decor_value(e, d, &mut buf) else {
            return;
        };
        let v = fixed::at(&buf, ..n);
        let mut pb = [0u8; 32];
        let pn = (d.prop.n as usize).min(32);
        fixed::put(&mut pb, 0, fixed::at(self.bytes(d.prop), ..pn));
        let p = fixed::at(&pb, ..pn);
        if cond != Cond::True {
            self.error_span(
                d.pos,
                msg!(b"a text decoration applies under no condition in Prism (it resolves lines when it compiles): "),
                d.prop,
                b"",
            );
            return;
        }
        if matches!(as_word(v), "initial" | "unset" | "revert" | "revert-layer") {
            let o = &mut own[!ua as usize];
            *o = o.under(Own {
                set: match as_word(p) {
                    "text-decoration" => L_LINE | L_STYLE | L_COLOR | L_THICK,
                    "text-decoration-line" => L_LINE,
                    "text-decoration-style" => L_STYLE,
                    "text-decoration-color" => L_COLOR,
                    "text-decoration-thickness" => L_THICK,
                    _ => 0,
                },
                ..OWN0
            });
            return;
        }
        let ok = match as_word(p) {
            "text-underline-offset" => v == b"auto" || signed(v).is_some(),
            "text-underline-position" => {
                let mut i = 0;
                let mut ok = true;
                while let Some(w) = word(v, &mut i) {
                    ok &= matches!(
                        as_word(w),
                        "auto" | "under" | "from-font" | "left" | "right"
                    );
                }
                ok
            }
            "text-decoration-skip-ink" => matches!(as_word(v), "auto" | "none" | "all"),
            "text-decoration"
            | "text-decoration-line"
            | "text-decoration-style"
            | "text-decoration-color"
            | "text-decoration-thickness" => own[!ua as usize].apply(p, v, d.pos),
            _ => false,
        };
        if !ok {
            self.error_span(
                d.pos,
                msg!(b"a text decoration Prism does not read (`inherit`, `text-decoration-skip`, `text-decoration-inset` and the like are not drawn): "),
                d.prop,
                b"",
            );
        }
    }

    /// Value `v` of declaration `d` on `e`, its `em`, `calc()` and the like
    /// resolved to px, lower case, in `out`: its length, or `None` when
    /// refused (reported).
    fn decor_value(&mut self, e: u16, d: Decl, out: &mut [u8; 128]) -> Option<usize> {
        let mut pb = [0u8; 32];
        let pn = (d.prop.n as usize).min(32);
        fixed::put(&mut pb, 0, fixed::at(self.bytes(d.prop), ..pn));
        let mut vb = [0u8; 96];
        let vn = (d.val.n as usize).min(96);
        fixed::put(&mut vb, 0, fixed::at(self.bytes(d.val), ..vn));
        let mut eb = [0u8; 128];
        let v: &[u8] =
            match self.em_value(e, d, fixed::at(&pb, ..pn), fixed::at(&vb, ..vn), &mut eb) {
                Ok(Some(n)) => fixed::at(&eb, ..n),
                Ok(None) => fixed::at(&vb, ..vn),
                Err(()) => return None,
            };
        let mut mb = [0u8; 128];
        let v: &[u8] = match math_values(v, &mut mb, f64::NAN) {
            Some(Some(n)) => fixed::at(&mb, ..n),
            Some(None) => v,
            None => {
                self.error_span(
                    d.pos,
                    msg!(
                        b"`calc()` and the like are resolved to px, or to a percentage, not both: "
                    ),
                    d.prop,
                    b"",
                );
                return None;
            }
        };
        let n = v.len().min(128);
        for (o, c) in out.iter_mut().zip(fixed::at(v, ..n)) {
            *o = c.to_ascii_lowercase();
        }
        Some(n)
    }

    /// Record element `e`'s own lines (`own`: the user agent's and the
    /// author's longhands), when it has any.
    pub(super) fn decor_own(&mut self, e: u16, own: [Own; 2]) {
        let o = own[0].under(own[1]);
        self.dec_of[e as usize] = 0;
        if o.lines == 0 {
            return;
        }
        if self.ndec_own >= MAX_OWN {
            self.error(
                o.pos,
                msg!(b"more than 254 elements draw text decoration lines"),
            );
            return;
        }
        self.dec_own[self.ndec_own] = o;
        self.ndec_own += 1;
        self.dec_of[e as usize] = self.ndec_own as u8;
    }

    /// The own lines of an element the styles pass skips: the root, no
    /// box of the image, whose lines reach every text; and a `display:
    /// contents` element, whose lines are refused.
    pub(super) fn decor_skipped(&mut self, e: u16) {
        if e == NO {
            return;
        }
        let mut ms = [Match {
            spec: 0,
            order: 0,
            rule: 0,
            cond: Cond::True,
        }; MAX_MATCH];
        let n = self.matches(e, &mut ms);
        let mut own = [OWN0; 2];
        for m in fixed::at(&ms, ..n) {
            let rule = self.rules[m.rule as usize];
            for d in rule.decl..rule.decl + rule.ndecl {
                let decl = self.decls[d as usize];
                if decor_prop(self.bytes(decl.prop)) {
                    self.decor_decl(e, decl, m.cond, rule.ua, &mut own);
                }
            }
        }
        self.decor_own(e, own);
        if e != self.html && self.dec_of[e as usize] != 0 {
            let pos = self.dec_own[self.dec_of[e as usize] as usize - 1].pos;
            self.dec_of[e as usize] = 0;
            self.error(
                pos,
                msg!(
                    b"a text decoration on a `display: contents` element is not drawn by Prism yet"
                ),
            );
        }
    }

    /// The last unconditional value of inherited property `p` on `e` or the
    /// nearest ancestor setting it, in `out`, and that element; `None`
    /// for its initial value.
    fn inherited(&mut self, e: u16, p: &[u8], out: &mut [u8; 128]) -> Option<(u16, usize)> {
        let mut a = e;
        let mut ms = [Match {
            spec: 0,
            order: 0,
            rule: 0,
            cond: Cond::True,
        }; MAX_MATCH];
        while a != NO {
            let el = self.els[a as usize];
            if !el.anon && el.kind != K_EACH {
                let n = self.matches(a, &mut ms);
                let mut found = None;
                for m in fixed::at(&ms, ..n) {
                    let rule = self.rules[m.rule as usize];
                    for d in rule.decl..rule.decl + rule.ndecl {
                        let decl = self.decls[d as usize];
                        if self.bytes(decl.prop) == p && m.cond == Cond::True {
                            found = Some(decl);
                        }
                    }
                }
                if let Some(d) = found {
                    let n = self.decor_value(a, d, out)?;
                    return match as_word(fixed::at(&out[..], ..n)) {
                        "inherit" | "unset" => self.inherited(self.inh_parent(a), p, out),
                        "initial" | "revert" | "revert-layer" => None,
                        _ => Some((a, n)),
                    };
                }
            }
            a = self.inh_parent(a);
        }
        None
    }

    /// Element `e`'s lines (its own and those reaching it from the boxes
    /// it is in), outermost first, into `out`: how many. Refused (at their
    /// declarations) where Prism would not draw them as the reference browser does.
    pub(super) fn decor_set(&mut self, e: u16, out: &mut [Decor; MAX_LINES]) -> usize {
        // The boxes whose lines reach `e`: up the box tree to the first
        // that stops them (an atomic inline, a float, an absolutely
        // positioned box), and whether a box between lifts `e`'s text off
        // their baseline.
        let mut chain = [(NO, false); 24];
        let mut nc = 0;
        let (mut p, mut lifted) = (e, false);
        while p != NO {
            let el = self.els[p as usize];
            // A relatively positioned inline: its glyphs are drawn where
            // the line put them.
            lifted |= el.kind == K_RUN && el.st_position != P_STATIC;
            if self.dec_of[p as usize] != 0 && nc < chain.len() {
                chain[nc] = (p, lifted);
                nc += 1;
            }
            let parent = self.layout_parent(p);
            let pk = if parent == NO {
                NO as u8
            } else {
                self.els[parent as usize].kind
            };
            let atom = el.kind != K_RUN && matches!(pk, K_TEXT | K_RUN);
            // Quirks mode: none reach into an HTML `table` (the reference engine's
            // `quirks.rs`).
            let table = self.quirks && self.tag_is(p, b"table");
            if atom || table || out_of_flow(el.st_position) || el.any_float != 0 {
                break;
            }
            // `vertical-align: top` or `bottom` (`M_ALIGN`, its rows
            // pushed already: ancestors come first, `e` has just had its own).
            let end = if p == e {
                self.nrows
            } else {
                (el.row_first + el.row_count) as usize
            };
            lifted |= el.kind == K_RUN
                && self.rows[el.row_first as usize..end]
                    .iter()
                    .any(|r| r.mask & M_ALIGN != 0 && r.align != ALIGN_STRETCH);
            p = if parent == NO && p != self.html {
                self.html
            } else {
                parent
            };
        }
        let mut n = 0;
        for &(b, lifted) in (*fixed::at(&chain[..], ..nc)).iter().rev() {
            let k = self.dec_of[b as usize] as usize - 1;
            let o = self.dec_own[k];
            if o.bad {
                continue;
            }
            let fail = |c: &mut C, msg: &[u8]| {
                c.error(o.pos, msg);
                c.dec_own[k].bad = true;
            };
            if lifted {
                fail(self, msg!(b"a text decoration over text that `vertical-align` lifts off the line's baseline, or `position` moves, is not drawn by Prism yet"));
                continue;
            }
            let Some(d) = self.decor_of(b, &o) else {
                self.dec_own[k].bad = true;
                continue;
            };
            for (bit, line) in [(UNDER, DL_UNDER), (OVER, DL_OVER), (THROUGH, DL_THROUGH)] {
                if o.lines & bit == 0 {
                    continue;
                }
                if n == MAX_LINES {
                    let pos = self.els[e as usize].pos;
                    self.error(
                        pos,
                        msg!(b"more than 4 text decoration lines over one text"),
                    );
                    return n;
                }
                (*fixed::at_mut(&mut out[..], n)) = Decor {
                    flags: d.flags | line,
                    ..d
                };
                n += 1;
            }
        }
        n
    }

    /// The line decorating box `b` with own longhands `o` draws, less which
    /// line it is; `None` where refused (reported).
    fn decor_of(&mut self, b: u16, o: &Own) -> Option<Decor> {
        let el = self.els[b as usize];
        let font = if el.kind == K_TEXT || el.kind == K_RUN {
            el.font_ix
        } else {
            self.font_index(b)
        };
        let f = self.f.table.get(font as usize).copied().unwrap_or(FONT0);
        if f.faces[0] == NO_FACE || f.size != el.font.size {
            self.error(
                o.pos,
                msg!(b"a text decoration takes its place and thickness from its box's font, for which Prism has no face"),
            );
            return None;
        }
        let color = match o.color {
            Some(c) => c,
            None => match self.static_color(b) {
                Some(c) => c,
                None => {
                    self.error(
                        o.pos,
                        msg!(b"a text decoration in `currentColor` whose `color` changes under a condition or is animated"),
                    );
                    return None;
                }
            },
        };
        let fit = |v: i32| (-32768..=32767).contains(&v).then_some(v as i16);
        let mut d = Decor {
            flags: if o.style == ST_DOUBLE { DS_DOUBLE } else { 0 },
            dash: match o.style {
                ST_DASHED => DASH_DASHED,
                ST_DOTTED => DASH_DOTTED,
                ST_WAVY => DASH_WAVY,
                _ => 0,
            },
            font,
            color,
            thick: 0,
            offset: 0,
            place: [0; 3],
        };
        let thick = match o.thick {
            (T_FONT, _) => {
                d.flags |= DT_FROM_FONT;
                Some(0)
            }
            (T_PX, v) => Some(v),
            (T_PCT, v) => Some((f.size as i64 * v as i64 / 10_000) as i32),
            _ => Some(0),
        };
        if o.thick.0 == T_PX || o.thick.0 == T_PCT {
            d.flags |= DT_LENGTH;
        }
        let mut buf = [0u8; 128];
        if let Some((_, n)) = self.inherited(b, b"text-underline-position", &mut buf) {
            let mut i = 0;
            while let Some(w) = word(fixed::at(&buf, ..n), &mut i) {
                match as_word(w) {
                    "under" => d.flags |= DU_UNDER,
                    "from-font" => d.flags |= DU_FROM_FONT,
                    _ => {}
                }
            }
        }
        let mut offset = Some(0);
        if let Some((_, n)) = self.inherited(b, b"text-underline-offset", &mut buf) {
            if let Some((is_pct, v)) = signed(fixed::at(&buf, ..n)) {
                d.flags |= DU_OFFSET;
                offset = Some(if is_pct {
                    (f.size as i64 * v as i64 / 10_000) as i32
                } else {
                    v
                });
            }
        }
        match (thick.and_then(fit), offset.and_then(fit)) {
            (Some(t), Some(u)) => {
                (d.thick, d.offset) = (t, u);
                Some(d)
            }
            _ => {
                self.error(
                    o.pos,
                    msg!(b"a text decoration's thickness or offset past 512px"),
                );
                None
            }
        }
    }

    /// Text element `e`'s lines, as rows; and refused where
    /// `text-decoration-skip-ink` would cut an underline or overline.
    pub(super) fn decor_text(&mut self, e: u16) {
        let el = self.els[e as usize];
        let mut set = [DECOR0; MAX_LINES];
        let n = self.decor_set(e, &mut set);
        if n == 0 {
            return;
        }
        for d in fixed::at_mut(&mut set[..], ..n) {
            self.place_decor(d);
        }
        if (*fixed::at(&set[..], ..n))
            .iter()
            .any(|d| d.dash == DASH_DOTTED && d.place[2] > DOT_MAX)
        {
            self.error(
                el.pos,
                msg!(b"a `dotted` text decoration thicker than 64px is not drawn by Prism yet"),
            );
            return;
        }
        // A wave is a few hundred ops: more than a panel's draw list holds.
        if self.profile.id == profile::PANEL.id
            && (*fixed::at(&set[..], ..n))
                .iter()
                .any(|d| d.dash == DASH_WAVY)
        {
            self.error(
                el.pos,
                msg!(b"the `panel` profile does not draw a `wavy` text decoration"),
            );
            return;
        }
        // The reference browser antialiases a wave thicker than 2 device pixels
        // a thinner one is whole pixels.
        let most = (*fixed::at(&self.f.scales[..], ..self.f.nscales))
            .iter()
            .fold(8, |a, &k| a.max(k as i32));
        if (*fixed::at(&set[..], ..n))
            .iter()
            .any(|d| d.dash == DASH_WAVY && d.place[2] as i32 * most > 16)
        {
            self.error(
                el.pos,
                msg!(b"a `wavy` text decoration thicker than 2 device pixels is not drawn by Prism yet (the browser antialiases its wave)"),
            );
            return;
        }
        // The reference browser places lines in CSS pixels and scales them: at a ratio
        // not whole, their edges fall between device pixels.
        if (*fixed::at(&self.f.scales[..], ..self.f.nscales))
            .iter()
            .any(|&k| k % 8 != 0)
        {
            self.error(el.pos, msg!(b"a text decoration at a device pixel ratio that is not whole (the `scales` param) is not drawn by Prism yet"));
            return;
        }
        // A run's lines that are its parent's the session finds there.
        if el.kind == K_TEXT || self.dec_of[e as usize] != 0 {
            for d in fixed::at(&set, ..n) {
                if !self.dec_lines[..self.ndec_lines].contains(d) {
                    if self.ndec_lines == MAX_DECORS {
                        self.error(el.pos, msg!(b"more than 32 distinct text decoration lines"));
                        return;
                    }
                    self.dec_lines[self.ndec_lines] = *d;
                    self.ndec_lines += 1;
                }
                let r = Row {
                    cond: None,
                    st: Style {
                        mask: M_DECOR,
                        decor: *d,
                        ..STYLE0
                    },
                };
                self.push_row(r, el.pos);
            }
        }
        if !(el.has_text || self.bound(e))
            || !(*fixed::at(&set[..], ..n))
                .iter()
                .any(|d| d.flags & DL_LINE != DL_THROUGH)
        {
            return;
        }
        let mut buf = [0u8; 128];
        let all = match self.inherited(e, b"text-decoration-skip-ink", &mut buf) {
            Some((_, k)) if fixed::at(&buf, ..k) == b"none" => return,
            Some((_, k)) => fixed::at(&buf, ..k) == b"all",
            None => false,
        };
        if self.bound(e) {
            self.error(
                el.pos,
                msg!(b"an underline or overline over text the model binds, whose glyphs Prism cannot see to skip their ink as the browser does (`text-decoration-skip-ink: auto`): set `text-decoration-skip-ink: none`"),
            );
        } else if el.has_text && self.ink_crosses(e, fixed::at(&set, ..n), all) {
            self.error(
                el.pos,
                msg!(b"an underline or overline that glyphs of its text cross: the browser skips their ink (`text-decoration-skip-ink: auto`), which Prism does not draw yet; set `text-decoration-skip-ink: none`"),
            );
        }
    }

    /// Whether `e`'s text binds the model.
    fn bound(&self, e: u16) -> bool {
        self.attr(e, b"data-text").is_some() || self.attr(e, b"data-field").is_some()
    }

    /// Whether any glyph of static text element `e` reaches into the band
    /// one of its underlines or overlines keeps clear, at any scale the
    /// build serves (`all`: CJK text too).
    fn ink_crosses(&mut self, e: u16, set: &[Decor], all: bool) -> bool {
        let el = self.els[e as usize];
        let font = self
            .f
            .table
            .get(el.font_ix as usize)
            .copied()
            .unwrap_or(FONT0);
        let s = self.bytes(el.text);
        let mut cl = [0u32; CLUSTER];
        let (mut i, mut n) = (0, 0);
        loop {
            let next = (i < s.len()).then(|| shape::utf8(fixed::at(s, i..)));
            let ends = match next {
                None => true,
                Some((cp, _)) => {
                    n == CLUSTER || {
                        (*fixed::at_mut(&mut cl[..], n)) = cp;
                        n > 0 && super::pseudo::cluster_break(&cl, n + 1, n)
                    }
                }
            };
            if ends && n > 0 {
                if self.cluster_crosses(&font, fixed::at(&cl, ..n), set, all) {
                    return true;
                }
                n = 0;
            }
            let Some((cp, used)) = next else {
                return false;
            };
            cl[n] = cp;
            n += 1;
            i += used;
        }
    }

    /// Whether cluster `c` in `font` reaches into a band of `set`.
    fn cluster_crosses(&self, font: &Font, c: &[u32], set: &[Decor], all: bool) -> bool {
        use shape::Script;
        if matches!(c[0], 0x20 | 0x09 | 0x0A | 0x0C | 0x0D | 0xA0) {
            return false;
        }
        let cjk = c.iter().any(|&cp| {
            matches!(
                shape::script_of(cp),
                Script::Han | Script::Kana | Script::Bopomofo | Script::Hangul
            )
        });
        if cjk && !all {
            return false;
        }
        let pres = segment::requested(c.len(), |k| *fixed::at(c, k));
        let order = font.faces.iter().copied().take_while(|&x| x != NO_FACE);
        let Some((x, _)) = shape::face_for(order, |x| self.f.pack(x as usize), c[0], pres) else {
            return false;
        };
        let Some(pack) = self.f.pack(x as usize) else {
            return false;
        };
        if pack.format != gp::FORMAT_A8 && pack.format != gp::FORMAT_A1 {
            return true;
        }
        let face = shape::Face::new(pack);
        let mut buf = shape::Buffer::<CLUSTER>::new();
        shape::shape_run(
            &face,
            c,
            shape::script_of(c[0]),
            &shape::Features::defaults(),
            &mut buf,
        );
        for s in 0..self.f.nscales {
            let k = (*fixed::at(&self.f.scales[..], s)) as i32;
            let size = (font.size as i64 * k as i64 + 4).div_euclid(8) as i32;
            let ppem = ((size + FX / 2) / FX) as u16;
            let Some(strike) = pack.strike(ppem) else {
                return true;
            };
            // A bitmap's rows hold its outline exactly when it is `a8` at
            // the size drawn; else a pixel either way.
            let slack = if pack.format == gp::FORMAT_A1 || size % FX != 0 {
                Q
            } else {
                0
            };
            for g in fixed::at(&buf.glyphs, ..buf.len) {
                if g.id == shape::HIDDEN {
                    continue;
                }
                if g.y_offset != 0 {
                    return true;
                }
                let Some(b) = strike.bitmap(g.id, pack.format) else {
                    continue;
                };
                if b.h == 0 || b.w == 0 {
                    continue;
                }
                let top = -(b.top as i64) * Q - slack;
                let bottom = (b.h as i64 - b.top as i64) * Q + slack;
                for d in set.iter().filter(|d| d.flags & DL_LINE != DL_THROUGH) {
                    let lm = self.line_metrics(d.font);
                    let df = self.f.table.get(d.font as usize).copied().unwrap_or(FONT0);
                    if let Some((_, _, _, lo, hi)) = decor_place(d, &lm, df.size, 8) {
                        let s = (k / 8) as i64;
                        if top < hi * s && bottom > lo * s {
                            return true;
                        }
                    }
                }
            }
        }
        false
    }

    /// Where line `d` is drawn (`Decor::place`): `decor_place` in CSS
    /// pixels, which the session scales whole.
    fn place_decor(&self, d: &mut Decor) {
        let f = self.f.table.get(d.font as usize).copied().unwrap_or(FONT0);
        d.place = match decor_place(d, &self.line_metrics(d.font), f.size, 8) {
            Some((top, h, lt, _, _)) => [top, h, lt].map(|v| v.clamp(-32768, 32767) as i16),
            None => [0; 3],
        };
    }

    /// Font `ix`'s first face's line metrics.
    fn line_metrics(&self, ix: u8) -> LineMetrics {
        let f = self.f.table.get(ix as usize).copied().unwrap_or(FONT0);
        let Some(p) = self.f.pack(f.faces[0] as usize) else {
            return LineMetrics::default();
        };
        let m = p.metrics();
        let typo = m.flags & gp::METRIC_USE_TYPO != 0;
        LineMetrics {
            upem: p.units_per_em as i32,
            ascent: if typo { m.typo_ascent } else { m.hhea_ascent } as i32,
            descent: (if typo { m.typo_descent } else { m.hhea_descent } as i32).abs(),
            typo,
            ul_pos: m.underline_position as i32,
            ul_size: m.underline_thickness as i32,
            so_pos: m.strikeout_position as i32,
            so_size: m.strikeout_thickness as i32,
            x_height: m.x_height as i32,
        }
    }
}

/// The most code points of a cluster checked.
const CLUSTER: usize = 32;
