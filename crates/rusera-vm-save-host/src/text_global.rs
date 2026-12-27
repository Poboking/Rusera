//! 文本 `global.sav`（`systemSaveInBinary=false`）store ↔ [`TextSaveData`] 全链。
//!
//! 权威锚点：
//! - Kotlin `SaveTextFormat.kt:423-424`（Global 写：`GInt1#63` 聚合 int 数组 + `GStr1#5` 聚合 str 数组）、
//!   `:682-687`（Global 读回同两槽）、`:531-547`（Rust 移植写分支）、`:1082-1118`（读分支）。
//! - C# `VariableEvaluator.cs:2495-2504`（文本 `SaveGlobal`：unique/version/`SaveGlobalToStream`/`EmuStart`/1808 段）。
//!
//! 设计：
//! - 变量数据经 `rusera_vm_store::VariableStore` 现有 pub 读/写 API 获取，**不改 store crate**；
//!   资格过滤、维度/下标展开复用 [`crate::bridge`] 的 `pub(crate)` 门面（铁律 11，不复制副本）。
//! - Global 文本档结构极简：两个系统聚合槽（`GLOBAL`/`GLOBALS`）+ `__EMUERA_1808_STRAT__` 后的用户扩展段。
//!   registry 只登记这两个槽（writer/reader 按 `storage+index` 定位）；普通用户变量不进 registry，
//!   因而落入 EMU_START 后的 user segment（与 `write_text` 的 `registry.def(key).is_none()` 分流一致）。
//! - 本轮承载 Int（rank0-3）与 Str（rank0-1）；Classic6 默认段不含 Float 段（`user_kinds` 无 Flt），
//!   Str rank2/3 在 `write_extended` 为空操作，故这些形态跳过（不造假成功）。Float9 段集由
//!   [`TextReadOptions`]/[`TextWriteOptions`] 的 `segments` 透传（codec 见 [`crate::text`]），
//!   读 PC 4.981 档经 [`load_text_global_checked`] 显式传 `Float9`。

use rusera_vm_store::{Storage, VarType, VariableStore};

use crate::bridge::{self, ApplyReport, BridgeOptions, SaveMeta};
use crate::error::{ErrorKind, SaveError};
use crate::text::{
    read_text, write_text, TextFileKind, TextReadOptions, TextRegistry, TextSaveData,
    TextStorage, TextVarDef, TextVarType, TextWriteOptions,
};
use crate::text_store_map;
use crate::{check_version, unique_code_equal_to, GameBaseData};

/// 与 `text.rs` 私有常量同值（Kotlin `SaveTextFormat.kt:342-343`）。
const GLOBAL_INT_SLOT: usize = 63;
const GLOBALS_STR_SLOT: usize = 5;

/// 从 store 投影 Global 文本档 registry：仅 `GInt1#63`=`GLOBAL`、`GStr1#5`=`GLOBALS` 两聚合槽。
///
/// `code` 填 0：Global 分支的 writer/reader 不消费 `code` 位掩码（仅 Normal 分支 `matching` 用），
/// 槽位定位只看 `storage`+`index`。
pub fn global_text_registry(store: &VariableStore) -> TextRegistry {
    let mut defs = Vec::new();
    for def in store.defs() {
        let hit = match (def.storage, def.typ, def.index as usize) {
            (Storage::GInt1, VarType::Int, GLOBAL_INT_SLOT) => {
                Some((TextStorage::GInt1, GLOBAL_INT_SLOT, TextVarType::Int))
            }
            (Storage::GStr1, VarType::Str, GLOBALS_STR_SLOT) => {
                Some((TextStorage::GStr1, GLOBALS_STR_SLOT, TextVarType::Str))
            }
            _ => None,
        };
        if let Some((storage, slot, vtype)) = hit {
            let dims = bridge::def_dims(def).into_iter().map(|d| d as usize).collect();
            defs.push(TextVarDef::new(
                def.name.clone(),
                0,
                vtype,
                storage,
                slot,
                dims,
                false,
            ));
        }
    }
    TextRegistry::new(defs)
}

