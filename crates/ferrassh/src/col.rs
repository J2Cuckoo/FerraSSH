//! A vertical column of blocks separated by gaps — the CSS flex columns of the dialogs and
//! pages (`display: flex; flex-direction: column; gap: …`). The content is laid out once to
//! measure its height (`draw == false`) and once more where it belongs.

use eframe::egui::{Color32, Id, Rect, Response, Sense, Ui};

use crate::app::App;
use crate::kit::{rect, Pen};
use crate::text::{Deco, F, Wrap};
use crate::theme;

/// Top and bottom margin of an `h2` (`0.83em` at 24px).
pub const H2_MARGIN: f32 = 19.92;

pub struct Col<'a> {
    ui: &'a mut Ui,
    pub pen: &'a Pen,
    /// Base of the widget ids.
    pub id: Id,
    pub x: f32,
    pub w: f32,
    /// Top of the column.
    pub y0: f32,
    /// Cursor: top of the next block.
    pub y: f32,
    pub gap: f32,
    pub draw: bool,
    n: u64,
    first: bool,
    /// Gap to use before the next block instead of the column's own.
    pending_gap: Option<f32>,
}

impl<'a> Col<'a> {
    pub fn new(ui: &'a mut Ui, pen: &'a Pen, id: Id, x: f32, y: f32, w: f32, gap: f32, draw: bool) -> Self {
        Self { ui, pen, id, x, w, y0: y, y, gap, draw, n: 0, first: true, pending_gap: None }
    }

    pub fn ui(&self) -> &Ui {
        self.ui
    }

    pub fn ui_mut(&mut self) -> &mut Ui {
        self.ui
    }

    /// The height measured so far.
    pub fn height(&self) -> f32 {
        self.y - self.y0
    }

    fn next_id(&mut self) -> Id {
        self.n += 1;
        self.id.with(self.n)
    }

    /// Room for a block `h` tall (a gap goes before every block but the first).
    pub fn block(&mut self, h: f32) -> Rect {
        if !self.first {
            self.y += self.pending_gap.take().unwrap_or(self.gap);
        }
        self.first = false;
        self.pending_gap = None;
        let r = rect(self.x, self.y, self.w, h);
        self.y += h;
        r
    }

    /// Uses `g` instead of the usual gap before the next block.
    pub fn gap_before(&mut self, g: f32) {
        self.pending_gap = Some(g);
    }

    /// Blank space: a margin.
    pub fn space(&mut self, h: f32) {
        self.y += h;
    }

    /// Clickable rect; while measuring it is out of the way.
    pub fn hit(&mut self, r: Rect) -> Response {
        let id = self.next_id();
        if self.draw {
            self.ui.interact(r, id, Sense::click())
        } else {
            // Measuring: a separate id out of the way.
            self.ui.interact(Rect::NOTHING, id.with("measure"), Sense::hover())
        }
    }

    /// One line of text in a line box `h` tall.
    pub fn line_box(&mut self, s: &str, f: F, color: Color32, h: f32) -> Rect {
        let r = self.block(h);
        if self.draw {
            self.pen.text(s, f, color, r.min);
        }
        r
    }

    /// `h2`: 24px bold with its default margins.
    pub fn h2(&mut self, s: &str) -> Rect {
        self.space(H2_MARGIN);
        let r = self.line_box(s, theme::bold(24.0), self.pen.th.fg, theme::line_h(24.0));
        self.space(H2_MARGIN);
        r
    }

    /// A `p`: wrapped 16px text with the default 1em margins.
    pub fn para(&mut self, s: &str, color: Color32) -> Rect {
        self.space(16.0);
        let r = self.text_block(s, theme::sans(16.0), color, theme::line_h(16.0));
        self.space(16.0);
        r
    }

    /// Wrapped text without margins, line height 1.5.
    pub fn para15(&mut self, s: &str, f: F, color: Color32) -> Rect {
        self.text_block(s, f, color, f.px * 1.5)
    }

