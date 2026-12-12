//! Scroll containers (`overflow: auto`) with the browser's classic dark scrollbar, and the
//! measuring pass that tells a container how tall its content is.

use std::cell::Cell;

use eframe::egui::{self, Color32, Id, Rect, Sense, Ui};

use crate::kit::{pos2, rect, Pen};
use crate::theme::{alpha, rgb, Theme, ThemeKind};

thread_local! {
    static MEASURING: Cell<bool> = const { Cell::new(false) };
    static WHEEL: Cell<f32> = const { Cell::new(0.0) };
    static WHEEL_BLOCKED: Cell<bool> = const { Cell::new(false) };
}

/// Blocks mouse-wheel consumption for underlying scroll containers while a higher layer
/// (page overlay or modal) is open above them.
pub fn set_wheel_blocked(blocked: bool) {
    WHEEL_BLOCKED.with(|b| b.set(blocked));
}

#[inline]
pub fn wheel_blocked() -> bool {
    WHEEL_BLOCKED.with(|b| b.get())
}

/// True while a scroll container measures its content: nothing is painted, widgets do not react.
#[inline]
pub fn measuring() -> bool {
    MEASURING.with(|m| m.get())
}

/// A `Response` for a widget that is only being measured: it never hovers or clicks.
pub fn dead(ui: &Ui) -> egui::Response {
    ui.interact(Rect::NOTHING, Id::NULL, Sense::hover())
}

/// Distance (points) the mouse wheel moved this frame, for scroll containers to share.
pub fn reset_wheel(delta_y: f32) {
    WHEEL.with(|w| w.set(delta_y));
}

/// Takes up to `wanted` of the unused wheel distance if it points the same way.
pub fn take_wheel(wanted: f32) -> f32 {
    WHEEL.with(|w| {
        let left = w.get();
        let take = if left != 0.0 && wanted != 0.0 && (left > 0.0) == (wanted > 0.0) { wanted.abs().min(left.abs()) * left.signum() } else { 0.0 };
        w.set(left - take);
        take
    })
}

/// Runs `body` with a pen that paints nothing and returns what `body` computes (the content
/// height). While it runs [`measuring`] is true, so widgets skip interaction and text editing.
pub fn measure<R>(ui: &Ui, width: f32, body: impl FnOnce(&Ui, &Pen, f32) -> R) -> R {
    let pen = Pen::new(ui.ctx(), ui.layer_id(), Rect::NOTHING, Theme::of(ThemeKind::Ink));
    MEASURING.with(|m| m.set(true));
    let out = body(ui, &pen, width);
    MEASURING.with(|m| m.set(false));
    out
}

/// Scroll state of one `overflow: auto` box.
#[derive(Default, Clone, Copy, Debug)]
pub struct Scroll {
    /// Scroll offset in points.
    pub offset: f32,
    /// Distance from the top of the thumb to where it was grabbed.
    grab: Option<f32>,
}

impl Scroll {
    pub fn new() -> Self {
        Self::default()
    }
}

/// Width of the classic scrollbar.
pub const SCROLLBAR_W: f32 = 15.0;
const TRACK: Color32 = rgb(0x2c2c2c);
const THUMB: Color32 = rgb(0x9f9f9f);
/// Scroll distance of one mouse-wheel notch (one winit "line").
pub const WHEEL_LINE: f32 = 100.0;
/// Scroll distance of one arrow click.
pub const LINE_STEP: f32 = 40.0;

/// Top four rows of the thumb: alpha per pixel across its 9px width (the bottom mirrors them).
const THUMB_END: [[f32; 9]; 4] = [
    [0.0, 0.0, 0.53, 0.90, 1.0, 0.90, 0.53, 0.0, 0.0],
    [0.0, 0.77, 1.0, 1.0, 1.0, 1.0, 1.0, 0.77, 0.0],
    [0.53, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 0.53],
    [0.90, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 0.90],
];

/// An `overflow: auto` box between `begin` (which fixes the visible width and the offset) and
/// `end` (which handles the wheel, clicks and thumb dragging, and paints the scrollbar).
pub struct Scroller<'a> {
    st: &'a mut Scroll,
    id: Id,
    box_rect: Rect,
    content_h: f32,
    visible_w: f32,
    shown: bool,
}

