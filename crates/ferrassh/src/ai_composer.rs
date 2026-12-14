//! The AI composer: the panel's auto-growing `textarea` (`.ai-composer textarea`).
//!
//! Like [`crate::edit`], egui's text editor does the editing (keys, clicks, selection, undo,
//! IME) while the text, selection, caret and pre-edit are painted by our own engine. The rows
//! come from our layout engine too (the browser's `pre-wrap` + `break-word` rules), through a
//! galley built here, and the line height is the style sheet's 1.5.

use std::sync::Arc;

use eframe::egui::{self, Color32, Id, KeyboardShortcut, Layout, Modifiers, Rect, Stroke, TextEdit, Ui, UiBuilder};
use eframe::egui::epaint::text::{Galley, Glyph, LayoutJob, Row, RowVisuals, TextFormat};

use crate::app::App;
use crate::kit::{pos2, rect, Pen};
use crate::scroller::{measuring, Scroller, Scroll};
use crate::text::{self, Deco, F};
use crate::theme;

/// `line-height: 1.5` at 13px.
pub const LINE_H: f32 = 19.5;
/// Padding of the field: top, right (room for the send button), bottom, left.
const PAD: (f32, f32, f32, f32) = (8.0, 36.0, 8.0, 10.0);
/// `min-height` / `max-height` of the field.
const MIN_H: f32 = 36.0;
const MAX_H: f32 = 132.0;
/// Caret colour (`caret-color: #3dcdc3`).
const CARET: Color32 = theme::TEAL;

pub struct ComposerOut {
    pub changed: bool,
    pub focused: bool,
    /// Enter was pressed without Shift, outside an IME composition.
    pub enter: bool,
}

/// Width of the text (content box) for a field `w` wide (border box), `scrolls` telling whether
/// the classic scrollbar takes 15px of it.
fn text_width(w: f32, scrolls: bool) -> f32 {
    w - 2.0 - PAD.1 - PAD.3 - if scrolls { crate::scroller::SCROLLBAR_W } else { 0.0 }
}

/// The laid-out rows of `text` in a field `w` wide.
fn laid(text: &str, f: F, w: f32, scrolls: bool) -> text::Laid {
    wrap(&text::shape(text, f), f, text_width(w, scrolls).max(0.0))
}

/// `fitComposer`: the height the style gives the field (`scrollHeight`, at least `min-height`, at
/// most `max-height`) and whether the text then scrolls; when `text` is empty also fits wrapped
/// multi-line placeholder text.
pub fn fit_with_placeholder(text: &str, placeholder: &str, f: F, w: f32) -> (f32, bool) {
    let sample = if text.is_empty() && !placeholder.is_empty() { placeholder } else { text };
    let rows = laid(sample, f, w, false).rows.len();
    let full = PAD.0 + PAD.2 + (LINE_H * rows as f32).ceil();
    if full > MAX_H {
        (MAX_H, true)
    } else {
        (full.max(MIN_H), false)
    }
}

/// Height of the scrollable content inside the field's padding box.
fn scroll_height(text: &str, f: F, w: f32) -> f32 {
    let rows = laid(text, f, w, true).rows.len();
    PAD.0 + PAD.2 + (LINE_H * rows as f32).ceil()
}

fn snap(v: f32, s: f32) -> f32 {
    (v * s).round() / s
}

// ---------------------------------------------------------------- line breaking (`white-space: pre-wrap`)

/// Line break classes of the characters that matter for a chat (a subset of what the reference
/// engine distinguishes; anything else counts as a letter).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Lb {
    Op,
    Cl,
    Qu,
    In,
    Id,
    Al,
    Nu,
    Pr,
    Po,
    Hy,
    Ba,
    Sy,
}

fn is_wide(c: char) -> bool {
    matches!(c as u32, 0x2e80..=0x9fff | 0xac00..=0xd7a3 | 0xf900..=0xfaff | 0x20000..=0x3ffff | 0x1f000..=0x1fbff)
}

