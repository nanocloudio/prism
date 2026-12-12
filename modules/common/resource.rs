//! Resource requests: what the session asks
//! the loader for, and what the loader answers.
//!
//! A request is an `exchange` CALL in Fluxor's neutral records
//! (`abi::contracts::exchange`, no binding: verb 0). Nothing here is HTTP's:
//! the URL is the `target`, and the rest travels in `meta` fields. This file
//! is the vocabulary on top of those records, and the pure work the loader
//! does with it (resolving a URL, a `data:` URL's bytes, MIME sniffing), so
//! a requester can mount it to speak to a loader, and a loader written for
//! another host (a user agent's) can speak the same.
//!
//! It is self-contained: it names no other module and no ABI type.
//!
//! # Request (`ExchangeRequest`, HEAD)
//!
//! | Field | |
//! |---|---|
//! | `id` | the requester's: [`request_id`] packs the element's handle and a serial, which the loader echoes |
//! | `op`, `verb` | `CALL`, 0 |
//! | `target` | the URL as written: absolute, or relative to `base` |
//! | `resp_credit` | response-body bytes the requester takes now; `CREDIT` records raise it |
//! | meta `base` | the document's base URL, absolute; needed for a relative `target` |
//! | meta `destination` | what the bytes are for ([`dest`]): it chooses the sniffing context |
//!
//! A request carries no body. A requester gives an exchange up with `ABORT`.
//!
//! # Response (`ExchangeResponse`, HEAD then BODY under `MORE`)
//!
//! | Field | |
//! |---|---|
//! | `outcome` | `OK`, or the error's class ([`error`]); `RAISED` on every error |
//! | meta `url` | the URL resolved, absolute (the base of what the resource names in turn); absent for a `data:` URL, which is its own |
//! | meta `content-type` | the computed MIME type (WHATWG MIME Sniffing) |
//! | meta `supplied-type` | the type the scheme supplied: a `file:` URL's extension, a `data:` URL's own; absent when none |
//! | meta `sniffed` | `yes` when the computed type came from the bytes, else `no` |
//! | meta `content-length` | the body's length in bytes, decimal |
//! | meta `error` | on an error, its name ([`error`]) |
//! | meta `capability` | on `denied`, the interface that was not granted ([`capability`]) |
//!
//! The body follows the HEAD's inline bytes in BODY records, never past the
//! requester's credit; the record without `MORE` ends it. Progress is the
//! bytes received against `content-length`.
//!
//! | `error` | `outcome` | |
//! |---|---|---|
//! | `denied` | `DENIED` | the grant does not reach it; `capability` names what is missing |
//! | `not_found` | `NOT_FOUND` | nothing is there |
//! | `malformed` | `REFUSED` | the URL, or the request, is not one |
//! | `too_large` | `TOO_LARGE` | past what the loader holds or serves |
//! | `unsupported` | `REFUSED` | a scheme the loader does not fetch |
//!
//! A loader holding as many requests as it can answers `BUSY`, with no
//! `error`: the request may be issued again.

// Indexing through one cold fault (`fixed.rs`), mounted here as
// `images.rs` mounts it, so this file stays self-contained.
#[allow(
    clippy::duplicate_mod,
    reason = "fixed.rs is generic types only; resource.rs mounts its own copy so the loader mounts this file alone"
)]
#[path = "fixed.rs"]
pub mod fixed;

// ── Vocabulary ────────────────────────────────────────────────────────────

/// Meta keys, in either direction.
pub mod meta {
    pub const BASE: &[u8] = b"base";
    pub const DESTINATION: &[u8] = b"destination";
    pub const URL: &[u8] = b"url";
    pub const CONTENT_TYPE: &[u8] = b"content-type";
    pub const SUPPLIED_TYPE: &[u8] = b"supplied-type";
    pub const SNIFFED: &[u8] = b"sniffed";
    pub const CONTENT_LENGTH: &[u8] = b"content-length";
    pub const ERROR: &[u8] = b"error";
    pub const CAPABILITY: &[u8] = b"capability";
    /// An http(s) answer's status, decimal.
    pub const STATUS: &[u8] = b"status";
    /// Fetch's request mode, when it is `cors` (a font's always is).
    pub const MODE: &[u8] = b"mode";
    /// Fetch's credentials mode, when it is `include`
    /// (`crossorigin="use-credentials"`).
    pub const CREDENTIALS: &[u8] = b"credentials";
    /// An answer's response tainting, when it is `cors` (Fetch: a CORS
    /// request answered from another origin than its document's).
    pub const TAINTING: &[u8] = b"tainting";
}

/// The `error` names.
pub mod error {
    pub const DENIED: &[u8] = b"denied";
    pub const NOT_FOUND: &[u8] = b"not_found";
    pub const MALFORMED: &[u8] = b"malformed";
    pub const TOO_LARGE: &[u8] = b"too_large";
    pub const UNSUPPORTED: &[u8] = b"unsupported";
    /// Fetch's network error: an origin not reached, a redirect that
    /// cannot be followed, a load blocked (mixed content, `nosniff`).
    pub const NETWORK: &[u8] = b"network";
    /// Nothing answers on the relay route a loader asks through.
    pub const RELAY: &[u8] = b"relay";
}

/// Capability interfaces, named as Phasor names them.
pub mod capability {
    /// Reading files under the loader's `roots`.
    pub const FILESYSTEM: &[u8] = b"wasi:filesystem/types";
    /// http(s) to the loader's `origins`.
    pub const HTTP: &[u8] = b"wasi:http/outgoing-handler";
}

/// Request destinations (Fetch's), as `destination` carries them.
pub mod dest {
    pub const NONE: u8 = 0;
    pub const DOCUMENT: u8 = 1;
    pub const IMAGE: u8 = 2;
    pub const AUDIO: u8 = 3;
    pub const VIDEO: u8 = 4;
    pub const FONT: u8 = 5;
    pub const STYLE: u8 = 6;
    pub const SCRIPT: u8 = 7;
    pub const OBJECT: u8 = 8;

    /// The names, by value from 1, a line each: one byte string, not a
    /// table of pointers (a module is loaded with no relocation).
    const NAMES: &[u8] = b"document\nimage\naudio\nvideo\nfont\nstyle\nscript\nobject";

    /// The destination a `destination` value names; [`NONE`] for any other.
    pub fn parse(v: &[u8]) -> u8 {
        if v.is_empty() {
            return NONE;
        }
        match NAMES.split(|&b| b == b'\n').position(|n| n == v) {
            Some(i) => i as u8 + 1,
            None => NONE,
        }
    }

    pub fn name(d: u8) -> &'static [u8] {
        match (d as usize).checked_sub(1) {
            Some(i) => super::nth_line(NAMES, i),
            None => b"",
        }
    }
}

/// The `i`th line of `list`, empty past the last.
pub fn nth_line(list: &'static [u8], i: usize) -> &'static [u8] {
    list.split(|&b| b == b'\n').nth(i).unwrap_or(b"")
}

/// An exchange id for element `handle`'s `serial`th request: the handle in
/// bytes 0..4 and the serial in 4..8, little-endian, the rest zero.
pub fn request_id(handle: u32, serial: u32) -> [u8; 14] {
    let mut id = [0u8; 14];
    id[0..4].copy_from_slice(&handle.to_le_bytes());
    id[4..8].copy_from_slice(&serial.to_le_bytes());
    id
}

/// The element handle a [`request_id`] carries.
pub fn id_handle(id: &[u8; 14]) -> u32 {
    u32::from_le_bytes([id[0], id[1], id[2], id[3]])
}

// ── Bytes ─────────────────────────────────────────────────────────────────

/// A bounded writer over a caller's buffer. Past its end it stops and
/// remembers that it overflowed.
pub struct Out<'a> {
    pub buf: &'a mut [u8],
    pub len: usize,
    pub over: bool,
}

