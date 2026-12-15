//! Pointer and gamepad interaction over a laid-out tree.
//!
//! Turns `input::pointer` and `input::gamepad` records into focus changes
//! and activations of interactive nodes, the ones with a verb. The rules
//! follow the browser's:
//!
//! - **Click.** A primary press and release on the same node activates it.
//!   Releasing anywhere else, or a cancel, activates nothing. A press moves
//!   focus to the node but hides the focus ring, as `:focus-visible` does
//!   for mouse and touch.
//! - **Directional focus.** A D-pad press moves focus to the nearest node in
//!   that direction (`Tree::navigate`) and shows the ring. When nothing is
//!   focused, or the focused node has gone with a rebuild, the press only
//!   places focus, on the document's `autofocus` node or else the first
//!   interactive one. A activates the focused node, placing focus first if
//!   need be.
//!
//! - **Scrolling.** A primary press that moves 8 px or more on either axis
//!   over something the user can scroll that way (a scroll container, or
//!   the viewport when the document overflows it) becomes a drag: the
//!   press activates nothing, and the first container along the scroll
//!   chain with room in the drag's direction follows the pointer
//!   (`Tree::scroll_target`). A wheel scrolls the first container along
//!   the chain with room that way; at its edge it passes the motion on
//!   unless `overscroll-behavior` stops it. Offsets stay within what the
//!   last layout allowed. Focus moved by the D-pad is scrolled into view
//!   (`settle`).
//!
//! - **Held keys.** A node marked `hold` (an on-screen game pad) acts on
//!   press and release instead of click: a press sends its verb at once,
//!   sliding onto another held key releases the first and presses the
//!   second, and lifting sends `RELEASE` with the same argument. Each
//!   pointer (touch point) holds its own key.
//!
//! Focus and the pressed node are held as (verb, argument), and scroll
//! offsets by container key, not node ids, so they survive the tree being
//! rebuilt for the next frame.

use super::draw::{Arr, Rect, FX};
#[cfg(not(feature = "panel"))]
use super::layout::Intent;
use super::layout::{Dir, Scrolls, Tree, Windows, Work, NONE, NO_X, NO_Y};

/// An interactive node's identity: its verb and argument. Verb 0 is none.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Target {
    pub verb: u32,
    pub arg: u16,
    pub has_arg: bool,
}

impl Target {
    pub const NONE: Target = Target {
        verb: 0,
        arg: 0,
        has_arg: false,
    };

    pub fn is_none(self) -> bool {
        self.verb == 0
    }

    pub fn of(t: &Tree, id: u16) -> Target {
        if id == NONE {
            Target::NONE
        } else {
            let n = t.node(id);
            Target {
                verb: n.verb,
                arg: n.arg,
                has_arg: n.has_arg,
            }
        }
    }
}

/// The verb a held key sends when it is let go, with the argument it was
/// pressed with.
pub const RELEASE: u32 = super::model::key(b"release");

/// The verb of a held key that is a gamepad button: its argument is the
/// W3C standard button index. Such keys send no commands; the session
/// reports them as a virtual gamepad (`gamepad_buttons`).
pub const GAMEPAD: u32 = super::model::key(b"gamepad");

/// Touch points tracked at once for held keys.
pub const MAX_POINTERS: usize = 4;

/// What one input record did.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Outcome {
    /// The frame must be repainted: the focus ring moved, appeared or went.
    pub repaint: bool,
    /// The node activated, if any (for a held key, pressed).
    pub activated: Target,
    /// The held key let go, if any; its command is `RELEASE`.
    pub released: Target,
}

// input::pointer, mirrored so this core needs no SDK mount.
pub const POINTER_EVENT: u8 = 0x01;
pub const KIND_DOWN: u8 = 1;
pub const KIND_UP: u8 = 2;
pub const KIND_MOVE: u8 = 3;
pub const KIND_CANCEL: u8 = 4;
pub const KIND_WHEEL: u8 = 8;
pub const BTN_PRIMARY: u8 = 0x01;
/// Wheel units: eighths of a surface pixel, or 1/120 detent.
pub const WHEEL_PIXELS: u8 = 0;
pub const WHEEL_DETENTS: u8 = 1;
/// A wheel detent's scroll, in CSS px (three lines of 16 px text).
pub const DETENT_PX: i32 = 48;

