//! C 项补判据：CSV 关键字折叠注入缝（G 项会话化后的形态）。
//!
//! 语义锚（Kotlin）：core-vm expr/Parser.kt:687-695 —— 字符串下标位在**装载期**折成 IntLiteral，
//! 折不到才保留 KeywordIndexArg 交运行期查表；C# 对偶 VariableStrArgTerm.Restructure。
//!
//! 两段判据：
//! ① AST 面（family 内存入口 + expr::install）：未装表 ⇒ KeywordIndexArg；装表 ⇒ IntLiteral(7)。
//! ② 请求面（PatchCompileRequest.keyword_csv_dir）：表的安装是**编译期会话**（compile_patch 作用域内
//!    装、退出即恢复），故观测点是产物字节：注入档的段 3 节点里不再有 KeywordIndexArg。

use std::sync::Arc;

use erbcc_rs::expr;
use erbcc_rs::family::{self, MemorySource};
use erbcc_rs::ir::{self, ExprNode};
use erbcc_rs::keywords::KeywordTables;
use erbcc_rs::lexer::LexerConfig;
use erbcc_rs::patch_compile::{
    compile_patch, PatchBaseCounts, PatchCompileRequest, PatchSourceFile, FUNCODES_TSV,
    OPCODES_TSV,
};
use erbcc_rs::stmt::FunctionTables;
use erbcc_rs::tables::OpcodeTable;

const SRC: &str = "@MAIN\n#DIM X\nX = CFLAG:0:后宫居住标记\nRETURN\n";

fn ast_of_main() -> String {
    let fts = FunctionTables::from_tsv(FUNCODES_TSV).expect("funcodes");
    let ops = OpcodeTable::from_tsv(OPCODES_TSV).expect("opcodes");
    let mem = vec![MemorySource::new("M.ERB", SRC.as_bytes().to_vec())];
    let out = family::collect_jobs_from_memory(&mem, &fts, &ops, &LexerConfig::default(), &[])
        .expect("解析应成功");
    format!("{:?}", out.units[0].stmts)
}

fn req(keyword_csv_dir: Option<String>) -> PatchCompileRequest {
    let mut r = PatchCompileRequest::new(
        vec![PatchSourceFile::new("M.ERB", SRC)],
        PatchBaseCounts::default(),
        "MAIN",
    );
    r.keyword_csv_dir = keyword_csv_dir;
    r
}

/// 合成最小 CSV 目录：只给 CFLAG.csv（下标 7 => 后宫居住标记）。
fn csv_fixture() -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("erbcc_kw_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("CFLAG.csv"), "7,后宫居住标记\n").unwrap();
    dir
}

/// 段 3 节点里 KeywordIndexArg 的条数（产物面的观测量）。
fn keyword_nodes(erbc: &[u8]) -> usize {
    let prog = ir::decode(erbc).expect("补丁体可解码");
    prog.stmts
        .as_ref()
        .map(|s| {
            s.nodes
                .iter()
                .filter(|n| matches!(n, ExprNode::KeywordIndexArg { .. }))
                .count()
        })
        .unwrap_or(0)
}

/// ① AST 面：会话装表与否，决定字符串下标位是 KeywordIndexArg 还是 IntLiteral。
#[test]
fn keyword_fold_requires_session_table() {
    let dir = csv_fixture();

    let before = ast_of_main();
    assert!(
        before.contains("KeywordIndexArg"),
        "未装表时必须保留 KeywordIndexArg：{before}"
    );

    {
        let _g = expr::install(Arc::new(KeywordTables::load(&dir)));
        let after = ast_of_main();
        assert!(
            !after.contains("KeywordIndexArg"),
            "装表后不应再有 KeywordIndexArg：{after}"
        );
        assert!(after.contains("IntLiteral(7"), "装表后必须折成常量 7：{after}");
    }

    // 会话退出后回到未装态（RAII）。
    assert!(expr::keyword_tables().is_none(), "守卫 drop 后应清空会话");
    let _ = std::fs::remove_dir_all(&dir);
}

/// ② 请求面：keyword_csv_dir 的安装是**编译期会话**，产物段 3 里不再有 KeywordIndexArg。
#[test]
fn keyword_csv_dir_affects_compiled_artifact() {
    let dir = csv_fixture();
    let without = compile_patch(&req(None)).expect("未注入应可编译");
    let with = compile_patch(&req(Some(dir.to_string_lossy().to_string()))).expect("注入应可编译");

    assert!(
        keyword_nodes(&without.erbc) > 0,
        "未注入档应保留 KeywordIndexArg 节点"
    );
    assert_eq!(
        keyword_nodes(&with.erbc),
        0,
        "注入档的段 3 不应再有 KeywordIndexArg 节点"
    );
    assert_ne!(without.erbc, with.erbc, "两种档的产物字节必须不同（折叠改变了表达式池）");
    // 编完即恢复：后续再编同一源（不注入）应回到未折叠形态。
    let again = compile_patch(&req(None)).expect("再编应可编译");
    assert_eq!(again.erbc, without.erbc, "会话必须按编译作用域恢复，不残留");
    let _ = std::fs::remove_dir_all(&dir);
}
/// I 项：补丁源自带的 `.erd`（用户变量关键字表）走同一注入缝 —— 无需 CSV 目录即可折叠。
///
/// 语义锚：`UserKeywordTables.kt:146-251`（逐行 `下标,关键字`、同名跨下标 ⇒ 整表不折），
/// 候选键 `NAME` / `NAME@dim` / `NAME@(dim+1)`（`:271-275`，多候选值唯一才折）。
#[test]
fn erd_source_folds_user_variable_keyword() {
    let erb = "@MAIN\n#DIM X\nX = MY_VAR:标签A\nRETURN\n";
    let erd = "0,标签A\n1,标签B\n";
    let mut req = PatchCompileRequest::new(
        vec![
            PatchSourceFile::new("M.ERB", erb),
            PatchSourceFile::new("MY_VAR.erd", erd),
        ],
        PatchBaseCounts::default(),
        "MAIN",
    );
    req.keyword_csv_dir = None; // 只靠补丁源里的 .erd 装表
    let out = compile_patch(&req).expect("含 .erd 的补丁应可编译");
    assert_eq!(
        keyword_nodes(&out.erbc),
        0,
        "补丁源自带 .erd 时应折成常量，段 3 不再有 KeywordIndexArg"
    );

    // 反例：同一 ERB 不给 .erd ⇒ 保留 KeywordIndexArg（运行期查表）。
    let bare = PatchCompileRequest::new(
        vec![PatchSourceFile::new("M.ERB", erb)],
        PatchBaseCounts::default(),
        "MAIN",
    );
    let without = compile_patch(&bare).expect("不带 .erd 也可编译");
    assert!(
        keyword_nodes(&without.erbc) > 0,
        "不给 .erd 时必须保留 KeywordIndexArg"
    );
}