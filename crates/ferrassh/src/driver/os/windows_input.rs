//! Real keyboard and mouse input on Windows (SendInput), from a helper thread.

use std::sync::mpsc::{Receiver, Sender};
use std::time::{Duration, Instant};

use super::{Action, Seen};

#[link(name = "user32")]
extern "system" {
    fn CallNextHookEx(hook: isize, code: i32, wparam: isize, lparam: isize) -> isize;
    fn ClientToScreen(hwnd: isize, pt: *mut Point) -> i32;
    fn FindWindowW(class: *const u16, title: *const u16) -> isize;
    fn GetForegroundWindow() -> isize;
    fn GetCurrentThreadId() -> u32;
    fn GetLastInputInfo(info: *mut LastInputInfo) -> i32;
    fn GetTickCount() -> u32;
    fn MapVirtualKeyW(code: u32, kind: u32) -> u32;
    fn SendInput(count: u32, inputs: *const Input, size: i32) -> u32;
    fn SetCursorPos(x: i32, y: i32) -> i32;
    fn SetForegroundWindow(hwnd: isize) -> i32;
    fn SetWindowPos(hwnd: isize, after: isize, x: i32, y: i32, cx: i32, cy: i32, flags: u32) -> i32;
    fn SetWindowsHookExW(kind: i32, proc: HookProc, module: isize, thread: u32) -> isize;
}

type HookProc = unsafe extern "system" fn(i32, isize, isize) -> isize;

#[repr(C)]
struct Point {
    x: i32,
    y: i32,
}

#[derive(Clone, Copy)]
#[repr(C)]
struct MouseInput {
    dx: i32,
    dy: i32,
    mouse_data: u32,
    flags: u32,
    time: u32,
    extra: usize,
}

#[derive(Clone, Copy)]
#[repr(C)]
struct KeybdInput {
    vk: u16,
    scan: u16,
    flags: u32,
    time: u32,
    extra: usize,
}

#[repr(C)]
union InputUnion {
    mouse: MouseInput,
    key: KeybdInput,
}

#[repr(C)]
struct Input {
    kind: u32,
    u: InputUnion,
}

#[repr(C)]
struct LastInputInfo {
    size: u32,
    tick: u32,
}

#[repr(C)]
struct Msg {
    window: isize,
    message: u32,
    wparam: usize,
    lparam: isize,
    time: u32,
    x: i32,
    y: i32,
}

const INPUT_MOUSE: u32 = 0;
const INPUT_KEYBOARD: u32 = 1;
const WHEEL: u32 = 0x0800;
const HWHEEL: u32 = 0x1000;
const KEYUP: u32 = 0x0002;
const EXTENDED: u32 = 0x0001;
const UNICODE: u32 = 0x0004;

/// Prints the keyboard messages the window thread retrieves, before the window system library
/// interprets them (`FERRASSH_DRIVER_TRACE`).
unsafe extern "system" fn trace_messages(code: i32, wparam: isize, lparam: isize) -> isize {
    if code >= 0 {
        let m = &*(lparam as *const Msg);
        if matches!(m.message, 0x0100..=0x0108 | 0x010d..=0x0110 | 0x0014 | 0x0020 | 0x0200..=0x020d | 0x0215) {
            let mouse = matches!(m.message, 0x0014 | 0x0020 | 0x0200..=0x020d | 0x0215);
            if mouse && !trace_mouse() {
                return CallNextHookEx(0, code, wparam, lparam);
            }
            let name = match m.message {
                0x0100 => "KEYDOWN",
                0x0101 => "KEYUP",
                0x0102 => "CHAR",
                0x0103 => "DEADCHAR",
                0x0104 => "SYSKEYDOWN",
                0x0105 => "SYSKEYUP",
                0x0106 => "SYSCHAR",
                0x0107 => "SYSDEADCHAR",
                0x0108 => "IME_STARTCOMPOSITION",
                0x010d => "IME_STARTCOMPOSITION",
                0x010e => "IME_ENDCOMPOSITION",
                0x010f => "IME_COMPOSITION",
                0x0110 => "IME_KEYDOWN",
                0x0014 => "WM_ERASEBKGND",
                0x0020 => "SETCURSOR",
                0x0200 => "MOUSEMOVE",
                0x0201 => "LBUTTONDOWN",
                0x0202 => "LBUTTONUP",
                0x0203 => "0x203",
                0x0204 => "RBUTTONDOWN",
                0x0205 => "RBUTTONUP",
                0x0215 => "CAPTURECHANGED",
                _ => "mouse",
            };
            if mouse {
                let (x, y) = ((m.lparam & 0xffff) as u16, ((m.lparam >> 16) & 0xffff) as u16);
                eprintln!("[driver] t={} {name} at {x},{y} wparam={:#x}", m.time, m.wparam);
            } else {
                eprintln!("[driver] t={} {name} vk={:#04x} lparam={:#010x}", m.time, m.wparam, m.lparam as u32);
            }
        }
    }
    CallNextHookEx(0, code, wparam, lparam)
}

