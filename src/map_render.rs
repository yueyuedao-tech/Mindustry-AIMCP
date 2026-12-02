//! Native map-renderer extension (pure Rust, in-process).
//!
//! Reads `WorldState` directly through the shared `Client` and renders a
//! 400x400 PNG that shows:
//!   - terrain floors, each floor id in a distinct color (with subtle shade
//!     variation so nearby-but-different floors remain distinguishable),
//!   - ore deposits (tile overlay_id) as bright mineral markers,
//!   - buildings in a team-tinted color,
//!   - players as high-contrast markers.
//!
//! Rendering runs periodically (default 120s) and on demand via MCP tool.

use crate::client::Client;
use crate::ext::{NativeExtension, ToolDesc};
use crate::mcp::Json;
use crate::png::encode_png;
use crate::world::WorldState;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

const SCHEMA: &str = r#"{"type":"object","properties":{}}"#;
const SCHEMA_INT: &str = r#"{"type":"object","properties":{"seconds":{"type":"integer"}},"required":["seconds"]}"#;

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs()
}

pub struct MapRenderer {
    interval: AtomicU64,
    size: u32,
    out_dir: String,
    renders: AtomicU64,
}

impl MapRenderer {
    pub fn new() -> Self {
        Self {
            interval: AtomicU64::new(120),
            size: 400,
            out_dir: "map_out".into(),
            renders: AtomicU64::new(0),
        }
    }

    /// Distinct, stable color for a floor id. Uses a golden-ratio hash over
    /// hue plus id-derived shade so adjacent floor ids look related but
    /// distinguishable.
    fn floor_color(fid: u16) -> (u8, u8, u8) {
        if fid == 0 {
            return (14, 16, 22); // air / void
        }
        // Known Mindustry build-160 floors (name -> approximate game color).
        let (r, g, b) = match fid {
            0 => (14, 16, 22),
            1 => (58, 92, 54),    // grass
            2 => (72, 108, 62),   // tall-grass
            3 => (96, 84, 58),    // dirt
            4 => (120, 104, 72),  // dirt-wall-ish
            5 => (92, 96, 100),   // stone
            6 => (112, 116, 122), // stone-wall
            7 => (74, 74, 82),    // basalt
            8 => (58, 58, 66),    // basalt-wall
            9 => (150, 142, 108), // sand
            10 => (168, 158, 120),// sand-wall
            11 => (176, 184, 196),// ice
            12 => (198, 210, 222),// ice-wall
            13 => (40, 78, 96),   // deep-water
            14 => (52, 110, 140), // water
            15 => (62, 44, 40),   // magma
            16 => (92, 48, 30),   // hot-rock
            17 => (128, 60, 36),  // magmarock
            18 => (44, 92, 58),   // moss
            19 => (60, 110, 70),  // spore-moss
            20 => (108, 92, 120), // crystal-floor
            21 => (140, 120, 170),// crystal-stone
            _ => {
                // Deterministic pseudo-color for unknown / modded floors.
                let h = (fid as f64 * 0.6180339887).fract();
                let s = 0.28 + ((fid % 7) as f64) * 0.06;
                let v = 0.34 + ((fid % 11) as f64) * 0.035;
                hsv(h, s, v)
            }
        };
        (r, g, b)
    }

    /// Ore/overlay mineral colors. Overlay ids in build 160 are typically
    /// 1..=~12 (copper, lead, coal, titanium, thorium, etc.).
    fn ore_color(oid: u16) -> Option<(u8, u8, u8)> {
        if oid == 0 { return None; }
        let c = match oid {
            1 => (198, 120, 72),  // copper
            2 => (150, 158, 168), // lead
            3 => (96, 104, 112),  // coal / graphite
            4 => (120, 196, 214), // metaglass / quartz
            5 => (170, 182, 196), // titanium
            6 => (214, 108, 152), // thorium
            7 => (110, 118, 128), // scrap
            8 => (200, 210, 224), // silicon
            9 => (176, 148, 210), // phase
            10 => (128, 214, 176),// surge
            _ => {
                let h = (oid as f64 * 0.37).fract();
                hsv(h, 0.8, 0.92)
            }
        };
        Some(c)
    }