impl<'a> Out<'a> {
    pub fn new(buf: &'a mut [u8]) -> Self {
        Out {
            buf,
            len: 0,
            over: false,
        }
    }

    pub fn push(&mut self, b: u8) {
        if self.len < self.buf.len() {
            self.buf[self.len] = b;
            self.len += 1;
        } else {
            self.over = true;
        }
    }

    pub fn put(&mut self, s: &[u8]) {
        for &b in s {
            self.push(b);
        }
    }

    pub fn bytes(&self) -> &[u8] {
        fixed::at(self.buf, ..self.len)
    }
}

fn lower(b: u8) -> u8 {
    b.to_ascii_lowercase()
}

/// ASCII case-insensitive equality.
pub fn eq_ci(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| lower(*x) == lower(*y))
}

fn starts_ci(a: &[u8], p: &[u8]) -> bool {
    a.len() >= p.len() && eq_ci(&a[..p.len()], p)
}

fn ends_ci(a: &[u8], p: &[u8]) -> bool {
    a.len() >= p.len() && eq_ci(&a[a.len() - p.len()..], p)
}

/// HTTP whitespace (and ASCII whitespace) at either end removed.
pub fn trim(s: &[u8]) -> &[u8] {
    let ws = |b: &u8| matches!(*b, b' ' | b'\t' | b'\n' | b'\r' | 0x0C);
    let start = s.iter().position(|b| !ws(b)).unwrap_or(s.len());
    let end = s.iter().rposition(|b| !ws(b)).map_or(start, |e| e + 1);
    fixed::at(s, start..end)
}

fn hex(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// The byte a percent-decoder reads at `at` in `s`, and where the next
/// starts: `%XX` is one byte, any other byte (a `%` not followed by two
/// hex digits included) itself.
fn pct_at(s: &[u8], at: usize) -> (u8, usize) {
    if s[at] == b'%' && at + 2 < s.len() {
        if let (Some(h), Some(l)) = (hex(*fixed::at(s, at + 1)), hex(*fixed::at(s, at + 2))) {
            return ((h << 4) | l, at + 3);
        }
    }
    (s[at], at + 1)
}

/// Percent-decode `s` into `out`.
pub fn pct_decode(s: &[u8], out: &mut Out) {
    let mut at = 0;
    while at < s.len() {
        let (b, next) = pct_at(s, at);
        out.push(b);
        at = next;
    }
}

/// Write `n` in decimal.
pub fn put_dec(out: &mut Out, n: u64) {
    let mut d = [0u8; 20];
    let mut i = d.len();
    let mut v = n;
    loop {
        i -= 1;
        d[i] = b'0' + (v % 10) as u8;
        v /= 10;
        if v == 0 {
            break;
        }
    }
    out.put(&d[i..]);
}

// ── URLs ──────────────────────────────────────────────────────────────────

/// The schemes the loader tells apart.
pub mod scheme {
    pub const OTHER: u8 = 0;
    pub const FILE: u8 = 1;
    pub const DATA: u8 = 2;
    pub const HTTP: u8 = 3;
    pub const HTTPS: u8 = 4;
    pub const ASSET: u8 = 5;
}

/// A URL's parts (RFC 3986 §3), its fragment dropped: Fetch never sends one.
#[derive(Clone, Copy)]
pub struct Parts<'a> {
    pub scheme: Option<&'a [u8]>,
    pub authority: Option<&'a [u8]>,
    pub path: &'a [u8],
    pub query: Option<&'a [u8]>,
}

/// The scheme of `u`, when it starts with one: a letter, then letters,
/// digits, `+`, `-` or `.`, then `:`.
fn scheme_len(u: &[u8]) -> Option<usize> {
    if !u.first()?.is_ascii_alphabetic() {
        return None;
    }
    for (i, &b) in u.iter().enumerate() {
        match b {
            b':' => return Some(i),
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'+' | b'-' | b'.' => {}
            _ => return None,
        }
    }
    None
}

/// Split `u` into its parts.
pub fn split(u: &[u8]) -> Parts<'_> {
    let u = &u[..u.iter().position(|&b| b == b'#').unwrap_or(u.len())];
    let (scheme, rest) = match scheme_len(u) {
        Some(n) => (Some(fixed::at(u, ..n)), fixed::at(u, n + 1..)),
        None => (None, u),
    };
    let (authority, rest) = if rest.starts_with(b"//") {
        let r = &rest[2..];
        let end = r
            .iter()
            .position(|&b| b == b'/' || b == b'?')
            .unwrap_or(r.len());
        (Some(&r[..end]), &r[end..])
    } else {
        (None, rest)
    };
    let (path, query) = match rest.iter().position(|&b| b == b'?') {
        Some(q) => (&rest[..q], Some(&rest[q + 1..])),
        None => (rest, None),
    };
    Parts {
        scheme,
        authority,
        path,
        query,
    }
}

/// Which of [`scheme`] a scheme name is.
pub fn scheme_kind(s: &[u8]) -> u8 {
    if eq_ci(s, b"file") {
        scheme::FILE
    } else if eq_ci(s, b"data") {
        scheme::DATA
    } else if eq_ci(s, b"http") {
        scheme::HTTP
    } else if eq_ci(s, b"https") {
        scheme::HTTPS
    } else if eq_ci(s, b"asset") {
        scheme::ASSET
    } else {
        scheme::OTHER
    }
}

/// Whether a path segment is `.`, its `%2e` spelling included (as the URL
/// Standard reads it).
fn is_dot(s: &[u8]) -> bool {
    s == b"." || eq_ci(s, b"%2e")
}

/// Whether a path segment is `..`, in any of its `%2e` spellings.
fn is_dotdot(s: &[u8]) -> bool {
    s == b".." || eq_ci(s, b".%2e") || eq_ci(s, b"%2e.") || eq_ci(s, b"%2e%2e")
}

/// Append the segments of `path` to `out` from `start`, removing dot
/// segments (RFC 3986 §5.2.4): `.` is dropped, `..` drops the segment
/// before it and never climbs above `start`.
fn push_segments(out: &mut Out, start: usize, path: &[u8]) {
    push_segments_rel(out, start, path.strip_prefix(b"/").unwrap_or(path));
}

/// Why a URL could not be resolved.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum UrlError {
    /// Not a URL, or relative with no base to resolve it against.
    Malformed,
    /// Longer than the buffer the caller gave.
    TooLong,
}

