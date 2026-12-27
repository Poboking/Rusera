//! W27-L3 语句槽 dispatch 定向单测：Variable / 数组 / 角色表族。
//!
//! 覆盖复用 `OP_W19_LONG` 合并站点的 W27-L3 kind：
//! - 20 DELALLCHARA（store.clear_characters）
//! - 4  RESET_STAIN（STAIN 默认表 [0,0,2,1,8] + 越界文案）
//! - 21 REF（上游显式 NotImplCodeEE 故障）
//! - 22 ADDDEFCHARA（CSV0 槽分配）
//! - 23/24 UPCHECK/CUPCHECK（宿主 SystemOps 门控故障）
//! - 25 SORTCHARA（store 角色行稳定排序 + 指针重绑）
//!
//! 语义锚见 `src/variable_slots.rs` 模块头。
#![forbid(unsafe_code)]

use rusera_vm_exec::{
    CallError, ExecConfig, FlatImage, FuncMeta, KernelExec, ProgramBuilder, Site, StepOutcome,
    YieldKind, NO_EXPR, OP_RETURN, OP_W19_LONG,
};

/// 测试经 store 顺序 def id 访问 STAIN（生成码 1703950 是 erbc 线值，不是 store 下标）。
fn stain_id(exec: &mut KernelExec) -> u32 {
    exec.system_store_mut().def_id("STAIN").expect("STAIN system def")
}

fn meta(name: &str, entry: u32, end: u32) -> FuncMeta {
    FuncMeta {
        name: name.to_string(),
        entry,
        end,
        local_int: 0,
        local_str: 0,
        arg_int: 0,
        arg_str: 0,
        int_required: 0,
        str_required: 0,
        int_defaults: Vec::new(),
        str_defaults: Vec::new(),
    }
}

fn build_main<F: FnOnce(&mut ProgramBuilder)>(fill: F) -> FlatImage {
    let mut b = ProgramBuilder::new();
    b.globals(8, 8);
    fill(&mut b);
    b.add_stmt(OP_RETURN, Site::Return { expr: NO_EXPR });
    let end = b.stmt_count();
    b.add_func(meta("MAIN", 0, end));
    b.finish().expect("valid image")
}

fn new_exec(img: FlatImage) -> KernelExec {
    KernelExec::new(img, ExecConfig::default())
}

fn call(exec: &mut KernelExec) -> Result<StepOutcome, CallError> {
    exec.call_function("MAIN", 100_000, 0)
}

fn assert_returned(out: &Result<StepOutcome, CallError>) {
    match out {
        Ok(StepOutcome { kind: YieldKind::Returned { .. }, .. }) => {}
        other => panic!("expected Returned, got {other:?}"),
    }
}

fn error_text(out: &Result<StepOutcome, CallError>) -> String {
    match out {
        Err(CallError::Erb(rusera_vm_types::ErbError::Code { message, .. })) => {
            String::from_utf16_lossy(message.units())
        }
        Err(CallError::Erb(rusera_vm_types::ErbError::Exec { message, .. })) => {
            String::from_utf16_lossy(message.units())
        }
        other => panic!("expected Erb error, got {other:?}"),
    }
}

fn w19(kind: u8, a: u32, b: u32, c: u32) -> Site {
    Site::W19Long { kind, a, b, c }
}

#[test]
fn delallchara_clears_all_active_slots() {
    let img = build_main(|b| {
        b.add_stmt(OP_W19_LONG, w19(26, NO_EXPR, NO_EXPR, NO_EXPR));
    });
    let mut exec = new_exec(img);
    exec.system_store_mut().add_chara_slot().unwrap();
    exec.system_store_mut().add_chara_slot().unwrap();
    assert_eq!(exec.system_store_mut().active_chara_count(), 2);
    let out = call(&mut exec);
    assert_returned(&out);
    assert_eq!(exec.system_store_mut().active_chara_count(), 0);
}

#[test]
fn reset_stain_writes_factory_defaults_and_rejects_oor() {
    // 正常路径：1 个活动角色，预置 STAIN[0,2]=999，复位后写回出厂默认 [0,0,2,1,8]。
    let img = build_main(|b| {
        b.add_stmt(OP_W19_LONG, w19(4, NO_EXPR, NO_EXPR, NO_EXPR));
    });
    let mut exec = new_exec(img);
    let stain = stain_id(&mut exec);
    exec.system_store_mut().add_chara_slot().unwrap();
    exec.system_store_mut()
        .write_int_def(stain, &[0, 2], 999)
        .unwrap();
    let out = call(&mut exec);
    assert_returned(&out);
    let store = exec.system_store_mut();
    let expected = [0i64, 0, 2, 1, 8];
    for (elem, want) in expected.iter().enumerate() {
        let got = store.read_int_def(stain, &[0, elem as i64]).unwrap();
        assert_eq!(got, *want, "STAIN[{elem}] after reset");
    }

    // 越界目标（target=99，无活动角色）→ 官方「尚未定义的角色」文案。
    let img2 = build_main(|b| {
        let target = b.int_const(99);
        b.add_stmt(OP_W19_LONG, w19(4, target, NO_EXPR, NO_EXPR));
    });
    let mut exec2 = new_exec(img2);
    let out2 = call(&mut exec2);
    let msg = error_text(&out2);
    assert!(
        msg.contains("尚未定义的角色"),
        "expected undefined-chara message, got: {msg}"
    );
}

