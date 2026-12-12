//! Shared pieces of the full-page overlays (`.about-page` / `.settings-page`): the scrollable
//! page with its radial background and centred column, the hero header, the `section` cards,
//! and the form controls those pages use (`<select>`, `type=number`, check rows, `textarea`,
//! the model combo box).

use eframe::egui::{Color32, Event, Id, Key, PointerButton, Rect, Sense, Ui};

use crate::app::App;
use crate::col::Col;
use crate::kit::{image_key, pos2, rect, Pen};
use crate::scroller::{self, SCROLLBAR_W};
use crate::text::{self, Deco, Wrap};
use crate::theme;

// ---------------------------------------------------------------- scroll box

const TRACK: Color32 = theme::rgb(0x2c2c2c);
const THUMB: Color32 = theme::rgb(0x9f9f9f);
/// Top four rows of the thumb: alpha per pixel across its 9px width (the bottom mirrors them).
const THUMB_END: [[f32; 9]; 4] = [
    [0.0, 0.0, 0.53, 0.90, 1.0, 0.90, 0.53, 0.0, 0.0],
    [0.0, 0.77, 1.0, 1.0, 1.0, 1.0, 1.0, 0.77, 0.0],
    [0.53, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 0.53],
    [0.90, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 0.90],
];

/// Scroll state of one `overflow: auto` box of these pages.
#[derive(Clone, Copy, Default, Debug)]
pub struct ScrollState {
    /// Scroll offset in points.
    pub offset: f32,
    /// Distance from the top of the thumb to where it was grabbed.
    grab: Option<f32>,
}

/// An `overflow: auto` box with the browser's classic dark scrollbar: `begin` fixes the visible
/// width and the offset, `end` (after the content) handles the wheel, the arrows and thumb
/// dragging and paints the scrollbar. Measured in the reference: the arrows sit 6px below the
/// top (and 8px above the bottom), the thumb is a 9px bar with four rounded rows at each end.
pub struct ScrollBox<'a> {
    st: &'a mut ScrollState,
    id: Id,
    box_rect: Rect,
    content_h: f32,
    visible_w: f32,
    shown: bool,
}

impl<'a> ScrollBox<'a> {
    /// `content_h` is the content height measured `box_rect.width() - 15` wide: if it still fits
    /// the box there is no scrollbar and the content gets the full width.
    pub fn begin(st: &'a mut ScrollState, id: Id, box_rect: Rect, content_h: f32) -> Self {
        let shown = content_h - box_rect.height() > 0.01;
        let visible_w = if shown { (box_rect.width() - SCROLLBAR_W).max(0.0) } else { box_rect.width() };
        let max = if shown { (content_h - box_rect.height()).max(0.0) } else { 0.0 };
        if !st.offset.is_finite() || st.offset < 0.0 {
            st.offset = 0.0;
        }
        if st.offset > max {
            st.offset = max;
        }
        if !shown {
            st.grab = None;
        }
        Self { st, id, box_rect, content_h, visible_w, shown }
    }

    /// Width the content may use.
    pub fn visible_w(&self) -> f32 {
        self.visible_w
    }

    pub fn offset(&self) -> f32 {
        self.st.offset
    }

    /// `(track top, track length, thumb length, thumb top)`.
    fn geometry(&self) -> (f32, f32, f32, f32) {
        let track_top = self.box_rect.top() + 17.0;
        let track_len = self.box_rect.height() - 34.0;
        let ratio = self.box_rect.height() / self.content_h.max(1.0);
        let thumb_len = ((track_len - 2.0) * ratio).round().max(17.0).min(track_len);
        let over = self.content_h - self.box_rect.height();
        let travel = (track_len - thumb_len).max(0.0);
        let thumb_top = track_top + 1.0 + (travel * (self.st.offset / over.max(0.001))).round();
        (track_top, track_len, thumb_len, thumb_top)
    }

    pub fn end(self, ui: &Ui, pen: &Pen) {
        if !self.shown || crate::scroller::measuring() {
            return;
        }
        let b = self.box_rect;
        let h = b.height();
        if h < 36.0 {
            return;
        }
        let left = b.right() - SCROLLBAR_W;
        let (_, track_len, thumb_len, thumb_top) = self.geometry();
        paint_scrollbar(pen, b, self.content_h, self.st.offset);
        // Interaction.
        let up_btn = rect(left, b.top() + 1.0, SCROLLBAR_W, 16.0);
        let dn_btn = rect(left, b.bottom() - 17.0, SCROLLBAR_W, 16.0);
        let thumb = rect(left + 2.0, thumb_top, 13.0, thumb_len);
        let mut delta = 0.0;
        if ui.interact(up_btn, self.id.with("sb-up"), Sense::click()).clicked() {
            delta -= crate::scroller::LINE_STEP;
        }
        if ui.interact(dn_btn, self.id.with("sb-dn"), Sense::click()).clicked() {
            delta += crate::scroller::LINE_STEP;
        }
        let tr = ui.interact(thumb, self.id.with("sb-thumb"), Sense::click_and_drag());
        if tr.drag_started() {
            let y = ui.input(|i| i.pointer.interact_pos().map_or(thumb.min.y, |p| p.y));
            self.st.grab = Some(y - thumb.min.y);
        }
        let over = (self.content_h - h).max(0.0);
        if let Some(g) = self.st.grab {
            if tr.dragged() {
                if let Some(p) = ui.input(|i| i.pointer.interact_pos()) {
                    let travel = (track_len - thumb_len).max(1.0);
                    self.st.offset = ((p.y - g - self.box_rect.top() - 17.0 - 1.0) / travel * over).max(0.0);
                }
            }
            if !ui.input(|i| i.pointer.primary_down()) {
                self.st.grab = None;
            }
        }
        if delta == 0.0 && self.st.grab.is_none() && ui.rect_contains_pointer(b) {
            ui.input(|i| {
                for ev in &i.events {
                    if let eframe::egui::Event::MouseWheel { unit, delta: d, .. } = ev {
                        delta += match unit {
                            eframe::egui::MouseWheelUnit::Line => d.y * crate::scroller::WHEEL_LINE,
                            eframe::egui::MouseWheelUnit::Point => d.y,
                            eframe::egui::MouseWheelUnit::Page => d.y * h,
                        };
                    }
                }
            });
            // Match Chromium's wheel chaining: if this box can still move in the wheel's
            // direction, consume the whole wheel event; only chain to an enclosing ScrollBox when
            // already at the scroll limit.
            let can_move = (delta < 0.0 && self.st.offset < over - 0.5) || (delta > 0.0 && self.st.offset > 0.5);
            delta = if can_move { crate::scroller::take_wheel(delta) } else { 0.0 };
        }
        self.st.offset = (self.st.offset - delta).clamp(0.0, over);
    }
}

/// Paints the classic dark scrollbar along the right edge of `b`, a box whose content is
/// `content_h` tall and scrolled by `offset`.
pub fn paint_scrollbar(pen: &Pen, b: Rect, content_h: f32, offset: f32) {
    if b.height() < 36.0 {
        return;
    }
    let track_top = b.top() + 17.0;
    let track_len = b.height() - 34.0;
    let ratio = b.height() / content_h.max(1.0);
    let thumb_len = ((track_len - 2.0) * ratio).round().max(17.0).min(track_len);
    let over = (content_h - b.height()).max(0.0);
    let thumb_top = track_top + 1.0 + ((track_len - thumb_len).max(0.0) * (offset / over.max(0.001))).round();
    let left = b.right() - SCROLLBAR_W;
    pen.rect(rect(left, b.top(), SCROLLBAR_W, b.height()), TRACK);
    // Arrow glyphs: five rows of widths 1, 3, 5, 7, 9 around x = left + 8.
    let arrow = image_key(0x5c40_11_b000, &[]);
    pen.image(arrow, rect(left + 2.0, b.top() + 6.0, 11.0, 5.0), |_, _, _| arrow_image(false));
    pen.image(arrow, rect(left + 2.0, b.bottom() - 12.0, 11.0, 5.0), |_, _, _| arrow_image(true));
    // The thumb: a 9px bar with rounded ends.
    let key = image_key(0x7b00_b000, &[thumb_len]);
    pen.image(key, rect(left + 3.0, thumb_top, 9.0, thumb_len), |_, _, _| thumb_image(thumb_len as usize));
}

/// The arrow glyph, 11px wide; `down` mirrors it.
fn arrow_image(down: bool) -> eframe::egui::ColorImage {
    let mut img = eframe::egui::ColorImage::new([11, 5], Color32::TRANSPARENT);
    for k in 0..5u32 {
        let w = 2 * k + 1;
        let row = if down { 4 - k } else { k };
        for i in (6 - k)..=(6 + k) {
            img[(i as usize, row as usize)] = THUMB;
        }
        let _ = w;
    }
    img
}

fn thumb_image(len: usize) -> eframe::egui::ColorImage {
    let mut img = eframe::egui::ColorImage::new([9, len], Color32::TRANSPARENT);
    for j in 0..len {
        let prof: [f32; 9] = match (j < 4, j >= len.saturating_sub(4)) {
            (true, _) => THUMB_END[j],
            (_, true) => THUMB_END[len - 1 - j],
            _ => [1.0; 9],
        };
        for (i, a) in prof.iter().enumerate() {
            if *a > 0.0 {
                img[(i, j)] = theme::alpha(THUMB, *a);
            }
        }
    }
    img
}

