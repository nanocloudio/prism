//! The model: application state a Prism document is bound to.
//!
//! An application supplies state and meaning; Prism draws. The application
//! sends its state as FMP messages on a channel into `prism_session`, which
//! keeps it here and builds the document from it. Activations come back as
//! FMP commands, so the application never sees boxes or pixels.
//!
//! The state is named values and lists of records with text fields. Names
//! are bound by the document: a key is the FNV-1a hash of its binding name
//! (`key(b"albums")`), so producer and document agree on names, not on
//! numbering.
//!
//! # Messages
//!
//! FMP framing (`[type u32 LE][len u16 LE][payload]`), type = FNV-1a of the
//! message name. Integers are little-endian.
//!
//! | Message | Payload |
//! |---|---|
//! | `model.int` | `[key u32][value i32]` |
//! | `model.text` | `[key u32][utf-8 bytes]` |
//! | `model.count` | `[key u32][count u16]`: the records held; records past it are dropped |
//! | `model.item` | `[key u32][index u16][field u8][utf-8 bytes]`: one text field of one held record |
//! | `model.total` | `[key u32][total u32]`: the list's length, when it holds a window of it |
//! | `model.window` | `[key u32][first u32]`: the list's index of the first record held |
//! | `model.commit` | empty: the state is consistent; draw it |
//! | `model.reset` | empty: forget every value and list |
//!
//! # Windows
//!
//! A list may be longer than a model holds (`MAX_ITEMS` records): the
//! application then sends its `model.total` and holds a window of it,
//! `model.count` records from index `model.window`; `model.item` indices
//! are within the window. A document lists it to its total, and a record
//! outside the window reads as empty. A windowed list (a template alone in
//! a scroll container) is instantiated only where it is in view, so when
//! what is in view leaves the window the session asks for another on its
//! `commands` output:
//!
//! | Command | Payload |
//! |---|---|
//! | `model.want` | `[key u32][first u32][count u16]`: hold records `first..first + count` |
//!
//! The session asks for as many records as the window it has, whichever the
//! application chose, so each side may hold its own number; where more are
//! in view than that, for as many as it holds, the first in view first. An
//! application that holds fewer than `count` sends those it can from
//! `first`.
//!
//! The session also says what device pixel ratio it draws at, when it
//! changes, so an application can send its images (`images.rs`) at the
//! resolution that needs:
//!
//! | Command | Payload |
//! |---|---|
//! | `surface.scale` | `[ratio u16]`: eighths (8 is 1x, 12 is 1.5x) |
//!
//! The application answers with `model.window`, `model.count` and the
//! records, then `model.commit`. A list without `model.total` is whole:
//! its length is its count and its window starts at 0, as before windows.
//!
//! Nothing is drawn from a half-sent update: the document is rebuilt only on
//! `model.commit`. A value never sent reads as 0 or empty. Text longer than
//! its slot is truncated at a character boundary; writes beyond the store's
//! bounds are dropped and set `overflowed`.
//!
//! # Bounds
//!
//! The contract is bounded on every tier, so a panel can state
//! what it holds and a producer can size to it. By profile (`profile.rs`);
//! of a list's records and a field's text a session holds what its
//! `max_items` and `item_text` say, and drops what is past them:
//!
//! | Bound | panel | interactive |
//! |---|---|---|
//! | Named values (`MAX_VALUES`) | 32 | 32 |
//! | A value's text (`VALUE_TEXT`) | 64 bytes | 64 bytes |
//! | Lists (`MAX_LISTS`) | 4 | 4 |
//! | Records sent of a list (`MAX_ITEMS`; longer lists are windows) | 32 | 64 |
//! | Text fields a record (`MAX_FIELDS`) | 2 | 2 |
//! | A field's text (`ITEM_TEXT`) | 24 bytes | 64 bytes |
//! | A message's payload (`MAX_PAYLOAD`) | 7 + `ITEM_TEXT` | 7 + `ITEM_TEXT` |
//! | A list's total (`model.total`) | 2^32 - 1 | 2^32 - 1 |
//!
//! Nothing in the contract is unbounded or resident on the session's side:
//! no host object, no reference the application holds into the session, no
//! query answered synchronously. Those belong to a browser-class tier's own
//! contracts, not this one.
//!
//! This file is self-contained (no `super::` imports) so a producer in
//! another project can mount it from Prism's published `prism-common` tree
//! and encode with the same code that decodes.

