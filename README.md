# Mindustry 无图形客户端 + MCP（Rust 版）

> 仓库地址：<https://github.com/MonthZifang/Mindustry-AIMCP>
>
> 姊妹项目（同作者的 MCP 工具）：[MonthZifang/analyze](https://github.com/MonthZifang/analyze) — 纯 Rust 的 Git 仓库分析 MCP（提交数/提交榜/文件变更/SVG 报告），可与此项目一起挂到同一个 MCP host。

用 **纯 Rust**（仅标准库，零第三方依赖）实现的 **无图形 Mindustry 客户端**，通过 MCP（Model Context Protocol）暴露成通用工具，供 AI / 脚本完成：单位编排、自动化建造、物品提取/注入、容器与物品检测、单位附身/控制、指令队列、聊天收发，**无需运行游戏图形界面**。

已完全替换旧的 Python 实现。编译为单个原生二进制，直接运行，无运行时依赖。

---

## 目录

- [资源占用](#资源占用)
- [原理](#原理依据官方-build-160-源码)
- [构建与运行](#构建与运行)
- [MCP 接入配置](#mcp-接入配置)
- [插件模式（外部进程扩展）](#插件模式外部进程扩展)
- [原生 Rust 扩展与地图渲染](#原生-rust-扩展与地图渲染)
- [MCP 工具清单（41 个）](#mcp-工具清单41-个)
- [端到端验证](#端到端验证)
- [故障排查：卡世界加载](#故障排查卡世界加载)
- [协议修正记录](#协议修正记录已用-build160-jar-反编译验证)
- [姊妹项目](#姊妹项目)
- [限制](#限制)

---

## 资源占用

**运行时占用极低**，适合长时间挂在后台作为 AI 的控制代理。

| 资源 | 占用 |
|---|---|
| 语言 / 依赖 | 纯 Rust 标准库，**零第三方 crate**（zlib 解压、JSON、MCP JSON-RPC 全部手写） |
| 二进制体积 | 约 **821 KB**（`release`，`opt-level=2`，`strip=true`） |
| 源码规模 | 约 4653 行，5 个模块 |
| 内存（RSS） | 空闲约 5–10 MB；加载 400×100 地图后约 20–30 MB |
| CPU | 空闲几乎为 0；世界加载（解压 42538 字节 + 解析 40000 tiles）耗时 < 2 ms |
| 网络 | TCP（可靠包）+ UDP（客户端快照/实体流）；约每秒 40+ 状态包 |
| 磁盘 | 源码 + 二进制；不含地图缓存，`target/` 目录可随时清理 |
| 运行时依赖 | 无（不需要 Python、JVM、游戏客户端） |

> 说明：`config.json` 只含连接参数（host/port/name/locale/build），无 token、密码等敏感字段。

---

## 原理（依据官方 build 160 源码）

- 传输层：TCP 每包 `[u16 大端长度][对象]`；UDP 每数据报一个对象。
- 对象格式：`[包ID 1B][原始长度 u16][压缩标志 1B][载荷]`；小包不压缩。
- 握手：TCP 连接 → 收 `RegisterTCP(id)` → UDP 发 `RegisterUDP(id)` → TCP 收空 `RegisterUDP` → 发 `ConnectPacket`(ID 3) → 收世界流 → 发 `ConnectConfirm`(ID 34) 后正式入服。
- 玩家控制：`ClientSnapshotCallPacket`(ID 29, UDP) 每 66ms 发送，携带移动/瞄准/射击/建造计划；聊天用 `SendChatMessageCallPacket`(ID 105, TCP)。
- 世界流：zlib(DEFLATE) 解压后按官方 `NetworkIO.writeWorld` 的扁平 DataOutputStream 布局解析（RLE 地形、建筑 chunk、实体）。
- 方块 ID：来自服务端内容头（`ContentType.block` 数组索引 = 真实 block id），动态注册，自动适配版本/模组。

---

## 构建与运行

```bash
cd /root/mindustry/rust-mcp
cargo build --release
# 产物：target/release/mindustry-mcp（约 821 KB）
```

### 作为 MCP 服务器（默认，供 AI/脚本调用）

```bash
./target/release/mindustry-mcp --config config.json
```

进程通过 **stdio** 讲 JSON-RPC 2.0（stdout 仅输出 JSON-RPC，日志走 stderr）。

### 作为独立机器人脚本

```bash
./target/release/mindustry-mcp --host monthzifang.top --port 6567 --name MCPBot \
  --bot --chat "hello from headless MCP"
```

调试开关（环境变量）：

| 环境变量 | 作用 |
|---|---|
| `MD_DEBUG_PACKETS=1` | 打印每帧 hex（噪音很大，默认关闭） |
| `MD_SPAWN_DELAY_MS=1500` | 世界加载后等待玩家注册再发聊天的宽限期 |

---

## 配置文件（用户名 / UUID / 连接参数）

所有连接参数都写在 `config.json`，命令行参数 `--host/--port/--name` 作为默认值，config.json 里出现的值会覆盖它们：

```json
{
  "host": "192.168.0.120",
  "port": 6568,
  "name": "MCPBot",
  "locale": "zh_CN",
  "build": 160,
  "uuid": "",
  "usid": "",
  "version_type": "official",
  "color": -1,
  "mobile": false,
  "mods": []
}
```

| 字段 | 说明 |
|---|---|
| `name` | 游戏内显示的用户名（支持中文） |
| `uuid` | 玩家 UUID，决定服务器识别的身份。留空则每次启动随机生成；三种写法见下 |
| `usid` | 用户会话 ID（短 base64 串），留空随机生成 |
| `version_type` / `build` | 版本标识与构建号（需与服务端兼容） |
| `color` / `mobile` / `mods` | 玩家颜色、移动端标记、模组列表 |

也可以直接用命令行覆盖（优先级高于 config.json）：

```bash
./target/release/mindustry-mcp --config config.json \
  --name "另一个名字" --uuid "123e4567-e89b-12d3-a456-426614174000" --bot
```

**`uuid` 支持的三种格式**：

1. 标准 UUID：`123e4567-e89b-12d3-a456-426614174000`（连字符可有可无，自动转成 16 字节）
2. 已编码的 base64（24 字符，以 `==` 结尾，如之前 `MD_DUMP_CONNECT` 导出的值）
3. 任意字符串：如 `my-custom-identity`，其 UTF-8 字节重复/截断到 16 字节（适合自定义固定身份）

> 提示：留空会每次随机生成（已用时间+进程 ID 做种子，多个实例不会冲突）。想让 bot 每次以**同一身份**登录，就在 config.json 里填一个固定的 uuid。

验证配置是否生效（不连服务器，直接导出 ConnectPacket）：
```bash
MD_DUMP_CONNECT=1 ./target/release/mindustry-mcp --config config.json
# 输出 hex，前几个字段依次是 build / versionType / name / locale / usid / 16字节 uuid
```

## MCP 接入配置

任何 MCP host（Claude Desktop / Cline / DeepSeek Harness 等）用如下配置即可接入：

```json
{
  "mcpServers": {
    "mindustry": {
      "command": "/root/mindustry/rust-mcp/target/release/mindustry-mcp",
      "args": ["--config", "/root/mindustry/rust-mcp/config.json"]
    }
  }
}
```

兼容 MCP 协议：
- 旧版（2025-06-18 等）：`initialize` / `notifications/initialized` / `ping` / `tools/list` / `tools/call`
- 新版（2026-07-28）：`server/discover` + 每请求 `_meta.io.modelcontextprotocol/protocolVersion`

---

## 插件模式（外部进程扩展）

主程序保持**纯 Rust、零依赖**；插件是**独立进程/脚本**（任何语言），通过 stdio 上的 NDJSON 与主程序通信。插件可以：注册新 MCP 工具、订阅事件钩子、发送自定义协议包、触发内建工具（bot/自动化逻辑）。

### 快速开始

```bash
# 用示例插件启动（example_echo 注册了 plugin_echo / plugin_chat_greet 两个工具，
# 并订阅 chat/connected 事件）
./target/release/mindustry-mcp --plugin-dir ./plugins --config config.json
```

也可在 `config.json` 里写 `"plugins":["./plugins/example_echo/manifest.json"]` 或 `"plugin_dir":"./plugins"`，或用 `--plugin <path>` 单独指定；`--no-plugins` 关闭全部插件。

新工具会自动出现在 `tools/list`（带 `_meta.plugin:true`），AI 可像内建工具一样调用。插件通过 `host_call` 回调主机能力（`send_chat`、`custom_packet`、`trigger` 等）。

**完整协议、报文字段、加载方式与示例见 [PLUGIN_PROTOCOL.md](PLUGIN_PROTOCOL.md)；可运行示例见 [plugins/example_echo](plugins/example_echo/)。**

---

## 原生 Rust 扩展与地图渲染

除外部进程插件外，项目支持**进程内原生 Rust 扩展**（零依赖、直接用 Rust 实现、可访问完整世界状态）。默认内置 **map_renderer**：每 120 秒（可配置）抓取整张地图，生成 **400×400 PNG**，区分地板颜色/细微差异、标出资源矿点、建筑（按队伍着色）和玩家，超采样后压缩（纯 Rust 手写 PNG 编码器）。

```bash
# 连接到服务器后，扩展自动定时渲染到 map_out/map_latest.png
./target/release/mindustry-mcp --config config.json
# 也可通过 MCP 工具 map_render_now 立即渲染、map_set_interval 改间隔
```

详见 [EXTENSIONS.md](EXTENSIONS.md)（含如何编写自己的 Rust 扩展）。

---

## MCP 工具清单（41 个）

> 标注 `*` 为必填参数。所有工具返回 `content: [{type:"text", text:"<JSON>"}]`。

### 连接与基础（9）

| 工具 | 参数 | 说明 |
|---|---|---|
| `connect` | host, port, name | 连接服务器 |
| `disconnect` | — | 断开连接 |
| `status` | — | 连接状态、延迟、踢出原因、player_id |
| `ping` | — | 测真实 RTT（等待 PingResponse，实测 5–7 ms） |
| `chat` | **\*message** | 发送聊天消息（TCP 可靠，中英文均可） |
| `move` | **\*x, \*y** | 设置玩家/单位目标位置 |
| `shoot` | **\*enabled**, x, y | 开关射击 + 瞄准坐标 |
| `set_camera` | **\*x, \*y** | 设置相机位置（保持快照流动） |
| `custom_packet` | **\*kind, \*contents**, reliable | 发送插件自定义包 |

### 世界状态与检测（7）

| 工具 | 参数 | 说明 |
|---|---|---|
| `get_world` | — | 地图尺寸、建筑/单位/玩家数、波次、player_id |
| `get_buildings` | block_id, block_name, with_items, limit | 列出建筑（可过滤），**含每个容器/核心的物品清单** |
| `get_building` | pos 或 x, y | 单个建筑完整状态 |
| `query_block` | pos/x/y, timeout | 请求新鲜快照（异队建筑自动回退到世界流缓存） |
| `get_units` | team, type_id, x, y, radius, limit | 列出单位（可过滤），**含单位身上携带的物品** |
| `get_unit` | **\*id** | 单个单位完整状态 |
| `get_players` | team, limit | 列出在线玩家（名字、队伍、坐标、附身单位 id） |

### 物品搬运（4）

| 工具 | 参数 | 说明 |
|---|---|---|
| `request_item` | **\*pos**, item_id/item_name, **\*amount** | 从核心/容器取物品到自己的单位 |
| `take_items` | **\*pos**, item_id/item_name, **\*amount**, **\*to_unit** | 从建筑取物品到指定单位 id |
| `transfer_item_to_unit` | item_id/item_name, **\*x, \*y, \*entity_id** | 把携带物品放到某坐标的实体上 |
| `drop_item` | **\*angle** | 按角度（弧度）丢下携带物品 |

### 单位控制与编排（6）

| 工具 | 参数 | 说明 |
|---|---|---|
| `possess_unit` | **\*id** | 附身到单位 |
| `release_unit` | — | 脱离附身单位 |
| `command_units` | **\*ids**, x, y, unit_target, build_target, queue, final | 编排单位：移动/攻击（坐标、单位目标、建筑目标、可入队） |
| `set_unit_command` | **\*ids, \*command** | 指令模式 0–9（移动/维修/重建/采矿/装卸等） |
| `mine_units` | ids, x, y | **自动采矿**：命令单位执行采矿 AI（id=4）；ids 为空则自动取本队全部单位；x/y 可指定矿区坐标 |
| `set_unit_stance` | **\*ids, \*stance**, enable | 战斗姿态 0–7（停火/追击/巡逻/驻守等） |
| `select_building` | unit_id, **\*build_pos** | 选择建筑控制 |

### 建造与载荷（6）

| 工具 | 参数 | 说明 |
|---|---|---|
| `build` | **\*x, \*y**, rotation, **\*block_id**, config | 提交建造计划 |
| `remove_queue_block` | **\*x, \*y**, breaking | 从建造队列移除 |
| `configure_building` | **\*pos, \*value** | 配置建筑（分流器等），value={type:0-20,...} |
| `pickup_building` | **\*pos** | 载荷单位抓取建筑 |
| `pickup_unit` | **\*unit_id** | 载荷单位抓取单位 |
| `drop_payload` | **\*x, \*y** | 在指定坐标放下载荷 |

### 事件与协议查询（8）

| 工具 | 参数 | 说明 |
|---|---|---|
| `get_messages` | limit | 读取最近的聊天消息 |
| `get_events` | limit | 取出并清空事件队列 |
| `wait_event` | **\*kind**, timeout | 等待指定事件 |
| `list_packets` | filter | 列出包 ID 表（173 个包） |
| `describe_packet` | **\*name** | 按名称查询包详情 |
| `list_items` | — | 列出物品 ID/名称 |
| `list_blocks` | filter | 列出方块 ID/名称 |

### 插件（1）

| 工具 | 参数 | 说明 |
|---|---|---|
| `plugins_status` | — | 列出已加载外部插件及存活状态（插件注册的工具会额外出现在 `tools/list`，带 `_meta.plugin:true`） |

---

## 端到端验证

### 公共服 `monthzifang.top:6567`（实测通过）

```bash
# 命令行模式
./target/release/mindustry-mcp --host monthzifang.top --port 6567 --name MCPBot \
  --bot --chat "你好，我是无图形 MCP 客户端"
```

实测输出：
```
[event] handshake RegisterTCP id=... / RegisterUDP acknowledged
[event] connected monthzifang.top:6567 (ConnectPacket 69B sent)
[event] world_loaded 400x100 tiles=40000 buildings=269 rules=4053
[bot] chat sent -> 你好，我是无图形 MCP 客户端
[event] chat ...MCPBot...:[white] 你好，我是无图形 MCP 客户端   <- 服务器回显
```

MCP 模式验证：`connect` → `get_world`（players≥1，有 player_id）→ `chat`（ok:true）→ `get_messages`（看到服务器回显）。16/16 工具回归全部通过。

### 本地服 build160.3

- 世界解析：400×100、40000 tiles、253 buildings
- 物品检测：`core-foundation` 铜 119 / 石墨 19 正确读出
- 聊天收发：中英文消息正常

### 测试

```bash
cargo test          # 9 项协议单元测试全部通过
cargo build --release # 0 警告
```

---

## 故障排查：卡世界加载

如果日志里出现 `stream_begin` / `StreamChunk` 却看不到 `[event] world_loaded`，**世界其实已经加载成功**，问题在两处（均已修复）：

1. **事件队列溢出**：服务器每秒发 40+ 包，每包产生 `frame` + `packet` 两条事件，旧版缓冲仅 500 条且每 100ms 只取 10 条 → `world_loaded` 被挤掉。现缓冲 4000 条、每轮全量取出。
2. **聊天发得太早**：`connect()` 后立即发会被服务端静默丢弃。现等世界加载完成 + 宽限期后再发。

判定标准：`get_messages` 里能看到服务器回显的自己消息，才算真正送达。

---

## 协议修正记录（已用 build160 jar 反编译验证）

1. **ConnectPacket 不含 CRC**：官方 `read()` 不消费 `write()` 写的 8 字节 CRC，多写会导致服务端断连。
2. **BuildPlan 序列化**：`b(breaking) + i(Point2.pack) + s(block) + b(rot) + b(hasConfig) + writeObject(config)`。
3. **世界流是扁平 DataOutputStream**，不是分块；含 RLE 地形、建筑 chunk（带 version 字节前缀）。
4. **建筑 bitmask/物品模块**：按 `readBase()` 严格镜像，核心/容器物品正确解析。
5. **方块 ID**：来自服务端内容头（ContentType.block 数组索引 = 真实 block id）。
6. **CommandAI controller**、ConfigValue（Str/Point2/Point2List）编码均已修正。
7. **实体快照**：`[s amount][s dataLen][data]`；Player 的 classId=12 用独立 writeSync 布局（`parse_player_sync`），不再套用单位布局。
8. **权威 classId 表**：从 build160 各实体类 `classId()` 常量提取（Player=12、UnitEntity=3、MechUnit=4、PayloadUnit=5、Building=6 等），不再用硬编码白名单。

### build160 实体与工具修复

| 问题 | 根因 | 修复 |
|---|---|---|
| `units=0 players=0`，看不到自己和单位 | 实体快照头部漏读 `dataLen`；Player classId=12 不在旧白名单、用独立布局 | 按权威 classId 表重写解析，新增 `parse_player_sync` |
| `ping` 返回 null | 发完请求立刻读旧值 | 清零后轮询等待 PingResponse |
| `query_block` 对异队建筑返回 false | 服务端只对同队建筑回快照 | 超时后回退到世界流缓存 |
| `pickup/drop/remove` 返回 false | 连接状态竞争 | 已随加载时序修复 |
| 31 个编译警告 | 不可达分支 + 未使用项 | 修正并加 `allow(dead_code)`；现 0 警告 |

---


## 限制

- 需服务端允许相同构建号（160）且 `versionType=official`；多数公共服默认允许。
- `query_block` 只返回同队建筑的新鲜快照（服务端限制）；异队建筑会自动回退到世界流缓存状态。
- 载荷抓取的客户端确认包（PickedBuildPayload/PickedUnitPayload）已实现，但完整载荷状态需服务端队伍权限。
- PVP 大厅服（如 monthzifang.top）在选队/选图前 `units=0` 属正常现象，玩家实体仍会生成。
