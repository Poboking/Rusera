//! W24-L1 定向回归：动态下标（DynStr）访问 REF 数组形参时按形参基槽精确归属。
//!
//! 根因：`resolve_dyn_var` 曾把 `base_slot + flat` 扁平成 `LocalStr(slot)`，再由
//! `ref_alias_for` 区间线性首匹配。两个相邻动态 REF 数组形参（AA 基槽 111/len42、
//! MAPROW_COLORS 基槽 112/len42）的别名区间重叠，`AA:01` 与 `MAPROW_COLORS:00` 同为
//! 扁平槽 112，颜色行被串写进字形数组（suite first_diff=831 step8 line66/67）。
//! 修复：DynVar 记录保留形参基槽，`resolve_dyn_var` 用 `ref_alias_exact` 精确命中
//! 该形参自己的别名，返回 `VarRef::RefElem` 直连目标存储。
//!
//! 语义锚：C# 4.981 `reference/emuera-skia-4.981/Emuera/Runtime/Script/Process.CalledFunction.cs:249-269`
//! （标量/数组 REF 形参分别 MatchType；数组 REF 遇标量实参才报 RequireArray）、
//! `ProcessState.cs:439-441`（每个 REF 形参按形参位置独立 SetRef(TransporterRef[i])）。
#![forbid(unsafe_code)]

use rusera_vm_exec::{
    CallArgSpec, ExecConfig, FuncMeta, KernelExec, NamedVar, NamedVarLookup, NamedVarTable,
    ParamSlot, ParamTarget, ProgramBuilder, Site, SplitRec, StepOutcome, VarRef, YieldKind,
    EXPR_AND, EXPR_EQ, EXPR_REF_ARG, OP_ASSIGN, OP_CALL_TYPED, OP_RETURN, OP_SPLIT,
    VAR_GLOBAL_INT, VAR_GLOBAL_STR, VAR_LOCAL_INT, VAR_LOCAL_STR,
};

fn meta(name: &str, entry: u32, end: u32) -> FuncMeta {
    FuncMeta {
        name: name.to_string(),
        entry,
        end,
        local_int: 0,
        local_str: 0,
        arg_int: 0,
        arg_str: 0,
        int_required: 0,
        str_required: 0,
        int_defaults: Vec::new(),
        str_defaults: Vec::new(),
    }
}

fn named(kind: u8, base: u32, len: u32, rank: u8, is_str: bool) -> NamedVarLookup {
    NamedVarLookup::Found(NamedVar {
        kind,
        base,
        len,
        rank,
        dims: [len, 0, 0],
        is_str,
    })
}

fn ref_str_param(base: u32) -> ParamSlot {
    ParamSlot {
        target: ParamTarget::Var(VarRef::LocalStr(base)),
        is_str: true,
        is_ref: true,
        ref_scalar: false,
    }
}

fn ref_int_scalar_param(base: u32) -> ParamSlot {
    ParamSlot {
        target: ParamTarget::Var(VarRef::LocalInt(base)),
        is_str: false,
        is_ref: true,
        ref_scalar: true,
    }
}

fn return_int(out: &StepOutcome) -> i64 {
    match out.kind {
        YieldKind::Returned {
            has_value: true,
            int,
            ..
        } => int,
        ref k => panic!("expected Returned(int), got {k:?}"),
    }
}

fn call_two_refs(b: &mut ProgramBuilder, callee: u32, n0: &str, n1: &str, dst: u32) {
    let s0name = b.push_string(n0);
    let e0 = b.add_expr(EXPR_REF_ARG, s0name, 0);
    let s1name = b.push_string(n1);
    let e1 = b.add_expr(EXPR_REF_ARG, s1name, 0);
    let spec0 = b.add_call_arg_spec(CallArgSpec {
        expr: e0,
        present: true,
    });
    let _spec1 = b.add_call_arg_spec(CallArgSpec {
        expr: e1,
        present: true,
    });
    b.add_stmt(
        OP_CALL_TYPED,
        Site::CallTyped {
            callee,
            spec_start: spec0,
            spec_len: 2,
            dst,
            ret_str: false,
        },
    );
}

