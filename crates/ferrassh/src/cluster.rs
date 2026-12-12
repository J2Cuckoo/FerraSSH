//! Cluster overview pane (port of `ClusterPane.tsx`).

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use eframe::egui::{Id, Rect, Ui};
use ferra_core::monitor::HostMetrics;
use ferra_core::store::SavedSession;

use crate::app::App;
use crate::backend::Done;
use crate::kit::{pos2, rect, Pen};
use crate::scroller::{self, measuring, Scroll, Scroller, SCROLLBAR_W};
use crate::text::{self, Deco, Wrap};
use crate::theme;
use crate::widgets::{button, Btn};

const POLL_SECS: f64 = 4.0;

static NEXT_GEN: AtomicU64 = AtomicU64::new(1);

fn fresh_gen() -> u64 {
    NEXT_GEN.fetch_add(1, Ordering::Relaxed)
}

#[derive(Default)]
struct ClusterState {
    project_id: String,
    /// Snapshot of `(saved_id, Option<live_id>)` for the project's nodes; any change restarts polling.
    deps: Vec<(String, Option<String>)>,
    /// Current active polling effect generation.
    effect_gen: u64,
    /// In-flight poll batches keyed by batch gen: `(effect_gen, remaining, collected)`.
    batches: HashMap<u64, (u64, usize, HashMap<String, HostMetrics>)>,
    metrics: HashMap<String, HostMetrics>,
    t0: f64,
    next: f64,
    scroll: Scroll,
}

thread_local! {
    static STATE: RefCell<ClusterState> = RefCell::new(ClusterState::default());
}

enum Action {
    AddFromOps,
    AddNew,
    Connect(SavedSession),
}

