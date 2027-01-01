//! rusera-dbg 定向测试：可观测单步/断点/调用栈/trace、sweep、ledger diff、jsonl、noise、
//! trace 渲染、CLI 参数解析与子命令端到端。

use std::path::PathBuf;

use rusera_dbg::ledger::{
    diff, fingerprint, load_terminal, normalize_message, render_diff, OrderedMap, SweptRecord,
};
use rusera_dbg::noise::is_known_noise;
use rusera_dbg::program::Program;
use rusera_dbg::session::{DebugSession, StopReason};
use rusera_dbg::sha256::sha256_hex;
use rusera_dbg::sweep::{parse_shard_arg, run_sweep, SweepOptions};
use rusera_dbg::trace_support::render_trace_lines;
use rusera_dbg::trace::TracingImage;
use rusera_dbg::{jsonl, parse_call_args};
use rusera_vm_exec::{
    CallArgSpec, ExprIdx, ExprRec, FlatStmtSource, FnId, Form, FormIdx, FormPiece, FuncMeta,
    ParamDefault, ParamSlot, ParamTarget, SetArrayRec, Site, StmtIdx, VarDims, VarRef, WaitSpec,
    NO_EXPR,
};
use rusera_vm_types::Value;

fn fixture_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("fixtures")
        .join("kernel-m0")
        .join("erbc-out")
}

fn open_prog() -> Program {
    Program::open(&fixture_dir()).expect("打开 kernel-m0 erbc-out 夹具")
}

