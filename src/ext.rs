//! Native (in-process) extension framework.
//!
//! Unlike the external-process plugins in `plugin.rs`, native extensions are
//! Rust modules compiled into the binary. They are registered with the host
//! and get **direct** access to the `Client`, so they can read world state,
//! players, tiles, etc. without any NDJSON/base64 round-trip.
//!
//! To add an extension: implement [`NativeExtension`] and register it in
//! `main.rs` with `NativeHost::register`.

use crate::client::Client;
use crate::mcp::Json;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// A tool exposed by a native extension.
pub struct ToolDesc {
    pub name: String,
    pub description: String,
    pub input_schema: String,
}

impl ToolDesc {
    pub fn new(name: &str, description: &str, input_schema: &str) -> Self {
        Self { name: name.into(), description: description.into(), input_schema: input_schema.into() }
    }
}

/// Implement this trait to write a Rust extension.
pub trait NativeExtension: Send + Sync {
    fn id(&self) -> &str;
    fn tools(&self) -> Vec<ToolDesc>;
    /// Handle a tool call. `args` is the raw MCP arguments object.
    fn call(&self, name: &str, args: &Json, client: &Arc<Client>) -> String;

    /// Optional: receive client events (non-blocking, called from the event source).
    fn on_event(&self, _kind: &str, _data: &str, _client: &Arc<Client>) {}

    /// Optional: periodic tick interval. Return None to disable ticking.
    /// Called every check, so the value may change at runtime.
    fn tick_secs(&self) -> Option<u64> { None }
    fn on_tick(&self, _client: &Arc<Client>) {}
}

/// Owns native extensions and routes traffic to them.
pub struct NativeHost {
    client: Arc<Client>,
    exts: Vec<Arc<dyn NativeExtension>>,
}

impl NativeHost {
    pub fn new(client: Arc<Client>) -> Self { Self { client, exts: vec![] } }

    pub fn register(&mut self, ext: Arc<dyn NativeExtension>) {
        eprintln!("[ext] registered native extension {}", ext.id());
        self.exts.push(ext);
    }

    pub fn tool_descriptors(&self) -> Vec<(String, String, String)> {
        self.exts.iter().flat_map(|e| e.tools())
            .map(|t| (t.name, t.description, t.input_schema))
            .collect()
    }

    /// Route a tool call. None if no native extension owns the tool.
    pub fn call(&self, name: &str, args: &Json) -> Option<String> {
        for e in &self.exts {
            if e.tools().iter().any(|t| t.name == name) {
                return Some(e.call(name, args, &self.client));
            }
        }
        None
    }

    pub fn on_event(&self, kind: &str, data: &str) {
        for e in &self.exts { e.on_event(kind, data, &self.client); }
    }

    /// Start the background ticker for extensions that requested periodic work.
    pub fn start_timer(self: &Arc<Self>) {
        let host = self.clone();
        std::thread::spawn(move || {
            let mut last: Vec<Instant> = host.exts.iter().map(|_| Instant::now()).collect();
            loop {
                std::thread::sleep(Duration::from_millis(500));
                for (i, e) in host.exts.iter().enumerate() {
                    if let Some(secs) = e.tick_secs() {
                        if secs > 0 && last[i].elapsed() >= Duration::from_secs(secs) {
                            last[i] = Instant::now();
                            e.on_tick(&host.client);
                        }
                    }
                }
            }
        });
    }

    pub fn list_info(&self) -> Vec<String> {
        self.exts.iter().map(|e| format!("{}:native", e.id())).collect()
    }
}
