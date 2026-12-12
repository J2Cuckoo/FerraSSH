//! The AI settings page overlay (port of `AiSettings.tsx`): the on/off switch, provider and model
//! combo, API key and base URL, editable danger-command list, JSON knowledge-base management and
//! its edit modal.

use std::cell::RefCell;

use eframe::egui::{Color32, CursorIcon, Id, Rect, Sense, Ui};
use ferra_core::ai::{self, AiProvider, AiSettings, KbDoc, KbSourceSummary};

use crate::app::App;
use crate::backend::Done;
use crate::col::Col;
use crate::form::{self, ComboOption, FieldKind, ScrollBox, ScrollState};
use crate::kit::{pos2, rect, Pen};
use crate::scroller;
use crate::theme;
use crate::widgets::Btn;

const SUBMIT: u8 = 1;
const CLOSE: u8 = 2;
const TAG_KB_IMPORT: u64 = 0x4149_0001;
const TAG_KB_TEMPLATE: u64 = 0x4149_0002;

const DISCLAIMER: &str = "本平台仅提供 AI 交互通道，不参与也不干预大模型生成内容的审核与判断。大模型输出的内容是否可执行，由用户自行核实并确认；用户因采纳、执行上述内容所产生的一切后果与法律责任，均由用户自行承担，平台不承担任何责任。";

#[derive(Clone)]
struct KbEditing {
    old_source: String,
    source: String,
    docs: Vec<KbDoc>,
}

#[derive(Clone)]
struct AiPageState {
    loaded: bool,
    providers: Vec<AiProvider>,
    cfg: AiSettings,
    danger_draft: String,
    sources: Vec<KbSourceSummary>,
    err: String,
    ok: String,
    editing: Option<KbEditing>,
    model_open: bool,
    danger_scroll: ScrollState,
    modal_scroll: ScrollState,
}

impl Default for AiPageState {
    fn default() -> Self {
        Self {
            loaded: false,
            providers: Vec::new(),
            cfg: AiSettings {
                enabled: false,
                provider: "deepseek".into(),
                model: "deepseek-v4-flash".into(),
                api_key: String::new(),
                base_url: "https://api.deepseek.com".into(),
                danger_commands: Vec::new(),
            },
            danger_draft: String::new(),
            sources: Vec::new(),
            err: String::new(),
            ok: String::new(),
            editing: None,
            model_open: false,
            danger_scroll: ScrollState::default(),
            modal_scroll: ScrollState::default(),
        }
    }
}

enum KbNotice {
    Ok { msg: String, reload: bool },
    Err(String),
}

thread_local! {
    static PENDING_KB: RefCell<Vec<KbNotice>> = const { RefCell::new(Vec::new()) };
}

fn state_key() -> Id {
    Id::new("page.ai.state")
}

/// Draws the AI settings page over the app body `r`; only while kept mounted and shown.
pub fn draw(app: &mut App, ui: &mut Ui, pen: &Pen, r: Rect) {
    if !app.m.keep_ai {
        ui.ctx().data_mut(|d| d.remove::<AiPageState>(state_key()));
        return;
    }
    if !app.m.show_ai {
        return;
    }
    let mut st: AiPageState = ui.ctx().data_mut(|d| d.get_temp(state_key()).unwrap_or_default());
    if !st.loaded {
        reload(app, &mut st);
        st.loaded = true;
    }
    // Deliver any file-dialog results produced by `on_done`.
    let notices: Vec<KbNotice> = PENDING_KB.with(|q| std::mem::take(&mut *q.borrow_mut()));
    for n in notices {
        match n {
            KbNotice::Ok { msg, reload: do_reload } => {
                st.ok = msg;
                st.err.clear();
                if do_reload {
                    reload_kb(app, &mut st);
                }
            }
            KbNotice::Err(e) => {
                st.err = e;
                st.ok.clear();
            }
        }
    }
    let act = form::page(ui, pen, r, "page.ai", |c| body(c, app, &mut st));
    if act & CLOSE != 0 {
        app.m.show_ai = false;
    } else if act & SUBMIT != 0 {
        let is_ollama = st.cfg.provider == "ollama";
        if st.cfg.enabled && is_ollama && st.cfg.base_url.is_empty() {
            app.ui.focus = Some(Id::new("ai.baseurl"));
        } else {
            persist(app, &mut st);
        }
    }
    if st.editing.is_some() {
        draw_kb_modal(app, ui, pen, &mut st);
    }
    ui.ctx().data_mut(|d| d.insert_temp(state_key(), st));
}

