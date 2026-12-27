//! `#DIM` 装载期维度/初值表达式折叠接缝（Kotlin `UserVariables.kt:112-240, 819-905`）。
//!
//! r11 的 [`crate::dim_parser`] 只吃整数字面量维度；本模块补**注入式折叠配置**：
//! - [`DimParseConfig`]：宏表 / 整型常量 / 字符串常量 / 装载期函数文件夹（对齐 `DimParseConfig:112-151`）；
//! - [`DimFunctionFolder`] + [`DimFoldArg`]：boot/erbcc 注入的函数折叠回调（对齐 `:154-182`）；
//! - [`eval_dim_expr`] / [`try_eval_dim_expr`]：装载期整数求值（宏展开 + 常量 + folder 回调 +
//!   四则/位运算/移位/比较/逻辑 + 十进制/十六进制/二进制/`p`/`e` 字面量），对齐 Kotlin
//!   `evalDimExpr:819` / `resolveDimConstant:854`，宏链上限 `MACRO_HOPS=8`；
//! - [`eval_dim_value`] + [`DimValue`] / [`try_eval_dim_value`]：类型化求值（整数或字符串），
//!   字符串通道承接 `UNICODE`/`GETLINESTR`（`fold_str`）与 `@"...{…}%…%"` 插值；
//! - [`try_eval_dim_string`]：字符串初值通道（混合 `+` 转串拼接、`*` 重复、嵌套插值与转义）。
//!   实现统一在 [`crate::dim_eval`]；这里的 `Option` API 仅丢弃结构化错误文本。
//!
//! 纯域（铁律 4/13）：只复用 `rusera-vm-text` 的 UTF-16 列宽口径，不依赖 store/exec；状态
//! （VARSIZE 尺寸表、关键字表、颜色表、宽度度量等）由 folder 实现经参数注入，不落静态可变全局。
//! 不可解形态返回 `None` / `Err`，由 [`crate::dim_parser`] 落
//! `DimParseError::UnresolvedDimension`，不静默当成 0 维。

use std::collections::HashMap;
use std::ops::Deref;
use std::sync::Arc;

/// 宏展开链上限（对齐 Kotlin `MACRO_HOPS = 8`，`UserVariables.kt:893`）。
pub const MACRO_HOPS: u32 = 8;

/// `#DIM` 解析期配置（对齐 Kotlin `DimParseConfig`，`UserVariables.kt:112-151`）。
#[derive(Default)]
pub struct DimParseConfig {
    /// 非二进制存档时 SAVEDATA 字符串变量受维度限制（`:113-114`）；本核仅透传，不据此裁剪。
    pub system_save_in_binary: bool,
    /// `#DEFINE` 宏（名大写 → 展开文本）。来源 ERH 装载（`ErhLoader.cs:170/246`）。
    pub macros: HashMap<String, String>,
    /// 整型常量（名大写 → 值）。来源 ERH `#DIM CONST X = 200` / `#DEFINE X 200`。
    pub int_constants: HashMap<String, i64>,
    /// 字符串常量（名大写 → 值）。来源 `#DIMS CONST X = "..."`。
    pub str_constants: HashMap<String, String>,
    /// 装载期可折叠函数回调；`None` = 函数调用一律不折叠（保持原版失败口径，`:136-144`）。
    pub function_folder: Option<Box<dyn DimFunctionFolder>>,
}

impl DimParseConfig {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_macro(mut self, name: impl Into<String>, body: impl Into<String>) -> Self {
        self.macros.insert(name.into().to_ascii_uppercase(), body.into());
        self
    }

    pub fn with_int_const(mut self, name: impl Into<String>, value: i64) -> Self {
        self.int_constants
            .insert(name.into().to_ascii_uppercase(), value);
        self
    }

    pub fn with_str_const(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.str_constants
            .insert(name.into().to_ascii_uppercase(), value.into());
        self
    }

    pub fn with_folder(mut self, folder: Box<dyn DimFunctionFolder>) -> Self {
        self.function_folder = Some(folder);
        self
    }

    /// 挂接 Kotlin `DimFunctionFolders.pureStatic`（`UserVariables.kt:185-203`）的 Rust 默认
    /// 折叠实现（VARSIZE/POWER/GETNUM/STRLENSU）。`var_sizes` 为大写变量名→各维长度（可由
    /// [`crate::DimVarSizes::snapshot_from_entries`] / `with_user_decls` 投影），`keyword_tables`
    /// 为 GETNUM 的内置/ERD 关键字表（大写变量名 → 关键字→下标）。不挂回调的构造点行为不变。
    pub fn with_pure_static_folders(
        mut self,
        var_sizes: HashMap<String, Vec<i64>>,
        keyword_tables: HashMap<String, HashMap<String, i64>>,
    ) -> Self {
        self.function_folder = Some(DimFunctionFolders::pure_static(var_sizes, keyword_tables));
        self
    }

