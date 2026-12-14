//! The AI dock next to the terminal (port of `AiPanel.tsx`): the splitter, the header with its
//! buttons, the message history and the composer, plus the per-session state behind them.
//!
//! Every tab's panel stays mounted while the AI is on (also when it is not the visible one), so
//! it keeps receiving the backend's events; [`tick`] mounts and unmounts them and must run every
//! frame, before any panel is drawn.

use std::sync::atomic::{AtomicU8, Ordering};

use eframe::egui::{self, Color32, CursorIcon, Id, PointerButton, Rect, Sense, Ui};

use crate::app::App;
use crate::backend::Done;
use crate::icons::{self, Icon};
use crate::kit::{child, image_key, pos2, rect, Pen};
use crate::scroller::{take_wheel, Scroll, WHEEL_LINE};
use crate::text::{self, Deco, Wrap};
use crate::theme;
use crate::widgets::{button, Btn};

const AI_DOCK_MIN: f32 = 320.0;
const AI_DOCK_MAX_RATIO: f32 = 0.4;
/// `aside { gap: 10px }` between the dock's children.
const GAP: f32 = 10.0;
/// `.ai-history { gap: 8px }` between the rows.
const ROW_GAP: f32 = 8.0;
/// How long a copy button shows its check mark.
const COPIED_FOR: f64 = 1.2;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Role {
    User,
    Assistant,
    System,
}

#[derive(Clone, Debug)]
struct Msg {
    role: Role,
    text: String,
}

impl Msg {
    fn new(role: Role, text: impl Into<String>) -> Self {
        Self { role, text: text.into() }
    }
}

/// State of one panel (the component's `useState`s).
#[derive(Default)]
pub struct AiPane {
    /// Mounted: kept while the AI is on; events are only taken while mounted.
    mounted: bool,
    /// The host facts are being collected (`aiPrepare` has not answered yet).
    probing: bool,
    msgs: Vec<Msg>,
    input: String,
    waiting: bool,
    wait_user: bool,
    status: String,
    /// Scroll offset of the history.
    scroll: Scroll,
    /// Scroll to the bottom at the next layout (`scrollTo` after the messages or status changed).
    stick: bool,
    /// Scroll offset of the composer's text once it is taller than `max-height`.
    ta_scroll: Scroll,
    /// Splitter drag: `(x where it started, dock width then)`.
    drag: Option<(f32, f32)>,
    /// Per message: when its copy button was last clicked.
    copied: Vec<Option<f64>>,
    /// The composer had the keyboard focus in the previous frame.
    had_focus: bool,
}

// ---------------------------------------------------------------- focus owner

/// Values of the caret's owner ([`focus_owner`]), `focusOwner.ts`.
pub const FOCUS_TERM: u8 = 0;
pub const FOCUS_AI: u8 = 1;
pub const FOCUS_OTHER: u8 = 2;

/// Which input surface holds the caret; the terminal starts with it.
static OWNER: AtomicU8 = AtomicU8::new(FOCUS_TERM);

/// The panels of the cluster overview, by project id.
static CLUSTER: std::sync::LazyLock<std::sync::Mutex<std::collections::HashMap<String, AiPane>>> =
    std::sync::LazyLock::new(|| std::sync::Mutex::new(std::collections::HashMap::new()));

thread_local! {
    /// The session whose composer was drawn with the keyboard focus last.
    static FOCUSED: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
}

/// Who holds the caret: [`FOCUS_TERM`], [`FOCUS_AI`] or [`FOCUS_OTHER`].
pub fn focus_owner() -> u8 {
    OWNER.load(Ordering::SeqCst)
}

/// `FocusOwner.claim(kind)`.
pub fn focus_claim(kind: u8) {
    OWNER.store(kind, Ordering::SeqCst)
}

fn cluster_panes() -> std::sync::MutexGuard<'static, std::collections::HashMap<String, AiPane>> {
    CLUSTER.lock().unwrap_or_else(|p| p.into_inner())
}

fn composer_id(session_id: &str) -> Id {
    Id::new("ai.composer").with(session_id)
}

