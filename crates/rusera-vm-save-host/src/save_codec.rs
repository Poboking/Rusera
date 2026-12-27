//! Kotlin→Rust 移植：`save/SaveCodec.kt`（存档字节 ↔ SaveData 的分派门面）。
//!
//! Kotlin `SaveCodec` 是**分派器**：`isBinary` = 魔数命中且容器版本恰为 1808（`SaveFormat.isContainerShell`），
//! `read` 按壳判定走二进制 `SaveFormat.read` 或文本 `SaveTextFormat.read`，`write` 按 `systemSaveInBinary`
//! 分流。Rust 侧这套分派已由 crate 根的 [`crate::decode`]/[`crate::encode`] 与 [`crate::container`]
//! （`inspect_container`/`decode_binary`/`encode_binary`）、[`crate::text`] 承载，本模块只保留同名入口与
//! `is_binary` 判定，避免在调用方散落第二套分派（铁律 11）。
//!
//! 与 Kotlin 的差异（诚实欠账，非桩）：
//! - Kotlin `read` 的 `VariableRegistry`/`SaveFileKind`/`SaveConfig` 形参在 Rust 无对应注册表模型
//!   （本 crate 纯字节/容器层）；键筛选（`keepKey`/`emKeepKey`）由 [`SaveCodec::read_filtered`]
//!   经 [`crate::container::decode_filtered`] 承载，装配侧把谓词直接传入；
//! - 文本分支的编码/行尾/BOM/ locale 由 [`crate::text`] 的 `TextWriteOptions`/`TextReadOptions` 承载。
//!
//! ## 工作区接线状态（2026-12-27 全仓 rg）
//!
//! 生产调用点已直接使用 crate 根 [`crate::decode`]/[`crate::encode`]、
//! [`crate::container`] 与 `bridge::SaveBridge`；`SaveCodec` 在 workspace 仅保留
//! Kotlin 同名兼容门面与单测调用。它不承担独立业务语义，无需再接线，也不删除旧入口以免
//! 破坏外部调用与旧波次路径兼容。
//!
//! 锚点：`SaveCodec.kt:39`（object）、`:51`（isBinary）、`:60`（read）、`:77`（write）、`:87`（writeTo）。

use crate::container::{decode_filtered, inspect_container};
use crate::{decode, encode, FilteredSave, Limits, ReadFilters, Save, SaveError};

/// 存档字节分派门面（`SaveCodec.kt:39`）。
pub struct SaveCodec;

impl SaveCodec {
    /// 二进制容器判定：魔数 + 版本壳（`SaveCodec.kt:51`）。只看壳、不解压正文。
    pub fn is_binary(bytes: &[u8]) -> bool {
        inspect_container(bytes).is_ok()
    }

    /// 读档分派：壳通过 → 二进制容器；否则按文本逐字节保留（`SaveCodec.kt:60`）。
    /// 壳通过但正文损坏返回分类 [`SaveError`]，不回落文本（对齐原版 CreateReader 语义）。
    pub fn read(bytes: &[u8]) -> Result<Save, SaveError> {
        decode(bytes)
    }

    /// 带键筛选的二进制容器读档（`SaveCodec.kt:60` 的 `keepKey`/`emKeepKey` 口径）。
    /// 谓词为 `None` 的一侧不过滤；文本档无容器键表，走 [`SaveCodec::read`] 全量解码。
    pub fn read_filtered(
        bytes: &[u8],
        limits: Limits,
        keep_key: Option<&dyn Fn(&str) -> bool>,
        em_keep_key: Option<&dyn Fn(&str) -> bool>,
    ) -> Result<FilteredSave, SaveError> {
        decode_filtered(
            bytes,
            limits,
            ReadFilters {
                keep_key,
                em_keep_key,
            },
        )
    }

    /// 写档：二进制产出规范流，文本逐字节保留（`SaveCodec.kt:77`）。
    pub fn write(save: &Save) -> Vec<u8> {
        encode(save)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn is_binary_distinguishes_shell_from_plain_text() {
        // 纯文本存档不是容器壳。
        assert!(!SaveCodec::is_binary(b"ERA TEXT SAVE\n"));
        // 空字节也不是壳。
        assert!(!SaveCodec::is_binary(&[]));
    }

    #[test]
    fn text_roundtrip_preserves_bytes() {
        let bytes = b"#ERA save text\n";
        let save = SaveCodec::read(bytes).expect("text decode");
        let encoded = SaveCodec::write(&save);
        assert_eq!(encoded, bytes);
    }
}
