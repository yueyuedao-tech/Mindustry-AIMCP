#!/usr/bin/env python3
"""Example Mindustry-AIMCP external plugin.

Speaks NDJSON on stdin/stdout. See PLUGIN_PROTOCOL.md for the full spec.
Demonstrates: tool calls, event hooks, host_call (incl. trigger), and log.
"""
import json
import sys

seen_events = []


def send(obj):
    sys.stdout.write(json.dumps(obj, ensure_ascii=False) + "\n")
    sys.stdout.flush()


def log(msg, level="info"):
    send({"type": "log", "level": level, "message": msg})


def host_call(method, params=None, req_id="r1"):
    """Call into the host and return the result (blocking)."""
    send({"type": "host_call", "id": req_id, "method": method, "params": params or {}})
    # Read messages until our host_result arrives; handle anything else inline.
    while True:
        line = sys.stdin.readline()
        if not line:
            return {"ok": False, "error": "host closed"}
        msg = json.loads(line)
        if msg.get("type") == "host_result" and msg.get("id") == req_id:
            return msg.get("result")
        handle(msg)


def tool_call_handler(msg):
    call_id = msg.get("id")
    tool = msg.get("tool")
    args = msg.get("arguments", {})
    if tool == "plugin_echo":
        content = {"ok": True, "echo": args.get("text", "")}
    elif tool == "plugin_chat_greet":
        who = args.get("who", "world")
        result = host_call("send_chat", {"message": f"Hello, {who}! from plugin"}, req_id="g1")
        content = {"ok": True, "host_result": result}
    elif tool == "plugin_seen_events":
        content = {"ok": True, "count": len(seen_events), "events": list(seen_events)}
    elif tool == "plugin_host_status":
        result = host_call("trigger", {"name": "status"}, req_id="s1")
        content = {"ok": True, "host_result": result}
    elif tool == "plugin_custom_packet":
        result = host_call("custom_packet", {"kind": "probe", "contents": "hello", "reliable": False}, req_id="p1")
        content = {"ok": True, "host_result": result}
    else:
        content = {"ok": False, "error": "unknown tool " + str(tool)}
    send({"type": "tool_result", "id": call_id,
          "content": json.dumps(content, ensure_ascii=False)})


def handle(msg):
    typ = msg.get("type")
    if typ == "tool_call":
        tool_call_handler(msg)
    elif typ == "event":
        kind = msg.get("kind")
        data = msg.get("data", "")
        seen_events.append({"kind": kind, "data": data, "timestamp": msg.get("timestamp")})
        log("seen " + str(kind) + ": " + str(data))
    elif typ == "event_subscribe":
        pass
    elif typ == "shutdown":
        log("shutting down")
        sys.exit(0)
    elif typ == "hello":
        log("hello from host, id=" + str(msg.get("id")))


def main():
    for line in sys.stdin:
        line = line.strip()
        if not line:
            continue
        try:
            msg = json.loads(line)
        except Exception as e:
            log("bad JSON: " + str(e), "warn")
            continue
        handle(msg)


if __name__ == "__main__":
    main()
