//! The window's own title bar (port of `Titlebar.tsx`): 32px, drag to move, window buttons.

use eframe::egui::{self, Id, Sense, Ui, ViewportCommand};

use crate::app::App;
use crate::icons::{self, Icon};
use crate::kit::{pos2, rect, Pen};
use crate::text;
use crate::theme::{self, white};

pub const H: f32 = 32.0;

pub fn draw(app: &mut App, ui: &Ui, pen: &Pen, x: f32, y: f32, w: f32) {
    let th = &pen.th;
    let ctx = ui.ctx();
    pen.rect(rect(x, y, w, H - 1.0), th.titlebar);
    pen.rect(rect(x, y + H - 1.0, w, 1.0), th.line);
    // The bar itself drags the window; a double click maximizes it. Its buttons are drawn
    // afterwards and win the hit test.
    let bg = ui.interact(rect(x, y, w, H), Id::new("titlebar.drag"), Sense::click_and_drag());
    let on_resize_edge = ctx.input(|i| {
        let s = i.screen_rect();
        !i.viewport().maximized.unwrap_or(false)
            && i.pointer.press_origin().is_some_and(|p| crate::app::window_resize_dir(s, p).is_some())
    });
    if !on_resize_edge && bg.drag_started_by(egui::PointerButton::Primary) {
        ctx.send_viewport_cmd(ViewportCommand::StartDrag);
    }
    if bg.double_clicked() {
        let max = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
        ctx.send_viewport_cmd(ViewportCommand::Maximized(!max));
    }
    if bg.dragged_by(egui::PointerButton::Primary) {
        ctx.set_cursor_icon(egui::CursorIcon::Grabbing);
    } else if bg.hovered() {
        ctx.set_cursor_icon(egui::CursorIcon::Grab);
    }

    // Home button: logo tile + name.
    // `font-weight: 650` resolves to Segoe UI Bold in the web view (measured text width 55.672).
    let strong = theme::bold(13.0);
    let home_w = 12.0 + 18.0 + 8.0 + text::text_width("FerraSSH", strong) + 10.0;
    let home = rect(x, y, home_w, H - 1.0);
    // `click_and_drag` prevents slightly moving while pressing a button from falling through to `titlebar.drag`.
    let hr = ui.interact(home, Id::new("titlebar.home"), Sense::click_and_drag());
    if hr.hovered() {
        pen.rect(home, white(0.06));
        ctx.set_cursor_icon(egui::CursorIcon::PointingHand);
        app.set_tip(Id::new("titlebar.home"), "回到主页面");
    }
    if hr.clicked() {
        app.go_home();
    }
    pen.rbox(rect(x + 12.0, y + 6.5, 18.0, 18.0), 4.0, th.acc, None);
    crate::widgets::label_centered(pen, "Fs", theme::black(9.0), theme::ON_ACC, rect(x + 12.0, y + 6.5, 18.0, 18.0));
    pen.text("FerraSSH", strong, th.fg, pos2(x + 38.0, y + 7.0));

    // 设置 / AI / 关于 / 更新.
    let enabled = app.m.gate == crate::model::Gate::App;
    let mut ax = x + home_w + 8.0;
    let items: [(&str, bool, bool); 4] = [("设置", app.m.show_set, enabled), ("AI", app.m.show_ai, enabled), ("关于", app.m.show_about, true), ("更新", false, true)];
    for (i, (label, on, usable)) in items.into_iter().enumerate() {
        let tw = text::text_width(label, theme::sans(12.0));
        let r = rect(ax, y + 3.5, tw + 20.0, 24.0);
        let id = Id::new("titlebar.action").with(i);
        let resp = ui.interact(r, id, Sense::click_and_drag());
        if resp.hovered() {
            if usable {
                pen.rbox(r, 4.0, white(0.08), None);
                ctx.set_cursor_icon(egui::CursorIcon::PointingHand);
            } else {
                ctx.set_cursor_icon(egui::CursorIcon::Default);
            }
        }
        if usable && resp.clicked() {
            match i {
                0 => app.on_settings_button(),
                1 => app.on_ai_button(),
                2 => app.on_about_button(),
                _ => app.check_update(),
            }
        }
        let base = if on { th.acc } else { th.fg };
        let color = crate::model::with_opacity(base, if usable { 1.0 } else { 0.35 });
        crate::widgets::label_centered(pen, label, theme::sans(12.0), color, r);
        ax += tw + 22.0;
    }

    // Window controls.
    let max = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
    let kinds = [Icon::WinMinimize, if max { Icon::WinRestore } else { Icon::WinMaximize }, Icon::WinClose];
    let tips = ["最小化", if max { "还原" } else { "最大化" }, "关闭"];
    let wx = x + w - 138.0;
    for (i, kind) in kinds.iter().enumerate() {
        let r = rect(wx + i as f32 * 46.0, y, 46.0, H - 1.0);
        let close = i == 2;
        let wid = Id::new("titlebar.win").with(i);
        let resp = ui.interact(r, wid, Sense::click_and_drag());
        let hovered = resp.hovered();
        let stroke = if close && hovered { egui::Color32::WHITE } else { th.fg };
        if hovered {
            pen.rect(r, if close { theme::CLOSE_HOVER } else { white(0.08) });
            ctx.set_cursor_icon(egui::CursorIcon::PointingHand);
            app.set_tip(wid, tips[i]);
        }
        if resp.clicked() {
            ctx.send_viewport_cmd(match i {
                0 => ViewportCommand::Minimized(true),
                1 => ViewportCommand::Maximized(!max),
                _ => ViewportCommand::Close,
            });
        }
        icons::draw(pen, *kind, icons::centered(pen, r, 10.0), stroke);
    }
}
