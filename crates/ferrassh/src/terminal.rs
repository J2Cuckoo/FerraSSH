//! The terminal view (port of `Terminal.tsx`): the canvas grid of the session, its scroll bar,
//! selection, context menu and keyboard input. The frame comes from the backend.
//!
//! Every cell is drawn the way the web UI drew it: a background rectangle, then the glyph at the
//! integer x of its cell, `row * cellH + 2` down, with canvas `textBaseline = "top"`.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::mpsc;
use std::sync::Arc;
use std::time::Duration;

use eframe::egui::epaint::Vertex;
use eframe::egui::{self, Color32, ColorImage, Context, CursorIcon, Id, ImageData, Mesh, Pos2, Rect, Sense, TextureHandle, TextureOptions, Ui};
use ferra_core::term::TermFrame;
use parking_lot::Mutex;

use crate::app::App;
use crate::backend::AppState;
use crate::kit::{pos2, rect, Pen};
use crate::terminal_dwrite::{self as dw, Fonts, Style};
use crate::theme;

const PAD_X: f32 = 8.0;
const SCROLL_W: f32 = 12.0;
const TERM_BG: u32 = 0x0b0f14;
const DEFAULT_TERM_FG: u32 = 0xd6_deeb;
const DEFAULT_FONT: &str = "JetBrains Mono, Cascadia Mono, Sarasa Mono SC, Noto Sans Mono CJK SC, Microsoft YaHei, monospace";
const FLAG_INVERSE: u16 = 1;
const FLAG_BOLD: u16 = 2;
const FLAG_ITALIC: u16 = 4;
const FLAG_WIDE: u16 = 0x20;
/// Cursor blink period (the `setInterval` of the web UI).
const BLINK: f64 = 0.53;

/// A grid cell, in history rows (`view row - scroll offset`).
type Pos = (i64, u32);
type Sel = (Pos, Pos);

#[derive(Clone, Copy)]
struct Drag {
    start: Pos,
    x: f32,
    y: f32,
    moved: bool,
}

#[derive(Clone, Copy)]
struct BarDrag {
    grab: f32,
    travel: f32,
    max: u32,
}

/// Per-tab terminal state: what `TerminalView` kept in refs and state.
#[derive(Default)]
pub struct TermView {
    /// `(cols, rows)` last sent to the pty.
    size: Option<(u16, u16)>,
    /// `(session, visible, refreshNonce)` the size effect last ran for.
    key: u64,
    /// Cell metrics, font and default colour the cursor blink interval belongs to.
    paint_key: u64,
    frame_id: (usize, usize),
    sel: Option<Sel>,
    drag: Option<Drag>,
    bar_drag: Option<BarDrag>,
    bar_pending: Option<u32>,
    /// Auto-scroll while selecting: (direction, step, next tick).
    auto: Option<(i32, u32, f64)>,
    last_ptr: (f32, f32),
    menu: Option<(f32, f32)>,
    bar_h: f32,
    blink_t0: f64,
    blink_on: bool,
    focus_mine: bool,
    /// The pointer went down on the wrap itself (its `onClick` focuses the terminal).
    wrap_press: bool,
    composing: bool,
    /// `Input.time` of the frame whose events were handled last.
    input_at: Option<f64>,
}

/// `FocusOwner`: who owns the cursor, and whether the hidden input of the terminal has the focus
/// (only then do its keys reach the session).
#[derive(Clone, PartialEq)]
struct Focus {
    /// The module-global owner starts as "term".
    owner: bool,
    kb: bool,
    /// The window lost its focus: open context menus close.
    blur: bool,
}

impl Default for Focus {
    fn default() -> Self {
        Focus { owner: true, kb: false, blur: false }
    }
}

/// What the begin-pass hook needs: the terminal was drawn, where its wrap is, whether a modal or
/// a page overlay covers the app.
#[derive(Clone, Default)]
struct Shared {
    mounted: bool,
    wrap: Option<Rect>,
    overlay: bool,
}

fn focus(ctx: &Context) -> Focus {
    ctx.data(|d| d.get_temp(Id::new("ferrassh.term.focus"))).unwrap_or_default()
}

fn set_focus(ctx: &Context, f: &Focus) {
    ctx.data_mut(|d| d.insert_temp(Id::new("ferrassh.term.focus"), f.clone()));
}

fn shared(ctx: &Context) -> Arc<Mutex<Shared>> {
    ctx.data_mut(|d| Arc::clone(d.get_temp_mut_or_insert_with(Id::new("ferrassh.term.shared"), || Arc::new(Mutex::new(Shared::default())))))
}

fn term_focus_id() -> Id {
    Id::new("ferrassh.term.kb")
}

/// Gives egui keyboard focus to the terminal itself and locks Tab / arrows / Escape so egui's
/// built-in Tab focus navigation never steals focus away from the terminal after Tab completion.
///
/// Note: in egui 0.31, `request_focus` resets `FocusWidget.filter` and `set_focus_lock_filter`
/// only takes effect once `had_focus_last_frame(tid)` is true. So we only call `request_focus`
/// when not already focused, request one immediate repaint to arm the filter, and then keep the
/// filter locked without resetting it.
fn claim_egui_focus(ctx: &Context) {
    let tid = term_focus_id();
    let needs_arm = ctx.memory_mut(|m| {
        if !m.has_focus(tid) {
            m.request_focus(tid);
            true
        } else if !m.had_focus_last_frame(tid) {
            true
        } else {
            m.set_focus_lock_filter(
                tid,
                egui::EventFilter {
                    tab: true,
                    horizontal_arrows: true,
                    vertical_arrows: true,
                    escape: true,
                },
            );
            false
        }
    });
    if needs_arm {
        ctx.request_repaint();
    }
}

fn surrender_term_focus(ctx: &Context) {
    let tid = term_focus_id();
    ctx.memory_mut(|m| {
        if m.has_focus(tid) {
            m.surrender_focus(tid);
        }
    });
}

/// `FocusOwner.takeTerm()`: the terminal owns the cursor and its input is focused.
fn take_term(ctx: &Context, f: &mut Focus) {
    f.owner = true;
    f.kb = true;
    claim_egui_focus(ctx);
}

/// `FocusOwner.focusTerm()`: focuses the input, but only while the terminal owns the cursor.
fn focus_term(ctx: &Context, f: &mut Focus) {
    if f.owner {
        f.kb = true;
        claim_egui_focus(ctx);
    }
}

fn install_hook(ctx: &Context) {
    if ctx.data(|d| d.get_temp::<bool>(Id::new("ferrassh.term.hook"))) == Some(true) {
        return;
    }
    ctx.data_mut(|d| d.insert_temp(Id::new("ferrassh.term.hook"), true));
    // The capture-phase listeners of the web UI see every press, even while the terminal is
    // hidden; this hook sees the events of every frame.
    ctx.on_begin_pass("ferrassh.term", Arc::new(|ctx| {
        // Counts the passes (several can share one frame); the draw reads it to tell "hidden
        // since last time" from "drawn every pass".
        let n = ctx.data(|d| d.get_temp::<u64>(Id::new("ferrassh.term.pass"))).unwrap_or(0);
        ctx.data_mut(|d| d.insert_temp(Id::new("ferrassh.term.pass"), n + 1));
        let (mounted, wrap, overlay) = {
            let sh = shared(ctx);
            let g = sh.lock();
            (g.mounted, g.wrap, g.overlay)
        };
        if !mounted {
            return;
        }
        let mut f = focus(ctx);
        // Another text input (not our terminal focus lock) has egui's keyboard focus.
        let tid = term_focus_id();
        if ctx.memory(|m| m.focused().is_some_and(|id| id != tid)) {
            f.kb = false;
            f.owner = false;
        }
        let mut should_surrender = false;
        ctx.input(|i| {
            for ev in &i.events {
                match ev {
                    egui::Event::PointerButton { pressed: true, pos, .. } => {
                        if wrap.is_some_and(|w| w.contains(*pos)) {
                            f.owner = true;
                        } else {
                            f.kb = false;
                            should_surrender = true;
                            if overlay && pos.y >= 32.0 {
                                f.owner = false;
                            }
                        }
                    }
                    egui::Event::WindowFocused(false) => f.blur = true,
                    _ => {}
                }
            }
        });
        if should_surrender {
            surrender_term_focus(ctx);
        }
        set_focus(ctx, &f);
    }));
}

