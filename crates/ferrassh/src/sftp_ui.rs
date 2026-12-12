//! Drawing of the SFTP pane: the toolbar, the two panes, the transfer dock, the context menus
//! and the name tooltip, and the two dialogs (conflict prompt, name prompt).

use eframe::egui::{self, Color32, Event, Id, PointerButton, Pos2, Rect, Sense, Ui};
use ferra_core::sftp::{RemoteEntry, TransferProgress};

use crate::app::App;
use crate::col::Col;
use crate::edit::{self, EditOpts};
use crate::icons::{self, Icon};
use crate::kit::{pos2, rect, Pen};
use crate::scroller::{self, Scroller};
use crate::sftp::{self, Conflict, ConflictKind, DockTab, Menu, SftpPane, Which, ROW_H};
use crate::text::{self, Deco, Wrap};
use crate::theme;
use crate::widgets::{self, Btn};

/// Entry point: the pane of the current tab in `stage` (`.sftp-stage`).
pub(crate) fn draw_pane(app: &mut App, p: &mut SftpPane, ui: &mut Ui, pen: &Pen, stage: Rect, sid: &str, initial_local: &str) {
    let now = app.ui.now;
    let nonce = app.m.side_nonce;
    let base = Id::new("sftp").with(sid);

    // ---- mount, and the effects that depend on `visible` / `openNonce`
    if !p.mounted {
        *p = SftpPane { mounted: true, visible: true, nonce, ..Default::default() };
        p.set_local(initial_local.to_owned());
        sftp::boot(app, p, sid);
        // effect [localPath, sessionId]
        sftp::refresh_local(app, p, sid);
    } else if !p.visible || p.nonce != nonce {
        p.visible = true;
        p.nonce = nonce;
        sftp::boot(app, p, sid);
    }

    // ---- timers
    if p.booting && now >= p.boot_deadline {
        p.booting = false;
    }
    if !p.status.is_empty() && !p.status_err && !p.status.ends_with('…') {
        if now - p.status_at >= 10.0 {
            p.status.clear();
        } else {
            app.anim = true;
        }
    }
    if p.booting || p.drop_at.is_some() {
        app.anim = true;
    }
    p.tip = None;

    // ---- jobs
    let jobs: Vec<TransferProgress> = app.m.jobs.iter().filter(|j| j.session_id.is_empty() || j.session_id == sid).cloned().collect();
    let n_active = jobs.iter().filter(|j| !j.finished).count();
    let n_done = jobs.len() - n_active;
    if n_active > 0 || p.status.ends_with('…') {
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(50));
    }
    let show_dock = n_active > 0 || (p.dock_open && n_done > 0);
    let max_dock = (stage.height() * 0.42).min(280.0);
    let dock_jobs = if p.dock_tab == DockTab::Active { n_active } else { n_done };
    let dock_list_h = (16.0 + 22.0 * dock_jobs as f32).max(80.0);
    let dock_h = if !show_dock {
        0.0
    } else if p.dock_open {
        (49.0 + dock_list_h).min(max_dock)
    } else {
        sftp::DOCK_CLOSED_H
    };
    let pad_bottom = if !show_dock {
        0.0
    } else if p.dock_open {
        max_dock
    } else {
        sftp::DOCK_PAD
    };

    // ---- layout
    let panes = rect(stage.left(), stage.top() + 52.0, stage.width(), (stage.height() - 52.0 - pad_bottom).max(0.0));
    p.panes_rect = panes;
    let half = stage.width() / 2.0;
    p.pane_rects = [rect(panes.left(), panes.top(), half, panes.height()), rect(panes.left() + half, panes.top(), panes.width() - half, panes.height())];

    let sftp_blocked = p.booting || p.prompt.is_some() || p.conflict.is_some() || p.menu.is_some();
    let prev_wheel_blocked = scroller::wheel_blocked();
    if sftp_blocked {
        scroller::set_wheel_blocked(true);
    }
    if !p.booting {
        drops_and_drags(app, p, ui, sid, now);
    }

    toolbar(app, p, ui, pen, base, stage, sid);
    side(app, p, ui, pen, base, Which::Local, sid);
    side(app, p, ui, pen, base, Which::Remote, sid);
    if show_dock {
        dock(p, ui, pen, base, rect(stage.left(), stage.bottom() - dock_h, stage.width(), dock_h), &jobs, n_active, n_done);
    }
    scroller::set_wheel_blocked(prev_wheel_blocked);
    if p.booting {
        loading(app, ui, pen, stage);
    }
    if let Some((text, x, y)) = &p.tip {
        name_tip(pen, text, *x, *y);
    }
}

// ---------------------------------------------------------------- drops and drags

/// `pointIn`: inside the rect, with 2px of slack.
fn point_in(r: Rect, pos: Pos2) -> bool {
    pos.x >= r.left() - 2.0 && pos.x <= r.right() + 2.0 && pos.y >= r.top() - 2.0 && pos.y <= r.bottom() + 2.0
}

/// `overRemote`.
fn over_remote(p: &SftpPane, pos: Pos2) -> bool {
    let [local, remote] = p.pane_rects;
    if point_in(remote, pos) {
        return true;
    }
    if point_in(local, pos) {
        return false;
    }
    let r = p.panes_rect;
    pos.x >= r.left() + r.width() / 2.0 && pos.x <= r.right() && pos.y >= r.top() && pos.y <= r.bottom()
}

