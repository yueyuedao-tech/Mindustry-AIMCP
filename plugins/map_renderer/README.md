# Map Renderer 插件

定时抓取整张 Mindustry 地图的地形/建筑数据，渲染成 **400×400 PNG**（可配置），稍高清（超采样后缩放抗锯齿），并压缩保存。

依赖：**仅 Python 标准库**（PNG 用 zlib+struct 手写，无需 Pillow）。

## 功能

- 通过 `host_call("get_tiles")` 获取整张地图网格（每个 tile 的 floor_id + block_id）。
- 每 `interval_seconds` 秒（默认 120，**可配置**）自动渲染一次；`world_loaded` 时 3 秒后也会渲染一次。
- 输出 `out/map_latest.png`（始终最新）+ 带时间戳的历史图（默认保留 12 张）。
- 建筑用高亮叠色，地形按 floor id 生成可区分颜色；默认保持地图宽高比（letterbox），`stretch=true` 则铺满正方形。
- `supersample=2`：先按 2× 分辨率画再盒式缩小，边缘更平滑清晰；`png_compress_level=9` 压缩。

## 配置（config.json）

| 字段 | 默认 | 说明 |
|---|---|---|
| `interval_seconds` | 120 | 自动更新间隔（秒），最小 10 |
| `output_size` | 400 | 输出图片边长（正方形） |
| `supersample` | 2 | 超采样倍数，越大越清晰 |
| `png_compress_level` | 9 | zlib 压缩级别 0–9 |
| `keep_history` | true | 是否保留带时间戳的历史图 |
| `max_history` | 12 | 历史图最多保留张数 |
| `output_dir` | out | 输出目录（相对插件目录） |
| `stretch` | false | false=保持宽高比，true=拉伸铺满 |

## MCP 工具（插件注册）

| 工具 | 说明 |
|---|---|
| `map_render_now` | 立即渲染一次，返回路径与统计 |
| `map_status` | 查看间隔、上次渲染时间、输出路径 |
| `map_set_interval` | 运行时修改自动更新间隔（秒，最小 10） |

## 加载

```bash
./target/release/mindustry-mcp --plugin plugins/map_renderer/manifest.json --config config.json
# 或把插件放进 plugins/ 目录后
./target/release/mindustry-mcp --plugin-dir ./plugins --config config.json
```

## 自测（无需真实服务器）

```bash
node plugins/map_renderer/selftest.js
```

用合成的 60×40 地图喂给插件，验证生成合法的 400×400 PNG、签名与尺寸正确。
