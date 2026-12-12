//! The Settings page overlay (port of `Settings.tsx`): the look (themes, eye-care colours), the
//! terminal and transfer numbers, the vault (export / import) and the operation log.

use std::collections::HashMap;

use eframe::egui::{CursorIcon, Id, Rect, Sense, Ui};
use ferra_core::store::AppSettings;

use crate::app::App;
use crate::backend::Done;
use crate::col::Col;
use crate::form::{self, FieldKind};
use crate::kit::{pos2, rect, Pen};
use crate::text;
use crate::theme;
use crate::widgets::Btn;

const SUBMIT: u8 = 1;
const CLOSE: u8 = 2;
/// Tags of this page's tasks: the export dialog, the import dialog, the import itself.
const TAG_EXPORT: u64 = 0x5e5e_0001;
const TAG_IMPORT: u64 = 0x5e5e_0002;
const TAG_IMPORTED: u64 = 0x5e5e_0003;

/// `THEMES`: id, name, swatch colour.
const THEMES: [(&str, &str, u32); 4] = [
    ("ink", "深海墨青", 0x0b0f14),
    ("graphite", "石墨灰", 0x111111),
    ("navy", "夜空蓝", 0x070b16),
    ("pine", "松烟绿", 0x0a100c),
];
/// `EYE_CARE_FGS`: id, name, colour.
const EYE_CARE: [(&str, &str, u32); 5] = [
    ("default", "默认", 0xd6deeb),
    ("warm", "暖白", 0xe6d5b8),
    ("paper", "米黄", 0xdcc48a),
    ("amber", "琥珀", 0xc9ae62),
    ("leaf", "叶绿", 0xb4c882),
];
const DEFAULT_TERM_FG: &str = "#d6deeb";
/// The four number fields of `.settings-grid` in DOM order (row by row).
const TERM_FIELDS: [(&str, &str); 4] = [("字体大小", "font_size"), ("回滚行数", "scrollback"), ("并行传输", "parallel_transfers"), ("分块 (KiB)", "chunk_kib")];

/// Draws the page over the app body `r`; only while it is kept mounted and shown.
pub fn draw(app: &mut App, ui: &mut Ui, pen: &Pen, r: Rect) {
    if app.m.settings.is_none() || !app.m.keep_set || !app.m.show_set {
        return;
    }
    let act = form::page(ui, pen, r, "page.settings", |c| body(c, app));
    if act & CLOSE != 0 {
        app.m.show_set = false;
    } else if act & SUBMIT != 0 {
        app.submit_settings();
    }
}

/// Backend results of this page; returns `true` when `d` was consumed.
pub fn on_done(app: &mut App, d: &Done) -> bool {
    match d {
        Done::Picked { tag, path } if *tag == TAG_EXPORT => {
            if let Some(path) = path {
                let _g = app.rt.enter();
                app.be.clone().export_vault(path.to_string_lossy().into_owned());
            }
            true
        }
        Done::Picked { tag, path: Some(path) } if *tag == TAG_IMPORT => {
            let be = app.be.clone();
            let path = path.to_string_lossy().into_owned();
            app.spawn(async move { Done::SftpOp { tag: TAG_IMPORTED, result: be.import_vault(path).await } });
            true
        }
        Done::Picked { tag, path: None } if *tag == TAG_IMPORT => true,
        Done::SftpOp { tag, result } if *tag == TAG_IMPORTED => {
            // `onImported`: `loadApp`.
            if result.is_ok() {
                app.load_app_data();
            }
            true
        }
        _ => false,
    }
}

fn hex(color: u32) -> String {
    format!("#{color:06x}")
}

/// `String(number)` as the browser puts it into a number field.
fn number_text(v: f64) -> String {
    if v.fract() == 0.0 && v.abs() < 1e21 {
        format!("{v:.0}")
    } else {
        format!("{v}")
    }
}

/// `Number(text)`: 0 for an empty field, NaN for what is not a number.
fn js_number(s: &str) -> f64 {
    let t = s.trim();
    if t.is_empty() {
        return 0.0;
    }
    let (neg, body) = match t.strip_prefix('-') {
        Some(r) => (true, r),
        None => (false, t.strip_prefix('+').unwrap_or(t)),
    };
    let v = if let Some(h) = body.strip_prefix("0x").or_else(|| body.strip_prefix("0X")) {
        u64::from_str_radix(h, 16).ok().map(|n| n as f64)
    } else {
        body.parse::<f64>().ok()
    };
    v.map(|v| if neg { -v } else { v }).unwrap_or(f64::NAN)
}

