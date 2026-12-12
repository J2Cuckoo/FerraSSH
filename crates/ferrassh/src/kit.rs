//! Drawing kit.
//!
//! CSS-like primitives on top of egui's painter: pixel-snapped boxes, rounded corners, circles,
//! rings, polygons with exact area coverage (rasterized on the CPU the way the reference engine
//! did: four scanlines per pixel row with exact area in x), radial gradients and box shadows, plus
//! the shared text helpers.

use std::collections::HashMap;
use std::sync::Arc;

use eframe::egui::{self, Color32, ColorImage, Context, CornerRadius, Id, ImageData, LayerId, Mesh, Painter, Pos2, Rect, Shape, TextureHandle, TextureId, TextureOptions};
use parking_lot::Mutex;

use crate::text::{self, Deco, F, Wrap};
use crate::theme::Theme;

type MaskKey = (u8, u64, u64, u32, u32, [u8; 4]);

#[derive(Default)]
struct Masks {
    map: HashMap<MaskKey, TextureHandle>,
}

/// The shared `Mutex<C>` stored under `id`, created on first use.
fn lock_get<C: 'static + Send + Sync>(ctx: &Context, id: &'static str, make: C) -> Arc<Mutex<C>> {
    ctx.data_mut(|d| Arc::clone(d.get_temp_mut_or_insert_with(Id::new(id), move || Arc::new(Mutex::new(make)))))
}

/// One device pixel, in points.
#[inline]
pub fn px(ctx: &Context) -> f32 {
    1.0 / ctx.pixels_per_point()
}

/// Snaps a value to the device pixel grid.
#[inline]
pub fn snap_v(v: f32, s: f32) -> f32 {
    (v * s).round() / s
}

/// Snaps the edges of a box to device pixels (how the reference engine paints box edges).
pub fn snap(r: Rect, s: f32) -> Rect {
    Rect::from_min_max(pos2(snap_v(r.left(), s), snap_v(r.top(), s)), pos2(snap_v(r.right(), s), snap_v(r.bottom(), s)))
}

#[inline]
pub fn pos2(x: f32, y: f32) -> Pos2 {
    Pos2::new(x, y)
}

/// Rect from position and size.
#[inline]
pub fn rect(x: f32, y: f32, w: f32, h: f32) -> Rect {
    Rect::from_min_size(pos2(x, y), egui::vec2(w, h))
}

#[inline]
fn hash_f32(k: u64, v: f32) -> u64 {
    (k ^ (v.to_bits() as u64)).wrapping_mul(1099511628211)
}

/// Adds the coverage of the horizontal span `[l, r)` to one pixel row, with a sign.
#[inline]
fn add_span(row: &mut [f32], mut l: f32, mut r: f32, sign: f32) {
    if !(r > l) {
        return;
    }
    if l < 0.0 {
        l = 0.0;
    }
    let n = row.len() as f32;
    if r > n {
        r = n;
    }
    if r <= l {
        return;
    }
    let i0 = l.floor() as usize;
    let i1 = (r.ceil() as usize).min(row.len());
    for (i, c) in row.iter_mut().enumerate().take(i1).skip(i0) {
        let cov = r.min(i as f32 + 1.0) - l.max(i as f32);
        if cov > 0.0 {
            *c += sign * cov;
        }
    }
}

/// Rasterizes a shape into per-pixel coverage (0..=1) for a `w` x `h` device-pixel box.
/// `scan(y, row)` adds the signed horizontal spans of the shape at scanline `y`.
fn raster(w: usize, h: usize, mut scan: impl FnMut(f32, &mut [f32])) -> Vec<f32> {
    let mut out = vec![0.0f32; w * h];
    let mut row = vec![0.0f32; w];
    for j in 0..h {
        row.iter_mut().for_each(|c| *c = 0.0);
        for k in 0..4 {
            let y = j as f32 + (k as f32 + 0.5) / 4.0;
            scan(y, &mut row);
        }
        for (o, c) in out[j * w..j * w + w].iter_mut().zip(row.iter()) {
            *o = (c / 4.0).clamp(0.0, 1.0);
        }
    }
    out
}

fn coverage_image(cov: &[f32], size: [usize; 2], color: Color32) -> ColorImage {
    let pixels = cov
        .iter()
        .map(|&c| {
            crate::theme::scaled(color, c.clamp(0.0, 1.0))
        })
        .collect();
    ColorImage { size, pixels }
}