// ---------------------------------------------------------------- page frame

/// Line height of a 14px `dd` (`line-height: 1.55`, the way the browser rounds it).
pub const DD_LH: f32 = 21.6875;
/// Height of a 35px text field (`<input>`, `<select>`): `8 + 17 + 8 + 2`.
pub const FIELD_H: f32 = 35.0;
/// `.about-inner` / `.settings-inner`: `max-width`.
pub const INNER_W: f32 = 720.0;
/// Padding of the inner column.
pub const INNER_PAD: (f32, f32, f32) = (36.0, 32.0, 64.0);
/// `gap` of the inner column.
pub const INNER_GAP: f32 = 28.0;

/// Draws a `.about-page` / `.settings-page` in `r` (the app body): the radial background, then
/// the centred `.about-inner` column (`max-width: 720px`, padding 36px 32px 64px, flex column,
/// gap 28) as an `overflow: auto` box. `fill` lays the column out through a `Col` (once to
/// measure, once to draw) and returns what the user did in the drawing pass.
pub fn page<R: Default>(ui: &mut Ui, pen: &Pen, r: Rect, salt: &'static str, mut fill: impl FnMut(&mut Col) -> R) -> R {
    let id = Id::new(salt);
    // The page covers the app body: presses on it stop here.
    ui.interact(r, id, Sense::click());
    radial_bg(pen, r, r.left() + r.width() * 0.12, r.top(), 1000.0, 480.0, pen.th.gate_glow, pen.th.bg);
    let key = id.with("scroll");
    let mut st: ScrollState = ui.ctx().data_mut(|d| d.get_temp(key).unwrap_or_default());
    // An open <select> popup takes every key and pointer event before the page sees them.
    ESCAPED.with(|e| e.set(None));
    KEY_PRESSED.with(|k| k.set(ui.input(|i| i.events.iter().any(|e| matches!(e, Event::Key { pressed: true, .. })))));
    let mut popup: Option<Popup> = ui.ctx().data_mut(|d| d.get_temp(popup_key()).flatten());
    if let Some(p) = popup.as_mut() {
        SEEN.with(|s| s.set(false));
        if !popup_input(ui, p) {
            popup = None;
        }
    }
    let content_h = {
        let vis = (r.width() - SCROLLBAR_W).max(0.0);
        let inner_w = INNER_W.min(vis);
        let x = r.left() + ((vis - inner_w) / 2.0).max(0.0);
        let mut c = Col::new(ui, pen, id, x + INNER_PAD.1, 0.0, (inner_w - 2.0 * INNER_PAD.1).max(0.0), INNER_GAP, false);
        fill(&mut c);
        c.height() + INNER_PAD.0 + INNER_PAD.2
    };
    let sc = ScrollBox::begin(&mut st, key, r, content_h);
    let vis = sc.visible_w();
    let inner_w = INNER_W.min(vis);
    let x = r.left() + ((vis - inner_w) / 2.0).max(0.0);
    let offset = sc.offset();
    let (mut cui, cpen, y0) = scroller::scrolled(ui, pen, r, offset, salt);
    let out = {
        let mut c = Col::new(&mut cui, &cpen, id, x + INNER_PAD.1, y0 + INNER_PAD.0, (inner_w - 2.0 * INNER_PAD.1).max(0.0), INNER_GAP, true);
        fill(&mut c)
    };
    drop(cui);
    sc.end(ui, pen);
    // An open `.combo-menu` floats over the fields below it (clipped to the page).
    if let Some(req) = COMBO_REQ.with(|c| c.borrow_mut().take()) {
        draw_combo_menu(ui, pen, r, req);
    }
    // A popup opened in this pass, or the one still open, is painted over everything.
    let mut fresh = false;
    if let Some(req) = OPEN_REQ.with(|o| o.borrow_mut().take()) {
        if popup.is_none() {
            popup = Some(Popup::new(ui, req));
            fresh = true;
        }
    }
    if popup.is_some() {
        if !fresh && !SEEN.with(|s| s.replace(false)) {
            // Its <select> is no longer on screen.
            popup = None;
        } else if let Some(p) = popup.as_ref() {
            draw_popup(ui, pen, p);
        }
    }
    // A choice nobody claimed this pass is gone with it.
    CLOSED.with(|k| k.set(None));
    ui.ctx().data_mut(|d| d.insert_temp(popup_key(), popup));
    ui.ctx().data_mut(|d| d.insert_temp(key, st));
    out
}

/// The `.about-hero` header: the logo tile, the title block (26px title, 16px line, optional
/// 13px mono line) and the "返回" button. Returns the button's rect.
pub fn hero(c: &mut Col, title: &str, sub: &str, ver: Option<&str>) -> Rect {
    let pen = c.pen;
    let th = pen.th;
    let (h26, h16, h13) = (theme::line_h(26.0), theme::line_h(16.0), theme::line_h(13.0));
    let mut text_h = h26 + 4.0 + h16;
    if ver.is_some() {
        text_h += 4.0 + h13;
    }
    let h = text_h.max(56.0).max(35.0);
    let r = c.block(h);
    if c.draw {
        let logo = rect(r.left(), r.top() + (h - 56.0) / 2.0, 56.0, 56.0);
        pen.rbox(logo, 14.0, th.acc, None);
        crate::widgets::label_centered(pen, "Fs", theme::black(18.0), theme::ON_ACC, logo);
        let tx = r.left() + 56.0 + 16.0;
        let _ = pen.line(title, theme::bold(26.0), th.fg, pos2(tx, r.top()), None, 0.02 * 26.0);
        pen.text(sub, theme::sans(16.0), th.fg, pos2(tx, r.top() + h26 + 4.0));
        if let Some(v) = ver {
            pen.text(v, theme::mono(13.0), th.acc, pos2(tx, r.top() + h26 + 4.0 + h16 + 4.0));
        }
    }
    let w = button_w("返回");
    rect(r.right() - w, r.top() + (h - 35.0) / 2.0, w, 35.0)
}

/// Width of a standard `<button>` with `label` (padding 6px 12px around a 16px line).
pub fn button_w(label: &str) -> f32 {
    24.0 + text::text_width(label, theme::sans(16.0))
}

// ---------------------------------------------------------------- exact pixels

/// A rectangle with exact coverage: every device pixel it touches is painted with the part it
/// is covered by (a cached one-texel-per-pixel image, so nothing is snapped or feathered: egui
/// drops 1x1 rects and rounds the ends of rects that are one device pixel thin).
pub fn quad(pen: &Pen, r: Rect, color: Color32) {
    if color.a() == 0 || r.width() <= 0.0 || r.height() <= 0.0 {
        return;
    }
    let s = pen.s();
    let (x0, y0, x1, y1) = (r.left() * s, r.top() * s, r.right() * s, r.bottom() * s);
    let (ix0, iy0) = (x0.floor(), y0.floor());
    let (ix1, iy1) = (x1.ceil().max(ix0 + 1.0), y1.ceil().max(iy0 + 1.0));
    let (w, h) = ((ix1 - ix0) as u32, (iy1 - iy0) as u32);
    let rgba = color.to_array();
    let key = image_key(0x4d1a_c0de, &[ix0, iy0, w as f32, h as f32, x0, x1, y0, y1, rgba[0] as f32, rgba[1] as f32, rgba[2] as f32, rgba[3] as f32]);
    pen.image(key, Rect::from_min_max(pos2(ix0 / s, iy0 / s), pos2(ix1 / s, iy1 / s)), |_, _, _| {
        let mut img = eframe::egui::ColorImage::new([w as usize, h as usize], Color32::TRANSPARENT);
        for py in 0..h as usize {
            let cy = y1.min(iy0 + py as f32 + 1.0) - y0.max(iy0 + py as f32);
            for px in 0..w as usize {
                let cx = x1.min(ix0 + px as f32 + 1.0) - x0.max(ix0 + px as f32);
                let a = cx.clamp(0.0, 1.0) * cy.clamp(0.0, 1.0);
                if a > 0.0 {
                    img[(px, py)] = theme::straight(color.r(), color.g(), color.b(), (a * 255.0 + 0.5) as u8);
                }
            }
        }
        img
    });
}

/// A 1px horizontal line from `x0` to `x1` at row `y`: fractional ends get partial coverage.
pub fn hline_exact(pen: &Pen, x0: f32, x1: f32, y: f32, color: Color32) {
    if !(x1 > x0) {
        return;
    }
    let s = pen.s();
    let y = (y * s).round() / s;
    quad(pen, Rect::from_min_max(pos2(x0, y), pos2(x1, y + 1.0)), color);
}

