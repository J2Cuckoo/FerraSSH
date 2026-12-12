//! Application backend: the operations the UI needs (the former Tauri commands), the tokio
//! runtime handle and the channel that carries frames, progress and results to the UI thread.

use std::path::PathBuf;
use std::sync::Arc;

use ferra_core::algs;
use ferra_core::session::{ConnectQuick, FrameSink, SessionManager};
use ferra_core::sftp::{self, RemoteEntry, SyncPlan, TransferOptions, TransferProgress};
use ferra_core::ssh::ConnectOpts;
use ferra_core::store::{
    AppSettings, AuthMethodKind, ClusterProject, Folder, ProjectNode, SavedKey, SavedSession, SessionSecret, Store,
};
use ferra_core::term::TermFrame;
use tokio::sync::mpsc::UnboundedSender;

use crate::update::{self, UpdateProgress};

/// Channel sender that wakes the egui event loop whenever a background task delivers a message.
#[derive(Clone)]
pub struct MsgTx {
    tx: UnboundedSender<Msg>,
    ctx: Arc<parking_lot::Mutex<Option<eframe::egui::Context>>>,
}

impl MsgTx {
    fn new(tx: UnboundedSender<Msg>) -> Self {
        Self { tx, ctx: Arc::new(parking_lot::Mutex::new(None)) }
    }

    pub fn set_ctx(&self, ctx: eframe::egui::Context) {
        *self.ctx.lock() = Some(ctx);
    }

    pub fn send(&self, msg: Msg) -> Result<(), tokio::sync::mpsc::error::SendError<Msg>> {
        let r = self.tx.send(msg);
        if let Some(ctx) = self.ctx.lock().as_ref() {
            ctx.request_repaint();
        }
        r
    }
}

pub struct AppState {
    pub store: Arc<Store>,
    pub sessions: Arc<SessionManager>,
    pub ai: Arc<crate::ai::AiHub>,
    pub tx: MsgTx,
}

/// Stand-in for the Tauri app handle: background tasks report through it.
#[derive(Clone)]
pub struct Emitter(pub MsgTx);

impl Emitter {
    pub fn emit_update(&self, progress: UpdateProgress) {
        let _ = self.0.send(Msg::UpdateProgress(progress));
    }
}

/// Everything the UI thread receives from the backend.
pub enum Msg {
    Frame { id: String, frame: TermFrame },
    Clipboard { text: String },
    Closed { id: String, message: String },
    SftpProgress(TransferProgress),
    UpdateProgress(UpdateProgress),
    AiEvent { session_id: String, kind: String, role: String, text: String },
    Done(Done),
}