#[test]
fn adjacent_ref_str_arrays_route_by_formal_base_slot() {
    // MAIN: 调 CALLEE(AA, MC)；返回 (AA[0]=="A0" && MC[0]=="M0" && AA[1]=="")。
    // CALLEE: 两个相邻动态 REF STR 数组形参（槽 111/112，各 len42），
    // 经 DynStr 记录（base_slot=111/112, flat=0）分别写 "A0"/"M0"。
    // 旧实现把 MC:0（扁平槽 112）首匹配到 AA 别名，串写到 AA[1]，MC 目标为空。
    let mut b = ProgramBuilder::new();
    b.globals(0, 84);

    call_two_refs(&mut b, 1, "AA", "MC", 4);

    let g0 = b.var_expr(VarRef::GlobalStr(0));
    let a0 = b.str_const("A0");
    let chk_a = b.binary(EXPR_EQ, g0, a0);
    let g42 = b.var_expr(VarRef::GlobalStr(42));
    let m0 = b.str_const("M0");
    let chk_m = b.binary(EXPR_EQ, g42, m0);
    let g1 = b.var_expr(VarRef::GlobalStr(1));
    let empty = b.str_const("");
    let chk_no_leak = b.binary(EXPR_EQ, g1, empty);
    let both = b.binary(EXPR_AND, chk_a, chk_m);
    let all = b.binary(EXPR_AND, both, chk_no_leak);
    b.add_stmt(OP_RETURN, Site::Return { expr: all });

    // CALLEE (fn 1)：DynStr 元素写。
    let rec_aa = b.add_dyn_var_ref(VAR_LOCAL_STR, 111, &[], &[]);
    let rec_mc = b.add_dyn_var_ref(VAR_LOCAL_STR, 112, &[], &[]);
    let wa = b.str_const("A0");
    b.add_stmt(
        OP_ASSIGN,
        Site::Assign {
            dst: VarRef::DynStr(rec_aa),
            expr: wa,
        },
    );
    let wm = b.str_const("M0");
    b.add_stmt(
        OP_ASSIGN,
        Site::Assign {
            dst: VarRef::DynStr(rec_mc),
            expr: wm,
        },
    );
    let z = b.int_const(0);
    b.add_stmt(OP_RETURN, Site::Return { expr: z });

    let mut m_main = meta("MAIN", 0, 2);
    m_main.local_int = 6;
    m_main.local_str = 6;
    let mut m_callee = meta("CALLEE", 2, 5);
    m_callee.local_int = 4;
    m_callee.local_str = 113;
    b.add_func(m_main);
    b.add_func(m_callee);
    b.set_func_params(1, vec![ref_str_param(111), ref_str_param(112)]);
    b.set_func_param_defaults(1, vec![None, None]);

    let mut t = NamedVarTable::new(0, 0, 0);
    t.insert_global("AA", named(VAR_GLOBAL_STR, 0, 42, 1, true));
    t.insert_global("MC", named(VAR_GLOBAL_STR, 42, 42, 1, true));
    t.insert_private(1, "AA", named(VAR_LOCAL_STR, 111, 42, 1, true));
    t.insert_private(1, "MC", named(VAR_LOCAL_STR, 112, 42, 1, true));
    b.set_named_vars(t);

    let mut exec = KernelExec::new(b.finish().expect("valid image"), ExecConfig::default());
    let out = exec.call_function("MAIN", 1000, 0).expect("adjacent ref arrays");
    assert_eq!(
        return_int(&out),
        1,
        "相邻 REF STR 数组形参必须按形参基槽精确路由，不得串写"
    );
}

#[test]
fn single_ref_str_array_dyn_write_still_routes() {
    // 正向控制：单个 REF STR 数组形参（槽 111）经 DynStr 写元素，仍穿透到调用方全局数组。
    let mut b = ProgramBuilder::new();
    b.globals(0, 42);

    let sname = b.push_string("G");
    let e = b.add_expr(EXPR_REF_ARG, sname, 0);
    let spec = b.add_call_arg_spec(CallArgSpec {
        expr: e,
        present: true,
    });
    b.add_stmt(
        OP_CALL_TYPED,
        Site::CallTyped {
            callee: 1,
            spec_start: spec,
            spec_len: 1,
            dst: 4,
            ret_str: false,
        },
    );
    let g0 = b.var_expr(VarRef::GlobalStr(0));
    let ok = b.str_const("OK");
    let chk = b.binary(EXPR_EQ, g0, ok);
    b.add_stmt(OP_RETURN, Site::Return { expr: chk });

    let rec = b.add_dyn_var_ref(VAR_LOCAL_STR, 111, &[], &[]);
    let w = b.str_const("OK");
    b.add_stmt(
        OP_ASSIGN,
        Site::Assign {
            dst: VarRef::DynStr(rec),
            expr: w,
        },
    );
    let z = b.int_const(0);
    b.add_stmt(OP_RETURN, Site::Return { expr: z });

    let mut m_main = meta("MAIN", 0, 2);
    m_main.local_int = 6;
    m_main.local_str = 6;
    let mut m_callee = meta("CALLEE", 2, 4);
    m_callee.local_int = 4;
    m_callee.local_str = 113;
    b.add_func(m_main);
    b.add_func(m_callee);
    b.set_func_params(1, vec![ref_str_param(111)]);
    b.set_func_param_defaults(1, vec![None]);

    let mut t = NamedVarTable::new(0, 0, 0);
    t.insert_global("G", named(VAR_GLOBAL_STR, 0, 42, 1, true));
    t.insert_private(1, "G", named(VAR_LOCAL_STR, 111, 42, 1, true));
    b.set_named_vars(t);

    let mut exec = KernelExec::new(b.finish().expect("valid image"), ExecConfig::default());
    let out = exec.call_function("MAIN", 1000, 0).expect("single ref array");
    assert_eq!(return_int(&out), 1, "单 REF STR 数组 DynStr 写必须穿透到调用方");
}