/// A finished clipboard read: (tab, text).
type Read = (String, Result<String, String>);

thread_local! {
    /// Clipboard reads still running (`pasteFromWindows` awaits an IPC there).
    static READS: RefCell<Vec<mpsc::Receiver<Read>>> = const { RefCell::new(Vec::new()) };
}

enum Act {
    Toast(&'static str),
    /// `pasteFromWindows` of tab: the clipboard is read off the UI thread.
    ReadClipboard(String),
    /// The user clicked inside the active terminal: return bottom-left info to the active tab.
    FocusTab,
}

/// Everything one frame of the view works with.
struct Run<'a> {
    be: &'a AppState,
    ctx: Context,
    now: f64,
    /// Device pixels per point (the canvas' `devicePixelRatio`).
    s: f32,
    cell: f32,
    cell_w: f32,
    cell_h: f32,
    default_fg: u32,
    /// The stack at CSS pixels: where its baseline lies.
    fonts: Fonts,
    /// The stack at raster size.
    dev_fonts: Fonts,
    wrap: Rect,
    canvas: Rect,
    track: Rect,
    f: Focus,
    acts: Vec<Act>,
    /// Driver mode: the cursor does not blink (the reference scenarios freeze its interval).
    frozen: bool,
}

fn hash(h: &mut u64, v: u64) {
    *h = (*h ^ v).wrapping_mul(0x0100_0000_01b3);
}

fn font_settings(app: &App) -> (String, f32, u32) {
    let Some(s) = app.m.settings.as_ref() else { return (DEFAULT_FONT.to_owned(), 14.0, DEFAULT_TERM_FG) };
    let css = if s.font_family.is_empty() { DEFAULT_FONT.to_owned() } else { s.font_family.clone() };
    // `resolveEyeCareFg`: only the eye-care colours are kept, anything else is the default.
    let n = s.term_fg.trim().to_ascii_lowercase();
    let fg = [("#d6deeb", 0xd6deeb_u32), ("#e6d5b8", 0xe6d5b8), ("#dcc48a", 0xdcc48a), ("#c9ae62", 0xc9ae62), ("#b4c882", 0xb4c882)].iter().find(|(c, _)| *c == n).map_or(DEFAULT_TERM_FG, |(_, v)| *v);
    (css, if s.font_size == 0.0 { 14.0 } else { s.font_size }, fg)
}

/// A `.modal` or a `.page-overlay` is open: presses in the app body give the cursor to "other".
fn overlay_open(app: &App) -> bool {
    let m = &app.m;
    m.folder_dlg.is_some() || m.project_dlg || m.pick_node || m.host_prompt.is_some() || m.danger.is_some() || m.show_update || app.confirm.is_some() || m.show_about || m.show_set || m.show_ai || m.show_new
}

/// The web UI had one `TerminalView` element: switching tabs reuses it, so its state moves to
/// the tab shown now.
fn carry_over(ctx: &Context, tabs: &mut [crate::model::Tab], tab_id: &str) {
    let prev: String = ctx.data(|d| d.get_temp(Id::new("ferrassh.term.tab"))).unwrap_or_default();
    if prev == tab_id {
        return;
    }
    ctx.data_mut(|d| d.insert_temp(Id::new("ferrassh.term.tab"), tab_id.to_owned()));
    let (Some(a), Some(b)) = (tabs.iter().position(|t| t.id == prev), tabs.iter().position(|t| t.id == tab_id)) else { return };
    let (lo, hi) = (a.min(b), a.max(b));
    let (left, right) = tabs.split_at_mut(hi);
    let (x, y) = if a < b { (&mut left[a], &mut right[0]) } else { (&mut left[b], &mut right[0]) };
    std::mem::swap(&mut x.term, &mut y.term);
}

/// Counts how often the terminal became visible again (the `visible` dependency of its effects):
/// the view was not drawn in the previous pass.
fn epoch_of(ctx: &Context) -> u64 {
    let n = ctx.data(|d| d.get_temp::<u64>(Id::new("ferrassh.term.pass"))).unwrap_or(0);
    let (last, mut epoch) = ctx.data(|d| d.get_temp::<(u64, u64)>(Id::new("ferrassh.term.epoch"))).unwrap_or_default();
    if last + 1 != n {
        epoch += 1;
    }
    ctx.data_mut(|d| d.insert_temp(Id::new("ferrassh.term.epoch"), (n, epoch)));
    epoch
}

/// `pasteText`: clean the text and send it (bracketed when the program asked for it).
fn paste_text(be: &AppState, tv: &mut TermView, frame: Option<&TermFrame>, id: &str, text: &str) {
    let cleaned = text.replace("\r\n", "\n").replace('\r', "\n");
    let cleaned = cleaned.trim_end_matches('\n');
    if cleaned.is_empty() {
        return;
    }
    let payload = if frame.is_some_and(|f| f.bracketed_paste) { format!("\x1b[200~{cleaned}\x1b[201~") } else { cleaned.replace('\n', "\r") };
    let _ = be.term_write_text(id, payload);
    set_sel(tv, None);
}

fn take_reads(ctx: &Context, app: &mut App) {
    READS.with(|cell| {
        let mut reads = cell.borrow_mut();
        reads.retain(|rx| {
            let (tab, text) = match rx.try_recv() {
                Ok(read) => read,
                Err(mpsc::TryRecvError::Disconnected) => return false,
                Err(mpsc::TryRecvError::Empty) => return true,
            };
            if let Ok(text) = text {
                if let Some(t) = app.m.tab_mut(&tab) {
                    paste_text(&app.be, &mut t.term, t.frame.as_ref(), &tab, &text);
                }
            }
            // Both paths end in `focusTerm()`.
            let mut f = focus(ctx);
            focus_term(ctx, &mut f);
            set_focus(ctx, &f);
            false
        });
    });
}

fn start_read(app: &App, ctx: &Context, tab: String) {
    let (tx, rx) = mpsc::channel();
    READS.with(|cell| cell.borrow_mut().push(rx));
    let (be, ctx) = (app.be.clone(), ctx.clone());
    app.rt.spawn(async move {
        let res = be.clipboard_read().await;
        let _ = tx.send((tab, res));
        ctx.request_repaint();
    });
}

