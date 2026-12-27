//! 会话状态事件（信封 `ev_tag = 2`）的稳定线载荷 DTO。
//!
//! wire 零业务依赖：本模块只定义线格式，不引用 `rusera-vm-session` / `rusera-vm-exec`；
//! ffi 层（`rusera-kernel-ffi`）负责把 `SessionEvent` / `WaitSpec` 映射到本模块 DTO。
//!
//! 信封事件 tag：
//! - [`EVENT_TAG_CONSOLE`] = 1：会话控制台增量帧（payload = [`crate::ConsoleDelta`] 编码）；
//! - [`EVENT_TAG_SESSION`] = 2：会话状态事件（payload = [`SessionEventWire`] 编码）。
//!
//! 编码（小端、自描述）：首字节 `kind:u8` + 变体字段；字符串为 [`crate::Text`]
//! （`u32 units_len` + UTF-16LE 代码元），可选值以 `present:u8` 前缀。`kind = 15` 为
//! `InputConsumed`（宿主输入被会话消费的回流，载荷 [`SessionInputWire`] 含 Vm 富事件）；
//! 解码遇到未知 `kind` 回 [`WireError::InvalidTag`]，不静默吞掉。

use crate::codec::{put_seq_len, put_text, Reader, WireOut};
use crate::error::WireError;

/// 事件 tag：会话控制台增量帧（payload = `ConsoleDelta` 编码字节）。
pub const EVENT_TAG_CONSOLE: u32 = 1;
/// 事件 tag：会话状态事件（payload = [`SessionEventWire`] 编码字节）。
pub const EVENT_TAG_SESSION: u32 = 2;

/// `SessionEventWire` 变体判别：`EntryStarted { entry }`。
pub const SEV_ENTRY_STARTED: u8 = 1;
/// `SessionEventWire` 变体判别：`StateChanged { from, to }`。
pub const SEV_STATE_CHANGED: u8 = 2;
/// `SessionEventWire` 变体判别：`DefaultTitle`。
pub const SEV_DEFAULT_TITLE: u8 = 3;
/// `SessionEventWire` 变体判别：`NewGameSelected`。
pub const SEV_NEW_GAME_SELECTED: u8 = 4;
/// `SessionEventWire` 变体判别：`LoadGameRequested`。
pub const SEV_LOAD_GAME_REQUESTED: u8 = 5;
/// `SessionEventWire` 变体判别：`BudgetExhausted { executed }`。
pub const SEV_BUDGET_EXHAUSTED: u8 = 6;
/// `SessionEventWire` 变体判别：`Finished { has_value, value }`。
pub const SEV_FINISHED: u8 = 7;
/// `SessionEventWire` 变体判别：`Aborted`。
pub const SEV_ABORTED: u8 = 8;
/// `SessionEventWire` 变体判别：`Fault { message }`。
pub const SEV_FAULT: u8 = 9;
/// `SessionEventWire` 变体判别：`InputWait { spec, macro_enabled, prefill }`。
pub const SEV_INPUT_WAIT: u8 = 10;
/// `SessionEventWire` 变体判别：`SlotSaved { slot, bytes, backup_path }`。
pub const SEV_SLOT_SAVED: u8 = 11;
/// `SessionEventWire` 变体判别：`SlotLoaded { slot, unique_code, script_version, applied }`。
pub const SEV_SLOT_LOADED: u8 = 12;
/// `SessionEventWire` 变体判别：`SnapshotSaved { slot, path, bytes }`。
pub const SEV_SNAPSHOT_SAVED: u8 = 13;
/// `SessionEventWire` 变体判别：`SnapshotRestored { slot, state, wait, rng/config flags }`。
pub const SEV_SNAPSHOT_RESTORED: u8 = 14;
/// `SessionEventWire` 变体判别：`InputConsumed { input }`（宿主输入已被会话消费）。
pub const SEV_INPUT_CONSUMED: u8 = 15;
/// `SessionEventWire` 变体判别：`FaultV2 { fault }`（结构化错误载荷 [`FaultWire`]）。
///
/// 过渡期双写：Rust 侧进入 Fault 时既发旧 `Fault { message }`（`SEV_FAULT`）也发本变体；
/// Kotlin 优先读本变体、读不到再回落旧事件。RA-2 收口后删旧事件。
pub const SEV_FAULT_V2: u8 = 16;

/// `FaultWire.code`：未知 / 未归类（`OTHER`）。
pub const FAULT_CODE_OTHER: u16 = 0;
/// `FaultWire.code`：整数除零。
pub const FAULT_CODE_DIV_ZERO: u16 = 1;
/// `FaultWire.code`：整数取模除零。
pub const FAULT_CODE_MOD_ZERO: u16 = 2;
/// `FaultWire.code`：数组下标越界。
pub const FAULT_CODE_ARRAY_INDEX: u16 = 3;
/// `FaultWire.code`：未定义函数 / 调用目标不存在。
pub const FAULT_CODE_UNDEF_FUNC: u16 = 4;
/// `FaultWire.code`：类型不匹配（int/str/real 域错配）。
pub const FAULT_CODE_TYPE_MISMATCH: u16 = 5;
/// `FaultWire.code`：调用栈溢出。
pub const FAULT_CODE_STACK_OVERFLOW: u16 = 6;
/// `FaultWire.code`：单拍指令/步数超限。
pub const FAULT_CODE_STEP_LIMIT: u16 = 7;
/// `FaultWire.code`：ASSERT 失败。
pub const FAULT_CODE_ASSERT: u16 = 8;
/// `FaultWire.code`：IO 失败。
pub const FAULT_CODE_IO: u16 = 9;
/// `FaultWire.code`：内存不足。
pub const FAULT_CODE_OOM: u16 = 10;
/// `FaultWire.code`：其它脚本错误。
pub const FAULT_CODE_SCRIPT_ERROR: u16 = 11;

