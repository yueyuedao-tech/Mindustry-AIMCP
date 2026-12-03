//! World state model + decoders for the Mindustry network world stream,
//! entity snapshots and block snapshots.
//!
//! Formats reverse-engineered from the official server jar (build 160):
//! - World stream  : zlib (raw DEFLATE) -> NetworkIO.writeWorld layout
//! - EntitySnapshot: [u16 amount][repeat: i32 id][u8 classId][unit writeSync]
//! - BlockSnapshot : [i32 pos][i16 blockId][Building.writeSync]

use crate::protocol::{CodecError, Reads};

// ---------------------------------------------------------------------------
// Content tables (registration order == network id)
// ---------------------------------------------------------------------------

pub const ITEMS: [&str; 22] = [
    "copper", "lead", "metaglass", "graphite", "sand", "coal", "titanium",
    "thorium", "scrap", "silicon", "plastanium", "phase-fabric", "surge-alloy",
    "spore-pod", "blast-compound", "pyratite", "beryllium", "tungsten", "oxide",
    "carbide", "fissile-matter", "dormant-cyst",
];

pub const LIQUIDS: [&str; 11] = [
    "water", "slag", "oil", "cryofluid", "neoplasm", "arkycite", "gallium",
    "ozone", "hydrogen", "nitrogen", "cyanogen",
];

pub const UNIT_TYPES: [&str; 62] = [
    "dagger", "mace", "fortress", "nucleus", "atrax", "spiroct", "arkyid",
    "toxopid", "crawling-remains", "corvus", "tecta", "collaris", "cleroi",
    "anthicus", "vanquish", "conquer", "elude", "aegyra", "obvius", "praery",
    "dagger-legacy", "dagger-legacy-2", "dagger-legacy-3", "flare", "horizon",
    "zenith", "antumbra", "eclipse", "nova", "pulsar", "quasar", "vereli",
    "crawling-remains-2", "mono", "poly", "mega", "quad", "oct", "alpha",
    "beta", "gamma", "risso", "minke", "bryde", "sei", "omura", "retusa",
    "oxynoe", "cyerce", "aegires", "navanax", "scepter", "reign", "stell",
    "locus", "precept", "vanquish-2", "conquer-2", "merui", "anthicus-2",
    "elude-2", "tecta-2",
];


use std::sync::OnceLock;
static DYNAMIC_BLOCK_NAMES: OnceLock<Vec<String>> = OnceLock::new();

/// Install the authoritative block-name list from the server content header.
pub fn install_block_names(names: Vec<String>) {
    let _ = DYNAMIC_BLOCK_NAMES.set(names);
}

pub fn block_name(id: u16) -> &'static str {
    if let Some(names) = DYNAMIC_BLOCK_NAMES.get() {
        if let Some(n) = names.get(id as usize) { return n.as_str(); }
    }
    BLOCK_TABLE.get(id as usize).copied().unwrap_or("unknown")
}

pub fn block_id(name: &str) -> Option<u16> {
    BLOCK_TABLE
        .iter()
        .position(|b| b.eq_ignore_ascii_case(name))
        .map(|i| i as u16)
}

pub fn item_name(id: u16) -> &'static str {
    ITEMS.get(id as usize).copied().unwrap_or("unknown-item")
}

pub fn item_id(name: &str) -> Option<u16> {
    ITEMS.iter().position(|i| *i == name).map(|i| i as u16)
}

pub fn unit_type_name(id: u16) -> &'static str {
    UNIT_TYPES.get(id as usize).copied().unwrap_or("unknown-unit")
}

pub fn liquid_name(id: u16) -> &'static str {
    LIQUIDS.get(id as usize).copied().unwrap_or("unknown-liquid")
}

// ---------------------------------------------------------------------------
// Team ids (hardcoded in mindustry.game.Team.<clinit>)
// ---------------------------------------------------------------------------

include!("blocks_table.rs");

pub fn team_name(id: u8) -> &'static str {
    match id {
        0 => "derelict",
        1 => "sharded",
        2 => "crux",
        3 => "malis",
        4 => "green",
        5 => "blue",
        6 => "neoplastic",
        _ => "custom",
    }
}

// ---------------------------------------------------------------------------
// Entity class id -> unit kind mapping (EntityMapping.<clinit>, build 160)
// ---------------------------------------------------------------------------

/// (classId, class name) for unit-ish entity classes; others are ignored.
pub const ENTITY_CLASSES: [(u8, &str); 37] = [
    (2, "UnitEntityLegacyBeta"),
    (3, "ElevationMoveUnit"),
    (4, "CrawlUnit"),
    (5, "BuildingTetherPayloadUnit"),
    (6, "PayloadUnit"),
    (7, "Building"),
    (8, "Bullet"),
    (9, "Decal"),
    (10, "EffectState"),
    (11, "Fire"),
    (12, "LaunchCore"),
    (13, "PowerGraphUpdater"),
    (14, "WorldLabel"),
    (15, "WeatherState"),
    (16, "TimedKillUnit"),
    (17, "UnitEntityLegacyMono"),
    (18, "PayloadUnitLegacyOct"),
    (19, "UnitEntityLegacyPoly"),
    (20, "MechUnitLegacyQuasar"),
    (21, "UnitWaterMove"),
    (23, "MechUnitLegacyPulsar"),
    (24, "BlockUnitUnit"),
    (26, "MechUnitLegacyNova"),
    (28, "Player"),
    (29, "UnitEntityLegacyAlpha"),
    (30, "LegsUnitLegacyArkyid"),
    (31, "UnitEntity"),
    (32, "PayloadUnitLegacyQuad"),
    (33, "TankUnit"),
    (35, "Puddle"),
    (36, "MechUnit"),
    (39, "LaunchPayload"),
    (42, "PosTeam"),
    (43, "LegsUnitLegacySpiroct"),
    (45, "TargetDummyUnit"),
    (46, "UnitEntityLegacyGamma"),
    (49, "LegsUnit")
];

/// Entity class ids, extracted from `classId()` constants of every
/// `mindustry.gen.*` class in build-160 server-release.jar.
pub const ENTITY_CLASS_PLAYER: u8 = 12;