/// Mounts a panel: fresh state, then (unless it is a cluster's) the host facts are collected.
fn mount(pane: &mut AiPane, cluster: bool) {
    *pane = AiPane::default();
    pane.mounted = true;
    if cluster {
        pane.msgs.push(Msg::new(Role::System, "集群助手已就绪。指令会自动抓取已连接节点的日志并做综合分析。"));
    } else {
        pane.waiting = true;
        pane.probing = true;
        pane.status = "正在异步加载主机信息…".into();
    }
    pane.stick = true;
}

/// Keeps the mounted panels in step with `aiOn`, as React did by rendering them: a tab's panel is
/// mounted while the AI is on (and collects the host facts), and loses all state when it is off.
/// A panel whose stage is hidden cannot keep the caret. Call every frame, before drawing.
pub fn tick(app: &mut App, ctx: &egui::Context) {
    let on = app.m.ai_on;
    let current = app.m.current_id().map(str::to_owned);
    let stage_shown = app.m.side == crate::model::Side::Term;
    let mut probe = Vec::new();
    for t in &mut app.m.tabs {
        if !on {
            if t.ai.mounted {
                t.ai = AiPane::default();
            }
            continue;
        }
        if !t.ai.mounted {
            mount(&mut t.ai, false);
            probe.push(t.id.clone());
        } else if t.ai.had_focus && !(stage_shown && current.as_deref() == Some(t.id.as_str())) {
            // The stage is hidden: the textarea is blurred.
            t.ai.had_focus = false;
            ctx.memory_mut(|m| m.surrender_focus(composer_id(&t.id)));
        }
    }
    if !on {
        cluster_panes().clear();
    }
    // The composer of a tab that was closed while focused must not keep the caret.
    let focused = FOCUSED.with(|f| f.borrow().clone());
    if let Some(id) = focused.filter(|id| !app.m.tabs.iter().any(|t| &t.id == id)) {
        ctx.memory_mut(|m| m.surrender_focus(composer_id(&id)));
        FOCUSED.with(|f| *f.borrow_mut() = None);
    }
    for id in probe {
        let be = app.be.clone();
        app.spawn(async move {
            let result = crate::ai::ai_prepare(&be, id.clone()).await;
            Done::AiPrepared { session_id: id, result }
        });
    }
}

/// Takes a tab's panel out of the model for the time of an update.
fn take_pane(app: &mut App, session_id: &str) -> Option<AiPane> {
    app.m.tab_mut(session_id).map(|t| std::mem::take(&mut t.ai))
}

fn put_pane(app: &mut App, session_id: &str, pane: AiPane) {
    if let Some(t) = app.m.tab_mut(session_id) {
        t.ai = pane;
    }
}

/// `AiEvent` of the backend for `session_id`.
pub fn on_event(app: &mut App, session_id: &str, kind: &str, role: &str, text: &str) {
    let cluster = session_id.starts_with("cluster:");
    let mut panes = cluster_panes();
    let mut pane = if cluster { panes.remove(session_id) } else { take_pane(app, session_id) };
    let mut pending = Vec::new();
    if let Some(p) = pane.as_mut().filter(|p| p.mounted) {
        match kind {
            "waiting" => {
                p.waiting = true;
                p.wait_user = false;
            }
            "danger" => {
                p.waiting = true;
                p.wait_user = true;
                p.status = "等待你确认危险命令…".into();
            }
            "wait-user" => {
                p.waiting = true;
                p.wait_user = true;
                p.status = if text.is_empty() { "等待你完成本地操作…".into() } else { text.into() };
            }
            "waiting-end" | "done" => {
                p.waiting = false;
                p.wait_user = false;
            }
            "status" => p.status = text.into(),
            "message" | "error" => pending.push(Msg::new(
                match role {
                    "user" => Role::User,
                    "assistant" => Role::Assistant,
                    _ => Role::System,
                },
                text,
            )),
            _ => {}
        }
        if kind == "done" {
            p.status = if text == "本轮结束" { String::new() } else { text.into() };
        }
        if matches!(kind, "waiting" | "danger" | "wait-user" | "waiting-end" | "done" | "status" | "message" | "error") {
            p.stick = true;
        }
    }
    if let Some(p) = pane.as_mut() {
        for m in pending {
            p.msgs.push(m);
            p.copied.push(None);
        }
    }
    if cluster {
        if let Some(p) = pane {
            panes.insert(session_id.to_owned(), p);
        }
    } else if let Some(p) = pane {
        put_pane(app, session_id, p);
    }
}

