//! store ↔ 文本存档 [`TextEntry`] 的共享机械映射（铁律 11）。
//!
//! Global（[`crate::text_global`]）与 Normal（[`crate::text_normal`]）两条文本链共用本模块的
//! 维度展开 / 类型转换 / registry 构建，不在各调用方散落读写副本。**scope 资格过滤**
//! （Global / Normal 顶层 / 角色）仍归 [`crate::bridge`] 的 `pub(crate)` 门面与各链模块，
//! 本模块只做「给定 def + 可选角色位置 → 条目」与「条目 → store」的纯映射。
//!
//! 权威锚点：`SaveTextFormat.kt:1552-1571`（`Tables` 按 `storage` 分经典槽）、
//! `:872-879`（`matching` 扩展段码位）、`text.rs:394-413`（Rust 1:1 移植）。

use std::collections::HashSet;

use rusera_vm_store::{ErbReal, ErbStr, Storage, VarDef, VarType, VariableStore};

use crate::bridge;
use crate::error::{ErrorKind, SaveError};
use crate::text::{
    KEY_C_INT0, KEY_C_INT1, KEY_C_INT2, KEY_C_STR0, KEY_C_STR1, KEY_C_STR2, KEY_INT0, KEY_INT1,
    KEY_INT2, KEY_INT3, KEY_STR0, KEY_STR1, KEY_STR2, KEY_STR3, SAVE_EXTENDED, TextEntry,
    TextRegistry, TextStorage, TextVarDef, TextVarType,
};

/// 从 store 定义构建文本 codec registry（只投影系统布局变量）。
///
/// 对齐 Kotlin `SaveTextFormat.write` 的 registry 语义：Kotlin `VariableRegistry` 仅由
/// `SystemLayout` 系统表构建（`VariableRegistry.kt:121-207`，`add` 私有、`:522-533`），
/// 用户 `#DIM` 变量 `registry.def()==null`，写侧 `userVars`（`SaveTextFormat.kt:396`）将其归入
/// EMU_START 后的用户段（`write_user_segment`），读侧 `read_user_segment` 无条件解析。
/// 若把 store 全量 defs（含高 index 用户 GInt1）都登记为经典 `code=0`，它们既不进 0..59
/// 经典槽也不进扩展段，会在文本 Normal/Global 档丢失（W28-L5 r9 遗留 #3）。故非系统名
/// （用户变量）不进 registry，交由用户段读写。
///
/// 经典固定槽 storage（`GInt1/GStr1/CStr0/CInt0/CInt1`）的 `code` 填 0：经典区只按
/// `storage + index` 定位（`text.rs` 的 `slot_def`），不参与 EMU_START 后扩展段 `matching`，
/// 避免同一变量被经典区与扩展段重复写出。其余系统 storage（`GInt2/GInt3/GStr0/CInt2/CStr1/Float*`）
/// 按角色位 / rank / 类型推导扩展段码（`SAVE_EXTENDED | KEY_*`）；Float 段 `matching` 只看
/// 类型与维度，码位带 `SAVE_EXTENDED` 即可。
pub(crate) fn text_registry_from_store(store: &VariableStore) -> TextRegistry {
    let system_names: HashSet<String> = rusera_vm_store::system_defs()
        .iter()
        .map(|d| d.name.to_uppercase())
        .collect();
    let mut defs = Vec::new();
    for def in store.defs() {
        if !system_names.contains(&def.name.to_uppercase()) {
            continue; // 用户变量 → EMU_START 后用户段，不进经典槽/系统扩展段 registry。
        }
        let Some(vtype) = (match def.typ {
            VarType::Int => Some(TextVarType::Int),
            VarType::Str => Some(TextVarType::Str),
            VarType::Float => Some(TextVarType::Float),
            VarType::Ref => None,
        }) else {
            continue;
        };
        let storage = match def.storage {
            Storage::GInt1 => TextStorage::GInt1,
            Storage::GStr1 => TextStorage::GStr1,
            Storage::CStr0 => TextStorage::CStr0,
            Storage::CInt0 => TextStorage::CInt0,
            Storage::CInt1 => TextStorage::CInt1,
            _ => TextStorage::Other,
        };
        let dims = bridge::def_dims(def).into_iter().map(|d| d as usize).collect();
        let code = registry_code(def, storage);
        defs.push(TextVarDef::new(
            def.name.clone(),
            code,
            vtype,
            storage,
            def.index as usize,
            dims,
            def.is_chara(),
        ));
    }
    TextRegistry::new(defs)
}

