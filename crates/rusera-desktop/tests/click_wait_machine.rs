//! 按钮命中 → 等待状态机联动定向用例（不依赖 GPU / 窗口）。
//!
//! 链：`ConsoleView::buttons` → 合成器逐行布局 → `button_hit_regions` →
//! `WaitMachine::enter(Click{regions})` → 指针移动 + 左键按下回传区域 id；区域外 /
//! 非左键 / 抬起不消费。`AnyKey` 等待下左键/右键按下均成立为 Ack。
//!
//! 缺口：runtime 目前不产出 `WaitSpec::Click`（GRAPHICS/WAITBUTTON lowering 在另一 lane），
//! 这里直接用 present 侧命中区构造等待规格；exec 接线后会话路由已把 Click/AnyKey/WaitKey
//! 派到原生 WaitMachine（`NativeSession` 路由表）。

use rusera_desktop::button_hit_regions;
use rusera_desktop::present::{
    ComposerConfig, ConsoleButton, ConsoleFrameComposer, ConsoleView, DisplaySnapshot, TextLine,
};
use rusera_vm_input::{
    ElementState, HitRegion, InputEvent, MouseButton, WaitMachine, WaitOutcome, WaitState,
    WaitValue,
};

fn view() -> ConsoleView {
    ConsoleView {
        lines: vec![TextLine::from_str("ab"), TextLine::from_str("aあb")],
        buttons: vec![
            ConsoleButton {
                line: 0,
                start_col: 0,
                end_col: 2,
                ..ConsoleButton::default()
            },
            ConsoleButton {
                line: 1,
                start_col: 1,
                end_col: 3,
                ..ConsoleButton::default()
            },
        ],
        ..ConsoleView::default()
    }
}

fn regions() -> Vec<HitRegion> {
    let cfg = ComposerConfig::new(320, 160);
    let v = view();
    let snap = DisplaySnapshot {
        console: v.clone(),
        ..DisplaySnapshot::default()
    };
    let frame = ConsoleFrameComposer::new(cfg.clone()).compose(&snap);
    button_hit_regions(&v, &frame.lines, &cfg)
}

fn mouse(state: ElementState, button: MouseButton) -> InputEvent {
    InputEvent::MouseInput { state, button }
}

#[test]
fn click_inside_region_left_press_satisfies_with_region_id() {
    let regions = regions();
    assert_eq!(regions.len(), 2);
    let mut m = WaitMachine::new();
    m.enter(
        WaitState::Click {
            regions: regions.clone(),
        },
        0,
    );
    // 先把指针移到按钮 0 内 (8, 8)。
    assert_eq!(
        m.feed(&InputEvent::PointerMoved { x: 8, y: 8 }, 0),
        WaitOutcome::Pending
    );
    let out = m.feed(&mouse(ElementState::Pressed, MouseButton::Left), 0);
    match out {
        WaitOutcome::Satisfied(WaitValue::Click(id)) => assert_eq!(id, 0),
        other => panic!("expected Satisfied(Click 0), got {other:?}"),
    }
    assert!(!m.is_waiting(), "命中满足后退出等待");

    // 按钮 1 内 (20, 40)。
    let mut m = WaitMachine::new();
    m.enter(
        WaitState::Click {
            regions: regions.clone(),
        },
        10,
    );
    assert_eq!(
        m.feed(&InputEvent::PointerMoved { x: 20, y: 40 }, 10),
        WaitOutcome::Pending
    );
    let out = m.feed(&mouse(ElementState::Pressed, MouseButton::Left), 10);
    match out {
        WaitOutcome::Satisfied(WaitValue::Click(id)) => assert_eq!(id, 1),
        other => panic!("expected Satisfied(Click 1), got {other:?}"),
    }
}

#[test]
fn click_outside_or_non_left_stays_pending() {
    let regions = regions();
    // 区域外按下：不消费，留在等待。
    let mut m = WaitMachine::new();
    m.enter(
        WaitState::Click {
            regions: regions.clone(),
        },
        0,
    );
    m.set_pointer(0, 0);
    assert_eq!(
        m.feed(&mouse(ElementState::Pressed, MouseButton::Left), 0),
        WaitOutcome::Pending
    );
    assert!(m.is_waiting());

    // 按钮 0 内但右键 / 中键 / 左键抬起：不满足。
    m.enter(
        WaitState::Click {
            regions: regions.clone(),
        },
        1,
    );
    m.set_pointer(8, 8);
    assert_eq!(
        m.feed(&mouse(ElementState::Pressed, MouseButton::Right), 1),
        WaitOutcome::Pending
    );
    assert_eq!(
        m.feed(&mouse(ElementState::Pressed, MouseButton::Middle), 1),
        WaitOutcome::Pending
    );
    assert_eq!(
        m.feed(&mouse(ElementState::Released, MouseButton::Left), 1),
        WaitOutcome::Pending
    );
    assert!(m.is_waiting());
}

#[test]
fn anykey_accepts_left_or_right_press_as_ack() {
    let mut m = WaitMachine::new();
    m.enter(WaitState::AnyKey, 0);
    assert_eq!(
        m.feed(&mouse(ElementState::Pressed, MouseButton::Left), 0),
        WaitOutcome::Satisfied(WaitValue::Ack)
    );

    m.enter(WaitState::AnyKey, 1);
    assert_eq!(
        m.feed(&mouse(ElementState::Pressed, MouseButton::Right), 1),
        WaitOutcome::Satisfied(WaitValue::Ack)
    );

    // 抬起不满足。
    m.enter(WaitState::AnyKey, 2);
    assert_eq!(
        m.feed(&mouse(ElementState::Released, MouseButton::Left), 2),
        WaitOutcome::Pending
    );
}
