//! PC 基准 `#DIM` 纯静态折叠的一行接线构造器（W28-L5 r21）。
//!
//! 依赖方向：`rusera-vm-vars` 是零依赖纯核（`DimParseConfig`/`DimFunctionFolder`/`DimCellWidth`），
//! 颜色表 `HTML_STRICT_COLOR_NAMES` 属本 crate（fn），故接线构造器放 fn（vars 不能反向依赖 fn）。
//! l3 runtime/erbcc 只需传入装载时点的 VARSIZE 尺寸表与 GETNUM 关键字表，即可挂上含
//! COLOR_FROMNAME/UNICODE/GETLINESTR 的全量纯静态折叠，不手工摊表。
//!
//! 锚：Kotlin `DimFunctionFolders.pureStatic`（`UserVariables.kt:195-202`，consoleWidth 缺省
//! 1800）与 `DimFoldSnapshot.PC_CONSOLE_WIDTH_CELLS = 199`（`UserVariables.kt:392-409`，PC 基准
//! 1797px / 9px 步进）；颜色表源 `core-vm ColorNames.kt BY_NAME`（本 crate
//! [`HTML_STRICT_COLOR_NAMES`]，140 项 `0xRRGGBB`，key 小写）。

use std::collections::HashMap;
use std::sync::Arc;

use rusera_vm_vars::{DimCellWidth, DimParseConfig};

use crate::html_strict::html_strict_colors::HTML_STRICT_COLOR_NAMES;

/// PC 基准可绘制宽（半角格）：1797px / 9px 步进 = 199（Kotlin `DimFoldSnapshot.kt:409`，
/// `pc-golden-root.txt:689`）。erbcc 侧车与运行期审计统一用此值，避免侧车/装置读数分叉。
pub const PC_DIM_CONSOLE_WIDTH_CELLS: i64 = 199;

fn pc_color_names() -> HashMap<String, i64> {
    HTML_STRICT_COLOR_NAMES
        .iter()
        .map(|(name, rgb)| (name.to_ascii_uppercase(), *rgb as i64))
        .collect()
}

/// 构造 PC 基准 [`DimParseConfig`]：颜色表从 [`HTML_STRICT_COLOR_NAMES`] 投影（大写名 →
/// `0xRRGGBB`），`GETLINESTR` 目标宽度固定 [`PC_DIM_CONSOLE_WIDTH_CELLS`]，宽度度量默认
/// `rusera_vm_vars::DefaultDimCellWidth`（CJK/全角=2 格近似），宿主可经 `cell_width` 注入真实
/// 字体/控制台度量覆盖。
///
/// - `var_sizes`：大写变量名 → 各维长度（`VARSIZE` 用；可由 `DimVarSizes::snapshot_from_entries`
///   加 `with_user_decls` 投影）。
/// - `keyword_tables`：大写变量名 → 关键字→下标（`GETNUM` 用；含 `VAR@pos` ERD 表）。
/// - `cell_width`：`None` 用默认等宽近似；`Some(..)` 注入宿主 `DimCellWidth`。
///
/// 产出的 config 已挂 `with_pure_static_folders_full`，可直接传给
/// `parse_dim_declaration_with_config` / `parse_dim_line_with_config`。
pub fn pc_dim_parse_config(
    var_sizes: HashMap<String, Vec<i64>>,
    keyword_tables: HashMap<String, HashMap<String, i64>>,
    cell_width: Option<Box<dyn DimCellWidth>>,
) -> DimParseConfig {
    DimParseConfig::new().with_pure_static_folders_full(
        var_sizes,
        keyword_tables,
        pc_color_names(),
        PC_DIM_CONSOLE_WIDTH_CELLS,
        cell_width,
    )
}

/// `pc_dim_parse_config` 的 `Arc` 共享入口：`var_sizes`/`keyword_tables` 只克隆引用计数，
/// 不深拷贝装载期大表；颜色投影/199 列宽/默认量宽与拥有版完全一致。
///
/// 适合 runtime 在多次 `build_global_plan` / `project_erd_keyword_decls` 间复用同一对只读表作配置。
pub fn pc_dim_parse_config_shared(
    var_sizes: Arc<HashMap<String, Vec<i64>>>,
    keyword_tables: Arc<HashMap<String, HashMap<String, i64>>>,
    cell_width: Option<Box<dyn DimCellWidth>>,
) -> DimParseConfig {
    DimParseConfig::new().with_pure_static_folders_full_shared(
        var_sizes,
        keyword_tables,
        Arc::new(pc_color_names()),
        PC_DIM_CONSOLE_WIDTH_CELLS,
        cell_width,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusera_vm_vars::{eval_dim_expr, eval_dim_value, DimValue};

    #[test]
    fn pc_config_folds_color_unicode_and_getline_at_width_199() {
        let cfg = pc_dim_parse_config(HashMap::new(), HashMap::new(), None);

        // 颜色表从 HTML_STRICT_COLOR_NAMES 投影（blue=0x0000FF，大小写不敏感）。
        assert_eq!(eval_dim_expr("COLOR_FROMNAME(\"blue\")", &cfg), Some(0x0000FF));
        // UNICODE 码点→字符（r20 fold_str 通道）。
        assert_eq!(
            eval_dim_value("UNICODE(65)", &cfg),
            Some(DimValue::Str("A".to_string()))
        );
        // GETLINESTR 固定填充到 PC 基准 199 格（ASCII 每 char 1 格 → 结果 199 字符）。
        let line = eval_dim_value("GETLINESTR(\"ab\")", &cfg).expect("getlinestr folds");
        match line {
            DimValue::Str(s) => assert_eq!(s.encode_utf16().count(), 199),
            other => panic!("expected Str, got {other:?}"),
        }
    }

    #[test]
    fn pc_config_shared_shares_large_tables_and_matches_owned_results() {
        let var_sizes = Arc::new(HashMap::from([(
            "PALAM".to_string(),
            vec![10, 200],
        )]));
        let keyword_tables = Arc::new(HashMap::from([(
            "TALENT".to_string(),
            HashMap::from([("基础".to_string(), 1_i64)]),
        )]));
        let cfg = pc_dim_parse_config_shared(
            Arc::clone(&var_sizes),
            Arc::clone(&keyword_tables),
            None,
        );
        // 包装表只增引用计数，没有深拷贝整表；卸载 config 后引用归还原主。
        assert_eq!(Arc::strong_count(&var_sizes), 2);
        assert_eq!(Arc::strong_count(&keyword_tables), 2);
        assert_eq!(eval_dim_expr("VARSIZE(PALAM, 1)", &cfg), Some(200));
        assert_eq!(eval_dim_expr("GETNUM(TALENT, \"基础\")", &cfg), Some(1));
        assert_eq!(eval_dim_expr("COLOR_FROMNAME(\"blue\")", &cfg), Some(0x0000FF));
        assert_eq!(
            eval_dim_value("UNICODE(65)", &cfg),
            Some(DimValue::Str("A".to_string()))
        );
        let line = eval_dim_value("GETLINESTR(\"ab\")", &cfg).expect("getlinestr folds");
        match line {
            DimValue::Str(s) => assert_eq!(s.encode_utf16().count(), 199),
            other => panic!("expected Str, got {other:?}"),
        }
        drop(cfg);
        assert_eq!(Arc::strong_count(&var_sizes), 1);
        assert_eq!(Arc::strong_count(&keyword_tables), 1);
    }
}