/// Names for the entity classes that can appear in an EntitySnapshot.
pub fn entity_class_name(id: u8) -> &'static str {
    match id {
        0 => "unit-entity-legacy-alpha",
        2 => "block-unit-unit",
        3 => "unit-entity",
        4 => "mech-unit",
        5 => "payload-unit",
        6 => "building",
        7 => "bullet",
        8 => "decal",
        9 => "effect-state",
        10 => "fire",
        11 => "launch-core",
        12 => "player",
        13 => "puddle",
        14 => "weather-state",
        15 => "launch-payload",
        16 => "unit-entity-legacy-mono",
        17 => "mech-unit-legacy-nova",
        18 => "unit-entity-legacy-poly",
        19 => "mech-unit-legacy-pulsar",
        20 => "unit-water-move",
        21 => "legs-unit-legacy-spiroct",
        23 => "payload-unit-legacy-quad",
        24 => "legs-unit",
        26 => "payload-unit-legacy-oct",
        28 => "pos-team",
        29 => "legs-unit-legacy-arkyid",
        30 => "unit-entity-legacy-beta",
        31 => "unit-entity-legacy-gamma",
        32 => "mech-unit-legacy-quasar",
        33 => "legs-unit-legacy-toxopid",
        35 => "world-label",
        36 => "building-tether-payload-unit",
        39 => "timed-kill-unit",
        42 => "power-graph-updater",
        43 => "tank-unit",
        45 => "elevation-move-unit",
        46 => "crawl-unit",
        49 => "target-dummy-unit",
        _ => "unknown",
    }
}

/// Entity classes that serialise with the `UnitEntity.writeSync` layout.
pub fn is_unit_class(class_id: u8) -> bool {
    matches!(class_id,
        0 | 2..=5 | 15 | 16..=21 | 23..=24 | 26 | 29..=33 | 36 | 39 | 43 | 45..=46 | 49)
}

// ---------------------------------------------------------------------------
// World data types
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default)]
pub struct WorldTile {
    pub x: u16,
    pub y: u16,
    pub floor_id: u16,
    pub block_id: u16,
    pub overlay_id: u16,
    pub team: u8,
    pub rotation: u8,
    pub has_building: bool,
}

#[derive(Debug, Clone, Default)]
pub struct WorldBuilding {
    pub pos: i32,
    pub block_id: u16,
    pub health: f32,
    pub rotation: u8,
    pub team: u8,
    pub enabled: bool,
    pub items: Vec<(u16, i32)>, // (item id, amount)
    pub items_total: i32,
    pub power_status: f32,
    pub liquid_amount: f32,
    pub liquid_id: u16,
    pub efficiency: f32,
}

impl WorldBuilding {
    pub fn x(&self) -> i32 { unpack_x(self.pos) }
    pub fn y(&self) -> i32 { unpack_y(self.pos) }
}

#[derive(Debug, Clone, Default)]
pub struct WorldUnit {
    pub id: i32,
    pub class_id: u8,
    pub type_id: u16,
    pub team: u8,
    pub x: f32,
    pub y: f32,
    pub rotation: f32,
    pub health: f32,
    pub shield: f32,
    pub item: Option<(u16, i32)>,
    /// Player name (only set for class_id == Player / 12).
    pub name: String,
    /// Id of the unit this player is currently possessing (-1 when none).
    pub unit_id: i32,
}

#[derive(Debug, Clone, Default)]
pub struct WorldState {
    pub width: u16,
    pub height: u16,
    pub wave: i32,
    pub player_id: i32,
    pub tiles: Vec<WorldTile>,
    pub buildings: Vec<WorldBuilding>,
    pub units: Vec<WorldUnit>,
    pub players: Vec<WorldUnit>, // players as units (type_id = Player-ish)
}

impl WorldState {
    pub fn building_at(&self, x: i32, y: i32) -> Option<&WorldBuilding> {
        let pos = pack_xy(x, y);
        self.buildings.iter().find(|b| b.pos == pos)
    }

    pub fn unit(&self, id: i32) -> Option<&WorldUnit> {
        self.units.iter().find(|u| u.id == id)
    }

    pub fn units_in_radius(&self, x: f32, y: f32, r: f32) -> Vec<&WorldUnit> {
        self.units
            .iter()
            .filter(|u| (u.x - x).hypot(u.y - y) <= r)
            .collect()
    }
}

pub fn pack_xy(x: i32, y: i32) -> i32 { (y << 16) | (x & 0xFFFF) }
pub fn unpack_x(pos: i32) -> i32 { pos << 16 >> 16 }
pub fn unpack_y(pos: i32) -> i32 { (pos >> 16) & 0xFFFF }

// ---------------------------------------------------------------------------
// zlib/DEFLATE decompressor (raw inflate, zero dependencies)
// ---------------------------------------------------------------------------

/// Minimal RFC-1951 inflate + zlib wrapper detection.
pub fn zlib_decompress(data: &[u8]) -> Result<Vec<u8>, CodecError> {
    // Detect zlib header (0x78 0x01/0x5E/0x9C/0xDA/0x20/0x5D/0xBB/0xF9)
    if data.len() >= 2 && data[0] == 0x78 {
        inflate(&data[2..])
    } else {
        inflate(data)
    }
}

struct BitReader<'a> {
    data: &'a [u8],
    pos: usize,   // byte position
    bit: u32,     // bit position within current byte
}

impl<'a> BitReader<'a> {
    fn read_bit(&mut self) -> Result<u32, CodecError> {
        if self.pos >= self.data.len() {
            return Err(CodecError("inflate: out of data".into()));
        }
        let b = (self.data[self.pos] >> self.bit) & 1;
        self.bit += 1;
        if self.bit == 8 {
            self.bit = 0;
            self.pos += 1;
        }
        Ok(b as u32)
    }

    fn read_bits(&mut self, n: u32) -> Result<u32, CodecError> {
        let mut v = 0u32;
        for i in 0..n {
            v |= self.read_bit()? << i;
        }
        Ok(v)
    }

    fn align(&mut self) {
        if self.bit != 0 {
            self.bit = 0;
            self.pos += 1;
        }
    }
}

/// Canonical Huffman decoding table (fast lookup via code-length counts).
struct Huffman {
    counts: [u16; 16],
    symbols: Vec<u16>,
}

impl Huffman {
    fn new(lengths: &[u8]) -> Self {
        let mut counts = [0u16; 16];
        for &l in lengths {
            counts[l as usize] += 1;
        }
        counts[0] = 0;
        let mut offs = [0u16; 16];
        for i in 1..16 {
            offs[i] = offs[i - 1] + counts[i - 1];
        }
        let mut symbols = vec![0u16; lengths.len()];
        for (sym, &l) in lengths.iter().enumerate() {
            if l != 0 {
                symbols[offs[l as usize] as usize] = sym as u16;
                offs[l as usize] += 1;
            }
        }
        Self { counts, symbols }
    }

