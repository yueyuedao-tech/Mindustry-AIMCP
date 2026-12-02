# Mindustry-AIMCP 插件协议（外部进程模式）

主程序保持**纯 Rust、零依赖**。插件是独立进程（任何语言均可），通过 **stdio 上的 NDJSON**（每行一个 JSON 对象）与主程序通信。

## 1. 插件清单 manifest.json

插件目录里放一个 `manifest.json`：

```json
{
  "id": "my_plugin",
  "name": "My Plugin",
  "version": "1.0.0",
  "description": "what it does",
  "command": "python",
  "args": ["plugin.py"],
  "events": ["chat", "connected", "world_loaded"],
  "tools": [
    {
      "name": "my_tool",
      "description": "Does something useful.",
      "inputSchema": {
        "type": "object",
        "properties": { "text": { "type": "string" } },
        "required": ["text"]
      }
    }
  ]
}
```

字段说明：

| 字段 | 说明 |
|---|---|
| `id` | 插件唯一标识（重复时第一个生效） |
| `command` / `args` | 启动命令与参数（相对路径按当前工作目录解析，建议用绝对路径） |
| `events` | 订阅的事件类型（见下文），主机把匹配事件推送给你 |
| `tools` | 注册到 MCP `tools/list` 的工具定义（`name` 不得与内建工具重名，否则覆盖内建工具） |

## 2. 加载插件

三种方式，可叠加：

```bash
# 命令行指定单个 manifest 文件 / 目录
mindustry-mcp --plugin plugins/example_echo/manifest.json --config config.json
mindustry-mcp --plugin plugins/example_echo

# 扫描目录（每个子目录含 manifest.json，或独立 *.json 文件）
mindustry-mcp --plugin-dir ./plugins --config config.json

# 禁用所有插件
mindustry-mcp --no-plugins --config config.json
```

`config.json` 中也可写：

```json
{
  "plugins": ["./plugins/example_echo/manifest.json"],
  "plugin_dir": "./plugins",
  "plugin_dirs": ["./plugins"]
}
```

## 3. 报文格式（NDJSON，一行一个 JSON 对象）

### 主机 → 插件

| type | 字段 | 说明 |
|---|---|---|
| `hello` | `id`, `name`, `version`, `config` | 进程启动后主机发出 |
| `tool_call` | `id`, `tool`, `arguments` | 调用你注册的工具；必须回 `tool_result` |
| `event` | `kind`, `data`, `timestamp` | 订阅的事件到达 |
| `host_result` | `id`, `ok`, `result` | 对 `host_call` 的应答 |
| `shutdown` | — | 主程序退出，请清理并退出 |

### 插件 → 主机

| type | 字段 | 说明 |
|---|---|---|
| `register` | `tools`, `events` | 运行时追加工具/事件订阅（与 manifest 等价） |
| `tool_result` | `id`, `content` | `content` 是**工具返回的 JSON 文本字符串**（会原样作为 MCP tool 结果返回） |
| `event_subscribe` | `events` | 运行时追加事件订阅 |
| `host_call` | `id`, `method`, `params` | 调用主机能力，见下表 |
| `log` | `level`, `message` | 打印到主机 stderr |

## 4. 主机能力（host_call 的 method）

| method | params | 返回 |
|---|---|---|
| `status` | — | 客户端状态 JSON |
| `connect` | `host`, `port`, `name` | 连接结果 / 状态 |
| `disconnect` | — | `{ok:true}` |
| `send_chat` | `message` | `{ok:bool}` |
| `move` | `x`, `y` | `{ok:bool}` |
| `shoot` | `enabled`, `x`, `y` | `{ok:bool}` |
| `custom_packet` | `kind`, `contents`, `reliable` | `{ok:bool}`（自定义协议包，扩展点） |
| `ping` | — | `{ok:true,latency_ms:…}` |
| `trigger` | `name`, 其它工具参数 | 调用**内建** MCP 工具并返回其结果 JSON 文本（命令/脚本触发扩展点，不会递归回插件） |

示例：插件里调用内建 `get_world`：

```json
{"type":"host_call","id":"h1","method":"trigger","params":{"name":"get_world"}}
```

主机回：

```json
{"type":"host_result","id":"h1","ok":true,"result":{"connected":true,...,"width":400,...}}
```

## 5. 事件类型（events）

事件来自客户端的 `emit()`，与内建 `get_events` 队列**相互独立**：插件订阅不影响 AI 通过 `get_events` 取事件。常用类型：

`connected`, `disconnected`, `error`, `warning`, `handshake`, `chat`, `kicked`, `world_loaded`, `stream_begin`, `stream_done`, `entities`, `block_snapshot`, `move`, `frame`, `packet`, `tcp_raw`, `state_snapshot`

> 注意：`frame` / `packet` 频率极高（每秒 40+），除非确实需要，否则不要订阅，以免拖慢插件。

## 6. 端到端流程示例

1. 主机启动插件，发送 `hello`。
2. 主机读取 manifest，把 `tools` 合并进 `tools/list`（带 `_meta.plugin:true`）。
3. AI 调用 `tools/call` → 工具名匹配到插件 → 主机发 `tool_call` 给插件。
4. 插件处理并回 `tool_result`（`content` 为 JSON 文本字符串）。
5. 主机把该文本包装成 MCP `content` 返回给 AI。
6. 期间插件可随时 `host_call` 调用主机能力，或被动接收 `event`。

完整可运行示例见 `plugins/example_echo/`。
