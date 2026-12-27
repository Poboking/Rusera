//! Mod 注入 CSV 关键字的**注入位计划**（源 `core/vars/ModCsvValues.kt` 的变量域部分，573 行）。
//!
//! 本模块只落变量域纯逻辑：[`InjectedCell`]、[`ModCsvInjectionPlan`]、[`ModCsvCapacityLimitException`]、
//! [`shrink_dims`]。W28-L5r4 起本类型经 `rusera-vm-save` 公共 re-export 成为 save 编排层
//! （`save_service::EntityRefVariableGateway`）与侧车接线（`w25_l5_save_wiring::SidecarSaveWiring`）
//! 的强类型计划；save 侧不再保留不透明 `payload` 占位。
//!
//! ## 与 save 域的边界（不重复造类型）
//! - 值袋 `CsvValueSlot`/`CsvValue`/`ModCsvValueBag` 及其 `.rt2` 编解码已在
//!   `rusera-vm-save/src/mod_save.rs:385-442` 落地（`R2CV` 段），本 crate **不重复定义**；
//!   计划只负责「哪些变量/下标是注入位、物理列长与容量守卫、Base 截断长度」。
//! - `ModCsvValueBagSink` / `ModCsvValueSampler` / `ModCsvValueRestorer`（`ModCsvValues.kt:247-559`）
//!   深耦合 `VariableStore`/`CharacterTable`/`VarDef`/`VariableCode`/`EntityIdRemapTable`
//!   （store/** 禁改）与 save 编解码，属存档采集/恢复 runtime 缺口，写进「需接线」清单，不在此落桩。
//!
//! ## 语义要点（`ModCsvValues.kt:83-231`）
//! - 只收 `alias = false` 的绑定（`.als` 只写反查表，不占命名位）；`index < baseCapacity` 的绑定
//!   属于 Base，不进计划。
//! - 硬上界守卫（CONTRACT-RT2-M14B-IMPL §1 裁定 2）：单表注入增量 > [`MAX_INJECTION_INCREMENT`]
//!   或推导后绝对容量 > [`MAX_TABLE_CAPACITY`] ⇒ 整包拒绝（[`ModCsvCapacityLimitException`]），
//!   不钳制、不静默截断。
//! - `baseDimsOf`：显式 `base_dims` 优先；缺席按「扁平容量守恒」推导（末维不变，首维 = base/末维，
//!   整除时），否则退化成 `[base, 1]`。

use std::collections::BTreeMap;

use crate::persistence_domains::CsvIdentityKeys;

/// 单表注入增量硬上界：`required - base` 不得超过它（`ModCsvValues.kt:183`）。
pub const MAX_INJECTION_INCREMENT: i32 = 4096;
/// 推导后单表绝对容量硬上界（`ModCsvValues.kt:186`）。
pub const MAX_TABLE_CAPACITY: i32 = 65536;

/// 变量存储形态投影（Kotlin `Storage`；只区分计划关心的三类，其余归 [`CsvVarStorage::Other`]）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CsvVarStorage {
    /// 角色 1 维整数列（`C_INT1`）。
    CInt1,
    /// 角色 2 维整数列（`C_INT2`，CDFLAG 一类；v1 不持久化，仅 Base 截断长度推导用）。
    CInt2,
    /// 角色 1 维字符串列（`C_STR1`）。
    CStr1,
    /// 其他存储形态（不在本波扩容面）。
    Other,
}

impl CsvVarStorage {
    pub fn is_c_int2(self) -> bool {
        matches!(self, CsvVarStorage::CInt2)
    }
}

/// Mod 注入 CSV 关键字在角色列上的一个「注入位」（`ModCsvValues.kt:16-21`）。
///
/// `table_id` 已按表名归一（大写）；`keyword` 保持原文大小写（[`crate::persistence_domains::ModCsvValueKey`]
/// 的口径）；`package_id` 保留 manifest 原文——它要与 `ModStorageSection.packageId` 逐字对上，
/// 故不能走 [`CsvIdentityKeys::key_of`] 的包名归一。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InjectedCell {
    pub index: i32,
    pub package_id: String,
    pub table_id: String,
    pub keyword: String,
}

