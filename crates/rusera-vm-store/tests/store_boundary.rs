//! W2 store 边界定向回归：`define()` 全存储族列分配（`empty()` 后追加用户变量）、
//! `check_element` 的局部变量特殊分支（Kotlin `VariableStore.kt:3986-4011`）、
//! REF 未绑定 `EmptyRef`（Kotlin `VariableStore.kt:1620-1624` / `:4136-4137` →
//! `VarErrorText.kt:61-63`；官方 `ReferenceToken.cs:32-43`）。
//!
//! 文案表：`rusera-vm-tables` 的 `error_texts.rs` `EmptyRefVar`（zhs = 引用类型变量"{0}"缺少引用对象）。

use rusera_vm_store::{
    make_def, BudgetClass, ErbReal, ErbStr, RefVal, Storage, StoreFault, VarLoc, VariableStore,
};

fn es(s: &str) -> ErbStr {
    ErbStr::from_str(s)
}

/// 旧 `define()` 只给 Float*/CFloat*/GStr0/CInt0/CStr0 建列，其余族装进 `defs`
/// 后读 bank 拿不到列 → `Internal("* bank out of range")`。本测试在 `empty()` 上逐个
/// `define()` 全部有数据列的存储族并真实读写（每族独立 bank，`index` 均为 0）。
#[test]
fn define_allocates_every_data_bearing_bank_for_empty_store() {
    let mut s = VariableStore::empty(2);
    // 夹具预填 2 个活跃角色（角色族读写 pos0/1）；生产路径由 ADDCHARA/存档装载激活。
    for _ in 0..2 {
        s.add_chara_slot().unwrap();
    }
    let before = s.usage(BudgetClass::Variables);
    assert_eq!(before, 0);

    let defined: Vec<(&str, Storage, Vec<u32>)> = vec![
        ("DG1", Storage::GInt1, vec![3]),
        ("DG2", Storage::GInt2, vec![2, 2]),
        ("DG3", Storage::GInt3, vec![2, 2, 2]),
        ("DS1", Storage::GStr1, vec![2]),
        ("DGS0", Storage::GStr0, vec![2]),
        ("DC1", Storage::CInt1, vec![2]),
        ("DC2", Storage::CInt2, vec![2, 2]),
        ("DCS1", Storage::CStr1, vec![2]),
        ("DC0", Storage::CInt0, vec![]),
        ("DCS0", Storage::CStr0, vec![]),
        ("DCSV", Storage::Csv, vec![4]),
        ("DF1", Storage::Float1, vec![2]),
        ("DCF1", Storage::CFloat1, vec![3]),
    ];
    for (name, st, dims) in &defined {
        s.define(make_def(*name, *st, 0, dims, true));
    }
    assert_eq!(s.def_count() as usize, defined.len());
    assert!(s.usage(BudgetClass::Variables) > before, "define 应计量列占用");

    // 整数各族：默认 0，写入后可读回。
    s.write_int("DG1", &[2], 11).unwrap();
    assert_eq!(s.read_int("DG1", &[2]).unwrap(), 11);
    s.write_int("DG2", &[1, 1], 12).unwrap();
    assert_eq!(s.read_int("DG2", &[1, 1]).unwrap(), 12);
    s.write_int("DG3", &[1, 1, 1], 13).unwrap();
    assert_eq!(s.read_int("DG3", &[1, 1, 1]).unwrap(), 13);
    // 角色 1 维/2 维整数：行=角色号、列=元素（2 个角色 × 列长）。
    s.write_int("DC1", &[1, 1], 14).unwrap();
    assert_eq!(s.read_int("DC1", &[1, 1]).unwrap(), 14);
    s.write_int("DC2", &[1, 1, 1], 15).unwrap();
    assert_eq!(s.read_int("DC2", &[1, 1, 1]).unwrap(), 15);
    s.write_int("DC0", &[1], 16).unwrap();
    assert_eq!(s.read_int("DC0", &[1]).unwrap(), 16);

    // 字符串各族：默认空串，写入后读回。
    s.write_str("DS1", &[1], &es("s1")).unwrap();
    assert_eq!(s.read_str("DS1", &[1]).unwrap().to_string(), "s1");
    s.write_str("DGS0", &[1], &es("g0")).unwrap();
    assert_eq!(s.read_str("DGS0", &[1]).unwrap().to_string(), "g0");
    s.write_str("DCS1", &[1, 1], &es("cs1")).unwrap();
    assert_eq!(s.read_str("DCS1", &[1, 1]).unwrap().to_string(), "cs1");
    s.write_str("DCS0", &[1], &es("c0")).unwrap();
    assert_eq!(s.read_str("DCS0", &[1]).unwrap().to_string(), "c0");
    // CSV 常量列只读：建列后默认空串可读（旧实现报 str bank out of range）。
    assert!(s.read_str("DCSV", &[0]).unwrap().is_empty());
    match s.write_str("DCSV", &[0], &es("x")) {
        Err(StoreFault::Internal(detail)) => {
            assert!(detail.contains("not a writable str array"), "{detail}");
            let shown = s.write_str("DCSV", &[0], &es("x")).unwrap_err().to_string();
            assert!(
                shown.contains("DCSV") && shown.contains("not a writable str array"),
                "内部错误必须保留变量名：{shown}"
            );
        }
        other => panic!("expected Internal error, got {other:?}"),
    }

    // 浮点各族：默认 +0.0，写入后读回。
    s.write_real("DF1", &[1], ErbReal::from_bits(1.5f64.to_bits())).unwrap();
    assert_eq!(s.read_real("DF1", &[1]).unwrap().bits(), 1.5f64.to_bits());
    s.write_real("DCF1", &[1, 2], ErbReal::from_bits((-2.5f64).to_bits())).unwrap();
    assert_eq!(s.read_real("DCF1", &[1, 2]).unwrap().bits(), (-2.5f64).to_bits());

    // 完全相同定义重放幂等返回旧 id；旧实现会追加新 def 并遮蔽 by_name，制造两套 id/数据所有权。
    let original_id = s.def_id("DG1").expect("DG1 first definition");
    let before_count = s.def_count();
    let before_usage = s.usage(BudgetClass::Variables);
    let id_again = s.try_define(make_def("DG1", Storage::GInt1, 0, &[3], true)).unwrap();
    assert_eq!(id_again, original_id);
    assert_eq!(s.def_id("DG1"), Some(original_id));
    assert_eq!(s.def_count(), before_count);
    assert_eq!(s.usage(BudgetClass::Variables), before_usage, "拒绝重复定义不得重复计预算");
    assert_eq!(s.read_int("DG1", &[2]).unwrap(), 11, "旧定义数据保持可读");
}

