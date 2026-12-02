//! External-process plugin host.
//!
//! Plugins are standalone executables/scripts that speak a tiny NDJSON
//! (newline-delimited JSON) protocol over stdio. The host stays a
//! zero-dependency Rust binary; plugins can be written in any language.
//!
//! # Wire format (one JSON object per line)
//!
//! Host -> plugin:
//!   {"type":"hello","id":"...","name":"...","version":"..."}
//!   {"type":"tool_call","id":"...","tool":"...","arguments":{...}}
//!   {"type":"event","kind":"chat","data":"...","timestamp":123}
//!   {"type":"host_result","id":"...","ok":true,"result":{...}}
//!   {"type":"shutdown"}
//!
//! Plugin -> host:
//!   {"type":"register","tools":[...],"events":[...]}   (runtime declare)
//!   {"type":"tool_result","id":"...","content":"<json text>"}
//!   {"type":"event_subscribe","events":["chat","connected"]}
//!   {"type":"host_call","id":"...","method":"...","params":{...}}
//!   {"type":"log","level":"info","message":"..."}

use crate::client::{Client, Event};
use crate::mcp::{jstr, parse, Json};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

/// A tool declared by a plugin (manifest or register message).
#[derive(Debug, Clone)]
pub struct PluginTool {
    pub name: String,
    pub description: String,
    pub input_schema: String,
}

/// Plugin manifest (manifest.json in a plugin directory, or a standalone .json file).
#[derive(Debug, Clone, Default)]
pub struct Manifest {
    pub id: String,
    pub name: String,
    pub version: String,
    pub description: String,
    pub command: String,
    pub args: Vec<String>,
    pub tools: Vec<PluginTool>,
    pub events: Vec<String>,
    /// Directory containing this manifest (used as plugin working dir).
    pub dir: PathBuf,
}

fn json_str(v: &Json, k: &str) -> String {
    v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string()
}

/// Minimal base64 encoder (zero dependencies).
fn b64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity((data.len() + 2) / 3 * 4);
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

