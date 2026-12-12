//! Verification driver: replays a script of input events and saves screenshots. Only active
//! when the app was started with `FERRASSH_DRIVER=<script>` (and `FERRASSH_VAULT`); without it
//! nothing here runs. Input is injected as real system input, so the whole winit → egui input
//! path is exercised. Screenshots go to `FERRASSH_SHOTS`.
//!
//! Script lines: `wait <frames>`, `pause <ms>`, `shot <name>`, `move <x> <y>`, `click <x> <y>`,
//! `rclick <x> <y>`, `dclick <x> <y>`, `down <x> <y>`, `up <x> <y>`,
//! `key <name> [ctrl] [shift] [alt]`, `type <text>`, `wheel <dx> <dy>`, `exit`.
//!
//! Frame counts say nothing about time (without vsync the window may run thousands of frames per
//! second), so background work is waited for with `pause`.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::Sender;
use std::time::Duration;

use eframe::egui::{self, Event, UserData, ViewportCommand};

use self::os::Action;

mod os;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Button {
    Left,
    Right,
    Middle,
}

enum Cmd {
    Wait(u32),
    /// Keep drawing until this much time has passed (seconds).
    Pause(f64),
    Shot(String),
    Move(f32, f32),
    Click(f32, f32, Button),
    Button(f32, f32, Button, bool),
    /// Press and release `vk` while the modifier bits are held.
    Key(u16, u8),
    Mods(u8, bool),
    Type(String),
    /// Scroll at the last pointer position.
    Wheel { dx: f32, dy: f32 },
    Exit,
}

pub struct Driver {
    cmds: VecDeque<Cmd>,
    out: PathBuf,
    /// Where the input goes; `None` when the window was not found.
    input: Option<Sender<Action>>,
    /// Frames to wait before the next command.
    wait: u32,
    /// Screenshot requested, waiting for the pixels.
    pending: Option<String>,
    /// While `Some`, `step` only waits until that moment (`Input.time`).
    paused_until: Option<f64>,
    /// `FERRASSH_DRIVER_TRACE`: log the key events the UI received.
    trace: bool,
    /// When the last input action was handed to the input thread.
    last_sent: f64,
    /// Input the driver did not inject (somebody at the keyboard): the run's results are suspect.
    foreign: u32,
    /// The window, when found.
    h: Option<isize>,
    /// Where the window last saw its pointer; the input thread waits for it before pressing.
    seen: Arc<os::Seen>,
    /// Screenshots still being encoded; the app stays open until they are written.
    writing: Arc<std::sync::atomic::AtomicUsize>,
    /// System tick (ms) by which the last action sent has surely been processed.
    ours_end: i64,
    front_try: f64,
}

fn vk_of(name: &str) -> Option<u16> {
    let lower = name.to_ascii_lowercase();
    Some(match lower.as_str() {
        "enter" => 0x0d,
        "escape" | "esc" => 0x1b,
        "tab" => 0x09,
        "backspace" => 0x08,
        "delete" | "del" => 0x2e,
        "insert" => 0x2d,
        "home" => 0x24,
        "end" => 0x23,
        "pageup" => 0x21,
        "pagedown" => 0x22,
        "left" => 0x25,
        "up" => 0x26,
        "right" => 0x27,
        "down" => 0x28,
        "space" => 0x20,
        _ => {
            if let Some(n) = lower.strip_prefix('f').and_then(|t| t.parse::<u16>().ok()).filter(|n| (1..=12).contains(n)) {
                0x70 + n
            } else {
                let mut chars = lower.chars();
                let c = chars.next()?;
                if !c.is_ascii_alphanumeric() || chars.next().is_some() {
                    return None;
                }
                c.to_ascii_uppercase() as u16
            }
        }
    })
}

/// `key a`, `key ctrl+shift+left`, … → `(virtual key, modifier bits: 1 ctrl, 2 shift, 4 alt, 8 win)`.
fn chord(text: &str) -> Option<(u16, u8)> {
    let mut key = (0u16, 0u8);
    for tok in text.split('+').filter(|t| !t.is_empty()) {
        match tok {
            "ctrl" => key.1 |= 1,
            "shift" => key.1 |= 2,
            "alt" => key.1 |= 4,
            "win" => key.1 |= 8,
            _ => key.0 = vk_of(tok)?,
        }
    }
    Some(key)
}

