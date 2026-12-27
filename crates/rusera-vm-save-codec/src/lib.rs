//! 纯存档编解码与内存实体核。
//!
//! - 二进制存档容器（plain/gzip）与记录结构校验；
//! - 值体（标量/稀疏多维数组/字符串）编解码；
//! - Normal/Global 文本值编码、解码与编码探测；
//! - Mod MST/R2CV 与 entity-ref、声明实体引用编码；
//! - 内存实体内核、快照、关系投影端口与导入计划。
//!
//! 本 crate 只依赖 `rusera-vm-text` 与 `flate2`，不接触文件系统、运行时、
//! 变量存储或宿主端口。store 映射和文件系统适配留在 `rusera-vm-save`。

#![forbid(unsafe_code)]

pub mod binary;
pub mod compat;
pub mod container;
pub mod entity;
pub mod entity_ref;
pub mod error;
pub mod mod_save;
pub mod model;
pub mod string;
pub mod text;
pub mod value_codec;

pub use compat::{check_version, unique_code_equal_to, GameBaseData};
pub use container::{
    decode_binary, decode_filtered, encode_filtered, encode_filtered_payload, gzip_output_limit,
    inspect_container, is_container_shell, ContainerShell,
};
pub use entity_ref::{
    decode as decode_entity_refs, encode as encode_entity_refs, DeclaredEntityRef,
    EntityRefScope,
};
pub use error::{ErrorKind, SaveError};
pub use model::*;
pub use string::SaveString;
pub use text::{
    decode_detected_text, format_double_g, read_text, read_text_default, write_text,
    write_text_default, TextCharset, TextEntry, TextExtensionSegments, TextFileKind,
    TextReadOptions, TextRegistry, TextSaveData, TextStorage, TextVarDef, TextVarType,
    TextWriteOptions,
};

/// Decode a save file using the pure binary container shell predicate.
///
/// Anything that does not pass the binary container shell check is retained as
/// [`Save::Text`] byte-for-byte. Once the shell passes, all binary or gzip
/// corruption is returned as a classified [`SaveError`].
pub fn decode(bytes: &[u8]) -> Result<Save, SaveError> {
    decode_with_limits(bytes, Limits::default())
}

/// [`decode`] with explicit resource limits.
pub fn decode_with_limits(bytes: &[u8], limits: Limits) -> Result<Save, SaveError> {
    match inspect_container(bytes) {
        Ok(_) => Ok(Save::Binary(decode_binary(bytes, limits)?)),
        Err(_) => Ok(Save::Text(TextSave::decode(bytes.to_vec()))),
    }
}

/// Encode a decoded save. Text saves preserve their bytes exactly; binary gzip
/// saves produce a fresh canonical stream whose decompressed payload matches.
pub fn encode(save: &Save) -> Vec<u8> {
    match save {
        Save::Binary(binary) => container::encode_binary(binary),
        Save::Text(text) => text.bytes.clone(),
    }
}
