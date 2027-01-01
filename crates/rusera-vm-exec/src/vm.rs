//! KernelExec：M0 执行状态机（单线程；每个 KernelExec 归一个线程所有）。
//!
//! 状态：`Idle → Running → Running… → Returned | Failed | Aborted`。
//! - `step(max_instructions, now_ms)`：执行至多 `max_instructions` 条语句（预算单位 = 语句条数）；
//!   预算耗尽时停在**语句边界且该条语句已提交**，返回 `BudgetExhausted`，下次 `step` 确定性续跑。
//! - `max_instructions == 0`：立即返回 `BudgetExhausted{executed: 0}`（不执行、不改状态）。
//! - `abort_flag` 在每条语句边界检查；置位后 `step` 返回 `Aborted` 并停在 `Aborted` 状态。
//! - 预算/派生内存超软上限：进入 `poisoned`（`poison_class` 记录类别），`phase=Failed`，
//!   锁存 `OutOfMemory` 错误；之后任何 `step` 都返回同一错误，必须由宿主重建 KernelExec。
#![forbid(unsafe_code)]

use std::collections::HashSet;
use std::sync::atomic::AtomicBool;


use rusera_vm_host::HostBundle;
use rusera_vm_input::wait::WaitValue;
use rusera_vm_ports::{BudgetClass, BudgetError, BudgetSnapshot, HeapBudget};
use rusera_vm_types::CodeErrorKind;
use rusera_vm_types::{ErbError, ErbInt, ErbStr, ExecErrorKind, Value};

use crate::console_retention::{
    normalize_console_retention_chunks, ConsoleRemoval, ConsoleRetention, ConsoleRetentionStats,
    DEFAULT_CONSOLE_RETENTION_CHUNKS,
};
use crate::dispatch::DispatchTable;
use crate::error::CallError;
use crate::source::{
    ExprIdx, FlatImage, FlatStmtSource, FnId, FormIdx, ParamTarget, Site, StmtIdx, VarRef, NO_DST,
    NO_EXPR, OP_ASSIGN, OP_CALL_TYPED, OP_COUNT, OP_GAP, OP_JUMP, OP_JUMP_IF_FALSE, OP_NOP,
    OP_RETURN, OP_VARSET,
};
use crate::wait::{truncate_utf16, WaitSpec};

/// 调用栈深度上限（M0 常量；ExecConfig 冻结签名里没有此字段）。
pub const MAX_CALL_DEPTH: usize = 256;

/// W27-L5：headless 训练事件观测日志的容量上界（保留最近 N 条，旧事件自动淘汰）。
const TRAIN_EVENT_CAPACITY: usize = 256;

/// 有界训练事件日志：`CALLTRAIN/STOPCALLTRAIN/DOTRAIN` 仍即时派发宿主端口，此日志仅
/// 保存最近最多 256 条未消费事件，供 headless/调试抽样；超过上界丢最旧、保序保留最新。
/// 消费方经 [`KernelExec::drain_train_events`] 一次取走并清空，避免长会话线性增长。
#[derive(Debug, Default)]
pub(crate) struct TrainEventLog {
    events: Vec<crate::system_statements::TrainEvent>,
}

impl TrainEventLog {
    pub(crate) fn push(&mut self, event: crate::system_statements::TrainEvent) {
        if self.events.len() >= TRAIN_EVENT_CAPACITY {
            // 有界顺移：容量 256、训练语句不是逐帧热点；换取连续切片访问与严格保序。
            self.events.remove(0);
        }
        self.events.push(event);
    }

    fn as_slice(&self) -> &[crate::system_statements::TrainEvent] {
        &self.events
    }

    fn take(&mut self) -> Vec<crate::system_statements::TrainEvent> {
        std::mem::take(&mut self.events)
    }
}

/// M3d：表达式内用户函数同步调用的步数护栏（Kotlin 表达式求值直接调用，无独立步上限；
/// 这里给一个足够大但有限的上界，避免表达式里的死循环把宿主挂死）。
pub const MAX_EXPR_CALL_STEPS: u64 = 1_000_000;

/// 执行配置（冻结形状；执行期只读，宿主在构造 KernelExec 时注入选择项）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExecConfig {
    pub max_expr_depth: u32,
    pub block_stmts: u32,
    pub max_blocks: u32,
    /// W17-L4：遇未映射缺口（`OP_GAP` 哨兵 / runtime deferred gap）不 Fault，
    /// 跳过该语句并把命中记入 [`KernelExec::gap_hits`]。默认 `false` = fail-closed
    /// （保持 W16 行为：执行到缺口报 `UnsupportedStatement`）。
    pub continue_on_gap: bool,
    /// W22-L1：PRINTFORM `%W%` / STRLENFORM 的码页字节度量（C# `StrForm.cs:72` /
    /// Kotlin `FormStringTerm.kt:131`）。`None` = 缺省 CP932（保旧行为）；
    /// realturn/desktop 按 `USE_LANGUAGE` 注入。
    pub form_codec: Option<rusera_vm_text::codepage::CodePage>,
    /// HTML_PRINT 的 ConsoleDelta 口径：`true` = 原文保留（真实回放 golden 的 ConsoleSink
    /// TextSpan 口径，渲染层自行展平）；`false` = 可见文本投影（桌面/生产桥直接上屏）。
    pub raw_html_delta: bool,
    /// 执行期错误后缀附带函数名/erbc pc/flat stmt（原由进程环境变量 RUSERA_ERR_CONTEXT
    /// 控制，迁入配置保证确定性；默认 false 保持既有逐字文案）。
    pub error_context: bool,
    /// 已启用 `error_context` 时再附带调用栈（取代 RUSERA_ERR_STACK 环境变量）。
    pub error_stack: bool,
    /// 控制台保留窗口上限（块数）。0 使用默认
    /// [`DEFAULT_CONSOLE_RETENTION_CHUNKS`]（65536）；过小值钳到 2。
    /// 窗口同时服务全屏快照/CLEARLINE 与按 `since_seq` 的增量；淘汰最旧块时归还
    /// Console 预算。可通过 [`KernelExec::set_console_retention_chunks`] 运行期调整。
    pub console_retention_chunks: usize,
}

impl Default for ExecConfig {
    fn default() -> Self {
        ExecConfig {
            max_expr_depth: 256,
            block_stmts: 4096,
            max_blocks: 8,
            continue_on_gap: false,
            form_codec: None,
            raw_html_delta: false,
            error_context: false,
            error_stack: false,
            console_retention_chunks: DEFAULT_CONSOLE_RETENTION_CHUNKS,
        }
    }
}

/// W17-L4：缺口来源（执行期 `OP_GAP` 哨兵；runtime deferred gap 经同一哨兵落入）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GapSource {
    /// 裸 `OP_GAP` 哨兵（手工镜像 / 无 deferred 元数据）。
    OpGap,
    /// runtime 懒降级注入的 deferred gap（`gap_info` 带 erbc pc 与原因）。
    Deferred,
}

/// W17-L4：一次 continue-on-gap 跳过的缺口记录（只增不改，供 Session/工具观察）。
#[derive(Clone, Debug, PartialEq)]
pub struct GapHit {
    /// 扁平语句下标（`OP_GAP` 哨兵所在 pc）。
    pub pc: StmtIdx,
    /// 对应 erbc 源 pc（无映射为 `None`）。
    pub erbc_pc: Option<u32>,
    /// 缺口来源。
    pub source: GapSource,
    /// 缺口消息（未映射原因 / deferred `what`；无元数据时为通用文案）。
    pub message: String,
    /// 中性结果分类：语句位 / 表达式结果位 / 调用返回位。
    pub neutral: crate::source::GapNeutral,
}

/// `step` 的让出原因（M0 只三种；async/await 变体留给 M5）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum YieldKind {
    /// 顶层函数返回（`has_value=false` 时 `int=0`）。
    Returned { has_value: bool, int: ErbInt },
    /// 本次预算耗尽，可续跑。
    BudgetExhausted { executed: u64 },
    /// 被 abort 标志中止。
    Aborted,
}

/// 一次 `step` 的结果。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StepOutcome {
    pub kind: YieldKind,
    pub executed: u64,
    pub console_seq: u64,
}

/// M3a 等待态（不破坏 `YieldKind` 既有三变体：FFI 的穷尽匹配保持编译）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Awaiting {
    Input,
    Time { until_ms: u64 },
}

/// `step_ext` / `resume` 的扩展结果：旧三态在 `Yield`，等待态单列。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExtendedYield {
    Yield(StepOutcome),
    AwaitingInput { executed: u64 },
    AwaitingTime { executed: u64, until_ms: u64 },
}

/// 一次 FOR/REPEAT 运行的循环上下文（按调用帧回退；取代 C# 的静态 JumpTo/COUNT）。
#[derive(Clone, Copy, Debug)]
pub(crate) struct LoopState {
    pub rec: u32,
    pub counter: i64,
    pub end: i64,
    pub step: i64,
    pub repeat: bool,
}

/// M3b 数据节条目：DATA 的字符串表达式句柄 / DATAFORM 的模板句柄。
/// 只登记句柄、不立即求值——值在消费（STRDATA 选中该组）时求值，
/// 对齐 C# Process.ScriptProc.cs:849-858（DATA 行的 Term 在消费循环里才 `GetStrValue`）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DataItem {
    Expr(ExprIdx),
    Form(FormIdx),
}

/// M3b 运行时数据表（`DATA`/`DATAFORM` 插入、`DATALIST`..`ENDLIST` 成组、`STRDATA` 读取、`RESETDATA` 清空）。
///
/// 与 C# 的差异：C# 的 dataList 是装载期挂在消费者语句上的静态结构（ErbLoader.cs:1466-1499），
/// 没有运行时表；FlatImage 还没有消费者侧边表，故本 exec 用运行时表承载「插入/读取/重置」。
/// 每组 = 一个可选条目列表（单行 DATA/DATAFORM 为 len=1 组；DATALIST..ENDLIST 为多行组）。
#[derive(Debug, Default)]
pub(crate) struct DataTable {
    pub groups: Vec<Vec<DataItem>>,
    /// 打开中的 DATALIST 累积器（None = 不在 DATALIST 内）。
    pub open: Option<Vec<DataItem>>,
}

impl DataTable {
    pub fn clear(&mut self) {
        self.groups.clear();
        self.open = None;
    }
}

/// GAMEBASE.CSV 常量（`GameBase.LoadGameBaseCsv`，C# `GameBase.cs:106-211`；
/// Kotlin `GameBaseData`/`GameBaseLoader`）。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GameBaseConsts {
    pub game_code: i64,
    pub version: i64,
    pub allow_version: i64,
    pub default_chara: i64,
    pub no_item: i64,
    pub author: String,
    pub info: String,
    pub year: String,
    pub title: String,
    pub url: String,
    pub version_name: String,
}

/// 控制台块流片段类型：直接复用 ports 单源枚举（仅 Text=0 / Newline=1）。
pub use rusera_vm_ports::host_state::ConsoleChunkKind as PrintKind;

/// 控制台片段（`seq` 全局单调递增，不复用）。
///
/// W15-A：每个 chunk 产出时**冻结当时的控制台样式**（前景/背景/文本底/字体样式位/字体名），
/// 对应 Kotlin `LineBufferConsoleSink` 每条显示行携带的 `foreColor/backColor/textBg/styleMask/fontName`
/// （`LineBufferConsoleSink.kt:2415-2423` 的 setter 写活状态、打印时随块快照）。
/// `None` 表示该通道未设置（宿主用默认色/默认字体）；`font_style` 是 FONTBOLD/ITALIC/REGULAR/
/// FONTSTYLE 的位掩码（`Process.cs:1508-1530`）；`font_face` 空串表示默认字体
/// （`EmueraConsole.cs:2826-2836`：空 SETFONT 回落 `Config.FontName`，默认名解析归宿主）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConsoleChunk {
    pub seq: u64,
    pub kind: PrintKind,
    pub text: ErbStr,
    /// 前景色 RGB（SETCOLOR/SETCOLORBYNAME/RESETCOLOR 前景通道）；`None`=默认前景。
    pub fore: Option<(u8, u8, u8)>,
    /// 背景色 RGB（SETBGCOLOR/RESETBGCOLOR）；`None`=默认背景。
    pub back: Option<(u8, u8, u8)>,
    /// 文本底色（TEXT_BGC_ON/OFF 的 RGB + 不透明度）；`None`=未启用文本底。
    pub text_bg: Option<(i64, i64)>,
    /// 字体样式位掩码（粗体/斜体等；FONTSTYLE 替换、FONTBOLD/ITALIC 叠加、FONTREGULAR 复位）。
    pub font_style: i32,
    /// 字体名（SETFONT 原始请求面；空串=宿主默认字体）。
    pub font_face: ErbStr,
    /// 行对齐快照（0=左 / 1=中 / 2=右），与 `TextLine.alignment` 同口径；块产出时冻结。
    pub alignment: i32,
}

/// `console_delta` 返回：`seq >= seq_base` 的片段（按输出顺序）。
///
/// 正常连续增量：`seq_base == 请求的 since_seq`。若请求起点已滚出保留窗口
/// （`since_seq < 窗口 base_seq`），则为**新全屏快照**：`seq_base == base_seq > since_seq`，
/// `chunks` 是完整保留窗口。调用方用 `delta.seq_base > since_seq` 判定需重置旧显示态。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConsoleDelta {
    pub seq_base: u64,
    pub chunks: Vec<ConsoleChunk>,
}

/// A3：ALIGNMENT 语句的显示对齐方式（`EmueraConsole.cs` 的 `TextAlign` 语义；
/// Kotlin `StatementExecutor.kt:519-527` 把字符串 `LEFT/CENTER/RIGHT` 映射成三态）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Alignment {
    Left,
    Center,
    Right,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Phase {
    Idle,
    Running,
    Returned,
    Failed,
    Aborted,
}

/// 调用帧：locals / args 用扁平 arena（基址 + 长度），返回值写入调用者局部槽 `ret_dst`。
#[derive(Clone, Copy, Debug)]
pub(crate) struct Frame {
    pub fn_id: u32,
    pub pc: StmtIdx,
    pub int_base: u32,
    pub int_len: u32,
    pub str_base: u32,
    pub str_len: u32,
    pub arg_int_base: u32,
    pub arg_int_len: u32,
    pub arg_str_base: u32,
    pub arg_str_len: u32,
    pub ret_dst: u32,
    /// A1：调用位是否字符串返回（`_CALL` 的 STR_RET 标志，`Vm.kt:2179` / `:3137`）。
    pub ret_str: bool,
    /// 旧尾调「延迟丢弃被替换帧」的兼容字段：真正原地换帧后恒为 0，返回路径不再消费；
    /// 保留字段是为了不迫使范围外的 `Frame` 测试字面量同步删列。
    #[allow(dead_code)]
    pub tail_skip: u32,
    pub charged_vars: u64,
    /// 进入该帧时的循环栈深度；RETURN 时回退到此处。
    pub loop_base: u32,
    /// W9-REF：该帧在 `KernelExec::ref_aliases` 中的别名区间 `[ref_base, ref_base + ref_len)`；
    /// RETURN 时截断回 `ref_base`，递归/嵌套帧各自独立。
    pub ref_base: u32,
    pub ref_len: u32,
    /// W20-L2 B5：该帧 `locals_float` 区间 `[float_base, float_base + float_len)`；
    /// RETURN 时截断回 `float_base`（与 int/str 帧桶同口径）。
    pub float_base: u32,
    pub float_len: u32,
    /// 私有 CONST 局部槽位图（0..128 槽；更高槽回落 image 表线性扫描）。
    pub const_int_lo: u64,
    pub const_int_hi: u64,
    pub const_str_lo: u64,
    pub const_str_hi: u64,
}

/// W9-REF：REF 形参别名的目标存储（绝对槽位，不随帧相对下标解释）。
///
/// 绑定时刻即解析到最终存储（转发 REF 实参穿透调用者别名表），所以目标只指向
/// 真实槽位，不会再指向某个别名描述槽。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RefTarget {
    /// `locals_int` 绝对下标（某祖先帧的局部 INT 槽）。
    LocalInt(u32),
    /// `locals_str` 绝对下标。
    LocalStr(u32),
    /// 全局 INT 槽。
    GlobalInt(u32),
    /// 全局 STR 槽。
    GlobalStr(u32),
    /// `args_int` 绝对下标（旧式 ARG 数组的扫描/别名目标）。
    ArgInt(u32),
    /// `args_str` 绝对下标。
    ArgStr(u32),
    /// 系统 store 实存 INT 数组（def id + 线性元素基址；TARGET 等 REF 实参）。
    SysInt { def: u32, base: u32 },
    /// 系统 store 实存 STR 数组。
    SysStr { def: u32, base: u32 },
}

/// W9-REF：一条帧级别名绑定：callee 帧内相对槽 `[slot, slot + len)` 映射到
/// `target` 起的连续槽（数组元素 `slot + k` ↔ `target + k`）。`is_str` 区分 INT/STR 命名空间。
#[derive(Clone, Copy, Debug)]
pub(crate) struct RefAlias {
    pub slot: u32,
    pub len: u32,
    pub is_str: bool,
    pub target: RefTarget,
    /// 最终目标实际可用的槽数（实参变量的真实长度）；`slot + off` 超出它即越界错误。
    pub target_len: u32,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Counters {
    pub calls: u64,
    pub returns: u64,
    pub callforms: u64,
    pub prints: u64,
    pub statements: u64,
    pub errors: u64,
    pub aborts: u64,
    pub max_depth: u32,
    pub extra_args_ignored: u64,
}

/// 统计快照（OP_STATS 填充用；wire 侧字段是它的子集）。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ExecStats {
    pub calls: u64,
    pub returns: u64,
    pub callforms: u64,
    pub prints: u64,
    pub statements: u64,
    pub errors: u64,
    pub aborts: u64,
    pub heap_used: u64,
    pub heap_peak: u64,
    pub alloc_count: u64,
    pub heap_soft_limit: u64,
    pub class_committed: [u64; 8],
    pub mapped_program_bytes: u64,
    pub program_strings_bytes: u64,
    pub block_window_bytes: u64,
    pub block_blocks: u32,
    pub variables_bytes: u64,
    pub strings_live_bytes: u64,
    pub strings_live_count: u64,
    pub console_bytes: u64,
    pub module_bytes: u64,
    pub poisoned: bool,
    pub poison_class: u8,
    pub max_depth: u32,
    pub extra_args_ignored: u64,
}

/// OOM 报告（FFI `last_error` 首行 `class=… requested=… committed=… limit=…` 的来源）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OomReport {
    pub class: u8,
    pub requested: u64,
    /// 失败时刻全局已记字节（`HeapBudget::live`）。
    pub committed: u64,
    pub limit: u64,
}

pub struct ProfileData {
    pub op_ns: Vec<u64>,
    pub op_cnt: Vec<u64>,
    pub fn_ns: Vec<u64>,
    pub fn_cnt: Vec<u64>,
}

impl ProfileData {
    pub fn total_ns(&self) -> u64 {
        self.op_ns.iter().sum()
    }
    pub fn total_cnt(&self) -> u64 {
        self.op_cnt.iter().sum()
    }
}