/// Resolve `reference` against `base` (RFC 3986 §5.2) into `out`: the
/// absolute URL, its dot segments removed and its fragment dropped. A
/// `data:` or other opaque URL is copied as it is (less its fragment). A
/// relative reference needs a hierarchical `base` (one with an authority
/// or an absolute path).
pub fn resolve(base: &[u8], reference: &[u8], out: &mut Out) -> Result<(), UrlError> {
    let reference = trim(reference);
    let r = split(reference);
    if let Some(s) = r.scheme {
        if r.authority.is_none() && !r.path.starts_with(b"/") {
            // Opaque (`data:`, `mailto:`) or `asset:<name>`: as it is.
            let end = reference
                .iter()
                .position(|&b| b == b'#')
                .unwrap_or(reference.len());
            out.put(&reference[..end]);
            return if out.over {
                Err(UrlError::TooLong)
            } else {
                Ok(())
            };
        }
        write_url(
            out,
            s,
            r.authority,
            |o| {
                let start = o.len;
                push_segments(o, start, r.path);
            },
            r.query,
        );
        return if out.over {
            Err(UrlError::TooLong)
        } else {
            Ok(())
        };
    }
    let b = split(trim(base));
    let Some(bs) = b.scheme else {
        return Err(UrlError::Malformed);
    };
    if b.authority.is_none() && !b.path.starts_with(b"/") {
        return Err(UrlError::Malformed);
    }
    if r.authority.is_some() {
        write_url(
            out,
            bs,
            r.authority,
            |o| {
                let start = o.len;
                push_segments(o, start, r.path);
            },
            r.query,
        );
    } else if r.path.is_empty() {
        let q = if r.query.is_some() { r.query } else { b.query };
        write_url(out, bs, b.authority, |o| o.put(b.path), q);
    } else if r.path.starts_with(b"/") {
        write_url(
            out,
            bs,
            b.authority,
            |o| {
                let start = o.len;
                push_segments(o, start, r.path);
            },
            r.query,
        );
    } else {
        // Merge: the base's path up to its last `/`, then the reference's.
        let dir = match b.path.iter().rposition(|&c| c == b'/') {
            Some(p) => &b.path[..p + 1],
            None => b"/".as_slice(),
        };
        write_url(
            out,
            bs,
            b.authority,
            |o| {
                let start = o.len;
                // The base's directory segments, less its trailing empty one.
                if dir.len() > 1 {
                    push_segments(o, start, &dir[..dir.len() - 1]);
                }
                push_segments_rel(o, start, r.path);
            },
            r.query,
        );
    }
    if out.over {
        Err(UrlError::TooLong)
    } else {
        Ok(())
    }
}

/// The segments of a relative path, continuing those already out, dot
/// segments removed as [`push_segments`] says.
fn push_segments_rel(out: &mut Out, start: usize, path: &[u8]) {
    let n = path.split(|&b| b == b'/').count();
    for (i, seg) in path.split(|&b| b == b'/').enumerate() {
        let last = i + 1 == n;
        if is_dot(seg) || is_dotdot(seg) {
            if is_dotdot(seg) {
                let cut = fixed::at(out.buf, start..out.len)
                    .iter()
                    .rposition(|&b| b == b'/')
                    .map_or(start, |p| start + p);
                out.len = cut;
            }
            if last {
                out.push(b'/');
            }
            continue;
        }
        out.push(b'/');
        out.put(seg);
    }
}

fn write_url(
    out: &mut Out,
    scheme: &[u8],
    authority: Option<&[u8]>,
    path: impl FnOnce(&mut Out),
    query: Option<&[u8]>,
) {
    for &c in scheme {
        out.push(lower(c));
    }
    out.push(b':');
    if let Some(a) = authority {
        out.put(b"//");
        out.put(a);
    }
    let start = out.len;
    path(out);
    if out.len == start && authority.is_some() {
        out.push(b'/');
    }
    if let Some(q) = query {
        out.push(b'?');
        out.put(q);
    }
}

/// The origin of an http(s) URL as `scheme://host[:port]`, lower-cased, its
/// default port dropped, into `out`.
pub fn origin(url: &[u8], out: &mut Out) -> bool {
    let p = split(url);
    let (Some(s), Some(a)) = (p.scheme, p.authority) else {
        return false;
    };
    let k = scheme_kind(s);
    if k != scheme::HTTP && k != scheme::HTTPS {
        return false;
    }
    // Userinfo is not part of the origin.
    let a = match a.iter().rposition(|&b| b == b'@') {
        Some(at) => &a[at + 1..],
        None => a,
    };
    let default: &[u8] = if k == scheme::HTTP { b":80" } else { b":443" };
    let a = if ends_ci(a, default) {
        &a[..a.len() - default.len()]
    } else {
        a
    };
    for &c in s {
        out.push(lower(c));
    }
    out.put(b"://");
    for &c in a {
        out.push(lower(c));
    }
    !out.over && !a.is_empty()
}

// ── The URL Standard's parts of http(s) (WHATWG URL §4.4) ────────────────

/// Whether `s` names a special scheme (the URL Standard's: `ftp`, `file`,
/// `http`, `https`, `ws`, `wss`), whose URLs read `\` as `/`.
pub fn is_special(s: &[u8]) -> bool {
    b"http\nhttps\nfile\nws\nwss\nftp"
        .split(|&b| b == b'\n')
        .any(|n| eq_ci(s, n))
}

/// The URL parser's work on its input before RFC 3986's resolution can
/// take it, in place in `buf[..len]`; the new length. Leading and trailing
/// C0 controls and spaces go, and every tab, LF and CR. In a URL whose
/// scheme is special (or, with none, whose base's is: `special_base`),
/// every `\` before the query is `/`, and the slashes after a scheme other
/// than `file` are made two (the parser ignores however many there are),
/// or, with fewer than two and the base's scheme the same (`base_scheme`),
/// the scheme goes: `http:x` and `http:/x` against an `http:` base are
/// relative. With no scheme and a special base other than `file:`, more
/// than two leading slashes are two.
pub fn url_preprocess(buf: &mut [u8], len: usize, base_scheme: &[u8]) -> usize {
    let s = &buf[..len];
    let start = s.iter().position(|&b| b > 0x20).unwrap_or(len);
    let end = s.iter().rposition(|&b| b > 0x20).map_or(start, |e| e + 1);
    let mut n = 0;
    for i in start..end {
        let b = buf[i];
        if !matches!(b, b'\t' | b'\n' | b'\r') {
            buf[n] = b;
            n += 1;
        }
    }
    let scheme = scheme_len(&buf[..n]);
    let special = match scheme {
        Some(k) => is_special(&buf[..k]),
        None => is_special(base_scheme),
    };
    if !special {
        return n;
    }
    for b in buf[..n]
        .iter_mut()
        .take_while(|b| **b != b'?' && **b != b'#')
    {
        if *b == b'\\' {
            *b = b'/';
        }
    }
    let Some(k) = scheme else {
        // Against a special base other than `file:`, the slashes after
        // `//` are ignored (the special authority ignore slashes state):
        // `///x` is `//x`.
        let slashes = buf[..n].iter().take_while(|&&b| b == b'/').count();
        if slashes <= 2 || eq_ci(base_scheme, b"file") {
            return n;
        }
        let cut = slashes - 2;
        for i in cut..n {
            buf[i - cut] = buf[i];
        }
        return n - cut;
    };
    if eq_ci(&buf[..k], b"file") {
        return n;
    }
    let slashes = buf[k + 1..n].iter().take_while(|&&b| b == b'/').count();
    if slashes < 2 && eq_ci(&buf[..k], base_scheme) {
        // No `copy_within`: its bounds panic is a table of pointers.
        for i in k + 1..n {
            buf[i - k - 1] = buf[i];
        }
        return n - k - 1;
    }
    if slashes == 2 || n - slashes + 2 > buf.len() {
        return n;
    }
    let from = k + 1 + slashes;
    let to = k + 3;
    if to > from {
        for i in (from..n).rev() {
            buf[i + to - from] = buf[i];
        }
    } else {
        for i in from..n {
            buf[i + to - from] = buf[i];
        }
    }
    buf[k + 1] = b'/';
    buf[k + 2] = b'/';
    n - slashes + 2
}

