//! Form controls drawn like the web UI's: buttons, check boxes, switches, `<progress>` and
//! spinners, plus the small animated helpers they need.

use std::cell::RefCell;
use std::collections::HashMap;

use eframe::egui::{self, Color32, Id, Pos2, Rect, Response, Sense, Ui};

use crate::controls;
use crate::kit::{image_key, pos2, rect, Pen};
use crate::scroller::{dead, measuring};
use crate::text::{self, F};
use crate::theme::{self, alpha, rgb, white};

thread_local! {
    /// Running CSS transitions: `(start time, from, to)`.
    static EASES: RefCell<HashMap<Id, (f64, f32, f32)>> = RefCell::new(HashMap::new());
}

/// `GrayText`: text of disabled buttons (browser default).
pub const DISABLED_FG: Color32 = rgb(0x545b64);

// ---------------------------------------------------------------- timing

/// CSS `ease` (`cubic-bezier(.25,.1,.25,1)`) at progress `t`.
pub fn ease(t: f32) -> f32 {
    let (x1, y1, x2, y2) = (0.25f32, 0.1f32, 0.25f32, 1.0f32);
    let bez = |a: f32, b: f32, u: f32| 3.0 * a * (1.0 - u) * (1.0 - u) * u + 3.0 * b * (1.0 - u) * u * u + u * u * u;
    let t = t.clamp(0.0, 1.0);
    let mut u = t;
    for _ in 0..24 {
        let err = bez(x1, x2, u) - t;
        if err.abs() < 1e-5 {
            break;
        }
        let d = 3.0 * (1.0 - u) * (1.0 - u) * x1 + 6.0 * (1.0 - u) * u * (x2 - x1) + 3.0 * u * u * (1.0 - x2);
        if d.abs() < 1e-6 {
            break;
        }
        u -= err / d;
    }
    bez(y1, y2, u.clamp(0.0, 1.0))
}

/// Value of a CSS `transition: <dur>s ease` towards `on` (0 = off, 1 = on).
pub fn ease01(ui: &Ui, id: Id, on: bool, dur: f64) -> f32 {
    let now = ui.input(|i| i.time);
    let id = id.with("css-ease");
    let init = if on { 1.0 } else { 0.0 };
    EASES.with(|m| {
        let mut m = m.borrow_mut();
        let (t0, from, to) = *m.get(&id).unwrap_or(&(now, init, init));
        let target = if on { 1.0 } else { 0.0 };
        if to != target {
            let cur = from + (to - from) * ease(((now - t0) / dur) as f32);
            m.insert(id, (now, cur, target));
            ui.ctx().request_repaint();
            cur
        } else {
            let p = ((now - t0) / dur) as f32;
            if p < 1.0 {
                ui.ctx().request_repaint();
            }
            from + (to - from) * ease(p)
        }
    })
}

// ---------------------------------------------------------------- buttons

/// A `<button>`: regular, `.primary`, or `button.link`. The caller sizes the box.
pub struct Btn<'a> {
    pub text: &'a str,
    /// `None` → regular 16px.
    pub font: Option<F>,
    /// `None` → `--bg3`.
    pub fill: Option<Color32>,
    /// `None` → `1px solid var(--line)`; `Some(TRANSPARENT)` → no border.
    pub border: Option<Color32>,
    /// Border colour while hovered; `None` → `var(--acc)`.
    pub hover_border: Option<Color32>,
    pub radius: f32,
    /// `None` → `var(--fg)`; a disabled button uses [`DISABLED_FG`].
    pub color: Option<Color32>,
    pub disabled: bool,
    /// Whole-button opacity (`opacity: …`).
    pub opacity: f32,
    pub primary: bool,
    /// `button.link`: accent text, underlined while hovered.
    pub link: bool,
}

impl<'a> Btn<'a> {
    pub fn new(text: &'a str) -> Self {
        Self { text, font: None, fill: None, border: None, hover_border: None, radius: 6.0, color: None, disabled: false, opacity: 1.0, primary: false, link: false }
    }

    /// `button.primary`: accent background, no border, weight 650, text `#06201e`.
    pub fn primary(mut self) -> Self {
        self.font = Some(theme::bold(16.0));
        self.primary = true;
        self
    }