    /// Wrapped text without margins; `lh` is the line height.
    pub fn text_block(&mut self, s: &str, f: F, color: Color32, lh: f32) -> Rect {
        let h = self.pen.wrapped_h(s, f, Wrap::Width(self.w), Some(lh)).ceil();
        let r = self.block(h);
        if self.draw {
            self.pen.wrapped(s, f, color, r.min, Wrap::Width(self.w), Some(lh), Deco::default());
        }
        r
    }

    /// A `label`: a 13px caption, 6px gap, then a field `field_h` tall. Returns the field rect.
    pub fn label(&mut self, caption: &str, field_h: f32) -> Rect {
        // The caption and the field are one flex item: no column gap between them.
        let r = self.line_box(caption, theme::sans(13.0), self.pen.th.muted, theme::line_h(13.0));
        let r = rect(r.left(), r.bottom() + 6.0, r.width(), field_h);
        self.y += 6.0 + field_h;
        r
    }

    /// A text input (`<input>`, 35px tall) on `r`.
    pub fn input(&mut self, app: &mut App, r: Rect, id: Id, buf: &mut String, o: &crate::edit::EditOpts, disabled: bool) -> crate::edit::EditOut {
        if !self.draw {
            return crate::edit::EditOut { row_h: theme::line_h(13.0), ..Default::default() };
        }
        self.pen.rbox(r, 6.0, self.pen.th.bg, Some(self.pen.th.line));
        let content = rect(r.left() + 11.0, r.top() + 9.0, r.width() - 22.0, theme::line_h(13.0));
        let mut pre = app.take_preedit(id);
        let out = crate::edit::edit(self.ui, self.pen, id, content, buf, o, &mut pre, disabled);
        app.put_preedit(id, pre);
        out
    }

    /// The buttons of a row on `row`: `flex: 1; min-width: 90px` with gap 10. `bordered` tells
    /// which buttons have the 1px border (primary ones have none, so they end up 2px narrower).
    pub fn row_rects(&self, row: Rect, bordered: &[bool]) -> Vec<Rect> {
        let n = bordered.len();
        let bases: Vec<f32> = bordered.iter().map(|b| 24.0 + if *b { 2.0 } else { 0.0 }).collect();
        let free = row.width() - 10.0 * n.saturating_sub(1) as f32 - bases.iter().sum::<f32>();
        let share = free / n.max(1) as f32;
        let mut x = row.left();
        (0..n)
            .map(|i| {
                let w = (bases[i] + share).max(90.0);
                let r = rect(x, row.top(), w, row.height());
                x += w + 10.0;
                r
            })
            .collect()
    }

    /// A row of buttons `h` tall.
    pub fn button_row(&mut self, h: f32, bordered: &[bool]) -> Vec<Rect> {
        let r = self.block(h);
        self.row_rects(r, bordered)
    }

    /// `.card-actions`: 8px margin, a rule, 16px, then 35px buttons.
    pub fn card_actions(&mut self, bordered: &[bool]) -> Vec<Rect> {
        self.space(8.0);
        let r = self.block(17.0 + 35.0);
        if self.draw {
            self.pen.hline(r.left(), r.right(), r.top(), self.pen.th.line);
        }
        self.row_rects(rect(r.left(), r.top() + 17.0, r.width(), 35.0), bordered)
    }

    /// A clipped child for scrollable content in `r` (see `scroller::scrolled`).
    pub fn scrolled(&mut self, r: Rect, offset: f32, salt: &'static str) -> (Ui, Pen, f32) {
        crate::scroller::scrolled(self.ui, self.pen, r, offset, salt)
    }

    /// A box with the look of a value field (`.fp`, `pre`, …); returns the content rect.
    pub fn boxed(&mut self, radius: f32, pad_x: f32, pad_y: f32, inner_h: f32, border: bool) -> Rect {
        let r = self.block(inner_h + 2.0 * pad_y);
        if self.draw {
            self.pen.rbox(r, radius, self.pen.th.bg, if border { Some(self.pen.th.line) } else { None });
        }
        rect(r.left() + pad_x, r.top() + pad_y, r.width() - 2.0 * pad_x, inner_h)
    }
}