/// Results of calls the UI awaits.
pub enum Done {
    Vault(Result<(), String>),
    ChangePassword(Result<(), String>),
    /// A connect finished; `gen` tells which request it belongs to.
    Connected { gen: u64, result: Result<Connected, ConnectErr> },
    Cwd { gen: u64, result: Result<String, String> },
    Metrics(Result<ferra_core::monitor::HostMetrics, String>),
    LoginHistory(Result<Vec<String>, String>),
    AuthLog(Result<Vec<String>, String>),
    SftpList { side: Side, gen: u64, result: Result<Vec<RemoteEntry>, String> },
    SftpStat { tag: u64, result: Result<PathStat, String> },
    SftpOp { tag: u64, result: Result<(), String> },
    Transfer { tag: u64, result: Result<u64, String> },
    Keys(Result<u32, String>),
    VaultIo(Result<(), String>),
    Sync(Result<(SyncPlan, u64), String>),
    UpdateInfo(Result<UpdateInfo, String>),
    QuietUpdateInfo(Result<UpdateInfo, String>),
    UpdateInstalled(Result<(), String>),
    AiPrepared { session_id: String, result: Result<String, String> },
    AiAsked(Result<(), String>),
    /// Result of `ai_ask` / `ai_cluster_ask` for one session.
    AiResult { session_id: String, result: Result<(), String> },
    ClipboardRead(Result<String, String>),
    /// Native file dialog finished: `None` when cancelled.
    Picked { tag: u64, path: Option<PathBuf> },
    /// Tagged monitor poll result (`monitor.rs`).
    Mon { tag: u64, kind: MonKind, result: Result<MonValue, String> },
    /// Tagged cluster-overview metrics poll result (`cluster.rs`).
    ClusterMon { gen: u64, session: String, result: Result<ferra_core::monitor::HostMetrics, String> },
    Exit,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum MonKind {
    Metrics,
    Login,
    Auth,
}

#[derive(Clone, Debug)]
pub enum MonValue {
    Metrics(ferra_core::monitor::HostMetrics),
    Lines(Vec<String>),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Side {
    Local,
    Remote,
}

#[derive(Clone, Debug)]
pub struct Connected {
    pub session_id: String,
    pub label: String,
    pub fingerprint: String,
}

/// Why a connection failed: either the server's host key is unknown or changed (the UI asks
/// before trusting it), or something else.
#[derive(Clone, Debug)]
pub enum ConnectErr {
    Host(HostKeyErr),
    Other(String),
}

#[derive(Clone, Debug)]
pub struct HostKeyErr {
    pub mismatch: bool,
    pub host: String,
    pub port: u16,
    pub fingerprint: String,
    pub expected: Option<String>,
}

/// Maps a core error the way `to_ui()` did for the web UI, but structured.
pub(crate) fn connect_err(e: ferra_core::Error) -> ConnectErr {
    match e {
        ferra_core::Error::UnknownHostKey { host, port, fingerprint } => ConnectErr::Host(HostKeyErr { mismatch: false, host, port, fingerprint, expected: None }),
        ferra_core::Error::HostKeyMismatch { host, port, expected, actual } => ConnectErr::Host(HostKeyErr { mismatch: true, host, port, fingerprint: actual, expected: Some(expected) }),
        other => ConnectErr::Other(map_err(other)),
    }
}

#[derive(Clone, Debug)]
pub struct PathStat {
    pub exists: bool,
    pub is_dir: bool,
    pub path: String,
    pub name: String,
    pub size: u64,
    pub mtime: u64,
}

#[derive(Clone, Debug)]
pub struct UpdateInfo {
    pub current: String,
    pub latest: String,
    pub newer: bool,
    pub notes: String,
}

struct GuiSink {
    tx: MsgTx,
}

impl FrameSink for GuiSink {
    fn on_frame(&self, session_id: &str, frame: TermFrame) {
        let _ = self.tx.send(Msg::Frame { id: session_id.into(), frame });
    }
    fn on_clipboard(&self, _session_id: &str, text: String) {
        let _ = self.tx.send(Msg::Clipboard { text });
    }
    fn on_closed(&self, session_id: &str, message: String) {
        let _ = self.tx.send(Msg::Closed { id: session_id.into(), message });
    }
}

pub(crate) fn map_err(e: ferra_core::Error) -> String {
    e.to_ui()
}

impl AppState {
    pub fn new(store: Arc<Store>) -> (Arc<Self>, tokio::sync::mpsc::UnboundedReceiver<Msg>) {
        let (raw_tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let tx = MsgTx::new(raw_tx);
        let sessions = Arc::new(SessionManager::new(store.clone()));
        let state = Arc::new(Self { store, sessions, ai: Arc::new(crate::ai::AiHub::new()), tx });
        (state, rx)
    }

    pub fn emitter(&self) -> Emitter {
        Emitter(self.tx.clone())
    }

    pub fn vault_status(&self) -> Result<(bool, bool), String> {
        Ok((self.store.is_initialized().map_err(map_err)?, self.store.is_unlocked()))
    }

    pub async fn vault_init(self: Arc<Self>, password: String) -> Result<(), String> {
        let store = self.store.clone();
        tokio::task::spawn_blocking(move || store.initialize(&password).map_err(map_err))
            .await
            .map_err(|e| e.to_string())?
    }

    pub async fn vault_unlock(self: Arc<Self>, password: String) -> Result<(), String> {
        let store = self.store.clone();
        tokio::task::spawn_blocking(move || store.unlock(&password).map_err(map_err))
            .await
            .map_err(|e| e.to_string())?
    }

    pub fn vault_lock(&self) -> Result<(), String> {
        self.store.lock();
        Ok(())
    }

    pub async fn vault_change_password(self: Arc<Self>, old: String, new: String) -> Result<(), String> {
        let store = self.store.clone();
        tokio::task::spawn_blocking(move || store.change_password(&old, &new).map_err(map_err))
            .await
            .map_err(|e| e.to_string())?
    }

    pub fn list_folders(&self) -> Result<Vec<Folder>, String> {
        self.store.list_folders().map_err(map_err)
    }

    pub fn upsert_folder(&self, folder: &Folder) -> Result<(), String> {
        self.store.upsert_folder(folder).map_err(map_err)
    }

    pub fn delete_folder(&self, id: &str) -> Result<(), String> {
        self.store.delete_folder(id).map_err(map_err)
    }

    pub fn list_sessions(&self) -> Result<Vec<SavedSession>, String> {
        self.store.list_sessions().map_err(map_err)
    }

    pub fn upsert_session(&self, session: &SavedSession, password: Option<String>, passphrase: Option<String>) -> Result<(), String> {
        let secret = if password.is_some() || passphrase.is_some() {
            Some(SessionSecret { password, passphrase, private_key_pem: None })
        } else {
            None
        };
        self.store.upsert_session(session, secret.as_ref()).map_err(map_err)
    }

    pub fn delete_session(&self, id: &str) -> Result<(), String> {
        ferra_core::oplog::write("human", "session-delete", id);
        self.store.delete_session(id).map_err(map_err)
    }

    pub fn list_projects(&self) -> Result<Vec<ClusterProject>, String> {
        self.store.list_projects().map_err(map_err)
    }

    pub fn upsert_project(&self, project: &ClusterProject) -> Result<(), String> {
        ferra_core::oplog::write("human", "project-save", &project.name);
        self.store.upsert_project(project).map_err(map_err)
    }

    pub fn delete_project(&self, id: &str) -> Result<(), String> {
        ferra_core::oplog::write("human", "project-delete", id);
        self.store.delete_project(id).map_err(map_err)
    }

    pub fn list_project_nodes(&self) -> Result<Vec<ProjectNode>, String> {
        self.store.list_project_nodes().map_err(map_err)
    }

    pub fn add_project_node(&self, project_id: &str, session_id: &str, sort_order: i64) -> Result<(), String> {
        ferra_core::oplog::write("human", "project-node-add", &format!("{project_id} {session_id}"));
        self.store.add_project_node(project_id, session_id, sort_order).map_err(map_err)
    }

    pub fn remove_project_node(&self, project_id: &str, session_id: &str) -> Result<(), String> {
        ferra_core::oplog::write("human", "project-node-remove", &format!("{project_id} {session_id}"));
        self.store.remove_project_node(project_id, session_id).map_err(map_err)
    }

    pub fn oplog_write(&self, actor: &str, action: &str, detail: &str) {
        ferra_core::oplog::write(actor, action, detail);
    }

    pub fn oplog_dir(&self) -> String {
        ferra_core::oplog::logs_dir_display()
    }

    pub async fn check_app_update(&self, current: String) -> Result<UpdateInfo, String> {
        let client = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(20))
            .build()
            .map_err(|e| e.to_string())?;
        let info = update::check_latest(&client, &current).await?;
        Ok(UpdateInfo { current: info.current, latest: info.latest, newer: info.newer, notes: info.notes })
    }

