//! W24-L1 定向回归：SPLIT 写入帧内局部 STR 数组时容量必须覆盖全部切分段。
//!
//! 背景（CSTR:140，L2 取证 `D:/work/w24-evidence/l2-delivery.md`）：
//! `@GET_REF_VARNAME` 内 `#DIMS DYNAMIC VAR_COMPONENTS,2` 若在装载/降级/帧分配相位
//! 塌成容量 1，`SPLIT_F("CSTR:FIRSTTIME",":",VAR_COMPONENTS)` 只写 index0，
//! `VAR_COMPONENTS[1]="FIRSTTIME"` 丢失，拼出 `"CSTR:140"` 错位撞角色维槽闸。
//! 根因层 = 装载/编译相位（L3 IR/plan）；本测试锁死 **exec 下游契约**：
//! 帧局部 STR 数组分配 2 槽时，SPLIT 必须把两段都写进 `LocalStr[0]/[1]`，
//! 且 `cap=u32::MAX` 运行期容量哨兵走 `str_slot_cap`（C# `Process.cs:1561-1574`
//! 按目标数组运行期 `GetLength(0)` 截断；Kotlin `StatementExecutor.kt:2483-2486`）。
#![forbid(unsafe_code)]

use rusera_vm_exec::{
    ExecConfig, FlatImage, FuncMeta, KernelExec, ProgramBuilder, Site, SplitRec, VarRef,
    EXPR_AND, EXPR_EQ, OP_RETURN, OP_SPLIT,
};

fn meta(name: &str, entry: u32, end: u32, local_str: u32) -> FuncMeta {
    FuncMeta {
        name: name.to_string(),
        entry,
        end,
        local_int: 0,
        local_str,
        arg_int: 0,
        arg_str: 0,
        int_required: 0,
        str_required: 0,
        int_defaults: Vec::new(),
        str_defaults: Vec::new(),
    }
}

fn build_local_split(cap: u32) -> FlatImage {
    let mut b = ProgramBuilder::new();
    b.globals(0, 0);
    let target = b.str_const("CSTR:FIRSTTIME");
    let sep = b.str_const(":");
    let dst = VarRef::LocalStr(0);
    let rec = SplitRec {
        target,
        split: sep,
        num_kind: 0xFF,
        num_index: 0,
        dst_kind: dst.kind(),
        dst_index: dst.index(),
        cap,
    };
    let rec_id = b.add_split_rec(rec);
    b.add_stmt(OP_SPLIT, Site::Split { rec: rec_id });

    // 回读帧内 LocalStr[0]/[1]，断言两段都在（index1 即曾丢失的 "FIRSTTIME"）。
    let s0 = b.var_expr(VarRef::LocalStr(0));
    let c0 = b.str_const("CSTR");
    let chk0 = b.binary(EXPR_EQ, s0, c0);
    let s1 = b.var_expr(VarRef::LocalStr(1));
    let c1 = b.str_const("FIRSTTIME");
    let chk1 = b.binary(EXPR_EQ, s1, c1);
    let all = b.binary(EXPR_AND, chk0, chk1);
    b.add_stmt(OP_RETURN, Site::Return { expr: all });

    let end = b.stmt_count();
    b.add_func(meta("MAIN", 0, end, 2));
    b.finish().expect("valid image")
}

fn run_bool(img: FlatImage) -> i64 {
    let mut exec = KernelExec::new(img, ExecConfig::default());
    let out = exec.call_function("MAIN", 100_000, 0).expect("split local");
    match out.kind {
        rusera_vm_exec::YieldKind::Returned {
            has_value: true,
            int,
            ..
        } => int,
        ref k => panic!("expected Returned(int), got {k:?}"),
    }
}

#[test]
fn local_str_split_writes_all_parts_with_baked_cap() {
    // 静态烤入 cap=2：两段必须都落 LocalStr[0]/[1]，不得只写 index0。
    assert_eq!(run_bool(build_local_split(2)), 1);
}

#[test]
fn local_str_split_runtime_cap_sentinel_uses_frame_capacity() {
    // cap=u32::MAX：dispatch 走 str_slot_cap(LocalStr(0))=f.str_len-0=2，同样写满两段。
    assert_eq!(run_bool(build_local_split(u32::MAX)), 1);
}
