//! Vector icons: the SVG markup of the web UI. Paths are parsed and flattened, then filled as
//! polygons with non-zero winding (so holes come out as authored) using exact coverage.

use eframe::egui::{Color32, Pos2, Rect};

use crate::kit::Pen;

pub type Pt = (f32, f32);
type Edge = (f32, f32, f32, f32);

// ---------------------------------------------------------------- path parsing

struct Cur<'a> {
    s: &'a [u8],
    i: usize,
}

impl<'a> Cur<'a> {
    fn skip(&mut self) {
        while self.i < self.s.len() && (self.s[self.i].is_ascii_whitespace() || self.s[self.i] == b',') {
            self.i += 1;
        }
    }

    fn number(&mut self) -> Option<f32> {
        self.skip();
        let s = self.s;
        let start = self.i;
        let mut i = self.i;
        if i < s.len() && (s[i] == b'+' || s[i] == b'-') {
            i += 1;
        }
        let mut digits = 0;
        while i < s.len() && s[i].is_ascii_digit() {
            i += 1;
            digits += 1;
        }
        if i < s.len() && s[i] == b'.' {
            i += 1;
            while i < s.len() && s[i].is_ascii_digit() {
                i += 1;
                digits += 1;
            }
        }
        if digits == 0 {
            self.i = start;
            return None;
        }
        if i < s.len() && (s[i] | 0x20) == b'e' {
            let mut j = i + 1;
            if j < s.len() && (s[j] == b'+' || s[j] == b'-') {
                j += 1;
            }
            if j < s.len() && s[j].is_ascii_digit() {
                while j < s.len() && s[j].is_ascii_digit() {
                    j += 1;
                }
                i = j;
            }
        }
        self.i = i;
        Some(std::str::from_utf8(&s[start..i]).ok()?.parse::<f32>().ok()?)
    }

    fn flag(&mut self) -> Option<bool> {
        self.skip();
        match self.s.get(self.i) {
            Some(b'0') => {
                self.i += 1;
                Some(false)
            }
            Some(b'1') => {
                self.i += 1;
                Some(true)
            }
            _ => None,
        }
    }

    fn cmd(&mut self) -> Option<u8> {
        self.skip();
        match self.s.get(self.i) {
            Some(c) if c.is_ascii_alphabetic() => {
                self.i += 1;
                Some(*c)
            }
            _ => None,
        }
    }
}

/// The SVG endpoint-to-centre arc conversion (SVG 1.1 F.6.5), appended as a flattened arc.
fn svg_arc(out: &mut Vec<Pt>, from: Pt, to: Pt, mut rx: f32, mut ry: f32, large: bool, sweep: bool) {
    if rx.abs() < 1e-6 || ry.abs() < 1e-6 || from == to {
        out.push(to);
        return;
    }
    rx = rx.abs();
    ry = ry.abs();
    // Half the endpoint difference (F.6.5.1).
    let (x1, y1) = ((from.0 - to.0) / 2.0, (from.1 - to.1) / 2.0);
    let lam = (x1 * x1) / (rx * rx) + (y1 * y1) / (ry * ry);
    if lam > 1.0 {
        let s = lam.sqrt();
        rx *= s;
        ry *= s;
    }
    let num = rx * rx * ry * ry - rx * rx * y1 * y1 - ry * ry * x1 * x1;
    let den = rx * rx * y1 * y1 + ry * ry * x1 * x1;
    let coef = (if large == sweep { -1.0 } else { 1.0 }) * (num / den).max(0.0).sqrt();
    let (cxp, cyp) = (coef * rx * y1 / ry, -coef * ry * x1 / rx);
    let (cx, cy) = (cxp + (from.0 + to.0) / 2.0, cyp + (from.1 + to.1) / 2.0);
    let ang = |ux: f32, uy: f32, vx: f32, vy: f32| {
        let dot = ux * vx + uy * vy;
        let len = (ux * ux + uy * uy).sqrt() * (vx * vx + vy * vy).sqrt();
        let mut a = (dot / len).clamp(-1.0, 1.0).acos();
        if ux * vy - uy * vx < 0.0 {
            a = -a;
        }
        a
    };
    let (ux, uy) = ((x1 - cxp) / rx, (y1 - cyp) / ry);
    let (vx, vy) = ((-x1 - cxp) / rx, (-y1 - cyp) / ry);
    let theta1 = ang(1.0, 0.0, ux, uy);
    let mut delta = ang(ux, uy, vx, vy);
    if !sweep && delta > 0.0 {
        delta -= std::f32::consts::TAU;
    } else if sweep && delta < 0.0 {
        delta += std::f32::consts::TAU;
    }
    let n = ((delta.abs() / std::f32::consts::TAU * 72.0).ceil() as usize).max(2);
    for i in 1..=n {
        let a = theta1 + delta * i as f32 / n as f32;
        out.push((cx + rx * a.cos(), cy + ry * a.sin()));
    }
}

