//! 持久化域派生、载体路由与 Mod CSV 稳定角色身份键。
//!
//! 源 `core/vars/PersistenceDomains.kt`（ERA Runtime 2.0 §8 持久化域矩阵；ABI-6 路由面）。
//! 域由变量声明三旗标派生（`!isSavedata` / `isCharacterData` / `isGlobal`），不是 Mod 自由选择。
//! 纯函数、无状态；`domain_of` 吃布尔旗标，调用点从 `VarDef` 投影，避免反向依赖 store/ir。

/// 持久化域（`PersistenceDomains.kt:42-54`）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PersistenceDomain {
    /// 每槽（saveNN.sav / saveNN.sav.rt2）。
    Slot,
    /// 跨槽共享（global.sav / global.rt2，仅 SAVEGLOBAL 落盘）。
    Global,
    /// 角色块 / 稳定角色身份键。
    Character,
    /// 实体组件与关系图（恒 .rt2，按槽走；SAVEGLOBAL 不带实体载荷）。
    Entity,
}

/// 物理载体（`PersistenceDomains.kt:57-65`）。Mod 侧一律 .rt2 家族，Base 侧一律原版载体。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SaveCarrier {
    SavSlot,
    SavCharaBlock,
    GlobalSav,
    GlobalRt2,
    Rt2Chunk,
    Rt2Chara,
    Rt2Entity,
}

/// 存档操作（写触发与读触发配对，`PersistenceDomains.kt:68-73`）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SaveOperation {
    SaveGame,
    LoadGame,
    SaveGlobal,
    LoadGlobal,
}

/// 一条派生结果：域 + 载体 + 写触发 + 读触发（`PersistenceDomains.kt:76-81`）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PersistenceRoute {
    pub domain: PersistenceDomain,
    pub carrier: SaveCarrier,
    pub write_trigger: SaveOperation,
    pub read_trigger: SaveOperation,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CsvNoErrorKind {
    NonPositive,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CsvNoError {
    pub kind: CsvNoErrorKind,
    pub value: i32,
}

impl std::fmt::Display for CsvNoError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.kind {
            CsvNoErrorKind::NonPositive => write!(
                f,
                "CSV 番号必须 > 0（NO=0 是 ADDVOIDCHARA 匿名角色，无稳定实例身份，v1 不支持）: {}",
                self.value
            ),
        }
    }
}

impl std::error::Error for CsvNoError {}

/// 原版 CSV 番号（NO 值）；0 = ADDVOIDCHARA 匿名角色，v1 不支持持久化，构造期拒绝
/// （`PersistenceDomains.kt:107-111`）。字段私有，只能经 [`CsvNo::new`] 构造。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CsvNo {
    no: i32,
}

impl CsvNo {
    pub fn new(no: i32) -> Result<Self, CsvNoError> {
        if no > 0 {
            Ok(CsvNo { no })
        } else {
            Err(CsvNoError { kind: CsvNoErrorKind::NonPositive, value: no })
        }
    }

    pub fn no(self) -> i32 {
        self.no
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntityIdentityErrorKind {
    Null,
    Malformed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EntityIdentityError {
    pub kind: EntityIdentityErrorKind,
    pub entity_id: i64,
}

impl std::fmt::Display for EntityIdentityError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.kind {
            EntityIdentityErrorKind::Null => f.write_str("角色身份不能是 NULL EntityId"),
            EntityIdentityErrorKind::Malformed => {
                write!(f, "角色身份 EntityId 非良构: {:x}", self.entity_id)
            }
        }
    }
}

impl std::error::Error for EntityIdentityError {}

/// 投射扩展角色的 EntityId；NULL(0) 与非良构一律拒绝（`PersistenceDomains.kt:114-120`）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EntityIdentity {
    entity_id: i64,
}

impl EntityIdentity {
    pub fn new(entity_id: i64) -> Result<Self, EntityIdentityError> {
        if entity_id == EntityIdCodec::NULL {
            return Err(EntityIdentityError {
                kind: EntityIdentityErrorKind::Null,
                entity_id,
            });
        }
        if !EntityIdCodec::is_well_formed(entity_id) {
            return Err(EntityIdentityError {
                kind: EntityIdentityErrorKind::Malformed,
                entity_id,
            });
        }
        Ok(EntityIdentity { entity_id })
    }