/// 结构化会话错误（契约 CONTRACT-RUST-ALL §4.1「统一错误模型」）。
///
/// 字段与 Kotlin `CodeEE` 对应：`code` 是唯一分支依据；`message` 只进日志 / 报告 / 去重签名，
/// **禁止**据此分支；`lang_key`/`lang_args` 供上屏渲染（`0` = 无键回落 `message`）；
/// `line` 是内部 0 基行，`display_line` 是唯一 1 基上屏行号（`-1` = 未知）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FaultWire {
    /// 错误类别（`FAULT_CODE_*`）。
    pub code: u16,
    /// i18n 文案键 id（0 = 无键）。
    pub lang_key: u32,
    /// 文案键格式化实参（UTF-16 代码元；个数 = 该键 argCount）。
    pub lang_args: Vec<Vec<u16>>,
    /// zhs 定型串（只给人看；禁止据此分支）。
    pub message: Vec<u16>,
    /// 当前帧 ERB 函数名（UTF-16 代码元）。
    pub func_name: Vec<u16>,
    /// 内部 0 基行（-1 = 未知）。
    pub line: i32,
    /// 对外 1 基行号（唯一上屏出口；-1 = 未知）。
    pub display_line: i32,
    /// 指令下标（-1 = 未知）。
    pub pc: i32,
    /// 源文件显示名（`FuncMeta.position` 冒号前原文，非绝对路径）。
    pub script_file: Vec<u16>,
    /// 算术错误取证：被除数（`None` = 无）。
    pub operand_a: Option<i64>,
    /// 算术错误取证：除数（`None` = 无）。
    pub operand_b: Option<i64>,
    /// 算术错误取证：抛点二元表达式源码形态重建（UTF-16 代码元）。
    pub expr_text: Vec<u16>,
}

impl FaultWire {
    /// 编码（小端；`lang_args` 为 `u32` 个数 + 逐条 Text；`Option<i64>` 以 `u8` present 前缀）。
    pub fn encode_into<O: WireOut + ?Sized>(&self, out: &mut O) -> Result<(), WireError> {
        out.put_u16(self.code);
        out.put_u32(self.lang_key);
        put_seq_len(out, self.lang_args.len(), "FaultWire.lang_args")?;
        for arg in &self.lang_args {
            put_text(out, arg)?;
        }
        put_text(out, &self.message)?;
        put_text(out, &self.func_name)?;
        out.put_i32(self.line);
        out.put_i32(self.display_line);
        out.put_i32(self.pc);
        put_text(out, &self.script_file)?;
        for opt in [self.operand_a, self.operand_b] {
            match opt {
                Some(v) => {
                    out.put_u8(1);
                    out.put_i64(v);
                }
                None => out.put_u8(0),
            }
        }
        put_text(out, &self.expr_text)?;
        Ok(())
    }

    /// 解码；未知 present 字节（非 0/1）按格式失败拒收。
    pub fn decode_from(r: &mut Reader<'_>) -> Result<Self, WireError> {
        let code = r.read_u16()?;
        let lang_key = r.read_u32()?;
        let n_args = r.read_u32()?;
        let mut lang_args = Vec::new();
        for _ in 0..n_args {
            lang_args.push(r.read_text_vec()?);
        }
        let message = r.read_text_vec()?;
        let func_name = r.read_text_vec()?;
        let line = r.read_i32()?;
        let display_line = r.read_i32()?;
        let pc = r.read_i32()?;
        let script_file = r.read_text_vec()?;
        let mut read_opt = || -> Result<Option<i64>, WireError> {
            match r.read_u8()? {
                0 => Ok(None),
                1 => Ok(Some(r.read_i64()?)),
                v => Err(WireError::InvalidTag {
                    field: "FaultWire.operand_present",
                    value: v as u32,
                }),
            }
        };
        let operand_a = read_opt()?;
        let operand_b = read_opt()?;
        let expr_text = r.read_text_vec()?;
        Ok(FaultWire {
            code,
            lang_key,
            lang_args,
            message,
            func_name,
            line,
            display_line,
            pc,
            script_file,
            operand_a,
            operand_b,
            expr_text,
        })
    }
}

