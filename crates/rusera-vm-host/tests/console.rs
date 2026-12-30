//! W25-L4 批次 C：LineBufferConsoleSink 基础层 smoke（HTML 抽取 / 行布局 / headless 状态机）。
//! 锚：`core/host/LineBufferConsoleSink.kt:1550-1944,5301-5357,654-975,4385-4500`。

use rusera_vm_host::host_logic::console_layout::{
    bar_string, display_cells_str, line_width, pad_c, segments_of, trim_to_max_lines,
};
use rusera_vm_host::host_logic::console_model::{
    ButtonValue, ConsoleDisplayLine, ConsoleOptionSnapshot, ConsoleSegment, ConsoleWaitRequest,
    LineAlign, WaitKind,
};
use rusera_vm_host::host_logic::console_sink::LineBufferConsole;
use rusera_vm_host::host_logic::console_text::{
    cleared_ranges, color_rgb_of, extract_html_options, html_attribute, html_display_text,
    html_unescape_entities, html_visible_text, ClearButtonScan,
};
use rusera_vm_host::host_logic::html_print::project_html_line;

#[test]
fn html_text_entities_attributes_colors_and_button_extraction() {
    // 剥标签 + 实体还原。
    assert_eq!(html_visible_text("<b>a</b>&amp;b"), "a&b");
    assert_eq!(html_unescape_entities("&#65;"), "A");
    assert_eq!(html_unescape_entities("&#x42;"), "B");
    assert_eq!(html_unescape_entities("&unknown;"), "&unknown;");

    // 属性取值（原始实体不二次还原）。
    assert_eq!(
        html_attribute("value='x&gt;y' color=\"#ff0000\"", "value"),
        Some("x&gt;y".to_string())
    );
    assert_eq!(html_attribute("color=#00FF00", "color"), Some("#00FF00".to_string()));
    assert_eq!(html_attribute("align=居中 src=你.png", "align"), Some("居中".to_string()));
    assert_eq!(html_attribute("align=居中 src=你.png", "src"), Some("你.png".to_string()));
    assert_eq!(html_visible_text("<!-- keep log -->a"), "a");
    assert_eq!(
        html_display_text("a<!-- x > y -->b<!-- <button value='1'>z</button> -->"),
        "ab"
    );
    let mut html_clear = ClearButtonScan::default();
    let mut html_sources = Vec::new();
    let mut html_group = 0;
    let projected = project_html_line(
        "a<!-- <button value='1'>z</button> -->b",
        &mut html_clear,
        &mut html_sources,
        &mut html_group,
    );
    assert_eq!(projected.visible, "ab");
    assert!(projected.buttons.is_empty());

    // 颜色：十六进制与常用命名色。
    assert_eq!(color_rgb_of("#FF0000"), Some(0xFF0000));
    assert_eq!(color_rgb_of("#0x00ff00"), Some(0x00FF00));
    assert_eq!(color_rgb_of("red"), Some(0xFF0000));
    assert_eq!(color_rgb_of("notacolor"), None);

    // 普通按钮：值分派 Long、标签去标签折空白。
    let mut clear = ClearButtonScan::default();
    let mut sources = Vec::new();
    let mut next_group = 0;
    let opts = extract_html_options(
        "<button value='42'>OK</button>",
        &mut clear,
        &mut sources,
        &mut next_group,
    );
    assert_eq!(opts.len(), 1);
    assert_eq!(opts[0].value, ButtonValue::Int(42));
    assert_eq!(opts[0].label, "OK");
    assert_eq!(opts[0].group_id, 0);

    // clearbutton 区间内按钮被降级为非选项；区间闭合后状态复位。
    let mut clear2 = ClearButtonScan::default();
    let mut sources2 = Vec::new();
    let mut gid2 = 10;
    let opts2 = extract_html_options(
        "<clearbutton><button value='1'>x</button></clearbutton>",
        &mut clear2,
        &mut sources2,
        &mut gid2,
    );
    assert!(opts2.is_empty());
    assert!(!clear2.inside);

    // 跨行串级：开 clearbutton 留在行尾，下一行开头仍 inside。
    let mut clear3 = ClearButtonScan::default();
    let spans1 = cleared_ranges("<clearbutton>abc", &mut clear3);
    assert!(clear3.inside);
    assert_eq!(spans1[0], (0, "<clearbutton>abc".len()));
    let spans2 = cleared_ranges("def</clearbutton>", &mut clear3);
    assert!(!clear3.inside);
    assert_eq!(spans2[0].1, 3); // 闭标签前的 "def" 长度
}

#[test]
fn layout_width_bar_pad_trim_and_segment_offsets() {
    assert_eq!(display_cells_str("ab"), 2);
    assert_eq!(display_cells_str("漢"), 2);
    assert_eq!(display_cells_str("a漢"), 3);

    let line = ConsoleDisplayLine {
        segments: vec![ConsoleSegment::text("ab"), ConsoleSegment::text("漢")],
        ..ConsoleDisplayLine::default()
    };
    assert_eq!(line_width(&line), 4);
    let placed = segments_of(&line);
    assert_eq!(placed[0].start_col, 0);
    assert_eq!(placed[0].width_cells, 2);
    assert_eq!(placed[1].start_col, 2);
    assert_eq!(placed[1].width_cells, 2);

    // barString：单位 2 格、目标 5 格 → "ababa"（6 格裁掉尾字符）。
    assert_eq!(bar_string("ab", 5), "ababa");
    assert_eq!(bar_string("■", 3), "■");

    // padC 左对齐补到 printCWidth+1 再裁尾空格。
    assert_eq!(pad_c("ab", false, 5), "ab   ");
    // 右对齐前置空格。
    assert_eq!(pad_c("ab", true, 5), "   ab");

    let mut lines: Vec<ConsoleDisplayLine> = (0..5).map(|_| ConsoleDisplayLine::default()).collect();
    assert_eq!(trim_to_max_lines(&mut lines, 2), 3);
    assert_eq!(lines.len(), 2);
}

