//! The sidebar (port of the `<aside>` in `App.tsx`): workspace buttons, the session tree with
//! drag & drop, and the inspected session's details.

use eframe::egui::{self, Id, Pos2, Rect, Sense, Ui};

use crate::app::App;
use crate::icons::{self, Icon};
use crate::kit::{pos2, rect, Pen};
use crate::model::{self, Model, TreeDrag, Workspace};
use crate::scroller::{self, Scroller};
use crate::text::{self, Deco, Wrap};
use crate::theme::{self, alpha, TILE_BG, TILE_FG};

pub const W: f32 = 280.0;
const X0: f32 = 14.0;
const CW: f32 = 251.0;
const HEAD_H: f32 = 29.0;
const SESS_H: f32 = 44.0;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum RowKind {
    Folder,
    Session,
    Project,
    Node,
}

/// One row of the tree, in tree order.
#[derive(Clone)]
pub struct TreeRow {
    pub kind: RowKind,
    pub id: String,
    /// Node rows: the project they belong to.
    pub project: Option<String>,
    pub open: bool,
    pub depth: usize,
    /// Top of the row, relative to the top of the list content.
    pub top: f32,
    pub name: String,
    pub caption: String,
    /// Hover tooltip (`username@host:port` for sessions/nodes).
    pub tip: String,
    pub live: bool,
    /// The active tab is a connection of this session.
    pub on: bool,
}

/// A drop target (`data-drop`): a folder / project head, its child list, or the root list.
#[derive(Clone)]
pub struct Zone {
    /// Nesting depth; deeper zones win the hit test.
    pub depth: usize,
    pub y: f32,
    pub h: f32,
    pub id: String,
    pub root: bool,
}

struct Builder<'a> {
    m: &'a Model,
    rows: Vec<TreeRow>,
    zones: Vec<Zone>,
    y: f32,
}

fn push_session(b: &mut Builder, id: &str, project: Option<&str>, depth: usize) {
    let Some(s) = b.m.session(id) else { return };
    let node = project.is_some();
    b.rows.push(TreeRow {
        kind: if node { RowKind::Node } else { RowKind::Session },
        id: s.id.clone(),
        project: project.map(|p| p.to_owned()),
        open: false,
        depth,
        top: b.y,
        name: if s.name.is_empty() { s.host.clone() } else { s.name.clone() },
        caption: model::session_caption(s),
        tip: format!("{}@{}:{}", s.username, s.host, s.port),
        live: b.m.is_live(&s.id),
        // `renderNode` in App.tsx never adds `.on` (only Ops `renderSession` highlights active tab).
        on: !node && b.m.current_id().and_then(|c| b.m.tab(c)).and_then(|t| t.saved_id.as_deref()) == Some(s.id.as_str()),
    });
    b.y += SESS_H;
}

fn push_folder(b: &mut Builder, folders: &[&ferra_core::store::Folder], f: &ferra_core::store::Folder, depth: usize) {
    let open = b.m.expanded.get(&f.id).copied().unwrap_or(false);
    b.rows.push(TreeRow { kind: RowKind::Folder, id: f.id.clone(), project: None, open, depth, top: b.y, name: f.name.clone(), caption: String::new(), tip: String::new(), live: false, on: false });
    let head = b.y;
    b.y += HEAD_H;
    b.zones.push(Zone { depth: depth + 1, y: head, h: HEAD_H, id: f.id.clone(), root: false });
    if open {
        b.y += 2.0;
        let kids = b.y;
        for cf in model::folder_children(folders, Some(&f.id)) {
            push_folder(b, folders, cf, depth + 1);
        }
        let fid = f.id.as_str();
        if b.m.workspace == Workspace::Ops {
            let ids: Vec<String> = b.m.ops_sessions().into_iter().filter(|s| s.folder_id.as_deref() == Some(fid)).map(|s| s.id.clone()).collect();
            for id in ids.iter() {
                push_session(b, id, None, depth + 1);
            }
        } else {
            let pids: Vec<String> = b.m.projects.iter().filter(|p| p.folder_id.as_deref() == Some(fid)).map(|p| p.id.clone()).collect();
            for id in pids.iter() {
                push_project(b, folders, id, depth + 1);
            }
        }
        // `ul.sess.nested`: 2px padding above the children, 4px below.
        b.zones.push(Zone { depth: depth + 1, y: kids, h: b.y - kids + 4.0, id: f.id.clone(), root: false });
        b.y += 4.0;
    }
}

