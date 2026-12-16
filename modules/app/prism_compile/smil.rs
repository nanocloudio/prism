//! SMIL animation in SVG pictures (SVG Animations 2), as the reference browser
//! 150 runs it (`SMILTimedElement`, `SMILAnimationFunction`).
//!
//! The compiler reads each animation element a drawn element holds
//! (`animate`, `set`, `animateTransform`, `animateMotion`) and resolves SMIL's timing and
//! values to one interval and a key table: begin, simple duration, active
//! end (from `dur`, `repeatCount`, `repeatDur` and `end`), the frozen
//! value (`fill="freeze"`, sampled as the reference browser samples it at the active
//! end), what each repeat adds (`accumulate="sum"`), and the values at
//! their key times (`values` or `from`/`to`/`by`, `keyTimes`, paced
//! times, `keySplines`), `additive="sum"` folded in where the underlying
//! value is the element's own. The picture's program gets a record whose
//! field the animation sets (a fill's or stroke's colour, a group's
//! alpha, an `ALPHA`, a `TRANSFORM`), and the slot naming it
//! (`anim::smil`) is patched by the session at the document timeline's
//! time. A picture that animates is drawn as paths (never baked) and only
//! where the session animates (`CAP_ANIMATIONS`).
//!
//! What is animated: `fill`, `stroke` (colours, `none`), `fill-opacity`,
//! `stroke-opacity` (on shapes), `opacity`, `display`, `visibility` (on
//! shapes), `transform` by `animateTransform` (every type), and the motion
//! transform by `animateMotion` (`motion_keys`: along straight segments,
//! `rotate` a number, `auto` or `auto-reverse`). Refused, with the
//! animation element's place: everything else (geometry, `stroke-width`,
//! gradients' stops, curved motion paths, `mpath`, `keyPoints`), begin and end
//! lists, event, syncbase, access key and wallclock times, `min` and
//! `max`, an animation targeting another element (`href`), animations in
//! paint servers, clips, masks, markers and text, an additive or `to`
//! animation over another of the same attribute, colours whose opacity
//! changes between values.

use super::super::super::document::{
    SC_LINEAR, SC_SPLINE, SF_ACC, SF_FREEZE, SK_BYTES, SK_MOTION, SK_ROTATE, SK_SCALE, SK_SKEW_X,
    SK_SKEW_Y, SK_TRANSLATE,
};
use super::super::as_word;
use super::*;

/// Animations one element holds.
pub(super) const MAX_ANIMS: usize = 8;
/// Values (key times) one animation holds.
pub(super) const MAX_KEYS: usize = 16;
/// Bytes of a picture's slot table.
pub(super) const MAX_TAB: usize = 8 * 1024;
/// Slots one picture holds (the table's count is a byte).
const MAX_SLOTS: usize = 255;

/// What an animation sets.
pub(super) const W_FILL: u8 = 1;
pub(super) const W_STROKE: u8 = 2;
pub(super) const W_FILL_OP: u8 = 3;
pub(super) const W_STROKE_OP: u8 = 4;
pub(super) const W_OPACITY: u8 = 5;
pub(super) const W_DISPLAY: u8 = 6;
pub(super) const W_VISIBILITY: u8 = 7;
pub(super) const W_TRANSFORM: u8 = 8;
/// A shape's geometry: `x`, `y`, `width`, `height` (`rect`),
/// `cx`, `cy` (`circle`, `ellipse`), `r` (`circle`), drawn as a transform
/// of the shape (`smil_geometry`). Every kind from `W_X` on is one.
pub(super) const W_X: u8 = 9;
pub(super) const W_Y: u8 = 10;
pub(super) const W_WIDTH: u8 = 11;
pub(super) const W_HEIGHT: u8 = 12;
pub(super) const W_CX: u8 = 13;
pub(super) const W_CY: u8 = 14;
pub(super) const W_R: u8 = 15;
/// A `line`'s endpoints, drawn as a turn and a stretch of it
/// (`smil_line`).
pub(super) const W_X1: u8 = 16;
pub(super) const W_Y1: u8 = 17;
pub(super) const W_X2: u8 = 18;
pub(super) const W_Y2: u8 = 19;

/// calcMode.
const C_DISCRETE: u8 = 0;
const C_LINEAR: u8 = 1;
const C_SPLINE: u8 = 2;
const C_PACED: u8 = 3;

/// Times in ms: none (an indefinite time, or no `end`).
const NEVER: i64 = i64::MAX;

/// One animation as written, resolved to its values and its interval.
#[derive(Clone, Copy)]
pub(super) struct Anim {
    /// Its tag (refusals are located there) and its place among the
    /// element's animations (document order).
    pub at: usize,
    pub what: u8,
    /// `animateTransform`'s `type` (`SK_*`).
    pub kind: u8,
    pub begin: i64,
    /// Simple duration (0: indefinite) and active duration (`NEVER`).
    dur: i64,
    active: i64,
    freeze: bool,
    calc: u8,
    additive: bool,
    accumulate: bool,
    /// A `to` animation: its first value is the underlying one.
    to_anim: bool,
    /// Its values (`n`), each up to 4 comps; one that does not
    /// interpolate (`none`) makes the animation discrete.
    n: usize,
    vals: crate::document::fixed::Arr<[f64; 4], MAX_KEYS>,
    discrete_only: bool,
    times: Option<[f64; MAX_KEYS]>,
    splines: crate::document::fixed::Arr<[f64; 4], MAX_KEYS>,
    /// `animateMotion`: its path's `d` in the source (`mem[.0..][..1]`;
    /// length 0: the polyline through the first `npts` points of
    /// `splines`), and its `rotate` (`auto` or not, and the turn added).
    path: (u32, u32),
    npts: usize,
    auto: bool,
    turn: f64,
    /// Its intervals (`Timing`): begin and how long each is sampled;
    /// `scan` gives each its own copy (begin, active).
    niv: usize,
    iv: crate::document::fixed::Arr<(i64, i64), MAX_IV>,
}

const ANIM0: Anim = Anim {
    at: 0,
    what: 0,
    kind: 0,
    begin: 0,
    dur: 0,
    active: NEVER,
    freeze: false,
    calc: C_LINEAR,
    additive: false,
    accumulate: false,
    to_anim: false,
    n: 0,
    vals: crate::document::fixed::Arr([[0.0; 4]; MAX_KEYS]),
    discrete_only: false,
    times: None,
    splines: crate::document::fixed::Arr([[0.0; 4]; MAX_KEYS]),
    path: (0, 0),
    npts: 0,
    auto: false,
    turn: 0.0,
    niv: 0,
    iv: crate::document::fixed::Arr([(0, 0); MAX_IV]),
};

/// An animation element's name.
pub(super) fn is_anim(name: &[u8]) -> bool {
    eq_ci(name, b"animate")
        || eq_ci(name, b"set")
        || eq_ci(name, b"animateTransform")
        || eq_ci(name, b"animateMotion")
        || eq_ci(name, b"animateColor")
        || eq_ci(name, b"discard")
}

/// Elements an animation element may stand in and be run: what the walk
/// draws. Elsewhere (paint servers, clips, masks, markers, gradient
/// stops, text) it is refused.
fn runs_in(name: &[u8]) -> bool {
    let is = |n: &[u8]| eq_ci(name, n);
    is(b"path")
        || is(b"rect")
        || is(b"circle")
        || is(b"ellipse")
        || is(b"line")
        || is(b"polyline")
        || is(b"polygon")
        || is(b"g")
        || is(b"svg")
        || is(b"use")
        || is(b"a")
        || is(b"switch")
        || is(b"symbol")
        || is(b"defs")
}

/// Whether `mem[at..end]` (the picture `s`) holds an animation element
/// (`CK_ANY`), and one naming its target by `href` (`CK_HREF`), refusing
/// one that stands where Prism does not run it (inside an element the
/// walk does not draw as itself: a paint server, a clip path, a mask, a
/// marker, a gradient's stop, text), or names a target there.
pub(super) fn check(s: &Src) -> Result<u8, Fail> {
    let mut any = 0;
    let mut i = s.at;
    // How deep the elements open are, and from which depth an element
    // that does not run animations holds them.
    let mut depth = 0usize;
    let mut off = usize::MAX;
    while let Some(t) = next_tag(crate::document::fixed::at(s.mem, ..s.end), &mut i)? {
        if t.closing {
            depth = depth.saturating_sub(1);
            if depth <= off {
                off = usize::MAX;
            }
            continue;
        }
        if is_anim(t.name) {
            if off != usize::MAX || depth == 0 {
                return fail(
                    t.at,
                    msg!(b"SVG animation (SMIL) here is not run by Prism yet (only on shapes, groups, `use` and `svg`; not in paint servers, clip paths, masks, markers, gradient stops or text)"),
                );
            }
            any |= CK_ANY;
            if attr(t.attrs, b"attributeName")
                .and_then(|n| geometry(trim(n)))
                .is_some()
            {
                any |= CK_GEO;
            }
            if let Some(h) = target_of(&t) {
                any |= CK_HREF;
                let mut buf = [0u8; MAX_ID];
                // No target (the reference browser): it animates nothing.
                if let Some(n) = h.strip_prefix(b"#").and_then(|h| fragment(h, &mut buf)) {
                    if let Some(p) = by_id(s, 0, crate::document::fixed::at(&buf, ..n), t.at)? {
                        let target = tag_at(s.mem, p)?;
                        if is_anim(target.name) || !runs_in(target.name) || !runs_at(s, p)? {
                            return fail(
                                t.at,
                                msg!(b"an SVG animation of an element Prism does not animate (text, or in a paint server, a clip path, a mask or a marker) is not run by Prism yet"),
                            );
                        }
                    }
                }
            }
        }
        if !t.empty {
            if off == usize::MAX && !runs_in(t.name) && !is_anim(t.name) {
                off = depth;
            }
            depth += 1;
        }
    }
    Ok(any)
}

/// Whether the element at `p` in the picture `s` stands where Prism runs
/// animations: inside the root and only elements that run them.
fn runs_at(s: &Src, p: usize) -> Result<bool, Fail> {
    let mut i = s.at;
    // How deep the elements open are, and from which depth an element
    // that does not run animations holds them.
    let mut depth = 0usize;
    let mut off = usize::MAX;
    while let Some(t) = next_tag(crate::document::fixed::at(s.mem, ..s.end), &mut i)? {
        if t.at == p {
            return Ok(off == usize::MAX && depth > 0);
        }
        if t.closing {
            depth = depth.saturating_sub(1);
            if depth <= off {
                off = usize::MAX;
            }
        } else if !t.empty {
            if off == usize::MAX && !runs_in(t.name) && !is_anim(t.name) {
                off = depth;
            }
            depth += 1;
        }
    }
    Ok(false)
}

/// `check`: the picture holds animations, and some name their target.
pub(super) const CK_ANY: u8 = 1;
pub(super) const CK_HREF: u8 = 2;
/// And some animate a shape's geometry, which moves it past the box.
pub(super) const CK_GEO: u8 = 4;

// --- Parsing -------------------------------------------------------------------

/// A clock value (SMIL 3 §5.4.1), in ms rounded to the nearest.
fn clock(v: &[u8]) -> Option<i64> {
    let v = trim(v);
    let ms = |s: f64| Some(floor(s * 1000.0 + 0.5) as i64);
    let colons = v.iter().filter(|&&c| c == b':').count();
    if colons > 0 {
        // hh:mm:ss(.frac) or mm:ss(.frac): whole minutes and hours,
        // seconds below 60.
        let mut parts = [0.0f64; 3];
        for (k, p) in v.split(|&c| c == b':').enumerate() {
            if k > 2 || p.is_empty() || !p.iter().all(|c| c.is_ascii_digit() || *c == b'.') {
                return None;
            }
            let mut i = 0;
            let n = number(p, &mut i).filter(|_| i == p.len())?;
            parts[k] = n;
        }
        let (h, m, s) = if colons == 2 {
            (parts[0], parts[1], parts[2])
        } else {
            (0.0, parts[0], parts[1])
        };
        if m >= 60.0 || s >= 60.0 || floor(m) != m || floor(h) != h {
            return None;
        }
        return ms(h * 3600.0 + m * 60.0 + s);
    }
    let mut i = 0;
    if v.first().is_some_and(|c| !c.is_ascii_digit() && *c != b'.') {
        return None;
    }
    let n = number(v, &mut i)?;
    let unit = crate::document::fixed::at(v, i..);
    let k = if unit.is_empty() || unit == b"s" {
        1.0
    } else if unit == b"ms" {
        0.001
    } else if unit == b"min" {
        60.0
    } else if unit == b"h" {
        3600.0
    } else {
        return None;
    };
    ms(n * k)
}

/// A signed clock value (`-1s`, `+ 2s`, `250ms`).
fn signed(v: &[u8]) -> Option<i64> {
    let v = trim(v);
    let (neg, body) = match v.first() {
        Some(b'-') => (true, trim(crate::document::fixed::at(v, 1..))),
        Some(b'+') => (false, trim(crate::document::fixed::at(v, 1..))),
        _ => (false, v),
    };
    clock(body).map(|t| if neg { -t } else { t })
}

