//! 命令载荷（`Cmd`，op 1..=29）与 `KernelConfig`（`open` 的 cfg）。
//!
//! `Text` = `Vec<u16>`：wire 上为 `u32 units_len` + UTF-16LE；所有 unit 原样保存，
//! 不做 UTF-16 校验、不转 `String`。
//!
//! | op | 载荷（顺序即字节顺序，全部小端） |
//! |---|---|
//! | 1 `OP_LOAD_ARTIFACT` | `erbc: Text`, `meta: Text`, `stmt_idx: Text` |
//! | 2 `OP_CALL_FUNCTION` | `name: Text`, `max_instructions: u64`, `now_ms: u64` |
//! | 3 `OP_STEP` | `max_instructions: u64`, `now_ms: u64` |
//! | 4 `OP_GET_CONSOLE` | `since_seq: u64` |
//! | 5 `OP_SET_HEAP_LIMIT` | `bytes: u64` |
//! | 6 `OP_STATS` | （空载荷） |
//!
//! op 7..=24 为 `OP_SESSION_*`，25..=29 为 `OP_SETTINGS_*`；完整字段与成功回复 tag
//! 的单一声明在 [`CMD_TABLE`] / `define_cmds!`，同名操作常量见 crate 根。

use crate::codec::{put_seq_len, put_text, Reader, WireOut};
use crate::envelope::Request;
use crate::error::WireError;
use crate::{
    OP_CALL_FUNCTION, OP_GET_CONSOLE, OP_LOAD_ARTIFACT, OP_SESSION_ABORT, OP_SESSION_CALL,
    OP_SESSION_CONFIG, OP_SESSION_CONSOLE, OP_SESSION_DISPLAY, OP_SESSION_EXPORT_SNAPSHOT,
    OP_SESSION_FEED_VM, OP_SESSION_IMPORT_SNAPSHOT, OP_SESSION_INPUT, OP_SESSION_INPUT_VALUE,
    OP_SESSION_LOAD, OP_SESSION_LOAD_SLOT, OP_SESSION_RESTORE_SNAPSHOT, OP_SESSION_SAVE_SLOT,
    OP_SESSION_SAVE_SNAPSHOT, OP_SESSION_STATE, OP_SESSION_TEXT_BOX, OP_SESSION_TICK,
    OP_SETTINGS_APPLY, OP_SETTINGS_DISCARD, OP_SETTINGS_RESET, OP_SETTINGS_SAVE,
    OP_SETTINGS_SNAPSHOT, OP_SET_HEAP_LIMIT, OP_STATS, OP_STEP, REPLY_CONSOLE, REPLY_DISPLAY,
    REPLY_EMPTY, REPLY_LOAD, REPLY_SESSION_STATE, REPLY_SETTINGS, REPLY_SNAPSHOT_BLOB, REPLY_STATS,
    REPLY_STEP,
};

/// 文本 = UTF-16 代码元序列（`Vec<u16>`）；与 Emuera 字符串同构，允许任意 `u16`（含孤立代理）。
pub type Text = Vec<u16>;

/// `KernelConfig` 固定部分长度：`log_level(1) + heap_soft_limit_bytes(8) + window_max_blocks(4) + flags(4)`。
pub const KERNEL_CONFIG_FIXED_LEN: usize = 17;
/// `KernelConfig.log_path` 缺省标记。
pub const KERNEL_CONFIG_LOG_PATH_NONE: u8 = 0;
/// `KernelConfig.log_path` 存在标记（后随一个 `Text`）。
pub const KERNEL_CONFIG_LOG_PATH_PRESENT: u8 = 1;
/// `KernelConfig.game_root` 缺省标记（旧载荷无此字段；`None` = 哨兵空根）。
pub const KERNEL_CONFIG_GAME_ROOT_NONE: u8 = 0;
/// `KernelConfig.game_root` 存在标记（后随一个 `Text` 游戏根目录）。
pub const KERNEL_CONFIG_GAME_ROOT_PRESENT: u8 = 1;
/// `KernelConfig.flags` 的 M0 取值：无标志位（保留 u32 原样透传）。
pub const KERNEL_FLAGS_NONE: u32 = 0;

/// `rusera_kernel_open(cfg, …)` 的 cfg wire 载荷（合同 §2.5.3）。
///
/// 字节顺序（小端）：
/// ```text
/// [0..1)                 log_level u8
/// [1..9)                 heap_soft_limit_bytes u64   （0 = 不限）
/// [9..13)                window_max_blocks u32       （0 = 默认 8）
/// [13..17)               flags u32
/// [17]                   has_log_path u8             （0 = 无；1 = 后随 Text）
/// [18..)                 log_path Text               （仅 has_log_path == 1）
/// 其后                   has_game_root u8            （0 = 无；1 = 后随 Text）
/// 其后                   game_root Text              （仅 has_game_root == 1）
/// ```
/// 解码对旧写法（无 `has_log_path` 字节、恰为 17 字节；或有 `log_path` 但无 `game_root` 尾段）
/// 宽松接受为对应字段 `None`；编码总是写出两个 presence 字节（规范形式）。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct KernelConfig {
    /// 日志级别（`u8`，0 = 默认/关闭；语义归 runtime）。
    pub log_level: u8,
    /// 内核堆软上限（字节；0 = 不限，OS 管）。
    pub heap_soft_limit_bytes: u64,
    /// 块窗最多驻留块数（0 = 默认 8）。
    pub window_max_blocks: u32,
    /// 保留标志位（M0 填 [`KERNEL_FLAGS_NONE`]）。
    pub flags: u32,
    /// 可选日志路径（`Text`，路径按 UTF-16 单元承载）。
    pub log_path: Option<Text>,
    /// 可选游戏根目录（`Text`；CSV/ERD/`pc_dim_parse_config` 投影来源）。
    /// `None`/空 = 哨兵空根，`RuntimeBoot` 对缺失 CSV 回默认 bundle（等价旧装载）；
    /// 旧载荷无此字段时解码为 `None`。
    pub game_root: Option<Text>,
}

impl KernelConfig {
    /// 编码到 `out`（追加）。
    pub fn encode_into<O: WireOut + ?Sized>(&self, out: &mut O) -> Result<(), WireError> {
        out.put_u8(self.log_level);
        out.put_u64(self.heap_soft_limit_bytes);
        out.put_u32(self.window_max_blocks);
        out.put_u32(self.flags);
        match &self.log_path {
            None => out.put_u8(KERNEL_CONFIG_LOG_PATH_NONE),
            Some(path) => {
                out.put_u8(KERNEL_CONFIG_LOG_PATH_PRESENT);
                put_text(out, path)?;
            }
        }
        match &self.game_root {
            None => out.put_u8(KERNEL_CONFIG_GAME_ROOT_NONE),
            Some(root) => {
                out.put_u8(KERNEL_CONFIG_GAME_ROOT_PRESENT);
                put_text(out, root)?;
            }
        }
        Ok(())
    }

    /// 编码成连续字节。
    pub fn encode(&self) -> Result<Vec<u8>, WireError> {
        let mut out = Vec::with_capacity(KERNEL_CONFIG_FIXED_LEN + 1);
        self.encode_into(&mut out)?;
        Ok(out)
    }

    /// 解码 cfg；`buf` 必须恰好是这一个 cfg 载荷。
    pub fn decode(buf: &[u8]) -> Result<Self, WireError> {
        let mut r = Reader::new(buf);
        let log_level = r.read_u8()?;
        let heap_soft_limit_bytes = r.read_u64()?;
        let window_max_blocks = r.read_u32()?;
        let flags = r.read_u32()?;
        let log_path = if r.is_empty() {
            None
        } else {
            match r.read_u8()? {
                KERNEL_CONFIG_LOG_PATH_NONE => None,
                KERNEL_CONFIG_LOG_PATH_PRESENT => Some(r.read_text_vec()?),
                other => {
                    return Err(WireError::InvalidTag {
                        field: "KernelConfig.has_log_path",
                        value: other as u32,
                    })
                }
            }
        };
        let game_root = if r.is_empty() {
            None
        } else {
            match r.read_u8()? {
                KERNEL_CONFIG_GAME_ROOT_NONE => None,
                KERNEL_CONFIG_GAME_ROOT_PRESENT => Some(r.read_text_vec()?),
                other => {
                    return Err(WireError::InvalidTag {
                        field: "KernelConfig.has_game_root",
                        value: other as u32,
                    })
                }
            }
        };
        r.finish()?;
        Ok(Self {
            log_level,
            heap_soft_limit_bytes,
            window_max_blocks,
            flags,
            log_path,
            game_root,
        })
    }
}