fn push_project(b: &mut Builder, folders: &[&ferra_core::store::Folder], id: &str, depth: usize) {
    let Some(p) = b.m.project(id) else { return };
    let open = b.m.expanded.get(&p.id).copied().unwrap_or(false) || b.m.selected_project.as_deref() == Some(id);
    b.rows.push(TreeRow { kind: RowKind::Project, id: p.id.clone(), project: None, open, depth, top: b.y, name: p.name.clone(), caption: String::new(), tip: String::new(), live: false, on: b.m.selected_project.as_deref() == Some(id) });
    let head = b.y;
    b.y += HEAD_H;
    b.zones.push(Zone { depth: depth + 1, y: head, h: HEAD_H, id: format!("project:{}", p.id), root: false });
    if open {
        b.y += 2.0;
        let kids = b.y;
        let ids: Vec<String> = b.m.project_nodes.iter().filter(|n| n.project_id == p.id).map(|n| n.session_id.clone()).collect();
        for sid in ids.iter() {
            push_session(b, sid, Some(&p.id), depth + 1);
        }
        b.zones.push(Zone { depth: depth + 1, y: kids, h: b.y - kids + 4.0, id: format!("project:{}", p.id), root: false });
        b.y += 4.0;
    }
}

/// The rows, the drop zones and the content height of the tree for the current workspace.
pub fn build(m: &Model) -> (Vec<TreeRow>, Vec<Zone>, f32) {
    let folders = m.kind_folders();
    let mut b = Builder { m, rows: Vec::new(), zones: Vec::new(), y: 0.0 };
    for f in model::folder_children(&folders, None) {
        push_folder(&mut b, &folders, f, 0);
    }
    if m.workspace == Workspace::Ops {
        let ids: Vec<String> = m.ops_sessions().into_iter().filter(|s| s.folder_id.is_none()).map(|s| s.id.clone()).collect();
        for id in ids.iter() {
            push_session(&mut b, id, None, 0);
        }
    } else {
        let ids: Vec<String> = m.projects.iter().filter(|p| p.folder_id.is_none()).map(|p| p.id.clone()).collect();
        for id in ids.iter() {
            push_project(&mut b, &folders, id, 0);
        }
    }
    let h = b.y;
    b.zones.push(Zone { depth: 0, y: 0.0, h: 0.0, id: "root".into(), root: true });
    (b.rows, b.zones, h)
}

/// Topmost drop zone under `pos` that accepts `item` (like `elementsFromPoint` + `closest`).
pub fn hit_zone(zones: &[(usize, Rect, String)], pos: Pos2, item: &TreeDrag, folders: &[ferra_core::store::Folder]) -> Option<String> {
    for (_, r, id) in zones {
        if !r.contains(pos) {
            continue;
        }
        if item.kind == model::DragKind::Folder && id != "root" && model::folder_is_self_or_descendant(folders, &item.id, id) {
            continue;
        }
        return Some(id.clone());
    }
    None
}

enum Ev {
    Click(usize),
    DClick(usize),
    Ctx(usize, Pos2),
    BlankCtx(Pos2),
    Conn(String),
    DeleteSession(String),
    DeleteFolder(String),
    AddChild(String),
    DeleteProject(String),
    Drag(TreeDrag, String),
}

