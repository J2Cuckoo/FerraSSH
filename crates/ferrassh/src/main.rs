#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod ai;
mod ai_composer;
mod ai_panel;
mod ai_settings;
mod about;
mod app;
mod backend;
mod cluster;
mod col;
mod controls;
mod driver;
#[cfg(windows)]
mod dwrite;
mod device_seal;
mod edit;
mod form;
mod gate;
mod icons;
mod kit;
mod modal;
mod model;
mod monitor;
mod overlay;
mod scroller;
mod session_form;
mod settings;
mod shell;
mod sidebar;
mod sftp;
mod sftp_ui;
mod skills;
mod sprites;
mod terminal;
mod terminal_dwrite;
mod text;
mod theme;
mod titlebar;
mod toast;
mod update;
mod widgets;

use eframe::egui;

fn main() -> eframe::Result<()> {
    // `RUST_LOG` overrides the default filter (diagnostics).
    let filter = tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("ferrassh=info,ferra_core=info"));
    tracing_subscriber::fmt().with_env_filter(filter).init();

    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--bind-device") {
        std::process::exit(if device_seal::bind_install_seal().is_ok() { 0 } else { 1 });
    }
    if args.iter().any(|a| a == "--unbind-device") {
        let _ = device_seal::unbind_install_seal();
        std::process::exit(0);
    }
    // An option this program does not know must never start the window.
    if let Some(a) = args.iter().find(|a| a.starts_with("--")) {
        eprintln!("unknown option {a}");
        std::process::exit(2);
    }

    let mut viewport = egui::ViewportBuilder::default()
        .with_inner_size([1440.0, 900.0])
        .with_min_inner_size([960.0, 640.0])
        .with_decorations(false)
        .with_title("FerraSSH")
        .with_app_id("com.ferra.ssh");
    if let Some(icon) = load_app_icon() {
        viewport = viewport.with_icon(icon);
    }

    let options = eframe::NativeOptions {
        viewport,
        centered: true,
        // Shader dithering would change every slightly transparent pixel.
        dithering: false,
        ..Default::default()
    };

    eframe::run_native(
        "FerraSSH",
        options,
        Box::new(|cc| {
            theme::install_egui_fonts(&cc.egui_ctx);
            Ok(Box::new(app::App::new(cc)))
        }),
    )
}

const APP_ICO: &[u8] = include_bytes!("../icons/icon.ico");

/// Decodes the highest-resolution 32-bit DIB entry from the embedded `icons/icon.ico`
/// so the OS taskbar and Alt+Tab window icon match the project logo across platforms.
fn load_app_icon() -> Option<egui::IconData> {
    if APP_ICO.len() < 6 {
        return None;
    }
    let count = u16::from_le_bytes([APP_ICO[4], APP_ICO[5]]) as usize;
    let mut best: Option<(u32, u32, usize, usize)> = None;
    for i in 0..count {
        let o = 6 + i * 16;
        if o + 16 > APP_ICO.len() {
            break;
        }
        let w = match APP_ICO[o] {
            0 => 256u32,
            v => v as u32,
        };
        let h = match APP_ICO[o + 1] {
            0 => 256u32,
            v => v as u32,
        };
        let size = u32::from_le_bytes([APP_ICO[o + 8], APP_ICO[o + 9], APP_ICO[o + 10], APP_ICO[o + 11]]) as usize;
        let offset = u32::from_le_bytes([APP_ICO[o + 12], APP_ICO[o + 13], APP_ICO[o + 14], APP_ICO[o + 15]]) as usize;
        if offset + size > APP_ICO.len() || size < 40 {
            continue;
        }
        // Only classic uncompressed 32-bit BGRA DIB entries (not PNG-compressed).
        let hdr = u32::from_le_bytes([APP_ICO[offset], APP_ICO[offset + 1], APP_ICO[offset + 2], APP_ICO[offset + 3]]);
        let bpp = u16::from_le_bytes([APP_ICO[offset + 14], APP_ICO[offset + 15]]);
        if hdr != 40 || bpp != 32 {
            continue;
        }
        if best.map_or(true, |(bw, bh, _, _)| w * h > bw * bh) {
            best = Some((w, h, offset, size));
        }
    }
    let (w, h, offset, size) = best?;
    let pixels_off = offset + 40;
    let needed = (w as usize) * (h as usize) * 4;
    if size < 40 + needed || pixels_off + needed > APP_ICO.len() {
        return None;
    }
    let mut rgba = vec![0u8; needed];
    let row_bytes = (w as usize) * 4;
    // ICO DIB pixel rows are stored bottom-up in BGRA order.
    for y in 0..(h as usize) {
        let src_row = pixels_off + ((h as usize) - 1 - y) * row_bytes;
        let dst_row = y * row_bytes;
        for x in 0..(w as usize) {
            let s = src_row + x * 4;
            let d = dst_row + x * 4;
            rgba[d] = APP_ICO[s + 2];     // R
            rgba[d + 1] = APP_ICO[s + 1]; // G
            rgba[d + 2] = APP_ICO[s];     // B
            rgba[d + 3] = APP_ICO[s + 3]; // A
        }
    }
    Some(egui::IconData { rgba, width: w, height: h })
}

#[cfg(test)]
mod icon_tests {
    use super::*;

    #[test]
    fn app_icon_decodes_project_logo() {
        let icon = load_app_icon().expect("icons/icon.ico should decode");
        assert_eq!(icon.width, 256);
        assert_eq!(icon.height, 256);
        assert_eq!(icon.rgba.len(), 256 * 256 * 4);
        // Check a background pixel near top-center is the FerraSSH teal (#3dcdc3).
        let idx = (20 * 256 + 128) * 4;
        assert!((icon.rgba[idx] as i32 - 61).abs() <= 2);
        assert!((icon.rgba[idx + 1] as i32 - 205).abs() <= 2);
        assert!((icon.rgba[idx + 2] as i32 - 195).abs() <= 2);
        assert_eq!(icon.rgba[idx + 3], 255);
    }
}