/// Backend results of this page; returns `true` when `d` was consumed.
pub fn on_done(app: &mut App, d: &Done) -> bool {
    match d {
        Done::Picked { tag, path } if *tag == TAG_KB_IMPORT => {
            if let Some(path) = path {
                let res = crate::ai::ai_kb_import(&app.be, path.to_string_lossy().into_owned());
                PENDING_KB.with(|q| {
                    q.borrow_mut().push(match res {
                        Ok(n) => KbNotice::Ok { msg: format!("已导入 {n} 条"), reload: true },
                        Err(e) => KbNotice::Err(e),
                    });
                });
            }
            true
        }
        Done::Picked { tag, path } if *tag == TAG_KB_TEMPLATE => {
            if let Some(path) = path {
                let res = crate::ai::ai_kb_save_template(path.to_string_lossy().into_owned());
                PENDING_KB.with(|q| {
                    q.borrow_mut().push(match res {
                        Ok(()) => KbNotice::Ok { msg: "模板已保存".into(), reload: false },
                        Err(e) => KbNotice::Err(e),
                    });
                });
            }
            true
        }
        _ => false,
    }
}

fn reload_kb(app: &App, st: &mut AiPageState) {
    match crate::ai::ai_kb_sources(&app.be) {
        Ok(list) => st.sources = list,
        Err(e) => st.err = e,
    }
}

fn reload(app: &App, st: &mut AiPageState) {
    st.providers = ai::providers();
    match (crate::ai::get_ai_settings(&app.be), crate::ai::ai_kb_sources(&app.be)) {
        (Ok(settings), Ok(kb)) => {
            let raw_provider = if settings.provider.is_empty() { "deepseek" } else { &settings.provider };
            let provider = if st.providers.iter().any(|x| x.id == raw_provider) { raw_provider } else { "deepseek" };
            let p = st.providers.iter().find(|x| x.id == provider);
            let mut model = if !settings.model.is_empty() {
                settings.model.clone()
            } else {
                p.and_then(|x| x.models.first()).map(|m| m.id.clone()).unwrap_or_default()
            };
            if provider == "deepseek" && (model == "deepseek-chat" || model == "deepseek-reasoner") {
                model = if model == "deepseek-reasoner" { "deepseek-v4-pro" } else { "deepseek-v4-flash" }.into();
            }
            if provider != raw_provider {
                if let Some(first) = p.and_then(|x| x.models.first()) {
                    model = first.id.clone();
                }
            }
            let base_url = if provider != raw_provider || settings.base_url.is_empty() {
                p.map(|x| x.base_url.clone()).unwrap_or_default()
            } else {
                settings.base_url.clone()
            };
            st.cfg = AiSettings {
                enabled: settings.enabled,
                provider: provider.to_owned(),
                model,
                api_key: settings.api_key,
                base_url,
                danger_commands: settings.danger_commands,
            };
            st.sources = kb;
        }
        (Err(e), _) | (_, Err(e)) => st.err = e,
    }
}

fn switch_provider(st: &mut AiPageState, id: &str) {
    let (model, base_url) = st
        .providers
        .iter()
        .find(|x| x.id == id)
        .map(|p| (p.models.first().map(|m| m.id.clone()).unwrap_or_default(), p.base_url.clone()))
        .unwrap_or_default();
    st.cfg.provider = id.to_owned();
    st.cfg.model = model;
    st.cfg.base_url = base_url;
    st.model_open = false;
    st.err.clear();
    st.ok.clear();
}

fn persist(app: &mut App, st: &mut AiPageState) {
    st.err.clear();
    st.ok.clear();
    let default_url = st.providers.iter().find(|p| p.id == st.cfg.provider).map(|p| p.base_url.as_str()).unwrap_or("");
    let trimmed = st.cfg.base_url.trim();
    let mut payload = st.cfg.clone();
    payload.base_url = if trimmed.is_empty() { default_url.to_owned() } else { trimmed.to_owned() };
    match crate::ai::save_ai_settings(&app.be, payload.clone()) {
        Ok(()) => {
            app.m.ai_on = payload.enabled;
            st.cfg = payload;
            st.ok = "已保存".into();
        }
        Err(e) => st.err = e,
    }
}

