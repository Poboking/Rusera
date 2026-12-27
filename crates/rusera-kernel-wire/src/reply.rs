//! M0 回复载荷（`Reply`）与 `StepReport` / `ConsoleDelta`。
//!
//! 回复信封 `status == STATUS_OK` 时，`reply_tag` 与 `reply` 的对应关系（全部小端）：
//!
//! | tag | 名称 | 载荷 |
//! |---|---|---|
//! | 0 | `REPLY_EMPTY` | 空（0 字节） |
//! | 1 | `REPLY_LOAD` | `LoadReply { program_id: u64 }`（8 字节） |
//! | 2 | `REPLY_STEP` | `StepReport`（固定 26 字节） |
//! | 3 | `REPLY_CONSOLE` | `ConsoleDelta`（见下） |
//! | 4 | `REPLY_STATS` | `KernelStats`（固定 170 字节，见 `stats` 模块） |
//! | 5 | `REPLY_SESSION_STATE` | `SessionStateReply`（固定 37 字节） |
//! | 6 | `REPLY_SNAPSHOT_BLOB` | `SnapshotBlob`（`u32 len` + 快照字节） |
//! | 7 | `REPLY_DISPLAY` | [`SessionDisplayReply`]（交互显示快照） |
//! | 8 | `REPLY_SETTINGS` | `SettingsBlob`（`u32 len` + 设置面 blob，布局归 `rusera-vm-config::settings_wire`） |
//!
//! `StepReport` 字节序：
//! ```text
//! [0]    yield_kind u8   （1 Returned / 2 BudgetExhausted / 3 Aborted；0 保留，解码拒收）
//! [1]    value_kind u8   （0 None / 1 Int）
//! [2..10) int i64
//! [10..18) executed u64
//! [18..26) console_seq u64
//! ```
//! `ConsoleDelta` 字节序：
//! ```text
//! seq_base u64
//! chunks_count u32
//! chunks_count × { seq: u64, kind: u8 (0 Text / 1 Newline), text: Text,
//!                  fore: u32, back: u32,
//!                  text_bg_present: u8 [rgb: i64, opacity: i64],
//!                  font_style: i32, font_face: Text, alignment: i32 }
//! ```
//!
//! 未知 `reply_tag` / `yield_kind` / `value_kind` / chunk `kind` 一律
//! [`WireError::InvalidTag`]；`reply_tag=0` 的「忽略未知」语义只作用于事件与请求 op 的无关面。

use crate::cmd::Text;
use crate::codec::{put_seq_len, put_text, Reader, WireOut};
use crate::display::SessionDisplayReply;
use crate::envelope::ReplyEnvelope;
use crate::error::WireError;
use crate::stats::KernelStats;
use crate::{
    REPLY_CONSOLE, REPLY_DISPLAY, REPLY_EMPTY, REPLY_LOAD, REPLY_SESSION_STATE, REPLY_SETTINGS,
    REPLY_SNAPSHOT_BLOB, REPLY_STATS, REPLY_STEP,
};

/// `StepReport.yield_kind`：0 保留。
pub const YIELD_RESERVED: u8 = 0;
/// `StepReport.yield_kind`：1 `Returned`。
pub const YIELD_RETURNED: u8 = 1;
/// `StepReport.yield_kind`：2 `BudgetExhausted`。
pub const YIELD_BUDGET_EXHAUSTED: u8 = 2;
/// `StepReport.yield_kind`：3 `Aborted`。
pub const YIELD_ABORTED: u8 = 3;

/// `StepReport.value_kind`：0 无返回值。
pub const VALUE_NONE: u8 = 0;
/// `StepReport.value_kind`：1 整数返回值（`int` 字段有效）。
pub const VALUE_INT: u8 = 1;

/// `ConsoleDelta` 块类型：0 文本块。
pub const PRINT_KIND_TEXT: u8 = 0;
/// `ConsoleDelta` 块类型：1 换行。
pub const PRINT_KIND_NEWLINE: u8 = 1;

/// `StepReport` 的 wire 固定长度（字节）。
pub const STEP_REPORT_WIRE_LEN: usize = 26;

/// `StepOutcome` 的让步种类（wire 值 1..=3）。
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum YieldKind {
    /// 1：函数返回（值有无由 `value_kind` 表示）。
    Returned = 1,
    /// 2：预算耗尽，可继续 `OP_STEP`。
    BudgetExhausted = 2,
    /// 3：被 abort 标志终止。
    Aborted = 3,
}

