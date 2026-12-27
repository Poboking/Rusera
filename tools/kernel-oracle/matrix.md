# rusera kernel oracle/golden matrix (lane V1, generated)

Generated: 2026-12-20 04:40:56 by `tools/kernel-oracle/suite.py --suite opcode-matrix`. Do not hand-edit; regenerate.

## 1. 真实语料 opcode 覆盖（RECON-K0-OPCOV.csv）

- 真实 opcode 种类: **250**，指令总数: **5,403,741**
- 适配器静态支持分布（种类 / 指令数）：
  - `n/a`: 121 种 / 0 条
  - `no`: 95 种 / 110,023 条
  - `partial`: 5 种 / 2,598,791 条
  - `yes`: 29 种 / 2,694,927 条
- CSV `supported_by_exec_m0` 是 RECON 静态适配表的逐 opcode 归类（yes/partial/no/n/a）；n/a 121 种均为计数 0 的 opcode。
- RECON 摘要（静态适配口径）: 全量指令静态支持 4,546,156 / 5,403,741 = 84.13%；可执行函数 69,419 / 122,297 = 56.76%

## 2. 夹具覆盖（fixtures/kernel-m0/erbc-out small + erbc-out-big big）

- small+big 合并去重出现 **11 种** opcode（来源：RECON-K0-OPCOV.md §7 夹具实际覆盖散文行）。
- 与真实语料 Top20（按 count 降序）的对照：

| 真实排名 | opcode | name | 真实 count | 真实 pct | small | big | 夹具/向量口径 |
|---:|---:|---|---:|---:|---:|---:|---|
| 1 | 70 | PRINT | 1,351,793 | 25.0159% | 7 | 2 | 有（夹具出现） |
| 2 | 19 | _JUMP | 548,576 | 10.1518% | 5 | 3 | 有（夹具出现） |
| 3 | 246 | _EVAL_INT_JZ | 399,954 | 7.4014% | 3 | 2 | 有（夹具出现） |
| 4 | 121 | SET | 364,479 | 6.7449% | 13 | 4203 | 有（夹具出现） |
| 5 | 2 | _SET_INT | 362,998 | 6.7175% | 4 | 1 | 有（夹具出现） |
| 6 | 20 | _JUMP_IF_FALSE | 302,678 | 5.6013% | 0 | 0 | 无（夹具零出现） |
| 7 | 21 | _JUMP_IF_TRUE | 299,231 | 5.5375% | 0 | 0 | 无（夹具零出现） |
| 8 | 12 | _EQ | 262,509 | 4.8579% | 0 | 0 | 无（夹具零出现） |
| 9 | 22 | _CALL | 242,691 | 4.4912% | 1 | 0 | 有（夹具出现） |
| 10 | 44 | RETURN | 239,874 | 4.4390% | 2 | 1 | 有（夹具出现） |
| 11 | 5 | _MOV_STR | 201,984 | 3.7379% | 0 | 0 | 无（夹具零出现） |
| 12 | 27 | _EVAL_INT | 186,703 | 3.4551% | 2 | 1 | 有（夹具出现） |
| 13 | 4 | _MOV_INT | 164,918 | 3.0519% | 2 | 0 | 有（夹具出现） |
| 14 | 23 | _RET | 131,676 | 2.4368% | 2 | 1 | 有（夹具出现） |
| 15 | 3 | _SET_STR | 128,633 | 2.3804% | 0 | 0 | 无（夹具零出现） |
| 16 | 28 | _EVAL_STR | 92,257 | 1.7073% | 0 | 0 | 无（夹具零出现） |
| 17 | 90 | SETCOLOR | 36,270 | 0.6712% | 0 | 0 | 无（夹具零出现） |
| 18 | 166 | DATA | 19,872 | 0.3677% | 0 | 0 | 无（夹具零出现） |
| 19 | 201 | _RETS | 13,484 | 0.2495% | 0 | 0 | 无（夹具零出现） |
| 20 | 85 | RESETCOLOR | 7,329 | 0.1356% | 0 | 0 | 无（夹具零出现） |

