//! DirectWrite glyph rasterization.
//!
//! The web UI's text was rasterized by Chromium with DirectWrite: ClearType coverage per colour
//! channel, placed at fractional x positions. To draw the same pixels, text is rasterized here
//! with `IDWriteGlyphRunAnalysis` (one glyph at a time, cached by the text engine) and blended
//! per colour channel.
#![cfg(windows)]

use std::collections::HashMap;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use parking_lot::Mutex;
use windows::core::{BOOL, Interface, PCWSTR};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_FACE_TYPE_CFF, DWRITE_FONT_FACE_TYPE_TRUETYPE,
    DWRITE_FONT_FACE_TYPE_TRUETYPE_COLLECTION, DWRITE_FONT_SIMULATIONS, DWRITE_GLYPH_RUN, DWRITE_GRID_FIT_MODE, DWRITE_MATRIX,
    DWRITE_MEASURING_MODE, DWRITE_RENDERING_MODE, DWRITE_TEXT_ANTIALIAS_MODE, DWRITE_TEXTURE_CLEARTYPE_3x1, DWriteCreateFactory,
    IDWriteFactory, IDWriteFactory2, IDWriteFontFace, IDWriteFontFile, IDWriteGlyphRunAnalysis,
};

/// How glyph coverage is produced (the `DWRITE_*` values as plain numbers).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub struct Params {
    /// 2 GDI classic, 3 GDI natural, 4 natural, 5 natural symmetric.
    pub mode: i32,
    /// 0 natural, 1 GDI classic, 2 GDI natural.
    pub measure: i32,
    /// 0 default, 1 disabled, 2 enabled.
    pub gridfit: i32,
    /// 0 ClearType, 1 grayscale.
    pub aa: i32,
}

/// One rasterized glyph: `w` x `h` pixels; `cov` holds 3 bytes (R, G, B coverage) per pixel.
pub struct Bitmap {
    /// Position of the top-left pixel relative to the baseline origin, in pixels.
    pub left: i32,
    pub top: i32,
    pub w: usize,
    pub h: usize,
    pub cov: Vec<u8>,
}

struct Dw {
    factory: IDWriteFactory,
    faces: Mutex<HashMap<(PathBuf, u32, u32), Option<IDWriteFontFace>>>,
}

unsafe impl Send for Dw {}
unsafe impl Sync for Dw {}

fn dw() -> &'static Dw {
    static DW: OnceLock<Dw> = OnceLock::new();
    DW.get_or_init(|| {
        let factory: IDWriteFactory = unsafe { DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED) }.expect("DirectWrite factory");
        Dw { factory, faces: Mutex::new(HashMap::new()) }
    })
}

fn wide(p: &Path) -> Vec<u16> {
    p.as_os_str().encode_wide().chain(Some(0)).collect()
}

/// The DirectWrite face of font file `path`, face `index`, with `sim` = `DWRITE_FONT_SIMULATIONS`.
pub fn face(path: &Path, index: u32, sim: u32) -> Option<IDWriteFontFace> {
    let dw = dw();
    let mut faces = dw.faces.lock();
    if let Some(f) = faces.get(&(path.to_path_buf(), index, sim)) {
        return f.clone();
    }
    let made = (|| {
        let kind = match path.extension().and_then(|e| e.to_str()).map(|e| e.to_ascii_lowercase()).as_deref() {
            Some("ttc") => DWRITE_FONT_FACE_TYPE_TRUETYPE_COLLECTION,
            Some("otf") => DWRITE_FONT_FACE_TYPE_CFF,
            _ => DWRITE_FONT_FACE_TYPE_TRUETYPE,
        };
        let w = wide(path);
        let file: IDWriteFontFile = unsafe { dw.factory.CreateFontFileReference(PCWSTR::from_raw(w.as_ptr()), None) }.ok()?;
        unsafe { dw.factory.CreateFontFace(kind, &[Some(file)], index, DWRITE_FONT_SIMULATIONS(sim as i32)) }.ok()
    })();
    faces.insert((path.to_path_buf(), index, sim), made.clone());
    made
}

/// Rasterizes glyph `gid` of `face` at `px` pixels per em. The glyph's baseline origin is
/// `subx` pixels (0..1) right of the pixel grid's origin, on baseline row 0. `advance` is the
/// glyph's advance in px (only used to place a following glyph, which there is none).
pub fn glyph(face: &IDWriteFontFace, gid: u16, px: f32, advance: f32, subx: f32, p: Params) -> Option<Bitmap> {
    let dw = dw();
    let factory2: IDWriteFactory2 = dw.factory.cast().ok()?;
    // SAFETY: every pointer stays valid for the duration of the calls.
    unsafe {
        let mut run = DWRITE_GLYPH_RUN {
            fontFace: std::mem::ManuallyDrop::new(Some(face.clone())),
            fontEmSize: px,
            glyphCount: 1,
            glyphIndices: &gid,
            glyphAdvances: &advance,
            glyphOffsets: std::ptr::null(),
            isSideways: BOOL(0),
            bidiLevel: 0,
        };
        let identity = DWRITE_MATRIX { m11: 1.0, m12: 0.0, m21: 0.0, m22: 1.0, dx: 0.0, dy: 0.0 };
        let analysis = factory2.CreateGlyphRunAnalysis(
            &run,
            Some(&identity),
            DWRITE_RENDERING_MODE(p.mode),
            DWRITE_MEASURING_MODE(p.measure),
            DWRITE_GRID_FIT_MODE(p.gridfit),
            DWRITE_TEXT_ANTIALIAS_MODE(p.aa),
            subx,
            0.0,
        );
        std::mem::ManuallyDrop::drop(&mut run.fontFace);
        let analysis: IDWriteGlyphRunAnalysis = analysis.ok()?;
        let bbox = analysis.GetAlphaTextureBounds(DWRITE_TEXTURE_CLEARTYPE_3x1).ok()?;
        let w = bbox.right.saturating_sub(bbox.left).max(0);
        let h = bbox.bottom.saturating_sub(bbox.top).max(0);
        if w == 0 || h == 0 {
            return Some(Bitmap { left: bbox.left, top: bbox.top, w: 0, h: 0, cov: Vec::new() });
        }
        // A ClearType texture holds R, G, B coverage for every pixel.
        let mut cov = vec![0u8; (w * h * 3) as usize];
        analysis.CreateAlphaTexture(DWRITE_TEXTURE_CLEARTYPE_3x1, &bbox, &mut cov).ok()?;
        Some(Bitmap { left: bbox.left, top: bbox.top, w: w as usize, h: h as usize, cov })
    }
}
