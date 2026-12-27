//! rusera-vm-asset：资产索引纯域层（Kotlin `core-vm/.../core/asset/` 移植）。
//!
//! 覆盖：
//! - [`asset_key`]：`AssetKey` 归一化相对路径（只拒绝不改写）。
//! - [`asset_origin`]：`AssetOrigin`/`AssetOwnerKind`/`AssetOwner` 来源与所有权主体。
//! - [`asset_claim`]：`AssetClaim` 可裁决声明与全序排序。
//! - [`asset_index`]：`AssetIndex` 不可变快照（胜者/败者/追加/建索引）。
//! - [`asset_index_codec`]：`asset-index.v1.json` 规范单行 JSON 编解码（fail-closed）。
//!
//! 纯 core 层：无 Android API、无静态可变全局、无第三方依赖（手写本格式子集 JSON 解析器）。
//! 资产的物理落盘/读时覆盖/heal 由宿主 `ModResourceStore`/文件 ops 承载，不在本 crate。

pub mod asset_claim;
pub mod asset_index;
pub mod asset_index_codec;
pub mod asset_key;
pub mod asset_origin;
pub mod asset_root;

pub use asset_claim::{AssetClaim, is_sha256_hex};
pub use asset_index::AssetIndex;
pub use asset_index_codec::{
    AssetIndexFormatError, MAX_ENTRIES, MAX_TEXT_CHARS, decode, encode,
};
pub use asset_key::{AssetKey, MAX_LENGTH as ASSET_KEY_MAX_LENGTH};
pub use asset_origin::{AssetOrigin, AssetOwner, AssetOwnerKind};
pub use asset_root::{
    join_relative, resolve_asset_path, AssetRootBases, AssetRootKind,
};
