//! `lib.rs` 内联回归测试（按原 `mod tests` 正文机械迁出，测试全名仍为 `tests::*`）。

use std::borrow::Cow;

use rusera_vm_exec::{ExecConfig, ExprRec, Site, YieldKind};
use rusera_vm_ir::program::{Arg, ArgBody, CallArg, CallSite, FuncInfo, Inst, Stmt, StmtPool};
use rusera_vm_ir::{PrivateDim, PrivateDimSpec};
use rusera_vm_types::ErbError;

use super::*;

#[test]
fn function_index_is_case_insensitive_and_keeps_first_declaration() {
    let fi = |name: &'static str| FuncInfo {
        name: Cow::Borrowed(name),
        entry_pc: 0,
        arity: 0,
        slot_count: 0,
        labels: Vec::new(),
        param_names: Vec::new(),
    };
    let prog = Program {
        version: 1,
        strings: Vec::new(),
        constants: Vec::new(),
        exprs: None,
        stmts: None,
        functions: vec![fi("ReadMe"), fi("MAIN"), fi("readme"), fi("Beta")],
        entry_function: 1,
        global_slots: 0,
        code: Vec::new().into(),
        lines: None,
        call_args: Vec::new(),
    };
    let index = function_index_by_upper(&prog);
    assert_eq!(
        index.get("README", &prog),
        Some(0),
        "声明序首个优先，与 position 等价"
    );
    assert_eq!(index.get("MAIN", &prog), Some(1));
    assert_eq!(index.get("BETA", &prog), Some(3));
    assert_eq!(index.get("MISSING", &prog), None);
}

#[test]
fn checked_slot_add_reports_overflow_with_pc_and_domain() {
    assert_eq!(checked_slot_add(10, 20, 7, "LOCALF").unwrap(), 30);
    match checked_slot_add(u32::MAX, 1, 7, "LOCALF") {
        Err(AdapterError::Invalid { pc: 7, what }) => {
            assert!(
                what.contains("LOCALF") && what.contains("overflow"),
                "{what}"
            );
        }
        other => panic!("expected Invalid overflow, got {other:?}"),
    }
}

#[test]
fn incdec_operator_normalization_is_shared_and_exact() {
    use super::lower_expr::incdec_kind;
    for inc in ["INCREMENT", "increment", "INC", "++"] {
        assert_eq!(incdec_kind(inc), Some(true), "{inc}");
    }
    for dec in ["DECREMENT", "decrement", "DEC", "--"] {
        assert_eq!(incdec_kind(dec), Some(false), "{dec}");
    }
    for bad in ["INCORRECT", "DECLINE", "+++", "INCREASE", ""] {
        assert_eq!(incdec_kind(bad), None, "{bad}");
    }
}

fn program_with_private_ref(name: &str, index: i64) -> Program<'static> {
    let nodes = vec![
        ExprNode::IntLiteral {
            value: index,
            line: -1,
            col: -1,
        },
        ExprNode::VarRef {
            name: name.into(),
            sub_key: None,
            operand_type: 0,
            is_no_arg: false,
            is_const: false,
            indices: vec![0],
            line: -1,
            col: -1,
        },
        ExprNode::IntLiteral {
            value: 7,
            line: -1,
            col: -1,
        },
    ];
    let stmt = Stmt {
        tag: 4,
        line: 0,
        raw: 0,
        code: 0,
        body: StmtBody::Assign { dest: 1, op: 0 },
        arg: Some(Arg {
            tag: 36,
            is_const: false,
            konst: None,
            body: ArgBody::Set {
                dest: 1,
                term: 2,
                add_const: 0,
            },
        }),
    };
    Program {
        version: 1,
        strings: Vec::new(),
        constants: Vec::new(),
        exprs: None,
        stmts: Some(StmtPool {
            strings: vec!["ASSIGNMENT".into()],
            nodes,
            stmts: vec![stmt],
        }),
        functions: vec![FuncInfo {
            name: Cow::Borrowed("PRIVATE_FN"),
            entry_pc: 0,
            arity: 0,
            slot_count: 2,
            labels: Vec::new(),
            param_names: Vec::new(),
        }],
        entry_function: 0,
        global_slots: 0,
        code: vec![Inst::new(29, 0, 0, -1)].into(),
        lines: None,
        call_args: Vec::new(),
    }
}

fn private_dim(name: &str, spec: PrivateDimSpec) -> PrivateDim {
    PrivateDim {
        function_key: "PRIVATE_FN".into(),
        name: name.into(),
        owner_def_index: None,
        spec,
    }
}

fn int_spec() -> PrivateDimSpec {
    PrivateDimSpec {
        is_private: true,
        dims: Some(vec![1]),
        ..PrivateDimSpec::default()
    }
}

#[test]
fn dynamic_private_array_maps_to_function_frame_slot() {
    let prog = program_with_private_ref("LOCAL_MAP", 0);
    let meta = BootMeta {
        private_dims: vec![private_dim("LOCAL_MAP", int_spec())],
        ..BootMeta::default()
    };
    let flat = lower_program(&prog, &[], None, Some(&meta)).expect("lower private dynamic");
    let func = flat.func(0);
    assert_eq!(
        func.local_int, 3,
        "tbase 0 + slot_count 2 + LOCAL_MAP len 1"
    );
    assert_eq!(
        func.local_str, 2,
        "dynamic INT private does not grow STR locals"
    );
    assert_eq!(flat.global_counts(), (1, 0), "only RESULT[0] is global");
    match flat.site(0) {
        Site::Assign { dst, .. } => assert_eq!(dst, VarRef::LocalInt(2)),
        other => panic!("unexpected site {other:?}"),
    }
}

#[test]
fn static_private_array_allocates_after_result_and_count_globals() {
    let prog = program_with_private_ref("TALKER", 1);
    let meta = BootMeta {
        private_dims: vec![private_dim(
            "TALKER",
            PrivateDimSpec {
                is_private: true,
                is_static: true,
                dims: Some(vec![2]),
                ..PrivateDimSpec::default()
            },
        )],
        ..BootMeta::default()
    };
    let flat = lower_program(&prog, &[], None, Some(&meta)).expect("lower private static");
    let func = flat.func(0);
    assert_eq!(
        func.local_int, 2,
        "static private does not grow function locals"
    );
    assert_eq!(flat.global_counts(), (3, 0), "RESULT[0] + TALKER[0..2]");
    match flat.site(0) {
        Site::Assign { dst, .. } => assert_eq!(dst, VarRef::GlobalInt(2)),
        other => panic!("unexpected site {other:?}"),
    }
}

fn reset_layout_program() -> Program<'static> {
    let mut prog = program_with_private_ref("SINT", 0);
    // 赋值 SINT[0] → RESETDATA 语句 → RETURN：让真实 exec 走复位，而非仅检查内部表。
    let pool = prog.stmts.as_mut().expect("stmt pool");
    pool.stmts[0].line = 41;
    pool.strings.push("RESETDATA".into());
    pool.stmts.push(Stmt {
        tag: 1,
        line: 42,
        raw: 0,
        code: 1,
        body: StmtBody::NoFields,
        arg: None,
    });
    prog.code.push(Inst::new(29, 1, 0, -1));
    prog.code.push(Inst::new(23, -1, 0, -1));
    prog
}

fn reset_layout_meta() -> BootMeta {
    BootMeta {
        private_dims: vec![
            private_dim(
                "SINT",
                PrivateDimSpec {
                    is_private: true,
                    is_static: true,
                    dims: Some(vec![2]),
                    defaults_int: Some(vec![7, 0]),
                    ..PrivateDimSpec::default()
                },
            ),
            private_dim(
                "SSTR",
                PrivateDimSpec {
                    is_private: true,
                    is_static: true,
                    is_str: true,
                    dims: Some(vec![1]),
                    defaults_str: Some(vec!["seed".into()]),
                    ..PrivateDimSpec::default()
                },
            ),
        ],
        global_dims: vec![global_dim("#DIM USER_I"), global_dim("#DIMS USER_S")],
        ..BootMeta::default()
    }
}

fn assert_static_reset_layout_and_behavior<S: FlatStmtSource>(mut kernel: KernelExec<S>) {
    let image = kernel.image();
    let mapped_lines: Vec<i32> = (0..FlatStmtSource::stmt_count(image))
        .filter_map(|i| FlatStmtSource::stmt_source_line(image, i))
        .collect();
    assert!(
        mapped_lines.contains(&41),
        "SINT 赋值源行 41 必须映射到 flat stmt: {mapped_lines:?}"
    );
    assert!(
        mapped_lines.contains(&42),
        "RESETDATA 源行 42 必须映射到 flat stmt: {mapped_lines:?}"
    );
    assert!(
        mapped_lines.iter().all(|&line| line > 0),
        "未知合成槽不写行号，写入值不得为 -1"
    );
    assert_eq!(
        FlatStmtSource::global_static_int_reset_slots(image),
        &[(1, 2)],
        "仅静态私有 SINT 的绝对全局槽区间；用户 USER_I 不在内"
    );
    assert_eq!(
        FlatStmtSource::global_static_int_reset_defaults(image),
        &[(1, 7), (2, 0)]
    );
    assert_eq!(
        FlatStmtSource::global_static_str_reset_slots(image),
        &[(0, 1)],
        "仅静态私有 SSTR；用户 USER_S 不在内"
    );
    assert_eq!(
        FlatStmtSource::global_static_str_reset_defaults(image),
        &[(0, "seed".to_string())]
    );
    assert_eq!(
        kernel.global_int(1),
        Some(7),
        "KernelExec 构造已应用静态默认值"
    );
    // 弄脏静态槽与用户 GLOBAL 槽（直接经公共回装口写）；再真实执行 RESETDATA。
    kernel.load_user_globals(
        &[(1, 11), (2, 22), (3, 77)],
        &[(0, "dirty".into()), (1, "keep".into())],
    );
    kernel
        .call_function("PRIVATE_FN", 1_000_000, 1_000_000)
        .expect("run RESETDATA");
    assert_eq!(kernel.global_int(1), Some(7), "静态 INT 回填声明默认");
    assert_eq!(kernel.global_int(2), Some(0), "静态 INT 未列默认槽归零");
    assert_eq!(
        kernel.global_int(3),
        Some(77),
        "用户非静态 GLOBAL 保留，不被 legacy 全清/global_init 回填"
    );
    assert_eq!(
        kernel
            .global_str(0)
            .map(|s| String::from_utf16_lossy(s.units())),
        Some("seed".to_string()),
        "静态 STR 回填声明默认"
    );
    assert_eq!(
        kernel
            .global_str(1)
            .map(|s| String::from_utf16_lossy(s.units())),
        Some("keep".to_string()),
        "用户 GLOBAL STR 保留"
    );
}

#[test]
fn eager_reset_layout_distinguishes_static_private_from_user_global() {
    let prog = reset_layout_program();
    let meta = reset_layout_meta();
    let flat = lower_program(&prog, &[], None, Some(&meta)).expect("lower reset layout");
    assert!(
        (0..FlatStmtSource::stmt_count(&flat))
            .any(|i| matches!(FlatStmtSource::site(&flat, i), Site::ResetData)),
        "测试程序必须真实含 RESETDATA"
    );
    assert_static_reset_layout_and_behavior(KernelExec::new(flat, ExecConfig::default()));
}

#[test]
fn lazy_reset_layout_is_registered_before_execution_and_matches_eager() {
    let prog = reset_layout_program();
    let meta = reset_layout_meta();
    let adapted = AdaptedImage::assemble_lazy(
        prog.clone().into_owned(),
        Vec::new(),
        None,
        Some(&meta),
        ImageCheckReport::default(),
        0,
        0,
        1,
        None,
    )
    .expect("lazy boot with reset layout");
    assert!(adapted.is_lazy());
    assert_static_reset_layout_and_behavior(KernelExec::new(adapted, ExecConfig::default()));
}

#[test]
fn eager_and_lazy_exec_error_after_reset_reports_source_line_not_minus_one() {
    let mut prog = reset_layout_program();
    let pool = prog.stmts.as_mut().expect("stmt pool");
    pool.strings.push("REUSELASTLINE".into());
    let err_idx = pool.stmts.len() as i32;
    let text_node = pool.nodes.len() as u32;
    pool.nodes.push(ExprNode::StrLiteral {
        value: "temporary-line".to_string(),
        line: 99,
        col: 1,
    });
    pool.stmts.push(Stmt {
        tag: 1,
        line: 99,
        raw: 0,
        code: 2,
        body: StmtBody::NoFields,
        arg: Some(Arg {
            tag: 2,
            is_const: false,
            konst: None,
            body: ArgBody::One(text_node),
        }),
    });
    // [assign, reset, return] → 在 return 前插入必然 fail-closed 的 REUSELASTLINE。
    prog.code.insert(2, Inst::new(29, err_idx, 0, -1));
    let meta = reset_layout_meta();
    let check = |err: &ErbError, path: &str| match err {
        ErbError::Exec { line, .. } => {
            assert_eq!(
                *line, 99,
                "{path}: exec_error 必须报告 reset 后源码行 99，而非 -1"
            );
        }
        other => panic!("{path}: expected ErbError::Exec, got {other:?}"),
    };
    let flat = lower_program(&prog, &[], None, Some(&meta)).expect("lower error fixture");
    let mut eager = KernelExec::new(flat, ExecConfig::default());
    let err = eager
        .call_function("PRIVATE_FN", 1_000_000, 1_000_000)
        .expect_err("REUSELASTLINE must fail explicitly after RESETDATA");
    check(err.erb().expect("eager call error wraps ErbError"), "eager");

    let adapted = AdaptedImage::assemble_lazy(
        prog.into_owned(),
        Vec::new(),
        None,
        Some(&meta),
        ImageCheckReport::default(),
        0,
        0,
        1,
        None,
    )
    .expect("lazy error fixture");
    let mut lazy = KernelExec::new(adapted, ExecConfig::default());
    let err = lazy
        .call_function("PRIVATE_FN", 1_000_000, 1_000_000)
        .expect_err("lazy REUSELASTLINE must fail explicitly after RESETDATA");
    check(err.erb().expect("lazy call error wraps ErbError"), "lazy");
}

fn savevar_program(arg: ArgBody) -> Program<'static> {
    let mut strings: Vec<String> = vec!["SAVEVAR".to_string()];
    let mut nodes: Vec<ExprNode> = vec![
        ExprNode::StrLiteral {
            value: "title".to_string(),
            line: 1,
            col: 1,
        },
        ExprNode::StrLiteral {
            value: "message".to_string(),
            line: 1,
            col: 1,
        },
    ];
    // SaveVar.strings 是语句字符串池下标；这里放两项在 1、2 以验证按 ids 精确取值。
    strings.push("ITEM_A".to_string());
    strings.push("ITEM_B".to_string());
    nodes.push(ExprNode::StrLiteral {
        value: "unused".to_string(),
        line: 1,
        col: 1,
    });
    Program {
        version: 1,
        strings: Vec::new(),
        constants: Vec::new(),
        exprs: None,
        stmts: Some(StmtPool {
            strings,
            nodes,
            stmts: vec![Stmt {
                tag: 34,
                line: 1,
                raw: 0,
                code: 0,
                body: StmtBody::NoFields,
                arg: Some(Arg {
                    tag: 35,
                    is_const: false,
                    konst: None,
                    body: arg,
                }),
            }],
        }),
        functions: vec![FuncInfo {
            name: Cow::Borrowed("MAIN"),
            entry_pc: 0,
            arity: 0,
            slot_count: 0,
            labels: Vec::new(),
            param_names: Vec::new(),
        }],
        entry_function: 0,
        global_slots: 0,
        code: vec![Inst::new(29, 0, 0, -1), Inst::new(23, -1, 0, -1)].into(),
        lines: None,
        call_args: Vec::new(),
    }
}

#[test]
fn savevar_named_subset_lowers_to_side_table_on_eager_and_lazy() {
    let prog = savevar_program(ArgBody::SaveVar {
        term: 0,
        sav_mes: 1,
        strings: vec![2, 1],
    });
    let flat = lower_program(&prog, &[], None, None).expect("lower SAVEVAR list");
    assert_eq!(flat.savevar_name_count(), 2);
    assert_eq!(flat.savevar_name(0), Some("ITEM_B"));
    assert_eq!(flat.savevar_name(1), Some("ITEM_A"));
    let hit = (0..FlatStmtSource::stmt_count(&flat)).find_map(|i| match flat.site(i) {
        Site::SaveVarList {
            names_start,
            names_len,
            ..
        } => Some((names_start, names_len)),
        _ => None,
    });
    assert_eq!(hit, Some((0, 2)), "OP_SAVE_VAR + SaveVarList 连续侧表区间");

    let lazy = AdaptedImage::assemble_lazy(
        prog.into_owned(),
        Vec::new(),
        None,
        None,
        ImageCheckReport::default(),
        0,
        0,
        1,
        None,
    )
    .expect("lazy SAVEVAR list");
    assert_eq!(lazy.savevar_name_count(), 2);
    assert_eq!(lazy.savevar_name(0), Some("ITEM_B"));
    assert_eq!(lazy.savevar_name(1), Some("ITEM_A"));
    assert!((0..FlatStmtSource::stmt_count(&lazy)).any(|i| matches!(
        FlatStmtSource::site(&lazy, i),
        Site::SaveVarList {
            names_start: 0,
            names_len: 2,
            ..
        }
    )));
}