    pub async fn install_app_update(self: Arc<Self>, current: String) -> Result<(), String> {
        let client = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(20))
            .build()
            .map_err(|e| e.to_string())?;
        let info = update::check_latest(&client, &current).await?;
        if !info.newer {
            return Err("当前已是最新版本".into());
        }
        let path = update::download_installer(&self.emitter(), &info.url, &info.sha256).await?;
        update::launch_silent_install(&path)?;
        tokio::time::sleep(std::time::Duration::from_millis(400)).await;
        let _ = self.tx.send(Msg::Done(Done::Exit));
        Ok(())
    }

    pub fn list_keys(&self) -> Result<Vec<SavedKey>, String> {
        self.store.list_keys().map_err(map_err)
    }

    pub fn import_key(&self, name: &str, pem: &str) -> Result<SavedKey, String> {
        self.store.import_key(name, pem).map_err(map_err)
    }

    pub fn delete_key(&self, id: &str) -> Result<(), String> {
        self.store.delete_key(id).map_err(map_err)
    }

    pub fn export_keys(self: Arc<Self>, password: String, path: String) {
        std::thread::spawn(move || {
            let r = self.store.verify_password(&password).map_err(map_err).and_then(|_| {
                let blob = self.store.export_keys_bundle().map_err(map_err)?;
                std::fs::write(&path, blob).map_err(|e| e.to_string())
            });
            let _ = self.tx.send(Msg::Done(Done::VaultIo(r)));
        });
    }

