//! CSS masking on a box (CSS Masking 1), as the reference browser draws it:
//! `clip-path: url()` naming a `<clipPath>` of the document or of an SVG
//! file beside it, lowered to the one path `CP_PATH` places on the box
//! (`layout.rs`); `mask-image` and its longhands, one layer, cascaded
//! whole when the document compiles (`mask_row`) and written as a row of
//! its own, a `GK_MASK` layer (a gradient, a raster as a background's,
//! or an SVG file's picture) the session draws into a `LAYER_BEGIN` mask
//! over the box; and the SVG files a stylesheet names for either, read
//! with the pictures (`css_svgs`).
//!
//! A `<mask>` element by `url()` is a picture of its own (`mask_element`).
//!
//! Refused, where they stand: more than one layer; `no-clip`; a gradient
//! with any longhand but `mask-mode` past its initial value; a `<mask>`
//! whose content is in `objectBoundingBox` units or whose region may cut
//! the box (`svg::css_mask`); an SVG whose `viewBox` keeps its ratio in a
//! tile of another; a mask on an inline box, `body`, a transformed box or
//! inside another; a mask under a condition. A mask needs `groups`, one
//! drawn from a file or a `<mask>` `raster` too.

use super::*;

impl C {
    /// `clip-path: url(file#id)` `v` of declaration `d`: the `<clipPath>`
    /// it names (in the document's SVGs, or in an SVG file beside it read
    /// for it, `css_svgs`) lowered to one path as `CP_PATH`'s, its content
    /// in the border box's px (fx; `userSpaceOnUse`) or in its share of it
    /// (`objectBoundingBox`, 16,384 to the side), every shape in one path.
    /// A name matching no `<clipPath>`, or a file that cannot be read or
    /// is from another origin than its document's, clips nothing (the reference browser
    /// 150).
    pub(super) fn clip_url(&mut self, d: Decl, v: &[u8], row: &mut Row) {
        let Some((a, b)) = bg::url_in(v) else {
            self.error_span(
                d.pos,
                msg!(b"a `clip-path: url()` Prism does not read: "),
                d.prop,
                b"",
            );
            return;
        };
        let u = fixed::at(v, a..b);
        let h = u.iter().position(|&c| c == b'#').unwrap_or(u.len());
        let mut ub = [0u8; 256];
        if u.len() > ub.len() || !beside(fixed::at(u, ..h)) {
            self.error(d.pos, UNREAD);
            return;
        }
        fixed::put(&mut ub, 0, u);
        let (file, frag) = (fixed::at(&ub, ..h), &ub[(h + 1).min(u.len())..u.len()]);
        let mut found = None;
        for k in 0..self.npics {
            let p = self.pics[k];
            let mine = if file.is_empty() {
                (p.sprite || !p.file) && p.src.n > 0
            } else {
                p.css && !p.cross && p.src.n > 0 && self.bytes(p.path) == file
            };
            if !mine {
                continue;
            }
            let (s, e) = (p.src.s as usize, (p.src.s + p.src.n) as usize);
            match svg::clip_src(&self.mem, s, e, frag) {
                Ok(None) => {}
                Ok(Some(c)) => {
                    found = Some(c);
                    break;
                }
                Err(f) => {
                    self.svg_error(f.at, f);
                    return;
                }
            }
        }
        let Some(c) = found else {
            return;
        };
        if c.refused {
            self.error(d.pos, msg!(b"a `<clipPath>` holding `<use>` or `<text>`, or clipped itself, is not drawn on a CSS box by Prism yet"));
            return;
        }
        // The content as an SVG of its own, its user units fx of the
        // box's px (`css_path`), or 1/16,384 of its sides.
        let at = self.ml;
        let mut ok = self.push_mem(b"<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"16384\" height=\"16384\" overflow=\"visible\"><g transform=\"");
        if c.obb {
            ok &= self.push_mem(b"scale(256) ");
        }
        let tf = c.tf.unwrap_or((0, 0));
        for k in tf.0..tf.1 {
            let ch = self.mem[k];
            ok &= self.push_mem(&[ch]);
        }
        // Its `clip-rule`, which its children inherit.
        ok &= self.push_mem(if c.evenodd {
            b"\" clip-rule=\"evenodd\">"
        } else {
            b"\">"
        });
        for k in c.inner.0..c.inner.1 {
            let ch = self.mem[k];
            ok &= self.push_mem(&[ch]);
        }
        ok &= self.push_mem(b"</g></svg>");
        let span = Span {
            s: at as u32,
            n: (self.ml - at) as u32,
        };
        let cmds = if ok {
            self.clip_svg(span)
        } else {
            Err(&b""[..])
        };
        let evenodd = match cmds {
            Ok((_, 0, _)) => None,
            Ok((_, _, eo)) => Some(eo),
            Err(msg) => {
                self.ml = at;
                self.error(
                    d.pos,
                    if msg.is_empty() {
                        msg!(b"a `<clipPath>` larger than Prism holds")
                    } else {
                        msg
                    },
                );
                return;
            }
        };
        let Some(eo) = evenodd else {
            // Nothing in it: the box is not drawn.
            self.ml = at;
            row.mask |= M_EFFECT;
            row.st.fx.set |= EF_CLIP;
            row.st.fx.clip_kind = CP_INSET;
            row.st.fx.clip = [
                Sz {
                    kind: SZ_PCT,
                    v: 10_000,
                },
                Sz::px(0),
                Sz::px(0),
                Sz::px(0),
                Sz::px(0),
            ];
            return;
        };
        // Kept once (`clip_poly` matches the text it keeps).
        let text = span;
        let j = self.cpolys[..self.ncpolys]
            .iter()
            .position(|&q| self.bytes(q) == self.bytes(text));
        let j = match j {
            Some(j) => {
                self.ml = at;
                j
            }
            None if self.ncpolys < MAX_CPOLYS => {
                self.cpolys[self.ncpolys] = text;
                self.ncpolys += 1;
                self.ncpolys - 1
            }
            None => {
                self.ml = at;
                self.error(
                    d.pos,
                    msg!(b"a document cuts more different `clip-path` polygons than Prism holds (16)"),
                );
                return;
            }
        };
        let units = if c.obb { CPF_X_PCT | CPF_Y_PCT } else { 0 };
        row.mask |= M_EFFECT;
        row.st.fx.set |= EF_CLIP;
        row.st.fx.clip_kind = CP_PATH;
        row.st.fx.clip = [
            Sz::px(j as i32),
            Sz::px(units | if eo { CPF_EVENODD } else { 0 }),
            Sz::AUTO,
            Sz::AUTO,
            Sz::AUTO,
        ];
    }

