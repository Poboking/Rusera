//! W27-L2 Display 渲染/样式/工具提示族 exec 侧定向测试。
//!
//! 经 `OP_W19_LONG` + `Site::W19Long { kind, a, b, c }` 进入真实派发路径
//! （`long_statements::h_w19_long` → `display::h_w27_long`）。
//! 语义锚见 `src/display.rs` 模块头与各 handler 注释。
#![forbid(unsafe_code)]

use rusera_vm_exec::{
    CallError, CharaDisplayPort, ExprIdx, ExecConfig, FlatImage, FuncMeta, KernelExec, VarRef,
    EXPR_INC_AFTER, NO_EXPR, OP_RETURN, OP_SKIP_DISP, OP_W19_LONG, PrintKind, ProgramBuilder, Site,
    StepOutcome,
};
use rusera_vm_host::{
    BgImageOp, CharaDataKind, CharaPalamEntry, CharaStatEntry, HostBundle,
};
use rusera_vm_store::{make_def, Storage, VariableStore};
use rusera_vm_types::{ErbError, ErbStr};

// 与 src/display.rs::display_kind 对齐（集成测试不可见 pub(crate) 常量）。
const K_BAR: u8 = 40;
const K_BARL: u8 = 41;
const K_SET_BG_COLOR_BY_NAME: u8 = 42;
const K_HTML_ISLAND: u8 = 43;
const K_HTML_ISLAND_CLEAR: u8 = 44;
const K_PRINT_ABL: u8 = 45;
const K_PRINT_PALAM: u8 = 46;
const K_PRINT_ITEM: u8 = 47;
const K_PRINT_SHOPITEM: u8 = 48;
const K_SET_BG_IMAGE: u8 = 49;
const K_REMOVE_BG_IMAGE: u8 = 50;
const K_CLEAR_BG_IMAGE: u8 = 51;
const K_PRINT_IMG: u8 = 52;
const K_PRINT_RECT: u8 = 16;
const K_PRINT_SPACE: u8 = 17;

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
    b.globals(1, 0);
    fill(&mut b);
    b.add_stmt(OP_RETURN, Site::Return { expr: NO_EXPR });
    let end = b.stmt_count();
    b.add_func(meta("MAIN", 0, end));
    b.finish().expect("valid image")
}

fn run(img: FlatImage, store: Option<VariableStore>, host: bool) -> KernelExec<FlatImage> {
    let mut exec = KernelExec::new(img, ExecConfig::default());
    if let Some(store) = store {
        exec.set_system_store(store);
    }
    if host {
        exec.set_host(HostBundle::new());
    }
    let out = exec.call_function("MAIN", 100_000, 0);
    assert!(out.is_ok(), "call failed: {out:?}");
    exec
}

fn run_expect_err(img: FlatImage, store: Option<VariableStore>) -> String {
    let mut exec = KernelExec::new(img, ExecConfig::default());
    if let Some(store) = store {
        exec.set_system_store(store);
    }
    let out: Result<StepOutcome, CallError> = exec.call_function("MAIN", 100_000, 0);
    let err = out.expect_err("expected Code error");
    match err.erb() {
        Some(ErbError::Code { message, .. }) => message.to_string(),
        other => panic!("expected ErbError::Code, got {other:?}"),
    }
}

fn text_chunks(exec: &mut KernelExec<FlatImage>) -> Vec<String> {
    exec.console_delta(0)
        .chunks
        .iter()
        .filter(|c| c.kind == PrintKind::Text)
        .map(|c| c.text.to_string())
        .collect()
}

fn w19(pb: &mut ProgramBuilder, kind: u8, a: rusera_vm_exec::ExprIdx, b: rusera_vm_exec::ExprIdx, c: rusera_vm_exec::ExprIdx) {
    pb.add_stmt(OP_W19_LONG, Site::W19Long { kind, a, b, c });
}