#[test]
fn reset_stain_and_sortchara_truncate_real_numeric_arguments() {
    // C# SingleFloatTerm.GetIntValue: (long)fValue；0.9→0、2.9→2、1.9→1。
    let img = build_main(|b| {
        let target = b.float_const(0.9);
        b.add_stmt(OP_W19_LONG, w19(4, target, NO_EXPR, NO_EXPR));
    });
    let mut exec = new_exec(img);
    let stain = stain_id(&mut exec);
    exec.system_store_mut().add_chara_slot().unwrap();
    exec.system_store_mut()
        .write_int_def(stain, &[0, 2], 999)
        .unwrap();
    let out = call(&mut exec);
    assert_returned(&out);
    assert_eq!(exec.system_store().read_int_def(stain, &[0, 2]).unwrap(), 2);

    let img = build_main(|b| {
        let key = b.str_const("STAIN");
        let elem = b.float_const(2.9);
        let order = b.float_const(1.9);
        b.add_stmt(OP_W19_LONG, w19(31, key, elem, order));
    });
    let mut exec = new_exec(img);
    let stain = stain_id(&mut exec);
    let master = exec.system_store().def_id("MASTER").expect("MASTER system def");
    for _ in 0..3 {
        exec.system_store_mut().add_chara_slot().unwrap();
    }
    exec.system_store_mut().write_int_def(master, &[0], -1).unwrap();
    for (c, v) in [30i64, 10, 20].iter().enumerate() {
        exec.system_store_mut()
            .write_int_def(stain, &[c as i64, 2], *v)
            .unwrap();
    }
    let out = call(&mut exec);
    assert_returned(&out);
    let got: Vec<i64> = (0..3)
        .map(|c| exec.system_store().read_int_def(stain, &[c, 2]).unwrap())
        .collect();
    assert_eq!(got, vec![10, 20, 30]);
}

#[test]
fn ref_reproduces_upstream_not_implemented_fault() {
    let img = build_main(|b| {
        b.add_stmt(OP_W19_LONG, w19(27, NO_EXPR, NO_EXPR, NO_EXPR));
    });
    let mut exec = new_exec(img);
    let out = call(&mut exec);
    let msg = error_text(&out);
    assert!(
        msg.contains("NotImplCodeEE"),
        "REF must reproduce upstream NotImplCodeEE, got: {msg}"
    );
}

#[test]
fn adddefchara_allocates_csv0_slot() {
    let img = build_main(|b| {
        b.add_stmt(OP_W19_LONG, w19(28, NO_EXPR, NO_EXPR, NO_EXPR));
    });
    let mut exec = new_exec(img);
    let out = call(&mut exec);
    assert_returned(&out);
    // 无 CharacterPort 注入时仅分配 CSV0 空槽（与 h_addchara 同口径）。
    assert_eq!(exec.system_store_mut().active_chara_count(), 1);
}

struct FailTemplatePort;

impl rusera_vm_ports::host_state::CharacterPort for FailTemplatePort {
    fn exist_csv(&mut self, _no: i64, _is_sp: i64) -> Result<bool, rusera_vm_types::ErbError> {
        Ok(true)
    }
}

#[test]
fn adddefchara_rolls_back_allocated_slot_when_template_fill_fails() {
    let img = build_main(|b| {
        b.add_stmt(OP_W19_LONG, w19(28, NO_EXPR, NO_EXPR, NO_EXPR));
    });
    let mut exec = new_exec(img);
    for _ in 0..2 {
        exec.system_store_mut().add_chara_slot().unwrap();
    }
    let mut host = rusera_vm_host::HostBundle::new();
    host.set_character_port(Some(Box::new(FailTemplatePort)));
    exec.set_host(host);
    let before = exec.system_store().active_chara_count();
    assert_eq!(before, 2);
    let out = call(&mut exec);
    let msg = error_text(&out);
    assert!(msg.contains("CSVNAME") || msg.contains("CharacterPort"), "got: {msg}");
    assert_eq!(
        exec.system_store().active_chara_count(),
        before,
        "failed template fill must restore previous active count"
    );
    // 干净回滚后可再次正常分配，证明没有残留半初始化槽影响计数。
    exec.clear_host();
    let out = call(&mut exec);
    assert_returned(&out);
    assert_eq!(exec.system_store().active_chara_count(), before + 1);
}