### 2.1 被夹具覆盖的 opcode（small/big）

- 2 `_SET_INT`: small=4, big=1
- 4 `_MOV_INT`: small=2, big=0
- 19 `_JUMP`: small=5, big=3
- 22 `_CALL`: small=1, big=0
- 23 `_RET`: small=2, big=1
- 27 `_EVAL_INT`: small=2, big=1
- 44 `RETURN`: small=2, big=1
- 70 `PRINT`: small=7, big=2
- 121 `SET`: small=13, big=4203
- 246 `_EVAL_INT_JZ`: small=3, big=2
- 247 `_LT_JZ`: small=2, big=1

### 2.2 真实高频且夹具为零（需要新向量，count 降序前 40）

- #1 20 `_JUMP_IF_FALSE` count=302,678 status=yes
- #2 21 `_JUMP_IF_TRUE` count=299,231 status=yes
- #3 12 `_EQ` count=262,509 status=yes
- #4 5 `_MOV_STR` count=201,984 status=yes
- #5 3 `_SET_STR` count=128,633 status=yes
- #6 28 `_EVAL_STR` count=92,257 status=yes
- #7 90 `SETCOLOR` count=36,270 status=no
- #8 166 `DATA` count=19,872 status=no
- #9 201 `_RETS` count=13,484 status=no
- #10 85 `RESETCOLOR` count=7,329 status=no
- #11 167 `DATALIST` count=4,542 status=no
- #12 17 `_GE` count=4,319 status=yes
- #13 168 `DO_NOTHING` count=3,910 status=no
- #14 75 `PRINT_DATA` count=3,708 status=no
- #15 15 `_LE` count=3,477 status=yes
- #16 128 `TIMES` count=3,016 status=no
- #17 132 `VARSET` count=2,518 status=no
- #18 122 `SETBIT` count=1,989 status=no
- #19 140 `INPUT` count=1,952 status=no
- #20 60 `DRAWLINE` count=1,526 status=no
- #21 198 `_CALL_BY_NAME` count=1,461 status=no
- #22 151 `WAIT` count=1,364 status=no
- #23 57 `CLEARLINE` count=1,158 status=no
- #24 71 `PRINTBUTTON` count=843 status=no
- #25 114 `METHOD` count=729 status=no
- #26 14 `_LT` count=565 status=yes
- #27 16 `_GT` count=559 status=yes
- #28 66 `HTML_PRINT` count=477 status=no
- #29 171 `DEBUGPRINT` count=354 status=no
- #30 64 `FONTREGULAR` count=330 status=no
- #31 82 `REDRAW` count=297 status=no
- #32 124 `SPLIT` count=271 status=no
- #33 73 `PRINTPLAIN` count=213 status=no
- #34 196 `THROW` count=211 status=no
- #35 191 `SKIPDISP` count=208 status=no
- #36 169 `STRDATA` count=199 status=no
- #37 150 `TWAIT` count=198 status=no
- #38 65 `FONTSTYLE` count=163 status=no
- #39 62 `FONTBOLD` count=150 status=no
- #40 86 `REUSELASTLINE` count=140 status=no

## 3. 现有向量面（fixtures/kernel-vectors + golden）

| 向量集 | 文件数 | 说明 |
|---|---:|---|
| builtins | 1 | 内置函数纯值对拍（pure_vectors.tsv） |
| errors | 43 | 错误族 oracle 向量（manifest.tsv + 21 case 的 .erb/.json；Kotlin 实跑生成，见 §3.5） |
| exec-m3 | 149 | exec oracle 向量（manifest.tsv + 74 cases sources/expected） |
| mod | 5 | M5b/K8b WASM-only mod 运行时金标向量（119 步 / 11 e2e 用例，mod-vectors wasmi 回放） |
| number-format | 2 | 数字格式化（float/精度） |
| opcodes | 1 |  |
| save | 66 | 存档 M4 基础向量 |
| save-m4b | 20 | 存档 M4b 向量（inputs/gen/expected/manifest） |
| save-m4c | 40 | 存档 M4c 向量 |
| save-m4d | 85 | 存档 M4d 向量 |
| text-rng | 17 | 文本折行/RNG 向量 |
| vars | 2 | 变量（含 CHARA/数组等） |
| vars-float | 1 | 浮点变量 |