    /// 同 [`Self::with_pure_static_folders`]，额外注入 `COLOR_FROMNAME` 颜色表（大写颜色名 →
    /// `(R<<16)+(G<<8)+B`）。接线层可从 `rusera_vm_fn::HTML_STRICT_COLOR_NAMES`（140 项生成表）
    /// 投影；未注入颜色表时 `COLOR_FROMNAME` 保持不折叠（`None`）。
    pub fn with_pure_static_folders_with_colors(
        mut self,
        var_sizes: HashMap<String, Vec<i64>>,
        keyword_tables: HashMap<String, HashMap<String, i64>>,
        color_names: HashMap<String, i64>,
    ) -> Self {
        self.function_folder = Some(DimFunctionFolders::pure_static_with_colors(
            var_sizes,
            keyword_tables,
            color_names,
        ));
        self
    }

    /// 全参挂接 [`DimFunctionFolders::pure_static_full`]：颜色表 + `GETLINESTR` 目标宽度
    /// （PC 基准 199）+ 宿主宽度度量（`None` 用默认 CJK 近似）。boot/erbcc 接线层经此入口
    /// 把 `DimFoldSnapshot` 三件套（varSizes/keywordTables/consoleWidth）与真实 CellWidth 注入。
    pub fn with_pure_static_folders_full(
        mut self,
        var_sizes: HashMap<String, Vec<i64>>,
        keyword_tables: HashMap<String, HashMap<String, i64>>,
        color_names: HashMap<String, i64>,
        console_width: i64,
        cell_width: Option<Box<dyn DimCellWidth>>,
    ) -> Self {
        self.function_folder = Some(DimFunctionFolders::pure_static_full(
            var_sizes,
            keyword_tables,
            color_names,
            console_width,
            cell_width,
        ));
        self
    }

    /// 全参 `Arc` 共享入口：`var_sizes`/`keyword_tables`/`color_names` 只克隆引用计数，
    /// 不深拷贝大表；语义与 [`Self::with_pure_static_folders_full`] 完全一致。
    pub fn with_pure_static_folders_full_shared(
        mut self,
        var_sizes: Arc<HashMap<String, Vec<i64>>>,
        keyword_tables: Arc<HashMap<String, HashMap<String, i64>>>,
        color_names: Arc<HashMap<String, i64>>,
        console_width: i64,
        cell_width: Option<Box<dyn DimCellWidth>>,
    ) -> Self {
        self.function_folder = Some(DimFunctionFolders::pure_static_full_shared(
            var_sizes,
            keyword_tables,
            color_names,
            console_width,
            cell_width,
        ));
        self
    }
}

/// 装载期函数折叠实参形态（对齐 Kotlin `DimFoldArg`，`UserVariables.kt:154-167`）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DimFoldArg {
    /// `SingleLongTerm` 整型单项。
    Int(i64),
    /// `SingleStrTerm` 字符串单项。
    Str(String),
    /// 裸标识符实参（如 `GETNUM(TALENT, "人类")` 第一参变量名），不参与 `SingleTerm` 折叠。
    Ident(String),
}

/// 装载期可折叠函数接口（对齐 Kotlin `DimFunctionFolder`，`UserVariables.kt:178-182`）。
///
/// 返回 `None` = 本回调不折叠该函数，`dim_parser` 按原版失败口径报错（不静默成功）；
/// 允许实现直接 panic/抛错以复刻原版折叠期 `CodeEE` 方向（接线层负责转错误）。
pub trait DimFunctionFolder {
    /// 大写函数名 + 已折叠实参 → 整型结果；`None` = 不折叠。
    fn fold_int(&self, name: &str, args: &[DimFoldArg]) -> Option<i64>;
    /// 字符串结果（如 `UNICODE`/`GETLINESTR`）；`None` = 不折叠。
    fn fold_str(&self, name: &str, args: &[DimFoldArg]) -> Option<String>;
}

/// 装载期表达式求值结果：整数维度/常量，或字符串函数（`UNICODE`/`GETLINESTR`）结果。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DimValue {
    Int(i64),
    Str(String),
}

pub use crate::dim_eval::{
    eval_dim_expr, eval_dim_value, try_eval_dim_expr, try_eval_dim_string, try_eval_dim_value,
    DimEvalError,
};

/// 字符串显示格数度量（对齐 Kotlin 宿主 `com.rusera.port.core.host.CellWidth.displayCells`，
/// `UserVariables.kt:298/302/306`）。宿主（boot/erbcc）可注入真实字体/控制台宽度；
/// 缺省 [`DefaultDimCellWidth`] 复用 `rusera-vm-text` 的唯一列宽实现。
pub trait DimCellWidth {
    /// 字符串在等宽控制台的显示格数。
    fn display_cells(&self, text: &str) -> usize;
}

/// 缺省宽度度量：按 UTF-16 码元走 `rusera_vm_text::display_cells`（TAB=8、补充码点=4、
/// 孤立代理=2、其余按全/半角）。
pub struct DefaultDimCellWidth;