    pub async fn import_keys(self: Arc<Self>, path: String) -> Result<u32, String> {
        tokio::task::spawn_blocking(move || self.store.import_keys_from_file(std::path::Path::new(&path)).map_err(map_err))
            .await
            .map_err(|e| e.to_string())?
    }

    pub fn generate_key(&self, name: &str) -> Result<SavedKey, String> {
        self.store.generate_ed25519(name).map_err(map_err)
    }

    pub fn settings(&self) -> Result<AppSettings, String> {
        self.store.settings().map_err(map_err)
    }

    pub fn save_settings(&self, settings: &AppSettings) -> Result<(), String> {
        self.store.save_settings(settings).map_err(map_err)
    }

    pub fn algorithm_catalog(&self) -> serde_json::Value {
        algs::catalog()
    }

    pub async fn connect_saved(&self, id: String, cols: u16, rows: u16, accept_unknown: bool) -> Result<Connected, ConnectErr> {
        let settings = self.store.settings().map_err(|e| ConnectErr::Other(map_err(e)))?;
        let sink: Arc<dyn FrameSink> = Arc::new(GuiSink { tx: self.tx.clone() });
        let (live, fingerprint) = self
            .sessions
            .connect_saved(&id, cols, rows, accept_unknown, sink, settings.scrollback as usize)
            .await
            .map_err(connect_err)?;
        ferra_core::oplog::write("human", "connect", &format!("saved={id} live={}", live.id));
        Ok(Connected { session_id: live.id, label: live.label, fingerprint })
    }

    pub async fn connect_quick(&self, req: ConnectQuick) -> Result<Connected, ConnectErr> {
        let settings = self.store.settings().map_err(|e| ConnectErr::Other(map_err(e)))?;
        let sink: Arc<dyn FrameSink> = Arc::new(GuiSink { tx: self.tx.clone() });
        let private_key_pem = if let Some(id) = req.key_id.as_deref() {
            Some(self.store.load_private_key(id).map_err(|e| ConnectErr::Other(map_err(e)))?)
        } else {
            req.private_key_pem.clone()
        };
        let auth = if req.use_agent {
            AuthMethodKind::Agent
        } else if private_key_pem.is_some() {
            AuthMethodKind::Key
        } else {
            AuthMethodKind::Password
        };
        let opts = ConnectOpts {
            host: req.host,
            port: req.port,
            username: req.username,
            auth,
            secret: SessionSecret { password: req.password, passphrase: req.passphrase, private_key_pem: private_key_pem.clone() },
            private_key_pem,
            algs: req.profile,
            expected_fingerprint: None,
            accept_unknown_host: req.accept_unknown_host,
            keepalive: 30,
            compression: false,
            jump: None,
        };
        let label = format!("{}@{}:{}", opts.username, opts.host, opts.port);
        let (live, fingerprint) = self
            .sessions
            .spawn_connected(
                opts,
                label,
                if req.term.is_empty() { settings.default_term.clone() } else { req.term },
                req.cols.max(2),
                req.rows.max(1),
                req.local_echo,
                settings.scrollback as usize,
                sink,
            )
            .await
            .map_err(connect_err)?;
        Ok(Connected { session_id: live.id, label: live.label, fingerprint })
    }

    pub fn term_write(&self, session_id: &str, data: Vec<u8>) -> Result<(), String> {
        if data.iter().any(|b| *b == 3) {
            self.ai.interrupt(session_id);
        }
        self.sessions.get(session_id).map_err(map_err)?.write_bytes(data).map_err(map_err)
    }

    pub fn term_write_text(&self, session_id: &str, text: String) -> Result<(), String> {
        if text.as_bytes().contains(&3) {
            self.ai.interrupt(session_id);
        }
        if text.contains('\n') || text.contains('\r') {
            ferra_core::oplog::write("human", "command", &format!("session={session_id} cmd={}", text.replace(['\r', '\n'], " ").trim()));
        }
        self.sessions.get(session_id).map_err(map_err)?.write_bytes(text.into_bytes()).map_err(map_err)
    }

    pub fn term_resize(&self, session_id: &str, cols: u16, rows: u16) -> Result<TermFrame, String> {
        self.sessions.get(session_id).map_err(map_err)?.resize(cols, rows).map_err(map_err)
    }

    pub fn term_scroll(&self, session_id: &str, delta: i32) -> Result<TermFrame, String> {
        Ok(self.sessions.get(session_id).map_err(map_err)?.scroll(delta))
    }

