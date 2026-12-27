//! 资产来源与所有权主体（源 `core/asset/AssetOrigin.kt`）。
//!
//! 排序即优先级：[`AssetOrigin::rank`] 大者胜。`MOD` 与 `USER` 走读时覆盖、不物化到 gameRoot。

/// 资产来源四类（`AssetOrigin.kt:16-27`）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum AssetOrigin {
    /// APK assets → 首次铺到 gameRoot；仅安装器可写；内容不符即还原。
    Bundled,
    /// gameRoot（素材包落盘）；按 digest 还原/删除。
    Pack,
    /// mod 目录内不落盘；不参与 heal；声明消失即失效。
    Mod,
    /// gameRoot（玩家手改/导入）；永不还原。
    User,
}

impl AssetOrigin {
    pub fn rank(self) -> i32 {
        match self {
            AssetOrigin::Bundled => 0,
            AssetOrigin::Pack => 1,
            AssetOrigin::Mod => 2,
            AssetOrigin::User => 3,
        }
    }

    pub fn token(self) -> &'static str {
        match self {
            AssetOrigin::Bundled => "BUNDLED",
            AssetOrigin::Pack => "PACK",
            AssetOrigin::Mod => "MOD",
            AssetOrigin::User => "USER",
        }
    }

    /// 大小写敏感、只认四个 token；认不出返回 `None`（fail-closed）。
    pub fn parse(token: &str) -> Option<Self> {
        match token {
            "BUNDLED" => Some(AssetOrigin::Bundled),
            "PACK" => Some(AssetOrigin::Pack),
            "MOD" => Some(AssetOrigin::Mod),
            "USER" => Some(AssetOrigin::User),
            _ => None,
        }
    }
}

/// 所有权主体类别（`AssetOrigin.kt:30-40`），与 [`AssetOrigin`] 一一对应但保留独立维度。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum AssetOwnerKind {
    Engine,
    Pack,
    User,
    Mod,
}

impl AssetOwnerKind {
    pub fn token(self) -> &'static str {
        match self {
            AssetOwnerKind::Engine => "ENGINE",
            AssetOwnerKind::Pack => "PACK",
            AssetOwnerKind::User => "USER",
            AssetOwnerKind::Mod => "MOD",
        }
    }

    pub fn parse(token: &str) -> Option<Self> {
        match token {
            "ENGINE" => Some(AssetOwnerKind::Engine),
            "PACK" => Some(AssetOwnerKind::Pack),
            "USER" => Some(AssetOwnerKind::User),
            "MOD" => Some(AssetOwnerKind::Mod),
            _ => None,
        }
    }

    /// 对应 Kotlin `enum class` 的 `ordinal`（声明序：ENGINE=0,PACK=1,USER=2,MOD=3）。
    pub fn ordinal(self) -> i32 {
        match self {
            AssetOwnerKind::Engine => 0,
            AssetOwnerKind::Pack => 1,
            AssetOwnerKind::User => 2,
            AssetOwnerKind::Mod => 3,
        }
    }
}

/// 所有权主体 = 「谁声明了这个资产」（`AssetOrigin.kt:50-73`）。
/// 身份 = (`key`, `origin`, `owner`) 三元组唯一。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AssetOwner {
    pub kind: AssetOwnerKind,
    pub id: String,
    pub version: String,
}

impl AssetOwner {
    pub const MAX_ID_LENGTH: usize = 128;

    pub fn new(kind: AssetOwnerKind, id: impl Into<String>, version: impl Into<String>) -> Result<Self, String> {
        let id = id.into();
        let version = version.into();
        if id.trim().is_empty() {
            return Err(format!("AssetOwner.id 不得为空（kind={:?}）", kind));
        }
        if crate::asset_key::utf16_len(&id) > Self::MAX_ID_LENGTH {
            return Err(format!("AssetOwner.id 超长：{} > {}", crate::asset_key::utf16_len(&id), Self::MAX_ID_LENGTH));
        }
        if crate::asset_key::utf16_len(&version) > Self::MAX_ID_LENGTH {
            return Err(format!("AssetOwner.version 超长：{}", crate::asset_key::utf16_len(&version)));
        }
        Ok(AssetOwner { kind, id, version })
    }

    pub fn engine() -> Self {
        AssetOwner { kind: AssetOwnerKind::Engine, id: "engine".to_string(), version: String::new() }
    }

    pub fn user() -> Self {
        AssetOwner { kind: AssetOwnerKind::User, id: "user".to_string(), version: String::new() }
    }

    pub fn pack(package_id: impl Into<String>, version: impl Into<String>) -> Result<Self, String> {
        Self::new(AssetOwnerKind::Pack, package_id, version)
    }

    pub fn mod_(package_id: impl Into<String>, version: impl Into<String>) -> Result<Self, String> {
        Self::new(AssetOwnerKind::Mod, package_id, version)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn origin_rank_and_parse() {
        assert_eq!(AssetOrigin::User.rank(), 3);
        assert_eq!(AssetOrigin::parse("MOD"), Some(AssetOrigin::Mod));
        assert_eq!(AssetOrigin::parse("mod"), None);
        assert_eq!(AssetOwnerKind::parse("ENGINE"), Some(AssetOwnerKind::Engine));
    }

    #[test]
    fn owner_validation_and_factories() {
        assert!(AssetOwner::new(AssetOwnerKind::Pack, "p", "1").is_ok());
        assert!(AssetOwner::new(AssetOwnerKind::Pack, "  ", "").is_err());
        assert_eq!(AssetOwner::engine().id, "engine");
        assert_eq!(AssetOwner::user().kind, AssetOwnerKind::User);
    }
}