/// Backend results of the panels; returns `true` when `d` was consumed.
pub fn on_done(app: &mut App, d: &Done) -> bool {
    match d {
        Done::AiPrepared { session_id, result } => {
            let mut pane = take_pane(app, session_id);
            if let Some(p) = pane.as_mut().filter(|p| p.mounted && p.probing) {
                p.probing = false;
                p.waiting = false;
                p.status.clear();
                p.msgs = vec![Msg::new(
                    Role::System,
                    match result {
                        Ok(facts) if !facts.trim().is_empty() => format!("已采集当前服务器信息：\n{facts}"),
                        Ok(_) => "未能采集主机信息，仍可提问；建议先检查连接。".into(),
                        Err(e) => format!("采集主机信息失败：{e}"),
                    },
                )];
                p.copied = vec![None];
                p.stick = true;
            }
            if let Some(p) = pane {
                put_pane(app, session_id, p);
            }
            true
        }
        Done::AiResult { session_id, result } => {
            let cluster = session_id.starts_with("cluster:");
            let mut panes = cluster_panes();
            let mut pane = if cluster { panes.remove(session_id) } else { take_pane(app, session_id) };
            if let (Some(p), Err(e)) = (pane.as_mut().filter(|p| p.mounted), result) {
                p.waiting = false;
                p.wait_user = false;
                p.status.clear();
                p.msgs.push(Msg::new(Role::System, e));
                p.copied.push(None);
                p.stick = true;
            }
            if cluster {
                if let Some(p) = pane {
                    panes.insert(session_id.to_owned(), p);
                }
            } else if let Some(p) = pane {
                put_pane(app, session_id, p);
            }
            true
        }
        _ => false,
    }
}

/// `send()`: asks the model, or queues the text while a run is waiting for the user.
fn send(app: &mut App, pane: &mut AiPane, session_id: &str, nodes: &[(&str, &str, &str)]) {
    let text = pane.input.trim().to_owned();
    if text.is_empty() || (pane.waiting && !pane.wait_user) {
        return;
    }
    pane.input.clear();
    if !pane.wait_user {
        pane.waiting = true;
        pane.status = "正在思考…".into();
    }
    pane.stick = true;
    let be = app.be.clone();
    let sid = session_id.to_owned();
    let nodes: Vec<(String, String, String)> = nodes.iter().map(|(a, b, c)| ((*a).to_owned(), (*b).to_owned(), (*c).to_owned())).collect();
    app.spawn(async move {
        let result = if nodes.is_empty() {
            crate::ai::ai_ask(be.emitter(), &be, sid.clone(), text).await
        } else {
            crate::ai::ai_cluster_ask(be.emitter(), &be, sid.clone(), text, nodes).await
        };
        Done::AiResult { session_id: sid, result }
    });
}

/// The dock of the current tab, in `r` (the `.ai-dock` box, borders included).
pub fn draw(app: &mut App, ui: &mut Ui, pen: &Pen, r: Rect, tab_id: &str) {
    let Some(mut pane) = take_pane(app, tab_id) else { return };
    if pane.mounted {
        draw_pane(app, ui, pen, r, tab_id, &mut pane, &[]);
    }
    put_pane(app, tab_id, pane);
}

/// The dock of the cluster overview (`ClusterPane`): session `cluster:<project id>`, asking with
/// the live nodes `(saved session id, tab id, name)`. Call once the AI is on, with the dock rect.
pub fn draw_cluster(app: &mut App, ui: &mut Ui, pen: &Pen, r: Rect, project_id: &str, nodes: &[(&str, &str, &str)]) {
    let session_id = format!("cluster:{project_id}");
    let mut panes = cluster_panes();
    let mut pane = panes.remove(&session_id).unwrap_or_default();
    if !pane.mounted {
        mount(&mut pane, true);
    }
    draw_pane(app, ui, pen, r, &session_id, &mut pane, nodes);
    panes.insert(session_id, pane);
}

