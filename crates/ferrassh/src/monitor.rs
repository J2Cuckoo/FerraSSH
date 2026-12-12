//! Host monitor pane (port of `Monitor.tsx`).

use std::cell::RefCell;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use eframe::egui::{self, Color32, Id, Rect, Sense, Ui};
use ferra_core::monitor::{FirewallMetric, HostMetrics, NetMetric};

use crate::app::App;
use crate::backend::{Done, MonKind, MonValue};
use crate::kit::{self, pos2, rect, Pen};
use crate::scroller::{self, measuring, Scroll, Scroller, SCROLLBAR_W};
use crate::text::{self, Deco, Wrap};
use crate::theme::{self, alpha};
use crate::widgets::{label_centered, spinner};

const POLL_SECS: f64 = 2.5;
const MON_LOG_LINE_H: f32 = 18.59375; // 12 * 1.55 floored to 1/64 px (1190/64)
const MON_LOG_MAX_H: f32 = 220.0;

static NEXT_GEN: AtomicU64 = AtomicU64::new(1);

fn fresh_gen() -> u64 {
    NEXT_GEN.fetch_add(1, Ordering::Relaxed)
}

#[derive(Default)]
struct FoldState {
    open: bool,
    lines: Option<Vec<String>>,
    err: String,
    gen: u64,
    t0: f64,
    next: f64,
    pending: u32,
    scroll: Scroll,
}

struct MonState {
    tab: String,
    nonce: u32,
    mount_gen: u64,
    t0: f64,
    next: f64,
    pending: u32,
    prev: Option<HostMetrics>,
    prev_net: Option<HostMetrics>,
    data: Option<HostMetrics>,
    err: String,
    folds: [FoldState; 2],
    log_scroll: Scroll,
    scroll: Scroll,
}

impl MonState {
    fn new(tab: &str, nonce: u32, now: f64) -> Self {
        Self {
            tab: tab.to_owned(),
            nonce,
            mount_gen: fresh_gen(),
            t0: now,
            next: now,
            pending: 0,
            prev: None,
            prev_net: None,
            data: None,
            err: String::new(),
            folds: [FoldState::default(), FoldState::default()],
            log_scroll: Scroll::new(),
            scroll: Scroll::new(),
        }
    }
}

thread_local! {
    static STATE: RefCell<Option<MonState>> = const { RefCell::new(None) };
}

pub fn draw(app: &mut App, ui: &mut Ui, pen: &Pen, r: Rect, tab_id: &str) {
    let th = &pen.th;
    let now = ui.ctx().input(|i| i.time);
    let nonce = app.m.side_nonce;

    pen.rect(r, th.bg);

    // Ensure state matches the active (tab_id, side_nonce) mount key and schedule polls.
    let mut to_spawn: Vec<(u64, MonKind)> = Vec::new();
    let mut earliest_next: f64 = f64::INFINITY;
    let mut any_pending = false;
    let mut show_loading = false;

    STATE.with(|cell| {
        let mut guard = cell.borrow_mut();
        let reset = match guard.as_ref() {
            Some(s) => s.tab != tab_id || s.nonce != nonce,
            None => true,
        };
        if reset {
            *guard = Some(MonState::new(tab_id, nonce, now));
        }
        let st = guard.as_mut().unwrap();

        if now >= st.next {
            to_spawn.push((st.mount_gen, MonKind::Metrics));
            st.pending += 1;
            let k = ((now - st.t0).max(0.0) / POLL_SECS).floor() + 1.0;
            st.next = st.t0 + k * POLL_SECS;
        }
        earliest_next = earliest_next.min(st.next);

        for (idx, kind) in [(0, MonKind::Login), (1, MonKind::Auth)] {
            let f = &mut st.folds[idx];
            if f.open {
                if now >= f.next {
                    to_spawn.push((f.gen, kind));
                    f.pending += 1;
                    let k = ((now - f.t0).max(0.0) / POLL_SECS).floor() + 1.0;
                    f.next = f.t0 + k * POLL_SECS;
                }
                earliest_next = earliest_next.min(f.next);
                if f.pending > 0 {
                    any_pending = true;
                }
            }
        }
        if st.pending > 0 {
            any_pending = true;
        }
        show_loading = st.data.is_none() && st.err.is_empty();
    });

    for (tag, kind) in to_spawn {
        spawn_poll(app, tab_id, tag, kind);
    }

    if earliest_next.is_finite() {
        let wait = (earliest_next - now).clamp(0.016, POLL_SECS);
        ui.ctx().request_repaint_after(Duration::from_secs_f64(wait));
    }
    if any_pending {
        ui.ctx().request_repaint_after(Duration::from_millis(50));
    }

    if show_loading {
        pen.rect(r, alpha(th.bg, 0.78));
        let f13 = theme::sans(13.0);
        let total = 28.0 + 12.0 + theme::line_h(13.0);
        let top = r.center().y - total / 2.0;
        spinner(pen, pos2(r.center().x, top + 14.0), 28.0, true);
        label_centered(pen, "正在采集主机指标…", f13, th.muted, rect(r.left(), top + 40.0, r.width(), theme::line_h(13.0)));
        app.anim = true;
        return;
    }

    // Two-pass scroll layout (measure at width minus scrollbar, then draw with Scroller).
    let mut toggle_fold: Option<usize> = None;

    STATE.with(|cell| {
        let mut guard = cell.borrow_mut();
        let st = guard.as_mut().unwrap();

        let content_h = scroller::measure(ui, (r.width() - SCROLLBAR_W).max(0.0), |_mui, mpen, mw| {
            let mut dummy = None;
            layout_pane(st, None, mpen, 0.0, 0.0, mw, &mut dummy)
        })
        .round();

        let mut scroll = st.scroll;
        let sc = Scroller::begin(&mut scroll, Id::new("mon.scroll"), r, content_h);
        let vis_w = sc.visible_w();
        let off = sc.offset().round();
        let view_rect = rect(r.left(), r.top(), vis_w, r.height());
        let (mut cui, cpen, y0) = scroller::scrolled(ui, pen, view_rect, off, "mon.body");
        layout_pane(st, Some(&mut cui), &cpen, r.left(), y0, vis_w, &mut toggle_fold);
        sc.end(ui, pen);
        st.scroll = scroll;
    });

    if let Some(idx) = toggle_fold {
        let kind = if idx == 0 { MonKind::Login } else { MonKind::Auth };
        let mut fire = None;
        STATE.with(|cell| {
            let mut guard = cell.borrow_mut();
            if let Some(st) = guard.as_mut() {
                let f = &mut st.folds[idx];
                f.open = !f.open;
                f.gen = fresh_gen();
                if f.open {
                    f.t0 = now;
                    f.next = now + POLL_SECS;
                    f.pending += 1;
                    fire = Some(f.gen);
                } else {
                    f.pending = 0;
                }
            }
        });
        if let Some(tag) = fire {
            spawn_poll(app, tab_id, tag, kind);
            ui.ctx().request_repaint_after(Duration::from_millis(50));
        }
    }
}