/// Draws the sidebar in `area` (from the top of the window, below the title bar).
pub fn draw(app: &mut App, ui: &mut Ui, pen: &Pen, area: Rect) {
    let th = &pen.th;
    pen.rect(area, th.bg2);
    pen.rect(rect(area.right() - 1.0, area.top(), 1.0, area.height()), th.line);
    let top = area.top() + 14.0;
    let f16 = theme::sans(16.0);
    let ops = app.m.workspace == Workspace::Ops;

    // Workspace buttons: the primary one takes the remaining width (`flex: 1`).
    let (p_label, s_label) = if ops { ("新建会话", "项目集群") } else { ("新建项目", "常规运维") };
    let s_w = 26.0 + text::text_width(s_label, f16);
    let p_w = CW - 8.0 - s_w;
    let pr = rect(X0, top, p_w, 35.0);
    let sr = rect(X0 + p_w + 8.0, top, s_w, 35.0);
    let r1 = crate::widgets::button(ui, pen, Id::new("side.primary"), pr, &crate::widgets::Btn::new(p_label).primary());
    let r2 = crate::widgets::button(ui, pen, Id::new("side.switch"), sr, &crate::widgets::Btn::new(s_label));
    if r1.clicked() {
        if ops {
            app.open_new_session(false);
        } else {
            app.m.project_name.clear();
            app.m.project_dlg = true;
            app.ui.focus = Some(Id::new("project.name"));
        }
    }
    if r2.clicked() {
        if ops {
            app.m.workspace = Workspace::Cluster;
            app.m.inspected_id = None;
        } else {
            app.m.workspace = Workspace::Ops;
            app.m.selected_project = None;
        }
    }

    // Section label: 11px, letter-spaced, muted.
    let f11 = theme::sans(11.0);
    let nav = if ops { "会话" } else { "集群" };
    text::paint_block(&pen.ctx, &pen.p, f11, &text::layout(&text::shape(nav, f11), f11, Wrap::None, 0.12 * 11.0), 0..1, th.muted, pos2(X0, top + 45.0), None, Deco::default());

    // Info panel height decides how tall the list is.
    let info_h = info_height(&app.m);
    let list_top = area.top() + 84.0;
    let info_bottom = area.bottom() - 14.0;
    let info_top = info_bottom - info_h;
    let list = rect(X0, list_top, CW, (info_top - 10.0 - list_top).max(0.0));

    let occluded = app.body_occluded();
    let (rows, zones, content_h) = build(&app.m);
    let sc = Scroller::begin(&mut app.ui.tree_scroll, Id::new("side.tree.scroll"), list, content_h);
    let vis_w = sc.visible_w();
    let offset = sc.offset();
    let (mut tui, tpen, y0) = scroller::scrolled(ui, pen, list, offset, "side.tree.rows");
    let mut evs: Vec<Ev> = Vec::new();
    // Right-click on the empty part of the list: the menu with "新增分组". The rows come after it,
    // so they keep their own context menus.
    let blank = tui.interact(list, Id::new("side.tree.blank"), Sense::click());
    if blank.secondary_clicked() {
        evs.push(Ev::BlankCtx(ui.input(|i| i.pointer.interact_pos()).unwrap_or(list.center())));
    }
    let dragging = app.m.drag_id.clone();
    let drop_id = app.m.drop_id.clone();
    let mut tip: Option<(Id, String)> = None;
    // Propagate `.dragging` down to all visible child rows inside a dragged folder/project.
    let mut dim_row: Vec<bool> = Vec::with_capacity(rows.len());
    let mut dim_depth: Option<usize> = None;
    for row in rows.iter() {
        if let Some(d) = dim_depth {
            if row.depth <= d {
                dim_depth = None;
            }
        }
        let is_dragged = dragging.as_deref() == Some(row.id.as_str());
        if is_dragged {
            dim_depth = Some(row.depth);
        }
        dim_row.push(is_dragged || dim_depth.is_some());
    }
    for (i, row) in rows.iter().enumerate() {
        let x = X0 + 8.0 * row.depth as f32;
        let w = vis_w - 8.0 * row.depth as f32;
        let is_sess = matches!(row.kind, RowKind::Session | RowKind::Node);
        let r = rect(x, y0 + row.top, w, if is_sess { SESS_H } else { HEAD_H });
        let id = Id::new("side.row").with(i);
        let resp = tui.interact(r, id, Sense::click_and_drag());
        let hovered = !occluded && resp.hovered();
        if hovered {
            tui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            if !row.tip.is_empty() {
                tip = Some((id, row.tip.clone()));
            }
        }
        let dim = dim_row[i];
        let drag_primary = resp.drag_started_by(egui::PointerButton::Primary);
        let btns = row_buttons(pen, r, row);
        let on_button = ui.input(|i| i.pointer.press_origin()).map_or(false, |p| btns.iter().any(|b| b.contains(p)));
        if drag_primary && !on_button {
            evs.push(Ev::Drag(drag_of(row), row.name.clone()));
        }
        // `Sense::click_and_drag()` can suppress `clicked()` when the pointer jitters 1–5px
        // (below the 6px tree drag threshold). Treat such a non-drag release inside the row as a click.
        let released_no_drag = resp.drag_stopped_by(egui::PointerButton::Primary)
            && !on_button
            && ui.input(|i| {
                i.pointer
                    .latest_pos()
                    .zip(i.pointer.press_origin())
                    .map_or(false, |(p, o)| r.contains(p) && p.distance(o) < 6.0)
            });
        if resp.double_clicked() && is_sess {
            evs.push(Ev::DClick(i));
        } else if (resp.clicked() && !on_button) || released_no_drag {
            evs.push(Ev::Click(i));
        }
        // Only sessions and nodes have a context menu (a right-click on a folder does nothing).
        if resp.secondary_clicked() && is_sess {
            evs.push(Ev::Ctx(i, ui.input(|i| i.pointer.interact_pos()).unwrap_or(r.center())));
        }
        if is_sess {
            draw_session(&tpen, r, row, hovered, dim);
        } else {
            let dropped = drop_id.as_deref() == Some(zone_id(row).as_str());
            draw_head(&tpen, r, row, hovered, dim, dropped);
        }
    }
    // The row buttons come after the rows: they win clicks on them.
    // The rows are nested like the DOM: `<li class="folder">` wraps both `.folder-head` and its
    // children, so hovering any row reveals buttons on itself, its enclosing folders, and any
    // descendants of a hovered folder (`.sess li:hover .icon-btn`).
    let pointer = if occluded { None } else { ui.input(|i| i.pointer.interact_pos()) };
    let mut show: Vec<bool> = vec![false; rows.len()];
    let mut ancestors: Vec<usize> = Vec::new();
    let mut hovered_anc: Vec<bool> = Vec::new();
    for (i, row) in rows.iter().enumerate() {
        let d = row.depth;
        ancestors.truncate(d);
        hovered_anc.truncate(d);
        let r = rect(X0 + 8.0 * d as f32, y0 + row.top, vis_w - 8.0 * d as f32, if matches!(row.kind, RowKind::Session | RowKind::Node) { SESS_H } else { HEAD_H });
        let here = pointer.map_or(false, |p| list.contains(p) && r.contains(p));
        if here {
            show[i] = true;
            for &ai in &ancestors {
                show[ai] = true;
            }
        } else if hovered_anc.iter().any(|&h| h) {
            show[i] = true;
        }
        ancestors.push(i);
        hovered_anc.push(here);
    }
    // Any ancestor folder whose subtree is hovered also reveals its siblings/children (CSS `li.folder:hover .icon-btn`).
    let mut folder_lit: Vec<bool> = Vec::new();
    for (i, row) in rows.iter().enumerate() {
        let d = row.depth;
        folder_lit.truncate(d);
        if folder_lit.iter().any(|&h| h) {
            show[i] = true;
        }
        folder_lit.push(show[i] && matches!(row.kind, RowKind::Folder | RowKind::Project));
    }
    for (i, row) in rows.iter().enumerate() {
        let x = X0 + 8.0 * row.depth as f32;
        let w = vis_w - 8.0 * row.depth as f32;
        let is_sess = matches!(row.kind, RowKind::Session | RowKind::Node);
        let r = rect(x, y0 + row.top, w, if is_sess { SESS_H } else { HEAD_H });
        let hovered_row = show[i];
        let row_op = if dim_row[i] { 0.45 } else { 1.0 };
        if is_sess {
            // A project node (`renderNode`) has only the connect button, no delete button.
            let node = row.kind == RowKind::Node;
            let conn = rect(if node { r.right() - 8.0 - 22.0 } else { r.right() - 8.0 - 22.0 - 8.0 - del_w(pen) }, r.top() + 11.0, 22.0, 22.0);
            let cid = Id::new("side.conn").with(i);
            let cr = tui.interact(conn, cid, Sense::click());
            if !occluded && cr.hovered() {
                tui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                tip = Some((cid, if row.live { "断开连接" } else { "连接" }.to_owned()));
            }
            draw_conn(&tpen, conn, row.live, !occluded && cr.hovered(), row_op);
            if cr.clicked() {
                evs.push(Ev::Conn(row.id.clone()));
            }
            // `button.icon-btn`: no border, padding 0 6px, so a 21px line box centred in the row.
            if !node {
                let del = rect(r.right() - 8.0 - del_w(pen), r.top() + 11.5, del_w(pen), 21.0);
                let did = Id::new("side.del").with(i);
                let dr = tui.interact(del, did, Sense::click());
                if !occluded && dr.hovered() {
                    tui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                    tip = Some((did, "删除".to_owned()));
                }
                draw_x_button(&tpen, del, hovered_row, !occluded && dr.hovered(), false, row_op);
                if dr.clicked() {
                    evs.push(Ev::DeleteSession(row.id.clone()));
                }
            }
        } else {
            let bx = r.right() - 8.0 - del_w(pen);
            let del = rect(bx, r.top() + 4.0, del_w(pen), 21.0);
            let did = Id::new("side.fdel").with(i);
            let dr = tui.interact(del, did, Sense::click());
            if !occluded && dr.hovered() {
                tui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                tip = Some((did, if row.kind == RowKind::Project { "删除项目" } else { "删除分组" }.to_owned()));
            }
            let add = if row.kind == RowKind::Folder { rect(bx - 8.0 - add_w(pen), r.top() + 4.0, add_w(pen), 21.0) } else { rect(0.0, 0.0, 0.0, 0.0) };
            let aid = Id::new("side.add").with(i);
            let ar = tui.interact(add, aid, Sense::click());
            if !occluded && row.kind == RowKind::Folder && ar.hovered() {
                tui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                tip = Some((aid, "新建子分组".to_owned()));
            }
            draw_x_button(&tpen, del, hovered_row, !occluded && dr.hovered(), false, row_op);
            if row.kind == RowKind::Folder {
                draw_x_button(&tpen, add, hovered_row, !occluded && ar.hovered(), true, row_op);
            }
            if dr.clicked() {
                if row.kind == RowKind::Project {
                    evs.push(Ev::DeleteProject(row.id.clone()));
                } else {
                    evs.push(Ev::DeleteFolder(row.id.clone()));
                }
            }
            if ar.clicked() {
                evs.push(Ev::AddChild(row.id.clone()));
            }
        }
    }
    drop(tui);
    // Drop targets in screen coordinates, clipped to the visible `list`, innermost first.
    let mut szones: Vec<(usize, Rect, String)> = zones
        .iter()
        .filter_map(|z| {
            let r = if z.root {
                list
            } else {
                // `z.depth` is `row.depth + 1` (so top-level folders have z.depth == 1, row at X0).
                let indent = 8.0 * z.depth.saturating_sub(1) as f32;
                rect(X0 + indent, y0 + z.y, vis_w - indent, z.h).intersect(list)
            };
            r.is_positive().then(|| (z.depth, r, z.id.clone()))
        })
        .collect();
    szones.sort_by(|a, b| b.0.cmp(&a.0));
    if app.m.drop_id.as_deref() == Some("root") {
        pen.dash_ring(list, 8.0, alpha(theme::TEAL, 0.35));
    }
    sc.end(ui, pen);
    if let Some((tid, txt)) = tip {
        app.set_tip(tid, txt);
    }
    app.ui.tree_zones = szones;

    // Session details.
    draw_info(app, ui, pen, rect(X0 - 2.0, info_top, CW + 4.0, info_h));

    // Apply what the rows asked for.
    let had_evs = !evs.is_empty();
    for ev in evs {
        match ev {
            Ev::Click(i) => {
                let row = &rows[i];
                match row.kind {
                    RowKind::Folder => {
                        if app.m.skip_folder_click {
                            app.m.skip_folder_click = false;
                        } else {
                            let v = !app.m.expanded.get(&row.id).copied().unwrap_or(false);
                            app.m.expanded.insert(row.id.clone(), v);
                        }
                    }
                    RowKind::Project => {
                        if app.m.skip_folder_click {
                            app.m.skip_folder_click = false;
                        } else {
                            app.m.selected_project = Some(row.id.clone());
                            app.m.cluster_overview = true;
                            app.m.expanded.insert(row.id.clone(), true);
                        }
                    }
                    RowKind::Session | RowKind::Node => {
                        if app.m.skip_session_click {
                            app.m.skip_session_click = false;
                        } else {
                            app.m.inspected_id = Some(row.id.clone());
                        }
                    }
                }
            }
            Ev::DClick(i) => {
                app.m.skip_session_click = false;
                app.m.inspected_id = Some(rows[i].id.clone());
                if let Some(s) = app.m.session(&rows[i].id).cloned() {
                    app.open_saved(&s, false);
                }
            }
            Ev::Ctx(i, p) => {
                app.m.blank_ctx = None;
                app.m.inspected_id = Some(rows[i].id.clone());
                app.m.ctx = Some((p.x, p.y, rows[i].id.clone()));
            }
            Ev::BlankCtx(p) => {
                app.m.ctx = None;
                app.m.blank_ctx = Some((p.x, p.y));
            },
            Ev::Conn(id) => {
                app.m.inspected_id = Some(id.clone());
                app.toggle_session_conn(&id);
            }
            Ev::DeleteSession(id) => app.ask_confirm(crate::model::Confirm::DeleteSession(id)),
            Ev::DeleteFolder(id) => app.ask_confirm(crate::model::Confirm::DeleteFolder(id)),
            Ev::DeleteProject(id) => app.ask_confirm(crate::model::Confirm::DeleteProject(id)),
            Ev::AddChild(id) => app.add_folder(Some(&id)),
            Ev::Drag(item, label) => app.begin_drag(item, label),
        }
    }
    app.m.skip_folder_click = false;
    app.m.skip_session_click = false;
    if had_evs {
        ui.ctx().request_repaint();
    }
}

