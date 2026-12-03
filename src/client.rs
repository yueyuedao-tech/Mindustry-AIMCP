//! Headless Mindustry client (TCP+UDP), thread-safe, event-driven.

use crate::protocol as P;
use crate::packet_ids::*;
use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::{Arc, Mutex};
use std::sync::mpsc::Sender;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// A plugin event sink: plugin id + channel used to deliver events.
pub type EventSink = (String, Sender<Event>);

fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as i64
}

#[derive(Debug, Clone)]
pub struct Config {
    pub host: String,
    pub port: u16,
    pub name: String,
    pub locale: String,
    pub uuid: String,
    pub usid: String,
    pub version_type: String,
    pub build: i32,
    pub color: i32,
    pub mobile: bool,
    pub mods: Vec<String>,
    pub connect_timeout: Duration,
}

impl Config {
    pub fn new(host: &str, port: u16, name: &str) -> Self {
        Self {
            host: host.to_string(), port, name: name.to_string(),
            locale: "zh_CN".into(), uuid: random_uuid(), usid: random_usid(),
            version_type: GAME_VERSION_TYPE.into(), build: GAME_BUILD,
            color: -1, mobile: false, mods: vec![],
            connect_timeout: Duration::from_secs(10),
        }
    }
}

fn b64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    let mut i = 0;
    while i < data.len() {
        let a = data[i] as u32;
        let b = if i + 1 < data.len() { data[i + 1] as u32 } else { 0 };
        let c = if i + 2 < data.len() { data[i + 2] as u32 } else { 0 };
        let n = (a << 16) | (b << 8) | c;
        out.push(T[((n >> 18) & 63) as usize] as char);
        out.push(T[((n >> 12) & 63) as usize] as char);
        out.push(if i + 1 < data.len() { T[((n >> 6) & 63) as usize] as char } else { '=' });
        out.push(if i + 2 < data.len() { T[(n & 63) as usize] as char } else { '=' });
        i += 3;
    }
    out
}

// Small Xorshift-based entropy source; enough for a game session ID.
// Seeded once from wall-clock time on first use so separate processes get
// different identities (a fixed seed would make every bot share one UUID).
fn rand_u8() -> u8 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static STATE: AtomicU64 = AtomicU64::new(0);
    static INIT: std::sync::Once = std::sync::Once::new();
    INIT.call_once(|| {
        let seed = (now_ms() as u64)
            ^ ((std::process::id() as u64) << 32)
            ^ 0x9E3779B97F4A7C15;
        STATE.store(seed, Ordering::Relaxed);
    });
    let mut s = STATE.load(Ordering::Relaxed);
    if s == 0 { s = 0x9E3779B97F4A7C15; }
    s ^= s << 13; s ^= s >> 7; s ^= s << 17;
    STATE.store(s, Ordering::Relaxed);
    (s >> 33) as u8
}

fn random_uuid() -> String {
    b64(&(0..16).map(|_| rand_u8()).collect::<Vec<_>>())
}

fn random_usid() -> String {
    b64(&(0..8).map(|_| rand_u8()).collect::<Vec<_>>())
}

/// Convert a user-supplied UUID string into the base64-encoded 16-byte form
/// that ConnectPacket expects. Three input forms are accepted:
///   1. Standard UUID: `123e4567-e89b-12d3-a456-426614174000` (hex, dashes optional)
///   2. Already-base64 16 bytes (24 chars, e.g. from a previous `MD_DUMP_CONNECT`)
///   3. Any other string: its UTF-8 bytes, repeated/truncated to 16 bytes
///
/// Returns `None` only for an empty/whitespace-only input.
pub fn uuid_from_string(s: &str) -> Option<String> {
    let s = s.trim();
    if s.is_empty() { return None; }

    // (1) standard UUID (32 hex digits, with or without dashes)
    let clean: String = s.chars().filter(|c| *c != '-').collect();
    if clean.len() == 32 && clean.chars().all(|c| c.is_ascii_hexdigit()) {
        let mut bytes = Vec::with_capacity(16);
        let cb = clean.as_bytes();
        for pair in cb.chunks(2) {
            let hex = std::str::from_utf8(pair).ok()?;
            bytes.push(u8::from_str_radix(hex, 16).ok()?);
        }
        return Some(b64(&bytes));
    }

    // (2) already base64 of exactly 16 bytes (24 chars, padded with "==")
    if s.len() == 24 && s.ends_with("==") {
        let payload = &s[..22];
        if payload.chars().all(|c| c.is_ascii_alphanumeric() || c == '+' || c == '/') {
            return Some(s.to_string());
        }
    }

    // (3) arbitrary string -> 16 bytes (repeat then truncate)
    let mut bytes = Vec::with_capacity(16);
    while bytes.len() < 16 { bytes.extend_from_slice(s.as_bytes()); }
    bytes.truncate(16);
    Some(b64(&bytes))
}

#[derive(Debug, Clone)]
pub struct Event {
    pub kind: String,
    pub data: String,
    pub timestamp: i64,
}

impl Event {
    pub fn new(kind: &str, data: impl Into<String>) -> Self {
        Self { kind: kind.into(), data: data.into(), timestamp: now_ms() }
    }
}