fn spawn_poll(app: &App, tab_id: &str, tag: u64, kind: MonKind) {
    let be = app.be.clone();
    let sid = tab_id.to_owned();
    app.spawn(async move {
        let result = match kind {
            MonKind::Metrics => be.host_monitor(&sid).await.map(MonValue::Metrics),
            MonKind::Login => be.host_login_history(&sid).await.map(MonValue::Lines),
            MonKind::Auth => be.host_auth_log(&sid).await.map(MonValue::Lines),
        };
        Done::Mon { tag, kind, result }
    });
}

pub fn on_done(_app: &mut App, d: &Done) -> bool {
    let Done::Mon { tag, kind, result } = d else {
        return false;
    };
    STATE.with(|cell| {
        let mut guard = cell.borrow_mut();
        let Some(st) = guard.as_mut() else {
            return;
        };
        match kind {
            MonKind::Metrics => {
                if st.mount_gen != *tag {
                    return;
                }
                st.pending = st.pending.saturating_sub(1);
                match result {
                    Ok(MonValue::Metrics(m)) => {
                        st.prev_net = st.prev.take();
                        st.prev = Some(m.clone());
                        st.data = Some(m.clone());
                        st.err.clear();
                    }
                    Err(e) => {
                        st.err = e.clone();
                    }
                    _ => {}
                }
            }
            MonKind::Login | MonKind::Auth => {
                let idx = if *kind == MonKind::Login { 0 } else { 1 };
                let f = &mut st.folds[idx];
                if !f.open || f.gen != *tag {
                    return;
                }
                f.pending = f.pending.saturating_sub(1);
                match result {
                    Ok(MonValue::Lines(rows)) => {
                        f.lines = Some(rows.clone());
                        f.err.clear();
                    }
                    Err(e) => {
                        f.err = e.clone();
                    }
                    _ => {}
                }
            }
        }
    });
    true
}

// ---------------------------------------------------------------- layout & painting

fn layout_pane(st: &mut MonState, mut ui: Option<&mut Ui>, pen: &Pen, x0: f32, y0: f32, w: f32, toggle_fold: &mut Option<usize>) -> f32 {
    let x = x0 + 20.0;
    let cw = (w - 40.0).max(0.0);
    let mut y = y0 + 16.0;
    let mut first = true;
    let gap = |y: &mut f32, first: &mut bool| {
        if !*first {
            *y += 16.0;
        }
        *first = false;
    };

    if !st.err.is_empty() {
        gap(&mut y, &mut first);
        y += draw_banner(pen, x, y, cw, &st.err);
    }

    if let Some(data) = st.data.clone() {
        let prev_nets = st.prev_net.as_ref().map(|p| p.nets.as_slice());

        // 1. 服务器信息
        gap(&mut y, &mut first);
        y += draw_info_section(pen, x, y, cw, &data);

        // 2. CPU / 内存 / 交换分区 3-col grid
        gap(&mut y, &mut first);
        y += draw_metric_cards(pen, x, y, cw, &data);

        // 2.5 GPU（仅当服务器存在 GPU 时显示）
        if !data.gpus.is_empty() {
            gap(&mut y, &mut first);
            y += draw_gpus_section(pen, x, y, cw, &data);
        }

        // 3. 磁盘
        gap(&mut y, &mut first);
        y += draw_disks_section(pen, x, y, cw, &data);

        // 4. 网卡
        gap(&mut y, &mut first);
        y += draw_nics_section(pen, x, y, cw, &data);

        // 5. 网络流量
        gap(&mut y, &mut first);
        y += draw_net_section(pen, x, y, cw, &data, prev_nets);

        // 6. 防火墙
        gap(&mut y, &mut first);
        y += draw_fw_section(pen, x, y, cw, &data);

        // 7. 当前登录
        gap(&mut y, &mut first);
        y += draw_log_block(
            ui.as_deref_mut(),
            pen,
            x,
            y,
            cw,
            "当前登录",
            &data.sessions,
            "当前没有交互式登录会话。",
            &mut st.log_scroll,
            "mon.log.who",
        );

        // 8. 登录历史
        gap(&mut y, &mut first);
        let (h0, hit0) = draw_fold_section(
            ui.as_deref_mut(),
            pen,
            x,
            y,
            cw,
            "登录历史",
            "暂无登录历史（wtmp 不可读或不存在）。",
            &mut st.folds[0],
            "mon.fold.login",
        );
        if hit0 {
            *toggle_fold = Some(0);
        }
        y += h0;

        // 9. SSH 连接日志
        gap(&mut y, &mut first);
        let (h1, hit1) = draw_fold_section(
            ui.as_deref_mut(),
            pen,
            x,
            y,
            cw,
            "SSH 连接日志",
            "暂无 SSH 认证记录（可能无权限读取 /var/log/secure 或 auth.log）。",
            &mut st.folds[1],
            "mon.fold.auth",
        );
        if hit1 {
            *toggle_fold = Some(1);
        }
        y += h1;
    }

    (y + 16.0) - y0
}

fn draw_banner(pen: &Pen, x: f32, y: f32, w: f32, msg: &str) -> f32 {
    let f16 = theme::sans(16.0);
    let inner_w = (w - 20.0).max(1.0);
    let text_h = pen.wrapped_h(msg, f16, Wrap::Width(inner_w), None);
    let h = text_h + 16.0;
    if !measuring() {
        pen.rbox(rect(x, y, w, h), 6.0, theme::ERROR_BG, None);
        pen.wrapped(msg, f16, pen.th.danger, pos2(x + 10.0, y + 8.0), Wrap::Width(inner_w), None, Deco::default());
    }
    h
}

fn draw_section_box(pen: &Pen, x: f32, y: f32, w: f32, h: f32) {
    if !measuring() {
        pen.rbox(rect(x, y, w, h), 10.0, pen.th.bg2, Some(pen.th.line));
    }
}

fn draw_h3(pen: &Pen, x: f32, y: f32, title: &str) -> f32 {
    let f = theme::semi(13.0);
    if !measuring() {
        pen.text(title, f, pen.th.muted, pos2(x, y));
    }
    theme::line_h(13.0) + 8.0 // 17 + 8 = 25
}

fn draw_small_line(pen: &Pen, x: f32, y: f32, s: &str) -> f32 {
    if !measuring() {
        // Inline <small> (13.3333px, asc 14) on 16px strut (asc 17, h 21): top + 3.
        pen.text(s, theme::sans(13.3333), pen.th.muted, pos2(x, y + 3.0));
    }
    theme::line_h(16.0) // 21
}