impl DimCellWidth for DefaultDimCellWidth {
    fn display_cells(&self, text: &str) -> usize {
        let units: Vec<u16> = text.encode_utf16().collect();
        rusera_vm_text::display_cells(&units)
    }
}

/// Kotlin `DimFunctionFolders.pureStatic`（`UserVariables.kt:185-203`）的 Rust 默认装载期折叠
/// 实现：整数维度表达式可折叠的四个纯函数。状态（VARSIZE 尺寸表、GETNUM 关键字表）由调用点
/// 构造后显式注入，无静态可变全局（铁律 4）。
///
/// 与 Kotlin 的口径差异（Rust `DimFunctionFolder` 以 `Option` 表达可折叠/不可折叠，无异常通道）：
/// - Kotlin 对 POWER 越界/NaN/Inf、COLOR_FROMNAME 的 transparent 抛 `CodeEE`；本实现一律返回
///   `None`，由 [`crate::dim_parser`] 落 `UnresolvedDimension`（不静默成功），接线层可按错误类型区分。
/// - `COLOR_FROMNAME` 经注入的 `color_names` 表折叠（大写名 → RGB）；未注入空表时不折叠（`None`），
///   注入后未知名折 `-1`（对齐 Kotlin `ColorNames.rgbOrUnknown`，`UserVariables.kt:340-353`），
///   `transparent` 走 `None` 失败方向（Kotlin 抛 CodeEE，`:343-350`）。颜色表由接线层从
///   `rusera_vm_fn::HTML_STRICT_COLOR_NAMES` 投影，vars 不反向依赖 fn。
/// - `UNICODE`/`GETLINESTR` 是字符串结果，由 `fold_str` 返回 `Some(String)`；整数求值
///   `eval_dim_expr` 不消费字符串结果，类型化入口 `eval_dim_value` 可取 `DimValue::Str`。
enum MapStorage<K, V> {
    Owned(HashMap<K, V>),
    Shared(Arc<HashMap<K, V>>),
}

impl<K, V> Deref for MapStorage<K, V> {
    type Target = HashMap<K, V>;

    fn deref(&self) -> &Self::Target {
        match self {
            Self::Owned(map) => map,
            Self::Shared(map) => map,
        }
    }
}

pub struct PureStaticDimFolder {
    var_sizes: MapStorage<String, Vec<i64>>,
    keyword_tables: MapStorage<String, HashMap<String, i64>>,
    color_names: MapStorage<String, i64>,
    /// `GETLINESTR` 填充目标宽度（半角格）；缺省 1800（Kotlin `:224`），PC 基准 199 由接线层注入。
    console_width: i64,
    /// `GETLINESTR` 显示宽度度量；缺省 [`DefaultDimCellWidth`]，宿主可注入真实 CellWidth。
    cell_width: Box<dyn DimCellWidth>,
}

impl PureStaticDimFolder {
    pub fn new(
        var_sizes: HashMap<String, Vec<i64>>,
        keyword_tables: HashMap<String, HashMap<String, i64>>,
    ) -> Self {
        Self {
            var_sizes: MapStorage::Owned(var_sizes),
            keyword_tables: MapStorage::Owned(keyword_tables),
            color_names: MapStorage::Owned(HashMap::new()),
            console_width: 1800,
            cell_width: Box::new(DefaultDimCellWidth),
        }
    }

    /// `Arc` 共享入口：只持有三张只读表的引用计数，不复制表内容。
    pub fn new_shared(
        var_sizes: Arc<HashMap<String, Vec<i64>>>,
        keyword_tables: Arc<HashMap<String, HashMap<String, i64>>>,
    ) -> Self {
        Self {
            var_sizes: MapStorage::Shared(var_sizes),
            keyword_tables: MapStorage::Shared(keyword_tables),
            color_names: MapStorage::Owned(HashMap::new()),
            console_width: 1800,
            cell_width: Box::new(DefaultDimCellWidth),
        }
    }

    /// 注入 `COLOR_FROMNAME` 颜色表（大写颜色名 → `(R<<16)+(G<<8)+B`）。
    pub fn with_color_names(mut self, color_names: HashMap<String, i64>) -> Self {
        self.color_names = MapStorage::Owned(color_names);
        self
    }

    /// 以 `Arc` 共享方式注入 `COLOR_FROMNAME` 颜色表。
    pub fn with_color_names_shared(mut self, color_names: Arc<HashMap<String, i64>>) -> Self {
        self.color_names = MapStorage::Shared(color_names);
        self
    }

    /// 注入 `GETLINESTR` 填充目标宽度（半角格；Kotlin `consoleWidth`，`UserVariables.kt:200/224`）。
    pub fn with_console_width(mut self, console_width: i64) -> Self {
        self.console_width = console_width;
        self
    }

    /// 注入 `GETLINESTR` 显示宽度度量（宿主真实 CellWidth；缺省 [`DefaultDimCellWidth`]）。
    pub fn with_cell_width(mut self, cell_width: Box<dyn DimCellWidth>) -> Self {
        self.cell_width = cell_width;
        self
    }

