//! Simple file-based persistence for the host server.
//!
//! Data is stored in a `data/` folder next to the server executable.
//! Each play session gets its own subfolder.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use base64::Engine;
use chrono::Local;
use image::{Rgba, RgbaImage};
use shared::{Drawing, RoomConfig};

static SESSION_DIR: Mutex<Option<PathBuf>> = Mutex::new(None);

fn data_dir() -> PathBuf {
    let base = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|p| p.to_path_buf()))
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
    base.join("data")
}

pub fn ensure_dir() {
    let _ = fs::create_dir_all(data_dir());
    let _ = fs::create_dir_all(data_dir().join("avatars"));
}

pub fn init_session() -> String {
    ensure_dir();
    let now = Local::now();
    let name = format!(
        "{}_{}_{}_{}-{}-{}_session",
        now.format("%d"),
        now.format("%m"),
        now.format("%Y"),
        now.format("%H"),
        now.format("%M"),
        now.format("%S")
    );
    let dir = data_dir().join(&name);
    let _ = fs::create_dir_all(&dir);
    let _ = fs::create_dir_all(dir.join("drawings"));
    let _ = fs::create_dir_all(dir.join("avatars"));
    if let Ok(mut g) = SESSION_DIR.lock() {
        *g = Some(dir);
    }
    name
}

pub fn session_dir() -> PathBuf {
    SESSION_DIR
        .lock()
        .ok()
        .and_then(|g| g.clone())
        .unwrap_or_else(|| {
            ensure_dir();
            data_dir()
        })
}

pub fn session_name() -> String {
    session_dir()
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("session")
        .to_string()
}

fn read_json<T: serde::de::DeserializeOwned>(path: &PathBuf) -> Option<T> {
    let raw = fs::read_to_string(path).ok()?;
    serde_json::from_str(&raw).ok()
}

fn write_json<T: serde::Serialize>(path: &PathBuf, value: &T) {
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if let Ok(raw) = serde_json::to_string_pretty(value) {
        let _ = fs::write(path, raw);
    }
}

// ---- banned (global) ----
pub fn load_banned() -> HashSet<String> {
    ensure_dir();
    read_json(&data_dir().join("banned.json")).unwrap_or_default()
}

pub fn save_banned(set: &HashSet<String>) {
    ensure_dir();
    write_json(&data_dir().join("banned.json"), set);
}

// ---- room config (session) ----
pub fn load_config() -> RoomConfig {
    let dir = session_dir();
    read_json(&dir.join("room_config.json")).unwrap_or_default()
}

pub fn save_config(cfg: &RoomConfig) {
    let dir = session_dir();
    let _ = fs::create_dir_all(&dir);
    write_json(&dir.join("room_config.json"), cfg);
}

// ---- drawings (session) ----
pub fn load_drawings() -> Vec<Drawing> {
    let dir = session_dir();
    read_json(&dir.join("drawings.json")).unwrap_or_default()
}

pub fn save_drawings(drawings: &[Drawing]) {
    let dir = session_dir();
    let _ = fs::create_dir_all(&dir);
    write_json(&dir.join("drawings.json"), &drawings);
    // write pngs
    let png_dir = dir.join("drawings");
    let _ = fs::create_dir_all(&png_dir);
    for d in drawings {
        save_drawing_png(&png_dir, d);
    }
}

fn save_drawing_png(dir: &Path, d: &Drawing) {
    let w = 640u32;
    let h = 400u32;
    let mut img = RgbaImage::new(w, h);
    // fill bg
    let bg = parse_color(&d.bg_color);
    for p in img.pixels_mut() {
        *p = bg;
    }
    // draw ops
    for op in &d.ops {
        draw_op_png(&mut img, op);
    }
    let fname = format!("turn_{}_{}.png", d.turn, sanitize_filename(&d.drawer));
    let _ = img.save(dir.join(fname));
}

fn parse_color(hex: &str) -> Rgba<u8> {
    let hex = hex.trim_start_matches('#');
    if hex.len() == 6 {
        let r = u8::from_str_radix(&hex[0..2], 16).unwrap_or(255);
        let g = u8::from_str_radix(&hex[2..4], 16).unwrap_or(255);
        let b = u8::from_str_radix(&hex[4..6], 16).unwrap_or(255);
        Rgba([r, g, b, 255])
    } else {
        Rgba([255, 255, 255, 255])
    }
}

fn draw_op_png(img: &mut RgbaImage, op: &shared::DrawOp) {
    use shared::DrawOp;
    match op {
        DrawOp::Clear => {
            for p in img.pixels_mut() {
                *p = Rgba([255, 255, 255, 255]);
            }
        }
        DrawOp::Pencil { style, from, to }
        | DrawOp::Line { style, from, to } => {
            let color = if style.erase {
                Rgba([255, 255, 255, 255])
            } else {
                parse_color(&style.color)
            };
            let thickness = style.width.max(1.0) as i32;
            draw_line(img, from, to, color, thickness);
        }
        DrawOp::Rect { style, from, to } => {
            let color = if style.erase {
                Rgba([255, 255, 255, 255])
            } else {
                parse_color(&style.color)
            };
            let thickness = style.width.max(1.0) as i32;
            // outline rect
            let x0 = (from[0].min(to[0]) * 640.0) as i32;
            let y0 = (from[1].min(to[1]) * 400.0) as i32;
            let x1 = (from[0].max(to[0]) * 640.0) as i32;
            let y1 = (from[1].max(to[1]) * 400.0) as i32;
            // top/bottom
            for x in x0..=x1 {
                for t in 0..thickness {
                    put(img, x, y0 + t, color);
                    put(img, x, y1 - t, color);
                }
            }
            for y in y0..=y1 {
                for t in 0..thickness {
                    put(img, x0 + t, y, color);
                    put(img, x1 - t, y, color);
                }
            }
        }
        DrawOp::Ellipse { style, from, to } => {
            let color = if style.erase {
                Rgba([255, 255, 255, 255])
            } else {
                parse_color(&style.color)
            };
            let thickness = style.width.max(1.0) as i32;
            let cx = ((from[0] + to[0]) / 2.0 * 640.0) as i32;
            let cy = ((from[1] + to[1]) / 2.0 * 400.0) as i32;
            let rx = ((to[0] - from[0]).abs() / 2.0 * 640.0) as i32;
            let ry = ((to[1] - from[1]).abs() / 2.0 * 400.0) as i32;
            // parametric outline
            let steps = ((rx.max(ry) * 4).max(10)) as usize;
            for i in 0..steps {
                let a = (i as f64 / steps as f64) * std::f64::consts::TAU;
                let x = cx + (a.cos() * rx as f64) as i32;
                let y = cy + (a.sin() * ry as f64) as i32;
                for t in 0..thickness {
                    put(img, x + t, y, color);
                    put(img, x, y + t, color);
                }
            }
        }
    }
}