/// `OP_LOAD_ARTIFACT` 载荷：`{ erbc: Text, meta: Text, stmt_idx: Text }`（路径按 `Text`）。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LoadArtifact {
    /// `program.erbc` 路径（UTF-16 单元）。
    pub erbc: Text,
    /// `program.meta` 路径。
    pub meta: Text,
    /// `program.stmt.idx` 路径。
    pub stmt_idx: Text,
}

impl LoadArtifact {
    /// 编码载荷到 `out`。
    pub fn encode_into<O: WireOut + ?Sized>(&self, out: &mut O) -> Result<(), WireError> {
        put_text(out, &self.erbc)?;
        put_text(out, &self.meta)?;
        put_text(out, &self.stmt_idx)?;
        Ok(())
    }

    /// 编码成载荷字节。
    pub fn encode(&self) -> Result<Vec<u8>, WireError> {
        let mut out = Vec::new();
        self.encode_into(&mut out)?;
        Ok(out)
    }

    /// 解码载荷（必须恰好是这三段 `Text`）。
    pub fn decode(buf: &[u8]) -> Result<Self, WireError> {
        let mut r = Reader::new(buf);
        let erbc = r.read_text_vec()?;
        let meta = r.read_text_vec()?;
        let stmt_idx = r.read_text_vec()?;
        r.finish()?;
        Ok(Self {
            erbc,
            meta,
            stmt_idx,
        })
    }
}

/// `OP_CALL_FUNCTION` 载荷：`{ name: Text, max_instructions: u64, now_ms: u64 }`。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CallFunction {
    /// 用户函数名（`Text`；M0 夹具均大写）。
    pub name: Text,
    /// 本次 call 的语句预算（0 = 不步进）。
    pub max_instructions: u64,
    /// 壳层时钟（毫秒）；M0 只透传。
    pub now_ms: u64,
}

impl CallFunction {
    /// 编码载荷到 `out`。
    pub fn encode_into<O: WireOut + ?Sized>(&self, out: &mut O) -> Result<(), WireError> {
        put_text(out, &self.name)?;
        out.put_u64(self.max_instructions);
        out.put_u64(self.now_ms);
        Ok(())
    }

    /// 编码成载荷字节。
    pub fn encode(&self) -> Result<Vec<u8>, WireError> {
        let mut out = Vec::new();
        self.encode_into(&mut out)?;
        Ok(out)
    }

    /// 解码载荷。
    pub fn decode(buf: &[u8]) -> Result<Self, WireError> {
        let mut r = Reader::new(buf);
        let name = r.read_text_vec()?;
        let max_instructions = r.read_u64()?;
        let now_ms = r.read_u64()?;
        r.finish()?;
        Ok(Self {
            name,
            max_instructions,
            now_ms,
        })
    }
}

/// `OP_STEP` 载荷：`{ max_instructions: u64, now_ms: u64 }`。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Step {
    /// 本次 step 的语句预算（0 = 不消耗预算/不步进）。
    pub max_instructions: u64,
    /// 壳层时钟（毫秒）；M0 只透传。
    pub now_ms: u64,
}

impl Step {
    /// 编码载荷到 `out`。
    pub fn encode_into<O: WireOut + ?Sized>(&self, out: &mut O) -> Result<(), WireError> {
        out.put_u64(self.max_instructions);
        out.put_u64(self.now_ms);
        Ok(())
    }

    /// 编码成载荷字节。
    pub fn encode(&self) -> Result<Vec<u8>, WireError> {
        let mut out = Vec::with_capacity(16);
        self.encode_into(&mut out)?;
        Ok(out)
    }

    /// 解码载荷（固定 16 字节）。
    pub fn decode(buf: &[u8]) -> Result<Self, WireError> {
        let mut r = Reader::new(buf);
        let max_instructions = r.read_u64()?;
        let now_ms = r.read_u64()?;
        r.finish()?;
        Ok(Self {
            max_instructions,
            now_ms,
        })
    }
}

/// `OP_GET_CONSOLE` 载荷：`{ since_seq: u64 }`。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct GetConsole {
    /// 起始序号（返回 `seq >= since_seq` 的输出块）。
    pub since_seq: u64,
}

impl GetConsole {
    /// 编码载荷到 `out`。
    pub fn encode_into<O: WireOut + ?Sized>(&self, out: &mut O) -> Result<(), WireError> {
        out.put_u64(self.since_seq);
        Ok(())
    }

    /// 编码成载荷字节。
    pub fn encode(&self) -> Result<Vec<u8>, WireError> {
        let mut out = Vec::with_capacity(8);
        self.encode_into(&mut out)?;
        Ok(out)
    }

    /// 解码载荷（固定 8 字节）。
    pub fn decode(buf: &[u8]) -> Result<Self, WireError> {
        let mut r = Reader::new(buf);
        let since_seq = r.read_u64()?;
        r.finish()?;
        Ok(Self { since_seq })
    }
}

/// `OP_SET_HEAP_LIMIT` 载荷：`{ bytes: u64 }`。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SetHeapLimit {
    /// 新的堆软上限（字节；0 = 不限）。
    pub bytes: u64,
}

impl SetHeapLimit {
    /// 编码载荷到 `out`。
    pub fn encode_into<O: WireOut + ?Sized>(&self, out: &mut O) -> Result<(), WireError> {
        out.put_u64(self.bytes);
        Ok(())
    }

    /// 编码成载荷字节。
    pub fn encode(&self) -> Result<Vec<u8>, WireError> {
        let mut out = Vec::with_capacity(8);
        self.encode_into(&mut out)?;
        Ok(out)
    }

    /// 解码载荷（固定 8 字节）。
    pub fn decode(buf: &[u8]) -> Result<Self, WireError> {
        let mut r = Reader::new(buf);
        let bytes = r.read_u64()?;
        r.finish()?;
        Ok(Self { bytes })
    }
}

/// `OP_SESSION_LOAD` 载荷：`{ erbc, meta, stmt_idx, entry: Text, max_instructions: u64, flags: u32 }`。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SessionLoad {
    /// `program.erbc` 路径（UTF-16 单元；`ERBC` 魔数走容器适配，否则按 ERIM 扁平镜像解码）。
    pub erbc: Text,
    /// `program.meta` 路径（ERBC 容器用；ERIM 可空）。
    pub meta: Text,
    /// `program.stmt.idx` 路径（ERBC 容器用；ERIM 可空）。
    pub stmt_idx: Text,
    /// 标题入口函数名（空 = 会话默认 `SYSTEM_TITLE`）。
    pub entry: Text,
    /// 会话启动/单次 tick 指令预算（0 = 用会话默认 2_000_000，由 ffi 层补默认）。
    pub max_instructions: u64,
    /// 保留标志位：bit0 = 不挂真实 global.sav 落盘；bit1 = 不注入标题读档 SavePort 绑定。
    pub flags: u32,
    /// 可写根目录（UTF-16；空 = 与 `game_root` 相同）。可选扩展尾段，全缺省时不写入。
    pub write_root: Text,
    /// 控制台字符列宽（0 = 默认 199）。可选扩展尾段。
    pub client_columns: i32,
    /// 壳层配置覆写对（键、值）。可选扩展尾段。
    pub config_overrides: Vec<(Text, Text)>,
}

impl SessionLoad {
    /// 编码载荷到 `out`。
    pub fn encode_into<O: WireOut + ?Sized>(&self, out: &mut O) -> Result<(), WireError> {
        put_text(out, &self.erbc)?;
        put_text(out, &self.meta)?;
        put_text(out, &self.stmt_idx)?;
        put_text(out, &self.entry)?;
        out.put_u64(self.max_instructions);
        out.put_u32(self.flags);
        if !self.write_root.is_empty()
            || self.client_columns != 0
            || !self.config_overrides.is_empty()
        {
            put_text(out, &self.write_root)?;
            out.put_i32(self.client_columns);
            put_seq_len(out, self.config_overrides.len(), "config_overrides")?;
            for (k, v) in &self.config_overrides {
                put_text(out, k)?;
                put_text(out, v)?;
            }
        }
        Ok(())
    }

    /// 编码成载荷字节。
    pub fn encode(&self) -> Result<Vec<u8>, WireError> {
        let mut out = Vec::new();
        self.encode_into(&mut out)?;
        Ok(out)
    }

