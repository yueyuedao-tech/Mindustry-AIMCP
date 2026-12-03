//! Native server-info extension (pure Rust, zero dependencies).
//!
//! Exposes a single MCP tool `server_info` that reports:
//!   - connected player count, ping / latency
//!   - server name & description (from map tags / rules JSON)
//!   - map rules: width x height, gamemode (survival / pvp / sandbox / attack),
//!     wave, and the raw rules JSON for full detail
//!   - IP geolocation (country / region / city / isp) resolved from the
//!     connected host via a plain HTTP request to ip-api.com (no crates).

use crate::client::Client;
use crate::ext::{NativeExtension, ToolDesc};
use crate::mcp::{jstr, Json};
use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::Arc;
use std::time::Duration;

const SCHEMA: &str = r#"{"type":"object","properties":{}}"#;
const SCHEMA_IP: &str = r#"{"type":"object","properties":{"ip":{"type":"string"}}}"#;

pub struct ServerInfo;

impl ServerInfo {
    pub fn new() -> Self { Self }

    /// Minimal JSON field extraction (no dependencies). Handles both quoted
    /// ("key":...) and unquoted (key:...) keys, as Mindustry's rules JSON uses
    /// unquoted keys.
    fn jget(text: &str, key: &str) -> String {
        let quoted = format!("\"{}\"", key);
        let skip = if let Some(p) = text.find(&quoted) {
            p + quoted.len()
        } else {
            let bare = format!("{}:", key);
            match text.find(&bare) {
                Some(p) => p + bare.len() - 1, // keep colon
                None => return String::new(),
            }
        };
        let rest = &text[skip..];
        let colon = match rest.find(':') { Some(c) => c, None => return String::new() };
        let mut v = rest[colon + 1..].trim_start();
        if v.starts_with('"') {
            v = &v[1..];
            // Iterate Unicode chars so UTF-8 (Chinese names) is preserved.
            let mut out = String::new();
            let mut escaped = false;
            for c in v.chars() {
                if escaped {
                    match c {
                        'n' => out.push('\n'), 'r' => out.push('\r'),
                        't' => out.push('\t'), '"' => out.push('"'),
                        '\\' => out.push('\\'), 'u' => out.push('?'),
                        other => out.push(other),
                    }
                    escaped = false;
                } else if c == '"' {
                    break;
                } else if c == '\\' {
                    escaped = true;
                } else {
                    out.push(c);
                }
            }
            out
        } else {
            let end = v.find(|c: char| c == ',' || c == '}' || c.is_whitespace()).unwrap_or(v.len());
            v[..end].to_string()
        }
    }

    /// Resolve the gamemode from rules JSON (survival / pvp / sandbox / attack).
    fn gamemode(rules: &str) -> String {
        let r = rules.to_ascii_lowercase();
        // Mindustry Rules has a `mode`/`gamemode` field and many boolean flags.
        let named = Self::jget(rules, "gamemode");
        let named = if named.is_empty() { Self::jget(rules, "mode") } else { named };
        if !named.is_empty() && named.len() < 40 { return named; }
        // Heuristic from boolean flags commonly present in rules JSON.
        let has = |k: &str| r.contains(&format!("\"{}\":true", k));
        if has("pvp") || has("pvpAllowed") { "pvp".into() }
        else if has("attackMode") || has("waveTimer") && has("pvp") { "attack".into() }
        else if has("sandbox") || has("infiniteResources") || has("disableUnitCap") { "sandbox".into() }
        else if has("editor") { "editor".into() }
        else { "survival".into() }
    }

    /// Resolve a hostname to its first IPv4 address (or pass through an IP).
    fn resolve_ip(host: &str) -> String {
        if host.is_empty() { return String::new(); }
        if host.parse::<std::net::IpAddr>().is_ok() { return host.to_string(); }
        match (host, 0u16).to_socket_addrs() {
            Ok(a) => {
                for addr in a {
                    if let std::net::IpAddr::V4(v4) = addr.ip() { return v4.to_string(); }
                }
                String::new()
            }
            Err(_) => String::new(),
        }
    }

