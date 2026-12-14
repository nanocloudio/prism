//! CSS tables (CSS 2.1 §17): elements whose `display` makes them table
//! parts, lowered onto the table layout Prism has for `<table>`,
//! `<tbody>` and `<tr>` (`table.rs`): a table holds row groups, a group
//! rows, a row cells.
//!
//! The anonymous boxes CSS 2.1 §17.2.1 generates are anonymous elements
//! here (`wrap`, matched by no selector): rows directly in a table go in
//! an anonymous row group (the reference browser makes one too; it has no style, so it
//! draws nothing of its own), a run of a table's or a group's children
//! that are not rows in an anonymous row, a run of a row's children that
//! are not cells in an anonymous cell (a block of text where they are
//! inline-level, a block where they are blocks), and a run of table parts
//! in a block in an anonymous table. White space between table parts is
//! nothing (§17.2.1 rule 1).
//!
//! A table part that is absolutely positioned, floated or a flex or grid
//! item is blockified (CSS 2.1 §9.7, Display 3 §2.7): a table stays a
//! table, any other part is a block. Columns and column groups draw
//! nothing of their own: their colours, a row group's and a row's are
//! each cell's (`cell_layers`, `cell_bg`), composed column group, column,
//! row group, row, as the reference browser paints them (CSS 2.1 §17.5.1); a column
//! with a width is refused.
//! A table's first header group is laid out first and its first footer
//! group last, wherever they stand, as the reference browser orders them; a caption is
//! put above (below) the table in its wrapper box (`captioned`).
//!
//! An HTML page's tables are as HTML's parser builds them: its table
//! insertion modes (`table_start`, `table_end`) imply `tbody`, `tr` and
//! `colgroup` and close the parts a tag ends. Its parts are its tags'
//! (their `display` in HTML's user agent sheet) and lowered as these are.
//!
//! Refused, located: an inline-level table, captions Prism cannot size, a
//! part elsewhere than its parent part (a row in a row), an anonymous cell
//! around both inline and block content, `border-spacing` a table would
//! inherit, table parts in an inline box (an anonymous inline-level
//! table), what HTML moves out of a table (foster parenting), and a
//! row, group or column background Prism cannot give each cell exactly
//! (an image, a condition, a moved cell, a translucent one over a
//! translucent layer: `LAYER_BAD`).

use super::*;

pub(super) const T_NONE: u8 = 0;
pub(super) const T_TABLE: u8 = 1;
pub(super) const T_INLINE: u8 = 2;
pub(super) const T_GROUP: u8 = 3;
pub(super) const T_HEAD: u8 = 4;
pub(super) const T_FOOT: u8 = 5;
pub(super) const T_ROW: u8 = 6;
pub(super) const T_CELL: u8 = 7;
pub(super) const T_COL: u8 = 8;
pub(super) const T_CAPTION: u8 = 9;
/// A `display` beginning `table` that names no part.
pub(super) const T_BAD: u8 = 10;

/// What a captioned table may not set (`C::captioned`): what draws or
/// sizes the table box, which its wrapper would take as a block.
fn wrapper_bad(p: &[u8]) -> bool {
    // Its anonymous table's spacing is the element's (`wrapper_rows`).
    p.starts_with(b"border") && !matches!(as_word(p), "border-spacing" | "border-collapse")
        || p.starts_with(b"padding")
        || p.starts_with(b"background")
        || p.starts_with(b"outline")
        || p.starts_with(b"min-")
        || p.starts_with(b"max-")
        || p.starts_with(b"overflow")
        || words(b"box-shadow height table-layout empty-cells opacity transform filter vertical-align z-index contain", p)
}

/// The part `display: v` makes, or `T_NONE`.
pub(super) fn part_of(v: &[u8]) -> u8 {
    match as_word(v) {
        "table" => T_TABLE,
        "inline-table" => T_INLINE,
        "table-row-group" => T_GROUP,
        "table-header-group" => T_HEAD,
        "table-footer-group" => T_FOOT,
        "table-row" => T_ROW,
        "table-cell" => T_CELL,
        "table-column" | "table-column-group" => T_COL,
        "table-caption" => T_CAPTION,
        _ if v.starts_with(b"table") => T_BAD,
        _ => T_NONE,
    }
}

impl C {
    /// The table part element `e` is, blockified where it is out of flow,
    /// floated or (`item`) a flex or grid item; an element of HTML's table
    /// tags with no `display` of its own is its tag's part.
    pub(super) fn table_part(&mut self, e: u16, item: bool) -> u8 {
        let el = self.els[e as usize];
        if el.anon || el.wrap || el.skip || el.kind == K_EACH {
            return T_NONE;
        }
        let l = self.quiet_layout(e);
        let mut t = l.part;
        if t == T_NONE && l.display == 0 {
            t = match as_word(self.bytes(el.tag)) {
                "table" => T_TABLE,
                "tbody" => T_GROUP,
                "thead" => T_HEAD,
                "tfoot" => T_FOOT,
                "tr" => T_ROW,
                "td" | "th" => T_CELL,
                "col" | "colgroup" => T_COL,
                "caption" => T_CAPTION,
                _ => T_NONE,
            };
        }
        if t == T_NONE || t == T_BAD {
            return t;
        }
        let floated = matches!(
            self.own_value(e, b"float").map(as_word),
            Some("left" | "right")
        );
        if out_of_flow(l.position) || floated || item {
            t = if t <= T_INLINE { T_TABLE } else { T_NONE };
        }
        t
    }

    /// Cell `e`'s block-level children are placed as its table's
    /// `direction` says (over-constrained margins, static positions), its
    /// text as its own does (the reference browser): a cell that is a
    /// block takes its table's `DIR_RTL` (`block.rs` `flow`), last, over
    /// any direction it switches to under a condition; its side stays its
    /// own `text-align`'s (`rtl` its own direction).
    pub(super) fn cell_dir_row(&mut self, e: u16, rtl: bool, any_dir: bool) {
        let el = self.els[e as usize];
        if el.kind != K_BLOCK || !self.cell(e) {
            return;
        }
        let mut t = el.parent;
        while t != NO && self.els[t as usize].kind != K_TABLE {
            t = self.els[t as usize].parent;
        }
        let trtl = t != NO && self.els[t as usize].st_rtl;
        if trtl == rtl && !any_dir {
            return;
        }
        let side = self
            .own_value(e, b"text-align")
            .and_then(|v| text_align(v, rtl))
            .unwrap_or(if rtl { TA_END } else { TA_START });
        let r = Row {
            cond: None,
            st: Style {
                mask: M_TEXT,
                text: TX_ALIGN,
                text_align: side & 3 | if trtl { TA_RTL } else { 0 },
                ..STYLE0
            },
        };
        self.push_row(r, el.pos);
    }

    /// Whether `display: <table part>` on `e` (of kind `kind`) is what Prism
    /// laid it out as.
    pub(super) fn table_display(&mut self, e: u16, kind: u8) -> bool {
        let p = self.layout_parent(e);
        let item = p != NO
            && matches!(
                self.els[p as usize].kind,
                K_ROW | K_COLUMN | K_GRID | K_STACK
            );
        match self.table_part(e, item) {
            T_NONE => true,
            // A captioned table is its wrapper box, a block (`captioned`).
            T_TABLE => kind == K_TABLE || kind == K_BLOCK && self.els[e as usize].flow_root,
            T_INLINE => kind == K_TABLE,
            T_CAPTION => self.in_wrapper(e),
            T_GROUP | T_HEAD | T_FOOT => kind == K_TGROUP,
            T_ROW => kind == K_TROW,
            T_CELL => self.cell(e),
            _ => false,
        }
    }