fn drops_and_drags(app: &mut App, p: &mut SftpPane, ui: &mut Ui, sid: &str, now: f64) {
    let (hovered, dropped) = ui.input(|i| (i.raw.hovered_files.len(), i.raw.dropped_files.len()));
    // Files dragged from Explorer: winit reports no pointer position during such a drag, so the
    // cursor is read from the OS.
    let cursor = if hovered > 0 || dropped > 0 { window_cursor(ui.ctx()) } else { None };
    let os_hover = hovered > 0;
    if os_hover {
        if let Some(c) = cursor {
            p.drop_over = over_remote(p, c);
        }
        ui.ctx().set_cursor_icon(egui::CursorIcon::Copy);
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(50));
    }
    if dropped > 0 {
        let paths: Vec<String> = ui
            .input(|i| i.raw.dropped_files.iter().filter_map(|f| f.path.as_ref().map(|p| p.to_string_lossy().into_owned())).collect::<Vec<String>>());
        p.drop_batch.extend(paths);
        p.drop_accept = p.drop_accept || p.drop_over || cursor.map_or(false, |c| over_remote(p, c));
        p.drop_at = Some(now);
        p.drop_over = false;
    }
    if !os_hover && dropped == 0 && p.os_hover {
        p.drop_over = false;
    }
    p.os_hover = os_hover;
    if !p.drop_batch.is_empty() && p.drop_at.map_or(false, |t| now - t >= 0.15) {
        let paths = std::mem::take(&mut p.drop_batch);
        let accept = p.drop_accept;
        p.drop_at = None;
        p.drop_accept = false;
        if accept {
            sftp::take_dropped(app, p, ui.ctx(), sid, paths, now);
        }
    }

    // A pressed local row that is being dragged towards the remote pane.
    if let Some(d) = p.drag.clone() {
        let (pos, down) = ui.input(|i| (i.pointer.latest_pos(), i.pointer.primary_down()));
        match pos {
            Some(pos) if down => {
                let mut d = d;
                if !d.active && (pos.x - d.x).powi(2) + (pos.y - d.y).powi(2) >= 36.0 {
                    d.active = true;
                }
                if d.active {
                    p.drop_over = point_in(p.pane_rects[1], pos);
                    ui.ctx().set_cursor_icon(egui::CursorIcon::Copy);
                }
                p.drag = Some(d);
            }
            _ => {
                p.drag = None;
                if d.active {
                    p.drop_over = false;
                    let over = pos.map_or(false, |c| point_in(p.pane_rects[1], c));
                    if over && !d.paths.is_empty() {
                        sftp::take_dropped(app, p, ui.ctx(), sid, d.paths, now);
                    }
                }
            }
        }
    }
}

/// Client coordinates of the OS cursor (physical pixels scaled to points), when this process
/// has a visible top-level window.
#[cfg(windows)]
fn window_cursor(ctx: &egui::Context) -> Option<Pos2> {
    use std::sync::atomic::{AtomicIsize, Ordering};
    #[repr(C)]
    struct Point {
        x: i32,
        y: i32,
    }
    #[repr(C)]
    struct WinRect {
        l: i32,
        t: i32,
        r: i32,
        b: i32,
    }
    static BEST: AtomicIsize = AtomicIsize::new(0);
    static BEST_AREA: AtomicIsize = AtomicIsize::new(0);
    #[link(name = "user32")]
    extern "system" {
        fn EnumWindows(cb: Option<unsafe extern "system" fn(isize, isize) -> i32>, lparam: isize) -> i32;
        fn GetWindowThreadProcessId(hwnd: isize, pid: *mut u32) -> u32;
        fn IsWindowVisible(hwnd: isize) -> i32;
        fn GetWindowRect(hwnd: isize, r: *mut WinRect) -> i32;
        fn GetCursorPos(p: *mut Point) -> i32;
        fn ScreenToClient(hwnd: isize, p: *mut Point) -> i32;
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GetCurrentProcessId() -> u32;
    }
    unsafe extern "system" fn collect(hwnd: isize, _l: isize) -> i32 {
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, &mut pid);
        if pid == GetCurrentProcessId() && IsWindowVisible(hwnd) != 0 {
            let mut r = WinRect { l: 0, t: 0, r: 0, b: 0 };
            if GetWindowRect(hwnd, &mut r) != 0 {
                let area = (r.r - r.l) as isize * (r.b - r.t) as isize;
                if area > BEST_AREA.load(Ordering::Relaxed) {
                    BEST.store(hwnd, Ordering::Relaxed);
                    BEST_AREA.store(area, Ordering::Relaxed);
                }
            }
        }
        1
    }
    BEST.store(0, Ordering::Relaxed);
    BEST_AREA.store(0, Ordering::Relaxed);
    unsafe {
        EnumWindows(Some(collect), 0);
        let hwnd = BEST.load(Ordering::Relaxed);
        if hwnd == 0 {
            return None;
        }
        let mut pt = Point { x: 0, y: 0 };
        if GetCursorPos(&mut pt) == 0 || ScreenToClient(hwnd, &mut pt) == 0 {
            return None;
        }
        let s = ctx.pixels_per_point();
        Some(pos2(pt.x as f32 / s, pt.y as f32 / s))
    }
}

#[cfg(not(windows))]
fn window_cursor(_ctx: &egui::Context) -> Option<Pos2> {
    None
}

/// Draws `s` truncated with `"…"` if wider than `max_w`.
fn draw_ellipsis(pen: &Pen, s: &str, f: crate::text::F, color: Color32, pos: Pos2, max_w: f32) {
    if max_w <= 0.0 {
        return;
    }
    if text::text_width(s, f) <= max_w + 0.01 {
        pen.text(s, f, color, pos);
        return;
    }
    let ell_w = text::text_width("…", f);
    let mut end = 0;
    for (i, ch) in s.char_indices() {
        let next = i + ch.len_utf8();
        if text::text_width(&s[..next], f) + ell_w <= max_w + 0.01 {
            end = next;
        } else {
            break;
        }
    }
    let mut buf = String::with_capacity(end + 3);
    buf.push_str(&s[..end]);
    buf.push('…');
    pen.text(&buf, f, color, pos);
}

// ---------------------------------------------------------------- toolbar