fn field_value(st: &AppSettings, key: &str) -> f64 {
    match key {
        "font_size" => st.font_size as f64,
        "scrollback" => st.scrollback as f64,
        "parallel_transfers" => st.parallel_transfers as f64,
        "chunk_kib" => st.chunk_kib as f64,
        _ => f64::from(st.log_retain_days),
    }
}

fn set_field(st: &mut AppSettings, key: &str, v: f64) {
    match key {
        "font_size" => st.font_size = v as f32,
        "scrollback" => st.scrollback = v as u32,
        "parallel_transfers" => st.parallel_transfers = v as u32,
        "chunk_kib" => st.chunk_kib = v as u32,
        _ => st.log_retain_days = v as u32,
    }
}

/// The header with the "返回" button, the five cards and the button row.
fn body(c: &mut Col, app: &mut App) -> u8 {
    let back = form::hero(c, "设置", "外观、终端与本机保险库", None);
    let mut act = 0;
    if c.draw && form::button(c, Id::new("set.back"), back, &Btn::new("返回")) {
        act |= CLOSE;
    }
    act |= form::section(c, "set.look", |s| look(s, app));
    act |= form::section(c, "set.eye", |s| eye(s, app));
    act |= form::section(c, "set.term", |s| terminal(s, app));
    act |= form::section(c, "set.vault", |s| vault(s, app));
    act |= form::section(c, "set.log", |s| log(s, app));
    // `.row.card-actions`: a flex item of the column (`margin-top: 8px` on top of the gap).
    let rs = form::card_actions(c, &[false, true]);
    if c.draw {
        if form::button(c, Id::new("set.submit"), rs[0], &Btn::new("保存").primary()) {
            act |= SUBMIT;
        }
        if form::button(c, Id::new("set.close"), rs[1], &Btn::new("返回")) {
            act |= CLOSE;
        }
    }
    act
}

/// `persist`: the changed settings show at once and are saved.
fn persist(app: &mut App, change: impl FnOnce(&mut AppSettings)) {
    if let Some(next) = app.m.settings.as_mut() {
        change(next);
    }
    if let Some(next) = app.m.settings.clone() {
        let _ = app.be.save_settings(&next);
    }
}

/// A `.theme-swatch` / `.eye-swatch` box: 1px border (accent while hovered) and, when it is the
/// active one, the 2px accent outline one pixel outside the border box.
fn swatch(pen: &Pen, r: Rect, radius: f32, fill: eframe::egui::Color32, border: eframe::egui::Color32, hovered: bool, active: bool) {
    let border = if hovered { pen.th.acc } else { border };
    pen.rbox(r, radius, fill, Some(border));
    if active {
        pen.ring(r, radius, 3.0, 2.0, pen.th.acc);
    }
}

/// 外观: the four theme swatches.
fn look(s: &mut Col, app: &mut App) -> u8 {
    form::page_h2(s, "外观");
    let r = s.block(58.0);
    if !s.draw {
        return 0;
    }
    let pen = s.pen;
    let ui = s.ui_mut();
    let current = app.m.settings.as_ref().map(|x| x.theme.as_str()).filter(|t| !t.is_empty()).unwrap_or("ink");
    let w = (r.width() - 24.0) / 4.0;
    let mut pick = None;
    for (i, (id, name, color)) in THEMES.iter().enumerate() {
        let sr = rect(r.left() + i as f32 * (w + 8.0), r.top(), w, 58.0);
        let resp = ui.interact(sr, Id::new("set.theme").with(i), Sense::click());
        if resp.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
        if resp.clicked() {
            pick = Some(*id);
        }
        // `border: 1px solid rgba(255, 255, 255, 0.12)` over the swatch colour.
        swatch(pen, sr, 8.0, theme::rgb(*color), theme::straight(255, 255, 255, 31), resp.hovered(), *id == current);
        // 11px caption at the bottom left (`padding: 6px 8px`, `align-items: flex-end`).
        pen.text(name, theme::sans(11.0), theme::rgb(0xe8eef6), pos2(sr.left() + 9.0, sr.top() + 36.0));
    }
    if let Some(id) = pick {
        persist(app, |next| next.theme = id.to_owned());
    }
    0
}

