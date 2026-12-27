//! A2 `SysVars` 仓储桥验收用例（K3 存储侧）。

use rusera_vm_exec::SysVars;
use rusera_vm_store::{named_system_defs, PseudoKind, Storage, VarType};
use rusera_vm_types::{CodeErrorKind, ErbError, ErbReal, ErbStr, ExecErrorKind};

fn code_err<T: std::fmt::Debug>(r: Result<T, ErbError>) -> String {
    match r {
        Err(ErbError::Code {
            kind,
            message,
            line,
        }) => {
            assert_eq!(kind, CodeErrorKind::Other);
            assert_eq!(line, -1);
            message.to_string()
        }
        other => panic!("expected ErbError::Code, got {other:?}"),
    }
}

fn assert_internal<T: std::fmt::Debug>(r: Result<T, ErbError>, at: &str) {
    match r {
        Err(ErbError::Internal { at: got, .. }) => assert_eq!(got, at),
        other => panic!("expected ErbError::Internal, got {other:?}"),
    }
}

#[test]
fn resolve_covers_every_real_def_and_separates_pseudo() {
    let sys = SysVars::new(3);
    let store = sys.store();
    assert_eq!(store.def_count(), 204);
    for (id, def) in store.defs().iter().enumerate() {
        let id = id as u32;
        assert_eq!(sys.resolve(&def.name), Some(id), "exact {}", def.name);
        assert_eq!(
            sys.resolve(&def.name.to_ascii_lowercase()),
            Some(id),
            "lower {}",
            def.name
        );
        assert!(sys.def(id).is_some());
        assert!(sys.resolve_pseudo(&def.name).is_none(), "{}", def.name);
    }
    assert_eq!(sys.def(u32::MAX), None);
    assert_eq!(sys.resolve(""), None);
    assert_eq!(sys.resolve("NO_SUCH_VAR"), None);
    assert_eq!(sys.resolve(" flag"), None, "no implicit trim");

    let mut pseudo_total = 0usize;
    for nd in named_system_defs() {
        if nd.storage != Storage::Pseudo {
            continue;
        }
        pseudo_total += 1;
        let kind = nd.pseudo.expect("pseudo row carries kind");
        assert!(sys.resolve(&nd.name).is_none(), "{} must not be a real def", nd.name);
        let p = sys
            .resolve_pseudo(&nd.name.to_ascii_lowercase())
            .unwrap_or_else(|| panic!("resolve_pseudo {}", nd.name));
        assert_eq!(p.name(), nd.name);
        assert_eq!(p.kind(), kind);
        assert_eq!(p.typ(), nd.typ);
        assert_eq!(p.arity(), if kind == PseudoKind::Rand { 1 } else { 0 });
        assert_eq!(p.is_int(), nd.typ == VarType::Int);
        assert_eq!(p.is_str(), nd.typ == VarType::Str);
    }
    assert_eq!(pseudo_total, 28);
    let rand = sys.resolve_pseudo("rand").unwrap();
    assert_eq!(rand.kind(), PseudoKind::Rand);
    assert!(rand.is_int());
    assert_eq!(rand.arity(), 1);
    assert_eq!(sys.resolve_pseudo("CharANum").unwrap().kind(), PseudoKind::CharaNum);
    assert_eq!(sys.resolve_pseudo("CharANum").unwrap().arity(), 0);
    assert_eq!(sys.resolve_pseudo("TALENT"), None);
    assert_eq!(sys.resolve_pseudo(""), None);
    assert_eq!(sys.resolve_pseudo("RAND "), None);
    assert_eq!(sys.chara_count(), 3);
    assert_eq!(sys.store().chara_count(), 3);
}