/// 单线程内核执行器（默认镜像类型 `FlatImage`；可泛型为其他 `FlatStmtSource`）。
pub struct KernelExec<S: FlatStmtSource = FlatImage> {
    /// 诊断采样（默认 None；仅 host 探针开启，逐语句计时会显著放慢执行）。
    profile: Option<ProfileData>,
    /// 函数调用点解析缓存（按 call_idx 稠密表；0=未解析，高位置位=纯内建 id，
    /// 其余=用户函数 id+1，`u32::MAX`=走慢路（宿主内建/特殊 HTML/未知名））。
    pub(crate) call_res_cache: Vec<u32>,
    pub(crate) image: S,
    cfg: ExecConfig,
    table: DispatchTable<S>,
    pub(crate) phase: Phase,
    pub(crate) frames: Vec<Frame>,
    pub(crate) locals_int: Vec<ErbInt>,
    pub(crate) locals_str: Vec<Option<ErbStr>>,
    /// 动态私有变量压帧初值（按函数 id 索引；Kotlin `DynamicIntUserVar.scopeIn` /
    /// `DynamicStrUserVar.scopeIn` 每次进作用域填 spec 默认值）。
    pub(crate) local_int_init: Vec<Vec<(u32, i64)>>,
    pub(crate) local_str_init: Vec<Vec<(u32, ErbStr)>>,
    pub(crate) args_int: Vec<ErbInt>,
    pub(crate) args_str: Vec<ErbStr>,
    /// W9-REF：帧级别名 arena（append-only，随帧 RETURN 截断；Frame 保持 Copy）。
    pub(crate) ref_aliases: Vec<RefAlias>,
    pub(crate) globals_int: Vec<ErbInt>,
    pub(crate) globals_str: Vec<ErbStr>,
    /// W17-L4：用户 FLOAT 全局槽（独立于 INT/STR 桶；`EXPR_GLOBAL_REAL` 读、
    /// `write_global_real` 写）。不进 `VarRef` 枚举，避免 L1 `call.rs` 穷尽匹配。
    pub(crate) globals_real: Vec<f64>,
    /// W17-L4：continue-on-gap 命中记录（只增不改；`clear_gap_hits` 可清）。
    pub(crate) gap_hits: Vec<GapHit>,
    pub(crate) console: ConsoleRetention,
    pub(crate) next_seq: u64,
    pub(crate) now_ms: u64,
    pub(crate) latched: Option<ErbError>,
    abort: std::sync::Arc<AtomicBool>,
    pub(crate) budget: HeapBudget,
    pub(crate) poisoned: bool,
    pub(crate) poison_class: u8,
    pub(crate) oom: Option<OomReport>,
    pub(crate) counters: Counters,
    pub(crate) loops: Vec<LoopState>,
    pub(crate) repeat_count: i64,
    pub(crate) awaiting: Option<Awaiting>,
    pub(crate) overflow_warnings: u64,
    /// M3b：运行时数据表与统计（`data_charged` = 已记到 Variables 类的表字节数）。
    pub(crate) data_table: DataTable,
    pub(crate) data_charged: u64,
    /// M3b：STRDATA 选组用 SFMT（默认种子 0，宿主可 `reseed_rng`；确定性，不用墙钟）。
    pub(crate) rng: rusera_vm_rng::SharedRng,
    /// W2-wire：注入的宿主端口组（`None` = 无宿主，有状态内建维持 `Unsupported`）。
    pub(crate) host: Option<HostBundle>,
    /// W2-wire：当前输入等待规格（`Awaiting::Input` 期间有效，离开等待即清）。
    pub(crate) wait_spec: Option<WaitSpec>,
    /// 输入等待的默认值（INPUT/INPUTS/TINPUT/TINPUTS 的缺省实参；空提交时采用）。
    pub(crate) wait_default_int: i64,
    pub(crate) wait_default_str: ErbStr,
    /// W27-L4：当前 Text 等待是否为 INPUTANY（提交按整数/字符串互斥写回，Kotlin :781-792）。
    pub(crate) input_any_value: bool,
    /// BEGIN / FORCE_BEGIN 请求的入口标签（执行被中止，由 session 消费）。
    pub(crate) begin_request: Option<ErbStr>,
    /// LOADDATA 成功后的读档交接位（Process.cs:1860-1861 ClearFunctionList +
    /// LoadData_DataLoaded；run_ext 清帧后置位，由 session 驱动读档三态）。
    pub(crate) load_data_request: bool,
    /// W27-L5：QUIT 家族退出请求（run_ext 消费 Action::Quit 后写入；session/FFI 经
    /// [`KernelExec::take_quit_request`] 取走，镜像 begin_request 通道）。
    pub(crate) quit_request: Option<crate::system_statements::QuitRequest>,
    /// W27-L5：SKIPLOG 的 mesSkip 态（Kotlin `ExecContext.mesSkip`；C# `Process.MesSkip`）。
    pub(crate) mes_skip: bool,
    /// W27-L5：CALLTRAIN/STOPCALLTRAIN/DOTRAIN 有界训练请求记录（headless 观测口）。
    pub(crate) w27_train: TrainEventLog,
    /// W27-L5：DUMPRAND 最近一次 SFMT 状态快照（625 字；RANDDATA 数组写回待 store 接线）。
    pub(crate) w27_rand_dump: Option<[u64; rusera_vm_rng::RANDDATA_LEN]>,
    /// W28-L2：RETURNF/_RETF 浮点结果寄存器（Kotlin `code/Vm.kt:1121` `floatResult`；
    /// 帧槽无浮点列，嵌套 CALLF 经此通道回写，顶层经 [`KernelExec::float_result`] 取）。
    pub(crate) float_result: Option<f64>,
    /// W28-L2：RESETDATA 的 EM 保存池/会话级复位钩子（默认 None=no-op；session/host 注入）。
    pub(crate) reset_data_hook: Option<Box<dyn crate::data::ResetDataHook>>,
    /// A3：控制台前景色（`None` = 默认）。`(r, g, b)` 每通道 0..=255。
    pub(crate) console_fore: Option<(u8, u8, u8)>,
    /// A3：控制台背景色（`None` = 默认）。
    pub(crate) console_back: Option<(u8, u8, u8)>,
    /// TEXT_BGC_ON/OFF：正文区文字衬底（`None` = 关闭/无衬底；`(rgb, opacity 百分比 0..=100)`，
    /// Kotlin `GraphicsSink.kt:215-232` 原样转发两整数，关闭哨兵 `rgb < 0`）。
    pub(crate) console_text_bg: Option<(i64, i64)>,
    /// GAMEBASE 常量（`GAMEBASE_*` 伪变量求值源）。
    pub(crate) game_base: GameBaseConsts,
    /// emuera.config 键值表（大写键 → 原始值），GETCONFIG/GETCONFIGS 数据源。
    pub(crate) config_map: std::collections::HashMap<String, String>,
    /// `WINDOW_TITLE` 系统伪变量当前值（Kotlin `VariableStore.kt:3968-3972`：唯一可写伪变量）。
    pub(crate) window_title: ErbStr,
    /// 当前字体样式位掩码（1=粗体 2=斜体 4=删除线 8=下划线；FONTSTYLE/FONTBOLD/...）。
    pub(crate) console_font_style: i32,
    /// W15-A：SETFONT 请求的字体名（原始字符串；空串=宿主默认字体）。
    /// C# `Process.cs:1531-1534` → `EmueraConsole.cs:2826-2836`：非空写 `userStyle.Fontname`，
    /// 空串回落 `Config.FontName`；内核不持有 Config，默认名解析归宿主显示层。
    pub(crate) console_font: ErbStr,
    /// A3：ALIGNMENT 设置的文本对齐（默认左对齐；`RESETDATA` 复位到 `Left`）。
    pub(crate) console_alignment: Alignment,
    /// A3：REDRAW 设置的重绘模式（默认 0；`RESETDATA` 不复位——Kotlin `:1103-1117` 只复位
    /// 前景/样式/字体/对齐）。
    pub(crate) console_redraw: i64,
    /// A2：系统变量仓储（`rusera-vm-store`）与名字/伪变量索引（B-1 桥，见 `sysvar.rs`）。
    /// 角色槽数默认 128（Emuera 4.981 默认 `CHARANUM` 上限；宿主可改）。
    pub(crate) sys: crate::sysvar::SysVars,
    /// W7-keyword：关键字表（ERD 用户字典 + 系统 CSV 关键字表；默认空表 ⇒
    /// GETNUM/GETNUMB 未命中 -1、ERDNAME 空串）。宿主经 `set_keyword_tables` 注入。
    pub(crate) keywords: crate::keyword::KeywordTables,
    /// A3：全局存档钩子（`LOADGLOBAL`/`SAVEGLOBAL`；`None` = 无宿主：
    /// `LOADGLOBAL` 写 0、`SAVEGLOBAL` 报 `CodeEE(ErrorSavingGlobalData)`）。
    pub(crate) global_save: Option<Box<dyn crate::global_save::GlobalSave>>,
    /// W19-L2：`wait_default_int` 是否来自 INPUT/TINPUT 的显式缺省实参（对应 C#
    /// `InputRequest.HasDefValue`）。超时路径仅在有显式默认时回写整数；无默认时空串
    /// `long.TryParse` 失败、留在等待（EmueraConsole.cs:1120-1128）。
    pub(crate) wait_default_int_present: bool,
    /// W19-L1 SKIPDISP 状态机当前值（Kotlin `ExecContext.skipPrint`；C# `Process.SkipPrint`，
    /// `Process.cs:86`）。`true` 时所有控制台文本/换行块在 `flow.rs::emit_text` 漏斗被丢弃，
    /// 不发 ConsoleChunk。运行期态，不入存档（C# 仅 `Process.cs` 私有字段，`ProcessState` 无此列）。
    pub(crate) skip_print: bool,
    /// W19-L1 NOSKIP 保存槽（Kotlin `ExecContext.saveSkip`；C# `Process.saveSkip`，`Process.cs:122`）。
    /// 单槽而非栈：忠实 Kotlin `StatementExecutor.kt:1049-1057` / C# `Process.cs:1595-1613`
    /// （嵌套 NOSKIP 时内层覆盖外层，ENDNOSKIP 按最后一次保存恢复）。
    pub(crate) save_skip: bool,
    /// W20-L1：存档/读档语句族钩子（`SAVEDATA`/`LOADDATA`/`SAVECHARA`/...；
    /// `None` = 无宿主，语句走显式错误通道，不 panic）。
    pub(crate) game_save: Option<Box<dyn crate::game_save::GameSave>>,
    /// W20-L1/L31-P4-5：最近一次 1/0 存档语句（SAVECHARA/LOADCHARA/LOADVAR）失败的诊断；
    /// 执行期只读诊断面，不入存档/会话状态。每次 1/0 调用入口清旧，成功/换钩子清空。
    pub(crate) game_save_failure: Option<crate::game_save::GameSaveFailure>,
    /// W20-L2 B5：函数帧私有 FLOAT 槽（独立于 `locals_int`/`locals_str`；
    /// `VarRef::LocalFloat` 与 `EXPR_LOCAL_REAL` 读、`assign` 的 Real 臂写）。
    /// 随 `push_callee`/`push_callee_typed` 按帧扩容、RETURN 截断，不进存档。
    pub(crate) locals_float: Vec<f64>,
    /// W28-L4 r5：PRINT_ABL/PALAM 显示投影端口（session 适配 host CharaDisplayStore）。
    pub(crate) w28_chara_port: Option<Box<dyn crate::kernel_ports::CharaDisplayPort>>,
    /// W28-L4 r5：CALLSHARP 异步调用观察端口（异步等待协议落地前的最小缝）。
    pub(crate) w28_async_port: Option<Box<dyn crate::kernel_ports::AsyncCallPort>>,
    /// W28-L4 r14：场景切换边界闸门（CALLSHARP SCENECHANGED 置位；session 拥有具体状态机）。
    pub(crate) w28_scene_gate: Option<Box<dyn crate::scene_gate::SceneChangeBoundaryPort>>,
    /// P3-2 诊断计数：ADDCHARA 模板回填时无 CharacterPort 而降级为空槽的次数。
    pub(crate) chara_template_no_port: u64,
    /// P3-2 诊断计数：模板回填时 store 缺失期望系统变量定义而跳过的列数。
    pub(crate) chara_template_missing_defs: u64,
    /// SAVEGLOBAL 钩子失败时的宿主诊断详情（C# 只抛固定 Lang 文案，本字段不改变
    /// 错误消息，仅避免钩子返回的 detail 永久丢失）。
    pub(crate) global_save_error_detail: Option<String>,
    /// 字符串字面量（EXPR_STR）的 ErbStr 缓存：按 string id 索引，首次求值构造一次，
    /// 之后只做 Rc 句柄克隆（预算预检仍逐次执行，不改变 OOM 语义）。
    pub(crate) str_lit_cache: Vec<Option<ErbStr>>,
    /// 系统变量引用记录（call_expr 记录号）→ 名字解析结果缓存：0 = 未解析，
    /// `id + 1` = 实存 def id（高位 0），`SYS_PSEUDO_TAG | idx` = 伪变量表下标。
    /// call_expr 记录在 image 生命周期内不可变，缓存跨语句/跨回合永久有效。
    pub(crate) sys_rec_cache: Vec<u32>,
    /// 调用热路径 scratch：形参表/缺省表/绑定预计算结果/实参绑定 Vec 跨调用复用容量，
    /// 避免每 CALL 一次分配多个 Vec（调用返回/换帧完成后即归还）。
    pub(crate) call_params_scratch: Vec<crate::source::ParamSlot>,
    pub(crate) call_defaults_scratch: Vec<Option<crate::source::ParamDefault>>,
    pub(crate) call_prepared_scratch: Vec<crate::call::BoundParam>,
    pub(crate) call_bindings_scratch: Vec<crate::call::ArgBinding>,
    /// 表达式内用户调用实参绑定缓冲池：按嵌套深度复用 Vec 容量，消除每调用一次堆分配。
    pub(crate) expr_bindings_pool: Vec<Vec<crate::call::ArgBinding>>,
    /// 镜像全局元数据缓存（image 装载后不变）：RESULT/COUNT 保留槽边界与全局 CONST 区间。
    pub(crate) getvar_result_slots_cache: u32,
    pub(crate) getvar_count_base_cache: u32,
    pub(crate) getvar_count_slots_cache: u32,
    pub(crate) global_const_int_ranges: Vec<(u32, u32)>,
    pub(crate) global_const_str_ranges: Vec<(u32, u32)>,
}

/// 解释循环内联热派发：命中 4 个最高频 op 时就地完成，返回 `Ok(true)` 表示已处理并提交 pc；
/// `Ok(false)` 交给通用 `dispatch_step`（保证 CALL/RETURN/HTML/异常面完全一致）。
/// `$op` 由调用方本轮的取指提供：派发路径不再二次 `image.op(pc)`（观测式 source 每次
/// `op` 都记一条取指事件，重复取指会让 trace 多记一条伪指令）。
macro_rules! hot_step {
    ($exec:ident, $pc:ident, $op:ident) => {{
        (|| -> Result<bool, ErbError> {
        let pc = $pc;
        let op = $op;
        match op {
            OP_ASSIGN => {
                if let Some((dst, expr)) = $exec.image().assign_site(pc) {
                    // 求值期间（内建警告 / 错误行号 / current_source_line）帧 pc 须是当前语句。
                    if let Some(f) = $exec.frames.last_mut() {
                        f.pc = pc;
                    }
                    $exec.assign(dst, expr)?;
                    $pc = pc + 1;
                    Ok(true)
                } else {
                    Ok(false)
                }
            }
            OP_JUMP => {
                if let Some(target) = $exec.image().jump_target_site(pc) {
                    if target >= $exec.image().stmt_count() {
                        if let Some(f) = $exec.frames.last_mut() {
                            f.pc = pc;
                        }
                        Err($exec.exec_error(
                            ExecErrorKind::InvalidOperand,
                            "jump target out of range",
                        ))
                    } else {
                        $pc = target;
                        Ok(true)
                    }
                } else {
                    Ok(false)
                }
            }
            OP_JUMP_IF_FALSE => {
                if let Some((expr, target)) = $exec.image().jump_if_false_site(pc) {
                    if let Some(f) = $exec.frames.last_mut() {
                        f.pc = pc;
                    }
                    if $exec.eval_bool(expr)? {
                        $pc = pc + 1;
                    } else {
                        if target >= $exec.image().stmt_count() {
                            return Err($exec.exec_error(
                                ExecErrorKind::InvalidOperand,
                                "jump target out of range",
                            ));
                        }
                        $pc = target;
                    }
                    Ok(true)
                } else {
                    Ok(false)
                }
            }
            OP_NOP => {
                $pc = pc + 1;
                Ok(true)
            }
            _ => Ok(false),
        }
        })()
    }};
}

impl<S: FlatStmtSource> KernelExec<S> {
    #[inline]
    #[inline]
    pub(crate) fn max_expr_depth(&self) -> u32 {
        self.cfg.max_expr_depth
    }

    #[inline]
    pub(crate) fn is_global_const_slot(&self, slot: u32, is_str: bool) -> bool {
        let ranges = if is_str {
            &self.global_const_str_ranges
        } else {
            &self.global_const_int_ranges
        };
        if ranges.is_empty() {
            return false;
        }
        let idx = ranges.partition_point(|&(b, _)| b <= slot);
        idx > 0 && slot < ranges[idx - 1].1
    }
}

/// `sys_rec_cache` 中伪变量项的标记位；低 31 位为伪变量表下标。
pub(crate) const SYS_PSEUDO_TAG: u32 = 0x8000_0000;

/// `dispatch_step` 的统一结果：Next/Jump/Call/CallTyped 与 OP_GAP 跳过已在派发层提交，
/// 只剩两个解释循环各自处理的边界动作。
enum StepEffect {
    Continue,
    Return { value: Option<Value> },
    AwaitInput,
    AwaitTime { until_ms: u64 },
    Begin { name: ErbStr },
    Quit { restart: bool, force: bool },
    LoadData,
}