// input::gamepad MSG_STATE button bits (W3C standard mapping).
pub const PAD_STATE: u8 = 0x01;
pub const PAD_A: u16 = 1 << 0;
pub const PAD_UP: u16 = 1 << 12;
pub const PAD_DOWN: u16 = 1 << 13;
pub const PAD_LEFT: u16 = 1 << 14;
pub const PAD_RIGHT: u16 = 1 << 15;

/// Movement on either axis, in CSS pixels, that turns a press into a
/// drag.
pub const DRAG_SLOP: i32 = 8;

#[derive(Clone, Copy, Default)]
pub struct Interaction {
    pub focus: Target,
    pub focus_visible: bool,
    pub scrolls: Scrolls,
    /// The items each windowed list instantiates (`instance::compose`).
    pub windows: Windows,
    pressed: Target,
    pad_bits: u16,
    /// The scroll container the current drag moves (0 none), where the
    /// press began, and the offsets the container had when the drag began.
    drag_key: u32,
    drag_x0: i32,
    drag_y0: i32,
    drag_off0: (i32, i32),
    /// A primary press is down (from this surface), and it became a drag.
    down: bool,
    dragging: bool,
    /// The scroll container being scrolled, whose overlay scrollbar shows:
    /// by a drag until it ends, by a wheel until the next other input.
    pub scrolling: u32,
    /// Held keys by pointer: whether the slot is in use (from a press on a
    /// held key to the pointer's lift), the pointer's id, and the key it
    /// holds now, which is none while it is between keys.
    held_on: Arr<bool, MAX_POINTERS>,
    held_id: Arr<u8, MAX_POINTERS>,
    held: Arr<Target, MAX_POINTERS>,
    /// The document timeline and what runs on it (`anim.rs`).
    pub time: super::anim::Timeline,
    /// Scroll offsets bound to the model and said to the application
    /// (`snap.rs`).
    #[cfg(not(feature = "panel"))]
    pub bound: super::layout::Bindings,
}

/// Lay `t` out in `bounds` with the interaction's scroll offsets, keep the
/// offsets it applied, and scroll a visible focus ring into view, which can
/// take a second layout. Returns the node to draw the ring on, or `NONE`.
pub fn settle(t: &mut Tree, wk: &mut Work, bounds: Rect, ui: &mut Interaction) -> u16 {
    t.layout(wk, bounds, &ui.scrolls);
    ui.scrolls.sync(t);
    let ring = ui.ring(t);
    if t.reveal(ring, &mut ui.scrolls) {
        t.layout(wk, bounds, &ui.scrolls);
        ui.scrolls.sync(t);
    }
    ui.ring(t)
}

impl Interaction {
    /// The gamepad buttons held now, as W3C standard bits: every held key
    /// with the `GAMEPAD` verb, over every pointer.
    pub fn gamepad_buttons(&self) -> u16 {
        let mut bits = 0u16;
        for i in 0..MAX_POINTERS {
            let t = self.held[i];
            if self.held_on[i] && t.verb == GAMEPAD && t.arg < 16 {
                bits |= 1 << t.arg;
            }
        }
        bits
    }

    /// Let go of every gamepad button, as when the pad leaves the screen.
    pub fn release_gamepad(&mut self) {
        for i in 0..MAX_POINTERS {
            if self.held[i].verb == GAMEPAD {
                self.held[i] = Target::NONE;
            }
        }
    }

    /// The node to draw the focus ring on, or `NONE`.
    pub fn ring(&self, t: &Tree) -> u16 {
        if self.focus_visible {
            t.find(self.focus.verb, self.focus.arg)
        } else {
            NONE
        }
    }

    /// Apply a pointer event at the centre of CSS pixel `(x, y)`.
    pub fn pointer(&mut self, t: &Tree, kind: u8, buttons: u8, x: i32, y: i32) -> Outcome {
        self.pointer_at(t, 0, kind, buttons, x * FX + FX / 2, y * FX + FX / 2)
    }

    /// The held-key slot for pointer `id`, if it holds one.
    fn held_slot(&self, id: u8) -> Option<usize> {
        (0..MAX_POINTERS).find(|&i| self.held_on[i] && self.held_id[i] == id)
    }

