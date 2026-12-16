//! Instantiating a document image (`document.rs`) with a model.
//!
//! `build` walks the image once per commit or surface change and fills a
//! layout `Tree`: a template's children once per list item, each node's
//! style rows in order where their conditions hold, then its bindings.
//! Nothing allocates, and nothing recurses.
//!
//! A windowed template (`F_WINDOWED`) instantiates only the items its
//! `Windows` entry names; `compose` builds, lays out, and builds again when
//! what is in view has moved past them, so a list of any length costs the
//! nodes of the items on screen.

use super::anim::{self, Timeline};
use super::document::*;
use super::document::{u16_at, u32_at, Doc, NO};
use super::draw::fixed::{at, at_mut, quot};
use super::draw::{floor_rem, Arr, Rect, Rgba, FX};
use super::fonts::{Fonts, MAX_FACES as FACES};
use super::interact::{settle, Interaction};
#[cfg(not(feature = "panel"))]
use super::layout::SNAP0;
use super::layout::{
    Align, Ext, Kind, Node, Position, Size, TextAlign, Tree, Unbroken, WhiteSpace, Windows, Work,
    NONE, PE_AUTO, PE_INHERIT, PE_NONE,
};
#[cfg(not(feature = "panel"))]
use super::model::utf8_prefix;
use super::model::Model;
#[cfg(not(feature = "panel"))]
use super::profile::C_ITEM_TEXT;
use super::shape::Face;

/// Timed rows (`document::M_TIME`) one node applies.
const TIMED: usize = 4;

// The image's viewport and scroll-container bits are layout's.
const _: () = assert!(
    VP_NO_X == super::layout::NO_X
        && VP_NO_Y == super::layout::NO_Y
        && VP_STOP_X == super::layout::STOP_X
        && VP_STOP_Y == super::layout::STOP_Y
        && VP_NO_BAR == super::layout::NO_BAR
        && SCROLLS == super::layout::MAX_SCROLLS
);

/// What an expression reads besides constants.
#[derive(Clone, Copy)]
struct Env<'m> {
    model: &'m Model,
    width: i32,
    height: i32,
    /// The innermost template's list and the item being instantiated.
    list: u32,
    index: i32,
}

impl Env<'_> {
    /// Evaluate the expression at `off`; a missing one (`NO`) is true. A
    /// malformed one is 0.
    fn eval(&self, doc: &Doc, off: u16) -> i32 {
        let env = self;
        if off == NO {
            return 1;
        }
        let code = doc.exprs();
        let mut st = Arr([0i32; X_STACK]);
        let mut sp = 0usize;
        let mut pc = off as usize;
        loop {
            let Some(&op) = code.get(pc) else { return 0 };
            pc += 1;
            let push = match op {
                X_END => return if sp == 1 { st[0] } else { 0 },
                X_CONST | X_INT => {
                    let v = u32_at(code, pc);
                    if pc + 4 > code.len() {
                        return 0;
                    }
                    pc += 4;
                    Some(if op == X_CONST {
                        v as i32
                    } else {
                        env.model.int(v)
                    })
                }
                X_INDEX => Some(env.index),
                X_WIDTH => Some(env.width),
                X_HEIGHT => Some(env.height),
                X_NOT | X_NEG => {
                    if sp == 0 {
                        return 0;
                    }
                    let a = st[sp - 1];
                    st[sp - 1] = if op == X_NOT {
                        (a == 0) as i32
                    } else {
                        a.wrapping_neg()
                    };
                    None
                }
                _ => {
                    if sp < 2 {
                        return 0;
                    }
                    let (a, b) = (st[sp - 2], st[sp - 1]);
                    sp -= 1;
                    st[sp - 1] = match op {
                        X_EQ => (a == b) as i32,
                        X_NE => (a != b) as i32,
                        X_LT => (a < b) as i32,
                        X_LE => (a <= b) as i32,
                        X_GT => (a > b) as i32,
                        X_GE => (a >= b) as i32,
                        X_AND => (a != 0 && b != 0) as i32,
                        X_OR => (a != 0 || b != 0) as i32,
                        X_ADD => a.wrapping_add(b),
                        X_SUB => a.wrapping_sub(b),
                        X_MOD => {
                            if b == 0 {
                                0
                            } else {
                                floor_rem(a, b.wrapping_abs().max(1))
                            }
                        }
                        _ => return 0,
                    };
                    None
                }
            };
            if let Some(v) = push {
                if sp >= X_STACK {
                    return 0;
                }
                st[sp] = v;
                sp += 1;
            }
        }
    }
}

/// Clear colour and focus ring of `doc`, as the session paints them.
pub fn chrome(doc: &Doc) -> (Rgba, Rgba, i32) {
    let c = doc.clear();
    let f = doc.focus();
    (
        Rgba(c[0], c[1], c[2], c[3]),
        Rgba(f[0], f[1], f[2], f[3]),
        doc.focus_width(),
    )
}

/// Why a document's fonts could not be bound to the loaded packs.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FontsMismatch {
    /// The `fonts` param names a different number of packs than the
    /// document was compiled against.
    Count,
    /// Pack `k` was baked from a different font file than the document's
    /// face `k`.
    Digest(u8),
}