    pub fn term_scroll_to(&self, session_id: &str, offset: u32) -> Result<TermFrame, String> {
        Ok(self.sessions.get(session_id).map_err(map_err)?.scroll_to(offset))
    }

    /// Copies text between two grid points (history-relative lines).
    pub fn term_range_text(&self, session_id: &str, start_line: i32, start_col: u32, end_line: i32, end_col: u32) -> Result<String, String> {
        Ok(self.sessions.get(session_id).map_err(map_err)?.range_text(start_line, start_col, end_line, end_col))
    }

    pub fn term_frame(&self, session_id: &str) -> Result<TermFrame, String> {
        Ok(self.sessions.get(session_id).map_err(map_err)?.frame())
    }

    pub async fn term_cwd(&self, session_id: &str) -> Result<String, String> {
        let live = self.sessions.get(session_id).map_err(map_err)?;
        live.remote_cwd().await.map_err(map_err)
    }

    pub async fn host_monitor(&self, session_id: &str) -> Result<ferra_core::monitor::HostMetrics, String> {
        let live = self.sessions.get(session_id).map_err(map_err)?;
        live.host_metrics().await.map_err(map_err)
    }

    pub async fn host_login_history(&self, session_id: &str) -> Result<Vec<String>, String> {
        let live = self.sessions.get(session_id).map_err(map_err)?;
        live.host_login_history().await.map_err(map_err)
    }

    pub async fn host_auth_log(&self, session_id: &str) -> Result<Vec<String>, String> {
        let live = self.sessions.get(session_id).map_err(map_err)?;
        live.host_auth_log().await.map_err(map_err)
    }

    pub fn disconnect(&self, session_id: &str) -> Result<(), String> {
        self.ai.interrupt(session_id);
        if let Ok(live) = self.sessions.get(session_id) {
            let _ = live.write_bytes(vec![0x03]);
            live.close();
        }
        self.ai.forget(session_id);
        self.sessions.drop_live(session_id);
        Ok(())
    }

    /// Forwards transfer/delete progress to the UI thread (and the AI hub for uploads).
    fn progress_pump(&self, session_id: &str) -> tokio::sync::mpsc::UnboundedSender<TransferProgress> {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<TransferProgress>();
        let ui = self.tx.clone();
        let hub = self.ai.clone();
        let sid = session_id.to_string();
        tokio::spawn(async move {
            while let Some(mut p) = rx.recv().await {
                p.session_id = sid.clone();
                hub.note_transfer(&p);
                let _ = ui.send(Msg::SftpProgress(p));
            }
        });
        tx
    }

    fn transfer_options(&self) -> Result<TransferOptions, String> {
        let settings = self.store.settings().map_err(map_err)?;
        Ok(TransferOptions {
            resume: false,
            preserve_perms: settings.preserve_perms,
            follow_symlinks: settings.follow_symlinks,
            chunk_size: (settings.chunk_kib as usize) * 1024,
            parallel: settings.parallel_transfers as usize,
            overwrite: false,
        })
    }

    pub async fn sftp_list(&self, session_id: &str, path: &str) -> Result<Vec<RemoteEntry>, String> {
        let live = self.sessions.get(session_id).map_err(map_err)?;
        let sftp = live.ensure_sftp().await.map_err(map_err)?;
        sftp::list_dir(&sftp, path).await.map_err(map_err)
    }

    pub async fn sftp_stat(&self, session_id: &str, path: String) -> Result<PathStat, String> {
        let live = self.sessions.get(session_id).map_err(map_err)?;
        let sftp = live.ensure_sftp().await.map_err(map_err)?;
        let (exists, is_dir, size, mtime) = sftp::path_stat(&sftp, &path).await;
        let name = path.rsplit(['/', '\\']).next().unwrap_or(&path).to_string();
        Ok(PathStat { exists, is_dir, path, name, size, mtime })
    }

    pub fn local_stat(&self, path: String) -> Result<PathStat, String> {
        let p = PathBuf::from(&path);
        let name = p.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| path.clone());
        match std::fs::metadata(&p) {
            Ok(m) => Ok(PathStat {
                exists: true,
                is_dir: m.is_dir(),
                path,
                name,
                size: m.len(),
                mtime: m
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map(|d| d.as_secs())
                    .unwrap_or(0),
            }),
            Err(_) => Ok(PathStat { exists: false, is_dir: false, path, name, size: 0, mtime: 0 }),
        }
    }