/// Why an http(s) URL cannot be fetched as the reference browser would fetch it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum HttpUrlError {
    /// Not an http(s) URL with a host the parser takes.
    Malformed,
    /// One Prism does not serialise as the URL Standard does: a host that
    /// is not ASCII (IDNA), percent-encoded, an IP address in any form but
    /// a dotted quad, or a path holding `^`; or one carrying credentials,
    /// which are the user agent's (O-CLI-9).
    Unsupported,
}

/// An http(s) URL's host and port, parsed and serialised as the URL
/// Standard does where Prism can: `origin` gets `scheme://host[:port]`
/// (the scheme's default port dropped), `dial` gets `host:port` with the
/// port always written, and the port is returned.
pub fn http_authority(url: &[u8], origin: &mut Out, dial: &mut Out) -> Result<u16, HttpUrlError> {
    let p = split(url);
    let (Some(s), Some(a)) = (p.scheme, p.authority) else {
        return Err(HttpUrlError::Malformed);
    };
    let https = match scheme_kind(s) {
        scheme::HTTP => false,
        scheme::HTTPS => true,
        _ => return Err(HttpUrlError::Malformed),
    };
    if fluxor_rt::has_byte(a, b'@') {
        return Err(HttpUrlError::Unsupported);
    }
    let (host, port) = match a.iter().rposition(|&b| b == b':') {
        Some(c) => (&a[..c], Some(&a[c + 1..])),
        None => (a, None),
    };
    if host.is_empty() {
        return Err(HttpUrlError::Malformed);
    }
    if host.iter().any(|&b| b >= 0x80 || b == b'%' || b == b'[') {
        return Err(HttpUrlError::Unsupported);
    }
    let forbidden = |b: u8| b <= 0x20 || b == 0x7F || fluxor_rt::has_byte(b"#/:<>?@[\\]^|", b);
    if host.iter().any(|&b| forbidden(b)) {
        return Err(HttpUrlError::Malformed);
    }
    // The IPv4 parser takes a host whose last label is a number (decimal,
    // octal or hex): only a dotted quad of plain decimals serialises as
    // itself.
    let labels = host.strip_suffix(b".").unwrap_or(host);
    let last = &labels[labels.iter().rposition(|&b| b == b'.').map_or(0, |i| i + 1)..];
    let numeric = !last.is_empty()
        && (last.iter().all(|b| b.is_ascii_digit())
            || (last.len() > 1
                && eq_ci(&last[..2], b"0x")
                && last[2..].iter().all(|b| b.is_ascii_hexdigit())));
    if numeric {
        let mut parts = 0;
        let plain = labels.split(|&b| b == b'.').all(|l| {
            parts += 1;
            !l.is_empty()
                && l.len() <= 3
                && l.iter().all(|b| b.is_ascii_digit())
                && (l.len() == 1 || l[0] != b'0')
                && l.iter().fold(0u32, |v, &d| v * 10 + (d - b'0') as u32) <= 255
        });
        if !plain || parts != 4 || labels.len() != host.len() {
            return Err(HttpUrlError::Unsupported);
        }
    }
    let default = if https { 443 } else { 80 };
    let port = match port {
        Some(d) if !d.is_empty() => {
            if !d.iter().all(|b| b.is_ascii_digit()) {
                return Err(HttpUrlError::Malformed);
            }
            let mut v = 0u32;
            for &c in d {
                v = v * 10 + (c - b'0') as u32;
                if v > 65535 {
                    return Err(HttpUrlError::Malformed);
                }
            }
            v as u16
        }
        _ => default,
    };
    if fluxor_rt::has_byte(p.path, b'^') {
        return Err(HttpUrlError::Unsupported);
    }
    origin.put(if https { b"https://" } else { b"http://" });
    for &c in host {
        origin.push(lower(c));
        dial.push(lower(c));
    }
    let mut d = [0u8; 5];
    let mut o = Out::new(&mut d);
    put_dec(&mut o, port as u64);
    let n = o.len;
    if port != default {
        origin.push(b':');
        origin.put(&d[..n]);
    }
    dial.push(b':');
    dial.put(&d[..n]);
    if origin.over || dial.over {
        return Err(HttpUrlError::Malformed);
    }
    Ok(port)
}

/// An http(s) URL's request target, `/path[?query]`, percent-encoded as
/// the URL Standard serialises it: the path with its path set (C0
/// controls, space, `"`, `#`, `<`, `>`, `` ` ``, `{`, `}` and every byte
/// past ASCII), the query with the special-query set (C0 controls, space,
/// `"`, `#`, `'`, `<`, `>` and past ASCII). A query's bytes past ASCII are
/// taken as UTF-8, a UTF-8 document's encoding.
pub fn http_target(url: &[u8], out: &mut Out) {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let p = split(url);
    let enc = |out: &mut Out, s: &[u8], set: &[u8]| {
        for &b in s {
            if b <= 0x20 || b >= 0x7F || fluxor_rt::has_byte(set, b) {
                out.push(b'%');
                out.push(HEX[(b >> 4) as usize]);
                out.push(HEX[(b & 15) as usize]);
            } else {
                out.push(b);
            }
        }
    };
    if p.path.is_empty() {
        out.push(b'/');
    }
    enc(out, p.path, b"\"#<>`{}");
    if let Some(q) = p.query {
        out.push(b'?');
        enc(out, q, b"\"#'<>");
    }
}

/// Why a `file:` URL names no path.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PathError {
    /// A host other than none or `localhost`: another machine's file.
    Remote,
    /// The path decodes to something that is not one: a NUL, or a `.` or
    /// `..` segment the URL hid in an encoded `/`.
    Escapes,
    TooLong,
}

/// The filesystem path a `file:` URL names, percent-decoded into `out`.
pub fn file_path(url: &[u8], out: &mut Out) -> Result<(), PathError> {
    let p = split(url);
    if let Some(a) = p.authority {
        if !a.is_empty() && !eq_ci(a, b"localhost") {
            return Err(PathError::Remote);
        }
    }
    pct_decode(p.path, out);
    if out.over {
        return Err(PathError::TooLong);
    }
    let path = out.bytes();
    if !path.starts_with(b"/") || fluxor_rt::has_byte(path, 0) {
        return Err(PathError::Escapes);
    }
    if path[1..]
        .split(|&b| b == b'/')
        .any(|s| s == b"." || s == b"..")
    {
        return Err(PathError::Escapes);
    }
    Ok(())
}

/// Whether `path` is `root` or below it. `root` is absolute, without a
/// trailing `/` unless it is `/`.
pub fn under(path: &[u8], root: &[u8]) -> bool {
    if root == b"/" {
        return path.starts_with(b"/");
    }
    path.starts_with(root) && (path.len() == root.len() || *fixed::at(path, root.len()) == b'/')
}

