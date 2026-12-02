// Synthetic-host self-test: spawns map_renderer.py, answers get_tiles with a
// generated grid, forces a render via map_render_now, verifies the PNG.
const { spawn } = require('child_process');
const path = require('path');
const fs = require('fs');

const dir = __dirname;
const out = path.join(dir, 'out');
try { fs.rmSync(out, { recursive: true, force: true }); } catch (e) {}

const py = spawn('python', ['map_renderer.py'], { cwd: dir, stdio: ['pipe', 'pipe', 'pipe'] });
let buf = '';
let toolResultResolve = null;
const toolResult = new Promise((r) => { toolResultResolve = r; });

// Synthetic 60x40 map, tiles = floor16+block16 row-major
const W = 60, H = 40;
const raw = Buffer.alloc(W * H * 4);
for (let y = 0; y < H; y++) {
  for (let x = 0; x < W; x++) {
    const i = (y * W + x) * 4;
    const floor = (x + y) % 7;
    const block = (x % 17 === 0 && y % 11 === 0) ? (x + 3) : 0;
    raw[i] = floor & 0xff; raw[i + 1] = (floor >> 8) & 0xff;
    raw[i + 2] = block & 0xff; raw[i + 3] = (block >> 8) & 0xff;
  }
}
const tilesB64 = raw.toString('base64');

py.stdout.on('data', (c) => {
  buf += c.toString();
  let i;
  while ((i = buf.indexOf('\n')) >= 0) {
    const line = buf.slice(0, i).trim(); buf = buf.slice(i + 1);
    if (!line) continue;
    let m;
    try { m = JSON.parse(line); } catch (e) { console.log('BAD plugin line:', line); continue; }
    if (m.type === 'host_call') {
      let result = { ok: false };
      if (m.method === 'get_tiles') {
        result = { ok: true, width: W, height: H, count: W * H,
                   encoding: 'floor16+block16', data: tilesB64 };
      }
      py.stdin.write(JSON.stringify({ type: 'host_result', id: m.id, ok: true, result }) + '\n');
    } else if (m.type === 'tool_result' && m.id === 't1') {
      toolResultResolve(m);
    } else if (m.type === 'log') {
      console.log('  [plugin]', m.message);
    }
  }
});
py.stderr.on('data', (d) => process.stderr.write('[py-err] ' + d));

(async () => {
  py.stdin.write(JSON.stringify({ type: 'hello', id: 'map_renderer' }) + '\n');
  await new Promise(r => setTimeout(r, 200));
  py.stdin.write(JSON.stringify({ type: 'tool_call', id: 't1', tool: 'map_render_now', arguments: {} }) + '\n');
  const result = await Promise.race([
    toolResult,
    new Promise(r => setTimeout(() => r(null), 12000)),
  ]);
  console.log('tool_result:', result ? result.content : 'TIMEOUT');
  const png = path.join(out, 'map_latest.png');
  if (!fs.existsSync(png)) { console.log('FAIL: no PNG produced'); py.kill(); process.exit(1); }
  const b = fs.readFileSync(png);
  const isPng = b.slice(0, 8).equals(Buffer.from([0x89,0x50,0x4e,0x47,0x0d,0x0a,0x1a,0x0a]));
  const w = b.readUInt32BE(16), h = b.readUInt32BE(20);
  console.log('PNG signature ok:', isPng);
  console.log('PNG dimensions:', w + 'x' + h);
  console.log('PNG bytes:', b.length);
  console.log('history files:', fs.existsSync(out) ? fs.readdirSync(out).filter(f=>f.endsWith('.png')).length : 0);
  py.kill();
  process.exit(isPng && w === 400 && h === 400 ? 0 : 1);
})().catch(e => { console.error(e); py.kill(); process.exit(1); });
