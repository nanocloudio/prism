//! Character references (HTML §13.2.5.72-80): the tokenizer's character
//! reference states, for text and attribute values. Named references are
//! read from the document's own table (`char_refs.rs`), which the document
//! front end resolved from the standard's (`entities.rs`) for the
//! document's text: the compiler links none of the standard's names.

use super::char_refs::Refs;

/// The character reference `m` starts with (`m[0]` is `&`), in an
/// attribute value when `attr`, names read from `refs`: the bytes it takes
/// and its code points (the second 0 if none), or `None` when it is text
/// as it stands.
pub fn reference(m: &[u8], attr: bool, refs: &Refs) -> Option<(usize, u32, u32)> {
    let at = |k: usize| m.get(k).copied().unwrap_or(0);
    if at(1) == b'#' {
        // Numeric (§13.2.5.75-80): digits, a `;` if there is one.
        let hex = at(2) | 0x20 == b'x';
        let mut k = 2 + hex as usize;
        let from = k;
        let mut v: u32 = 0;
        loop {
            let c = at(k);
            let d = match c {
                b'0'..=b'9' => c - b'0',
                b'a'..=b'f' | b'A'..=b'F' if hex => (c | 0x20) - b'a' + 10,
                _ => break,
            };
            v = v
                .saturating_mul(if hex { 16 } else { 10 })
                .saturating_add(d as u32);
            k += 1;
        }
        if k == from {
            return None;
        }
        k += (at(k) == b';') as usize;
        // The numeric character reference end state's replacements.
        const C1: [u16; 32] = [
            0x20AC, 0x81, 0x201A, 0x0192, 0x201E, 0x2026, 0x2020, 0x2021, 0x02C6, 0x2030, 0x0160,
            0x2039, 0x0152, 0x8D, 0x017D, 0x8F, 0x90, 0x2018, 0x2019, 0x201C, 0x201D, 0x2022,
            0x2013, 0x2014, 0x02DC, 0x2122, 0x0161, 0x203A, 0x0153, 0x9D, 0x017E, 0x0178,
        ];
        let cp = match v {
            0 | 0xD800..=0xDFFF | 0x110000.. => 0xFFFD,
            0x80..=0x9F => C1[v as usize - 0x80] as u32,
            _ => v,
        };
        return Some((k, cp, 0));
    }
    // Named (§13.2.5.73): the longest name the table holds. A name with
    // `;` takes the whole alphanumeric run; a legacy name may be a prefix
    // of it.
    let run = (*crate::document::fixed::at(m, 1..))
        .iter()
        .take_while(|c| c.is_ascii_alphanumeric())
        .count();
    if run == 0 {
        return None;
    }
    if at(1 + run) == b';' && run < 32 {
        if let Some((cp, second, _)) = refs.get(&m[1..1 + run]) {
            return Some((run + 2, cp, second));
        }
    }
    // Legacy names are 2 to 6 bytes.
    for k in (2..=run.min(6)).rev() {
        if let Some((cp, second, true)) = refs.get(crate::document::fixed::at(m, 1..1 + k)) {
            // In an attribute, one followed by `=` or an alphanumeric is
            // text.
            let after = at(1 + k);
            if attr && (after == b'=' || after.is_ascii_alphanumeric()) {
                return None;
            }
            return Some((k + 1, cp, second));
        }
    }
    None
}
