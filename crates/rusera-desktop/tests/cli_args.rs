//! `tests/cli_args.rs` — `rusera-desktop-native` 的 CLI 参数（`--game-dir` /
//! `--turns` / `--input`）、`--help`、未知参数报错与多回合泵计数的定向用例。
//!
//! 全部 CPU-only：装载用 crate 自带 `fixtures/title_wait.erim` 或 `ProgramBuilder`
//! 现场编的扁平程序，不建 wgpu 设备、不依赖真实 erbc/游戏语料。

#![forbid(unsafe_code)]

use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU32, Ordering};

use rusera_desktop::cli::{parse_args, resolve_inputs, Args, Parsed, UNSUPPORTED_INPUT_PREFIXES};
use rusera_desktop::{
    pump, pump_turns, ConsoleFrameComposer, CountingPresenter, NativeSession, PumpOptions,
};
use rusera_present::ComposerConfig;
use rusera_vm_exec::{FuncMeta, ProgramBuilder, Site, NO_EXPR, OP_RETURN, OP_WAIT_INPUT};
use rusera_vm_session::InputEvent as SessionInput;

fn exe() -> &'static str {
    env!("CARGO_BIN_EXE_rusera-desktop-native")
}

fn fixture_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("fixtures/title_wait.erim")
}

fn composer() -> ConsoleFrameComposer {
    ConsoleFrameComposer::new(ComposerConfig::new(320, 240))
}

fn opts() -> PumpOptions {
    PumpOptions {
        entry: None,
        budget_per_step: 1_000_000,
        max_frames: 0,
        max_steps: 100,
        capture_final: false,
        now_start_ms: 0,
    }
}

fn temp_path(tag: &str) -> PathBuf {
    static SEQ: AtomicU32 = AtomicU32::new(0);
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    std::env::temp_dir().join(format!(
        "rusera_cli_args_{}_{}_{}.txt",
        std::process::id(),
        tag,
        n
    ))
}

fn argv(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| s.to_string()).collect()
}

fn parsed(items: &[&str]) -> Args {
    match parse_args(&argv(items)).expect("parse_args ok") {
        Parsed::Help => panic!("unexpected help"),
        Parsed::Args(a) => a,
    }
}

fn title_wait_session() -> NativeSession {
    let bytes = fs::read(fixture_path()).expect("read fixtures/title_wait.erim");
    let mut session = NativeSession::new();
    session.set_budget(1_000_000);
    let info = session
        .load_flat_bytes(&bytes)
        .expect("load title_wait erim");
    assert_eq!(info.entry_name, "SYSTEM_TITLE");
    session
}

/// `SYSTEM_TITLE: WAIT_INPUT; WAIT_INPUT; RETURN`（两个回合各吃一条输入后返回）。
fn two_wait_bytes() -> Vec<u8> {
    let mut b = ProgramBuilder::new();
    b.add_func(FuncMeta {
        name: "SYSTEM_TITLE".to_string(),
        entry: 0,
        end: 3,
        local_int: 0,
        local_str: 0,
        arg_int: 0,
        arg_str: 0,
        int_required: 0,
        str_required: 0,
        int_defaults: Vec::new(),
        str_defaults: Vec::new(),
    });
    b.add_stmt(OP_WAIT_INPUT, Site::WaitInput);
    b.add_stmt(OP_WAIT_INPUT, Site::WaitInput);
    b.add_stmt(OP_RETURN, Site::Return { expr: NO_EXPR });
    b.encode().expect("encode two-wait program")
}

fn two_wait_session() -> NativeSession {
    let bytes = two_wait_bytes();
    let mut session = NativeSession::new();
    session.set_budget(1_000_000);
    session.load_flat_bytes(&bytes).expect("load two-wait erim");
    session
}

// ---------- `--help` / 未知参数 / 缺值：走真二进制 ----------