/// The font faces of the text engine's sans stack, loaded the same way (for glyph outlines).
fn sans_fonts() -> &'static Vec<ab_glyph::FontArc> {
    use ab_glyph::FontArc;
    use std::sync::OnceLock;
    static FONTS: OnceLock<Vec<FontArc>> = OnceLock::new();
    FONTS.get_or_init(|| {
        let dir = std::env::var_os("WINDIR").map(std::path::PathBuf::from).unwrap_or_else(|| std::path::PathBuf::from(r"C:\Windows")).join("Fonts");
        [("segoeui.ttf", 0), ("msyh.ttc", 0), ("seguisym.ttf", 0)]
            .iter()
            .filter_map(|(file, index)| std::fs::read(dir.join(file)).ok().and_then(|bytes| ab_glyph::FontVec::try_from_vec_and_index(bytes, *index).ok().map(FontArc::new)))
            .collect()
    })
}

/// `text-decoration: underline` with `text-decoration-skip-ink: auto`, measured in the
/// reference: a 1px rule one pixel below the baseline, interrupted where a glyph's outline
/// crosses that row; a gap runs from the left pixel of that outline part to the pixel after
/// its right edge.
pub fn underline(pen: &Pen, s: &str, f: text::F, pos: eframe::egui::Pos2, line_h: f32, color: Color32) {
    let m = text::metrics(f);
    let baseline = pos.y + (line_h - m.height()) / 2.0 + m.asc;
    let top = ((baseline + 1.0) * pen.s()).round() / pen.s();
    let end = pos.x + text::text_width(s, f);
    // Where glyphs cross the rule's row, in text coordinates.
    let mut holes: Vec<(f32, f32)> = Vec::new();
    use ab_glyph::Font as _;
    let fonts = sans_fonts();
    let mut x = 0.0f32;
    for g in text::shape(s, f) {
        if let text::Kind::Font { face, gid } = g.kind {
            if let Some(font) = fonts.get(face as usize) {
                let k = font.height_unscaled() / font.units_per_em().unwrap_or(1.0);
                let glyph = ab_glyph::GlyphId(gid).with_scale_and_position(ab_glyph::PxScale { x: f.px * k, y: f.px * k }, ab_glyph::Point { x: 0.0, y: 0.0 });
                if let Some(og) = font.outline_glyph(glyph) {
                    let bb = og.px_bounds();
                    let y0 = baseline + bb.min.y;
                    let (mut lo, mut hi) = (i32::MAX, i32::MIN);
                    og.draw(|gx, gy, c| {
                        // Pixel rows that overlap the rule's row.
                        let py = y0 + gy as f32;
                        if c > 0.0 && py + 1.0 > top && py < top + 1.0 {
                            lo = lo.min(gx as i32);
                            hi = hi.max(gx as i32);
                        }
                    });
                    if lo <= hi {
                        let l = pos.x + x + bb.min.x + lo as f32;
                        let r = pos.x + x + bb.min.x + hi as f32 + 1.0;
                        // The gap starts at the ink's left pixel and ends one pixel after its right edge.
                        holes.push((l.floor(), r.floor() + 1.0));
                    }
                }
            }
        }
        x += g.adv;
    }
    holes.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
    let mut start = pos.x;
    for (l, r) in holes {
        if l > start {
            hline_exact(pen, start, l.min(end), top, color);
        }
        start = start.max(r);
    }
    if start < end {
        hline_exact(pen, start, end, top, color);
    }
}

/// The page `h2`: 12px, weight 650, letter-spaced, upper case, muted, `margin: 0 0 14px`.
pub fn page_h2(c: &mut Col, s: &str) {
    // DirectWrite resolves weight 650 to the next heavier face: Segoe UI Bold.
    let f = theme::bold(12.0);
    let upper: String = s.chars().map(|ch| if ch.is_ascii_lowercase() { ch.to_ascii_uppercase() } else { ch }).collect();
    let r = c.block(theme::line_h(12.0));
    if c.draw {
        let laid = text::layout(&text::shape(&upper, f), f, Wrap::None, 0.14 * 12.0);
        text::paint_block(&c.pen.ctx, &c.pen.p, f, &laid, 0..laid.rows.len(), c.pen.th.muted, r.min, None, Deco::default());
    }
    c.space(14.0);
}

/// Runs `fill` as a block-flow column (`gap: 0`, margins are explicit) and returns what it
/// returns together with the column's height.
fn run<R>(ui: &mut Ui, pen: &Pen, id: Id, x: f32, y: f32, w: f32, draw: bool, mut fill: impl FnMut(&mut Col) -> R) -> (R, f32) {
    let mut s = Col::new(ui, pen, id, x, y, w, 0.0, draw);
    let out = fill(&mut s);
    (out, s.height())
}

/// `.about-inner section` / `.settings-inner section`: a `--bg2` card (1px `--line` border,
/// radius 12, padding 18px 20px) whose content is laid out top-down by `fill` through a `Col`
/// with no gap. The content box is 42px narrower than the column.
pub fn section<R>(c: &mut Col, salt: &'static str, mut fill: impl FnMut(&mut Col) -> R) -> R {
    let id = Id::new(salt);
    let (pen, draw) = (c.pen, c.draw);
    let x = c.x + 21.0;
    let w = c.w - 42.0;
    let (_, h) = run(c.ui_mut(), pen, id, x, 0.0, w, false, &mut fill);
    let r = c.block(h + 38.0);
    if draw {
        pen.rbox(r, 12.0, pen.th.bg2, Some(pen.th.line));
    }
    run(c.ui_mut(), pen, id, x, r.top() + 19.0, w, draw, &mut fill).0
}

/// `.error`: a danger-coloured line in a box (`padding: 8px 10px`, radius 6).
pub fn error_box(c: &mut Col, msg: &str) {
    let f = theme::sans(16.0);
    let h = c.pen.wrapped_h(msg, f, Wrap::Width(c.w - 20.0), Some(theme::line_h(16.0))).ceil();
    let r = c.block(h + 16.0);
    if c.draw {
        c.pen.rbox(r, 6.0, theme::ERROR_BG, None);
        c.pen.wrapped(msg, f, c.pen.th.danger, pos2(r.left() + 10.0, r.top() + 8.0), Wrap::Width(r.width() - 20.0), Some(theme::line_h(16.0)), Deco::default());
    }
}

/// `.hint` paragraph (`margin: 0 0 12px`, 13px, line-height 1.5, muted).
pub fn hint(c: &mut Col, s: &str) {
    let f = theme::sans(13.0);
    let h = c.pen.wrapped_h(s, f, Wrap::Width(c.w), Some(19.5)).ceil();
    let r = c.block(h);
    if c.draw {
        c.pen.wrapped(s, f, c.pen.th.muted, r.min, Wrap::Width(c.w), Some(19.5), Deco::default());
    }
}

// ================================================================================ text fields

/// `PageLoading` over the app body: spinner and "加载中…" on a 78% veil; clicks stop on it.
pub fn page_loading(app: &mut App, ui: &mut Ui, pen: &Pen, body: Rect) {
    ui.interact(body, Id::new("page.loading"), Sense::click());
    crate::gate::page_loading(app, ui, pen, body);
}

/// How a text field is shown.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum FieldKind {
    Text,
    Password,
    /// `<input type=number>`: only the characters of a number, stepped by the arrow keys and by
    /// a stepper that shows while the field is hovered or focused.
    Number,
}

/// What the user did to a field this frame.
#[derive(Clone, Copy, Default)]
pub struct FieldOut {
    pub changed: bool,
    /// Enter was pressed in the field (a form submits then).
    pub enter: bool,
    pub focused: bool,
}

/// Height of a `<select>`; `<input>` is [`FIELD_H`] tall.
pub const SELECT_H: f32 = 37.0;

/// `outline: auto` of a focused control in the dark colour scheme: a 2px `#101010` band that
/// covers the control's own 1px border and the pixel ring outside it.
pub const FOCUS_RING: Color32 = theme::rgb(0x101010);

/// The outline of a focused control, painted before the control itself (which then draws its
/// inside one pixel smaller).
pub fn focus_ring(pen: &Pen, r: Rect, radius: f32) {
    pen.rbox(r.expand(1.0), radius + 1.0, FOCUS_RING, None);
}

/// Whether a focused control shows the focus ring: the browser shows it (`:focus-visible`)
/// only while the keyboard is in use, i.e. when a key gave it the focus or was pressed since.
/// Called once per pass for each focusable control.
fn focus_ring_state(ui: &Ui, id: Id, focused: bool) -> bool {
    type Map = std::collections::HashMap<Id, (bool, bool)>;
    let ctx = ui.ctx();
    let fkey = Id::new("form.focus");
    let mut map: Map = ctx.data_mut(|d| d.get_temp(fkey).unwrap_or_default());
    let was = map.get(&id).copied().unwrap_or((false, false));
    let ring = if focused { (was.0 && was.1) || KEY_PRESSED.with(|k| k.get()) } else { false };
    map.insert(id, (focused, ring));
    ctx.data_mut(|d| d.insert_temp(fkey, map));
    ring
}

/// A `label` laid out on `r` (a cell of a grid): its 13px caption, 6px, then a field `field_h`
/// tall. Returns the field rect.
pub fn label_at(c: &mut Col, r: Rect, caption: &str, field_h: f32) -> Rect {
    if c.draw {
        c.pen.text(caption, theme::sans(13.0), c.pen.th.muted, r.min);
    }
    rect(r.left(), r.top() + theme::line_h(13.0) + 6.0, r.width(), field_h)
}