#[test]
fn savevar_exprlist_extra_args_remains_explicit_unsupported() {
    let prog = savevar_program(ArgBody::ExprList(vec![0, 1, 2]));
    match lower_program(&prog, &[], None, None) {
        Err(AdapterError::Unsupported { what, .. }) => assert_eq!(
            what,
            "SAVEVAR variable-name subset is not represented by Site::SaveVar"
        ),
        other => panic!("expected explicit Unsupported, got {other:?}"),
    }
}

fn chara_op_program(name: &str, arg: ArgBody) -> Program<'static> {
    Program {
        version: 1,
        strings: Vec::new(),
        constants: Vec::new(),
        exprs: None,
        stmts: Some(StmtPool {
            strings: vec![name.to_string()],
            nodes: vec![
                ExprNode::StrLiteral {
                    value: "data/chara1.dat".into(),
                    line: 1,
                    col: 1,
                },
                ExprNode::StrLiteral {
                    value: "data/chara1.dat".into(),
                    line: 1,
                    col: 1,
                },
                ExprNode::IntLiteral {
                    value: 0,
                    line: 1,
                    col: 1,
                },
            ],
            stmts: vec![Stmt {
                tag: 1,
                line: 70,
                raw: 0,
                code: 0,
                body: StmtBody::NoFields,
                arg: Some(Arg {
                    tag: 3,
                    is_const: false,
                    konst: None,
                    body: arg,
                }),
            }],
        }),
        functions: vec![FuncInfo {
            name: Cow::Borrowed("MAIN"),
            entry_pc: 0,
            arity: 0,
            slot_count: 0,
            labels: Vec::new(),
            param_names: Vec::new(),
        }],
        entry_function: 0,
        global_slots: 0,
        code: vec![Inst::new(29, 0, 0, -1), Inst::new(23, -1, 0, -1)].into(),
        lines: None,
        call_args: Vec::new(),
    }
}

#[test]
fn loadchara_and_savechara_use_dedicated_opcodes_on_eager_and_lazy() {
    let cases = [
        ("LOADCHARA", ArgBody::One(0), OP_LOADCHARA, 2u8),
        (
            "SAVECHARA",
            ArgBody::ExprList(vec![0, 1, 2]),
            OP_SAVECHARA,
            3u8,
        ),
    ];
    for (name, arg, op, kind) in cases {
        let prog = chara_op_program(name, arg);
        let impostor = if op == OP_LOADCHARA {
            OP_SAVECHARA
        } else {
            OP_LOADCHARA
        };
        let check = |image: &dyn Fn(StmtIdx) -> u8, path: &str| {
            for i in 0..2 {
                let got = image(i);
                if got == op {
                    return;
                }
            }
            panic!("{path}: {name} 未发射专用 op {op}（不得再包装为 OP_W19_LONG={OP_W19_LONG} 或误用 {impostor}）");
        };
        let flat = lower_program(&prog, &[], None, None).expect("lower chara dedicated op eager");
        check(&|i| FlatStmtSource::op(&flat, i), "eager");
        assert!(
            (0..FlatStmtSource::stmt_count(&flat)).any(|i| matches!(
                FlatStmtSource::site(&flat, i),
                Site::W19Long { kind: k, .. } if k == kind
            )),
            "eager {name}: Site::W19Long kind {kind} payload retained"
        );
        let lazy = AdaptedImage::assemble_lazy(
            prog.into_owned(),
            Vec::new(),
            None,
            None,
            ImageCheckReport::default(),
            0,
            0,
            1,
            None,
        )
        .expect("lazy chara dedicated op");
        check(&|i| FlatStmtSource::op(&lazy, i), "lazy");
    }
}

#[test]
fn static_and_parameter_indices_share_row_major_flattening() {
    // 2×3×4 的最后一项：((1*3 + 2)*4 + 3) = 23；缺失尾维按 0。
    let dims = [2, 3, 4];
    let nodes: Vec<ExprNode> = [1i64, 2, 3]
        .into_iter()
        .map(|value| ExprNode::IntLiteral {
            value,
            line: 1,
            col: 1,
        })
        .collect();
    let static_flat = static_flat_index(&nodes, &[0, 1, 2], &dims).expect("static row-major");
    let param_flat = fold_param_index(&[1, 2, 3], &dims, 24).expect("param row-major");
    assert_eq!((static_flat, param_flat), (23, 23));
    assert_eq!(
        fold_param_index(&[1], &dims, 24).expect("missing dims are zero"),
        12
    );
    assert_eq!(
        static_flat_index(&nodes, &[0], &dims).expect("static missing dims zero"),
        12
    );
    let static_oob = static_flat_index(&nodes, &[0], &[2, 3]).expect("dim0=1 valid");
    assert_eq!(static_oob, 3, "展平到较短 rank 时使用声明全部维");
    assert!(fold_param_index(&[2, 0], &[2, 3], 6)
        .unwrap_err()
        .contains("dimension 0"));
    let err = static_flat_index(&nodes, &[0, 1], &[2, 3]).and_then(|_| Ok(()));
    assert!(err.is_ok());
    let nodes_oob = vec![ExprNode::IntLiteral {
        value: 3,
        line: 1,
        col: 1,
    }];
    assert!(matches!(
        static_flat_index(&nodes_oob, &[0], &[3, 2]),
        Err(IndexError::Invalid(msg)) if msg.contains("out of bounds for dimension 0")
    ));
}

#[test]
fn unsupported_private_metadata_fails_only_when_referenced() {
    let prog = program_with_private_ref("LOCAL_MAP", 0);
    let unused_ref = private_dim(
        "UNUSED_REF",
        PrivateDimSpec {
            is_private: true,
            is_ref: true,
            dims: Some(vec![1]),
            ..PrivateDimSpec::default()
        },
    );
    let meta = BootMeta {
        private_dims: vec![private_dim("LOCAL_MAP", int_spec()), unused_ref.clone()],
        ..BootMeta::default()
    };
    lower_program(&prog, &[], None, Some(&meta)).expect("unreferenced REF metadata must not block");

    // [W21-L5] 函数体内 `#DIM REF`（无调用实参、无 `REF X=Y` 绑定）按 C# 裁决为未绑定
    // ReferenceToken（VariableToken.cs:3635-3656；ReferenceToken.cs:91-114 ScopeIn 置空）：
    // 不分配帧槽，lower 发射 `VarRef::UnboundRef`，exec 读写即 EmptyRefVar。
    let meta_ref = BootMeta {
        private_dims: vec![unused_ref.clone()],
        ..BootMeta::default()
    };
    let prog_ref = program_with_private_ref("UNUSED_REF", 0);
    let flat_ref = lower_program(&prog_ref, &[], None, Some(&meta_ref))
        .expect("body REF private lowers to an unbound REF reference");
    match flat_ref.site(0) {
        Site::Assign { dst, .. } => assert_eq!(dst, VarRef::UnboundRef),
        other => panic!("expected UnboundRef assign, got {other:?}"),
    }

    let meta_init = BootMeta {
        private_dims: vec![private_dim(
            "LOCAL_MAP",
            PrivateDimSpec {
                defaults_int: Some(vec![5]),
                ..int_spec()
            },
        )],
        ..BootMeta::default()
    };
    let prog_init = program_with_private_ref("LOCAL_MAP", 0);
    let (_flat, _deferred, _dims, init, _windows) =
        lower_program_inner(&prog_init, &[], None, Some(&meta_init), false, None)
            .expect("dynamic private with non-zero default must lower");
    assert_eq!(
        init.int_slots(0).unwrap(),
        &[(2, 5)],
        "frame init seeds LocalInt(2) = 5"
    );
    assert!(init.int_slots(99).unwrap_err().contains("out of range"));
}

#[test]
fn private_const_str_array_seeds_text_and_records_read_only_interval() {
    // 回归 W13：`#DIMS CONST YOUBI = "日", …`（日時天候管理.ERB:301）私有 STR 数组
    // 初值在帧初始化落槽，并登记 CONST 写保护区间；赋值路径据此拒绝覆写。
    let prog = program_with_private_ref("YOUBI", 0);
    let meta = BootMeta {
        private_dims: vec![private_dim(
            "YOUBI",
            PrivateDimSpec {
                is_private: true,
                is_str: true,
                is_const: true,
                dims: Some(vec![7]),
                defaults_str: Some(vec![
                    "日".into(),
                    "月".into(),
                    "火".into(),
                    "水".into(),
                    "木".into(),
                    "金".into(),
                    "土".into(),
                ]),
                ..PrivateDimSpec::default()
            },
        )],
        ..BootMeta::default()
    };
    let (_flat, _deferred, _dims, init, _windows) =
        lower_program_inner(&prog, &[], None, Some(&meta), false, None)
            .expect("const private str array must lower");
    let expect: Vec<(u32, String)> = vec![
        (2, "日".into()),
        (3, "月".into()),
        (4, "火".into()),
        (5, "水".into()),
        (6, "木".into()),
        (7, "金".into()),
        (8, "土".into()),
    ];
    assert_eq!(
        init.str_slots(0).unwrap(),
        expect.as_slice(),
        "frame init seeds the weekday strings"
    );
    assert_eq!(
        init.const_locals(0).unwrap(),
        &[(2, 7, true)],
        "CONST interval LocalStr(2..9)"
    );
    assert!(init.str_slots(99).is_err());
    assert!(init.const_locals(99).is_err());
}

#[test]
fn static_const_private_str_seeds_to_static_global_slot() {
    // 真实 `#DIMS CONST YOUBI = …` 经编译器带 static 位（UserVariables.kt:52 默认 static=true）：
    // 静态私有 STR 初值在装载期落到静态全局槽，不进帧初值表。
    let prog = program_with_private_ref("YOUBI", 0);
    let meta = BootMeta {
        private_dims: vec![private_dim(
            "YOUBI",
            PrivateDimSpec {
                is_private: true,
                is_str: true,
                is_const: true,
                is_static: true,
                dims: Some(vec![3]),
                defaults_str: Some(vec!["日".into(), "月".into(), "火".into()]),
                ..PrivateDimSpec::default()
            },
        )],
        ..BootMeta::default()
    };
    let (flat, _deferred, _dims, init, _windows) =
        lower_program_inner(&prog, &[], None, Some(&meta), false, None)
            .expect("static const private str must lower");
    let expect: Vec<(u32, String)> = vec![(0, "日".into()), (1, "月".into()), (2, "火".into())];
    assert_eq!(
        init.g_str_slots(),
        expect.as_slice(),
        "static global slot seeds defaults"
    );
    assert_eq!(
        flat.global_str_init(),
        expect.as_slice(),
        "eager 只推一次静态私有初值（register_private_defaults 单一路径）"
    );
    assert!(
        init.str_slots(0).unwrap().is_empty(),
        "static str does not enter frame init"
    );
    assert_eq!(
        init.const_locals(0).unwrap(),
        &[(0, 3, true)],
        "CONST interval GlobalStr(0..3)"
    );
}

fn global_dim(raw: &str) -> rusera_vm_ir::meta::GlobalDim {
    rusera_vm_ir::meta::GlobalDim {
        file: "GLOBAL.ERH".into(),
        line: 1,
        raw: raw.into(),
    }
}

#[test]
fn global_dim_scalar_maps_to_global_slot_and_const_init_applies() {
    let prog = program_with_private_ref("LAST_BGI_GID", 0);
    let meta = BootMeta {
        global_dims: vec![
            global_dim("#DIM CONST NOW_VERSION = 20261116"),
            global_dim("#DIM LAST_BGI_GID"),
            global_dim("#DIMS CONST ERA_VERSION = \"4.981\""),
        ],
        ..BootMeta::default()
    };
    let flat = lower_program(&prog, &[], None, Some(&meta)).expect("global dims lower");
    // RESULT[0] + NOW_VERSION + LAST_BGI_GID；全局 STR 槽 ERA_VERSION。
    assert_eq!(flat.global_counts(), (3, 1));
    assert_eq!(flat.global_int_init(), &[(1, 20261116)]);
    assert_eq!(flat.global_str_init(), &[(0, "4.981".to_string())]);
    match flat.site(0) {
        Site::Assign { dst, .. } => assert_eq!(dst, VarRef::GlobalInt(2)),
        other => panic!("unexpected site {other:?}"),
    }
    let mut kernel = KernelExec::new(flat, ExecConfig::default());
    assert_eq!(
        kernel.global_int(1),
        Some(20261116),
        "CONST init applied at KernelExec::new"
    );
    assert_eq!(
        kernel
            .global_str(0)
            .map(|s| String::from_utf16_lossy(s.units())),
        Some("4.981".to_string())
    );
    kernel.call_function("PRIVATE_FN", 100, 0).expect("call");
    assert_eq!(
        kernel.global_int(2),
        Some(7),
        "assignment writes the global slot"
    );
    assert_eq!(
        kernel.global_int(1),
        Some(20261116),
        "CONST slot untouched by other write"
    );
}

#[test]
fn global_dim_unresolved_constant_is_explicit_at_reference() {
    let prog = program_with_private_ref("PANTS_TEMP", 0);
    let meta = BootMeta {
        global_dims: vec![global_dim("#DIM CHARADATA SAVEDATA PANTS_TEMP, MAXPANTS")],
        ..BootMeta::default()
    };
    match lower_program(&prog, &[], None, Some(&meta)) {
        Err(AdapterError::Unsupported { pc, what }) => {
            assert_eq!(pc, 0);
            assert!(
                what.contains("global variable `PANTS_TEMP`") && what.contains("MAXPANTS"),
                "{what}"
            );
        }
        other => panic!("expected Unsupported, got {other:?}"),
    }
}

/// `_CALL`（带 flags）→ `OP_CALL_TYPED` 的降级夹具：MAIN 调 GREET，GREET 用 `_RETS` 返回字符串。
/// pc0 `_SET_INT t0=5`；pc1 `_CALL GREET argc=1 flags dst=1`；pc2 `_RET`；
/// pc3 `_SET_STR t0="hi"`；pc4 `_RETS t0`。
fn call_flags_program(flags: u32) -> Program<'static> {
    Program {
        version: 1,
        strings: vec![Cow::Borrowed("hi")],
        constants: vec![5],
        exprs: None,
        stmts: None,
        functions: vec![
            FuncInfo {
                name: Cow::Borrowed("MAIN"),
                entry_pc: 0,
                arity: 0,
                slot_count: 2,
                labels: Vec::new(),
                param_names: Vec::new(),
            },
            FuncInfo {
                name: Cow::Borrowed("GREET"),
                entry_pc: 3,
                arity: 0,
                slot_count: 2,
                labels: Vec::new(),
                param_names: Vec::new(),
            },
        ],
        entry_function: 0,
        global_slots: 0,
        code: vec![
            Inst::new(2, 0, 0, -1),
            Inst::new(22, 1, (1u32 | flags) as i32, 1),
            Inst::new(23, -1, 0, 0),
            Inst::new(3, 0, 0, -1),
            Inst::new(201, 0, 0, 0),
        ].into(),
        lines: None,
        call_args: Vec::new(),
    }
}

fn call_flags_sites() -> Vec<CallSite<'static>> {
    vec![CallSite {
        pc: 1,
        args: vec![CallArg {
            position: 0,
            bucket: 0,
            is_str: false,
            present: true,
            is_float: false,
            name: None,
        }],
    }]
}