    /// Held keys: press, slide and release for pointer `id`. Returns true
    /// when the event was about a held key and nothing else applies.
    #[allow(
        clippy::too_many_arguments,
        reason = "one pointer event's fields, passed as they arrive"
    )]
    fn hold(
        &mut self,
        t: &Tree,
        id: u8,
        kind: u8,
        buttons: u8,
        fx: i32,
        fy: i32,
        out: &mut Outcome,
    ) -> bool {
        let slot = self.held_slot(id);
        let under = t.hit(fx, fy);
        let key = if under != NONE && t.node(under).hold {
            Target::of(t, under)
        } else {
            Target::NONE
        };
        match kind {
            KIND_DOWN if buttons & BTN_PRIMARY != 0 && !key.is_none() => {
                if let Some(i) = slot {
                    out.released = self.held[i];
                    self.held_on[i] = false;
                    self.held[i] = Target::NONE;
                }
                if let Some(i) = (0..MAX_POINTERS).find(|&i| !self.held_on[i]) {
                    self.held_on[i] = true;
                    self.held_id[i] = id;
                    self.held[i] = key;
                    out.activated = key;
                }
                true
            }
            KIND_MOVE => match slot {
                Some(i) if key != self.held[i] => {
                    out.released = self.held[i];
                    self.held[i] = key;
                    out.activated = key;
                    true
                }
                Some(_) => true,
                None => false,
            },
            KIND_UP | KIND_CANCEL => match slot {
                Some(i) => {
                    out.released = self.held[i];
                    self.held_on[i] = false;
                    self.held[i] = Target::NONE;
                    true
                }
                None => false,
            },
            _ => false,
        }
    }

    /// Apply event `kind` of pointer `id` at `(fx, fy)` in layout units
    /// (CSS fx).
    pub fn pointer_at(
        &mut self,
        t: &Tree,
        id: u8,
        kind: u8,
        buttons: u8,
        fx: i32,
        fy: i32,
    ) -> Outcome {
        let mut out = Outcome::default();
        if self.hold(t, id, kind, buttons, fx, fy, &mut out) {
            return out;
        }
        // An overlay scrollbar shows while its container is scrolled: it
        // goes with the drag's end, or the next input after a wheel.
        if (kind != KIND_MOVE || !self.dragging) && self.scrolling != 0 {
            self.scrolling = 0;
            out.repaint = true;
        }
        match kind {
            KIND_DOWN if buttons & BTN_PRIMARY != 0 => {
                let hit = Target::of(t, t.hit(fx, fy));
                self.pressed = hit;
                self.drag_key = 0;
                self.drag_x0 = fx;
                self.drag_y0 = fy;
                self.down = true;
                self.dragging = false;
                if !hit.is_none() {
                    self.focus = hit;
                }
                if self.focus_visible {
                    self.focus_visible = false;
                    out.repaint = true;
                }
            }
            KIND_MOVE if buttons & BTN_PRIMARY != 0 && self.down => {
                let (dx, dy) = (fx - self.drag_x0, fy - self.drag_y0);
                let slop = DRAG_SLOP * FX;
                if !self.dragging && (dx.abs() >= slop || dy.abs() >= slop) {
                    // The content follows the pointer: a drag down scrolls
                    // toward the start.
                    let (x0, y0) = (self.drag_x0, self.drag_y0);
                    if t.scroll_target(x0, y0, -dx, -dy, true) != 0 {
                        self.dragging = true;
                        self.pressed = Target::NONE;
                        self.drag_key = t.scroll_target(x0, y0, -dx, -dy, false);
                        self.drag_off0 = self.scrolls.get_xy(self.drag_key);
                    }
                }
                if self.dragging && self.drag_key != 0 {
                    let (x0, y0) = self.drag_off0;
                    if self.scroll_to(t, self.drag_key, x0 - dx, y0 - dy) {
                        out.repaint = true;
                    }
                    self.scrolling = self.drag_key;
                    // Nothing snaps while the drag holds (`snap.rs`).
                    #[cfg(not(feature = "panel"))]
                    {
                        self.scrolls.intent = Intent {
                            key: self.drag_key,
                            from: self.drag_off0,
                            hold: true,
                        };
                    }
                }
            }
            KIND_UP => {
                let hit = Target::of(t, t.hit(fx, fy));
                if !self.dragging && !self.pressed.is_none() && hit == self.pressed {
                    out.activated = hit;
                }
                // A drag's end snaps where it left the container.
                #[cfg(not(feature = "panel"))]
                if self.scrolls.intent.hold {
                    self.scrolls.intent.hold = false;
                    out.repaint = true;
                }
                self.pressed = Target::NONE;
                self.drag_key = 0;
                self.down = false;
                self.dragging = false;
            }
            KIND_CANCEL => {
                #[cfg(not(feature = "panel"))]
                if self.scrolls.intent.hold {
                    self.scrolls.intent.hold = false;
                    out.repaint = true;
                }
                self.pressed = Target::NONE;
                self.drag_key = 0;
                self.down = false;
                self.dragging = false;
            }
            _ => {}
        }
        out
    }

    /// Set the offsets of the scroll container `key` to `(x, y)` CSS fx,
    /// on the axes the user can scroll and within what the last layout
    /// allowed. Returns whether one changed.
    fn scroll_to(&mut self, t: &Tree, key: u32, x: i32, y: i32) -> bool {
        let Some((flags, _, mx, _, my)) = t.scroll_state(key) else {
            return false;
        };
        let (cx, cy) = self.scrolls.get_xy(key);
        let nx = if flags & NO_X != 0 {
            cx
        } else {
            super::layout::span(x, mx)
        };
        let ny = if flags & NO_Y != 0 {
            cy
        } else {
            y.min(my).max(0)
        };
        if (nx, ny) == (cx, cy) {
            return false;
        }
        self.scrolls.set_xy(key, nx, ny);
        true
    }

    /// Scroll by `(dx, dy)` CSS fx, as a wheel does at `(fx, fy)`:
    /// positive toward the end. The first container along the scroll chain
    /// there with room that way takes it (`Tree::scroll_target`).
    pub fn wheel(&mut self, t: &Tree, fx: i32, fy: i32, dx: i32, dy: i32) -> Outcome {
        let mut out = Outcome::default();
        let key = t.scroll_target(fx, fy, dx, dy, false);
        if key == 0 {
            return out;
        }
        let (x, y) = self.scrolls.get_xy(key);
        if self.scroll_to(t, key, x + dx, y + dy) {
            out.repaint = true;
            self.scrolling = key;
            #[cfg(not(feature = "panel"))]
            {
                self.scrolls.intent = Intent {
                    key,
                    from: (x, y),
                    hold: false,
                };
            }
        }
        if self.focus_visible {
            self.focus_visible = false;
            out.repaint = true;
        }
        out
    }

    /// Apply a gamepad state snapshot's button bits. Only presses since the
    /// previous snapshot count.
    pub fn pad(&mut self, t: &Tree, bits: u16) -> Outcome {
        let mut out = Outcome::default();
        let pressed = bits & !self.pad_bits;
        self.pad_bits = bits;
        if pressed == 0 {
            return out;
        }
        if self.scrolling != 0 {
            self.scrolling = 0;
            out.repaint = true;
        }
        let dirs = [
            (PAD_UP, Dir::Up),
            (PAD_DOWN, Dir::Down),
            (PAD_LEFT, Dir::Left),
            (PAD_RIGHT, Dir::Right),
        ];
        for (bit, dir) in dirs {
            if pressed & bit == 0 {
                continue;
            }
            let from = t.find(self.focus.verb, self.focus.arg);
            let to = if from == NONE {
                t.initial_focus()
            } else {
                t.navigate(from, dir)
            };
            if to != NONE {
                let target = Target::of(t, to);
                if target != self.focus || !self.focus_visible {
                    out.repaint = true;
                }
                self.focus = target;
                self.focus_visible = true;
            }
        }
        if pressed & PAD_A != 0 {
            if t.find(self.focus.verb, self.focus.arg) == NONE {
                self.focus = Target::of(t, t.initial_focus());
            }
            if !self.focus_visible {
                self.focus_visible = true;
                out.repaint = true;
            }
            out.activated = self.focus;
        }
        out
    }
}