#[test]
fn help_prints_all_arguments_and_exits_zero() {
    let out = Command::new(exe())
        .arg("--help")
        .output()
        .expect("run binary");
    assert!(out.status.success(), "status={:?}", out.status);
    let stdout = String::from_utf8_lossy(&out.stdout);
    for flag in [
        "--erbc-dir",
        "--erim",
        "--game-dir",
        "--turns",
        "--input",
        "--script",
        "--wgpu",
        "--live",
        "--frames",
        "--help",
    ] {
        assert!(stdout.contains(flag), "help missing {flag}:\n{stdout}");
    }
    assert!(stdout.contains("line:<text>"), "{stdout}");
    assert!(stdout.contains("choice:<n>"), "{stdout}");
    assert!(stdout.contains("cancel"), "{stdout}");
    assert!(stdout.contains("unsupported input kind"), "{stdout}");
}

#[test]
fn unknown_flag_errors_nonzero() {
    let out = Command::new(exe())
        .args(["--erim", "x.erim", "--bogus"])
        .output()
        .expect("run binary");
    assert!(!out.status.success(), "unknown flag must fail");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("unknown flag: --bogus"), "stderr={stderr}");
}

#[test]
fn missing_value_for_new_flag_errors_nonzero() {
    let out = Command::new(exe())
        .arg("--turns")
        .output()
        .expect("run binary");
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("missing value for --turns"),
        "stderr={stderr}"
    );
}

#[test]
fn zero_turns_errors_nonzero() {
    let out = Command::new(exe())
        .args(["--erim", "x.erim", "--turns", "0"])
        .output()
        .expect("run binary");
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("--turns"), "stderr={stderr}");
}

#[test]
fn unsupported_input_kind_errors_before_pump() {
    let out = Command::new(exe())
        .arg("--erim")
        .arg(fixture_path())
        .args(["--turns", "1", "--input", "key:13"])
        .output()
        .expect("run binary");
    assert!(!out.status.success(), "unsupported input must fail");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("unsupported input kind 'key:'"),
        "stderr={stderr}"
    );
}

#[test]
fn missing_game_dir_errors_before_load() {
    let missing = temp_path("no-such-game-dir");
    let _ = fs::remove_dir_all(&missing);
    let out = Command::new(exe())
        .arg("--erim")
        .arg(fixture_path())
        .arg("--game-dir")
        .arg(&missing)
        .output()
        .expect("run binary");
    assert!(!out.status.success(), "missing --game-dir must fail");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("ERROR --game-dir"), "stderr={stderr}");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(!stdout.contains("LOAD OK"), "stdout={stdout}");
}

// ---------- 解析/校验（库层） ----------

#[test]
fn parse_accepts_new_flags_in_both_spellings() {
    let gdir = temp_path("parse-game-dir");
    fs::create_dir_all(&gdir).expect("mkdir game dir");
    let a = parsed(&[
        "--erim",
        "x.erim",
        "--turns=2",
        "--input=line:7",
        "--input",
        "choice:0",
        "--game-dir",
        gdir.to_str().expect("utf8 temp path"),
    ]);
    assert_eq!(a.turns, 2);
    assert_eq!(a.inputs, vec!["line:7".to_string(), "choice:0".to_string()]);
    assert_eq!(a.game_dir.as_deref(), Some(gdir.as_path()));
    let inputs = a.validate().expect("validate ok");
    assert_eq!(
        inputs,
        vec![SessionInput::Line("7".into()), SessionInput::Choice(0)]
    );
    let _ = fs::remove_dir_all(&gdir);
}

#[test]
fn defaults_keep_single_turn_no_input() {
    let a = parsed(&["--erim", "x.erim"]);
    assert_eq!(a.turns, 1);
    assert!(a.inputs.is_empty());
    assert!(a.validate().unwrap().is_empty());
    // 原有开关仍按 语义解析。
    let a = parsed(&[
        "--wgpu", "--erim", "x.erim", "--frames", "3", "--shot", "out.png",
    ]);
    assert!(a.wgpu_window && a.live);
    assert_eq!(a.max_frames, 3);
    assert_eq!(a.shot, Some(PathBuf::from("out.png")));
}