    fn team_color(team: u8) -> (u8, u8, u8) {
        match team {
            0 => (150, 150, 150), // neutral
            1 => (72, 168, 232),  // sharded (blue)
            2 => (222, 84, 84),   // crimson
            3 => (232, 190, 70),  // yellow
            4 => (140, 96, 210),  // purple
            5 => (96, 200, 120),  // green
            6 => (230, 130, 60),  // orange
            _ => (180, 180, 180),
        }
    }

    fn render(&self, w: &WorldState) -> Result<String, String> {
        if w.tiles.is_empty() || w.width == 0 || w.height == 0 {
            return Err("world not loaded".into());
        }
        let size = self.size;
        let ss = 2u32; // supersample for anti-aliasing / clarity
        let big = size * ss;
        let mw = w.width as usize;
        let mh = w.height as usize;
        let mut buf = vec![0u8; (big * big * 3) as usize];

        // Pre-compute per-tile base color (floor + ore + building).
        let mut tile_rgb = vec![(0u8, 0u8, 0u8); w.tiles.len()];
        // Building positions -> team color.
        use std::collections::HashMap;
        let mut bmap: HashMap<usize, (u8, u8, u8)> = HashMap::new();
        for b in &w.buildings {
            let x = crate::world::unpack_x(b.pos) as usize;
            let y = crate::world::unpack_y(b.pos) as usize;
            if x < mw && y < mh {
                bmap.insert(y * mw + x, MapRenderer::team_color(b.team));
            }
        }
        for (i, t) in w.tiles.iter().enumerate() {
            let mut c = MapRenderer::floor_color(t.floor_id);
            if let Some(ore) = MapRenderer::ore_color(t.overlay_id) {
                // Blend ore into floor so the deposit is visible but the
                // terrain hue is still recognizable.
                c = blend(c, ore, 55);
            }
            if let Some(tc) = bmap.get(&i) {
                c = blend(c, *tc, 70);
            }
            tile_rgb[i] = c;
        }

        // Scale map -> big canvas preserving aspect ratio (letterbox).
        let scale = (big as f32 / mw as f32).min(big as f32 / mh as f32);
        let dw = ((mw as f32 * scale) as u32).max(1);
        let dh = ((mh as f32 * scale) as u32).max(1);
        let ox = (big - dw) / 2;
        let oy = (big - dh) / 2;
        for dy in 0..dh {
            let sy = ((dy as usize * mh) / dh as usize).min(mh - 1);
            for dx in 0..dw {
                let sx = ((dx as usize * mw) / dw as usize).min(mw - 1);
                let (r, g, b) = tile_rgb[sy * mw + sx];
                let px = ((oy + dy) * big + ox + dx) as usize * 3;
                buf[px] = r; buf[px + 1] = g; buf[px + 2] = b;
            }
        }

        // Players: bright markers with a dark outline. World coords are in
        // pixels; divide by 8 (tilesize) to get tile coordinates.
        for p in w.players.iter().chain(w.units.iter().filter(|_| false)) {
            let tx = (p.x / 8.0) as f32;
            let ty = (p.y / 8.0) as f32;
            let sx = ox as f32 + tx * scale;
            let sy = oy as f32 + ty * scale;
            mark(&mut buf, big, sx as i32, sy as i32, (255, 80, 80), (255, 255, 255));
        }

        // Box-downscale big -> size with averaging.
        let mut out = vec![0u8; (size * size * 3) as usize];
        for y in 0..size as usize {
            for x in 0..size as usize {
                let mut r = 0u32; let mut g = 0u32; let mut b = 0u32;
                for yy in 0..ss as usize {
                    let row = ((y * ss as usize + yy) * big as usize) * 3;
                    for xx in 0..ss as usize {
                        let p = row + (x * ss as usize + xx) * 3;
                        r += buf[p] as u32; g += buf[p + 1] as u32; b += buf[p + 2] as u32;
                    }
                }
                let n = (ss * ss) as u32;
                let q = (y * size as usize + x) * 3;
                out[q] = (r / n) as u8; out[q + 1] = (g / n) as u8; out[q + 2] = (b / n) as u8;
            }
        }

        let png = encode_png(size, size, &out);
        std::fs::create_dir_all(&self.out_dir)
            .map_err(|e| format!("mkdir {}: {}", self.out_dir, e))?;
        let latest = format!("{}/map_latest.png", self.out_dir);
        let tmp = format!("{}.tmp", latest);
        std::fs::write(&tmp, &png).map_err(|e| e.to_string())?;
        std::fs::rename(&tmp, &latest).map_err(|e| e.to_string())?;
        let n = self.renders.fetch_add(1, Ordering::Relaxed) + 1;
        let bytes = png.len();
        Ok(format!(
            r#"{{"ok":true,"path":{},"map":"{}x{}","output":"{}x{}","bytes":{},"renders":{},"ore_tiles":{},"buildings":{},"players":{}}}"#,
            crate::mcp::jstr(&latest), w.width, w.height, size, size,
            bytes, n,
            w.tiles.iter().filter(|t| t.overlay_id > 0).count(),
            w.buildings.len(), w.players.len()
        ))
    }
}

