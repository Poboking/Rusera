//! 文本 Normal 存档（`systemSaveInBinary=false`）store ↔ [`TextSaveData`] 全链。
//!
//! 权威锚点：Kotlin `SaveTextFormat.kt:402-419`（Normal 写：body 文本 + 角色块 +
//! GInt1[0..59]/GStr1[0] 经典槽 + float 尾 + EMU_START 后角色扩展/系统段/用户段）、
//! `:623-680`（Normal 读回）；Rust codec 在 [`crate::text`]（`:498-530` 写 / `:1024-1080` 读）。
//!
//! 设计（铁律 11）：
//! - 资格过滤复用 [`crate::bridge`] 的 `normal_saved_defs`/`chara_saved_defs` 门面（与 binary
//!   `capture_variables(Normal)`/`capture_character` 同口径），不复制 `is_eligible/is_global/supports`。
//! - store↔TextEntry 机械映射（维度/类型/角色 pos/registry 构建）复用 [`crate::text_store_map`]。
//! - 变量数据经 `VariableStore` 现有 pub API，不改 store crate；Normal 加载替换角色表，
//!   调用方应像 `SaveBridge::restore` 那样用 `VariableStore::from_defs(defs, chars)` 建目标 store。

use rusera_vm_store::{StoreFault, VariableStore};

use crate::bridge::{self, ApplyReport, BridgeOptions, SaveMeta};
use crate::error::{ErrorKind, SaveError};
use crate::text::{
    read_text, write_text, TextFileKind, TextReadOptions, TextRegistry, TextSaveData,
    TextWriteOptions,
};
use crate::text_store_map;
use crate::{check_version, unique_code_equal_to, GameBaseData};

/// Normal 文本档 registry（全量 store defs → 经典槽 + 扩展段码）。
pub fn normal_text_registry(store: &VariableStore) -> TextRegistry {
    text_store_map::text_registry_from_store(store)
}

/// 捕获 Normal 存档为 [`TextSaveData`]（不编码）。
pub fn capture_text_normal(
    store: &VariableStore,
    meta: &SaveMeta,
    bridge_options: &BridgeOptions,
) -> Result<TextSaveData, SaveError> {
    let mut variables = Vec::new();
    for def in bridge::normal_saved_defs(store, bridge_options) {
        if let Some(entry) = text_store_map::store_to_text_entry(store, def, None)? {
            variables.push(entry);
        }
    }
    let active = store.active_chara_count();
    let mut characters = Vec::with_capacity(active);
    for pos in 0..active {
        let mut block = Vec::new();
        for def in bridge::chara_saved_defs(store, bridge_options) {
            if let Some(entry) = text_store_map::store_to_text_entry(store, def, Some(pos))? {
                block.push(entry);
            }
        }
        characters.push(block);
    }
    Ok(TextSaveData {
        file_type: TextFileKind::Normal,
        unique_code: meta.unique_code,
        script_version: meta.script_version,
        text: meta.description.clone(),
        characters,
        variables,
    })
}

/// 捕获并经 [`write_text`] 编码为文本字节（UTF-8/BOM 由 `options.charset/write_bom` 决定）。
pub fn capture_text_normal_bytes(
    store: &VariableStore,
    meta: &SaveMeta,
    bridge_options: &BridgeOptions,
    options: &TextWriteOptions,
) -> Result<Vec<u8>, SaveError> {
    let data = capture_text_normal(store, meta, bridge_options)?;
    let registry = normal_text_registry(store);
    write_text(&data, &registry, options)
}

/// 无门控写回核心：读文本 Normal 档、校验类别、同步角色数并写回 store。
///
/// 与 binary `SaveBridge::apply` 对称——unique/version 门控属装载层（见 [`load_text_normal`]），
/// 桥门面统一分派时不重复门控。未知键跳过不致命。
pub(crate) fn apply_text_normal(
    bytes: &[u8],
    store: &mut VariableStore,
    read_options: &TextReadOptions,
) -> Result<text_store_map::TextApplyReport, SaveError> {
    let registry = normal_text_registry(store);
    let data = read_text(bytes, &registry, TextFileKind::Normal, read_options)?;
    require_normal_kind(&data)?;
    apply_normal_data(&data, store)
}