#[test]
fn split_into_ref_formal_uses_bound_array_capacity() {
    // CSTR:140 真根因（魔改内容/Misc.ERB:438 `@SPLIT_F(ARGS, ARGS:1="/", _LIST)`，
    // `_LIST` 为 `#DIMS REF` 数组形参；函数体 `SPLIT ARGS,ARGS:1,_LIST,LOCAL`）：
    // CALLEE 内 SPLIT 目标是 REF 形参 LocalStr(112)，降级对 dynamic_ref 烤 cap=MAX；
    // 运行期 str_slot_cap 必须经帧级别名取绑定实参 VAR_COMPONENTS 的 target_len=2，
    // 并把两段写穿到调用方数组。旧实现 str_slot_cap 只返 callee 形参帧槽数
    // (f.str_len-112=1)，cap=1 只写 index0，"FIRSTTIME" 丢失 → 拼出 "CSTR:140"
    // 错位撞角色维槽闸。语义锚：C# Process.cs:1561-1574（按目标数组运行期
    // GetLength(0) 截断）、Kotlin StatementExecutor.kt:2483-2486（getLength）。
    let mut b = ProgramBuilder::new();
    b.globals(0, 2);

    // MAIN：CALL CALLEE("CSTR:FIRSTTIME", ":", VAR_COMPONENTS)，单 REF 数组实参。
    let sname = b.push_string("VAR_COMPONENTS");
    let e = b.add_expr(EXPR_REF_ARG, sname, 0);
    let spec = b.add_call_arg_spec(CallArgSpec { expr: e, present: true });
    b.add_stmt(
        OP_CALL_TYPED,
        Site::CallTyped {
            callee: 1,
            spec_start: spec,
            spec_len: 1,
            dst: 4,
            ret_str: false,
        },
    );

    let g0 = b.var_expr(VarRef::GlobalStr(0));
    let c0 = b.str_const("CSTR");
    let chk0 = b.binary(EXPR_EQ, g0, c0);
    let g1 = b.var_expr(VarRef::GlobalStr(1));
    let c1 = b.str_const("FIRSTTIME");
    let chk1 = b.binary(EXPR_EQ, g1, c1);
    let all = b.binary(EXPR_AND, chk0, chk1);
    b.add_stmt(OP_RETURN, Site::Return { expr: all });

    // CALLEE (fn1 = SPLIT_F)：REF 形参 _LIST@112，帧 local_str=113；
    // SPLIT 烤 cap=MAX（lowerer 对 dynamic_ref 发运行期哨兵）。
    let target = b.str_const("CSTR:FIRSTTIME");
    let sep = b.str_const(":");
    let dst = VarRef::LocalStr(112);
    let rec = b.add_split_rec(SplitRec {
        target,
        split: sep,
        num_kind: 0xFF,
        num_index: 0,
        dst_kind: dst.kind(),
        dst_index: dst.index(),
        cap: u32::MAX,
    });
    b.add_stmt(OP_SPLIT, Site::Split { rec });
    let z = b.int_const(0);
    b.add_stmt(OP_RETURN, Site::Return { expr: z });

    let mut m_main = meta("MAIN", 0, 2);
    m_main.local_int = 6;
    let mut m_callee = meta("SPLIT_F", 2, 4);
    m_callee.local_int = 4;
    m_callee.local_str = 113;
    b.add_func(m_main);
    b.add_func(m_callee);
    b.set_func_params(1, vec![ref_str_param(112)]);
    b.set_func_param_defaults(1, vec![None]);

    let mut t = NamedVarTable::new(0, 0, 0);
    t.insert_global("VAR_COMPONENTS", named(VAR_GLOBAL_STR, 0, 2, 1, true));
    t.insert_private(1, "VAR_COMPONENTS", named(VAR_LOCAL_STR, 112, 2, 1, true));
    b.set_named_vars(t);

    let mut exec = KernelExec::new(b.finish().expect("valid image"), ExecConfig::default());
    let out = exec
        .call_function("MAIN", 1000, 0)
        .expect("split into ref formal");
    assert_eq!(
        return_int(&out),
        1,
        "SPLIT 写入 REF 形参必须按绑定数组容量写满两段"
    );
}

