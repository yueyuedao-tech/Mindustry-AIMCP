//! Dual-era MCP stdio server (JSON-RPC 2.0 over stdin/stdout).
//!
//! Supports both the legacy initialize/ tools handshake (2024-11 ..
//! 2025-11-25) and the modern stateless 2026-07-28 _meta protocol.
//! Stdout is reserved for JSON-RPC messages; all logging goes to stderr.

use crate::client::Client;
use crate::packet_ids;
use std::io::{self, BufRead, Write};
use std::sync::Arc;

const SERVER_INFO: &str = r#"{"name":"mindustry-headless-mcp","version":"1.0.0"}"#;
const SUPPORTED: [&str; 5] = [
    "2026-07-28", "2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05",
];

pub(crate) fn jstr(s: &str) -> String {
    serde_json_escape(s)
}

/// Minimal JSON string escaper (no dependencies).
fn serde_json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn ok(id: &str, result: &str) -> String {
    format!(r#"{{"jsonrpc":"2.0","id":{},"result":{}}}"#, id, result)
}

fn err(id: &str, code: i32, message: &str, data: Option<&str>) -> String {
    let mut e = format!(r#"{{"code":{},"message":{}}}"#, code, jstr(message));
    if let Some(d) = data {
        e.pop();
        e.push_str(&format!(r#","data":{}}}"#, d));
    }
    format!(r#"{{"jsonrpc":"2.0","id":{},"error":{}}}"#, id, e)
}

fn tool_result(text: &str, is_error: bool, modern: bool) -> String {
    let prefix = if modern { r#""resultType":"complete","# } else { "" };
    format!(concat!(
        "{{{}\"content\":[{{\"type\":\"text\",\"text\":{}}}],\"isError\":{}}}"),
        prefix, jstr(text), is_error)
}

/// Minimal JSON value parser sufficient for MCP requests (no dependencies).
#[derive(Debug, Clone)]
pub(crate) enum Json {
    Null,
    Bool(bool),
    Num(f64),
    Str(String),
    Arr(Vec<Json>),
    Obj(Vec<(String, Json)>),
}

impl Json {
    pub(crate) fn get(&self, key: &str) -> Option<&Json> {
        if let Json::Obj(items) = self {
            items.iter().find(|(k, _)| k == key).map(|(_, v)| v)
        } else { None }
    }
    pub(crate) fn as_str(&self) -> Option<&str> {
        if let Json::Str(s) = self { Some(s) } else { None }
    }
    pub(crate) fn as_bool(&self) -> Option<bool> {
        if let Json::Bool(b) = self { Some(*b) } else { None }
    }
    pub(crate) fn as_f64(&self) -> Option<f64> {
        if let Json::Num(n) = self { Some(*n) } else { None }
    }
    pub(crate) fn as_obj(&self) -> Option<&Vec<(String, Json)>> {
        if let Json::Obj(o) = self { Some(o) } else { None }
    }
    pub(crate) fn as_arr(&self) -> Option<&Vec<Json>> {
        if let Json::Arr(a) = self { Some(a) } else { None }
    }
    /// Serialize a Json value back to compact JSON text.
    pub(crate) fn to_text(&self) -> String {
        match self {
            Json::Null => "null".into(),
            Json::Bool(b) => b.to_string(),
            Json::Num(n) => format!("{}", if n.fract() == 0.0 { *n as i64 as f64 } else { *n }),
            Json::Str(s) => jstr(s),
            Json::Arr(a) => format!("[{}]", a.iter().map(|v| v.to_text()).collect::<Vec<_>>().join(",")),
            Json::Obj(o) => format!("{{{}}}", o.iter().map(|(k, v)| format!("{}:{}", jstr(k), v.to_text())).collect::<Vec<_>>().join(",")),
        }
    }
    /// Build a string-keyed object from pairs.
    pub(crate) fn obj(items: Vec<(&str, Json)>) -> Json {
        Json::Obj(items.into_iter().map(|(k, v)| (k.to_string(), v)).collect())
    }
}

struct Parser<'a> { b: &'a [u8], i: usize }

impl<'a> Parser<'a> {
    fn new(s: &'a str) -> Self { Self { b: s.as_bytes(), i: 0 } }
    fn ws(&mut self) { while self.i < self.b.len() && self.b[self.i].is_ascii_whitespace() { self.i += 1; } }
    fn value(&mut self) -> Result<Json, String> {
        self.ws();
        if self.i >= self.b.len() { return Err("unexpected end".into()); }
        match self.b[self.i] {
            b'{' => self.object(),
            b'[' => self.array(),
            b'"' => Ok(Json::Str(self.string()?)),
            b't' if self.b[self.i..].starts_with(b"true") => { self.i += 4; Ok(Json::Bool(true)) }
            b'f' if self.b[self.i..].starts_with(b"false") => { self.i += 5; Ok(Json::Bool(false)) }
            b'n' if self.b[self.i..].starts_with(b"null") => { self.i += 4; Ok(Json::Null) }
            b'-' | b'0'..=b'9' => self.number(),
            c => Err(format!("unexpected byte {}", c)),
        }
    }
    fn string(&mut self) -> Result<String, String> {
        self.i += 1; // opening quote
        let mut out = String::new();
        while self.i < self.b.len() {
            let c = self.b[self.i]; self.i += 1;
            match c {
                b'"' => return Ok(out),
                b'\\' => {
                    if self.i >= self.b.len() { return Err("bad escape".into()); }
                    let e = self.b[self.i]; self.i += 1;
                    match e {
                        b'"' => out.push('"'), b'\\' => out.push('\\'), b'/' => out.push('/'),
                        b'n' => out.push('\n'), b'r' => out.push('\r'), b't' => out.push('\t'),
                        b'b' => out.push('\u{0008}'), b'f' => out.push('\u{000C}'),
                        b'u' => {
                            if self.i + 4 > self.b.len() { return Err("bad unicode".into()); }
                            let hex = std::str::from_utf8(&self.b[self.i..self.i + 4]).map_err(|e| e.to_string())?;
                            let cp = u32::from_str_radix(hex, 16).map_err(|e| e.to_string())?;
                            self.i += 4;
                            out.push(char::from_u32(cp).unwrap_or('\u{FFFD}'));
                        }
                        _ => return Err("bad escape".into()),
                    }
                }
                _ => {
                    // UTF-8: collect the full sequence.
                    let start = self.i - 1;
                    let len = utf8_len(c);
                    if start + len > self.b.len() { return Err("bad utf8".into()); }
                    let s = std::str::from_utf8(&self.b[start..start + len]).map_err(|e| e.to_string())?;
                    out.push_str(s);
                    self.i = start + len;
                }
            }
        }
        Err("unterminated string".into())
    }
    fn number(&mut self) -> Result<Json, String> {
        let start = self.i;
        while self.i < self.b.len() && matches!(self.b[self.i], b'0'..=b'9' | b'-' | b'+' | b'.' | b'e' | b'E') {
            self.i += 1;
        }
        let s = std::str::from_utf8(&self.b[start..self.i]).map_err(|e| e.to_string())?;
        Ok(Json::Num(s.parse().map_err(|_| "bad number")?))
    }
    fn object(&mut self) -> Result<Json, String> {
        self.i += 1;
        let mut items = Vec::new();
        loop {
            self.ws();
            if self.i >= self.b.len() { return Err("unterminated object".into()); }
            if self.b[self.i] == b'}' { self.i += 1; break; }
            let key = self.string()?;
            self.ws();
            if self.i >= self.b.len() || self.b[self.i] != b':' { return Err("expected colon".into()); }
            self.i += 1;
            let val = self.value()?;
            items.push((key, val));
            self.ws();
            if self.i >= self.b.len() { return Err("unterminated object".into()); }
            if self.b[self.i] == b',' { self.i += 1; continue; }
            if self.b[self.i] == b'}' { self.i += 1; break; }
            return Err("expected comma".into());
        }
        Ok(Json::Obj(items))
    }
    fn array(&mut self) -> Result<Json, String> {
        self.i += 1;
        let mut items = Vec::new();
        loop {
            self.ws();
            if self.i >= self.b.len() { return Err("unterminated array".into()); }
            if self.b[self.i] == b']' { self.i += 1; break; }
            items.push(self.value()?);
            self.ws();
            if self.i >= self.b.len() { return Err("unterminated array".into()); }
            if self.b[self.i] == b',' { self.i += 1; continue; }
            if self.b[self.i] == b']' { self.i += 1; break; }
            return Err("expected comma".into());
        }
        Ok(Json::Arr(items))
    }
}

fn utf8_len(b: u8) -> usize {
    if b < 0x80 { 1 } else if b < 0xE0 { 2 } else if b < 0xF0 { 3 } else { 4 }
}

pub(crate) fn parse(s: &str) -> Result<Json, String> {
    let mut p = Parser::new(s);
    let v = p.value()?;
    Ok(v)
}

fn tools_list() -> &'static str { r#"[{"name":"connect","description":"Connect headless client to a server.","inputSchema":{"type":"object","properties":{"host":{"type":"string"},"port":{"type":"integer"},"name":{"type":"string"}}}},{"name":"disconnect","description":"Disconnect.","inputSchema":{"type":"object","properties":{}}},{"name":"status","description":"Connection status + world info.","inputSchema":{"type":"object","properties":{}}},{"name":"chat","description":"Send chat message.","inputSchema":{"type":"object","properties":{"message":{"type":"string"}},"required":["message"]}},{"name":"move","description":"Set player/unit target position.","inputSchema":{"type":"object","properties":{"x":{"type":"number"},"y":{"type":"number"}},"required":["x","y"]}},{"name":"shoot","description":"Toggle shooting + aim.","inputSchema":{"type":"object","properties":{"enabled":{"type":"boolean"},"x":{"type":"number"},"y":{"type":"number"}},"required":["enabled"]}},{"name":"build","description":"Queue one build plan.","inputSchema":{"type":"object","properties":{"x":{"type":"integer"},"y":{"type":"integer"},"rotation":{"type":"integer"},"block_id":{"type":"integer"},"config":{"type":"integer"}},"required":["x","y","block_id"]}},{"name":"custom_packet","description":"Send plugin custom packet.","inputSchema":{"type":"object","properties":{"kind":{"type":"string"},"contents":{"type":"string"},"reliable":{"type":"boolean"}},"required":["kind","contents"]}},{"name":"ping","description":"Measure latency.","inputSchema":{"type":"object","properties":{}}},{"name":"get_messages","description":"Recent chat messages.","inputSchema":{"type":"object","properties":{"limit":{"type":"integer"}}}},{"name":"get_events","description":"Drain events.","inputSchema":{"type":"object","properties":{"limit":{"type":"integer"}}}},{"name":"wait_event","description":"Wait for an event.","inputSchema":{"type":"object","properties":{"kind":{"type":"string"},"timeout":{"type":"number"}},"required":["kind"]}},{"name":"list_packets","description":"List packet ids.","inputSchema":{"type":"object","properties":{"filter":{"type":"string"}}}},{"name":"describe_packet","description":"Look up packet by name.","inputSchema":{"type":"object","properties":{"name":{"type":"string"}},"required":["name"]}},{"name":"get_world","description":"World metadata (size, counts).","inputSchema":{"type":"object","properties":{}}},{"name":"get_buildings","description":"List buildings incl. items. Optional block_id, block_name, with_items, limit.","inputSchema":{"type":"object","properties":{"block_id":{"type":"integer"},"block_name":{"type":"string"},"with_items":{"type":"boolean"},"limit":{"type":"integer"}}}},{"name":"get_building","description":"One building by pos or x,y.","inputSchema":{"type":"object","properties":{"pos":{"type":"integer"},"x":{"type":"integer"},"y":{"type":"integer"}}}},{"name":"get_units","description":"List units (team/type/radius filters), incl. carried item.","inputSchema":{"type":"object","properties":{"team":{"type":"integer"},"type_id":{"type":"integer"},"x":{"type":"number"},"y":{"type":"number"},"radius":{"type":"number"},"limit":{"type":"integer"}}}},{"name":"get_players","description":"List connected players (name, team, position, possessed unit id).","inputSchema":{"type":"object","properties":{"team":{"type":"integer"},"limit":{"type":"integer"}}}},{"name":"get_unit","description":"One unit by id.","inputSchema":{"type":"object","properties":{"id":{"type":"integer"}},"required":["id"]}},{"name":"query_block","description":"Fresh BlockSnapshot for a pos: items/state.","inputSchema":{"type":"object","properties":{"pos":{"type":"integer"},"x":{"type":"integer"},"y":{"type":"integer"},"timeout":{"type":"number"}}}},{"name":"request_item","description":"Take items from building into your unit.","inputSchema":{"type":"object","properties":{"pos":{"type":"integer"},"item_id":{"type":"integer"},"item_name":{"type":"string"},"amount":{"type":"integer"}},"required":["pos","amount"]}},{"name":"take_items","description":"Transfer items from building into unit id.","inputSchema":{"type":"object","properties":{"pos":{"type":"integer"},"item_id":{"type":"integer"},"item_name":{"type":"string"},"amount":{"type":"integer"},"to_unit":{"type":"integer"}},"required":["pos","amount","to_unit"]}},{"name":"transfer_item_to_unit","description":"Place carried item onto entity at coords.","inputSchema":{"type":"object","properties":{"item_id":{"type":"integer"},"item_name":{"type":"string"},"x":{"type":"number"},"y":{"type":"number"},"entity_id":{"type":"integer"}},"required":["x","y","entity_id"]}},{"name":"drop_item","description":"Drop carried item at angle (radians).","inputSchema":{"type":"object","properties":{"angle":{"type":"number"}},"required":["angle"]}},{"name":"possess_unit","description":"Possess/attach to unit by id.","inputSchema":{"type":"object","properties":{"id":{"type":"integer"}},"required":["id"]}},{"name":"release_unit","description":"Release possessed unit.","inputSchema":{"type":"object","properties":{}}},{"name":"select_building","description":"Select building for control.","inputSchema":{"type":"object","properties":{"unit_id":{"type":"integer"},"build_pos":{"type":"integer"}},"required":["build_pos"]}},{"name":"command_units","description":"Command units: move/attack pos/unit/build target.","inputSchema":{"type":"object","properties":{"ids":{"type":"array","items":{"type":"integer"}},"x":{"type":"number"},"y":{"type":"number"},"unit_target":{"type":"integer"},"build_target":{"type":"integer"},"queue":{"type":"boolean"},"final":{"type":"boolean"}},"required":["ids"]}},{"name":"set_unit_command","description":"Set unit command mode (0-9).","inputSchema":{"type":"object","properties":{"ids":{"type":"array","items":{"type":"integer"}},"command":{"type":"integer"}},"required":["ids","command"]}},{"name":"mine_units","description":"Order units to autonomously mine ore (UnitCommand mine). Optional x/y ore target; empty ids = your own team units.","inputSchema":{"type":"object","properties":{"ids":{"type":"array","items":{"type":"integer"}},"x":{"type":"number"},"y":{"type":"number"}}}},{"name":"set_unit_stance","description":"Set unit stance (0-7).","inputSchema":{"type":"object","properties":{"ids":{"type":"array","items":{"type":"integer"}},"stance":{"type":"integer"},"enable":{"type":"boolean"}},"required":["ids","stance"]}},{"name":"pickup_building","description":"Pick up building with payload unit.","inputSchema":{"type":"object","properties":{"pos":{"type":"integer"}},"required":["pos"]}},{"name":"pickup_unit","description":"Pick up unit with payload unit.","inputSchema":{"type":"object","properties":{"unit_id":{"type":"integer"}},"required":["unit_id"]}},{"name":"drop_payload","description":"Drop carried payload at coords.","inputSchema":{"type":"object","properties":{"x":{"type":"number"},"y":{"type":"number"}},"required":["x","y"]}},{"name":"remove_queue_block","description":"Remove a block from build queue.","inputSchema":{"type":"object","properties":{"x":{"type":"integer"},"y":{"type":"integer"},"breaking":{"type":"boolean"}},"required":["x","y"]}},{"name":"configure_building","description":"Configure building (sorter etc). value={type:0-20,...}.","inputSchema":{"type":"object","properties":{"pos":{"type":"integer"},"value":{"type":"object"}},"required":["pos","value"]}},{"name":"set_camera","description":"Set camera position.","inputSchema":{"type":"object","properties":{"x":{"type":"number"},"y":{"type":"number"}},"required":["x","y"]}},{"name":"list_items","description":"List all item ids/names.","inputSchema":{"type":"object","properties":{}}},{"name":"list_blocks","description":"List block ids/names (filter).","inputSchema":{"type":"object","properties":{"filter":{"type":"string"}}}},{"name":"plugins_status","description":"List loaded external plugins and their alive state.","inputSchema":{"type":"object","properties":{}}}]"#}

fn arg<'a>(args: &'a Json, key: &str) -> Option<&'a Json> { args.get(key) }
fn arg_str<'a>(args: &'a Json, key: &str) -> Option<&'a str> { args.get(key).and_then(|v| v.as_str()) }
fn arg_i64(args: &Json, key: &str, default: i64) -> i64 {
    args.get(key).and_then(|v| v.as_f64()).map(|v| v as i64).unwrap_or(default)
}
fn arg_f32(args: &Json, key: &str, default: f32) -> f32 {
    args.get(key).and_then(|v| v.as_f64()).map(|v| v as f32).unwrap_or(default)
}
fn arg_bool(args: &Json, key: &str, default: bool) -> bool {
    args.get(key).and_then(|v| v.as_bool()).unwrap_or(default)
}
fn arg_i64_arr(args: &Json, key: &str) -> Vec<i32> {
    match args.get(key) {
        Some(Json::Arr(items)) => items.iter().filter_map(|v| v.as_f64().map(|n| n as i32)).collect(),
        _ => Vec::new(),
    }
}

/// Serialize a WorldUnit to a compact JSON object.
fn unit_json(u: &crate::world::WorldUnit) -> String {
    let item = match u.item {
        Some((id, amount)) => format!(r#"{{"id":{},"name":{},"amount":{}}}"#, id, jstr(crate::world::item_name(id)), amount),
        None => "null".to_string(),
    };
    format!(r#"{{"id":{},"type":{},"type_name":{},"team":{},"team_name":{},"x":{:.2},"y":{:.2},"rotation":{:.3},"health":{:.1},"shield":{:.1},"item":{}}}"#,
        u.id, u.type_id, jstr(crate::world::unit_type_name(u.type_id)), u.team,
        jstr(crate::world::team_name(u.team)), u.x, u.y, u.rotation, u.health, u.shield, item)
}

/// Serialize a WorldUnit that represents a connected player.
fn player_json(u: &crate::world::WorldUnit) -> String {
    let name = if u.name.is_empty() { "unknown" } else { &u.name };
    format!(r#"{{"id":{},"name":{},"team":{},"team_name":{},"x":{:.2},"y":{:.2},"unit_id":{},"connected":true}}"#,
        u.id, jstr(name), u.team, jstr(crate::world::team_name(u.team)), u.x, u.y, u.unit_id)
}

/// Serialize a WorldBuilding to a compact JSON object (incl. item contents).
fn building_json(b: &crate::world::WorldBuilding) -> String {
    let items: Vec<String> = b.items.iter().map(|(id, amount)| {
        format!(r#"{{"id":{},"name":{},"amount":{}}}"#, id, jstr(crate::world::item_name(*id)), amount)
    }).collect();
    format!(r#"{{"pos":{},"x":{},"y":{},"block":{},"block_name":{},"team":{},"health":{:.1},"rotation":{},"enabled":{},"items":[{}],"items_total":{},"power":{:.3},"liquid":{{"id":{},"amount":{:.1}}},"efficiency":{:.3}}}"#,
        b.pos, b.x(), b.y(), b.block_id, jstr(crate::world::block_name(b.block_id)), b.team,
        b.health, b.rotation, b.enabled, items.join(","), b.items_total, b.power_status,
        b.liquid_id, b.liquid_amount, b.efficiency)
}

pub struct McpServer {
    client: Arc<Client>,
    plugins: Option<Arc<crate::plugin::PluginHost>>,
    native: Option<Arc<crate::ext::NativeHost>>,
}

impl McpServer {
    pub fn new(client: Arc<Client>) -> Self { Self { client, plugins: None, native: None } }

    pub fn with_plugins(client: Arc<Client>, plugins: Arc<crate::plugin::PluginHost>) -> Self {
        // Let plugins invoke built-in tools via host_call("trigger", {"name": ...}).
        // Dispatch is built-in only, so a plugin cannot recursively call itself.
        let c = client.clone();
        plugins.set_trigger(Arc::new(move |name, params| {
            BuiltinDispatch { client: c.clone() }.call(name, params)
        }));
        Self { client, plugins: Some(plugins), native: None }
    }

    pub fn with_native(client: Arc<Client>, native: Arc<crate::ext::NativeHost>) -> Self {
        Self { client, plugins: None, native: Some(native) }
    }

    pub fn attach_plugins(&mut self, plugins: Arc<crate::plugin::PluginHost>) {
        let c = self.client.clone();
        plugins.set_trigger(Arc::new(move |name, params| {
            BuiltinDispatch { client: c.clone() }.call(name, params)
        }));
        self.plugins = Some(plugins);
    }

    pub fn attach_native(&mut self, native: Arc<crate::ext::NativeHost>) {
        self.native = Some(native);
    }

    /// Build the tools/list JSON, merging built-in tools with plugin tools.
    fn tools_json(&self) -> String {
        let builtin = tools_list();
        let mut extras = match &self.plugins {
            Some(p) => p.tool_descriptors(),
            None => vec![],
        };
        if let Some(n) = &self.native { extras.extend(n.tool_descriptors()); }
        if extras.is_empty() { return builtin.to_string(); }
        let mut tools: Vec<String> = vec![];
        // builtin is a JSON array string; strip [ and ].
        let b = builtin.trim();
        if b.len() >= 2 {
            let inner = &b[1..b.len() - 1];
            if !inner.trim().is_empty() { tools.push(inner.to_string()); }
        }
        for (name, desc, schema) in extras {
            tools.push(format!(
                r#"{{"name":{},"description":{},"inputSchema":{},"_meta":{{"plugin":true}}}}"#,
                jstr(&name), jstr(&desc), schema
            ));
        }
        format!("[{}]", tools.join(","))
    }

    fn call_tool(&self, name: &str, args: &Json) -> String {
        if name == "plugins_status" {
            let mut list = self.plugins.as_ref().map(|p| p.list_info()).unwrap_or_default();
            if let Some(n) = &self.native { list.extend(n.list_info().iter().cloned()); }
            let items: Vec<String> = list.iter().map(|s| jstr(s)).collect();
            return format!(r#"{{"plugins":[{}]}}"#, items.join(","));
        }
        // Native / plugin tools take priority over built-ins.
        if let Some(n) = &self.native {
            if let Some(result) = n.call(name, args) { return result; }
        }
        if let Some(p) = &self.plugins {
            if let Some(result) = p.call(name, args) { return result; }
        }
        BuiltinDispatch { client: self.client.clone() }.call(name, args)
    }
}

/// Built-in tool dispatch, shared by direct MCP calls and plugin triggers.
struct BuiltinDispatch {
    client: Arc<Client>,
}

impl BuiltinDispatch {
    fn call(&self, name: &str, args: &Json) -> String {
        match name {
            "connect" => {
                if let Some(host) = arg_str(args, "host") {
                    self.client.set_host(host.to_string());
                }
                if let Some(n) = arg_str(args, "name") {
                    self.client.set_name(n.to_string());
                }
                let port = arg_i64(args, "port", self.client.port() as i64);
                self.client.set_port(port as u16);
                match self.client.connect() {
                    Ok(_) => self.client.status(),
                    Err(e) => format!(r#"{{"ok":false,"error":{}}}"#, jstr(&e)),
                }
            }
            "disconnect" => { self.client.disconnect(); r#"{"ok":true}"#.into() }
            "status" => self.client.status(),
            "chat" => {
                match arg_str(args, "message") {
                    Some(m) if !m.is_empty() && m.len() <= 1000 =>
                        format!(r#"{{"ok":{}}}"#, self.client.send_chat(m)),
                    _ => r#"{"ok":false,"error":"invalid message"}"#.into(),
                }
            }
            "move" => {
                let x = arg_f32(args, "x", 0.0);
                let y = arg_f32(args, "y", 0.0);
                format!(r#"{{"ok":{}}}"#, self.client.move_to(x, y))
            }
            "shoot" => {
                let enabled = arg_bool(args, "enabled", false);
                let x = arg_f32(args, "x", 0.0);
                let y = arg_f32(args, "y", 0.0);
                format!(r#"{{"ok":{}}}"#, self.client.set_shooting(enabled, x, y))
            }
            "build" => {
                let x = arg_i64(args, "x", 0) as i32;
                let y = arg_i64(args, "y", 0) as i32;
                let rot = arg_i64(args, "rotation", 0) as i32;
                let block = arg_i64(args, "block_id", -1) as i16;
                let config = arg_i64(args, "config", 0) as i32;
                format!(r#"{{"ok":{}}}"#, self.client.build(x, y, rot, block, config))
            }
            "custom_packet" => {
                let kind = arg_str(args, "kind").unwrap_or("");
                let contents = arg_str(args, "contents").unwrap_or("");
                let reliable = arg_bool(args, "reliable", true);
                format!(r#"{{"ok":{}}}"#, self.client.custom_packet(kind, contents, reliable))
            }
            "ping" => {
                match self.client.ping() {
                    Some(ms) => format!(r#"{{"latency_ms":{}}}"#, ms),
                    None => r#"{"latency_ms":null}"#.into(),
                }
            }
            "get_messages" => {
                let limit = arg_i64(args, "limit", 20).max(1).min(200) as usize;
                let msgs = self.client.messages();
                let start = msgs.len().saturating_sub(limit);
                let items: Vec<String> = msgs[start..].iter().map(|s| jstr(s)).collect();
                format!(r#"{{"messages":[{}]}}"#, items.join(","))
            }
            "get_events" => {
                let limit = arg_i64(args, "limit", 50).max(1).min(200) as usize;
                let events = self.client.drain_events(limit);
                let items: Vec<String> = events.iter().map(|e| {
                    format!(r#"{{"kind":{},"data":{},"timestamp":{}}}"#,
                            jstr(&e.kind), jstr(&e.data), e.timestamp)
                }).collect();
                format!(r#"{{"events":[{}]}}"#, items.join(","))
            }
            "wait_event" => {
                let kind = arg_str(args, "kind").unwrap_or("");
                let timeout = arg_f64(args, "timeout", 5.0).max(0.1).min(60.0);
                match self.client.wait_event(kind, std::time::Duration::from_secs_f64(timeout)) {
                    Some(e) => format!(r#"{{"found":true,"kind":{},"data":{},"timestamp":{}}}"#,
                                       jstr(&e.kind), jstr(&e.data), e.timestamp),
                    None => r#"{"found":false}"#.into(),
                }
            }
            "list_packets" => {
                let filter = arg_str(args, "filter").unwrap_or("").to_lowercase();
                let mut items = Vec::new();
                for i in 0..173u8 {
                    let name = packet_ids::packet_name(i);
                    if name.to_lowercase().contains(&filter) {
                        items.push(format!(r#"{{"id":{},"name":{}}}"#, i, jstr(&name)));
                    }
                }
                format!(r#"{{"packets":[{}],"count":{}}}"#, items.join(","), items.len())
            }
            "describe_packet" => {
                let name = arg_str(args, "name").unwrap_or("");
                match packet_ids::packet_id(name) {
                    Some(id) => format!(r#"{{"id":{},"name":{}}}"#, id, jstr(name)),
                    None => format!(r#"{{"error":{}}}"#, jstr(&format!("unknown packet: {}", name))),
                }
            }
            "get_world" => {
                let w = self.client.world();
                format!(r#"{{"connected":{},"world_loaded":{},"width":{},"height":{},"tiles":{},"buildings":{},"units":{},"players":{},"wave":{},"player_id":{}}}"#,
                    self.client.is_connected(), self.client.world_loaded(), w.width, w.height,
                    w.tiles.len(), w.buildings.len(), w.units.len(), w.players.len(), w.wave, w.player_id)
            }
            "get_buildings" => {
                let block_filter = arg_i64(args, "block_id", -1);
                let name_filter = arg_str(args, "block_name").unwrap_or("").to_lowercase();
                let with_items = arg_bool(args, "with_items", true);
                let limit = arg_i64(args, "limit", 100).max(1).min(500) as usize;
                let w = self.client.world();
                let items: Vec<String> = w.buildings.iter()
                    .filter(|b| (block_filter < 0 || b.block_id == block_filter as u16)
                        && (name_filter.is_empty() || crate::world::block_name(b.block_id).to_lowercase().contains(&name_filter)))
                    .take(limit)
                    .map(|b| {
                        if with_items { building_json(b) }
                        else { format!(r#"{{"pos":{},"block":{},"block_name":{},"x":{},"y":{}}}"#,
                            b.pos, b.block_id, jstr(crate::world::block_name(b.block_id)), b.x(), b.y()) }
                    }).collect();
                format!(r#"{{"count":{},"buildings":[{}]}}"#, items.len(), items.join(","))
            }
            "get_building" => {
                let pos = {
                    let p = arg_i64(args, "pos", -1);
                    if p >= 0 { p as i32 } else {
                        let x = arg_i64(args, "x", -1) as i32;
                        let y = arg_i64(args, "y", -1) as i32;
                        if x < 0 || y < 0 { -1 } else { crate::world::pack_xy(x, y) }
                    }
                };
                let w = self.client.world();
                match w.buildings.iter().find(|b| b.pos == pos) {
                    Some(b) => format!(r#"{{"found":true,"building":{}}}"#, building_json(b)),
                    None => r#"{"found":false}"#.into(),
                }
            }
            "get_units" => {
                let team_f = arg_i64(args, "team", -1);
                let type_f = arg_i64(args, "type_id", -1);
                let cx = arg_f32(args, "x", f32::NAN);
                let cy = arg_f32(args, "y", f32::NAN);
                let radius = arg_f32(args, "radius", 0.0);
                let limit = arg_i64(args, "limit", 100).max(1).min(500) as usize;
                let w = self.client.world();
                let items: Vec<String> = w.units.iter().chain(w.players.iter())
                    .filter(|u| (team_f < 0 || u.team == team_f as u8)
                        && (type_f < 0 || u.type_id == type_f as u16)
                        && (radius <= 0.0 || (cx.is_nan() || (u.x - cx).hypot(u.y - cy) <= radius)))
                    .take(limit).map(unit_json).collect();
                format!(r#"{{"count":{},"units":[{}]}}"#, items.len(), items.join(","))
            }
            "get_players" => {
                let team_f = arg_i64(args, "team", -1);
                let limit = arg_i64(args, "limit", 100).max(1).min(500) as usize;
                let w = self.client.world();
                let items: Vec<String> = w.players.iter()
                    .filter(|p| team_f < 0 || p.team == team_f as u8)
                    .take(limit).map(player_json).collect();
                format!(r#"{{"count":{},"players":[{}]}}"#, items.len(), items.join(","))
            }
            "get_unit" => {
                let id = arg_i64(args, "id", -1) as i32;
                let w = self.client.world();
                match w.units.iter().chain(w.players.iter()).find(|u| u.id == id) {
                    Some(u) => format!(r#"{{"found":true,"unit":{}}}"#, unit_json(u)),
                    None => r#"{"found":false}"#.into(),
                }
            }
            "query_block" => {
                let pos = {
                    let p = arg_i64(args, "pos", -1);
                    if p >= 0 { p as i32 } else {
                        let x = arg_i64(args, "x", -1) as i32;
                        let y = arg_i64(args, "y", -1) as i32;
                        if x < 0 || y < 0 { -1 } else { crate::world::pack_xy(x, y) }
                    }
                };
                let timeout = arg_i64(args, "timeout", 2000).max(100).min(10000) as u64;
                match self.client.query_block(pos, timeout) {
                    Some(b) => format!(r#"{{"found":true,"building":{}}}"#, building_json(&b)),
                    None => r#"{"found":false}"#.into(),
                }
            }
            "request_item" | "take_items" => {
                let pos = arg_i64(args, "pos", -1) as i32;
                let item_id = {
                    let id = arg_i64(args, "item_id", -1);
                    if id >= 0 { id as i16 } else {
                        crate::world::item_id(arg_str(args, "item_name").unwrap_or("")).map(|x| x as i16).unwrap_or(-1)
                    }
                };
                let amount = arg_i64(args, "amount", 0) as i32;
                let ok = if name == "request_item" {
                    self.client.request_item(pos, item_id, amount)
                } else {
                    self.client.take_items(pos, item_id, amount, arg_i64(args, "to_unit", -1) as i32)
                };
                format!(r#"{{"ok":{},"item_id":{}}}"#, ok, item_id)
            }
            "transfer_item_to_unit" => {
                let item_id = {
                    let id = arg_i64(args, "item_id", -1);
                    if id >= 0 { id as i16 } else {
                        crate::world::item_id(arg_str(args, "item_name").unwrap_or("")).map(|x| x as i16).unwrap_or(-1)
                    }
                };
                let ok = self.client.transfer_item_to_unit(item_id,
                    arg_f32(args, "x", 0.0), arg_f32(args, "y", 0.0),
                    arg_i64(args, "entity_id", -1) as i32);
                format!(r#"{{"ok":{},"item_id":{}}}"#, ok, item_id)
            }
            "drop_item" => format!(r#"{{"ok":{}}}"#, self.client.drop_item(arg_f32(args, "angle", 0.0))),
            "possess_unit" => format!(r#"{{"ok":{}}}"#, self.client.possess_unit(arg_i64(args, "id", -1) as i32)),
            "release_unit" => format!(r#"{{"ok":{}}}"#, self.client.release_unit()),
            "select_building" => format!(r#"{{"ok":{}}}"#, self.client.select_building(
                arg_i64(args, "unit_id", 0) as i32, arg_i64(args, "build_pos", -1) as i32)),
            "command_units" => {
                let ids = arg_i64_arr(args, "ids");
                let bp = if arg_str(args, "build_target").is_some() { Some(arg_i64(args, "build_target", -1) as i32) } else { None };
                let ut = if arg_str(args, "unit_target").is_some() { Some(arg_i64(args, "unit_target", -1) as i32) } else { None };
                let pt = if arg_str(args, "x").is_some() && arg_str(args, "y").is_some() {
                    Some((arg_f32(args, "x", 0.0), arg_f32(args, "y", 0.0))) } else { None };
                format!(r#"{{"ok":{}}}"#, self.client.command_units(&ids, bp, ut, pt,
                    arg_bool(args, "queue", false), arg_bool(args, "final", false)))
            }
            "set_unit_command" => {
                let ids = arg_i64_arr(args, "ids");
                format!(r#"{{"ok":{}}}"#, self.client.set_unit_command(&ids, arg_i64(args, "command", 0) as i8))
            }
            "mine_units" => {
                let mut ids = arg_i64_arr(args, "ids");
                // No ids given -> mine with all of the local player's units.
                if ids.is_empty() { ids = self.client.player_team_unit_ids(); }
                let target = if args.get("x").is_some() && args.get("y").is_some() {
                    Some((arg_f32(args, "x", 0.0), arg_f32(args, "y", 0.0)))
                } else { None };
                let ok = self.client.mine_units(&ids, target);
                format!(r#"{{"ok":{},"unit_ids":[{}],"count":{}}}"#,
                    ok, ids.iter().map(|i| i.to_string()).collect::<Vec<_>>().join(","), ids.len())
            }
            "set_unit_stance" => {
                let ids = arg_i64_arr(args, "ids");
                format!(r#"{{"ok":{}}}"#, self.client.set_unit_stance(&ids,
                    arg_i64(args, "stance", 0) as u8, arg_bool(args, "enable", true)))
            }
            "pickup_building" => format!(r#"{{"ok":{}}}"#, self.client.pickup_building(arg_i64(args, "pos", -1) as i32)),
            "pickup_unit" => format!(r#"{{"ok":{}}}"#, self.client.pickup_unit(arg_i64(args, "unit_id", -1) as i32)),
            "drop_payload" => format!(r#"{{"ok":{}}}"#, self.client.drop_payload(
                arg_f32(args, "x", 0.0), arg_f32(args, "y", 0.0))),
            "remove_queue_block" => format!(r#"{{"ok":{}}}"#, self.client.remove_queue_block(
                arg_i64(args, "x", 0) as i32, arg_i64(args, "y", 0) as i32, arg_bool(args, "breaking", false))),
            "set_camera" => format!(r#"{{"ok":{}}}"#, self.client.set_camera(
                arg_f32(args, "x", 0.0), arg_f32(args, "y", 0.0))),
            "configure_building" => {
                let pos = arg_i64(args, "pos", -1) as i32;
                let cv = if let Some(Json::Obj(fields)) = args.get("value") {
                    let get_i = |k: &str| -> i32 { fields.iter().find(|(n,_)| n==k).and_then(|(_,v)| v.as_f64()).map(|n| n as i32).unwrap_or(0) };
                    let get_s = |k: &str| -> String { fields.iter().find(|(n,_)| n==k).and_then(|(_,v)| v.as_str()).unwrap_or("").to_string() };
                    match get_i("type") {
                        0 => Some(crate::protocol::ConfigValue::Null),
                        1 => Some(crate::protocol::ConfigValue::Int(get_i("value"))),
                        4 => Some(crate::protocol::ConfigValue::Str(get_s("value"))),
                        7 => Some(crate::protocol::ConfigValue::Point2(get_i("x"), get_i("y"))),
                        10 => Some(crate::protocol::ConfigValue::Bool(get_i("value") != 0)),
                        12 => Some(crate::protocol::ConfigValue::Building(get_i("value"))),
                        17 => Some(crate::protocol::ConfigValue::Unit(get_i("value"))),
                        _ => None,
                    }
                } else { None };
                match cv {
                    Some(v) => format!(r#"{{"ok":{}}}"#, self.client.configure_building(pos, &v)),
                    None => r#"{"ok":false,"error":"unsupported or missing config value"}"#.into(),
                }
            }
            "list_items" => {
                let items: Vec<String> = crate::world::ITEMS.iter().enumerate()
                    .map(|(i, n)| format!(r#"{{"id":{},"name":{}}}"#, i, jstr(n))).collect();
                format!(r#"{{"items":[{}]}}"#, items.join(","))
            }
            "list_blocks" => {
                let filter = arg_str(args, "filter").unwrap_or("").to_lowercase();
                let mut items = Vec::new();
                for (id, name) in crate::world::BLOCK_TABLE.iter().enumerate() {
                    if name.to_lowercase().contains(&filter) {
                        items.push(format!(r#"{{"id":{},"name":{}}}"#, id, jstr(name)));
                    }
                }
                format!(r#"{{"count":{},"blocks":[{}]}}"#, items.len(), items.join(","))
            }
            _ => format!(r#"{{{{"error":{}}}}}"#, jstr(&format!("unknown tool: {}", name))),
        }
    }
}

impl McpServer {
    pub fn handle(&self, line: &str) -> Option<String> {
        let msg = match parse(line) {
            Ok(v) => v,
            Err(e) => return Some(err("null", -32700, &format!("Parse error: {}", e), None)),
        };
        if msg.get("jsonrpc").and_then(|v| v.as_str()) != Some("2.0") {
            return Some(err("null", -32600, "Invalid Request", None));
        }
        if msg.get("result").is_some() || msg.get("error").is_some() {
            return None; // a response to a server request; we send none
        }
        let method = msg.get("method").and_then(|v| v.as_str()).unwrap_or("").to_string();
        let id_json = msg.get("id").cloned().unwrap_or(Json::Null);
        let id = match &id_json {
            Json::Str(s) => jstr(s),
            Json::Num(n) => format!("{}", if n.fract() == 0.0 { *n as i64 as f64 } else { *n }),
            _ => "null".to_string(),
        };
        let is_notification = matches!(id_json, Json::Null);
        let params = msg.get("params").cloned().unwrap_or(Json::Obj(vec![]));
        let meta = params.get("_meta").cloned().unwrap_or(Json::Obj(vec![]));
        let modern = meta.get("io.modelcontextprotocol/protocolVersion").and_then(|v| v.as_str()).is_some();
        if modern {
            let v = meta.get("io.modelcontextprotocol/protocolVersion").unwrap().as_str().unwrap();
            if !SUPPORTED.contains(&v) {
                return Some(err(&id, -32022, "Unsupported protocol version",
                    Some(&format!(r#"{{"supported":{},"requested":{}}}"#,
                        SUPPORTED.iter().map(|s| jstr(s)).collect::<Vec<_>>().join(","), jstr(v)))));
            }
        }

        let result = match method.as_str() {
            "initialize" => {
                let requested = params.get("protocolVersion").and_then(|v| v.as_str()).unwrap_or("");
                let version = if SUPPORTED.contains(&requested) && requested != SUPPORTED[0] {
                    requested
                } else { SUPPORTED[0] };
                eprintln!("MCP legacy handshake: {}", version);
                ok(&id, &format!(r#"{{"protocolVersion":{},"capabilities":{{"tools":{{"listChanged":false}},"logging":{{}}}},"serverInfo":{},"instructions":"Headless Mindustry client control via MCP tools."}}"#,
                                 jstr(version), SERVER_INFO))
            }
            "server/discover" => ok(&id, &format!(r#"{{"resultType":"complete","supportedVersions":[{}],"capabilities":{{"tools":{{}},"resources":{{}}}},"_meta":{{"io.modelcontextprotocol/serverInfo":{}}},"instructions":"Headless Mindustry control.","ttlMs":3600000,"cacheScope":"public"}}"#,
                SUPPORTED.iter().map(|s| jstr(s)).collect::<Vec<_>>().join(","), SERVER_INFO)),
            "notifications/initialized" => return None,
            "ping" => ok(&id, "{}"),
            "tools/list" => ok(&id, &format!(r#"{{{}"tools":{}}}"#,
                if modern { r#""resultType":"complete","# } else { "" }, self.tools_json())),
            "tools/call" => {
                let name = params.get("name").and_then(|v| v.as_str()).unwrap_or("");
                let args = params.get("arguments").cloned().unwrap_or(Json::Obj(vec![]));
                if args.as_obj().is_none() {
                    return Some(err(&id, -32602, "Invalid params", None));
                }
                let text = self.call_tool(name, &args);
                ok(&id, &tool_result(&text, false, modern))
            }
            "logging/setLevel" => ok(&id, "{}"),
            "resources/list" => ok(&id, "{}"),
            "prompts/list" => ok(&id, "{}"),
            m if m.starts_with("notifications/") => return None,
            _ => {
                if is_notification { return None; }
                return Some(err(&id, -32601, &format!("Method not found: {}", method), None));
            }
        };
        Some(result)
    }

    pub fn run(&self) {
        let stdin = io::stdin();
        let mut stdout = io::stdout();
        eprintln!("Mindustry MCP stdio server started");
        for line in stdin.lock().lines() {
            let line = match line {
                Ok(l) => l,
                Err(e) => { eprintln!("stdin error: {}", e); break; }
            };
            if line.trim().is_empty() { continue; }
            if line.len() > (1 << 20) { eprintln!("oversized line dropped"); continue; }
            if let Some(response) = self.handle(&line) {
                let _ = writeln!(stdout, "{}", response);
                let _ = stdout.flush();
            }
        }
    }
}

fn arg_f64(args: &Json, key: &str, default: f64) -> f64 {
    args.get(key).and_then(|v| v.as_f64()).unwrap_or(default)
}
