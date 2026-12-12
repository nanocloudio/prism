//! The document timeline: CSS Animations
//! and CSS Transitions on the Web Animations model, as the reference browser runs
//! them.
//!
//! Time is in-band. The session takes it on its `clock` input (a ticker
//! on monotonic time, a sink's stream time, or fixed values in a test);
//! the CLI steps it a frame at a time. `Timeline::now` is the document
//! timeline's current time in microseconds, 0 when the document was
//! taken; nothing here reads a clock.
//!
//! The compiler writes what a row times as a payload after its fields
//! (`document::M_TIME`, `Doc::timed`): records of
//!
//! ```text
//! T_ANIMS  [n u8], then n animations (`animation-name` order):
//!          [name u16][flags u8: direction (D_*) | fill (F_*) << 2 |
//!          paused << 4][duration ms][delay ms][iterations q,
//!          `i32::MAX` for infinite][easing][keys u8], then each keyframe,
//!          by offset: [offset q][row u8: rows after this one][easing]
//! T_TRANS  [n u8], then n transitions: [property u8 (P_*)][duration
//!          ms][delay ms][easing]
//! T_FUNCS  [n u8], then n transform functions: [kind u8 (TF_*)][args,
//!          `TF_ARGS[kind]` of them: lengths in `FX`, the rest q]
//! easing   [kind u8 (E_*)]: linear; cubic-bezier [x1 y1 x2 y2 q];
//!          steps [n u16][position u8 (S_*)]; linear() [n u8][input q
//!          output q each]
//! ```
//!
//! Numbers are i32 LE: `q` in 16.16 fixed point, times in whole ms. The
//! arithmetic is integer throughout (Thumb has no float runtime), with no
//! 64-bit division.
//!
//! A keyframe's row is a style row of its declarations the instance never
//! applies (its condition is false): the animation reads the properties
//! it sets. A row of `T_ANIMS` replaces the node's animations, of
//! `T_TRANS` its transitions, of `T_FUNCS` its `transform` as functions
//! (the underlying value an animation or a transition starts from).
//!
//! Animated properties (`P_*`): `opacity`, `transform`, `background-color`
//! and `color`, each interpolated as the reference browser interpolates it: numbers
//! linearly, colours premultiplied in sRGB, transforms function by
//! function (CSS Transforms 2 §10; the compiler refuses the lists that
//! would need a matrix decomposed). Values outside these classes are
//! refused by the compiler.
//!
//! State: a slot per running animation and per transitioned property of
//! a node, keyed by the node's place in the image and its template item.
//! A build marks the slots it reaches; the rest (elements gone, names or
//! properties no longer listed) are dropped when it ends. Several builds
//! at one time give the same values. `active` says whether anything shown
//! changes after `now`, so a session asks for frames only while it does.
#![allow(
    clippy::manual_clamp,
    reason = "`Ord::clamp` is outlined with its panic at opt level z, which a PIC module cannot link: the timeline's clamps"
)]

use super::document::*;
use super::draw::fixed::at_mut;
use super::draw::{floor_div, floor_rem, Arr, Rgba, Slice};
use super::layout::Size;

/// Whether this build runs animations (`profile::CAP_ANIMATIONS`): a
/// profile without folds this file away.
pub const ON: bool = super::tier::ACTIVE.has(super::profile::CAP_ANIMATIONS);
/// Animations and transitioned properties held at once.
pub const MAX_SLOTS: usize = if ON { 32 } else { 0 };
/// Boxes one build animates, whose areas a frame's damage covers.
pub const MAX_BOXES: usize = if ON { 32 } else { 0 };

/// Animated properties.
pub const P_OPACITY: usize = 0;
pub const P_TRANSFORM: usize = 1;
pub const P_BG: usize = 2;
pub const P_FG: usize = 3;
const PROPS: usize = 4;

/// The most functions a transform list holds, and their arguments.
pub const MAX_FUNCS: usize = 4;
const MAX_ARGS: usize = 12;

/// The values a node shows, as instance.rs has them: what a build reads
/// before animating and writes after.
#[derive(Clone, Copy)]
pub struct Shown {
    pub opacity: u8,
    pub bg: Rgba,
    pub fg: Rgba,
    /// `transform` as a matrix (`Effect::m`), when one is drawn.
    pub m: Option<[i32; 10]>,
    /// `transform` as a translation (`M_SHIFT`), when that is how the
    /// node's transforms are drawn (set by `animate`).
    pub shift: Option<[Size; 2]>,
}

/// An animated value: a number, a colour (straight RGBA, 0-255), or a
/// transform list (kinds `k`, arguments packed in `v`).
#[derive(Clone, Copy, PartialEq)]
pub struct Val {
    n: u8,
    k: Arr<u8, MAX_FUNCS>,
    v: Arr<i32, MAX_ARGS>,
}

const VAL0: Val = Val {
    n: 0,
    k: Arr([0; MAX_FUNCS]),
    v: Arr([0; MAX_ARGS]),
};

#[derive(Clone, Copy)]
struct Easing {
    kind: u8,
    n: u8,
    v: Arr<i32, { 2 * MAX_LINEAR }>,
}