fn pick_json(app: &mut App, tag: u64, save: bool) {
    if let Some(path) = std::env::var_os("FERRASSH_PICK") {
        let path = std::path::PathBuf::from(path);
        app.spawn(async move { Done::Picked { tag, path: Some(path) } });
        return;
    }
    let dialog = rfd::AsyncFileDialog::new().add_filter("JSON", &["json"]);
    let picked: std::pin::Pin<Box<dyn std::future::Future<Output = Option<rfd::FileHandle>> + Send>> = if save {
        Box::pin(dialog.set_file_name("ferrassh-kb-template.json").save_file())
    } else {
        Box::pin(dialog.pick_file())
    };
    app.spawn(async move {
        let path = picked.await.map(|h| h.path().to_path_buf());
        Done::Picked { tag, path }
    });
}

// ---------------------------------------------------------------- page sections

fn body(c: &mut Col, app: &mut App, st: &mut AiPageState) -> u8 {
    let back = form::hero(c, "AI", "大模型平台、密钥与知识库", None);
    let mut act = 0;
    if c.draw && form::button(c, Id::new("ai.back"), back, &Btn::new("返回")) {
        act |= CLOSE;
    }
    act |= form::section(c, "ai.switch", |s| switch_section(s, st));
    act |= form::section(c, "ai.model", |s| model_section(s, app, st));
    act |= form::section(c, "ai.danger", |s| danger_section(s, app, st));
    act |= form::section(c, "ai.kb", |s| kb_section(s, app, st));
    if !st.err.is_empty() {
        form::error_box(c, &st.err);
    }
    if !st.ok.is_empty() {
        form::hint(c, &st.ok);
        c.space(12.0);
    }
    let rs = form::card_actions(c, &[false, true]);
    if c.draw {
        if form::button(c, Id::new("ai.submit"), rs[0], &Btn::new("保存").primary()) {
            act |= SUBMIT;
        }
        if form::button(c, Id::new("ai.close"), rs[1], &Btn::new("返回")) {
            act |= CLOSE;
        }
    }
    act
}