    fn decode(&self, br: &mut BitReader) -> Result<u16, CodecError> {
        let mut code = 0i32;
        let mut first = 0i32;
        let mut index = 0i32;
        for len in 1..16 {
            code |= br.read_bit()? as i32;
            let count = self.counts[len] as i32;
            if code - first < count {
                return Ok(self.symbols[(index + (code - first)) as usize]);
            }
            index += count;
            first = (first + count) << 1;
            code <<= 1;
        }
        Err(CodecError("inflate: bad huffman code".into()))
    }
}

const LEN_BASE: [u16; 29] = [
    3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59,
    67, 83, 99, 115, 131, 163, 195, 227, 258,
];
const LEN_EXTRA: [u8; 29] = [
    0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5,
    5, 5, 5, 0,
];
const DIST_BASE: [u16; 30] = [
    1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513,
    769, 1025, 1537, 2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
];
const DIST_EXTRA: [u8; 30] = [
    0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10,
    11, 11, 12, 12, 13, 13,
];

pub fn inflate(data: &[u8]) -> Result<Vec<u8>, CodecError> {
    let mut br = BitReader { data, pos: 0, bit: 0 };
    let mut out: Vec<u8> = Vec::with_capacity(data.len() * 6);
    loop {
        let last = br.read_bit()?;
        let btype = br.read_bits(2)?;
        match btype {
            0 => {
                br.align();
                if br.pos + 4 > br.data.len() {
                    return Err(CodecError("inflate: truncated stored block".into()));
                }
                let len = u16::from_le_bytes([br.data[br.pos], br.data[br.pos + 1]]) as usize;
                br.pos += 4;
                if br.pos + len > br.data.len() {
                    return Err(CodecError("inflate: stored block overflow".into()));
                }
                out.extend_from_slice(&br.data[br.pos..br.pos + len]);
                br.pos += len;
            }
            1 => {
                let lit = fixed_lit_table();
                let dist = fixed_dist_table();
                inflate_block(&mut br, &mut out, &lit, &dist)?;
            }
            2 => {
                let hlit = br.read_bits(5)? as usize + 257;
                let hdist = br.read_bits(5)? as usize + 1;
                let hclen = br.read_bits(4)? as usize + 4;
                const ORDER: [usize; 19] = [
                    16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15,
                ];
                let mut lens = [0u8; 19];
                for i in 0..hclen {
                    lens[ORDER[i]] = br.read_bits(3)? as u8;
                }
                let code_huff = Huffman::new(&lens);
                let mut lengths = vec![0u8; hlit + hdist];
                let mut i = 0;
                while i < hlit + hdist {
                    let sym = code_huff.decode(&mut br)?;
                    match sym {
                        0..=15 => { lengths[i] = sym as u8; i += 1; }
                        16 => {
                            if i == 0 { return Err(CodecError("inflate: repeat with no prev".into())); }
                            let prev = lengths[i - 1];
                            let rep = 3 + br.read_bits(2)? as usize;
                            for _ in 0..rep { if i < lengths.len() { lengths[i] = prev; i += 1; } }
                        }
                        17 => { let rep = 3 + br.read_bits(3)? as usize; i += rep; }
                        18 => { let rep = 11 + br.read_bits(7)? as usize; i += rep; }
                        _ => return Err(CodecError("inflate: bad code length symbol".into())),
                    }
                }
                let lit = Huffman::new(&lengths[..hlit]);
                let dist = Huffman::new(&lengths[hlit..]);
                inflate_block(&mut br, &mut out, &lit, &dist)?;
            }
            _ => return Err(CodecError("inflate: bad block type".into())),
        }
        if last == 1 {
            break;
        }
    }
    Ok(out)
}

fn fixed_lit_table() -> Huffman {
    let mut lengths = [0u8; 288];
    for i in 0..144 { lengths[i] = 8; }
    for i in 144..256 { lengths[i] = 9; }
    for i in 256..280 { lengths[i] = 7; }
    for i in 280..288 { lengths[i] = 8; }
    Huffman::new(&lengths)
}

fn fixed_dist_table() -> Huffman {
    Huffman::new(&[5u8; 30])
}

fn inflate_block(
    br: &mut BitReader,
    out: &mut Vec<u8>,
    lit: &Huffman,
    dist: &Huffman,
) -> Result<(), CodecError> {
    loop {
        let sym = lit.decode(br)?;
        match sym {
            0..=255 => out.push(sym as u8),
            256 => return Ok(()),
            257..=285 => {
                let idx = (sym - 257) as usize;
                let len = LEN_BASE[idx] as usize + br.read_bits(LEN_EXTRA[idx] as u32)? as usize;
                let dsym = dist.decode(br)? as usize;
                if dsym >= 30 {
                    return Err(CodecError("inflate: bad distance symbol".into()));
                }
                let d = DIST_BASE[dsym] as usize + br.read_bits(DIST_EXTRA[dsym] as u32)? as usize;
                if d > out.len() {
                    return Err(CodecError("inflate: distance too far".into()));
                }
                let start = out.len() - d;
                for k in 0..len {
                    let b = out[start + k];
                    out.push(b);
                }
            }
            _ => return Err(CodecError("inflate: bad literal/length symbol".into())),
        }
    }
}

// ---------------------------------------------------------------------------
// Java DataOutputStream UTF-8 (java modified UTF-8, u16 length prefix)
// ---------------------------------------------------------------------------

pub fn read_jutf(r: &mut Reads) -> Result<String, CodecError> {
    let len = r.s()? as u16 as usize;
    let data = r.bytes_raw(len)?;
    let mut out = String::new();
    let mut i = 0;
    while i < data.len() {
        let b = data[i];
        if b < 0x80 {
            out.push(b as char);
            i += 1;
        } else if b >= 0xE0 {
            if i + 2 >= data.len() + 1 && i + 2 > data.len() - 1 { }
            let cp = (((b & 0x0F) as u32) << 12)
                | (((data[i + 1] & 0x3F) as u32) << 6)
                | (data[i + 2] & 0x3F) as u32;
            out.push(char::from_u32(cp).unwrap_or('\u{FFFD}'));
            i += 3;
        } else if b >= 0xC0 {
            let cp = (((b & 0x1F) as u32) << 6) | (data[i + 1] & 0x3F) as u32;
            out.push(char::from_u32(cp).unwrap_or('\u{FFFD}'));
            i += 2;
        } else {
            // 0x80..0xBF -> continuation byte (invalid standalone); skip
            i += 1;
        }
    }
    Ok(out)
}

