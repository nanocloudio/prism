//! Media elements' requests and reports.
//!
//! A document's `<audio>` and `<video src>` are element state in the
//! session: it never decodes. It asks for playback on its `media` output,
//! and whatever plays (`prism_media` with a decoder and a sink) reports on
//! its `media_state` input. The session keeps each element's state as model
//! values the document binds.
//!
//! # Requests (`media`, FMP)
//!
//! | Message | Payload |
//! |---|---|
//! | `media.open` | `[id u8][flags u8][source u8][src bytes]`: element `id`'s candidate to load, its `document::MF_*` flags, the candidate's index among the document's sources (the image's resources, media first: the order of `prism_media`'s `sources`) and its URL as written; once per candidate the session tries |
//! | `media.play` | `[id u8]` |
//! | `media.pause` | `[id u8]` |
//! | `media.restart` | `[id u8]`: back to the start, playing or paused as it was |
//!
//! # Reports (`media_state`, FMP)
//!
//! | Message | Payload |
//! |---|---|
//! | `media.state` | `[id u8][state u8][source u8][0 u8][time u32][duration u32]`: `ST_*` bits, the candidate it is about, the stream time and the duration in milliseconds (0: not known) |
//!
//! # Resource selection
//!
//! An element's candidates are its `src`, or its `<source>` children in
//! order (HTML's resource selection algorithm). The session opens the
//! first; a candidate that cannot be loaded (a network error) or played
//! (`unsupported`) is reported with `ST_ERROR` before anything plays, and
//! the session opens the next. When none is left, an element with `src`
//! has an error (`MEDIA_ERR_SRC_NOT_SUPPORTED`) and every element has no
//! source (`NETWORK_NO_SOURCE`); one with `<source>` children has no error,
//! as HTML says (it waits for another `<source>`, which a compiled document
//! never gains).
//!
//! A report comes when the state changes and while playing at most every
//! `REPORT_MS` of stream time. Time is the stream's: what has gone to the
//! sink, whose `presentation.clock` paces it.
//!
//! # Commands
//!
//! A document plays its media with `data-command` verbs, naming the element
//! with `data-media`: `media.play`, `media.pause`, `media.toggle` and
//! `media.restart`. The session acts on them; they are not sent to the
//! application.
//!
//! # Model values
//!
//! For an element named `n` (`data-media="n"`), the session sets:
//!
//! | Value | |
//! |---|---|
//! | `n.time` | int: the stream time, ms |
//! | `n.duration` | int: ms, 0 while not known |
//! | `n.playing` | int: 1 while playing |
//! | `n.ended` | int: 1 once played to its end (and not looping) |
//! | `n.error` | int: 1 when its `src` could not be played (`MediaError`) |
//! | `n.nosource` | int: 1 when no candidate could be played (`networkState` is `NETWORK_NO_SOURCE`) |
//! | `n.clock` | text: the time as `m:ss` |
//! | `n.length` | text: the duration as `m:ss`, empty while not known |
//!
//! Bounds: `Profile::max_media` elements (`document::MAX_MEDIA` at most);
//! eight model values each, from the model's `MAX_VALUES`.

pub const fn fnv_from(mut h: u32, b: &[u8]) -> u32 {
    let mut i = 0;
    while i < b.len() {
        h ^= b[i] as u32;
        h = h.wrapping_mul(0x0100_0193);
        i += 1;
    }
    h
}

pub const fn key(name: &[u8]) -> u32 {
    fnv_from(0x811c_9dc5, name)
}

pub const MSG_OPEN: u32 = key(b"media.open");
pub const MSG_PLAY: u32 = key(b"media.play");
pub const MSG_PAUSE: u32 = key(b"media.pause");
pub const MSG_RESTART: u32 = key(b"media.restart");
pub const MSG_STATE: u32 = key(b"media.state");
/// The document's verbs: `media.play`, `media.pause` and `media.restart`
/// are the requests' names; `media.toggle` plays or pauses.
pub const VERB_TOGGLE: u32 = key(b"media.toggle");

pub fn is_verb(v: u32) -> bool {
    matches!(v, MSG_PLAY | MSG_PAUSE | MSG_RESTART | VERB_TOGGLE)
}

pub const ST_READY: u8 = 1;
pub const ST_PLAYING: u8 = 2;
pub const ST_ENDED: u8 = 4;
pub const ST_ERROR: u8 = 8;

/// How often, in stream time, a playing element reports.
pub const REPORT_MS: u32 = 250;

pub const STATE_LEN: usize = 12;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct State {
    pub id: u8,
    pub state: u8,
    /// The candidate this report is about (`media.open`'s `source`).
    pub source: u8,
    pub time: u32,
    pub duration: u32,
}

impl State {
    pub fn encode(&self, out: &mut [u8; STATE_LEN]) {
        out[0] = self.id;
        out[1] = self.state;
        out[2] = self.source;
        out[3] = 0;
        out[4..8].copy_from_slice(&self.time.to_le_bytes());
        out[8..12].copy_from_slice(&self.duration.to_le_bytes());
    }

    pub fn decode(p: &[u8]) -> Option<State> {
        let p: &[u8; STATE_LEN] = p.first_chunk()?;
        let u = |o: usize| u32::from_le_bytes([p[o], p[o + 1], p[o + 2], p[o + 3]]);
        Some(State {
            id: p[0],
            state: p[1],
            source: p[2],
            time: u(4),
            duration: u(8),
        })
    }
}

/// The model values of element `name` (`Values::of`).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Values {
    pub time: u32,
    pub duration: u32,
    pub playing: u32,
    pub ended: u32,
    pub error: u32,
    pub nosource: u32,
    pub clock: u32,
    pub length: u32,
}

impl Values {
    pub const fn of(name: &[u8]) -> Values {
        let h = key(name);
        Values {
            time: fnv_from(h, b".time"),
            duration: fnv_from(h, b".duration"),
            playing: fnv_from(h, b".playing"),
            ended: fnv_from(h, b".ended"),
            error: fnv_from(h, b".error"),
            nosource: fnv_from(h, b".nosource"),
            clock: fnv_from(h, b".clock"),
            length: fnv_from(h, b".length"),
        }
    }
}

/// `ms` as `m:ss` into `out`: its length.
pub fn clock(ms: u32, out: &mut [u8; 12]) -> usize {
    let s = ms / 1000;
    let (m, s) = (s / 60, s % 60);
    let mut digits = [0u8; 10];
    let mut n = 0;
    let mut v = m;
    loop {
        digits[n] = b'0' + (v % 10) as u8;
        n += 1;
        v /= 10;
        if v == 0 {
            break;
        }
    }
    let mut len = 0;
    while n > 0 {
        n -= 1;
        out[len] = digits[n];
        len += 1;
    }
    out[len] = b':';
    out[len + 1] = b'0' + (s / 10) as u8;
    out[len + 2] = b'0' + (s % 10) as u8;
    len + 3
}
