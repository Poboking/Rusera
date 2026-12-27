//! L14-P4-2：`DisplayState::edit_line` 借用式就地更新（缺图 AltText 回落走此路径），
//! 不再 clone 整行再 replace；越界不改代次；`TextLine::push_str` 直接 UTF-8 → UTF-16。

use rusera_present::{DisplayState, TextLine};

#[test]
fn edit_line_updates_in_place_and_bumps_generation_once() {
    let mut state = DisplayState::new();
    let mut initial = TextLine::from_str("x");
    initial.units.reserve(64);
    state.push_line(initial);
    let before_gen = state.snapshot().generation;
    let before_ptr = state.snapshot().console.lines[0].units.as_ptr();
    let mut called = 0;
    assert!(state.edit_line(0, |line| {
        called += 1;
        line.push_str("<img alt>");
    }));
    assert_eq!(called, 1);
    assert_eq!(state.snapshot().console.lines.len(), 1);
    assert_eq!(state.snapshot().console.lines[0].text(), "x<img alt>");
    // 无 clone/replace：仍操作同一个 DisplayState 行槽（push 未扩容时指针不变；仅作结构旁证）。
    assert_eq!(state.snapshot().console.lines[0].units.as_ptr(), before_ptr);
    assert_eq!(state.snapshot().generation, before_gen + 1);

    // 越界：不调用闭包、不换代。
    let gen = state.snapshot().generation;
    let mut called_oob = false;
    assert!(!state.edit_line(9, |_| called_oob = true));
    assert!(!called_oob);
    assert_eq!(state.snapshot().generation, gen);
}

#[test]
fn push_str_encodes_utf8_to_utf16_without_loss() {
    let mut line = TextLine::from_str("a");
    line.push_str("😀é編");
    assert_eq!(line.units.len(), 1 + 2 + 1 + 1);
    assert_eq!(line.text(), "a😀é編");
    line.push_str("");
    assert_eq!(line.text(), "a😀é編");
}
