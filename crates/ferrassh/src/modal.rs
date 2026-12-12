//! The dialog cards (`.modal`) of `App.tsx`: new folder / project, pick a node, the host-key
//! prompt, the AI danger prompt and the update dialog.

use eframe::egui::{self, Color32, Id, Rect, Response, Sense, Ui};
use ferra_core::store::ClusterProject;

use crate::app::App;
use crate::col::Col;
use crate::edit::EditOpts;
use crate::kit::{pos2, rect, Pen};
use crate::model::HostPrompt;
use crate::scroller::{self, Scroller};
use crate::text::{self, Wrap};
use crate::theme;
use crate::widgets::Btn;

/// `.modal` background: `rgba(0, 0, 0, 0.55)`.
pub const BACKDROP: Color32 = theme::straight(0, 0, 0, 140);
/// `.danger-modal` background: `rgba(4, 10, 14, 0.55)`.
pub fn danger_backdrop() -> Color32 {
    theme::straight(4, 10, 14, 140)
}

pub fn draw(app: &mut App, ui: &mut Ui, pen: &Pen, screen: Rect) {
    if app.m.folder_dlg.is_some() {
        folder_dialog(app, ui, pen, screen);
    }
    if app.m.project_dlg {
        project_dialog(app, ui, pen, screen);
    }
    if app.m.pick_node {
        pick_node(app, ui, pen, screen);
    }
    if app.m.host_prompt.is_some() {
        host_prompt(app, ui, pen, screen);
    }
    if app.m.show_update {
        update_dialog(app, ui, pen, screen);
    }
}

/// `.danger-modal` (`z-index: 90`): drawn above normal modals (`20`) and context menus (`40`).
pub fn draw_danger(app: &mut App, ui: &mut Ui, pen: &Pen, screen: Rect) {
    if app.m.danger.is_some() {
        danger_dialog(app, ui, pen, screen);
    }
}

/// Draws a `.modal`: the backdrop and a centred card of `width` filled by `fill` (twice: once
/// to measure, once to draw). `fill` returns what the user did, in the drawing pass.
fn frame<R: Default>(app: &mut App, ui: &mut Ui, pen: &Pen, screen: Rect, salt: &'static str, width: f32, backdrop: Color32, fill: impl Fn(&mut App, &mut Col) -> R) -> (Response, R) {
    let id = Id::new(salt);
    pen.rect(screen, backdrop);
    // `click_and_drag` blocks drags from leaking through the backdrop to the title bar / sidebar.
    let back = ui.interact(screen, id, Sense::click_and_drag());
    let x = screen.center().x - width / 2.0 + 29.0;
    let h = {
        let mut c = Col::new(ui, pen, id, x, 0.0, width - 58.0, 10.0, false);
        fill(app, &mut c);
        c.height() + 58.0
    };
    let top = screen.center().y - h / 2.0;
    let card = rect(x - 29.0, top, width, h);
    pen.rbox(card, 14.0, pen.th.bg2, Some(pen.th.line));
    // The card stops clicks and drags before they reach the backdrop.
    ui.interact(card, id.with("card"), Sense::click_and_drag());
    let mut c = Col::new(ui, pen, id, x, top + 29.0, width - 58.0, 10.0, true);
    (back, fill(app, &mut c))
}

const SUBMIT: u8 = 1;
const CLOSE: u8 = 2;