    /// Element `e` (no table tag), as a CSS table part: its kind and its
    /// children's anonymous boxes. True where it was one (its kind is
    /// decided, a cell's but checked).
    pub(super) fn css_table(&mut self, e: u16) -> bool {
        let el = self.els[e as usize];
        let p = self.layout_parent(e);
        let pk = if p == NO {
            NO as u8
        } else {
            self.els[p as usize].kind
        };
        let item = matches!(pk, K_ROW | K_COLUMN | K_GRID | K_STACK);
        let t = self.table_part(e, item);
        if t == T_NONE {
            if !item {
                self.table_parents(e);
            }
            return false;
        }
        if t == T_TABLE && e != self.body && self.captioned(e) {
            return true;
        }
        let (kind, want) = match t {
            // The root of Prism's layout is a block.
            _ if e == self.body => {
                self.error(el.pos, msg!(b"a table part out of its place (CSS would wrap it in anonymous table boxes Prism does not make here)"));
                return false;
            }
            T_TABLE => (K_TABLE, 0),
            T_GROUP | T_HEAD | T_FOOT => (K_TGROUP, K_TABLE),
            T_ROW => (K_TROW, K_TGROUP),
            T_CELL => (0, K_TROW),
            // An atomic inline: at its line's top or bottom, or on its
            // baseline, its first row's (checked below).
            T_INLINE if matches!(pk, K_TEXT | K_RUN) => (K_TABLE, 0),
            T_INLINE => {
                self.error(el.pos, msg!(b"an inline-level table on its baseline (its first row's) is not laid out yet"));
                return false;
            }
            // A block in its table's wrapper (`captioned`).
            T_CAPTION if self.in_wrapper(e) => return false,
            T_CAPTION => {
                self.error(el.pos, msg!(b"a table caption is not laid out yet"));
                return false;
            }
            _ => {
                self.error(el.pos, msg!(b"a table part out of its place (CSS would wrap it in anonymous table boxes Prism does not make here)"));
                return false;
            }
        };
        if want != 0 && pk != want {
            self.error(el.pos, msg!(b"a table part out of its place (CSS would wrap it in anonymous table boxes Prism does not make here)"));
            return false;
        }
        // The reference browser sizes a cell by these; Prism's table layout does not.
        let td = matches!(as_word(self.bytes(el.tag)), "td" | "th");
        if kind == 0 && !td && self.sets_some(e, b"min-width,max-width") {
            self.error(el.pos, msg!(b"a table's height, percentage width or width limits, or a cell's width limits, are not laid out yet"));
        }
        if kind == 0 {
            // A cell's runs of table parts make anonymous tables.
            if !item {
                self.table_parents(e);
            }
            return false;
        }
        self.needs |= profile::CAP_TABLES;
        if !self.profile.has(profile::CAP_TABLES) {
            self.lacks(el.pos, profile::CAP_TABLES, msg!(b"it lays out no tables"));
        }
        let l = self.layout_of(e);
        let i = e as usize;
        self.els[i].kind = kind;
        self.els[i].st_position = l.position;
        self.els[i].st_pos_cond = l.pos_cond;
        self.els[i].st_ox = l.ox;
        self.els[i].st_oy = l.oy;
        self.els[i].st_over = l.over;
        if kind == K_TABLE {
            self.table_spacing(e);
            // A table item of a column is never shorter than its rows, nor
            // narrower than its columns (the reference browser); Prism's flexing and
            // stretching do not know them.
            // Nor than its rows across a row (stretched to a line a height
            // sets).
            let p = self.layout_parent(e);
            let stretched = pk == K_ROW
                && !self.sets_some(e, b"height,align-self")
                && !self.sets_some(p, b"align-items")
                && self.sets_some(p, b"height,max-height");
            // Across a row, a width or basis of its own Prism keeps where
            // The reference browser grows the table to its columns' text.
            let sized =
                pk == K_ROW && self.has_line(e) && self.sets_some(e, b"width,flex-basis,flex");
            if pk == K_COLUMN && !self.column_item_ok(e) || stretched || sized {
                self.error(el.pos, msg!(b"a table as a flex item that may shrink, has a width or basis, or is stretched across is not laid out yet"));
            }
        }
        self.table_norm(e, kind);
        if t == T_INLINE
            && !matches!(
                self.own_value(e, b"vertical-align").map(as_word),
                Some("top" | "bottom")
            )
            && !self.first_row_based(e)
        {
            self.error(el.pos, msg!(b"an inline-level table on its baseline (its first row's) is laid out only where a cell of that row is on its baseline with a line of text, and every cell there on its baseline has one"));
        }
        // Nor a table by these; a height its rows would stretch to only
        // where they draw nothing (empty cells, none painted). A width of
        // its own (a percentage: a block in a block's flow) the layout
        // takes as a block's, its limits too (`cross_place`), and shares
        // it out among the columns.
        let w = match self.own_value(e, b"width") {
            None => 0,
            Some(v) if matches!(as_word(v), "auto") => 0,
            Some(v) if v.ends_with(b"%") => 2,
            Some(_) => 1,
        };
        let flow = pk == K_BLOCK
            && t == T_TABLE
            && !out_of_flow(self.els[i].st_position)
            && !self.sets_some(e, b"float");
        if kind == K_TABLE
            && (w == 0 && !flow && t != T_INLINE && self.sets_some(e, b"min-width,max-width")
                || w == 2 && !(flow && self.width_definite(p))
                || self.sets_some(e, b"height,min-height,max-height")
                    && !self.table_quiet(e)
                    && (item || !self.rows_stretch(e)))
        {
            self.error(el.pos, msg!(b"a table's height, percentage width or width limits, or a cell's width limits, are not laid out yet"));
        }
        true
    }