impl YieldKind {
    /// 从 wire 值解码；0（保留）与其它值报 [`WireError::InvalidTag`]。
    pub fn from_u8(v: u8) -> Result<Self, WireError> {
        match v {
            YIELD_RETURNED => Ok(YieldKind::Returned),
            YIELD_BUDGET_EXHAUSTED => Ok(YieldKind::BudgetExhausted),
            YIELD_ABORTED => Ok(YieldKind::Aborted),
            other => Err(WireError::InvalidTag {
                field: "StepReport.yield_kind",
                value: other as u32,
            }),
        }
    }

    /// wire 值。
    pub fn to_u8(self) -> u8 {
        self as u8
    }
}

/// `StepReport` 的返回值种类（wire 值 0/1）。
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ValueKind {
    /// 0：无返回值。
    None = 0,
    /// 1：整数返回值（`int` 有效）。
    Int = 1,
}

impl ValueKind {
    /// 从 wire 值解码；未知值报 [`WireError::InvalidTag`]。
    pub fn from_u8(v: u8) -> Result<Self, WireError> {
        match v {
            VALUE_NONE => Ok(ValueKind::None),
            VALUE_INT => Ok(ValueKind::Int),
            other => Err(WireError::InvalidTag {
                field: "StepReport.value_kind",
                value: other as u32,
            }),
        }
    }

    /// wire 值。
    pub fn to_u8(self) -> u8 {
        self as u8
    }
}

/// `ConsoleDelta.chunks[].kind`（wire 值 0/1；M0 仅文本/换行）。
///
/// 权威取值复用零依赖 `rusera-vm-types::ConsoleChunkKind`；本类型只做透明线边界包装，
/// 保留原有 inherent `from_u8/to_u8` API，并把 2/3 等端口扩展值挡在 `InvalidTag`。
#[repr(transparent)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PrintKind(rusera_vm_types::ConsoleChunkKind);

impl PrintKind {
    /// 0：文本块（`text` 有效）。
    #[allow(non_upper_case_globals)]
    pub const Text: Self = Self(rusera_vm_types::ConsoleChunkKind::Text);
    /// 1：换行（`text` 约定为空）。
    #[allow(non_upper_case_globals)]
    pub const Newline: Self = Self(rusera_vm_types::ConsoleChunkKind::Newline);

    /// 从共享块流类型转换（仅 Text/Newline 两种值，天然合法）。
    pub const fn from_chunk(kind: rusera_vm_types::ConsoleChunkKind) -> Self {
        Self(kind)
    }

    /// 还原为共享块流类型。
    pub const fn as_chunk(self) -> rusera_vm_types::ConsoleChunkKind {
        self.0
    }

    /// 从 wire 值解码；未知值报 [`WireError::InvalidTag`]。
    pub fn from_u8(v: u8) -> Result<Self, WireError> {
        match v {
            PRINT_KIND_TEXT => Ok(Self::Text),
            PRINT_KIND_NEWLINE => Ok(Self::Newline),
            other => Err(WireError::InvalidTag {
                field: "ConsoleChunk.kind",
                value: other as u32,
            }),
        }
    }

    /// wire 值。
    pub const fn to_u8(self) -> u8 {
        self.0.as_u8()
    }
}

impl From<rusera_vm_types::ConsoleChunkKind> for PrintKind {
    fn from(kind: rusera_vm_types::ConsoleChunkKind) -> Self {
        Self::from_chunk(kind)
    }
}

impl From<PrintKind> for rusera_vm_types::ConsoleChunkKind {
    fn from(kind: PrintKind) -> Self {
        kind.as_chunk()
    }
}

/// `REPLY_LOAD` 载荷：`{ program_id: u64 }`。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct LoadReply {
    /// 本次装载得到的程序 id。
    pub program_id: u64,
}

impl LoadReply {
    /// 编码载荷到 `out`。
    pub fn encode_into<O: WireOut + ?Sized>(&self, out: &mut O) {
        out.put_u64(self.program_id);
    }

    /// 编码成载荷字节（恒为 8 字节；纯定长 `u64` 写入，没有长度/标签校验，不会失败，
    /// 故直接返回 `Vec<u8>`）。
    pub fn encode(&self) -> Vec<u8> {
        self.program_id.to_le_bytes().to_vec()
    }