/// Draws the terminal of tab `tab_id` in `r` (`.term-wrap`: the canvas is inset 8px on the left,
/// the scroll bar is 12px wide at the right edge).
pub fn draw(app: &mut App, ui: &mut Ui, pen: &Pen, r: Rect, tab_id: &str) {
    let ctx = ui.ctx().clone();
    install_hook(&ctx);
    take_reads(&ctx, app);
    let now = ctx.input(|i| i.time);
    let s = ctx.pixels_per_point();
    {
        let sh = shared(&ctx);
        let mut sh = sh.lock();
        sh.mounted = true;
        sh.wrap = Some(r);
        sh.overlay = overlay_open(app);
    }
    let epoch = epoch_of(&ctx);
    let (font_css, font_size, default_fg) = font_settings(app);
    let cell = font_size.max(11.0);
    let cell_w = (cell * 0.62).ceil();
    let cell_h = (cell * 1.35).ceil();
    let side_nonce = app.m.side_nonce;
    let frozen = app.driver.is_some();
    let has_overlay = overlay_open(app);
    carry_over(&ctx, &mut app.m.tabs, tab_id);
    pen.rect(r, theme::TERM_BG);

    let App { m, be, .. } = app;
    let Some(tab) = m.tab_mut(tab_id) else { return };
    let mut run = Run {
        be,
        ctx: ctx.clone(),
        now,
        s,
        cell,
        cell_w,
        cell_h,
        default_fg,
        fonts: Fonts::load(&font_css, cell),
        dev_fonts: Fonts::load(&font_css, cell * s),
        wrap: r,
        canvas: Rect::NOTHING,
        track: rect(r.right() - SCROLL_W, r.top(), SCROLL_W, r.height()),
        f: focus(&ctx),
        acts: Vec::new(),
        frozen,
    };
    {
        let tv = &mut tab.term;
        let frame = &mut tab.frame;
        // ---- the effects of the component ----
        let mut key = 0xcbf2_9ce4_8422_2325;
        hash(&mut key, epoch);
        hash(&mut key, side_nonce as u64);
        for b in tab_id.bytes() {
            hash(&mut key, b as u64);
        }
        let forced = tv.key != key;
        tv.key = key;
        let mut pk = 0x51ed_270b;
        for v in [cell, cell_w, cell_h] {
            hash(&mut pk, v.to_bits() as u64);
        }
        hash(&mut pk, default_fg as u64);
        for b in font_css.bytes() {
            hash(&mut pk, b as u64);
        }
        let paint_changed = tv.paint_key != pk;
        tv.paint_key = pk;
        if forced {
            focus_term(&ctx, &mut run.f);
        }
        let (cw, ch) = (r.width().round(), r.height().round());
        if cw >= 16.0 && ch >= 16.0 {
            tv.bar_h = ch;
            let cols = (((cw - PAD_X - SCROLL_W) / cell_w).floor().max(2.0)) as u16;
            let rows = (((ch - cell_h) / cell_h).floor().max(1.0)) as u16;
            if forced || tv.size != Some((cols, rows)) {
                tv.size = Some((cols, rows));
                if let Ok(next) = run.be.term_resize(tab_id, cols, rows) {
                    *frame = Some(next);
                }
            }
        }
        if forced {
            if let Ok(next) = run.be.term_frame(tab_id) {
                *frame = Some(next);
            }
        }
        // ---- cursor blink ----
        let fid = frame.as_ref().map_or((0, 0), |fr| (fr.lines.as_ptr() as usize, fr.lines.len()));
        if paint_changed || tv.focus_mine != run.f.owner {
            tv.blink_t0 = now;
            tv.blink_on = true;
        }
        tv.focus_mine = run.f.owner;
        if tv.frame_id != fid {
            tv.frame_id = fid;
            tv.blink_on = true;
        }
        // ---- size of the canvas ----
        let (cols, rows) = frame.as_ref().map_or((0, 0), |fr| (fr.cols, fr.rows));
        run.canvas = rect(r.left() + PAD_X, r.top(), cols as f32 * cell_w, rows as f32 * cell_h);
        // ---- input ----
        handle_input(&mut run, ui, tv, frame, tab_id);
        // A scroll asked for by the bar this frame (batched to the next animation frame there).
        if let Some(to) = tv.bar_pending.take() {
            if let Ok(next) = run.be.term_scroll_to(tab_id, to) {
                *frame = Some(next);
            }
        }
        // ---- draw ----
        let ticks = ((now - tv.blink_t0) / BLINK).floor().max(0.0);
        let cursor_on = run.frozen || (tv.blink_on != (ticks as i64 % 2 != 0));
        let offset = frame.as_ref().map_or(0, |fr| fr.scroll_offset) as i64;
        let cur_sel = tv.sel.map(|(a, b)| ((a.0 + offset, a.1), (b.0 + offset, b.1)));
        if let Some(fr) = frame.as_ref() {
            paint(&mut run, fr, pen, cur_sel, cursor_on);
        }
        // ---- scroll bar ----
        let bar = Bar::of(frame.as_ref(), tv.bar_h);
        draw_bar(&run, ui, pen, tv, &bar);
        // ---- auto-scroll: the 40 ms interval of a selection dragged to an edge ----
        if let Some((dir, step, next)) = tv.auto {
            if tv.drag.is_none() || bar.max == 0 {
                tv.auto = None;
            } else if now >= next {
                let off = frame.as_ref().map_or(0, |fr| fr.scroll_offset);
                let to = (off as i64 + dir as i64 * step as i64).clamp(0, bar.max as i64) as u32;
                if to != off {
                    if let Ok(next_frame) = run.be.term_scroll_to(tab_id, to) {
                        *frame = Some(next_frame);
                        if let (Some(fr), Some(d)) = (frame.as_ref(), tv.drag) {
                            extend_sel(tv, fr, run.canvas, Pos2::new(tv.last_ptr.0, tv.last_ptr.1), d.start, cell_w, cell_h);
                        }
                    }
                }
                tv.auto = Some((dir, step, now + 0.040));
            }
        }
        // ---- context menu ----
        if let Some((x, y)) = tv.menu {
            match menu(&mut run, x, y, copied(frame.as_ref(), tv.sel), pen.th) {
                Some(0) => {
                    copy_selection(&mut run, tv, frame.as_ref(), tab_id);
                    tv.menu = None;
                    focus_term(&ctx, &mut run.f);
                }
                Some(_) => {
                    run.acts.push(Act::ReadClipboard(tab_id.to_owned()));
                    tv.menu = None;
                    focus_term(&ctx, &mut run.f);
                }
                None => {}
            }
        }
        // ---- repaints the view needs ----
        let cursor = frame.as_ref().is_some_and(|fr| fr.cursor_visible) && tv.sel.is_none() && run.f.owner;
        if !run.frozen {
            if cursor {
                let left = (BLINK - (now - tv.blink_t0).rem_euclid(BLINK)).max(0.004);
                run.ctx.request_repaint_after(Duration::from_secs_f64(left));
            }
            if tv.auto.is_some() {
                run.ctx.request_repaint_after(Duration::from_secs_f64(0.016));
            }
        }
    }
    if run.f.kb && run.f.owner && !has_overlay {
        claim_egui_focus(&ctx);
    } else {
        surrender_term_focus(&ctx);
    }
    set_focus(&ctx, &run.f);
    upload(&ctx);
    for a in &run.acts {
        match a {
            Act::Toast(t) => crate::toast::show(app, t),
            Act::ReadClipboard(tab) => start_read(app, &ctx, tab.clone()),
            Act::FocusTab => {
                if app.m.inspected_id.take().is_some() {
                    ctx.request_repaint();
                }
            }
        }
    }
}

// ---------------------------------------------------------------- grid helpers

fn cell_w_of(flags: u16, cell_w: f32) -> f32 {
    if flags & FLAG_WIDE != 0 {
        cell_w * 2.0
    } else {
        cell_w
    }
}

fn ordered(sel: Sel) -> (Pos, Pos) {
    let ((ay, ai), (by, bi)) = sel;
    if (ay, ai) <= (by, bi) {
        ((ay, ai), (by, bi))
    } else {
        ((by, bi), (ay, ai))
    }
}

fn cell_selected(y: i64, i: u32, sel: Option<Sel>) -> bool {
    let Some((s, e)) = sel else { return false };
    if y < s.0 || y > e.0 {
        return false;
    }
    if s.0 == e.0 {
        return i >= s.1 && i <= e.1;
    }
    if y == s.0 {
        return i >= s.1;
    }
    if y == e.0 {
        return i <= e.1;
    }
    true
}

fn line_at<'a>(f: &'a TermFrame, y: i64) -> Option<&'a ferra_core::term::TermLine> {
    f.lines.iter().find(|l| l.y as i64 == y).or_else(|| f.lines.get(y as usize))
}

