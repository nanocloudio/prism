//! A stand-in application for Prism's own tests.
//!
//! A made-up library with its own state, which `prism_model_feed` publishes
//! into the model and changes in response to the document's commands, as an
//! application would, and which the probes publish directly. It drives the
//! fixture album browser, whose bindings `m` names; a real application
//! sends the same model.

/// The album browser's bindings and commands (the document's `data-*`
/// names), as their FNV-1a hashes.
pub mod m {
    const fn fnv(name: &[u8]) -> u32 {
        let mut h: u32 = 0x811c_9dc5;
        let mut i = 0;
        while i < name.len() {
            h ^= name[i] as u32;
            h = h.wrapping_mul(0x0100_0193);
            i += 1;
        }
        h
    }

    pub const STATUS: u32 = fnv(b"status");
    pub const VIEW: u32 = fnv(b"view");
    pub const SECTIONS: u32 = fnv(b"sections");
    pub const SECTION: u32 = fnv(b"section");
    pub const ALBUMS: u32 = fnv(b"albums");
    pub const SELECTED: u32 = fnv(b"selected");
    pub const ALBUM_TITLE: u32 = fnv(b"album.title");
    pub const ALBUM_ARTIST: u32 = fnv(b"album.artist");
    pub const TRACKS: u32 = fnv(b"tracks");
    pub const TRACK: u32 = fnv(b"track");
    pub const PLAYING: u32 = fnv(b"playing");
    pub const NOW_TITLE: u32 = fnv(b"now.title");
    pub const NOW_ARTIST: u32 = fnv(b"now.artist");
    pub const SHELF: u32 = fnv(b"shelf");
    pub const GAMES: u32 = fnv(b"games");
    pub const GAME_TITLE: u32 = fnv(b"game.title");
    pub const VIDEO_W: u32 = fnv(b"video.w");
    pub const VIDEO_H: u32 = fnv(b"video.h");

    pub const SHELF_ALBUMS: i32 = 0;
    pub const SHELF_GAMES: i32 = 1;

    /// The image the game view shows: the latest frame of the running game.
    pub const VIDEO_KEY: u32 = fnv(b"video");

    /// The key of album `i`'s cover in the image store (`images.rs`).
    pub const fn cover_key(i: usize) -> u32 {
        fnv(b"cover") ^ (i as u32).wrapping_mul(0x9E37_79B9) | 1
    }

    /// The key of game `i`'s box art.
    pub const fn game_cover_key(i: usize) -> u32 {
        fnv(b"game.cover") ^ (i as u32).wrapping_mul(0x9E37_79B9) | 1
    }

    pub const FIELD_TITLE: usize = 0;
    pub const FIELD_ARTIST: usize = 1;
    pub const FIELD_SYSTEM: usize = 1;

    pub const VIEW_GRID: i32 = 0;
    pub const VIEW_TRACKS: i32 = 1;
    pub const VIEW_GAME: i32 = 2;

    pub const OPEN: u32 = fnv(b"open");
    pub const PLAY: u32 = fnv(b"play");
    pub const SECTION_CMD: u32 = fnv(b"section");
    pub const BACK: u32 = fnv(b"back");
    pub const PREV: u32 = fnv(b"prev");
    pub const TOGGLE: u32 = fnv(b"toggle");
    pub const NEXT: u32 = fnv(b"next");
    pub const LAUNCH: u32 = fnv(b"launch");
    pub const EXIT: u32 = fnv(b"exit");
}

use super::images::Images;
use super::interact::Target;
use super::model::{Model, MAX_ITEMS};