#[test]
fn a1_call_flags_str_ret_and_direct_lower_to_typed_call_and_execute() {
    // 锚：OpcodeTable.kt STR_RET_FLAG=0x10000000 / DIRECT_CALL_FLAG=0x08000000；
    // Vm.kt:3137-3153（STR_RET 写调用方字符串槽）；Vm.kt:2425-2455（_RETS）。
    for (flags, expect_str) in [
        (0x1000_0000u32, true),
        (0x0800_0000u32, false),
        (0x1800_0000u32, true),
    ] {
        let prog = call_flags_program(flags);
        let flat = lower_program(&prog, &call_flags_sites(), None, None)
            .unwrap_or_else(|e| panic!("flags 0x{flags:08x} should lower: {e:?}"));
        match flat.site(1) {
            Site::CallTyped {
                callee,
                spec_start,
                spec_len,
                dst,
                ret_str,
            } => {
                assert_eq!(callee, 1);
                assert_eq!(spec_start, 0);
                assert_eq!(spec_len, 1);
                assert_eq!(dst, 1);
                assert_eq!(ret_str, expect_str, "STR_RET flag honored");
            }
            other => panic!("expected CallTyped, got {other:?}"),
        }
        match flat.site(4) {
            Site::Return { expr } => {
                let r = flat.expr(expr);
                assert_eq!(
                    r.kind,
                    rusera_vm_exec::EXPR_LOCAL_STR,
                    "_RETS reads callee string slot"
                );
                assert_eq!(r.a, 0);
            }
            other => panic!("_RETS should lower to Return, got {other:?}"),
        }
        let mut exec = KernelExec::new(flat, ExecConfig::default());
        let out = exec
            .call_function("MAIN", 100, 0)
            .unwrap_or_else(|e| panic!("flags 0x{flags:08x} run failed: {e}"));
        assert!(matches!(
            out.kind,
            rusera_vm_exec::YieldKind::Returned { .. }
        ));
        assert_eq!(exec.stats().calls, 2);
        assert_eq!(exec.stats().returns, 2);
    }
}

fn print_sentinel_program(name: &'static str) -> Program<'static> {
    print_sentinel_program_with_local(name, None)
}

fn print_sentinel_program_with_local(
    name: &'static str,
    local_slot: Option<i64>,
) -> Program<'static> {
    let mut nodes = vec![ExprNode::FuncCall {
        name: name.to_string(),
        operand_type: 0,
        args: Vec::new(),
        line: -1,
        col: -1,
    }];
    if let Some(idx) = local_slot {
        // 仅用于让预扫描看到具名 `LOCAL:idx`，抬高 `tbase`；指令流不引用它。
        nodes.push(ExprNode::IntLiteral {
            value: idx,
            line: -1,
            col: -1,
        });
        nodes.push(ExprNode::VarRef {
            name: "LOCAL".into(),
            sub_key: None,
            operand_type: 0,
            is_no_arg: false,
            is_const: false,
            indices: vec![1],
            line: -1,
            col: -1,
        });
    }
    Program {
        version: 1,
        strings: Vec::new(),
        constants: Vec::new(),
        exprs: None,
        stmts: Some(StmtPool {
            strings: vec!["PRINT".into(), "STR_EXPRESSION".into()],
            nodes,
            stmts: vec![Stmt {
                tag: 1,
                line: 0,
                raw: 0,
                code: 0,
                body: StmtBody::Print {
                    arg_type: 1,
                    bits: 0,
                    flag: 0,
                },
                arg: Some(Arg {
                    tag: 2,
                    is_const: false,
                    konst: None,
                    body: ArgBody::One(0),
                }),
            }],
        }),
        functions: vec![FuncInfo {
            name: Cow::Borrowed("MAIN"),
            entry_pc: 0,
            arity: 0,
            slot_count: 2,
            labels: Vec::new(),
            param_names: Vec::new(),
        }],
        entry_function: 0,
        global_slots: 0,
        code: vec![Inst::new(29, 0, 0, 0)].into(),
        lines: None,
        call_args: Vec::new(),
    }
}

fn printed_sentinel_expr_of(prog: Program<'_>, name: &str) -> ExprRec {
    let flat = lower_program(&prog, &[], None, None).unwrap_or_else(|e| panic!("{name}: {e:?}"));
    match flat.site(0) {
        Site::Print { form, newline, .. } => {
            assert!(!newline);
            let pool = flat.expr_pool(form);
            assert_eq!(pool.len(), 1, "{name}: one placeholder expression");
            flat.expr(pool[0])
        }
        other => panic!("{name}: expected Site::Print, got {other:?}"),
    }
}

fn printed_sentinel_expr(name: &'static str) -> ExprRec {
    printed_sentinel_expr_of(print_sentinel_program(name), name)
}

#[test]
fn a1_expr_temp_sentinels_lower_to_callee_temp_slot_reads() {
    // 锚：ProcessRuntime.kt:1355-1378（#EXPR_RET# / #EXPR_RETS# 哨兵先于用户方法解析）；
    // ErbProgramCompiler.kt:3846/3867（哨兵前缀）。
    let int_r = printed_sentinel_expr("#EXPR_RET#1");
    assert_eq!(int_r.kind, rusera_vm_exec::EXPR_LOCAL_INT);
    assert_eq!(int_r.a, 1);
    let str_r = printed_sentinel_expr("#EXPR_RETS#2");
    assert_eq!(str_r.kind, rusera_vm_exec::EXPR_LOCAL_STR);
    assert_eq!(str_r.a, 2);
}

#[test]
fn a1_expr_temp_sentinels_add_tbase_like_call_ret_slot() {
    // 具名 LOCAL:5 ⇒ tbase=6；哨兵 k 与 `_CALL` 的 c 同一匿名槽地址空间，必须落到 tbase+k。
    let int_r = printed_sentinel_expr_of(
        print_sentinel_program_with_local("#EXPR_RET#1", Some(5)),
        "#EXPR_RET#1",
    );
    assert_eq!(int_r.kind, rusera_vm_exec::EXPR_LOCAL_INT);
    assert_eq!(int_r.a, 7);
    let str_r = printed_sentinel_expr_of(
        print_sentinel_program_with_local("#EXPR_RETS#2", Some(5)),
        "#EXPR_RETS#2",
    );
    assert_eq!(str_r.kind, rusera_vm_exec::EXPR_LOCAL_STR);
    assert_eq!(str_r.a, 8);
}

// ================= A3 batch1 lowering 定向单测 =================

fn a3_program(
    stmts: Vec<Stmt>,
    strings: Vec<&'static str>,
    nodes: Vec<ExprNode>,
) -> Program<'static> {
    let mut code: Vec<Inst> = (0..stmts.len() as i32)
        .map(|i| Inst::new(29, i, 0, -1))
        .collect();
    code.push(Inst::new(23, -1, 0, 0)); // _RET NONE
    Program {
        version: 1,
        strings: Vec::new(),
        constants: Vec::new(),
        exprs: None,
        stmts: Some(StmtPool {
            strings: strings.into_iter().map(str::to_string).collect(),
            nodes,
            stmts,
        }),
        functions: vec![FuncInfo {
            name: Cow::Borrowed("MAIN"),
            entry_pc: 0,
            arity: 0,
            slot_count: 0,
            labels: Vec::new(),
            param_names: Vec::new(),
        }],
        entry_function: 0,
        global_slots: 0,
        code: code.into(),
        lines: None,
        call_args: Vec::new(),
    }
}

fn a3_no_fields(code: u32, arg: Option<Arg>) -> Stmt {
    Stmt {
        tag: 1,
        line: 0,
        raw: 0,
        code,
        body: StmtBody::NoFields,
        arg,
    }
}

fn a3_int(v: i64) -> ExprNode {
    ExprNode::IntLiteral {
        value: v,
        line: -1,
        col: -1,
    }
}

fn a3_print_const(arg_type: u32, konsts: u32, newline: bool) -> Stmt {
    Stmt {
        tag: 2,
        line: 0,
        raw: 0,
        code: 0,
        body: StmtBody::Print {
            arg_type,
            // W22-L1 根因①：bits bit0 是 isLineEnd 标记（PRINT 默认 true，仅 N 后缀置
            // false），不是换行事件；显式换行由 flag 0x100（L 后缀 IsNewLine）触发。
            bits: 1,
            flag: if newline { 0x100 } else { 0 },
        },
        arg: Some(Arg {
            tag: 2,
            is_const: true,
            konst: Some((konsts, 0)),
            body: ArgBody::One(0),
        }),
    }
}

fn run_a3_flat(flat: rusera_vm_exec::FlatImage) -> KernelExec {
    KernelExec::new(flat, ExecConfig::default())
}

#[test]
fn a3_clearline_lowers_to_site_and_truncates_console() {
    // 锚：Kotlin StatementExecutor.kt:463-465；C# EmueraConsole.cs:2999-3051。
    let mut b = ProgramBuilder::new();
    b.globals(0, 0);

    let prog = a3_program(
        vec![
            a3_print_const(0, 2, true),
            a3_print_const(0, 3, false),
            a3_no_fields(
                1,
                Some(Arg {
                    tag: 1,
                    is_const: false,
                    konst: None,
                    body: ArgBody::One(0),
                }),
            ),
        ],
        vec!["FORM_STR_NULLABLE", "CLEARLINE", "one", "two"],
        vec![a3_int(1)],
    );
    let _ = &mut b;
    let flat = lower_program(&prog, &[], None, None).expect("CLEARLINE lowers");
    assert!(matches!(flat.site(2), Site::ClearLine { .. }));
    let mut exec = run_a3_flat(flat);
    let out = exec.call_function("MAIN", 1000, 0).expect("MAIN returns");
    assert!(matches!(out.kind, YieldKind::Returned { .. }));
    let rows: Vec<(rusera_vm_exec::PrintKind, String)> = exec
        .console_delta(0)
        .chunks
        .into_iter()
        .map(|c| (c.kind, c.text.to_string()))
        .collect();
    assert_eq!(
        rows,
        vec![
            (rusera_vm_exec::PrintKind::Text, "one".to_string()),
            (rusera_vm_exec::PrintKind::Newline, String::new()),
        ]
    );
}

#[test]
fn a3_setcolor_and_resetcolor_lower_to_sites_and_update_state() {
    // 锚：Kotlin StatementExecutor.kt:477-484/493-497/1627-1645。
    let prog = a3_program(
        vec![
            // SETCOLOR 0x112233（单参 rgb 打包）
            a3_no_fields(
                1,
                Some(Arg {
                    tag: 22,
                    is_const: false,
                    konst: None,
                    body: ArgBody::U32x4([u32::MAX, u32::MAX, u32::MAX, 0]),
                }),
            ),
            // SETBGCOLOR 1,2,3（三通道）
            a3_no_fields(
                0,
                Some(Arg {
                    tag: 22,
                    is_const: false,
                    konst: None,
                    body: ArgBody::U32x4([1, 2, 3, u32::MAX]),
                }),
            ),
            // RESETCOLOR
            a3_no_fields(
                2,
                Some(Arg {
                    tag: 1,
                    is_const: false,
                    konst: None,
                    body: ArgBody::Void,
                }),
            ),
        ],
        vec!["SETBGCOLOR", "SETCOLOR", "RESETCOLOR"],
        vec![a3_int(0x11_22_33), a3_int(1), a3_int(2), a3_int(3)],
    );
    let flat = lower_program(&prog, &[], None, None).expect("color statements lower");
    assert!(matches!(
        flat.site(0),
        Site::SetColor {
            back: false,
            single: true,
            ..
        }
    ));
    assert!(matches!(
        flat.site(1),
        Site::SetColor {
            back: true,
            single: false,
            ..
        }
    ));
    assert!(matches!(flat.site(2), Site::ResetColor { back: false }));
    let mut exec = run_a3_flat(flat);
    exec.call_function("MAIN", 1000, 0).expect("MAIN returns");
    assert_eq!(
        exec.console_fore_color(),
        None,
        "RESETCOLOR cleared foreground"
    );
    assert_eq!(exec.console_back_color(), Some((1, 2, 3)));
}

#[test]
fn text_bgc_on_off_lower_to_site_and_update_state() {
    // 锚：Kotlin StatementExecutor.kt:611-626（TEXT_BGC_ON 两参 rgb/opacity，
    // TEXT_BGC_OFF 关闭哨兵 (-1, 0)）；GraphicsSink.kt:215-232（rgb < 0 = 清除）。
    // 4.981 上游 fork 语句，无 1.824 对应物。
    let on = a3_no_fields(
        0,
        Some(Arg {
            tag: 40,
            is_const: false,
            konst: None,
            body: ArgBody::U32x2([0, 1]),
        }),
    );
    let off = a3_no_fields(
        1,
        Some(Arg {
            tag: 1,
            is_const: false,
            konst: None,
            body: ArgBody::Void,
        }),
    );
    let prog_on = a3_program(
        vec![on.clone()],
        vec!["TEXT_BGC_ON"],
        vec![a3_int(0x11_22_33), a3_int(80)],
    );
    let flat_on = lower_program(&prog_on, &[], None, None).expect("TEXT_BGC_ON lowers");
    assert!(matches!(flat_on.site(0), Site::SetTextBg { .. }));
    let mut exec = run_a3_flat(flat_on);
    exec.call_function("MAIN", 1000, 0).expect("MAIN returns");
    assert_eq!(exec.console_text_bg(), Some((0x11_22_33, 80)));

    let prog_off = a3_program(
        vec![on, off],
        vec!["TEXT_BGC_ON", "TEXT_BGC_OFF"],
        vec![a3_int(0x11_22_33), a3_int(80)],
    );
    let flat_off = lower_program(&prog_off, &[], None, None).expect("TEXT_BGC_OFF lowers");
    assert!(matches!(flat_off.site(1), Site::SetTextBg { .. }));
    let mut exec = run_a3_flat(flat_off);
    exec.call_function("MAIN", 1000, 0).expect("MAIN returns");
    assert_eq!(
        exec.console_text_bg(),
        None,
        "TEXT_BGC_OFF cleared text background"
    );
}

#[test]
fn a3_throw_lowers_form_and_raises_code_error() {
    // 锚：Kotlin StatementExecutor.kt:1193-1197（THROW 展开 FORM 文本）。
    let emb = a3_int(7);
    let form = ExprNode::FormString {
        parts: vec![
            FormPart::Text("boom ".to_string()),
            FormPart::Embedded {
                ast: 0,
                conv: FormConv::Curly {
                    width: None,
                    align_left: false,
                },
            },
        ],
        line: 1,
        col: 1,
    };
    let prog = a3_program(
        vec![a3_no_fields(
            0,
            Some(Arg {
                tag: 2,
                is_const: false,
                konst: None,
                body: ArgBody::One(2),
            }),
        )],
        vec!["THROW"],
        vec![emb, a3_int(0), form],
    );
    let flat = lower_program(&prog, &[], None, None).expect("THROW lowers");
    assert!(matches!(flat.site(0), Site::Throw { .. }));
    let mut exec = run_a3_flat(flat);
    let err = exec
        .call_function("MAIN", 1000, 0)
        .expect_err("THROW errors");
    match err.erb() {
        Some(ErbError::Code { message, .. }) => assert_eq!(message.to_string(), "boom 7"),
        other => panic!("expected ErbError::Code, got {other:?}"),
    }
}

#[test]
fn a3_assert_alignment_redraw_and_wait_lower_to_sites() {
    // 锚：Kotlin StatementExecutor.kt:1190-1192（ASSERT）、:519-527（ALIGNMENT）、
    // :529-531（REDRAW）、:700-725（WAIT/WAITANYKEY/FORCEWAIT）。
    let prog = a3_program(
        vec![
            a3_no_fields(
                0,
                Some(Arg {
                    tag: 6,
                    is_const: false,
                    konst: None,
                    body: ArgBody::One(0),
                }),
            ),
            a3_no_fields(
                1,
                Some(Arg {
                    tag: 1,
                    is_const: true,
                    konst: Some((4, 0)),
                    body: ArgBody::Void,
                }),
            ),
            a3_no_fields(
                2,
                Some(Arg {
                    tag: 6,
                    is_const: false,
                    konst: None,
                    body: ArgBody::One(1),
                }),
            ),
            a3_no_fields(
                3,
                Some(Arg {
                    tag: 1,
                    is_const: false,
                    konst: None,
                    body: ArgBody::Void,
                }),
            ),
        ],
        vec!["ASSERT", "ALIGNMENT", "REDRAW", "WAIT", "RIGHT"],
        vec![a3_int(1), a3_int(3)],
    );
    let flat = lower_program(&prog, &[], None, None).expect("statements lower");
    assert!(matches!(flat.site(0), Site::Assert { .. }));
    assert!(matches!(flat.site(1), Site::Alignment { .. }));
    assert!(matches!(flat.site(2), Site::Redraw { .. }));
    assert!(matches!(flat.site(3), Site::WaitInput));

    let mut exec = run_a3_flat(flat);
    let out = exec.call_function("MAIN", 1000, 0).expect("runs to WAIT");
    assert!(matches!(out.kind, YieldKind::BudgetExhausted { .. }));
    assert_eq!(exec.awaiting(), Some(rusera_vm_exec::Awaiting::Input));
    assert_eq!(exec.console_alignment(), rusera_vm_exec::Alignment::Right);
    assert_eq!(exec.console_redraw(), 3);
}

