//! L05-P4-5: eager `ProgramBuilder` transaction regressions.

use std::borrow::Cow;

use rusera_vm_exec::{
    FlatStmtSource, FormExprPiece, FuncMeta, ProgramBuilder, Site, VarRef, NO_EXPR, OP_ASSIGN,
    OP_GAP, OP_NOP, OP_RETURN,
};
use rusera_vm_ir::program::{
    Arg, ArgBody, ExprNode, FormPart, FuncInfo, Inst, Program, Stmt, StmtBody, StmtPool,
};

use crate::builder_tx::with_program_builder_tx;
use crate::{lower_program_inner, AdapterError, PendingSite};

fn node_var(name: &str, is_str: bool, idx_node: u32) -> ExprNode {
    ExprNode::VarRef {
        name: name.into(),
        sub_key: None,
        operand_type: u8::from(is_str),
        is_no_arg: false,
        is_const: false,
        indices: vec![idx_node],
        line: 1,
        col: 1,
    }
}

fn int_lit(value: i64) -> ExprNode {
    ExprNode::IntLiteral {
        value,
        line: 1,
        col: 1,
    }
}

fn set_array_stmt(op: u32, dest: u32, exprs: Vec<u32>) -> Stmt {
    Stmt {
        tag: 4,
        // Synthetic raw IR has no source position; keep the gap sentinel's
        // derived source-line metadata identical to the immediate-fail baseline.
        line: -1,
        raw: 0,
        code: op,
        body: StmtBody::Assign { dest, op },
        arg: Some(Arg {
            tag: 37,
            is_const: false,
            konst: None,
            body: ArgBody::SetArray {
                dest,
                exprs,
                ints: None,
                strs: None,
            },
        }),
    }
}

fn marker(stmt: i32) -> Inst {
    Inst::new(29, stmt, 0, -1)
}

/// Three statement records:
///   stmt0: `LOCAL:0 = [1, 2]` (successful before the failure)
///   stmt1: `LOCALS:0 '= [FormString("ghost-form"), <omitted>]` (Unsupported
///          only after the form, pieces, string, expr and set-array value were
///          appended to the builder)
///   stmt2: `LOCAL:1 = [7, 8]` (successful after the failure)
fn transaction_program(code: [Inst; 3]) -> Program<'static> {
    let nodes = vec![
        node_var("LOCAL", false, 1), // 0: successful destination
        int_lit(0),                  // 1
        int_lit(1),                  // 2
        int_lit(2),                  // 3
        node_var("LOCALS", true, 5), // 4: failing destination
        int_lit(0),                  // 5
        ExprNode::FormString {
            parts: vec![FormPart::Text("ghost-form".into())],
            line: 1,
            col: 1,
        }, // 6
        node_var("LOCAL", false, 8), // 7: success-after destination
        int_lit(1),                  // 8
        int_lit(7),                  // 9
        int_lit(8),                  // 10
    ];
    let stmts = vec![
        set_array_stmt(0, 0, vec![2, 3]),
        set_array_stmt(1, 4, vec![6, u32::MAX]),
        set_array_stmt(0, 7, vec![9, 10]),
    ];
    Program {
        version: 1,
        strings: Vec::new(),
        constants: Vec::new(),
        exprs: None,
        stmts: Some(StmtPool {
            strings: vec!["ASSIGNMENT".into(), "ASSIGNMENT_STR".into()],
            nodes,
            stmts,
        }),
        functions: vec![FuncInfo {
            name: Cow::Borrowed("MAIN"),
            entry_pc: 0,
            arity: 0,
            slot_count: 4,
            labels: Vec::new(),
            param_names: Vec::new(),
        }],
        entry_function: 0,
        global_slots: 0,
        code: code.to_vec().into(),
        lines: None,
        call_args: Vec::new(),
    }
}

fn failing_program() -> Program<'static> {
    transaction_program([marker(0), marker(1), marker(2)])
}