// Names are held in name tables: a module is loaded at an arbitrary address
// with nothing relocated, so it cannot hold a table of string references.
fluxor_rt::name_table!(
    ALBUMS = [
        b"Northern Static",
        b"Glass Harbour",
        b"The Long Weekend Sessions",
        b"Paper Satellites",
        b"Low Tide Choir",
        b"Midnight Cartography",
        b"Small Hours",
        b"Copper & Rain",
        b"An Index of Quiet Rooms",
        b"Field Recordings, Vol. 2",
        b"Saltwater Radio",
        b"Lumi\xc3\xa8re",
    ]
);
fluxor_rt::name_table!(
    ARTISTS = [
        b"The Quiet Engines",
        b"M\xc3\xa5ra Lindqvist",
        b"Okafor & Bell",
        b"Little Orbit",
        b"Halden Street Singers",
        b"June Arcadia",
        b"Teo Marchetti",
        b"The Fieldwork",
        b"Ilse Varga",
        b"Various Artists",
        b"Coastline Static",
        b"Zo\xc3\xab Calloway",
    ]
);
pub const ALBUM_COUNT: usize = 12;
fluxor_rt::name_table!(
    TRACKS = [
        b"Opening",
        b"Low Light",
        b"Harbour Wall",
        b"Second Winter",
        b"Paper Boats",
        b"Signal",
        b"The Long Way Round, Taken Slowly",
        b"Closing Time",
    ]
);
pub const TRACK_COUNT: usize = 8;
fluxor_rt::name_table!(SECTIONS = [b"Albums", b"Games", b"Playlists", b"Recently added"]);
const SECTION_COUNT: usize = 4;
fluxor_rt::name_table!(GAMES = [b"Pocket Quest", b"Tape Runner"]);
fluxor_rt::name_table!(SYSTEMS = [b"Game Boy", b"ZX Spectrum"]);
pub const GAME_COUNT: usize = 2;
/// The stand-in's game frames: Game Boy size.
pub const VIDEO_W: usize = 160;
pub const VIDEO_H: usize = 144;

/// Game `g`'s frame: a checkerboard of 8 x 8 cells in two of the Game
/// Boy's greens, offset by the game, as RGB565 LE into `out`.
pub fn video_frame(g: usize, out: &mut [u8]) {
    for y in 0..VIDEO_H {
        for x in 0..VIDEO_W {
            let on = ((x / 8 + y / 8 + g) & 1) == 0;
            let v: u16 = if on {
                (6 << 11) | (24 << 5) | 6
            } else {
                (17 << 11) | (47 << 5) | 3
            };
            let o = (y * VIDEO_W + x) * 2;
            out[o..o + 2].copy_from_slice(&v.to_le_bytes());
        }
    }
}

/// Side of the stand-in's covers at 1x, and the most it sends them at (3x,
/// within the image store's `MAX_SIDE`).
pub const COVER_SIDE: usize = 64;
pub const COVER_BYTES: usize = COVER_SIDE * COVER_SIDE * 2;
pub const COVER_MAX: usize = COVER_SIDE * 3;
pub const COVER_MAX_BYTES: usize = COVER_MAX * COVER_MAX * 2;

/// The side a cover is sent at for device pixel ratio `k` (eighths): as an
/// application keeps assets at 1x and larger, it sends the one the ratio
/// needs (`surface.scale`, model.rs).
pub fn cover_side(k: i32) -> usize {
    ((COVER_SIDE as i32 * k.max(8) + 4) / 8).min(COVER_MAX as i32) as usize
}

/// Album `i`'s cover `side` pixels square, as RGB565 LE into `out`: at 1x
/// the stand-in's pixel asset (`cover`), larger drawn from the same design
/// (a diagonal blend between two colours with a lighter band across it),
/// smooth at that size.
pub fn cover_at(i: usize, side: usize, out: &mut [u8]) {
    if side == COVER_SIDE {
        let mut px = [0u8; COVER_BYTES];
        cover(i, &mut px);
        out[..COVER_BYTES].copy_from_slice(&px);
        return;
    }
    let hue = (i as u32 * 37) % 64;
    // Unsigned: a module links no panic for a signed overflow.
    let n = side.max(1) as u64;
    for y in 0..side {
        for x in 0..side {
            // Design coordinates (0 .. 64) in 1/256.
            let u = (x as u64 * 64 * 256 / n) as i32;
            let v = (y as u64 * 64 * 256 / n) as i32;
            let d = ((u + v) / 256) as u32;
            let band = (v - 40 * 256 + u / 4).unsigned_abs() < 6 * 256;
            let lift = if band { 10 } else { 0 };
            let r = ((hue / 2 + d / 8 + lift) & 31) as u16;
            let g = ((63 - hue / 2 - d / 6 + 2 * lift).min(63)) as u16;
            let b = ((8 + (i as u32 * 5) % 20 + d / 10 + lift).min(31)) as u16;
            let px = (r << 11) | (g << 5) | b;
            let o = (y * side + x) * 2;
            out[o..o + 2].copy_from_slice(&px.to_le_bytes());
        }
    }
}