fn folder_dialog(app: &mut App, ui: &mut Ui, pen: &Pen, screen: Rect) {
    let Some(parent) = app.m.folder_dlg.clone() else { return };
    let name_id = Id::new("folder.name");
    let (back, act) = frame(app, ui, pen, screen, "dlg.folder", 420.0, BACKDROP, |app, c| {
        if c.draw {
            app.take_focus(c.ui(), name_id);
        }
        c.h2(if parent.is_some() { "新建子分组" } else { "新建分组" });
        let r = c.label("分组名称", 35.0);
        let opts = EditOpts::new(theme::sans(13.0), c.pen.th.muted).placeholder("例如：生产环境");
        let mut name = std::mem::take(&mut app.m.folder_name);
        let out = c.input(app, r, name_id, &mut name, &opts, false);
        app.m.folder_name = name;
        let mut act = if out.enter { SUBMIT } else { 0 };
        let rs = c.card_actions(&[false, true]);
        if c.draw {
            let empty = app.m.folder_name.trim().is_empty();
            let create = crate::widgets::button(c.ui(), c.pen, Id::new("dlg.folder.create"), rs[0], &Btn::new("创建").primary().disabled(empty));
            let cancel = crate::widgets::button(c.ui(), c.pen, Id::new("dlg.folder.cancel"), rs[1], &Btn::new("取消"));
            act |= u8::from(create.clicked()) * SUBMIT;
            act |= u8::from(cancel.clicked()) * CLOSE;
        }
        act
    });
    let act = act | u8::from(back.clicked()) * CLOSE;
    if act & CLOSE != 0 {
        app.m.folder_dlg = None;
    } else if act & SUBMIT != 0 {
        app.submit_folder();
    }
}

fn project_dialog(app: &mut App, ui: &mut Ui, pen: &Pen, screen: Rect) {
    let name_id = Id::new("project.name");
    let (back, act) = frame(app, ui, pen, screen, "dlg.project", 420.0, BACKDROP, |app, c| {
        if c.draw {
            app.take_focus(c.ui(), name_id);
        }
        c.h2("新建项目");
        let r = c.label("项目名称", 35.0);
        let opts = EditOpts::new(theme::sans(13.0), c.pen.th.muted);
        let mut name = std::mem::take(&mut app.m.project_name);
        let out = c.input(app, r, name_id, &mut name, &opts, false);
        app.m.project_name = name;
        let mut act = if out.enter { SUBMIT } else { 0 };
        let rs = c.card_actions(&[false, true]);
        if c.draw {
            let empty = app.m.project_name.trim().is_empty();
            let create = crate::widgets::button(c.ui(), c.pen, Id::new("dlg.project.create"), rs[0], &Btn::new("创建").primary().disabled(empty));
            let cancel = crate::widgets::button(c.ui(), c.pen, Id::new("dlg.project.cancel"), rs[1], &Btn::new("取消"));
            act |= u8::from(create.clicked()) * SUBMIT;
            act |= u8::from(cancel.clicked()) * CLOSE;
        }
        act
    });
    let act = act | u8::from(back.clicked()) * CLOSE;
    if act & CLOSE != 0 {
        app.m.project_dlg = false;
    } else if act & SUBMIT != 0 && !app.m.project_name.trim().is_empty() {
        let p = ClusterProject { id: uuid::Uuid::new_v4().to_string(), folder_id: None, name: app.m.project_name.trim().to_owned(), notes: String::new(), sort_order: app.m.projects.len() as i64, updated_at: 0 };
        if app.be.upsert_project(&p).is_ok() {
            if let Ok(v) = app.be.list_projects() {
                app.m.projects = v;
            }
        }
        app.m.project_dlg = false;
        app.m.project_name.clear();
    }
}