    pub fn entity_id(self) -> i64 {
        self.entity_id
    }
}

/// 稳定角色身份（`PersistenceDomains.kt:105-122`）：只许 CSV 番号或投射 EntityId，
/// 结构上不提供「注册下标」形态（DELCHARA 平移注册下标而非 NO，下标做键会串位）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CharIdentity {
    CsvNo(CsvNo),
    Entity(EntityIdentity),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModCsvValueKeyErrorKind {
    EmptyPackageId,
    EmptyTableId,
    EmptyKeyword,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ModCsvValueKeyError {
    pub kind: ModCsvValueKeyErrorKind,
}

impl std::fmt::Display for ModCsvValueKeyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self.kind {
            ModCsvValueKeyErrorKind::EmptyPackageId => "packageId 为空",
            ModCsvValueKeyErrorKind::EmptyTableId => "tableId 为空",
            ModCsvValueKeyErrorKind::EmptyKeyword => "CSV 关键字为空",
        })
    }
}

impl std::error::Error for ModCsvValueKeyError {}

/// Mod 注入 CSV 值的持久化键（`PersistenceDomains.kt:132-149`）。
/// `keyword` 保持原样大小写（CSV 关键字是 ERB 命名归一的例外，精确匹配，见 `:127-130`）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModCsvValueKey {
    pub package_id: String,
    pub table_id: String,
    pub keyword: String,
    pub identity: CharIdentity,
}

impl ModCsvValueKey {
    /// 构造期只做非空校验；包名/表名归一由 [`CsvIdentityKeys::key_of`] 负责。
    pub fn new(
        package_id: impl Into<String>,
        table_id: impl Into<String>,
        keyword: impl Into<String>,
        identity: CharIdentity,
    ) -> Result<Self, ModCsvValueKeyError> {
        let package_id = package_id.into();
        let table_id = table_id.into();
        let keyword = keyword.into();
        if package_id.trim().is_empty() {
            return Err(ModCsvValueKeyError { kind: ModCsvValueKeyErrorKind::EmptyPackageId });
        }
        if table_id.trim().is_empty() {
            return Err(ModCsvValueKeyError { kind: ModCsvValueKeyErrorKind::EmptyTableId });
        }
        if keyword.trim().is_empty() {
            return Err(ModCsvValueKeyError { kind: ModCsvValueKeyErrorKind::EmptyKeyword });
        }
        Ok(ModCsvValueKey { package_id, table_id, keyword, identity })
    }
}

impl std::fmt::Display for ModCsvValueKey {
    /// 诊断/对账稳定文本形（关键字原样，身份按形态渲染，`PersistenceDomains.kt:145-148`）。
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.identity {
            CharIdentity::CsvNo(c) => write!(f, "{}/{}[{}]@NO={}", self.package_id, self.table_id, self.keyword, c.no),
            CharIdentity::Entity(e) => write!(
                f,
                "{}/{}[{}]@EID={:x}",
                self.package_id, self.table_id, self.keyword, e.entity_id
            ),
        }
    }
}

/// 域派生与载体路由唯一入口（`PersistenceDomains.kt:152-195`）。
pub struct PersistenceDomains;

impl PersistenceDomains {
    /// 从变量三旗标派生持久化域；不可存档返回 None。
    /// 优先级复刻 SaveCapture.kt:117-118（CHARACTER 先于 GLOBAL，!isSavedata 不入域）。
    pub fn domain_of(
        is_savedata: bool,
        is_character_data: bool,
        is_global: bool,
    ) -> Option<PersistenceDomain> {
        match (is_savedata, is_character_data, is_global) {
            (false, _, _) => None,
            (true, true, _) => Some(PersistenceDomain::Character),
            (true, false, true) => Some(PersistenceDomain::Global),
            (true, false, false) => Some(PersistenceDomain::Slot),
        }
    }

