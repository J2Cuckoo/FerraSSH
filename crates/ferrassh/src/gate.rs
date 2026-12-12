//! The gate screens (lock / first run), the "unofficial build" screen and the page loading
//! overlay (ports of the gate card in `App.tsx`, `SealFail.tsx` and `Loading.tsx`).

use eframe::egui::{self, Id, Rect, Sense, Ui, ViewportCommand};

use crate::app::App;
use crate::edit::EditOpts;
use crate::kit::{pos2, rect, Pen};
use crate::model::{with_opacity, Gate};
use crate::text;
use crate::theme::{self, alpha};
use crate::widgets::{label_centered, spinner, Btn};

/// The lock / setup gate filling `area` (below the title bar).
pub fn draw(app: &mut App, ui: &mut Ui, pen: &Pen, area: Rect) {
    let th = &pen.th;
    pen.radial(area, area.left() + area.width() * 0.2, area.top(), 1200.0, 600.0, th.gate_glow, th.bg, 1.0);
    let setup = app.m.gate == Gate::Setup;
    let f16 = theme::sans(16.0);
    let (h22, h16, h13) = (theme::line_h(22.0), theme::line_h(16.0), theme::line_h(13.0));
    let brand_h = h22 + 32.0 + h16;
    let label_h = h13 + 6.0 + 35.0;
    let mut form_h = label_h + 10.0 + 36.0 + 10.0 + (h16 + 32.0);
    if setup {
        form_h += 10.0 + label_h;
    }
    let f13 = theme::sans(13.0);
    let err_h = if app.m.err.is_empty() {
        0.0
    } else {
        pen.wrapped_h(&app.m.err, f13, crate::text::Wrap::Width(342.0), Some(h13)).ceil() + 16.0
    };
    if !app.m.err.is_empty() {
        form_h += 10.0 + err_h;
    }
    let ch = 2.0 + 56.0 + brand_h + 10.0 + form_h;
    let card = rect(area.center().x - 210.0, area.center().y - ch / 2.0, 420.0, ch);
    pen.rbox(card, 14.0, th.bg2, Some(th.line));
    let x0 = card.left() + 29.0;
    let iw = 362.0;
    let mut y = card.top() + 29.0;

    // Brand: logo tile, name, tag line.
    pen.rbox(rect(x0, y, 42.0, 42.0), 10.0, th.acc, None);
    label_centered(pen, "Fs", theme::black(16.0), theme::ON_ACC, rect(x0, y, 42.0, 42.0));
    pen.text("FerraSSH", theme::bold(22.0), th.fg, pos2(x0 + 54.0, y));
    pen.text("主密码保护的 SSH / SFTP 工作站", f16, th.muted, pos2(x0 + 54.0, y + h22 + 16.0));
    y += brand_h + 10.0;

    // Form.
    let f13 = theme::sans(13.0);
    let focus_first = !app.ui.gate_focused;
    let mut fields = vec![(Id::new("gate.pw"), "主密码")];
    if setup {
        fields.push((Id::new("gate.pw2"), "确认主密码"));
    }
    for (i, (id, label)) in fields.iter().enumerate() {
        pen.text(label, f13, th.muted, pos2(x0, y));
        let r = rect(x0, y + h13 + 6.0, iw, 35.0);
        pen.rbox(r, 6.0, th.bg, Some(th.line));
        let opts = EditOpts::new(f13, th.muted).password(true);
        let mut pre = app.take_preedit(*id);
        let out = if i == 0 {
            crate::edit::edit(ui, pen, *id, rect(r.left() + 11.0, r.top() + 9.0, iw - 22.0, h13), &mut app.m.pw, &opts, &mut pre, app.m.unlocking)
        } else {
            crate::edit::edit(ui, pen, *id, rect(r.left() + 11.0, r.top() + 9.0, iw - 22.0, h13), &mut app.m.pw2, &opts, &mut pre, app.m.unlocking)
        };
        app.put_preedit(*id, pre);
        if focus_first && i == 0 {
            ui.ctx().memory_mut(|m| m.request_focus(*id));
        }
        if out.enter {
            app.unlock();
        }
        y += h13 + 6.0 + 35.0 + 10.0;
    }
    app.ui.gate_focused = true;
    if !app.m.err.is_empty() {
        let e = rect(x0, y, iw, err_h);
        pen.rbox(e, 6.0, theme::ERROR_BG, None);
        let err = app.m.err.clone();
        pen.wrapped(&err, f13, th.danger, pos2(x0 + 10.0, y + 8.0), crate::text::Wrap::Width(iw - 20.0), Some(h13), text::Deco::default());
        y += err_h + 10.0;
    }
    let b = rect(x0, y, iw, 36.0);
    let busy = app.m.unlocking;
    let label = if busy { if setup { "正在创建…" } else { "正在解锁…" } } else if setup { "创建保险库" } else { "解锁" };
    let resp = if busy {
        // `.btn-wait:disabled`: spinner, gap, text — the whole button at 75% opacity.
        let resp = ui.interact(b, Id::new("gate.submit"), Sense::hover());
        if resp.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Progress);
        }
        let op = |c: eframe::egui::Color32| with_opacity(c, 0.75);
        let font = theme::bold(16.0);
        let tw = text::text_width(label, font);
        let left = b.left() + (b.width() - (16.0 + 8.0 + tw)) / 2.0;
        pen.rbox(b, 6.0, op(th.acc), None);
        spinner(pen, pos2(left + 8.0, b.top() + 18.0), 16.0, false);
        pen.text(label, font, op(theme::ON_ACC), pos2(left + 24.0, b.top() + (36.0 - theme::line_h(16.0)) / 2.0));
        app.anim = true;
        resp
    } else {
        crate::widgets::button(ui, pen, Id::new("gate.submit"), b, &Btn::new(label).primary())
    };
    if resp.clicked() && !busy {
        app.unlock();
    }
    y += 36.0 + 10.0;
    pen.text("连接从容，如在本地。", f16, th.muted, pos2(x0, y + 16.0));
}