fn pick_node(app: &mut App, ui: &mut Ui, pen: &Pen, screen: Rect) {
    let (back, picked) = frame(app, ui, pen, screen, "dlg.pick", 560.0, BACKDROP, |app, c| {
        c.h2("从常规运维选择会话");
        let sel = app.m.selected_project.clone();
        let items: Vec<(String, String)> = app
            .m
            .ops_sessions()
            .into_iter()
            .filter(|s| !app.m.project_nodes.iter().any(|n| Some(n.project_id.as_str()) == sel.as_deref() && n.session_id == s.id))
            .map(|s| (s.id.clone(), format!("{} · {}@{}", if s.name.is_empty() { &s.host } else { &s.name }, s.username, s.host)))
            .collect();
        // Items wrap inside the list; a scrollbar (if the list overflows) takes 15px of its width.
        let f16 = theme::sans(16.0);
        let lh = theme::line_h(16.0);
        let total = |hs: &[f32]| hs.iter().sum::<f32>() + 4.0 * hs.len().saturating_sub(1) as f32;
        let heights = |w: f32| -> Vec<f32> { items.iter().map(|(_, t)| 14.0 + c.pen.wrapped_h(t, f16, Wrap::Width(w - 26.0), Some(lh))).collect() };
        let mut hs = heights(c.w);
        let mut content_h = total(&hs);
        if content_h > 320.0 {
            hs = heights(c.w - scroller::SCROLLBAR_W);
            content_h = total(&hs);
        }
        let list = c.block(content_h.min(320.0));
        let mut picked = None;
        {
            let sc = Scroller::begin(&mut app.ui.pick_scroll, Id::new("dlg.pick.scroll"), list, content_h);
            let offset = sc.offset();
            let vis_w = sc.visible_w();
            if c.draw {
                let (tui, tpen, y0) = c.scrolled(list, offset, "dlg.pick.list");
                let mut y = 0.0;
                for (i, (sid, label)) in items.iter().enumerate() {
                    let r = rect(list.left(), y0 + y, vis_w, hs[i]);
                    y += hs[i] + 4.0;
                    if r.bottom() < list.top() || r.top() > list.bottom() {
                        continue;
                    }
                    let resp = tui.interact(r, Id::new("dlg.pick.item").with(i), Sense::click());
                    if resp.hovered() {
                        tui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                    }
                    tpen.rbox(r, 6.0, c.pen.th.bg, Some(if resp.hovered() { c.pen.th.acc } else { c.pen.th.line }));
                    tpen.wrapped(label, f16, c.pen.th.fg, pos2(r.left() + 13.0, r.top() + 7.0), Wrap::Width(r.width() - 26.0), Some(lh), text::Deco::default());
                    if resp.clicked() {
                        picked = Some(sid.clone());
                    }
                }
                sc.end(c.ui(), c.pen);
            }
        }
        let rs = c.card_actions(&[true]);
        if c.draw {
            let close = crate::widgets::button(c.ui(), c.pen, Id::new("dlg.pick.close"), rs[0], &Btn::new("关闭"));
            if close.clicked() {
                picked = Some(String::new());
            }
        }
        picked
    });
    let picked = picked.or_else(|| back.clicked().then(|| String::new()));
    if let Some(sid) = picked {
        app.m.pick_node = false;
        if !sid.is_empty() {
            if let Some(pid) = app.m.selected_project.clone() {
                let n = app.m.project_nodes.iter().filter(|x| x.project_id == pid).count() as i64;
                if app.be.add_project_node(&pid, &sid, n).is_ok() {
                    if let Ok(v) = app.be.list_project_nodes() {
                        app.m.project_nodes = v;
                    }
                }
            }
        }
    }
}

/// `pre.update-notes`: the release notes, `white-space: pre-wrap; max-height: 180px; overflow: auto`.
fn update_notes(app: &mut App, c: &mut Col, notes: &str) {
    let f13 = theme::sans(13.0);
    let lh = 13.0 * 1.5;
    let max_inner = 158.0; // border-box 180px - 2px border - 20px vertical padding
    let raw_h = c.pen.wrapped_h(notes, f13, Wrap::Pre(c.w - 26.0), Some(lh)).ceil();
    let overflow = raw_h > max_inner;
    let text_w = if overflow { (c.w - 26.0 - scroller::SCROLLBAR_W).max(1.0) } else { (c.w - 26.0).max(1.0) };
    let full_h = if overflow { c.pen.wrapped_h(notes, f13, Wrap::Pre(text_w), Some(lh)).ceil() } else { raw_h };
    let inner_h = full_h.min(max_inner);
    let outer = c.block(inner_h + 22.0);
    if c.draw {
        c.pen.rbox(outer, 8.0, c.pen.th.bg, Some(c.pen.th.line));
        let box_r = outer.shrink(1.0);
        let content_h = full_h + 20.0;
        let sc = Scroller::begin(&mut app.ui.update_notes_scroll, Id::new("dlg.update.notes"), box_r, content_h);
        let off = sc.offset();
        let vis_w = sc.visible_w();
        let (_nui, npen, y0) = c.scrolled(rect(box_r.left(), box_r.top(), vis_w, box_r.height()), off, "dlg.update.notes.in");
        npen.wrapped(notes, f13, c.pen.th.fg, pos2(box_r.left() + 12.0, y0 + 10.0), Wrap::Pre((vis_w - 24.0).max(1.0)), Some(lh), text::Deco::default());
        sc.end(c.ui(), c.pen);
    }
    c.space(12.0);
}