#[test]
fn upcheck_and_cupcheck_hit_host_systemops_gate() {
    let img = build_main(|b| {
        b.add_stmt(OP_W19_LONG, w19(29, NO_EXPR, NO_EXPR, NO_EXPR));
    });
    let mut exec = new_exec(img);
    let out = call(&mut exec);
    let msg = error_text(&out);
    // 权威 ExecContext.kt:139 是 CodeEE + 该逐字文案（不是 UnsupportedStatement）。
    assert!(matches!(out, Err(CallError::Erb(rusera_vm_types::ErbError::Code { .. }))), "got: {out:?}");
    assert!(msg.starts_with("UPCHECK 需要宿主提供参数结算能力（SystemOps）"), "got: {msg}");

    // CUPCHECK：目标参数照常求值（带下标表达式），结果同样是 CodeEE 逐字文案，无额外 target 后缀。
    let img2 = build_main(|b| {
        b.add_stmt(OP_W19_LONG, w19(30, NO_EXPR, NO_EXPR, NO_EXPR));
    });
    let mut exec2 = new_exec(img2);
    let out2 = call(&mut exec2);
    let msg2 = error_text(&out2);
    assert!(matches!(out2, Err(CallError::Erb(rusera_vm_types::ErbError::Code { .. }))), "got: {out2:?}");
    assert!(msg2.starts_with("CUPCHECK 需要宿主提供参数结算能力（SystemOps）"), "got: {msg2}");
    assert!(!msg2.contains("target="), "Kotlin 文案不带 target 后缀: {msg2}");
}

#[test]
fn sortchara_ascending_permutes_chara_rows() {
    // 3 个角色，STAIN[c,2] 键 = [30,10,20]；升序后 STAIN[c,2] = [10,20,30]。
    let img = build_main(|b| {
        let key = b.str_const("STAIN");
        let elem = b.int_const(2);
        let order = b.int_const(1); // 1=ASC
        b.add_stmt(OP_W19_LONG, w19(31, key, elem, order));
    });
    let mut exec = new_exec(img);
    let stain = stain_id(&mut exec);
    let master = exec.system_store_mut().def_id("MASTER").expect("MASTER system def");
    for _ in 0..3 {
        exec.system_store_mut().add_chara_slot().unwrap();
    }
    // 显式 MASTER=-1：本用例测全量排序；fixMaster 钉位/重绑语义见 sortchara.rs。
    exec.system_store_mut().write_int_def(master, &[0], -1).unwrap();
    let seeds = [30i64, 10, 20];
    for (c, v) in seeds.iter().enumerate() {
        exec.system_store_mut()
            .write_int_def(stain, &[c as i64, 2], *v)
            .unwrap();
    }
    let out = call(&mut exec);
    assert_returned(&out);
    let store = exec.system_store_mut();
    let got: Vec<i64> = (0..3)
        .map(|c| store.read_int_def(stain, &[c, 2]).unwrap())
        .collect();
    assert_eq!(got, vec![10, 20, 30]);
}

#[test]
fn sortchara_descending_permutes_chara_rows() {
    let img = build_main(|b| {
        let key = b.str_const("STAIN");
        let elem = b.int_const(2);
        let order = b.int_const(2); // 2=DESC
        b.add_stmt(OP_W19_LONG, w19(31, key, elem, order));
    });
    let mut exec = new_exec(img);
    let stain = stain_id(&mut exec);
    let master = exec.system_store_mut().def_id("MASTER").expect("MASTER system def");
    for _ in 0..3 {
        exec.system_store_mut().add_chara_slot().unwrap();
    }
    // 显式 MASTER=-1：本用例测全量排序；fixMaster 钉位/重绑语义见 sortchara.rs。
    exec.system_store_mut().write_int_def(master, &[0], -1).unwrap();
    let seeds = [30i64, 10, 20];
    for (c, v) in seeds.iter().enumerate() {
        exec.system_store_mut()
            .write_int_def(stain, &[c as i64, 2], *v)
            .unwrap();
    }
    let out = call(&mut exec);
    assert_returned(&out);
    let store = exec.system_store_mut();
    let got: Vec<i64> = (0..3)
        .map(|c| store.read_int_def(stain, &[c, 2]).unwrap())
        .collect();
    assert_eq!(got, vec![30, 20, 10]);
}

#[test]
fn sortchara_unresolved_key_faults_not_fake_success() {
    let img = build_main(|b| {
        b.add_stmt(OP_W19_LONG, w19(31, NO_EXPR, NO_EXPR, NO_EXPR));
    });
    let mut exec = new_exec(img);
    let out = call(&mut exec);
    let msg = error_text(&out);
    assert!(msg.contains("SORTCHARA"), "expected SORTCHARA fault, got: {msg}");
}
