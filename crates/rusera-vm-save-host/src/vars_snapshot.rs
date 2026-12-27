//! VARS 快照节字节装配（W28-L5r5 任务③）。
//!
//! 移植 `snapshot/RuntimeSnapshotSections.kt:115-137` 的**纯整形与编码决策**：变量节复用
//! 引擎 SAVEDATA 编码字节（`SaveCapture.normal` + `SaveCodec.write`），不发明第二种序列化。
//! 本模块只负责把「已编码字节 + 存档配置 + 计数」装成 [`VarsSnapshot`]，供组合根映射进
//! `rusera_vm_diag::VarsFace`（diag 不反向依赖 save，避免 codec→diagnostics 分层倒置）。
//!
//! 口径（Kotlin `RuntimeSnapshotSections.kt:121-133`）：
//! - `compressed = systemSaveInBinary && zipSaveData`（文本档即使开 zip 也不压缩）；
//! - `encoding = systemSaveInBinary ? "binary" : "text"`；
//! - `characters = store.characters.count`、`savedUserVars = store.savedUserVarList().size`
//!   （由组合根从 `VariableStore` 只读采入，本模块不碰 store）；
//! - 抓取/编码失败只留 `error = "类名: message"`，不中断其余快照节（Kotlin `:135-137`）。
//!
//! 文本字节生产现状：
//! - Normal 存档（顶层用户变量 + 角色块 + 系统经典槽/扩展段 + user segments）的
//!   store→[`crate::text::TextSaveData`]→[`crate::text::write_text`] 全链已在 [`crate::text_normal`]
//!   （`capture_text_normal_bytes` / `load_text_normal`，含 write→read round-trip 测试）；
//!   系统全局档 `global.sav`（GLOBAL/GLOBALS 聚合槽）文本链在 [`crate::text_global`] + `fs_global.rs`。
//! - `SaveBridge::capture`/`apply` 已按 `BridgeOptions.system_save_in_binary` 分派 `Save::Text`
//!   （Normal/Global；Var/CharVar 文本 codec 未覆盖，明确报错）；`capture_vars_snapshot` 透传
//!   `config.system_save_in_binary`，文本模式产文本字节且 `encoding="text"`/`compressed=false` 一致。
//! - 仍未接线（写「需接线」清单，不越界改 exec/host/session）：
//!   1. 本 VARS 快照节 `capture_vars_snapshot` → `rusera_vm_diag::VarsFace.bytes` 的组合根
//!      （diag 不反向依赖 save，需壳层/组合根装配）；
//!   2. 文本档 Float9 段集读侧由 host/装载层显式传 `TextReadOptions{segments:Float9}`（r12 门面已备）。

//! ## 工作区接线状态（2026-12-27 全仓 rg）
//!
//! `capture_vars_snapshot` / `assemble_vars_snapshot` / `assemble_vars_snapshot_from_save`
//! 在 save crate 外生产与集成测试调用点为 0（仅本模块单测）。它们是**组合根待接线纯装配合同**：
//! 由 runtime/host/session 在需要诊断快照变量节时调用 `capture_vars_snapshot(...)`，
//! 再把 `VarsSnapshot::into_face_parts()` 交给 `rusera_vm_diag::VarsFace` 构造点；diag 不反向依赖
//! save，因此装配必须在更上层组合根完成。失败时用 `VarsSnapshot::failure(err)` 填 `error`。

use crate::bridge::{BridgeOptions, SaveBridge, SaveMeta, SaveScope};
use crate::fs_global::SaveConfig;
use crate::{encode, Save};
use rusera_vm_store::VariableStore;

/// VARS 快照节的 save 侧产物；字段与 `rusera_vm_diag::VarsFace` 一一对应。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VarsSnapshot {
    /// 引擎存档字节；`None` = 抓取失败（此时 `error` 应填）。
    pub bytes: Option<Vec<u8>>,
    pub encoding: String,
    pub compressed: bool,
    pub characters: i64,
    pub saved_user_vars: i64,
    /// 失败时的 `类名: message`；成功为 `None`。
    pub error: Option<String>,
}

impl VarsSnapshot {
    /// 成功装配：字节已由调用方经引擎编码链产出（`SaveBridge`/`SaveCodec`）。
    pub fn success(
        bytes: Vec<u8>,
        config: &SaveConfig,
        characters: i64,
        saved_user_vars: i64,
    ) -> Self {
        Self {
            bytes: Some(bytes),
            encoding: vars_encoding(config.system_save_in_binary).to_string(),
            compressed: vars_compressed(config.system_save_in_binary, config.compress_save_data),
            characters,
            saved_user_vars,
            error: None,
        }
    }

    /// 失败装配：只留 error（diag `vars()` 失败分支只写 `error=`，其余字段不读）。
    pub fn failure(message: impl Into<String>) -> Self {
        Self {
            bytes: None,
            encoding: String::new(),
            compressed: false,
            characters: 0,
            saved_user_vars: 0,
            error: Some(message.into()),
        }
    }