fn parse(script: &str) -> Vec<Cmd> {
    let mut out = Vec::new();
    for raw in script.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut it = line.split_whitespace();
        let name = it.next().unwrap_or("").to_ascii_lowercase();
        let mut num = |it: &mut dyn Iterator<Item = &str>| it.next().and_then(|v| v.parse::<f32>().ok()).unwrap_or(0.0);
        let rest = || line[name.len()..].trim_start().to_owned();
        let cmd = match name.as_str() {
            "wait" => Cmd::Wait(it.next().and_then(|v| v.parse().ok()).unwrap_or(1)),
            "pause" => Cmd::Pause(it.next().and_then(|v| v.parse::<f64>().ok()).unwrap_or(0.0) / 1000.0),
            "shot" => Cmd::Shot(rest()),
            "move" => Cmd::Move(num(&mut it), num(&mut it)),
            "click" => Cmd::Click(num(&mut it), num(&mut it), Button::Left),
            "rclick" => Cmd::Click(num(&mut it), num(&mut it), Button::Right),
            "down" => Cmd::Button(num(&mut it), num(&mut it), Button::Left, true),
            "up" => Cmd::Button(num(&mut it), num(&mut it), Button::Left, false),
            "dclick" => {
                let (x, y) = (num(&mut it), num(&mut it));
                for _ in 0..2 {
                    out.push(Cmd::Button(x, y, Button::Left, true));
                    out.push(Cmd::Wait(2));
                    out.push(Cmd::Button(x, y, Button::Left, false));
                    out.push(Cmd::Pause(0.03));
                }
                continue;
            }
            "key" => match chord(&rest()) {
                Some((vk, mods)) => Cmd::Key(vk, mods),
                None => continue,
            },
            "keydown" | "keyup" => match chord(&rest()) {
                Some((0, mods)) => Cmd::Mods(mods, name == "keydown"),
                Some((vk, mods)) => Cmd::Key(vk, mods),
                None => continue,
            },
            "type" => Cmd::Type(rest()),
            "wheel" => {
                let (dx, dy) = (num(&mut it), num(&mut it));
                Cmd::Wheel { dx, dy }
            }
            "exit" => Cmd::Exit,
            _ => continue,
        };
        out.push(cmd);
    }
    out
}

