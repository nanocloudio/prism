//! SVG background images (CSS Backgrounds 3 §3.9, CSS Images 3 §5.3),
//! as the reference browser draws them: the file a `background-image: url(x.svg)`
//! names is a `css` picture (read with the pictures, `mask.rs`
//! `css_svgs`), drawn as a `GK_IMAGE` layer whose image is that picture
//! (`BG_PICTURE`), as a `mask-image`'s is.
//!
//! Its natural size and ratio are the reference browser's (`SVGOuterSVGFrame`): a side
//! from a `width` or `height` that is no percentage; the ratio from both,
//! where both are (none where either is 0), else from the `viewBox` (a
//! fragment's `<view>` replacing it). The tile is CSS Images 3's default
//! sizing of that against `background-size`; what the positioning area
//! decides (`contain`, `cover`, a percentage, a side neither the size
//! nor the image gives) is left to the session, the rest resolved here.
//!
//! The reference browser draws the SVG with the tile as its viewport. A tile known here
//! is a picture compiled at that size (`Pic::tile`); one the layout sizes
//! is the picture at its own size, scaled (drawn as paths), where scaling
//! draws what a viewport of that size would: a `viewBox` stretched
//! (`preserveAspectRatio="none"`), one kept in a tile of its ratio, a
//! file with no `viewBox` sized both ways (the reference browser scales it to the
//! tile), or content placed in percentages alone (`linear`).
//!
//! Refused, where the layer is declared: a tile that repeats; a file from
//! the root or by URL; `currentColor` in the file; a percentage `width`
//! or `height` with a `viewBox` that keeps its ratio, or with content
//! not in percentages; a tile the layout sizes that scaling would not
//! draw as the reference browser does; a ratio Prism cannot hold exactly.

use super::*;

