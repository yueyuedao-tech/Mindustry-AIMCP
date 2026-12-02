#!/usr/bin/env python3
"""Mindustry-AIMCP map renderer plugin (stdlib only, no Pillow).

Periodically fetches the full tile grid via host_call("get_tiles") and renders
a 400x400 PNG (configurable), supersampled then box-downscaled for a slightly
sharper look, and compressed with zlib level 9. Speaks the plugin NDJSON
protocol over stdin/stdout.
"""
import base64
import colorsys
import json
import os
import queue
import struct
import sys
import threading
import time
import zlib

HERE = os.path.dirname(os.path.abspath(__file__))

# ----------------------------- config -------------------------------------
DEFAULTS = {
    "interval_seconds": 120,
    "output_size": 400,
    "supersample": 2,
    "png_compress_level": 9,
    "keep_history": True,
    "max_history": 12,
    "output_dir": "out",
    "stretch": False,  # False = preserve aspect ratio (letterbox); True = fill square
}
CFG = dict(DEFAULTS)
try:
    with open(os.path.join(HERE, "config.json"), "r", encoding="utf-8") as f:
        CFG.update(json.load(f))
except Exception:
    pass

OUT_DIR = os.path.join(HERE, CFG["output_dir"])
LATEST = os.path.join(OUT_DIR, "map_latest.png")

state = {
    "last_render": 0.0,
    "last_path": "",
    "last_stats": {},
    "renders": 0,
    "width": 0,
    "height": 0,
}
next_deadline = time.time() + max(10, int(CFG["interval_seconds"]))
stdout_lock = threading.Lock()
in_queue = queue.Queue()
pending = {}  # req_id -> {"event": Event, "result": ...}


def log(msg, level="info"):
    send({"type": "log", "level": level, "message": str(msg)})


def send(obj):
    line = json.dumps(obj, ensure_ascii=False)
    with stdout_lock:
        sys.stdout.write(line + "\n")
        sys.stdout.flush()


def host_call(method, params=None, timeout=40):
    req = "r%d" % (time.time_ns())
    ev = threading.Event()
    slot = {"event": ev, "result": None}
    pending[req] = slot
    send({"type": "host_call", "id": req, "method": method, "params": params or {}})
    if not ev.wait(timeout):
        pending.pop(req, None)
        return {"ok": False, "error": "host_call timeout"}
    return pending.pop(req, {}).get("result")


# ----------------------------- colors -------------------------------------
def floor_color(fid):
    """Deterministic distinct color per floor id."""
    if fid == 0:
        return (18, 18, 24)           # void / air
    h = (fid * 0.61803398875) % 1.0
    s = 0.35 + (fid % 5) * 0.07
    v = 0.30 + (fid % 7) * 0.05
    r, g, b = colorsys.hsv_to_rgb(h, s, v)
    return (int(r * 255), int(g * 255), int(b * 255))


def tile_color(fid, bid):
    base = floor_color(fid)
    if bid > 0:
        # Bright accent for buildings so structures stand out.
        h = (bid * 0.41421356) % 1.0
        r, g, b = colorsys.hsv_to_rgb(h, 0.85, 0.95)
        ar, ag, ab = int(r * 255), int(g * 255), int(b * 255)
        return ((base[0] + ar) // 2, (base[1] + ag) // 2, (base[2] + ab) // 2)
    return base


# ----------------------------- PNG writer ---------------------------------
def png_chunk(tag, data):
    return (struct.pack(">I", len(data)) + tag + data +
            struct.pack(">I", zlib.crc32(tag + data) & 0xFFFFFFFF))


def write_png(path, width, height, rgb_rows, level):
    raw = bytearray()
    for row in rgb_rows:
        raw.append(0)  # filter type 0
        raw.extend(row)
    ihdr = struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0)
    png = (b"\x89PNG\r\n\x1a\n" +
           png_chunk(b"IHDR", ihdr) +
           png_chunk(b"IDAT", zlib.compress(bytes(raw), level)) +
           png_chunk(b"IEND", b""))
    os.makedirs(os.path.dirname(path), exist_ok=True)
    tmp = path + ".tmp"
    with open(tmp, "wb") as f:
        f.write(png)
    os.replace(tmp, path)
    return len(png)