/// 终端默认字体（护眼）: the hint and the five eye-care swatches.
fn eye(s: &mut Col, app: &mut App) -> u8 {
    form::page_h2(s, "终端默认字体（护眼）");
    form::hint(s, "只替换未着色的默认白字。ls、vim、htop 等程序输出的红/绿/黄等特殊颜色不会改变。");
    s.space(12.0);
    let f_prev = theme::mono_bold(18.0);
    let f_name = theme::sans(12.0);
    let prev_laid = text::layout(&text::shape("Aa 示例", f_prev), f_prev, text::Wrap::None, 0.04 * 18.0);
    let (prev_h, name_h) = (prev_laid.height(None), text::metrics(f_name).height());
    // `padding: 10px`, `gap: 8px`, the two lines.
    let h = 2.0 + 20.0 + prev_h + 8.0 + name_h;
    let r = s.block(h);
    if !s.draw {
        return 0;
    }
    let pen = s.pen;
    let ui = s.ui_mut();
    let current = app.m.settings.as_ref().map(|x| x.term_fg.to_lowercase()).filter(|t| !t.is_empty()).unwrap_or_else(|| DEFAULT_TERM_FG.to_owned());
    // `repeat(auto-fill, minmax(110px, 1fr))` with 8px gaps.
    let n = (((r.width() + 8.0) / 118.0).floor() as usize).max(1);
    let w = (r.width() - 8.0 * (n - 1) as f32) / n as f32;
    let mut pick = None;
    for (i, (id, name, color)) in EYE_CARE.iter().enumerate() {
        let _ = id;
        let sr = rect(r.left() + i as f32 * (w + 8.0), r.top(), w, h);
        let resp = ui.interact(sr, Id::new("set.eye").with(i), Sense::click());
        if resp.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
        if resp.clicked() {
            pick = Some(hex(*color));
        }
        swatch(pen, sr, 8.0, theme::rgb(0x0b0f14), pen.th.line, resp.hovered(), current == hex(*color));
        let at = pos2(sr.left() + 11.0, sr.top() + 11.0);
        // `.eye-preview`: mono, 18px, weight 650, letter-spacing 0.04em.
        pen.line("Aa 示例", f_prev, theme::rgb(*color), at, None, 0.04 * 18.0);
        pen.text(name, f_name, pen.th.muted, pos2(at.x, at.y + prev_h + 8.0));
    }
    if let Some(color) = pick {
        persist(app, |next| next.term_fg = color);
    }
    0
}

/// `<input type=number>` bound to one setting: the field keeps the text as typed (it may be
/// empty or incomplete); the setting gets `Number(text)`, or `fix` of it.
fn number(s: &mut Col, app: &mut App, r: Rect, id: Id, key: &'static str, fix: Option<fn(f64) -> f64>) -> form::FieldOut {
    if !s.draw {
        return form::FieldOut::default();
    }
    let value = app.m.settings.as_ref().map_or(0.0, |st| field_value(st, key));
    let tkey = Id::new("set.numtext");
    let mut texts: HashMap<&'static str, (String, f64)> = s.ui().ctx().data_mut(|d| d.get_temp(tkey).unwrap_or_default());
    let (text, last) = texts.entry(key).or_insert_with(|| (number_text(value), value));
    if *last != value {
        // The setting changed somewhere else: show it.
        *text = number_text(value);
        *last = value;
    }
    let before = text.clone();
    let out = form::field(s, app, r, id, text, FieldKind::Number, "");
    if *text != before {
        let n = js_number(text);
        let n = fix.map_or(n, |f| f(n));
        if let Some(st) = app.m.settings.as_mut() {
            if n.is_finite() {
                set_field(st, key, n);
            }
        }
        *last = app.m.settings.as_ref().map_or(value, |st| field_value(st, key));
    }
    s.ui().ctx().data_mut(|d| d.insert_temp(tkey, texts));
    out
}