fn cubic(out: &mut Vec<Pt>, c1: Pt, c2: Pt, p: Pt) {
    let p0 = *out.last().unwrap_or(&c1);
    for i in 1..=32 {
        let t = i as f32 / 32.0;
        let u = 1.0 - t;
        out.push((
            u * u * u * p0.0 + 3.0 * u * u * t * c1.0 + 3.0 * u * t * t * c2.0 + t * t * t * p.0,
            u * u * u * p0.1 + 3.0 * u * u * t * c1.1 + 3.0 * u * t * t * c2.1 + t * t * t * p.1,
        ));
    }
}

/// Parses an SVG path `d` into subpaths of view-box points, each with its `closed` flag.
pub fn parse_path(d: &str) -> Vec<(Vec<Pt>, bool)> {
    let mut c = Cur { s: d.as_bytes(), i: 0 };
    let mut subs: Vec<(Vec<Pt>, bool)> = Vec::new();
    let mut cur: Vec<Pt> = Vec::new();
    let mut x = 0.0;
    let mut y = 0.0;
    let mut sx = 0.0;
    let mut sy = 0.0;
    let mut px = 0.0;
    let mut py = 0.0;
    let mut last = 0u8;
    loop {
        // A command letter may be omitted when the previous one is repeated — except `Z`,
        // which takes no parameters and would repeat forever.
        let mut cmd = match c.cmd() {
            Some(ch) => ch,
            None if last != 0 && !last.eq_ignore_ascii_case(&b'z') => last,
            None => break,
        };
        let upper = cmd.to_ascii_uppercase();
        let rel = cmd.is_ascii_lowercase();
        let num = |c: &mut Cur| -> Option<Pt> {
            let a = c.number()?;
            let b = c.number()?;
            Some((a, b))
        };
        let (ox, oy) = if rel { (x, y) } else { (0.0, 0.0) };
        match upper {
            b'M' => {
                let Some((nx, ny)) = num(&mut c) else { break };
                if !cur.is_empty() {
                    subs.push((std::mem::take(&mut cur), false));
                }
                (x, y) = (ox + nx, oy + ny);
                (sx, sy) = (x, y);
                cur.push((x, y));
                cmd = if rel { b'l' } else { b'L' };
            }
            b'L' => {
                let Some((nx, ny)) = num(&mut c) else { break };
                (x, y) = (ox + nx, oy + ny);
                cur.push((x, y));
            }
            b'H' => {
                let Some(nx) = c.number() else { break };
                x = ox + nx;
                cur.push((x, y));
            }
            b'V' => {
                let Some(ny) = c.number() else { break };
                y = oy + ny;
                cur.push((x, y));
            }
            b'C' => {
                let (Some(a), Some(b), Some(p)) = (num(&mut c), num(&mut c), num(&mut c)) else { break };
                cubic(&mut cur, (ox + a.0, oy + a.1), (ox + b.0, oy + b.1), (ox + p.0, oy + p.1));
                (px, py) = (ox + b.0, oy + b.1);
                (x, y) = (ox + p.0, oy + p.1);
            }
            b'S' => {
                let (Some(b), Some(p)) = (num(&mut c), num(&mut c)) else { break };
                let a = if matches!(last | 0x20, b'c' | b's') { (2.0 * x - px, 2.0 * y - py) } else { (x, y) };
                cubic(&mut cur, a, (ox + b.0, oy + b.1), (ox + p.0, oy + p.1));
                (px, py) = (ox + b.0, oy + b.1);
                (x, y) = (ox + p.0, oy + p.1);
            }
            b'Q' => {
                let (Some(q), Some(p)) = (num(&mut c), num(&mut c)) else { break };
                let (qx, qy) = (ox + q.0, oy + q.1);
                cubic(&mut cur, (x + 2.0 / 3.0 * (qx - x), y + 2.0 / 3.0 * (qy - y)), (ox + p.0 + 2.0 / 3.0 * (qx - ox - p.0), oy + p.1 + 2.0 / 3.0 * (qy - oy - p.1)), (ox + p.0, oy + p.1));
                (px, py) = (qx, qy);
                (x, y) = (ox + p.0, oy + p.1);
            }
            b'T' => {
                let Some(p) = num(&mut c) else { break };
                let (qx, qy) = if matches!(last | 0x20, b'q' | b't') { (2.0 * x - px, 2.0 * y - py) } else { (x, y) };
                cubic(&mut cur, (x + 2.0 / 3.0 * (qx - x), y + 2.0 / 3.0 * (qy - y)), (ox + p.0 + 2.0 / 3.0 * (qx - ox - p.0), oy + p.1 + 2.0 / 3.0 * (qy - oy - p.1)), (ox + p.0, oy + p.1));
                (px, py) = (qx, qy);
                (x, y) = (ox + p.0, oy + p.1);
            }
            b'A' => {
                let (Some(rx), Some(ry), Some(_rot), Some(large), Some(sweep), Some(p)) = (c.number(), c.number(), c.number(), c.flag(), c.flag(), num(&mut c)) else { break };
                let to = (ox + p.0, oy + p.1);
                svg_arc(&mut cur, (x, y), to, rx, ry, large, sweep);
                (x, y) = to;
            }
            b'Z' => {
                if !cur.is_empty() {
                    subs.push((std::mem::take(&mut cur), true));
                }
                (x, y) = (sx, sy);
                cur.push((x, y));
            }
            _ => break,
        }
        last = cmd;
    }
    if !cur.is_empty() {
        subs.push((cur, false));
    }
    subs
}

