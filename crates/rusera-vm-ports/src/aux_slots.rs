//! aux 槽名跨语言单源（RA2-B / RECON-APP-CORE-356.md 接线 4）。
//!
//! 这六个名字是 `RuntimeAux`（`store.aux`）的字符串键：Kotlin 侧常量定义在
//! core-vm 的 `host/GraphicsBuffer.kt`、`audio/SoundChannelTable.kt`、
//! `fn/EntityMethods.kt`、`fn/GraphicsMethods.kt`；Rust 侧容器见
//! `rusera-vm-host::w25_l4::runtime_aux::RuntimeAux`（同为字符串键）。
//! 两边各写一份字面量就会「写入成功、读出为空」：本模块是 Rust 侧唯一真相，
//! 经 `dump_aux_slots` 示例（或 `python devtools/gen_aux_slots.py`）导出到
//! `tools/kernel-oracle/aux-slots.tsv`，由 `AuxSlotContractTest` 逐条对账 Kotlin 常量。
//!
//! 改动任何一项：改这里 → 跑 `python devtools/gen_aux_slots.py` 重生成 TSV → 同步 Kotlin 常量。

/// `store.aux` 图形池（`GraphicsPool`）槽名。
///
/// 写侧 = 语句层 `GraphicsMethods.gfx()`；读侧 = 宿主内存回收/快照/渲染取帧。
/// 对应 Kotlin `com.rusera.port.core.host.GRAPHICS_SLOT`（`GraphicsBuffer.kt:2282`）。
pub const GRAPHICS_SLOT: &str = "gfx";

/// `store.aux` 位图缓冲池（`CbgPool`）槽名。
///
/// 对应 Kotlin `com.rusera.port.core.host.CBG_SLOT`（`GraphicsBuffer.kt:2285`）。
pub const CBG_SLOT: &str = "cbg";

/// `store.aux` 精灵池（`SpritePool`）槽名。
///
/// `platform` / `render` 的 `SLOT_SPRITE` 都转引 Kotlin core 常量，不再各自复述。
/// 对应 Kotlin `com.rusera.port.core.host.SPRITE_SLOT`（`GraphicsBuffer.kt:2294`）。
pub const SPRITE_SLOT: &str = "sprite";

/// 每 VM 一份声道表（`SoundChannelTable`）槽名。
///
/// 会话级状态挂 `store.aux`（禁静态字段）；BGM 与音效共用同一张表。
/// 对应 Kotlin `com.rusera.port.core.audio.AUDIO_CHANNEL_SLOT`（`SoundChannelTable.kt:292`）。
pub const AUDIO_CHANNEL_SLOT: &str = "audio.channels";

/// 会话级 `EntityRuntime` 装配槽名（entity 族前缀）。
///
/// 写侧唯一生产点 = app `ModRuntimeAssembly.attach` 开态尾段；读侧 `entityRuntimeOf`
/// 只 peek 不建槽，槽缺席即「未装配」。
/// 对应 Kotlin `com.rusera.port.core.fn.ENTITY_RUNTIME_SLOT`（`EntityMethods.kt:59`）。
pub const ENTITY_RUNTIME_SLOT: &str = "entity.runtime";

/// 图片装载串级测量（`ImageLoadTrace`）槽名。
///
/// 语句层 `GraphicsMethods` 写入；宿主 `GameHost` 回读诊断计数。
/// 对应 Kotlin `com.rusera.port.core.fn.IMAGE_LOAD_TRACE_SLOT`（`GraphicsMethods.kt:2177`）。
pub const IMAGE_LOAD_TRACE_SLOT: &str = "gfx-load-trace";

/// 导出表的固定顺序：按 `NAME` 字典序（ASCII 码点升序）排列。
///
/// `NAME` = Kotlin 常量名，也是 TSV 第一列；`VALUE` = 槽名字符串，TSV 第二列。
/// TSV 格式契约（生成器与 Kotlin 解析器共同遵守）：无表头、每行 `NAME<TAB>VALUE`、
/// 行尾 `\n`（LF）、按 NAME 字典序升序、文件末尾恰好一个换行、共 6 条。
pub const AUX_SLOTS: &[(&str, &str)] = &[
    ("AUDIO_CHANNEL_SLOT", AUDIO_CHANNEL_SLOT),
    ("CBG_SLOT", CBG_SLOT),
    ("ENTITY_RUNTIME_SLOT", ENTITY_RUNTIME_SLOT),
    ("GRAPHICS_SLOT", GRAPHICS_SLOT),
    ("IMAGE_LOAD_TRACE_SLOT", IMAGE_LOAD_TRACE_SLOT),
    ("SPRITE_SLOT", SPRITE_SLOT),
];

/// 渲染 TSV：无表头，每行 `NAME\tVALUE`，按 NAME 字典序，LF 结尾且末尾恰好一个换行。
pub fn tsv() -> String {
    let mut out = String::new();
    for (name, value) in AUX_SLOTS {
        out.push_str(name);
        out.push('\t');
        out.push_str(value);
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn table_covers_every_constant_with_unique_name() {
        let names: BTreeSet<&str> = AUX_SLOTS.iter().map(|(name, _)| *name).collect();
        assert_eq!(names.len(), AUX_SLOTS.len(), "NAME 列不得重复");
        assert_eq!(AUX_SLOTS.len(), 6);
        for (name, value) in AUX_SLOTS {
            assert!(!name.is_empty() && !value.is_empty());
            assert!(!value.contains('\t') && !value.contains('\n'));
        }
        assert!(AUX_SLOTS.contains(&("GRAPHICS_SLOT", GRAPHICS_SLOT)));
        assert!(AUX_SLOTS.contains(&("CBG_SLOT", CBG_SLOT)));
        assert!(AUX_SLOTS.contains(&("SPRITE_SLOT", SPRITE_SLOT)));
        assert!(AUX_SLOTS.contains(&("AUDIO_CHANNEL_SLOT", AUDIO_CHANNEL_SLOT)));
        assert!(AUX_SLOTS.contains(&("ENTITY_RUNTIME_SLOT", ENTITY_RUNTIME_SLOT)));
        assert!(AUX_SLOTS.contains(&("IMAGE_LOAD_TRACE_SLOT", IMAGE_LOAD_TRACE_SLOT)));
    }

    #[test]
    fn table_is_sorted_by_name_ascending() {
        for pair in AUX_SLOTS.windows(2) {
            assert!(pair[0].0 < pair[1].0, "AUX_SLOTS 必须按 NAME 字典序升序: {} !< {}", pair[0].0, pair[1].0);
        }
    }

    #[test]
    fn tsv_is_headerless_name_tab_value_lines() {
        let text = tsv();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), AUX_SLOTS.len());
        assert!(text.ends_with('\n'));
        assert!(!text.ends_with("\n\n"));
        for (line, (name, value)) in lines.iter().zip(AUX_SLOTS.iter()) {
            assert_eq!(*line, format!("{name}\t{value}"));
        }
    }
}