impl<S: FlatStmtSource> KernelExec<S> {
    fn build_with_limit(image: S, cfg: ExecConfig, heap_limit: u64) -> (Self, Option<BudgetError>) {
        let (gi, gs) = image.global_counts();
        let gr = image.global_real_count();
        let global_int_init: Vec<(u32, i64)> = image.global_int_init().to_vec();
        let global_str_init: Vec<(u32, String)> = image.global_str_init().to_vec();
        let global_real_init: Vec<(u32, f64)> = image.global_real_init().to_vec();
        let fcount = image.function_count() as usize;
        let str_count = image.string_count() as usize;
        let call_expr_count = image.call_expr_count() as usize;
        let mut local_int_init: Vec<Vec<(u32, i64)>> = vec![Vec::new(); fcount];
        for &(fn_id, slot, v) in image.func_local_int_init() {
            if let Some(list) = local_int_init.get_mut(fn_id as usize) {
                list.push((slot, v));
            }
        }
        let mut local_str_init: Vec<Vec<(u32, ErbStr)>> = vec![Vec::new(); fcount];
        for &(fn_id, slot, sid) in image.func_local_str_init() {
            if let Some(list) = local_str_init.get_mut(fn_id as usize) {
                list.push((slot, ErbStr::from_units(image.string(sid))));
            }
        }
        let getvar_result_slots_cache = image.getvar_result_slots();
        let getvar_count_base_cache = image.getvar_count_base();
        let getvar_count_slots_cache = image.getvar_count_slots();
        let mut global_const_int_ranges = Vec::new();
        let mut global_const_str_ranges = Vec::new();
        for &(b, len, is_str) in image.global_const_ranges() {
            if len == 0 {
                continue;
            }
            let e = b.saturating_add(len);
            if is_str {
                global_const_str_ranges.push((b, e));
            } else {
                global_const_int_ranges.push((b, e));
            }
        }
        // 区间按基址排序合并，后续 `is_global_const_slot` 可 O(log n) 二分判定。
        for ranges in [&mut global_const_int_ranges, &mut global_const_str_ranges] {
            ranges.sort_unstable();
            let mut merged: Vec<(u32, u32)> = Vec::with_capacity(ranges.len());
            for (b, e) in ranges.iter().copied() {
                if let Some(last) = merged.last_mut() {
                    if b <= last.1 {
                        if e > last.1 {
                            last.1 = e;
                        }
                        continue;
                    }
                }
                merged.push((b, e));
            }
            *ranges = merged;
        }
        let table = DispatchTable::new();
        let mut exec = KernelExec {
            profile: None,
            call_res_cache: Vec::new(),
            image,
            cfg,
            table,
            phase: Phase::Idle,
            frames: Vec::new(),
            locals_int: Vec::new(),
            locals_str: Vec::new(),
            local_int_init,
            local_str_init,
            args_int: Vec::new(),
            args_str: Vec::new(),
            ref_aliases: Vec::new(),
            globals_int: vec![0; gi as usize],
            globals_str: vec![ErbStr::empty(); gs as usize],
            globals_real: vec![0.0; gr as usize],
            gap_hits: Vec::new(),
            console: ConsoleRetention::new(cfg.console_retention_chunks),
            next_seq: 0,
            now_ms: 0,
            latched: None,
            abort: std::sync::Arc::new(AtomicBool::new(false)),
            budget: HeapBudget::new(),
            poisoned: false,
            poison_class: 0,
            oom: None,
            counters: Counters::default(),
            loops: Vec::new(),
            repeat_count: 0,
            awaiting: None,
            overflow_warnings: 0,
            data_table: DataTable::default(),
            data_charged: 0,
            rng: rusera_vm_rng::SharedRng::new(0),
            host: None,
            wait_spec: None,
            wait_default_int: 0,
            wait_default_str: ErbStr::empty(),
            input_any_value: false,
            begin_request: None,
            load_data_request: false,
            quit_request: None,
            mes_skip: false,
            w27_train: TrainEventLog::default(),
            w27_rand_dump: None,
            console_fore: None,
            console_back: None,
            console_text_bg: None,
            console_alignment: Alignment::Left,
            console_font_style: 0,
            console_font: ErbStr::empty(),
            game_base: GameBaseConsts::default(),
            config_map: std::collections::HashMap::new(),
            window_title: ErbStr::empty(),
            console_redraw: 0,
            sys: crate::sysvar::SysVars::new(128),
            keywords: crate::keyword::KeywordTables::new(),
            global_save: None,
            wait_default_int_present: false,
            skip_print: false,
            save_skip: false,
            game_save: None,
            game_save_failure: None,
            locals_float: Vec::new(),
            w28_chara_port: None,
            w28_async_port: None,
            w28_scene_gate: None,
            float_result: None,
            reset_data_hook: None,
            chara_template_no_port: 0,
            chara_template_missing_defs: 0,
            global_save_error_detail: None,
            str_lit_cache: vec![None; str_count],
            sys_rec_cache: vec![0; call_expr_count],
            call_params_scratch: Vec::new(),
            call_defaults_scratch: Vec::new(),
            call_prepared_scratch: Vec::new(),
            call_bindings_scratch: Vec::new(),
            expr_bindings_pool: Vec::new(),
            getvar_result_slots_cache,
            getvar_count_base_cache,
            getvar_count_slots_cache,
            global_const_int_ranges,
            global_const_str_ranges,
        };
        if heap_limit > 0 {
            exec.budget.set_limit(heap_limit);
        }
        // 全局变量装载初值（`#DIM CONST X = n` / `#DIMS CONST S = "..."`，Kotlin
        // `SystemVariableBootstrap.kt:368-391` 的 declareUserVar + CONFIG 常量覆盖 + rememberConstant）。
        for (idx, v) in global_int_init {
            if let Some(slot) = exec.globals_int.get_mut(idx as usize) {
                *slot = v;
            }
        }
        for (idx, s) in global_str_init {
            if let Some(slot) = exec.globals_str.get_mut(idx as usize) {
                *slot = ErbStr::from_str(&s);
            }
        }
        for (idx, v) in global_real_init {
            if let Some(slot) = exec.globals_real.get_mut(idx as usize) {
                *slot = v;
            }
        }
        // 构造完成即建立派生镜像不变量：RESULT 槽来自系统权威，COUNT[0]=循环权威 0。
        exec.sync_reserved_from_store(false);
        let gbytes = exec.globals_int.len() as u64 * 8
            + exec.globals_str.len() as u64 * 8
            + exec.globals_real.len() as u64 * 8;
        if gbytes > 0 {
            if let Err(be) = exec.budget.try_charge(BudgetClass::Variables, gbytes) {
                return (exec, Some(be));
            }
        }
        (exec, None)
    }

    /// 创建执行器（不执行；全局变量按镜像声明数分配，从 0 / 空串开始）。
    /// 保留兼容行为：极限情况下构造期 OOM 以 poisoned 执行器返回；新调用方应使用
    /// [`Self::try_new_with_limit`] 获取显式错误。
    pub fn new(image: S, cfg: ExecConfig) -> Self {
        let (mut exec, oom) = Self::build_with_limit(image, cfg, 0);
        if let Some(be) = oom {
            exec.record_oom(BudgetClass::Variables, &be);
        }
        exec
    }

    /// 可失败构造：全局变量初值记账 OOM 时返回 `Err(OutOfMemory)`，不产出 poisoned 执行器。
    pub fn try_new(image: S, cfg: ExecConfig) -> Result<Self, ErbError> {
        Self::try_new_with_limit(image, cfg, 0)
    }

    /// 同 [`Self::try_new`]，并在构造前设置堆软上限（把构造期 OOM 变成可复现错误通道）。
    pub fn try_new_with_limit(
        image: S,
        cfg: ExecConfig,
        heap_limit: u64,
    ) -> Result<Self, ErbError> {
        let (mut exec, oom) = Self::build_with_limit(image, cfg, heap_limit);
        if let Some(be) = oom {
            exec.record_oom(BudgetClass::Variables, &be);
            return Err(exec.poison_error());
        }
        Ok(exec)
    }

    #[inline]
    pub fn image(&self) -> &S {
        &self.image
    }


    /// 开启逐语句诊断计时（host 探针专用；生产路径保持 None）。
    pub fn enable_profile(&mut self) {
        let fns = self.image.function_count() as usize;
        self.profile = Some(ProfileData {
            op_ns: vec![0; 251],
            op_cnt: vec![0; 251],
            fn_ns: vec![0; fns],
            fn_cnt: vec![0; fns],
        });
    }

    /// 读取诊断采样；`reset=true` 清零后重新累计。
    pub fn take_profile(&mut self, reset: bool) -> Option<ProfileData> {
        let p = self.profile.as_mut()?;
        let out = ProfileData {
            op_ns: p.op_ns.clone(),
            op_cnt: p.op_cnt.clone(),
            fn_ns: p.fn_ns.clone(),
            fn_cnt: p.fn_cnt.clone(),
        };
        if reset {
            for v in p.op_ns.iter_mut() { *v = 0; }
            for v in p.op_cnt.iter_mut() { *v = 0; }
            for v in p.fn_ns.iter_mut() { *v = 0; }
            for v in p.fn_cnt.iter_mut() { *v = 0; }
        }
        Some(out)
    }

    /// w7-lazy：懒降级钩子需要可变访问语句源（仅用于 call.rs 的 prepare_function；不改 exec 语义）。
    #[inline]
    pub(crate) fn image_mut(&mut self) -> &mut S {
        &mut self.image
    }

    /// SPLIT 等按名写入字符串数组时的剩余容量（`LocalStr`/`ArgStr` 按当前帧长度，`GlobalStr` 按全局池）。
    pub(crate) fn str_slot_cap(&self, var: VarRef) -> u32 {
        match var {
            VarRef::LocalStr(b) => {
                let Some(f) = self.frames.last() else {
                    return 0;
                };
                // W24-L1：REF 形参基槽经帧级别名绑定到调用方数组（如 SPLIT_F 的
                // `_LIST` ← 调用方 VAR_COMPONENTS）。SPLIT 容量取绑定实参的运行期
                // 长度 `RefAlias.target_len`（C# Process.cs:1561-1574 GetLength(0)），
                // 不能用 callee 形参帧自身的局部槽数（`f.str_len - b` 只覆盖形参声明槽）。
                if let Some(a) = self.ref_alias_for(f, b, true) {
                    return a.target_len;
                }
                f.str_len.saturating_sub(b)
            }
            VarRef::ArgStr(b) => self
                .frames
                .last()
                .map(|f| f.arg_str_len.saturating_sub(b))
                .unwrap_or(0),
            VarRef::GlobalStr(b) => (self.globals_str.len() as u32).saturating_sub(b),
            _ => 0,
        }
    }

    /// 把动态私有变量的声明初值写进刚分配的帧局部槽（`push_callee*` 在绑定实参前调用；
    /// 语义锚：`UserVariables.kt:2045-2050` `DynamicIntUserVar.scopeIn` 的 `copyInto`、
    /// `:2069-2081` `DynamicStrUserVar.scopeIn/newArray` 按 `spec.defaultsStr` 建新数组）。
    pub(crate) fn apply_local_init(&mut self, fn_id: FnId, base_int: u32, base_str: u32) {
        if let Some(list) = self.local_int_init.get(fn_id as usize) {
            for &(slot, v) in list {
                if let Some(cell) = self.locals_int.get_mut(base_int as usize + slot as usize) {
                    *cell = v;
                }
            }
        }
        if let Some(list) = self.local_str_init.get(fn_id as usize) {
            for (slot, s) in list {
                if let Some(cell) = self.locals_str.get_mut(base_str as usize + *slot as usize) {
                    *cell = Some(s.clone());
                }
            }
        }
    }

    pub fn cfg(&self) -> ExecConfig {
        self.cfg
    }

    /// 把被调函数的形参表/缺省表拷进复用 scratch（元数据不可变，容量跨调用保留）。
    pub(crate) fn stow_func_params(&mut self, fn_id: FnId) {
        self.call_params_scratch.clear();
        self.call_defaults_scratch.clear();
        let params = self.image.func_params(fn_id);
        self.call_params_scratch.extend_from_slice(params);
        let defaults = self.image.func_param_defaults(fn_id);
        self.call_defaults_scratch.extend_from_slice(defaults);
    }

    /// 装配 GAMEBASE 常量（`GAMEBASE_*` 伪变量求值源）。
    pub fn set_game_base(&mut self, game_base: GameBaseConsts) {
        self.game_base = game_base;
    }

    /// 装配 emuera.config 键值表（GETCONFIG/GETCONFIGS 数据源）。
    pub fn set_config_map(&mut self, map: std::collections::HashMap<String, String>) {
        self.config_map = map;
    }

    /// 单键更新 GETCONFIG 原始表（宿主会话热改配置；避免整表取回再替换）。
    pub fn set_config_value(&mut self, key: String, value: String) {
        self.config_map.insert(key, value);
    }

    /// 系统变量具名整数读取（可失败版）：未定义返回 `Ok(None)`，读写故障原样透传。
    pub(crate) fn system_int_named_checked(&self, name: &str) -> Result<Option<i64>, ErbError> {
        let Some(def) = self.sys.resolve(name) else {
            return Ok(None);
        };
        // 系统变量多数是 rank1（如 NEXTCOM/PREVCOM 1000 长），下标必须带 [0]；
        // 只有 rank0 标量才允许空下标（Kotlin 侧一律 longArrayOf(0L)）。
        let idx: &[i64] = match self.sys.def(def).map(|d| d.arg_count()).unwrap_or(0) {
            0 => &[],
            _ => &[0],
        };
        self.sys.read_int(def, idx).map(Some)
    }

    /// 系统变量具名整数读取（仅 crate 内单测断言用的只读便捷包装；生产路径统一走
    /// [`Self::system_int_named_checked`] 透传错误）。
    #[cfg(test)]
    pub(crate) fn system_int_named(&self, name: &str) -> Option<i64> {
        self.system_int_named_checked(name).ok().flatten()
    }

    /// 系统变量具名整数写入（可失败版）：定义缺失或写越界都返回 ErbError。
    pub(crate) fn set_system_int_named_checked(
        &mut self,
        name: &str,
        value: i64,
    ) -> Result<(), ErbError> {
        let Some(def) = self.sys.resolve(name) else {
            return Err(self.exec_error(
                ExecErrorKind::InvalidOperand,
                &format!("system variable {name} is undefined"),
            ));
        };
        let idx: &[i64] = match self.sys.def(def).map(|d| d.arg_count()).unwrap_or(0) {
            0 => &[],
            _ => &[0],
        };
        self.write_int_sys_def(def, idx, value)
    }

    /// 系统变量声明尺寸（rank>=1 取首维；未声明/标量返回 0）。
    pub(crate) fn system_str_array_len(&self, name: &str) -> i32 {
        let Some(def) = self.sys.resolve(name) else {
            return 0;
        };
        self.sys
            .def(def)
            .filter(|d| d.rank >= 1)
            .and_then(|d| d.dims.first().copied())
            .map(|n| n as i32)
            .unwrap_or(0)
    }

    /// 系统字符串数组单格读取（可失败版）。
    pub(crate) fn system_str_named_checked(
        &self,
        name: &str,
        index: i64,
    ) -> Result<Option<ErbStr>, ErbError> {
        let Some(def) = self.sys.resolve(name) else {
            return Ok(None);
        };
        let Some(d) = self.sys.def(def) else {
            return Ok(None);
        };
        if d.rank < 1 {
            return Ok(None);
        }
        self.sys.read_str(def, &[index]).map(Some)
    }

    /// 只读观察：当前全局 INT 槽位值（槽位布局由 `FlatStmtSource::global_counts` 决定）。
    pub fn global_int(&self, idx: u32) -> Option<i64> {
        self.globals_int.get(idx as usize).copied()
    }

    /// 宿主/系统态写全局 INT 槽（`RESULT` 即槽 0；越界返回 `InvalidOperand`）。
    pub fn write_global_int(&mut self, idx: u32, value: i64) -> Result<(), ErbError> {
        if idx as usize >= self.globals_int.len() {
            return Err(self.exec_error(
                ExecErrorKind::InvalidOperand,
                "int variable index out of range",
            ));
        }
        if idx < self.image().getvar_result_slots() {
            return self.write_result_slot(idx, value);
        }
        let count_base = self.image().getvar_count_base();
        let count_slots = self.image().getvar_count_slots();
        if count_slots > 0 && idx >= count_base && idx - count_base < count_slots {
            return self.write_count_slot(idx - count_base, value);
        }
        self.globals_int[idx as usize] = value;
        Ok(())
    }

    /// 只读观察：当前全局 STR 槽位值。
    pub fn global_str(&self, idx: u32) -> Option<ErbStr> {
        self.globals_str.get(idx as usize).cloned()
    }

    fn load_user_global_int(&mut self, idx: u32, v: i64) -> bool {
        let result_slots = self.image().getvar_result_slots();
        if result_slots > 0 && idx < result_slots {
            return self.write_result_slot(idx, v).is_ok();
        }
        let count_base = self.image().getvar_count_base();
        let count_slots = self.image().getvar_count_slots();
        if count_slots > 0 && idx >= count_base && idx - count_base < count_slots {
            return self.write_count_slot(idx - count_base, v).is_ok();
        }
        if let Some(slot) = self.globals_int.get_mut(idx as usize) {
            *slot = v;
            true
        } else {
            false
        }
    }

    /// W17-L5：批量回装用户全局帧（存档恢复）；越界槽位跳过（fail-soft，不 panic），
    /// 返回 `(skipped_ints, skipped_strs)` 计数供读档方发现存档与变量表不一致。
    /// 仅覆盖 INT/STR 桶；REAL 桶经 [`KernelExec::write_global_real`] 单独回装。
    pub fn load_user_globals(
        &mut self,
        ints: &[(u32, i64)],
        strs: &[(u32, String)],
    ) -> (usize, usize) {
        let mut skipped_ints = 0usize;
        let mut skipped_strs = 0usize;
        for (idx, v) in ints {
            if !self.load_user_global_int(*idx, *v) {
                skipped_ints += 1;
            }
        }
        for (idx, s) in strs {
            if let Some(slot) = self.globals_str.get_mut(*idx as usize) {
                *slot = ErbStr::from_str(s);
            } else {
                skipped_strs += 1;
            }
        }
        (skipped_ints, skipped_strs)
    }

    /// 无损回装用户全局 STR 帧（UTF-16 code units，保留孤立代理项）；返回跳过的
    /// `(ints, strs)` 条数。
    pub fn load_user_globals_units(
        &mut self,
        ints: &[(u32, i64)],
        strs: &[(u32, Vec<u16>)],
    ) -> (usize, usize) {
        let mut skipped_ints = 0usize;
        let mut skipped_strs = 0usize;
        for (idx, v) in ints {
            if !self.load_user_global_int(*idx, *v) {
                skipped_ints += 1;
            }
        }
        for (idx, units) in strs {
            if let Some(slot) = self.globals_str.get_mut(*idx as usize) {
                *slot = ErbStr::from_units(units);
            } else {
                skipped_strs += 1;
            }
        }
        (skipped_ints, skipped_strs)
    }

    /// W17-L4：只读观察当前全局 REAL 槽位值（FLOAT 通道）。
    pub fn global_real(&self, idx: u32) -> Option<f64> {
        self.globals_real.get(idx as usize).copied()
    }

    /// W17-L4：宿主/测试写全局 REAL 槽（越界返回 `InvalidOperand`）。
    pub fn write_global_real(&mut self, idx: u32, value: f64) -> Result<(), ErbError> {
        let Some(slot) = self.globals_real.get_mut(idx as usize) else {
            return Err(self.exec_error(
                ExecErrorKind::InvalidOperand,
                "real variable index out of range",
            ));
        };
        *slot = value;
        Ok(())
    }

    /// W17-L4：表达式读全局 REAL 槽（`EXPR_GLOBAL_REAL` 分派）。
    pub(crate) fn read_global_real(&self, idx: u32) -> Result<f64, ErbError> {
        self.globals_real.get(idx as usize).copied().ok_or_else(|| {
            self.exec_error(
                ExecErrorKind::InvalidOperand,
                "real variable index out of range",
            )
        })
    }

    /// W17-L4：本次执行累计的 continue-on-gap 命中（只增不改；Session 透传观察）。
    pub fn gap_hits(&self) -> &[GapHit] {
        &self.gap_hits
    }

    /// W17-L4：清空 gap 命中记录（跨调用/跨 tick 重置观察窗口）。
    pub fn clear_gap_hits(&mut self) {
        self.gap_hits.clear();
    }

    /// W17-L4：运行期切换 continue-on-gap（默认由 `ExecConfig.continue_on_gap` 决定）。
    pub fn set_continue_on_gap(&mut self, on: bool) {
        self.cfg.continue_on_gap = on;
    }

    /// W17-L4：记录一次 OP_GAP 跳过命中（pc/erbc_pc/来源/消息/中性分类）。
    fn record_gap_hit(&mut self, pc: StmtIdx) {
        let (erbc_pc, message, source) = match self.image().gap_info(pc) {
            Some((ep, why)) => (Some(ep), why.to_string(), GapSource::Deferred),
            None => (
                None,
                format!("unmapped statement at flat stmt {pc} (opcode {OP_GAP})"),
                GapSource::OpGap,
            ),
        };
        let neutral = self
            .image()
            .gap_class(pc)
            .unwrap_or(crate::source::GapNeutral::Statement);
        self.gap_hits.push(GapHit {
            pc,
            erbc_pc,
            source,
            message,
            neutral,
        });
    }

