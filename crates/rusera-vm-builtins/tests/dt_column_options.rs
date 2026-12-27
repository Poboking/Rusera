//! W22-L4 定向单测（builtins 层）：DT_COLUMN_OPTIONS 语句真实状态通路。
//!
//! C# 权威锚（`reference/emuera-cs/MinorShift.Emuera.GameProc.Function/FunctionIdentifier.cs:2539-2578`）：
//! - 缺表 → RESULT=-1（:2547）；缺列 → RESULT=0（:2552）；
//! - 成功路径只把 Default 写入列 `DefaultValue`（:2561-2574），不写 RESULT；
//! - 串/整类型校验（:2563-2566），int Default 经 ConvertInt 按列类型收敛（:2573）。
//!
//! 官方在缺表/缺列后仍解引用（:2549/:2554）会 NRE（`specs/isa.yaml:2551-2562` 在册缺陷），
//! Rust 按 RESULT 语义提前返回，不 panic。
#![forbid(unsafe_code)]

use rusera_vm_builtins::stateful::{
    invoke_dt_column_options, invoke_stateful_named, Hosts, StatefulContext, StatefulState,
};
use rusera_vm_types::{ErbError, ErbStr, Value};

fn strv(s: &str) -> Option<Value> {
    Some(Value::Str(ErbStr::from_str(s)))
}

fn intv(v: i64) -> Option<Value> {
    Some(Value::Int(v))
}

#[test]
fn dt_column_options_result_codes_and_default_validation() {
    let mut state = StatefulState::new();
    let mut ctx = StatefulContext::new(Hosts::default(), &mut state);

    // 缺表 → Some(-1)（C# :2547）。
    let missing_table =
        invoke_dt_column_options(&[strv("NO_TABLE"), strv("C")], &mut ctx).expect("缺表不报错");
    assert_eq!(missing_table, Some(-1));

    // 建表 T + 整数列 B（类型码 1）+ 字符串列 S。
    let created = invoke_stateful_named("DT_CREATE", &[strv("T")], &mut ctx).expect("DT_CREATE");
    assert!(matches!(created, Value::Int(1)), "DT_CREATE 应返回 1，got {created:?}");
    invoke_stateful_named("DT_COLUMN_ADD", &[strv("T"), strv("B"), intv(1)], &mut ctx)
        .expect("add int col");
    invoke_stateful_named(
        "DT_COLUMN_ADD",
        &[strv("T"), strv("S"), strv("string")],
        &mut ctx,
    )
    .expect("add str col");

    // 缺列 → Some(0)（C# :2552）。
    let missing_col =
        invoke_dt_column_options(&[strv("T"), strv("NO_COL")], &mut ctx).expect("缺列不报错");
    assert_eq!(missing_col, Some(0));

    // 整数列写 int Default → 成功 None（C# 成功不写 RESULT，:2561-2574）。
    let ok_int = invoke_dt_column_options(&[strv("T"), strv("B"), intv(42)], &mut ctx)
        .expect("int default 成功");
    assert_eq!(ok_int, None);

    // 字符串列写 str Default → 成功 None。
    let ok_str = invoke_dt_column_options(&[strv("T"), strv("S"), strv("hello")], &mut ctx)
        .expect("str default 成功");
    assert_eq!(ok_str, None);

    // 类型校验：整数列写字符串 Default → Err（C# :2563-2566）。
    let mismatch = invoke_dt_column_options(&[strv("T"), strv("B"), strv("not-int")], &mut ctx)
        .expect_err("类型不匹配须报错");
    let msg = match mismatch {
        ErbError::Code { message, .. } => message.to_string(),
        other => panic!("expected Code error, got {other:?}"),
    };
    assert!(msg.contains("类型"), "整数列写串须报类型校验错误，got {msg}");

    // 字符串列写整数 Default → Err（反向类型校验）。
    let mismatch2 = invoke_dt_column_options(&[strv("T"), strv("S"), intv(7)], &mut ctx);
    assert!(mismatch2.is_err(), "字符串列写整数须报错");
}