/// The project overview shown instead of the tab's stage.
pub fn draw_overview(app: &mut App, ui: &mut Ui, pen: &Pen, r: Rect) {
    let Some(project) = app.m.current_project().cloned() else {
        return;
    };
    let nodes: Vec<SavedSession> = app
        .m
        .current_project_nodes(&project.id)
        .into_iter()
        .cloned()
        .collect();
    let live_map = app.m.live_map();

    pen.rect(r, pen.th.bg);

    // Split off the AI dock on the right when AI is open (same layout as `.cluster-pane.with-ai`).
    let ai_on = app.m.ai_on;
    let ai_w = if ai_on { app.m.ai_dock_w.min(r.width()) } else { 0.0 };
    let main_r = rect(r.left(), r.top(), (r.width() - ai_w).max(0.0), r.height());

    // Polling lifecycle (every 4 s; restarts whenever project, nodes, or liveMap changes).
    let now = ui.ctx().input(|i| i.time);
    let deps: Vec<(String, Option<String>)> = nodes
        .iter()
        .map(|n| (n.id.clone(), live_map.get(&n.id).cloned()))
        .collect();

    let mut to_spawn: Vec<(u64, String, String)> = Vec::new();
    let mut next_deadline = f64::INFINITY;
    let mut pending = false;

    STATE.with(|cell| {
        let mut st = cell.borrow_mut();
        if st.project_id != project.id {
            st.project_id = project.id.clone();
            st.scroll = Scroll::new();
            st.metrics.clear();
            st.deps.clear();
        }
        if st.deps != deps || st.effect_gen == 0 {
            st.deps = deps.clone();
            st.effect_gen = fresh_gen();
            st.batches.clear();
            st.t0 = now;
            st.next = now;
        }
        if now >= st.next {
            let live_pairs: Vec<(String, String)> = deps
                .iter()
                .filter_map(|(sid, lid)| lid.as_ref().map(|l| (sid.clone(), l.clone())))
                .collect();
            if live_pairs.is_empty() {
                st.batches.clear();
                st.metrics.clear();
            } else {
                let gen = fresh_gen();
                let egen = st.effect_gen;
                st.batches.insert(gen, (egen, live_pairs.len(), HashMap::new()));
                for (sid, lid) in live_pairs {
                    to_spawn.push((gen, sid, lid));
                }
            }
            let k = ((now - st.t0).max(0.0) / POLL_SECS).floor() + 1.0;
            st.next = st.t0 + k * POLL_SECS;
        }
        next_deadline = st.next;
        pending = !st.batches.is_empty();
    });

    for (gen, saved_id, live_id) in to_spawn {
        let be = app.be.clone();
        app.spawn(async move {
            let result = be.host_monitor(&live_id).await;
            Done::ClusterMon { gen, session: saved_id, result }
        });
    }

    if next_deadline.is_finite() {
        let wait = (next_deadline - now).clamp(0.016, POLL_SECS);
        ui.ctx().request_repaint_after(Duration::from_secs_f64(wait));
    }
    if pending {
        ui.ctx().request_repaint_after(Duration::from_millis(50));
    }

    // Two-pass scrollable layout for `.cluster-main`.
    let mut action: Option<Action> = None;

    STATE.with(|cell| {
        let mut st = cell.borrow_mut();
        let metrics = st.metrics.clone();

        let content_h = scroller::measure(ui, (main_r.width() - SCROLLBAR_W).max(0.0), |_mui, mpen, mw| {
            let mut dummy = None;
            layout_main(&project.name, &project.notes, &nodes, &live_map, &metrics, None, mpen, 0.0, 0.0, mw, &mut dummy)
        })
        .round();

        let mut scroll = st.scroll;
        let sc = Scroller::begin(&mut scroll, Id::new("cluster.scroll"), main_r, content_h);
        let vis_w = sc.visible_w();
        let off = sc.offset().round();
        let view_rect = rect(main_r.left(), main_r.top(), vis_w, main_r.height());
        let (mut cui, cpen, y0) = scroller::scrolled(ui, pen, view_rect, off, "cluster.body");
        layout_main(&project.name, &project.notes, &nodes, &live_map, &metrics, Some(&mut cui), &cpen, main_r.left(), y0, vis_w, &mut action);
        sc.end(ui, pen);
        st.scroll = scroll;
    });

    if let Some(act) = action {
        match act {
            Action::AddFromOps => app.m.pick_node = true,
            Action::AddNew => app.open_new_session(true),
            Action::Connect(s) => app.open_saved(&s, false),
        }
    }

    if ai_on {
        let live_nodes: Vec<(&str, &str, &str)> = nodes
            .iter()
            .filter_map(|n| {
                let lid = live_map.get(&n.id)?;
                let label = if n.name.is_empty() { n.host.as_str() } else { n.name.as_str() };
                Some((n.id.as_str(), lid.as_str(), label))
            })
            .collect();
        crate::ai_panel::draw_cluster(app, ui, pen, rect(main_r.right(), r.top(), ai_w, r.height()), &project.id, &live_nodes);
    }
}

/// Backend results of the pane; returns `true` when `d` was consumed.
pub fn on_done(_app: &mut App, d: &Done) -> bool {
    let Done::ClusterMon { gen, session, result } = d else {
        return false;
    };
    STATE.with(|cell| {
        let mut st = cell.borrow_mut();
        let egen = st.effect_gen;
        let finished = if let Some((b_egen, rem, map)) = st.batches.get_mut(gen) {
            if *b_egen != egen {
                st.batches.remove(gen);
                return;
            }
            if let Ok(m) = result {
                map.insert(session.clone(), m.clone());
            }
            *rem = rem.saturating_sub(1);
            *rem == 0
        } else {
            return;
        };
        if finished {
            if let Some((_, _, map)) = st.batches.remove(gen) {
                st.metrics = map;
            }
        }
    });
    true
}

// ---------------------------------------------------------------- layout & painting

