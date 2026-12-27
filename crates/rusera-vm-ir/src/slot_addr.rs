//! 槽操作数（`SLOT_REL` / `SLOT_ABS`）编码工具（移植自 `core/code/Instruction.kt:81-127`
//! 的 `SlotAddr`）。
//!
//! 槽号空间分两段：帧内槽（每个调用帧独立）与全局槽（全 VM 唯一），物理上存放在不同
//! 数组里，靠 bit31 区分；`NONE` 另取 `0xFFFFFFFF`（即 -1），只用于可缺省操作数。

/// 槽操作数编码命名空间（Kotlin `object SlotAddr`）。
/// 锚：`code/Instruction.kt:81-127`。
pub struct SlotAddr;

impl SlotAddr {
    /// 全局槽标志位（bit31）。锚：`code/Instruction.kt:83`。
    pub const ABS_BIT: i32 = i32::MIN;
    /// “无此操作数”哨兵（0xFFFFFFFF），用于可缺省的槽（如 `_RET` 的返回槽）。
    /// 锚：`code/Instruction.kt:86`。
    pub const NONE: i32 = -1;
    /// 合法全局槽号上界（含）。`slot or ABS_BIT` 在 `slot == i32::MAX` 时恰好得到
    /// `0xFFFFFFFF` 即 [`Self::NONE`] 哨兵，故真实全局槽只允许 `0..=i32::MAX-1`。
    /// 锚：`code/Instruction.kt:97`。
    pub const MAX_GLOBAL_SLOT: i32 = i32::MAX - 1;

    /// 全局槽号 → 操作数编码。锚：`code/Instruction.kt:100-106`。
    pub fn global(slot: i32) -> Result<i32, String> {
        if !(0..=Self::MAX_GLOBAL_SLOT).contains(&slot) {
            return Err(format!(
                "全局槽号越界: {slot}（合法范围 0..{}；0x7FFFFFFF 编码后等于 NONE 哨兵）",
                Self::MAX_GLOBAL_SLOT
            ));
        }
        Ok(slot | Self::ABS_BIT)
    }

    /// 局部槽号 → 操作数编码（帧内槽本来就是非负数）。锚：`code/Instruction.kt:109-112`。
    pub fn local(slot: i32) -> Result<i32, String> {
        if slot < 0 {
            return Err(format!("局部槽号不能为负: {slot}"));
        }
        Ok(slot)
    }

    /// 是否全局槽编码（`raw < 0` 且不是 NONE 哨兵）。锚：`code/Instruction.kt:114`。
    pub fn is_global(raw: i32) -> bool {
        raw < 0 && raw != Self::NONE
    }

    /// 是否 NONE 哨兵。锚：`code/Instruction.kt:116`。
    pub fn is_none(raw: i32) -> bool {
        raw == Self::NONE
    }

    /// 去掉标志位后的槽号（调用方需先用 [`Self::is_global`] 判断）。
    /// 锚：`code/Instruction.kt:119`。
    pub fn index(raw: i32) -> i32 {
        raw & !Self::ABS_BIT
    }

    /// 人类可读形式：`R3` / `G7` / `none`。锚：`code/Instruction.kt:122-126`。
    pub fn format(raw: i32) -> String {
        if Self::is_none(raw) {
            "none".to_string()
        } else if Self::is_global(raw) {
            format!("G{}", Self::index(raw))
        } else {
            format!("R{raw}")
        }
    }
}
