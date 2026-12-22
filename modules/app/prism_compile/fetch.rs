//! The compiler's reads: a file through the FS contract
//! (`step_read.rs`), or a URL with an http(s) scheme through the loader
//! (`prism_loader`) as an `exchange` client: a CALL with no binding
//! (verb 0) whose `target` is the URL and whose meta carries the
//! document's URL as `base` and what the bytes are for as `destination`
//! (`style`, `image`, `font`; `resource.rs`'s vocabulary). The answer's
//! body is given to the reader's consumer as a file's is, across steps.
//!
//! The loader is the policy gate: what the graph grants (`origins`) and a
//! run narrows (`allow`), the reference browser's redirects, mixed content, sniffing and
//! CORS (fonts, a stylesheet's SVG files, `crossorigin`) are its. Unwired (`fetch_out`, out[4]; `fetch_in`,
//! in[2]), such a URL cannot be read, and the compiler says how to wire
//! it.
//!
//! One read at a time, as `StepRead`: the same `read` call, made again
//! each step with the same URL, until it is whole.
//!
//! Self-contained beside `abi` (`fluxor_abi`) and `step_read`.

use super::abi::contracts::exchange as ex;
use super::abi::SyscallTable;
use crate::step_read::{Got, StepRead};

/// The longest document URL sent as `base`.
const BASE_MAX: usize = 720;
/// Answer bytes the loader may send before a `CREDIT`.
const WINDOW: u32 = 16 * 1024;
/// The longest `content-type` kept.
const TYPE_MAX: usize = 64;
/// How long a read the loader refused as busy waits before it asks again,
/// ms.
const BUSY_MS: u32 = 10;

/// How the last read over the loader ended (`Net::why`).
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Why {
    /// A file, or a URL read whole.
    None,
    /// The loader is not wired.
    Unwired,
    /// The loader's answer: its outcome (`ex::outcome`).
    Outcome(u8),
    /// The exchange broke (an abort, a body short of its length).
    Broken,
    /// Nothing answers on the relay route the loader asks through.
    Relay,
}

/// What `Reader::next` came to.
enum Next {
    /// Body bytes in `rec`: where, and how many.
    Piece(usize, usize),
    End(Got),
}

/// The reads of one compile: files and URLs.
pub struct Reader {
    pub fs: StepRead,
    /// `fetch_out` and `fetch_in` (negative: not wired).
    pub req: i32,
    pub resp: i32,
    /// What the next URL is for (`resource::dest`).
    pub dest: u8,
    /// Its Fetch mode: 0 not `cors` (a font is, whatever this says), 1
    /// `cors`, 2 `cors` with credentials `include` (the loader's to judge).
    pub cors: u8,
    /// The last URL was answered from another origin than its document's
    /// under CORS (the answer's `tainting`).
    pub cross: bool,
    /// The document's URL (`file:`), each request's `base`.
    base: [u8; BASE_MAX],
    base_len: usize,
    /// The `base` of the next request, when its document is not the
    /// compiled one but a document fetched over http(s) (a nested
    /// document's URL): empty for the compiled one.
    doc: [u8; BASE_MAX],
    doc_len: usize,
    /// The URL in hand's hash (0: none), whether its CALL went, and its
    /// answer's HEAD came.
    key: u64,
    asked: bool,
    head: bool,
    /// The piece last given was the body's last.
    last: bool,
    serial: u32,
    id: ex::ExchangeId,
    /// Body bytes given to the consumer, and taken since the last grant.
    len: usize,
    owed: u32,
    /// The last URL read: its answer's `content-type`, and how it ended.
    ctype: [u8; TYPE_MAX],
    ctype_len: usize,
    pub why: Why,
    rec: [u8; ex::RECORD_MAX],
    /// The last URL's answer's `url`, the URL its redirects ended at, kept
    /// where the mounting module asks for it (`URL_KEEP` bytes beside it;
    /// the document front end's, for a document read by URL).
    url: [u8; super::URL_KEEP],
    url_len: usize,
}

/// Whether `path` is a URL the loader fetches: `http:` or `https:`.
pub fn is_net(path: &[u8]) -> bool {
    let starts = |p: &[u8]| path.len() > p.len() && path[..p.len()].eq_ignore_ascii_case(p);
    starts(b"http:") || starts(b"https:")
}