    /// 解码载荷（固定 8 字节）。
    pub fn decode(buf: &[u8]) -> Result<Self, WireError> {
        let mut r = Reader::new(buf);
        let program_id = r.read_u64()?;
        r.finish()?;
        Ok(Self { program_id })
    }
}

/// `REPLY_STEP` 载荷（`Call` 的 `StepReport`，固定 26 字节）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StepReport {
    /// 让步种类。
    pub yield_kind: YieldKind,
    /// 返回值种类。
    pub value_kind: ValueKind,
    /// 整数值（`value_kind == Int` 时有效）。
    pub int: i64,
    /// 本次 call 累计执行的语句数。
    pub executed: u64,
    /// 当前控制台序号（`console_seq`）。
    pub console_seq: u64,
}

impl StepReport {
    /// `Returned`：`has_value` 决定 `value_kind`，`int` 原样写入（无返回值时通常 0）。
    pub fn returned(has_value: bool, int: i64, executed: u64, console_seq: u64) -> Self {
        Self {
            yield_kind: YieldKind::Returned,
            value_kind: if has_value {
                ValueKind::Int
            } else {
                ValueKind::None
            },
            int,
            executed,
            console_seq,
        }
    }

    /// `BudgetExhausted`：无返回值。
    pub fn budget_exhausted(executed: u64, console_seq: u64) -> Self {
        Self {
            yield_kind: YieldKind::BudgetExhausted,
            value_kind: ValueKind::None,
            int: 0,
            executed,
            console_seq,
        }
    }

    /// `Aborted`：无返回值。
    pub fn aborted(executed: u64, console_seq: u64) -> Self {
        Self {
            yield_kind: YieldKind::Aborted,
            value_kind: ValueKind::None,
            int: 0,
            executed,
            console_seq,
        }
    }

    /// 编码到 `out`（固定 26 字节）。
    pub fn encode_into<O: WireOut + ?Sized>(&self, out: &mut O) {
        out.put_u8(self.yield_kind.to_u8());
        out.put_u8(self.value_kind.to_u8());
        out.put_i64(self.int);
        out.put_u64(self.executed);
        out.put_u64(self.console_seq);
    }

    /// 编码成连续字节（恒为 [`STEP_REPORT_WIRE_LEN`] = 26 字节；全部字段定长且枚举值由类型保证，
    /// 无长度前缀/运行期标签校验，不会失败，故直接返回 `Vec<u8>`）。
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(STEP_REPORT_WIRE_LEN);
        self.encode_into(&mut out);
        out
    }

    /// 解码（固定 26 字节；不合法 tag / 截断 / 多余字节均有对应 [`WireError`]）。
    ///
    /// 先判长度再校验 tag：截断的字节串一律报 [`WireError::Truncated`]，
    /// 不会因为在截断处恰好缺省为 0 的 tag 字节而变成 [`WireError::InvalidTag`]。
    pub fn decode(buf: &[u8]) -> Result<Self, WireError> {
        if buf.len() < STEP_REPORT_WIRE_LEN {
            return Err(WireError::Truncated {
                at: buf.len(),
                need: STEP_REPORT_WIRE_LEN - buf.len(),
                have: 0,
            });
        }
        let mut r = Reader::new(buf);
        let yield_kind = YieldKind::from_u8(r.read_u8()?)?;
        let value_kind = ValueKind::from_u8(r.read_u8()?)?;
        let int = r.read_i64()?;
        let executed = r.read_u64()?;
        let console_seq = r.read_u64()?;
        r.finish()?;
        Ok(Self {
            yield_kind,
            value_kind,
            int,
            executed,
            console_seq,
        })
    }
}