    /// Table `t` with a caption, laid out as CSS 2.1 §17.4 and the reference browser
    /// do where that is a block: `t` is its table wrapper box, a block
    /// making a formatting context of its own (the caption's margins
    /// collapse with nothing), the caption a block in it above the table
    /// (`caption-side: bottom`, below), and the table's other parts an
    /// anonymous table. False where `t` has no caption.
    ///
    /// The wrapper takes the table's width where it is in px, and is as
    /// wide as the caption's margin box or the table where it shrinks to
    /// fit (measured). So, refused, located: a caption elsewhere than
    /// first (last), or several; a table that draws or sizes its own box
    /// (borders, padding, backgrounds, heights, limits, spacing, its
    /// layout), positioned or floated, whose width is no length, whose box
    /// is not as wide as the wrapper (both widths given), or whose parts
    /// draw where it has a width (its box is that wide in the reference browser); a caption
    /// whose width is `auto` beside a table whose width is too, or beside
    /// content (the reference browser widens it to its min-content width), with a
    /// percentage (the reference browser resolves them against the wrapper's
    /// containing block) or `auto` margins.
    fn captioned(&mut self, t: u16) -> bool {
        let (mut cap, mut caps) = (NO, 0);
        let (mut first, mut last) = (NO, NO);
        let mut c = self.els[t as usize].first;
        while c != NO {
            let ce = self.els[c as usize];
            if !(ce.skip || ce.anon && self.blank(ce.text)) {
                if first == NO {
                    first = c;
                }
                last = c;
                if !ce.anon && self.table_part(c, false) == T_CAPTION {
                    cap = c;
                    caps += 1;
                }
            }
            c = ce.next;
        }
        if cap == NO {
            return false;
        }
        let pos = self.els[cap as usize].pos;
        let bottom = self.caption_side(cap);
        // The reference browser puts it above (below) the table wherever it stands.
        if caps == 1 && bottom.is_some() {
            self.relink(t, cap, bottom == Some(false));
            (first, last) = self.parts_span(t);
        }
        let tw = self
            .own_value(t, b"width")
            .filter(|v| !matches!(as_word(v), "auto"));
        let tw_len =
            tw.is_some_and(|v| v.first().is_some_and(u8::is_ascii_digit) && !v.ends_with(b"%"));
        let has_tw = tw.is_some();
        let cw = self
            .own_value(cap, b"width")
            .filter(|v| !matches!(as_word(v), "auto"));
        let has_cw = cw.is_some();
        let cw_pct = cw.is_some_and(|v| v.ends_with(b"%"));
        let pct = cw_pct
            || b"margin,margin-top,margin-right,margin-bottom,margin-left,padding,padding-top,padding-right,padding-bottom,padding-left"
                .split(|&b| b == b',')
                .any(|p| {
                    self.own_value(cap, p).is_some_and(|v| {
                        v.split(|&b| b == b' ')
                            .any(|w| w.ends_with(b"%") || matches!(as_word(w), "auto"))
                    })
                });
        let empty = self.els[cap as usize].first == NO
            || !self.has_line(cap) && self.els[cap as usize].elems == 0;
        let l = self.layout_of(t);
        let ok = caps == 1
            && bottom.is_some()
            && cap == if bottom == Some(true) { last } else { first }
            && !self.sets_any(t, wrapper_bad)
            && self.attr(t, b"width").is_none()
            && l.position == P_STATIC
            && !l.pos_cond
            && self.own_value(t, b"float").is_none()
            && (!has_tw || tw_len)
            && !(has_tw && has_cw)
            && (has_cw || has_tw && empty)
            && !pct;
        if !ok {
            self.error(pos, msg!(b"a table caption is laid out only as the table's first part (last, `caption-side: bottom`), where the table draws and sizes nothing of its own but a length `width`, and the caption has a length `width` or is empty in a table with one"));
            return false;
        }
        self.needs |= profile::CAP_TABLES;
        if !self.profile.has(profile::CAP_TABLES) {
            self.lacks(pos, profile::CAP_TABLES, msg!(b"it lays out no tables"));
        }
        let i = t as usize;
        self.els[i].kind = K_BLOCK;
        self.els[i].flow_root = true;
        // A caption makes a formatting context of its own (CSS 2.1 §17.4).
        self.els[cap as usize].flow_root = true;
        self.els[i].st_position = l.position;
        self.els[i].st_pos_cond = l.pos_cond;
        self.els[i].st_ox = l.ox;
        self.els[i].st_oy = l.oy;
        self.els[i].st_over = l.over;
        // The table's other parts, after (before) the caption.
        let (a, z) = if bottom == Some(true) {
            (
                if first == cap { NO } else { first },
                self.prev_part(t, cap),
            )
        } else {
            (self.next_part(cap), if last == cap { NO } else { last })
        };
        // Blank text around them is nothing.
        let mut c = self.els[i].first;
        while c != NO {
            if self.els[c as usize].anon
                && !self.els[c as usize].wrap
                && self.blank(self.els[c as usize].text)
            {
                self.els[c as usize].skip = true;
            }
            c = self.els[c as usize].next;
        }
        if a != NO && z != NO {
            let w = self.twrap(t, a, z, K_TABLE);
            if w != NO {
                self.table_spacing(w);
                self.table_norm(w, K_TABLE);
                // The width is the wrapper's: the table box, as wide in
                // The reference browser, is as wide as its columns here.
                if has_tw && !self.table_quiet(w) {
                    self.error(pos, msg!(b"a table caption is laid out only as the table's first part (last, `caption-side: bottom`), where the table draws and sizes nothing of its own but a length `width`, and the caption has a length `width` or is empty in a table with one"));
                }
            }
        }
        true
    }

    /// The part after `c` among its siblings (blank text passed over).
    fn next_part(&self, c: u16) -> u16 {
        let mut n = self.els[c as usize].next;
        while n != NO && self.els[n as usize].anon && self.blank(self.els[n as usize].text) {
            n = self.els[n as usize].next;
        }
        n
    }

    /// The part before `c` among `t`'s children (blank text passed over).
    fn prev_part(&self, t: u16, c: u16) -> u16 {
        let (mut p, mut n) = (NO, self.els[t as usize].first);
        while n != NO && n != c {
            if !(self.els[n as usize].anon && self.blank(self.els[n as usize].text)) {
                p = n;
            }
            n = self.els[n as usize].next;
        }
        p
    }

    /// Whether caption `cap` is below its table: `caption-side` (it
    /// inherits) as the nearest element setting it sets it, `top` or
    /// `bottom`; `None` for another value or one under a condition.
    fn caption_side(&mut self, cap: u16) -> Option<bool> {
        let mut a = cap;
        while a != NO {
            if self.sets_any(a, |p| p == b"caption-side") {
                return match self.own_value(a, b"caption-side").map(as_word) {
                    Some("top") => Some(false),
                    Some("bottom") => Some(true),
                    Some("inherit") => {
                        a = self.els[a as usize].dparent;
                        continue;
                    }
                    _ => None,
                };
            }
            a = self.els[a as usize].dparent;
        }
        Some(false)
    }

    /// Whether `e` is a caption in its table's wrapper box (`captioned`).
    fn in_wrapper(&mut self, e: u16) -> bool {
        let p = self.layout_parent(e);
        p != NO
            && self.els[p as usize].kind == K_BLOCK
            && self.els[p as usize].flow_root
            && self.table_part(p, false) == T_TABLE
    }

    /// Whether table `t`'s groups, rows and cells draw nothing: every
    /// cell an empty box, and none of them with a background, border,
    /// outline or shadow.
    fn table_quiet(&mut self, t: u16) -> bool {
        let mut c = self.els[t as usize].first;
        while c != NO && self.within(c, t) {
            let ce = self.els[c as usize];
            if !ce.skip {
                // Text, or an element that is no table part: content.
                let content = if ce.anon {
                    !ce.wrap && !self.blank(ce.text)
                } else {
                    !ce.wrap && !matches!(self.table_part(c, false), T_GROUP..=T_COL)
                };
                if content || !ce.wrap && self.paints(c) {
                    return false;
                }
            }
            c = self.pre_next(c);
        }
        true
    }

    /// Whether table `t`'s rows take the height it has past theirs as
    /// the layout gives it (`place_table`: in proportion to their
    /// heights): one row, or no row nor cell with a height of its own
    /// (the reference browser then gives the rest only to the rows with none).
    fn rows_stretch(&mut self, t: u16) -> bool {
        const SIZED: &[u8] = b"height,min-height,max-height";
        let (mut n, mut sized) = (0, false);
        let mut g = self.els[t as usize].first;
        while g != NO {
            let mut r = self.els[g as usize].first;
            while r != NO {
                let re = self.els[r as usize];
                if !re.skip && (re.wrap || !re.anon) {
                    n += 1;
                    sized |= !re.anon && self.sets_some(r, SIZED);
                    let mut c = re.first;
                    while c != NO {
                        let ce = self.els[c as usize];
                        sized |= !ce.anon && !ce.skip && self.sets_some(c, SIZED);
                        c = ce.next;
                    }
                }
                r = re.next;
            }
            g = self.els[g as usize].next;
        }
        n == 1 || !sized
    }

