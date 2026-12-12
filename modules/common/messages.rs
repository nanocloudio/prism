//! The compiler's diagnostic messages by number.
//!
//! A refusal's text is written in the compiler's source as it is read,
//! `msg!(b"...")`; the macro (`prism_compile`'s root) leaves in the image
//! a [`token`] of [`TOKEN`] bytes in its place: [`MARK`], then the text's
//! [`hash`]. The texts are the document front end's: `prism_svgdoc` and
//! the bound front ends hold the catalog (`messages_data.rs`, generated
//! from the compiler's sources)
//! and send it once, before their first verdict (`front_page::MSGS`); the
//! compiler writes a token's text where it writes a message
//! (`compile.rs` `dm`), so its diagnostics are the same bytes as before.
//! A module that mounts the compiler's sources without a front end (the
//! parsing fixtures) defines `msg!` as the text itself.
//!
//! A catalog is `n` (u32 LE), the `n` hashes ascending (u32 LE each), the
//! end of each text (u32 LE each, from the start of the texts), then the
//! texts.
//!
//! Self-contained: names no other module.

/// A token's first byte: no message begins with it (they are ASCII).
pub const MARK: u8 = 0xFF;
/// A token's length: [`MARK`], then the hash (u32 LE).
pub const TOKEN: usize = 5;
/// The longest catalog a compiler takes.
pub const CATALOG_MAX: usize = 100 * 1024;

/// FNV-1a (32 bits) of message `s`.
pub const fn hash(s: &[u8]) -> u32 {
    let mut h: u32 = 0x811c_9dc5;
    let mut i = 0;
    while i < s.len() {
        h ^= s[i] as u32;
        h = h.wrapping_mul(0x0100_0193);
        i += 1;
    }
    h
}

/// Message `s`'s token.
pub const fn token(s: &[u8]) -> [u8; TOKEN] {
    let h = hash(s);
    [
        MARK,
        h as u8,
        (h >> 8) as u8,
        (h >> 16) as u8,
        (h >> 24) as u8,
    ]
}

/// The hash `m` stands for, when it is a token.
pub fn code(m: &[u8]) -> Option<u32> {
    match m {
        &[MARK, a, b, c, d] => Some(u32::from_le_bytes([a, b, c, d])),
        _ => None,
    }
}

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    let w = b.get(at..at + 4)?;
    Some(u32::from_le_bytes([w[0], w[1], w[2], w[3]]))
}

/// The catalog a compiler was sent (empty until then).
pub struct Catalog {
    pub buf: [u8; CATALOG_MAX],
    pub len: usize,
}

impl Catalog {
    /// Text `h`, if the catalog holds it.
    pub fn text(&self, h: u32) -> Option<&[u8]> {
        let b = &self.buf[..self.len];
        let n = u32_at(b, 0)? as usize;
        let ends = 4 + 4 * n;
        let texts = ends + 4 * n;
        // Binary search over the hashes.
        let (mut lo, mut hi) = (0usize, n);
        while lo < hi {
            let mid = lo + ((hi - lo) >> 1);
            let v = u32_at(b, 4 + 4 * mid)?;
            if v == h {
                let a = match mid {
                    0 => 0,
                    _ => u32_at(b, ends + 4 * (mid - 1))? as usize,
                };
                let e = u32_at(b, ends + 4 * mid)? as usize;
                return b.get(texts + a..texts + e);
            }
            if v < h {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        None
    }
}

/// A front end's sending of its catalog before its first verdict: the
/// header of a `front_page::MSGS` verdict, then `messages_data`'s `INDEX`
/// and `TEXTS` (`parts`, in order), from `sent`, through `write` (what it
/// took; 0 or less when the channel is full). True once all of it is away.
pub fn send(sent: &mut usize, parts: [&[u8]; 3], mut write: impl FnMut(&[u8]) -> isize) -> bool {
    loop {
        let mut at = *sent;
        let Some(part) = parts.iter().find_map(|p| match at.checked_sub(p.len()) {
            Some(rest) => {
                at = rest;
                None
            }
            None => Some(&p[at..]),
        }) else {
            return true;
        };
        let w = write(part);
        if w <= 0 {
            return false;
        }
        *sent += w as usize;
    }
}