    /// 映射为 diag 侧 `VarsFace` 的具名字段投影（组合根据此构造 `rusera_vm_diag::VarsFace`）。
    pub fn into_face_parts(self) -> VarsFaceParts {
        VarsFaceParts {
            bytes: self.bytes,
            encoding: self.encoding,
            compressed: self.compressed,
            characters: self.characters,
            saved_user_vars: self.saved_user_vars,
            error: self.error,
        }
    }
}

/// [`VarsSnapshot::into_face_parts`] 的具名投影，替代六个位置值的字符串元组。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VarsFaceParts {
    pub bytes: Option<Vec<u8>>,
    pub encoding: String,
    pub compressed: bool,
    pub characters: i64,
    pub saved_user_vars: i64,
    pub error: Option<String>,
}

/// 编码标签（Kotlin `:128`）：二进制档 `"binary"`，否则 `"text"`。
pub fn vars_encoding(system_save_in_binary: bool) -> &'static str {
    if system_save_in_binary {
        "binary"
    } else {
        "text"
    }
}

/// 压缩决策（Kotlin `:121`）：仅二进制档且开 ZipSaveData 才压缩。
pub fn vars_compressed(system_save_in_binary: bool, zip_save_data: bool) -> bool {
    system_save_in_binary && zip_save_data
}

/// 纯装配：已编码字节 + 配置 + 计数 → [`VarsSnapshot`]。
pub fn assemble_vars_snapshot(
    bytes: Vec<u8>,
    config: &SaveConfig,
    characters: i64,
    saved_user_vars: i64,
) -> VarsSnapshot {
    VarsSnapshot::success(bytes, config, characters, saved_user_vars)
}

/// 从已捕获的 [`Save`] 装配：按配置覆写二进制压缩位后经 [`encode`] 产出字节。
///
/// 与 `FsGlobalSave::save_global`（`fs_global.rs:148-153`）同一压缩覆写口径；
/// 文本档（`Save::Text`）字节原样保留，压缩位不适用。
pub fn assemble_vars_snapshot_from_save(
    mut save: Save,
    config: &SaveConfig,
    characters: i64,
    saved_user_vars: i64,
) -> VarsSnapshot {
    if let Save::Binary(binary) = &mut save {
        binary.compressed = vars_compressed(config.system_save_in_binary, config.compress_save_data);
    }
    let bytes = encode(&save);
    VarsSnapshot::success(bytes, config, characters, saved_user_vars)
}