    /// Whether block `b`'s width is known before its content is: each
    /// block from it up is in a block's flow (not floated, positioned out
    /// of it, inline-level or an item) until one with a px width, or the
    /// root. Else a percentage of it is of a width that shrinks to fit.
    fn width_definite(&mut self, b: u16) -> bool {
        let mut a = b;
        while a != NO && a != self.body {
            let up = self.layout_parent(a);
            let ae = self.els[a as usize];
            if self
                .own_value(a, b"width")
                .is_some_and(|v| px_fx(v).is_some())
            {
                return true;
            }
            if ae.kind != K_BLOCK
                || up == NO
                || self.els[up as usize].kind != K_BLOCK
                || out_of_flow(ae.st_position)
                || self.sets_some(a, b"float")
            {
                return false;
            }
            a = up;
        }
        a == self.body
    }

    /// Whether any rule (under any condition) gives `e` a background,
    /// border, outline or shadow.
    fn paints(&mut self, e: u16) -> bool {
        let mut ms = [Match {
            spec: 0,
            order: 0,
            rule: 0,
            cond: Cond::True,
        }; MAX_MATCH];
        let n = self.matches(e, &mut ms);
        for m in fixed::at(&ms, ..n) {
            let rule = self.rules[m.rule as usize];
            for d in rule.decl..rule.decl + rule.ndecl {
                let p = self.bytes(self.decls[d as usize].prop);
                if p.starts_with(b"background")
                    || p.starts_with(b"border")
                    || p.starts_with(b"outline")
                    || p == b"box-shadow"
                {
                    return true;
                }
            }
        }
        false
    }

    /// A table with no `border-spacing` of its own would inherit one an
    /// ancestor sets (a `<table>` its user agent's 2px), which Prism does
    /// not carry down.
    fn table_spacing(&mut self, t: u16) {
        if !self.els[t as usize].wrap && self.own_value(t, b"border-spacing").is_some() {
            return;
        }
        let mut a = self.els[t as usize].dparent;
        // A captioned table's is its element's (`wrapper_rows`).
        if self.els[t as usize].wrap
            && self.in_wrapper(t)
            && self.own_value(a, b"border-spacing").is_some()
        {
            if self.wrapper_gap(a) < 0 {
                self.error(
                    self.els[a as usize].pos,
                    msg!(
                        b"a captioned table's `border-spacing` is one px value, under no condition"
                    ),
                );
            }
            return;
        }
        while a != NO {
            if self.own_value(a, b"border-spacing").is_some() {
                self.error(
                    self.els[t as usize].pos,
                    msg!(b"a table would inherit `border-spacing`, which Prism sets on a table alone: set it on the table"),
                );
                return;
            }
            a = self.els[a as usize].dparent;
        }
    }

    /// Wrap each run of block container `b`'s children that are table
    /// parts (white space between them) in an anonymous table.
    fn table_parents(&mut self, b: u16) {
        if matches!(self.quiet_layout(b).display, D_FLEX | D_GRID) {
            return;
        }
        let mut c = self.els[b as usize].first;
        let (mut first, mut last) = (NO, NO);
        loop {
            let at = c;
            let part = if at == NO {
                false
            } else {
                let ce = self.els[at as usize];
                c = ce.next;
                if ce.skip || ce.anon && self.blank(ce.text) {
                    continue;
                }
                !ce.anon && self.table_part(at, false) > T_INLINE
            };
            if part {
                if first == NO {
                    first = at;
                }
                last = at;
                continue;
            }
            // In an inline box (split around it as a block, CSS 2.1
            // §9.2.1.1) CSS 2.1 §17.2.1 makes the table inline-level.
            let inline = first != NO && {
                let d = self.els[first as usize].dparent;
                d != b && d != NO && {
                    let l = self.quiet_layout(d);
                    l.display == D_INLINE && !l.atomic
                }
            };
            if inline {
                self.error(self.els[first as usize].pos, msg!(b"a table part in an inline box (CSS wraps it in an anonymous inline-level table) is not laid out yet"));
                first = NO;
            }
            if first != NO {
                let w = self.twrap(b, first, last, K_TABLE);
                if w != NO {
                    self.needs |= profile::CAP_TABLES;
                    if !self.profile.has(profile::CAP_TABLES) {
                        self.lacks(
                            self.els[w as usize].pos,
                            profile::CAP_TABLES,
                            msg!(b"it lays out no tables"),
                        );
                    }
                    self.table_spacing(w);
                    self.table_norm(w, K_TABLE);
                }
                first = NO;
            }
            if at == NO {
                break;
            }
        }
    }

    /// Wrap `a..=z`, children of `p`, in an anonymous box of kind `kind`
    /// (a block of text where `K_TEXT`).
    fn twrap(&mut self, p: u16, a: u16, z: u16, kind: u8) -> u16 {
        let n = self.nel;
        self.wrap(p, a, z);
        if self.nel == n {
            return NO;
        }
        self.els[n].kind = kind;
        self.els[n].anon = kind == K_TEXT;
        n as u16
    }

    /// Give table part `t` (of kind `level`) the anonymous boxes its
    /// children need: each run that is not its proper children wrapped in
    /// the next part down, white space between parts dropped.
    fn table_norm(&mut self, t: u16, level: u8) {
        // The columns before the next column (group), for `col_drop`.
        let mut ncol = 0u16;
        let proper = match level {
            K_TABLE => T_GROUP,
            K_TGROUP => T_ROW,
            _ => T_CELL,
        };
        let mut c = self.els[t as usize].first;
        let (mut first, mut last) = (NO, NO);
        // The run's content: inline-level, blocks.
        let (mut inl, mut blk) = (false, false);
        loop {
            let at = c;
            let mut ends = true;
            if at != NO {
                let ce = self.els[at as usize];
                c = ce.next;
                if ce.skip {
                    continue;
                }
                if ce.anon && self.blank(ce.text) {
                    if first == NO {
                        self.els[at as usize].skip = true;
                    }
                    continue;
                }
                let k = if ce.anon {
                    T_NONE
                } else {
                    self.table_part(at, false)
                };
                // Header and footer groups are row groups the reference browser moves
                // (`order_groups`).
                let k = if level == K_TABLE && matches!(k, T_HEAD | T_FOOT) {
                    T_GROUP
                } else {
                    k
                };
                if k == T_COL && level == K_TABLE {
                    self.col_drop(t, at, &mut ncol);
                } else if k == T_CAPTION {
                    self.error(ce.pos, msg!(b"a table caption is not laid out yet"));
                } else if k >= T_GROUP
                    && k != proper
                    && !(k == T_ROW && level == K_TABLE || k == T_CELL && level != K_TROW)
                {
                    self.error(ce.pos, msg!(b"a table part out of its place (CSS would wrap it in anonymous table boxes Prism does not make here)"));
                } else if k != proper {
                    ends = false;
                    if first == NO {
                        first = at;
                    }
                    last = at;
                    if level == K_TROW {
                        if ce.anon || k == T_NONE && self.inline_level(at) {
                            inl = true;
                        } else {
                            blk = true;
                        }
                    }
                }
            }
            if ends && first != NO {
                let at_pos = self.els[first as usize].pos;
                let kind = match level {
                    K_TABLE => K_TGROUP,
                    K_TGROUP => K_TROW,
                    _ if inl && blk => {
                        self.error(at_pos, msg!(b"inline content beside blocks in an anonymous table cell is not laid out yet"));
                        K_BLOCK
                    }
                    _ if inl => K_TEXT,
                    _ => K_BLOCK,
                };
                let w = self.twrap(t, first, last, kind);
                if w != NO {
                    if kind == K_BLOCK {
                        // Blank text between its blocks is nothing.
                        let mut b = self.els[w as usize].first;
                        while b != NO {
                            if self.els[b as usize].anon && !self.els[b as usize].wrap {
                                self.els[b as usize].skip = true;
                            }
                            b = self.els[b as usize].next;
                        }
                    }
                    if level != K_TROW {
                        self.table_norm(w, kind);
                    }
                }
                first = NO;
                (inl, blk) = (false, false);
            }
            if at == NO {
                break;
            }
        }
        // Blank text after the last run is nothing.
        let mut b = self.els[t as usize].first;
        while b != NO {
            if self.els[b as usize].anon && !self.els[b as usize].wrap {
                self.els[b as usize].skip = true;
            }
            b = self.els[b as usize].next;
        }
        if level == K_TROW {
            self.row_bases(t);
        }
        if level == K_TABLE {
            self.order_groups(t);
        }
    }