fn put(img: &mut RgbaImage, x: i32, y: i32, c: Rgba<u8>) {
    if x >= 0 && y >= 0 && (x as u32) < img.width() && (y as u32) < img.height() {
        img.put_pixel(x as u32, y as u32, c);
    }
}

fn draw_line(img: &mut RgbaImage, from: &[f32; 2], to: &[f32; 2], color: Rgba<u8>, thickness: i32) {
    let x0 = (from[0] * 640.0) as i32;
    let y0 = (from[1] * 400.0) as i32;
    let x1 = (to[0] * 640.0) as i32;
    let y1 = (to[1] * 400.0) as i32;
    let dx = (x1 - x0).abs();
    let dy = (y1 - y0).abs();
    let sx = if x0 < x1 { 1 } else { -1 };
    let sy = if y0 < y1 { 1 } else { -1 };
    let mut err = dx - dy;
    let mut x = x0;
    let mut y = y0;
    loop {
        for tx in -(thickness / 2)..=(thickness / 2) {
            for ty in -(thickness / 2)..=(thickness / 2) {
                put(img, x + tx, y + ty, color);
            }
        }
        if x == x1 && y == y1 {
            break;
        }
        let e2 = 2 * err;
        if e2 > -dy {
            err -= dy;
            x += sx;
        }
        if e2 < dx {
            err += dx;
            y += sy;
        }
    }
}

fn sanitize_filename(s: &str) -> String {
    s.chars()
        .map(|c| if c.is_alphanumeric() { c } else { '_' })
        .collect()
}

// ---- avatars cache (global) ----
pub fn load_avatars() -> HashMap<String, String> {
    ensure_dir();
    let mut map = HashMap::new();
    let dir = data_dir().join("avatars");
    if let Ok(entries) = fs::read_dir(&dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("txt") {
                continue;
            }
            if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
                if let Ok(content) = fs::read_to_string(&path) {
                    map.insert(stem.to_string(), content);
                }
            }
        }
    }
    map
}

pub fn save_avatar(client_id: &str, data_url: &str) {
    ensure_dir();
    let safe: String = client_id
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { '_' })
        .collect();
    let _ = fs::write(data_dir().join("avatars").join(format!("{}.txt", safe)), data_url);
    // also save png in session avatars
    save_avatar_png(&safe, data_url);
}

pub fn save_avatar_png(client_id: &str, data_url: &str) {
    let dir = session_dir().join("avatars");
    let _ = fs::create_dir_all(&dir);
    // decode data url
    if let Some(comma) = data_url.find(',') {
        let b64 = &data_url[comma + 1..];
        if let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(b64) {
            if let Ok(img) = image::load_from_memory(&bytes) {
                let _ = img.save(dir.join(format!("{}.png", client_id)));
            }
        }
    }
}

// ---- users (session) ----
pub fn save_users(users: &[(String, String)]) {
    let dir = session_dir();
    let _ = fs::create_dir_all(&dir);
    let mut s = String::new();
    for (id, name) in users {
        s.push_str(&format!("{} {}\n", id, name));
    }
    let _ = fs::write(dir.join("users.txt"), s);
}

// ---- chat log (session) ----
pub fn append_chat(line: &str) {
    let dir = session_dir();
    let _ = fs::create_dir_all(&dir);
    use std::io::Write;
    if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(dir.join("chat.txt")) {
        let _ = writeln!(f, "{}", line);
    }
}

// ---- stats (session) ----
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, Default)]
pub struct MatchResult {
    pub turn: u32,
    pub winner: String,
    pub scores: HashMap<String, u32>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, Default)]
pub struct Statistics {
    pub matches: Vec<MatchResult>,
    pub totals: HashMap<String, u32>,
}

pub fn load_stats() -> Statistics {
    let dir = session_dir();
    read_json(&dir.join("statistics.json")).unwrap_or_default()
}

pub fn save_stats(stats: &Statistics) {
    let dir = session_dir();
    let _ = fs::create_dir_all(&dir);
    write_json(&dir.join("statistics.json"), stats);
}

// ---- sessions list ----
pub fn list_sessions() -> Vec<String> {
    ensure_dir();
    let mut out = Vec::new();
    if let Ok(entries) = fs::read_dir(data_dir()) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                if let Some(name) = path.file_name().and_then(|s| s.to_str()) {
                    if name.ends_with("_session") {
                        out.push(name.to_string());
                    }
                }
            }
        }
    }
    out.sort();
    out
}

pub fn load_session_drawings(session: &str) -> Vec<Drawing> {
    let dir = data_dir().join(session);
    read_json(&dir.join("drawings.json")).unwrap_or_default()
}