fn draw_meter(pen: &Pen, r: Rect, value: f64, warn: f64) {
    if measuring() {
        return;
    }
    let pct = value.clamp(0.0, 100.0);
    let color = if pct >= warn { pen.th.danger } else { pen.th.acc };
    let b = kit::snap(r, pen.s());
    pen.rbox(b, 4.0, pen.th.bg, None);
    let fill_w = (r.width() * (pct as f32 / 100.0)).clamp(0.0, r.width());
    if fill_w > 0.0 {
        let clip_r = kit::snap(rect(r.left(), r.top(), fill_w, r.height()), pen.s());
        if clip_r.width() > 0.0 {
            pen.clip(clip_r).rbox(b, 4.0, color, None);
        }
    }
}

// ---------------------------------------------------------------- sections

fn draw_info_section(pen: &Pen, x: f32, y: f32, w: f32, data: &HostMetrics) -> f32 {
    let ix = x + 15.0; // border 1 + pad 14
    let iw = (w - 30.0).max(0.0);
    let f13 = theme::sans(13.0);

    let cpu_str = if data.cpu_cores > 0 {
        format!("{} · {} 核", or_dash(&data.cpu_model), data.cpu_cores)
    } else {
        or_dash(&data.cpu_model).to_owned()
    };
    let virt_str = if !data.virt.is_empty() && data.virt != "unknown" {
        data.virt.as_str()
    } else {
        "—"
    };
    let up_str = fmt_uptime(data.uptime_secs);
    let load_str = format!(
        "{} / {} / {}",
        js_fixed(data.load1 as f64, 2),
        js_fixed(data.load5 as f64, 2),
        js_fixed(data.load15 as f64, 2)
    );
    let rows: [(&str, &str, &str, &str); 4] = [
        ("主机名", or_dash(&data.hostname), "操作系统", first_nonempty(&[&data.os_name, &data.uname])),
        ("内核", first_nonempty(&[&data.kernel, &data.uname]), "架构", or_dash(&data.arch)),
        ("CPU", &cpu_str, "虚拟化", virt_str),
        ("运行时间", &up_str, "负载", &load_str),
    ];

    let dt_w = 88.0;
    let col_gap = 16.0;
    let avail = (iw - dt_w * 2.0 - col_gap * 3.0).max(0.0);
    let dd1_w = q64_floor(avail / 2.0);
    let dd2_w = (avail - dd1_w).max(0.0);

    let mut row_hs = [0.0f32; 4];
    for (i, (k1, v1, k2, v2)) in rows.iter().enumerate() {
        let h = pen
            .wrapped_h(k1, f13, Wrap::Width(dt_w), None)
            .max(pen.wrapped_h(v1, f13, Wrap::Width(dd1_w.max(1.0)), None))
            .max(pen.wrapped_h(k2, f13, Wrap::Width(dt_w), None))
            .max(pen.wrapped_h(v2, f13, Wrap::Width(dd2_w.max(1.0)), None));
        row_hs[i] = h;
    }
    let dl_h = row_hs.iter().sum::<f32>() + 8.0 * 3.0;
    let sec_h = 13.0 + 25.0 + dl_h + 8.0 + theme::line_h(16.0) + 13.0;

    draw_section_box(pen, x, y, w, sec_h);
    let mut cy = y + 13.0;
    cy += draw_h3(pen, ix, cy, "服务器信息");

    if !measuring() {
        let x_dt1 = ix;
        let x_dd1 = x_dt1 + dt_w + col_gap;
        let x_dt2 = x_dd1 + dd1_w + col_gap;
        let x_dd2 = x_dt2 + dt_w + col_gap;
        for (i, (k1, v1, k2, v2)) in rows.iter().enumerate() {
            pen.wrapped(k1, f13, pen.th.muted, pos2(x_dt1, cy), Wrap::Width(dt_w), None, Deco::default());
            pen.wrapped(v1, f13, pen.th.fg, pos2(x_dd1, cy), Wrap::Width(dd1_w.max(1.0)), None, Deco::default());
            pen.wrapped(k2, f13, pen.th.muted, pos2(x_dt2, cy), Wrap::Width(dt_w), None, Deco::default());
            pen.wrapped(v2, f13, pen.th.fg, pos2(x_dd2, cy), Wrap::Width(dd2_w.max(1.0)), None, Deco::default());
            cy += row_hs[i] + if i < 3 { 8.0 } else { 0.0 };
        }
    } else {
        cy += dl_h;
    }
    cy += 8.0;
    draw_small_line(pen, ix, cy, "每 2.5 秒刷新");
    sec_h
}

fn draw_metric_cards(pen: &Pen, x: f32, y: f32, w: f32, data: &HostMetrics) -> f32 {
    let cpu = data.cpu_percent as f64;
    let mem_pct = if data.mem_total_kb > 0 {
        (data.mem_used_kb as f64 / data.mem_total_kb as f64) * 100.0
    } else {
        0.0
    };
    let swap_pct = if data.swap_total_kb > 0 {
        (data.swap_used_kb as f64 / data.swap_total_kb as f64) * 100.0
    } else {
        0.0
    };

    let cpu_stat = format!("{}%", js_fixed(cpu, 1));
    let mem_stat = format!("{}%", js_fixed(mem_pct, 1));
    let mem_sub = format!("已用 {} / {}", fmt_bytes_kb(data.mem_used_kb), fmt_bytes_kb(data.mem_total_kb));
    let swap_stat = if data.swap_total_kb > 0 {
        format!("{}%", js_fixed(swap_pct, 1))
    } else {
        "未配置".to_owned()
    };
    let swap_sub = format!("{} / {}", fmt_bytes_kb(data.swap_used_kb), fmt_bytes_kb(data.swap_total_kb));

    // Card height: 13 (top) + 25 (h3) + 37+8 (stat) + 8 (bar) + 21 (small) + 13 (bot) = 125
    let card_h = 13.0 + 25.0 + theme::line_h(28.0) + 8.0 + 8.0 + theme::line_h(16.0) + 13.0;
    let cols = grid_tracks(w, 12.0, 3);
    let mut cx = x;
    let cards: [(&str, &str, Option<f64>, Option<&str>); 3] = [
        ("CPU", &cpu_stat, Some(cpu), None),
        ("内存", &mem_stat, Some(mem_pct), Some(&mem_sub)),
        ("交换分区", &swap_stat, if data.swap_total_kb > 0 { Some(swap_pct) } else { None }, Some(&swap_sub)),
    ];
    let f28 = theme::sans(28.0);
    for (i, (title, stat, bar, sub)) in cards.iter().enumerate() {
        let cw = cols[i];
        draw_section_box(pen, cx, y, cw, card_h);
        let ix = cx + 15.0;
        let iw = (cw - 30.0).max(0.0);
        let mut cy = y + 13.0;
        cy += draw_h3(pen, ix, cy, title);
        if !measuring() {
            pen.text(stat, f28, pen.th.fg, pos2(ix, cy));
        }
        cy += theme::line_h(28.0) + 8.0;
        if let Some(v) = bar {
            draw_meter(pen, rect(ix, cy, iw, 8.0), *v, 90.0);
            cy += 8.0;
        }
        if let Some(s) = sub {
            draw_small_line(pen, ix, cy, s);
        }
        cx += cw + 12.0;
    }
    card_h
}