#[test]
fn raw_print_wait_ret_encode_roundtrip_lowers_to_wait_input() {
    // r10：无语句池的裸 opcode 内存程序（link→ir→runtime 内存 e2e 形态）经
    // Program::encode → decode → lowering，PRINT(26)+WAIT(151)+RET(23) 必须真实
    // 降到 Site::WaitInput 并在 exec 走到 Awaiting::Input（不再落入 lower_stmt 报缺池）。
    // 生产形态：PRINT(26) 为内联串池指令；WAIT(151) 是 marker，参数/名字在语句池段 3。
    // encode 强制 marker 必须带语句池（见编码器「指向空语句池」fail-close），故此处
    // 用一条 NoFields 的 WAIT 记录；无池裸 opcode 直降兜底由下一个测试覆盖。
    let wait_stmt = Stmt {
        tag: 1,
        line: 0,
        raw: 0,
        code: 0, // StmtPool.strings[0] = "WAIT"
        body: StmtBody::NoFields,
        arg: Some(Arg {
            tag: 1,
            is_const: false,
            konst: None,
            body: ArgBody::Void,
        }),
    };
    let prog = Program {
        version: 1,
        strings: vec![Cow::Borrowed("P")],
        constants: Vec::new(),
        exprs: None,
        stmts: Some(StmtPool {
            strings: vec!["WAIT".to_string()],
            nodes: Vec::new(),
            stmts: vec![wait_stmt],
        }),
        functions: vec![FuncInfo {
            name: Cow::Borrowed("MAIN"),
            entry_pc: 0,
            arity: 0,
            slot_count: 0,
            labels: Vec::new(),
            param_names: Vec::new(),
        }],
        entry_function: 0,
        global_slots: 0,
        code: vec![
            Inst::new(26, 0, 1, 0),  // PRINT "P"（b&1=换行）
            Inst::new(151, 0, 0, 0), // WAIT（零参，无语句池直降）
            Inst::new(23, -1, 0, 0), // _RET NONE
        ].into(),
        lines: None,
        call_args: Vec::new(),
    };
    let bytes = prog.encode().expect("encode raw program");
    let decoded = rusera_vm_ir::program::decode(&bytes).expect("decode roundtrip");
    let flat = lower_program(&decoded, &[], None, None).expect("raw interactive lowers");
    assert!(matches!(flat.site(0), Site::Print { .. }));
    assert!(matches!(flat.site(1), Site::WaitInput));

    let mut exec = run_a3_flat(flat);
    let out = exec.call_function("MAIN", 1000, 0).expect("runs to WAIT");
    assert!(matches!(out.kind, YieldKind::BudgetExhausted { .. }));
    assert_eq!(exec.awaiting(), Some(rusera_vm_exec::Awaiting::Input));
}

#[test]
fn raw_zero_arg_interactive_opcodes_lower_without_stmt_pool() {
    // r10：WAITANYKEY(152)/INPUTANY(141)/INPUTMOUSEKEY(142)/AWAIT(54) 无池直降兜底。
    for op in [152u32, 141, 142, 54] {
        let prog = Program {
            version: 1,
            strings: Vec::new(),
            constants: Vec::new(),
            exprs: None,
            stmts: None,
            functions: vec![FuncInfo {
                name: Cow::Borrowed("MAIN"),
                entry_pc: 0,
                arity: 0,
                slot_count: 0,
                labels: Vec::new(),
                param_names: Vec::new(),
            }],
            entry_function: 0,
            global_slots: 0,
            code: vec![Inst::new(op as i32, 0, 0, 0), Inst::new(23, -1, 0, 0)].into(),
            lines: None,
            call_args: Vec::new(),
        };
        let flat = lower_program(&prog, &[], None, None).expect("raw interactive lowers");
        match op {
            152 => assert!(matches!(flat.site(0), Site::WaitInput { .. })),
            141 => assert!(
                matches!(flat.site(0), Site::Input { kind, .. } if kind == INPUT_KIND_ANYVALUE)
            ),
            142 => assert!(
                matches!(flat.site(0), Site::Input { kind, .. } if kind == INPUT_KIND_MOUSEKEY)
            ),
            54 => assert!(matches!(flat.site(0), Site::Await { .. })),
            _ => unreachable!(),
        }
    }
}

// ---- INPUTMOUSEKEY：无参 → Site::Input MOUSEKEY（exec 侧构造 WaitKey）；
// 可选 time → 动态超时表达式（exec 侧构造 TimedWaitKey）。C# FunctionIdentifier.cs:2067-2093。

#[test]
fn inputmousekey_lowers_to_input_site_mousekey_without_time() {
    let prog = a3_program(
        vec![a3_no_fields(
            0,
            Some(Arg {
                tag: 1,
                is_const: false,
                konst: None,
                body: ArgBody::Void,
            }),
        )],
        vec!["INPUTMOUSEKEY"],
        vec![a3_int(0)],
    );
    let flat = lower_program(&prog, &[], None, None).expect("INPUTMOUSEKEY lowers");
    match flat.site(0) {
        Site::Input { kind, time, def } => {
            assert_eq!(kind, rusera_vm_exec::INPUT_KIND_MOUSEKEY);
            assert_eq!(time, rusera_vm_exec::NO_EXPR);
            assert_eq!(def, rusera_vm_exec::NO_EXPR);
        }
        other => panic!("expected Site::Input MOUSEKEY, got {other:?}"),
    }
}

#[test]
fn inputmousekey_with_timeout_arg_lowers_to_dynamic_time() {
    // W27-L4：可选 `time`（ms）降级为 Site::Input.time 表达式，由 exec h_wait_input
    // 求值后构造 WaitSpec::TimedWaitKey；超时整组写 RESULT:0..5=4,0,0,0,0,0。
    let prog = a3_program(
        vec![a3_no_fields(
            0,
            Some(Arg {
                tag: 2,
                is_const: false,
                konst: None,
                body: ArgBody::One(0),
            }),
        )],
        vec!["INPUTMOUSEKEY"],
        vec![a3_int(1000)],
    );
    let flat = lower_program(&prog, &[], None, None).expect("timeout arg lowers");
    match flat.site(0) {
        Site::Input { kind, time, .. } => {
            assert_eq!(kind, rusera_vm_exec::INPUT_KIND_MOUSEKEY);
            assert_ne!(time, rusera_vm_exec::NO_EXPR, "time expr must be lowered");
        }
        other => panic!("expected Site::Input MOUSEKEY, got {other:?}"),
    }
}

// ---- A2：系统变量（TALENT/CFLAG/RAND/FLAG/TCVAR/CALLNAME…）接入 ----

/// 合成程序：`FLAG[i] = 42`（语句池 ASSIGNMENT）+ `_EVAL_INT FLAG[i]` → 临时槽 0
/// + `_PRINTV 槽0, 换行` + `_RET NONE`。`index` 为下标记号字面量。
fn a2_flag_program(index: i64, value: i64) -> Program<'static> {
    let nodes = vec![
        a3_int(index),
        ExprNode::VarRef {
            name: "FLAG".into(),
            sub_key: None,
            operand_type: 0,
            is_no_arg: false,
            is_const: false,
            indices: vec![0],
            line: -1,
            col: -1,
        },
        a3_int(value),
    ];
    let stmt = Stmt {
        tag: 4,
        line: 0,
        raw: 0,
        code: 0,
        body: StmtBody::Assign { dest: 1, op: 0 },
        arg: Some(Arg {
            tag: 36,
            is_const: false,
            konst: None,
            body: ArgBody::Set {
                dest: 1,
                term: 2,
                add_const: 0,
            },
        }),
    };
    Program {
        version: 1,
        strings: Vec::new(),
        constants: Vec::new(),
        exprs: Some(rusera_vm_ir::program::ExprPool {
            strings: Vec::new(),
            nodes: vec![
                a3_int(index),
                ExprNode::VarRef {
                    name: "FLAG".into(),
                    sub_key: None,
                    operand_type: 0,
                    is_no_arg: false,
                    is_const: false,
                    indices: vec![0],
                    line: -1,
                    col: -1,
                },
            ],
            roots: vec![1],
        }),
        stmts: Some(StmtPool {
            strings: vec!["ASSIGNMENT".into()],
            nodes,
            stmts: vec![stmt],
        }),
        functions: vec![FuncInfo {
            name: Cow::Borrowed("MAIN"),
            entry_pc: 0,
            arity: 0,
            slot_count: 1,
            labels: Vec::new(),
            param_names: Vec::new(),
        }],
        entry_function: 0,
        global_slots: 0,
        code: vec![
            Inst::new(29, 0, 0, -1),  // 语句池 #0（FLAG[i] = 42）
            Inst::new(27, 0, 0, -1),  // _EVAL_INT root 0 → 临时槽 0
            Inst::new(24, 0, 1, -1),  // _PRINTV 槽 0，换行
            Inst::new(23, -1, 0, -1), // _RET NONE
        ].into(),
        lines: None,
        call_args: Vec::new(),
    }
}

#[test]
fn a2_system_variable_write_and_read_roundtrip() {
    // 锚：`FLAG` 在 `rusera-vm-store` 的 `named_system_defs()`（PSEUDO/命名系统变量表，
    // 非手抄）；读路径 `VariableStore.kt` / C# `VariableEvaluator.cs`。
    let prog = a2_flag_program(5, 42);
    let flat = lower_program(&prog, &[], None, None).expect("system var FLAG lowers");
    match flat.site(0) {
        Site::Assign { dst, .. } => assert!(
            matches!(dst, VarRef::SysInt(_)),
            "dst should be SysInt, got {dst:?}"
        ),
        other => panic!("expected Assign, got {other:?}"),
    }
    let mut exec = run_a3_flat(flat);
    let out = exec.call_function("MAIN", 1000, 0).expect("MAIN returns");
    assert!(matches!(out.kind, YieldKind::Returned { .. }));
    let rows: Vec<(rusera_vm_exec::PrintKind, String)> = exec
        .console_delta(0)
        .chunks
        .into_iter()
        .map(|c| (c.kind, c.text.to_string()))
        .collect();
    assert_eq!(
        rows,
        vec![
            (rusera_vm_exec::PrintKind::Text, "42".to_string()),
            (rusera_vm_exec::PrintKind::Newline, String::new()),
        ]
    );
}

#[test]
fn a2_system_variable_dynamic_index_expression_is_lowered() {
    // 下标不是字面量：`FLAG: LOCAL:0 + 1` 的下标表达式应被降为表达式池节点
    // （旧路径 `static_flat_index` 会报 "variable index is not an integer literal"）。
    let mut prog = a2_flag_program(0, 7);
    // 把语句里 VarRef 的下标节点 0 换成 Binary(LOCAL:0 + 1)：
    // 追加节点 3 = LOCAL:0（局部静态下标引用），4 = Bin(LT, ...)? 简化用
    // Binary("PLUS", LOCAL:0, 1) —— 运行期 LOCAL:0 恒 0，故下标 = 1。
    let nodes = &mut prog.stmts.as_mut().unwrap().nodes;
    nodes.push(ExprNode::VarRef {
        name: "LOCAL".into(),
        sub_key: None,
        operand_type: 0,
        is_no_arg: false,
        is_const: false,
        indices: vec![],
        line: -1,
        col: -1,
    });
    nodes.push(a3_int(1));
    let local_idx = nodes.len() as u32 - 2;
    nodes.push(ExprNode::Binary {
        op: "PLUS".into(),
        left: local_idx,
        right: local_idx + 1,
        operand_type: 0,
        line: -1,
        col: -1,
    });
    let bin_idx = nodes.len() as u32 - 1;
    if let ExprNode::VarRef { indices, .. } = &mut nodes[1] {
        indices[0] = bin_idx;
    }
    // 表达式池读取同样用 FLAG[LOCAL+1]（局部槽 0 = 0，故下标 1）。
    let mut exprs = vec![
        ExprNode::VarRef {
            name: "LOCAL".into(),
            sub_key: None,
            operand_type: 0,
            is_no_arg: false,
            is_const: false,
            indices: vec![],
            line: -1,
            col: -1,
        },
        a3_int(1),
    ];
    exprs.push(ExprNode::Binary {
        op: "PLUS".into(),
        left: 0,
        right: 1,
        operand_type: 0,
        line: -1,
        col: -1,
    });
    exprs.push(ExprNode::VarRef {
        name: "FLAG".into(),
        sub_key: None,
        operand_type: 0,
        is_no_arg: false,
        is_const: false,
        indices: vec![2],
        line: -1,
        col: -1,
    });
    prog.exprs = Some(rusera_vm_ir::program::ExprPool {
        strings: Vec::new(),
        nodes: exprs,
        roots: vec![3],
    });
    prog.code[1] = Inst::new(27, 0, 0, -1);
    let flat = lower_program(&prog, &[], None, None).expect("dynamic index lowers");
    assert!(matches!(
        flat.site(0),
        Site::Assign {
            dst: VarRef::SysInt(_),
            ..
        }
    ));
    let mut exec = run_a3_flat(flat);
    let out = exec.call_function("MAIN", 1000, 0).expect("MAIN returns");
    assert!(matches!(out.kind, YieldKind::Returned { .. }));
    let text: String = exec
        .console_delta(0)
        .chunks
        .into_iter()
        .map(|c| c.text.to_string())
        .collect();
    assert_eq!(text, "7", "write FLAG[1]=7 then read FLAG[0+1]");
}

#[test]
fn a2_system_variable_str_assign_uses_string_constant() {
    // CALLNAME 是 Str 系统变量：ASSIGNMENT 常量分支必须按字符串取（is_str_dst 含 SysStr）。
    let nodes = vec![
        a3_int(0),
        ExprNode::VarRef {
            name: "CALLNAME".into(),
            sub_key: None,
            operand_type: 1,
            is_no_arg: false,
            is_const: false,
            indices: vec![0],
            line: -1,
            col: -1,
        },
        a3_int(0),
    ];
    let stmt = Stmt {
        tag: 4,
        line: 0,
        raw: 0,
        code: 0,
        body: StmtBody::Assign { dest: 1, op: 0 },
        arg: Some(Arg {
            tag: 36,
            is_const: true,
            konst: Some((1, 0)),
            body: ArgBody::Set {
                dest: 1,
                term: 2,
                add_const: 0,
            },
        }),
    };
    let prog = Program {
        version: 1,
        strings: Vec::new(),
        constants: Vec::new(),
        exprs: None,
        stmts: Some(StmtPool {
            strings: vec!["ASSIGNMENT".into(), "alice".into()],
            nodes,
            stmts: vec![stmt],
        }),
        functions: vec![FuncInfo {
            name: Cow::Borrowed("MAIN"),
            entry_pc: 0,
            arity: 0,
            slot_count: 0,
            labels: Vec::new(),
            param_names: Vec::new(),
        }],
        entry_function: 0,
        global_slots: 0,
        code: vec![Inst::new(29, 0, 0, -1), Inst::new(23, -1, 0, -1)].into(),
        lines: None,
        call_args: Vec::new(),
    };
    let flat = lower_program(&prog, &[], None, None).expect("CALLNAME str assign lowers");
    match flat.site(0) {
        Site::Assign { dst, expr } => {
            assert!(
                matches!(dst, VarRef::SysStr(_)),
                "dst should be SysStr, got {dst:?}"
            );
            assert_eq!(flat.expr(expr).kind, rusera_vm_exec::EXPR_STR);
        }
        other => panic!("expected Assign, got {other:?}"),
    }
}

#[test]
fn a2_unknown_variable_still_reports_unsupported() {
    let mut prog = a2_flag_program(0, 1);
    if let ExprNode::VarRef { name, .. } = &mut prog.stmts.as_mut().unwrap().nodes[1] {
        *name = "NOT_A_SYSTEM_VAR_XYZ".into();
    }
    let err = lower_program(&prog, &[], None, None).expect_err("unknown var must be unsupported");
    match err {
        AdapterError::Unsupported { what, .. } => {
            assert!(what.contains("cannot be resolved"), "got: {what}");
        }
        other => panic!("expected Unsupported, got {other:?}"),
    }
}

// ================= A3 全局存档 lowering 定向单测 =================

fn a3_void_no_fields(code: u32) -> Stmt {
    a3_no_fields(
        code,
        Some(Arg {
            tag: 1,
            is_const: false,
            konst: None,
            body: ArgBody::Void,
        }),
    )
}

#[test]
fn a3_loadglobal_and_saveglobal_lower_to_sites() {
    // 锚：C# FunctionIdentifier.cs:1801-1834（SAVEGLOBAL / LOADGLOBAL，VOID 参数）；
    // Kotlin StatementExecutor.kt:1315-1321 / :4029-4035。
    let prog = a3_program(
        vec![a3_void_no_fields(0), a3_void_no_fields(1)],
        vec!["LOADGLOBAL", "SAVEGLOBAL"],
        Vec::new(),
    );
    let flat = lower_program(&prog, &[], None, None).expect("LOADGLOBAL/SAVEGLOBAL lower");
    match flat.site(0) {
        Site::LoadGlobal { dst } => assert_eq!(dst, VarRef::GlobalInt(0)),
        other => panic!("expected LoadGlobal, got {other:?}"),
    }
    assert!(matches!(flat.site(1), Site::SaveGlobal));
}