/// `color-mix(in srgb, a p%, b)` for opaque colours. The browser rounds to the nearest 8-bit
/// value with ties going down (195 and 20 at 18% give 51, not 52), unlike [`theme::mix`].
fn mix(a: Color32, pct: f32, b: Color32) -> Color32 {
    let ch = |x: u8, y: u8| {
        let v = x as f64 * pct as f64 + y as f64 * (1.0 - pct as f64);
        (v + 0.5 - 1e-7).floor().clamp(0.0, 255.0) as u8
    };
    Color32::from_rgb(ch(a.r(), b.r()), ch(a.g(), b.g()), ch(a.b(), b.b()))
}

/// A filled box whose four corners have their own radii (top-left, top-right, bottom-right,
/// bottom-left), with exact coverage.
fn box4(pen: &Pen, r: Rect, radii: [f32; 4], color: Color32) {
    if r.width() <= 0.0 || r.height() <= 0.0 {
        return;
    }
    let s = pen.s();
    let key = image_key(0xa1_b0b0, &[(r.width() * s).round(), (r.height() * s).round(), radii[0] * s, radii[1] * s, radii[2] * s, radii[3] * s, color.r() as f32, color.g() as f32, color.b() as f32]);
    pen.image(key, r, |_, iw, ih| {
        let (w, h) = (iw as f32, ih as f32);
        let rad = |v: f32| v.min(w / 2.0).min(h / 2.0).max(0.0);
        let (tl, tr, br, bl) = (rad(radii[0] * s), rad(radii[1] * s), rad(radii[2] * s), rad(radii[3] * s));
        let mut pixels = Vec::with_capacity((iw * ih) as usize);
        let mut row = vec![0.0f32; iw as usize];
        for j in 0..ih {
            row.iter_mut().for_each(|c| *c = 0.0);
            for t in 0..4 {
                let y = j as f32 + (t as f32 + 0.5) / 4.0;
                let edge = |top: f32, bottom: f32| -> (bool, f32) {
                    if y < top {
                        return (true, top - (top * top - (top - y) * (top - y)).max(0.0).sqrt());
                    }
                    if y > h - bottom {
                        return (true, bottom - (bottom * bottom - (y - (h - bottom)) * (y - (h - bottom))).max(0.0).sqrt());
                    }
                    (false, 0.0)
                };
                let (lc, l) = edge(tl, bl);
                let (rc, rr) = edge(tr, br);
                let left = if lc { l } else { 0.0 };
                let right = if rc { w - rr } else { w };
                if right > left {
                    let i0 = left.floor().max(0.0) as usize;
                    let i1 = right.ceil().min(iw as f32) as usize;
                    for (i, c) in row.iter_mut().enumerate().take(i1).skip(i0) {
                        let cov = right.min(i as f32 + 1.0) - left.max(i as f32);
                        if cov > 0.0 {
                            *c += cov / 4.0;
                        }
                    }
                }
            }
            for c in &row {
                pixels.push(theme::scaled(color, c.clamp(0.0, 1.0)));
            }
        }
        egui::ColorImage { size: [iw as usize, ih as usize], pixels }
    });
}

/// The widest line of `glyphs` laid out without wrapping (the max-content width).
fn max_content_width(glyphs: &[text::Glyph], f: text::F) -> f32 {
    text::layout(glyphs, f, Wrap::Pre(f32::INFINITY), 0.0).rows.iter().fold(0.0f32, |w, r| w.max(r.width))
}

/// Line boxes of a `white-space: pre-wrap` block: its rows, minus the empty one a trailing
/// newline leaves at the end.
fn block_rows(laid: &text::Laid) -> usize {
    let n = laid.rows.len();
    if n > 1 && laid.rows[n - 1].start == laid.rows[n - 1].end {
        n - 1
    } else {
        n
    }
}