/// An `<input>` on `r` editing `buf`: 13px text in the label colour, an optional placeholder.
pub fn field(c: &mut Col, app: &mut App, r: Rect, id: Id, buf: &mut String, kind: FieldKind, placeholder: &str) -> FieldOut {
    field_ex(c, app, r, id, buf, kind, placeholder, theme::sans(13.0), c.pen.th.muted, 11.0)
}

/// Same as `field` with an explicit font, text colour and right inset (e.g. `.combo input` leaves
/// 32px for the caret, and `.row > input` inherits 16px `--fg`).
pub fn field_ex(c: &mut Col, app: &mut App, r: Rect, id: Id, buf: &mut String, kind: FieldKind, placeholder: &str, font: text::F, color: Color32, pad_right: f32) -> FieldOut {
    if !c.draw {
        return FieldOut::default();
    }
    let pen = c.pen;
    let th = pen.th;
    let ui = c.ui_mut();
    app.take_focus(ui, id);
    let focused = ui.memory(|m| m.has_focus(id));
    if focus_ring_state(ui, id, focused) {
        focus_ring(pen, r, 6.0);
        pen.rbox(r.shrink(1.0), 5.0, th.bg, None);
    } else {
        pen.rbox(r, 6.0, th.bg, Some(th.line));
    }
    let number = kind == FieldKind::Number;
    let spin_shown = number && (focused || ui.rect_contains_pointer(r));
    let mut step = 0;
    if spin_shown {
        step += stepper(ui, pen, id, r);
    }
    let content = rect(r.left() + 11.0, r.top() + 9.0, (r.width() - 11.0 - pad_right - if spin_shown { 16.0 } else { 0.0 }).max(0.0), theme::line_h(font.px));
    let mut o = crate::edit::EditOpts::new(font, color).placeholder(placeholder);
    if kind == FieldKind::Password {
        o = o.password(true);
    }
    let before = buf.clone();
    let mut pre = app.take_preedit(id);
    let out = crate::edit::edit(ui, pen, id, content, buf, &o, &mut pre, false);
    app.put_preedit(id, pre);
    let mut changed = out.changed;
    if number {
        if changed {
            // A number field takes nothing but the characters of a floating-point number, and
            // only while the result still looks like one.
            let filtered: String = buf.chars().filter(|ch| ch.is_ascii_digit() || matches!(ch, '.' | 'e' | 'E' | '+' | '-')).collect();
            if number_shaped(&filtered) {
                *buf = filtered;
            } else {
                *buf = before;
                caret_to_end(ui, id);
                changed = false;
            }
        }
        if focused {
            let (up, down) = ui.input(|i| (i.key_pressed(Key::ArrowUp), i.key_pressed(Key::ArrowDown)));
            step += i32::from(up) - i32::from(down);
        }
        if step != 0 {
            step_text(buf, step);
            caret_to_end(ui, id);
            changed = true;
        }
    }
    if out.enter {
        // The form that was submitted keeps the focus in the field.
        ui.memory_mut(|m| m.request_focus(id));
    }
    FieldOut { changed, enter: out.enter, focused }
}

/// Puts the caret of the text editor `id` at the end of its text.
fn caret_to_end(ui: &Ui, id: Id) {
    let ctx = ui.ctx();
    let mut state = eframe::egui::widgets::text_edit::TextEditState::load(ctx, id).unwrap_or_default();
    let n = usize::MAX;
    state.cursor.set_char_range(Some(eframe::egui::text::CCursorRange::one(eframe::egui::text::CCursor::new(n))));
    state.store(ctx, id);
}

/// Whether `s` is (a prefix of) a floating-point number: sign, digits, fraction, exponent.
fn number_shaped(s: &str) -> bool {
    let b = s.as_bytes();
    let mut i = 0;
    if i < b.len() && (b[i] == b'+' || b[i] == b'-') {
        i += 1;
    }
    while i < b.len() && b[i].is_ascii_digit() {
        i += 1;
    }
    if i < b.len() && b[i] == b'.' {
        i += 1;
    }
    while i < b.len() && b[i].is_ascii_digit() {
        i += 1;
    }
    if i < b.len() && (b[i] == b'e' || b[i] == b'E') {
        i += 1;
        if i < b.len() && (b[i] == b'+' || b[i] == b'-') {
            i += 1;
        }
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
    }
    i == b.len()
}

/// `stepUp(n)` / `stepDown(n)` of a number field: an empty or unreadable value counts as 0.
fn step_text(buf: &mut String, n: i32) {
    let v = buf.trim().parse::<f64>().map_or(0.0, |v| if v.is_finite() { v } else { 0.0 }) + n as f64;
    *buf = if v == v.trunc() && v.abs() < 1e15 { format!("{v:.0}") } else { format!("{v}") };
}

const SPIN_BG: Color32 = theme::rgb(0x2c2c2c);
const SPIN_ARROW: u8 = 0x9f;
const SPIN_ARROW_HOVER: u8 = 0xd1;
/// Coverage of the up arrow, five rows top-down: `(column, SkAlpha)`.
const SPIN_UP: [&[(u8, u32)]; 5] = [
    &[(7, 128), (8, 128)],
    &[(6, 65), (7, 255), (8, 255), (9, 65)],
    &[(6, 255), (7, 255), (8, 255), (9, 255)],
    &[(5, 193), (6, 255), (7, 255), (8, 255), (9, 255), (10, 193)],
    &[(4, 128), (5, 255), (6, 255), (7, 255), (8, 255), (9, 255), (10, 255), (11, 255), (12, 255), (13, 128)],
];

/// The stepper of a number field: a 16x16 box at the right end of the content box with an up
/// and a down arrow. Returns how far to step the value this frame.
fn stepper(ui: &mut Ui, pen: &Pen, id: Id, r: Rect) -> i32 {
    let box_r = rect(r.right() - 27.0, r.top() + 9.0, 16.0, 16.0);
    let up_r = rect(box_r.left(), box_r.top(), 16.0, 8.0);
    let dn_r = rect(box_r.left(), box_r.top() + 8.0, 16.0, 8.0);
    let up = ui.interact(up_r, id.with("spin-up"), Sense::click());
    let dn = ui.interact(dn_r, id.with("spin-dn"), Sense::click());
    let (uh, dh) = (up.hovered(), dn.hovered());
    let key = image_key(0x5b1b_5b1b, &[uh as u8 as f32, dh as u8 as f32]);
    pen.image(key, box_r, |_, _, _| spin_image(uh, dh));
    let held = if up.is_pointer_button_down_on() { 1 } else if dn.is_pointer_button_down_on() { -1 } else { 0 };
    if held != 0 {
        // The stepper is part of the field: pressing it focuses the field.
        ui.memory_mut(|m| m.request_focus(id));
    }
    // It steps once when pressed, then repeats every 100ms after half a second.
    let now = ui.input(|i| i.time);
    type Hold = std::collections::HashMap<Id, (i32, f64, f64)>;
    let hkey = Id::new("form.spin.hold");
    let mut holds: Hold = ui.ctx().data_mut(|d| d.get_temp(hkey).unwrap_or_default());
    let mut step = 0;
    match holds.remove(&id) {
        Some((dir, since, last)) if dir == held && held != 0 => {
            let mut t = last;
            while now - since >= 0.5 && t + 0.1 <= now {
                t += 0.1;
                step += dir;
            }
            holds.insert(id, (dir, since, t));
        }
        _ => {
            if held != 0 {
                step = held;
                holds.insert(id, (held, now, now));
            }
        }
    }
    if held != 0 {
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(16));
    }
    ui.ctx().data_mut(|d| d.insert_temp(hkey, holds));
    step
}

fn spin_image(up_hover: bool, down_hover: bool) -> eframe::egui::ColorImage {
    let mut img = eframe::egui::ColorImage::new([16, 16], SPIN_BG);
    // `arrow · a + bg · (256 − a)`, the way the reference blends it.
    let mix = |arrow: u8, a: u32| {
        let v = (a * arrow as u32 + (256 - a) * 44) >> 8;
        theme::rgb((v << 16) | (v << 8) | v)
    };
    for (k, row) in SPIN_UP.iter().enumerate() {
        for &(col, a) in row.iter() {
            img[(col as usize, k + 1)] = mix(if up_hover { SPIN_ARROW_HOVER } else { SPIN_ARROW }, a);
            img[(col as usize, 14 - k)] = mix(if down_hover { SPIN_ARROW_HOVER } else { SPIN_ARROW }, a);
        }
    }
    img
}

// ================================================================================ <select>

/// Temp data holding the open popup (`Option<Popup>`).
fn popup_key() -> Id {
    Id::new("form.popup")
}
/// The full-screen widget that stops everything else while a popup is open.
fn popup_modal() -> Id {
    Id::new("form.popup.modal")
}
/// Height of a popup row.
const POPUP_ROW_H: f32 = 25.0;
const POPUP_BORDER: Color32 = theme::rgb(0xd8d8d8);
const POPUP_HILITE: Color32 = theme::rgb(0xc3c3c3);
const POPUP_HILITE_FG: Color32 = theme::rgb(0x101010);