def render():
    res = host_call("get_tiles", {}, timeout=60)
    if not res or not res.get("ok"):
        return {"ok": False, "error": "get_tiles failed", "raw": res}
    w = int(res["width"]); h = int(res["height"])
    data = base64.b64decode(res["data"])
    if len(data) < w * h * 4:
        return {"ok": False, "error": "short tile data"}
    tiles = []
    for i in range(w * h):
        o = i * 4
        fid = data[o] | (data[o + 1] << 8)
        bid = data[o + 2] | (data[o + 3] << 8)
        tiles.append(tile_color(fid, bid))

    size = int(CFG["output_size"])
    ss = max(1, int(CFG["supersample"]))
    big = size * ss

    # Build a big RGB grid: nearest-neighbor scale from map to (big x big),
    # preserving aspect ratio unless stretch=true.
    grid = [[(10, 10, 14) for _ in range(big)] for _ in range(big)]
    if CFG["stretch"]:
        scale_x = big / w
        scale_y = big / h
        for by in range(big):
            sy = min(h - 1, int(by / scale_y))
            row = grid[by]
            for bx in range(big):
                sx = min(w - 1, int(bx / scale_x))
                row[bx] = tiles[sy * w + sx]
    else:
        scale = min(big / w, big / h)
        dw = max(1, int(w * scale)); dh = max(1, int(h * scale))
        ox = (big - dw) // 2; oy = (big - dh) // 2
        for dy in range(dh):
            sy = min(h - 1, int(dy * h / dh))
            for dx in range(dw):
                sx = min(w - 1, int(dx * w / dw))
                grid[oy + dy][ox + dx] = tiles[sy * w + sx]

    # Box-downscale big -> size (averaging ss x ss blocks) for AA sharpness.
    rows = []
    for y in range(size):
        row = bytearray()
        for x in range(size):
            rs = gs = bs = 0
            for yy in range(ss):
                src = grid[y * ss + yy]
                for xx in range(ss):
                    c = src[x * ss + xx]
                    rs += c[0]; gs += c[1]; bs += c[2]
            n = ss * ss
            row.extend((rs // n, gs // n, bs // n))
        rows.append(row)

    nbytes = write_png(LATEST, size, size, rows, int(CFG["png_compress_level"]))
    stamped = ""
    if CFG["keep_history"]:
        stamped = os.path.join(OUT_DIR, "map_%s.png" % time.strftime("%Y%m%d_%H%M%S", time.localtime()))
        try:
            with open(LATEST, "rb") as fsrc, open(stamped, "wb") as fdst:
                fdst.write(fsrc.read())
            _prune_history()
        except Exception:
            stamped = ""
    state.update({
        "last_render": time.time(),
        "last_path": LATEST,
        "renders": state["renders"] + 1,
        "width": w, "height": h,
    })
    stats = {"ok": True, "path": LATEST, "history": stamped,
             "map": "%dx%d" % (w, h), "output": "%dx%d" % (size, size),
             "bytes": nbytes, "renders": state["renders"]}
    state["last_stats"] = stats
    return stats


def _prune_history():
    keep = int(CFG["max_history"])
    if keep <= 0:
        return
    try:
        files = sorted(f for f in os.listdir(OUT_DIR)
                       if f.startswith("map_2") and f.endswith(".png"))
        for f in files[:-keep]:
            os.remove(os.path.join(OUT_DIR, f))
    except Exception:
        pass


# ----------------------------- protocol -----------------------------------
def handle_tool(msg):
    global next_deadline
    cid = msg.get("id")
    tool = msg.get("tool")
    args = msg.get("arguments", {})
    global next_deadline
    if tool == "map_render_now":
        content = render()
    elif tool == "map_status":
        content = {"ok": True,
                   "interval_seconds": CFG["interval_seconds"],
                   "last_render": time.strftime("%Y-%m-%d %H:%M:%S", time.localtime(state["last_render"])) if state["last_render"] else None,
                   "renders": state["renders"],
                   "map": "%dx%d" % (state["width"], state["height"]),
                   "output_size": CFG["output_size"],
                   "output_path": LATEST,
                   "last": state["last_stats"]}
    elif tool == "map_set_interval":
        sec = max(10, int(args.get("seconds", 120)))
        CFG["interval_seconds"] = sec
        next_deadline = time.time() + sec
        content = {"ok": True, "interval_seconds": sec}
    else:
        content = {"ok": False, "error": "unknown tool " + str(tool)}
    send({"type": "tool_result", "id": cid,
          "content": json.dumps(content, ensure_ascii=False)})


def dispatch(msg):
    global next_deadline
    t = msg.get("type")
    if t == "host_result":
        slot = pending.get(msg.get("id"))
        if slot:
            slot["result"] = msg.get("result")
            slot["event"].set()
    elif t == "tool_call":
        handle_tool(msg)
    elif t == "event":
        if msg.get("kind") == "world_loaded":
            log("world loaded; will render map")
            next_deadline = time.time() + 3
    elif t == "shutdown":
        log("shutting down")
        sys.exit(0)
    elif t == "hello":
        log("hello id=" + str(msg.get("id")))


def stdin_reader():
    for line in sys.stdin:
        line = line.strip()
        if not line:
            continue
        try:
            msg = json.loads(line)
        except Exception as e:
            log("bad JSON: %s" % e, "warn")
            continue
        # host_result must be resolved off the main loop: render() blocks the
        # main thread inside host_call(), so it cannot dequeue its own reply.
        if msg.get("type") == "host_result":
            slot = pending.get(msg.get("id"))
            if slot:
                slot["result"] = msg.get("result")
                slot["event"].set()
        else:
            in_queue.put(msg)


def main():
    global next_deadline
    threading.Thread(target=stdin_reader, daemon=True).start()
    log("map renderer ready: interval=%ss size=%s ss=%s out=%s" % (
        CFG["interval_seconds"], CFG["output_size"], CFG["supersample"], LATEST))
    while True:
        try:
            msg = in_queue.get(timeout=0.25)
            dispatch(msg)
        except queue.Empty:
            pass
        if time.time() >= next_deadline:
            next_deadline = time.time() + max(10, int(CFG["interval_seconds"]))
            try:
                r = render()
                if r.get("ok"):
                    log("rendered %s (%s bytes)" % (r["path"], r["bytes"]))
                else:
                    log("render skipped: %s" % r.get("error", "?"), "warn")
            except Exception as e:
                log("render error: %s" % e, "error")


if __name__ == "__main__":
    main()