    pub async fn sftp_mkdir(&self, session_id: &str, path: &str) -> Result<(), String> {
        let live = self.sessions.get(session_id).map_err(map_err)?;
        let sftp = live.ensure_sftp().await.map_err(map_err)?;
        sftp::mkdir_p(&sftp, path).await.map_err(map_err)
    }

    pub async fn sftp_create_file(&self, session_id: &str, path: &str) -> Result<(), String> {
        let live = self.sessions.get(session_id).map_err(map_err)?;
        let sftp = live.ensure_sftp().await.map_err(map_err)?;
        sftp::create_file(&sftp, path).await.map_err(map_err)
    }

    pub async fn sftp_remove(&self, session_id: &str, path: &str, recursive: bool) -> Result<(), String> {
        let live = self.sessions.get(session_id).map_err(map_err)?;
        let sftp = live.ensure_sftp().await.map_err(map_err)?;
        let job = uuid::Uuid::new_v4().to_string();
        let tx = self.progress_pump(session_id);
        sftp::remove_entry_progress(&sftp, path, recursive, &job, Some(tx))
            .await
            .map_err(map_err)
    }

    pub async fn sftp_rename(&self, session_id: &str, from: &str, to: &str) -> Result<(), String> {
        let live = self.sessions.get(session_id).map_err(map_err)?;
        let sftp = live.ensure_sftp().await.map_err(map_err)?;
        sftp::rename(&sftp, from, to).await.map_err(map_err)
    }

    pub async fn sftp_chmod(&self, session_id: &str, path: &str, mode: u32) -> Result<(), String> {
        let live = self.sessions.get(session_id).map_err(map_err)?;
        let sftp = live.ensure_sftp().await.map_err(map_err)?;
        sftp::chmod(&sftp, path, mode).await.map_err(map_err)
    }

    #[allow(dead_code)]
    pub async fn sftp_symlink(&self, session_id: &str, target: &str, link: &str) -> Result<(), String> {
        let live = self.sessions.get(session_id).map_err(map_err)?;
        let sftp = live.ensure_sftp().await.map_err(map_err)?;
        sftp::symlink(&sftp, target, link).await.map_err(map_err)
    }

    pub async fn sftp_transfer(
        &self,
        session_id: &str,
        local: &str,
        remote: &str,
        upload: bool,
        resume: bool,
        overwrite: bool,
    ) -> Result<u64, String> {
        ferra_core::oplog::write(
            "human",
            if upload { "sftp-upload" } else { "sftp-download" },
            &format!("session={session_id} local={local} remote={remote}"),
        );
        let live = self.sessions.get(session_id).map_err(map_err)?;
        let sftp = live.ensure_sftp().await.map_err(map_err)?;
        let mut opts = self.transfer_options()?;
        opts.resume = resume && !overwrite;
        opts.overwrite = overwrite;
        let tx = self.progress_pump(session_id);
        ferra_core::session::transfer_with_progress(sftp, PathBuf::from(local), remote.to_string(), upload, opts, tx)
            .await
            .map_err(map_err)
    }

    pub async fn sftp_sync_plan(&self, session_id: &str, local: &str, remote: &str, bidirectional: bool) -> Result<SyncPlan, String> {
        let live = self.sessions.get(session_id).map_err(map_err)?;
        let sftp = live.ensure_sftp().await.map_err(map_err)?;
        sftp::plan_sync(&sftp, PathBuf::from(local).as_path(), remote, bidirectional)
            .await
            .map_err(map_err)
    }

    pub async fn sftp_sync_apply(&self, session_id: &str, local: &str, remote: &str, plan: &SyncPlan) -> Result<u64, String> {
        let live = self.sessions.get(session_id).map_err(map_err)?;
        let sftp = live.ensure_sftp().await.map_err(map_err)?;
        let mut opts = self.transfer_options()?;
        opts.resume = true;
        opts.overwrite = true;
        let tx = self.progress_pump(session_id);
        sftp::apply_sync(&sftp, PathBuf::from(local).as_path(), remote, plan, &opts, "sync", Some(tx))
            .await
            .map_err(map_err)
    }