fn update_dialog(app: &mut App, ui: &mut Ui, pen: &Pen, screen: Rect) {
    let (back, act) = frame(app, ui, pen, screen, "dlg.update", 420.0, BACKDROP, |app, c| {
        c.h2("更新");
        let text = app.m.update_text.clone();
        c.para(&text, c.pen.th.muted);
        let newer = app.m.update_info.as_ref().map_or(false, |i| i.newer);
        if newer {
            if let Some(notes) = app.m.update_info.as_ref().filter(|i| !i.notes.is_empty()).map(|i| i.notes.clone()) {
                update_notes(app, c, &notes);
            }
        }
        if app.m.update_busy {
            // `.update-xfer`: the progress bar and a status line.
            let prog = app.m.update_prog.clone();
            let bar = c.block(10.0);
            if c.draw {
                let (value, max) = match &prog {
                    Some(p) if p.total > 0 => (p.transferred as f64, p.total as f64),
                    _ => (0.0, 0.0),
                };
                crate::widgets::progress(c.pen, bar, value, max);
            }
            c.gap_before(8.0);
            let line = match &prog {
                Some(p) if p.stage == "install" => "下载完成，正在安装，完成后会自动打开。".to_owned(),
                Some(p) if p.total > 0 => format!("已下载 {} / {}", crate::model::fmt_update_bytes(p.transferred), crate::model::fmt_update_bytes(p.total)),
                _ => "正在下载更新包…".to_owned(),
            };
            c.text_block(&line, theme::sans(16.0), c.pen.th.muted, theme::line_h(16.0));
            c.space(14.0);
        }
        let rs = if newer { c.card_actions(&[false, true]) } else { c.card_actions(&[true]) };
        let mut act = 0;
        if c.draw {
            let busy = app.m.update_busy;
            let mut i = 0;
            if newer {
                let b = crate::widgets::button(c.ui(), c.pen, Id::new("dlg.update.apply"), rs[i], &Btn::new(if busy { "正在更新…" } else { "确认更新" }).primary().disabled(busy));
                if b.clicked() {
                    act |= SUBMIT;
                }
                i += 1;
            }
            let b = crate::widgets::button(c.ui(), c.pen, Id::new("dlg.update.close"), rs[i], &Btn::new("关闭").disabled(busy));
            if b.clicked() {
                act |= CLOSE;
            }
        }
        act
    });
    let act = act | u8::from(back.clicked() && !app.m.update_busy) * CLOSE;
    if act & CLOSE != 0 {
        app.m.show_update = false;
    } else if act & SUBMIT != 0 {
        app.apply_update();
    }
}

