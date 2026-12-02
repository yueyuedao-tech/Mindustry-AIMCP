// Drive the MCP host: connect to the live server, wait for world load, then
// call the native map_render_now tool (Rust extension, no Python).
const { spawn } = require('child_process');
const path = require('path');
const fs = require('fs');

const exe = path.join(__dirname, 'target', 'release', 'mindustry-mcp.exe');
const server = process.argv[2] || 'new.xem8k5.top';
const port = parseInt(process.argv[3] || '6567', 10);
const child = spawn(exe, [], { stdio: ['pipe', 'pipe', 'pipe'] });
let buf = ''; const pending = new Map(); let n = 1;
child.stdout.on('data', c => {
  buf += c; let i;
  while ((i = buf.indexOf('\n')) >= 0) {
    const l = buf.slice(0, i).trim(); buf = buf.slice(i + 1);
    if (!l) continue;
    try { const m = JSON.parse(l); if (m.id != null && pending.has(String(m.id))) { pending.get(String(m.id))(m); pending.delete(String(m.id)); } } catch (e) {}
  }
});
child.stderr.on('data', d => { if (/\[ext|\[event\] (world_loaded|connected)/.test(d.toString())) process.stderr.write(d); });
function rpc(method, params) { return new Promise(r => { const id = String(n++); pending.set(id, r); child.stdin.write(JSON.stringify({ jsonrpc: '2.0', id, method, params }) + '\n'); setTimeout(() => { if (pending.has(id)) { pending.delete(id); r({ error: { message: 'timeout' } }); } }, 15000); }); }
function t(r) { return r && r.result && r.result.content && r.result.content[0] ? r.result.content[0].text : JSON.stringify(r); }
const sleep = ms => new Promise(r => setTimeout(r, ms));
(async () => {
  await sleep(300);
  await rpc('initialize', { protocolVersion: '2025-06-18', capabilities: {}, clientInfo: { name: 'native-render', version: '1' } });
  const list = await rpc('tools/list', {});
  console.log('native tools:', list.result.tools.map(x => x.name).filter(x => x.startsWith('map_')).join(','));
  await rpc('tools/call', { name: 'connect', arguments: { host: server, port, name: 'MapBotRust' } });
  let loaded = false;
  for (let i = 0; i < 30; i++) {
    await sleep(1000);
    const w = await rpc('tools/call', { name: 'get_world', arguments: {} });
    let o = {}; try { o = JSON.parse(t(w)); } catch (e) {}
    if (i % 5 === 0) console.log('  poll', i, 'loaded=' + o.world_loaded, 'tiles=' + o.tiles);
    if (o.world_loaded && o.tiles > 0) { loaded = true; break; }
  }
  if (!loaded) { console.log('WORLD DID NOT LOAD'); child.kill(); process.exit(2); }
  const r = await rpc('tools/call', { name: 'map_render_now', arguments: {} });
  console.log('render:', t(r));
  const png = path.join(__dirname, 'map_out', 'map_latest.png');
  if (fs.existsSync(png)) {
    const b = fs.readFileSync(png);
    console.log('PNG:', png, 'bytes=' + b.length, 'dims=' + b.readUInt32BE(16) + 'x' + b.readUInt32BE(20));
  } else console.log('NO PNG');
  child.kill(); process.exit(0);
})().catch(e => { console.error(e); child.kill(); process.exit(1); });