/// `hitPos`: the cell under canvas point `(px, py)`, and whether it is blank.
fn hit_pos(f: &TermFrame, px: f32, py: f32, cell_w: f32, cell_h: f32) -> (Pos, bool) {
    let y = ((py / cell_h).floor().max(0.0).min((f.rows.max(1) - 1) as f32)) as i64;
    let Some(line) = line_at(f, y).filter(|l| !l.cells.is_empty()) else { return ((y, 0), true) };
    let mut x = 0.0;
    for (i, c) in line.cells.iter().enumerate() {
        let w = cell_w_of(c.flags, cell_w);
        if px < x + w {
            return ((y, i as u32), is_blank_char(c.ch));
        }
        x += w;
    }
    ((y, line.cells.len() as u32 - 1), true)
}

fn selected_text(f: &TermFrame, sel: Option<Sel>) -> String {
    let Some((s, e)) = sel else { return String::new() };
    let mut rows: Vec<String> = Vec::new();
    for y in s.0..=e.0 {
        match line_at(f, y) {
            None => rows.push(String::new()),
            Some(line) => {
                let last = line.cells.len() as u32 - 1;
                let from = if y == s.0 { s.1 } else { 0 };
                let to = if y == e.0 { e.1 } else { last };
                let mut t = String::new();
                for i in from.max(0)..=to.min(last) {
                    t.push(line.cells[i as usize].ch);
                }
                rows.push(t.trim_end_matches(' ').to_owned());
            }
        }
    }
    rows.join("\n")
}

fn is_blank_char(ch: char) -> bool {
    ch == ' ' || ch == '\t' || ch == '\u{a0}'
}

fn is_token_char(ch: char) -> bool {
    !is_blank_char(ch) && !matches!(ch, '(' | ')' | '[' | ']' | '{' | '}' | '<' | '>' | '|' | ';' | '&' | '\'' | '"' | '`')
}

fn word_range(f: &TermFrame, pos: Pos) -> Option<Sel> {
    let line = line_at(f, pos.0)?;
    if line.cells.is_empty() {
        return None;
    }
    let ch = |i: usize| line.cells.get(i).map_or(' ', |c| c.ch);
    if !is_token_char(ch(pos.1 as usize)) {
        return None;
    }
    let (mut a, mut b) = (pos.1, pos.1);
    while a > 0 && is_token_char(ch(a as usize - 1)) {
        a -= 1;
    }
    while b + 1 < line.cells.len() as u32 && is_token_char(ch(b as usize + 1)) {
        b += 1;
    }
    Some(((pos.0, a), (pos.0, b)))
}

/// `screenText`: the whole grid, trailing spaces dropped.
fn screen_text(f: &TermFrame) -> String {
    let mut lines: Vec<&ferra_core::term::TermLine> = f.lines.iter().collect();
    lines.sort_by_key(|l| l.y);
    lines.iter().map(|l| l.cells.iter().map(|c| if c.ch == '\0' { ' ' } else { c.ch }).collect::<String>().trim_end_matches(' ').to_owned()).collect::<Vec<_>>().join("\n")
}

/// `setSel`: a new selection object also turns the cursor on.
fn set_sel(tv: &mut TermView, sel: Option<Sel>) {
    tv.sel = sel;
    tv.blink_on = true;
}

/// `absFromView`: view row to history row.
fn abs(p: Pos, offset: u32) -> Pos {
    (p.0 - offset as i64, p.1)
}

/// `extendSelToPointer`.
fn extend_sel(tv: &mut TermView, fr: &TermFrame, canvas: Rect, pos: Pos2, start: Pos, cell_w: f32, cell_h: f32) {
    let hit = hit_pos(fr, pos.x - canvas.left(), pos.y - canvas.top(), cell_w, cell_h);
    let b = abs(hit.0, fr.scroll_offset);
    if tv.sel.map_or(true, |(_, e)| e != b) {
        set_sel(tv, Some((start, b)));
    }
}

/// `updateAutoScroll`: drag the selection to the top or bottom edge and the grid scrolls.
fn update_auto(tv: &mut TermView, frame: Option<&TermFrame>, pos: Pos2, wrap: Rect, cell_h: f32, now: f64) {
    tv.last_ptr = (pos.x, pos.y);
    if tv.drag.is_none() || !frame.is_some_and(|f| f.scroll_max > 0) {
        tv.auto = None;
        return;
    };
    let edge = cell_h.max(8.0);
    let (top, bottom) = (wrap.top(), wrap.bottom());
    let (mut dir, mut step) = (0, 1u32);
    if pos.y <= top + edge {
        dir = 1;
        if pos.y < top {
            step = (1 + ((top - pos.y) / 28.0).floor() as u32).min(4);
        }
    } else if pos.y >= bottom - edge {
        dir = -1;
        if pos.y > bottom {
            step = (1 + ((pos.y - bottom) / 28.0).floor() as u32).min(4);
        }
    }
    if dir == 0 {
        tv.auto = None;
    } else if let Some((_, _, next)) = tv.auto {
        // The interval keeps running; only direction and step change.
        tv.auto = Some((dir, step, next));
    } else {
        tv.auto = Some((dir, step, now));
    }
}

/// `copied`: whether the context menu's "复制" is enabled.
fn copied(frame: Option<&TermFrame>, sel: Option<Sel>) -> bool {
    let (Some(cur), Some(fr)) = (sel, frame) else { return false };
    if cur.0 != cur.1 {
        return true;
    }
    let (a, b) = ordered(cur);
    let o = fr.scroll_offset as i64;
    !selected_text(fr, Some(((a.0 + o, a.1), (b.0 + o, b.1)))).is_empty()
}

/// One canvas colour over another with D3D's 8-bit blend: `round(dst (255-a) / 255) + round(src a)`.
fn over(dst: Color32, src: [u8; 3], a: f32) -> Color32 {
    let a8 = (a * 255.0 + 0.5).floor() as i32;
    let ch = |d: u8, s: u8| (((d as f32 * (255 - a8) as f32 / 255.0 + 0.5).floor() + (s as f32 * a + 0.5).floor()).min(255.0)) as u8;
    Color32::from_rgb(ch(dst.r(), src[0]), ch(dst.g(), src[1]), ch(dst.b(), src[2]))
}

// ---------------------------------------------------------------- scroll bar

struct Bar {
    max: u32,
    thumb_h: f32,
    top: f32,
    travel: f32,
}

impl Bar {
    /// `termScrollBar`.
    fn of(frame: Option<&TermFrame>, track_h: f32) -> Bar {
        let rows = frame.map_or(1, |f| f.rows).max(1) as f32;
        let max = frame.map_or(0, |f| f.scroll_max);
        let offset = frame.map_or(0, |f| f.scroll_offset).min(max);
        let thumb_h = (rows / (max as f32 + rows).max(1.0) * track_h).round().max(28.0);
        let travel = (track_h - thumb_h).max(1.0);
        let top = if max == 0 { travel } else { ((max - offset) as f32 / max as f32 * travel).round() };
        Bar { max, thumb_h, top, travel }
    }
}

fn offset_from_thumb(y: f32, travel: f32, max: u32) -> u32 {
    let ratio = (y / travel.max(1.0)).clamp(0.0, 1.0);
    ((1.0 - ratio) * max as f32).round() as u32
}

/// `.term-scroll` (shown once there is scrollback) and its thumb.
fn draw_bar(run: &Run, ui: &Ui, pen: &Pen, tv: &TermView, bar: &Bar) {
    if bar.max == 0 {
        return;
    }
    let fg = pen.th.fg;
    pen.rect(run.track, over(theme::rgb(TERM_BG), [fg.r(), fg.g(), fg.b()], 0.06));
    // `:hover` and `:active` on the track raise the thumb from 48% to 82%.
    let a = if tv.bar_drag.is_some() || ui.rect_contains_pointer(run.track) { 0.82 } else { 0.48 };
    pen.rbox(rect(run.track.left() + 3.0, run.track.top() + bar.top, 6.0, bar.thumb_h), 4.0, theme::alpha(theme::TEAL, a), None);
}