/// A texture with a shape's coverage as alpha, in one colour. `key` must identify shape, size and colour.
fn mask(ctx: &Context, kind: u8, key: u64, size: [usize; 2], color: Color32, build: impl FnOnce() -> Vec<f32>) -> TextureId {
    let store: Arc<Mutex<Masks>> = lock_get(ctx, "ferrassh.masks", Masks::default());
    let mut g = store.lock();
    let full = (kind, key, 0, size[0] as u32, size[1] as u32, [color.r(), color.g(), color.b(), color.a()]);
    if let Some(t) = g.map.get(&full) {
        return t.id();
    }
    let name = format!("ferrassh-mask-{}", g.map.len());
    let handle = ctx.load_texture(name, ImageData::Color(Arc::new(coverage_image(&build(), size, color))), TextureOptions::LINEAR);
    let id = handle.id();
    g.map.insert(full, handle);
    id
}

#[inline]
fn circle_left(r: f32, cx: f32, cy: f32, y: f32) -> Option<f32> {
    let dy = y - cy;
    let d = r * r - dy * dy;
    if d < 0.0 {
        None
    } else {
        Some(cx - d.sqrt())
    }
}

/// Coverage of a rounded-box corner occupying the square [0,k]² (arc centre `(r,r)`). `inset` > 0
/// leaves only the ring between the outline and the same outline shrunk by `inset`.
fn corner_cov(r: f32, inset: f32, k: usize) -> Vec<f32> {
    raster(k, k, |y, row| {
        let l = circle_left(r, r, r, y).unwrap_or(0.0);
        add_span(row, l, k as f32, 1.0);
        if inset > 0.0 && y >= inset {
            let ri = r - inset;
            if let Some(li) = circle_left(ri, r, r, y) {
                add_span(row, li, k as f32, -1.0);
            }
        }
    })
}

fn disk_cov(r_out: f32, r_in: f32, cx: f32, cy: f32, k: [usize; 2]) -> Vec<f32> {
    raster(k[0], k[1], |y, row| {
        if let Some(l) = circle_left(r_out, cx, cy, y) {
            add_span(row, l, 2.0 * cx - l, 1.0);
        }
        if r_in > 0.0 {
            if let Some(l) = circle_left(r_in, cx, cy, y) {
                add_span(row, l, 2.0 * cx - l, -1.0);
            }
        }
    })
}