#[allow(clippy::too_many_arguments)]
fn layout_main(
    name: &str,
    notes: &str,
    nodes: &[SavedSession],
    live_map: &HashMap<String, String>,
    metrics: &HashMap<String, HostMetrics>,
    mut ui: Option<&mut Ui>,
    pen: &Pen,
    x0: f32,
    y0: f32,
    w: f32,
    action: &mut Option<Action>,
) -> f32 {
    // `.cluster-main`: padding 20px 24px 32px; gap 16px;
    let x = x0 + 24.0;
    let cw = (w - 48.0).max(0.0);
    let mut y = y0 + 20.0;

    // 1. Header
    y += draw_head(name, notes, ui.as_deref_mut(), pen, x, y, cw, action);
    y += 16.0;

    // 2. Four summary cards
    y += draw_cards(pen, x, y, cw, nodes, live_map, metrics);
    y += 16.0;

    // 3. Node list
    y += draw_nodes(nodes, live_map, metrics, ui.as_deref_mut(), pen, x, y, cw, action);

    (y + 32.0) - y0
}

#[allow(clippy::too_many_arguments)]
fn draw_head(
    name: &str,
    notes: &str,
    mut ui: Option<&mut Ui>,
    pen: &Pen,
    x: f32,
    y: f32,
    cw: f32,
    action: &mut Option<Action>,
) -> f32 {
    let f16 = theme::sans(16.0);
    let f16b = theme::bold(16.0);
    let f20b = theme::bold(20.0);

    let b1_label = "从常规运维选择";
    let b2_label = "新增节点";
    // `.cluster-head .row > *`: height 32px, padding 0 12px; regular button has 1px border, primary has none.
    let b1_w = q64_ceil(text::text_width(b1_label, f16)) + 26.0;
    let b2_w = q64_ceil(text::text_width(b2_label, f16b)) + 24.0;
    let row_w = b1_w + 10.0 + b2_w;

    let left_w = (cw - row_w - 16.0).max(1.0);
    let hint = {
        let t = notes.trim();
        if t.is_empty() { "集群总览与公共 AI 助手" } else { t }
    };
    let h2_h = pen.wrapped_h(name, f20b, Wrap::Width(left_w), None);
    let p_h = pen.wrapped_h(hint, f16, Wrap::Width(left_w), None);
    let left_h = h2_h + 16.0 + p_h + 16.0;
    let head_h = left_h.max(32.0);

    if !measuring() {
        pen.wrapped(name, f20b, pen.th.fg, pos2(x, y), Wrap::Width(left_w), None, Deco::default());
        pen.wrapped(hint, f16, pen.th.muted, pos2(x, y + h2_h + 16.0), Wrap::Width(left_w), None, Deco::default());

        let bx1 = x + cw - row_w;
        let bx2 = bx1 + b1_w + 10.0;
        if let Some(ui) = ui.as_deref_mut() {
            if button(ui, pen, Id::new("cluster.add_ops"), rect(bx1, y, b1_w, 32.0), &Btn::new(b1_label)).clicked() {
                *action = Some(Action::AddFromOps);
            }
            if button(ui, pen, Id::new("cluster.add_new"), rect(bx2, y, b2_w, 32.0), &Btn::new(b2_label).primary()).clicked() {
                *action = Some(Action::AddNew);
            }
        }
    }

    head_h
}

fn draw_cards(
    pen: &Pen,
    x: f32,
    y: f32,
    cw: f32,
    nodes: &[SavedSession],
    live_map: &HashMap<String, String>,
    metrics: &HashMap<String, HostMetrics>,
) -> f32 {
    let running = nodes.iter().filter(|n| live_map.contains_key(&n.id)).count();
    let (avg_cpu, mem_used, mem_total) = if metrics.is_empty() {
        (0.0f64, 0u64, 0u64)
    } else {
        let mut cpu_sum = 0.0f64;
        let mut used = 0u64;
        let mut total = 0u64;
        for m in metrics.values() {
            cpu_sum += m.cpu_percent as f64;
            used = used.saturating_add(m.mem_used_kb);
            total = total.saturating_add(m.mem_total_kb);
        }
        (cpu_sum / metrics.len() as f64, used, total)
    };

    let v_nodes = nodes.len().to_string();
    let v_run = running.to_string();
    let v_cpu = if running > 0 { format!("{}%", js_fixed(avg_cpu, 1)) } else { "—".to_owned() };
    let v_mem = if running > 0 { pct(mem_used, mem_total) } else { "—".to_owned() };

    let cards = [("节点", &v_nodes), ("运行中", &v_run), ("平均 CPU", &v_cpu), ("内存占用", &v_mem)];
    let cols = grid_tracks(cw, 10.0, 4);

    // border 1 + pad 12 + small line (16px strut = 21) + margin-top 6 + b 22px (30) + pad 12 + border 1 = 83
    let small_line_h = theme::line_h(16.0); // 21
    let b_h = theme::line_h(22.0); // 30
    let card_h = 13.0 + small_line_h + 6.0 + b_h + 13.0;

    if !measuring() {
        let f12 = theme::sans(12.0);
        let f22b = theme::bold(22.0);
        let mut cx = x;
        for (i, (label, val)) in cards.iter().enumerate() {
            let w = cols[i];
            pen.rbox(rect(cx, y, w, card_h), 10.0, pen.th.bg2, Some(pen.th.line));
            // Inline 12px <small> (asc 13) on 16px strut (asc 17): top + 4.
            pen.text(label, f12, pen.th.muted, pos2(cx + 15.0, y + 13.0 + 4.0));
            pen.text(val, f22b, pen.th.fg, pos2(cx + 15.0, y + 13.0 + small_line_h + 6.0));
            cx += w + 10.0;
        }
    }

    card_h
}

