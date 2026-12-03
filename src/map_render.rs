//! Native map-renderer extension (pure Rust, in-process, zero dependencies).
//!
//! Reads `WorldState` directly through the shared `Client` and renders a crisp
//! high-resolution PNG showing:
//!   - realistic terrain colors keyed by the server's floor block NAME,
//!   - subtle per-tile variation so flat areas have texture,
//!   - ore deposits (overlay_id) in distinct mineral colors,
//!   - buildings in team colors,
//!   - large, unblurred player markers drawn AFTER scaling.
//!
//! Terrain uses nearest-neighbour scaling (crisp tiles, no blur). Output size
//! is configurable (env `MD_MAP_SIZE`, default 1200) because a ~500x500 map
//! compressed to 400px loses all detail.

use crate::client::Client;
use crate::ext::{NativeExtension, ToolDesc};
use crate::mcp::Json;
use crate::png::encode_png;
use crate::world::WorldState;
use std::sync::atomic::{AtomicU64, AtomicU32, Ordering};
use std::sync::Arc;

const SCHEMA: &str = r#"{"type":"object","properties":{}}"#;
const SCHEMA_INT: &str = r#"{"type":"object","properties":{"seconds":{"type":"integer"}},"required":["seconds"]}"#;
const SCHEMA_SIZE: &str = r#"{"type":"object","properties":{"size":{"type":"integer"}},"required":["size"]}"#;

pub struct MapRenderer {
    interval: AtomicU64,
    /// Explicit output side length in pixels; 0 = auto (pixels-per-tile).
    size: AtomicU32,
    /// Auto mode: pixels allocated to each map tile (crisp square blocks).
    ppt: AtomicU32,
    out_dir: String,
    renders: AtomicU64,
}

impl MapRenderer {
    pub fn new() -> Self {
        // MD_MAP_SIZE (explicit) overrides MD_MAP_PPT (auto, default 6 px/tile).
        let size = std::env::var("MD_MAP_SIZE").ok().and_then(|v| v.parse().ok()).unwrap_or(0u32);
        let ppt = std::env::var("MD_MAP_PPT").ok().and_then(|v| v.parse().ok()).unwrap_or(12u32);
        let out_dir = std::env::var("MD_MAP_OUT").unwrap_or_else(|_| "map_out".into());
        let interval = std::env::var("MD_MAP_INTERVAL").ok().and_then(|v| v.parse().ok()).unwrap_or(120u64);
        Self {
            interval: AtomicU64::new(interval),
            size: AtomicU32::new(size),
            ppt: AtomicU32::new(ppt.max(1)),
            out_dir,
            renders: AtomicU64::new(0),
        }
    }

    /// Realistic floor color by the server's block name (build 160 names use
    /// hyphens, e.g. "sand-floor"). Unknown/modded floors get a stable earthy
    /// tone rather than a neon hash.
    fn floor_color(fid: u16) -> (u8, u8, u8) {
        let name = crate::world::block_name(fid);
        let n = name.to_ascii_lowercase();
        let c = if n.contains("water") {
            if n.contains("tainted") { (58, 92, 96) }
            else if n.contains("deep") { (28, 72, 112) }
            else if n.contains("sand") { (74, 132, 148) }
            else { (46, 116, 162) }
        } else if n.contains("molten-slag") || n.contains("magma") {
            (214, 92, 40)
        } else if n.contains("tar") {
            (46, 42, 40)
        } else if n.contains("darksand") {
            (150, 122, 82)
        } else if n.contains("sand") {
            (214, 188, 126)
        } else if n.contains("metal-floor") || n.contains("metal") {
            // Slight brightness step by suffix number (metal-floor-2..5).
            let bump = n.chars().filter(|c| c.is_ascii_digit()).last()
                .and_then(|c| c.to_digit(10)).unwrap_or(0) as i32 * 4;
            ((108 + bump) as u8, (114 + bump) as u8, (122 + bump) as u8)
        } else if n.contains("core-zone") {
            (72, 80, 96)
        } else if n.contains("grass") {
            (86, 140, 74)
        } else if n.contains("moss") {
            if n.contains("spore") { (118, 92, 138) } else { (74, 122, 84) }
        } else if n.contains("snow") || n.contains("ice") {
            (198, 214, 226)
        } else if n.contains("salt") {
            (222, 216, 198)
        } else if n.contains("shale") {
            (92, 96, 108)
        } else if n.contains("stone") || n.contains("dacite") || n.contains("rhyolite") {
            if n.contains("crater") { (110, 106, 102) } else { (138, 136, 132) }
        } else if n.contains("dirt") || n.contains("mud") {
            (120, 94, 66)
        } else if n.contains("basalt") || n.contains("char") {
            (66, 64, 70)
        } else if n.contains("magmarock") || n.contains("hotrock") {
            (132, 66, 44)
        } else if n.contains("ferric") || n.contains("red-stone") {
            (156, 96, 78)
        } else if n.contains("beryllic") || n.contains("crystalline") {
            (116, 132, 148)
        } else if n.contains("regolith") {
            (176, 158, 130)
        } else if n.contains("space") || n == "air" || n == "empty" {
            (16, 18, 24)
        } else {
            // Deterministic but subdued earthy color for unknown floors.
            let h = (fid as f64 * 0.6180339887).fract();
            hsv(h, 0.32, 0.42 + ((fid % 5) as f64) * 0.03)
        };
        (c.0.clamp(0, 255) as u8, c.1.clamp(0, 255) as u8, c.2.clamp(0, 255) as u8)
    }

