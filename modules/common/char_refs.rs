//! A document's named character references, resolved (HTML §13.2.5.73):
//! the names of the standard's table (`entities.rs`) that the text after
//! any `&` in the document could be read as, each with its code points.
//!
//! The document front end (`prism_svgdoc`) holds the standard's table and
//! resolves them for each document it hands the compiler
//! (`entities::collect`, `front_page.rs`); the compiler's tokenizer reads
//! a reference by this table alone (`prism_compile/entity.rs`), so it
//! links none of the standard's 2,231 names. A name the tokenizer asks
//! for that is not here is no name of the standard's.
//!
//! The table is its entries in name order, each [`ENTRY`] bytes and the
//! name: its length (bit 7: a legacy name too, which matches without
//! `;`), the code point (u24 LE) and the second (u16 LE, 0 for none).
//! The bytes are what a verdict carries.
//!
//! Self-contained: names no other module.

/// An entry's bytes before its name.
pub const ENTRY: usize = 6;
/// The standard's names with `;` (`entity_data.rs` `ENT_NAMES`): the most
/// a table holds.
pub const MAX_REFS: usize = 2125;
/// The most bytes a table takes: every name (14,004 bytes) and its entry.
pub const REFS_MAX: usize = 14_004 + ENTRY * MAX_REFS;
/// The longest name (without `;`).
pub const NAME_MAX: usize = 31;

pub struct Refs {
    pub buf: [u8; REFS_MAX],
    pub len: usize,
    /// Where each entry starts, in order.
    at: [u16; MAX_REFS],
    n: usize,
}

impl Refs {
    pub fn clear(&mut self) {
        self.len = 0;
        self.n = 0;
    }

    /// Index `buf[..len]` (entries in name order, as `collect` and a
    /// verdict leave them): false where they are not a table.
    pub fn index(&mut self) -> bool {
        self.n = 0;
        let mut p = 0;
        while p < self.len {
            let l = (self.buf[p] & 0x7F) as usize;
            if self.n == MAX_REFS || l == 0 || l > NAME_MAX || p + ENTRY + l > self.len {
                self.clear();
                return false;
            }
            self.at[self.n] = p as u16;
            self.n += 1;
            p += ENTRY + l;
        }
        true
    }

    fn name(&self, k: usize) -> &[u8] {
        let p = self.at[k] as usize;
        let l = (self.buf[p] & 0x7F) as usize;
        &self.buf[p + ENTRY..p + ENTRY + l]
    }

    /// Entry `n`'s index, or where it would go.
    fn find(&self, n: &[u8]) -> Result<usize, usize> {
        let (mut lo, mut hi) = (0, self.n);
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            match self.name(mid).cmp(n) {
                core::cmp::Ordering::Less => lo = mid + 1,
                core::cmp::Ordering::Greater => hi = mid,
                core::cmp::Ordering::Equal => return Ok(mid),
            }
        }
        Err(lo)
    }

    /// The named reference `n` (without its `;`): its code points (the
    /// second 0 if none) and whether it is a legacy name too.
    pub fn get(&self, n: &[u8]) -> Option<(u32, u32, bool)> {
        let k = self.find(n).ok()?;
        let b = &self.buf[self.at[k] as usize..];
        let cp = b[1] as u32 | (b[2] as u32) << 8 | (b[3] as u32) << 16;
        let second = b[4] as u32 | (b[5] as u32) << 8;
        Some((cp, second, b[0] & 0x80 != 0))
    }

    /// Add `n` (a name of the standard's) unless it is here. False when it
    /// does not fit, which a table of the standard's names always does.
    pub fn insert(&mut self, n: &[u8], cp: u32, second: u32, legacy: bool) -> bool {
        let Err(k) = self.find(n) else {
            return true;
        };
        let l = n.len();
        if l == 0 || l > NAME_MAX || self.n == MAX_REFS || self.len + ENTRY + l > REFS_MAX {
            return false;
        }
        let p = if k < self.n {
            self.at[k] as usize
        } else {
            self.len
        };
        // Those after it move up.
        for i in (p..self.len).rev() {
            self.buf[i + ENTRY + l] = self.buf[i];
        }
        let e = [
            l as u8 | (legacy as u8) << 7,
            cp as u8,
            (cp >> 8) as u8,
            (cp >> 16) as u8,
            second as u8,
            (second >> 8) as u8,
        ];
        self.buf[p..p + ENTRY].copy_from_slice(&e);
        self.buf[p + ENTRY..p + ENTRY + l].copy_from_slice(n);
        self.len += ENTRY + l;
        self.index()
    }
}