/// Same PCs and metadata, but pc1 is a marker for an unknown command that
/// fails immediately without appending anything. It still carries the same
/// `Some(-1)` source-line metadata as the controlled failing statement, so
/// the resulting FlatImage is the exact clean OP_GAP baseline.
fn clean_gap_baseline_program() -> Program<'static> {
    let mut p = transaction_program([marker(0), marker(3), marker(2)]);
    let pool = p.stmts.as_mut().expect("synthetic stmt pool");
    pool.strings.push("GHOST_TX_IMMEDIATE_FAIL".into());
    pool.stmts.push(Stmt {
        tag: 1,
        line: -1,
        raw: 0,
        code: 2,
        body: StmtBody::NoFields,
        arg: None,
    });
    p
}

fn normal_success_program() -> Program<'static> {
    // The pool still contains the unused failing statement record; no code pc
    // references it. Only the two successful set-array statements lower.
    let mut p = transaction_program([marker(0), Inst::new(0, 0, 0, 0), marker(2)]);
    // Neutralize the unused middle pc as NOP (lowered, not a gap).
    p.code[1] = Inst::new(0, 0, 0, -1);
    p
}

fn eager(
    prog: &Program<'_>,
    deferred: bool,
) -> Result<(rusera_vm_exec::FlatImage, Vec<crate::DeferredGap>), AdapterError> {
    lower_program_inner(prog, &[], None, None, deferred, None)
        .map(|(flat, gaps, _dims, _init, _windows)| (flat, gaps))
}

fn count_set_array_vals(flat: &rusera_vm_exec::FlatImage) -> u32 {
    let mut n = 0;
    while FlatStmtSource::set_array_val(flat, n).is_some() {
        n += 1;
    }
    n
}

#[test]
fn eager_deferred_failure_rolls_back_partial_lowering_to_clean_gap_baseline() {
    let failing = failing_program();
    let clean = clean_gap_baseline_program();

    let (flat, gaps) = eager(&failing, true).expect("Unsupported in deferred mode becomes OP_GAP");
    let (baseline, baseline_gaps) =
        eager(&clean, true).expect("clean unknown opcode gives baseline gap");
    assert_eq!(gaps.len(), 1, "only the controlled failing pc is recorded");
    assert_eq!(gaps[0].pc, 1);
    assert_eq!(gaps[0].stmt, 1, "pc0 contributes one op before the gap");
    assert!(
        gaps[0]
            .what
            .contains("SP_SET_ARRAY omitted string term not mapped"),
        "original Unsupported reason must survive rollback: {}",
        gaps[0].what
    );
    assert_eq!(baseline_gaps.len(), 1);
    assert_eq!(baseline_gaps[0].pc, 1);

    // Intended sequence: successful pc0, fail-closed gap for pc1, successful
    // pc2, final sentinel. No partial statement/op from the failed pc exists.
    assert_eq!(FlatStmtSource::stmt_count(&flat), 4);
    assert_eq!(FlatStmtSource::op(&flat, 0), OP_ASSIGN);
    assert_eq!(FlatStmtSource::op(&flat, 1), OP_GAP);
    assert_eq!(FlatStmtSource::op(&flat, 2), OP_ASSIGN);
    assert_eq!(FlatStmtSource::op(&flat, 3), OP_RETURN);
    assert!(matches!(
        FlatStmtSource::site(&flat, 0),
        Site::SetArray { rec: 0 }
    ));
    assert!(matches!(FlatStmtSource::site(&flat, 1), Site::None));
    assert!(matches!(
        FlatStmtSource::site(&flat, 2),
        Site::SetArray { rec: 1 }
    ));
    assert!(matches!(
        FlatStmtSource::site(&flat, 3),
        Site::Return { .. }
    ));

    // Only the two successful statements' expression/value allocations survive.
    assert_eq!(
        FlatStmtSource::expr_count(&flat),
        4,
        "2+2 int constants; no ghost form expr"
    );
    assert_eq!(
        FlatStmtSource::form_count(&flat),
        0,
        "ghost FormString rolled back"
    );
    assert_eq!(
        FlatStmtSource::string_count(&flat),
        0,
        "ghost text/string intern rolled back"
    );
    assert_eq!(
        count_set_array_vals(&flat),
        4,
        "2 values before + 2 after; no middle orphan"
    );
    let r0 = FlatStmtSource::set_array_rec(&flat, 0).unwrap();
    assert_eq!(
        (r0.dst, r0.val_start, r0.val_len),
        (VarRef::LocalInt(0), 0, 2)
    );
    let r1 = FlatStmtSource::set_array_rec(&flat, 1).unwrap();
    assert_eq!(
        (r1.dst, r1.val_start, r1.val_len),
        (VarRef::LocalInt(1), 2, 2),
        "second successful rec reuses indices immediately after first; no leaked val/rec"
    );
    assert_eq!(FlatStmtSource::set_array_val(&flat, 0), Some(0));
    assert_eq!(FlatStmtSource::set_array_val(&flat, 1), Some(1));
    assert_eq!(FlatStmtSource::set_array_val(&flat, 2), Some(2));
    assert_eq!(FlatStmtSource::set_array_val(&flat, 3), Some(3));

    assert_eq!(
        flat, baseline,
        "rollback output structurally equals immediate-fail baseline"
    );
}