fn zone_id(row: &TreeRow) -> String {
    if row.kind == RowKind::Project {
        format!("project:{}", row.id)
    } else {
        row.id.clone()
    }
}

fn drag_of(row: &TreeRow) -> TreeDrag {
    TreeDrag {
        kind: match row.kind {
            RowKind::Folder => model::DragKind::Folder,
            RowKind::Project => model::DragKind::Project,
            RowKind::Node => model::DragKind::Node,
            RowKind::Session => model::DragKind::Session,
        },
        id: row.id.clone(),
        extra: row.project.clone(),
    }
}

fn del_w(pen: &Pen) -> f32 {
    12.0 + text::text_width("×", theme::sans(16.0))
}

fn add_w(pen: &Pen) -> f32 {
    12.0 + text::text_width("+", theme::sans(16.0))
}

fn conn_w(_pen: &Pen) -> f32 {
    22.0
}

/// Rects of the buttons of a row (a drag must not start on them).
fn row_buttons(pen: &Pen, r: Rect, row: &TreeRow) -> Vec<Rect> {
    let mut out = Vec::new();
    match row.kind {
        RowKind::Session => {
            out.push(rect(r.right() - 8.0 - 22.0 - 8.0 - del_w(pen), r.top() + 11.0, 22.0, 22.0));
            out.push(rect(r.right() - 8.0 - del_w(pen), r.top() + 11.5, del_w(pen), 21.0));
        }
        RowKind::Node => {
            out.push(rect(r.right() - 8.0 - 22.0, r.top() + 11.0, 22.0, 22.0));
        }
        RowKind::Folder => {
            out.push(rect(r.right() - 8.0 - del_w(pen), r.top() + 4.0, del_w(pen), 21.0));
            out.push(rect(r.right() - 8.0 - del_w(pen) - 8.0 - add_w(pen), r.top() + 4.0, add_w(pen), 21.0));
        }
        RowKind::Project => {
            out.push(rect(r.right() - 8.0 - del_w(pen), r.top() + 4.0, del_w(pen), 21.0));
        }
    }
    out
}