fn lb_class(c: char) -> Lb {
    use Lb::*;
    match c as u32 {
        0x21 | 0x29 | 0x2c | 0x2e | 0x3a | 0x3b | 0x5d | 0x7d => Cl,
        0x22 | 0x27 | 0xa0 | 0xab | 0xbb | 0x2011 | 0x2018 | 0x2019 => Qu,
        0x28 | 0x5b | 0x7b | 0x201c | 0x3008 | 0x300a | 0x300c | 0x300e | 0x3014 | 0xff08 | 0xff3b | 0xff5b => Op,
        0x2d => Hy,
        0x2f => Sy,
        0x24 | 0x2b => Pr,
        0x25 => Po,
        // Hyphens, dashes and the question mark: a line may start after them.
        0x3f | 0x2010..=0x2014 => Ba,
        0x201d | 0x2026 | 0x3001 | 0x3002 | 0x3009 | 0x300b | 0x300d | 0x300f | 0x3015 | 0xfe10 | 0xff01 | 0xff09 | 0xff0c | 0xff0e | 0xff1a | 0xff1b | 0xff1f | 0xff3d | 0xff5d => In,
        _ if c.is_ascii_digit() => Nu,
        _ if is_wide(c) => Id,
        _ if c.is_numeric() => Nu,
        _ => Al,
    }
}

/// Whether a line may start before a character of class `b` that follows one of class `a`.
fn lb_pair(a: Lb, b: Lb) -> bool {
    use Lb::*;
    match a {
        Op | Pr | Sy => false,
        Cl | Po => matches!(b, Op | Id),
        Qu => b == Op,
        In => matches!(b, Op | Nu | Pr | Po | Al | Id),
        Id => matches!(b, Op | Nu | Pr | Al | Id),
        Al | Nu => b == Id,
        Hy => matches!(b, Op | Qu | Hy | Al | Id),
        Ba => matches!(b, Op | Nu | Pr | Po | Al | Id),
    }
}

/// The reference engine's rules for two printable ASCII characters: a line may start before an
/// opening bracket, after a hyphen or a question mark, and nowhere else.
fn ascii_pair(a: char, b: char, prev: Option<char>) -> bool {
    if matches!(b, '!' | ')' | ',' | '.' | '/' | ':' | ';' | '?' | ']' | '}') {
        return false;
    }
    if a == '-' {
        return b != '$' && (!b.is_ascii_digit() || prev.is_some_and(|p| p.is_ascii_alphanumeric()));
    }
    if a == '?' {
        return b != '"' && b != '\'';
    }
    let sticky = |c: char| matches!(c, '$' | '\'' | '(' | '/' | '0'..='9' | '<' | '@' | 'A'..='Z' | '[' | '^' | '_' | '`' | 'a'..='z' | '{' | '\x7f');
    !sticky(a) && matches!(b, '(' | '<' | '[' | '{')
}

/// Whether a line may start before glyph `i` (i > 0): after a run of spaces, or where the
/// characters around allow it. `prev`-sensitive rules see the character before that.
fn may_break_before(g: &[text::Glyph], i: usize) -> bool {
    let (a, b) = (g[i - 1], g[i]);
    let space = |c: char| matches!(c, ' ' | '\t');
    // Combining marks (no advance of their own) stay with their base.
    if (!space(b.ch) && b.adv < 0.5) || (!space(a.ch) && a.adv < 0.5) {
        return false;
    }
    if b.ch == '\n' || a.ch == '\n' || space(b.ch) {
        return false;
    }
    if space(a.ch) {
        return true;
    }
    let prev = if i >= 2 { Some(g[i - 2].ch) } else { None };
    if (0x21..=0x7f).contains(&(a.ch as u32)) && (0x21..=0x7f).contains(&(b.ch as u32)) {
        return ascii_pair(a.ch, b.ch, prev);
    }
    let (ca, cb) = (lb_class(a.ch), lb_class(b.ch));
    // A dash or hyphen at the very start of the text keeps a following letter on its line.
    if i == 1 && ca == Lb::Ba && cb == Lb::Al {
        return false;
    }
    lb_pair(ca, cb)
}