/// Where the token at `v[i..]` ends, as the reference browser's SMIL parser reads one
/// (`GetTokenEnd`): at white space, `+`, `-` or (`dot`) `.`, past what
/// `\` escapes.
fn token_end(v: &[u8], mut i: usize, dot: bool) -> usize {
    while i < v.len() {
        match v[i] {
            b'\\' => i += 1,
            b'+' | b'-' => break,
            b'.' if dot => break,
            c if is_ws(c) => break,
            _ => {}
        }
        i += 1;
    }
    i.min(v.len())
}

/// Begin or end times (SMIL 3's instance times), sorted; `NEVER` an
/// `indefinite` end.
struct Inst {
    n: usize,
    t: crate::document::fixed::Arr<i64, MAX_INST>,
}

/// Begin or end times one animation holds.
const MAX_INST: usize = 16;
/// Intervals one animation runs, at most.
const MAX_IV: usize = 8;

impl Inst {
    fn add(&mut self, x: i64, at: usize) -> Result<(), Fail> {
        if self.n >= MAX_INST {
            return fail(
                at,
                msg!(b"an SVG animation with more begin or end times, or more intervals, than Prism holds (16 times, 8 intervals)"),
            );
        }
        let mut i = self.n;
        while i > 0 && self.t[i - 1] > x {
            self.t[i] = self.t[i - 1];
            i -= 1;
        }
        self.t[i] = x;
        self.n += 1;
        Ok(())
    }

    /// The first time at `x` or later (`after`: later).
    fn next(&self, x: i64, after: bool) -> Option<i64> {
        self.t[..self.n]
            .iter()
            .copied()
            .find(|&t| t > x || !after && t == x)
    }
}

/// A `begin` or `end` list (`end`) into `out`, each item read as
/// The reference browser reads it (`ParseTimeValueSpecParams`; one it does not read is
/// left out): an offset, `indefinite` (an end that never comes), or a
/// syncbase (`id.begin`, `id.end`, then an offset), a time for each
/// interval of the other animation, timed as the reference browser times it (`timing`,
/// `depth` deep; `.` and `-` in an id escaped by `\`). `Err` for what
/// Prism does not time (events, repeats, access keys, wallclock times).
fn times(
    v: &[u8],
    at: usize,
    s: &Src,
    doc: u8,
    depth: u8,
    is_end: bool,
    out: &mut Inst,
) -> Result<(), Fail> {
    for v in v.split(|&c| c == b';') {
        let v = trim(v);
        if eq_ci(v, b"indefinite") {
            if is_end {
                out.add(NEVER, at)?;
            }
            continue;
        }
        if let Some(t) = signed(v) {
            out.add(t, at)?;
            continue;
        }
        // An element's id and a `.`, then `begin`, `end` or an event;
        // then an offset or nothing (`ParseElementBaseTimeValueSpec`).
        let e = token_end(v, 0, true);
        let dot = e < v.len() && v[e] == b'.';
        let (id, name_at) = if dot {
            (crate::document::fixed::at(v, ..e), e + 1)
        } else {
            (crate::document::fixed::at(v, ..0), 0)
        };
        let ne = token_end(v, name_at, false);
        let name = crate::document::fixed::at(v, name_at..ne);
        let rest = trim(crate::document::fixed::at(v, ne..));
        let off = match rest.first() {
            None => Some(0),
            Some(b'+' | b'-') => signed(rest),
            _ => None,
        };
        let end = name == b"end";
        let syncbase = !id.is_empty() && (end || name == b"begin");
        let Some(off) = off.filter(|_| !name.is_empty()) else {
            // Not read: the reference browser leaves it out.
            continue;
        };
        if !syncbase {
            return fail(
                at,
                msg!(b"an SVG animation's `begin` or `end` that is an event, a repeat, an access key or a wallclock time is not run by Prism yet (the browser begins a repeat at the frame crossing it)"),
            );
        }
        if depth >= 8 {
            return fail(
                at,
                msg!(b"SVG animations timed by one another deeper than Prism holds (8), or in a cycle"),
            );
        }
        // The id, unescaped.
        let mut buf = [0u8; MAX_ID];
        let mut n = 0;
        let mut i = 0;
        while i < id.len() && n < MAX_ID {
            i += (id[i] == b'\\') as usize;
            buf[n] = id[i.min(id.len() - 1)];
            (n, i) = (n + 1, i + 1);
        }
        let Some(base) = by_id(s, doc, crate::document::fixed::at(&buf, ..n), at)? else {
            continue;
        };
        let t = tag_at(s.mem, base)?;
        let named =
            is_anim(t.name) && !eq_ci(t.name, b"animateColor") && !eq_ci(t.name, b"discard");
        let Some(tm) = timing(&t, s, doc, depth + 1)?.filter(|_| named) else {
            continue;
        };
        for iv in crate::document::fixed::at(&tm.iv, ..tm.n) {
            let x = if end { iv.2 } else { iv.0 };
            if x != NEVER {
                out.add(x + off, at)?;
            }
        }
    }
    Ok(())
}

/// The element whose id is `id` in the document an animation stands in
/// (`doc`: the SVG file, else the HTML document's SVGs, else this SVG),
/// the first in document order, as the reference browser finds it. One in another
/// `<svg>` than the picture's, which the reference browser times on that `<svg>`'s
/// clock, is refused.
pub(super) fn by_id(s: &Src, doc: u8, id: &[u8], at: usize) -> Result<Option<usize>, Fail> {
    let own = [(s.at, s.end)];
    let spans: &[(usize, usize)] = match (doc, s.file) {
        (1, Some((_, a, b))) => return find_id(s.mem, a, b, id),
        _ if s.doc.is_empty() => &own,
        _ => s.doc,
    };
    for &(a, b) in spans {
        if let Some(p) = find_id(s.mem, a, b, id)? {
            if a != s.at {
                return fail(
                    at,
                    msg!(b"an SVG animation timed by or animating an element of another `<svg>` is not run by Prism yet"),
                );
            }
            return Ok(Some(p));
        }
    }
    Ok(None)
}

/// An animation's intervals, as the reference browser's `SMILTimedElement` makes them
/// (`GetNextInterval`, `ApplyEarlyEnd`): the simple duration `dur` (0:
/// indefinite), then each interval's begin, how long it is sampled (its
/// repeat duration within its end, then `min` and `max`, no longer than
/// the repeat duration: past it the fill value shows), and its active
/// end (`NEVER`: none), which syncbases name. `None`: it never begins.
pub(super) struct Timing {
    pub dur: i64,
    pub n: usize,
    pub iv: crate::document::fixed::Arr<(i64, i64, i64), MAX_IV>,
}

fn timing(t: &Tag, s: &Src, doc: u8, depth: u8) -> Result<Option<Timing>, Fail> {
    let at = t.at;
    let a = |n: &[u8]| attr(t.attrs, n);
    let mut begins = Inst {
        n: 0,
        t: crate::document::fixed::Arr([0; MAX_INST]),
    };
    let mut ends = Inst {
        n: 0,
        t: crate::document::fixed::Arr([0; MAX_INST]),
    };
    match a(b"begin") {
        Some(v) => times(v, at, s, doc, depth, false, &mut begins)?,
        None => begins.add(0, at)?,
    }
    if let Some(v) = a(b"end") {
        times(v, at, s, doc, depth, true, &mut ends)?;
    }
    let dur = match a(b"dur").map(trim) {
        Some(v) if !eq_ci(v, b"indefinite") && !eq_ci(v, b"media") => {
            clock(v).filter(|&d| d > 0).unwrap_or(0)
        }
        _ => 0,
    };
    let count = match a(b"repeatCount").map(trim) {
        Some(v) if eq_ci(v, b"indefinite") => Some(f64::INFINITY),
        Some(v) => {
            let mut i = 0;
            number(v, &mut i).filter(|&n| n > 0.0 && i == v.len())
        }
        None => None,
    };
    let rdur = match a(b"repeatDur").map(trim) {
        Some(v) if eq_ci(v, b"indefinite") => Some(NEVER),
        Some(v) => clock(v).filter(|&d| d > 0),
        None => None,
    };
    // The repeat duration (the reference browser's `GetRepeatDuration`).
    let by_count = |c: f64| {
        if dur == 0 || c.is_infinite() {
            NEVER
        } else {
            floor(dur as f64 * c + 0.5) as i64
        }
    };
    let repeat = match (count, rdur) {
        (Some(c), Some(r)) => by_count(c).min(r),
        (Some(c), None) => by_count(c),
        (None, Some(r)) => r,
        (None, None) if dur == 0 => NEVER,
        (None, None) => dur,
    };
    // `min` and `max` (the reference browser's `ApplyMinAndMax`): an invalid `min` is 0,
    // an invalid `max` indefinite; ignored where `max` < `min`.
    let min = a(b"min").and_then(clock).filter(|&m| m >= 0).unwrap_or(0);
    let max = a(b"max")
        .and_then(clock)
        .filter(|&m| m > 0)
        .unwrap_or(NEVER);
    // The active end of an interval from `b` to the end time `e`
    // (`CalcActiveEnd`).
    let active_end = |b: i64, e: i64| {
        let mut d = if e != NEVER {
            repeat.min(e - b)
        } else {
            repeat
        };
        if max >= min {
            d = d.max(min).min(max);
        }
        if d == NEVER {
            NEVER
        } else {
            b.saturating_add(d)
        }
    };
    // `restart`: 0 always, 1 `whenNotActive`, 2 `never`.
    let restart = match a(b"restart").map(trim) {
        Some(v) if v == b"never" => 2,
        Some(v) if v == b"whenNotActive" => 1,
        _ => 0,
    };
    let mut out = Timing {
        dur,
        n: 0,
        iv: crate::document::fixed::Arr([(0, 0, 0); MAX_IV]),
    };
    let mut after = i64::MIN;
    let mut zero = false;
    for _ in 0..4 * MAX_INST {
        if restart == 2 && out.n > 0 {
            break;
        }
        let Some(b) = begins.next(after, false) else {
            break;
        };
        // No coincident intervals of no duration.
        let mut e = ends.next(b, false);
        if zero && e == Some(after) {
            e = ends.next(b, true);
        }
        if e.is_none() && ends.n > 0 {
            // Every end before it: no interval.
            break;
        }
        let mut end = active_end(b, e.unwrap_or(NEVER));
        if zero && end == after {
            after = b + 1;
            zero = false;
            continue;
        }
        zero = b == end;
        if end <= 0 && !(b == 0 && end == 0) {
            // Over before the document begins.
            if restart == 2 {
                break;
            }
            after = end;
            continue;
        }
        // A later begin ends it early (`restart="always"`).
        if let Some(nb) = begins.next(b, true).filter(|&nb| restart == 0 && nb < end) {
            end = nb;
        }
        if out.n == MAX_IV {
            return fail(
                at,
                msg!(b"an SVG animation with more begin or end times, or more intervals, than Prism holds (16 times, 8 intervals)"),
            );
        }
        let sampled = if end == NEVER {
            repeat
        } else {
            (end - b).min(repeat)
        };
        out.iv[out.n] = (b, sampled, end);
        out.n += 1;
        if end == NEVER {
            break;
        }
        after = end;
    }
    Ok((out.n > 0).then_some(out))
}

/// The numbers of a `;` item, at most 4.
fn numbers(v: &[u8]) -> Option<([f64; 4], usize)> {
    let v = trim(v);
    let mut out = [0.0; 4];
    let (mut i, mut n) = (0, 0);
    while i < v.len() {
        if n == 4 {
            return None;
        }
        out[n] = number(v, &mut i)?;
        n += 1;
        while i < v.len() && (is_ws(v[i]) || v[i] == b',') {
            i += 1;
        }
    }
    (n > 0).then_some((out, n))
}

/// What an animation's value is, for the attribute it sets.
struct Ctx {
    what: u8,
    kind: u8,
    /// `currentColor`, where it is the SVG's own colour.
    current: Option<[u8; 4]>,
}