fn registry_code(def: &VarDef, storage: TextStorage) -> i32 {
    if !matches!(storage, TextStorage::Other) {
        return 0;
    }
    let ext = SAVE_EXTENDED;
    if def.is_chara() {
        match (def.typ, def.rank) {
            (VarType::Int, 0) => ext | KEY_C_INT0,
            (VarType::Int, 1) => ext | KEY_C_INT1,
            (VarType::Int, 2) => ext | KEY_C_INT2,
            (VarType::Str, 0) => ext | KEY_C_STR0,
            (VarType::Str, 1) => ext | KEY_C_STR1,
            (VarType::Str, 2) => ext | KEY_C_STR2,
            _ => ext,
        }
    } else {
        match (def.typ, def.rank) {
            (VarType::Int, 0) => ext | KEY_INT0,
            (VarType::Int, 1) => ext | KEY_INT1,
            (VarType::Int, 2) => ext | KEY_INT2,
            (VarType::Int, 3) => ext | KEY_INT3,
            (VarType::Str, 0) => ext | KEY_STR0,
            (VarType::Str, 1) => ext | KEY_STR1,
            (VarType::Str, 2) => ext | KEY_STR2,
            (VarType::Str, 3) => ext | KEY_STR3,
            _ => ext,
        }
    }
}

/// store 变量 → 文本条目。`pos=Some(p)` 用于角色变量（下标前缀 `p`）。
/// Ref 不参与变量值捕获；文本格式没有 Str 2D/3D 表示（C# `EraDataWriter.WriteExtended`
/// 对 `string[,]`/`string[,,]` 显式 `NotImplementedException`），遇到时返回分类错误，
/// 不再 `Ok(None)` 静默丢数据后报告保存成功。
pub(crate) fn store_to_text_entry(
    store: &VariableStore,
    def: &VarDef,
    pos: Option<usize>,
) -> Result<Option<TextEntry>, SaveError> {
    let Some(id) = store.def_id(&def.name) else { return Ok(None) };
    let dims = bridge::def_dims(def);
    let count = bridge::def_product(&dims)
        .map_err(|e| SaveError::new(ErrorKind::LimitExceeded, 0, format!("{}: {e}", def.name)))?;
    let read_err = |e: rusera_vm_store::StoreFault| {
        SaveError::new(ErrorKind::InvalidStructure, 0, format!("{}: {e:?}", def.name))
    };
    let idx = |flat: usize| bridge::def_indices_at(pos, &dims, flat);

    match def.typ {
        VarType::Int => {
            let mut values = Vec::with_capacity(count);
            for flat in 0..count {
                values.push(store.read_int_def(id, &idx(flat)).map_err(read_err)?);
            }
            let entry = match def.rank {
                0 => TextEntry::IntValue { key: def.name.clone(), value: values[0] },
                1 => TextEntry::IntArray1 { key: def.name.clone(), values },
                2 => TextEntry::IntArray2 {
                    key: def.name.clone(),
                    dim0: dims[0] as usize,
                    dim1: dims[1] as usize,
                    values,
                },
                _ => TextEntry::IntArray3 {
                    key: def.name.clone(),
                    dim0: dims[0] as usize,
                    dim1: dims[1] as usize,
                    dim2: dims[2] as usize,
                    values,
                },
            };
            Ok(Some(entry))
        }
        VarType::Str => {
            if def.rank > 1 {
                return Err(SaveError::new(
                    ErrorKind::UnsupportedVariableShape,
                    0,
                    format!(
                        "{}: 文本存档不支持 {} 维字符串变量（原版 WriteExtended 显式拒绝）",
                        def.name, def.rank
                    ),
                ));
            }
            let mut values = Vec::with_capacity(count);
            for flat in 0..count {
                let s = store.read_str_def(id, &idx(flat)).map_err(read_err)?;
                values.push(String::from_utf16_lossy(s.units()));
            }
            let entry = if def.rank == 0 {
                TextEntry::StrValue {
                    key: def.name.clone(),
                    value: values.into_iter().next().unwrap_or_default(),
                }
            } else {
                TextEntry::StrArray1 {
                    key: def.name.clone(),
                    values: values.into_iter().map(Some).collect(),
                }
            };
            Ok(Some(entry))
        }
        VarType::Float => {
            let mut values = Vec::with_capacity(count);
            for flat in 0..count {
                let bits = store.read_real_def(id, &idx(flat)).map_err(read_err)?.bits();
                values.push(f64::from_bits(bits));
            }
            let entry = match def.rank {
                0 => TextEntry::FloatValue { key: def.name.clone(), value: values[0] },
                1 => TextEntry::FloatArray1 { key: def.name.clone(), values },
                2 => TextEntry::FloatArray2 {
                    key: def.name.clone(),
                    dim0: dims[0] as usize,
                    dim1: dims[1] as usize,
                    values,
                },
                _ => TextEntry::FloatArray3 {
                    key: def.name.clone(),
                    dim0: dims[0] as usize,
                    dim1: dims[1] as usize,
                    dim2: dims[2] as usize,
                    values,
                },
            };
            Ok(Some(entry))
        }
        VarType::Ref => Ok(None),
    }
}