/// 等待规格线 DTO（与 `rusera_vm_exec::WaitSpec` 对应；wire 不依赖 exec crate）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WaitSpecWire {
    /// `WAIT` / `WAITANYKEY`：任意确认键/点击。
    AnyKey,
    /// `INPUTS` 文本输入：`max_len`（0=不限）、`timeout_ms`（0=无超时）。
    Text {
        /// 最大字符数（0 = 不限）。
        max_len: u64,
        /// 超时毫秒（0 = 无超时）。
        timeout_ms: u64,
    },
    /// `INPUT` 整数输入闭区间 `min..=max`。
    Number {
        /// 最小值。
        min: i64,
        /// 最大值。
        max: i64,
        /// 超时毫秒（0 = 无超时）。
        timeout_ms: u64,
    },
    /// 通用等键（`TINPUT`/`INPUTMOUSEKEY`）。
    WaitKey,
    /// 按钮点击：只认左键 + 命中区列表。
    Click {
        /// 命中区（id + 半开矩形）。
        regions: Vec<HitRegionWire>,
    },
    /// `TWAIT` EnterKey 形态：任意确认提交即走，超时照走。
    TimedAnyKey {
        /// 超时毫秒。
        timeout_ms: u64,
    },
    /// `TWAIT` Void 形态：仅超时推进。
    Void {
        /// 超时毫秒。
        timeout_ms: u64,
    },
    /// 通用等键限时形态（预留）。
    TimedWaitKey {
        /// 超时毫秒。
        timeout_ms: u64,
    },
    /// `FORCEWAIT` / EnterKey 形态：保留 `stop_mes_skip`（0/1），不再折叠成普通 AnyKey。
    EnterKey {
        /// 是否要求等待提交时同时跳过剩余消息（`stop_mes_skip`）。
        stop_mes_skip: u8,
    },
}

impl WaitSpecWire {
    /// 变体判别字节。
    pub fn kind(&self) -> u8 {
        match self {
            WaitSpecWire::AnyKey => 1,
            WaitSpecWire::Text { .. } => 2,
            WaitSpecWire::Number { .. } => 3,
            WaitSpecWire::WaitKey => 4,
            WaitSpecWire::Click { .. } => 5,
            WaitSpecWire::TimedAnyKey { .. } => 6,
            WaitSpecWire::Void { .. } => 7,
            WaitSpecWire::TimedWaitKey { .. } => 8,
            WaitSpecWire::EnterKey { .. } => 9,
        }
    }

    /// 编码到 `out`（先写自身 kind，再写字段；不含外层事件 kind）。
    pub fn encode_into<O: WireOut + ?Sized>(&self, out: &mut O) -> Result<(), WireError> {
        out.put_u8(self.kind());
        match self {
            WaitSpecWire::AnyKey | WaitSpecWire::WaitKey => {}
            WaitSpecWire::Text {
                max_len,
                timeout_ms,
            } => {
                out.put_u64(*max_len);
                out.put_u64(*timeout_ms);
            }
            WaitSpecWire::Number {
                min,
                max,
                timeout_ms,
            } => {
                out.put_i64(*min);
                out.put_i64(*max);
                out.put_u64(*timeout_ms);
            }
            WaitSpecWire::Click { regions } => {
                put_seq_len(out, regions.len(), "WaitSpecWire.regions")?;
                for r in regions {
                    r.encode_into(out);
                }
            }
            WaitSpecWire::TimedAnyKey { timeout_ms }
            | WaitSpecWire::Void { timeout_ms }
            | WaitSpecWire::TimedWaitKey { timeout_ms } => {
                out.put_u64(*timeout_ms);
            }
            WaitSpecWire::EnterKey { stop_mes_skip } => out.put_u8(*stop_mes_skip),
        }
        Ok(())
    }

    /// 从游标解码一个等待规格（首字节为 spec kind）。
    pub fn decode_from(r: &mut Reader<'_>) -> Result<Self, WireError> {
        let kind = r.read_u8()?;
        let spec = match kind {
            1 => WaitSpecWire::AnyKey,
            2 => WaitSpecWire::Text {
                max_len: r.read_u64()?,
                timeout_ms: r.read_u64()?,
            },
            3 => WaitSpecWire::Number {
                min: r.read_i64()?,
                max: r.read_i64()?,
                timeout_ms: r.read_u64()?,
            },
            4 => WaitSpecWire::WaitKey,
            5 => {
                let n = r.read_u32()? as usize;
                let mut regions = Vec::with_capacity(n.min(64));
                for _ in 0..n {
                    regions.push(HitRegionWire::decode_from(r)?);
                }
                WaitSpecWire::Click { regions }
            }
            6 => WaitSpecWire::TimedAnyKey {
                timeout_ms: r.read_u64()?,
            },
            7 => WaitSpecWire::Void {
                timeout_ms: r.read_u64()?,
            },
            8 => WaitSpecWire::TimedWaitKey {
                timeout_ms: r.read_u64()?,
            },
            9 => WaitSpecWire::EnterKey {
                stop_mes_skip: r.read_u8()?,
            },
            _ => {
                return Err(WireError::InvalidTag {
                    field: "WaitSpecWire.kind",
                    value: kind as u32,
                })
            }
        };
        Ok(spec)
    }
}

/// 点击命中区线 DTO（id + 半开矩形 `[x,x+w) × [y,y+h)`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HitRegionWire {
    /// 命中区 id（点击命中后回传）。
    pub id: u32,
    /// 左上 x（客户端像素）。
    pub x: i32,
    /// 左上 y（客户端像素）。
    pub y: i32,
    /// 宽（像素；非正永不命中）。
    pub w: i32,
    /// 高（像素；非正永不命中）。
    pub h: i32,
}