fn blend(a: (u8, u8, u8), b: (u8, u8, u8), pct: u32) -> (u8, u8, u8) {
    (
        ((a.0 as u32 * (100 - pct) + b.0 as u32 * pct) / 100) as u8,
        ((a.1 as u32 * (100 - pct) + b.1 as u32 * pct) / 100) as u8,
        ((a.2 as u32 * (100 - pct) + b.2 as u32 * pct) / 100) as u8,
    )
}

fn hsv(h: f64, s: f64, v: f64) -> (u8, u8, u8) {
    let i = (h * 6.0).floor() as i32;
    let f = h * 6.0 - i as f64;
    let p = v * (1.0 - s);
    let q = v * (1.0 - f * s);
    let t = v * (1.0 - (1.0 - f) * s);
    let (r, g, b) = match i % 6 {
        0 => (v, t, p), 1 => (q, v, p), 2 => (p, v, t),
        3 => (p, q, v), 4 => (t, p, v), _ => (v, p, q),
    };
    ((r * 255.0) as u8, (g * 255.0) as u8, (b * 255.0) as u8)
}

/// Draw a small 3x3-ish marker with a dark outline and bright core.
fn mark(buf: &mut [u8], big: u32, cx: i32, cy: i32, core: (u8, u8, u8), outline: (u8, u8, u8)) {
    for dy in -2..=2 {
        for dx in -2..=2 {
            let x = cx + dx; let y = cy + dy;
            if x < 0 || y < 0 || x >= big as i32 || y >= big as i32 { continue; }
            let p = (y as usize * big as usize + x as usize) * 3;
            let dist = dx * dx + dy * dy;
            let c = if dist <= 1 { core } else if dist <= 4 { outline } else { continue };
            buf[p] = c.0; buf[p + 1] = c.1; buf[p + 2] = c.2;
        }
    }
}

impl NativeExtension for MapRenderer {
    fn id(&self) -> &str { "map_renderer" }

    fn tools(&self) -> Vec<ToolDesc> {
        vec![
            ToolDesc::new("map_render_now", "Render the map now to a 400x400 PNG (floors, ores, buildings, players).", SCHEMA),
            ToolDesc::new("map_set_interval", "Change the auto-render interval in seconds (min 10).", SCHEMA_INT),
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