/// 捕获 Global 文本档为 [`TextSaveData`]（不编码）。
pub fn capture_text_global(
    store: &VariableStore,
    meta: &SaveMeta,
    bridge_options: &BridgeOptions,
    options: &TextWriteOptions,
) -> Result<TextSaveData, SaveError> {
    let mut variables = Vec::new();
    for def in bridge::global_saved_defs(store, bridge_options) {
        // Classic6 Global 没有 Float 段；Float9（4.981）由 writer/reader 的 Flt0..Flt3
        // 真正承载，因此必须按本次写选项放行，不能再按旧段集条件整类跳过。
        if def.typ == VarType::Float
            && options.segments == crate::text::TextExtensionSegments::Classic6
        {
            continue;
        }
        // Str 2D/3D 由共享映射显式报 UnsupportedVariableShape，不在此静默 continue。
        if let Some(entry) = text_store_map::store_to_text_entry(store, def, None)? {
            variables.push(entry);
        }
    }
    Ok(TextSaveData {
        file_type: TextFileKind::Global,
        unique_code: meta.unique_code,
        script_version: meta.script_version,
        text: String::new(),
        characters: Vec::new(),
        variables,
    })
}

/// 捕获并经 [`write_text`] 编码为文本字节（UTF-8/BOM 由 `options.charset/write_bom` 决定）。
pub fn capture_text_global_bytes(
    store: &VariableStore,
    meta: &SaveMeta,
    bridge_options: &BridgeOptions,
    options: &TextWriteOptions,
) -> Result<Vec<u8>, SaveError> {
    let data = capture_text_global(store, meta, bridge_options, options)?;
    let registry = global_text_registry(store);
    write_text(&data, &registry, options)
}

/// 无门控写回核心：读文本 Global 档、校验类别并写回 store。
///
/// 与 binary `SaveBridge::apply` 对称——unique/version 门控属装载层（见 [`load_text_global`]），
/// 桥门面统一分派时不重复门控。未知键跳过不致命。
pub(crate) fn apply_text_global(
    bytes: &[u8],
    store: &mut VariableStore,
    read_options: &TextReadOptions,
) -> Result<text_store_map::TextApplyReport, SaveError> {
    let registry = global_text_registry(store);
    let data = read_text(bytes, &registry, TextFileKind::Global, read_options)?;
    require_global_kind(&data)?;
    apply_global_data(&data, store)
}

fn require_global_kind(data: &TextSaveData) -> Result<(), SaveError> {
    if data.file_type != TextFileKind::Global {
        return Err(SaveError::new(
            ErrorKind::WrongFileType,
            0,
            "文本档类别不是 Global",
        ));
    }
    Ok(())
}

/// 把已解析的 Global 文本数据写回 store（顶层 `pos=None`）。
/// 未知 / 不匹配键经 [`text_store_map::apply_text_entry`] 分类收集，与 binary `ApplyReport` 对齐。
fn apply_global_data(
    data: &TextSaveData,
    store: &mut VariableStore,
) -> Result<text_store_map::TextApplyReport, SaveError> {
    let mut report = text_store_map::TextApplyReport::default();
    for entry in &data.variables {
        match text_store_map::apply_text_entry(store, entry, None)? {
            text_store_map::TextEntryOutcome::Applied => report.applied += 1,
            text_store_map::TextEntryOutcome::Unknown => report.unknown.push(entry.key().to_string()),
            text_store_map::TextEntryOutcome::Mismatched => {
                report.mismatched.push(entry.key().to_string())
            }
        }
    }
    Ok(report)
}

/// 读回文本 Global 档并应用到 store；内部完成类别 / UniqueCode / Version 门控
/// （与 binary 路径共用 [`unique_code_equal_to`]/[`check_version`]，不复制判定）。
///
/// 返回与 binary `ApplyReport` 同形的完整分类；未知键（store 无此 def）跳过不致命。
pub fn load_text_global_checked(
    bytes: &[u8],
    store: &mut VariableStore,
    game_base: &GameBaseData,
    read_options: &TextReadOptions,
) -> Result<ApplyReport, SaveError> {
    let registry = global_text_registry(store);
    let data = read_text(bytes, &registry, TextFileKind::Global, read_options)?;
    require_global_kind(&data)?;
    if !unique_code_equal_to(game_base, data.unique_code) {
        return Err(SaveError::new(
            ErrorKind::UniqueCodeMismatch,
            0,
            "Global 文本档 UniqueCode 不符",
        ));
    }
    if !check_version(game_base, data.script_version, None) {
        return Err(SaveError::new(
            ErrorKind::UnsupportedVersion,
            0,
            "Global 文本档版本门未过",
        ));
    }
    let report = apply_global_data(&data, store)?;
    Ok(ApplyReport {
        applied: report.applied,
        unknown: report.unknown,
        mismatched: report.mismatched,
        character_blocks: 0,
    })
}

