//! CSS Animations 1 and CSS Transitions 1, compiled
//! for the document timeline that `anim.rs` in `modules/common` runs.
//!
//! `@keyframes` rules are kept by name (the last of a name wins). An
//! element's `animation` and `transition` longhands and shorthands are
//! cascaded over its rules: a rule setting any of them gets the whole of
//! each list as it stands with that rule applied (the rules under no
//! condition before it, then it), written in its row's timing payload
//! (`document::M_TIME`), so the instance takes the last row that applies.
//! A rule after one under a condition must set a list whole (its
//! shorthand), or the lists would mix in ways one row cannot say.
//!
//! Each keyframe of an animation an element runs becomes a style row of
//! the element, after the row naming it, under a condition that never
//! holds: its declarations, applied as the element's own would be (and
//! refused where they would be), read by the animation as it runs.
//!
//! Animated, as the reference browser animates them: `opacity`, `transform`,
//! `background-color` and `color` (the paint class, `profile::ANIM_PAINT`).
//! A transform list is kept as its functions' primitives so it is
//! interpolated function by function; lists that would need a matrix
//! decomposed (different functions, `matrix()` that changes) are
//! refused. Refused too: other properties in keyframes or transition
//! lists, `transition: all` over properties of other classes that change
//! under a condition, `color` on a box whose descendants inherit it,
//! animations on `body` (its background is the canvas's) and inline
//! boxes, and a profile without the `animations` capability.

use super::*;

/// `@keyframes` rules, and keyframe blocks over all of them.
const MAX_KF: usize = 16;
const MAX_BLOCKS: usize = 96;
/// Payload bytes over all rows, payloads, and the longest one.
const PAY_BYTES: usize = 16 * 1024;
const MAX_PAY: usize = 256;
pub const PAY_MAX: usize = 512;
/// Animations or transitions one list names.
const MAX_LIST: usize = 4;
/// Functions an animated transform lists (the runtime's `MAX_FUNCS`).
const MAX_FUNCS: usize = 4;

#[derive(Clone, Copy, Default)]
struct Kf {
    name: Span,
    first: u16,
    n: u16,
}

#[derive(Clone, Copy, Default)]
struct Block {
    off: f32,
    decl: u16,
    ndecl: u16,
}

/// The compiler's animation state; zeroed with the compiler.
pub struct Anims {
    kfs: crate::document::fixed::Arr<Kf, MAX_KF>,
    nkf: usize,
    blocks: crate::document::fixed::Arr<Block, MAX_BLOCKS>,
    nblocks: usize,
    pay: crate::document::fixed::Arr<u8, PAY_BYTES>,
    len: usize,
    at: crate::document::fixed::Arr<(u16, u16), MAX_PAY>,
    n: usize,
    /// The element whose transforms are drawn as matrices because one it
    /// animates is not a translation (`declaration` reads it), or NO.
    pub matrix: u16,
}

impl Anims {
    pub fn reset(&mut self) {
        self.nkf = 0;
        self.nblocks = 0;
        self.len = 0;
        self.n = 0;
        self.matrix = NO;
    }

    /// Payload `k`'s bytes.
    pub fn payload(&self, k: u16) -> &[u8] {
        match self.at.get(k as usize) {
            Some(&(o, l)) if (k as usize) < self.n => &self.pay[o as usize..(o + l) as usize],
            _ => &[],
        }
    }
}

/// The `animation` (`tr` false) or `transition` longhand `p`'s place in
/// its lists' order. (A match, not a table of names: a module holds no
/// pointers.)
fn longhand(p: &[u8], tr: bool) -> Option<usize> {
    if tr {
        return Some(match as_word(p) {
            "transition-property" => 0,
            "transition-duration" => 1,
            "transition-timing-function" => 2,
            "transition-delay" => 3,
            "transition-behavior" => 4,
            _ => return None,
        });
    }
    Some(match as_word(p) {
        "animation-name" => 0,
        "animation-duration" => 1,
        "animation-timing-function" => 2,
        "animation-iteration-count" => 3,
        "animation-direction" => 4,
        "animation-fill-mode" => 5,
        "animation-delay" => 6,
        "animation-play-state" => 7,
        _ => return None,
    })
}

/// Whether `p` is an animation or transition property (the instance's).
pub fn timing_property(p: &[u8]) -> bool {
    p == b"animation"
        || p == b"transition"
        || longhand(p, false).is_some()
        || longhand(p, true).is_some()
}

/// A longhand's value as cascaded: its declaration's value, and whether
/// it came by its shorthand.
#[derive(Clone, Copy)]
struct Src {
    val: Span,
    short: bool,
    pos: u32,
}

const NO_SRC: Option<Src> = None;

#[derive(Clone, Copy)]
struct Ease {
    kind: u8,
    n: u8,
    v: [f32; 2 * MAX_LINEAR],
}

const EASE: Ease = Ease {
    kind: E_BEZIER,
    n: 0,
    v: [
        0.25, 0.1, 0.25, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0,
    ],
};

/// One animation of a list.
#[derive(Clone, Copy)]
struct Item {
    /// Where its name is (an address in the compiler's memory, and its
    /// length), or `none`.
    name: Option<(usize, usize)>,
    dur: f32,
    delay: f32,
    iters: f32,
    dir: u8,
    fill: u8,
    paused: bool,
    ease: Ease,
}

const ITEM0: Item = Item {
    name: None,
    dur: 0.0,
    delay: 0.0,
    iters: 1.0,
    dir: D_NORMAL,
    fill: F_NONE,
    paused: false,
    ease: EASE,
};

/// Which properties animate (`anim::P_*` bits, the paint class), `ALL` for
/// a transition of `all`.
const B_OPACITY: u8 = 1;
const B_TRANSFORM: u8 = 2;
const B_BG: u8 = 4;
const B_FG: u8 = 8;
const B_ALL: u8 = 16;

fn prop_bit(p: &[u8]) -> Option<u8> {
    Some(match as_word(p) {
        "opacity" => B_OPACITY,
        "transform" => B_TRANSFORM,
        "background-color" => B_BG,
        "color" => B_FG,
        "all" => B_ALL,
        _ => return None,
    })
}

/// What an element's rules animate.
#[derive(Clone, Copy)]
pub struct Plan {
    props: u8,
    /// Its transforms are drawn as translations (`M_SHIFT`).
    shift: bool,
}

pub const PLAN0: Plan = Plan {
    props: 0,
    shift: true,
};