/// Length of a Java-UTF string as it would be written by DataOutputStream.writeUTF.
pub fn jutf_len(s: &str) -> usize {
    let mut n = 2usize;
    for c in s.chars() {
        let v = c as u32;
        n += if v == 0 || v > 0x7F {
            if v > 0x7FF { 3 } else { 2 }
        } else {
            1
        };
    }
    n
}

// ---------------------------------------------------------------------------
// World stream parser (NetworkIO.writeWorld layout)
// ---------------------------------------------------------------------------

struct ChunkCursor<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> ChunkCursor<'a> {
    /// Read a `[i32 len][payload]` chunk, returning the payload slice.
    fn read_chunk(&mut self) -> Result<&'a [u8], CodecError> {
        if self.pos + 4 > self.data.len() {
            return Err(CodecError("chunk: truncated length".into()));
        }
        let len = i32::from_be_bytes([
            self.data[self.pos], self.data[self.pos + 1],
            self.data[self.pos + 2], self.data[self.pos + 3],
        ]) as usize;
        self.pos += 4;
        if self.pos + len > self.data.len() {
            return Err(CodecError("chunk: truncated payload".into()));
        }
        let s = &self.data[self.pos..self.pos + len];
        self.pos += len;
        Ok(s)
    }

    fn skip_chunk(&mut self) -> Result<(), CodecError> {
        self.read_chunk().map(|_| ())
    }
}

/// Parsed sub-result of the world stream.
pub struct WorldStream {
    pub state: WorldState,
    pub rules_json: String,
    /// Map metadata tags (name, description, author, etc.).
    pub tags: Vec<(String, String)>,
}

/// Parse a decompressed world stream.
///
/// `NetworkIO.writeWorld` writes a FLAT DataOutputStream (no outer chunks):
///   writeDataPatches(false) | rules UTF | locales UTF | tags StringMap |
///   wave i32 | wavetime f32 | tick f64 | rand0 i64 | rand1 i64 | playerId i32 |
///   Player.write | writeContentHeader | writeMap | writeEntityMapping |
///   writeTeamBlocks | writeWorldEntities | writeMarkers | writeCustomChunks
pub fn parse_world_stream(raw: &[u8]) -> Result<WorldStream, CodecError> {
    let mut r = Reads::new(raw);

    // writeDataPatches: i32 version(=2) + i32 assetCount + assets...
    let _patch_version = r.i()?;
    let asset_count = r.i()?;
    for _ in 0..asset_count.max(0).min(1000) {
        let _type = r.b()?;
        let _path = r.utf()?;
        let embedded = r.bool()?;
        if embedded {
            let len = r.i()? as usize;
            r.bytes_raw(len)?;
        } else {
            r.bytes_raw(32)?; // byteHash
        }
    }

    // rules JSON + map locales (both UTF strings)
    let rules_json = r.utf()?;
    let _locales = r.utf()?;

    // map tags: s count + (utf key, utf value)*
    let tag_count = r.s()? as i32;
    let mut tags = Vec::new();
    for _ in 0..tag_count.max(0).min(1000) {
        let key = r.utf()?;
        let value = r.utf()?;
        tags.push((key, value));
    }
    // wave i32, wavetime f32, tick f64, rand seeds, player id
    let wave = r.i()?;
    let _wavetime = r.f()?;
    let _tick = r.l()?;
    let _rand0 = r.l()?;
    let _rand1 = r.l()?;
    let player_id = r.i()?;

    // Player.write: s version(=2), bool admin, bool boosting, i color,
    // command b, f mouseX, f mouseY, TypeIO.writeString(name), s block,
    // i rotation, bool shooting, b team, bool typing, writeUnit(unit)=b+i,
    // f x, f y. Skip it conservatively using a bounded scan to content header.
    skip_player(&mut r)?;

    // writeContentHeader: u8 count, then (u8 type, s count, utf names)*
    parse_content_header_from(&mut r)?;

    // writeMap (flat, self-terminating via width*height). After this the
    // terrain, floors, ores and buildings are fully populated. Everything
    // after it is optional metadata/entities: if the tail is truncated or a
    // modded server writes a field we don't know, keep the map we already
    // parsed rather than dropping the whole world (which used to leave the
    // client stuck at "world not loaded" forever).
    let mut state = parse_map_from(&mut r, wave, player_id)?;

    let _ = (|| -> Result<(), CodecError> {
        // writeEntityMapping: s count + (s id, utf name)*
        let custom_count = r.s()? as i32;
        for _ in 0..custom_count.max(0).min(1000) {
            let _id = r.s()?;
            let _name = r.utf()?;
        }
        // writeTeamBlocks: i teamCount + per team (i id, i planCount, plans...)
        skip_team_blocks(&mut r)?;
        // writeWorldEntities: i entityCount + per entity chunk [i32 len][bytes]
        parse_entities_from(&mut r, &mut state)?;
        // markers + custom chunks are ignored.
        Ok(())
    })();

    Ok(WorldStream { state, rules_json, tags })
}

fn parse_patches(data: &[u8]) -> Result<String, CodecError> {
    // writeDataPatches: i32 (unused) | i32 assetCount | assets...
    let mut r = Reads::new(data);
    let _ = r.i()?; // unknown first int (version marker)
    let count = r.i()? as i32;
    for _ in 0..count {
        let _type = r.b()?;
        let _path = r.utf()?; // java-utf
        let embedded = r.bool()?;
        if embedded {
            // DataAsset.write: i32 len + bytes
            let len = r.i()? as usize;
            r.bytes_raw(len)?;
        } else {
            r.bytes_raw(32)?; // byteHash
        }
    }
    // rules JSON string follows (readRules reads ruleString set from state, which
    // was read by NetworkIO directly, not in this region — actually rules JSON is
    // written by writeDataPatches *before* the region? No: writeWorld writes
    // rules into the patches region's caller. Here the caller wrote:
    //   stream.writeInt(0); stream.writeInt(assetCount); ... then rules UTF.
    let remaining = &data[r.pos..];
    // rules json = java-utf string
    if remaining.len() >= 2 {
        let mut rr = Reads::new(remaining);
        if let Ok(s) = rr.utf() {
            return Ok(s);
        }
    }
    Ok(String::new())
}

fn parse_content_header(data: &[u8]) -> Result<Vec<(u8, Vec<String>)>, CodecError> {
    let mut r = Reads::new(data);
    let n = r.b()? as usize;
    let mut out = Vec::with_capacity(n);
    for _ in 0..n {
        let ctype = r.b()? as u8;
        let count = r.s()? as i32;
        let mut names = Vec::with_capacity(count as usize);
        for _ in 0..count {
            names.push(r.utf()?);
        }
        out.push((ctype, names));
    }
    Ok(out)
}

