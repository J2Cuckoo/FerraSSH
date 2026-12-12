//! Glyph rasterizer of the terminal (DirectWrite on Windows).
//!
//! The web UI drew every cell with a canvas `fillText` in WebView2 (Blink + Skia). Skia's
//! DirectWrite scaler renders a glyph with `IDWriteGlyphRunAnalysis` (ClearType 3x1 texture
//! averaged to grey, NATURAL measuring, the rendering mode taken from the font's gasp table,
//! otherwise NATURAL_SYMMETRIC above 20 px or for unhinted fonts) and corrects the mask with its
//! `SkMaskGamma` table for the luminance of the text colour. Blink picks the font of each
//! character: the first family of the CSS list whose weight/style-matched face has the glyph,
//! else the system fallback; synthetic bold / italic are DirectWrite's font simulations.
//!
//! All of that sits behind [`Fonts::raster`], so the rasterizer can be exchanged later: the
//! terminal module only asks for the baseline ([`Fonts::ascent`]) and for glyph bitmaps.

#![allow(non_snake_case)]

use std::rc::Rc;
use std::sync::OnceLock;

/// One rasterized glyph. The ink box is positioned relative to the pen: `left` / `top` are the
/// device pixels from the pen position on the alphabetic baseline to the box's top-left corner.
#[derive(Debug)]
pub struct Glyph {
    pub left: i32,
    pub top: i32,
    pub w: u32,
    pub h: u32,
    /// Averaged ClearType coverage (the mask before the gamma table), row by row.
    pub cov: Vec<u8>,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Style {
    pub bold: bool,
    pub italic: bool,
}

impl Style {
    pub const REG: Style = Style { bold: false, italic: false };

    #[inline]
    pub fn bits(self) -> u8 {
        (self.bold as u8) | ((self.italic as u8) << 1)
    }
}

#[cfg(windows)]
type Set = win::Set;
#[cfg(not(windows))]
struct Set;

/// A resolved font stack at one raster size (device pixels per em).
#[derive(Clone)]
pub struct Fonts {
    set: Rc<Set>,
}

impl Fonts {
    /// The CSS family list (`font_family` of the settings) at `px` raster pixels per em.
    pub fn load(css: &str, px: f32) -> Fonts {
        #[cfg(windows)]
        {
            win::load(css, px)
        }
        #[cfg(not(windows))]
        {
            let _ = (css, px);
            Fonts { set: Rc::new(Set) }
        }
    }

    /// Identifies the stack (for glyph caches).
    pub fn id(&self) -> u64 {
        #[cfg(windows)]
        {
            self.set.id
        }
        #[cfg(not(windows))]
        {
            0
        }
    }

    /// Where the alphabetic baseline lies below the canvas "top" baseline (raster pixels): the em
    /// box ascent Blink derives from the primary font (OS/2 sTypoAscender / sTypoDescender,
    /// normalized to the font size, in 1/64 px steps).
    pub fn ascent(&self) -> f32 {
        #[cfg(windows)]
        {
            self.set.ascent
        }
        #[cfg(not(windows))]
        {
            0.0
        }
    }

    /// The rasterizer: one glyph of the stack. `subx` is the horizontal sub-pixel offset of the
    /// pen in 1/64 raster pixels (0 on the pixel grid).
    pub fn raster(&self, ch: char, st: Style, subx: u8) -> Option<Rc<Glyph>> {
        #[cfg(windows)]
        {
            win::raster(&self.set, ch, st, subx)
        }
        #[cfg(not(windows))]
        {
            let _ = (ch, st, subx);
            None
        }
    }
}

// ---------------------------------------------------------------- Skia's mask gamma

/// `SkComputeLuminance(r, g, b) >> 5`: the table index of a text colour.
pub fn luminance_bucket(rgb: [u8; 3]) -> usize {
    (((rgb[0] as u32 * 54 + rgb[1] as u32 * 183 + rgb[2] as u32 * 19) >> 8) >> 5) as usize
}

/// `SkTMaskGamma_build_correcting_lut` for the text colours of one luminance class (sRGB curve,
/// contrast 1): what Skia turns a raw coverage value into for this colour.
pub fn mask_table(bucket: usize) -> &'static [u8; 256] {
    static TABLES: OnceLock<[[u8; 256]; 8]> = OnceLock::new();
    &TABLES.get_or_init(|| {
        let mut t = [[0u8; 256]; 8];
        for (b, row) in t.iter_mut().enumerate() {
            *row = build_table(scale255(b as u8));
        }
        t
    })[bucket.min(7)]
}

