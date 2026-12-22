//! Unicode text oracle (fixture PIC module).
//!
//! Holds Prism's UAX #14 (`linebreak.rs`, `between` untailored:
//! `R_UAX14`, which `layout::opportunity` leaves out to break after every
//! space as the reference engine does) to the UCD's `LineBreakTest.txt`, its UAX #29 segmentation (`segment.rs`) to
//! `GraphemeBreakTest.txt` and `WordBreakTest.txt`, and its emoji clusters
//! and presentation (UTS #51) to `emoji-test.txt`: a case a line on
//! `cases`, a verdict line per case on `report`. It also judges UAX #9
//! cases (`BidiTest.txt`, `BidiCharacterTest.txt`) against Prism's UAX #9
//! (`bidi.rs`, `resolve`). See the manifest for the case and verdict
//! formats.

#![cfg_attr(any(target_os = "none", target_arch = "wasm32"), no_std)]

use core::ffi::c_void;
use core::ptr;

use abi::SyscallTable;
use fluxor_abi as abi;

use fluxor_rt::*;

#[path = "../../common/anim.rs"]
pub mod anim;
#[path = "../../common/document.rs"]
pub mod document;
#[path = "../../common/draw.rs"]
pub mod draw;
#[path = "../../common/fonts.rs"]
pub mod fonts;
#[path = "../../common/images.rs"]
pub mod images;
#[path = "../../common/interact.rs"]
pub mod interact;
#[path = "../../common/layout.rs"]
pub mod layout;
#[path = "../../common/model.rs"]
pub mod model;
// What the build has, from the model contract that mounts it.
use model::{built, caps, tables};
#[path = "../../common/shape.rs"]
pub mod shape;
use shape::{bidi, segment};

use layout::{linebreak, Opportunity};

const IN_BYTES: usize = 16 * 1024;
const LINE_BYTES: usize = 4096;
/// Most code points a case holds (LineBreakTest's longest is under 100).
const MAX_CPS: usize = 256;
const OUT_BYTES: usize = 16 * 1024;

const PH_READ: u8 = 0;
const PH_SUMMARY: u8 = 1;
const PH_EXIT: u8 = 2;
const PH_DONE: u8 = 3;

#[repr(C)]
struct State {
    syscalls: *const SyscallTable,
    cases_in: i32,
    report_out: i32,
    exit_out: i32,
    phase: u8,
    hung: bool,
    exit_sent: bool,
    inbuf: [u8; IN_BYTES],
    in_len: usize,
    out: [u8; OUT_BYTES],
    out_len: usize,
    out_sent: usize,
    /// Cases by verdict: P F R.
    counts: [u32; 3],
}

const STATE_SIZE: usize = core::mem::size_of::<State>();
fluxor_rt::module_facts! { state: State }

fn put_out(s: &mut State, b: &[u8]) {
    let n = b.len().min(OUT_BYTES - s.out_len);
    s.out[s.out_len..s.out_len + n].copy_from_slice(&b[..n]);
    s.out_len += n;
}

fn put_num(s: &mut State, mut v: u32) {
    let mut tmp = [0u8; 10];
    let mut n = 0;
    loop {
        tmp[n] = b'0' + (v % 10) as u8;
        n += 1;
        v /= 10;
        if v == 0 {
            break;
        }
    }
    tmp[..n].reverse();
    put_out(s, &tmp[..n]);
}

fn flush(s: &mut State) -> bool {
    if s.out_sent < s.out_len {
        let sys = unsafe { &*s.syscalls };
        let w = unsafe {
            (sys.channel_write)(
                s.report_out,
                s.out.as_ptr().add(s.out_sent),
                s.out_len - s.out_sent,
            )
        };
        if w > 0 {
            s.out_sent += w as usize;
        }
    }
    if s.out_sent >= s.out_len {
        s.out_len = 0;
        s.out_sent = 0;
        return true;
    }
    false
}

