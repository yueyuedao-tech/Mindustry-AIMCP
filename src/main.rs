//! Headless Mindustry client + MCP stdio server (Rust, zero dependencies).
//!
//! Usage:
//!   mindustry-mcp --host 127.0.0.1 --port 6567 --name MCPBot
//!   mindustry-mcp --config config.json
//!
//! The process speaks MCP JSON-RPC 2.0 over stdio: spawn it from any MCP host.

// The protocol layer intentionally retains helper encoders/decoders that are
// not yet wired to an MCP tool (e.g. tile tap, picked-payload builders) so the
// full build-160 wire format stays documented and reusable.
#![allow(dead_code)]

mod client;
mod world;
mod mcp;
mod packet_ids;
mod protocol;
mod plugin;
mod ext;
mod png;
mod map_render;
mod server_info;

use client::{Client, Config};
use std::env;
use std::sync::Arc;

fn main() {
    let args: Vec<String> = env::args().collect();
    let mut host = "127.0.0.1".to_string();
    let mut port: u16 = 6567;
    let mut name = "MCPBot".to_string();
    let mut host_cli = false;
    let mut port_cli = false;
    let mut name_cli = false;
    let mut config_path: Option<String> = None;
    let mut uuid_cli: Option<String> = None;
    let mut usid_cli: Option<String> = None;
    let mut bot_mode = false;
    let mut chat: Vec<String> = vec![];
    let mut plugin_paths: Vec<String> = vec![];
    let mut plugin_dirs: Vec<String> = vec![];
    let mut no_plugins = false;

    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--host" if i + 1 < args.len() => { host = args[i + 1].clone(); host_cli = true; i += 2; }
            "--port" if i + 1 < args.len() => { port = args[i + 1].parse().unwrap_or(6567); port_cli = true; i += 2; }
            "--name" if i + 1 < args.len() => { name = args[i + 1].clone(); name_cli = true; i += 2; }
            "--config" if i + 1 < args.len() => { config_path = Some(args[i + 1].clone()); i += 2; }
            "--uuid" if i + 1 < args.len() => { uuid_cli = Some(args[i + 1].clone()); i += 2; }
            "--usid" if i + 1 < args.len() => { usid_cli = Some(args[i + 1].clone()); i += 2; }
            "--bot" => { bot_mode = true; i += 1; }
            "--chat" if i + 1 < args.len() => { chat.push(args[i + 1].clone()); i += 2; }
            "--plugin" if i + 1 < args.len() => { plugin_paths.push(args[i + 1].clone()); i += 2; }
            "--plugin-dir" if i + 1 < args.len() => { plugin_dirs.push(args[i + 1].clone()); i += 2; }
            "--no-plugins" => { no_plugins = true; i += 1; }
            "--help" => {
                println!("Usage: mindustry-mcp [--host H] [--port P] [--name N] [--uuid U] [--usid S] [--config F] [--bot] [--chat MSG]");
                println!("       [--plugin PATH] [--plugin-dir DIR] [--no-plugins]");
                return;
            }
            _ => { i += 1; }
        }
    }

    // Config values with CLI defaults; every field can be overridden by config.json.
    let mut locale = "zh_CN".to_string();
    let mut uuid_override: Option<String> = None;
    let mut usid_override: Option<String> = None;
    let mut version_type_override: Option<String> = None;
    let mut color: i32 = -1;
    let mut mobile: bool = false;
    let mut build: i32 = packet_ids::GAME_BUILD;
    let mut mods: Vec<String> = vec![];

    if let Some(path) = &config_path {
        match std::fs::read_to_string(path) {
            Ok(text) => {
                if !host_cli { if let Ok(v) = protocol_json_get(&text, "host") { host = v; } }
                if !name_cli { if let Ok(v) = protocol_json_get(&text, "name") { name = v; } }
                if !port_cli { if let Ok(v) = protocol_json_get(&text, "port") { port = v.parse().unwrap_or(port); } }
                if let Ok(v) = protocol_json_get(&text, "locale") { locale = v; }
                if let Ok(v) = protocol_json_get(&text, "uuid") {
                    if !v.trim().is_empty() { uuid_override = Some(v); }
                }
                if let Ok(v) = protocol_json_get(&text, "usid") {
                    if !v.trim().is_empty() { usid_override = Some(v); }
                }
                if let Ok(v) = protocol_json_get(&text, "version_type") { version_type_override = Some(v); }
                if let Ok(v) = protocol_json_get(&text, "build") { build = v.parse().unwrap_or(build); }
                if let Ok(v) = protocol_json_get(&text, "color") { color = v.parse().unwrap_or(color); }
                if let Ok(v) = protocol_json_get_bool(&text, "mobile") { mobile = v; }
                mods = protocol_json_get_array(&text, "mods");
                // Plugin config: "plugins" (array of paths/manifests) and
                // "plugin_dir" (string) / "plugin_dirs" (array of dirs).
                plugin_paths.extend(protocol_json_get_array(&text, "plugins"));
                if let Ok(v) = protocol_json_get(&text, "plugin_dir") {
                    if !v.trim().is_empty() { plugin_dirs.push(v); }
                }
                plugin_dirs.extend(protocol_json_get_array(&text, "plugin_dirs"));
            }
            Err(e) => eprintln!("[config] cannot read {}: {}", path, e),
        }
    }

    let config = Config::new(&host, port, &name);
    // Apply identity overrides from config.json (CLI values remain defaults).
    // CLI flags take precedence over config.json.
    if let Some(v) = uuid_cli { uuid_override = Some(v); }
    if let Some(v) = usid_cli { usid_override = Some(v); }

    let config = {
        let mut c = config;
        c.locale = locale;
        c.build = build;
        c.color = color;
        c.mobile = mobile;
        c.mods = mods;
        if let Some(v) = version_type_override { c.version_type = v; }
        if let Some(v) = uuid_override {
            match client::uuid_from_string(&v) {
                Some(u) => c.uuid = u,
                None => eprintln!("[config] empty uuid ignored"),
            }
        }
        if let Some(v) = usid_override {
            // usid is a short base64 string; accept it verbatim if non-empty.
            if !v.trim().is_empty() { c.usid = v.trim().to_string(); }
        }
        c
    };
    let client = Arc::new(Client::new(config.clone()));

    if std::env::var("MD_DUMP_FRAME").is_ok() {
        let payload = protocol::build_connect_packet(
            &name, &config.uuid, &config.usid,
            &config.locale, &config.version_type, config.build,
            config.color, config.mobile, &config.mods,
        ).unwrap();
        let pid = packet_ids::packet_id("ConnectPacket").unwrap();
        let mut body = vec![pid];
        body.extend_from_slice(&(payload.len() as u16).to_be_bytes());
        body.push(0);
        body.extend_from_slice(&payload);
        let mut frame = (body.len() as u16).to_be_bytes().to_vec();
        frame.extend_from_slice(&body);
        let hex: Vec<String> = frame.iter().map(|b| format!("{:02x}", b)).collect();
        println!("{}", hex.concat());
        return;
    }

    if std::env::var("MD_DUMP_CONNECT").is_ok() {
        let payload = protocol::build_connect_packet(
            &name, &config.uuid, &config.usid,
            &config.locale, &config.version_type, config.build,
            config.color, config.mobile, &config.mods,
        ).unwrap();
        let hex: Vec<String> = payload.iter().map(|b| format!("{:02x}", b)).collect();
        println!("{}", hex.concat());
        return;
    }

    if bot_mode {
        eprintln!("Connecting to {}:{} as {} ...", host, port, name);
        let debug_packets = std::env::var("MD_DEBUG_PACKETS").is_ok();
        if debug_packets {
            client.set_debug_packets(true);
        }
        if let Err(e) = client.connect() {
            eprintln!("Connection failed: {}", e);
            std::process::exit(1);
        }
        eprintln!("{}", client.status());

        // Chat must wait until the world is loaded and the player has spawned;
        // sending it right after connect() gets silently dropped by the server.
        let pending_chat = chat.clone();
        let mut chat_sent = false;
        let mut waited_ms: u64 = 0;
        let mut spawned = false;
        // Grace period after world load before the player is considered ready.
        let spawn_ms: u64 = std::env::var("MD_SPAWN_DELAY_MS")
            .ok().and_then(|v| v.parse().ok()).unwrap_or(1500);

        loop {
            std::thread::sleep(std::time::Duration::from_millis(50));
            waited_ms += 50;

            // Drain ALL queued events (queue is FIFO; draining a few per tick
            // lets a busy server push key events out of the ring buffer).
            for ev in client.drain_events(usize::MAX) {
                // Keep the console readable: noise packets are opt-in.
                let noisy = matches!(ev.kind.as_str(), "frame" | "packet" | "tcp_raw");
                if noisy && !debug_packets { continue; }
                eprintln!("[event] {} {}", ev.kind, ev.data);
            }

            if !spawned && client.world_loaded() {
                spawned = true;
                eprintln!("[bot] world loaded after {}ms (waiting for player registration)", waited_ms);
            }

            // After ConnectConfirm the server still has to register the player;
            // chatting before that is silently dropped. A short grace period is
            // enough on both local and public servers.
            let ready = spawned && waited_ms >= spawn_ms;
            if ready && !chat_sent {
                for msg in &pending_chat {
                    let ok = client.send_chat(msg);
                    eprintln!("[bot] chat {} -> {}", if ok { "sent" } else { "failed" }, msg);
                }
                chat_sent = true;
            }

            if waited_ms >= 30_000 {
                eprintln!("[bot] reached 30s limit, exiting");
                break;
            }
            if !client.is_connected() { break; }
        }
    } else {
        // Load external process plugins (unless disabled) and attach to MCP.
        let plugins = if no_plugins {
            None
        } else if plugin_paths.is_empty() && plugin_dirs.is_empty() {
            None
        } else {
            let host = plugin::PluginHost::new(client.clone());
            host.load(&plugin_paths, &plugin_dirs);
            Some(host)
        };
        // Native Rust extensions: the map renderer is always available. It
        // reads world state in-process (no Python, no NDJSON round-trip).
        let mut native = ext::NativeHost::new(client.clone());
        native.register(Arc::new(map_render::MapRenderer::new()));
        native.register(Arc::new(server_info::ServerInfo::new()));
        let native = Arc::new(native);
        native.start_timer();

        let plugin_host = plugins.clone();
        let mut server = mcp::McpServer::new(client);
        server.attach_native(native);
        if let Some(p) = plugins { server.attach_plugins(p); }
        server.run();
        // stdin closed (MCP host exited): tell external plugins to shut down cleanly.
        if let Some(h) = plugin_host { h.shutdown(); }
    }
}

