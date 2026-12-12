//! The main area (port of `<main>` in `App.tsx`): the tab bar and the stage under it.

use eframe::egui::{self, Id, Rect, Sense, Ui};

use crate::app::App;
use crate::kit::{pos2, rect, Pen};
use crate::model::{self, Model, Side, Workspace};
use crate::text;
use crate::theme;

/// `liveTabLabel`: the saved session's name, with `#n` when it has several tabs.
pub fn live_tab_label(m: &Model, tab_id: &str) -> String {
    let Some(t) = m.tab(tab_id) else { return String::new() };
    let Some(sid) = t.saved_id.as_deref() else { return t.label.clone() };
    let Some(s) = m.session(sid) else { return t.label.clone() };
    let siblings: Vec<&str> = m.tabs.iter().filter(|x| x.saved_id.as_deref() == Some(sid)).map(|x| x.id.as_str()).collect();
    let n = siblings.iter().position(|x| *x == tab_id).map_or(0, |i| i + 1);
    let base = model::tab_label(&s.name, &s.notes, &s.host, 1);
    if siblings.len() > 1 {
        format!("{base} #{n}")
    } else {
        base
    }
}

/// Draws `<main>` in `main` and returns the rect of the stage under the tab bar.
pub fn draw(app: &mut App, ui: &mut Ui, pen: &Pen, main: Rect) -> Rect {
    let th = &pen.th;
    let f16 = theme::sans(16.0);
    // ---- tab bar
    pen.rect(rect(main.left(), main.top(), main.width(), 41.0), th.bg2);
    pen.rect(rect(main.left(), main.top() + 41.0, main.width(), 1.0), th.line);
    let current = app.m.current_id().map(|c| c.to_owned());
    let side_labels = [("终端", Side::Term), ("SFTP", Side::Sftp), ("监控", Side::Monitor)];
    let has_actions = current.is_some();
    let actions_w = 10.0 + 1.0 + side_labels.iter().map(|(l, _)| 24.0 + text::text_width(l, f16)).sum::<f32>() + 8.0;
    let strip_w = main.width() - 12.0 - if has_actions { 6.0 + actions_w } else { 0.0 };
    let strip = rect(main.left() + 6.0, main.top(), strip_w.max(0.0), 41.0);

    let xw = text::text_width("×", f16);
    let labels: Vec<String> = app.m.tabs.iter().map(|t| live_tab_label(&app.m, &t.id)).collect();
    let widths: Vec<f32> = labels.iter().map(|l| 24.0 + text::text_width(l, f16) + 8.0 + xw).collect();
    let total: f32 = widths.iter().sum::<f32>() + 4.0 * widths.len().saturating_sub(1) as f32;
    let max_scroll = (total - strip.width()).max(0.0);
    let pinned = app.m.tabs.iter().position(|t| Some(&t.id) == current.as_ref()).map_or(0.0, |ci| widths[..ci].iter().sum::<f32>() + 4.0 * ci as f32).min(max_scroll);
    let key = format!("{}\u{0}{}\u{0}{}", current.clone().unwrap_or_default(), app.m.tabs.len(), strip.width());
    if app.ui.tab_key != key {
        app.ui.tab_key = key;
        app.ui.tab_scroll = pinned;
    }
    if max_scroll > 0.0 && !crate::scroller::measuring() && !app.body_occluded() && ui.rect_contains_pointer(strip) {
        let mut delta = 0.0;
        ui.input(|i| {
            for ev in &i.events {
                if let egui::Event::MouseWheel { unit, delta: d, .. } = ev {
                    let (dx, dy) = match unit {
                        egui::MouseWheelUnit::Line => (d.x * crate::scroller::WHEEL_LINE, d.y * crate::scroller::WHEEL_LINE),
                        egui::MouseWheelUnit::Point => (d.x, d.y),
                        egui::MouseWheelUnit::Page => (d.x * strip.width(), d.y * strip.width()),
                    };
                    delta += if dx != 0.0 { dx } else { dy };
                }
            }
        });
        // In egui wheel-down is negative delta.y, which scrolls right (`scrollLeft += domDeltaY`).
        app.ui.tab_scroll = (app.ui.tab_scroll - delta).clamp(0.0, max_scroll);
    }
    let scroll = app.ui.tab_scroll;
    {
        let mut sui = crate::kit::child(ui, strip, "shell.tabs");
        let spen = pen.clip(strip);
        let mut x = strip.left() - scroll;
        let ids: Vec<String> = app.m.tabs.iter().map(|t| t.id.clone()).collect();
        let (mut close, mut activate) = (None, None);
        for (i, tid) in ids.iter().enumerate() {
            let w = widths[i];
            let r = rect(x, main.top(), w, 41.0);
            let id = Id::new("shell.tab").with(i);
            let resp = sui.interact(r, id, Sense::click());
            let on = Some(tid.as_str()) == current.as_deref();
            let op = if on { 1.0 } else { 0.7 };
            let x_rect = rect(r.right() - 12.0 - xw, r.top(), xw, 41.0);
            let xr = sui.interact(x_rect, Id::new("shell.tabx").with(i), Sense::click());
            if (resp.hovered() || xr.hovered()) && !app.body_occluded() {
                sui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
            spen.text(&labels[i], f16, model::with_opacity(th.fg, op), pos2(r.left() + 12.0, r.top() + 10.0));
            spen.text("×", f16, model::with_opacity(th.fg, op * 0.5), pos2(x_rect.left(), r.top() + 10.0));
            if on {
                spen.rect(rect(r.left(), r.top() + 39.0, w, 2.0), th.acc);
            }
            if xr.clicked() {
                close = Some(tid.clone());
            } else if resp.clicked() {
                app.m.cluster_overview = false;
                app.m.inspected_id = None;
                if !on {
                    activate = Some(tid.clone());
                }
            }
            x += w + 4.0;
        }
        drop(sui);
        if let Some(c) = close {
            app.close_tabs(&[c]);
        }
        if let Some(a) = activate {
            app.m.active = Some(a);
            app.m.err.clear();
        }
    }
    if let Some(cid) = current.as_deref() {
        let ax = strip.right() + 6.0;
        pen.vline(ax, main.top(), main.top() + 41.0, th.line);
        let mut x = ax + 1.0 + 10.0;
        for (i, (label, side)) in side_labels.iter().enumerate() {
            let w = 24.0 + text::text_width(label, f16);
            let r = rect(x, main.top(), w, 41.0);
            let resp = ui.interact(r, Id::new("shell.side").with(i), Sense::click());
            if resp.hovered() && !app.body_occluded() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
            let on = app.m.side == *side;
            pen.text(label, f16, model::with_opacity(th.fg, if on { 1.0 } else { 0.7 }), pos2(r.left() + 12.0, r.top() + 10.0));
            if on {
                pen.rect(rect(r.left(), r.top() + 39.0, w, 2.0), th.acc);
            }
            if resp.clicked() {
                app.m.side = *side;
                app.m.side_nonce += 1;
            }
            x += w + 4.0;
        }
        let _ = cid;
    }

    // The AI docks of all tabs live as long as the AI is on, shown or not.
    crate::ai_panel::tick(app, ui.ctx());

    // ---- banners and stage
    let mut y = main.top() + 42.0;
    if !app.m.err.is_empty() {
        let err = app.m.err.clone();
        y += banner(pen, main, y, &err);
    }
    let stage = rect(main.left(), y, main.width(), (main.bottom() - y).max(0.0));
    let cluster_view = app.m.workspace == Workspace::Cluster && app.m.cluster_overview && app.m.current_project().is_some();
    if cluster_view {
        crate::cluster::draw_overview(app, ui, pen, stage);
    } else if app.m.tabs.is_empty() && !(app.m.workspace == Workspace::Cluster && app.m.current_project().is_some()) {
        let msg = if app.m.workspace == Workspace::Cluster { "新建或选择一个项目，然后添加节点。" } else { "点会话上的连接图标或双击会话即可连接。" };
        let h = theme::line_h(16.0);
        let w = text::text_width(msg, f16);
        pen.text(msg, f16, th.muted, pos2(stage.center().x - w / 2.0, stage.center().y - h / 2.0));
    } else if let Some(cid) = current.clone() {
        match app.m.side {
            // `.term-stage.with-ai`: the terminal takes the rest, the AI dock its own width.
            Side::Term => {
                let ai_on = app.m.ai_on;
                let ai_w = if ai_on { app.m.ai_dock_w } else { 0.0 };
                let term_box = rect(stage.left(), stage.top(), (stage.width() - ai_w).max(0.0), stage.height());
                let closed = app.m.tab(&cid).and_then(|t| t.closed.clone());
                let closed_h = closed.as_deref().map_or(0.0, |m| banner_h(pen, term_box.width(), m));
                let term = rect(term_box.left(), term_box.top(), term_box.width(), (term_box.height() - closed_h).max(0.0));
                crate::terminal::draw(app, ui, pen, term, &cid);
                if let Some(msg) = closed {
                    banner(pen, term_box, term_box.bottom() - closed_h, &msg);
                }
                if ai_on {
                    crate::ai_panel::draw(app, ui, pen, rect(term_box.right(), stage.top(), ai_w, stage.height()), &cid);
                }
            }
            Side::Sftp => crate::sftp::draw(app, ui, pen, stage, &cid),
            Side::Monitor => crate::monitor::draw(app, ui, pen, stage, &cid),
        }
    }
    stage
}

fn banner_h(pen: &Pen, w: f32, msg: &str) -> f32 {
    let f = theme::sans(16.0);
    let inner = (w - 20.0).max(1.0);
    pen.wrapped_h(msg, f, text::Wrap::Width(inner), None).ceil() + 16.0
}

/// `.banner`: a wrapped error box across the main area.
fn banner(pen: &Pen, main: Rect, y: f32, msg: &str) -> f32 {
    let f = theme::sans(16.0);
    let h = banner_h(pen, main.width(), msg);
    pen.rbox(rect(main.left(), y, main.width(), h), 6.0, theme::ERROR_BG, None);
    pen.wrapped(msg, f, pen.th.danger, pos2(main.left() + 10.0, y + 8.0), text::Wrap::Width((main.width() - 20.0).max(1.0)), None, text::Deco::default());
    h
}