/// `path` with its dot segments removed, lexically, into `out` (absolute
/// in, absolute out).
pub fn normalize(path: &[u8], out: &mut Out) {
    let start = out.len;
    push_segments(out, start, path);
    if out.len == start {
        out.push(b'/');
    }
}

/// The type a file's extension names, as user agents map them for `file:`
/// URLs; `None` when the extension is not one they know.
pub fn type_for_path(path: &[u8]) -> Option<&'static [u8]> {
    let name = &path[path.iter().rposition(|&b| b == b'/').map_or(0, |p| p + 1)..];
    let dot = name.iter().rposition(|&b| b == b'.')?;
    let ext = &name[dot + 1..];
    // `extension=type`, a line each: one byte string (see `dest::NAMES`).
    const TABLE: &[u8] = b"html=text/html\nhtm=text/html\nxhtml=application/xhtml+xml\n\
        xht=application/xhtml+xml\nxml=text/xml\nsvg=image/svg+xml\n\
        css=text/css\njs=text/javascript\nmjs=text/javascript\n\
        json=application/json\ntxt=text/plain\ntext=text/plain\n\
        md=text/markdown\npng=image/png\napng=image/apng\njpg=image/jpeg\n\
        jpeg=image/jpeg\ngif=image/gif\nwebp=image/webp\navif=image/avif\n\
        bmp=image/bmp\nico=image/x-icon\nwav=audio/wav\nmp3=audio/mpeg\n\
        ogg=audio/ogg\noga=audio/ogg\nopus=audio/ogg\nflac=audio/flac\n\
        aac=audio/aac\nm4a=audio/mp4\nmp4=video/mp4\nm4v=video/mp4\n\
        webm=video/webm\nogv=video/ogg\nttf=font/ttf\notf=font/otf\n\
        woff=font/woff\nwoff2=font/woff2\npdf=application/pdf\n\
        zip=application/zip\ngz=application/gzip\nwasm=application/wasm";
    TABLE.split(|&b| b == b'\n').find_map(|line| {
        let eq = line.iter().position(|&b| b == b'=')?;
        eq_ci(&line[..eq], ext).then(|| &line[eq + 1..])
    })
}

// ── data: URLs (Fetch §4.1, "data: URL processor") ───────────────────────

/// A `data:` URL, checked whole: where its parts are in the URL.
#[derive(Clone, Copy, Default)]
pub struct DataUrl {
    /// The MIME type as the URL gives it (`mime_at..mime_end`), empty when
    /// it gives none (`text/plain;charset=US-ASCII` then).
    pub mime_at: usize,
    pub mime_end: usize,
    /// The encoded body (`body_at..body_end`).
    pub body_at: usize,
    pub body_end: usize,
    pub base64: bool,
    /// Its length decoded.
    pub len: usize,
}

/// The type a `data:` URL supplies when it names none, or one that is not
/// a MIME type.
pub const DATA_DEFAULT_TYPE: &[u8] = b"text/plain;charset=US-ASCII";

// ── MIME types (WHATWG MIME Sniffing §4.4, §4.5) ─────────────────────────

/// An HTTP token code point.
fn is_token(b: u8) -> bool {
    b.is_ascii_alphanumeric() || fluxor_rt::has_byte(b"!#$%&'*+-.^_`|~", b)
}

/// An HTTP quoted-string token code point (a byte read as Latin-1).
fn is_qtoken(b: u8) -> bool {
    b == b'\t' || (0x20..=0x7E).contains(&b) || b >= 0x80
}

fn http_ws(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | b'\r')
}

fn all_token(s: &[u8]) -> bool {
    !s.is_empty() && s.iter().all(|&b| is_token(b))
}

/// A parameter as "parse a MIME type" (§4.4 step 11) reads it: where its
/// name and value are in the input, and whether the value is a quoted
/// string still to be unescaped ([`unquote`]).
#[derive(Clone, Copy)]
struct Param {
    name: (usize, usize),
    value: (usize, usize),
    quoted: bool,
}

/// One turn of §4.4 step 11 from `*pos` (at a `;`): `None` past the end,
/// `Some(None)` for a parameter dropped (no `=`, an empty value, a name or
/// value with code points it may not have), else the parameter.
fn next_param(s: &[u8], pos: &mut usize) -> Option<Option<Param>> {
    if *pos >= s.len() {
        return None;
    }
    let mut p = *pos + 1;
    while p < s.len() && http_ws(s[p]) {
        p += 1;
    }
    let n0 = p;
    while p < s.len() && s[p] != b';' && s[p] != b'=' {
        p += 1;
    }
    let name = (n0, p);
    if p < s.len() && s[p] == b';' {
        *pos = p;
        return Some(None);
    }
    p += 1;
    if p >= s.len() {
        *pos = s.len();
        return Some(None);
    }
    let (value, quoted) = if s[p] == b'"' {
        // Collect an HTTP quoted string, extract-value: a `\\` escapes the
        // next code point, and one at the end is itself.
        let v0 = p + 1;
        p = v0;
        while p < s.len() && s[p] != b'"' {
            p += if s[p] == b'\\' { 2 } else { 1 };
        }
        let v1 = p.min(s.len());
        while p < s.len() && s[p] != b';' {
            p += 1;
        }
        ((v0, v1), true)
    } else {
        let v0 = p;
        while p < s.len() && s[p] != b';' {
            p += 1;
        }
        let mut v1 = p;
        while v1 > v0 && http_ws(s[v1 - 1]) {
            v1 -= 1;
        }
        if v1 == v0 {
            *pos = p;
            return Some(None);
        }
        ((v0, v1), false)
    };
    *pos = p;
    let param = Param {
        name,
        value,
        quoted,
    };
    let ok = all_token(&s[name.0..name.1]) && {
        let mut ok = true;
        unquote(s, &param, |b| ok &= is_qtoken(b));
        ok
    };
    Some(if ok { Some(param) } else { None })
}

/// The parameter's value, a code point at a time, unescaped.
fn unquote(s: &[u8], p: &Param, mut f: impl FnMut(u8)) {
    let v = &s[p.value.0..p.value.1];
    let mut i = 0;
    while i < v.len() {
        if p.quoted && v[i] == b'\\' && i + 1 < v.len() {
            i += 1;
        }
        f(v[i]);
        i += 1;
    }
}