/// Bind `doc`'s faces to the loaded `packs` (in the same order, each baked
/// from the font file the document names) and give `t` its fonts.
pub fn bind_fonts(doc: &Doc, packs: &Fonts, t: &mut Tree) -> Result<(), FontsMismatch> {
    let n = doc.face_count();
    if packs.count() != n {
        return Err(FontsMismatch::Count);
    }
    if n > FACES {
        return Err(FontsMismatch::Count);
    }
    let mut faces = [None; FACES];
    for (k, face) in faces.iter_mut().enumerate().take(n) {
        let pack = packs.pack(k).ok_or(FontsMismatch::Digest(k as u8))?;
        if pack.source_digest() != Some(doc.face_digest(k)) {
            return Err(FontsMismatch::Digest(k as u8));
        }
        *face = Some(Face::new(pack));
    }
    let mut fonts = [FONT0; MAX_FONTS];
    let count = doc.font_count().min(MAX_FONTS);
    for (k, f) in fonts.iter_mut().enumerate().take(count) {
        *f = doc.font(k);
    }
    t.set_fonts(&faces, &fonts[..count]);
    Ok(())
}

/// Instantiate `doc` with `model` into `t` for a `width` x `height` CSS px
/// surface, windowed lists as `windows` says. `t` is cleared first; a tree
/// that runs out of room is truncated as `Tree::add` truncates.
pub fn build(
    doc: &Doc,
    t: &mut Tree,
    model: &Model,
    width: i32,
    height: i32,
    windows: &Windows,
    tl: &mut Timeline,
) {
    t.clear();
    tl.begin();
    #[cfg(not(feature = "panel"))]
    {
        t.now = tl.now;
    }
    t.set_viewport(doc.viewport(), doc.root_margin());
    let env = Env {
        model,
        width,
        height,
        list: 0,
        index: 0,
    };
    walk(doc, t, &env, windows, tl);
    if super::layout::PAGED {
        t.cut_root();
    }
    tl.end();
    t.shape_text();
}

/// Elements one walk holds open at once: the compiler's nesting limit.
const MAX_LEVELS: usize = 64;

/// An element whose children are being instantiated: the next child, where
/// they end, their parent, and the template item they are for. A template
/// (`K_EACH`) runs its children once an item, `item` to `items`, and its
/// children's parent is its own.
#[derive(Clone, Copy)]
struct Level {
    first: u16,
    next: u16,
    end: u16,
    parent: u16,
    list: u32,
    index: i32,
    item: u16,
    items: u16,
}

/// Instantiate the whole document, depth first in document order, with an
/// explicit stack: no recursion, so the stack a step takes is bounded on a
/// microcontroller whatever the document's depth.
fn walk(doc: &Doc, t: &mut Tree, base: &Env, windows: &Windows, tl: &mut Timeline) {
    let mut stack = Arr([Level {
        first: 0,
        next: 0,
        end: 0,
        parent: NONE,
        list: 0,
        index: 0,
        item: 0,
        items: 0,
    }; MAX_LEVELS]);
    let mut depth = 0;
    let open = |stack: &mut Arr<Level, MAX_LEVELS>, depth: &mut usize, v: Visit, env: &Env| {
        let level = match v {
            Visit::Done => return,
            Visit::Children { i, end, parent } => Level {
                first: i as u16 + 1,
                next: i as u16 + 1,
                end: end as u16,
                parent,
                list: env.list,
                index: env.index,
                item: 0,
                items: 0,
            },
            Visit::Each {
                i,
                end,
                parent,
                list,
                first,
                last,
            } => {
                if first >= last {
                    return;
                }
                Level {
                    first: i as u16 + 1,
                    next: i as u16 + 1,
                    end: end as u16,
                    parent,
                    list,
                    index: first as i32,
                    item: first as u16 + 1,
                    items: last as u16,
                }
            }
        };
        // Deeper than the compiler admits: left out.
        if *depth < MAX_LEVELS {
            stack[*depth] = level;
            *depth += 1;
        }
    };
    // The row being applied, one for all: a style is most of a kilobyte.
    let mut row = STYLE0;
    let v = visit(doc, t, 0, NONE, base, windows, (tl, &mut row));
    open(&mut stack, &mut depth, v, base);
    while depth > 0 {
        let top = stack[depth - 1];
        if top.next < top.end {
            let c = top.next as usize;
            let after = u16_at(doc.node(c), N_END);
            stack[depth - 1].next = if after as usize <= c { top.end } else { after };
            // A paged layout's other pages: left out.
            if super::layout::PAGED && !t.on_page(c, stack[depth - 1].next as usize) {
                continue;
            }
            let env = Env {
                list: top.list,
                index: top.index,
                ..*base
            };
            let v = visit(doc, t, c, top.parent, &env, windows, (tl, &mut row));
            open(&mut stack, &mut depth, v, &env);
        } else if top.item < top.items {
            // A template's next item: its children again.
            let l = &mut stack[depth - 1];
            l.index = l.item as i32;
            l.item += 1;
            l.next = l.first;
        } else {
            depth -= 1;
        }
    }
}

/// What instantiating one node leaves to do: nothing, its children under
/// the node it added, or a template's children once an item.
enum Visit {
    Done,
    Children {
        i: usize,
        end: usize,
        parent: u16,
    },
    Each {
        i: usize,
        end: usize,
        parent: u16,
        list: u32,
        first: usize,
        last: usize,
    },
}