/// `sk_t_scale255<3>`: a 3-bit luminance class stretched to 8 bits.
fn scale255(v: u8) -> u8 {
    ((v as u32) << 5 | (v as u32) << 2 | (v as u32) >> 1) as u8
}

fn build_table(src_i: u8) -> [u8; 256] {
    let to_l = |x: f64| if x <= 0.04045 { x / 12.92 } else { ((x + 0.055) / 1.055).powf(2.4) };
    let from_l = |l: f64| if l <= 0.0031308 { l * 12.92 } else { 1.055 * l.powf(1.0 / 2.4) - 0.055 };
    let src = src_i as f64 / 255.0;
    let dst = 1.0 - src;
    let (lin_src, lin_dst) = (to_l(src), to_l(dst));
    let mut t = [0u8; 256];
    for (i, v) in t.iter_mut().enumerate() {
        let raw = i as f64 / 255.0;
        let srca = raw + (1.0 - raw) * lin_dst * raw;
        let r = if (src - dst).abs() < 1.0 / 256.0 {
            srca
        } else {
            let lin_out = lin_src * srca + (1.0 - srca) * lin_dst;
            (from_l(lin_out) - dst) / (src - dst)
        };
        *v = (255.0 * r + 0.5).clamp(0.0, 255.0) as u8;
    }
    t
}

#[cfg(windows)]
mod win {
    use super::{Glyph, Style};
    use std::cell::RefCell;
    use std::collections::HashMap;
    use std::rc::Rc;

    use windows::core::{BOOL, Interface, PCWSTR, Result};
    use windows::Win32::Foundation::{FALSE, RECT};
    use windows::Win32::Graphics::DirectWrite::*;

    pub(super) struct Family {
        /// Index into `Set.faces` for regular / bold / italic / bold-italic.
        pub faces: [Option<usize>; 4],
    }

    pub(super) struct Face {
        pub face: IDWriteFontFace,
        pub info: Rc<FontInfo>,
        /// Horizontal skew (`m21`) for Blink-style synthetic italic (-0.25) when the family has no real italic face.
        pub skew: f32,
    }

    struct FontInfo {
        /// `maxp.maxSizeOfInstructions != 0`: the font carries TrueType hinting.
        hinted: bool,
        /// gasp version 1 ranges: (max PPEM, behaviour flags).
        gasp: Vec<(u16, u16)>,
        /// OS/2 sTypoAscender / sTypoDescender.
        typo: Option<(i16, i16)>,
    }

    pub(super) struct Set {
        pub id: u64,
        families: Vec<Family>,
        faces: RefCell<Vec<Face>>,
        px: f32,
        pub ascent: f32,
        /// Character → (face, glyph); `None` when no font has it.
        picks: RefCell<HashMap<(char, u8), Option<(usize, u16)>>>,
        /// (face, glyph, sub-pixel x) → bitmap.
        glyphs: RefCell<HashMap<(usize, u16, u8), Option<Rc<Glyph>>>>,
    }

    impl Set {
        pub fn empty() -> Set {
            Set { id: 0, families: Vec::new(), faces: RefCell::new(Vec::new()), px: 0.0, ascent: 0.0, picks: RefCell::new(HashMap::new()), glyphs: RefCell::new(HashMap::new()) }
        }
    }

    struct Dw {
        factory2: IDWriteFactory2,
        coll: IDWriteFontCollection,
        fallback: Option<IDWriteFontFallback>,
        analyzer: IDWriteTextAnalyzer,
        sets: HashMap<(String, u32), Rc<Set>>,
        /// What the font files say, by (path, face index).
        infos: HashMap<(String, u32), Rc<FontInfo>>,
        next_id: u64,
    }

