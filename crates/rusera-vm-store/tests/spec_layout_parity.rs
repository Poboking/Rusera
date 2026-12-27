//! spec 侧布局金样对拍（`tests/data/variables_spec_golden.tsv`）。
//!
//! 金样由 `gen/gen_variables_spec.py` 从 `specs/variables.yaml` 导出（不手抄）；
//! 脚本 `--check` 再与 Kotlin 金样 `system_layout_golden.tsv` 逐字段对拍。
//!
//! 断言：
//! 1. `named_system_defs()` 的 161 条具名 def 与 yaml 导出金样逐字段、逐顺序相等
//!    （name/storage/index/typ/rank/dims/writable/global/savedata/pseudo）。
//! 2. `int1d_default()/str1d_default()/chara_int1d_default()` 的具名槽位默认长度与
//!    yaml `integer_arrays/string_arrays/character_vars.int_1d` 一致。
//! 3. `MAX_DATA[29]` 与 `ConstantData.cs:173-201` 一致；`csv_const_name(slot)` 的
//!    28 个槽位映射与 yaml `csv_constants` 注册名一致，槽 10 无名字。
//!
//! yaml 自身勘误（脚本内注明锚点，见 `TODO(verify)`）：
//! - `integer_arrays.index` 对 TIME..BOUGHT 与 A..Z 的 32 项写成连续序号；C#
//!   `VariableCode.cs:43-86`（NOTUSE 占位）与 Kotlin `SystemLayout.kt:14-55` 的
//!   运行期 index 为 TIME22..BOUGHT27、A30..Z55。
//! - `errata` 4 条 saved 修正（STR/TSTR/CDFLAG/SAVEDATA_TEXT，variables.yaml:262-271）。
//! - `default_sizes.csv_maxdata` prose 的部分值与 C# 不一致（如 EQUIP/TEQUIP），
//!   以 `ConstantData.cs:173-201` 为准。
//! - 伪变量 `RAND` rank=1（Kotlin 金样/VariableCode ARRAY_1D）。

use rusera_vm_store::layout_generated::PSEUDO;
use rusera_vm_store::{
    chara_int1d_default, csv_const_name, int1d_default, named_system_defs, str1d_default,
    PseudoKind, Storage, VarType, MAX_DATA,
};
use std::collections::BTreeMap;
use std::path::PathBuf;

fn golden_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("data")
        .join("variables_spec_golden.tsv")
}

fn storage_of(s: &str) -> Storage {
    match s {
        "GInt1" => Storage::GInt1,
        "GInt2" => Storage::GInt2,
        "GInt3" => Storage::GInt3,
        "GStr1" => Storage::GStr1,
        "GStr0" => Storage::GStr0,
        "CInt0" => Storage::CInt0,
        "CInt1" => Storage::CInt1,
        "CInt2" => Storage::CInt2,
        "CStr0" => Storage::CStr0,
        "CStr1" => Storage::CStr1,
        "Csv" => Storage::Csv,
        "LocalInt" => Storage::LocalInt,
        "LocalStr" => Storage::LocalStr,
        "LocalFloat" => Storage::LocalFloat,
        "Float0" => Storage::Float0,
        "Pseudo" => Storage::Pseudo,
        other => panic!("spec golden storage {other} 未知"),
    }
}

fn typ_of(s: &str) -> VarType {
    match s {
        "Int" => VarType::Int,
        "Str" => VarType::Str,
        "Float" => VarType::Float,
        other => panic!("spec golden typ {other} 未知"),
    }
}

fn pseudo_of(s: &str) -> Option<PseudoKind> {
    if s.is_empty() {
        return None;
    }
    for &(_, _, k) in PSEUDO {
        if k.symbol() == s {
            return Some(k);
        }
    }
    match s {
        "GAMEBASE_STR" => Some(PseudoKind::GameBaseStr),
        "GAMEBASE_INT" => Some(PseudoKind::GameBaseInt),
        other => panic!("spec golden pseudo {other} 未知"),
    }
}