    /// Distinct mineral color by ore block name.
    fn ore_color(oid: u16) -> Option<(u8, u8, u8)> {
        let name = crate::world::block_name(oid);
        let n = name.to_ascii_lowercase();
        if oid == 0 || n == "air" { return None; }
        let c = if n.contains("copper") { (214, 132, 72) }
        else if n.contains("lead") { (158, 166, 178) }
        else if n.contains("coal") || n.contains("graphite") { (58, 62, 70) }
        else if n.contains("titanium") { (132, 190, 214) }
        else if n.contains("thorium") { (222, 112, 158) }
        else if n.contains("scrap") { (128, 120, 106) }
        else if n.contains("tungsten") { (214, 186, 92) }
        else if n.contains("beryllium") { (110, 200, 178) }
        else if n.contains("pebbles") || n.contains("tendrils") { (110, 128, 96) }
        else {
            let h = (oid as f64 * 0.37).fract();
            hsv(h, 0.75, 0.85)
        };
        Some(c)
    }

    fn team_color(team: u8) -> (u8, u8, u8) {
        match team {
            0 => (150, 150, 150),
            1 => (72, 168, 232),
            2 => (222, 84, 84),
            3 => (236, 194, 70),
            4 => (150, 100, 214),
            5 => (96, 200, 120),
            6 => (230, 130, 60),
            _ => (180, 180, 180),
        }
    }

