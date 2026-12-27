# fixtures/text —— T0 文本测量固定样本（契约 §16.4 T0）

本目录是 `wave/text-bench` lane 的独占面。三个场景样本由 `bench_text --dump-fir` **确定性生成**，
不是手工裁出的孤本；`src/*.txt` 是编译期嵌入的规范文本源，`.fir`/`.meta`/`manifest.json` 是产物。

## 一命令重放

```bash
cd workspace-android/crates
# 1) 由 src/*.txt 重新编码三场景 .fir（逐字节可复现，无时间戳）
cargo run -p rusera-tools --bin bench_text -- --dump-fir
# 2) 采基线（120 稳态帧 + 计数分配器断言 + GPU 尽力采样），写 baseline.json
cargo run -p rusera-tools --bin bench_text -- --bench-text --frames 120 --json-out ../fixtures/text/baseline.json
# 3) text crate 定向单测
cargo test -p text
```

可选：从只读语料重新抽取 `src/body.txt`、`src/portrait.txt`（需要共享根语料，见下），
抽完再跑第 1 步：

```powershell
pwsh -File workspace-android/fixtures/text/extract_corpus_samples.ps1
# 可选 -CorpusRoot <eraTW4.981-261116-EAGLOV3 根>
```

## 三场景来源

| 场景 | 文本源 | 来源说明 |
|---|---|---|
| `title` 标题屏 | `src/title.txt` | 复刻 `eraTW4.981-261116-EAGLOV3/ERB/TITLE.ERB:68-83,105` 的静态字面量：`汉化版仅为学习日语…`、`[0] 开始游戏`、`[1] 继续游戏 [2] DEMO`、`【欢落五子棋】`、`检测到已存在的存档…`。运行期变量行（`%GAMEBASE_TITLE%`/版本/年份）以目录版本 `4.981` / `2026` 占位，仅作测量样本，不声称等于运行时解析值。 |
| `body` 正文满屏 | `src/body.txt`（1212 字符） | 取自 `eraTW4.981-261116-EAGLOV3/魔改版更新记录文档/画蛇又添足版自改emuera相关说明.txt` 开头连续切片（`extract_corpus_samples.ps1` 固定切到换行边界）。选中性技术中文长文（讲文字渲染/Subpixel AA），避免成人向口上内容；用于满屏字形数与分段/布局压力。 |
| `portrait` 立绘+文字 | `src/portrait.txt`（434 字符） | 同语料文件紧随 body 的连续切片。版式参照 `ERB/グラフィック表示ライブラリ/グラフィック表示.ERB`（立绘显示库）；`.fir` 内左侧 460×720 quad 是**确定性占位**（固定 handle `0x504F5254`，无外部美术字节），右侧排正文，用于「立绘+文字」混合帧的实例/纹理 run 测量。 |

语料与 reference 只读，未做任何修改。

## 产物与逐字节复现

`--dump-fir` 输出（2026-12-12 两次独立运行 SHA256 完全一致）：

| 文件 | 字节 | SHA256 |
|---|---:|---|
| `title.fir` | 7976 | `9B832895E2F3BB8114FB5E17EF5EDC8D5C777D5943ED574B49C5E576E511B745` |
| `body.fir` | 116552 | `51EAE6536CE5269C71B058D4C8D541A8CC901E3C3DB48219C44491914D9AD38F` |
| `portrait.fir` | 41952 | `CA20B6909B7E487C3C5472355A1D3CFAE654B7CD5390AB9F64963772C618025F` |
| `manifest.json` | 869 | `132E2FA5F5BEB8D394F458E8D438674FC63AE2D439087CF47A868AADC6447D80` |

`manifest.json` 记录每文件字节数与 FNV-1a64（非加密，仅一致性校验）；跨运行的强一致校验用
`Get-FileHash -Algorithm SHA256`（上表）。`.fir.meta` 记录 family/字号/画布尺寸。

## 与 bench 的关系

`bench_text` 与 `--dump-fir` 共用 `crates/rusera-tools/src/bench_text.rs` 内唯一的
`scenarios()` 定义与 `encode_scenario()` 编码路径：dump 写盘，bench 用同一编码算 `frame_bytes`
并送 GPU 尽力提交，不存在第二套样本/读数实现。
