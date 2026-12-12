//! Scripted input (`--events`) and the commands it makes
//! the document send (`--commands`).
//!
//! One action a line, timed by frames, not milliseconds; `#` starts a
//! comment:
//!
//! ```text
//! click 412,300          # pointer down and up, CSS px
//! drag 100,100 -> 100,400
//! wheel 0,-240           # at the viewport's centre, or `wheel 0,240 at 50,60`
//! pad down               # directional focus: up, down, left, right, a
//! key ArrowDown          # the same, by key: ArrowUp/Down/Left/Right, Enter
//! time 250ms             # the document timeline
//! scroll list=120        # as --scroll
//! wait frame             # nothing: each action is laid out before the next
//! capture                # write a frame (`{frame}` in -o names it)
//! ```
//!
//! Each action goes to the job's interaction state as the platform's
//! records would (`interact.rs`), and the document is laid out again after
//! it. With no `capture`, the frame after the last action is written. Each
//! capture is a job: the script is replayed from the start to it, so a
//! frame is what a session that took those inputs would draw.
//!
//! An activation (a click or `pad a` on a `data-command`) is a command:
//! with `--commands -`, each goes to stdout as a JSON line, `{"command":
//! "0x<verb>", "arg": <n>}` (the verb is the FNV-1a of its name, as on the
//! session's `commands` port), once, in the frame whose actions made it.
//!
//! Not yet: `type` (text input goes to the session's fields, which the CLI
//! does not run), `model` and `size` mid-script, `wait command`.

use super::interact::{
    Target, BTN_PRIMARY, KIND_DOWN, KIND_MOVE, KIND_UP, PAD_A, PAD_DOWN, PAD_LEFT, PAD_RIGHT,
    PAD_UP,
};
use super::{compose, draw::FX, micros, model, number, trim, Cli};

/// Largest events file read.
pub const EVENTS_BYTES: usize = 16 * 1024;
/// Largest `--commands` output a run holds.
pub const COMMANDS_BYTES: usize = 8 * 1024;

/// One action.
#[derive(Clone, Copy)]
enum Act {
    None,
    Capture,
    Click(i32, i32),
    Drag(i32, i32, i32, i32),
    Wheel(i32, i32, i32, i32),
    Pad(u16),
    Time(i64),
    Scroll(u32, i32, i32),
}

/// `x,y` in whole CSS px (each may be negative).
fn pair(v: &[u8]) -> Option<(i32, i32)> {
    let v = trim(v);
    let i = v.iter().position(|&c| c == b',')?;
    let one = |t: &[u8]| {
        let t = trim(t);
        match t.strip_prefix(b"-") {
            Some(r) => number(r).map(|n| -n),
            None => number(t),
        }
    };
    Some((one(&v[..i])?, one(&v[i + 1..])?))
}

/// Line `l`'s action; `None` when it is not one.
fn parse(l: &[u8], w: i32, h: i32) -> Option<Act> {
    let l = match l.iter().position(|&c| c == b'#') {
        Some(i) => &l[..i],
        None => l,
    };
    let l = trim(l);
    if l.is_empty() {
        return Some(Act::None);
    }
    let (verb, rest) = match l.iter().position(|&c| c == b' ') {
        Some(i) => (&l[..i], trim(&l[i + 1..])),
        None => (l, &b""[..]),
    };
    Some(match verb {
        b"capture" => Act::Capture,
        b"wait" => Act::None,
        b"click" => {
            let (x, y) = pair(rest)?;
            Act::Click(x, y)
        }
        b"drag" => {
            let i = rest.windows(2).position(|p| p == b"->")?;
            let (a, b) = (pair(&rest[..i])?, pair(&rest[i + 2..])?);
            Act::Drag(a.0, a.1, b.0, b.1)
        }
        b"wheel" => {
            let (d, at) = match rest.windows(4).position(|p| p == b" at ") {
                Some(i) => (pair(&rest[..i])?, pair(&rest[i + 4..])?),
                None => (pair(rest)?, (w / 2, h / 2)),
            };
            Act::Wheel(d.0, d.1, at.0, at.1)
        }
        b"pad" | b"key" => Act::Pad(match rest {
            b"up" | b"ArrowUp" => PAD_UP,
            b"down" | b"ArrowDown" => PAD_DOWN,
            b"left" | b"ArrowLeft" => PAD_LEFT,
            b"right" | b"ArrowRight" => PAD_RIGHT,
            b"a" | b"A" | b"Enter" => PAD_A,
            _ => return None,
        }),
        b"time" => {
            let (n, k) = if let Some(n) = rest.strip_suffix(b"ms") {
                (n, 1000)
            } else if let Some(n) = rest.strip_suffix(b"s") {
                (n, 1_000_000)
            } else {
                (rest, 1000)
            };
            Act::Time(micros(trim(n), k)?)
        }
        b"scroll" => {
            let i = rest.iter().rposition(|&c| c == b'=')?;
            let (x, y) = match pair(&rest[i + 1..]) {
                Some(p) => p,
                None => (0, number(&rest[i + 1..])?),
            };
            Act::Scroll(model::key(&rest[..i]), x, y)
        }
        _ => return None,
    })
}

