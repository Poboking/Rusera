//! 4.981 变量布局全量对拍（Kotlin 金样 `tests/data/system_layout_golden.tsv`，由
//! `gen/gen_variable_layout.py` 从 `SystemLayout.kt`/`VariableCode.kt`/`VariableSizes.kt` 导出）。
//!
//! 断言：
//! 1. `named_system_defs()` 与 Kotlin `VariableRegistry` 的 161 个具名 def 逐字段相等（顺序、名字、
//!    storage、index、code、typ、rank、dims、writable、global、savedata、pseudo、keyword）。
//! 2. `MAX_DATA`/`CSV_FILES`/`KEYWORDS` 与金样逐项相等。
//! 3. `system_defs()`（store 实存列，203 行）对每个 `has_store_columns()` 的具名 def 逐字段覆盖、
//!    合成名仅落在 Kotlin 未具名的槽位（`INT1_20/21/28/29/56..59/61/62`、`CSV_10`）。
//! 4. 关键槽位抽查（TALENT 1000、CFLAG 1000、ITEMPRICE 1000 只读、STR 20000、RANDDATA 625）。

use rusera_vm_store::layout_generated::{
    CSV_CONSTS, CSV_FILES, KEYWORDS,
};
use rusera_vm_store::{
    code_low_index, csv_const_name, named_system_defs, system_defs, KeywordSpec, NamedVarDef,
    PseudoKind, Storage, VarType, MAX_DATA,
};
use std::collections::HashMap;
use std::path::PathBuf;

fn golden_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("data")
        .join("system_layout_golden.tsv")
}

fn map_storage(s: &str) -> Storage {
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
        other => panic!("golden storage {other} 不在映射表"),
    }
}

fn map_typ(s: &str) -> VarType {
    match s {
        "Int" => VarType::Int,
        "Str" => VarType::Str,
        "Float" => VarType::Float,
        other => panic!("golden typ {other} 不在映射表"),
    }
}

fn map_pseudo(s: &str) -> Option<PseudoKind> {
    if s.is_empty() {
        return None;
    }
    // 用 `symbol()` 反查，确保枚举的符号名与 Kotlin PseudoKind 名一字不差。
    for &(n, _, k) in rusera_vm_store::layout_generated::PSEUDO {
        let _ = n;
        if k.symbol() == s {
            return Some(k);
        }
    }
    match s {
        "GAMEBASE_STR" => Some(PseudoKind::GameBaseStr),
        "GAMEBASE_INT" => Some(PseudoKind::GameBaseInt),
        other => panic!("golden pseudo {other} 未知"),
    }
}

struct GoldenDef {
    name: String,
    storage: Storage,
    index: u16,
    code: u32,
    typ: VarType,
    rank: u8,
    dims: [u32; 3],
    writable: bool,
    global: bool,
    savedata: bool,
    pseudo: Option<PseudoKind>,
    keyword: Option<KeywordSpec>,
}

struct Golden {
    defs: Vec<GoldenDef>,
    csvfiles: Vec<(usize, String)>,
    keywords: Vec<(String, String, i32, bool)>,
}

fn load_golden() -> Golden {
    let text = std::fs::read_to_string(golden_path()).expect("读 golden TSV");
    let mut defs = Vec::new();
    let mut csvfiles = Vec::new();
    let mut keywords = Vec::new();
    for line in text.lines() {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let c: Vec<&str> = line.split('\t').collect();
        match c[0] {
            "def" => {
                assert_eq!(c.len(), 17, "def 行 17 列: {line}");
                let b = |s: &str| -> bool {
                    match s {
                        "1" => true,
                        "0" => false,
                        other => panic!("bool 列 {other}"),
                    }
                };
                let kw = if c[14] == "-" {
                    assert_eq!(c[15], "-1");
                    None
                } else {
                    Some(KeywordSpec {
                        table: Box::leak(c[14].to_string().into_boxed_str()),
                        dim: c[15].parse().unwrap(),
                        by_dim: b(c[16]),
                    })
                };
                defs.push(GoldenDef {
                    name: c[1].to_string(),
                    storage: map_storage(c[2]),
                    index: c[3].parse().unwrap(),
                    code: c[4].parse().unwrap(),
                    typ: map_typ(c[5]),
                    rank: c[6].parse().unwrap(),
                    dims: [c[7].parse().unwrap(), c[8].parse().unwrap(), c[9].parse().unwrap()],
                    writable: b(c[10]),
                    global: b(c[11]),
                    savedata: b(c[12]),
                    pseudo: map_pseudo(c[13]),
                    keyword: kw,
                });
            }
            "csvfile" => {
                csvfiles.push((c[1].parse().unwrap(), c[2].to_string()));
            }
            "keyword" => {
                keywords.push((
                    c[1].to_string(),
                    c[2].to_string(),
                    c[3].parse().unwrap(),
                    c[4] == "1",
                ));
            }
            other => panic!("golden 未知 kind {other}"),
        }
    }
    Golden { defs, csvfiles, keywords }
}

