//! W7-KEYWORD：GETNUM / GETNUMB / ERDNAME 运行期定向单测。
//!
//! 用 IR 级合成程序（`lower_program` → `FlatImage`）构造 `MAIN` 里的调用表达式，
//! `KeywordTables::set_erd`/`set_csv` 手动建表后经 `KernelExec::set_keyword_tables`
//! 注入，断言表达式求值结果。
//!
//! 语义锚：
//! - `VarMethods.kt:240-263`（GETNUM / GETNUMB / ERDNAME AST 级特判，首参须为变量引用）；
//! - `Creator.Method.cs:5250-5301`（GETNUM）、`:5303-5342`（GETNUMB）、`:9558-9589`（ERDNAME）；
//! - `VariableStore.kt` / C# `GetKeywordDictionary`：CSV 系统表经 `lookup_keyword(upper)` →
//!   `KeywordSpec.table` 查 `csv_lookup`（`expr.rs:651-665`）。

use std::borrow::Cow;

use rusera_vm_exec::{ExecConfig, KernelExec, KeywordTable, KeywordTables, PrintKind};
use rusera_vm_ir::meta::{BootMeta, PrivateDim, PrivateDimSpec};
use rusera_vm_ir::program::{
    Arg, ArgBody, ExprNode, FuncInfo, Inst, Program, Stmt, StmtBody, StmtPool,
};
use rusera_vm_types::ErbError;

use super::lower_program;
use super::test_support::{fixture_meta, fixture_program};

