//! The SFTP pane (port of `Sftp.tsx` + `ConflictDialog.tsx`): local and remote listings, transfers
//! and the transfer dock, the conflict prompt, and the stand-in for the browser's `prompt()` that
//! the "新建" buttons use. The drawing is in `sftp_ui.rs`.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use eframe::egui::{self, Id, Rect, Ui};
use ferra_core::sftp::{RemoteEntry, TransferDirection, TransferProgress};
use ferra_core::store::SavedSession;
use tokio::sync::oneshot;

use crate::app::App;
use crate::backend::{AppState, Done, PathStat, Side as ListSide};
use crate::kit::Pen;
use crate::model::Side;
use crate::scroller::Scroll;

/// Height of one list row (`li`: 4 + 21 + 4).
pub(crate) const ROW_H: f32 = 29.0;
/// Height of the collapsed transfer dock (`border-top` + 8 + 21 + 8).
pub(crate) const DOCK_CLOSED_H: f32 = 38.0;
/// `padding-bottom` of `.sftp.has-dock`.
pub(crate) const DOCK_PAD: f32 = 48.0;

/// Tag of the local-folder picker's result.
const TAG_PICK_FOLDER: u64 = 1_000_001;
/// Result of a finished background operation (nothing to apply: its messages were posted).
const TAG_OP: u64 = 1_000_002;

// ---------------------------------------------------------------- pure helpers (the TSX ones)

/// JavaScript's `Number.prototype.toFixed`: the `n / 10^digits` closest to the value, ties to
/// the larger `n` (Rust's `{:.1}` rounds exact binary ties to even).
fn to_fixed(x: f64, digits: u32) -> String {
    // The exact value (17 decimals are enough to tell a tie from "just below"), rounded half up.
    let neg = x.is_sign_negative() && x != 0.0;
    let s = format!("{:.17}", x.abs());
    let (int_part, frac_part) = s.split_once('.').unwrap_or((s.as_str(), ""));
    let mut int_len = int_part.len();
    let keep = digits as usize;
    let mut ds: Vec<u8> = int_part.bytes().chain(frac_part.bytes().take(keep + 1)).map(|b| b - b'0').collect();
    let cut = int_len + keep;
    if ds.len() > cut && ds[cut] >= 5 {
        let mut i = cut;
        loop {
            if i == 0 {
                ds.insert(0, 1);
                int_len += 1;
                break;
            }
            i -= 1;
            if ds[i] == 9 {
                ds[i] = 0;
            } else {
                ds[i] += 1;
                break;
            }
        }
    }
    ds.truncate((int_len + keep).min(ds.len()));
    while ds.len() < int_len + keep {
        ds.push(0);
    }
    let mut out = String::new();
    if neg {
        out.push('-');
    }
    for (i, d) in ds.iter().enumerate() {
        if i == int_len && keep > 0 {
            out.push('.');
        }
        out.push((b'0' + d) as char);
    }
    out
}

pub(crate) fn fmt_size(n: u64) -> String {
    if n < 1024 {
        format!("{n} B")
    } else if n < 1024 * 1024 {
        format!("{} KB", to_fixed(n as f64 / 1024.0, 1))
    } else {
        format!("{} MB", to_fixed(n as f64 / 1024.0 / 1024.0, 1))
    }
}

pub(crate) fn xfer_mark(d: TransferDirection) -> &'static str {
    match d {
        TransferDirection::Upload => "↑",
        TransferDirection::Delete => "×",
        TransferDirection::Download => "↓",
    }
}

pub(crate) fn xfer_amount(j: &TransferProgress) -> String {
    if j.direction == TransferDirection::Delete {
        format!("{} / {} 项", j.transferred, j.total)
    } else {
        format!("{} / {}", fmt_size(j.transferred), fmt_size(j.total))
    }
}

pub(crate) fn parent_path(p: &str) -> String {
    let win = p.contains('\\');
    let norm = p.replace('\\', "/");
    let norm = norm.trim_end_matches('/');
    match norm.rfind('/') {
        Some(i) if i > 0 => {
            let next = &norm[..i];
            if win {
                next.replace('/', "\\")
            } else if next.is_empty() {
                "/".to_owned()
            } else {
                next.to_owned()
            }
        }
        _ => {
            if win {
                String::new()
            } else {
                "/".to_owned()
            }
        }
    }
}

pub(crate) fn join_dest(dir: &str, name: &str) -> String {
    let base = if dir.is_empty() { "." } else { dir };
    let base = base.trim_end_matches(['\\', '/']);
    let sep = if dir.contains('\\') { "\\" } else { "/" };
    format!("{base}{sep}{name}")
}

fn is_noise_status(raw: &str) -> bool {
    raw.to_lowercase().contains("no such file")
}

/// `String(e).replace(/^Error:\s*/i, "").trim()`.
fn strip_error_prefix(e: &str) -> String {
    let mut cut = 0;
    if e.len() >= 6 && e[..6].eq_ignore_ascii_case("error:") {
        cut = 6;
        while let Some(c) = e[cut..].chars().next() {
            if !c.is_whitespace() {
                break;
            }
            cut += c.len_utf8();
        }
    }
    e[cut..].trim().to_owned()
}

fn show_err(e: &str) -> String {
    let s = strip_error_prefix(e);
    if is_noise_status(&s) {
        String::new()
    } else {
        s
    }
}