fn parse_map_from(r: &mut Reads<'_>, wave: i32, player_id: i32) -> Result<WorldState, CodecError> {
    let width = r.s()? as u16;
    let height = r.s()? as u16;
    let mut state = WorldState {
        width, height,
        wave, player_id,
        tiles: Vec::with_capacity(width as usize * height as usize),
        ..Default::default()
    };

    // Pass 1: floors/overlays [s floor][s overlay][ub consecutive-1] repeated
    let total = width as usize * height as usize;
    let mut idx = 0usize;
    while idx < total {
        let floor = r.s()? as u16;
        let overlay = r.s()? as u16;
        let consecutive = r.b()? as usize + 1;
        for k in 0..consecutive {
            let i = idx + k;
            if i < total {
                state.tiles.push(WorldTile {
                    x: (i as u16 % width),
                    y: (i as u16 / width),
                    floor_id: floor,
                    overlay_id: overlay,
                    block_id: 0,
                    team: 0,
                    rotation: 0,
                    has_building: false,
                });
            }
        }
        idx += consecutive;
    }

   
    // Pass 2: blocks + buildings, with RLE for plain blocks.
    idx = 0usize;
    while idx < total {
        let block = r.s()? as u16;
        let tile = r.b()?; // packed flags
        let has_building = (tile & 1) != 0;
        let has_data = (tile & 4) != 0;
        if has_data {
            let _data = r.b()?; // tile.data
            let _floor_data = r.b()?;
            let _overlay_data = r.b()?;
            let _extra = r.i()?;
        }
        if has_building {
            let is_center = r.bool()?; // writeMap writes boolean; chunk only when isCenter
            state.tiles[idx].block_id = block;
            state.tiles[idx].has_building = true;
            if is_center {
               
                let chunk = cur_read_chunk_reads(r)?;
                // chunk = [u8 version][Building.writeAll bytes]
                if !chunk.is_empty() {
                    let _version = chunk[0];
                    if let Some((mut b, _)) = parse_building_chunk(block, &chunk[1..]) {
                        b.pos = pack_xy(idx as i32 % width as i32, idx as i32 / width as i32);
                        state.buildings.push(b);
                    }
                }
            }
            idx += 1;
        } else if has_data {
            // shouldSaveData but no building: consume nothing extra, single tile
            state.tiles[idx].block_id = block;
            idx += 1;
        } else {
            // RLE: trailing byte = number of *additional* identical tiles
            let consecutive = r.b()? as usize;
            for k in 0..=consecutive {
                let i = idx + k;
                if i < total {
                    state.tiles[i].block_id = block;
                }
            }
            idx += consecutive + 1;
        }
    }
    Ok(state)
}

/// Read a `[i32 len][payload]` chunk from within a Reads stream.
fn cur_read_chunk_reads<'a>(r: &mut Reads<'a>) -> Result<&'a [u8], CodecError> {
    let len = r.i()? as usize;
    r.bytes_raw(len)
}

/// Parse `Building.writeAll()` bytes (= `writeBase()` + `write()`).
/// Mirrors Java `Building.readBase()` / `readAll()` exactly so that item
/// contents (ItemModule) are decoded at the right offset.
fn parse_building_chunk(block_id: u16, chunk: &[u8]) -> Option<(WorldBuilding, usize)> {
    let mut r = Reads::new(chunk);
    let health = r.f().ok()?;
    let rot_flags = r.b().ok()?;
    let team = r.b().ok()?;
    let rot = rot_flags & 127;
    let mut b = WorldBuilding {
        block_id,
        health,
        rotation: rot,
        team,
        ..Default::default()
    };

    // writeBase always writes b(rotation | 128), so the version branch is taken.
    let mut version = 0u8;
    // Default module bitmask (Java moduleBitmask() always ORs bit 8).
    // Storage/cores add items(1)|power(2)|liquids(4) => 15.
    let mut bitmask = 15u8;
    if (rot_flags & 128) != 0 {
        version = r.b().ok()?;
        if version >= 1 {
            let enabled = r.b().ok()?;
            b.enabled = enabled != 0;
        }
        if version >= 2 {
            bitmask = r.ub().ok()?;
        }
    }

    // ItemModule.read(Reads, network=false): s count, then (s item, i amount)*.
    if (bitmask & 1) != 0 {
        let count = r.s().ok()? as i32;
        if count < 0 || count > 1000 { return None; }
        for _ in 0..count {
            let item = r.s().ok()? as u16;
            let amount = r.i().ok()?;
            if item != 0xFFFF {
                b.items.push((item, amount));
                b.items_total += amount;
            }
        }
    }
    // PowerModule.read: s links, i per link, f status.
    if (bitmask & 2) != 0 {
        let links = r.s().ok()? as i32;
        if links < 0 || links > 1000 { return None; }
        for _ in 0..links {
            let _ = r.i().ok()?;
        }
        b.power_status = r.f().ok()?;
    }
    // LiquidModule.read(network=false): s count, then (s liquid, f amount)*.
    if (bitmask & 4) != 0 {
        let count = r.s().ok()? as i32;
        if count < 0 || count > 100 { return None; }
        let mut best = 0.0f32;
        for _ in 0..count {
            let liquid = r.s().ok()? as u16;
            let amount = r.f().ok()?;
            if amount > best {
                best = amount;
                b.liquid_id = liquid;
                b.liquid_amount = amount;
            }
        }
    }
    if (bitmask & 16) != 0 {
        let _ts = r.f().ok()?;
        let _tsd = r.f().ok()?;
    }
    if (bitmask & 32) != 0 {
        let _disabler = r.i().ok()?;
    }
    if version <= 2 {
        let _ = r.bool().ok()?;
    }
    if version >= 3 {
        let e = r.ub().ok()?;
        b.efficiency = e as f32 / 255.0;
        let _opt = r.ub().ok()?;
    }
    if version == 4 {
        let _flags = r.l().ok()?;
    }
    Some((b, r.pos))
}

/// Skip `mindustry.gen.Player.write` from the world stream.
fn skip_player(r: &mut Reads<'_>) -> Result<(), CodecError> {
    let _version = r.s()?;                 // 2
    let _admin = r.bool()?;
    let _boosting = r.bool()?;
    let _color = r.i()?;                   // TypeIO.writeColor = i(rgba)
    let _command = r.b()?;                 // TypeIO.writeCommand
    let _mouse_x = r.f()?;
    let _mouse_y = r.f()?;
    let _name = r.type_string()?;          // TypeIO.writeString
    let _block = r.s()?;
    let _rotation = r.i()?;
    let _shooting = r.bool()?;
    let _team = r.b()?;                    // TypeIO.writeTeam
    let _typing = r.bool()?;
    let _unit_kind = r.b()?;               // TypeIO.writeUnit
    let _unit_id = r.i()?;
    let _x = r.f()?;
    let _y = r.f()?;
    Ok(())
}