    /// 解码载荷（四段 `Text` + `u64` + `u32`）。
    pub fn decode(buf: &[u8]) -> Result<Self, WireError> {
        let mut r = Reader::new(buf);
        let erbc = r.read_text_vec()?;
        let meta = r.read_text_vec()?;
        let stmt_idx = r.read_text_vec()?;
        let entry = r.read_text_vec()?;
        let max_instructions = r.read_u64()?;
        let flags = r.read_u32()?;
        let (write_root, client_columns, config_overrides) = if r.remaining() > 0 {
            let wr = r.read_text_vec()?;
            let cols = r.read_i32()?;
            let n = r.read_u32()?;
            let mut pairs = Vec::with_capacity((n as usize).min(64));
            for _ in 0..n {
                let k = r.read_text_vec()?;
                let v = r.read_text_vec()?;
                pairs.push((k, v));
            }
            (wr, cols, pairs)
        } else {
            (Vec::new(), 0, Vec::new())
        };
        r.finish()?;
        Ok(Self {
            erbc,
            meta,
            stmt_idx,
            entry,
            max_instructions,
            flags,
            write_root,
            client_columns,
            config_overrides,
        })
    }
}

/// `OP_SESSION_INPUT` 载荷：`{ kind: u8, text: Text, int_value: i64, now_ms: u64 }`。
///
/// `kind`：0 = 文本/数值行（`text`）；1 = 菜单选择（`int_value`，如开屏菜单 0=新游戏）；
/// 2 = 取消（无有效值）。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SessionInput {
    /// 输入种类（0 Line / 1 Choice / 2 Cancel）。
    pub kind: u8,
    /// 文本行（`kind=0` 有效；UTF-16 单元）。
    pub text: Text,
    /// 选择整数（`kind=1` 有效）。
    pub int_value: i64,
    /// 壳层时钟（毫秒；透传给等待状态机）。
    pub now_ms: u64,
}

impl SessionInput {
    /// 编码载荷到 `out`。
    pub fn encode_into<O: WireOut + ?Sized>(&self, out: &mut O) -> Result<(), WireError> {
        out.put_u8(self.kind);
        put_text(out, &self.text)?;
        out.put_i64(self.int_value);
        out.put_u64(self.now_ms);
        Ok(())
    }

    /// 编码成载荷字节。
    pub fn encode(&self) -> Result<Vec<u8>, WireError> {
        let mut out = Vec::new();
        self.encode_into(&mut out)?;
        Ok(out)
    }

    /// 解码载荷。
    pub fn decode(buf: &[u8]) -> Result<Self, WireError> {
        let mut r = Reader::new(buf);
        let kind = r.read_u8()?;
        let text = r.read_text_vec()?;
        let int_value = r.read_i64()?;
        let now_ms = r.read_u64()?;
        r.finish()?;
        Ok(Self {
            kind,
            text,
            int_value,
            now_ms,
        })
    }
}

/// `OP_SESSION_INPUT_VALUE` 输入种类：0 原语数值。`pointer=None` 保留旧行为
/// （`Session::submit_primitive_value`，只写 `RESULT:0`）；`pointer=Some` 是 CBG 按钮点击
/// （`Session::submit_cbg_button`），坐标/按钮位/颜色值写 `RESULT:0..5`。
pub const INPUT_VALUE_PRIMITIVE: u8 = 0;
/// `OP_SESSION_INPUT_VALUE` 输入种类：1 映射色点击（`Session::submit_mapped_color`）。
/// 带 `pointer` 时仍保持映射色旧交付语义（不冒充 CBG 整组），仅一并记录 session 末次指针现场。
pub const INPUT_VALUE_MAPPED_COLOR: u8 = 1;
/// WinForms `MouseButtons.Left`：CBG/原语鼠标点击的缺省按钮位，写入 `RESULT:1`。
pub const INPUT_MOUSE_BUTTON_LEFT_BITS: i64 = 0x10_0000;
/// WinForms `MouseButtons.Right`：右键 CBG 按钮位，写入 `RESULT:1`。
pub const INPUT_MOUSE_BUTTON_RIGHT_BITS: i64 = 0x20_0000;

/// `OP_SESSION_TEXT_BOX` 载荷：覆写控制台文本框文本（`REPLY_EMPTY`）。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SessionTextBox {
    /// 文本框文本（UTF-16 单元）。
    pub text: Text,
}

impl SessionTextBox {
    /// 编码载荷到 `out`。
    pub fn encode_into<O: WireOut + ?Sized>(&self, out: &mut O) -> Result<(), WireError> {
        put_text(out, &self.text)
    }

    /// 编码成载荷字节。
    pub fn encode(&self) -> Result<Vec<u8>, WireError> {
        let mut out = Vec::new();
        self.encode_into(&mut out)?;
        Ok(out)
    }

    /// 解码载荷。
    pub fn decode(buf: &[u8]) -> Result<Self, WireError> {
        let mut r = Reader::new(buf);
        let text = r.read_text_vec()?;
        r.finish()?;
        Ok(Self { text })
    }
}

/// `OP_SESSION_INPUT_VALUE` 的可选指针现场（CBG 点击；旧载荷无此段）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InputPointerWire {
    /// 客户区 x（像素）。
    pub client_x: i32,
    /// 客户区从顶部算的 y（像素）。
    pub client_y_from_top: i32,
    /// 客户区高度（像素），供 VM 换算 Emuera 坐标。
    pub client_height_px: u32,
    /// WinForms `MouseButtons` 位值，写入 `RESULT:1`；缺省左键 `0x100000`。
    pub mouse_button_bits: i64,
}

impl Default for InputPointerWire {
    fn default() -> Self {
        Self {
            client_x: 0,
            client_y_from_top: 0,
            client_height_px: 0,
            mouse_button_bits: INPUT_MOUSE_BUTTON_LEFT_BITS,
        }
    }
}

/// `OP_SESSION_INPUT_VALUE` 载荷：单值整数输入（`REPLY_SESSION_STATE`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SessionInputValue {
    /// 输入种类（`INPUT_VALUE_PRIMITIVE` / `INPUT_VALUE_MAPPED_COLOR`）。
    pub kind: u8,
    /// 提交值。
    pub value: i64,
    /// 可选指针现场；`None` 时编码保持旧 9 字节格式。`Some` 且左键/缺省位时沿用
    /// `0x01 + x:i32 + y:i32 + height:u32`（22B，旧扩展解码器可读）；非缺省按钮（如右键）
    /// 写 `0x02 + x:i32 + y:i32 + height:u32 + mouse_button_bits:i64`（30B）。
    pub pointer: Option<InputPointerWire>,
}

impl SessionInputValue {
    /// 编码载荷到 `out`。
    pub fn encode_into<O: WireOut + ?Sized>(&self, out: &mut O) -> Result<(), WireError> {
        out.put_u8(self.kind);
        out.put_i64(self.value);
        if let Some(p) = self.pointer {
            if p.mouse_button_bits == INPUT_MOUSE_BUTTON_LEFT_BITS {
                out.put_u8(1);
            } else {
                out.put_u8(2);
            }
            out.put_i32(p.client_x);
            out.put_i32(p.client_y_from_top);
            out.put_u32(p.client_height_px);
            if p.mouse_button_bits != INPUT_MOUSE_BUTTON_LEFT_BITS {
                out.put_i64(p.mouse_button_bits);
            }
        }
        Ok(())
    }

    /// 编码成载荷字节（旧格式 9B；带指针 22B 或带非缺省按钮位 30B）。
    pub fn encode(&self) -> Result<Vec<u8>, WireError> {
        let capacity = if self.pointer.is_some() { 30 } else { 9 };
        let mut out = Vec::with_capacity(capacity);
        self.encode_into(&mut out)?;
        Ok(out)
    }

    /// 解码载荷（旧 9 字节、`0x01` 坐标/缺省左键 22B，或 `0x02` 坐标+按钮位 30B）。
    ///
    /// `0x01` 的按钮位补缺省左键；`0x02` 的按钮位原样保留。其余 marker 拒绝。
    pub fn decode(buf: &[u8]) -> Result<Self, WireError> {
        let mut r = Reader::new(buf);
        let kind = r.read_u8()?;
        let value = r.read_i64()?;
        let pointer = if r.is_empty() {
            None
        } else {
            let marker = r.read_u8()?;
            if marker != 1 && marker != 2 {
                return Err(WireError::InvalidTag {
                    field: "SessionInputValue.pointer_marker",
                    value: marker as u32,
                });
            }
            let mut pointer = InputPointerWire {
                client_x: r.read_i32()?,
                client_y_from_top: r.read_i32()?,
                client_height_px: r.read_u32()?,
                mouse_button_bits: INPUT_MOUSE_BUTTON_LEFT_BITS,
            };
            if marker == 2 {
                pointer.mouse_button_bits = r.read_i64()?;
            }
            Some(pointer)
        };
        r.finish()?;
        Ok(Self {
            kind,
            value,
            pointer,
        })
    }
}

