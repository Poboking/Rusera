//! 宿主适配定向单测：`rusera-present` 按钮像素矩形 →
//! `rusera-vm-input::HitRegion`（`WaitState::Click` 的输入侧类型），并能被
//! `rusera_vm_input::hit_test` 命中；id 回指 `ConsoleView::buttons` 下标。

use rusera_desktop::button_hit_regions;
use rusera_desktop::present::{
    ComposerConfig, ConsoleButton, ConsoleFrameComposer, ConsoleView, DisplaySnapshot, TextLine,
};
use rusera_vm_input::{hit_test, WaitState};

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

#[test]
fn hit_regions_match_composer_layout_and_vm_input_hit_test() {
    let cfg = ComposerConfig::new(320, 160);
    let v = view();
    let snap = DisplaySnapshot {
        console: v.clone(),
        ..DisplaySnapshot::default()
    };
    let frame = ConsoleFrameComposer::new(cfg.clone()).compose(&snap);

    let regions = button_hit_regions(&v, &frame.lines, &cfg);
    assert_eq!(regions.len(), 2);
    assert_eq!(
        (
            regions[0].id,
            regions[0].x,
            regions[0].y,
            regions[0].w,
            regions[0].h
        ),
        (0, 8, 8, 24, 28)
    );
    assert_eq!(
        (
            regions[1].id,
            regions[1].x,
            regions[1].y,
            regions[1].w,
            regions[1].h
        ),
        (1, 20, 36, 36, 28)
    );

    // 命中落在哪个按钮：id 回查按钮表。
    let hit = hit_test(&regions, 20, 40).expect("(20,40) 应命中行 1 按钮");
    assert_eq!(hit.id, 1);
    assert_eq!(v.buttons[hit.id as usize].line, 1);
    let hit0 = hit_test(&regions, 8, 8).expect("左上角半开内应命中行 0 按钮");
    assert_eq!(hit0.id, 0);
    assert!(hit_test(&regions, 32, 8).is_none(), "右沿开区间不命中");
    assert!(hit_test(&regions, 7, 8).is_none(), "左沿外不命中");

    // 与 WaitState::Click 兼容（直接作 regions 装入）。
    let ws = WaitState::Click {
        regions: regions.clone(),
    };
    match &ws {
        WaitState::Click { regions: r } => assert_eq!(r, &regions),
        _ => panic!(),
    }
}