    /// Whether cell `c` of row `r` is on its baseline: its own
    /// `vertical-align`, else (a `<td>`'s, which inherits it) its row's, a
    /// `<tr>`'s its group's (the UA's `middle`).
    fn cell_based(&mut self, c: u16, r: u16) -> bool {
        let g = self.els[r as usize].parent;
        let (cw, rw) = (self.els[c as usize].wrap, self.els[r as usize].wrap);
        let td = !cw && matches!(as_word(self.bytes(self.els[c as usize].tag)), "td" | "th");
        let tr = !rw && g != NO && matches!(as_word(self.bytes(self.els[r as usize].tag)), "tr");
        let mut v = if cw {
            None
        } else {
            self.own_value(c, b"vertical-align")
        };
        if v.is_none() && td && !rw {
            v = self.own_value(r, b"vertical-align");
            if v.is_none() && tr {
                v = self.own_value(g, b"vertical-align");
            }
        }
        !matches!(v.map(as_word), Some("top" | "middle" | "bottom"))
    }

    /// Row `r`'s cells on their baselines (`vertical-align: baseline`, a
    /// CSS cell's initial value; `table.rs` aligns them): where several
    /// are and one has no line, the reference browser's placement of it is not Prism's
    /// (it sits at the top in Prism).
    fn row_bases(&mut self, r: u16) {
        let (mut base, mut bare) = (0, false);
        let mut c = self.els[r as usize].first;
        while c != NO {
            let ce = self.els[c as usize];
            if !ce.skip && self.cell_based(c, r) {
                base += 1;
                bare |= !self.has_line(c);
            }
            c = ce.next;
        }
        if base > 1 && bare {
            self.error(
                self.els[r as usize].pos,
                msg!(b"a row of cells on their baselines, one with no line of text, is not laid out yet (the browser places it otherwise)"),
            );
        }
    }

    /// Whether table `t`'s first row (in its first group) has a baseline
    /// Prism places as the reference browser does (`table.rs`, `table_base`): a cell
    /// there on its baseline with a line, and none there without one (the
    /// row's baseline is theirs); or no cell there with a line, none padded
    /// or bordered below, and no height of its own (the row's bottom,
    /// measured: the cells' content boxes end there). A cell's alignment
    /// is read as `row_bases` reads it.
    fn first_row_based(&mut self, t: u16) -> bool {
        let row = self.first_part(t, T_GROUP);
        let row = if row == NO {
            NO
        } else {
            self.first_part(row, T_ROW)
        };
        if row == NO {
            return false;
        }
        let rwrap = self.els[row as usize].wrap;
        let (mut based, mut bare, mut lines, mut padded) = (false, false, false, false);
        let mut c = self.els[row as usize].first;
        while c != NO {
            let ce = self.els[c as usize];
            if !ce.skip && (!ce.anon || ce.wrap) {
                let line = self.has_line(c);
                lines |= line;
                padded |= !ce.wrap
                    && self.sets_some(
                        c,
                        b"padding,padding-bottom,border,border-bottom,border-width,border-bottom-width,border-style,border-bottom-style,border-block,border-block-end,border-block-width,border-block-end-width,padding-block,padding-block-end",
                    );
                if self.cell_based(c, row) {
                    if !line {
                        bare = true;
                    }
                    based = true;
                }
            }
            c = ce.next;
        }
        if lines {
            based && !bare
        } else {
            !padded && (rwrap || !self.sets_some(row, b"height,min-height"))
        }
    }

    /// The first child of table part `p` that is a part of `part`'s level
    /// (a group of rows: a row group, header or footer; a row), or NO.
    fn first_part(&mut self, p: u16, part: u8) -> u16 {
        let want = if part == T_GROUP { K_TGROUP } else { K_TROW };
        let mut c = self.els[p as usize].first;
        while c != NO {
            let ce = self.els[c as usize];
            if !ce.skip {
                let k = if ce.wrap {
                    if ce.kind == want {
                        part
                    } else {
                        T_NONE
                    }
                } else if ce.anon {
                    T_NONE
                } else {
                    let k = self.table_part(c, false);
                    if matches!(k, T_HEAD | T_FOOT) {
                        T_GROUP
                    } else {
                        k
                    }
                };
                if k == part {
                    return c;
                }
            }
            c = ce.next;
        }
        NO
    }

    /// Whether cell `c` holds text or an image, which makes it a line.
    pub(super) fn has_line(&self, c: u16) -> bool {
        let mut d = c;
        while d != NO && (d == c || self.within(d, c)) {
            let de = &self.els[d as usize];
            if !de.skip
                && (de.has_text && !self.blank(de.text)
                    || de.anon && !de.wrap && !self.blank(de.text)
                    || matches!(as_word(self.bytes(de.tag)), "img" | "svg" | "video")
                    || de.pic != NO)
            {
                return true;
            }
            d = self.pre_next(d);
        }
        false
    }

    /// Whether table `t`'s `table-layout: fixed` lays it out as the
    /// automatic layout does: its width is `auto` (the reference browser's
    /// `IsAutoLayout`), or each of its rows holds at most one cell and every
    /// cell is empty (one column, all of the width either way).
    pub(super) fn fixed_ok(&mut self, t: u16, cond: bool) -> bool {
        if cond {
            return false;
        }
        if self.own_value(t, b"width").is_none_or(|w| w == b"auto") {
            return true;
        }
        let mut g = self.els[t as usize].first;
        while g != NO {
            let mut r = self.els[g as usize].first;
            while r != NO && self.els[g as usize].kind == K_TGROUP {
                let mut cells = 0;
                let mut c = self.els[r as usize].first;
                while c != NO {
                    let ce = self.els[c as usize];
                    if !ce.skip {
                        cells += 1;
                        if ce.kind != K_BOX || cells > 1 {
                            return false;
                        }
                    }
                    c = ce.next;
                }
                r = self.els[r as usize].next;
            }
            g = self.els[g as usize].next;
        }
        true
    }

    /// Whether `e` sets any of `props` (comma-separated) to other than
    /// `auto` or `none`.
    fn sets_some(&mut self, e: u16, props: &[u8]) -> bool {
        props.split(|&b| b == b',').any(|p| {
            self.own_value(e, p)
                .is_some_and(|v| !matches!(as_word(v), "auto" | "none"))
        })
    }

    /// Whether table `t`, a column's item, keeps the height and width
    /// Prism gives it: it does not shrink (`flex-shrink: 0`) and has a
    /// width of its own.
    fn column_item_ok(&mut self, t: u16) -> bool {
        let flex = self.own_value(t, b"flex").map(|v| {
            let mut w = v.split(|&c| c == b' ').filter(|w| !w.is_empty());
            let first = w.next().map(as_word);
            matches!(first, Some("none")) || matches!(w.next().map(as_word), Some("0"))
        });
        let shrink = self
            .own_value(t, b"flex-shrink")
            .map(|v| matches!(as_word(v), "0"));
        (flex.is_some() || shrink.is_some())
            && flex.unwrap_or(true)
            && shrink.unwrap_or(true)
            && self.sets_some(t, b"width")
    }
}