/// Build `doc` into `t` and lay it out on a `width` x `height` CSS px
/// surface with `ui`'s scroll offsets (`interact::settle`), building again
/// when a windowed list needs other items for what is in view. Returns the
/// node to draw the focus ring on, or `NONE`.
pub fn compose(
    doc: &Doc,
    t: &mut Tree,
    wk: &mut Work,
    model: &Model,
    width: i32,
    height: i32,
    ui: &mut Interaction,
) -> u16 {
    let mut c = Composing::begin(t, ui, width, height);
    loop {
        c.build(doc, t, model, ui);
        if let Some(ring) = c.layout(t, wk, ui) {
            return ring;
        }
    }
}

/// A composition under way (`compose`), a part a call, so the session
/// builds and lays out a frame in separate steps: `begin`, then `build`
/// and `layout` in turn until `layout` gives the ring.
#[derive(Clone, Copy)]
pub struct Composing {
    bounds: Rect,
    width: i32,
    height: i32,
    pass: u8,
    /// Each scrolled container's anchor in the tree as last laid out
    /// (`snap.rs`): where it is kept after this layout.
    #[cfg(not(feature = "panel"))]
    anchors: super::layout::Anchors,
    #[cfg(not(feature = "panel"))]
    glide: u16,
}

impl Composing {
    /// Start composing `t` on a `width` x `height` surface.
    pub fn begin(t: &Tree, ui: &mut Interaction, width: i32, height: i32) -> Composing {
        let bounds = Rect::px(0, 0, width, height);
        // A page's area, inside its margins.
        let bounds = match super::layout::PAGED {
            true => Rect {
                x: t.page_at[0],
                y: t.page_at[1],
                ..bounds
            },
            false => bounds,
        };
        // Each window is placed for the offsets now from the last frame's
        // layout, so a scrolled frame is built once. Where that guess is
        // out (a list that changed, a first frame), a window is placed from
        // the layout before it, so the second build has what is in view;
        // the third covers a ring revealed past it.
        ui.windows.place(&ui.scrolls);
        Composing {
            bounds,
            width,
            height,
            pass: 0,
            #[cfg(not(feature = "panel"))]
            anchors: super::layout::Anchors::select(t),
            #[cfg(not(feature = "panel"))]
            glide: NONE,
        }
    }

    /// Build the tree from `doc` and `model`.
    pub fn build(&mut self, doc: &Doc, t: &mut Tree, model: &Model, ui: &mut Interaction) {
        build(
            doc,
            t,
            model,
            self.width,
            self.height,
            &ui.windows,
            &mut ui.time,
        );
        // Offsets the model sets by `data-scroll` names, where it changed.
        #[cfg(not(feature = "panel"))]
        if self.pass == 0 {
            self.glide = ui
                .bound
                .bind(t, |k| model.int(k), &mut ui.scrolls, ui.time.now);
        }
    }

    /// Lay the tree out: the node to ring with focus once composed, `None`
    /// while a windowed list needs it built again.
    pub fn layout(&mut self, t: &mut Tree, wk: &mut Work, ui: &mut Interaction) -> Option<u16> {
        #[allow(unused_mut, reason = "a panel keeps no scroll anchors")]
        let mut ring = settle(t, wk, self.bounds, ui);
        self.pass += 1;
        if t.want_windows(&mut ui.windows) && self.pass < 3 {
            return None;
        }
        // Content that moved above an anchor moves its container with it.
        #[cfg(not(feature = "panel"))]
        if self.anchors.adjust(t, &mut ui.scrolls) {
            ring = settle(t, wk, self.bounds, ui);
        }
        // A smooth scroll still on its way wants the next tick.
        #[cfg(not(feature = "panel"))]
        if self.glide != NONE {
            ui.time.active = true;
            ui.time.animated(self.glide);
        }
        Some(ring)
    }
}

/// The records each windowed list in view needs that the model does not
/// hold (`model.rs`, Windows), as a `model.want`: `(list, first, count)`;
/// then how many are in view, which may be more than it holds. A window is
/// as long as the one held, which is what the application sends, with the
/// records in view in its middle, so a little scrolling needs no other; one
/// too short for them is asked for as long as the model holds and from the
/// first in view, as an application may send fewer. Call after `compose`.
pub fn wants(t: &Tree, model: &Model, mut f: impl FnMut(u32, usize, usize, usize)) {
    t.windows_in_view(|list, total, first, count| {
        if count == 0 {
            return;
        }
        let (held, n) = model.held(list);
        if first >= held && first + count <= held + n {
            return;
        }
        let (start, size) = window(model, (first, count), n, total);
        f(list, start, size, count);
    });
}

/// The window to ask for where records `first..first + count` of `total`
/// are in view and `n` are held (`wants`): its first record, and how many.
#[inline(never)]
fn window(model: &Model, (first, count): (usize, usize), n: usize, total: usize) -> (usize, usize) {
    let (size, slack) = match n.checked_sub(count) {
        Some(over) => (n, over / 2),
        None => (model.max_items(), 0),
    };
    let size = size.min(total);
    (first.saturating_sub(slack).min(total - size), size)
}

