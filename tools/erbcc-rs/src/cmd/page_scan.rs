//! `page-scan`：ERB 语料 → 整屏页面清单（SCREENSHOT-SWEEP 的静态腿，Rust 版）。
//!
//! 与 devtools 侧 Python 版同口径：函数体含 UI 绘制调用 **且** 含输入等待（INPUT/INPUTS/WAIT/ANYKEY），
//! 并剔除 `*_ROW/_HEAD/_BODY/_CELL/_ITEM/_LINE` 这类片段命名。
//!
//! 输出 TSV：`fn\tfile\tline\tbutton\tbg\tlines`，末行打印汇总。

use encoding_rs::SHIFT_JIS;
use std::fs;
use std::path::{Path, PathBuf};

const UI_KEYS: &[&str] = &[
    "HTML_PRINT", "PRINTBUTTON", "DRAWLINE", "CUSTOMDRAWLINE", "DRAWLINEFORM",
    "SETBGIMAGE", "SETIMAGELAYER", "SPRITECREATE", "PRINT_IMG", "DRAW_COLOREDMAP", "DRAWMAP",
];

const WAIT_KEYS: &[&str] = &["INPUT", "INPUTS", "WAIT", "ANYKEY", "TWAIT", "FORCEWAIT"];

fn main() {
    let mut args = std::env::args().skip(1);
    let mut corpus: Option<PathBuf> = None;
    let mut out: Option<PathBuf> = None;
    while let Some(a) = args.next() {
        match a.as_str() {
            "--corpus" => corpus = args.next().map(PathBuf::from),
            "--out" => out = args.next().map(PathBuf::from),
            "--help" | "-h" => {
                println!("用法: page-scan --corpus <ERB目录> [--out <tsv>]");
                return;
            }
            other => {
                eprintln!("未知参数: {other}");
                std::process::exit(2);
            }
        }
    }
    let corpus = match corpus {
        Some(c) => c,
        None => {
            eprintln!("缺 --corpus <ERB目录>");
            std::process::exit(2);
        }
    };
    let started = std::time::Instant::now();
    let mut files = Vec::new();
    collect(&corpus, &mut files);
    files.sort();
    let mut rows: Vec<Row> = Vec::new();
    for path in &files {
        let text = read_text(path);
        scan_file(path, &corpus, &text, &mut rows);
    }
    rows.sort_by(|a, b| (a.file.clone(), a.line).cmp(&(b.file.clone(), b.line)));
    let mut buf = String::new();
    for r in &rows {
        buf.push_str(&format!("{}\t{}\t{}\t{}\t{}\t{}\n", r.fn_name, r.file, r.line, r.button, r.bg, r.lines));
    }
    if let Some(p) = out {
        if let Err(e) = fs::write(&p, buf.as_bytes()) {
            eprintln!("写 {} 失败: {e}", p.display());
            std::process::exit(1);
        }
    } else {
        print!("{buf}");
    }
    println!(
        "page-scan: files={} pages={} buttons={} bg={} ms={}",
        files.len(),
        rows.len(),
        rows.iter().filter(|r| r.button).count(),
        rows.iter().filter(|r| r.bg).count(),
        started.elapsed().as_millis()
    );
}

struct Row {
    fn_name: String,
    file: String,
    line: usize,
    button: bool,
    bg: bool,
    lines: usize,
}

fn collect(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = fs::read_dir(dir) else { return };
    for entry in rd.flatten() {
        let p = entry.path();
        if p.is_dir() {
            collect(&p, out);
        } else {
            let name = p.file_name().and_then(|s| s.to_str()).unwrap_or("");
            let upper = name.to_ascii_uppercase();
            if upper.ends_with(".ERB") || upper.ends_with(".ERH") {
                out.push(p);
            }
        }
    }
}

fn read_text(path: &Path) -> String {
    let bytes = fs::read(path).unwrap_or_default();
    match String::from_utf8(bytes.clone()) {
        Ok(s) => s,
        Err(_) => SHIFT_JIS.decode(&bytes).0.into_owned(),
    }
}

fn scan_file(path: &Path, corpus: &Path, text: &str, rows: &mut Vec<Row>) {
    let rel = path.strip_prefix(corpus).unwrap_or(path).to_string_lossy().replace('\\', "/");
    let mut starts: Vec<(usize, usize, String)> = Vec::new(); // (byte, line_no, name)
    let mut line_no = 1usize;
    for (idx, line) in text.split_inclusive('\n').enumerate() {
        let _ = idx;
        if let Some(name) = fn_name(line) {
            starts.push((line.as_ptr() as usize - text.as_ptr() as usize, line_no, name));
        }
        line_no += 1;
    }
    for i in 0..starts.len() {
        let (start, ln, name) = &starts[i];
        let end = starts.get(i + 1).map(|s| s.0).unwrap_or(text.len());
        let body = &text[*start..end];
        let upper = body.to_ascii_uppercase();
        if !UI_KEYS.iter().any(|k| upper.contains(k)) {
            continue;
        }
        if !has_wait_line(&upper) {
            continue;
        }
        let n = name.to_ascii_uppercase();
        if n.ends_with("_ROW") || n.ends_with("_HEAD") || n.ends_with("_BODY")
            || n.ends_with("_CELL") || n.ends_with("_ITEM") || n.ends_with("_LINE") {
            continue;
        }
        rows.push(Row {
            fn_name: name.clone(),
            file: rel.clone(),
            line: *ln,
            button: upper.contains("PRINTBUTTON") || upper.contains("HTML_BUTTON"),
            bg: upper.contains("SETBGIMAGE") || upper.contains("SETIMAGELAYER"),
            lines: body.matches('\n').count() + 1,
        });
    }
}

fn fn_name(line: &str) -> Option<String> {
    let t = line.trim_start_matches('\u{feff}');
    let rest = t.strip_prefix('@')?;
    // ERB 函数名可以含非 ASCII（日语），只按空白 / '(' / ';' 截断；此前用 ASCII 白名单
    // 会把 `@OPTION_表示` 截成 `OPTION_`，清单里出现一批假 NOT_FOUND（2026-12-12 实测）。
    let name: String = rest
        .chars()
        .take_while(|c| !c.is_whitespace() && *c != '(' && *c != ';' && *c != ',' && *c != '\u{feff}')
        .collect();
    if name.is_empty() { None } else { Some(name) }
}

fn has_wait_line(upper: &str) -> bool {
    for line in upper.split('\n') {
        let t = line.trim_start();
        for k in WAIT_KEYS {
            if let Some(rest) = t.strip_prefix(k) {
                if rest.is_empty() || !rest.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_') {
                    return true;
                }
            }
        }
    }
    false
}