/// Read a boolean field from a flat JSON object.
fn protocol_json_get_bool(json: &str, key: &str) -> Result<bool, String> {
    let needle = format!("\"{}\"", key);
    let pos = json.find(&needle).ok_or("key not found")?;
    let rest = &json[pos + needle.len()..];
    let colon = rest.find(':').ok_or("colon not found")?;
    let rest = rest[colon + 1..].trim_start();
    if rest.starts_with("true") { Ok(true) }
    else if rest.starts_with("false") { Ok(false) }
    else { Err("not a boolean".into()) }
}

/// Read a string-array field from a flat JSON object (`[]` or `["a","b"]`).
fn protocol_json_get_array(json: &str, key: &str) -> Vec<String> {
    let needle = format!("\"{}\"", key);
    let pos = match json.find(&needle) { Some(p) => p, None => return vec![] };
    let rest = &json[pos + needle.len()..];
    let colon = match rest.find(':') { Some(c) => c, None => return vec![] };
    let rest = rest[colon + 1..].trim_start();
    if !rest.starts_with('[') { return vec![]; }
    let end = match rest.find(']') { Some(e) => e, None => return vec![] };
    let inner = &rest[1..end];
    let mut out = vec![];
    let mut remaining = inner;
    while let Some(q) = remaining.find('"') {
        remaining = &remaining[q + 1..];
        if let Some(end_q) = remaining.find('"') {
            out.push(remaining[..end_q].to_string());
            remaining = &remaining[end_q + 1..];
        } else { break; }
    }
    out
}

fn protocol_json_get(json: &str, key: &str) -> Result<String, String> {
    let needle = format!("\"{}\"", key);
    let pos = json.find(&needle).ok_or("key not found")?;
    let rest = &json[pos + needle.len()..];
    let colon = rest.find(':').ok_or("colon not found")?;
    let rest = rest[colon + 1..].trim_start();
    if let Some(stripped) = rest.strip_prefix('"') {
        let end = stripped.find('"').ok_or("unterminated string")?;
        Ok(stripped[..end].to_string())
    } else {
        let end = rest.find(|c: char| !c.is_ascii_digit()).unwrap_or(rest.len());
        Ok(rest[..end].to_string())
    }
}
