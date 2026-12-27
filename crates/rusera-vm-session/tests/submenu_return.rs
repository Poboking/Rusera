//! W28-L5 定向单测：子菜单 RETURN 回到宿主菜单等待，不把会话终结成 Finished/Aborted。
//!
//! 背景：主菜单（链 B 宿主等待）投喂菜单编号（如 104）后，BeginFlow 经
//! `step_shop_wait` 的 UserShop 分支 `call_script("USERSHOP")`，内核在子菜单脚本的
//! `WAIT_INPUT` 挂起（链 A）。此时续泵描述 `begin_resume` 必须随链 A 等待一并保留；
//! 否则子菜单 `999` 逐层 RETURN、内核帧排空后，会话在 Returned 分支见不到恢复描述，
//! 直接落成 `Finished`（`terminal=returned`，看一眼道具列表就被踢出游戏）。
//!
//! 本镜像复刻该两段链：EVENTSHOP（SHOP Begin 目标）先挂链 A 等待，返回后落到宿主
//! 菜单；USERSHOP 子菜单再挂链 A 等待，返回后必须重新回到宿主菜单等待。
//!
//! 语义锚：C# `Process.cs` 的 `userShop` 主循环（`endCallShowShop` / `shopWaitInput`）
//! + `Function/CALL` 返回语义；SHOP.ERB `@USERSHOP` 分派后各列表函数 `RETURN RESULT`。
#![forbid(unsafe_code)]

use rusera_vm_exec::{
    FlatImage, FuncMeta, ProgramBuilder, Site, NO_EXPR, OP_BEGIN, OP_PRINT, OP_RETURN,
    OP_WAIT_INPUT,
};
use rusera_vm_session::{InputEvent, Session, SessionOptions, SessionState, WaitKind};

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

/// MAIN 发 `BEGIN SHOP`；EVENTSHOP 开菜单挂链 A 等待；USERSHOP 子菜单挂链 A 等待后 RETURN。
fn build_image() -> FlatImage {
    let mut b = ProgramBuilder::new();
    b.globals(1, 0);

    // MAIN: 0..2
    let tag = b.str_const("SHOP");
    b.add_stmt(OP_BEGIN, Site::Begin { expr: tag });
    b.add_stmt(OP_RETURN, Site::Return { expr: NO_EXPR });

    // EVENTSHOP: 2..6
    let open = b.template_form("shop-open", &[]);
    b.add_stmt(
        OP_PRINT,
        Site::Print {
            form: open,
            newline: true,
            wait: false,
        },
    );
    b.add_stmt(OP_WAIT_INPUT, Site::WaitInput);
    let after = b.template_form("shop-after", &[]);
    b.add_stmt(
        OP_PRINT,
        Site::Print {
            form: after,
            newline: true,
            wait: false,
        },
    );
    b.add_stmt(OP_RETURN, Site::Return { expr: NO_EXPR });

    // USERSHOP: 6..9
    let sub = b.template_form("submenu-open", &[]);
    b.add_stmt(
        OP_PRINT,
        Site::Print {
            form: sub,
            newline: true,
            wait: false,
        },
    );
    b.add_stmt(OP_WAIT_INPUT, Site::WaitInput);
    b.add_stmt(OP_RETURN, Site::Return { expr: NO_EXPR });

    b.add_func(meta("MAIN", 0, 2));
    b.add_func(meta("EVENTSHOP", 2, 6));
    b.add_func(meta("USERSHOP", 6, 9));
    b.finish().expect("valid image")
}

#[test]
fn submenu_return_reenters_host_menu_not_finished() {
    let mut s = Session::from_image(build_image(), opts("MAIN")).expect("session opens");

    // 链 A：EVENTSHOP 内核 WAIT_INPUT。
    assert_eq!(s.state(), SessionState::WaitInput);
    assert_eq!(s.waiting(), Some(WaitKind::Input));
    assert!(s.fault().is_none());
    assert_eq!(s.take_console_text(), "shop-open\n");

    // EVENTSHOP 返回 → 重入 BeginFlow，落宿主菜单等待（链 B），恢复描述保留。
    s.submit_input(InputEvent::Line("go".to_string()));
    s.tick(10).expect("resume EVENTSHOP");
    assert_eq!(s.state(), SessionState::WaitInput);
    assert_eq!(s.waiting(), Some(WaitKind::Input));
    assert!(s.host_input_await(), "EVENTSHOP 返回后应停在宿主菜单等待");
    assert!(s.begin_resume().is_some(), "宿主菜单等待必须保留恢复描述");
    assert!(s.fault().is_none());

    // 越界菜单编号 99 → UserShop 分支 `call_script("USERSHOP")`，内核在子菜单 WAIT_INPUT
    // 挂起（链 A）。关键断言：链 A 等待时恢复描述仍被保留（pre-fix 在此被清成 None）。
    s.shop_model().set_money(100);
    s.submit_begin_input(99);
    assert_eq!(s.state(), SessionState::WaitInput);
    assert_eq!(s.waiting(), Some(WaitKind::Input));
    assert!(
        !s.host_input_await(),
        "进入子菜单链 A 等待后不再是宿主对话框等待"
    );
    assert!(
        s.begin_resume().is_some(),
        "子菜单链 A 等待必须跨 tick 保留 BeginFlow 恢复描述，否则 RETURN 后落成 Finished"
    );
    assert!(s.take_console_text().contains("submenu-open"));
    assert!(s.fault().is_none());

    // 子菜单 999 返回 → USERSHOP RETURN、内核帧排空；必须重入 BeginFlow 回到宿主菜单等待，
    // 不得 Abort、不得落 Finished。
    s.submit_input(InputEvent::Line("999".to_string()));
    s.tick(10).expect("resume USERSHOP");
    assert_eq!(
        s.state(),
        SessionState::WaitInput,
        "子菜单 RETURN 后应回到宿主菜单等待，而不是 Finished"
    );
    assert_eq!(s.waiting(), Some(WaitKind::Input));
    assert!(
        s.host_input_await(),
        "子菜单返回后重建宿主菜单等待（链 B）"
    );
    assert!(s.begin_resume().is_some(), "回到宿主菜单等待仍须保留恢复描述");
    assert!(s.fault().is_none());
    assert!(
        !matches!(s.state(), SessionState::Finished),
        "子菜单 RETURN 不得终结会话"
    );
}