// --- Values ---------------------------------------------------------------------

/// A number, as CSS writes it (no exponent).
fn number(v: &[u8]) -> Option<f32> {
    let (neg, t) = match v.strip_prefix(b"-") {
        Some(r) => (true, r),
        None => (false, v.strip_prefix(b"+").unwrap_or(v)),
    };
    let (mut m, mut scale, mut dot, mut digits) = (0.0f64, 1.0f64, false, 0);
    for &c in t {
        match c {
            b'.' if !dot => dot = true,
            b'0'..=b'9' => {
                m = m * 10.0 + (c - b'0') as f64;
                if dot {
                    scale *= 10.0;
                }
                digits += 1;
            }
            _ => return None,
        }
    }
    if digits == 0 || digits > 15 {
        return None;
    }
    let f = (m / scale) as f32;
    Some(if neg { -f } else { f })
}

/// A `<time>` in ms.
fn time(v: &[u8]) -> Option<f32> {
    if let Some(n) = v.strip_suffix(b"ms") {
        return number(n);
    }
    let n = v.strip_suffix(b"s")?;
    number(n).map(|s| (s as f64 * 1000.0) as f32)
}

/// Split `v` at top-level commas: item `k` of them, cycled (CSS's
/// repeated lists), and how many there are.
fn item(v: &[u8], k: usize) -> (&[u8], usize) {
    let mut n = 0;
    let (mut depth, mut start) = (0, 0);
    let mut found = fixed::at(v, ..0);
    let mut all = [(0usize, 0usize); 16];
    for (i, &c) in v.iter().chain(core::iter::once(&b',')).enumerate() {
        match c {
            b'(' => depth += 1,
            b')' => depth -= 1,
            b',' if depth == 0 => {
                if n < all.len() {
                    all[n] = (start, i);
                }
                n += 1;
                start = i + 1;
            }
            _ => {}
        }
    }
    if n > 0 {
        let (a, b) = all[k.checked_rem(n).unwrap_or(0).min(all.len() - 1)];
        found = trim(fixed::at(v, a..b));
    }
    (found, n)
}

/// The next space-separated token of `v` at `*i`, a function whole.
fn token<'a>(v: &'a [u8], i: &mut usize) -> Option<&'a [u8]> {
    while *i < v.len() && is_space(v[*i]) {
        *i += 1;
    }
    if *i >= v.len() {
        return None;
    }
    let s = *i;
    let mut depth = 0;
    while *i < v.len() && (depth > 0 || !is_space(v[*i])) {
        match v[*i] {
            b'(' => depth += 1,
            b')' => depth -= 1,
            _ => {}
        }
        *i += 1;
    }
    Some(fixed::at(v, s..*i))
}

/// The arguments of function `name` in `v`, if `v` is a call of it.
fn call<'a>(v: &'a [u8], name: &[u8]) -> Option<&'a [u8]> {
    let open = name.len();
    if v.len() < open + 2
        || !(*fixed::at(v, ..open)).eq_ignore_ascii_case(name)
        || (*fixed::at(v, open)) != b'('
        || v[v.len() - 1] != b')'
    {
        return None;
    }
    Some(fixed::at(v, open + 1..v.len() - 1))
}

/// An `<easing-function>` (CSS Easing 2), one token.
fn easing(v: &[u8]) -> Option<Ease> {
    let bez = |a: [f32; 4]| {
        let mut e = EASE;
        e.v[..4].copy_from_slice(&a);
        e
    };
    let steps = |n: f32, pos: u8| Ease {
        kind: E_STEPS,
        n: pos,
        v: {
            let mut v = [0.0; 2 * MAX_LINEAR];
            v[0] = n;
            v
        },
    };
    let lower = |k: &[u8]| v.eq_ignore_ascii_case(k);
    Some(if lower(b"linear") {
        Ease {
            kind: E_LINEAR,
            ..EASE
        }
    } else if lower(b"ease") {
        EASE
    } else if lower(b"ease-in") {
        bez([0.42, 0.0, 1.0, 1.0])
    } else if lower(b"ease-out") {
        bez([0.0, 0.0, 0.58, 1.0])
    } else if lower(b"ease-in-out") {
        bez([0.42, 0.0, 0.58, 1.0])
    } else if lower(b"step-start") {
        steps(1.0, S_START)
    } else if lower(b"step-end") {
        steps(1.0, S_END)
    } else if let Some(a) = call(v, b"cubic-bezier") {
        let mut p = [0.0f32; 4];
        let mut n = 0;
        for t in a.split(|&c| c == b',') {
            if n == 4 {
                return None;
            }
            p[n] = number(trim(t))?;
            n += 1;
        }
        if n != 4 || !(0.0..=1.0).contains(&p[0]) || !(0.0..=1.0).contains(&p[2]) {
            return None;
        }
        bez(p)
    } else if let Some(a) = call(v, b"steps") {
        let (n, pos) = match a.iter().position(|&c| c == b',') {
            Some(k) => (trim(fixed::at(a, ..k)), trim(fixed::at(a, k + 1..))),
            None => (trim(a), &b"end"[..]),
        };
        let n = int(n)?;
        let pos = match as_word(pos) {
            "jump-start" | "start" => S_START,
            "jump-end" | "end" => S_END,
            "jump-both" => S_BOTH,
            "jump-none" => S_NONE,
            _ => return None,
        };
        if n < 1 || (pos == S_NONE && n < 2) || n > 0xFFFF {
            return None;
        }
        steps(n as f32, pos)
    } else if let Some(a) = call(v, b"linear") {
        linear_fn(a)?
    } else {
        return None;
    })
}