/// `OP_SESSION_CONFIG` 载荷：`{ key: Text, value: Text }`（合并进会话 GETCONFIG 原始表）。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SessionConfig {
    /// 配置键（大写键名，UTF-16 单元）。
    pub key: Text,
    /// 配置值（UTF-16 单元）。
    pub value: Text,
}

impl SessionConfig {
    /// 编码载荷到 `out`。
    pub fn encode_into<O: WireOut + ?Sized>(&self, out: &mut O) -> Result<(), WireError> {
        put_text(out, &self.key)?;
        put_text(out, &self.value)?;
        Ok(())
    }

    /// 编码成载荷字节。
    pub fn encode(&self) -> Result<Vec<u8>, WireError> {
        let mut out = Vec::new();
        self.encode_into(&mut out)?;
        Ok(out)
    }

    /// 解码载荷（必须恰好是两段 `Text`）。
    pub fn decode(buf: &[u8]) -> Result<Self, WireError> {
        let mut r = Reader::new(buf);
        let key = r.read_text_vec()?;
        let value = r.read_text_vec()?;
        r.finish()?;
        Ok(Self { key, value })
    }
}

/// `OP_SESSION_SAVE_SNAPSHOT` 载荷：会话快照写盘参数（经 `SessionCommand::SaveSnapshot`）。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SessionSaveSnapshot {
    /// 快照文件完整路径（UTF-16 单元；槽位 `.sav` 落其同目录）。
    pub path: Text,
    /// 存档槽号（i32）。
    pub slot: i32,
    /// 游戏 UniqueCode（档头门控；内存测试镜像可用测试值）。
    pub unique_code: u64,
    /// 脚本版本号（档头门控）。
    pub script_version: u32,
    /// 存档描述（写入 `SaveMeta.description`）。
    pub description: Text,
    /// 非 0 = 压缩快照槽位字节。
    pub compress: u8,
}

impl SessionSaveSnapshot {
    /// 编码载荷到 `out`。
    pub fn encode_into<O: WireOut + ?Sized>(&self, out: &mut O) -> Result<(), WireError> {
        put_text(out, &self.path)?;
        out.put_i32(self.slot);
        out.put_u64(self.unique_code);
        out.put_u32(self.script_version);
        put_text(out, &self.description)?;
        out.put_u8(self.compress);
        Ok(())
    }

    /// 编码成载荷字节。
    pub fn encode(&self) -> Result<Vec<u8>, WireError> {
        let mut out = Vec::new();
        self.encode_into(&mut out)?;
        Ok(out)
    }

    /// 解码载荷（`Text + i32 + u64 + u32 + Text + u8`）。
    pub fn decode(buf: &[u8]) -> Result<Self, WireError> {
        let mut r = Reader::new(buf);
        let path = r.read_text_vec()?;
        let slot = r.read_i32()?;
        let unique_code = r.read_u64()?;
        let script_version = r.read_u32()?;
        let description = r.read_text_vec()?;
        let compress = r.read_u8()?;
        r.finish()?;
        Ok(Self {
            path,
            slot,
            unique_code,
            script_version,
            description,
            compress,
        })
    }
}

/// `OP_SESSION_RESTORE_SNAPSHOT` 载荷：从快照文件恢复（经 `SessionCommand::RestoreSnapshot`）。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SessionRestoreSnapshot {
    /// 快照文件完整路径（UTF-16 单元）。
    pub path: Text,
    /// 存档槽号（i32）。
    pub slot: i32,
    /// 游戏 UniqueCode（档头门控）。
    pub unique_code: u64,
    /// 脚本版本号（档头门控）。
    pub script_version: u32,
}

impl SessionRestoreSnapshot {
    /// 编码载荷到 `out`。
    pub fn encode_into<O: WireOut + ?Sized>(&self, out: &mut O) -> Result<(), WireError> {
        put_text(out, &self.path)?;
        out.put_i32(self.slot);
        out.put_u64(self.unique_code);
        out.put_u32(self.script_version);
        Ok(())
    }

    /// 编码成载荷字节。
    pub fn encode(&self) -> Result<Vec<u8>, WireError> {
        let mut out = Vec::new();
        self.encode_into(&mut out)?;
        Ok(out)
    }

    /// 解码载荷（`Text + i32 + u64 + u32`）。
    pub fn decode(buf: &[u8]) -> Result<Self, WireError> {
        let mut r = Reader::new(buf);
        let path = r.read_text_vec()?;
        let slot = r.read_i32()?;
        let unique_code = r.read_u64()?;
        let script_version = r.read_u32()?;
        r.finish()?;
        Ok(Self {
            path,
            slot,
            unique_code,
            script_version,
        })
    }
}

/// `OP_SESSION_SAVE_SLOT` 载荷：Normal 槽位写档参数（经 `SessionCommand::SaveToSlot`）。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SessionSaveSlot {
    /// 槽位 `.sav` 落盘根目录（UTF-16 单元；`FsSavePort` 根）。
    pub root: Text,
    /// 存档槽号（i32）。
    pub slot: i32,
    /// 游戏 UniqueCode（档头门控）。
    pub unique_code: u64,
    /// 脚本版本号（档头门控）。
    pub script_version: u32,
    /// 存档描述（写入 `SaveMeta.description`）。
    pub description: Text,
    /// 非 0 = 压缩槽位字节。
    pub compress: u8,
}

impl SessionSaveSlot {
    /// 编码载荷到 `out`。
    pub fn encode_into<O: WireOut + ?Sized>(&self, out: &mut O) -> Result<(), WireError> {
        put_text(out, &self.root)?;
        out.put_i32(self.slot);
        out.put_u64(self.unique_code);
        out.put_u32(self.script_version);
        put_text(out, &self.description)?;
        out.put_u8(self.compress);
        Ok(())
    }

    /// 编码成载荷字节。
    pub fn encode(&self) -> Result<Vec<u8>, WireError> {
        let mut out = Vec::new();
        self.encode_into(&mut out)?;
        Ok(out)
    }

    /// 解码载荷（`Text + i32 + u64 + u32 + Text + u8`）。
    pub fn decode(buf: &[u8]) -> Result<Self, WireError> {
        let mut r = Reader::new(buf);
        let root = r.read_text_vec()?;
        let slot = r.read_i32()?;
        let unique_code = r.read_u64()?;
        let script_version = r.read_u32()?;
        let description = r.read_text_vec()?;
        let compress = r.read_u8()?;
        r.finish()?;
        Ok(Self {
            root,
            slot,
            unique_code,
            script_version,
            description,
            compress,
        })
    }
}

/// `OP_SESSION_LOAD_SLOT` 载荷：Normal 槽位读档（经 `SessionCommand::LoadFromSlotWithTextOptions`）。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SessionLoadSlot {
    /// 槽位 `.sav` 所在根目录（UTF-16 单元；`FsSavePort` 根）。
    pub root: Text,
    /// 存档槽号（i32）。
    pub slot: i32,
    /// 游戏 UniqueCode（档头门控）。
    pub unique_code: u64,
    /// 脚本版本号（档头门控）。
    pub script_version: u32,
    /// 文本读侧段集模式：0=Classic6（缺省，旧字节兼容），1=Float9（映射 `TextReadOptions{segments:Float9}`）。
    pub text_mode: u8,
}

impl SessionLoadSlot {
    /// 编码载荷到 `out`。
    pub fn encode_into<O: WireOut + ?Sized>(&self, out: &mut O) -> Result<(), WireError> {
        put_text(out, &self.root)?;
        out.put_i32(self.slot);
        out.put_u64(self.unique_code);
        out.put_u32(self.script_version);
        out.put_u8(self.text_mode);
        Ok(())
    }

    /// 编码成载荷字节。
    pub fn encode(&self) -> Result<Vec<u8>, WireError> {
        let mut out = Vec::new();
        self.encode_into(&mut out)?;
        Ok(out)
    }