    /// `VARSIZE(name[, dim])`（Kotlin `UserVariables.kt:311-325`，`FunctionMethodCreator.cs:3430-3473`）。
    /// 第一参接受字符串字面量（`"PALAM"`）或裸标识符（`PALAM`，Rust 词法在常量未折叠时产 `Ident`）。
    fn varsize(&self, args: &[DimFoldArg]) -> Option<i64> {
        if !(1..=2).contains(&args.len()) {
            return None;
        }
        let key = match &args[0] {
            DimFoldArg::Str(s) | DimFoldArg::Ident(s) => s.trim().to_ascii_uppercase(),
            _ => return None,
        };
        let dims = self.var_sizes.get(&key)?;
        let n = if args.len() == 1 {
            0usize
        } else {
            let raw = match &args[1] {
                DimFoldArg::Int(v) => *v,
                _ => return None,
            };
            if raw < 0 {
                return None;
            }
            raw as usize
        };
        dims.get(n).copied()
    }

    /// `POWER(base, exp)`（Kotlin `:327-338`）：`f64` 幂后向零截断；NaN/Inf/超 Int64 返回 `None`。
    fn power(&self, args: &[DimFoldArg]) -> Option<i64> {
        if args.len() != 2 {
            return None;
        }
        let base = match args[0] {
            DimFoldArg::Int(v) => v as f64,
            _ => return None,
        };
        let exp = match args[1] {
            DimFoldArg::Int(v) => v as f64,
            _ => return None,
        };
        let d = base.powf(exp);
        if !d.is_finite() || d < i64::MIN as f64 || d > i64::MAX as f64 {
            return None;
        }
        Some(d as i64)
    }

    /// `GETNUM(var, "key"[, pos])`（Kotlin `:254-274`，`ConstantData.cs:849-871`）。
    /// 第一参为裸变量名（`Ident`），第二参为关键字字符串；先查内置表，再查 `var@pos` ERD 表；
    /// 表在册但键未命中折 `-1`，连表都缺席则 `None`（保持失败方向，不伪造 -1）。
    fn getnum(&self, args: &[DimFoldArg]) -> Option<i64> {
        if !(2..=3).contains(&args.len()) {
            return None;
        }
        let ident = match &args[0] {
            DimFoldArg::Ident(s) => s.trim().to_ascii_uppercase(),
            _ => return None,
        };
        let key = match &args[1] {
            DimFoldArg::Str(s) => s,
            _ => return None,
        };
        let builtin = self.keyword_tables.get(&ident);
        if let Some(table) = builtin {
            if let Some(value) = table.get(key) {
                return Some(*value);
            }
        }
        let erd_key = if args.len() == 3 {
            let pos = match &args[2] {
                DimFoldArg::Int(v) => *v,
                _ => return None,
            };
            format!("{ident}@{pos}")
        } else {
            ident.clone()
        };
        if let Some(table) = self.keyword_tables.get(&erd_key) {
            return Some(table.get(key).copied().unwrap_or(-1));
        }
        // 内置表在册但键未命中（两参形态第二跳同表）→ 原版 TryKeywordToInteger 折 -1；
        // 连内置表都没有 → 本层无法确认变量存在，保持不折叠。
        if builtin.is_some() {
            Some(-1)
        } else {
            None
        }
    }

    /// `STRLENSU(s)`（Kotlin `:277-281`）：UTF-16 码元数（Kotlin `String.length` 同口径）。
    fn strlenu(&self, args: &[DimFoldArg]) -> Option<i64> {
        if args.len() != 1 {
            return None;
        }
        let text = match &args[0] {
            DimFoldArg::Str(s) => s,
            _ => return None,
        };
        Some(text.encode_utf16().count() as i64)
    }

    /// `COLOR_FROMNAME(name)`（Kotlin `UserVariables.kt:340-353`，`ColorNames.rgbOrUnknown`）。
    /// 注入字典后命中返 `(R<<16)+(G<<8)+B`，未知名折 `-1`（Kotlin `:3832`）；字典为空（未注入）
    /// 时返 `None` 保持失败口径；`transparent` 原版抛 CodeEE（`:343-350`），Rust 取 `None`。
    fn color_from_name(&self, args: &[DimFoldArg]) -> Option<i64> {
        if args.len() != 1 {
            return None;
        }
        let name = match &args[0] {
            DimFoldArg::Str(s) => s.trim().to_ascii_uppercase(),
            _ => return None,
        };
        if name == "TRANSPARENT" {
            return None;
        }
        if self.color_names.is_empty() {
            return None;
        }
        Some(self.color_names.get(&name).copied().unwrap_or(-1))
    }