/// 文本条目 → store 写回（按目标 store 声明维度展开下标；`pos=Some(p)` 写角色行）。
/// 数组值按目标维度乘积截断，避免读回 padding 长度与目标声明不一致时越界。
pub(crate) fn text_entry_to_store(
    store: &mut VariableStore,
    id: u32,
    def: &VarDef,
    entry: &TextEntry,
    pos: Option<usize>,
) -> Result<(), SaveError> {
    let dims = bridge::def_dims(def);
    let count = bridge::def_product(&dims)
        .map_err(|e| SaveError::new(ErrorKind::LimitExceeded, 0, format!("{}: {e}", def.name)))?;
    let write_err = |e: rusera_vm_store::StoreFault| {
        SaveError::new(ErrorKind::InvalidStructure, 0, format!("{}: {e:?}", def.name))
    };
    let idx = |flat: usize| bridge::def_indices_at(pos, &dims, flat);

    match entry {
        TextEntry::IntValue { value, .. } => {
            store.write_int_def(id, &idx(0), *value).map_err(write_err)?;
        }
        TextEntry::IntArray1 { values, .. }
        | TextEntry::IntArray2 { values, .. }
        | TextEntry::IntArray3 { values, .. } => {
            for (flat, value) in values.iter().take(count).enumerate() {
                store.write_int_def(id, &idx(flat), *value).map_err(write_err)?;
            }
        }
        TextEntry::StrValue { value, .. } => {
            store.write_str_def(id, &idx(0), &ErbStr::from_str(value)).map_err(write_err)?;
        }
        TextEntry::StrArray1 { values, .. } => {
            for (flat, opt) in values.iter().take(count).enumerate() {
                let s = ErbStr::from_str(opt.as_deref().unwrap_or(""));
                store.write_str_def(id, &idx(flat), &s).map_err(write_err)?;
            }
        }
        TextEntry::FloatValue { value, .. } => {
            store
                .write_real_def(id, &idx(0), ErbReal::from_bits(value.to_bits()))
                .map_err(write_err)?;
        }
        TextEntry::FloatArray1 { values, .. }
        | TextEntry::FloatArray2 { values, .. }
        | TextEntry::FloatArray3 { values, .. } => {
            for (flat, value) in values.iter().take(count).enumerate() {
                store
                    .write_real_def(id, &idx(flat), ErbReal::from_bits(value.to_bits()))
                    .map_err(write_err)?;
            }
        }
    }
    Ok(())
}

/// 文本条目写回的分类结果（口径对齐 binary `apply_one` 写入 [`crate::bridge::ApplyReport`]）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TextEntryOutcome {
    /// 已成功写回。
    Applied,
    /// 目标 store 无此键（binary 侧入 `ApplyReport.unknown`）。
    Unknown,
    /// 禁用 / 角色位与写入位置不符 / 维度秩不符（binary 侧入 `ApplyReport.mismatched`），跳过不写。
    Mismatched,
}

/// 单条文本 entry 写回 store 并分类。Normal 顶层传 `pos=None`、角色块传 `Some(pos)`；
/// Global 仅顶层 `None`。判定对齐 binary `apply_one`（`bridge.rs`）：无键 → Unknown；
/// `is_forbid`、角色位 nesting、entry 秩与 `def.rank` 不符 → Mismatched；其余交
/// [`text_entry_to_store`] 按目标维度展开写回。
pub(crate) fn apply_text_entry(
    store: &mut VariableStore,
    entry: &TextEntry,
    pos: Option<usize>,
) -> Result<TextEntryOutcome, SaveError> {
    let key = entry.key();
    let Some(id) = store.def_id(key) else {
        return Ok(TextEntryOutcome::Unknown);
    };
    let Some(def) = store.def_by_id(id).cloned() else {
        return Ok(TextEntryOutcome::Unknown);
    };
    if def.is_forbid || def.is_chara() != pos.is_some() || entry_rank(entry) != def.rank as usize {
        return Ok(TextEntryOutcome::Mismatched);
    }
    text_entry_to_store(store, id, &def, entry, pos)?;
    Ok(TextEntryOutcome::Applied)
}

/// 文本 entry 自身的维度秩（标量 0；一维数组 1；二维 2；三维 3）。
fn entry_rank(entry: &TextEntry) -> usize {
    match entry {
        TextEntry::IntValue { .. } | TextEntry::FloatValue { .. } | TextEntry::StrValue { .. } => 0,
        TextEntry::IntArray1 { .. }
        | TextEntry::FloatArray1 { .. }
        | TextEntry::StrArray1 { .. } => 1,
        TextEntry::IntArray2 { .. } | TextEntry::FloatArray2 { .. } => 2,
        TextEntry::IntArray3 { .. } | TextEntry::FloatArray3 { .. } => 3,
    }
}

/// 文本档批量写回结果（Normal/Global 共用），字段与 binary [`crate::bridge::ApplyReport`] 对齐。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct TextApplyReport {
    pub applied: usize,
    pub unknown: Vec<String>,
    pub mismatched: Vec<String>,
}
