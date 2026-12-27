//! 装载相位产出的 Mod CSV 注入上下文（源 `core/vars/ModCsvLoadContext.kt`，214 行）。
//!
//! 整趟装载只允许一次 `ManifestLoader.load`：其冻结快照 `snapshot` 与据此派生的 `plan`、
//! 喂给同一次装载的 `csv_table_capacities` / `base_csv_keywords` 一并装进本对象，挂 `store.aux`；
//! `ModRuntimeAssembly.attach` 只读本对象，不再自己装载（两份会漂移）。
//!
//! ## 本模块落地边界
//! - 已落地：[`ModCsvLoadContext`] 数据持有者（`snapshot` 泛型化，接线时填
//!   `rusera-vm-patch::manifest_loader::DeclarationSnapshot`）、aux 槽名常量、容量**按需推导**纯核
//!   （[`derive_capacities`] / [`max_explicit_indices`] / [`violation_of`]）、表名归一与
//!   `CDFLAG1↔CDFLAG2` 兄弟表、单变量扩容面判定 [`supported_capacity_of`]。
//! - **需接线**（store/patch/mod 装载波次，禁改面）：
//!   - `ModCsvPlanLoader::load(base: GameData, manifests, builtin_variable_names)`：依赖
//!     `GameData.registry`（`VariableRegistry`/`SystemLayout`/`VariableDef`）、
//!     `ManifestCodec.decode` + `ManifestLoader.load`（`rusera-vm-patch`）、
//!     `SystemLayout.charaInt1D/Str1D/Int2D` 与 `keywords`（`supported_table_to_var`）；
//!   - `ModCsvLoadContext::of(store)` / `install(store, ctx)`：`VariableStore.aux`（`rusera-vm-store`）
//!     槽 `mod.csv.load` 的读写装配；
//!   - `table_capacities(registry)`：`GameDataLoader.SLOT_FILES` 与 `registry.csvTables`。
//!
//! 容量策略 B（CONTRACT-RT2-M14B-IMPL §1 裁定 1/2）：`csvTableCapacities[table]` **不取 Base 真值**
//! （那样注入区在 DeclarationRegistry 眼里不存在，显式下标一律「越出表容量」），而是按需推导
//! `max(Base 表长, 最大显式下标 + 1)`；硬上界同 [`crate::mod_csv_plan::MAX_INJECTION_INCREMENT`] /
//! [`crate::mod_csv_plan::MAX_TABLE_CAPACITY`]，越界整包拒绝（[`ModCsvCapacityLimitException`]），
//! 不钳制、不静默截断。

use std::collections::BTreeMap;

use crate::mod_csv_plan::{
    CsvVarStorage, ModCsvCapacityLimitException, ModCsvInjectionPlan, MAX_INJECTION_INCREMENT,
    MAX_TABLE_CAPACITY,
};
use crate::persistence_domains::CsvIdentityKeys;

/// aux 槽名（能力家族前缀 + 小写，`ModCsvLoadContext.kt:35`）。
pub const AUX_SLOT: &str = "mod.csv.load";

/// 装载相位 Mod CSV 注入上下文（`ModCsvLoadContext.kt:22-43`）。
///
/// `S` = 那唯一一次 `ManifestLoader.load` 的冻结快照类型（接线时为 patch 侧 `DeclarationSnapshot`）。
#[derive(Clone, Debug)]
pub struct ModCsvLoadContext<S> {
    /// 注入位计划（只含本波支持的 C_INT1/C_STR1；C_INT2 与系统变量已排除并警告）。
    pub plan: ModCsvInjectionPlan,
    /// 唯一一次 manifest 装载的冻结快照（Mod 链与宿主共用同一份）。
    pub snapshot: S,
    /// 表名 → 容量上界（按需推导：`max(Base, 最大显式下标 + 1)`）。
    pub csv_table_capacities: BTreeMap<String, i32>,
    /// 表名 → Base 关键字（扩容前快照；补丁面判「撞 Base 名」用）。
    pub base_csv_keywords: BTreeMap<String, BTreeMap<String, i32>>,
    /// 装载相位逐条排除/告警（原样进宿主日志面，不静默）。
    pub warnings: Vec<String>,
}

impl<S> ModCsvLoadContext<S> {
    pub fn new(
        plan: ModCsvInjectionPlan,
        snapshot: S,
        csv_table_capacities: BTreeMap<String, i32>,
        base_csv_keywords: BTreeMap<String, BTreeMap<String, i32>>,
        warnings: Vec<String>,
    ) -> Self {
        Self { plan, snapshot, csv_table_capacities, base_csv_keywords, warnings }
    }

    pub fn is_empty(&self) -> bool {
        self.plan.is_empty()
    }
}

