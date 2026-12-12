//! The session form page overlay (port of `SessionForm.tsx`): the new-session form, the
//! properties of a saved session and the new-cluster-node form, with what they do (`saveDraft`,
//! `quickConnect`).

use eframe::egui::{Id, Rect, Ui};
use ferra_core::algs::{AlgProfileKind, AlgSpec};
use ferra_core::store::{AuthMethodKind, SavedSession};

use crate::app::{App, ConnectCtx};
use crate::backend::Done;
use crate::col::Col;
use crate::form::{self, FieldKind};
use crate::kit::{rect, Pen};
use crate::model::{self, Profile, SessionDraft};
use crate::theme;
use crate::widgets::Btn;

const SUBMIT: u8 = 1;
const SAVE_ONLY: u8 = 2;
const QUICK: u8 = 4;
const CLOSE: u8 = 8;

/// Draws the page over the app body `r`; only while it is kept mounted and shown.
pub fn draw(app: &mut App, ui: &mut Ui, pen: &Pen, r: Rect) {
    if !app.m.keep_new || !app.m.show_new {
        return;
    }
    let act = form::page(ui, pen, r, "page.session", |c| body(c, app));
    let editing = app.m.editing_id.is_some();
    if act & CLOSE != 0 {
        close(app);
    } else if act & SUBMIT != 0 {
        if app.m.draft.host.is_empty() {
            app.ui.focus = Some(Id::new("sf.host"));
        } else {
            app.save_draft(!editing && !app.m.new_for_cluster);
        }
    } else if act & SAVE_ONLY != 0 {
        app.save_draft(false);
    } else if act & QUICK != 0 {
        app.quick_connect();
    }
}

/// Backend results of this page; returns `true` when `d` was consumed.
pub fn on_done(_app: &mut App, _d: &Done) -> bool {
    false
}

/// `onClose` of the form.
fn close(app: &mut App) {
    app.m.show_new = false;
    app.m.editing_id = None;
    app.m.new_for_cluster = false;
}

/// The header with the "返回" button and the card with the fields.
fn body(c: &mut Col, app: &mut App) -> u8 {
    let editing = app.m.editing_id.is_some();
    let title = if editing { "会话属性" } else if app.m.new_for_cluster { "新增节点" } else { "新建会话" };
    let back = form::hero(c, title, if editing { "修改该连接的全部信息" } else { "填写主机、认证与分组后保存" }, None);
    let mut act = 0;
    if c.draw && form::button(c, Id::new("sf.back"), back, &Btn::new("返回")) {
        act |= CLOSE;
    }
    act | form::section(c, "sf.section", |s| fields(s, app))
}

fn at(ids: &[String], value: &str) -> usize {
    ids.iter().position(|x| x == value).unwrap_or(0)
}

/// Edits one text of the draft through a field on `r`.
fn edit_field(c: &mut Col, app: &mut App, r: Rect, id: Id, slot: impl for<'d> Fn(&'d mut SessionDraft) -> &'d mut String, kind: FieldKind, placeholder: &'static str) -> form::FieldOut {
    let mut text = std::mem::take(slot(&mut app.m.draft));
    let out = form::field(c, app, r, id, &mut text, kind, placeholder);
    *slot(&mut app.m.draft) = text;
    out
}

/// A `label` laid out on `r` (the two labels of a `.row`): returns the field rect.
fn label_at(c: &mut Col, r: Rect, caption: &str, field_h: f32) -> Rect {
    if c.draw {
        c.pen.text(caption, theme::sans(13.0), c.pen.th.muted, r.min);
    }
    rect(r.left(), r.top() + theme::line_h(13.0) + 6.0, r.width(), field_h)
}