/// Parse `writeContentHeader` directly from a stream.
fn parse_content_header_from(r: &mut Reads<'_>) -> Result<(), CodecError> {
    let n = r.b()? as usize;
    let mut block_names = Vec::new();
    for _ in 0..n {
        let ctype = r.b()?;
        let count = r.s()? as i32;
        if count < 0 { return Err(CodecError("negative content count".into())); }
        for _ in 0..count {
            let name = r.utf()?;
            // ContentType.block ordinal == 5 in build 160
            if ctype == 1 { block_names.push(name); }
        }
    }
    if !block_names.is_empty() {
        install_block_names(block_names);
    }
    Ok(())
}

/// Skip `writeTeamBlocks` from a stream (team ids + build queues).
fn skip_team_blocks(r: &mut Reads<'_>) -> Result<(), CodecError> {
    let team_count = r.i()?;
    if team_count < 0 || team_count > 100 { return Err(CodecError("bad team count".into())); }
    for _ in 0..team_count {
        let _team_id = r.i()?;
        let plan_count = r.i()?;
        if plan_count < 0 || plan_count > 10000 { return Err(CodecError("bad plan count".into())); }
        for _ in 0..plan_count {
            let _x = r.s()?;
            let _y = r.s()?;
            let _rot = r.s()?;
            let _block = r.s()?;
            // TypeIO.writeObject(config)
            if skip_object(r).is_none() {
                return Err(CodecError("bad team plan config".into()));
            }
        }
    }
    Ok(())
}

/// Parse `writeWorldEntities` from a stream:
/// `i entityCount` then per entity `[i32 len][bytes]` chunks.
fn parse_entities_from(r: &mut Reads<'_>, state: &mut WorldState) -> Result<(), CodecError> {
    let group_count = r.i()?;
    if group_count < 0 || group_count > 100000 { return Err(CodecError("bad entity count".into())); }
    for _ in 0..group_count {
        let chunk = cur_read_chunk_reads(r)?;
        parse_entity_group(chunk, state)?;
    }
    Ok(())
}

fn parse_entities(data: &[u8], state: &mut WorldState) -> Result<(), CodecError> {
    // writeEntityMapping: s customIdMap size; (s id, utf name)
    // readTeamBlocks: i teamCount; per team: i teamId, i planCount, per plan (s x, s y, s rot, s block...)
    // readWorldEntities: i groupCount; per group: chunk { repeat { ub classId, i id, entity.read } }
    let mut r = Reads::new(data);

    // entity mapping
    let custom = r.s()? as i32;
    for _ in 0..custom {
        let _id = r.s()?;
        let _name = r.utf()?;
    }

    // team blocks
    let team_count = r.i()?;
    for _ in 0..team_count {
        let _team = r.i()?;
        let plan_count = r.i()?;
        for _ in 0..plan_count {
            let _x = r.s()?;
            let _y = r.s()?;
            let _rot = r.s()?;
            let _block = r.s()?;
            // BlockPlan.read: (shorts) x y rot block
        }
    }

    // world entities: chunked groups
    let group_count = r.i()?;
    for _ in 0..group_count {
        let chunk = cur_read_chunk_reads(&mut r)?;
        parse_entity_group(chunk, state)?;
    }
    Ok(())
}

fn parse_entity_group(chunk: &[u8], state: &mut WorldState) -> Result<(), CodecError> {
    let mut r = Reads::new(chunk);
    while r.remaining() > 0 {
        let class_id = r.ub()?;
        let id = r.i()?;
        if !is_unit_class(class_id) {
            // Unknown entity type — cannot safely skip without full class tables.
            // Record and stop parsing this group.
            break;
        }
        match parse_unit_sync(&mut r, class_id) {
            Some(mut u) => {
                u.id = id;
                u.class_id = class_id;
                if class_id == 28 {
                    state.players.push(u);
                } else {
                    state.units.push(u);
                }
            }
            None => break,
        }
    }
    Ok(())
}

/// Parse the save-format `Unit.write` payload (versioned, per class).
/// Returns None when the class is unsupported or data is truncated.
fn parse_unit_save(r: &mut Reads, class_id: u8) -> Option<WorldUnit> {
    let mut u = WorldUnit::default();
    // version short
    let version = r.s().ok()?;
    if version >= 2 && class_id == 36 {
        u.rotation = 0.0; // MechUnit: baseRotation f comes before controller in v2+
    }
    // abilities: b count; f data each
    let ab = r.b().ok()? as usize;
    for _ in 0..ab { let _ = r.f().ok()?; }
    if class_id == 5 || class_id == 45 {
        let _building_pos = r.i().ok()?; // writeBuilding: i pos (-1 = null)
    }
    // controller
    skip_controller(r)?;
    let _elevation = r.f().ok()?;
    let _flag = r.l().ok()?;
    u.health = r.f().ok()?;
    let _is_shooting = r.bool().ok()?;
    // mineTile: i pos (-1 null)
    let _mine = r.i().ok()?;
    // mounts
    let mc = r.b().ok()? as usize;
    for _ in 0..mc {
        let _flags = r.b().ok()?;
        let _aimx = r.f().ok()?;
        let _aimy = r.f().ok()?;
    }
    // plans queue (save variant: i count, each plan)
    let pc = r.i().ok()?;
    for _ in 0..pc {
        skip_plan(r)?;
    }
    // class-specific between plans and rotation:
    if class_id == 6 || class_id == 32 || class_id == 18 || class_id == 5 {
        // PayloadUnit: payloads i count; each payload
        let count = r.i().ok()?;
        for _ in 0..count {
            skip_payload(r)?;
        }
    }
    if class_id == 16 {
        let _lifetime = r.f().ok()?; // TimedKillUnit
    }
    u.rotation = r.f().ok()?;
    u.shield = r.f().ok()?;
    let _spawned_by_core = r.bool().ok()?;
    // stack (ItemStack): s item id (-1 null), i amount
    let item_id = r.s().ok()?;
    let item_amount = r.i().ok()?;
    if item_id >= 0 {
        u.item = Some((item_id as u16, item_amount));
    }
    // statuses
    let sc = r.i().ok()?;
    for _ in 0..sc {
        let _effect = r.s().ok()?;
        let _time = r.f().ok()?;
        // dynamic flag is content-dependent; assume not dynamic for stock effects
    }
    // team
    u.team = r.b().ok()?;
    // type id
    u.type_id = r.s().ok()? as u16;
    let _update_building = r.bool().ok()?;
    // vel
    let _vx = r.f().ok()?;
    let _vy = r.f().ok()?;
    let _x = r.f().ok()?;
    let _y = r.f().ok()?;
    // x/y are the last fields; but we need them! Re-read ordering: write ends x,y.
    // We skipped vel (2 floats) then x, y. We stored _x/_y above.
    let _ = version;
    Some(u)
}