/// manifest 里一个 CSV 补丁的显式下标投影（Kotlin `ManifestCodec` 解码后的 `csvPatches` 元素）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExplicitCsvPatch {
    pub table: String,
    /// 显式下标；`-1` 为自动分配，不参与最大显式下标推导。
    pub index: i32,
    /// 是否别名（`.als`）；别名不参与容量推导。
    pub is_alias: bool,
}

/// 表名归一：只做大小写折叠（与 `DeclarationRegistry` 的 `NamePolicy.canonical` 同语义面，
/// `ModCsvLoadContext.kt:213`）。
pub fn norm_table(table: &str) -> String {
    CsvIdentityKeys::normalize_identifier(table)
}

/// `CDFLAG1` ↔ `CDFLAG2`（byDim 变量的一对表名，`ModCsvLoadContext.kt:205-210`）。
pub fn sibling_table(table: &str) -> String {
    if let Some(stripped) = table.strip_suffix('1') {
        format!("{stripped}2")
    } else if let Some(stripped) = table.strip_suffix('2') {
        format!("{stripped}1")
    } else {
        table.to_string()
    }
}

/// 每个表在 manifest 里声明过的**最大显式下标 + 1**（别名与负数自动分配不参与，
/// `ModCsvLoadContext.kt:155-167`）。
///
/// 以 `i64` 保存候选容量：`index == i32::MAX` 时 `+1` 仍精确可表示，交由
/// [`violation_of`]/[`derive_capacities`] 拒绝，而不是在 i32 上溢出回绕。
pub fn max_explicit_indices(patches: &[ExplicitCsvPatch]) -> BTreeMap<String, i64> {
    let mut out: BTreeMap<String, i64> = BTreeMap::new();
    for patch in patches {
        if patch.is_alias || patch.index < 0 {
            continue;
        }
        let table = norm_table(&patch.table);
        let candidate = i64::from(patch.index) + 1;
        out.entry(table)
            .and_modify(|cur| *cur = (*cur).max(candidate))
            .or_insert(candidate);
    }
    out
}

/// 越界理由（`None` = 合法）：增量与绝对容量两条硬上界（裁定 2，`ModCsvLoadContext.kt:170-182`）。
pub fn violation_of(raw_table: &str, base: i32, derived: i32) -> Option<String> {
    violation_message(raw_table, base, i64::from(derived))
}

fn violation_message(raw_table: &str, base: i32, derived: i64) -> Option<String> {
    let increment = derived - i64::from(base);
    let over = derived > i64::from(base)
        && (increment > i64::from(MAX_INJECTION_INCREMENT)
            || derived > i64::from(MAX_TABLE_CAPACITY));
    if over {
        Some(format!(
            "表 {raw_table}：Base={base}，声明要求 {derived}（增量 {increment}，上限 \
             增量 {MAX_INJECTION_INCREMENT} / 绝对 {MAX_TABLE_CAPACITY}）"
        ))
    } else {
        None
    }
}

/// 按需推导容量（裁定 1，`ModCsvLoadContext.kt:137-152`）：`max(Base, 最大显式下标 + 1)`；
/// 越界整包拒绝并逐条给理由。
///
/// 粗扫解码失败**不在这里报错**（坏档由唯一那次 `ManifestLoader.load` 统一整包拒，错误形状不变）；
/// 本函数只吃已解码出的显式补丁投影。
pub fn derive_capacities(
    base_capacities: &BTreeMap<String, i32>,
    patches: &[ExplicitCsvPatch],
) -> Result<BTreeMap<String, i32>, ModCsvCapacityLimitException> {
    let max_explicit = max_explicit_indices(patches);
    let mut violations = Vec::new();
    let mut out = BTreeMap::new();
    for (raw_table, base) in base_capacities {
        let derived = i64::from(*base)
            .max(max_explicit.get(&norm_table(raw_table)).copied().unwrap_or(0));
        if let Some(violation) = violation_message(raw_table, *base, derived) {
            violations.push(violation);
            continue;
        }
        match i32::try_from(derived) {
            Ok(capacity) => {
                out.insert(raw_table.clone(), capacity);
            }
            Err(_) => violations.push(format!(
                "表 {raw_table}：Base={base}，声明要求 {derived} 超出 i32 可表示容量"
            )),
        }
    }
    if !violations.is_empty() {
        return Err(ModCsvCapacityLimitException { reasons: violations });
    }
    Ok(out)
}