/// What `table_start` makes of a start tag: insert it as the body does,
/// read it again (the stack changed), or nothing more (ignored).
pub(super) const TS_INSERT: u8 = 0;
pub(super) const TS_AGAIN: u8 = 1;
pub(super) const TS_DONE: u8 = 2;

/// HTML's table insertion modes (HTML §13.2.4.1, as resetting the mode
/// finds them on the stack of open elements): "in table", "in table
/// body", "in row", "in cell", "in caption", "in column group".
pub(super) const TM_NONE: u8 = 0;
pub(super) const TM_TABLE: u8 = 1;
pub(super) const TM_BODY: u8 = 2;
pub(super) const TM_ROW: u8 = 3;
pub(super) const TM_CELL: u8 = 4;
pub(super) const TM_CAPTION: u8 = 5;
pub(super) const TM_COLGROUP: u8 = 6;
/// In a `template`'s content: elements go where the tags put them.
pub(super) const TM_TEMPLATE: u8 = 7;

// The parts HTML implies (`table_start`, by 1-based index).
fluxor_rt::name_table!(IMPLIED = [b"tr", b"colgroup", b"tbody"]);

impl C {
    /// The table insertion mode the stack puts HTML's parser in, and the
    /// (1-based) stack position of the open part deciding it: the nearest
    /// one (or `template`). `TM_NONE` outside tables, and on an XHTML page
    /// (its parts stay where XML put them).
    pub(super) fn table_mode(&self, t: &Tree) -> (u8, usize) {
        let mut k = t.depth;
        while k > 0 && !self.xml_tables {
            let m =
                match as_word(self.bytes(self.els[(*fixed::at(&t.stack[..], k - 1)) as usize].tag))
                {
                    "td" | "th" => TM_CELL,
                    "tr" => TM_ROW,
                    "tbody" | "thead" | "tfoot" => TM_BODY,
                    "caption" => TM_CAPTION,
                    "colgroup" => TM_COLGROUP,
                    "table" => TM_TABLE,
                    "template" => TM_TEMPLATE,
                    "html" => break,
                    _ => TM_NONE,
                };
            if m != TM_NONE {
                return (m, k);
            }
            k -= 1;
        }
        (TM_NONE, 0)
    }

    /// A start tag `name` in a table insertion mode: the parts HTML implies
    /// made (`tbody` around rows, `tr` around cells, `colgroup` around
    /// columns), the parts it closes closed, a part outside any table
    /// ignored. What HTML would move out of the table (foster parenting)
    /// is refused, located.
    pub(super) fn table_start(&mut self, t: &mut Tree, tag: &Tag, name: &[u8]) -> u8 {
        let (m, k) = self.table_mode(t);
        let w = as_word(name);
        let part = words(b"caption col colgroup tbody td tfoot th thead tr", name);
        let cell = matches!(w, "td" | "th");
        // A part outside any table is ignored ("in body"); XHTML keeps it.
        if m == TM_NONE && part && !self.xml_tables {
            self.nattr = tag.attrs as usize;
            return TS_DONE;
        }
        // Room for an implied part (`insert` refuses a stack too deep).
        if m == TM_NONE || m == TM_TEMPLATE || t.depth + 2 >= MAX_DEPTH {
            return TS_INSERT;
        }
        let (keep, imply) = match m {
            // A part closes the cell or caption; else as in the body.
            TM_CELL | TM_CAPTION if !part => return TS_INSERT,
            TM_CELL | TM_CAPTION => (k - 1, 0),
            TM_COLGROUP if matches!(w, "col") => (k, 0),
            TM_COLGROUP if matches!(w, "template") => return TS_INSERT,
            TM_COLGROUP => (k - 1, 0),
            TM_ROW if cell => (k, 0),
            TM_ROW if part => (k - 1, 0),
            TM_BODY if matches!(w, "tr") => (k, 0),
            TM_BODY if cell => (k, 1),
            TM_BODY if part => (k - 1, 0),
            TM_TABLE if matches!(w, "col") => (k, 2),
            TM_TABLE if matches!(w, "tr" | "td" | "th") => (k, 3),
            TM_TABLE if part => (k, 0),
            // "In table": a table closes this one and is read again.
            _ if matches!(w, "table") => {
                let mut j = k;
                while j > 1
                    && self.bytes(self.els[(*fixed::at(&t.stack[..], j - 1)) as usize].tag)
                        != b"table"
                {
                    j -= 1;
                }
                (j - 1, 0)
            }
            // An empty form where it stands (closed at once).
            _ if matches!(w, "form") => {
                let f = self.new_el(tag.name, t.current(), tag.pos);
                if f != NO {
                    self.els[f as usize].attrs = tag.attrs;
                    self.els[f as usize].nattr = tag.nattr;
                }
                return TS_DONE;
            }
            _ => {
                // A hidden input stays where it stands.
                let first = tag.attrs as usize;
                let hidden = matches!(w, "input")
                    && (first..first + tag.nattr as usize).any(|k| {
                        let a = self.attrs[k];
                        self.bytes(a.name) == b"type"
                            && self.bytes(a.val).eq_ignore_ascii_case(b"hidden")
                    });
                if !hidden && !matches!(w, "style" | "script" | "template") {
                    self.error(tag.pos, msg!(b"HTML moves this out of its table (foster parenting), which Prism does not do"));
                }
                return TS_INSERT;
            }
        };
        t.depth = keep;
        if imply != 0 {
            self.implied(t, IMPLIED.get(imply - 1), tag.pos);
            return TS_AGAIN;
        }
        if keep < k || matches!(w, "table") {
            TS_AGAIN
        } else {
            TS_INSERT
        }
    }

    /// An end tag `name` in a table insertion mode: true where it was read
    /// so (the part it names closed, with the parts open in it, or
    /// ignored), false where the body's rules read it.
    pub(super) fn table_end(&mut self, t: &mut Tree, tag: &Tag, name: &[u8]) -> bool {
        let w = as_word(name);
        loop {
            let (m, k) = self.table_mode(t);
            if m == TM_NONE || m == TM_TEMPLATE {
                return false;
            }
            // The part found, named: closed.
            if self.bytes(self.els[(*fixed::at(&t.stack[..], k - 1)) as usize].tag) == name {
                t.depth = k - 1;
                return true;
            }
            // A part it is in, named: the part found closes, and the tag is
            // read again (a column group closes on any other tag).
            let outer = match m {
                TM_CELL => matches!(w, "tr" | "tbody" | "tfoot" | "thead" | "table"),
                TM_ROW => matches!(w, "tbody" | "tfoot" | "thead" | "table"),
                TM_BODY | TM_CAPTION => matches!(w, "table"),
                TM_COLGROUP => !matches!(w, "col"),
                _ => false,
            };
            if outer && (m == TM_COLGROUP || self.table_scoped(t, name)) {
                t.depth = k - 1;
                continue;
            }
            if words(
                b"body html caption col colgroup table tbody td tfoot th thead tr",
                name,
            ) {
                return true;
            }
            // In a table, a group or a row the body's rules make `</p>`
            // and `</br>` elements, which HTML moves out.
            if m <= TM_ROW && matches!(w, "p" | "br") {
                self.error(tag.pos, msg!(b"HTML moves this out of its table (foster parenting), which Prism does not do"));
                return true;
            }
            return false;
        }
    }

    /// Character data `mem[a..b]`: in a table, a row group, a row or a
    /// column group HTML moves all but white space out (foster parenting).
    pub(super) fn table_text(&mut self, t: &Tree, a: usize, b: usize) {
        if matches!(self.table_mode(t).0, TM_TABLE..=TM_ROW | TM_COLGROUP)
            && space_len(fixed::at(&self.mem, a..b)) < b - a
        {
            self.error(
                a as u32,
                msg!(
                    b"HTML moves this out of its table (foster parenting), which Prism does not do"
                ),
            );
        }
    }