impl C {
    /// Background layer `l` of element `e` naming SVG file `url`
    /// (`file#frag`, `bg.rs` `layer_row`) into `row`.
    pub(super) fn bg_svg(&mut self, e: u16, l: &bg::Layer, url: Span, row: &mut Row) {
        let u = self.bytes(url);
        let h = u.iter().position(|&c| c == b'#').unwrap_or(u.len());
        let file = Span {
            s: url.s,
            n: h as u32,
        };
        let frag = fixed::at(u, (h + 1).min(u.len())..);
        if !mask::beside(self.bytes(file)) {
            self.error(l.at, mask::UNREAD);
            return;
        }
        if l.rx != BR_NONE || l.ry != BR_NONE {
            self.error(
                l.at,
                msg!(b"an SVG background image that repeats is not drawn by Prism yet: give it `background-repeat: no-repeat`"),
            );
            return;
        }
        let k = (0..self.npics).find(|&k| {
            let p = self.pics[k];
            p.css
                && !p.wrap
                && p.tile.0 == 0
                && self.bytes(p.path) == self.bytes(file)
                && self.bytes(p.frag) == frag
        });
        self.els[e as usize].any_bg_image = true;
        let Some(k) = k.filter(|&k| self.pics[k].src.n > 0) else {
            // No file (warned when it was read): nothing drawn, as
            // The reference browser draws nothing; the clip still cuts the colour.
            if l.clip != 0 {
                self.layer_geo(l, 0xFF, (0, 0), row);
            }
            return;
        };
        if !self.draws(vd::OP_PICTURE) && !self.draws(vd::OP_FILL_PATH) {
            self.consumer_lacks(
                l.at,
                vd::OP_FILL_PATH,
                msg!(b"an SVG background image is drawn as a picture"),
            );
            return;
        }
        let p = self.pics[k];
        let (s, end) = (p.src.s as usize, (p.src.s + p.src.n) as usize);
        let src = fixed::at(&self.mem, s..end);
        let mut root = match svg::root(src) {
            Ok(r) => r,
            Err(f) => {
                self.svg_error(f.at + s, f);
                return;
            }
        };
        let why: &[u8] = if svg::view(src, self.bytes(p.frag), &mut root).is_err() {
            msg!(b"this background image names an SVG fragment Prism does not draw")
        } else if src
            .windows(12)
            .any(|w| w.eq_ignore_ascii_case(b"currentcolor"))
        {
            msg!(b"an SVG background image drawing in `currentColor` is not drawn by Prism yet")
        } else {
            b""
        };
        if !why.is_empty() {
            self.error(l.at, why);
            return;
        }
        // A percentage `width` or `height`: no natural side, and the reference browser
        // scales the content by its inverse.
        let mut i = 0;
        let pct = match svg::next_tag(src, &mut i) {
            Ok(Some(t)) => [&b"width"[..], b"height"]
                .iter()
                .any(|n| svg::attr(t.attrs, n).is_some_and(|v| trim(v).ends_with(b"%"))),
            _ => false,
        };
        let linear = root.view.is_none() && linear(src);
        let (w, h) = (root.width, root.height);
        let ratio = match (w, h) {
            (Some(w), Some(h)) => (w > 0.0 && h > 0.0).then(|| w / h),
            _ => root.ratio(),
        };
        // The tile (CSS Images 3 §5.3): sizes in px where they do not
        // depend on the positioning area.
        let px = |v: f64| Sz::px((v * FX as f64 + 0.5) as i32);
        let full = Sz {
            kind: SZ_PCT,
            v: 10_000,
        };
        let mut ml = *l;
        let auto = |s: Sz| s == Sz::AUTO;
        if ml.fit != 0 {
            if ratio.is_none() {
                (ml.size, ml.fit) = ([full; 2], 0);
            }
        } else {
            match (auto(ml.size[0]), auto(ml.size[1]), ratio) {
                (true, true, _) if w.is_some() && h.is_some() => {
                    ml.size = [px(w.unwrap_or(0.0)), px(h.unwrap_or(0.0))];
                }
                (true, true, Some(r)) => match (w, h) {
                    (Some(w), _) => ml.size = [px(w), px(w / r)],
                    (_, Some(h)) => ml.size = [px(h * r), px(h)],
                    _ => ml.fit = BG_CONTAIN,
                },
                (true, true, None) => ml.size = [w.map_or(full, px), h.map_or(full, px)],
                (false, true, None) => ml.size[1] = h.map_or(full, px),
                (true, false, None) => ml.size[0] = w.map_or(full, px),
                (false, true, Some(r)) if ml.size[0].kind == SZ_PX => {
                    ml.size[1] = px(ml.size[0].v as f64 / FX as f64 / r);
                }
                (true, false, Some(r)) if ml.size[1].kind == SZ_PX => {
                    ml.size[0] = px(ml.size[1].v as f64 / FX as f64 * r);
                }
                _ => {}
            }
        }
        // A ratio past 2^21 `contain`ed: a tile under 1/128 px across in
        // any area Prism lays out (16,384 px), at the area's corner, of
        // which the reference browser draws nothing (its snapped rectangle is empty).
        let thin = ratio.is_some_and(|r| !(1.0 / 2_097_152.0..=2_097_152.0).contains(&r));
        if thin && ml.fit == BG_CONTAIN && ml.pos == bg::LAYER0.pos {
            if l.clip != 0 {
                self.layer_geo(l, 0xFF, (0, 0), row);
            }
            return;
        }
        // Where the layout keeps the ratio: as a natural size in px that
        // holds it exactly.
        let locked = ml.fit != 0 || ml.size.iter().any(|&s| auto(s));
        let nat = match ratio {
            Some(r) if locked => match ratio_px(r, w.zip(h).or(root.view.map(|v| (v[2], v[3])))) {
                Some(n) => n,
                None => {
                    self.error(l.at, msg!(b"an SVG background image whose ratio Prism cannot hold exactly (as whole px of at most 65,535) in a tile the layout sizes is not drawn by Prism yet"));
                    return;
                }
            },
            _ => (1, 1),
        };
        let own = root.natural().unwrap_or((300.0, 150.0));
        let fixed = !locked && ml.size.iter().all(|s| s.kind == SZ_PX);
        let (view, keeps) = (root.view.is_some(), root.keeps_ratio());
        let ok = if fixed {
            // Compiled at the tile as the reference browser draws the file there; a
            // percentage size the reference browser scales by its inverse.
            !pct || (view && !keeps) || linear
        } else {
            match (view, keeps) {
                (true, false) => true,
                (true, true) => !pct && locked && ratio.is_some(),
                _ => (w.is_some() && h.is_some()) || linear,
            }
        };
        if !ok {
            self.error(l.at, msg!(b"an SVG background image is drawn by Prism where its tile is in px, or scales to the tile as the browser draws it (a `viewBox` stretched or kept in a tile of its ratio; no `viewBox` and a `width` and `height`; content in percentages alone)"));
            return;
        }
        // Compiled at the tile, or (scaled by the layout) at 1,024 px on a
        // side, 2^16 fx: VideoDraw's matrix then holds the scale to the
        // tile exactly (the tile's device fx in 16.16), up to 32 times
        // (`MATRIX_MAX`). One whose `viewBox` keeps its ratio is at that
        // ratio, 1,024 px its longer side.
        let at = |v: f64| (v * FX as f64 + 0.5) as i32;
        let tile = match ratio {
            _ if fixed => (ml.size[0].v, ml.size[1].v),
            Some(r) if keeps && r < 1.0 => (at(1024.0 * r), 1024 * FX),
            Some(r) if keeps => (1024 * FX, at(1024.0 / r)),
            _ => (1024 * FX, 1024 * FX),
        };
        let k = if tile.0 <= 0 || tile.1 <= 0 || tile == (at(own.0), at(own.1)) {
            k
        } else {
            let j = (0..self.npics).find(|&j| {
                let q = self.pics[j];
                q.css && q.tile == tile && q.path.s == p.path.s && q.frag.s == p.frag.s
            });
            match j {
                Some(j) => j,
                None if self.npics < MAX_PICS => {
                    self.pics[self.npics] = Pic { tile, ..p };
                    self.npics += 1;
                    self.npics - 1
                }
                None => {
                    self.error(l.at, msg!(b"more pictures (SVGs) than a document holds"));
                    return;
                }
            }
        };
        if !fixed {
            // Drawn as paths, or refused (`pictures`).
            self.pics[k].scaled = l.at + 1;
        }
        self.pics[k].shown = true;
        self.layer_geo(&ml, k as i32, nat, row);
        row.grad_geo.a |= BG_PICTURE;
    }
}

