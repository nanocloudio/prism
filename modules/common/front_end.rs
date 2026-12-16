//! The run-time compiler's calls: what
//! a requester asks `prism_compile` serving a graph, and what it answers.
//!
//! A request is an `exchange` CALL with no binding (verb 0); `call.rs` is
//! the requester's side and Fluxor's `exchange::Collector` the compiler's.
//! The `target` names the operation; what it carries is the body.
//!
//! | `target` | body | |
//! |---|---|---|
//! | `document.open` | a path, or none | compile the file at the path (its links read beside it); with no body, the document the compiler holds (`input`, or the last one opened) |
//! | `document.style` | CSS | an author stylesheet after the document's own |
//! | `document.html` | HTML | the document's text in place of its file |
//!
//! A request may say what the session that will draw the image is, in the
//! field [`HOLDS`]: little-endian u32s, its capabilities (`caps::CAP_*`)
//! and then what it holds of each capacity (`caps::C_*`, every one, in
//! that order). The compiler then refuses, at its place in the source, a
//! document that needs more. The session checks the image all the same.
//! Without the field the document is held to the compiler's `session` and
//! `capacities` params alone.
//!
//! The answer's `outcome` says how it went, its `error` field (the
//! loader's key, `resource.rs`) which bound or failure it was, and its body
//! is the image or the diagnostics, `content-length` bytes:
//!
//! | `outcome` | `error` | body |
//! |---|---|---|
//! | `OK` | | the document image, `content-type` [`IMAGE_TYPE`] ([`PATHS_TYPE`] for `emit: paths`) |
//! | `FAILED` | `invalid` | the document's errors, `file:line:col: error: ...` lines ([`TEXT_TYPE`]) |
//! | `NOT_FOUND` | `not_found` | the file that cannot be read |
//! | `FAILED` | `invalid` | a [`HOLDS`] field of another length |
//! | `TOO_LARGE` | `too_large` | the document's text is larger than the compiler holds, or the request is |
//! | `TOO_LARGE` | `budget` | the compile ran out of its step budget |
//! | `REFUSED` | `unsupported` | none: a target the compiler does not serve |
//! | `BUSY` | | none: another call is being answered; ask again |
//!
//! Every answer but `OK` is `RAISED`: the compiler's own account.
//!
//! There is no digest. `exchange` frames the answer: every record names
//! its exchange, the body ends with the record without `MORE`, and its
//! length is declared, so a body joined late, cut short or mixed with
//! another is seen (`call.rs`: `Broken`). Channels do not alter bytes, and
//! a relay that crosses hosts brings its transport's own check. What the
//! session swaps in is checked as any image is (`document.rs`: magic,
//! version, sizes, what it needs), the same check a file read from flash gets.
//!
//! Self-contained: names no other module.

/// The operations, as `target` names them.
pub const OPEN: &[u8] = b"document.open";
pub const STYLE: &[u8] = b"document.style";
pub const HTML: &[u8] = b"document.html";

/// The request field that says what the session is: `HOLDS_BYTES` of it.
pub const HOLDS: &[u8] = b"holds";
/// A u32 for the capabilities and one for each capacity.
pub const HOLDS_BYTES: usize = 4 * (1 + 21);

/// A document image (`document.rs`). Prism's format, so a Prism-scoped
/// type; its version is in its header, which the reader checks.
pub const IMAGE_TYPE: &[u8] = b"application/vnd.nanocloud.prism.document-image";
/// A document's path pack (`emit: paths`).
pub const PATHS_TYPE: &[u8] = b"application/vnd.nanocloud.prism.path-pack";
/// Diagnostics.
pub const TEXT_TYPE: &[u8] = b"text/plain; charset=utf-8";

/// The `error` names.
pub mod error {
    pub const INVALID: &[u8] = b"invalid";
    pub const NOT_FOUND: &[u8] = b"not_found";
    pub const TOO_LARGE: &[u8] = b"too_large";
    pub const BUDGET: &[u8] = b"budget";
    pub const UNSUPPORTED: &[u8] = b"unsupported";
}