/// `linear()`'s stops (CSS Easing 2 §2.2.1), their inputs filled in.
fn linear_fn(a: &[u8]) -> Option<Ease> {
    // Points: output, and input (NaN where unset).
    let mut pts = [(0.0f32, f32::NAN); MAX_LINEAR];
    let mut n = 0;
    for stop in a.split(|&c| c == b',') {
        let mut i = 0;
        let out = number(token(stop, &mut i)?)?;
        let mut ins = 0;
        while let Some(t) = token(stop, &mut i) {
            let p = number(t.strip_suffix(b"%")?)? / 100.0;
            if n == MAX_LINEAR || ins == 2 {
                return None;
            }
            (*fixed::at_mut(&mut pts[..], n)) = (out, p);
            n += 1;
            ins += 1;
        }
        if ins == 0 {
            if n == MAX_LINEAR {
                return None;
            }
            (*fixed::at_mut(&mut pts[..], n)) = (out, f32::NAN);
            n += 1;
        }
    }
    if n < 2 {
        return None;
    }
    if pts[0].1.is_nan() {
        pts[0].1 = 0.0;
    }
    if fixed::at(&pts[..], n - 1).1.is_nan() {
        pts[n - 1].1 = 1.0f32.max(
            (*fixed::at(&pts[..], ..n - 1))
                .iter()
                .filter(|p| !p.1.is_nan())
                .fold(0.0, |m, p| m.max(p.1)),
        );
    }
    let mut hi = f32::MIN;
    for p in (*fixed::at_mut(&mut pts[..], ..n)).iter_mut() {
        if !p.1.is_nan() {
            p.1 = p.1.max(hi);
            hi = p.1;
        }
    }
    // Runs without inputs, spread evenly between their neighbours.
    let mut k = 1;
    while k < n {
        if pts[k].1.is_nan() {
            let s = k - 1;
            let mut e = k;
            while fixed::at(&pts[..], e).1.is_nan() {
                e += 1;
            }
            let (a, b) = (pts[s].1, pts[e].1);
            for (j, p) in (*fixed::at_mut(&mut pts[..], s + 1..e))
                .iter_mut()
                .enumerate()
            {
                p.1 = a + (b - a) * (j + 1) as f32 / (e - s) as f32;
            }
            k = e;
        }
        k += 1;
    }
    let mut e = Ease {
        kind: E_POINTS,
        n: n as u8,
        v: [0.0; 2 * MAX_LINEAR],
    };
    for (k, p) in (*fixed::at(&pts[..], ..n)).iter().enumerate() {
        (*fixed::at_mut(&mut e.v[..], 2 * k)) = p.1;
        e.v[2 * k + 1] = p.0;
    }
    Some(e)
}

/// One item of the `animation` shorthand.
fn anim_item(v: &[u8]) -> Option<Item> {
    let mut it = ITEM0;
    let mut i = 0;
    let (mut times, mut set) = (0, 0u8);
    while let Some(t) = token(v, &mut i) {
        let fresh = |bit: u8, set: &mut u8| {
            if *set & bit != 0 {
                return false;
            }
            *set |= bit;
            true
        };
        if let Some(ms) = time(t) {
            match times {
                0 => it.dur = ms,
                1 => it.delay = ms,
                _ => return None,
            }
            times += 1;
        } else if set & 1 == 0 && easing(t).is_some() {
            it.ease = easing(t)?;
            set |= 1;
        } else if let Some(n) = iters(t).filter(|_| set & 2 == 0) {
            it.iters = n;
            set |= 2;
        } else if let Some(d) = direction(t).filter(|_| set & 4 == 0) {
            it.dir = d;
            set |= 4;
        } else if let Some(f) = fill(t).filter(|_| set & 8 == 0) {
            it.fill = f;
            set |= 8;
        } else if let Some(p) = play(t).filter(|_| set & 16 == 0) {
            it.paused = p;
            set |= 16;
        } else if fresh(32, &mut set) {
            if t != b"none" {
                it.name = Some((t.as_ptr() as usize, t.len()));
            }
        } else {
            return None;
        }
    }
    Some(it)
}

fn iters(t: &[u8]) -> Option<f32> {
    if t == b"infinite" {
        return Some(f32::INFINITY);
    }
    number(t).filter(|n| *n >= 0.0)
}

fn direction(t: &[u8]) -> Option<u8> {
    Some(match as_word(t) {
        "normal" => D_NORMAL,
        "reverse" => D_REVERSE,
        "alternate" => D_ALTERNATE,
        "alternate-reverse" => D_ALTERNATE_REVERSE,
        _ => return None,
    })
}

fn fill(t: &[u8]) -> Option<u8> {
    Some(match as_word(t) {
        "none" => F_NONE,
        "forwards" => F_FORWARDS,
        "backwards" => F_BACKWARDS,
        "both" => F_BOTH,
        _ => return None,
    })
}

fn play(t: &[u8]) -> Option<bool> {
    match as_word(t) {
        "running" => Some(false),
        "paused" => Some(true),
        _ => None,
    }
}

// --- Payload ---------------------------------------------------------------------

struct W {
    b: crate::document::fixed::Arr<u8, PAY_MAX>,
    n: usize,
}

impl W {
    fn u8(&mut self, v: u8) {
        if self.n < PAY_MAX {
            self.b[self.n] = v;
        }
        self.n += 1;
    }
    fn u16(&mut self, v: u16) {
        self.u8(v as u8);
        self.u8((v >> 8) as u8);
    }
    /// An integer, LE (lengths in `FX`, times in ms).
    fn i(&mut self, v: i32) {
        for b in v.to_le_bytes() {
            self.u8(b);
        }
    }
    /// A number in 16.16 fixed point, as the instance computes (Thumb has
    /// no float runtime); infinity and what overflows are `i32::MAX`.
    fn q(&mut self, v: f32) {
        let x = v * 65_536.0;
        self.i(if x >= 2_147_483_520.0 {
            i32::MAX
        } else if x <= -2_147_483_520.0 {
            -i32::MAX
        } else {
            (if x < 0.0 { x - 0.5 } else { x + 0.5 }) as i32
        });
    }
    /// A time in whole ms.
    fn ms(&mut self, v: f32) {
        let x = v.clamp(-2_147_483_520.0, 2_147_483_520.0);
        self.i((if x < 0.0 { x - 0.5 } else { x + 0.5 }) as i32);
    }
    fn ease(&mut self, e: &Ease) {
        self.u8(e.kind);
        match e.kind {
            E_BEZIER => {
                for v in fixed::at(&e.v, ..4) {
                    self.q(*v);
                }
            }
            E_STEPS => {
                self.u16(e.v[0] as u16);
                self.u8(e.n);
            }
            E_POINTS => {
                self.u8(e.n);
                for v in fixed::at(&e.v, ..2 * e.n as usize) {
                    self.q(*v);
                }
            }
            _ => {}
        }
    }
    /// Start a record of `tag`: where its length goes.
    fn open(&mut self, tag: u8) -> usize {
        self.u8(tag);
        self.u16(0);
        self.n
    }
    fn close(&mut self, at: usize) {
        let len = (self.n - at) as u16;
        if at <= PAY_MAX {
            self.b[at - 2] = len as u8;
            self.b[at - 1] = (len >> 8) as u8;
        }
    }
}

