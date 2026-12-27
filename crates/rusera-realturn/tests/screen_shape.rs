//! W21-L1 形状回放：golden 前三屏（step0/1/2）全屏事件流回放。
//!
//! 根因（CONTRACT-RUST-KERNEL-W21 §0.1）：desktop oracle `RealTurnCapture.kt:343,364-375`
//! 每个等待点把 `console.lines()` 当前完整屏幕逐行写 events.jsonl（step0=48 行、
//! step1=6 行、step2=11 行，全屏非增量）；Rust 旧 `drain_screen()` 只发本屏增量，
//! 两 golden 首差都在 index 108 / step 2。本测试用 golden 前三屏的
//! `console/screen-000..002.txt.hex`（每行一条显示行 UTF-16LE hex）与 events.jsonl
//! step0..2 记录构造 `ConsoleDelta`，经 `DisplayModel::rebuild_from_delta` 重建并
//! `render_screen_events` 渲染，逐条断言 `(seq, kind, step, line, payload)` 与 golden
//! 相同形状（行数 48→6→11，seq 全局递增 0→95 / 96→107 / 108→129）。
//!
//! 不构造真实 `Session`（无需 400MB erbc）：`rebuild_from_delta` 是 `take_screen`
//! 的纯函数核心，`take_screen` 只多一层 `sess.console_snapshot_delta()` 接线。

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use rusera_realturn::display::{render_screen_events, DisplayModel};
use rusera_vm_exec::{ConsoleChunk, ConsoleDelta, PrintKind};
use rusera_vm_types::ErbStr;

/// 解析扁平 JSON 记录里的整数键（golden events.jsonl 无嵌套）。
fn json_field_u64(obj: &str, key: &str) -> Option<u64> {
    let pat = format!("\"{key}\":");
    let i = obj.find(&pat)? + pat.len();
    let rest = obj[i..].trim_start();
    let end = rest.find(|c: char| !c.is_ascii_digit())?;
    rest[..end].parse().ok()
}

/// 解析扁平 JSON 记录里的字符串键（值内无转义引号；kind/utf16le_hex 均满足）。
fn json_field_str(obj: &str, key: &str) -> Option<String> {
    let pat = format!("\"{key}\":\"");
    let i = obj.find(&pat)? + pat.len();
    let j = obj[i..].find('"')?;
    Some(obj[i..i + j].to_string())
}

/// UTF-16LE lowercase hex → code unit 序列（每 4 个 hex 字符 = 一个 u16，低字节在前）。
fn decode_hex_units(hex: &str) -> Vec<u16> {
    assert_eq!(hex.len() % 4, 0, "utf16le hex 长度必须是 4 的倍数：{hex}");
    let mut out = Vec::with_capacity(hex.len() / 4);
    for i in (0..hex.len()).step_by(4) {
        let lo = u8::from_str_radix(&hex[i..i + 2], 16).expect("hex 低字节");
        let hi = u8::from_str_radix(&hex[i + 2..i + 4], 16).expect("hex 高字节");
        out.push(u16::from_le_bytes([lo, hi]));
    }
    out
}

struct GoldenRec {
    seq: u64,
    kind: String,
    step: u64,
    line: u64,
    hex: Option<String>,
}

fn load_events(path: &Path) -> Vec<GoldenRec> {
    let text = fs::read_to_string(path).expect("读 golden events.jsonl");
    let mut recs = Vec::new();
    for line in text.lines() {
        if line.trim().is_empty() {
            continue;
        }
        let kind = json_field_str(line, "kind").expect("kind");
        recs.push(GoldenRec {
            seq: json_field_u64(line, "seq").expect("seq"),
            step: json_field_u64(line, "step").expect("step"),
            line: json_field_u64(line, "line").expect("line"),
            hex: json_field_str(line, "utf16le_hex"),
            kind,
        });
    }
    recs
}

/// 解析 `console/screen-NNN.txt.hex`：`#` 头注释 + `行号\thex`，每行一条显示行。
fn parse_screen_hex(path: &Path) -> Vec<Vec<u16>> {
    let text = fs::read_to_string(path).expect("读 screen hex");
    let mut out = Vec::new();
    for line in text.lines() {
        let line = line.trim_end();
        if line.starts_with('#') || line.trim().is_empty() {
            continue;
        }
        let (_idx, hex) = line.split_once('\t').expect("screen 记录必须是 idx\\thex");
        out.push(decode_hex_units(hex.trim()));
    }
    out
}

fn text_chunk(seq: u64, units: &[u16]) -> ConsoleChunk {
    ConsoleChunk {
        seq,
        kind: PrintKind::Text,
        text: ErbStr::from_units(units),
        fore: None,
        back: None,
        text_bg: None,
        font_style: 0,
        font_face: ErbStr::from_units(&[]),
        alignment: 0,
    }
}

