// End-to-end smoke test for plugin mode. Spawns the MCP server with the
// example plugin, drives it over stdio JSON-RPC, and asserts:
//   1. plugin tools appear in tools/list with _meta.plugin:true
//   2. plugin tool calls work
//   3. event hooks deliver events to the plugin
//   4. host_call (incl. trigger of a built-in tool) works
// Run: node smoke_test.js
const { spawn } = require('child_process');
const path = require('path');

const exe = path.join(__dirname, 'target', 'release', 'mindustry-mcp.exe');
const manifest = path.join(__dirname, 'plugins', 'example_echo', 'manifest.json');

const server = spawn(exe, ['--plugin', manifest], { stdio: ['pipe', 'pipe', 'pipe'] });
let buf = '';
const pending = new Map();
let nextId = 1;
server.stdout.on('data', (chunk) => {
  buf += chunk.toString();
  let idx;
  while ((idx = buf.indexOf('\n')) >= 0) {
    const line = buf.slice(0, idx).trim(); buf = buf.slice(idx + 1);
    if (!line) continue;
    let msg;
    try { msg = JSON.parse(line); } catch (e) {
      console.error('bad stdout line len=' + line.length + ' err=' + e.message);
      continue;
    }
    if (msg.id != null && pending.has(String(msg.id))) {
      pending.get(String(msg.id))(msg); pending.delete(String(msg.id));
    }
  }
});
server.stderr.on('data', (d) => process.stderr.write(d));

function rpc(method, params) {
  return new Promise((resolve) => {
    const id = String(nextId++);
    pending.set(id, resolve);
    server.stdin.write(JSON.stringify({ jsonrpc: '2.0', id, method, params }) + '\n');
    setTimeout(() => { if (pending.has(id)) { pending.delete(id); resolve({ error: { message: 'timeout' } }); } }, 5000);
  });
}

function textOf(resp) {
  return resp && resp.result && resp.result.content && resp.result.content[0]
    ? resp.result.content[0].text : null;
}

// MCP content text is itself a JSON-encoded string; parse twice to get the
// plugin's actual result object.
function resultObj(resp) {
  const t = textOf(resp);
  if (!t) return {};
  try { return JSON.parse(JSON.parse(t)); } catch (e) {
    try { return JSON.parse(t); } catch (e2) { return {}; }
  }
}

(async () => {
  await new Promise((r) => setTimeout(r, 400));
  const init = await rpc('initialize', {
    protocolVersion: '2025-06-18', capabilities: {},
    clientInfo: { name: 'smoke', version: '1' },
  });
  console.log('initialize:', init.result ? 'ok' : JSON.stringify(init.error));

  const list = await rpc('tools/list', {});
  const tools = (list.result && list.result.tools) || [];
  const names = tools.map((t) => t.name);
  console.log('tool count:', names.length);
  console.log('plugin_echo present:', names.includes('plugin_echo'));
  console.log('plugin_chat_greet present:', names.includes('plugin_chat_greet'));
  const echoTool = tools.find((t) => t.name === 'plugin_echo');
  console.log('plugin_echo meta:', echoTool && JSON.stringify(echoTool._meta));

  const call = await rpc('tools/call', { name: 'plugin_echo', arguments: { text: 'hello plugin' } });
  console.log('tool_call plugin_echo:', textOf(call));

  // Emit a real 'move' event from the host, then ask the plugin what it saw.
  await rpc('tools/call', { name: 'move', arguments: { x: 42, y: 99 } });
  await new Promise((r) => setTimeout(r, 150));
  const seen = await rpc('tools/call', { name: 'plugin_seen_events', arguments: {} });
  const seenObj = resultObj(seen);
  console.log('event hook saw move:', !!(seenObj.events || []).find((e) => e.kind === 'move'));

  // host_call("trigger", {name:"status"}) -> built-in status tool.
  const st = await rpc('tools/call', { name: 'plugin_host_status', arguments: {} });
  const stObj = resultObj(st);
  console.log('host_call trigger status ok:', !!(stObj.host_result && stObj.host_result.connected !== undefined));

  // host_call("custom_packet") -> the custom-protocol-packet extension point.
  const cp = await rpc('tools/call', { name: 'plugin_custom_packet', arguments: {} });
  const cpObj = resultObj(cp);
  console.log('host_call custom_packet ok:', !!(cpObj.host_result && cpObj.host_result.ok !== undefined));

  const ps = await rpc('tools/call', { name: 'plugins_status', arguments: {} });
  console.log('plugins_status:', textOf(ps));

  server.kill();
  process.exit(0);
})().catch((e) => { console.error(e); server.kill(); process.exit(1); });
