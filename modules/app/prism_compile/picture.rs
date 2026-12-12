//! `<picture>`, `srcset` and `sizes` (HTML §4.8.4.2-§4.8.4.3), chosen as
//! The reference browser chooses (`ResponsiveImageSelector`): the first `<source>`
//! of a `<picture>` whose `type` the reference browser decodes (and that has no
//! `media`), else the `<img>`'s own `srcset` with its `src` as a `1x`
//! candidate; of that set, for the device pixel ratio, the candidate of
//! the lowest density at or above it, else the densest. A `w` descriptor's
//! density is its width over the `sizes` length.
//!
//! The choice is made when the document compiles, for each of its scales
//! (`scales`): one candidate for all of them is drawn as the `<img src>`
//! it names (its natural size divided by its density); refused where the
//! scales choose differently, where a `media` or a `sizes` that depends on
//! the viewport would choose (`vw`, a media condition, no `sizes` with
//! `w`), and for an SVG at a density other than 1. A candidate that
//! cannot be read is broken, as the reference browser draws it: there is no
//! fallback to another candidate.

use super::*;

/// The most candidates a source set holds.
const MAX_CANDIDATES: usize = 16;

/// A candidate: its URL and its density, `num / den`.
#[derive(Clone, Copy, Default)]
struct Cand {
    url: Span,
    num: u32,
    den: u32,
}

/// A decimal number (digits, perhaps a `.` and digits) in thousandths.
fn milli_num(v: &[u8]) -> Option<u32> {
    let (whole, frac) = match v.iter().position(|&c| c == b'.') {
        Some(p) => (fixed::at(v, ..p), fixed::at(v, p + 1..)),
        None => (v, &b""[..]),
    };
    if whole.is_empty() && frac.is_empty()
        || whole.len() > 6
        || !whole.iter().chain(frac).all(|c| c.is_ascii_digit())
    {
        return None;
    }
    let mut n = 0u32;
    for &c in whole {
        n = n * 10 + (c - b'0') as u32;
    }
    let mut m = 0u32;
    for k in 0..3 {
        m = m * 10 + frac.get(k).map_or(0, |&c| (c - b'0') as u32);
    }
    Some(n * 1000 + m)
}

/// Whether the reference browser decodes images of MIME type `t` (a `<source>`'s
/// `type`; empty: no type, taken).
fn type_ok(t: &[u8]) -> bool {
    let t = trim(t);
    let t = &t[..t.iter().position(|&c| c == b';').unwrap_or(t.len())];
    let t = trim(t);
    if t.is_empty() {
        return true;
    }
    // Lowered and matched in place: a table of literals would hold
    // absolute pointers.
    let mut b = [0u8; 16];
    if t.len() > b.len() {
        return false;
    }
    for (o, c) in b.iter_mut().zip(t) {
        *o = c.to_ascii_lowercase();
    }
    words(b"image/png image/apng image/jpeg image/jpg image/pjpeg image/gif image/webp image/avif image/bmp image/x-icon image/svg+xml", &b[..t.len()])
}