fn hash(path: &[u8]) -> u64 {
    path.iter().fold(0xcbf2_9ce4_8422_2325, |h, &c| {
        (h ^ c as u64).wrapping_mul(0x0100_0000_01b3)
    }) | 1
}

impl Reader {
    /// The document at absolute path `doc` is the requests' `base`, as a
    /// `file:` URL (its path percent-encoded); a document named by an
    /// http(s) URL, that URL; a relative path gives none.
    pub fn set_base(&mut self, doc: &[u8]) {
        const HEX: &[u8; 16] = b"0123456789ABCDEF";
        self.base_len = 0;
        if is_net(doc) && doc.len() <= BASE_MAX {
            crate::document::fixed::put(&mut self.base, 0, doc);
            self.base_len = doc.len();
            return;
        }
        if doc.first().copied() != Some(b'/') {
            return;
        }
        let mut n = 7;
        crate::document::fixed::put(&mut self.base, 0, b"file://");
        for &c in doc {
            if n + 3 > BASE_MAX {
                self.base_len = 0;
                return;
            }
            if c.is_ascii_alphanumeric() || fluxor_rt::has_byte(b"/-._~!$&'()*+,;=:@", c) {
                (*crate::document::fixed::at_mut(&mut self.base[..], n)) = c;
                n += 1;
            } else {
                (*crate::document::fixed::at_mut(&mut self.base[..], n..n + 3)).copy_from_slice(&[
                    b'%',
                    HEX[(c >> 4) as usize],
                    HEX[(c & 15) as usize],
                ]);
                n += 3;
            }
        }
        self.base_len = n;
    }

    /// The next requests go for the document at http(s) URL `url` (its
    /// mixed content and CORS are the loader's to judge against it), or
    /// for the compiled document when `url` is empty.
    pub fn set_doc(&mut self, url: &[u8]) {
        let n = if url.len() <= BASE_MAX { url.len() } else { 0 };
        crate::document::fixed::put(&mut self.doc, 0, crate::document::fixed::at(url, ..n));
        self.doc_len = n;
    }

    /// The `charset` parameter of the last URL's `content-type`, when it
    /// was read whole over the loader and has one.
    pub fn net_charset(&self) -> Option<&[u8]> {
        self.net_type()?;
        let t = crate::document::fixed::at(&self.ctype, ..self.ctype_len);
        let i = t
            .windows(8)
            .position(|w| w.eq_ignore_ascii_case(b"charset="))?;
        let v = crate::document::fixed::at(t, i + 8..);
        let v = &v[..v.iter().position(|&c| c == b';').unwrap_or(v.len())];
        Some(trim_quotes(v))
    }

    /// The URL the last URL's answer came from, its redirects followed,
    /// when it was read over the loader and the mounting module keeps it.
    pub fn net_url(&self) -> &[u8] {
        crate::document::fixed::at(&self.url, ..self.url_len.min(super::URL_KEEP))
    }

    /// Whether the next `read` of `path` starts it afresh.
    pub fn fresh(&self, path: &[u8]) -> bool {
        if is_net(path) {
            self.key != hash(path) || self.len == 0
        } else {
            self.fs.fresh(path)
        }
    }

    /// The last URL's `content-type` essence, when it was read whole over
    /// the loader; `None` for a file.
    pub fn net_type(&self) -> Option<&[u8]> {
        if self.key == 0 || self.why != Why::None {
            return None;
        }
        let t = crate::document::fixed::at(&self.ctype, ..self.ctype_len);
        let end = t.iter().position(|&c| c == b';').unwrap_or(t.len());
        let mut e = crate::document::fixed::at(t, ..end);
        while let [rest @ .., b' ' | b'\t'] = e {
            e = rest;
        }
        Some(e)
    }