impl Driver {
    /// `Some` only with `FERRASSH_DRIVER` set; the script must exist.
    pub fn from_env() -> Option<Self> {
        let script = std::env::var_os("FERRASSH_DRIVER")?;
        if std::env::var_os("FERRASSH_VAULT").is_none() {
            eprintln!("FERRASSH_DRIVER needs FERRASSH_VAULT (a throw-away vault)");
            return None;
        }
        let text = std::fs::read_to_string(&script).ok()?;
        let out = std::env::var_os("FERRASSH_SHOTS").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(&script).parent().map(|p| p.join("shots")).unwrap_or_else(|| PathBuf::from("shots")));
        let cmds = parse(&text);
        let trace = std::env::var_os("FERRASSH_DRIVER_TRACE").is_some();
        let (input, h) = os::Win::find("FerraSSH", trace).map(|w| {
                let h = w.handle();
                (w.input_thread(), Some(h))
            }).unwrap_or((None, None));
        eprintln!("[driver] active: {} commands, shots to {}", cmds.len(), out.display());
        Some(Self { cmds: cmds.into(), out, input, wait: 3, pending: None, paused_until: None, trace, last_sent: f64::MIN, foreign: 0, h, seen: Arc::new(os::Seen::default()), writing: Arc::new(std::sync::atomic::AtomicUsize::new(0)), ours_end: i64::MIN, front_try: f64::MIN })
    }

    /// Sends an input action and keeps drawing until it has surely been delivered.
    fn act(&mut self, action: Action, secs: f64, now: f64) {
        if let Some(tx) = &self.input {
            let _ = tx.send(action);
        }
        self.last_sent = now;
        self.ours_end = os::ticks().0 as i64 + (secs * 1000.0) as i64;
        self.paused_until = Some(now + secs);
    }

    /// False while somebody else is using the mouse or keyboard, or another window is in front.
    fn quiet(&mut self, now: f64) -> bool {
        let (tick, last_input) = os::ticks();
        let idle = tick.wrapping_sub(last_input) as i64;
        let foreign_since = (last_input as i64).wrapping_sub(self.ours_end) > 0;
        if foreign_since && idle < 2500 {
            return false;
        }
        let Some(h) = self.h else { return true };
        if !os::is_front(h) {
            if now >= self.front_try + 0.5 {
                self.front_try = now;
                os::to_front(h);
            }
            return false;
        }
        true
    }

    /// One step per frame.
    pub fn step(&mut self, ctx: &egui::Context) -> bool {
        // Keep the frames coming: without input egui only repaints on demand. While waiting for
        // time to pass, a steady 60 frames per second is enough.
        if self.paused_until.is_some() {
            ctx.request_repaint_after(Duration::from_millis(16));
        } else {
            ctx.request_repaint();
        }
        let now = ctx.input(|i| i.time);
        self.seen.set(ctx.input(|i| i.pointer.latest_pos()));
        let mut shot = None;
        ctx.input(|i| {
            for ev in &i.events {
                if self.trace {
                    match ev {
                        Event::Key { key, pressed, modifiers, .. } => eprintln!("[driver] t={now:.3} key {key:?} pressed={pressed} mods={modifiers:?}"),
                        Event::WindowFocused(f) => eprintln!("[driver] t={now:.3} window focused={f}"),
                        Event::Text(t) => eprintln!("[driver] t={now:.3} text {t:?} mods={:?}", i.modifiers),
                        Event::Ime(e) => eprintln!("[driver] t={now:.3} ime {e:?}"),
                        Event::PointerGone => eprintln!("[driver] t={now:.3} pointer gone"),
                        Event::PointerMoved(pos) => eprintln!("[driver] t={now:.3} pointer moved {pos:?}"),
                        Event::PointerButton { pressed, button, .. } => eprintln!("[driver] t={now:.3} pointer {button:?} pressed={pressed}"),
                        _ => {}
                    }
                }
                if let Event::Screenshot { image, .. } = ev {
                    shot = Some(image.clone());
                } else if now > self.last_sent + 1.0 && matches!(ev, Event::PointerButton { pressed: true, .. } | Event::Key { pressed: true, .. } | Event::Text(_) | Event::MouseWheel { .. }) {
                    self.foreign += 1;
                    if self.foreign == 1 {
                        eprintln!("[driver] foreign input: something else is typing or clicking in this window");
                    }
                }
            }
        });
        if let Some(image) = shot {
            if let Some(name) = self.pending.take() {
                let _ = std::fs::create_dir_all(&self.out);
                let path = self.out.join(format!("{name}.png"));
                eprintln!("[driver] shot {}", path.display());
                // Encoding takes a moment in a debug build; the window must not stand still for it.
                let left = self.writing.clone();
                left.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                std::thread::spawn(move || {
                    if let Err(e) = os::write_png(&path, image.size[0], image.size[1], &image.pixels) {
                        eprintln!("[driver] shot failed: {e}");
                    }
                    left.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
                });
                self.wait = 2;
            }
            return true;
        }
        if let Some(t) = self.paused_until {
            if now < t {
                return true;
            }
            self.paused_until = None;
        }
        if self.wait > 0 {
            self.wait -= 1;
            return true;
        }
        // Somebody else at the keyboard? Wait for a quiet moment, then for our window to be in
        // front again, so that the script is not fed into another window.
        if !self.quiet(now) {
            return true;
        }
        let Some(cmd) = self.cmds.pop_front() else { return true };
        match cmd {
            Cmd::Wait(n) => self.wait = n,
            Cmd::Pause(secs) => self.paused_until = Some(now + secs),
            Cmd::Shot(name) => {
                self.pending = Some(name);
                ctx.send_viewport_cmd(ViewportCommand::Screenshot(UserData::default()));
            }
            Cmd::Move(x, y) => self.act(Action::Mouse { x, y, flags: 0, seen: self.seen.clone() }, 0.03, now),
            Cmd::Click(x, y, button) => {
                self.act(Action::Click { x, y, down: os::flags(button, true), up: os::flags(button, false), seen: self.seen.clone() }, 0.15, now);
            }
            Cmd::Button(x, y, button, pressed) => self.act(Action::Mouse { x, y, flags: os::flags(button, pressed), seen: self.seen.clone() }, 0.05, now),
            Cmd::Key(vk, mods) => {
                // Like a real key chord: the modifiers go down before the key and come up after it.
                let groups = vec![os::mods(mods, true), vec![(vk, true), (vk, false)], os::mods(mods, false)];
                self.act(Action::Keys(groups), 0.2, now);
            }
            Cmd::Mods(mods, down) => self.act(Action::Keys(vec![os::mods(mods, down)]), 0.1, now),
            Cmd::Type(text) => {
                let secs = 0.05 + 0.012 * text.chars().count() as f64;
                self.act(Action::Text(text), secs, now);
            }
            Cmd::Wheel { dx, dy } => self.act(Action::Wheel { dx, dy }, 0.15, now),
            Cmd::Exit => {
                // A screenshot that was asked for but not delivered yet must still be saved.
                if self.pending.is_some() || self.writing.load(std::sync::atomic::Ordering::SeqCst) > 0 {
                    self.cmds.push_front(Cmd::Exit);
                    self.wait = 3;
                    return true;
                }
                eprintln!("[driver] foreign input events: {}", self.foreign);
                ctx.send_viewport_cmd(ViewportCommand::Close);
                self.wait = u32::MAX;
            }
        }
        true
    }
}