/// Parse a `Player.writeSync` payload (build 160):
/// `[b admin][b boosting][i color][f mouseX][f mouseY]
///  TypeIO.writeString(name): [b present][utf name]
///  s selectedBlock][i selectedRotation][b shooting]
///  TypeIO.writeTeam: [b team][b typing]
///  TypeIO.writeUnit: [b type][i unitId]
///  f x][f y]
///  ...then the possessed unit's writeSync body follows.`
/// We only need identity/team/position here; the trailing unit body is skipped
/// by the caller using the enclosing entity boundary.
fn parse_player_sync(r: &mut Reads) -> Option<WorldUnit> {
    let mut u = WorldUnit::default();
    let _admin = r.b().ok()?;
    let _boosting = r.b().ok()?;
    let _color = r.i().ok()?;
    let _mouse_x = r.f().ok()?;
    let _mouse_y = r.f().ok()?;
    let name_present = r.b().ok()?;
    if name_present != 0 {
        u.name = r.utf().ok()?;
    }
    let _selected_block = r.s().ok()?;
    let _selected_rot = r.i().ok()?;
    let _shooting = r.b().ok()?;
    u.team = r.b().ok()?;
    let _typing = r.b().ok()?;
    // TypeIO.writeUnit: [b kind][i unit id]
    let _unit_kind = r.b().ok()?;
    u.unit_id = r.i().ok()?;
    u.x = r.f().ok()?;
    u.y = r.f().ok()?;
    Some(u)
}

/// Parse the *sync*-format `Unit.writeSync` payload (unversioned, writeSync).
fn parse_unit_sync(r: &mut Reads, class_id: u8) -> Option<WorldUnit> {
    let mut u = WorldUnit::default();
    // abilities
    let ab = r.b().ok()? as usize;
    for _ in 0..ab { let _ = r.f().ok()?; }
    let _aim_x = r.f().ok()?;
    let _aim_y = r.f().ok()?;
    if class_id == 36 {
        let _base_rot = r.f().ok()?; // MechUnit writeSync includes baseRotation
    }
    skip_controller(r)?;
    let _elevation = r.f().ok()?;
    let _flag = r.l().ok()?;
    u.health = r.f().ok()?;
    let _is_shooting = r.bool().ok()?;
    let _mine = r.i().ok()?;
    let mc = r.b().ok()? as usize;
    for _ in 0..mc {
        let _flags = r.b().ok()?;
        let _aimx = r.f().ok()?;
        let _aimy = r.f().ok()?;
    }
    // plans queue (net variant, max 20)
    let pc = r.i().ok()?;
    for _ in 0..pc {
        skip_plan(r)?;
    }
    u.rotation = r.f().ok()?;
    u.shield = r.f().ok()?;
    let _sbc = r.bool().ok()?;
    let item_id = r.s().ok()?;
    let item_amount = r.i().ok()?;
    if item_id >= 0 {
        u.item = Some((item_id as u16, item_amount));
    }
    let sc = r.i().ok()?;
    for _ in 0..sc {
        let _effect = r.s().ok()?;
        let _time = r.f().ok()?;
    }
    u.team = r.b().ok()?;
    u.type_id = r.s().ok()? as u16;
    let _ub = r.bool().ok()?;
    let _vx = r.f().ok()?;
    let _vy = r.f().ok()?;
    u.x = r.f().ok()?;
    u.y = r.f().ok()?;
    Some(u)
}

/// Skip a TypeIO.writeController payload (variant-aware).
/// Verified against build160 TypeIO.writeController (javap):
///   0 = Player: i id
///   3 = LogicAI: i controller.pos
///   9 = CommandAI: bool hasAttack, bool hasPos, [f x, f y],
///       [b isBuilding, i id], b commandId, b queue.count + entries,
///       b stanceCount + stance bytes
///   5 = AssemblerAI: no payload; 2 = GroundAI: no payload
fn skip_controller(r: &mut Reads) -> Option<()> {
    let kind = r.b().ok()?;
    match kind {
        0 | 1 | 3 => { let _ = r.i().ok()?; Some(()) }   // player / logic / formation
        9 => {
            let has_attack = r.bool().ok()?;
            let has_pos = r.bool().ok()?;
            if has_pos { let _ = r.f().ok()?; let _ = r.f().ok()?; }
            if has_attack {
                let _is_building = r.b().ok()?;
                let _ = r.i().ok()?;
            }
            let _command = r.b().ok()?;                   // -1 = none
            let queue_count = r.b().ok()? as usize;
            for _ in 0..queue_count {
                let kind = r.b().ok()?;
                match kind {
                    0 | 1 => { let _ = r.i().ok()?; }      // building pos / unit id
                    2 => { let _ = r.f().ok()?; let _ = r.f().ok()?; } // Vec2
                    _ => {}                                // 3 = invalid, no payload
                }
            }
            let stance_count = r.b().ok()? as usize;
            for _ in 0..stance_count { let _ = r.b().ok()?; }
            Some(())
        }
        5 | 2 => Some(()),                                // AssemblerAI / GroundAI
        _ => Some(()),                                    // unknown: assume no payload
    }
}

/// Skip a BuildPlan payload (TypeIO.writePlan).
fn skip_plan(r: &mut Reads) -> Option<()> {
    let breaking = r.b().ok()?;
    let _pos = r.i().ok()?;
    if breaking == 0 {
        let _block = r.s().ok()?;
        let _rot = r.b().ok()?;
        let _has_config = r.b().ok()?;
        skip_object(r)?;
    }
    Some(())
}