#[test]
fn bar_fills_and_barl_emits_newline() {
    // 锚：Kotlin StatementExecutor.kt:467-476 + createBar :5561-5574。
    let img = build_main(|b| {
        let v = b.int_const(3);
        let max = b.int_const(10);
        let len = b.int_const(10);
        w19(b, K_BAR, v, max, len);
    });
    let mut exec = run(img, None, false);
    assert_eq!(text_chunks(&mut exec), vec!["[***.......]".to_string()]);

    let img = build_main(|b| {
        let v = b.int_const(0);
        let max = b.int_const(10);
        let len = b.int_const(5);
        w19(b, K_BARL, v, max, len);
    });
    let mut exec = run(img, None, false);
    assert_eq!(text_chunks(&mut exec), vec!["[.....]".to_string()]);
    let nl = exec
        .console_delta(0)
        .chunks
        .iter()
        .filter(|c| c.kind == PrintKind::Newline)
        .count();
    assert_eq!(nl, 1, "BARL 末尾应产生一个换行块");
}

#[test]
fn bar_invalid_max_reports_code_error() {
    let img = build_main(|b| {
        let v = b.int_const(1);
        let max = b.int_const(0);
        let len = b.int_const(10);
        w19(b, K_BAR, v, max, len);
    });
    let msg = run_expect_err(img, None);
    assert!(msg.contains("BAR的最大值不为正值"), "got: {msg}");
}

#[test]
fn bar_numeric_arguments_truncate_real_values() {
    // C# SingleFloatTerm.GetIntValue: (long)fValue，3.5 → 3。
    let img = build_main(|b| {
        let v = b.float_const(3.5);
        let max = b.int_const(10);
        let len = b.int_const(5);
        w19(b, K_BAR, v, max, len);
    });
    let mut exec = run(img, None, false);
    assert_eq!(text_chunks(&mut exec), vec!["[*....]".to_string()]);
}

#[test]
fn set_bg_color_by_name_sets_background() {
    // 锚：Kotlin StatementExecutor.kt:489-492（back=true）。
    let img = build_main(|b| {
        let name = b.str_const("blue");
        w19(b, K_SET_BG_COLOR_BY_NAME, name, NO_EXPR, NO_EXPR);
    });
    let exec = run(img, None, false);
    assert_eq!(exec.console_back_color(), Some((0, 0, 255)));
}

#[test]
fn html_island_add_and_clear() {
    let img = build_main(|b| {
        let s = b.str_const("<b>island</b>");
        w19(b, K_HTML_ISLAND, s, NO_EXPR, NO_EXPR);
    });
    let exec = run(img, None, true);
    let islands = exec.host().expect("host").console().html_islands();
    assert_eq!(islands.len(), 1);
    assert_eq!(islands[0].to_string(), "<b>island</b>");

    // 同一程序内 add 后 clear：最终账本为空（clear 无条件执行）。
    let img = build_main(|b| {
        let s = b.str_const("x");
        w19(b, K_HTML_ISLAND, s, NO_EXPR, NO_EXPR);
        w19(b, K_HTML_ISLAND_CLEAR, NO_EXPR, NO_EXPR, NO_EXPR);
    });
    let exec = run(img, None, true);
    assert!(exec.host().expect("host").console().html_islands().is_empty());
}

#[test]
fn print_rect_and_space_record_host_ledger() {
    // 锚：Kotlin StatementExecutor.kt:648-663；rect 缺省前景 0xC0C0C0。
    let img = build_main(|b| {
        let x = b.int_const(10);
        let y = b.int_const(20);
        w19(b, K_PRINT_RECT, x, y, NO_EXPR);
        let w = b.int_const(5);
        let h = b.int_const(7);
        w19(b, K_PRINT_SPACE, w, h, NO_EXPR);
    });
    let exec = run(img, None, true);
    let shapes = exec.host().expect("host").graphics().display_shapes();
    assert_eq!(shapes.len(), 2);
    assert_eq!(shapes[0].kind, rusera_vm_host::DisplayShapeKind::Rect);
    assert_eq!(shapes[0].params, vec![(10, false), (20, false)]);
    assert_eq!(shapes[0].color, Some((0xC0, 0xC0, 0xC0)));
    assert_eq!(shapes[1].kind, rusera_vm_host::DisplayShapeKind::Space);
    assert_eq!(shapes[1].params, vec![(5, false), (7, false)]);
    assert_eq!(shapes[1].color, None);
}