#[test]
fn a3_loadglobal_without_hook_runs_through() {
    // 无宿主 [None]：LOADGLOBAL 落 RESULT[0]=0、不抛错（C# VariableEvaluator.cs:2513-2589）。
    let prog = a3_program(vec![a3_void_no_fields(0)], vec!["LOADGLOBAL"], Vec::new());
    let flat = lower_program(&prog, &[], None, None).expect("lower");
    let mut exec = run_a3_flat(flat);
    let out = exec
        .call_function("MAIN", 1000, 0)
        .expect("LOADGLOBAL without hook returns");
    assert!(matches!(out.kind, YieldKind::Returned { .. }));
    assert!(exec.latched_error().is_none());
}

#[test]
fn a3_saveglobal_without_hook_reports_code_error_text() {
    // 无宿主 [None]：SAVEGLOBAL 抛 CodeEE(ErrorSavingGlobalData)（Lang.cs:1502）。
    let prog = a3_program(vec![a3_void_no_fields(0)], vec!["SAVEGLOBAL"], Vec::new());
    let flat = lower_program(&prog, &[], None, None).expect("lower");
    let mut exec = run_a3_flat(flat);
    let out = exec.call_function("MAIN", 1000, 0);
    match out {
        Err(rusera_vm_exec::CallError::Erb(ErbError::Code { message, .. })) => {
            assert_eq!(message.to_string(), rusera_vm_exec::SAVE_GLOBAL_ERROR_TEXT);
        }
        other => panic!("expected CodeEE, got {other:?}"),
    }
}

// ================= A3 METHOD 语句 lowering 定向单测 =================

fn a3_method_stmt(term: u32) -> Stmt {
    Stmt {
        tag: 9,
        line: 0,
        raw: 0,
        code: 0,
        body: StmtBody::One(1),
        arg: Some(Arg {
            tag: 9,
            is_const: false,
            konst: None,
            body: ArgBody::One(term),
        }),
    }
}

#[test]
fn a3_method_int_lowers_to_result_assign_and_runs() {
    // 锚：Kotlin StatementExecutor.kt:886-888（INT → RESULT[0]）；C# FunctionIdentifier.cs:584-604。
    let prog = Program {
        version: 1,
        strings: Vec::new(),
        constants: Vec::new(),
        exprs: Some(rusera_vm_ir::program::ExprPool {
            strings: Vec::new(),
            nodes: vec![ExprNode::VarRef {
                name: "RESULT".into(),
                sub_key: None,
                operand_type: 0,
                is_no_arg: false,
                is_const: false,
                indices: Vec::new(),
                line: -1,
                col: -1,
            }],
            roots: vec![0],
        }),
        stmts: Some(StmtPool {
            strings: vec!["METHOD".into(), "CLEARMEMORY".into()],
            nodes: vec![a3_int(42)],
            stmts: vec![a3_method_stmt(0)],
        }),
        functions: vec![FuncInfo {
            name: Cow::Borrowed("MAIN"),
            entry_pc: 0,
            arity: 0,
            slot_count: 1,
            labels: Vec::new(),
            param_names: Vec::new(),
        }],
        entry_function: 0,
        global_slots: 0,
        code: vec![
            Inst::new(29, 0, 0, -1),  // 语句池 #0（METHOD 42）
            Inst::new(27, 0, 0, -1),  // _EVAL_INT root 0（RESULT）→ 临时槽 0
            Inst::new(24, 0, 1, -1),  // _PRINTV 槽 0，换行
            Inst::new(23, -1, 0, -1), // _RET NONE
        ].into(),
        lines: None,
        call_args: Vec::new(),
    };
    let flat = lower_program(&prog, &[], None, None).expect("METHOD INT lowers");
    match flat.site(0) {
        Site::Assign { dst, .. } => assert_eq!(dst, VarRef::GlobalInt(0)),
        other => panic!("expected Assign, got {other:?}"),
    }
    let mut exec = run_a3_flat(flat);
    let out = exec.call_function("MAIN", 1000, 0).expect("MAIN returns");
    assert!(matches!(out.kind, YieldKind::Returned { .. }));
    let rows: Vec<(rusera_vm_exec::PrintKind, String)> = exec
        .console_delta(0)
        .chunks
        .into_iter()
        .map(|c| (c.kind, c.text.to_string()))
        .collect();
    assert_eq!(
        rows,
        vec![
            (rusera_vm_exec::PrintKind::Text, "42".to_string()),
            (rusera_vm_exec::PrintKind::Newline, String::new()),
        ]
    );
}

#[test]
fn a3_method_str_lowers_to_results_zero_assign() {
    // 锚：Kotlin StatementExecutor.kt:894-896（STR → RESULTS[0]）。
    let prog = a3_program(
        vec![a3_method_stmt(0)],
        vec!["METHOD", "CLEARMEMORY"],
        vec![ExprNode::StrLiteral {
            value: "ok".into(),
            line: -1,
            col: -1,
        }],
    );
    let flat = lower_program(&prog, &[], None, None).expect("METHOD STR lowers");
    let rec = match flat.site(0) {
        Site::Assign {
            dst: VarRef::SysStr(rec),
            expr,
        } => {
            assert_eq!(flat.expr(expr).kind, rusera_vm_exec::EXPR_STR);
            rec
        }
        other => panic!("expected Assign to SysStr, got {other:?}"),
    };
    let ce = flat.call_expr(rec);
    let name = String::from_utf16_lossy(flat.string(ce.name));
    assert_eq!(name, "RESULTS");
    assert_eq!(ce.arg_len, 1);
    let ix = flat.call_arg(ce.arg_start);
    let ix_rec = flat.expr(ix);
    assert_eq!(ix_rec.kind, rusera_vm_exec::EXPR_INT);
    assert_eq!(flat.expr_const(ix_rec.a), 0);
}

#[test]
fn a3_method_float_result_reports_unsupported() {
    // 4.981 fork：FLOAT → RESULTF（StatementExecutor.kt:891-893）；本适配层无 RESULTF 槽。
    let prog = a3_program(
        vec![a3_method_stmt(0)],
        vec!["METHOD", "CLEARMEMORY"],
        vec![ExprNode::FloatLiteral {
            bits: 0,
            line: -1,
            col: -1,
        }],
    );
    let err = lower_program(&prog, &[], None, None).expect_err("METHOD FLOAT must be unsupported");
    match err {
        AdapterError::Unsupported { what, .. } => {
            assert!(what.contains("RESULTF"), "got: {what}");
        }
        other => panic!("expected Unsupported, got {other:?}"),
    }
}

#[test]
fn a3_method_none_term_is_noop() {
    // 空项（term == NONE）：不写 RESULT、不报错（StatementExecutor.kt:884-885）。
    let prog = a3_program(
        vec![a3_method_stmt(u32::MAX)],
        vec!["METHOD", "CLEARMEMORY"],
        Vec::new(),
    );
    let flat = lower_program(&prog, &[], None, None).expect("METHOD NONE lowers");
    assert!(matches!(flat.site(0), Site::None));
    let mut exec = run_a3_flat(flat);
    let out = exec.call_function("MAIN", 1000, 0).expect("MAIN returns");
    assert!(matches!(out.kind, YieldKind::Returned { .. }));
}

// ================= A3 STOPBGM / STOPSOUND lowering 定向单测 =================

#[test]
fn a3_stopbgm_and_stopsound_lower_to_void_sites_and_run() {
    // 锚：C# FunctionIdentifier.cs:2654-2676（STOPSOUND，VOID 参数）、:2706-2718（STOPBGM，
    // VOID 参数）；Kotlin StatementExecutor.kt:1221-1229 / :3937-3945。
    let prog = a3_program(
        vec![a3_void_no_fields(0), a3_void_no_fields(1)],
        vec!["STOPBGM", "STOPSOUND"],
        Vec::new(),
    );
    let flat = lower_program(&prog, &[], None, None).expect("STOPBGM/STOPSOUND lower");
    assert!(matches!(flat.site(0), Site::StopBgm));
    assert!(matches!(flat.site(1), Site::StopSound));
    assert_eq!(flat.op(0), OP_STOP_BGM);
    assert_eq!(flat.op(1), OP_STOP_SOUND);
    // 无宿主 = Kotlin 缺省 NoopSoundSink 等价行为：执行通过。
    let mut exec = run_a3_flat(flat);
    let out = exec
        .call_function("MAIN", 1000, 0)
        .expect("STOPBGM/STOPSOUND without host return");
    assert!(matches!(out.kind, YieldKind::Returned { .. }));
    assert!(exec.latched_error().is_none());
}

#[test]
fn a3_stopbgm_non_void_argument_is_unsupported() {
    // 参数形状必须为 VOID（erbc ArgBody::Void），其它形状显式报 Unsupported（不是静默忽略）。
    let prog = a3_program(
        vec![a3_no_fields(
            0,
            Some(Arg {
                tag: 1,
                is_const: false,
                konst: None,
                body: ArgBody::One(0),
            }),
        )],
        vec!["STOPBGM"],
        Vec::new(),
    );
    let err = lower_program(&prog, &[], None, None).expect_err("non-void STOPBGM");
    match err {
        AdapterError::Unsupported { what, .. } => {
            assert!(what.contains("STOPBGM argument shape"), "got: {what}");
        }
        other => panic!("expected Unsupported, got {other:?}"),
    }
}

#[test]
fn function_ends_match_quadratic_reference_including_duplicates_and_unsorted_entries() {
    let entries = vec![7, 0, 3, 7, 11, 0];
    let code_len = 12;
    let naive: Vec<u32> = entries
        .iter()
        .map(|&ep| {
            entries
                .iter()
                .copied()
                .filter(|&e| e > ep)
                .min()
                .unwrap_or(code_len)
        })
        .collect();
    assert_eq!(
        compute_function_ends(&entries, code_len),
        vec![11, 3, 7, 11, 12, 3]
    );
    assert_eq!(compute_function_ends(&entries, code_len), naive);
    assert_eq!(compute_function_ends(&[12, 12], code_len), vec![12, 12]);
    assert_eq!(compute_function_ends(&[], code_len), Vec::<u32>::new());
}

#[test]
fn deferred_gap_binary_search_matches_linear_first_match() {
    let gaps = vec![
        DeferredGap::new(10, 1, "first"),
        DeferredGap::new(20, 3, "second"),
        DeferredGap::new(21, 3, "duplicate stmt"),
        DeferredGap::new(30, 7, "last"),
    ];
    for stmt in 0..=8u32 {
        let expected = gaps
            .iter()
            .find(|g| g.stmt == stmt)
            .map(|g| (g.pc, g.what.as_str()));
        assert_eq!(deferred_gap_info(&gaps, stmt), expected, "stmt {stmt}");
    }
    assert_eq!(deferred_gap_info(&gaps, 3), Some((20, "second")));
    assert_eq!(deferred_gap_info(&[], 0), None);
}

