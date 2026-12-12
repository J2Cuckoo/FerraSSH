//! The About page overlay (port of `About.tsx`): product, legal, publisher and environment
//! information in four cards, over the app body.

use eframe::egui::{Id, Rect, Sense, Ui};

use crate::app::{App, APP_VERSION};
use crate::col::Col;
use crate::form;
use crate::kit::{pos2, rect, Pen};
use crate::text::{self, Deco, Wrap};
use crate::theme;

const COMPANY: &str = "贵州力贤网络科技有限公司";
const PRODUCT: &str = "FerraSSH";
const HOMEPAGE: &str = "https://hyrubik.com/#/products/ferrassh";

/// Draws the page over the app body `r`. Only called while it is kept mounted (`keepAbout`).
pub fn draw(app: &mut App, ui: &mut Ui, pen: &Pen, r: Rect) {
    if !app.m.show_about {
        return;
    }
    let close = form::page(ui, pen, r, "page.about", |c| body(c));
    if close {
        // `closeAbout`.
        app.m.show_about = false;
    }
}

/// The local year (`new Date().getFullYear()`).
fn year() -> i32 {
    #[repr(C)]
    struct SystemTime {
        year: u16,
        month: u16,
        day_of_week: u16,
        day: u16,
        hour: u16,
        minute: u16,
        second: u16,
        millis: u16,
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GetLocalTime(t: *mut SystemTime);
    }
    let mut t = SystemTime { year: 0, month: 0, day_of_week: 0, day: 0, hour: 0, minute: 0, second: 0, millis: 0 };
    unsafe { GetLocalTime(&mut t) };
    t.year as i32
}

/// Opens `url` in the system browser (`eframe`'s `webbrowser` feature is off in `Cargo.toml`).
pub fn open_external(url: &str) {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        #[link(name = "shell32")]
        extern "system" {
            fn ShellExecuteW(
                hwnd: *mut core::ffi::c_void,
                lp_operation: *const u16,
                lp_file: *const u16,
                lp_parameters: *const u16,
                lp_directory: *const u16,
                n_show_cmd: i32,
            ) -> isize;
        }
        let op: Vec<u16> = "open\0".encode_utf16().collect();
        let file: Vec<u16> = std::ffi::OsStr::new(url).encode_wide().chain(std::iter::once(0)).collect();
        unsafe {
            ShellExecuteW(std::ptr::null_mut(), op.as_ptr(), file.as_ptr(), std::ptr::null(), std::ptr::null(), 1);
        }
    }
    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("open").arg(url).spawn();
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let _ = std::process::Command::new("xdg-open").arg(url).spawn();
    }
}

/// Returns `true` when the "返回" button was clicked.
fn body(c: &mut Col) -> bool {
    let ver_line = format!("v{APP_VERSION} · 构建 {}", env!("FERRA_BUILD_DATE"));
    let back = form::hero(c, PRODUCT, "原生 SSH / SFTP 工作站", Some(&ver_line));
    let mut close = false;
    if c.draw {
        let b = crate::widgets::button(c.ui(), c.pen, Id::new("about.back"), back, &crate::widgets::Btn::new("返回"));
        close |= b.clicked();
    }
    let year = year();
    let info: Vec<(&str, String)> = vec![
        ("软件名称", PRODUCT.to_owned()),
        ("软件作者", COMPANY.to_owned()),
        ("版本号", format!("v{APP_VERSION}")),
        ("构建日期", env!("FERRA_BUILD_DATE").to_owned()),
        ("产品形态", "主密码保护的本机 SSH / SFTP 工作站".to_owned()),
    ];
    let legal: Vec<(&str, String)> = vec![
        ("版权所有", format!("© {year} {COMPANY}")),
        ("许可证", "MIT License".to_owned()),
        ("声明", "本软件按现状提供，不附带任何明示或默示担保。凭据仅保存在本机加密库中，发行方不对远程主机、网络路径或第三方服务承担责任。".to_owned()),
    ];
    let publisher: Vec<(&str, String)> = vec![("开发商", COMPANY.to_owned()), ("产品主页", HOMEPAGE.to_owned())];
    let env: Vec<(&str, String)> = vec![
        ("操作系统", "Windows 10 及以上 · macOS 12 及以上 · 主流 64 位 Linux".to_owned()),
        ("最低配置", "64 位处理器，2 GB 内存，200 MB 可用磁盘，可用网络连接".to_owned()),
        ("建议配置", "4 GB 及以上内存，固态硬盘".to_owned()),
        ("公司信息", COMPANY.to_owned()),
    ];
    dl_section(c, "about.info", "软件基本信息", &info, false);
    dl_section(c, "about.legal", "版权与法律声明", &legal, false);
    dl_section(c, "about.publisher", "开发者 / 发行方", &publisher, true);
    dl_section(c, "about.env", "系统与环境", &env, false);
    close
}

/// A card with an `h2` and a two-column definition list (`120px 1fr`, gap `10px 16px`); `dd`
/// text is 14px at line height 1.55. With `link` the second row's `dd` is the home page as a
/// `button.link`.
fn dl_section(c: &mut Col, salt: &'static str, title: &str, rows: &[(&str, String)], link: bool) {
    form::section(c, salt, |s| {
        form::page_h2(s, title);
        let f13 = theme::sans(13.0);
        let f14 = theme::sans(14.0);
        let dt_h = theme::line_h(13.0);
        let (dt_w, gap_x, dd_w) = (120.0, 16.0, s.w - 136.0);
        for (i, (dt, dd)) in rows.iter().enumerate() {
            let as_link = link && i == 1;
            let h = if as_link { form::DD_LH } else { s.pen.wrapped_h(dd, f14, Wrap::Width(dd_w), Some(form::DD_LH)).max(dt_h) };
            let r = s.block(h);
            // Row gap of the grid (`gap: 10px 16px`); the last row's gap runs into nothing.
            if i + 1 < rows.len() {
                s.space(10.0);
            }
            if !s.draw {
                continue;
            }
            s.pen.text(dt, f13, s.pen.th.muted, pos2(r.left(), r.top()));
            let at = pos2(r.left() + dt_w + gap_x, r.top());
            if as_link {
                let w = text::text_width(dd, f14);
                let lr = rect(at.x, at.y, w, form::DD_LH);
                let resp = s.ui().interact(lr, Id::new(salt).with("link"), Sense::click());
                if resp.hovered() {
                    s.ui().ctx().set_cursor_icon(eframe::egui::CursorIcon::PointingHand);
                }
                if resp.clicked() {
                    open_external(dd);
                }
                s.pen.text(dd, f14, s.pen.th.acc, at);
                if resp.hovered() {
                    form::underline(s.pen, dd, f14, at, form::DD_LH, s.pen.th.acc);
                }
            } else {
                s.pen.wrapped(dd, f14, s.pen.th.fg, at, Wrap::Width(dd_w), Some(form::DD_LH), Deco::default());
            }
        }
    });
}