#[test]
fn validate_game_dir_must_exist_and_be_directory() {
    let dir = temp_path("game-dir");
    fs::create_dir_all(&dir).expect("mkdir");
    let a = parsed(&["--erim", "x.erim"]);
    let mut with_dir = a.clone();
    with_dir.game_dir = Some(dir.clone());
    assert!(with_dir.validate().is_ok(), "existing directory accepted");

    let file = temp_path("game-file");
    fs::write(&file, b"not a dir").expect("write file");
    let mut with_file = a.clone();
    with_file.game_dir = Some(file.clone());
    let e = with_file.validate().unwrap_err();
    assert!(e.contains("not a directory"), "{e}");

    let missing = temp_path("missing-game-dir");
    let _ = fs::remove_dir_all(&missing);
    let mut with_missing = a;
    with_missing.game_dir = Some(missing);
    assert!(with_missing.validate().unwrap_err().contains("--game-dir"));

    let _ = fs::remove_dir_all(&dir);
    let _ = fs::remove_file(&file);
}

#[test]
fn validate_rejects_input_or_turns_with_script_or_window() {
    let script = parsed(&[
        "--erim", "x.erim", "--script", "wait:10", "--input", "line:7",
    ]);
    assert!(script.validate().unwrap_err().contains("互斥"));

    let script_turns = parsed(&["--erim", "x.erim", "--script", "wait:10", "--turns", "2"]);
    assert!(script_turns.validate().unwrap_err().contains("互斥"));

    let window = parsed(&["--erim", "x.erim", "--wgpu", "--input", "line:7"]);
    assert!(window.validate().unwrap_err().contains("wgpu"));

    let too_many = parsed(&[
        "--erim", "x.erim", "--turns", "1", "--input", "line:a", "--input", "line:b",
    ]);
    assert!(too_many.validate().unwrap_err().contains("--turns=1"));
}

#[test]
fn input_file_expands_one_spec_per_line() {
    let path = temp_path("inputs");
    fs::write(&path, "# comment\n\nline:7\r\nchoice: 1\ncancel\nhello\n")
        .expect("write input file");
    let expected = vec![
        SessionInput::Line("7".into()),
        SessionInput::Choice(1),
        SessionInput::Cancel,
        SessionInput::Line("hello".into()),
    ];
    let at = format!("@{}", path.display());
    assert_eq!(resolve_inputs(&[at]).unwrap(), expected);
    // 无前缀且路径存在 → 也按文件读。
    let plain = path.display().to_string();
    assert_eq!(resolve_inputs(&[plain]).unwrap(), expected);
    // 裸字符串不是文件 → 字面量 Line。
    assert_eq!(
        resolve_inputs(&["not a file 42".to_string()]).unwrap(),
        vec![SessionInput::Line("not a file 42".into())]
    );
    let e = resolve_inputs(&[format!("@{}", temp_path("missing").display())]).unwrap_err();
    assert!(e.contains("--input file"), "{e}");
    let _ = fs::remove_file(&path);
}

#[test]
fn all_documented_unsupported_prefixes_error() {
    for kind in UNSUPPORTED_INPUT_PREFIXES {
        let spec = format!("{kind}:x");
        let e = resolve_inputs(&[spec]).unwrap_err();
        assert!(e.contains("unsupported input kind"), "{kind}: {e}");
    }
}

// ---------- `--turns` 计数（CPU 泵，不建 wgpu） ----------

#[test]
fn single_turn_without_input_matches_pump() {
    let mut s1 = title_wait_session();
    let mut c1 = composer();
    let mut p1 = CountingPresenter::default();
    let base = pump(&mut s1, &mut c1, &mut p1, &opts()).expect("pump");

    let mut s2 = title_wait_session();
    let mut c2 = composer();
    let mut p2 = CountingPresenter::default();
    let r = pump_turns(&mut s2, &mut c2, &mut p2, &opts(), 1, &[]).expect("pump_turns");

    assert_eq!(r.terminal, base.terminal);
    assert_eq!(r.terminal, "awaiting_input");
    assert_eq!(r.pump_calls, base.pump_calls);
    assert_eq!(r.pump_calls, 1);
    assert_eq!(r.executed_total, base.executed_total);
    assert_eq!(r.console_seq, base.console_seq);
    assert_eq!(r.events, base.events);
    assert_eq!(r.frames_presented, base.frames_presented);
    assert_eq!(r.generation, base.generation);
    assert_eq!(r.turns_requested, 1);
    assert_eq!(r.turns_executed, 1);
    assert_eq!(base.turns_requested, 1);
    assert!(
        r.line().contains("turns_requested=1 turns_executed=1"),
        "{}",
        r.line()
    );
}