fn function_names_program(names: &[&'static str]) -> Program<'static> {
    let mut prog = program_with_private_ref("NONE", 0);
    prog.functions = names
        .iter()
        .map(|name| FuncInfo {
            name: Cow::Borrowed(name),
            entry_pc: 0,
            arity: 0,
            slot_count: 0,
            labels: Vec::new(),
            param_names: Vec::new(),
        })
        .collect();
    prog
}

fn legacy_function_lookup(prog: &Program<'_>, meta: &BootMeta, query: &str) -> Option<usize> {
    meta.functions
        .iter()
        .find_map(|m| {
            if &*m.key != query && &*m.name != query {
                return None;
            }
            let idx = m.index as usize;
            if idx < prog.functions.len()
                && (prog.functions[idx].name == &*m.name || prog.functions[idx].name == &*m.key)
            {
                Some(idx)
            } else {
                prog.functions
                    .iter()
                    .position(|f| f.name == &*m.name || f.name == &*m.key)
            }
        })
        .or_else(|| prog.functions.iter().position(|f| f.name == query))
}

#[test]
fn indexed_function_lookup_matches_linear_reference_with_duplicates_and_bad_indices() {
    let prog = function_names_program(&["A", "B", "A", "C", "X"]);
    let fmeta = |index: u32, key: &str, name: &str| rusera_vm_ir::meta::FunctionMeta {
        index,
        key: key.into(),
        name: name.into(),
        ..Default::default()
    };
    let meta = BootMeta {
        functions: vec![
            fmeta(0, "K0", "Z"),
            fmeta(2, "K0", "A"),
            fmeta(1, "K2", "Z"),
            fmeta(99, "K1", "B"),
            fmeta(4, "KX", "X"),
            fmeta(1, "KX2", "C"),
            fmeta(4, "K4B", "X"),
        ],
        ..BootMeta::default()
    };
    let lookup = FunctionLookup::new(&prog, &meta);
    let queries = [
        "A", "B", "C", "X", "Z", "K0", "K1", "K2", "KX", "KX2", "K4B", "NOPE",
    ];
    for query in queries {
        assert_eq!(
            lookup.resolve(&prog, query),
            legacy_function_lookup(&prog, &meta, query),
            "query {query}"
        );
    }
    assert_eq!(
        lookup.resolve(&prog, "K0"),
        Some(2),
        "first matching meta entry may fall through"
    );
    assert_eq!(
        lookup.resolve(&prog, "K1"),
        Some(1),
        "out-of-range index falls back by name"
    );
    assert_eq!(lookup.resolve(&prog, "NOPE"), None);
    assert_eq!(
        lookup.meta_function_by_index(4).map(|fm| &*fm.key),
        Some("KX"),
        "duplicate index keeps the first meta entry"
    );
    assert_eq!(lookup.meta_function_by_index(3), None);
}

#[test]
fn w20_l2_labeled_function_name_matches_base_meta_by_def_index() {
    // W20-L2 B7：`EVENTEND#6241` 这类带 `#label` 后缀的 prog 名与基名 meta `EVENTEND`
    // 经 `key#def_index` 后缀直映；带标签查询本身按 prog 名精确命中。
    let prog = function_names_program(&["EVENTEND#6241", "EVENTEND"]);
    let fmeta =
        |index: u32, key: &str, name: &str, def_index: u32| rusera_vm_ir::meta::FunctionMeta {
            index,
            key: key.into(),
            name: name.into(),
            def_index,
            ..Default::default()
        };
    let meta = BootMeta {
        functions: vec![fmeta(0, "EVENTEND", "EVENTEND", 6241)],
        ..BootMeta::default()
    };
    let lookup = FunctionLookup::new(&prog, &meta);
    assert_eq!(
        lookup.resolve(&prog, "EVENTEND"),
        Some(0),
        "基名经后缀直映到标签函数"
    );
    assert_eq!(
        lookup.resolve(&prog, "EVENTEND#6241"),
        Some(0),
        "带标签查询精确命中"
    );

    let prog_base = function_names_program(&["EVENTEND"]);
    let lookup_base = FunctionLookup::new(&prog_base, &meta);
    assert_eq!(
        lookup_base.resolve(&prog_base, "EVENTEND"),
        Some(0),
        "无标签基名直映"
    );
}

#[test]
fn w21_l5_body_ref_scalar_lowers_to_unbound_ref() {
    // [W21-L5] 函数体内 `#DIM REF X`（标量 dims=[0]、无调用实参，K73 形态）按 C#
    // VariableToken.cs:3635-3656 裁决为未绑定 ReferenceToken：不分配帧槽，lower 发射
    // `VarRef::UnboundRef`（exec 读写即 EmptyRefVar）；formal REF 形参仍走 W19 ref_aliases。
    let prog = program_with_private_ref("飞头的名字", 0);
    let meta = BootMeta {
        private_dims: vec![private_dim(
            "飞头的名字",
            PrivateDimSpec {
                is_private: true,
                is_ref: true,
                dims: Some(vec![0]),
                ..PrivateDimSpec::default()
            },
        )],
        ..BootMeta::default()
    };
    let flat = lower_program(&prog, &[], None, Some(&meta)).expect("body REF scalar lowers");
    let func = flat.func(0);
    assert_eq!(
        func.local_int, 2,
        "unbound body REF allocates no frame slot (slot_count 2)"
    );
    match flat.site(0) {
        Site::Assign { dst, .. } => assert_eq!(dst, VarRef::UnboundRef),
        other => panic!("expected UnboundRef assign, got {other:?}"),
    }
}

#[test]
fn w20_l2_private_float_lowers_to_frame_local_float() {
    // W20-L2 B5：函数体内私有 `#DIMF`（4.981 第三型）落 exec 帧独立 FLOAT 桶：
    // runtime 侧表 `func_local_float` 记槽数，赋值目标降为 `VarRef::LocalFloat(0)`。
    let prog = program_with_private_ref("倍率", 0);
    let meta = BootMeta {
        private_dims: vec![private_dim(
            "倍率",
            PrivateDimSpec {
                is_private: true,
                is_float: true,
                dims: Some(vec![1]),
                ..PrivateDimSpec::default()
            },
        )],
        ..BootMeta::default()
    };
    let flat = lower_program(&prog, &[], None, Some(&meta)).expect("private FLOAT lowers");
    assert_eq!(
        flat.func_local_float(0),
        1,
        "私有 FLOAT 占 1 个帧 float 槽（镜像侧表）"
    );
    match flat.site(0) {
        Site::Assign { dst, .. } => assert_eq!(dst, VarRef::LocalFloat(0)),
        other => panic!("expected LocalFloat assign, got {other:?}"),
    }
}

#[test]
fn static_private_real_starts_after_user_real_reservation_on_eager_and_lazy() {
    let prog = program_with_private_ref("静态浮点", 0);
    let meta = BootMeta {
        private_dims: vec![private_dim(
            "静态浮点",
            PrivateDimSpec {
                is_private: true,
                is_float: true,
                is_static: true,
                dims: Some(vec![1]),
                ..PrivateDimSpec::default()
            },
        )],
        ..BootMeta::default()
    };
    let globals = GlobalPlan::default().with_real_slots(2);
    let flat = lower_program_inner(&prog, &[], None, Some(&meta), false, Some(globals))
        .expect("eager static REAL")
        .0;
    match flat.site(0) {
        Site::Assign { dst, .. } => assert_eq!(
            dst,
            VarRef::GlobalReal(2),
            "静态私有 REAL 必须从用户保留 REAL 槽之后开始，不得覆盖 [0,2)"
        ),
        other => panic!("expected GlobalReal assign, got {other:?}"),
    }
    assert_eq!(
        flat.global_real_count(),
        3,
        "用户保留 2 + 静态私有 1 = 进程 REAL 桶总数"
    );

    let reused = GlobalPlan::default().with_real_slots(2);
    let lazy = AdaptedImage::assemble_lazy(
        prog.into_owned(),
        Vec::new(),
        None,
        Some(&meta),
        ImageCheckReport::default(),
        0,
        0,
        1,
        Some(reused),
    )
    .expect("lazy static REAL");
    assert_eq!(lazy.global_real_count(), 3);
    assert!((0..FlatStmtSource::stmt_count(&lazy)).any(|i| matches!(
        FlatStmtSource::site(&lazy, i),
        Site::Assign {
            dst: VarRef::GlobalReal(2),
            ..
        }
    )));
}

#[test]
fn private_bindings_uppercase_once_and_reject_case_only_duplicates() {
    let prog = program_with_private_ref("FLAGS", 0);
    let meta = BootMeta {
        private_dims: vec![
            private_dim("Flags", int_spec()),
            private_dim("flags", int_spec()),
        ],
        ..BootMeta::default()
    };
    let err = lower_program(&prog, &[], None, Some(&meta))
        .expect_err("case-only duplicate private declaration must fail deterministically");
    match err {
        AdapterError::Unsupported { what, .. } => {
            assert!(what.contains("duplicate private variable"), "{what}");
        }
        other => panic!("expected Unsupported duplicate, got {other:?}"),
    }
}

#[test]
fn authoritative_owner_binds_same_name_siblings_independently_without_body_refs() {
    // L06-P3-7：两枚同名 EVENTEND 兄弟各自持有同名私有变量 SHARED。
    // Program 无 stmts/code（零体引用可扫）：归属只认 private-dim 的 ownerDefIndex。
    let prog = Program {
        version: 1,
        strings: Vec::new(),
        constants: Vec::new(),
        exprs: None,
        stmts: None,
        functions: vec![
            FuncInfo {
                name: Cow::Borrowed("EVENTEND#10"),
                entry_pc: 0,
                arity: 0,
                slot_count: 0,
                labels: Vec::new(),
                param_names: Vec::new(),
            },
            FuncInfo {
                name: Cow::Borrowed("EVENTEND#20"),
                entry_pc: 0,
                arity: 0,
                slot_count: 0,
                labels: Vec::new(),
                param_names: Vec::new(),
            },
        ],
        entry_function: 0,
        global_slots: 0,
        code: Vec::new().into(),
        lines: None,
        call_args: Vec::new(),
    };
    let fm = |index: u32, def_index: u32| rusera_vm_ir::meta::FunctionMeta {
        index,
        def_index,
        key: "EVENTEND".into(),
        name: "EVENTEND".into(),
        ..Default::default()
    };
    let owned = |name: &str, owner: u32| {
        let mut d = private_dim(name, int_spec());
        d.function_key = "EVENTEND".into();
        d.owner_def_index = Some(owner);
        d
    };
    let mut meta = BootMeta {
        functions: vec![fm(0, 10), fm(1, 20)],
        private_dims: vec![owned("SHARED", 10), owned("SHARED", 20)],
        ..BootMeta::default()
    };
    let lookup = FunctionLookup::new(&prog, &meta);
    let (plan, owners) =
        super::build_private_plan(&prog, &meta, &lookup, 0, 0, 0, 0, None).expect("权威 owner 可归属");
    assert_eq!(owners, vec![0, 1]);
    assert!(plan.by_func[0]["SHARED"].unsupported.is_none());
    assert!(plan.by_func[1]["SHARED"].unsupported.is_none());
    assert!(plan.by_func[0]["SHARED"].slot.is_some());
    assert!(plan.by_func[1]["SHARED"].slot.is_some());
    assert_eq!(plan.dyn_int, vec![1, 1], "两个兄弟各自分配独立动态帧槽");

    // 同一权威 owner 下仅大小写不同仍确定性拒（Unsupported duplicate）。
    meta.private_dims = vec![owned("Shared", 20), owned("SHARED", 20)];
    let lookup = FunctionLookup::new(&prog, &meta);
    let (dup_plan, _) = super::build_private_plan(&prog, &meta, &lookup, 0, 0, 0, 0, None)
        .expect("规划器保留占位并标 unsupported，由 lower 消费时拒绝");
    let what = dup_plan.by_func[1]["SHARED"]
        .unsupported
        .as_deref()
        .expect("同 owner 大小写重复必须标 unsupported");
    assert!(what.contains("duplicate private variable"), "{what}");
    assert!(what.contains("EVENTEND#20"), "{what}");

    // 新元数据带 owner 但找不到对应 def_index：fail-closed，不回退旧猜测。
    meta.private_dims = vec![owned("ORPHAN", 999)];
    let lookup = FunctionLookup::new(&prog, &meta);
    let err = super::build_private_plan(&prog, &meta, &lookup, 0, 0, 0, 0, None)
        .expect_err("悬空 ownerDefIndex 必须报错");
    match err {
        AdapterError::Invalid { what, .. } => {
            assert!(what.contains("ownerDefIndex=999"), "{what}");
            assert!(what.contains("不在 functions 中"), "{what}");
        }
        other => panic!("expected Invalid dangling owner, got {other:?}"),
    }
}

#[test]
fn summarize_func_params_reports_missing_image_function_metadata() {
    let prog = program_with_private_ref("X", 0);
    let empty_plan = PrivatePlan {
        by_func: vec![HashMap::new(); prog.functions.len()],
        dyn_int: vec![0; prog.functions.len()],
        dyn_str: vec![0; prog.functions.len()],
        static_int: 0,
        static_str: 0,
        static_real_base: 0,
        static_real_count: 0,
    };
    let mut builder = ProgramBuilder::new();
    let err = summarize_func_params(
        &prog,
        Some(&[]),
        None,
        None,
        &empty_plan,
        None,
        &mut builder,
    )
    .expect_err("missing image FuncMeta must not silently become zero parameters");
    assert!(err.to_string().contains("metadata missing"), "{err}");
}

#[test]
fn w20_l2_system_localf_write_lowers_to_frame_local_float() {
    // W20-L2 B5：系统局部 FLOAT 数组 `LOCALF`（erbc `LOCALF,-1`）写目标降为帧 LocalFloat；
    // 与私有 #DIMF 共用桶时 runtime 按私有 FLOAT 计数偏移隔离（此处无私有 FLOAT，偏移 0）。
    let prog = program_with_private_ref("LOCALF", 0);
    let flat = lower_program(&prog, &[], None, None).expect("LOCALF system write lowers");
    match flat.site(0) {
        Site::Assign { dst, .. } => assert_eq!(dst, VarRef::LocalFloat(0)),
        other => panic!("expected LocalFloat assign, got {other:?}"),
    }
}

// ── W7-LAZY：按函数懒降级 ────────────────────────────────────────────────

fn adapted_lazy_from_program(prog: &Program<'_>, sites: &[program::CallSite<'_>]) -> AdaptedImage {
    // 测试夹具走 clone→owned（非性能路径）；生产装载走 `from_image` 的零深拷贝 into_owned。
    let owned = prog.clone().into_owned();
    // 测试夹具显式注入 sites（可能与 prog.call_args 不同），转 owned 供 boot 持有。
    let owned_sites: Vec<program::CallSite<'static>> =
        sites.iter().map(|s| s.to_owned_deep()).collect();
    AdaptedImage::assemble_lazy(
        owned,
        owned_sites,
        None,
        None,
        ImageCheckReport::default(),
        0,
        0,
        1,
        None,
    )
    .expect("lazy boot")
}

fn lazy_console_rows<S: FlatStmtSource>(kernel: &mut KernelExec<S>) -> Vec<String> {
    kernel
        .console_delta(0)
        .chunks
        .into_iter()
        .map(|c| format!("{:?}:{}", c.kind, c.text))
        .collect()
}

#[test]
fn lazy_boot_defers_non_entry_function_until_called() {
    // 锚：docs/agent/RECON-W6-LAZY.md（boot 只做轻量元数据，首次进入某函数才 lower 该函数）。
    let prog = call_flags_program(0x1000_0000);
    let sites = call_flags_sites();
    let mut adapted = adapted_lazy_from_program(&prog, &sites);
    assert!(adapted.is_lazy(), "assemble_lazy 走懒路径");
    let stats = adapted.lazy_stats().expect("lazy stats");
    assert_eq!(stats.lowered_functions, 1, "boot 只预降入口 MAIN");
    assert_eq!(stats.failed_functions, 0);
    let timing_before = adapted.lazy_timing_stats().expect("独立计时快照");
    assert_eq!(
        FlatStmtSource::func(&adapted, 1).entry,
        0,
        "GREET 在调用前不占语句窗口"
    );
    let boot_stmt_count = adapted.flat().stmt_count();
    adapted.ensure_function(1).expect("GREET 首次调用触发降级");
    let after = adapted.lazy_stats().unwrap();
    assert_eq!(after.lowered_functions, 2);
    let timing_after = adapted.lazy_timing_stats().expect("独立计时快照");
    assert!(
        timing_after.total_lower_ns >= timing_before.total_lower_ns,
        "独立计时只随成功降级单调累积，不进入 LazyStats 语义计数"
    );
    let greet = FlatStmtSource::func(&adapted, 1);
    assert!(greet.end > greet.entry, "GREET 语句窗口已发布");
    assert_eq!(greet.entry, boot_stmt_count, "append-only：追加在表尾");
    assert!(adapted.flat().stmt_count() > boot_stmt_count);
    let grown = adapted.flat().stmt_count();
    adapted.ensure_function(1).expect("重复 ensure 幂等");
    assert_eq!(adapted.flat().stmt_count(), grown, "重复 ensure 不重复追加");
    assert_eq!(adapted.lazy_stats().unwrap().lowered_functions, 2);
    let err = adapted
        .ensure_function(99)
        .expect_err("越界 fn_id 不 panic");
    assert!(err.what.contains("out of range"), "{}", err.what);
}

#[test]
fn lazy_execution_matches_eager_for_call_fixture() {
    // 锚：既有 A1 `_CALL` 夹具（MAIN 调 GREET）在 eager 与懒降级下同结果。
    for flags in [0x1000_0000u32, 0x0800_0000u32, 0x1800_0000u32] {
        let prog = call_flags_program(flags);
        let sites = call_flags_sites();
        let eager_flat = lower_program(&prog, &sites, None, None)
            .unwrap_or_else(|e| panic!("flags 0x{flags:08x} eager lower: {e:?}"));
        let mut eager = KernelExec::new(eager_flat, ExecConfig::default());
        let e_out = eager
            .call_function("MAIN", 1000, 0)
            .expect("eager MAIN returns");
        let eager_rows = lazy_console_rows(&mut eager);

        let adapted = adapted_lazy_from_program(&prog, &sites);
        assert_eq!(adapted.lazy_stats().unwrap().lowered_functions, 1);
        let mut lazy = KernelExec::new(adapted, ExecConfig::default());
        let l_out = lazy
            .call_function("MAIN", 1000, 0)
            .expect("lazy MAIN returns");
        assert!(lazy.image().is_lazy());
        assert_eq!(
            lazy.image().lazy_stats().unwrap().lowered_functions,
            2,
            "调用 GREET 时按需降级"
        );
        assert_eq!(
            lazy_console_rows(&mut lazy),
            eager_rows,
            "flags 0x{flags:08x} 控制台一致"
        );
        assert_eq!(
            format!("{:?}", l_out.kind),
            format!("{:?}", e_out.kind),
            "flags 0x{flags:08x} 返回形态一致"
        );
    }
}

#[test]
fn w22_l3_lazy_boot_accepts_owned_program_by_value() {
    // W22-L3：生产装载路径 `from_image → Program::into_owned → assemble_lazy(Program<'static>)`
    // 按值 move（删除旧 `own_program` 对整份 Program 的深拷贝）。本用例直走该形态（不经测试
    // 夹具的 `clone().into_owned()`），断言懒 boot 与首次降级语义不退化。
    let prog = call_flags_program(0x1000_0000);
    let sites = call_flags_sites();
    let owned = prog.into_owned();
    let mut adapted = AdaptedImage::assemble_lazy(
        owned,
        sites,
        None,
        None,
        ImageCheckReport::default(),
        0,
        0,
        1,
        None,
    )
    .expect("lazy boot");
    assert!(adapted.is_lazy(), "assemble_lazy 走懒路径");
    assert_eq!(
        adapted.lazy_stats().expect("lazy stats").lowered_functions,
        1
    );
    adapted.ensure_function(1).expect("GREET 首次调用触发降级");
    assert_eq!(adapted.lazy_stats().unwrap().lowered_functions, 2);
}

/// MAIN 正常；GREET（pc2..4）含一条跳出本函数体（target pc5 == code_len、> end_pc 4）的
/// `_JUMP`，懒降级必须 fail-closed；TAIL（pc4）仍可独立降级。
fn lazy_failing_callee_program() -> Program<'static> {
    Program {
        version: 1,
        strings: vec![],
        constants: vec![5],
        exprs: None,
        stmts: None,
        functions: vec![
            FuncInfo {
                name: Cow::Borrowed("MAIN"),
                entry_pc: 0,
                arity: 0,
                slot_count: 2,
                labels: Vec::new(),
                param_names: Vec::new(),
            },
            FuncInfo {
                name: Cow::Borrowed("GREET"),
                entry_pc: 2,
                arity: 0,
                slot_count: 2,
                labels: Vec::new(),
                param_names: Vec::new(),
            },
            FuncInfo {
                name: Cow::Borrowed("TAIL"),
                entry_pc: 4,
                arity: 0,
                slot_count: 0,
                labels: Vec::new(),
                param_names: Vec::new(),
            },
        ],
        entry_function: 0,
        global_slots: 0,
        code: vec![
            Inst::new(2, 0, 0, -1),
            Inst::new(23, -1, 0, 0),
            Inst::new(19, 2, 0, -1),
            Inst::new(23, -1, 0, 0),
            Inst::new(23, -1, 0, 0),
        ].into(),
        lines: None,
        call_args: Vec::new(),
    }
}