    /// The `<clipPath>` content SVG `t` (`clip_url`) drawn as vectors:
    /// where its commands start in `svg.vcmds`, how many (0: no shape),
    /// and its rule. Several shapes are one path, nonzero: refused where
    /// that is not their union (an even-odd one; subpaths turning both
    /// ways, whose windings would cancel where they overlap).
    pub(super) fn clip_svg(&mut self, t: Span) -> Result<(usize, usize, bool), &'static [u8]> {
        const MANY: &[u8] = msg!(b"a `<clipPath>` of several shapes is drawn by Prism as one path: its shapes even-odd, or turning both ways, are not drawn yet");
        let (s, e) = (t.s as usize, (t.s + t.n) as usize);
        let root = svg::root(fixed::at(&self.mem, s..e)).map_err(|f| f.msg)?;
        let src = svg::Src {
            mem: fixed::at(&self.mem, ..),
            at: s,
            end: e,
            doc: &[],
            file: None,
            font: svg::TextFont {
                pack: None,
                size: 16.0,
                why: svg::FONT_OK,
            },
        };
        let w = 16384.0 * FX as f64;
        self.svg.clip_rules = true;
        let out = self.svg.vectors(&src, &root, w, w, [0, 0, 0, 255], false);
        self.svg.clip_rules = false;
        out.map_err(|f| f.msg)?;
        let n = self.svg.nvshapes;
        if self.svg.retry != 0 || self.svg.full {
            return Err(b"");
        }
        if n == 0 {
            return Ok((0, 0, false));
        }
        let sh = fixed::at(&self.svg.vshapes, ..n);
        let c0 = sh[0].cmd0 as usize;
        let mut end = c0;
        for v in sh {
            if v.cmd0 as usize != end || (n > 1 && v.evenodd) {
                return Err(MANY);
            }
            end += v.ncmd as usize;
        }
        if n > 1 {
            // Each subpath's turn: the sign of its points' shoelace sum.
            let mut sign = 0.0f64;
            let mut area = 0.0f64;
            let (mut first, mut last) = ((0.0, 0.0), (0.0, 0.0));
            let turns = |area: f64, sign: &mut f64| {
                let both = area * *sign < 0.0;
                if area != 0.0 {
                    *sign = area;
                }
                both
            };
            for c in fixed::at(&self.svg.vcmds, c0..end) {
                let deg = match c.verb {
                    svg::V_LINE => 1,
                    svg::V_QUAD => 2,
                    svg::V_CUBIC => 3,
                    _ => 0,
                };
                if c.verb == svg::V_MOVE || c.verb == svg::V_CLOSE {
                    area += last.0 * first.1 - first.0 * last.1;
                    if turns(area, &mut sign) {
                        return Err(MANY);
                    }
                    area = 0.0;
                    if c.verb == svg::V_MOVE {
                        first = c.p[0];
                    }
                    last = first;
                }
                for q in fixed::at(&c.p, ..deg) {
                    area += last.0 * q.1 - q.0 * last.1;
                    last = *q;
                }
            }
            area += last.0 * first.1 - first.0 * last.1;
            if turns(area, &mut sign) {
                return Err(MANY);
            }
        }
        Ok((c0, end - c0, sh[0].evenodd))
    }

    /// Note each SVG file a `clip-path`, `mask` or `mask-image` names by
    /// `url(file.svg#id)` (the driver reads them with the pictures, as
    /// `css` pictures). Called with `bg_urls`, once the stylesheets are
    /// read and before they are parsed.
    pub fn css_svgs(&mut self) {
        for k in 0..self.nsheets {
            let s = self.sheets[k];
            self.css_svg_scan(s);
        }
        for e in 0..self.nel {
            if let Some(a) = self.attr(e as u16, b"style") {
                self.css_svg_scan(a.val);
            }
        }
    }

    fn css_svg_scan(&mut self, t: Span) {
        let (s, e) = (t.s as usize, (t.s + t.n) as usize);
        let mut i = s;
        while i + 4 < e {
            if !self.mem[i..i + 4].eq_ignore_ascii_case(b"url(") {
                i += 1;
                continue;
            }
            let mut d = i;
            while d > s && self.mem[d - 1] != b';' && self.mem[d - 1] != b'{' {
                d -= 1;
            }
            let decl = fixed::at(&self.mem, d..i);
            let ours = decl.iter().position(|&c| c == b':').is_some_and(|c| {
                let n = trim(fixed::at(decl, ..c));
                n.eq_ignore_ascii_case(b"clip-path")
                    || n.eq_ignore_ascii_case(b"mask")
                    || n.eq_ignore_ascii_case(b"mask-image")
                    || n.eq_ignore_ascii_case(b"background")
                    || n.eq_ignore_ascii_case(b"background-image")
            });
            let Some((a, b)) = bg::url_in(fixed::at(&self.mem, i..e)) else {
                i += 4;
                continue;
            };
            let (a, b) = (i + a, i + b);
            i = b;
            let f = self.mem[a..b]
                .iter()
                .position(|&c| c == b'#')
                .map_or(b, |h| a + h);
            let svg = f >= a + 4 && self.mem[f - 4..f].eq_ignore_ascii_case(b".svg");
            let path = Span {
                s: a as u32,
                n: (f - a) as u32,
            };
            if !ours || !svg || !beside(fixed::at(&self.mem, a..f)) {
                continue;
            }
            let frag = Span {
                s: (f + 1).min(b) as u32,
                n: (b - (f + 1).min(b)) as u32,
            };
            let known = self.pics[..self.npics].iter().any(|p| {
                p.css
                    && self.bytes(p.path) == self.bytes(path)
                    && self.bytes(p.frag) == self.bytes(frag)
            });
            if known || !self.bg_beside(a as u32, path) {
                continue;
            }
            if self.npics >= MAX_PICS {
                self.error(
                    a as u32,
                    msg!(b"more pictures (SVGs) than a document holds"),
                );
                return;
            }
            self.pics[self.npics] = Pic {
                // The root's: `body` is not known yet.
                el: 0,
                path,
                frag,
                file: true,
                css: true,
                ..Pic::default()
            };
            self.npics += 1;
        }
    }

    /// The SVG file `css` picture `k` names cannot be read: what names it
    /// clips and masks as the reference browser does with no file (a warning).
    pub fn css_svg_missing(&mut self, k: usize) {
        let p = self.pics[k].path;
        self.warn(p.s);
        self.dm(msg!(b"an SVG file a stylesheet names cannot be read: `"));
        self.dspan(p);
        self.dw(b"`\n");
    }

    /// The SVG file `css` picture `k` names is refused, `msg` said at it.
    pub fn css_svg_refused(&mut self, k: usize, msg: &[u8]) {
        let p = self.pics[k].path;
        self.error_span(p.s, msg, p, b"");
    }

    /// Element `e`'s `mask-image` layer from its matches `ms` as a row of
    /// its own (`GK_MASK`), or `None`: no mask, or refused (reported).
    pub(super) fn mask_row(&mut self, e: u16, ms: &[Match]) -> Option<Row> {
        let mut l = bg::LAYER0;
        l.origin = 0;
        let mut mode = 0u8;
        let mut any = false;
        for m in ms {
            let rule = self.rules[m.rule as usize];
            for d in rule.decl..rule.decl + rule.ndecl {
                let decl = self.decls[d as usize];
                if rule.ua || !mask_prop(self.bytes(decl.prop)) {
                    continue;
                }
                if m.cond != Cond::True {
                    self.error(
                        decl.pos,
                        msg!(b"a `mask` under a condition is not drawn by Prism yet"),
                    );
                    return None;
                }
                any = true;
                if !self.mask_decl(decl, &mut l, &mut mode) {
                    self.error_span(decl.pos, msg!(b"a `mask` value Prism does not read (one layer: an image, `mask-mode`, `-repeat`, `-position`, `-size`, `-origin`, `-clip`): "), decl.prop, b"");
                    return None;
                }
            }
        }
        if !any || l.img.n == 0 {
            return None;
        }
        let el = self.els[e as usize];
        let why: &[u8] = if el.kind == K_RUN {
            msg!(b"a `mask` on an inline box is not drawn by Prism yet")
        } else if e == self.body {
            msg!(b"a `mask` on `body` would mask the canvas, which Prism does not")
        } else if !self.doc_base(l.at).is_empty() {
            // The reference browser draws a mask in a document of another origin
            // (Fission's remote frame) off by the frame's offset.
            msg!(b"a `mask` in a document nested over http(s) is drawn by the browser off by the frame's offset: not drawn by Prism")
        } else {
            b""
        };
        if !why.is_empty() {
            self.error(l.at, why);
            return None;
        }
        if !self.takes(l.at, profile::CAP_GROUPS, msg!(b"a `mask`")) {
            return None;
        }
        if !self.draws(vd::OP_MASK | vd::OP_LAYER) {
            self.consumer_lacks(
                l.at,
                vd::OP_MASK | vd::OP_LAYER,
                msg!(b"a `mask` is drawn as a LAYER_BEGIN mask"),
            );
            return None;
        }
        let mut row = ROW0;
        row.st.mask = M_GRADIENT;
        let img = l.img;
        let v = self.bytes(img);
        let mut ub = [0u8; 256];
        let n = v.len().min(256);
        fixed::put(&mut ub, 0, fixed::at(v, ..n));
        let v = fixed::at(&ub, ..n);
        if let Some((a, b)) = bg::url_in(v) {
            if !self.takes(
                l.at,
                profile::CAP_RASTER,
                msg!(b"a `mask-image` named by `url()`"),
            ) {
                return None;
            }
            let u = fixed::at(v, a..b);
            let h = u.iter().position(|&c| c == b'#').unwrap_or(u.len());
            let svg = h >= 4 && u[h - 4..h].eq_ignore_ascii_case(b".svg");
            if h == 0 || svg {
                let frag = fixed::at(u, (h + 1).min(u.len())..);
                self.mask_svg(fixed::at(u, ..h), frag, &l, &mut mode, &mut row)?;
            } else {
                self.mask_raster(
                    Span {
                        s: img.s + a as u32,
                        n: (b - a) as u32,
                    },
                    &l,
                    &mut row,
                )?;
            }
        } else {
            let initial = l.rx == BR_REPEAT
                && l.ry == BR_REPEAT
                && l.pos == bg::LAYER0.pos
                && l.size == bg::LAYER0.size
                && l.fit == 0
                && l.origin == 0
                && l.clip == 0;
            if !initial {
                self.error(l.at, msg!(b"a gradient `mask-image` with `mask-repeat`, `-position`, `-size`, `-origin` or `-clip` is not drawn by Prism yet"));
                return None;
            }
            match gradient(v) {
                Ok((geo, n, stops)) if n > 0 => {
                    row.st.grad_geo = geo;
                    row.st.grad_n = n;
                    row.st.grad = stops;
                }
                Ok(_) => return None,
                Err(msg) => {
                    self.error(l.at, msg);
                    return None;
                }
            }
        }
        row.st.grad_geo.kind |= GK_MASK | if mode == 2 { GK_LUMINANCE } else { 0 };
        self.els[e as usize].any_fx |= EF_MASKED;
        Some(row)
    }

    /// A raster `mask-image` (`url` a background image's, `bg.rs`) into
    /// `row`: drawn as a background's layer; nothing (all masked) where
    /// it cannot be read.
    fn mask_raster(&mut self, url: Span, l: &bg::Layer, row: &mut Row) -> Option<()> {
        if !self.draws(vd::OP_PATTERN) {
            self.consumer_lacks(
                l.at,
                vd::OP_PATTERN,
                msg!(b"a raster `mask-image` is drawn as a pattern paint"),
            );
            return None;
        }
        if !self.bg_beside(l.at, url) {
            return None;
        }
        let hash = bg::fnv(self.bytes(url));
        let g = self.bgs[..self.nbgs]
            .iter()
            .copied()
            .find(|g| g.hash == hash);
        let Some(g) = g.filter(|g| g.state == bg::BG_OK) else {
            self.layer_geo(l, 0xFF, (0, 0), row);
            return Some(());
        };
        let k = (0..self.nres)
            .find(|&k| {
                self.res[k].dest == resource::dest::IMAGE
                    && self.bytes(self.res[k].url) == self.bytes(url)
            })
            .unwrap_or(self.nres);
        if k >= MAX_RESOURCES {
            self.error(
                l.at,
                msg!(
                    b"more images and media sources than an image names: sixteen resources at most"
                ),
            );
            return None;
        }
        if k == self.nres {
            self.res[k] = Res {
                dest: resource::dest::IMAGE,
                url,
            };
            self.nres += 1;
        }
        self.eager |= 1 << k;
        self.layer_geo(l, k as i32, (g.w as i32, g.h as i32), row);
        Some(())
    }

    /// An SVG `mask-image`, `file#frag` (`file` empty: the document's)
    /// into `row`: the file's picture (`css` picture `shown`), sized as a
    /// background image is (a `viewBox` alone: its ratio, `contain`d), or
    /// the `<mask>` it names (`mask_element`, its `mode` then the
    /// picture's alpha); nothing (all masked) where no file or element is
    /// found, as the reference browser draws it.
    fn mask_svg(
        &mut self,
        file: &[u8],
        frag: &[u8],
        l: &bg::Layer,
        mode: &mut u8,
        row: &mut Row,
    ) -> Option<()> {
        if !beside(file) {
            self.error(l.at, UNREAD);
            return None;
        }
        let k = (0..self.npics).find(|&k| {
            let p = self.pics[k];
            p.css
                && !p.wrap
                && p.tile.0 == 0
                && !file.is_empty()
                && self.bytes(p.path) == file
                && self.bytes(p.frag) == frag
        });
        let mut ok = k.is_some_and(|k| self.pics[k].src.n > 0);
        // A `<mask>` element, in the document's SVGs or the file.
        let mut spans = [(0usize, 0usize); MAX_PICS];
        let mut ns = 0;
        for p in fixed::at(&self.pics, ..self.npics) {
            let mine = if file.is_empty() {
                (p.sprite || !p.file) && p.src.n > 0
            } else {
                p.css && !p.cross && p.src.n > 0 && self.bytes(p.path) == file
            };
            if mine {
                (*fixed::at_mut(&mut spans[..], ns)) =
                    (p.src.s as usize, (p.src.s + p.src.n) as usize);
                ns += 1;
            }
        }
        for &(a, b) in fixed::at(&spans, ..ns) {
            if !frag.is_empty() && svg::named(&self.mem, a, b, frag, b"mask") {
                return self.mask_element(file, frag, (a, b), l, mode, row);
            }
        }
        if file.is_empty() {
            ok = false;
        }
        let Some(k) = k.filter(|_| ok) else {
            // Nothing to draw: the box is masked away.
            self.layer_geo(l, 0xFF, (0, 0), row);
            return Some(());
        };
        if !self.draws(vd::OP_PICTURE) && !self.draws(vd::OP_FILL_PATH) {
            self.consumer_lacks(
                l.at,
                vd::OP_FILL_PATH,
                msg!(b"an SVG `mask-image` is drawn as a picture"),
            );
            return None;
        }
        let p = self.pics[k];
        let (s, e) = (p.src.s as usize, (p.src.s + p.src.n) as usize);
        let mut root = svg::root(fixed::at(&self.mem, s..e)).ok()?;
        if svg::view(fixed::at(&self.mem, s..e), self.bytes(p.frag), &mut root).is_err() {
            self.error(
                l.at,
                msg!(b"this `mask-image` names an SVG fragment Prism does not draw"),
            );
            return None;
        }
        let mut ml = *l;
        let (w, h) = match root.natural() {
            Some((w, h)) => (w, h),
            None => {
                ml.size = [Sz {
                    kind: SZ_PCT,
                    v: 10_000,
                }; 2];
                (300.0, 150.0)
            }
        };
        // A ratio and no size of its own: `auto` is `contain`.
        let own = root.width.is_some() || root.height.is_some();
        if !own && ml.size == [Sz::AUTO; 2] && ml.fit == 0 && root.ratio().is_some() {
            ml.fit = BG_CONTAIN;
        }
        // The reference browser fits a `viewBox` that keeps its ratio in each tile: a
        // tile of another ratio in px is a picture of its own compiled at
        // that size; one sized otherwise would be stretched.
        let auto = |i: usize| ml.size[i] == Sz::AUTO && ml.fit == 0;
        let (rx, ry) = (ml.rx == BR_ROUND, ml.ry == BR_ROUND);
        let [sx, sy] = ml.size;
        let px2 = sx.kind == SZ_PX && sy.kind == SZ_PX && sx.v > 0 && sy.v > 0;
        let same = px2 && (sx.v as f64 * h - sy.v as f64 * w).abs() <= 0.002 * sx.v as f64 * h;
        let sized = ml.fit == 0 && !auto(0) && !auto(1) && !same;
        let fits = root.keeps_ratio() && sized && px2 && !rx && !ry;
        if root.keeps_ratio() && !fits && (sized || (rx && (ry || !auto(1))) || (ry && !auto(0))) {
            self.error(l.at, msg!(b"an SVG `mask-image` whose `viewBox` keeps its ratio, in a tile of another ratio not sized in px (a percentage, or `round`), is not drawn by Prism yet: the browser fits the `viewBox` in each tile"));
            return None;
        }
        let (k, w, h) = if fits {
            let tile = (sx.v, sy.v);
            let j = (0..self.npics).find(|&j| {
                let q = self.pics[j];
                q.css && q.tile == tile && q.path.s == p.path.s && q.frag.s == p.frag.s
            });
            let j = match j {
                Some(j) => j,
                None if self.npics < MAX_PICS => {
                    self.pics[self.npics] = Pic { tile, ..p };
                    self.npics += 1;
                    self.npics - 1
                }
                None => {
                    self.error(l.at, msg!(b"more pictures (SVGs) than a document holds"));
                    return None;
                }
            };
            self.pics[j].shown = true;
            let f = |v: i32| v as f64 / FX as f64;
            (j, f(tile.0), f(tile.1))
        } else {
            self.pics[k].shown = true;
            (k, w, h)
        };
        // A tile at the file's own size is its baked pixels; any other is
        // drawn as paths or refused (`pictures`).
        if !own || ml.fit != 0 || ml.size != [Sz::AUTO; 2] {
            self.pics[k].scaled = l.at + 1;
        }
        let px = |v: f64| (v + 0.5).clamp(1.0, 65_535.0) as i32;
        self.layer_geo(&ml, k as i32, (px(w), px(h)), row);
        row.st.grad_geo.a |= BG_PICTURE;
        Some(())
    }

    /// A `mask-image` naming the `<mask>` `#frag` (in the document's SVG
    /// at `mem[a..b]`, or in SVG file `file`, those its bytes) into
    /// `row`, as the reference browser draws it on a CSS box: a picture of its own
    /// (`Pic::wrap`) of a square 12,288 px to the side from 1,024 px above
    /// and left of the border box's corner (user space: the box's px; the
    /// mask's default region past it is as far as a path's coordinates
    /// reach, 2^20 fx; a `<mask>` drawing past it is refused, so a box that
    /// passes it loses nothing there) masked by the `<mask>`, which `svg.rs`
    /// draws as its content alone (`box_mask`): its luminance, or by
    /// `mask-type` its alpha, is the layer's. Its `mask-repeat`, `-position`, `-size`,
    /// `-origin` and `-clip` change nothing (the reference browser): what the box
    /// paints past its border box is masked by it too (`BG_CLIP` 3).
    fn mask_element(
        &mut self,
        file: &[u8],
        frag: &[u8],
        (a, b): (usize, usize),
        l: &bg::Layer,
        mode: &mut u8,
        row: &mut Row,
    ) -> Option<()> {
        let why: &[u8] = if *mode != 0 {
            msg!(b"a `mask-mode` other than `match-source` on a `mask-image` naming a `<mask>` is not drawn by Prism yet")
        } else if !svg::css_mask(&self.mem, a, b, frag) {
            msg!(b"a `mask-image` naming a `<mask>` is drawn by Prism where its content is in the box's px (`maskContentUnits=\"userSpaceOnUse\"`), its region holds the box (`objectBoundingBox`, 0 to 1 or past) or is in px, with no percentage, `currentColor` or animation")
        } else if file.iter().chain(frag).any(|&c| c == b'"' || c == b'<') {
            UNREAD
        } else {
            b""
        };
        if !why.is_empty() {
            self.error(l.at, why);
            return None;
        }
        // In an `<svg>` that is not drawn (`display: none`, or in an
        // element that is): no frame of it, so the box is masked away.
        // Up to `body` (`html` is left out of the image, its box none).
        let e = self.pics[..self.npics]
            .iter()
            .find(|p| file.is_empty() && p.src.s as usize == a && !p.css)
            .map_or(NO, |p| p.el);
        if self.unboxed(e) {
            self.layer_geo(l, 0xFF, (0, 0), row);
            return Some(());
        }
        if !self.draws(vd::OP_FILL_PATH) {
            self.consumer_lacks(
                l.at,
                vd::OP_FILL_PATH,
                msg!(b"a `mask-image` naming a `<mask>` is drawn as paths"),
            );
            return None;
        }
        let at = self.ml;
        let mut ok = self.push_mem(b"<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"12288\" height=\"12288\" viewBox=\"-1024 -1024 12288 12288\"><rect x=\"-1024\" y=\"-1024\" width=\"12288\" height=\"12288\" fill=\"#000\" mask=\"url(");
        for part in [file, b"#", frag, b")\"/></svg>"] {
            ok &= self.push_mem(part);
        }
        let src = Span {
            s: at as u32,
            n: (self.ml - at) as u32,
        };
        let known = (0..self.npics)
            .find(|&k| self.pics[k].wrap && self.bytes(self.pics[k].src) == self.bytes(src));
        let k = match known {
            _ if !ok => {
                self.ml = at;
                self.error(l.at, msg!(b"more pictures (SVGs) than a document holds"));
                return None;
            }
            Some(k) => {
                self.ml = at;
                k
            }
            None if self.npics < MAX_PICS => {
                // The file's name as the picture writes it, and its bytes.
                let path = self.pics[..self.npics]
                    .iter()
                    .find(|p| p.css && !file.is_empty() && self.bytes(p.path) == file)
                    .map_or(Span::default(), |p| p.path);
                self.pics[self.npics] = Pic {
                    src,
                    path,
                    ext: Span {
                        s: a as u32,
                        n: if file.is_empty() { 0 } else { (b - a) as u32 },
                    },
                    file: true,
                    css: true,
                    shown: true,
                    wrap: true,
                    ..Pic::default()
                };
                self.npics += 1;
                self.npics - 1
            }
            None => {
                self.ml = at;
                self.error(l.at, msg!(b"more pictures (SVGs) than a document holds"));
                return None;
            }
        };
        // Drawn as paths, or refused (`pictures`).
        self.pics[k].scaled = l.at + 1;
        let mut ml = bg::LAYER0;
        (ml.rx, ml.ry) = (BR_NONE, BR_NONE);
        (ml.origin, ml.clip) = (0, 3);
        ml.pos = [Sz::px(-1024 * FX); 2];
        self.layer_geo(&ml, k as i32, (12288, 12288), row);
        row.st.grad_geo.a |= BG_PICTURE;
        // The picture is its content: its luminance (an alpha `mask-type`
        // makes it its alpha, `pictures`).
        *mode = 2;
        Some(())
    }

    /// Declaration `d` of a `mask` property into `l` and `mode`; false
    /// where Prism does not read it.
    fn mask_decl(&mut self, d: Decl, l: &mut bg::Layer, mode: &mut u8) -> bool {
        let mut pb = [0u8; 24];
        let pn = (d.prop.n as usize).min(24);
        fixed::put(&mut pb, 0, fixed::at(self.bytes(d.prop), ..pn));
        let p = fixed::at(&pb, ..pn);
        let mut vb = [0u8; 256];
        let src = self.bytes(d.val);
        if src.len() > vb.len() {
            return false;
        }
        let vn = src.len();
        fixed::put(&mut vb, 0, src);
        let v = fixed::at(&vb, ..vn);
        // One layer: no comma outside parentheses.
        let mut depth = 0u32;
        for &c in v {
            match c {
                b'(' => depth += 1,
                b')' => depth = depth.saturating_sub(1),
                b',' if depth == 0 => return false,
                _ => {}
            }
        }
        let mut w = [&b""[..]; 16];
        let Some(n) = bg::tokens(v, &mut w) else {
            return false;
        };
        let w = fixed::at(&w, ..n);
        let base = (d.val.s, vb.as_ptr() as usize);
        let one = if let [t] = *w { Some(t) } else { None };
        match as_word(p) {
            "mask-image" => match one {
                Some(t) if t.eq_ignore_ascii_case(b"none") => {
                    l.img = Span::default();
                    l.at = d.pos;
                    true
                }
                Some(t) if call(t) => {
                    l.img = span(base, t);
                    l.at = d.pos;
                    true
                }
                _ => false,
            },
            "mask-mode" => one.and_then(mode_word).map(|m| *mode = m).is_some(),
            "mask-repeat" => {
                let r = match *w {
                    [a] => bg::repeat_word(a),
                    [a, b] => match (bg::repeat_word(a), bg::repeat_word(b)) {
                        (Some((x, x2)), Some((y, y2))) if x == x2 && y == y2 => Some((x, y)),
                        _ => None,
                    },
                    _ => None,
                };
                // `space` is not drawn yet.
                match r.filter(|&(x, y)| x >= 0 && y >= 0) {
                    Some((x, y)) => {
                        (l.rx, l.ry) = (x, y);
                        true
                    }
                    None => false,
                }
            }
            "mask-position" => bg::bg_position(w).map(|z| l.pos = z).is_some(),
            "mask-size" => bg::bg_size(w, l).is_some(),
            "mask-origin" => one.and_then(coord_box).map(|b| l.origin = b).is_some(),
            "mask-clip" => one.and_then(coord_box).map(|b| l.clip = b).is_some(),
            "mask-composite" => one.is_some_and(composite_word),
            "mask" => mask_shorthand(w, base, l, mode, d.pos),
            _ => false,
        }
    }
}