/// Ratio `r` (of `pair`, the sides it is from) as whole px of at most
/// 65,535 each, exactly: the pair scaled by a whole number where both are
/// whole, else the nearest within a millionth; `None` past that.
fn ratio_px(r: f64, pair: Option<(f64, f64)>) -> Option<(i32, i32)> {
    const M: f64 = 65_535.0;
    let whole = |v: f64| v == (v as i64) as f64;
    if let Some((a, b)) = pair {
        if whole(a) && whole(b) && a >= 1.0 && b >= 1.0 && a.max(b) <= M {
            let m = ((M / a.max(b)) as i64) as f64;
            return Some(((a * m) as i32, (b * m) as i32));
        }
    }
    let near = |v: f64| ((v + 0.5) as i64) as f64;
    let (a, b) = if r >= 1.0 {
        (M, near(M / r))
    } else {
        (near(M * r), M)
    };
    let err = (a / b - r) / r;
    (a >= 1.0 && b >= 1.0 && (-1e-6..=1e-6).contains(&err)).then_some((a as i32, b as i32))
}

/// Whether SVG file `src` (no `viewBox`) places its content in
/// percentages of its viewport alone, so that drawn scaled it draws what
/// a viewport of the tile's size would: `rect`s (in `g`s) whose `x`, `y`,
/// `width` and `height` are percentages or 0, filled, with no stroke,
/// transform or style; a `title` or `desc`.
fn linear(src: &[u8]) -> bool {
    let mut i = 0;
    let mut first = true;
    loop {
        let t = match svg::next_tag(src, &mut i) {
            Ok(Some(t)) => t,
            Ok(None) => return !first,
            Err(_) => return false,
        };
        if t.closing {
            continue;
        }
        let root = first;
        first = false;
        let rect = svg::eq_ci(t.name, b"rect");
        let text = svg::eq_ci(t.name, b"title") || svg::eq_ci(t.name, b"desc");
        if root != svg::eq_ci(t.name, b"svg") || !(root || rect || text || svg::eq_ci(t.name, b"g"))
        {
            return false;
        }
        let mut j = 0;
        while let Some((n, v, _)) = svg::next_attr(t.attrs, &mut j) {
            let geo = matches!(as_word(n), "x" | "y" | "width" | "height");
            let ok = if root {
                geo && !matches!(as_word(n), "x" | "y")
                    || n.starts_with(b"xmlns")
                    || matches!(as_word(n), "version" | "baseProfile" | "id")
            } else if geo {
                rect && (trim(v).ends_with(b"%") || matches!(as_word(trim(v)), "0"))
            } else {
                matches!(as_word(n), "fill" | "fill-opacity" | "opacity" | "id")
            };
            if !ok {
                return false;
            }
        }
    }
}