    /// R10（只增不改）：锁存的脚本错误；进入 Failed 后为 Some，`call_function` 复位后清空。
    pub fn latched_error(&self) -> Option<&ErbError> {
        self.latched.as_ref()
    }

    /// R10（只增不改）：当前活动调用帧数（abort 不清栈，失败才清栈；供宿主判会话状态）。
    pub fn call_depth(&self) -> usize {
        self.frames.len()
    }

    /// 中止标志（宿主可在自己的线程上 `store(true, Relaxed)`）。
    pub fn abort_flag(&self) -> &AtomicBool {
        self.abort.as_ref()
    }

    /// 中止标志的共享句柄：宿主句柄表只保存这个独立 `Arc<AtomicBool>`，跨线程置位时
    /// 无需引用 `KernelExec` / `RuseraKernel` 本体，与 VM 析构完全解耦（零 UAF / ABA）。
    pub fn abort_arc(&self) -> std::sync::Arc<AtomicBool> {
        self.abort.clone()
    }

    /// M3b（只增不改）：重设 STRDATA 选组用的 SFMT 种子（默认 0；宿主/存档接线时注入）。
    pub fn reseed_rng(&mut self, seed: u64) {
        self.rng.reseed(seed);
    }

    /// W7-keyword：注入关键字表（ERD + 系统 CSV；覆盖旧表；默认空表）。
    pub fn set_keyword_tables(&mut self, tables: crate::keyword::KeywordTables) {
        self.keywords = tables;
    }

    /// W10-ITEM：替换系统变量仓储（`VariableSize.csv` 尺寸注入；`SysVars::from_store` 重建名字索引）。
    /// 不变量：必须在标题入口执行前调用（存储池按尺寸一次性分配，`VariableSizes.kt:72`）；
    /// store 的 def 顺序/名字须与 `system_defs_with_sizes` 一致（`by_name` 与 exec 持有的
    /// def id 不可漂移）。
    pub fn set_system_store(&mut self, store: rusera_vm_store::VariableStore) {
        self.sys = crate::sysvar::SysVars::from_store(store);
        // 新 store 是恢复边界：RESULT 镜像刷新，COUNT[0] 作为持久快照灌回循环权威。
        self.sync_reserved_from_store(true);
    }

    /// W15-LaneS（只增不改）：系统变量仓储只读访问器，供存档/配置 lane 快照系统变量面。
    /// 语义来源：`KernelExec.sys` 即 `SysVars` 桥，底层 store 由 `VariableStore::new_system`
    /// 构造（`sysvar.rs:69-73`）；存档链对应 Kotlin `VariableStore` 的 save/load 遍历。
    pub fn system_store(&self) -> &rusera_vm_store::VariableStore {
        self.sys.store()
    }

    /// W15-LaneS（只增不改）：系统变量仓储可变访问器，供存档/读档链恢复系统变量面。
    pub fn system_store_mut(&mut self) -> &mut rusera_vm_store::VariableStore {
        self.sys.store_mut()
    }

    /// W15-LaneS（只增不改）：导出 STRDATA 选组 SFMT 的 625 槽状态字
    /// （`rusera_vm_rng::Sfmt19937::state_words`，`rusera-vm-rng/src/lib.rs:118-125`；
    /// [0..623] 状态字零扩展、[624] idx 符号扩展）。存档链据此快照 RNG。
    pub fn rng_state_words(&self) -> [u64; rusera_vm_rng::RANDDATA_LEN] {
        self.rng.state_words()
    }

    /// W15-LaneS（只增不改）：从 625 槽恢复 STRDATA 选组 SFMT 状态
    /// （`rusera_vm_rng::Sfmt19937::load_state_words`，`rusera-vm-rng/src/lib.rs:128-133`）。
    pub fn load_rng_state_words(&mut self, data: &[u64; rusera_vm_rng::RANDDATA_LEN]) {
        self.rng.load_state_words(data);
    }

    /// 把 `KeywordTables` 里已装载的系统 CSV 名字表灌入系统 store 的 `Storage::Csv` 列族
    /// （Kotlin `VariableStore.kt:1137`：`Storage.CSV_CONST -> registry.csvTables[def.index][elem]`；
    /// 名字表来源 `GameDataLoader.kt:119,174` → `CsvLoader.loadNameTable`，取第 2 列名字）。
    /// 必须在 `set_keyword_tables` 且 `set_system_store` 之后、`start_title` 之前调用。
    pub fn apply_csv_names(&mut self) -> Result<(), ErbError> {
        /// `layout_generated::CSV_FILES` 中 Str.csv 的槽位（C# VariableData.cs:3414-3416）。
        const STR_CSV_SLOT: usize = 10;
        let mut jobs: Vec<(usize, Vec<(usize, String)>)> = Vec::new();
        for (slot, file) in rusera_vm_store::layout_generated::CSV_FILES
            .iter()
            .enumerate()
        {
            let Some(stem) = file.rsplit_once('.').map(|(s, _)| s) else {
                continue;
            };
            if slot == STR_CSV_SLOT {
                // STR 槽：C# VariableData.cs:3414-3416 把 Str.csv 回填 STR 的 GStr1 列；
                // Kotlin VariableStore.kt:4285-4291（gStr1[STR] 用 csvTables[10] 非空名 intern）。
                // STR 是 Storage::GStr1，不能走 set_csv_name（那写 Storage::Csv 另一列族）。
                // slot10 名字表由装载段装入 keywords.csv("STR")；表缺时安全跳过（L3 装载 hunk）。
                let Some(table) = self.keywords.csv(stem) else {
                    continue;
                };
                let str_id = self
                    .sys
                    .store_mut()
                    .resolve("STR")
                    .map_err(crate::sysvar::map_fault)?;
                for i in 0..table.len() {
                    let Some(name) = table.name_at(i as u32) else {
                        continue;
                    };
                    if name.is_empty() {
                        continue; // 对齐 Kotlin boot 跳过空名（GStr1 已零初始化）
                    }
                    self.sys
                        .write_str(str_id, &[i as i64], ErbStr::from_str(name))?;
                }
                continue;
            }
            let Some(table) = self.keywords.csv(stem) else {
                continue;
            };
            let mut names = Vec::new();
            for i in 0..table.len() {
                if let Some(name) = table.name_at(i as u32) {
                    names.push((i, name.to_string()));
                }
            }
            if !names.is_empty() {
                jobs.push((slot, names));
            }
        }
        for (slot, names) in jobs {
            for (i, name) in names {
                if let Err(e) = self.sys.store_mut().set_csv_name(slot, i, &name) {
                    return Err(crate::sysvar::map_fault(e));
                }
            }
        }
        Ok(())
    }

    /// W7-keyword：当前关键字表（只读）。
    pub fn keyword_tables(&self) -> &crate::keyword::KeywordTables {
        &self.keywords
    }

    // ---- W2-wire：宿主与等待规格 ----

    /// W2-wire：注入宿主（`RAND`/`GETTIME`/`MAP_*` 等有状态内建走它的端口与状态）。
    pub fn set_host(&mut self, host: HostBundle) {
        // Kotlin 单一 `store.randProvider`：执行器表达式/PRINTDATA RNG 与宿主状态化 RAND
        // 必须共享同一 SFMT 状态；注入宿主时接管它的共享句柄。
        self.rng = host.rng_shared();
        self.host = Some(host);
    }

    /// W2-wire：移除宿主并返回它（此后有状态内建回到 `Unsupported`）。
    pub fn clear_host(&mut self) -> Option<HostBundle> {
        self.host.take()
    }

    /// W2-wire：只读宿主（未注入 → `None`）。
    pub fn host(&self) -> Option<&HostBundle> {
        self.host.as_ref()
    }

    /// W2-wire：可变宿主（未注入 → `None`）。
    pub fn host_mut(&mut self) -> Option<&mut HostBundle> {
        self.host.as_mut()
    }

    // ---- A3：全局存档钩子（`LOADGLOBAL` / `SAVEGLOBAL`） ----

    /// A3：注入全局存档钩子（`None` = 无宿主：`LOADGLOBAL` 写 `RESULT[0] = 0`，
    /// `SAVEGLOBAL` 报 `CodeEE(ErrorSavingGlobalData)`）。
    pub fn set_global_save(&mut self, hook: Option<Box<dyn crate::global_save::GlobalSave>>) {
        self.global_save = hook;
    }

    /// A3：是否已接线全局存档钩子。
    pub fn has_global_save(&self) -> bool {
        self.global_save.is_some()
    }

    /// A3：执行一次 `LOADGLOBAL` 的宿主调用（C# `VariableEvaluator.cs:2513-2589`）。
    /// 无钩子 / 无档 / 不符 / 读失败一律 `false`（不抛错）。
    pub(crate) fn load_global(&mut self) -> bool {
        let loaded = match self.global_save.as_mut() {
            Some(hook) => hook.load_global(self.sys.store_mut()),
            None => false,
        };
        if loaded {
            self.sync_reserved_from_store(true);
        }
        loaded
    }

    /// A3：执行一次 `SAVEGLOBAL` 的宿主调用（C# `VariableEvaluator.cs:2474-2511`）。
    /// 无钩子或钩子报错 → `CodeEE(ErrorSavingGlobalData)`（`Lang.cs:1502`）。
    /// 宿主返回的 detail 不改官方固定文案，记入 [`Self::global_save_error_detail`] 防吞。
    pub(crate) fn save_global(&mut self) -> Result<(), ErbError> {
        self.sync_reserved_from_store(false);
        let saved = match self.global_save.as_mut() {
            Some(hook) => match hook.save_global(self.sys.store()) {
                Ok(()) => {
                    self.global_save_error_detail = None;
                    true
                }
                Err(detail) => {
                    self.global_save_error_detail = Some(detail);
                    false
                }
            },
            None => {
                self.global_save_error_detail = Some("no global save hook".to_string());
                false
            }
        };
        if saved {
            Ok(())
        } else {
            Err(self.code_error(crate::global_save::SAVE_GLOBAL_ERROR_TEXT))
        }
    }

    /// 最近一次 `SAVEGLOBAL` 钩子失败的宿主诊断详情（不改变 C# 固定错误文案）。
    pub fn global_save_error_detail(&self) -> Option<&str> {
        self.global_save_error_detail.as_deref()
    }

    /// W2-wire：当前输入等待规格（等待态外为 `None`）。
    pub fn wait_spec(&self) -> Option<&WaitSpec> {
        self.wait_spec.as_ref()
    }

    /// 输入等待默认整数（INPUT/TINPUT；缺省 0）。
    pub fn wait_default_int(&self) -> i64 {
        self.wait_default_int
    }

    /// 输入等待默认字符串（INPUTS/TINPUTS；缺省空串）。
    pub fn wait_default_str(&self) -> String {
        String::from_utf16_lossy(self.wait_default_str.units())
    }

    /// 取走待处理的 BEGIN 入口标签（`BEGIN FIRST` 等）。
    pub fn take_begin_request(&mut self) -> Option<ErbStr> {
        self.begin_request.take()
    }

    /// 取走 LOADDATA 成功的读档交接位（进程级清帧后的 LoadData_DataLoaded 信号）。
    pub fn take_load_data_request(&mut self) -> bool {
        std::mem::take(&mut self.load_data_request)
    }

    /// 只读窥视待处理 BEGIN 标签（BeginFlow 端口 `pending_begin` 用；不消费）。
    pub fn peek_begin_request(&self) -> Option<&ErbStr> {
        self.begin_request.as_ref()
    }

    /// 直接置位 BEGIN 入口标签（测试/会话装配注入；生产由 `h_begin` 写位）。
    pub fn set_begin_request(&mut self, request: Option<ErbStr>) {
        self.begin_request = request;
    }

    /// W27-L5：取走 QUIT 家族退出请求（`QUIT`/`QUIT_AND_RESTART`/`FORCE_QUIT`/
    /// `FORCE_QUIT_AND_RESTART`）；`None` 表示本次执行未触发退出。
    pub fn take_quit_request(&mut self) -> Option<crate::system_statements::QuitRequest> {
        self.quit_request.take()
    }

    /// W27-L5：当前 SKIPLOG（mesSkip）状态。
    pub fn mes_skip(&self) -> bool {
        self.mes_skip
    }

    /// 设置消息跳过开关（`MesSkip`）；进入 `FORCEWAIT` 或 `NeedValue` 等待即清它。
    /// C# `EmueraConsole.cs:836`、`:1502-1515`。
    pub fn set_mes_skip(&mut self, on: bool) {
        self.mes_skip = on;
    }

    /// W27-L5：未消费的 CALLTRAIN/STOPCALLTRAIN/DOTRAIN 请求记录（按执行顺序，最多最近
    /// [`Self::TRAIN_EVENT_CAPACITY`] 条；满时淘汰最旧）。只读观察不消费。
    pub fn train_events(&self) -> &[crate::system_statements::TrainEvent] {
        self.w27_train.as_slice()
    }

    /// W27-L5：headless 训练事件日志容量上界（保留最近 N 条，超出丢最旧）。
    pub const TRAIN_EVENT_CAPACITY: usize = TRAIN_EVENT_CAPACITY;

    /// W27-L5：取走并清空全部未消费训练事件（按执行顺序）。宿主端口派发不受日志容量/消费影响。
    pub fn drain_train_events(&mut self) -> Vec<crate::system_statements::TrainEvent> {
        self.w27_train.take()
    }

    /// W27-L5：最近一次 DUMPRAND 的 SFMT 状态快照（625 字）。
    pub fn last_rand_dump(&self) -> Option<&[u64; rusera_vm_rng::RANDDATA_LEN]> {
        self.w27_rand_dump.as_ref()
    }

    // 兼容旧公开访问器名（保留一版）；新调用统一用语义名。
    #[doc(hidden)]
    pub fn w27_train_events(&self) -> &[crate::system_statements::TrainEvent] {
        self.train_events()
    }
    #[doc(hidden)]
    pub const W27_TRAIN_EVENT_CAPACITY: usize = Self::TRAIN_EVENT_CAPACITY;
    #[doc(hidden)]
    pub fn drain_w27_train_events(&mut self) -> Vec<crate::system_statements::TrainEvent> {
        self.drain_train_events()
    }
    #[doc(hidden)]
    pub fn w27_last_rand_dump(&self) -> Option<&[u64; rusera_vm_rng::RANDDATA_LEN]> {
        self.last_rand_dump()
    }

    /// W28-L2：最近一次 RETURNF/_RETF 浮点返回值（Kotlin `Vm.kt:1121 floatResult`）。
    /// 嵌套语句调用时由 `do_return` 写入；顶层 RETURNF 后 session/FFI 经此取结果。
    pub fn float_result(&self) -> Option<f64> {
        self.float_result
    }

    /// W28-L2：取走浮点结果寄存器（读后清空，避免跨调用残留）。
    pub fn take_float_result(&mut self) -> Option<f64> {
        self.float_result.take()
    }

    /// W28-L2：注入/卸下 RESETDATA 的 EM 保存池/会话级复位钩子（`None` = no-op）。
    /// session/host 在装配时注入；exec 在内核变量/角色/样式复位完成后调用。
    pub fn set_reset_data_hook(&mut self, hook: Option<Box<dyn crate::data::ResetDataHook>>) {
        self.reset_data_hook = hook;
    }

    /// 追加一个角色槽（`ADDCHARA` / `ADDSPCHARA`）。
    pub(crate) fn add_chara_slot(&mut self) -> Result<usize, ErbError> {
        self.sys
            .store_mut()
            .add_chara_slot()
            .map_err(crate::sysvar::map_fault)
    }

    /// 回滚刚分配的 ADDCHARA 槽：清该槽角色列并恢复追加前的活跃计数，避免模板端口/落库
    /// 中途失败留下已计数但未填完的幽灵角色。
    pub(crate) fn rollback_added_chara_slot(
        &mut self,
        pos: usize,
        previous_active: usize,
    ) -> Result<(), ErbError> {
        let store = self.sys.store_mut();
        store
            .clear_chara_slot(pos)
            .and_then(|_| store.set_active_chara_count(previous_active))
            .map_err(crate::sysvar::map_fault)
    }

    /// ADDCHARA 模板回填降级诊断：`(无端口空槽次数, 缺失系统变量定义跳过的列数)`。
    pub fn chara_template_degraded(&self) -> (u64, u64) {
        (
            self.chara_template_no_port,
            self.chara_template_missing_defs,
        )
    }

    /// GETCHARA / GETSPCHARA 引擎侧接管：角色表在系统 store（`NO` / `CFLAG` 角色 1D 整数变量），
    /// 宿主端口 `FsCharacterPort` 只持 CSV 模板、不持运行期角色表（`character_port.rs:342-345`），
    /// 故按 NO 线性扫描直接在 store 侧完成，不经宿主派发。
    ///
    /// 语义锚：C# `FunctionMethodCreator.cs:3133-3152`（GETCHARA：SP 关 → `GetChara`；SP 开 →
    /// 第 2 参非 0 先 `GetChara_UseSp(no,false)` 再 `GetChara_UseSp(no,true)`，否则 `getSp:false`）、
    /// `:3155-3172`（GETSPCHARA：SP 关 → CodeEE，SP 开 → `GetChara_UseSp(no,true)`）；
    /// `VariableEvaluator.cs:1551-1573`（`GetChara` 纯 NO 首命中；`GetChara_UseSp` 多一条
    /// `CFlag[0] != 0 == getSp`）；Kotlin `VarMethods.kt:322-344`。
    ///
    /// `no_arg` / `want_arg` 由调用方按 C# 求值顺序（SP 关时不求值第 2 参）求好后传入。
    pub(crate) fn eval_chara_lookup(
        &self,
        name: &str,
        no_arg: Option<Value>,
        want_arg: Option<Value>,
        sp_enabled: bool,
    ) -> Result<Value, ErbError> {
        let no = match no_arg {
            None => return Err(self.code_error(&format!("{name}函数: 第1个参数不能省略"))),
            Some(Value::Int(n)) => n,
            Some(_) => return Err(self.code_error("函数参数类型错误：需要数值")),
        };
        let is_get = name.eq_ignore_ascii_case("GETCHARA");
        if !is_get && !sp_enabled {
            return Err(self
                .code_error("不能在标准设置下使用SP角色相关功能(请启用兼容性设置「使用SP角色」)"));
        }
        if !sp_enabled {
            return Ok(Value::Int(self.scan_chara_by_no(no, None)?));
        }
        let want = match want_arg {
            None => 0,
            Some(Value::Int(n)) => n,
            Some(_) => return Err(self.code_error("函数参数类型错误：需要数值")),
        };
        if !is_get {
            return Ok(Value::Int(self.scan_chara_by_no(no, Some(true))?));
        }
        if want != 0 {
            let non_sp = self.scan_chara_by_no(no, Some(false))?;
            if non_sp != -1 {
                return Ok(Value::Int(non_sp));
            }
            return Ok(Value::Int(self.scan_chara_by_no(no, Some(true))?));
        }
        Ok(Value::Int(self.scan_chara_by_no(no, Some(false))?))
    }

    /// `GETPALAMLV` / `GETEXPLV` 等级表查找：在系统 store 的 `PALAMLV` / `EXPLV` 上
    /// `for i in 0..maxlv { if value < table[i + 1] { return i } } return maxlv`。
    /// 语义锚：C# `VariableEvaluator.cs:245-262`（getPalamLv/getExpLv）、
    /// `FunctionMethodCreator.cs:4864-4905`（两参 Int）；Kotlin `VarMethods.kt:889-895`。
    pub(crate) fn eval_level_lookup(
        &self,
        table: &str,
        value: i64,
        maxlv: i64,
    ) -> Result<i64, ErbError> {
        let Some(id) = self.sys.resolve(table) else {
            return Err(self.code_error(&format!("未定义的变量 {table}")));
        };
        let mut i = 0i64;
        while i < maxlv {
            let bound = self.sys.read_int(id, &[i + 1])?;
            if value < bound {
                return Ok(i);
            }
            i += 1;
        }
        Ok(maxlv)
    }