fn rust_def_to_named(d: &NamedVarDef) -> GoldenDef {
    GoldenDef {
        name: d.name.clone(),
        storage: d.storage,
        index: d.index,
        code: d.code,
        typ: d.typ,
        rank: d.rank,
        dims: d.dims,
        writable: d.writable,
        global: d.global,
        savedata: d.savedata,
        pseudo: d.pseudo,
        keyword: d.keyword,
    }
}

#[test]
fn named_defs_equal_kotlin_registry_golden_161() {
    let g = load_golden();
    assert_eq!(g.defs.len(), 161, "Kotlin VariableRegistry 具名 def 数");
    let r = named_system_defs();
    assert_eq!(r.len(), g.defs.len(), "named_system_defs().len()");
    for (i, (got, want)) in r.iter().map(|d| rust_def_to_named(d)).zip(g.defs.iter()).enumerate() {
        assert_eq!(got.name, want.name, "第 {i} 行 name（注册顺序）");
        assert_eq!(got.storage, want.storage, "{} storage", got.name);
        assert_eq!(got.index, want.index, "{} index", got.name);
        assert_eq!(got.code, want.code, "{} code", got.name);
        assert_eq!(got.typ, want.typ, "{} typ", got.name);
        assert_eq!(got.rank, want.rank, "{} rank", got.name);
        assert_eq!(got.dims, want.dims, "{} dims", got.name);
        assert_eq!(got.writable, want.writable, "{} writable", got.name);
        assert_eq!(got.global, want.global, "{} global", got.name);
        assert_eq!(got.savedata, want.savedata, "{} savedata", got.name);
        assert_eq!(got.pseudo, want.pseudo, "{} pseudo", got.name);
        assert_eq!(got.keyword, want.keyword, "{} keyword", got.name);
    }
}

#[test]
fn csv_files_keywords_and_max_data_equal_golden() {
    let g = load_golden();
    assert_eq!(CSV_FILES.len(), 29);
    assert_eq!(g.csvfiles.len(), 29);
    for (slot, (got, (gs, gf))) in CSV_FILES.iter().zip(g.csvfiles.iter()).enumerate() {
        assert_eq!(*got, gf.as_str(), "CSV 文件名 slot {slot}");
        assert_eq!(slot, *gs);
    }
    assert_eq!(KEYWORDS.len(), 42);
    assert_eq!(g.keywords.len(), 42);
    let mut got_kw: Vec<(String, String, i32, bool)> = KEYWORDS
        .iter()
        .map(|&(name, table, dim, by_dim)| (name.to_string(), table.to_string(), dim, by_dim))
        .collect();
    let mut want_kw = g.keywords.clone();
    got_kw.sort();
    want_kw.sort();
    assert_eq!(got_kw, want_kw, "KEYWORDS 表");

    // MAX_DATA（VariableSizes.kt maxDataList 29 项）逐项写死金样，防手改漂移。
    let want = [
        100u32, 100, 1000, 200, 1000, 100, 1000, 100, 1000, 100, 20000, 100, 100, 10000, 1000, 1000,
        100, 100, 1000, 1, 1, 20000, 100, 100, 1000, 100, 100, 100, 100,
    ];
    assert_eq!(MAX_DATA, want);
    assert_eq!(MAX_DATA.iter().sum::<u32>(), 59702);
}