/// Skip a TypeIO.writeObject payload (polymorphic; best effort for common types).
fn skip_object(r: &mut Reads) -> Option<()> {
    let t = r.b().ok()?;
    match t {
        0 => Some(()),                                     // null
        1 => { let _ = r.i().ok()?; Some(()) }             // Integer
        2 => { let _ = r.l().ok()?; Some(()) }             // Long
        3 => { let _ = r.f().ok()?; Some(()) }             // Float
        4 => { let _present = r.b().ok()?; let s = r.utf().ok()?; let _ = s; Some(()) } // String (TypeIO.writeString: b(1)+utf)
        5 => { let _ct = r.b().ok()?; let _id = r.s().ok()?; Some(()) } // Content
        6 => { // IntSeq: s count + i each
            let n = r.s().ok()?;
            for _ in 0..n { let _ = r.i().ok()?; }
            Some(())
        }
        7 => { let _x = r.i().ok()?; let _y = r.i().ok()?; Some(()) } // Point2 = i x, i y
        8 => { // Point2[]: b count (max 255) + packed i each
            let n = r.b().ok()?;
            for _ in 0..n { let _ = r.i().ok()?; }
            Some(())
        }
        9 => Some(()),                                     // TechNode (empty in v8)
        10 => { let _ = r.bool().ok()?; Some(()) }         // Boolean
        11 => { let _ = r.b().ok()?; Some(()) }            // (build 160: byte)
        12 => { let _ = r.i().ok()?; Some(()) }            // Building pos
        13 => { let _id = r.b().ok()?; Some(()) }          // LAccess
        14 => { // byte[]: s len + bytes
            let n = r.s().ok()? as usize;
            r.bytes_raw(n).ok()?;
            Some(())
        }
        15 => { // boolean[]: s count (max 1000)
            let n = r.s().ok()?;
            for _ in 0..n { let _ = r.bool().ok()?; }
            Some(())
        }
        16 => { let _ = r.i().ok()?; Some(()) }            // Unit (block-unit pos)
        17 => { let _ = r.i().ok()?; Some(()) }            // UnitBox
        18 => { let n = r.s().ok()?; for _ in 0..n { let _x = r.f().ok()?; let _y = r.f().ok()?; } Some(()) } // Vec2[]
        19 => { let _x = r.f().ok()?; let _y = r.f().ok()?; Some(()) } // Vec2
        20 => { let _ = r.b().ok()?; Some(()) }            // Team
        21 => { let n = r.s().ok()?; for _ in 0..n { skip_object(r)?; } Some(()) } // Object[]
        22 => { let n = r.s().ok()?; for _ in 0..n { skip_object(r)?; } Some(()) } // Object[] (nested)
        23 => { let _ = r.b().ok()?; Some(()) }            // UnitCommand
        _ => None,                                         // unknown -> abort
    }
}

/// Skip a Payload (UnitPayload/BuildPayload).
fn skip_payload(r: &mut Reads) -> Option<()> {
    let present = r.bool().ok()?;
    if !present { return Some(()); }
    let is_block = r.b().ok()?; // UnitPayload: b 0 classId ... ; BuildPayload: b 1, s block, b version, chunk
    if is_block == 0 {
        // UnitPayload: b classId then unit.write — cannot skip safely without
        // full unit parse; abort the enclosing entity.
        return None;
    }
    let _block = r.s().ok()?;
    let _version = r.b().ok()?;
    let len = r.i().ok()? as usize;
    r.bytes_raw(len).ok()?;
    Some(())
}

// ---------------------------------------------------------------------------
// EntitySnapshot (live unit tracking)
// ---------------------------------------------------------------------------

/// Parse an EntitySnapshotCallPacket payload:
/// `[u16 amount][repeat: i32 id, u8 classId, writeSync payload]`.
/// Parse a full EntitySnapshotCallPacket payload:
/// `[s amount][s dataLen][data]`, where data holds `amount` entries of
/// `[i32 id][u8 classId][writeSync bytes...]`.
pub fn parse_entity_snapshot(data: &[u8], state: &mut WorldState) -> Result<usize, CodecError> {
    let mut r = Reads::new(data);
    let amount = r.s()? as usize;
    let data_len = r.s()? as usize;
    let body_off = r.pos;
    if body_off + data_len > data.len() {
        return Err(CodecError("entity snapshot truncated".into()));
    }
    let mut r = Reads::new(&data[body_off..body_off + data_len]);
    let mut parsed = 0;
    for _ in 0..amount {
        if r.remaining() < 5 { break; }
        let id = r.i()?;
        let class_id = r.b()?;

        let parsed_unit = if class_id == ENTITY_CLASS_PLAYER {
            parse_player_sync(&mut r)
        } else if is_unit_class(class_id) {
            parse_unit_sync(&mut r, class_id)
        } else {
            // Unknown/non-unit entity class: we cannot know its payload length,
            // so stop parsing this snapshot cleanly instead of desyncing.
            break;
        };

        match parsed_unit {
            Some(mut u) => {
                u.id = id;
                u.class_id = class_id;
                let is_player = class_id == ENTITY_CLASS_PLAYER;
                let dst = if is_player { &mut state.players } else { &mut state.units };
                if let Some(e) = dst.iter_mut().find(|e| e.id == id) {
                    *e = u;
                } else {
                    dst.push(u);
                }
                parsed += 1;
            }
            None => break,
        }
    }
    Ok(parsed)
}

// ---------------------------------------------------------------------------
// BlockSnapshot (building item query)
// ---------------------------------------------------------------------------

/// Parse a BlockSnapshotCallPacket payload into all decoded buildings:
/// `[s amount][s bytesLen][bytes]`, where bytes contains `amount` entries of
/// `[i32 pos][s blockId][Building.writeSync (= writeAll) bytes...]`.
pub fn parse_block_snapshot_all(data: &[u8]) -> Result<Vec<WorldBuilding>, CodecError> {
    let mut r = Reads::new(data);
    let amount = r.s()? as i32;
    let _len = r.s()? as usize;
    let mut out = Vec::new();
    for _ in 0..amount.max(0).min(1000) {
        if r.remaining() < 6 { break; }
        let pos = r.i()?;
        let block = r.s()? as u16;
        let rest = &r.data[r.pos..];
        if let Some((mut b, consumed)) = parse_building_chunk(block, rest) {
            if consumed > 0 {
                r.pos += consumed;
                b.pos = pos;
                out.push(b);
                continue;
            }
        }
        break; // cannot determine this entry's length: stop cleanly
    }
    Ok(out)
}

/// Returns the first decoded building (legacy helper).
pub fn parse_block_snapshot(data: &[u8]) -> Result<WorldBuilding, CodecError> {
    let mut all = parse_block_snapshot_all(data)?;
    if all.is_empty() { Err(CodecError("empty block snapshot".into())) }
    else { Ok(all.remove(0)) }
}

// unused helper silence
#[allow(dead_code)]
fn _unused(_: &[u8]) {}