fn require_normal_kind(data: &TextSaveData) -> Result<(), SaveError> {
    if data.file_type != TextFileKind::Normal {
        return Err(SaveError::new(
            ErrorKind::WrongFileType,
            0,
            "文本档类别不是 Normal",
        ));
    }
    Ok(())
}

/// 把已解析的 Normal 文本数据写回 store（顶层 `pos=None`；角色块按块序 `pos` 写回）。
/// 未知 / 不匹配键经 [`text_store_map::apply_text_entry`] 分类收集，与 binary `ApplyReport` 对齐。
fn apply_normal_data(
    data: &TextSaveData,
    store: &mut VariableStore,
) -> Result<text_store_map::TextApplyReport, SaveError> {
    // Normal 读档重建活跃角色数（C# 读档重建 `CharacterList.Count`）；写角色块前放行角色位闸。
    // 目标 store 须由调用方按存档角色数预分配容量（`VariableStore::from_defs(defs, chars)`）。
    store
        .ensure_chara_capacity(data.characters.len())
        .map_err(|e| store_state_error("Normal 角色容量同步失败", e))?;
    store
        .set_active_chara_count(data.characters.len())
        .map_err(|e| store_state_error("Normal 角色数同步失败", e))?;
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
    for (pos, block) in data.characters.iter().enumerate() {
        for entry in block {
            match text_store_map::apply_text_entry(store, entry, Some(pos))? {
                text_store_map::TextEntryOutcome::Applied => report.applied += 1,
                text_store_map::TextEntryOutcome::Unknown => report.unknown.push(entry.key().to_string()),
                text_store_map::TextEntryOutcome::Mismatched => {
                    report.mismatched.push(entry.key().to_string())
                }
            }
        }
    }
    Ok(report)
}

fn store_state_error(context: &str, error: StoreFault) -> SaveError {
    let kind = match error {
        StoreFault::ArgCount { .. }
        | StoreFault::CharaOor { .. }
        | StoreFault::Oor { .. }
        | StoreFault::PoolOutOfRange { .. }
        | StoreFault::OutOfMemory(_)
        | StoreFault::SparseFull { .. } => ErrorKind::LimitExceeded,
        _ => ErrorKind::InvalidStructure,
    };
    SaveError::new(kind, 0, format!("{context}: {error:?}"))
}

/// 文本 Normal 档装载结果：完整分类报告 + 档头门控值（供槽位 outcome / 事件上报）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextNormalLoad {
    /// 与二进制 `SaveBridge::apply` 同形的 `applied/unknown/mismatched` 分类。
    pub report: ApplyReport,
    pub unique_code: i64,
    pub script_version: i64,
}

/// 读回文本 Normal 档并应用到 store；内部完成类别 / UniqueCode / Version 门控
/// （与 binary 路径共用 [`unique_code_equal_to`]/[`check_version`]，不复制判定）。
/// 门控在写回之前，失败不写 store；未知键跳过不致命。
/// `read_options.segments` 须与写档段集一致：读 PC 4.981 Float9 档传 `TextExtensionSegments::Float9`
/// （Kotlin `SaveTextFormat.kt:629`）；Classic6 档用 [`TextReadOptions::default`]。
pub fn load_text_normal_checked(
    bytes: &[u8],
    store: &mut VariableStore,
    game_base: &GameBaseData,
    read_options: &TextReadOptions,
) -> Result<TextNormalLoad, SaveError> {
    let registry = normal_text_registry(store);
    let data = read_text(bytes, &registry, TextFileKind::Normal, read_options)?;
    require_normal_kind(&data)?;
    if !unique_code_equal_to(game_base, data.unique_code) {
        return Err(SaveError::new(
            ErrorKind::UniqueCodeMismatch,
            0,
            "Normal 文本档 UniqueCode 不符",
        ));
    }
    if !check_version(game_base, data.script_version, None) {
        return Err(SaveError::new(
            ErrorKind::UnsupportedVersion,
            0,
            "Normal 文本档版本门未过",
        ));
    }
    let report = apply_normal_data(&data, store)?;
    Ok(TextNormalLoad {
        report: ApplyReport {
            applied: report.applied,
            unknown: report.unknown,
            mismatched: report.mismatched,
            character_blocks: data.characters.len(),
        },
        unique_code: data.unique_code,
        script_version: data.script_version,
    })
}