/// 注入位容量越界（`ModCsvValues.kt:238-239`）：**整包拒绝**，不钳制、不静默截断。
/// `reasons` 逐条说明（每个越界变量一条），由调用方原样上日志/警告面。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModCsvCapacityLimitException {
    pub reasons: Vec<String>,
}

impl std::fmt::Display for ModCsvCapacityLimitException {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.reasons.join("；"))
    }
}

impl std::error::Error for ModCsvCapacityLimitException {}

/// 声明的 CSV 关键字绑定（Kotlin `patch.CsvKeywordBinding` 的离线最小投影）。
///
/// 生产接线时由 `rusera-vm-patch::model`/`declaration_registry` 的 `CsvKeywordBinding` 转换；
/// 本 crate 不反向依赖 patch。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeclaredCsvKeyword {
    /// 是否别名绑定（`.als`）；别名不进计划、不新造位。
    pub alias: bool,
    /// 关键字在表内的显式下标（`>= 0`；`-1` 自动分配不参与显式下标推导）。
    pub index: i32,
    /// 所属 manifest 包标识（原文，不做包名归一）。
    pub package_id: String,
}

/// 注入位计划：哪些变量、哪些下标是 Mod 注入的，注入位的持久化键怎么拼（`ModCsvValues.kt:94-231`）。
///
/// 与 `DeclarationSnapshot` 解耦（构造只吃扁平参数）；生产侧由 patch 声明注册表
/// （`rusera-vm-patch`，本 lane 禁改）把 `CsvKeywordBinding` 转成 [`DeclaredCsvKeyword`] 后经
/// [`ModCsvInjectionPlan::of`] 构造，转换接线留待 patch/session lane。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ModCsvInjectionPlan {
    /// 表名（归一）→ 变量名（归一）。
    table_to_var: BTreeMap<String, String>,
    /// 变量名（归一）→ Base 扁平容量（1 维长度；2 维为各维乘积）。
    base_capacities: BTreeMap<String, i32>,
    /// 变量名（归一）→ Base 2 维形状（仅 C_INT2 写 `.sav` 截断时用；缺席按守恒推导）。
    base_dims: BTreeMap<String, Vec<i32>>,
    /// 变量名（归一）→ 注入位（已按 index 升序）。
    cells_by_var: BTreeMap<String, Vec<InjectedCell>>,
}

impl ModCsvInjectionPlan {
    /// 空计划（`ModCsvValues.kt:188-189`）。
    pub const EMPTY: Self = Self {
        table_to_var: BTreeMap::new(),
        base_capacities: BTreeMap::new(),
        base_dims: BTreeMap::new(),
        cells_by_var: BTreeMap::new(),
    };

    pub fn is_empty(&self) -> bool {
        self.cells_by_var.is_empty()
    }

    /// 有计划（含注入位）的变量名集合（归一）。
    pub fn var_names(&self) -> impl Iterator<Item = &str> {
        self.cells_by_var.keys().map(String::as_str)
    }

    /// 表名（归一）→ 变量名（归一）；无对应变量返回 `None`（`ModCsvValues.kt:107`）。
    pub fn var_of(&self, table: &str) -> Option<&str> {
        self.table_to_var.get(&norm_name(table)).map(String::as_str)
    }

    pub fn base_capacity_of(&self, var_name: &str) -> Option<i32> {
        self.base_capacities.get(&norm_name(var_name)).copied()
    }

