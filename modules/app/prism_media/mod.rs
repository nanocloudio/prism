//! Plays a document's media elements (Prism app module).
//!
//! The session asks on its `media` output (`media.open`, `media.play`,
//! `media.pause`, `media.restart`; `modules/common/media.rs`); this module
//! reads each element's source, feeds its bytes to a decoder (Spectra's
//! `codec`, on `encoded`), forwards the PCM the decoder returns to a sink
//! (`linux_audio`, `i2s_pio`, `wasm_browser_audio`) while the element
//! plays, and reports each element's state, stream time and duration on
//! `state` for the session's `media_state`.
//!
//! The stream time is what has gone to the sink, which paces it
//! (`presentation.clock`): the sink's ring is the only latency between it
//! and what is heard. Pausing stops forwarding, so the decoder and the
//! reader stop under back-pressure where they are.
//!
//! One decoder, one stream: one element plays at a time. Playing another
//! abandons the stream in the decoder (it is ended with a hang-up and its
//! PCM dropped until the decoder has reset), and the element left starts
//! again from its beginning when it next plays. Several elements at once
//! need a decoder each and a mixer.
//!
//! Sources: the `sources` param names each source's file, in the
//! document's source order (each media element's `src`, or its `<source>`
//! children, element by element: the image's resources): files on Linux,
//! `asset://<name>` in the browser, read in place on a microcontroller
//! (`${asset:<name>}` for each, as the session's `fonts`). A `media.open`
//! names the source by that index; its `src` is logged, not opened: the
//! graph says what is played.
//!
//! Resource selection (`media.rs`): a source that cannot be opened (a
//! network error), or that is not a WAV when no decoder is wired
//! (`unsupported`), is reported `ST_ERROR` when it is opened, before
//! anything plays, so the session moves to the element's next candidate.
//! What a decoder cannot play is learnt only as it decodes, until the
//! decoder reports a typed error before its output (Spectra P-B3).
//!
//! A WAV's duration is read from its header when it is opened; any other
//! codec's is known once it has played to its end.
//!
//! With no decoder wired (`encoded` unwired), a WAV is played without one:
//! linear PCM needs no decoding, so its samples go from the source to the
//! sink as they are, in the sink's format (`sample_rate`, `channels`,
//! 16-bit). A graph built so declares only `pcm` to the compiler, and a
//! panel without room for a decoder still plays a document's sound.

#![cfg_attr(any(target_os = "none", target_arch = "wasm32"), no_std)]

use core::ffi::c_void;
use core::ptr;

use abi::contracts::audio_sample::format;
use abi::contracts::storage::fs;
use abi::SyscallTable;
use fluxor_abi as abi;

use fluxor_rt::*;

#[path = "../../common/media.rs"]
pub mod media;

/// Elements a document may have (`document::MAX_MEDIA`).
const MAX_SOURCES: usize = 4;
/// Sources the `sources` param names: each element's candidates.
const MAX_PATHS: usize = 8;
const MAX_PATH: usize = 160;
/// Bytes moved a read: a source's to the decoder, the decoder's PCM to the
/// sink. The decoder's largest PCM record is 4096 bytes (an AAC block),
/// read across two.
const CHUNK: usize = 2048;
const NONE: u8 = 0xFF;
/// Chunks moved a step, each way: a step's work is bounded whatever the
/// sink and the decoder take (four chunks are 42 ms of 48 kHz stereo).
const STEP_CHUNKS: usize = 4;
/// How long the decoder's PCM must stay quiet after its stream ends before
/// the element has ended (its last block may still be on the way), ms.
const QUIET_MS: u32 = 20;
/// How often the decoder is looked at while it has not yet taken a
/// stream's hang-up, which wakes nothing here, ms.
const HUP_POLL_MS: u32 = 5;
/// `media.open` flags (`document::MF_*`).
const MF_LOOP: u8 = 2;
const MF_MUTED: u8 = 4;

#[derive(Clone, Copy)]
struct El {
    open: bool,
    flags: u8,
    /// The candidate open (`media.open`'s `source`): its file is
    /// `paths[source]`.
    source: u8,
    state: u8,
    time: u32,
    duration: u32,
    /// Its report is due.
    due: bool,
}