- exec-m3 用例数（manifest.tsv 去注释去表头）: **74**

### 3.1 真实 erbc golden（fixtures/kernel-golden/m0-real-erbc）

- `add_custom_message_com12`: entry=ADD_CUSTOM_MESSAGE_COM12 events=2 return_int=0 engine=kotlin GameSession + LineBufferConsoleSink (display-line granularity)
- `ccom_able11_ret1`: entry=CCOM_ABLE11 events=0 return_int=1 engine=kotlin GameSession + LineBufferConsoleSink (display-line granularity)
- `com201_ret0`: entry=COM201 events=0 return_int=0 engine=kotlin GameSession + LineBufferConsoleSink (display-line granularity)
- `com999_ret1`: entry=COM999 events=0 return_int=1 engine=kotlin GameSession + LineBufferConsoleSink (display-line granularity)
- `getinfo_dlc_70`: entry=GETINFO_DLC_70 events=18 return_int=0 engine=kotlin GameSession + LineBufferConsoleSink (display-line granularity)

- 本地可用化（W14）：真实 erbc 四件不入库；解析优先级 `--real-erbc` CLI → 环境变量 `RUSERA_REAL_ERBC_DIR` → `pointer.json.default_dir`（`oracle_paths.py:63-69`），四件 bytes+sha256 逐件校验（`:72-105`）。本机复现链：`./gradlew --configure-on-demand :tools:erbcc:compileCorpus`（语料 staging c4ed2b34），产物落 `tools/erbcc/build/erbc-out/erbc.v1`；`real-turn-rust` driver 解析 `--real-turn-driver` → `RUSERA_REALTURN_DRIVER` → `crates/target/release/realturn-driver.exe`。旧 reference-host 记录与 manifest 漂移原因保留在 pointer.json `superseded` 块。

### 3.2 真实回合 golden（fixtures/kernel-golden/real-turn）

- golden 目录数（含 capture.json）: 3 ['getinfo_dlc_70', 'title-newgame-firstscreen', 'title-newgame-rest-to-8am']
  - `getinfo_dlc_70` (legacy vmdbg capture): entry=GETINFO_DLC_70 events=18 return_int=0
  - `title-newgame-firstscreen` (desktop ScriptPump, kernel-oracle-real-turn/v1): status=STOPPED_ON screens=33 events_lines=19221 script_sha256=4d167ff584e07a7f stop_on='第1日' erb_files=5085 csv_files=236 erbc_program_sha256=a1d4926dee690a9d corpus_source=D:\work\workspace-android\eraTW4.981-261116-EAGLOV3
  - `title-newgame-rest-to-8am` (desktop ScriptPump, kernel-oracle-real-turn/v1): status=STOPPED_ON screens=42 events_lines=35964 script_sha256=23bcb217cae3d3b3 stop_on='春之月 1日(一)元旦8时00分' erb_files=5085 csv_files=236 erbc_program_sha256=a1d4926dee690a9d corpus_source=D:\work\workspace-android\eraTW4.981-261116-EAGLOV3

