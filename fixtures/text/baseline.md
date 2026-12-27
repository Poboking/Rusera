# T10 文本测量基线（cosmic-text 0.19 + swash 引擎重采）

采集：2026-12-17（`collected_at_unix_secs=1797475609`）· host REFERENCE · rustc/cargo 1.99.0 · release profile · 1280×720 / 120 稳态帧（预热 1 帧后采样）· 适配器 Vulkan / Intel(R) Iris(R) Xe Graphics · 机读版 [`baseline.json`](./baseline.json)

| 场景 | 帧字节 | 字形数（发射） | layout 冷单次 µs | draw call | 上传字形/帧 | 实例字节 | CPU 准备 µs（单次 / p50 / p99） | GPU 帧 µs（单次 / p50 / p99） |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| title | 453 | 81 | 3101 | 1 | 73 | 7008 | 21 / 25 / 87 | 202 / 266 / 805 |
| body | 2324 | 1188 | 7514 | 1 | 1082 | 103872 | 124 / 127 / 330 | 274 / 343 / 1193 |
| portrait | 1032 | 421 | 2916 | 1 | 374 | 36000 | 60 / 64 / 146 | 323 / 390 / 1874 |

> p50/p99 列取稳态 120 帧样本（预热后）墙钟分位数，随机器噪声波动；单次列为最后一帧 `FrameStats` 读数。跨场景比较与机读以 `baseline.json` 当轮记录为准，帧字节/字形数/上传条数/实例字节为确定性值。

## 口径与诚实边界

- **引擎**：当前 `cosmic-text 0.19`（整形/断行/字形选择）+ `swash 0.2`（R8 覆盖光栅）；旧自定义 text crate 已删除，本表不复用其历史读数。
- **layout_us / layout_p50 / layout_p99**：`layout()` 本轮只做冷引擎单次调用（含字体解析 + 整形 + 断行 + 全部字形光栅），**未重复采样**，故 JSON 里 `layout_p50_us == layout_p99_us == layout_us`，不是稳态帧分位数；稳态 CPU/GPU 分位数见 `gpu_cpu_prepare_p50/p99_us`、`gpu_frame_p50/p99_us`。引擎 `layout()` 内部一次性完成 shape→layout→raster，bench 无法把光栅单独切出计时，故 `raster_us` 恒为 `null`、`raster_status="n/a(并入 layout 计时)"`；旧基准里的 seg/atlas 探针属于已删除的自定义 crate，本入口不复刻。
- **上传字形/帧**：当前 v4 路径每帧把文本 run 的字形经图集槽位发出；`steady_uploads_per_frame` 取稳态帧 `FrameStats.glyph_uploads`，与预热帧同值（图集跨帧按字形键去重不在本轮口径内）。
- **GPU 帧 µs**：`submit_and_wait` 设备等待耗时；本轮三场景 p50 266–390 µs，p99 尾部 805–1874 µs（portrait 末帧尖峰 1874 µs，首帧设备/管线就绪尖峰随运行浮动）。CPU 准备 µs 为装箱 + 写缓冲 + 编码墙钟。
- **字形数**：发射到实例缓冲的字形槽数；源文本未被子集字体覆盖的字符不出槽（覆盖度属字体子集问题，不是 bench 口径）。
- **无适配器降级**：headless 初始化失败时 GPU 字段标 `null`，CPU 侧读数仍有效；本轮采样到 Vulkan / Intel Iris Xe Graphics。

## 重放命令

```bash
cd workspace-android/crates
# 重采基线（120 稳态帧，写 baseline.json）
cargo run --release -p rusera-tools --bin bench_text -- --bench-text --frames 120 --json-out ../fixtures/text/baseline.json
# 由 src/*.txt 确定性重编码三场景 .fir 与 manifest.json
cargo run --release -p rusera-tools --bin bench_text -- --dump-fir
```

`--json-out` 省略则同内容打到 stdout。样本帧由 bench 确定性生成（无时间戳），`manifest.json` 记录各场景字节数、fnv1a64 与字形数；本轮代码落定后 `--dump-fir` 重编码三场景 `.fir` 字节与 HEAD 逐字节一致（meta/manifest 仅 EOL 形态由 git 归一化）。