    /// 系统 store 角色表按 NO 线性扫描：`sp` = `None` 不筛 SP；`Some(get_sp)` 加
    /// `CFLAG[i, 0] != 0 == get_sp` 谓词（C# `VariableEvaluator.cs:1551-1573`）。
    /// 返回首个命中的槽位下标，无命中 -1。
    fn scan_chara_by_no(&self, no: i64, sp: Option<bool>) -> Result<i64, ErbError> {
        // 缺系统变量定义是镜像故障而不是「角色不存在」：返回 CodeEE，不伪装成 -1。
        let no_id = self
            .sys
            .resolve("NO")
            .ok_or_else(|| self.code_error("未定义的变量 NO"))?;
        let cflag_id = match sp {
            Some(_) => Some(
                self.sys
                    .resolve("CFLAG")
                    .ok_or_else(|| self.code_error("未定义的变量 CFLAG"))?,
            ),
            None => None,
        };
        let count = self.sys.store().active_chara_count();
        for i in 0..count {
            let slot = [i as i64];
            if self.sys.read_int(no_id, &slot)? != no {
                continue;
            }
            if let Some(get_sp) = sp {
                let cflag = match cflag_id {
                    Some(id) => self.sys.read_int(id, &[i as i64, 0])? != 0,
                    None => false,
                };
                if cflag != get_sp {
                    continue;
                }
            }
            return Ok(i as i64);
        }
        Ok(-1)
    }

    pub fn is_poisoned(&self) -> bool {
        self.poisoned
    }

    /// 当前是否停在 WAIT / TWAIT 等待态（宿主用 `resume` 续跑）。
    pub fn awaiting(&self) -> Option<Awaiting> {
        self.awaiting
    }

    /// **不冻结**的 M3a 观测：安全算术饱和/除零告警累计（C# `SafeArithmetic` 的空白告警通道）。
    pub fn arithmetic_warning_count(&self) -> u64 {
        self.overflow_warnings
    }

    /// 当前是否处于运行中（`BudgetExhausted` 让步后为 `true`，`OP_CALL_FUNCTION` 此时应被拒绝）。
    pub fn is_running(&self) -> bool {
        self.phase == Phase::Running
    }

    pub fn poison_class(&self) -> u8 {
        self.poison_class
    }

    /// 最近一次 OOM 的报告（未 OOM 为 `None`）。
    pub fn oom_report(&self) -> Option<OomReport> {
        self.oom
    }

    /// 记录 OOM 现场并进入 poisoned（单线程，直接写字段）。
    pub(crate) fn record_oom(&mut self, class: BudgetClass, be: &BudgetError) {
        self.poisoned = true;
        self.poison_class = class as u8;
        self.oom = Some(OomReport {
            class: class as u8,
            requested: be.requested,
            committed: be.live,
            limit: be.limit,
        });
    }

    pub fn console_seq(&self) -> u64 {
        self.next_seq
    }

    /// 控制台保留窗口的只读读数（大小/容量/base_seq/淘汰计数/逻辑行/记账块数）。
    pub fn console_retention_stats(&self) -> ConsoleRetentionStats {
        self.console.stats(self.next_seq)
    }

    /// 运行期调整控制台保留块上限并立即按新上限淘汰最旧前缀（归还 Console 预算）。
    /// 0 = 默认窗口；过小值钳到 [`crate::MIN_CONSOLE_RETENTION_CHUNKS`]。正常构造场景
    /// 优先直接设置 [`ExecConfig::console_retention_chunks`]。
    pub fn set_console_retention_chunks(&mut self, chunks: usize) {
        let limit = normalize_console_retention_chunks(chunks);
        self.cfg.console_retention_chunks = limit;
        let removed = self.console.set_capacity(limit);
        self.release_console_removal(removed);
        self.console.shrink_to_fit();
    }

    pub fn heap_limit(&self) -> u64 {
        self.budget.limit()
    }

    /// 设置预算软上限（0 = 不限）；`SET_HEAP_LIMIT` 经此生效；只影响之后的内存申请。
    pub fn set_heap_limit(&mut self, bytes: u64) {
        self.budget.set_limit(bytes);
    }

    pub fn heap_snapshot(&self) -> BudgetSnapshot {
        self.budget.snapshot()
    }

    /// 取出 `seq >= since_seq` 的控制台片段（不消费、不清空）。
    ///
    /// 若请求起点已滚出保留窗口（`since_seq < base_seq`），降级为**新的全屏快照**：
    /// 返回完整保留窗口且 `seq_base == base_seq > since_seq`。调用方以
    /// `delta.seq_base > since_seq` 判定重同步，丢弃旧显示态并以返回块重建；否则
    /// `seq_base == since_seq`，返回连续增量。序列始终严格递增；重复请求幂等。
    pub fn console_delta(&mut self, since_seq: u64) -> ConsoleDelta {
        self.console.delta(since_seq)
    }

    /// A3：脚本级 CodeEE 错误（`ErbError::Code { kind: Other, line: -1 }`；
    /// 行号由宿主/上层在需要时补，KernelExec 不追踪源行）。
    pub(crate) fn code_error(&self, message: &str) -> ErbError {
        let message = self.error_message_with_context(message);
        ErbError::Code {
            kind: CodeErrorKind::Other,
            message: ErbStr::from_str(&message),
            line: -1,
        }
    }

    /// 同 [`Self::code_error`]，消息体取自运行期字符串（如 THROW 的模板展开结果）。
    pub(crate) fn code_error_text(&self, message: ErbStr) -> ErbError {
        // W12：脚本级 CodeEE 也带活动帧上下文（只增不改原文：原文在前，后缀在 []）。
        let text = String::from_utf16_lossy(message.units());
        let message = self.error_message_with_context(&text);
        ErbError::Code {
            kind: CodeErrorKind::Other,
            message: ErbStr::from_str(&message),
            line: -1,
        }
    }

    /// A3 CLEARLINE：从内核控制台尾部删除最近 `count` 个逻辑行。
    ///
    /// 语义对齐 C# `EmueraConsole.deleteLine`（`EmueraConsole.cs:2999-3051`）：
    /// `count <= 0` 时循环不进入（无删除）；每个逻辑行 = 以 `Newline` 片段收尾的片段序列，
    /// 末尾未换行的残余文本也算一个逻辑行。已交给宿主的 `ConsoleDelta` 片段不会回溯撤销
    /// （宿主游标无法撤回）——这是内核日志态语义，显示层整页同步属宿主接线（TODO(wire)）。
    pub(crate) fn clear_console_lines(&mut self, count: i64) {
        if count <= 0 {
            return;
        }
        // W25-L4 C2：CLEARLINE 同步转发到注入 HostConsole 的 LineBufferConsole（经 ConsolePort）。
        if let Some(host) = self.host.as_mut() {
            use rusera_vm_ports::host_state::ConsolePort;
            host.console_mut().console_clear_lines(count);
        }
        let removed = self.console.clear_lines(count, self.next_seq);
        self.release_console_removal(removed);
    }

    /// 归还一次窗口淘汰/截尾移除中实际记过 Console 预算的块（逐块标志，不猜次序）。
    pub(crate) fn release_console_removal(&mut self, removed: ConsoleRemoval) {
        if removed.budgeted_chunks == 0 {
            return;
        }
        let bytes = removed
            .budgeted_chunks
            .saturating_mul(core::mem::size_of::<ConsoleChunk>() as u64);
        self.budget.release(BudgetClass::Console, bytes);
    }

    /// 把已构造好的块收进有界窗口；`budgeted` 标记是否已在 push 前记过 Console 预算。
    /// 窗口淘汰最旧前缀时同步归还对应记账块。所有控制台写入（脚本/回显/错误/警告）
    /// 共用此唯一入口，避免散落的 `push` + 手工释放。
    pub(crate) fn retain_console_chunk(&mut self, chunk: ConsoleChunk, budgeted: bool) {
        let removed = self.console.push(chunk, budgeted);
        self.release_console_removal(removed);
    }

    /// A3 SETCOLOR/SETBGCOLOR：设置前景/背景色（三通道或单整数 `0xRRGGBB` 打包）；
    /// 范围校验（0..=255）由调用方按 Kotlin `evalColorFlat`（`StatementExecutor.kt:1627-1645`）完成。
    pub(crate) fn set_console_color(&mut self, back: bool, rgb: (u8, u8, u8)) {
        if back {
            self.console_back = Some(rgb);
        } else {
            self.console_fore = Some(rgb);
        }
    }

    /// A3 RESETCOLOR/RESETBGCOLOR：恢复默认前景/背景色。
    pub(crate) fn reset_console_color(&mut self, back: bool) {
        if back {
            self.console_back = None;
        } else {
            self.console_fore = None;
        }
    }

    /// A3 ALIGNMENT 状态。
    pub fn console_alignment(&self) -> Alignment {
        self.console_alignment
    }

    /// A3 SETCOLOR：前景色（`None` = 默认）。
    pub fn console_fore_color(&self) -> Option<(u8, u8, u8)> {
        self.console_fore
    }

    /// A3 SETBGCOLOR：背景色（`None` = 默认）。
    pub fn console_back_color(&self) -> Option<(u8, u8, u8)> {
        self.console_back
    }

    /// TEXT_BGC_ON/OFF：正文区文字衬底（`None` = 关闭；`(rgb, opacity 百分比)` 原样值）。
    /// `rgb < 0`（`TEXT_BGC_OFF` 的关闭哨兵）一律视为清除（Kotlin `GraphicsSink.kt:220-223`）。
    pub fn console_text_bg(&self) -> Option<(i64, i64)> {
        self.console_text_bg
    }

    /// TEXT_BGC_ON/OFF 落点：`rgb < 0` 清除，否则记录 `(rgb, opacity)`（不折算 alpha；
    /// Kotlin `StatementExecutor.kt:611-626` 原样转发）。
    pub(crate) fn set_console_text_bg(&mut self, rgb: i64, opacity: i64) {
        self.console_text_bg = if rgb < 0 { None } else { Some((rgb, opacity)) };
    }

    /// A3 REDRAW 状态（整型重绘模式；0 = 默认）。
    pub fn console_redraw(&self) -> i64 {
        self.console_redraw
    }

    /// W15-A：当前 SETFONT 字体名（空串=宿主默认字体；`EmueraConsole.cs:2826-2836`）。
    pub fn console_font(&self) -> &ErbStr {
        &self.console_font
    }

    /// W15-A：当前 FONTSTYLE 位掩码（1=粗体 2=斜体 4=删除线 8=下划线；
    /// `Process.cs:1508-1530`，Kotlin `StatementExecutor.kt:499-514`）。
    pub fn console_font_style(&self) -> i32 {
        self.console_font_style
    }

    /// 执行一步（至多 `max_instructions` 条语句）；等待态下返回 `BudgetExhausted{executed:0}`，
    /// 需要等待态的调用方用 `step_ext` / `resume`。
    pub fn step(&mut self, max_instructions: u64, now_ms: u64) -> Result<StepOutcome, CallError> {
        match self.step_ext(max_instructions, now_ms)? {
            ExtendedYield::Yield(o) => Ok(o),
            ExtendedYield::AwaitingInput { executed } => Ok(StepOutcome {
                kind: YieldKind::BudgetExhausted { executed },
                executed,
                console_seq: self.next_seq,
            }),
            ExtendedYield::AwaitingTime { executed, .. } => Ok(StepOutcome {
                kind: YieldKind::BudgetExhausted { executed },
                executed,
                console_seq: self.next_seq,
            }),
        }
    }

    /// M3a：带等待态的 step。
    pub fn step_ext(
        &mut self,
        max_instructions: u64,
        now_ms: u64,
    ) -> Result<ExtendedYield, CallError> {
        self.now_ms = now_ms;
        if self.poisoned {
            return Err(CallError::Erb(self.poison_error()));
        }
        match self.phase {
            Phase::Idle | Phase::Returned => Err(CallError::NotInCall),
            Phase::Failed => {
                let e = self.latched.clone().unwrap_or_else(|| {
                    self.exec_error(ExecErrorKind::Other, "failed without latched error")
                });
                Err(CallError::Erb(e))
            }
            Phase::Aborted => Ok(ExtendedYield::Yield(StepOutcome {
                kind: YieldKind::Aborted,
                executed: 0,
                console_seq: self.next_seq,
            })),
            Phase::Running => {
                // R10：等待态下 abort 标志必须优先于等待态早退，否则 TWAIT/WAIT 中的中止被吞掉。
                if self.abort.load(std::sync::atomic::Ordering::Relaxed) {
                    self.enter_aborted();
                    return Ok(ExtendedYield::Yield(StepOutcome {
                        kind: YieldKind::Aborted,
                        executed: 0,
                        console_seq: self.next_seq,
                    }));
                }
                if let Some(a) = self.awaiting {
                    return Ok(match a {
                        Awaiting::Input => ExtendedYield::AwaitingInput { executed: 0 },
                        Awaiting::Time { until_ms } => ExtendedYield::AwaitingTime {
                            executed: 0,
                            until_ms,
                        },
                    });
                }
                self.run_ext(max_instructions)
            }
        }
    }

    /// 等待态续跑：TWAIT 未到期时原样返回 `AwaitingTime{executed:0}`；到期/输入事件到达后清等待态继续。
    pub fn resume(
        &mut self,
        max_instructions: u64,
        now_ms: u64,
    ) -> Result<ExtendedYield, CallError> {
        if self.poisoned {
            return Err(CallError::Erb(self.poison_error()));
        }
        self.now_ms = now_ms;
        match self.phase {
            Phase::Running => {}
            Phase::Failed => {
                let e = self.latched.clone().unwrap_or_else(|| {
                    self.exec_error(ExecErrorKind::Other, "failed without latched error")
                });
                return Err(CallError::Erb(e));
            }
            Phase::Aborted => {
                return Ok(ExtendedYield::Yield(StepOutcome {
                    kind: YieldKind::Aborted,
                    executed: 0,
                    console_seq: self.next_seq,
                }))
            }
            Phase::Idle | Phase::Returned => return Err(CallError::NotInCall),
        }
        // R10：resume 与 step_ext 同口径——等待态到期检查之前先看 abort。
        if self.abort.load(std::sync::atomic::Ordering::Relaxed) {
            self.enter_aborted();
            return Ok(ExtendedYield::Yield(StepOutcome {
                kind: YieldKind::Aborted,
                executed: 0,
                console_seq: self.next_seq,
            }));
        }
        match self.awaiting {
            Some(Awaiting::Time { until_ms }) => {
                if now_ms < until_ms {
                    return Ok(ExtendedYield::AwaitingTime {
                        executed: 0,
                        until_ms,
                    });
                }
            }
            // 输入等待必须由 resume_with/resume_timeout 提交 WaitValue；普通 resume 只续
            // TWAIT，静默清掉 Input 等待会让脚本凭空继续执行。
            Some(Awaiting::Input) => {
                return Err(CallError::Erb(self.exec_error(
                    ExecErrorKind::InvalidOperand,
                    "resume cannot discard pending input wait; use resume_with or resume_timeout",
                )));
            }
            None => {}
        }
        self.awaiting = None;
        self.wait_spec = None;
        self.run_ext(max_instructions)
    }

    /// W2-wire：把输入结果（`WaitMachine` 的 `Satisfied`）按等待规格写回并续跑。
    ///
    /// - `Number`：写 `RESULT:0`（C# `Process.cs:317-321` `InputInteger` → `RESULT`；
    ///   Kotlin `StatementExecutor.kt:2028-2055`）；越界值留在等待、不写不推进
    ///   （`EmueraConsole.cs:1161-1173`）。
    /// - `Text`：按 `max_len`（UTF-16 code unit、不拆代理对）截断后写 `RESULTS:0`
    ///   （C# `Process.cs:339-343` `InputString` → `RESULTS`；`EmueraConsole.cs:1224-1233`）。
    /// - `WaitKey`：键码写 `RESULT:0`；`Click`：命中区 id 写 `RESULT:0`。
    /// - `AnyKey`：不写值（C# `readAnyKey` / Kotlin `StatementExecutor.kt:4384-4398`）。
    ///
    /// 写回目标是全局 `RESULT:0`/`RESULTS:0`（`result_slots` 槽 0，见 runtime lowering
    /// `RESULT:i` → `GlobalInt(i)`）；自定义等待变量名依赖 lowering 提供，记 TODO(verify)。
    pub fn resume_with(
        &mut self,
        outcome: WaitValue,
        max_instructions: u64,
        now_ms: u64,
    ) -> Result<ExtendedYield, CallError> {
        if self.poisoned {
            return Err(CallError::Erb(self.poison_error()));
        }
        self.now_ms = now_ms;
        match self.phase {
            Phase::Running => {}
            Phase::Failed => {
                let e = self.latched.clone().unwrap_or_else(|| {
                    self.exec_error(ExecErrorKind::Other, "failed without latched error")
                });
                return Err(CallError::Erb(e));
            }
            Phase::Aborted => {
                return Ok(ExtendedYield::Yield(StepOutcome {
                    kind: YieldKind::Aborted,
                    executed: 0,
                    console_seq: self.next_seq,
                }))
            }
            Phase::Idle | Phase::Returned => return Err(CallError::NotInCall),
        }
        if self.abort.load(std::sync::atomic::Ordering::Relaxed) {
            self.enter_aborted();
            return Ok(ExtendedYield::Yield(StepOutcome {
                kind: YieldKind::Aborted,
                executed: 0,
                console_seq: self.next_seq,
            }));
        }
        if self.awaiting != Some(Awaiting::Input) {
            return Err(CallError::Erb(self.exec_error(
                ExecErrorKind::InvalidOperand,
                "resume_with without input wait",
            )));
        }
        let spec = self.wait_spec.clone().unwrap_or(WaitSpec::AnyKey);
        match (&spec, outcome) {
            (WaitSpec::AnyKey | WaitSpec::EnterKey { .. }, WaitValue::Ack) => {}
            // ANY_KEY/ENTER_KEY 的键入回显取交付原文（Kotlin echoTextFor 同表行）。
            (WaitSpec::AnyKey | WaitSpec::EnterKey { .. }, WaitValue::AckText(units)) => {
                self.push_echo_line(ErbStr::from_units(&units))
                    .map_err(CallError::Erb)?;
            }
            // TWAIT EnterKey 形态：提交即走，不写 RESULT（C# FunctionIdentifier.cs:823 丢弃返回值）。
            (WaitSpec::TimedAnyKey { .. }, WaitValue::Ack) => {}
            (WaitSpec::TimedAnyKey { .. }, WaitValue::AckText(units)) => {
                self.push_echo_line(ErbStr::from_units(&units))
                    .map_err(CallError::Erb)?;
            }
            // 限时等键（预留形态）：键码写 RESULT:0，与 WaitKey 同口径。
            (WaitSpec::TimedWaitKey { .. }, WaitValue::Key(k)) => {
                self.write_int_var(VarRef::GlobalInt(0), k.code_i64())
                    .map_err(CallError::Erb)?;
            }
            (WaitSpec::Number { min, max, .. }, WaitValue::Number(v)) => {
                if v < *min || v > *max {
                    // 越界：留在等待，不写 RESULT、不推进（EmueraConsole.cs:1161-1173）。
                    return Ok(ExtendedYield::AwaitingInput { executed: 0 });
                }
                self.write_int_var(VarRef::GlobalInt(0), v)
                    .map_err(CallError::Erb)?;
                self.push_echo_line(ErbStr::from_str(&v.to_string()))
                    .map_err(CallError::Erb)?;
            }
            (WaitSpec::Text { max_len, .. }, WaitValue::Text(units)) => {
                if self.input_any_value {
                    // W27-L4 INPUTANY：能解析整数写 RESULT:0，否则写 RESULTS:0（互斥）。
                    self.commit_any_value(&units)?;
                    self.push_echo_line(ErbStr::from_units(&units))
                        .map_err(CallError::Erb)?;
                } else {
                    let cut = truncate_utf16(&units, *max_len);
                    self.write_text_result(ErbStr::from_units(&cut))?;
                    self.push_echo_line(ErbStr::from_units(&cut))
                        .map_err(CallError::Erb)?;
                }
            }
            (WaitSpec::WaitKey, WaitValue::Key(k)) => {
                self.write_int_var(VarRef::GlobalInt(0), k.code_i64())
                    .map_err(CallError::Erb)?;
            }
            (WaitSpec::Click { .. }, WaitValue::Click(id)) => {
                self.write_int_var(VarRef::GlobalInt(0), id as i64)
                    .map_err(CallError::Erb)?;
            }
            _ => {
                return Err(CallError::Erb(self.exec_error(
                    ExecErrorKind::InvalidOperand,
                    "input value does not match wait spec",
                )))
            }
        }
        self.awaiting = None;
        self.wait_spec = None;
        self.input_any_value = false;
        self.run_ext(max_instructions)
    }

