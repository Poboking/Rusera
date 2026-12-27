//! 稀疏层按 def 分页 + legacy 兼容页的等价回归。
//!
//! 用旧单表语义模型（`SKey{family,array,pos,elem}` 两张 HashMap）随机对照新 `SparseBank`：
//! 固定口径 family=storage.tag 隔离各 def；legacy 口径 family=0 共享列号兼容桶；模式切换
//! 保留旧条目可见性；预算 Variables 用量随条目增删精确增减。

use rusera_vm_store::{
    make_def, BudgetClass, ErbStr, SKey, Storage, VariableStore,
};

struct Def {
    id: u32,
    tag: u16,
    array: u16,
    chara: bool,
    int: bool,
}

fn stride(state: &mut u64) -> u64 {
    // 确定性 LCG（Numerical Recipes 常数），不依赖 std 随机实现。
    *state = state
        .wrapping_mul(6_364_136_223_846_793_005)
        .wrapping_add(1_442_695_040_888_963_407);
    *state >> 16
}

fn model_key(def: &Def, legacy: bool, pos: i64, elem: i64) -> SKey {
    SKey {
        family: if legacy { 0 } else { def.tag },
        array: def.array,
        pos: if def.chara { pos } else { 0 },
        elem,
    }
}

#[test]
fn sparse_pages_match_legacy_shared_map_model_under_random_ops() {
    use std::collections::HashMap;

    let mut store = VariableStore::empty(2);
    store.add_chara_slot().unwrap();
    store.add_chara_slot().unwrap();
    let specs = [
        ("GINT_A", Storage::GInt1, 0u16, vec![4u32]),
        ("GINT_B", Storage::GInt1, 1, vec![4]),
        ("GSTR_A", Storage::GStr1, 0, vec![4]),
        ("GSTR_B", Storage::GStr1, 1, vec![4]),
        ("CINT_A", Storage::CInt1, 0, vec![4]),
        ("CSTR_A", Storage::CStr1, 0, vec![4]),
    ];
    let mut defs = Vec::new();
    for (name, storage, index, dims) in &specs {
        let id = store
            .try_define(make_def(*name, *storage, *index, dims, true))
            .unwrap();
        defs.push(Def {
            id,
            tag: storage.tag(),
            array: *index,
            chara: storage.is_chara(),
            int: matches!(storage, Storage::GInt1 | Storage::CInt1),
        });
    }
    let base_vars = store.usage(BudgetClass::Variables);
    let mut int_model: HashMap<SKey, i64> = HashMap::new();
    let mut str_model: HashMap<SKey, String> = HashMap::new();
    let oob = [-5i64, -4, -3, -2, -1, 4, 5, 6, 7];
    let mut seed = 0x5EED_1234_9ABC_DEF0u64;
    let mut legacy = false;
    store.set_legacy_sparse_key(false);

    for op in 0..1200u64 {
        if stride(&mut seed) % 19 == 0 {
            legacy = !legacy;
            store.set_legacy_sparse_key(legacy);
        }
        let def = &defs[(stride(&mut seed) as usize) % defs.len()];
        let elem = oob[(stride(&mut seed) as usize) % oob.len()];
        let pos = if def.chara {
            (stride(&mut seed) % 2) as i64
        } else {
            0
        };
        let idx: Vec<i64> = if def.chara {
            vec![pos, elem]
        } else {
            vec![elem]
        };
        let key = model_key(def, legacy, pos, elem);
        if def.int {
            if stride(&mut seed) % 2 == 0 {
                let want = int_model.get(&key).copied().unwrap_or(0);
                assert_eq!(
                    store.read_int_rt_def(def.id, &idx).unwrap(),
                    want,
                    "op={op} legacy={legacy} key={key:?}"
                );
            } else {
                let value = (stride(&mut seed) % 11) as i64 - 3; // 含 0（删键）
                store.write_int_rt_def(def.id, &idx, value).unwrap();
                if value == 0 {
                    int_model.remove(&key);
                } else {
                    int_model.insert(key, value);
                }
            }
        } else if stride(&mut seed) % 2 == 0 {
            let want = str_model.get(&key).map(String::as_str).unwrap_or("");
            assert_eq!(
                store.read_str_rt_def(def.id, &idx).unwrap().to_string(),
                want,
                "op={op} legacy={legacy} key={key:?}"
            );
        } else {
            let value = if stride(&mut seed) % 5 == 0 {
                String::new()
            } else {
                format!("v{op}_{}", stride(&mut seed) % 7)
            };
            store
                .write_str_rt_def(def.id, &idx, &ErbStr::from_str(&value))
                .unwrap();
            if value.is_empty() {
                str_model.remove(&key);
            } else {
                str_model.insert(key, value);
            }
        }
        let entries = (int_model.len() + str_model.len()) as u64;
        assert_eq!(
            store.usage(BudgetClass::Variables),
            base_vars + entries * 32,
            "op={op} 条目={} 预算记账必须同步",
            entries
        );
    }

    // 至少覆盖过两种模式与有效条目（防随机种子意外全空跑）。
    assert!(!int_model.is_empty() || !str_model.is_empty());
}