/// FNV-1a 32, the hash FMP message types and model keys use.
pub const fn key(name: &[u8]) -> u32 {
    let mut h: u32 = 0x811c_9dc5;
    let mut i = 0;
    while i < name.len() {
        h ^= name[i] as u32;
        h = h.wrapping_mul(0x0100_0193);
        i += 1;
    }
    h
}

pub const MSG_INT: u32 = key(b"model.int");
pub const MSG_TEXT: u32 = key(b"model.text");
pub const MSG_COUNT: u32 = key(b"model.count");
pub const MSG_ITEM: u32 = key(b"model.item");
pub const MSG_COMMIT: u32 = key(b"model.commit");
pub const MSG_RESET: u32 = key(b"model.reset");
pub const MSG_TOTAL: u32 = key(b"model.total");
pub const MSG_WINDOW: u32 = key(b"model.window");
/// From the session to the application: the records a windowed list needs.
pub const MSG_WANT: u32 = key(b"model.want");
/// From the session to the application: the device pixel ratio it draws
/// at, in eighths (u16), sent when it changes.
pub const MSG_SCALE: u32 = key(b"surface.scale");
/// A scroll container's offsets changed (`layout::Bindings`), on
/// `commands`: `[key u32][x i32][y i32]`, CSS px, the key its
/// `data-scroll` name's (a model key; the viewport's is
/// `layout::ROOT_SCROLL`). A model int of that name sets the offset down.
pub const MSG_SCROLL_AT: u32 = key(b"scroll.at");
/// From the session to the application: a text field's value after an
/// edit, `[key u32][UTF-8]`, `key` the model text the field shows
/// (`<input data-text="key">`). The session keeps the value in its model
/// until the application sends that text itself. A value holds
/// `VALUE_TEXT` bytes.
pub const MSG_FIELD: u32 = key(b"text.value");

/// `prism_session`'s `video` input: raw RGB565 LE frames of `video.w` x
/// `video.h` (model ints), each whole one shown as the image `video`.
pub const VIDEO_KEY: u32 = key(b"video");
pub const VIDEO_W: u32 = key(b"video.w");
pub const VIDEO_H: u32 = key(b"video.h");

// The capacities follow the build's tier profile, so a
// producer and the session built in the same variant agree. `profile.rs`
// and `tier.rs` sit beside this file and import nothing else, so mounting
// them here keeps this file self-contained.
#[allow(
    clippy::duplicate_mod,
    reason = "fixed.rs is generic types only; model.rs mounts its own copy so this file stays self-contained"
)]
#[path = "fixed.rs"]
pub mod fixed;
#[path = "profile.rs"]
pub mod profile;
#[path = "tables.rs"]
pub mod tables;
#[path = "tier.rs"]
pub mod tier;
use fixed::Arr;
use profile::{CAPACITIES, C_ITEMS, C_ITEM_TEXT};
use tables::{Block, Table};

pub const MAX_VALUES: usize = 32;
pub const VALUE_TEXT: usize = 64;
pub const MAX_LISTS: usize = 4;
pub const MAX_FIELDS: usize = 2;
/// Most records of a list an application sends at a time (a longer list
/// goes as a window of it) until a `model.want` asks for more: what its
/// build's profile holds. A session may hold more (`max_items`).
pub const MAX_ITEMS: usize = tier::ACTIVE.max_items;
/// Most bytes of text one item's field is sent as.
pub const ITEM_TEXT: usize = 64;

/// Largest payload any message needs.
pub const MAX_PAYLOAD: usize = 4 + 2 + 1 + ITEM_TEXT;

// Text, a value's or an item field's: its length, then as many bytes of it
// as its place holds.

