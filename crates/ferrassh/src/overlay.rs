//! The context menus (`ContextMenu.tsx`) and the tree drag ghost of `App.tsx`.

use eframe::egui::{Id, Rect, Sense, Ui};

use crate::app::App;
use crate::kit::{pos2, rect, Pen};
use crate::model::{self, Workspace};
use crate::text;
use crate::theme;

/// What a context-menu entry does.
#[derive(Clone)]
enum Pick {
    /// Connect, or disconnect every live tab, of a session.
    Toggle(String),
    /// Open the session's properties.
    Edit(String),
    /// Move a session to a folder (`None`: ungrouped).
    Move(String, Option<String>),
    /// New folder at the top level.
    AddFolder,
}

/// Keeps a menu of size `(w, h)` that opens at `(x, y)` inside the viewport (`clampMenu`).
fn clamp_menu(x: f32, y: f32, w: f32, h: f32, vw: f32, vh: f32) -> (f32, f32) {
    let pad = 8.0;
    let left = if x + w > vw - pad { (vw - w - pad).max(pad) } else { x.max(pad) };
    let top = if y + h > vh - pad { (vh - h - pad).max(pad) } else { y.max(pad) };
    (left, top)
}

pub fn draw(app: &mut App, ui: &mut Ui, pen: &Pen, screen: Rect) {
    app.ui.menu_rect = None;
    let items: Vec<(String, Pick)> = if let Some((_, _, sid)) = &app.m.ctx {
        let live = app.m.live_ids().contains(sid);
        let mut v = vec![(if live { "断开连接" } else { "连接" }.to_owned(), Pick::Toggle(sid.clone())), ("属性".to_owned(), Pick::Edit(sid.clone()))];
        if app.m.workspace == Workspace::Ops {
            v.push(("移到未分组".to_owned(), Pick::Move(sid.clone(), None)));
            let folders = app.m.kind_folders();
            for (f, _) in model::walk_folders(&folders, None, 0) {
                v.push((format!("移到 {}", model::folder_path(&app.m.folders, &f.id)), Pick::Move(sid.clone(), Some(f.id.clone()))));
            }
        }
        v
    } else if let Some(_) = &app.m.blank_ctx {
        vec![("新增分组".to_owned(), Pick::AddFolder)]
    } else {
        return;
    };
    let (mx, my) = app.m.ctx.as_ref().map(|c| (c.0, c.1)).or(app.m.blank_ctx).unwrap_or((0.0, 0.0));
    let f16 = theme::sans(16.0);
    let widest = items.iter().fold(0.0f32, |w, (label, _)| w.max(text::text_width(label, f16)));
    // Each entry is a block button with 12px side padding inside 6px padding and a 1px border;
    // `min-width: 168px`.
    let w = (widest + 38.0).max(168.0);
    let h = 14.0 + 33.0 * items.len() as f32;
    let (left, top) = clamp_menu(mx, my, w, h, screen.width(), screen.height());
    let r = rect(left, top, w, h);
    // Block clicks/drags on menu padding and borders from reaching widgets underneath.
    ui.interact(r, Id::new("ctx.box"), Sense::click_and_drag());
    pen.shadow(r, 8.0, 8.0, 24.0, 0.0, theme::black_a(0.4));
    pen.rbox(r, 8.0, pen.th.bg2, Some(pen.th.line));
    app.ui.menu_rect = Some(r);
    let mut pick = None;
    for (i, (label, _)) in items.iter().enumerate() {
        let b = rect(r.left() + 1.0 + 6.0, r.top() + 1.0 + 6.0 + 33.0 * i as f32, r.width() - 14.0, 33.0);
        let resp = ui.interact(b, Id::new("ctx.item").with(i), Sense::click_and_drag());
        if resp.hovered() {
            pen.rbox(b, 4.0, pen.th.bg3, None);
            ui.ctx().set_cursor_icon(eframe::egui::CursorIcon::PointingHand);
        }
        pen.text(label, f16, pen.th.fg, pos2(b.left() + 12.0, b.top() + 6.0));
        if resp.clicked() {
            pick = Some(items[i].1.clone());
        }
    }
    // A click anywhere else closes the menu (the app frame's own click handler).
    let outside = ui.input(|i| {
        i.events.iter().any(|ev| match ev {
            eframe::egui::Event::PointerButton { pressed: true, pos, .. } => !r.contains(*pos),
            eframe::egui::Event::Key { pressed: true, key: eframe::egui::Key::Escape, .. } => true,
            _ => false,
        })
    });
    if pick.is_none() && !outside {
        return;
    }
    app.m.ctx = None;
    app.m.blank_ctx = None;
    match pick {
        Some(Pick::Toggle(id)) => {
            if let Some(s) = app.m.session(&id).cloned() {
                app.toggle_session_conn(&s.id);
            }
        }
        Some(Pick::Edit(id)) => {
            if let Some(s) = app.m.session(&id).cloned() {
                app.open_edit_session(&s);
            }
        }
        Some(Pick::Move(id, folder)) => app.move_session(&id, folder.as_deref()),
        Some(Pick::AddFolder) => app.add_folder(None),
        None => {}
    }
}

