//! 4.981 具名系统布局（`system_defs`）的 store 端到端语义：
//! - 新实存 0 维族：`SAVEDATA_TEXT`（GStr0）、`ISASSI`/`NO`（CInt0）、`NAME`/`CALLNAME`/`NICKNAME`/`MASTERNAME`（CStr0）
//! - 具名 1D/2D/3D/角色/CSV 的尺寸、越界、只读、reset 语义
//! - `loc_*` 位置 API 与 REF 描述符对新族的覆盖
//!
//! 锚：
//! - `SystemLayout.kt:61-64`（SAVEDATA_TEXT）、`:80-84`（ISASSI/NO）、`:86-92`（NAME/CALLNAME/NICKNAME/MASTERNAME）
//! - `VariableSizes.kt`（TALENT/CFLAG=1000、JUEL/GOTJUEL=200、FLAG=10000、RANDDATA=625、STR=20000）
//! - `VariableStore.kt`（0 维角色变量 `checkFlat` 的 IsCharacterData 分支：下标个数 = rank+1，0 维即 1 个角色下标）

use rusera_vm_store::{ErbStr, Storage, StoreFault, VarType, VariableStore};

fn es(s: &str) -> ErbStr {
    ErbStr::from_str(s)
}

#[test]
fn gstr0_savedata_text_rank0_roundtrip_and_errors() {
    let mut s = VariableStore::new_system(2);
    let id = s.def_id("SAVEDATA_TEXT").expect("SAVEDATA_TEXT");
    let d = &s.defs()[id as usize];
    assert_eq!(d.storage, Storage::GStr0);
    assert_eq!(d.rank, 0);
    assert_eq!(d.typ, VarType::Str);
    assert_eq!(s.read_str("SAVEDATA_TEXT", &[]).unwrap().to_string(), "");
    s.write_str("SAVEDATA_TEXT", &[], &es("セーブ名")).unwrap();
    assert_eq!(s.read_str("SAVEDATA_TEXT", &[]).unwrap().to_string(), "セーブ名");
    // 0 维变量传 1 个下标 → ArgCount(expected 0, got 1)
    let e = s.read_str("SAVEDATA_TEXT", &[0]).unwrap_err();
    assert!(matches!(e, StoreFault::ArgCount { expected: 0, got: 1, .. }), "got {e:?}");
    // 整数通道拒绝
    let e = s.read_int("SAVEDATA_TEXT", &[]).unwrap_err();
    assert!(matches!(e, StoreFault::NotInt { actual: VarType::Str, .. }), "got {e:?}");
    // reset_values 清回空串
    s.reset_values();
    assert_eq!(s.read_str("SAVEDATA_TEXT", &[]).unwrap().to_string(), "");
}

#[test]
fn cint0_isassi_no_per_chara_scalar() {
    let mut s = VariableStore::new_system(3);
    for _ in 0..3 {
        s.add_chara_slot().unwrap();
    }
    for name in ["ISASSI", "NO"] {
        let id = s.def_id(name).expect(name);
        let d = &s.defs()[id as usize];
        assert_eq!(d.storage, Storage::CInt0);
        assert_eq!(d.rank, 0);
        assert_eq!(d.typ, VarType::Int);
        for c in 0..3usize {
            assert_eq!(s.read_int(name, &[c as i64]).unwrap(), 0);
        }
        s.write_int(name, &[1], 7).unwrap();
        assert_eq!(s.read_int(name, &[1]).unwrap(), 7);
        assert_eq!(s.read_int(name, &[2]).unwrap(), 0, "{name} 角色隔离");
        // 角色越界
        let e = s.read_int(name, &[-1]).unwrap_err();
        assert!(matches!(e, StoreFault::CharaOor { arg_no: 1, val: -1, .. }), "got {e:?}");
        let e = s.read_int(name, &[3]).unwrap_err();
        assert!(matches!(e, StoreFault::CharaOor { arg_no: 1, val: 3, .. }), "got {e:?}");
        // 0 维角色变量比 rank0 全局变量多 1 个角色下标
        let e = s.read_int(name, &[]).unwrap_err();
        assert!(matches!(e, StoreFault::ArgCount { expected: 1, got: 0, .. }), "got {e:?}");
        let e = s.read_int(name, &[0, 0]).unwrap_err();
        assert!(matches!(e, StoreFault::ArgCount { expected: 1, got: 2, .. }), "got {e:?}");
        // 错误类型通道（写越界走 CharaOor 同族）
        let e = s.read_str(name, &[0]).unwrap_err();
        assert!(matches!(e, StoreFault::NotStr { actual: VarType::Int, .. }), "got {e:?}");
    }
    let e = s.write_int("ISASSI", &[3], 1).unwrap_err();
    assert!(matches!(e, StoreFault::CharaOor { .. }), "got {e:?}");
    // reset_values 清回 0
    s.reset_values();
    assert_eq!(s.read_int("ISASSI", &[1]).unwrap(), 0);
}