/// Non-zero winding coverage of a polygon given by its edges `(x0,y0,x1,y1)` in device px.
pub fn poly_cov(w: usize, h: usize, edges: &[(f32, f32, f32, f32)]) -> Vec<f32> {
    let mut xs: Vec<(f32, f32)> = Vec::new();
    raster(w, h, |y, row| {
        xs.clear();
        for &(x0, y0, x1, y1) in edges {
            if y0 == y1 {
                continue;
            }
            let down = y0 < y1;
            let (ya, yb, xa, xb) = if down { (y0, y1, x0, x1) } else { (y1, y0, x1, x0) };
            if y >= ya && y < yb {
                let t = (y - ya) / (yb - ya);
                xs.push((xa + (xb - xa) * t, if down { 1.0 } else { -1.0 }));
            }
        }
        xs.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
        let mut wind = 0.0;
        let mut start = 0.0;
        for (x, dir) in xs.iter().copied() {
            let before = wind;
            wind += dir;
            if before == 0.0 && wind != 0.0 {
                start = x;
            } else if before != 0.0 && wind == 0.0 {
                add_span(row, start, x, 1.0);
            }
        }
    })
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Side4 {
    Top,
    Bottom,
    Left,
    Right,
}

/// A painter bound to a layer, a clip rect and the theme.
#[derive(Clone)]
pub struct Pen {
    pub ctx: Context,
    pub p: Painter,
    pub th: Theme,
}

const Z: CornerRadius = CornerRadius::ZERO;

/// Whether the point `(x, y)`, measured from the top-left corner of a `bw` x `bh` rectangle,
/// lies inside that rectangle with corners rounded to `rad`.
fn in_rounded(x: f32, y: f32, bw: f32, bh: f32, rad: f32) -> bool {
    let rad = rad.min(bw / 2.0).max(0.0).min(bh / 2.0);
    let dx = ((x - bw / 2.0).abs() - (bw / 2.0 - rad)).max(0.0);
    let dy = ((y - bh / 2.0).abs() - (bh / 2.0 - rad)).max(0.0);
    dx * dx + dy * dy <= rad * rad
}

impl Pen {
    pub fn new(ctx: &Context, layer: LayerId, clip: Rect, th: Theme) -> Self {
        Self { ctx: ctx.clone(), p: Painter::new(ctx.clone(), layer, clip), th }
    }

    /// The same pen restricted to `r` (overflow clipping).
    pub fn clip(&self, r: Rect) -> Pen {
        Pen { ctx: self.ctx.clone(), p: Painter::new(self.ctx.clone(), self.p.layer_id(), self.p.clip_rect().intersect(r)), th: self.th }
    }

    pub fn clip_rect(&self) -> Rect {
        self.p.clip_rect()
    }

    #[inline]
    pub fn s(&self) -> f32 {
        self.ctx.pixels_per_point()
    }

    /// One device pixel in points.
    #[inline]
    pub fn px(&self) -> f32 {
        1.0 / self.s()
    }

    pub fn add(&self, shape: Shape) {
        self.p.add(shape);
    }

    /// Filled, pixel-snapped rectangle.
    pub fn rect(&self, r: Rect, color: Color32) {
        let b = snap(r, self.s());
        if b.width() > 0.0 && b.height() > 0.0 {
            let px = self.px();
            if b.width() <= 2.0 * px || b.height() <= 2.0 * px {
                let mut m = Mesh::default();
                m.add_colored_rect(b, color);
                self.p.add(Shape::mesh(m));
            } else {
                self.p.rect_filled(b, Z, color);
            }
        }
    }

    /// A 1px line (CSS border) along an edge of `r`, inside the box.
    pub fn edge(&self, r: Rect, side: Side4, color: Color32) {
        let px = self.px();
        let b = snap(r, self.s());
        match side {
            Side4::Top => self.rect(Rect::from_min_size(b.min, egui::vec2(b.width(), px)), color),
            Side4::Bottom => self.rect(Rect::from_min_max(pos2(b.left(), b.bottom() - px), b.max), color),
            Side4::Left => self.rect(Rect::from_min_size(b.min, egui::vec2(px, b.height())), color),
            Side4::Right => self.rect(Rect::from_min_max(pos2(b.right() - px, b.top()), b.max), color),
        }
    }

    /// Box with square corners: fill, optional 1px border inside the edges.
    pub fn box_plain(&self, b: Rect, fill: Color32, border: Option<Color32>) {
        let px = self.px();
        if b.width() <= 0.0 || b.height() <= 0.0 {
            return;
        }
        match border {
            Some(bc) => {
                self.p.rect_filled(b, Z, bc);
                if b.width() > 2.0 * px && b.height() > 2.0 * px {
                    self.p.rect_filled(b.shrink(px), Z, fill);
                }
            }
            None => {
                self.p.rect_filled(b, Z, fill);
            }
        }
    }

    /// `border-radius` box: background clipped to the rounded border box, optional 1px border inside.
    pub fn rbox(&self, r: Rect, radius: f32, fill: Color32, border: Option<Color32>) {
        let s = self.s();
        let b = snap(r, s);
        if b.width() <= 0.0 || b.height() <= 0.0 {
            return;
        }
        let rad = radius.min(b.width() / 2.0).min(b.height() / 2.0);
        let px = 1.0 / s;
        if rad < px {
            self.box_plain(b, fill, border);
            return;
        }
        let r_dev = rad * s;
        let k = r_dev.ceil() as usize;
        let kk = k as f32 * px;
        let (cx0, cx1, cy0, cy1) = (b.left() + kk, b.right() - kk, b.top() + kk, b.bottom() - kk);
        let straight = |color: Color32, t: f32| {
            if cx1 > cx0 && cy1 > cy0 {
                self.p.rect_filled(Rect::from_min_max(pos2(cx0 + t, cy0 + t), pos2(cx1 - t, cy1 - t)), Z, color);
            }
            if cx1 > cx0 {
                self.p.rect_filled(Rect::from_min_max(pos2(cx0 + t, b.top() + t), pos2(cx1 - t, cy0)), Z, color);
                self.p.rect_filled(Rect::from_min_max(pos2(cx0 + t, cy1), pos2(cx1 - t, b.bottom() - t)), Z, color);
            }
            if cy1 > cy0 {
                self.p.rect_filled(Rect::from_min_max(pos2(b.left() + t, cy0), pos2(cx0, cy1)), Z, color);
                self.p.rect_filled(Rect::from_min_max(pos2(cx1, cy0), pos2(b.right() - t, cy1)), Z, color);
            }
        };
        straight(fill, 0.0);
        let corners = [
            Rect::from_min_size(b.min, egui::vec2(kk, kk)),
            Rect::from_min_max(pos2(b.right() - kk, b.top()), pos2(b.right(), b.top() + kk)),
            Rect::from_min_max(pos2(b.left(), b.bottom() - kk), pos2(b.left() + kk, b.bottom())),
            Rect::from_min_max(pos2(b.right() - kk, b.bottom() - kk), b.max),
        ];
        let mut mesh = Mesh::with_texture(mask(&self.ctx, 1, hash_f32(hash_f32(0x51ed, r_dev), 0.0), [k, k], fill, || corner_cov(r_dev, 0.0, k)));
        for (i, c) in corners.iter().enumerate() {
            mesh.add_rect_with_uv(*c, corner_uv(i), Color32::WHITE);
        }
        self.p.add(Shape::mesh(mesh));
        if let Some(bc) = border {
            if cx1 > cx0 {
                self.p.rect_filled(Rect::from_min_max(pos2(cx0, b.top()), pos2(cx1, b.top() + px)), Z, bc);
                self.p.rect_filled(Rect::from_min_max(pos2(cx0, b.bottom() - px), pos2(cx1, b.bottom())), Z, bc);
            }
            if cy1 > cy0 {
                self.p.rect_filled(Rect::from_min_max(pos2(b.left(), cy0), pos2(b.left() + px, cy1)), Z, bc);
                self.p.rect_filled(Rect::from_min_max(pos2(b.right() - px, cy0), pos2(b.right(), cy1)), Z, bc);
            }
            let mut mesh = Mesh::with_texture(mask(&self.ctx, 1, hash_f32(hash_f32(0x51ed, r_dev), s), [k, k], bc, || corner_cov(r_dev, s, k)));
            for (i, c) in corners.iter().enumerate() {
                mesh.add_rect_with_uv(*c, corner_uv(i), Color32::WHITE);
            }
            self.p.add(Shape::mesh(mesh));
        }
    }

    /// A ring of `width` px starting `spread` px outside the (rounded) box `r` — CSS `outline`
    /// (`spread` = outline-offset) and spread-only `box-shadow`.
    pub fn ring(&self, r: Rect, radius: f32, spread: f32, width: f32, color: Color32) {
        let s = self.s();
        let px = 1.0 / s;
        let outer = snap(r.expand(spread), s);
        if outer.width() <= 0.0 || outer.height() <= 0.0 || width <= 0.0 {
            return;
        }
        let rad = (radius + spread).min(outer.width() / 2.0).min(outer.height() / 2.0);
        let inner_w = width.min(outer.width() / 2.0).min(outer.height() / 2.0);
        let x0 = outer.left() + inner_w;
        let x1 = outer.right() - inner_w;
        let y0 = outer.top() + inner_w;
        let y1 = outer.bottom() - inner_w;
        if rad < px {
            if x1 > x0 {
                self.rect(Rect::from_min_max(outer.min, pos2(outer.right(), y0)), color);
                self.rect(Rect::from_min_max(pos2(outer.left(), y1), outer.max), color);
            }
            if y1 > y0 {
                self.rect(Rect::from_min_max(pos2(outer.left(), y0), pos2(x0, y1)), color);
                self.rect(Rect::from_min_max(pos2(x1, y0), pos2(outer.right(), y1)), color);
            }
            return;
        }
        let r_dev = rad * s;
        let k = r_dev.ceil() as usize;
        let kk = k as f32 * px;
        let (cx0, cx1, cy0, cy1) = (outer.left() + kk, outer.right() - kk, outer.top() + kk, outer.bottom() - kk);
        let corners = [
            Rect::from_min_size(outer.min, egui::vec2(kk, kk)),
            Rect::from_min_max(pos2(outer.right() - kk, outer.top()), pos2(outer.right(), outer.top() + kk)),
            Rect::from_min_max(pos2(outer.left(), outer.bottom() - kk), pos2(outer.left() + kk, outer.bottom())),
            Rect::from_min_max(pos2(outer.right() - kk, outer.bottom() - kk), outer.max),
        ];
        let mut mesh = Mesh::with_texture(mask(&self.ctx, 1, hash_f32(hash_f32(0x51ed, r_dev), inner_w * s), [k, k], color, || {
            corner_cov(r_dev, inner_w * s, k)
        }));
        for (i, c) in corners.iter().enumerate() {
            mesh.add_rect_with_uv(*c, corner_uv(i), Color32::WHITE);
        }
        self.p.add(Shape::mesh(mesh));
        if cx1 > cx0 {
            self.rect(Rect::from_min_max(pos2(cx0, outer.top()), pos2(cx1, y0)), color);
            self.rect(Rect::from_min_max(pos2(cx0, y1), pos2(cx1, outer.bottom())), color);
        }
        if cy1 > cy0 {
            self.rect(Rect::from_min_max(pos2(outer.left(), cy0), pos2(x0, cy1)), color);
            self.rect(Rect::from_min_max(pos2(x1, cy0), pos2(outer.right(), cy1)), color);
        }
    }

    /// Filled circle, or ring when `r_in` > 0.
    pub fn disk(&self, center: Pos2, r_out: f32, r_in: f32, color: Color32) {
        let s = self.s();
        let ro = r_out * s;
        let ri = r_in * s;
        let x0 = (center.x * s - ro).round();
        let y0 = (center.y * s - ro).round();
        let k = ro.ceil() as usize * 2 + 1;
        let cx = center.x * s - x0;
        let cy = center.y * s - y0;
        let tex = mask(&self.ctx, 2, hash_f32(hash_f32(hash_f32(hash_f32(0x2545, ro), ri), cx), cy), [k, k], color, || {
            disk_cov(ro, ri, cx, cy, [k, k])
        });
        let inv = 1.0 / s;
        let mut mesh = Mesh::with_texture(tex);
        mesh.add_rect_with_uv(Rect::from_min_size(pos2(x0 * inv, y0 * inv), egui::vec2(k as f32 * inv, k as f32 * inv)), uv01(), Color32::WHITE);
        self.p.add(Shape::mesh(mesh));
    }

    /// Filled polygon (non-zero winding); `edges` are absolute point coordinates.
    pub fn poly(&self, edges: &[(f32, f32, f32, f32)], color: Color32) {
        if edges.is_empty() {
            return;
        }
        let s = self.s();
        let mut minx = f32::MAX;
        let mut miny = f32::MAX;
        let mut maxx = f32::MIN;
        let mut maxy = f32::MIN;
        for &(x0, y0, x1, y1) in edges {
            for (x, y) in [(x0, y0), (x1, y1)] {
                minx = minx.min(x);
                miny = miny.min(y);
                maxx = maxx.max(x);
                maxy = maxy.max(y);
            }
        }
        if !(maxx > minx && maxy > miny) {
            return;
        }
        let x0 = (minx * s).floor();
        let y0 = (miny * s).floor();
        let w = ((maxx * s).ceil() - x0).max(1.0) as usize;
        let h = ((maxy * s).ceil() - y0).max(1.0) as usize;
        let mut dev: Vec<(f32, f32, f32, f32)> = edges.iter().map(|&(a, b, c, d)| (a * s - x0, b * s - y0, c * s - x0, d * s - y0)).collect();
        let mut key: u64 = 1469598103934665603;
        for v in dev.iter().flat_map(|e| [e.0, e.1, e.2, e.3]) {
            key = hash_f32(key, v);
        }
        let tex = mask(&self.ctx, 3, key, [w, h], color, || poly_cov(w, h, &dev));
        let inv = 1.0 / s;
        let mut mesh = Mesh::with_texture(tex);
        mesh.add_rect_with_uv(Rect::from_min_size(pos2(x0 * inv, y0 * inv), egui::vec2(w as f32 * inv, h as f32 * inv)), uv01(), Color32::WHITE);
        self.p.add(Shape::mesh(mesh));
    }

    /// A cached full-colour image covering the snapped `r` (gradients, shadows). `key` identifies
    /// everything the image depends on (size, colours, geometry, scale).
    pub fn image(&self, key: u64, r: Rect, build: impl FnOnce(&Rect, u32, u32) -> ColorImage) {
        let s = self.s();
        let b = snap(r, s);
        if !b.is_positive() {
            return;
        }
        let store: Arc<Mutex<HashMap<u64, TextureHandle>>> = lock_get(&self.ctx, "ferrassh.images", HashMap::new());
        let tex = {
            let mut g = store.lock();
            match g.get(&key) {
                Some(t) => t.id(),
                None => {
                    let img = build(&b, (b.width() * s).round() as u32, (b.height() * s).round() as u32);
                    let handle = self.ctx.load_texture(format!("ferrassh-img-{}", g.len()), ImageData::Color(Arc::new(img)), TextureOptions::LINEAR);
                    let id = handle.id();
                    g.insert(key, handle);
                    id
                }
            }
        };
        let mut mesh = Mesh::with_texture(tex);
        mesh.add_rect_with_uv(b, uv01(), Color32::WHITE);
        self.p.add(Shape::mesh(mesh));
    }

    // ------------------------------------------------------------ text

    /// One line of text, `white-space: normal`. `pos` is the top-left of the line box. Returns the width.
    pub fn text(&self, s: &str, f: F, color: Color32, pos: Pos2) -> f32 {
        text::paint_text(&self.ctx, &self.p, s, f, color, pos)
    }

    /// One line of text with every character kept (text inputs).
    pub fn text_raw(&self, s: &str, f: F, color: Color32, pos: Pos2) -> f32 {
        let laid = text::layout(&text::shape(s, f), f, Wrap::Raw, 0.0);
        text::paint_block(&self.ctx, &self.p, f, &laid, 0..laid.rows.len(), color, pos, None, Deco::default());
        laid.rows.first().map_or(0.0, |r| r.width)
    }

    /// One line, cut with "…" when wider than `max_w` (`text-overflow: ellipsis`). Returns the width.
    pub fn text_ellipsis(&self, s: &str, f: F, color: Color32, pos: Pos2, max_w: f32) -> f32 {
        let laid = text::layout(&text::shape(s, f), f, Wrap::Ellipsis(max_w), 0.0);
        text::paint_block(&self.ctx, &self.p, f, &laid, 0..laid.rows.len(), color, pos, None, Deco::default());
        laid.rows.first().map_or(0.0, |r| r.width)
    }

    /// Wrapped text; returns its height. `pos` is the top-left of the first line box.
    pub fn wrapped(&self, s: &str, f: F, color: Color32, pos: Pos2, wrap: Wrap, line_h: Option<f32>, deco: Deco) -> f32 {
        let laid = text::layout(&text::shape(s, f), f, wrap, 0.0);
        text::paint_block(&self.ctx, &self.p, f, &laid, 0..laid.rows.len(), color, pos, line_h, deco)
    }

    /// Height of wrapped text without painting it.
    pub fn wrapped_h(&self, s: &str, f: F, wrap: Wrap, line_h: Option<f32>) -> f32 {
        let laid = text::layout(&text::shape(s, f), f, wrap, 0.0);
        laid.height(line_h)
    }

    /// Flowing text where glyph ranges have their own colours (inline links). `runs` are
    /// `(first glyph, last glyph + 1, colour)`; other glyphs are not painted.
    pub fn text_runs(&self, s: &str, f: F, runs: &[(usize, usize, Color32)], pos: Pos2, wrap: Wrap, line_h: Option<f32>) -> f32 {
        let laid = text::layout(&text::shape(s, f), f, wrap, 0.0);
        text::paint_runs(&self.ctx, &self.p, f, &laid, runs, pos, line_h)
    }

    /// One line with an explicit line-box height (`line-height`) and letter spacing.
    pub fn line(&self, s: &str, f: F, color: Color32, pos: Pos2, line_h: Option<f32>, letter: f32) -> f32 {
        let laid = text::layout(&text::shape(s, f), f, Wrap::None, letter);
        text::paint_block(&self.ctx, &self.p, f, &laid, 0..laid.rows.len(), color, pos, line_h, Deco::default());
        laid.rows.first().map_or(0.0, |r| r.width)
    }

    /// CSS `outline: 1px dashed` around the rounded box `r` (drawn just outside the box).
    pub fn dash_ring(&self, r: Rect, radius: f32, color: Color32) {
        let s = self.s();
        let b = snap(r, s).expand(0.5);
        let rad = radius.min(b.width() / 2.0).min(b.height() / 2.0);
        let (w, h) = (b.width(), b.height());
        let (l, t, rt, bt) = (b.left(), b.top(), b.right(), b.bottom());
        // The path starts after the top-left corner and goes clockwise.
        let straight = w - 2.0 * rad;
        let side = h - 2.0 * rad;
        let arc = rad * std::f32::consts::FRAC_PI_2;
        let perimeter = 2.0 * (straight + side) + 4.0 * arc;
        if perimeter <= 0.0 {
            return;
        }
        // The browser spreads a whole number of 3-on / 3-off units over the path.
        let units = (perimeter / 6.0).round().max(1.0);
        let unit = perimeter / units;
        let point_at = |mut d: f32| -> Pos2 {
            let pieces = [(straight, 0), (arc, 1), (side, 2), (arc, 3), (straight, 4), (arc, 5), (side, 6), (arc, 7)];
            for (len, kind) in pieces {
                if d <= len {
                    let k = d / len.max(1e-6);
                    return match kind {
                        0 => pos2(l + rad + straight * k, t),
                        1 => pos2(rt - rad + rad * ((1.0 - k) * std::f32::consts::FRAC_PI_2).cos(), t + rad - rad * ((1.0 - k) * std::f32::consts::FRAC_PI_2).sin()),
                        2 => pos2(rt, t + rad + side * k),
                        3 => pos2(rt - rad + rad * ((1.0 - k) * std::f32::consts::FRAC_PI_2).sin(), bt - rad + rad * ((1.0 - k) * std::f32::consts::FRAC_PI_2).cos()),
                        4 => pos2(rt - rad - straight * k, bt),
                        5 => pos2(l + rad - rad * ((1.0 - k) * std::f32::consts::FRAC_PI_2).cos(), bt - rad + rad * ((1.0 - k) * std::f32::consts::FRAC_PI_2).sin()),
                        6 => pos2(l, bt - rad - side * k),
                        _ => pos2(l + rad - rad * ((1.0 - k) * std::f32::consts::FRAC_PI_2).sin(), t + rad - rad * ((1.0 - k) * std::f32::consts::FRAC_PI_2).cos()),
                    };
                }
                d -= len;
            }
            pos2(l + rad, t)
        };
        let mut start = 0.0f32;
        while start < perimeter {
            let end = (start + unit / 2.0).min(perimeter);
            let n = ((end - start).ceil() as usize).clamp(2, 64);
            let pts: Vec<Pos2> = (0..=n).map(|i| point_at(start + (end - start) * i as f32 / n as f32)).collect();
            self.p.add(Shape::line(pts, egui::Stroke::new(1.0_f32, color)));
            start += unit;
        }
    }

    pub fn hline(&self, x0: f32, x1: f32, y: f32, color: Color32) {
        let px = self.px();
        let yy = snap_v(y, self.s());
        self.rect(Rect::from_min_max(pos2(x0, yy), pos2(x1, yy + px)), color);
    }

    pub fn vline(&self, x: f32, y0: f32, y1: f32, color: Color32) {
        let px = self.px();
        let xx = snap_v(x, self.s());
        self.rect(Rect::from_min_max(pos2(xx, y0), pos2(xx + px, y1)), color);
    }

    /// Line with a stroke (SVG icons). Coverage is approximate along diagonals.
    pub fn stroke_line(&self, a: Pos2, b: Pos2, stroke: egui::Stroke) {
        self.p.line_segment([a, b], stroke);
    }

    /// CSS `box-shadow: 0 <dy>px <blur>px <spread>px <color>` under the rounded box `r`.
    pub fn shadow(&self, r: Rect, radius: f32, dy: f32, blur: f32, spread: f32, color: Color32) {
        let s = self.s();
        if color.a() == 0 || !r.is_positive() {
            return;
        }
        let sigma = if blur > 0.0 { (0.57711 * (blur * 0.5) + 0.5) * s } else { 0.0 };
        let pad = blur * 2.0 + spread.max(0.0) + dy.abs() + 2.0;
        let outer = Rect::from_min_size(r.min - egui::vec2(pad, pad), r.size() + 2.0 * egui::vec2(pad, pad));
        let (w, h) = (r.width(), r.height());
        let mut key: u64 = 0x1234_5678_9abc_def0;
        for v in [w, h, radius, dy, blur, spread, s, color.r() as f32, color.g() as f32, color.b() as f32, color.a() as f32] {
            key = hash_f32(key, v);
        }
        let b0 = r.min;
        let (box_w, box_h) = ((w + 2.0 * spread).max(0.0), (h + 2.0 * spread).max(0.0));
        let shadow_rad = (radius + spread).max(0.0);
        self.image(key, outer, move |b, iw, ih| {
            let wi = iw as usize;
            let hi = ih as usize;
            let mut cov = vec![0.0f32; wi * hi];
            for j in 0..hi {
                let y = b.top() + (j as f32 + 0.5) / s - b0.y - dy + spread;
                for i in 0..wi {
                    let x = b.left() + (i as f32 + 0.5) / s - b0.x + spread;
                    cov[j * wi + i] = if in_rounded(x, y, box_w, box_h, shadow_rad) { 1.0 } else { 0.0 };
                }
            }
            let blurred = if sigma > 0.0 {
                let n = (sigma * 2.5).ceil() as usize;
                let mut kern = Vec::with_capacity(n * 2 + 1);
                let mut sum = 0.0;
                for i in 0..=(2 * n) {
                    let d = i as f32 - n as f32;
                    let v = (-(d * d) / (2.0 * sigma * sigma)).exp();
                    kern.push(v);
                    sum += v;
                }
                for v in kern.iter_mut() {
                    *v /= sum;
                }
                let mut tmp = vec![0.0f32; wi * hi];
                for j in 0..hi {
                    for i in 0..wi {
                        let mut acc = 0.0;
                        for (k, kv) in kern.iter().enumerate() {
                            let x = (i as i32 - n as i32 + k as i32).clamp(0, wi as i32 - 1) as usize;
                            acc += kv * cov[j * wi + x];
                        }
                        tmp[j * wi + i] = acc;
                    }
                }
                for j in 0..hi {
                    for i in 0..wi {
                        let mut acc = 0.0;
                        for (k, kv) in kern.iter().enumerate() {
                            let y = (j as i32 - n as i32 + k as i32).clamp(0, hi as i32 - 1) as usize;
                            acc += kv * tmp[y * wi + i];
                        }
                        cov[j * wi + i] = acc;
                    }
                }
                cov
            } else {
                cov
            };
            // Clipped to the outside of the border box.
            let pixels = blurred
                .iter()
                .enumerate()
                .map(|(idx, c)| {
                    let (x, y) = (b.left() + ((idx % wi) as f32 + 0.5) / s - b0.x, b.top() + ((idx / wi) as f32 + 0.5) / s - b0.y);
                    if in_rounded(x, y, w, h, radius) {
                        return Color32::TRANSPARENT;
                    }
                    crate::theme::scaled(color, c.clamp(0.0, 1.0))
                })
                .collect();
            ColorImage { size: [wi, hi], pixels }
        });
    }

    /// CSS `radial-gradient(<rx>px <ry>px at <cx> <cy>, from, to)` over `r`: interpolated in
    /// sRGB and quantized with the browser's ordered dither (so the steps do not band).
    /// `stop` is where `to` is reached (1 for plain two-stop gradients); when `to` is
    /// transparent the fade is linear in alpha.
    pub fn radial(&self, r: Rect, cx: f32, cy: f32, rx: f32, ry: f32, from: Color32, to: Color32, stop: f32) {
        let s = self.s();
        let mut key: u64 = 0x9a1d_4a1c;
        for v in [
            r.width(),
            r.height(),
            cx,
            cy,
            rx,
            ry,
            stop,
            s,
            from.r() as f32,
            from.g() as f32,
            from.b() as f32,
            from.a() as f32,
            to.r() as f32,
            to.g() as f32,
            to.b() as f32,
            to.a() as f32,
        ] {
            key = hash_f32(key, v);
        }
        // `from` and `to` are already premultiplied sRGB `Color32`s.
        let (fr, fg, fb, fa) = (from.r() as f32, from.g() as f32, from.b() as f32, from.a() as f32);
        let (tr, tg, tb, ta) = (to.r() as f32, to.g() as f32, to.b() as f32, to.a() as f32);
        self.image(key, r, move |b, iw, ih| {
            let mut pixels = Vec::with_capacity((iw * ih) as usize);
            let (px0, py0) = ((b.left() * s).round() as i64, (b.top() * s).round() as i64);
            for j in 0..ih {
                let y = b.top() + (j as f32 + 0.5) / s - cy;
                for i in 0..iw {
                    let x = b.left() + (i as f32 + 0.5) / s - cx;
                    let t = ((x / rx) * (x / rx) + (y / ry) * (y / ry)).sqrt().min(stop) / stop;
                    // The browser dithers gradients: the level goes up past a per-pixel threshold.
                    let theta = match ((px0 + i as i64).rem_euclid(2), (py0 + j as i64).rem_euclid(2)) {
                        (0, 0) => 0.90625,
                        (1, 0) => 0.65625,
                        (0, 1) => 0.46875,
                        _ => 0.15625,
                    };
                    let q = |v: f32| {
                        let fl = v.floor();
                        (if v - fl >= theta { fl + 1.0 } else { fl }).clamp(0.0, 255.0) as u8
                    };
                    let pr = fr * (1.0 - t) + tr * t;
                    let pg = fg * (1.0 - t) + tg * t;
                    let pb = fb * (1.0 - t) + tb * t;
                    let pa = fa * (1.0 - t) + ta * t;
                    // Interpolated and dithered in premultiplied sRGB space, as the browser does.
                    pixels.push(Color32::from_rgba_premultiplied(q(pr), q(pg), q(pb), q(pa)));
                }
            }
            ColorImage { size: [iw as usize, ih as usize], pixels }
        });
    }
}

/// A child UI filling `r`: its widgets can only be hit inside `r`.
pub fn child(ui: &mut egui::Ui, r: Rect, salt: &'static str) -> egui::Ui {
    let mut c = ui.new_child(egui::UiBuilder::new().max_rect(r).id_salt(salt).layout(egui::Layout::top_down(egui::Align::Min)));
    let clip = ui.clip_rect().intersect(r);
    c.set_clip_rect(clip);
    c
}

fn uv01() -> Rect {
    Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0))
}