/// One value: its comps, and whether it interpolates.
fn value(c: &Ctx, v: &[u8], at: usize) -> Result<Option<([f64; 4], bool)>, Fail> {
    let v = trim(v);
    let bad = || -> Result<Option<([f64; 4], bool)>, Fail> {
        fail(at, msg!(b"an SVG animation value Prism does not read"))
    };
    match c.what {
        W_FILL | W_STROKE => {
            let rgba = |k: [u8; 4]| [k[0] as f64, k[1] as f64, k[2] as f64, k[3] as f64];
            if eq_ci(v, b"none") {
                return Ok(Some(([0.0; 4], false)));
            }
            if eq_ci(v, b"currentcolor") {
                return match c.current {
                    Some(k) => Ok(Some((rgba(k), true))),
                    None => fail(
                        at,
                        msg!(b"an SVG animation to `currentColor` where the colour is the page's is not run by Prism yet"),
                    ),
                };
            }
            if v.len() > 4 && eq_ci(crate::document::fixed::at(v, ..4), b"url(")
                || eq_ci(v, b"inherit")
            {
                return fail(
                    at,
                    msg!(b"an SVG animation of a paint to a paint server or `inherit` is not run by Prism yet"),
                );
            }
            match colour(v) {
                Some(k) => Ok(Some((rgba(k), true))),
                None => bad(),
            }
        }
        W_FILL_OP | W_STROKE_OP | W_OPACITY => {
            let mut i = 0;
            let Some(n) = number(v, &mut i) else {
                return bad();
            };
            let n = match as_word(trim(crate::document::fixed::at(v, i..))) {
                "" => n,
                "%" => n / 100.0,
                _ => return bad(),
            };
            Ok(Some(([n, 0.0, 0.0, 0.0], true)))
        }
        w if w >= W_X => {
            // A length in px or an absolute unit (not a percentage).
            match length(v, f64::NAN).filter(|x| x.is_finite()) {
                Some(x) => Ok(Some(([x, 0.0, 0.0, 0.0], true))),
                None => fail(
                    at,
                    msg!(b"an SVG animation of a shape's geometry to a value that is not a number or a length in px or an absolute unit is not run by Prism yet"),
                ),
            }
        }
        W_DISPLAY => Ok(Some((
            [if eq_ci(v, b"none") { 0.0 } else { 255.0 }, 0.0, 0.0, 0.0],
            false,
        ))),
        W_VISIBILITY => {
            let shown = if eq_ci(v, b"visible") {
                255.0
            } else if eq_ci(v, b"hidden") || eq_ci(v, b"collapse") {
                0.0
            } else {
                return bad();
            };
            Ok(Some(([shown, 0.0, 0.0, 0.0], false)))
        }
        _ => {
            // animateTransform: the type's parameters.
            let Some((mut p, n)) = numbers(v) else {
                return bad();
            };
            let ok = match c.kind {
                SK_TRANSLATE => {
                    if n == 1 {
                        p[1] = 0.0;
                    }
                    n <= 2
                }
                SK_SCALE => {
                    if n == 1 {
                        p[1] = p[0];
                    }
                    n <= 2
                }
                SK_ROTATE => {
                    p[0] *= PI / 180.0;
                    n == 1 || n == 3
                }
                _ => {
                    p[0] *= PI / 180.0;
                    n == 1
                }
            };
            if !ok {
                return bad();
            }
            Ok(Some((p, true)))
        }
    }
}

/// `;`-separated items, as the reference browser splits them (white space around
/// each; an empty item is an error).
fn items(v: &[u8], mut f: impl FnMut(usize, &[u8]) -> Result<bool, Fail>) -> Result<bool, Fail> {
    let v = trim(v);
    let v = v.strip_suffix(b";").unwrap_or(v);
    for (k, it) in v.split(|&c| c == b';').enumerate() {
        if k >= MAX_KEYS || trim(it).is_empty() || !f(k, trim(it))? {
            return Ok(false);
        }
    }
    Ok(true)
}

/// The geometry attribute `n` names (`W_X` ...), if it is one Prism
/// animates.
fn geometry(n: &[u8]) -> Option<u8> {
    Some(match as_word(n) {
        "x" => W_X,
        "y" => W_Y,
        "width" => W_WIDTH,
        "height" => W_HEIGHT,
        "cx" => W_CX,
        "cy" => W_CY,
        "r" => W_R,
        "x1" => W_X1,
        "y1" => W_Y1,
        "x2" => W_X2,
        "y2" => W_Y2,
        _ => return None,
    })
}

/// Read the animation element `t` of an element whose `currentColor`
/// is `current`, in `s` (document `doc`, read to `lim`): `None` when
/// The reference browser would not run it (an attribute it ignores, an error in its
/// values or times, a begin that never comes).
fn read(
    t: &Tag,
    current: Option<[u8; 4]>,
    s: &Src,
    doc: u8,
    lim: usize,
) -> Result<Option<Anim>, Fail> {
    let at = t.at;
    let a = |n: &[u8]| attr(t.attrs, n);
    let name = t.name;
    let motion = eq_ci(name, b"animateMotion");
    if eq_ci(name, b"animateColor") || eq_ci(name, b"discard") {
        // The reference browser implements neither: the element does nothing.
        return Ok(None);
    }
    let transform = eq_ci(name, b"animateTransform") || motion;
    let set = eq_ci(name, b"set");
    // `animateMotion` sets the motion transform, whatever it names.
    let aname = match motion {
        true => Some(&b"transform"[..]),
        false => a(b"attributeName").map(trim),
    };
    let Some(aname) = aname else {
        return Ok(None);
    };
    let atype = match motion {
        true => &b"auto"[..],
        false => a(b"attributeType").map(trim).unwrap_or(b"auto"),
    };
    let css = eq_ci(atype, b"CSS");
    let mut out = ANIM0;
    out.at = at;
    out.what = if transform {
        if css || !eq_ci(aname, b"transform") {
            // The reference browser animates only `transform` this way.
            return Ok(None);
        }
        W_TRANSFORM
    } else if aname == b"fill" {
        W_FILL
    } else if aname == b"stroke" {
        W_STROKE
    } else if aname == b"fill-opacity" {
        W_FILL_OP
    } else if aname == b"stroke-opacity" {
        W_STROKE_OP
    } else if aname == b"opacity" {
        W_OPACITY
    } else if aname == b"display" {
        W_DISPLAY
    } else if aname == b"visibility" {
        W_VISIBILITY
    } else if let Some(w) = geometry(aname) {
        w
    } else if css
        && (aname == b"href" || aname == b"xlink:href" || aname == b"class" || aname == b"id")
    {
        // Not a CSS property: the reference browser runs nothing.
        return Ok(None);
    } else {
        return fail(
            at,
            msg!(b"an SVG animation of this attribute is not run by Prism yet (fill, stroke, their opacities, opacity, display, visibility, transform, and x, y, width, height, cx, cy, r, x1, y1, x2 and y2 are)"),
        );
    };
    if eq_ci(atype, b"XML") && out.what != W_TRANSFORM && out.what < W_X {
        return fail(
            at,
            msg!(b"an SVG animation of a presentation attribute as XML (`attributeType=\"XML\"`) is not run by Prism yet"),
        );
    }
    out.kind = if !transform {
        0
    } else if motion {
        SK_MOTION
    } else {
        match a(b"type").map(trim) {
            None => SK_TRANSLATE,
            Some(v) if v == b"translate" => SK_TRANSLATE,
            Some(v) if v == b"scale" => SK_SCALE,
            Some(v) if v == b"rotate" => SK_ROTATE,
            Some(v) if v == b"skewX" => SK_SKEW_X,
            Some(v) if v == b"skewY" => SK_SKEW_Y,
            // An unknown type is an error: nothing runs.
            Some(_) => return Ok(None),
        }
    };
    let cx = Ctx {
        what: out.what,
        kind: out.kind,
        current,
    };
    // Timing.
    let Some(tm) = timing(t, s, doc, 0)? else {
        return Ok(None);
    };
    (out.begin, out.dur, out.active) = (tm.iv[0].0, tm.dur, tm.iv[0].1);
    out.niv = tm.n;
    for (o, iv) in out
        .iv
        .iter_mut()
        .zip(crate::document::fixed::at(&tm.iv, ..tm.n))
    {
        *o = (iv.0, iv.1);
    }
    out.freeze = match a(b"fill").map(trim) {
        Some(v) => v == b"freeze",
        None => false,
    };
    out.additive = a(b"additive").map(trim).is_some_and(|v| v == b"sum");
    out.accumulate = a(b"accumulate").map(trim).is_some_and(|v| v == b"sum");
    out.calc = match a(b"calcMode").map(trim) {
        Some(v) if v == b"discrete" => C_DISCRETE,
        Some(v) if v == b"linear" => C_LINEAR,
        Some(v) if v == b"spline" => C_SPLINE,
        Some(v) if v == b"paced" => C_PACED,
        _ if motion => C_PACED,
        _ => C_LINEAR,
    };
    if set {
        out.calc = C_DISCRETE;
        out.additive = false;
        out.accumulate = false;
    }
    // Values: `values`, else `from`, `to` and `by`.
    let mut ok = true;
    let mut vals = [([0.0; 4], true); MAX_KEYS];
    let mut n = 0;
    if motion {
        n = motion_keys(t, &mut out, &mut vals, s, doc, lim)?;
    } else if let Some(v) = a(b"values").filter(|_| !set) {
        ok = items(v, |k, it| {
            vals[k] = match value(&cx, it, at)? {
                Some(x) => x,
                None => return Ok(false),
            };
            n = k + 1;
            Ok(true)
        })?;
    } else {
        let one = |n: &[u8]| -> Result<Option<([f64; 4], bool)>, Fail> {
            match a(n) {
                Some(v) => value(&cx, v, at),
                None => Ok(None),
            }
        };
        let (from, to, by) = if set {
            (None, one(b"to")?, None)
        } else {
            (one(b"from")?, one(b"to")?, one(b"by")?)
        };
        match (from, to, by) {
            (f, Some(t), _) if set || f.is_none() => {
                if set {
                    vals[0] = t;
                    n = 1;
                } else {
                    // A `to` animation: from the underlying value.
                    out.to_anim = true;
                    out.additive = false;
                    out.accumulate = false;
                    vals[1] = t;
                    n = 2;
                }
            }
            (Some(f), Some(t), _) => {
                vals[0] = f;
                vals[1] = t;
                n = 2;
            }
            (f, None, Some(b)) => {
                if !b.1
                    || f.is_some_and(|f| !f.1)
                    || cx.what == W_DISPLAY
                    || cx.what == W_VISIBILITY
                {
                    return Ok(None);
                }
                if out.what == W_TRANSFORM && out.kind == SK_SCALE {
                    return fail(
                        at,
                        msg!(b"a `by` animation of `scale` is not run by Prism yet"),
                    );
                }
                let f = f.map_or([0.0; 4], |f| f.0);
                if from.is_none() {
                    // A `by` animation is additive (SMIL 3 §3.2.2).
                    out.additive = true;
                }
                vals[0] = (f, true);
                let mut s = f;
                for (x, y) in s.iter_mut().zip(b.0) {
                    *x += y;
                }
                vals[1] = (s, true);
                n = 2;
            }
            _ => return Ok(None),
        }
    }
    if !ok || n == 0 {
        return Ok(None);
    }
    out.n = n;
    for (k, (v, interp)) in (*crate::document::fixed::at(&vals[..], ..n))
        .iter()
        .enumerate()
    {
        out.vals[k] = *v;
        out.discrete_only |= !interp;
    }
    if out.what == W_DISPLAY || out.what == W_VISIBILITY {
        out.discrete_only = true;
        out.additive = false;
        out.accumulate = false;
        if out.calc != C_DISCRETE && out.what == W_VISIBILITY && n > 1 {
            return fail(
                at,
                msg!(b"an SVG animation of `visibility` that is not discrete is not run by Prism yet"),
            );
        }
    }
    if matches!(out.what, W_FILL | W_STROKE) {
        if out.additive || out.accumulate {
            return fail(
                at,
                msg!(b"an additive or accumulating SVG colour animation is not run by Prism yet"),
            );
        }
        let a0 = out.vals[n - 1][3];
        let from = out.to_anim as usize;
        if !out.discrete_only && out.vals[from..n].iter().any(|v| v[3] != a0) {
            return fail(at, msg!(b"an SVG colour animation whose opacity changes between values is not run by Prism yet"));
        }
    }
    if out.what == W_TRANSFORM && out.accumulate {
        let centred =
            out.kind == SK_ROTATE && out.vals[..n].iter().any(|v| v[1] != 0.0 || v[2] != 0.0);
        if out.kind == SK_SCALE || centred {
            return fail(
                at,
                msg!(
                    b"an accumulating `scale`, or `rotate` about a point, is not run by Prism yet"
                ),
            );
        }
    }
    if out.to_anim && out.what == W_TRANSFORM {
        return fail(
            at,
            msg!(b"a `to` animation of `transform` is not run by Prism yet"),
        );
    }
    if out.dur == 0 && !set && n > 1 {
        return fail(
            at,
            msg!(b"an SVG animation with no simple duration (`dur` missing, indefinite or invalid) is not run by Prism yet"),
        );
    }
    // keyTimes and keySplines (SVG Animations 2 §2.5): an error in them
    // stops the animation (the reference browser).
    let calc = if out.discrete_only {
        C_DISCRETE
    } else {
        out.calc
    };
    if let Some(v) = a(b"keyTimes").filter(|_| calc != C_PACED && !set) {
        let mut kt = [0.0; MAX_KEYS];
        let mut m = 0;
        let ok = items(v, |k, it| {
            let mut i = 0;
            let Some(x) = number(it, &mut i).filter(|_| i == it.len()) else {
                return Ok(false);
            };
            if !(0.0..=1.0).contains(&x) || (k > 0 && x < kt[k - 1]) {
                return Ok(false);
            }
            kt[k] = x;
            m = k + 1;
            Ok(true)
        })?;
        let ends = kt[0] == 0.0
            && (calc == C_DISCRETE || (*crate::document::fixed::at(&kt[..], m.max(1) - 1)) == 1.0);
        if !ok || m != n || !ends {
            return Ok(None);
        }
        out.times = Some(kt);
    }
    if calc == C_SPLINE {
        let Some(v) = a(b"keySplines") else {
            return Ok(None);
        };
        let mut m = 0;
        let ok = items(v, |k, it| {
            let Some((p, c)) = numbers(it) else {
                return Ok(false);
            };
            if c != 4 || p.iter().any(|x| !(0.0..=1.0).contains(x)) {
                return Ok(false);
            }
            out.splines[k] = p;
            m = k + 1;
            Ok(true)
        })?;
        if !ok || m + 1 != n {
            return Ok(None);
        }
    }
    if calc == C_PACED && n < 2 {
        return Ok(None);
    }
    Ok(Some(out))
}