#[test]
fn spec_yaml_defs_match_named_system_defs_in_order_and_fields() {
    let text = std::fs::read_to_string(golden_path()).expect("read variables_spec_golden.tsv");
    let mut rows: Vec<Vec<String>> = Vec::new();
    for line in text.lines() {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let cols: Vec<String> = line.split('\t').map(str::to_string).collect();
        if cols[0] == "def" {
            rows.push(cols);
        }
    }
    let defs = named_system_defs();
    assert_eq!(rows.len(), 161, "yaml 导出 def 条数应为 161");
    assert_eq!(defs.len(), rows.len(), "named_system_defs 条数应与 yaml 金样一致");

    for (i, (r, d)) in rows.iter().zip(defs.iter()).enumerate() {
        assert_eq!(r.len(), 13, "def 行字段数: {:?}", r);
        assert_eq!(d.name, r[1], "第 {i} 条 name");
        assert_eq!(d.storage, storage_of(&r[2]), "{} storage", d.name);
        assert_eq!(d.index, r[3].parse::<u16>().unwrap(), "{} index", d.name);
        assert_eq!(d.typ, typ_of(&r[4]), "{} typ", d.name);
        assert_eq!(d.rank, r[5].parse::<u8>().unwrap(), "{} rank", d.name);
        for (k, col) in [6usize, 7, 8].into_iter().enumerate() {
            assert_eq!(
                d.dims[k],
                r[col].parse::<u32>().unwrap(),
                "{} dims[{k}]",
                d.name
            );
        }
        assert_eq!(d.writable, r[9] == "1", "{} writable", d.name);
        assert_eq!(d.global, r[10] == "1", "{} global", d.name);
        assert_eq!(d.savedata, r[11] == "1", "{} savedata", d.name);
        assert_eq!(d.pseudo, pseudo_of(&r[12]), "{} pseudo", d.name);
    }
}

#[test]
fn spec_yaml_default_sizes_match_default_tables() {
    let text = std::fs::read_to_string(golden_path()).expect("read variables_spec_golden.tsv");
    let i1 = int1d_default();
    let s1 = str1d_default();
    let c1 = chara_int1d_default();
    let mut n = 0usize;
    let mut seen = 0usize;
    for line in text.lines() {
        let c: Vec<&str> = line.split('\t').collect();
        if c.len() != 4 || c[0] != "default" {
            continue;
        }
        let idx: usize = c[2].parse().unwrap();
        let want: u32 = c[3].parse().unwrap();
        match c[1] {
            "int1D" => assert_eq!(i1[idx], want, "int1D[{idx}]"),
            "str1D" => assert_eq!(s1[idx], want, "str1D[{idx}]"),
            "charaInt1D" => assert_eq!(c1[idx], want, "charaInt1D[{idx}]"),
            other => panic!("未知 default 族 {other}"),
        }
        seen += 1;
        n += 1;
    }
    assert_eq!(n, seen);
    // 覆盖：55 个具名 int1D + 5 个具名 str1D + 21 个具名 charaInt1D
    assert_eq!(n, 55 + 5 + 21);
}

#[test]
fn spec_yaml_maxdata_and_csv_const_slots_match_csharp_source() {
    let text = std::fs::read_to_string(golden_path()).expect("read variables_spec_golden.tsv");
    let mut maxdata = vec![None; 29];
    let mut csvlen: BTreeMap<u16, (String, u32)> = BTreeMap::new();
    for line in text.lines() {
        let c: Vec<&str> = line.split('\t').collect();
        if c.len() == 3 && c[0] == "maxdata" {
            maxdata[c[1].parse::<usize>().unwrap()] = Some(c[2].parse::<u32>().unwrap());
        }
        if c.len() == 4 && c[0] == "csvlen" {
            csvlen.insert(
                c[1].parse::<u16>().unwrap(),
                (c[2].to_string(), c[3].parse::<u32>().unwrap()),
            );
        }
    }
    assert_eq!(maxdata.len(), 29);
    for (slot, want) in maxdata.iter().enumerate() {
        assert_eq!(MAX_DATA[slot], want.expect("maxdata 行齐全"), "MAX_DATA[{slot}]");
    }
    assert_eq!(csvlen.len(), 28, "28 个 CSV 常量名（槽 10 STR 无常量名）");
    for (slot, (name, len)) in &csvlen {
        assert_eq!(csv_const_name(*slot as usize).as_deref(), Some(name.as_str()), "csv slot {slot}");
        assert_eq!(*len, MAX_DATA[*slot as usize], "csv slot {slot} len == MAX_DATA");
    }
    assert_eq!(csv_const_name(10), None);
}