/// A transform list's primitives (`document::TF_*`), and whether it is
/// translations alone.
fn funcs(v: &[u8], w: &mut W, shift: u8) -> Result<bool, &'static [u8]> {
    const BAD: &[u8] = msg!(b"an animated `transform` is a list of `translate`, `scale`, `rotate` and `skew` functions (and their axes'), of px, percentages, numbers and angles: ");
    let at = w.n;
    w.u8(0);
    if v == b"none" {
        w.b[at] = shift;
        return Ok(true);
    }
    let (mut i, mut n, mut only_t) = (0, 0u8, true);
    let mut args = 0;
    while let Some(t) = token(v, &mut i) {
        let open = t.iter().position(|&c| c == b'(').ok_or(BAD)?;
        let body = call(t, fixed::at(t, ..open)).ok_or(BAD)?;
        let mut nb = [0u8; 12];
        if open > nb.len() {
            return Err(BAD);
        }
        for (d, &c) in nb.iter_mut().zip(fixed::at(t, ..open)) {
            *d = c.to_ascii_lowercase();
        }
        let name = fixed::at(&nb, ..open);
        let mut a = [&b""[..]; 6];
        let mut na = 0;
        for x in body
            .split(|&c| c == b',' || is_space(c))
            .filter(|x| !x.is_empty())
        {
            if na == 6 {
                return Err(BAD);
            }
            a[na] = x;
            na += 1;
        }
        let len = |x: &[u8]| -> Result<(f32, f32), &'static [u8]> {
            let (neg, m) = match x.strip_prefix(b"-") {
                Some(m) => (-1.0, m),
                None => (1.0, x),
            };
            if let Some(p) = pct(m) {
                Ok((0.0, neg * p as f32 / 10_000.0))
            } else {
                Ok((neg * px_fx(m).ok_or(BAD)? as f32, 0.0))
            }
        };
        let ang = |x: &[u8]| {
            angle_turns(x)
                .map(|t| (t * 2.0 * core::f64::consts::PI) as f32)
                .ok_or(BAD)
        };
        let num = |x: &[u8]| number(x).ok_or(BAD);
        let (kind, vals): (u8, [f32; 6]) = match (as_word(name), na) {
            ("translate", 1 | 2) => {
                let x = len(a[0])?;
                let y = if na == 2 { len(a[1])? } else { (0.0, 0.0) };
                (TF_TRANSLATE, [x.0, x.1, y.0, y.1, 0.0, 0.0])
            }
            ("translatex", 1) => {
                let x = len(a[0])?;
                (TF_TRANSLATE, [x.0, x.1, 0.0, 0.0, 0.0, 0.0])
            }
            ("translatey", 1) => {
                let y = len(a[0])?;
                (TF_TRANSLATE, [0.0, 0.0, y.0, y.1, 0.0, 0.0])
            }
            ("scale", 1 | 2) => {
                let x = num(a[0])?;
                let y = if na == 2 { num(a[1])? } else { x };
                (TF_SCALE, [x, y, 0.0, 0.0, 0.0, 0.0])
            }
            ("scalex", 1) => (TF_SCALE, [num(a[0])?, 1.0, 0.0, 0.0, 0.0, 0.0]),
            ("scaley", 1) => (TF_SCALE, [1.0, num(a[0])?, 0.0, 0.0, 0.0, 0.0]),
            ("rotate", 1) => (TF_ROTATE, [ang(a[0])?, 0.0, 0.0, 0.0, 0.0, 0.0]),
            ("skew", 1 | 2) => {
                let y = if na == 2 { ang(a[1])? } else { 0.0 };
                (TF_SKEW, [ang(a[0])?, y, 0.0, 0.0, 0.0, 0.0])
            }
            ("skewx", 1) => (TF_SKEW, [ang(a[0])?, 0.0, 0.0, 0.0, 0.0, 0.0]),
            ("skewy", 1) => (TF_SKEW, [0.0, ang(a[0])?, 0.0, 0.0, 0.0, 0.0]),
            ("matrix", 6) => {
                let mut m = [0.0; 6];
                for k in 0..6 {
                    m[k] = num(a[k])?;
                }
                m[4] *= 64.0;
                m[5] *= 64.0;
                (TF_MATRIX, m)
            }
            _ => return Err(BAD),
        };
        only_t &= kind == TF_TRANSLATE;
        let argc = TF_ARGS[kind as usize] as usize;
        args += argc;
        if n as usize == MAX_FUNCS || args > 12 {
            return Err(msg!(
                b"an animated `transform` lists at most four functions: "
            ));
        }
        w.u8(kind);
        for (j, x) in (*fixed::at(&vals[..], ..argc)).iter().enumerate() {
            // Lengths (a translation's, a matrix's offsets) in `FX`.
            if (kind == TF_TRANSLATE && j % 2 == 0) || (kind == TF_MATRIX && j >= 4) {
                w.i((if *x < 0.0 { *x - 0.5 } else { *x + 0.5 }) as i32);
            } else {
                w.q(*x);
            }
        }
        n += 1;
    }
    w.b[at] = n | shift;
    Ok(only_t)
}

/// The kinds of a transform list's functions, as `funcs` writes them
/// (none for `none`); `None` where it is not one.
fn kinds(v: &[u8]) -> Option<([u8; 4], usize, bool)> {
    let mut w = W {
        b: crate::document::fixed::Arr([0; PAY_MAX]),
        n: 0,
    };
    let t = funcs(v, &mut w, 0).ok()?;
    let mut k = [0u8; 4];
    let n = w.b[0] as usize;
    let mut at = 1;
    for slot in k.iter_mut().take(n) {
        *slot = w.b[at];
        at += 1 + 4 * (*fixed::at(&TF_ARGS[..], w.b[at] as usize)) as usize;
    }
    Some((k, n, t))
}

// --- The compiler's part ------------------------------------------------------------