fn q64(v: f32) -> f32 {
    (v * 64.0 + 1e-4).floor() / 64.0
}

/// Breaks `glyphs` into rows the way the browser lays out `white-space: pre-wrap` text with
/// `word-break: break-word` in a box `width` wide: at the last break opportunity that keeps the
/// row within the width, or (none since the row's start) after the last character that fits.
/// Spaces that run past the edge hang at the end of their row.
pub fn wrap(glyphs: &[text::Glyph], f: F, width: f32) -> text::Laid {
    let strut = text::metrics;
    let space = |c: char| matches!(c, ' ' | '\t');
    let mut rows: Vec<text::Row> = Vec::new();
    let (mut start, mut pen, mut opp, mut i) = (0usize, 0.0f32, None::<usize>, 0usize);
    // End of the last character that is not a hanging space (a break opportunity behind it is too late).
    let mut solid_end = 0.0f32;
    let mut xs: Vec<f32> = Vec::new();
    let row = |start: usize, end: usize, xs: Vec<f32>, newline: bool| text::Row {
        width: match xs.last() {
            Some(x) if end > start => x + glyphs[end - 1].adv,
            _ => 0.0,
        },
        start,
        end,
        xs,
        asc: glyphs[start..end].iter().fold(strut(f).asc, |m, g| m.max(g.asc)),
        desc: glyphs[start..end].iter().fold(strut(f).desc, |m, g| m.max(g.desc)),
        newline,
    };
    while i < glyphs.len() {
        let g = glyphs[i];
        if g.ch == '\n' {
            xs.push(pen);
            rows.push(row(start, i + 1, std::mem::take(&mut xs), true));
            i += 1;
            (start, pen, opp, solid_end) = (i, 0.0, None, 0.0);
            continue;
        }
        if i > start {
            if may_break_before(glyphs, i) && solid_end <= width + 0.01 {
                opp = Some(i);
            }
            if !space(g.ch) && pen + g.adv > width + 0.01 {
                let cut = opp.unwrap_or(i.max(start + 1));
                if cut <= i {
                    let end = cut;
                    let keep = std::mem::take(&mut xs)[..end - start].to_vec();
                    rows.push(row(start, end, keep, false));
                    i = end;
                    (start, pen, opp, solid_end) = (end, 0.0, None, 0.0);
                    continue;
                }
            }
        }
        xs.push(pen);
        if !space(g.ch) {
            solid_end = pen + g.adv;
        }
        pen = q64(pen + g.adv);
        i += 1;
    }
    rows.push(row(start, glyphs.len(), std::mem::take(&mut xs), false));
    text::Laid { glyphs: glyphs.to_vec(), rows }
}

/// The galley egui's editor navigates in: our rows, one glyph per character.
fn galley(ui: &Ui, text: &str, f: F, width: f32) -> Arc<Galley> {
    let laid = wrap(&text::shape(text, f), f, width.max(0.0));
    let m = text::metrics(f);
    let s = ui.ctx().pixels_per_point();
    let mut rows = Vec::with_capacity(laid.rows.len());
    let (mut y, mut widest) = (0.0, 0.0f32);
    for r in &laid.rows {
        let baseline = snap(y + (LINE_H - m.height()) / 2.0 + m.asc, s);
        let mut glyphs = Vec::with_capacity(r.end - r.start);
        for (k, &x) in r.xs.iter().enumerate() {
            let g = &laid.glyphs[r.start + k];
            glyphs.push(Glyph {
                chr: g.ch,
                pos: pos2(x, baseline),
                advance_width: g.adv,
                line_height: LINE_H,
                font_ascent: m.asc,
                font_height: m.height(),
                font_impl_ascent: m.asc,
                font_impl_height: m.height(),
                uv_rect: Default::default(),
                section_index: 0,
            });
        }
        widest = widest.max(r.width);
        rows.push(Row {
            section_index_at_start: 0,
            glyphs,
            rect: Rect::from_min_max(pos2(0.0, y), pos2(r.width, y + LINE_H)),
            visuals: RowVisuals::default(),
            ends_with_newline: r.newline,
        });
        y += LINE_H;
    }
    let job = LayoutJob::single_section(text.to_owned(), TextFormat { font_id: theme::egui_font(f), line_height: Some(LINE_H), ..Default::default() });
    Arc::new(Galley {
        job: Arc::new(job),
        rows,
        elided: false,
        rect: Rect::from_min_max(pos2(0.0, 0.0), pos2(widest, y)),
        mesh_bounds: Rect::NOTHING,
        num_vertices: 0,
        num_indices: 0,
        pixels_per_point: s,
    })
}

