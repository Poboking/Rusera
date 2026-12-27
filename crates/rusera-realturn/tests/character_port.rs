//! W14 Lane B：FsCharacterPort CSV 口径 + ADDCHARA 模板落值端到端定向单测。
//!
//! 覆盖：CP932 严格解码（BOM UTF-8 优先）、`;!;`/`;^;` 标记跳过、`{}` 行连接、
//! 重复 NO 首行胜出、缺失值默认、CSTR、SP 开关；并经 KernelExec 跑真实 ADDCHARA 站点，
//! 证明模板值经 dispatch → store 落进新角色槽（MARK/NAME）。
//! 语义锚：Kotlin `CharaCsvLoader.kt:54-391`、`CsvLoader.kt:100-186`、
//! `VariableStore.kt:2268-2299`；C# `VariableEvaluator.cs:1201-1210`。

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use rusera_vm_save::character_port::FsCharacterPort;
use rusera_vm_exec::{
    ExecConfig, FlatImage, FuncMeta, KernelExec, KeywordTables, PrintKind, ProgramBuilder, Site,
    StepOutcome, VarRef, YieldKind, OP_ADDCHARA, OP_PRINT, OP_RETURN,
};
use rusera_vm_host::HostBundle;
use rusera_vm_ports::host_state::{CharCsvIntField, CharCsvStrField, CharacterPort};
use rusera_vm_store::VariableSizes;
use rusera_vm_text::cp932;
use rusera_vm_types::ErbError;

static SEQ: AtomicU64 = AtomicU64::new(0);

fn temp_csv_root(tag: &str) -> PathBuf {
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "w14-lane-b-{}-{}-{}-{}",
        std::process::id(),
        tag,
        n,
        nanos
    ));
    fs::create_dir_all(dir.join("CSV")).unwrap();
    dir
}

fn write_csv(root: &Path, name: &str, bytes: &[u8]) {
    fs::write(root.join("CSV").join(name), bytes).unwrap();
}

fn cp932(text: &str) -> Vec<u8> {
    let units: Vec<u16> = text.encode_utf16().collect();
    cp932::encode_strict(&units).expect("cp932 encode")
}

fn make_port(root: &Path) -> FsCharacterPort {
    FsCharacterPort::new(root, &KeywordTables::new(), &VariableSizes::default())
}

// ---------- FsCharacterPort CSV 口径 ----------

