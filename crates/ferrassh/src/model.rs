//! Application state: what the React components kept in `useState`, plus the pure helpers
//! around it (tree walks, labels).

use std::collections::HashMap;

use ferra_core::store::{AppSettings, ClusterProject, Folder, ProjectNode, SavedKey, SavedSession};
use ferra_core::term::TermFrame;

use crate::backend::UpdateInfo;
use crate::sftp::SftpPane;
use crate::terminal::TermView;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Gate {
    Seal,
    Setup,
    Lock,
    App,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Workspace {
    Ops,
    Cluster,
}

impl Workspace {
    /// Value of the folder's `kind` column.
    pub fn kind(self) -> &'static str {
        match self {
            Workspace::Ops => "ops",
            Workspace::Cluster => "cluster",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Side {
    Term,
    Sftp,
    Monitor,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Profile {
    Modern,
    Compatible,
    Legacy,
}

impl Profile {
    pub fn id(self) -> &'static str {
        match self {
            Profile::Modern => "modern",
            Profile::Compatible => "compatible",
            Profile::Legacy => "legacy",
        }
    }

    pub fn from_id(id: &str) -> Profile {
        match id {
            "compatible" => Profile::Compatible,
            "legacy" => Profile::Legacy,
            _ => Profile::Modern,
        }
    }
}

/// Connection details displayed in the bottom-left info panel.
#[derive(Clone, Debug)]
pub struct TabInfo {
    pub name: String,
    pub host: String,
    pub username: String,
    pub port: u16,
    pub notes: String,
}

impl TabInfo {
    pub fn from_saved(s: &SavedSession) -> Self {
        Self {
            name: s.name.clone(),
            host: s.host.clone(),
            username: s.username.clone(),
            port: s.port,
            notes: s.notes.clone(),
        }
    }
}

/// A tab: one live session with its terminal frame and the panes' own state.
pub struct Tab {
    pub id: String,
    pub label: String,
    pub saved_id: Option<String>,
    pub info: Option<TabInfo>,
    pub frame: Option<TermFrame>,
    pub closed: Option<String>,
    pub term: TermView,
    pub sftp: SftpPane,
    pub ai: crate::ai_panel::AiPane,
}

#[derive(Clone, Debug)]
pub struct SessionDraft {
    pub name: String,
    pub host: String,
    /// Text of the `type=number` port field.
    pub port: String,
    pub username: String,
    pub password: String,
    pub passphrase: String,
    pub auth_method: String,
    pub key_id: String,
    pub jump_host_id: String,
    pub notes: String,
    pub folder_id: String,
    pub profile: Profile,
    pub local_echo: bool,
    pub in_ops: bool,
}

impl SessionDraft {
    pub fn empty() -> Self {
        Self {
            name: String::new(),
            host: String::new(),
            port: "22".into(),
            username: "root".into(),
            password: String::new(),
            passphrase: String::new(),
            auth_method: "password".into(),
            key_id: String::new(),
            jump_host_id: String::new(),
            notes: String::new(),
            folder_id: String::new(),
            profile: Profile::Modern,
            local_echo: false,
            in_ops: true,
        }
    }

    /// `Number(draft.port) || 22`.
    pub fn port_num(&self) -> u16 {
        self.port.trim().parse::<f64>().map_or(22.0, |v| if v == 0.0 { 22.0 } else { v }).max(0.0).min(65535.0) as u16
    }
}

pub fn draft_from_session(s: &SavedSession) -> SessionDraft {
    SessionDraft {
        name: s.name.clone(),
        host: s.host.clone(),
        port: s.port.to_string(),
        username: s.username.clone(),
        password: String::new(),
        passphrase: String::new(),
        auth_method: format!("{:?}", s.auth_method).to_lowercase(),
        key_id: s.key_id.clone().unwrap_or_default(),
        jump_host_id: s.jump_host_id.clone().unwrap_or_default(),
        notes: s.notes.clone(),
        folder_id: s.folder_id.clone().unwrap_or_default(),
        profile: match format!("{:?}", s.algs.profile).as_str() {
            "Compatible" => Profile::Compatible,
            "Legacy" => Profile::Legacy,
            _ => Profile::Modern,
        },
        local_echo: s.local_echo,
        in_ops: s.in_ops,
    }
}

/// The workspace a folder belongs to (`f.kind || "ops"`).
pub fn folder_kind(f: &Folder) -> &str {
    if f.kind.is_empty() {
        "ops"
    } else {
        &f.kind
    }
}

/// What the web UI asked with `confirm()`; shown as a dialog before anything is deleted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Confirm {
    DeleteSession(String),
    DeleteFolder(String),
    DeleteProject(String),
}

impl Confirm {
    pub fn message(&self) -> &'static str {
        match self {
            Confirm::DeleteSession(_) => "删除该会话配置？",
            Confirm::DeleteFolder(_) => "删除该分组？其中的会话会移到未分组，子分组会提到上一层。",
            Confirm::DeleteProject(_) => "删除该项目？节点连接不会从常规运维删除。",
        }
    }
}

/// A connection that failed on the server's host key: the UI asks the user before trusting it.
#[derive(Clone, Debug)]
pub struct HostPrompt {
    pub mismatch: bool,
    pub host: String,
    pub port: u16,
    pub fingerprint: String,
    pub expected: Option<String>,
    pub saved_id: String,
    pub reconnect_tab: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DragKind {
    Session,
    Folder,
    Project,
    Node,
}

/// What is being dragged in the session tree.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct TreeDrag {
    pub kind: DragKind,
    pub id: String,
    /// Node drags: the project the node comes from.
    pub extra: Option<String>,
}

#[derive(Clone, Debug)]
pub struct UpdateProg {
    pub stage: String,
    pub transferred: u64,
    pub total: u64,
}

/// Everything the React `App` component kept in state.
pub struct Model {
    pub gate: Gate,
    pub pw: String,
    pub pw2: String,
    pub err: String,
    pub sessions: Vec<SavedSession>,
    pub folders: Vec<Folder>,
    pub keys: Vec<SavedKey>,
    pub settings: Option<AppSettings>,
    pub tabs: Vec<Tab>,
    pub active: Option<String>,
    pub jobs: Vec<ferra_core::sftp::TransferProgress>,
    pub show_new: bool,
    pub keep_new: bool,
    pub editing_id: Option<String>,
    pub new_for_cluster: bool,
    pub workspace: Workspace,
    pub projects: Vec<ClusterProject>,
    pub project_nodes: Vec<ProjectNode>,
    pub selected_project: Option<String>,
    pub cluster_overview: bool,
    pub show_set: bool,
    pub show_ai: bool,
    pub show_about: bool,
    pub ai_on: bool,
    pub ai_dock_w: f32,
    pub show_update: bool,
    pub keep_set: bool,
    pub keep_ai: bool,
    pub keep_about: bool,
    pub update_text: String,
    pub update_info: Option<UpdateInfo>,
    pub update_busy: bool,
    pub update_prog: Option<UpdateProg>,
    pub host_prompt: Option<HostPrompt>,
    pub side: Side,
    pub side_nonce: u32,
    pub expanded: HashMap<String, bool>,
    pub drop_id: Option<String>,
    pub drag_id: Option<String>,
    /// `(x, y, label)` of the drag ghost.
    pub ghost: Option<(f32, f32, String)>,
    pub skip_folder_click: bool,
    pub skip_session_click: bool,
    pub connecting_ids: std::collections::HashSet<String>,
    pub inspected_id: Option<String>,
    /// `(parent id)`: the "new folder" dialog.
    pub folder_dlg: Option<Option<String>>,
    pub folder_name: String,
    pub project_dlg: bool,
    pub project_name: String,
    pub pick_node: bool,
    /// Session context menu at `(x, y)` for a session.
    pub ctx: Option<(f32, f32, String)>,
    /// Blank-area context menu at `(x, y)`.
    pub blank_ctx: Option<(f32, f32)>,
    /// `(session id, command)`: the AI asked to run a dangerous command.
    pub danger: Option<(String, String)>,
    pub danger_cmd: String,
    pub unlocking: bool,
    pub page_load: bool,
    pub draft: SessionDraft,
}

impl Model {
    pub fn new(gate: Gate) -> Self {
        Self {
            gate,
            pw: String::new(),
            pw2: String::new(),
            err: String::new(),
            sessions: Vec::new(),
            folders: Vec::new(),
            keys: Vec::new(),
            settings: None,
            tabs: Vec::new(),
            active: None,
            jobs: Vec::new(),
            show_new: false,
            keep_new: false,
            editing_id: None,
            new_for_cluster: false,
            workspace: Workspace::Ops,
            projects: Vec::new(),
            project_nodes: Vec::new(),
            selected_project: None,
            cluster_overview: true,
            show_set: false,
            show_ai: false,
            show_about: false,
            ai_on: false,
            ai_dock_w: 320.0,
            show_update: false,
            keep_set: false,
            keep_ai: false,
            keep_about: false,
            update_text: String::new(),
            update_info: None,
            update_busy: false,
            update_prog: None,
            host_prompt: None,
            side: Side::Term,
            side_nonce: 0,
            expanded: HashMap::new(),
            drop_id: None,
            drag_id: None,
            ghost: None,
            skip_folder_click: false,
            skip_session_click: false,
            connecting_ids: std::collections::HashSet::new(),
            inspected_id: None,
            folder_dlg: None,
            folder_name: String::new(),
            project_dlg: false,
            project_name: String::new(),
            pick_node: false,
            ctx: None,
            blank_ctx: None,
            danger: None,
            danger_cmd: String::new(),
            unlocking: false,
            page_load: false,
            draft: SessionDraft::empty(),
        }
    }

    /// The tab that is shown, if any.
    pub fn current_id(&self) -> Option<&str> {
        if self.workspace == Workspace::Cluster && self.cluster_overview {
            return None;
        }
        match &self.active {
            Some(a) if self.tabs.iter().any(|t| &t.id == a) => Some(a.as_str()),
            _ => self.tabs.first().map(|t| t.id.as_str()),
        }
    }

    pub fn tab(&self, id: &str) -> Option<&Tab> {
        self.tabs.iter().find(|t| t.id == id)
    }

    pub fn tab_mut(&mut self, id: &str) -> Option<&mut Tab> {
        self.tabs.iter_mut().find(|t| t.id == id)
    }

    /// Saved sessions of the session whose tab is live (not closed).
    pub fn live_ids(&self) -> std::collections::HashSet<String> {
        self.tabs.iter().filter(|t| t.saved_id.is_some() && t.closed.is_none()).filter_map(|t| t.saved_id.clone()).collect()
    }

    pub fn is_live(&self, saved: &str) -> bool {
        self.tabs.iter().any(|t| t.saved_id.as_deref() == Some(saved) && t.closed.is_none())
    }

    /// `liveMap`: saved session id → tab id.
    pub fn live_map(&self) -> HashMap<String, String> {
        self.tabs.iter().filter(|t| t.saved_id.is_some() && t.closed.is_none()).map(|t| (t.saved_id.clone().unwrap_or_default(), t.id.clone())).collect()
    }

    pub fn kind_folders(&self) -> Vec<&Folder> {
        self.folders.iter().filter(|f| folder_kind(f) == self.workspace.kind()).collect()
    }

    pub fn ops_sessions(&self) -> Vec<&SavedSession> {
        self.sessions.iter().filter(|s| s.in_ops).collect()
    }

    pub fn session(&self, id: &str) -> Option<&SavedSession> {
        self.sessions.iter().find(|s| s.id == id)
    }

    pub fn project(&self, id: &str) -> Option<&ClusterProject> {
        self.projects.iter().find(|p| p.id == id)
    }

    /// The inspected session shown in the sidebar's info panel (set by explicit sidebar click).
    pub fn inspected(&self) -> Option<&SavedSession> {
        let id = self.inspected_id.as_deref()?;
        if self.workspace == Workspace::Ops { self.ops_sessions().into_iter().find(|s| s.id == id) } else { self.session(id) }
    }

    /// Connection details for the bottom-left info panel: follows explicit sidebar clicks, and
    /// otherwise always shows the currently active terminal connection's info.
    pub fn displayed_session_info(&self) -> Option<TabInfo> {
        if let Some(s) = self.inspected() {
            return Some(TabInfo::from_saved(s));
        }
        let tab = self.current_id().and_then(|c| self.tab(c))?;
        if let Some(sid) = tab.saved_id.as_deref() {
            if let Some(s) = self.session(sid) {
                return Some(TabInfo::from_saved(s));
            }
        }
        tab.info.clone()
    }

    pub fn current_project(&self) -> Option<&ClusterProject> {
        self.selected_project.as_deref().and_then(|id| self.project(id))
    }

    /// Sessions that are nodes of the selected project.
    pub fn current_project_nodes(&self, id: &str) -> Vec<&SavedSession> {
        self.project_nodes.iter().filter(|n| n.project_id == id).filter_map(|n| self.session(&n.session_id)).collect()
    }

    /// Set of tab ids that were closed in `close_tabs`, to disconnect them afterwards.
    pub fn close_tabs(&mut self, ids: &[String]) -> Vec<String> {
        let current = self.current_id().map(|c| c.to_owned());
        let idx = current.as_deref().map_or(0, |c| self.tabs.iter().position(|t| t.id == c).unwrap_or(0));
        let was_current = current.as_deref().map_or(false, |c| ids.iter().any(|i| i == c));
        let remaining: Vec<Tab> = self.tabs.drain(..).filter(|t| !ids.iter().any(|i| *i == t.id)).collect();
        self.tabs = remaining;
        if was_current {
            self.active = self.tabs.get(idx.saturating_sub(1)).or_else(|| self.tabs.first()).map(|t| t.id.clone());
            self.inspected_id = None;
        }
        ids.to_vec()
    }
}

// ---------------------------------------------------------------- pure helpers

/// `a.name.localeCompare(b.name, "zh")` (the OS collator for Chinese).
pub fn zh_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    fn cmp(a: &str, b: &str) -> i32 {
        #[link(name = "kernel32")]
        extern "system" {
            fn CompareStringEx(name: *const u16, flags: u32, s1: *const u16, n1: i32, s2: *const u16, n2: i32, reserved: *mut core::ffi::c_void, lparam: isize) -> i32;
        }
        let wide = |s: &str| s.encode_utf16().collect::<Vec<u16>>();
        let (wa, wb) = (wide(a), wide(b));
        let loc: Vec<u16> = "zh-CN\0".encode_utf16().collect();
        // NORM_IGNORECASE is not set; SORT_STRINGSORT treats punctuation like a string compare.
        unsafe { CompareStringEx(loc.as_ptr(), 0x1000, wa.as_ptr(), wa.len() as i32, wb.as_ptr(), wb.len() as i32, std::ptr::null_mut(), 0) }
    }
    match cmp(a, b) {
        1 => std::cmp::Ordering::Less,
        2 => std::cmp::Ordering::Equal,
        _ => std::cmp::Ordering::Greater,
    }
}