/// `<circle>` as a closed polyline.
fn circle_pts(cx: f32, cy: f32, r: f32) -> Vec<Pt> {
    (0..=192).map(|i| {
        let a = std::f32::consts::TAU * i as f32 / 192.0;
        (cx + r * a.cos(), cy + r * a.sin())
    }).collect()
}

/// `<rect rx>` as a closed clockwise polyline.
fn rect_pts(x: f32, y: f32, w: f32, h: f32, r: f32) -> Vec<Pt> {
    let t = std::f32::consts::TAU / 4.0;
    let mut v = vec![(x + r, y), (x + w - r, y)];
    let corner = |v: &mut Vec<Pt>, cx: f32, cy: f32, a0: f32| {
        for i in 1..=16 {
            let a = a0 + t * i as f32 / 16.0;
            v.push((cx + r * a.cos(), cy + r * a.sin()));
        }
    };
    corner(&mut v, x + w - r, y + r, -t);
    v.push((x + w, y + h - r));
    corner(&mut v, x + w - r, y + h - r, 0.0);
    v.push((x + r, y + h));
    corner(&mut v, x + r, y + h - r, t);
    v.push((x, y + r));
    corner(&mut v, x + r, y + r, 2.0 * t);
    v
}

/// Outline of a stroke of width `w` along a polyline: miter joins, butt caps.
fn stroke_edges(pts: &[Pt], closed: bool, w: f32) -> Vec<Edge> {
    let h = w / 2.0;
    let n = pts.len();
    let mut segs: Vec<(Pt, Pt, Pt)> = Vec::new();
    let count = if closed { n } else { n.saturating_sub(1) };
    for i in 0..count {
        let (a, b) = (pts[i], pts[(i + 1) % n]);
        let (dx, dy) = (b.0 - a.0, b.1 - a.1);
        let len = (dx * dx + dy * dy).sqrt();
        if len > 1e-6 {
            segs.push((a, b, (dy / len, -dx / len)));
        }
    }
    let mut out: Vec<Edge> = Vec::new();
    let mut ring = |p: &[Pt], out: &mut Vec<Edge>| {
        for i in 0..p.len() {
            let (a, b) = (p[i], p[(i + 1) % p.len()]);
            out.push((a.0, a.1, b.0, b.1));
        }
    };
    for (a, b, nr) in &segs {
        let off = |p: Pt, s: f32| (p.0 + nr.0 * h * s, p.1 + nr.1 * h * s);
        // Orientation follows the segment quads: (b+n, a+n, a-n, b-n).
        ring(&[off(*b, 1.0), off(*a, 1.0), off(*a, -1.0), off(*b, -1.0)], &mut out);
    }
    let joins = if closed { segs.len() } else { segs.len().saturating_sub(1) };
    for i in 0..joins {
        let (s1, s2) = (&segs[i], &segs[(i + 1) % segs.len()]);
        let b = s1.1;
        let (n1, n2) = (s1.2, s2.2);
        let dot = n1.0 * n2.0 + n1.1 * n2.1;
        if dot < -0.99 {
            continue;
        }
        let k = h / (1.0 + dot);
        let m = (b.0 + (n1.0 + n2.0) * k, b.1 + (n1.1 + n2.1) * k);
        let p1 = (b.0 + n1.0 * h, b.1 + n1.1 * h);
        let p2 = (b.0 + n2.0 * h, b.1 + n2.1 * h);
        let cross = (p1.0 - b.0) * (p2.1 - b.1) - (p1.1 - b.1) * (p2.0 - b.0);
        // Same orientation as the segment quads (negative shoelace in screen coordinates).
        let (q1, q2) = if cross >= 0.0 { (p2, p1) } else { (p1, p2) };
        ring(&[b, q1, m, q2], &mut out);
        let (r1, r2) = ((2.0 * b.0 - q1.0, 2.0 * b.1 - q1.1), (2.0 * b.0 - q2.0, 2.0 * b.1 - q2.1));
        ring(&[b, r1, r2], &mut out);
    }
    out
}