#[test]
fn global_int_dynamic_index_and_flatten() {
    let mut sys = SysVars::new(3);
    let flag = sys.resolve("FLAG").unwrap();
    let da = sys.resolve("DA").unwrap();
    let ta = sys.resolve("TA").unwrap();

    for &i in &[0i64, 1, 500, 9_999] {
        assert_eq!(sys.read_int(flag, &[i]).unwrap(), 0);
        sys.write_int(flag, &[i], i * 2 + 1).unwrap();
        assert_eq!(sys.read_int(flag, &[i]).unwrap(), i * 2 + 1);
    }
    sys.write_int(flag, &[i64::MIN], 1).unwrap_err();
    sys.write_int(flag, &[i64::MAX], 1).unwrap_err();

    sys.write_int(da, &[0, 0], 11).unwrap();
    sys.write_int(da, &[1, 2], 42).unwrap();
    sys.write_int(da, &[99, 99], 7).unwrap();
    assert_eq!(sys.read_int(da, &[0, 0]).unwrap(), 11);
    assert_eq!(sys.read_int(da, &[1, 2]).unwrap(), 42);
    assert_eq!(sys.read_int(da, &[99, 99]).unwrap(), 7);
    assert_eq!(sys.read_int(da, &[2, 1]).unwrap(), 0, "row-major no transpose");

    sys.write_int(ta, &[1, 2, 3], 99).unwrap();
    sys.write_int(ta, &[99, 99, 99], -5).unwrap();
    assert_eq!(sys.read_int(ta, &[1, 2, 3]).unwrap(), 99);
    assert_eq!(sys.read_int(ta, &[1, 2, 4]).unwrap(), 0);
    assert_eq!(sys.read_int(ta, &[99, 99, 99]).unwrap(), -5);
}

#[test]
fn chara_int_and_str_dynamic_index() {
    let mut sys = SysVars::new(3);
    // 夹具预填 3 个活跃角色（对齐 C# CharacterList.Count=3）；角色位闸用活跃数。
    for _ in 0..3 {
        sys.store_mut().add_chara_slot().unwrap();
    }
    let talent = sys.resolve("TALENT").unwrap();
    let cflag = sys.resolve("CFLAG").unwrap();
    let tcvar = sys.resolve("TCVAR").unwrap();
    let callname = sys.resolve("CALLNAME").unwrap();
    let cstr = sys.resolve("CSTR").unwrap();
    let cdflag = sys.resolve("CDFLAG").unwrap();

    for (def, max) in [(talent, 1000i64), (cflag, 1000i64), (tcvar, 100i64)] {
        for &c in &[0i64, 1, 2] {
            for &i in &[0i64, max - 1] {
                sys.write_int(def, &[c, i], c * 10 + i).unwrap();
                assert_eq!(sys.read_int(def, &[c, i]).unwrap(), c * 10 + i);
            }
        }
    }

    sys.write_str(callname, &[0], ErbStr::from_str("Hero")).unwrap();
    sys.write_str(callname, &[2], ErbStr::from_str("Mage")).unwrap();
    assert_eq!(sys.read_str(callname, &[0]).unwrap(), ErbStr::from_str("Hero"));
    assert_eq!(sys.read_str(callname, &[2]).unwrap(), ErbStr::from_str("Mage"));
    assert_eq!(sys.read_str(callname, &[1]).unwrap(), ErbStr::empty());

    sys.write_str(cstr, &[1, 99], ErbStr::from_str("edge")).unwrap();
    assert_eq!(sys.read_str(cstr, &[1, 99]).unwrap(), ErbStr::from_str("edge"));
    assert_eq!(sys.read_str(cstr, &[1, 0]).unwrap(), ErbStr::empty());
    sys.write_str(cstr, &[1, 99], ErbStr::empty()).unwrap();
    assert_eq!(sys.read_str(cstr, &[1, 99]).unwrap(), ErbStr::empty());

    sys.write_int(cdflag, &[0, 0, 0], 21).unwrap();
    sys.write_int(cdflag, &[2, 0, 0], 22).unwrap();
    assert_eq!(sys.read_int(cdflag, &[0, 0, 0]).unwrap(), 21);
    assert_eq!(sys.read_int(cdflag, &[2, 0, 0]).unwrap(), 22);
}