fn host_prompt(app: &mut App, ui: &mut Ui, pen: &Pen, screen: Rect) {
    let Some(p) = app.m.host_prompt.clone() else { return };
    let (back, act) = frame(app, ui, pen, screen, "dlg.hostkey", 560.0, BACKDROP, |app, c| {
        let HostPrompt { mismatch, host, port, fingerprint, expected, .. } = &p;
        c.h2(if *mismatch { "主机密钥已变更" } else { "未知主机密钥" });
        let msg = if *mismatch { "该主机的指纹与保险库中记录的不一致。可能是服务器重装，也可能是中间人攻击。请核对后再决定是否替换。" } else { "首次连接该主机。请向管理员核对指纹，确认无误后再信任。" };
        if *mismatch {
            c.text_block(msg, theme::sans(16.0), c.pen.th.acc2, theme::line_h(16.0));
        } else {
            c.para(msg, c.pen.th.muted);
        }
        c.label("主机", 0.0);
        fp_box(c, &format!("{host}:{port}"), c.pen.th.acc);
        if let Some(e) = expected {
            c.label("已记录指纹", 0.0);
            fp_box(c, e, c.pen.th.muted);
        }
        c.label(if *mismatch { "当前指纹" } else { "SHA256 指纹" }, 0.0);
        let value = if fingerprint.is_empty() { "（握手未返回指纹，将在信任后写入）".to_owned() } else { fingerprint.clone() };
        fp_box(c, &value, c.pen.th.acc);
        let rs = c.button_row(35.0, &[false, true]);
        let mut act = 0;
        if c.draw {
            let ok = crate::widgets::button(c.ui(), c.pen, Id::new("dlg.hostkey.ok"), rs[0], &Btn::new(if *mismatch { "替换并连接" } else { "信任并连接" }).primary());
            let cancel = crate::widgets::button(c.ui(), c.pen, Id::new("dlg.hostkey.cancel"), rs[1], &Btn::new("取消"));
            act |= u8::from(ok.clicked()) * SUBMIT;
            act |= u8::from(cancel.clicked()) * CLOSE;
        }
        act
    });
    let act = act | u8::from(back.clicked()) * CLOSE;
    if act & CLOSE != 0 {
        app.m.host_prompt = None;
    } else if act & SUBMIT != 0 {
        app.retry_host_prompt();
    }
}

/// `.fp` on its own (the caption's `label` was reserved just before).
fn fp_box(c: &mut Col, value: &str, color: Color32) {
    let f = theme::mono(12.0);
    let lh = text::metrics(f).height();
    let h = c.pen.wrapped_h(value, f, Wrap::BreakAll(c.w - 20.0), Some(lh)).ceil();
    c.gap_before(0.0);
    let inner = c.boxed(8.0, 10.0, 10.0, h, false);
    if c.draw {
        c.pen.wrapped(value, f, color, inner.min, Wrap::BreakAll(inner.width()), Some(lh), text::Deco::default());
    }
}

