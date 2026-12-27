//! `dim-dump` —— 声明面导出（Rust-only 调试工具，无 Kotlin 孪生；对拍器 =
//! `devtools/dim_split_check.py`）。
//!
//! 为什么要它：单文件解析的消费方（LSP、静态分析）需要「语料里哪些名字是变量」，而语句层
//! （`StmtParser`）按原版口径**不该**持有变量表 —— C# `LogicalLineParser.cs:406-411` 只查
//! `IdentifierDictionary.GetFunctionIdentifier`（`IdentifierDictionary.cs:497-513`，只翻
//! `instructionDic`），查不到就走 `:536-556` 的赋值两段式。所以变量名走**导出**而不是
//! **注入**：本工具把每条 `#DIM/#DIMS/#DIMF` 声明切成结构化字段，切分实现只有
//! `meta_build::parse_dim_decl` 一份（编译/扫描同源），消费方按名字取即可。
//!
//! 输出（TSV，UTF-8 无 BOM）：`#format` 行 + `#columns` 行 + 记录；`line` 为 **0 基**
//! （与 `stmt-dump` / `program.meta` 同尺）。字段见 [`COLUMNS`]：
//! - `scope`：`global`（`.ERH` 首个 @ 标签之前）/ `local`（函数私有，`label` 列为所属函数）/
//!   `orphan`（`.ERB` 首个标签之前 —— 原版装载会报错，本工具只照扫）；
//! - `keywords` / `dims` 以逗号连接；`split=fail` 时名字列为空、原文仍在 `raw`；
//! - `initializer` / `raw` 里的制表/换行转义成 `\t` `\n` `\r`（TSV 安全）。
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use erbcc_rs::config;
use erbcc_rs::lexer::{LexerConfig, LineKind};
use erbcc_rs::logical::{read_all_lines, LogicalLineReader};
use erbcc_rs::meta_build::{apply_rename, is_dim_keyword, parse_dim_decl};

const COLUMNS: &str =
    "file\tline\tscope\tlabel\tkeyword\tname\tisStr\tkeywords\tdims\tinitializer\tsplit\traw";

pub fn run(args: &[String]) -> i32 {
    let mut root: Option<PathBuf> = None;
    let mut out: Option<PathBuf> = None;
    let mut limit: Option<usize> = None;
    let mut substr: Option<String> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--out" => {
                out = args.get(i + 1).map(PathBuf::from);
                i += 2;
            }
            "--limit" => {
                limit = args.get(i + 1).and_then(|v| v.parse::<usize>().ok());
                i += 2;
            }
            "--substr" => {
                substr = args.get(i + 1).cloned();
                i += 2;
            }
            "--help" | "-h" => {
                println!("usage: dim-dump <语料根> [--out <tsv>] [--limit N] [--substr 过滤]");
                return 0;
            }
            // 与其它 dump 腿同形：配置项由 `config::lexer_config_from_cli` 消费。
            "--emuera-config" | "--game-root" => {
                i += 2;
            }
            a if a.starts_with("--") => {
                eprintln!("错误: dim-dump 不认识的参数: {a}");
                return 2;
            }
            a => {
                root = Some(PathBuf::from(a));
                i += 1;
            }
        }
    }
    let Some(root) = root else {
        eprintln!("错误: dim-dump 需要一个语料目录");
        return 2;
    };
    if !root.is_dir() {
        eprintln!("错误: dim-dump 需要一个语料目录");
        return 2;
    }

    let (mut cfg, cfg_note) = config::lexer_config_from_cli(&args);
    // 宏表按 `meta_build::scan_corpus` 同口径灌进配置（`#IF 宏` 分支会改变哪些 `#DIM` 行真的
    // 存在）；`#DEFINE` 只在 ERH 合法，因此直接从语料根扫。
    let macro_names: Vec<String> = match config::attach_erh_macros(&mut cfg, &root) {
        Ok(table) => table.macros.keys().map(|k| k.to_uppercase()).collect(),
        Err(e) => {
            eprintln!("警告: ERH 宏表装载失败（按空表继续）: {e}");
            Vec::new()
        }
    };
    let rename = erbcc_rs::family::load_rename_dic(&root);

    let mut files: Vec<PathBuf> = Vec::new();
    collect(&root, substr.as_deref(), &mut files);
    files.sort_by_key(|p| rel_of(&root, p));
    if let Some(n) = limit {
        files.truncate(n);
    }

    let mut text = String::with_capacity(1 << 20);
    text.push_str("#format erbcc-dump-dims 1\n");
    text.push_str(&format!(
        "#config lexer={cfg_note} macros={} rename={}\n",
        macro_names.len(),
        rename.len()
    ));
    text.push_str(&format!("#columns {COLUMNS}\n"));
    let (mut total, mut ok) = (0usize, 0usize);
    for f in &files {
        let rel = rel_of(&root, f);
        match dump_file(f, &rel, &cfg, &macro_names, &rename) {
            Ok((n, good, body)) => {
                total += n;
                ok += good;
                text.push_str(&body);
            }
            Err(e) => {
                eprintln!("警告: {rel}: {e}");
            }
        }
    }

    match out {
        None => {
            let stdout = std::io::stdout();
            let mut lock = stdout.lock();
            let _ = lock.write_all(text.as_bytes());
        }
        Some(p) => {
            if let Some(parent) = p.parent() {
                let _ = fs::create_dir_all(parent);
            }
            if let Err(e) = fs::write(&p, text.as_bytes()) {
                eprintln!("错误: 写 {} 失败: {e}", p.display());
                return 2;
            }
            eprintln!(
                "已导出 {} 个文件 / {} 条 #DIM 声明（切分成功 {}）→ {}",
                files.len(),
                total,
                ok,
                p.display()
            );
        }
    }
    0
}