/// Instantiate node `i` under `parent`; its children are `walk`'s.
fn visit(
    doc: &Doc,
    t: &mut Tree,
    i: usize,
    parent: u16,
    env: &Env,
    windows: &Windows,
    (tl, row): (&mut Timeline, &mut Style),
) -> Visit {
    let n = doc.node(i);
    if env.eval(doc, u16_at(n, N_SHOW)) == 0 {
        return Visit::Done;
    }
    let kind = n[N_KIND];
    let end = u16_at(n, N_END) as usize;
    if kind == K_EACH {
        let list = u32_at(n, N_LIST);
        let count = env.model.count(list).min(u16_at(n, N_MAX) as usize);
        let mut range = 0..count;
        if n[N_FLAGS] & F_WINDOWED != 0 && parent != NONE {
            let (first, want) = windows.get(t.node(parent).scroll_key);
            let first = (first.max(0) as usize).min(count);
            range = first..(first + want.max(0) as usize).min(count);
            t.set_window(parent, list, first as i32, count as i32);
        }
        return Visit::Each {
            i,
            end,
            parent,
            list,
            first: range.start,
            last: range.end,
        };
    }
    let mut out = Node::of(match kind {
        K_COLUMN => Kind::Column,
        K_ROW => Kind::Row,
        K_GRID => Kind::Grid,
        K_STACK => Kind::Stack,
        K_TEXT => Kind::Text,
        K_RUN => Kind::Run,
        K_IMAGE => Kind::Image,
        K_BLOCK => Kind::Block,
        K_TABLE => Kind::Table,
        K_TGROUP => Kind::RowGroup,
        K_TROW => Kind::TableRow,
        _ => Kind::Box,
    });
    // Before its rows, which may switch it within its class (`POS_SET`).
    let flags = n[N_FLAGS];
    out.position = if n[N_POSITION] == NP_FIXED {
        Position::Fixed
    } else if n[N_POSITION] == NP_STICKY {
        Position::Sticky
    } else if flags & F_ABSOLUTE != 0 {
        out.static_inline = n[N_POSITION] == NP_INLINE;
        Position::Absolute
    } else if flags & F_RELATIVE != 0 {
        Position::Relative
    } else {
        Position::Static
    };
    let first = u16_at(n, N_FIRST_ROW) as usize;
    let mut ext = Ext::NONE;
    // The last row setting `background-image`: its gradient is the box's.
    let mut grad = None;
    // And `mask-image`'s (a row of its own, `GK_MASK`).
    #[cfg(not(feature = "panel"))]
    let mut mask = None;
    let mut fx = EFFECT0;
    // Its timed rows that apply (`anim.rs`).
    let mut timed = Arr([0u16; TIMED]);
    let mut nt = 0;
    #[cfg(not(feature = "panel"))]
    let mut snap = SNAP0;
    for r in first..first + n[N_ROW_COUNT] as usize {
        let cond = doc.read_row(r, row);
        if env.eval(doc, cond) == 0 {
            continue;
        }
        if anim::ON && row.mask & M_TIME != 0 && nt < TIMED {
            timed[nt] = r as u16;
            nt += 1;
        }
        viewport_units(row, env.width, env.height);
        if apply(&mut out, &mut ext, row) {
            return Visit::Done;
        }
        // `transform` is one property: a translation (`M_SHIFT`) replaces
        // a matrix an earlier row set, as a matrix replaces a translation
        // (below).
        if row.mask & M_SHIFT != 0 {
            fx.set &= !EF_TRANSFORM;
            fx.m = EFFECT0.m;
        }
        if row.mask & M_GRADIENT != 0 {
            #[cfg(not(feature = "panel"))]
            if row.grad_geo.kind & GK_MASK != 0 {
                mask = Some(r);
                continue;
            }
            grad = Some(r);
        }
        if row.mask & M_DECOR != 0 {
            t.decoration(&mut ext, &row.decor);
        }
        #[cfg(not(feature = "panel"))]
        if row.mask & M_SNAP != 0 {
            if row.snap_align != KEEP {
                snap.align = row.snap_align;
            }
            // Each flag from the last row setting it.
            let f = row.snap_flags;
            for (set, bit) in [(SF_SET_ANCHOR, SF_NO_ANCHOR), (SF_SET_SMOOTH, SF_SMOOTH)] {
                if f & set != 0 {
                    snap.flags = snap.flags & !bit | f & bit;
                }
            }
            row.snap_pad.onto(&mut snap.pad);
            row.snap_margin.onto(&mut snap.margin);
        }
        if row.mask & M_EFFECT != 0 {
            // Each part from the last row setting it.
            let f = &row.fx;
            fx.set |= f.set;
            if f.set & EF_OPACITY != 0 {
                fx.opacity = f.opacity;
            }
            if f.set & EF_TRANSFORM != 0 {
                fx.m = f.m;
                ext.translate = [Size::AUTO; 2];
            }
            if f.set & EF_ORIGIN != 0 {
                fx.origin = f.origin;
            }
            if f.set & EF_SHADOW != 0 {
                fx.nshadow = f.nshadow;
                fx.shadows = f.shadows;
            }
            if f.set & EF_CLIP != 0 {
                fx.clip_kind = f.clip_kind;
                fx.clip = f.clip;
            }
        }
    }
    let mut animated = false;
    if anim::ON && nt != 0 {
        let mut sh = anim::Shown {
            opacity: fx.opacity,
            bg: out.bg,
            fg: out.fg,
            m: (fx.set & EF_TRANSFORM != 0).then_some(fx.m),
            shift: None,
        };
        let key = i as u32 | (env.index as u32) << 16;
        animated = anim::animate(doc, tl, key, &timed[..nt], &mut sh);
        fx.opacity = sh.opacity;
        out.bg = sh.bg;
        out.fg = sh.fg;
        if let Some(m) = sh.m {
            fx.set |= EF_TRANSFORM;
            fx.m = m;
        }
        if let Some(s) = sh.shift {
            ext.translate = s;
        }
    }
    if let Some(r) = grad {
        doc.read_row(r, row);
        ext.grad = t.gradient(row.grad_geo, at(&row.grad, ..row.grad_n as usize));
    }
    #[cfg(not(feature = "panel"))]
    if let Some(r) = mask {
        doc.read_row(r, row);
        ext.mask = t.gradient(row.grad_geo, at(&row.grad, ..row.grad_n as usize));
    }
    ext.opacity = fx.opacity;
    if fx.nshadow != 0 {
        let mut l = [SHADOW0; MAX_SHADOWS];
        let n = (fx.nshadow as usize).min(MAX_SHADOWS);
        for (d, s) in l.iter_mut().zip(&fx.shadows).take(n) {
            *d = *s;
        }
        ext.sh = t.shadow(l);
    }
    if fx.clip_kind != CP_NONE {
        ext.cp = t.clip_shape((fx.clip_kind, fx.clip.map(size)));
    }
    #[cfg(not(feature = "panel"))]
    {
        ext.snap = t.snap_entry(snap);
    }
    if fx.set & EF_TRANSFORM != 0 && fx.m != EFFECT0.m {
        ext.xf = t.transform(fx.m, [size(fx.origin[0]), size(fx.origin[1])]);
    }
    #[cfg(not(feature = "panel"))]
    {
        out.src = i as u32 | (env.index as u32) << 16;
    }
    let verb = u32_at(n, N_VERB);
    if verb != 0 {
        out.verb = verb;
        out.has_arg = flags & F_HAS_ARG != 0;
        out.arg = if out.has_arg {
            env.eval(doc, u16_at(n, N_ARG)) as u16
        } else {
            0
        };
        out.hold = flags & F_HOLD != 0;
    }
    let af = u16_at(n, N_AUTOFOCUS);
    out.autofocus = af != NO && env.eval(doc, af) != 0;
    if kind == K_IMAGE && (n[N_SOURCE] == IMG_PICTURE || n[N_SOURCE] == IMG_RASTER) {
        let id = u32_at(n, N_IMAGE);
        // A raster image is laid out as its picture and drawn as its
        // decoded pixels (`layout::RASTER`).
        out.image = if n[N_SOURCE] == IMG_RASTER {
            super::layout::RASTER | u32_at(n, N_NAT_W) << 16 | id
        } else {
            id
        };
        out.picture = true;
        let (w, h) = doc.pictures().size(id as usize);
        out.nat_w = w;
        out.nat_h = h;
        // A picture SMIL animates is redrawn while its animations change
        // (`document::VS_SMIL`).
        #[cfg(not(feature = "panel"))]
        let v = doc.pictures().v;
        #[cfg(not(feature = "panel"))]
        let (first, count) = v.shapes(id as usize);
        #[cfg(not(feature = "panel"))]
        if let Some(sh) = count
            .checked_sub(1)
            .and_then(|l| v.shape(first + l))
            .filter(|sh| anim::ON && sh.flags & VS_SMIL != 0)
        {
            animated = true;
            if tl.now < i64::from(u32::from_le_bytes(sh.stroke)) * 1000 {
                tl.active = true;
            }
        }
    } else if kind == K_IMAGE {
        let key = u32_at(n, N_IMAGE);
        out.image = if flags & F_INDEXED_IMAGE != 0 {
            indexed_image(key, env.index as u32)
        } else {
            key
        };
        let (kw, kh) = (u32_at(n, N_NAT_W), u32_at(n, N_NAT_H));
        if kw != 0 && kh != 0 {
            out.nat_w = env.model.int(kw).max(1) * FX;
            out.nat_h = env.model.int(kh).max(1) * FX;
        }
    }
    out.anon = flags & F_ANON != 0;
    out.role = n[N_ROLE];
    if kind == K_RUN {
        out.brk = flags & F_BREAK != 0;
        out.cut = n[N_CUT];
    }
    let id = if kind == K_TEXT || kind == K_RUN {
        let len = u16_at(n, N_TEXT_LEN) as usize;
        let src = u32_at(n, N_TEXT);
        match n[N_TEXT_KIND] {
            T_STATIC => {
                let id = t.text_node(parent, out, doc.string(src as usize, len));
                if kind == K_TEXT {
                    t.text_levels(id, len, u16_at(n, N_LEVELS) as usize);
                }
                id
            }
            T_MODEL => {
                // A text field edits its model text (`document::edit_verb`).
                if out.verb != 0 && out.verb == edit_verb(src) {
                    out.edit = src;
                }
                t.text_node(parent, out, env.model.text(src))
            }
            T_FIELD => {
                let s = env
                    .model
                    .item(env.list, env.index.max(0) as usize, src as usize);
                // As much as the document was admitted for, where a model
                // holds more.
                #[cfg(not(feature = "panel"))]
                let s = at(s, ..utf8_prefix(s, doc.capacity(C_ITEM_TEXT) as usize));
                t.text_node(parent, out, s)
            }
            T_EXPR => {
                let mut digits = [0u8; 12];
                let s = decimal(env.eval(doc, src as u16), &mut digits);
                t.text_node(parent, out, s)
            }
            _ => t.text_node(parent, out, b""),
        }
    } else {
        t.add(parent, out)
    };
    if id == NONE {
        return Visit::Done;
    }
    if animated {
        tl.animated(id);
    }
    if super::layout::PAGED {
        t.page_edges(id, i, end, &mut ext);
    }
    t.set_ext(id, &ext);
    Visit::Children { i, end, parent: id }
}