const LINEAR: Easing = Easing {
    kind: E_LINEAR,
    n: 0,
    v: Arr([0; 2 * MAX_LINEAR]),
};

#[derive(Clone, Copy)]
struct Slot {
    key: u32,
    sub: u32,
    seen: bool,
    /// Animations: when it started (µs), and its local time while paused.
    start: i64,
    hold: Option<i64>,
    /// Transitions: the last after-change value, and the running one.
    end: Val,
    running: bool,
    from: Val,
    to: Val,
    rev: Val,
    /// Reversing shortening factor (q); duration and delay (ms).
    rsf: i32,
    dur: i32,
    delay: i32,
    easing: Easing,
}

const SLOT0: Slot = Slot {
    key: 0,
    sub: 0,
    seen: false,
    start: 0,
    hold: None,
    end: VAL0,
    running: false,
    from: VAL0,
    to: VAL0,
    rev: VAL0,
    rsf: ONE,
    dur: 0,
    delay: 0,
    easing: LINEAR,
};

/// A slot's `sub` for a transition (its property); an animation's is its
/// name and place in the list, with this bit.
const SUB_ANIM: u32 = 1 << 31;

#[derive(Clone, Copy)]
pub struct Timeline {
    /// The document timeline's current time, µs.
    pub now: i64,
    /// Something shown changes after `now`.
    pub active: bool,
    /// The tree nodes the last build animated (damage).
    pub boxes: [u16; MAX_BOXES],
    pub nboxes: usize,
    slots: Arr<Slot, MAX_SLOTS>,
    nslots: usize,
}

impl Timeline {
    pub const fn new() -> Timeline {
        Timeline {
            now: 0,
            active: false,
            boxes: [0; MAX_BOXES],
            nboxes: 0,
            slots: Arr([SLOT0; MAX_SLOTS]),
            nslots: 0,
        }
    }

    /// Before a build: nothing reached yet.
    pub fn begin(&mut self) {
        self.active = false;
        self.nboxes = 0;
        for s in &mut self.slots[..self.nslots] {
            s.seen = false;
        }
    }

    /// After a build: drop what it did not reach.
    pub fn end(&mut self) {
        let mut k = 0;
        for i in 0..self.nslots {
            if self.slots[i].seen {
                self.slots[k] = self.slots[i];
                k += 1;
            }
        }
        self.nslots = k;
    }

    /// Forget everything (a new document).
    pub fn reset(&mut self) {
        self.nslots = 0;
        self.nboxes = 0;
        self.active = false;
    }

    /// Note tree node `id` as animated this build.
    pub fn animated(&mut self, id: u16) {
        if let Some(b) = self.boxes.get_mut(self.nboxes) {
            *b = id;
            self.nboxes += 1;
        }
    }

    /// The slot for `key` and `sub`, made (`new` true) if there is none;
    /// `None` when every slot is taken.
    fn slot(&mut self, key: u32, sub: u32) -> Option<(usize, bool)> {
        let n = self.nslots;
        if let Some(i) = (0..n).find(|&i| self.slots[i].key == key && self.slots[i].sub == sub) {
            self.slots[i].seen = true;
            return Some((i, false));
        }
        if n >= self.slots.len() {
            return None;
        }
        self.slots[n] = Slot {
            key,
            sub,
            seen: true,
            start: self.now,
            ..SLOT0
        };
        self.nslots += 1;
        Some((n, true))
    }
}

impl Default for Timeline {
    fn default() -> Self {
        Self::new()
    }
}

// --- Payload ------------------------------------------------------------------

struct Rd<'a> {
    b: &'a [u8],
    n: usize,
}

impl Rd<'_> {
    fn u8(&mut self) -> u8 {
        let v = self.b.get(self.n).copied().unwrap_or(0);
        self.n += 1;
        v
    }

    fn u16(&mut self) -> u16 {
        u16::from_le_bytes([self.u8(), self.u8()])
    }

    fn i(&mut self) -> i32 {
        i32::from_le_bytes([self.u8(), self.u8(), self.u8(), self.u8()])
    }

    fn easing(&mut self) -> Easing {
        let mut e = LINEAR;
        e.kind = self.u8();
        match e.kind {
            E_BEZIER => {
                for v in &mut e.v[..4] {
                    *v = self.i();
                }
            }
            E_STEPS => {
                e.v[0] = self.u16() as i32;
                e.n = self.u8();
            }
            E_POINTS => {
                e.n = self.u8().min(MAX_LINEAR as u8);
                for v in &mut e.v[..2 * e.n as usize] {
                    *v = self.i();
                }
            }
            _ => e.kind = E_LINEAR,
        }
        e
    }

    /// A transform list, and whether its node draws its transforms as
    /// translations (`M_SHIFT`, the count's top bit).
    fn funcs(&mut self) -> (Val, bool) {
        let mut v = VAL0;
        let n = self.u8();
        let sh = n & 0x80 != 0;
        let n = (n & 0x7F) as usize;
        let mut a = 0;
        for i in 0..n {
            let kind = self.u8();
            let argc = TF_ARGS.get(kind as usize).copied().unwrap_or(0) as usize;
            for _ in 0..argc {
                let x = self.i();
                if a < MAX_ARGS {
                    v.v[a] = x;
                    a += 1;
                }
            }
            if i < MAX_FUNCS {
                v.k[i] = kind;
                v.n += 1;
            }
        }
        (v, sh)
    }

    fn done(&self) -> bool {
        self.n >= self.b.len()
    }
}