/// 兼容门面：Classic6 段集（门控 + 写回同 [`load_text_global_checked`]）。
pub fn load_text_global(
    bytes: &[u8],
    store: &mut VariableStore,
    game_base: &GameBaseData,
) -> Result<usize, SaveError> {
    Ok(load_text_global_checked(bytes, store, game_base, &TextReadOptions::default())?.applied)
}

// store↔TextEntry 双向映射已抽至 [`crate::text_store_map`]（Global/Normal 共用，铁律 11）。

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text::TextEntry;
    use rusera_vm_store::ErbStr;

    #[test]
    fn text_global_roundtrip_int_and_str_slots() {
        let mut src = VariableStore::new_system(1);
        let gid = src.def_id("GLOBAL").expect("GLOBAL sysvar def");
        src.write_int_def(gid, &[0], 111).unwrap();
        src.write_int_def(gid, &[1], 222).unwrap();
        let sid = src.def_id("GLOBALS").expect("GLOBALS sysvar def");
        src.write_str_def(sid, &[0], &ErbStr::from_str("hello")).unwrap();

        let bytes = capture_text_global_bytes(
            &src,
            &SaveMeta::default(),
            &BridgeOptions::default(),
            &TextWriteOptions::default(),
        )
        .unwrap();
        let text = String::from_utf8_lossy(&bytes);
        assert!(text.contains("__EMUERA_1808_STRAT__"), "缺 EMU_START 段标记");
        assert!(text.contains("111") && text.contains("222"), "GLOBAL 数组值应入档");
        assert!(text.contains("hello"), "GLOBALS 字符串应入档");

        let mut dst = VariableStore::new_system(1);
        let applied = load_text_global(&bytes, &mut dst, &GameBaseData::new(0, 0)).unwrap();
        let expected = bridge::global_saved_defs(&src, &BridgeOptions::default()).len();
        assert!(expected >= 2, "GLOBAL/GLOBALS 两项本身必须可捕获");
        assert_eq!(applied, expected, "所有捕获的 global 条目必须恰好写回一次");
        let gid2 = dst.def_id("GLOBAL").unwrap();
        assert_eq!(dst.read_int_def(gid2, &[0]).unwrap(), 111);
        assert_eq!(dst.read_int_def(gid2, &[1]).unwrap(), 222);
        let sid2 = dst.def_id("GLOBALS").unwrap();
        assert_eq!(dst.read_str_def(sid2, &[0]).unwrap().units(), &[104, 101, 108, 108, 111]);
    }

    #[test]
    fn text_global_rejects_wrong_kind_and_version_gate() {
        let src = VariableStore::new_system(1);
        let bytes = capture_text_global_bytes(
            &src,
            &SaveMeta { unique_code: 7, ..Default::default() },
            &BridgeOptions::default(),
            &TextWriteOptions::default(),
        )
        .unwrap();
        let mut dst = VariableStore::new_system(1);
        // GameBase(0,0) 门：unique_code=7 被拒。
        let unique_error =
            load_text_global(&bytes, &mut dst, &GameBaseData::new(0, 0)).unwrap_err();
        assert_eq!(unique_error.kind, ErrorKind::UniqueCodeMismatch, "{unique_error}");
        assert_eq!(unique_error.message, "Global 文本档 UniqueCode 不符");
        // 同 unique_code=7 的 GameBase 放行（版本 0/0 对齐）。
        load_text_global(&bytes, &mut dst, &GameBaseData::new(7, 0)).unwrap();

        let versioned = capture_text_global_bytes(
            &src,
            &SaveMeta {
                unique_code: 7,
                script_version: 5,
                description: String::new(),
            },
            &BridgeOptions::default(),
            &TextWriteOptions::default(),
        )
        .unwrap();
        let strict_base = GameBaseData::new(7, 0)
            .with_version_defined(Some(true))
            .with_allow_version(10);
        let err = load_text_global(&versioned, &mut dst, &strict_base).unwrap_err();
        assert_eq!(err.kind, ErrorKind::UnsupportedVersion, "{err}");

        let wrong_kind = TextSaveData {
            file_type: TextFileKind::Normal,
            unique_code: 0,
            script_version: 0,
            text: String::new(),
            characters: Vec::new(),
            variables: Vec::new(),
        };
        let err = require_global_kind(&wrong_kind).unwrap_err();
        assert_eq!(err.kind, ErrorKind::WrongFileType, "{err}");
        assert_eq!(err.message, "文本档类别不是 Global");
    }

    #[test]
    fn float9_global_roundtrips_user_float_and_preserves_other_values() {
        use crate::text::{TextExtensionSegments, TextWriteOptions};
        use rusera_vm_store::{make_def, system_defs, ErbReal, Storage};

        let build = || {
            let mut defs = system_defs();
            let col = defs
                .iter()
                .filter(|d| d.storage == Storage::Float1)
                .map(|d| d.index + 1)
                .max()
                .unwrap_or(0);
            let mut def = make_def("USR_GFLOAT9", Storage::Float1, col, &[2], true);
            def.is_user = true;
            def.is_global = true;
            defs.push(def);
            let store = VariableStore::from_defs(defs, 0);
            let fid = store.def_id("USR_GFLOAT9").unwrap();
            (store, fid)
        };
        let (mut src, fid) = build();
        src.write_real_def(fid, &[1], ErbReal(4.5)).unwrap();
        let write_options = TextWriteOptions {
            segments: TextExtensionSegments::Float9,
            ..TextWriteOptions::default()
        };
        let bytes = capture_text_global_bytes(
            &src,
            &SaveMeta::default(),
            &BridgeOptions {
                system_save_in_binary: false,
                text_segments: TextExtensionSegments::Float9,
                ..BridgeOptions::default()
            },
            &write_options,
        )
        .unwrap();
        let text = String::from_utf8(bytes.clone()).unwrap();
        assert!(text.contains("USR_GFLOAT9"), "Float9 Global 用户浮点变量必须进入文本档");

        let (mut dst, _) = build();
        let read_options = TextReadOptions {
            segments: TextExtensionSegments::Float9,
            ..TextReadOptions::default()
        };
        let report = apply_text_global(&bytes, &mut dst, &read_options).unwrap();
        assert!(report.applied >= 1);
        assert_eq!(
            dst.read_real_def(fid, &[1]).unwrap().bits(),
            4.5f64.to_bits(),
            "Float9 Global 必须把浮点值写回目标 store"
        );
    }

    #[test]
    fn text_global_checked_preserves_unknown_and_mismatched_report() {
        let mut dst = VariableStore::new_system(1);
        let unknown_key = "UNKNOWN_TEXT_GLOBAL_REPORT_KEY".to_string();
        let data = TextSaveData {
            file_type: TextFileKind::Global,
            unique_code: 0,
            script_version: 0,
            text: String::new(),
            characters: Vec::new(),
            variables: vec![
                TextEntry::StrValue {
                    key: unknown_key.clone(),
                    value: "orphan".into(),
                },
                // GLOBAL is rank-1; rank-2 entry must be reported as mismatched.
                TextEntry::IntArray2 {
                    key: "GLOBAL".into(),
                    dim0: 1,
                    dim1: 1,
                    values: vec![9],
                },
            ],
        };
        let bytes = write_text(
            &data,
            &TextRegistry::new(Vec::new()),
            &TextWriteOptions::default(),
        )
        .unwrap();
        let report = load_text_global_checked(
            &bytes,
            &mut dst,
            &GameBaseData::new(0, 0),
            &TextReadOptions::default(),
        )
        .unwrap();
        assert_eq!(report.unknown, vec![unknown_key]);
        assert_eq!(report.mismatched, vec!["GLOBAL".to_string()]);
        assert_eq!(report.character_blocks, 0);
        assert!(report.applied > 0, "GLOBAL/GLOBALS classic entries still apply");
    }
}
