//! GETVAR / GETVARS 定向单测（W6-CORE `w6-vars`）。
//!
//! 语义锚：
//! - Kotlin `VarMethods.kt:788-831`（`getVarValue`：第 1 参求值两次、错误文案、AST 仅接受 VarRef）；
//! - Kotlin `Parser.kt:454-703`（运行期字符串 → `VarRef`：未定义标识符 / RAND / 下标规则）；
//! - C# `FunctionMethodCreator.cs:377-436`（GetVarMethod/GetVarsMethod 双求值 + IsNotVar / IsNotInt /
//!   IsNotStr）。

use std::borrow::Cow;

use rusera_vm_exec::{ExecConfig, KernelExec, PrintKind};
use rusera_vm_ir::meta::{BootMeta, GlobalDim, PrivateDim, PrivateDimSpec};
use rusera_vm_ir::program::{
    Arg, ArgBody, ExprNode, FuncInfo, Inst, Program, Stmt, StmtBody, StmtPool,
};
use rusera_vm_types::ErbError;

use super::lower_program;
use super::test_support::{fixture_meta, fixture_program};

/// 一条测试步骤：赋值（int/str）或打印一次 GETVAR/GETVARS。
enum Step {
    SetInt {
        name: &'static str,
        idx: Option<i64>,
        val: i64,
    },
    SetStr {
        name: &'static str,
        idx: Option<i64>,
        val: &'static str,
    },
    PrintGet {
        expr: &'static str,
        want_str: bool,
    },
    PrintGetIntArg {
        val: i64,
        want_str: bool,
    },
    /// 第 1 参是 `ARR[F()]`：测试内建用户函数 `F` 每次被调用让全局 `CNT` 加一并返回 0。
    /// 每次求值都会调用一次 `F`，锁住 VarMethods.kt:790-804 的双求值语义。
    PrintGetSideEffectIndex {
        arr: &'static str,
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

fn str_var(name: &'static str, dims: Option<Vec<i64>>) -> PrivateDim {
    PrivateDim {
        function_key: "MAIN".into(),
        name: name.into(),
        owner_def_index: None,
        spec: PrivateDimSpec {
            is_private: true,
            is_str: true,
            dims,
            ..PrivateDimSpec::default()
        },
    }
}

fn gdim(raw: &'static str) -> GlobalDim {
    GlobalDim {
        file: "GLOBAL.ERH".into(),
        line: 1,
        raw: raw.into(),
    }
}

fn build(
    priv_dims: Vec<PrivateDim>,
    globals: Vec<GlobalDim>,
    steps: Vec<Step>,
) -> (Program<'static>, BootMeta) {
    let mut nodes: Vec<ExprNode> = Vec::new();
    let mut stmts: Vec<Stmt> = Vec::new();
    let mut needs_f = false;
    let push = |nodes: &mut Vec<ExprNode>, n: ExprNode| -> u32 {
        let i = nodes.len() as u32;
        nodes.push(n);
        i
    };
    for step in steps {
        match step {
            Step::SetInt { name, idx, val } => {
                let indices = match idx {
                    Some(v) => vec![push(
                        &mut nodes,
                        ExprNode::IntLiteral {
                            value: v,
                            line: -1,
                            col: -1,
                        },
                    )],
                    None => Vec::new(),
                };
                let dest = push(
                    &mut nodes,
                    ExprNode::VarRef {
                        name: name.into(),
                        sub_key: None,
                        operand_type: 0,
                        is_no_arg: false,
                        is_const: false,
                        indices,
                        line: -1,
                        col: -1,
                    },
                );
                let term = push(
                    &mut nodes,
                    ExprNode::IntLiteral {
                        value: val,
                        line: -1,
                        col: -1,
                    },
                );
                stmts.push(Stmt {
                    tag: 4,
                    line: 0,
                    raw: 0,
                    code: 0,
                    body: StmtBody::Assign { dest, op: 0 },
                    arg: Some(Arg {
                        tag: 36,
                        is_const: false,
                        konst: None,
                        body: ArgBody::Set {
                            dest,
                            term,
                            add_const: 0,
                        },
                    }),
                });
            }
            Step::SetStr { name, idx, val } => {
                let indices = match idx {
                    Some(v) => vec![push(
                        &mut nodes,
                        ExprNode::IntLiteral {
                            value: v,
                            line: -1,
                            col: -1,
                        },
                    )],
                    None => Vec::new(),
                };
                let dest = push(
                    &mut nodes,
                    ExprNode::VarRef {
                        name: name.into(),
                        sub_key: None,
                        operand_type: 1,
                        is_no_arg: false,
                        is_const: false,
                        indices,
                        line: -1,
                        col: -1,
                    },
                );
                let term = push(
                    &mut nodes,
                    ExprNode::StrLiteral {
                        value: val.into(),
                        line: -1,
                        col: -1,
                    },
                );
                stmts.push(Stmt {
                    tag: 4,
                    line: 0,
                    raw: 0,
                    code: 0,
                    body: StmtBody::Assign { dest, op: 0 },
                    arg: Some(Arg {
                        tag: 36,
                        is_const: false,
                        konst: None,
                        body: ArgBody::Set {
                            dest,
                            term,
                            add_const: 0,
                        },
                    }),
                });
            }
            Step::PrintGet { expr, want_str } => {
                let arg_node = push(
                    &mut nodes,
                    ExprNode::StrLiteral {
                        value: expr.into(),
                        line: -1,
                        col: -1,
                    },
                );
                let call = push(
                    &mut nodes,
                    ExprNode::FuncCall {
                        name: if want_str { "GETVARS" } else { "GETVAR" }.into(),
                        operand_type: if want_str { 1 } else { 0 },
                        args: vec![arg_node],
                        line: -1,
                        col: -1,
                    },
                );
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
            }
            Step::PrintGetIntArg { val, want_str } => {
                let arg_node = push(
                    &mut nodes,
                    ExprNode::IntLiteral {
                        value: val,
                        line: -1,
                        col: -1,
                    },
                );
                let call = push(
                    &mut nodes,
                    ExprNode::FuncCall {
                        name: if want_str { "GETVARS" } else { "GETVAR" }.into(),
                        operand_type: if want_str { 1 } else { 0 },
                        args: vec![arg_node],
                        line: -1,
                        col: -1,
                    },
                );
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
            }
            Step::PrintGetSideEffectIndex { arr } => {
                needs_f = true;
                let call_f = push(
                    &mut nodes,
                    ExprNode::FuncCall {
                        name: "F".into(),
                        operand_type: 0,
                        args: Vec::new(),
                        line: -1,
                        col: -1,
                    },
                );
                let arr_ref = push(
                    &mut nodes,
                    ExprNode::VarRef {
                        name: arr.into(),
                        sub_key: None,
                        operand_type: 1,
                        is_no_arg: false,
                        is_const: false,
                        indices: vec![call_f],
                        line: -1,
                        col: -1,
                    },
                );
                let call = push(
                    &mut nodes,
                    ExprNode::FuncCall {
                        name: "GETVAR".into(),
                        operand_type: 0,
                        args: vec![arr_ref],
                        line: -1,
                        col: -1,
                    },
                );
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
            }
        }
    }
    let main_stmt_count = stmts.len();
    let mut functions = vec![FuncInfo {
        name: Cow::Borrowed("MAIN"),
        entry_pc: 0,
        arity: 0,
        slot_count: 0,
        labels: Vec::new(),
        param_names: Vec::new(),
    }];
    if needs_f {
        // F(): 全局 `CNT = CNT + 1; RETURN 0`（_RET 返回 0 给表达式调用）。
        let cnt_dest = push(
            &mut nodes,
            ExprNode::VarRef {
                name: "CNT".into(),
                sub_key: None,
                operand_type: 0,
                is_no_arg: false,
                is_const: false,
                indices: Vec::new(),
                line: -1,
                col: -1,
            },
        );
        let cnt_left = push(
            &mut nodes,
            ExprNode::VarRef {
                name: "CNT".into(),
                sub_key: None,
                operand_type: 0,
                is_no_arg: false,
                is_const: false,
                indices: Vec::new(),
                line: -1,
                col: -1,
            },
        );
        let one = push(
            &mut nodes,
            ExprNode::IntLiteral {
                value: 1,
                line: -1,
                col: -1,
            },
        );
        let plus = push(
            &mut nodes,
            ExprNode::Binary {
                op: "PLUS".into(),
                left: cnt_left,
                right: one,
                operand_type: 0,
                line: -1,
                col: -1,
            },
        );
        stmts.push(Stmt {
            tag: 4,
            line: 0,
            raw: 0,
            code: 0,
            body: StmtBody::Assign {
                dest: cnt_dest,
                op: 0,
            },
            arg: Some(Arg {
                tag: 36,
                is_const: false,
                konst: None,
                body: ArgBody::Set {
                    dest: cnt_dest,
                    term: plus,
                    add_const: 0,
                },
            }),
        });
        let ret0 = push(
            &mut nodes,
            ExprNode::IntLiteral {
                value: 0,
                line: -1,
                col: -1,
            },
        );
        stmts.push(Stmt {
            tag: 32,
            line: 0,
            raw: 0,
            code: 0,
            body: StmtBody::Returns(vec![ret0]),
            arg: None,
        });
    }
    let mut code: Vec<Inst> = (0..main_stmt_count as i32)
        .map(|i| Inst::new(29, i, 0, -1))
        .collect();
    code.push(Inst::new(23, -1, 0, 0)); // _RET NONE
    if needs_f {
        let entry = code.len() as i32;
        code.push(Inst::new(29, main_stmt_count as i32, 0, -1));
        code.push(Inst::new(29, (main_stmt_count + 1) as i32, 0, -1));
        functions.push(FuncInfo {
            name: Cow::Borrowed("F"),
            entry_pc: entry,
            arity: 0,
            slot_count: 0,
            labels: Vec::new(),
            param_names: Vec::new(),
        });
    }
    let prog = fixture_program(nodes, stmts, functions, code);
    let meta = fixture_meta(priv_dims, globals);
    (prog, meta)
}

fn run(
    priv_dims: Vec<PrivateDim>,
    globals: Vec<GlobalDim>,
    steps: Vec<Step>,
) -> Result<Vec<String>, String> {
    let (prog, meta) = build(priv_dims, globals, steps);
    let flat = lower_program(&prog, &[], None, Some(&meta)).expect("program lowers");
    let mut exec = KernelExec::new(flat, ExecConfig::default());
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

#[test]
fn getvar_reads_private_str_int_and_global_variables() {
    let priv_dims = vec![
        int_var("LOCAL_MAP", Some(vec![3])),
        int_var("I", None),
        str_var("LSTR", Some(vec![2])),
    ];
    let globals = vec![gdim("#DIM GVAL")];
    let steps = vec![
        Step::SetInt {
            name: "I",
            idx: None,
            val: 1,
        },
        Step::SetInt {
            name: "LOCAL_MAP",
            idx: Some(1),
            val: 42,
        },
        Step::SetInt {
            name: "LOCAL_MAP",
            idx: Some(2),
            val: 9,
        },
        Step::PrintGet {
            expr: "LOCAL_MAP:1",
            want_str: false,
        },
        Step::PrintGet {
            expr: "LOCAL_MAP:I",
            want_str: false,
        },
        Step::PrintGet {
            expr: "LOCAL_MAP:(I+1)",
            want_str: false,
        },
        Step::SetInt {
            name: "GVAL",
            idx: None,
            val: 7,
        },
        Step::PrintGet {
            expr: "GVAL",
            want_str: false,
        },
        Step::PrintGet {
            expr: "gval",
            want_str: false,
        },
        Step::SetStr {
            name: "LSTR",
            idx: Some(1),
            val: "xyz",
        },
        Step::PrintGet {
            expr: "LSTR:1",
            want_str: true,
        },
        Step::PrintGet {
            expr: "lstr:1",
            want_str: true,
        },
    ];
    let rows = run(priv_dims, globals, steps).expect("GETVAR/GETVARS run");
    assert_eq!(
        rows,
        vec!["42", "42", "9", "7", "7", "xyz", "xyz"],
        "静态下标、动态下标（变量/括号表达式）、大小写不敏感查名"
    );
}

fn one_err(priv_dims: Vec<PrivateDim>, globals: Vec<GlobalDim>, step: Step) -> String {
    run(priv_dims, globals, vec![step]).expect_err("must fail with CodeEE")
}

#[test]
fn getvar_error_messages_are_kotlin_exact() {
    let priv_map = || vec![int_var("LOCAL_MAP", Some(vec![3]))];
    let glob = || vec![gdim("#DIM GVAL")];
    // 未定义标识符：解析期 ExprParseException，文案套 `函数 GETVAR：` 前缀（VarMethods.kt:817-818）。
    assert_eq!(
        one_err(
            priv_map(),
            glob(),
            Step::PrintGet {
                expr: "NOPE",
                want_str: false
            }
        ),
        "函数 GETVAR：未定义的标识符 'NOPE'"
    );
    // 解析成功但不是 VarRef：求值前闸门（VarMethods.kt:823）
    assert_eq!(
        one_err(
            vec![int_var("I", None)],
            glob(),
            Step::PrintGet {
                expr: "I+1",
                want_str: false
            }
        ),
        "I+1不是变量"
    );
    // 类型闸（VarMethods.kt:824-830）
    assert_eq!(
        one_err(
            priv_map(),
            glob(),
            Step::PrintGet {
                expr: "GVAL",
                want_str: true
            }
        ),
        "GVAL不是字符串型"
    );
    assert_eq!(
        one_err(
            vec![str_var("LSTR", Some(vec![1]))],
            glob(),
            Step::PrintGet {
                expr: "LSTR",
                want_str: false
            }
        ),
        "LSTR不是整型"
    );
    // 第 1 参非字符串（VarMethods.kt:791-792）
    assert_eq!(
        one_err(
            priv_map(),
            glob(),
            Step::PrintGetIntArg {
                val: 123,
                want_str: false
            }
        ),
        "函数 GETVAR 的第 1 个参数必须是字符串"
    );
    // 下标越界（LangText OoRVarArg）
    assert_eq!(
        one_err(
            priv_map(),
            glob(),
            Step::PrintGet {
                expr: "LOCAL_MAP:5",
                want_str: false
            }
        ),
        "数组变量\"LOCAL_MAP\"的第1参数(5)超出数组范围"
    );
    // Parser.kt buildVariableTerm：RAND 下标 0 被拒（前缀 函数 GETVAR：）
    assert_eq!(
        one_err(
            vec![],
            glob(),
            Step::PrintGet {
                expr: "RAND:0",
                want_str: false
            }
        ),
        "函数 GETVAR：RAND有一个参数为0"
    );
    // 语法错误：不可解析的二元表达式（缺右操作数）
    assert_eq!(
        one_err(
            priv_map(),
            glob(),
            Step::PrintGet {
                expr: "1+",
                want_str: false
            }
        ),
        "函数 GETVAR：无法解释为表达式"
    );
}

#[test]
fn getvar_first_argument_is_evaluated_twice_with_visible_side_effect() {
    let priv_dims = vec![str_var("SARR", Some(vec![1]))];
    let globals = vec![gdim("#DIM CNT")];
    let steps = vec![
        Step::SetStr {
            name: "SARR",
            idx: Some(0),
            val: "CNT",
        },
        Step::SetInt {
            name: "CNT",
            idx: None,
            val: 0,
        },
        Step::PrintGetSideEffectIndex { arr: "SARR" },
        Step::PrintGet {
            expr: "CNT",
            want_str: false,
        },
    ];
    let rows = run(priv_dims, globals, steps).expect("GETVAR double-eval run");
    assert_eq!(
        rows,
        vec!["2", "2"],
        "第 1 参两次求值：F() 两次令 CNT 加一；SARR[0]=\"CNT\" 解析后读到加完的 2"
    );
}

#[test]
fn getvar_errors_are_code_errors_so_tryc_catches_them() {
    let (prog, meta) = build(
        vec![int_var("LOCAL_MAP", Some(vec![3]))],
        Vec::new(),
        vec![Step::PrintGet {
            expr: "NOPE",
            want_str: false,
        }],
    );
    let flat = lower_program(&prog, &[], None, Some(&meta)).expect("program lowers");
    let mut exec = KernelExec::new(flat, ExecConfig::default());
    match exec.call_function("MAIN", 100_000, 0) {
        Err(rusera_vm_exec::CallError::Erb(ErbError::Code { kind, message, .. })) => {
            assert_eq!(message.to_string(), "函数 GETVAR：未定义的标识符 'NOPE'");
            assert!(
                matches!(
                    kind,
                    rusera_vm_types::CodeErrorKind::Other
                        | rusera_vm_types::CodeErrorKind::Unsupported
                ),
                "CodeEE（非 Exec 硬错误），TRYC 按 Code 捕获：{kind:?}"
            );
        }
        other => panic!("期望 ErbError::Code，实际 {other:?}"),
    }
}