impl C {
    /// `@keyframes <name> { ... }` (and `@-webkit-keyframes`): its blocks,
    /// from `i` (past its `{`) to its `}`; returns where it ends.
    pub(super) fn keyframes(
        &mut self,
        prelude: Span,
        mut i: usize,
        end: usize,
        media: bool,
        pos: u32,
    ) -> usize {
        let p = self.bytes(prelude);
        let skip = if p.starts_with(b"@-webkit-keyframes") {
            18
        } else {
            10
        };
        let name = trim_span(
            &self.mem,
            Span {
                s: prelude.s + skip,
                n: prelude.n - skip,
            },
        );
        let first = self.anims.nblocks;
        loop {
            i = self.skip_ws(i, end);
            if i >= end {
                break;
            }
            if self.mem[i] == b'}' {
                i += 1;
                break;
            }
            let ss = i;
            while i < end && self.mem[i] != b'{' {
                i += 1;
            }
            let sel = Span {
                s: ss as u32,
                n: (i - ss) as u32,
            };
            i += 1;
            let ds = i;
            i = css_until(&self.mem, i, end, b'}');
            let body = Span {
                s: ds as u32,
                n: (i.min(end) - ds) as u32,
            };
            i += 1;
            let d0 = self.ndecl as u16;
            let nd = self.declarations(body, None);
            // Each offset of the selector list, a block each.
            let mut offs = [0f32; 4];
            let mut no = 0;
            let mut ok = true;
            for s in self.bytes(sel).split(|&c| c == b',') {
                let s = trim(s);
                let off = if s.eq_ignore_ascii_case(b"from") {
                    Some(0.0)
                } else if s.eq_ignore_ascii_case(b"to") {
                    Some(1.0)
                } else {
                    s.strip_suffix(b"%")
                        .and_then(number)
                        .filter(|p| (0.0..=100.0).contains(p))
                        .map(|p| p / 100.0)
                };
                match off {
                    Some(o) if no < offs.len() => {
                        offs[no] = o;
                        no += 1;
                    }
                    _ => ok = false,
                }
            }
            if !ok {
                self.error(
                    ss as u32,
                    msg!(b"a keyframe selector is `from`, `to` or a percentage (four at most): "),
                );
                continue;
            }
            for &off in fixed::at(&offs, ..no) {
                if self.anims.nblocks >= MAX_BLOCKS {
                    self.error(pos, msg!(b"too many keyframes"));
                    break;
                }
                self.anims.blocks[self.anims.nblocks] = Block {
                    off,
                    decl: d0,
                    ndecl: nd,
                };
                self.anims.nblocks += 1;
            }
        }
        if media {
            self.error(pos, msg!(b"`@keyframes` inside `@media` is not admitted"));
        } else if self.anims.nkf >= MAX_KF {
            self.error(pos, msg!(b"too many `@keyframes` rules"));
        } else {
            let k = self.anims.nkf;
            self.anims.kfs[k] = Kf {
                name,
                first: first as u16,
                n: (self.anims.nblocks - first) as u16,
            };
            self.anims.nkf += 1;
        }
        i
    }

    /// The `@keyframes` rule named `name` (the last of that name).
    fn keyframes_named(&self, name: &[u8]) -> Option<Kf> {
        let name = match name {
            [b'"', r @ .., b'"'] | [b'\'', r @ .., b'\''] => r,
            _ => name,
        };
        self.anims.kfs[..self.anims.nkf]
            .iter()
            .rev()
            .find(|k| self.bytes(k.name) == name)
            .copied()
    }

    /// The `animation` (`tr` false) or `transition` longhands of element
    /// `e` as rule `upto` of `ms` leaves them: the rules under no
    /// condition before it, then it. Where a rule's longhand follows a
    /// rule under a condition setting the list, it is refused.
    fn cascade(&mut self, ms: &[Match], upto: usize, tr: bool, out: &mut [Option<Src>; 8]) {
        let count = if tr { 5 } else { 8 };
        let short: &[u8] = if tr { b"transition" } else { b"animation" };
        let mut cond_before = false;
        for (j, m) in ms.iter().enumerate().take(upto + 1) {
            let rule = self.rules[m.rule as usize];
            let mut sets = false;
            for d in rule.decl..rule.decl + rule.ndecl {
                let decl = self.decls[d as usize];
                let p = self.bytes(decl.prop);
                if p == short {
                    sets = true;
                    if j == upto || m.cond == Cond::True {
                        for o in out.iter_mut().take(count) {
                            *o = Some(Src {
                                val: decl.val,
                                short: true,
                                pos: decl.pos,
                            });
                        }
                    }
                } else if let Some(k) = longhand(p, tr) {
                    sets = true;
                    if cond_before && j == upto {
                        self.error(decl.pos, msg!(b"an `animation-*` or `transition-*` longhand after a rule under a condition setting the list is not admitted: set the list whole (its shorthand): "));
                    }
                    if j == upto || m.cond == Cond::True {
                        out[k] = Some(Src {
                            val: decl.val,
                            short: false,
                            pos: decl.pos,
                        });
                    }
                }
            }
            cond_before |= sets && m.cond != Cond::True;
        }
    }

    /// Animation `k` of a cascaded list: its item, or the refusal.
    fn anim_of(&mut self, src: &[Option<Src>; 8], k: usize) -> Option<Item> {
        let mut it = ITEM0;
        let mut short = None;
        for (j, s) in src.iter().enumerate() {
            let Some(s) = s else { continue };
            let (v, _) = item(self.bytes(s.val), k);
            if s.short {
                if short.is_none() {
                    let Some(x) = anim_item(v) else {
                        self.error(s.pos, msg!(b"an `animation` is a duration, easing, delay, iteration count, direction, fill mode, play state and name: "));
                        return None;
                    };
                    short = Some(x);
                }
                let x = short?;
                match j {
                    0 => it.name = x.name,
                    1 => it.dur = x.dur,
                    2 => it.ease = x.ease,
                    3 => it.iters = x.iters,
                    4 => it.dir = x.dir,
                    5 => it.fill = x.fill,
                    6 => it.delay = x.delay,
                    _ => it.paused = x.paused,
                }
                continue;
            }
            let ok = match j {
                0 => {
                    it.name = (v != b"none").then_some((v.as_ptr() as usize, v.len()));
                    true
                }
                1 => time(v).filter(|t| *t >= 0.0).map(|t| it.dur = t).is_some(),
                2 => easing(v).map(|e| it.ease = e).is_some(),
                3 => iters(v).map(|n| it.iters = n).is_some(),
                4 => direction(v).map(|d| it.dir = d).is_some(),
                5 => fill(v).map(|f| it.fill = f).is_some(),
                6 => time(v).map(|t| it.delay = t).is_some(),
                _ => play(v).map(|p| it.paused = p).is_some(),
            };
            if !ok {
                self.error_span(
                    s.pos,
                    msg!(b"this value is not one Prism animates with: "),
                    s.val,
                    b"",
                );
                return None;
            }
        }
        Some(it)
    }