/// Album `i`'s cover at 1x: a diagonal blend between two colours with a
/// lighter band across it, as RGB565 LE into `out`.
pub fn cover(i: usize, out: &mut [u8; COVER_BYTES]) {
    let hue = (i as u32 * 37) % 64;
    for y in 0..COVER_SIDE {
        for x in 0..COVER_SIDE {
            let d = (x + y) as u32; // 0 ..= 126
            let band = (y as i32 - 40 + (x as i32) / 4).unsigned_abs() < 6;
            let lift = if band { 10 } else { 0 };
            let r = ((hue / 2 + d / 8 + lift) & 31) as u16;
            let g = ((63 - hue / 2 - d / 6 + 2 * lift).min(63)) as u16;
            let b = ((8 + (i as u32 * 5) % 20 + d / 10 + lift).min(31)) as u16;
            let v = (r << 11) | (g << 5) | b;
            let o = (y * COVER_SIDE + x) * 2;
            out[o..o + 2].copy_from_slice(&v.to_le_bytes());
        }
    }
}

/// Put every album's cover in `images` for device pixel ratio `k`
/// (eighths), as a producer would send them.
pub fn covers(images: &mut Images, k: i32) {
    let side = cover_side(k);
    let mut px = [0u8; COVER_MAX_BYTES];
    for i in 0..ALBUM_COUNT {
        cover_at(i, side, &mut px);
        images.put(m::cover_key(i), side, side, 0, &px[..side * side * 2]);
    }
}

/// The stand-in application's state. Every album has the same tracks.
#[derive(Clone, Copy)]
pub struct Demo {
    /// The album whose tracks are shown, or -1 for the grid.
    pub open: i32,
    /// The album and track playing, or -1.
    pub album: i32,
    pub track: i32,
    pub playing: bool,
    pub section: u16,
    /// The game running, or -1.
    pub game: i32,
    /// How many albums the library has: the twelve, repeated as needed
    /// (lists past the stand-in's twelve exercise windowing). Past what a
    /// model holds it is sent as a window of `held` from album `window`,
    /// which the session's `model.want` sets.
    pub albums: usize,
    pub window: usize,
    pub held: usize,
}

impl Default for Demo {
    fn default() -> Demo {
        Demo {
            open: -1,
            album: -1,
            track: -1,
            playing: false,
            section: 0,
            game: -1,
            albums: ALBUM_COUNT,
            window: 0,
            held: MAX_ITEMS,
        }
    }
}

impl Demo {
    /// Publish the whole state into `md` and commit it.
    pub fn publish(&self, md: &mut Model) {
        // Album `a` past the twelve is named as album `a % 12`.
        md.clear();
        let mut status = [0u8; 16];
        let n = albums_text(self.albums, &mut status);
        md.set_text(m::STATUS, &status[..n]);
        for i in 0..SECTION_COUNT {
            md.set_item(m::SECTIONS, i, 0, SECTIONS.get(i));
        }
        md.set_int(m::SECTION, self.section as i32);
        md.set_int(
            m::SHELF,
            if self.section == 1 {
                m::SHELF_GAMES
            } else {
                m::SHELF_ALBUMS
            },
        );
        for i in 0..GAME_COUNT {
            md.set_item(m::GAMES, i, m::FIELD_TITLE, GAMES.get(i));
            md.set_item(m::GAMES, i, m::FIELD_SYSTEM, SYSTEMS.get(i));
        }
        // A library past what the model holds goes as a window of it.
        let held = self.held.min(md.max_items());
        let (first, held) = if self.albums > held {
            let first = self.window.min(self.albums - held);
            md.set_total(m::ALBUMS, self.albums);
            md.set_window(m::ALBUMS, first);
            (first, held)
        } else {
            (0, self.albums)
        };
        for slot in 0..held {
            let k = (first + slot) % ALBUM_COUNT;
            md.set_item(m::ALBUMS, slot, m::FIELD_TITLE, ALBUMS.get(k));
            md.set_item(m::ALBUMS, slot, m::FIELD_ARTIST, ARTISTS.get(k));
        }
        md.set_int(m::SELECTED, self.album);
        md.set_int(m::PLAYING, self.playing as i32);
        if self.album >= 0 {
            md.set_text(m::NOW_TITLE, TRACKS.get(self.track.max(0) as usize));
            md.set_text(
                m::NOW_ARTIST,
                ARTISTS.get(self.album as usize % ALBUM_COUNT),
            );
        }
        if self.game >= 0 {
            md.set_int(m::VIEW, m::VIEW_GAME);
            md.set_text(m::GAME_TITLE, GAMES.get(self.game as usize));
            md.set_int(m::VIDEO_W, VIDEO_W as i32);
            md.set_int(m::VIDEO_H, VIDEO_H as i32);
            md.set_int(m::TRACK, -1);
        } else if self.open >= 0 {
            let a = self.open as usize % ALBUM_COUNT;
            md.set_int(m::VIEW, m::VIEW_TRACKS);
            md.set_text(m::ALBUM_TITLE, ALBUMS.get(a));
            md.set_text(m::ALBUM_ARTIST, ARTISTS.get(a));
            for i in 0..TRACK_COUNT {
                md.set_item(m::TRACKS, i, m::FIELD_TITLE, TRACKS.get(i));
            }
            md.set_int(
                m::TRACK,
                if self.album == self.open {
                    self.track
                } else {
                    -1
                },
            );
        } else {
            md.set_int(m::VIEW, m::VIEW_GRID);
            md.set_int(m::TRACK, -1);
        }
        md.commit();
    }