#[repr(C)]
struct Player {
    syscalls: *const SyscallTable,
    req_in: i32,
    pcm_in: i32,
    enc_out: i32,
    audio_out: i32,
    state_out: i32,
    paths: [[u8; MAX_PATH]; MAX_PATHS],
    path_lens: [usize; MAX_PATHS],
    npaths: usize,
    /// The PCM the decoder sends: rate and channels, 16-bit.
    sample_rate: u32,
    channels: u32,
    els: [El; MAX_SOURCES],
    /// The element whose stream is in the decoder, and whether it plays.
    cur: u8,
    playing: bool,
    /// An abandoned stream is draining from the decoder; then `want`
    /// starts, playing or not.
    abort: bool,
    want: u8,
    want_play: bool,
    /// The source being read: a file, or bytes in place.
    file: i32,
    inplace: *const u8,
    inplace_len: usize,
    at: usize,
    eof: bool,
    enc: [u8; CHUNK],
    enc_len: usize,
    enc_off: usize,
    pcm: [u8; CHUNK],
    pcm_len: usize,
    pcm_off: usize,
    /// `pcm` holds a format record (`audio_sample::format`), not samples:
    /// it goes to the sink whole, as its own record.
    pcm_format: bool,
    /// PCM bytes sent to the sink this stream, and the time last reported.
    played: u64,
    reported: u32,
    /// The stream is whole and the decoder quiet since `quiet_at`
    /// (`dev_millis`, wrapping).
    quiet: bool,
    quiet_at: u32,
    /// What the step left: a chunk budget spent with bytes still to move
    /// (`more`), or a wait to look again after, ms (0: none).
    more: bool,
    again_ms: u32,
    /// No decoder: a WAV's samples are read straight from the source, this
    /// many left of its `data` chunk.
    direct: bool,
    data_left: u32,
    /// When the stream started playing (`dev_millis`): its end is logged
    /// with the wall time it took, which the sink's pace sets.
    began: u64,
}

const STATE_SIZE: usize = core::mem::size_of::<Player>();
fluxor_rt::module_facts! { state: Player }

mod params_def {
    use super::p_u32;
    use super::Player;

    fluxor_rt::define_params! {
        Player;

        1, sources, str, 0
            => |s, d, len| { s.set_sources(core::slice::from_raw_parts(d, len)); };
        2, sample_rate, u32, 48000
            => |s, d, len| { s.sample_rate = p_u32(d, len, 0, 48000); };
        3, channels, u32, 2
            => |s, d, len| { s.channels = p_u32(d, len, 0, 2); };
    }
}

impl Player {
    fn set_sources(&mut self, v: &[u8]) {
        self.npaths = 0;
        for p in v.split(|&c| c == b',').map(|p| p.trim_ascii()) {
            if p.is_empty() || self.npaths >= MAX_PATHS {
                continue;
            }
            let n = p.len().min(MAX_PATH);
            self.paths[self.npaths][..n].copy_from_slice(&p[..n]);
            self.path_lens[self.npaths] = n;
            self.npaths += 1;
        }
    }

    fn sys(&self) -> &SyscallTable {
        unsafe { &*self.syscalls }
    }

    fn log(&self, msg: &[u8]) {
        unsafe { dev_log(self.sys(), 3, msg.as_ptr(), msg.len()) };
    }

    /// Stream time of what has gone to the sink, ms.
    fn time(&self) -> u32 {
        let per_s = self.sample_rate as u64 * self.channels.max(1) as u64 * 2;
        (self.played * 1000)
            .checked_div(per_s)
            .unwrap_or(0)
            .min(u32::MAX as u64) as u32
    }

    fn set_state(&mut self, k: usize, state: u8) {
        if self.els[k].state != state {
            self.els[k].state = state;
            self.els[k].due = true;
        }
    }

    // --- Sources -------------------------------------------------------------