    /// Whether an open element `name` is in table scope (none of `table`,
    /// `html`, `template` above it).
    fn table_scoped(&self, t: &Tree, name: &[u8]) -> bool {
        let mut j = t.depth;
        while j > 0 {
            let n = self.bytes(self.els[(*fixed::at(&t.stack[..], j - 1)) as usize].tag);
            if n == name {
                return true;
            }
            if matches!(as_word(n), "table" | "html" | "template") {
                return false;
            }
            j -= 1;
        }
        false
    }
}

impl C {
    /// Column (group) `c` of table `t`, its first column `n`, dropped: it
    /// draws nothing unless it, or a column in it, sizes its column
    /// (refused, located) or paints it, which its cells do (`cell_layers`,
    /// from `col_bgs`).
    fn col_drop(&mut self, t: u16, c: u16, n: &mut u16) {
        let lo = *n;
        let mut a = c;
        while a == c || a != NO && self.within(a, c) {
            if !self.els[a as usize].anon {
                if self.attr(a, b"width").is_some()
                    || self.sets_some(a, b"width,min-width,max-width,visibility")
                {
                    self.error(
                        self.els[a as usize].pos,
                        msg!(b"a table column with a width is not laid out yet"),
                    );
                }
                // A column in a group.
                if a != c && self.els[a as usize].parent == c && self.table_part(a, false) == T_COL
                {
                    let k = *n + self.col_span(a);
                    self.col_bg(t, a, *n, k, 1);
                    *n = k;
                }
            }
            a = self.pre_next(a);
        }
        // A group with no columns is a column (no layer is over or under
        // it).
        let hi = if *n > lo { *n } else { lo + self.col_span(c) };
        self.col_bg(t, c, lo, hi, (*n == lo) as u8);
        *n = hi;
        self.els[c as usize].skip = true;
        self.skip_within(c);
    }

    /// The columns `<col>` or `<colgroup>` `c` spans (HTML §4.9.3: its
    /// `span`, 1 to 1,000), else 1.
    fn col_span(&self, c: u16) -> u16 {
        if !(self.tag_is(c, b"col") || self.tag_is(c, b"colgroup")) {
            return 1;
        }
        self.px_attr(c, b"span")
            .map_or(1, |k| k.clamp(1, 1000) as u16)
    }

    /// Column (group) `c`'s colour, under no condition, for its cells
    /// (`cell_layers`): its columns `lo..hi` of table `t`, `lv` 0 a group,
    /// 1 a column.
    fn col_bg(&mut self, t: u16, c: u16, lo: u16, hi: u16, lv: u8) {
        let mut ms = [Match {
            spec: 0,
            order: 0,
            rule: 0,
            cond: Cond::True,
        }; MAX_MATCH];
        let n = self.matches(c, &mut ms);
        let mut bg = [0u8; 4];
        for m in ms.iter().take(n) {
            let rule = self.rules[m.rule as usize];
            for d in rule.decl..rule.decl + rule.ndecl {
                let decl = self.decls[d as usize];
                let p = self.bytes(decl.prop);
                if !p.starts_with(b"background") {
                    continue;
                }
                match (m.cond == Cond::True
                    && matches!(as_word(p), "background" | "background-color"))
                .then(|| color(self.bytes(decl.val)))
                .flatten()
                {
                    Some(v) => bg = v,
                    None => {
                        self.error(decl.pos, LAYER_BAD);
                        return;
                    }
                }
            }
        }
        if bg[3] == 0 {
            return;
        }
        if self.ncol_bg >= self.col_bgs.len() {
            self.error(self.els[c as usize].pos, LAYER_BAD);
            return;
        }
        self.col_bgs[self.ncol_bg] = (t, lo, hi, lv, bg);
        self.ncol_bg += 1;
    }

    /// Table `t`'s first header group laid out first and its first footer
    /// group last, as the reference browser orders them (CSS 2.1 §17.2; the reference engine's
    /// `OrderRowGroups`): any other is a body group where it stands.
    fn order_groups(&mut self, t: u16) {
        let (mut head, mut foot) = (NO, NO);
        let mut c = self.els[t as usize].first;
        while c != NO {
            let ce = self.els[c as usize];
            if !ce.skip && !ce.anon {
                let p = self.table_part(c, false);
                if p == T_HEAD && head == NO {
                    head = c;
                }
                if p == T_FOOT && foot == NO {
                    foot = c;
                }
            }
            c = ce.next;
        }
        if head != NO {
            self.relink(t, head, true);
        }
        if foot != NO {
            self.relink(t, foot, false);
        }
    }

    /// Move `x`, a child of `t`, to the front (`front`) or the end of
    /// `t`'s children in the box tree (the document's order stays).
    fn relink(&mut self, t: u16, x: u16, front: bool) {
        let ti = t as usize;
        let (mut p, mut c) = (NO, self.els[ti].first);
        while c != x && c != NO {
            p = c;
            c = self.els[c as usize].next;
        }
        if c == NO {
            return;
        }
        let nx = self.els[x as usize].next;
        if p == NO {
            self.els[ti].first = nx;
        } else {
            self.els[p as usize].next = nx;
        }
        if front {
            self.els[x as usize].next = self.els[ti].first;
            self.els[ti].first = x;
        } else {
            self.els[x as usize].next = NO;
            let mut l = self.els[ti].first;
            if l == NO {
                self.els[ti].first = x;
            } else {
                while self.els[l as usize].next != NO {
                    l = self.els[l as usize].next;
                }
                self.els[l as usize].next = x;
            }
        }
        // The last child, again.
        let mut l = self.els[ti].first;
        while l != NO && self.els[l as usize].next != NO {
            l = self.els[l as usize].next;
        }
        self.els[ti].last = l;
    }

    /// `t`'s first and last children that are parts (not blank text).
    fn parts_span(&self, t: u16) -> (u16, u16) {
        let (mut first, mut last) = (NO, NO);
        let mut c = self.els[t as usize].first;
        while c != NO {
            let ce = self.els[c as usize];
            if !(ce.skip || ce.anon && self.blank(ce.text)) {
                if first == NO {
                    first = c;
                }
                last = c;
            }
            c = ce.next;
        }
        (first, last)
    }

    /// A captioned table `d`'s `border-spacing` (px), which its anonymous
    /// table takes: 0 where it sets none, -1 where it is not one px value
    /// under no condition.
    fn wrapper_gap(&mut self, d: u16) -> i32 {
        if self.sets(d, true, true, |p, _| p == b"border-spacing") {
            return -1;
        }
        let Some(v) = self.own_value(d, b"border-spacing") else {
            return 0;
        };
        let mut vals = v.split(|&c| c == b' ').filter(|w| !w.is_empty());
        match (vals.next().and_then(px_fx), vals.next().map(px_fx)) {
            (Some(x), None) if x >= 0 => x,
            (Some(x), Some(Some(y))) if x == y && x >= 0 => x,
            _ => -1,
        }
    }

