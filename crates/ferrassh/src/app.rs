//! The application object: the model, the backend handle, the message pump and the frame.

use std::collections::HashMap;
use std::sync::Arc;

use eframe::egui::{self, Id, Rect};
use ferra_core::store::{Folder, SavedSession, Store};
use tokio::sync::mpsc::UnboundedReceiver;

use crate::backend::{AppState, ConnectErr, Done, Msg};
use crate::driver::Driver;
use crate::kit::{rect, Pen};
use crate::model::{self, Confirm, DragKind, Gate, HostPrompt, Model, Side, Tab, TreeDrag};
use crate::scroller::Scroll;
use crate::theme::{Theme, ThemeKind};
use crate::update::UpdateProgress;

/// Version the About page and the update check report.
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

/// What a finished connection was asked for, to label or replace its tab.
pub(crate) enum ConnectCtx {
    Saved { session: SavedSession, reconnect_tab: Option<String> },
    Quick { name: String, notes: String, host: String, username: String, port: u16 },
}

/// State that only exists between frames (scroll offsets, focus wishes, IME pre-edits).
#[derive(Default)]
pub struct UiState {
    pub preedit: HashMap<Id, String>,
    pub gate_focused: bool,
    /// Field to focus as soon as it is drawn (`autoFocus`).
    pub focus: Option<Id>,
    pub tree_scroll: Scroll,
    /// Scroll of the "pick a node" list.
    pub pick_scroll: Scroll,
    /// Scroll of the release notes box in the update dialog.
    pub update_notes_scroll: Scroll,
    /// Scroll and user-resized height of the danger-modal command textarea.
    pub danger_scroll: Scroll,
    pub danger_h: f32,
    /// Drop zones of the tree in screen coordinates, innermost first.
    pub tree_zones: Vec<(usize, Rect, String)>,
    pub tab_scroll: f32,
    pub tab_key: String,
    /// Value → time its "copied" mark disappears.
    pub copied: HashMap<String, f64>,
    /// Text of the toast and when it was last shown (`Input.time`).
    pub toast: Option<String>,
    pub toast_at: f64,
    /// Time of the frame being drawn (`Input.time`).
    pub now: f64,
    /// Rect of the open context menu (clicks inside it do not close it).
    pub menu_rect: Option<Rect>,
    /// Delayed hover tooltip (`title="..."`): requested this frame, active target, hover start time, anchor pos.
    pub tip_want: Option<(Id, String)>,
    pub tip_id: Option<Id>,
    pub tip_since: f64,
    pub tip_pos: egui::Pos2,
}