impl HitRegionWire {
    /// 编码到 `out`（5 个定长标量）。
    pub fn encode_into<O: WireOut + ?Sized>(&self, out: &mut O) {
        out.put_u32(self.id);
        out.put_i32(self.x);
        out.put_i32(self.y);
        out.put_i32(self.w);
        out.put_i32(self.h);
    }

    /// 从游标解码一个命中区。
    pub fn decode_from(r: &mut Reader<'_>) -> Result<Self, WireError> {
        Ok(HitRegionWire {
            id: r.read_u32()?,
            x: r.read_i32()?,
            y: r.read_i32()?,
            w: r.read_i32()?,
            h: r.read_i32()?,
        })
    }
}

/// 会话输入联合线 DTO（对应 `rusera_vm_session::InputEvent`；wire 不依赖 session crate）。
///
/// 外层判别 [`SIW_*`]：文本行 / 菜单选择 / 取消 / 归一富事件。
#[derive(Debug, Clone, PartialEq)]
pub enum SessionInputWire {
    /// 文本/数值行输入（UTF-16 代码元）。
    Line {
        /// 行文本（UTF-16 代码元）。
        text: Vec<u16>,
    },
    /// 菜单/指令选择（`Choice(0)` 新游戏、`Choice(1)` 读档）。
    Choice {
        /// 选择值。
        value: i64,
    },
    /// 取消本次等待（不供给输入，等待点保持）。
    Cancel,
    /// 归一富输入事件（Key/Pointer/Mouse/Wheel/Touch/Resize/Ime/Focus）。
    Vm {
        /// 富事件载荷。
        vm: VmInputWire,
    },
}

/// `SessionInputWire` 外层变体判别：文本行。
pub const SIW_LINE: u8 = 1;
/// `SessionInputWire` 外层变体判别：菜单选择。
pub const SIW_CHOICE: u8 = 2;
/// `SessionInputWire` 外层变体判别：取消。
pub const SIW_CANCEL: u8 = 3;
/// `SessionInputWire` 外层变体判别：归一富事件。
pub const SIW_VM: u8 = 4;

impl SessionInputWire {
    /// 变体判别字节。
    pub fn kind(&self) -> u8 {
        match self {
            SessionInputWire::Line { .. } => SIW_LINE,
            SessionInputWire::Choice { .. } => SIW_CHOICE,
            SessionInputWire::Cancel => SIW_CANCEL,
            SessionInputWire::Vm { .. } => SIW_VM,
        }
    }

    /// 编码到 `out`（先写自身 kind，再写变体字段）。
    pub fn encode_into<O: WireOut + ?Sized>(&self, out: &mut O) -> Result<(), WireError> {
        out.put_u8(self.kind());
        match self {
            SessionInputWire::Line { text } => put_text(out, text)?,
            SessionInputWire::Choice { value } => out.put_i64(*value),
            SessionInputWire::Cancel => {}
            SessionInputWire::Vm { vm } => vm.encode_into(out)?,
        }
        Ok(())
    }

    /// 从游标解码一个会话输入（首字节为外层 kind）。
    pub fn decode_from(r: &mut Reader<'_>) -> Result<Self, WireError> {
        let kind = r.read_u8()?;
        let input = match kind {
            SIW_LINE => SessionInputWire::Line {
                text: r.read_text_vec()?,
            },
            SIW_CHOICE => SessionInputWire::Choice {
                value: r.read_i64()?,
            },
            SIW_CANCEL => SessionInputWire::Cancel,
            SIW_VM => SessionInputWire::Vm {
                vm: VmInputWire::decode_from(r)?,
            },
            _ => {
                return Err(WireError::InvalidTag {
                    field: "SessionInputWire.kind",
                    value: kind as u32,
                })
            }
        };
        Ok(input)
    }
}