fn set_text(t: &mut [u8], b: &[u8]) {
    let Some((len, bytes)) = t.split_first_mut() else {
        return;
    };
    let n = utf8_prefix(b, bytes.len());
    for (d, &c) in bytes.iter_mut().zip(b).take(n) {
        *d = c;
    }
    *len = n as u8;
}

fn text(t: &[u8]) -> &[u8] {
    match t.split_first() {
        Some((&n, bytes)) => fixed::at(bytes, ..n as usize),
        None => &[],
    }
}

/// The longest prefix of `b` of at most `cap` bytes that ends on a UTF-8
/// character boundary.
#[inline(never)]
pub fn utf8_prefix(b: &[u8], cap: usize) -> usize {
    if b.len() <= cap {
        return b.len();
    }
    let mut n = cap;
    while n > 0 && (b[n] & 0xC0) == 0x80 {
        n -= 1;
    }
    n
}

const HAS_INT: u8 = 1;
const HAS_TEXT: u8 = 2;

pub struct Model {
    keys: Arr<u32, MAX_VALUES>,
    /// Which of a value's int and text have been set.
    kinds: Arr<u8, MAX_VALUES>,
    ints: Arr<i32, MAX_VALUES>,
    texts: Arr<[u8; 1 + VALUE_TEXT], MAX_VALUES>,
    values: usize,
    list_keys: Arr<u32, MAX_LISTS>,
    counts: Arr<u16, MAX_LISTS>,
    /// The list's length when it is held as a window (0: it is whole), and
    /// the index of its first held record.
    totals: Arr<u32, MAX_LISTS>,
    firsts: Arr<u32, MAX_LISTS>,
    /// Each list's items in turn, `MAX_FIELDS` texts of `text` bytes each.
    items: Table<u8>,
    max_items: usize,
    text: usize,
    lists: usize,
    /// Bumped by every commit.
    pub generation: u32,
    /// Set when a write was dropped for want of room.
    pub overflowed: bool,
}

/// What applying one message did.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Applied {
    /// The state changed, or may have; not yet committed.
    Pending,
    /// The producer committed: rebuild the document.
    Commit,
    /// Not a model message, or malformed; ignored.
    Ignored,
}

impl Model {
    /// Bytes of the items of every list, for what `holds` says.
    pub const fn item_bytes(holds: &[u32; CAPACITIES]) -> usize {
        (MAX_LISTS * MAX_FIELDS * (1 + holds[C_ITEM_TEXT] as usize))
            .saturating_mul(holds[C_ITEMS] as usize)
    }

    /// Take its tables from `b`.
    pub fn carve(&mut self, b: &mut Block) {
        self.max_items = b.held(C_ITEMS);
        self.text = b.held(C_ITEM_TEXT);
        b.take(&mut self.items, Self::item_bytes(b.holds));
    }

    /// Bytes an item's field holds.
    pub fn item_text(&self) -> usize {
        self.text
    }

    /// Most items a list holds.
    pub fn max_items(&self) -> usize {
        self.max_items
    }

    /// Where field `field` of item `index` of list `l` is in `items`.
    fn field(&self, l: usize, index: usize, field: usize) -> core::ops::Range<usize> {
        let size = 1 + self.text;
        let at = ((l * self.max_items + index) * MAX_FIELDS + field) * size;
        at..at + size
    }

    pub fn clear(&mut self) {
        self.values = 0;
        self.lists = 0;
        self.overflowed = false;
    }

    fn value(&self, k: u32) -> Option<usize> {
        (0..self.values).find(|&i| self.keys[i] == k)
    }

    fn value_mut(&mut self, k: u32) -> Option<usize> {
        if let Some(i) = self.value(k) {
            return Some(i);
        }
        if self.values >= MAX_VALUES {
            self.overflowed = true;
            return None;
        }
        let i = self.values;
        self.values += 1;
        self.keys[i] = k;
        self.kinds[i] = 0;
        self.ints[i] = 0;
        self.texts[i][0] = 0;
        Some(i)
    }

    fn list(&self, k: u32) -> Option<usize> {
        (0..self.lists).find(|&i| self.list_keys[i] == k)
    }