/// save crate 内自包含的组合路径：`VariableStore` → `SaveBridge::capture` → 按配置编码 →
/// [`VarsSnapshot`]。组合根（runtime/host/session，本 lane 禁改）拿到后映射进
/// `rusera_vm_diag::VarsFace`（diag 不反向依赖 save）。
///
/// `scope` 由调用方按快照口径选择：Kotlin `RuntimeSnapshotSections.vars` 走
/// `SaveCapture.normal`（含角色块，对应 [`SaveScope::Normal`]）；纯全局诊断可用
/// [`SaveScope::Global`]。`characters`/`saved_user_vars` 由组合根从 store 只读采入
/// （Kotlin `store.characters.count` / `store.savedUserVarList().size`）。
/// 抓取失败返回 `Err`，调用方据此构造 [`VarsSnapshot::failure`]（diag 失败分支只留 error）。
pub fn capture_vars_snapshot(
    store: &VariableStore,
    scope: SaveScope,
    config: &SaveConfig,
    characters: i64,
    saved_user_vars: i64,
    source_options: &BridgeOptions,
) -> Result<VarsSnapshot, String> {
    // 继承调用方文本段集/编码相关选项；binary/text 只由存档配置决定，防配置与选项矛盾。
    // 文本模式（systemSaveInBinary=false）必须产 `Save::Text`，否则 encoding=text 会装 binary 字节。
    let mut options = source_options.clone();
    options.system_save_in_binary = config.system_save_in_binary;
    let save = SaveBridge::capture(store, scope, SaveMeta::default(), &options)
        .map_err(|e| format!("capture vars snapshot: {e}"))?;
    Ok(assemble_vars_snapshot_from_save(save, config, characters, saved_user_vars))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(system_binary: bool, zip: bool) -> SaveConfig {
        SaveConfig {
            system_save_in_binary: system_binary,
            compress_save_data: zip,
            ..SaveConfig::default()
        }
    }

    #[test]
    fn binary_zip_decision_matches_kotlin() {
        let snap = assemble_vars_snapshot(vec![1, 2, 3], &cfg(true, true), 7, 12);
        assert_eq!(snap.encoding, "binary");
        assert!(snap.compressed);
        assert_eq!(snap.characters, 7);
        assert_eq!(snap.saved_user_vars, 12);
        assert_eq!(snap.bytes, Some(vec![1, 2, 3]));
        assert!(snap.error.is_none());
    }

    #[test]
    fn text_mode_never_compresses_even_with_zip() {
        // Kotlin :121 compressed = systemSaveInBinary && zipSaveData；文本档 encoding=text。
        let snap = assemble_vars_snapshot(vec![9], &cfg(false, true), 0, 0);
        assert_eq!(snap.encoding, "text");
        assert!(!snap.compressed);
    }

    #[test]
    fn capture_from_store_produces_binary_snapshot() {
        let store = VariableStore::new_system(1);
        let cfg = cfg(true, true);
        let snap = capture_vars_snapshot(&store, SaveScope::Global, &cfg, 1, 0, &BridgeOptions::default()).expect("capture");
        assert_eq!(snap.encoding, "binary");
        assert!(snap.compressed);
        assert!(snap.bytes.is_some());
        assert_eq!(snap.characters, 1);
        assert_eq!(snap.saved_user_vars, 0);
    }

    #[test]
    fn text_config_capture_produces_text_snapshot_without_compression() {
        let store = VariableStore::new_system(1);
        // 文本模式即使开 zip 也不压缩（Kotlin :121）；capture 须产 Save::Text 字节而非 binary。
        let snap = capture_vars_snapshot(&store, SaveScope::Global, &cfg(false, true), 1, 0, &BridgeOptions::default())
            .expect("capture text");
        assert_eq!(snap.encoding, "text");
        assert!(!snap.compressed);
        let bytes = snap.bytes.expect("text bytes");
        // 文本档字节带 EMU_START 段标记，并能按 Global 文本档严格读回（binary 字节过不了这两关）。
        let decoded = crate::text::decode_detected_text(&bytes).expect("text decode");
        assert!(
            decoded.contains(crate::text::EMU_START),
            "文本档应含 EMU_START 标记: {decoded:?}"
        );
        let registry = crate::text_global::global_text_registry(&store);
        let data = crate::text::read_text(
            &bytes,
            &registry,
            crate::text::TextFileKind::Global,
            &crate::text::TextReadOptions::default(),
        )
        .expect("read global text");
        assert_eq!(data.file_type, crate::text::TextFileKind::Global);
    }

    #[test]
    fn failure_keeps_only_error() {
        let snap = VarsSnapshot::failure("SaveCaptureException: boom");
        assert!(snap.bytes.is_none());
        assert_eq!(snap.error.as_deref(), Some("SaveCaptureException: boom"));
        let parts = snap.into_face_parts();
        assert!(parts.bytes.is_none() && parts.encoding.is_empty() && !parts.compressed && parts.characters == 0 && parts.saved_user_vars == 0);
        assert_eq!(parts.error.as_deref(), Some("SaveCaptureException: boom"));
    }

    #[test]
    fn text_snapshot_inherits_float9_segments_from_caller_options() {
        use rusera_vm_store::{make_def, system_defs, ErbReal, Storage};
        let build = || {
            let mut defs = system_defs();
            let col = defs.iter().filter(|d| d.storage == Storage::Float1)
                .map(|d| d.index + 1).max().unwrap_or(0);
            let mut def = make_def("USR_SNAP_FLOAT9", Storage::Float1, col, &[2], true);
            def.is_user = true;
            def.is_global = true;
            defs.push(def);
            let store = VariableStore::from_defs(defs, 0);
            let id = store.def_id("USR_SNAP_FLOAT9").unwrap();
            (store, id)
        };
        let (mut src, id) = build();
        src.write_real_def(id, &[1], ErbReal(6.25)).unwrap();
        let options = BridgeOptions {
            text_segments: crate::text::TextExtensionSegments::Float9,
            ..BridgeOptions::default()
        };
        let snap = capture_vars_snapshot(&src, SaveScope::Global, &cfg(false, true), 0, 0, &options).unwrap();
        assert_eq!(snap.encoding, "text");
        assert!(!snap.compressed);
        let bytes = snap.bytes.unwrap();
        let text = String::from_utf8(bytes.clone()).unwrap();
        assert!(text.contains("USR_SNAP_FLOAT9"), "Float9 段集必须从调用方选项传入 VARS 快照");
        let (mut dst, _) = build();
        let read_opts = crate::text::TextReadOptions {
            segments: crate::text::TextExtensionSegments::Float9,
            ..crate::text::TextReadOptions::default()
        };
        crate::text_global::apply_text_global(&bytes, &mut dst, &read_opts).unwrap();
        assert_eq!(dst.read_real_def(id, &[1]).unwrap().bits(), 6.25f64.to_bits());
        // 配置仍决定编码种类：即使调用方选项写 binary=true，文本配置也必须产文本。
        let forced = BridgeOptions { system_save_in_binary: true, text_segments: crate::text::TextExtensionSegments::Float9, ..BridgeOptions::default() };
        let snap2 = capture_vars_snapshot(&src, SaveScope::Global, &cfg(false, true), 0, 0, &forced).unwrap();
        assert_eq!(snap2.encoding, "text");
        assert!(String::from_utf8(snap2.bytes.unwrap()).unwrap().contains("USR_SNAP_FLOAT9"));
    }
}