fn fmt_bytes_mb(mb: u64) -> String {
    if mb >= 1024 {
        format!("{} GiB", js_fixed(mb as f64 / 1024.0, 1))
    } else {
        format!("{mb} MiB")
    }
}

fn draw_gpus_section(pen: &Pen, x: f32, y: f32, w: f32, data: &HostMetrics) -> f32 {
    let ix = x + 15.0;
    let iw = (w - 30.0).max(0.0);
    let f13 = theme::sans(13.0);
    let f13b = theme::semi(13.0);
    let line13 = theme::line_h(13.0);
    let gap_x = 16.0;
    let half_w = q64_floor(((iw - gap_x) / 2.0).max(0.0));
    let right_w = (iw - gap_x - half_w).max(0.0);

    // Per-GPU block: title line + 8px + metric label/value line + 6px + 8px meter bar.
    let item_h = line13 + 8.0 + line13 + 6.0 + 8.0;
    let sep_h = 21.0; // 10 + 1 + 10
    let body_h = item_h * data.gpus.len() as f32 + sep_h * data.gpus.len().saturating_sub(1) as f32;
    let sec_h = 13.0 + 25.0 + body_h + 13.0;

    draw_section_box(pen, x, y, w, sec_h);
    let mut cy = y + 13.0;
    let title = if data.gpus.len() > 1 {
        format!("GPU ({})", data.gpus.len())
    } else {
        "GPU".to_owned()
    };
    cy += draw_h3(pen, ix, cy, &title);

    if !measuring() {
        for (idx, g) in data.gpus.iter().enumerate() {
            if idx > 0 {
                pen.hline(ix, ix + iw, cy + 10.0, pen.th.line);
                cy += sep_h;
            }
            // Top row: GPU index + model on left; temp / power meta on right.
            let mut meta_parts: Vec<String> = Vec::new();
            if let Some(t) = g.temp_c {
                meta_parts.push(format!("温度 {}°C", js_fixed(t as f64, 0)));
            }
            match (g.power_w, g.power_limit_w) {
                (Some(p), Some(l)) if l > 0.0 => {
                    meta_parts.push(format!("功耗 {} / {} W", js_fixed(p as f64, 1), js_fixed(l as f64, 0)));
                }
                (Some(p), _) => {
                    meta_parts.push(format!("功耗 {} W", js_fixed(p as f64, 1)));
                }
                _ => {}
            }
            let meta = meta_parts.join(" · ");
            let meta_w = if meta.is_empty() { 0.0 } else { text::text_width(&meta, f13) };
            let name_label = format!("#{} {}", g.index, g.name);
            let name_max_w = if meta.is_empty() { iw } else { (iw - meta_w - 12.0).max(0.0) };
            pen.text_ellipsis(&name_label, f13b, pen.th.fg, pos2(ix, cy), name_max_w);
            if !meta.is_empty() {
                pen.text(&meta, f13, pen.th.muted, pos2(ix + iw - meta_w, cy));
            }
            cy += line13 + 8.0;

            // Left column: GPU compute utilization.
            let util = g.util_percent.map(|v| v as f64);
            let util_val = util.map(|v| format!("{}%", js_fixed(v, 1))).unwrap_or_else(|| "—".into());
            let util_vw = text::text_width(&util_val, f13);
            pen.text("GPU 占用", f13, pen.th.muted, pos2(ix, cy));
            pen.text(&util_val, f13, pen.th.fg, pos2(ix + half_w - util_vw, cy));
            draw_meter(pen, rect(ix, cy + line13 + 6.0, half_w, 8.0), util.unwrap_or(0.0), 90.0);

            // Right column: VRAM usage.
            let rx = ix + half_w + gap_x;
            let mem_pct = if g.mem_total_mb > 0 {
                (g.mem_used_mb as f64 / g.mem_total_mb as f64) * 100.0
            } else {
                0.0
            };
            let mem_val = if g.mem_total_mb > 0 {
                format!("{} / {} ({}%)", fmt_bytes_mb(g.mem_used_mb), fmt_bytes_mb(g.mem_total_mb), js_fixed(mem_pct, 1))
            } else {
                "—".into()
            };
            let mem_vw = text::text_width(&mem_val, f13);
            pen.text("显存占用", f13, pen.th.muted, pos2(rx, cy));
            let mem_val_x = (rx + right_w - mem_vw).max(rx + 60.0);
            pen.text_ellipsis(&mem_val, f13, pen.th.fg, pos2(mem_val_x, cy), (rx + right_w - mem_val_x).max(0.0));
            draw_meter(pen, rect(rx, cy + line13 + 6.0, right_w, 8.0), mem_pct, 90.0);

            cy += line13 + 6.0 + 8.0;
        }
    }
    sec_h
}

