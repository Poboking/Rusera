//! 引擎家族与方言枚举（源 `core/compat/CompatFacets.kt:3-36`）。
//!
//! 方言三轴的语义权威是 `specs/engine-profiles.yaml` 的 `dialect.*`；
//! 本模块只承载 Kotlin 侧同名枚举与 `EngineDialect` 数据形状。

/// 复刻目标引擎家族（`CompatFacets.kt:3-7`）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum EngineFamily {
    /// 蛇版 4.981（复刻主目标）。
    Snake4981,
    /// 反编译基线 emuera-cs 1.824 + EMv18/EEv57。
    EmEe1824V22,
    /// v24 1824 档。
    V24_1824,
}

/// 字符串比较方言（`CompatFacets.kt:9-12`）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum StringCompareDialect {
    /// 旧行为：`a < b` 与 `a > b` 都走小于比较（两串皆 LT）。
    LegacyBothLt,
    /// 修正：`<`/`>` 各自正确方向。
    Fixed,
}

/// `NICKNAME` 关键字策略（`CompatFacets.kt:14-17`）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum NicknameKeywordPolicy {
    /// 只收 `NAME`/`CALLNAME`。
    NameCallnameOnly,
    /// 额外收 `NICKNAME`/`MASTERNAME`。
    WithNicknameMasterName,
}

/// `RELATION` 逆引表是否收录 `MASTERNAME` 列（`CompatFacets.kt:27-30`）。
///
/// 与 [`NicknameKeywordPolicy`] 不冗余：EM 把 `MASTERNAME` 写进 `relationDic`
/// （`RELATION:MASTER:"<名>"` 可解析），但 `GetKeywordDictionary` 无对应 case；
/// v24 两者都有，snake/cs 两者都无。真源 `specs/engine-profiles.yaml` 的 `dialect.relation_mastername`。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RelationMasternamePolicy {
    Excluded,
    Included,
}

/// 一个引擎家族的三轴方言（`CompatFacets.kt:32-36`）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EngineDialect {
    pub string_compare: StringCompareDialect,
    pub nickname_keywords: NicknameKeywordPolicy,
    pub relation_mastername: RelationMasternamePolicy,
}
