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

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1440.0, 900.0])
            .with_min_inner_size([960.0, 640.0])
            .with_decorations(false)
            .with_title("FerraSSH")
            .with_app_id("com.ferra.ssh"),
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