    /// An animation's name, from where `anim_of` found it in `mem`.
    fn name_of(&self, n: (usize, usize), out: &mut [u8; 64]) -> usize {
        let at = n.0.wrapping_sub(self.mem.as_ptr() as usize);
        let l = n.1.min(64);
        match self.mem.get(at..at + l) {
            Some(b) => {
                (*fixed::at_mut(&mut out[..], ..l)).copy_from_slice(b);
                l
            }
            None => 0,
        }
    }

    /// Transition `k` of a cascaded list: property bit, duration, delay,
    /// easing; `Ok(None)` for `none`.
    fn trans_of(
        &mut self,
        src: &[Option<Src>; 8],
        k: usize,
    ) -> Result<Option<(u8, f32, f32, Ease)>, ()> {
        let (mut prop, mut dur, mut delay, mut ease) = (B_ALL, 0.0, 0.0, EASE);
        let mut none = false;
        for (j, s) in src.iter().enumerate().take(5) {
            let Some(s) = s else { continue };
            let (v, _) = item(self.bytes(s.val), k);
            let bad = |c: &mut Self| {
                c.error_span(s.pos, msg!(b"a `transition` is a property Prism animates (`opacity`, `transform`, `background-color`, `color`, `all`), durations, an easing and `normal` behaviour: "), s.val, b"");
                Err(())
            };
            if s.short {
                let (mut i, mut times) = (0, 0);
                let mut named = false;
                while let Some(t) = token(v, &mut i) {
                    if let Some(ms) = time(t) {
                        if times == 0 && j == 1 {
                            dur = ms;
                        } else if times == 1 && j == 3 {
                            delay = ms;
                        }
                        times += 1;
                    } else if let Some(e) = easing(t) {
                        if j == 2 {
                            ease = e;
                        }
                    } else if t == b"normal" {
                    } else if !named {
                        named = true;
                        if j == 0 {
                            if t == b"none" {
                                none = true;
                            } else {
                                match prop_bit(t) {
                                    Some(b) => prop = b,
                                    None => return bad(self),
                                }
                            }
                        }
                    } else {
                        return bad(self);
                    }
                }
                continue;
            }
            match j {
                0 if v == b"none" => none = true,
                0 => match prop_bit(v) {
                    Some(b) => prop = b,
                    None => return bad(self),
                },
                1 => match time(v).filter(|t| *t >= 0.0) {
                    Some(t) => dur = t,
                    None => return bad(self),
                },
                2 => match easing(v) {
                    Some(e) => ease = e,
                    None => return bad(self),
                },
                3 => match time(v) {
                    Some(t) => delay = t,
                    None => return bad(self),
                },
                _ if v == b"normal" => {}
                _ => return bad(self),
            }
        }
        Ok((!none).then_some((prop, dur, delay, ease)))
    }

    /// The number of items in a cascaded list (its first longhand's).
    fn count(&self, src: &[Option<Src>; 8]) -> usize {
        match src[0] {
            Some(s) => item(self.bytes(s.val), 0).1.min(MAX_LIST),
            None => 0,
        }
    }

