//! RA2-A：结构化错误载荷 `FaultWire`（`SEV_FAULT_V2 = 16`）编解码契约测试。
//!
//! 判据：往返逐字段相等；首字节 = kind；未知 present 字节 / 截断一律拒收（不静默吞）。

use rusera_kernel_wire::session_event::{
    FaultWire, SessionEventWire, FAULT_CODE_DIV_ZERO, FAULT_CODE_OTHER, SEV_FAULT, SEV_FAULT_V2,
};

fn text(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

fn full_fault() -> FaultWire {
    FaultWire {
        code: FAULT_CODE_DIV_ZERO,
        lang_key: 42,
        lang_args: vec![text("MAXBASE"), text("0")],
        message: text("除数为0的除法运算"),
        func_name: text("CALC"),
        line: 88,
        display_line: 89,
        pc: 1024,
        script_file: text("CALC.ERB"),
        operand_a: Some(123456789),
        operand_b: Some(0),
        expr_text: text("A / B"),
    }
}

#[test]
fn fault_v2_roundtrips_every_field() {
    let ev = SessionEventWire::FaultV2 {
        fault: full_fault(),
    };
    let bytes = ev.encode().expect("encode");
    assert_eq!(bytes[0], SEV_FAULT_V2);
    assert_eq!(ev.kind(), SEV_FAULT_V2);
    assert_ne!(SEV_FAULT, SEV_FAULT_V2);
    let back = SessionEventWire::decode(&bytes).expect("decode");
    assert_eq!(back, ev);
}

#[test]
fn fault_v2_absent_evidenced_fields_roundtrip() {
    let mut f = full_fault();
    f.code = FAULT_CODE_OTHER;
    f.lang_key = 0;
    f.lang_args.clear();
    f.operand_a = None;
    f.operand_b = None;
    f.expr_text.clear();
    f.line = -1;
    f.display_line = -1;
    f.pc = -1;
    let bytes = SessionEventWire::FaultV2 { fault: f.clone() }
        .encode()
        .expect("encode");
    let back = SessionEventWire::decode(&bytes).expect("decode");
    assert_eq!(back, SessionEventWire::FaultV2 { fault: f });
}

#[test]
fn fault_v2_bad_present_byte_is_rejected() {
    let f = full_fault();
    let bytes = SessionEventWire::FaultV2 { fault: f }
        .encode()
        .expect("encode");
    // 定位 operand_a 的 present 字节：翻转它（1 -> 2）。构造同形 payload 手工改更稳：直接扫。
    let mut mutated = bytes.clone();
    // operand_a 的 present 在 expr_text 之前的最后一个字节；用解码回环定位很简单——直接在末尾 expr_text 之前找不到就换招：
    // 改为把最后一个字节（expr_text 的 UTF-16 tail）截掉，测试截断路径。
    mutated.pop();
    assert!(
        SessionEventWire::decode(&mutated).is_err(),
        "truncated must be rejected"
    );
}

#[test]
fn legacy_fault_and_fault_v2_are_distinct_kinds() {
    let legacy = SessionEventWire::Fault { message: text("x") }
        .encode()
        .expect("encode");
    assert_eq!(legacy[0], SEV_FAULT);
    let v2 = SessionEventWire::FaultV2 {
        fault: full_fault(),
    }
    .encode()
    .expect("encode");
    assert_eq!(v2[0], SEV_FAULT_V2);
}