#[test]
fn cp932_strict_decode_and_bom_utf8_priority() {
    // 无 BOM、非合法 UTF-8 → CP932 严格解码（不再 from_utf8_lossy）。
    let root = temp_csv_root("cp932");
    write_csv(
        &root,
        "CHARA0.csv",
        &cp932("NO,1\nNAME,名前太郎\nCALLNAME,呼び名\n"),
    );
    let mut port = make_port(&root);
    assert!(port.exist_csv(1, 0).unwrap());
    assert_eq!(
        port.csv_str(CharCsvStrField::Name, 1, 0).unwrap().unwrap(),
        rusera_vm_store::ErbStr::from_str("名前太郎")
    );
    assert_eq!(
        port.csv_str(CharCsvStrField::CallName, 1, 0).unwrap().unwrap(),
        rusera_vm_store::ErbStr::from_str("呼び名")
    );
    let _ = fs::remove_dir_all(&root);

    // BOM UTF-8 优先于 CP932。
    let root = temp_csv_root("bom");
    let mut bom = vec![0xEF, 0xBB, 0xBF];
    bom.extend_from_slice("NO,2\nNAME,ボム名\n".as_bytes());
    write_csv(&root, "CHARA1.csv", &bom);
    let mut port = make_port(&root);
    assert_eq!(
        port.csv_str(CharCsvStrField::Name, 2, 0).unwrap().unwrap(),
        rusera_vm_store::ErbStr::from_str("ボム名")
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn marker_skip_and_brace_continuation() {
    let root = temp_csv_root("marker-brace");
    // 每个 CHARA*.csv 一个 NO 块；;!; / ;^; 是行首跳过标记（不是注释），标记后正文照常解析。
    write_csv(&root, "CHARA0.csv", b";!;NO,3\nNAME,\xe4\xb8\x89\n");
    write_csv(&root, "CHARA1.csv", b";^;NO,4\nNAME,\xe5\x9b\x9b\n");
    // {} 行连接：物理行以空格拼接成一条逻辑行。
    let brace = r#"{
NO,5
}
{
MARK,0,
7
}
"#;
    write_csv(&root, "CHARA2.csv", brace.as_bytes());
    let mut port = make_port(&root);
    assert!(port.exist_csv(3, 0).unwrap(), ";!; 标记后内容应被解析");
    assert!(port.exist_csv(4, 0).unwrap(), ";^; 标记后内容应被解析");
    assert!(port.exist_csv(5, 0).unwrap(), "花括号行连接应合并出 NO=5");
    assert_eq!(port.csv_int(CharCsvIntField::Mark, 5, 0, 0).unwrap(), 7);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn duplicate_no_skipped_and_missing_value_defaults() {
    let root = temp_csv_root("dup-default");
    // 第二个 NO=6 与 NO=7 都在模板字段之后：重复 NO 行仅跳过该行（CharaCsvLoader.kt:25、217），
    // 不重置当前模板、也不新建 NO=7 模板。
    let csv = r#"NO,6
NAME,First
MARK,0,42
MARK,1
CSTR,0,Hello
NO,6
NO,7
"#;
    write_csv(&root, "CHARA0.csv", csv.as_bytes());
    let mut port = make_port(&root);
    assert!(port.exist_csv(6, 0).unwrap());
    assert!(!port.exist_csv(7, 0).unwrap(), "重复 NO 之后的新 NO 也不应建模板");
    // 重复 NO 置尾不覆盖已解析字段。
    assert_eq!(
        port.csv_str(CharCsvStrField::Name, 6, 0).unwrap().unwrap(),
        rusera_vm_store::ErbStr::from_str("First")
    );
    // 显式值保留；整数列缺第 3 列值 → 默认 1（Kotlin `?: 1`）。
    assert_eq!(port.csv_int(CharCsvIntField::Mark, 6, 0, 0).unwrap(), 42);
    assert_eq!(port.csv_int(CharCsvIntField::Mark, 6, 1, 0).unwrap(), 1);
    // 未出现的分量下标 → 0。
    assert_eq!(port.csv_int(CharCsvIntField::Mark, 6, 50, 0).unwrap(), 0);
    // CSTR 显式值与缺失下标空串。
    assert_eq!(port.csv_cstr(6, 0, 0).unwrap(), rusera_vm_store::ErbStr::from_str("Hello"));
    assert_eq!(port.csv_cstr(6, 1, 0).unwrap(), rusera_vm_store::ErbStr::empty());
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn sp_chara_enabled_defaults_off_and_builder_overrides() {
    let root = temp_csv_root("sp");
    write_csv(&root, "CHARA0.csv", b"NO,1\n");
    let mut port = make_port(&root);
    assert!(!port.sp_chara_enabled());
    let mut port = port.with_sp_enabled(true);
    assert!(port.sp_chara_enabled());
    let _ = fs::remove_dir_all(&root);
}

// ---------- ADDCHARA 端到端 handler ----------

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

fn return_int(out: &StepOutcome) -> i64 {
    match out.kind {
        YieldKind::Returned {
            has_value: true,
            int,
            ..
        } => int,
        ref k => panic!("expected Returned int, got {k:?}"),
    }
}

fn printed(exec: &mut KernelExec<FlatImage>) -> String {
    let d = exec.console_delta(0);
    let mut out = String::new();
    for c in &d.chunks {
        match c.kind {
            PrintKind::Text => out.push_str(&String::from_utf16(c.text.units()).expect("utf16")),
            PrintKind::Newline => out.push('\n'),
        }
    }
    out
}

fn build_addchara_exec(root: &Path, csv_no: i64, csv_bytes: &[u8]) -> KernelExec<FlatImage> {
    write_csv(root, "CHARA0.csv", csv_bytes);
    let port = make_port(root);
    let mut host = HostBundle::new();
    host.set_character_port(Some(Box::new(port)));

    let mut b = ProgramBuilder::new();
    b.globals(0, 0);
    let no = b.int_const(csv_no);
    let slot = b.int_const(0);
    let elem = b.int_const(0);
    b.add_stmt(OP_ADDCHARA, Site::AddChara { expr: no }); // 0
    let mark_rec = b.add_sys_ref("MARK", &[slot, elem]);
    let mark_expr = b.var_expr(VarRef::SysInt(mark_rec));
    b.add_stmt(OP_RETURN, Site::Return { expr: mark_expr }); // 1
    let end = b.stmt_count();
    b.add_func(meta("MAIN", 0, end));
    let img = b.finish().expect("valid image");

    let mut exec = KernelExec::new(img, ExecConfig::default());
    exec.set_host(host);
    exec
}

#[test]
fn addchara_handler_fills_int_template_into_new_slot() {
    let root = temp_csv_root("handler-int");
    let csv = cp932("NO,10\nMARK,0,42\nEXP,0,7\nBASE,0,50\n");
    let mut exec = build_addchara_exec(&root, 10, &csv);
    let out = exec.call_function("MAIN", 1000, 0).expect("ADDCHARA run");
    assert_eq!(return_int(&out), 42, "MARK[0,0] 应被模板值 42 落值");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn addchara_handler_fills_name_string_and_prints() {
    let root = temp_csv_root("handler-str");
    let csv = cp932("NO,11\nNAME,英雄\nCALLNAME,英\n");
    write_csv(&root, "CHARA0.csv", &csv);
    let port = make_port(&root);
    let mut host = HostBundle::new();
    host.set_character_port(Some(Box::new(port)));

    let mut b = ProgramBuilder::new();
    b.globals(0, 0);
    let no = b.int_const(11);
    let slot = b.int_const(0);
    b.add_stmt(OP_ADDCHARA, Site::AddChara { expr: no });
    let name_rec = b.add_sys_ref("NAME", &[slot]);
    let name_expr = b.var_expr(VarRef::SysStr(name_rec));
    let form = b.template_form("{v}", &[name_expr]);
    b.add_stmt(OP_PRINT, Site::Print { form, newline: true, wait: false });
    let zero = b.int_const(0);
    b.add_stmt(OP_RETURN, Site::Return { expr: zero });
    let end = b.stmt_count();
    b.add_func(meta("MAIN", 0, end));
    let img = b.finish().expect("valid image");

    let mut exec = KernelExec::new(img, ExecConfig::default());
    exec.set_host(host);
    let out = exec.call_function("MAIN", 1000, 0).expect("ADDCHARA run");
    assert_eq!(return_int(&out), 0);
    let text = printed(&mut exec);
    assert!(text.contains("英雄"), "NAME 应落值并打印，实际控制台：{text:?}");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn addchara_undefined_template_errors_before_slot_alloc() {
    let root = temp_csv_root("handler-missing");
    // 不写任何 CSV：模板 NO=99 缺失。
    let port = make_port(&root);
    let mut host = HostBundle::new();
    host.set_character_port(Some(Box::new(port)));

    let mut b = ProgramBuilder::new();
    b.globals(0, 0);
    let no = b.int_const(99);
    b.add_stmt(OP_ADDCHARA, Site::AddChara { expr: no });
    b.add_stmt(OP_RETURN, Site::Return { expr: no });
    let end = b.stmt_count();
    b.add_func(meta("MAIN", 0, end));
    let img = b.finish().expect("valid image");

    let mut exec = KernelExec::new(img, ExecConfig::default());
    exec.set_host(host);
    let err = exec.call_function("MAIN", 1000, 0).expect_err("缺失模板应报错");
    let erb = err.erb().expect("应是 ErbError");
    match erb {
        ErbError::Code { message, .. } => {
            assert!(
                message.to_string().contains("未定义的角色 NO 99"),
                "实际文案：{message}"
            );
        }
        other => panic!("expected Code error, got {other:?}"),
    }
    let _ = fs::remove_dir_all(&root);
}