    /// What element `e`'s rules animate and transition, refused where
    /// Prism cannot; `matrix` set when its transforms must be matrices.
    pub(super) fn timing_plan(&mut self, e: u16, ms: &[Match]) -> Plan {
        self.anims.matrix = NO;
        let mut plan = PLAN0;
        // The lists are read again for each row (`timing_row`), which
        // reports what is wrong with them.
        let (diag, errors) = (self.diag_len, self.errors);
        let mut pos = 0;
        let mut tvals = [Span::default(); 16];
        let mut nt = 0;
        // A keyframe's property Prism does not animate, which
        // `keyframe_rows` refuses when the element has rows for others.
        let mut other = None;
        // Whether an `animation` list was not read (a transition's is
        // harmless until its property changes, which `timing_check` sees).
        let mut unread = false;
        // Whether a keyframe animates `color` (a transition of it runs
        // only where it changes under a condition, refused already).
        let mut kf_fg = false;
        for (i, m) in ms.iter().enumerate() {
            let rule = self.rules[m.rule as usize];
            let mut timed = false;
            for d in rule.decl..rule.decl + rule.ndecl {
                let decl = self.decls[d as usize];
                let p = self.bytes(decl.prop);
                if timing_property(p) {
                    timed = true;
                    pos = decl.pos;
                } else if p == b"transform" && nt < tvals.len() {
                    tvals[nt] = decl.val;
                    nt += 1;
                }
            }
            if !timed {
                continue;
            }
            let before = self.errors;
            let mut a = [NO_SRC; 8];
            self.cascade(ms, i, false, &mut a);
            for k in 0..self.count(&a) {
                let Some(it) = self.anim_of(&a, k) else {
                    continue;
                };
                let Some(kf) = it.name.and_then(|n| {
                    let mut b = [0u8; 64];
                    let l = self.name_of(n, &mut b);
                    self.keyframes_named(fixed::at(&b, ..l))
                }) else {
                    continue;
                };
                for bl in kf.first..kf.first + kf.n {
                    let b = self.anims.blocks[bl as usize];
                    for d in b.decl..b.decl + b.ndecl {
                        let decl = self.decls[d as usize];
                        let p = self.bytes(decl.prop);
                        if let Some(bit) = prop_bit(p).filter(|b| *b != B_ALL) {
                            plan.props |= bit;
                            kf_fg |= bit == B_FG;
                            if bit == B_TRANSFORM && nt < tvals.len() {
                                tvals[nt] = decl.val;
                                nt += 1;
                            }
                        } else if *p != *b"animation-timing-function" {
                            other = Some(decl);
                        }
                    }
                }
            }
            unread |= self.errors > before;
            let mut t = [NO_SRC; 8];
            self.cascade(ms, i, true, &mut t);
            for k in 0..self.count(&t) {
                if let Ok(Some((bit, ..))) = self.trans_of(&t, k) {
                    plan.props |= bit;
                }
            }
        }
        if plan.props == 0 {
            // Nothing runs, so no row reports a list Prism could not read:
            // keep what was found (a value read wrong would run wrong).
            if unread {
                return plan;
            }
            self.diag_len = diag;
            self.errors = errors;
            if let Some(d) = other {
                self.error_span(
                    d.pos,
                    msg!(b"Prism animates `opacity`, `transform`, `background-color` and `color`, not "),
                    d.prop,
                    b" yet",
                );
            }
            return plan;
        }
        self.diag_len = diag;
        self.errors = errors;
        if !self.profile.has(profile::CAP_ANIMATIONS)
            || self.profile.animates & profile::ANIM_PAINT == 0
        {
            self.lacks(
                pos,
                profile::CAP_ANIMATIONS,
                msg!(b"CSS animations and transitions"),
            );
            return PLAN0;
        }
        self.needs |= profile::CAP_ANIMATIONS;
        let el = self.els[e as usize];
        if e == self.body || el.kind == K_RUN {
            self.error(pos, msg!(b"animations and transitions on `body` (whose background is the canvas's) or an inline box are not run by Prism yet: "));
            return PLAN0;
        }
        if plan.props & (B_FG | B_ALL) != 0 && el.first != NO {
            self.error(pos, msg!(b"an animated or transitioned `color` on a box holding elements, which inherit it, is not run by Prism yet: "));
        }
        // Its `currentColor` borders, shadows and pictures read `color`
        // when compiled (`static_color`), so they are refused there.
        if kf_fg {
            self.els[e as usize].fg_anim = true;
        }
        if plan.props & (B_TRANSFORM | B_ALL) != 0 {
            // Every transform the element shows must interpolate function
            // by function with every other (`none` matches any).
            let mut first: Option<([u8; 4], usize)> = None;
            for s in fixed::at(&tvals, ..nt) {
                let v = self.bytes(*s);
                let Some((k, n, only_t)) = kinds(v) else {
                    self.error_span(pos, msg!(b"an animated `transform` is a list of `translate`, `scale`, `rotate` and `skew` functions: "), *s, b"");
                    return plan;
                };
                plan.shift &= only_t;
                if n == 0 {
                    continue;
                }
                #[allow(
                    clippy::manual_contains,
                    reason = "`contains` on bytes links `memchr`, absent at opt z: an animated matrix()"
                )]
                let matrix = (*fixed::at(&k[..], ..n)).iter().any(|&f| f == TF_MATRIX);
                if matrix {
                    self.error_span(pos, msg!(b"an animated `matrix()` would be interpolated decomposed, which Prism does not do: "), *s, b"");
                }
                match first {
                    None => first = Some((k, n)),
                    Some((k0, n0)) if (*fixed::at(&k0[..], ..n0)) != (*fixed::at(&k[..], ..n)) => {
                        self.error_span(pos, msg!(b"transforms of different functions would be interpolated as decomposed matrices, which Prism does not do: "), *s, b"");
                    }
                    _ => {}
                }
            }
            if !plan.shift {
                self.anims.matrix = e;
                self.els[e as usize].any_fx |= EF_TRANSFORM;
                if !self.draws(vd::OP_TRANSFORM) {
                    self.consumer_lacks(
                        pos,
                        vd::OP_TRANSFORM,
                        msg!(b"an animated `transform` is drawn through a matrix"),
                    );
                }
            }
        }
        plan
    }

    /// After element `e`'s rows from `first`: `transition: all` reaches
    /// every property the reference browser interpolates, so one of another class that
    /// changes under a condition is refused.
    pub(super) fn timing_check(&mut self, plan: &Plan, first: usize, pos: u32) {
        if plan.props & B_ALL == 0 {
            return;
        }
        const OTHER: u32 = M_MAIN
            | M_PAD
            | M_GAP
            | M_BORDER
            | M_MARGIN
            | M_LIMITS
            | M_RADIUS
            | M_POS
            | M_CLIP_RECT
            | M_DECOR
            | M_GRADIENT;
        let other = self.rows[first..self.nrows].iter().any(|r| {
            r.cond.is_some()
                && (r.mask & OTHER != 0
                    || (r.mask & M_EFFECT != 0 && r.fx.set & (EF_SHADOW | EF_CLIP) != 0)
                    || (r.mask & M_TEXT != 0 && r.text & TX_LINE_HEIGHT != 0))
        });
        if other {
            self.error(pos, msg!(b"`transition: all` over a property Prism does not interpolate (a length, a border, a shadow), which changes under a condition here, is not run by Prism yet"));
        }
    }

    /// The base row of an element that animates its transform: `none`,
    /// under its rules.
    pub(super) fn timing_base(&mut self, plan: &Plan, pos: u32) {
        if plan.props & (B_TRANSFORM | B_ALL) == 0 {
            return;
        }
        let mut w = W {
            b: crate::document::fixed::Arr([0; PAY_MAX]),
            n: 0,
        };
        let at = w.open(T_FUNCS);
        let _ = funcs(b"none", &mut w, if plan.shift { 0x80 } else { 0 });
        w.close(at);
        let mut row = ROW0;
        if self.put_payload(&w, pos, &mut row) {
            self.push_row(row, pos);
        }
    }

    /// Store `w` as a payload and mark `row` as carrying it.
    fn put_payload(&mut self, w: &W, pos: u32, row: &mut Row) -> bool {
        let a = &mut self.anims;
        if w.n > PAY_MAX || a.len + w.n > PAY_BYTES || a.n >= MAX_PAY {
            self.error(pos, msg!(b"too many animations and transitions"));
            return false;
        }
        fixed::put(&mut a.pay, a.len, fixed::at(&w.b, ..w.n));
        a.at[a.n] = (a.len as u16, w.n as u16);
        a.len += w.n;
        row.mask |= M_TIME;
        row.time = a.n as u16;
        a.n += 1;
        true
    }

    /// Rule `i` of an element's matches `ms`: its row's timing payload,
    /// and the keyframe blocks to follow the row (`keys`, by offset).
    pub(super) fn timing_row(
        &mut self,
        plan: &Plan,
        ms: &[Match],
        i: usize,
        row: &mut Row,
        keys: &mut [(u16, u8); MAX_KEYS * MAX_LIST],
    ) -> usize {
        if plan.props == 0 {
            return 0;
        }
        let rule = self.rules[fixed::at(ms, i).rule as usize];
        let (mut an, mut tr, mut tf) = (false, false, None);
        let mut pos = 0;
        for d in rule.decl..rule.decl + rule.ndecl {
            let decl = self.decls[d as usize];
            let p = self.bytes(decl.prop);
            pos = decl.pos;
            an |= p == b"animation" || longhand(p, false).is_some();
            tr |= p == b"transition" || longhand(p, true).is_some();
            if p == b"transform" {
                tf = Some(decl.val);
            }
        }
        if !an && !tr && (tf.is_none() || plan.props & (B_TRANSFORM | B_ALL) == 0) {
            return 0;
        }
        let mut w = W {
            b: crate::document::fixed::Arr([0; PAY_MAX]),
            n: 0,
        };
        let mut nkeys = 0;
        if an {
            let mut a = [NO_SRC; 8];
            self.cascade(ms, i, false, &mut a);
            let at = w.open(T_ANIMS);
            let n_at = w.n;
            w.u8(0);
            let mut n = 0;
            for k in 0..self.count(&a) {
                let Some(it) = self.anim_of(&a, k) else {
                    continue;
                };
                let Some(name) = it.name else { continue };
                let mut nb = [0u8; 64];
                let l = self.name_of(name, &mut nb);
                // A name no `@keyframes` rule has runs nothing.
                let Some(kf) = self.keyframes_named(fixed::at(&nb, ..l)) else {
                    continue;
                };
                w.u16(fnv(fixed::at(&nb, ..l)) as u16);
                w.u8(it.dir | it.fill << 2 | (it.paused as u8) << 4);
                w.ms(it.dur);
                w.ms(it.delay);
                w.q(it.iters);
                w.ease(&it.ease);
                // Its blocks by offset (stable: a later block at one offset
                // is read after an earlier one).
                let mut order = [0u16; MAX_KEYS];
                let mut no = 0;
                for b in kf.first..kf.first + kf.n {
                    if no == MAX_KEYS {
                        self.error(
                            pos,
                            msg!(b"an animation has at most eight keyframes in Prism: "),
                        );
                        break;
                    }
                    let off = self.anims.blocks[b as usize].off;
                    let mut j = no;
                    while j > 0 && self.anims.blocks[order[j - 1] as usize].off > off {
                        order[j] = order[j - 1];
                        j -= 1;
                    }
                    (*fixed::at_mut(&mut order[..], j)) = b;
                    no += 1;
                }
                w.u8(no as u8);
                for &b in fixed::at(&order, ..no) {
                    let bl = self.anims.blocks[b as usize];
                    let mut ease = it.ease;
                    for d in bl.decl..bl.decl + bl.ndecl {
                        let decl = self.decls[d as usize];
                        if *self.bytes(decl.prop) == *b"animation-timing-function" {
                            match easing(self.bytes(decl.val)) {
                                Some(e) => ease = e,
                                None => self.error(decl.pos, msg!(b"an easing function is `linear`, a keyword, `cubic-bezier()`, `steps()` or `linear()`: ")),
                            }
                        }
                    }
                    if nkeys < keys.len() {
                        keys[nkeys] = (b, 0);
                        nkeys += 1;
                    }
                    w.q(bl.off);
                    w.u8(nkeys as u8);
                    w.ease(&ease);
                }
                n += 1;
            }
            if n_at < PAY_MAX {
                w.b[n_at] = n;
            }
            w.close(at);
        }
        if tr {
            let mut t = [NO_SRC; 8];
            self.cascade(ms, i, true, &mut t);
            let at = w.open(T_TRANS);
            let n_at = w.n;
            w.u8(0);
            let mut n = 0;
            for k in 0..self.count(&t) {
                let Ok(Some((bit, dur, delay, ease))) = self.trans_of(&t, k) else {
                    continue;
                };
                for (p, b) in [B_OPACITY, B_TRANSFORM, B_BG, B_FG].iter().enumerate() {
                    if bit == *b || bit == B_ALL {
                        w.u8(p as u8);
                        w.ms(dur);
                        w.ms(delay);
                        w.ease(&ease);
                        n += 1;
                    }
                }
            }
            if n_at < PAY_MAX {
                w.b[n_at] = n;
            }
            w.close(at);
        }
        if let (Some(v), true) = (tf, plan.props & (B_TRANSFORM | B_ALL) != 0) {
            let at = w.open(T_FUNCS);
            let mut vb = [0u8; 256];
            let src = self.bytes(v);
            let l = src.len().min(256);
            fixed::put(&mut vb, 0, fixed::at(src, ..l));
            if let Err(why) = funcs(
                fixed::at(&vb, ..l),
                &mut w,
                if plan.shift { 0x80 } else { 0 },
            ) {
                self.error_span(pos, why, v, b"");
            }
            w.close(at);
        }
        if !self.put_payload(&w, pos, row) {
            return 0;
        }
        nkeys
    }

    /// Keyframe rows of element `e`, after its row naming them: each
    /// block's declarations, under a condition that never holds.
    pub(super) fn keyframe_rows(
        &mut self,
        e: u16,
        pkind: u8,
        plan: &Plan,
        keys: &[(u16, u8)],
        pos: u32,
    ) {
        for &(b, _) in keys {
            let bl = self.anims.blocks[b as usize];
            let never = self.xconst(0);
            let mut row = ROW0;
            row.cond = Some(never);
            let mut w = W {
                b: crate::document::fixed::Arr([0; PAY_MAX]),
                n: 0,
            };
            for d in bl.decl..bl.decl + bl.ndecl {
                let decl = self.decls[d as usize];
                let p = self.bytes(decl.prop);
                if *p == *b"animation-timing-function" {
                    continue;
                }
                if prop_bit(p).is_none() || p == b"all" {
                    self.error_span(decl.pos, msg!(b"Prism animates `opacity`, `transform`, `background-color` and `color`, not "), decl.prop, b" yet");
                    continue;
                }
                if p == b"transform" {
                    let at = w.open(T_FUNCS);
                    let mut vb = [0u8; 256];
                    let src = self.bytes(decl.val);
                    let l = src.len().min(256);
                    fixed::put(&mut vb, 0, fixed::at(src, ..l));
                    if let Err(why) = funcs(
                        fixed::at(&vb, ..l),
                        &mut w,
                        if plan.shift { 0x80 } else { 0 },
                    ) {
                        self.error_span(decl.pos, why, decl.val, b"");
                    }
                    w.close(at);
                    if !plan.shift {
                        continue;
                    }
                }
                self.declaration(e, pkind, decl, &mut row);
            }
            if row.mask & M_BG != 0 {
                self.els[e as usize].bg_fill |= 2;
            }
            if row.mask & M_EFFECT != 0 {
                self.els[e as usize].any_fx |= row.fx.set;
            }
            if w.n != 0 && !self.put_payload(&w, pos, &mut row) {
                return;
            }
            self.push_row(row, pos);
        }
    }
}