    /// 解码载荷（`Text + i32 + u64 + u32 [+ u8 text_mode]`）。
    ///
    /// 旧版 4 字段载荷无尾字节，`text_mode` 缺省为 0（Classic6）；新版始终写第 5 字节。
    pub fn decode(buf: &[u8]) -> Result<Self, WireError> {
        let mut r = Reader::new(buf);
        let root = r.read_text_vec()?;
        let slot = r.read_i32()?;
        let unique_code = r.read_u64()?;
        let script_version = r.read_u32()?;
        let text_mode = if r.is_empty() { 0 } else { r.read_u8()? };
        r.finish()?;
        Ok(Self {
            root,
            slot,
            unique_code,
            script_version,
            text_mode,
        })
    }
}

/// `SessionVmInput.kind`：键盘。
pub const VM_INPUT_KEY: u8 = 0;
/// `SessionVmInput.kind`：指针移动（客户区整数坐标）。
pub const VM_INPUT_POINTER_MOVED: u8 = 1;
/// `SessionVmInput.kind`：鼠标按键。
pub const VM_INPUT_MOUSE: u8 = 2;
/// `SessionVmInput.kind`：滚轮。
pub const VM_INPUT_WHEEL: u8 = 3;
/// `SessionVmInput.kind`：触摸触点。
pub const VM_INPUT_TOUCH: u8 = 4;
/// `SessionVmInput.kind`：客户区尺寸变化（对齐事件方向 `VIE_RESIZED`）。
pub const VM_INPUT_RESIZED: u8 = 5;
/// `SessionVmInput.kind`：IME 提交文本（对齐事件方向 `VIE_IME_COMMIT`）。
pub const VM_INPUT_IME_COMMIT: u8 = 6;
/// `SessionVmInput.kind`：窗口焦点（对齐事件方向 `VIE_FOCUSED`）。
pub const VM_INPUT_FOCUSED: u8 = 7;

/// `OP_SESSION_FEED_VM` 载荷：归一输入事件标签联合（经 `Session::feed_vm_event` 直喂等待状态机）。
///
/// 按 `kind` 只编码对应字段子集（其余字段为 `Default`，线上不占字节）：
/// - `KEY(0)`：`key:u32`(Win32 VK 0..255)、`modifiers:u8`(bit0 Shift/bit1 Ctrl/bit2 Alt)、
///   `state:u8`(0 按下/1 抬起)、`repeat:u8`、`text:Text`(UTF-16)。
/// - `POINTER_MOVED(1)`：`x:i32`、`y:i32`。
/// - `MOUSE(2)`：`state:u8`、`button:u8`(0 Left/1 Right/2 Middle/3 Back/4 Forward/5 Other)、
///   `button_code:u16`(Other 原始码)。
/// - `WHEEL(3)`：`delta_x:f64`、`delta_y:f64`、`unit:u8`(0 Line/1 Pixel)。
/// - `TOUCH(4)`：`state:u8`(phase：0 Started/1 Moved/2 Ended/3 Cancelled)、`touch_id:u64`、`x:i32`、`y:i32`。
/// - `RESIZED(5)`：`width:u32`、`height:u32`（客户区像素）。
/// - `IME_COMMIT(6)`：`text:Text`（UTF-16 提交文本）。
/// - `FOCUSED(7)`：`state:u8`（0 失焦 / 1 获焦）。
#[derive(Debug, Clone, Default)]
pub struct SessionVmInput {
    /// 事件种类（`VM_INPUT_*`）。
    pub kind: u8,
    /// 事件时间戳（毫秒；喂等待状态机时钟）。
    pub now_ms: u64,
    /// Key：Win32 虚拟键码（0..=255）。
    pub key: u32,
    /// Key：修饰键位掩码（bit0 Shift / bit1 Control / bit2 Alt）。
    pub modifiers: u8,
    /// Key/Mouse：0=Pressed，1=Released；Touch 时复用为 phase。
    pub state: u8,
    /// Key：按住重复标志。
    pub repeat: u8,
    /// Key：本次按键文本（UTF-16 code units）。
    pub text: Text,
    /// Pointer/Touch：客户区 x（整数像素）。
    pub x: i32,
    /// Pointer/Touch：客户区 y（整数像素）。
    pub y: i32,
    /// Mouse：按键（0..4 标准键，5=Other）。
    pub button: u8,
    /// Mouse：`button=5` 时的原始按键码。
    pub button_code: u16,
    /// Wheel：水平增量。
    pub delta_x: f64,
    /// Wheel：垂直增量。
    pub delta_y: f64,
    /// Wheel：单位（0 Line / 1 Pixel）。
    pub unit: u8,
    /// Touch：触点标识（多指区分）。
    pub touch_id: u64,
    /// Resized：客户区宽（像素）。
    pub width: u32,
    /// Resized：客户区高（像素）。
    pub height: u32,
}

// f64 不实现 `Eq`（NaN），但 `Cmd` 枚举要求 `Eq`；滚轮增量来自壳层有限值（非有限已在
// rusera-vm-input 归一为 0），这里按位模式比较以满足协议枚举的 `Eq` 契约（含 NaN 位模式自反）。
impl PartialEq for SessionVmInput {
    fn eq(&self, other: &Self) -> bool {
        self.kind == other.kind
            && self.now_ms == other.now_ms
            && self.key == other.key
            && self.modifiers == other.modifiers
            && self.state == other.state
            && self.repeat == other.repeat
            && self.text == other.text
            && self.x == other.x
            && self.y == other.y
            && self.button == other.button
            && self.button_code == other.button_code
            && self.delta_x.to_bits() == other.delta_x.to_bits()
            && self.delta_y.to_bits() == other.delta_y.to_bits()
            && self.unit == other.unit
            && self.touch_id == other.touch_id
            && self.width == other.width
            && self.height == other.height
    }
}

impl Eq for SessionVmInput {}

impl SessionVmInput {
    /// 编码载荷到 `out`（按 `kind` 写对应字段子集）。
    pub fn encode_into<O: WireOut + ?Sized>(&self, out: &mut O) -> Result<(), WireError> {
        out.put_u8(self.kind);
        out.put_u64(self.now_ms);
        match self.kind {
            VM_INPUT_KEY => {
                out.put_u32(self.key);
                out.put_u8(self.modifiers);
                out.put_u8(self.state);
                out.put_u8(self.repeat);
                put_text(out, &self.text)?;
            }
            VM_INPUT_POINTER_MOVED => {
                out.put_i32(self.x);
                out.put_i32(self.y);
            }
            VM_INPUT_MOUSE => {
                out.put_u8(self.state);
                out.put_u8(self.button);
                out.put_u16(self.button_code);
            }
            VM_INPUT_WHEEL => {
                out.put_f64(self.delta_x);
                out.put_f64(self.delta_y);
                out.put_u8(self.unit);
            }
            VM_INPUT_TOUCH => {
                out.put_u8(self.state);
                out.put_u64(self.touch_id);
                out.put_i32(self.x);
                out.put_i32(self.y);
            }
            VM_INPUT_RESIZED => {
                out.put_u32(self.width);
                out.put_u32(self.height);
            }
            VM_INPUT_IME_COMMIT => {
                put_text(out, &self.text)?;
            }
            VM_INPUT_FOCUSED => {
                out.put_u8(self.state);
            }
            other => {
                return Err(WireError::InvalidTag {
                    field: "SessionVmInput.kind",
                    value: other as u32,
                });
            }
        }
        Ok(())
    }

    /// 编码成载荷字节。
    pub fn encode(&self) -> Result<Vec<u8>, WireError> {
        let mut out = Vec::new();
        self.encode_into(&mut out)?;
        Ok(out)
    }

    /// 解码载荷（按 `kind` 读对应字段子集；未知 kind 报 `InvalidTag`）。
    pub fn decode(buf: &[u8]) -> Result<Self, WireError> {
        let mut r = Reader::new(buf);
        let kind = r.read_u8()?;
        let now_ms = r.read_u64()?;
        let mut s = Self {
            kind,
            now_ms,
            ..Self::default()
        };
        match kind {
            VM_INPUT_KEY => {
                s.key = r.read_u32()?;
                s.modifiers = r.read_u8()?;
                s.state = r.read_u8()?;
                s.repeat = r.read_u8()?;
                s.text = r.read_text_vec()?;
            }
            VM_INPUT_POINTER_MOVED => {
                s.x = r.read_i32()?;
                s.y = r.read_i32()?;
            }
            VM_INPUT_MOUSE => {
                s.state = r.read_u8()?;
                s.button = r.read_u8()?;
                s.button_code = r.read_u16()?;
            }
            VM_INPUT_WHEEL => {
                s.delta_x = r.read_f64()?;
                s.delta_y = r.read_f64()?;
                s.unit = r.read_u8()?;
            }
            VM_INPUT_TOUCH => {
                s.state = r.read_u8()?;
                s.touch_id = r.read_u64()?;
                s.x = r.read_i32()?;
                s.y = r.read_i32()?;
            }
            VM_INPUT_RESIZED => {
                s.width = r.read_u32()?;
                s.height = r.read_u32()?;
            }
            VM_INPUT_IME_COMMIT => {
                s.text = r.read_text_vec()?;
            }
            VM_INPUT_FOCUSED => {
                s.state = r.read_u8()?;
            }
            other => {
                return Err(WireError::InvalidTag {
                    field: "SessionVmInput.kind",
                    value: other as u32,
                });
            }
        }
        r.finish()?;
        Ok(s)
    }
}