/// Check the script: the 1-based line of the first action that is not
/// one, or the captures it makes.
pub fn check(src: &[u8]) -> Result<usize, usize> {
    let mut captures = 0;
    for (k, l) in src.split(|&c| c == b'\n').enumerate() {
        match parse(l, 0, 0) {
            Some(Act::Capture) => captures += 1,
            Some(_) => {}
            None => return Err(k + 1),
        }
    }
    Ok(captures)
}

/// Replay the script on the job's state to capture `frame` (past the
/// last: to the end), laying the document out at `w` x `h` after each
/// action; the commands of the actions after capture `frame - 1` are
/// said.
pub fn replay(s: &mut Cli, w: i32, h: i32, frame: usize) {
    let mut at = 0;
    let mut captured = 0;
    while at < s.events_len {
        let end = s.events_buf[at..s.events_len]
            .iter()
            .position(|&c| c == b'\n')
            .map_or(s.events_len, |i| at + i);
        let act = parse(&s.events_buf[at..end], w, h).unwrap_or(Act::None);
        at = end + 1;
        if let Act::Capture = act {
            if captured == frame {
                return;
            }
            captured += 1;
            continue;
        }
        let say = captured == frame;
        apply(s, act, say);
        compose(s, w, h);
    }
}

fn apply(s: &mut Cli, act: Act, say: bool) {
    let px = |v: i32| v * FX + FX / 2;
    let mut fired = [Target::NONE; 2];
    match act {
        Act::Click(x, y) => {
            s.ui.pointer_at(&s.tree, 0, KIND_DOWN, BTN_PRIMARY, px(x), px(y));
            fired[0] =
                s.ui.pointer_at(&s.tree, 0, KIND_UP, 0, px(x), px(y))
                    .activated;
        }
        Act::Drag(x0, y0, x1, y1) => {
            s.ui.pointer_at(&s.tree, 0, KIND_DOWN, BTN_PRIMARY, px(x0), px(y0));
            for k in 1..=8 {
                let x = x0 + (x1 - x0) * k / 8;
                let y = y0 + (y1 - y0) * k / 8;
                s.ui.pointer_at(&s.tree, 0, KIND_MOVE, BTN_PRIMARY, px(x), px(y));
            }
            fired[0] =
                s.ui.pointer_at(&s.tree, 0, KIND_UP, 0, px(x1), px(y1))
                    .activated;
        }
        Act::Wheel(dx, dy, x, y) => {
            s.ui.wheel(&s.tree, px(x), px(y), dx * FX, dy * FX);
        }
        Act::Pad(bits) => {
            fired[0] = s.ui.pad(&s.tree, bits).activated;
            fired[1] = s.ui.pad(&s.tree, 0).activated;
        }
        Act::Time(t) => s.ui.time.now = t,
        Act::Scroll(key, x, y) => s.ui.scrolls.set_xy(key, x * FX, y * FX),
        Act::None | Act::Capture => {}
    }
    if !say || !s.commands {
        return;
    }
    for t in fired {
        if t.is_none() {
            continue;
        }
        let mut line = [0u8; 48];
        let mut n = 0;
        let mut put = |b: &[u8]| {
            line[n..n + b.len()].copy_from_slice(b);
            n += b.len();
        };
        put(b"{\"command\":\"0x");
        for k in (0..8).rev() {
            let d = (t.verb >> (k * 4) & 15) as u8;
            put(&[if d < 10 { b'0' + d } else { b'a' + d - 10 }]);
        }
        put(b"\"");
        if t.has_arg {
            let mut d = [0u8; 12];
            put(b",\"arg\":");
            put(super::data::decimal(t.arg as i32, &mut d));
        }
        put(b"}\n");
        let room = COMMANDS_BYTES - s.cmd_len;
        let k = n.min(room);
        s.cmd[s.cmd_len..s.cmd_len + k].copy_from_slice(&line[..k]);
        s.cmd_len += k;
    }
}