// ---------------------------------------------------------------- input

/// `toWindowsClipboard`: the toast and the cleared selection follow the write.
fn to_clipboard(run: &mut Run, tv: &mut TermView, text: &str, notify: bool) {
    if text.is_empty() {
        return;
    }
    if run.be.clipboard_write(text).is_ok() && notify {
        set_sel(tv, None);
        run.acts.push(Act::Toast("复制成功"));
    }
}

fn copy_selection(run: &mut Run, tv: &mut TermView, frame: Option<&TermFrame>, id: &str) {
    let (Some(cur), Some(fr)) = (tv.sel, frame) else { return };
    let (s, e) = ordered(cur);
    let o = fr.scroll_offset as i64;
    // What the history holds between the two points, else what the grid shows.
    let text = run.be.term_range_text(id, s.0 as i32, s.1, e.0 as i32, e.1).unwrap_or_default();
    let text = if text.is_empty() { selected_text(fr, Some(((s.0 + o, s.1), (e.0 + o, e.1)))) } else { text };
    to_clipboard(run, tv, &text, true);
}

/// `onTermKeyDown` + `encodeKey`. Returns whether the key was the terminal's.
fn on_key(run: &mut Run, tv: &mut TermView, frame: Option<&TermFrame>, id: &str, key: egui::Key, mods: egui::Modifiers) -> bool {
    if tv.composing {
        return false;
    }
    let (ctrl, alt, shift) = (mods.ctrl, mods.alt, mods.shift);
    let cm = ctrl || mods.command;
    let name = format!("{key:?}");
    let letter = (name.len() == 1 && name.as_bytes()[0].is_ascii_uppercase()).then(|| name.as_bytes()[0] + 32);
    if cm && !alt && key == egui::Key::C {
        if tv.sel.is_some_and(|(a, b)| a != b) {
            copy_selection(run, tv, frame, id);
            return true;
        }
        if shift {
            // Ctrl+Shift+C without a selection copies the whole grid.
            if let Some(fr) = frame {
                let text = screen_text(fr);
                to_clipboard(run, tv, &text, true);
            }
            return true;
        }
    }
    if (cm && !alt && key == egui::Key::V) || (shift && key == egui::Key::Insert) {
        run.acts.push(Act::ReadClipboard(id.to_owned()));
        return true;
    }
    if ctrl && !alt {
        if let Some(l) = letter {
            return run.be.term_write(id, vec![l - 96]).is_ok();
        }
    }
    let app_cursor = frame.is_some_and(|f| f.app_cursor);
    let f = name.strip_prefix('F').and_then(|n| n.parse::<u32>().ok()).filter(|n| (1..=12).contains(n));
    let seq: &str = match key {
        egui::Key::Enter => "\r",
        egui::Key::Backspace => "\x7f",
        egui::Key::Tab => {
            if shift {
                "\x1b[Z"
            } else {
                "\t"
            }
        }
        egui::Key::Escape => "\x1b",
        egui::Key::ArrowUp => {
            if app_cursor {
                "\x1bOA"
            } else {
                "\x1b[A"
            }
        }
        egui::Key::ArrowDown => {
            if app_cursor {
                "\x1bOB"
            } else {
                "\x1b[B"
            }
        }
        egui::Key::ArrowRight => {
            if app_cursor {
                "\x1bOC"
            } else {
                "\x1b[C"
            }
        }
        egui::Key::ArrowLeft => {
            if app_cursor {
                "\x1bOD"
            } else {
                "\x1b[D"
            }
        }
        egui::Key::Home => "\x1b[H",
        egui::Key::End => "\x1b[F",
        egui::Key::PageUp => "\x1b[5~",
        egui::Key::PageDown => "\x1b[6~",
        egui::Key::Delete => "\x1b[3~",
        egui::Key::Insert => "\x1b[2~",
        _ => match f {
            Some(1) => "\x1bOP",
            Some(2) => "\x1bOQ",
            Some(3) => "\x1bOR",
            Some(4) => "\x1bOS",
            Some(5) => "\x1b[15~",
            Some(6) => "\x1b[17~",
            Some(7) => "\x1b[18~",
            Some(8) => "\x1b[19~",
            Some(9) => "\x1b[20~",
            Some(10) => "\x1b[21~",
            Some(11) => "\x1b[23~",
            Some(12) => "\x1b[24~",
            _ => return false,
        },
    };
    // Plain characters arrive as `Event::Text`; everything else is sent as text too.
    run.be.term_write_text(id, seq.to_owned()).is_ok()
}