    /// The rows a captioned table's boxes take from its element (`styles`):
    /// the wrapper and the caption are formatting contexts (an HTML
    /// table's, which no `display` says), the anonymous table spaced by
    /// the element's `border-spacing`.
    pub(super) fn wrapper_rows(&mut self, e: u16, pkind: u8) {
        let el = self.els[e as usize];
        let wrapper = el.kind == K_BLOCK && self.table_part(e, false) == T_TABLE;
        // A flex row sizes the wrapper as its item and the reference engine then lays its
        // table out across the wrapper, past the columns' widths where a
        // cell has one; Prism's table keeps them (stress x44-007).
        // So a column's, stretched across it.
        let refuse = wrapper
            && (pkind == K_ROW
                || pkind == K_COLUMN && {
                    let lp = self.layout_parent(e);
                    let st = |v: Option<&[u8]>| {
                        v.is_none_or(|v| matches!(as_word(v), "stretch" | "normal" | "auto"))
                    };
                    st(self.own_value(e, b"align-self")) && st(self.own_value(lp, b"align-items"))
                });
        if refuse {
            self.error(el.pos, msg!(b"a captioned table as a flex item of a row, or stretched across a column, is not laid out yet"));
        }
        let st = if el.flow_root && !el.wrap && (wrapper || self.in_wrapper(e)) {
            let mut st = Style {
                mask: M_CONTAIN,
                flags: RF_CONTAIN,
                ..STYLE0
            };
            // With no width, the wrapper is as wide as its table and
            // caption (`fit-content`), as the reference engine's table wrapper, which goes
            // below floats it does not fit beside (`block.rs`).
            if wrapper
                && pkind != K_ROW
                && pkind != K_COLUMN
                && self
                    .own_value(e, b"width")
                    .is_none_or(|v| matches!(as_word(v), "auto"))
            {
                let c = Sz {
                    kind: SZ_CONTENT,
                    v: 0,
                };
                st.mask |= M_GRID | M_LIMITS;
                st.cell_extra = (KW_FIT as i32) << KW_SHIFT;
                st.limits = LIM_MIN_CROSS | LIM_MAX_CROSS;
                (st.min_cross, st.max_cross) = (c, c);
            }
            st
        } else if el.wrap && el.kind == K_TABLE && self.in_wrapper(e) {
            let g = self.wrapper_gap(el.dparent);
            if g <= 0 {
                return;
            }
            Style {
                mask: M_GAP,
                gap: g,
                ..STYLE0
            }
        } else {
            return;
        };
        self.push_row(Row { cond: None, st }, el.pos);
    }
}

impl C {
    /// Whether `x` (its rows to `end`) is drawn elsewhere than its place
    /// in its table's flow: positioned, rounded, with effects or shifted.
    fn moved(&self, x: u16, end: usize) -> bool {
        let el = self.els[x as usize];
        el.st_position != P_STATIC
            || el.any_fx != 0
            || el.any_radius
            || self.rows[el.row_first as usize..end]
                .iter()
                .any(|r| r.mask & M_SHIFT != 0)
    }

    /// The colour cell `e`'s columns, row group and row leave under it:
    /// The reference browser paints those backgrounds per cell, in the cell's area (CSS
    /// 2 §17.5.1), so not across
    /// `border-spacing`, where a row has no cell or under a hidden cell,
    /// and under a visible cell of a hidden row. Written as the cell's
    /// first colour (`cell_bg` takes it off the row and the group), and
    /// refused where the reference browser would draw it apart from the cell.
    pub(super) fn cell_layers(&mut self, e: u16) -> [u8; 4] {
        let mut l = [0u8; 4];
        if !self.cell(e) {
            return l;
        }
        let p = self.els[e as usize].parent;
        let g = self.els[p as usize].parent;
        let t = self.els[g as usize].parent;
        // Its column: a cell is a column wide, its column its place.
        let mut k = 0u16;
        let mut c = self.els[p as usize].first;
        while c != e {
            k += !self.els[c as usize].skip as u16;
            c = self.els[c as usize].next;
        }
        // Column groups', columns', the group's, the row's colours, each
        // over the last.
        let mut bad = false;
        for lv in 0..2 {
            for i in 0..self.ncol_bg {
                let (tt, lo, hi, v, bg) = self.col_bgs[i];
                if tt == t && v == lv && (lo..hi).contains(&k) {
                    over(&mut l, &mut bad, bg);
                }
            }
        }
        for x in [g, p] {
            let xe = self.els[x as usize];
            // What is under a moved row or group stays where it was.
            bad |= l[3] != 0 && self.moved(x, (xe.row_first + xe.row_count) as usize);
            over(&mut l, &mut bad, xe.lay_bg);
        }
        if bad {
            self.error(self.els[e as usize].pos, LAYER_BAD);
        }
        if l[3] != 0 {
            let mut r = ROW0;
            (r.mask, r.bg) = (M_BG, l);
            self.push_row(r, self.els[e as usize].pos);
        }
        l
    }

    /// After element `e`'s rows: a row group's or a row's colour taken off
    /// it for its cells (`cell_layers`; refused under a condition, or with
    /// an image, a gradient or an animation, placed against its box); a
    /// cell's own rows from `own` on over the colour `l` under it: where
    /// they are transparent, `l` shows, translucent they are composed over
    /// an opaque `l` (`over`); refused where the reference browser would draw `l` apart
    /// from it (translucent over a translucent `l`, moved, an image,
    /// animated).
    pub(super) fn cell_bg(&mut self, e: u16, l: [u8; 4], own: usize) {
        let el = self.els[e as usize];
        let layer = matches!(el.kind, K_TGROUP | K_TROW);
        if !layer && l[3] == 0 {
            return;
        }
        let a = if layer { el.row_first as usize } else { own };
        let (mut bad, mut cond) = (false, false);
        let mut bg = [0u8; 4];
        for r in self.rows[a..self.nrows].iter_mut() {
            if r.mask & M_BG != 0 {
                if layer {
                    // A transparent conditional colour (an animation's
                    // keyframe) changes nothing where the layer has none.
                    cond |= r.cond.is_some();
                    bad |= r.cond.is_some() && r.bg[3] != 0;
                    if r.cond.is_none() {
                        bg = r.bg;
                    }
                    r.mask &= !M_BG;
                } else if r.bg[3] != 255 {
                    let mut c = l;
                    over(&mut c, &mut bad, r.bg);
                    r.bg = c;
                }
            }
        }
        // A layer with no colour animates none.
        let anim = !(layer && bg[3] == 0) && self.sets_any(e, animated);
        bad |= el.any_bg_image || anim || cond && bg[3] != 0;
        if layer {
            self.els[e as usize].lay_bg = bg;
            bad |= el.any_gradient;
        } else {
            bad |= self.moved(e, self.nrows);
        }
        if bad {
            self.error(el.pos, LAYER_BAD);
        }
    }
}

/// Colour `bg` over `l`: a translucent `bg` over an opaque `l` composed
/// as the reference browser's renderer draws one over the other: its
/// premultiplied source rounded, plus `dst (256 - a) >> 8` (measured on
/// 2,000 random colours, alphas and backdrops); `bad` over a translucent
/// `l`.
fn over(l: &mut [u8; 4], bad: &mut bool, bg: [u8; 4]) {
    let a = u32::from(bg[3]);
    if a == 0 {
        return;
    }
    if a == 255 || l[3] == 0 {
        *l = bg;
    } else {
        *bad |= l[3] != 255;
        for ch in 0..3 {
            l[ch] =
                ((u32::from(bg[ch]) * a + 127) / 255 + ((u32::from(l[ch]) * (256 - a)) >> 8)) as u8;
        }
    }
}

/// Whether property `p` animates (`animation*`, `transition*`).
pub(super) fn animated(p: &[u8]) -> bool {
    p.starts_with(b"animation") || p.starts_with(b"transition")
}

/// A row, row group or column background Prism cannot draw per cell as
/// The reference browser does.
const LAYER_BAD: &[u8] = msg!(b"a table row, group or column background with a condition, image or animation, past 16 columns, or under a moved, translucent or imaged cell, is not drawn yet");
