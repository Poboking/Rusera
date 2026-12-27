//! JNI `parseMeta` 返回数组的**唯一槽位布局表**（Rust 侧导出源）。
//!
//! Kotlin 读侧 `core-vm/.../nativevm/NativeBootMetaLayout.kt` 的
//! `META_SLOT_*` / `META_HEAD_*` 是此表的镜像；修改本文件后运行
//! `python crates/vm-native/tools/gen_meta_slots.py --check`，
//! 需要更新 Kotlin 时用 `--emit-kotlin` 输出规范片段，再走 core-vm 的改动评审。
//!
//! `SLOT_NAMES[i]` 对应 JNI 数组下标 `i`；`COUNT` 必须与实际槽位数一致。

pub const STRINGS: usize = 0;
pub const HEADER: usize = 1;
pub const LABEL_SET_KEYS: usize = 2;
pub const LABEL_SET_OFF: usize = 3;
pub const LABEL_NAMES: usize = 4;
pub const LABEL_PCS: usize = 5;
pub const FILE_KEYS: usize = 6;
pub const FILE_VALUES: usize = 7;
pub const DATASEC_IDX: usize = 8;
pub const DATASEC_GROUP_OFF: usize = 9;
pub const GROUP_EXPR_OFF: usize = 10;
pub const GROUP_EXPR_IDS: usize = 11;
pub const NODE_TAG: usize = 12;
pub const NODE_LINE: usize = 13;
pub const NODE_COL: usize = 14;
pub const NODE_IVAL: usize = 15;
pub const NODE_STR1: usize = 16;
pub const NODE_STR2: usize = 17;
pub const NODE_AUX: usize = 18;
pub const NODE_CHILD_OFF: usize = 19;
pub const NODE_CHILD_CNT: usize = 20;
pub const CHILDREN: usize = 21;
pub const FUNCTIONS: usize = 22;
pub const GLOBAL_DIMS: usize = 23;
pub const PRIVATE_DIMS: usize = 24;
pub const PRIVATE_DIMS_DIMS: usize = 25;
pub const PRIVATE_DEF_INTS: usize = 26;
pub const PRIVATE_DEF_STR_IDS: usize = 27;
pub const PRIVATE_DEF_FLOAT_BITS: usize = 28;
pub const MACRO_KEYS: usize = 29;
pub const MACRO_VALUES: usize = 30;
pub const CONST_KEYS: usize = 31;
pub const CONST_VALUES: usize = 32;
pub const STR_CONST_KEYS: usize = 33;
pub const STR_CONST_VALUES: usize = 34;
pub const LOAD_WARN_FILE: usize = 35;
pub const LOAD_WARN_LINE: usize = 36;
pub const LOAD_WARN_MSG: usize = 37;
pub const PARAM_KEYS: usize = 38;
pub const PARAM_ARG_OFF: usize = 39;
pub const PARAM_ARG_NODES: usize = 40;
pub const METHOD_KEYS: usize = 41;
pub const METHOD_CODES: usize = 42;
/// 与 `PRIVATE_DIMS` 逐条对齐的 v3 权威 owner defIndex（-1 = 旧侧车无 `@owner`）。
pub const PRIVATE_OWNER_DEF_INDEX: usize = 43;
pub const COUNT: usize = 44;

/// JNI 数组规范顺序（`gen_meta_slots.py` 与 Rust 单测共用，不允许缺号/重名）。
pub const SLOT_NAMES: [&str; COUNT] = [
    "STRINGS",
    "HEADER",
    "LABEL_SET_KEYS",
    "LABEL_SET_OFF",
    "LABEL_NAMES",
    "LABEL_PCS",
    "FILE_KEYS",
    "FILE_VALUES",
    "DATASEC_IDX",
    "DATASEC_GROUP_OFF",
    "GROUP_EXPR_OFF",
    "GROUP_EXPR_IDS",
    "NODE_TAG",
    "NODE_LINE",
    "NODE_COL",
    "NODE_IVAL",
    "NODE_STR1",
    "NODE_STR2",
    "NODE_AUX",
    "NODE_CHILD_OFF",
    "NODE_CHILD_CNT",
    "CHILDREN",
    "FUNCTIONS",
    "GLOBAL_DIMS",
    "PRIVATE_DIMS",
    "PRIVATE_DIMS_DIMS",
    "PRIVATE_DEF_INTS",
    "PRIVATE_DEF_STR_IDS",
    "PRIVATE_DEF_FLOAT_BITS",
    "MACRO_KEYS",
    "MACRO_VALUES",
    "CONST_KEYS",
    "CONST_VALUES",
    "STR_CONST_KEYS",
    "STR_CONST_VALUES",
    "LOAD_WARN_FILE",
    "LOAD_WARN_LINE",
    "LOAD_WARN_MSG",
    "PARAM_KEYS",
    "PARAM_ARG_OFF",
    "PARAM_ARG_NODES",
    "METHOD_KEYS",
    "METHOD_CODES",
    "PRIVATE_OWNER_DEF_INDEX",
];