    /// 整数输入结果写回 `RESULT:0`（SHOP/USERCOM 等宿主菜单选择分派共用）。
    ///
    /// 唯一权威是系统 store 的 `RESULT:0`；保留全局槽只是只读派生镜像，由
    /// [`Self::write_result_slot`] 单点同步，不再双写两个来源。
    pub fn write_int_result(&mut self, value: i64) -> Result<(), CallError> {
        self.write_result_slot(0, value).map_err(CallError::Erb)
    }

    /// 文本输入结果写回 `RESULTS:0`（INPUTS/TINPUTS 提交与超时共用）。
    ///
    /// 权威落点是系统字符串变量 `RESULTS:0`：真实 erbc 经 runtime lowering 把
    /// `RESULTS:0` 解析为 `VarRef::SysStr`（`rusera-vm-runtime/src/lower_expr.rs` 命名系统
    /// 变量臂；`rusera-vm-store` 系统 def `RESULTS`，`variable_codes.rs` code 786434），
    /// 故必须写 `self.sys` 仓储，否则 ERB 读回旧值/空串并在 TINPUTS 校验循环里重复等待。
    /// W2-wire 最小 FlatImage 测试把 `RESULTS:0` 建模为保留全局槽 `GlobalStr(0)`
    /// （`rusera-vm-exec/tests/wire.rs::build_str_wait`），这里同时镜像写该槽以兼容该镜像。
    ///
    /// C# 锚：控制台文本提交在 `EmueraConsole.cs:1203`（StrValue；缺省值 :1191-1194、
    /// 空串兜底 :1195-1198）、`:1221`/`:1248`（StrButton 命中按钮）、`:1271`（AnyValue
    /// 非整数分支）统一调 `process.InputString(str)`；RESULTS 写回在 `Process.cs:339-343`
    /// （见 [`Self::resume_with`] 的 Number/Text 分支）。Kotlin 侧 `VariableStore` RESULTS
    /// 系统变量写。
    fn write_text_result(&mut self, value: ErbStr) -> Result<(), CallError> {
        if let Some(id) = self.sys.resolve("RESULTS") {
            self.sys
                .write_str(id, &[0], value.clone())
                .map_err(CallError::Erb)?;
        }
        self.write_str_var(VarRef::GlobalStr(0), value)
            .map_err(CallError::Erb)?;
        Ok(())
    }

    /// W2-wire：输入等待超时（`WaitMachine::poll` 的 `TimedOut`）。
    ///
    /// - `Text`：按空串提交（`EmueraConsole.cs:1224-1233`：`StrValue("")` → `InputString("")`），
    ///   写 `RESULTS:0 = ""` 并续跑。
    /// - `Number`：未建模默认值（`DefIntValue`/`HasDefValue`，`EmueraConsole.cs:1162-1164`）；
    ///   空串且无默认在 `:1161-1173` 解析失败不推进 → 留在等待。
    pub fn resume_timeout(
        &mut self,
        max_instructions: u64,
        now_ms: u64,
    ) -> Result<ExtendedYield, CallError> {
        if self.poisoned {
            return Err(CallError::Erb(self.poison_error()));
        }
        self.now_ms = now_ms;
        match self.phase {
            Phase::Running => {}
            Phase::Failed => {
                let e = self.latched.clone().unwrap_or_else(|| {
                    self.exec_error(ExecErrorKind::Other, "failed without latched error")
                });
                return Err(CallError::Erb(e));
            }
            Phase::Aborted => {
                return Ok(ExtendedYield::Yield(StepOutcome {
                    kind: YieldKind::Aborted,
                    executed: 0,
                    console_seq: self.next_seq,
                }))
            }
            Phase::Idle | Phase::Returned => return Err(CallError::NotInCall),
        }
        if self.abort.load(std::sync::atomic::Ordering::Relaxed) {
            self.enter_aborted();
            return Ok(ExtendedYield::Yield(StepOutcome {
                kind: YieldKind::Aborted,
                executed: 0,
                console_seq: self.next_seq,
            }));
        }
        if self.awaiting != Some(Awaiting::Input) {
            return Err(CallError::Erb(self.exec_error(
                ExecErrorKind::InvalidOperand,
                "resume_timeout without input wait",
            )));
        }
        match self.wait_spec.clone().unwrap_or(WaitSpec::AnyKey) {
            WaitSpec::Text { .. } => {
                // W19-L2：TTEXT 超时提交 DefStrValue（C# EmueraConsole.cs:1190-1203：
                // 空串 + HasDefValue + 计时器已停 ⇒ str=DefStrValue，随后 InputString(str)）；
                // 无显式缺省时 wait_default_str 为空串，与原版 InputString("") 同观感。
                self.write_text_result(self.wait_default_str.clone())?;
                self.push_echo_line(self.wait_default_str.clone())
                    .map_err(CallError::Erb)?;
            }
            WaitSpec::Number { .. } => {
                // W19-L2：TNUMBER 超时且有显式缺省 ⇒ 提交 DefIntValue 并续跑
                // （C# EmueraConsole.cs:1119-1136）；无缺省时空串 TryParse 失败
                // （EmueraConsole.cs:1125-1128 return false）⇒ 留在等待，由 session 保持 AwaitingInput。
                if self.wait_default_int_present {
                    self.write_int_var(VarRef::GlobalInt(0), self.wait_default_int)
                        .map_err(CallError::Erb)?;
                    self.push_echo_line(ErbStr::from_str(&self.wait_default_int.to_string()))
                        .map_err(CallError::Erb)?;
                } else {
                    return Ok(ExtendedYield::AwaitingInput { executed: 0 });
                }
            }
            // W27-L4：INPUTMOUSEKEY 超时整组写 RESULT:0..5 = 4,0,0,0,0,0
            // （C# EmueraConsole.cs:1044-1048；Kotlin StatementExecutor.kt:805-810）。
            WaitSpec::TimedWaitKey { .. } => {
                self.mousekey_timeout_group()?;
            }
            // TWAIT 超时照走，不写 RESULT（C# FunctionIdentifier.cs:823 丢弃 WaitInput 返回值；
            // Void 形态仅超时推进，EmueraConsole.cs:1417-1420）。
            WaitSpec::TimedAnyKey { .. } | WaitSpec::Void { .. } => {}
            _ => {
                return Ok(ExtendedYield::AwaitingInput { executed: 0 });
            }
        }
        self.awaiting = None;
        self.wait_spec = None;
        self.input_any_value = false;
        self.run_ext(max_instructions)
    }

    /// 当前最内层 flat 语句的源码行；runtime 适配写入后可用，旧镜像缺省 -1。
    pub(crate) fn current_source_line(&self) -> i32 {
        self.frames
            .last()
            .and_then(|f| self.image().stmt_source_line(f.pc))
            .unwrap_or(-1)
    }

    /// 正则编译经 `dotnet_regex::compile_cached`（共享 .NET 组号映射 + 有界 LRU 256）；
    /// exec 与纯内建共用同一边界，避免两套缓存与两套语法口径。
    pub(crate) fn cached_regex(
        &self,
        pattern: &str,
    ) -> Result<
        std::rc::Rc<rusera_vm_builtins::dotnet_regex::CompiledRegex>,
        rusera_vm_builtins::dotnet_regex::CompileError,
    > {
        rusera_vm_builtins::dotnet_regex::compile_cached(pattern)
    }

    pub(crate) fn exec_error(&self, kind: ExecErrorKind, msg: &str) -> ErbError {
        let message = self.error_message_with_context(msg);
        ErbError::Exec {
            kind,
            message: ErbStr::from_str(&message),
            line: self.current_source_line(),
        }
    }

    /// W12：给执行期错误补「函数名 / erbc 源 pc / flat stmt」上下文（只增不改既有文案：
    /// 原文在前，后缀在 `[...]`）。仅适配镜像（记录了 stmt → erbc pc）且有活动帧时追加；
    /// 手工平铺镜像与已自带 `erbc pc`/`flat stmt` 的错误保持原文。
    fn error_message_with_context(&self, msg: &str) -> String {
        // 默认关闭：错误文案与 Kotlin oracle 逐字一致是既有契约。由 ExecConfig 显式控制，
        // 不读取进程环境，保证同输入跨机器错误文本确定一致。
        if !self.cfg.error_context {
            return msg.to_string();
        }
        if msg.contains("erbc pc ") || msg.contains("flat stmt ") {
            return msg.to_string();
        }
        let Some(f) = self.frames.last() else {
            return msg.to_string();
        };
        let Some(erbc_pc) = self.image().stmt_erbc_pc(f.pc) else {
            return msg.to_string();
        };
        let fn_name = self.image().func(f.fn_id).name.as_str();
        let mut out = format!(
            "{msg} [fn {fn_name}, erbc pc {erbc_pc}, flat stmt {}]",
            f.pc
        );
        if self.cfg.error_stack {
            out.push_str(" calls=");
            for fr in &self.frames {
                let n = self.image().func(fr.fn_id).name.as_str();
                let p = self.image().stmt_erbc_pc(fr.pc).unwrap_or(0);
                out.push_str(&format!("{n}@{p}>{} < ", fr.pc));
            }
        }
        out
    }

    /// 执行到超出 250 槽派发表的 op 时的错误：`OP_GAP` 是降级哨兵 →
    /// `UnsupportedStatement`（带 erbc pc 与 gap 原因），其余才是真正的 `InvalidOpcode`。
    pub(crate) fn bad_opcode_error(&self, pc: StmtIdx, op: u8) -> ErbError {
        if op == OP_GAP {
            if let Some((erbc_pc, why)) = self.image().gap_info(pc) {
                return self.exec_error(
                    ExecErrorKind::UnsupportedStatement,
                    &format!("unmapped erbc pc {erbc_pc} (flat stmt {pc}): {why}"),
                );
            }
            return self.exec_error(
                ExecErrorKind::UnsupportedStatement,
                &format!("unmapped statement at flat stmt {pc} (opcode {op})"),
            );
        }
        self.exec_error(ExecErrorKind::InvalidOpcode, "opcode out of range")
    }

    pub(crate) fn poison_error(&self) -> ErbError {
        let (class_index, requested, committed, limit) = match self.oom {
            Some(r) => (r.class, r.requested, r.committed, r.limit),
            None => (
                self.poison_class,
                0,
                self.budget.live(),
                self.budget.limit(),
            ),
        };
        let line = self.current_source_line();
        if let Some(report) =
            rusera_vm_ports::budget::OomReport::from_index(class_index, requested, committed, limit)
        {
            return report.to_erb_error_at(line);
        }
        // 非法类别序号仍走唯一文案格式化，但不伪造合法 BudgetClass。
        let message =
            rusera_vm_ports::budget::format_oom_prefix(class_index, requested, committed, limit);
        ErbError::Exec {
            kind: ExecErrorKind::OutOfMemory,
            message: ErbStr::from_str(&message),
            line,
        }
    }

    pub(crate) fn release_frames(&mut self) {
        let mut total = 0u64;
        for f in &self.frames {
            total += f.charged_vars;
        }
        if total > 0 {
            self.budget.release(BudgetClass::Variables, total);
        }
    }

    /// R10：脚本错误显示文本——浮点除零取导出表 `DivideByZero` 的 zhs 文案
    /// （Kotlin `err/OperatorErrorText.kt` DIVIDE_BY_ZERO_TEXT / `Expr.kt` 浮点除零通道）；
    /// 其余错误在 FlatImage 无行号表前沿用锁存 message（位置后缀 TODO(verify) 交适配器/壳层）。
    fn error_display_text(e: &ErbError) -> ErbStr {
        match e {
            ErbError::Exec {
                kind: ExecErrorKind::DivisionByZero,
                message,
                ..
            } => match rusera_vm_tables::error_text("DivideByZero") {
                Some(row) => ErbStr::from_str(row.zhs),
                None => message.clone(),
            },
            ErbError::Code { message, .. } | ErbError::Exec { message, .. } => message.clone(),
            ErbError::Internal { detail, .. } => ErbStr::from_str(detail),
            ErbError::Aborted => ErbStr::empty(),
            // ErbError 标 #[non_exhaustive]：未来新增的宿主错误种类沿用 message 显示文本（若有）。
            _ => ErbStr::from_str("script error"),
        }
    }

    /// W15-A：构造一条带当前控制台样式快照的输出块。每个 chunk 产出时冻结
    /// fore/back/text_bg/font_style/font_face（Kotlin `LineBufferConsoleSink` 打印时随块携带
    /// 活样式；SETFONT/SETCOLOR/FONTSTYLE 之后的块立即反映新值）。
    pub(crate) fn snapshot_chunk(&self, seq: u64, kind: PrintKind, text: ErbStr) -> ConsoleChunk {
        ConsoleChunk {
            seq,
            kind,
            text,
            fore: self.console_fore,
            back: self.console_back,
            text_bg: self.console_text_bg,
            font_style: self.console_font_style,
            font_face: self.console_font.clone(),
            alignment: match self.console_alignment {
                Alignment::Left => 0,
                Alignment::Center => 1,
                Alignment::Right => 2,
            },
        }
    }

    /// W21 lead：输入交付后的键入回显——`Text` + `Newline` 两条控制台片段。
    ///
    /// 语义锚：C# `EmueraConsole.cs:1281-1283`（输入交付后在脚本恢复前 `Print(str)` 回显）；
    /// Kotlin `QueueInputSink.kt:1420-1423 / 1527-1560`（`echoTextFor` 形态矩阵）+
    /// `LineBufferConsoleSink.kt:2042-2047`（REPLICA 档 `printEchoLine`）。回显落进 console
    /// 向量，故后续 `CLEARLINE` 与行计数的截断/删除语义天然一致。空串不回显（Print 空串早退）。
    /// 与脚本输出同漏斗：计 Console 预算、快照样式并转发 HostConsole。
    fn push_echo_line(&mut self, text: ErbStr) -> Result<(), ErbError> {
        if text.is_empty() {
            return Ok(());
        }
        self.push_echo_chunk(PrintKind::Text, text)?;
        self.push_echo_chunk(PrintKind::Newline, ErbStr::empty())
    }

    /// 回显单块：与 `flow.rs::push_chunk_ex` 同一口径（charge_console → 冻结样式 →
    /// 转发注入的 HostConsole → 入 console 向量），错误向上传播不吞。
    fn push_echo_chunk(&mut self, kind: PrintKind, text: ErbStr) -> Result<(), ErbError> {
        self.charge_console(core::mem::size_of::<ConsoleChunk>() as u64)?;
        let seq = self.next_seq;
        self.next_seq += 1;
        let chunk = self.snapshot_chunk(seq, kind, text);
        if let Some(host) = self.host.as_mut() {
            use rusera_vm_ports::host_state::{ConsolePort, ConsolePrintKind};
            let port_kind = ConsolePrintKind::for_chunk(chunk.kind, false);
            host.console_mut().console_emit_chunk(
                port_kind,
                &chunk.text.to_string(),
                chunk.fore.map(|(r, g, b)| [r, g, b]),
                chunk.back.map(|(r, g, b)| [r, g, b]),
                chunk.font_style,
                &chunk.font_face.to_string(),
                None,
                "",
            );
        }
        self.retain_console_chunk(chunk, true);
        Ok(())
    }

    /// 宿主系统输入交付的键入回显（BeginFlow 的 SHOP/TRAIN 等 `await*Input` 通道）：
    /// 与脚本等待同一入口 `push_echo_line`，保证行计数/CLEARLINE 与普通 INPUT 一致。
    pub fn echo_host_input_line(&mut self, text: &str) {
        // 宿主端口签名保持 void：记账失败会经 charge_console 置 poisoned，不被静默吞掉。
        let _ = self.push_echo_line(ErbStr::from_str(text));
    }

    /// R10：错误行落控制台——Text(错误文本) + Newline 两条片段（对应 Kotlin `ConsoleSink.printError`）。
    /// 错误路径不记 Strings/Console 预算（best-effort，不因记账失败吞错）。
    fn push_error_line(&mut self, text: ErbStr) {
        let seq = self.next_seq;
        self.next_seq += 1;
        let text_chunk = self.snapshot_chunk(seq, PrintKind::Text, text);
        self.retain_console_chunk(text_chunk, false);
        let seq = self.next_seq;
        self.next_seq += 1;
        let newline_chunk = self.snapshot_chunk(seq, PrintKind::Newline, ErbStr::empty());
        self.retain_console_chunk(newline_chunk, false);
    }

    /// 进入 Failed 状态并锁存错误（保留 console；释放调用栈与 arena）。
    /// R10：首次进入 Failed 时把错误文本落下控制台一条（之后 step/resume 返回同一锁存错误，不再上屏第二条）。
    pub(crate) fn fail<T>(&mut self, e: ErbError) -> Result<T, CallError> {
        if self.phase != Phase::Failed {
            self.phase = Phase::Failed;
            if self.latched.is_none() {
                self.latched = Some(e.clone());
            }
            self.counters.errors += 1;
            let text = Self::error_display_text(&e);
            self.push_error_line(text);
        }
        self.release_frames();
        self.frames.clear();
        self.clear_call_arenas();
        self.clear_transient_call_state();
        Err(CallError::Erb(e))
    }

    /// W9-REF：在帧 `f` 的别名区间里查找覆盖「帧内相对槽 `i`（类型 `is_str`）」的别名。
    ///
    /// 仅用于**静态折叠**的局部槽访问（`EXPR_LOCAL_*`，下标已编译期折成 `slot+off`）。
    /// 多个相邻动态 REF 数组形参的别名区间会重叠（如 AA 基槽 111/len42 与
    /// MAPROW_COLORS 基槽 112/len42），扁平槽 `i` 无法区分归属，故动态下标路径
    /// （`resolve_dyn_var`）必须改用 [`Self::ref_alias_exact`] 按形参基槽精确归属。
    pub(crate) fn ref_alias_for(&self, f: &Frame, i: u32, is_str: bool) -> Option<RefAlias> {
        if f.ref_len == 0 {
            return None;
        }
        let start = f.ref_base as usize;
        let end = start
            .saturating_add(f.ref_len as usize)
            .min(self.ref_aliases.len());
        for e in self.ref_aliases.get(start..end).unwrap_or(&[]) {
            if e.is_str == is_str && i >= e.slot && i - e.slot < e.len {
                return Some(*e);
            }
        }
        None
    }