/// One message of the history, laid out from the top-left of the history's padding box.
struct Item {
    role: Role,
    text: String,
    bubble: Rect,
    f: text::F,
    line_h: f32,
    laid: text::Laid,
    rows: usize,
}

fn draw_pane(app: &mut App, ui: &mut Ui, pen: &Pen, r: Rect, session_id: &str, pane: &mut AiPane, nodes: &[(&str, &str, &str)]) {
    let th = &pen.th;
    let now = ui.input(|i| i.time);
    let ctx = ui.ctx().clone();
    let px = pen.px();
    if r.width() < 2.0 * px || r.height() <= 0.0 {
        return;
    }
    // `apply()`: the dock keeps between `AI_DOCK_MIN` and 40% of the stage.
    let stage_left = ctx.screen_rect().left() + crate::sidebar::W;
    let stage_w = r.right() - stage_left;
    let max_w = (stage_w * AI_DOCK_MAX_RATIO).floor().max(AI_DOCK_MIN);
    let next = app.m.ai_dock_w.min(max_w).max(AI_DOCK_MIN);
    if next != app.m.ai_dock_w {
        app.m.ai_dock_w = next;
    }
    // `aside`: background and right border; `.ai-dock`: left border.
    pen.rect(r, th.bg2);
    pen.vline(r.left(), r.top(), r.bottom(), th.line);
    pen.vline(r.right() - px, r.top(), r.bottom(), th.line);
    let cx0 = r.left() + px;
    let cw = r.width() - 2.0 * px;
    let f13 = theme::sans(13.0);
    let f13b = theme::bold(13.0);
    let f12 = theme::sans(12.0);

    // ---- header: the title, then "继续" and "打断" when they apply, spread with `space-between`.
    let mut labels: Vec<&'static str> = Vec::new();
    if pane.wait_user {
        labels.push("继续");
    }
    if pane.waiting {
        labels.push("打断");
    }
    // `.ai-stop`: 2px padding and 1px border around a `normal` 12px line box.
    let btn_h = 6.0 + theme::line_h(12.0);
    let content_h = if labels.is_empty() { 13.0 } else { btn_h };
    let head = rect(cx0, r.top(), cw, 33.0 + content_h);
    css_shadow(&pen.clip(rect(cx0, r.top(), cw, r.height())), head, 8.0, 10.0, -8.0, theme::black_a(0.6));
    pen.rect(head, th.bg2);
    pen.hline(cx0, cx0 + cw, head.bottom() - px, theme::black_a(0.6));
    let title_w = text::text_width("AI助手", f13b);
    let widths: Vec<f32> = labels.iter().map(|l| text::text_width(l, f12) + 18.0).collect();
    let gap = if widths.is_empty() { 0.0 } else { (cw - 24.0 - title_w - widths.iter().sum::<f32>()).max(0.0) / widths.len() as f32 };
    pen.line("AI助手", f13b, th.fg, pos2(cx0 + 12.0, head.top() + 16.0 + (content_h - 13.0) / 2.0), Some(13.0), 0.0);
    let mut x = cx0 + 12.0 + title_w + gap;
    let mut stop = None;
    for (i, l) in labels.iter().enumerate() {
        let br = rect(x, head.top() + 16.0, widths[i], btn_h);
        let resp = button(ui, pen, Id::new("ai.stop").with(session_id).with(*l), br, &Btn::new(l).font(f12).fill(Color32::TRANSPARENT));
        if resp.clicked() {
            stop = Some(*l);
        }
        x += widths[i] + gap;
    }
    if let Some(l) = stop {
        if l == "继续" {
            let _ = crate::ai::ai_resume(&app.be, session_id.to_owned());
        } else {
            let _ = crate::ai::ai_cancel(&app.be, session_id.to_owned());
        }
    }

    let disabled = pane.waiting && !pane.wait_user;
    let placeholder = if pane.wait_user {
        "完成后发消息、点「继续」，或等终端回到提示符"
    } else if pane.waiting {
        "等待终端命令完成…"
    } else {
        "例如：配置 nginx 反向代理"
    };

    // ---- the composer grows with its text (`.ai-input`: 8px 10px 12px).
    let ta_w = cw - 20.0;
    let (ta_h, _) = crate::ai_composer::fit_with_placeholder(&pane.input, placeholder, f13, ta_w);
    let hist = rect(cx0, head.bottom() + GAP, cw, (r.bottom() - (20.0 + ta_h) - GAP - (head.bottom() + GAP)).max(0.0));
    let ta = rect(cx0 + 10.0, r.bottom() - 12.0 - ta_h, ta_w, ta_h);

    // ---- history: rows of an avatar and a bubble, then the status line.
    let inner_w = cw - 24.0;
    let max_bubble = (inner_w - 36.0).max(0.0);
    let mut y = 10.0;
    let mut items: Vec<Item> = Vec::with_capacity(pane.msgs.len());
    for m in &pane.msgs {
        let (f, line_h) = if m.role == Role::System { (f12, 18.0) } else { (f13, crate::ai_composer::LINE_H) };
        let glyphs = text::shape(&m.text, f);
        let bw = (max_content_width(&glyphs, f) + 38.0).min(max_bubble);
        let laid = crate::ai_composer::wrap(&glyphs, f, (bw - 38.0).max(0.0));
        let rows = if m.text.is_empty() { 0 } else { block_rows(&laid) };
        let bh = 16.0 + line_h * rows as f32;
        let bx = if m.role == Role::User { inner_w - 36.0 - bw } else { 36.0 };
        items.push(Item { role: m.role, text: m.text.clone(), bubble: rect(bx, y, bw, bh), f, line_h, laid, rows });
        y += bh.max(28.0) + ROW_GAP;
    }
    let status_line_h = 18.0;
    let status_laid = if pane.status.is_empty() {
        None
    } else {
        let glyphs = text::shape(&pane.status, f12);
        let laid = crate::ai_composer::wrap(&glyphs, f12, inner_w.max(0.0));
        let rows = block_rows(&laid).max(1);
        let t = y;
        y += status_line_h * rows as f32;
        Some((t, laid, rows))
    };
    let content_h = if items.is_empty() && status_laid.is_none() { 0.0 } else { y + 10.0 };
    let max_scroll = (content_h - hist.height()).max(0.0);
    if pane.stick {
        pane.scroll.offset = max_scroll;
        pane.stick = false;
    }
    if !pane.scroll.offset.is_finite() || pane.scroll.offset < 0.0 {
        pane.scroll.offset = 0.0;
    }
    if pane.scroll.offset > max_scroll {
        pane.scroll.offset = max_scroll;
    }
    if max_scroll > 0.0 && ui.rect_contains_pointer(hist) {
        let mut delta = 0.0;
        ui.input(|i| {
            for ev in &i.events {
                if let egui::Event::MouseWheel { unit, delta: d, .. } = ev {
                    delta += match unit {
                        egui::MouseWheelUnit::Line => d.y * WHEEL_LINE,
                        egui::MouseWheelUnit::Point => d.y,
                        egui::MouseWheelUnit::Page => d.y * hist.height(),
                    };
                }
            }
        });
        delta = take_wheel(delta);
        pane.scroll.offset = (pane.scroll.offset - delta).clamp(0.0, max_scroll);
    }
    let off = pane.scroll.offset;
    let x_left = hist.left() + 12.0;
    let hp = pen.clip(hist);
    {
        let hui = child(ui, hist, "ai.history");
        for (i, it) in items.iter().enumerate() {
            let top = hist.top() + it.bubble.top() - off;
            let b = rect(x_left + it.bubble.left(), top, it.bubble.width(), it.bubble.height());
            let user = it.role == Role::User;
            let av_x = if user { x_left + inner_w - 28.0 } else { x_left };
            hp.disk(pos2(av_x + 14.0, top + 14.0), 14.0, 0.0, if user { th.bg3 } else { mix(th.acc, 0.22, th.bg3) });
            icons::draw(&hp, if user { Icon::User } else { Icon::Robot }, rect(av_x + 6.0, top + 6.0, 16.0, 16.0), if user { th.fg } else { th.acc });
            box4(&hp, b, if user { [10.0, 10.0, 4.0, 10.0] } else { [10.0, 10.0, 10.0, 4.0] }, if user { mix(th.acc, 0.18, th.bg) } else { th.bg });
            text::paint_block(&hp.ctx, &hp.p, it.f, &it.laid, 0..it.rows, if it.role == Role::System { th.muted } else { th.fg }, pos2(b.left() + 10.0, top + 8.0), Some(it.line_h), Deco::default());
            // `.ai-copy`: copy mark that turns into a check mark for a moment after a click.
            let cr = rect(b.right() - 26.0, top + 4.0, 22.0, 22.0);
            let resp = hui.interact(cr, Id::new("ai.copy").with(session_id).with(i), Sense::click());
            let copied = pane.copied.get(i).copied().flatten();
            let ok = copied.map_or(false, |t| now - t < COPIED_FOR);
            if copied.map_or(false, |t| now - t >= COPIED_FOR) {
                pane.copied[i] = None;
            } else if let Some(t) = copied {
                ui.ctx().request_repaint_after(std::time::Duration::from_secs_f64((t + COPIED_FOR - now).max(0.02)));
            }
            if resp.hovered() && !ok {
                hp.rbox(cr, 4.0, theme::alpha(th.acc, 0.14), None);
            }
            icons::draw(&hp, if ok { Icon::Check } else { Icon::CopyBubble }, rect(cr.left() + 4.0, cr.top() + 4.0, 14.0, 14.0), if ok || resp.hovered() { th.acc } else { th.muted });
            if resp.hovered() {
                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            }
            if resp.clicked() {
                app.copy_to_clipboard(it.text.clone());
                pane.copied[i] = Some(now);
            }
        }
    }
    if let Some((t, laid, rows)) = status_laid {
        text::paint_block(&hp.ctx, &hp.p, f12, &laid, 0..rows, th.acc, pos2(x_left, hist.top() + t - off), Some(status_line_h), Deco::default());
    }

    // ---- composer and send button.
    let press = ui.input(|i| {
        i.events.iter().find_map(|ev| match ev {
            egui::Event::PointerButton { pressed: true, button: PointerButton::Primary, pos, .. } => Some(*pos),
            _ => None,
        })
    });
    let term = rect(stage_left, r.top(), (r.left() - stage_left).max(0.0), r.height());
    let cid = composer_id(session_id);
    // `FocusOwner.takeAi()` on the composer; the terminal claims a press inside its own wrap.
    if let Some(p) = press {
        if ta.contains(p) && !disabled {
            focus_claim(FOCUS_AI);
        } else if term.contains(p) {
            focus_claim(FOCUS_TERM);
        }
    }
    let mut sent = false;
    let out = crate::ai_composer::composer(app, ui, pen, cid, ta, &mut pane.input, placeholder, disabled, &mut pane.ta_scroll);
    if out.focused {
        focus_claim(FOCUS_AI);
        FOCUSED.with(|f| *f.borrow_mut() = Some(session_id.to_owned()));
    }
    if disabled {
        pane.had_focus = false;
    } else {
        // The panel only fights the terminal for the caret: focus taken without a press is taken back.
        if pane.had_focus && !out.focused && press.is_none() {
            ui.memory_mut(|m| m.request_focus(cid));
        }
        // `pinAi`: a press inside the composer keeps the caret there.
        if let Some(p) = press {
            if ta.contains(p) && focus_owner() == FOCUS_AI {
                ui.memory_mut(|m| m.request_focus(cid));
            }
        }
        pane.had_focus = out.focused;
    }
    if out.enter {
        sent = true;
    }
    let send_r = rect(ta.right() - 32.0, ta.bottom() - 31.0, 26.0, 26.0);
    let can_send = !disabled && !pane.input.trim().is_empty();
    let resp = ui.interact(send_r, Id::new("ai.send").with(session_id), if can_send { Sense::click() } else { Sense::hover() });
    if resp.hovered() && can_send {
        pen.rbox(send_r, 6.0, theme::alpha(th.acc, 0.16), None);
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    icons::draw(pen, Icon::Send, icons::centered(pen, send_r, 15.0), if can_send { th.acc } else { theme::scaled(th.acc, 0.35) });
    if resp.clicked() {
        sent = true;
    }
    if sent {
        send(app, pane, session_id, nodes);
    }

    // ---- the splitter: 6px straddling the dock's left edge, above everything else.
    let split = rect(r.left() - 2.0 * px, r.top(), 6.0, r.height());
    let resp = ui.interact(split, Id::new("ai.split").with(session_id), Sense::click_and_drag());
    let pos = ui.input(|i| i.pointer.interact_pos());
    if resp.hovered() || resp.dragged() {
        ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal);
    }
    if resp.drag_started() {
        pane.drag = pos.map(|p| (p.x, app.m.ai_dock_w));
    }
    if resp.dragged() {
        if let (Some((x0, w0)), Some(p)) = (pane.drag, pos) {
            let max = (stage_w * AI_DOCK_MAX_RATIO).floor().max(AI_DOCK_MIN);
            app.m.ai_dock_w = (w0 + x0 - p.x).round().max(AI_DOCK_MIN).min(max);
        }
    }
    if resp.drag_stopped() || !ui.input(|i| i.pointer.any_down()) {
        pane.drag = None;
    }
}