    /// 域 + Base/Mod → 载体与触发配对（`PersistenceDomains.kt:172-190`）。
    /// `is_mod` 是装载期事实（声明来自哪个 Package），不是 Mod 可填字段；
    /// ENTITY 域与 is_mod 无关（实体恒 .rt2、按槽走）。
    pub fn route_of(domain: PersistenceDomain, is_mod: bool) -> PersistenceRoute {
        match domain {
            PersistenceDomain::Slot => {
                if is_mod {
                    PersistenceRoute {
                        domain,
                        carrier: SaveCarrier::Rt2Chunk,
                        write_trigger: SaveOperation::SaveGame,
                        read_trigger: SaveOperation::LoadGame,
                    }
                } else {
                    PersistenceRoute {
                        domain,
                        carrier: SaveCarrier::SavSlot,
                        write_trigger: SaveOperation::SaveGame,
                        read_trigger: SaveOperation::LoadGame,
                    }
                }
            }
            PersistenceDomain::Global => {
                if is_mod {
                    PersistenceRoute {
                        domain,
                        carrier: SaveCarrier::GlobalRt2,
                        write_trigger: SaveOperation::SaveGlobal,
                        read_trigger: SaveOperation::LoadGlobal,
                    }
                } else {
                    PersistenceRoute {
                        domain,
                        carrier: SaveCarrier::GlobalSav,
                        write_trigger: SaveOperation::SaveGlobal,
                        read_trigger: SaveOperation::LoadGlobal,
                    }
                }
            }
            PersistenceDomain::Character => {
                if is_mod {
                    PersistenceRoute {
                        domain,
                        carrier: SaveCarrier::Rt2Chara,
                        write_trigger: SaveOperation::SaveGame,
                        read_trigger: SaveOperation::LoadGame,
                    }
                } else {
                    PersistenceRoute {
                        domain,
                        carrier: SaveCarrier::SavCharaBlock,
                        write_trigger: SaveOperation::SaveGame,
                        read_trigger: SaveOperation::LoadGame,
                    }
                }
            }
            PersistenceDomain::Entity => PersistenceRoute {
                domain,
                carrier: SaveCarrier::Rt2Entity,
                write_trigger: SaveOperation::SaveGame,
                read_trigger: SaveOperation::LoadGame,
            },
        }
    }

    /// 便捷入口：不可存档返回 None（与 [`Self::domain_of`] 同口径）。
    pub fn route_of_flags(
        is_savedata: bool,
        is_character_data: bool,
        is_global: bool,
        is_mod: bool,
    ) -> Option<PersistenceRoute> {
        Self::domain_of(is_savedata, is_character_data, is_global)
            .map(|d| Self::route_of(d, is_mod))
    }
}

/// 角色身份键归一辅助（`PersistenceDomains.kt:202-216`）：
/// 表名/包名按变量层口径大写归一（标识符），关键字原样保留。
pub struct CsvIdentityKeys;

impl CsvIdentityKeys {
    /// 表名/包名等标识符归一（Config.cs:33 OrdinalIgnoreCase 口径；ASCII 标识符下 `to_uppercase` 等价）。
    pub fn normalize_identifier(raw: &str) -> String {
        raw.trim().to_uppercase()
    }

    /// 构造持久化键：包名/表名归一、关键字原样（`PersistenceDomains.kt:210-216`）。
    pub fn key_of(
        package_id: &str,
        raw_table_id: &str,
        raw_keyword: &str,
        identity: CharIdentity,
    ) -> Result<ModCsvValueKey, ModCsvValueKeyError> {
        ModCsvValueKey::new(
            Self::normalize_identifier(package_id),
            Self::normalize_identifier(raw_table_id),
            raw_keyword,
            identity,
        )
    }
}

/// EntityId 位域最小良构判定（源 `core/entity/EntityIdCodec.kt:77-78`）。
/// 完整编解码（encode/pkg/generation/slot/matches）尚无 Rust 落点，待 entity crate 落地后替换；
/// 此处只取 PersistenceDomains 构造期需要的 `isWellFormed` 半边，避免反向依赖。
struct EntityIdCodec;

impl EntityIdCodec {
    const NULL: i64 = 0;