    /// Open element `k`'s source from its start: in place, or a file.
    fn open_source(&mut self, k: usize) -> bool {
        self.close_source();
        let k = self.els[k].source as usize;
        if k >= self.npaths {
            return false;
        }
        let mut path = [0u8; MAX_PATH];
        let n = self.path_lens[k];
        path[..n].copy_from_slice(&self.paths[k][..n]);
        match unsafe { fluxor_rt::asset::open(self.sys(), &path[..n]) } {
            Ok(fluxor_rt::asset::Asset::InPlace(bytes)) => {
                self.inplace = bytes.as_ptr();
                self.inplace_len = bytes.len();
                self.at = 0;
                self.eof = false;
                return true;
            }
            Ok(fluxor_rt::asset::Asset::Fs(_)) => {}
            _ => return false,
        }
        let file = unsafe {
            (self.sys().provider_call)(-1, fs::OPEN, path.as_mut_ptr(), n, ptr::null_mut(), 0)
        };
        if file < 0 {
            return false;
        }
        self.file = file;
        self.at = 0;
        self.eof = false;
        true
    }

    fn close_source(&mut self) {
        if self.file >= 0 {
            unsafe {
                (self.sys().provider_call)(
                    self.file,
                    fs::CLOSE,
                    ptr::null_mut(),
                    0,
                    ptr::null_mut(),
                    0,
                )
            };
        }
        self.file = -1;
        self.inplace = ptr::null();
        self.inplace_len = 0;
    }

    /// Read the source on into `out`: bytes read, 0 at its end, negative
    /// while a read is pending.
    fn read_source(&mut self, out: *mut u8, cap: usize) -> i32 {
        if !self.inplace.is_null() {
            let n = (self.inplace_len - self.at).min(cap);
            unsafe { ptr::copy_nonoverlapping(self.inplace.add(self.at), out, n) };
            self.at += n;
            return n as i32;
        }
        if self.file < 0 {
            return 0;
        }
        let r = unsafe {
            (self.sys().provider_call)(self.file, fs::READ, ptr::null_mut(), 0, out, cap)
        };
        if r > 0 {
            self.at += r as usize;
        }
        r
    }

    /// Element `k`'s source, read once when it is opened: its duration
    /// from its WAV header (0 when it is not a WAV), or `None` when it
    /// cannot be played: it cannot be opened (a network error), or, with
    /// no decoder wired, it is not a WAV (`unsupported`).
    fn probe(&mut self, k: usize) -> Option<u32> {
        if !self.open_source(k) {
            self.log(b"[prism_media] a source could not be opened");
            return None;
        }
        let mut h = [0u8; 128];
        let mut n = 0;
        while n < h.len() {
            let r = self.read_source(unsafe { h.as_mut_ptr().add(n) }, h.len() - n);
            if r <= 0 {
                break;
            }
            n += r as usize;
        }
        self.close_source();
        let wav = n >= 12 && &h[0..4] == b"RIFF" && &h[8..12] == b"WAVE";
        if self.direct && !wav {
            self.log(b"[prism_media] not a WAV: with no decoder wired only WAV plays");
            return None;
        }
        Some(wav_duration(&h[..n]))
    }

    // --- Streams -------------------------------------------------------------

    /// Start element `k`'s stream from its beginning, playing or not.
    fn start(&mut self, k: usize, play: bool) {
        self.cur = k as u8;
        self.enc_len = 0;
        self.enc_off = 0;
        self.pcm_len = 0;
        self.pcm_format = false;
        self.pcm_off = 0;
        self.played = 0;
        self.reported = 0;
        self.quiet = false;
        self.els[k].time = 0;
        self.els[k].due = true;
        if !self.open_source(k) {
            self.cur = NONE;
            self.playing = false;
            self.set_state(k, media::ST_ERROR);
            self.log(b"[prism_media] a source could not be opened");
            return;
        }
        if self.direct && !self.start_direct() {
            self.close_source();
            self.cur = NONE;
            self.playing = false;
            self.set_state(k, media::ST_ERROR);
            self.log(b"[prism_media] not a WAV: with no decoder wired only WAV plays");
            return;
        }
        self.playing = play;
        self.began = unsafe { dev_millis(self.sys()) };
        let st = media::ST_READY | if play { media::ST_PLAYING } else { 0 };
        self.set_state(k, st);
    }