impl<'a> Scroller<'a> {
    /// `content_h` is the content height measured `box_rect.width() - 15` wide: if it still fits
    /// the box there is no scrollbar and the content gets the full width.
    pub fn begin(st: &'a mut Scroll, id: Id, box_rect: Rect, content_h: f32) -> Self {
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

    /// The content rect, moved up by the scroll offset (its top is where the content starts).
    pub fn content_rect(&self) -> Rect {
        let r = self.box_rect;
        Rect::from_min_size(pos2(r.left(), r.top() - self.st.offset), egui::vec2(self.visible_w.max(0.0), self.content_h.max(0.0)))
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

    /// Handles wheel, clicks and thumb dragging, and paints the scrollbar. Call after the content.
    pub fn end(self, ui: &Ui, pen: &Pen) {
        if !self.shown || measuring() {
            return;
        }
        let b = self.box_rect;
        let h = b.height();
        if h < 36.0 {
            return;
        }
        let (track_top, track_len, thumb_len, thumb_top) = self.geometry();
        let over = (self.content_h - h).max(0.0);
        let left = b.right() - SCROLLBAR_W;
        pen.rect(rect(left, b.top(), SCROLLBAR_W, h), TRACK);
        // Arrow glyphs: 5 rows of widths 1,3,5,7,9 around x = left + 8.
        for k in 0..5 {
            let half = k as f32 + 0.5;
            pen.rect(rect(left + 8.0 - half, b.top() + 6.0 + k as f32, half * 2.0, 1.0), THUMB);
            pen.rect(rect(left + 8.0 - half, b.bottom() - 8.0 - k as f32, half * 2.0, 1.0), THUMB);
        }
        let tx = left + 3.0;
        for k in 0..4 {
            paint_thumb_row(pen, tx, thumb_top + k as f32, &THUMB_END[k]);
            paint_thumb_row(pen, tx, thumb_top + thumb_len - (k + 1) as f32, &THUMB_END[k]);
        }
        if thumb_len > 8.0 {
            pen.rect(rect(tx, thumb_top + 4.0, 9.0, thumb_len - 8.0), THUMB);
        }
        // Interaction.
        let up_btn = rect(left, b.top() + 1.0, SCROLLBAR_W, 16.0);
        let dn_btn = rect(left, b.bottom() - 17.0, SCROLLBAR_W, 16.0);
        let thumb = rect(left + 2.0, thumb_top, 13.0, thumb_len);
        let mut delta = 0.0;
        // `delta` follows wheel sign: positive scrolls UP (decreases offset), negative scrolls DOWN.
        if ui.interact(up_btn, self.id.with("sb-up"), Sense::click()).clicked() {
            delta += LINE_STEP;
        }
        if ui.interact(dn_btn, self.id.with("sb-dn"), Sense::click()).clicked() {
            delta -= LINE_STEP;
        }
        let tr = ui.interact(thumb, self.id.with("sb-thumb"), Sense::click_and_drag());
        if tr.drag_started() {
            let y = ui.input(|i| i.pointer.interact_pos().map_or(thumb.min.y, |p| p.y));
            self.st.grab = Some(y - thumb.min.y);
        }
        if let Some(g) = self.st.grab {
            if tr.dragged() {
                if let Some(p) = ui.input(|i| i.pointer.interact_pos()) {
                    let travel = (track_len - thumb_len).max(1.0);
                    self.st.offset = ((p.y - g - track_top - 1.0) / travel * over).max(0.0);
                }
            }
            if !ui.input(|i| i.pointer.primary_down()) {
                self.st.grab = None;
            }
        }
        // Track click above / below the thumb pages up / down.
        let track_rect = rect(left, track_top, SCROLLBAR_W, track_len);
        let track_r = ui.interact(track_rect, self.id.with("sb-track"), Sense::click());
        if track_r.clicked() && self.st.grab.is_none() {
            if let Some(p) = ui.input(|i| i.pointer.interact_pos()) {
                if p.y < thumb_top {
                    delta += h * 0.875;
                } else if p.y > thumb_top + thumb_len {
                    delta -= h * 0.875;
                }
            }
        }
        if delta == 0.0 && self.st.grab.is_none() && !wheel_blocked() && ui.rect_contains_pointer(b) {
            ui.input(|i| {
                for ev in &i.events {
                    if let egui::Event::MouseWheel { unit, delta: d, .. } = ev {
                        delta += match unit {
                            egui::MouseWheelUnit::Line => d.y * WHEEL_LINE,
                            egui::MouseWheelUnit::Point => d.y,
                            egui::MouseWheelUnit::Page => d.y * h,
                        };
                    }
                }
            });
            // Only consume what can actually scroll here so wheel events chain to outer containers at boundaries.
            let room = if delta > 0.0 { self.st.offset } else { (over - self.st.offset).max(0.0) };
            let want = if room > 0.0 { delta.abs().min(room) * delta.signum() } else { 0.0 };
            delta = take_wheel(want);
        }
        self.st.offset = (self.st.offset - delta).clamp(0.0, over);
    }
}

/// A clipped child UI for scrollable content: its origin is the content's top-left, moved up
/// by `offset`. Returns `(ui, pen, y0)` where `y0` is where the content starts on screen.
pub fn scrolled(ui: &mut Ui, pen: &Pen, box_rect: Rect, offset: f32, salt: &'static str) -> (Ui, Pen, f32) {
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(Rect::from_min_size(pos2(box_rect.left(), box_rect.top() - offset), egui::vec2(box_rect.width(), 1_000_000.0)))
            .id_salt(salt)
            .layout(egui::Layout::top_down(egui::Align::Min)),
    );
    let clip = pen.clip_rect().intersect(box_rect);
    child.set_clip_rect(clip);
    let painter_pen = Pen { ctx: pen.ctx.clone(), p: egui::Painter::new(pen.ctx.clone(), pen.p.layer_id(), clip), th: pen.th };
    (child, painter_pen, box_rect.top() - offset)
}

fn paint_thumb_row(pen: &Pen, x: f32, y: f32, prof: &[f32; 9]) {
    for (i, a) in prof.iter().enumerate() {
        if *a > 0.0 {
            let c = if *a >= 1.0 { THUMB } else { alpha(THUMB, *a) };
            pen.rect(rect(x + i as f32, y, 1.0, 1.0), c);
        }
    }
}