pub struct App {
    pub rt: tokio::runtime::Runtime,
    pub be: Arc<AppState>,
    pub rx: UnboundedReceiver<Msg>,
    pub m: Model,
    pub ui: UiState,
    pub driver: Option<Driver>,
    /// Cached egui context for GL cleanup on exit.
    pub ctx: egui::Context,
    /// Something on screen is animating: repaint next frame.
    pub anim: bool,
    pub page_load_gen: u64,
    pub connect_gen: u64,
    pub connects: HashMap<u64, ConnectCtx>,
    pub connect_load_gen: HashMap<u64, u64>,
    pub confirm: Option<Confirm>,
    /// The tree item under the pointer while the button is held on it.
    pub drag: Option<(TreeDrag, String)>,
    /// The pointer moved far enough: the item is being dragged.
    pub drag_moved: bool,
    pub exit: bool,
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        cc.egui_ctx.options_mut(|o| o.input_options.max_double_click_delay = 0.5);
        let rt = tokio::runtime::Builder::new_multi_thread().enable_all().worker_threads(2).build().expect("tokio runtime");
        let store = std::env::var_os("FERRASSH_VAULT").map(std::path::PathBuf::from).map_or_else(Store::open_default, |p| Store::open(p)).expect("open vault");
        let (be, rx) = AppState::new(Arc::new(store));
        be.tx.set_ctx(cc.egui_ctx.clone());
        let days = be.settings().map(|s| s.log_retain_days.max(1)).unwrap_or(5);
        ferra_core::oplog::prune_async(days);
        let mut init_err = String::new();
        let gate = match be.vault_status() {
            Ok((_, true)) => Gate::App,
            Ok((false, _)) => Gate::Setup,
            Ok((true, false)) => Gate::Lock,
            Err(e) => {
                init_err = e;
                Gate::Lock
            }
        };
        let mut app = Self {
            rt,
            be,
            rx,
            m: Model::new(gate),
            ui: UiState::default(),
            driver: Driver::from_env(),
            ctx: cc.egui_ctx.clone(),
            anim: false,
            page_load_gen: 0,
            connect_gen: 0,
            connects: HashMap::new(),
            connect_load_gen: HashMap::new(),
            confirm: None,
            drag: None,
            drag_moved: false,
            exit: false,
        };
        if !init_err.is_empty() {
            app.m.err = init_err;
        }
        // Load saved settings before unlock so the Lock screen renders in the user's chosen theme.
        if let Ok(mut s) = app.be.settings() {
            if s.theme.is_empty() {
                s.theme = "ink".into();
            }
            if s.term_fg.is_empty() {
                s.term_fg = "#d6deeb".into();
            }
            app.m.settings = Some(s);
        }
        if gate == Gate::App {
            app.load_app_data();
            app.quiet_check_update();
        }
        app
    }

    pub fn theme(&self) -> Theme {
        let kind = self.m.settings.as_ref().and_then(|s| ThemeKind::from_id(&s.theme)).unwrap_or(ThemeKind::Ink);
        Theme::of(kind)
    }

    /// Runs a task and delivers its result to the UI thread.
    pub(crate) fn spawn(&self, fut: impl std::future::Future<Output = Done> + Send + 'static) {
        let tx = self.be.tx.clone();
        self.rt.spawn(async move {
            let _ = tx.send(Msg::Done(fut.await));
        });
    }

    // ------------------------------------------------------------ small helpers

    pub fn take_preedit(&mut self, id: Id) -> String {
        self.ui.preedit.remove(&id).unwrap_or_default()
    }

    pub fn put_preedit(&mut self, id: Id, text: String) {
        if text.is_empty() {
            self.ui.preedit.remove(&id);
        } else {
            self.ui.preedit.insert(id, text);
        }
    }

    pub fn copy_to_clipboard(&mut self, text: String) {
        let be = self.be.clone();
        self.rt.spawn_blocking(move || {
            let _ = be.clipboard_write(&text);
        });
    }

    /// Records a hovered element's `title` tooltip for this frame (later calls override earlier ones,
    /// so inner buttons win over their enclosing row).
    pub fn set_tip(&mut self, id: Id, text: impl Into<String>) {
        let s = text.into();
        if !s.is_empty() {
            self.ui.tip_want = Some((id, s));
        }
    }

    /// Focuses `id` this frame if it was asked for.
    pub fn take_focus(&mut self, ui: &egui::Ui, id: Id) {
        if self.ui.focus == Some(id) {
            self.ui.focus = None;
            ui.ctx().memory_mut(|m| m.request_focus(id));
        }
    }

    // ------------------------------------------------------------ boot

    /// `loadApp`: reads everything the main screen shows.
    pub fn load_app_data(&mut self) {
        let be = &self.be;
        if let Ok(v) = be.list_sessions() {
            self.m.sessions = v;
        }
        if let Ok(v) = be.list_folders() {
            self.m.folders = v;
        }
        if let Ok(v) = be.list_keys() {
            self.m.keys = v;
        }
        match (be.list_projects(), be.list_project_nodes()) {
            (Ok(p), Ok(n)) => {
                self.m.projects = p;
                self.m.project_nodes = n;
            }
            _ => {
                self.m.projects = Vec::new();
                self.m.project_nodes = Vec::new();
            }
        }
        if let Ok(mut s) = be.settings() {
            if s.theme.is_empty() {
                s.theme = "ink".into();
            }
            if s.term_fg.is_empty() {
                s.term_fg = "#d6deeb".into();
            }
            self.m.settings = Some(s);
        }
        self.m.ai_on = crate::ai::get_ai_settings(be).map(|a| a.enabled).unwrap_or(false);
        self.m.expanded.clear();
        self.m.gate = Gate::App;
    }

    pub fn unlock(&mut self) {
        if self.m.unlocking {
            return;
        }
        self.m.err.clear();
        let setup = self.m.gate == Gate::Setup;
        if setup {
            if self.m.pw.chars().count() < 8 {
                self.m.err = "主密码至少 8 位".into();
                return;
            }
            if self.m.pw != self.m.pw2 {
                self.m.err = "两次密码不一致".into();
                return;
            }
        }
        self.m.unlocking = true;
        let be = self.be.clone();
        let pw = self.m.pw.clone();
        self.spawn(async move { Done::Vault(if setup { be.vault_init(pw).await } else { be.vault_unlock(pw).await }) });
    }

    // ------------------------------------------------------------ title bar actions

    pub fn go_home(&mut self) {
        self.m.show_about = false;
        self.m.show_set = false;
        self.m.show_ai = false;
        self.m.show_update = false;
        self.m.show_new = false;
        self.m.host_prompt = None;
        self.m.folder_dlg = None;
        self.m.ctx = None;
        self.m.blank_ctx = None;
        self.m.pick_node = false;
        self.m.project_dlg = false;
    }

    pub fn on_settings_button(&mut self) {
        if self.m.gate != Gate::App {
            return;
        }
        self.m.show_about = false;
        self.m.show_ai = false;
        self.m.show_new = false;
        self.m.keep_set = true;
        self.m.show_set = !self.m.show_set;
    }

    pub fn on_ai_button(&mut self) {
        if self.m.gate != Gate::App {
            return;
        }
        self.m.show_about = false;
        self.m.show_set = false;
        self.m.show_new = false;
        self.m.keep_ai = true;
        self.m.show_ai = !self.m.show_ai;
    }

    pub fn on_about_button(&mut self) {
        self.m.show_set = false;
        self.m.show_ai = false;
        self.m.keep_about = true;
        self.m.show_about = !self.m.show_about;
    }

    // ------------------------------------------------------------ update

    pub fn quiet_check_update(&mut self) {
        let be = self.be.clone();
        self.spawn(async move { Done::QuietUpdateInfo(be.check_app_update(APP_VERSION.into()).await) });
    }

    pub fn check_update(&mut self) {
        self.m.show_update = true;
        self.m.update_busy = false;
        self.m.update_prog = None;
        self.m.update_info = None;
        self.m.update_text = "正在检查更新…".into();
        let be = self.be.clone();
        self.spawn(async move { Done::UpdateInfo(be.check_app_update(APP_VERSION.into()).await) });
    }

    pub fn apply_update(&mut self) {
        if !self.m.update_info.as_ref().map_or(false, |i| i.newer) || self.m.update_busy {
            return;
        }
        self.m.update_busy = true;
        self.m.update_prog = Some(model::UpdateProg { stage: "download".into(), transferred: 0, total: 0 });
        self.m.update_text = "正在下载更新包…".into();
        let be = self.be.clone();
        self.spawn(async move { Done::UpdateInstalled(be.install_app_update(APP_VERSION.into()).await) });
    }

    // ------------------------------------------------------------ sessions

    pub fn open_saved(&mut self, s: &SavedSession, accept_unknown: bool) {
        self.open_saved_into(s, accept_unknown, None);
    }

    pub fn reconnect_tab(&mut self, tab_id: &str, s: &SavedSession, accept_unknown: bool) {
        self.open_saved_into(s, accept_unknown, Some(tab_id.to_owned()));
    }

    fn open_saved_into(&mut self, s: &SavedSession, accept_unknown: bool, reconnect_tab: Option<String>) {
        self.m.inspected_id = Some(s.id.clone());
        if self.m.connecting_ids.contains(&s.id) {
            return;
        }
        self.m.connecting_ids.insert(s.id.clone());
        self.m.err.clear();
        self.connect_gen += 1;
        let gen = self.connect_gen;
        if let Some(ref tid) = reconnect_tab {
            self.m.active = Some(tid.clone());
            self.m.side = Side::Term;
            self.m.cluster_overview = false;
            if let Some(t) = self.m.tab_mut(tid) {
                t.closed = Some("正在重新连接…".into());
            }
        } else {
            self.page_load_gen += 1;
            let load_gen = self.page_load_gen;
            self.m.page_load = true;
            self.connect_load_gen.insert(gen, load_gen);
        }
        self.connects.insert(gen, ConnectCtx::Saved { session: s.clone(), reconnect_tab });
        let be = self.be.clone();
        let id = s.id.clone();
        self.spawn(async move {
            let r = be.connect_saved(id, 120, 32, accept_unknown).await;
            Done::Connected { gen, result: r }
        });
    }

    /// Retry the connection that was stopped at the host-key prompt, trusting the key.
    pub fn retry_host_prompt(&mut self) {
        let Some(p) = self.m.host_prompt.take() else { return };
        if let Some(s) = self.m.session(&p.saved_id).cloned() {
            self.open_saved_into(&s, true, p.reconnect_tab);
        }
    }

    fn on_connected(&mut self, gen: u64, ctx: ConnectCtx, r: Result<crate::backend::Connected, ConnectErr>) {
        if let Some(lg) = self.connect_load_gen.remove(&gen) {
            if lg == self.page_load_gen {
                self.m.page_load = false;
            }
        }
        match ctx {
            ConnectCtx::Saved { session: s, reconnect_tab } => {
                self.m.connecting_ids.remove(&s.id);
                match r {
                    Ok(c) => {
                        self.m.host_prompt = None;
                        if let Some(old_id) = reconnect_tab {
                            if let Some(t) = self.m.tab_mut(&old_id) {
                                t.id = c.session_id.clone();
                                t.closed = None;
                                t.frame = self.be.sessions.get(&c.session_id).ok().map(|s| s.frame());
                                t.term = Default::default();
                                t.sftp = Default::default();
                                t.ai = Default::default();
                                if self.m.active.as_deref() == Some(old_id.as_str()) {
                                    self.m.active = Some(c.session_id);
                                }
                                self.m.inspected_id = None;
                                self.m.side = Side::Term;
                                self.m.side_nonce += 1;
                                self.m.cluster_overview = false;
                                return;
                            }
                        }
                        let n = self.m.tabs.iter().filter(|t| t.saved_id.as_deref() == Some(s.id.as_str())).count() + 1;
                        let label = model::tab_label(&s.name, &s.notes, &s.host, n);
                        let info = Some(model::TabInfo::from_saved(&s));
                        self.push_tab(c.session_id, Some(s.id), label, info);
                    }
                    Err(ConnectErr::Host(h)) => {
                        self.m.host_prompt = Some(HostPrompt {
                            mismatch: h.mismatch,
                            host: if h.host.is_empty() { s.host.clone() } else { h.host },
                            port: if h.port == 0 { s.port } else { h.port },
                            fingerprint: h.fingerprint,
                            expected: h.expected,
                            saved_id: s.id.clone(),
                            reconnect_tab,
                        });
                    }
                    Err(ConnectErr::Other(e)) => {
                        if let Some(old_id) = reconnect_tab {
                            if let Some(t) = self.m.tab_mut(&old_id) {
                                t.closed = Some(format!("重连失败：{e}"));
                                return;
                            }
                        }
                        self.m.err = e;
                    }
                }
            }
            ConnectCtx::Quick { name, notes, host, username, port } => match r {
                Ok(c) => {
                    let label = model::tab_label(&name, &notes, &host, 1);
                    let info = Some(model::TabInfo { name, host, username, port, notes });
                    self.push_tab(c.session_id, None, label, info);
                    self.m.show_new = false;
                    self.m.draft = model::SessionDraft::empty();
                }
                Err(ConnectErr::Host(_)) => {}
                Err(ConnectErr::Other(e)) => self.m.err = e,
            },
        }
    }

    fn push_tab(&mut self, id: String, saved_id: Option<String>, label: String, info: Option<model::TabInfo>) {
        self.m.tabs.push(Tab { id: id.clone(), label, saved_id, info, frame: None, closed: None, term: Default::default(), sftp: Default::default(), ai: Default::default() });
        self.m.active = Some(id);
        self.m.inspected_id = None;
        self.m.side = Side::Term;
        self.m.cluster_overview = false;
    }

    pub fn open_new_session(&mut self, for_cluster: bool) {
        self.m.draft = model::SessionDraft::empty();
        if for_cluster {
            self.m.draft.in_ops = true;
        }
        self.m.editing_id = None;
        self.m.new_for_cluster = for_cluster;
        self.m.show_set = false;
        self.m.show_ai = false;
        self.m.show_about = false;
        self.m.keep_new = true;
        self.m.show_new = true;
        self.m.err.clear();
    }

    pub fn open_edit_session(&mut self, s: &SavedSession) {
        self.m.draft = model::draft_from_session(s);
        self.m.editing_id = Some(s.id.clone());
        self.m.new_for_cluster = false;
        self.m.keep_new = true;
        self.m.show_new = true;
        self.m.ctx = None;
        self.m.err.clear();
    }

    pub fn toggle_session_conn(&mut self, id: &str) {
        let live: Vec<String> = self.m.tabs.iter().filter(|t| t.saved_id.as_deref() == Some(id) && t.closed.is_none()).map(|t| t.id.clone()).collect();
        if !live.is_empty() {
            self.disconnect_tabs(&live, "会话已断开连接");
            return;
        }
        let Some(s) = self.m.session(id).cloned() else { return };
        // Prefer the currently active tab if it belongs to this session and is disconnected;
        // otherwise pick the most recent disconnected tab for this session to reconnect in place.
        let active_disconnected = self
            .m
            .current_id()
            .and_then(|cid| self.m.tab(cid))
            .filter(|t| t.saved_id.as_deref() == Some(id) && t.closed.is_some())
            .map(|t| t.id.clone());
        let target = active_disconnected.or_else(|| {
            self.m
                .tabs
                .iter()
                .rev()
                .find(|t| t.saved_id.as_deref() == Some(id) && t.closed.is_some())
                .map(|t| t.id.clone())
        });
        if let Some(tab_id) = target {
            self.reconnect_tab(&tab_id, &s, false);
        } else {
            self.open_saved(&s, false);
        }
    }

    pub fn disconnect_tabs(&mut self, ids: &[String], reason: &str) {
        for id in ids {
            let _ = crate::ai::ai_cancel(&self.be, id.clone());
            let _ = self.be.disconnect(id);
            if let Some(t) = self.m.tab_mut(id) {
                t.closed = Some(reason.to_owned());
            }
        }
    }

    pub fn close_tabs(&mut self, ids: &[String]) {
        for id in ids {
            let _ = crate::ai::ai_cancel(&self.be, id.clone());
            let _ = self.be.disconnect(id);
        }
        self.m.close_tabs(ids);
    }

    // ------------------------------------------------------------ tree editing

    /// Nothing is asked: in the reference build `confirm()` is replaced by an asynchronous call
    /// whose answer the code never awaits, so destructive actions run at once.
    pub fn ask_confirm(&mut self, c: Confirm) {
        self.confirm = Some(c);
        self.confirm(true);
    }

    /// The user answered the `confirm()` dialog.
    #[allow(dead_code)]
    pub fn confirm(&mut self, yes: bool) {
        let Some(c) = self.confirm.take() else { return };
        if !yes {
            return;
        }
        match c {
            Confirm::DeleteSession(id) => {
                if self.be.delete_session(&id).is_ok() {
                    if let Ok(v) = self.be.list_sessions() {
                        self.m.sessions = v;
                    }
                }
                if self.m.inspected_id.as_deref() == Some(id.as_str()) {
                    self.m.inspected_id = None;
                }
            }
            Confirm::DeleteFolder(id) => {
                if self.be.delete_folder(&id).is_ok() {
                    self.refresh_tree_lists();
                }
            }
            Confirm::DeleteProject(id) => {
                let r = self.be.delete_project(&id).and_then(|_| {
                    let p = self.be.list_projects()?;
                    let n = self.be.list_project_nodes()?;
                    Ok((p, n))
                });
                if let Ok((p, n)) = r {
                    self.m.projects = p;
                    self.m.project_nodes = n;
                    if self.m.selected_project.as_deref() == Some(id.as_str()) {
                        self.m.selected_project = None;
                    }
                }
            }
        }
    }

    pub fn refresh_tree_lists(&mut self) {
        if let Ok(v) = self.be.list_folders() {
            self.m.folders = v;
        }
        if let Ok(v) = self.be.list_sessions() {
            self.m.sessions = v;
        }
    }

    pub fn add_folder(&mut self, parent: Option<&str>) {
        self.m.folder_name.clear();
        self.m.folder_dlg = Some(parent.map(|p| p.to_owned()));
        self.ui.focus = Some(Id::new("folder.name"));
    }

    pub fn submit_folder(&mut self) {
        let name = self.m.folder_name.trim().to_owned();
        let Some(parent) = self.m.folder_dlg.clone() else { return };
        if name.is_empty() {
            return;
        }
        let folders: Vec<Folder> = self.m.folders.iter().filter(|f| model::folder_kind(f) == self.m.workspace.kind()).cloned().collect();
        let refs: Vec<&Folder> = folders.iter().collect();
        let order = model::folder_children(&refs, parent.as_deref()).len() as i64;
        let f = Folder { id: uuid::Uuid::new_v4().to_string(), parent_id: parent.clone(), name, sort_order: order, kind: self.m.workspace.kind().into() };
        if self.be.upsert_folder(&f).is_ok() {
            if let Ok(v) = self.be.list_folders() {
                self.m.folders = v;
            }
            if let Some(p) = parent {
                self.m.expanded.insert(p, true);
            }
        }
        self.m.folder_dlg = None;
        self.m.folder_name.clear();
    }

    pub fn move_session(&mut self, session_id: &str, folder_id: Option<&str>) {
        let Some(mut s) = self.m.session(session_id).cloned() else { return };
        s.folder_id = folder_id.map(|f| f.to_owned());
        if self.be.upsert_session(&s, None, None).is_ok() {
            if let Ok(v) = self.be.list_sessions() {
                self.m.sessions = v;
            }
        }
        self.m.ctx = None;
    }

    pub fn begin_drag(&mut self, item: TreeDrag, label: String) {
        self.drag = Some((item, label));
        self.drag_moved = false;
    }

    /// Follows the pointer while a tree item is pressed; moves it when the button is released.
    /// Like `beginMove`: nothing happens unless the pointer moves 6px away from where it went
    /// down, so a plain click never moves anything.
    fn update_drag(&mut self, ui: &egui::Ui) {
        let Some((item, label)) = self.drag.clone() else { return };
        let (pos, down, origin) = ui.input(|i| (i.pointer.latest_pos(), i.pointer.primary_down(), i.pointer.press_origin()));
        let Some(pos) = pos else { return };
        let Some(origin) = origin else {
            self.drag = None;
            return;
        };
        if !self.drag_moved {
            if pos.distance(origin) < 6.0 {
                if !down {
                    self.drag = None;
                }
                return;
            }
            self.drag_moved = true;
            self.m.drag_id = Some(item.id.clone());
        }
        let target = crate::sidebar::hit_zone(&self.ui.tree_zones, pos, &item, &self.m.folders);
        self.m.drop_id = target.clone();
        self.m.ghost = Some((pos.x, pos.y, label));
        ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
        if !down {
            self.drag_moved = false;
            self.m.ghost = None;
            self.m.drag_id = None;
            self.m.drop_id = None;
            self.drag = None;
            self.m.skip_session_click = true;
            self.m.skip_folder_click = true;
            self.commit_move(&item, target.as_deref());
        }
    }

    fn commit_move(&mut self, item: &TreeDrag, target: Option<&str>) {
        let Some(target) = target else { return };
        match item.kind {
            DragKind::Session => {
                let folder_id = if target == "root" || target.starts_with("project:") { None } else { Some(target.to_owned()) };
                let Some(s) = self.m.session(&item.id) else { return };
                if s.folder_id == folder_id {
                    return;
                }
                self.move_session(&item.id, folder_id.as_deref());
                if let Some(f) = folder_id {
                    self.m.expanded.insert(f, true);
                }
            }
            DragKind::Project => {
                let folder_id = if target == "root" || target.starts_with("project:") { None } else { Some(target.to_owned()) };
                let Some(p) = self.m.project(&item.id) else { return };
                if p.folder_id == folder_id {
                    return;
                }
                let mut next = p.clone();
                next.folder_id = folder_id.clone();
                if self.be.upsert_project(&next).is_ok() {
                    if let Ok(v) = self.be.list_projects() {
                        self.m.projects = v;
                    }
                }
                if let Some(f) = folder_id {
                    self.m.expanded.insert(f, true);
                }
            }
            DragKind::Node => {
                let project_id = if target.starts_with("project:") { &target[8..] } else { target };
                if project_id.is_empty() || project_id == "root" {
                    return;
                }
                if item.extra.as_deref() == Some(project_id) {
                    return;
                }
                if let Some(from) = item.extra.clone() {
                    let _ = self.be.remove_project_node(&from, &item.id);
                }
                let n = self.m.project_nodes.iter().filter(|x| x.project_id == project_id).count() as i64;
                if self.be.add_project_node(project_id, &item.id, n).is_ok() {
                    if let Ok(v) = self.be.list_project_nodes() {
                        self.m.project_nodes = v;
                    }
                }
                self.m.expanded.insert(project_id.to_owned(), true);
            }
            DragKind::Folder => {
                let parent = if target == "root" || target.starts_with("project:") { None } else { Some(target.to_owned()) };
                self.move_folder(&item.id, parent.as_deref());
            }
        }
    }

    fn move_folder(&mut self, folder_id: &str, parent_id: Option<&str>) {
        if parent_id.map_or(false, |p| model::folder_is_self_or_descendant(&self.m.folders, folder_id, p)) {
            return;
        }
        let Some(f) = self.m.folders.iter().find(|x| x.id == folder_id).cloned() else { return };
        if f.parent_id.as_deref() == parent_id {
            return;
        }
        let refs: Vec<&Folder> = self.m.folders.iter().collect();
        let mut next = f.clone();
        next.parent_id = parent_id.map(|p| p.to_owned());
        next.sort_order = model::folder_children(&refs, parent_id).len() as i64;
        if self.be.upsert_folder(&next).is_ok() {
            if let Ok(v) = self.be.list_folders() {
                self.m.folders = v;
            }
        }
        if let Some(p) = parent_id {
            self.m.expanded.insert(p.to_owned(), true);
        }
    }

    // ------------------------------------------------------------ backend results

    fn pump(&mut self) {
        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                Msg::Frame { id, frame } => {
                    if let Some(t) = self.m.tab_mut(&id) {
                        t.frame = Some(frame);
                    }
                }
                Msg::Clipboard { text } => self.copy_to_clipboard(text),
                Msg::Closed { id, message } => {
                    if let Some(t) = self.m.tab_mut(&id) {
                        t.closed = Some(if message == "disconnected" {
                            "会话已断开连接".into()
                        } else if let Some(code) = message.strip_prefix("exit ") {
                            format!("会话已断开（退出码 {code}）")
                        } else {
                            format!("会话已断开：{message}")
                        });
                    }
                    let _ = self.be.disconnect(&id);
                }
                Msg::SftpProgress(p) => {
                    self.m.jobs.retain(|j| !(j.job_id == p.job_id && j.path == p.path));
                    if !p.session_id.is_empty() {
                        let sid = p.session_id.clone();
                        if let Some(t) = self.m.tab_mut(&sid) {
                            t.sftp.on_progress(&p);
                        }
                    }
                    self.m.jobs.push(p);
                    if self.m.jobs.len() > 80 {
                        let extra = self.m.jobs.len() - 80;
                        self.m.jobs.drain(..extra);
                    }
                }
                Msg::UpdateProgress(p) => self.on_update_progress(p),
                Msg::AiEvent { session_id, kind, role, text } => {
                    crate::ai_panel::on_event(self, &session_id, &kind, &role, &text);
                    self.on_ai_event(session_id, &kind, &role, text);
                }
                Msg::Done(d) => self.on_done(d),
            }
        }
    }

    fn on_done(&mut self, d: Done) {
        match d {
            Done::Vault(r) => {
                self.m.unlocking = false;
                match r {
                    Ok(()) => {
                        self.m.pw.clear();
                        self.m.pw2.clear();
                        self.load_app_data();
                        self.quiet_check_update();
                    }
                    Err(e) => self.m.err = e,
                }
            }
            Done::Connected { gen, result } => {
                if let Some(ctx) = self.connects.remove(&gen) {
                    self.on_connected(gen, ctx, result);
                }
            }
            Done::QuietUpdateInfo(r) => {
                if let Ok(mut info) = r {
                    if info.newer && !self.m.show_update {
                        info.notes = model::hide_update_urls(&info.notes);
                        self.m.update_text = format!("发现新版本 {}（当前 {}）。", info.latest, info.current);
                        self.m.update_info = Some(info);
                        self.m.show_update = true;
                    }
                }
            }
            Done::UpdateInfo(r) => match r {
                Ok(mut info) => {
                    info.notes = model::hide_update_urls(&info.notes);
                    if self.m.show_update && !self.m.update_busy {
                        let text = if info.newer { format!("发现新版本 {}（当前 {}）。", info.latest, info.current) } else { format!("当前已是最新版本 {}。", APP_VERSION) };
                        self.m.update_text = text;
                        self.m.update_info = Some(info);
                    }
                }
                Err(e) => {
                    if self.m.show_update && !self.m.update_busy {
                        self.m.update_info = None;
                        self.m.update_text = format!("当前版本 {APP_VERSION}。检查更新失败：{}", model::hide_update_urls(&e));
                    }
                }
            },
            Done::UpdateInstalled(r) => {
                if let Err(e) = r {
                    self.m.update_busy = false;
                    self.m.update_prog = None;
                    self.m.update_text = format!("更新失败：{}", model::hide_update_urls(&e));
                }
            }
            Done::Exit => self.exit = true,
            other => self.on_pane_done(other),
        }
    }

    fn on_update_progress(&mut self, p: UpdateProgress) {
        self.m.update_prog = Some(model::UpdateProg { stage: p.stage.clone(), transferred: p.transferred, total: p.total });
        if p.stage == "install" {
            self.m.update_text = "下载完成，正在安装，完成后会自动打开。".into();
        }
    }

    fn on_ai_event(&mut self, session_id: String, kind: &str, role: &str, text: String) {
        let _ = role;
        if kind != "danger" {
            return;
        }
        self.m.danger = Some((session_id, text.clone()));
        self.m.danger_cmd = text;
    }

    /// Results of the pages' and panes' own tasks; each module takes what is its own.
    fn on_pane_done(&mut self, d: Done) {
        if crate::session_form::on_done(self, &d) {
            return;
        }
        if crate::settings::on_done(self, &d) {
            return;
        }
        if crate::ai_settings::on_done(self, &d) {
            return;
        }
        if crate::cluster::on_done(self, &d) {
            return;
        }
        if crate::sftp::on_done(self, &d) {
            return;
        }
        if crate::monitor::on_done(self, &d) {
            return;
        }
        if crate::ai_panel::on_done(self, &d) {
            return;
        }
    }

    // ------------------------------------------------------------ frame

    fn global_input(&mut self, ui: &egui::Ui) {
        // Wheel distance the scroll containers share this frame.
        let mut wheel = 0.0;
        ui.input(|i| {
            for ev in &i.events {
                if let egui::Event::MouseWheel { unit, delta, .. } = ev {
                    wheel += match unit {
                        egui::MouseWheelUnit::Line => delta.y * crate::scroller::WHEEL_LINE,
                        egui::MouseWheelUnit::Point => delta.y,
                        egui::MouseWheelUnit::Page => delta.y * i.screen_rect().height(),
                    };
                }
            }
        });
        crate::scroller::reset_wheel(wheel);
        // A press anywhere closes the context menus, unless it is inside the menu itself.
        if self.m.ctx.is_some() || self.m.blank_ctx.is_some() {
            let close = ui.input(|i| {
                i.events.iter().any(|ev| match ev {
                    egui::Event::PointerButton { pressed: true, button: egui::PointerButton::Primary, pos, .. } => self.ui.menu_rect.map_or(true, |r| !r.contains(*pos)),
                    egui::Event::Key { pressed: true, key: egui::Key::Escape, .. } => true,
                    _ => false,
                })
            });
            if close {
                self.m.ctx = None;
                self.m.blank_ctx = None;
            }
        }
        self.update_drag(ui);
    }

    /// True when a full-body page overlay or modal covers the workspace below it.
    pub fn body_occluded(&self) -> bool {
        self.m.show_about
            || self.m.show_set
            || self.m.show_ai
            || self.m.show_new
            || self.m.page_load
            || self.modal_open()
    }

    /// True when a modal dialog covers the whole screen.
    pub fn modal_open(&self) -> bool {
        self.m.folder_dlg.is_some()
            || self.m.project_dlg
            || self.m.pick_node
            || self.m.host_prompt.is_some()
            || self.m.danger.is_some()
            || self.m.show_update
            || self.m.tabs.iter().any(|t| t.sftp.prompt.is_some() || t.sftp.conflict.is_some())
    }

    fn frame(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let screen = ctx.input(|i| i.screen_rect());
        self.ui.now = ctx.input(|i| i.time);
        self.ui.tip_want = None;
        let resize_dir = self.handle_window_resize(ui, screen);
        let th = self.theme();
        let pen = Pen::new(&ctx, ui.layer_id(), screen, th);
        pen.rect(screen, th.bg);
        let w = screen.width();
        crate::titlebar::draw(self, ui, &pen, screen.left(), screen.top(), w);
        let body = rect(screen.left(), screen.top() + 32.0, w, screen.height() - 32.0);
        match self.m.gate {
            Gate::Lock | Gate::Setup => {
                crate::scroller::set_wheel_blocked(self.body_occluded());
                crate::gate::draw(self, ui, &pen, body);
                crate::scroller::set_wheel_blocked(self.modal_open());
                if self.m.keep_about {
                    crate::about::draw(self, ui, &pen, body);
                }
                if self.m.page_load {
                    crate::gate::page_loading(self, ui, &pen, body);
                }
            }
            _ => {
                crate::scroller::set_wheel_blocked(self.body_occluded());
                // `.shell`: the sidebar and the main area side by side.
                let aside = rect(body.left(), body.top(), crate::sidebar::W, body.height());
                crate::sidebar::draw(self, ui, &pen, aside);
                let main = rect(aside.right(), body.top(), body.width() - crate::sidebar::W, body.height());
                let _ = crate::shell::draw(self, ui, &pen, main);
                // The page overlays (`.page-overlay` covers the app body, not the title bar), in
                // DOM order. A page is only drawn while it is kept mounted.
                crate::scroller::set_wheel_blocked(self.modal_open());
                if self.m.keep_about {
                    crate::about::draw(self, ui, &pen, body);
                }
                if self.m.keep_set && self.m.settings.is_some() {
                    crate::settings::draw(self, ui, &pen, body);
                }
                if self.m.keep_ai {
                    crate::ai_settings::draw(self, ui, &pen, body);
                }
                if self.m.keep_new {
                    crate::session_form::draw(self, ui, &pen, body);
                }
                if self.m.page_load {
                    crate::gate::page_loading(self, ui, &pen, body);
                }
            }
        }
        crate::scroller::set_wheel_blocked(false);
        crate::modal::draw(self, ui, &pen, screen);
        crate::overlay::draw(self, ui, &pen, screen);
        // `.danger-modal` has z-index 90 (above `.modal` 20, `.ctx` 40, and `.lite-toast` 80).
        crate::overlay::ghost(self, &pen);
        crate::overlay::tooltip(self, ui, &pen, screen);
        crate::toast::draw(self, ui, &pen, screen);
        crate::sftp::draw_modals(self, ui, &pen, screen);
        crate::modal::draw_danger(self, ui, &pen, screen);
        if self.drag_moved {
            // `body.tree-dragging * { cursor: grabbing !important; }`: applied last so hovered rows don't override.
            ctx.set_cursor_icon(egui::CursorIcon::Grabbing);
        } else if let Some(dir) = resize_dir {
            ctx.set_cursor_icon(resize_cursor(dir));
        }
    }

    /// Detects pointer hover/press on the 8 border/corner zones of the borderless window and
    /// invokes OS-native `ViewportCommand::BeginResize` so the window can be freely resized.
    fn handle_window_resize(&mut self, ui: &mut egui::Ui, screen: Rect) -> Option<egui::ResizeDirection> {
        if self.drag_moved {
            return None;
        }
        let maximized = ui.input(|i| i.viewport().maximized.unwrap_or(false));
        if maximized {
            return None;
        }
        let pos = ui.input(|i| i.pointer.hover_pos())?;
        let dir = window_resize_dir(screen, pos)?;
        let pressed = ui.input(|i| i.pointer.primary_pressed());
        if pressed {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::BeginResize(dir));
            // Consume the edge press so the titlebar or underlying widgets don't also act on it.
            ui.input_mut(|i| {
                i.events.retain(|ev| !matches!(ev, egui::Event::PointerButton { pressed: true, button: egui::PointerButton::Primary, .. }));
            });
        }
        Some(dir)
    }
}