/// The pointer, wheel and keyboard handlers of the wrap and its canvas.
fn handle_input(run: &mut Run, ui: &Ui, tv: &mut TermView, frame: &mut Option<TermFrame>, id: &str) {
    let ctx = run.ctx.clone();
    let (canvas, wrap, track, cell_w, cell_h) = (run.canvas, run.wrap, run.track, run.cell_w, run.cell_h);
    let events: Vec<egui::Event> = ui.input(|i| i.events.iter().cloned().collect());
    let presses: Vec<(egui::PointerButton, Pos2)> = events
        .iter()
        .filter_map(|ev| match ev {
            egui::Event::PointerButton { pressed: true, button, pos, .. } => Some((*button, *pos)),
            _ => None,
        })
        .collect();
    // The menu closes on any `mousedown` outside it and when the window loses its focus
    // (`ContextMenu.tsx` stops `mousedown` propagation inside the menu).
    let mrect = tv.menu.map(|(mx, my)| menu_rect(&ctx, mx, my));
    if tv.menu.is_some() && (run.f.blur || (!presses.is_empty() && !presses.iter().any(|(_, p)| mrect.is_some_and(|mr| mr.contains(*p))))) {
        tv.menu = None;
    }
    let mrect = tv.menu.map(|(mx, my)| menu_rect(&ctx, mx, my));
    run.f.blur = false;
    if tv.input_at == Some(run.now) {
        return;
    }
    tv.input_at = Some(run.now);
    let (latest, primary_down, mods) = ui.input(|i| (i.pointer.latest_pos(), i.pointer.primary_down(), i.modifiers));

    // ---- presses: the capture handler, `onCanvasPointerDown`, `onBarPointerDown`, the wrap ----
    for (button, pos) in &presses {
        if mrect.is_some_and(|mr| mr.contains(*pos)) {
            continue;
        }
        if canvas.contains(*pos) {
            run.f.owner = true;
            run.acts.push(Act::FocusTab);
            if *button == egui::PointerButton::Primary {
                take_term(&ctx, &mut run.f);
                tv.auto = None;
                if let Some(fr) = frame.as_ref() {
                    let hit = hit_pos(fr, pos.x - canvas.left(), pos.y - canvas.top(), cell_w, cell_h);
                    let start = abs(hit.0, fr.scroll_offset);
                    tv.drag = Some(Drag { start, x: pos.x, y: pos.y, moved: false });
                    set_sel(tv, Some((start, start)));
                }
                tv.last_ptr = (pos.x, pos.y);
            } else {
                // A click of another button blurs the terminal's input.
                run.f.kb = false;
            }
        } else if track.contains(*pos) {
            if *button == egui::PointerButton::Primary {
                let bar = Bar::of(frame.as_ref(), tv.bar_h);
                if bar.max > 0 {
                    let y = pos.y - track.top();
                    if y >= bar.top && y <= bar.top + bar.thumb_h {
                        tv.bar_drag = Some(BarDrag { grab: y - bar.top, travel: bar.travel, max: bar.max });
                    } else {
                        tv.bar_pending = Some(offset_from_thumb(y - bar.thumb_h / 2.0, bar.travel, bar.max));
                        tv.bar_drag = Some(BarDrag { grab: bar.thumb_h / 2.0, travel: bar.travel, max: bar.max });
                    }
                }
            } else {
                run.f.kb = false;
            }
        } else if wrap.contains(*pos) {
            // The wrap itself is focusable, and its `onClick` focuses the terminal.
            run.f.owner = true;
            run.f.kb = true;
            tv.wrap_press = true;
            run.acts.push(Act::FocusTab);
        }
    }

    // ---- drags ----
    if let (Some(d), true) = (tv.bar_drag, primary_down) {
        if let Some(pos) = latest {
            tv.bar_pending = Some(offset_from_thumb(pos.y - track.top() - d.grab, d.travel, d.max));
        }
    }
    if tv.drag.is_some() && primary_down {
        if let (Some(d), Some(pos)) = (tv.drag.as_mut(), latest) {
            if (pos.x - d.x).abs() + (pos.y - d.y).abs() > 3.0 {
                d.moved = true;
            }
        }
        if let (Some(fr), Some(pos), Some(d)) = (frame.as_ref(), latest, tv.drag) {
            extend_sel(tv, fr, canvas, pos, d.start, cell_w, cell_h);
            update_auto(tv, Some(fr), pos, wrap, cell_h, run.now);
        }
    }

    // ---- releases (`onCanvasPointerUp`) ----
    let released = !primary_down && (tv.drag.is_some() || tv.bar_drag.is_some() || tv.wrap_press || events.iter().any(|ev| matches!(ev, egui::Event::PointerButton { pressed: false, button: egui::PointerButton::Primary, .. })));
    if released {
        tv.bar_drag = None;
        if let Some(d) = tv.drag.take() {
            if !d.moved {
                set_sel(tv, None);
            }
            focus_term(&ctx, &mut run.f);
        }
        if std::mem::take(&mut tv.wrap_press) {
            focus_term(&ctx, &mut run.f);
        }
        tv.auto = None;
    }

    let resp = ui.interact(canvas, term_focus_id(), Sense::click_and_drag());
    if resp.hovered() {
        ctx.set_cursor_icon(CursorIcon::Text);
    }
    if resp.secondary_clicked() {
        if let Some(pos) = resp.interact_pointer_pos() {
            tv.menu = Some((pos.x, pos.y));
        }
    }
    if resp.double_clicked() {
        if let (Some(fr), Some(pos)) = (frame.as_ref(), resp.interact_pointer_pos()) {
            let hit = hit_pos(fr, pos.x - canvas.left(), pos.y - canvas.top(), cell_w, cell_h);
            let next = if hit.1 { None } else { word_range(fr, hit.0).map(|(a, b)| (abs(a, fr.scroll_offset), abs(b, fr.scroll_offset))) };
            set_sel(tv, next);
        }
    }

    // ---- wheel ----
    for ev in &events {
        let egui::Event::MouseWheel { unit, delta, .. } = ev else { continue };
        if !latest.is_some_and(|p| wrap.contains(p)) {
            continue;
        }
        let dy = match unit {
            egui::MouseWheelUnit::Line => delta.y * 100.0,
            egui::MouseWheelUnit::Point => delta.y,
            egui::MouseWheelUnit::Page => delta.y * wrap.height(),
        };
        let lines = ((dy.abs() / 40.0).round() as i32).max(1);
        let by = if dy > 0.0 { lines } else { -lines };
        if let Ok(next) = run.be.term_scroll(id, by) {
            *frame = Some(next);
            if let (Some(fr), Some(d), Some(pos)) = (frame.as_ref(), tv.drag, latest) {
                extend_sel(tv, fr, canvas, pos, d.start, cell_w, cell_h);
            }
        }
    }

    // ---- keyboard (the input only has it while the terminal owns the focus) ----
    if run.f.kb && run.f.owner {
        let mut consume = false;
        for ev in &events {
            match ev {
                egui::Event::Ime(ime) => {
                    consume = true;
                    match ime {
                        egui::ImeEvent::Preedit(s) => tv.composing = !s.is_empty(),
                        egui::ImeEvent::Commit(s) => {
                            // compositionend: the composed text goes out as a whole.
                            tv.composing = false;
                            if !s.is_empty() {
                                let _ = run.be.term_write_text(id, s.clone());
                            }
                        }
                        egui::ImeEvent::Disabled | egui::ImeEvent::Enabled => tv.composing = false,
                    }
                }
                egui::Event::Copy => {
                    // egui-winit turns Ctrl+C / Ctrl+Shift+C into Event::Copy instead of Event::Key.
                    consume = true;
                    if !tv.composing {
                        if tv.sel.is_some_and(|(a, b)| a != b) {
                            copy_selection(run, tv, frame.as_ref(), id);
                        } else if mods.shift {
                            if let Some(fr) = frame.as_ref() {
                                let text = screen_text(fr);
                                to_clipboard(run, tv, &text, true);
                            }
                        } else {
                            let _ = run.be.term_write(id, vec![3]);
                        }
                    }
                }
                egui::Event::Cut => {
                    // egui-winit turns Ctrl+X into Event::Cut; in a terminal it is ^X (0x18).
                    consume = true;
                    if !tv.composing {
                        let _ = run.be.term_write(id, vec![24]);
                    }
                }
                egui::Event::Paste(text) => {
                    consume = true;
                    if !tv.composing {
                        paste_text(run.be, tv, frame.as_ref(), id, text);
                        focus_term(&ctx, &mut run.f);
                    }
                }
                egui::Event::Key { key, pressed: true, modifiers, .. } => {
                    if on_key(run, tv, frame.as_ref(), id, *key, *modifiers) {
                        consume = true;
                    }
                }
                egui::Event::Text(t) => {
                    let plain = !(mods.ctrl || mods.alt || mods.command);
                    if plain && !tv.composing && !t.is_empty() && !t.chars().all(char::is_control) {
                        let _ = run.be.term_write_text(id, t.clone());
                        consume = true;
                    }
                }
                _ => {}
            }
        }
        if consume {
            // The events targeted the terminal's own input: nothing else acts on them.
            ui.input_mut(|i| {
                i.events.retain(|ev| !matches!(ev, egui::Event::Key { .. } | egui::Event::Text(_) | egui::Event::Ime(_) | egui::Event::Copy | egui::Event::Cut | egui::Event::Paste(_)))
            });
        }
    }
}

// ---------------------------------------------------------------- painting

/// Side of a glyph atlas in texels.
const ATLAS: usize = 1024;

#[derive(Clone, Copy)]
struct Slot {
    atlas: usize,
    /// Position and size in the atlas (device pixels).
    x: u16,
    y: u16,
    w: u16,
    h: u16,
    /// Offset of the box from the pen position on the baseline.
    left: i32,
    top: i32,
}

struct Atlas {
    tex: TextureHandle,
    /// Coverage after the gamma table.
    img: Vec<u8>,
    cursor: (usize, usize),
    row_h: usize,
    dirty: Option<(usize, usize, usize, usize)>,
}

#[derive(Default)]
struct Engine {
    /// (font stack, character, style, luminance class, sub-pixel x) → box in an atlas.
    glyphs: HashMap<(u64, char, u8, u8, u8), Option<Slot>>,
    atlases: Vec<Atlas>,
}

#[derive(Clone, Copy)]
struct Quad {
    tid: egui::TextureId,
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    u0: f32,
    v0: f32,
    u1: f32,
    v1: f32,
    color: Color32,
}

fn engine(ctx: &Context) -> Arc<Mutex<Engine>> {
    ctx.data_mut(|d| Arc::clone(d.get_temp_mut_or_insert_with(Id::new("ferrassh.term.glyphs"), || Arc::new(Mutex::new(Engine::default())))))
}