fn hex(t: &[u8]) -> Option<u32> {
    if t.is_empty() || t.len() > 6 {
        return None;
    }
    let mut v = 0u32;
    for &c in t {
        let d = match c {
            b'0'..=b'9' => c - b'0',
            b'a'..=b'f' => c - b'a' + 10,
            b'A'..=b'F' => c - b'A' + 10,
            _ => return None,
        };
        v = v * 16 + d as u32;
    }
    Some(v)
}

fn dec(t: &[u8]) -> Option<u32> {
    if t.is_empty() || t.len() > 4 {
        return None;
    }
    let mut v = 0u32;
    for &c in t {
        if !c.is_ascii_digit() {
            return None;
        }
        v = v * 10 + (c - b'0') as u32;
    }
    Some(v)
}

/// The rule a case line is held to, by its first token.
#[derive(Clone, Copy, PartialEq)]
enum Suite {
    Line,
    Grapheme,
    Word,
}

/// Judge an `emoji-test.txt` case: `E`, `f` (fully-qualified or a
/// component, which must present as emoji) or `o` (any other status), then
/// the sequence's code points, which must be one grapheme cluster.
fn judge_emoji(s: &mut State, line: &[u8]) {
    let mut cps = [0u32; MAX_CPS];
    let mut n = 0usize;
    let mut toks = line.split(|&c| c == b' ').filter(|t| !t.is_empty()).skip(1);
    let qualified = match toks.next() {
        Some(b"f") => true,
        Some(b"o") => false,
        _ => return bad(s),
    };
    for tok in toks {
        match hex(tok) {
            Some(cp) if n < MAX_CPS => {
                cps[n] = cp;
                n += 1;
            }
            _ => return bad(s),
        }
    }
    if n == 0 {
        return bad(s);
    }
    let cps = &cps[..n];
    if let Some(i) = (1..n).find(|&i| segment::grapheme_break(n, |k| cps[k], i)) {
        s.counts[1] += 1;
        put_out(s, b"F ");
        put_num(s, i as u32);
        put_out(s, b" x /\n");
        return;
    }
    if qualified {
        match segment::presentation(n, |k| cps[k]) {
            segment::Presentation::Emoji => {}
            p => {
                s.counts[1] += 1;
                put_out(
                    s,
                    if p == segment::Presentation::Text {
                        b"F presentation text\n"
                    } else {
                        b"F presentation any\n"
                    },
                );
                return;
            }
        }
    }
    s.counts[0] += 1;
    put_out(s, b"P\n");
}

/// Judge one case line.
fn judge(s: &mut State, line: &[u8]) {
    match line.first() {
        Some(&b'E') => return judge_emoji(s, line),
        Some(&b'B') | Some(&b'C') => return judge_bidi(s, line),
        _ => {}
    }
    let mut cps = [0u32; MAX_CPS];
    // marks[i]: the mark before code point i (marks[n] after the last).
    let mut marks = [false; MAX_CPS + 1];
    let mut n = 0usize;
    // The suite, then marks and code points alternating, a mark first and
    // last.
    let mut suite = None;
    let mut want_mark = true;
    let mut ok = true;
    for tok in line.split(|&c| c == b' ').filter(|t| !t.is_empty()) {
        if suite.is_none() {
            suite = match tok {
                b"L" => Some(Suite::Line),
                b"G" => Some(Suite::Grapheme),
                b"W" => Some(Suite::Word),
                _ => {
                    ok = false;
                    break;
                }
            };
            continue;
        }
        if want_mark {
            match tok {
                b"/" => marks[n] = true,
                b"x" => marks[n] = false,
                _ => ok = false,
            }
        } else {
            match hex(tok) {
                Some(cp) if n < MAX_CPS => {
                    cps[n] = cp;
                    n += 1;
                }
                _ => ok = false,
            }
        }
        want_mark = !want_mark;
    }
    let Some(suite) = suite else {
        return bad(s);
    };
    if !ok || n == 0 || want_mark {
        return bad(s);
    }
    let cps = &cps[..n];
    for (i, &want) in marks.iter().enumerate().take(n).skip(1) {
        let got = match suite {
            Suite::Line => {
                linebreak::between(n, |k| linebreak::value(cps[k]), i, linebreak::R_UAX14)
                    != Opportunity::None
            }
            Suite::Grapheme => segment::grapheme_break(n, |k| cps[k], i),
            Suite::Word => segment::word_break(n, |k| cps[k], i),
        };
        if got != want {
            s.counts[1] += 1;
            put_out(s, b"F ");
            put_num(s, i as u32);
            put_out(s, if want { b" / x\n" } else { b" x /\n" });
            return;
        }
    }
    s.counts[0] += 1;
    put_out(s, b"P\n");
}