    fn is_well_formed(id: i64) -> bool {
        id != Self::NULL && id >= 0 && ((id >> 48) & 0x7FFF) != 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn domain_priority_character_before_global() {
        assert_eq!(PersistenceDomains::domain_of(false, true, true), None);
        assert_eq!(PersistenceDomains::domain_of(true, true, true), Some(PersistenceDomain::Character));
        assert_eq!(PersistenceDomains::domain_of(true, false, true), Some(PersistenceDomain::Global));
        assert_eq!(PersistenceDomains::domain_of(true, false, false), Some(PersistenceDomain::Slot));
    }

    #[test]
    fn route_matrix_base_vs_mod() {
        let base_slot = PersistenceDomains::route_of(PersistenceDomain::Slot, false);
        assert_eq!(base_slot.carrier, SaveCarrier::SavSlot);
        assert_eq!(base_slot.write_trigger, SaveOperation::SaveGame);
        let mod_slot = PersistenceDomains::route_of(PersistenceDomain::Slot, true);
        assert_eq!(mod_slot.carrier, SaveCarrier::Rt2Chunk);
        let base_global = PersistenceDomains::route_of(PersistenceDomain::Global, false);
        assert_eq!(base_global.carrier, SaveCarrier::GlobalSav);
        assert_eq!(base_global.write_trigger, SaveOperation::SaveGlobal);
        let mod_global = PersistenceDomains::route_of(PersistenceDomain::Global, true);
        assert_eq!(mod_global.carrier, SaveCarrier::GlobalRt2);
        let mod_chara = PersistenceDomains::route_of(PersistenceDomain::Character, true);
        assert_eq!(mod_chara.carrier, SaveCarrier::Rt2Chara);
        // ENTITY 与 is_mod 无关，恒 .rt2 按槽走。
        assert_eq!(PersistenceDomains::route_of(PersistenceDomain::Entity, false).carrier, SaveCarrier::Rt2Entity);
        assert_eq!(PersistenceDomains::route_of(PersistenceDomain::Entity, true).carrier, SaveCarrier::Rt2Entity);
    }

    #[test]
    fn csv_key_normalizes_identifiers_but_preserves_keyword() {
        let key = CsvIdentityKeys::key_of(" pkg ", " chara ", "MyKey", CharIdentity::CsvNo(CsvNo::new(3).unwrap()))
            .unwrap();
        assert_eq!(key.package_id, "PKG");
        assert_eq!(key.table_id, "CHARA");
        assert_eq!(key.keyword, "MyKey"); // 原样大小写
        assert_eq!(key.to_string(), "PKG/CHARA[MyKey]@NO=3");
        assert_eq!(CsvNo::new(0).unwrap_err().kind, CsvNoErrorKind::NonPositive);
        assert_eq!(EntityIdentity::new(0).unwrap_err().kind, EntityIdentityErrorKind::Null);
        // 符号位为 1（负数）或 pkg 段为 0 均非良构。
        assert_eq!(EntityIdentity::new(-1).unwrap_err().kind, EntityIdentityErrorKind::Malformed);
        assert_eq!(
            EntityIdentity::new(0x0000_0000_0000_1234).unwrap_err().kind,
            EntityIdentityErrorKind::Malformed
        );
        let good = EntityIdentity::new(0x0001_0000_0000_0001).unwrap();
        assert_eq!(good.entity_id(), 0x0001_0000_0000_0001);
        assert_eq!(
            ModCsvValueKey::new(" ", "T", "K", CharIdentity::CsvNo(CsvNo::new(1).unwrap()))
                .unwrap_err()
                .kind,
            ModCsvValueKeyErrorKind::EmptyPackageId
        );
        assert_eq!(
            ModCsvValueKey::new("P", " ", "K", CharIdentity::CsvNo(CsvNo::new(1).unwrap()))
                .unwrap_err()
                .kind,
            ModCsvValueKeyErrorKind::EmptyTableId
        );
        assert_eq!(
            ModCsvValueKey::new("P", "T", " ", CharIdentity::CsvNo(CsvNo::new(1).unwrap()))
                .unwrap_err()
                .kind,
            ModCsvValueKeyErrorKind::EmptyKeyword
        );
    }
}