#[test]
fn system_defs_cover_all_named_store_defs_and_synthetic_only_for_unnamed_slots() {
    let named = named_system_defs();
    let sys = system_defs();
    // 204 = 具名且 has_store_columns 的行 127 + 合成槽位 76（INT1 10 + STR1 2 + CINT1 63 + CSV_10 1）
    //     + FORBID_VAR 1。
    assert_eq!(sys.len(), 204);

    let mut by_name: HashMap<&str, &rusera_vm_store::VarDef> = HashMap::new();
    for d in &sys {
        assert!(by_name.insert(d.name.as_str(), d).is_none(), "重名 {}", d.name);
    }
    let mut named_store = 0usize;
    for n in &named {
        if !n.storage.has_store_columns() {
            assert!(by_name.get(n.name.as_str()).is_none(), "{} 不该落 store 列", n.name);
            continue;
        }
        named_store += 1;
        let s = by_name
            .get(n.name.as_str())
            .unwrap_or_else(|| panic!("system_defs 缺具名 def {}", n.name));
        assert_eq!(s.storage, n.storage, "{} storage", n.name);
        assert_eq!(s.index, n.index, "{} index", n.name);
        assert_eq!(s.typ, n.typ, "{} typ", n.name);
        let mut want_dims = [0u32; 3];
        for i in 0..n.rank as usize {
            want_dims[i] = n.dims[i];
        }
        assert_eq!(s.dims, want_dims, "{} dims (named {:?} rank {})", n.name, n.dims, n.rank);
        assert_eq!(s.rank, n.rank, "{} rank", n.name);
        assert_eq!(s.writable, n.writable, "{} writable", n.name);
        assert_eq!(s.is_forbid, false);
    }
    assert_eq!(named_store, 127, "具名且实存的 def 数");
    assert_eq!(by_name.len() - named_store - 1, 76, "合成槽位数（INT1 10 + STR1 2 + CINT1 63 + CSV_10）");
    // 空槽抽查：INT1 未具名槽位为 20/21/28/29/56..59/61/62（slot 61/62 为 LOCAL/ARG 局部槽不落 store，
    // 这里保留原 API 65 列）；CSV_10 为 STR.CSV 槽。
    for k in [20usize, 21, 28, 29, 56, 57, 58, 59, 61, 62] {
        let name = format!("INT1_{k}");
        assert!(by_name.contains_key(name.as_str()), "合成 {name}");
    }
    for k in [3usize, 4] {
        assert!(by_name.contains_key(format!("STR1_{k}").as_str()), "合成 STR1_{k}");
    }
    for k in 21..84usize {
        assert!(by_name.contains_key(format!("CINT1_{k}").as_str()), "合成 CINT1_{k}");
    }
    assert!(by_name.contains_key("CSV_10"));
    assert!(by_name.contains_key("RESULTF"));
    assert_eq!(by_name["RESULTF"].storage, Storage::Float0);
    assert_eq!(by_name["RESULTF"].rank, 0);
    // 具名行抽查
    assert_eq!(by_name["TALENT"].dims[0], 1000);
    assert_eq!(by_name["CFLAG"].dims[0], 1000);
    assert_eq!(by_name["JUEL"].dims[0], 200);
    assert_eq!(by_name["GOTJUEL"].dims[0], 200);
    assert_eq!(by_name["ITEMPRICE"].dims[0], 1000);
    assert!(!by_name["ITEMPRICE"].writable);
    assert_eq!(by_name["FLAG"].dims[0], 10000);
    assert_eq!(by_name["RANDDATA"].dims[0], 625);
    assert_eq!(by_name["STR"].dims[0], 20000);
    assert_eq!((by_name["CDFLAG"].dims[0], by_name["CDFLAG"].dims[1]), (1, 1));
    // 新实存 0 维族
    assert_eq!(by_name["SAVEDATA_TEXT"].storage, Storage::GStr0);
    assert_eq!(by_name["NAME"].storage, Storage::CStr0);
    assert_eq!(by_name["ISASSI"].storage, Storage::CInt0);
    assert_eq!(by_name["ISASSI"].rank, 0);
    assert!(by_name["CALLNAME"].writable);
    // 具名但非实存的局部/伪变量不出现在 store 列
    for n in ["LOCAL", "ARG", "LOCALS", "ARGS", "LOCALF", "ARGF", "RAND", "CHARANUM", "RESULT"] {
        let nd = named.iter().find(|d| d.name == n).unwrap();
        if nd.storage.has_store_columns() {
            continue;
        }
        assert!(!by_name.contains_key(n), "{n} 不应落 store 列");
    }
    // 逐族计数
    let cnt = |st: Storage| sys.iter().filter(|d| d.storage == st).count();
    assert_eq!(cnt(Storage::GInt1), 65);
    assert_eq!(cnt(Storage::GStr1), 7);
    assert_eq!(cnt(Storage::GStr0), 1);
    assert_eq!(cnt(Storage::GInt2), 6);
    assert_eq!(cnt(Storage::GInt3), 2);
    assert_eq!(cnt(Storage::CInt1), 84);
    assert_eq!(cnt(Storage::CStr1), 1);
    assert_eq!(cnt(Storage::CInt2), 1);
    assert_eq!(cnt(Storage::CInt0), 2);
    assert_eq!(cnt(Storage::CStr0), 4);
    assert_eq!(cnt(Storage::Csv), 29);
    assert_eq!(cnt(Storage::Float0), 1);
    assert_eq!(cnt(Storage::Forbid), 1);
}

#[test]
fn csv_const_name_matches_golden_slots() {
    let g = load_golden();
    let csv_defs: Vec<&GoldenDef> = g.defs.iter().filter(|d| d.storage == Storage::Csv).collect();
    assert_eq!(csv_defs.len(), 28);
    for d in &csv_defs {
        assert_eq!(csv_const_name(d.index as usize), Some(d.name.as_str()), "CSV slot {}", d.index);
    }
    assert_eq!(csv_const_name(10), None);
    assert!(CSV_CONSTS.iter().any(|&(n, c)| n == "MONEYNAME" && code_low_index(c) == 28));
}