    /// 变量的全部注入位（无则空切片，`ModCsvValues.kt:111`）。
    pub fn cells_of(&self, var_name: &str) -> &[InjectedCell] {
        self.cells_by_var
            .get(&norm_name(var_name))
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    pub fn cell_at(&self, var_name: &str, index: i32) -> Option<&InjectedCell> {
        self.cells_of(var_name).iter().find(|c| c.index == index)
    }

    /// 该变量注入位要求的**物理列长**（最大注入下标 + 1）；无注入位 ⇒ `None`。
    ///
    /// 硬上界守卫：增量 > [`MAX_INJECTION_INCREMENT`] 或推导后绝对容量 > [`MAX_TABLE_CAPACITY`]
    /// ⇒ 返回 [`ModCsvCapacityLimitException`]（整包拒绝，不钳制、不静默截断，`ModCsvValues.kt:123-139`）。
    pub fn required_capacity_of(&self, var_name: &str) -> Result<Option<i32>, ModCsvCapacityLimitException> {
        let key = norm_name(var_name);
        let Some(cells) = self.cells_by_var.get(&key) else {
            return Ok(None);
        };
        let Some(base) = self.base_capacities.get(&key) else {
            return Ok(None);
        };
        // `cells_by_var` 只在 push 前创建/取空项，向量非空；下标已按升序排序。
        let max_index = cells
            .last()
            .expect("cells_by_var never stores an empty vector")
            .index;
        let required = i64::from(max_index) + 1;
        let increment = required - i64::from(*base);
        if increment > i64::from(MAX_INJECTION_INCREMENT)
            || required > i64::from(MAX_TABLE_CAPACITY)
        {
            return Err(ModCsvCapacityLimitException {
                reasons: vec![format!(
                    "变量 {var_name}：Base={base}，注入位要求 {required}（增量 {increment}，上限 \
                     增量 {MAX_INJECTION_INCREMENT} / 绝对 {MAX_TABLE_CAPACITY}）"
                )],
            });
        }
        let required = i32::try_from(required).map_err(|_| ModCsvCapacityLimitException {
            reasons: vec![format!(
                "变量 {var_name}：注入位要求 {required} 超出 i32 可表示容量"
            )],
        })?;
        Ok(Some(required))
    }

    /// 注入位判定：该变量已知 Base 容量且 `index >= base`（`ModCsvValues.kt:142-145`）。
    pub fn is_injected(&self, var_name: &str, index: i32) -> bool {
        match self.base_capacities.get(&norm_name(var_name)) {
            Some(base) => index >= *base,
            None => false,
        }
    }

    /// Base 侧要写进 `.sav` 的长度（`ModCsvValues.kt:152-160`）：
    /// C_INT2 是 Base 2 维形状的乘积；C_INT1/C_STR1 直接是 [`Self::base_capacity_of`]；
    /// `None` = 该变量没有 Base 容量记录 ⇒ 调用方按现状全长写（不截断，宁可不抽离也不丢值）。
    pub fn base_length(&self, var_name: &str, storage: CsvVarStorage, dims: &[i32]) -> Option<i32> {
        let key = norm_name(var_name);
        let base = self.base_capacities.get(&key).copied()?;
        if storage.is_c_int2() {
            Some(self.base_dims_of(var_name, dims).iter().product())
        } else {
            Some(base)
        }
    }

    /// Base 侧的 2 维形状（`ModCsvValues.kt:169-178`）。
    ///
    /// 显式 `base_dims` 优先；缺席时按「扁平容量守恒」推导（[`shrink_dims`]）。
    pub fn base_dims_of(&self, var_name: &str, dims: &[i32]) -> Vec<i32> {
        let key = norm_name(var_name);
        if let Some(explicit) = self.base_dims.get(&key) {
            return explicit.clone();
        }
        match self.base_capacities.get(&key) {
            Some(base) => shrink_dims(*base, dims),
            None => dims.to_vec(),
        }
    }

    /// 扁平构造（`ModCsvValues.kt:197-220`）。
    ///
    /// - `base_capacities`：变量名（原文或归一均可）→ Base 扁平容量；
    /// - `declared`：表名（归一）→ 关键字原文 → 绑定（`DeclarationSnapshot.declaredCsvKeywords`）；
    /// - `table_to_var`：表名 → 变量名（如 `CFLAG`→`CFLAG`、`CDFLAG1`→`CDFLAG`）；
    /// - `base_dims`：变量名 → Base 2 维形状（仅 C_INT2 需要）。
    pub fn of(
        base_capacities: impl IntoIterator<Item = (String, i32)>,
        declared: &BTreeMap<String, BTreeMap<String, DeclaredCsvKeyword>>,
        table_to_var: impl IntoIterator<Item = (String, String)>,
        base_dims: impl IntoIterator<Item = (String, Vec<i32>)>,
    ) -> Self {
        let caps: BTreeMap<String, i32> = base_capacities
            .into_iter()
            .map(|(n, c)| (norm_name(&n), c))
            .collect();
        let vars: BTreeMap<String, String> = table_to_var
            .into_iter()
            .map(|(t, v)| (norm_name(&t), norm_name(&v)))
            .collect();
        let dims: BTreeMap<String, Vec<i32>> = base_dims
            .into_iter()
            .map(|(n, d)| (norm_name(&n), d))
            .collect();

        let mut by_var: BTreeMap<String, Vec<InjectedCell>> = BTreeMap::new();
        for (raw_table, keywords) in declared {
            let table = norm_name(raw_table);
            let Some(var_name) = vars.get(&table) else { continue };
            let Some(base) = caps.get(var_name) else { continue };
            for (keyword, binding) in keywords {
                if binding.alias || binding.index < *base {
                    continue;
                }
                by_var
                    .entry(var_name.clone())
                    .or_default()
                    .push(InjectedCell {
                        index: binding.index,
                        package_id: binding.package_id.clone(),
                        table_id: table.clone(),
                        keyword: keyword.clone(),
                    });
            }
        }
        for cells in by_var.values_mut() {
            cells.sort_by_key(|c| c.index);
        }
        Self { table_to_var: vars, base_capacities: caps, base_dims: dims, cells_by_var: by_var }
    }
}

/// 标识符归一（表名/变量名）：大写 + 去空白，与 [`CsvIdentityKeys::normalize_identifier`] 同口径
/// （`ModCsvValues.kt:563`）。
pub fn norm_name(raw: &str) -> String {
    CsvIdentityKeys::normalize_identifier(raw)
}

/// 扁平容量守恒推导 Base 2 维形状（`ModCsvValues.kt:565-573`）。
///
/// 保持末维不变：`base >= flat` 时原样；末维 > 1 且 `base % last == 0` ⇒ `[base/last, last]`；
/// 否则退化成一维 `[base, 1]`。
pub fn shrink_dims(base: i32, dims: &[i32]) -> Vec<i32> {
    let flat = dims.iter().fold(1i64, |acc, d| acc * (*d as i64)) as i32;
    let last = dims.last().copied().unwrap_or(1);
    if base >= flat {
        dims.to_vec()
    } else if last > 1 && base % last == 0 {
        vec![base / last, last]
    } else {
        vec![base, 1]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn binding(alias: bool, index: i32, pkg: &str) -> DeclaredCsvKeyword {
        DeclaredCsvKeyword { alias, index, package_id: pkg.to_string() }
    }

    #[test]
    fn of_filters_alias_and_base_and_sorts_by_index() {
        let mut declared = BTreeMap::new();
        let mut kw = BTreeMap::new();
        kw.insert("BaseKey".to_string(), binding(false, 3, "pkg")); // < base=10 跳过
        kw.insert("AliasKey".to_string(), binding(true, 12, "pkg")); // alias 跳过
        kw.insert("Zeta".to_string(), binding(false, 15, "pkg"));
        kw.insert("Alpha".to_string(), binding(false, 12, "pkg"));
        declared.insert("CFLAG".to_string(), kw);

        // base_capacities 按**变量名**键控（Kotlin `of` 的 caps 来自 baseCapacities，varName 查表）。
        let plan = ModCsvInjectionPlan::of(
            [("CFLAG".to_string(), 10)],
            &declared,
            [("CFLAG".to_string(), "CFLAG".to_string())],
            Vec::<(String, Vec<i32>)>::new(),
        );
        assert_eq!(plan.var_of("cflag"), Some("CFLAG"));
        let cells = plan.cells_of("CFLAG");
        assert_eq!(cells.len(), 2);
        assert_eq!(cells[0].index, 12); // 按 index 升序
        assert_eq!(cells[0].keyword, "Alpha");
        assert_eq!(cells[1].keyword, "Zeta");
        assert!(plan.is_injected("CFLAG", 12));
        assert!(!plan.is_injected("CFLAG", 9));
        assert_eq!(plan.cell_at("CFLAG", 15).unwrap().package_id, "pkg");
    }

    #[test]
    fn required_capacity_guard_and_missing_base() {
        let mut declared = BTreeMap::new();
        let mut kw = BTreeMap::new();
        kw.insert("K".to_string(), binding(false, 100, "p"));
        declared.insert("T".to_string(), kw);
        // base_capacities 按变量名 V 键控；表 T 经 table_to_var 映射到 V。
        let plan = ModCsvInjectionPlan::of(
            [("V".to_string(), 10)],
            &declared,
            [("T".to_string(), "V".to_string())],
            Vec::<(String, Vec<i32>)>::new(),
        );
        // required = 101，增量 91 ≤ 4096、绝对 ≤ 65536 ⇒ Ok(101)。
        assert_eq!(plan.required_capacity_of("V").unwrap(), Some(101));

        // 超增量：base=10，注入下标 5000 ⇒ required 5001，增量 4991 > 4096。
        let mut big = BTreeMap::new();
        let mut kw2 = BTreeMap::new();
        kw2.insert("K".to_string(), binding(false, 5000, "p"));
        big.insert("T".to_string(), kw2);
        let plan2 = ModCsvInjectionPlan::of(
            [("V".to_string(), 10)],
            &big,
            [("T".to_string(), "V".to_string())],
            Vec::<(String, Vec<i32>)>::new(),
        );
        let err = plan2.required_capacity_of("V").unwrap_err();
        assert!(err.reasons[0].contains("增量 4991"));
        assert!(err.reasons[0].contains("上限 增量 4096 / 绝对 65536"));

        // 无 base 记录 ⇒ None（不守卫）。
        assert_eq!(plan.required_capacity_of("NOPE").unwrap(), None);

        // i32::MAX 的注入下标不能让最大下标 +1 回绕成负数，须整包拒绝。
        let mut max_declared = BTreeMap::new();
        let mut max_kw = BTreeMap::new();
        max_kw.insert("K".to_string(), binding(false, i32::MAX, "p"));
        max_declared.insert("T".to_string(), max_kw);
        let plan_max = ModCsvInjectionPlan::of(
            [("V".to_string(), 10)],
            &max_declared,
            [("T".to_string(), "V".to_string())],
            Vec::<(String, Vec<i32>)>::new(),
        );
        let err = plan_max.required_capacity_of("V").unwrap_err();
        assert!(err.reasons[0].contains("2147483648"));
    }

    #[test]
    fn base_length_int2_product_and_shrink_dims_conservation() {
        let plan = ModCsvInjectionPlan::of(
            [("V".to_string(), 100)],
            &BTreeMap::new(),
            Vec::<(String, String)>::new(),
            [("V".to_string(), vec![10, 10])],
        );
        // 显式 base_dims 优先：C_INT2 写 .sav 长度 = 10*10=100。
        assert_eq!(plan.base_length("V", CsvVarStorage::CInt2, &[10, 10]), Some(100));
        // C_INT1 直接取 base。
        assert_eq!(plan.base_length("V", CsvVarStorage::CInt1, &[10, 10]), Some(100));

        // 缺席显式 dims：base=100、dims=[4,25]（flat=100）⇒ 原样。
        let plan2 = ModCsvInjectionPlan::of(
            [("V".to_string(), 100)],
            &BTreeMap::new(),
            Vec::<(String, String)>::new(),
            Vec::<(String, Vec<i32>)>::new(),
        );
        assert_eq!(plan2.base_dims_of("V", &[4, 25]), vec![4, 25]);
        // base=50、dims=[2,25]（flat=50，末维 25，50%25==0）⇒ [2,25]。
        assert_eq!(shrink_dims(50, &[2, 25]), vec![2, 25]);
        // base=30、dims=[2,25]（flat=50>30，末维 25 不整除 30）⇒ 退化 [30,1]。
        assert_eq!(shrink_dims(30, &[2, 25]), vec![30, 1]);
    }
}