#[test]
fn sink_print_button_wait_frame_resize_trim_style() {
    let mut c = LineBufferConsole::new(80, 100);
    c.print_line("hello");
    c.print_line("world");
    assert_eq!(c.line_count(), 2);
    assert_eq!(c.tail_text(1), vec!["world".to_string()]);

    c.print_button("OK", ButtonValue::Int(7));
    c.new_line();
    assert_eq!(c.line_count(), 3);
    let buttons = c.buttons();
    assert_eq!(buttons.len(), 1);
    assert_eq!(buttons[0].value, ButtonValue::Int(7));
    assert_eq!(buttons[0].line_index, 2);

    // 等待请求/选项快照。
    let wait = ConsoleWaitRequest {
        generation: 1,
        kind: WaitKind::Select,
        prompt: "选择".to_string(),
        options: vec![ConsoleOptionSnapshot {
            label: "OK".to_string(),
            value: ButtonValue::Int(7),
            generation: 1,
            group_id: 0,
            color_rgb: None,
            origin: rusera_vm_host::host_logic::OptionOrigin::Explicit,
            line_serial: 3,
        }],
    };
    c.set_wait(wait);
    assert_eq!(c.current_wait().unwrap().kind, WaitKind::Select);
    assert_eq!(c.current_options().len(), 1);
    c.clear_wait();
    assert!(c.current_wait().is_none());

    // 帧发布。
    c.publish_frame();
    assert_eq!(c.frame_snapshot().len(), 3);
    assert!(!c.frame_dirty());

    // resize 仅在变化时返回 true（headless 不重排）。
    assert!(c.resize(120));
    assert_eq!(c.width(), 120);
    assert!(!c.resize(120));

    // 最大行数淘汰。
    c.set_max_lines(2);
    assert_eq!(c.line_count(), 2);
    assert_eq!(c.deleted_lines(), 1);

    // 样式入段快照。
    c.reset_style();
    c.set_fore(Some(0xFF0000));
    c.set_alignment(LineAlign::Center);
    c.print_line("red");
    let last = c.lines().pop().unwrap();
    assert_eq!(last.segments[0].fore_color, 0xFF0000);
    assert_eq!(last.alignment, LineAlign::Center);

    c.clear_text();
    assert_eq!(c.line_count(), 0);
    assert!(c.frame_snapshot().is_empty());
}

/// RA2-E：`print_button` 记精确 UTF-16 文本区间（重复 label 直指自己那段）；HTML 抽取器按钮记 -1；
/// `merge_rows` 对 >=0 的区间按前行可见文本的 UTF-16 长度平移（不是半角格 width）。
#[test]
fn print_button_text_span_is_exact_and_merge_rows_shifts_utf16_units() {
    use rusera_vm_host::host_logic::console_layout::merge_rows;
    use rusera_vm_host::host_logic::console_model::HtmlOption;
    let mut c = LineBufferConsole::new(80, 100);
    c.print("继续A");
    c.print_button("继续", ButtonValue::Int(1));
    c.new_line();
    c.print("𠮷漢"); // 3 个 UTF-16 单元、4 个半角格
    c.print_button("OK", ButtonValue::Int(2));
    c.push_html_option(&HtmlOption {
        value: ButtonValue::Int(3),
        label: "OK".to_string(),
        generation: 0,
        start_col: 4,
        end_col: 6,
        group_id: 0,
        color_rgb: None,
    });
    c.new_line();
    let lines = c.lines();
    let first = &lines[0];
    let second = &lines[1];
    let u1: Vec<u16> = first.text_of().encode_utf16().collect();
    assert_eq!((first.buttons[0].text_start, first.buttons[0].text_end), (3, 5));
    assert_eq!(String::from_utf16(&u1[3..5]).unwrap(), "继续");
    let u2: Vec<u16> = second.text_of().encode_utf16().collect();
    assert_eq!((second.buttons[0].text_start, second.buttons[0].text_end), (3, 5));
    assert_eq!(String::from_utf16(&u2[3..5]).unwrap(), "OK");
    assert_eq!(second.buttons[0].start_col, 6); // 半角格列（display_cells 按 UTF-16 单元量：𠮷漢=6 格，与文本长度 3 不同）
    assert_eq!((second.buttons[1].text_start, second.buttons[1].text_end), (-1, -1));

    let merged = merge_rows(first, second);
    let um: Vec<u16> = merged.text_of().encode_utf16().collect();
    // 前行可见文本 UTF-16 长度 = 5（半角格是 9）→ 续行按钮 +5，不是 +9。
    assert_eq!((merged.buttons[1].text_start, merged.buttons[1].text_end), (8, 10));
    assert_eq!(String::from_utf16(&um[8..10]).unwrap(), "OK");
    assert_eq!((merged.buttons[0].text_start, merged.buttons[0].text_end), (3, 5));
    // HTML 来源按钮未知区间不平移；列坐标仍按半角格平移（4 + 9 = 13）。
    assert_eq!((merged.buttons[2].text_start, merged.buttons[2].text_end), (-1, -1));
    assert_eq!(merged.buttons[2].start_col, 13);
    assert_eq!(merged.buttons[2].end_col, 15);
}