pub(crate) fn window_resize_dir(screen: Rect, pos: egui::Pos2) -> Option<egui::ResizeDirection> {
    use egui::ResizeDirection::*;
    const EDGE: f32 = 6.0;
    const CORNER: f32 = 12.0;
    let dl = pos.x - screen.left();
    let dr = screen.right() - pos.x;
    let dt = pos.y - screen.top();
    let db = screen.bottom() - pos.y;
    if dl < 0.0 || dr < 0.0 || dt < 0.0 || db < 0.0 {
        return None;
    }
    let left = dl <= EDGE || (dl <= CORNER && (dt <= EDGE || db <= EDGE));
    let right = dr <= EDGE || (dr <= CORNER && (dt <= EDGE || db <= EDGE));
    let top = dt <= EDGE || (dt <= CORNER && (dl <= EDGE || dr <= EDGE));
    let bottom = db <= EDGE || (db <= CORNER && (dl <= EDGE || dr <= EDGE));
    match (left, right, top, bottom) {
        (true, _, true, _) => Some(NorthWest),
        (_, true, true, _) => Some(NorthEast),
        (true, _, _, true) => Some(SouthWest),
        (_, true, _, true) => Some(SouthEast),
        (true, _, _, _) => Some(West),
        (_, true, _, _) => Some(East),
        (_, _, true, _) => Some(North),
        (_, _, _, true) => Some(South),
        _ => None,
    }
}

fn resize_cursor(dir: egui::ResizeDirection) -> egui::CursorIcon {
    use egui::ResizeDirection::*;
    match dir {
        NorthWest | SouthEast => egui::CursorIcon::ResizeNwSe,
        NorthEast | SouthWest => egui::CursorIcon::ResizeNeSw,
        East | West => egui::CursorIcon::ResizeHorizontal,
        North | South => egui::CursorIcon::ResizeVertical,
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.anim = false;
        crate::edit::reset_caret();
        self.pump();
        egui::CentralPanel::default().frame(egui::Frame::NONE).show(ctx, |ui| {
            self.global_input(ui);
            self.frame(ui);
        });
        crate::text::end_frame(ctx);
        if let Some(d) = self.driver.as_mut() {
            d.step(ctx);
        }
        if self.exit {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        if self.anim {
            ctx.request_repaint();
        }
        if crate::edit::caret_animating() {
            ctx.request_repaint_after(std::time::Duration::from_millis(16));
        }
    }

    fn on_exit(&mut self, gl: Option<&eframe::glow::Context>) {
        if let Some(gl) = gl {
            crate::text::destroy_gl(&self.ctx, gl);
        }
    }
}