impl C {
    /// `<img>` `e`'s picture: the candidate its `<picture>`'s sources or
    /// its own `srcset` and `src` choose (above); `false` when it has
    /// none of them (no picture), or a refusal was reported.
    pub(super) fn img_source(&mut self, e: u16) -> bool {
        let el = self.els[e as usize];
        // The `<picture>`'s sources before it, in order.
        let mut set = None;
        if el.parent != NO && self.bytes(self.els[el.parent as usize].tag) == b"picture" {
            let mut c = self.els[el.parent as usize].first;
            while c != NO && c != e {
                if self.bytes(self.els[c as usize].tag) == b"source" {
                    if let Some(m) = self.attr(c, b"media") {
                        if !trim(self.bytes(m.val)).eq_ignore_ascii_case(b"all") {
                            self.error(
                                m.pos,
                                msg!(b"a `<source>` chosen by `media` follows the viewport: Prism chooses a picture's source when the document compiles"),
                            );
                            return true;
                        }
                    }
                    let ty = self.attr(c, b"type");
                    let typed = ty.is_none_or(|t| type_ok(self.bytes(t.val)));
                    if let (Some(s), true) = (self.attr(c, b"srcset"), typed) {
                        set = Some((c, s));
                        break;
                    }
                }
                c = self.els[c as usize].next;
            }
        }
        let (owner, srcset) = match set {
            Some((c, s)) => (c, Some(s)),
            None => (e, self.attr(e, b"srcset")),
        };
        let src = self.attr(e, b"src").filter(|_| owner == e);
        let Some(srcset) = srcset else {
            return match src {
                Some(a) => {
                    self.add_pic(e, Span::default(), a.val, true, a.pos);
                    true
                }
                None => false,
            };
        };
        let mut cands = [Cand::default(); MAX_CANDIDATES];
        let Some(mut n) = self.candidates(owner, srcset, &mut cands) else {
            return true;
        };
        // The `src` is a 1x candidate unless one is.
        if let Some(a) = src {
            let one = (*fixed::at(&cands[..], ..n)).iter().any(|c| c.num == c.den);
            if !one && n < MAX_CANDIDATES && a.val.n > 0 {
                cands[n] = Cand {
                    url: a.val,
                    num: 1,
                    den: 1,
                };
                n += 1;
            }
        }
        if n == 0 {
            return false;
        }
        // Each scale's choice; one for all.
        let mut chosen = NO as usize;
        for si in 0..self.f.nscales.max(1) {
            let d = if self.f.nscales == 0 {
                8
            } else {
                (*fixed::at(&self.f.scales[..], si)) as u64
            };
            // Density `num / den` against the ratio `d / 8`.
            let at_least = |c: &Cand| c.num as u64 * 8 >= d * c.den as u64;
            let less =
                |a: &Cand, b: &Cand| (a.num as u64 * b.den as u64) < (b.num as u64 * a.den as u64);
            let mut best = 0;
            for i in 1..n {
                let (c, b) = (fixed::at(&cands[..], i), &cands[best]);
                if (!at_least(b) && less(b, c)) || (at_least(c) && less(c, b)) {
                    best = i;
                }
            }
            if chosen != NO as usize && chosen != best {
                self.error(
                    srcset.pos,
                    msg!(b"`srcset` chooses another image at each of the document's device pixel ratios (`scales`): Prism draws one"),
                );
                return true;
            }
            chosen = best;
        }
        let c = *fixed::at(&cands[..], chosen);
        let u = self.bytes(c.url);
        if c.num != c.den
            && u.len() > 4
            && (*fixed::at(u, u.len() - 4..)).eq_ignore_ascii_case(b".svg")
        {
            self.error(
                srcset.pos,
                msg!(b"an SVG `srcset` candidate at a density other than 1x is not drawn by Prism yet"),
            );
            return true;
        }
        self.add_pic(e, Span::default(), c.url, true, srcset.pos);
        let p = self.els[e as usize].pic;
        if p != NO && c.num != c.den {
            self.pics[p as usize].dens = (c.num, c.den);
        }
        true
    }

    /// The candidates of `srcset` (HTML §4.8.4.3.10, "parse a srcset
    /// attribute") on element `owner`, its `w` descriptors made densities
    /// by its `sizes`; `None` when refused (reported here).
    fn candidates(
        &mut self,
        owner: u16,
        srcset: Attr,
        out: &mut [Cand; MAX_CANDIDATES],
    ) -> Option<usize> {
        let v = srcset.val;
        let (mut i, mut n) = (0usize, 0usize);
        let mut sizes_fx = 0u32;
        loop {
            let b = self.bytes(v);
            while i < b.len() && (is_space(b[i]) || b[i] == b',') {
                i += 1;
            }
            if i >= b.len() {
                break;
            }
            let s = i;
            while i < b.len() && !is_space(b[i]) {
                i += 1;
            }
            let mut e = i;
            let mut descs = Span::default();
            if (*fixed::at(b, e - 1)) == b',' {
                while e > s && (*fixed::at(b, e - 1)) == b',' {
                    e -= 1;
                }
            } else {
                // Descriptors, to the next comma outside parentheses.
                let d0 = i;
                let mut depth = 0u32;
                while i < b.len() && (depth > 0 || b[i] != b',') {
                    match b[i] {
                        b'(' => depth += 1,
                        b')' => depth = depth.saturating_sub(1),
                        _ => {}
                    }
                    i += 1;
                }
                descs = Span {
                    s: v.s + d0 as u32,
                    n: (i - d0) as u32,
                };
            }
            let url = Span {
                s: v.s + s as u32,
                n: (e - s) as u32,
            };
            let d = trim(self.bytes(descs));
            let x = d.strip_suffix(b"x").and_then(milli_num);
            let w = d
                .strip_suffix(b"w")
                .and_then(milli_num)
                .filter(|w| w % 1000 == 0);
            let none = d.is_empty();
            let (num, den) = if none {
                (1, 1)
            } else if let Some(x) = x {
                (x, 1000)
            } else if let Some(w) = w {
                if sizes_fx == 0 {
                    sizes_fx = self.sizes_fx(owner)?;
                }
                (w / 1000 * FX as u32, sizes_fx)
            } else {
                self.error_span(
                    srcset.pos,
                    msg!(b"a `srcset` candidate's descriptor is one density (`2x`) or width (`400w`) in Prism: "),
                    descs,
                    b"",
                );
                return None;
            };
            if num == 0 {
                continue;
            }
            if n == MAX_CANDIDATES {
                self.error(
                    srcset.pos,
                    msg!(b"a `srcset` of more than sixteen candidates"),
                );
                return None;
            }
            out[n] = Cand { url, num, den };
            n += 1;
        }
        Some(n)
    }