/// 终端与传输: the `1fr 1fr` grid with four number fields (`gap: 14px 16px`).
fn terminal(s: &mut Col, app: &mut App) -> u8 {
    form::page_h2(s, "终端与传输");
    let mut act = 0;
    for (row_i, pair) in TERM_FIELDS.chunks(2).enumerate() {
        if row_i > 0 {
            s.space(14.0);
        }
        let row = s.block(theme::line_h(13.0) + 6.0 + form::FIELD_H);
        if !s.draw {
            continue;
        }
        let w = (row.width() - 16.0) / 2.0;
        for (col_i, (caption, key)) in pair.iter().enumerate() {
            let cell = rect(row.left() + col_i as f32 * (w + 16.0), row.top(), w, row.height());
            let fr = form::label_at(s, cell, caption, form::FIELD_H);
            act |= u8::from(number(s, app, fr, Id::new("set.num").with(row_i * 2 + col_i), key, None).enter) * SUBMIT;
        }
    }
    act
}

/// 保险库: the export and import buttons.
fn vault(s: &mut Col, app: &mut App) -> u8 {
    form::page_h2(s, "保险库");
    let rs = s.button_row(35.0, &[true, true]);
    if !s.draw {
        return 0;
    }
    let export = form::button(s, Id::new("set.export"), rs[0], &Btn::new("导出保险库"));
    let import = form::button(s, Id::new("set.import"), rs[1], &Btn::new("导入保险库"));
    if export {
        pick_file(app, TAG_EXPORT, true);
    }
    if import {
        pick_file(app, TAG_IMPORT, false);
    }
    0
}

/// `Math.max(1, Number(text) || 5)` of the log setting.
fn log_days(n: f64) -> f64 {
    let n = if n == 0.0 || n.is_nan() { 5.0 } else { n };
    n.max(1.0)
}

/// 操作日志: the hint and the number of days to keep.
fn log(s: &mut Col, app: &mut App) -> u8 {
    form::page_h2(s, "操作日志");
    form::hint(s, "日志按天写在安装目录 logs 文件夹，打开软件时会异步清掉过期文件。");
    s.space(12.0);
    let r = s.label("保留天数", form::FIELD_H);
    if !s.draw {
        return 0;
    }
    let value = app.m.settings.as_ref().map_or(5.0, |st| f64::from(st.log_retain_days));
    let tkey = Id::new("set.numtext");
    let mut texts: HashMap<&'static str, (String, f64)> = s.ui().ctx().data_mut(|d| d.get_temp(tkey).unwrap_or_default());
    let (text, last) = texts.entry("log_retain_days").or_insert_with(|| (number_text(value), value));
    if *last != value {
        *text = number_text(value);
        *last = value;
    }
    let before = text.clone();
    let out = form::field(s, app, r, Id::new("set.logdays"), text, FieldKind::Number, "");
    let mut act = u8::from(out.enter) * SUBMIT;
    if *text != before {
        let n = log_days(js_number(text));
        if let Some(st) = app.m.settings.as_mut() {
            st.log_retain_days = n as u32;
        }
        *last = app.m.settings.as_ref().map_or(5.0, |st| f64::from(st.log_retain_days));
    }
    s.ui().ctx().data_mut(|d| d.insert_temp(tkey, texts));
    act
}

/// The OS file dialog of a vault button (`save` with the default name, or `open`); its result
/// arrives as `Done::Picked`. `FERRASSH_PICK` names the file directly (used by the test driver).
fn pick_file(app: &mut App, tag: u64, save: bool) {
    if let Some(path) = std::env::var_os("FERRASSH_PICK") {
        let path = std::path::PathBuf::from(path);
        app.spawn(async move { Done::Picked { tag, path: Some(path) } });
        return;
    }
    let dialog = rfd::AsyncFileDialog::new().add_filter("Vault", &["bin"]);
    let picked: std::pin::Pin<Box<dyn std::future::Future<Output = Option<rfd::FileHandle>> + Send>> = if save {
        Box::pin(dialog.set_file_name("ferrassh-vault.bin").save_file())
    } else {
        Box::pin(dialog.pick_file())
    };
    app.spawn(async move {
        let path = picked.await.map(|h| h.path().to_path_buf());
        Done::Picked { tag, path }
    });
}

impl App {
    /// The form submits (保存 or Enter in a field): the settings are saved, then the page closes.
    pub fn submit_settings(&mut self) {
        let Some(settings) = self.m.settings.clone() else { return };
        if self.be.save_settings(&settings).is_ok() {
            self.m.show_set = false;
        }
    }
}