/// Direct children of `parent` (`None` = roots: folders whose parent is missing), in order.
pub fn folder_children<'a>(folders: &[&'a Folder], parent: Option<&str>) -> Vec<&'a Folder> {
    let ids: std::collections::HashSet<&str> = folders.iter().map(|f| f.id.as_str()).collect();
    let mut out: Vec<&Folder> = folders
        .iter()
        .copied()
        .filter(|f| match parent {
            None => f.parent_id.as_deref().map_or(true, |p| !ids.contains(p)),
            Some(p) => f.parent_id.as_deref() == Some(p),
        })
        .collect();
    out.sort_by(|a, b| a.sort_order.cmp(&b.sort_order).then_with(|| zh_cmp(&a.name, &b.name)));
    out
}

/// Every folder in tree order with its depth.
pub fn walk_folders<'a>(folders: &[&'a Folder], parent: Option<&str>, depth: usize) -> Vec<(&'a Folder, usize)> {
    let mut out = Vec::new();
    for f in folder_children(folders, parent) {
        out.push((f, depth));
        out.extend(walk_folders(folders, Some(&f.id), depth + 1));
    }
    out
}

pub fn folder_is_self_or_descendant(folders: &[Folder], ancestor: &str, node: &str) -> bool {
    if ancestor == node {
        return true;
    }
    let mut seen = std::collections::HashSet::new();
    let mut cur = folders.iter().find(|f| f.id == node);
    while let Some(c) = cur.filter(|c| c.parent_id.is_some()) {
        if seen.contains(&c.id) {
            break;
        }
        let parent = c.parent_id.clone().unwrap_or_default();
        if parent == ancestor {
            return true;
        }
        seen.insert(c.id.clone());
        cur = folders.iter().find(|f| f.id == parent);
    }
    false
}