    /// With no decoder: read the WAV's header into the PCM buffer and stand
    /// at its first sample.
    fn start_direct(&mut self) -> bool {
        let mut n = 0;
        while n < CHUNK {
            let buf = unsafe { self.pcm.as_mut_ptr().add(n) };
            let r = self.read_source(buf, CHUNK - n);
            if r <= 0 {
                break;
            }
            n += r as usize;
        }
        let Some((off, size)) = wav_data(&self.pcm[..n]) else {
            return false;
        };
        let here = (n - off).min(size as usize);
        self.pcm_off = off;
        self.pcm_len = off + here;
        self.data_left = size - here as u32;
        true
    }

    /// Abandon the stream in the decoder: hang up, and drop its PCM until
    /// it has reset. Then `want` starts.
    fn abandon(&mut self, want: u8, play: bool) {
        self.close_source();
        self.data_left = 0;
        let sys = self.sys();
        if self.enc_out >= 0 {
            unsafe { dev_channel_set_hup(sys, self.enc_out) };
        }
        if let Some(e) = self.els.get_mut(self.cur as usize) {
            if e.state & media::ST_PLAYING != 0 {
                e.state &= !media::ST_PLAYING;
                e.due = true;
            }
        }
        self.cur = NONE;
        self.playing = false;
        self.abort = true;
        self.want = want;
        self.want_play = play;
    }

    /// The decoder has taken the last hang-up: it reads a new stream.
    fn decoder_ready(&self) -> bool {
        self.enc_out < 0 || unsafe { (self.sys().channel_poll)(self.enc_out, POLL_HUP) } <= 0
    }

    fn request(&mut self, ty: u32, p: &[u8]) {
        let Some(&id) = p.first() else {
            return;
        };
        let k = id as usize;
        if k >= MAX_SOURCES {
            return;
        }
        match ty {
            media::MSG_OPEN => {
                let flags = p.get(1).copied().unwrap_or(0);
                let source = p.get(2).copied().unwrap_or(0);
                self.log(b"[prism_media] open");
                if self.cur == id {
                    self.abandon(NONE, false);
                }
                self.els[k] = El {
                    open: true,
                    flags,
                    source,
                    state: 0,
                    time: 0,
                    duration: 0,
                    due: true,
                };
                if source as usize >= self.npaths {
                    self.els[k].state = media::ST_ERROR;
                    self.log(b"[prism_media] no file for a media source: `sources` names fewer");
                    return;
                }
                match self.probe(k) {
                    Some(d) => {
                        self.els[k].duration = d;
                        self.els[k].state = media::ST_READY;
                    }
                    None => self.els[k].state = media::ST_ERROR,
                }
            }
            media::MSG_PLAY if self.els[k].open && self.els[k].state & media::ST_ERROR == 0 => {
                let ended = self.els[k].state & media::ST_ENDED != 0;
                if self.cur == id && !ended {
                    if !self.playing {
                        self.began = unsafe { dev_millis(self.sys()) };
                    }
                    self.playing = true;
                    let st = self.els[k].state | media::ST_PLAYING;
                    self.set_state(k, st);
                } else if (self.cur == NONE || (self.cur == id && self.eof))
                    && !self.abort
                    && self.decoder_ready()
                {
                    self.start(k, true);
                } else {
                    self.abandon(id, true);
                }
            }
            media::MSG_PAUSE if self.cur == id => {
                self.playing = false;
                let st = self.els[k].state & !media::ST_PLAYING;
                self.set_state(k, st);
            }
            media::MSG_RESTART if self.els[k].open => {
                if self.cur == id {
                    let play = self.playing;
                    self.abandon(id, play);
                } else {
                    self.els[k].time = 0;
                    let st = self.els[k].state & !media::ST_ENDED;
                    self.set_state(k, st);
                    self.els[k].due = true;
                }
            }
            _ => {}
        }
    }

    fn read_requests(&mut self) {
        if self.req_in < 0 {
            return;
        }
        loop {
            let poll = unsafe { (self.sys().channel_poll)(self.req_in, POLL_IN) };
            if poll <= 0 || (poll as u32 & POLL_IN) == 0 {
                return;
            }
            let mut p = [0u8; 3 + MAX_PATH];
            let (ty, len) = unsafe { msg_read(self.sys(), self.req_in, p.as_mut_ptr(), p.len()) };
            if ty == 0 {
                return;
            }
            let n = (len as usize).min(p.len());
            self.request(ty, &p[..n]);
        }
    }

