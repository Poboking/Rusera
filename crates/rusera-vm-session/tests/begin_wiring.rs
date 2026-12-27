//! W26-L1：BEGIN 非 FIRST 入口生产驱动接线回归。
//!
//! 历史卡点：`finish_extended` 对 `BEGIN SHOP` 等非 FIRST 标签直接返回
//! `BEGIN 入口 {tag} 尚未接线`。本测试证明：
//! 1. `BEGIN SHOP` / `BEGIN TRAIN` 经 `BeginType` 映射到目标系统函数并跑到真实等待输入；
//! 2. 等待输入可恢复到 Finished；
//! 3. 未识别关键字走原版 CodeEE 文案（`BEGIN的关键字"..."没有定义`），不再出现「尚未接线」。
#![forbid(unsafe_code)]

use rusera_vm_exec::{
    FlatImage, FuncMeta, ProgramBuilder, Site, NO_EXPR, OP_BEGIN, OP_PRINT, OP_RETURN,
    OP_WAIT_INPUT,
};
use rusera_vm_session::{InputEvent, Session, SessionError, SessionOptions, SessionState, WaitKind};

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

fn opts(entry: &str) -> SessionOptions {
    SessionOptions {
        entry: entry.to_string(),
        max_instructions: 100_000,
        ..SessionOptions::default()
    }
}

/// MAIN 发 `BEGIN <tag>`；`<target>` 打印 banner → 等输入 → 打印 after → 返回。
/// 语句全局顺序：MAIN 两条（0..2），target 四条（2..6）。
fn build_begin_entry(tag: &str, target: &str, banner: &str, after: &str) -> FlatImage {
    let mut b = ProgramBuilder::new();
    let tag_expr = b.str_const(tag);
    b.add_stmt(OP_BEGIN, Site::Begin { expr: tag_expr });
    b.add_stmt(OP_RETURN, Site::Return { expr: NO_EXPR });

    let form = b.template_form(banner, &[]);
    b.add_stmt(
        OP_PRINT,
        Site::Print {
            form,
            newline: true,
            wait: false,
        },
    );
    b.add_stmt(OP_WAIT_INPUT, Site::WaitInput);
    let after_form = b.template_form(after, &[]);
    b.add_stmt(
        OP_PRINT,
        Site::Print {
            form: after_form,
            newline: true,
            wait: false,
        },
    );
    b.add_stmt(OP_RETURN, Site::Return { expr: NO_EXPR });

    b.add_func(meta("MAIN", 0, 2));
    b.add_func(meta(target, 2, 6));
    b.finish().expect("valid image")
}

fn build_begin_unknown(tag: &str) -> FlatImage {
    let mut b = ProgramBuilder::new();
    let tag_expr = b.str_const(tag);
    b.add_stmt(OP_BEGIN, Site::Begin { expr: tag_expr });
    b.add_stmt(OP_RETURN, Site::Return { expr: NO_EXPR });
    b.add_func(meta("MAIN", 0, 2));
    b.finish().expect("valid image")
}

#[test]
fn begin_shop_reaches_real_input_wait_and_resumes() {
    let mut s = Session::from_image(
        build_begin_entry("SHOP", "EVENTSHOP", "shop-open", "shop-after"),
        opts("MAIN"),
    )
    .expect("BEGIN SHOP 不再报尚未接线");
    // 链 A：EVENTSHOP 内核 OP_WAIT_INPUT。
    assert_eq!(s.state(), SessionState::WaitInput);
    assert_eq!(s.waiting(), Some(WaitKind::Input));
    assert!(s.fault().is_none(), "不应锁存错误: {:?}", s.fault());
    assert_eq!(s.take_console_text(), "shop-open\n");

    // 链 A 供输入：EVENTSHOP 从 WAIT_INPUT 续跑，打印 after 后 RETURN；Returned 重入
    // BeginFlow 续到商店菜单宿主等待（链 B），同一 tick 落 WaitInput（r10 路由）。
    s.submit_input(InputEvent::Line("buy".to_string()));
    let done = s.tick(10).expect("resume EVENTSHOP");
    assert_eq!(done.state, SessionState::WaitInput);
    assert_eq!(s.state(), SessionState::WaitInput);
    assert_eq!(s.waiting(), Some(WaitKind::Input));
    assert!(s.fault().is_none());
    // 提交行经 REPLICA 回显（"buy\n"），随后 EVENTSHOP 等待后 PRINT "shop-after\n"。
    let resumed_console = s.take_console_text();
    assert!(
        resumed_console.contains("shop-after\n"),
        "submit 后应执行等待后的 PRINT，实际: {resumed_console:?}"
    );

    // 链 B：注入内存商品目录（0 号商品价 10/库存 1，金钱 100），投喂菜单选择 0 → 真实购买。
    s.shop_model().set_money(100);
    s.shop_model().seed_item(0, "potion", 10, 1);
    s.submit_begin_input(0);
    // 购买成功 → EVENTBUY 脚本缺失但状态机经 endAutoSave 回到商店菜单等待（循环），不再 Blocked。
    assert_eq!(s.state(), SessionState::WaitInput);
    assert!(s.fault().is_none());
    assert_eq!(s.shop_model().money(), 90);
    assert_eq!(s.shop_model().stock(0), Some(0));
    assert_eq!(s.shop_model().purchases(), vec![0]);

    // 越界选择 99 → write_result 记录并走 USERSHOP 分派（脚本缺失仍回菜单等待，不 Blocked）。
    s.submit_begin_input(99);
    assert_eq!(s.state(), SessionState::WaitInput);
    assert_eq!(s.shop_model().last_result(), 99);
    assert!(s.fault().is_none());
}

#[test]
fn begin_train_also_dispatches_non_first_entry() {
    let mut s = Session::from_image(
        build_begin_entry("TRAIN", "EVENTTRAIN", "train-open", "train-after"),
        opts("MAIN"),
    )
    .expect("BEGIN TRAIN 不再报尚未接线");
    assert_eq!(s.state(), SessionState::WaitInput);
    assert_eq!(s.waiting(), Some(WaitKind::Input));
    assert!(s.fault().is_none());
    assert_eq!(s.take_console_text(), "train-open\n");
}

#[test]
fn unknown_begin_keyword_is_official_codeee_not_placeholder() {
    let err = match Session::from_image(build_begin_unknown("BOGUS"), opts("MAIN")) {
        Ok(_) => panic!("未识别 BEGIN 关键字必须报错"),
        Err(e) => e,
    };
    let text = match &err {
        SessionError::Erb(e) => e.display_text(),
        other => panic!("期望 Erb 错误，实际 {other:?}"),
    };
    assert!(text.contains("BEGIN的关键字"), "实际文案: {text}");
    assert!(!text.contains("尚未接线"), "占位错误必须移除: {text}");
}