/// 归一富输入事件线 DTO（对应 `rusera_vm_input::InputEvent`；wire 不依赖 input crate）。
///
/// 前 5 个判别码与请求方向 [`crate::cmd::SessionVmInput`] 的 `VM_INPUT_*` 对齐
/// （Key/PointerMoved/MouseInput/Wheel/Touch），新增 Resized/ImeCommit/Focused 补齐 8 变体。
#[derive(Debug, Clone, PartialEq)]
pub enum VmInputWire {
    /// 键盘（Win32 VK + 修饰位 + 边沿 + UTF-16 文本 + 重复标志）。
    Key {
        /// Win32 虚拟键码（0..=255；与请求方向同为 `u32`，避免同一字段两种宽度）。
        key: u32,
        /// 修饰键位掩码（bit0 Shift / bit1 Control / bit2 Alt）。
        modifiers: u8,
        /// 边沿：0=Pressed，1=Released。
        state: u8,
        /// 按住重复标志（0/1）。
        repeat: u8,
        /// 本次按键文本（UTF-16 代码元）。
        text: Vec<u16>,
    },
    /// 指针移动（客户区整数像素，左上原点）。
    PointerMoved {
        /// x 坐标。
        x: i32,
        /// y 坐标。
        y: i32,
    },
    /// 鼠标按键按下/抬起。
    MouseInput {
        /// 边沿：0=Pressed，1=Released。
        state: u8,
        /// 按键：0 Left/1 Right/2 Middle/3 Back/4 Forward/5 Other。
        button: u8,
        /// `button=5` 时的原始按键码。
        button_code: u16,
    },
    /// 滚轮（f64 增量 + 单位）。
    Wheel {
        /// 水平增量。
        delta_x: f64,
        /// 垂直增量。
        delta_y: f64,
        /// 单位：0=Line，1=Pixel。
        unit: u8,
    },
    /// 触摸触点。
    Touch {
        /// 阶段：0 Started/1 Moved/2 Ended/3 Cancelled。
        phase: u8,
        /// 触点标识（多指区分）。
        id: u64,
        /// x 坐标（整数像素）。
        x: i32,
        /// y 坐标（整数像素）。
        y: i32,
    },
    /// 客户区尺寸变化（像素）。
    Resized {
        /// 宽。
        width: u32,
        /// 高。
        height: u32,
    },
    /// IME 提交文本（UTF-16 代码元）。
    ImeCommit {
        /// 提交文本。
        text: Vec<u16>,
    },
    /// 窗口焦点（`focused=1` 获得焦点，0 失去）。
    Focused {
        /// 焦点状态（0/1）。
        focused: u8,
    },
}

/// `VmInputWire` 与请求方向共用同一组判别码（[`crate::cmd`] 的 `VM_INPUT_*` 唯一真相）。
pub const VIE_KEY: u8 = crate::cmd::VM_INPUT_KEY;
/// 指针移动，见 [`VIE_KEY`] 的单一来源说明。
pub const VIE_POINTER_MOVED: u8 = crate::cmd::VM_INPUT_POINTER_MOVED;
/// 鼠标按键，见 [`VIE_KEY`] 的单一来源说明。
pub const VIE_MOUSE_INPUT: u8 = crate::cmd::VM_INPUT_MOUSE;
/// 滚轮，见 [`VIE_KEY`] 的单一来源说明。
pub const VIE_WHEEL: u8 = crate::cmd::VM_INPUT_WHEEL;
/// 触摸，见 [`VIE_KEY`] 的单一来源说明。
pub const VIE_TOUCH: u8 = crate::cmd::VM_INPUT_TOUCH;
/// 尺寸变化，见 [`VIE_KEY`] 的单一来源说明。
pub const VIE_RESIZED: u8 = crate::cmd::VM_INPUT_RESIZED;
/// IME 提交，见 [`VIE_KEY`] 的单一来源说明。
pub const VIE_IME_COMMIT: u8 = crate::cmd::VM_INPUT_IME_COMMIT;
/// 焦点，见 [`VIE_KEY`] 的单一来源说明。
pub const VIE_FOCUSED: u8 = crate::cmd::VM_INPUT_FOCUSED;

impl VmInputWire {
    /// 变体判别字节。
    pub fn kind(&self) -> u8 {
        match self {
            VmInputWire::Key { .. } => VIE_KEY,
            VmInputWire::PointerMoved { .. } => VIE_POINTER_MOVED,
            VmInputWire::MouseInput { .. } => VIE_MOUSE_INPUT,
            VmInputWire::Wheel { .. } => VIE_WHEEL,
            VmInputWire::Touch { .. } => VIE_TOUCH,
            VmInputWire::Resized { .. } => VIE_RESIZED,
            VmInputWire::ImeCommit { .. } => VIE_IME_COMMIT,
            VmInputWire::Focused { .. } => VIE_FOCUSED,
        }
    }

    /// 编码到 `out`（先写自身 kind，再写变体字段）。
    pub fn encode_into<O: WireOut + ?Sized>(&self, out: &mut O) -> Result<(), WireError> {
        out.put_u8(self.kind());
        match self {
            VmInputWire::Key {
                key,
                modifiers,
                state,
                repeat,
                text,
            } => {
                out.put_u32(*key);
                out.put_u8(*modifiers);
                out.put_u8(*state);
                out.put_u8(*repeat);
                put_text(out, text)?;
            }
            VmInputWire::PointerMoved { x, y } => {
                out.put_i32(*x);
                out.put_i32(*y);
            }
            VmInputWire::MouseInput {
                state,
                button,
                button_code,
            } => {
                out.put_u8(*state);
                out.put_u8(*button);
                out.put_u16(*button_code);
            }
            VmInputWire::Wheel {
                delta_x,
                delta_y,
                unit,
            } => {
                out.put_f64(*delta_x);
                out.put_f64(*delta_y);
                out.put_u8(*unit);
            }
            VmInputWire::Touch { phase, id, x, y } => {
                out.put_u8(*phase);
                out.put_u64(*id);
                out.put_i32(*x);
                out.put_i32(*y);
            }
            VmInputWire::Resized { width, height } => {
                out.put_u32(*width);
                out.put_u32(*height);
            }
            VmInputWire::ImeCommit { text } => put_text(out, text)?,
            VmInputWire::Focused { focused } => out.put_u8(*focused),
        }
        Ok(())
    }