fn tools_from_json(v: Option<&Json>) -> Vec<PluginTool> {
    match v {
        Some(Json::Arr(a)) => a.iter().filter_map(|t| {
            let name = t.get("name")?.as_str()?.to_string();
            let description = json_str(t, "description");
            let input_schema = t.get("inputSchema").map(|x| x.to_text())
                .unwrap_or_else(|| r#"{"type":"object","properties":{}}"#.into());
            Some(PluginTool { name, description, input_schema })
        }).collect(),
        _ => vec![],
    }
}

fn events_from_json(v: Option<&Json>) -> Vec<String> {
    match v {
        Some(Json::Arr(a)) => a.iter().filter_map(|x| x.as_str().map(|s| s.to_string())).collect(),
        _ => vec![],
    }
}

impl Manifest {
    fn from_json(v: &Json) -> Result<Self, String> {
        let id = json_str(v, "id");
        let command = json_str(v, "command");
        if command.is_empty() { return Err("manifest missing 'command'".into()); }
        let args = match v.get("args") {
            Some(Json::Arr(a)) => a.iter().filter_map(|x| x.as_str().map(|s| s.to_string())).collect(),
            _ => vec![],
        };
        let name = json_str(v, "name");
        Ok(Manifest {
            id: if id.is_empty() { command.clone() } else { id },
            name: if name.is_empty() { command.clone() } else { name },
            version: json_str(v, "version"),
            description: json_str(v, "description"),
            command,
            args,
            tools: tools_from_json(v.get("tools")),
            events: events_from_json(v.get("events")),
            dir: PathBuf::new(),
        })
    }

    pub fn load(path: &Path) -> Result<Self, String> {
        let text = fs::read_to_string(path).map_err(|e| format!("{}: {}", path.display(), e))?;
        let v = parse(&text).map_err(|e| format!("{}: bad JSON: {}", path.display(), e))?;
        let mut m = Self::from_json(&v)?;
        m.dir = path.parent().unwrap_or(Path::new(".")).to_path_buf();
        Ok(m)
    }

    /// Scan a directory: every immediate subdir with manifest.json, and every
    /// standalone *.json file, is treated as a plugin manifest.
    pub fn scan_dir(dir: &Path) -> Vec<Manifest> {
        let mut out = vec![];
        let entries = match fs::read_dir(dir) {
            Ok(e) => e,
            Err(e) => { eprintln!("[plugins] cannot scan {}: {}", dir.display(), e); return out; }
        };
        let mut paths: Vec<PathBuf> = vec![];
        for ent in entries.flatten() {
            let p = ent.path();
            if p.is_dir() {
                let m = p.join("manifest.json");
                if m.is_file() { paths.push(m); }
            } else if p.extension().and_then(|x| x.to_str()) == Some("json") {
                paths.push(p);
            }
        }
        paths.sort();
        for p in paths {
            match Manifest::load(&p) {
                Ok(m) => out.push(m),
                Err(e) => eprintln!("[plugins] skip {}: {}", p.display(), e),
            }
        }
        out
    }
}

/// Runtime state of one plugin process.
struct PluginProc {
    id: String,
    name: String,
    tools: Mutex<Vec<PluginTool>>,
    events: Mutex<Vec<String>>,
    stdin: Mutex<ChildStdin>,
    pending: Mutex<HashMap<String, Sender<String>>>,
    next_call: AtomicU64,
    alive: AtomicBool,
    child: Mutex<Option<Child>>,
}

impl PluginProc {
    fn send(&self, line: &str) -> std::io::Result<()> {
        let mut w = self.stdin.lock().unwrap();
        writeln!(w, "{}", line)?;
        w.flush()
    }

    fn wants_event(&self, kind: &str) -> bool {
        self.events.lock().unwrap().iter().any(|e| e == kind)
    }

    fn subscribe_events(&self, evs: Vec<String>) {
        let mut set = self.events.lock().unwrap();
        for e in evs { if !set.contains(&e) { set.push(e); } }
    }

    fn register_tools(&self, tools: Vec<PluginTool>) {
        let mut set = self.tools.lock().unwrap();
        for t in tools { if !set.iter().any(|x| x.name == t.name) { set.push(t); } }
    }

    fn call_tool(&self, tool: &str, arguments: &Json, timeout: Duration) -> String {
        if !self.alive.load(Ordering::Relaxed) {
            return r#"{"ok":false,"error":"plugin not running"}"#.into();
        }
        let id = format!("c{}", self.next_call.fetch_add(1, Ordering::Relaxed));
        let (tx, rx) = mpsc::channel();
        self.pending.lock().unwrap().insert(id.clone(), tx);
        let msg = format!(
            r#"{{"type":"tool_call","id":{},"tool":{},"arguments":{}}}"#,
            jstr(&id), jstr(tool), arguments.to_text()
        );
        if let Err(e) = self.send(&msg) {
            self.pending.lock().unwrap().remove(&id);
            return format!(r#"{{"ok":false,"error":{}}}"#, jstr(&format!("send failed: {}", e)));
        }
        match rx.recv_timeout(timeout) {
            Ok(text) => text,
            Err(_) => {
                self.pending.lock().unwrap().remove(&id);
                r#"{"ok":false,"error":"plugin tool call timed out"}"#.into()
            }
        }
    }
}

/// Callback used by plugins to invoke built-in MCP tools ("trigger" host_call).
/// Set by mcp.rs at startup; returns the raw JSON text result of the tool.
pub type TriggerFn = dyn Fn(&str, &Json) -> String + Send + Sync;

pub struct PluginHost {
    client: Arc<Client>,
    plugins: Mutex<Vec<Arc<PluginProc>>>,
    trigger: Mutex<Option<Arc<TriggerFn>>>,
}

impl PluginHost {
    pub fn new(client: Arc<Client>) -> Arc<Self> {
        Arc::new(PluginHost { client, plugins: Mutex::new(vec![]), trigger: Mutex::new(None) })
    }

    /// Install the callback used by host_call("trigger").
    pub fn set_trigger(&self, f: Arc<TriggerFn>) {
        *self.trigger.lock().unwrap() = Some(f);
    }

    /// Load manifests from --plugin paths (files or directories) and scan --plugin-dir dirs.
    pub fn load(self: &Arc<Self>, explicit: &[String], dirs: &[String]) {
        let mut manifests: Vec<Manifest> = vec![];
        for p in explicit {
            let path = Path::new(p);
            let r = if path.is_dir() { Manifest::load(&path.join("manifest.json")) } else { Manifest::load(path) };
            match r { Ok(m) => manifests.push(m), Err(e) => eprintln!("[plugins] cannot load {}: {}", p, e) }
        }
        for d in dirs {
            for m in Manifest::scan_dir(Path::new(d)) { manifests.push(m); }
        }
        let mut seen = HashSet::new();
        manifests.retain(|m| seen.insert(m.id.clone()));
        for m in manifests { self.spawn(m); }
    }

    fn spawn(self: &Arc<Self>, manifest: Manifest) {
        let id = manifest.id.clone();
        eprintln!("[plugins] starting {} ({})", id, manifest.command);
        let mut cmd = Command::new(&manifest.command);
        cmd.args(&manifest.args)
            .current_dir(&manifest.dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit());
        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => { eprintln!("[plugins] failed to start {}: {}", id, e); return; }
        };
        let stdin = child.stdin.take().expect("piped stdin");
        let stdout = child.stdout.take().expect("piped stdout");

        let proc = Arc::new(PluginProc {
            id: id.clone(),
            name: manifest.name.clone(),
            tools: Mutex::new(manifest.tools.clone()),
            events: Mutex::new(manifest.events.clone()),
            stdin: Mutex::new(stdin),
            pending: Mutex::new(HashMap::new()),
            next_call: AtomicU64::new(0),
            alive: AtomicBool::new(true),
            child: Mutex::new(Some(child)),
        });
        self.plugins.lock().unwrap().push(proc.clone());

        // Event fan-out thread (only if manifest declared events).
        if !manifest.events.is_empty() {
            let (tx, rx): (mpsc::Sender<Event>, mpsc::Receiver<Event>) = mpsc::channel();
            if !self.client.add_event_sink(id.clone(), tx) {
                eprintln!("[plugins] duplicate event sink for {}", id);
            }
            let p = proc.clone();
            thread::spawn(move || {
                for ev in rx {
                    if !p.wants_event(&ev.kind) { continue; }
                    let msg = format!(
                        r#"{{"type":"event","kind":{},"data":{},"timestamp":{}}}"#,
                        jstr(&ev.kind), jstr(&ev.data), ev.timestamp
                    );
                    if p.send(&msg).is_err() { break; }
                }
            });
        }

        // Reader thread.
        let host = self.clone();
        let p = proc.clone();
        thread::spawn(move || host.read_loop(p, stdout));

        // Reaper thread.
        let p = proc.clone();
        let pid = id.clone();
        let client = self.client.clone();
        thread::spawn(move || {
            if let Some(mut c) = p.child.lock().unwrap().take() { let _ = c.wait(); }
            p.alive.store(false, Ordering::Relaxed);
            client.remove_event_sink(&pid);
            eprintln!("[plugins] {} exited", pid);
        });

        let hello = format!(
            r#"{{"type":"hello","id":{},"name":{},"version":{},"config":{{}}}}"#,
            jstr(&id), jstr(&manifest.name), jstr(&manifest.version)
        );
        if let Err(e) = proc.send(&hello) { eprintln!("[plugins] hello to {} failed: {}", id, e); }
    }

    fn read_loop(self: Arc<Self>, p: Arc<PluginProc>, stdout: ChildStdout) {
        let mut reader = BufReader::new(stdout);
        let mut line = String::new();
        loop {
            line.clear();
            match reader.read_line(&mut line) {
                Ok(0) => break,
                Ok(_) => {}
                Err(e) => { eprintln!("[plugins] {} read error: {}", p.id, e); break; }
            }
            let t = line.trim();
            if t.is_empty() { continue; }
            let msg = match parse(t) {
                Ok(v) => v,
                Err(e) => { eprintln!("[plugins] {} bad message: {} ({})", p.id, e, t); continue; }
            };
            let typ = msg.get("type").and_then(|v| v.as_str()).unwrap_or("");
            match typ {
                "register" => {
                    p.register_tools(tools_from_json(msg.get("tools")));
                    p.subscribe_events(events_from_json(msg.get("events")));
                }
                "tool_result" => {
                    let id = msg.get("id").and_then(|v| v.as_str()).unwrap_or("");
                    let result = msg.get("content").map(|v| v.to_text())
                        .or_else(|| msg.get("result").map(|v| v.to_text()))
                        .unwrap_or_else(|| "null".into());
                    if let Some(tx) = p.pending.lock().unwrap().remove(id) { let _ = tx.send(result); }
                }
                "event_subscribe" => p.subscribe_events(events_from_json(msg.get("events"))),
                "host_call" => {
                    let id = json_str(&msg, "id");
                    let method = json_str(&msg, "method");
                    let params = msg.get("params").cloned().unwrap_or(Json::Obj(vec![]));
                    let result = self.host_call(&method, &params);
                    let ok = result.contains("\"ok\":true") || (result.starts_with('{') && !result.contains("\"ok\":false") && !result.contains("\"error\""));
                    let reply = format!(
                        r#"{{"type":"host_result","id":{},"ok":{},"result":{}}}"#,
                        jstr(&id), ok, result
                    );
                    let _ = p.send(&reply);
                }
                "log" => {
                    let level = json_str(&msg, "level");
                    let level = if level.is_empty() { "info" } else { &level };
                    eprintln!("[plugin:{} {}] {}", p.id, level, json_str(&msg, "message"));
                }
                _ => eprintln!("[plugins] {} unknown message type {}", p.id, typ),
            }
        }
        p.alive.store(false, Ordering::Relaxed);
        self.client.remove_event_sink(&p.id);
    }

    fn host_call(&self, method: &str, params: &Json) -> String {
        let c = &self.client;
        let gs = |k: &str| params.get(k).and_then(|v| v.as_str()).unwrap_or("");
        let gi = |k: &str, d: i64| params.get(k).and_then(|v| v.as_f64()).map(|v| v as i64).unwrap_or(d);
        let gf = |k: &str, d: f64| params.get(k).and_then(|v| v.as_f64()).unwrap_or(d);
        let gb = |k: &str, d: bool| params.get(k).and_then(|v| v.as_bool()).unwrap_or(d);
        match method {
            "status" => c.status(),
            "connect" => {
                c.set_host(gs("host").to_string());
                c.set_port(gi("port", 6567) as u16);
                if !gs("name").is_empty() { c.set_name(gs("name").to_string()); }
                match c.connect() { Ok(_) => c.status(), Err(e) => format!(r#"{{"ok":false,"error":{}}}"#, jstr(&e)) }
            }
            "disconnect" => { c.disconnect(); r#"{"ok":true}"#.into() }
            "send_chat" => format!(r#"{{"ok":{}}}"#, c.send_chat(gs("message"))),
            "move" => format!(r#"{{"ok":{}}}"#, c.move_to(gf("x", 0.0) as f32, gf("y", 0.0) as f32)),
            "shoot" => format!(r#"{{"ok":{}}}"#, c.set_shooting(gb("enabled", false), gf("x", 0.0) as f32, gf("y", 0.0) as f32)),
            "custom_packet" => format!(r#"{{"ok":{}}}"#, c.custom_packet(gs("kind"), gs("contents"), gb("reliable", true))),
            "ping" => match c.ping() { Some(ms) => format!(r#"{{"ok":true,"latency_ms":{}}}"#, ms), None => r#"{"ok":false}"#.into() },
            // Compact full tile grid: each tile is [floor_lo, floor_hi, block_lo, block_hi].
            // Base64-encoded, row-major (y * width + x). For map-render plugins.
            "get_tiles" => {
                let w = c.world();
                let mut raw = Vec::with_capacity(w.tiles.len() * 4);
                for t in &w.tiles {
                    raw.push((t.floor_id & 0xFF) as u8);
                    raw.push(((t.floor_id >> 8) & 0xFF) as u8);
                    raw.push((t.block_id & 0xFF) as u8);
                    raw.push(((t.block_id >> 8) & 0xFF) as u8);
                }
                format!(
                    r#"{{"ok":true,"width":{},"height":{},"count":{},"encoding":"floor16+block16","data":{}}}"#,
                    w.width, w.height, w.tiles.len(), jstr(&b64(&raw))
                )
            }
            "trigger" => {
                let name = gs("name");
                match self.trigger.lock().unwrap().as_ref() {
                    Some(f) => f(name, params),
                    None => r#"{"ok":false,"error":"no trigger callback"}"#.into(),
                }
            }
            _ => format!(r#"{{"ok":false,"error":{}}}"#, jstr(&format!("unknown host method: {}", method))),
        }
    }

    /// All plugin tool descriptors as (name, description, input_schema-json).
    pub fn tool_descriptors(&self) -> Vec<(String, String, String)> {
        let mut out = vec![];
        for p in self.plugins.lock().unwrap().iter() {
            for t in p.tools.lock().unwrap().iter() {
                out.push((t.name.clone(), t.description.clone(), t.input_schema.clone()));
            }
        }
        out
    }

    /// Route a tool call to its owning plugin. None if not a plugin tool.
    pub fn call(&self, name: &str, args: &Json) -> Option<String> {
        for p in self.plugins.lock().unwrap().iter() {
            let found = p.tools.lock().unwrap().iter().any(|t| t.name == name);
            if found { return Some(p.call_tool(name, args, Duration::from_secs(30))); }
        }
        None
    }

    pub fn list_info(&self) -> Vec<String> {
        self.plugins.lock().unwrap().iter().map(|p| {
            format!("{}:{}", p.id, if p.alive.load(Ordering::Relaxed) { "alive" } else { "dead" })
        }).collect()
    }

    pub fn shutdown(&self) {
        for p in self.plugins.lock().unwrap().iter() { let _ = p.send(r#"{"type":"shutdown"}"#); }
    }
}
