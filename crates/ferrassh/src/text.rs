//! Text engine.
//!
//! Shapes text with the system fonts the way the web UI did (Segoe UI with Microsoft YaHei for
//! CJK, Cascadia Mono for monospace), places every glyph at its fractional pen position, and
//! rasterizes glyphs into alpha atlases that are uploaded as font textures.

use std::collections::HashMap;
use std::ops::Range;
use std::path::{Path, PathBuf};
use parking_lot::Mutex;
use std::sync::{Arc, OnceLock};

use ab_glyph::{Font as AbFont, FontArc, FontVec, Point, PxScale, ScaleFont};
use eframe::egui::epaint::FontImage;
use eframe::egui::epaint::Vertex;
use eframe::egui::{Color32, ColorImage, Context, ImageData, Id, Mesh, Painter, Pos2, TextureHandle, TextureId, TextureOptions};

use crate::sprites::{Sprite, SPRITES};

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Fam {
    Sans,
    SansBold,
    SansSemi,
    SansBlack,
    Mono,
    MonoBold,
}

/// A font: size in px plus the family stack it comes from.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct F {
    pub px: f32,
    pub fam: Fam,
}

impl F {
    pub const fn new(px: f32, fam: Fam) -> Self {
        Self { px, fam }
    }
    pub const fn sans(px: f32) -> Self {
        Self::new(px, Fam::Sans)
    }
    pub const fn bold(px: f32) -> Self {
        Self::new(px, Fam::SansBold)
    }
    pub const fn mono(px: f32) -> Self {
        Self::new(px, Fam::Mono)
    }
}

/// Offset of a table in a TrueType / OpenType file (or one face of a collection).
fn table(data: &[u8], index: u32, tag: &[u8; 4]) -> Option<usize> {
    let u32 = |o: usize| u32::from_be_bytes([data[o], data[o + 1], data[o + 2], data[o + 3]]);
    let base = if u32(0) == 0x7474_6366 { u32(12 + 4 * index as usize) as usize } else { 0 };
    for i in 0..u16::from_be_bytes([data[base + 4], data[base + 5]]) as usize {
        let e = base + 12 + 16 * i;
        if &data[e..e + 4] == tag {
            return Some(u32(e + 8) as usize);
        }
    }
    None
}

#[derive(Clone)]
struct Face {
    font: FontArc,
    /// em units, both positive.
    asc: f32,
    desc: f32,
    /// ab_glyph measures its scale in (ascent - descent) units, not em: multiply px by this.
    k: f32,
    /// The file the font was loaded from and its face index (for DirectWrite); `None` for a
    /// font held in memory.
    path: Option<(PathBuf, u32)>,
    /// TrueType `gasp` table version and `(max_ppem, flags)` ranges (used by Skia to pick
    /// NATURAL vs NATURAL_SYMMETRIC rendering mode in DirectWrite).
    gasp_ver: u16,
    gasp_ranges: Vec<(u16, u16)>,
    /// Whether the font carries TrueType bytecode hints (`fpgm` or `prep` table).
    hinted: bool,
    /// Intrinsic DirectWrite font simulation flags (e.g. bold on variable CascadiaMono).
    dw_sim: u32,
}

impl Face {
    fn scale(&self, px: f32) -> PxScale {
        PxScale { x: px * self.k, y: px * self.k }
    }

    fn load(data: Vec<u8>, index: u32, path: Option<(PathBuf, u32)>) -> Option<Self> {
        let hhea = table(&data, index, b"hhea")?;
        let i16 = |o: usize| i16::from_be_bytes([data[hhea + o], data[hhea + o + 1]]) as f32;
        // Line metrics come from the hhea table (ascender / descender), like the web view did.
        let (ascender, descender) = (i16(4), i16(6));
        let hinted = table(&data, index, b"fpgm").is_some() || table(&data, index, b"prep").is_some();
        let mut gasp_ver = 0u16;
        let mut gasp_ranges = Vec::new();
        if let Some(g) = table(&data, index, b"gasp") {
            if g + 4 <= data.len() {
                let ver = u16::from_be_bytes([data[g], data[g + 1]]);
                let nr = u16::from_be_bytes([data[g + 2], data[g + 3]]) as usize;
                if (ver == 0 || ver == 1) && nr <= 1024 && g + 4 + nr * 4 <= data.len() {
                    gasp_ver = ver;
                    for i in 0..nr {
                        let o = g + 4 + i * 4;
                        let max_ppem = u16::from_be_bytes([data[o], data[o + 1]]);
                        let flags = u16::from_be_bytes([data[o + 2], data[o + 3]]);
                        gasp_ranges.push((max_ppem, flags));
                    }
                }
            }
        }
        let font = FontArc::new(FontVec::try_from_vec_and_index(data, index).ok()?);
        let em = font.units_per_em()?;
        Some(Self { font, asc: ascender / em, desc: -descender / em, k: (ascender - descender) / em, path, gasp_ver, gasp_ranges, hinted, dw_sim: 0 })
    }

    /// DirectWrite rendering mode per Skia (`SkScalerContext_win_dw.cpp`):
    /// `4` = `DWRITE_RENDERING_MODE_NATURAL`, `5` = `DWRITE_RENDERING_MODE_NATURAL_SYMMETRIC`.
    #[cfg(windows)]
    fn dw_mode(&self, px_dev: f32) -> i32 {
        let size = px_dev.round() as i32;
        if self.gasp_ver >= 1 {
            let mut min_ppem = -1i32;
            for &(max_ppem, flags) in &self.gasp_ranges {
                let max_p = max_ppem as i32;
                if min_ppem < size && size <= max_p {
                    // GASP_SYMMETRIC_SMOOTHING = 0x0008
                    return if (flags & 0x0008) != 0 { 5 } else { 4 };
                }
                min_ppem = max_p;
            }
        }
        if px_dev > 20.0 || !self.hinted { 5 } else { 4 }
    }
}

struct FontSet {
    lists: Vec<Vec<Face>>,
}

impl FontSet {
    fn add(sets: &mut Vec<Vec<Face>>, fam: Fam, dir: &Path, file: &str, index: u32, dw_sim: u32) {
        if let Ok(bytes) = std::fs::read(dir.join(file)) {
            if let Some(mut face) = Face::load(bytes, index, Some((dir.join(file), index))) {
                face.dw_sim = dw_sim;
                sets[fam as usize].push(face);
            }
        }
    }

    fn load() -> Self {
        let mut sets: Vec<Vec<Face>> = vec![Vec::new(); 6];
        #[cfg(windows)]
        {
            let dir = std::env::var_os("WINDIR")
                .map(|w| PathBuf::from(w).join("Fonts"))
                .unwrap_or_else(|| PathBuf::from(r"C:\Windows\Fonts"));
            // Family stacks in CSS order: the first face that has a glyph draws it.
            let spec: [(Fam, &[(&str, u32, u32)]); 6] = [
                (Fam::Sans, &[("segoeui.ttf", 0, 0), ("msyh.ttc", 0, 0), ("seguisym.ttf", 0, 0)]),
                (Fam::SansBold, &[("segoeuib.ttf", 0, 0), ("msyhbd.ttc", 0, 0), ("seguisym.ttf", 0, 0)]),
                (Fam::SansSemi, &[("seguisb.ttf", 0, 0), ("msyhbd.ttc", 0, 0), ("seguisym.ttf", 0, 0)]),
                (Fam::SansBlack, &[("seguibl.ttf", 0, 0), ("msyhbd.ttc", 0, 0), ("seguisym.ttf", 0, 0)]),
                // --mono: JetBrains Mono, Cascadia Mono, Sarasa Mono SC, Noto Sans Mono CJK SC, Microsoft YaHei, Consolas
                (
                    Fam::Mono,
                    &[
                        ("JetBrainsMono-Regular.ttf", 0, 0),
                        ("CascadiaMono.ttf", 0, 0),
                        ("sarasa-mono-sc-regular.ttf", 0, 0),
                        ("NotoSansMonoCJKsc-Regular.otf", 0, 0),
                        ("msyh.ttc", 0, 0),
                        ("consola.ttf", 0, 0),
                    ],
                ),
                (
                    Fam::MonoBold,
                    &[
                        ("JetBrainsMono-Bold.ttf", 0, 0),
                        ("CascadiaMono.ttf", 0, 1),
                        ("sarasa-mono-sc-bold.ttf", 0, 0),
                        ("NotoSansMonoCJKsc-Bold.otf", 0, 0),
                        ("msyhbd.ttc", 0, 0),
                        ("consolab.ttf", 0, 0),
                    ],
                ),
            ];
            for (fam, files) in spec {
                for (file, index, sim) in files {
                    Self::add(&mut sets, fam, &dir, file, *index, *sim);
                }
            }
        }
        if sets[Fam::Sans as usize].is_empty() {
            // No usable system font: fall back to the fonts bundled with egui.
            let defs = eframe::egui::FontDefinitions::default();
            for (name, data) in defs.font_data {
                if !name.starts_with("Ubuntu") {
                    continue;
                }
                if let Some(face) = Face::load((*data.font).as_ref().to_vec(), data.index, None) {
                    sets[Fam::Sans as usize].push(face);
                }
            }
        }
        for fam in [Fam::SansBold, Fam::SansSemi, Fam::SansBlack, Fam::Mono, Fam::MonoBold] {
            if sets[fam as usize].is_empty() {
                sets[fam as usize] = sets[Fam::Sans as usize].clone();
            }
        }
        Self { lists: sets }
    }
}

