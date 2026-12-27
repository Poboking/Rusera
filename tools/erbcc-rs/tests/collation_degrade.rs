//! 第六批钉子：装载序冻结键表的**可观测退化**。
//!
//! 背景：`data/ja-jp-collation-keys.tsv` 曾是「4.981（261116）快照」，4.980 语料编译时
//! 首个表外名字会让旧实现 panic ⇒ 全量编译链在任何可用语料上都跑不起来。第六批契约：
//! 表内名字集齐全 ⇒ `Frozen`（与历史产物逐字节一致）；出现表外名字 ⇒
//! **该层**退化 UTF-16 码元序 + stderr 告警（含首个名字与条数），不 panic。
//!
//! 第七批把键表做成 **4.980 ∪ 4.981 并集**（`gen/CollationKeyMerge.java`）后，两份语料都命中
//! `Frozen`；退化分支只在遇到**真正的新名字**（玩家口上包改名）时才启用。
//!
//! 断言面：`load_order::walk_*_ext` 的 `WalkOutcome`（collation / degraded_names / warning）+
//! `family::CollectOutcome` 的透传（含真实 4.980 语料实跑，`#[ignore]` 单独点跑）。

// 复用 src/load_order.rs（本批文件面不含 lib.rs，照 tests/load_order_parity.rs 的 #[path] 做法）。
#[path = "../src/load_order.rs"]
mod load_order;

use std::path::PathBuf;

use erbcc_rs::family::{self, CollectOptions};
use erbcc_rs::lexer::LexerConfig;
use erbcc_rs::patch_compile::{FUNCODES_TSV, OPCODES_TSV};
use erbcc_rs::stmt::FunctionTables;
use erbcc_rs::tables::OpcodeTable;

fn temp_root(tag: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!("erbcc_collation_{}_{}", std::process::id(), tag));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    root
}

/// 冻结表内的名字（真实 4.981 语料文件名）：借 patch_compile 的同一份冻结名池。
fn frozen_names() -> Vec<String> {
    erbcc_rs::patch_compile::frozen_erb_names().iter().take(3).cloned().collect()
}

/// (1) 名字全在冻结表内：Frozen，且两次遍历逐条相同（键序 = 确定性）。
#[test]
fn frozen_when_all_names_in_table() {
    let root = temp_root("frozen");
    for n in frozen_names() {
        std::fs::write(root.join(&n), b"").unwrap();
    }
    let a = load_order::walk_erb_ext(&root).expect("遍历应成功");
    let b = load_order::walk_erb_ext(&root).expect("遍历应成功");
    assert_eq!(a.collation, load_order::Collation::Frozen, "表内名字必须判 Frozen");
    assert!(a.warning.is_none(), "Frozen 不该有告警");
    assert_eq!(a.degraded_count, 0);
    assert_eq!(a.files, b.files, "同一输入两次遍历必须逐条相同");
    let _ = std::fs::remove_dir_all(&root);
}

/// (2) 出现表外名字：Degraded、不 panic、告警含该名字、两次结果相同。
#[test]
fn degraded_when_name_outside_table() {
    let root = temp_root("degraded");
    for n in frozen_names() {
        std::fs::write(root.join(&n), b"").unwrap();
    }
    // 用**保证不在表里**的合成名：union 补齐后 4.980 的真名（如 AnonTW搬运口上标识符库.ERH）
    // 已经进表了，拿真名测退化会变成假红。
    let stray = "ZZZ_NOT_IN_TABLE_9f3a2b.ERB";
    std::fs::write(root.join(stray), b"").unwrap();

    let a = load_order::walk_erb_ext(&root).expect("表外名字不再 panic");
    assert_eq!(a.collation, load_order::Collation::Degraded);
    assert_eq!(a.degraded_count, 1, "应只报一条表外名字");
    assert_eq!(a.degraded_names, vec![stray.to_string()]);
    let w = a.warning.clone().expect("退化必须有告警文本");
    assert!(w.contains(stray), "告警必须点出首个表外名字：{w}");
    assert!(w.contains("UTF-16"), "告警必须说明退化尺子：{w}");
    assert_eq!(a.files.len(), frozen_names().len() + 1);

    let b = load_order::walk_erb_ext(&root).expect("遍历应成功");
    assert_eq!(a.files, b.files, "退化档也必须确定性（两次同序）");
    let _ = std::fs::remove_dir_all(&root);
}