/// 兼容门面：Classic6 段集，仅返回成功写回的条目数（门控 + 写回同 [`load_text_normal_checked`]）。
pub fn load_text_normal(
    bytes: &[u8],
    store: &mut VariableStore,
    game_base: &GameBaseData,
) -> Result<usize, SaveError> {
    Ok(load_text_normal_checked(
        bytes,
        store,
        game_base,
        &TextReadOptions::default(),
    )?
    .report
    .applied)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text::TextEntry;
    use rusera_vm_store::{ErbStr, VarType};

    #[test]
    fn text_normal_roundtrip_characters_and_top_vars() {
        let mut src = VariableStore::new_system(2);
        src.set_active_chara_count(2).unwrap();
        let (int_name, int_dims, str_name, str_dims) = {
            let chara_defs = bridge::chara_saved_defs(&src, &BridgeOptions::default());
            let int_def = chara_defs.iter().find(|d| d.typ == VarType::Int).expect("chara int def");
            let str_def = chara_defs.iter().find(|d| d.typ == VarType::Str).expect("chara str def");
            (
                int_def.name.clone(),
                bridge::def_dims(int_def),
                str_def.name.clone(),
                bridge::def_dims(str_def),
            )
        };

        let iid = src.def_id(&int_name).unwrap();
        src.write_int_def(iid, &bridge::def_indices_at(Some(0), &int_dims, 0), 42).unwrap();
        let sid = src.def_id(&str_name).unwrap();
        src.write_str_def(sid, &bridge::def_indices_at(Some(0), &str_dims, 0), &ErbStr::from_str("名前"))
            .unwrap();

        let bytes = capture_text_normal_bytes(
            &src,
            &SaveMeta::default(),
            &BridgeOptions::default(),
            &TextWriteOptions::default(),
        )
        .unwrap();
        let text = String::from_utf8_lossy(&bytes);
        assert!(text.contains("__EMUERA_1808_STRAT__"), "缺 EMU_START 段标记");

        let mut dst = VariableStore::from_defs(src.defs().to_vec(), 2);
        let applied = load_text_normal(&bytes, &mut dst, &GameBaseData::new(0, 0)).unwrap();
        let captured = super::capture_text_normal(&src, &SaveMeta::default(), &BridgeOptions::default()).unwrap();
        let expected = captured.variables.len() + captured.characters.iter().map(Vec::len).sum::<usize>();
        assert!(expected >= 1);
        let parsed = read_text(&bytes, &normal_text_registry(&src), TextFileKind::Normal, &TextReadOptions::default()).unwrap();
        let parsed_count = parsed.variables.len() + parsed.characters.iter().map(Vec::len).sum::<usize>();
        assert!(parsed_count >= 1);
        let mut probe = VariableStore::from_defs(src.defs().to_vec(), 2);
        let report = apply_normal_data(&parsed, &mut probe).unwrap();
        assert_eq!(report.applied + report.unknown.len() + report.mismatched.len(), parsed_count, "解析出的每条entry必须被归入applied/unknown/mismatched之一");
        assert!(report.unknown.is_empty(), "unknown={:?}", report.unknown);
        assert!(report.mismatched.iter().all(|name| src.def_id(name).and_then(|id| src.def_by_id(id)).is_some_and(|d| d.is_forbid)), "仅允许禁写def被跳过: {:?}", report.mismatched);
        assert_eq!(applied, report.applied, "公开load计数必须等于真实Applied条目数");
        assert!(report.applied >= 1);

        let iid2 = dst.def_id(&int_name).unwrap();
        assert_eq!(
            dst.read_int_def(iid2, &bridge::def_indices_at(Some(0), &int_dims, 0)).unwrap(),
            42
        );
        let sid2 = dst.def_id(&str_name).unwrap();
        let got = dst.read_str_def(sid2, &bridge::def_indices_at(Some(0), &str_dims, 0)).unwrap();
        assert_eq!(String::from_utf16_lossy(got.units()), "名前");
    }

    #[test]
    fn text_normal_rejects_wrong_kind_and_version_gate() {
        let src = VariableStore::new_system(1);
        let bytes = capture_text_normal_bytes(
            &src,
            &SaveMeta { unique_code: 9, ..Default::default() },
            &BridgeOptions::default(),
            &TextWriteOptions::default(),
        )
        .unwrap();
        let mut dst = VariableStore::from_defs(src.defs().to_vec(), 1);
        let unique_error =
            load_text_normal(&bytes, &mut dst, &GameBaseData::new(0, 0)).unwrap_err();
        assert_eq!(unique_error.kind, ErrorKind::UniqueCodeMismatch, "{unique_error}");
        assert_eq!(unique_error.message, "Normal 文本档 UniqueCode 不符");
        load_text_normal(&bytes, &mut dst, &GameBaseData::new(9, 0)).unwrap();

        let versioned = capture_text_normal_bytes(
            &src,
            &SaveMeta {
                unique_code: 9,
                script_version: 5,
                description: String::new(),
            },
            &BridgeOptions::default(),
            &TextWriteOptions::default(),
        )
        .unwrap();
        let strict_base = GameBaseData::new(9, 0)
            .with_version_defined(Some(true))
            .with_allow_version(10);
        let error = load_text_normal(&versioned, &mut dst, &strict_base).unwrap_err();
        assert_eq!(error.kind, ErrorKind::UnsupportedVersion, "{error}");

        let wrong_kind = TextSaveData {
            file_type: TextFileKind::Global,
            unique_code: 0,
            script_version: 0,
            text: String::new(),
            characters: Vec::new(),
            variables: Vec::new(),
        };
        let error = require_normal_kind(&wrong_kind).unwrap_err();
        assert_eq!(error.kind, ErrorKind::WrongFileType, "{error}");
        assert_eq!(error.message, "文本档类别不是 Normal");
    }

    #[test]
    fn text_normal_float9_segments_roundtrip() {
        // Float9 段集（PC 4.981 文本档）写→读对称：chara 扩展段按 9 段表编码，读侧须显式传
        // Float9（Kotlin SaveTextFormat.kt:629）；默认 Classic6 门面与既有字节口径不受影响。
        let mut src = VariableStore::new_system(2);
        src.set_active_chara_count(2).unwrap();
        let (int_name, dims) = {
            let chara_defs = bridge::chara_saved_defs(&src, &BridgeOptions::default());
            let int_def = chara_defs.iter().find(|d| d.typ == VarType::Int).expect("chara int def");
            (int_def.name.clone(), bridge::def_dims(int_def))
        };
        let iid = src.def_id(&int_name).unwrap();
        src.write_int_def(iid, &bridge::def_indices_at(Some(0), &dims, 0), 77).unwrap();

        let write_opts = TextWriteOptions {
            segments: crate::text::TextExtensionSegments::Float9,
            ..Default::default()
        };
        let bytes = capture_text_normal_bytes(
            &src,
            &SaveMeta::default(),
            &BridgeOptions::default(),
            &write_opts,
        )
        .unwrap();

        let mut dst = VariableStore::from_defs(src.defs().to_vec(), 2);
        let read_opts = TextReadOptions {
            segments: crate::text::TextExtensionSegments::Float9,
            ..Default::default()
        };
        let loaded =
            load_text_normal_checked(&bytes, &mut dst, &GameBaseData::new(0, 0), &read_opts).unwrap();
        let parsed = read_text(&bytes, &normal_text_registry(&src), TextFileKind::Normal, &read_opts).unwrap();
        let parsed_count = parsed.variables.len() + parsed.characters.iter().map(Vec::len).sum::<usize>();
        assert!(parsed_count >= 1);
        let mut probe = VariableStore::from_defs(src.defs().to_vec(), 2);
        let report = apply_normal_data(&parsed, &mut probe).unwrap();
        assert_eq!(report.applied + report.unknown.len() + report.mismatched.len(), parsed_count);
        assert!(report.unknown.is_empty(), "unknown={:?}", report.unknown);
        assert!(report.mismatched.iter().all(|name| src.def_id(name).and_then(|id| src.def_by_id(id)).is_some_and(|d| d.is_forbid)), "仅禁写def允许跳过: {:?}", report.mismatched);
        assert_eq!(loaded.report.applied, report.applied);
        assert!(report.applied >= 1);
        let iid2 = dst.def_id(&int_name).unwrap();
        assert_eq!(
            dst.read_int_def(iid2, &bridge::def_indices_at(Some(0), &dims, 0)).unwrap(),
            77
        );
    }

    #[test]
    fn text_normal_str_2d_fails_loudly_instead_of_dropping_the_variable() {
        use rusera_vm_store::{make_def, system_defs, Storage};
        let mut defs = system_defs();
        let col = defs
            .iter()
            .filter(|d| d.storage == Storage::GStr1)
            .map(|d| d.index + 1)
            .max()
            .unwrap_or(0);
        let mut def = make_def("USR_STR2D", Storage::GStr1, col, &[2, 2], true);
        def.is_user = true;
        defs.push(def);
        let store = VariableStore::from_defs(defs, 0);
        let options = BridgeOptions {
            system_save_in_binary: false,
            ..BridgeOptions::default()
        };
        let error = bridge::SaveBridge::capture(
            &store,
            bridge::SaveScope::Normal,
            SaveMeta::default(),
            &options,
        )
        .expect_err("Str 2D has no text representation and must not be silently omitted");
        match error {
            bridge::BridgeError::Save(save) => {
                assert_eq!(save.kind, ErrorKind::UnsupportedVariableShape);
                assert!(save.message.contains("USR_STR2D"), "{}", save.message);
            }
            other => panic!("unexpected error: {other}"),
        }
    }

    #[test]
    fn text_normal_load_preserves_unknown_and_mismatched_report() {
        let store = VariableStore::new_system(1);
        let (known_scalar, mismatched_entry) = store
            .defs()
            .iter()
            .find(|def| {
                !def.is_chara()
                    && !def.is_forbid
                    && def.typ == VarType::Int
            })
            .map(|def| {
                let entry = if def.rank == 3 {
                    TextEntry::IntArray2 {
                        key: def.name.clone(),
                        dim0: 1,
                        dim1: 1,
                        values: vec![5],
                    }
                } else {
                    TextEntry::IntArray3 {
                        key: def.name.clone(),
                        dim0: 1,
                        dim1: 1,
                        dim2: 1,
                        values: vec![5],
                    }
                };
                (def.name.clone(), entry)
            })
            .expect("system store must contain a writable top-level int");
        let unknown_key = "UNKNOWN_TEXT_NORMAL_REPORT_KEY".to_string();
        let data = TextSaveData {
            file_type: TextFileKind::Normal,
            unique_code: 0,
            script_version: 0,
            text: String::new(),
            characters: Vec::new(),
            variables: vec![
                TextEntry::StrValue {
                    key: unknown_key.clone(),
                    value: "orphan".into(),
                },
                // Known def, but emitted with a deliberately different rank.
                mismatched_entry,
            ],
        };
        let bytes = write_text(
            &data,
            &TextRegistry::new(Vec::new()),
            &TextWriteOptions::default(),
        )
        .unwrap();
        let mut dst = VariableStore::new_system(1);
        let loaded = load_text_normal_checked(
            &bytes,
            &mut dst,
            &GameBaseData::new(0, 0),
            &TextReadOptions::default(),
        )
        .unwrap();
        assert_eq!(loaded.report.unknown, vec![unknown_key]);
        assert!(
            loaded.report.mismatched.contains(&known_scalar),
            "rank mismatch must be classified, report={:?}",
            loaded.report
        );
        assert_eq!(loaded.report.character_blocks, 0);
        assert!(loaded.report.applied > 0, "classic registered entries still apply");
    }
}