    fn list_mut(&mut self, k: u32) -> Option<usize> {
        if let Some(i) = self.list(k) {
            return Some(i);
        }
        if self.lists >= MAX_LISTS {
            self.overflowed = true;
            return None;
        }
        let i = self.lists;
        self.lists += 1;
        self.list_keys[i] = k;
        self.counts[i] = 0;
        self.totals[i] = 0;
        self.firsts[i] = 0;
        Some(i)
    }

    pub fn int(&self, k: u32) -> i32 {
        self.value(k).map_or(0, |i| self.ints[i])
    }

    pub fn text(&self, k: u32) -> &[u8] {
        match self.value(k) {
            Some(i) => text(&self.texts[i]),
            None => &[],
        }
    }

    /// The list's length: its total when it is held as a window, else
    /// its count.
    pub fn count(&self, k: u32) -> usize {
        self.list(k).map_or(0, |i| {
            if self.totals[i] > 0 {
                self.totals[i] as usize
            } else {
                self.counts[i] as usize
            }
        })
    }

    /// The records of list `k` the model holds: the first one's index and
    /// how many.
    pub fn held(&self, k: u32) -> (usize, usize) {
        self.list(k).map_or((0, 0), |i| {
            (self.firsts[i] as usize, self.counts[i] as usize)
        })
    }

    /// Field `field` of record `index` of list `k` (its index in the whole
    /// list); empty when the model does not hold it.
    pub fn item(&self, k: u32, index: usize, field: usize) -> &[u8] {
        match self.list(k) {
            Some(l) if field < MAX_FIELDS => {
                let first = self.firsts[l] as usize;
                match index.checked_sub(first) {
                    Some(slot) if slot < self.counts[l] as usize => {
                        text(&self.items[self.field(l, slot, field)])
                    }
                    _ => &[],
                }
            }
            _ => &[],
        }
    }

    /// List `k` is `total` records long, held as a window (0: whole).
    pub fn set_total(&mut self, k: u32, total: usize) {
        if let Some(l) = self.list_mut(k) {
            self.totals[l] = total.min(u32::MAX as usize) as u32;
        }
    }

    /// List `k`'s window starts at record `first`.
    pub fn set_window(&mut self, k: u32, first: usize) {
        if let Some(l) = self.list_mut(k) {
            self.firsts[l] = first.min(u32::MAX as usize) as u32;
        }
    }

    pub fn set_int(&mut self, k: u32, v: i32) {
        if let Some(i) = self.value_mut(k) {
            self.ints[i] = v;
            self.kinds[i] |= HAS_INT;
        }
    }

    pub fn set_text(&mut self, k: u32, b: &[u8]) {
        if let Some(i) = self.value_mut(k) {
            set_text(&mut self.texts[i], b);
            self.kinds[i] |= HAS_TEXT;
        }
    }

    pub fn set_count(&mut self, k: u32, n: usize) {
        if let Some(l) = self.list_mut(k) {
            if n > self.max_items {
                self.overflowed = true;
            }
            let n = n.min(self.max_items);
            // Those a longer list gains are empty.
            for i in self.counts[l] as usize..n {
                for f in 0..MAX_FIELDS {
                    let at = self.field(l, i, f).start;
                    self.items[at] = 0;
                }
            }
            self.counts[l] = n as u16;
        }
    }

    pub fn set_item(&mut self, k: u32, index: usize, field: usize, b: &[u8]) {
        if index >= self.max_items || field >= MAX_FIELDS {
            self.overflowed = true;
            return;
        }
        if let Some(l) = self.list_mut(k) {
            if index >= self.counts[l] as usize {
                self.set_count(k, index + 1);
            }
            let at = self.field(l, index, field);
            set_text(&mut self.items[at], b);
        }
    }

    pub fn commit(&mut self) {
        self.generation = self.generation.wrapping_add(1);
    }