/// (3) 端到端透传：4.980 语料 `collect_jobs_with_options` 不 panic 且 collation=**Frozen**（并集后）。
///
/// 默认忽略（需真实语料）：
///   RUSERA_CORPUS_DIR=<...>/reference-editionrusera4.980/ERB
///   cargo test --test collation_degrade -- --ignored --nocapture
#[test]
#[ignore]
fn collect_real_4_980_corpus_degrades_without_panic() {
    let Ok(root) = std::env::var("RUSERA_CORPUS_DIR") else {
        eprintln!("未设 RUSERA_CORPUS_DIR，跳过");
        return;
    };
    let root = PathBuf::from(root);
    let fts = FunctionTables::from_tsv(FUNCODES_TSV).expect("funcodes");
    let ops = OpcodeTable::from_tsv(OPCODES_TSV).expect("opcodes");
    let cfg = LexerConfig::default();
    let opts = CollectOptions::default();
    let out = family::collect_jobs_with_options(&root, &fts, &ops, &cfg, 2, &opts)
        .expect("4.980 语料必须能收集（旧实现会在首个表外 ERH 上 panic）");
    eprintln!(
        "collation={:?} degraded_files={} first3={:?} units={}",
        out.collation,
        out.degraded_files,
        out.degraded_names.iter().take(3).collect::<Vec<_>>(),
        out.units.len()
    );
    // 第七批并集补齐后：4.980 也必须是 Frozen（不再是 Degraded）。
    assert_eq!(
        out.collation,
        family::Collation::Frozen,
        "并集补齐后 4.980 名字必须全命中冻结表"
    );
    assert_eq!(out.degraded_files, 0, "不该再有退化条数");
    assert_eq!(out.units.len(), 110066, "补齐前后 units 数必须不变（110,066）");
}
/// 冻结参照序（`data/load-order-erb.txt`，由真实 Kotlin `loadOrder` 导出）。
const ERB_REF: &str = include_str!("../data/load-order-erb.txt");

/// (4) 名字集齐全（4.981 参照序里的**平层**名字，共 24 个；其余都在子目录里）⇒ Frozen，
/// 且顺序与 Kotlin 参照序**逐条相同**。
///
/// 这是「保住 4.981 确定性」的正面证据：退化分支不参与时，排序就是冻结键序。
#[test]
fn frozen_order_matches_kotlin_reference_prefix() {
    let flat: Vec<String> = ERB_REF
        .lines()
        .map(str::trim_end)
        .filter(|l| !l.is_empty() && !l.contains('/'))
        .map(str::to_string)
        .collect();
    assert!(flat.len() >= 20, "参照序里的平层名字太少：{}", flat.len());

    let root = temp_root("kotlin_ref");
    // 故意倒序建文件：结果必须由排序尺子决定，而不是枚举序。
    for n in flat.iter().rev() {
        std::fs::write(root.join(n), b"").unwrap();
    }
    let out = load_order::walk_erb_ext(&root).expect("遍历应成功");
    assert_eq!(out.collation, load_order::Collation::Frozen, "全在表内必须判 Frozen");
    let got: Vec<String> = out
        .files
        .iter()
        .map(|p| p.file_name().unwrap().to_string_lossy().to_string())
        .collect();
    // 参照序按全语料排；这里取交集保序：期望 = 参照序里出现过的那些名字，其相对顺序不变。
    assert_eq!(got, flat, "Frozen 下的顺序必须与 Kotlin loadOrder 参照序一致");
    let _ = std::fs::remove_dir_all(&root);
}
/// (5) **并集不破坏 4.981**：把 `data/load-order-erb.txt` 的 4300 条参照路径原样物化（含子目录），
/// 遍历必须 `Frozen`，且顺序与 Kotlin `loadOrder` 参照序**逐条相同**。
///
/// 这是并集补齐后「4.981 确定性没被顶掉」的正面证据：新增的 53 个 4.980 名字不进 4.981 的树，
/// 排序结果与并集前逐条一致。
#[test]
fn union_keeps_4_981_reference_order_identical() {
    let refs: Vec<&str> = ERB_REF
        .lines()
        .map(str::trim_end)
        .filter(|l| !l.is_empty())
        .collect();
    assert_eq!(refs.len(), 4300, "4.981 参照序应为 4300 条 .erb");

    let root = temp_root("ref_4981");
    for rel in &refs {
        let p = root.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR));
        if let Some(dir) = p.parent() {
            std::fs::create_dir_all(dir).unwrap();
        }
        std::fs::write(&p, b"").unwrap();
    }

    let out = load_order::walk_erb_ext(&root).expect("遍历应成功");
    assert_eq!(out.collation, load_order::Collation::Frozen, "4.981 名字集必须全命中");
    let got: Vec<String> = out
        .files
        .iter()
        .map(|p| p.strip_prefix(&root).unwrap().to_string_lossy().replace('\\', "/"))
        .collect();
    assert_eq!(got.len(), refs.len(), "条数必须一致");
    let first_diff = got.iter().zip(refs.iter()).position(|(a, b)| a != b);
    assert!(
        first_diff.is_none(),
        "并集后 4.981 顺序必须在首差 {:?} 处仍与参照序相同：got={:?} want={:?}",
        first_diff,
        first_diff.map(|i| got[i].clone()),
        first_diff.map(|i| refs[i].to_string())
    );
    let _ = std::fs::remove_dir_all(&root);
}