/// `.tree-ghost`: "移动 <name>" following the pointer while a tree row is dragged.
pub fn ghost(app: &App, pen: &Pen) {
    let Some((x, y, label)) = &app.m.ghost else { return };
    let f12 = theme::sans(12.0);
    let text = format!("移动 {label}");
    let r = rect(x + 12.0, y + 12.0, text::text_width(&text, f12) + 20.0, theme::line_h(12.0) + 8.0);
    pen.shadow(r, 6.0, 6.0, 18.0, 0.0, theme::black_a(0.35));
    pen.rbox(r, 6.0, theme::alpha(theme::TEAL, 0.92), None);
    pen.text(&text, f12, theme::rgb(0x0b0f14), pos2(r.left() + 10.0, r.top() + 4.0));
}

/// Delayed hover tooltip for HTML `title="..."` attributes (~0.65s stationary hover).
pub fn tooltip(app: &mut App, ui: &Ui, pen: &Pen, screen: Rect) {
    const DELAY: f64 = 0.65;
    let pointer = ui.input(|i| i.pointer.hover_pos());
    let any_input = ui.input(|i| {
        i.events.iter().any(|ev| {
            matches!(
                ev,
                eframe::egui::Event::PointerButton { pressed: true, .. } | eframe::egui::Event::Key { pressed: true, .. }
            )
        })
    });
    if app.drag_moved || any_input || app.m.ctx.is_some() || app.m.blank_ctx.is_some() {
        app.ui.tip_id = None;
        return;
    }
    let Some((id, text)) = app.ui.tip_want.take() else {
        app.ui.tip_id = None;
        return;
    };
    let Some(pos) = pointer else {
        app.ui.tip_id = None;
        return;
    };
    let now = app.ui.now;
    if app.ui.tip_id != Some(id) || pos.distance(app.ui.tip_pos) > 4.0 {
        app.ui.tip_id = Some(id);
        app.ui.tip_since = now;
        app.ui.tip_pos = pos;
        ui.ctx().request_repaint_after(std::time::Duration::from_secs_f64(DELAY));
        return;
    }
    let elapsed = now - app.ui.tip_since;
    if elapsed < DELAY {
        ui.ctx().request_repaint_after(std::time::Duration::from_secs_f64((DELAY - elapsed).max(0.05)));
        return;
    }
    let f12 = theme::sans(12.0);
    let max_text_w = 320.0f32.min(screen.width() - 32.0);
    let lh = theme::line_h(12.0);
    let raw_w = text::text_width(&text, f12);
    let (tw, th_h) = if raw_w <= max_text_w {
        (raw_w, lh)
    } else {
        (max_text_w, pen.wrapped_h(&text, f12, text::Wrap::Width(max_text_w), Some(lh)).ceil())
    };
    let w = tw + 16.0;
    let h = th_h + 8.0;
    let (left, top) = clamp_menu(pos.x + 12.0, pos.y + 18.0, w, h, screen.width(), screen.height());
    let r = rect(left, top, w, h);
    pen.shadow(r, 4.0, 4.0, 12.0, 0.0, theme::black_a(0.4));
    pen.rbox(r, 4.0, pen.th.bg2, Some(pen.th.line));
    if raw_w <= max_text_w {
        pen.text(&text, f12, pen.th.fg, pos2(r.left() + 8.0, r.top() + 4.0));
    } else {
        pen.wrapped(&text, f12, pen.th.fg, pos2(r.left() + 8.0, r.top() + 4.0), text::Wrap::Width(max_text_w), Some(lh), text::Deco::default());
    }
}