/// The field with border box `r`. `scroll` is the vertical scroll offset of its text (only used
/// when the text is taller than `max-height`). A disabled field only paints.
#[allow(clippy::too_many_arguments)]
pub fn composer(app: &mut App, ui: &mut Ui, pen: &Pen, id: Id, r: Rect, buf: &mut String, placeholder: &str, disabled: bool, scroll: &mut Scroll) -> ComposerOut {
    let f = theme::sans(13.0);
    let th = &pen.th;
    let s = pen.s();
    let px = pen.px();
    let mut out = ComposerOut { changed: false, focused: false, enter: false };
    let (h, scrolls) = fit_with_placeholder(buf, placeholder, f, r.width());
    let r = rect(r.left(), r.bottom() - h, r.width(), h);
    if measuring() {
        return out;
    }
    // `opacity: 0.55` covers the whole field of a disabled textarea.
    let op = |c: Color32| if disabled { theme::scaled(c, 0.55) } else { c };
    // Focus ring: `outline: 1px solid color-mix(in srgb, var(--acc) 55%, var(--line))` just outside.
    let focused = !disabled && ui.memory(|m| m.has_focus(id));
    if focused {
        pen.rbox(r.expand(px), 9.0, theme::mix(th.acc, 0.55, th.line), None);
    }
    pen.rbox(r, 8.0, op(th.bg), Some(op(th.line)));
    let inner = rect(r.left() + px, r.top() + px, r.width() - 2.0 * px, r.height() - 2.0 * px);
    let content = rect(inner.left() + PAD.3, inner.top() + PAD.0, text_width(r.width(), scrolls), inner.height() - PAD.0 - PAD.2);
    // CSS `<textarea>` clips its content at the padding box (minus any scrollbar), not the content box.
    let pad_clip = rect(inner.left(), inner.top(), inner.width() - if scrolls { crate::scroller::SCROLLBAR_W } else { 0.0 }, inner.height());
    let cp = pen.clip(pad_clip);
    let caret_color = if disabled { Color32::TRANSPARENT } else { CARET };
    let mut pre = app.take_preedit(id);
    if disabled {
        let laid = laid(buf, f, r.width(), scrolls);
        paint_rows(&cp, &laid, f, content.left(), content.top() - scroll.offset, op(th.fg));
        if buf.is_empty() {
            let pl = wrap(&text::shape(placeholder, f), f, content.width());
            paint_rows(&cp, &pl, f, content.left(), content.top(), op(crate::edit::PLACEHOLDER_FG));
        }
        if scrolls {
            scrollbar(ui, pen, id, inner, scroll_height(buf, f, r.width()), scroll);
        }
        app.put_preedit(id, pre);
        return out;
    }
    let mut child = ui.new_child(
        UiBuilder::new()
            .max_rect(content.translate(egui::vec2(0.0, -scroll.offset)))
            .id_salt(id)
            .layout(Layout::top_down(egui::Align::Min)),
    );
    child.set_clip_rect(pen.clip_rect().intersect(content));
    child.set_opacity(0.0);
    {
        let v = child.visuals_mut();
        v.override_text_color = Some(Color32::TRANSPARENT);
        v.selection.bg_fill = Color32::TRANSPARENT;
        v.selection.stroke = Stroke::new(1.0_f32, Color32::TRANSPARENT);
        v.text_cursor.stroke = Stroke::new(1.0_f32, Color32::TRANSPARENT);
    }
    let width = content.width();
    let mut layouter = move |ui: &Ui, text: &str, _wrap_width: f32| -> Arc<Galley> { galley(ui, text, f, width) };
    let mut te = TextEdit::multiline(buf).id(id).desired_width(content.width()).frame(false).margin(egui::Margin::same(0)).layouter(&mut layouter);
    te = te.return_key(KeyboardShortcut::new(Modifiers::SHIFT, egui::Key::Enter));
    let res = te.show(&mut child);
    out.focused = ui.memory(|m| m.has_focus(id));
    let now = ui.input(|i| i.time);
    if out.focused {
        // The caret blinks: keep repainting.
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(16));
        ui.input(|i| {
            for ev in &i.events {
                match ev {
                    egui::Event::Ime(egui::ImeEvent::Preedit(t)) => {
                        pre.clear();
                        pre.push_str(t);
                        note_input(now);
                    }
                    egui::Event::Ime(_) => pre.clear(),
                    egui::Event::Key { pressed: true, repeat: false, .. } | egui::Event::Text(_) | egui::Event::Paste(_) | egui::Event::PointerButton { pressed: true, .. } => note_input(now),
                    _ => {}
                }
            }
        });
    } else {
        pre.clear();
    }
    let laid = laid(buf, f, r.width(), scrolls);
    let m = text::metrics(f);
    let gp = pos2(content.left(), content.top() - scroll.offset);
    let sel = if out.focused && pre.is_empty() { res.cursor_range.filter(|r| !r.is_empty()).map(|r| r.sorted_cursors()) } else { None };
    let composing = out.focused && !pre.is_empty();
    if let Some(r) = res.cursor_range.as_ref() {
        let prow = r.primary.rcursor.row.min(laid.rows.len().saturating_sub(1));
        // Keep the caret's row in view.
        let (top, bottom) = (prow as f32 * LINE_H, (prow + 1) as f32 * LINE_H);
        if top < scroll.offset {
            scroll.offset = top;
        }
        if bottom > scroll.offset + content.height() {
            scroll.offset = bottom - content.height();
        }
    }
    for (ri, row) in laid.rows.iter().enumerate() {
        let top = gp.y + ri as f32 * LINE_H;
        let row_x = |col: usize| row.xs.get(col).copied().unwrap_or(row.width);
        match sel {
            Some([a, b]) if ri >= a.rcursor.row && ri <= b.rcursor.row => {
                let left = if ri == a.rcursor.row { gp.x + row_x(a.rcursor.column) } else { gp.x };
                let right = if ri == b.rcursor.row { gp.x + row_x(b.rcursor.column) } else { content.right() };
                let (l, r2) = ((left * s).round() / s, (right * s).round() / s);
                cp.rect(rect(l, top, (r2 - l).max(0.0), LINE_H), crate::edit::SELECTION_BG);
                if row.start < row.end {
                    let sr = Rect::from_min_max(pos2(l, top), pos2(r2, top + LINE_H));
                    let full = Rect::from_min_size(pos2(gp.x, top), egui::vec2(row.width, LINE_H));
                    paint_row(&cp.clip(sr), &laid, ri, f, gp.x, top, Color32::WHITE);
                    if l > gp.x {
                        paint_row(&cp.clip(Rect::from_min_max(full.min, pos2(l, full.bottom()))), &laid, ri, f, gp.x, top, th.fg);
                    }
                    if r2 < full.right() {
                        paint_row(&cp.clip(Rect::from_min_max(pos2(r2, top), full.max)), &laid, ri, f, gp.x, top, th.fg);
                    }
                }
            }
            _ => paint_row(&cp, &laid, ri, f, gp.x, top, th.fg),
        }
    }
    if buf.is_empty() {
        let pl = wrap(&text::shape(placeholder, f), f, content.width());
        paint_rows(&cp, &pl, f, gp.x, gp.y, crate::edit::PLACEHOLDER_FG);
    }
    // The pre-edit text is underlined.
    if composing {
        if let Some(r) = res.cursor_range.as_ref().filter(|r| !r.is_empty()) {
            let [a, b] = r.sorted_cursors();
            if a.rcursor.row == b.rcursor.row {
                if let Some(row) = laid.rows.get(a.rcursor.row) {
                    let x0 = gp.x + row.xs.get(a.rcursor.column).copied().unwrap_or(row.width);
                    let x1 = gp.x + row.xs.get(b.rcursor.column).copied().unwrap_or(row.width);
                    let top = gp.y + a.rcursor.row as f32 * LINE_H;
                    cp.rect(rect(x0, top + LINE_H - px, x1 - x0, px), th.fg);
                }
            }
        }
    }
    if out.focused && ui.input(|i| i.focused) && pre.is_empty() {
        let since = now - last_input();
        if since.rem_euclid(CARET_PERIOD) < CARET_PERIOD / 2.0 {
            if let Some(r) = res.cursor_range.as_ref() {
                let prow = r.primary.rcursor.row.min(laid.rows.len().saturating_sub(1));
                if let Some(row) = laid.rows.get(prow) {
                    let x = (gp.x + row.xs.get(r.primary.rcursor.column).copied().unwrap_or(row.width)) * s;
                    let baseline = snap(gp.y + prow as f32 * LINE_H + (LINE_H - m.height()) / 2.0 + m.asc, s);
                    let (y0, y1) = (baseline - m.asc, baseline + m.desc);
                    if y1 > content.top() && y0 < content.bottom() {
                        cp.rect(rect(x.floor() / s, y0, px, y1 - y0), caret_color);
                    }
                }
            }
        }
    }
    if scrolls {
        scrollbar(ui, pen, id, inner, scroll_height(buf, f, r.width()), scroll);
    }
    app.put_preedit(id, pre);
    out.changed = res.response.changed();
    let plain_enter = ui.input(|i| i.key_pressed(egui::Key::Enter) && !i.modifiers.shift && !i.modifiers.ctrl && !i.modifiers.alt);
    out.enter = out.focused && !composing && plain_enter;
    out
}