/// Shared client state used by background threads and the MCP tools.
pub struct Client {
    config: Mutex<Config>,
    connected: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    connection_id: Arc<AtomicI32>,
    handshake_done: Arc<AtomicBool>,
    events: Arc<Mutex<Vec<Event>>>,
    /// Additional event sinks registered by plugins (id + channel).
    event_sinks: Arc<Mutex<Vec<EventSink>>>,
    messages: Arc<Mutex<Vec<String>>>,
    position: Arc<Mutex<(f32, f32)>>,
    pointer: Arc<Mutex<(f32, f32)>>,
    shooting: Arc<AtomicBool>,
    boosting: Arc<AtomicBool>,
    kick_reason: Arc<Mutex<Option<String>>>,
    latency_ms: Arc<Mutex<Option<i64>>>,
    /// Server map rules JSON + tags parsed from the world stream.
    rules_json: Arc<Mutex<String>>,
    map_tags: Arc<Mutex<Vec<(String, String)>>>,
    world_loaded: Arc<AtomicBool>,
    snapshot_id: Arc<AtomicI32>,
    tcp: Arc<Mutex<Option<TcpStream>>>,
    udp: Arc<Mutex<Option<UdpSocket>>>,
    world: Arc<Mutex<crate::world::WorldState>>,
    streams: Arc<Mutex<std::collections::HashMap<i32, StreamBuilder>>>,
    snapshot_pend: Arc<Mutex<std::collections::HashMap<i32, std::sync::mpsc::Sender<crate::world::WorldBuilding>>>>,
    debug_packets: Arc<AtomicBool>,
}