pub fn folder_path(folders: &[Folder], id: &str) -> String {
    let mut names = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut cur = folders.iter().find(|f| f.id == id);
    while let Some(c) = cur.filter(|c| !seen.contains(&c.id)) {
        seen.insert(c.id.clone());
        names.insert(0, c.name.as_str());
        cur = c.parent_id.as_deref().and_then(|p| folders.iter().find(|f| f.id == p));
    }
    names.join(" / ")
}

pub fn session_caption(s: &SavedSession) -> String {
    let notes = s.notes.trim();
    if !notes.is_empty() {
        notes.to_owned()
    } else {
        format!("{}@{}", s.username, s.host)
    }
}

/// Label of the tab label of a saved session (the `#n` suffix for siblings).
pub fn tab_label(name: &str, notes: &str, host: &str, count: usize) -> String {
    let name = if name.trim().is_empty() { host.trim() } else { name.trim() };
    let name = if name.is_empty() { "会话" } else { name };
    let remark: String = notes.trim().chars().take(7).collect();
    let base = if remark.is_empty() { name.to_owned() } else { format!("{name}@{remark}") };
    if count > 1 {
        format!("{base} #{count}")
    } else {
        base
    }
}

/// CSS `opacity` applied to a colour.
pub fn with_opacity(c: eframe::egui::Color32, op: f32) -> eframe::egui::Color32 {
    if op >= 1.0 {
        c
    } else {
        crate::theme::scaled(c, op)
    }
}