/// An `animateMotion`'s values into `vals` (their count; 0: nothing
/// runs), as the reference browser builds them (`SVGMotionSMILAnimationFunction`):
/// distances along its path (an `mpath`'s, its `path`, or the polyline
/// through `values`, `from`, `to` and `by`): its `keyPoints` of the
/// path's length, else for paced motion the path's two ends, else the
/// ends of its drawn segments. The slot's keys follow the path between
/// them (`Canvas::motion`).
fn motion_keys(
    t: &Tag,
    out: &mut Anim,
    vals: &mut [([f64; 4], bool); MAX_KEYS],
    s: &Src,
    doc: u8,
    lim: usize,
) -> Result<usize, Fail> {
    let at = t.at;
    let a = |n: &[u8]| attr(t.attrs, n);
    if out.accumulate || out.calc == C_SPLINE {
        return fail(
            at,
            msg!(b"an accumulating or `spline` `animateMotion` is not run by Prism yet"),
        );
    }
    let place = |v: &[u8]| {
        (
            (v.as_ptr() as usize - s.mem.as_ptr() as usize) as u32,
            v.len() as u32,
        )
    };
    // The path: the first `mpath`'s, else `path`, else the points.
    let mut mp = None;
    children(s.mem, at, lim, |c| {
        if mp.is_none() && eq_ci(c.name, b"mpath") {
            mp = Some(attr(c.attrs, b"href").or(attr(c.attrs, b"xlink:href")));
        }
        Ok(())
    })?;
    if let Some(h) = mp {
        let Some(el) = h
            .map(|h| Canvas::lookup(s, h, doc, at))
            .transpose()?
            .flatten()
        else {
            return Ok(0);
        };
        let p = tag_at(s.mem, el.1)?;
        if !eq_ci(p.name, b"path") {
            return fail(
                at,
                msg!(b"an `animateMotion` along an `mpath` naming an element other than a `path` is not run by Prism yet"),
            );
        }
        // Its `d` as its `style` sets it (the reference browser reads the property).
        let d = attr(p.attrs, b"d");
        if prop_of(&[], s.mem, &p, b"d").map(|v| v.as_ptr()) != d.map(|v| v.as_ptr()) {
            return fail(
                at,
                msg!(b"an `animateMotion` along an `mpath` naming a `path` whose `d` its `style` sets is not run by Prism yet"),
            );
        }
        out.path = place(d.unwrap_or(b""));
    } else if let Some(d) = a(b"path") {
        out.path = place(d);
    } else {
        let pair = |v: &[u8]| numbers(v).filter(|x| x.1 == 2).map(|x| [x.0[0], x.0[1]]);
        let p = &mut out.splines;
        let mut m = 0;
        if let Some(v) = a(b"values") {
            let ok = items(v, |k, it| {
                match pair(it) {
                    Some(q) => p[k][..2].copy_from_slice(&q),
                    None => return Ok(false),
                }
                m = k + 1;
                Ok(true)
            })?;
            if !ok {
                return Ok(0);
            }
        } else {
            let get = |n: &[u8]| a(n).map(|v| pair(v).ok_or(()));
            let (Ok(from), Ok(to), Ok(by)) = (
                get(b"from").transpose(),
                get(b"to").transpose(),
                get(b"by").transpose(),
            ) else {
                return Ok(0);
            };
            // A `to` animation runs from the underlying motion, none.
            let f = from.unwrap_or([0.0; 2]);
            let end = match (to, by) {
                (Some(q), _) => q,
                (None, Some(b)) => [f[0] + b[0], f[1] + b[1]],
                _ => return Ok(0),
            };
            p[0][..2].copy_from_slice(&f);
            p[1][..2].copy_from_slice(&end);
            m = 2;
        }
        out.npts = m;
    }
    let mut g = Geo::new();
    g.build(out, s.mem);
    if g.n == 0 {
        return Ok(0);
    }
    // `rotate`.
    (out.auto, out.turn) = match a(b"rotate").map(trim) {
        None => (false, 0.0),
        Some(v) if v == b"auto" => (true, 0.0),
        Some(v) if v == b"auto-reverse" => (true, PI),
        Some(v) => {
            let mut i = 0;
            match number(v, &mut i).filter(|_| i == v.len()) {
                Some(x) => (false, x * PI / 180.0),
                None => {
                    return fail(
                        at,
                        msg!(b"an `animateMotion` `rotate` other than `auto`, `auto-reverse` or a number is not run by Prism yet"),
                    )
                }
            }
        }
    };
    if out.auto && g.total == 0.0 {
        return fail(
            at,
            msg!(b"an `animateMotion` with `rotate=\"auto\"` along a segment of no length is not run by Prism yet"),
        );
    }
    // The values: distances along the path.
    let mut n = 0;
    let mut put = |d: f64| {
        (*crate::document::fixed::at_mut(&mut vals[..], n)) = ([d, 0.0, 0.0, 0.0], true);
        n += 1;
    };
    if let Some(v) = a(b"keyPoints") {
        let mut kp = [0.0; MAX_KEYS];
        let mut m = 0;
        let ok = items(v, |k, it| {
            let mut i = 0;
            match number(it, &mut i).filter(|x| i == it.len() && (0.0..=1.0).contains(x)) {
                Some(x) => kp[k] = x,
                None => return Ok(false),
            }
            m = k + 1;
            Ok(true)
        })?;
        // Paced motion ignores `keyTimes`; else as many as the points.
        if !ok || out.calc != C_PACED && a(b"keyTimes").is_none() {
            return Ok(0);
        }
        for x in crate::document::fixed::at(&kp, ..m) {
            put(x * g.total);
        }
    } else if out.calc == C_PACED {
        put(0.0);
        put(g.total);
    } else {
        if g.nv > MAX_KEYS {
            return fail(
                at,
                msg!(b"an `animateMotion` with more points and corners than Prism holds (16 keys) is not run by Prism yet"),
            );
        }
        for d in crate::document::fixed::at(&g.vert, ..g.nv) {
            put(*d);
        }
    }
    out.additive = false;
    out.to_anim = false;
    Ok(n)
}

// --- Motion paths ----------------------------------------------------------------

/// Segments one motion path holds (an arc is up to four).
const MAX_SEG: usize = 64;
/// Keys one motion slot holds (a table's count is a byte).
const MAX_MK: usize = 240;
/// How far a motion's chords may stray from its curves, px.
const MOTION_TOL: f64 = 1.0 / 16.0;

type Pt = (f64, f64);

/// A motion path as the reference browser measures it (`gfx::FlattenedPath`, curves
/// flattened finely enough to be the curves): moves, lines and cubics
/// (quadratics raised, arcs cut as `SVGArcConverter` cuts them), each
/// from where the last ends, the distance where it starts and its
/// length; the distances at the ends of its drawn segments after 0
/// (`SVGPathData`'s vertices: moves are not, closes are), `nv` of them.
struct Geo {
    n: usize,
    /// 0 a move, 1 a line, 2 a cubic.
    k: crate::document::fixed::Arr<u8, MAX_SEG>,
    p: crate::document::fixed::Arr<[Pt; 4], MAX_SEG>,
    d0: crate::document::fixed::Arr<f64, MAX_SEG>,
    len: crate::document::fixed::Arr<f64, MAX_SEG>,
    vert: crate::document::fixed::Arr<f64, MAX_KEYS>,
    nv: usize,
    total: f64,
    cur: Pt,
}

/// Cubic `p`'s derivative at `t`.
fn velocity(p: &[Pt; 4], t: f64) -> Pt {
    let u = 1.0 - t;
    let (a, b, c) = (3.0 * u * u, 6.0 * u * t, 3.0 * t * t);
    (
        a * (p[1].0 - p[0].0) + b * (p[2].0 - p[1].0) + c * (p[3].0 - p[2].0),
        a * (p[1].1 - p[0].1) + b * (p[2].1 - p[1].1) + c * (p[3].1 - p[2].1),
    )
}

/// Cubic `p`'s length from `t0` to `t1` (Gauss-Legendre, five points in
/// each of `k` parts).
fn arc_len(p: &[Pt; 4], t0: f64, t1: f64, k: usize) -> f64 {
    const X: [f64; 5] = [
        0.0,
        -0.538_469_310_105_683,
        0.538_469_310_105_683,
        -0.906_179_845_938_664,
        0.906_179_845_938_664,
    ];
    const W: [f64; 5] = [
        0.568_888_888_888_889,
        0.478_628_670_499_366,
        0.478_628_670_499_366,
        0.236_926_885_056_189,
        0.236_926_885_056_189,
    ];
    let h = (t1 - t0) / k as f64;
    let mut sum = 0.0;
    for j in 0..k {
        let m = t0 + h * (j as f64 + 0.5);
        for (x, w) in X.iter().zip(W) {
            let v = velocity(p, m + x * h / 2.0);
            sum += w * hypot(v.0, v.1) * h / 2.0;
        }
    }
    sum
}

impl Geo {
    /// An empty path (its vertices 0 alone).
    fn new() -> Geo {
        Geo {
            n: 0,
            k: crate::document::fixed::Arr([0; MAX_SEG]),
            p: crate::document::fixed::Arr([[(0.0, 0.0); 4]; MAX_SEG]),
            d0: crate::document::fixed::Arr([0.0; MAX_SEG]),
            len: crate::document::fixed::Arr([0.0; MAX_SEG]),
            vert: crate::document::fixed::Arr([0.0; MAX_KEYS]),
            nv: 1,
            total: 0.0,
            cur: (0.0, 0.0),
        }
    }

    /// Add a segment of kind `k` to `q` (a cubic's control points `c`).
    fn seg(&mut self, k: u8, c: [Pt; 2], q: Pt) {
        let a = self.cur;
        if self.n == MAX_SEG {
            // Past what Prism holds: refused by its key count.
            self.nv = usize::MAX;
            return;
        }
        let third = |t: f64| (a.0 + (q.0 - a.0) * t, a.1 + (q.1 - a.1) * t);
        let p = if k == 2 {
            [a, c[0], c[1], q]
        } else {
            [a, third(1.0 / 3.0), third(2.0 / 3.0), q]
        };
        let len = match k {
            0 => 0.0,
            1 => hypot(q.0 - a.0, q.1 - a.1),
            _ => arc_len(&p, 0.0, 1.0, 16),
        };
        let i = self.n;
        (self.k[i], self.p[i], self.d0[i], self.len[i]) = (k, p, self.total, len);
        self.n += 1;
        self.total += len;
        if k > 0 {
            if let Some(v) = self.vert.get_mut(self.nv) {
                *v = self.total;
            }
            self.nv = self.nv.saturating_add(1);
        }
        self.cur = q;
    }