#[allow(clippy::too_many_arguments)]
fn draw_nodes(
    nodes: &[SavedSession],
    live_map: &HashMap<String, String>,
    metrics: &HashMap<String, HostMetrics>,
    mut ui: Option<&mut Ui>,
    pen: &Pen,
    x: f32,
    y: f32,
    cw: f32,
    action: &mut Option<Action>,
) -> f32 {
    let f16 = theme::sans(16.0);
    let f16b = theme::bold(16.0);
    let f_sm = theme::sans(13.3333);
    let line16 = theme::line_h(16.0); // 21

    if nodes.is_empty() {
        let msg = "还没有节点。可从常规运维选择，或新增连接。";
        let inner_w = (cw - 22.0).max(1.0);
        let th = pen.wrapped_h(msg, f16, Wrap::Width(inner_w), None);
        let h = 1.0 + 8.0 + th + 8.0 + 1.0; // 39
        if !measuring() {
            pen.rbox(rect(x, y, cw, h), 8.0, pen.th.bg2, Some(pen.th.line_soft));
            pen.wrapped(msg, f16, pen.th.muted, pos2(x + 11.0, y + 9.0), Wrap::Width(inner_w), None, Deco::default());
        }
        return h;
    }

    let mut cy = y;
    for (idx, n) in nodes.iter().enumerate() {
        if idx > 0 {
            cy += 8.0;
        }
        let live = live_map.contains_key(&n.id);
        let m = metrics.get(&n.id);
        let btn_label = if live { "打开终端" } else { "连接" };
        let status_label = if live { "运行中" } else { "未连接" };
        let stat_text = m.map(|m| {
            format!("CPU {}% · 内存 {}", js_fixed(m.cpu_percent as f64, 0), pct(m.mem_used_kb, m.mem_total_kb))
        });

        let btn_w = q64_ceil(text::text_width(btn_label, f16)) + 26.0;
        let btn_h: f32 = 35.0; // 1 + 6 + 21 + 6 + 1
        let status_w = q64_floor(text::text_width(status_label, f16));
        let stat_w = stat_text.as_deref().map(|s| q64_floor(text::text_width(s, f16)));

        // Right items laid out right-to-left with 10px gap: button, optional stat, status, dot (8px)
        let mut right_used = btn_w;
        if let Some(sw) = stat_w {
            right_used += 10.0 + sw;
        }
        right_used += 10.0 + status_w + 10.0 + 8.0;

        let inner_w = (cw - 22.0).max(0.0);
        let div_w = (inner_w - right_used - 10.0).max(0.0);

        let title = if n.name.is_empty() { n.host.as_str() } else { n.name.as_str() };
        let sub = format!("{}@{}:{}", n.username, n.host, n.port);
        let title_w = text::text_width(title, f16b);
        let sub_w = text::text_width(&sub, f_sm);
        // If `<b>` + `<small>` fits on one line, div height = 21; otherwise wraps onto 2 lines = 42.
        let wraps = title_w + sub_w > div_w + 0.5 && div_w > 0.0;
        let div_h = if wraps { line16 * 2.0 } else { line16 };
        let inner_h = btn_h.max(div_h);
        let row_h = 1.0 + 8.0 + inner_h + 8.0 + 1.0; // 53 for single-line

        if !measuring() {
            pen.rbox(rect(x, cy, cw, row_h), 8.0, pen.th.bg2, Some(pen.th.line_soft));
            let inner_top = cy + 9.0;
            let div_y = inner_top + (inner_h - div_h) / 2.0;

            let left_x = x + 11.0;
            let lpen = pen.clip(rect(left_x, cy, div_w, row_h));
            if !wraps {
                let w_b = lpen.text(title, f16b, pen.th.fg, pos2(left_x, div_y));
                lpen.text(&sub, f_sm, pen.th.muted, pos2(left_x + w_b, div_y + 3.0));
            } else {
                lpen.text(title, f16b, pen.th.fg, pos2(left_x, div_y));
                lpen.text(&sub, f_sm, pen.th.muted, pos2(left_x, div_y + line16 + 3.0));
            }

            // Right-to-left placement
            let mut rx = x + cw - 11.0;

            // Button
            rx -= btn_w;
            let btn_r = rect(rx, inner_top + (inner_h - btn_h) / 2.0, btn_w, btn_h);
            if let Some(ui) = ui.as_deref_mut() {
                if button(ui, pen, Id::new("cluster.node.btn").with(&n.id), btn_r, &Btn::new(btn_label)).clicked() {
                    *action = Some(Action::Connect(n.clone()));
                }
            }

            // Optional metrics span
            if let (Some(st), Some(sw)) = (stat_text.as_deref(), stat_w) {
                rx -= 10.0 + sw;
                pen.text(st, f16, pen.th.muted, pos2(rx, inner_top + (inner_h - line16) / 2.0));
            }

            // Status span
            rx -= 10.0 + status_w;
            pen.text(status_label, f16, pen.th.muted, pos2(rx, inner_top + (inner_h - line16) / 2.0));

            // Dot (8x8 with margin-top: 6px -> margin box 14px centered -> dot top = center - 1px)
            rx -= 10.0 + 8.0;
            let dot_box_top = inner_top + (inner_h - 14.0) / 2.0;
            let dot_cy = dot_box_top + 6.0 + 4.0;
            let dot_col = if live { pen.th.acc } else { pen.th.line };
            pen.disk(pos2(rx + 4.0, dot_cy), 4.0, 0.0, dot_col);
        }

        cy += row_h;
    }

    cy - y
}