fn fonts() -> &'static FontSet {
    static FONTS: OnceLock<FontSet> = OnceLock::new();
    FONTS.get_or_init(FontSet::load)
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    Font { face: u8, gid: u16 },
    Sprite(&'static Sprite),
    /// Line break, or a glyph no font has.
    Blank,
}

#[derive(Clone, Copy, Debug)]
pub struct Glyph {
    pub ch: char,
    pub adv: f32,
    pub kind: Kind,
    /// Ascent / descent this glyph's font adds to the line box (px, rounded like the web view did).
    pub asc: f32,
    pub desc: f32,
}

/// Line-box metrics of a font: ascent and descent above/below the baseline.
#[derive(Clone, Copy, Debug)]
pub struct Metrics {
    pub asc: f32,
    pub desc: f32,
}

impl Metrics {
    pub fn height(&self) -> f32 {
        self.asc + self.desc
    }
}

pub fn metrics(f: F) -> Metrics {
    let Some(face) = fonts().lists[f.fam as usize].first() else {
        return Metrics { asc: 0.0, desc: 0.0 };
    };
    Metrics { asc: (face.asc * f.px).round(), desc: (face.desc * f.px).round() }
}

fn sprite_for(ch: char, px: f32) -> Option<&'static Sprite> {
    SPRITES.iter().find(|s| s.ch == ch && (s.px - px).abs() < 0.01)
}

/// Resolves every character to a font glyph (or sprite) with its advance width.
pub fn shape(text: &str, f: F) -> Vec<Glyph> {
    let list = &fonts().lists[f.fam as usize];
    let strut = metrics(f);
    let mut out = Vec::with_capacity(text.len());
    for ch in text.chars() {
        if ch == '\n' || ch == '\r' {
            out.push(Glyph { ch, adv: 0.0, kind: Kind::Blank, asc: strut.asc, desc: strut.desc });
            continue;
        }
        if let Some(sp) = sprite_for(ch, f.px) {
            let (asc, desc) = if sp.line.0 > 0.0 { sp.line } else { (strut.asc, strut.desc) };
            out.push(Glyph { ch, adv: sp.adv, kind: Kind::Sprite(sp), asc, desc });
            continue;
        }
        let mut done = false;
        for (i, face) in list.iter().enumerate() {
            let gid = face.font.glyph_id(ch).0;
            if gid == 0 {
                continue;
            }
            let adv = face.font.as_scaled(face.scale(f.px)).h_advance(ab_glyph::GlyphId(gid));
            out.push(Glyph { ch, adv, kind: Kind::Font { face: i as u8, gid }, asc: (face.asc * f.px).round(), desc: (face.desc * f.px).round() });
            done = true;
            break;
        }
        if !done {
            out.push(Glyph { ch, adv: 0.0, kind: Kind::Blank, asc: strut.asc, desc: strut.desc });
        }
    }
    out
}