fn collect(dir: &Path, substr: Option<&str>, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        // 用 `file_type()` 的缓存位，别 `path.is_dir()`（逐项一次 GetFileAttributes）。
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_dir() {
            collect(&path, substr, out);
            continue;
        }
        if !ft.is_file() {
            continue;
        }
        let ext_ok = path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.eq_ignore_ascii_case("erb") || e.eq_ignore_ascii_case("erh"))
            .unwrap_or(false);
        if !ext_ok {
            continue;
        }
        if let Some(s) = substr {
            if !path.to_string_lossy().replace('\\', "/").contains(s) {
                continue;
            }
        }
        out.push(path);
    }
}

fn rel_of(root: &Path, p: &Path) -> String {
    p.strip_prefix(root).unwrap_or(p).to_string_lossy().replace('\\', "/")
}

/// 返回（声明条数, 切分成功条数, 正文）。
fn dump_file(
    path: &Path,
    rel: &str,
    cfg: &LexerConfig,
    macro_names: &[String],
    rename: &[(String, String)],
) -> Result<(usize, usize, String), String> {
    let bytes = fs::read(path).map_err(|e| format!("IOException: {e}"))?;
    let lines = read_all_lines(&bytes);
    let mut reader = LogicalLineReader::with_config(lines, rel, cfg.clone(), macro_names.to_vec());
    let is_erh = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.eq_ignore_ascii_case("erh"))
        .unwrap_or(false);
    let mut label: Option<String> = None;
    let mut saw_label = false;
    let mut body = String::new();
    let (mut n, mut ok) = (0usize, 0usize);
    loop {
        let line = match reader.read_logical_line() {
            Ok(Some(l)) => l,
            Ok(None) => break,
            Err(e) => return Err(e.to_string()),
        };
        match line.kind {
            LineKind::FunctionLabel => {
                saw_label = true;
                label = Some(label_name(&line.content));
            }
            LineKind::Sharp => {
                let Some(kw) = sharp_keyword(&line.content) else {
                    continue;
                };
                if !is_dim_keyword(&kw) {
                    continue;
                }
                n += 1;
                let scope = if is_erh {
                    if saw_label { "local" } else { "global" }
                } else if label.is_some() {
                    "local"
                } else {
                    "orphan"
                };
                let raw = apply_rename(line.content.clone(), rename);
                let decl = parse_dim_decl(&raw);
                if decl.is_some() {
                    ok += 1;
                }
                body.push_str(&format!(
                    "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\n",
                    rel,
                    line.line_no,
                    scope,
                    label.as_deref().unwrap_or(""),
                    kw,
                    decl.as_ref().map(|d| d.name.as_str()).unwrap_or(""),
                    decl.as_ref().map(|d| if d.is_str { "1" } else { "0" }).unwrap_or(""),
                    decl.as_ref().map(|d| d.keywords.join(",")).unwrap_or_default(),
                    // 空段（畸形声明里多写的逗号，如 `#DIM REF X,`）不导出：`dims` 列只列非空段，
                    // 否则逗号连接会把「有一个空维长」和「没有维长」写成同一个字节串。
                    decl.as_ref()
                        .map(|d| {
                            d.dims
                                .iter()
                                .filter(|s| !s.is_empty())
                                .cloned()
                                .collect::<Vec<_>>()
                                .join(",")
                        })
                        .unwrap_or_default(),
                    tsv(decl.as_ref().and_then(|d| d.initializer.as_deref()).unwrap_or("")),
                    if decl.is_some() { "ok" } else { "fail" },
                    tsv(&raw),
                ));
            }
            _ => {}
        }
    }
    reader.file_end();
    Ok((n, ok, body))
}

/// @ 名后的标签名（只用于 `label` 列显示；判定不吃这一列）。
fn label_name(content: &str) -> String {
    let t = content.trim_start();
    let rest = t
        .strip_prefix('@')
        .or_else(|| t.strip_prefix('$'))
        .unwrap_or(t);
    rest.split(|c: char| c.is_whitespace() || matches!(c, '(' | ',' | ';' | '$' | '\t'))
        .next()
        .unwrap_or("")
        .to_string()
}

/// `#` 行的关键字（大写）；非 `#` 行返回 `None`。
fn sharp_keyword(content: &str) -> Option<String> {
    let t = content.trim_start_matches('\u{feff}').trim_start();
    let rest = t.strip_prefix('#')?;
    let kw: String = rest
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
        .collect();
    Some(kw.to_uppercase())
}

/// TSV 字段转义：制表/换行/回车。
fn tsv(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            c => out.push(c),
        }
    }
    out
}


fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    std::process::exit(run(&args));
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sharp_keyword_uppercases_and_rejects_code_lines() {
        assert_eq!(sharp_keyword("#DIM SAVEDATA X, 2").as_deref(), Some("DIM"));
        assert_eq!(sharp_keyword("  #DIMS L_S").as_deref(), Some("DIMS"));
        assert_eq!(sharp_keyword("X = 1"), None);
    }

    #[test]
    fn label_name_stops_at_separators() {
        assert_eq!(label_name("@ADD_TEMPTOUCH_RESET(TOUCH_INDEX)"), "ADD_TEMPTOUCH_RESET");
        assert_eq!(label_name("@COLOR, ARGS"), "COLOR");
        assert_eq!(label_name("$GOTO_LABEL"), "GOTO_LABEL");
    }

    #[test]
    fn tsv_escapes_only_tsv_breakers() {
        assert_eq!(tsv("A\tB\nC"), "A\\tB\\nC");
        assert_eq!(tsv("X = 1"), "X = 1");
    }
}