    /// Move the source's bytes to the decoder.
    fn feed(&mut self) {
        if self.enc_out < 0 {
            return;
        }
        for _ in 0..STEP_CHUNKS * 2 {
            if self.enc_off < self.enc_len {
                let w = unsafe {
                    (self.sys().channel_write)(
                        self.enc_out,
                        self.enc.as_ptr().add(self.enc_off),
                        self.enc_len - self.enc_off,
                    )
                };
                if w <= 0 {
                    return;
                }
                self.enc_off += w as usize;
                continue;
            }
            if self.eof {
                return;
            }
            let buf = self.enc.as_mut_ptr();
            let r = self.read_source(buf, CHUNK);
            if r < 0 {
                return;
            }
            if r == 0 {
                // The stream is whole: the decoder resets on the hang-up.
                self.eof = true;
                self.close_source();
                unsafe { dev_channel_set_hup(self.sys(), self.enc_out) };
                return;
            }
            self.enc_len = r as usize;
            self.enc_off = 0;
        }
        self.more = true;
    }

    /// Move the decoder's PCM to the sink (or drop it, for an abandoned
    /// stream). Returns whether any moved.
    fn forward(&mut self, drop: bool) -> bool {
        if self.pcm_in < 0 && !self.direct {
            return false;
        }
        let mut moved = false;
        for _ in 0..STEP_CHUNKS * 2 {
            if self.pcm_off < self.pcm_len {
                if drop || self.audio_out < 0 {
                    self.pcm_off = self.pcm_len;
                    continue;
                }
                let w = unsafe {
                    (self.sys().channel_write)(
                        self.audio_out,
                        self.pcm.as_ptr().add(self.pcm_off),
                        self.pcm_len - self.pcm_off,
                    )
                };
                if w <= 0 {
                    return moved;
                }
                if self.pcm_format {
                    // A format record is one write, whole; it is no time.
                    if w as usize != self.pcm_len {
                        return moved;
                    }
                    self.pcm_off = self.pcm_len;
                } else {
                    self.pcm_off += w as usize;
                    self.played += w as u64;
                }
                moved = true;
                continue;
            }
            self.pcm_format = false;
            let r = if self.direct {
                // The WAV's next samples, straight from the source.
                let want = (self.data_left as usize).min(CHUNK);
                if want == 0 {
                    return moved;
                }
                let buf = self.pcm.as_mut_ptr();
                let r = self.read_source(buf, want);
                if r == 0 {
                    self.data_left = 0;
                }
                if r > 0 {
                    self.data_left -= r as u32;
                }
                r
            } else {
                // Record by record (`audio_sample`): a read never runs from
                // samples into a format record, or out of one.
                let rec = unsafe { dev_channel_record_len(self.sys(), self.pcm_in) };
                if rec <= 0 {
                    return moved;
                }
                let want = (rec as usize).min(CHUNK);
                let r =
                    unsafe { (self.sys().channel_read)(self.pcm_in, self.pcm.as_mut_ptr(), want) };
                if r as usize == format::LEN && rec as usize == format::LEN {
                    if let Some(rate) = format::parse(&self.pcm[..format::LEN]) {
                        // The rate of the frames after it: the stream's clock.
                        self.sample_rate = rate;
                        self.pcm_format = true;
                    }
                }
                r
            };
            if r <= 0 {
                return moved;
            }
            self.pcm_len = r as usize;
            self.pcm_off = 0;
            moved = true;
            let cur = self.cur as usize;
            if !self.pcm_format && self.els.get(cur).is_some_and(|e| e.flags & MF_MUTED != 0) {
                self.pcm[..self.pcm_len].fill(0);
            }
        }
        self.more = true;
        moved
    }