fn draw_disks_section(pen: &Pen, x: f32, y: f32, w: f32, data: &HostMetrics) -> f32 {
    let ix = x + 15.0;
    let iw = (w - 30.0).max(0.0);
    let f13 = theme::sans(13.0);
    let line13 = theme::line_h(13.0); // 17

    let headers = ["挂载点", "设备", "已用", "容量", ""];
    let rows: Vec<(String, String, String, String, f64, String)> = data
        .disks
        .iter()
        .map(|d| {
            let pct = if d.total_kb > 0 {
                (d.used_kb as f64 / d.total_kb as f64) * 100.0
            } else {
                0.0
            };
            (
                d.mount.clone(),
                d.source.clone(),
                fmt_bytes_kb(d.used_kb),
                fmt_bytes_kb(d.total_kb),
                pct,
                d.percent.clone(),
            )
        })
        .collect();

    let mut max_w = [0.0f32; 5];
    let mut min_w = [0.0f32; 5];
    for c in 0..4 {
        max_w[c] = q64_floor(w500_width(headers[c], 13.0)) + 16.0;
        min_w[c] = min_cell_w(headers[c], 13.0, true);
    }
    // Bar cell has min-width: 160px; header col 4 is empty.
    max_w[4] = if rows.is_empty() { 16.0 } else { 160.0 };
    min_w[4] = max_w[4];
    for r in &rows {
        let vals = [&r.0, &r.1, &r.2, &r.3];
        for c in 0..4 {
            let tw = q64_floor(text::text_width(vals[c], f13)) + 16.0;
            max_w[c] = max_w[c].max(tw);
            min_w[c] = min_w[c].max(min_cell_w(vals[c], 13.0, false));
        }
    }
    let col_w = table_col_widths(&min_w, &max_w, iw);

    let has_rows = !rows.is_empty();
    let head_h = 6.0 + line13 + 6.0 + if has_rows { 0.5 } else { 0.0 };
    // Every body row has height 30.0 because td.bar-cell has its own 1px border-top + 6+17+6 = 30.0.
    let mut row_hs = Vec::with_capacity(rows.len());
    for (i, r) in rows.iter().enumerate() {
        let mut h = 30.0f32;
        let vals = [&r.0, &r.1, &r.2, &r.3];
        let b_bot = if i + 1 < rows.len() { 0.5 } else { 0.0 };
        for c in 0..4 {
            let inner = (col_w[c] - 16.0).max(1.0);
            let th = pen.wrapped_h(vals[c], f13, Wrap::Width(inner), None);
            h = h.max(0.5 + 6.0 + th + 6.0 + b_bot);
        }
        row_hs.push(h);
    }
    let table_h = head_h + row_hs.iter().sum::<f32>();
    let sec_h = 13.0 + 25.0 + table_h + 13.0;

    draw_section_box(pen, x, y, w, sec_h);
    let mut cy = y + 13.0;
    cy += draw_h3(pen, ix, cy, "磁盘");

    if !measuring() {
        // thead
        let mut cx = ix;
        for c in 0..4 {
            w500_text(pen, headers[c], 13.0, pen.th.muted, pos2(cx + 8.0, cy + 6.0));
            cx += col_w[c];
        }
        let bar_x = ix + col_w[0] + col_w[1] + col_w[2] + col_w[3];
        cy += head_h;

        // tbody
        for (i, r) in rows.iter().enumerate() {
            let rh = row_hs[i];
            // Collapsed border for columns 0..4 sits at [cy - 0.5, cy + 0.5]
            pen.hline(ix, bar_x, cy - 0.5, pen.th.line);
            // Anonymous-cell wrapped td.bar-cell paints its own 1px border-top at [cy, cy + 1]
            pen.hline(bar_x, ix + iw, cy, pen.th.line);

            let mut cx = ix;
            let vals = [(&r.0, pen.th.fg), (&r.1, pen.th.muted), (&r.2, pen.th.fg), (&r.3, pen.th.fg)];
            for c in 0..4 {
                let inner = (col_w[c] - 16.0).max(1.0);
                pen.wrapped(vals[c].0, f13, vals[c].1, pos2(cx + 8.0, cy + 6.5), Wrap::Width(inner), None, Deco::default());
                cx += col_w[c];
            }

            // bar-cell (border-top 1, padding 6 8, gap 8)
            let pct_w = q64_floor(text::text_width(&r.5, f13));
            let meter_x = bar_x + 8.0;
            let meter_w = (col_w[4] - 16.0 - 8.0 - pct_w).max(0.0);
            let bar_inner_top = cy + 1.0 + 6.0;
            draw_meter(pen, rect(meter_x, bar_inner_top + (line13 - 8.0) / 2.0, meter_w, 8.0), r.4, 85.0);
            pen.text(&r.5, f13, pen.th.fg, pos2(bar_x + col_w[4] - 8.0 - pct_w, bar_inner_top));

            cy += rh;
        }
    }
    sec_h
}

fn draw_nics_section(pen: &Pen, x: f32, y: f32, w: f32, data: &HostMetrics) -> f32 {
    let ix = x + 15.0;
    let iw = (w - 30.0).max(0.0);
    let f13 = theme::sans(13.0);
    let line13 = theme::line_h(13.0);

    let headers = ["接口", "状态", "MAC", "MTU", "IPv4"];
    let rows: Vec<[String; 5]> = data
        .nics
        .iter()
        .map(|n| {
            [
                n.name.clone(),
                n.state.clone(),
                n.mac.clone(),
                n.mtu.to_string(),
                or_dash(&n.ipv4).to_owned(),
            ]
        })
        .collect();

    let mut max_w = [0.0f32; 5];
    let mut min_w = [0.0f32; 5];
    for c in 0..5 {
        max_w[c] = q64_floor(w500_width(headers[c], 13.0)) + 16.0;
        min_w[c] = min_cell_w(headers[c], 13.0, true);
    }
    for r in &rows {
        for c in 0..5 {
            max_w[c] = max_w[c].max(q64_floor(text::text_width(&r[c], f13)) + 16.0);
            min_w[c] = min_w[c].max(min_cell_w(&r[c], 13.0, false));
        }
    }
    let col_w = table_col_widths(&min_w, &max_w, iw);

    let has_rows = !rows.is_empty();
    let head_h = 6.0 + line13 + 6.0 + if has_rows { 0.5 } else { 0.0 };
    let mut row_hs = Vec::with_capacity(rows.len());
    for (i, r) in rows.iter().enumerate() {
        let b_bot = if i + 1 < rows.len() { 0.5 } else { 0.0 };
        let mut h = 0.5 + 6.0 + line13 + 6.0 + b_bot;
        for c in 0..5 {
            let inner = (col_w[c] - 16.0).max(1.0);
            let th = pen.wrapped_h(&r[c], f13, Wrap::Width(inner), None);
            h = h.max(0.5 + 6.0 + th + 6.0 + b_bot);
        }
        row_hs.push(h);
    }
    let table_h = head_h + row_hs.iter().sum::<f32>();
    let sec_h = 13.0 + 25.0 + table_h + 13.0;

    draw_section_box(pen, x, y, w, sec_h);
    let mut cy = y + 13.0;
    cy += draw_h3(pen, ix, cy, "网卡");

    if !measuring() {
        let mut cx = ix;
        for c in 0..5 {
            w500_text(pen, headers[c], 13.0, pen.th.muted, pos2(cx + 8.0, cy + 6.0));
            cx += col_w[c];
        }
        cy += head_h;
        for (i, r) in rows.iter().enumerate() {
            pen.hline(ix, ix + iw, cy - 0.5, pen.th.line);
            let mut cx = ix;
            for c in 0..5 {
                let color = if c == 2 { pen.th.muted } else { pen.th.fg };
                let inner = (col_w[c] - 16.0).max(1.0);
                pen.wrapped(&r[c], f13, color, pos2(cx + 8.0, cy + 6.5), Wrap::Width(inner), None, Deco::default());
                cx += col_w[c];
            }
            cy += row_hs[i];
        }
    }
    sec_h
}