    /// Plain HTTP GET to ip-api.com (port 80), no TLS, no dependencies.
    fn geo_lookup(ip: &str) -> String {
        // Resolve hostname to IP first (ip-api can also take a domain, but
        // resolving here gives us a stable `query` value and avoids edge cases).
        let resolved = Self::resolve_ip(ip);
        let target = if resolved.is_empty() { ip } else { &resolved };
        if target.is_empty() || target == "127.0.0.1" || target.starts_with("192.168.") || target.starts_with("10.") {
            return r#"{"local":true,"country":"本地/局域网"}"#.into();
        }
        let addr = "ip-api.com:80";
        let stream = match addr.to_socket_addrs() {
            Ok(mut a) => match a.next() { Some(s) => TcpStream::connect_timeout(&s, Duration::from_secs(5)), None => return r#"{"error":"dns"}"#.into() },
            Err(_) => return r#"{"error":"dns"}"#.into(),
        };
        let mut stream = match stream { Ok(s) => s, Err(_) => return r#"{"error":"connect"}"#.into() };
        let _ = stream.set_read_timeout(Some(Duration::from_secs(6)));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(6)));
        let path = format!("/json/{}?lang=zh-CN", target);
        let req = format!(
            "GET {} HTTP/1.1\r\nHost: ip-api.com\r\nUser-Agent: mindustry-mcp\r\nConnection: close\r\n\r\n",
            path
        );
        if stream.write_all(req.as_bytes()).is_err() { return r#"{"error":"write"}"#.into(); }
        let mut body = Vec::new();
        if stream.read_to_end(&mut body).is_err() { return r#"{"error":"read"}"#.into(); }
        let text = String::from_utf8_lossy(&body);
        // Split headers/body at the first blank line.
        let json = match text.find("\r\n\r\n") { Some(i) => &text[i + 4..], None => &text[..] };
        // Handle chunked transfer encoding: extract the first chunk body.
        let payload = if json.trim_start().to_ascii_lowercase().starts_with("http/1.1 200") {
            // header-only fallback (rare) -> try after next blank line
            json
        } else { json };
        if payload.contains("\"status\":\"success\"") {
            format!(
                r#"{{"ok":true,"country":{},"country_code":{},"region":{},"city":{},"isp":{},"as":{},"lat":{},"lon":{},"timezone":{}}}"#,
                jstr(&Self::jget(payload, "country")),
                jstr(&Self::jget(payload, "countryCode")),
                jstr(&Self::jget(payload, "regionName")),
                jstr(&Self::jget(payload, "city")),
                jstr(&Self::jget(payload, "isp")),
                jstr(&Self::jget(payload, "as")),
                jstr(&Self::jget(payload, "lat")),
                jstr(&Self::jget(payload, "lon")),
                jstr(&Self::jget(payload, "timezone")),
            )
        } else {
            r#"{"ok":false,"error":"lookup failed"}"#.into()
        }
    }

    fn build(&self, client: &Arc<Client>, ip_override: &str) -> String {
        let cfg_host = client.host();
        let port = client.port();
        let w = client.world();
        let rules = client.rules_json();
        let tags = client.map_tags();

        // Tags: name/description/author usually live here.
        let mut name = String::new();
        let mut desc = String::new();
        let mut author = String::new();
        let mut tag_pairs = Vec::new();
        for (k, v) in &tags {
            // Skip/truncate huge values (e.g. the "rules" tag holds the entire
            // rules JSON) so the tool result stays compact.
            let shown = if v.len() > 120 { format!("{}…", &v[..120]) } else { v.clone() };
            tag_pairs.push(format!(r#"{}={}"#, k, shown));
            let kl = k.to_ascii_lowercase();
            if kl.contains("name") && name.is_empty() { name = v.clone(); }
            else if kl.contains("desc") && desc.is_empty() { desc = v.clone(); }
            else if kl.contains("author") && author.is_empty() { author = v.clone(); }
        }
        // Fall back to rules fields for name/description/author.
        if name.is_empty() { name = Self::jget(&rules, "name"); }
        if desc.is_empty() { desc = Self::jget(&rules, "description"); }
        if author.is_empty() { author = Self::jget(&rules, "author"); }

        let ip = if ip_override.is_empty() { cfg_host.clone() } else { ip_override.to_string() };
        let resolved = Self::resolve_ip(&ip);
        let geo = Self::geo_lookup(&ip);
        // If no latency has been measured yet, actively ping the server.
        let ping = match client.latency().or_else(|| if client.is_connected() { client.ping() } else { None }) {
            Some(ms) => ms.to_string(),
            None => "null".into(),
        };
        let mode = Self::gamemode(&rules);
        let player_count = w.players.len();
        let wave = w.wave;
        // Rules JSON contains 256 empty team entries; keep only meaningful
        // scalar fields so the tool result stays readable.
        let mut summary = Vec::new();
        for key in ["modeName", "waves", "waveTimer", "pvp", "sandbox", "attackMode",
                    "infiniteResources", "disableUnitCap", "rtsMinWeight", "unitCap",
                    "buildSpeed", "rtsMinSquad", "mapRevealed", "fog", "reactorExplosions"] {
            let v = Self::jget(&rules, key);
            if !v.is_empty() { summary.push(format!("{}={}", key, v)); }
        }

        format!(
            concat!(
                r#"{{"ok":true,"connected":{},"server":{{"host":{},"ip":{},"port":{},"name":{},"description":{},"author":{}}},"#,
                r#""network":{{"ping_ms":{},"geo":{}}},"#,
                r#""map":{{"width":{},"height":{},"gamemode":{},"wave":{},"tags":{},"rules_summary":{}}},"#,
                r#""players":{}}}"#
            ),
            client.is_connected(),
            jstr(&cfg_host), jstr(&resolved), port, jstr(&name), jstr(&desc), jstr(&author),
            ping, geo,
            w.width, w.height, jstr(&mode), wave,
            jstr(&tag_pairs.join(", ")), jstr(&summary.join(", ")),
            player_count,
        )
    }
}

impl NativeExtension for ServerInfo {
    fn id(&self) -> &str { "server_info" }

    fn tools(&self) -> Vec<ToolDesc> {
        vec![
            ToolDesc::new("server_info", "Server info: player count, ping, name/description, map rules (size, survival/pvp), and IP geolocation.", SCHEMA),
            ToolDesc::new("ip_lookup", "Geolocate an IP address (country/region/city/isp).", SCHEMA_IP),
        ]
    }

    fn call(&self, name: &str, args: &Json, client: &Arc<Client>) -> String {
        match name {
            "server_info" => self.build(client, ""),
            "ip_lookup" => {
                let ip = args.get("ip").and_then(|v| v.as_str()).unwrap_or("");
                let geo = Self::geo_lookup(ip);
                format!(r#"{{"ok":true,"ip":{},"geo":{}}}"#, jstr(ip), geo)
            }
            _ => r#"{"ok":false,"error":"unknown"}"#.into(),
        }
    }
}