// ---------------------------------------------------------------- rows

/// `li`: [spacer 16] [logo 16] [name / caption] [connect 22] [×].
fn draw_session(pen: &Pen, r: Rect, row: &TreeRow, hovered: bool, dragging: bool) {
    let th = &pen.th;
    let op = if dragging { 0.45 } else { 1.0 };
    if row.on {
        pen.rbox(r, 8.0, model::with_opacity(alpha(theme::TEAL, 0.18), op), None);
        pen.ring(r, 8.0, 1.0, 1.0, model::with_opacity(alpha(theme::TEAL, 0.5), op));
    } else if hovered {
        pen.rbox(r, 8.0, model::with_opacity(th.bg3, op), None);
    }
    let x = r.left() + 8.0;
    let tile = rect(x + 24.0, r.top() + 14.0, 16.0, 16.0);
    let (bg, fg) = if row.live { (th.acc, theme::ON_ACC) } else { (TILE_BG, TILE_FG) };
    if row.live {
        pen.ring(tile.expand(2.0), 5.0, 0.0, 2.0, model::with_opacity(alpha(th.acc, 0.40), op));
    }
    pen.rbox(tile, 3.0, model::with_opacity(bg, op), None);
    crate::widgets::label_centered(pen, "Fs", theme::black(7.0), model::with_opacity(fg, op), tile);
    let text_x = x + 48.0;
    let tail = if row.kind == RowKind::Node { 8.0 + 22.0 + 8.0 } else { 8.0 + del_w(pen) + 8.0 + 22.0 + 8.0 };
    let max_w = (r.right() - tail - text_x).max(0.0);
    pen.text_ellipsis(&row.name, theme::bold(16.0), model::with_opacity(th.fg, op), pos2(text_x, r.top() + 4.0), max_w);
    pen.text_ellipsis(&row.caption, theme::sans(11.0), model::with_opacity(th.muted, op), pos2(text_x, r.top() + 25.0), max_w);
}