impl Engine {
    fn atlas(&mut self, ctx: &Context, i: usize) -> &mut Atlas {
        while self.atlases.len() <= i {
            // A colour texture, not a font texture: egui would raise font coverage to a power.
            let tex = ctx.load_texture("ferrassh-term-glyphs", ImageData::Color(Arc::new(ColorImage::new([ATLAS, ATLAS], Color32::TRANSPARENT))), TextureOptions::LINEAR);
            self.atlases.push(Atlas { tex, img: vec![0; ATLAS * ATLAS], cursor: (1, 1), row_h: 0, dirty: None });
        }
        &mut self.atlases[i]
    }
}

impl Atlas {
    /// Shelf allocation: one transparent texel between neighbours.
    fn alloc(&mut self, w: usize, h: usize) -> Option<(usize, usize)> {
        let (mut x, mut y) = self.cursor;
        if x + w + 1 > ATLAS {
            x = 1;
            y += self.row_h + 1;
        }
        if y + h + 1 > ATLAS {
            return None;
        }
        self.cursor = (x + w + 1, y);
        self.row_h = self.row_h.max(h);
        self.dirty = Some(match self.dirty {
            Some((a, b, c, d)) => (a.min(x), b.min(y), c.max(x + w), d.max(y + h)),
            None => (x, y, x + w, y + h),
        });
        Some((x, y))
    }
}

/// Rasterizes a glyph through the one rasterizer function and puts it in an atlas, tinted for
/// nothing yet: the text colour is the quad's vertex colour, the gamma table of its luminance
/// class is baked into the coverage.
fn slot(ctx: &Context, eng: &mut Engine, fonts: &Fonts, ch: char, st: Style, bucket: u8, subx: u8) -> Option<Slot> {
    let key = (fonts.id(), ch, st.bits(), bucket, subx);
    if let Some(s) = eng.glyphs.get(&key) {
        return *s;
    }
    let mut out = None;
    if let Some(g) = fonts.raster(ch, st, subx) {
        let (w, h) = (g.w as usize, g.h as usize);
        for ai in 0..16 {
            let Some((x, y)) = eng.atlas(ctx, ai).alloc(w, h) else { continue };
            let table = dw::mask_table(bucket as usize);
            let a = &mut eng.atlases[ai];
            for j in 0..h {
                for i in 0..w {
                    a.img[(y + j) * ATLAS + x + i] = table[g.cov[j * w + i] as usize];
                }
            }
            out = Some(Slot { atlas: ai, x: x as u16, y: y as u16, w: w as u16, h: h as u16, left: g.left, top: g.top });
            break;
        }
    }
    eng.glyphs.insert(key, out);
    out
}

/// Uploads the glyphs rasterized since the last frame.
fn upload(ctx: &Context) {
    let eng = engine(ctx);
    let mut eng = eng.lock();
    for a in &mut eng.atlases {
        if let Some((x0, y0, x1, y1)) = a.dirty.take() {
            let (w, h) = (x1 - x0, y1 - y0);
            let mut pixels = Vec::with_capacity(w * h);
            for y in y0..y1 {
                for x in x0..x1 {
                    // White, premultiplied by the coverage: the vertex colour is the text.
                    let v = a.img[y * ATLAS + x];
                    pixels.push(Color32::from_rgba_premultiplied(v, v, v, v));
                }
            }
            a.tex.set_partial([x0, y0], ImageData::Color(Arc::new(ColorImage { size: [w, h], pixels })), TextureOptions::LINEAR);
        }
    }
}

fn is_default_fg(c: u32) -> bool {
    c == 0 || c == DEFAULT_TERM_FG
}

/// Foreground and background of a cell (`isDefaultTermFg` maps 0 and #d6deeb to the eye-care colour).
fn colors(c: &ferra_core::term::TermCell, default_fg: u32) -> (u32, u32) {
    let inverse = c.flags & FLAG_INVERSE != 0;
    let mut fg = if inverse { c.bg } else { c.fg };
    let mut bg = if inverse { c.fg } else { c.bg };
    if is_default_fg(fg) {
        fg = default_fg;
    }
    if bg != 0 && is_default_fg(bg) {
        bg = default_fg;
    }
    (fg, bg)
}

/// The canvas: every cell's background (with the selection), then every glyph, then the cursor.
fn paint(run: &mut Run, fr: &TermFrame, pen: &Pen, cur_sel: Option<Sel>, cursor_on: bool) {
    let s = run.s;
    let canvas = run.canvas;
    let (cell_w, cell_h) = (run.cell_w, run.cell_h);
    let cp = pen.clip(canvas);
    cp.rect(canvas, theme::rgb(TERM_BG));

    // ---- backgrounds, merged into runs of one colour ----
    let sel_rgb = [61u8, 205, 195];
    let mut runs: Vec<(f32, f32, f32, Color32)> = Vec::new();
    for line in &fr.lines {
        let y = line.y as f32 * cell_h;
        let mut x = 0.0;
        let mut open: Option<(f32, Color32)> = None;
        for (i, c) in line.cells.iter().enumerate() {
            let mut col = theme::rgb(colors(c, run.default_fg).1);
            if cell_selected(line.y as i64, i as u32, cur_sel) {
                col = over(col, sel_rgb, 0.32);
            }
            match open {
                Some((_, c0)) if c0 == col => {}
                Some((x0, c0)) => {
                    runs.push((x0, y, x, c0));
                    open = Some((x, col));
                }
                None => open = Some((x, col)),
            }
            x += cell_w_of(c.flags, cell_w);
        }
        if let Some((x0, c0)) = open {
            runs.push((x0, y, x, c0));
        }
    }
    for &(x0, y, x1, c) in &runs {
        cp.rect(rect(canvas.left() + x0, canvas.top() + y, x1 - x0, cell_h), c);
    }

    // ---- glyphs ----
    let eng = engine(&run.ctx);
    let mut eng = eng.lock();
    let (ox, oy) = (canvas.left() * s, canvas.top() * s);
    let ascent = run.fonts.ascent() * s;
    let mut quads: Vec<Quad> = Vec::new();
    for line in &fr.lines {
        let row_top = oy + line.y as f32 * cell_h * s;
        // `textBaseline = "top"` two pixels down the row; Skia rounds the baseline to the pixel grid.
        let base = (row_top + 2.0 * s + ascent + 0.5).floor();
        let clip_bottom = (row_top + cell_h * s).floor() as i32;
        let mut x = 0.0f32;
        for c in &line.cells {
            let w = cell_w_of(c.flags, cell_w);
            if c.ch != ' ' && c.ch != '\0' {
                let (fg, _) = colors(c, run.default_fg);
                let bold = c.flags & FLAG_BOLD != 0;
                let st = Style { bold, italic: !bold && c.flags & FLAG_ITALIC != 0 };
                let xd = ox + x * s;
                // On the pixel grid the pen is rounded; otherwise it sits on quarter pixels.
                let (xi, subx) = if s == 1.0 { ((xd + 0.5).floor(), 0u8) } else { let p = (xd + 0.125).floor(); (p, ((xd + 0.125 - p) * 4.0).floor().min(3.0) as u8 * 16) };
                let bucket = dw::luminance_bucket([(fg >> 16) as u8, (fg >> 8) as u8, fg as u8]) as u8;
                if let Some(sl) = slot(&run.ctx, &mut eng, &run.dev_fonts, c.ch, st, bucket, subx) {
                    // A glyph may hang into the cells above and to the left; the next cells'
                    // backgrounds would cover it to the right and below, so it is cut there.
                    let (gx0, gy0) = (xi as i32 + sl.left, base as i32 + sl.top);
                    let (gx1, gy1) = (gx0 + sl.w as i32, gy0 + sl.h as i32);
                    let (cx1, cy1) = ((ox + (x + w) * s).floor() as i32, clip_bottom);
                    let (x0, y0, x1, y1) = (gx0.max(ox.ceil() as i32), gy0.max(oy.ceil() as i32), gx1.min(cx1), gy1.min(cy1));
                    if x1 > x0 && y1 > y0 {
                        let t = ATLAS as f32;
                        quads.push(Quad {
                            tid: eng.atlases[sl.atlas].tex.id(),
                            x0: x0 as f32 / s,
                            y0: y0 as f32 / s,
                            x1: x1 as f32 / s,
                            y1: y1 as f32 / s,
                            u0: (sl.x as i32 + x0 - gx0) as f32 / t,
                            v0: (sl.y as i32 + y0 - gy0) as f32 / t,
                            u1: (sl.x as i32 + x1 - gx0) as f32 / t,
                            v1: (sl.y as i32 + y1 - gy0) as f32 / t,
                            color: theme::rgb(fg),
                        });
                    }
                }
            }
            x += w;
        }
    }
    drop(eng);
    let mut meshes: Vec<(egui::TextureId, Mesh)> = Vec::new();
    for q in &quads {
        let mesh = match meshes.iter_mut().find(|(t, _)| *t == q.tid) {
            Some((_, m)) => m,
            None => {
                meshes.push((q.tid, Mesh::with_texture(q.tid)));
                &mut meshes.last_mut().unwrap().1
            }
        };
        let idx = mesh.vertices.len() as u32;
        mesh.add_triangle(idx, idx + 1, idx + 2);
        mesh.add_triangle(idx + 2, idx + 1, idx + 3);
        mesh.vertices.push(Vertex { pos: pos2(q.x0, q.y0), uv: pos2(q.u0, q.v0), color: q.color });
        mesh.vertices.push(Vertex { pos: pos2(q.x1, q.y0), uv: pos2(q.u1, q.v0), color: q.color });
        mesh.vertices.push(Vertex { pos: pos2(q.x0, q.y1), uv: pos2(q.u0, q.v1), color: q.color });
        mesh.vertices.push(Vertex { pos: pos2(q.x1, q.y1), uv: pos2(q.u1, q.v1), color: q.color });
    }
    for (_, mesh) in meshes {
        cp.add(egui::Shape::mesh(mesh));
    }

    // ---- cursor ----
    if fr.cursor_visible && cursor_on && cur_sel.is_none() && run.f.owner {
        let (cx, cy) = (fr.cursor_x as usize, fr.cursor_y as usize);
        let mut r = rect(canvas.left() + cx as f32 * cell_w, canvas.top() + cy as f32 * cell_h + 1.0, (cell_w * 0.12).round().max(2.0), cell_h - 2.0);
        r = r.intersect(canvas);
        if r.is_positive() {
            // Over a cell without a glyph the blended colour is exact; over ink the GPU blends.
            let cell = line_at(fr, cy as i64).and_then(|l| l.cells.get(cx));
            let plain = cell.map_or(true, |c| c.ch == ' ' || c.ch == '\0');
            let col = if plain {
                over(theme::rgb(cell.map_or(0, |c| colors(c, run.default_fg).1)), sel_rgb, 0.95)
            } else {
                Color32::from_rgba_premultiplied(58, 195, 185, 242)
            };
            cp.rect(r, col);
        }
    }
}