/// Removes URLs and squeezes blank space out of update notes.
pub fn hide_update_urls(s: &str) -> String {
    let lower = s.to_ascii_lowercase();
    let mut out = String::with_capacity(s.len());
    // Drop every http(s) URL together with the non-space text following it.
    let mut i = 0;
    while i < s.len() {
        if lower[i..].starts_with("http://") || lower[i..].starts_with("https://") {
            while let Some(c) = s[i..].chars().next() {
                if c.is_whitespace() {
                    break;
                }
                i += c.len_utf8();
            }
        } else {
            let n = s[i..].chars().next().map_or(1, |c| c.len_utf8());
            out.push_str(&s[i..i + n]);
            i += n;
        }
    }
    // Runs of two or more spaces/tabs become one space.
    let squeezed: String = out.split_inclusive(|c| c == '\n').map(|line| {
        let mut r = String::new();
        let mut spaces = 0;
        for c in line.chars() {
            if c == ' ' || c == '\t' {
                spaces += 1;
                if spaces == 1 {
                    r.push(' ');
                }
            } else {
                spaces = 0;
                r.push(c);
            }
        }
        r
    })
    .collect();
    let mut collapsed = String::with_capacity(squeezed.len());
    let mut newlines = 0;
    for c in squeezed.chars() {
        if c == '\n' {
            newlines += 1;
            if newlines <= 2 {
                collapsed.push(c);
            }
        } else {
            newlines = 0;
            collapsed.push(c);
        }
    }
    collapsed.trim().to_owned()
}

pub fn fmt_update_bytes(n: u64) -> String {
    if n < 1024 {
        return format!("{n} B");
    }
    if n < 1024 * 1024 {
        return format!("{:.1} KB", n as f64 / 1024.0);
    }
    format!("{:.1} MB", n as f64 / 1024.0 / 1024.0)
}
