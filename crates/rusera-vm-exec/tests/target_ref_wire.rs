//! W19-L5 exec 侧线格式钉：runtime lowering 为 P0-6 发射的目标引用必须能被 exec 解码。
//!
//! - ① SPLIT target `RESULTS` → `VarRef::SysStr(rec)`（系统字符串数组，GStr1/rank1）；
//! - ② CVARSET 用户 `#DIM CHARADATA` 全局 → `VarRef::GlobalInt(base)` / `GlobalStr(base)`；
//! - ③ 标量 CHARADATA 归一化后仍走 `GlobalInt/GlobalStr` 平铺槽。
//!
//! 运行期 handler 接线状态（见交付「需组长接线」）：
//! - `h_split`（dispatch.rs）当前 slot match 仅 Local/Arg/GlobalStr，需补 `SysStr` 臂；
//! - `cvar_set`（expr.rs）当前仅 SysInt/SysStr，需补 GlobalInt/GlobalStr 角色槽分支。
//! 本测试只钉**线格式解码契约**（`VarRef::from_parts`），不替未接线的运行期分支造假绿。
#![forbid(unsafe_code)]

use rusera_vm_exec::VarRef;

#[test]
fn emitted_dest_refs_roundtrip_through_wire_decode() {
    let refs = [
        VarRef::SysStr(12),     // SPLIT RESULTS
        VarRef::GlobalInt(34), // CVARSET 用户 CHARADATA 整型
        VarRef::GlobalStr(56), // CVARSET 用户 CHARADATA 字符串型
    ];
    for r in refs {
        let kind = r.kind();
        let index = r.index();
        let decoded = VarRef::from_parts(kind, index)
            .unwrap_or_else(|| panic!("L5 发射的引用 kind={kind} index={index} 无法解码"));
        assert_eq!(decoded.kind(), kind);
        assert_eq!(decoded.index(), index);
    }
}

#[test]
fn sys_str_kind_is_distinct_from_global_str() {
    // RESULTS 走系统变量表（SysStr），不能误并到用户全局字符串桶（GlobalStr）。
    assert_ne!(VarRef::SysStr(1).kind(), VarRef::GlobalStr(1).kind());
    assert_ne!(VarRef::GlobalInt(1).kind(), VarRef::SysStr(1).kind());
}
