//! W12-DISPLAY2 按钮命中区定向单测：列区间半开、与绘制同一把尺（`unit_prefix_widths`
//! + `ComposerConfig`）、UTF-16 列、整行带、滚出视口跳过、越界/空区间收敛、命中测试
//! 半开与优先级。
//!
//! 锚：Kotlin `ButtonLayer.hit`（区间 `[colStart, colEnd)`，与绘制侧列推进同一把尺，
//! 无纵向信息调用方整行可点）；C# `EmueraConsole.cs:2361` 原版像素判式
//! `PointX > x || PointX + Width < x`（半开整格形态的祖先）；文本节点缺省纵盒
//! `[0, FontSize]`（`AConsoleDisplayNode.cs:29-31`）。

use rusera_present::*;

fn cfg() -> ComposerConfig {
    ComposerConfig::new(320, 160)
}

fn line(text: &str) -> TextLine {
    TextLine::from_str(text)
}

fn button(line: u32, start_col: u32, end_col: u32) -> ConsoleButton {
    ConsoleButton {
        line,
        start_col,
        end_col,
        ..ConsoleButton::default()
    }
}

fn view(lines: Vec<TextLine>, buttons: Vec<ConsoleButton>) -> ConsoleView {
    ConsoleView {
        lines,
        buttons,
        ..ConsoleView::default()
    }
}

fn layout_of(cfg: &ComposerConfig, console: &ConsoleView) -> Vec<LineLayout> {
    let snap = DisplaySnapshot {
        console: console.clone(),
        ..DisplaySnapshot::default()
    };
    let mut composer = ConsoleFrameComposer::new(cfg.clone());
    composer.compose(&snap).lines
}

#[test]
fn half_width_and_full_width_columns_map_to_pixels() {
    let c = cfg();
    // 默认配置：margin 8 / font 24 / line_height 28 / half = 12。
    let v = view(vec![line("ab"), line("aあb")], vec![button(0, 0, 2), button(1, 1, 3)]);
    let areas = button_hit_areas(&v, &layout_of(&c, &v), &c, None);
    assert_eq!(areas.len(), 2);

    // 行 0「ab」列 [0,2)：2 个半角 = 24px，x=8..32，y=8..36。
    let a = &areas[0];
    assert_eq!((a.button_index, a.line_index), (0, 0));
    assert_eq!(a.rect(), [8, 8, 24, 28]);

    // 行 1「aあb」列 [1,3)：半角 12 + 全角 24 = 36px，x=20..56，y=36..64。
    let b = &areas[1];
    assert_eq!((b.button_index, b.line_index), (1, 1));
    assert_eq!(b.rect(), [20, 36, 36, 28]);

    // 全角单列按钮：24px。
    let v2 = view(vec![line("あ")], vec![button(0, 0, 1)]);
    let a2 = button_hit_areas(&v2, &layout_of(&c, &v2), &c, None);
    assert_eq!(a2[0].rect(), [8, 8, 24, 28]);
}

#[test]
fn columns_are_utf16_code_units() {
    let c = cfg();
    // 「𝕏」= U+1D54F，UTF-16 = 2 个 code unit（孤立代理各按 1 全角占位宽）。
    // 行 units = [D835, DD4F, 'a']；按钮 [2,3) 是「a」半角 12px。
    let v = view(vec![line("𝕏a")], vec![button(0, 2, 3)]);
    let a = button_hit_areas(&v, &layout_of(&c, &v), &c, None);
    assert_eq!(a.len(), 1);
    // 前缀宽：0→0，1→24，2→24，3→36（见 unit_prefix_widths 孤立代理占位口径）。
    assert_eq!(a[0].rect(), [8 + 24, 8, 12, 28]);
}