/// Whether SVG file `file` (empty: the document) is a path beside the
/// document, which Prism reads: not one from the root, nor a URL.
pub(super) fn beside(file: &[u8]) -> bool {
    file.first().is_none_or(|&c| c != b'/') && resource::split(file).scheme.is_none()
}

pub(super) const UNREAD: &[u8] = msg!(b"an SVG file a `url()` names from the root or by a URL (with a scheme) is not read by Prism yet");

/// Whether `p` is a property of the mask layer (CSS Masking 1 §7).
pub(super) fn mask_prop(p: &[u8]) -> bool {
    words(b"mask mask-image mask-mode mask-repeat mask-position mask-size mask-origin mask-clip mask-composite", p)
}

/// `mask-mode`: 0 `match-source` (alpha for an image), 1 `alpha`, 2
/// `luminance`.
fn mode_word(w: &[u8]) -> Option<u8> {
    if w.eq_ignore_ascii_case(b"match-source") {
        Some(0)
    } else if w.eq_ignore_ascii_case(b"alpha") {
        Some(1)
    } else if w.eq_ignore_ascii_case(b"luminance") {
        Some(2)
    } else {
        None
    }
}

/// A `mask-composite` operator: one layer composites with nothing, so any.
fn composite_word(w: &[u8]) -> bool {
    let is = |n: &[u8]| w.eq_ignore_ascii_case(n);
    is(b"add") || is(b"subtract") || is(b"intersect") || is(b"exclude")
}