/// The fields of the card; returns what the user did at its bottom.
fn fields(s: &mut Col, app: &mut App) -> u8 {
    let editing = app.m.editing_id.is_some();
    form::page_h2(s, "连接");
    let mut act = 0;

    let r = s.label("名称", form::FIELD_H);
    act |= u8::from(edit_field(s, app, r, Id::new("sf.name"), |d| &mut d.name, FieldKind::Text, "主机名字").enter) * SUBMIT;
    let r = s.label("备注", form::FIELD_H);
    act |= u8::from(edit_field(s, app, r, Id::new("sf.notes"), |d| &mut d.notes, FieldKind::Text, "可选，用于标签和列表副标题").enter) * SUBMIT;

    // 分组: the folders of the workspace's kind, in tree order with "— " per level.
    let folders: Vec<&ferra_core::store::Folder> = app.m.folders.iter().filter(|f| model::folder_kind(f) == app.m.workspace.kind()).collect();
    let mut options = vec!["未分组".to_owned()];
    let mut ids = vec![String::new()];
    for (f, depth) in model::walk_folders(&folders, None, 0) {
        options.push(format!("{}{}", "— ".repeat(depth), f.name));
        ids.push(f.id.clone());
    }
    let r = s.label("分组", form::SELECT_H);
    if let Some(i) = form::select(s, r, Id::new("sf.folder"), &options, at(&ids, &app.m.draft.folder_id)) {
        app.m.draft.folder_id = ids[i].clone();
    }

    let r = s.label("主机", form::FIELD_H);
    act |= u8::from(edit_field(s, app, r, Id::new("sf.host"), |d| &mut d.host, FieldKind::Text, "").enter) * SUBMIT;

    // `.row`: 端口 and 用户 side by side (two 302px labels, 10px apart).
    let row = s.block(theme::line_h(13.0) + 6.0 + form::FIELD_H);
    let half = (row.width() - 10.0) / 2.0;
    let left = rect(row.left(), row.top(), half, row.height());
    let right = rect(row.left() + half + 10.0, row.top(), half, row.height());
    let r = label_at(s, left, "端口", form::FIELD_H);
    act |= u8::from(edit_field(s, app, r, Id::new("sf.port"), |d| &mut d.port, FieldKind::Number, "").enter) * SUBMIT;
    let r = label_at(s, right, "用户", form::FIELD_H);
    act |= u8::from(edit_field(s, app, r, Id::new("sf.username"), |d| &mut d.username, FieldKind::Text, "").enter) * SUBMIT;

    let auth_options = ["密码", "私钥", "Pageant / ssh-agent", "键盘交互"].map(String::from).to_vec();
    let auth_ids = ["password", "key", "agent", "keyboard"].map(String::from).to_vec();
    let r = s.label("认证方式", form::SELECT_H);
    if let Some(i) = form::select(s, r, Id::new("sf.auth"), &auth_options, at(&auth_ids, &app.m.draft.auth_method)) {
        app.m.draft.auth_method = auth_ids[i].clone();
    }

    let auth = app.m.draft.auth_method.clone();
    if auth == "password" || auth == "keyboard" {
        let r = s.label("密码", form::FIELD_H);
        act |= u8::from(edit_field(s, app, r, Id::new("sf.password"), |d| &mut d.password, FieldKind::Password, if editing { "留空则不修改已存密码" } else { "" }).enter) * SUBMIT;
    }
    if auth == "key" {
        let mut options = vec!["选择密钥…".to_owned()];
        let mut ids = vec![String::new()];
        for k in &app.m.keys {
            options.push(format!("{} · {}", k.name, k.fingerprint.chars().take(24).collect::<String>()));
            ids.push(k.id.clone());
        }
        let r = s.label("已保存密钥", form::SELECT_H);
        if let Some(i) = form::select(s, r, Id::new("sf.key"), &options, at(&ids, &app.m.draft.key_id)) {
            app.m.draft.key_id = ids[i].clone();
        }
        let r = s.label("密钥口令", form::FIELD_H);
        act |= u8::from(edit_field(s, app, r, Id::new("sf.passphrase"), |d| &mut d.passphrase, FieldKind::Password, "").enter) * SUBMIT;
    }
    if auth == "agent" {
        form::hint(s, "Windows 使用 Pageant；其他系统使用 SSH_AUTH_SOCK。");
        s.space(12.0);
    }

    let mut options = vec!["无".to_owned()];
    let mut ids = vec![String::new()];
    for s2 in app.m.sessions.iter().filter(|s| s.in_ops) {
        options.push(format!("{} ({})", s2.name, s2.host));
        ids.push(s2.id.clone());
    }
    let r = s.label("跳板机", form::SELECT_H);
    if let Some(i) = form::select(s, r, Id::new("sf.jump"), &options, at(&ids, &app.m.draft.jump_host_id)) {
        app.m.draft.jump_host_id = ids[i].clone();
    }

    let profiles = [Profile::Modern, Profile::Compatible, Profile::Legacy];
    let profile_options = ["现代（默认，禁用 3DES/SHA1）", "兼容（AES-CBC）", "老旧设备（3DES / hmac-sha1 / ssh-rsa）"].map(String::from).to_vec();
    let r = s.label("算法配置", form::SELECT_H);
    if let Some(i) = form::select(s, r, Id::new("sf.profile"), &profile_options, profiles.iter().position(|p| *p == app.m.draft.profile).unwrap_or(0)) {
        app.m.draft.profile = profiles[i];
    }

    if app.m.new_for_cluster {
        app.m.draft.in_ops = form::check_row(s, Id::new("sf.in_ops"), "同步到常规运维", app.m.draft.in_ops);
    }
    if !app.m.err.is_empty() {
        if app.m.new_for_cluster {
            s.space(8.0);
        }
        let err = app.m.err.clone();
        form::error_box(s, &err);
    }

    let bordered: &[bool] = if editing { &[false, true] } else { &[false, true, true, true] };
    let rs = form::card_actions(s, bordered);
    if s.draw {
        if form::button(s, Id::new("sf.submit"), rs[0], &Btn::new(if editing { "保存" } else { "保存并连接" }).primary()) {
            act |= SUBMIT;
        }
        let mut k = 1;
        if !editing {
            if form::button(s, Id::new("sf.save-only"), rs[k], &Btn::new("仅保存")) {
                act |= SAVE_ONLY;
            }
            k += 1;
            if form::button(s, Id::new("sf.quick"), rs[k], &Btn::new("快速连接")) {
                act |= QUICK;
            }
            k += 1;
        }
        if form::button(s, Id::new("sf.cancel"), rs[k], &Btn::new("取消")) {
            act |= CLOSE;
        }
    }
    act
}