/// `FERRASSH_DRIVER_TRACE_MOUSE`: also log the mouse messages (`FERRASSH_DRIVER_TRACE` is needed too).
fn trace_mouse() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("FERRASSH_DRIVER_TRACE_MOUSE").is_some())
}

pub fn ticks() -> (u32, u32) {
    let mut info = LastInputInfo { size: std::mem::size_of::<LastInputInfo>() as u32, tick: 0 };
    unsafe {
        GetLastInputInfo(&mut info);
        (GetTickCount(), info.tick)
    }
}

pub fn is_front(h: isize) -> bool {
    unsafe { GetForegroundWindow() == h }
}

pub fn to_front(h: isize) {
    unsafe {
        // HWND_TOPMOST, keep size and position, show.
        SetWindowPos(h, -1, 0, 0, 0, 0, 0x0001 | 0x0002 | 0x0040);
        SetForegroundWindow(h);
    }
}

pub struct Win {
    h: isize,
}

fn send(inputs: &[Input]) {
    let n = unsafe { SendInput(inputs.len() as u32, inputs.as_ptr(), std::mem::size_of::<Input>() as i32) };
    if n as usize != inputs.len() {
        // Blocked (a window of a higher integrity level is in front): nothing was sent.
        eprintln!("[driver] SendInput inserted {n} of {} events", inputs.len());
    }
}

fn mouse(flags: u32, data: u32) -> Input {
    Input { kind: INPUT_MOUSE, u: InputUnion { mouse: MouseInput { dx: 0, dy: 0, mouse_data: data, flags, time: 0, extra: 0 } } }
}

fn key(vk: u16, scan: u16, flags: u32) -> Input {
    Input { kind: INPUT_KEYBOARD, u: InputUnion { key: KeybdInput { vk, scan, flags, time: 0, extra: 0 } } }
}

/// Moves the real cursor onto the client point `(x, y)`.
fn place(h: isize, x: f32, y: f32) {
    let mut p = Point { x: x.round() as i32, y: y.round() as i32 };
    unsafe {
        ClientToScreen(h, &mut p);
        SetCursorPos(p.x, p.y);
    }
}

/// Keys and clicks only go to our window: nothing is sent while another window is in front.
fn foreground(h: isize) -> bool {
    let ok = unsafe { GetForegroundWindow() } == h;
    if !ok {
        eprintln!("[driver] window not in front: input skipped");
    }
    ok
}

/// One key press or release of a virtual key.
fn vk_event(vk: u16, down: bool) -> Input {
    let scan = unsafe { MapVirtualKeyW(u32::from(vk), 0) } as u16;
    let extended = matches!(vk, 0x21..=0x2e | 0x5b) as u32 * EXTENDED;
    key(vk, scan, extended | if down { 0 } else { KEYUP })
}