    /// 从游标解码一个富输入事件（首字节为 vm kind）。
    pub fn decode_from(r: &mut Reader<'_>) -> Result<Self, WireError> {
        let kind = r.read_u8()?;
        let ev = match kind {
            VIE_KEY => VmInputWire::Key {
                key: r.read_u32()?,
                modifiers: r.read_u8()?,
                state: r.read_u8()?,
                repeat: r.read_u8()?,
                text: r.read_text_vec()?,
            },
            VIE_POINTER_MOVED => VmInputWire::PointerMoved {
                x: r.read_i32()?,
                y: r.read_i32()?,
            },
            VIE_MOUSE_INPUT => VmInputWire::MouseInput {
                state: r.read_u8()?,
                button: r.read_u8()?,
                button_code: r.read_u16()?,
            },
            VIE_WHEEL => VmInputWire::Wheel {
                delta_x: r.read_f64()?,
                delta_y: r.read_f64()?,
                unit: r.read_u8()?,
            },
            VIE_TOUCH => VmInputWire::Touch {
                phase: r.read_u8()?,
                id: r.read_u64()?,
                x: r.read_i32()?,
                y: r.read_i32()?,
            },
            VIE_RESIZED => VmInputWire::Resized {
                width: r.read_u32()?,
                height: r.read_u32()?,
            },
            VIE_IME_COMMIT => VmInputWire::ImeCommit {
                text: r.read_text_vec()?,
            },
            VIE_FOCUSED => VmInputWire::Focused {
                focused: r.read_u8()?,
            },
            _ => {
                return Err(WireError::InvalidTag {
                    field: "VmInputWire.kind",
                    value: kind as u32,
                })
            }
        };
        Ok(ev)
    }
}

/// 会话状态事件线 DTO（`ev_tag = 2` 载荷；15 个可编码变体）。
///
/// `InputConsumed`（`kind = 15`）携带 [`SessionInputWire`]，覆盖文本行/选择/取消与
/// 8 类归一富输入事件。
#[derive(Debug, Clone, PartialEq)]
pub enum SessionEventWire {
    /// 启动入口已发起调用。
    EntryStarted {
        /// 入口函数名（UTF-16 代码元）。
        entry: Vec<u16>,
    },
    /// 状态迁移。
    StateChanged {
        /// 迁移前状态码（0 Title/1 Initialize/2 Running/3 WaitInput/4 Finished/5 Fault）。
        from: u8,
        /// 迁移后状态码。
        to: u8,
    },
    /// `SYSTEM_TITLE` 缺失 → 宿主画默认标题。
    DefaultTitle,
    /// 开屏菜单选中 0 → 新游戏。
    NewGameSelected,
    /// 开屏菜单选中 1 → 读档。
    LoadGameRequested,
    /// 本次步进预算耗尽（`executed` 条已执行）。
    BudgetExhausted {
        /// 已执行语句数。
        executed: u64,
    },
    /// 脚本正常返回。
    Finished {
        /// 是否带返回值（0/1）。
        has_value: u8,
        /// 返回值（`has_value=0` 时为 0 占位）。
        value: i64,
    },
    /// 宿主中止。
    Aborted,
    /// 进入 `Fault`（`message` = 错误显示文本）。
    Fault {
        /// 错误文本（UTF-16 代码元）。
        message: Vec<u16>,
    },
    /// 进入输入等待及其等待规格。
    InputWait {
        /// 等待规格。
        spec: WaitSpecWire,
        /// 是否启用输入宏（`Process.inputMacroEnabled`）。
        macro_enabled: u8,
        /// 是否有 SEQUENCEINPUT 预填序列（0/1）。
        has_prefill: u8,
        /// 预填序列（`has_prefill=1` 时有效；UTF-16 代码元）。
        prefill: Vec<u16>,
    },
    /// 槽位写档完成。
    SlotSaved {
        /// 槽号。
        slot: i32,
        /// 编码后落盘字节数。
        bytes: u64,
        /// 是否有备份路径（0/1）。
        has_backup: u8,
        /// 备份路径（`has_backup=1` 时有效；UTF-16 代码元）。
        backup_path: Vec<u16>,
    },
    /// 槽位读档完成。
    SlotLoaded {
        /// 槽号。
        slot: i32,
        /// 存档 unique_code。
        unique_code: i64,
        /// 脚本版本。
        script_version: i64,
        /// 应用的系统变量数。
        applied: u64,
    },
    /// 会话快照写盘完成。
    SnapshotSaved {
        /// 槽号。
        slot: i32,
        /// 快照路径（UTF-16 代码元）。
        path: Vec<u16>,
        /// 快照字节数。
        bytes: u64,
    },
    /// 会话快照恢复完成。
    SnapshotRestored {
        /// 槽号。
        slot: i32,
        /// 恢复后会话状态码。
        state: u8,
        /// 是否恢复了等待态（0/1）。
        has_wait: u8,
        /// 等待种类码（0 None/1 Input/2 Time/3 OpeningMenu）。
        wait_kind: u8,
        /// `WaitKind::Time` 的 `until_ms`（其余为 0）。
        wait_until_ms: u64,
        /// 内核 RNG 是否恢复。
        kernel_rng: u8,
        /// 宿主 RNG 是否恢复。
        host_rng: u8,
        /// 配置是否恢复。
        config_restored: u8,
    },
    /// 宿主输入已被会话消费（回流给壳层做回显/埋点；载荷为输入联合）。
    InputConsumed {
        /// 被消费的输入事件。
        input: SessionInputWire,
    },
    /// 结构化 Fault（`kind = 16`；过渡期与 [`SessionEventWire::Fault`] 双写）。
    FaultV2 {
        /// 结构化错误载荷。
        fault: FaultWire,
    },
}