thread_local! {
    /// The `<select>` asked to open its popup this pass: `(id, rect, options, selected)`.
    static OPEN_REQ: std::cell::RefCell<Option<(Id, Rect, Vec<String>, usize)>> = std::cell::RefCell::new(None);
    /// The popup that closed this pass with a choice: `(select, index)`.
    static CLOSED: std::cell::Cell<Option<(Id, usize)>> = const { std::cell::Cell::new(None) };
    /// The `<select>` that owns the open popup was drawn this pass.
    static SEEN: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// The popup of this `<select>` was closed with Escape this pass (the select keeps the focus).
    static ESCAPED: std::cell::Cell<Option<Id>> = const { std::cell::Cell::new(None) };
    /// A key went down this pass.
    static KEY_PRESSED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// The open popup of a `<select>`: the browser's own list under the field.
#[derive(Clone)]
pub struct Popup {
    field: Id,
    rect: Rect,
    options: Vec<String>,
    highlight: usize,
    scroll: f32,
    /// When it opened, and when something was last typed into it.
    opened: f64,
    typed: String,
    typed_at: f64,
    /// Last known pointer position.
    pos: Option<eframe::egui::Pos2>,
    /// The primary button is held and the press was inside the popup (or opened it).
    pressing: bool,
}

impl Popup {
    fn new(ui: &Ui, req: (Id, Rect, Vec<String>, usize)) -> Self {
        let now = ui.input(|i| i.time);
        Self {
            field: req.0,
            rect: req.1,
            highlight: req.3.min(req.2.len().saturating_sub(1)),
            options: req.2,
            scroll: 0.0,
            opened: now,
            typed: String::new(),
            typed_at: now - 10.0,
            pos: ui.input(|i| i.pointer.interact_pos()),
            pressing: true,
        }
    }

    fn pick(&self) {
        CLOSED.with(|k| k.set(Some((self.field, self.highlight))));
    }

    /// The popup box and whether its rows need scrolling: under the field when they fit there
    /// (or fit better than above it), otherwise over it.
    fn layout(&self, ui: &Ui) -> (Rect, bool) {
        let f = self.rect;
        let want = self.options.len().max(1) as f32 * POPUP_ROW_H + 2.0;
        let screen = ui.ctx().screen_rect();
        let (above, below) = screen_room(ui);
        let below_top = f.bottom() + 4.0;
        let below_room = (screen.bottom() - below_top + below).max(POPUP_ROW_H + 2.0);
        let above_room = (f.top() - 4.0 - screen.top() + above).max(POPUP_ROW_H + 2.0);
        if want <= below_room || below_room >= above_room {
            let h = want.min(below_room);
            (rect(f.left(), below_top, f.width(), h), h + 0.5 < want)
        } else {
            let h = want.min(above_room);
            (rect(f.left(), f.top() - 4.0 - h, f.width(), h), h + 0.5 < want)
        }
    }

    /// How far the rows can scroll in a box `scrollable` tall inside.
    fn max_scroll(&self, inner_h: f32) -> f32 {
        (self.options.len() as f32 * POPUP_ROW_H + 2.0 - inner_h - 2.0).max(0.0)
    }
}

/// Room above and below the window on its monitor (the taskbar strip is left out).
fn screen_room(ui: &Ui) -> (f32, f32) {
    let (monitor, outer, scale) = ui.ctx().input(|i| (i.viewport().monitor_size, i.viewport().outer_rect, i.viewport().native_pixels_per_point));
    match (monitor, outer, scale) {
        (Some(m), Some(o), Some(s)) if s > 0.0 => ((o.min.y / s).max(0.0), (m.y - o.max.y / s - 40.0).max(0.0)),
        _ => (0.0, 0.0),
    }
}

/// One frame of input for the open popup `p`. Returns `false` when it closed.
fn popup_input(ui: &Ui, p: &mut Popup) -> bool {
    let ctx = ui.ctx();
    let now = ctx.input(|i| i.time);
    let events: Vec<Event> = ctx.input(|i| i.events.clone());
    // While the popup is open nothing else gets keys, typed text or the wheel.
    ctx.input_mut(|i| i.events.retain(|e| !matches!(e, Event::Key { .. } | Event::Text(_) | Event::MouseWheel { .. })));
    let (r, scrollable) = p.layout(ui);
    let inner = r.shrink(1.0);
    let n = p.options.len();
    let list_w = inner.width() - if scrollable { SCROLLBAR_W } else { 0.0 };
    let row_at = |pos: eframe::egui::Pos2, scroll: f32| popup_row(inner, list_w, scroll, n, pos);
    let max_scroll = p.max_scroll(inner.height());
    let mut open = true;
    for ev in &events {
        match *ev {
            Event::PointerMoved(pos) => p.pos = Some(pos),
            Event::PointerButton { pressed: true, pos, button: PointerButton::Primary, .. } => {
                p.pos = Some(pos);
                p.pressing = inner.contains(pos);
                // A press outside only closes the popup; the page never sees it.
                if !r.contains(pos) {
                    open = false;
                }
            }
            Event::PointerButton { pressed: false, pos, button: PointerButton::Primary, .. } => {
                p.pos = Some(pos);
                if p.pressing {
                    p.pressing = false;
                    if let Some(row) = row_at(pos, p.scroll) {
                        p.highlight = row;
                        p.pick();
                        return false;
                    }
                }
            }
            Event::MouseWheel { unit, delta, .. } => {
                let dy = match unit {
                    eframe::egui::MouseWheelUnit::Line => delta.y * crate::scroller::WHEEL_LINE,
                    eframe::egui::MouseWheelUnit::Point => delta.y,
                    eframe::egui::MouseWheelUnit::Page => delta.y * inner.height(),
                };
                p.scroll = (p.scroll - dy).clamp(0.0, max_scroll);
            }
            Event::Key { key, pressed: true, .. } => match key {
                Key::Escape => {
                    // The select itself stays focused.
                    ESCAPED.with(|e| e.set(Some(p.field)));
                    open = false;
                }
                Key::Tab => open = false,
                Key::Enter | Key::Space => {
                    p.pick();
                    return false;
                }
                Key::ArrowDown => p.highlight = (p.highlight + 1).min(n - 1),
                Key::ArrowUp => p.highlight = p.highlight.saturating_sub(1),
                Key::PageDown => p.highlight = (p.highlight + (inner.height() / POPUP_ROW_H).max(1.0) as usize - 1).min(n - 1),
                Key::PageUp => p.highlight = (p.highlight + 1).saturating_sub((inner.height() / POPUP_ROW_H).max(1.0) as usize),
                Key::Home => p.highlight = 0,
                Key::End => p.highlight = n - 1,
                _ => {}
            },
            Event::Text(ref t) => {
                if now - p.typed_at > 1.0 {
                    p.typed.clear();
                }
                p.typed.push_str(t);
                p.typed_at = now;
                let typed = p.typed.to_lowercase();
                p.highlight = (1..=n).map(|k| (p.highlight + k) % n).find(|&i| p.options[i].to_lowercase().starts_with(&typed)).unwrap_or(p.highlight);
            }
            _ => {}
        }
    }
    if !open {
        return false;
    }
    if let Some(pos) = p.pos {
        // The row under the pointer is the highlighted one.
        if let Some(row) = row_at(pos, p.scroll) {
            p.highlight = row;
        }
    }
    if scrollable {
        let (top, bottom) = (p.highlight as f32 * POPUP_ROW_H, (p.highlight + 1) as f32 * POPUP_ROW_H);
        if top < p.scroll {
            p.scroll = top;
        } else if bottom > p.scroll + inner.height() {
            p.scroll = bottom - inner.height();
        }
    }
    p.scroll = p.scroll.clamp(0.0, max_scroll);
    true
}

/// The popup row under `pos`, if any.
fn popup_row(inner: Rect, list_w: f32, scroll: f32, n: usize, pos: eframe::egui::Pos2) -> Option<usize> {
    if !inner.contains(pos) || pos.x >= inner.left() + list_w {
        return None;
    }
    let i = ((pos.y - inner.top() + scroll) / POPUP_ROW_H).floor();
    if i >= 0.0 && (i as usize) < n {
        Some(i as usize)
    } else {
        None
    }
}

/// Paints the popup over the page.
fn draw_popup(ui: &mut Ui, pen: &Pen, p: &Popup) {
    let (r, scrollable) = p.layout(ui);
    // Registered after everything the frame drew so far, so from the next pass on it is the
    // widget under the pointer wherever that is: the page waits.
    ui.interact(ui.ctx().screen_rect(), popup_modal(), Sense::click_and_drag());
    pen.rect(r, POPUP_BORDER);
    let inner = r.shrink(1.0);
    pen.rect(inner, pen.th.bg);
    let rows_w = inner.width() - if scrollable { SCROLLBAR_W } else { 0.0 };
    let f = theme::sans(13.0);
    let clip = pen.clip(inner);
    for (i, opt) in p.options.iter().enumerate() {
        let top = inner.top() + i as f32 * POPUP_ROW_H - p.scroll;
        let row = rect(inner.left(), top, rows_w, POPUP_ROW_H);
        if row.bottom() <= inner.top() || row.top() >= inner.bottom() {
            continue;
        }
        if i == p.highlight {
            clip.rect(row, POPUP_HILITE);
            clip.text(opt, f, POPUP_HILITE_FG, pos2(row.left() + 14.0, top + 4.0));
        } else {
            clip.text(opt, f, pen.th.muted, pos2(row.left() + 14.0, top + 4.0));
        }
    }
    if scrollable {
        paint_scrollbar(pen, inner, p.options.len() as f32 * POPUP_ROW_H + 2.0, p.scroll);
    }
}

/// Coverage (SkAlpha) of the 10x6 chevron of a closed `<select>`, row by row.
const SELECT_ARROW: [[u32; 10]; 6] = [
    [0, 65, 0, 0, 0, 0, 0, 0, 65, 0],
    [128, 255, 193, 0, 0, 0, 0, 193, 255, 128],
    [0, 193, 255, 193, 0, 0, 193, 255, 193, 0],
    [0, 0, 193, 255, 193, 193, 255, 193, 0, 0],
    [0, 0, 0, 193, 255, 255, 193, 0, 0, 0],
    [0, 0, 0, 0, 193, 193, 0, 0, 0, 0],
];

/// The option the user typed (`type-ahead`), searched from after `from` and wrapping.
fn type_ahead(ui: &Ui, key: Id, options: &[String], from: usize) -> Option<usize> {
    let now = ui.input(|i| i.time);
    let text: String = ui.input(|i| i.events.iter().filter_map(|e| if let Event::Text(t) = e { Some(t.as_str()) } else { None }).collect());
    if text.is_empty() {
        return None;
    }
    let mut st: (String, f64) = ui.ctx().data_mut(|d| d.get_temp(key).unwrap_or_default());
    if now - st.1 > 1.0 {
        st.0.clear();
    }
    st.0.push_str(&text);
    st.1 = now;
    ui.ctx().data_mut(|d| d.insert_temp(key, st.clone()));
    let typed = st.0.to_lowercase();
    let n = options.len();
    (1..=n).map(|k| (from + k) % n).find(|&i| options[i].to_lowercase().starts_with(&typed))
}

/// A `<select>` on `r` showing `options[selected]`. Returns the index the user chose, with the
/// mouse (its popup) or the keyboard.
pub fn select(c: &mut Col, r: Rect, id: Id, options: &[String], selected: usize) -> Option<usize> {
    if !c.draw {
        return None;
    }
    let pen = c.pen;
    let ui = c.ui_mut();
    // Escape takes egui's focus away; the browser keeps the select focused.
    let escaped = ESCAPED.with(|e| e.get()) == Some(id);
    let focused = ui.memory(|m| m.has_focus(id)) || escaped;
    if escaped {
        ui.memory_mut(|m| m.request_focus(id));
    }
    let open = ui.ctx().data_mut(|d| d.get_temp::<Option<Popup>>(popup_key()).flatten()).is_some_and(|p| p.field == id);
    if open {
        SEEN.with(|s| s.set(true));
    }
    if !open && focus_ring_state(ui, id, focused) {
        focus_ring(pen, r, 6.0);
        pen.rbox(r.shrink(1.0), 5.0, pen.th.bg, None);
    } else {
        pen.rbox(r, 6.0, pen.th.bg, Some(pen.th.line));
    }
    let f = theme::sans(13.0);
    if let Some(label) = options.get(selected) {
        // The text ends where the arrow button begins.
        let text_r = rect(r.left() + 11.0, r.top(), r.width() - 11.0 - 24.0, r.height());
        pen.clip(text_r).text(label, f, pen.th.muted, pos2(r.left() + 11.0, r.top() + 10.0));
    }
    let (bg, fg) = (pen.th.bg, pen.th.muted);
    let arrow_r = rect(r.right() - 14.0, r.top() + 15.0, 10.0, 6.0);
    let key = image_key(0x5e1e_c7, &[bg.r() as f32, bg.g() as f32, bg.b() as f32, fg.r() as f32, fg.g() as f32, fg.b() as f32]);
    pen.image(key, arrow_r, |_, _, _| {
        let mut img = eframe::egui::ColorImage::new([10, 6], bg);
        for (y, row) in SELECT_ARROW.iter().enumerate() {
            for (x, &a) in row.iter().enumerate() {
                let ch = |b: u8, f: u8| ((a * f as u32 + (256 - a) * b as u32) >> 8) as u32;
                img[(x, y)] = theme::rgb(((ch(bg.r(), fg.r()) as u32) << 16) | ((ch(bg.g(), fg.g()) as u32) << 8) | ch(bg.b(), fg.b()) as u32);
            }
        }
        img
    });
    let resp = ui.interact(r, id, Sense::click());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(eframe::egui::CursorIcon::Default);
    }
    if CLOSED.with(|k| k.get()).is_some_and(|(owner, _)| owner == id) {
        // The choice was made in this select's popup; it keeps the focus.
        let (_, idx) = CLOSED.with(|k| k.take()).unwrap_or((id, 0));
        ui.memory_mut(|m| m.request_focus(id));
        return Some(idx);
    }
    if open {
        return None;
    }
    if resp.is_pointer_button_down_on() && ui.input(|i| i.pointer.primary_pressed()) {
        ui.memory_mut(|m| m.request_focus(id));
        OPEN_REQ.with(|o| *o.borrow_mut() = Some((id, r, options.to_vec(), selected)));
        return None;
    }
    let n = options.len();
    if !focused || n < 2 {
        return None;
    }
    let (up, down, home, end, enter, space) = ui.input(|i| (i.key_pressed(Key::ArrowUp), i.key_pressed(Key::ArrowDown), i.key_pressed(Key::Home), i.key_pressed(Key::End), i.key_pressed(Key::Enter), i.key_pressed(Key::Space)));
    if enter || space || (down && ui.input(|i| i.modifiers.alt)) {
        OPEN_REQ.with(|o| *o.borrow_mut() = Some((id, r, options.to_vec(), selected)));
        return None;
    }
    let moved = if down {
        Some((selected + 1).min(n - 1))
    } else if up {
        Some(selected.saturating_sub(1))
    } else if home {
        Some(0)
    } else if end {
        Some(n - 1)
    } else {
        type_ahead(ui, id.with("typed"), options, selected)
    };
    moved.filter(|i| *i != selected)
}

