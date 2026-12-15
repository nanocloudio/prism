//! What a composed frame used of each capacity an image records
//! (`document::H_CAPACITIES`), in the record's order: the oracle of the
//! compiler's figures. `prism_wpt` compares every document it draws with
//! its own record; no session calls this.

use super::super::document::Doc;
use super::super::draw::DrawList;
use super::super::profile::{
    CAPACITIES, C_DEPTH, C_DOC_BYTES, C_EFFECTS, C_EXT, C_FACES, C_FLEX, C_FLOATS, C_FONTS,
    C_GLYPHS, C_IMAGES, C_MEDIA, C_NODES, C_OPS, C_SEGMENT, C_SHAPED, C_SPLITS, C_STOPS, C_TEXT,
};
use super::{Kind, Tree, BOX_ONLY, NONE, NO_WINDOW};

/// The first capacity `doc`'s frame, composed in `t` and painted in
/// `list`, used more of than `doc` records: its index, what was used and
/// what is recorded. A capacity recorded as a floor is not compared.
pub fn over(t: &Tree, list: &DrawList, doc: &Doc, bytes: usize) -> Option<(usize, u32, u32)> {
    let (u, open) = (used(t, list, doc, bytes), doc.open_capacities());
    (0..CAPACITIES)
        .find(|&k| open >> k & 1 == 0 && u[k] > doc.capacity(k))
        .map(|k| (k, u[k], doc.capacity(k)))
}

/// What `doc`'s frame, composed in `t` and painted in `list`, used of each
/// capacity: 0 for those a frame does not show (a list's items and an
/// item's text are the model's, an image's side the application's).
pub fn used(t: &Tree, list: &DrawList, doc: &Doc, bytes: usize) -> [u32; CAPACITIES] {
    let mut u = [0u32; CAPACITIES];
    let mut most = |k: usize, v: usize| u[k] = u[k].max(v as u32);
    most(C_NODES, t.len);
    most(C_TEXT, t.text_len);
    most(C_EXT, t.nexts);
    let split = |&&o: &&u16| o & BOX_ONLY != 0;
    most(
        C_SPLITS,
        t.order[..t.order_len].iter().filter(split).count(),
    );
    most(C_OPS, list.ops().len());
    most(C_GLYPHS, list.glyphs_len());
    most(
        C_STOPS,
        list.paints()
            .iter()
            .map(|p| p.n as usize)
            .max()
            .unwrap_or(0),
    );
    let shared = t.ngrads.max(t.nxforms).max(t.nshadows).max(t.nclips);
    most(C_EFFECTS, shared);
    most(C_SHAPED, t.shaped.held());
    most(C_FACES, doc.face_count());
    most(C_MEDIA, doc.media_count());
    most(C_DOC_BYTES, bytes);
    for i in 0..t.len {
        let n = &t.nodes[i];
        let mut depth = 1;
        let mut p = n.parent;
        while p != NONE {
            depth += 1;
            p = t.nodes[p as usize].parent;
        }
        most(C_DEPTH, depth);
        if matches!(n.kind, Kind::Text | Kind::Run) {
            most(C_FONTS, n.font as usize + 1);
            most(C_SEGMENT, n.nitems as usize);
        }
        // A flex container's items, and the boxes a block places.
        let block = n.kind == Kind::Block;
        if block || matches!(n.kind, Kind::Row | Kind::Column) && n.win == NO_WINDOW {
            let (mut c, mut kids) = (n.first, 0);
            while c != NONE {
                let ci = c as usize;
                kids += (t.in_flow(ci) || block && !t.nodes[ci].hidden) as usize;
                c = t.nodes[ci].next;
            }
            most(C_FLEX, kids);
        }
        if block && t.own_context(i) {
            // Its floats and those of the blocks in its flow.
            let floats = (i + 1..t.len).filter(|&j| {
                let mut r = t.nodes[j].parent as usize;
                while r > i && !t.own_context(r) {
                    r = t.nodes[r].parent as usize;
                }
                t.floats(j) && !t.nodes[j].hidden && r == i
            });
            most(C_FLOATS, floats.count());
        }
    }
    // Application images, each key once.
    let key = |i: usize| {
        let n = &t.nodes[i];
        (n.kind == Kind::Image && !n.picture && n.image != 0).then_some(n.image)
    };
    let keys = (0..t.len).filter(|&i| key(i).is_some() && !(0..i).any(|j| key(j) == key(i)));
    most(C_IMAGES, keys.count());
    u
}