/// Resolve a row's viewport-percentage lengths (`SZ_VW` and the rest, and
/// its margins and paddings that are, `vp_edge`) to px for a `w` x `h` CSS
/// px layout viewport: the surface this instance is built for.
fn viewport_units(s: &mut Style, w: i32, h: i32) {
    let wh = (w, h);
    if s.mask & (M_MAIN | M_LIMITS | M_POS | M_PAD | M_MARGIN) == 0 {
        return;
    }
    vp_sz(&mut s.size, wh);
    vp_sz(&mut s.basis, wh);
    vp_sz(&mut s.cross, wh);
    vp_sz(&mut s.min_main, wh);
    vp_sz(&mut s.max_main, wh);
    vp_sz(&mut s.min_cross, wh);
    vp_sz(&mut s.max_cross, wh);
    for z in &mut s.offset {
        vp_sz(z, wh);
    }
    #[cfg(not(feature = "panel"))]
    for v in s.pad.v.iter_mut().chain(&mut s.margin.v) {
        let u = v.wrapping_sub(VP_EDGE) as u32;
        if u < 4 << 26 {
            let mut z = Sz {
                kind: SZ_VW + (u >> 26) as u8,
                v: (u & 0x3FF_FFFF) as i32 - VP_BIAS,
            };
            vp_sz(&mut z, wh);
            *v = z.v;
        }
    }
}

