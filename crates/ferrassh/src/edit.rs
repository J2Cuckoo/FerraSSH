//! Text inputs. egui's text editor does the editing (keys, clicks, selection, undo, IME);
//! the text, selection, caret and IME pre-edit are painted by our own engine, like the browser did.

use std::cell::Cell;
use std::sync::Arc;

use eframe::egui::{self, Align, Color32, Galley, Id, KeyboardShortcut, Layout, Modifiers, Rect, TextEdit, Ui, UiBuilder};

use crate::kit::{pos2, rect, Pen};
use crate::scroller::measuring;
use crate::text::{self, Deco, F, Wrap};
use crate::theme;

/// Chromium's dark-scheme text selection background (selected glyphs turn white).
pub const SELECTION_BG: Color32 = theme::rgb(0x0237a2);
/// `::placeholder` in the dark colour scheme.
pub const PLACEHOLDER_FG: Color32 = theme::rgb(0x757575);
/// The caret is shown for half of this period, then hidden.
const CARET_PERIOD: f64 = 1.06;

thread_local! {
    /// Time of the last key press, click or IME event: the caret blink restarts there.
    static LAST_INPUT: Cell<f64> = const { Cell::new(0.0) };
    /// A focused field was drawn since the frame began: its caret blinks, so keep repainting.
    static CARET: Cell<bool> = const { Cell::new(false) };
}

pub fn reset_caret() {
    CARET.with(|c| c.set(false));
}

pub fn caret_animating() -> bool {
    CARET.with(|c| c.get())
}

pub struct EditOpts<'a> {
    pub font: F,
    pub password: bool,
    pub multiline: bool,
    pub placeholder: &'a str,
    pub text_color: Color32,
    pub caret_color: Color32,
    /// Multi-line only: a plain Enter is reported instead of inserting a newline.
    pub enter_sends: bool,
    /// Vertical scroll offset of a multi-line editor, in points.
    pub scroll: f32,
}

impl<'a> EditOpts<'a> {
    /// `text` is the colour of the text and, unless set otherwise, of the caret
    /// (CSS `caret-color: auto`).
    pub fn new(font: F, text: Color32) -> Self {
        Self { font, password: false, multiline: false, placeholder: "", text_color: text, caret_color: text, enter_sends: false, scroll: 0.0 }
    }

    pub fn multiline(mut self) -> Self {
        self.multiline = true;
        self
    }

    pub fn password(mut self, on: bool) -> Self {
        self.password = on;
        self
    }

    pub fn placeholder(mut self, text: &'a str) -> Self {
        self.placeholder = text;
        self
    }

    pub fn colors(mut self, text: Color32, caret: Color32) -> Self {
        self.text_color = text;
        self.caret_color = caret;
        self
    }
}

#[derive(Default, Clone, Copy, Debug)]
pub struct EditOut {
    pub changed: bool,
    pub focused: bool,
    /// Enter was pressed without Shift.
    pub enter: bool,
    /// Top of the caret's row, relative to the unscrolled content top.
    pub caret_row_top: f32,
    /// Height of one row.
    pub row_h: f32,
    /// Height of the whole text.
    pub text_h: f32,
}