fn paint_row(pen: &Pen, laid: &text::Laid, row: usize, f: F, x: f32, top: f32, color: Color32) {
    text::paint_block(&pen.ctx, &pen.p, f, laid, row..row + 1, color, pos2(x, top), Some(LINE_H), Deco::default());
}

/// Paints laid rows with their first line box at (`x`, `y`); returns the height.
fn paint_rows(pen: &Pen, laid: &text::Laid, f: F, x: f32, y: f32, color: Color32) -> f32 {
    text::paint_block(&pen.ctx, &pen.p, f, laid, 0..laid.rows.len(), color, pos2(x, y), Some(LINE_H), Deco::default())
}

/// The classic scrollbar of a scrolling textarea, inside its padding box.
fn scrollbar(ui: &Ui, pen: &Pen, id: Id, inner: Rect, content_h: f32, scroll: &mut Scroll) {
    let sc = Scroller::begin(scroll, id.with("sb"), inner, content_h);
    sc.end(ui, pen);
}

thread_local! {
    /// Time of the last key press, click or IME event: the caret blink restarts there.
    static LAST_INPUT: std::cell::Cell<f64> = const { std::cell::Cell::new(0.0) };
}

/// The caret is shown for half of this period, then hidden.
const CARET_PERIOD: f64 = 1.06;

fn note_input(now: f64) {
    LAST_INPUT.with(|t| t.set(now));
}

fn last_input() -> f64 {
    LAST_INPUT.with(|t| t.get())
}