/// Width of a single line of text.
pub fn text_width(text: &str, f: F) -> f32 {
    shape(text, f).iter().map(|g| g.adv).sum()
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Wrap {
    /// `white-space: normal` without wrapping: whitespace runs collapse to one space.
    None,
    /// Like [`Wrap::None`] but every character is kept (text inputs).
    Raw,
    /// Normal wrapping at `width`.
    Width(f32),
    /// `word-break: break-all` at `width` (whitespace collapsed).
    BreakAll(f32),
    /// `white-space: pre-wrap` at `width`: spaces and newlines are preserved.
    Pre(f32),
    /// `white-space: pre-wrap; word-break: break-all` at `width`.
    PreBreakAll(f32),
    /// One line, cut with "…" when wider than the given width.
    Ellipsis(f32),
}

#[derive(Clone, Debug, Default)]
pub struct Row {
    /// Glyph index range (end exclusive) shown on this row.
    pub start: usize,
    pub end: usize,
    /// x position of each glyph on the row, relative to the row start.
    pub xs: Vec<f32>,
    pub width: f32,
    pub asc: f32,
    pub desc: f32,
    /// The row ends with an explicit newline.
    pub newline: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Laid {
    /// The glyphs the rows refer to (whitespace may have been collapsed).
    pub glyphs: Vec<Glyph>,
    pub rows: Vec<Row>,
}

const fn is_wide(c: char) -> bool {
    matches!(c as u32,
        0x1100..=0x115F | 0x2E80..=0x303E | 0x3041..=0x33FF | 0x3400..=0x4DBF | 0x4E00..=0x9FFF
        | 0xA000..=0xA4CF | 0xAC00..=0xD7A3 | 0xF900..=0xFAFF | 0xFE30..=0xFE4F | 0xFF00..=0xFF60
        | 0xFFE0..=0xFFE6 | 0x20000..=0x3FFFD)
}

/// Characters that must not start a line (they close what came before).
const fn no_break_before(c: char) -> bool {
    matches!(c, '，' | '。' | '、' | '；' | '：' | '！' | '？' | '）' | '】' | '》' | '」' | '』' | '’' | '”' | '…' | '—' | '·' | '．' | ')' | ']' | '}' | '%' | '℃')
}

/// Characters that must not end a line (they open what comes after).
const fn no_break_after(c: char) -> bool {
    matches!(c, '（' | '【' | '《' | '「' | '『' | '‘' | '(' | '[' | '{' | '$' | '#' | '@')
}

fn can_break(a: char, b: char) -> bool {
    if a == '\n' || b == '\n' || no_break_before(b) || no_break_after(a) {
        return false;
    }
    is_wide(a) || is_wide(b)
}

/// 1/64 px quantization of the running pen position, as the reference engine did.
fn q64(v: f32) -> f32 {
    (v * 64.0 + 1e-4).floor() / 64.0
}

fn is_space(c: char) -> bool {
    c == ' ' || c == '\t' || c == '\n' || c == '\r'
}

/// `white-space: normal`: whitespace runs collapse to one space, edges are trimmed.
fn collapse(glyphs: &[Glyph], f: F) -> Vec<Glyph> {
    let space = Glyph { ch: ' ', adv: shape(" ", f)[0].adv, kind: Kind::Blank, asc: metrics(f).asc, desc: metrics(f).desc };
    let mut out: Vec<Glyph> = Vec::with_capacity(glyphs.len());
    let mut in_space = true;
    for g in glyphs {
        if is_space(g.ch) {
            if !in_space {
                out.push(space);
            }
            in_space = true;
        } else {
            out.push(*g);
            in_space = false;
        }
    }
    if in_space && !out.is_empty() && out.last().map(|g| g.ch == ' ') == Some(true) {
        out.pop();
    }
    out
}

struct Cur {
    start: usize,
    xs: Vec<f32>,
    pen: f32,
    asc: f32,
    desc: f32,
}

impl Cur {
    fn new(strut: Metrics) -> Self {
        Self { start: 0, xs: Vec::new(), pen: 0.0, asc: strut.asc, desc: strut.desc }
    }
    fn push(&mut self, g: &Glyph, letter: f32) {
        self.xs.push(self.pen);
        self.pen = q64(self.pen + g.adv + letter);
        self.asc = self.asc.max(g.asc);
        self.desc = self.desc.max(g.desc);
    }
    fn finish(mut self, end: usize, newline: bool, glyphs: &[Glyph], letter: f32, strut: Metrics) -> Row {
        let keep = end.saturating_sub(self.start);
        if self.xs.len() > keep {
            self.xs.truncate(keep);
            self.asc = strut.asc;
            self.desc = strut.desc;
            for g in &glyphs[self.start..end] {
                self.asc = self.asc.max(g.asc);
                self.desc = self.desc.max(g.desc);
            }
        }
        let width = match (self.xs.last(), end.checked_sub(1)) {
            (Some(x), Some(k)) if k >= self.start => x + glyphs[k].adv + letter.max(0.0),
            _ => 0.0,
        };
        Row { start: self.start, end, xs: std::mem::take(&mut self.xs), width, asc: self.asc, desc: self.desc, newline }
    }
}

/// Breaks shaped text into rows. `letter` is extra spacing between glyphs.
pub fn layout(glyphs: &[Glyph], f: F, wrap: Wrap, letter: f32) -> Laid {
    let strut = metrics(f);
    let mut normalized = match wrap {
        Wrap::Pre(_) | Wrap::PreBreakAll(_) | Wrap::Raw => glyphs.to_vec(),
        _ => collapse(glyphs, f),
    };
    let mut rows: Vec<Row> = Vec::new();
    match wrap {
        Wrap::None | Wrap::Raw => {
            let glyphs = normalized.as_slice();
            let mut cur = Cur::new(strut);
            for (i, g) in glyphs.iter().enumerate() {
                if g.ch == '\n' || g.ch == '\r' {
                    rows.push(cur.finish(i, true, glyphs, letter, strut));
                    cur = Cur { start: i + 1, ..Cur::new(strut) };
                    continue;
                }
                cur.push(g, letter);
            }
            rows.push(cur.finish(glyphs.len(), false, glyphs, letter, strut));
        }
        Wrap::Ellipsis(max) => {
            let ell = shape("…", f);
            let ell_g = ell[0];
            let ell_adv = ell_g.adv;
            let mut cur = Cur::new(strut);
            let total: f32 = normalized.iter().map(|g| g.adv + letter).sum::<f32>() - letter.max(0.0);
            if total <= max + 0.01 || normalized.is_empty() {
                for g in &normalized {
                    cur.push(g, letter);
                }
                let len = normalized.len();
                rows.push(cur.finish(len, false, &normalized, letter, strut));
            } else {
                let mut out_glyphs: Vec<Glyph> = Vec::with_capacity(normalized.len() + 1);
                for g in &normalized {
                    if cur.pen + g.adv + letter.max(0.0) + ell_adv > max + 0.01 {
                        break;
                    }
                    cur.push(g, letter);
                    out_glyphs.push(*g);
                }
                cur.push(&ell_g, letter);
                out_glyphs.push(ell_g);
                let end = out_glyphs.len();
                rows.push(cur.finish(end, false, &out_glyphs, letter, strut));
                normalized = out_glyphs;
            }
        }
        Wrap::Width(width) | Wrap::Pre(width) | Wrap::BreakAll(width) | Wrap::PreBreakAll(width) => {
            let break_all = matches!(wrap, Wrap::BreakAll(_) | Wrap::PreBreakAll(_));
            let glyphs = normalized.as_slice();
            let mut cur = Cur::new(strut);
            // Index of the last space on the current row (a break may follow it).
            let mut last_space: Option<usize> = None;
            let mut i = 0;
            while i < glyphs.len() {
                let g = glyphs[i];
                if g.ch == '\n' {
                    rows.push(cur.finish(i, true, glyphs, letter, strut));
                    cur = Cur { start: i + 1, ..Cur::new(strut) };
                    last_space = None;
                    i += 1;
                    continue;
                }
                // A space that runs past the edge just hangs there; only real glyphs force a break.
                if g.ch != ' ' && cur.pen + g.adv + letter.max(0.0) > width + 0.01 && !cur.xs.is_empty() {
                    let (end, next) = if break_all {
                        (i, i)
                    } else {
                        match last_space {
                            Some(s) if s >= cur.start && s < i => (s, s + 1),
                            _ => {
                                let mut k = i;
                                while k > cur.start && !can_break(glyphs[k - 1].ch, glyphs[k].ch) {
                                    k -= 1;
                                }
                                if k > cur.start { (k, k) } else { (i, i) }
                            }
                        }
                    };
                    rows.push(cur.finish(end, false, glyphs, letter, strut));
                    cur = Cur { start: next, ..Cur::new(strut) };
                    last_space = None;
                    i = next;
                    continue;
                }
                if g.ch == ' ' {
                    last_space = Some(i);
                }
                cur.push(&g, letter);
                i += 1;
            }
            rows.push(cur.finish(glyphs.len(), false, glyphs, letter, strut));
        }
    }
    Laid { glyphs: normalized, rows }
}

impl Laid {
    pub fn height(&self, line_h: Option<f32>) -> f32 {
        self.rows.iter().map(|r| line_h.unwrap_or(r.asc + r.desc)).sum()
    }

    /// Row that holds the caret position `at` (a glyph index).
    pub fn row_at(&self, at: usize) -> usize {
        let mut idx = 0;
        for (i, r) in self.rows.iter().enumerate() {
            idx = i;
            if at < r.end || (at == r.end && !r.newline) {
                break;
            }
        }
        idx
    }

    /// Caret x (relative to the row) in front of glyph `at`.
    pub fn caret_x(&self, at: usize) -> f32 {
        let r = &self.rows[self.row_at(at)];
        match r.xs.get(at.saturating_sub(r.start)) {
            Some(x) if at < r.end => *x,
            _ => r.width,
        }
    }
}

// ---------------------------------------------------------------- rasterization

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Key {
    fam: u8,
    face: u8,
    gid: u16,
    px: u32,
    scale: u32,
    /// Horizontal sub-pixel offset in 1/64 px (0..64).
    subx: u8,
}

#[derive(Clone, Copy)]
struct Raster {
    atlas: usize,
    /// Position and size in atlas texels (device px).
    x: u16,
    y: u16,
    w: u16,
    h: u16,
    /// Texel offset from the pen position / baseline (device px).
    ox: f32,
    oy: f32,
}

const EMPTY: Raster = Raster { atlas: 0, x: 0, y: 0, w: 0, h: 0, ox: 0.0, oy: 0.0 };

struct Atlas {
    tex: TextureHandle,
    size: usize,
    img: FontImage,
    cursor: (usize, usize),
    row_h: usize,
    dirty: Option<(usize, usize, usize, usize)>,
}

const ATLAS: usize = 1024;

impl Atlas {
    fn new(ctx: &Context) -> Self {
        let img = FontImage::new([ATLAS, ATLAS]);
        // A colour texture, not a font texture: egui would raise font coverage to the power 0.55.
        let tex = ctx.load_texture("ferrassh-glyphs", ImageData::Color(Arc::new(ColorImage::new([ATLAS, ATLAS], Color32::TRANSPARENT))), TextureOptions::LINEAR);
        Self { tex, size: ATLAS, img, cursor: (1, 1), row_h: 0, dirty: None }
    }

    fn alloc(&mut self, w: usize, h: usize) -> Option<(usize, usize)> {
        let (mut x, mut y) = self.cursor;
        if x + w + 1 > self.size {
            x = 1;
            y += self.row_h + 1;
        }
        if y + h + 1 > self.size {
            return None;
        }
        self.cursor = (x + w + 1, y);
        self.row_h = self.row_h.max(h);
        self.dirty = Some(match self.dirty {
            Some((a, b, c, d)) => (a.min(x), b.min(y), c.max(x + w), d.max(y + h)),
            None => (x, y, x + w, y + h),
        });
        Some((x, y))
    }
}

#[derive(Default)]
struct Engine {
    cache: HashMap<Key, Raster>,
    atlases: Vec<Atlas>,
    sprites: Option<(TextureHandle, [usize; 2])>,
    #[cfg(windows)]
    dw: Arc<Mutex<dw_gl::DwShared>>,
}

impl Engine {
    fn atlas(&mut self, ctx: &Context, i: usize) -> &mut Atlas {
        while self.atlases.len() <= i {
            self.atlases.push(Atlas::new(ctx));
        }
        &mut self.atlases[i]
    }

    fn raster(&mut self, ctx: &Context, f: F, face: u8, gid: u16, subx: u8, s: f32) -> Raster {
        let key = Key { fam: f.fam as u8, face, gid, px: f.px.to_bits(), scale: s.to_bits(), subx };
        if let Some(r) = self.cache.get(&key) {
            return *r;
        }
        let mut r = EMPTY;
        let list = &fonts().lists[f.fam as usize];
        if let Some(face_ref) = list.get(face as usize) {
            let fx = subx as f32 / 64.0;
            let glyph = ab_glyph::GlyphId(gid).with_scale_and_position(face_ref.scale(f.px * s), Point { x: fx, y: 0.0 });
            if let Some(outlined) = face_ref.font.outline_glyph(glyph) {
                let bb = outlined.px_bounds();
                let w = bb.width().ceil() as usize;
                let h = bb.height().ceil() as usize;
                let mut slot = None;
                if w > 0 && h > 0 {
                    for ai in 0..16 {
                        if let Some(p) = self.atlas(ctx, ai).alloc(w, h) {
                            slot = Some((ai, p));
                            break;
                        }
                    }
                }
                if let Some((ai, (x, y))) = slot {
                    let a = &mut self.atlases[ai];
                    outlined.draw(|gx, gy, c| {
                        if c > 0.0 {
                            let idx = (y + gy as usize) * a.size + x + gx as usize;
                            if idx < a.img.pixels.len() {
                                a.img.pixels[idx] = c;
                            }
                        }
                    });
                    r = Raster { atlas: ai, x: x as u16, y: y as u16, w: w as u16, h: h as u16, ox: bb.min.x - fx, oy: bb.min.y };
                }
            }
        }
        self.cache.insert(key, r);
        r
    }

    fn sprite_tex(&mut self, ctx: &Context) -> (TextureId, [usize; 2]) {
        if self.sprites.is_none() {
            let w: usize = SPRITES.iter().map(|s| s.w as usize + 1).sum::<usize>().max(1);
            let h = SPRITES.iter().map(|s| s.h as usize).max().unwrap_or(1);
            let mut img = ColorImage::new([w, h], Color32::TRANSPARENT);
            let mut x = 0;
            for s in SPRITES {
                for yy in 0..s.h as usize {
                    for xx in 0..s.w as usize {
                        let o = (yy * s.w as usize + xx) * 4;
                        img[(x + xx, yy)] = crate::theme::straight(s.rgba[o], s.rgba[o + 1], s.rgba[o + 2], s.rgba[o + 3]);
                    }
                }
                x += s.w as usize + 1;
            }
            let tex = ctx.load_texture("ferrassh-sprites", img, TextureOptions::LINEAR);
            self.sprites = Some((tex, [w, h]));
        }
        let (tex, size) = self.sprites.clone().unwrap();
        (tex.id(), size)
    }
}

fn with_engine<R>(ctx: &Context, f: impl FnOnce(&mut Engine, &Context) -> R) -> R {
    let engine = ctx.data_mut(|d| {
        d.get_temp_mut_or_insert_with(Id::new("ferrassh.text"), || Arc::new(Mutex::new(Engine::default()))).clone()
    });
    let mut guard = engine.lock();
    f(&mut guard, ctx)
}

/// Uploads the glyphs rasterized during this frame. Call once per frame, after painting.
pub fn end_frame(ctx: &Context) {
    with_engine(ctx, |eng, _| {
        for a in &mut eng.atlases {
            if let Some((x0, y0, x1, y1)) = a.dirty.take() {
                let (w, h) = (x1 - x0, y1 - y0);
                let mut pixels = Vec::with_capacity(w * h);
                for y in y0..y1 {
                    pixels.extend_from_slice(&a.img.pixels[y * a.size + x0..y * a.size + x1]);
                }
                // White, premultiplied by the exact coverage.
                let cov: Vec<Color32> = pixels.iter().map(|&c| { let v = (c.clamp(0.0, 1.0) * 255.0 + 0.5) as u8; Color32::from_rgba_premultiplied(v, v, v, v) }).collect();
                a.tex.set_partial([x0, y0], ImageData::Color(Arc::new(ColorImage { size: [w, h], pixels: cov })), TextureOptions::LINEAR);
            }
        }
    });
}

/// Releases custom GL resources (shaders, buffers, glyph atlases) on shutdown.
pub fn destroy_gl(ctx: &Context, gl: &eframe::glow::Context) {
    #[cfg(windows)]
    with_engine(ctx, |eng, _| {
        eng.dw.lock().destroy(gl);
    });
    #[cfg(not(windows))]
    let _ = (ctx, gl);
}

/// Synthetic emphasis flags.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub struct Deco {
    pub bold: bool,
    pub italic: bool,
}

#[derive(Clone, Copy)]
struct Quad {
    tid: TextureId,
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    u0: f32,
    v0: f32,
    u1: f32,
    v1: f32,
    color: Color32,
    /// Baseline y (pivot of the synthetic italic).
    base: f32,
    italic: bool,
}

fn snap(v: f32, s: f32) -> f32 {
    (v * s).round() / s
}

/// Paints rows `range` of laid text with its first line box at `pos` (top-left). Returns the height.
#[allow(clippy::too_many_arguments)]
pub fn paint_block(ctx: &Context, p: &Painter, f: F, laid: &Laid, range: Range<usize>, color: Color32, pos: Pos2, line_h: Option<f32>, deco: Deco) -> f32 {
    paint_selected(ctx, p, f, laid, range, None, color, pos, line_h, deco)
}

fn pt(x: f32, y: f32) -> Pos2 {
    Pos2::new(x, y)
}

/// Paints flowing text where glyph ranges have their own colours (inline links, emphasis).
/// `runs` are `(first glyph, last glyph + 1, colour)` in text order; glyphs outside every run
/// are not painted. `pos` is the top-left of the first line box.
pub fn paint_runs(ctx: &Context, p: &Painter, f: F, laid: &Laid, runs: &[(usize, usize, Color32)], pos: Pos2, line_h: Option<f32>) -> f32 {
    let s = ctx.pixels_per_point();
    let mut y = pos.y;
    let mut quads: Vec<Quad> = Vec::new();
    #[cfg(windows)]
    let mut dw_quads: Vec<dw_gl::DwQuad> = Vec::new();
    #[cfg(windows)]
    let mut dw_shared: Option<Arc<Mutex<dw_gl::DwShared>>> = None;
    let list = &fonts().lists[f.fam as usize];
    with_engine(ctx, |eng, ctx| {
        #[cfg(windows)]
        {
            dw_shared = Some(Arc::clone(&eng.dw));
        }
        for r in laid.rows.iter() {
            let h = line_h.unwrap_or(r.asc + r.desc);
            let baseline_raw = y + (h - (r.asc + r.desc)) / 2.0 + r.asc;
            let baseline = snap(baseline_raw, s);
            let iy = (baseline_raw * s + 0.5).floor();
            for (k, &x) in r.xs.iter().enumerate() {
                let gi = r.start + k;
                let Some(color) = runs.iter().find(|(a, b, _)| gi >= *a && gi < *b).map(|(_, _, c)| *c) else { continue };
                if color.a() == 0 {
                    continue;
                }
                let g = &laid.glyphs[gi];
                let gx = pos.x + x;
                match g.kind {
                    Kind::Font { face, gid } => {
                        #[cfg(windows)]
                        if let Some(face_ref) = list.get(face as usize) {
                            if face_ref.path.is_some() {
                                let dx = gx * s;
                                let ix = (dx + 0.125).floor();
                                let q = (((dx + 0.125) - ix) * 4.0).floor().clamp(0.0, 3.0) as u8;
                                let mut dw = eng.dw.lock();
                                let gr = dw.raster(f, face, face_ref, gid, g.adv, q, 0, s);
                                if gr.w > 0 {
                                    let t = dw.atlases[gr.atlas].size as f32;
                                    dw_quads.push(dw_gl::DwQuad {
                                        atlas: gr.atlas,
                                        px0: ix + gr.left as f32,
                                        py0: iy + gr.top as f32,
                                        px1: ix + (gr.left + gr.w as i32) as f32,
                                        py1: iy + (gr.top + gr.h as i32) as f32,
                                        u0: gr.x as f32 / t,
                                        v0: gr.y as f32 / t,
                                        u1: (gr.x + gr.w) as f32 / t,
                                        v1: (gr.y + gr.h) as f32 / t,
                                        color,
                                    });
                                }
                                continue;
                            }
                        }
                        let sub = (((gx - gx.floor()) * 64.0).floor() as u8).min(63);
                        let r = eng.raster(ctx, f, face, gid, sub, s);
                        if r.w == 0 {
                            continue;
                        }
                        let tid = eng.atlases[r.atlas].tex.id();
                        let t = eng.atlases[r.atlas].size as f32;
                        quads.push(Quad {
                            tid,
                            x0: gx + r.ox / s,
                            y0: baseline + r.oy / s,
                            x1: gx + (r.ox + r.w as f32) / s,
                            y1: baseline + (r.oy + r.h as f32) / s,
                            u0: r.x as f32 / t,
                            v0: r.y as f32 / t,
                            u1: (r.x + r.w) as f32 / t,
                            v1: (r.y + r.h) as f32 / t,
                            color,
                            base: baseline,
                            italic: false,
                        });
                    }
                    Kind::Sprite(sp) => {
                        let (tid, size) = eng.sprite_tex(ctx);
                        let k = f.px / sp.px;
                        let x = sp.dx * k;
                        let mut u = 0.0;
                        for s2 in SPRITES {
                            if std::ptr::eq(s2, sp) {
                                break;
                            }
                            u += (s2.w as usize + 1) as f32;
                        }
                        quads.push(Quad {
                            tid,
                            x0: gx + x,
                            y0: baseline + sp.dy * k,
                            x1: gx + x + sp.w as f32 * k,
                            y1: baseline + (sp.dy + sp.h as f32) * k,
                            u0: u / size[0] as f32,
                            v0: 0.0,
                            u1: (u + sp.w as f32) / size[0] as f32,
                            v1: sp.h as f32 / size[1] as f32,
                            color: if sp.tint { color } else { Color32::WHITE },
                            base: baseline,
                            italic: false,
                        });
                    }
                    Kind::Blank => {}
                }
            }
            y += h;
        }
    });
    #[cfg(windows)]
    if !dw_quads.is_empty() {
        if let Some(shared) = dw_shared {
            dw_gl::emit(ctx, p, &dw_quads, shared);
        }
    }
    let _ = list;
    emit_quads(p, &quads);
    y - pos.y
}

/// Paints (in one colour) the laid text rows `range`, or only the glyphs `only` accepts.
#[allow(clippy::too_many_arguments)]
pub fn paint_selected_pub(ctx: &Context, p: &Painter, f: F, laid: &Laid, range: Range<usize>, only: Option<&dyn Fn(usize) -> bool>, color: Color32, pos: Pos2, line_h: Option<f32>) -> f32 {
    paint_selected(ctx, p, f, laid, range, only, color, pos, line_h, Deco::default())
}

/// Adds the glyphs of laid text rows `range` (all, or only those with index in `only`).
#[allow(clippy::too_many_arguments)]
fn paint_selected(ctx: &Context, p: &Painter, f: F, laid: &Laid, range: Range<usize>, only: Option<&dyn Fn(usize) -> bool>, color: Color32, pos: Pos2, line_h: Option<f32>, deco: Deco) -> f32 {
    let s = ctx.pixels_per_point();
    let mut quads: Vec<Quad> = Vec::new();
    #[cfg(windows)]
    let mut dw_quads: Vec<dw_gl::DwQuad> = Vec::new();
    #[cfg(windows)]
    let mut dw_shared: Option<Arc<Mutex<dw_gl::DwShared>>> = None;
    let mut y = pos.y;
    let bold_off = |px: f32| px * (1.0 / 24.0 + (px.clamp(9.0, 26.0) - 9.0) / 17.0 * (1.0 / 32.0 - 1.0 / 24.0));
    let sim: u32 = (deco.bold as u32) | ((deco.italic as u32) << 1);
    let list = &fonts().lists[f.fam as usize];
    with_engine(ctx, |eng, ctx| {
        #[cfg(windows)]
        {
            dw_shared = Some(Arc::clone(&eng.dw));
        }
        for r in laid.rows[range].iter() {
            let h = line_h.unwrap_or(r.asc + r.desc);
            let baseline_raw = y + (h - (r.asc + r.desc)) / 2.0 + r.asc;
            let baseline = snap(baseline_raw, s);
            let iy = (baseline_raw * s + 0.5).floor();
            if color.a() == 0 {
                y += h;
                continue;
            }
            for (k, &x) in r.xs.iter().enumerate() {
                let gi = r.start + k;
                if only.map_or(false, |keep| !keep(gi)) {
                    continue;
                }
                let g = &laid.glyphs[gi];
                let gx = pos.x + x;
                match g.kind {
                    Kind::Font { face, gid } => {
                        #[cfg(windows)]
                        if let Some(face_ref) = list.get(face as usize) {
                            if face_ref.path.is_some() {
                                let dx = gx * s;
                                let ix = (dx + 0.125).floor();
                                let q = (((dx + 0.125) - ix) * 4.0).floor().clamp(0.0, 3.0) as u8;
                                let mut dw = eng.dw.lock();
                                let gr = dw.raster(f, face, face_ref, gid, g.adv, q, sim, s);
                                if gr.w > 0 {
                                    let t = dw.atlases[gr.atlas].size as f32;
                                    dw_quads.push(dw_gl::DwQuad {
                                        atlas: gr.atlas,
                                        px0: ix + gr.left as f32,
                                        py0: iy + gr.top as f32,
                                        px1: ix + (gr.left + gr.w as i32) as f32,
                                        py1: iy + (gr.top + gr.h as i32) as f32,
                                        u0: gr.x as f32 / t,
                                        v0: gr.y as f32 / t,
                                        u1: (gr.x + gr.w) as f32 / t,
                                        v1: (gr.y + gr.h) as f32 / t,
                                        color,
                                    });
                                }
                                continue;
                            }
                        }
                        let sub = (((gx - gx.floor()) * 64.0).floor() as u8).min(63);
                        let r = eng.raster(ctx, f, face, gid, sub, s);
                        if r.w == 0 {
                            continue;
                        }
                        let tid = eng.atlases[r.atlas].tex.id();
                        let t = eng.atlases[r.atlas].size as f32;
                        let q = Quad {
                            tid,
                            x0: gx + r.ox / s,
                            y0: baseline + r.oy / s,
                            x1: gx + (r.ox + r.w as f32) / s,
                            y1: baseline + (r.oy + r.h as f32) / s,
                            u0: r.x as f32 / t,
                            v0: r.y as f32 / t,
                            u1: (r.x + r.w) as f32 / t,
                            v1: (r.y + r.h) as f32 / t,
                            color,
                            base: baseline,
                            italic: deco.italic,
                        };
                        if deco.bold {
                            let mut b = q;
                            b.x0 += bold_off(f.px);
                            b.x1 += bold_off(f.px);
                            quads.push(b);
                        }
                        quads.push(q);
                    }
                    Kind::Sprite(sp) => {
                        let (tid, size) = eng.sprite_tex(ctx);
                        let k = f.px / sp.px;
                        let x = sp.dx * k;
                        let mut u = 0.0;
                        for s2 in SPRITES {
                            if std::ptr::eq(s2, sp) {
                                break;
                            }
                            u += (s2.w as usize + 1) as f32;
                        }
                        quads.push(Quad {
                            tid,
                            x0: gx + x,
                            y0: baseline + sp.dy * k,
                            x1: gx + x + sp.w as f32 * k,
                            y1: baseline + (sp.dy + sp.h as f32) * k,
                            u0: u / size[0] as f32,
                            v0: 0.0,
                            u1: (u + sp.w as f32) / size[0] as f32,
                            v1: sp.h as f32 / size[1] as f32,
                            color: if sp.tint { color } else { Color32::WHITE },
                            base: baseline,
                            italic: false,
                        });
                    }
                    Kind::Blank => {}
                }
            }
            y += h;
        }
    });
    #[cfg(windows)]
    if !dw_quads.is_empty() {
        if let Some(shared) = dw_shared {
            dw_gl::emit(ctx, p, &dw_quads, shared);
        }
    }
    let _ = (list, sim);
    emit_quads(p, &quads);
    y - pos.y
}

/// Turns the glyph quads of one paint call into meshes (one per texture), skipping the clipped.
fn emit_quads(p: &Painter, quads: &[Quad]) {
    let clip = p.clip_rect();
    // One mesh per texture.
    let mut meshes: Vec<(TextureId, Mesh)> = Vec::new();
    for q in quads {
        if q.x1 < clip.left() || q.x0 > clip.right() || q.y1 < clip.top() || q.y0 > clip.bottom() {
            continue;
        }
        let mesh = match meshes.iter_mut().find(|(t, _)| *t == q.tid) {
            Some((_, m)) => m,
            None => {
                meshes.push((q.tid, Mesh::with_texture(q.tid)));
                &mut meshes.last_mut().unwrap().1
            }
        };
        let idx = mesh.vertices.len() as u32;
        mesh.add_triangle(idx, idx + 1, idx + 2);
        mesh.add_triangle(idx + 2, idx + 1, idx + 3);
        // Synthetic italic: every row leans to the right by 1/4 of its height above the baseline.
        let (ts, bs) = if q.italic { ((q.base - q.y0) * 0.25, (q.base - q.y1) * 0.25) } else { (0.0, 0.0) };
        mesh.vertices.push(Vertex { pos: pt(q.x0 + ts, q.y0), uv: pt(q.u0, q.v0), color: q.color });
        mesh.vertices.push(Vertex { pos: pt(q.x1 + ts, q.y0), uv: pt(q.u1, q.v0), color: q.color });
        mesh.vertices.push(Vertex { pos: pt(q.x0 + bs, q.y1), uv: pt(q.u0, q.v1), color: q.color });
        mesh.vertices.push(Vertex { pos: pt(q.x1 + bs, q.y1), uv: pt(q.u1, q.v1), color: q.color });
    }
    for (_, mesh) in meshes {
        p.add(eframe::egui::Shape::mesh(mesh));
    }
}

/// Paints one line of text whose top-left corner is `pos`. Returns its width.
pub fn paint_text(ctx: &Context, p: &Painter, text: &str, f: F, color: Color32, pos: Pos2) -> f32 {
    let glyphs = shape(text, f);
    let laid = layout(&glyphs, f, Wrap::None, 0.0);
    paint_block(ctx, p, f, &laid, 0..laid.rows.len(), color, pos, None, Deco::default());
    laid.rows[0].width
}

/// One pixel of a device screen, in points.
pub fn px(ctx: &Context) -> f32 {
    1.0 / ctx.pixels_per_point()
}

#[cfg(windows)]
mod dw_gl {
    use std::collections::HashMap;
    use std::sync::Arc;

    use eframe::egui::{Color32, Context, PaintCallback, Painter, Shape};
    use eframe::egui_glow;
    use eframe::glow::{self, HasContext};
    use parking_lot::Mutex;

    use super::{F, Face};

    const DW_ATLAS: usize = 1024;

    #[derive(Clone, Copy, PartialEq, Eq, Hash)]
    struct DwKey {
        fam: u8,
        face: u8,
        gid: u16,
        px: u32,
        scale: u32,
        /// Quarter-pixel phase (0..4).
        q: u8,
        /// DirectWrite font simulation flags (0 none, 1 bold, 2 oblique, 3 both).
        sim: u8,
    }

    #[derive(Clone, Copy)]
    pub struct DwRaster {
        pub atlas: usize,
        pub x: u16,
        pub y: u16,
        pub w: u16,
        pub h: u16,
        pub left: i32,
        pub top: i32,
    }

    const DW_EMPTY: DwRaster = DwRaster { atlas: 0, x: 0, y: 0, w: 0, h: 0, left: 0, top: 0 };

    pub struct DwAtlas {
        pub size: usize,
        rgba: Vec<u8>,
        cursor: (usize, usize),
        row_h: usize,
        dirty: Option<(usize, usize, usize, usize)>,
        gl_tex: Option<glow::Texture>,
    }

    impl DwAtlas {
        fn new() -> Self {
            Self {
                size: DW_ATLAS,
                rgba: vec![0u8; DW_ATLAS * DW_ATLAS * 4],
                cursor: (1, 1),
                row_h: 0,
                dirty: None,
                gl_tex: None,
            }
        }

        fn alloc(&mut self, w: usize, h: usize) -> Option<(usize, usize)> {
            let (mut x, mut y) = self.cursor;
            if x + w + 1 > self.size {
                x = 1;
                y += self.row_h + 1;
                self.row_h = 0;
            }
            if y + h + 1 > self.size {
                return None;
            }
            self.cursor = (x + w + 1, y);
            self.row_h = self.row_h.max(h);
            self.dirty = Some(match self.dirty {
                Some((a, b, c, d)) => (a.min(x), b.min(y), c.max(x + w), d.max(y + h)),
                None => (x, y, x + w, y + h),
            });
            Some((x, y))
        }
    }

    struct Prog {
        id: glow::Program,
        u_screen_px: Option<glow::UniformLocation>,
        u_atlas: Option<glow::UniformLocation>,
        u_lut: Option<glow::UniformLocation>,
    }

    struct GlRes {
        dual: Option<Prog>,
        pass1: Option<Prog>,
        pass2: Option<Prog>,
        vao: glow::VertexArray,
        vbo: glow::Buffer,
        ebo: glow::Buffer,
        lut_tex: glow::Texture,
        scratch: Vec<u8>,
    }

    #[derive(Default)]
    pub struct DwShared {
        cache: HashMap<DwKey, DwRaster>,
        pub atlases: Vec<DwAtlas>,
        gl: Option<GlRes>,
    }

    // SAFETY: `glow::Texture` / `Program` / `Buffer` / `VertexArray` are opaque GL handles (u32 /
    // NonZeroU32) on native desktop GL, and GL calls only run inside the paint callback on the GL thread.
    unsafe impl Send for DwShared {}
    unsafe impl Sync for DwShared {}

    impl DwShared {
        pub fn destroy(&mut self, gl: &glow::Context) {
            unsafe {
                for a in &mut self.atlases {
                    if let Some(t) = a.gl_tex.take() {
                        gl.delete_texture(t);
                    }
                }
                if let Some(res) = self.gl.take() {
                    if let Some(p) = res.dual {
                        gl.delete_program(p.id);
                    }
                    if let Some(p) = res.pass1 {
                        gl.delete_program(p.id);
                    }
                    if let Some(p) = res.pass2 {
                        gl.delete_program(p.id);
                    }
                    gl.delete_texture(res.lut_tex);
                    gl.delete_buffer(res.vbo);
                    gl.delete_buffer(res.ebo);
                    gl.delete_vertex_array(res.vao);
                }
            }
        }

        pub fn raster(&mut self, f: F, face_idx: u8, face_ref: &Face, gid: u16, adv: f32, q: u8, sim: u32, s: f32) -> DwRaster {
            let sim = sim | face_ref.dw_sim;
            let key = DwKey { fam: f.fam as u8, face: face_idx, gid, px: f.px.to_bits(), scale: s.to_bits(), q, sim: sim as u8 };
            if let Some(&r) = self.cache.get(&key) {
                return r;
            }
            let mut r = DW_EMPTY;
            if let Some((ref path, index)) = face_ref.path {
                if let Some(dwface) = crate::dwrite::face(path, index, sim) {
                    let px_dev = f.px * s;
                    let params = crate::dwrite::Params {
                        mode: face_ref.dw_mode(px_dev),
                        measure: 0,
                        gridfit: 0,
                        aa: 0,
                    };
                    if let Some(bmp) = crate::dwrite::glyph(&dwface, gid, px_dev, adv * s, q as f32 * 0.25, params) {
                        if bmp.w > 0 && bmp.h > 0 {
                            let mut slot = None;
                            for ai in 0..16 {
                                while self.atlases.len() <= ai {
                                    self.atlases.push(DwAtlas::new());
                                }
                                if let Some(p) = self.atlases[ai].alloc(bmp.w, bmp.h) {
                                    slot = Some((ai, p));
                                    break;
                                }
                            }
                            if let Some((ai, (ax, ay))) = slot {
                                let a = &mut self.atlases[ai];
                                for gy in 0..bmp.h {
                                    let dst_row = ((ay + gy) * a.size + ax) * 4;
                                    let src_row = gy * bmp.w * 3;
                                    for gx in 0..bmp.w {
                                        let d = dst_row + gx * 4;
                                        let o = src_row + gx * 3;
                                        a.rgba[d] = bmp.cov[o];
                                        a.rgba[d + 1] = bmp.cov[o + 1];
                                        a.rgba[d + 2] = bmp.cov[o + 2];
                                        a.rgba[d + 3] = 255;
                                    }
                                }
                                r = DwRaster {
                                    atlas: ai,
                                    x: ax as u16,
                                    y: ay as u16,
                                    w: bmp.w as u16,
                                    h: bmp.h as u16,
                                    left: bmp.left,
                                    top: bmp.top,
                                };
                            }
                        }
                    }
                }
            }
            self.cache.insert(key, r);
            r
        }
    }

    #[derive(Clone, Copy)]
    pub struct DwQuad {
        pub atlas: usize,
        pub px0: f32,
        pub py0: f32,
        pub px1: f32,
        pub py1: f32,
        pub u0: f32,
        pub v0: f32,
        pub u1: f32,
        pub v1: f32,
        pub color: Color32,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct DwVert {
        pos: [f32; 2],
        uv: [f32; 2],
        color: [f32; 4],
        lut: [f32; 3],
    }

    struct DwBatch {
        atlas: usize,
        verts: Vec<DwVert>,
        indices: Vec<u32>,
    }

    fn srgb_to_linear(v: f32) -> f32 {
        if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
    }

    fn linear_to_srgb(v: f32) -> f32 {
        if v <= 0.0031308 { v * 12.92 } else { 1.055 * v.powf(1.0 / 2.4) - 0.055 }
    }

    /// Builds the 256x16 R8 mask pre-blend LUT matching Skia's `SkTMaskGamma<3,3,3>` with sRGB
    /// transfer and contrast 1.0, plus RGB565 quantization (`rows 0..8` = 5-bit for R/B,
    /// `rows 8..16` = 6-bit for G).
    pub(super) fn build_lut() -> Vec<u8> {
        const CONTRAST: f32 = 1.0;
        let mut raw_luts = [[0u8; 256]; 8];
        for b in 0..8usize {
            let base = b << 5;
            let src_i = base | (base >> 3) | (base >> 6);
            let src = src_i as f32 / 255.0;
            let lin_src = srgb_to_linear(src);
            let dst = 1.0 - src;
            let lin_dst = srgb_to_linear(dst);
            let adj = CONTRAST * lin_dst;
            if (src - dst).abs() < 1.0 / 256.0 {
                for i in 0..256 {
                    let raw = i as f32 / 255.0;
                    let srca = raw + (1.0 - raw) * adj * raw;
                    raw_luts[b][i] = (255.0 * srca).round().clamp(0.0, 255.0) as u8;
                }
            } else {
                for i in 0..256 {
                    let raw = i as f32 / 255.0;
                    let srca = raw + (1.0 - raw) * adj * raw;
                    let dsta = 1.0 - srca;
                    let out = linear_to_srgb(lin_src * srca + dsta * lin_dst);
                    let res = (out - dst) / (src - dst);
                    raw_luts[b][i] = (255.0 * res).round().clamp(0.0, 255.0) as u8;
                }
            }
        }
        let mut tex = vec![0u8; 256 * 16];
        for b in 0..8 {
            for i in 0..256 {
                let t = raw_luts[b][i];
                let m5 = ((t >> 3) as f32 * 255.0 / 31.0).round() as u8;
                let m6 = ((t >> 2) as f32 * 255.0 / 63.0).round() as u8;
                tex[b * 256 + i] = m5;
                tex[(8 + b) * 256 + i] = m6;
            }
        }
        tex
    }

    const VERT_SRC: &str = r#"#version 330 core
layout(location = 0) in vec2 a_pos;
layout(location = 1) in vec2 a_uv;
layout(location = 2) in vec4 a_color;
layout(location = 3) in vec3 a_lut;
uniform vec2 u_screen_px;
out vec2 v_uv;
out vec4 v_color;
out vec3 v_lut;
void main() {
    vec2 ndc = vec2(2.0 * a_pos.x / u_screen_px.x - 1.0, 1.0 - 2.0 * a_pos.y / u_screen_px.y);
    gl_Position = vec4(ndc, 0.0, 1.0);
    v_uv = a_uv;
    v_color = a_color;
    v_lut = a_lut;
}
"#;

    const FRAG_DUAL_SRC: &str = r#"#version 330 core
uniform sampler2D u_atlas;
uniform sampler2D u_lut;
in vec2 v_uv;
in vec4 v_color;
in vec3 v_lut;
layout(location = 0, index = 0) out vec4 o_src;
layout(location = 0, index = 1) out vec4 o_cov;
void main() {
    vec3 raw = texture(u_atlas, v_uv).rgb;
    vec3 u = (raw * 255.0 + 0.5) / 256.0;
    vec3 m = vec3(
        texture(u_lut, vec2(u.r, (v_lut.r + 0.5) / 16.0)).r,
        texture(u_lut, vec2(u.g, (v_lut.g + 0.5) / 16.0)).r,
        texture(u_lut, vec2(u.b, (v_lut.b + 0.5) / 16.0)).r
    );
    if (m.r == 0.0 && m.g == 0.0 && m.b == 0.0) discard;
    vec3 s = floor(v_color.rgb * m * 255.0 + 0.5) / 255.0;
    vec3 c = m * v_color.a;
    float ca = max(c.r, max(c.g, c.b));
    o_src = vec4(s, ca);
    o_cov = vec4(c, ca);
}
"#;

    const FRAG_PASS1_SRC: &str = r#"#version 330 core
uniform sampler2D u_atlas;
uniform sampler2D u_lut;
in vec2 v_uv;
in vec4 v_color;
in vec3 v_lut;
layout(location = 0) out vec4 o_cov;
void main() {
    vec3 raw = texture(u_atlas, v_uv).rgb;
    vec3 u = (raw * 255.0 + 0.5) / 256.0;
    vec3 m = vec3(
        texture(u_lut, vec2(u.r, (v_lut.r + 0.5) / 16.0)).r,
        texture(u_lut, vec2(u.g, (v_lut.g + 0.5) / 16.0)).r,
        texture(u_lut, vec2(u.b, (v_lut.b + 0.5) / 16.0)).r
    );
    if (m.r == 0.0 && m.g == 0.0 && m.b == 0.0) discard;
    vec3 c = m * v_color.a;
    float ca = max(c.r, max(c.g, c.b));
    o_cov = vec4(c, ca);
}
"#;

    const FRAG_PASS2_SRC: &str = r#"#version 330 core
uniform sampler2D u_atlas;
uniform sampler2D u_lut;
in vec2 v_uv;
in vec4 v_color;
in vec3 v_lut;
layout(location = 0) out vec4 o_src;
void main() {
    vec3 raw = texture(u_atlas, v_uv).rgb;
    vec3 u = (raw * 255.0 + 0.5) / 256.0;
    vec3 m = vec3(
        texture(u_lut, vec2(u.r, (v_lut.r + 0.5) / 16.0)).r,
        texture(u_lut, vec2(u.g, (v_lut.g + 0.5) / 16.0)).r,
        texture(u_lut, vec2(u.b, (v_lut.b + 0.5) / 16.0)).r
    );
    if (m.r == 0.0 && m.g == 0.0 && m.b == 0.0) discard;
    vec3 s = floor(v_color.rgb * m * 255.0 + 0.5) / 255.0;
    vec3 c = m * v_color.a;
    float ca = max(c.r, max(c.g, c.b));
    o_src = vec4(s, ca);
}
"#;

    unsafe fn compile_prog(gl: &glow::Context, vs_src: &str, fs_src: &str) -> Option<Prog> {
        let vs = gl.create_shader(glow::VERTEX_SHADER).ok()?;
        gl.shader_source(vs, vs_src);
        gl.compile_shader(vs);
        if !gl.get_shader_compile_status(vs) {
            tracing::warn!("dw text vs: {}", gl.get_shader_info_log(vs));
            gl.delete_shader(vs);
            return None;
        }
        let fs = gl.create_shader(glow::FRAGMENT_SHADER).ok()?;
        gl.shader_source(fs, fs_src);
        gl.compile_shader(fs);
        if !gl.get_shader_compile_status(fs) {
            tracing::warn!("dw text fs: {}", gl.get_shader_info_log(fs));
            gl.delete_shader(vs);
            gl.delete_shader(fs);
            return None;
        }
        let prog = gl.create_program().ok()?;
        gl.attach_shader(prog, vs);
        gl.attach_shader(prog, fs);
        gl.link_program(prog);
        gl.delete_shader(vs);
        gl.delete_shader(fs);
        if !gl.get_program_link_status(prog) {
            tracing::warn!("dw text link: {}", gl.get_program_info_log(prog));
            gl.delete_program(prog);
            return None;
        }
        let u_screen_px = gl.get_uniform_location(prog, "u_screen_px");
        let u_atlas = gl.get_uniform_location(prog, "u_atlas");
        let u_lut = gl.get_uniform_location(prog, "u_lut");
        Some(Prog { id: prog, u_screen_px, u_atlas, u_lut })
    }

    unsafe fn init_gl(gl: &glow::Context) -> Option<GlRes> {
        let dual = compile_prog(gl, VERT_SRC, FRAG_DUAL_SRC);
        let (pass1, pass2) = if dual.is_some() {
            (None, None)
        } else {
            (compile_prog(gl, VERT_SRC, FRAG_PASS1_SRC), compile_prog(gl, VERT_SRC, FRAG_PASS2_SRC))
        };
        if dual.is_none() && (pass1.is_none() || pass2.is_none()) {
            return None;
        }
        let vao = gl.create_vertex_array().ok()?;
        let vbo = gl.create_buffer().ok()?;
        let ebo = gl.create_buffer().ok()?;
        gl.bind_vertex_array(Some(vao));
        gl.bind_buffer(glow::ARRAY_BUFFER, Some(vbo));
        gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, Some(ebo));
        let stride = std::mem::size_of::<DwVert>() as i32;
        gl.enable_vertex_attrib_array(0);
        gl.vertex_attrib_pointer_f32(0, 2, glow::FLOAT, false, stride, 0);
        gl.enable_vertex_attrib_array(1);
        gl.vertex_attrib_pointer_f32(1, 2, glow::FLOAT, false, stride, 8);
        gl.enable_vertex_attrib_array(2);
        gl.vertex_attrib_pointer_f32(2, 4, glow::FLOAT, false, stride, 16);
        gl.enable_vertex_attrib_array(3);
        gl.vertex_attrib_pointer_f32(3, 3, glow::FLOAT, false, stride, 32);
        gl.bind_vertex_array(None);

        let lut = build_lut();
        let lut_tex = gl.create_texture().ok()?;
        gl.bind_texture(glow::TEXTURE_2D, Some(lut_tex));
        gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MIN_FILTER, glow::NEAREST as i32);
        gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MAG_FILTER, glow::NEAREST as i32);
        gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE as i32);
        gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE as i32);
        gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 1);
        gl.tex_image_2d(
            glow::TEXTURE_2D,
            0,
            glow::R8 as i32,
            256,
            16,
            0,
            glow::RED,
            glow::UNSIGNED_BYTE,
            glow::PixelUnpackData::Slice(Some(&lut)),
        );
        gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 4);
        gl.bind_texture(glow::TEXTURE_2D, None);

        Some(GlRes { dual, pass1, pass2, vao, vbo, ebo, lut_tex, scratch: Vec::new() })
    }

    unsafe fn sync_atlas(gl: &glow::Context, a: &mut DwAtlas, scratch: &mut Vec<u8>) -> Option<glow::Texture> {
        if let Some(tex) = a.gl_tex {
            if let Some((x0, y0, x1, y1)) = a.dirty.take() {
                let w = x1 - x0;
                let h = y1 - y0;
                scratch.clear();
                scratch.reserve(w * h * 4);
                for y in y0..y1 {
                    let row = (y * a.size + x0) * 4;
                    scratch.extend_from_slice(&a.rgba[row..row + w * 4]);
                }
                gl.bind_texture(glow::TEXTURE_2D, Some(tex));
                gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 4);
                gl.tex_sub_image_2d(
                    glow::TEXTURE_2D,
                    0,
                    x0 as i32,
                    y0 as i32,
                    w as i32,
                    h as i32,
                    glow::RGBA,
                    glow::UNSIGNED_BYTE,
                    glow::PixelUnpackData::Slice(Some(scratch)),
                );
            }
            return Some(tex);
        }
        let tex = gl.create_texture().ok()?;
        gl.bind_texture(glow::TEXTURE_2D, Some(tex));
        gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MIN_FILTER, glow::NEAREST as i32);
        gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MAG_FILTER, glow::NEAREST as i32);
        gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE as i32);
        gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE as i32);
        gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 4);
        gl.tex_image_2d(
            glow::TEXTURE_2D,
            0,
            glow::RGBA8 as i32,
            a.size as i32,
            a.size as i32,
            0,
            glow::RGBA,
            glow::UNSIGNED_BYTE,
            glow::PixelUnpackData::Slice(Some(&a.rgba)),
        );
        a.dirty = None;
        a.gl_tex = Some(tex);
        Some(tex)
    }

    fn color_to_dw(color: Color32) -> ([f32; 4], [f32; 3]) {
        let a = color.a();
        let (ur, ug, ub) = if a == 255 {
            (color.r(), color.g(), color.b())
        } else if a == 0 {
            (0, 0, 0)
        } else {
            let a32 = a as u32;
            let un = |c: u8| ((c as u32 * 255 + a32 / 2) / a32).min(255) as u8;
            (un(color.r()), un(color.g()), un(color.b()))
        };
        let premul = [
            color.r() as f32 / 255.0,
            color.g() as f32 / 255.0,
            color.b() as f32 / 255.0,
            a as f32 / 255.0,
        ];
        let lut = [(ur >> 5) as f32, 8.0 + (ug >> 5) as f32, (ub >> 5) as f32];
        (premul, lut)
    }

    pub fn emit(ctx: &Context, p: &Painter, quads: &[DwQuad], shared: Arc<Mutex<DwShared>>) {
        let clip = p.clip_rect();
        if !clip.is_positive() {
            return;
        }
        let s = ctx.pixels_per_point();
        let (cl, ct, cr, cb) = (clip.left() * s, clip.top() * s, clip.right() * s, clip.bottom() * s);
        let mut batches: Vec<DwBatch> = Vec::new();
        for q in quads {
            if q.px1 <= cl || q.px0 >= cr || q.py1 <= ct || q.py0 >= cb || q.color.a() == 0 {
                continue;
            }
            let batch = match batches.iter_mut().find(|b| b.atlas == q.atlas) {
                Some(b) => b,
                None => {
                    batches.push(DwBatch { atlas: q.atlas, verts: Vec::new(), indices: Vec::new() });
                    batches.last_mut().unwrap()
                }
            };
            let (color, lut) = color_to_dw(q.color);
            let idx = batch.verts.len() as u32;
            batch.indices.extend_from_slice(&[idx, idx + 1, idx + 2, idx + 2, idx + 1, idx + 3]);
            batch.verts.push(DwVert { pos: [q.px0, q.py0], uv: [q.u0, q.v0], color, lut });
            batch.verts.push(DwVert { pos: [q.px1, q.py0], uv: [q.u1, q.v0], color, lut });
            batch.verts.push(DwVert { pos: [q.px0, q.py1], uv: [q.u0, q.v1], color, lut });
            batch.verts.push(DwVert { pos: [q.px1, q.py1], uv: [q.u1, q.v1], color, lut });
        }
        if batches.is_empty() {
            return;
        }
        let batches = Arc::new(batches);
        let cb = egui_glow::CallbackFn::new(move |info, painter| {
            let gl = painter.gl();
            let mut st = shared.lock();
            if st.gl.is_none() {
                st.gl = unsafe { init_gl(gl) };
            }
            let DwShared { ref mut atlases, gl: ref mut gl_opt, .. } = *st;
            let Some(res) = gl_opt.as_mut() else { return };
            let sw = info.screen_size_px[0] as f32;
            let sh = info.screen_size_px[1] as f32;
            unsafe {
                gl.viewport(0, 0, info.screen_size_px[0] as i32, info.screen_size_px[1] as i32);
                gl.disable(glow::CULL_FACE);
                gl.disable(glow::DEPTH_TEST);
                gl.enable(glow::BLEND);
                gl.blend_equation_separate(glow::FUNC_ADD, glow::FUNC_ADD);
                gl.bind_vertex_array(Some(res.vao));
                gl.active_texture(glow::TEXTURE1);
                gl.bind_texture(glow::TEXTURE_2D, Some(res.lut_tex));

                for b in batches.iter() {
                    let Some(atlas) = atlases.get_mut(b.atlas) else { continue };
                    gl.active_texture(glow::TEXTURE0);
                    let Some(atlas_tex) = sync_atlas(gl, atlas, &mut res.scratch) else { continue };
                    gl.bind_texture(glow::TEXTURE_2D, Some(atlas_tex));

                    let vbytes = std::slice::from_raw_parts(b.verts.as_ptr() as *const u8, std::mem::size_of_val(b.verts.as_slice()));
                    let ibytes = std::slice::from_raw_parts(b.indices.as_ptr() as *const u8, std::mem::size_of_val(b.indices.as_slice()));
                    gl.bind_buffer(glow::ARRAY_BUFFER, Some(res.vbo));
                    gl.buffer_data_u8_slice(glow::ARRAY_BUFFER, vbytes, glow::STREAM_DRAW);
                    gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, Some(res.ebo));
                    gl.buffer_data_u8_slice(glow::ELEMENT_ARRAY_BUFFER, ibytes, glow::STREAM_DRAW);

                    let count = b.indices.len() as i32;
                    if let Some(ref prog) = res.dual {
                        gl.use_program(Some(prog.id));
                        gl.uniform_2_f32(prog.u_screen_px.as_ref(), sw, sh);
                        gl.uniform_1_i32(prog.u_atlas.as_ref(), 0);
                        gl.uniform_1_i32(prog.u_lut.as_ref(), 1);
                        gl.blend_func_separate(glow::ONE, glow::ONE_MINUS_SRC1_COLOR, glow::ONE, glow::ONE_MINUS_SRC1_ALPHA);
                        gl.draw_elements(glow::TRIANGLES, count, glow::UNSIGNED_INT, 0);
                    } else if let (Some(ref p1), Some(ref p2)) = (&res.pass1, &res.pass2) {
                        gl.use_program(Some(p1.id));
                        gl.uniform_2_f32(p1.u_screen_px.as_ref(), sw, sh);
                        gl.uniform_1_i32(p1.u_atlas.as_ref(), 0);
                        gl.uniform_1_i32(p1.u_lut.as_ref(), 1);
                        gl.blend_func_separate(glow::ZERO, glow::ONE_MINUS_SRC_COLOR, glow::ZERO, glow::ONE_MINUS_SRC_ALPHA);
                        gl.draw_elements(glow::TRIANGLES, count, glow::UNSIGNED_INT, 0);

                        gl.use_program(Some(p2.id));
                        gl.uniform_2_f32(p2.u_screen_px.as_ref(), sw, sh);
                        gl.uniform_1_i32(p2.u_atlas.as_ref(), 0);
                        gl.uniform_1_i32(p2.u_lut.as_ref(), 1);
                        gl.blend_func_separate(glow::ONE, glow::ONE, glow::ONE, glow::ONE);
                        gl.draw_elements(glow::TRIANGLES, count, glow::UNSIGNED_INT, 0);
                    }
                }
                gl.active_texture(glow::TEXTURE0);
                gl.bind_vertex_array(None);
            }
        });
        p.add(Shape::Callback(PaintCallback { rect: ctx.screen_rect(), callback: Arc::new(cb) }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn segoe_metrics_match_the_web_view() {
        let m = metrics(F::sans(16.0));
        assert_eq!((m.asc, m.desc), (17.0, 4.0));
        assert_eq!(metrics(F::sans(13.0)).height(), 17.0);
        assert_eq!(metrics(F::mono(12.0)).height(), 14.0);
    }

    #[test]
    fn advances_match_the_web_view() {
        let g = shape("FerraSSH", F::sans(16.0));
        assert!((g[0].adv - 7.8125).abs() < 1e-3, "{:?}", g[0].adv);
        assert!((g[4].adv - 8.140625).abs() < 1e-3, "{:?}", g[4].adv);
        assert!((shape("root", F::mono(15.0))[0].adv - 8.7890625).abs() < 1e-3);
        assert!((shape("中", F::sans(16.0))[0].adv - 16.0).abs() < 1e-3);
    }

    #[test]
    fn wraps_at_spaces() {
        let f = F::sans(13.0);
        let glyphs = shape("aa bb cc dd", f);
        let laid = layout(&glyphs, f, Wrap::Width(text_width("aa bb cc", f)), 0.0);
        assert_eq!(laid.rows.len(), 2);
        assert_eq!(&laid.glyphs[laid.rows[0].start..laid.rows[0].end].iter().map(|g| g.ch).collect::<String>(), "aa bb cc");
        assert_eq!(laid.rows[0].xs.len(), laid.rows[0].end - laid.rows[0].start);
        assert_eq!(laid.rows[1].xs.len(), laid.rows[1].end - laid.rows[1].start);
    }

    #[test]
    fn wrap_pre_has_no_ghost_glyphs() {
        let f = F::sans(13.0);
        let glyphs = shape("hello world", f);
        let laid = layout(&glyphs, f, Wrap::Pre(text_width("hello wor", f)), 0.0);
        assert_eq!(laid.rows.len(), 2);
        assert_eq!(laid.rows[0].xs.len(), laid.rows[0].end - laid.rows[0].start);
        assert_eq!(laid.rows[0].end - laid.rows[0].start, 5);
        assert_eq!(laid.rows[1].xs.len(), laid.rows[1].end - laid.rows[1].start);
    }

    #[test]
    fn wrap_ellipsis_emits_ellipsis() {
        let f = F::sans(13.0);
        let glyphs = shape("abcdefghij", f);
        let max_w = text_width("abc…", f) + 0.5;
        let laid = layout(&glyphs, f, Wrap::Ellipsis(max_w), 0.0);
        assert_eq!(laid.rows.len(), 1);
        let shown: String = laid.glyphs[laid.rows[0].start..laid.rows[0].end].iter().map(|g| g.ch).collect();
        assert!(shown.ends_with('…'), "expected ellipsis, got {shown:?}");
        assert_eq!(laid.rows[0].xs.len(), laid.rows[0].end - laid.rows[0].start);
    }

    #[cfg(windows)]
    #[test]
    fn dw_lut_endpoints() {
        let lut = dw_gl::build_lut();
        assert_eq!(lut.len(), 256 * 16);
        for row in 0..16 {
            assert_eq!(lut[row * 256], 0);
            assert_eq!(lut[row * 256 + 255], 255);
        }
    }
}