/// `ConsoleDelta.chunks[]`：`{ seq: u64, kind: PrintKind, text: Text, fore: u32, back: u32,
/// text_bg: Option<(rgb: i64, opacity: i64)>, font_style: i32, font_face: Text }`。
/// `fore`/`back` = 该块颜色 delta；`0` = 未设（沿用默认/上一快照），已设为不透明 ARGB。
/// `text_bg`/`font_style`/`font_face` 为 W15-A 起的逐块样式快照（`text_bg` 带 presence 字节，
/// `font_style` 位掩码 1/2/4/8 = 粗体/斜体/删除线/下划线，`font_face` 空串=宿主默认字体）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConsoleChunk {
    /// 该块的控制台序号。
    pub seq: u64,
    /// 块类型（文本/换行）。
    pub kind: PrintKind,
    /// 文本（UTF-16 单元；`Text`，含孤立代理原样保存）。
    pub text: Text,
    /// 前景色 ARGB；`0` = 未设。
    pub fore: u32,
    /// 背景色 ARGB；`0` = 未设。
    pub back: u32,
    /// 正文衬底 `(rgb, opacity 百分比)`；`None` = 未启用。
    pub text_bg: Option<(i64, i64)>,
    /// 字体样式位掩码（1 粗体 / 2 斜体 / 4 删除线 / 8 下划线）。
    pub font_style: i32,
    /// 字体名（UTF-16；空串=宿主默认字体）。
    pub font_face: Text,
    /// 行对齐快照（0=左 / 1=中 / 2=右）；缺省 0 保持旧行为。
    pub alignment: i32,
}

/// 单个块的最小 wire 长度：`seq(8) + kind(1) + text 长度前缀(4) + fore(4) + back(4)
/// + text_bg flag(1) + rgb(8) + opacity(8) + font_style(4) + font_face 长度前缀(4) + alignment(4)`。
const CONSOLE_CHUNK_MIN_WIRE: usize = 50;

/// `REPLY_CONSOLE` 载荷：`{ seq_base: u64, chunks: Vec<ConsoleChunk> }`。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ConsoleDelta {
    /// 本次 delta 的起始序号（`since_seq` 语义的基线）。
    pub seq_base: u64,
    /// 自 `since_seq` 起的输出块（文本 + 换行）。
    pub chunks: Vec<ConsoleChunk>,
}

impl ConsoleDelta {
    /// 编码到 `out`。
    pub fn encode_into<O: WireOut + ?Sized>(&self, out: &mut O) -> Result<(), WireError> {
        out.put_u64(self.seq_base);
        put_seq_len(out, self.chunks.len(), "ConsoleDelta.chunks")?;
        for chunk in &self.chunks {
            out.put_u64(chunk.seq);
            out.put_u8(chunk.kind.to_u8());
            put_text(out, &chunk.text)?;
            out.put_u32(chunk.fore);
            out.put_u32(chunk.back);
            match chunk.text_bg {
                Some((rgb, opacity)) => {
                    out.put_u8(1);
                    out.put_i64(rgb);
                    out.put_i64(opacity);
                }
                None => {
                    // ABI 1.0 冻结布局：`text_bg=None` 仍写 flag(1)+rgb(8)+opacity(8) 共 17 字节，
                    // 解码端无条件读取这 17 字节；这里是显式写缺省编码而非静默丢掉字段。
                    // 若改为只写 1 字节标志，必须同步 ABI minor/Kotlin 解码器。
                    out.put_u8(0);
                    out.put_i64(0);
                    out.put_i64(0);
                }
            }
            out.put_i32(chunk.font_style);
            put_text(out, &chunk.font_face)?;
            out.put_i32(chunk.alignment);
        }
        Ok(())
    }

    /// 编码成连续字节。
    pub fn encode(&self) -> Result<Vec<u8>, WireError> {
        let mut out = Vec::new();
        self.encode_into(&mut out)?;
        Ok(out)
    }

    /// 解码；恶意 `chunks_count` 的预分配按「剩余字节 / `CONSOLE_CHUNK_MIN_WIRE`」夹住，不按 count 直接开 Vec。
    pub fn decode(buf: &[u8]) -> Result<Self, WireError> {
        let mut r = Reader::new(buf);
        let seq_base = r.read_u64()?;
        let count = r.read_u32()?;
        let cap = (count as usize).min(r.remaining() / CONSOLE_CHUNK_MIN_WIRE);
        let mut chunks = Vec::with_capacity(cap);
        for _ in 0..count {
            let seq = r.read_u64()?;
            let kind = PrintKind::from_u8(r.read_u8()?)?;
            let text = r.read_text_vec()?;
            let fore = r.read_u32()?;
            let back = r.read_u32()?;
            let text_bg_flag = r.read_u8()?;
            let text_bg_rgb = r.read_i64()?;
            let text_bg_opacity = r.read_i64()?;
            let text_bg = match text_bg_flag {
                0 => None,
                1 => Some((text_bg_rgb, text_bg_opacity)),
                other => {
                    return Err(WireError::InvalidTag {
                        field: "ConsoleChunk.text_bg",
                        value: other as u32,
                    })
                }
            };
            let font_style = r.read_i32()?;
            let font_face = r.read_text_vec()?;
            let alignment = r.read_i32()?;
            chunks.push(ConsoleChunk {
                seq,
                kind,
                text,
                fore,
                back,
                text_bg,
                font_style,
                font_face,
                alignment,
            });
        }
        r.finish()?;
        Ok(Self { seq_base, chunks })
    }
}