/// `.folder-head`: [chevron 16] [folder icon 16] [name] [+] [×].
fn draw_head(pen: &Pen, r: Rect, row: &TreeRow, hovered: bool, dragging: bool, dropped: bool) {
    let th = &pen.th;
    let op = if dragging { 0.45 } else { 1.0 };
    if row.on || dropped {
        pen.rbox(r, 8.0, model::with_opacity(alpha(theme::TEAL, 0.18), op), None);
    } else if hovered {
        pen.rbox(r, 8.0, model::with_opacity(th.bg3, op), None);
    }
    let x = r.left() + 8.0;
    let f12 = theme::sans(12.0);
    let glyph = if row.open { "▾" } else { "▸" };
    let adv = text::text_width(glyph, f12);
    // Measured in the reference: the chevron's baseline is 13.5 below the toggle's top (its
    // text box is the full 16px cell), i.e. 10.5 below this line box's top.
    pen.line(glyph, f12, model::with_opacity(th.muted, op), pos2(x + (16.0 - adv) / 2.0, r.top() + 9.5), Some(12.0), 0.0);
    let ico = icons::centered(pen, rect(x + 24.0, r.top() + 6.5, 16.0, 16.0), 16.0);
    let icon = if row.kind == RowKind::Project { Icon::ProjectFolder } else { Icon::Folder };
    icons::draw(pen, icon, ico, model::with_opacity(alpha(th.acc, 0.9), op));
    let text_x = x + 48.0;
    let tail = 8.0 + del_w(pen) + 8.0 + if row.kind == RowKind::Folder { add_w(pen) + 8.0 } else { 0.0 };
    pen.text_ellipsis(&row.name, theme::bold(16.0), model::with_opacity(th.fg, op), pos2(text_x, r.top() + 4.0), (r.right() - tail - text_x).max(0.0));
}