- 复现：`python tools/kernel-oracle/capture_real_turn.py --case <case> --verify`（需 `:desktop:installDist` + JDK17 + kotlinc jars）。
- 确定性口径：events.jsonl / state.json / console/*.txt.hex 逐字节比对，只对开机字典装载计时 `用时<N>毫秒` 做掩码（core-vm 宿主时钟不可注入，见 capture_real_turn.py VOLATILE_PATTERNS）；capture.json 比对结构字段（脚本 sha、erbc 产物 sha、语料计数、metadata.functions），忽略时间戳/主机名/路径。
- 语料根：golden 由含完整 CSV 的 `eraTW4.981-261116-EAGLOV3` 副本采集（canonical 计划根在本机 CSV/ 为空目录，采集时走 `--corpus-root`）。
- 用例口径：`title-newgame-firstscreen` = BEGIN TITLE→新游戏→首屏（停在第1日，33 屏/13 次脚本输入，19,221 events）；`title-newgame-rest-to-8am` = 首屏后点「休憩」17 次（16×403 + 402/100 确认）到次日 8:00 前菜单屏（42 屏/16 次脚本输入，35,964 events）。脚本与 stop-on 按 case 写在 `capture_real_turn.py` 的 `CASE_DEFAULTS`，`--verify` 不传参数即可复现。两者均由 Kotlin 桌面泵 ScriptPump 无 wgpu 采集，UTF-16LE hex。

### 3.3 SQL_ESCAPE 纯值向量（tools/kernel-oracle/vectors/builtins）

- `sql_escape_vectors.tsv`: 19 条（含 0 参/2 参 arity 报错 E: 行）；生成器 `tools/kernel-oracle/sql-escape/GenSqlEscapeVectors.kt`，驱动入口 `gen_sql_escape_vectors.py [--check]`，suite `builtins-sql-escape` 现算现比。
- 口径：与 `pure_vectors.tsv` 同列格式（`name\targs\tresult`，UTF-16LE hex），直接调用活注册表 `Builtins.registry["SQL_ESCAPE"]` 的 eval + checkArity。
- 缺口：core-vm 自带的 `BuiltinPureVectorsTest.kt` CASES 仍未含 SQL_ESCAPE（lane w2-oracle 禁改 core-vm），故补在独立文件；如后续允许改 core-vm，可把本文件的用例并入 CASES 并删除本独立生成器。

### 3.4 DataTable 值参 pure 向量（tools/kernel-oracle/vectors/builtins/dt_*.tsv）

- 文件数: **8**，向量行数: **202**，覆盖函数名: **17**（DT_CREATE, DT_COLUMN_ADD, DT_ROW_ADD, DT_CELL_SET, DT_CELL_GET, DT_CELL_GETS, DT_CELL_ISNULL, DT_ROW_LENGTH, DT_COLUMN_LENGTH, DT_CLEAR, DT_RELEASE, DT_COLUMN_REMOVE, DT_COLUMN_EXIST, DT_EXIST, DT_NOCASE, DT_ROW_SET, DT_ROW_REMOVE）。
- 生成器: `tools/kernel-oracle/gen/GenDtVectors.kt`（编到 `gen/build/dt`），驱动入口 `gen_dt_vectors.py [--check]`，直接调活 Kotlin `Builtins.registry` 的 DataTable handler（非手抄）；TSV 四列 `step\tfunction\targs\tresult`，`N` 表示省略参数，结果 `E:<class>:<utf16le-message-hex>` 保留异常类与消息原文。
- 时钟/行号口径: 固定时钟 epochMillis=1700000000000 / zoneId=UTC → `HostDateTime.ticks = (1700000000000 + 62135596800000) * 10000 = 638355968000000000`；`DT_ROW_ADD` 成功返回值观测为 `ticks + n` 单调递增，失败/被拒的调用是否消耗 id 也由实跑向量记录。
- Rust 腿: `tools/kernel-oracle/dt-runner`（独立 Cargo 包 `dt-vectors`，空 `[workspace]` 不碰 `crates/Cargo.toml`）逐文件新建 `StatefulState` + 固定 `ClockPort`，顺序重放同文件全部行；成功值 `I:<i64>`/`S:<utf16le-hex>`/`F:<raw-bits-hex>` 精确比较，Kotlin `CodeEE` 对 Rust `ErbError::Code kind=Other` 消息逐字节比较，`IllegalStateException`/`ClassCastException` 对 Rust `ErbError::Internal`（允许剥离 Rust helper 的 `<fn>: ` 前缀）。
- Suite: `builtins-dt`（`suite.py --suite builtins-dt` / `run_oracle.ps1 -Suite builtins-dt`）两检查：① Kotlin 生成器 `--check` 回归；② Rust `dt-vectors` 素重放对比（查找顺序 `--dt-runner` > `RUSERA_DT_RUNNER` > `cargo run`，缺 cargo 报 BLOCKED）。
- 当前实测（不伪绿，2026-12-19）: Kotlin 腿 `PASS`（8 文件 / 202 行 == 活生成器）；Rust 腿 `PASS` 202/202（含 `dt_column_remove.tsv`，w2-builtins2 对齐 4 条异常/报错文案后由 198/202 → 202/202）。

### 3.5 错误族 oracle 向量（fixtures/kernel-vectors/errors）

- 文件: `cases/*.erb` + `cases/*.json`（21 case）+ `manifest.tsv`（43 个文件）；schema `rusera-kernel-error-vector/v1`。
- 生成器: `tools/kernel-oracle/gen/GenErrorVectors.kt`（JVM `ProcessRuntime` 实跑每条 case，编译/运行异常链逐字段落盘）+ `gen_error_vectors.py [--check] [--lib-dir DIR]`（探测 `core-vm-jvm-*.jar`，缺失即 exit 3 BLOCKED，不假绿）。
- 口径: 期望值全部来自 Kotlin 实跑（不手抄）；文本统一 UTF-16LE hex；`error_class`/`error_message`/`cause_*` 是异常链原文，`error_line0` 是程序化 0 基行、`error_display_line` 是 displayLine（`line0+1`），`error_func`/`error_pc` 仅运行时抛点有。
- 覆盖族（21 case）：
  - 未定义变量（读/写）：`undef_var_read`、`undef_var_write` → 编译期 `StmtParseException`（L2/L3 逐字文案）。
  - 类型不匹配（字符串/浮点变量当整型）：`str_var_as_int`（compile_error）、`float_var_as_int`/`system_float_local_as_int`（已删：隐式转换成功，不抛错，另见 `coercion`）。
  - 编译期 define 错误：`undef_user_func_call`（定义为空集时）→ `CompileException`；运行时 `undef_user_func_call` → `CodeEE` 无位置。
  - 除零/模零：`float_div_by_zero_runtime`（`CodeEE L2/3 F DIVZERO pc9`，文案=表 `DivideByZero`）、`int_div_zero_warning`（ok，console `零除: 7 / 0`）。
  - 越界：`array_index_oob_read`/`write`、`system_array_index_oob`、`local_array_index_oob` → `CodeEE`，文案=Rust 表 `OoRVarArg`（参数 UARR/FLAG/LOCAL, 1, n）。
  - 调用/参数不匹配：`user_func_arg_count_mismatch`（CodeEE 无行号）、`user_func_arg_count_surplus`（ok，多余实参被忽略——与 C# 4.981 差异，见 §4）、`user_func_arg_type_mismatch`（CodeEE 无行号）、`builtin_arg_count_mismatch`（`ArgsCountNotMatches`：`POWER函数: 需要2个参数，但传入了1个`）、`builtin_arg_type_mismatch`（`函数参数类型错误：需要字符串`）。
  - TRYC 捕获：`tryc_catches_missing_func`（ok，console `CAUGHT
DONE
`）、`tryc_catches_call_arg_mismatch`（未捕获，错误穿透—Kotlin 差异，见 §4）、`tryc_does_not_catch_runtime_zerodiv`（error，console `IN
`，DIVZERO L2/3）、`tryc_success_path`（ok，`CALLEE
NO_CATCH
DONE
`）。
  - 宿主未接线：`host_not_wired_textbox`（`CodeEE L2/3 MAIN pc1`）。
  - coercion 对照：`user_func_arg_int_to_str_coerced`（ok：整数实参可转字符串形参）。
- Rust 腿: `tools/kernel-oracle/error-runner`（独立 Cargo 包 `error-vectors`，空 `[workspace]`，只依赖 `rusera-vm-tables`）：逐条读 `manifest.tsv`，把每个 `CodeEE` 消息与活表 `ERROR_TEXTS[].zhs` 做 `{0}`/`{1}`/… 模板匹配（参数回填一致才算命中），未入表的 6 条消息逐条列明 allowlist（`NOT_IN_TABLE`，附 case id，打印在输出里），并钉死 `DivideByZero`/`OoRVarArg`/`ArgsCountNotMatches` 三行表文案、4 个越界/arity 参数元组、TRYC/warning 的 status+console 形状。缺表且不在 allowlist → exit 1。
- Suite: `errors`（`suite.py --suite errors` / `run_oracle.ps1 -Suite errors`）：① Kotlin 生成器 `--check`；② Rust `error-vectors`（`--error-runner` > `RUSERA_ERROR_RUNNER` > `cargo run`）。实测（2026-12-20）：Kotlin PASS（43 文件 / 21 向量与活生成器一致）；Rust PASS（`total=21 codeee=13 table_matched=7 allowlisted=6 fail=0`）；合计 PASS=2 FAIL=0 BLOCKED=0。
- 遗留: 错误族目前没有 Rust 内核执行腿（无等价的 Rust `ExecVectorsCapture` 构建 Program IR；Rust 腿只验证错误文案表与行为形状，不验证 Rust 执行器在同输入下是否抛同一错误）；编译期错误族仅 3 条。

## 4. 缺向量清单（按优先级）

1. **P0 真实 erbc golden 的 Rust 腿**：Kotlin 腿已有 5 个实跑 golden（2 个 print 族 events：GETINFO_DLC_70=18、ADD_CUSTOM_MESSAGE_COM12=2；3 个 RETURN 常量 events=0），Rust `m0_real_driver` 未在 worktree 构建、未接线 `--rust-driver`，suite `--scope both` 下显式 BLOCKED。
2. **P0 逐 opcode 清扫向量**：夹具仅 11 opcode；Top20 中 10 种零出现（_JUMP_IF_FALSE/_JUMP_IF_TRUE/_EQ/_MOV_STR/_SET_STR/_EVAL_STR/SETCOLOR/DATA/_RETS/RESETCOLOR），无一有 opcode 级向量。需要每 opcode 至少 1 条 real erbc 指令级向量（可复用 exec-m3 覆盖的 opcode 语义，但需标出 opcode→case 映射）。
3. **P0 `_RETS`/`_CALL_BY_NAME`/动态 CALL**：数量大（13,484 / 1,461），文档标 TODO(verify)。
4. **P0 builtin 错误文案 + 行号**：pure_vectors.tsv 只覆盖纯值。已补：SQL_ESCAPE 19 条（§3.3）、DataTable 17 名 202 行异常原文（§3.4）、**错误族 21 case（§3.5，含 CodeEE 逐字文案/行号/函数/pc/异常链、TRYC 捕获与不捕获态、整数除零 warning、编译期 StmtParseException/CompileException）**，Rust 错误表腿 PASS。仍缺：错误族的 **Rust 内核执行腿**（Rust 执行器对同一输入应抛同一 `ErbError` 的对照；需 Rust 侧等价 `ExecVectorsCapture` 构建 Program IR，或给夹具补 `#DIM` 后走 erbcc）；另 **C# 4.981 差异待组长裁定**：① Kotlin TRYC 对「用户函数实参转换错」不捕获（C# 应可捕获）；② 用户函数多余实参被忽略（C# 应报「参数过多」）；③ 用户函数参数绑定 CodeEE 无行号/位置。
5. **P1 文本/折行**：text-rng 有 17 文件，但真实 erbc PRINTFORM+换行/宽度向量缺。
6. **P1 存档/Mod 向量**：save-m4b/c/d 已较全；**mod 向量已落地（本条原「最小落地」缺口收口）**：`fixtures/kernel-vectors/mod/manifest.tsv` 119 步 / 11 个 e2e 用例（`crates/rusera-mod-wasm/tests/e2e.rs` 金标行为），`tools/kernel-oracle/mod-runner`（独立包 `mod-vectors`，wasmi 2.0.6 + `ModRuntime`）逐步骤回放并做 JSON 子集比对，suite `mod` 接线（`--mod-runner` > `RUSERA_MOD_RUNNER` > `cargo run`，缺 runner/wasm/manifest→BLOCKED，不假绿）；实测 `[mod-vectors] total=119 pass=119 fail=0`（2026-12-20）。仍未覆盖：ENB 脚本入口（G1 缺口）与 Android 真机 wasmi 二进制同一性（TODO(verify)）。
7. **P1 真实回合 golden**：desktop ScriptPump 已捕获 `title-newgame-firstscreen`（BEGIN TITLE→新游戏→首屏，停在第1日，33 屏/13 次脚本输入）与 `title-newgame-rest-to-8am`（休憩 17 次到次日 8:00 前菜单屏，42 屏/16 次脚本输入），均 UTF-16LE hex、无 wgpu（见 §3.2）；Rust `realturn-driver` 在真实 erbc 上仍在 `Session::open` 的 `CLEARLINE`（pc 8578）BLOCKED，两 case 一致。SHOW_SHOP（TR_DB 未连）/EVENTFIRST（CALL on event function 兼容闸）/QOL_DB_INIT 仍未通，legacy `real-turn` cases 标 gap→BLOCKED。
8. **P1 legacy real-erbc/real-turn 腿依赖 vmdbg installDist**：本 worktree 需先 `./gradlew --configure-on-demand :tools:vmdbg:installDist`；缺失时 suite 报 BLOCKED（非 SKIP）。

## 5. 给其他 lane 的向量口径

- **位置**：真实 erbc 夹具指针 `fixtures/kernel-m0/real-erbc/pointer.json`（勿复制 400MB 到仓库）；golden 放 `fixtures/kernel-golden/<suite>/<case-id>/`（events.jsonl + state.json + capture.json）；向量目录按族建 `fixtures/kernel-vectors/<族>/`。
- **最小 golden 格式**：events.jsonl 行 `{"seq":N,"kind":"print","utf16le_hex":"..."}` 或 `{"seq":N,"kind":"newline"}`，seq 从 0 连续；state.json 4 键 `return_int`(int), `rng_state_hex`(str), `pc`(int), `call_depth`(int)。文本一律 UTF-16LE hex。
- **新增向量三选一**：① 真实 erbc golden → 在 `fixtures/kernel-m0/real-erbc/cases.json` 加 case（id/entry/golden/args/notes）+ `capture_real_erbc.py --out ...` 抓 golden；② 真实回合 → 在 `fixtures/kernel-m0/real-turn/cases.json` 加 case（可用 pre/sets/addchara/inputs/args；未通标 gap+reason）；③ 纯值/语义 → 在 `docs/agent/RECON-K0-OPCOV.csv` 对应的 opcode 行补备注并在 `fixtures/kernel-vectors/<族>/` 加 manifest 行（照 exec-m3 manifest.tsv 列：case_id/group/dialect/entry/status/return_int/result_int/source_sha256/json_sha256/anchor/note）。
- **验收口径**：`run_oracle.ps1 -Suite all` 一条命令列全 suite PASS/FAIL/BLOCKED roster 与红项清单（退出码 0 全过 / 1 存在 FAIL / 3 存在 BLOCKED）；`builtins-dt` 单跑 `run_oracle.ps1 -Suite builtins-dt`。SKIP 不算绿：任何缺失 golden/driver/artifact 输出 `BLOCKED` 且 suite 退出非 0（3）；`--scope kotlin` 只验 Kotlin 腿并显式标 Rust 腿未验。
- **禁止手改** `fixtures/kernel-golden/**`、`fixtures/kernel-vectors/**` 产物：用 gen_* 脚本或 capture_real_erbc.py 重新生成（`fixtures/kernel-vectors/opcodes/sweep-matrix.tsv` 是生成件，`opcode_case_ids` 列由补向量的人通过 `gen_*` 或 `--opcode-case` 选项回填）。

## 6. 逐 opcode 清扫台账（生成件）

- `fixtures/kernel-vectors/opcodes/sweep-matrix.tsv`：全部真实 opcode 按 count 降序，列 `opcode/name/real_count/pct_of_stmts/supported_by_exec_m0/fixture_small/fixture_big/fixture_covered/needs_vector/opcode_case_ids/note`。`needs_vector=yes` 即缺 opcode 级向量。