fn switch_section(s: &mut Col, st: &mut AiPageState) -> u8 {
    form::page_h2(s, "开关");
    let row = s.block(24.0);
    if s.draw {
        let pen = s.pen;
        let th = pen.th;
        let f14 = theme::sans(14.0);
        let ty = row.top() + (24.0 - theme::line_h(14.0)) / 2.0;
        pen.text("开启 AI 助手", f14, th.fg, pos2(row.left(), ty));
        let sw = rect(row.right() - 44.0, row.top(), 44.0, 24.0);
        let resp = s.ui_mut().interact(sw, Id::new("ai.enabled"), Sense::click());
        if resp.hovered() {
            s.ui().ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
        let on = st.cfg.enabled;
        let fill = if on { th.acc } else { th.bg3 };
        let border = if on || resp.hovered() { th.acc } else { th.line };
        pen.rbox(sw, 12.0, fill, Some(border));
        let kx = sw.left() + if on { 23.0 } else { 3.0 };
        pen.disk(pos2(kx + 9.0, sw.top() + 12.0), 9.0, 0.0, Color32::WHITE);
        if resp.clicked() {
            st.cfg.enabled = !st.cfg.enabled;
            st.err.clear();
            st.ok.clear();
        }
    }
    s.space(12.0);
    let f = theme::sans(13.0);
    // Blink rounds `13px * 1.65 = 21.45px` to `21.4375px` (3 lines = 64.3125px).
    let lh = 21.4375;
    let h = form::wrapped_height(DISCLAIMER, f, s.w, lh);
    let dr = s.block(h);
    if s.draw {
        form::paint_wrapped(s.pen, DISCLAIMER, f, s.pen.th.acc2, dr.min, s.w, lh);
    }
    0
}

fn model_section(s: &mut Col, app: &mut App, st: &mut AiPageState) -> u8 {
    form::page_h2(s, "模型");
    let mut act = 0;
    let row0 = s.block(theme::line_h(13.0) + 6.0 + form::SELECT_H);
    let w = (row0.width() - 16.0) / 2.0;
    let cell0 = rect(row0.left(), row0.top(), w, row0.height());
    let cell1 = rect(row0.left() + w + 16.0, row0.top(), w, row0.height());
    let r_prov = form::label_at(s, cell0, "平台", form::SELECT_H);
    let r_mod = form::label_at(s, cell1, "模型", form::FIELD_H);
    if s.draw {
        let prov_names: Vec<String> = st.providers.iter().map(|p| p.name.clone()).collect();
        let prov_idx = st.providers.iter().position(|p| p.id == st.cfg.provider).unwrap_or(0);
        if let Some(pick) = form::select(s, r_prov, Id::new("ai.provider"), &prov_names, prov_idx) {
            if let Some(id) = st.providers.get(pick).map(|p| p.id.clone()) {
                switch_provider(st, &id);
            }
        }
        let models = st.providers.iter().find(|p| p.id == st.cfg.provider).map(|p| p.models.as_slice()).unwrap_or(&[]);
        let selected_model = models.iter().find(|m| m.id == st.cfg.model);
        let mut model_text = selected_model.map(|m| m.name.clone()).unwrap_or_else(|| st.cfg.model.clone());
        let filtered: Vec<(String, String)> = if selected_model.is_some() {
            models.iter().map(|m| (m.id.clone(), m.name.clone())).collect()
        } else {
            let q = st.cfg.model.trim().to_lowercase();
            if q.is_empty() {
                models.iter().map(|m| (m.id.clone(), m.name.clone())).collect()
            } else {
                let hit: Vec<_> = models
                    .iter()
                    .filter(|m| m.id.to_lowercase().contains(&q) || m.name.to_lowercase().contains(&q))
                    .map(|m| (m.id.clone(), m.name.clone()))
                    .collect();
                if hit.is_empty() {
                    models.iter().map(|m| (m.id.clone(), m.name.clone())).collect()
                } else {
                    hit
                }
            }
        };
        let opts: Vec<ComboOption<'_>> = filtered.iter().map(|(id, name)| ComboOption { id, name }).collect();
        let mut open = st.model_open;
        let out = form::combo(s, app, r_mod, Id::new("ai.model"), &mut model_text, "选择或输入模型名", &mut open, &opts, &st.cfg.model);
        st.model_open = open;
        if let Some(id) = out.picked {
            st.cfg.model = id;
            st.err.clear();
            st.ok.clear();
        } else if out.changed {
            let next = models
                .iter()
                .find(|m| m.name == model_text)
                .or_else(|| models.iter().find(|m| m.id == model_text))
                .map(|m| m.id.clone())
                .unwrap_or(model_text);
            st.cfg.model = next;
            st.err.clear();
            st.ok.clear();
        }
        if out.enter {
            act |= SUBMIT;
        }
    }
    s.space(14.0);
    let r_key = s.label("API Key", form::FIELD_H);
    let is_ollama = st.cfg.provider == "ollama";
    if s.draw {
        let out = form::field(s, app, r_key, Id::new("ai.key"), &mut st.cfg.api_key, FieldKind::Password, if is_ollama { "Ollama 可不填" } else { "sk-…" });
        if out.changed {
            st.err.clear();
            st.ok.clear();
        }
        if out.enter {
            act |= SUBMIT;
        }
    }
    s.space(14.0);
    let r_url = s.label("接口地址", form::FIELD_H);
    if s.draw {
        let ph = st
            .providers
            .iter()
            .find(|p| p.id == st.cfg.provider)
            .map(|p| p.base_url.as_str())
            .filter(|u| !u.is_empty())
            .unwrap_or("https://…")
            .to_owned();
        let out = form::field(s, app, r_url, Id::new("ai.baseurl"), &mut st.cfg.base_url, FieldKind::Text, &ph);
        if out.changed {
            st.err.clear();
            st.ok.clear();
        }
        if out.enter {
            act |= SUBMIT;
        }
    }
    act
}

fn danger_section(s: &mut Col, app: &mut App, st: &mut AiPageState) -> u8 {
    form::page_h2(s, "危险命令");
    form::hint(s, "匹配到这些片段的命令不会直接执行，必须由你在中央弹窗中同意或拒绝。可增删。");
    s.space(12.0);
    let n = st.cfg.danger_commands.len();
    let content_h = if n == 0 { 0.0 } else { n as f32 * 28.0 + (n - 1) as f32 * 3.0 };
    let list_h = content_h.min(307.0);
    let lr = s.block(list_h);
    if s.draw && n > 0 {
        let pen = s.pen;
        let th = pen.th;
        let sc = ScrollBox::begin(&mut st.danger_scroll, Id::new("ai.danger.scroll"), lr, content_h);
        let row_w = sc.visible_w();
        let (mut lui, lpen, y0) = scroller::scrolled(s.ui_mut(), pen, lr, sc.offset(), "ai.danger.list");
        let mut remove = None;
        for (i, cmd) in st.cfg.danger_commands.iter().enumerate() {
            let rr = rect(lr.left(), y0 + i as f32 * 31.0, row_w, 28.0);
            if rr.bottom() < lr.top() || rr.top() > lr.bottom() {
                continue;
            }
            lpen.rbox(rr, 6.0, th.bg, None);
            let code_r = rect(rr.left() + 8.0, rr.top(), (row_w - 46.0).max(0.0), 28.0);
            let cpen = lpen.clip(code_r);
            // `code`: 12px mono, `line-height: 1` (12px), vertically centred in 28px.
            cpen.text(cmd, theme::mono(12.0), th.fg, pos2(rr.left() + 8.0, rr.top() + 8.0));
            let br = rect(rr.right() - 8.0 - 22.0, rr.top() + 3.0, 22.0, 22.0);
            if crate::widgets::button(&mut lui, &lpen, Id::new("ai.danger.del").with(i), br, &Btn::new("×")).clicked() {
                remove = Some(i);
            }
        }
        drop(lui);
        sc.end(s.ui(), pen);
        if let Some(i) = remove {
            st.cfg.danger_commands.remove(i);
            st.err.clear();
            st.ok.clear();
        }
    }
    s.space(12.0);
    // `.row`: `<input>` (16px `--fg`, padding 8px 10px, height 39) + `<button>新增</button>` (padding 6px 12px).
    let rr = s.block(39.0);
    if s.draw {
        let free = rr.width() - 10.0 - 22.0 - 26.0;
        let share = free / 2.0;
        let in_w = share + 22.0;
        let btn_w = share + 26.0;
        let ir = rect(rr.left(), rr.top(), in_w, 39.0);
        let br = rect(rr.left() + in_w + 10.0, rr.top(), btn_w, 39.0);
        let out = form::field_ex(s, app, ir, Id::new("ai.danger.in"), &mut st.danger_draft, FieldKind::Text, "例如 systemctl restart", theme::sans(16.0), s.pen.th.fg, 11.0);
        let clicked = form::button(s, Id::new("ai.danger.add"), br, &Btn::new("新增"));
        if clicked {
            let v = st.danger_draft.trim().to_owned();
            if !v.is_empty() && !st.cfg.danger_commands.contains(&v) {
                st.cfg.danger_commands.push(v);
                st.danger_draft.clear();
                st.err.clear();
                st.ok.clear();
            }
        }
        if out.enter {
            return SUBMIT;
        }
    }
    0
}

fn kb_section(s: &mut Col, app: &mut App, st: &mut AiPageState) -> u8 {
    form::page_h2(s, "知识库（JSON）");
    form::hint(s, "可上传多个 JSON。对话时会结合当前主机是内网还是公网，优先采用知识库内容。");
    s.space(12.0);
    let rs = s.button_row(35.0, &[true, true]);
    if s.draw {
        if form::button(s, Id::new("ai.kb.upload"), rs[0], &Btn::new("上传 JSON")) {
            pick_json(app, TAG_KB_IMPORT, false);
        }
        if form::button(s, Id::new("ai.kb.tpl"), rs[1], &Btn::new("下载模板")) {
            pick_json(app, TAG_KB_TEMPLATE, true);
        }
    }
    if st.sources.is_empty() {
        form::hint(s, "尚未上传知识库。可先下载模板，按 title / tags / content 填写后再上传。");
        s.space(12.0);
    } else {
        s.space(12.0);
        let mut edit_src = None;
        let mut del_src = None;
        for (i, src) in st.sources.iter().enumerate() {
            if i > 0 {
                s.space(8.0);
            }
            let sub = if src.titles.is_empty() {
                format!("{} 条", src.count)
            } else {
                format!("{} 条 · {}", src.count, src.titles.join("、"))
            };
            let f_b = theme::bold(14.0);
            let f_sm = theme::sans(12.0);
            let b_h = theme::line_h(14.0);
            let sm_lh = 12.0 * 1.45;
            let meta_w = (s.w - 24.0 - 12.0 - 122.0).max(0.0);
            let sm_h = form::wrapped_height(&sub, f_sm, meta_w, sm_lh);
            let li_h = 20.0 + (b_h + 4.0 + sm_h).max(35.0);
            let lr = s.block(li_h);
            if s.draw {
                let pen = s.pen;
                let th = pen.th;
                pen.rbox(lr, 8.0, th.bg, None);
                pen.text(&src.source, f_b, th.fg, pos2(lr.left() + 12.0, lr.top() + 10.0));
                form::paint_wrapped(pen, &sub, f_sm, th.muted, pos2(lr.left() + 12.0, lr.top() + 10.0 + b_h + 4.0), meta_w, sm_lh);
                let r_edit = rect(lr.right() - 12.0 - 122.0, lr.top() + 10.0, 58.0, 35.0);
                let r_del = rect(lr.right() - 12.0 - 58.0, lr.top() + 10.0, 58.0, 35.0);
                if form::button(s, Id::new("ai.kb.edit").with(i), r_edit, &Btn::new("修改")) {
                    edit_src = Some(src.source.clone());
                }
                if form::button(s, Id::new("ai.kb.del").with(i), r_del, &Btn::new("删除")) {
                    del_src = Some(src.source.clone());
                }
            }
        }
        if let Some(src) = edit_src {
            match crate::ai::ai_kb_list(&app.be, src.clone()) {
                Ok(mut docs) => {
                    if docs.is_empty() {
                        docs.push(KbDoc { id: String::new(), source: src.clone(), title: String::new(), body: String::new(), tags: String::new(), created_at: 0 });
                    }
                    st.editing = Some(KbEditing { old_source: src.clone(), source: src, docs });
                    st.modal_scroll = ScrollState::default();
                }
                Err(e) => st.err = e,
            }
        }
        if let Some(src) = del_src {
            match crate::ai::ai_kb_delete_source(&app.be, src) {
                Ok(()) => reload_kb(app, st),
                Err(e) => st.err = e,
            }
        }
    }
    0
}

// ---------------------------------------------------------------- KB edit modal

fn draw_kb_modal(app: &mut App, ui: &mut Ui, pen: &Pen, st: &mut AiPageState) {
    let screen = ui.ctx().screen_rect();
    let mpen = Pen::new(ui.ctx(), ui.layer_id(), screen, pen.th);
    mpen.rect(screen, crate::modal::BACKDROP);
    let back = ui.interact(screen, Id::new("ai.kb.modal"), Sense::click_and_drag());
    let width = 560.0;
    let max_h = (screen.height() * 0.9).floor();
    // Measure at the scrollbar-reduced width first; if it fits without a scrollbar, re-measure at full width.
    let probe_w = width - 58.0 - scroller::SCROLLBAR_W;
    let inner_h = {
        let mut c = Col::new(ui, &mpen, Id::new("ai.kb.col"), 0.0, 0.0, probe_w, 10.0, false);
        kb_modal_body(&mut c, app, st);
        c.height() + 56.0
    };
    let fits = inner_h + 2.0 <= max_h;
    let (content_h, card_h) = if fits {
        let mut c = Col::new(ui, &mpen, Id::new("ai.kb.col"), 0.0, 0.0, width - 58.0, 10.0, false);
        kb_modal_body(&mut c, app, st);
        let h = c.height() + 56.0;
        (h, (h + 2.0).min(max_h))
    } else {
        (inner_h, max_h)
    };
    let left = ((screen.width() - width) / 2.0).floor();
    let top = ((screen.height() - card_h) / 2.0).floor();
    let card = rect(left, top, width, card_h);
    mpen.rbox(card, 14.0, mpen.th.bg2, Some(mpen.th.line));
    ui.interact(card, Id::new("ai.kb.card"), Sense::click_and_drag());
    let inner = card.shrink(1.0);
    let mut ms = st.modal_scroll;
    let sc = ScrollBox::begin(&mut ms, Id::new("ai.kb.scroll"), inner, content_h);
    let col_w = (sc.visible_w() - 56.0).max(0.0);
    let (mut cui, cpen, y0) = scroller::scrolled(ui, &mpen, inner, sc.offset(), "ai.kb.inner");
    let act = {
        let mut c = Col::new(&mut cui, &cpen, Id::new("ai.kb.col"), inner.left() + 28.0, y0 + 28.0, col_w, 10.0, true);
        kb_modal_body(&mut c, app, st)
    };
    drop(cui);
    sc.end(ui, &mpen);
    st.modal_scroll = ms;
    if act & SUBMIT != 0 {
        if let Some(ed) = st.editing.clone() {
            match crate::ai::ai_kb_save(&app.be, ed.old_source, ed.source, ed.docs) {
                Ok(()) => {
                    st.editing = None;
                    st.ok = "知识库已更新".into();
                    st.err.clear();
                    reload_kb(app, st);
                }
                Err(e) => st.err = e,
            }
        }
    } else if (act & CLOSE != 0) || back.clicked() {
        st.editing = None;
    }
}

fn kb_modal_body(c: &mut Col, app: &mut App, st: &mut AiPageState) -> u8 {
    let Some(ed) = st.editing.as_mut() else { return 0 };
    let mut act = 0;
    c.h2("修改知识库");
    let r_name = c.label("名称", form::FIELD_H);
    if c.draw && form::field(c, app, r_name, Id::new("ai.kb.name"), &mut ed.source, FieldKind::Text, "").enter {
        act |= SUBMIT;
    }
    let mut del_idx = None;
    let entry_w = (c.w - 24.0).max(0.0);
    let pen = c.pen;
    for (i, d) in ed.docs.iter_mut().enumerate() {
        // `.kb-entry`: padding 12, gap 8, bg `--bg`, radius 8.
        let eh = {
            let mut e = Col::new(c.ui_mut(), pen, Id::new("ai.kb.e").with(i), 0.0, 0.0, entry_w, 8.0, false);
            e.label("标题", form::FIELD_H);
            e.label("标签", form::FIELD_H);
            e.label("内容", 72.0);
            e.block(35.0);
            e.height() + 24.0
        };
        let er = c.block(eh);
        if c.draw {
            pen.rbox(er, 8.0, pen.th.bg, None);
            let mut e = Col::new(c.ui_mut(), pen, Id::new("ai.kb.e").with(i), er.left() + 12.0, er.top() + 12.0, entry_w, 8.0, true);
            let rt = e.label("标题", form::FIELD_H);
            if form::field(&mut e, app, rt, Id::new("ai.kb.t").with(i), &mut d.title, FieldKind::Text, "").enter {
                act |= SUBMIT;
            }
            let rtag = e.label("标签", form::FIELD_H);
            if form::field(&mut e, app, rtag, Id::new("ai.kb.tag").with(i), &mut d.tags, FieldKind::Text, "nginx, proxy").enter {
                act |= SUBMIT;
            }
            let rbody = e.label("内容", 72.0);
            form::textarea(&mut e, app, rbody, Id::new("ai.kb.body").with(i), &mut d.body, "");
            let rdel = e.block(35.0);
            if form::button(&mut e, Id::new("ai.kb.edel").with(i), rdel, &Btn::new("删除此条")) {
                del_idx = Some(i);
            }
        }
    }
    if let Some(i) = del_idx {
        ed.docs.remove(i);
    }
    let r_add = c.block(35.0);
    if c.draw && form::button(c, Id::new("ai.kb.add"), r_add, &Btn::new("增加条目")) {
        let src = ed.source.clone();
        ed.docs.push(KbDoc { id: String::new(), source: src, title: String::new(), body: String::new(), tags: String::new(), created_at: 0 });
    }
    let rs = form::card_actions(c, &[false, true]);
    if c.draw {
        if form::button(c, Id::new("ai.kb.save"), rs[0], &Btn::new("保存").primary()) {
            act |= SUBMIT;
        }
        if form::button(c, Id::new("ai.kb.cancel"), rs[1], &Btn::new("取消")) {
            act |= CLOSE;
        }
    }
    act
}