fn draw_net_section(pen: &Pen, x: f32, y: f32, w: f32, data: &HostMetrics, prev_nets: Option<&[NetMetric]>) -> f32 {
    let ix = x + 15.0;
    let iw = (w - 30.0).max(0.0);
    let f12s = theme::semi(12.0);
    let f13 = theme::sans(13.0);
    let f28 = theme::sans(28.0);
    let line13 = theme::line_h(13.0);

    let mut rx_total: u64 = 0;
    let mut tx_total: u64 = 0;
    let mut rx_rate_total: f64 = 0.0;
    let mut tx_rate_total: f64 = 0.0;
    for n in &data.nets {
        if !is_loop(&n.iface) {
            rx_total = rx_total.saturating_add(n.rx_bytes);
            tx_total = tx_total.saturating_add(n.tx_bytes);
            let (rr, tr) = net_delta(&data.nets, prev_nets, &n.iface);
            rx_rate_total += rr;
            tx_rate_total += tr;
        }
    }

    // Summary boxes: pad 10 12; h4 (16 + mb 4 = 20) + stat (37 + mb 4 = 41) + small (21) = 82 + 20 = 102.
    let sum_h = 10.0 + theme::line_h(12.0) + 4.0 + theme::line_h(28.0) + 4.0 + theme::line_h(16.0) + 10.0;

    let sub_headers = ["接口", "累计", "速率", "包", "丢包", "累计", "速率", "包", "丢包"];
    let rows: Vec<[String; 9]> = data
        .nets
        .iter()
        .map(|n| {
            let (rr, tr) = net_delta(&data.nets, prev_nets, &n.iface);
            [
                n.iface.clone(),
                fmt_bytes(n.rx_bytes as f64),
                fmt_rate(rr),
                grouped(n.rx_packets),
                grouped(n.rx_drop),
                fmt_bytes(n.tx_bytes as f64),
                fmt_rate(tr),
                grouped(n.tx_packets),
                grouped(n.tx_drop),
            ]
        })
        .collect();

    let mut max_w = [0.0f32; 9];
    let mut min_w = [0.0f32; 9];
    for c in 0..9 {
        max_w[c] = q64_floor(w500_width(sub_headers[c], 13.0)) + 16.0;
        min_w[c] = min_cell_w(sub_headers[c], 13.0, true);
    }
    for r in &rows {
        for c in 0..9 {
            max_w[c] = max_w[c].max(q64_floor(text::text_width(&r[c], f13)) + 16.0);
            min_w[c] = min_w[c].max(min_cell_w(&r[c], 13.0, false));
        }
    }
    let col_w = table_col_widths(&min_w, &max_w, iw);

    let has_rows = !rows.is_empty();
    let head0_h = 6.0 + line13 + 6.0; // 29.0
    let head1_h = 6.0 + line13 + 6.0 + if has_rows { 0.5 } else { 0.0 }; // 29.5
    let mut row_hs = Vec::with_capacity(rows.len());
    for (i, r) in rows.iter().enumerate() {
        let b_bot = if i + 1 < rows.len() { 0.5 } else { 0.0 };
        let mut h = 0.5 + 6.0 + line13 + 6.0 + b_bot;
        for c in 0..9 {
            let inner = (col_w[c] - 16.0).max(1.0);
            let th = pen.wrapped_h(&r[c], f13, Wrap::Width(inner), None);
            h = h.max(0.5 + 6.0 + th + 6.0 + b_bot);
        }
        row_hs.push(h);
    }
    let table_h = head0_h + head1_h + row_hs.iter().sum::<f32>();
    let sec_h = 13.0 + 25.0 + sum_h + 12.0 + table_h + theme::line_h(16.0) + 13.0;

    draw_section_box(pen, x, y, w, sec_h);
    let mut cy = y + 13.0;
    cy += draw_h3(pen, ix, cy, "网络流量");

    // Summary 2-col grid
    let sum_cols = grid_tracks(iw, 12.0, 2);
    let rx_rate_s = fmt_rate(rx_rate_total);
    let tx_rate_s = fmt_rate(tx_rate_total);
    let rx_tot_s = format!("累计 {}", fmt_bytes(rx_total as f64));
    let tx_tot_s = format!("累计 {}", fmt_bytes(tx_total as f64));
    if !measuring() {
        let items = [("入站", &rx_rate_s, &rx_tot_s), ("出站", &tx_rate_s, &tx_tot_s)];
        let mut sx = ix;
        for (i, (label, rate, tot)) in items.iter().enumerate() {
            let sw = sum_cols[i];
            pen.rbox(rect(sx, cy, sw, sum_h), 8.0, pen.th.bg, None);
            let mut by = cy + 10.0;
            pen.text(label, f12s, pen.th.muted, pos2(sx + 12.0, by));
            by += theme::line_h(12.0) + 4.0;
            pen.text(rate, f28, pen.th.fg, pos2(sx + 12.0, by));
            by += theme::line_h(28.0) + 4.0;
            draw_small_line(pen, sx + 12.0, by, tot);
            sx += sw + 12.0;
        }
    }
    cy += sum_h + 12.0;

    if !measuring() {
        // Table thead row 0: "接口" (rowSpan=2), "入站" (colSpan=4 centered fg), "出站" (colSpan=4 centered fg)
        let span_h = head0_h + head1_h - if has_rows { 0.5 } else { 0.0 };
        w500_text(pen, "接口", 13.0, pen.th.muted, pos2(ix + 8.0, cy + (span_h - line13) / 2.0));

        let in_x = ix + col_w[0];
        let in_w = col_w[1] + col_w[2] + col_w[3] + col_w[4];
        let out_x = in_x + in_w;
        let out_w = col_w[5] + col_w[6] + col_w[7] + col_w[8];
        let w_in = w500_width("入站", 13.0);
        let w_out = w500_width("出站", 13.0);
        w500_text(pen, "入站", 13.0, pen.th.fg, pos2(in_x + (in_w - w_in) / 2.0, cy + 6.0));
        w500_text(pen, "出站", 13.0, pen.th.fg, pos2(out_x + (out_w - w_out) / 2.0, cy + 6.0));

        // Table thead row 1
        cy += head0_h;
        let mut cx = ix + col_w[0];
        for c in 1..9 {
            w500_text(pen, sub_headers[c], 13.0, pen.th.muted, pos2(cx + 8.0, cy + 6.0));
            cx += col_w[c];
        }
        cy += head1_h;

        // tbody
        for (i, r) in rows.iter().enumerate() {
            pen.hline(ix, ix + iw, cy - 0.5, pen.th.line);
            let mut cx = ix;
            for c in 0..9 {
                let inner = (col_w[c] - 16.0).max(1.0);
                pen.wrapped(&r[c], f13, pen.th.fg, pos2(cx + 8.0, cy + 6.5), Wrap::Width(inner), None, Deco::default());
                cx += col_w[c];
            }
            cy += row_hs[i];
        }
    } else {
        cy += table_h;
    }

    draw_small_line(pen, ix, cy, "汇总不含回环接口 lo");
    sec_h
}

