//! Indexing without a panic site at every index.
//!
//! A module's panic handler never reads a panic's message, and its
//! location only to name the fault; but each index into a slice that may
//! be out of range is a call that passes them, and each a location of its
//! own in the module's read-only data: hundreds, over the tree, the draw list and the
//! session's buffers. `Arr` is a fixed array indexed as its slice is, and
//! `Slice` a borrowed slice; out of range is a fault as before, through
//! one cold function (`out_of_range`). Measured on the interactive session
//! (2026-12-05): 511 panic locations down to 186, 8.5 KB of Thumb code and data.
//!
//! Mounted by each file that uses it (`draw.rs`, which the layout, the
//! draw encoder and the session reach it through, `document.rs`,
//! `shape.rs`, `model.rs`), as `profile.rs` is: those files are mounted by
//! different sets of modules, and none imports the others.

/// A fixed array, indexed as its slice is.
#[derive(Clone, Copy, PartialEq)]
#[repr(transparent)]
pub struct Arr<T, const N: usize>(pub [T; N]);

impl<T: Copy + Default, const N: usize> Default for Arr<T, N> {
    fn default() -> Self {
        Arr([T::default(); N])
    }
}

impl<T, const N: usize> core::ops::Deref for Arr<T, N> {
    type Target = [T];
    #[inline(always)]
    fn deref(&self) -> &[T] {
        &self.0
    }
}

impl<T, const N: usize> core::ops::DerefMut for Arr<T, N> {
    #[inline(always)]
    fn deref_mut(&mut self) -> &mut [T] {
        &mut self.0
    }
}

impl<T, I: core::slice::SliceIndex<[T]>, const N: usize> core::ops::Index<I> for Arr<T, N> {
    type Output = I::Output;
    #[inline(always)]
    fn index(&self, i: I) -> &I::Output {
        match self.0.get(i) {
            Some(v) => v,
            None => out_of_range(),
        }
    }
}

impl<T, I: core::slice::SliceIndex<[T]>, const N: usize> core::ops::IndexMut<I> for Arr<T, N> {
    #[inline(always)]
    fn index_mut(&mut self, i: I) -> &mut I::Output {
        match self.0.get_mut(i) {
            Some(v) => v,
            None => out_of_range(),
        }
    }
}

/// A borrowed slice, indexed as it is.
#[derive(Clone, Copy)]
#[repr(transparent)]
pub struct Slice<'a, T>(pub &'a [T]);

impl<'a, T> Slice<'a, T> {
    /// `self[i]`, borrowed for as long as the slice is.
    #[inline(always)]
    pub fn at<I: core::slice::SliceIndex<[T]>>(self, i: I) -> &'a I::Output {
        match self.0.get(i) {
            Some(v) => v,
            None => out_of_range(),
        }
    }
}

impl<T> core::ops::Deref for Slice<'_, T> {
    type Target = [T];
    #[inline(always)]
    fn deref(&self) -> &[T] {
        self.0
    }
}

impl<T, I: core::slice::SliceIndex<[T]>> core::ops::Index<I> for Slice<'_, T> {
    type Output = I::Output;
    #[inline(always)]
    fn index(&self, i: I) -> &I::Output {
        match self.0.get(i) {
            Some(v) => v,
            None => out_of_range(),
        }
    }
}

/// A borrowed mutable slice, indexed as it is.
#[repr(transparent)]
pub struct SliceMut<'a, T>(pub &'a mut [T]);

impl<T> core::ops::Deref for SliceMut<'_, T> {
    type Target = [T];
    #[inline(always)]
    fn deref(&self) -> &[T] {
        self.0
    }
}

impl<T> core::ops::DerefMut for SliceMut<'_, T> {
    #[inline(always)]
    fn deref_mut(&mut self) -> &mut [T] {
        self.0
    }
}

impl<T, I: core::slice::SliceIndex<[T]>> core::ops::Index<I> for SliceMut<'_, T> {
    type Output = I::Output;
    #[inline(always)]
    fn index(&self, i: I) -> &I::Output {
        at(self.0, i)
    }
}

impl<T, I: core::slice::SliceIndex<[T]>> core::ops::IndexMut<I> for SliceMut<'_, T> {
    #[inline(always)]
    fn index_mut(&mut self, i: I) -> &mut I::Output {
        at_mut(self.0, i)
    }
}

/// `v[i]` of a slice not held as `Slice`: out of range is the fault
/// `out_of_range` is.
#[inline(always)]
pub fn at<T, I: core::slice::SliceIndex<[T]>>(v: &[T], i: I) -> &I::Output {
    match v.get(i) {
        Some(v) => v,
        None => out_of_range(),
    }
}

/// `&mut v[i]`, as [`at`].
#[inline(always)]
pub fn at_mut<T, I: core::slice::SliceIndex<[T]>>(v: &mut [T], i: I) -> &mut I::Output {
    match v.get_mut(i) {
        Some(v) => v,
        None => out_of_range(),
    }
}

/// `dst[at..at + src.len()]` set to `src`, as `copy_from_slice` sets it:
/// out of range is the fault `out_of_range` is (one site for every copy,
/// not a slice's index and length locations at each).
#[inline(never)]
pub fn put(dst: &mut [u8], at: usize, src: &[u8]) {
    match dst.get_mut(at..).and_then(|d| d.get_mut(..src.len())) {
        Some(d) => d.copy_from_slice(src),
        None => out_of_range(),
    }
}

/// An index out of range: a fault, as a slice's is. The bounds check's
/// own panic, so the module traps as at any other index (Fluxor's handler:
/// the kernel's `PANIC` fault), located here rather than at the index. Not
/// `panic!` with a message: its `Arguments` hold an absolute pointer.
#[cold]
#[inline(never)]
pub fn out_of_range() -> ! {
    let none: [u8; 0] = [];
    let _ = none[core::hint::black_box(0)];
    // SAFETY: no index is in range of an empty array: the line above
    // panics, always.
    unsafe { core::hint::unreachable_unchecked() }
}

/// `n / d`, or none for a `d` of 0: in 32 bits where both fit, as most do.
/// A 64-bit division is a slow library call on a processor without one.
#[inline(never)]
pub fn quot(n: i64, d: i64) -> Option<i64> {
    match (i32::try_from(n), i32::try_from(d)) {
        (Ok(n), Ok(d)) if d > 0 => Some((n / d) as i64),
        _ => n.checked_div(d),
    }
}