/// 单个变量能否进本波扩容面；能则返回 Base 容量（列块长），否则警告并返回 `None`
/// （`ModCsvLoadContext.kt:108-119`）。
pub fn supported_capacity_of(
    storage: CsvVarStorage,
    dims: &[i32],
    var_name: &str,
    warnings: &mut Vec<String>,
) -> Option<i32> {
    match storage {
        CsvVarStorage::CInt1 | CsvVarStorage::CStr1 => {
            let product = dims
                .iter()
                .try_fold(1i64, |acc, &d| acc.checked_mul(i64::from(d)));
            match product.map(i32::try_from) {
                Some(Ok(capacity)) if capacity >= 0 => Some(capacity),
                _ => {
                    warnings.push(format!(
                        "Mod CSV 注入位：{var_name} 的维度容量溢出或超出 i32 范围，整表排除: {dims:?}"
                    ));
                    None
                }
            }
        }
        CsvVarStorage::CInt2 => {
            warnings.push(format!(
                "Mod CSV 注入位：{var_name} 属二维变量（C_INT2），v1 不支持持久化，整表排除"
            ));
            None
        }
        CsvVarStorage::Other => {
            warnings.push(format!(
                "Mod CSV 注入位：{var_name} 的存储形态不在本波扩容面，已排除"
            ));
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn patch(table: &str, index: i32, alias: bool) -> ExplicitCsvPatch {
        ExplicitCsvPatch { table: table.to_string(), index, is_alias: alias }
    }

    #[test]
    fn derive_capacities_takes_max_and_rejects_overflow() {
        let base = BTreeMap::from([("CFLAG".to_string(), 10), ("ABLNAME".to_string(), 29)]);
        let patches = [
            patch("cflag", 14, false), // 14+1=15 > base 10
            patch("CFLAG", 3, true),   // 别名忽略
            patch("ABLNAME", -1, false), // 自动分配忽略
        ];
        let caps = derive_capacities(&base, &patches).unwrap();
        assert_eq!(caps["CFLAG"], 15);
        assert_eq!(caps["ABLNAME"], 29);

        // 超增量整包拒绝，逐条理由。
        let big_base = BTreeMap::from([("T".to_string(), 10)]);
        let big_patches = [patch("T", 5000, false)];
        let err = derive_capacities(&big_base, &big_patches).unwrap_err();
        assert_eq!(err.reasons.len(), 1);
        assert!(err.reasons[0].contains("增量 4991"));
    }

    #[test]
    fn max_explicit_index_overflow_is_rejected_without_wrapping() {
        let patches = [patch("T", i32::MAX, false)];
        let maxima = max_explicit_indices(&patches);
        assert_eq!(maxima["T"], i64::from(i32::MAX) + 1);
        let base = BTreeMap::from([("T".to_string(), 10)]);
        let err = derive_capacities(&base, &patches).unwrap_err();
        assert_eq!(err.reasons.len(), 1);
        assert!(err.reasons[0].contains("声明要求 2147483648"));
        assert!(err.reasons[0].contains("绝对 65536"));
    }

    #[test]
    fn sibling_table_and_norm() {
        assert_eq!(sibling_table("CDFLAG1"), "CDFLAG2");
        assert_eq!(sibling_table("CDFLAG2"), "CDFLAG1");
        assert_eq!(sibling_table("CFLAG"), "CFLAG");
        assert_eq!(norm_table("  cflag "), "CFLAG");
    }

    #[test]
    fn supported_capacity_classifies_storage() {
        let mut warnings = Vec::new();
        assert_eq!(supported_capacity_of(CsvVarStorage::CInt1, &[10, 2], "V", &mut warnings), Some(20));
        assert_eq!(supported_capacity_of(CsvVarStorage::CStr1, &[7], "S", &mut warnings), Some(7));
        assert_eq!(supported_capacity_of(CsvVarStorage::CInt2, &[10, 2], "V2", &mut warnings), None);
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("C_INT2"));
        assert_eq!(supported_capacity_of(CsvVarStorage::Other, &[], "X", &mut warnings), None);
        assert_eq!(warnings.len(), 2);
        assert!(warnings[1].contains("不在本波扩容面"));

        let before = warnings.len();
        assert_eq!(
            supported_capacity_of(CsvVarStorage::CInt1, &[i32::MAX, 2], "BIG", &mut warnings),
            None
        );
        assert_eq!(warnings.len(), before + 1);
        assert!(warnings.last().unwrap().contains("BIG"));
        assert!(warnings.last().unwrap().contains("超出 i32"));

        let before = warnings.len();
        assert_eq!(
            supported_capacity_of(CsvVarStorage::CStr1, &[i32::MAX, i32::MAX], "BIGGER", &mut warnings),
            None
        );
        assert_eq!(warnings.len(), before + 1);
        assert!(warnings.last().unwrap().contains("BIGGER"));
    }
}
