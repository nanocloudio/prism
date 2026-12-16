//! Tables whose sizes an instance chooses.
//!
//! What a capacity (`profile.rs`, `C_*`) sizes is a `Table`: its entries
//! in one block of the module's heap, taken when the instance is made and
//! carved here into every table it holds (`Block`). A table's length is
//! what its instance holds of it; nothing about it is compiled in.
//!
//! This is the one place that turns the block's bytes into entries.
//! Everywhere else a `Table` is indexed as the slice it is, out of range a
//! fault through one cold function (`fixed::out_of_range`), as `fixed::Arr`.

use super::fixed::{at, at_mut};
use super::profile::{capacities, CAPACITIES};
use super::tier::ACTIVE;
use core::marker::PhantomData;
use core::mem::{align_of, size_of};

/// `len` entries of the instance's block.
///
/// All zeros, as a module's state begins, is no table: nothing reads one
/// before its instance's block is carved (an instance whose block is not
/// whole refuses to construct).
#[repr(transparent)]
pub struct Table<T> {
    place: Place,
    own: PhantomData<T>,
}

/// Where a table's entries are, and how many.
struct Place {
    at: *mut u8,
    len: usize,
}

impl<T> core::ops::Deref for Table<T> {
    type Target = [T];
    #[inline(always)]
    fn deref(&self) -> &[T] {
        // SAFETY: `Block` gave `len` entries here, initialised, to
        // this table alone, for as long as the instance lives. They are
        // somewhere, which spares every index a test that they are.
        unsafe {
            core::hint::assert_unchecked(!self.place.at.is_null());
            core::slice::from_raw_parts(self.place.at.cast(), self.place.len)
        }
    }
}

impl<T> core::ops::DerefMut for Table<T> {
    #[inline(always)]
    fn deref_mut(&mut self) -> &mut [T] {
        // SAFETY: as `deref`; the table is borrowed for as long.
        unsafe {
            core::hint::assert_unchecked(!self.place.at.is_null());
            core::slice::from_raw_parts_mut(self.place.at.cast(), self.place.len)
        }
    }
}

impl<T> Table<T> {
    /// `self[i]`, read in place rather than by a call: more code at each
    /// use, for what a line of text reads for every character.
    #[inline(always)]
    pub fn near(&self, i: usize) -> &T {
        at(self, i)
    }
}

// An index is read in place, for time. Built `compact` (a trade of a build's,
// no capability of its session's), it is a call: the code of reading in place,
// at every index of every capability, is more than the whole session's budget
// holds.
impl<T, I: core::slice::SliceIndex<[T]>> core::ops::Index<I> for Table<T> {
    type Output = I::Output;
    #[inline(always)]
    fn index(&self, i: I) -> &I::Output {
        if cfg!(feature = "compact") {
            entry(self, i)
        } else {
            at(self, i)
        }
    }
}

impl<T, I: core::slice::SliceIndex<[T]>> core::ops::IndexMut<I> for Table<T> {
    #[inline(always)]
    fn index_mut(&mut self, i: I) -> &mut I::Output {
        if cfg!(feature = "compact") {
            entry_mut(self, i)
        } else {
            at_mut(self, i)
        }
    }
}

#[inline(never)]
fn entry<T, I: core::slice::SliceIndex<[T]>>(t: &Table<T>, i: I) -> &I::Output {
    at(t, i)
}

#[inline(never)]
fn entry_mut<T, I: core::slice::SliceIndex<[T]>>(t: &mut Table<T>, i: I) -> &mut I::Output {
    at_mut(t, i)
}

/// The instance's block, being carved: what is left of it, and how many
/// entries its tables get (`profile::C_*`).
pub struct Block<'a> {
    at: *mut u8,
    left: usize,
    /// A table did not fit.
    short: bool,
    pub holds: &'a [u32; CAPACITIES],
}