/// `REPLY_SESSION_STATE` 固定长度：state(1)+wait(1)+yield(1)+executed(8)+console_seq(8)+
/// finished_value(8)+has_value(1)+budget_exhausted(1)+wait_gen(8) = 37 字节。
pub const SESSION_STATE_WIRE_LEN: usize = 37;

/// 会话生命周期/步进/输入回复（`OP_SESSION_LOAD` / `OP_SESSION_TICK` / `OP_SESSION_INPUT`）。
///
/// 状态/等待枚举为 wire 自有小整数（不依赖 `rusera-vm-session`，保持 wire 零业务依赖）：
/// `state`：0 Title / 1 Initialize / 2 Running / 3 WaitInput / 4 Finished / 5 Fault；
/// `wait_kind`：0 无 / 1 Input / 2 Time / 3 OpeningMenu；
/// `yield_kind` 复用 [`YieldKind`] 数值（0 无让步 / 1 Returned / 2 BudgetExhausted / 3 Aborted）。
/// 会话轨宿主中止由 `TickReport.aborted` 映射为 3，同时 drain 仍会携带 `SessionEventWire::Aborted`。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SessionStateReply {
    /// 会话状态（0..=5，见类型文档）。
    pub state: u8,
    /// 等待种类（0 无 / 1 Input / 2 Time / 3 OpeningMenu）。
    pub wait_kind: u8,
    /// 让步种类（0 无 / 1 Returned / 2 Budget / 3 Aborted）。
    pub yield_kind: u8,
    /// 会话累计执行语句数（`Session::total_executed`，不是单次 tick 的增量）。
    pub executed: u64,
    /// 会话控制台游标（已读 seq）。
    pub console_seq: u64,
    /// 最近返回值（`has_value == 1` 时有效）。
    pub finished_value: i64,
    /// 是否有返回值（0/1）。
    pub has_value: u8,
    /// 本次 tick 是否预算耗尽（0/1）。
    pub budget_exhausted: u8,
    /// 单调等待世代（每次进入/离开等待递增；宿主据此区分背靠背同形态等待）。
    pub wait_gen: u64,
}

impl SessionStateReply {
    /// 编码载荷到 `out`（固定 37 字节）。
    pub fn encode_into<O: WireOut + ?Sized>(&self, out: &mut O) {
        out.put_u8(self.state);
        out.put_u8(self.wait_kind);
        out.put_u8(self.yield_kind);
        out.put_u64(self.executed);
        out.put_u64(self.console_seq);
        out.put_i64(self.finished_value);
        out.put_u8(self.has_value);
        out.put_u8(self.budget_exhausted);
        out.put_u64(self.wait_gen);
    }

    /// 编码成载荷字节（恒为 [`SESSION_STATE_WIRE_LEN`] = 37 字节；所有字段为定长标量，
    /// 不做标签合法性校验且无长度前缀，不会失败，故直接返回 `Vec<u8>`）。
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(SESSION_STATE_WIRE_LEN);
        self.encode_into(&mut out);
        out
    }

    /// 解码载荷（固定 37 字节）。
    pub fn decode(buf: &[u8]) -> Result<Self, WireError> {
        let mut r = Reader::new(buf);
        let state = r.read_u8()?;
        let wait_kind = r.read_u8()?;
        let yield_kind = r.read_u8()?;
        let executed = r.read_u64()?;
        let console_seq = r.read_u64()?;
        let finished_value = r.read_i64()?;
        let has_value = r.read_u8()?;
        let budget_exhausted = r.read_u8()?;
        let wait_gen = r.read_u64()?;
        r.finish()?;
        Ok(Self {
            state,
            wait_kind,
            yield_kind,
            executed,
            console_seq,
            finished_value,
            has_value,
            budget_exhausted,
            wait_gen,
        })
    }
}