const MENU_ITEMS: [&str; 2] = ["复制", "粘贴"];

fn menu_rect(ctx: &Context, x: f32, y: f32) -> Rect {
    let f16 = theme::sans(16.0);
    let widest = MENU_ITEMS.iter().fold(0.0f32, |w, l| w.max(crate::text::text_width(l, f16)));
    let (w, h) = ((widest + 38.0).max(168.0), 14.0 + 33.0 * MENU_ITEMS.len() as f32);
    // `clampMenu`
    let (vw, vh, pad) = (ctx.input(|i| i.screen_rect().width()), ctx.input(|i| i.screen_rect().height()), 8.0);
    let left = if x + w > vw - pad { (vw - w - pad).max(pad) } else { x.max(pad) };
    let top = if y + h > vh - pad { (vh - h - pad).max(pad) } else { y.max(pad) };
    rect(left, top, w, h)
}

/// The context menu of the canvas: "复制" (enabled once there is a selection) and "粘贴".
fn menu(run: &mut Run, x: f32, y: f32, copied: bool, th: theme::Theme) -> Option<u8> {
    let ctx = run.ctx.clone();
    let f16 = theme::sans(16.0);
    let r = menu_rect(&ctx, x, y);
    let mut pick = None;
    egui::Area::new(Id::new("term.menu")).order(egui::Order::Foreground).fixed_pos(r.min).constrain(false).show(&ctx, |aui| {
        aui.allocate_exact_size(egui::vec2(r.width(), r.height()), Sense::hover());
        let pen = Pen::new(&ctx, aui.layer_id(), aui.clip_rect(), th);
        pen.shadow(r, 8.0, 8.0, 24.0, 0.0, theme::black_a(0.4));
        pen.rbox(r, 8.0, th.bg2, Some(th.line));
        for (i, label) in MENU_ITEMS.iter().enumerate() {
            let b = rect(r.left() + 7.0, r.top() + 7.0 + 33.0 * i as f32, r.width() - 14.0, 33.0);
            let on = i != 0 || copied;
            let resp = aui.interact(b, Id::new("term.menu.item").with(i), Sense::click());
            if on && resp.hovered() {
                pen.rbox(b, 4.0, th.bg3, None);
            }
            pen.text(label, f16, if on { th.fg } else { theme::alpha(th.fg, 0.4) }, pos2(b.left() + 12.0, b.top() + 6.0));
            if on && resp.clicked() {
                pick = Some(i as u8);
            }
        }
    });
    pick
}

#[cfg(test)]
mod focus_tests {
    use super::*;

    #[test]
    fn tab_completion_keeps_terminal_focus() {
        let ctx = Context::default();
        let run_pass = |events: Vec<egui::Event>| {
            let mut raw = egui::RawInput::default();
            raw.events = events;
            let _ = ctx.run(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let _ = ui.interact(rect(0.0, 0.0, 400.0, 300.0), term_focus_id(), Sense::click_and_drag());
                    let _ = ui.interact(rect(420.0, 0.0, 100.0, 30.0), Id::new("other.widget"), Sense::click());
                    claim_egui_focus(ctx);
                });
            });
        };
        // Pass 1 requests focus; Pass 2 arms the EventFilter lock.
        run_pass(vec![]);
        run_pass(vec![]);
        // Pass 3 presses Tab (as in shell Tab completion).
        run_pass(vec![egui::Event::Key {
            key: egui::Key::Tab,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }]);
        assert_eq!(ctx.memory(|m| m.focused()), Some(term_focus_id()));
        // Pass 4 verifies focus still belongs to the terminal on the next frame.
        run_pass(vec![]);
        assert_eq!(ctx.memory(|m| m.focused()), Some(term_focus_id()));
    }

    #[test]
    fn clicking_outside_terminal_does_not_deadlock_and_surrenders_focus() {
        let ctx = Context::default();
        install_hook(&ctx);
        {
            let sh = shared(&ctx);
            let mut g = sh.lock();
            g.mounted = true;
            g.wrap = Some(rect(0.0, 0.0, 400.0, 300.0));
            g.overlay = false;
        }
        let run_pass = |events: Vec<egui::Event>, claim: bool| {
            let mut raw = egui::RawInput::default();
            raw.events = events;
            let _ = ctx.run(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let _ = ui.interact(rect(0.0, 0.0, 400.0, 300.0), term_focus_id(), Sense::click_and_drag());
                    if claim {
                        claim_egui_focus(ctx);
                    }
                });
            });
        };
        run_pass(vec![], true);
        run_pass(vec![], true);
        assert_eq!(ctx.memory(|m| m.focused()), Some(term_focus_id()));
        // Clicking outside `wrap` fires the `on_begin_pass` hook — must not deadlock and must surrender focus.
        run_pass(
            vec![egui::Event::PointerButton {
                pos: pos2(600.0, 150.0),
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            }],
            false,
        );
        assert_eq!(ctx.memory(|m| m.focused()), None);
    }
}
