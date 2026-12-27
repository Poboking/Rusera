//! 资产根解析纯核。
//!
//! `AssetOrigin` 只表达来源与优先级（`asset_origin.rs`），Kotlin `AssetOrigin.kt` 的文档表
//! 描述了四类来源的**物理根**（APK assets / gameRoot / mod 目录 / gameRoot 玩家覆盖），
//! 但物理落盘、读时覆盖与 heal 由宿主 `ModResourceStore`/文件 ops 承载（见 crate 顶层文档）。
//! 本模块把「来源 → 逻辑根类别 → 配置根基 → 键相对路径拼接」这段**纯字符串裁决**收敛在
//! asset crate 内，供宿主根解析器调用；不做任何文件系统 IO，也不复制 `AssetKey` 的越界校验
//! （`AssetKey` 已拒绝 `..`/盘符/反斜杠/绝对路径，拼接结果不会逃出根基）。
//!
//! 语义锚：`core-vm/src/commonMain/kotlin/com/rusera/port/core/asset/AssetOrigin.kt:6-14`
//! （物理位置表：BUNDLED=APK assets、PACK=gameRoot、MOD=mod 目录不落盘、USER=gameRoot 手改）。
//! TODO(verify)：APK assets 内的实际前缀（如 `assets/`）、mod 根的多包目录布局与
//! 读时覆盖优先级归宿主 `ModResourceStore`，本模块只给逻辑根与拼接，不裁决覆盖顺序。

use crate::asset_key::AssetKey;
use crate::asset_origin::AssetOrigin;

/// 逻辑根类别（与 [`AssetOrigin`] 一一对应，但保留「物理根」维度）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AssetRootKind {
    /// APK assets（首次铺到 gameRoot；仅安装器可写）。
    BundledAssets,
    /// gameRoot（素材包落盘）。
    GameRoot,
    /// mod 目录（读时覆盖、不落盘）。
    ModDir,
    /// gameRoot 内玩家手改/导入覆盖（永不还原）。
    UserOverride,
}

impl AssetRootKind {
    /// 来源 → 逻辑根（`AssetOrigin.kt:6-14` 物理位置表）。
    pub fn from_origin(origin: AssetOrigin) -> Self {
        match origin {
            AssetOrigin::Bundled => AssetRootKind::BundledAssets,
            AssetOrigin::Pack => AssetRootKind::GameRoot,
            AssetOrigin::Mod => AssetRootKind::ModDir,
            AssetOrigin::User => AssetRootKind::UserOverride,
        }
    }

    pub fn token(self) -> &'static str {
        match self {
            AssetRootKind::BundledAssets => "BUNDLED_ASSETS",
            AssetRootKind::GameRoot => "GAME_ROOT",
            AssetRootKind::ModDir => "MOD_DIR",
            AssetRootKind::UserOverride => "USER_OVERRIDE",
        }
    }
}

/// 宿主配置的各逻辑根基路径（`None` = 该根未装配，解析返回 `None` 而非猜路径）。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AssetRootBases {
    pub bundled_assets: Option<String>,
    pub game_root: Option<String>,
    pub mod_root: Option<String>,
    /// 玩家覆盖根；缺省回退 `game_root`（Kotlin 表中 USER 物理上在 gameRoot）。
    pub user_root: Option<String>,
}

impl AssetRootBases {
    /// 取某来源对应的根基；`UserOverride` 优先 `user_root`，缺省回退 `game_root`。
    pub fn base_for(&self, origin: AssetOrigin) -> Option<&str> {
        match AssetRootKind::from_origin(origin) {
            AssetRootKind::BundledAssets => self.bundled_assets.as_deref(),
            AssetRootKind::GameRoot => self.game_root.as_deref(),
            AssetRootKind::ModDir => self.mod_root.as_deref(),
            AssetRootKind::UserOverride => {
                self.user_root.as_deref().or_else(|| self.game_root.as_deref())
            }
        }
    }
}

/// 把合法资产键拼到根基后（统一用 `/` 分隔；Windows 宿主可自行转原生分隔符）。
/// 根基为空时只返回键本身（相对路径），不产生前导 `/`。
pub fn join_relative(root_base: &str, key: &AssetKey) -> String {
    // 逻辑资产路径统一 `/`（AssetKey 拒绝反斜杠）；根基里的 Windows 分隔符先归一，再去尾斜杠。
    let normalized = root_base.replace('\\', "/");
    let base = normalized.trim_end_matches('/');
    if base.is_empty() {
        key.as_str().to_string()
    } else {
        format!("{base}/{}", key.as_str())
    }
}

/// 根解析一步到位：来源 + 根基 + 键 → 根基下的相对路径；根未装配返回 `None`。
pub fn resolve_asset_path(bases: &AssetRootBases, origin: AssetOrigin, key: &AssetKey) -> Option<String> {
    bases.base_for(origin).map(|base| join_relative(base, key))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn origin_to_root_and_user_fallback() {
        assert_eq!(AssetRootKind::from_origin(AssetOrigin::Bundled), AssetRootKind::BundledAssets);
        assert_eq!(AssetRootKind::from_origin(AssetOrigin::Pack), AssetRootKind::GameRoot);
        assert_eq!(AssetRootKind::from_origin(AssetOrigin::Mod), AssetRootKind::ModDir);
        assert_eq!(AssetRootKind::from_origin(AssetOrigin::User), AssetRootKind::UserOverride);

        let bases = AssetRootBases {
            bundled_assets: Some("/apk/assets".into()),
            game_root: Some("D:/game".into()),
            mod_root: Some("D:/game/mods".into()),
            user_root: None,
        };
        // USER 未配独立根 → 回退 game_root。
        assert_eq!(bases.base_for(AssetOrigin::User), Some("D:/game"));
        assert_eq!(bases.base_for(AssetOrigin::Mod), Some("D:/game/mods"));
        assert_eq!(bases.base_for(AssetOrigin::Bundled), Some("/apk/assets"));
    }

    #[test]
    fn join_trims_separator_and_resolves() {
        let key = AssetKey::require("bg/教室.png");
        assert_eq!(join_relative("D:/game/", &key), "D:/game/bg/教室.png");
        assert_eq!(join_relative("D:\\game\\", &key), "D:/game/bg/教室.png");
        assert_eq!(join_relative("", &key), "bg/教室.png");

        let bases = AssetRootBases { game_root: Some("D:/game".into()), ..Default::default() };
        assert_eq!(
            resolve_asset_path(&bases, AssetOrigin::Pack, &key).as_deref(),
            Some("D:/game/bg/教室.png")
        );
        // 未装配的根不猜路径。
        assert_eq!(resolve_asset_path(&bases, AssetOrigin::Mod, &key), None);
    }
}