/// `REPLY_SNAPSHOT_BLOB`（6）载荷：`{ bytes: Blob }`（`u32 len` + 原始快照字节）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotBlob {
    /// 会话快照原始字节（`Session::export_snapshot` 产出）。
    pub bytes: Vec<u8>,
}

impl SnapshotBlob {
    /// 编码载荷到 `out`（blob 长度前缀 + 字节）。
    pub fn encode_into<O: WireOut + ?Sized>(&self, out: &mut O) -> Result<(), WireError> {
        out.put_blob(&self.bytes)
    }

    /// 编码成载荷字节。
    pub fn encode(&self) -> Result<Vec<u8>, WireError> {
        let mut out = Vec::new();
        self.encode_into(&mut out)?;
        Ok(out)
    }

    /// 解码载荷（blob 长度前缀 + 字节；拒绝多余字节）。
    pub fn decode(buf: &[u8]) -> Result<Self, WireError> {
        let mut r = Reader::new(buf);
        let bytes = r.read_blob()?.to_vec();
        r.finish()?;
        Ok(Self { bytes })
    }
}

/// `REPLY_SETTINGS`（8）载荷：`{ bytes: Blob }` —— 设置面板五个 op（25..29）共用一个回复标签。
///
/// 载荷内部字节由 `rusera-vm-config::settings_wire` 定义（按 op 分派：快照 / 写回结果 / 重置计数 /
/// 写盘结果 / 回滚计数），wire 层只搬 blob，不认识业务字段。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettingsBlob {
    /// 设置面 blob 字节（`settings_wire::encode_*` 产出）。
    pub bytes: Vec<u8>,
}

impl SettingsBlob {
    /// 编码载荷到 `out`（blob 长度前缀 + 字节）。
    pub fn encode_into<O: WireOut + ?Sized>(&self, out: &mut O) -> Result<(), WireError> {
        out.put_blob(&self.bytes)
    }

    /// 编码成载荷字节。
    pub fn encode(&self) -> Result<Vec<u8>, WireError> {
        let mut out = Vec::new();
        self.encode_into(&mut out)?;
        Ok(out)
    }

    /// 解码载荷（blob 长度前缀 + 字节；拒绝多余字节）。
    pub fn decode(buf: &[u8]) -> Result<Self, WireError> {
        let mut r = Reader::new(buf);
        let bytes = r.read_blob()?.to_vec();
        r.finish()?;
        Ok(Self { bytes })
    }
}

/// 回复载荷的强类型视图（tag 与载荷一一对应）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reply {
    /// `REPLY_EMPTY`（0）：空载荷。
    Empty,
    /// `REPLY_LOAD`（1）。
    Load(LoadReply),
    /// `REPLY_STEP`（2）。
    Step(StepReport),
    /// `REPLY_CONSOLE`（3）。
    Console(ConsoleDelta),
    /// `REPLY_STATS`（4）。
    Stats(KernelStats),
    /// `REPLY_SESSION_STATE`（5）。
    SessionState(SessionStateReply),
    /// `REPLY_SNAPSHOT_BLOB`（6）。
    SnapshotBlob(SnapshotBlob),
    /// `REPLY_DISPLAY`（7）：交互显示快照。
    Display(SessionDisplayReply),
    /// `REPLY_SETTINGS`（8）：设置面 blob（op 25..29 共用）。
    Settings(SettingsBlob),
}

impl Reply {
    /// 该回复对应的 `reply_tag`。
    pub fn tag(&self) -> u32 {
        match self {
            Reply::Empty => REPLY_EMPTY,
            Reply::Load(_) => REPLY_LOAD,
            Reply::Step(_) => REPLY_STEP,
            Reply::Console(_) => REPLY_CONSOLE,
            Reply::Stats(_) => REPLY_STATS,
            Reply::SessionState(_) => REPLY_SESSION_STATE,
            Reply::SnapshotBlob(_) => REPLY_SNAPSHOT_BLOB,
            Reply::Display(_) => REPLY_DISPLAY,
            Reply::Settings(_) => REPLY_SETTINGS,
        }
    }