// ---------------------------------------------------------------- icons

#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Icon {
    Connect,
    Disconnect,
    Copy,
    Folder,
    ProjectFolder,
    Robot,
    User,
    CopyBubble,
    Check,
    Send,
    WinMinimize,
    WinMaximize,
    WinRestore,
    WinClose,
    ArrowUp,
    ArrowDown,
}

impl Icon {
    /// Side length of the view box the icon was authored in.
    pub fn view_box(self) -> f32 {
        match self {
            Icon::Robot | Icon::User | Icon::CopyBubble | Icon::Check | Icon::Send => 24.0,
            Icon::WinMinimize | Icon::WinMaximize | Icon::WinRestore | Icon::WinClose => 10.0,
            _ => 16.0,
        }
    }

    /// `(fill subpaths, stroked subpaths with width)` in view-box units.
    fn parts(self) -> (Vec<Vec<Pt>>, Vec<(Vec<Pt>, bool, f32)>) {
        let mut fills: Vec<Vec<Pt>> = Vec::new();
        let mut strokes: Vec<(Vec<Pt>, bool, f32)> = Vec::new();
        let mut fill_path = |d: &str, fills: &mut Vec<Vec<Pt>>| {
            for (p, _) in parse_path(d) {
                if p.len() > 2 {
                    fills.push(p);
                }
            }
        };
        let mut stroke_path = |d: &str, w: f32, strokes: &mut Vec<(Vec<Pt>, bool, f32)>| {
            for (p, closed) in parse_path(d) {
                strokes.push((p, closed, w));
            }
        };
        match self {
            Icon::Connect => {
                strokes.push((circle_pts(8.0, 8.0, 6.0), true, 1.3));
                fill_path("M6.5 5.1v5.8L11.4 8z", &mut fills);
            }
            Icon::Disconnect => {
                strokes.push((circle_pts(8.0, 8.0, 6.0), true, 1.3));
                fills.push(rect_pts(5.5, 5.5, 5.0, 5.0, 0.7));
            }
            Icon::Copy => {
                strokes.push((rect_pts(5.2, 5.2, 7.6, 7.6, 1.2), true, 1.3));
                stroke_path("M3.4 10.4V4.2A1.2 1.2 0 0 1 4.6 3h6.2", 1.3, &mut strokes);
            }
            Icon::Folder => fill_path(
                "M1.5 3.75A1.25 1.25 0 0 1 2.75 2.5h3.1c.3 0 .58.14.76.37l.72.9c.18.23.46.37.76.37h5.16A1.25 1.25 0 0 1 14.5 5.4v6.85A1.25 1.25 0 0 1 13.25 13.5H2.75A1.25 1.25 0 0 1 1.5 12.25V3.75z",
                &mut fills,
            ),
            Icon::ProjectFolder => fill_path(
                "M2 3.5h5.2l.8 1.2H14A1.5 1.5 0 0 1 15.5 6.2v6.3A1.5 1.5 0 0 1 14 14H2A1.5 1.5 0 0 1 .5 12.5v-8A1.5 1.5 0 0 1 2 3.5z",
                &mut fills,
            ),
            Icon::Robot => fill_path(
                "M12 3.2a1.8 1.8 0 0 1 1.8 1.8v.9h1.7A2.6 2.6 0 0 1 18.1 8.5v7.2a2.6 2.6 0 0 1-2.6 2.6H8.5a2.6 2.6 0 0 1-2.6-2.6V8.5A2.6 2.6 0 0 1 8.5 5.9h1.7V5a1.8 1.8 0 0 1 1.8-1.8Zm-2.6 7.2a1.15 1.15 0 1 0 0 2.3 1.15 1.15 0 0 0 0-2.3Zm5.2 0a1.15 1.15 0 1 0 0 2.3 1.15 1.15 0 0 0 0-2.3Z",
                &mut fills,
            ),
            Icon::User => fill_path(
                "M12 5.2a3.3 3.3 0 1 1 0 6.6 3.3 3.3 0 0 1 0-6.6Zm0 8.4c3.5 0 6.6 1.7 6.6 4.1v.9H5.4v-.9c0-2.4 3.1-4.1 6.6-4.1Z",
                &mut fills,
            ),
            Icon::CopyBubble => fill_path(
                "M15.5 4.5h-7A1.5 1.5 0 0 0 7 6v1H6a1.5 1.5 0 0 0-1.5 1.5v9A1.5 1.5 0 0 0 6 19h7a1.5 1.5 0 0 0 1.5-1.5V16H16a1.5 1.5 0 0 0 1.5-1.5v-9A1.5 1.5 0 0 0 16 4.5h-.5ZM13 17.5H6.5v-8H7V16A1.5 1.5 0 0 0 8.5 17.5H13Zm3.5-3h-7v-9h7Z",
                &mut fills,
            ),
            Icon::Check => fill_path("M9.4 16.2 5.6 12.4l1.2-1.2 2.6 2.6 7.4-7.4 1.2 1.2z", &mut fills),
            Icon::Send => fill_path(
                "M4.2 11.1 18.6 4.8a.9.9 0 0 1 1.2 1.1L13.4 19.4a.9.9 0 0 1-1.6.1l-2.5-4.8-4.8-2.4a.9.9 0 0 1-.3-1.2Z",
                &mut fills,
            ),
            Icon::WinMinimize => stroke_path("M1 5h8", 1.2, &mut strokes),
            Icon::WinMaximize => stroke_path("M1.5 1.5h7v7h-7z", 1.2, &mut strokes),
            Icon::WinRestore => {
                stroke_path("M2 3.5h5.5v5.5H2z", 1.2, &mut strokes);
                stroke_path("M3.5 3.5V2h5.5v5.5H7.5", 1.2, &mut strokes);
            }
            Icon::WinClose => {
                stroke_path("M1.5 1.5l7 7M8.5 1.5l-7 7", 1.2, &mut strokes);
            }
            Icon::ArrowUp => fill_path("M8 2.2 13.2 8h-3.1v5.8H5.9V8H2.8L8 2.2z", &mut fills),
            Icon::ArrowDown => fill_path("M8 13.8 2.8 8h3.1V2.2h4.2V8h3.1L8 13.8z", &mut fills),
        }
        (fills, strokes)
    }
}