/// A viewport-percentage length (`SZ_VW` and the rest) in px for a `w` x
/// `h` layout viewport; any other size as it is.
#[inline(never)]
fn vp_sz(z: &mut Sz, (w, h): (i32, i32)) {
    let side = match z.kind {
        SZ_VW => w,
        SZ_VH => h,
        SZ_VMIN => w.min(h),
        SZ_VMAX => w.max(h),
        _ => return,
    };
    // To the nearest 1/64, as the compiler reads a px length (`px_fx`):
    // truncated, 3vmax of a 480 px viewport fell 1/64 short of 14.4px.
    let x = side as i64 * FX as i64 * z.v as i64;
    let x = x + if x < 0 { -5_000 } else { 5_000 };
    *z = Sz::px(quot(x, 10_000).unwrap_or(0) as i32);
}

fn size(s: Sz) -> Size {
    match s.kind {
        SZ_PX => Size::px(s.v),
        SZ_PCT => Size::pct(s.v),
        SZ_CONTENT => Size::CONTENT,
        _ => Size::AUTO,
    }
}

fn rgba4(c: [u8; 4]) -> Rgba {
    Rgba(c[0], c[1], c[2], c[3])
}

/// Apply a style row to a node and its edges; returns whether it says
/// `display: none`.
fn apply(n: &mut Node, x: &mut Ext, s: &Style) -> bool {
    let m = s.mask;
    if m & M_DISPLAY != 0 && s.flags & RF_NONE != 0 {
        return true;
    }
    if m & M_MAIN != 0 {
        if s.flex & FLEX_SIZE != 0 {
            n.size = size(s.size);
        }
        if s.flex & FLEX_BASIS != 0 {
            n.basis = size(s.basis);
        }
        if s.flex & FLEX_GROW != 0 {
            n.grow = s.grow;
        }
        if s.flex & FLEX_SHRINK != 0 {
            n.shrink = s.shrink;
        }
    }
    if m & M_ALIGN != 0 {
        n.align = match s.align {
            ALIGN_START => Align::Start,
            ALIGN_CENTER => Align::Center,
            ALIGN_END => Align::End,
            ALIGN_BASELINE => Align::Baseline,
            _ => Align::Stretch,
        };
    }
    if m & M_PAD != 0 {
        s.pad.onto(&mut x.pad);
    }
    if m & M_GAP != 0 {
        n.gap = s.gap;
    }
    if m & M_GRID != 0 {
        n.min_cell = s.min_cell;
        n.cell_h = s.cell_h;
        n.cell_extra = s.cell_extra;
    }
    if m & M_BG != 0 {
        n.bg = rgba4(s.bg);
    }
    if m & M_FG != 0 {
        n.fg = rgba4(s.fg);
    }
    if m & M_SCROLL != 0 {
        n.scroll_key = s.scroll;
        if n.scroll_key != 0 {
            n.clip = true;
        }
    }
    if m & M_OVERFLOW != 0 {
        n.overflow = s.overflow;
    }
    if m & M_CLIP != 0 {
        n.clip = s.flags & RF_CLIP != 0 || n.scroll_key != 0;
        n.clip_only = s.flags & RF_CLIP_ONLY != 0;
    }
    if m & M_FLOW != 0 {
        let f = s.flow[0];
        if f != KEEP && f & FLOW_AXIS != 0 && matches!(n.kind, Kind::Row | Kind::Column) {
            n.kind = if f & FLOW_COLUMN != 0 {
                Kind::Column
            } else {
                Kind::Row
            };
        }
        for (v, to) in s
            .flow
            .iter()
            .zip([&mut n.flow, &mut n.justify, &mut n.content])
        {
            if *v != KEEP {
                *to = *v & !(FLOW_AXIS | FLOW_COLUMN);
            }
        }
    }
    if m & M_PIXELATED != 0 {
        n.pixelated = s.flags & RF_PIXELATED != 0;
    }
    if m & M_POINTER != 0 {
        n.pe = if s.flags & RF_NO_HIT != 0 {
            PE_NONE
        } else if s.flags & RF_HIT != 0 {
            PE_AUTO
        } else {
            PE_INHERIT
        };
    }
    if m & M_SHIFT != 0 {
        x.translate = [size(s.shift[0]), size(s.shift[1])];
    }
    if m & M_CLIP_RECT != 0 {
        x.clip = s.clip;
        x.clip_v = s.clip_v;
    }
    if m & M_BOX_SIZING != 0 {
        n.border_box = s.flags & RF_BORDER_BOX != 0;
    }
    if m & M_CONTAIN != 0 {
        n.contain = s.flags & RF_CONTAIN != 0;
    }
    if m & M_BORDER != 0 {
        s.border.onto(&mut x.border);
        x.dash = s.border_set >> 4;
        for k in 0..4 {
            if s.border_set & (1 << k) != 0 {
                x.border_color[k] = rgba4(s.border_color[k]);
            }
        }
    }
    if m & M_FLOAT != 0 {
        // A table cell's `vertical-align` rides in the top bits.
        #[cfg(not(feature = "panel"))]
        {
            x.valign = s.float_clear >> 6;
        }
        if s.float_clear & FC_FLOAT != 0 {
            x.float = s.float_clear & 3;
        }
        if s.float_clear & FC_CLEAR != 0 {
            x.clear = s.float_clear >> 2 & 3;
        }
    }
    #[cfg(not(feature = "panel"))]
    if m & M_RAISE != 0 {
        x.raise = s.raise;
    }
    if m & M_MARGIN != 0 {
        s.margin.onto(&mut x.margin);
        for k in 0..4 {
            if s.margin.set & (1 << k) != 0 {
                if x.margin[k] == MARGIN_AUTO {
                    x.margin[k] = 0;
                    x.margin_auto |= 1 << k;
                } else {
                    x.margin_auto &= !(1 << k);
                }
            }
        }
    }
    if m & M_POS != 0 {
        for k in 0..4 {
            if s.pos & (1 << k) != 0 {
                x.offset[k] = size(s.offset[k]);
            }
        }
        if s.pos & POS_Z != 0 {
            x.z = s.z;
            x.z_set = true;
        }
        // `position` under a condition, within its class (`flip.rs`).
        if s.pos & POS_SET != 0 {
            let alt = s.pos & POS_ALT != 0;
            n.position = match n.position {
                Position::Static | Position::Relative if alt => Position::Relative,
                Position::Static | Position::Relative => Position::Static,
                Position::Absolute | Position::Fixed if alt => Position::Fixed,
                Position::Absolute | Position::Fixed => Position::Absolute,
                p => p,
            };
        }
    }
    if m & M_TEXT != 0 {
        // Not where only `text-align-last` is set (`TA_KEEP`).
        #[cfg(not(feature = "panel"))]
        let align = s.text & TX_ALIGN != 0 && s.text_align & TA_KEEP == 0;
        #[cfg(feature = "panel")]
        let align = s.text & TX_ALIGN != 0;
        if align {
            // Its side; `text-align-last` rides in the bits above.
            #[cfg(not(feature = "panel"))]
            let side = s.text_align & 3;
            #[cfg(feature = "panel")]
            let side = s.text_align & !TA_RTL;
            n.text_align = match side {
                TA_CENTER => TextAlign::Center,
                TA_END => TextAlign::End,
                TA_JUSTIFY => TextAlign::Justify,
                _ => TextAlign::Start,
            };
            n.dir = (s.text_align & TA_RTL != 0) as u8;
        }
        #[cfg(not(feature = "panel"))]
        if s.text & TX_LAST != 0 {
            n.align_last = s.text_align >> TAL_SHIFT & 7;
        }
        if s.text & TX_WHITE_SPACE != 0 {
            n.white_space = WhiteSpace(ws_onto(n.white_space.0, s.white_space));
        }
        if s.text & TX_OVERFLOW != 0 {
            n.ellipsis = s.ellipsis != 0;
        }
        if s.text & TX_LINE_HEIGHT != 0 {
            n.line_height = s.line_height.max(0).min(i16::MAX as i32) as i16;
        }
        if s.text & TX_FONT != 0 {
            n.font = s.font;
        }
        if s.text & TX_BREAK != 0 {
            n.line_break = n.line_break & !s.line_break_set | s.line_break & s.line_break_set;
        }
    }
    if m & M_RADIUS != 0 {
        s.radius.onto(&mut x.radius);
    }
    if m & M_LIMITS != 0 {
        let l = s.limits;
        if l & LIM_CROSS != 0 {
            x.cross = size(s.cross);
        }
        if l & LIM_MIN_MAIN != 0 {
            // `auto` keeps the automatic minimum; a length replaces it (a
            // zero needs no edge record).
            let v = size(s.min_main);
            n.min_auto = v == Size::AUTO;
            x.min_main = if v == Size::px(0) { Size::AUTO } else { v };
        }
        if l & LIM_MAX_MAIN != 0 {
            x.max_main = size(s.max_main);
        }
        if l & LIM_MIN_CROSS != 0 {
            // Across, no minimum and a zero one are the same (layout takes
            // `auto` as 0 there): a zero needs no edge record either, so
            // `* { min-width: 0; min-height: 0 }` costs none.
            let v = size(s.min_cross);
            x.min_cross = if v == Size::px(0) { Size::AUTO } else { v };
        }
        if l & LIM_MAX_CROSS != 0 {
            x.max_cross = size(s.max_cross);
        }
    }
    false
}