#[test]
fn repeated_eager_failures_are_pure_and_normal_success_matches_baseline() {
    let failing = failing_program();
    let clean = clean_gap_baseline_program();
    let baseline_flat = eager(&clean, true).unwrap().0;
    // Two independent eager runs after failures: each fresh builder must yield
    // exactly the clean baseline structure (deterministic indices, no residue).
    for attempt in 0..3 {
        let (flat, gaps) = eager(&failing, true).expect("deferred failure");
        assert_eq!(gaps.len(), 1, "attempt {attempt}");
        assert_eq!(
            flat, baseline_flat,
            "attempt {attempt} differs from clean baseline"
        );
    }

    // Strict mode still returns the original error, unchanged and repeatable.
    for _ in 0..2 {
        match eager(&failing, false) {
            Err(AdapterError::Unsupported { pc, what }) => {
                assert_eq!(pc, 1);
                assert_eq!(what, "SP_SET_ARRAY omitted string term not mapped");
            }
            other => panic!("strict eager failure must be original Unsupported, got {other:?}"),
        }
    }

    // A normal successful program has a stable serialized artifact and exact
    // expected tables: pc0 rec, pc1 NOP, pc2 rec, sentinel; no gap.
    let normal = normal_success_program();
    let (first, gaps0) = eager(&normal, false).expect("normal program lowers");
    assert!(gaps0.is_empty());
    let (second, _) = eager(&normal, false).expect("normal program lowers again");
    assert_eq!(first, second);
    assert_eq!(first, second, "successful artifact structurally stable");
    assert_eq!(
        FlatStmtSource::stmt_count(&first),
        4,
        "successful assign + NOP + successful assign + sentinel"
    );
    assert_eq!(FlatStmtSource::op(&first, 0), OP_ASSIGN);
    assert_eq!(FlatStmtSource::op(&first, 1), OP_NOP);
    assert_eq!(FlatStmtSource::op(&first, 2), OP_ASSIGN);
    assert_eq!(FlatStmtSource::op(&first, 3), OP_RETURN);
    assert_eq!(FlatStmtSource::expr_count(&first), 4);
    assert_eq!(FlatStmtSource::form_count(&first), 0);
    assert_eq!(count_set_array_vals(&first), 4);
}