    /// `UNICODE(code)`（Kotlin `UserVariables.kt:355-365`，`FunctionMethodCreator.cs:5697-5720`）。
    /// 码点 0..=65535 转单字符；越界 Kotlin 抛 CodeEE（`:358-360`），Rust 无异常通道取 `None`
    /// （dim_parser 落 Unresolved）；控制字符（除 `\n`=10/`\r`=13）Kotlin 告警后返空串（`:362`），
    /// 此处忠实返 `Some("")`；代理区（0xD800-0xDFFF）Kotlin 取低 16 位孤立码元，Rust `String`
    /// 为合法 UTF-8 无法表示孤立代理，走 `None` 失败方向。
    fn unicode(&self, args: &[DimFoldArg]) -> Option<String> {
        if args.len() != 1 {
            return None;
        }
        let code = match &args[0] {
            DimFoldArg::Int(v) => *v,
            _ => return None,
        };
        if code < 0 || code > 65535 {
            return None;
        }
        // 控制字符（除换行/回车）：Kotlin 装载期告警并返回空串（:362）。
        if (code < 31 && code != 10 && code != 13) || (127..=159).contains(&code) {
            return Some(String::new());
        }
        char::from_u32(code as u32).map(|c| c.to_string())
    }

    /// `GETLINESTR(bar)`（Kotlin `UserVariables.kt:292-309`，`EmueraConsole.getStBar`）。
    /// 把 `bar` 按 [`DimCellWidth`] 显示格数重复填充到 `console_width`，再从末尾逐字符裁剪到
    /// 不超宽；空串 Kotlin 抛 CodeEE（`:295`），Rust 取 `None`。`console_width <= 0` 或首串
    /// 宽度为 0 时原样返回（对齐 `:296-299`）。
    fn get_line_str(&self, args: &[DimFoldArg]) -> Option<String> {
        if args.len() != 1 {
            return None;
        }
        let text = match &args[0] {
            DimFoldArg::Str(s) => s,
            _ => return None,
        };
        if text.is_empty() {
            return None;
        }
        if self.console_width <= 0 {
            return Some(text.clone());
        }
        let width = self.console_width as usize;
        let mut sb = text.clone();
        let mut cells = self.cell_width.display_cells(&sb);
        if cells == 0 {
            return Some(sb);
        }
        while cells < width {
            sb.push_str(text);
            cells = self.cell_width.display_cells(&sb);
        }
        while cells > width && !sb.is_empty() {
            sb.pop();
            cells = self.cell_width.display_cells(&sb);
        }
        Some(sb)
    }
}

impl DimFunctionFolder for PureStaticDimFolder {
    fn fold_int(&self, name: &str, args: &[DimFoldArg]) -> Option<i64> {
        match name {
            "VARSIZE" => self.varsize(args),
            "POWER" => self.power(args),
            "GETNUM" => self.getnum(args),
            "STRLENSU" => self.strlenu(args),
            "COLOR_FROMNAME" => self.color_from_name(args),
            _ => None,
        }
    }

    fn fold_str(&self, name: &str, args: &[DimFoldArg]) -> Option<String> {
        match name {
            "UNICODE" => self.unicode(args),
            "GETLINESTR" => self.get_line_str(args),
            _ => None,
        }
    }
}

/// 折叠回调构造入口（对齐 Kotlin `DimFunctionFolders`，`UserVariables.kt:185-203`）。
pub struct DimFunctionFolders;

impl DimFunctionFolders {
    /// 四个纯静态整数折叠函数的默认实现；其余名字返回 `None`（保持失败口径）。
    pub fn pure_static(
        var_sizes: HashMap<String, Vec<i64>>,
        keyword_tables: HashMap<String, HashMap<String, i64>>,
    ) -> Box<dyn DimFunctionFolder> {
        Box::new(PureStaticDimFolder::new(var_sizes, keyword_tables))
    }

    /// 同 [`Self::pure_static`]，额外注入 `COLOR_FROMNAME` 颜色表（大写名 → RGB）。
    pub fn pure_static_with_colors(
        var_sizes: HashMap<String, Vec<i64>>,
        keyword_tables: HashMap<String, HashMap<String, i64>>,
        color_names: HashMap<String, i64>,
    ) -> Box<dyn DimFunctionFolder> {
        Box::new(
            PureStaticDimFolder::new(var_sizes, keyword_tables).with_color_names(color_names),
        )
    }

    /// 全参构造：在颜色表之外注入 `GETLINESTR` 目标宽度（半角格，PC 基准 199）与宿主宽度
    /// 度量（`None` 用 [`DefaultDimCellWidth`]）。对齐 Kotlin `DimFunctionFolders.pureStatic`
    /// 的 `consoleWidth`（`UserVariables.kt:195-202`）与 `DimFoldSnapshot`（`:392-424`）。
    pub fn pure_static_full(
        var_sizes: HashMap<String, Vec<i64>>,
        keyword_tables: HashMap<String, HashMap<String, i64>>,
        color_names: HashMap<String, i64>,
        console_width: i64,
        cell_width: Option<Box<dyn DimCellWidth>>,
    ) -> Box<dyn DimFunctionFolder> {
        let mut folder = PureStaticDimFolder::new(var_sizes, keyword_tables)
            .with_color_names(color_names)
            .with_console_width(console_width);
        if let Some(width) = cell_width {
            folder = folder.with_cell_width(width);
        }
        Box::new(folder)
    }