/// `v` in decimal.
pub fn decimal(v: i32, out: &mut [u8; 12]) -> &[u8] {
    let mut i = out.len();
    let neg = v < 0;
    let mut u = v.unsigned_abs();
    loop {
        i -= 1;
        *at_mut(out, i) = b'0' + (u % 10) as u8;
        u /= 10;
        if u == 0 {
            break;
        }
    }
    if neg {
        i -= 1;
        *at_mut(out, i) = b'-';
    }
    at(out, i..)
}

/// A paged document's pages in order, as the reference browser prints them (the CLI's
/// `--pages`, prism_wpt; never a session): each part between forced
/// breaks (`Doc::page_start`) laid out whole, and cut where its flow runs
/// past the page area (`Tree::page_end`), each later page its flow moved
/// up to where the last ended; each page in its box (`Doc::page_box`), a
/// part laid out again where a page's area is of another width, from the
/// box or the place in a sliced box where the last page ended
/// (`Tree::page_mark`).
#[derive(Clone, Copy, Default)]
pub struct Pager {
    part: usize,
    y: i32,
    page: usize,
    w: i32,
    n: usize,
    mark: Option<(u16, i32)>,
}

impl Pager {
    /// The box of the page `next` lays out (`Doc::page_box`): the sheet
    /// it is on and the margins around its area.
    pub fn page_box(&self, doc: &Doc) -> [i32; 6] {
        doc.page_box(self.part, self.page == 0)
    }