// --- Bidi (UAX #9) -------------------------------------------------------

/// A Bidi_Class value, spelled as BidiTest.txt spells it, by its index
/// in UAX #9's table 4 order (a `match`: a table of names would be
/// pointers a PIC module cannot hold).
fn bidi_class(t: &[u8]) -> Option<u8> {
    Some(match t {
        b"L" => 0,
        b"R" => 1,
        b"AL" => 2,
        b"EN" => 3,
        b"ES" => 4,
        b"ET" => 5,
        b"AN" => 6,
        b"CS" => 7,
        b"NSM" => 8,
        b"BN" => 9,
        b"B" => 10,
        b"S" => 11,
        b"WS" => 12,
        b"ON" => 13,
        b"LRE" => 14,
        b"LRO" => 15,
        b"RLE" => 16,
        b"RLO" => 17,
        b"PDF" => 18,
        b"LRI" => 19,
        b"RLI" => 20,
        b"FSI" => 21,
        b"PDI" => 22,
        _ => return None,
    })
}

/// A bidi case's input: Bidi_Class values (`BidiTest.txt`) or code points
/// (`BidiCharacterTest.txt`, whose classes and paired brackets come from
/// the UCD).
#[derive(Clone, Copy)]
enum BidiInput<'a> {
    Classes(&'a [u8]),
    Text(&'a [u32]),
}

/// What UAX #9 resolves for a paragraph laid out as one line.
struct Bidi {
    /// The paragraph embedding level (P2-P3, or as given).
    para: u8,
    /// Each character's resolved level (rules X1-I2 and L1), `NO_LEVEL`
    /// for one X9 removes.
    levels: [u8; MAX_CPS],
    /// The characters that are not removed, by index, in visual order
    /// left to right (L2; L3 and L4 are not tested).
    order: [u16; MAX_CPS],
    order_len: usize,
}

const NO_LEVEL: u8 = bidi::NO_LEVEL;

/// Prism's UAX #9 (`bidi.rs`) on the input as one paragraph laid out as
/// one line: given the paragraph direction (`None` auto, P2-P3 with
/// auto-LTR; `Some(0)` LTR; `Some(1)` RTL), it fills `out`.
fn resolve(input: BidiInput, dir: Option<u8>, out: &mut Bidi) -> bool {
    let mut orig = [0u8; MAX_CPS];
    let n = match input {
        BidiInput::Classes(c) => {
            orig[..c.len()].copy_from_slice(c);
            c.len()
        }
        BidiInput::Text(t) => {
            for (k, &cp) in t.iter().enumerate() {
                orig[k] = shape::bidi_class(cp);
            }
            t.len()
        }
    };
    let mut cls = [0u8; MAX_CPS];
    let mut seq = [0u16; MAX_CPS];
    let mut link = [0u16; MAX_CPS];
    let mut s = bidi::Scratch {
        cls: &mut cls[..n],
        seq: &mut seq[..n],
        link: &mut link[..n],
    };
    let bracket = |i: usize| match input {
        BidiInput::Text(t) => bidi::bracket(t[i]),
        BidiInput::Classes(_) => (bidi::BRACKET_NONE, 0),
    };
    out.para = bidi::resolve(&orig[..n], bracket, dir, &mut out.levels[..n], &mut s);
    bidi::line_end(&orig[..n], &mut out.levels[..n], out.para, 0, n);
    let levels = &out.levels;
    let order = core::cell::Cell::from_mut(&mut out.order[..]).as_slice_of_cells();
    out.order_len = bidi::reorder(n, |i| levels[i], order);
    true
}

/// Judge a bidi case line:
///   B <a|l|r> <class> ... ; <level|x> ... ; <index> ...
///   C <0|1|2> <hex> ... ; <paragraph level> ; <level|x> ... ; <index> ...
/// `B` is a `BidiTest.txt` case at one paragraph direction (auto, LTR,
/// RTL), `C` a `BidiCharacterTest.txt` one (0 LTR, 1 RTL, 2 auto). The
/// verdict is `P`, or `F para`,
/// `F level <i>` or `F order <k>` at the first difference.
fn judge_bidi(s: &mut State, line: &[u8]) {
    let chars = line[0] == b'C';
    let mut fields = line[1..].split(|&c| c == b';');
    let mut head = fields
        .next()
        .unwrap_or(b"")
        .split(|&c| c == b' ')
        .filter(|t| !t.is_empty());
    let dir = match head.next() {
        Some(b"a") | Some(b"2") => None,
        Some(b"l") | Some(b"0") => Some(0),
        Some(b"r") | Some(b"1") => Some(1),
        _ => return bad(s),
    };
    let mut classes = [0u8; MAX_CPS];
    let mut cps = [0u32; MAX_CPS];
    let mut n = 0usize;
    for tok in head {
        if n == MAX_CPS {
            return bad(s);
        }
        if chars {
            match hex(tok) {
                Some(cp) => cps[n] = cp,
                None => return bad(s),
            }
        } else {
            match bidi_class(tok) {
                Some(k) => classes[n] = k,
                None => return bad(s),
            }
        }
        n += 1;
    }
    let mut want_para = None;
    if chars {
        want_para = fields.next().and_then(|f| {
            let t = f.split(|&c| c == b' ').find(|t| !t.is_empty())?;
            dec(t).filter(|&v| v < 2).map(|v| v as u8)
        });
        if want_para.is_none() {
            return bad(s);
        }
    }
    let mut want_levels = [NO_LEVEL; MAX_CPS];
    let mut k = 0;
    for tok in fields
        .next()
        .unwrap_or(b"")
        .split(|&c| c == b' ')
        .filter(|t| !t.is_empty())
    {
        if k == n {
            return bad(s);
        }
        if tok != b"x" {
            match dec(tok) {
                Some(v) if v < 126 => want_levels[k] = v as u8,
                _ => return bad(s),
            }
        }
        k += 1;
    }
    if k != n || n == 0 {
        return bad(s);
    }
    let mut want_order = [0u16; MAX_CPS];
    let mut m = 0;
    for tok in fields
        .next()
        .unwrap_or(b"")
        .split(|&c| c == b' ')
        .filter(|t| !t.is_empty())
    {
        match dec(tok) {
            Some(v) if m < MAX_CPS && (v as usize) < n => {
                want_order[m] = v as u16;
                m += 1;
            }
            _ => return bad(s),
        }
    }
    let input = if chars {
        BidiInput::Text(&cps[..n])
    } else {
        BidiInput::Classes(&classes[..n])
    };
    let mut got = Bidi {
        para: 0,
        levels: [NO_LEVEL; MAX_CPS],
        order: [0; MAX_CPS],
        order_len: 0,
    };
    if !resolve(input, dir, &mut got) {
        s.counts[2] += 1;
        put_out(s, b"R bidi\n");
        return;
    }
    let level = (0..n).find(|&i| want_levels[i] != got.levels[i]);
    let order = (0..m.max(got.order_len))
        .find(|&j| j >= m || j >= got.order_len || want_order[j] != got.order[j]);
    if want_para.is_some_and(|p| p != got.para) {
        s.counts[1] += 1;
        put_out(s, b"F para\n");
    } else if let Some(i) = level {
        s.counts[1] += 1;
        put_out(s, b"F level ");
        put_num(s, i as u32);
        put_out(s, b"\n");
    } else if let Some(j) = order {
        s.counts[1] += 1;
        put_out(s, b"F order ");
        put_num(s, j as u32);
        put_out(s, b"\n");
    } else {
        s.counts[0] += 1;
        put_out(s, b"P\n");
    }
}

fn bad(s: &mut State) {
    s.counts[1] += 1;
    put_out(s, b"F not a case line\n");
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
    reason = "prism_ucd's module_new is the kernel's fixed eight-argument entry point"
)]
pub unsafe extern "C" fn module_new(
    in_chan: i32,
    out_chan: i32,
    _ctrl_chan: i32,
    _params: *const u8,
    _params_len: usize,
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
        let s = &mut *(state as *mut State);
        s.syscalls = syscalls as *const SyscallTable;
        s.cases_in = in_chan;
        s.report_out = out_chan;
        s.exit_out = dev_channel_port(&*s.syscalls, 1, 1);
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
    let s = unsafe { &mut *(state as *mut State) };
    if s.cases_in < 0 || s.report_out < 0 {
        return StepReturn::error(-1);
    }
    let sys = unsafe { &*s.syscalls };
    if !flush(s) {
        return StepReturn::Continue;
    }
    match s.phase {
        PH_READ => {
            // Judge every whole line staged, while the report has room.
            while let Some(nl) = s.inbuf[..s.in_len].iter().position(|&c| c == b'\n') {
                if s.out_len + 64 > OUT_BYTES {
                    return again(sys);
                }
                let mut line = [0u8; LINE_BYTES];
                let n = nl.min(LINE_BYTES);
                line[..n].copy_from_slice(&s.inbuf[..n]);
                s.inbuf.copy_within(nl + 1..s.in_len, 0);
                s.in_len -= nl + 1;
                if n > 0 {
                    judge(s, &line[..n]);
                }
            }
            if s.in_len == IN_BYTES {
                // A line longer than the stage: a bad case, dropped whole.
                s.in_len = 0;
                s.counts[1] += 1;
                put_out(s, b"F not a case line\n");
                return again(sys);
            }
            let poll = unsafe { (sys.channel_poll)(s.cases_in, POLL_IN | POLL_HUP) };
            if poll > 0 {
                let poll = poll as u32;
                if poll & POLL_IN != 0 {
                    let room = &mut s.inbuf[s.in_len..];
                    let r =
                        unsafe { (sys.channel_read)(s.cases_in, room.as_mut_ptr(), room.len()) };
                    if r > 0 {
                        s.in_len += r as usize;
                        return again(sys);
                    }
                }
                if poll & POLL_HUP != 0 {
                    s.hung = true;
                }
            }
            if s.hung && !has_byte(&s.inbuf[..s.in_len], b'\n') {
                s.phase = PH_SUMMARY;
                return again(sys);
            }
            // Waiting for cases; what was judged goes out first.
            if s.out_len > 0 {
                return again(sys);
            }
            StepReturn::Continue
        }
        PH_SUMMARY => {
            put_out(s, b"prism-ucd: ");
            let c = s.counts;
            put_num(s, c[0]);
            put_out(s, b" passed ");
            put_num(s, c[1]);
            put_out(s, b" failed");
            if c[2] > 0 {
                put_out(s, b" ");
                put_num(s, c[2]);
                put_out(s, b" refused");
            }
            put_out(s, b"; tables Unicode ");
            put_out(s, linebreak::UNICODE);
            put_out(s, b" ");
            put_out(s, segment::UNICODE);
            put_out(s, b"\n");
            s.phase = PH_EXIT;
            again(sys)
        }
        PH_EXIT => {
            if s.exit_out >= 0 && !s.exit_sent {
                let code = 0i32.to_le_bytes();
                let w = unsafe { (sys.channel_write)(s.exit_out, code.as_ptr(), 4) };
                if w != 4 {
                    return StepReturn::Continue;
                }
                s.exit_sent = true;
            }
            s.phase = PH_DONE;
            StepReturn::Done
        }
        _ => StepReturn::Done,
    }
}

/// Step again in the next pass: work is left that no input, drain or
/// answer wakes the module for.
fn again(sys: &SyscallTable) -> StepReturn {
    unsafe { dev_wake_self(sys) };
    StepReturn::Continue
}

fluxor_rt::wasm_entry!();