/// The complementary error function (Abramowitz & Stegun 7.1.26).
fn erfc(x: f64) -> f64 {
    let sign = if x >= 0.0 { 1.0 } else { -1.0 };
    let x = x.abs();
    let t = 1.0 / (1.0 + 0.3275911 * x);
    let erf = 1.0 - (((((1.061405429 * t - 1.453152027) * t) + 1.421413741) * t - 0.284496736) * t + 0.254829592) * t * (-x * x).exp();
    1.0 - sign * erf
}

/// CSS `box-shadow: 0 <dy>px <blur>px <spread>px <color>` under the box `r`. A spread below 0
/// shrinks the shadow, which [`Pen::shadow`] cannot do. The shadow rectangle is blurred with a
/// Gaussian whose standard deviation is half the blur radius, sampled at the pixel centres.
fn css_shadow(pen: &Pen, r: Rect, dy: f32, blur: f32, spread: f32, color: Color32) {
    let s = pen.s();
    let sigma = blur / 2.0;
    let (x0, x1) = (r.left() - spread, r.right() + spread);
    let (y0, y1) = (r.top() - spread + dy, r.bottom() + spread + dy);
    let pad = blur * 2.0 + dy.abs() + 2.0;
    let outer = Rect::from_min_max(pos2(r.left() - pad, r.top() - pad), pos2(r.right() + pad, r.bottom() + pad));
    let key = image_key(0xa1_c5ad, &[x0, x1, y0, y1, sigma, r.left(), r.top(), r.right(), r.bottom(), s, color.r() as f32, color.g() as f32, color.b() as f32, color.a() as f32]);
    // Share of the half line left of `t` that lies in [a, b].
    let part = |t: f64, a: f64, b: f64| {
        let k = sigma as f64 * std::f64::consts::SQRT_2;
        0.5 * erfc((a - t) / k) - 0.5 * erfc((b - t) / k)
    };
    pen.image(key, outer, move |b, iw, ih| {
        let mut pixels = Vec::with_capacity((iw * ih) as usize);
        for j in 0..ih {
            let y = b.top() + j as f32 + 0.5;
            let py = part(y as f64, y0 as f64, y1 as f64);
            for i in 0..iw {
                let x = b.left() + i as f32 + 0.5;
                // Clipped to the outside of the border box.
                let inside = x >= r.left() && x < r.right() && y >= r.top() && y < r.bottom();
                let cov = if inside || sigma <= 0.0 { 0.0 } else { py * part(x as f64, x0 as f64, x1 as f64) };
                pixels.push(theme::scaled(color, cov.clamp(0.0, 1.0) as f32));
            }
        }
        egui::ColorImage { size: [iw as usize, ih as usize], pixels }
    });
}
