//! [W25-L1] `apply_csv_names` 把 STR.csv（CSV 槽 10）的非空名字回填 STR 的 GStr1 列。
//!
//! 根因（W25-L2 first_diff=833）：槽 10 旧实现直接 `continue`，且其余槽只写
//! `Storage::Csv` 列族；STR 是 `Storage::GStr1`，导致 `STR:8069` 为空、`@STR_TR` 提前
//! `RETURNF ""`，地图按钮 title 地名空。
//!
//! 锚：C# `VariableData.cs:3414-3416`（`case 1: GetCsvNameList(__DUMMY_STR__).CopyTo(dataStringArray[1],0)`）；
//! Kotlin `VariableStore.kt:4285-4291`（`gStr1[STR]` 用 `csvTables[10]` 非空名 intern）。
//! 槽 10 名字表由 L3 装载段装入 `keywords.csv("STR")`；本测试直接注入表，钉住 L1 回填。
#![forbid(unsafe_code)]

use rusera_vm_exec::{
    ExecConfig, FuncMeta, KernelExec, KeywordTable, KeywordTables, OP_RETURN, ProgramBuilder, Site,
};

fn minimal_image() -> rusera_vm_exec::FlatImage {
    let mut b = ProgramBuilder::new();
    let z = b.int_const(0);
    b.add_stmt(OP_RETURN, Site::Return { expr: z });
    let m = FuncMeta {
        name: "MAIN".to_string(),
        entry: 0,
        end: 1,
        local_int: 0,
        local_str: 0,
        arg_int: 0,
        arg_str: 0,
        int_required: 0,
        str_required: 0,
        int_defaults: Vec::new(),
        str_defaults: Vec::new(),
    };
    b.add_func(m);
    b.finish().expect("valid image")
}

#[test]
fn apply_csv_names_backfills_str_gstr1_from_slot10_table() {
    let mut exec = KernelExec::new(minimal_image(), ExecConfig::default());

    let mut tables = KeywordTables::new();
    let mut str_table = KeywordTable::new();
    str_table.insert_name(1, "テスト地名");
    tables.set_csv("STR", str_table);
    exec.set_keyword_tables(tables);

    exec.apply_csv_names().expect("apply_csv_names");

    let store = exec.system_store();
    let str_id = store.resolve("STR").expect("STR system def exists");
    let value = store.read_str_def(str_id, &[1]).expect("STR:1 backfilled");
    assert_eq!(value.to_string(), "テスト地名");
}