    /// The current element has played to its end: loop, or end.
    fn ended(&mut self) {
        let k = self.cur as usize;
        let t = self.time();
        self.els[k].time = t;
        if self.els[k].duration == 0 {
            self.els[k].duration = t;
        }
        if self.els[k].flags & MF_LOOP != 0 {
            self.start(k, true);
            self.more = true;
            return;
        }
        self.playing = false;
        self.set_state(k, media::ST_READY | media::ST_ENDED);
        self.els[k].due = true;
        // "ended after <ms> ms": the wall time since it started.
        let took = unsafe { dev_millis(self.sys()) }.saturating_sub(self.began);
        let mut m = [0u8; 64];
        let head = b"[prism_media] ended after ";
        m[..head.len()].copy_from_slice(head);
        let mut n = head.len();
        let mut digits = [0u8; 20];
        let (mut v, mut d) = (took, 0);
        loop {
            digits[d] = b'0' + (v % 10) as u8;
            d += 1;
            v /= 10;
            if v == 0 {
                break;
            }
        }
        while d > 0 {
            d -= 1;
            m[n] = digits[d];
            n += 1;
        }
        m[n..n + 3].copy_from_slice(b" ms");
        self.log(&m[..n + 3]);
    }

    /// Wait `ms` before looking again, unless an earlier look is due.
    fn again_in(&mut self, ms: u32) {
        if self.again_ms == 0 || ms < self.again_ms {
            self.again_ms = ms;
        }
    }

    fn run(&mut self) {
        if self.abort {
            // Drain what the decoder still sends of the abandoned stream.
            self.forward(true);
            if self.decoder_ready() {
                self.abort = false;
                self.pcm_len = 0;
                self.pcm_format = false;
                self.pcm_off = 0;
                if self.pcm_in >= 0 {
                    unsafe { dev_channel_flush(self.sys(), self.pcm_in) };
                }
                let w = self.want;
                if (w as usize) < MAX_SOURCES {
                    self.want = NONE;
                    let play = self.want_play;
                    self.start(w as usize, play);
                    // The stream it starts moves from the next step.
                    self.more = true;
                }
            } else {
                self.again_in(HUP_POLL_MS);
            }
            return;
        }
        let k = self.cur as usize;
        if k >= MAX_SOURCES || !self.playing {
            return;
        }
        if !self.direct && ((!self.eof && self.decoder_ready()) || self.enc_off < self.enc_len) {
            self.feed();
        }
        let moved = self.forward(false);
        let t = self.time();
        self.els[k].time = t;
        if t >= self.reported + media::REPORT_MS {
            self.els[k].due = true;
        }
        if self.direct {
            if self.data_left == 0 && self.pcm_off >= self.pcm_len {
                self.ended();
            }
            return;
        }
        // Whole, taken by the decoder, and nothing more from it for
        // `QUIET_MS` after the last of its PCM moved.
        let ready = self.decoder_ready();
        if self.eof && ready && self.pcm_off >= self.pcm_len {
            let now = unsafe { dev_millis(self.sys()) } as u32;
            if moved || !self.quiet {
                self.quiet = true;
                self.quiet_at = now;
            }
            let quiet_for = now.wrapping_sub(self.quiet_at);
            if quiet_for >= QUIET_MS {
                self.quiet = false;
                self.ended();
            } else {
                self.again_in(QUIET_MS - quiet_for);
            }
        } else {
            self.quiet = false;
            if self.eof && !ready {
                self.again_in(HUP_POLL_MS);
            }
        }
    }

    /// Arm what wakes the player next: its next turn while a budget left
    /// bytes to move, or the earliest look it asked for. Everything else
    /// it waits on (requests, the decoder's PCM, a full output draining, a
    /// file read under way) wakes it by itself.
    fn arm(&mut self) {
        let (more, again_ms) = (self.more, self.again_ms);
        self.more = false;
        self.again_ms = 0;
        let sys = self.sys();
        if more {
            unsafe { dev_wake_self(sys) };
        } else if again_ms > 0 {
            unsafe { dev_wake_in(sys, again_ms * 1000) };
        }
    }

    fn report(&mut self) {
        if self.state_out < 0 {
            return;
        }
        for k in 0..MAX_SOURCES {
            let e = self.els[k];
            if !e.open || !e.due {
                continue;
            }
            let r = media::State {
                id: k as u8,
                state: e.state,
                source: e.source,
                time: e.time,
                duration: e.duration,
            };
            let mut p = [0u8; media::STATE_LEN];
            r.encode(&mut p);
            let sys = self.sys();
            if unsafe {
                msg_write(
                    sys,
                    self.state_out,
                    media::MSG_STATE,
                    p.as_ptr(),
                    p.len() as u16,
                )
            } < 0
            {
                return;
            }
            self.els[k].due = false;
            if k == self.cur as usize {
                self.reported = e.time - e.time % media::REPORT_MS;
            }
        }
    }
}

