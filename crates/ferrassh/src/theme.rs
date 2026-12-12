//! Design tokens of the four CSS themes (`:root`, `[data-theme=…]`) plus colour and font helpers.

use eframe::egui::{Color32, FontData, FontDefinitions, FontFamily};
use std::path::PathBuf;

use crate::text::{F, Fam};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ThemeKind {
    Ink,
    Graphite,
    Navy,
    Pine,
}

impl ThemeKind {
    pub const ALL: [ThemeKind; 4] = [ThemeKind::Ink, ThemeKind::Graphite, ThemeKind::Navy, ThemeKind::Pine];

    pub fn from_id(id: &str) -> Option<Self> {
        Some(match id {
            "ink" => ThemeKind::Ink,
            "graphite" => ThemeKind::Graphite,
            "navy" => ThemeKind::Navy,
            "pine" => ThemeKind::Pine,
            _ => return None,
        })
    }

    pub fn id(self) -> &'static str {
        match self {
            ThemeKind::Ink => "ink",
            ThemeKind::Graphite => "graphite",
            ThemeKind::Navy => "navy",
            ThemeKind::Pine => "pine",
        }
    }

    /// Label shown on the settings swatch.
    pub fn name(self) -> &'static str {
        match self {
            ThemeKind::Ink => "深海墨青",
            ThemeKind::Graphite => "石墨灰",
            ThemeKind::Navy => "夜空蓝",
            ThemeKind::Pine => "松烟绿",
        }
    }

    /// Background of the settings swatch.
    pub fn swatch(self) -> Color32 {
        match self {
            ThemeKind::Ink => rgb(0x0b0f14),
            ThemeKind::Graphite => rgb(0x111111),
            ThemeKind::Navy => rgb(0x070b16),
            ThemeKind::Pine => rgb(0x0a100c),
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
pub struct Theme {
    pub kind: ThemeKind,
    pub bg: Color32,
    pub bg2: Color32,
    pub bg3: Color32,
    pub line: Color32,
    /// `--line-soft`: `color-mix(in srgb, var(--line) 36%, var(--bg2))`.
    pub line_soft: Color32,
    pub fg: Color32,
    pub muted: Color32,
    pub acc: Color32,
    pub acc2: Color32,
    pub danger: Color32,
    pub titlebar: Color32,
    pub gate_glow: Color32,
}

/// `#06201e`: text on the accent / logo tile.
pub const ON_ACC: Color32 = rgb(0x06201e);
/// The teal the style sheet hard-codes for tree selection and rings (`rgba(61,205,195,…)`).
pub const TEAL: Color32 = rgb(0x3dcdc3);
/// Background of `.error` / `.banner`.
pub const ERROR_BG: Color32 = rgb(0x3a1a1e);
/// Background of the terminal (`.term-wrap`, always the ink background).
pub const TERM_BG: Color32 = rgb(0x0b0f14);
/// Background of the small session tiles (`.logo.sm`).
pub const TILE_BG: Color32 = rgb(0x5c6770);
/// Text of the small session tiles.
pub const TILE_FG: Color32 = rgb(0x1a2128);
/// Hover background of the close window button.
pub const CLOSE_HOVER: Color32 = rgb(0xc42b1c);
/// `.sftp-note.err`.
pub const SFTP_ERR: Color32 = rgb(0xf07178);

impl Theme {
    pub fn of(kind: ThemeKind) -> Self {
        let (bg, bg2, bg3, line, fg, muted, acc, acc2, titlebar, gate_glow) = match kind {
            ThemeKind::Ink => (
                rgb(0x0b0f14),
                rgb(0x121821),
                rgb(0x1a2330),
                rgb(0x243044),
                rgb(0xd6deeb),
                rgb(0x8aa0b4),
                rgb(0x3dcdc3),
                rgb(0xf0a05a),
                rgb(0x0e141c),
                rgb(0x16323a),
            ),
            ThemeKind::Graphite => (
                rgb(0x111111),
                rgb(0x1a1a1a),
                rgb(0x242424),
                rgb(0x353535),
                rgb(0xececec),
                rgb(0x9a9a9a),
                rgb(0xc4a574),
                rgb(0xd4af7a),
                rgb(0x0c0c0c),
                rgb(0x2a2420),
            ),
            ThemeKind::Navy => (
                rgb(0x070b16),
                rgb(0x0d1528),
                rgb(0x152038),
                rgb(0x243056),
                rgb(0xd8e4f8),
                rgb(0x7a90b4),
                rgb(0x6ea8fe),
                rgb(0x8ab4ff),
                rgb(0x060a14),
                rgb(0x122040),
            ),
            ThemeKind::Pine => (
                rgb(0x0a100c),
                rgb(0x121a14),
                rgb(0x1a241c),
                rgb(0x2a3a2e),
                rgb(0xd8e6d8),
                rgb(0x8aa890),
                rgb(0x7dba8a),
                rgb(0xc4b07a),
                rgb(0x08100a),
                rgb(0x1a3020),
            ),
        };
        Self { kind, bg, bg2, bg3, line, line_soft: mix(line, 0.36, bg2), fg, muted, acc, acc2, danger: rgb(0xef6b73), titlebar, gate_glow }
    }

    /// Text colour of the primary button: the style sheet always uses `#06201e`.
    pub fn primary_fg(&self) -> Color32 {
        ON_ACC
    }
}

pub const fn rgb(v: u32) -> Color32 {
    Color32::from_rgb((v >> 16) as u8, (v >> 8) as u8, v as u8)
}

/// `color-mix(in srgb, a p%, b)` for opaque colours: channel lerp in sRGB space.
pub fn mix(a: Color32, pct: f32, b: Color32) -> Color32 {
    let lerp = |x: u8, y: u8| (x as f32 * pct + y as f32 * (1.0 - pct) + 0.5) as u8;
    Color32::from_rgb(lerp(a.r(), b.r()), lerp(a.g(), b.g()), lerp(a.b(), b.b()))
}

/// An 8-bit channel times an 8-bit coverage (0..255), rounded.
const fn mul255(v: u8, a: u8) -> u8 {
    ((v as u32 * a as u32 + 127) / 255) as u8
}

/// A translucent colour from straight (unpremultiplied) channels. It is premultiplied in sRGB
/// space, which is how browsers composite. (egui's own `from_rgba_unmultiplied` premultiplies
/// in linear light, and the glow backend then blends that in sRGB space: too bright.)
pub const fn straight(r: u8, g: u8, b: u8, a: u8) -> Color32 {
    if a == 255 {
        Color32::from_rgb(r, g, b)
    } else {
        Color32::from_rgba_premultiplied(mul255(r, a), mul255(g, a), mul255(b, a), a)
    }
}

/// `rgba(r, g, b, alpha)` with the channels of `c`.
pub fn alpha(c: Color32, a: f32) -> Color32 {
    straight(c.r(), c.g(), c.b(), (a * 255.0 + 0.5).clamp(0.0, 255.0) as u8)
}

/// A premultiplied colour at the CSS opacity `a`.
pub fn scaled(c: Color32, a: f32) -> Color32 {
    let k = (a * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
    if k == 255 {
        c
    } else {
        Color32::from_rgba_premultiplied(mul255(c.r(), k), mul255(c.g(), k), mul255(c.b(), k), mul255(c.a(), k))
    }
}

/// `rgba(255,255,255,a)`.
pub fn white(a: f32) -> Color32 {
    alpha(Color32::WHITE, a)
}

/// `rgba(0,0,0,a)`.
pub fn black_a(a: f32) -> Color32 {
    alpha(Color32::BLACK, a)
}

// ---------------------------------------------------------------- fonts

/// Regular UI text (`"Segoe UI", "PingFang SC", "Microsoft YaHei", sans-serif`).
pub fn sans(px: f32) -> F {
    F::sans(px)
}

/// `font-weight` 600 → Segoe UI Semibold.
pub fn semi(px: f32) -> F {
    F::new(px, Fam::SansSemi)
}

/// `font-weight` 650 / 700 / bold → Segoe UI Bold.
pub fn bold(px: f32) -> F {
    F::bold(px)
}

/// `font-weight` 800 → Segoe UI Black.
pub fn black(px: f32) -> F {
    F::new(px, Fam::SansBlack)
}

/// `--mono`.
pub fn mono(px: f32) -> F {
    F::mono(px)
}

/// `--mono` at weight 650 / 700.
pub fn mono_bold(px: f32) -> F {
    F::new(px, Fam::MonoBold)
}

/// Line-box height of the sans font at `px` (CSS `line-height: normal`).
pub fn line_h(px: f32) -> f32 {
    crate::text::metrics(sans(px)).height()
}

/// Loads the same system fonts into egui so its text layout (used by the text-editing widget
/// for carets, selection and line breaks) measures exactly like the paint engine.
pub fn install_egui_fonts(ctx: &eframe::egui::Context) {
    #[cfg(windows)]
    {
        let dir = std::env::var_os("WINDIR").map(|w| PathBuf::from(w).join("Fonts")).unwrap_or_else(|| PathBuf::from(r"C:\Windows\Fonts"));
        let mut fonts = FontDefinitions::default();
        fonts.font_data.clear();
        fonts.families.clear();
        let mut add = |key: &str, file: &str| {
            if fonts.font_data.contains_key(key) {
                return;
            }
            if let Ok(bytes) = std::fs::read(dir.join(file)) {
                if bytes.len() > 1024 {
                    fonts.font_data.insert(key.to_owned(), FontData::from_owned(bytes).into());
                }
            }
        };
        for (key, file) in [
            ("segoe", "segoeui.ttf"),
            ("segoe-bold", "segoeuib.ttf"),
            ("segoe-semi", "seguisb.ttf"),
            ("segoe-black", "seguibl.ttf"),
            ("yahei", "msyh.ttc"),
            ("yahei-bold", "msyhbd.ttc"),
            ("symbol", "seguisym.ttf"),
            ("jbmono", "JetBrainsMono-Regular.ttf"),
            ("cascadia", "CascadiaMono.ttf"),
            ("sarasa", "sarasa-mono-sc-regular.ttf"),
            ("notomono", "NotoSansMonoCJKsc-Regular.otf"),
            ("consolas", "consola.ttf"),
        ] {
            add(key, file);
        }
        let fam = |names: &[&str]| names.iter().filter(|n| fonts.font_data.contains_key(**n)).map(|n| n.to_string()).collect::<Vec<_>>();
        fonts.families.insert(FontFamily::Proportional, fam(&["segoe", "yahei", "symbol"]));
        fonts.families.insert(FontFamily::Name("bold".into()), fam(&["segoe-bold", "yahei-bold", "symbol"]));
        fonts.families.insert(FontFamily::Name("semi".into()), fam(&["segoe-semi", "yahei-bold", "symbol"]));
        fonts.families.insert(FontFamily::Name("black".into()), fam(&["segoe-black", "yahei-bold", "symbol"]));
        fonts.families.insert(FontFamily::Monospace, fam(&["jbmono", "cascadia", "sarasa", "notomono", "yahei", "consolas"]));
        if fonts.font_data.is_empty() {
            return;
        }
        ctx.set_fonts(fonts);
    }
    #[cfg(not(windows))]
    {
        let _ = ctx;
    }
}

/// egui font id matching a paint-engine font (same face order, see [`install_egui_fonts`]).
pub fn egui_font(f: F) -> eframe::egui::FontId {
    use eframe::egui::FontFamily;
    let family = match f.fam {
        Fam::Sans => FontFamily::Proportional,
        Fam::SansBold => FontFamily::Name("bold".into()),
        Fam::SansSemi => FontFamily::Name("semi".into()),
        Fam::SansBlack => FontFamily::Name("black".into()),
        Fam::Mono | Fam::MonoBold => FontFamily::Monospace,
    };
    eframe::egui::FontId::new(f.px, family)
}