/// `.icon-btn`: invisible until the row is hovered. `add` is the "+" of a folder head.
fn draw_x_button(pen: &Pen, r: Rect, row_hovered: bool, btn_hovered: bool, add: bool, row_op: f32) {
    let opacity = (if btn_hovered { 1.0 } else if row_hovered { 0.7 } else { 0.0 }) * row_op;
    if opacity <= 0.0 {
        return;
    }
    let th = &pen.th;
    let color = if btn_hovered { if add { th.acc } else { th.danger } } else { th.fg };
    let s = if add { "+" } else { "×" };
    pen.text(s, theme::sans(16.0), model::with_opacity(color, opacity), pos2(r.left() + 6.0, r.top()));
}

/// `.sess-conn`: 22x22 round-cornered button with the connect / disconnect mark.
fn draw_conn(pen: &Pen, r: Rect, live: bool, hovered: bool, row_op: f32) {
    let th = &pen.th;
    let (color, op) = match (live, hovered) {
        (false, false) => (th.muted, 0.85 * row_op),
        (false, true) => (th.acc, row_op),
        (true, false) => (th.acc, row_op),
        (true, true) => (th.danger, row_op),
    };
    if hovered {
        let bg = if live { th.danger } else { th.acc };
        pen.rbox(r, 6.0, model::with_opacity(alpha(bg, 0.14), op), None);
    }
    icons::draw(pen, if live { Icon::Disconnect } else { Icon::Connect }, rect(r.left() + 4.0, r.top() + 4.0, 14.0, 14.0), model::with_opacity(color, op));
}