#[test]
fn cstr0_name_family_per_chara_and_reset() {
    let mut s = VariableStore::new_system(4);
    for _ in 0..4 {
        s.add_chara_slot().unwrap();
    }
    for name in ["NAME", "CALLNAME", "NICKNAME", "MASTERNAME"] {
        let id = s.def_id(name).expect(name);
        let d = &s.defs()[id as usize];
        assert_eq!(d.storage, Storage::CStr0, "{name}");
        assert_eq!(d.rank, 0);
        assert_eq!(d.typ, VarType::Str);
        assert!(d.writable, "{name} 可写（Kotlin isConst=false）");
        let val = format!("{name}_1");
        s.write_str(name, &[1], &es(&val)).unwrap();
        assert_eq!(s.read_str(name, &[1]).unwrap().to_string(), val);
        assert_eq!(s.read_str(name, &[0]).unwrap().to_string(), "", "{name} 角色隔离");
        let e = s.read_str(name, &[4]).unwrap_err();
        assert!(matches!(e, StoreFault::CharaOor { arg_no: 1, val: 4, .. }), "got {e:?}");
        let e = s.write_str(name, &[-1], &es("x")).unwrap_err();
        assert!(matches!(e, StoreFault::CharaOor { arg_no: 1, val: -1, .. }), "got {e:?}");
        let e = s.read_int(name, &[0]).unwrap_err();
        assert!(matches!(e, StoreFault::NotInt { actual: VarType::Str, .. }), "got {e:?}");
    }
    s.reset_values();
    for name in ["NAME", "CALLNAME", "NICKNAME", "MASTERNAME"] {
        assert_eq!(s.read_str(name, &[1]).unwrap().to_string(), "", "{name} reset_values");
    }
}

#[test]
fn named_1d_sizes_and_readonly_within_system_layout() {
    let mut s = VariableStore::new_system(4);
    for _ in 0..4 {
        s.add_chara_slot().unwrap();
    }
    // FLAG 10000：末位可写，越界报 Oor（arg_no=1）
    s.write_int("FLAG", &[9999], 5).unwrap();
    assert_eq!(s.read_int("FLAG", &[9999]).unwrap(), 5);
    let e = s.read_int("FLAG", &[10000]).unwrap_err();
    assert!(matches!(e, StoreFault::Oor { arg_no: 1, val: 10000, .. }), "got {e:?}");
    // STR 20000；SAVESTR 100
    s.write_str("STR", &[19999], &es("tail")).unwrap();
    assert_eq!(s.read_str("STR", &[19999]).unwrap().to_string(), "tail");
    let e = s.read_str("STR", &[20000]).unwrap_err();
    assert!(matches!(e, StoreFault::Oor { .. }), "got {e:?}");
    let e = s.read_str("SAVESTR", &[100]).unwrap_err();
    assert!(matches!(e, StoreFault::Oor { .. }), "got {e:?}");
    // RANDDATA 625
    s.write_int("RANDDATA", &[624], 1).unwrap();
    assert!(matches!(s.read_int("RANDDATA", &[625]), Err(StoreFault::Oor { .. })));
    // 角色 1D：TALENT/CFLAG 1000、JUEL/GOTJUEL 200；下标 = [角色, 元素]
    for (name, size) in [("TALENT", 1000i64), ("CFLAG", 1000), ("JUEL", 200), ("GOTJUEL", 200)] {
        let id = s.def_id(name).expect(name);
        assert_eq!(s.defs()[id as usize].dims[0] as i64, size, "{name} 尺寸");
        s.write_int(name, &[2, size - 1], 9).unwrap();
        assert_eq!(s.read_int(name, &[2, size - 1]).unwrap(), 9);
        let e = s.read_int(name, &[2, size]).unwrap_err();
        assert!(
            matches!(e, StoreFault::CharaOor { arg_no: 2, val, .. } if val == size),
            "{name} 元素越界 got {e:?}"
        );
    }
    // CDFLAG [1,1]：rank2 角色 2D，下标 = [角色, 0, 0]
    s.write_int("CDFLAG", &[3, 0, 0], 11).unwrap();
    assert_eq!(s.read_int("CDFLAG", &[3, 0, 0]).unwrap(), 11);
    let e = s.read_int("CDFLAG", &[3, 1, 0]).unwrap_err();
    assert!(matches!(e, StoreFault::CharaOor { arg_no: 2, val: 1, .. }), "got {e:?}");
    // 2D/3D 具名：DA[100][100]、TA[100][100][100]
    s.write_int("DA", &[99, 99], 3).unwrap();
    assert_eq!(s.read_int("DA", &[99, 99]).unwrap(), 3);
    assert!(matches!(s.read_int("DA", &[100, 0]), Err(StoreFault::Oor { arg_no: 1, val: 100, .. })));
    s.write_int("TA", &[1, 2, 3], 4).unwrap();
    assert_eq!(s.read_int("TA", &[1, 2, 3]).unwrap(), 4);
    // ITEMPRICE 只读 + CSV 常量只读
    let e = s.write_int("ITEMPRICE", &[0], 1).unwrap_err();
    assert!(matches!(e, StoreFault::NotWritable { .. }), "got {e:?}");
    let e = s.write_str("ABLNAME", &[0], &es("x")).unwrap_err();
    assert!(matches!(e, StoreFault::NotWritable { .. }), "got {e:?}");
    assert_eq!(s.read_str("MONEYNAME", &[99]).unwrap().to_string(), "");
    // 已具名槽位不再有旧合成名（命名归一后 lookup 走新表）
    assert!(s.def_id("INT1_3").is_none(), "FLAG 已取代 INT1_3 合成名");
    assert!(matches!(s.read_int("INT1_3", &[0]), Err(StoreFault::Undefined { .. })));
}

