//! B 项判据：内存源路径与磁盘物化路径**产物逐字节相同**；E 项：.ERH 内存源（全局 #DIM 面）可用。
//!
//! 物化路径 = 把源按「冻结键表里键序第 i 小」的名字写进临时目录再走 collect_jobs_with_options
//! （这是 B 项改造前 patch_compile 的走法，保留为对拍基准）；
//! 内存路径 = family::collect_jobs_from_memory（B 项正式路径，不落盘、不依赖冻结键表）。

use erbcc_rs::family::{self, MemorySource};
use erbcc_rs::lexer::LexerConfig;
use erbcc_rs::patch_compile::{
    compile_patch, frozen_erb_names, PatchBaseCounts, PatchCompileRequest, PatchSourceFile,
    FUNCODES_TSV, OPCODES_TSV,
};
use erbcc_rs::stmt::FunctionTables;
use erbcc_rs::tables::OpcodeTable;

fn tables() -> (FunctionTables, OpcodeTable) {
    (
        FunctionTables::from_tsv(FUNCODES_TSV).expect("funcodes"),
        OpcodeTable::from_tsv(OPCODES_TSV).expect("opcodes"),
    )
}

/// 把源按冻结键序写进临时目录（复刻改造前的物化口径）。
fn stage(sources: &[PatchSourceFile]) -> std::path::PathBuf {
    let names = frozen_erb_names();
    let dir = std::env::temp_dir().join(format!(
        "erbcc_patch_memory_parity_{}_{}",
        std::process::id(),
        sources.len()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    for (i, s) in sources.iter().enumerate() {
        std::fs::write(dir.join(&names[i]), s.text.as_bytes()).unwrap();
    }
    dir
}

/// units 的**规范投影**：把 HashMap 面（local_vars / classes）排序后拼串再比。
///
/// 直接比 Unit 的 Debug 会踩 HashMap 迭代序（同一份输入两次 Debug 也可能不同），
/// 单文件夹具靠运气过，语料级文件必红 —— 这条投影才是稳的比较面。
fn canonical_units(us: &[erbcc_rs::family::Unit]) -> Vec<String> {
    us.iter()
        .map(|u| {
            let mut locals: Vec<String> = u
                .local_vars
                .iter()
                .map(|(k, v)| format!("{k}={v:?}"))
                .collect();
            locals.sort();
            let mut classes: Vec<String> = u
                .classes
                .iter()
                .map(|(k, v)| format!("{k}={v}"))
                .collect();
            classes.sort();
            let stmts: Vec<String> = u
                .stmts
                .iter()
                .map(|s| format!("{}:{}:{:?}", s.line, s.raw, s.body))
                .collect();
            format!(
                "name={} arity={} m={} o={} p={} l={} ff={} fs={} line={} unsup={} skips={} locals=[{}] refs={:?} classes=[{}] stmts=[{}]",
                u.name,
                u.arity,
                u.is_method,
                u.is_only,
                u.is_pri,
                u.is_later,
                u.returns_float,
                u.returns_str,
                u.line,
                u.unsupported,
                u.form_skips,
                locals.join(","),
                u.local_refs,
                classes.join(","),
                stmts.join(" | ")
            )
        })
        .collect()
}

/// 首个差异的紧凑描述（避免把整份 units 打出来）。
fn first_diff(a: &[String], b: &[String]) -> String {
    if a.len() != b.len() {
        return format!("条数不同：memory={} staged={}", a.len(), b.len());
    }
    for (i, (x, y)) in a.iter().zip(b.iter()).enumerate() {
        if x != y {
            let cut = |s: &str| s.chars().take(240).collect::<String>();
            return format!("第 {i} 条不同：\n  memory: {}\n  staged: {}", cut(x), cut(y));
        }
    }
    "无差异".to_string()
}
/// 内存路径与物化路径的 units 必须逐字相同（顺序、字段、告警面）。
#[test]
fn memory_path_matches_staged_path_byte_for_byte() {
    let sources = vec![
        PatchSourceFile::new(
            "ALPHA.ERB",
            "@MAIN\n#DIM X\nX = 1\nPRINTL あ\nCALL SUB\nRETURN\n",
        ),
        PatchSourceFile::new("BETA.ERB", "@SUB\nRETURN\n"),
    ];
    let (fts, ops) = tables();
    let cfg = LexerConfig::default();

    let dir = stage(&sources);
    let staged = family::collect_jobs_with_options(
        &dir,
        &fts,
        &ops,
        &cfg,
        1,
        &family::CollectOptions::default(),
    )
    .expect("物化路径应成功");
    let _ = std::fs::remove_dir_all(&dir);

    let mem: Vec<MemorySource> = sources
        .iter()
        .map(|s| MemorySource::new(s.rel_path.clone(), s.text.clone().into_bytes()))
        .collect();
    let memory =
        family::collect_jobs_from_memory(&mem, &fts, &ops, &cfg, &[]).expect("内存路径应成功");

    assert_eq!(memory.units.len(), staged.units.len(), "unit 条数必须一致");
    // 唯一允许的差异 = 诊断面的 file：物化路径是冻结表名，内存路径是调用方 rel（这是 B 项的
    // 目的之一）。把它规范化后，其余字段必须逐字相同（序 / 行号 / 语句树 / 计数）。
    let (cm, cs) = (canonical_units(&memory.units), canonical_units(&staged.units));
    assert_eq!(cm, cs, "内存路径与物化路径的 units 必须逐字相同（除诊断面 file）：{}", first_diff(&cm, &cs));
    // 诊断面：内存路径保留调用方 rel；物化路径拿到的是冻结表名（旧行为的代价）。
    assert_eq!(memory.units[0].file, "ALPHA.ERB");
    assert_eq!(memory.units[1].file, "BETA.ERB");
    assert_ne!(staged.units[0].file, "ALPHA.ERB");
    assert_eq!(
        format!("{:?}", memory.failures),
        format!("{:?}", staged.failures)
    );
}

/// E 项：.ERH 作为内存源进来，其全局 #DIMS 必须对同一批 .ERB 生效。
///
/// 判据与 form_brace 模块头同源：百分号子词要求 STR；ERH 声明成 STR 则覆盖；
/// 若 ERH 被忽略，宽松档按未知名处理，该语句落 unsupported。
#[test]
fn erh_memory_source_feeds_global_decls() {
    let sources = vec![
        PatchSourceFile::new("DIM.ERH", "#DIMS AIM\n"),
        PatchSourceFile::new("M.ERB", "@MAIN\nPRINTFORML %AIM%\nRETURN\n"),
    ];
    let (fts, ops) = tables();
    let cfg = LexerConfig::default();
    let mem: Vec<MemorySource> = sources
        .iter()
        .map(|s| MemorySource::new(s.rel_path.clone(), s.text.clone().into_bytes()))
        .collect();
    let out =
        family::collect_jobs_from_memory(&mem, &fts, &ops, &cfg, &[]).expect("内存路径应成功");
    assert_eq!(out.units.len(), 1, "只应有一个函数单元（.ERH 不产出 unit）");
    assert_eq!(
        out.units[0].unsupported, 0,
        ".ERH 的全局声明必须生效（{:?}）",
        out.units[0].classes
    );

    let req = PatchCompileRequest::new(sources.clone(), PatchBaseCounts::default(), "MAIN");
    let patch = compile_patch(&req).expect("含 .ERH 的补丁源应可编译");
    assert_eq!(patch.functions.len(), 1);
    assert!(patch.parse_warnings.is_empty(), "{:?}", patch.parse_warnings);
}
/// C 项：base 侧全局声明注入后，补丁源引用它不再落 unsupported。
///
/// 判据：`X = M_CFLAG`（下标 0 的整型 base 全局）。不注入 ⇒ 名字未声明 ⇒ 该语句 unsupported；
/// 注入 ⇒ 正常成 Assign。
#[test]
fn base_globals_injection_unblocks_base_references() {
    let sources = vec![PatchSourceFile::new(
        "M.ERB",
        "@MAIN\n#DIM X\nX = M_CFLAG\nRETURN\n",
    )];
    let (fts, ops) = tables();
    let cfg = LexerConfig::default();
    let mem: Vec<MemorySource> = sources
        .iter()
        .map(|s| MemorySource::new(s.rel_path.clone(), s.text.clone().into_bytes()))
        .collect();

    // 不注入：base 全局不在符号面里（宽松档折成 1 维 INT + 自动补 1 个下标）。
    let bare = family::collect_jobs_from_memory(&mem, &fts, &ops, &cfg, &[])
        .expect("解析本身应成功（未支持语句只在 unit 计数里体现）");
    let bare_dbg = format!("{:?}", bare.units[0].stmts);

    // 注入 base 声明：同一源必须全部接上。
    let decls = vec![("M_CFLAG".to_string(), erbcc_rs::expr::OperandType::Int, 2, false, false)];
    let fed = family::collect_jobs_from_memory_with_decls(&mem, &fts, &ops, &cfg, &[], &decls)
        .expect("注入后应解析成功");
    let fed_dbg = format!("{:?}", fed.units[0].stmts);
    // 观测量：注入前 M_CFLAG 被宽松档折成「1 维 + 自动补 1 个下标」，注入后按声明的裸引用形态。
    assert!(
        bare_dbg.contains("name: \"M_CFLAG\", indices: [IntLiteral"),
        "未注入时应是宽松折叠形态：{bare_dbg}"
    );
    assert!(
        fed_dbg.contains("name: \"M_CFLAG\", indices: [], is_no_arg: true"),
        "注入后应按 base 声明解析：{fed_dbg}"
    );
    assert_eq!(
        fed.units[0].unsupported + fed.units[0].form_skips, 0,
        "注入 base 全局后不应再有未支持语句（{:?}）",
        fed.units[0].classes
    );

    // 端到端：patch_compile 的 base_globals 字段走同一条注入面。
    let mut req = PatchCompileRequest::new(sources.clone(), PatchBaseCounts::default(), "MAIN");
    req.base_globals = vec![erbcc_rs::patch_compile::PatchBaseGlobal::new(
        "M_CFLAG",
        erbcc_rs::patch_compile::PatchOperandType::Int,
        2,
    )];
    let patch = compile_patch(&req).expect("注入 base 全局后补丁应可编译");
    assert_eq!(patch.functions.len(), 1);
}
/// D 项：base 侧 param-defaults 注入 + I6-④ 出口闸。
///
/// ① 空表 + base 目标省略实参 ⇒ 拒编（Kotlin PatchCompiler.kt:904-960 的静默错值链）；
/// ② 注入默认值 ⇒ 同一源必须编过（省略位在编译期补齐）。
#[test]
fn base_param_defaults_gate_and_injection() {
    let sources = vec![PatchSourceFile::new(
        "M.ERB",
        "@MAIN\nCALL BASE_FN\nRETURN\n",
    )];
    let mut req = PatchCompileRequest::new(sources, PatchBaseCounts::default(), "MAIN");
    req.base_functions = vec![erbcc_rs::patch_compile::PatchBaseFunction::with_shape(
        "BASE_FN",
        5,
        2,
        erbcc_rs::patch_compile::PatchBaseMethod::NonMethod,
    )];
    // ① 空侧车：省略实参 = 静默错值 ⇒ 必须拒编并点名。
    match compile_patch(&req) {
        Err(erbcc_rs::patch_compile::PatchCompileError::OmittedBaseArgs { detail }) => {
            assert!(detail.contains("BASE_FN"), "{detail}");
            assert!(detail.contains("param-defaults"), "{detail}");
        }
        other => panic!("应为 OmittedBaseArgs，实际 {other:?}"),
    }

    // ② 注入两个默认值：同一源必须编过（补齐后不再有省略位）。
    req.base_param_defaults = vec![(
        "BASE_FN".to_string(),
        vec![
            Some(erbcc_rs::patch_compile::PatchLiteral::Int(1)),
            Some(erbcc_rs::patch_compile::PatchLiteral::Int(2)),
        ],
    )];
    let out = compile_patch(&req).expect("注入默认值后应可编译");
    assert_eq!(out.functions.len(), 1);
}
/// 语料级对拍（**默认忽略**，需要真实语料根）：抽 N 个 .ERB 走「内存路径 vs 物化路径」，
/// units 逐字相同（除诊断面 file）。跑法：
///   RUSERA_PARITY_CORPUS=<语料 ERB 目录> cargo test --test patch_compile_memory -- --ignored corpus_parity
///
/// 只取 .ERB（物化路径无法承载 .ERH：冻结键表没有 .ERH 名），两侧都不给 ERH 声明 ⇒ 对比公平。
#[test]
#[ignore]
fn corpus_parity_memory_vs_staged() {
    let Ok(root) = std::env::var("RUSERA_PARITY_CORPUS") else {
        eprintln!("未设 RUSERA_PARITY_CORPUS，跳过");
        return;
    };
    let mut picked: Vec<PatchSourceFile> = Vec::new();
    let mut dirs = vec![std::path::PathBuf::from(&root)];
    while let Some(d) = dirs.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else { continue };
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                dirs.push(p);
                continue;
            }
            let is_erb = p
                .extension()
                .and_then(|x| x.to_str())
                .map(|x| x.eq_ignore_ascii_case("erb"))
                .unwrap_or(false);
            if !is_erb || picked.len() >= 5 {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(&p) else { continue };
            let rel = p.file_name().unwrap().to_string_lossy().to_string();
            picked.push(PatchSourceFile::new(rel, text));
        }
    }
    assert!(!picked.is_empty(), "语料根里没抽到 .ERB：{root}");
    eprintln!("抽到 {} 个文件：{:?}", picked.len(), picked.iter().map(|s| &s.rel_path).collect::<Vec<_>>());

    let (fts, ops) = tables();
    let cfg = LexerConfig::default();
    let dir = stage(&picked);
    let staged = family::collect_jobs_with_options(
        &dir,
        &fts,
        &ops,
        &cfg,
        1,
        &family::CollectOptions::default(),
    )
    .expect("物化路径应成功");
    let _ = std::fs::remove_dir_all(&dir);
    let mem: Vec<MemorySource> = picked
        .iter()
        .map(|s| MemorySource::new(s.rel_path.clone(), s.text.clone().into_bytes()))
        .collect();
    let memory =
        family::collect_jobs_from_memory(&mem, &fts, &ops, &cfg, &[]).expect("内存路径应成功");

    let (cm, cs) = (canonical_units(&memory.units), canonical_units(&staged.units));
    eprintln!("语料级对拍：units memory={} staged={}", cm.len(), cs.len());
    assert_eq!(cm, cs, "语料级 units 必须逐字相同（除 file）：{}", first_diff(&cm, &cs));
}