/// Parse `s` as a MIME type (§4.4) and write it serialised (§4.5) with
/// type, subtype and parameter names in lowercase and values quoted where
/// they are not tokens; `false`, writing nothing, when it is not one.
/// `s` may start at `;` ([`DataUrl::supplied`]'s `text/plain` prefix is
/// `essence`); with `essence` empty the type and subtype come from `s`.
pub fn mime_serialize(essence: &[u8], s: &[u8], out: &mut Out) -> bool {
    let s = {
        let start = if essence.is_empty() {
            s.iter().position(|&b| !http_ws(b)).unwrap_or(s.len())
        } else {
            0
        };
        let end = s
            .iter()
            .rposition(|&b| !http_ws(b))
            .map_or(start, |e| e + 1);
        &s[start..end.max(start)]
    };
    let mut pos = 0;
    if essence.is_empty() {
        let Some(slash) = s.iter().position(|&b| b == b'/') else {
            return false;
        };
        let sub_end = s.iter().position(|&b| b == b';').unwrap_or(s.len());
        if sub_end < slash {
            return false;
        }
        let mut sub = sub_end;
        while sub > slash + 1 && http_ws(s[sub - 1]) {
            sub -= 1;
        }
        if !all_token(&s[..slash]) || !all_token(&s[slash + 1..sub]) {
            return false;
        }
        for &b in &s[..sub] {
            out.push(lower(b));
        }
        pos = sub_end;
    } else {
        out.put(essence);
    }
    let params = pos;
    loop {
        let at = pos;
        let Some(p) = next_param(s, &mut pos) else {
            break;
        };
        let Some(p) = p else { continue };
        let name = &s[p.name.0..p.name.1];
        // A name given before wins.
        let mut q = params;
        let mut dup = false;
        while q < at {
            if let Some(Some(e)) = next_param(s, &mut q) {
                dup |= eq_ci(&s[e.name.0..e.name.1], name);
            }
        }
        if dup {
            continue;
        }
        out.push(b';');
        for &b in name {
            out.push(lower(b));
        }
        out.push(b'=');
        let mut token = true;
        let mut n = 0;
        unquote(s, &p, |b| {
            token &= is_token(b);
            n += 1;
        });
        if token && n > 0 {
            unquote(s, &p, |b| out.push(b));
        } else {
            out.push(b'"');
            unquote(s, &p, |b| {
                if b == b'"' || b == b'\\' {
                    out.push(b'\\');
                }
                out.push(b);
            });
            out.push(b'"');
        }
    }
    true
}

impl DataUrl {
    /// Check a `data:` URL (fragment already dropped) and find its parts.
    /// `None` when it is not one: no `,`, or a base64 body that does not
    /// decode.
    pub fn parse(url: &[u8]) -> Option<DataUrl> {
        if !starts_ci(url, b"data:") {
            return None;
        }
        let at = 5;
        let comma = at + url[at..].iter().position(|&b| b == b',')?;
        // Leading whitespace is stripped from the type, as the URL parser
        // would strip it from the input.
        let mut m0 = at;
        while m0 < comma && matches!(url[m0], b' ' | b'\t' | b'\n' | b'\r' | 0x0C) {
            m0 += 1;
        }
        let mut m1 = comma;
        while m1 > m0 && matches!(url[m1 - 1], b' ' | b'\t' | b'\n' | b'\r' | 0x0C) {
            m1 -= 1;
        }
        let mut d = DataUrl {
            mime_at: m0,
            mime_end: m1,
            body_at: comma + 1,
            body_end: url.len(),
            base64: false,
            len: 0,
        };
        // `;base64` at the type's end, spaces allowed before `base64`
        // (Fetch's step 11): the 6 code points go, then trailing spaces,
        // then the `;`.
        let m = &url[m0..m1];
        if ends_ci(m, b"base64") {
            let mut e = m.len() - 6;
            while e > 0 && m[e - 1] == b' ' {
                e -= 1;
            }
            if e > 0 && m[e - 1] == b';' {
                d.base64 = true;
                d.mime_end = m0 + e - 1;
            }
        }
        d.len = if d.base64 {
            base64_len(&url[d.body_at..d.body_end])?
        } else {
            let mut n = 0;
            let mut i = d.body_at;
            while i < d.body_end {
                i = pct_at(&url[..d.body_end], i).1;
                n += 1;
            }
            n
        };
        Some(d)
    }

    /// The type the URL supplies, parsed and serialised as a MIME type
    /// (one that starts with `;` is `text/plain` with those parameters, as
    /// the processor prepends), else [`DATA_DEFAULT_TYPE`].
    pub fn supplied(&self, url: &[u8], out: &mut Out) {
        let m = &url[self.mime_at..self.mime_end];
        let start = out.len;
        let essence: &[u8] = if m.starts_with(b";") {
            b"text/plain"
        } else {
            b""
        };
        if !mime_serialize(essence, m, out) {
            out.len = start;
            out.put(DATA_DEFAULT_TYPE);
        }
    }

    /// A reader of the body, from its start.
    pub fn reader(&self) -> DataReader {
        DataReader {
            at: self.body_at,
            end: self.body_end,
            base64: self.base64,
            acc: 0,
            bits: 0,
        }
    }
}

