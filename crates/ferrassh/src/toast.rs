//! The toast at the bottom of the window (`toast.tsx`): a line of text that slides up, stays
//! 1.4 s and fades, sliding down.

use eframe::egui::{Rect, Ui};

use crate::app::App;
use crate::kit::{pos2, rect, Pen};
use crate::text;
use crate::theme;
use crate::widgets::ease;

/// Shown for this long (seconds); the slide in and out take 0.18 s each.
const HOLD: f64 = 1.4;
const SLIDE: f64 = 0.18;

pub fn show(app: &mut App, msg: &str) {
    let msg = msg.trim();
    if !msg.is_empty() {
        // Keep the toast in place if it is already fully visible (don't restart slide-in).
        let already_up = visible_since(app).map_or(false, |s| s >= SLIDE && s < HOLD);
        app.ui.toast = Some(msg.to_owned());
        app.ui.toast_at = if already_up { app.ui.now - SLIDE } else { app.ui.now };
    }
}

/// Whether the toast is still moving or visible.
fn visible_since(app: &App) -> Option<f64> {
    app.ui.toast.as_ref()?;
    let since = app.ui.now - app.ui.toast_at;
    (since < HOLD + SLIDE).then_some(since)
}

pub fn draw(app: &mut App, ui: &mut Ui, pen: &Pen, screen: Rect) {
    let _ = ui;
    let Some(since) = visible_since(app) else { return };
    app.anim = true;
    // Where the element is in its transition: 0 = hidden (12px lower), 1 = shown.
    let k = if since < HOLD {
        ease((since / SLIDE).clamp(0.0, 1.0) as f32)
    } else {
        1.0 - ease(((since - HOLD) / SLIDE).clamp(0.0, 1.0) as f32)
    };
    if k <= 0.0 {
        return;
    }
    let text = app.ui.toast.clone().unwrap_or_default();
    let f13 = theme::sans(13.0);
    let r = rect(screen.center().x - (text::text_width(&text, f13) + 34.0) / 2.0, screen.bottom() - 28.0 - 35.0 + 12.0 * (1.0 - k), text::text_width(&text, f13) + 34.0, 35.0);
    pen.rbox(r, 8.0, theme::alpha(theme::rgb(0x0c16_1c), 0.92 * k), Some(theme::alpha(pen.th.line, k)));
    pen.text(&text, f13, theme::alpha(pen.th.fg, k), pos2(r.left() + 17.0, r.top() + 9.0));
}
