//! Words matched as text.
//!
//! rustc destructures a byte-string pattern matched against a `&[u8]` into
//! one inline compare per byte (about 10 B a byte on wasm, 12 on AArch64),
//! where a string pattern is compared by a call. A module matching words
//! matches `as_word(x)` against string patterns: the compiler's image lost
//! about 100 KB to the byte-at-a-time form.
//!
//! Mounted by each module that matches words this way (`prism_compile`
//! through `compile.rs`, `prism_svgdoc`), as `fixed.rs` is.

/// `b` as text, for a `match` on the words it may be. Every word matched is
/// ASCII, so bytes that are not are no word (`"\0"`).
#[inline(never)]
pub fn as_word(b: &[u8]) -> &str {
    // Checked here: a module links no `core::str::from_utf8`.
    if b.iter().any(|&c| c >= 0x80) {
        return "\0";
    }
    // SAFETY: `b` is ASCII, which is UTF-8.
    unsafe { core::str::from_utf8_unchecked(b) }
}