#[test]
fn lazy_failed_function_caches_error_rolls_back_and_others_still_lower() {
    // 锚：docs/agent/RECON-W6-LAZY.md「lazy Invalid 变首调失败」+ flat append-only 契约。
    let prog = lazy_failing_callee_program();
    let mut adapted = adapted_lazy_from_program(&prog, &[]);
    let before_stmts = adapted.flat().stmt_count();
    let first = adapted
        .ensure_function(1)
        .expect_err("跳出函数体的 JUMP fail-closed");
    assert_eq!(first.erbc_pc, 2, "报错 pc = 越界 JUMP 所在 erbc pc");
    assert!(first.what.contains("escapes function"), "{}", first.what);
    assert_eq!(
        adapted.flat().stmt_count(),
        before_stmts,
        "失败回滚不污染 StmtIdx 空间"
    );
    let stats = adapted.lazy_stats().unwrap();
    assert_eq!(stats.failed_functions, 1);
    assert_eq!(stats.lowered_functions, 1);
    assert_eq!(FlatStmtSource::func(&adapted, 1).entry, 0);
    assert_eq!(FlatStmtSource::func(&adapted, 1).end, 0);
    let second = adapted
        .ensure_function(1)
        .expect_err("失败缓存重放同一错误");
    assert_eq!(second.erbc_pc, 2);
    assert!(second.what.contains("previously failed"), "{}", second.what);
    assert_eq!(adapted.flat().stmt_count(), before_stmts, "重放不再追加");
    assert_eq!(adapted.lazy_stats().unwrap().failed_functions, 1);
    adapted.ensure_function(2).expect("其它函数仍可懒降级");
    assert_eq!(adapted.lazy_stats().unwrap().lowered_functions, 2);
    let tail = FlatStmtSource::func(&adapted, 2);
    assert!(tail.end > tail.entry);
}

/// W9-REF 合成程序：MAIN 先写 `X[0]=10`，以具名变量实参调 `CALLEE(X)`，
/// 再把 `X[0]` 经 `_EVAL_INT` 放进临时槽 1 并返回；CALLEE 的 `R` 是
/// `#DIM REF R[4]` 动态局部 REF 形参，体内写 `R[0]=42`，返回 0。
fn ref_call_program() -> Program<'static> {
    let var = |name: &'static str, idx: u32| ExprNode::VarRef {
        name: name.into(),
        sub_key: None,
        operand_type: 0,
        is_no_arg: false,
        is_const: false,
        indices: vec![idx],
        line: -1,
        col: -1,
    };
    let nodes = vec![
        a3_int(0),   // 0：下标
        var("X", 0), // 1：MAIN 的 X
        a3_int(10),  // 2：字面量 10
        var("R", 0), // 3：CALLEE 的 REF 形参 R
        a3_int(42),  // 4：字面量 42
    ];
    let assign = |dest: u32, term: u32| Stmt {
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
    };
    Program {
        version: 1,
        strings: Vec::new(),
        constants: Vec::new(),
        exprs: Some(rusera_vm_ir::program::ExprPool {
            strings: Vec::new(),
            nodes: vec![a3_int(0), var("X", 0)],
            roots: vec![1],
        }),
        stmts: Some(StmtPool {
            strings: vec!["ASSIGNMENT".into()],
            nodes,
            stmts: vec![assign(1, 2), assign(3, 4)],
        }),
        functions: vec![
            FuncInfo {
                name: Cow::Borrowed("MAIN"),
                entry_pc: 0,
                arity: 0,
                slot_count: 2,
                labels: Vec::new(),
                param_names: Vec::new(),
            },
            FuncInfo {
                name: Cow::Borrowed("CALLEE"),
                entry_pc: 4,
                arity: 1,
                slot_count: 1,
                labels: Vec::new(),
                param_names: vec![Cow::Borrowed("R")],
            },
        ],
        entry_function: 0,
        global_slots: 0,
        code: vec![
            Inst::new(29, 0, 0, -1),  // MAIN stmt0：X[0]=10
            Inst::new(22, 1, 1, 0),   // MAIN _CALL callee=1 argc=1 dst=临时槽0
            Inst::new(27, 0, 1, -1),  // MAIN _EVAL_INT root0(X[0]) → 临时槽1
            Inst::new(23, 1, 0, -1),  // MAIN _RET 临时槽1
            Inst::new(29, 1, 0, -1),  // CALLEE stmt1：R[0]=42
            Inst::new(23, -1, 0, -1), // CALLEE _RET NONE
        ].into(),
        lines: None,
        call_args: Vec::new(),
    }
}

#[test]
fn ref_formal_function_lowers_without_sentinel_and_writes_through_on_exec() {
    // 锚：C# 4.981 Process.CalledFunction.cs:7-100/210-290（REFARRAY 整数组 Transport、
    // 具名变量实参必须为变量）；Kotlin ProcessRuntime.kt bindCallArgs/bindRef/resolveRefSource。
    let prog = ref_call_program();
    let meta = BootMeta {
        private_dims: vec![
            PrivateDim {
                function_key: "MAIN".into(),
                name: "X".into(),
                owner_def_index: None,
                spec: PrivateDimSpec {
                    is_private: true,
                    dims: Some(vec![4]),
                    ..PrivateDimSpec::default()
                },
            },
            PrivateDim {
                function_key: "CALLEE".into(),
                name: "R".into(),
                owner_def_index: None,
                spec: PrivateDimSpec {
                    is_private: true,
                    is_ref: true,
                    dims: Some(vec![4]),
                    ..PrivateDimSpec::default()
                },
            },
        ],
        ..BootMeta::default()
    };
    let sites = vec![CallSite {
        pc: 1,
        args: vec![CallArg {
            position: 0,
            bucket: 0,
            is_str: false,
            present: true,
            is_float: false,
            name: Some(Cow::Borrowed("X")),
        }],
    }];
    let flat = lower_program(&prog, &sites, None, Some(&meta))
        .expect("含 REF 形参的函数应能降级（不再被 unsupported 哨兵整体拒绝）");
    // 形参表：CALLEE 0 号形参 is_ref，目标为动态局部槽（帧内别名描述槽）。
    let params = rusera_vm_exec::FlatStmtSource::func_params(&flat, 1).to_vec();
    assert_eq!(params.len(), 1, "CALLEE 一个形参");
    assert!(params[0].is_ref, "CALLEE 0 号形参应为 REF");
    assert!(
        matches!(
            params[0].target,
            rusera_vm_exec::ParamTarget::Var(VarRef::LocalInt(_))
        ),
        "REF 形参绑定目标应是动态局部槽，实际 {:?}",
        params[0].target
    );
    // _CALL 实参位：发射 EXPR_REF_ARG，a = 字符串池 id（实参变量名 "X"）。
    let (callee, spec_start) = match flat.site(1) {
        Site::CallTyped {
            callee,
            spec_start,
            spec_len,
            ..
        } => {
            assert_eq!(spec_len, 1);
            (callee, spec_start)
        }
        other => panic!("expected CallTyped, got {other:?}"),
    };
    assert_eq!(callee, 1);
    let spec = rusera_vm_exec::FlatStmtSource::call_arg_spec(&flat, spec_start);
    assert!(spec.present);
    let rec = rusera_vm_exec::FlatStmtSource::expr(&flat, spec.expr);
    assert_eq!(
        rec.kind,
        rusera_vm_exec::EXPR_REF_ARG,
        "REF 实参位应发射命名变量引用表达式"
    );
    assert_eq!(String::from_utf16_lossy(flat.string(rec.a)), "X");

    // 跑：CALLEE 经 REF 写 R[0]=42 穿透回 MAIN.X[0]，MAIN 返回 X[0]==42。
    let mut exec = KernelExec::new(flat, ExecConfig::default());
    let out = exec
        .call_function("MAIN", 1000, 0)
        .expect("REF 降级后应可执行");
    match out.kind {
        YieldKind::Returned {
            has_value: true,
            int,
            ..
        } => assert_eq!(int, 42, "REF 写穿透应使 MAIN.X[0]=42"),
        other => panic!("expected Returned(42), got {other:?}"),
    }
    assert_eq!(exec.stats().calls, 2, "MAIN + CALLEE");
    assert_eq!(exec.stats().returns, 2);
}

/// W9-REF 第二阶段：`_CALL` 普通值形参的实参是裸变量名（`CallArg.name` 非空，
/// Kotlin `ErbProgramCompiler.kt:2088` 对任意 `VarRef` 实参都记 name）——按值语义
/// 由 bucket 温度槽求值，name 只服务 REF 绑定；`is_float` 置位则模拟 4.981
/// ConvertArg 的「浮点实参 → 非浮点形参」类型错误（Kotlin `floatArgTypeError`）。
fn named_value_call_program() -> Program<'static> {
    let var = |name: &'static str, idx: u32| ExprNode::VarRef {
        name: name.into(),
        sub_key: None,
        operand_type: 0,
        is_no_arg: false,
        is_const: false,
        indices: vec![idx],
        line: -1,
        col: -1,
    };
    let nodes = vec![
        a3_int(0),   // 0
        var("X", 0), // 1：MAIN.X
        a3_int(10),  // 2
        a3_int(42),  // 3
        var("P", 0), // 4：CALLEE 的普通值形参（非 REF）私有数组
    ];
    let assign = |dest: u32, term: u32| Stmt {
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
    };
    Program {
        version: 1,
        strings: Vec::new(),
        constants: Vec::new(),
        exprs: Some(rusera_vm_ir::program::ExprPool {
            strings: Vec::new(),
            nodes: vec![a3_int(0), var("X", 0)],
            roots: vec![1],
        }),
        stmts: Some(StmtPool {
            strings: vec!["ASSIGNMENT".into()],
            nodes,
            stmts: vec![assign(1, 2), assign(4, 3)],
        }),
        functions: vec![
            FuncInfo {
                name: Cow::Borrowed("MAIN"),
                entry_pc: 0,
                arity: 0,
                slot_count: 3,
                labels: Vec::new(),
                param_names: Vec::new(),
            },
            FuncInfo {
                name: Cow::Borrowed("CALLEE"),
                entry_pc: 5,
                arity: 1,
                slot_count: 1,
                labels: Vec::new(),
                param_names: vec![Cow::Borrowed("P")],
            },
        ],
        entry_function: 0,
        global_slots: 0,
        code: vec![
            Inst::new(29, 0, 0, -1),  // MAIN stmt0：X[0]=10
            Inst::new(27, 0, 0, -1),  // temp0 = X[0]（实参 bucket 0 槽）
            Inst::new(22, 1, 1, 2),   // _CALL callee=1 argc=1 dst=temp2
            Inst::new(27, 0, 1, -1),  // temp1 = X[0]（调用后）
            Inst::new(23, 1, 0, -1),  // _RET temp1
            Inst::new(29, 1, 0, -1),  // CALLEE stmt1：P[0]=42（只写自己的值形参）
            Inst::new(23, -1, 0, -1), // CALLEE _RET NONE
        ].into(),
        lines: None,
        call_args: Vec::new(),
    }
}

fn named_value_call_meta() -> BootMeta {
    BootMeta {
        private_dims: vec![
            PrivateDim {
                function_key: "MAIN".into(),
                name: "X".into(),
                owner_def_index: None,
                spec: PrivateDimSpec {
                    is_private: true,
                    dims: Some(vec![4]),
                    ..PrivateDimSpec::default()
                },
            },
            PrivateDim {
                function_key: "CALLEE".into(),
                name: "P".into(),
                owner_def_index: None,
                spec: PrivateDimSpec {
                    is_private: true,
                    dims: Some(vec![4]),
                    ..PrivateDimSpec::default()
                },
            },
        ],
        ..BootMeta::default()
    }
}

#[test]
fn non_ref_bare_variable_arg_ignores_name_and_passes_by_value() {
    // 锚：Kotlin ErbProgramCompiler.kt:2084-2091（name 只记录裸 VarRef 实参名）、
    // ProcessRuntime.kt:3830-3850（值形参只看 a.isStr/bucket，不看 a.name）；
    // C# 4.981 Process.CalledFunction.cs:210-290 ConvertArg 值形参按值传入。
    let prog = named_value_call_program();
    let meta = named_value_call_meta();
    let sites = vec![CallSite {
        pc: 2,
        args: vec![CallArg {
            position: 0,
            bucket: 0,
            is_str: false,
            present: true,
            is_float: false,
            name: Some(Cow::Borrowed("X")),
        }],
    }];
    let flat = lower_program(&prog, &sites, None, Some(&meta))
        .expect("裸变量名实参不应再被 float/named 哨兵拒绝");
    // 普通值形参 is_ref=false；实参位是普通 bucket 槽表达式（不是 EXPR_REF_ARG）。
    let params = rusera_vm_exec::FlatStmtSource::func_params(&flat, 1).to_vec();
    assert_eq!(params.len(), 1);
    assert!(!params[0].is_ref, "P 是普通值形参");
    let spec_start = match flat.site(2) {
        Site::CallTyped { spec_start, .. } => spec_start,
        other => panic!("expected CallTyped, got {other:?}"),
    };
    let spec = rusera_vm_exec::FlatStmtSource::call_arg_spec(&flat, spec_start);
    let rec = rusera_vm_exec::FlatStmtSource::expr(&flat, spec.expr);
    assert_ne!(
        rec.kind,
        rusera_vm_exec::EXPR_REF_ARG,
        "值形参不应走 REF 名字表达式"
    );
    assert_ne!(
        rec.kind,
        rusera_vm_exec::EXPR_ARG_ERROR,
        "非浮点实参不应落类型错误"
    );

    let mut exec = KernelExec::new(flat, ExecConfig::default());
    let out = exec
        .call_function("MAIN", 1000, 0)
        .expect("按值调用应可执行");
    match out.kind {
        YieldKind::Returned {
            has_value: true,
            int,
            ..
        } => {
            assert_eq!(int, 10, "CALLEE 写 P[0]=42 不应影响按值传入的 MAIN.X[0]=10")
        }
        other => panic!("expected Returned(10), got {other:?}"),
    }
    assert_eq!(exec.stats().calls, 2);
}

#[test]
fn float_arg_to_int_formal_reports_convert_error_at_bind() {
    // 锚：C# 4.981 Process.CalledFunction.cs:174-198（CanNotConvertFloatToInt：浮点实参只
    // 能进 `#DIMF` 形参，否则装载期报错）；Kotlin ProcessRuntime.kt:3782/4407-4414
    // floatArgTypeError 文案（本侧在调用绑定期等价落点，与 Kotlin bindCallArgs 一致）。
    let prog = named_value_call_program();
    let meta = named_value_call_meta();
    let sites = vec![CallSite {
        pc: 2,
        args: vec![CallArg {
            position: 0,
            bucket: 0,
            is_str: false,
            present: true,
            is_float: true,
            name: Some(Cow::Borrowed("X")),
        }],
    }];
    let flat = lower_program(&prog, &sites, None, Some(&meta))
        .expect("浮点实参→整型形参应在绑定期报错而非降级期");
    let params = rusera_vm_exec::FlatStmtSource::func_params(&flat, 1).to_vec();
    assert!(!params[0].is_str, "P 是整型形参");
    let spec_start = match flat.site(2) {
        Site::CallTyped { spec_start, .. } => spec_start,
        other => panic!("expected CallTyped, got {other:?}"),
    };
    let spec = rusera_vm_exec::FlatStmtSource::call_arg_spec(&flat, spec_start);
    let rec = rusera_vm_exec::FlatStmtSource::expr(&flat, spec.expr);
    assert_eq!(rec.kind, rusera_vm_exec::EXPR_ARG_ERROR);
    assert_eq!(
        String::from_utf16_lossy(flat.string(rec.a)),
        "不能将\"@CALLEE\"的第1个参数从浮点型转换为整型"
    );
    let mut exec = KernelExec::new(flat, ExecConfig::default());
    let err = exec
        .call_function("MAIN", 1000, 0)
        .expect_err("浮点实参进整型形参应报错");
    let text = err.to_string();
    assert!(
        text.contains("不能将\"@CALLEE\"的第1个参数从浮点型转换为整型"),
        "{text}"
    );
}

#[test]
fn run_entry_reports_awaiting_input_instead_of_spinning() {
    let prog = a3_program(
        vec![a3_no_fields(
            0,
            Some(Arg {
                tag: 1,
                is_const: false,
                konst: None,
                body: ArgBody::Void,
            }),
        )],
        vec!["WAIT"],
        Vec::new(),
    );
    let adapted = AdaptedImage::from_program(prog).expect("WAIT program adapts");
    let mut kernel = KernelExec::new(adapted, ExecConfig::default());
    let err = run_entry(&mut kernel, "MAIN", 1_000_000, 1)
        .expect_err("entry suspended at WAIT must return, not spin");
    assert!(err.contains("awaiting Input"), "{err}");
    assert_eq!(kernel.awaiting(), Some(rusera_vm_exec::Awaiting::Input));
}

#[test]
fn run_entry_zero_budget_executes_no_statement() {
    let prog = a3_program(
        vec![a3_print_const(0, 1, true)],
        vec!["FORM_STR_NULLABLE", "hello"],
        Vec::new(),
    );
    let adapted = AdaptedImage::from_program(prog).expect("print program adapts");
    let mut kernel = KernelExec::new(adapted, ExecConfig::default());
    let seq_before = kernel.console_seq();
    let err = run_entry(&mut kernel, "MAIN", 0, 8).expect_err("zero budget must fail");
    assert!(err.contains("budget 0"), "{err}");
    assert_eq!(
        run_entry_typed(&mut kernel, "MAIN", 0, 8),
        Err(RunEntryError::BudgetExhausted { max_steps: 0 })
    );
    assert_eq!(
        kernel.console_seq(),
        seq_before,
        "zero budget must not print"
    );
    let (_, steps) = run_entry(&mut kernel, "MAIN", 100, 8).expect("positive budget runs");
    assert!(steps >= 1);
    assert!(kernel.console_seq() > seq_before);
}