impl<'a> Block<'a> {
    /// The block of `len` bytes at `at`, for tables of as many entries as
    /// `holds` says.
    ///
    /// # Safety
    /// The bytes are zeroed, unused by anything else and outlive every table
    /// taken from them. Every type taken is one zeros are a value of.
    pub unsafe fn new(at: *mut u8, len: usize, holds: &'a [u32; CAPACITIES]) -> Block<'a> {
        Block {
            at,
            left: len,
            short: at.is_null(),
            holds,
        }
    }

    /// What the instance holds of capacity `k` (`profile::C_*`).
    pub fn held(&self, k: usize) -> usize {
        *at(self.holds, k) as usize
    }

    /// Give `t` an entry for each the instance holds of capacity `k`.
    pub fn fill<T>(&mut self, t: &mut Table<T>, k: usize) {
        self.held_at(&mut t.place, k, Self::entry::<T>());
    }

    /// Give `t` `n` entries.
    pub fn take<T>(&mut self, t: &mut Table<T>, n: usize) {
        self.place(&mut t.place, n, Self::entry::<T>());
    }

    /// A `T`'s size, and in its low four bits its alignment (`place`).
    const fn entry<T>() -> usize {
        const { assert!(align_of::<T>() <= 8, "`PADS` allows for 8") }
        size_of::<T>() << 4 | align_of::<T>()
    }

    #[inline(never)]
    fn held_at(&mut self, p: &mut Place, k: usize, entry: usize) {
        self.place(p, self.held(k), entry);
    }

    /// Place `n` entries of `entry` (their size, and in its low four bits
    /// their alignment): all, or none where they do not fit.
    #[inline(never)]
    fn place(&mut self, p: &mut Place, n: usize, entry: usize) {
        let (size, align) = (entry >> 4, entry & 15);
        let pad = (self.at as usize).wrapping_neg() & (align - 1);
        let bytes = n.saturating_mul(size).saturating_add(pad);
        if self.short || bytes > self.left {
            self.short = true;
            (p.at, p.len) = (align as *mut u8, 0);
            return;
        }
        // SAFETY: `bytes` are left from `self.at` on, `pad` of them first.
        unsafe {
            (p.at, p.len) = (self.at.add(pad), n);
            self.at = self.at.add(bytes);
        }
        self.left -= bytes;
    }

    /// Whether every table fitted.
    pub fn whole(&self) -> bool {
        !self.short
    }
}

/// The most one table loses to its alignment, over the most tables an
/// instance has.
pub const PADS: usize = 48 * 8;

/// What a module with no capacities of its own to state holds of each: its
/// build's profile's.
pub static HOLDS: [u32; CAPACITIES] = capacities(&ACTIVE);

/// Bytes of the block such a module carves: tables of `each` bytes for one
/// of each capacity, and `more` that no one capacity scales.
pub const fn bytes(each: &[[u32; CAPACITIES]], more: usize) -> usize {
    bytes_of(&capacities(&ACTIVE), each, more)
}

/// As `bytes`, for a module that holds `holds` of each.
pub const fn bytes_of(holds: &[u32; CAPACITIES], each: &[[u32; CAPACITIES]], more: usize) -> usize {
    let (mut n, mut p) = (PADS + more, 0);
    while p < each.len() {
        let mut k = 0;
        while k < CAPACITIES {
            if each[p][k] != 0 {
                n += holds[k] as usize * each[p][k] as usize;
            }
            k += 1;
        }
        p += 1;
    }
    n
}

/// Such a module's block, in its own state.
#[repr(align(8))]
pub struct Held<const N: usize>([u8; N]);

impl<const N: usize> Held<N> {
    /// Its block, to carve.
    ///
    /// # Safety
    /// It is zeroed, carved once, and stays where it is for as long as the
    /// tables taken from it: in the module's state, as `module_new` runs.
    pub unsafe fn block(&mut self) -> Block<'static> {
        // SAFETY: the caller's.
        unsafe { self.block_of(&HOLDS) }
    }

    /// As `block`, for tables of as many entries as `holds` says
    /// (`bytes_of`).
    ///
    /// # Safety
    /// As `block`'s.
    pub unsafe fn block_of<'a>(&mut self, holds: &'a [u32; CAPACITIES]) -> Block<'a> {
        // SAFETY: the caller's.
        unsafe { Block::new(self.0.as_mut_ptr(), N, holds) }
    }
}