#[test]
fn buttons_scrolled_out_of_view_are_skipped() {
    let c = cfg();
    // 160 高、行高 28、上下边距 8 → 可视 5 行；6 行 tail 跟随 ⇒ 可视行 1..=5。
    let lines: Vec<TextLine> = (0..6).map(|_| line("x")).collect();
    let v = view(lines, vec![button(0, 0, 1), button(3, 0, 1), button(5, 0, 1)]);
    let lay = layout_of(&c, &v);
    // 建立前提：布局只含可视行。
    let idx: Vec<usize> = lay.iter().map(|l| l.line_index).collect();
    assert_eq!(idx, vec![1, 2, 3, 4, 5]);

    let areas = button_hit_areas(&v, &lay, &c, None);
    // 行 0 滚出视口 → 不产出；行 3 槽位 2（y=8+2*28=64）；行 5 槽位 4（y=120）。
    let got: Vec<(usize, [i32; 4])> = areas.iter().map(|a| (a.line_index, a.rect())).collect();
    assert_eq!(got, vec![(3, [8, 64, 12, 28]), (5, [8, 120, 12, 28])]);
    // 输出顺序 = 按钮表顺序（跳过行 0 后 3 在 5 前）；button_index 保留原下标。
    assert_eq!(areas[0].button_index, 1);
    assert_eq!(areas[1].button_index, 2);
}

#[test]
fn out_of_range_and_empty_ranges_are_clamped_or_skipped() {
    let c = cfg();
    let v = view(
        vec![line("ab")],
        vec![
            button(0, 1, 99), // 右端越界 → 收敛到行宽 2 列：12px
            button(0, 2, 1),  // 反向 → 跳过
            button(0, 1, 1),  // 空 → 跳过
            button(0, 5, 9),  // 起点越界 → 收敛后为空 → 跳过
            button(7, 0, 1),  // 行不存在 → 跳过
        ],
    );
    let areas = button_hit_areas(&v, &layout_of(&c, &v), &c, None);
    assert_eq!(areas.len(), 1);
    assert_eq!(areas[0].button_index, 0);
    assert_eq!(areas[0].rect(), [20, 8, 12, 28]);
}

#[test]
fn half_cell_override_and_shared_boundary_rounding_tile_without_overlap() {
    let mut c = cfg();
    c.half_cell_width_px = 10.5;
    // 相邻两个按钮 [0,1) 与 [1,3)：共享边界 8 + 10.5 = 18.5 → 同一取整函数 → 19。
    let v = view(
        vec![line("abc")],
        vec![button(0, 0, 1), button(0, 1, 3)],
    );
    let areas = button_hit_areas(&v, &layout_of(&c, &v), &c, None);
    assert_eq!(areas.len(), 2);
    let a = &areas[0];
    let b = &areas[1];
    assert_eq!((a.x, a.x + a.w), (8, 19));
    // 右沿 = 8 + 10.5*3 = 39.5 → 40。
    assert_eq!((b.x, b.x + b.w), (19, 40));
    // 无缝无叠：前一个右沿 == 后一个左沿。
    assert_eq!(a.x + a.w, b.x);
}

#[test]
fn hit_test_is_half_open_and_first_match_wins() {
    let area = ButtonHitArea::new(0, 0, 10, 20, 5, 4);
    assert!(area.contains(10, 20));
    assert!(area.contains(14, 23));
    assert!(!area.contains(9, 20));
    assert!(!area.contains(15, 20)); // 右沿开
    assert!(!area.contains(10, 24)); // 下沿开
    let degenerate = ButtonHitArea::new(0, 0, 10, 20, 0, 4);
    assert!(!degenerate.contains(10, 20));

    // 列表顺序 = 优先级：重叠区第一项胜出。
    let areas = vec![
        ButtonHitArea::new(0, 0, 10, 20, 5, 4),
        ButtonHitArea::new(1, 0, 12, 20, 5, 4),
    ];
    assert_eq!(hit_test_button(&areas, 13, 21).map(|a| a.button_index), Some(0));
    assert_eq!(hit_test_button(&areas, 16, 21).map(|a| a.button_index), Some(1));
    assert_eq!(hit_test_button(&areas, 9, 21), None);
}