#[test]
fn builder_transaction_rolls_back_ops_pools_and_overwrites_exactly_once() {
    let mut b = ProgramBuilder::new();
    let z = b.int_const(0);
    b.add_stmt(OP_RETURN, Site::Return { expr: z });
    b.add_func(FuncMeta {
        name: "MAIN".into(),
        entry: 0,
        end: 1,
        local_int: 4,
        local_str: 4,
        arg_int: 0,
        arg_str: 0,
        int_required: 0,
        str_required: 0,
        int_defaults: Vec::new(),
        str_defaults: Vec::new(),
    });
    let baseline_bytes = b.encode().expect("baseline builder encodes");
    let baseline = b.clone().finish().expect("baseline image valid");

    // Repeat on the same builder: every failure leaves all append-only pools,
    // side tables, overwritten scalar layouts and mark depth pristine.
    for attempt in 0..3 {
        let err = with_program_builder_tx(&mut b, |b| -> Result<(), AdapterError> {
            let i = b.int_const(123);
            let s = b.str_const("ghost");
            let _ = b.add_func_call("GHOST", &[i, s]);
            let _ = b.add_form_expr(&[FormExprPiece {
                kind: 0,
                align_left: false,
                expr: i,
                width: NO_EXPR,
                truthy: NO_EXPR,
                falsy: NO_EXPR,
            }]);
            let _ = b.push_string("ghost-side-string");
            let _ = b.push_set_array_val(i);
            b.globals_real(9);
            b.set_block_blocks(7);
            let op = b.add_stmt(OP_NOP, Site::None);
            b.set_stmt_source_line(op, 88);
            // Early return from inside closure = the single rollback path.
            return Err(AdapterError::Unsupported {
                pc: 77,
                what: "controlled tx error".into(),
            });
        })
        .expect_err("controlled error must escape unchanged");
        match err {
            AdapterError::Unsupported { pc, what } => {
                assert_eq!(pc, 77, "attempt {attempt}");
                assert_eq!(what, "controlled tx error", "attempt {attempt}");
            }
            other => panic!("attempt {attempt}: original error replaced by {other:?}"),
        }
        let after = b
            .clone()
            .finish()
            .expect("builder remains finishable after rollback");
        assert_eq!(
            after, baseline,
            "attempt {attempt}: builder residue or overwrite left behind"
        );
        assert_eq!(
            b.clone().encode().unwrap(),
            baseline_bytes,
            "attempt {attempt}: successful ProgramBuilder bytes differ from baseline"
        );
        assert_eq!(
            FlatStmtSource::stmt_count(&after),
            1,
            "ghost OP_NOP rolled back"
        );
    }

    // Mark depth is back to zero: a fresh commit succeeds without stale-mark
    // assertions or double rollback.
    let value = with_program_builder_tx(&mut b, |_| Ok::<_, AdapterError>(42)).unwrap();
    assert_eq!(value, 42);
    assert_eq!(b.clone().finish().unwrap(), baseline);
}

#[test]
fn materialize_site_failure_rolls_back_w21l4_args_without_touching_prior_ops() {
    let mut b = ProgramBuilder::new();
    let z = b.int_const(0);
    b.add_stmt(OP_RETURN, Site::Return { expr: z });
    b.add_func(FuncMeta {
        name: "MAIN".into(),
        entry: 0,
        end: 1,
        local_int: 4,
        local_str: 4,
        arg_int: 0,
        arg_str: 0,
        int_required: 0,
        str_required: 0,
        int_defaults: Vec::new(),
        str_defaults: Vec::new(),
    });
    let baseline_bytes = b.encode().expect("baseline builder encodes");
    let baseline = b.clone().finish().expect("baseline image valid");

    // PRINT_IMG first pushes all 256 packed part expressions into the
    // w21l4_args side table, then rejects parts_len > u8::MAX while building
    // the Site. This is a real eager materialization failure after mutation.
    let err = with_program_builder_tx(&mut b, |b| -> Result<(), AdapterError> {
        let site = crate::site_build::materialize_site(
            &PendingSite::PrintImg {
                name: NO_EXPR,
                name_b: NO_EXPR,
                name_m: NO_EXPR,
                parts: vec![(NO_EXPR, false); 256],
            },
            b,
            9,
            |target| Ok::<u32, AdapterError>(target),
            |pc, what| AdapterError::Invalid {
                pc,
                what: what.into(),
            },
        )?;
        b.add_stmt(OP_NOP, site);
        Ok(())
    })
    .expect_err("256 PRINT_IMG parts exceed the u8 site length");
    match err {
        AdapterError::Invalid { pc, what } => {
            assert_eq!(pc, 9);
            assert_eq!(what, "PRINT_IMG parts exceed 255");
        }
        other => panic!("original materialize error changed: {other:?}"),
    }
    let after = b
        .clone()
        .finish()
        .expect("builder remains valid after materialize rollback");
    assert_eq!(after, baseline, "no op/site or w21l4_args orphan survives");
    assert_eq!(
        b.clone().encode().unwrap(),
        baseline_bytes,
        "successful builder bytes unchanged"
    );
}