// ================================================================================ check boxes, buttons

/// `label.check-row`: a centred check box over a centred 13px caption (`margin: 8px 0`). A
/// click anywhere on the row toggles it. Returns the new checked state.
pub fn check_row(c: &mut Col, id: Id, text: &str, checked: bool) -> bool {
    c.space(8.0);
    let r = c.block(44.0);
    if !c.draw {
        return checked;
    }
    let pen = c.pen;
    let (bg2, muted) = (pen.th.bg2, pen.th.muted);
    let ui = c.ui_mut();
    // `align-items: center` of a full-width 13px input with 4px/3px side margins: its glyph ends
    // up half a pixel right of the row's centre.
    checkbox_at(pen, r.left() - 3.5 + 4.0 + r.width() / 2.0 - 6.5, r.top() + 3.0, checked, bg2);
    let f = theme::sans(13.0);
    let w = text::text_width(text, f);
    pen.text(text, f, muted, pos2(r.left() + (r.width() - w) / 2.0, r.top() + 27.0));
    let resp = ui.interact(r, id, Sense::click());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(eframe::egui::CursorIcon::Default);
    }
    if resp.clicked() {
        !checked
    } else {
        checked
    }
}

/// The 13x13 check box of the dark colour scheme at the (fractional) `x`.
fn checkbox_at(pen: &Pen, x: f32, y: f32, checked: bool, bg: Color32) {
    use crate::controls;
    let x0 = x.floor();
    let cols = (x - x0 + 13.0).ceil() as usize;
    let key = image_key(0xc4ec_a7, &[x - x0, checked as u8 as f32, bg.r() as f32, bg.g() as f32, bg.b() as f32]);
    pen.image(key, rect(x0, y, cols as f32, 13.0), |_, _, _| {
        let mut img = eframe::egui::ColorImage::new([cols, 13], bg);
        for j in 0..cols {
            // Source columns under the output column `j`: coverage of each.
            let parts: Vec<(usize, f32)> = (j.saturating_sub(1)..=(j + 1).min(12)).map(|i| (i, ((x0 + j as f32 + 1.0).min(x + i as f32 + 1.0)) - (x0 + j as f32).max(x + i as f32))).filter(|&(_, a)| a > 0.0).collect();
            for row in 0..13 {
                let mut out = bg;
                for &(i, a) in &parts {
                    let k = row * 13 + i;
                    let (rgb, alpha) = if checked {
                        // The mark colour at the mark's coverage over the box colour at the box's.
                        let b = controls::CHECK_ON_13_BOX[k] as f32 / 255.0;
                        let m = controls::CHECK_ON_13_MARK[k] as f32 / 255.0;
                        let un = |mk: u8, fill: u8| if b > 0.0 { ((m * mk as f32 + (b - m) * fill as f32) / b + 0.5) as u8 } else { fill };
                        (theme::rgb(((un(59, 153) as u32) << 16) | ((un(59, 200) as u32) << 8) | un(59, 255) as u32), b)
                    } else {
                        let p = controls::CHECK_OFF_13[k];
                        (theme::rgb(((p[0] as u32) << 16) | ((p[1] as u32) << 8) | p[2] as u32), 1.0)
                    };
                    out = crate::widgets::mix_over(out, 1.0, rgb, alpha * a);
                }
                img[(j, row)] = out;
            }
        }
        img
    });
}