#[test]
fn split_into_ref_formal_writes_caller_local_array_without_callee_frame_oob() {
    // 真实链路复现（GET_REF_VARNAME → SPLIT_F）：调用方实参是**帧内动态 STR 私有数组**
    // VAR_COMPONENTS[0..2]（LocalStr 0..1），callee 的 REF 形参 _LIST 只占 base 槽 1 格。
    // SPLIT 写第 2 段时旧实现发 `LocalStr(base+1)`，越出 callee 帧报
    // `str variable index out of range`；必须经 RefAlias 目标 offset=1 写回调用方 LocalStr(1)。
    let mut b = ProgramBuilder::new();
    b.globals(0, 0);

    let sname = b.push_string("VAR_COMPONENTS");
    let e = b.add_expr(EXPR_REF_ARG, sname, 0);
    let spec = b.add_call_arg_spec(CallArgSpec { expr: e, present: true });
    b.add_stmt(
        OP_CALL_TYPED,
        Site::CallTyped {
            callee: 1,
            spec_start: spec,
            spec_len: 1,
            dst: 4,
            ret_str: false,
        },
    );

    let l0 = b.var_expr(VarRef::LocalStr(0));
    let c0 = b.str_const("CSTR");
    let chk0 = b.binary(EXPR_EQ, l0, c0);
    let l1 = b.var_expr(VarRef::LocalStr(1));
    let c1 = b.str_const("FIRSTTIME");
    let chk1 = b.binary(EXPR_EQ, l1, c1);
    let all = b.binary(EXPR_AND, chk0, chk1);
    b.add_stmt(OP_RETURN, Site::Return { expr: all });

    let target = b.str_const("CSTR:FIRSTTIME");
    let sep = b.str_const(":");
    let dst = VarRef::LocalStr(0);
    let rec = b.add_split_rec(SplitRec {
        target,
        split: sep,
        num_kind: 0xFF,
        num_index: 0,
        dst_kind: dst.kind(),
        dst_index: dst.index(),
        cap: u32::MAX,
    });
    b.add_stmt(OP_SPLIT, Site::Split { rec });
    let z = b.int_const(0);
    b.add_stmt(OP_RETURN, Site::Return { expr: z });

    let mut m_main = meta("MAIN", 0, 2);
    m_main.local_int = 6;
    m_main.local_str = 3;
    let mut m_callee = meta("SPLIT_F", 2, 4);
    m_callee.local_int = 4;
    m_callee.local_str = 1;
    b.add_func(m_main);
    b.add_func(m_callee);
    b.set_func_params(1, vec![ref_str_param(0)]);
    b.set_func_param_defaults(1, vec![None]);

    let mut t = NamedVarTable::new(0, 0, 0);
    t.insert_private(0, "VAR_COMPONENTS", named(VAR_LOCAL_STR, 0, 2, 1, true));
    t.insert_private(1, "_LIST", named(VAR_LOCAL_STR, 0, 1, 1, true));
    b.set_named_vars(t);

    let mut exec = KernelExec::new(b.finish().expect("valid image"), ExecConfig::default());
    let out = exec
        .call_function("MAIN", 1000, 0)
        .expect("split into ref formal backed by caller local array");
    assert_eq!(
        return_int(&out),
        1,
        "SPLIT 写 REF 形参必须逐段写穿到调用方 LocalStr 数组，不得越出 callee 形参帧"
    );
}

