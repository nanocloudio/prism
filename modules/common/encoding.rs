//! The WHATWG Encoding Standard's labels and single-byte indexes, shared
//! by the HTML compiler (`prism_compile/input.rs`) and the XML parser
//! (`xml.rs`), so both name encodings as browsers do (`latin1`,
//! `iso-8859-1` and `ascii` are windows-1252; `utf8` is UTF-8).
//!
//! Encodings are numbers, `E_*` (`encoding_data.rs`, generated from
//! the standard's `encodings.json` and index files), in the standard's order.

#[path = "encoding_data.rs"]
mod data;

pub use data::*;

/// The encoding `label` names (Encoding Standard §4.2, "get an encoding"):
/// leading and trailing ASCII white space removed, matched ASCII
/// case-insensitively against the standard's label table.
pub fn label(s: &[u8]) -> Option<u8> {
    let ws = |c: &u8| matches!(c, b'\t' | b'\n' | 0x0C | b'\r' | b' ');
    let a = s.iter().position(|c| !ws(c))?;
    let b = s.iter().rposition(|c| !ws(c))? + 1;
    let s = &s[a..b];
    // The labels are front-coded (`LABELS`): each is rebuilt in turn.
    let mut l = [0u8; LABEL_MAX];
    let mut i = 0;
    for &e in LABEL_ENC.iter() {
        let mut n = LABELS[i] as usize;
        loop {
            i += 1;
            l[n] = LABELS[i] & 0x7F;
            n += 1;
            if LABELS[i] >= 0x80 {
                break;
            }
        }
        i += 1;
        if l[..n]
            .iter()
            .copied()
            .eq(s.iter().map(|c| c.to_ascii_lowercase()))
        {
            return Some(e);
        }
    }
    None
}

/// An encoding's name, as the standard writes it.
pub fn name(e: u8) -> &'static [u8] {
    let e = e as usize;
    &ENC_NAME[ENC_NAME_AT[e] as usize..ENC_NAME_AT[e + 1] as usize]
}

/// Whether `e` is a legacy single-byte encoding.
pub fn single(e: u8) -> bool {
    (E_IBM866..=E_X_MAC_CYRILLIC).contains(&e)
}

/// Single-byte encoding `e`'s code point for byte `b`, `None` where its
/// index has none (an error, U+FFFD in a decode).
pub fn single_byte(e: u8, b: u8) -> Option<u32> {
    if b < 0x80 {
        return Some(b as u32);
    }
    // ISO-8859-8-I has ISO-8859-8's index, just before it.
    let t = (e - E_IBM866 - (e > E_ISO_8859_8) as u8) as usize;
    let k = (b - 0x80) as usize;
    let d = SINGLE_BLOCK[SINGLE_MAP[t][k >> 3] as usize][k & 7];
    (d != NONE).then_some((b as u16).wrapping_add(d) as u32)
}