#[test]
fn one_turn_with_input_resumes_title_wait() {
    let mut s = title_wait_session();
    let mut c = composer();
    let mut p = CountingPresenter::default();
    let r = pump_turns(
        &mut s,
        &mut c,
        &mut p,
        &opts(),
        1,
        &[SessionInput::Line("7".into())],
    )
    .expect("pump_turns");
    assert_eq!(r.terminal, "returned");
    assert_eq!(r.return_int, Some(7));
    assert_eq!(r.turns_requested, 1);
    assert_eq!(r.turns_executed, 1);
    assert_eq!(r.pump_calls, 2, "pump_begin + 1 次消费输入的 pump_step");
    let lines: Vec<String> = s.lines().iter().map(|l| l.text()).collect();
    assert!(lines.iter().any(|t| t == "hello-title"), "lines={lines:?}");
}

#[test]
fn two_turns_consume_two_inputs_and_return() {
    // 对照：旧单拍只到第一个 WAIT_INPUT，不消费任何输入。
    let mut s0 = two_wait_session();
    let mut c0 = composer();
    let mut p0 = CountingPresenter::default();
    let base = pump(&mut s0, &mut c0, &mut p0, &opts()).expect("pump");
    assert_eq!(base.terminal, "awaiting_input");
    assert_eq!(base.pump_calls, 1);
    assert_eq!(base.turns_executed, 1);

    // 两个回合各喂一条输入 → 两次 WAIT_INPUT 都被满足后 RETURN。
    let mut s = two_wait_session();
    let mut c = composer();
    let mut p = CountingPresenter::default();
    let r = pump_turns(
        &mut s,
        &mut c,
        &mut p,
        &opts(),
        2,
        &[
            SessionInput::Line("first".into()),
            SessionInput::Line("second".into()),
        ],
    )
    .expect("pump_turns");
    assert_eq!(r.terminal, "returned", "{}", r.line());
    assert_eq!(r.turns_requested, 2);
    assert_eq!(r.turns_executed, 2);
    assert_eq!(r.pump_calls, 3, "pump_begin + 每回合 1 次 pump_step");
    assert!(r.executed_total > base.executed_total);
    assert_eq!(
        r.line().matches("turns_executed=2").count(),
        1,
        "{}",
        r.line()
    );
}

#[test]
fn turns_stop_early_at_return_or_missing_input() {
    // 程序 2 个输入回合后 Returned：请求 3 回合也只能执行 2 个。
    let mut s = two_wait_session();
    let mut c = composer();
    let mut p = CountingPresenter::default();
    let r = pump_turns(
        &mut s,
        &mut c,
        &mut p,
        &opts(),
        3,
        &[
            SessionInput::Line("a".into()),
            SessionInput::Line("b".into()),
        ],
    )
    .expect("pump_turns");
    assert_eq!(r.terminal, "returned");
    assert_eq!(r.turns_requested, 3);
    assert_eq!(r.turns_executed, 2);
    assert_eq!(r.pump_calls, 3);

    // 只给 1 条输入 + 请求 3 回合：第 2 回合停在第二个 WAIT_INPUT（未进入/未计入）。
    let mut s = two_wait_session();
    let mut c = composer();
    let mut p = CountingPresenter::default();
    let r = pump_turns(
        &mut s,
        &mut c,
        &mut p,
        &opts(),
        3,
        &[SessionInput::Line("only".into())],
    )
    .expect("pump_turns");
    assert_eq!(r.terminal, "awaiting_input");
    assert_eq!(r.turns_requested, 3);
    assert_eq!(r.turns_executed, 1);
    assert_eq!(r.pump_calls, 2);
    assert!(
        r.line().contains("turns_requested=3 turns_executed=1"),
        "{}",
        r.line()
    );
}
