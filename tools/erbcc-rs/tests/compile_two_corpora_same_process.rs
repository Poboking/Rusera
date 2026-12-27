//! 第五批钉子：**同进程连编两份语料**，第二份的关键字表不许顶掉第一份。
//!
//! 失效模式（旧环境层）：`expr::KEYWORD_TABLES` 是进程级 `OnceLock`，首次装配即终态 ⇒
//! 编完 A 再编 B，B 的 `CFLAG:0:标签` 仍按 A 的表折（错值），或第三次编 A 得到 B 的表。
//! 现在表走会话（`CollectOptions::keyword_tables` -> family 在收集线程/worker 各装一份 `Arc`），
//! 每次收集自成一体。
//!
//! 判据：A -> sha X；B（同关键字不同下标）-> sha Y（X≠Y）；**再编 A -> 必须仍是 X**。
//! 反向证明：把会话装配去掉（改回写进程级首次胜出），第三次编 A 会得 Y ⇒ 精确红在第三段断言。

use erbcc_rs::family::{self, CollectOptions};
use erbcc_rs::keywords::KeywordTables;
use erbcc_rs::lexer::LexerConfig;
use erbcc_rs::patch_compile::{FUNCODES_TSV, OPCODES_TSV};
use erbcc_rs::stmt::FunctionTables;
use erbcc_rs::tables::OpcodeTable;

/// 造一个最小语料根：`CSV/CFLAG.csv`（关键字->下标）+ 两个 ERB（让 jobs=2 真并行）。
fn corpus(tag: &str, index: i32) -> std::path::PathBuf {
    let root = std::env::temp_dir().join(format!("erbcc_two_corpora_{}_{}", std::process::id(), tag));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("CSV")).unwrap();
    std::fs::create_dir_all(root.join("ERB")).unwrap();
    std::fs::write(root.join("CSV/CFLAG.csv"), format!("{index},标签\n")).unwrap();
    // 文件名必须取自 ja-JP 冻结键表：非 cfg(test) 的 walk 对每个文件名取冻结排序键，缺键即
    // fail-closed panic（load_order.rs 的 R9-A 闸）。这里借补丁编译侧的同一份冻结名池。
    let names = erbcc_rs::patch_compile::frozen_erb_names();
    let body = [
        "@MAIN\n#DIM X\nX = CFLAG:0:标签\nRETURN\n",
        "@SUB\n#DIM Y\nY = CFLAG:0:标签 + 1\nRETURN\n",
    ];
    for (i, text) in body.iter().enumerate() {
        std::fs::write(root.join("ERB").join(&names[i]), text).unwrap();
    }
    // 收集根 = ERB 子树（CSV/ 是关键字表目录，不参与 ERB 装载序 walk）。
    root.join("ERB")
}

/// 收集 + 规范投影 + sha256（同一投影才配谈「产物相同」）。
fn collect_sha(root: &std::path::Path, jobs: usize) -> String {
    let fts = FunctionTables::from_tsv(FUNCODES_TSV).expect("funcodes");
    let ops = OpcodeTable::from_tsv(OPCODES_TSV).expect("opcodes");
    let cfg = LexerConfig::default();
    let csv = root.parent().expect("语料根应有父目录").join("CSV");
    let kt = std::sync::Arc::new(KeywordTables::load(&csv));
    let opts = CollectOptions {
        disable_rules: Vec::new(),
        compat: false,
        keyword_tables: Some(kt),
    };
    let out = family::collect_jobs_with_options(root, &fts, &ops, &cfg, jobs, &opts)
        .expect("语料前端应成功");
    let mut rows: Vec<String> = out
        .units
        .iter()
        .map(|u| {
            let mut locals: Vec<String> = u
                .local_vars
                .iter()
                .map(|(k, v)| format!("{k}={v:?}"))
                .collect();
            locals.sort();
            let stmts: Vec<String> = u
                .stmts
                .iter()
                .map(|s| format!("{}:{}:{:?}", s.line, s.raw, s.body))
                .collect();
            format!(
                "{}|{}|{}|{}|{}", 
                u.name,
                u.file,
                u.arity,
                locals.join(","),
                stmts.join(" | ")
            )
        })
        .collect();
    rows.sort();
    sha256_hex(&rows.join("\n"))
}

fn sha256_hex(text: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    h.update(text.as_bytes());
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

#[test]
fn second_corpus_does_not_poison_first() {
    let a = corpus("a", 7);
    let b = corpus("b", 9);

    let x = collect_sha(&a, 2);
    let y = collect_sha(&b, 2);
    assert_ne!(x, y, "两份语料的关键字表不同，产物 sha 必须不同（否则折叠没生效）");

    let x_again = collect_sha(&a, 2);
    assert_eq!(
        x_again, x,
        "第三次编 A 的 sha 必须等于 X（进程级首次胜出会在这里红：拿到 B 的表）"
    );

    // 反向再来一遍（B -> A -> B），确认不是「第一次恰好赢」。
    let y_again = collect_sha(&b, 2);
    assert_eq!(y_again, y, "再编 B 必须仍是 Y");
    let x_third = collect_sha(&a, 2);
    assert_eq!(x_third, x, "再编 A 必须仍是 X");

    // 收尾：会话不残留（收集返回后本线程未装表）。
    assert!(
        erbcc_rs::expr::keyword_tables().is_none(),
        "收集返回后本线程不应残留关键字会话"
    );

    let _ = std::fs::remove_dir_all(&a);
    let _ = std::fs::remove_dir_all(&b);
}