impl SessionEventWire {
    /// 变体判别字节。
    pub fn kind(&self) -> u8 {
        match self {
            SessionEventWire::EntryStarted { .. } => SEV_ENTRY_STARTED,
            SessionEventWire::StateChanged { .. } => SEV_STATE_CHANGED,
            SessionEventWire::DefaultTitle => SEV_DEFAULT_TITLE,
            SessionEventWire::NewGameSelected => SEV_NEW_GAME_SELECTED,
            SessionEventWire::LoadGameRequested => SEV_LOAD_GAME_REQUESTED,
            SessionEventWire::BudgetExhausted { .. } => SEV_BUDGET_EXHAUSTED,
            SessionEventWire::Finished { .. } => SEV_FINISHED,
            SessionEventWire::Aborted => SEV_ABORTED,
            SessionEventWire::Fault { .. } => SEV_FAULT,
            SessionEventWire::InputWait { .. } => SEV_INPUT_WAIT,
            SessionEventWire::SlotSaved { .. } => SEV_SLOT_SAVED,
            SessionEventWire::SlotLoaded { .. } => SEV_SLOT_LOADED,
            SessionEventWire::SnapshotSaved { .. } => SEV_SNAPSHOT_SAVED,
            SessionEventWire::SnapshotRestored { .. } => SEV_SNAPSHOT_RESTORED,
            SessionEventWire::InputConsumed { .. } => SEV_INPUT_CONSUMED,
            SessionEventWire::FaultV2 { .. } => SEV_FAULT_V2,
        }
    }

    /// 编码到 `out`（首字节写事件 kind，再写变体字段）。
    pub fn encode_into<O: WireOut + ?Sized>(&self, out: &mut O) -> Result<(), WireError> {
        out.put_u8(self.kind());
        match self {
            SessionEventWire::EntryStarted { entry } => put_text(out, entry)?,
            SessionEventWire::StateChanged { from, to } => {
                out.put_u8(*from);
                out.put_u8(*to);
            }
            SessionEventWire::DefaultTitle
            | SessionEventWire::NewGameSelected
            | SessionEventWire::LoadGameRequested
            | SessionEventWire::Aborted => {}
            SessionEventWire::BudgetExhausted { executed } => out.put_u64(*executed),
            SessionEventWire::Finished { has_value, value } => {
                out.put_u8(*has_value);
                out.put_i64(*value);
            }
            SessionEventWire::Fault { message } => put_text(out, message)?,
            SessionEventWire::InputWait {
                spec,
                macro_enabled,
                has_prefill,
                prefill,
            } => {
                spec.encode_into(out)?;
                out.put_u8(*macro_enabled);
                out.put_u8(*has_prefill);
                if *has_prefill == 1 {
                    put_text(out, prefill)?;
                }
            }
            SessionEventWire::SlotSaved {
                slot,
                bytes,
                has_backup,
                backup_path,
            } => {
                out.put_i32(*slot);
                out.put_u64(*bytes);
                out.put_u8(*has_backup);
                if *has_backup == 1 {
                    put_text(out, backup_path)?;
                }
            }
            SessionEventWire::SlotLoaded {
                slot,
                unique_code,
                script_version,
                applied,
            } => {
                out.put_i32(*slot);
                out.put_i64(*unique_code);
                out.put_i64(*script_version);
                out.put_u64(*applied);
            }
            SessionEventWire::SnapshotSaved { slot, path, bytes } => {
                out.put_i32(*slot);
                put_text(out, path)?;
                out.put_u64(*bytes);
            }
            SessionEventWire::SnapshotRestored {
                slot,
                state,
                has_wait,
                wait_kind,
                wait_until_ms,
                kernel_rng,
                host_rng,
                config_restored,
            } => {
                out.put_i32(*slot);
                out.put_u8(*state);
                out.put_u8(*has_wait);
                out.put_u8(*wait_kind);
                out.put_u64(*wait_until_ms);
                out.put_u8(*kernel_rng);
                out.put_u8(*host_rng);
                out.put_u8(*config_restored);
            }
            SessionEventWire::InputConsumed { input } => {
                input.encode_into(out)?;
            }
            SessionEventWire::FaultV2 { fault } => fault.encode_into(out)?,
        }
        Ok(())
    }

    /// 编码成连续字节。
    pub fn encode(&self) -> Result<Vec<u8>, WireError> {
        let mut out = Vec::new();
        self.encode_into(&mut out)?;
        Ok(out)
    }

