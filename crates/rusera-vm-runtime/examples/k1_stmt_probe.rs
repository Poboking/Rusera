//! k1_stmt_probe：按 statement 字符串下标列出真实 erbc 里的语句名 / body 形状，
//! 用于把 deferred gap 里的 “statement `<code>` (tag N)” 还原成人读名字。
//! 用法：k1_stmt_probe --erbc-dir <dir> --codes 263,267,96

use std::path::PathBuf;

use rusera_vm_ir::program::StmtBody;
use rusera_vm_ir::{LoadOptions, ProgramImage};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let dir = PathBuf::from(
        args.iter()
            .position(|a| a == "--erbc-dir")
            .and_then(|i| args.get(i + 1))
            .expect("--erbc-dir"),
    );
    let codes: Vec<usize> = args
        .iter()
        .position(|a| a == "--codes")
        .and_then(|i| args.get(i + 1))
        .map(|s| s.split(',').filter_map(|x| x.trim().parse().ok()).collect())
        .unwrap_or_default();
    let image = ProgramImage::open(
        &dir.join("program.erbc"),
        &dir.join("program.meta"),
        &dir.join("program.stmt.idx"),
        &LoadOptions::default(),
    )
    .expect("open");
    let prog = image.decoded().expect("decode");
    let stmts = prog.stmts.as_ref().expect("stmts");
    if args.iter().any(|a| a == "--exprdist") {
        use rusera_vm_ir::program::ExprNode;
        use std::collections::BTreeMap;
        let mut bins: BTreeMap<String, u64> = BTreeMap::new();
        let mut uns: BTreeMap<String, u64> = BTreeMap::new();
        let mut kinds: BTreeMap<&'static str, u64> = BTreeMap::new();
        let mut vnames: BTreeMap<String, u64> = BTreeMap::new();
        let mut vsub: BTreeMap<String, u64> = BTreeMap::new();
        let mut fnames: BTreeMap<String, u64> = BTreeMap::new();
        let mut convs: BTreeMap<String, u64> = BTreeMap::new();
        let mut all: Vec<&ExprNode> = Vec::new();
        if let Some(p) = prog.exprs.as_ref() {
            all.extend(p.nodes.iter());
        }
        all.extend(stmts.nodes.iter());
        for n in all {
            match n {
                ExprNode::IntLiteral { .. } => *kinds.entry("IntLiteral").or_default() += 1,
                ExprNode::StrLiteral { .. } => *kinds.entry("StrLiteral").or_default() += 1,
                ExprNode::FloatLiteral { .. } => *kinds.entry("FloatLiteral").or_default() += 1,
                ExprNode::NullTerm { .. } => *kinds.entry("NullTerm").or_default() += 1,
                ExprNode::VarRef { name, sub_key, .. } => {
                    *kinds.entry("VarRef").or_default() += 1;
                    *vnames.entry(name.clone()).or_default() += 1;
                    if let Some(s) = sub_key {
                        *vsub.entry(s.clone()).or_default() += 1;
                    }
                }
                ExprNode::KeywordIndexArg { .. } => {
                    *kinds.entry("KeywordIndexArg").or_default() += 1
                }
                ExprNode::FuncCall { name, .. } => {
                    *kinds.entry("FuncCall").or_default() += 1;
                    *fnames.entry(name.clone()).or_default() += 1;
                }
                ExprNode::Unary { op, .. } => {
                    *kinds.entry("Unary").or_default() += 1;
                    *uns.entry(op.clone()).or_default() += 1;
                }
                ExprNode::UnaryAfter { op, .. } => {
                    *kinds.entry("UnaryAfter").or_default() += 1;
                    *uns.entry(format!("{op} (after)")).or_default() += 1;
                }
                ExprNode::Binary { op, .. } => {
                    *kinds.entry("Binary").or_default() += 1;
                    *bins.entry(op.clone()).or_default() += 1;
                }
                ExprNode::Ternary { .. } => *kinds.entry("Ternary").or_default() += 1,
                ExprNode::FormString { parts, .. } => {
                    *kinds.entry("FormString").or_default() += 1;
                    for p in parts {
                        if let rusera_vm_ir::program::FormPart::Embedded { conv, .. } = p {
                            let k = format!("{conv:?}");
                            let k: String = k.split('(').next().unwrap_or("?").to_string();
                            *convs.entry(k).or_default() += 1;
                        }
                    }
                }
            }
        }
        fn dump(title: &str, m: BTreeMap<String, u64>, top: usize) {
            let mut v: Vec<_> = m.into_iter().collect();
            v.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
            println!("--- {title} ---");
            for (k, c) in v.into_iter().take(top) {
                println!("{c:>10}  {k}");
            }
        }
        dump(
            "node kinds",
            kinds.into_iter().map(|(k, c)| (k.to_string(), c)).collect(),
            40,
        );
        dump("binary ops", bins, 50);
        dump("unary ops", uns, 50);
        dump("form conv kinds", convs, 20);
        dump("var names (top 60)", vnames, 60);
        dump("var sub keys", vsub, 20);
        dump("func names (top 40)", fnames, 40);
        return;
    }
    if args.iter().any(|a| a == "--dist") {
        use std::collections::BTreeMap;
        let mut print_types: BTreeMap<String, u64> = BTreeMap::new();
        let mut bodies: BTreeMap<String, u64> = BTreeMap::new();
        for s in &stmts.stmts {
            let name = stmts
                .strings
                .get(s.code as usize)
                .cloned()
                .unwrap_or_else(|| "?".into());
            let b = match &s.body {
                StmtBody::NoFields => "NoFields".to_string(),
                StmtBody::Print { arg_type, .. } => {
                    let t = stmts
                        .strings
                        .get(*arg_type as usize)
                        .cloned()
                        .unwrap_or_else(|| "?".into());
                    let e = print_types.entry(t.clone()).or_default();
                    *e += 1;
                    format!("Print({t})")
                }
                StmtBody::Assign { .. } => "Assign".into(),
                StmtBody::One(_) => "One".into(),
                StmtBody::If { .. } => "If".into(),
                StmtBody::Case(_) => "Case".into(),
                StmtBody::Returns(_) => "Returns".into(),
                StmtBody::FuncLabel { .. } => "FuncLabel".into(),
                StmtBody::GotoLabel { .. } => "GotoLabel".into(),
                StmtBody::Sharp { .. } => "Sharp".into(),
            };
            *bodies.entry(format!("{name}::{b}")).or_default() += 1;
        }
        let mut v: Vec<_> = print_types.into_iter().collect();
        v.sort_by(|a, b| b.1.cmp(&a.1));
        println!("--- Print arg_type distribution ---");
        for (k, c) in v {
            println!("{c:>10}  {k}");
        }
        let mut v: Vec<_> = bodies.into_iter().collect();
        v.sort_by(|a, b| b.1.cmp(&a.1));
        println!("--- stmt name::body shape distribution ---");
        for (k, c) in v.into_iter().take(80) {
            println!("{c:>10}  {k}");
        }
        return;
    }
    for idx in 0..stmts.strings.len() {
        if !codes.is_empty() && !codes.contains(&idx) {
            continue;
        }
        let name = &stmts.strings[idx];
        // 找第一条 code==idx 的语句代表 body
        let sample = stmts.stmts.iter().find(|s| s.code as usize == idx);
        match sample {
            Some(s) => {
                let body = match &s.body {
                    StmtBody::Print { arg_type, bits, .. } => format!(
                        "Print arg_type={:?} bits={:#x}",
                        stmts.strings.get(*arg_type as usize).map(String::as_str),
                        bits
                    ),
                    other => format!("{other:?}").chars().take(160).collect(),
                };
                println!(
                    "[{idx}] {name} tag={} is_const={} body={body}",
                    s.tag,
                    s.arg.as_ref().map(|a| a.is_const).unwrap_or(false)
                );
            }
            None => println!("[{idx}] {name} (no statement uses this code)"),
        }
    }
}