/// The record of type `tag` in a row's payload, its reader past the tag.
fn record(p: &[u8], tag: u8) -> Option<Rd<'_>> {
    let mut r = Rd { b: p, n: 0 };
    while !r.done() {
        let t = r.u8();
        let len = r.u16() as usize;
        if t == tag {
            return Some(Rd {
                b: p.get(r.n..r.n + len)?,
                n: 0,
            });
        }
        r.n += len;
    }
    None
}

// --- Numbers (16.16 fixed point) -------------------------------------------------

/// 1 in 16.16.
const ONE: i32 = 1 << 16;
/// An infinite iteration count, or an active duration with one.
const INF: i32 = i32::MAX;

/// `a * b` where one is 16.16 (the product in the other's unit).
fn mul(a: i32, b: i32) -> i32 {
    ((a as i64 * b as i64) >> 16)
        .max(-(INF as i64))
        .min(INF as i64) as i32
}

/// `n / d` in 16.16 (`n`, `d` > 0): its whole part, then the rest by
/// halving both until `d` fits 15 bits (u32 division only).
fn ratio(n: u32, d: u32) -> i32 {
    if d == 0 {
        return INF;
    }
    let whole = n / d;
    if whole >= 1 << 15 {
        return INF;
    }
    let (mut r, mut d) = (n % d, d);
    while d >= 1 << 15 {
        r >>= 1;
        d >>= 1;
    }
    ((whole << 16) + ((r << 16) / d.max(1))) as i32
}

/// `n / d` in 16.16, signed.
fn sratio(n: i32, d: i32) -> i32 {
    let q = ratio(n.unsigned_abs(), d.unsigned_abs());
    if (n < 0) != (d < 0) {
        -q
    } else {
        q
    }
}

/// `x / d` for `d` below 2^16, in 16-bit digits (no 64-bit division).
fn udiv(x: u64, d: u32) -> u64 {
    let (mut q, mut r) = (0u64, 0u32);
    for k in (0..4).rev() {
        let cur = r << 16 | (x >> (16 * k) & 0xFFFF) as u32;
        q |= ((cur / d) as u64) << (16 * k);
        r = cur % d;
    }
    q
}

/// µs as whole ms (towards zero), within i32.
fn ms(us: i64) -> i32 {
    let m = udiv(us.unsigned_abs(), 1000).min(INF as u64) as i32;
    if us < 0 {
        -m
    } else {
        m
    }
}

/// 16.16 to the nearest whole number (halves up).
fn round(v: i32) -> i32 {
    ((v as i64 + (ONE as i64 >> 1)) >> 16) as i32
}

/// π/2 in 16.16.
const HALF_PI: i32 = 102_944;

/// The Taylor series' factors, 1 / ((2k)(2k + 1)) and 1 / ((2k - 1)(2k))
/// for k from 1, in 2.30 (so no division runs).
const SIN_INV: [i64; 7] = taylor(1);
const COS_INV: [i64; 7] = taylor(0);

const fn taylor(odd: i64) -> [i64; 7] {
    let mut out = [0i64; 7];
    let mut k = 1;
    while k <= 7 {
        out[k as usize - 1] = (1 << 30) / ((2 * k - 1 + odd) * (2 * k + odd));
        k += 1;
    }
    out
}

/// `sin` and `cos` of `a` radians (16.16), from Taylor series about the
/// nearest quarter turn, in 2.30 within.
fn sincos(a: i32) -> (i32, i32) {
    let q = floor_div(a.saturating_add(HALF_PI >> 1), HALF_PI);
    let r = ((a - q * HALF_PI) as i64) << 14; // 2.30
    let m30 = |x: i64, y: i64| (x * y) >> 30;
    let r2 = m30(r, r);
    let (mut s, mut c, mut ts, mut tc) = (r, 1i64 << 30, r, 1i64 << 30);
    for k in 0..7 {
        ts = -m30(m30(ts, r2), SIN_INV[k]);
        tc = -m30(m30(tc, r2), COS_INV[k]);
        s += ts;
        c += tc;
    }
    let (s, c) = ((s >> 14) as i32, (c >> 14) as i32);
    match floor_rem(q, 4) {
        0 => (s, c),
        1 => (c, -s),
        2 => (-s, -c),
        _ => (-c, s),
    }
}

// --- Easing (CSS Easing 2) -------------------------------------------------------

