//! W22-L1 显示层事件形状：PRINT 合流 + HTML `<br><br>` 裸空行。
//!
//! 根因③（CONTRACT-RUST-KERNEL-W22 §2 L1）：golden step4 line18 把
//! `' ' + 体力HTML + '[－][＋]'` 合在同一个 print 事件；name 按钮 HTML 后的 `<br><br>`
//! 产生的空行是纯 newline 事件（无 print 载荷）。本测试用内核 chunk 序列经
//! `DisplayModel::rebuild_from_delta` 折叠并 `render_screen_events` 渲染，锁定形状。
//!
//! 锚：C# EmueraConsole.cs:3167-3192（Print 合流/NewLine）、PrintStringBuffer.cs:66-68,183；
//! Kotlin LineBufferConsoleSink.kt:2846-2887（printHtml option 两分支）。

use rusera_realturn::display::{render_screen_events, utf16le_hex, DisplayModel};
use rusera_vm_exec::{ConsoleChunk, ConsoleDelta, PrintKind};
use rusera_vm_types::ErbStr;

fn chunk(seq: u64, kind: PrintKind, text: &[u16]) -> ConsoleChunk {
    ConsoleChunk {
        seq,
        kind,
        text: ErbStr::from_units(text),
        fore: None,
        back: None,
        text_bg: None,
        font_style: 0,
        font_face: ErbStr::from_units(&[]),
        alignment: 0,
    }
}

fn units(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

fn render_kinds(chunks: Vec<ConsoleChunk>) -> (Vec<String>, Vec<(String, String)>) {
    let delta = ConsoleDelta { seq_base: 0, chunks };
    let lines = DisplayModel::rebuild_from_delta(delta);
    let mut out = String::new();
    let mut seq = 0u64;
    render_screen_events(4, &lines, &mut seq, &mut out);
    let mut kinds = Vec::new();
    let mut prints = Vec::new();
    for line in out.lines() {
        let kind = line
            .split("\"kind\":\"")
            .nth(1)
            .and_then(|s| s.split('"').next())
            .unwrap_or("?")
            .to_string();
        kinds.push(kind.clone());
        if kind == "print" {
            let hex = line
                .split("\"utf16le_hex\":\"")
                .nth(1)
                .and_then(|s| s.split('"').next())
                .unwrap_or("")
                .to_string();
            prints.push((kind, hex));
        }
    }
    (kinds, prints)
}

#[test]
fn consecutive_non_l_prints_merge_into_one_print_event() {
    // 三条无 L 的 Text（前导空格 / 体力 HTML / 按钮）在同一 Newline 前合流为一个 print。
    let chunks = vec![
        chunk(0, PrintKind::Text, &units(" ")),
        chunk(1, PrintKind::Text, &units("<font>体力</font>")),
        chunk(2, PrintKind::Text, &units("[－][＋]")),
        chunk(3, PrintKind::Newline, &[]),
    ];
    let (kinds, prints) = render_kinds(chunks);
    assert_eq!(kinds, vec!["print".to_string(), "newline".to_string()]);
    assert_eq!(prints.len(), 1);
    let expected = utf16le_hex(&[
        units(" "),
        units("<font>体力</font>"),
        units("[－][＋]"),
    ]
    .concat());
    assert_eq!(prints[0].1, expected, "合流 print 载荷应为三段拼接");
}

#[test]
fn br_br_empty_line_is_bare_newline_without_print() {
    // 按钮行收尾后，`<br><br>` 的第二个 `<br>` 产生纯 newline 空行：
    // print(button) → newline → newline（中间无 print）。
    let chunks = vec![
        chunk(0, PrintKind::Text, &units("<button value='0'>name</button>")),
        chunk(1, PrintKind::Newline, &[]),
        chunk(2, PrintKind::Newline, &[]),
    ];
    let (kinds, prints) = render_kinds(chunks);
    assert_eq!(
        kinds,
        vec!["print".to_string(), "newline".to_string(), "newline".to_string()],
        "空 HTML 行不得产生 print：{kinds:?}"
    );
    assert_eq!(prints.len(), 1, "只有按钮行一个 print");
}

#[test]
fn option0_html_lines_each_end_and_empty_chunk_is_bare() {
    // option=0 切行：非空行 Text+Newline；空切行裸 Newline。
    let chunks = vec![
        chunk(0, PrintKind::Text, &units("A")),
        chunk(1, PrintKind::Newline, &[]),
        chunk(2, PrintKind::Newline, &[]), // 空切行
        chunk(3, PrintKind::Text, &units("B")),
        chunk(4, PrintKind::Newline, &[]),
    ];
    let (kinds, prints) = render_kinds(chunks);
    assert_eq!(
        kinds,
        vec![
            "print".to_string(),
            "newline".to_string(),
            "newline".to_string(),
            "print".to_string(),
            "newline".to_string(),
        ]
    );
    assert_eq!(prints.len(), 2);
}