    /// `button.link`: no background or border, accent text.
    pub fn link(mut self) -> Self {
        self.fill = Some(Color32::TRANSPARENT);
        self.border = Some(Color32::TRANSPARENT);
        self.radius = 0.0;
        self.link = true;
        self
    }

    pub fn font(mut self, f: F) -> Self {
        self.font = Some(f);
        self
    }

    pub fn fill(mut self, c: Color32) -> Self {
        self.fill = Some(c);
        self
    }

    pub fn color(mut self, c: Color32) -> Self {
        self.color = Some(c);
        self
    }

    pub fn disabled(mut self, d: bool) -> Self {
        self.disabled = d;
        self
    }

    pub fn opacity(mut self, o: f32) -> Self {
        self.opacity = o;
        self
    }

    pub fn radius(mut self, r: f32) -> Self {
        self.radius = r;
        self
    }
}

/// Draws a button in `r` (border box) and returns its response.
pub fn button(ui: &Ui, pen: &Pen, id: Id, r: Rect, b: &Btn) -> Response {
    if measuring() {
        draw_button(pen, r, b, false);
        return dead(ui);
    }
    let resp = ui.interact(r, id, if b.disabled { Sense::hover() } else { Sense::click() });
    draw_button(pen, r, b, resp.hovered() && !b.disabled);
    if resp.hovered() && !b.disabled {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp
}

pub fn draw_button(pen: &Pen, r: Rect, b: &Btn, hovered: bool) {
    let th = &pen.th;
    let op = |c: Color32| if b.opacity < 1.0 { alpha(c, b.opacity) } else { c };
    let fill = if b.primary { th.acc } else { b.fill.unwrap_or(th.bg3) };
    let border = if b.primary || b.link || b.border == Some(Color32::TRANSPARENT) { None } else { Some(b.border.unwrap_or(th.line)) };
    let border = border.map(|c| if hovered && !b.disabled { b.hover_border.unwrap_or(th.acc) } else { c });
    pen.rbox(r, b.radius, op(fill), border.map(op));
    let font = b.font.unwrap_or(theme::sans(16.0));
    let mut color = b.color.unwrap_or(th.fg);
    if b.primary {
        color = theme::ON_ACC;
    }
    if b.link {
        color = th.acc;
    }
    // The text sits in the content box (inside the 1px border); the padding is symmetric.
    let inner = if border.is_some() { r.shrink(pen.px()) } else { r };
    let w = label_centered(pen, b.text, font, op(color), inner);
    if b.link && hovered && !b.disabled {
        let m = text::metrics(font);
        let y = inner.center().y - m.height() / 2.0 + m.asc + 1.0;
        pen.hline(inner.center().x - w / 2.0, inner.center().x + w / 2.0, y, op(color));
    }
}

/// Centres one line of text in `r`; returns the text width.
pub fn label_centered(pen: &Pen, s: &str, f: F, color: Color32, r: Rect) -> f32 {
    let w = text::text_width(s, f);
    let h = text::metrics(f).height();
    pen.text(s, f, color, pos2(r.center().x - w / 2.0, r.center().y - h / 2.0));
    w
}

// ---------------------------------------------------------------- check box

/// `<input type=checkbox>` with side 13 (or 14 with `accent-color: var(--acc)`). Returns the new
/// checked state.
pub fn checkbox(ui: &Ui, pen: &Pen, id: Id, r: Rect, checked: bool, accent: Option<Color32>) -> bool {
    let n = if r.width() < 13.5 { 13 } else { 14 };
    let key = image_key(0xc4ec_b000, &[n as f32, checked as u8 as f32, accent.map_or(-1.0, |c| c.r() as f32), accent.map_or(-1.0, |c| c.g() as f32), accent.map_or(-1.0, |c| c.b() as f32)]);
    pen.image(key, Rect::from_min_size(r.min, egui::vec2(n as f32, n as f32)), |_, _, _| checkbox_image(n, checked, accent));
    if measuring() {
        return checked;
    }
    let resp = ui.interact(r, id, Sense::click());
    if resp.clicked() {
        !checked
    } else {
        checked
    }
}

/// The captured unchecked box is opaque grey everywhere except its four corner pixels, which
/// are the border colour at 20% over the page (`#858585` over `--bg2` = 41,46,53).
fn checkbox_image(n: usize, checked: bool, accent: Option<Color32>) -> egui::ColorImage {
    let mut img = egui::ColorImage::new([n, n], Color32::TRANSPARENT);
    if checked {
        let (bx, mk) = if n <= 13 { (&controls::CHECK_ON_13_BOX[..], &controls::CHECK_ON_13_MARK[..]) } else { (&controls::CHECK_ON_14_BOX[..], &controls::CHECK_ON_14_MARK[..]) };
        let fill = accent.unwrap_or(rgb(0x99c8ff));
        let mark = rgb(0x3b3b3b);
        for i in 0..bx.len() {
            let (b, m) = (bx[i] as f32 / 255.0, mk[i] as f32 / 255.0);
            let un = |a: u8, f: u8| ((a as f32 * m + f as f32 * (b - m)) / b + 0.5) as u8;
            img.pixels[i] = theme::straight(un(mark.r(), fill.r()), un(mark.g(), fill.g()), un(mark.b(), fill.b()), (b * 255.0 + 0.5) as u8);
        }
    } else {
        let off: &[[u8; 3]] = if n <= 13 { &controls::CHECK_OFF_13 } else { &controls::CHECK_OFF_14 };
        for (i, p) in off.iter().enumerate() {
            let corner = p == &[41, 46, 53];
            img.pixels[i] = if corner { theme::straight(133, 133, 133, 51) } else { rgb(((p[0] as u32) << 16) | ((p[1] as u32) << 8) | p[2] as u32) };
        }
    }
    img
}

// ---------------------------------------------------------------- switch

/// `.switch`: 44x24 pill with an 18px white knob. Returns the new state.
pub fn switch(ui: &Ui, pen: &Pen, id: Id, r: Rect, on: bool) -> bool {
    let th = &pen.th;
    let resp = if measuring() { dead(ui) } else { ui.interact(r, id, Sense::click()) };
    let t = if measuring() { if on { 1.0 } else { 0.0 } } else { ease01(ui, id, on, 0.16) };
    let border = if on || resp.hovered() { th.acc } else { th.line };
    pen.rbox(r, 12.0, if on { th.acc } else { th.bg3 }, Some(border));
    // `top: 2px; left: 2px` inside the 1px border → center at `(r.left()+12+20*t, r.top()+12)`.
    pen.disk(pos2(r.left() + 3.0 + 20.0 * t + 9.0, r.top() + 12.0), 9.0, 0.0, white(1.0));
    if measuring() {
        return on;
    }
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    if resp.clicked() {
        !on
    } else {
        on
    }
}

// ---------------------------------------------------------------- <progress>

/// `<progress>`: 10px tall, from the captured row and cap colours. `r` is the border box.
/// When `max <= 0.0`, animates an indeterminate sliding segment.
pub fn progress(pen: &Pen, r: Rect, value: f64, max: f64) {
    if measuring() || r.width() < 8.0 {
        return;
    }
    let s = pen.s();
    let w = (r.width() * s).round() as usize;
    if max <= 0.0 {
        let t = (pen.ctx.input(|i| i.time) % 1.6) / 1.6;
        let seg = ((w as f64 * 0.28).round() as usize).max(16).min(w);
        let travel = w + seg;
        let end = ((travel as f64 * t).round() as usize).min(travel);
        let start = end.saturating_sub(seg);
        let end = end.min(w);
        let key = image_key(0x5052_4f48, &[w as f32, start as f32, end as f32]);
        pen.image(key, rect(r.left(), r.top(), w as f32 / s, 10.0), move |_, iw, _| progress_span_image(iw as usize, start, end));
        pen.ctx.request_repaint();
        return;
    }
    let frac = (value / max).clamp(0.0, 1.0);
    let fill_w = (w as f64 * frac).round() as usize;
    let key = image_key(0x5052_4f47, &[w as f32, fill_w as f32]);
    pen.image(key, rect(r.left(), r.top(), w as f32 / s, 10.0), move |_, iw, _| progress_span_image(iw as usize, 0, fill_w));
}

/// One column of the bar: the colour where the bar's own colour is not the page background
/// (`#121821` in the capture, left transparent here).
fn column(img: &mut egui::ColorImage, x: usize, col: [[u8; 3]; 6]) {
    for (k, c) in col.iter().enumerate() {
        if x < img.size[0] && *c != [18, 24, 33] {
            img[(x, 2 + k)] = rgb(((c[0] as u32) << 16) | ((c[1] as u32) << 8) | c[2] as u32);
        }
    }
}

fn progress_span_image(w: usize, fill_start: usize, fill_end: usize) -> egui::ColorImage {
    let mut img = egui::ColorImage::new([w, 10], Color32::TRANSPARENT);
    for x in 0..w {
        let col = if x < 3 { controls::PROGRESS_TRACK.left[x] } else if x + 3 >= w { controls::PROGRESS_TRACK.right[w - 1 - x] } else { controls::PROGRESS_TRACK.rows };
        column(&mut img, x, col);
    }
    let start = fill_start.min(w);
    let end = fill_end.min(w);
    for x in start..end {
        let col = if x < 3 {
            controls::PROGRESS_FILL.left[x]
        } else if x + 3 >= w {
            controls::PROGRESS_FILL.right[w - 1 - x]
        } else {
            controls::PROGRESS_FILL.rows
        };
        column(&mut img, x, col);
    }
    img
}

// ---------------------------------------------------------------- spinner

/// `.spinner`: a ring whose top quarter is bright, `size` px, turning once per 0.7 s.
pub fn spinner(pen: &Pen, center: Pos2, size: f32, wide: bool) {
    if measuring() {
        return;
    }
    let s = pen.s();
    let acc = pen.th.acc;
    let dim = alpha(acc, 0.28);
    let bw = if wide { 3.0 } else { 2.0 };
    let t = pen.ctx.input(|i| i.time);
    let deg = ((t / 0.7).fract() * 360.0).floor() as u64;
    let key = image_key(0x5e11_0000, &[size, bw, deg as f32, s, acc.r() as f32, acc.g() as f32, acc.b() as f32]);
    let half = size / 2.0;
    let r = rect(center.x - half, center.y - half, size, size);
    pen.image(key, r, move |_, iw, ih| spinner_image(iw as usize, ih as usize, size * s, bw * s, deg, acc, dim));
}

fn spinner_image(w: usize, h: usize, size_dev: f32, bw_dev: f32, deg: u64, acc: Color32, dim: Color32) -> egui::ColorImage {
    let mut img = egui::ColorImage::new([w, h], Color32::TRANSPARENT);
    let (cx, cy) = (w as f32 / 2.0, h as f32 / 2.0);
    let (ro, ri) = (size_dev / 2.0, size_dev / 2.0 - bw_dev);
    let rot = deg as f32 * std::f32::consts::TAU / 360.0;
    let n = 4;
    for j in 0..h {
        for i in 0..w {
            let (mut bright, mut ring) = (0.0f32, 0.0f32);
            for a in 0..n {
                for b in 0..n {
                    let dx = i as f32 + (a as f32 + 0.5) / n as f32 - cx;
                    let dy = j as f32 + (b as f32 + 0.5) / n as f32 - cy;
                    let d = (dx * dx + dy * dy).sqrt();
                    if d <= ro && d >= ri {
                        ring += 1.0;
                        // Angle from the turned "top", wrapped to [-180°, 180°].
                        let ang = (-dy).atan2(dx) + rot - std::f32::consts::FRAC_PI_2;
                        let ang = (ang + std::f32::consts::PI).rem_euclid(std::f32::consts::TAU) - std::f32::consts::PI;
                        if ang.abs() <= std::f32::consts::FRAC_PI_4 {
                            bright += 1.0;
                        }
                    }
                }
            }
            img[(i, j)] = mix_over(dim, ring / (n * n) as f32, acc, bright / (n * n) as f32);
        }
    }
    img
}

/// `over` at `a_over` above `under` at `a_under` (straight alpha).
pub fn mix_over(under: Color32, a_under: f32, over: Color32, a_over: f32) -> Color32 {
    let ao = a_over.clamp(0.0, 1.0);
    let au = a_under.clamp(0.0, 1.0) * (1.0 - ao);
    let a = ao + au;
    if a <= 0.0 {
        return Color32::TRANSPARENT;
    }
    let ch = |o: u8, u: u8| ((o as f32 * ao + u as f32 * au) / a + 0.5) as u8;
    theme::straight(ch(over.r(), under.r()), ch(over.g(), under.g()), ch(over.b(), under.b()), (a * 255.0 + 0.5) as u8)
}