impl Client {
    pub fn new(config: Config) -> Self {
        Self {
            config: Mutex::new(config),
            connected: Arc::new(AtomicBool::new(false)),
            stop: Arc::new(AtomicBool::new(false)),
            connection_id: Arc::new(AtomicI32::new(-1)),
            handshake_done: Arc::new(AtomicBool::new(false)),
            events: Arc::new(Mutex::new(Vec::new())),
            event_sinks: Arc::new(Mutex::new(Vec::new())),
            messages: Arc::new(Mutex::new(Vec::new())),
            position: Arc::new(Mutex::new((0.0, 0.0))),
            pointer: Arc::new(Mutex::new((0.0, 0.0))),
            shooting: Arc::new(AtomicBool::new(false)),
            boosting: Arc::new(AtomicBool::new(false)),
            kick_reason: Arc::new(Mutex::new(None)),
            latency_ms: Arc::new(Mutex::new(None)),
            rules_json: Arc::new(Mutex::new(String::new())),
            map_tags: Arc::new(Mutex::new(Vec::new())),
            world_loaded: Arc::new(AtomicBool::new(false)),
            snapshot_id: Arc::new(AtomicI32::new(0)),
            tcp: Arc::new(Mutex::new(None)),
            udp: Arc::new(Mutex::new(None)),
            world: Arc::new(Mutex::new(crate::world::WorldState::default())),
            streams: Arc::new(Mutex::new(std::collections::HashMap::new())),
            snapshot_pend: Arc::new(Mutex::new(std::collections::HashMap::new())),
            debug_packets: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn is_connected(&self) -> bool { self.connected.load(Ordering::Relaxed) }

    pub fn set_host(&self, host: String) { self.config.lock().unwrap().host = host; }
    pub fn set_port(&self, port: u16) { self.config.lock().unwrap().port = port; }
    pub fn set_name(&self, name: String) { self.config.lock().unwrap().name = name; }
    pub fn host(&self) -> String { self.config.lock().unwrap().host.clone() }
    pub fn port(&self) -> u16 { self.config.lock().unwrap().port }
    pub fn name(&self) -> String { self.config.lock().unwrap().name.clone() }
    pub fn rules_json(&self) -> String { self.rules_json.lock().unwrap().clone() }
    pub fn map_tags(&self) -> Vec<(String, String)> { self.map_tags.lock().unwrap().clone() }
    pub fn latency(&self) -> Option<i64> { *self.latency_ms.lock().unwrap() }

    pub fn status(&self) -> String {
        let pos = *self.position.lock().unwrap();
        let msgs = self.messages.lock().unwrap().len();
        let kick = self.kick_reason.lock().unwrap().clone();
        let latency = *self.latency_ms.lock().unwrap();
        let cfg = self.config.lock().unwrap();
        let kick_json = match &kick {
            Some(s) => crate::mcp::jstr(s),
            None => "null".to_string(),
        };
        let latency_json = match latency {
            Some(v) => v.to_string(),
            None => "null".to_string(),
        };
        format!(concat!(
            "{{\"connected\":{},\"host\":{},\"port\":{},\"player_name\":{},",
            "\"connection_id\":{},\"kick_reason\":{},\"latency_ms\":{},",
            "\"message_count\":{},\"position\":{{\"x\":{},\"y\":{}}}}}"),
            self.is_connected(), crate::mcp::jstr(&cfg.host), cfg.port,
            crate::mcp::jstr(&cfg.name),
            self.connection_id.load(Ordering::Relaxed), kick_json, latency_json, msgs,
            pos.0, pos.1)
    }

    /// Register a plugin event sink. Returns false if the id already exists.
    pub fn add_event_sink(&self, id: String, tx: Sender<Event>) -> bool {
        let mut sinks = self.event_sinks.lock().unwrap();
        if sinks.iter().any(|(pid, _)| *pid == id) { return false; }
        sinks.push((id, tx));
        true
    }

    /// Remove a plugin event sink by id.
    pub fn remove_event_sink(&self, id: &str) {
        self.event_sinks.lock().unwrap().retain(|(pid, _)| pid != id);
    }

    pub fn emit(&self, kind: &str, data: impl Into<String>) {
        let ev = Event::new(kind, data);
        // Fan out to plugin sinks first (non-blocking, never consume the main queue).
        Self::fanout(&self.event_sinks, &ev);
        let mut q = self.events.lock().unwrap();
        q.push(ev);
        if q.len() > 4000 { q.remove(0); }
    }

    /// Deliver an event copy to all registered plugin sinks without blocking.
    fn fanout(sinks: &Arc<Mutex<Vec<EventSink>>>, ev: &Event) {
        let snapshot = sinks.lock().unwrap().clone();
        for (_, tx) in snapshot {
            // Unbounded channel: send() never blocks. Ignore errors (plugin gone).
            let _ = tx.send(ev.clone());
        }
    }

    pub fn drain_events(&self, limit: usize) -> Vec<Event> {
        let mut q = self.events.lock().unwrap();
        let n = q.len().min(limit);
        q.drain(..n).collect()
    }

    pub fn wait_event(&self, kind: &str, timeout: Duration) -> Option<Event> {
        let deadline = std::time::Instant::now() + timeout;
        loop {
            let found = {
                let mut q = self.events.lock().unwrap();
                q.iter().position(|e| e.kind == kind).map(|i| q.remove(i))
            };
            if let Some(ev) = found { return Some(ev); }
            if std::time::Instant::now() >= deadline { return None; }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    pub fn connect(&self) -> Result<(), String> { self.connect_inner(false) }

    pub fn connect_quiet(&self) -> Result<(), String> { self.connect_inner(true) }

    fn connect_inner(&self, quiet: bool) -> Result<(), String> {
        let s_quiet = quiet;
        let _ = s_quiet;
        if self.is_connected() { return Ok(()); }
        self.stop.store(false, Ordering::Relaxed);
        self.handshake_done.store(false, Ordering::Relaxed);
        *self.kick_reason.lock().unwrap() = None;

        let cfg = self.config.lock().unwrap().clone();
        let addr = format!("{}:{}", cfg.host, cfg.port);
        let addrs: Vec<_> = addr.to_socket_addrs().map_err(|e| e.to_string())?.collect();
        let remote = *addrs.first().ok_or("cannot resolve host")?;

        let tcp = TcpStream::connect_timeout(&remote, cfg.connect_timeout)
            .map_err(|e| format!("TCP connect: {}", e))?;
        tcp.set_read_timeout(Some(Duration::from_millis(500))).ok();
        tcp.set_nodelay(true).ok();
        let udp = UdpSocket::bind("0.0.0.0:0").map_err(|e| format!("UDP bind: {}", e))?;
        udp.connect(remote).map_err(|e| format!("UDP connect: {}", e))?;
        udp.set_read_timeout(Some(Duration::from_millis(500))).ok();

        *self.tcp.lock().unwrap() = Some(tcp.try_clone().map_err(|e| e.to_string())?);
        *self.udp.lock().unwrap() = Some(udp.try_clone().map_err(|e| e.to_string())?);

        let read_tcp = tcp.try_clone().map_err(|e| e.to_string())?;
        let read_udp = udp.try_clone().map_err(|e| e.to_string())?;
        let shared = self.clone_arcs();

        let s1 = shared.clone();
        let s2 = shared.clone();
        std::thread::spawn(move || Self::tcp_loop(read_tcp, s1));
        std::thread::spawn(move || Self::udp_loop(read_udp, s2));
        let s_quiet = std::env::var("MD_QUIET").is_ok();
        if !s_quiet {
            let s3 = shared.clone();
            std::thread::spawn(move || Self::maintenance_loop(s3));
        }
        let _ = quiet;

        // Wait for the RegisterUDP acknowledgement over TCP.
        let deadline = std::time::Instant::now() + cfg.connect_timeout;
        while !self.handshake_done.load(Ordering::Relaxed) {
            if std::time::Instant::now() > deadline {
                return Err("handshake timed out".into());
            }
            std::thread::sleep(Duration::from_millis(20));
            if self.stop.load(Ordering::Relaxed) { return Err("interrupted".into()); }
        }

        if std::env::var("MD_NO_CONNECT").is_ok() {
            self.connected.store(true, Ordering::Relaxed);
            self.emit("connected", format!("{}:{} (skipped ConnectPacket)", cfg.host, cfg.port));
            return Ok(());
        }
        let payload = P::build_connect_packet(
            &cfg.name, &cfg.uuid, &cfg.usid,
            &cfg.locale, &cfg.version_type, cfg.build,
            cfg.color, cfg.mobile, &cfg.mods,
        ).map_err(|e| e.to_string())?;
        self.send_tcp(ID_CONNECT, &payload)?;
        self.connected.store(true, Ordering::Relaxed);
        self.emit("connected", format!("{}:{} (ConnectPacket {}B sent)", cfg.host, cfg.port, payload.len()));
        // Server may send the world stream on the UDP channel or TCP.
        // Keep-alive starts in maintenance_loop.
        Ok(())
    }

    fn clone_arcs(&self) -> ClientArcs {
        ClientArcs {
            connected: self.connected.clone(), stop: self.stop.clone(),
            connection_id: self.connection_id.clone(), handshake_done: self.handshake_done.clone(),
            events: self.events.clone(), event_sinks: self.event_sinks.clone(), messages: self.messages.clone(),
            position: self.position.clone(), pointer: self.pointer.clone(),
            shooting: self.shooting.clone(), boosting: self.boosting.clone(),
            kick_reason: self.kick_reason.clone(), latency_ms: self.latency_ms.clone(),
            rules_json: self.rules_json.clone(), map_tags: self.map_tags.clone(),
            world_loaded: self.world_loaded.clone(),
            snapshot_id: self.snapshot_id.clone(),
            tcp: self.tcp.clone(), udp: self.udp.clone(),
            world: self.world.clone(),
            streams: self.streams.clone(),
            snapshot_pend: self.snapshot_pend.clone(),
            debug_packets: self.debug_packets.clone(),
        }
    }

    fn tcp_loop(mut sock: TcpStream, s: ClientArcs) {
        let mut frames = P::TcpFrameReader::new();
        let mut buf = [0u8; 65536];
        while !s.stop.load(Ordering::Relaxed) {
            match sock.read(&mut buf) {
                Ok(0) => { s.connected.store(false, Ordering::Relaxed); s.emit("error", format!("TCP closed (frames processed)")); break; }
                Ok(n) => {
                    if s.debug_packets.load(Ordering::Relaxed) {
                        let hex: String = buf[..n.min(64)].iter().map(|b| format!("{:02x}", b)).collect();
                        s.emit("tcp_raw", format!("{}B: {}", n, hex));
                    }
                    for frame in frames.feed(&buf[..n]) {
                        Self::handle_frame(&frame, true, &s);
                    }
                }
                Err(ref e) if e.kind() == std::io::ErrorKind::TimedOut => continue,
                Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => continue,
                Err(e) => { s.emit("error", format!("TCP: {}", e)); break; }
            }
        }
        s.connected.store(false, Ordering::Relaxed);
    }

    fn udp_loop(sock: UdpSocket, s: ClientArcs) {
        let mut buf = [0u8; 65535];
        while !s.stop.load(Ordering::Relaxed) {
            match sock.recv(&mut buf) {
                Ok(n) => Self::handle_frame(&buf[..n], false, &s),
                Err(ref e) if e.kind() == std::io::ErrorKind::TimedOut => continue,
                Err(e) => { s.emit("error", format!("UDP: {}", e)); break; }
            }
        }
    }

    fn handle_frame(body: &[u8], via_tcp: bool, s: &ClientArcs) {
        let packet = match P::decode_packet(body) {
            Ok(p) => p,
            Err(e) => { s.emit("warning", format!("decode: {} ({} bytes)", e, body.len())); return; }
        };
        if s.debug_packets.load(Ordering::Relaxed) {
            let hex: String = packet.payload.iter().take(48).map(|b| format!("{:02x}", b)).collect();
            s.emit("frame", format!("tcp={} pid={} len={} hex={}", via_tcp, packet.pid, packet.payload.len(), hex));
        }
        if packet.is_framework() {
            let fw = match P::decode_framework(&packet.payload) {
                Ok(f) => f, Err(e) => { s.emit("warning", format!("framework: {}", e)); return; }
            };
            match fw.kind {
                FW_REGISTER_TCP => {
                    if let Some(id) = fw.connection_id {
                        s.connection_id.store(id, Ordering::Relaxed);
                        s.emit("handshake", format!("RegisterTCP id={}", id));
                        let udp = s.udp.lock().unwrap().as_ref().and_then(|u| u.try_clone().ok());
                        let done = s.handshake_done.clone();
                        let stop = s.stop.clone();
                        std::thread::spawn(move || {
                            if let Some(u) = udp {
                                // Framework messages have NO length/compression
                                // header: just [0xFE][subtype][args].
                                let mut msg = vec![FRAMEWORK_MARKER];
                                msg.extend_from_slice(&P::encode_framework(
                                    &P::FrameworkMessage::register(FW_REGISTER_UDP, id)));
                                while !stop.load(Ordering::Relaxed) && !done.load(Ordering::Relaxed) {
                                    let _ = u.send(&msg);
                                    std::thread::sleep(Duration::from_millis(100));
                                }
                            }
                        });
                    }
                }
                FW_REGISTER_UDP if via_tcp => {
                    s.handshake_done.store(true, Ordering::Relaxed);
                    s.emit("handshake", "RegisterUDP acknowledged");
                }
                FW_PING => {
                    let mut reply = vec![FRAMEWORK_MARKER];
                    reply.extend_from_slice(&P::encode_framework(
                        &P::FrameworkMessage::ping(fw.ping_id.unwrap_or(0), true)));
                    if via_tcp {
                        let guarded = s.tcp.lock().unwrap().as_ref().and_then(|t| t.try_clone().ok());
                        if let Some(mut t) = guarded {
                            let _ = t.write_all(&P::tcp_frame(&reply).unwrap());
                        }
                    } else if let Some(u) = s.udp.lock().unwrap().as_ref() {
                        let _ = u.send(&reply);
                    }
                }
                _ => {}
            }
            return;
        }

        let name = packet.name();
        match name.as_str() {
            "StreamBegin" => {
                // [i32 id][i32 total][u8 type]
                if packet.payload.len() >= 9 {
                    let id = i32::from_be_bytes(packet.payload[0..4].try_into().unwrap());
                    let total = u32::from_be_bytes(packet.payload[4..8].try_into().unwrap()) as usize;
                    let kind = packet.payload[8];
                    s.streams.lock().unwrap().insert(id, StreamBuilder {
                        total, received: 0, buf: Vec::with_capacity(total.min(32 << 20)), kind,
                    });
                    s.emit("stream_begin", format!("id={} total={} kind={}", id, total, kind));
                }
            }
            "StreamChunk" => {
                // [i32 id][u16 len][bytes]
                if packet.payload.len() >= 6 {
                    let id = i32::from_be_bytes(packet.payload[0..4].try_into().unwrap());
                    let len = u16::from_be_bytes(packet.payload[4..6].try_into().unwrap()) as usize;
                    let end = 6 + len;
                    if end <= packet.payload.len() {
                        let data = &packet.payload[6..end];
                        let done = {
                            let mut streams = s.streams.lock().unwrap();
                            if let Some(sb) = streams.get_mut(&id) {
                                sb.buf.extend_from_slice(data);
                                sb.received += data.len();
                                sb.received >= sb.total
                            } else { false }
                        };
                        if done {
                            let sb = s.streams.lock().unwrap().remove(&id);
                            if let Some(sb) = sb {
                                Self::handle_stream_complete(sb, &s);
                            }
                        }
                    }
                }
            }
            "EntitySnapshotCallPacket" => {
                // [s amount][s dataLen][entity bytes...]
                {
                    let mut world = s.world.lock().unwrap();
                    match crate::world::parse_entity_snapshot(&packet.payload, &mut world) {
                        Ok(n) => { if n > 0 { s.emit("entities", format!("{} entities", n)); } }
                        Err(e) => { s.emit("entity_err", format!("{} ({} bytes)", e.0, packet.payload.len())); }
                    }
                    if std::env::var("MD_DUMP_ES").is_ok() {
                        let _ = std::fs::write("/tmp/es.bin", &packet.payload);
                    }
                }
            }
            "BlockSnapshotCallPacket" => {
                if let Ok(buildings) = crate::world::parse_block_snapshot_all(&packet.payload) {
                    let mut pending = s.snapshot_pend.lock().unwrap();
                    let unmatched: Vec<_> = buildings.into_iter().filter(|b| {
                        if let Some(tx) = pending.remove(&b.pos) {
                            let _ = tx.send(b.clone());
                            false
                        } else {
                            // Also update the live world state with fresh item counts.
                            if let Some(existing) = s.world.lock().unwrap().buildings.iter_mut().find(|e| e.pos == b.pos) {
                                existing.items = b.items.clone();
                                existing.items_total = b.items_total;
                            }
                            true
                        }
                    }).collect();
                    drop(pending);
                    for b in unmatched {
                        s.emit("block_snapshot", format!("pos={} items={}", b.pos, b.items_total));
                    }
                }
            }
            "SendMessageCallPacket" | "SendMessageCallPacket2" => {
                if let Some(text) = P::decode_chat(&packet.payload) {
                    s.emit("chat", &text);
                    let mut m = s.messages.lock().unwrap();
                    m.push(text);
                    if m.len() > 200 { m.remove(0); }
                }
            }
            "KickCallPacket" | "KickCallPacket2" => {
                let reason = P::decode_kick(&packet.payload);
                *s.kick_reason.lock().unwrap() = Some(reason.clone());
                s.connected.store(false, Ordering::Relaxed);
                s.emit("kicked", reason);
            }
            "PingResponseCallPacket" => {
                if let Some(t) = P::decode_ping_response(&packet.payload) {
                    *s.latency_ms.lock().unwrap() = Some((now_ms() - t).max(0) / 2);
                }
            }
            "StateSnapshotCallPacket" => {
                // Periodic team/state snapshot — NOT the initial world load.
                // World load is completed by handle_stream_complete().
                s.emit("state_snapshot", format!("{} bytes", packet.payload.len()));
            }
            "WorldDataBeginCallPacket" => { s.world_loaded.store(false, Ordering::Relaxed); }
            _ => { s.emit("packet", format!("{} ({} bytes)", name, packet.payload.len())); }
        }
    }

    /// Handle a fully reassembled stream (world data / assets).
    fn handle_stream_complete(sb: StreamBuilder, s: &ClientArcs) {
        if sb.kind == 2 {
            // WorldStream: zlib deflate -> NetworkIO.writeWorld
            match crate::world::zlib_decompress(&sb.buf) {
                Ok(raw) => {
                    match crate::world::parse_world_stream(&raw) {
                    Ok(ws) => {
                        let (w, h) = (ws.state.width, ws.state.height);
                        let units = ws.state.units.len();
                        let players = ws.state.players.len();
                        let blds = ws.state.buildings.len();
                        let tiles = ws.state.tiles.len();
                        let rules_len = ws.rules_json.len();
                        {
                            let mut world = s.world.lock().unwrap();
                            *world = ws.state;
                            *s.rules_json.lock().unwrap() = ws.rules_json;
                            *s.map_tags.lock().unwrap() = ws.tags;
                        }
                        s.world_loaded.store(true, Ordering::Relaxed);
                        s.emit("world_loaded", format!(
                            "{}x{} tiles={} units={} players={} buildings={} rules={}",
                            w, h, tiles, units, players, blds, rules_len));
                        // Reply connect confirm (client does this after loadWorld)
                        let _ = Self::send_static(ID_CONNECT_CONFIRM, &[], s, true);
                    }
                    Err(e) => s.emit("error", format!("world parse: {} (raw {} bytes)", e.0, raw.len())),
                    }
                }
                Err(e) => s.emit("error", format!("world zlib: {} ({} bytes)", e.0, sb.buf.len())),
            }
        } else {
            s.emit("stream_done", format!("kind={} bytes={}", sb.kind, sb.buf.len()));
        }
    }

    /// Wait for a BlockSnapshot reply for the given building pos.
    fn wait_block_snapshot(s: &ClientArcs, pos: i32, timeout: std::time::Duration)
        -> Option<crate::world::WorldBuilding>
    {
        let (tx, rx) = std::sync::mpsc::channel();
        s.snapshot_pend.lock().unwrap().insert(pos, tx);
        match rx.recv_timeout(timeout) {
            Ok(b) => Some(b),
            Err(_) => {
                s.snapshot_pend.lock().unwrap().remove(&pos);
                None
            }
        }
    }

    fn maintenance_loop(s: ClientArcs) {
        let mut last_snapshot = std::time::Instant::now();
        let mut last_keepalive = std::time::Instant::now();
        while !s.stop.load(Ordering::Relaxed) {
            if s.connected.load(Ordering::Relaxed) {
                if last_snapshot.elapsed() >= Duration::from_millis(66) {
                    last_snapshot = std::time::Instant::now();
                    let (x, y) = *s.position.lock().unwrap();
                    let (px, py) = *s.pointer.lock().unwrap();
                    let sid = s.snapshot_id.fetch_add(1, Ordering::Relaxed);
                    let (pid, payload) = P::build_unit_control(
                        sid, x, y, px, py, 0.0, 0.0, 0.0, 0.0,
                        s.shooting.load(Ordering::Relaxed), s.boosting.load(Ordering::Relaxed), &[]);
                    let _ = Self::send_static(pid, &payload, &s, false);
                }
                if last_keepalive.elapsed() >= Duration::from_secs(2) {
                    last_keepalive = std::time::Instant::now();
                    let ka = P::encode_framework(&P::FrameworkMessage::new(FW_KEEPALIVE));
                    let _ = Self::send_static(FRAMEWORK_MARKER, &ka, &s, true);
                    let _ = Self::send_static(FRAMEWORK_MARKER, &ka, &s, false);
                }
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn send_static(pid: u8, payload: &[u8], s: &ClientArcs, reliable: bool) -> Result<(), String> {
        if pid == FRAMEWORK_MARKER {
            let body = [FRAMEWORK_MARKER].iter().chain(payload.iter()).copied().collect::<Vec<_>>();
            if reliable {
                let mut t = s.tcp.lock().unwrap();
                if let Some(sock) = t.as_mut() {
                    let frame = P::tcp_frame(&body).map_err(|e| e.0)?;
                    sock.write_all(&frame).map_err(|e| e.to_string())?;
                }
            } else if let Some(u) = s.udp.lock().unwrap().as_ref() {
                let _ = u.send(&body);
            }
            return Ok(());
        }
        let body = P::encode_packet(pid, payload).map_err(|e| e.0)?;
        if reliable {
            let mut t = s.tcp.lock().unwrap();
            if let Some(sock) = t.as_mut() {
                let frame = P::tcp_frame(&body).map_err(|e| e.0)?;
                sock.write_all(&frame).map_err(|e| e.to_string())?;
            }
        } else if let Some(u) = s.udp.lock().unwrap().as_ref() {
            let _ = u.send(&body);
        }
        Ok(())
    }

    fn send_tcp(&self, pid: u8, payload: &[u8]) -> Result<(), String> {
        let mut t = self.tcp.lock().unwrap();
        let sock = t.as_mut().ok_or("not connected")?;
        let body = P::encode_packet(pid, payload).map_err(|e| e.0)?;
        let frame = P::tcp_frame(&body).map_err(|e| e.0)?;
        sock.write_all(&frame).map_err(|e| e.to_string())
    }

    pub fn send_chat(&self, message: &str) -> bool {
        if !self.is_connected() || message.is_empty() || message.len() > 1000 { return false; }
        self.send_tcp(ID_SEND_CHAT, &P::build_chat_packet(message)).is_ok()
    }

    pub fn move_to(&self, x: f32, y: f32) -> bool {
        *self.position.lock().unwrap() = (x, y);
        self.emit("move", format!("{:.2},{:.2}", x, y));
        true
    }

    pub fn set_shooting(&self, enabled: bool, x: f32, y: f32) -> bool {
        self.shooting.store(enabled, Ordering::Relaxed);
        if x != 0.0 || y != 0.0 { *self.pointer.lock().unwrap() = (x, y); }
        true
    }

    pub fn build(&self, x: i32, y: i32, rot: i32, block: i16, config: i32) -> bool {
        let sid = self.snapshot_id.fetch_add(1, Ordering::Relaxed);
        let (pid, payload) = P::build_unit_control(sid, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0,
            0.0, 0.0, false, false, &[(x, y, rot, block, config)]);
        let arcs = self.clone_arcs();
        Self::send_static(pid, &payload, &arcs, false).is_ok()
    }

    pub fn custom_packet(&self, kind: &str, contents: &str, reliable: bool) -> bool {
        let (pid, payload) = P::build_client_packet(kind, contents, reliable);
        let arcs = self.clone_arcs();
        Self::send_static(pid, &payload, &arcs, reliable).is_ok()
    }

    /// Measure round-trip latency by sending a PingCallPacket and waiting for
    /// the server's PingResponseCallPacket (which updates `latency_ms`).
    pub fn ping(&self) -> Option<i64> {
        if !self.is_connected() { return None; }
        // Clear the stale value so we can detect a fresh reply.
        *self.latency_ms.lock().unwrap() = None;
        if self.send_tcp(ID_PING, &P::build_ping(now_ms())).is_err() {
            return None;
        }
        // Wait up to 2s for the reply to populate latency_ms.
        let deadline = now_ms() + 2000;
        while now_ms() < deadline {
            if let Some(ms) = *self.latency_ms.lock().unwrap() {
                return Some(ms);
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        None
    }

    pub fn connect_confirm(&self) -> bool {
        self.send_tcp(ID_CONNECT_CONFIRM, &[]).is_ok()
    }

    pub fn disconnect(&self) {
        self.stop.store(true, Ordering::Relaxed);
        self.connected.store(false, Ordering::Relaxed);
        *self.tcp.lock().unwrap() = None;
        *self.udp.lock().unwrap() = None;
        self.emit("disconnected", "");
    }

    pub fn messages(&self) -> Vec<String> { self.messages.lock().unwrap().clone() }
    pub fn kick_reason(&self) -> Option<String> { self.kick_reason.lock().unwrap().clone() }

    // -------------------------------------------------------------------
    // World state + entity snapshots
    // -------------------------------------------------------------------

    /// Request and wait for a full building state snapshot.
    pub fn query_block(&self, pos: i32, timeout_ms: u64) -> Option<crate::world::WorldBuilding> {
        if !self.is_connected() { return None; }
        let (tx, rx) = std::sync::mpsc::channel();
        self.snapshot_pend.lock().unwrap().insert(pos, tx);
        let requested = self.request_block_snapshot(pos);
        let fresh = if requested {
            match rx.recv_timeout(std::time::Duration::from_millis(timeout_ms)) {
                Ok(b) => Some(b),
                Err(_) => None,
            }
        } else { None };
        // Always drop the pending entry, whether or not a reply arrived.
        self.snapshot_pend.lock().unwrap().remove(&pos);
        if fresh.is_some() { return fresh; }
        // Fallback: the server only answers BlockSnapshot for buildings on the
        // player's own team. For other teams (or when the request is dropped)
        // return the last known state from the parsed world stream instead.
        self.world.lock().unwrap().buildings.iter().find(|b| b.pos == pos).cloned()
    }

    /// Parsed world state (from the world stream + live entity snapshots).
    pub fn world(&self) -> std::sync::MutexGuard<'_, crate::world::WorldState> {
        self.world.lock().unwrap()
    }

    pub fn world_loaded(&self) -> bool { self.world_loaded.load(Ordering::Relaxed) }
    pub fn set_debug_packets(&self, on: bool) { self.debug_packets.store(on, Ordering::Relaxed) }

    /// Request a full building snapshot (items, liquids, power) from the server.
    pub fn request_block_snapshot(&self, pos: i32) -> bool {
        if !self.is_connected() { return false; }
        let (pid, payload) = P::build_request_block_snapshot(pos);
        self.send_tcp(pid, &payload).is_ok()
    }

    /// Take items from a building (usually the core) into the player's unit.
    pub fn request_item(&self, build_pos: i32, item_id: i16, amount: i32) -> bool {
        if !self.is_connected() { return false; }
        let (pid, payload) = P::build_request_item(build_pos, item_id, amount);
        self.send_tcp(pid, &payload).is_ok()
    }

    /// Take items from a building into a specific unit.
    pub fn take_items(&self, build_pos: i32, item_id: i16, amount: i32, to_unit: i32) -> bool {
        if !self.is_connected() { return false; }
        let (pid, payload) = P::build_take_items(build_pos, item_id, amount, to_unit);
        self.send_tcp(pid, &payload).is_ok()
    }

    /// Drop the unit's carried item stack at an angle (official reliable=1/TCP).
    pub fn drop_item(&self, angle: f32) -> bool {
        if !self.is_connected() { return false; }
        let (pid, payload) = P::build_drop_item(angle);
        self.send_tcp(pid, &payload).is_ok()
    }

    /// Place a carried item onto a unit/building at world coordinates.
    pub fn transfer_item_to_unit(&self, item_id: i16, x: f32, y: f32, entity_id: i32) -> bool {
        if !self.is_connected() { return false; }
        let (pid, payload) = P::build_transfer_item_to_unit(item_id, x, y, entity_id);
        self.send_tcp(pid, &payload).is_ok()
    }

    /// Confirm pickup of a building into a payload unit.
    pub fn picked_build_payload(&self, unit_id: i32, build_pos: i32, on_ground: bool) -> bool {
        if !self.is_connected() { return false; }
        let (pid, payload) = P::build_picked_build_payload(unit_id, build_pos, on_ground);
        self.send_tcp(pid, &payload).is_ok()
    }

    /// Confirm pickup of a unit into a payload unit.
    pub fn picked_unit_payload(&self, carrier_id: i32, target_id: i32) -> bool {
        if !self.is_connected() { return false; }
        let (pid, payload) = P::build_picked_unit_payload(carrier_id, target_id);
        self.send_tcp(pid, &payload).is_ok()
    }

    /// Possess (attach to) a unit by id.
    pub fn possess_unit(&self, unit_id: i32) -> bool {
        if !self.is_connected() { return false; }
        let (pid, payload) = P::build_unit_control_select(unit_id);
        self.send_tcp(pid, &payload).is_ok()
    }

    /// Release possession of the current unit.
    pub fn release_unit(&self) -> bool {
        if !self.is_connected() { return false; }
        let (pid, payload) = P::build_unit_control_clear();
        self.send_tcp(pid, &payload).is_ok()
    }

    /// Select a building to control (command center / unit factory output).
    pub fn select_building(&self, unit_id: i32, build_pos: i32) -> bool {
        if !self.is_connected() { return false; }
        let (pid, payload) = P::build_building_control_select(unit_id, build_pos);
        self.send_tcp(pid, &payload).is_ok()
    }

    /// Command a set of units to move/attack. Unit ids must belong to our team.
    pub fn command_units(
        &self,
        unit_ids: &[i32],
        build_target: Option<i32>,
        unit_target: Option<i32>,
        pos_target: Option<(f32, f32)>,
        queue_command: bool,
        final_batch: bool,
    ) -> bool {
        if !self.is_connected() || unit_ids.is_empty() { return false; }
        let (pid, payload) = P::build_command_units(
            unit_ids, build_target, unit_target, pos_target, queue_command, final_batch);
        self.send_tcp(pid, &payload).is_ok()
    }

    /// Set the command mode for units. Ids (UnitCommand order):
    /// 0=move 1=repair 2=rebuild 3=assist 4=mine 5=enterPayload 6=loadUnits
    /// 7=loadBlocks 8=unloadPayload 9=loopPayload
    pub fn set_unit_command(&self, unit_ids: &[i32], command_id: i8) -> bool {
        if !self.is_connected() || unit_ids.is_empty() { return false; }
        let (pid, payload) = P::build_set_unit_command(unit_ids, command_id);
        self.send_tcp(pid, &payload).is_ok()
    }

    /// Order units to autonomously mine ore. Build-160 UnitCommand ids:
    /// 0=move 1=repair 2=rebuild 3=assist 4=mine 5=enterPayload
    /// 6=loadUnits 7=loadBlocks 8=unloadPayload 9=loopPayload.
    /// When `target` is given the units focus on that ore patch; otherwise
    /// the MiningAI picks nearby ore automatically.
    pub fn mine_units(&self, unit_ids: &[i32], target: Option<(f32, f32)>) -> bool {
        if !self.is_connected() || unit_ids.is_empty() { return false; }
        // Issue the mine command (id 4).
        let cmd_ok = self.set_unit_command(unit_ids, 4);
        // If a specific ore patch was given, command the units to move there
        // so the mining AI has an explicit target area.
        if let Some((x, y)) = target {
            let move_ok = self.command_units(unit_ids, None, None, Some((x, y)), false, false);
            cmd_ok && move_ok
        } else {
            cmd_ok
        }
    }

    /// All unit ids on the local player's team, including the possessed unit.
    pub fn player_team_unit_ids(&self) -> Vec<i32> {
        let w = self.world();
        let my_team = w.players.first().map(|p| p.team);
        let mut ids: Vec<i32> = w.units.iter()
            .filter(|u| my_team.map_or(true, |t| u.team == t))
            .map(|u| u.id).collect();
        if let Some(p) = w.players.first() {
            if p.unit_id > 0 && !ids.contains(&p.unit_id) { ids.push(p.unit_id); }
        }
        ids
    }

    /// Set combat stance for units. Ids (UnitStance order):
    /// 0=stop 1=holdFire 2=pursueTarget 3=patrol 4=ram 5=boost
    /// 6=holdPosition 7=mineAuto
    pub fn set_unit_stance(&self, unit_ids: &[i32], stance_id: u8, enable: bool) -> bool {
        if !self.is_connected() || unit_ids.is_empty() { return false; }
        let (pid, payload) = P::build_set_unit_stance(unit_ids, stance_id, enable);
        self.send_tcp(pid, &payload).is_ok()
    }

    /// Pick up a building with a payload-capable unit.
    pub fn pickup_building(&self, build_pos: i32) -> bool {
        if !self.is_connected() { return false; }
        let (pid, payload) = P::build_request_build_payload(build_pos);
        self.send_tcp(pid, &payload).is_ok()
    }

    /// Pick up a unit with a payload-capable unit.
    pub fn pickup_unit(&self, unit_target: i32) -> bool {
        if !self.is_connected() { return false; }
        let (pid, payload) = P::build_request_unit_payload(unit_target);
        self.send_tcp(pid, &payload).is_ok()
    }

    /// Drop the carried payload at world coordinates.
    pub fn drop_payload(&self, x: f32, y: f32) -> bool {
        if !self.is_connected() { return false; }
        let (pid, payload) = P::build_request_drop_payload(x, y);
        self.send_tcp(pid, &payload).is_ok()
    }

    /// Tap a tile (interact).
    pub fn tap_tile(&self, pos: i32) -> bool {
        if !self.is_connected() { return false; }
        let (pid, payload) = P::build_tile_tap(pos);
        self.send_tcp(pid, &payload).is_ok()
    }

    /// Configure a building with a typed value.
    pub fn configure_building(&self, build_pos: i32, value: &P::ConfigValue) -> bool {
        if !self.is_connected() { return false; }
        let (pid, payload) = P::build_tile_config(build_pos, value);
        self.send_tcp(pid, &payload).is_ok()
    }

    /// Remove a block from the local build queue.
    pub fn remove_queue_block(&self, x: i32, y: i32, breaking: bool) -> bool {
        if !self.is_connected() { return false; }
        let (pid, payload) = P::build_remove_queue_block(x, y, breaking);
        self.send_tcp(pid, &payload).is_ok()
    }

    /// Send camera position (some servers need it to keep snapshots flowing).
    pub fn set_camera(&self, x: f32, y: f32) -> bool {
        if !self.is_connected() { return false; }
        let (pid, payload) = P::build_set_camera(x, y);
        let arcs = self.clone_arcs();
        Self::send_static(pid, &payload, &arcs, false).is_ok()
    }
}

#[derive(Clone)]
struct ClientArcs {
    connected: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    connection_id: Arc<AtomicI32>,
    handshake_done: Arc<AtomicBool>,
    events: Arc<Mutex<Vec<Event>>>,
    /// Additional event sinks registered by plugins (id + channel).
    event_sinks: Arc<Mutex<Vec<EventSink>>>,
    messages: Arc<Mutex<Vec<String>>>,
    position: Arc<Mutex<(f32, f32)>>,
    pointer: Arc<Mutex<(f32, f32)>>,
    shooting: Arc<AtomicBool>,
    boosting: Arc<AtomicBool>,
    kick_reason: Arc<Mutex<Option<String>>>,
    latency_ms: Arc<Mutex<Option<i64>>>,
    /// Server map rules JSON + tags parsed from the world stream.
    rules_json: Arc<Mutex<String>>,
    map_tags: Arc<Mutex<Vec<(String, String)>>>,
    world_loaded: Arc<AtomicBool>,
    snapshot_id: Arc<AtomicI32>,
    tcp: Arc<Mutex<Option<TcpStream>>>,
    udp: Arc<Mutex<Option<UdpSocket>>>,
    world: Arc<Mutex<crate::world::WorldState>>,
    streams: Arc<Mutex<std::collections::HashMap<i32, StreamBuilder>>>,
    snapshot_pend: Arc<Mutex<std::collections::HashMap<i32, std::sync::mpsc::Sender<crate::world::WorldBuilding>>>>,
    debug_packets: Arc<AtomicBool>,
}

/// Ongoing streamed packet reassembly (StreamBegin/StreamChunk).
struct StreamBuilder {
    total: usize,
    received: usize,
    buf: Vec<u8>,
    kind: u8,
}

impl ClientArcs {
    fn emit(&self, kind: &str, data: impl Into<String>) {
        let ev = Event::new(kind, data);
        Client::fanout(&self.event_sinks, &ev);
        let mut q = self.events.lock().unwrap();
        q.push(ev);
        if q.len() > 4000 { q.remove(0); }
    }
}