    /// Apply one FMP message.
    pub fn apply(&mut self, msg_type: u32, p: &[u8]) -> Applied {
        if msg_type == MSG_COMMIT {
            self.commit();
            return Applied::Commit;
        }
        if msg_type == MSG_RESET {
            self.clear();
            return Applied::Pending;
        }
        if p.len() < 4 {
            return Applied::Ignored;
        }
        let k = u32::from_le_bytes([p[0], p[1], p[2], p[3]]);
        let rest = p.get(4..).unwrap_or(&[]);
        match msg_type {
            MSG_INT if rest.len() == 4 => {
                self.set_int(k, i32::from_le_bytes([rest[0], rest[1], rest[2], rest[3]]))
            }
            MSG_TEXT => self.set_text(k, rest),
            MSG_COUNT if rest.len() == 2 => {
                self.set_count(k, u16::from_le_bytes([rest[0], rest[1]]) as usize)
            }
            MSG_ITEM if rest.len() >= 3 => {
                let index = u16::from_le_bytes([rest[0], rest[1]]) as usize;
                self.set_item(k, index, rest[2] as usize, rest.get(3..).unwrap_or(&[]));
            }
            MSG_TOTAL if rest.len() == 4 => self.set_total(
                k,
                u32::from_le_bytes([rest[0], rest[1], rest[2], rest[3]]) as usize,
            ),
            MSG_WINDOW if rest.len() == 4 => self.set_window(
                k,
                u32::from_le_bytes([rest[0], rest[1], rest[2], rest[3]]) as usize,
            ),
            _ => return Applied::Ignored,
        }
        Applied::Pending
    }
}

// --- Encoding, for producers ----------------------------------------------
//
// Each encoder writes one message's payload into `out` and returns its FMP
// type and payload length, ready for the SDK's `msg_write`. `out` must hold
// `MAX_PAYLOAD` bytes; text is truncated as the store would truncate it.

fn put_key(out: &mut [u8], k: u32) {
    for (d, c) in out.iter_mut().zip(k.to_le_bytes()) {
        *d = c;
    }
}

pub fn encode_int(out: &mut [u8], k: u32, v: i32) -> (u32, usize) {
    put_key(out, k);
    out[4..8].copy_from_slice(&v.to_le_bytes());
    (MSG_INT, 8)
}

pub fn encode_text(out: &mut [u8], k: u32, b: &[u8]) -> (u32, usize) {
    put_key(out, k);
    let n = utf8_prefix(b, VALUE_TEXT);
    out[4..4 + n].copy_from_slice(&b[..n]);
    (MSG_TEXT, 4 + n)
}

pub fn encode_count(out: &mut [u8], k: u32, n: usize) -> (u32, usize) {
    put_key(out, k);
    out[4..6].copy_from_slice(&(n.min(u16::MAX as usize) as u16).to_le_bytes());
    (MSG_COUNT, 6)
}

pub fn encode_total(out: &mut [u8], k: u32, total: usize) -> (u32, usize) {
    put_key(out, k);
    out[4..8].copy_from_slice(&(total.min(u32::MAX as usize) as u32).to_le_bytes());
    (MSG_TOTAL, 8)
}

pub fn encode_window(out: &mut [u8], k: u32, first: usize) -> (u32, usize) {
    put_key(out, k);
    out[4..8].copy_from_slice(&(first.min(u32::MAX as usize) as u32).to_le_bytes());
    (MSG_WINDOW, 8)
}

/// `model.want`, from the session: list `k`'s records `first..first + n`.
pub fn encode_want(out: &mut [u8], k: u32, first: usize, n: usize) -> (u32, usize) {
    put_key(out, k);
    out[4..8].copy_from_slice(&(first.min(u32::MAX as usize) as u32).to_le_bytes());
    out[8..10].copy_from_slice(&(n.min(u16::MAX as usize) as u16).to_le_bytes());
    (MSG_WANT, 10)
}

/// A `model.want` payload: the list's key, the first record and how many.
pub fn decode_want(p: &[u8]) -> Option<(u32, usize, usize)> {
    if p.len() != 10 {
        return None;
    }
    Some((
        u32::from_le_bytes([p[0], p[1], p[2], p[3]]),
        u32::from_le_bytes([p[4], p[5], p[6], p[7]]) as usize,
        u16::from_le_bytes([p[8], p[9]]) as usize,
    ))
}

