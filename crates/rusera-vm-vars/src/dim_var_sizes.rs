//! `#DIM` 装载期折叠用的 VARSIZE 尺寸快照（源 `core/vars/DimVarSizes.kt`，104 行）。
//!
//! 原版 `VARSIZE(name)` 折叠读 `IdentifierDictionary` 里变量 token 的**静态尺寸**，不是运行期
//! 可变状态（`FunctionMethodCreator.cs:3437-3473`；`VariableToken.cs:202-210`；`VariableData.cs:67-74`）。
//! 快照必须先吃 `VariableSize.csv` 再建 `VariableRegistry`（`Process.cs:292-301`），否则
//! `CSV/VariableSize.csv:99 PALAM,200` 会被折成出厂值 100。
//!
//! ## 本模块落地边界（纯投影，不反向依赖 store/data-csv）
//! - 已落地：`ofRegistry` 的纯投影（大写名 → 各维长度，0 维/伪变量空数组一并入册，保持原版
//!   「调 GetLength 抛 CodeEE ⇒ 折叠失败」口径）与 `withUserDecls` 的纯 Map 合并（REF 跳过、
//!   不修改 base、返回新 Map）。
//! - **需接线**：`systemSnapshot(csvDir, warnings)` 依赖 `VariableSizeLoader` + `VariableSizes` +
//!   `VariableRegistry`（`rusera-vm-store` / `core/data/csv` 装载面，store/** 禁改）；生产装配在
//!   boot/装载波次把 `VariableRegistry.all()` 投影成 [`DimVarSizes::snapshot_from_entries`]，
//!   把用户 `#DIM`（`DimSpec`）投影成 [`UserDimDecl`] 喂 [`DimVarSizes::with_user_decls`]。
//! - 复刻语料（`eraTW4.981-261116-EAGLOV3/ERB`，4,370 个 `.erb/.erh`）全量检索 `VARSIZE`
//!   **0 命中**（r18，含 `#DIM` 与运行期语句；M4-L `l-dimtriage` 12 条缺口亦只用 PALAM/RELATION），
//!   故未把 `autoGrowByCsvExtent`（`ConstantData.cs:672-706`）拉进快照；若未来语料引入 VARSIZE
//!   维度，应直接读 store 那份 registry（需组长在 boot 侧调整装载顺序），而非在此硬编码 CSV 名表。

use std::collections::HashMap;

/// 装载期已解析成功的全局用户 `#DIM` 声明投影（Kotlin `DimSpec` 的离线最小面）。
///
/// 生产接线时由 `patch`/`store` 装载层把 `DimSpec { name, dims, isRef }` 转成此结构；
/// REF 变量按 `FunctionMethodCreator.cs:3466-3469` 方向**不入册**（[`DimVarSizes::with_user_decls`] 跳过）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UserDimDecl {
    pub name: String,
    /// 各维长度（元素维，不含角色位置）；空 = 0 维标量（入册但折叠失败，口径同原版）。
    pub dims: Vec<i64>,
    /// 是否引用形参（REF）；true 时跳过、不入快照。
    pub is_ref: bool,
}

impl UserDimDecl {
    pub fn new(name: impl Into<String>, dims: Vec<i64>, is_ref: bool) -> Self {
        Self { name: name.into(), dims, is_ref }
    }
}

/// 大写变量名 → 各维长度的尺寸快照（Kotlin `Map<String, LongArray>`）。
pub type DimSizeSnapshot = HashMap<String, Vec<i64>>;

/// 尺寸快照纯投影/合并入口（无状态；快照一律由调用点构造后注入，AGENTS 铁律 4）。
pub struct DimVarSizes;

impl DimVarSizes {
    /// `ofRegistry` 投影（`DimVarSizes.kt:61-68`）：从 `(变量名, 各维长度)` 条目构造快照。
    ///
    /// 0 维与伪变量的 `dims` 为空数组，一并入册：原版对它们调 `GetLength` 直接抛 CodeEE
    /// （`VariableToken.cs:202-210`、`VariableData.cs:827-830`），折叠面取 `dims.getOrNull(n)`
    /// 得 null ⇒ 同样保持失败口径，不会把「原版会报错」折成静默成功。
    pub fn snapshot_from_entries(
        entries: impl IntoIterator<Item = (String, Vec<i64>)>,
    ) -> DimSizeSnapshot {
        let mut out = HashMap::with_capacity(256);
        for (name, dims) in entries {
            out.insert(name.trim().to_uppercase(), dims);
        }
        out
    }

    /// 把装载期已解析成功的**全局**用户 `#DIM` 并入快照（`DimVarSizes.kt:98-107`）。
    ///
    /// REF 变量跳过（`FunctionMethodCreator.cs:3466-3469` `IsReference` ⇒ 不折叠）；
    /// 0 维标量以空数组入册（`GetLength` 抛 ⇒ 折不了，口径同上）。返回新 Map，不修改 `base`。
    pub fn with_user_decls(
        base: &DimSizeSnapshot,
        decls: impl IntoIterator<Item = UserDimDecl>,
    ) -> DimSizeSnapshot {
        let mut out = base.clone();
        for spec in decls {
            if spec.is_ref {
                continue;
            }
            out.insert(spec.name.trim().to_uppercase(), spec.dims);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_uppercases_and_keeps_empty_dims() {
        let snap = DimVarSizes::snapshot_from_entries([
            ("palam".to_string(), vec![200]),
            ("RELATION".to_string(), vec![100, 5]),
            ("PSEUDO".to_string(), vec![]),
        ]);
        assert_eq!(snap["PALAM"], vec![200]);
        assert_eq!(snap["RELATION"], vec![100, 5]);
        assert_eq!(snap["PSEUDO"], Vec::<i64>::new());
    }

    #[test]
    fn with_user_decls_merges_skips_ref_and_does_not_mutate_base() {
        let base = DimVarSizes::snapshot_from_entries([("FLAG".to_string(), vec![30])]);
        let merged = DimVarSizes::with_user_decls(
            &base,
            [
                UserDimDecl::new("myDim", vec![10, 2], false),
                UserDimDecl::new("refDim", vec![99], true), // REF 跳过
                UserDimDecl::new("scalar", vec![], false),  // 0 维入册
            ],
        );
        assert_eq!(merged["MYDIM"], vec![10, 2]);
        assert!(merged.get("REFDIM").is_none());
        assert_eq!(merged["SCALAR"], Vec::<i64>::new());
        // base 不被修改。
        assert_eq!(base.len(), 1);
        assert!(base.get("MYDIM").is_none());
    }
}