fn draw_fw_section(pen: &Pen, x: f32, y: f32, w: f32, data: &HostMetrics) -> f32 {
    let ix = x + 15.0;
    let iw = (w - 30.0).max(0.0);
    let cols = grid_tracks(iw, 8.0, 2);
    let n_rows = (data.firewall.len() + 1) / 2;
    let item_h = 8.0 + theme::line_h(16.0) + 8.0; // 37
    let list_h = if n_rows == 0 {
        0.0
    } else {
        n_rows as f32 * item_h + (n_rows.saturating_sub(1)) as f32 * 8.0
    };
    let sec_h = 13.0 + 25.0 + list_h + 13.0;

    draw_section_box(pen, x, y, w, sec_h);
    let mut cy = y + 13.0;
    cy += draw_h3(pen, ix, cy, "防火墙");

    if !measuring() {
        let f_name = theme::bold(16.0);
        let f_pill = theme::bold(12.0);
        let pill_h = theme::line_h(16.0); // stretched to flex item inner height = 21
        for (idx, fw) in data.firewall.iter().enumerate() {
            let row = idx / 2;
            let col = idx % 2;
            let lx = ix + if col == 0 { 0.0 } else { cols[0] + 8.0 };
            let ly = cy + row as f32 * (item_h + 8.0);
            let lw = cols[col];
            pen.rbox(rect(lx, ly, lw, item_h), 8.0, pen.th.bg, None);
            pen.text(&fw.name, f_name, pen.th.fg, pos2(lx + 10.0, ly + 8.0));

            let (label, color) = fw_pill(fw, pen);
            let tw = q64_floor(text::text_width(label, f_pill));
            let pw = tw + 16.0;
            let px = lx + lw - 10.0 - pw;
            let py = ly + 8.0;
            pen.rbox(rect(px, py, pw, pill_h), 99.0, pen.th.bg, None);
            pen.text(label, f_pill, color, pos2(px + 8.0, py + 2.0));
        }
    }
    sec_h
}

fn fw_pill(f: &FirewallMetric, pen: &Pen) -> (&'static str, Color32) {
    if !f.present {
        ("无", pen.th.muted)
    } else if f.active {
        ("有 · 开启", pen.th.acc)
    } else {
        ("有 · 关闭", pen.th.acc2)
    }
}

fn draw_log_block(
    ui: Option<&mut Ui>,
    pen: &Pen,
    x: f32,
    y: f32,
    w: f32,
    title: &str,
    lines: &[String],
    empty: &str,
    scroll: &mut Scroll,
    salt: &'static str,
) -> f32 {
    let ix = x + 15.0;
    let iw = (w - 30.0).max(0.0);
    if lines.is_empty() {
        let f16 = theme::sans(16.0);
        let ph = pen.wrapped_h(empty, f16, Wrap::Width(iw.max(1.0)), None);
        // h3 (17, mb 8) collapses with p (mt 16) -> gap 16; p mb 16 before section pad 12.
        let sec_h = 13.0 + theme::line_h(13.0) + 16.0 + ph + 16.0 + 13.0;
        draw_section_box(pen, x, y, w, sec_h);
        let mut cy = y + 13.0;
        if !measuring() {
            pen.text(title, theme::semi(13.0), pen.th.muted, pos2(ix, cy));
        }
        cy += theme::line_h(13.0) + 16.0;
        if !measuring() {
            pen.wrapped(empty, f16, pen.th.muted, pos2(ix, cy), Wrap::Width(iw.max(1.0)), None, Deco::default());
        }
        sec_h
    } else {
        let joined = lines.join("\n");
        let pre_h = measure_pre_h(pen, &joined, iw);
        let sec_h = 13.0 + 25.0 + pre_h + 13.0;
        draw_section_box(pen, x, y, w, sec_h);
        let mut cy = y + 13.0;
        cy += draw_h3(pen, ix, cy, title);
        draw_pre(ui, pen, rect(ix, cy, iw, pre_h), &joined, scroll, salt);
        sec_h
    }
}