pub fn encode_item(out: &mut [u8], k: u32, index: usize, field: usize, b: &[u8]) -> (u32, usize) {
    put_key(out, k);
    out[4..6].copy_from_slice(&(index.min(u16::MAX as usize) as u16).to_le_bytes());
    out[6] = field as u8;
    let n = utf8_prefix(b, ITEM_TEXT);
    out[7..7 + n].copy_from_slice(&b[..n]);
    (MSG_ITEM, 7 + n)
}

/// Streams a whole model as messages, from `model.reset` to `model.commit`, so a
/// producer can keep its state in a `Model` and send all of it after each
/// change. Holds only a position: a producer under back-pressure keeps the
/// cursor and resumes. Every value's int and text are sent as set; every
/// list is sent as its count, then each field of each record.
#[derive(Clone, Copy, Default)]
pub struct Snapshot {
    phase: u8,
    i: usize,
    j: usize,
    k: usize,
}

impl Snapshot {
    pub fn new() -> Snapshot {
        Snapshot::default()
    }

    /// Whether the last message, the commit, has been produced.
    pub fn done(&self) -> bool {
        self.phase == 5
    }

    /// The next message: its payload is written into `out`, which must hold
    /// `MAX_PAYLOAD` bytes. `None` once the commit has been produced. The
    /// cursor advances only when `advance` is called, so a message refused
    /// by a full channel is produced again.
    pub fn peek(&self, md: &Model, out: &mut [u8]) -> Option<(u32, usize)> {
        let mut c = *self;
        c.next(md, out)
    }

    /// Step past the message `peek` last produced.
    pub fn advance(&mut self, md: &Model) {
        let mut scratch = [0u8; MAX_PAYLOAD];
        let _ = self.next(md, &mut scratch);
    }

    fn next(&mut self, md: &Model, out: &mut [u8]) -> Option<(u32, usize)> {
        loop {
            match self.phase {
                0 => {
                    self.phase = 1;
                    return Some((MSG_RESET, 0));
                }
                // Values: int (j = 0) then text (j = 1) of value i.
                1 => {
                    if self.i >= md.values {
                        self.phase = 2;
                        self.i = 0;
                        continue;
                    }
                    let (i, j) = (self.i, self.j);
                    if j == 0 {
                        self.j = 1;
                    } else {
                        self.j = 0;
                        self.i += 1;
                    }
                    let k = md.keys[i];
                    if j == 0 && md.kinds[i] & HAS_INT != 0 {
                        return Some(encode_int(out, k, md.ints[i]));
                    }
                    if j == 1 && md.kinds[i] & HAS_TEXT != 0 {
                        return Some(encode_text(out, k, text(&md.texts[i])));
                    }
                }
                // Lists: list i's total and window when it is held as a
                // window (k counts them), its count, then (record j, field k).
                2 => {
                    if self.i >= md.lists {
                        self.phase = 4;
                        continue;
                    }
                    let i = self.i;
                    let windowed = md.totals[i] > 0;
                    if self.k == 0 {
                        self.k = 1;
                        if windowed {
                            return Some(encode_total(out, md.list_keys[i], md.totals[i] as usize));
                        }
                    }
                    if self.k == 1 {
                        self.k = 2;
                        if windowed {
                            return Some(encode_window(
                                out,
                                md.list_keys[i],
                                md.firsts[i] as usize,
                            ));
                        }
                    }
                    self.phase = 3;
                    self.j = 0;
                    self.k = 0;
                    return Some(encode_count(out, md.list_keys[i], md.counts[i] as usize));
                }
                3 => {
                    let l = self.i;
                    if self.j >= md.counts[l] as usize {
                        self.phase = 2;
                        self.i += 1;
                        continue;
                    }
                    let (j, k) = (self.j, self.k);
                    self.k += 1;
                    if self.k >= MAX_FIELDS {
                        self.k = 0;
                        self.j += 1;
                    }
                    let text = text(&md.items[md.field(l, j, k)]);
                    if !text.is_empty() {
                        return Some(encode_item(out, md.list_keys[l], j, k, text));
                    }
                }
                4 => {
                    self.phase = 5;
                    return Some((MSG_COMMIT, 0));
                }
                _ => return None,
            }
        }
    }
}