#[test]
fn adapted_image_forwards_side_tables_instead_of_using_trait_defaults() {
    let mut builder = ProgramBuilder::new();
    builder.globals(8, 4);
    builder.set_global_const(vec![(1, 2, false), (3, 1, true)]);
    builder.add_func(FuncMeta {
        name: "MAIN".into(),
        entry: 0,
        end: 0,
        local_int: 4,
        local_str: 4,
        arg_int: 0,
        arg_str: 0,
        int_required: 0,
        str_required: 0,
        int_defaults: Vec::new(),
        str_defaults: Vec::new(),
    });
    builder.push_func_local_int_init(0, 2, 42);
    let sid = builder.push_string("seed");
    builder.push_func_local_str_init(0, 1, sid);
    let arg = builder.int_const(7);
    let args_start = builder.push_w21l4_args(&[arg]);
    let num_idx = builder.push_w21l4_num_dst(Some(VarRef::GlobalInt(4)));
    let inner = builder.finish().expect("side-table fixture image");
    let image = AdaptedImage {
        inner,
        entry_id: 0,
        entry_name: "MAIN".into(),
        mapped_bytes: 0,
        strings_bytes: 0,
        block_window_bytes: 0,
        block_blocks: 1,
        checks: ImageCheckReport::default(),
        deferred: Vec::new(),
        gap_classes: Vec::new(),
        var_dims_table: VarDimsTable::default(),
        private_init: PrivateInitTable::default(),
        local_windows: vec![4],
        lazy: None,
    };
    assert!(FlatStmtSource::global_const_slot(&image, 1, false));
    assert!(!FlatStmtSource::global_const_slot(&image, 1, true));
    assert_eq!(FlatStmtSource::func_local_int_init(&image), &[(0, 2, 42)]);
    assert_eq!(FlatStmtSource::func_local_str_init(&image), &[(0, 1, sid)]);
    assert_eq!(FlatStmtSource::w21l4_args(&image, args_start, 1), &[arg]);
    assert_eq!(
        FlatStmtSource::w21l4_num_dst(&image, num_idx),
        Some(VarRef::GlobalInt(4))
    );
}

#[test]
fn shared_planner_eager_and_lazy_requests_yield_identical_layout_snapshot() {
    // 同一夹具含静态 INT/STR 私有数组、默认初值与两份全局 #DIM：覆盖扫描、槽位、
    // 私有/全局 plan、维度/初值投影和名字索引。两路现在只可在 seed 传递方式上不同。
    let prog = reset_layout_program();
    let meta = reset_layout_meta();
    let eager_request = plan_lowering(&prog, Some(&meta), None, None, None).unwrap();
    // 生产 lazy 走显式 seed；其值必须与 eager 侧空 seed 现场规划完全一致。
    let lazy_request = plan_lowering(
        &prog,
        Some(&meta),
        Some(eager_request.global_plan.clone()),
        None,
        None,
    )
    .unwrap();

    assert_eq!(eager_request.tbase, lazy_request.tbase);
    assert_eq!(eager_request.result_slots, lazy_request.result_slots);
    assert_eq!(eager_request.count_base, lazy_request.count_base);
    assert_eq!(eager_request.count_slots, lazy_request.count_slots);
    assert_eq!(eager_request.code_len, lazy_request.code_len);
    assert_eq!(eager_request.entries, lazy_request.entries);
    assert_eq!(eager_request.ends, lazy_request.ends);
    assert_eq!(eager_request.pc_owner, lazy_request.pc_owner);
    assert_eq!(eager_request.private, lazy_request.private);
    assert_eq!(eager_request.dim_owners, lazy_request.dim_owners);
    assert_eq!(eager_request.global_plan, lazy_request.global_plan);
    assert_eq!(eager_request.var_dims, lazy_request.var_dims);
    assert_eq!(eager_request.private_init, lazy_request.private_init);
    assert_eq!(eager_request.global_int_base, lazy_request.global_int_base);
    assert_eq!(eager_request.global_str_base, lazy_request.global_str_base);
    assert_eq!(
        eager_request.global_total_int,
        lazy_request.global_total_int
    );
    assert_eq!(
        eager_request.global_total_str,
        lazy_request.global_total_str
    );
    assert_eq!(eager_request.sys_names, lazy_request.sys_names);
    assert_eq!(eager_request.func_by_upper, lazy_request.func_by_upper);
    assert_eq!(eager_request.epool.len(), lazy_request.epool.len());
    assert_eq!(eager_request.sarena.len(), lazy_request.sarena.len());
    for i in 0..prog.strings.len() {
        assert_eq!(eager_request.sstr.get(i), lazy_request.sstr.get(i));
    }
    assert!(eager_request.lookup.is_some());
    assert!(lazy_request.lookup.is_some());
    assert_eq!(
        eager_request.global_int_base,
        eager_request.result_slots + eager_request.count_slots + eager_request.private.static_int
    );
    assert_eq!(
        eager_request.global_total_int,
        eager_request.global_int_base + 1
    );
    assert_eq!(
        eager_request.global_total_str,
        eager_request.global_str_base + 1
    );
}

fn assert_same_flat_reads<A: FlatStmtSource + ?Sized, B: FlatStmtSource + ?Sized>(
    a: &mut A,
    b: &mut B,
) {
    assert_eq!(a.stmt_count(), b.stmt_count(), "stmt_count");
    assert_eq!(a.op(0), b.op(0), "op");
    assert_eq!(a.site(0), b.site(0), "site");
    assert_eq!(
        a.prepare_function(0),
        b.prepare_function(0),
        "prepare_function"
    );
    assert_eq!(a.is_lazy_image(), b.is_lazy_image(), "is_lazy_image");
    assert_eq!(a.expr_count(), b.expr_count(), "expr_count");
    assert_eq!(a.expr(0), b.expr(0), "expr");
    assert_eq!(a.expr_const(0), b.expr_const(0), "expr_const");
    assert_eq!(
        a.expr_const_count(),
        b.expr_const_count(),
        "expr_const_count"
    );
    assert_eq!(a.expr_str(0), b.expr_str(0), "expr_str");
    assert_eq!(a.expr_str_count(), b.expr_str_count(), "expr_str_count");
    assert_eq!(a.form_count(), b.form_count(), "form_count");
    assert_eq!(a.form(0), b.form(0), "form");
    assert_eq!(a.form_piece(0), b.form_piece(0), "form_piece");
    assert_eq!(a.expr_pool(0), b.expr_pool(0), "expr_pool");
    assert_eq!(
        a.form_piece_count(0),
        b.form_piece_count(0),
        "form_piece_count"
    );
    assert_eq!(a.string(0), b.string(0), "string");
    assert_eq!(a.string_count(), b.string_count(), "string_count");
    assert_eq!(
        a.form_expr_piece(0),
        b.form_expr_piece(0),
        "form_expr_piece"
    );
    assert_eq!(a.dyn_var(0), b.dyn_var(0), "dyn_var");
    assert_eq!(a.dyn_var_arg(0), b.dyn_var_arg(0), "dyn_var_arg");
    assert_eq!(a.dyn_var_dim(0), b.dyn_var_dim(0), "dyn_var_dim");
    assert_eq!(a.expr_var_ref(0, 0), b.expr_var_ref(0, 0), "expr_var_ref");
    assert_eq!(a.function_count(), b.function_count(), "function_count");
    assert_eq!(
        a.resolve_function("PROBE"),
        b.resolve_function("PROBE"),
        "resolve_function"
    );
    assert_eq!(a.func(0), b.func(0), "func");
    assert_eq!(
        a.func_local_float(0),
        b.func_local_float(0),
        "func_local_float"
    );
    assert_eq!(
        a.func_local_window(0),
        b.func_local_window(0),
        "func_local_window"
    );
    assert_eq!(a.for_rec_count(), b.for_rec_count(), "for_rec_count");
    assert_eq!(a.for_rec(0), b.for_rec(0), "for_rec");
    assert_eq!(
        a.switch_case_count(),
        b.switch_case_count(),
        "switch_case_count"
    );
    assert_eq!(a.switch_case(0), b.switch_case(0), "switch_case");
    assert_eq!(a.call_expr_count(), b.call_expr_count(), "call_expr_count");
    assert_eq!(a.call_expr(0), b.call_expr(0), "call_expr");
    assert_eq!(a.call_arg_count(), b.call_arg_count(), "call_arg_count");
    assert_eq!(a.call_arg(0), b.call_arg(0), "call_arg");
    assert_eq!(a.func_params(0), b.func_params(0), "func_params");
    assert_eq!(
        a.call_arg_spec_count(),
        b.call_arg_spec_count(),
        "call_arg_spec_count"
    );
    assert_eq!(a.call_arg_spec(0), b.call_arg_spec(0), "call_arg_spec");
    assert_eq!(
        a.func_param_defaults(0),
        b.func_param_defaults(0),
        "func_param_defaults"
    );
    assert_eq!(a.global_counts(), b.global_counts(), "global_counts");
    assert_eq!(a.global_int_init(), b.global_int_init(), "global_int_init");
    assert_eq!(a.global_str_init(), b.global_str_init(), "global_str_init");
    assert_eq!(
        a.global_real_count(),
        b.global_real_count(),
        "global_real_count"
    );
    assert_eq!(
        a.global_real_init(),
        b.global_real_init(),
        "global_real_init"
    );
    assert_eq!(a.set_array_rec(0), b.set_array_rec(0), "set_array_rec");
    assert_eq!(a.set_array_val(0), b.set_array_val(0), "set_array_val");
    assert_eq!(a.varset_rec(0), b.varset_rec(0), "varset_rec");
    assert_eq!(a.split_rec(0), b.split_rec(0), "split_rec");
    assert_eq!(a.w21l4_args(0, 1), b.w21l4_args(0, 1), "w21l4_args");
    assert_eq!(a.w21l4_num_dst(0), b.w21l4_num_dst(0), "w21l4_num_dst");
    assert_eq!(
        a.savevar_name_count(),
        b.savevar_name_count(),
        "savevar_name_count"
    );
    assert_eq!(a.savevar_name(0), b.savevar_name(0), "savevar_name");
    assert_eq!(a.wait_spec(0), b.wait_spec(0), "wait_spec");
    assert_eq!(a.data_section(0), b.data_section(0), "data_section");
    assert_eq!(
        a.func_local_int_init(),
        b.func_local_int_init(),
        "func_local_int_init"
    );
    assert_eq!(
        a.func_local_str_init(),
        b.func_local_str_init(),
        "func_local_str_init"
    );
    assert_eq!(
        a.global_static_int_reset_slots(),
        b.global_static_int_reset_slots(),
        "global_static_int_reset_slots"
    );
    assert_eq!(
        a.global_static_int_reset_defaults(),
        b.global_static_int_reset_defaults(),
        "global_static_int_reset_defaults"
    );
    assert_eq!(
        a.global_static_str_reset_slots(),
        b.global_static_str_reset_slots(),
        "global_static_str_reset_slots"
    );
    assert_eq!(
        a.global_static_str_reset_defaults(),
        b.global_static_str_reset_defaults(),
        "global_static_str_reset_defaults"
    );
    assert_eq!(
        a.global_const_slot(0, false),
        b.global_const_slot(0, false),
        "global_const_slot"
    );
    assert_eq!(a.var_dims("PROBE", 0), b.var_dims("PROBE", 0), "var_dims");
    assert_eq!(
        a.private_int_init(0),
        b.private_int_init(0),
        "private_int_init"
    );
    assert_eq!(
        a.private_str_init(0),
        b.private_str_init(0),
        "private_str_init"
    );
    assert_eq!(
        a.private_const_locals(0),
        b.private_const_locals(0),
        "private_const_locals"
    );
    assert_eq!(
        a.named_user_var("PROBE", 0),
        b.named_user_var("PROBE", 0),
        "named_user_var"
    );
    assert_eq!(
        a.var_meta_at(0, VarRef::GlobalInt(0)),
        b.var_meta_at(0, VarRef::GlobalInt(0)),
        "var_meta_at"
    );
    assert_eq!(
        a.var_name_at(0, VarRef::GlobalInt(0)),
        b.var_name_at(0, VarRef::GlobalInt(0)),
        "var_name_at"
    );
    assert_eq!(
        a.getvar_result_slots(),
        b.getvar_result_slots(),
        "getvar_result_slots"
    );
    assert_eq!(
        a.getvar_count_base(),
        b.getvar_count_base(),
        "getvar_count_base"
    );
    assert_eq!(
        a.getvar_count_slots(),
        b.getvar_count_slots(),
        "getvar_count_slots"
    );
    assert_eq!(
        a.keyword_var("PROBE", 0),
        b.keyword_var("PROBE", 0),
        "keyword_var"
    );
    assert_eq!(
        a.keyword_var_decls(),
        b.keyword_var_decls(),
        "keyword_var_decls"
    );
    assert_eq!(
        a.w21_l5_unbound_ref_name(0, 0),
        b.w21_l5_unbound_ref_name(0, 0),
        "w21_l5_unbound_ref_name"
    );
    assert_eq!(
        a.stmt_source_line(0),
        b.stmt_source_line(0),
        "stmt_source_line"
    );
    assert_eq!(a.gap_info(0), b.gap_info(0), "gap_info");
    assert_eq!(a.gap_class(0), b.gap_class(0), "gap_class");
    assert_eq!(a.mapped_bytes(), b.mapped_bytes(), "mapped_bytes");
    assert_eq!(a.strings_bytes(), b.strings_bytes(), "strings_bytes");
    assert_eq!(
        a.block_window_bytes(),
        b.block_window_bytes(),
        "block_window_bytes"
    );
    assert_eq!(a.block_blocks(), b.block_blocks(), "block_blocks");
    assert_eq!(a.stmt_erbc_pc(0), b.stmt_erbc_pc(0), "stmt_erbc_pc");
}

#[test]
fn adapted_image_delegate_matches_all_83_reads() {
    let prog = reset_layout_program();
    let mut adapted = adapted_lazy_from_program(&prog, &[]);
    // 给带索引读法的最小夹具补齐安全下标，使 83 个接口全部可实际调用对拍。
    adapted.inner.expr_consts = vec![19];
    adapted.inner.expr_str_ids = vec![3];
    adapted.inner.forms = vec![rusera_vm_exec::Form {
        template_str: 0,
        piece_start: 0,
        piece_len: 1,
    }];
    adapted.inner.pieces = vec![rusera_vm_exec::FormPiece::Placeholder];
    adapted.inner.expr_pool = vec![vec![0]];
    adapted.inner.strings = vec![vec![65]];
    adapted.inner.call_exprs = vec![rusera_vm_exec::CallExprRec::default()];
    adapted.inner.call_args = vec![0];
    adapted.inner.for_recs = vec![rusera_vm_exec::ForRec {
        var: None,
        start: 0,
        end: 0,
        step: NO_EXPR,
        body: 0,
        next_pc: 0,
    }];
    adapted.inner.switch_cases = vec![rusera_vm_exec::SwitchCase {
        kind: 0,
        a: 1,
        b: 2,
        target: 0,
    }];
    adapted.inner.func_params = vec![vec![ParamSlot {
        target: ParamTarget::ArgInt(0),
        is_str: false,
        is_ref: false,
        ref_scalar: false,
    }]];
    adapted.inner.func_param_defaults = vec![vec![Some(ParamDefault::Int(9))]];
    adapted.inner.call_arg_specs = vec![CallArgSpec {
        expr: 0,
        present: true,
    }];
    adapted.inner.form_expr_pieces = vec![rusera_vm_exec::FormExprPiece {
        kind: 1,
        align_left: false,
        expr: 0,
        width: NO_EXPR,
        truthy: NO_EXPR,
        falsy: NO_EXPR,
    }];
    adapted.inner.dyn_vars = vec![rusera_vm_exec::DynVarRec {
        base_kind: 1,
        base_slot: 0,
        args_start: 0,
        args_len: 1,
        dims_start: 0,
        dims_len: 0,
    }];
    adapted.inner.dyn_var_args = vec![0];
    adapted.inner.dyn_var_dims = vec![2];
    let mut delegated = rusera_vm_exec::FlatSourceDelegate(adapted.clone());
    assert_same_flat_reads(&mut adapted, &mut delegated);
    assert_eq!(adapted.stmt_count(), delegated.stmt_count());
}