    /// Build the path of motion `a` (its `d` in `mem`, or its points).
    /// Path data is read up to an error, as the reference browser draws it.
    fn build(&mut self, a: &Anim, mem: &[u8]) {
        if a.path.1 == 0 {
            for (k, p) in a.splines[..a.npts].iter().enumerate() {
                self.seg(if k == 0 { 0 } else { 1 }, [(0.0, 0.0); 2], (p[0], p[1]));
            }
            return;
        }
        let d = mem
            .get(a.path.0 as usize..(a.path.0 + a.path.1) as usize)
            .unwrap_or(b"");
        let mut i = 0;
        let mut cmd = 0u8;
        let mut start = (0.0, 0.0);
        let mut ctl = (0.0, 0.0);
        let mut prev = 0u8;
        loop {
            while i < d.len() && (is_ws(d[i]) || d[i] == b',') {
                i += 1;
            }
            let Some(&c) = d.get(i) else {
                return;
            };
            if c.is_ascii_alphabetic() {
                cmd = c;
                i += 1;
            }
            let up = cmd.to_ascii_uppercase();
            if self.n == 0 && up != b'M' {
                return;
            }
            let cur = self.cur;
            let o = if cmd.is_ascii_lowercase() {
                cur
            } else {
                (0.0, 0.0)
            };
            let mut v = [0.0; 7];
            let want = match up {
                b'Z' => 0,
                b'H' | b'V' => 1,
                b'M' | b'L' | b'T' => 2,
                b'S' | b'Q' => 4,
                b'C' => 6,
                b'A' => 7,
                _ => return,
            };
            for (j, x) in (*crate::document::fixed::at_mut(&mut v[..], ..want))
                .iter_mut()
                .enumerate()
            {
                let got = if up == b'A' && (j == 3 || j == 4) {
                    flag(d, &mut i).map(|f| f as u8 as f64)
                } else {
                    number(d, &mut i)
                };
                match got {
                    Some(n) => *x = n,
                    None => return,
                }
            }
            let pt = |x: f64, y: f64| (o.0 + x, o.1 + y);
            let refl = |k: &[u8]| {
                #[allow(
                    clippy::manual_contains,
                    reason = "slice::contains links memchr; the commands whose control point S and T reflect"
                )]
                let after = k.iter().any(|&c| c == prev);
                if after {
                    (2.0 * cur.0 - ctl.0, 2.0 * cur.1 - ctl.1)
                } else {
                    cur
                }
            };
            match up {
                b'M' => {
                    start = pt(v[0], v[1]);
                    self.seg(0, [cur; 2], start);
                    cmd = if cmd == b'm' { b'l' } else { b'L' };
                }
                b'Z' => {
                    self.seg(1, [cur; 2], start);
                    cmd = 0;
                }
                b'L' => self.seg(1, [cur; 2], pt(v[0], v[1])),
                b'H' => self.seg(1, [cur; 2], (o.0 + v[0], cur.1)),
                b'V' => self.seg(1, [cur; 2], (cur.0, o.1 + v[0])),
                b'C' | b'S' => {
                    let (c1, k) = if up == b'C' {
                        (pt(v[0], v[1]), 2)
                    } else {
                        (refl(b"CS"), 0)
                    };
                    ctl = pt(v[k], v[k + 1]);
                    self.seg(2, [c1, ctl], pt(v[k + 2], v[k + 3]));
                }
                b'Q' | b'T' => {
                    let (q, k) = if up == b'Q' {
                        (pt(v[0], v[1]), 2)
                    } else {
                        (refl(b"QT"), 0)
                    };
                    let e = pt(v[k], v[k + 1]);
                    let r = |a: Pt| (a.0 + (q.0 - a.0) * 2.0 / 3.0, a.1 + (q.1 - a.1) * 2.0 / 3.0);
                    self.seg(2, [r(cur), r(e)], e);
                    ctl = q;
                }
                _ => self.arc(v, pt(v[5], v[6])),
            }
            prev = up;
        }
    }

    /// SVG's endpoint arc (`A`: radii, rotation, flags) to `e`, as
    /// cubics of at most a quarter turn (SVG 1.1 F.6.5).
    fn arc(&mut self, v: [f64; 7], e: Pt) {
        let s = self.cur;
        let (mut rx, mut ry) = (abs(v[0]), abs(v[1]));
        if s == e {
            return;
        }
        if rx == 0.0 || ry == 0.0 {
            return self.seg(1, [s; 2], e);
        }
        let (sphi, cphi) = sincos(v[2] * PI / 180.0);
        let (dx, dy) = ((s.0 - e.0) / 2.0, (s.1 - e.1) / 2.0);
        let x1 = cphi * dx + sphi * dy;
        let y1 = -sphi * dx + cphi * dy;
        let lambda = x1 * x1 / (rx * rx) + y1 * y1 / (ry * ry);
        if lambda > 1.0 {
            rx *= sqrt(lambda);
            ry *= sqrt(lambda);
        }
        let num = rx * rx * ry * ry - rx * rx * y1 * y1 - ry * ry * x1 * x1;
        let den = rx * rx * y1 * y1 + ry * ry * x1 * x1;
        let mut co = if den > 0.0 {
            sqrt((num / den).max(0.0))
        } else {
            0.0
        };
        let (large, sweep) = (v[3] != 0.0, v[4] != 0.0);
        if large == sweep {
            co = -co;
        }
        let (cx, cy) = (co * rx * y1 / ry, -co * ry * x1 / rx);
        let ang = |ux: f64, uy: f64, vx: f64, vy: f64| atan2(ux * vy - uy * vx, ux * vx + uy * vy);
        let (ux, uy) = ((x1 - cx) / rx, (y1 - cy) / ry);
        let a0 = ang(1.0, 0.0, ux, uy);
        let mut da = ang(ux, uy, (-x1 - cx) / rx, (-y1 - cy) / ry);
        if !sweep && da > 0.0 {
            da -= 2.0 * PI;
        } else if sweep && da < 0.0 {
            da += 2.0 * PI;
        }
        let (mx, my) = (
            cphi * cx - sphi * cy + (s.0 + e.0) / 2.0,
            sphi * cx + cphi * cy + (s.1 + e.1) / 2.0,
        );
        let n = ceil(abs(da) / (PI / 2.0)).max(1.0) as usize;
        let step = da / n as f64;
        let (sh, ch) = sincos(step / 4.0);
        let k = 4.0 / 3.0 * sh / ch;
        let on = |a: f64, h: f64| {
            let (s, c) = sincos(a);
            let (x, y) = (rx * (c - h * s), ry * (s + h * c));
            (mx + cphi * x - sphi * y, my + sphi * x + cphi * y)
        };
        for j in 0..n {
            let a = a0 + step * j as f64;
            let b = a + step;
            let end = if j + 1 == n { e } else { on(b, 0.0) };
            self.seg(2, [on(a, k), on(b, -k)], end);
        }
    }

    /// Segment `i`'s parameter `t` where it is `x` along.
    fn t_at(&self, i: usize, x: f64) -> f64 {
        if self.k[i] == 1 {
            return x / self.len[i];
        }
        let (mut lo, mut hi) = (0.0, 1.0);
        for _ in 0..48 {
            let m = (lo + hi) / 2.0;
            if arc_len(&self.p[i], 0.0, m, 4) < x {
                lo = m;
            } else {
                hi = m;
            }
        }
        (lo + hi) / 2.0
    }

    /// Segment `i` at `t`: the point and its direction.
    fn eval(&self, i: usize, t: f64) -> (Pt, Pt) {
        let p = self.p[i];
        let mut v = velocity(&p, t);
        if hypot(v.0, v.1) < 1e-9 {
            let a = cubic_at(p, (t - 1e-3).max(0.0));
            let b = cubic_at(p, (t + 1e-3).min(1.0));
            v = (b.0 - a.0, b.1 - a.1);
        }
        (cubic_at(p, t), v)
    }

    /// Where the reference browser places the motion `d` along (`ComputePointAtLength`):
    /// in the first drawn segment that ends past it, else at the path's
    /// last point, facing from where the last drawn segment or move
    /// started.
    fn at(&self, d: f64) -> (Pt, Pt) {
        let mut dir = (1.0, 0.0);
        for i in 0..self.n {
            let p = self.p[i];
            let v = (p[3].0 - p[0].0, p[3].1 - p[0].1);
            if self.k[i] == 0 {
                if v != (0.0, 0.0) {
                    dir = v;
                }
            } else if self.len[i] > 0.0 {
                if self.len[i] > d - self.d0[i] {
                    return self.eval(i, self.t_at(i, d - self.d0[i]));
                }
                dir = self.eval(i, 1.0).1;
            }
        }
        (self.cur, dir)
    }
}

/// A motion slot's keys (`Canvas::motion`): times and values.
pub(super) struct Dense {
    n: usize,
    t: crate::document::fixed::Arr<f64, MAX_MK>,
    v: crate::document::fixed::Arr<[f64; 4], MAX_MK>,
}

impl Canvas {
    /// The keys of motion `a` into `self.mo`: its values `k` (distances
    /// along its path, at their times) as points along the path, the
    /// path followed between them in chords within `MOTION_TOL` px at
    /// `scale` fx (1/64 px) a user unit (a corner or a jump two keys at
    /// one time).
    fn motion(&mut self, a: &Anim, k: &Keys, mem: &[u8], scale: f64) -> Result<(), Fail> {
        let mut g = Geo::new();
        g.build(a, mem);
        let tol = MOTION_TOL * 64.0 / scale;
        let mo = &mut self.mo;
        mo.n = 0;
        let mut push = |t: f64, (q, v): (Pt, Pt)| {
            let mut ang = a.turn + if a.auto { atan2(v.1, v.0) } else { 0.0 };
            if let Some(i) = mo.n.checked_sub(1) {
                let w = mo.v[i];
                ang += 2.0 * PI * floor((w[2] - ang) / (2.0 * PI) + 0.5);
                if mo.t[i] == t && abs(w[0] - q.0) + abs(w[1] - q.1) + abs(w[2] - ang) < 1e-9 {
                    return Ok(());
                }
            }
            if mo.n == MAX_MK {
                return fail(
                    a.at,
                    msg!(b"an `animateMotion` path longer or more curved than Prism holds (240 keys) is not run by Prism yet"),
                );
            }
            (mo.t[mo.n], mo.v[mo.n]) = (t, [q.0, q.1, ang, 0.0]);
            mo.n += 1;
            Ok(())
        };
        for i in 0..k.n {
            let (ta, da) = (k.t[i], k.v[i][0]);
            push(ta, g.at(da))?;
            if k.calc == C_DISCRETE || i + 1 == k.n {
                continue;
            }
            // Along the path to the next value, forwards or back.
            let (tb, db) = (k.t[i + 1], k.v[i + 1][0]);
            let (lo, hi) = (da.min(db), da.max(db));
            if lo == hi {
                continue;
            }
            let time = |x: f64| ta + (x - da) / (db - da) * (tb - ta);
            for j in 0..g.n {
                let s = if db < da { g.n - 1 - j } else { j };
                let (s0, l) = (g.d0[s], g.len[s]);
                if g.k[s] == 0 || l == 0.0 || s0 + l <= lo || s0 >= hi {
                    continue;
                }
                let p = g.p[s];
                let dd = hypot(
                    p[0].0 - 2.0 * p[1].0 + p[2].0,
                    p[0].1 - 2.0 * p[1].1 + p[2].1,
                )
                .max(hypot(
                    p[1].0 - 2.0 * p[2].0 + p[3].0,
                    p[1].1 - 2.0 * p[2].1 + p[3].1,
                ));
                let m = if g.k[s] == 1 {
                    1
                } else {
                    ceil(sqrt(0.75 * dd / tol)).clamp(1.0, MAX_MK as f64) as usize
                };
                // Its points within the interval, in the travel's order:
                // where it enters, its chords' ends, where it leaves.
                let (x0, x1) = (lo.max(s0) - s0, hi.min(s0 + l) - s0);
                let (e0, e1) = if db < da { (x1, x0) } else { (x0, x1) };
                push(time(s0 + e0), g.eval(s, g.t_at(s, e0)))?;
                for jj in 1..m {
                    let u = if db < da { m - jj } else { jj } as f64 / m as f64;
                    let x = arc_len(&p, 0.0, u, 4);
                    if x > x0 && x < x1 {
                        push(time(s0 + x), g.eval(s, u))?;
                    }
                }
                push(time(s0 + e1), g.eval(s, g.t_at(s, e1)))?;
            }
        }
        Ok(())
    }
}

/// Whether `c` animates the `href` of `<use>` `t` only to `data:` URLs,
/// which the reference browser does not load there (`svg.use-element.data-url-href.allowed`
/// is off): the animation changes nothing.
fn use_data_href(t: &Tag, c: &Tag) -> bool {
    let a = |n: &[u8]| attr(c.attrs, n);
    let data = |v: &[u8]| {
        trim(v)
            .get(..5)
            .is_some_and(|p| p.eq_ignore_ascii_case(b"data:"))
    };
    let named = a(b"attributeName")
        .map(trim)
        .is_some_and(|n| n == b"href" || n == b"xlink:href");
    let (mut any, mut all) = (false, true);
    let mut one = |v: Option<&[u8]>| {
        if let Some(v) = v {
            any = true;
            all &= data(v);
        }
    };
    one(a(b"to"));
    one(a(b"from"));
    one(a(b"by"));
    if let Some(v) = a(b"values") {
        any = true;
        all &= v
            .split(|&ch| ch == b';')
            .all(|it| trim(it).is_empty() || data(it));
    }
    eq_ci(t.name, b"use") && named && any && all
}

/// The `href` an animation element names its target by (SVG 2: `href`
/// over `xlink:href`), if it has one.
fn target_of<'a>(c: &Tag<'a>) -> Option<&'a [u8]> {
    attr(c.attrs, b"href")
        .or_else(|| attr(c.attrs, b"xlink:href"))
        .map(trim)
}