fn none_if_empty(s: &str) -> Option<String> {
    if s.is_empty() {
        None
    } else {
        Some(s.to_owned())
    }
}

fn profile_spec(p: Profile) -> AlgSpec {
    AlgSpec {
        profile: match p {
            Profile::Modern => AlgProfileKind::Modern,
            Profile::Compatible => AlgProfileKind::Compatible,
            Profile::Legacy => AlgProfileKind::Legacy,
        },
        ..AlgSpec::default()
    }
}

/// `sessionFromDraft`.
fn session_from_draft(d: &SessionDraft, id: &str, sort_order: usize, existing: Option<&SavedSession>) -> SavedSession {
    let host = d.host.trim().to_owned();
    SavedSession {
        id: id.to_owned(),
        folder_id: none_if_empty(&d.folder_id),
        name: {
            let name = d.name.trim();
            if !name.is_empty() {
                name.to_owned()
            } else if !host.is_empty() {
                host.clone()
            } else {
                "会话".to_owned()
            }
        },
        host,
        port: d.port_num(),
        username: {
            let name = d.username.trim();
            if name.is_empty() {
                "root".to_owned()
            } else {
                name.to_owned()
            }
        },
        auth_method: match d.auth_method.as_str() {
            "key" => AuthMethodKind::Key,
            "agent" => AuthMethodKind::Agent,
            "keyboard" => AuthMethodKind::Keyboard,
            _ => AuthMethodKind::Password,
        },
        key_id: if d.auth_method == "key" { none_if_empty(&d.key_id) } else { None },
        jump_host_id: none_if_empty(&d.jump_host_id),
        algs: profile_spec(d.profile),
        local_echo: d.local_echo,
        keepalive: existing.map_or(30, |e| e.keepalive),
        compression: existing.map_or(false, |e| e.compression),
        term: existing.map(|e| e.term.clone()).filter(|t| !t.is_empty()).unwrap_or_else(|| "xterm-256color".to_owned()),
        notes: d.notes.clone(),
        sort_order: existing.map_or(sort_order as i64, |e| e.sort_order),
        updated_at: existing.map_or(0, |e| e.updated_at),
        has_secret: existing.map_or(true, |e| e.has_secret),
        in_ops: d.in_ops,
        sftp_local_path: existing.map_or_else(String::new, |e| e.sftp_local_path.clone()),
    }
}