    /// `StepRead::read`, for a file or a URL.
    pub fn read(
        &mut self,
        sys: &SyscallTable,
        path: &[u8],
        chunk: &mut [u8],
        limit: usize,
        take: impl FnMut(usize, &[u8]) -> bool,
    ) -> Got {
        if !is_net(path) {
            self.give_up(sys);
            self.cross = false;
            self.key = 0;
            self.why = Why::None;
            return self.fs.read(sys, path, chunk, limit, take);
        }
        self.fs.cancel(sys);
        self.fetch(sys, path, limit, take)
    }

    /// Abort the URL in hand, if its answer is still coming.
    #[inline(never)]
    fn give_up(&mut self, sys: &SyscallTable) {
        if self.asked && self.req >= 0 {
            if let Some(n) = ex::write_abort(&self.id, ex::abort::UNDELIVERABLE, &mut self.rec) {
                unsafe { (sys.channel_write)(self.req, self.rec.as_ptr(), n) };
            }
        }
        self.asked = false;
    }

    /// The read in hand ends as `got`: an answer still coming is aborted.
    #[inline(never)]
    fn end(&mut self, sys: &SyscallTable, got: Got, why: Why) -> Got {
        self.give_up(sys);
        self.why = why;
        self.len = 0;
        got
    }

    /// The URL's body, a piece at a time to `take`: only this loop is
    /// generic (one copy for each reader), the exchange is `next`'s.
    fn fetch(
        &mut self,
        sys: &SyscallTable,
        url: &[u8],
        limit: usize,
        mut take: impl FnMut(usize, &[u8]) -> bool,
    ) -> Got {
        loop {
            match self.next(sys, url, limit) {
                Next::End(got) => return got,
                Next::Piece(at, n) => {
                    let piece = self.rec.get(at..at + n).unwrap_or(&[]);
                    if !take(self.len, piece) {
                        return self.end(sys, Got::Over, Why::None);
                    }
                    self.len += n;
                }
            }
        }
    }

    /// The exchange's next step for `url`: a piece of its body in `rec`
    /// (`at`, length), or how the read ends for now.
    #[inline(never)]
    fn next(&mut self, sys: &SyscallTable, url: &[u8], limit: usize) -> Next {
        let key = hash(url);
        if self.key != key {
            self.give_up(sys);
            self.key = key;
            self.len = 0;
            self.last = false;
            self.why = Why::None;
        }
        if self.req < 0 || self.resp < 0 {
            return Next::End(self.end(sys, Got::Failed, Why::Unwired));
        }
        if self.last || (self.asked && self.len >= limit) {
            // The last piece was taken, or all `limit` wants.
            self.asked &= !self.last;
            self.last = false;
            let n = self.len;
            return Next::End(self.end(sys, Got::Done(n), Why::None));
        }
        if !self.asked && !self.ask(sys, url) {
            return Next::End(Got::Pending);
        }
        loop {
            let p = unsafe { (sys.channel_poll)(self.resp, super::abi::poll::IN) };
            if p <= 0 || (p as u32 & super::abi::poll::IN) == 0 {
                break;
            }
            let n = unsafe { (sys.channel_read)(self.resp, self.rec.as_mut_ptr(), ex::RECORD_MAX) };
            if n <= 0 {
                break;
            }
            let rec = crate::document::fixed::at(&self.rec, ..n as usize);
            let (data, more) = match ex::parse_response::<ex::Plain>(rec) {
                Ok(ex::Record::Head(h)) if h.id == self.id && !self.head => {
                    if h.outcome == ex::outcome::BUSY {
                        // The loader's slots are full, and it says nothing
                        // when one frees: asked again after `BUSY_MS`.
                        self.asked = false;
                        unsafe { fluxor_rt::dev_wake_in(sys, BUSY_MS * 1000) };
                        return Next::End(Got::Pending);
                    }
                    if h.outcome != ex::outcome::OK {
                        self.asked = h.flags & ex::flag::MORE != 0;
                        let why = if ex::meta_get(h.meta, b"error").is_some_and(|v| v == b"relay") {
                            Why::Relay
                        } else {
                            Why::Outcome(h.outcome)
                        };
                        return Next::End(self.end(sys, Got::Failed, why));
                    }
                    self.head = true;
                    self.cross = ex::meta_get(h.meta, b"tainting").is_some_and(|v| v == b"cors");
                    let t = h.content_type();
                    let tn = t.len().min(TYPE_MAX);
                    crate::document::fixed::put(
                        &mut self.ctype,
                        0,
                        crate::document::fixed::at(t, ..tn),
                    );
                    self.ctype_len = tn;
                    if super::URL_KEEP != 0 {
                        let u = ex::meta_get(h.meta, b"url").unwrap_or(&[]);
                        self.url_len = match super::URL_KEEP.checked_sub(u.len()) {
                            Some(_) => u.len(),
                            None => 0,
                        };
                        crate::document::fixed::put(
                            &mut self.url,
                            0,
                            crate::document::fixed::at(u, ..self.url_len),
                        );
                    }
                    (h.body, h.flags & ex::flag::MORE != 0)
                }
                Ok(ex::Record::Body { id, flags, data }) if id == self.id && self.head => {
                    (data, flags & ex::flag::MORE != 0)
                }
                Ok(ex::Record::Abort { id, .. }) if id == self.id => {
                    self.asked = false;
                    return Next::End(self.end(sys, Got::Failed, Why::Broken));
                }
                _ => continue,
            };
            // Only what `limit` leaves is given; the rest is not wanted.
            let want = data.len().min(limit.saturating_sub(self.len));
            let at = data.as_ptr() as usize - self.rec.as_ptr() as usize;
            self.owed = self.owed.saturating_add(data.len() as u32);
            self.last = !more;
            return Next::Piece(at, want);
        }
        // Give back what the body took, so the answer keeps coming.
        if self.owed > 0 {
            if let Some(n) = ex::write_credit(&self.id, self.owed, &mut self.rec) {
                if unsafe { (sys.channel_write)(self.req, self.rec.as_ptr(), n) } > 0 {
                    self.owed = 0;
                }
            }
        }
        Next::End(Got::Pending)
    }