    /// W28-L4r24：**读/写变量值路径**专用的别名区间查找（expr.rs 的 read/write、
    /// resolve_scan_array、DYN、标量通道）。与 [`Self::ref_alias_for`]（REF 实参绑定
    /// 分类/解析专用，call.rs `resolve_ref_param`/`resolve_ref_target`）的区别：读值时相邻
    /// 普通形参的私有槽虽落入 REF 别名的动态 span，却属于另一个非 REF 形参的独立存储，
    /// 不得穿透到 REF 目标数组；故命中区间且 `i != e.slot`、而 `i` 是当前帧某个非 REF
    /// 形参基槽时跳过该别名（继续找下一个，最终 None 走私有槽读写）。
    ///
    /// C# 4.981 每个 REF 形参按形参位置独立 `ReferenceToken.SetRef(TransporterRef[i])`
    /// （Process.CalledFunction.cs:25,43-105；Process.State.cs:685-697），普通形参经
    /// ConvertArg 写独立参数变量（Process.CalledFunction.cs:212-294）；REF 数组元素访问
    /// 走 VarRef::RefElem（expr.rs 读写变量方法），不经本区间匹配。绑定路径仍用
    /// [`Self::ref_alias_for`] 以保留 LOCALS 局部 REF 数组（如 L_表情库）的区间解析。
    pub(crate) fn ref_alias_for_value(&self, f: &Frame, i: u32, is_str: bool) -> Option<RefAlias> {
        if f.ref_len == 0 {
            return None;
        }
        let start = f.ref_base as usize;
        let end = start
            .saturating_add(f.ref_len as usize)
            .min(self.ref_aliases.len());
        for e in self.ref_aliases.get(start..end).unwrap_or(&[]) {
            if e.is_str == is_str && i >= e.slot && i - e.slot < e.len {
                if i != e.slot && self.should_skip_value_alias(f.fn_id, i, e.slot, is_str) {
                    continue;
                }
                return Some(*e);
            }
        }
        None
    }

    /// W28-L4r24：读值路径是否应跳过命中的 REF 别名区间。
    ///
    /// 命中别名 `alias_slot`（某 REF 形参的帧内基槽）且被读槽 `slot` 不是该 REF 形参自己的
    /// 基槽时，若 `slot` 属于当前函数另一个**非 REF 形参**的私有槽，C# 语义下该读取应走该
    /// 形参自己的 transporter（Process.CalledFunction.cs:25,43-105；Process.State.cs:685-697），
    /// 不应穿透到 REF 目标数组。形参声明顺序不改变归属：REF 数组的扁平别名 span 会覆盖后续
    /// 独立形参槽（EX_COMPOSE_SPRITE 的 素体/表情库/PAT 覆盖 表示形式/服装 槽），若按位置放行
    /// 会让 `%表示形式%_%服装%` 读到 REF 数组元素而非实参值（实机造成 FINDELEMENT 模式串错乱）。
    fn should_skip_value_alias(
        &self,
        fn_id: FnId,
        slot: u32,
        _alias_slot: u32,
        is_str: bool,
    ) -> bool {
        self.non_ref_param_pos(fn_id, slot, is_str).is_some()
    }

    /// 槽 `slot` 对应的非 REF 形参在形参表中的位置（`ParamTarget::Var(LocalInt/LocalStr)`
    /// 基槽精确匹配）；无则 None。
    fn non_ref_param_pos(&self, fn_id: FnId, slot: u32, is_str: bool) -> Option<usize> {
        self.image().func_params(fn_id).iter().position(|p| {
            if p.is_ref || p.is_str != is_str {
                return false;
            }
            match p.target {
                ParamTarget::Var(VarRef::LocalStr(s)) => is_str && s == slot,
                ParamTarget::Var(VarRef::LocalInt(s)) => !is_str && s == slot,
                _ => false,
            }
        })
    }

    /// W24-L1：按 REF 形参**基槽**精确取别名（`DynVar` 记录的 `base_slot` 即形参基槽）。
    ///
    /// 与 [`Self::ref_alias_for`] 的区间首匹配不同：C# 每个 REF 形参按形参位置独立
    /// `ReferenceToken.SetRef(TransporterRef[i])`（`Process.State.cs:685-697`），元素访问
    /// 经该形参自己的 transporter 解析；相邻动态 REF 数组形参的扁平槽区间重叠时，
    /// 必须用记录里保留的形参基槽精确命中，不能线性首匹配。
    pub(crate) fn ref_alias_exact(
        &self,
        f: &Frame,
        base_slot: u32,
        is_str: bool,
    ) -> Option<RefAlias> {
        if f.ref_len == 0 {
            return None;
        }
        let start = f.ref_base as usize;
        let end = start
            .saturating_add(f.ref_len as usize)
            .min(self.ref_aliases.len());
        self.ref_aliases
            .get(start..end)
            .unwrap_or(&[])
            .iter()
            .find(|e| e.is_str == is_str && e.slot == base_slot)
            .copied()
    }

    /// R10：Abort 终止当前 call 但**保留调用栈/局部/循环态**（契约 §2.4.6「会话不 Poison（调用栈/状态保留）」）；
    /// 只置 phase=Aborted 并清等待态，计数只在首次进入时 +1；壳层可 close，或 Host 重新 call_function 复位。
    pub(crate) fn enter_aborted(&mut self) {
        if self.phase != Phase::Aborted {
            self.counters.aborts += 1;
            self.awaiting = None;
            self.phase = Phase::Aborted;
        }
    }

    /// 字符串预算预检：按 `align8(12 + 2·len)` 检查单次分配是否会越过当前软上限。
    ///
    /// 不再把临时 `ErbStr` 逐次累加进 `Strings` 类：表达式中间值/打印片段的 `ErbStr` 由
    /// `Rc` 逐条释放，永久字符串（变量/角色/CSV 池）由 `rusera-vm-store` 按池实占增减记账，
    /// 控制台块结构由 `Console` 类按保留窗口归还。旧实现把每次 `charge_string` 累计到
    /// `clear_transient_call_state` 才归还，长会话（同一调用跨多个 WAIT/输入等待）里所有已
    /// 释放的临时串都会永久占账，最终在 eraTW 开局后误报
    /// `class=3 committed≈1GiB limit=1GiB`。预检仍会在单条字符串把总账顶过软上限时毒化执行器。
    pub(crate) fn charge_string_bytes(&mut self, bytes: u64) -> Result<(), ErbError> {
        if bytes == 0 {
            return Ok(());
        }
        if let Err(be) = self.budget.check(BudgetClass::Strings, bytes) {
            self.record_oom(BudgetClass::Strings, &be);
            return Err(self.poison_error());
        }
        Ok(())
    }

    pub(crate) fn charge_string(&mut self, s: &ErbStr) -> Result<(), ErbError> {
        self.charge_string_bytes(s.buf_bytes())
    }

    pub(crate) fn charge_console(&mut self, bytes: u64) -> Result<(), ErbError> {
        match self.budget.try_charge(BudgetClass::Console, bytes) {
            Ok(()) => Ok(()),
            Err(be) => {
                self.record_oom(BudgetClass::Console, &be);
                Err(self.poison_error())
            }
        }
    }

    /// 单一取指/校验/派发/基础动作提交入口：`run_ext` 与表达式内调用子循环共用。
    /// 提交 Next/Jump/Call/CallTyped 的 pc 与压帧副作用，以及 continue-on-gap 的跳过；
    /// 返回剩余控制转移（穷尽 `Action` 枚举，新增变体不会在子循环被静默忽略）。
    /// `op` 由调用方在顶层取指一次后传入，避免同一语句在顶层预判与分派阶段重复取指。
    fn dispatch_step(&mut self, pc: StmtIdx, op: u8) -> Result<StepEffect, ErbError> {
        if self.profile.is_none() {
            return self.dispatch_step_inner(pc, op);
        }
        let t0 = std::time::Instant::now();
        let fn_id = self.frames.last().map(|f| f.fn_id as usize).unwrap_or(usize::MAX);
        let res = self.dispatch_step_inner(pc, op);
        let ns = t0.elapsed().as_nanos() as u64;
        if let Some(p) = self.profile.as_mut() {
            let oi = op as usize;
            if oi < p.op_ns.len() {
                p.op_ns[oi] += ns;
                p.op_cnt[oi] += 1;
            }
            if fn_id < p.fn_ns.len() {
                p.fn_ns[fn_id] += ns;
                p.fn_cnt[fn_id] += 1;
            }
        }
        res
    }

    fn dispatch_step_inner(&mut self, pc: StmtIdx, op: u8) -> Result<StepEffect, ErbError> {
        // 动画地图热循环实测 99% 语句集中在这 4 个 op；就地快速分派，绕过函数指针表与
        // `Action` 大枚举往返（站点不匹配/异常仍回落统一处理路径以保持错误面一致）。
        match op {
            OP_ASSIGN => {
                if let Some((dst, expr)) = self.image.assign_site(pc) {
                    self.assign(dst, expr)?;
                    if let Some(f) = self.frames.last_mut() {
                        f.pc = pc + 1;
                    }
                    return Ok(StepEffect::Continue);
                }
            }
            OP_JUMP => {
                if let Some(target) = self.image.jump_target_site(pc) {
                    if target >= self.image().stmt_count() {
                        return Err(self.exec_error(
                            ExecErrorKind::InvalidOperand,
                            "jump target out of range",
                        ));
                    }
                    if let Some(f) = self.frames.last_mut() {
                        f.pc = target;
                    }
                    return Ok(StepEffect::Continue);
                }
            }
            OP_JUMP_IF_FALSE => {
                if let Some((expr, target)) = self.image.jump_if_false_site(pc) {
                    if self.eval_bool(expr)? {
                        if let Some(f) = self.frames.last_mut() {
                            f.pc = pc + 1;
                        }
                    } else {
                        if target >= self.image().stmt_count() {
                            return Err(self.exec_error(
                                ExecErrorKind::InvalidOperand,
                                "jump target out of range",
                            ));
                        }
                        if let Some(f) = self.frames.last_mut() {
                            f.pc = target;
                        }
                    }
                    return Ok(StepEffect::Continue);
                }
            }
            OP_NOP => {
                if let Some(f) = self.frames.last_mut() {
                    f.pc = pc + 1;
                }
                return Ok(StepEffect::Continue);
            }
            _ => {}
        }
        if op == OP_GAP && self.cfg.continue_on_gap {
            self.record_gap_hit(pc);
            if let Some(f) = self.frames.last_mut() {
                f.pc = pc + 1;
            }
            return Ok(StepEffect::Continue);
        }
        if (op as usize) >= OP_COUNT {
            return Err(self.bad_opcode_error(pc, op));
        }
        let handler = self.table.get(op);
        let action = handler(self, pc)?;
        match action {
            crate::dispatch::Action::Next => {
                if let Some(f) = self.frames.last_mut() {
                    f.pc = pc + 1;
                }
                Ok(StepEffect::Continue)
            }
            crate::dispatch::Action::Jump(target) => {
                if target >= self.image().stmt_count() {
                    return Err(
                        self.exec_error(ExecErrorKind::InvalidOperand, "jump target out of range")
                    );
                }
                if let Some(f) = self.frames.last_mut() {
                    f.pc = target;
                }
                Ok(StepEffect::Continue)
            }
            crate::dispatch::Action::Call { callee, args, dst } => {
                if let Some(f) = self.frames.last_mut() {
                    f.pc = pc + 1;
                }
                if let Err(e) = self.push_callee(callee, args, dst) {
                    return Err(match e {
                        CallError::Erb(inner) => inner,
                        other => self
                            .exec_error(ExecErrorKind::Internal, &format!("call failed: {other}")),
                    });
                }
                Ok(StepEffect::Continue)
            }
            crate::dispatch::Action::CallTyped {
                callee,
                mut bindings,
                dst,
                ret_str,
                tail,
            } => {
                if let Some(f) = self.frames.last_mut() {
                    f.pc = pc + 1;
                }
                let res = self.push_callee_typed(callee, &bindings, dst, ret_str, tail);
                bindings.clear();
                self.call_bindings_scratch = bindings;
                if let Err(e) = res {
                    return Err(match e {
                        CallError::Erb(inner) => inner,
                        other => self
                            .exec_error(ExecErrorKind::Internal, &format!("call failed: {other}")),
                    });
                }
                Ok(StepEffect::Continue)
            }
            crate::dispatch::Action::Return { value } => Ok(StepEffect::Return { value }),
            crate::dispatch::Action::AwaitInput => Ok(StepEffect::AwaitInput),
            crate::dispatch::Action::AwaitTime { until_ms } => {
                Ok(StepEffect::AwaitTime { until_ms })
            }
            crate::dispatch::Action::Begin { name } => Ok(StepEffect::Begin { name }),
            crate::dispatch::Action::Quit { restart, force } => {
                Ok(StepEffect::Quit { restart, force })
            }
            crate::dispatch::Action::LoadData => Ok(StepEffect::LoadData),
        }
    }

    /// M3d：表达式里的用户函数调用（同步跑完被调函数体，返回其 RETURN 值）。
    ///
    /// 由 `eval_func_call` 在名字命中镜像内用户函数时进入（同名用户函数遮蔽纯内建，
    /// 复刻 Kotlin `ProcessRuntime.callFunctionRef` 的方法优先）。表达式求值发生在处理器
    /// 内部，无法回到顶层 run 循环，故这里用同一张派发表跑一个受限子循环：压帧后逐条
    /// 派发，直到该帧 RETURN（`frames.len()` 回到调用前深度）。不支持 WAIT/TWAIT，
    /// 遇到即 `UnsupportedStatement`；每语句步数受 `MAX_EXPR_CALL_STEPS` 约束。
    pub(crate) fn call_user_in_expr(
        &mut self,
        fn_id: FnId,
        args: Vec<Value>,
        want_str: bool,
    ) -> Result<Value, ErbError> {
        let mut bindings = self.expr_bindings_pool.pop().unwrap_or_default();
        bindings.clear();
        for v in args {
            bindings.push(crate::call::ArgBinding::Value(v));
        }
        self.call_user_in_expr_bindings(fn_id, bindings, want_str)
    }

    /// 表达式内用户函数调用（带已构造实参绑定）：惰性求值位的 `EXPR_FUNC_CALL` 保留
    /// REF 形参的变量名（`ArgBinding::RefArgName`），与语句级 CALL 共用 `resolve_ref_param`。
    pub(crate) fn call_user_in_expr_bindings(
        &mut self,
        fn_id: FnId,
        mut bindings: Vec<crate::call::ArgBinding>,
        want_str: bool,
    ) -> Result<Value, ErbError> {
        let result = self.call_user_in_expr_bindings_inner(fn_id, &bindings, want_str);
        bindings.clear();
        self.expr_bindings_pool.push(bindings);
        result
    }

    fn call_user_in_expr_bindings_inner(
        &mut self,
        fn_id: FnId,
        bindings: &[crate::call::ArgBinding],
        want_str: bool,
    ) -> Result<Value, ErbError> {
        let base = self.frames.len();
        // 表达式内用户方法走 `invokeUserMethod → bindPositionalValues` 逐位按形参名绑定
        // （ProcessRuntime.kt:3573、:5306）；仅灌 ARG/ARGS 类型桶会让 `#DIM DYNAMIC` 具名形参恒 0。
        // 无头部形参名的旧产物仍走类型桶回退。
        let pushed = if !self.image().func_params(fn_id).is_empty() || bindings.is_empty() {
            self.push_callee_typed(fn_id, bindings, NO_DST, false, false)
        } else {
            let mut values = Vec::with_capacity(bindings.len());
            for b in bindings {
                match b {
                    crate::call::ArgBinding::Value(v) => values.push(v.clone()),
                    _ => {
                        return Err(self.exec_error(
                            ExecErrorKind::Internal,
                            "REF binding requires function parameter metadata",
                        ))
                    }
                }
            }
            self.push_callee(fn_id, values, NO_DST)
        };
        if let Err(e) = pushed {
            return match e {
                CallError::Erb(inner) => Err(inner),
                other => {
                    Err(self.exec_error(ExecErrorKind::Internal, &format!("call failed: {other}")))
                }
            };
        }
        let mut steps: u64 = 0;
        let mut pc = match self.frames.last() {
            Some(f) => f.pc,
            None => return Err(self.exec_error(ExecErrorKind::Internal, "expression call lost frame")),
        };
        loop {
            if self.abort.load(std::sync::atomic::Ordering::Relaxed) {
                if let Some(f) = self.frames.last_mut() {
                    f.pc = pc;
                }
                self.enter_aborted();
                return Err(ErbError::Aborted);
            }
            if steps >= MAX_EXPR_CALL_STEPS {
                if let Some(f) = self.frames.last_mut() {
                    f.pc = pc;
                }
                return Err(
                    self.exec_error(ExecErrorKind::Other, "expression call step limit exceeded")
                );
            }
            steps += 1;
            if pc >= self.image().stmt_count() {
                return Err(self.exec_error(ExecErrorKind::InvalidOpcode, "pc out of range"));
            }
            let op = self.image.op(pc);
            match hot_step!(self, pc, op) {
                Ok(true) => {
                    self.counters.statements += 1;
                    continue;
                }
                Ok(false) => {}
                Err(e) => {
                    if let Some(f) = self.frames.last_mut() {
                        f.pc = pc;
                    }
                    return Err(e);
                }
            }
            if let Some(f) = self.frames.last_mut() {
                f.pc = pc;
            }
            if op == OP_CALL_TYPED {
                if let Some((callee, spec_start, spec_len, dst, ret_str)) =
                    self.image().call_typed_site(pc)
                {
                    let tail = dst == crate::source::TAIL_CALL_DST;
                    let dst = if tail { crate::source::NO_DST } else { dst };
                    let mut bindings = std::mem::take(&mut self.call_bindings_scratch);
                    if let Err(e) = crate::dispatch::eval_call_arg_bindings_into(
                        self,
                        spec_start,
                        spec_len,
                        Some(callee),
                        &mut bindings,
                    ) {
                        bindings.clear();
                        self.call_bindings_scratch = bindings;
                        if let Some(f) = self.frames.last_mut() {
                            f.pc = pc;
                        }
                        return Err(e);
                    }
                    if let Some(f) = self.frames.last_mut() {
                        f.pc = pc + 1;
                    }
                    let res = self.push_callee_typed(callee, &bindings, dst, ret_str, tail);
                    bindings.clear();
                    self.call_bindings_scratch = bindings;
                    if let Err(e) = res {
                        let err = match e {
                            CallError::Erb(inner) => inner,
                            other => self.exec_error(
                                ExecErrorKind::Internal,
                                &format!("call failed: {other}"),
                            ),
                        };
                        if let Some(f) = self.frames.last_mut() {
                            f.pc = pc;
                        }
                        return Err(err);
                    }
                    self.counters.statements += 1;
                    pc = match self.frames.last() {
                        Some(f) => f.pc,
                        None => {
                            return Err(self.exec_error(
                                ExecErrorKind::Internal,
                                "expression call lost frame",
                            ))
                        }
                    };
                    continue;
                }
            }
            if op == OP_RETURN {
                if let Site::Return { expr } = self.image().site(pc) {
                    let value = if expr == NO_EXPR {
                        None
                    } else {
                        match self.eval_value(expr) {
                            Ok(v) => Some(v),
                            Err(e) => {
                                if let Some(f) = self.frames.last_mut() {
                                    f.pc = pc;
                                }
                                return Err(e);
                            }
                        }
                    };
                    self.counters.statements += 1;
                    let remaining = self.frames.len().saturating_sub(1);
                    if remaining > base {
                        if let Err(e) = self.do_return(value) {
                            return match e {
                                CallError::Erb(inner) => Err(inner),
                                other => Err(self.exec_error(
                                    ExecErrorKind::Internal,
                                    &format!("return failed: {other}"),
                                )),
                            };
                        }
                        pc = match self.frames.last() {
                            Some(f) => f.pc,
                            None => {
                                return Err(self.exec_error(
                                    ExecErrorKind::Internal,
                                    "expression call lost frame",
                                ))
                            }
                        };
                        continue;
                    }
                    let v = match self.do_return_capture(value, want_str) {
                        Ok(v) => v,
                        Err(CallError::Erb(inner)) => return Err(inner),
                        Err(other) => {
                            return Err(self.exec_error(
                                ExecErrorKind::Internal,
                                &format!("return failed: {other}"),
                            ))
                        }
                    };
                    return Ok(v);
                }
            }
            match self.dispatch_step(pc, op) {
                Ok(StepEffect::Continue) => {
                    self.counters.statements += 1;
                    pc = match self.frames.last() {
                        Some(f) => f.pc,
                        None => return Err(self.exec_error(ExecErrorKind::Internal, "expression call lost frame")),
                    };
                    continue;
                }
                Ok(StepEffect::Return { value }) => {
                    self.counters.statements += 1;
                    // 尾调已是原地换帧：栈里没有待丢弃的 tail_skip 旧帧，返回只弹当前帧。
                    let remaining = self.frames.len().saturating_sub(1);
                    if remaining > base {
                        // 被调函数体内部的普通 CALL 返回：走既有 do_return，回写其调用者
                        // 的 ret_dst（表达式调用帧之下还有帧）。
                        match self.do_return(value) {
                            Ok(_) => {}
                            Err(CallError::Erb(inner)) => return Err(inner),
                            Err(other) => {
                                return Err(self.exec_error(
                                    ExecErrorKind::Internal,
                                    &format!("return failed: {other}"),
                                ))
                            }
                        }
                        pc = match self.frames.last() {
                            Some(f) => f.pc,
                            None => return Err(self.exec_error(ExecErrorKind::Internal, "expression call lost frame")),
                        };
                        continue;
                    }
                    let v = match self.do_return_capture(value, want_str) {
                        Ok(v) => v,
                        Err(CallError::Erb(inner)) => return Err(inner),
                        Err(other) => {
                            return Err(self.exec_error(
                                ExecErrorKind::Internal,
                                &format!("return failed: {other}"),
                            ))
                        }
                    };
                    return Ok(v);
                }
                Ok(StepEffect::Quit { .. }) => {
                    // W27-L5：表达式内调用（如 CALL 实参求值）中遇 QUIT 不支持；
                    // 顶层语句经 run_ext 走 quit_request 出口。
                    return Err(self.exec_error(
                        ExecErrorKind::UnsupportedStatement,
                        "quit inside expression call unsupported",
                    ));
                }
                Ok(StepEffect::LoadData) => {
                    // LOADDATA 需清空整条函数栈交还宿主；表达式调用无法安全展开返回值。
                    return Err(self.exec_error(
                        ExecErrorKind::UnsupportedStatement,
                        "loaddata inside expression call unsupported",
                    ));
                }
                Ok(StepEffect::AwaitInput)
                | Ok(StepEffect::AwaitTime { .. })
                | Ok(StepEffect::Begin { .. }) => {
                    return Err(self.exec_error(
                        ExecErrorKind::UnsupportedStatement,
                        "await inside expression call unsupported",
                    ));
                }
                Err(e) => return Err(e),
            }
        }
    }