fn tmp_dir(tag: &str) -> PathBuf {
    let base = std::env::temp_dir().join(format!(
        "rusera-dbg-test-{tag}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();
    base
}

// ────────────────────────── sha256 / jsonl / noise ──────────────────────────

#[test]
fn sha256_known_vectors() {
    assert_eq!(
        sha256_hex(b""),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
    assert_eq!(
        sha256_hex(b"abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
}

#[test]
fn normalize_message_collapses_digits_and_spaces() {
    assert_eq!(normalize_message("x 12 y  34"), "x # y #");
    assert_eq!(normalize_message("  err at 123 \n line 7 "), "err at # line #");
    assert_eq!(normalize_message("plain"), "plain");
    assert_eq!(normalize_message(""), "");
}

#[test]
fn fingerprint_matches_kotlin_vectors() {
    // 与 Kotlin Ledger.fingerprint 同一素材串："$cls|${funcName ?: "-"}|$line|$pc|${normalizeMessage(msg)}"
    // 参考值由外部 SHA-256 实现独立计算（PowerShell [Security.Cryptography.SHA256]）。
    assert_eq!(
        fingerprint("CodeEE", Some("MAIN"), 5, 12, "x 12 y  34"),
        "cf85f648b0f8ed8288c02fc96a5810c16d74e30616e22ebb7b2bcdbf79e3dfec"
    );
    assert_eq!(
        fingerprint("-", None, 0, 0, ""),
        "e578dfc6efd84324884f0669616619c088faff2b1345c69c952018e88e610d39"
    );
    assert_eq!(
        fingerprint("CallStackOverflow", Some("FOO"), 10, 100, "call stack overflow"),
        "eb8d94ca79f17e53740aea863264189b4053f4440acd1e8d91d23db8fcd15f7c"
    );
}

#[test]
fn jsonl_roundtrip_and_bom() {
    let line = r#"{"fn":"MAIN","key":"MAIN","status":"PASS","cls":"-","line":-1,"pc":2,"msg":"a \"quoted\" \\ text","steps":3,"elapsedMs":4,"covered":1,"stmts":2,"coverPct":"50.0","file":"m0_flow.erb"}"#;
    let rec = SweptRecord::from_line(line).expect("解析 jsonl 行");
    assert_eq!(rec.fn_name, "MAIN");
    assert_eq!(rec.key, "MAIN");
    assert_eq!(rec.msg, "a \"quoted\" \\ text");
    assert_eq!(rec.pc, 2);
    assert_eq!(rec.steps, 3);
    assert_eq!(rec.file, "m0_flow.erb");
    let bom = format!("\u{feff}{line}");
    let rec2 = SweptRecord::from_line(&bom).expect("容忍 BOM");
    assert_eq!(rec2.key, "MAIN");
    // escape 输出仍可被 parse_flat 回来
    let out = jsonl::jstr("a \"q\" \\ 日");
    let fields = jsonl::parse_flat(&format!("{{\"msg\":{out}}}")).unwrap();
    assert_eq!(jsonl::field(&fields, "msg").map(|v| v.as_str()), Some("a \"q\" \\ 日"));
}

#[test]
fn noise_policy_patterns() {
    assert!(is_known_noise(
        "CodeEE",
        "数组变量\"FOOBAR\"的第3参数(7)超出数组范围"
    ));
    assert!(is_known_noise(
        "CodeEE",
        "角色数组变量\"CFLAG:0\"的第5个变量(5)超出角色登记编号的最大范围"
    ));
    assert!(is_known_noise(
        "CodeEE",
        "引用类型变量\"X\"缺少引用对象"
    ));
    assert!(is_known_noise(
        "CodeEE",
        "对标记为#FUCNTION(S)的函数\"@FOO\"(foo.erb第12行)进行CALL调用"
    ));
    assert!(!is_known_noise("CodeEE", "其他 CodeEE 报错"));
    assert!(!is_known_noise("Exec", "call stack overflow"));
}

// ────────────────────────── 程序装载 / 会话 / 断点 / trace ──────────────────────────

#[test]
fn program_opens_fixture_with_functions() {
    let prog = open_prog();
    // 调试器必须全量装载：函数 entry/end 与语句 owner 表依赖 boot 时全函数已降级。
    assert!(!prog.image.is_lazy());
    assert!(prog.functions.iter().any(|f| f.key == "MAIN"));
    assert!(prog.functions.iter().any(|f| f.key == "ADD2"));
    let add2 = prog.functions.iter().find(|f| f.key == "ADD2").unwrap();
    assert_eq!(add2.arg_int, 2);
    assert_eq!(add2.arg_str, 0);
    assert!(add2.entry < add2.end);
}

#[test]
fn debug_session_shares_program_image_without_deep_copy() {
    use std::sync::Arc;

    let prog = open_prog();
    let program_image = Arc::clone(&prog.image);
    assert_eq!(Arc::strong_count(&program_image), 2);
    let sess = DebugSession::new(prog, 1024).unwrap();
    let kernel_image = sess.kernel().image().inner().shared();
    assert!(Arc::ptr_eq(&program_image, &sess.prog.image));
    assert!(Arc::ptr_eq(&program_image, kernel_image));
    assert_eq!(Arc::strong_count(&program_image), 3, "prog + kernel + test handle only");
}

#[test]
fn call_main_returns_with_console_output() {
    let prog = open_prog();
    let mut sess = DebugSession::new(prog, 1024).unwrap();
    sess.begin("MAIN", &[], 0).unwrap();
    let rep = sess.run_no_break(5_000, 0);
    match &rep.stop {
        StopReason::Returned { .. } => {}
        other => panic!("期望 Returned，实际 {:?}", other),
    }
    assert!(rep.executed > 0);
    assert_eq!(sess.kernel_depth(), 0);
    assert!(sess.stack().is_empty());
    let delta = sess.kernel_mut().console_delta(0);
    let text: String = delta.chunks.iter().map(|c| c.text.to_string()).collect();
    assert!(text.contains("m0-flow6sum=18"), "console 文本: {text:?}");
    assert!(text.contains("done"), "console 文本: {text:?}");
}

#[test]
fn call_add2_with_args_and_trace_events() {
    let prog = open_prog();
    let mut sess = DebugSession::new(prog, 1024).unwrap();
    let args = vec![Value::Int(3), Value::Int(4)];
    sess.begin("ADD2", &args, 0).unwrap();
    let rep = sess.run_no_break(1_000, 0);
    assert!(matches!(rep.stop, StopReason::Returned { .. }), "stop={:?}", rep.stop);
    let events = sess.trace();
    assert_eq!(events.len(), 2, "ADD2 两句: {:?}", events);
    assert_eq!(&*events[0].fn_key, "ADD2");
    assert_eq!(events[0].depth, 1);
    assert_eq!(events[0].line, 28);
    assert!(events.iter().all(|e| !e.hit_breakpoint));
    // trace 渲染版式
    let lines = render_trace_lines(&events, 0, &StopReason::Returned { has_value: false, int: 0 });
    assert_eq!(lines[0], "--- trace (2 entries, dropped-oldest 0) ---");
    assert!(lines[1].starts_with("ADD2 28 op1 pc=44 0ns"));
    assert!(lines[2].starts_with("ADD2 28 op10 pc=45 0ns"));
}

struct FakeSource {
    func_meta: FuncMeta,
    param_slots: [ParamSlot; 1],
    param_defaults: [Option<ParamDefault>; 1],
    global_int_init: [(u32, i64); 1],
    global_str_init: [(u32, String); 1],
    expr_pool_ids: [ExprIdx; 1],
    string_units: [u16; 1],
}

impl FakeSource {
    fn new() -> Self {
        FakeSource {
            func_meta: FuncMeta {
                name: "FAKE".to_string(),
                entry: 0,
                end: 3,
                local_int: 0,
                local_str: 0,
                arg_int: 1,
                arg_str: 0,
                int_required: 0,
                str_required: 0,
                int_defaults: Vec::new(),
                str_defaults: Vec::new(),
            },
            param_slots: [ParamSlot {
                target: ParamTarget::ArgInt(0),
                is_str: false,
                is_ref: false, ref_scalar: false,
            }],
            param_defaults: [Some(ParamDefault::Int(9))],
            global_int_init: [(1, 20261220)],
            global_str_init: [(2, "初始值".to_string())],
            expr_pool_ids: [3],
            string_units: [b'F' as u16],
        }
    }
}

impl FlatStmtSource for FakeSource {
    fn stmt_count(&self) -> u32 {
        3
    }
    fn function_count(&self) -> u32 {
        1
    }
    fn expr_count(&self) -> u32 {
        5
    }
    fn form_count(&self) -> u32 {
        0
    }
    fn op(&self, _pc: StmtIdx) -> u8 {
        11
    }
    fn site(&self, _pc: StmtIdx) -> Site {
        Site::None
    }
    fn call_typed_site(&self, _pc: StmtIdx) -> Option<(u32, u32, u16, u32, bool)> {
        None
    }
    fn html_print_site(&self, _pc: StmtIdx) -> Option<(u32, u8)> {
        None
    }
    fn assign_site(&self, _pc: StmtIdx) -> Option<(VarRef, u32)> {
        None
    }
    fn jump_target_site(&self, _pc: StmtIdx) -> Option<u32> {
        None
    }
    fn jump_if_false_site(&self, _pc: StmtIdx) -> Option<(u32, u32)> {
        None
    }
    fn expr(&self, _e: ExprIdx) -> ExprRec {
        ExprRec { kind: 0, a: 0, b: 0 }
    }
    fn expr_const(&self, _idx: u32) -> i64 {
        0
    }
    fn expr_str(&self, _idx: u32) -> u32 {
        0
    }
    fn form(&self, _f: FormIdx) -> Form {
        Form {
            template_str: 0,
            piece_start: 0,
            piece_len: 0,
        }
    }
    fn form_piece(&self, _idx: u32) -> FormPiece {
        FormPiece::Placeholder
    }
    fn expr_pool(&self, _f: FormIdx) -> &[ExprIdx] {
        &self.expr_pool_ids
    }
    fn form_piece_count(&self, _f: FormIdx) -> u32 {
        0
    }
    fn string(&self, _id: u32) -> &[u16] {
        &self.string_units
    }
    fn string_count(&self) -> u32 {
        1
    }
    fn resolve_function(&self, _name: &str) -> Option<FnId> {
        Some(7)
    }
    fn func(&self, _id: FnId) -> &FuncMeta {
        &self.func_meta
    }
    fn global_counts(&self) -> (u32, u32) {
        (2, 3)
    }
    fn expr_const_count(&self) -> u32 {
        41
    }
    fn expr_str_count(&self) -> u32 {
        42
    }
    fn global_int_init(&self) -> &[(u32, i64)] {
        &self.global_int_init
    }
    fn global_str_init(&self) -> &[(u32, String)] {
        &self.global_str_init
    }
    fn set_array_rec(&self, rec: u32) -> Option<SetArrayRec> {
        (rec == 0).then_some(SetArrayRec {
            dst: VarRef::GlobalInt(2),
            room: 4,
            val_start: 1,
            val_len: 2,
        })
    }
    fn set_array_val(&self, idx: u32) -> Option<ExprIdx> {
        [20, 21].get(idx as usize).copied()
    }
    fn var_dims(&self, name: &str, fn_id: u32) -> Option<VarDims> {
        (name == "FAKE_DIM" && fn_id == 7).then_some(VarDims {
            rank: 2,
            dims: [3, 4, 0],
        })
    }
    fn wait_spec(&self, pc: StmtIdx) -> Option<WaitSpec> {
        (pc == 2).then_some(WaitSpec::Text {
            max_len: 12,
            timeout_ms: 34,
        })
    }
    fn func_params(&self, fn_id: FnId) -> &[ParamSlot] {
        if fn_id == 7 {
            &self.param_slots
        } else {
            &[]
        }
    }
    fn call_arg_spec_count(&self) -> u32 {
        56
    }
    fn call_arg_spec(&self, idx: u32) -> CallArgSpec {
        if idx == 0 {
            CallArgSpec {
                expr: 8,
                present: true,
            }
        } else {
            CallArgSpec {
                expr: NO_EXPR,
                present: false,
            }
        }
    }
    fn func_param_defaults(&self, fn_id: FnId) -> &[Option<ParamDefault>] {
        if fn_id == 7 {
            &self.param_defaults
        } else {
            &[]
        }
    }
    fn gap_info(&self, stmt: StmtIdx) -> Option<(u32, &str)> {
        (stmt == 3).then_some((99, "fake gap"))
    }
}

#[test]
fn tracing_image_forwards_flat_source_metadata_and_new_methods() {
    let traced = TracingImage::new(FakeSource::new());
    assert_eq!(FlatStmtSource::expr_const_count(&traced), 41);
    assert_eq!(FlatStmtSource::expr_str_count(&traced), 42);
    assert_eq!(
        FlatStmtSource::global_int_init(&traced),
        [(1u32, 20261220i64)].as_slice()
    );
    assert_eq!(
        FlatStmtSource::global_str_init(&traced),
        [(2u32, "初始值".to_string())].as_slice()
    );
    assert_eq!(
        FlatStmtSource::set_array_rec(&traced, 0),
        Some(SetArrayRec {
            dst: VarRef::GlobalInt(2),
            room: 4,
            val_start: 1,
            val_len: 2,
        })
    );
    assert_eq!(FlatStmtSource::set_array_rec(&traced, 1), None);
    assert_eq!(FlatStmtSource::set_array_val(&traced, 0), Some(20));
    assert_eq!(FlatStmtSource::set_array_val(&traced, 1), Some(21));
    assert_eq!(FlatStmtSource::set_array_val(&traced, 2), None);
    assert_eq!(
        FlatStmtSource::var_dims(&traced, "FAKE_DIM", 7),
        Some(VarDims {
            rank: 2,
            dims: [3, 4, 0],
        })
    );
    assert_eq!(FlatStmtSource::var_dims(&traced, "FAKE_DIM", 8), None);
    assert_eq!(
        FlatStmtSource::wait_spec(&traced, 2),
        Some(WaitSpec::Text {
            max_len: 12,
            timeout_ms: 34,
        })
    );
    assert_eq!(
        FlatStmtSource::func_params(&traced, 7),
        [ParamSlot {
            target: ParamTarget::ArgInt(0),
            is_str: false,
            is_ref: false, ref_scalar: false,
        }]
        .as_slice()
    );
    assert_eq!(FlatStmtSource::call_arg_spec_count(&traced), 56);
    assert_eq!(
        FlatStmtSource::call_arg_spec(&traced, 0),
        CallArgSpec {
            expr: 8,
            present: true,
        }
    );
    assert_eq!(
        FlatStmtSource::func_param_defaults(&traced, 7),
        [Some(ParamDefault::Int(9))].as_slice()
    );
    assert_eq!(FlatStmtSource::gap_info(&traced, 3), Some((99, "fake gap")));
    assert_eq!(traced.pending_ops(), 0, "元数据转发不应产生取指事件");
}

#[test]
fn trace_ring_drops_oldest() {
    let prog = open_prog();
    let mut sess = DebugSession::new(prog, 3).unwrap();
    sess.begin("MAIN", &[], 0).unwrap();
    let rep = sess.run_no_break(5_000, 0);
    assert!(matches!(rep.stop, StopReason::Returned { .. }), "stop={:?}", rep.stop);
    assert_eq!(sess.trace().len(), 3);
    assert!(sess.trace_dropped() >= 1, "dropped={}", sess.trace_dropped());
    // 保留的是最新事件：最后一条 seq 最大
    let tr = sess.trace();
    assert!(tr.windows(2).all(|w| w[0].seq < w[1].seq));
}

#[test]
fn breakpoint_fn_stops_with_real_call_stack() {
    let prog = open_prog();
    let mut sess = DebugSession::new(prog, 1024).unwrap();
    sess.set_breakpoint_fn("ADD2").expect("ADD2 存在");
    sess.begin("MAIN", &[], 0).unwrap();
    let rep = sess.run_until_break(5_000, 0);
    assert!(matches!(rep.stop, StopReason::Breakpoint), "stop={:?}", rep.stop);
    let stack = sess.stack();
    let names: Vec<&str> = stack.iter().map(|f| f.fn_key.as_str()).collect();
    assert_eq!(names, vec!["MAIN", "ADD2"], "调用栈: {:?}", names);
    assert_eq!(sess.kernel_depth(), stack.len(), "影子栈与内核调用深度对账");
    assert_eq!(stack[0].depth, 1);
    assert_eq!(stack[1].depth, 2);
    let events = sess.trace();
    assert!(events.last().unwrap().hit_breakpoint, "最后事件标记命中断点");
    assert_eq!(events.last().unwrap().pc, stack[1].pc);
    // 继续跑完后正常收尾
    let rep2 = sess.run_until_break(5_000, 0);
    assert!(matches!(rep2.stop, StopReason::Returned { .. }), "stop2={:?}", rep2.stop);
    assert_eq!(sess.kernel_depth(), 0);
}

#[test]
fn breakpoint_pc_stops_at_exact_pc() {
    let prog = open_prog();
    let add2_pc = prog.functions.iter().find(|f| f.key == "ADD2").unwrap().entry;
    let mut sess = DebugSession::new(prog, 1024).unwrap();
    sess.set_breakpoint_pc(add2_pc);
    sess.begin("ADD2", &parse_call_args(Some("3,4")), 0).unwrap();
    let rep = sess.run_until_break(1_000, 0);
    assert!(matches!(rep.stop, StopReason::Breakpoint), "stop={:?}", rep.stop);
    assert_eq!(sess.stack().last().unwrap().pc, add2_pc);
    // 清断点后不再命中，跑到 Returned
    sess.clear_breakpoints();
    let rep2 = sess.run_until_break(1_000, 0);
    assert!(matches!(rep2.stop, StopReason::Returned { .. }), "stop2={:?}", rep2.stop);
}

#[test]
fn parse_call_args_matches_kotlin() {
    let args = parse_call_args(Some("3, 4, hi, , -7"));
    assert_eq!(args.len(), 4);
    assert!(matches!(args[0], Value::Int(3)));
    assert!(matches!(args[1], Value::Int(4)));
    match &args[2] {
        Value::Str(s) => assert_eq!(s.to_string(), "hi"),
        other => panic!("期望 Str，实际 {:?}", other),
    }
    assert!(matches!(args[3], Value::Int(-7)));
    assert!(parse_call_args(None).is_empty());
    assert!(parse_call_args(Some("")).is_empty());
}

#[test]
fn parse_shard_arg_valid_and_invalid() {
    assert_eq!(parse_shard_arg("1/4").unwrap(), (1, 4));
    assert!(parse_shard_arg("4/4").is_err());
    assert!(parse_shard_arg("0/0").is_err());
    assert!(parse_shard_arg("x/3").is_err());
    assert!(parse_shard_arg("1").is_err());
}

// ────────────────────────── ledger ──────────────────────────

fn mk_rec(key: &str, status: &str, cls: &str, line: i32, pc: i32, msg: &str) -> SweptRecord {
    let mut r = SweptRecord::default();
    r.fn_name = key.to_string();
    r.key = key.to_string();
    r.status = status.to_string();
    r.cls = cls.to_string();
    r.line = line;
    r.pc = pc;
    r.msg = msg.to_string();
    r.steps = 7;
    r.elapsed_ms = 1;
    r.covered = 1;
    r.stmts = 2;
    r.file = "x.erb".to_string();
    r
}

#[test]
fn ledger_jsonl_roundtrip_and_terminal_filter() {
    let dir = tmp_dir("ledger");
    let f = dir.join("sweep.jsonl");
    let r1 = mk_rec("MAIN", "PASS", "-", -1, -1, "");
    let failed = mk_rec("FOO", "CODEEE", "CodeEE", 3, 9, "boom 12");
    let content = format!(
        "{}\n{}\n{}\n",
        r1.to_json(),
        failed.to_json(),
        "{\"fn\":\"BAR\",\"key\":\"BAR\",\"status\":\"RUNNING\"}"
    );
    std::fs::write(&f, content).unwrap();
    let map = load_terminal(&f).unwrap();
    assert_eq!(map.len(), 2, "RUNNING 行被剔除");
    assert!(map.contains_key(&"MAIN".to_string()));
    let got = map.get(&"FOO".to_string()).unwrap();
    assert!(got.failed());
    assert_eq!((got.line, got.pc), (3, 9));
    // 同 key 后者覆盖前者（终态取最后一条）
    let f2 = dir.join("dup.jsonl");
    let mut r2 = failed.clone();
    r2.status = "PASS".to_string();
    r2.cls = "-".to_string();
    std::fs::write(&f2, format!("{}\n{}\n", failed.to_json(), r2.to_json())).unwrap();
    let m2 = load_terminal(&f2).unwrap();
    assert_eq!(m2.len(), 1);
    assert!(!m2.get(&"FOO".to_string()).unwrap().failed());
}

#[test]
fn ledger_diff_new_regressed_fixed_common() {
    let mut base = OrderedMap::new();
    base.insert("K1".into(), mk_rec("K1", "CODEEE", "CodeEE", 1, 1, "err 1"));
    base.insert("K2".into(), mk_rec("K2", "CODEEE", "CodeEE", 2, 2, "err 2"));
    base.insert("K3".into(), mk_rec("K3", "CODEEE", "CodeEE", 3, 3, "err 3a"));
    base.insert("K4".into(), mk_rec("K4", "CODEEE", "CodeEE", 4, 4, "err 4"));
    let mut head = OrderedMap::new();
    head.insert("K1".into(), mk_rec("K1", "CODEEE", "CodeEE", 1, 1, "err 1"));
    head.insert("K2".into(), mk_rec("K2", "PASS", "-", -1, -1, ""));
    head.insert("K3".into(), mk_rec("K3", "CODEEE", "CodeEE", 3, 3, "err 3b"));
    head.insert("K4".into(), mk_rec("K4", "CODEEE", "CodeEE", 4, 4, "err 4"));
    head.insert("K5".into(), mk_rec("K5", "CODEEE", "CodeEE", 5, 5, "err 5"));
    let d = diff(&base, &head);
    let keys = |v: &OrderedMap<String, SweptRecord>| -> Vec<String> {
        // DiffResult 的 map 以指纹为键；取记录里的函数 key 便于断言。
        v.values().map(|r| r.key.clone()).collect()
    };
    // K3：base 已失败过、head 出现新指纹 → 回归；K5：base 无任何失败 → 新增；
    // K2：失败→PASS → 修复；K1/K4：同指纹两侧都在 → 共有。
    assert_eq!(keys(&d.regressed), vec!["K3"], "base 该函数有失败 + head 新指纹 = 回归");
    assert_eq!(keys(&d.added), vec!["K5"], "base 该函数无失败 + head 新失败 = 新增");
    // 指纹级 diff：K2 失败→PASS；K3 的旧指纹消失（修复）且新指纹出现（回归），两侧各计一次。
    assert_eq!(keys(&d.fixed), vec!["K2", "K3"], "失败指纹消失 = 修复");
    assert_eq!(keys(&d.common), vec!["K1", "K4"], "两侧都失败 = 共有");
    let text = render_diff(&d);
    assert!(text.starts_with("ledger diff: 新增 1 / 回归 1 / 修复 2 / 共有 2\n"));
    assert!(text.contains("== 新增 NEW (1) =="));
    assert!(text.contains("== 回归 REGRESSED (1) =="));
    assert!(text.contains("== 修复 FIXED (2) =="));
    assert!(text.contains("== 共有 UNCHANGED (2) =="));
    // 条目行格式对齐 Kotlin `Ledger.kt` render（common 节只有表头、不列条目）。
    assert!(text.contains("  [CODEEE] CodeEE K3:3:3 fp="), "text={text}");
    assert!(!text.contains("K1:1:1"), "common 节不展开条目");
}

// ────────────────────────── sweep（端到端，走夹具） ──────────────────────────

#[test]
fn sweep_main_and_add2_pass_with_coverage() {
    let prog = open_prog();
    let out = tmp_dir("sweep1");
    let opts = SweepOptions {
        out: out.clone(),
        only: None,
        skip_methods: false,
        shard: None,
        resume: false,
        wall_ms: 10_000,
        steps: 2_000_000,
    };
    let outcome = run_sweep(&prog, &opts).unwrap();
    assert_eq!(outcome.selected, 2);
    assert_eq!(outcome.pass, 2);
    assert_eq!(outcome.fail, 0);
    let jsonl_text = std::fs::read_to_string(&outcome.jsonl).unwrap();
    let lines: Vec<&str> = jsonl_text.lines().filter(|l| !l.is_empty()).collect();
    assert_eq!(lines.len(), 4, "两个函数各一条 RUNNING + 一条终态记录");
    assert_eq!(lines.iter().filter(|l| l.contains("\"status\":\"RUNNING\"")).count(), 2);
    let recs: Vec<SweptRecord> = lines
        .iter()
        .filter(|l| !l.contains("\"status\":\"RUNNING\""))
        .map(|l| SweptRecord::from_line(l).expect("jsonl 行可解析"))
        .collect();
    assert!(recs.iter().all(|r| r.status == "PASS"));
    let main = recs.iter().find(|r| r.key == "MAIN").unwrap();
    assert!(main.steps > 0);
    assert!(main.stmts > 0 && main.covered > 0, "MAIN 覆盖率: {:?}", main);
    assert!(main.covered <= main.stmts);
    let summary = std::fs::read_to_string(&outcome.summary).unwrap();
    assert!(summary.contains("# vmdbg sweep summary"));
    assert!(summary.contains("- 清单（metadata.functions）: 2"));
    assert!(summary.contains("| PASS | 2 |"));
    assert!(outcome.stdout.iter().any(|l| l.starts_with("sweep 完成：清扫 2（PASS 2 / 失败 0）")));
    assert!(outcome.stderr.iter().any(|l| l.starts_with("sweep 进度 2/2")));
    // ledger 读取面能读回这份 sweep.jsonl
    let map = load_terminal(&outcome.jsonl).unwrap();
    assert_eq!(map.len(), 2);
}

#[test]
fn sweep_only_shard_resume_and_skip_methods() {
    let prog = open_prog();
    let out = tmp_dir("sweep2");
    // --only 过滤
    let opts = SweepOptions {
        out: out.clone(),
        only: Some("ADD2".to_string()),
        skip_methods: false,
        shard: None,
        resume: false,
        wall_ms: 10_000,
        steps: 2_000_000,
    };
    let o1 = run_sweep(&prog, &opts).unwrap();
    assert_eq!(o1.selected, 1);
    assert_eq!(o1.records[0].key, "ADD2");
    // resume：再跑同一 out，应跳过 1 个已终态
    let o2 = run_sweep(&prog, &SweepOptions { out: out.clone(), resume: true, ..opts.clone() }).unwrap();
    assert_eq!(o2.selected, 0, "resume 应跳过已终态函数");
    assert!(o2.stdout[0].contains("resume(跳过 1 个/终态集 1 个"));
    // shard 0/2 + 1/2 恰好各拿一个（全清 2 个函数）
    let mut seen = Vec::new();
    for i in 0..2u32 {
        let o = run_sweep(&prog, &SweepOptions {
            out: tmp_dir(&format!("shard{i}")),
            only: None,
            skip_methods: false,
            shard: Some((i, 2)),
            resume: false,
            wall_ms: 10_000,
            steps: 2_000_000,
        }).unwrap();
        for r in &o.records {
            seen.push(r.key.clone());
        }
    }
    seen.sort();
    assert_eq!(seen, vec!["ADD2".to_string(), "MAIN".to_string()]);
    // --skip-methods 在这份夹具上无方法函数，正常返回 2 个
    let o3 = run_sweep(&prog, &SweepOptions {
        out: tmp_dir("skipm"),
        only: None,
        skip_methods: true,
        shard: None,
        resume: false,
        wall_ms: 10_000,
        steps: 2_000_000,
    }).unwrap();
    assert_eq!(o3.selected, 2);
}

#[test]
fn sweep_step_limit_reports_non_pass() {
    let prog = open_prog();
    let out = tmp_dir("sweeplimit");
    let o = run_sweep(&prog, &SweepOptions {
        out,
        only: Some("^MAIN$".to_string()),
        skip_methods: false,
        shard: None,
        resume: false,
        wall_ms: 10_000,
        steps: 1,
    })
    .unwrap();
    assert_eq!(o.records.len(), 1);
    let r = &o.records[0];
    assert_eq!(r.status, "STEP_LIMIT", "rec={:?}", r);
    assert!(r.failed());
    assert_eq!(r.cls, "StepLimitExceeded");
    assert_eq!(r.steps, 1);
}

// ────────────────────────── CLI 端到端（子进程） ──────────────────────────

fn bin_path() -> PathBuf {
    // Cargo 为集成测试注入被测 bin 的真实路径，兼容自定义 CARGO_TARGET_DIR / target-dir。
    let p = PathBuf::from(env!("CARGO_BIN_EXE_rusera-dbg"));
    assert!(p.is_file(), "cargo 未构建 rusera-dbg 可执行文件: {}", p.display());
    p
}

#[test]
fn cli_call_trace_step_sweep_ledger_compare() {
    let exe = bin_path();
    let fixture = fixture_dir();
    let base = std::env::temp_dir().join(format!("rusera-dbg-cli-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();

    // call MAIN
    let out = std::process::Command::new(&exe)
        .args(["--erbc", fixture.to_str().unwrap(), "call", "MAIN"])
        .output()
        .unwrap();
    assert!(out.status.success(), "call MAIN 退出码 {:?}", out.status);
    let s = String::from_utf8_lossy(&out.stdout);
    assert!(s.contains("status=PASS"), "stdout={s}");
    assert!(s.contains("target=MAIN"));
    assert!(s.contains("--- console tail (1 lines) ---"));

    // call NOT_FOUND
    let out = std::process::Command::new(&exe)
        .args(["--erbc", fixture.to_str().unwrap(), "call", "NOPE"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stdout).contains("status=NOT_FOUND"));

    // trace ADD2 3,4 --out
    let tr_file = base.join("trace.txt");
    let out = std::process::Command::new(&exe)
        .args([
            "--erbc",
            fixture.to_str().unwrap(),
            "trace",
            "ADD2",
            "--args",
            "3,4",
            "--out",
            tr_file.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(out.status.success(), "trace 失败: {:?}", out.status);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("trace-file="), "stdout={stdout}");
    assert!(stdout.contains("status=PASS"));
    let tr = std::fs::read_to_string(&tr_file).unwrap();
    assert!(tr.contains("--- trace (2 entries, dropped-oldest 0) ---"), "tr={tr}");
    assert!(tr.contains("ADD2 28 op1 pc=44 0ns"));

    // step MAIN --break-fn ADD2
    let out = std::process::Command::new(&exe)
        .args([
            "--erbc",
            fixture.to_str().unwrap(),
            "step",
            "MAIN",
            "--steps",
            "100",
            "--break-fn",
            "ADD2",
        ])
        .output()
        .unwrap();
    assert!(out.status.success(), "step 失败 {:?}", out.status);
    let s = String::from_utf8_lossy(&out.stdout);
    assert!(s.contains("HIT_BREAKPOINT"), "stdout={s}");
    assert!(s.contains("stop=BREAKPOINT"), "stdout={s}");
    assert!(s.contains("stack=#1 MAIN:pc=15 <- #2 ADD2:pc=44"), "stdout={s}");

    // sweep + compare（base=head 全 PASS → diff 全 0）
    let sweep_dir = base.join("sweep");
    let out = std::process::Command::new(&exe)
        .args([
            "--erbc",
            fixture.to_str().unwrap(),
            "sweep",
            "--out",
            sweep_dir.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(out.status.success(), "sweep 失败 {:?}", out.status);
    let s = String::from_utf8_lossy(&out.stdout);
    assert!(s.contains("sweep 完成：清扫 2（PASS 2 / 失败 0）"), "stdout={s}");

    // 制造一份 head：把 ADD2 改写成失败记录，看 compare 出 FIXED/REGRESSED 语义
    let orig = std::fs::read_to_string(sweep_dir.join("sweep.jsonl")).unwrap();
    let head_line = orig
        .lines()
        .map(|l| {
            if l.contains("\"key\":\"ADD2\"") {
                l.replace("\"status\":\"PASS\"", "\"status\":\"CODEEE\"")
                    .replace("\"cls\":\"-\"", "\"cls\":\"CodeEE\"")
            } else {
                l.to_string()
            }
        })
        .collect::<Vec<_>>()
        .join("\n");
    let head = base.join("head.jsonl");
    std::fs::write(&head, head_line + "\n").unwrap();
    let out = std::process::Command::new(&exe)
        .args([
            "compare",
            "--base",
            sweep_dir.join("sweep.jsonl").to_str().unwrap(),
            "--head",
            head.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(out.status.success(), "compare 失败 {:?}", out.status);
    let s = String::from_utf8_lossy(&out.stdout);
    // base 全 PASS、head 多出 ADD2 的失败 → 新增 1（base 该函数无失败史）。
    assert!(s.contains("ledger diff: 新增 1 / 回归 0 / 修复 0 / 共有 0"), "stdout={s}");
    assert!(s.contains("== 新增 NEW (1) =="), "stdout={s}");

    // ledger dump 输出纯 jsonl（2 行）
    let out = std::process::Command::new(&exe)
        .args(["ledger", "dump", "--file", sweep_dir.join("sweep.jsonl").to_str().unwrap()])
        .output()
        .unwrap();
    assert!(out.status.success());
    let s = String::from_utf8_lossy(&out.stdout);
    assert_eq!(s.lines().count(), 2, "dump stdout={s}");
    assert!(s.lines().all(|l| l.starts_with('{')));
}