    thread_local! {
        static DW: RefCell<Option<Dw>> = const { RefCell::new(None) };
    }

    impl Dw {
        fn new() -> Option<Dw> {
            unsafe {
                let factory: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED).ok()?;
                let factory2: IDWriteFactory2 = factory.cast().ok()?;
                let mut coll = None;
                factory.GetSystemFontCollection(&mut coll, false).ok()?;
                let coll = coll?;
                let fallback = factory2.GetSystemFontFallback().ok();
                let analyzer = factory.CreateTextAnalyzer().ok()?;
                Some(Dw { factory2, coll, fallback, analyzer, sets: HashMap::new(), infos: HashMap::new(), next_id: 1 })
            }
        }

        fn build(&mut self, css: &str, px: f32) -> Set {
            let mut set = Set { id: self.next_id, families: Vec::new(), faces: RefCell::new(Vec::new()), px, ascent: 0.0, picks: RefCell::new(HashMap::new()), glyphs: RefCell::new(HashMap::new()) };
            self.next_id += 1;
            for name in css_families(css) {
                let fam = if is_generic(&name) { unsafe { self.coll.GetFontFamily(0).ok() } } else { self.family(&name) };
                let Some(fam) = fam else { continue };
                let faces = self.add_family(&fam, &mut set.faces.borrow_mut());
                set.families.push(Family { faces });
            }
            if set.families.is_empty() {
                // Nothing of the list is installed: the last resort, the collection's first family.
                if let Ok(fam) = unsafe { self.coll.GetFontFamily(0) } {
                    let faces = self.add_family(&fam, &mut set.faces.borrow_mut());
                    set.families.push(Family { faces });
                }
            }
            if let Some(i) = set.families.first().and_then(|f| f.faces[0]) {
                let faces = set.faces.borrow();
                let face = &faces[i];
                set.ascent = normalized_ascent(face.info.typo, px, rounded_metrics(&face.face, px));
            }
            set
        }

        /// The four weight / style variants of a family (CSS bold = 700, italic = italic).
        fn add_family(&mut self, fam: &IDWriteFontFamily, faces: &mut Vec<Face>) -> [Option<usize>; 4] {
            let mut out = [None; 4];
            let variants = [Style { bold: false, italic: false }, Style { bold: true, italic: false }, Style { bold: false, italic: true }, Style { bold: true, italic: true }];
            for (i, st) in variants.iter().enumerate() {
                let (weight, style) = match_style(*st);
                let Ok(mut font) = (unsafe { fam.GetFirstMatchingFont(weight, DWRITE_FONT_STRETCH_NORMAL, style) }) else { continue };
                let mut skew = 0.0f32;
                if st.italic && (unsafe { font.GetSimulations() }.0 & DWRITE_FONT_SIMULATIONS_OBLIQUE.0) != 0 {
                    // Blink slants synthetic italic by skewX = -0.25 (14 deg) via the transform matrix
                    // instead of DirectWrite's 20-deg oblique simulation.
                    if let Ok(upright) = unsafe { fam.GetFirstMatchingFont(weight, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL) } {
                        font = upright;
                        skew = -0.25;
                    }
                }
                let Ok(face) = (unsafe { font.CreateFontFace() }) else { continue };
                let info = self.info_of(&face);
                out[i] = Some(faces.len());
                faces.push(Face { face, info, skew });
            }
            out
        }

        fn family(&self, name: &str) -> Option<IDWriteFontFamily> {
            let wide: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
            let (mut idx, mut exists) = (0u32, BOOL(0));
            unsafe {
                self.coll.FindFamilyName(PCWSTR(wide.as_ptr()), &mut idx, &mut exists).ok()?;
            }
            if !exists.as_bool() {
                return None;
            }
            unsafe { self.coll.GetFontFamily(idx) }.ok()
        }