/// `SealFail`: shown instead of the whole UI when the install seal does not match.
pub fn seal_fail(_app: &mut App, ui: &Ui, pen: &Pen, screen: Rect) {
    let th = &pen.th;
    pen.rect(screen, th.bg);
    let (w, h) = (screen.width(), screen.height());
    pen.radial(screen, screen.left() + w * 0.5, screen.top() - h * 0.1, 1200.0, 600.0, alpha(th.acc, 0.16), eframe::egui::Color32::TRANSPARENT, 0.55);
    // Drag region: everything except the card.
    let drag = ui.interact(screen, Id::new("seal.drag"), Sense::click_and_drag());
    if drag.drag_started_by(egui::PointerButton::Primary) {
        ui.ctx().send_viewport_cmd(ViewportCommand::StartDrag);
    }
    let cw = 440.0f32.min(w - 48.0);
    let f15 = theme::sans(15.0);
    let line = 15.0 * 1.7;
    let text_all = "为保证您和他人的数据安全，请不要直接使用非官方安装包，请前往【官方网站】下载安装包。";
    let link = "【官方网站】";
    let link_at = text_all.find(link).map(|b| text_all[..b].chars().count()).unwrap_or(0);
    let link_n = link.chars().count();
    let text_w = cw - 2.0 - 56.0;
    let p_h = pen.wrapped_h(text_all, f15, crate::text::Wrap::Width(text_w), Some(line));
    let ch = 2.0 + 28.0 + 22.0 + p_h + 20.0 + 35.0;
    let card = rect(screen.center().x - cw / 2.0, screen.center().y - ch / 2.0, cw, ch);
    // Stop clicks and window drags inside the card (`onMouseDown={e => e.stopPropagation()}`).
    ui.interact(card, Id::new("seal.card"), Sense::click_and_drag());
    pen.shadow(card, 14.0, 18.0, 50.0, 0.0, theme::black_a(0.45));
    pen.rbox(card, 14.0, th.bg2, Some(th.line));
    let x0 = card.left() + 29.0;
    let y0 = card.top() + 29.0;
    // The inline link is a button.
    let glyphs = text::shape(text_all, f15);
    let laid = text::layout(&glyphs, f15, crate::text::Wrap::Width(text_w), 0.0);
    let mut link_spans: Vec<(f32, f32, f32)> = Vec::new();
    let mut link_rect: Option<Rect> = None;
    for (ri, row) in laid.rows.iter().enumerate() {
        let mut span: Option<(f32, f32)> = None;
        for k in 0..row.xs.len() {
            let gi = row.start + k;
            if gi >= link_at && gi < link_at + link_n {
                let x = x0 + row.xs[k];
                let top = y0 + ri as f32 * line;
                let r = link_rect.map_or(rect(x, top, glyphs[gi].adv, line), |old: Rect| old.union(rect(x, top, glyphs[gi].adv, line)));
                link_rect = Some(r);
                span = Some(match span {
                    Some((a, b)) => (a.min(x), b.max(x + glyphs[gi].adv)),
                    None => (x, x + glyphs[gi].adv),
                });
            }
        }
        if let Some((a, b)) = span {
            let m = text::metrics(f15);
            let uy = y0 + ri as f32 * line + (line - m.height()) / 2.0 + m.asc + 1.0;
            link_spans.push((a, b, uy));
        }
    }
    drop(laid);
    let mut link_hovered = false;
    if let Some(r) = link_rect {
        let resp = ui.interact(r.expand(1.0), Id::new("seal.link"), Sense::click());
        if resp.hovered() {
            link_hovered = true;
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        if resp.clicked() {
            crate::about::open_external("https://hyrubik.com/#/products/ferrassh");
        }
    }
    pen.text_runs(text_all, f15, &[(0, link_at, th.fg), (link_at, link_at + link_n, th.acc), (link_at + link_n, usize::MAX, th.fg)], pos2(x0, y0), crate::text::Wrap::Width(text_w), Some(line));
    if link_hovered {
        for (a, b, uy) in link_spans {
            pen.hline(a, b, uy, th.acc);
        }
    }
    let b = rect(card.right() - 29.0 - 88.0, y0 + p_h + 20.0, 88.0, 35.0);
    let resp = crate::widgets::button(ui, pen, Id::new("seal.close"), b, &Btn::new("关闭").primary());
    if resp.clicked() {
        ui.ctx().send_viewport_cmd(ViewportCommand::Close);
    }
}

/// `PageLoading`: spinner and "加载中…" over the app body.
pub fn page_loading(app: &mut App, ui: &Ui, pen: &Pen, area: Rect) {
    // Absorb pointer events so widgets underneath cannot be clicked or dragged while loading.
    ui.interact(area, Id::new("gate.page_loading"), Sense::click_and_drag());
    let th = &pen.th;
    pen.rect(area, alpha(th.bg, 0.78));
    let f13 = theme::sans(13.0);
    let total = 28.0 + 12.0 + theme::line_h(13.0);
    let top = area.center().y - total / 2.0;
    spinner(pen, pos2(area.center().x, top + 14.0), 28.0, true);
    label_centered(pen, "加载中…", f13, th.muted, rect(area.left(), top + 40.0, area.width(), theme::line_h(13.0)));
    app.anim = true;
}
