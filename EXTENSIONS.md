# 原生 Rust 扩展（Native Extensions）

除了外部进程插件（`PLUGIN_PROTOCOL.md`），本项目还支持**原生 Rust 扩展**：直接用 Rust 编写、编译进二进制、进程内运行。扩展通过 `Client` 直接访问世界状态，无需 NDJSON/base64 往返，零运行时依赖。

## 为什么用原生扩展

- 完全用 Rust，无 Python / 无子进程 / 无序列化开销
- 可直接读取 `world.tiles`（floor/overlay/building）、`players`、`units`
- 与 MCP 工具无缝集成：扩展注册的工具出现在 `tools/list`

## 内置原生扩展：map_renderer

地图渲染扩展**默认启用**，直接读取世界状态并生成**高清 PNG**（默认 1200×1200）：

- **真实地形配色**：floor id 是服务端内容表索引（`sand-floor`=39、`grass`=71、`stone`=33…），按 `block_name()` 识别并赋予贴近游戏的颜色（沙、黑沙、水、金属地板、草、雪、石、熔渣…），未知/modded 地板用稳定的低饱和土色 —— 不再按 ID 瞎映射成抽象色块
- **细微纹理**：每格按坐标加 ±5 确定性明度抖动，平坦地形也有颗粒感（实测 528 种颜色）
- **资源矿点**：`overlay_id` 按 ore 方块名区分（铜/铅/煤/钛/钍/钨/铍各自颜色），62% 混合到地形
- **建筑分类型**：按方块名分类画不同图标 —— 核心=金色大菱形、炮塔=圆环、墙=实心块、传送带=箭头、仓库=十字、生产=琥珀核心、发电=青色核心、其它=队伍色方块；每座建筑都能看清并区分类型
- **玩家按单位类型**：把玩家映射到其驾驶的单位（`unit_id` → `type_id`），按单位类型画不同图标 —— 地面=菱形、空中=带翼圆、海海军=船形椭圆、核心=金框方块；每种单位有独立颜色，玩家上方还有红色标记点。`player_list` 含名字/队伍/tile 坐标/单位 id/单位类型
- **超清锐利**：默认按**每格 12 像素**自动计算画布（500×500 地图 → **6000×6000**），**最近邻缩放**让每格成为锐利的方块（不做任何模糊），纯 Rust 手写 PNG 编码器（zlib/DEFLATE + CRC32，固定 Huffman + LZ77）。输出按**地图真实宽高比**裁剪（400×100 地图 → 4800×1200，无黑边）。分辨率可用 `map_set_ppt` 调整（1–32）。

### MCP 工具

| 工具 | 说明 |
|---|---|
| `map_render_now` | 立即渲染，返回路径、地图尺寸、矿点数、建筑数、玩家数与玩家列表 |
| `map_set_interval` | 修改自动渲染间隔（秒，最小 10，默认 120） |
| `map_set_size` | 设置固定输出边长（256–8192）；传 0 切回自动每格像素模式 |
| `map_set_ppt` | 设置自动模式每格像素数（1–32，默认 12；500×500→6000×6000） |
| `map_preview_synthetic` | 离线合成预览图，展示所有建筑/单位图标（无需连服） |

输出：`map_out/map_latest.png`。`world_loaded` 后与定时（默认每 120 秒）自动渲染。启动时可用环境变量 `MD_MAP_PPT`（默认 12）/ `MD_MAP_SIZE`（固定边长，0=自动）/ `MD_MAP_OUT` / `MD_MAP_INTERVAL` 设置。

实测（new.xem8k5.top:6567，500×500 地图）：6000×6000、约 2.4 MB、655 种颜色、2040 矿点、14471 建筑（独立方块可辨）、玩家十字准星标记可辨。

## 内置原生扩展：server_info

`src/server_info.rs`，默认启用，注册两个 MCP 工具：

| 工具 | 说明 |
|---|---|
| `server_info` | 服务器综合信息：在线人数、ping（自动测量）、服务器名/简介/作者、地图宽高、游戏模式（survival/pvp/sandbox/attack/editor）、波次、地图标签、规则摘要、IP 归属地 |
| `ip_lookup` | 查询任意 IP/域名的归属地（国家/省/市/ISP/ASN/经纬度/时区） |

数据来自：世界流的 rules JSON 与地图 tags（在 `Client` 中保存，`world.rs` 的 `WorldStream` 新增 `tags` 字段）；ping 通过 `PingCallPacket` 实测；IP 归属地通过纯 Rust HTTP 请求 `ip-api.com`（零依赖，UTF-8 中文正确）。

实测（monthzifang.top:6567）：服务器名「中转 yzf」、IP 123.55.0.168（中国河南郑州 / Chinanet / AS4134）、ping 16 ms、地图 400×100、模式 survival、波次 18166、在线 1 人。

## 如何写自己的原生扩展

1. 新建 `src/my_ext.rs`，实现 `crate::ext::NativeExtension`：
   ```rust
   use crate::ext::{NativeExtension, ToolDesc};
   use crate::client::Client;
   use crate::mcp::Json;
   use std::sync::Arc;

   struct MyExt;
   impl NativeExtension for MyExt {
       fn id(&self) -> &str { "my_ext" }
       fn tools(&self) -> Vec<ToolDesc> {
           vec![ToolDesc::new("my_tool", "does something", r#"{"type":"object","properties":{}}"#)]
       }
       fn call(&self, name: &str, _args: &Json, client: &Arc<Client>) -> String {
           let w = client.world(); // 直接访问世界状态
           format!(r#"{{"ok":true,"tiles":{}}}"#, w.tiles.len())
       }
       fn tick_secs(&self) -> Option<u64> { Some(60) } // 可选：定时
       fn on_tick(&self, _c: &Arc<Client>) {}
   }
   ```
2. 在 `src/main.rs` 顶部 `mod my_ext;`，并在 MCP 启动处注册：
   ```rust
   native.register(Arc::new(my_ext::MyExt));
   ```
3. `cargo build --release`。工具自动出现在 `tools/list`。

## 验证

```bash
cargo build --release          # 零警告
cargo test                     # 单元测试
node render_native.js new.xem8k5.top 6567   # 连真实服渲染并校验 PNG
```

`render_native.js` 连接服务器、等待世界加载、调用 `map_render_now`，并核对 PNG 签名/尺寸/CRC。