#[test]
fn print_rect_gated_by_skip_print() {
    let img = build_main(|b| {
        let one = b.int_const(1);
        b.add_stmt(OP_SKIP_DISP, Site::SkipDisp { expr: one });
        let x = b.int_const(1);
        w19(b, K_PRINT_RECT, x, NO_EXPR, NO_EXPR);
    });
    let exec = run(img, None, true);
    assert!(
        exec.host().expect("host").graphics().display_shapes().is_empty(),
        "skipPrint 下 PRINT_RECT 不应落宿主命令"
    );
}

#[test]
fn bg_image_set_remove_clear_record_commands() {
    let img = build_main(|b| {
        let name = b.str_const("bg.png");
        let depth = b.int_const(3);
        let opacity = b.int_const(80);
        w19(b, K_SET_BG_IMAGE, name, depth, opacity);
        let name2 = b.str_const("bg.png");
        w19(b, K_REMOVE_BG_IMAGE, name2, NO_EXPR, NO_EXPR);
        w19(b, K_CLEAR_BG_IMAGE, NO_EXPR, NO_EXPR, NO_EXPR);
    });
    let exec = run(img, None, true);
    let cmds = exec.host().expect("host").graphics().bg_image_cmds();
    assert_eq!(cmds.len(), 3);
    assert_eq!(cmds[0].op, BgImageOp::Set);
    assert_eq!(cmds[0].name, "bg.png");
    assert_eq!(cmds[0].depth, Some(3));
    assert_eq!(cmds[0].opacity, Some(80));
    assert_eq!(cmds[1].op, BgImageOp::Remove);
    assert_eq!(cmds[1].name, "bg.png");
    assert_eq!(cmds[2].op, BgImageOp::Clear);
}

#[test]
fn print_img_records_three_names() {
    // 锚：Kotlin StatementExecutor.kt:2762-2789（name/nameb/namem）。
    let img = build_main(|b| {
        let n = b.str_const("a.png");
        let nb = b.str_const("b.png");
        let nm = b.str_const("m.png");
        w19(b, K_PRINT_IMG, n, nb, nm);
    });
    let exec = run(img, None, true);
    let imgs = exec.host().expect("host").graphics().print_images();
    assert_eq!(imgs.len(), 1);
    assert_eq!(imgs[0].name, "a.png");
    assert_eq!(imgs[0].name_b.as_deref(), Some("b.png"));
    assert_eq!(imgs[0].name_m.as_deref(), Some("m.png"));
}

#[test]
fn print_img_dedicated_site_forwards_ordered_mixed_parts() {
    let img = build_main(|b| {
        let n = b.str_const("main.png");
        let nb = b.str_const("b.png");
        let nm = b.str_const("m.png");
        let p0 = b.int_const(4);
        let p1 = b.int_const(9);
        let p2 = b.int_const(-3);
        let values: [ExprIdx; 3] = [p0, p1 | 0x8000_0000, p2 | 0x8000_0000];
        let start = b.push_w21l4_args(&values);
        b.add_stmt(OP_W19_LONG, Site::PrintImg {
            name: n, name_b: nb, name_m: nm, parts_start: start, parts_len: 3,
        });
    });
    let exec = run(img, None, true);
    let imgs = exec.host().expect("host").graphics().print_images();
    assert_eq!(imgs.len(), 1);
    assert_eq!(imgs[0].name, "main.png");
    assert_eq!(imgs[0].name_b.as_deref(), Some("b.png"));
    assert_eq!(imgs[0].name_m.as_deref(), Some("m.png"));
    assert_eq!(imgs[0].params, vec![(4, false), (9, true), (-3, true)]);
}