    /// Whether every page has been laid out.
    pub fn done(&self, doc: &Doc) -> bool {
        self.part >= doc.pages().1
    }

    /// Set `t` to lay out the next page, its area's corner at `at` (fx):
    /// false past the last page.
    pub fn set(&self, doc: &Doc, t: &mut Tree, at: [i32; 2]) -> bool {
        let n = doc.pages().1;
        if self.part >= n {
            return false;
        }
        let end = if self.part + 1 < n {
            doc.page_start(self.part + 1)
        } else {
            0
        };
        t.page = [doc.page_start(self.part) as u16, end as u16];
        t.page_mono = doc.page_mono();
        t.page_cut = [self.part > 0, true];
        t.page_at = at;
        t.page_y = self.y;
        t.band = [0; 2];
        true
    }

    /// After the page `set` gave is laid out: where it ends (its band in
    /// `t`), and the next page after it; `Err` where its end is not
    /// broken yet.
    pub fn cut(&mut self, t: &mut Tree, wk: &Work) -> Result<(), Unbroken> {
        let top = t.viewport().y;
        let lo = if self.y > 0 { top } else { i32::MIN };
        self.page += 1;
        self.n = t.len();
        match t.page_end(wk)? {
            Some(y) => {
                t.band = [lo, y];
                self.y += y - top;
                self.mark = t.page_mark(y);
            }
            None => {
                if self.y > 0 {
                    t.band = [lo, i32::MAX];
                }
                self.part += 1;
                self.y = 0;
            }
        }
        Ok(())
    }

    /// Set `t` to lay out the next page, its sheet's corner at `at`
    /// (fx), as `next` does: its box (`page_box`), `None` past the last
    /// page; `Err` where its part is laid out again at its width (`w`,
    /// `n`, `mark`) and where the last page ended is not found there.
    pub fn start(
        &mut self,
        doc: &Doc,
        t: &mut Tree,
        wk: &mut Work,
        model: &Model,
        at: [i32; 2],
    ) -> Result<Option<[i32; 6]>, Unbroken> {
        let b = self.page_box(doc);
        let [_, _, mt, mr, _, ml] = b;
        let w = b[0] - ml - mr;
        let at = [at[0] + ml, at[1] + mt];
        if !self.set(doc, t, at) {
            return Ok(None);
        }
        if self.y > 0 && w != self.w {
            // Another width: the part again, the page from its mark.
            let (i, dy) = self.mark.ok_or(Unbroken)?;
            let (aw, ah) = area(b);
            t.page_y = 0;
            compose(doc, t, wk, model, aw, ah, &mut Interaction::default());
            if t.len() != self.n {
                return Err(Unbroken);
            }
            self.y = t.node_y(i) + dy - t.viewport().y;
            self.set(doc, t, at);
        }
        self.w = w;
        Ok(Some(b))
    }

    /// Lay out the next page into `t`, its sheet's corner at `at` (fx):
    /// `Ok(false)` past the last page.
    pub fn next(
        &mut self,
        doc: &Doc,
        t: &mut Tree,
        wk: &mut Work,
        model: &Model,
        at: [i32; 2],
    ) -> Result<bool, Unbroken> {
        let Some(b) = self.start(doc, t, wk, model, at)? else {
            return Ok(false);
        };
        let (aw, ah) = area(b);
        compose(doc, t, wk, model, aw, ah, &mut Interaction::default());
        self.cut(t, wk).map(|()| true)
    }
}

/// A page box's area (`Doc::page_box`), whole CSS px.
pub fn area([w, h, mt, mr, mb, ml]: [i32; 6]) -> (i32, i32) {
    (
        (w - ml - mr).checked_div(FX).unwrap_or(0),
        (h - mt - mb).checked_div(FX).unwrap_or(0),
    )
}
