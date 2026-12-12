//! The standard's table of named character references (HTML §13.5,
//! `entity_data.rs`, generated from its
//! `entities.json`), and what a document's text takes of it
//! (`collect`): the document front end resolves each document's references
//! so (`prism_svgdoc`), and the compiler's tokenizer reads them from that
//! (`char_refs.rs`, `prism_compile/entity.rs`); the parser fixtures do
//! both.
//!
//! Mounted beside `char_refs` (`super::char_refs`).

#[path = "entity_data.rs"]
mod entity_data;
use super::char_refs::{Refs, NAME_MAX};
use entity_data::*;

/// Resolve every named reference `text` could hold into `refs` (cleared
/// first): after each `&`, its alphanumeric run, as a name with `;` where
/// one follows, and each of its first 2 to 6 bytes as a legacy name. The
/// tokenizer reads no other name: a reference it reads in a span of the
/// text is a run there or the start of one. False when `refs` cannot hold
/// them, which it always can.
pub fn collect(text: &[u8], refs: &mut Refs) -> bool {
    refs.clear();
    let mut ok = true;
    let mut i = 0;
    while i < text.len() {
        if text[i] != b'&' {
            i += 1;
            continue;
        }
        i += 1;
        let run = text[i..]
            .iter()
            .take_while(|c| c.is_ascii_alphanumeric())
            .count();
        // As a name with `;` (any length the tokenizer asks), and each
        // legacy length.
        let full = if run <= NAME_MAX && text.get(i + run).copied() == Some(b';') {
            run
        } else {
            0
        };
        for k in (2..=run.min(6)).chain((full > 0).then_some(full)) {
            if let Some((cp, second, legacy)) = named(&text[i..i + k]) {
                ok &= refs.insert(&text[i..i + k], cp, second, legacy);
            }
        }
        i += run;
    }
    ok
}

/// A bit reader over `ENT_DATA`, most significant bit first.
struct Bits(usize);

impl Bits {
    fn bit(&mut self) -> i32 {
        let b = (ENT_DATA.get(self.0 >> 3).copied().unwrap_or(0) >> (7 - (self.0 & 7))) & 1;
        self.0 += 1;
        b as i32
    }

    fn bits(&mut self, n: u32) -> u32 {
        (0..n).fold(0, |v, _| (v << 1) | self.bit() as u32)
    }

    /// A symbol of the canonical Huffman code `counts`, `syms` (puff).
    fn sym(&mut self, counts: &[u8], syms: &[u8]) -> u8 {
        let (mut code, mut first, mut index) = (0i32, 0i32, 0i32);
        for &c in counts {
            let c = c as i32;
            code |= self.bit();
            if code - c < first {
                return syms
                    .get((index + code - first) as usize)
                    .copied()
                    .unwrap_or(0);
            }
            index += c;
            first = (first + c) << 1;
            code <<= 1;
        }
        0
    }
}

/// One name of a block: read into `name` (its first `len` bytes kept,
/// `len` updated), with its header and its code points.
fn next(r: &mut Bits, name: &mut [u8; 32], len: &mut usize) -> (u8, u32, u32) {
    let head = r.sym(&ENT_HEAD_COUNTS, &ENT_HEAD);
    *len = (head & 31) as usize;
    loop {
        let c = r.sym(&ENT_CHAR_COUNTS, &ENT_CHAR);
        if c == 0 || *len >= 32 {
            break;
        }
        name[*len] = c;
        *len += 1;
    }
    let v = (r.sym(&ENT_HIGH_COUNTS, &ENT_HIGH) as u32) << 8 | r.bits(8);
    let cp = match v {
        0x2B00..=0x2CFF => v - 0x2B00 + 0x1D400,
        0x2D00.. => v - 0x2D00 + 0xFB00,
        _ => v,
    };
    let second = if head & 64 != 0 {
        ENT_SECOND[r.bits(3) as usize & 7] as u32
    } else {
        0
    };
    (head, cp, second)
}

/// The named reference `n` (without its `;`): its code points (the second
/// 0 if none) and whether it is a legacy name too (it matches without
/// `;`).
pub fn named(n: &[u8]) -> Option<(u32, u32, bool)> {
    let mut name = [0u8; 32];
    let mut len = 0;
    // The last block whose first name is at most `n`.
    let (mut lo, mut hi) = (0, ENT_BLOCK.len());
    while hi - lo > 1 {
        let mid = (lo + hi) / 2;
        next(&mut Bits(ENT_BLOCK[mid] as usize * 8), &mut name, &mut len);
        if name[..len] <= *n {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    let mut r = Bits(ENT_BLOCK[lo] as usize * 8);
    for _ in 0..ENT_BLOCK_LEN.min(ENT_NAMES - lo * ENT_BLOCK_LEN) {
        let (head, cp, second) = next(&mut r, &mut name, &mut len);
        if name[..len] == *n {
            return Some((cp, second, head & 32 != 0));
        }
        if name[..len] > *n {
            break;
        }
    }
    None
}