/// Each animation element animating `t`: its children that name no
/// other element, then (`hrefs`: the picture has them) those naming it
/// by `href="#id"` in its document, where it is the first with its id.
fn each_anim<'a>(
    s: &Src<'a>,
    doc: u8,
    lim: usize,
    t: &Tag,
    hrefs: bool,
    mut f: impl FnMut(&Tag<'a>, usize) -> Result<(), Fail>,
) -> Result<(), Fail> {
    children(s.mem, t.at, lim, |c| {
        if is_anim(c.name) && target_of(c).is_none() {
            f(c, lim)?;
        }
        Ok(())
    })?;
    let Some(id) = attr(t.attrs, b"id").filter(|_| hrefs) else {
        return Ok(());
    };
    let (a, b) = match (doc, s.file) {
        (1, Some((_, a, b))) => (a, b),
        _ => s
            .doc
            .iter()
            .copied()
            .find(|&(a, b)| (a..b).contains(&t.at))
            .unwrap_or((s.at, s.end)),
    };
    if find_id(s.mem, a, b, id)? != Some(t.at) {
        return Ok(());
    }
    let mut i = a;
    let mut buf = [0u8; MAX_ID];
    while let Some(c) = next_tag(crate::document::fixed::at(s.mem, ..b), &mut i)? {
        let named = target_of(&c)
            .and_then(|h| h.strip_prefix(b"#"))
            .and_then(|h| fragment(h, &mut buf))
            .is_some_and(|n| (*crate::document::fixed::at(&buf[..], ..n)) == *id);
        if !c.closing && is_anim(c.name) && named {
            f(&c, b)?;
        }
    }
    Ok(())
}

/// Where `St::anim` holds the animations of `what`, if a group's
/// content inherits it (fill, stroke, their opacities, visibility).
pub(super) fn inherited(what: u8) -> Option<usize> {
    match what {
        W_FILL..=W_STROKE_OP => Some(what as usize - 1),
        W_VISIBILITY => Some(4),
        _ => None,
    }
}

/// The animations animating `t` (`each_anim`) that set what `keep`
/// holds (`1 << what`), in priority order, into `out`, read for an
/// element whose `currentColor` is `current`.
#[allow(
    clippy::too_many_arguments,
    reason = "the source, the element and where it is read to, what is kept, and where to"
)]
pub(super) fn scan(
    s: &Src,
    doc: u8,
    lim: usize,
    t: &Tag,
    current: Option<[u8; 4]>,
    keep: u16,
    hrefs: bool,
    out: &mut [Anim],
) -> Result<usize, Fail> {
    let mut n = 0;
    each_anim(s, doc, lim, t, hrefs, |c, lim| {
        if use_data_href(t, c) {
            return Ok(());
        }
        if let Some(a) = read(c, current, s, doc, lim)?.filter(|a| keep & (1 << a.what) != 0) {
            // Each interval its own copy, placed by its begin.
            for &(begin, active) in crate::document::fixed::at(&a.iv, ..a.niv) {
                if n >= out.len() {
                    return fail(
                        c.at,
                        msg!(b"more SVG animations on one element than Prism holds (8)"),
                    );
                }
                out[n] = Anim { begin, active, ..a };
                n += 1;
            }
        }
        Ok(())
    })?;
    // Priority (SMIL's sandwich): by begin, then document order.
    (*crate::document::fixed::at_mut(&mut out[..], ..n)).sort_unstable_by_key(|a| (a.begin, a.at));
    Ok(n)
}

/// Where an animation of what its content inherits (`inherited`) on `t`
/// stands, if one does (read for `ancestors`: what a paint server, a
/// marker, a mask or a clip path draws inherits it, which Prism does not
/// animate).
pub(super) fn inherited_at(
    s: &Src,
    doc: u8,
    lim: usize,
    t: &Tag,
    hrefs: bool,
) -> Result<Option<usize>, Fail> {
    let mut hit = None;
    each_anim(s, doc, lim, t, hrefs, |c, _| {
        let n = attr(c.attrs, b"attributeName").map(trim).unwrap_or(b"");
        let inh = matches!(
            as_word(n),
            "fill" | "stroke" | "fill-opacity" | "stroke-opacity" | "visibility"
        );
        if inh && !eq_ci(c.name, b"animateMotion") {
            hit = hit.or(Some(c.at));
        }
        Ok(())
    })?;
    Ok(hit)
}

// --- Values at a time ----------------------------------------------------------

/// A slot's keys: their times and values in the session's units.
struct Keys {
    calc: u8,
    n: usize,
    t: crate::document::fixed::Arr<f64, MAX_KEYS>,
    v: crate::document::fixed::Arr<[f64; 4], MAX_KEYS>,
    acc: [f64; 4],
}

impl Keys {
    /// The value at simple progress `s` (0..1) in repeat `iter` of keys
    /// `kt`, `kv` (its own, or a motion's); `last` samples the end of
    /// the simple duration (as the reference browser samples it).
    #[allow(
        clippy::too_many_arguments,
        reason = "the keys sampled, the time, the repeat, and how many comps and splines"
    )]
    fn at(
        &self,
        kt: &[f64],
        kv: &[[f64; 4]],
        s: f64,
        iter: i64,
        last: bool,
        nc: usize,
        spl: &[[f64; 4]],
    ) -> [f64; 4] {
        let n = kt.len();
        let mut k = 0;
        if last {
            k = n - 1;
        } else {
            while k + 1 < n && kt[k + 1] <= s {
                k += 1;
            }
        }
        let mut v = *crate::document::fixed::at(kv, k);
        if self.calc != C_DISCRETE && k + 1 < n && kt[k + 1] > kt[k] {
            let mut p = (s - kt[k]) / (kt[k + 1] - kt[k]);
            if self.calc == C_SPLINE {
                p = spline(*crate::document::fixed::at(spl, k), p);
            }
            for (c, x) in (*crate::document::fixed::at_mut(&mut v[..], ..nc))
                .iter_mut()
                .enumerate()
            {
                *x += ((*crate::document::fixed::at(kv, k + 1))[c] - kv[k][c]) * p;
            }
        }
        for (x, a) in (*crate::document::fixed::at_mut(&mut v[..], ..nc))
            .iter_mut()
            .zip(crate::document::fixed::at(&self.acc, ..nc))
        {
            *x += a * iter as f64;
        }
        v
    }
}