/// A WAV's byte rate and its `data` chunk (where its samples start in
/// `h`, and their length), from its header; `None` when `h` is not one.
fn wav_header(h: &[u8]) -> Option<(u32, usize, u32)> {
    if h.len() < 12 || &h[0..4] != b"RIFF" || &h[8..12] != b"WAVE" {
        return None;
    }
    let u = |o: usize| u32::from_le_bytes([h[o], h[o + 1], h[o + 2], h[o + 3]]);
    let (mut at, mut rate) = (12, 0u32);
    while at + 8 <= h.len() {
        let size = u(at + 4);
        match &h[at..at + 4] {
            b"fmt " if at + 20 <= h.len() => rate = u(at + 16),
            b"data" if rate > 0 => return Some((rate, at + 8, size)),
            _ => {}
        }
        at += 8 + size as usize + (size as usize & 1);
    }
    None
}

/// A WAV's duration, ms; 0 when `h` is not one.
fn wav_duration(h: &[u8]) -> u32 {
    wav_header(h).map_or(0, |(rate, _, size)| {
        (size as u64 * 1000).checked_div(rate as u64).unwrap_or(0) as u32
    })
}

/// Where a WAV's samples start in `h`, and their length.
fn wav_data(h: &[u8]) -> Option<(usize, u32)> {
    wav_header(h)
        .filter(|&(_, at, _)| at <= h.len())
        .map(|(_, at, size)| (at, size))
}

/// # Safety
/// Kernel module-ABI entry point: `state` is the loader-owned instance block
/// of `state_size` bytes and `syscalls` the kernel's syscall table.
#[cfg_attr(any(target_os = "none", target_arch = "wasm32"), no_mangle)]
#[cfg_attr(
    any(target_os = "none", target_arch = "wasm32"),
    link_section = ".text.module_new"
)]
#[allow(
    clippy::too_many_arguments,
    reason = "prism_media's module_new is the kernel's fixed eight-argument entry point"
)]
pub unsafe extern "C" fn module_new(
    in_chan: i32,
    out_chan: i32,
    _ctrl_chan: i32,
    params: *const u8,
    params_len: usize,
    state: *mut u8,
    state_size: usize,
    syscalls: *const c_void,
) -> i32 {
    unsafe {
        if syscalls.is_null() {
            return -2;
        }
        if state.is_null() || state_size < STATE_SIZE {
            return -3;
        }
        ptr::write_bytes(state, 0, STATE_SIZE);
        let s = &mut *(state as *mut Player);
        s.syscalls = syscalls as *const SyscallTable;
        s.req_in = in_chan;
        s.pcm_in = dev_channel_port(&*s.syscalls, 0, 1);
        s.enc_out = out_chan;
        s.direct = out_chan < 0;
        s.audio_out = dev_channel_port(&*s.syscalls, 1, 1);
        s.state_out = dev_channel_port(&*s.syscalls, 1, 2);
        s.file = -1;
        s.cur = NONE;
        s.want = NONE;
        if !params.is_null() && params_len >= 4 && *params == 0xFE && *params.add(1) == 0x01 {
            params_def::parse_tlv(s, params, params_len);
        } else {
            params_def::set_defaults(s);
        }
        0
    }
}

/// # Safety
/// `state` is the block initialised by `module_new`.
#[cfg_attr(any(target_os = "none", target_arch = "wasm32"), no_mangle)]
#[cfg_attr(
    any(target_os = "none", target_arch = "wasm32"),
    link_section = ".text.module_step"
)]
pub unsafe extern "C" fn module_step(state: *mut c_void) -> StepReturn {
    if state.is_null() {
        return StepReturn::error(-1);
    }
    let s = unsafe { &mut *(state as *mut Player) };
    s.read_requests();
    s.run();
    s.report();
    s.arm();
    StepReturn::Continue
}

fluxor_rt::wasm_entry!();