        fn info_of(&mut self, face: &IDWriteFontFace) -> Rc<FontInfo> {
            let key = face_file(face).unwrap_or_default();
            if let Some(i) = self.infos.get(&key) {
                return i.clone();
            }
            // `IDWriteFontFace::TryGetFontTable` answers "not found" for every tag on some
            // systems, so the tables are read from the font file itself.
            let info = Rc::new(std::fs::read(&key.0).map(|data| font_info(&data, key.1)).unwrap_or(FontInfo { hinted: false, gasp: Vec::new(), typo: None }));
            self.infos.insert(key, info.clone());
            info
        }

        /// The first family of the list whose font for this style has the character, else the
        /// system fallback (what Blink's font fallback list does for a one-character run).
        fn pick(&mut self, set: &Set, ch: char, st: Style) -> Option<(usize, u16)> {
            if let Some(r) = set.picks.borrow().get(&(ch, st.bits())) {
                return *r;
            }
            let mut r = None;
            for fam in &set.families {
                let Some(fi) = fam.faces[st.bits() as usize].or(fam.faces[0]) else { continue };
                if let Some(gid) = glyph_of(&self.analyzer, &set.faces.borrow()[fi].face, ch) {
                    r = Some((fi, gid));
                    break;
                }
            }
            if r.is_none() {
                if let Some((face, info, skew)) = self.fallback_font(ch, st) {
                    if let Some(gid) = glyph_of(&self.analyzer, &face, ch) {
                        let mut faces = set.faces.borrow_mut();
                        r = Some((faces.len(), gid));
                        faces.push(Face { face, info, skew });
                    }
                }
            }
            set.picks.borrow_mut().insert((ch, st.bits()), r);
            r
        }