/// A character typed as Unicode key events.
fn typed(c: char) -> Vec<Input> {
    let mut v = Vec::new();
    if c == '\n' {
        v.push(key(0x0d, 0x1c, 0));
        v.push(key(0x0d, 0x1c, KEYUP));
        return v;
    }
    let mut buf = [0u16; 2];
    for unit in c.encode_utf16(&mut buf) {
        v.push(key(0, *unit, UNICODE));
        v.push(key(0, *unit, UNICODE | KEYUP));
    }
    v
}

/// Waits until the window has seen the cursor on the client point, so that a press that follows
/// is read where the cursor is. False (after a long wait) if it never did: the press is then
/// skipped rather than sent to wherever the window thinks the cursor is.
fn settle(seen: &Seen, x: f32, y: f32) -> bool {
    let want = (x.round() as i32, y.round() as i32);
    let start = Instant::now();
    while seen.get() != Some(want) {
        if start.elapsed() >= Duration::from_secs(3) {
            eprintln!("[driver] window did not see the pointer on {want:?}: it is at {:?}; input skipped", seen.get());
            return false;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    true
}

fn run(h: isize, rx: Receiver<Action>) {
    let mut pos = (0.0f32, 0.0f32);
    for action in rx {
        if !foreground(h) {
            continue;
        }
        match action {
            Action::Mouse { x, y, flags, seen } => {
                pos = (x, y);
                place(h, x, y);
                if settle(&seen, x, y) {
                    send(&[mouse(flags, 0)]);
                }
            }
            Action::Click { x, y, down, up, seen } => {
                pos = (x, y);
                place(h, x, y);
                if !settle(&seen, x, y) {
                    continue;
                }
                send(&[mouse(down, 0)]);
                std::thread::sleep(Duration::from_millis(40));
                place(h, x, y);
                send(&[mouse(up, 0)]);
            }
            Action::Keys(groups) => {
                for (i, group) in groups.iter().enumerate() {
                    let inputs: Vec<Input> = group.iter().map(|(vk, down)| vk_event(*vk, *down)).collect();
                    send(&inputs);
                    if i + 1 < groups.len() {
                        std::thread::sleep(Duration::from_millis(40));
                    }
                }
            }
            Action::Text(text) => {
                for c in text.chars() {
                    send(&typed(c));
                    std::thread::sleep(Duration::from_millis(4));
                }
            }
            Action::Wheel { dx, dy } => {
                place(h, pos.0, pos.1);
                let mut v = Vec::new();
                if dy != 0.0 {
                    v.push(mouse(WHEEL, (dy.round() as i32 * 120) as u32));
                }
                if dx != 0.0 {
                    v.push(mouse(HWHEEL, (dx.round() as i32 * 120) as u32));
                }
                send(&v);
            }
        }
    }
}

impl Win {
    /// Finds the window and puts it on top so that real input reaches it.
    pub fn find(title: &str, trace: bool) -> Option<Self> {
        let wide: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
        let h = unsafe { FindWindowW(std::ptr::null(), wide.as_ptr()) };
        if h == 0 {
            eprintln!("[driver] window {title:?} not found: no input will be sent");
            return None;
        }
        unsafe {
            // HWND_TOPMOST, keep size and position, show.
            SetWindowPos(h, -1, 0, 0, 0, 0, 0x0001 | 0x0002 | 0x0040);
            SetForegroundWindow(h);
            if trace {
                // WH_GETMESSAGE for the window thread.
                SetWindowsHookExW(3, trace_messages, 0, GetCurrentThreadId());
            }
        }
        Some(Self { h })
    }

    pub fn handle(&self) -> isize {
        self.h
    }

    /// Starts the thread that injects input into this window.
    pub fn input_thread(self) -> Option<Sender<Action>> {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::Builder::new().name("driver-input".into()).spawn(move || run(self.h, rx)).ok()?;
        Some(tx)
    }
}