    /// Send the CALL for `url`. False while the channel is full.
    fn ask(&mut self, sys: &SyscallTable, url: &[u8]) -> bool {
        let mut m = [0u8; BASE_MAX + 80];
        let mut w = ex::MetaWriter::new(&mut m);
        if self.doc_len > 0 {
            w.put(
                b"base",
                crate::document::fixed::at(&self.doc, ..self.doc_len),
            );
        } else if self.base_len > 0 {
            w.put(
                b"base",
                crate::document::fixed::at(&self.base, ..self.base_len),
            );
        }
        let d = super::compile::resource::dest::name(self.dest);
        if !d.is_empty() {
            w.put(b"destination", d);
        }
        if self.cors != 0 {
            w.put(b"mode", b"cors");
        }
        if self.cors == 2 {
            w.put(b"credentials", b"include");
        }
        let Some(ml) = w.finish() else {
            return false;
        };
        self.serial = self.serial.wrapping_add(1);
        let mut id = [0u8; ex::ID_LEN];
        crate::document::fixed::put(&mut id, 0, super::FETCH_TAG);
        crate::document::fixed::put(&mut id, 4, &self.serial.to_le_bytes());
        let id = ex::ExchangeId(id);
        let h = ex::RequestHead {
            id,
            flags: 0,
            op: ex::op::CALL,
            verb: 0,
            target: url,
            meta: crate::document::fixed::at(&m, ..ml),
            peer: &[],
            resp_credit: WINDOW,
            body: &[],
        };
        let Some(n) = ex::write_request_head::<ex::Plain>(&h, ex::PAYLOAD_MAX, &mut self.rec)
        else {
            return false;
        };
        if unsafe { (sys.channel_write)(self.req, self.rec.as_ptr(), n) } <= 0 {
            return false;
        }
        self.id = id;
        self.asked = true;
        self.last = false;
        self.head = false;
        self.len = 0;
        self.owed = 0;
        true
    }
}

/// `v` less surrounding spaces and one pair of double quotes.
fn trim_quotes(v: &[u8]) -> &[u8] {
    let mut v = v;
    while let [b' ' | b'\t', rest @ ..] = v {
        v = rest;
    }
    while let [rest @ .., b' ' | b'\t'] = v {
        v = rest;
    }
    match v {
        [b'"', inner @ .., b'"'] => inner,
        _ => v,
    }
}