/// Runs the editor on `buf`. `content` is the content box (inside padding and border); a
/// single-line editor is exactly one row tall. A disabled editor only paints.
#[allow(clippy::too_many_arguments)]
pub fn edit(ui: &mut Ui, pen: &Pen, id: Id, content: Rect, buf: &mut String, o: &EditOpts, preedit: &mut String, disabled: bool) -> EditOut {
    let line_h = text::metrics(o.font).height();
    let mut out = EditOut { row_h: line_h, ..Default::default() };
    if measuring() {
        out.text_h = if o.multiline { pen.wrapped_h(&shown_text(buf, o.password), o.font, Wrap::Pre(content.width()), Some(line_h)) } else { line_h };
        return out;
    }
    let cp = pen.clip(content);
    if disabled {
        out.text_h = cp.wrapped(&shown_text(buf, o.password), o.font, o.text_color, content.min, Wrap::Pre(content.width()), Some(line_h), Deco::default());
        if buf.is_empty() && !o.placeholder.is_empty() {
            cp.text_raw(o.placeholder, o.font, PLACEHOLDER_FG, content.min);
        }
        return out;
    }
    // The editor lives in a child UI clipped to the content box, shifted up by the scroll offset.
    let mut child = ui.new_child(
        UiBuilder::new()
            .max_rect(content.translate(egui::vec2(0.0, -o.scroll)))
            .id_salt(id)
            .layout(if o.multiline { Layout::top_down(Align::Min) } else { Layout::left_to_right(Align::Min) }),
    );
    child.set_clip_rect(pen.clip_rect().intersect(content));
    // egui's own text, selection and caret stay invisible: the text is painted below with the
    // exact engine. (A transparent override colour does not do that: `Color32::TRANSPARENT` is
    // `Color32::PLACEHOLDER`, which makes egui fall back to the normal text colour.)
    child.set_opacity(0.0);
    let font = o.font;
    let password = o.password;
    let multiline = o.multiline;
    let mut layouter = move |ui: &Ui, text: &str, wrap_width: f32| -> Arc<Galley> {
        let shown = shown_text(text, password);
        let format = egui::text::TextFormat { font_id: theme::egui_font(font), line_height: Some(line_h), ..Default::default() };
        let mut job = egui::text::LayoutJob::single_section(shown, format);
        job.wrap = if multiline { egui::text::TextWrapping::wrap_at_width(wrap_width) } else { egui::text::TextWrapping::no_max_width() };
        ui.fonts(|f| f.layout_job(job))
    };
    let mut te = if multiline { TextEdit::multiline(buf) } else { TextEdit::singleline(buf).desired_rows(1) };
    te = te.id(id).desired_width(content.width()).frame(false).margin(egui::Margin::same(0)).layouter(&mut layouter);
    if multiline && o.enter_sends {
        te = te.return_key(KeyboardShortcut::new(Modifiers::SHIFT, egui::Key::Enter));
    }
    let res = te.show(&mut child);
    let focused = ui.memory(|m| m.has_focus(id));
    if focused {
        CARET.with(|c| c.set(true));
    }
    let now = ui.input(|i| i.time);
    if res.response.gained_focus() {
        LAST_INPUT.with(|t| t.set(now));
    }
    // IME: the pre-edit text is inserted into the buffer as a selection; remember that.
    if focused {
        ui.input(|i| {
            for ev in &i.events {
                match ev {
                    egui::Event::Ime(egui::ImeEvent::Preedit(s)) => {
                        preedit.clear();
                        preedit.push_str(s);
                        LAST_INPUT.with(|t| t.set(now));
                    }
                    egui::Event::Ime(_) => preedit.clear(),
                    egui::Event::Key { pressed: true, repeat: false, .. }
                    | egui::Event::Text(_)
                    | egui::Event::Paste(_)
                    | egui::Event::PointerButton { pressed: true, .. } => LAST_INPUT.with(|t| t.set(now)),
                    _ => {}
                }
            }
        });
    } else {
        preedit.clear();
    }
    let galley = res.galley.clone();
    let gp = res.galley_pos;
    let s = pen.s();
    let px = pen.px();
    let caret_x = |row_text: &str, col: usize| text::text_width(&row_text.chars().take(col).collect::<String>(), font);
    let sel = if focused && preedit.is_empty() { res.cursor_range.filter(|r| !r.is_empty()).map(|r| r.sorted_cursors()) } else { None };
    for (ri, row) in galley.rows.iter().enumerate() {
        let txt = row_text(row);
        let top = gp.y + ri as f32 * line_h;
        let rx = gp.x;
        match sel {
            Some([a, b]) if ri >= a.rcursor.row && ri <= b.rcursor.row => {
                let left = if ri == a.rcursor.row { rx + caret_x(&txt, a.rcursor.column) } else { rx };
                let right = if ri == b.rcursor.row { rx + caret_x(&txt, b.rcursor.column) } else { gp.x + content.width() };
                let (l, r) = ((left * s).round() / s, (right * s).round() / s);
                cp.rect(rect(l, top, (r - l).max(0.0), line_h), SELECTION_BG);
                if !txt.is_empty() {
                    let sr = Rect::from_min_max(pos2(l, top), pos2(r, top + line_h));
                    let full = Rect::from_min_size(pos2(rx, top), egui::vec2(text::text_width(&txt, font), line_h));
                    cp.clip(sr).text_raw(&txt, font, Color32::WHITE, pos2(rx, top));
                    if l > rx {
                        cp.clip(Rect::from_min_max(full.min, pos2(l, full.bottom()))).text_raw(&txt, font, o.text_color, pos2(rx, top));
                    }
                    if r < full.right() {
                        cp.clip(Rect::from_min_max(pos2(r, top), full.max)).text_raw(&txt, font, o.text_color, pos2(rx, top));
                    }
                }
            }
            _ => {
                if !txt.is_empty() {
                    cp.text_raw(&txt, font, o.text_color, pos2(rx, top));
                }
            }
        }
    }
    if let Some(r) = res.cursor_range.as_ref() {
        let prow = r.primary.rcursor.row.min(galley.rows.len().saturating_sub(1));
        out.caret_row_top = prow as f32 * line_h;
    }
    if buf.is_empty() && !o.placeholder.is_empty() {
        cp.text_raw(o.placeholder, o.font, PLACEHOLDER_FG, content.min);
    }
    if focused && !preedit.is_empty() {
        if let Some(r) = res.cursor_range.as_ref().filter(|r| !r.is_empty()) {
            let [a, b] = r.sorted_cursors();
            if a.rcursor.row == b.rcursor.row {
                if let Some(row) = galley.rows.get(a.rcursor.row) {
                    let txt = row_text(row);
                    let x0 = gp.x + caret_x(&txt, a.rcursor.column);
                    let x1 = gp.x + caret_x(&txt, b.rcursor.column);
                    let top = gp.y + a.rcursor.row as f32 * line_h;
                    cp.rect(rect(x0, top + line_h - px, x1 - x0, px), o.text_color);
                }
            }
        }
    }
    if focused && ui.input(|i| i.focused) {
        let since = now - LAST_INPUT.with(|t| t.get());
        if since.rem_euclid(CARET_PERIOD) < CARET_PERIOD / 2.0 && o.caret_color.a() > 0 {
            if let Some(r) = res.cursor_range.as_ref() {
                let prow = r.primary.rcursor.row.min(galley.rows.len().saturating_sub(1));
                let txt = row_text(&galley.rows[prow]);
                let x = gp.x + caret_x(&txt, r.primary.rcursor.column);
                let x = (x * s).floor() / s;
                let (y0, y1) = if multiline { (gp.y + prow as f32 * line_h, gp.y + (prow + 1) as f32 * line_h) } else { (content.top(), content.bottom()) };
                if y1 > content.top() && y0 < content.bottom() {
                    cp.rect(rect(x, y0, px, y1 - y0), o.caret_color);
                }
            }
        }
    }
    out.focused = focused;
    out.changed = res.response.changed();
    let plain_enter = ui.input(|i| i.key_pressed(egui::Key::Enter) && !i.modifiers.shift && !i.modifiers.ctrl && !i.modifiers.alt);
    out.enter = if multiline { focused && o.enter_sends && plain_enter } else { res.response.lost_focus() && plain_enter };
    out.text_h = galley.size().y;
    out
}

fn shown_text(text: &str, password: bool) -> String {
    if password { "•".repeat(text.chars().count()) } else { text.to_owned() }
}

fn row_text(row: &egui::epaint::text::Row) -> String {
    row.glyphs.iter().map(|g| g.chr).collect::<String>().trim_end_matches(['\n', '\r']).to_owned()
}