/// `cubic-bezier` (x1 y1 x2 y2) at `x`, by bisection on its parameter.
fn spline(p: [f64; 4], x: f64) -> f64 {
    let b = |a: f64, c: f64, t: f64| {
        let u = 1.0 - t;
        3.0 * u * u * t * a + 3.0 * u * t * t * c + t * t * t
    };
    let (mut lo, mut hi) = (0.0, 1.0);
    for _ in 0..60 {
        let mid = (lo + hi) / 2.0;
        if b(p[0], p[2], mid) < x {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    b(p[1], p[3], (lo + hi) / 2.0)
}

/// How far apart two values are, for paced timing (the reference browser's
/// `ComputeDistance`).
fn distance(what: u8, kind: u8, a: &[f64; 4], b: &[f64; 4]) -> f64 {
    let d = |k: usize| a[k] - b[k];
    match what {
        W_FILL | W_STROKE => sqrt(d(0) * d(0) + d(1) * d(1) + d(2) * d(2)),
        W_TRANSFORM if matches!(kind, SK_TRANSLATE | SK_SCALE) => sqrt(d(0) * d(0) + d(1) * d(1)),
        _ => abs(d(0)),
    }
}

/// How a slot's values in the animated property's units become the
/// session's: comp `c` is `k[c]` times comp `src[c]`, plus `add[c]`.
#[derive(Clone, Copy)]
pub(super) struct Conv {
    pub src: [u8; 4],
    pub k: [f64; 4],
    pub add: [f64; 4],
}

/// The values as they are.
pub(super) const IDENT: Conv = Conv {
    src: [0, 1, 2, 3],
    k: [1.0; 4],
    add: [0.0; 4],
};

impl Conv {
    fn at(&self, v: [f64; 4]) -> [f64; 4] {
        let mut o = [0.0; 4];
        for (c, x) in o.iter_mut().enumerate() {
            *x = self.k[c] * v[self.src[c] as usize & 3] + self.add[c];
        }
        o
    }
}

/// What the session needs of a slot beyond its keys.
pub(super) struct Place {
    /// The record (its offset in the program) and the field's offset in
    /// it.
    pub rec: usize,
    pub field: u8,
    /// `SK_*`: comps written as bytes (up to `SK_BYTES`), or the
    /// transform function.
    pub kind: u8,
    /// For a transform: L and R (`anim::smil`).
    pub l: Tf,
    pub r: Tf,
    /// Its keys are `Canvas::mo`'s as they stand (`smil_line`'s).
    pub dense: bool,
}

impl Place {
    /// A field of `n` bytes at `field` in the record at `rec`.
    pub(super) fn bytes(rec: usize, field: u8, n: u8) -> Place {
        Place {
            rec,
            field,
            kind: n,
            l: ID,
            r: ID,
            dense: false,
        }
    }
}

impl Canvas {
    /// Add the slots of the element's animations (`sm[..n]`) of `w` at
    /// `p`, in priority order: one that adds to the underlying value
    /// (`additive`, `to`) only as the lowest (its underlying value is
    /// then the element's own, `base`). `none_base`: the underlying value
    /// does not interpolate (a paint `none`).
    pub(super) fn smil_slots(
        &mut self,
        n: usize,
        w: u8,
        p: &Place,
        base: [f64; 4],
        conv: &Conv,
        none_base: bool,
    ) -> Result<(), Fail> {
        for i in 0..n {
            let mut a = self.sm[i];
            if a.what != w {
                continue;
            }
            // Another animation's slots before it (its own intervals'
            // are not: each is its own copy).
            let below = self.sm[..i].iter().any(|b| b.what == w && b.at != a.at);
            if below && (a.additive || a.to_anim) {
                return fail(
                    a.at,
                    msg!(b"an additive or `to` SVG animation over another of the same attribute is not run by Prism yet"),
                );
            }
            if none_base && a.to_anim {
                a.discrete_only = true;
            }
            self.smil_slot(&a, p, base, conv, &[])?;
        }
        Ok(())
    }

    /// The `TRANSFORM` records of the element's `animateTransform`s
    /// (`sm[..n]`), in priority order, for an element whose parent's
    /// transform (user units to the program's) is `pt` and whose own is
    /// `own`: the content is recorded through both, and each record maps
    /// it to what the animation draws (`anim::smil`: L·A·R). One that
    /// replaces the transform: L = P, R = (P·B)^-1; one that adds to it:
    /// L = P·B, R = L^-1, after the replacement if there is one (lowest
    /// priority) .
    pub(super) fn smil_transforms(
        &mut self,
        n: usize,
        pt: Tf,
        own: Tf,
        mem: &[u8],
    ) -> Result<(), Fail> {
        let pb = pt.then(own);
        let mut k = 0;
        // Its animations (each interval of one is a copy of it), and
        // where each one's record is.
        let tf = |a: &Anim| a.what == W_TRANSFORM;
        let tfs = (0..n)
            .filter(|&i| tf(&self.sm[i]) && !self.sm[..i].iter().any(|b| b.at == self.sm[i].at))
            .count();
        let mut recs = [0usize; MAX_ANIMS];
        for i in 0..n {
            let a = self.sm[i];
            if !tf(&a) {
                continue;
            }
            let again = (0..i).find(|&j| self.sm[j].at == a.at);
            if tfs > 1 && (again.is_some() || self.sm[i + 1..n].iter().any(|b| b.at == a.at)) {
                return fail(
                    a.at,
                    msg!(b"an `animateTransform` or `animateMotion` that runs more than once beside another of its element is not run by Prism yet"),
                );
            }
            // The motion transform, outside the element's own (P·M·B):
            // L = P, R = P^-1, the only transform animation there.
            let motion = a.kind == SK_MOTION;
            if motion && tfs > 1 {
                return fail(
                    a.at,
                    msg!(b"an `animateMotion` beside another `animateMotion` or an `animateTransform` of its element is not run by Prism yet"),
                );
            }
            if k > 0 && again.is_none() && !a.additive {
                return fail(
                    a.at,
                    msg!(b"an `animateTransform` that replaces the transform over another of the element's is not run by Prism yet"),
                );
            }
            let Some(inv) = (if motion { pt } else { pb }).inverse() else {
                return fail(a.at, msg!(b"an `animateTransform` on an element whose transform collapses the plane is not run by Prism yet"));
            };
            let l = if a.additive && !motion { pb } else { pt };
            // In the level its element's SAVE opened.
            if let Some(d) = self.depth.checked_sub(1) {
                self.moving |= 1 << d;
            }
            // Its intervals after the first patch the first's record.
            let o = match again {
                Some(j) => recs[j],
                None => self.transform_rec(),
            };
            recs[i] = o;
            let p = Place {
                rec: o,
                field: 4,
                kind: a.kind,
                l,
                r: inv,
                dense: false,
            };
            self.smil_slot(&a, &p, [0.0; 4], &IDENT, mem)?;
            k += 1;
        }
        Ok(())
    }

    /// The `TRANSFORM` records of a shape's geometry animations
    /// (`sm[..n]`) for the shape `name` with `attrs`, drawn
    /// through `pb` (its parent's transform, then its own) in a viewport
    /// of `pct`: a move of `x`, `y`, `cx` or `cy` a translation, a size
    /// (`width`, `height`, `r`) a scale about the shape's corner or
    /// centre, each inside the element's transform (L = P·B·C, R = L^-1),
    /// the moves outside the sizes. What a scale would draw otherwise than
    /// The reference browser draws the size is refused: a stroke, rounded corners, a
    /// shape of no size, a size below zero. Returns the largest scale, by
    /// which its path is flattened finer.
    #[allow(
        clippy::too_many_arguments,
        reason = "the animations, the shape, its style and where it is drawn"
    )]
    pub(super) fn smil_geometry(
        &mut self,
        n: usize,
        name: &[u8],
        attrs: &[u8],
        st: &St,
        clipped: bool,
        pb: Tf,
        pct: (f64, f64),
    ) -> Result<f64, Fail> {
        if eq_ci(name, b"line") {
            let server = matches!(st.stroke, Paint::Url(_));
            return self.smil_line(n, attrs, st, clipped || server, pb, pct);
        }
        let rect = eq_ci(name, b"rect");
        let circle = eq_ci(name, b"circle");
        let round = eq_ci(name, b"ellipse") || circle;
        let len = |a: &[u8], of: f64| attr(attrs, a).and_then(|v| length(v, of)).unwrap_or(0.0);
        let (pw, ph) = pct;
        let (x0, y0) = if rect {
            (len(b"x", pw), len(b"y", ph))
        } else {
            (len(b"cx", pw), len(b"cy", ph))
        };
        let stroked = st.stroke != Paint::None && st.width > 0.0
            || self.sm[..n].iter().any(|a| a.what == W_STROKE);
        let server = matches!(st.fill, Paint::Url(_)) || matches!(st.stroke, Paint::Url(_));
        let mut k = 1.0f64;
        let mut recs = [0usize; MAX_ANIMS];
        for pass in 0..2 {
            for i in 0..n {
                let a = self.sm[i];
                let size = matches!(a.what, W_WIDTH | W_HEIGHT | W_R);
                if a.what < W_X || size != (pass == 1) {
                    continue;
                }
                let base = match a.what {
                    W_X | W_CX => x0,
                    W_Y | W_CY => y0,
                    W_WIDTH => len(b"width", pw),
                    W_HEIGHT => len(b"height", ph),
                    _ => len(b"r", sqrt((pw * pw + ph * ph) / 2.0)),
                };
                let own = if rect {
                    a.what <= W_HEIGHT
                } else {
                    round && (a.what == W_CX || a.what == W_CY || a.what == W_R && circle)
                };
                if !own {
                    return fail(
                        a.at,
                        msg!(b"an SVG animation of a geometry attribute other than a `rect`'s x, y, width and height, or a `circle`'s or `ellipse`'s cx, cy and r is not run by Prism yet"),
                    );
                }
                let rounded = attr(attrs, b"rx").is_some() || attr(attrs, b"ry").is_some();
                let below = a.vals[..a.n].iter().any(|v| v[0] < 0.0);
                let again = (0..i).find(|&j| self.sm[j].at == a.at);
                let other = self.sm[..i]
                    .iter()
                    .any(|b| b.what == a.what && b.at != a.at);
                if other
                    || clipped
                    || server
                    || size
                        && (stroked
                            || rounded && rect
                            || base <= 0.0
                            || below
                            || a.additive
                            || a.accumulate)
                {
                    return fail(
                        a.at,
                        msg!(b"an SVG animation of a shape's geometry is run by Prism only one to an attribute, on a shape with no clip, mask or paint server, and of a size only from above zero on a shape with no stroke, rounded corners or sum"),
                    );
                }
                let Some(inv) = pb.inverse() else {
                    return fail(a.at, msg!(b"an `animateTransform` on an element whose transform collapses the plane is not run by Prism yet"));
                };
                // In the level its element's SAVE opened.
                if let Some(d) = self.depth.checked_sub(1) {
                    self.moving |= 1 << d;
                }
                let c = Tf { e: x0, f: y0, ..ID };
                let (l, r) = if size {
                    let back = Tf {
                        e: -x0,
                        f: -y0,
                        ..ID
                    };
                    (pb.then(c), back.then(inv))
                } else {
                    (pb, inv)
                };
                // Its intervals after the first patch the first's record.
                let o = match again {
                    Some(j) => recs[j],
                    None => self.transform_rec(),
                };
                recs[i] = o;
                let p = Place {
                    rec: o,
                    field: 4,
                    kind: if size { SK_SCALE } else { SK_TRANSLATE },
                    l,
                    r,
                    dense: false,
                };
                // A move less the base; a size over it (1 the other way).
                let (across, down) = match a.what {
                    W_X | W_CX | W_WIDTH => (true, false),
                    W_Y | W_CY | W_HEIGHT => (false, true),
                    _ => (true, true),
                };
                let one = |on: bool| match (on, size) {
                    (true, false) => (1.0, -base),
                    (true, true) => (1.0 / base, 0.0),
                    (false, false) => (0.0, 0.0),
                    (false, true) => (0.0, 1.0),
                };
                let ((kx, ax), (ky, ay)) = (one(across), one(down));
                let conv = Conv {
                    src: [0; 4],
                    k: [kx, ky, 0.0, 0.0],
                    add: [ax, ay, 0.0, 0.0],
                };
                if size {
                    for v in crate::document::fixed::at(&a.vals, ..a.n) {
                        k = k.max(v[0] / base);
                    }
                }
                self.smil_slot(&a, &p, [base, 0.0, 0.0, 0.0], &conv, &[])?;
            }
        }
        Ok(k)
    }

    /// The `TRANSFORM` records of a `line`'s endpoint animations (`x1`,
    /// `y1`, `x2`, `y2`; `sm[..n]`), as the reference browser moves its ends: the line
    /// at its base turned and moved (a motion slot: its start and its
    /// angle) and stretched along itself (a scale slot), keys dense
    /// enough that their chords are the ends' straight paths, inside
    /// the element's transform (L = P·B·C, R = L^-1, C the base line's
    /// frame). Its animations run together (one timing). Refused: a line
    /// of no length, a sum, paced values, a clip, mask or paint server,
    /// markers, and, where it stretches, caps or dashes, which a stretch
    /// would draw otherwise than the reference browser draws them.
    fn smil_line(
        &mut self,
        n: usize,
        attrs: &[u8],
        st: &St,
        clipped: bool,
        pb: Tf,
        pct: (f64, f64),
    ) -> Result<f64, Fail> {
        let len = |a: &[u8], of: f64| attr(attrs, a).and_then(|v| length(v, of)).unwrap_or(0.0);
        let (pw, ph) = pct;
        let base = [
            len(b"x1", pw),
            len(b"y1", ph),
            len(b"x2", pw),
            len(b"y2", ph),
        ];
        let ang = |e: &[f64; 4]| (e[2] - e[0], e[3] - e[1]);
        let (dx, dy) = ang(&base);
        let len0 = hypot(dx, dy);
        let th0 = atan2(dy, dx);
        // Its animations, each interval a block of one copy of each
        // (`scan`'s order), every block alike.
        let mut m = 0;
        let mut ids = [0usize; MAX_ANIMS];
        for i in 0..n {
            let a = &self.sm[i];
            if a.what >= W_X
                && !(*crate::document::fixed::at(&ids[..], ..m))
                    .iter()
                    .any(|&j| self.sm[j].at == a.at)
            {
                (*crate::document::fixed::at_mut(&mut ids[..], m)) = i;
                m += 1;
            }
        }
        let first = self.sm[ids[0]];
        let bad = |a: &Anim| {
            a.what < W_X1
                || a.accumulate
                || a.calc == C_PACED && a.n > 2
                || a.dur != first.dur
                || a.n != first.n
                || a.freeze != first.freeze
                || a.times != first.times
                || (a.calc == C_DISCRETE || a.discrete_only)
                    != (first.calc == C_DISCRETE || first.discrete_only)
                || a.calc == C_SPLINE && a.splines[..a.n] != first.splines[..a.n]
                || (a.calc == C_SPLINE) != (first.calc == C_SPLINE)
        };
        let mut blk = [0usize; MAX_ANIMS];
        let mut nb = 0;
        let mut k = 0;
        for i in 0..n {
            let a = self.sm[i];
            if a.what < W_X {
                continue;
            }
            let lead = self.sm[*crate::document::fixed::at(&blk[..], nb.max(1) - 1)];
            let at_k = |j: usize| self.sm[*crate::document::fixed::at(&ids[..], j)].at;
            let in_blk = k % m;
            if in_blk == 0 {
                (*crate::document::fixed::at_mut(&mut blk[..], nb)) = i;
                nb += 1;
            }
            let same = in_blk == 0 || (a.begin, a.active) == (lead.begin, lead.active);
            let twice = (0..m).any(|j| at_k(j) != a.at && self.sm[ids[j]].what == a.what);
            if bad(&a)
                || !same
                || twice
                || clipped
                || len0 <= 0.0
                || st.markers.iter().any(|m| m.1 > 0)
            {
                return fail(
                    a.at,
                    msg!(b"an SVG animation of a `line`'s ends is run by Prism only where they run together (one timing, no sum or paced values), on a line of some length with no clip, mask, paint server or markers, stretching with butt caps and no dashes"),
                );
            }
            k += 1;
        }
        if k != nb * m {
            return fail(
                first.at,
                msg!(b"an SVG animation of a `line`'s ends is run by Prism only where they run together (one timing, no sum or paced values), on a line of some length with no clip, mask, paint server or markers, stretching with butt caps and no dashes"),
            );
        }
        let Some(inv) = pb.inverse() else {
            return fail(first.at, msg!(b"an `animateTransform` on an element whose transform collapses the plane is not run by Prism yet"));
        };
        // The ends at each value.
        let mut ends = [base; MAX_KEYS];
        for &j in crate::document::fixed::at(&ids, ..m) {
            let a = self.sm[j];
            let c = (a.what - W_X1) as usize;
            for (v, e) in a.vals[..a.n].iter().zip(ends.iter_mut()) {
                (*crate::document::fixed::at_mut(&mut e[..], c)) = v[0]
                    + if a.additive {
                        *crate::document::fixed::at(&base[..], c)
                    } else {
                        0.0
                    };
            }
            if a.to_anim {
                ends[0][c] = *crate::document::fixed::at(&base[..], c);
            }
        }
        // Their times (`smil_slot`'s), then dense keys: the start, the
        // angle (turned the shorter way from the last) and the stretch.
        let nv = first.n;
        let discrete = first.calc == C_DISCRETE || first.discrete_only;
        let kt: [f64; MAX_KEYS] = core::array::from_fn(|i| match first.times {
            Some(t) => t[i],
            None if discrete => i as f64 / nv as f64,
            None => i as f64 / (nv.max(2) - 1) as f64,
        });
        let sub = if discrete || nv < 2 {
            1
        } else {
            (MAX_MK - 1) / (nv - 1)
        }
        .min(32);
        let mut d = 0;
        let mut th = th0;
        let mut stretch = false;
        for seg in 0..nv {
            let last = seg + 1 == nv || discrete;
            for u in 0..if last { 1 } else { sub } {
                let u = u as f64 / sub as f64;
                let p = if first.calc == C_SPLINE {
                    spline(first.splines[seg], u)
                } else {
                    u
                };
                let e1 = *crate::document::fixed::at(&ends[..], (seg + 1).min(nv - 1));
                let e: [f64; 4] = core::array::from_fn(|c| {
                    (*crate::document::fixed::at(&ends[..], seg))[c] + (e1[c] - ends[seg][c]) * p
                });
                let (dx, dy) = ang(&e);
                let l = hypot(dx, dy);
                if l > 0.0 {
                    let mut t = atan2(dy, dx);
                    while t - th > PI {
                        t -= 2.0 * PI;
                    }
                    while th - t > PI {
                        t += 2.0 * PI;
                    }
                    th = t;
                }
                stretch |= abs(l - len0) > 1e-9;
                self.mo.t[d] = if last {
                    *crate::document::fixed::at(&kt[..], seg)
                } else {
                    (*crate::document::fixed::at(&kt[..], seg))
                        + ((*crate::document::fixed::at(&kt[..], seg + 1)) - kt[seg]) * u
                };
                self.mo.v[d] = [e[0], e[1], th, l / len0];
                d += 1;
            }
        }
        self.mo.n = d;
        if stretch && (st.cap != CAP_BUTT || st.dash.1 > 0) {
            return fail(
                first.at,
                msg!(b"an SVG animation of a `line`'s ends is run by Prism only where they run together (one timing, no sum or paced values), on a line of some length with no clip, mask, paint server or markers, stretching with butt caps and no dashes"),
            );
        }
        if let Some(dp) = self.depth.checked_sub(1) {
            self.moving |= 1 << dp;
        }
        // C: the base line's frame (its start, its angle).
        let (sn, cs) = sincos(th0);
        let c = Tf {
            a: cs,
            b: sn,
            c: -sn,
            d: cs,
            e: base[0],
            f: base[1],
        };
        let Some(ci) = c.inverse() else {
            return Ok(1.0);
        };
        let r = ci.then(inv);
        let (o1, o2) = (self.transform_rec(), self.transform_rec());
        let turn = Place {
            rec: o1,
            field: 4,
            kind: SK_MOTION,
            l: pb,
            r,
            dense: true,
        };
        let grow = Place {
            rec: o2,
            field: 4,
            kind: SK_SCALE,
            l: pb.then(c),
            r,
            dense: true,
        };
        let to_grow = Conv {
            src: [3, 0, 0, 0],
            k: [1.0, 0.0, 0.0, 0.0],
            add: [0.0, 1.0, 0.0, 0.0],
        };
        for &i in crate::document::fixed::at(&blk, ..nb) {
            let mut a = self.sm[i];
            a.calc = if discrete { C_DISCRETE } else { C_LINEAR };
            (a.additive, a.to_anim, a.discrete_only) = (false, false, false);
            self.smil_slot(&a, &turn, [0.0; 4], &IDENT, &[])?;
            self.smil_slot(&a, &grow, [0.0; 4], &to_grow, &[])?;
        }
        Ok(1.0)
    }

    /// A `TRANSFORM` record at the identity: its offset in the program.
    fn transform_rec(&mut self) -> usize {
        let o = self.nprog;
        let mut b = [0u8; 24];
        crate::document::fixed::put(&mut b, 0, &vd::MATRIX_ONE.to_le_bytes());
        crate::document::fixed::put(&mut b, 12, &vd::MATRIX_ONE.to_le_bytes());
        self.put(vd::KIND_TRANSFORM, 0, &b);
        o
    }

    /// Paint `d` with `p` at opacity `op` where the shape's `fill` (or
    /// its `stroke`) or its opacity animates: its record in the colour
    /// it has (`none`: clear), whose colour the slots set. Else `paint`.
    #[allow(
        clippy::too_many_arguments,
        reason = "a paint and what it is drawn on, as `paint` takes them"
    )]
    pub(super) fn smil_paint(
        &mut self,
        s: &Src,
        p: Paint,
        op: f64,
        st: &St,
        bb: &[f64; 4],
        pct: (f64, f64),
        at: usize,
        color: [u8; 4],
        d: &Draw,
    ) -> Result<(), Fail> {
        let (wc, wo) = if d.stroke {
            (W_STROKE, W_STROKE_OP)
        } else {
            (W_FILL, W_FILL_OP)
        };
        let n = self.nsm;
        let first = self.sm[..n]
            .iter()
            .find(|a| a.what == wc || a.what == wo)
            .map(|a| a.at);
        let Some(first) = first else {
            return self.paint(s, p, op, st, bb, pct, at, color, d);
        };
        let has = |c: &Canvas, w: u8| c.sm[..n].iter().any(|a| a.what == w);
        let base = match p {
            Paint::Rgba(c) => c,
            Paint::Current => st.color,
            Paint::None => [0; 4],
            _ => {
                return fail(
                    first,
                    msg!(b"an SVG animation of a paint that is a paint server or a context paint is not run by Prism yet"),
                )
            }
        };
        if (has(self, wc) && has(self, wo)) || st.markers.iter().any(|m| m.1 > 0) {
            return fail(
                first,
                msg!(b"an SVG animation of both a paint and its opacity, or of a marked shape's paint, is not run by Prism yet"),
            );
        }
        if p == Paint::None && !has(self, wc) {
            // Its opacity alone: nothing is drawn whatever it is.
            return Ok(());
        }
        let o = self.nprog;
        let a = round(base[3] as f64 * op).clamp(0, 255) as u8;
        self.draw_rec(d, st, 0, [base[0], base[1], base[2], a]);
        if self.nprog == o {
            return Ok(());
        }
        let place = Place::bytes(o, 8, 4);
        let f = |c: u8| c as f64;
        let b = [f(base[0]), f(base[1]), f(base[2]), f(base[3])];
        if has(self, wc) {
            // The colour, its alpha times the opacity.
            let conv = Conv {
                k: [1.0, 1.0, 1.0, op],
                ..IDENT
            };
            self.smil_slots(n, wc, &place, b, &conv, p == Paint::None)
        } else {
            // The colour, its alpha times the opacity animated.
            let conv = Conv {
                src: [0; 4],
                k: [0.0, 0.0, 0.0, b[3]],
                add: [b[0], b[1], b[2], 0.0],
            };
            self.smil_slots(n, wo, &place, [op, 0.0, 0.0, 0.0], &conv, false)
        }
    }

    /// Add the slot for animation `a` at `p`: its values mapped by `conv`
    /// (its comps in the animated property's units, the underlying value
    /// `base` folded in as SMIL folds it) to the session's.
    pub(super) fn smil_slot(
        &mut self,
        a: &Anim,
        p: &Place,
        base: [f64; 4],
        conv: &Conv,
        mem: &[u8],
    ) -> Result<(), Fail> {
        let nc = if p.kind <= SK_BYTES {
            p.kind as usize
        } else if p.kind == SK_ROTATE || p.kind == SK_MOTION {
            3
        } else if p.kind == SK_SKEW_X || p.kind == SK_SKEW_Y {
            1
        } else {
            2
        };
        let mut k = Keys {
            calc: if a.discrete_only && a.calc != C_DISCRETE {
                // A value that does not interpolate: discrete (the reference browser).
                C_DISCRETE
            } else {
                a.calc
            },
            n: a.n,
            t: crate::document::fixed::Arr([0.0; MAX_KEYS]),
            v: a.vals,
            acc: [0.0; 4],
        };
        if a.to_anim {
            k.v[0] = base;
            if matches!(a.what, W_FILL | W_STROKE) && k.calc != C_DISCRETE && base[3] != k.v[1][3] {
                return fail(
                    a.at,
                    msg!(b"an SVG colour animation whose opacity changes between values is not run by Prism yet"),
                );
            }
        }
        // In the animated property's units: accumulation adds the last
        // value each repeat; `additive` adds the underlying one.
        let add = |v: [f64; 4], w: [f64; 4]| {
            let mut o = v;
            for c in 0..4 {
                o[c] += w[c];
            }
            o
        };
        if a.accumulate && !a.to_anim {
            k.acc = a.vals[a.n - 1];
        }
        let additive = a.additive && !a.to_anim && a.what != W_TRANSFORM;
        // Key times.
        let n = k.n;
        if k.calc == C_PACED {
            let mut total = 0.0;
            for i in 1..n {
                total += distance(a.what, a.kind, &k.v[i - 1], &k.v[i]);
            }
            let mut run = 0.0;
            for i in 0..n {
                if i > 0 {
                    run += distance(a.what, a.kind, &k.v[i - 1], &k.v[i]);
                }
                k.t[i] = if total > 0.0 {
                    run / total
                } else {
                    i as f64 / (n - 1) as f64
                };
            }
            k.calc = C_LINEAR;
        } else if let Some(t) = a.times {
            k.t.0 = t;
        } else if k.calc == C_DISCRETE {
            for i in 0..n {
                k.t[i] = i as f64 / n as f64;
            }
        } else {
            for i in 0..n {
                k.t[i] = if n > 1 {
                    i as f64 / (n - 1) as f64
                } else {
                    0.0
                };
            }
        }
        // A motion's keys follow its path (`motion`).
        let dense = p.dense;
        let motion = p.kind == SK_MOTION || dense;
        if motion && !dense {
            self.motion(a, &k, mem, p.l.scale())?;
        }
        let (kt, kv) = if motion {
            (
                crate::document::fixed::at(&self.mo.t, ..self.mo.n),
                crate::document::fixed::at(&self.mo.v, ..self.mo.n),
            )
        } else {
            (
                crate::document::fixed::at(&k.t, ..n),
                crate::document::fixed::at(&k.v, ..n),
            )
        };
        // The frozen value (the reference browser's `SampleFillValue`).
        let after = if a.freeze && a.active != NEVER {
            let (iter, simple) = if a.dur > 0 {
                (a.active / a.dur, a.active % a.dur)
            } else {
                (0, 0)
            };
            Some(if simple == 0 && iter > 0 {
                k.at(kt, kv, 1.0, iter - 1, true, 4, &a.splines)
            } else {
                let s = if a.dur > 0 {
                    simple as f64 / a.dur as f64
                } else {
                    0.0
                };
                k.at(kt, kv, s, iter, false, 4, &a.splines)
            })
        } else {
            None
        };
        // Into the session's units.
        let fin = |v: [f64; 4]| conv.at(if additive { add(v, base) } else { v });
        let acc = if a.accumulate && !a.to_anim {
            // The accumulated part is in the property's units too; for a
            // conversion that scales (an opacity), the difference.
            let z = conv.at([0.0; 4]);
            let s = conv.at(k.acc);
            let mut d = [0.0; 4];
            for c in 0..4 {
                d[c] = s[c] - z[c];
            }
            Some(d)
        } else {
            None
        };
        let q = |x: f64| -> i32 {
            let v = x * 65536.0;
            round(v.clamp(-2.0e9, 2.0e9))
        };
        // Write it: the head, then the rest as i32s.
        let clamp = |t: i64| t.clamp(i32::MIN as i64, i32::MAX as i64) as i32;
        let flags = match k.calc {
            C_DISCRETE => 0,
            C_SPLINE => SC_SPLINE,
            _ => SC_LINEAR,
        } | if after.is_some() { SF_FREEZE } else { 0 }
            | if acc.is_some() { SF_ACC } else { 0 };
        let end = if a.active == NEVER {
            i32::MAX
        } else {
            clamp(a.begin.saturating_add(a.active))
        };
        let mut w = [0i32; 21 + 4 * MAX_MK];
        let mut t = 0;
        let mut put = |v: i32| {
            if let Some(x) = w.get_mut(t) {
                *x = v;
            }
            t += 1;
        };
        for v in [clamp(a.begin), clamp(a.dur), end] {
            put(v);
        }
        if p.kind > SK_BYTES {
            let (l, r) = (p.l, p.r);
            for v in [l.a, l.b, l.c, l.d] {
                put(q(v));
            }
            put(round(l.e));
            put(round(l.f));
            for v in [r.a, r.b, r.c, r.d] {
                put(round((v * 16_777_216.0).clamp(-2.0e9, 2.0e9)));
            }
            put(q(r.e));
            put(q(r.f));
        }
        if let Some(v) = after {
            for x in &fin(v)[..nc] {
                put(q(*x));
            }
        }
        if let Some(d) = acc {
            for x in crate::document::fixed::at(&d, ..nc) {
                put(q(*x));
            }
        }
        let nk = kt.len();
        for (t, v) in kt.iter().zip(kv) {
            // A key's time rounded down: at a boundary the session's time
            // (rounded down too) takes the later value, as the reference browser's
            // double arithmetic does (a discrete value at 600 ms of 900,
            // 2/3; a corner at a key time).
            put(floor(t * 65536.0) as i32);
            for x in &fin(*v)[..nc] {
                put(q(*x));
            }
        }
        if k.calc == C_SPLINE {
            for sp in crate::document::fixed::at(&a.splines, ..n - 1) {
                for x in sp {
                    put(q(*x));
                }
            }
        }
        let total = 9 + 4 * t;
        if self.smil_n as usize >= MAX_SLOTS || self.nsmil + total > MAX_TAB || t > w.len() {
            return fail(
                a.at,
                msg!(b"more SVG animation than Prism holds in one picture"),
            );
        }
        let o = self.nsmil;
        crate::document::fixed::put(&mut self.smil, o, &(p.rec as u32).to_le_bytes());
        crate::document::fixed::put(
            &mut self.smil,
            o + 4,
            &[p.field, p.kind, flags, nk as u8, nc as u8],
        );
        for (k, v) in w[..t].iter().enumerate() {
            crate::document::fixed::put(&mut self.smil, o + 9 + 4 * k, &v.to_le_bytes());
        }
        self.nsmil += total;
        self.smil_n += 1;
        // A picture that animates is drawn by its program.
        self.progged = true;
        // When it last changes: its active end, or never.
        let last = if a.active == NEVER {
            if a.n > 1 || acc.is_some() {
                u32::MAX
            } else {
                a.begin.max(0) as u32
            }
        } else {
            (a.begin.saturating_add(a.active))
                .max(0)
                .min(u32::MAX as i64 - 1) as u32
        };
        self.smil_end = self.smil_end.max(last);
        Ok(())
    }
}