    pub(crate) fn run_ext(&mut self, mut budget: u64) -> Result<ExtendedYield, CallError> {
        let budget_start = budget;
        let mut stmts: u64 = 0;
        macro_rules! flush_stmts {
            () => {
                if stmts != 0 {
                    self.counters.statements += stmts;
                    stmts = 0;
                }
            };
        }
        // 帧 `pc` 提升为循环局部变量：热指令（ASSIGN/JUMP/JIF/NOP）直接推进局部 `pc`，
        // 只在非热指令/让出/报错时写回 Frame，省去每语句一次 frames.last_mut() 定位与写。
        let mut pc = match self.frames.last() {
            Some(f) => f.pc,
            None => {
                let e = self.exec_error(ExecErrorKind::Internal, "running without frame");
                return self.fail(e);
            }
        };
        // [rall-l4] abort 仍逐语句检查：曾试「每 32 条查一次」，实测反而更慢（倒计数 + 分支
        // 构成循环内串行依赖链；`Relaxed` 原子读本身是可与其它工作并行发射的普通 load）：
        // NOP 底噪 5.1~5.5 ns → 6.6~7.1 ns，故不采用。abort 可观测响应保持逐语句级。
        macro_rules! hot_error_exit {
            ($e:expr) => {{
                let e = $e;
                if let Some(f) = self.frames.last_mut() {
                    f.pc = pc;
                }
                flush_stmts!();
                if matches!(e, ErbError::Aborted) && self.phase == Phase::Aborted {
                    return Ok(ExtendedYield::Yield(StepOutcome {
                        kind: YieldKind::Aborted,
                        executed: budget_start - budget,
                        console_seq: self.next_seq,
                    }));
                }
                return self.fail(e)
            }};
        }
        loop {
            if self.abort.load(std::sync::atomic::Ordering::Relaxed) {
                if let Some(f) = self.frames.last_mut() {
                    f.pc = pc;
                }
                self.enter_aborted();
                flush_stmts!();
                return Ok(ExtendedYield::Yield(StepOutcome {
                    kind: YieldKind::Aborted,
                    executed: budget_start - budget,
                    console_seq: self.next_seq,
                }));
            }
            if budget == 0 {
                if let Some(f) = self.frames.last_mut() {
                    f.pc = pc;
                }
                flush_stmts!();
                let executed = budget_start - budget;
                return Ok(ExtendedYield::Yield(StepOutcome {
                    kind: YieldKind::BudgetExhausted { executed },
                    executed,
                    console_seq: self.next_seq,
                }));
            }
            if pc >= self.image.stmt_count() {
                if let Some(f) = self.frames.last_mut() {
                    f.pc = pc;
                }
                let e = self.exec_error(ExecErrorKind::InvalidOpcode, "pc out of range");
                flush_stmts!();
                return self.fail(e);
            }
            let op = self.image.op(pc);
            match op {
                OP_ASSIGN => {
                    if let Some((dst, expr)) = self.image.assign_site(pc) {
                        // 求值期间（内建警告 / 错误行号 / current_source_line）帧 pc 须是当前语句。
                        if let Some(f) = self.frames.last_mut() {
                            f.pc = pc;
                        }
                        if let Err(e) = self.assign(dst, expr) {
                            hot_error_exit!(e);
                        }
                        stmts += 1;
                        budget -= 1;
                        pc += 1;
                        continue;
                    }
                }
                OP_JUMP => {
                    if let Some(target) = self.image.jump_target_site(pc) {
                        if target >= self.image.stmt_count() {
                            if let Some(f) = self.frames.last_mut() {
                                f.pc = pc;
                            }
                            let e = self.exec_error(
                                ExecErrorKind::InvalidOperand,
                                "jump target out of range",
                            );
                            hot_error_exit!(e);
                        }
                        stmts += 1;
                        budget -= 1;
                        pc = target;
                        continue;
                    }
                }
                OP_JUMP_IF_FALSE => {
                    if let Some((expr, target)) = self.image.jump_if_false_site(pc) {
                        if let Some(f) = self.frames.last_mut() {
                            f.pc = pc;
                        }
                        let taken = match self.eval_bool(expr) {
                            Ok(b) => b,
                            Err(e) => hot_error_exit!(e),
                        };
                        if !taken && target >= self.image.stmt_count() {
                            let e = self.exec_error(
                                ExecErrorKind::InvalidOperand,
                                "jump target out of range",
                            );
                            hot_error_exit!(e);
                        }
                        stmts += 1;
                        budget -= 1;
                        pc = if taken { pc + 1 } else { target };
                        continue;
                    }
                }
                OP_NOP => {
                    stmts += 1;
                    budget -= 1;
                    pc += 1;
                    continue;
                }
                OP_VARSET => {
                    if let Site::VarSet { rec } = self.image().site(pc) {
                        if let Err(e) = self.exec_varset(rec) {
                            hot_error_exit!(e);
                        }
                        stmts += 1;
                        budget -= 1;
                        pc += 1;
                        continue;
                    }
                }
                OP_RETURN => {
                    if let Site::Return { expr } = self.image().site(pc) {
                        let value = if expr == NO_EXPR {
                            None
                        } else {
                            match self.eval_value(expr) {
                                Ok(v) => Some(v),
                                Err(e) => hot_error_exit!(e),
                            }
                        };
                        stmts += 1;
                        budget -= 1;
                        match self.do_return(value) {
                            Ok(Some(kind)) => {
                                flush_stmts!();
                                return Ok(ExtendedYield::Yield(StepOutcome {
                                    kind,
                                    executed: budget_start - budget,
                                    console_seq: self.next_seq,
                                }));
                            }
                            Ok(None) => {
                                pc = match self.frames.last() {
                                    Some(f) => f.pc,
                                    None => {
                                        let e = self.exec_error(
                                            ExecErrorKind::Internal,
                                            "running without frame",
                                        );
                                        hot_error_exit!(e);
                                    }
                                };
                                continue;
                            }
                            Err(e) => {
                                flush_stmts!();
                                return Err(e);
                            }
                        }
                    }
                }
                OP_CALL_TYPED => {
                    if let Some((callee, spec_start, spec_len, dst, ret_str)) =
                        self.image().call_typed_site(pc)
                    {
                        let tail = dst == crate::source::TAIL_CALL_DST;
                        let dst = if tail { crate::source::NO_DST } else { dst };
                        // 实参求值期间（内建警告 / 错误行号）帧 pc 须是当前语句。
                        if let Some(f) = self.frames.last_mut() {
                            f.pc = pc;
                        }
                        let mut bindings = std::mem::take(&mut self.call_bindings_scratch);
                        if let Err(e) = crate::dispatch::eval_call_arg_bindings_into(
                            self,
                            spec_start,
                            spec_len,
                            Some(callee),
                            &mut bindings,
                        ) {
                            bindings.clear();
                            self.call_bindings_scratch = bindings;
                            hot_error_exit!(e);
                        }
                        if let Some(f) = self.frames.last_mut() {
                            f.pc = pc + 1;
                        }
                        let res = self.push_callee_typed(callee, &bindings, dst, ret_str, tail);
                        bindings.clear();
                        self.call_bindings_scratch = bindings;
                        if let Err(e) = res {
                            let err = match e {
                                CallError::Erb(inner) => inner,
                                other => self.exec_error(
                                    ExecErrorKind::Internal,
                                    &format!("call failed: {other}"),
                                ),
                            };
                            hot_error_exit!(err);
                        }
                        stmts += 1;
                        budget -= 1;
                        pc = match self.frames.last() {
                            Some(f) => f.pc,
                            None => {
                                let e = self.exec_error(ExecErrorKind::Internal, "running without frame");
                                hot_error_exit!(e);
                            }
                        };
                        continue;
                    }
                }
                _ => {}
            }
            // 非热指令：派发前把当前 pc 同步回帧（处理器/错误诊断按帧 pc 观察）。
            if let Some(f) = self.frames.last_mut() {
                f.pc = pc;
            }
            match self.dispatch_step(pc, op) {
                Ok(effect) => match effect {
                    StepEffect::Continue => {
                        stmts += 1;
                        budget -= 1;
                        pc = match self.frames.last() {
                            Some(f) => f.pc,
                            None => {
                                let e = self.exec_error(ExecErrorKind::Internal, "running without frame");
                                flush_stmts!();
                                return self.fail(e);
                            }
                        };
                        continue;
                    }
                    StepEffect::Return { value } => {
                        stmts += 1;
                        budget -= 1;
                        match self.do_return(value) {
                            Ok(Some(kind)) => {
                                flush_stmts!();
                                return Ok(ExtendedYield::Yield(StepOutcome {
                                    kind,
                                    executed: budget_start - budget,
                                    console_seq: self.next_seq,
                                }))
                            }
                            Ok(None) => {
                                pc = match self.frames.last() {
                                    Some(f) => f.pc,
                                    None => {
                                        let e = self.exec_error(ExecErrorKind::Internal, "running without frame");
                                        flush_stmts!();
                                        return self.fail(e);
                                    }
                                };
                                continue;
                            }
                            Err(e) => {
                                flush_stmts!();
                                return Err(e);
                            }
                        }
                    }
                    StepEffect::AwaitInput => {
                        let from_image = self.image.wait_spec(pc);
                        let spec = from_image
                            .or_else(|| self.wait_spec.take())
                            .unwrap_or(WaitSpec::AnyKey);
                        // C# `EmueraConsole.cs:1502-1515`：`MesSkip` 循环跳过非 NeedValue 且非 StopMesskip 的输入等待。
                        let stop_mes_skip = matches!(
                            spec,
                            WaitSpec::EnterKey {
                                stop_mes_skip: true
                            }
                        );
                        let need_value =
                            matches!(spec, WaitSpec::Number { .. } | WaitSpec::Text { .. });
                        stmts += 1;
                        if let Some(f) = self.frames.last_mut() {
                            f.pc = pc + 1;
                        }
                        if self.mes_skip && !stop_mes_skip && !need_value {
                            self.wait_spec = None;
                            budget -= 1;
                            pc += 1;
                            continue;
                        }
                        // C# EmueraConsole.cs:1505-1514：StopMesskip 跳出 MesSkip 循环并立即清 MesSkip，再进入等待。
                        if self.mes_skip && (need_value || stop_mes_skip) {
                            self.mes_skip = false;
                            if let Some(host) = self.host_mut() {
                                host.input_mut().set_mes_skip(false);
                            }
                        }
                        self.awaiting = Some(Awaiting::Input);
                        self.wait_spec = Some(spec);
                        flush_stmts!();
                        let executed = budget_start - budget + 1;
                        return Ok(ExtendedYield::AwaitingInput { executed });
                    }
                    StepEffect::AwaitTime { until_ms } => {
                        stmts += 1;
                        if let Some(f) = self.frames.last_mut() {
                            f.pc = pc + 1;
                        }
                        self.awaiting = Some(Awaiting::Time { until_ms });
                        flush_stmts!();
                        let executed = budget_start - budget + 1;
                        return Ok(ExtendedYield::AwaitingTime { executed, until_ms });
                    }
                    StepEffect::Begin { name } => {
                        stmts += 1;
                        self.begin_request = Some(name);
                        self.release_frames();
                        self.frames.clear();
                        self.phase = Phase::Returned;
                        flush_stmts!();
                        let executed = budget_start - budget + 1;
                        return Ok(ExtendedYield::Yield(StepOutcome {
                            kind: YieldKind::Returned {
                                has_value: false,
                                int: 0,
                            },
                            executed,
                            console_seq: self.next_seq,
                        }));
                    }
                    StepEffect::Quit { restart, force } => {
                        // W27-L5：QUIT 家族与 BEGIN 同走「清帧 + Returned」出口，退出载荷落
                        // quit_request 由 session/FFI 消费（Kotlin ExecResult.Quit → StmtOutcome.Stop）。
                        stmts += 1;
                        self.quit_request =
                            Some(crate::system_statements::QuitRequest { restart, force });
                        self.release_frames();
                        self.frames.clear();
                        self.phase = Phase::Returned;
                        flush_stmts!();
                        let executed = budget_start - budget + 1;
                        return Ok(ExtendedYield::Yield(StepOutcome {
                            kind: YieldKind::Returned {
                                has_value: false,
                                int: 0,
                            },
                            executed,
                            console_seq: self.next_seq,
                        }));
                    }
                    StepEffect::LoadData => {
                        // Process.cs:1860-1861：LoadFrom 成功后 ClearFunctionList() +
                        // SystemState=LoadData_DataLoaded。清函数栈与待处理 BEGIN，交还宿主
                        // 由 BeginFlow 推进 SYSTEM_LOADEND → EVENTLOAD → SHOW_SHOP。
                        stmts += 1;
                        self.begin_request = None;
                        self.load_data_request = true;
                        self.release_frames();
                        self.frames.clear();
                        self.phase = Phase::Returned;
                        flush_stmts!();
                        let executed = budget_start - budget + 1;
                        return Ok(ExtendedYield::Yield(StepOutcome {
                            kind: YieldKind::Returned {
                                has_value: false,
                                int: 0,
                            },
                            executed,
                            console_seq: self.next_seq,
                        }));
                    }
                },
                Err(e) => {
                    // M3d：表达式内用户函数调用被 abort 置位时，子循环以 `Aborted` 返回；
                    // 状态已是 Aborted（帧保留），这里不能走 fail 把它改写成 Failed。
                    flush_stmts!();
                    if matches!(e, ErbError::Aborted) && self.phase == Phase::Aborted {
                        return Ok(ExtendedYield::Yield(StepOutcome {
                            kind: YieldKind::Aborted,
                            executed: budget_start - budget,
                            console_seq: self.next_seq,
                        }));
                    }
                    return self.fail(e);
                }
            }
        }
    }

    /// 统计快照（OP_STATS / FFI）。
    pub fn stats(&self) -> ExecStats {
        let snap = self.budget.snapshot();
        let mut live_ids: HashSet<usize> = HashSet::new();
        let mut live_bytes: u64 = 0;
        let mut live_count: u64 = 0;
        let mut add = |s: &ErbStr| {
            if s.is_empty() {
                return;
            }
            if live_ids.insert(s.ptr_id()) {
                live_bytes += s.buf_bytes();
                live_count += 1;
            }
        };
        for s in self
            .locals_str
            .iter()
            .filter_map(|s| s.as_ref())
            .chain(self.args_str.iter())
            .chain(self.globals_str.iter())
        {
            add(s);
        }
        for c in self.console.iter() {
            if c.kind == PrintKind::Text {
                add(&c.text);
            }
        }
        add(&self.console_font);
        let variables_bytes = 8u64
            * (self.globals_int.len()
                + self.globals_str.len()
                + self.globals_real.len()
                + self.locals_int.len()
                + self.locals_str.len()
                + self.locals_float.len()
                + self.args_int.len()
                + self.args_str.len()) as u64;
        let console_bytes = self.console.retained_logical_bytes();
        ExecStats {
            calls: self.counters.calls,
            returns: self.counters.returns,
            callforms: self.counters.callforms,
            prints: self.counters.prints,
            statements: self.counters.statements,
            errors: self.counters.errors,
            aborts: self.counters.aborts,
            heap_used: snap.live,
            heap_peak: snap.peak,
            alloc_count: snap.alloc_count,
            heap_soft_limit: snap.limit,
            class_committed: snap.class_live,
            mapped_program_bytes: self.image.mapped_bytes(),
            program_strings_bytes: self.image.strings_bytes(),
            block_window_bytes: self.image.block_window_bytes(),
            block_blocks: self.image.block_blocks(),
            variables_bytes,
            strings_live_bytes: live_bytes,
            strings_live_count: live_count,
            console_bytes,
            module_bytes: 0,
            poisoned: self.poisoned,
            poison_class: self.poison_class,
            max_depth: self.counters.max_depth,
            extra_args_ignored: self.counters.extra_args_ignored,
        }
    }
}