// ---------------------------------------------------------------- details

/// Height of `.sess-info` for the active or inspected session (at least 118px).
fn info_height(m: &Model) -> f32 {
    if m.displayed_session_info().is_none() {
        return 118.0;
    }
    let line = 12.0 * 1.35;
    let text_row = 14.0 + line;
    let copy_row = 14.0 + 18.0;
    1.0 + 6.0 + text_row * 3.0 + copy_row * 2.0 + 4.0
}

/// `.sess-info`: name, IP, user, port and notes of the active terminal or clicked session.
fn draw_info(app: &mut App, ui: &mut Ui, pen: &Pen, r: Rect) {
    let th = &pen.th;
    pen.edge(r, crate::kit::Side4::Top, th.line);
    let Some(s) = app.m.displayed_session_info() else { return };
    let f12 = theme::sans(12.0);
    let line = 12.0 * 1.35;
    let notes = s.notes.trim();
    let rows: [(String, String, bool); 5] = [
        ("名称".into(), if s.name.is_empty() { s.host.clone() } else { s.name.clone() }, false),
        ("IP".into(), s.host.trim().to_owned(), true),
        ("用户名".into(), s.username.trim().to_owned(), true),
        ("端口".into(), if s.port == 0 { "—".into() } else { s.port.to_string() }, false),
        ("描述".into(), if notes.is_empty() { "—".into() } else { notes.to_owned() }, false),
    ];
    let now = ui.input(|i| i.time);
    app.ui.copied.retain(|_, until| *until > now);
    if let Some(&soonest) = app.ui.copied.values().min_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal)) {
        ui.ctx().request_repaint_after(std::time::Duration::from_secs_f64((soonest - now).max(0.05)));
    }
    let mut y = r.top() + 7.0;
    for (i, (dt, dd, copy)) in rows.iter().enumerate() {
        let has_button = *copy && !dd.is_empty();
        let shown = if dd.is_empty() { "—" } else { dd.as_str() };
        let h = if has_button { 18.0 } else { line };
        let cy = y + 7.0;
        let ty = cy + (h - line) / 2.0;
        let dt_font = if dt.is_ascii() { theme::semi(12.0) } else { f12 };
        pen.text(dt, dt_font, th.muted, pos2(r.left(), ty));
        let dd_x = r.left() + 52.0;
        let val_w = r.width() - 52.0 - if has_button { 8.0 + 18.0 } else { 0.0 };
        pen.text_ellipsis(shown, f12, th.fg, pos2(dd_x, ty), val_w);
        // `EllipsisHint`: show the full description on hover when truncated.
        if i == 4 && !notes.is_empty() && text::text_width(shown, f12) > val_w + 0.5 {
            let vid = Id::new("side.info.notes");
            if ui.interact(rect(dd_x, cy, val_w, h), vid, Sense::hover()).hovered() && !app.body_occluded() {
                app.set_tip(vid, shown);
            }
        }
        if has_button {
            let b = rect(r.right() - 18.0, cy, 18.0, 18.0);
            let id = Id::new("side.copy").with(i);
            let resp = ui.interact(b, id, Sense::click());
            let ok = app.ui.copied.get(dd).is_some();
            let color = if ok || resp.hovered() { th.acc } else { th.muted };
            if resp.hovered() && !app.body_occluded() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                app.set_tip(id, if ok { "已复制" } else { "复制" });
            }
            icons::draw(pen, Icon::Copy, rect(b.left() + 2.5, b.top() + 2.5, 13.0, 13.0), color);
            if resp.clicked() {
                app.copy_to_clipboard(dd.clone());
                app.ui.copied.insert(dd.clone(), now + 1.2);
            }
        }
        y += 7.0 + h + 7.0;
        if i < 4 {
            pen.edge(rect(r.left(), y, r.width(), 1.0), crate::kit::Side4::Top, th.line_soft);
            y += 1.0;
        }
    }
}