impl App {
    /// `saveDraft(and_connect)`: stores the draft with its secrets (and adds it to the selected
    /// project for a new cluster node). The form closes unless it was a plain save of a new
    /// session; `and_connect` connects a new session right away.
    pub fn save_draft(&mut self, and_connect: bool) {
        self.m.err.clear();
        match self.store_draft() {
            Ok((session, was_edit, was_cluster)) => {
                self.m.draft = SessionDraft::empty();
                self.m.editing_id = None;
                self.m.new_for_cluster = false;
                if was_edit || was_cluster || and_connect {
                    self.m.show_new = false;
                }
                if and_connect && !was_edit && !was_cluster {
                    self.open_saved(&session, false);
                }
            }
            Err(e) => self.m.err = e.strip_prefix("Error:").unwrap_or(&e).trim().to_owned(),
        }
    }

    /// The storing half of `saveDraft`: `(session, was an edit, was a cluster node)`.
    fn store_draft(&mut self) -> Result<(SavedSession, bool, bool), String> {
        let was_edit = self.m.editing_id.is_some();
        let existing = self.m.editing_id.as_ref().and_then(|id| self.m.sessions.iter().find(|s| &s.id == id)).cloned();
        let id = self.m.editing_id.clone().unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        let mut session = session_from_draft(&self.m.draft, &id, self.m.sessions.len(), existing.as_ref());
        if self.m.new_for_cluster && !self.m.draft.in_ops {
            session.in_ops = false;
        }
        if let Some(term) = self.m.settings.as_ref().map(|s| s.default_term.clone()).filter(|t| !t.is_empty()) {
            session.term = existing.as_ref().map(|e| e.term.clone()).filter(|t| !t.is_empty()).unwrap_or(term);
        }
        let (password, passphrase) = (none_if_empty(&self.m.draft.password), none_if_empty(&self.m.draft.passphrase));
        self.be.upsert_session(&session, password, passphrase)?;
        ferra_core::oplog::write("human", if was_edit { "session-edit" } else { "session-create" }, &session.name);
        self.m.sessions = self.be.list_sessions()?;
        let was_cluster = self.m.new_for_cluster;
        if was_cluster {
            if let Some(project) = self.m.selected_project.clone() {
                let n = self.m.project_nodes.iter().filter(|x| x.project_id == project).count() as i64;
                self.be.add_project_node(&project, &session.id, n)?;
                self.m.project_nodes = self.be.list_project_nodes()?;
            }
        }
        Ok((session, was_edit, was_cluster))
    }

    /// `quickConnect`: connects with what the form holds, without saving anything.
    pub fn quick_connect(&mut self) {
        self.m.err.clear();
        self.page_load_gen += 1;
        self.m.page_load = true;
        let d = &self.m.draft;
        let term = self.m.settings.as_ref().map(|s| s.default_term.clone()).filter(|t| !t.is_empty()).unwrap_or_else(|| "xterm-256color".to_owned());
        let req = ferra_core::session::ConnectQuick {
            host: d.host.clone(),
            port: d.port_num(),
            username: d.username.clone(),
            password: none_if_empty(&d.password),
            passphrase: none_if_empty(&d.passphrase),
            private_key_pem: None,
            key_id: if d.auth_method == "key" { none_if_empty(&d.key_id) } else { None },
            use_agent: d.auth_method == "agent",
            profile: profile_spec(d.profile),
            accept_unknown_host: true,
            local_echo: d.local_echo,
            term,
            cols: 120,
            rows: 32,
        };
        let ctx = ConnectCtx::Quick {
            name: d.name.clone(),
            notes: d.notes.clone(),
            host: d.host.clone(),
            username: d.username.clone(),
            port: d.port_num(),
        };
        self.connect_gen += 1;
        let gen = self.connect_gen;
        self.connects.insert(gen, ctx);
        let be = self.be.clone();
        self.spawn(async move { Done::Connected { gen, result: be.connect_quick(req).await } });
    }
}