    /// 从完整字节缓冲解码（多余字节报 [`WireError::TrailingBytes`]）。
    pub fn decode(buf: &[u8]) -> Result<Self, WireError> {
        let mut r = Reader::new(buf);
        let ev = Self::decode_from(&mut r)?;
        r.finish()?;
        Ok(ev)
    }

    /// 从游标解码一个事件（首字节为事件 kind）。
    pub fn decode_from(r: &mut Reader<'_>) -> Result<Self, WireError> {
        let kind = r.read_u8()?;
        let ev = match kind {
            SEV_ENTRY_STARTED => SessionEventWire::EntryStarted {
                entry: r.read_text_vec()?,
            },
            SEV_STATE_CHANGED => SessionEventWire::StateChanged {
                from: r.read_u8()?,
                to: r.read_u8()?,
            },
            SEV_DEFAULT_TITLE => SessionEventWire::DefaultTitle,
            SEV_NEW_GAME_SELECTED => SessionEventWire::NewGameSelected,
            SEV_LOAD_GAME_REQUESTED => SessionEventWire::LoadGameRequested,
            SEV_BUDGET_EXHAUSTED => SessionEventWire::BudgetExhausted {
                executed: r.read_u64()?,
            },
            SEV_FINISHED => SessionEventWire::Finished {
                has_value: r.read_u8()?,
                value: r.read_i64()?,
            },
            SEV_ABORTED => SessionEventWire::Aborted,
            SEV_FAULT => SessionEventWire::Fault {
                message: r.read_text_vec()?,
            },
            SEV_INPUT_WAIT => {
                let spec = WaitSpecWire::decode_from(r)?;
                let macro_enabled = r.read_u8()?;
                let has_prefill = r.read_u8()?;
                let prefill = if has_prefill == 1 {
                    r.read_text_vec()?
                } else {
                    Vec::new()
                };
                SessionEventWire::InputWait {
                    spec,
                    macro_enabled,
                    has_prefill,
                    prefill,
                }
            }
            SEV_SLOT_SAVED => {
                let slot = r.read_i32()?;
                let bytes = r.read_u64()?;
                let has_backup = r.read_u8()?;
                let backup_path = if has_backup == 1 {
                    r.read_text_vec()?
                } else {
                    Vec::new()
                };
                SessionEventWire::SlotSaved {
                    slot,
                    bytes,
                    has_backup,
                    backup_path,
                }
            }
            SEV_SLOT_LOADED => SessionEventWire::SlotLoaded {
                slot: r.read_i32()?,
                unique_code: r.read_i64()?,
                script_version: r.read_i64()?,
                applied: r.read_u64()?,
            },
            SEV_SNAPSHOT_SAVED => SessionEventWire::SnapshotSaved {
                slot: r.read_i32()?,
                path: r.read_text_vec()?,
                bytes: r.read_u64()?,
            },
            SEV_SNAPSHOT_RESTORED => SessionEventWire::SnapshotRestored {
                slot: r.read_i32()?,
                state: r.read_u8()?,
                has_wait: r.read_u8()?,
                wait_kind: r.read_u8()?,
                wait_until_ms: r.read_u64()?,
                kernel_rng: r.read_u8()?,
                host_rng: r.read_u8()?,
                config_restored: r.read_u8()?,
            },
            SEV_INPUT_CONSUMED => SessionEventWire::InputConsumed {
                input: SessionInputWire::decode_from(r)?,
            },
            SEV_FAULT_V2 => SessionEventWire::FaultV2 {
                fault: FaultWire::decode_from(r)?,
            },
            _ => {
                return Err(WireError::InvalidTag {
                    field: "SessionEventWire.kind",
                    value: kind as u32,
                })
            }
        };
        Ok(ev)
    }
}

#[cfg(test)]
mod input_wait_flag_tests {
    use super::*;

    #[test]
    fn input_wait_wire_preserves_enterkey_stop_mes_skip_flag() {
        for stop in [0u8, 1u8] {
            let event = SessionEventWire::InputWait {
                spec: WaitSpecWire::EnterKey {
                    stop_mes_skip: stop,
                },
                macro_enabled: 1,
                has_prefill: 0,
                prefill: Vec::new(),
            };
            let bytes = event.encode().expect("encode InputWait EnterKey");
            let decoded = SessionEventWire::decode(&bytes).expect("decode InputWait EnterKey");
            assert_eq!(
                decoded,
                SessionEventWire::InputWait {
                    spec: WaitSpecWire::EnterKey {
                        stop_mes_skip: stop
                    },
                    macro_enabled: 1,
                    has_prefill: 0,
                    prefill: Vec::new(),
                }
            );
            assert_ne!(
                decoded,
                SessionEventWire::InputWait {
                    spec: WaitSpecWire::AnyKey,
                    macro_enabled: 1,
                    has_prefill: 0,
                    prefill: Vec::new(),
                },
                "EnterKey must not collapse to AnyKey"
            );
        }
        assert_ne!(
            WaitSpecWire::EnterKey { stop_mes_skip: 0 },
            WaitSpecWire::EnterKey { stop_mes_skip: 1 }
        );
        assert_ne!(
            WaitSpecWire::EnterKey { stop_mes_skip: 0 },
            WaitSpecWire::AnyKey
        );
    }
}