// ---------------------------------------------------------------- helpers

fn q64_floor(v: f32) -> f32 {
    (v * 64.0).floor() / 64.0
}

fn q64_ceil(v: f32) -> f32 {
    (v * 64.0).ceil() / 64.0
}

fn grid_tracks(total: f32, gap: f32, n: usize) -> Vec<f32> {
    if n == 0 {
        return Vec::new();
    }
    let avail = (total - gap * (n - 1) as f32).max(0.0);
    let each = q64_floor(avail / n as f32);
    let mut out = vec![each; n];
    out[n - 1] = (avail - each * (n - 1) as f32).max(0.0);
    out
}

fn js_fixed(v: f64, d: usize) -> String {
    if !v.is_finite() {
        return "0".to_owned();
    }
    if v < 0.0 {
        return format!("-{}", js_fixed(-v, d));
    }
    let scale = 10f64.powi(d as i32);
    let n = (v * scale + 0.5).floor() as u64;
    if d == 0 {
        return n.to_string();
    }
    let div = 10u64.pow(d as u32);
    format!("{}.{:0width$}", n / div, n % div, width = d)
}

fn pct(used: u64, total: u64) -> String {
    if total == 0 {
        "—".to_owned()
    } else {
        let p = ((used as f64 / total as f64) * 100.0 + 0.5).floor() as u64;
        format!("{p}%")
    }
}