#[test]
fn global_str_dynamic_index_and_roundtrip() {
    let mut sys = SysVars::new(3);
    let str_def = sys.resolve("STR").unwrap();
    let savestr = sys.resolve("SAVESTR").unwrap();
    let savedata_text = sys.resolve("SAVEDATA_TEXT").unwrap();
    let results = sys.resolve("RESULTS").unwrap();

    assert_eq!(sys.read_str(str_def, &[0]).unwrap(), ErbStr::empty());
    for &i in &[0i64, 1, 19_999] {
        let v = ErbStr::from_str(&format!("value-{i}"));
        sys.write_str(str_def, &[i], v.clone()).unwrap();
        assert_eq!(sys.read_str(str_def, &[i]).unwrap(), v);
    }
    assert_eq!(sys.read_str(str_def, &[12_345]).unwrap(), ErbStr::empty());

    let units = [0x0041u16, 0xD83D, 0xDE00, 0xD800, 0x0042];
    let raw = ErbStr::from_units(&units);
    sys.write_str(str_def, &[7], raw.clone()).unwrap();
    let back = sys.read_str(str_def, &[7]).unwrap();
    assert_eq!(back.units(), &units);
    assert_eq!(back, raw);

    sys.write_str(savestr, &[3], ErbStr::from_str("save")).unwrap();
    assert_eq!(sys.read_str(savestr, &[3]).unwrap(), ErbStr::from_str("save"));
    sys.write_str(results, &[0], ErbStr::from_str("r")).unwrap();
    assert_eq!(sys.read_str(results, &[0]).unwrap(), ErbStr::from_str("r"));
    sys.write_str(savedata_text, &[], ErbStr::from_str("sd")).unwrap();
    assert_eq!(sys.read_str(savedata_text, &[]).unwrap(), ErbStr::from_str("sd"));
}

#[test]
fn real_scalar_roundtrip_and_zero_dim_errors() {
    let mut sys = SysVars::new(3);
    let rf = sys.resolve("RESULTF").unwrap();
    assert_eq!(sys.read_real(rf, &[]).unwrap().bits(), 0);

    sys.write_real(rf, &[], ErbReal::from_bits(1.5f64.to_bits())).unwrap();
    assert_eq!(sys.read_real(rf, &[]).unwrap().bits(), 1.5f64.to_bits());
    sys.write_real(rf, &[], ErbReal::from_bits(0x7ff8_0000_0000_0005)).unwrap();
    assert_eq!(sys.read_real(rf, &[]).unwrap().bits(), 0x7ff8_0000_0000_0005);
    sys.write_real(rf, &[], ErbReal::from_bits((-0.0f64).to_bits())).unwrap();
    assert_eq!(sys.read_real(rf, &[]).unwrap().bits(), (-0.0f64).to_bits());

    assert_eq!(
        code_err(sys.read_real(rf, &[0])),
        "变量\"RESULTF\"不是数组却带了一个参数"
    );
    assert_eq!(
        code_err(sys.write_real(rf, &[0], ErbReal::from_bits(0))),
        "变量\"RESULTF\"不是数组却带了一个参数"
    );
}