enum Step {
    /// `PRINT GETNUM(<var>, <keyword>)`。
    GetNum1 {
        var: &'static str,
        keyword: &'static str,
    },
    /// `PRINT GETNUM(<var>, <keyword>, <dim>)`。
    GetNum2 {
        var: &'static str,
        keyword: &'static str,
        dim: i64,
    },
    /// `PRINT GETNUMB("<var>", <keyword>)`。
    GetNumb {
        var: &'static str,
        keyword: &'static str,
    },
    /// `PRINT ERDNAME(<var>, <value>)`。
    ErdName1 { var: &'static str, value: i64 },
    /// `PRINT ERDNAME(<var>, <value>, <dim>)`。
    ErdName2 {
        var: &'static str,
        value: i64,
        dim: i64,
    },
}

fn int_var(name: &'static str, dims: Option<Vec<i64>>) -> PrivateDim {
    PrivateDim {
        function_key: "MAIN".into(),
        name: name.into(),
        owner_def_index: None,
        spec: PrivateDimSpec {
            is_private: true,
            dims,
            ..PrivateDimSpec::default()
        },
    }
}

fn build(priv_dims: Vec<PrivateDim>, steps: Vec<Step>) -> (Program<'static>, BootMeta) {
    let mut nodes: Vec<ExprNode> = Vec::new();
    let mut stmts: Vec<Stmt> = Vec::new();
    let push = |nodes: &mut Vec<ExprNode>, n: ExprNode| -> u32 {
        let i = nodes.len() as u32;
        nodes.push(n);
        i
    };
    let var_ref = |nodes: &mut Vec<ExprNode>, name: &str| -> u32 {
        push(
            nodes,
            ExprNode::VarRef {
                name: name.into(),
                sub_key: None,
                operand_type: 0,
                is_no_arg: false,
                is_const: false,
                indices: Vec::new(),
                line: -1,
                col: -1,
            },
        )
    };
    let int_lit = |nodes: &mut Vec<ExprNode>, v: i64| -> u32 {
        push(
            nodes,
            ExprNode::IntLiteral {
                value: v,
                line: -1,
                col: -1,
            },
        )
    };
    let str_lit = |nodes: &mut Vec<ExprNode>, v: &str| -> u32 {
        push(
            nodes,
            ExprNode::StrLiteral {
                value: v.into(),
                line: -1,
                col: -1,
            },
        )
    };
    let print_call = |stmts: &mut Vec<Stmt>, call: u32| {
        stmts.push(Stmt {
            tag: 1,
            line: 0,
            raw: 0,
            code: 0,
            body: StmtBody::Print {
                arg_type: 1,
                bits: 1,
                flag: 0,
            },
            arg: Some(Arg {
                tag: 2,
                is_const: false,
                konst: None,
                body: ArgBody::One(call),
            }),
        });
    };

    for step in steps {
        let call = match step {
            Step::GetNum1 { var, keyword } => {
                let v = var_ref(&mut nodes, var);
                let k = str_lit(&mut nodes, keyword);
                push(
                    &mut nodes,
                    ExprNode::FuncCall {
                        name: "GETNUM".into(),
                        operand_type: 0,
                        args: vec![v, k],
                        line: -1,
                        col: -1,
                    },
                )
            }
            Step::GetNum2 { var, keyword, dim } => {
                let v = var_ref(&mut nodes, var);
                let k = str_lit(&mut nodes, keyword);
                let d = int_lit(&mut nodes, dim);
                push(
                    &mut nodes,
                    ExprNode::FuncCall {
                        name: "GETNUM".into(),
                        operand_type: 0,
                        args: vec![v, k, d],
                        line: -1,
                        col: -1,
                    },
                )
            }
            Step::GetNumb { var, keyword } => {
                let v = str_lit(&mut nodes, var);
                let k = str_lit(&mut nodes, keyword);
                push(
                    &mut nodes,
                    ExprNode::FuncCall {
                        name: "GETNUMB".into(),
                        operand_type: 0,
                        args: vec![v, k],
                        line: -1,
                        col: -1,
                    },
                )
            }
            Step::ErdName1 { var, value } => {
                let v = var_ref(&mut nodes, var);
                let n = int_lit(&mut nodes, value);
                push(
                    &mut nodes,
                    ExprNode::FuncCall {
                        name: "ERDNAME".into(),
                        operand_type: 1,
                        args: vec![v, n],
                        line: -1,
                        col: -1,
                    },
                )
            }
            Step::ErdName2 { var, value, dim } => {
                let v = var_ref(&mut nodes, var);
                let n = int_lit(&mut nodes, value);
                let d = int_lit(&mut nodes, dim);
                push(
                    &mut nodes,
                    ExprNode::FuncCall {
                        name: "ERDNAME".into(),
                        operand_type: 1,
                        args: vec![v, n, d],
                        line: -1,
                        col: -1,
                    },
                )
            }
        };
        print_call(&mut stmts, call);
    }

    let main_stmt_count = stmts.len();
    let functions = vec![FuncInfo {
        name: Cow::Borrowed("MAIN"),
        entry_pc: 0,
        arity: 0,
        slot_count: 0,
        labels: Vec::new(),
        param_names: Vec::new(),
    }];
    let mut code: Vec<Inst> = (0..main_stmt_count as i32)
        .map(|i| Inst::new(29, i, 0, -1))
        .collect();
    code.push(Inst::new(23, -1, 0, 0)); // _RET NONE

    let prog = fixture_program(nodes, stmts, functions, code);
    let meta = fixture_meta(priv_dims, Vec::new());
    (prog, meta)
}

fn run(
    priv_dims: Vec<PrivateDim>,
    tables: KeywordTables,
    steps: Vec<Step>,
) -> Result<Vec<String>, String> {
    let (prog, meta) = build(priv_dims, steps);
    let flat = lower_program(&prog, &[], None, Some(&meta)).expect("program lowers");
    let mut exec = KernelExec::new(flat, ExecConfig::default());
    exec.set_keyword_tables(tables);
    match exec.call_function("MAIN", 100_000, 0) {
        Err(rusera_vm_exec::CallError::Erb(ErbError::Code { message, .. })) => {
            Err(message.to_string())
        }
        Err(other) => panic!("unexpected non-CodeEE error: {other:?}"),
        Ok(_) => Ok(exec
            .console_delta(0)
            .chunks
            .into_iter()
            .filter(|c| c.kind == PrintKind::Text)
            .map(|c| c.text.to_string())
            .collect()),
    }
}

fn tables_for_test() -> KeywordTables {
    let mut tables = KeywordTables::new();
    // 用户 ERD：FOO 1 维（Alpha=1, Spaced 带空格不 trim）。
    let mut foo = KeywordTable::new();
    foo.insert_keyword("Alpha", 1);
    foo.insert_keyword("Beta", 2);
    foo.insert_keyword("  sp  ", 3);
    tables.set_erd("FOO", foo);
    // 用户 ERD：BAR 2 维：BAR@1 / BAR@2。
    let mut bar1 = KeywordTable::new();
    bar1.insert_keyword("A1", 1);
    tables.set_erd("BAR@1", bar1);
    let mut bar2 = KeywordTable::new();
    bar2.insert_keyword("B2", 1);
    tables.set_erd("BAR@2", bar2);
    // 系统 CSV：ABL 表（keyword → 下标）。
    let mut abl = KeywordTable::new();
    abl.insert_keyword("Abc", 7);
    tables.set_csv("ABL", abl);
    tables
}

#[test]
fn getnum_reads_user_erd_and_multidim_and_system_csv() {
    let priv_dims = vec![
        int_var("FOO", Some(vec![5])),
        int_var("BAR", Some(vec![3, 2])),
    ];
    let steps = vec![
        Step::GetNum1 {
            var: "FOO",
            keyword: "Alpha",
        },
        Step::GetNum1 {
            var: "FOO",
            keyword: "Beta",
        },
        Step::GetNum1 {
            var: "FOO",
            keyword: "  sp  ",
        },
        Step::GetNum1 {
            var: "FOO",
            keyword: "Nope",
        },
        Step::GetNum2 {
            var: "BAR",
            keyword: "B2",
            dim: 2,
        },
        Step::GetNum2 {
            var: "BAR",
            keyword: "A1",
            dim: 1,
        },
        Step::GetNum1 {
            var: "ABL",
            keyword: "Abc",
        },
        Step::GetNumb {
            var: "FOO",
            keyword: "Alpha",
        },
    ];
    let rows = run(priv_dims, tables_for_test(), steps).expect("GETNUM/GETNUMB run");
    assert_eq!(
        rows,
        vec!["1", "2", "3", "-1", "1", "1", "7", "1"],
        "{rows:?}"
    );
}

#[test]
fn erdname_reverse_looks_up_erd_tables_and_empty_for_miss() {
    let priv_dims = vec![
        int_var("FOO", Some(vec![5])),
        int_var("BAR", Some(vec![3, 2])),
    ];
    let steps = vec![
        Step::ErdName1 {
            var: "FOO",
            value: 1,
        },
        Step::ErdName1 {
            var: "FOO",
            value: 9,
        },
        Step::ErdName1 {
            var: "FOO",
            value: -1,
        },
        Step::ErdName2 {
            var: "BAR",
            value: 1,
            dim: 2,
        },
        Step::ErdName1 {
            var: "ABL",
            value: 7,
        },
    ];
    let rows = run(priv_dims, tables_for_test(), steps).expect("ERDNAME run");
    assert_eq!(rows, vec!["Alpha", "", "", "B2", ""], "{rows:?}");
}

#[test]
fn getnumb_rejects_unknown_variable_with_codeee() {
    let priv_dims = vec![int_var("FOO", Some(vec![5]))];
    let steps = vec![Step::GetNumb {
        var: "NOPE",
        keyword: "Alpha",
    }];
    let err =
        run(priv_dims, tables_for_test(), steps).expect_err("unknown variable must be CodeEE");
    assert!(err.contains("不是变量名"), "{err}");
}

#[test]
fn keyword_tables_without_erd_returns_minus_one_and_empty_name() {
    let priv_dims = vec![int_var("FOO", Some(vec![5]))];
    let steps = vec![
        Step::GetNum1 {
            var: "FOO",
            keyword: "Alpha",
        },
        Step::ErdName1 {
            var: "FOO",
            value: 1,
        },
    ];
    let rows = run(priv_dims, KeywordTables::new(), steps).expect("empty tables run");
    assert_eq!(rows, vec!["-1", ""], "{rows:?}");
}

/// `AdaptedImage` 的三个 W7-KEYWORD trait 方法必须与内层 `FlatImage` 完全一致（转发不丢）。
#[test]
fn adapted_image_forwards_keyword_surface_to_inner_flat() {
    use super::AdaptedImage;
    use rusera_vm_exec::FlatStmtSource;
    use std::path::PathBuf;

    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/kernel-m0/erbc-out");
    if !dir.join("program.erbc").exists() {
        eprintln!("skip: optional fixture archive absent at {}", dir.display());
        return;
    }
    let img = AdaptedImage::open(&dir).expect("fixture image opens");
    assert_eq!(img.keyword_var_decls(), img.flat().keyword_var_decls());
    assert_eq!(
        img.keyword_var("NOPE", 0),
        img.flat().keyword_var("NOPE", 0)
    );
    assert_eq!(img.expr_var_ref(0, 0), img.flat().expr_var_ref(0, 0));
    for e in 0..img.expr_count() {
        assert_eq!(
            img.expr_var_ref(e, 0),
            img.flat().expr_var_ref(e, 0),
            "expr {e}"
        );
    }
}