fn draw_fold_section(
    mut ui: Option<&mut Ui>,
    pen: &Pen,
    x: f32,
    y: f32,
    w: f32,
    title: &str,
    empty: &str,
    fold: &mut FoldState,
    salt: &'static str,
) -> (f32, bool) {
    let ix = x + 15.0;
    let iw = (w - 30.0).max(0.0);
    let btn_h = 25.0; // h3 (17) + mb (8) inside flex button

    enum Body<'a> {
        None,
        Banner(&'a str),
        Para(&'a str),
        Pre(String),
    }

    let body = if !fold.open {
        Body::None
    } else if !fold.err.is_empty() {
        Body::Banner(&fold.err)
    } else {
        match &fold.lines {
            None => Body::Para("正在获取…"),
            Some(rows) if rows.is_empty() => Body::Para(empty),
            Some(rows) => Body::Pre(rows.join("\n")),
        }
    };

    let f16 = theme::sans(16.0);
    let body_h = match &body {
        Body::None => 0.0,
        Body::Banner(msg) => pen.wrapped_h(msg, f16, Wrap::Width((iw - 20.0).max(1.0)), None) + 16.0,
        Body::Para(msg) => 16.0 + pen.wrapped_h(msg, f16, Wrap::Width(iw.max(1.0)), None) + 16.0,
        Body::Pre(joined) => measure_pre_h(pen, joined, iw),
    };
    let sec_h = 13.0 + btn_h + body_h + 13.0;

    draw_section_box(pen, x, y, w, sec_h);
    let by = y + 13.0;
    let btn_r = rect(ix, by, iw, btn_h);
    let mut clicked = false;
    if !measuring() {
        if let Some(ui) = ui.as_deref_mut() {
            let resp = ui.interact(btn_r, Id::new(salt), Sense::click());
            if resp.hovered() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
            clicked = resp.clicked();
        }
        let chev = if fold.open { "▾" } else { "▸" };
        pen.text(chev, theme::sans(16.0), pen.th.muted, pos2(ix, by + 1.0));
        pen.text(title, theme::semi(13.0), pen.th.muted, pos2(ix + 24.0, by));
    }

    let cy = by + btn_h;
    match body {
        Body::None => {}
        Body::Banner(msg) => {
            draw_banner(pen, ix, cy, iw, msg);
        }
        Body::Para(msg) => {
            if !measuring() {
                pen.wrapped(msg, f16, pen.th.muted, pos2(ix, cy + 16.0), Wrap::Width(iw.max(1.0)), None, Deco::default());
            }
        }
        Body::Pre(joined) => {
            draw_pre(ui, pen, rect(ix, cy, iw, body_h), &joined, &mut fold.scroll, salt);
        }
    }

    (sec_h, clicked)
}

fn pre_content_h(pen: &Pen, text: &str, box_w: f32) -> f32 {
    let f = theme::mono(12.0);
    let inner_w = (box_w - 24.0).max(1.0);
    let h = pen.wrapped_h(text, f, Wrap::PreBreakAll(inner_w), Some(MON_LOG_LINE_H));
    h + 20.0
}

fn measure_pre_h(pen: &Pen, text: &str, box_w: f32) -> f32 {
    let raw = pre_content_h(pen, text, box_w);
    if raw > MON_LOG_MAX_H {
        MON_LOG_MAX_H
    } else {
        raw
    }
}

fn draw_pre(ui: Option<&mut Ui>, pen: &Pen, r: Rect, text: &str, scroll: &mut Scroll, salt: &'static str) {
    if measuring() {
        return;
    }
    pen.rbox(r, 8.0, pen.th.bg, None);
    let f = theme::mono(12.0);
    let full_h = pre_content_h(pen, text, r.width());
    if full_h <= MON_LOG_MAX_H + 0.01 {
        scroll.offset = 0.0;
        let inner_w = (r.width() - 24.0).max(1.0);
        pen.clip(r).wrapped(text, f, pen.th.fg, pos2(r.left() + 12.0, r.top() + 9.75), Wrap::PreBreakAll(inner_w), Some(MON_LOG_LINE_H), Deco::default());
    } else if let Some(ui) = ui {
        let scrolled_h = pre_content_h(pen, text, (r.width() - SCROLLBAR_W).max(1.0)).round();
        let sc = Scroller::begin(scroll, Id::new(salt).with("pre"), r, scrolled_h);
        let vis_w = sc.visible_w();
        let off = sc.offset().round();
        let view = rect(r.left(), r.top(), vis_w, r.height());
        let (_cui, cpen, y0) = scroller::scrolled(ui, pen, view, off, salt);
        let inner_w = (vis_w - 24.0).max(1.0);
        cpen.wrapped(text, f, pen.th.fg, pos2(r.left() + 12.0, y0 + 9.75), Wrap::PreBreakAll(inner_w), Some(MON_LOG_LINE_H), Deco::default());
        sc.end(ui, pen);
    }
}

// ---------------------------------------------------------------- table & grid helpers

fn q64_floor(v: f32) -> f32 {
    (v * 64.0).floor() / 64.0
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

/// CSS `font-weight: 500` in the reference: Segoe UI Semibold for ASCII/Latin, YaHei Regular for CJK.
fn w500_width(s: &str, px: f32) -> f32 {
    let mut w = 0.0f32;
    for (run, ascii) in split_w500(s) {
        let f = if ascii { theme::semi(px) } else { theme::sans(px) };
        w += text::text_width(run, f);
    }
    w
}

fn w500_text(pen: &Pen, s: &str, px: f32, color: Color32, pos: egui::Pos2) -> f32 {
    let mut x = pos.x;
    for (run, ascii) in split_w500(s) {
        let f = if ascii { theme::semi(px) } else { theme::sans(px) };
        x += pen.text(run, f, color, pos2(x, pos.y));
    }
    x - pos.x
}

fn split_w500(s: &str) -> Vec<(&str, bool)> {
    let mut out = Vec::new();
    let mut start = 0usize;
    let mut cur_ascii: Option<bool> = None;
    for (idx, ch) in s.char_indices() {
        let a = ch.is_ascii();
        if let Some(prev) = cur_ascii {
            if prev != a {
                out.push((&s[start..idx], prev));
                start = idx;
                cur_ascii = Some(a);
            }
        } else {
            cur_ascii = Some(a);
        }
    }
    if let Some(a) = cur_ascii {
        out.push((&s[start..], a));
    }
    out
}

fn min_cell_w(s: &str, px: f32, w500: bool) -> f32 {
    let f = theme::sans(px);
    let mut m = 0.0f32;
    for word in s.split_whitespace() {
        if word.is_ascii() {
            let w = if w500 { w500_width(word, px) } else { text::text_width(word, f) };
            m = m.max(w);
        } else {
            let mut buf = [0u8; 4];
            for ch in word.chars() {
                let cs = ch.encode_utf8(&mut buf);
                let w = if w500 { w500_width(cs, px) } else { text::text_width(cs, f) };
                m = m.max(w);
            }
        }
    }
    q64_floor(m) + 16.0
}

fn table_col_widths<const N: usize>(min_w: &[f32; N], max_w: &[f32; N], total: f32) -> [f32; N] {
    let mut out = [0.0f32; N];
    if N == 0 || total <= 0.0 {
        return out;
    }
    let sum_max: f32 = max_w.iter().sum();
    let sum_min: f32 = min_w.iter().sum();
    let mut used = 0.0f32;
    if sum_max <= total && sum_max > 0.0 {
        for i in 0..N - 1 {
            out[i] = q64_floor(max_w[i] * total / sum_max);
            used += out[i];
        }
    } else if sum_min < total && sum_max > sum_min {
        let extra = total - sum_min;
        let span = sum_max - sum_min;
        for i in 0..N - 1 {
            out[i] = q64_floor(min_w[i] + extra * (max_w[i] - min_w[i]) / span);
            used += out[i];
        }
    } else if sum_min > 0.0 {
        for i in 0..N - 1 {
            out[i] = q64_floor(min_w[i] * total / sum_min);
            used += out[i];
        }
    }
    out[N - 1] = (total - used).max(0.0);
    out
}

// ---------------------------------------------------------------- formatting (JS parity)

fn or_dash(s: &str) -> &str {
    if s.is_empty() { "—" } else { s }
}

fn first_nonempty<'a>(list: &[&'a str]) -> &'a str {
    for &s in list {
        if !s.is_empty() {
            return s;
        }
    }
    "—"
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

fn grouped(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, ch) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

fn fmt_bytes(bytes: f64) -> String {
    let b = bytes.max(0.0);
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    if b < KB {
        format!("{} B", js_fixed(b, 0))
    } else if b < MB {
        format!("{} KB", js_fixed(b / KB, 1))
    } else if b < GB {
        format!("{} MB", js_fixed(b / MB, 1))
    } else {
        format!("{} GB", js_fixed(b / GB, 2))
    }
}

fn fmt_bytes_kb(kb: u64) -> String {
    fmt_bytes(kb as f64 * 1024.0)
}

fn fmt_rate(bps: f64) -> String {
    format!("{}/s", fmt_bytes(bps))
}

fn fmt_uptime(secs: u64) -> String {
    let d = secs / 86400;
    let h = (secs % 86400) / 3600;
    let m = (secs % 3600) / 60;
    if d > 0 {
        format!("{d} 天 {h} 小时")
    } else if h > 0 {
        format!("{h} 小时 {m} 分")
    } else {
        format!("{m} 分钟")
    }
}

fn is_loop(name: &str) -> bool {
    name == "lo" || name.starts_with("lo:")
}

fn net_delta(curr: &[NetMetric], prev: Option<&[NetMetric]>, iface: &str) -> (f64, f64) {
    let Some(a) = curr.iter().find(|n| n.iface == iface) else {
        return (0.0, 0.0);
    };
    let Some(b) = prev.and_then(|p| p.iter().find(|n| n.iface == iface)) else {
        return (0.0, 0.0);
    };
    let rx = (a.rx_bytes as f64 - b.rx_bytes as f64).max(0.0) / POLL_SECS;
    let tx = (a.tx_bytes as f64 - b.tx_bytes as f64).max(0.0) / POLL_SECS;
    (rx, tx)
}