#[test]
fn wrong_type_errors_match_store_texts() {
    let mut sys = SysVars::new(3);
    let flag = sys.resolve("FLAG").unwrap();
    let str_def = sys.resolve("STR").unwrap();
    let rf = sys.resolve("RESULTF").unwrap();
    let callname = sys.resolve("CALLNAME").unwrap();

    assert_eq!(
        code_err(sys.read_int(str_def, &[0])),
        "变量 STR 是字符串变量，不能当整数读取"
    );
    assert_eq!(
        code_err(sys.write_int(str_def, &[0], 1)),
        "变量 STR 是字符串变量，不能写入整数"
    );
    assert_eq!(
        code_err(sys.read_int(rf, &[])),
        "变量 RESULTF 是浮点变量，不能当整数读取"
    );
    assert_eq!(
        code_err(sys.write_int(rf, &[], 1)),
        "变量 RESULTF 是浮点变量，不能写入整数"
    );
    assert_eq!(
        code_err(sys.read_str(flag, &[0])),
        "变量 FLAG 是整数变量，不能当字符串读取"
    );
    assert_eq!(
        code_err(sys.write_str(flag, &[0], ErbStr::from_str("x"))),
        "变量 FLAG 是整数变量，不能写入字符串"
    );
    assert_eq!(
        code_err(sys.read_str(rf, &[])),
        "变量 RESULTF 是浮点变量，不能当字符串读取"
    );
    assert_eq!(
        code_err(sys.write_str(rf, &[], ErbStr::from_str("x"))),
        "变量 RESULTF 是浮点变量，不能写入字符串"
    );
    assert_eq!(
        code_err(sys.read_real(flag, &[0])),
        "变量 FLAG 不是浮点变量"
    );
    assert_eq!(
        code_err(sys.write_real(flag, &[0], ErbReal::from_bits(0))),
        "变量 FLAG 不是浮点变量"
    );
    // 用户变量走 user 分支：错误文本为「不是整数/字符串变量」。
    let local = sys.store().def_id("LOCAL");
    assert!(local.is_none(), "LOCAL is not a system def");
    assert_eq!(callname, sys.resolve("callname").unwrap());
}