fn format_xfer_err(e: &str) -> String {
    let s = strip_error_prefix(e);
    if s.is_empty() {
        return "传输失败".to_owned();
    }
    let lower = s.to_lowercase();
    if (lower.contains("permission denied") || lower.contains("permissiondenied")) && !s.contains("没有权限") {
        format!("没有权限：{s}")
    } else {
        s
    }
}

fn sftp_start_path(cwd: &str) -> String {
    let t = cwd.trim();
    if t.is_empty() || t == "." {
        "/".to_owned()
    } else {
        t.to_owned()
    }
}

/// `fmtMtime`: `YYYY-MM-DD hh:mm:ss` in local time, empty for 0.
pub(crate) fn fmt_mtime(n: u64) -> String {
    if n == 0 {
        return String::new();
    }
    match local_time(n) {
        Some((y, mo, d, h, mi, s)) => format!("{y:04}-{mo:02}-{d:02} {h:02}:{mi:02}:{s:02}"),
        None => String::new(),
    }
}

/// Local time of a Unix timestamp (the `new Date(n * 1000)` getters).
fn local_time(n: u64) -> Option<(i32, u32, u32, u32, u32, u32)> {
    #[cfg(windows)]
    {
        #[repr(C)]
        struct FileTime {
            lo: u32,
            hi: u32,
        }
        #[repr(C)]
        struct SystemTime {
            year: u16,
            month: u16,
            _dow: u16,
            day: u16,
            hour: u16,
            minute: u16,
            second: u16,
            _ms: u16,
        }
        #[link(name = "kernel32")]
        extern "system" {
            fn FileTimeToLocalFileTime(ft: *const FileTime, local: *mut FileTime) -> i32;
            fn FileTimeToSystemTime(ft: *const FileTime, st: *mut SystemTime) -> i32;
        }
        let ticks = (n as u64).checked_add(11_644_473_600)?.checked_mul(10_000_000)?;
        let ft = FileTime { lo: ticks as u32, hi: (ticks >> 32) as u32 };
        let mut local = FileTime { lo: 0, hi: 0 };
        let mut st = SystemTime { year: 0, month: 0, _dow: 0, day: 0, hour: 0, minute: 0, second: 0, _ms: 0 };
        unsafe {
            if FileTimeToLocalFileTime(&ft, &mut local) == 0 || FileTimeToSystemTime(&local, &mut st) == 0 {
                return None;
            }
        }
        return Some((st.year as i32, st.month as u32, st.day as u32, st.hour as u32, st.minute as u32, st.second as u32));
    }
    #[cfg(not(windows))]
    {
        // Civil-from-days in UTC (the reference only runs on Windows anyway).
        let secs = n as i64;
        let days = secs.div_euclid(86_400);
        let rem = secs.rem_euclid(86_400);
        let z = days + 719_468;
        let era = z.div_euclid(146_097);
        let doe = z.rem_euclid(146_097);
        let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
        let y = yoe + era * 400;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
        let m = (if mp < 10 { mp + 3 } else { mp - 9 }) as u32;
        Some(((if m <= 2 { y + 1 } else { y }) as i32, m, d, (rem / 3600) as u32, (rem % 3600 / 60) as u32, (rem % 60) as u32))
    }
}

pub(crate) fn normalize_remote_path(raw: &str) -> String {
    let t = raw.trim().replace('\\', "/");
    if t.is_empty() || t == "~" || t == "~/" {
        return "/".to_owned();
    }
    let bytes = t.as_bytes();
    let mut collapsed = String::with_capacity(t.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'/' {
            while i < bytes.len() && bytes[i] == b'/' {
                i += 1;
            }
            collapsed.push('/');
        } else {
            let start = i;
            while i < bytes.len() && bytes[i] != b'/' {
                i += 1;
            }
            collapsed.push_str(&t[start..i]);
        }
    }
    if collapsed.chars().count() > 1 {
        let c = collapsed.trim_end_matches('/');
        if c.is_empty() {
            "/".to_owned()
        } else {
            c.to_owned()
        }
    } else {
        collapsed
    }
}

fn now_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

// ---------------------------------------------------------------- state

/// Which pane.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Which {
    Local,
    Remote,
}