fn toolbar(app: &mut App, p: &mut SftpPane, ui: &mut Ui, pen: &Pen, base: Id, stage: Rect, sid: &str) {
    let th = pen.th;
    pen.hline(stage.left(), stage.right(), stage.top() + 51.0, th.line);
    let y = stage.top() + 8.0;
    let (x, clicked) = xfer_button(ui, pen, base.with("upload"), stage.left() + 8.0, y, Icon::ArrowUp, "上传", !p.checked[0].is_empty());
    if clicked {
        sftp::upload_checked(app, p, ui.ctx(), sid);
    }
    let (x2, clicked) = xfer_button(ui, pen, base.with("download"), x + 8.0, y, Icon::ArrowDown, "下载", !p.checked[1].is_empty());
    if clicked {
        sftp::download_checked(app, p, ui.ctx(), sid);
    }
    if !p.status.is_empty() {
        let f12 = theme::sans(12.0);
        let color = if p.status_err { theme::SFTP_ERR } else { th.muted };
        let note = rect(x2 + 8.0, y, stage.right() - 8.0 - (x2 + 8.0), 35.0);
        let max_w = (note.width() - 6.0 - 22.0).max(0.0);
        let tw = text::text_width(&p.status, f12).min(max_w);
        draw_ellipsis(pen, &p.status, f12, color, pos2(note.left(), note.top() + 10.5), max_w);
        let xb = rect(note.left() + tw + 6.0, note.top() + 6.5, 22.0, 22.0);
        let resp = ui.interact(xb, base.with("note-x"), Sense::click());
        if resp.hovered() {
            pen.rbox(xb, 4.0, theme::alpha(color, 0.16), None);
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        let fx = theme::sans(16.0);
        widgets::label_centered(pen, "×", fx, color, xb);
        if resp.clicked() {
            p.status.clear();
            p.status_err = false;
        }
    }
}

/// `.xfer-btn`: icon, 6px, label; `opacity: .45` and no click when disabled (the border still
/// takes the hover colour). Returns its right edge and whether it was clicked.
#[allow(clippy::too_many_arguments)]
fn xfer_button(ui: &Ui, pen: &Pen, id: Id, x: f32, y: f32, icon: Icon, label: &str, enabled: bool) -> (f32, bool) {
    let th = pen.th;
    let f16 = theme::sans(16.0);
    let r = rect(x, y, 46.0 + text::text_width(label, f16), 35.0);
    let resp = ui.interact(r, id, if enabled { Sense::click() } else { Sense::hover() });
    let hovered = resp.hovered();
    // CSS `opacity: 0.45` composites the whole opaque button onto `--bg` in one pass.
    let op = |c: Color32| if enabled { c } else { theme::mix(c, 0.45, th.bg) };
    pen.rbox(r, 6.0, op(th.bg3), Some(op(if hovered { th.acc } else { th.line })));
    icons::draw(pen, icon, icons::centered(pen, rect(r.left() + 13.0, r.top() + 1.0, 14.0, 33.0), 14.0), op(th.fg));
    pen.text(label, f16, op(th.fg), pos2(r.left() + 33.0, r.top() + 7.0));
    if hovered && enabled {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    (r.right(), enabled && resp.clicked())
}

// ---------------------------------------------------------------- one pane

struct Row {
    e: RemoteEntry,
    on: bool,
}

#[allow(clippy::too_many_arguments)]
fn side(app: &mut App, p: &mut SftpPane, ui: &mut Ui, pen: &Pen, base: Id, which: Which, sid: &str) {
    let th = pen.th;
    let f16 = theme::sans(16.0);
    let idx = which.idx();
    let is_remote = which == Which::Remote;
    let pane = p.pane_rects[idx];
    let inner_w = pane.width() - 1.0;
    let checked = p.checked[idx].clone();
    let rows: Vec<Row> = (if is_remote { &p.remote } else { &p.local }).iter().map(|e| Row { e: e.clone(), on: checked.contains(&e.path) }).collect();
    let cur_path = if is_remote { p.remote_path.clone() } else { p.local_path.clone() };
    let blocked_by_menu = p.menu_rect.map_or(false, |mr| ui.input(|i| i.pointer.latest_pos().map_or(false, |pos| mr.contains(pos))));

    // `.pane.drop-over`: its background is painted first, the outline and the overlay last.
    let pane_inner = rect(pane.left(), pane.top(), inner_w, pane.height());
    if is_remote && p.drop_over {
        pen.rect(pane_inner, theme::mix(th.acc, 0.10, th.bg2));
    }
    pen.text(if is_remote { "远端" } else { "本地" }, theme::bold(16.0), th.fg, pos2(pane.left() + 10.0, pane.top() + 8.0));
    pen.hline(pane.left(), pane.left() + inner_w, pane.top() + 29.0 + 48.0, th.line);

    // ---- `.list-head`
    let head_top = pane.top() + 29.0;
    let all_on = !rows.is_empty() && rows.iter().all(|r| r.on);
    let v = widgets::checkbox(ui, pen, base.with("all").with(idx), rect(pane.left() + 12.0, head_top + 17.0, 14.0, 14.0), all_on, Some(th.acc));
    let mut toggles: Vec<(String, bool)> = Vec::new();
    if v != all_on {
        p.checked[idx] = if v { rows.iter().map(|r| r.e.path.clone()).collect() } else { Vec::new() };
    }
    let px0 = pane.left() + 38.0;
    let pw = inner_w - 178.0;
    let pr = rect(px0, head_top + 8.0, pw, 32.0);
    if !is_remote {
        // `<button class="path-btn">`: the folder picker opens on click.
        let resp = ui.interact(pr, base.with("path").with(idx), Sense::click());
        pen.rbox(pr, 6.0, th.bg, Some(if resp.hovered() && !blocked_by_menu { th.acc } else { th.line }));
        let shown = if cur_path.is_empty() { "/" } else { &cur_path };
        draw_ellipsis(pen, shown, f16, th.fg, pos2(pr.left() + 11.0, pr.top() + 5.5), pr.width() - 22.0);
        if resp.hovered() && !blocked_by_menu {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        if resp.clicked() && !blocked_by_menu {
            sftp::pick_folder(app, p, sid);
        }
    } else {
        let id = base.with("path").with(idx);
        let focused = ui.memory(|m| m.has_focus(id));
        pen.rbox(pr, 6.0, th.bg, Some(th.line));
        if focused {
            pen.ring(pr, 6.0, -1.0, 2.0, theme::rgb(0x101010));
        }
        app.take_focus(ui, id);
        let opts = EditOpts::new(f16, th.fg);
        let mut buf = std::mem::take(&mut p.path_draft[idx]);
        let mut pre = app.take_preedit(id);
        let content = rect(pr.left() + 11.0, pr.top() + 5.5, pr.width() - 22.0, 21.0);
        let out = edit::edit(ui, &pen.clip(content), id, content, &mut buf, &opts, &mut pre, false);
        app.put_preedit(id, pre);
        p.path_draft[idx] = buf;
        if out.enter {
            let draft = p.path_draft[idx].clone();
            sftp::set_path(app, p, sid, Which::Remote, &draft);
            ui.memory_mut(|m| m.request_focus(id));
        } else if p.path_focused[idx] && !out.focused {
            // `onBlur`: the draft falls back to the current path.
            p.path_draft[idx] = p.remote_path.clone();
        }
        p.path_focused[idx] = out.focused;
    }
    let mut a0 = pr.right() + 8.0;
    for (k, label) in ["新建", "刷新"].iter().enumerate() {
        let w = 26.0 + text::text_width(label, f16);
        let r = rect(a0, head_top + 8.0, w, 32.0);
        let resp = widgets::button(ui, pen, base.with("act").with(idx).with(k), r, &Btn::new(label));
        if resp.clicked() && !blocked_by_menu {
            if k == 0 {
                sftp::open_prompt(app, p, sid, "新文件夹名", true, which);
            } else {
                sftp::refresh_side(app, p, sid, which);
            }
        }
        a0 += w + 8.0;
    }

    // ---- the list
    let ul = rect(pane.left(), head_top + 49.0, inner_w, (pane.bottom() - (head_top + 49.0)).max(0.0));
    let content_h = ROW_H * (rows.len() + 1) as f32;
    let mut sc = Scroller::begin(&mut p.scroll[idx], base.with("scroll").with(idx), ul, content_h);
    let vw = sc.visible_w();
    let offset = sc.offset();
    let (cui, cpen, _) = scroller::scrolled(ui, pen, ul, offset, if is_remote { "sftp.list.r" } else { "sftp.list.l" });

    let modal = p.prompt.is_some() || p.conflict.is_some() || p.booting || app.body_occluded();
    let hover_pos = if modal || p.menu.is_some() || blocked_by_menu {
        None
    } else {
        ui.input(|i| i.pointer.latest_pos())
    };
    let hover_row = hover_pos
        .filter(|pos| pos.x >= ul.left() && pos.x < ul.left() + vw && pos.y >= ul.top() && pos.y < ul.bottom())
        .and_then(|pos| {
            let y = pos.y - (ul.top() - offset);
            if y < 0.0 || y >= content_h {
                None
            } else {
                Some((y / ROW_H) as usize)
            }
        });
    let name_w = vw - 298.0;
    let mut nav: Option<String> = None;
    for i in 0..=rows.len() {
        let top = ul.top() - offset + ROW_H * i as f32;
        let row = rect(ul.left(), top, vw, ROW_H);
        let resp = cui.interact(row, base.with("row").with(idx).with(i), if is_remote || i == 0 { Sense::click() } else { Sense::click_and_drag() });
        let on = i > 0 && rows[i - 1].on;
        if on || hover_row == Some(i) {
            cpen.rect(row, th.bg3);
        }
        let (name, is_dir, is_link): (String, bool, bool) = if i == 0 {
            ("..".to_owned(), true, false)
        } else {
            let e = &rows[i - 1].e;
            (e.name.clone(), e.is_dir, e.is_symlink)
        };
        if i > 0 {
            let e = &rows[i - 1].e;
            let ckr = rect(row.left() + 14.0, top + 7.5, 14.0, 14.0);
            let v = widgets::checkbox(&cui, &cpen, base.with("ck").with(idx).with(i), ckr, on, Some(th.acc));
            if v != on && !blocked_by_menu {
                toggles.push((e.path.clone(), v));
            }
        }
        cpen.text(if is_dir { "📁" } else if is_link { "🔗" } else { "📄" }, f16, th.fg, pos2(row.left() + 38.0, top + 4.0));
        let name_r = rect(row.left() + 68.0, top + 4.0, name_w.max(0.0), 21.0);
        draw_ellipsis(&cpen, &name, f16, th.fg, name_r.min, name_r.width());
        if hover_row == Some(i)
            && i > 0
            && hover_pos.map_or(false, |pos| pos.x >= name_r.left() && pos.x <= name_r.right())
            && text::text_width(&name, f16) > name_r.width() + 1.0
        {
            p.tip = Some((name.clone(), name_r.left(), name_r.bottom() + 6.0));
        }
        if i > 0 {
            let e = &rows[i - 1].e;
            let f11 = theme::sans(11.0);
            if !e.is_dir {
                let s = sftp::fmt_size(e.size);
                cpen.text(&s, f11, th.muted, pos2(row.left() + vw - 152.0 - text::text_width(&s, f11), top + 7.0));
            }
            let m = sftp::fmt_mtime(e.mtime);
            if !m.is_empty() {
                cpen.text(&m, f11, th.muted, pos2(row.left() + vw - 10.0 - text::text_width(&m, f11), top + 7.0));
            }
        }
        if !blocked_by_menu && resp.double_clicked() && is_dir {
            nav = Some(if i == 0 { sftp::parent_path(&cur_path) } else { rows[i - 1].e.path.clone() });
        }
        if !blocked_by_menu && !p.booting && resp.secondary_clicked() {
            if let Some(pos) = resp.interact_pointer_pos() {
                p.menu = Some(Menu { x: pos.x, y: pos.y, entry: if i == 0 { None } else { Some(rows[i - 1].e.clone()) }, which });
            }
        }
        if !blocked_by_menu && !is_remote && i > 0 && resp.is_pointer_button_down_on() && p.drag.is_none() {
            if let Some(origin) = ui.input(|i| i.pointer.press_origin()) {
                // Skip drags that start on `.check-mini` (left 32px of the row).
                if origin.x >= row.left() + 32.0 {
                    let e = &rows[i - 1].e;
                    let paths = if rows[i - 1].on && !p.checked[0].is_empty() { p.checked[0].clone() } else { vec![e.path.clone()] };
                    p.drag = Some(sftp::Drag { paths, x: origin.x, y: origin.y, active: false });
                }
            }
        }
    }
    for (path, v) in toggles {
        if v {
            if !p.checked[idx].contains(&path) {
                p.checked[idx].push(path);
            }
        } else {
            p.checked[idx].retain(|c| *c != path);
        }
    }
    // Right-click on the blank part of the list.
    let last_y = ul.top() - offset + content_h;
    if last_y < ul.bottom() {
        let resp = cui.interact(rect(ul.left(), last_y, vw, ul.bottom() - last_y), base.with("blank").with(idx), Sense::click());
        if !blocked_by_menu && resp.secondary_clicked() {
            if let Some(pos) = resp.interact_pointer_pos() {
                p.menu = Some(Menu { x: pos.x, y: pos.y, entry: None, which });
            }
        }
    }
    drop(cui);
    sc.end(ui, pen);
    if let Some(path) = nav {
        sftp::set_path(app, p, sid, which, &path);
    }

    // ---- drop overlay (above the rows)
    if is_remote && p.drop_over {
        pen.ring(pane, 0.0, 0.0, 2.0, th.acc);
        pen.rect(pane_inner, theme::straight(th.bg.r(), th.bg.g(), th.bg.b(), 140));
        let label = "放到此处上传到服务器";
        let fb = theme::bold(16.0);
        let w = text::text_width(label, fb) + 0.64 * label.chars().count() as f32;
        let lh = theme::line_h(16.0);
        pen.line(label, fb, th.acc, pos2(pane_inner.center().x - w / 2.0, pane_inner.center().y - lh / 2.0), None, 0.64);
    }

    // ---- the pane's border
    pen.vline(pane.left() + inner_w, pane.top(), pane.bottom(), th.line);
}

// ---------------------------------------------------------------- transfer dock

#[allow(clippy::too_many_arguments)]
fn dock(p: &mut SftpPane, ui: &mut Ui, pen: &Pen, base: Id, r: Rect, jobs: &[TransferProgress], n_active: usize, n_done: usize) {
    let th = pen.th;
    let f16 = theme::sans(16.0);
    pen.shadow(r, 0.0, -8.0, 24.0, 0.0, theme::black_a(0.28));
    pen.rect(r, th.bg2);
    pen.hline(r.left(), r.right(), r.top(), th.line);
    let active: Vec<&TransferProgress> = jobs.iter().filter(|j| !j.finished).collect();
    let done: Vec<&TransferProgress> = jobs.iter().filter(|j| j.finished).collect();
    if !p.dock_open {
        let resp = ui.interact(r, base.with("dock-one"), Sense::click());
        let x = r.left() + 12.0;
        let y = r.top() + 1.0 + 8.0;
        if let Some(current) = active.last() {
            // `.xfer-one`: 1fr 180px auto auto, gap 10, padding 8px 12px; `<progress>` is 160px wide inside the 180px track.
            let amount = sftp::xfer_amount(current);
            let col1 = (r.width() - 24.0 - 180.0 - 30.0 - text::text_width(&amount, f16) - text::text_width("展开", f16)).max(0.0);
            let label = format!("{} {}", sftp::xfer_mark(current.direction), current.path);
            draw_ellipsis(pen, &label, f16, th.fg, pos2(x, y), col1);
            let px = x + col1 + 10.0;
            widgets::progress(pen, rect(px, y + 6.5, 160.0, 10.0), current.transferred as f64, current.total.max(1) as f64);
            let ax = px + 190.0;
            pen.text(&amount, f16, th.fg, pos2(ax, y));
            pen.text("展开", f16, th.muted, pos2(ax + text::text_width(&amount, f16) + 10.0, y));
        } else if n_done > 0 {
            let label = format!("已完成 {n_done} 项");
            let col1 = (r.width() - 24.0 - 10.0 - text::text_width("展开", f16)).max(0.0);
            draw_ellipsis(pen, &label, f16, th.fg, pos2(x, y), col1);
            pen.text("展开", f16, th.muted, pos2(x + col1 + 10.0, y));
        }
        if resp.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        if resp.clicked() {
            p.dock_open = true;
        }
        return;
    }
    // `.xfer-tabs`
    let y = r.top() + 1.0 + 6.0;
    let mut x = r.left() + 10.0;
    let mut action = 0u8;
    for (k, (label, on)) in [(format!("进行中 {n_active}"), p.dock_tab == DockTab::Active), (format!("已完成 {n_done}"), p.dock_tab == DockTab::Done)]
        .into_iter()
        .enumerate()
    {
        let w = 26.0 + text::text_width(&label, f16);
        let resp = widgets::button(ui, pen, base.with("dock-tab").with(k), rect(x, y, w, 35.0), &Btn::new(&label).color(if on { th.acc } else { th.fg }));
        if resp.clicked() {
            action = 1 + k as u8;
        }
        x += w + 4.0;
    }
    let cw = 26.0 + text::text_width("收起", f16);
    if widgets::button(ui, pen, base.with("dock-close"), rect(r.right() - 10.0 - cw, y, cw, 35.0), &Btn::new("收起")).clicked() {
        action = 3;
    }
    match action {
        1 => p.dock_tab = DockTab::Active,
        2 => p.dock_tab = DockTab::Done,
        3 => p.dock_open = false,
        _ => {}
    }
    pen.hline(r.left(), r.right(), r.top() + 48.0, th.line);
    // `.xfer-list`
    let list = rect(r.left(), r.top() + 49.0, r.width(), (r.height() - 49.0).max(0.0));
    let shown: Vec<&TransferProgress> = if p.dock_tab == DockTab::Active { active } else { done };
    let f12 = theme::sans(12.0);
    let empty = if p.dock_tab == DockTab::Active { "当前没有正在进行的任务。" } else { "还没有完成的任务。" };
    let content_h = if shown.is_empty() { 53.0 } else { 16.0 + 22.0 * shown.len() as f32 };
    let mut sc = Scroller::begin(&mut p.dock_scroll, base.with("dock-scroll"), list, content_h.max(80.0));
    let vw = sc.visible_w();
    let offset = sc.offset();
    let (_cui, cpen, _) = scroller::scrolled(ui, pen, list, offset, "sftp.dock.list");
    if shown.is_empty() {
        cpen.text(empty, f16, th.muted, pos2(list.left() + 12.0, list.top() - offset + 24.0));
    } else {
        for (i, j) in shown.iter().enumerate() {
            let top = list.top() - offset + 8.0 + 22.0 * i as f32;
            let mut tail = sftp::xfer_amount(j);
            if let Some(e) = &j.error {
                tail.push_str(&format!(" · {e}"));
            }
            let tail_w = text::text_width(&tail, f12);
            let c1 = (vw - 24.0 - 160.0 - 16.0 - tail_w).max(0.0);
            draw_ellipsis(&cpen, &format!("{} {}", sftp::xfer_mark(j.direction), j.path), f12, th.fg, pos2(list.left() + 12.0, top), c1);
            // At 12px font, `<progress>` is 120px wide inside the 160px track.
            widgets::progress(&cpen, rect(list.left() + 12.0 + c1 + 8.0, top + 3.0, 120.0, 10.0), j.transferred as f64, j.total.max(1) as f64);
            cpen.text(&tail, f12, th.fg, pos2(list.left() + 12.0 + c1 + 8.0 + 168.0, top));
        }
    }
    sc.end(ui, pen);
}

// ---------------------------------------------------------------- tooltips and the loading overlay

/// `.name-tip`.
fn name_tip(pen: &Pen, text: &str, x: f32, y: f32) {
    let th = pen.th;
    let f12 = theme::sans(12.0);
    let lh = 16.8;
    let w = text::text_width(text, f12).min(398.0);
    let h = pen.wrapped_h(text, f12, Wrap::BreakAll(w), Some(lh));
    let r = rect(x, y, w + 22.0, h + 14.0);
    pen.shadow(r, 6.0, 8.0, 20.0, 0.0, theme::black_a(0.35));
    pen.rbox(r, 6.0, th.bg3, Some(th.line));
    pen.wrapped(text, f12, th.fg, pos2(r.left() + 11.0, r.top() + 7.0), Wrap::BreakAll(w), Some(lh), Deco::default());
}

/// `PageLoading` with the SFTP text.
fn loading(app: &mut App, ui: &Ui, pen: &Pen, area: Rect) {
    ui.interact(area, Id::new("sftp.loading"), Sense::click_and_drag());
    let th = pen.th;
    pen.rect(area, theme::alpha(th.bg, 0.78));
    let f13 = theme::sans(13.0);
    let total = 28.0 + 12.0 + theme::line_h(13.0);
    let top = area.center().y - total / 2.0;
    widgets::spinner(pen, pos2(area.center().x, top + 14.0), 28.0, true);
    widgets::label_centered(pen, "正在加载文件列表…", f13, th.muted, rect(area.left(), top + 40.0, area.width(), theme::line_h(13.0)));
    app.anim = true;
}

// ---------------------------------------------------------------- context menu & dialogs

fn clamp_menu(x: f32, y: f32, w: f32, h: f32, vw: f32, vh: f32) -> (f32, f32) {
    let pad = 8.0;
    let left = if x + w > vw - pad { (vw - w - pad).max(pad) } else { x.max(pad) };
    let top = if y + h > vh - pad { (vh - h - pad).max(pad) } else { y.max(pad) };
    (left, top)
}

fn delete_targets(p: &SftpPane, m: &Menu) -> Vec<RemoteEntry> {
    let idx = m.which.idx();
    let entries = if m.which == Which::Remote { &p.remote } else { &p.local };
    let checked = &p.checked[idx];
    let clicked = m.entry.clone();
    let selected: Vec<RemoteEntry> = entries.iter().filter(|e| checked.contains(&e.path)).cloned().collect();
    if let Some(c) = &clicked {
        if !selected.iter().any(|e| e.path == c.path) {
            return vec![c.clone()];
        }
    }
    if !selected.is_empty() {
        return selected;
    }
    clicked.into_iter().collect()
}

fn context_menu(app: &mut App, p: &mut SftpPane, ui: &mut Ui, pen: &Pen, screen: Rect, sid: &str, m: Menu) {
    let targets = delete_targets(p, &m);
    let mut labels: Vec<String> = vec!["新建文件夹".to_owned(), "新建文件".to_owned()];
    if !targets.is_empty() {
        labels.push(if targets.len() > 1 { format!("删除 ({})", targets.len()) } else { "删除".to_owned() });
    }
    let f16 = theme::sans(16.0);
    let widest = labels.iter().fold(0.0f32, |w, l| w.max(text::text_width(l, f16)));
    let w = (widest + 38.0).max(168.0);
    let h = 14.0 + 33.0 * labels.len() as f32;
    let (left, top) = clamp_menu(m.x, m.y, w, h, screen.width(), screen.height());
    let r = rect(left, top, w, h);
    ui.interact(r, Id::new("sftp.ctx.box"), Sense::click_and_drag());
    pen.shadow(r, 8.0, 8.0, 24.0, 0.0, theme::black_a(0.4));
    pen.rbox(r, 8.0, pen.th.bg2, Some(pen.th.line));
    p.menu_rect = Some(r);

    // If a prompt or conflict dialog is open above the menu, draw it statically without taking input.
    if p.prompt.is_some() || p.conflict.is_some() {
        for (i, label) in labels.iter().enumerate() {
            let b = rect(r.left() + 7.0, r.top() + 7.0 + 33.0 * i as f32, r.width() - 14.0, 33.0);
            pen.text(label, f16, pen.th.fg, pos2(b.left() + 12.0, b.top() + 6.0));
        }
        return;
    }

    let mut pick: Option<usize> = None;
    for (i, label) in labels.iter().enumerate() {
        let b = rect(r.left() + 7.0, r.top() + 7.0 + 33.0 * i as f32, r.width() - 14.0, 33.0);
        let resp = ui.interact(b, Id::new("sftp.ctx.item").with(i), Sense::click());
        if resp.hovered() {
            pen.rbox(b, 4.0, pen.th.bg3, None);
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        pen.text(label, f16, pen.th.fg, pos2(b.left() + 12.0, b.top() + 6.0));
        if resp.clicked() {
            pick = Some(i);
        }
    }

    let outside = ui.input(|i| {
        i.events.iter().any(|ev| match ev {
            Event::PointerButton { pressed: true, button: PointerButton::Primary, pos, .. } => !r.contains(*pos),
            Event::Key { pressed: true, key: egui::Key::Escape, .. } => true,
            _ => false,
        })
    });
    match pick {
        Some(0) => sftp::open_prompt(app, p, sid, "新文件夹名", true, m.which),
        Some(1) => sftp::open_prompt(app, p, sid, "新文件名", false, m.which),
        Some(2) => {
            sftp::delete_entries(app, p, ui.ctx(), sid, m.which, targets);
            p.menu = None;
            p.menu_rect = None;
        }
        _ if outside => {
            p.menu = None;
            p.menu_rect = None;
        }
        _ => {}
    }
}

/// The context menu, conflict prompt, and name prompt of the current tab's pane.
pub(crate) fn dialogs(app: &mut App, p: &mut SftpPane, ui: &mut Ui, pen: &Pen, screen: Rect, sid: &str) {
    if let Some(m) = p.menu.clone() {
        context_menu(app, p, ui, pen, screen, sid, m);
    } else {
        p.menu_rect = None;
    }
    if p.prompt.is_some() {
        prompt_dialog(app, p, ui, pen, screen, sid);
    } else if let Some(c) = p.conflict.clone() {
        conflict_dialog(p, ui, pen, screen, &c);
    }
}

fn conflict_content(cf: &Conflict, c: &mut Col, pick: &mut Option<ConflictKind>) {
    let th = c.pen.th;
    c.h2("远端已存在");
    // `<p class="hint">`: 1em margins; `<b>` is bold.
    c.space(16.0);
    let f16 = theme::sans(16.0);
    let fb = theme::bold(16.0);
    let lh = theme::line_h(16.0);
    let a = if cf.entry.is_dir { "文件夹" } else { "文件" };
    let b = "已在服务器存在：";
    let sp = text::text_width(" ", f16);
    let (wa, wb, wc) = (text::text_width(a, f16), text::text_width(&cf.entry.name, fb), text::text_width(b, f16));
    if wa + sp + wb + sp + wc <= c.w {
        let r = c.block(lh);
        if c.draw {
            c.pen.text(a, f16, th.muted, r.min);
            c.pen.text(&cf.entry.name, fb, th.muted, pos2(r.left() + wa + sp, r.top()));
            c.pen.text(b, f16, th.muted, pos2(r.left() + wa + sp + wb + sp, r.top()));
        }
    } else {
        let plain = format!("{a} {} {b}", cf.entry.name);
        c.text_block(&plain, f16, th.muted, lh);
    }
    c.space(16.0);
    // `<p class="fp">`: mono 12px, 10px padding on `--bg`, 1em (12px) margins.
    c.space(12.0);
    let fm = theme::mono(12.0);
    let lm = text::metrics(fm).height();
    let inner_h = c.pen.wrapped_h(&cf.dest, fm, Wrap::Width(c.w - 20.0), Some(lm)).ceil();
    let inner = c.boxed(8.0, 10.0, 10.0, inner_h, false);
    if c.draw {
        c.pen.wrapped(&cf.dest, fm, th.acc, inner.min, Wrap::Width(inner.width()), Some(lm), Deco::default());
    }
    c.space(12.0);
    if cf.remaining > 1 {
        c.para(&format!("还剩 {} 项待确认。", cf.remaining - 1), th.muted);
    }
    let rs = c.card_actions(&[false, true, true, true, true]);
    if c.draw {
        const LABELS: [&str; 5] = ["覆盖", "全部覆盖", "跳过", "全部跳过", "取消"];
        const KINDS: [ConflictKind; 5] = [ConflictKind::Overwrite, ConflictKind::OverwriteAll, ConflictKind::Skip, ConflictKind::SkipAll, ConflictKind::Cancel];
        let (ui, pen) = (c.ui(), c.pen);
        for i in 0..5 {
            let mut b = Btn::new(LABELS[i]);
            if i == 0 {
                b = b.primary();
            }
            if widgets::button(ui, pen, Id::new("sftp.conflict.btn").with(i), rs[i], &b).clicked() {
                *pick = Some(KINDS[i]);
            }
        }
    }
}

/// `ConflictDialog` in a `.modal.danger-modal` (no close on backdrop click).
fn conflict_dialog(p: &mut SftpPane, ui: &mut Ui, pen: &Pen, screen: Rect, cf: &Conflict) {
    let id = Id::new("sftp.conflict");
    pen.rect(screen, theme::straight(4, 10, 14, 140));
    ui.interact(screen, id.with("backdrop"), Sense::click_and_drag());
    let width = 560.0;
    let x = screen.center().x - width / 2.0 + 29.0;
    let h = {
        let mut c = Col::new(ui, pen, id, x, 0.0, width - 58.0, 10.0, false);
        let mut none = None;
        conflict_content(cf, &mut c, &mut none);
        c.height() + 58.0
    };
    let top = screen.center().y - h / 2.0;
    let card = rect(x - 29.0, top, width, h);
    pen.rbox(card, 14.0, pen.th.bg2, Some(pen.th.line));
    ui.interact(card, id.with("card"), Sense::click_and_drag());
    let mut c = Col::new(ui, pen, id, x, top + 29.0, width - 58.0, 10.0, true);
    let mut pick = None;
    conflict_content(cf, &mut c, &mut pick);
    if let Some(kind) = pick {
        if let Some(t) = p.conflict_reply.take() {
            let _ = t.send(kind);
        }
        p.conflict = None;
    }
}

/// Colours of the OS prompt dialog the reference shows (WebView2 follows the system app theme).
struct PromptSkin {
    bg: Color32,
    text: Color32,
    muted: Color32,
    field: Color32,
    field_border: Color32,
    field_focus: Color32,
    btn: Color32,
    btn_border: Color32,
    accent: Color32,
}

fn prompt_skin() -> PromptSkin {
    #[cfg(windows)]
    let light = {
        use winreg::enums::*;
        winreg::RegKey::predef(HKEY_CURRENT_USER)
            .open_subkey("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize")
            .and_then(|k| k.get_value::<u32, _>("AppsUseLightTheme"))
            .map(|v| v != 0)
            .unwrap_or(true)
    };
    #[cfg(not(windows))]
    let light = true;
    if light {
        PromptSkin {
            bg: theme::rgb(0xf3f3f3),
            text: theme::rgb(0x000000),
            muted: theme::rgb(0x6d6d6d),
            field: theme::rgb(0xffffff),
            field_border: theme::rgb(0x8a8a8a),
            field_focus: theme::rgb(0x0067c0),
            btn: theme::rgb(0xe1e1e1),
            btn_border: theme::rgb(0xadadad),
            accent: theme::rgb(0x0067c0),
        }
    } else {
        PromptSkin {
            bg: theme::rgb(0x2b2b2b),
            text: theme::rgb(0xffffff),
            muted: theme::rgb(0xa0a0a0),
            field: theme::rgb(0x333333),
            field_border: theme::rgb(0x8a8a8a),
            field_focus: theme::rgb(0x99d2ff),
            btn: theme::rgb(0x3d3d3d),
            btn_border: theme::rgb(0x8a8a8a),
            accent: theme::rgb(0x0067c0),
        }
    }
}

/// The stand-in for the browser's blocking `prompt()` ("新文件夹名" / "新文件名"): a small
/// system-looking dialog centred over the window; Enter accepts, Escape cancels.
fn prompt_dialog(app: &mut App, p: &mut SftpPane, ui: &mut Ui, pen: &Pen, screen: Rect, sid: &str) {
    let Some(pr) = p.prompt.as_mut() else { return };
    let skin = prompt_skin();
    let id = Id::new("sftp.prompt").with(sid);
    // The page is blocked while the browser's prompt is open.
    ui.interact(screen, Id::new("sftp.prompt.block"), Sense::click_and_drag());
    app.take_focus(ui, id);
    let (w, h) = (420.0, 178.0);
    let r = rect(screen.center().x - w / 2.0, screen.center().y - h / 2.0, w, h);
    pen.shadow(r, 8.0, 16.0, 40.0, 0.0, theme::black_a(0.35));
    pen.rbox(r, 8.0, skin.bg, Some(skin.btn_border));
    let f12 = theme::sans(12.0);
    pen.text("FerraSSH", f12, skin.muted, pos2(r.left() + 12.0, r.top() + 9.0));
    pen.hline(r.left(), r.right(), r.top() + 32.0, theme::alpha(skin.text, 0.08));
    let f14 = theme::sans(14.0);
    let msg = theme::line_h(14.0);
    pen.text(pr.message, f14, skin.text, pos2(r.left() + 20.0, r.top() + 32.0 + 20.0));
    // field
    let fr = rect(r.left() + 20.0, r.top() + 32.0 + 20.0 + msg + 8.0, w - 40.0, 30.0);
    let focused = ui.memory(|m| m.has_focus(id));
    pen.box_plain(fr, skin.field, Some(if focused { skin.field_focus } else { skin.field_border }));
    let content = rect(fr.left() + 9.0, fr.top() + (28.0 - theme::line_h(14.0)) / 2.0, fr.width() - 18.0, theme::line_h(14.0));
    let opts = EditOpts::new(f14, skin.text).colors(skin.text, skin.text);
    let mut buf = std::mem::take(&mut pr.text);
    let mut pre = app.take_preedit(id);
    let out = edit::edit(ui, &pen.clip(content), id, content, &mut buf, &opts, &mut pre, false);
    app.put_preedit(id, pre);
    if let Some(pr) = p.prompt.as_mut() {
        pr.text = buf;
    }
    // buttons
    let (bw, bh) = (80.0, 28.0);
    let by = r.bottom() - 16.0 - bh;
    let cancel = rect(r.right() - 16.0 - bw, by, bw, bh);
    let ok = rect(cancel.left() - 8.0 - bw, by, bw, bh);
    let ok_r = ui.interact(ok, id.with("ok"), Sense::click());
    let cancel_r = ui.interact(cancel, id.with("cancel"), Sense::click());
    pen.rbox(ok, 4.0, if ok_r.hovered() { theme::mix(skin.accent, 0.9, Color32::WHITE) } else { skin.accent }, None);
    pen.rbox(cancel, 4.0, if cancel_r.hovered() { theme::mix(skin.btn, 0.85, Color32::WHITE) } else { skin.btn }, Some(skin.btn_border));
    widgets::label_centered(pen, "确定", f12, Color32::WHITE, ok);
    widgets::label_centered(pen, "取消", f12, skin.text, cancel);
    if ok_r.hovered() || cancel_r.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    let esc = ui.input(|i| i.key_pressed(egui::Key::Escape));
    let answer: Option<bool> = if out.enter || ok_r.clicked() {
        Some(true)
    } else if esc || cancel_r.clicked() {
        Some(false)
    } else {
        None
    };
    if let Some(yes) = answer {
        let pr = p.prompt.take().unwrap();
        if yes && !pr.text.is_empty() {
            sftp::make_entry(app, p, ui.ctx(), sid, pr.which, &pr.text, pr.folder);
            p.menu = None;
            p.menu_rect = None;
        }
    }
}
