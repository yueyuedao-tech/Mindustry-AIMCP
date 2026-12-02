# 原生 Rust 扩展（Native Extensions）

除了外部进程插件（`PLUGIN_PROTOCOL.md`），本项目还支持**原生 Rust 扩展**：直接用 Rust 编写、编译进二进制、进程内运行。扩展通过 `Client` 直接访问世界状态，无需 NDJSON/base64 往返，零运行时依赖。

## 为什么用原生扩展

- 完全用 Rust，无 Python / 无子进程 / 无序列化开销
- 可直接读取 `world.tiles`（floor/overlay/building）、`players`、`units`
- 与 MCP 工具无缝集成：扩展注册的工具出现在 `tools/list`

## 内置原生扩展：map_renderer

地图渲染扩展**默认启用**，直接读取世界状态并生成 **400×400 PNG**：

- **地板**：每种 floor id 用可区分颜色（含已知 build-160 地板配色 + 未知/modded 地板的确定性配色），相邻 id 有色阶差异
- **资源矿点**：`overlay_id > 0` 的矿点（铜/铅/煤/钛/钍 等）以明亮矿物色叠加显示 —— 实测该服有 3093 个矿点
- **建筑**：按队伍着色的高亮
- **玩家**：高对比度标记（带描边）
- **高清 + 压缩**：2× 超采样后盒式缩小抗锯齿，纯 Rust 手写 PNG 编码器（zlib/DEFLATE + CRC32，固定 Huffman + LZ77），实测 400×400 约 9 KB

### MCP 工具

| 工具 | 说明 |
|---|---|
| `map_render_now` | 立即渲染，返回路径、地图尺寸、矿点数、建筑数、玩家数 |
| `map_set_interval` | 修改自动渲染间隔（秒，最小 10，默认 120） |

输出：`map_out/map_latest.png`。`world_loaded` 后与定时（默认每 120 秒）自动渲染。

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