    /// The `sizes` of element `owner` as one px length (fx): refused where
    /// it follows the viewport (a media condition, `vw`, or none given,
    /// which is `100vw`).
    fn sizes_fx(&mut self, owner: u16) -> Option<u32> {
        let a = self.attr(owner, b"sizes");
        let fx = a.and_then(|a| px_fx(trim(self.bytes(a.val))));
        match fx {
            Some(v) if v > 0 => Some(v as u32),
            _ => {
                let pos = a.map_or(self.els[owner as usize].pos, |a| a.pos);
                self.error(
                    pos,
                    msg!(b"`w` descriptors are chosen by `sizes`, which Prism takes as one px length (a media condition or `vw`, or no `sizes`, follows the viewport)"),
                );
                None
            }
        }
    }

    /// The `source` children of each `<picture>`: no boxes.
    pub(super) fn picture_sources(&mut self) {
        for e in 0..self.nel {
            let el = self.els[e];
            if el.anon || el.skip || el.parent == NO || self.bytes(el.tag) != b"source" {
                continue;
            }
            if self.bytes(self.els[el.parent as usize].tag) != b"picture" {
                continue;
            }
            self.els[e].skip = true;
            let p = &mut self.els[el.parent as usize];
            p.elems = p.elems.saturating_sub(1);
        }
    }
}

impl C {
    /// Whether image `e`, an item of flex row `p`, is stretched across a
    /// row of a definite height whose width follows its content: the reference browser
    /// 150 counts the width the image's ratio gives that height, where
    /// layout (`layout.rs` `flex_line`) has it only once the row is placed.
    pub(super) fn fit_stretched_img(&mut self, e: u16, p: u16) -> bool {
        let auto = |s: &mut Self, e: u16, k: &[u8]| {
            matches!(s.own_value(e, k).map(as_word), None | Some("auto"))
        };
        let stretch = |s: &mut Self, e: u16, k: &[u8]| {
            matches!(
                s.own_value(e, k).map(as_word),
                None | Some("auto" | "normal" | "stretch")
            )
        };
        let abs = out_of_flow(self.els[p as usize].st_position);
        let q = self.layout_parent(p);
        let fits = auto(self, p, b"width")
            && (abs && (auto(self, p, b"left") || auto(self, p, b"right"))
                || matches!(
                    self.own_value(p, b"float").map(as_word),
                    Some("left" | "right")
                )
                || matches!(
                    self.own_value(p, b"display").map(as_word),
                    Some("inline-flex" | "-webkit-inline-flex")
                )
                || q != NO
                    && matches!(self.els[q as usize].kind, K_ROW | K_GRID | K_STACK | K_TROW));
        fits && auto(self, e, b"height")
            && stretch(self, e, b"align-self")
            && stretch(self, p, b"align-items")
            && (!auto(self, p, b"height")
                || abs && !auto(self, p, b"top") && !auto(self, p, b"bottom"))
    }
}