#[test]
fn print_item_empty_store_emits_none() {
    // 锚：Kotlin StatementExecutor.kt:5319-5336（无持有物品时追加「なし」）。
    let store = VariableStore::new_system(1);
    let img = build_main(|b| {
        w19(b, K_PRINT_ITEM, NO_EXPR, NO_EXPR, NO_EXPR);
    });
    let mut exec = run(img, Some(store), false);
    let chunks = text_chunks(&mut exec);
    assert_eq!(chunks.len(), 1);
    assert!(chunks[0].contains("所持アイテム："), "got: {}", chunks[0]);
    assert!(chunks[0].ends_with("なし"), "got: {}", chunks[0]);
}

#[test]
fn print_abl_out_of_range_reports_oor() {
    // 锚：W26 纯核 OOR 文案；target=9 超过 char_count=0。
    let store = VariableStore::new_system(0);
    let img = build_main(|b| {
        let t = b.int_const(9);
        w19(b, K_PRINT_ABL, t, NO_EXPR, NO_EXPR);
    });
    let msg = run_expect_err(img, Some(store));
    assert!(msg.contains("不存在的注册角色"), "got: {msg}");
}

#[test]
fn print_abl_reads_names_and_values_from_logical_store_columns() {
    let mut store = VariableStore::new_system(1);
    store.set_active_chara_count(1).unwrap();
    store.write_int("ABL", &[0, 0], 10).unwrap();
    let name_slot = store
        .defs()
        .iter()
        .find(|d| d.name == "ABLNAME")
        .expect("ABLNAME def")
        .index as usize;
    store.set_csv_name(name_slot, 0, "力").unwrap();
    let img = build_main(|b| {
        let target = b.int_const(0);
        w19(b, K_PRINT_ABL, target, NO_EXPR, NO_EXPR);
    });
    let mut exec = run(img, Some(store), false);
    assert_eq!(text_chunks(&mut exec), vec!["力LV10 ".to_string()]);
}

#[test]
fn print_abl_store_fault_propagates_instead_of_printing_empty() {
    let mut store = VariableStore::empty(1);
    store.set_active_chara_count(1).unwrap();
    let img = build_main(|b| {
        let target = b.int_const(0);
        w19(b, K_PRINT_ABL, target, NO_EXPR, NO_EXPR);
    });
    let msg = run_expect_err(img, Some(store));
    assert!(msg.contains("ABL") && msg.contains("未定义"), "got: {msg}");
}

struct NoopCharaDisplayPort;

impl CharaDisplayPort for NoopCharaDisplayPort {
    fn publish_stat(
        &mut self,
        _target: i64,
        _kind: CharaDataKind,
        _raw_line: String,
        _stats: Vec<CharaStatEntry>,
    ) {
    }

    fn publish_palam(
        &mut self,
        _target: i64,
        _raw_line: String,
        _palam: Vec<CharaPalamEntry>,
    ) {
    }
}

#[test]
fn print_abl_target_expression_evaluates_once_with_display_port() {
    let mut b = ProgramBuilder::new();
    b.globals(2, 0);
    let target = b.inc_dec(EXPR_INC_AFTER, VarRef::GlobalInt(1));
    w19(&mut b, K_PRINT_ABL, target, NO_EXPR, NO_EXPR);
    b.add_stmt(OP_RETURN, Site::Return { expr: NO_EXPR });
    let end = b.stmt_count();
    b.add_func(meta("MAIN", 0, end));
    let img = b.finish().expect("valid image");

    let mut store = VariableStore::new_system(1);
    store.set_active_chara_count(1).unwrap();
    store.write_int("ABL", &[0, 0], 10).unwrap();
    let name_slot = store
        .defs()
        .iter()
        .find(|d| d.name == "ABLNAME")
        .expect("ABLNAME def")
        .index as usize;
    store.set_csv_name(name_slot, 0, "力").unwrap();

    let mut exec = KernelExec::new(img, ExecConfig::default());
    exec.set_system_store(store);
    exec.set_chara_display_port(Some(Box::new(NoopCharaDisplayPort)));
    let out = exec.call_function("MAIN", 100_000, 0);
    assert!(out.is_ok(), "call failed: {out:?}");
    assert_eq!(exec.global_int(1), Some(1), "PRINT_ABL 目标表达式只能求值一次");
    assert_eq!(text_chunks(&mut exec), vec!["力LV10 ".to_string()]);
}