    /// `Arc` 版本全参构造：三张只读字典共享引用，其余行为与 [`Self::pure_static_full`] 一致。
    pub fn pure_static_full_shared(
        var_sizes: Arc<HashMap<String, Vec<i64>>>,
        keyword_tables: Arc<HashMap<String, HashMap<String, i64>>>,
        color_names: Arc<HashMap<String, i64>>,
        console_width: i64,
        cell_width: Option<Box<dyn DimCellWidth>>,
    ) -> Box<dyn DimFunctionFolder> {
        let mut folder = PureStaticDimFolder::new_shared(var_sizes, keyword_tables)
            .with_color_names_shared(color_names)
            .with_console_width(console_width);
        if let Some(width) = cell_width {
            folder = folder.with_cell_width(width);
        }
        Box::new(folder)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn literal_and_arithmetic_forms() {
        let cfg = DimParseConfig::new();
        assert_eq!(eval_dim_expr("200", &cfg), Some(200));
        assert_eq!(eval_dim_expr("200 + 1", &cfg), Some(201));
        assert_eq!(eval_dim_expr("(2 + 3) * 4", &cfg), Some(20));
        assert_eq!(eval_dim_expr("10 / 3", &cfg), Some(3));
        assert_eq!(eval_dim_expr("10 % 3", &cfg), Some(1));
        assert_eq!(eval_dim_expr("-5 + 2", &cfg), Some(-3));
        assert_eq!(eval_dim_expr("2 * 3 + 4", &cfg), Some(10));
        // 除零 / 非法 / 残留 token → None。
        assert_eq!(eval_dim_expr("1 / 0", &cfg), None);
        assert_eq!(eval_dim_expr("1 +", &cfg), None);
        assert_eq!(eval_dim_expr("1 2", &cfg), None);
        assert_eq!(eval_dim_expr("", &cfg), None);
    }

    #[test]
    fn string_literals_support_doubled_quote_escape_and_reject_unclosed() {
        let cfg = DimParseConfig::new();
        assert_eq!(
            eval_dim_value("\"a\"\"b\"", &cfg),
            Some(DimValue::Str("a\"b".to_string()))
        );
        assert_eq!(
            eval_dim_value("\"\"\"\"", &cfg),
            Some(DimValue::Str("\"".to_string()))
        );
        assert_eq!(eval_dim_value("\"abc", &cfg), None);
        assert_eq!(eval_dim_value("\"abc\"\"", &cfg), None);
    }

    #[test]
    fn constants_and_macro_expansion() {
        let cfg = DimParseConfig::new()
            .with_int_const("BASE", 200)
            .with_macro("SZ", "BASE + 10")
            .with_macro("DIRECT", "42");
        assert_eq!(eval_dim_expr("BASE * 2 + 1", &cfg), Some(401));
        assert_eq!(eval_dim_expr("SZ", &cfg), Some(210));
        assert_eq!(eval_dim_expr("DIRECT", &cfg), Some(42));
        // 宏链：A → B → 7。
        let cfg2 = DimParseConfig::new()
            .with_macro("A", "B")
            .with_macro("B", "7");
        assert_eq!(eval_dim_expr("A", &cfg2), Some(7));
        // 未知标识符不可解。
        assert_eq!(eval_dim_expr("PALAM", &DimParseConfig::new()), None);
    }

    #[test]
    fn function_folder_is_injected_and_unknown_fails() {
        struct EchoFolder;
        impl DimFunctionFolder for EchoFolder {
            fn fold_int(&self, name: &str, args: &[DimFoldArg]) -> Option<i64> {
                match name {
                    "VARSIZE" => Some(42),
                    "ADD" => match args {
                        [DimFoldArg::Int(a), DimFoldArg::Int(b)] => Some(a + b),
                        _ => None,
                    },
                    _ => None,
                }
            }
            fn fold_str(&self, _name: &str, _args: &[DimFoldArg]) -> Option<String> {
                None
            }
        }
        let cfg = DimParseConfig::new().with_folder(Box::new(EchoFolder));
        assert_eq!(eval_dim_expr("VARSIZE(X, 1)", &cfg), Some(42));
        assert_eq!(eval_dim_expr("ADD(3, 4)", &cfg), Some(7));
        // 未注入 folder：函数调用失败（不静默成功）。
        assert_eq!(eval_dim_expr("VARSIZE(X, 1)", &DimParseConfig::new()), None);
        // folder 不认识的函数 → None。
        assert_eq!(eval_dim_expr("NOPE(1)", &cfg), None);
    }

    #[test]
    fn pure_static_folder_folds_varsize_power_getnum_strlensu() {
        let mut var_sizes = HashMap::new();
        var_sizes.insert("PALAM".to_string(), vec![100, 200]);
        let mut keyword_tables = HashMap::new();
        let mut talent = HashMap::new();
        talent.insert("基础".to_string(), 1_i64);
        keyword_tables.insert("TALENT".to_string(), talent);
        let mut erd_pos = HashMap::new();
        erd_pos.insert("人类".to_string(), 7_i64);
        keyword_tables.insert("TALENT@2".to_string(), erd_pos);

        let cfg = DimParseConfig::new().with_pure_static_folders(var_sizes, keyword_tables);

        // VARSIZE：字符串字面量与裸标识符两种实参形态；下标默认 0 / 显式 1；越界/不在册 → None。
        assert_eq!(eval_dim_expr("VARSIZE(\"PALAM\", 1)", &cfg), Some(200));
        assert_eq!(eval_dim_expr("VARSIZE(PALAM)", &cfg), Some(100));
        assert_eq!(eval_dim_expr("VARSIZE(PALAM, 9)", &cfg), None);
        assert_eq!(eval_dim_expr("VARSIZE(NOPE)", &cfg), None);

        // POWER：f64 幂向零截断；越界 → None（不 panic）。
        assert_eq!(eval_dim_expr("POWER(2, 10)", &cfg), Some(1024));
        assert_eq!(eval_dim_expr("POWER(1 + 1, 2)", &cfg), Some(4));
        assert_eq!(eval_dim_expr("POWER(10, 100)", &cfg), None);

        // GETNUM：内置表命中；表在册但键缺折 -1；三参查 var@pos ERD 表；连表都没有 → None。
        assert_eq!(eval_dim_expr("GETNUM(TALENT, \"基础\")", &cfg), Some(1));
        assert_eq!(eval_dim_expr("GETNUM(TALENT, \"基\" + \"础\")", &cfg), Some(1));
        assert_eq!(eval_dim_expr("GETNUM(TALENT, \"人类\")", &cfg), Some(-1));
        assert_eq!(eval_dim_expr("GETNUM(TALENT, \"人类\", 2)", &cfg), Some(7));
        assert_eq!(eval_dim_expr("GETNUM(UNKNOWN, \"X\")", &cfg), None);

        // STRLENSU：UTF-16 码元数（emoji 代理对计 2）。
        assert_eq!(eval_dim_expr("STRLENSU(\"abc\")", &cfg), Some(3));
        assert_eq!(eval_dim_expr("STRLENSU(\"😀\")", &cfg), Some(2));
        assert_eq!(eval_dim_expr("STRLENSU(\"A\" + \"B\")", &cfg), Some(2));
        let deep_parens = format!("{}1{}", "(".repeat(180), ")".repeat(180));
        let deep_unary = format!("{}1", "-".repeat(200));
        assert_eq!(eval_dim_expr(&deep_parens, &cfg), None);
        assert_eq!(eval_dim_expr(&deep_unary, &cfg), None);

        // 未注入颜色表时 COLOR_FROMNAME 保持失败口径（None）。
        assert_eq!(eval_dim_expr("COLOR_FROMNAME(\"red\")", &cfg), None);
    }

    #[test]
    fn literal_edge_cases_do_not_panic_or_wrap() {
        let cfg = DimParseConfig::new();
        // 正幅值读取先于取负：十六进制 0x8000_0000_0000_0000 本身已越出 i64，
        // `-0x8000...` 应显式不可折叠，而不是在 `-value` 处 panic。
        assert_eq!(eval_dim_expr("-0x8000000000000000", &cfg), None);
        assert_eq!(eval_dim_expr("-9223372036854775808", &cfg), None);
        let max_hex = DimParseConfig::new().with_macro("V", "0x7fffffffffffffff");
        assert_eq!(eval_dim_expr("V", &max_hex), Some(i64::MAX));
    }

    #[test]
    fn default_cell_width_reuses_utf16_text_width_table() {
        let width = DefaultDimCellWidth;
        assert_eq!(width.display_cells("AＡ"), 3);
        // 补充码点按 UTF-16 识别为一个码点但显示列宽为 4；TAB 同样走 canonical 表。
        assert_eq!(width.display_cells("😀"), rusera_vm_text::display_cells(&"😀".encode_utf16().collect::<Vec<_>>()));
        assert_eq!(width.display_cells("\t"), 8);
    }

    #[test]
    fn pure_static_folder_folds_color_from_name_with_injected_table() {
        let mut colors = HashMap::new();
        colors.insert("RED".to_string(), 0xFF0000_i64);
        colors.insert("BLUE".to_string(), 0x0000FF_i64);
        let cfg = DimParseConfig::new().with_pure_static_folders_with_colors(
            HashMap::new(),
            HashMap::new(),
            colors,
        );

        // 命中注入表：(R<<16)+(G<<8)+B（大小写不敏感）。
        assert_eq!(eval_dim_expr("COLOR_FROMNAME(\"red\")", &cfg), Some(0xFF0000));
        assert_eq!(eval_dim_expr("COLOR_FROMNAME(\"BLUE\")", &cfg), Some(0x0000FF));
        // 注入字典后未知名折 -1（Kotlin ColorNames.rgbOrUnknown，UserVariables.kt:3832）。
        assert_eq!(eval_dim_expr("COLOR_FROMNAME(\"notacolor\")", &cfg), Some(-1));
        // transparent 走失败方向（Kotlin 抛 CodeEE，Rust 取 None）。
        assert_eq!(eval_dim_expr("COLOR_FROMNAME(\"transparent\")", &cfg), None);

        // 未注入颜色表（空表）时不折叠，保持失败口径。
        let cfg_empty =
            DimParseConfig::new().with_pure_static_folders(HashMap::new(), HashMap::new());
        assert_eq!(eval_dim_expr("COLOR_FROMNAME(\"red\")", &cfg_empty), None);
    }

    #[test]
    fn pure_static_folder_folds_unicode_getline_str_and_nested_args() {
        let cfg = DimParseConfig::new().with_pure_static_folders_full(
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            5,
            None,
        );

        // UNICODE 码点→字符（Kotlin UserVariables.kt:355-365）。
        assert_eq!(
            eval_dim_value("UNICODE(65)", &cfg),
            Some(DimValue::Str("A".to_string()))
        );
        assert_eq!(
            eval_dim_value("UNICODE(20013)", &cfg),
            Some(DimValue::Str("中".to_string()))
        );
        // 控制字符（除 \n/\r）忠实返空串；越界走 None（Kotlin 抛 CodeEE 的失败方向）。
        assert_eq!(
            eval_dim_value("UNICODE(9)", &cfg),
            Some(DimValue::Str(String::new()))
        );
        assert_eq!(eval_dim_value("UNICODE(70000)", &cfg), None);

        // GETLINESTR 按默认 ASCII 宽度重复填充到 console_width=5："ab"→"ababa"。
        assert_eq!(
            eval_dim_value("GETLINESTR(\"ab\")", &cfg),
            Some(DimValue::Str("ababa".to_string()))
        );

        // 嵌套函数实参：STRLENSU(GETLINESTR("ab")) 先 fold_str 得 "ababa" 再折整数 5。
        assert_eq!(eval_dim_expr("STRLENSU(GETLINESTR(\"ab\"))", &cfg), Some(5));
    }

    #[test]
    fn shared_arc_full_folder_reuses_maps_without_deep_copy() {
        let mut var_sizes = HashMap::new();
        var_sizes.insert("PALAM".to_string(), vec![10, 200]);
        let mut keyword_tables = HashMap::new();
        keyword_tables
            .insert("TALENT".to_string(), HashMap::from([("基础".to_string(), 1_i64)]));
        let mut colors = HashMap::new();
        colors.insert("RED".to_string(), 0xFF0000_i64);
        let var_sizes = Arc::new(var_sizes);
        let keyword_tables = Arc::new(keyword_tables);
        let colors = Arc::new(colors);

        let cfg = DimParseConfig::new().with_pure_static_folders_full_shared(
            Arc::clone(&var_sizes),
            Arc::clone(&keyword_tables),
            Arc::clone(&colors),
            5,
            None,
        );
        // 三张表各只多一个引用计数；若内部 clone 大表，Arc 强计数不会增加。
        assert_eq!(Arc::strong_count(&var_sizes), 2);
        assert_eq!(Arc::strong_count(&keyword_tables), 2);
        assert_eq!(Arc::strong_count(&colors), 2);
        assert_eq!(eval_dim_expr("VARSIZE(PALAM, 1)", &cfg), Some(200));
        assert_eq!(eval_dim_expr("GETNUM(TALENT, \"基础\")", &cfg), Some(1));
        assert_eq!(eval_dim_expr("COLOR_FROMNAME(\"red\")", &cfg), Some(0xFF0000));
        assert_eq!(
            eval_dim_value("GETLINESTR(\"ab\")", &cfg),
            Some(DimValue::Str("ababa".to_string()))
        );
        drop(cfg);
        assert_eq!(Arc::strong_count(&var_sizes), 1);
        assert_eq!(Arc::strong_count(&keyword_tables), 1);
        assert_eq!(Arc::strong_count(&colors), 1);
    }

    #[test]
    fn injected_cell_width_drives_getline_str_fill_and_trim() {
        // 宿主宽度度量：每个字符按 2 格计（模拟宽字体/全角宿主）。
        struct DoubleCell;
        impl DimCellWidth for DoubleCell {
            fn display_cells(&self, text: &str) -> usize {
                text.chars().count() * 2
            }
        }
        let cfg = DimParseConfig::new().with_pure_static_folders_full(
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            5,
            Some(Box::new(DoubleCell)),
        );

        // "ab" 宽 4 格；追加一个 "ab" 到 8 格超限，逐字符裁回 "ab"（4≤5）。
        assert_eq!(
            eval_dim_value("GETLINESTR(\"ab\")", &cfg),
            Some(DimValue::Str("ab".to_string()))
        );
    }
}
