//! The relay route: a browser graph's loader reaching any origin
//! through its own page's origin.
//!
//! A browser holds a page's `fetch()` to its same-origin policy, so a
//! loader in a browser graph cannot read a page whose server does not allow
//! the graph's origin (CORS). With `relay` set, the loader sends each
//! http(s) GET to the page's own origin instead, as
//! `GET <relay>/<scheme>/<authority><path-and-query>`, and the scenario's
//! host forwards it to `prism_relay`, which asks the origin through an
//! HTTP client and answers. Both directions are escaped, so the browser
//! acts on nothing the origin said and the origin hears nothing the
//! browser added:
//!
//! - the request's fields are `x-prism-<name>` (`accept`, `origin`); the
//!   relay sends the origin those, the prefix dropped, and none of the
//!   browser's own (its cookies, its `Accept-Encoding`, its `Origin`);
//! - the answer is the relay's `200`, `cache-control: no-store`, the
//!   origin's status as `x-prism-status` and each of its fields as
//!   `x-prism-<name>`; its body is the origin's, byte for byte. A `3xx` is
//!   not followed by the browser, a cookie not stored, a `401` not asked
//!   about, a `Content-Encoding` not undone: the loader acts on each as it
//!   does on any leg.
//!
//! An answer without `x-prism-status` is the relay's own, and carries
//! `x-prism-relay`: `403` when its grant does not reach the origin, else
//! the origin could not be asked. One without either is not the relay's:
//! nothing answers on the route (the host answers `502` when no relay
//! runs).
//!
//! Self-contained beside `resource.rs`, whose `Out` it writes through.

use super::resource::{trim, Out};

/// The prefix of an escaped field's key.
pub const ESC: &[u8] = b"x-prism-";
/// The escaped field carrying the origin's status.
pub const STATUS: &[u8] = b"x-prism-status";
/// The field marking an answer as the relay's own.
pub const OWN: &[u8] = b"x-prism-relay";

/// An origins list (comma-separated `scheme://host[:port]`, `*` for any,
/// or a URL, which grants its origin) as the grant compares it: each
/// entry trimmed, lower-cased, cut to its origin.
pub fn push_origins(v: &[u8], o: &mut Out) {
    for e in v.split(|&c| c == b',').map(trim) {
        let cut = e
            .windows(3)
            .position(|w| w == b"://")
            .and_then(|s| {
                e[s + 3..]
                    .iter()
                    .position(|&c| matches!(c, b'/' | b'?' | b'#'))
                    .map(|p| s + 3 + p)
            })
            .unwrap_or(e.len());
        let e = &e[..cut];
        let e = e.strip_suffix(b"/").unwrap_or(e);
        if e.is_empty() {
            continue;
        }
        if o.len > 0 {
            o.push(b',');
        }
        for &c in e {
            o.push(c.to_ascii_lowercase());
        }
    }
}

/// Whether `origin` is in `list` (as [`push_origins`] writes it), where
/// `*` is any origin.
pub fn granted(list: &[u8], origin: &[u8]) -> bool {
    list.split(|&c| c == b',').any(|o| o == origin || o == b"*")
}

/// Whether `key` is an escaped field's (and not the bare prefix).
fn escaped(key: &[u8]) -> bool {
    key.len() > 8 && key[..8] == *b"x-prism-"
}

fn is_status(key: &[u8]) -> bool {
    key.len() == 14 && key[..14] == *b"x-prism-status"
}

/// The origin's status an escaped answer's `meta` carries.
pub fn status(meta: &[u8]) -> Option<u16> {
    let mut b = meta;
    while let [kl, rest @ ..] = b {
        let kl = *kl as usize;
        let (key, rest) = rest.split_at_checked(kl)?;
        let [v0, v1, rest @ ..] = rest else {
            return None;
        };
        let vl = u16::from_le_bytes([*v0, *v1]) as usize;
        let (val, rest) = rest.split_at_checked(vl)?;
        if is_status(key) {
            if val.len() != 3 || !val.iter().all(u8::is_ascii_digit) {
                return None;
            }
            return Some(val.iter().fold(0u16, |n, &c| n * 10 + (c - b'0') as u16));
        }
        b = rest;
    }
    None
}

/// An escaped answer's meta made the origin's, in place: each
/// `x-prism-<name>` field but the status becomes `<name>`, every other
/// field is dropped. Answers the new length. (Each field written is no
/// longer than the one read, so the run never overtakes itself.)
pub fn unescape(meta: &mut [u8]) -> usize {
    let (mut r, mut w) = (0usize, 0usize);
    while r < meta.len() {
        let kl = meta[r] as usize;
        let at = r + 1 + kl;
        if at + 2 > meta.len() {
            break;
        }
        let vl = u16::from_le_bytes([meta[at], meta[at + 1]]) as usize;
        let end = at + 2 + vl;
        if end > meta.len() {
            break;
        }
        let key = &meta[r + 1..at];
        if escaped(key) && !is_status(key) {
            let nk = kl - ESC.len();
            meta[w] = nk as u8;
            // Forward, byte by byte: `w` never passes the byte read.
            let mut i = r + 1 + ESC.len();
            let mut j = w + 1;
            while i < end {
                meta[j] = meta[i];
                i += 1;
                j += 1;
            }
            w = j;
        }
        r = end;
    }
    w
}