fn b64(c: u8) -> Option<u8> {
    match c {
        b'A'..=b'Z' => Some(c - b'A'),
        b'a'..=b'z' => Some(c - b'a' + 26),
        b'0'..=b'9' => Some(c - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}

fn ascii_ws(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | b'\r' | 0x0C)
}

/// The decoded length of a percent-encoded base64 body (Infra's
/// forgiving-base64 decode), or `None` when it does not decode.
fn base64_len(body: &[u8]) -> Option<usize> {
    let mut n = 0usize;
    let mut pad = 0usize;
    let mut i = 0;
    while i < body.len() {
        let (c, next) = pct_at(body, i);
        i = next;
        if ascii_ws(c) {
            continue;
        }
        if c == b'=' {
            pad += 1;
            continue;
        }
        if pad > 0 || b64(c).is_none() {
            return None;
        }
        n += 1;
    }
    if pad > 0 && (!(n + pad).is_multiple_of(4) || pad > 2) {
        return None;
    }
    if n % 4 == 1 {
        return None;
    }
    Some(n / 4 * 3 + [0, 0, 1, 2][n % 4])
}

/// Reads a `data:` URL's body decoded, a piece at a time.
#[derive(Clone, Copy, Default)]
pub struct DataReader {
    at: usize,
    end: usize,
    base64: bool,
    acc: u32,
    bits: u8,
}

impl DataReader {
    /// Decode into `out` as much as fits; the bytes written, 0 at the end.
    /// `url` is the URL [`DataUrl::parse`] checked.
    pub fn read(&mut self, url: &[u8], out: &mut [u8]) -> usize {
        let body = &url[..self.end];
        let mut n = 0;
        while n < out.len() && self.at < self.end {
            let (c, next) = pct_at(body, self.at);
            self.at = next;
            if !self.base64 {
                out[n] = c;
                n += 1;
                continue;
            }
            let Some(v) = b64(c) else {
                continue;
            };
            self.acc = (self.acc << 6) | v as u32;
            self.bits += 6;
            if self.bits >= 8 {
                self.bits -= 8;
                out[n] = (self.acc >> self.bits) as u8;
                self.acc &= (1 << self.bits) - 1;
                n += 1;
            }
        }
        n
    }
}

// ── MIME sniffing (WHATWG MIME Sniffing) ─────────────────────────────────

/// The flags HTTP sets on a resource before its type is computed (§5.1).
pub mod sniff {
    /// `X-Content-Type-Options: nosniff`.
    pub const NO_SNIFF: u8 = 1;
    /// A `Content-Type` exactly `text/plain`, or with `; charset=` one of
    /// `ISO-8859-1`, `iso-8859-1` or `UTF-8`: the Apache server's default,
    /// which may be wrong.
    pub const APACHE_BUG: u8 = 2;
}

/// Bytes of a resource's header that sniffing reads (§5.2).
pub const SNIFF_LEN: usize = 1445;

/// The essence of a MIME type: what precedes its parameters, trimmed.
fn essence(t: &[u8]) -> &[u8] {
    trim(&t[..t.iter().position(|&b| b == b';').unwrap_or(t.len())])
}

fn is_unknown(t: &[u8]) -> bool {
    let e = essence(t);
    e.is_empty() || eq_ci(e, b"unknown/unknown") || eq_ci(e, b"application/unknown") || e == b"*/*"
}

/// A JavaScript MIME type essence (MIME Sniffing §4.6).
pub fn is_javascript(e: &[u8]) -> bool {
    const NAMES: &[u8] = b"application/ecmascript\napplication/javascript\n\
        application/x-ecmascript\napplication/x-javascript\ntext/ecmascript\n\
        text/javascript\ntext/javascript1.0\ntext/javascript1.1\ntext/javascript1.2\n\
        text/javascript1.3\ntext/javascript1.4\ntext/javascript1.5\ntext/jscript\n\
        text/livescript\ntext/x-ecmascript\ntext/x-javascript";
    NAMES.split(|&b| b == b'\n').any(|n| eq_ci(n, e))
}

/// An XML MIME type: `text/xml`, `application/xml`, or a `+xml` subtype.
pub fn is_xml(t: &[u8]) -> bool {
    let e = essence(t);
    eq_ci(e, b"text/xml")
        || eq_ci(e, b"application/xml")
        || (fluxor_rt::has_byte(e, b'/') && ends_ci(e, b"+xml"))
}

fn is_html(t: &[u8]) -> bool {
    eq_ci(essence(t), b"text/html")
}

fn is_image(t: &[u8]) -> bool {
    starts_ci(essence(t), b"image/")
}

fn is_audio_video(t: &[u8]) -> bool {
    let e = essence(t);
    starts_ci(e, b"audio/") || starts_ci(e, b"video/") || eq_ci(e, b"application/ogg")
}

/// Match `pattern` under `mask` at the start of `input` (§4.1, "pattern
/// matching algorithm"), leading bytes in `ignored` skipped first.
fn matches(input: &[u8], pattern: &[u8], mask: &[u8], ignored: &[u8]) -> bool {
    let mut s = 0;
    while s < input.len() && fluxor_rt::has_byte(ignored, input[s]) {
        s += 1;
    }
    if input.len() - s < pattern.len() {
        return false;
    }
    pattern
        .iter()
        .zip(mask)
        .enumerate()
        .all(|(p, (&pat, &m))| input[s + p] & m == pat)
}

const FF: &[u8] = &[0xFF; 40];
const WS: &[u8] = b"\t\n\x0C\r ";

fn exact(input: &[u8], pattern: &[u8]) -> bool {
    matches(input, pattern, &FF[..pattern.len()], &[])
}

/// §6.1: the image type signature `h` matches.
pub fn sniff_image(h: &[u8]) -> Option<&'static [u8]> {
    if exact(h, b"\x00\x00\x01\x00") || exact(h, b"\x00\x00\x02\x00") {
        return Some(b"image/x-icon");
    }
    if exact(h, b"BM") {
        return Some(b"image/bmp");
    }
    if exact(h, b"GIF87a") || exact(h, b"GIF89a") {
        return Some(b"image/gif");
    }
    if matches(
        h,
        b"RIFF\x00\x00\x00\x00WEBPVP",
        b"\xFF\xFF\xFF\xFF\x00\x00\x00\x00\xFF\xFF\xFF\xFF\xFF\xFF",
        &[],
    ) {
        return Some(b"image/webp");
    }
    if exact(h, b"\x89PNG\r\n\x1A\n") {
        return Some(b"image/png");
    }
    if exact(h, b"\xFF\xD8\xFF") {
        return Some(b"image/jpeg");
    }
    None
}

/// §6.2: the audio or video type signature `h` matches.
pub fn sniff_audio_video(h: &[u8]) -> Option<&'static [u8]> {
    let riff = b"\xFF\xFF\xFF\xFF\x00\x00\x00\x00\xFF\xFF\xFF\xFF";
    if matches(h, b"FORM\x00\x00\x00\x00AIFF", riff, &[]) {
        return Some(b"audio/aiff");
    }
    if exact(h, b"ID3") {
        return Some(b"audio/mpeg");
    }
    if exact(h, b"OggS\x00") {
        return Some(b"application/ogg");
    }
    if exact(h, b"MThd\x00\x00\x00\x06") {
        return Some(b"audio/midi");
    }
    if matches(h, b"RIFF\x00\x00\x00\x00AVI ", riff, &[]) {
        return Some(b"video/avi");
    }
    if matches(h, b"RIFF\x00\x00\x00\x00WAVE", riff, &[]) {
        return Some(b"audio/wave");
    }
    if mp4(h) {
        return Some(b"video/mp4");
    }
    if webm(h) {
        return Some(b"video/webm");
    }
    if mp3(h) {
        return Some(b"audio/mpeg");
    }
    None
}

/// §6.2.1: the signature for MP4.
fn mp4(h: &[u8]) -> bool {
    if h.len() < 12 {
        return false;
    }
    let size = u32::from_be_bytes([h[0], h[1], h[2], h[3]]) as usize;
    if h.len() < size || !size.is_multiple_of(4) || &h[4..8] != b"ftyp" {
        return false;
    }
    if &h[8..11] == b"mp4" {
        return true;
    }
    let mut at = 16;
    while at + 3 <= size {
        if &h[at..at + 3] == b"mp4" {
            return true;
        }
        at += 4;
    }
    false
}

/// §6.2.2: the signature for WebM.
fn webm(h: &[u8]) -> bool {
    let len = h.len();
    if len < 4 || h[..4] != [0x1A, 0x45, 0xDF, 0xA3] {
        return false;
    }
    let mut iter = 4;
    while iter < len && iter < 38 {
        if iter + 1 < len && h[iter] == 0x42 && h[iter + 1] == 0x82 {
            iter += 2;
            if iter >= len {
                return false;
            }
            iter += vint_size(&h[iter..]);
            if iter + 4 >= len {
                return false;
            }
            // A padded sequence: leading zero bytes skipped.
            let mut s = iter;
            while s < len && h[s] == 0 {
                s += 1;
            }
            if h.len() >= s + 4 && &h[s..s + 4] == b"webm" {
                return true;
            }
        }
        iter += 1;
    }
    false
}

/// The size of the EBML variable-length integer at the start of `h`.
fn vint_size(h: &[u8]) -> usize {
    let mut mask = 0x80u8;
    let mut size = 1;
    while size < 8 && size < h.len() {
        if h[0] & mask != 0 {
            break;
        }
        mask >>= 1;
        size += 1;
    }
    size
}

/// §6.2.3: the signature for MP3 without ID3: two frame headers a frame
/// apart.
fn mp3(h: &[u8]) -> bool {
    let Some(size) = mp3_frame(h, 0) else {
        return false;
    };
    if size < 4 {
        return false;
    }
    mp3_frame(h, size).is_some()
}