    fn render(&self, w: &WorldState) -> Result<String, String> {
        if w.tiles.is_empty() || w.width == 0 || w.height == 0 {
            return Err("world not loaded".into());
        }
        let mw = w.width as usize;
        let mh = w.height as usize;
        // Auto size = longest map side * pixels-per-tile (each tile stays a
        // crisp square block). Explicit MD_MAP_SIZE / map_set_size overrides.
        let explicit = self.size.load(Ordering::Relaxed);
        let ppt = self.ppt.load(Ordering::Relaxed).max(1);
        let size = if explicit > 0 {
            explicit.clamp(256, 8192)
        } else {
            ((mw.max(mh) as u32) * ppt).clamp(512, 8192)
        };
        let mut out = vec![0u8; (size * size * 3) as usize];

        // Per-tile base color: floor + subtle texture variation + ore.
        // Buildings are drawn as distinct outlined markers AFTER scaling so
        // they read as structures, not as colored ground.
        let mut tile_rgb = vec![(0u8, 0u8, 0u8); w.tiles.len()];
        for (i, t) in w.tiles.iter().enumerate() {
            let (r, g, b) = MapRenderer::floor_color(t.floor_id);
            // Subtle deterministic variation (±5) gives flat terrain texture.
            let x = (i % mw) as i32;
            let y = (i / mw) as i32;
            let jitter = (((x * 7 + y * 13) % 11) - 5) as i32;
            let mut c = (
                (r as i32 + jitter).clamp(0, 255) as u8,
                (g as i32 + jitter).clamp(0, 255) as u8,
                (b as i32 + jitter).clamp(0, 255) as u8,
            );
            if let Some(ore) = MapRenderer::ore_color(t.overlay_id) {
                c = blend(c, ore, 62);
            }
            tile_rgb[i] = c;
        }

        // Nearest-neighbour scale (crisp tiles) preserving aspect ratio.
        let scale = (size as f32 / mw as f32).min(size as f32 / mh as f32);
        let dw = ((mw as f32 * scale) as u32).max(1);
        let dh = ((mh as f32 * scale) as u32).max(1);
        let ox = (size - dw) / 2;
        let oy = (size - dh) / 2;
        for dy in 0..dh {
            let sy = ((dy as usize * mh) / dh as usize).min(mh - 1);
            for dx in 0..dw {
                let sx = ((dx as usize * mw) / dw as usize).min(mw - 1);
                let (r, g, b) = tile_rgb[sy * mw + sx];
                let p = (((oy + dy) * size + ox + dx) as usize) * 3;
                out[p] = r; out[p + 1] = g; out[p + 2] = b;
            }
        }

        // Buildings: distinct outlined squares drawn AFTER scaling. Each is a
        // filled team-colored diamond with a dark border so individual
        // structures are clearly visible even when packed together.
        let bsize = (scale * 0.92).round().max(4.0) as i32; // ~one tile, slightly inset
        for b in &w.buildings {
            let bx = crate::world::unpack_x(b.pos) as f32;
            let by = crate::world::unpack_y(b.pos) as f32;
            let sx = ox as f32 + (bx + 0.5) * scale;
            let sy = oy as f32 + (by + 0.5) * scale;
            building_marker(&mut out, size, sx as i32, sy as i32, bsize, MapRenderer::team_color(b.team));
        }

        // Players: LARGE markers drawn AFTER scaling so they stay crisp.
        // World coordinates are in 1/8-tile units.
        let marker_r = ((size / 110).max(6)).min(28) as i32;
        for p in w.players.iter() {
            let tx = p.x / 8.0;
            let ty = p.y / 8.0;
            let sx = ox as f32 + tx * scale;
            let sy = oy as f32 + ty * scale;
            let (tr, tg, tb) = MapRenderer::team_color(p.team);
            player_marker(&mut out, size, sx as i32, sy as i32, marker_r, (tr, tg, tb));
        }

        let png = encode_png(size, size, &out);
        std::fs::create_dir_all(&self.out_dir)
            .map_err(|e| format!("mkdir {}: {}", self.out_dir, e))?;
        let latest = format!("{}/map_latest.png", self.out_dir);
        let tmp = format!("{}.tmp", latest);
        std::fs::write(&tmp, &png).map_err(|e| e.to_string())?;
        std::fs::rename(&tmp, &latest).map_err(|e| e.to_string())?;
        let n = self.renders.fetch_add(1, Ordering::Relaxed) + 1;
        let players: Vec<String> = w.players.iter().map(|p| {
            format!(r#"{{"name":{},"team":{},"x":{},"y":{}}}"#,
                crate::mcp::jstr(&p.name), p.team,
                (p.x / 8.0) as i32, (p.y / 8.0) as i32)
        }).collect();
        Ok(format!(
            r#"{{"ok":true,"path":{},"map":"{}x{}","output":"{}x{}","bytes":{},"renders":{},"ore_tiles":{},"buildings":{},"players":{},"player_list":[{}]}}"#,
            crate::mcp::jstr(&latest), w.width, w.height, size, size,
            png.len(), n,
            w.tiles.iter().filter(|t| t.overlay_id > 0 && crate::world::block_name(t.overlay_id).to_ascii_lowercase().contains("ore")).count(),
            w.buildings.len(), w.players.len(), players.join(",")
        ))
    }
}

fn blend(a: (u8, u8, u8), b: (u8, u8, u8), pct: i32) -> (u8, u8, u8) {
    (
        ((a.0 as i32 * (100 - pct) + b.0 as i32 * pct) / 100).clamp(0, 255) as u8,
        ((a.1 as i32 * (100 - pct) + b.1 as i32 * pct) / 100).clamp(0, 255) as u8,
        ((a.2 as i32 * (100 - pct) + b.2 as i32 * pct) / 100).clamp(0, 255) as u8,
    )
}

fn hsv(h: f64, s: f64, v: f64) -> (u8, u8, u8) {
    let i = (h * 6.0).floor() as i32;
    let f = h * 6.0 - i as f64;
    let p = v * (1.0 - s);
    let q = v * (1.0 - f * s);
    let t = v * (1.0 - (1.0 - f) * s);
    let (r, g, b) = match i.rem_euclid(6) {
        0 => (v, t, p), 1 => (q, v, p), 2 => (p, v, t),
        3 => (p, q, v), 4 => (t, p, v), _ => (v, p, q),
    };
    ((r * 255.0) as u8, (g * 255.0) as u8, (b * 255.0) as u8)
}

/// Draw a building as a crisp filled square with a dark outline and a bright
/// center highlight, so each structure stands out from the terrain.
fn building_marker(buf: &mut [u8], size: u32, cx: i32, cy: i32, half: i32, team: (u8, u8, u8)) {
    let h = (half / 2).max(2);
    for dy in -h..=h {
        for dx in -h..=h {
            let x = cx + dx; let y = cy + dy;
            if x < 0 || y < 0 || x >= size as i32 || y >= size as i32 { continue; }
            let edge = dx.abs() == h || dy.abs() == h;
            let c = if edge {
                (16, 18, 24) // dark outline
            } else if dx.abs() <= 1 && dy.abs() <= 1 {
                (255, 255, 255) // bright core
            } else {
                ((team.0 as i32 * 130) / 100, (team.1 as i32 * 130) / 100, (team.2 as i32 * 130) / 100)
            };
            let c = (c.0.clamp(0,255) as u8, c.1.clamp(0,255) as u8, c.2.clamp(0,255) as u8);
            let p = (y as usize * size as usize + x as usize) * 3;
            buf[p] = c.0; buf[p + 1] = c.1; buf[p + 2] = c.2;
        }
    }
}

