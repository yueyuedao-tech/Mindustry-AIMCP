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
use std::collections::HashMap;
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

        // Buildings: draw a distinct glyph per BLOCK TYPE after scaling.
        // Cores get a large gold-outlined diamond, turrets a circle, walls a
        // solid block, conveyors a small chevron, everything else a rounded
        // team-colored square with a bright core.
        let bsize = (scale * 0.92).round().max(4.0) as i32; // ~one tile
        // Cached shape lookups by block id avoid repeated name matching.
        for b in &w.buildings {
            let bx = crate::world::unpack_x(b.pos) as f32;
            let by = crate::world::unpack_y(b.pos) as f32;
            let sx = ox as f32 + (bx + 0.5) * scale;
            let sy = oy as f32 + (by + 0.5) * scale;
            let name = crate::world::block_name(b.block_id).to_ascii_lowercase();
            let kind = building_kind(&name);
            building_glyph(&mut out, size, sx as i32, sy as i32, bsize, MapRenderer::team_color(b.team), kind);
        }

        // Players: map each player to the UNIT they are piloting (unit_id),
        // then draw a distinct icon per unit TYPE (ground/air/naval/core),
        // colored by that unit type. Falls back to the player's own type.
        let mut unit_by_id: HashMap<i32, &crate::world::WorldUnit> = HashMap::new();
        for u in &w.units { unit_by_id.insert(u.id, u); }
        let marker_r = ((size / 110).max(6)).min(30) as i32;
        for p in w.players.iter() {
            let tx = p.x / 8.0;
            let ty = p.y / 8.0;
            let sx = ox as f32 + tx * scale;
            let sy = oy as f32 + ty * scale;
            // Resolve the piloted unit's type_id.
            let type_id = if p.unit_id >= 0 {
                unit_by_id.get(&p.unit_id).map(|u| u.type_id).unwrap_or(p.type_id)
            } else { p.type_id };
            let uname = if type_id > 0 { crate::world::unit_type_name(type_id) } else { "unknown-unit" };
            let shape = unit_shape(uname);
            let ucolor = unit_type_color(uname);
            player_unit_icon(&mut out, size, sx as i32, sy as i32, marker_r, ucolor, shape);
        }

        // Crop away the letterbox margins so a wide map (e.g. 400x100) does
        // not waste most of the image on black bars. The map content occupies
        // [ox, ox+dw) x [oy, oy+dh) in the square canvas.
        let mut cropped = vec![0u8; (dw * dh * 3) as usize];
        for y in 0..dh as usize {
            let src = ((oy as usize + y) * size as usize + ox as usize) * 3;
            let dst = y * dw as usize * 3;
            cropped[dst..dst + dw as usize * 3].copy_from_slice(&out[src..src + dw as usize * 3]);
        }
        let png = encode_png(dw, dh, &cropped);
        std::fs::create_dir_all(&self.out_dir)
            .map_err(|e| format!("mkdir {}: {}", self.out_dir, e))?;
        let latest = format!("{}/map_latest.png", self.out_dir);
        let tmp = format!("{}.tmp", latest);
        std::fs::write(&tmp, &png).map_err(|e| e.to_string())?;
        std::fs::rename(&tmp, &latest).map_err(|e| e.to_string())?;
        let n = self.renders.fetch_add(1, Ordering::Relaxed) + 1;
        let players: Vec<String> = w.players.iter().map(|p| {
            let tid = if p.unit_id >= 0 {
                w.units.iter().find(|u| u.id == p.unit_id).map(|u| u.type_id).unwrap_or(p.type_id)
            } else { p.type_id };
            let uname = if tid > 0 { crate::world::unit_type_name(tid) } else { "" };
            format!(r#"{{"name":{},"team":{},"x":{},"y":{},"unit_id":{},"unit_type":{}}}"#,
                crate::mcp::jstr(&p.name), p.team,
                (p.x / 8.0) as i32, (p.y / 8.0) as i32, p.unit_id,
                crate::mcp::jstr(uname))
        }).collect();
        Ok(format!(
            r#"{{"ok":true,"path":{},"map":"{}x{}","output":"{}x{}","bytes":{},"renders":{},"ore_tiles":{},"buildings":{},"players":{},"player_list":[{}]}}"#,
            crate::mcp::jstr(&latest), w.width, w.height, dw, dh,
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

#[derive(Clone, Copy, PartialEq, Debug)]
enum BKind { Core, Turret, Wall, Conveyor, Storage, Production, Power, Other }

/// Classify a building by its block name so different structures get
/// different glyph shapes/colors on the map.
fn building_kind(name: &str) -> BKind {
    if name.contains("core") { BKind::Core }
    else if name.contains("turret") || name.contains("gun") || name.contains("laser") || name.contains("artillery") { BKind::Turret }
    else if name.contains("wall") { BKind::Wall }
    else if name.contains("conveyor") || name.contains("duct") || name.contains("belt") || name.contains("router") || name.contains("distributor") { BKind::Conveyor }
    else if name.contains("vault") || name.contains("container") || name.contains("storage") { BKind::Storage }
    else if name.contains("drill") || name.contains("pump") || name.contains("factory") || name.contains("smelter") || name.contains("separator") || name.contains("refinery") { BKind::Production }
    else if name.contains("generator") || name.contains("reactor") || name.contains("battery") || name.contains("solar") || name.contains("power") { BKind::Power }
    else { BKind::Other }
}

/// Draw a building glyph: shape varies by kind so structures are visually
/// distinguishable (core = big gold diamond, turret = ring, etc.).
fn building_glyph(buf: &mut [u8], size: u32, cx: i32, cy: i32, half: i32, team: (u8, u8, u8), kind: BKind) {
    let h = (half / 2).max(2);
    let bright = ((team.0 as i32 * 130 / 100).clamp(0,255) as u8,
                  (team.1 as i32 * 130 / 100).clamp(0,255) as u8,
                  (team.2 as i32 * 130 / 100).clamp(0,255) as u8);
    let put = |buf: &mut [u8], x: i32, y: i32, c: (u8,u8,u8)| {
        if x >= 0 && y >= 0 && x < size as i32 && y < size as i32 {
            let p = (y as usize * size as usize + x as usize) * 3;
            buf[p] = c.0; buf[p+1] = c.1; buf[p+2] = c.2;
        }
    };
    let dark = (14, 16, 22);
    match kind {
        BKind::Core => {
            // Larger gold-outlined diamond with team core — the base.
            let r = (h * 2).max(5);
            for dy in -r..=r {
                for dx in -r..=r {
                    let d = dx.abs() + dy.abs();
                    if d > r { continue; }
                    let c = if d >= r - 1 { (255, 200, 60) }
                            else if d <= 2 { (255, 255, 255) }
                            else { bright };
                    put(buf, cx+dx, cy+dy, c);
                }
            }
        }
        BKind::Turret => {
            // Circle/ring with dark outline.
            let r2 = h * h;
            for dy in -h..=h { for dx in -h..=h {
                let d2 = dx*dx + dy*dy;
                if d2 > r2 { continue; }
                let c = if d2 >= (h-1)*(h-1) { dark }
                        else if d2 <= 1 { (255, 220, 90) }
                        else { bright };
                put(buf, cx+dx, cy+dy, c);
            }}
        }
        BKind::Wall => {
            // Solid dark-grey block with team tint — defensive wall.
            for dy in -h..=h { for dx in -h..=h {
                let c = if dx.abs()==h || dy.abs()==h { (40,44,52) }
                        else { blend(bright, (90,95,105), 55) };
                put(buf, cx+dx, cy+dy, c);
            }}
        }
        BKind::Conveyor => {
            // Small bright chevron pointing right.
            for k in -h..=h {
                put(buf, cx+k, cy-k/2, (120, 200, 255));
                put(buf, cx+k, cy+k/2, (120, 200, 255));
            }
        }
        BKind::Storage => {
            // Square with white inner cross.
            for dy in -h..=h { for dx in -h..=h {
                let c = if dx.abs()==h || dy.abs()==h { dark }
                        else if dx==0 || dy==0 { (235,235,235) }
                        else { blend(bright,(60,70,80),30) };
                put(buf, cx+dx, cy+dy, c);
            }}
        }
        BKind::Production => {
            // Square with amber core.
            for dy in -h..=h { for dx in -h..=h {
                let c = if dx.abs()==h || dy.abs()==h { dark }
                        else if dx.abs()<=1 && dy.abs()<=1 { (255,170,50) }
                        else { bright };
                put(buf, cx+dx, cy+dy, c);
            }}
        }
        BKind::Power => {
            // Square with cyan core.
            for dy in -h..=h { for dx in -h..=h {
                let c = if dx.abs()==h || dy.abs()==h { dark }
                        else if dx.abs()<=1 && dy.abs()<=1 { (90, 230, 255) }
                        else { bright };
                put(buf, cx+dx, cy+dy, c);
            }}
        }
        BKind::Other => {
            for dy in -h..=h { for dx in -h..=h {
                let c = if dx.abs()==h || dy.abs()==h { dark }
                        else if dx.abs()<=1 && dy.abs()<=1 { (255,255,255) }
                        else { bright };
                put(buf, cx+dx, cy+dy, c);
            }}
        }
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum UShape { Ground, Air, Naval, Core }

/// Classify a unit by its type name into a broad shape family.
fn unit_shape(name: &str) -> UShape {
    let n = name.to_ascii_lowercase();
    if n.contains("nucleus") || n.contains("core") { UShape::Core }
    else if n.contains("mono") || n.contains("poly") || n.contains("mega") || n.contains("flare")
        || n.contains("horizon") || n.contains("zenith") || n.contains("eclipse") || n.contains("nova")
        || n.contains("pulsar") || n.contains("quasar") || n.contains("antumbra") || n.contains("vereli")
        || n.contains("eclipse") || n.contains("skimmer") || n.contains("wisp") { UShape::Air }
    else if n.contains("risso") || n.contains("minke") || n.contains("bryde") || n.contains("sei")
        || n.contains("omura") || n.contains("retusa") || n.contains("oxynoe") || n.contains("cyerce")
        || n.contains("aegires") || n.contains("navanax") { UShape::Naval }
    else { UShape::Ground }
}

/// Distinct color per unit type family/name so different units are told apart.
fn unit_type_color(name: &str) -> (u8, u8, u8) {
    let n = name.to_ascii_lowercase();
    match unit_shape(&n) {
        UShape::Core => (255, 210, 60),
        UShape::Air => (120, 200, 255),
        UShape::Naval => (80, 220, 200),
        UShape::Ground => {
            // Stable per-type color from name hash.
            let mut h: u32 = 2166136261;
            for b in n.bytes() { h = h.wrapping_mul(16777619) ^ b as u32; }
            hsv(((h % 360) as f64) / 360.0, 0.7, 0.9)
        }
    }
}

/// Draw a player's piloted-unit icon: distinct shape per unit family, bright
/// type color, dark outline, and a small white "player" pip on top.
fn player_unit_icon(buf: &mut [u8], size: u32, cx: i32, cy: i32, r: i32, color: (u8,u8,u8), shape: UShape) {
    let put = |buf: &mut [u8], x: i32, y: i32, c: (u8,u8,u8)| {
        if x >= 0 && y >= 0 && x < size as i32 && y < size as i32 {
            let p = (y as usize * size as usize + x as usize) * 3;
            buf[p]=c.0; buf[p+1]=c.1; buf[p+2]=c.2;
        }
    };
    let dark=(10,10,14);
    match shape {
        UShape::Ground => {
            // Diamond body.
            for dy in -r..=r { for dx in -r..=r {
                let d = dx.abs()+dy.abs();
                if d>r { continue; }
                let c = if d>=r-1 {dark} else if d<=2 {(255,255,255)} else {color};
                put(buf,cx+dx,cy+dy,c);
            }}
        }
        UShape::Air => {
            // Circle with wings.
            for dy in -r..=r { for dx in -r..=r {
                let d2=dx*dx+dy*dy;
                if d2>r*r {continue;}
                let c=if d2>=(r-2)*(r-2){dark}else if d2<=2{(255,255,255)}else{color};
                put(buf,cx+dx,cy+dy,c);
            }}
            for k in -r-2..=r+2 { put(buf,cx+k,cy,(150,220,255)); }
        }
        UShape::Naval => {
            // Horizontal oval (boat).
            for dy in -r/2..=r/2 { for dx in -r..=r {
                if (dx*dx)/(r*r)+(dy*dy)/((r/2).max(1)*(r/2).max(1))>1 {continue;}
                put(buf,cx+dx,cy+dy,color);
            }}
        }
        UShape::Core => {
            // Big square with gold border.
            for dy in -r..=r { for dx in -r..=r {
                let c=if dx.abs()==r||dy.abs()==r{(255,210,60)}else{color};
                put(buf,cx+dx,cy+dy,c);
            }}
        }
    }
    // Player pip: small red dot above the icon to mark it as a player.
    for dy in -2..=2 { for dx in -2..=2 {
        if dx*dx+dy*dy<=4 { put(buf,cx+dx,cy-r-4+dy,(255,60,60)); }
    }}
}

/// Legacy building marker kept for reference.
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
            ToolDesc::new("map_preview_synthetic", "Render a synthetic demo map showing all building/unit glyphs (offline preview).", SCHEMA),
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
            "map_preview_synthetic" => {
                // Build a fake 60x40 world with every building kind and unit
                // shape so the glyphs can be verified offline.
                let mut w = crate::world::WorldState::default();
                w.width = 60; w.height = 40;
                for y in 0..40u16 { for x in 0..60u16 {
                    w.tiles.push(crate::world::WorldTile {
                        x, y, floor_id: if (x+y)%5==0 {71} else {39},
                        block_id: 0, overlay_id: if (x*7+y*3)%29==0 {167} else {0},
                        team: 0, rotation: 0, has_building: false,
                    });
                }}
                let kinds = ["coreNucleus","conveyor","vault","coreShard","conveyor","vault","coreFoundation"];
                for (i, k) in kinds.iter().enumerate() {
                    if let Some(id) = crate::world::block_id(k) {
                        w.buildings.push(crate::world::WorldBuilding {
                            pos: crate::world::pack_xy((5 + (i%4)*4) as i32, (5 + (i/4)*5) as i32),
                            block_id: id, team: 1, ..Default::default()
                        });
                    }
                }
                let utypes = ["dagger","mono","risso","nucleus"];
                for (i, un) in utypes.iter().enumerate() {
                    let tid = crate::world::UNIT_TYPES.iter().position(|&u| u==*un).unwrap_or(0) as u16;
                    let u = crate::world::WorldUnit {
                        id: i as i32 + 1, type_id: tid, team: 1,
                        x: ((30 + i*6) * 8) as f32, y: ((20 + i*4) * 8) as f32,
                        ..Default::default()
                    };
                    w.players.push(u);
                }
                match self.render(&w) {
                    Ok(s) => s,
                    Err(e) => format!(r#"{{"ok":false,"error":{}}}"#, crate::mcp::jstr(&e)),
                }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn building_kinds() {
        assert_eq!(building_kind("core-nucleus"), BKind::Core);
        assert_eq!(building_kind("core-shard"), BKind::Core);
        assert_eq!(building_kind("duo-turret"), BKind::Turret);
        assert_eq!(building_kind("copper-wall"), BKind::Wall);
        assert_eq!(building_kind("conveyor"), BKind::Conveyor);
        assert_eq!(building_kind("vault"), BKind::Storage);
        assert_eq!(building_kind("drill"), BKind::Production);
        assert_eq!(building_kind("power-node"), BKind::Power);
        assert_eq!(building_kind("random-block"), BKind::Other);
    }

    #[test]
    fn unit_shapes() {
        assert_eq!(unit_shape("dagger"), UShape::Ground);
        assert_eq!(unit_shape("mono"), UShape::Air);
        assert_eq!(unit_shape("horizon"), UShape::Air);
        assert_eq!(unit_shape("risso"), UShape::Naval);
        assert_eq!(unit_shape("nucleus"), UShape::Core);
        assert_ne!(unit_type_color("dagger"), unit_type_color("mace"));
    }

    #[test]
    fn glyphs_and_icons_draw() {
        let size = 64u32;
        let mut buf = vec![0u8; (size*size*3) as usize];
        for kind in [BKind::Core, BKind::Turret, BKind::Wall, BKind::Conveyor,
                     BKind::Storage, BKind::Production, BKind::Power, BKind::Other] {
            building_glyph(&mut buf, size, 20, 20, 10, (72,168,232), kind);
        }
        for shape in [UShape::Ground, UShape::Air, UShape::Naval, UShape::Core] {
            player_unit_icon(&mut buf, size, 40, 40, 8, (200,120,90), shape);
        }
        let non_zero = buf.iter().filter(|&&b| b != 0).count();
        assert!(non_zero > 100, "glyphs/icons should draw pixels, got {}", non_zero);
    }
}