/// UV rect of corner `i` (0 top-left, 1 top-right, 2 bottom-left, 3 bottom-right) of a corner mask.
fn corner_uv(i: usize) -> Rect {
    let (u0, v0) = match i {
        1 => (1.0, 0.0),
        2 => (0.0, 1.0),
        3 => (1.0, 1.0),
        _ => (0.0, 0.0),
    };
    Rect::from_min_max(pos2(u0, v0), pos2(1.0 - u0, 1.0 - v0))
}

/// Colour interpolation the way CSS gradients do it: in premultiplied space.
pub fn mix_premul(a: Color32, b: Color32, t: f32) -> Color32 {
    let pm = |x: f32, y: f32| (x * (1.0 - t) + y * t + 0.5) as u8;
    let pa = a.a() as f32 * (1.0 - t) + b.a() as f32 * t;
    if pa <= 0.0 {
        return Color32::TRANSPARENT;
    }
    // Both colours are already premultiplied (in sRGB space).
    Color32::from_rgba_premultiplied(pm(a.r() as f32, b.r() as f32), pm(a.g() as f32, b.g() as f32), pm(a.b() as f32, b.b() as f32), (pa + 0.5) as u8)
}

/// Key for [`Pen::image`] from a label and floats.
pub fn image_key(label: u64, floats: &[f32]) -> u64 {
    floats.iter().fold(label, |k, v| hash_f32(k, *v))
}