/// The frame size of the MP3 frame header at `s`, when there is one.
fn mp3_frame(h: &[u8], s: usize) -> Option<usize> {
    if h.len() < s + 4 || h[s] != 0xFF || h[s + 1] & 0xE0 != 0xE0 {
        return None;
    }
    let layer = (h[s + 1] & 0x06) >> 1;
    if layer == 0 {
        return None;
    }
    let bitrate_index = ((h[s + 2] & 0xF0) >> 4) as usize;
    if bitrate_index == 15 {
        return None;
    }
    let rate_index = ((h[s + 2] & 0x0C) >> 2) as usize;
    if rate_index == 3 {
        return None;
    }
    let final_layer = 4 - layer;
    if (final_layer & 0x06) >> 1 == 3 {
        return None;
    }
    const MP3: [u32; 15] = [
        0, 32000, 40000, 48000, 56000, 64000, 80000, 96000, 112000, 128000, 160000, 192000, 224000,
        256000, 320000,
    ];
    const MP25: [u32; 15] = [
        0, 8000, 16000, 24000, 32000, 40000, 48000, 56000, 64000, 80000, 96000, 112000, 128000,
        144000, 160000,
    ];
    const FREQ: [u32; 3] = [44100, 48000, 32000];
    let version = (h[s + 1] & 0x18) >> 3;
    let bitrate = if version & 0x01 != 0 {
        MP25[bitrate_index]
    } else {
        MP3[bitrate_index]
    };
    let freq = FREQ[rate_index];
    let pad = ((h[s + 2] & 0x02) >> 1) as u32;
    let scale = if version == 1 { 72 } else { 144 };
    let mut size = (bitrate * scale).checked_div(freq)?;
    if pad != 0 {
        size += 1;
    }
    Some(size as usize)
}

/// §6.3: the font type signature `h` matches.
pub fn sniff_font(h: &[u8]) -> Option<&'static [u8]> {
    if h.len() >= 36 && h[34] == b'L' && h[35] == b'P' {
        return Some(b"application/vnd.ms-fontobject");
    }
    if exact(h, b"\x00\x01\x00\x00") {
        return Some(b"font/ttf");
    }
    if exact(h, b"OTTO") {
        return Some(b"font/otf");
    }
    if exact(h, b"ttcf") {
        return Some(b"font/collection");
    }
    if exact(h, b"wOFF") {
        return Some(b"font/woff");
    }
    if exact(h, b"wOF2") {
        return Some(b"font/woff2");
    }
    None
}

/// A scriptable tag's pattern (§7.1's first table): `<` then the name,
/// case-insensitively, then a tag-terminating byte (space or `>`).
fn html_tag(h: &[u8], name: &[u8]) -> bool {
    let mut s = 0;
    while s < h.len() && fluxor_rt::has_byte(WS, h[s]) {
        s += 1;
    }
    let h = &h[s..];
    if h.len() < name.len() + 1 || !starts_ci(h, name) {
        return false;
    }
    matches!(h[name.len()], b' ' | b'>')
}

/// §7.1: the rules for identifying an unknown MIME type.
fn sniff_unknown(h: &[u8], scriptable: bool) -> &'static [u8] {
    if scriptable {
        // A tag a line (see `dest::NAMES`).
        const TAGS: &[u8] = b"<!DOCTYPE HTML\n<HTML\n<HEAD\n<SCRIPT\n<IFRAME\n<H1\n<DIV\n<FONT\n\
            <TABLE\n<A\n<STYLE\n<TITLE\n<B\n<BODY\n<BR\n<P";
        if TAGS.split(|&b| b == b'\n').any(|t| html_tag(h, t)) || matches(h, b"<!--", &FF[..4], WS)
        {
            return b"text/html";
        }
        if matches(h, b"<?xml", &FF[..5], WS) {
            return b"text/xml";
        }
        if exact(h, b"%PDF-") {
            return b"application/pdf";
        }
    }
    if exact(h, b"%!PS-Adobe-") {
        return b"application/postscript";
    }
    if exact(h, b"\xFE\xFF") || exact(h, b"\xFF\xFE") || exact(h, b"\xEF\xBB\xBF") {
        return b"text/plain";
    }
    if let Some(t) = sniff_image(h) {
        return t;
    }
    if let Some(t) = sniff_audio_video(h) {
        return t;
    }
    if exact(h, b"\x1F\x8B\x08") {
        return b"application/x-gzip";
    }
    if exact(h, b"PK\x03\x04") {
        return b"application/zip";
    }
    if exact(h, b"Rar \x1A\x07\x00") {
        return b"application/x-rar-compressed";
    }
    let binary = |b: &u8| matches!(*b, 0x00..=0x08 | 0x0B | 0x0E..=0x1A | 0x1C..=0x1F);
    if h.iter().any(binary) {
        b"application/octet-stream"
    } else {
        b"text/plain"
    }
}

/// The computed MIME type of a resource (§7, and §8's contexts for a
/// destination that has one), from the type its scheme supplied (empty for
/// none) and its header's first [`SNIFF_LEN`] bytes. The flag is whether
/// the bytes decided it.
///
/// `flags` are HTTP's ([`sniff`]): no `X-Content-Type-Options` reaches a
/// `file:` or `data:` resource, so the no-sniff flag is never set for one,
/// and nor is the check-for-Apache-bug flag. An SVG is never sniffed from
/// its bytes: the standard keeps any XML type supplied, and an SVG with
/// none is `text/xml`.
pub fn computed_type<'a>(
    supplied: &'a [u8],
    h: &[u8],
    destination: u8,
    flags: u8,
) -> (&'a [u8], bool) {
    let h = &h[..h.len().min(SNIFF_LEN)];
    match destination {
        dest::IMAGE => {
            if is_xml(supplied) {
                return (supplied, false);
            }
            return match sniff_image(h) {
                Some(t) => (t, true),
                None if is_unknown(supplied) => (sniff_unknown(h, false), true),
                None => (supplied, false),
            };
        }
        dest::AUDIO | dest::VIDEO => {
            if is_xml(supplied) {
                return (supplied, false);
            }
            return match sniff_audio_video(h) {
                Some(t) => (t, true),
                None if is_unknown(supplied) => (sniff_unknown(h, false), true),
                None => (supplied, false),
            };
        }
        dest::FONT => {
            if is_xml(supplied) {
                return (supplied, false);
            }
            return match sniff_font(h) {
                Some(t) => (t, true),
                None if is_unknown(supplied) => (sniff_unknown(h, false), true),
                None => (supplied, false),
            };
        }
        dest::STYLE | dest::SCRIPT if !is_unknown(supplied) => return (supplied, false),
        _ => {}
    }
    let scriptable = matches!(destination, dest::NONE | dest::DOCUMENT | dest::OBJECT);
    if is_unknown(supplied) {
        return (
            sniff_unknown(h, scriptable && flags & sniff::NO_SNIFF == 0),
            true,
        );
    }
    if flags & sniff::NO_SNIFF != 0 {
        return (supplied, false);
    }
    if flags & sniff::APACHE_BUG != 0 {
        // §7.2: text unless a BOM-less header holds a binary data byte.
        let bom = exact(h, b"\xFE\xFF") || exact(h, b"\xFF\xFE") || exact(h, b"\xEF\xBB\xBF");
        let binary = |b: &u8| matches!(*b, 0x00..=0x08 | 0x0B | 0x0E..=0x1A | 0x1C..=0x1F);
        if bom || !h.iter().any(binary) {
            return (b"text/plain", true);
        }
        return (sniff_unknown(h, false), true);
    }
    if is_xml(supplied) || is_html(supplied) {
        // An HTML resource could be a feed (§7.3); Prism has no feed
        // handler, so it stays HTML.
        return (supplied, false);
    }
    if is_image(supplied) {
        if let Some(t) = sniff_image(h) {
            return (t, true);
        }
    }
    if is_audio_video(supplied) {
        if let Some(t) = sniff_audio_video(h) {
            return (t, true);
        }
    }
    (supplied, false)
}