    /// 编码回复载荷到 `out`。
    pub fn encode_payload_into<O: WireOut + ?Sized>(&self, out: &mut O) -> Result<(), WireError> {
        match self {
            Reply::Empty => Ok(()),
            Reply::Load(v) => {
                v.encode_into(out);
                Ok(())
            }
            Reply::Step(v) => {
                v.encode_into(out);
                Ok(())
            }
            Reply::Console(v) => v.encode_into(out),
            Reply::Stats(v) => {
                v.encode_into(out);
                Ok(())
            }
            Reply::SessionState(v) => {
                v.encode_into(out);
                Ok(())
            }
            Reply::SnapshotBlob(v) => v.encode_into(out),
            Reply::Display(v) => v.encode_into(out),
            Reply::Settings(v) => v.encode_into(out),
        }
    }

    /// 编码成载荷字节。
    pub fn encode_payload(&self) -> Result<Vec<u8>, WireError> {
        let mut out = Vec::new();
        self.encode_payload_into(&mut out)?;
        Ok(out)
    }

    /// 按 `reply_tag` 解码载荷；未知 tag → [`WireError::InvalidTag`]。
    pub fn decode(tag: u32, payload: &[u8]) -> Result<Self, WireError> {
        match tag {
            REPLY_EMPTY => {
                Reader::new(payload).finish()?;
                Ok(Reply::Empty)
            }
            REPLY_LOAD => Ok(Reply::Load(LoadReply::decode(payload)?)),
            REPLY_STEP => Ok(Reply::Step(StepReport::decode(payload)?)),
            REPLY_CONSOLE => Ok(Reply::Console(ConsoleDelta::decode(payload)?)),
            REPLY_STATS => Ok(Reply::Stats(KernelStats::decode(payload)?)),
            REPLY_SESSION_STATE => Ok(Reply::SessionState(SessionStateReply::decode(payload)?)),
            REPLY_SNAPSHOT_BLOB => Ok(Reply::SnapshotBlob(SnapshotBlob::decode(payload)?)),
            REPLY_DISPLAY => Ok(Reply::Display(SessionDisplayReply::decode(payload)?)),
            REPLY_SETTINGS => Ok(Reply::Settings(SettingsBlob::decode(payload)?)),
            other => Err(WireError::InvalidTag {
                field: "reply_tag",
                value: other,
            }),
        }
    }

    /// 包成成功回复信封（`status=OK`、无事件）。
    pub fn envelope(&self) -> Result<ReplyEnvelope, WireError> {
        Ok(ReplyEnvelope::ok(self.tag(), self.encode_payload()?))
    }
}

/// `op` 对应的成功回复 `reply_tag`；未知 op 给 `None`。
pub fn reply_tag_for_op(op: u32) -> Option<u32> {
    crate::cmd::reply_tag_for_op(op)
}

/// `reply_tag` 的稳定名字（诊断用）；未知 tag 给 `"REPLY_UNKNOWN"`。
pub fn reply_tag_name(tag: u32) -> &'static str {
    match tag {
        REPLY_EMPTY => "REPLY_EMPTY",
        REPLY_LOAD => "REPLY_LOAD",
        REPLY_STEP => "REPLY_STEP",
        REPLY_CONSOLE => "REPLY_CONSOLE",
        REPLY_STATS => "REPLY_STATS",
        REPLY_SESSION_STATE => "REPLY_SESSION_STATE",
        REPLY_SNAPSHOT_BLOB => "REPLY_SNAPSHOT_BLOB",
        REPLY_DISPLAY => "REPLY_DISPLAY",
        REPLY_SETTINGS => "REPLY_SETTINGS",
        _ => "REPLY_UNKNOWN",
    }
}

#[cfg(test)]
mod pod_print_kind_wire_tests {
    use super::PrintKind;
    use crate::WireError;

    #[test]
    fn wire_print_kind_accepts_only_zero_and_one() {
        assert_eq!(PrintKind::from_u8(0).map(PrintKind::to_u8), Ok(0));
        assert_eq!(PrintKind::from_u8(1).map(PrintKind::to_u8), Ok(1));
        for value in [2u8, 3, 255] {
            match PrintKind::from_u8(value) {
                Err(WireError::InvalidTag { field, value: v }) => {
                    assert_eq!(field, "ConsoleChunk.kind");
                    assert_eq!(v, u32::from(value));
                }
                other => panic!("wire value {value} must stay invalid, got {other:?}"),
            }
        }
    }
}