/// Kotlin `checkElement`（`VariableStore.kt:3990-4011`）对 `L_INT`/`L_STR` 单独分支：
/// Forbid → argCount → 下标个数必须 1 → 有帧时按 `localSizeOf` 判越界；无帧直接通过。
/// store 无 `topFrame`（对应 Kotlin `topFrame == null`），不得按静态 `dims[0]` 报 Oor。
#[test]
fn check_element_local_vars_follow_kotlin_local_branch() {
    let mut s = VariableStore::empty(2);
    let li = s.define(make_def("LLOCAL", Storage::LocalInt, 0, &[10], true));
    let ls = s.define(make_def("LSLOCAL", Storage::LocalStr, 0, &[10], true));

    // 下标超静态 dims[0]（10）仍通过：长度归 exec 帧 `localSizeOf`。
    assert!(s.check_element(li, &[999]).is_ok());
    assert!(s.check_element(ls, &[999]).is_ok());
    assert!(s.check_element(li, &[0]).is_ok());

    // Forbid 优先于 argCount（Kotlin :3994 先判 isForbid；虽然合法 LocalInt 不 Forbid）。
    let forbid = s.define(make_def("LFORBID", Storage::Forbid, 0, &[], false));
    match s.check_element(forbid, &[]) {
        Err(StoreFault::Forbid { name }) => assert_eq!(name, "LFORBID"),
        other => panic!("Forbid 优先，实际 {other:?}"),
    }

    // 参数个数按 `argCount = rank + isChara`：局部变量 rank=1、非角色 ⇒ 恰 1 个。
    match s.check_element(li, &[]) {
        Err(StoreFault::ArgCount { name, expected, got }) => {
            assert_eq!((name.as_str(), expected, got), ("LLOCAL", 1, 0));
        }
        other => panic!("期望 ArgCount，实际 {other:?}"),
    }
    match s.check_element(ls, &[0, 0]) {
        Err(StoreFault::ArgCount { name, expected, got }) => {
            assert_eq!((name.as_str(), expected, got), ("LSLOCAL", 1, 2));
        }
        other => panic!("期望 ArgCount，实际 {other:?}"),
    }
}

/// REF 槽未绑定：`loc_read_ref` 保持返回 `RefVal::None`（旧 API 兼容），
/// `loc_resolve_ref` 抛 `EmptyRef`，文案与 Kotlin `emptyRefVar` / tables `EmptyRefVar` 一致。
#[test]
fn ref_resolve_reports_empty_ref_with_kotlin_text() {
    let mut s = VariableStore::new_system(1);
    let ref_id = s.define_ref_var("MYREF", 3).unwrap();
    let rloc = VarLoc {
        def: ref_id,
        base: 0,
        dims: [3, 0, 0],
        rank: 1,
    };

    // 未绑定：旧读返回 None，严格解析给出 EmptyRef 文案。
    assert_eq!(s.loc_read_ref(rloc, 0), RefVal::None);
    let e = s.loc_resolve_ref(rloc, 0).unwrap_err();
    assert!(matches!(e, StoreFault::EmptyRef { .. }), "got {e:?}");
    assert_eq!(e.to_string(), "引用类型变量\"MYREF\"缺少引用对象");

    // 绑定到系统 ITEM 列首元素后可解析回目标 loc。
    let target = s.linearize(s.def_id("ITEM").unwrap(), &[0]).unwrap();
    s.loc_bind_ref(rloc, target).unwrap();
    assert_eq!(s.loc_resolve_ref(rloc, 0).unwrap(), target);

    // 非 REF 定义调用严格解析归内部错误 BadRef。
    let item = s.def_id("ITEM").unwrap();
    assert!(matches!(s.loc_resolve_ref(VarLoc { def: item, base: 0, dims: [0; 3], rank: 1 }, 0), Err(StoreFault::BadRef)));

    // 形参 lin 越出 refs bank 也归 BadRef（内部不变量破坏，不是脚本语义）。
    assert!(matches!(s.loc_resolve_ref(rloc, 9), Err(StoreFault::BadRef)));
}