fn newline_chunk(seq: u64) -> ConsoleChunk {
    ConsoleChunk {
        seq,
        kind: PrintKind::Newline,
        text: ErbStr::from_units(&[]),
        fore: None,
        back: None,
        text_bg: None,
        font_style: 0,
        font_face: ErbStr::from_units(&[]),
        alignment: 0,
    }
}

/// 回放一个 golden case 的 step0..2：screen hex 行面 + events 记录逐条对齐。
fn replay_first_three_screens(case_dir: &Path) {
    let events = load_events(&case_dir.join("events.jsonl"));
    let mut next_seq = 0u64;

    for step in 0..=2u64 {
        let screen_path = case_dir.join(format!("console/screen-{step:03}.txt.hex"));
        let screen_lines = parse_screen_hex(&screen_path);
        let recs: Vec<&GoldenRec> = events.iter().filter(|r| r.step == step).collect();

        // golden events 本身就是采集器写出的 (print/newline) 序列；回放成内核 console chunk。
        let mut chunks = Vec::with_capacity(recs.len());
        let mut newline_lines = HashSet::new();
        for rec in &recs {
            match rec.kind.as_str() {
                "print" => {
                    let hex = rec.hex.as_deref().expect("print 记录必须带 utf16le_hex");
                    chunks.push(text_chunk(rec.seq, &decode_hex_units(hex)));
                }
                "newline" => {
                    newline_lines.insert(rec.line);
                    chunks.push(newline_chunk(rec.seq));
                }
                other => panic!("未知 golden kind：{other}"),
            }
        }

        // take_screen 的纯函数核心：全量快照 → 全新模型折叠 → 当屏显示行。
        let lines = DisplayModel::rebuild_from_delta(ConsoleDelta {
            seq_base: 0,
            chunks,
        });

        // 1) 行数 48→6→11，且每行 UTF-16 单元与 screen hex 逐条相同。
        assert_eq!(
            lines.len(),
            screen_lines.len(),
            "case {} step {step} 显示行数",
            case_dir.display()
        );
        for (i, line) in lines.iter().enumerate() {
            assert_eq!(
                line.units, screen_lines[i],
                "case {} step {step} line {i} 文本单元",
                case_dir.display()
            );
            // ended 对齐 golden isLineEnd：该 line 有 newline 事件即 ended=true。
            assert_eq!(
                line.ended,
                newline_lines.contains(&(i as u64)),
                "case {} step {step} line {i} ended 语义",
                case_dir.display()
            );
        }

        // 2) render_screen_events 产出的事件逐条与 golden step 记录同形状。
        let mut out = String::new();
        render_screen_events(step as usize, &lines, &mut next_seq, &mut out);
        let rendered: Vec<&str> = out.lines().collect();
        assert_eq!(
            rendered.len(),
            recs.len(),
            "case {} step {step} 事件数",
            case_dir.display()
        );
        for (i, (rendered_line, golden)) in rendered.iter().zip(recs.iter()).enumerate() {
            let r_seq = json_field_u64(rendered_line, "seq").expect("render seq");
            let r_kind = json_field_str(rendered_line, "kind").expect("render kind");
            let r_step = json_field_u64(rendered_line, "step").expect("render step");
            let r_line = json_field_u64(rendered_line, "line").expect("render line");
            assert_eq!(r_seq, golden.seq, "step {step} rec {i} seq（全局递增）");
            assert_eq!(r_kind, golden.kind, "step {step} rec {i} kind");
            assert_eq!(r_step, golden.step, "step {step} rec {i} step");
            assert_eq!(r_line, golden.line, "step {step} rec {i} line");
            match golden.kind.as_str() {
                "print" => {
                    let r_hex = json_field_str(rendered_line, "utf16le_hex")
                        .expect("print 渲染必须带 utf16le_hex");
                    assert_eq!(
                        &r_hex,
                        golden.hex.as_ref().expect("golden print hex"),
                        "step {step} rec {i} payload"
                    );
                }
                "newline" => {
                    assert!(
                        json_field_str(rendered_line, "utf16le_hex").is_none(),
                        "newline 事件不得带 utf16le_hex"
                    );
                }
                other => panic!("未知 kind：{other}"),
            }
        }
    }
}

#[test]
fn golden_first_three_screens_replay_shape() {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let base = manifest.join("../../fixtures/kernel-golden/real-turn");
    // 两个真实 desktop golden 的前三屏同为标题→新游戏首屏（48→6→11）；
    // getinfo_dlc_70 是 kernel-oracle-real/v1 探针，不属本腿，跳过。
    for case in ["title-newgame-firstscreen", "title-newgame-rest-to-8am"] {
        let dir = base.join(case);
        assert!(dir.is_dir(), "缺少 golden 目录：{}", dir.display());
        replay_first_three_screens(&dir);
    }
}
