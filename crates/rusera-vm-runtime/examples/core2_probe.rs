//! core2 临时探针（不提交）：打印真实 erbc 语句池条目与指令窗口的原始形状。
use std::path::PathBuf;

use rusera_vm_ir::{LoadOptions, ProgramImage};

fn main() {
    let mut args = std::env::args().skip(1);
    let dir = PathBuf::from(args.next().expect("erbc dir"));
    let image = ProgramImage::open(
        &dir.join("program.erbc"),
        &dir.join("program.meta"),
        &dir.join("program.stmt.idx"),
        &LoadOptions::default(),
    )
    .expect("open image");
    let prog = image.decoded().expect("decode");
    println!(
        "functions={} code={} strings={}",
        prog.functions.len(),
        prog.code.len(),
        prog.strings.len()
    );
    let spool = prog.stmts.as_ref().expect("stmt pool");
    println!(
        "stmt pool: strings={} nodes={} stmts={}",
        spool.strings.len(),
        spool.nodes.len(),
        spool.stmts.len()
    );
    for a in args {
        if let Some(rest) = a.strip_prefix("pc:") {
            let pc: usize = rest.parse().unwrap();
            for i in pc..pc.min(0) {}
            for off in 0usize..8 {
                let p = pc + off;
                if let Some(inst) = prog.code.get(p) {
                    let (iop, ia, ib, ic) = (inst.op, inst.a, inst.b, inst.c);
                    println!(
                        "pc{p} op={} a={} b={} c={}",
                        iop, ia, ib, ic
                    );
                }
            }
        } else if let Some(rest) = a.strip_prefix("stmt:") {
            let idx: usize = rest.parse().unwrap();
            let st = &spool.stmts[idx];
            println!(
                "stmt#{idx} tag={} code_idx={} code_name={:?} line={} raw={}",
                st.tag,
                st.code,
                spool.strings.get(st.code as usize).map(String::as_str),
                st.line,
                st.raw
            );
            println!("  body={:?}", st.body);
            if let Some(arg) = &st.arg {
                println!(
                    "  arg tag={} is_const={} konst={:?} body={:?}",
                    arg.tag, arg.is_const, arg.konst, arg.body
                );
                // 展开一层参数体里引用的表达式节点。
                let ids: Vec<u32> = match &arg.body {
                    rusera_vm_ir::program::ArgBody::One(n) => vec![*n],
                    rusera_vm_ir::program::ArgBody::ExprList(v) => v.clone(),
                    rusera_vm_ir::program::ArgBody::Types(v) => v.iter().map(|(_, x)| *x).collect(),
                    rusera_vm_ir::program::ArgBody::Set { dest, term, .. } => vec![*dest, *term],
                    rusera_vm_ir::program::ArgBody::Bit { exprs, .. } => exprs.clone(),
                    rusera_vm_ir::program::ArgBody::SetArray { exprs, .. } => exprs.clone(),
                    rusera_vm_ir::program::ArgBody::VarArray { tail, .. } => vec![*tail],
                    _ => Vec::new(),
                };
                for id in ids {
                    if (id as usize) < spool.nodes.len() {
                        let s = format!("{:?}", spool.nodes[id as usize]);
                        println!("    node#{id}: {}", &s[..s.len().min(600)]);
                    }
                }
            } else {
                println!("  arg=None");
            }
        } else if let Some(rest) = a.strip_prefix("dump:") {
            let (lo, hi) = rest.split_once('.').expect("dump:LO.HI");
            let lo: usize = lo.parse().unwrap();
            let hi: usize = hi.parse().unwrap();
            for p in lo..hi.min(prog.code.len()) {
                let inst = &prog.code[p];
                let (iop, ia) = (inst.op, inst.a);
                if (29..=197).contains(&iop) {
                    let st = spool.stmts.get(ia as usize);
                    let name = st
                        .and_then(|s| spool.strings.get(s.code as usize))
                        .map(String::as_str)
                        .unwrap_or("?");
                    match st {
                        Some(s) => {
                            let arg = s
                                .arg
                                .as_ref()
                                .map(|g| {
                                    format!(
                                        "arg#{}({})",
                                        g.tag,
                                        match &g.body {
                                            rusera_vm_ir::program::ArgBody::Void =>
                                                "Void".to_string(),
                                            rusera_vm_ir::program::ArgBody::One(n) =>
                                                format!("One({n})"),
                                            rusera_vm_ir::program::ArgBody::ExprList(v) =>
                                                format!("ExprList({v:?})"),
                                            rusera_vm_ir::program::ArgBody::Types(v) =>
                                                format!("Types({v:?})"),
                                            other =>
                                                format!("{other:?}").chars().take(120).collect(),
                                        }
                                    )
                                })
                                .unwrap_or_else(|| "arg=None".to_string());
                            println!(
                                "pc{p} op={} a={} stmt{} `{name}` tag={} body={:?} {arg}",
                                iop, ia, ia, s.tag, s.body
                            );
                        }
                        None => println!("pc{p} op={} a={} <no stmt>", iop, ia),
                    }
                }
            }
        } else if let Some(rest) = a.strip_prefix("range:") {
            // 统计 pc 区间内直接牵涉到的语句池条目（按 stmt idx 出现次数）。
            let (lo, hi) = rest.split_once('.').expect("range:LO.HI");
            let lo: usize = lo.parse().unwrap();
            let hi: usize = hi.parse().unwrap();
            use std::collections::BTreeMap;
            let mut names: BTreeMap<String, (usize, u8)> = BTreeMap::new();
            let mut stmt_use: BTreeMap<i32, usize> = BTreeMap::new();
            for p in lo..hi.min(prog.code.len()) {
                let inst = &prog.code[p];
                let (iop, ia) = (inst.op, inst.a);
                if (29..=197).contains(&iop) {
                    *stmt_use.entry(ia).or_insert(0) += 1;
                }
            }
            for (idx, cnt) in &stmt_use {
                if let Some(st) = spool.stmts.get(*idx as usize) {
                    let name = spool
                        .strings
                        .get(st.code as usize)
                        .map(String::as_str)
                        .unwrap_or("?")
                        .to_string();
                    let e = names.entry(name).or_insert((0, st.tag));
                    e.0 += cnt;
                }
            }
            for (name, (cnt, tag)) in names {
                println!("range stmt {name} tag={tag} uses={cnt}");
            }
        } else if let Some(rest) = a.strip_prefix("find:") {
            // 列出 name 命中的 stmt 池条目（前 12 个）及 body 形状
            let mut n = 0;
            for (i, st) in spool.stmts.iter().enumerate() {
                if spool.strings.get(st.code as usize).map(String::as_str) == Some(rest) {
                    println!(
                        "hit stmt#{i} tag={} body={:?} arg={:?}",
                        st.tag,
                        st.body,
                        st.arg
                            .as_ref()
                            .map(|a| (a.tag, a.is_const, a.konst, &a.body))
                    );
                    n += 1;
                    if n >= 12 {
                        break;
                    }
                }
            }
            println!("hit count shown={n}");
        }
    }
}
