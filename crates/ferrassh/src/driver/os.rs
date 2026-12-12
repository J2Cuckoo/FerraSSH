//! The platform side of the verification driver: injecting real input, and the PNG writer for
//! screenshots. Input is injected from a helper thread, never from the window's own thread: a
//! modifier key that the window thread injects while drawing is dropped by the system before it
//! reaches the window, which made every `Ctrl`/`Shift` chord vanish.

use std::sync::mpsc::Sender;
use std::sync::Arc;

use super::Button;

/// Where the window last reported its pointer. The input thread waits for it after moving the
/// cursor: the system delivers a mouse move only when the window has nothing else to read, so a
/// press sent right after the move is read first and lands on the previous position.
#[derive(Default)]
pub struct Seen {
    x: std::sync::atomic::AtomicI32,
    y: std::sync::atomic::AtomicI32,
    there: std::sync::atomic::AtomicBool,
}

impl Seen {
    pub fn set(&self, pos: Option<eframe::egui::Pos2>) {
        match pos {
            Some(p) => {
                self.x.store(p.x.round() as i32, std::sync::atomic::Ordering::Relaxed);
                self.y.store(p.y.round() as i32, std::sync::atomic::Ordering::Relaxed);
                self.there.store(true, std::sync::atomic::Ordering::Relaxed);
            }
            None => self.there.store(false, std::sync::atomic::Ordering::Relaxed),
        }
    }

    pub fn get(&self) -> Option<(i32, i32)> {
        self.there.load(std::sync::atomic::Ordering::Relaxed).then(|| (self.x.load(std::sync::atomic::Ordering::Relaxed), self.y.load(std::sync::atomic::Ordering::Relaxed)))
    }
}

/// One thing for the input thread to do.
pub enum Action {
    /// Put the cursor on the client point `(x, y)`, then send one mouse event (`0`: move only).
    Mouse { x: f32, y: f32, flags: u32, seen: Arc<Seen> },
    /// A press and its release, done together so that nothing comes between them.
    Click { x: f32, y: f32, down: u32, up: u32, seen: Arc<Seen> },
    /// Key events in groups that are sent back-to-back; a moment passes between groups.
    Keys(Vec<Vec<(u16, bool)>>),
    /// Characters typed as Unicode key events, as the keyboard layout would produce them.
    Text(String),
    /// Scroll by notches at the last pointer position.
    Wheel { dx: f32, dy: f32 },
}

/// Mouse event flags of a press (`down`) or release of `button`.
pub fn flags(button: Button, down: bool) -> u32 {
    match (button, down) {
        (Button::Left, true) => 0x0002,
        (Button::Left, false) => 0x0004,
        (Button::Right, true) => 0x0008,
        (Button::Right, false) => 0x0010,
        (Button::Middle, true) => 0x0020,
        (Button::Middle, false) => 0x0040,
    }
}

/// Presses (`down`) or releases the modifier keys in `bits` (1 ctrl, 2 shift, 4 alt, 8 win).
pub fn mods(bits: u8, down: bool) -> Vec<(u16, bool)> {
    let held: Vec<u16> = [(1u8, 0x11u16), (2, 0x10), (4, 0x12), (8, 0x5b)].into_iter().filter(|(bit, _)| bits & bit != 0).map(|(_, vk)| vk).collect();
    if down {
        held.into_iter().map(|vk| (vk, true)).collect()
    } else {
        held.into_iter().rev().map(|vk| (vk, false)).collect()
    }
}

#[cfg(windows)]
mod windows_input;

#[cfg(windows)]
pub use windows_input::{is_front, ticks, to_front, Win};

/// Whether the window is the foreground one.
#[cfg(not(windows))]
pub fn is_front(_h: isize) -> bool {
    false
}

/// `(now, last input)`: millisecond ticks of the system clock and of the last input from any
/// source (ours included).
#[cfg(not(windows))]
pub fn ticks() -> (u32, u32) {
    (0, 0)
}

/// Puts the window in front (and keeps it on top) so that input reaches it.
#[cfg(not(windows))]
pub fn to_front(_h: isize) {}

#[cfg(not(windows))]
pub struct Win;

#[cfg(not(windows))]
impl Win {
    pub fn find(_title: &str, _trace: bool) -> Option<Self> {
        None
    }

    pub fn input_thread(self) -> Option<Sender<Action>> {
        None
    }

    pub fn handle(&self) -> isize {
        0
    }
}

/// Writes straight (non-premultiplied) RGBA pixels as an uncompressed PNG.
pub fn write_png(path: &std::path::Path, w: usize, h: usize, rgba: &[eframe::egui::Color32]) -> std::io::Result<()> {
    let raw_len = (w * 4 + 1) * h;
    // Scanlines: one filter byte (0 = none) per row, then RGBA.
    let mut raw = Vec::with_capacity(raw_len);
    for y in 0..h {
        raw.push(0);
        for x in 0..w {
            let p = rgba[y * w + x];
            raw.extend_from_slice(&[p.r(), p.g(), p.b(), p.a()]);
        }
    }
    let (mut a, mut b) = (1u32, 0u32);
    for &v in &raw {
        a = (a + v as u32) % 65521;
        b = (b + a) % 65521;
    }
    // zlib stream with stored (uncompressed) deflate blocks.
    let mut z = vec![0x78, 0x01];
    let mut off = 0;
    while off < raw.len() {
        let n = (raw.len() - off).min(65535);
        z.push(u8::from(off + n == raw.len()));
        z.extend_from_slice(&(n as u16).to_le_bytes());
        z.extend_from_slice(&(!(n as u16)).to_le_bytes());
        z.extend_from_slice(&raw[off..off + n]);
        off += n;
    }
    z.extend_from_slice(&((b << 16) | a).to_be_bytes());
    let mut file = std::fs::File::create(path)?;
    let chunk = |out: &mut Vec<u8>, kind: &[u8], data: &[u8]| {
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        let mut body = kind.to_vec();
        body.extend_from_slice(data);
        out.extend_from_slice(&body);
        out.extend_from_slice(&crc32(&body).to_be_bytes());
    };
    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut head = Vec::new();
    head.extend_from_slice(&(w as u32).to_be_bytes());
    head.extend_from_slice(&(h as u32).to_be_bytes());
    head.extend_from_slice(&[8, 6, 0, 0, 0]);
    chunk(&mut png, b"IHDR", &head);
    chunk(&mut png, b"IDAT", &z);
    chunk(&mut png, b"IEND", &[]);
    std::io::Write::write_all(&mut file, &png)
}

fn crc32(data: &[u8]) -> u32 {
    let mut c: u32 = 0xffff_ffff;
    for &b in data {
        c ^= b as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 { 0xedb8_8320 ^ (c >> 1) } else { c >> 1 };
        }
    }
    c ^ 0xffff_ffff
}