#[test]
fn const_readonly_and_bounds_errors() {
    let mut sys = SysVars::new(3);
    // 预填 3 个活跃角色：pos0 可过角色位闸以验证 arg2 分量闸，pos3 仍 arg1 越界。
    for _ in 0..3 {
        sys.store_mut().add_chara_slot().unwrap();
    }
    let itemprice = sys.resolve("ITEMPRICE").unwrap();
    let flag = sys.resolve("FLAG").unwrap();
    let talent = sys.resolve("TALENT").unwrap();
    let cflag = sys.resolve("CFLAG").unwrap();
    let tcvar = sys.resolve("TCVAR").unwrap();
    let callname = sys.resolve("CALLNAME").unwrap();
    let cstr = sys.resolve("CSTR").unwrap();
    let cdflag = sys.resolve("CDFLAG").unwrap();
    let da = sys.resolve("DA").unwrap();
    let ta = sys.resolve("TA").unwrap();
    let str_def = sys.resolve("STR").unwrap();

    assert_eq!(sys.read_int(itemprice, &[0]).unwrap(), 0);
    assert_eq!(
        code_err(sys.write_int(itemprice, &[0], 1)),
        "变量 ITEMPRICE 是常量，不能赋值"
    );

    assert_eq!(
        code_err(sys.read_int(flag, &[10_000])),
        "数组变量\"FLAG\"的第1参数(10000)超出数组范围"
    );
    assert_eq!(
        code_err(sys.write_int(flag, &[-1], 1)),
        "数组变量\"FLAG\"的第1参数(-1)超出数组范围"
    );
    assert_eq!(
        code_err(sys.read_int(flag, &[i64::MAX])),
        "数组变量\"FLAG\"的第1参数(9223372036854775807)超出数组范围"
    );
    assert_eq!(
        code_err(sys.read_int(flag, &[i64::MIN])),
        "数组变量\"FLAG\"的第1参数(-9223372036854775808)超出数组范围"
    );
    assert_eq!(
        code_err(sys.read_int(flag, &[])),
        "变量 FLAG 需要 1 个下标（实际 0）"
    );
    assert_eq!(
        code_err(sys.read_int(flag, &[0, 0])),
        "变量 FLAG 需要 1 个下标（实际 2）"
    );

    // 角色索引先于分量索引检查（C# CheckElement / Kotlin resolveCharaPos）。
    assert_eq!(
        code_err(sys.read_int(talent, &[3, 0])),
        "角色数组变量\"TALENT\"的第1个变量(3)超出角色登记编号的最大范围"
    );
    assert_eq!(
        code_err(sys.read_int(talent, &[-1, 0])),
        "角色数组变量\"TALENT\"的第1个变量(-1)超出角色登记编号的最大范围"
    );
    assert_eq!(
        code_err(sys.read_int(talent, &[0, 1000])),
        "角色数组变量\"TALENT\"的第2个变量(1000)超出角色登记编号的最大范围"
    );
    assert_eq!(
        code_err(sys.read_int(talent, &[0, i64::MAX])),
        "角色数组变量\"TALENT\"的第2个变量(9223372036854775807)超出角色登记编号的最大范围"
    );
    assert_eq!(
        code_err(sys.read_int(talent, &[0])),
        "变量 TALENT 需要 2 个下标（实际 1）"
    );
    assert_eq!(
        code_err(sys.read_int(cflag, &[0, 1000])),
        "角色数组变量\"CFLAG\"的第2个变量(1000)超出角色登记编号的最大范围"
    );
    assert_eq!(
        code_err(sys.read_int(tcvar, &[0, 100])),
        "角色数组变量\"TCVAR\"的第2个变量(100)超出角色登记编号的最大范围"
    );
    assert_eq!(
        code_err(sys.read_str(callname, &[3])),
        "角色数组变量\"CALLNAME\"的第1个变量(3)超出角色登记编号的最大范围"
    );
    assert_eq!(
        code_err(sys.read_str(cstr, &[0, 100])),
        "角色数组变量\"CSTR\"的第2个变量(100)超出角色登记编号的最大范围"
    );
    assert_eq!(
        code_err(sys.read_int(cdflag, &[0, 1, 0])),
        "角色数组变量\"CDFLAG\"的第2个变量(1)超出角色登记编号的最大范围"
    );
    assert_eq!(
        code_err(sys.read_int(cdflag, &[0, 0, 1])),
        "角色数组变量\"CDFLAG\"的第3个变量(1)超出角色登记编号的最大范围"
    );
    assert_eq!(
        code_err(sys.read_int(cdflag, &[3, 0, 0])),
        "角色数组变量\"CDFLAG\"的第1个变量(3)超出角色登记编号的最大范围"
    );

    // 全局多维：参数号从 1 起。
    assert_eq!(
        code_err(sys.read_int(da, &[100, 0])),
        "数组变量\"DA\"的第1参数(100)超出数组范围"
    );
    assert_eq!(
        code_err(sys.read_int(da, &[0, 100])),
        "数组变量\"DA\"的第2参数(100)超出数组范围"
    );
    assert_eq!(
        code_err(sys.read_int(da, &[0])),
        "变量 DA 需要 2 个下标（实际 1）"
    );
    assert_eq!(
        code_err(sys.read_int(ta, &[0, 0, 100])),
        "数组变量\"TA\"的第3参数(100)超出数组范围"
    );
    assert_eq!(
        code_err(sys.read_str(str_def, &[20_000])),
        "数组变量\"STR\"的第1参数(20000)超出数组范围"
    );
}

#[test]
fn invalid_def_id_does_not_panic() {
    let mut sys = SysVars::new(3);
    assert_internal(sys.read_int(u32::MAX, &[]), "sysvar");
    assert_internal(sys.write_int(u32::MAX, &[], 1), "sysvar");
    assert_internal(sys.read_str(u32::MAX, &[]), "sysvar");
    assert_internal(sys.read_real(u32::MAX, &[]), "sysvar");
}

#[test]
fn zero_chara_count_bounds() {
    let sys = SysVars::new(0);
    let talent = sys.resolve("TALENT").unwrap();
    let callname = sys.resolve("CALLNAME").unwrap();
    assert_eq!(
        code_err(sys.read_int(talent, &[0, 0])),
        "角色数组变量\"TALENT\"的第1个变量(0)超出角色登记编号的最大范围"
    );
    assert_eq!(
        code_err(sys.read_str(callname, &[0])),
        "角色数组变量\"CALLNAME\"的第1个变量(0)超出角色登记编号的最大范围"
    );
    let _ = ExecErrorKind::OutOfMemory;
}