    /// The session's `model.want`: hold `n` records of list `list` from
    /// record `first`. Returns whether the window changed.
    pub fn want(&mut self, list: u32, first: usize, n: usize) -> bool {
        if list != m::ALBUMS || self.albums <= self.held || (first, n) == (self.window, self.held) {
            return false;
        }
        (self.window, self.held) = (first, n);
        true
    }

    /// Act on a command. Returns whether the state changed.
    pub fn apply(&mut self, t: Target) -> bool {
        let before = (
            self.open,
            self.album,
            self.track,
            self.playing,
            self.section,
            self.game,
        );
        let arg = t.arg as i32;
        let n = TRACK_COUNT as i32;
        match t.verb {
            m::OPEN if (arg as usize) < self.albums => self.open = arg,
            m::BACK => self.open = -1,
            m::PLAY if self.open >= 0 && arg < n => {
                self.album = self.open;
                self.track = arg;
                self.playing = true;
            }
            m::SECTION_CMD if (arg as usize) < SECTION_COUNT => self.section = t.arg,
            m::TOGGLE if self.album >= 0 => self.playing = !self.playing,
            m::NEXT if self.album >= 0 => self.track = (self.track + 1) % n,
            m::LAUNCH if (arg as usize) < GAME_COUNT => {
                self.game = arg;
                self.playing = false;
            }
            m::EXIT => self.game = -1,
            m::PREV if self.album >= 0 => self.track = (self.track + n - 1) % n,
            _ => {}
        }
        before
            != (
                self.open,
                self.album,
                self.track,
                self.playing,
                self.section,
                self.game,
            )
    }
}

fluxor_rt::name_table!(
    VERB_NAMES = [
        b"", b"open", b"play", b"section", b"back", b"prev", b"toggle", b"next", b"launch",
        b"exit", b"gamepad", b"release", b"?",
    ]
);

/// The verb at `i` in `verb_name` order (1 open .. 7 next), or 0.
pub fn verb(i: usize) -> u32 {
    match i {
        1 => m::OPEN,
        2 => m::PLAY,
        3 => m::SECTION_CMD,
        4 => m::BACK,
        5 => m::PREV,
        6 => m::TOGGLE,
        7 => m::NEXT,
        8 => m::LAUNCH,
        9 => m::EXIT,
        10 => super::interact::GAMEPAD,
        _ => 0,
    }
}

/// A verb's name, for transcripts; empty for none.
pub fn verb_name(v: u32) -> &'static [u8] {
    let i = match v {
        0 => 0,
        m::OPEN => 1,
        m::PLAY => 2,
        m::SECTION_CMD => 3,
        m::BACK => 4,
        m::PREV => 5,
        m::TOGGLE => 6,
        m::NEXT => 7,
        m::LAUNCH => 8,
        m::EXIT => 9,
        super::interact::GAMEPAD => 10,
        super::interact::RELEASE => 11,
        _ => 12,
    };
    VERB_NAMES.get(i)
}

/// `"<n> albums"`, as the status line shows it.
fn albums_text(n: usize, out: &mut [u8; 16]) -> usize {
    let mut digits = [0u8; 10];
    let (mut k, mut v) = (0, n);
    loop {
        digits[k] = b'0' + (v % 10) as u8;
        k += 1;
        v /= 10;
        if v == 0 || k == digits.len() {
            break;
        }
    }
    let mut len = 0;
    while k > 0 {
        k -= 1;
        out[len] = digits[k];
        len += 1;
    }
    for &b in b" albums" {
        out[len] = b;
        len += 1;
    }
    len
}