/// `OP_SESSION_EXPORT_SNAPSHOT`（19，空请求载荷）：导出会话内存快照 blob（纯内存，无文件 IO）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SessionExportSnapshot;

impl SessionExportSnapshot {
    /// 编码载荷（空）。
    pub fn encode_into<O: WireOut + ?Sized>(&self, _out: &mut O) -> Result<(), WireError> {
        Ok(())
    }

    /// 编码成空载荷字节（返回空 `Vec` 恒不失败：没有字段、长度前缀或标签需要校验；
    /// 请求信封继续用 [`Cmd::request`] 的 `Result` 报告其他字段/长度错误）。
    pub fn encode(&self) -> Vec<u8> {
        Vec::new()
    }

    /// 解码空载荷（拒绝多余字节）。
    pub fn decode(buf: &[u8]) -> Result<Self, WireError> {
        Reader::new(buf).finish()?;
        Ok(Self)
    }
}

/// `OP_SESSION_IMPORT_SNAPSHOT`（20）：导入会话内存快照 blob（`u32 len` + 原始字节）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionImportSnapshot {
    /// 快照原始字节（`Session::export_snapshot` 产出）。
    pub bytes: Vec<u8>,
}

impl SessionImportSnapshot {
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

/// `OP_SETTINGS_SNAPSHOT`（25）：`{ factory_config: Blob }` —— 随包出厂 `emuera.config` 的原始字节。
///
/// 空 blob = 没有出厂资产（重置目标全走 `ConfigSpec.defaultValue` 回落）。
/// 回复是 `REPLY_SETTINGS`：载荷一段 blob，字节布局由 `rusera-vm-config::settings_wire` 定义。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SettingsSnapshotReq {
    /// 出厂配置字节（APK assets 里的 `emuera.config`，原样传，不在 Kotlin 侧解析）。
    pub factory_config: Vec<u8>,
}

impl SettingsSnapshotReq {
    /// 编码载荷到 `out`（blob 长度前缀 + 字节）。
    pub fn encode_into<O: WireOut + ?Sized>(&self, out: &mut O) -> Result<(), WireError> {
        out.put_blob(&self.factory_config)
    }

    /// 编码成载荷字节。
    pub fn encode(&self) -> Result<Vec<u8>, WireError> {
        let mut out = Vec::new();
        self.encode_into(&mut out)?;
        Ok(out)
    }

    /// 解码载荷（必须恰好是一个 `Blob`）。
    pub fn decode(buf: &[u8]) -> Result<Self, WireError> {
        let mut r = Reader::new(buf);
        let factory_config = r.read_blob()?.to_vec();
        r.finish()?;
        Ok(Self { factory_config })
    }
}

/// `OP_SETTINGS_APPLY`（26）：`{ key: Text, value: Text }` —— 设置页一次文本提交。
///
/// `key` 认三种形态（枚举成员名 / 原文标签 / 英文标签大写），判定归 Rust（`SettingsModel.kt:762-765`）。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SettingsApply {
    /// 条目 id 或任一标签形态。
    pub key: Text,
    /// 玩家输入的原文（不 Trim，Trim 口径归解析层）。
    pub value: Text,
}

impl SettingsApply {
    /// 编码载荷到 `out`。
    pub fn encode_into<O: WireOut + ?Sized>(&self, out: &mut O) -> Result<(), WireError> {
        put_text(out, &self.key)?;
        put_text(out, &self.value)?;
        Ok(())
    }

    /// 编码成载荷字节。
    pub fn encode(&self) -> Result<Vec<u8>, WireError> {
        let mut out = Vec::new();
        self.encode_into(&mut out)?;
        Ok(out)
    }

    /// 解码载荷（两段 `Text`）。
    pub fn decode(buf: &[u8]) -> Result<Self, WireError> {
        let mut r = Reader::new(buf);
        let key = r.read_text_vec()?;
        let value = r.read_text_vec()?;
        r.finish()?;
        Ok(Self { key, value })
    }
}

/// `OP_SETTINGS_RESET`（27）：`{ scope: u8 }` —— 重置范围码（0 = 只读组不重置 / 1 = 出厂组）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SettingsReset {
    /// 重置范围码（0 只读组 / 1 出厂组；其他值解码即拒）。
    pub scope: u8,
}

impl SettingsReset {
    /// 编码载荷到 `out`。
    pub fn encode_into<O: WireOut + ?Sized>(&self, out: &mut O) -> Result<(), WireError> {
        if self.scope > 1 {
            return Err(WireError::InvalidTag {
                field: "SettingsReset.scope",
                value: self.scope as u32,
            });
        }
        out.put_u8(self.scope);
        Ok(())
    }

    /// 编码成载荷字节。
    pub fn encode(&self) -> Result<Vec<u8>, WireError> {
        let mut out = Vec::with_capacity(1);
        self.encode_into(&mut out)?;
        Ok(out)
    }

    /// 解码载荷（单字节，只认 0/1）。
    pub fn decode(buf: &[u8]) -> Result<Self, WireError> {
        let mut r = Reader::new(buf);
        let scope = r.read_u8()?;
        r.finish()?;
        if scope > 1 {
            return Err(WireError::InvalidTag {
                field: "SettingsReset.scope",
                value: scope as u32,
            });
        }
        Ok(Self { scope })
    }
}

/// `OP_SETTINGS_SAVE`（28，空载荷）：把设置会话合并写回 `<gameRoot>/emuera.config`。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SettingsSaveReq;

impl SettingsSaveReq {
    /// 编码载荷（空）。
    pub fn encode_into<O: WireOut + ?Sized>(&self, _out: &mut O) -> Result<(), WireError> {
        Ok(())
    }

    /// 编码成空载荷字节。
    pub fn encode(&self) -> Result<Vec<u8>, WireError> {
        Ok(Vec::new())
    }

    /// 解码空载荷（拒绝多余字节）。
    pub fn decode(buf: &[u8]) -> Result<Self, WireError> {
        Reader::new(buf).finish()?;
        Ok(Self)
    }
}

/// `OP_SETTINGS_DISCARD`（29，空载荷）：丢弃未保存改动，回滚到会话基线。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SettingsDiscardReq;

impl SettingsDiscardReq {
    /// 编码载荷（空）。
    pub fn encode_into<O: WireOut + ?Sized>(&self, _out: &mut O) -> Result<(), WireError> {
        Ok(())
    }

    /// 编码成空载荷字节。
    pub fn encode(&self) -> Result<Vec<u8>, WireError> {
        Ok(Vec::new())
    }

    /// 解码空载荷（拒绝多余字节）。
    pub fn decode(buf: &[u8]) -> Result<Self, WireError> {
        Reader::new(buf).finish()?;
        Ok(Self)
    }
}