/// Draws `icon` in `color`, filling the square `r` (the view box is scaled to it).
pub fn draw(pen: &Pen, icon: Icon, r: Rect, color: Color32) {
    let vb = icon.view_box();
    let k = r.width() / vb;
    let (ox, oy) = (r.left(), r.top());
    let (fills, strokes) = icon.parts();
    let mut edges: Vec<Edge> = Vec::new();
    for p in &fills {
        for i in 0..p.len() {
            let (a, b) = (p[i], p[(i + 1) % p.len()]);
            edges.push((ox + a.0 * k, oy + a.1 * k, ox + b.0 * k, oy + b.1 * k));
        }
    }
    for (p, closed, width) in &strokes {
        for e in stroke_edges(p, *closed, *width) {
            edges.push((ox + e.0 * k, oy + e.1 * k, ox + e.2 * k, oy + e.3 * k));
        }
    }
    pen.poly(&edges, color);
}

/// Square of side `size` centred in `r` (CSS `place-items: center`), its top-left snapped to a
/// device pixel like the reference does with inline SVG boxes.
pub fn centered(pen: &Pen, r: Rect, size: f32) -> Rect {
    let c = r.center();
    let s = pen.s();
    let x = ((c.x - size / 2.0) * s).round() / s;
    let y = ((c.y - size / 2.0) * s).round() / s;
    Rect::from_min_size(Pos2::new(x, y), eframe::egui::vec2(size, size))
}