/// 构造 MAIN 调 CALLEE(SEED) 的最小程序：CALLEE 把 REF 形参 LocalInt(112) 写 42。
/// `scalar_formal` 决定形参声明为裸 REF（C# Dimension==0，宽松通道）还是静态数组 REF
/// （Dimension>0，标量实参必须 RequireArray）；`caller_array` 决定调用方实参是标量还是数组。
fn build_int_ref_program(scalar_formal: bool, caller_array: bool) -> ProgramBuilder {
    let mut b = ProgramBuilder::new();
    b.globals(if caller_array { 2 } else { 1 }, 0);

    // MAIN：CALL CALLEE("SEED")，随后断言调用方全局 SEED(GlobalInt(0)) 被写穿为 42。
    let sname = b.push_string("SEED");
    let e = b.add_expr(EXPR_REF_ARG, sname, 0);
    let spec = b.add_call_arg_spec(CallArgSpec { expr: e, present: true });
    b.add_stmt(
        OP_CALL_TYPED,
        Site::CallTyped {
            callee: 1,
            spec_start: spec,
            spec_len: 1,
            dst: 4,
            ret_str: false,
        },
    );
    let g0 = b.var_expr(VarRef::GlobalInt(0));
    let c42 = b.int_const(42);
    let chk = b.binary(EXPR_EQ, g0, c42);
    b.add_stmt(OP_RETURN, Site::Return { expr: chk });

    // CALLEE (fn1)：REF 形参 SEED@112，帧 local_int=113；函数体写形参=42。
    let w42 = b.int_const(42);
    b.add_stmt(
        OP_ASSIGN,
        Site::Assign {
            dst: VarRef::LocalInt(112),
            expr: w42,
        },
    );
    let z = b.int_const(0);
    b.add_stmt(OP_RETURN, Site::Return { expr: z });

    let mut m_main = meta("MAIN", 0, 2);
    m_main.local_int = 6;
    let mut m_callee = meta("GETEFFECTCOND", 2, 4);
    m_callee.local_int = 113;
    b.add_func(m_main);
    b.add_func(m_callee);
    let slot = if scalar_formal {
        ref_int_scalar_param(112)
    } else {
        ParamSlot {
            target: ParamTarget::Var(VarRef::LocalInt(112)),
            is_str: false,
            is_ref: true,
            ref_scalar: false,
        }
    };
    b.set_func_params(1, vec![slot]);
    b.set_func_param_defaults(1, vec![None]);

    let mut t = NamedVarTable::new(0, 0, 0);
    let caller_nv = if caller_array {
        named(VAR_GLOBAL_INT, 0, 2, 1, false)
    } else {
        named(VAR_GLOBAL_INT, 0, 1, 0, false)
    };
    t.insert_global("SEED", caller_nv);
    t.insert_private(1, "SEED", named(VAR_LOCAL_INT, 112, 1, 0, false));
    b.set_named_vars(t);
    b
}

#[test]
fn scalar_ref_accepted_but_array_ref_rejects_scalar_arg() {
    // task#4（step9 GETEFFECTCOND / step2 SET_LETTER_TO）：C# Process.CalledFunction.cs:249-269
    // + VariableToken.MatchType.cs:653-663。
    // ① 裸 REF 形参（C# Dimension==0，allowElementRef）接受标量实参，按单元素别名写穿；
    // ② 静态数组 REF 形参（Dimension>0）遇标量实参必须报 RequireArray，禁止仅放宽 guard；
    // ③ 裸 REF（Dimension==0）也接受数组实参（SET_LETTER_TO 的 LETTER_TO 裸 REF 但按下标数组用），
    //    按调用方实参长度绑别名，不得误拒。
    let b = build_int_ref_program(true, false);
    let mut exec = KernelExec::new(b.finish().expect("valid image"), ExecConfig::default());
    let out = exec
        .call_function("MAIN", 1000, 0)
        .expect("bare REF formal must accept scalar arg");
    assert_eq!(return_int(&out), 1, "裸 REF 标量写必须穿到调用方 GlobalInt(0)");

    let b2 = build_int_ref_program(false, false);
    let mut exec2 = KernelExec::new(b2.finish().expect("valid image"), ExecConfig::default());
    let err = exec2
        .call_function("MAIN", 1000, 0)
        .expect_err("array REF formal must reject scalar arg");
    let msg = format!("{err}");
    assert!(
        msg.contains("需要数组实参"),
        "数组 REF 遇标量实参必须报 RequireArray 语义，实际：{msg}"
    );

    let b3 = build_int_ref_program(true, true);
    let mut exec3 = KernelExec::new(b3.finish().expect("valid image"), ExecConfig::default());
    let out3 = exec3
        .call_function("MAIN", 1000, 0)
        .expect("bare REF formal must also accept array arg (allowElementRef)");
    assert_eq!(return_int(&out3), 1, "裸 REF 数组实参写必须穿到 GlobalInt(0)");
}