#[test]
fn loc_api_and_ref_descriptor_cover_zero_dim_named_families() {
    let mut s = VariableStore::new_system(3);
    for _ in 0..3 {
        s.add_chara_slot().unwrap();
    }
    // 位置 API：CStr0 NAME 角色 1 → lin 0（elem_count=1），base = 1
    let name_id = s.def_id("NAME").unwrap();
    let loc = s.linearize(name_id, &[1]).unwrap();
    assert_eq!(loc.base, 1);
    s.loc_write_str(loc, 0, &es("loc")).unwrap();
    assert_eq!(s.loc_read_str(loc, 0).unwrap().to_string(), "loc");
    assert!(matches!(s.loc_read_str(loc, 1), Err(StoreFault::Oor { .. })));

    // GStr0 SAVEDATA_TEXT：base=0，可走 loc_*
    let sd_id = s.def_id("SAVEDATA_TEXT").unwrap();
    let sd = s.linearize(sd_id, &[]).unwrap();
    s.loc_write_str(sd, 0, &es("save")).unwrap();
    assert_eq!(s.loc_read_str(sd, 0).unwrap().to_string(), "save");

    // CInt0 NO 角色 2 → base 2
    let no_id = s.def_id("NO").unwrap();
    let no = s.linearize(no_id, &[2]).unwrap();
    s.loc_write_int(no, 0, 3).unwrap();
    assert_eq!(s.loc_read_int(no, 0).unwrap(), 3);
    assert_eq!(s.read_int("NO", &[2]).unwrap(), 3);

    // REF 描述符：bind_ref 允许以新 0 维族为目标；拒绝 Forbid 目标
    let ref_id = s.define_ref_var("MYREF", 1).unwrap();
    let rloc = s.linearize(ref_id, &[0]).unwrap();
    s.loc_bind_ref(rloc, loc).unwrap();
    assert!(matches!(s.loc_read_ref(rloc, 0), rusera_vm_store::RefVal::Target(t) if t == loc));
    s.loc_bind_ref(rloc, no).unwrap();
    s.loc_bind_ref(rloc, sd).unwrap();
    let fb_id = s.def_id("FORBID_VAR").unwrap();
    let fb = rusera_vm_store::VarLoc { def: fb_id, base: 0, dims: [0; 3], rank: 0 };
    assert!(matches!(s.loc_bind_ref(rloc, fb), Err(StoreFault::BadRef)));
    // 目标越界（NAME 角色 3 不存在，但用合法 loc 手造超 bank 的 base）
    let mut bad = loc;
    bad.base = 3;
    assert!(matches!(s.loc_bind_ref(rloc, bad), Err(StoreFault::BadRef)));
}