impl Easing {
    /// The output progress for input `x` (16.16); `before` is Web
    /// Animations' before flag (steps at a boundary).
    fn at(&self, x: i32, before: bool) -> i32 {
        match self.kind {
            E_BEZIER => bezier(x, [self.v[0], self.v[1], self.v[2], self.v[3]]),
            E_STEPS => {
                let steps = self.v[0].max(1) as i64;
                let pos = self.n;
                let xs = x as i64 * steps;
                let mut cur = xs >> 16;
                if pos == S_START || pos == S_BOTH {
                    cur += 1;
                }
                if before && xs & 0xFFFF == 0 {
                    cur -= 1;
                }
                if x >= 0 && cur < 0 {
                    cur = 0;
                }
                let jumps = match pos {
                    S_BOTH => steps + 1,
                    S_NONE => steps - 1,
                    _ => steps,
                };
                if x <= ONE && cur > jumps {
                    cur = jumps;
                }
                if jumps > 0 {
                    sratio(cur as i32, jumps as i32)
                } else {
                    0
                }
            }
            E_POINTS => {
                let n = self.n as usize;
                if n < 2 {
                    return x;
                }
                let p = |i: usize| (self.v[2 * i], self.v[2 * i + 1]);
                // The segment `x` falls in (the first or last one past the
                // ends), the last of several points at one input.
                let mut i = 0;
                while i + 2 < n && p(i + 1).0 <= x {
                    i += 1;
                }
                let (a, b) = (p(i), p(i + 1));
                if b.0 == a.0 {
                    return b.1;
                }
                a.1 + mul(sratio(x - a.0, b.0 - a.0), b.1 - a.1)
            }
            _ => x,
        }
    }
}