// meta header 四槽（JNI `Object[1]` 内 IntArray 的下标）。
pub const HEADER_ENGINE_TAG: usize = 0;
pub const HEADER_PROGRAM_SHA: usize = 1;
pub const HEADER_SYSTEM_SAVE: usize = 2;
pub const HEADER_LOAD_WARNINGS: usize = 3;
pub const HEADER_SLOTS: usize = 4;

/// `(Rust 导出名, Kotlin NativeBootMetaLayout 名, index)`；脚本以此核对两端。
pub const HEADER_EXPORT: [(&str, &str, usize); HEADER_SLOTS] = [
    ("HEADER_ENGINE_TAG", "META_HEAD_ENGINE", HEADER_ENGINE_TAG),
    ("HEADER_PROGRAM_SHA", "META_HEAD_SHA", HEADER_PROGRAM_SHA),
    (
        "HEADER_SYSTEM_SAVE",
        "META_HEAD_SYS_SAVE",
        HEADER_SYSTEM_SAVE,
    ),
    (
        "HEADER_LOAD_WARNINGS",
        "META_HEAD_WARN_PRESENT",
        HEADER_LOAD_WARNINGS,
    ),
];

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn meta_slot_export_is_dense_unique_and_fixed_at_44() {
        assert_eq!(COUNT, 44);
        assert_eq!(SLOT_NAMES.len(), COUNT);
        let mut seen = HashSet::new();
        for (index, name) in SLOT_NAMES.iter().enumerate() {
            assert!(seen.insert(*name), "duplicate slot name {name}");
            assert!(!name.is_empty());
            assert!(index < COUNT);
        }
        // 关键首尾/中间槽锚点：JNI 写入与 Kotlin 读取必须同下标。
        assert_eq!(SLOT_NAMES[STRINGS], "STRINGS");
        assert_eq!(SLOT_NAMES[HEADER], "HEADER");
        assert_eq!(SLOT_NAMES[FUNCTIONS], "FUNCTIONS");
        assert_eq!(SLOT_NAMES[PRIVATE_DEF_FLOAT_BITS], "PRIVATE_DEF_FLOAT_BITS");
        assert_eq!(SLOT_NAMES[METHOD_CODES], "METHOD_CODES");
        assert_eq!(SLOT_NAMES[COUNT - 1], "PRIVATE_OWNER_DEF_INDEX");
    }

    #[test]
    fn meta_header_export_pairs_rust_and_kotlin_names_with_explicit_indices() {
        assert_eq!(HEADER_SLOTS, 4);
        for (index, (rust_name, kotlin_name, value)) in HEADER_EXPORT.iter().enumerate() {
            assert_eq!(*value, index, "{rust_name}");
            assert!(rust_name.starts_with("HEADER_"));
            assert!(kotlin_name.starts_with("META_HEAD_"));
            assert!(!rust_name.is_empty() && !kotlin_name.is_empty());
        }
        assert_eq!(HEADER_EXPORT[HEADER_ENGINE_TAG].0, "HEADER_ENGINE_TAG");
        assert_eq!(HEADER_EXPORT[HEADER_PROGRAM_SHA].1, "META_HEAD_SHA");
        assert_eq!(HEADER_EXPORT[HEADER_SYSTEM_SAVE].1, "META_HEAD_SYS_SAVE");
        assert_eq!(
            HEADER_EXPORT[HEADER_LOAD_WARNINGS].1,
            "META_HEAD_WARN_PRESENT"
        );
    }
}