    pub fn list_local(&self, path: &str) -> Result<Vec<RemoteEntry>, String> {
        let path = if path.is_empty() || path == "/" || path == "." {
            dirs_next()
        } else {
            PathBuf::from(path)
        };
        let mut out = Vec::new();
        let rd = std::fs::read_dir(&path).map_err(|e| e.to_string())?;
        for e in rd.flatten() {
            let meta = e.metadata().ok();
            let is_dir = meta.as_ref().map(|m| m.is_dir()).unwrap_or(false);
            let is_symlink = meta.as_ref().map(|m| m.file_type().is_symlink()).unwrap_or(false);
            let size = meta.as_ref().map(|m| m.len()).unwrap_or(0);
            out.push(RemoteEntry {
                name: e.file_name().to_string_lossy().into(),
                path: e.path().to_string_lossy().into(),
                is_dir,
                is_symlink,
                size,
                mode: 0,
                mtime: meta
                    .and_then(|m| m.modified().ok())
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map(|d| d.as_secs())
                    .unwrap_or(0),
                longname: String::new(),
            });
        }
        out.sort_by(|a, b| b.is_dir.cmp(&a.is_dir).then(a.name.to_lowercase().cmp(&b.name.to_lowercase())));
        Ok(out)
    }

    pub fn mkdir_local(&self, path: &str) -> Result<(), String> {
        std::fs::create_dir_all(path).map_err(|e| e.to_string())
    }

    pub fn create_local_file(&self, path: &str) -> Result<(), String> {
        if let Some(parent) = std::path::Path::new(path).parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn remove_local(self: &Arc<Self>, path: &str, session_id: &str) -> Result<(), String> {
        let p = std::path::Path::new(path);
        let list = sftp::collect_local_delete(p).map_err(|e| e.to_string())?;
        let job = uuid::Uuid::new_v4().to_string();
        let total = list.len().max(1) as u64;
        let emit = |item: &str, n: u64, finished: bool, error: Option<String>| {
            let _ = self.tx.send(Msg::SftpProgress(sftp::TransferProgress {
                job_id: job.clone(),
                path: item.into(),
                transferred: n,
                total,
                direction: sftp::TransferDirection::Delete,
                finished,
                error,
                session_id: session_id.to_string(),
            }));
        };
        emit(path, 0, false, None);
        for (i, (item, is_dir)) in list.iter().enumerate() {
            let done = i as u64 + 1;
            let shown = item.to_string_lossy();
            let r = if *is_dir {
                std::fs::remove_dir(item)
            } else {
                std::fs::remove_file(item)
            };
            if let Err(e) = r {
                emit(&shown, done.saturating_sub(1), true, Some(e.to_string()));
                return Err(e.to_string());
            }
            emit(&shown, done, done >= total, None);
        }
        Ok(())
    }

    pub fn clipboard_write(&self, text: &str) -> Result<(), String> {
        arboard::Clipboard::new()
            .and_then(|mut c| c.set_text(text.to_owned()))
            .map_err(|e| e.to_string())
    }

    pub async fn clipboard_read(self: Arc<Self>) -> Result<String, String> {
        tokio::task::spawn_blocking(move || {
            arboard::Clipboard::new()
                .and_then(|mut c| c.get_text())
                .map_err(|e| e.to_string())
        })
        .await
        .map_err(|e| e.to_string())?
    }

    pub fn export_vault(self: Arc<Self>, path: String) {
        std::thread::spawn(move || {
            let r = self
                .store
                .export_vault_snapshot()
                .map_err(map_err)
                .and_then(|blob| std::fs::write(&path, blob).map_err(|e| e.to_string()));
            let _ = self.tx.send(Msg::Done(Done::VaultIo(r)));
        });
    }

    pub async fn import_vault(self: Arc<Self>, path: String) -> Result<(), String> {
        let blob = tokio::fs::read(&path).await.map_err(|e| e.to_string())?;
        let store = self.store.clone();
        tokio::task::spawn_blocking(move || store.import_vault_snapshot(&blob).map_err(map_err))
            .await
            .map_err(|e| e.to_string())?
    }

    pub fn device_seal_ok(&self) -> bool {
        crate::device_seal::verify_install_seal()
    }

    #[allow(dead_code)]
    pub async fn start_local_forward(&self, session_id: &str, bind: &str, dest_host: String, dest_port: u16) -> Result<(), String> {
        let live = self.sessions.get(session_id).map_err(map_err)?;
        let addr: std::net::SocketAddr = bind.parse().map_err(|e: std::net::AddrParseError| e.to_string())?;
        ferra_core::ssh::start_local_forward(live.handle(), addr, dest_host, dest_port)
            .await
            .map_err(map_err)
    }
}

pub fn dirs_next() -> PathBuf {
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}