/// `cubic-bezier()` at `x` in [0, 1] (the progress an animation or a
/// transition gives it): the curve's parameter for `x` by bisection, to a
/// 65,536th, then its output.
fn bezier(x: i32, p: [i32; 4]) -> i32 {
    let [x1, y1, x2, y2] = p;
    if (x1 == y1 && x2 == y2) || x <= 0 || x >= ONE {
        return x;
    }
    let cx = 3 * x1;
    let bx = 3 * (x2 - x1) - cx;
    let ax = ONE - cx - bx;
    let cy = 3 * y1;
    let by = 3 * (y2 - y1) - cy;
    let ay = ONE - cy - by;
    let sx = |t: i32| mul(mul(mul(ax, t) + bx, t) + cx, t);
    let sy = |t: i32| mul(mul(mul(ay, t) + by, t) + cy, t);
    let (mut lo, mut hi) = (0, ONE);
    while hi - lo > 1 {
        let mid = (lo + hi) >> 1;
        if sx(mid) < x {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    let t = if x - sx(lo) <= sx(hi) - x { lo } else { hi };
    sy(t)
}

// --- Timing (Web Animations 1 §4) ---------------------------------------------------

/// An animation's iteration progress (16.16) at local time `t` (ms) and
/// its before flag, or `None` when it has no effect; and whether it is in
/// its before or active phase (still changing). `iters` is 16.16, `INF`
/// for infinite.
fn progress(t: i32, dur: i32, delay: i32, iters: i32, flags: u8) -> (Option<(i32, bool)>, bool) {
    let dir = flags & 3;
    let fill = flags >> 2 & 3;
    let active_dur = if dur <= 0 || iters <= 0 {
        0
    } else if iters == INF {
        INF
    } else {
        mul(dur, iters)
    };
    let end = delay.saturating_add(active_dur).max(0);
    let before_end = delay.min(end).max(0);
    let after_start = delay.saturating_add(active_dur).min(end).max(0);
    // 0 before, 1 active, 2 after.
    let phase = if t < before_end {
        0
    } else if t >= after_start {
        2
    } else {
        1
    };
    let changing = phase < 2;
    let back = fill == F_BACKWARDS || fill == F_BOTH;
    let fwd = fill == F_FORWARDS || fill == F_BOTH;
    let active = match phase {
        0 if back => t.saturating_sub(delay).max(0),
        1 => t.saturating_sub(delay),
        2 if fwd => t.saturating_sub(delay).min(active_dur).max(0),
        _ => return (None, changing),
    };
    // The overall progress, as whole iterations and the simple progress.
    let (inf, whole, mut simple) = if dur <= 0 {
        if phase == 0 {
            (false, 0, 0)
        } else {
            (iters == INF, iters >> 16, iters & (ONE - 1))
        }
    } else {
        let w = active.checked_div(dur).unwrap_or(0);
        (false, w, ratio((active - w * dur) as u32, dur as u32))
    };
    if inf {
        simple = 0;
    }
    if simple == 0 && phase > 0 && active == active_dur && iters != 0 {
        simple = ONE;
    }
    let cur = if (phase == 2 && iters == INF) || inf {
        None
    } else if simple == ONE {
        Some(whole - 1)
    } else {
        Some(whole)
    };
    let odd = |d: Option<i32>| d.is_some_and(|d| d & 1 == 1);
    let forwards = match dir {
        D_REVERSE => false,
        D_ALTERNATE => !odd(cur),
        D_ALTERNATE_REVERSE => odd(cur),
        _ => true,
    };
    let directed = if forwards { simple } else { ONE - simple };
    let before = if forwards { phase == 0 } else { phase == 2 };
    (Some((directed, before)), changing)
}

// --- Values -----------------------------------------------------------------------------

fn num(v: i32) -> Val {
    let mut x = VAL0;
    x.v[0] = v;
    x
}

fn rgba(c: Rgba) -> Val {
    let mut x = VAL0;
    x.v[..4].copy_from_slice(&[
        (c.0 as i32) << 16,
        (c.1 as i32) << 16,
        (c.2 as i32) << 16,
        (c.3 as i32) << 16,
    ]);
    x
}

fn byte(v: i32) -> u8 {
    round(v).max(0).min(255) as u8
}

fn to_rgba(v: &Val) -> Rgba {
    Rgba(byte(v.v[0]), byte(v.v[1]), byte(v.v[2]), byte(v.v[3]))
}

/// The identity function of `kind`'s arguments, into `out`.
fn identity(kind: u8, out: &mut [i32]) {
    out.fill(0);
    match kind {
        TF_SCALE => out.fill(ONE),
        TF_MATRIX => {
            *at_mut(out, 0) = ONE;
            *at_mut(out, 3) = ONE;
        }
        _ => {}
    }
}

/// `a` to `b` at `p` (16.16), property `prop`.
fn lerp(prop: usize, a: &Val, b: &Val, p: i32) -> Val {
    let l = |x: i32, y: i32| x.saturating_add(mul(y.saturating_sub(x), p));
    let mut out = *a;
    match prop {
        P_BG | P_FG => {
            // Premultiplied, then straight again (CSS Color 4 §12.3), the
            // alphas as fractions.
            let (fa, fb) = (a.v[3] / 255, b.v[3] / 255);
            let al = l(fa, fb).max(0).min(ONE);
            for k in 0..3 {
                let pa = mul(a.v[k], fa);
                let pb = mul(b.v[k], fb);
                out.v[k] = if al > 0 {
                    sratio(l(pa, pb).max(0), al).max(0).min(255 << 16)
                } else {
                    0
                };
            }
            out.v[3] = al * 255;
        }
        P_TRANSFORM => {
            // `none` takes the other list's identity functions.
            let (mut a, mut b) = (*a, *b);
            if a.n == 0 {
                a = identity_of(&b);
            }
            if b.n == 0 {
                b = identity_of(&a);
            }
            if a.k[..a.n as usize] != b.k[..b.n as usize] || a.n != b.n {
                // The compiler refuses these; discrete, as a last resort.
                return if p < ONE / 2 { a } else { b };
            }
            out = a;
            for k in 0..MAX_ARGS {
                out.v[k] = l(a.v[k], b.v[k]);
            }
        }
        _ => out.v[0] = l(a.v[0], b.v[0]),
    }
    out
}

fn identity_of(v: &Val) -> Val {
    let mut out = *v;
    let mut a = 0;
    for &k in &v.k[..v.n as usize] {
        let n = Slice(&TF_ARGS)[k as usize] as usize;
        identity(k, &mut out.v[a..a + n]);
        a += n;
    }
    out
}

/// A transform list as `Effect::m`, composed as the compiler composes one
/// (the linear part and percentages in 16.16, lengths in `FX`).
fn matrix(v: &Val) -> [i32; 10] {
    let mut l = [ONE, 0, 0, ONE];
    let mut t = [[0i32; 3]; 2];
    let mut a = 0;
    for &kind in &v.k[..v.n as usize] {
        let g = |i: usize| v.v[a + i];
        let mut m = [ONE, 0, 0, ONE];
        let mut mt = [[0i32; 3]; 2];
        match kind {
            TF_TRANSLATE => {
                mt[0] = [g(0), g(1), 0];
                mt[1] = [g(2), 0, g(3)];
            }
            TF_SCALE => {
                m[0] = g(0);
                m[3] = g(1);
            }
            TF_ROTATE => {
                let (s, c) = sincos(g(0));
                m = [c, s, -s, c];
            }
            TF_SKEW => {
                let tan = |x: i32| {
                    let (s, c) = sincos(x);
                    sratio(s, c)
                };
                m[2] = tan(g(0));
                m[1] = tan(g(1));
            }
            _ => {
                m = [g(0), g(1), g(2), g(3)];
                mt[0][0] = g(4);
                mt[1][0] = g(5);
            }
        }
        a += Slice(&TF_ARGS)[kind as usize] as usize;
        for k in 0..3 {
            let (x, y) = (mt[0][k], mt[1][k]);
            t[0][k] += mul(l[0], x) + mul(l[2], y);
            t[1][k] += mul(l[1], x) + mul(l[3], y);
        }
        l = [
            mul(l[0], m[0]) + mul(l[2], m[1]),
            mul(l[1], m[0]) + mul(l[3], m[1]),
            mul(l[0], m[2]) + mul(l[2], m[3]),
            mul(l[1], m[2]) + mul(l[3], m[3]),
        ];
    }
    [
        l[0], l[1], l[2], l[3], t[0][0], t[0][1], t[0][2], t[1][0], t[1][1], t[1][2],
    ]
}

/// A list of translations alone as `M_SHIFT`'s offsets.
fn shift(v: &Val) -> [Size; 2] {
    let (mut px, mut pc) = ([0i32; 2], [0i32; 2]);
    let mut a = 0;
    for &kind in &v.k[..v.n as usize] {
        if kind == TF_TRANSLATE {
            px[0] += v.v[a];
            pc[0] += v.v[a + 1];
            px[1] += v.v[a + 2];
            pc[1] += v.v[a + 3];
        }
        a += Slice(&TF_ARGS)[kind as usize] as usize;
    }
    let z = |k: usize| {
        if pc[k] != 0 {
            Size::pct(round(mul(pc[k], 10_000 << 16)))
        } else {
            Size::px(px[k])
        }
    };
    [z(0), z(1)]
}

// --- Animating a node ----------------------------------------------------------------------

/// The value keyframe row `row` gives property `prop`, if it sets it.
fn key_value(doc: &Doc, row: usize, prop: usize) -> Option<Val> {
    let (_, s) = doc.row(row);
    match prop {
        P_OPACITY if s.mask & M_EFFECT != 0 && s.fx.set & EF_OPACITY != 0 => {
            Some(num((s.fx.opacity as i32) << 16))
        }
        P_BG if s.mask & M_BG != 0 => Some(rgba(Rgba(s.bg[0], s.bg[1], s.bg[2], s.bg[3]))),
        P_FG if s.mask & M_FG != 0 => Some(rgba(Rgba(s.fg[0], s.fg[1], s.fg[2], s.fg[3]))),
        P_TRANSFORM => record(doc.timed(row), T_FUNCS).map(|mut r| r.funcs().0),
        _ => None,
    }
}

/// Animate node `key` (its place in the image and its item): `rows` are
/// the row-list indices of its timed rows that applied, in order; `shown`
/// is what it shows without them and becomes what it shows with them.
/// Whether it has animations or transitions.
pub fn animate(doc: &Doc, tl: &mut Timeline, key: u32, rows: &[u16], shown: &mut Shown) -> bool {
    if !ON {
        return false;
    }
    // The underlying values, and the rows naming the node's animations
    // and transitions (the last of each applies).
    let mut cur = Arr([
        num((shown.opacity as i32) << 16),
        VAL0,
        rgba(shown.bg),
        rgba(shown.fg),
    ]);
    let (mut anims, mut trans, mut sh) = (None, None, false);
    for &r in rows {
        let p = doc.timed(r as usize);
        if let Some(mut f) = record(p, T_FUNCS) {
            (cur[P_TRANSFORM], sh) = f.funcs();
        }
        if record(p, T_ANIMS).is_some() {
            anims = Some(r);
        }
        if record(p, T_TRANS).is_some() {
            trans = Some(r);
        }
    }
    let base = cur;
    let now = tl.now;
    // The properties an animation or a running transition set.
    let mut touched = Arr([false; PROPS]);
    if let Some(r) = anims {
        let mut a = record(doc.timed(r as usize), T_ANIMS).unwrap_or(Rd { b: &[], n: 0 });
        let n = a.u8();
        for i in 0..n {
            let name = a.u16();
            let flags = a.u8();
            let (dur, delay, iters) = (a.i(), a.i(), a.i());
            let ease = a.easing();
            let nk = (a.u8() as usize).min(MAX_KEYS);
            let mut keys = Arr([(0i32, 0usize, LINEAR); MAX_KEYS]);
            for k in keys.iter_mut().take(nk) {
                *k = (a.i(), r as usize + a.u8() as usize, a.easing());
            }
            let Some((s, _)) = tl.slot(key, SUB_ANIM | (name as u32) << 8 | i as u32) else {
                continue;
            };
            let paused = flags & 16 != 0;
            let sl = &mut tl.slots[s];
            if paused && sl.hold.is_none() {
                sl.hold = Some(now - sl.start);
            } else if !paused {
                if let Some(h) = sl.hold.take() {
                    sl.start = now - h;
                }
            }
            let local = ms(sl.hold.unwrap_or(now - sl.start));
            let (at, changing) = progress(local, dur, delay, iters, flags);
            tl.active |= changing && !paused;
            let Some((p, before)) = at else { continue };
            for (prop, c) in cur.iter_mut().enumerate() {
                // This property's keyframes, with the underlying value at
                // 0% and 100% where none sets it.
                let mut ks = Arr([(0i32, VAL0, LINEAR); MAX_KEYS + 2]);
                let mut m = 0;
                for &(off, row, e) in &keys[..nk] {
                    if let Some(v) = key_value(doc, row, prop) {
                        if m == 0 && off > 0 {
                            ks[0] = (0, base[prop], ease);
                            m = 1;
                        }
                        ks[m] = (off, v, e);
                        m += 1;
                    }
                }
                if m == 0 {
                    continue;
                }
                if ks[m - 1].0 < ONE {
                    ks[m] = (ONE, base[prop], ease);
                    m += 1;
                }
                // The interval `p` falls in (Web Animations 1 §5.3.4).
                let v = if p >= ONE && m > 1 && ks[m - 2].0 >= ONE {
                    ks[m - 1].1
                } else {
                    let mut s = 0;
                    for (j, k) in ks[..m].iter().enumerate() {
                        if k.0 <= p && k.0 < ONE {
                            s = j;
                        }
                    }
                    if s + 1 >= m {
                        ks[s].1
                    } else {
                        let (a, b) = (&ks[s], &ks[s + 1]);
                        let span = b.0 - a.0;
                        let lp = if span > 0 { sratio(p - a.0, span) } else { ONE };
                        lerp(prop, &a.1, &b.1, a.2.at(lp, before))
                    }
                };
                *c = v;
                touched[prop] = true;
            }
        }
    }
    if let Some(r) = trans {
        let mut t = record(doc.timed(r as usize), T_TRANS).unwrap_or(Rd { b: &[], n: 0 });
        let n = t.u8();
        for _ in 0..n {
            let prop = (t.u8() as usize).min(PROPS - 1);
            let (dur, delay) = (t.i(), t.i());
            let ease = t.easing();
            let Some((s, new)) = tl.slot(key, prop as u32) else {
                continue;
            };
            let v = cur[prop];
            let sl = &mut tl.slots[s];
            if new {
                sl.end = v;
                continue;
            }
            // Where the running transition is now.
            let shown_now = |sl: &Slot| -> (Val, i32, bool) {
                let local = ms(now - sl.start);
                if local < sl.delay {
                    return (sl.from, 0, true);
                }
                let x = if sl.dur > 0 {
                    sratio(local - sl.delay, sl.dur)
                } else {
                    ONE
                };
                if x >= ONE {
                    return (sl.to, ONE, false);
                }
                let y = sl.easing.at(x, false);
                (lerp(prop, &sl.from, &sl.to, y), y, true)
            };
            if sl.running {
                let (_, _, still) = shown_now(sl);
                sl.running = still;
            }
            if v != sl.end {
                let (now_v, portion, _) = if sl.running {
                    shown_now(sl)
                } else {
                    (sl.end, ONE, false)
                };
                let reversing = sl.running && v == sl.rev;
                let (rsf, rev) = if reversing {
                    let f = (mul(portion, sl.rsf) + ONE - sl.rsf).max(0).min(ONE);
                    (f, sl.end)
                } else {
                    (ONE, now_v)
                };
                sl.from = now_v;
                sl.to = v;
                sl.rev = rev;
                sl.rsf = rsf;
                sl.dur = mul(dur.max(0), rsf);
                sl.delay = if delay < 0 { mul(delay, rsf) } else { delay };
                sl.easing = ease;
                sl.start = now;
                sl.running = sl.dur.saturating_add(sl.delay) > 0 && now_v != v;
                sl.end = v;
            }
            if sl.running {
                let (val, _, still) = shown_now(sl);
                sl.running = still;
                if still {
                    cur[prop] = val;
                    touched[prop] = true;
                    tl.active = true;
                }
            }
        }
    }
    if anims.is_none() && trans.is_none() {
        return false;
    }
    shown.opacity = byte(cur[P_OPACITY].v[0]);
    shown.bg = to_rgba(&cur[P_BG]);
    shown.fg = to_rgba(&cur[P_FG]);
    let tf = &cur[P_TRANSFORM];
    if touched[P_TRANSFORM] {
        if sh {
            shown.shift = Some(shift(tf));
        } else {
            shown.m = Some(if tf.n != 0 { matrix(tf) } else { EFFECT0.m });
        }
    }
    true
}

// --- SMIL (SVG Animations) --------------------------------------------------
//
// A picture's program may end with animated slots (`document::VS_SMIL`):
// SVG's `animate`, `set`, `animateTransform` and `animateMotion`, timed
// on the document timeline as the reference browser's `SMILTimedElement` times them.
// The compiler resolves SMIL's timing and values to one interval and a
// key table per slot; the session patches the record a slot names as it
// copies it (`video_draw.rs`). `[n u8]`, then n slots:
//
// ```text
// [record u32][field u8][kind u8][flags u8][keys u8][comps u8]
// [begin ms][simple duration ms, 0 indefinite][active end ms]
// kind SK_* past SK_BYTES: [L a b c d q, e f fx][R a b c d 8.24, e f q]
// flags & SF_FREEZE: [the frozen value: comps q]
// flags & SF_ACC: [what each repeat adds: comps q]
// keys x [simple time q][comps q]
// calc SC_SPLINE: (keys - 1) x [x1 y1 x2 y2 q]
// ```
//
// A slot applies from its begin to its active end (and on, frozen),
// else the record keeps the value compiled in; slots for one record
// apply in priority order, so the last that applies wins. Kinds up to
// `SK_BYTES` write their comps as bytes at `field` (a colour, an alpha);
// the others a transform (`field`, 24 bytes) L·A·R, A the function the
// comps give.

/// Patch record `d`, at `rec` in its program, from the slots of `tab`
/// that name it, at `now` (µs).
pub fn smil(tab: &[u8], rec: usize, d: &mut [u8], now: i64) {
    if !ON {
        return;
    }
    let t = ms(now);
    let q = |o: usize| Rd { b: tab, n: o }.i();
    let mut r = Rd { b: tab, n: 1 };
    for _ in 0..tab.first().copied().unwrap_or(0) {
        let at = r.i() as usize;
        let field = r.u8() as usize;
        let kind = r.u8();
        let flags = r.u8();
        let nk = r.u8() as usize;
        let nc = (r.u8() as usize).min(4);
        let (begin, dur, end) = (r.i(), r.i(), r.i());
        let lr = r.n;
        if kind > SK_BYTES {
            r.n += 48;
        }
        let after = r.n;
        if flags & SF_FREEZE != 0 {
            r.n += 4 * nc;
        }
        let acc = r.n;
        if flags & SF_ACC != 0 {
            r.n += 4 * nc;
        }
        let keys = r.n;
        let stride = 4 * (1 + nc);
        r.n += nk * stride;
        let spl = r.n;
        if flags & 3 == SC_SPLINE {
            r.n += 16 * nk.saturating_sub(1);
        }
        if at != rec || nk == 0 || t < begin || (t >= end && flags & SF_FREEZE == 0) {
            continue;
        }
        let mut v = [0i32; 4];
        if t >= end {
            for (c, x) in at_mut(&mut v, ..nc).iter_mut().enumerate() {
                *x = q(after + 4 * c);
            }
        } else {
            let u = t - begin;
            let iter = u.checked_div(dur).unwrap_or(0);
            let s = ratio((u - iter * dur) as u32, dur as u32);
            let s = if dur > 0 { s } else { 0 };
            let kt = |k: usize| q(keys + k * stride);
            let mut k = 0;
            while k + 1 < nk && kt(k + 1) <= s {
                k += 1;
            }
            let mut p = 0;
            let k1 = (k + 1).min(nk - 1);
            if flags & 3 != 0 && k1 > k && kt(k1) > kt(k) {
                p = sratio(s - kt(k), kt(k1) - kt(k));
                if flags & 3 == SC_SPLINE {
                    let o = spl + 16 * k;
                    p = bezier(p, [q(o), q(o + 4), q(o + 8), q(o + 12)]);
                }
            }
            for (c, x) in at_mut(&mut v, ..nc).iter_mut().enumerate() {
                let (a, b) = (
                    q(keys + k * stride + 4 + 4 * c),
                    q(keys + k1 * stride + 4 + 4 * c),
                );
                let step = if flags & SF_ACC != 0 {
                    q(acc + 4 * c)
                } else {
                    0
                };
                *x = a
                    .saturating_add(mul(b.saturating_sub(a), p))
                    .saturating_add(step.saturating_mul(iter));
            }
        }
        if kind <= SK_BYTES {
            for (c, x) in v[..nc].iter().enumerate() {
                if let Some(b) = d.get_mut(field + c) {
                    *b = byte(*x);
                }
            }
            continue;
        }
        // A: the transform function the comps give.
        let (s, c) = sincos(if kind == SK_MOTION { v[2] } else { v[0] });
        let tan = sratio(s, c);
        let a = match kind {
            SK_TRANSLATE => [ONE, 0, 0, ONE, v[0], v[1]],
            SK_SCALE => [v[0], 0, 0, v[1], 0, 0],
            SK_ROTATE => [
                c,
                s,
                -s,
                c,
                v[1] - mul(c, v[1]) + mul(s, v[2]),
                v[2] - mul(s, v[1]) - mul(c, v[2]),
            ],
            SK_SKEW_X => [ONE, 0, tan, ONE, 0, 0],
            SK_SKEW_Y => [ONE, tan, 0, ONE, 0, 0],
            _ => [c, s, -s, c, v[0], v[1]],
        };
        // L·(A·R): R in 8.24 and user units, A·R the same, L in fx.
        let m = |o: usize| q(lr + 4 * o) as i64;
        let a = [
            a[0] as i64,
            a[1] as i64,
            a[2] as i64,
            a[3] as i64,
            a[4] as i64,
            a[5] as i64,
        ];
        let x = [
            (a[0] * m(6) + a[2] * m(7)) >> 16,
            (a[1] * m(6) + a[3] * m(7)) >> 16,
            (a[0] * m(8) + a[2] * m(9)) >> 16,
            (a[1] * m(8) + a[3] * m(9)) >> 16,
            ((a[0] * m(10) + a[2] * m(11)) >> 16) + a[4],
            ((a[1] * m(10) + a[3] * m(11)) >> 16) + a[5],
        ];
        let lin = |i: usize, j: usize| (m(i) * x[j] + m(i + 2) * x[j + 1] + (1 << 23)) >> 24;
        let pos = |i: usize| ((m(i) * x[4] + m(i + 2) * x[5] + (1 << 31)) >> 32) + m(i + 4);
        let out = [lin(0, 0), lin(1, 0), lin(0, 2), lin(1, 2), pos(0), pos(1)];
        for (k, w) in out.into_iter().enumerate() {
            if let Some(b) = d.get_mut(field + 4 * k..field + 4 * k + 4) {
                b.copy_from_slice(&(w as i32).to_le_bytes());
            }
        }
    }
}