/// `.row.card-actions`: 8px margin, a 1px rule, 16px, then the 35px buttons of a `flex: 1` row.
pub fn card_actions(c: &mut Col, bordered: &[bool]) -> Vec<Rect> {
    c.space(8.0);
    let r = c.block(17.0 + 35.0);
    if c.draw {
        hline_exact(c.pen, r.left(), r.right(), r.top(), c.pen.th.line);
    }
    c.row_rects(rect(r.left(), r.top() + 17.0, r.width(), 35.0), bordered)
}

/// A `<button>` of a form: it takes the focus when pressed, shows the focus ring while it has
/// the focus, and Enter or Space activates it. Returns `true` when it was activated.
pub fn button(c: &mut Col, id: Id, r: Rect, b: &crate::widgets::Btn) -> bool {
    if !c.draw {
        return false;
    }
    let pen = c.pen;
    let ui = c.ui_mut();
    let focused = ui.memory(|m| m.has_focus(id));
    let mut act = false;
    let (r, radius) = if focus_ring_state(ui, id, focused) {
        focus_ring(pen, r, b.radius);
        act |= ui.input(|i| i.key_pressed(Key::Enter) || i.key_pressed(Key::Space));
        (r.shrink(1.0), (b.radius - 1.0).max(0.0))
    } else {
        (r, b.radius)
    };
    let b = crate::widgets::Btn { text: b.text, font: b.font, fill: b.fill, border: b.border, hover_border: b.hover_border, radius, color: b.color, disabled: b.disabled, opacity: b.opacity, primary: b.primary, link: b.link };
    let resp = crate::widgets::button(ui, pen, id, r, &b);
    if resp.is_pointer_button_down_on() {
        ui.memory_mut(|m| m.request_focus(id));
    }
    act || resp.clicked()
}

/// Same two-stop radial gradient as `Pen::radial`, with `from` and `to` included in the texture
/// cache key so switching themes updates the page background immediately.
fn radial_bg(pen: &Pen, r: Rect, cx: f32, cy: f32, rx: f32, ry: f32, from: Color32, to: Color32) {
    let s = pen.s();
    let key = image_key(
        0x9a1d_4a1d,
        &[
            r.width(), r.height(), cx, cy, rx, ry,
            from.r() as f32, from.g() as f32, from.b() as f32, from.a() as f32,
            to.r() as f32, to.g() as f32, to.b() as f32, to.a() as f32,
        ],
    );
    let (fr, fg, fb, fa) = (from.r() as f32, from.g() as f32, from.b() as f32, from.a() as f32);
    let (tr, tg, tb, ta) = (to.r() as f32, to.g() as f32, to.b() as f32, to.a() as f32);
    pen.image(key, r, move |b, iw, ih| {
        let mut pixels = Vec::with_capacity((iw * ih) as usize);
        let (px0, py0) = ((b.left() * s).round() as i64, (b.top() * s).round() as i64);
        for j in 0..ih {
            let y = b.top() + j as f32 + 0.5 / s - cy;
            for i in 0..iw {
                let x = b.left() + i as f32 + 0.5 / s - cx;
                let t = ((x / rx) * (x / rx) + (y / ry) * (y / ry)).sqrt().min(1.0);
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
                let pa = fa * (1.0 - t) + ta * t;
                pixels.push(Color32::from_rgba_premultiplied(
                    q(fr * fa / 255.0 * (1.0 - t) + tr * ta / 255.0 * t),
                    q(fg * fa / 255.0 * (1.0 - t) + tg * ta / 255.0 * t),
                    q(fb * fa / 255.0 * (1.0 - t) + tb * ta / 255.0 * t),
                    q(pa),
                ));
            }
        }
        eframe::egui::ColorImage { size: [iw as usize, ih as usize], pixels }
    });
}

// ---------------------------------------------------------------- textarea

/// Chromium's dark-scheme `<textarea>` (`background: #3b3b3b`, `border: 1px solid #858585`,
/// `padding: 2px`, `font: 13.3333px monospace`, `#ffffff`, `resize: vertical`, `overflow: auto`).
pub fn textarea(c: &mut Col, app: &mut App, r: Rect, id: Id, buf: &mut String, placeholder: &str) -> FieldOut {
    if !c.draw {
        return FieldOut::default();
    }
    let pen = c.pen;
    let ui = c.ui_mut();
    app.take_focus(ui, id);
    let focused = ui.memory(|m| m.has_focus(id));
    let bg = theme::rgb(0x3b3b3b);
    let bd = theme::rgb(0x858585);
    if focus_ring_state(ui, id, focused) {
        focus_ring(pen, r, 0.0);
        pen.rect(r.shrink(1.0), bg);
    } else {
        pen.box_plain(r, bg, Some(bd));
    }
    let inner = r.shrink(1.0);
    let font = theme::mono(13.3333);
    let line_h = text::metrics(font).height();
    let skey = id.with("ta-scroll");
    let mut st: ScrollState = ui.ctx().data_mut(|d| d.get_temp(skey).unwrap_or_default());
    // Measure wrapped text height for the scrollbar.
    let probe_w = (inner.width() - 4.0).max(0.0);
    let th_full = pen.wrapped_h(buf, font, Wrap::Pre(probe_w), Some(line_h)) + 4.0;
    let sc = ScrollBox::begin(&mut st, skey, inner, th_full);
    let content_w = (sc.visible_w() - 4.0).max(0.0);
    let content = rect(inner.left() + 2.0, inner.top() + 2.0, content_w, (inner.height() - 4.0).max(0.0));
    let mut o = crate::edit::EditOpts::new(font, Color32::WHITE).multiline().placeholder(placeholder);
    o.scroll = sc.offset();
    let mut pre = app.take_preedit(id);
    let out = crate::edit::edit(ui, pen, id, content, buf, &o, &mut pre, false);
    app.put_preedit(id, pre);
    sc.end(ui, pen);
    // Keep the caret inside the viewport when typing or moving.
    if out.focused && (out.changed || ui.input(|i| i.events.iter().any(|e| matches!(e, Event::Key { pressed: true, .. })))) {
        let vis_h = content.height();
        if out.caret_row_top < st.offset {
            st.offset = out.caret_row_top;
        } else if out.caret_row_top + out.row_h > st.offset + vis_h {
            st.offset = (out.caret_row_top + out.row_h - vis_h).max(0.0);
        }
    }
    // Chromium's two diagonal resize-grip lines at the bottom-right corner.
    let gx = r.right() - 2.0;
    let gy = r.bottom() - 2.0;
    let grip = theme::rgb(0xa0a0a0);
    pen.stroke_line(pos2(gx - 7.0, gy), pos2(gx, gy - 7.0), eframe::egui::Stroke::new(1.0, grip));
    pen.stroke_line(pos2(gx - 3.0, gy), pos2(gx, gy - 3.0), eframe::egui::Stroke::new(1.0, grip));
    ui.ctx().data_mut(|d| d.insert_temp(skey, st));
    FieldOut { changed: out.changed, enter: out.enter, focused: out.focused }
}

// ---------------------------------------------------------------- .combo (AiSettings model box)

pub struct ComboOption<'a> {
    pub id: &'a str,
    pub name: &'a str,
}

#[derive(Default)]
pub struct ComboOut {
    pub changed: bool,
    pub enter: bool,
    pub picked: Option<String>,
}

struct ComboMenuReq {
    id: Id,
    field: Rect,
    options: Vec<(String, String)>,
    selected_id: String,
}

thread_local! {
    static COMBO_REQ: std::cell::RefCell<Option<ComboMenuReq>> = const { std::cell::RefCell::new(None) };
    static COMBO_PICK: std::cell::RefCell<Option<(Id, String)>> = const { std::cell::RefCell::new(None) };
    static COMBO_DISMISS: std::cell::Cell<Option<Id>> = const { std::cell::Cell::new(None) };
}