#[test]
fn print_palam_store_fault_propagates_instead_of_fake_zero() {
    let mut store = VariableStore::empty(1);
    store.set_active_chara_count(1).unwrap();
    let img = build_main(|b| {
        let target = b.int_const(0);
        w19(b, K_PRINT_PALAM, target, NO_EXPR, NO_EXPR);
    });
    let msg = run_expect_err(img, Some(store));
    assert!(msg.contains("PALAM") && msg.contains("未定义"), "got: {msg}");
}

#[test]
fn print_item_missing_name_table_reports_store_error() {
    let defs = vec![make_def("ITEM", Storage::GInt1, 0, &[2], true)];
    let mut store = VariableStore::from_defs(defs, 0);
    store.write_int("ITEM", &[0], 2).unwrap();
    let img = build_main(|b| {
        w19(b, K_PRINT_ITEM, NO_EXPR, NO_EXPR, NO_EXPR);
    });
    let msg = run_expect_err(img, Some(store));
    assert!(msg.contains("ITEMNAME") && msg.contains("未定义"), "got: {msg}");
}

fn shop_store() -> VariableStore {
    // 对齐真实系统布局：ITEM/ITEMSALES/ITEMPRICE 是整数数组，ITEMNAME 才是 CSV 名字列。
    let defs = vec![
        make_def("ITEMSALES", Storage::GInt1, 0, &[8], true),
        make_def("ITEM", Storage::GInt1, 1, &[8], true),
        make_def("ITEMPRICE", Storage::GInt1, 2, &[8], true),
        make_def("ITEMNAME", Storage::GStr1, 0, &[8], true),
    ];
    let mut store = VariableStore::from_defs(defs, 0);
    store.write_int("ITEMSALES", &[0], 1).unwrap();
    store.write_int("ITEM", &[0], 1).unwrap();
    store.write_str("ITEMNAME", &[0], &ErbStr::from_str("药")).unwrap();
    store.write_int("ITEMPRICE", &[0], 100).unwrap();
    store
}

fn run_shopitem(store: VariableStore, host: HostBundle) -> KernelExec<FlatImage> {
    let img = build_main(|b| {
        w19(b, K_PRINT_SHOPITEM, NO_EXPR, NO_EXPR, NO_EXPR);
    });
    let mut exec = KernelExec::new(img, ExecConfig::default());
    exec.set_system_store(store);
    exec.set_host(host);
    let out = exec.call_function("MAIN", 100_000, 0);
    assert!(out.is_ok(), "call failed: {out:?}");
    exec
}

#[test]
fn print_shopitem_default_money_prefix() {
    // 锚：Kotlin StatementExecutor.kt:1387-1391 缺省 MoneyFirst=true/MoneyLabel="$"（ConfigData.cs:159-160）。
    let mut exec = run_shopitem(shop_store(), HostBundle::new());
    assert_eq!(text_chunks(&mut exec), vec!["[0] 药($100)".to_string()]);
}

#[test]
fn print_shopitem_host_config_overrides_money() {
    // 宿主 ConfigPort 注入 MONEYLABEL/MONEYFIRST 后，SHOPITEM 与 MONEYSTR 共用 resolve_money_config。
    let mut host = HostBundle::new();
    host.config_mut().set_str("MONEYLABEL", "円");
    host.config_mut().set_int("MONEYFIRST", 0);
    let mut exec = run_shopitem(shop_store(), host);
    assert_eq!(text_chunks(&mut exec), vec!["[0] 药(100円)".to_string()]);
}

#[test]
fn print_item_resolves_physical_itemname_column() {
    let img = build_main(|b| {
        w19(b, K_PRINT_ITEM, NO_EXPR, NO_EXPR, NO_EXPR);
    });
    let mut exec = run(img, Some(shop_store()), false);
    assert_eq!(text_chunks(&mut exec), vec!["所持アイテム：药(1) ".to_string()]);
}