fn danger_dialog(app: &mut App, ui: &mut Ui, pen: &Pen, screen: Rect) {
    let Some((sid, _)) = app.m.danger.clone() else { return };
    if app.ui.danger_h < 88.0 {
        app.ui.danger_h = 88.0;
    }
    let ta_h = app.ui.danger_h.clamp(88.0, (screen.height() * 0.5).max(88.0));
    let (back, act) = frame(app, ui, pen, screen, "dlg.danger", 560.0, danger_backdrop(), |app, c| {
        c.h2("AI 申请执行危险命令");
        c.text_block("该命令匹配危险策略，必须由你同意后才会发送到服务器。可先修正再同意，或拒绝让 AI 另寻方案。", theme::sans(16.0), c.pen.th.acc2, theme::line_h(16.0));
        let r = c.label("命令内容", ta_h);
        if c.draw {
            // The browser's own `textarea` look (dark scheme): grey field, light frame.
            c.pen.rbox(r, 2.0, Color32::from_rgb(0x3b, 0x3b, 0x3b), Some(Color32::from_rgb(0x85, 0x85, 0x85)));
            let f = theme::mono(13.3333);
            let lh = text::metrics(f).height();
            let inner_box = rect(r.left() + 1.0, r.top() + 1.0, (r.width() - 2.0).max(1.0), (r.height() - 2.0).max(1.0));
            let raw_h = c.pen.wrapped_h(&app.m.danger_cmd, f, Wrap::Pre((inner_box.width() - 4.0).max(1.0)), Some(lh)).ceil() + 4.0;
            let content_h = if raw_h > inner_box.height() {
                c.pen.wrapped_h(&app.m.danger_cmd, f, Wrap::Pre((inner_box.width() - 4.0 - scroller::SCROLLBAR_W).max(1.0)), Some(lh)).ceil() + 4.0
            } else {
                raw_h
            };
            let id = Id::new("dlg.danger.cmd");
            let mut cmd = std::mem::take(&mut app.m.danger_cmd);
            let mut pre = app.take_preedit(id);
            let sc = Scroller::begin(&mut app.ui.danger_scroll, Id::new("dlg.danger.scroll"), inner_box, content_h);
            let scroll_off = sc.offset();
            let vis_w = sc.visible_w();
            let mut opts = EditOpts::new(f, Color32::WHITE).colors(Color32::WHITE, Color32::WHITE).multiline();
            opts.scroll = scroll_off;
            let inner = rect(r.left() + 3.0, r.top() + 3.0, (vis_w - 4.0).max(1.0), (r.height() - 6.0).max(1.0));
            let pen: &Pen = c.pen;
            let out = crate::edit::edit(c.ui_mut(), pen, id, inner, &mut cmd, &opts, &mut pre, false);
            sc.end(c.ui(), c.pen);
            // Keep the caret visible when typing past the bottom/top edge.
            if out.focused && out.changed {
                let top = out.caret_row_top;
                let bot = top + out.row_h;
                if bot > app.ui.danger_scroll.offset + inner.height() {
                    app.ui.danger_scroll.offset = (bot - inner.height()).max(0.0);
                } else if top < app.ui.danger_scroll.offset {
                    app.ui.danger_scroll.offset = top;
                }
            }
            app.put_preedit(id, pre);
            app.m.danger_cmd = cmd;
            // Interactive vertical resize grip (`resize: vertical`).
            let grip_r = rect(r.right() - 14.0, r.bottom() - 14.0, 14.0, 14.0);
            let gr = c.ui().interact(grip_r, Id::new("dlg.danger.grip"), Sense::drag());
            if gr.hovered() || gr.dragged() {
                c.ui().ctx().set_cursor_icon(egui::CursorIcon::ResizeVertical);
            }
            if gr.dragged() {
                app.ui.danger_h = (app.ui.danger_h + gr.drag_delta().y).clamp(88.0, (screen.height() * 0.5).max(88.0));
            }
            grip(c.pen, r);
        }
        let rs = c.card_actions(&[false, true]);
        let mut act = 0;
        if c.draw {
            let yes = crate::widgets::button(c.ui(), c.pen, Id::new("dlg.danger.yes"), rs[0], &Btn::new("同意").primary());
            let no = crate::widgets::button(c.ui(), c.pen, Id::new("dlg.danger.no"), rs[1], &Btn::new("拒绝"));
            act |= u8::from(yes.clicked() || no.clicked()) * CLOSE;
            act |= u8::from(yes.clicked()) * SUBMIT;
        }
        act
    });
    let _ = (back, sid);
    if act & CLOSE != 0 {
        // Both answers close the dialog; only "同意" approves the (possibly edited) command.
        if let Some((id, _)) = app.m.danger.take() {
            let _ = crate::ai::ai_danger_reply(&app.be, id, act & SUBMIT != 0, app.m.danger_cmd.clone());
        }
    }
}

/// The resize grip of a `textarea`: two short light/dark diagonal strokes in the corner.
fn grip(pen: &Pen, r: Rect) {
    let light = Color32::from_rgb(0xad, 0xad, 0xad);
    let dark = Color32::from_rgb(0x58, 0x58, 0x58);
    for k in 0..2 {
        let n = 3 - k;
        for i in 0..n {
            let x = r.right() - 3.0 - 4.0 * k as f32 - i as f32;
            let y = r.bottom() - 3.0 - i as f32;
            pen.rect(rect(x, y, 1.0, 1.0), light);
            pen.rect(rect(x, y + 1.0, 1.0, 1.0), dark);
        }
    }
}