/// 命令表唯一真相：一行同时生成枚举、op 取值、载荷编解码、稳定名字与成功回复 tag。
/// 新增命令只改这一张表，不可能漏同步某一个 `match`。
macro_rules! define_cmds {
    (@entry $($input:tt)*) => {
        define_cmds!(@munch [out] [payload] [] [] [] [] [] $($input)*);
    };
    (@munch
        [$out:ident] [$payload_arg:ident]
        [$($enum_defs:tt)*] [$($op_arms:tt)*] [$($encode_arms:tt)*]
        [$($decode_arms:tt)*] [$($table_rows:tt)*]
        $(#[$doc:meta])* $variant:ident ($payload:ty) => ($op:ident, $name:literal, $reply_tag:ident);
        $($rest:tt)*
    ) => {
        define_cmds!(@munch
            [$out] [$payload_arg]
            [$($enum_defs)* $(#[$doc])* $variant($payload),]
            [$($op_arms)* Cmd::$variant(_) => $op,]
            [$($encode_arms)* Cmd::$variant(ref __payload) => __payload.encode_into($out),]
            [$($decode_arms)* $op => Ok(Cmd::$variant(<$payload>::decode($payload_arg)?)),]
            [$($table_rows)* ($op, $name, $reply_tag),]
            $($rest)*
        );
    };
    (@munch
        [$out:ident] [$payload_arg:ident]
        [$($enum_defs:tt)*] [$($op_arms:tt)*] [$($encode_arms:tt)*]
        [$($decode_arms:tt)*] [$($table_rows:tt)*]
        $(#[$doc:meta])* $variant:ident => ($op:ident, $name:literal, $reply_tag:ident);
        $($rest:tt)*
    ) => {
        define_cmds!(@munch
            [$out] [$payload_arg]
            [$($enum_defs)* $(#[$doc])* $variant,]
            [$($op_arms)* Cmd::$variant => $op,]
            [$($encode_arms)* Cmd::$variant => Ok(()),]
            [$($decode_arms)* $op => { Reader::new($payload_arg).finish()?; Ok(Cmd::$variant) },]
            [$($table_rows)* ($op, $name, $reply_tag),]
            $($rest)*
        );
    };
    (@munch
        [$out:ident] [$payload_arg:ident]
        [$($enum_defs:tt)*] [$($op_arms:tt)*] [$($encode_arms:tt)*]
        [$($decode_arms:tt)*] [$($table_rows:tt)*]
    ) => {
        /// 内核命令全集（wire op 1..=29）。
        #[derive(Debug, Clone, PartialEq, Eq)]
        pub enum Cmd {
            $($enum_defs)*
        }

        /// `(op, 稳定名字, 成功回复 tag)`；顺序即命令表声明顺序。
        pub const CMD_TABLE: &[(u32, &str, u32)] = &[$($table_rows)*];

        impl Cmd {
            /// 该命令对应的 `op` 常量。
            pub fn op(&self) -> u32 {
                match self {
                    $($op_arms)*
                }
            }

            /// 编码载荷到 `out`。
            pub fn encode_payload_into<O: WireOut + ?Sized>(
                &self,
                $out: &mut O,
            ) -> Result<(), WireError> {
                match self {
                    $($encode_arms)*
                }
            }

            /// 编码成载荷字节。
            pub fn encode_payload(&self) -> Result<Vec<u8>, WireError> {
                let mut out = Vec::new();
                self.encode_payload_into(&mut out)?;
                Ok(out)
            }

            /// 按 `op` 解码载荷；未知 op 报 [`WireError::UnknownOp`]，多余字节报 [`WireError::TrailingBytes`]。
            pub fn decode(op: u32, $payload_arg: &[u8]) -> Result<Self, WireError> {
                match op {
                    $($decode_arms)*
                    other => Err(WireError::UnknownOp { op: other }),
                }
            }

            /// 用当前 ABI 构造请求信封。
            pub fn request(&self) -> Result<Request, WireError> {
                Ok(Request::new(self.op(), self.encode_payload()?))
            }

            /// 用显式 ABI 构造请求信封。
            pub fn request_with_abi(
                &self,
                abi_major: u16,
                abi_minor: u16,
            ) -> Result<Request, WireError> {
                Ok(Request::with_abi(
                    abi_major,
                    abi_minor,
                    self.op(),
                    self.encode_payload()?,
                ))
            }

            /// 解码完整请求信封：信封格式 → ABI 校验 → op 载荷。
            ///
            /// 这是 `rusera_kernel_call` 的入参解码入口；错误经 [`WireError::status_code`] 映射状态码。
            pub fn decode_request(buf: &[u8]) -> Result<Cmd, WireError> {
                // 与 `Request::decode` 同一套校验，但载荷直接用借用的子切片解码，
                // 去掉 FFI 热路径上整份 payload 的一次 `to_vec()` 拷贝。
                let mut r = Reader::new(buf);
                let abi_major = r.read_u16()?;
                let abi_minor = r.read_u16()?;
                let op = r.read_u32()?;
                let len_at = r.position();
                let payload_len = r.read_u32()? as u64;
                let available = r.remaining() as u64;
                if payload_len > available {
                    return Err(WireError::LengthOverflow {
                        at: len_at,
                        declared: payload_len,
                        available,
                    });
                }
                let payload = r.read_bytes(payload_len as usize)?;
                r.finish()?;
                if abi_major != crate::ABI_MAJOR {
                    return Err(WireError::AbiMismatch {
                        got_major: abi_major,
                        got_minor: abi_minor,
                        expected_major: crate::ABI_MAJOR,
                        expected_minor: crate::ABI_MINOR,
                    });
                }
                Cmd::decode(op, payload)
            }
        }
    };
}

define_cmds!(@entry
    /// `OP_LOAD_ARTIFACT`（1）。
    LoadArtifact(LoadArtifact) => (OP_LOAD_ARTIFACT, "OP_LOAD_ARTIFACT", REPLY_LOAD);
    /// `OP_CALL_FUNCTION`（2）。
    CallFunction(CallFunction) => (OP_CALL_FUNCTION, "OP_CALL_FUNCTION", REPLY_STEP);
    /// `OP_STEP`（3）。
    Step(Step) => (OP_STEP, "OP_STEP", REPLY_STEP);
    /// `OP_GET_CONSOLE`（4）。
    GetConsole(GetConsole) => (OP_GET_CONSOLE, "OP_GET_CONSOLE", REPLY_CONSOLE);
    /// `OP_SET_HEAP_LIMIT`（5）。
    SetHeapLimit(SetHeapLimit) => (OP_SET_HEAP_LIMIT, "OP_SET_HEAP_LIMIT", REPLY_EMPTY);
    /// `OP_STATS`（6，空载荷）。
    Stats => (OP_STATS, "OP_STATS", REPLY_STATS);
    /// `OP_SESSION_LOAD`（7）。
    SessionLoad(SessionLoad) => (OP_SESSION_LOAD, "OP_SESSION_LOAD", REPLY_SESSION_STATE);
    /// `OP_SESSION_TICK`（8，载荷复用 [`Step`]）。
    SessionTick(Step) => (OP_SESSION_TICK, "OP_SESSION_TICK", REPLY_SESSION_STATE);
    /// `OP_SESSION_INPUT`（9）。
    SessionInput(SessionInput) => (OP_SESSION_INPUT, "OP_SESSION_INPUT", REPLY_SESSION_STATE);
    /// `OP_SESSION_CONSOLE`（10，载荷复用 [`GetConsole`]）。
    SessionConsole(GetConsole) => (OP_SESSION_CONSOLE, "OP_SESSION_CONSOLE", REPLY_CONSOLE);
    /// `OP_SESSION_ABORT`（11，空载荷）。
    SessionAbort => (OP_SESSION_ABORT, "OP_SESSION_ABORT", REPLY_EMPTY);
    /// `OP_SESSION_CONFIG`（12）。
    SessionConfig(SessionConfig) => (OP_SESSION_CONFIG, "OP_SESSION_CONFIG", REPLY_EMPTY);
    /// `OP_SESSION_CALL`（13，载荷复用 [`CallFunction`]）。
    SessionCall(CallFunction) => (OP_SESSION_CALL, "OP_SESSION_CALL", REPLY_SESSION_STATE);
    /// `OP_SESSION_SAVE_SNAPSHOT`（14）。
    SessionSaveSnapshot(SessionSaveSnapshot) => (OP_SESSION_SAVE_SNAPSHOT, "OP_SESSION_SAVE_SNAPSHOT", REPLY_EMPTY);
    /// `OP_SESSION_RESTORE_SNAPSHOT`（15）。
    SessionRestoreSnapshot(SessionRestoreSnapshot) => (OP_SESSION_RESTORE_SNAPSHOT, "OP_SESSION_RESTORE_SNAPSHOT", REPLY_EMPTY);
    /// `OP_SESSION_SAVE_SLOT`（16）。
    SessionSaveSlot(SessionSaveSlot) => (OP_SESSION_SAVE_SLOT, "OP_SESSION_SAVE_SLOT", REPLY_EMPTY);
    /// `OP_SESSION_LOAD_SLOT`（17）。
    SessionLoadSlot(SessionLoadSlot) => (OP_SESSION_LOAD_SLOT, "OP_SESSION_LOAD_SLOT", REPLY_EMPTY);
    /// `OP_SESSION_FEED_VM`（18）。
    SessionFeedVm(SessionVmInput) => (OP_SESSION_FEED_VM, "OP_SESSION_FEED_VM", REPLY_SESSION_STATE);
    /// `OP_SESSION_EXPORT_SNAPSHOT`（19，空载荷）。
    SessionExportSnapshot(SessionExportSnapshot) => (OP_SESSION_EXPORT_SNAPSHOT, "OP_SESSION_EXPORT_SNAPSHOT", REPLY_SNAPSHOT_BLOB);
    /// `OP_SESSION_IMPORT_SNAPSHOT`（20）。
    SessionImportSnapshot(SessionImportSnapshot) => (OP_SESSION_IMPORT_SNAPSHOT, "OP_SESSION_IMPORT_SNAPSHOT", REPLY_EMPTY);
    /// `OP_SESSION_DISPLAY`（21，空载荷）。
    SessionDisplay => (OP_SESSION_DISPLAY, "OP_SESSION_DISPLAY", REPLY_DISPLAY);
    /// `OP_SESSION_STATE`（22，空载荷）。
    SessionState => (OP_SESSION_STATE, "OP_SESSION_STATE", REPLY_SESSION_STATE);
    /// `OP_SESSION_TEXT_BOX`（23）。
    SessionTextBox(SessionTextBox) => (OP_SESSION_TEXT_BOX, "OP_SESSION_TEXT_BOX", REPLY_EMPTY);
    /// `OP_SESSION_INPUT_VALUE`（24）。
    SessionInputValue(SessionInputValue) => (OP_SESSION_INPUT_VALUE, "OP_SESSION_INPUT_VALUE", REPLY_SESSION_STATE);
    /// `OP_SETTINGS_SNAPSHOT`（25）：设置面板全幅快照（Rust 单一真相）。
    SettingsSnapshot(SettingsSnapshotReq) => (OP_SETTINGS_SNAPSHOT, "OP_SETTINGS_SNAPSHOT", REPLY_SETTINGS);
    /// `OP_SETTINGS_APPLY`（26）：一次文本提交（校验结果与拒因归 Rust）。
    SettingsApply(SettingsApply) => (OP_SETTINGS_APPLY, "OP_SETTINGS_APPLY", REPLY_SETTINGS);
    /// `OP_SETTINGS_RESET`（27）：按范围重置。
    SettingsReset(SettingsReset) => (OP_SETTINGS_RESET, "OP_SETTINGS_RESET", REPLY_SETTINGS);
    /// `OP_SETTINGS_SAVE`（28，空载荷）：合并写回 `emuera.config`。
    SettingsSave(SettingsSaveReq) => (OP_SETTINGS_SAVE, "OP_SETTINGS_SAVE", REPLY_SETTINGS);
    /// `OP_SETTINGS_DISCARD`（29，空载荷）：丢弃未保存改动。
    SettingsDiscard(SettingsDiscardReq) => (OP_SETTINGS_DISCARD, "OP_SETTINGS_DISCARD", REPLY_SETTINGS);
);

/// `op` 的稳定名字（诊断用）；未知 op 给 `"OP_UNKNOWN"`。
pub fn op_name(op: u32) -> &'static str {
    CMD_TABLE
        .iter()
        .find(|(candidate, _, _)| *candidate == op)
        .map(|(_, name, _)| *name)
        .unwrap_or("OP_UNKNOWN")
}

/// `op` 对应的成功回复 tag；未知 op 给 `None`（与 [`CMD_TABLE`] 同源）。
pub fn reply_tag_for_op(op: u32) -> Option<u32> {
    CMD_TABLE
        .iter()
        .find(|(candidate, _, _)| *candidate == op)
        .map(|(_, _, tag)| *tag)
}

#[cfg(test)]
mod command_table_tests {
    use super::*;
    use crate::ABI_MAJOR;

    #[test]
    fn command_table_has_unique_contiguous_ops_and_reply_tags() {
        assert_eq!(CMD_TABLE.len(), 29);
        for (idx, (op, name, tag)) in CMD_TABLE.iter().enumerate() {
            assert_eq!(*op, idx as u32 + 1, "ops must be contiguous from 1");
            assert_eq!(op_name(*op), *name);
            assert_eq!(reply_tag_for_op(*op), Some(*tag));
            assert!(CMD_TABLE[..idx].iter().all(|(_, prev, _)| prev != name));
        }
        assert_eq!(op_name(0), "OP_UNKNOWN");
        assert_eq!(reply_tag_for_op(30), None);
    }

    #[test]
    fn decode_rejects_corrupt_envelope_without_changing_error_semantics() {
        let mut bad = Vec::new();
        bad.extend_from_slice(&ABI_MAJOR.to_le_bytes());
        bad.extend_from_slice(&0u16.to_le_bytes());
        bad.extend_from_slice(&OP_STATS.to_le_bytes());
        bad.extend_from_slice(&100u32.to_le_bytes());
        assert!(matches!(
            Cmd::decode_request(&bad),
            Err(WireError::LengthOverflow { .. })
        ));
        bad[..2].copy_from_slice(&(ABI_MAJOR + 1).to_le_bytes());
        bad[8..12].copy_from_slice(&0u32.to_le_bytes());
        bad.truncate(12);
        assert!(matches!(
            Cmd::decode_request(&bad),
            Err(WireError::AbiMismatch { .. })
        ));
    }

    #[test]
    fn input_value_pointer_tail_is_optional_and_backward_compatible() {
        let base = SessionInputValue {
            kind: INPUT_VALUE_PRIMITIVE,
            value: 4242,
            pointer: None,
        };
        let bytes = base.encode().unwrap();
        assert_eq!(bytes.len(), 9, "legacy wire remains exactly 9 bytes");
        assert_eq!(SessionInputValue::decode(&bytes).unwrap(), base);

        let extended = SessionInputValue {
            kind: INPUT_VALUE_PRIMITIVE,
            value: 4242,
            pointer: Some(InputPointerWire {
                client_x: -12,
                client_y_from_top: 345,
                client_height_px: 1080,
                ..Default::default()
            }),
        };
        let bytes = extended.encode().unwrap();
        assert_eq!(bytes.len(), 22);
        assert_eq!(bytes[9], 1);
        assert!(bytes[22..].is_empty());
        let decoded = SessionInputValue::decode(&bytes).unwrap();
        assert_eq!(decoded, extended);
        assert_eq!(
            decoded.pointer.unwrap().mouse_button_bits,
            INPUT_MOUSE_BUTTON_LEFT_BITS,
            "legacy extended marker 1 defaults to left button"
        );
        let mut bad = bytes.clone();
        bad[9] = 3;
        assert!(matches!(
            SessionInputValue::decode(&bad),
            Err(WireError::InvalidTag {
                field: "SessionInputValue.pointer_marker",
                value: 3,
                ..
            })
        ));
    }

    #[test]
    fn pointer_marker2_carries_nondefault_button_bits_and_rejects_truncation() {
        let right = SessionInputValue {
            kind: INPUT_VALUE_PRIMITIVE,
            value: 0x00FF00A5,
            pointer: Some(InputPointerWire {
                client_x: 120,
                client_y_from_top: 300,
                client_height_px: 900,
                mouse_button_bits: INPUT_MOUSE_BUTTON_RIGHT_BITS,
            }),
        };
        let bytes = right.encode().unwrap();
        assert_eq!(
            bytes.len(),
            30,
            "9B value + marker + coords + i64 button bits"
        );
        assert_eq!(bytes[9], 2);
        assert_eq!(&bytes[22..30], &INPUT_MOUSE_BUTTON_RIGHT_BITS.to_le_bytes());
        assert_eq!(SessionInputValue::decode(&bytes).unwrap(), right);
        assert!(SessionInputValue::decode(&bytes[..29]).is_err());

        // marker 2 也可显式携带左键（非规范但可读）；重新编码归一到兼容的 22B marker 1。
        let explicit_left = SessionInputValue {
            kind: INPUT_VALUE_PRIMITIVE,
            value: 7,
            pointer: Some(InputPointerWire {
                mouse_button_bits: INPUT_MOUSE_BUTTON_LEFT_BITS,
                ..Default::default()
            }),
        };
        let canonical = explicit_left.encode().unwrap();
        assert_eq!(canonical.len(), 22);
        assert_eq!(canonical[9], 1);
        assert_eq!(
            SessionInputValue::decode(&canonical).unwrap(),
            explicit_left
        );
    }
}