        fn fallback_font(&mut self, ch: char, st: Style) -> Option<(IDWriteFontFace, Rc<FontInfo>, f32)> {
            let fb = self.fallback.as_ref()?;
            let mut units = [0u16; 2];
            let n = ch.encode_utf16(&mut units).len() as u32;
            let src: IDWriteTextAnalysisSource = Source { text: units[..n as usize].to_vec(), locale: "zh-CN\0".encode_utf16().collect() }.into();
            let (weight, style) = match_style(st);
            let (mut mapped, mut font, mut scale) = (0u32, None, 0.0f32);
            unsafe {
                fb.MapCharacters(&src, 0, n, &self.coll, PCWSTR::null(), weight, style, DWRITE_FONT_STRETCH_NORMAL, &mut mapped, &mut font, &mut scale).ok()?;
            }
            let face = (unsafe { font?.CreateFontFace() }).ok()?;
            let info = self.info_of(&face);
            Some((face, info, 0.0))
        }
    }

    pub(super) fn load(css: &str, px: f32) -> super::Fonts {
        let set = DW.with(|cell| {
            let mut slot = cell.borrow_mut();
            if slot.is_none() {
                *slot = Dw::new();
            }
            let dw = slot.as_mut()?;
            let key = (css.to_owned(), px.to_bits());
            if let Some(s) = dw.sets.get(&key) {
                return Some(s.clone());
            }
            let set = Rc::new(dw.build(css, px));
            dw.sets.insert(key, set.clone());
            Some(set)
        });
        super::Fonts { set: set.unwrap_or_else(|| Rc::new(Set::empty())) }
    }

    /// The rasterizer entry point (cached per stack, character, style and sub-pixel position).
    pub(super) fn raster(set: &Set, ch: char, st: Style, subx: u8) -> Option<Rc<Glyph>> {
        DW.with(|cell| {
            let mut slot = cell.borrow_mut();
            let dw = slot.as_mut()?;
            let (fi, gid) = dw.pick(set, ch, st)?;
            let key = (fi, gid, subx);
            if let Some(g) = set.glyphs.borrow().get(&key) {
                return g.clone();
            }
            let g = {
                let faces = set.faces.borrow();
                let f = &faces[fi];
                rasterize(&dw.factory2, &f.face, &f.info, set.px, gid, subx, f.skew).map(Rc::new)
            };
            set.glyphs.borrow_mut().insert(key, g.clone());
            g
        })
    }

    /// Maps one character to its shaped glyph id in `face`. Runs default OpenType GSUB shaping
    /// (e.g. `rclt`, which Cascadia Mono uses to substitute the em-box-aligned block elements).
    fn glyph_of(analyzer: &IDWriteTextAnalyzer, face: &IDWriteFontFace, ch: char) -> Option<u16> {
        let mut gid = [0u16];
        let cp = [ch as u32];
        unsafe {
            face.GetGlyphIndices(cp.as_ptr(), 1, gid.as_mut_ptr()).ok()?;
        }
        if gid[0] == 0 {
            return None;
        }
        let mut units = [0u16; 3];
        let n = ch.encode_utf16(&mut units[..2]).len() as u32;
        let sa = DWRITE_SCRIPT_ANALYSIS::default();
        let mut clust = [0u16; 2];
        let mut tprops = [DWRITE_SHAPING_TEXT_PROPERTIES::default(); 2];
        let mut gids = [0u16; 8];
        let mut gprops = [DWRITE_SHAPING_GLYPH_PROPERTIES::default(); 8];
        let mut actual = 0u32;
        let ok = unsafe {
            analyzer.GetGlyphs(
                PCWSTR(units.as_ptr()),
                n,
                face,
                false,
                false,
                &sa,
                PCWSTR::null(),
                None,
                None,
                None,
                0,
                gids.len() as u32,
                clust.as_mut_ptr(),
                tprops.as_mut_ptr(),
                gids.as_mut_ptr(),
                gprops.as_mut_ptr(),
                &mut actual,
            )
        };
        if ok.is_ok() && actual == 1 && gids[0] != 0 {
            Some(gids[0])
        } else {
            Some(gid[0])
        }
    }

    fn match_style(st: Style) -> (DWRITE_FONT_WEIGHT, DWRITE_FONT_STYLE) {
        (if st.bold { DWRITE_FONT_WEIGHT_BOLD } else { DWRITE_FONT_WEIGHT_NORMAL }, if st.italic { DWRITE_FONT_STYLE_ITALIC } else { DWRITE_FONT_STYLE_NORMAL })
    }

    /// `canvasFont`: the families of the CSS list, quotes removed, empties dropped.
    fn css_families(css: &str) -> Vec<String> {
        css.split(',').map(|s| s.trim().trim_start_matches(['"', '\'']).trim_end_matches(['"', '\''])).filter(|s| !s.is_empty()).map(str::to_owned).collect()
    }

    /// A CSS generic keyword. Every generic resolves to the same font in the reference build on
    /// this system (measured): the first family of the system collection.
    fn is_generic(name: &str) -> bool {
        ["monospace", "sans-serif", "serif", "cursive", "fantasy"].iter().any(|g| name.eq_ignore_ascii_case(g))
    }

    fn be16(d: &[u8], o: usize) -> u16 {
        u16::from_be_bytes([d[o], d[o + 1]])
    }

    fn be32(d: &[u8], o: usize) -> u32 {
        u32::from_be_bytes([d[o], d[o + 1], d[o + 2], d[o + 3]])
    }

    /// (offset, length) of a table of face `index` in a TrueType / OpenType file.
    fn table(d: &[u8], index: u32, tag: &[u8; 4]) -> Option<(usize, usize)> {
        if d.len() < 12 {
            return None;
        }
        let base = if be32(d, 0) == 0x7474_6366 {
            if index >= be32(d, 8) {
                return None;
            }
            be32(d, 12 + 4 * index as usize) as usize
        } else {
            0
        };
        if d.len() < base + 12 {
            return None;
        }
        (0..be16(d, base + 4) as usize).map(|i| base + 12 + 16 * i).find(|&e| d.len() >= e + 16 && &d[e..e + 4] == tag).map(|e| (be32(d, e + 8) as usize, be32(d, e + 12) as usize))
    }

    /// What Skia and Blink ask of a font file.
    fn font_info(d: &[u8], index: u32) -> FontInfo {
        let mut info = FontInfo { hinted: false, gasp: Vec::new(), typo: None };
        if let Some((o, len)) = table(d, index, b"maxp") {
            if len >= 34 && o + 34 <= d.len() && be32(d, o) >= 0x0001_0000 {
                info.hinted = be16(d, o + 32) != 0;
            }
        }
        if let Some((o, len)) = table(d, index, b"gasp") {
            if len >= 4 && o + 4 <= d.len() && be16(d, o) >= 1 {
                let n = be16(d, o + 2) as usize;
                if len >= 4 + 4 * n && o + len <= d.len() {
                    info.gasp = (0..n).map(|i| (be16(d, o + 4 + 4 * i), be16(d, o + 6 + 4 * i))).collect();
                }
            }
        }
        if let Some((o, len)) = table(d, index, b"OS/2") {
            if len >= 72 && o + 72 <= d.len() {
                info.typo = Some((i16::from_be_bytes([d[o + 68], d[o + 69]]), i16::from_be_bytes([d[o + 70], d[o + 71]])));
            }
        }
        info
    }

    /// Path of the font file behind a face and the face's index in it.
    fn face_file(face: &IDWriteFontFace) -> Option<(String, u32)> {
        unsafe {
            let mut n = 0u32;
            let _ = face.GetFiles(&mut n, None);
            let mut files: Vec<Option<IDWriteFontFile>> = vec![None; n.max(1) as usize];
            face.GetFiles(&mut n, Some(files.as_mut_ptr())).ok()?;
            let file = files.iter().take(n as usize).flatten().next()?;
            let (mut key, mut klen) = (std::ptr::null_mut::<core::ffi::c_void>(), 0u32);
            file.GetReferenceKey(&mut key, &mut klen).ok()?;
            let local: IDWriteLocalFontFileLoader = file.GetLoader().ok()?.cast().ok()?;
            let plen = local.GetFilePathLengthFromKey(key, klen).ok()?;
            let mut buf = vec![0u16; plen as usize + 1];
            local.GetFilePathFromKey(key, klen, &mut buf).ok()?;
            Some((String::from_utf16_lossy(&buf[..plen as usize]), face.GetIndex()))
        }
    }

    fn round64(x: f32) -> f32 {
        ((x * 64.0 + 0.5).floor()) / 64.0
    }

    /// Blink's `NormalizedTypoAscent`: the ascent of the em box, from the typo metrics (else
    /// from the rounded ascent / descent).
    fn normalized_ascent(typo: Option<(i16, i16)>, px: f32, fallback: (f32, f32)) -> f32 {
        let norm = |a: f32, d: f32| {
            let h = a + d;
            (h > 0.0 && a >= 0.0 && a <= h).then(|| round64(a * px / h))
        };
        if let Some((a, d)) = typo {
            if let Some(v) = norm(a as f32, -(d as f32)) {
                return v;
            }
        }
        norm(fallback.0, fallback.1).unwrap_or(0.0)
    }

    /// Ascent and descent of the face, rounded to whole pixels.
    fn rounded_metrics(face: &IDWriteFontFace, px: f32) -> (f32, f32) {
        let mut m = DWRITE_FONT_METRICS::default();
        unsafe {
            face.GetMetrics(&mut m);
        }
        let upem = m.designUnitsPerEm as f32;
        if upem <= 0.0 {
            return (0.0, 0.0);
        }
        ((m.ascent as f32 * px / upem).round(), (m.descent as f32 * px / upem).round())
    }

    /// Skia's choice (`SkScalerContext_DirectWrite`): with a gasp v1 range for this size the
    /// mode is symmetric when the range's SymmetricSmoothing bit is set (bit 3 as Skia reads it);
    /// else symmetric above 20 px or without hinting, else natural. Grid fitting stays on.
    fn mode_of(info: &FontInfo, px: f32) -> (DWRITE_RENDERING_MODE, DWRITE_GRID_FIT_MODE) {
        let (sym, nat) = (DWRITE_RENDERING_MODE_NATURAL_SYMMETRIC, DWRITE_RENDERING_MODE_NATURAL);
        if let Some(&(_, flags)) = info.gasp.iter().find(|(max, _)| (px.round() as u32) <= *max as u32) {
            return (if flags & 0x8 != 0 { sym } else { nat }, DWRITE_GRID_FIT_MODE_ENABLED);
        }
        (if px > 20.0 || !info.hinted { sym } else { nat }, DWRITE_GRID_FIT_MODE_ENABLED)
    }

    fn rasterize(f2: &IDWriteFactory2, face: &IDWriteFontFace, info: &FontInfo, px: f32, gid: u16, subx: u8, skew: f32) -> Option<Glyph> {
        if !(px > 0.0 && px < 512.0) {
            return None;
        }
        unsafe {
            let adv = [0.0f32];
            let run = DWRITE_GLYPH_RUN { fontFace: std::mem::transmute_copy(face), fontEmSize: px, glyphCount: 1, glyphIndices: &gid, glyphAdvances: adv.as_ptr(), glyphOffsets: std::ptr::null(), isSideways: FALSE, bidiLevel: 0 };
            let xf = DWRITE_MATRIX { m11: 1.0, m12: 0.0, m21: skew, m22: 1.0, dx: subx as f32 / 64.0, dy: 0.0 };
            let (mode, gridfit) = mode_of(info, px);
            let analysis = f2.CreateGlyphRunAnalysis(&run, Some(&xf), mode, DWRITE_MEASURING_MODE_NATURAL, gridfit, DWRITE_TEXT_ANTIALIAS_MODE_CLEARTYPE, 0.0, 0.0).ok()?;
            let b: RECT = analysis.GetAlphaTextureBounds(DWRITE_TEXTURE_CLEARTYPE_3x1).ok()?;
            let (w, h) = ((b.right - b.left).max(0), (b.bottom - b.top).max(0));
            if w == 0 || h == 0 || w > 1024 || h > 1024 {
                return None;
            }
            let n = (w * h) as usize;
            let mut buf = vec![0u8; n * 3];
            analysis.CreateAlphaTexture(DWRITE_TEXTURE_CLEARTYPE_3x1, &b, &mut buf).ok()?;
            // The texture is B, G, R per pixel; Skia keeps the average of the three.
            let cov = (0..n).map(|i| ((buf[i * 3] as u32 + buf[i * 3 + 1] as u32 + buf[i * 3 + 2] as u32) / 3) as u8).collect();
            Some(Glyph { left: b.left, top: b.top, w: w as u32, h: h as u32, cov })
        }
    }

    /// The one-character text `IDWriteFontFallback::MapCharacters` looks at.
    #[windows::core::implement(IDWriteTextAnalysisSource)]
    struct Source {
        text: Vec<u16>,
        locale: Vec<u16>,
    }

    impl IDWriteTextAnalysisSource_Impl for Source_Impl {
        fn GetTextAtPosition(&self, textposition: u32, textstring: *mut *mut u16, textlength: *mut u32) -> Result<()> {
            let p = (textposition as usize).min(self.text.len());
            unsafe {
                if p == self.text.len() {
                    *textstring = std::ptr::null_mut();
                    *textlength = 0;
                } else {
                    *textstring = self.text.as_ptr().add(p) as *mut u16;
                    *textlength = (self.text.len() - p) as u32;
                }
            }
            Ok(())
        }

        fn GetTextBeforePosition(&self, textposition: u32, textstring: *mut *mut u16, textlength: *mut u32) -> Result<()> {
            let n = (textposition as usize).min(self.text.len());
            unsafe {
                if n == 0 {
                    *textstring = std::ptr::null_mut();
                    *textlength = 0;
                } else {
                    *textstring = self.text.as_ptr() as *mut u16;
                    *textlength = n as u32;
                }
            }
            Ok(())
        }

        fn GetParagraphReadingDirection(&self) -> DWRITE_READING_DIRECTION {
            DWRITE_READING_DIRECTION_LEFT_TO_RIGHT
        }

        fn GetLocaleName(&self, _textposition: u32, textlength: *mut u32, localename: *mut *mut u16) -> Result<()> {
            unsafe {
                *textlength = self.text.len() as u32;
                *localename = self.locale.as_ptr() as *mut u16;
            }
            Ok(())
        }

        fn GetNumberSubstitution(&self, _textposition: u32, textlength: *mut u32, numbersubstitution: windows::core::OutRef<'_, IDWriteNumberSubstitution>) -> Result<()> {
            unsafe {
                *textlength = self.text.len() as u32;
            }
            numbersubstitution.write(None)
        }
    }
}