/// Draw a large crisp player marker: dark outline ring + team-colored body +
/// white core, so it is unmistakable even on a big map.
fn player_marker(buf: &mut [u8], size: u32, cx: i32, cy: i32, r: i32, team: (u8, u8, u8)) {
    let r2 = r * r;
    let inner = (r / 2) * (r / 2);
    for dy in -r..=r {
        for dx in -r..=r {
            let x = cx + dx; let y = cy + dy;
            if x < 0 || y < 0 || x >= size as i32 || y >= size as i32 { continue; }
            let d2 = dx * dx + dy * dy;
            let c = if d2 <= inner {
                (255, 255, 255)                  // bright core
            } else if d2 <= r2 {
                if d2 >= (r - 2) * (r - 2) { (12, 12, 16) } // dark outline
                else { team }                     // team color
            } else { continue };
            let p = (y as usize * size as usize + x as usize) * 3;
            buf[p] = c.0; buf[p + 1] = c.1; buf[p + 2] = c.2;
        }
    }
    // Crosshair arms for extra visibility.
    let arm = r + r / 2;
    for k in -arm..=arm {
        for (px, py) in [(cx + k, cy), (cx, cy + k)] {
            if px >= 0 && py >= 0 && px < size as i32 && py < size as i32 {
                let p = (py as usize * size as usize + px as usize) * 3;
                buf[p] = 255; buf[p + 1] = 60; buf[p + 2] = 60;
            }
        }
    }
}

impl NativeExtension for MapRenderer {
    fn id(&self) -> &str { "map_renderer" }

    fn tools(&self) -> Vec<ToolDesc> {
        vec![
            ToolDesc::new("map_render_now", "Render a crisp HD map PNG (terrain, ores, buildings, players).", SCHEMA),
            ToolDesc::new("map_set_interval", "Change the auto-render interval in seconds (min 10).", SCHEMA_INT),
            ToolDesc::new("map_set_size", "Set explicit output side in pixels (256-8192); 0 = auto pixels-per-tile.", SCHEMA_SIZE),
            ToolDesc::new("map_set_ppt", "Set auto-mode pixels per tile (default 12; 500x500 map -> 6000x6000).", SCHEMA_SIZE),
        ]
    }

    fn call(&self, name: &str, args: &Json, client: &Arc<Client>) -> String {
        match name {
            "map_render_now" => {
                let w = client.world();
                match self.render(&w) {
                    Ok(s) => s,
                    Err(e) => format!(r#"{{"ok":false,"error":{}}}"#, crate::mcp::jstr(&e)),
                }
            }
            "map_set_interval" => {
                let sec = args.get("seconds").and_then(|v| v.as_f64()).unwrap_or(120.0) as u64;
                let sec = sec.max(10);
                self.interval.store(sec, Ordering::Relaxed);
                format!(r#"{{"ok":true,"interval_seconds":{}}}"#, sec)
            }
            "map_set_size" => {
                let sz = args.get("size").and_then(|v| v.as_f64()).unwrap_or(0.0) as u32;
                let sz = if sz == 0 { 0 } else { sz.clamp(256, 8192) };
                self.size.store(sz, Ordering::Relaxed);
                format!(r#"{{"ok":true,"size":{},"auto":{}}}"#, sz, sz == 0)
            }
            "map_set_ppt" => {
                let ppt = args.get("size").or_else(|| args.get("ppt"))
                    .and_then(|v| v.as_f64()).unwrap_or(12.0) as u32;
                let ppt = ppt.clamp(1, 32);
                self.ppt.store(ppt, Ordering::Relaxed);
                self.size.store(0, Ordering::Relaxed); // switch back to auto
                format!(r#"{{"ok":true,"pixels_per_tile":{}}}"#, ppt)
            }
            _ => r#"{"ok":false,"error":"unknown"}"#.into(),
        }
    }

    fn tick_secs(&self) -> Option<u64> { Some(self.interval.load(Ordering::Relaxed)) }

    fn on_tick(&self, client: &Arc<Client>) {
        let w = client.world();
        if !w.tiles.is_empty() {
            match self.render(&w) {
                Ok(_) => eprintln!("[ext:map_renderer] auto-rendered {} tiles", w.tiles.len()),
                Err(e) => eprintln!("[ext:map_renderer] render error: {}", e),
            }
        }
    }
}