/// Whether word `t` is a function (an image).
#[allow(
    clippy::manual_contains,
    reason = "slice::contains links memchr in a PIC module: a mask word's parenthesis"
)]
fn call(t: &[u8]) -> bool {
    t.iter().any(|&c| c == b'(')
}

/// `EL::any_fx`: the element has a `mask-image` (`mask_row`).
pub(super) const EF_MASKED: u8 = 128;

/// A `<coord-box>` on a CSS box (CSS Masking 1 §7.4): 0 the border box
/// (`stroke-box`, `view-box` too), 1 the padding box, 2 the content box
/// (`fill-box` too). `no-clip` is refused.
fn coord_box(w: &[u8]) -> Option<i32> {
    let is = |n: &[u8]| w.eq_ignore_ascii_case(n);
    if is(b"border-box") || is(b"stroke-box") || is(b"view-box") {
        Some(0)
    } else if is(b"padding-box") {
        Some(1)
    } else if is(b"content-box") || is(b"fill-box") {
        Some(2)
    } else {
        None
    }
}

/// The `mask` shorthand's words `w` into `l` and `mode`: every
/// longhand reset, then what it names.
fn mask_shorthand(
    w: &[&[u8]],
    base: (u32, usize),
    l: &mut bg::Layer,
    mode: &mut u8,
    pos: u32,
) -> bool {
    *l = bg::LAYER0;
    l.origin = 0;
    l.at = pos;
    *mode = 0;
    let mut boxes = 0;
    let mut i = 0;
    while i < w.len() {
        let t = w[i];
        if call(t) {
            l.img = span(base, t);
            i += 1;
        } else if t.eq_ignore_ascii_case(b"none") || composite_word(t) {
            i += 1;
        } else if let Some(m) = mode_word(t) {
            *mode = m;
            i += 1;
        } else if let Some((x, y)) = bg::repeat_word(t) {
            if x < 0 {
                return false;
            }
            (l.rx, l.ry) = (x, y);
            i += 1;
        } else if let Some(b) = coord_box(t) {
            if boxes == 0 {
                l.origin = b;
            }
            l.clip = b;
            boxes += 1;
            i += 1;
        } else if bg::pos_keyword(t).is_some() || stop_at(t).is_some() {
            let s = i;
            while i < w.len() && (bg::pos_keyword(w[i]).is_some() || stop_at(w[i]).is_some()) {
                i += 1;
            }
            let Some(z) = bg::bg_position(fixed::at(w, s..i)) else {
                return false;
            };
            l.pos = z;
            if w.get(i).is_some_and(|t| *t == b"/") {
                i += 1;
                let s = i;
                while i < w.len()
                    && i < s + 2
                    && (stop_at(w[i]).is_some()
                        || w[i].eq_ignore_ascii_case(b"auto")
                        || w[i].eq_ignore_ascii_case(b"contain")
                        || w[i].eq_ignore_ascii_case(b"cover"))
                {
                    i += 1;
                }
                if bg::bg_size(fixed::at(w, s..i), l).is_none() {
                    return false;
                }
            }
        } else {
            return false;
        }
    }
    true
}

/// Word `t` of a value read into a buffer at `base.1` as its span in the
/// declaration's value at `base.0`.
fn span(base: (u32, usize), t: &[u8]) -> Span {
    Span {
        s: base.0 + (t.as_ptr() as usize - base.1) as u32,
        n: t.len() as u32,
    }
}