/// `.combo`: an input with a 32px caret button on its right and a floating `.combo-menu`
/// (`ul`, max-height 220px, shadow) drawn at the end of `form::page`.
pub fn combo(
    c: &mut Col,
    app: &mut App,
    r: Rect,
    id: Id,
    text: &mut String,
    placeholder: &str,
    open: &mut bool,
    options: &[ComboOption<'_>],
    selected_id: &str,
) -> ComboOut {
    if !c.draw {
        return ComboOut::default();
    }
    let mut picked = None;
    COMBO_PICK.with(|p| {
        if p.borrow().as_ref().is_some_and(|(who, _)| *who == id) {
            picked = p.borrow_mut().take().map(|(_, v)| v);
            *open = false;
        }
    });
    COMBO_DISMISS.with(|d| {
        if d.get() == Some(id) {
            d.set(None);
            *open = false;
        }
    });
    let pen = c.pen;
    let th = pen.th;
    let caret_r = rect(r.right() - 32.0, r.top(), 32.0, r.height());
    // Detect caret press before field_ex draws so toggling does not lose the click to the input.
    let caret_pressed = c.ui().rect_contains_pointer(caret_r) && c.ui().input(|i| i.pointer.button_pressed(PointerButton::Primary));
    if caret_pressed {
        *open = !*open;
    }
    let was_focused = c.ui().memory(|m| m.has_focus(id));
    let out = field_ex(c, app, r, id, text, FieldKind::Text, placeholder, theme::sans(13.0), th.muted, 32.0);
    if !was_focused && out.focused && !caret_pressed {
        *open = true;
    }
    if out.changed {
        *open = true;
    }
    if out.focused {
        if c.ui().input(|i| i.key_pressed(Key::Escape)) {
            *open = false;
        }
        if c.ui().input(|i| i.key_pressed(Key::ArrowDown)) {
            *open = true;
        }
    }
    // Caret button interaction + 8x5 triangle (`border-top: 5px solid var(--muted)`).
    let resp = c.ui_mut().interact(caret_r, id.with("caret"), Sense::click());
    if resp.hovered() {
        c.ui().ctx().set_cursor_icon(eframe::egui::CursorIcon::PointingHand);
    }
    let cx = caret_r.center().x;
    let cy = caret_r.center().y;
    let tri = if *open {
        [(cx, cy - 2.5, cx + 4.0, cy + 2.5), (cx + 4.0, cy + 2.5, cx - 4.0, cy + 2.5), (cx - 4.0, cy + 2.5, cx, cy - 2.5)]
    } else {
        [(cx - 4.0, cy - 2.5, cx + 4.0, cy - 2.5), (cx + 4.0, cy - 2.5, cx, cy + 2.5), (cx, cy + 2.5, cx - 4.0, cy - 2.5)]
    };
    pen.poly(&tri, th.muted);
    if *open && !options.is_empty() {
        COMBO_REQ.with(|q| {
            *q.borrow_mut() = Some(ComboMenuReq {
                id,
                field: r,
                options: options.iter().map(|o| (o.id.to_owned(), o.name.to_owned())).collect(),
                selected_id: selected_id.to_owned(),
            });
        });
    }
    ComboOut { changed: out.changed, enter: out.enter, picked }
}

/// Paints `.combo-menu` over the scrolled page content and handles hover/click/outside-dismiss.
fn draw_combo_menu(ui: &mut Ui, pen: &Pen, page_rect: Rect, req: ComboMenuReq) {
    let th = pen.th;
    let row_h = 48.0;
    let content_h = req.options.len() as f32 * row_h + 8.0;
    let h = (content_h + 2.0).min(220.0);
    let menu_r = rect(req.field.left(), req.field.bottom() + 4.0, req.field.width(), h);
    let vis_menu = menu_r.intersect(page_rect);
    if !vis_menu.is_positive() {
        return;
    }
    // Blocker stops clicks from falling through to the fields below the menu.
    ui.interact(vis_menu, req.id.with("combo-blocker"), Sense::click_and_drag());
    // Press outside both the field and the menu closes it.
    if ui.input(|i| i.pointer.button_pressed(PointerButton::Primary)) {
        let on_menu = ui.rect_contains_pointer(vis_menu);
        let on_field = ui.rect_contains_pointer(req.field);
        if !on_menu && !on_field {
            COMBO_DISMISS.with(|d| d.set(Some(req.id)));
            ui.ctx().request_repaint();
            return;
        }
    }
    let cpen = pen.clip(page_rect);
    cpen.shadow(menu_r, 6.0, 10.0, 28.0, 0.0, theme::straight(0, 0, 0, 89));
    cpen.rbox(menu_r, 6.0, th.bg, Some(th.line));
    let inner = menu_r.shrink(1.0);
    let skey = req.id.with("combo-scroll");
    let mut st: ScrollState = ui.ctx().data_mut(|d| d.get_temp(skey).unwrap_or_default());
    let sc = ScrollBox::begin(&mut st, skey, inner, content_h);
    let item_w = (sc.visible_w() - 8.0).max(0.0);
    let ipen = pen.clip(inner.intersect(page_rect));
    let pressed = ui.input(|i| i.pointer.button_pressed(PointerButton::Primary));
    let pointer_in = ui.rect_contains_pointer(inner.intersect(page_rect));
    for (i, (opt_id, opt_name)) in req.options.iter().enumerate() {
        let ir = rect(inner.left() + 4.0, inner.top() + 4.0 - sc.offset() + i as f32 * row_h, item_w, row_h);
        if ir.bottom() < inner.top() || ir.top() > inner.bottom() {
            continue;
        }
        let hovered = pointer_in && ui.rect_contains_pointer(ir);
        let on = *opt_id == req.selected_id;
        if hovered {
            ui.ctx().set_cursor_icon(eframe::egui::CursorIcon::PointingHand);
        }
        if hovered || on {
            ipen.rbox(ir, 4.0, th.bg3, None);
        }
        let name_col = if hovered || on { th.acc } else { th.fg };
        ipen.text(opt_name, theme::semi(13.0), name_col, pos2(ir.left() + 10.0, ir.top() + 8.0));
        ipen.text(opt_id, theme::mono(11.0), th.muted, pos2(ir.left() + 10.0, ir.top() + 27.0));
        if hovered && pressed {
            COMBO_PICK.with(|p| *p.borrow_mut() = Some((req.id, opt_id.clone())));
            ui.ctx().request_repaint();
        }
    }
    sc.end(ui, &cpen);
    ui.ctx().data_mut(|d| d.insert_temp(skey, st));
}

// ---------------------------------------------------------------- CJK-aware line wrapping
// Works around a bug in shared `text.rs` (`Wrap::Width` prefers an earlier space over a later
// CJK break and does not truncate `cur.xs`, duplicating text on the next line).

fn is_cjk_or_fullwidth(c: char) -> bool {
    matches!(c as u32,
        0x2E80..=0x9FFF | 0xF900..=0xFAFF | 0xFE30..=0xFE4F | 0xFF00..=0xFFEF | 0x3000..=0x303F
    )
}

fn no_break_before(c: char) -> bool {
    matches!(c, '，' | '。' | '、' | '；' | '：' | '！' | '？' | '）' | '」' | '』' | '】' | '》' | '”' | '’' | ',' | '.' | ';' | ':' | '!' | '?' | ')' | ']' | '}')
}

fn no_break_after(c: char) -> bool {
    matches!(c, '（' | '「' | '『' | '【' | '《' | '“' | '‘' | '(' | '[' | '{')
}

/// Breaks `s` into line slices at spaces or CJK boundaries fitting `width`.
pub fn wrap_lines(s: &str, f: text::F, width: f32) -> Vec<&str> {
    let glyphs = text::shape(s, f);
    let bytes: Vec<usize> = s.char_indices().map(|(b, _)| b).chain(std::iter::once(s.len())).collect();
    let mut lines = Vec::new();
    let mut start = 0usize;
    let mut i = 0usize;
    let mut pen_x = 0.0f32;
    let mut last_break: Option<(usize, usize)> = None;
    while i < glyphs.len() {
        let g = glyphs[i];
        if g.ch == '\n' {
            lines.push(&s[bytes[start]..bytes[i]]);
            start = i + 1;
            i = start;
            pen_x = 0.0;
            last_break = None;
            continue;
        }
        if i > start {
            let prev = glyphs[i - 1].ch;
            if prev == ' ' {
                last_break = Some((i - 1, i));
            } else if !no_break_after(prev) && !no_break_before(g.ch) && (is_cjk_or_fullwidth(prev) || is_cjk_or_fullwidth(g.ch)) {
                last_break = Some((i, i));
            }
        }
        if g.ch != ' ' && pen_x + g.adv > width + 0.01 && i > start {
            let (end, next) = last_break.unwrap_or((i, i));
            lines.push(&s[bytes[start]..bytes[end]]);
            start = next;
            i = start;
            pen_x = 0.0;
            last_break = None;
            continue;
        }
        pen_x = ((pen_x + g.adv) * 64.0 + 1e-4).floor() / 64.0;
        i += 1;
    }
    if start < glyphs.len() || lines.is_empty() {
        lines.push(&s[bytes[start]..]);
    }
    lines
}

pub fn wrapped_height(s: &str, f: text::F, width: f32, lh: f32) -> f32 {
    wrap_lines(s, f, width).len() as f32 * lh
}

pub fn paint_wrapped(pen: &Pen, s: &str, f: text::F, color: Color32, pos: eframe::egui::Pos2, width: f32, lh: f32) {
    for (k, line) in wrap_lines(s, f, width).into_iter().enumerate() {
        pen.line(line, f, color, pos2(pos.x, pos.y + k as f32 * lh), Some(lh), 0.0);
    }
}