impl Which {
    pub(crate) fn idx(self) -> usize {
        match self {
            Which::Local => 0,
            Which::Remote => 1,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ConflictKind {
    Overwrite,
    OverwriteAll,
    Skip,
    SkipAll,
    Cancel,
}

#[derive(Clone)]
pub(crate) struct Conflict {
    pub entry: RemoteEntry,
    pub dest: String,
    pub remaining: usize,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum DockTab {
    Active,
    Done,
}

/// An open context menu of a pane: its position in points and the entry it was opened on.
#[derive(Clone)]
pub(crate) struct Menu {
    pub x: f32,
    pub y: f32,
    pub entry: Option<RemoteEntry>,
    pub which: Which,
}

/// A pressed local row that may turn into a drag to the remote pane.
#[derive(Clone)]
pub(crate) struct Drag {
    pub paths: Vec<String>,
    pub x: f32,
    pub y: f32,
    pub active: bool,
}

/// The stand-in for the browser's `prompt()` (name of a new folder or file).
pub(crate) struct Prompt {
    pub message: &'static str,
    pub folder: bool,
    pub which: Which,
    pub text: String,
}

/// Per-tab SFTP state.
pub struct SftpPane {
    /// Mounted like the React component: only while the pane is drawn.
    pub(crate) mounted: bool,
    /// `visible`: the SFTP side is the one shown.
    pub(crate) visible: bool,
    pub(crate) nonce: u32,
    pub(crate) local_path: String,
    pub(crate) remote_path: String,
    pub(crate) local: Vec<RemoteEntry>,
    pub(crate) remote: Vec<RemoteEntry>,
    pub(crate) checked: [Vec<String>; 2],
    pub(crate) status: String,
    pub(crate) status_err: bool,
    pub(crate) status_at: f64,
    pub(crate) dock_open: bool,
    pub(crate) dock_tab: DockTab,
    pub(crate) dock_scroll: Scroll,
    pub(crate) tip: Option<(String, f32, f32)>,
    pub(crate) booting: bool,
    pub(crate) boot_deadline: f64,
    pub(crate) conflict: Option<Conflict>,
    pub(crate) conflict_reply: Option<oneshot::Sender<ConflictKind>>,
    pub(crate) drop_over: bool,
    pub(crate) boot_gen: u64,
    pub(crate) gens: [u64; 2],
    pub(crate) path_draft: [String; 2],
    pub(crate) path_focused: [bool; 2],
    pub(crate) menu: Option<Menu>,
    /// Rect of the open context menu (last frame), to block hover/click-through underneath.
    pub(crate) menu_rect: Option<Rect>,
    pub(crate) scroll: [Scroll; 2],
    pub(crate) drag: Option<Drag>,
    pub(crate) drop_guard: f64,
    /// Paths of an Explorer drop, applied a moment later (winit reports one file per event).
    pub(crate) drop_batch: Vec<String>,
    pub(crate) drop_at: Option<f64>,
    pub(crate) drop_accept: bool,
    pub(crate) os_hover: bool,
    pub(crate) prompt: Option<Prompt>,
    /// Rects of the last frame: `.sftp-panes` and the two panes.
    pub(crate) panes_rect: Rect,
    pub(crate) pane_rects: [Rect; 2],
    /// The paths as the background operations read them (`localPathRef` / `remotePathRef`).
    pub(crate) local_cell: Arc<Mutex<String>>,
    pub(crate) remote_cell: Arc<Mutex<String>>,
    /// Uploaded entry metadata patches queued to re-apply after the post-upload `sftp_list` arrives.
    pub(crate) pending_remote_meta: Vec<PathStat>,
}

impl Default for SftpPane {
    fn default() -> Self {
        let cell = || Arc::new(Mutex::new(String::new()));
        Self {
            mounted: false,
            visible: false,
            nonce: 0,
            local_path: String::new(),
            remote_path: String::new(),
            local: Vec::new(),
            remote: Vec::new(),
            checked: [Vec::new(), Vec::new()],
            status: String::new(),
            status_err: false,
            status_at: 0.0,
            dock_open: false,
            dock_tab: DockTab::Active,
            dock_scroll: Scroll::new(),
            tip: None,
            booting: false,
            boot_deadline: 0.0,
            conflict: None,
            conflict_reply: None,
            drop_over: false,
            boot_gen: 0,
            gens: [0, 0],
            path_draft: [String::new(), String::new()],
            path_focused: [false, false],
            menu: None,
            menu_rect: None,
            scroll: [Scroll::new(), Scroll::new()],
            drag: None,
            drop_guard: 0.0,
            drop_batch: Vec::new(),
            drop_at: None,
            drop_accept: false,
            os_hover: false,
            prompt: None,
            panes_rect: Rect::NAN,
            pane_rects: [Rect::NAN, Rect::NAN],
            local_cell: cell(),
            remote_cell: cell(),
            pending_remote_meta: Vec::new(),
        }
    }
}

fn lock_cell(cell: &Arc<Mutex<String>>) -> String {
    cell.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

impl SftpPane {
    pub fn on_progress(&mut self, _p: &TransferProgress) {}

    pub(crate) fn set_local(&mut self, s: String) {
        self.local_path = s.clone();
        *self.local_cell.lock().unwrap_or_else(|e| e.into_inner()) = s;
    }

    pub(crate) fn set_remote(&mut self, s: String) {
        self.remote_path = s.clone();
        *self.remote_cell.lock().unwrap_or_else(|e| e.into_inner()) = s;
    }

    pub(crate) fn note(&mut self, text: String, err: bool, now: f64) {
        self.status = text;
        self.status_err = err;
        self.status_at = now;
    }
}

static GEN: AtomicU64 = AtomicU64::new(1);

fn next_gen() -> u64 {
    GEN.fetch_add(1, Ordering::Relaxed)
}

// ---------------------------------------------------------------- messages from the background operations

/// What a running operation asks the UI thread to do between its steps (its `set…` calls).
enum UiMsg {
    Note { sid: String, text: String, err: bool },
    SetChecked { sid: String, which: Which, paths: Vec<String> },
    RemoveChecked { sid: String, which: Which, paths: Vec<String> },
    AddRemoteMeta { sid: String, st: PathStat },
    Refresh { sid: String, local: bool, remote: bool },
    AskConflict { sid: String, c: Conflict, reply: oneshot::Sender<ConflictKind> },
    ClearConflict { sid: String },
}

impl UiMsg {
    fn sid(&self) -> &str {
        match self {
            UiMsg::Note { sid, .. }
            | UiMsg::SetChecked { sid, .. }
            | UiMsg::RemoveChecked { sid, .. }
            | UiMsg::AddRemoteMeta { sid, .. }
            | UiMsg::Refresh { sid, .. }
            | UiMsg::AskConflict { sid, .. }
            | UiMsg::ClearConflict { sid } => sid,
        }
    }
}

static QUEUE: Mutex<VecDeque<UiMsg>> = Mutex::new(VecDeque::new());

fn post(ctx: &egui::Context, m: UiMsg) {
    QUEUE.lock().unwrap_or_else(|e| e.into_inner()).push_back(m);
    ctx.request_repaint();
}

/// Applies everything the operations posted since the last frame.
fn drain_queue(app: &mut App) {
    let msgs: Vec<UiMsg> = QUEUE.lock().unwrap_or_else(|e| e.into_inner()).drain(..).collect();
    for m in msgs {
        let sid = m.sid().to_owned();
        let Some(tab) = app.m.tab_mut(&sid) else { continue };
        if !tab.sftp.mounted {
            continue;
        }
        let p = &mut tab.sftp;
        let now = app.ui.now;
        match m {
            UiMsg::Note { text, err, .. } => p.note(text, err, now),
            UiMsg::SetChecked { which, paths, .. } => p.checked[which.idx()] = paths,
            UiMsg::RemoveChecked { which, paths, .. } => p.checked[which.idx()].retain(|c| !paths.contains(c)),
            UiMsg::AddRemoteMeta { st, .. } => {
                apply_remote_meta(&mut p.remote, &st);
                p.pending_remote_meta.push(st);
            }
            UiMsg::Refresh { local, remote, .. } => {
                let mut p = std::mem::take(&mut tab.sftp);
                if remote {
                    let path = normalize_remote_path(if p.remote_path.is_empty() { "/" } else { &p.remote_path });
                    refresh_remote(app, &mut p, &sid, &path);
                }
                if local {
                    refresh_local(app, &mut p, &sid);
                }
                if let Some(tab) = app.m.tab_mut(&sid) {
                    tab.sftp = p;
                }
            }
            UiMsg::AskConflict { c, reply, .. } => {
                if let Some(old) = p.conflict_reply.take() {
                    let _ = old.send(ConflictKind::Cancel);
                }
                p.conflict = Some(c);
                p.conflict_reply = Some(reply);
            }
            UiMsg::ClearConflict { .. } => {
                if let Some(old) = p.conflict_reply.take() {
                    let _ = old.send(ConflictKind::Cancel);
                }
                p.conflict = None;
            }
        }
    }
}

/// The sender side of an operation: posts to the UI thread and knows whose pane it is.
#[derive(Clone)]
struct Tx {
    ctx: egui::Context,
    sid: String,
    local: Arc<Mutex<String>>,
    remote: Arc<Mutex<String>>,
}

impl Tx {
    fn note(&self, text: impl Into<String>, err: bool) {
        post(&self.ctx, UiMsg::Note { sid: self.sid.clone(), text: text.into(), err });
    }

    fn set_checked(&self, which: Which, paths: Vec<String>) {
        post(&self.ctx, UiMsg::SetChecked { sid: self.sid.clone(), which, paths });
    }

    fn refresh(&self, local: bool, remote: bool) {
        post(&self.ctx, UiMsg::Refresh { sid: self.sid.clone(), local, remote });
    }

    fn remote_now(&self) -> String {
        lock_cell(&self.remote)
    }

    fn local_now(&self) -> String {
        lock_cell(&self.local)
    }

    /// `askConflict`: shows the dialog and waits for the user's answer.
    async fn ask_conflict(&self, entry: RemoteEntry, dest: String, remaining: usize) -> ConflictKind {
        let (tx, rx) = oneshot::channel();
        post(&self.ctx, UiMsg::AskConflict { sid: self.sid.clone(), c: Conflict { entry, dest, remaining }, reply: tx });
        rx.await.unwrap_or(ConflictKind::Cancel)
    }
}

// ---------------------------------------------------------------- listing refreshes (generation guarded, like the TSX)

pub(crate) fn refresh_local(app: &mut App, p: &mut SftpPane, _sid: &str) {
    let gen = next_gen();
    p.gens[0] = gen;
    let path = p.local_path.clone();
    let be = app.be.clone();
    app.spawn(async move {
        let r = tokio::task::spawn_blocking(move || be.list_local(&path)).await.map_err(|e| e.to_string()).and_then(|r| r);
        Done::SftpList { side: ListSide::Local, gen, result: r }
    });
}

pub(crate) fn refresh_remote(app: &mut App, p: &mut SftpPane, sid: &str, path: &str) {
    let gen = next_gen();
    p.gens[1] = gen;
    let path = path.to_owned();
    let be = app.be.clone();
    let s = sid.to_owned();
    app.spawn(async move {
        let r = be.sftp_list(&s, &path).await;
        Done::SftpList { side: ListSide::Remote, gen, result: r }
    });
}

/// `setLocalAndKeep`: the local path is remembered in the saved session.
pub(crate) fn set_local_path(app: &mut App, p: &mut SftpPane, sid: &str, next: String) {
    if next == p.local_path {
        return;
    }
    p.set_local(next.clone());
    let saved_id = app.m.tab(sid).and_then(|t| t.saved_id.clone());
    if !next.is_empty() {
        if let Some(saved_id) = saved_id {
            let mut updated: Option<SavedSession> = None;
            if let Some(s) = app.m.sessions.iter_mut().find(|x| x.id == saved_id) {
                if s.sftp_local_path != next {
                    s.sftp_local_path = next.clone();
                    updated = Some(s.clone());
                }
            }
            if let Some(next_session) = updated {
                let be = app.be.clone();
                let _ = app.rt.spawn_blocking(move || be.upsert_session(&next_session, None, None));
            }
        }
    }
    // effect [localPath, sessionId]
    refresh_local(app, p, sid);
    p.checked[0].clear();
    p.path_draft[0] = next;
}

fn set_remote_path(app: &mut App, p: &mut SftpPane, sid: &str, next: String) {
    p.set_remote(next.clone());
    p.path_draft[1] = next.clone();
    // effect [remotePath, sessionId]
    if !next.is_empty() {
        refresh_remote(app, p, sid, &next);
        p.checked[1].clear();
    }
}

/// `goRemote`.
pub(crate) fn go_remote(app: &mut App, p: &mut SftpPane, sid: &str, raw: &str) {
    let next = normalize_remote_path(raw);
    if next == p.remote_path {
        refresh_remote(app, p, sid, &next);
    } else {
        set_remote_path(app, p, sid, next);
    }
}

/// The boot effect: asks the shell for its directory, shows it, reloads both lists.
pub(crate) fn boot(app: &mut App, p: &mut SftpPane, sid: &str) {
    let gen = next_gen();
    p.boot_gen = gen;
    p.booting = p.local.is_empty() && p.remote.is_empty();
    p.boot_deadline = app.ui.now + 8.0;
    let be = app.be.clone();
    let s = sid.to_owned();
    app.spawn(async move {
        // `timed(api.termCwd(sessionId), 4000, "")`
        let raw = tokio::time::timeout(Duration::from_millis(4000), be.term_cwd(&s)).await.ok().and_then(|r| r.ok()).unwrap_or_default();
        Done::Cwd { gen, result: Ok(raw) }
    });
}

fn on_cwd(app: &mut App, gen: u64, raw: &str) -> bool {
    let sids: Vec<String> = app.m.tabs.iter().filter(|t| t.sftp.mounted && t.sftp.boot_gen == gen).map(|t| t.id.clone()).collect();
    for sid in sids {
        let Some(tab) = app.m.tab_mut(&sid) else { continue };
        let mut p = std::mem::take(&mut tab.sftp);
        let path = normalize_remote_path(&sftp_start_path(raw));
        if path != p.remote_path {
            set_remote_path(app, &mut p, &sid, path.clone());
        }
        // `await refresh(path)` — `booting` clears when the listing returns (or 8s safety timer fires).
        refresh_local(app, &mut p, &sid);
        refresh_remote(app, &mut p, &sid, &path);
        p.checked = [Vec::new(), Vec::new()];
        if let Some(tab) = app.m.tab_mut(&sid) {
            tab.sftp = p;
        }
    }
    true
}

fn apply_remote_meta(remote: &mut Vec<RemoteEntry>, st: &PathStat) {
    let mut found = false;
    for e in remote.iter_mut() {
        if e.path == st.path {
            e.size = st.size;
            e.mtime = st.mtime;
            e.is_dir = st.is_dir;
            found = true;
        }
    }
    if !found {
        remote.push(RemoteEntry {
            name: st.name.clone(),
            path: st.path.clone(),
            is_dir: st.is_dir,
            is_symlink: false,
            size: st.size,
            mode: 0,
            mtime: st.mtime,
            longname: st.name.clone(),
        });
    }
}

fn on_list(app: &mut App, side: ListSide, gen: u64, result: &Result<Vec<RemoteEntry>, String>) -> bool {
    let idx = if side == ListSide::Local { 0 } else { 1 };
    let sids: Vec<String> = app.m.tabs.iter().filter(|t| t.sftp.mounted && t.sftp.gens[idx] == gen).map(|t| t.id.clone()).collect();
    let Some(sid) = sids.first() else { return false };
    let sid = sid.clone();
    let now = app.ui.now;
    let Some(tab) = app.m.tab_mut(&sid) else { return true };
    let mut p = std::mem::take(&mut tab.sftp);
    match result {
        Ok(entries) => {
            if idx == 0 {
                p.local = entries.clone();
                p.booting = false;
                if p.local_path.is_empty() && !entries.is_empty() {
                    let next = parent_path(&entries[0].path);
                    set_local_path(app, &mut p, &sid, next);
                }
            } else {
                p.remote = entries.clone();
                for st in p.pending_remote_meta.drain(..) {
                    apply_remote_meta(&mut p.remote, &st);
                }
                p.booting = false;
            }
        }
        Err(e) => {
            let msg = show_err(e);
            p.booting = false;
            if !msg.is_empty() {
                p.note(msg, true, now);
            }
        }
    }
    if let Some(tab) = app.m.tab_mut(&sid) {
        tab.sftp = p;
    }
    true
}

// ---------------------------------------------------------------- the operations (the async functions of the TSX)

#[derive(Clone)]
struct Item {
    path: String,
    name: String,
    is_dir: bool,
}

fn empty_entry(path: &str, name: &str, is_dir: bool) -> RemoteEntry {
    RemoteEntry { name: name.to_owned(), path: path.to_owned(), is_dir, is_symlink: false, size: 0, mode: 0, mtime: 0, longname: name.to_owned() }
}

async fn list_blocking(be: &Arc<AppState>, path: String) -> Result<Vec<RemoteEntry>, String> {
    let be = be.clone();
    tokio::task::spawn_blocking(move || be.list_local(&path)).await.map_err(|e| e.to_string()).and_then(|r| r)
}

async fn blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> Result<T, String> {
    tokio::task::spawn_blocking(f).await.map_err(|e| e.to_string())
}

async fn reject_empty(be: &Arc<AppState>, sid: &str, local_side: bool, items: &[Item]) -> Result<(), String> {
    let mut empties: Vec<&str> = Vec::new();
    for e in items {
        if !e.is_dir {
            continue;
        }
        let kids = if local_side { list_blocking(be, e.path.clone()).await? } else { be.sftp_list(sid, &e.path).await? };
        if kids.is_empty() {
            empties.push(&e.name);
        }
    }
    if !empties.is_empty() {
        return Err(format!("空文件夹不能{}：{}", if local_side { "上传" } else { "下载" }, empties.join("、")));
    }
    Ok(())
}

async fn confirm_uploaded(be: &Arc<AppState>, sid: &str, dest: &str, item: &Item) -> Result<PathStat, String> {
    let be2 = be.clone();
    let path = item.path.clone();
    let local = blocking(move || be2.local_stat(path)).await??;
    let mut st = be.sftp_stat(sid, dest.to_owned()).await?;
    if !st.exists {
        return Err(format!("远端没有 {}", item.name));
    }
    if !item.is_dir && st.size != local.size {
        return Err(format!("远端大小 {}，本地 {}", st.size, local.size));
    }
    let now = now_secs();
    if !item.is_dir && st.mtime + 2 < now {
        st.mtime = now;
    }
    Ok(st)
}

async fn op_upload(be: Arc<AppState>, tx: Tx, items: Vec<Item>) {
    if items.is_empty() {
        return;
    }
    tx.note("上传中…", false);
    let sid = tx.sid.clone();
    let r: Result<(), String> = async {
        reject_empty(&be, &sid, true, &items).await?;
        let mut policy: Option<ConflictKind> = None;
        let mut uploaded: Vec<PathStat> = Vec::new();
        let n = items.len();
        for (i, item) in items.iter().enumerate() {
            let raw_dir = tx.remote_now();
            let dir = if raw_dir.is_empty() { "/".to_owned() } else { raw_dir };
            let dest = join_dest(&dir, &item.name);
            let st = be.sftp_stat(&sid, dest.clone()).await?;
            let mut overwrite = false;
            if st.exists {
                let kind = match policy {
                    Some(k @ (ConflictKind::OverwriteAll | ConflictKind::SkipAll)) => k,
                    _ => tx.ask_conflict(empty_entry(&item.path, &item.name, item.is_dir || st.is_dir), dest.clone(), n - i).await,
                };
                if kind == ConflictKind::Cancel {
                    tx.note("已取消上传", false);
                    return Ok(());
                }
                if matches!(kind, ConflictKind::OverwriteAll | ConflictKind::SkipAll) {
                    policy = Some(kind);
                }
                if matches!(kind, ConflictKind::Skip | ConflictKind::SkipAll) {
                    continue;
                }
                overwrite = matches!(kind, ConflictKind::Overwrite | ConflictKind::OverwriteAll);
            }
            let step = async {
                be.sftp_transfer(&sid, &item.path, &dest, true, !overwrite, overwrite).await?;
                confirm_uploaded(&be, &sid, &dest, item).await
            }
            .await;
            match step {
                Ok(st) => uploaded.push(st),
                Err(e) => {
                    tx.note(format!("上传失败 {}：{}", item.name, format_xfer_err(&e)), true);
                    tx.refresh(false, true);
                    return Ok(());
                }
            }
        }
        tx.set_checked(Which::Local, Vec::new());
        tx.refresh(true, true);
        for st in &uploaded {
            post(&tx.ctx, UiMsg::AddRemoteMeta { sid: tx.sid.clone(), st: st.clone() });
        }
        if uploaded.is_empty() {
            tx.note("没有上传（已跳过）", false);
        } else if uploaded.len() == 1 {
            tx.note(format!("已上传 {}", uploaded[0].name), false);
        } else {
            tx.note(format!("已上传 {} 项", uploaded.len()), false);
        }
        Ok(())
    }
    .await;
    if let Err(e) = r {
        let msg = format_xfer_err(&e);
        if !msg.is_empty() {
            tx.note(msg, true);
        }
    }
    // `finally { setConflict(null) }`
    post(&tx.ctx, UiMsg::ClearConflict { sid: tx.sid.clone() });
}

async fn op_upload_paths(be: Arc<AppState>, tx: Tx, paths: Vec<String>) {
    let mut items = Vec::new();
    for p in paths {
        let be2 = be.clone();
        let pp = p.clone();
        let st = match blocking(move || be2.local_stat(pp)).await {
            Ok(Ok(st)) => st,
            _ => continue,
        };
        let name = if st.name.is_empty() { p.rsplit(['\\', '/']).next().unwrap_or(&p).to_owned() } else { st.name.clone() };
        items.push(Item { path: p, name, is_dir: st.is_dir });
    }
    op_upload(be, tx, items).await;
}

async fn op_download(be: Arc<AppState>, tx: Tx, items: Vec<RemoteEntry>) {
    tx.note("下载中…", false);
    let sid = tx.sid.clone();
    let r: Result<(), String> = async {
        let its: Vec<Item> = items.iter().map(|e| Item { path: e.path.clone(), name: e.name.clone(), is_dir: e.is_dir }).collect();
        reject_empty(&be, &sid, false, &its).await?;
        for item in &items {
            let mut dir = tx.local_now();
            if dir.is_empty() {
                dir = ".".to_owned();
            }
            let dest = join_dest(&dir, &item.name);
            be.sftp_transfer(&sid, &dest, &item.path, false, true, false).await?;
        }
        tx.note("下载完成", false);
        tx.set_checked(Which::Remote, Vec::new());
        tx.refresh(true, true);
        Ok(())
    }
    .await;
    if let Err(e) = r {
        tx.note(format!("下载失败：{}", format_xfer_err(&e)), true);
    }
}

async fn op_delete(be: Arc<AppState>, tx: Tx, which: Which, entries: Vec<RemoteEntry>) {
    // The reference build's `confirm()` answers with a promise nobody awaits: nothing is asked.
    tx.note("删除中…", false);
    let local_side = which == Which::Local;
    let sid = tx.sid.clone();
    let removed: Vec<String> = entries.iter().map(|e| e.path.clone()).collect();
    let r: Result<(), String> = async {
        for e in &entries {
            if local_side {
                let be2 = be.clone();
                let (path, s) = (e.path.clone(), sid.clone());
                blocking(move || be2.remove_local(&path, &s)).await??;
            } else {
                be.sftp_remove(&sid, &e.path, e.is_dir).await?;
            }
        }
        Ok(())
    }
    .await;
    let single = entries.len() == 1;
    match r {
        Ok(()) => {
            post(&tx.ctx, UiMsg::RemoveChecked { sid: tx.sid.clone(), which, paths: removed });
            tx.refresh(local_side, !local_side);
            tx.note(if single { format!("已删除 {}", entries[0].name) } else { format!("已删除 {} 项", entries.len()) }, false);
        }
        Err(e) => {
            tx.note(format!("删除失败：{}", format_xfer_err(&e)), true);
            tx.refresh(local_side, !local_side);
        }
    }
}

async fn op_make(be: Arc<AppState>, tx: Tx, local_side: bool, path: String, file: bool) {
    let sid = tx.sid.clone();
    let r = if local_side {
        let be2 = be.clone();
        let p = path.clone();
        blocking(move || {
            if file {
                be2.create_local_file(&p)
            } else {
                be2.mkdir_local(&p)
            }
        })
        .await
        .and_then(|r| r)
    } else if file {
        be.sftp_create_file(&sid, &path).await
    } else {
        be.sftp_mkdir(&sid, &path).await
    };
    if r.is_ok() {
        tx.refresh(local_side, !local_side);
    }
}

// ---------------------------------------------------------------- starting the operations from the UI

fn op_ctx(app: &App, p: &SftpPane, ctx: &egui::Context, sid: &str) -> (Arc<AppState>, Tx) {
    (app.be.clone(), Tx { ctx: ctx.clone(), sid: sid.to_owned(), local: p.local_cell.clone(), remote: p.remote_cell.clone() })
}

fn start_op<F>(app: &mut App, fut: F)
where
    F: std::future::Future<Output = ()> + Send + 'static,
{
    app.spawn(async move {
        fut.await;
        Done::SftpOp { tag: TAG_OP, result: Ok(()) }
    });
}

/// `upload()`: the checked local entries.
pub(crate) fn upload_checked(app: &mut App, p: &SftpPane, ctx: &egui::Context, sid: &str) {
    let items: Vec<Item> = p.local.iter().filter(|e| p.checked[0].contains(&e.path)).map(|e| Item { path: e.path.clone(), name: e.name.clone(), is_dir: e.is_dir }).collect();
    if items.is_empty() {
        return;
    }
    let (be, tx) = op_ctx(app, p, ctx, sid);
    start_op(app, op_upload(be, tx, items));
}

/// `uploadPaths()`.
pub(crate) fn upload_paths(app: &mut App, p: &SftpPane, ctx: &egui::Context, sid: &str, paths: Vec<String>) {
    if paths.is_empty() {
        return;
    }
    let (be, tx) = op_ctx(app, p, ctx, sid);
    start_op(app, op_upload_paths(be, tx, paths));
}

pub(crate) fn download_checked(app: &mut App, p: &SftpPane, ctx: &egui::Context, sid: &str) {
    let items: Vec<RemoteEntry> = p.remote.iter().filter(|e| p.checked[1].contains(&e.path)).cloned().collect();
    if items.is_empty() {
        return;
    }
    let (be, tx) = op_ctx(app, p, ctx, sid);
    start_op(app, op_download(be, tx, items));
}

pub(crate) fn delete_entries(app: &mut App, p: &SftpPane, ctx: &egui::Context, sid: &str, which: Which, entries: Vec<RemoteEntry>) {
    if entries.is_empty() {
        return;
    }
    let (be, tx) = op_ctx(app, p, ctx, sid);
    start_op(app, op_delete(be, tx, which, entries));
}

/// `onMkdir` / `onCreateFile` with the name the prompt returned.
pub(crate) fn make_entry(app: &mut App, p: &SftpPane, ctx: &egui::Context, sid: &str, which: Which, name: &str, folder: bool) {
    let dir = match which {
        Which::Local => if p.local_path.is_empty() { ".".to_owned() } else { p.local_path.clone() },
        Which::Remote => if p.remote_path.is_empty() { "/".to_owned() } else { p.remote_path.clone() },
    };
    let path = join_dest(&dir, name);
    let (be, tx) = op_ctx(app, p, ctx, sid);
    start_op(app, op_make(be, tx, which == Which::Local, path, !folder));
}

pub(crate) fn open_prompt(app: &mut App, p: &mut SftpPane, sid: &str, message: &'static str, folder: bool, which: Which) {
    p.prompt = Some(Prompt { message, folder, which, text: String::new() });
    app.ui.focus = Some(Id::new("sftp.prompt").with(sid));
}

pub(crate) fn refresh_side(app: &mut App, p: &mut SftpPane, sid: &str, which: Which) {
    match which {
        Which::Local => refresh_local(app, p, sid),
        Which::Remote => {
            let path = normalize_remote_path(if p.remote_path.is_empty() { "/" } else { &p.remote_path });
            refresh_remote(app, p, sid, &path);
        }
    }
}

pub(crate) fn set_path(app: &mut App, p: &mut SftpPane, sid: &str, which: Which, path: &str) {
    match which {
        Which::Local => set_local_path(app, p, sid, path.to_owned()),
        Which::Remote => go_remote(app, p, sid, path),
    }
}

/// `takeDroppedPaths`.
pub(crate) fn take_dropped(app: &mut App, p: &mut SftpPane, ctx: &egui::Context, sid: &str, paths: Vec<String>, now: f64) {
    let mut unique: Vec<String> = Vec::new();
    for path in paths {
        if !path.is_empty() && !unique.contains(&path) {
            unique.push(path);
        }
    }
    if unique.is_empty() {
        return;
    }
    if now - p.drop_guard < 0.4 {
        return;
    }
    p.drop_guard = now;
    upload_paths(app, p, ctx, sid, unique);
}

static PICK_FOR: Mutex<Option<String>> = Mutex::new(None);

/// `pickLocalFolder`: the native folder picker.
pub(crate) fn pick_folder(app: &mut App, p: &SftpPane, sid: &str) {
    let current = p.local_path.clone();
    *PICK_FOR.lock().unwrap_or_else(|e| e.into_inner()) = Some(sid.to_owned());
    app.spawn(async move {
        let mut d = rfd::AsyncFileDialog::new().set_title("选择本地文件夹");
        if !current.is_empty() {
            d = d.set_directory(current);
        }
        let picked = d.pick_folder().await;
        Done::Picked { tag: TAG_PICK_FOLDER, path: picked.map(|h| h.path().to_path_buf()) }
    });
}

// ---------------------------------------------------------------- backend results

pub fn on_done(app: &mut App, d: &Done) -> bool {
    match d {
        Done::SftpList { side, gen, result } => on_list(app, *side, *gen, result),
        Done::Cwd { gen, result } => on_cwd(app, *gen, result.as_deref().unwrap_or("")),
        Done::Picked { tag, path } if *tag == TAG_PICK_FOLDER => {
            let Some(sid) = PICK_FOR.lock().unwrap_or_else(|e| e.into_inner()).take() else { return true };
            if let Some(path) = path {
                if let Some(tab) = app.m.tab_mut(&sid) {
                    let mut p = std::mem::take(&mut tab.sftp);
                    set_local_path(app, &mut p, &sid, path.to_string_lossy().into_owned());
                    if let Some(tab) = app.m.tab_mut(&sid) {
                        tab.sftp = p;
                    }
                }
            }
            true
        }
        Done::SftpStat { tag, .. } | Done::SftpOp { tag, .. } | Done::Transfer { tag, .. } | Done::Picked { tag, .. } if (1_000_000..2_000_000).contains(tag) => true,
        _ => false,
    }
}

// ---------------------------------------------------------------- the entry points

/// Draws the pane of tab `tab_id` in `r` (`.sftp-stage`).
pub fn draw(app: &mut App, ui: &mut Ui, pen: &Pen, r: Rect, tab_id: &str) {
    let initial_local = app.m.tab(tab_id).and_then(|t| t.saved_id.as_deref()).and_then(|id| app.m.session(id)).map_or(String::new(), |s| s.sftp_local_path.clone());
    let Some(tab) = app.m.tab_mut(tab_id) else { return };
    let mut p = std::mem::take(&mut tab.sftp);
    crate::sftp_ui::draw_pane(app, &mut p, ui, pen, r, tab_id, &initial_local);
    if let Some(tab) = app.m.tab_mut(tab_id) {
        tab.sftp = p;
    }
}

/// Per frame, whether or not the pane is shown: applies what the background operations posted,
/// unmounts the panes React would drop, and draws the context menu, conflict prompt and name prompt.
pub fn draw_modals(app: &mut App, ui: &mut Ui, pen: &Pen, screen: Rect) {
    drain_queue(app);
    sync_mounted(app);
    let Some(sid) = app.m.current_id().map(|s| s.to_owned()) else { return };
    if !app.m.cluster_overview && app.m.side == Side::Sftp {
        if let Some(tab) = app.m.tab_mut(&sid) {
            if tab.sftp.mounted && (tab.sftp.menu.is_some() || tab.sftp.prompt.is_some() || tab.sftp.conflict.is_some()) {
                let mut p = std::mem::take(&mut tab.sftp);
                crate::sftp_ui::dialogs(app, &mut p, ui, pen, screen, &sid);
                if let Some(t) = app.m.tab_mut(&sid) {
                    t.sftp = p;
                }
            } else if tab.sftp.mounted {
                tab.sftp.menu_rect = None;
            }
        }
    }
}

/// Unmounts the panes that are no longer rendered, like React does (the pane of the current tab
/// only, and not under the cluster overview), and marks the hidden one `visible = false`.
fn sync_mounted(app: &mut App) {
    let cur = app.m.current_id().map(|s| s.to_owned());
    let shown = app.m.side == Side::Sftp;
    let overview = app.m.cluster_overview;
    for t in &mut app.m.tabs {
        if Some(&t.id) != cur.as_ref() || overview {
            if t.sftp.mounted {
                t.sftp = SftpPane::default();
            }
            continue;
        }
        if t.sftp.mounted && !shown && t.sftp.visible {
            t.sftp.visible = false;
            t.sftp.booting = false;
            t.sftp.drop_over = false;
            t.sftp.tip = None;
            t.sftp.drag = None;
            t.sftp.menu = None;
            t.sftp.menu_rect = None;
        }
    }
}
