//! `DT_*` 数据表内建（C# `Utils.DataTable` / `FunctionMethodCreator.cs:1988-2762`；
//! Kotlin 对照 `core-vm/.../fn/MapDataTableMethods.kt:595-1410`）。
//!
//! 归属显式状态：`DataTableStates` 挂在 `StatefulState` 上（对应 C# 存档
//! `VariableData` 的 DT 池）。列/行/单元格模型与 Kotlin 实现一致：
//! 首列 `id` 为 INT64 主键、`DT_CREATE` 建表置 `caseSensitive=true`；
//! 行是 `Vec<Option<Cell>>`（`None` = DBNull）。
//!
//! 值参可完整实现的形态在本模块落地；需要 Expr/VarRef 的形态（显式目标数组、
//! 数组实参组）逐条返回 `Unsupported` 并提供 `pub` 专用通道供 exec evalRef 接线，
//! 绝不静默假成功：
//! - `DT_COLUMN_NAMES` / `DT_SELECT` / `DT_TOXML` 的 RESULTS/RESULT 值参形态
//!   经 `VariableStorePort` 写回（W28-L3）；显式目标数组的 ref 形态走
//!   `invoke_dt_column_names_ref` / `invoke_dt_select_ref` / `invoke_dt_to_xml_ref`；
//! - `DT_ROW_ADD` 4 参数组形态、`DT_ROW_SET` 5 参数组形态、`DT_ROW_REMOVE`
//!   3 参数组形态需要数组表达式引用 → 运行期显式 `Unsupported`。
//!
//! 约束异常（.NET `NoNullAllowedException` / `ConstraintException`）在 Kotlin
//! 侧映射为裸 `IllegalStateException`；本端口以 `ErbError::Internal` 暴露，
//! 原文保留在 detail（不伪装成 CodeEE 文案）。

use rusera_vm_ports::variable_store::VariableStorePort;
use crate::stateful::{
    erb_to_string, int_value, missing_port, raw_code_err, req_int, req_str, str_value,
    unsupported, StatefulContext,
};
use rusera_vm_types::{ErbError, ErbStr, Value};
use std::cmp::Ordering;

trait ErbStrExt {
    fn units_s(&self) -> String;
}

impl ErbStrExt for ErbStr {
    fn units_s(&self) -> String {
        char::decode_utf16(self.units().iter().copied())
            .map(|r| r.unwrap_or('\u{FFFD}'))
            .collect()
    }
}

/// 全部 DT 表池（C# `VariableData` 内的 DataTable 集合，按插入序）。
#[derive(Default)]
pub struct DataTableStates {
    tables: Vec<DtTable>,
    last_row_id: i64,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum DtType {
    Int8,
    Int16,
    Int32,
    Int64,
    String,
}

impl DtType {
    fn code(self) -> i64 {
        match self {
            DtType::Int8 => 1,
            DtType::Int16 => 2,
            DtType::Int32 => 3,
            DtType::Int64 => 4,
            DtType::String => 5,
        }
    }

    /// schema `type="xs:..."`（Kotlin `MapDataTableMethods.kt:597-602`）。
    fn schema(self) -> &'static str {
        match self {
            DtType::Int8 => "xs:byte",
            DtType::Int16 => "xs:short",
            DtType::Int32 => "xs:int",
            DtType::Int64 => "xs:long",
            DtType::String => "xs:string",
        }
    }

    /// `Utils.DataTable.IntToType`：1..5 之外无类型。
    fn from_code(v: i64) -> Option<Self> {
        match v {
            1 => Some(DtType::Int8),
            2 => Some(DtType::Int16),
            3 => Some(DtType::Int32),
            4 => Some(DtType::Int64),
            5 => Some(DtType::String),
            _ => None,
        }
    }

    /// `Utils.DataTable.NameToType`：仅 5 个精确小写名。
    fn from_name(s: &str) -> Option<Self> {
        match s {
            "int8" => Some(DtType::Int8),
            "int16" => Some(DtType::Int16),
            "int32" => Some(DtType::Int32),
            "int64" => Some(DtType::Int64),
            "string" => Some(DtType::String),
            _ => None,
        }
    }

    fn clamp(self, v: i64) -> i64 {
        match self {
            DtType::Int8 => v.clamp(-128, 127),
            DtType::Int16 => v.clamp(-32768, 32767),
            DtType::Int32 => v.clamp(-2147483648, 2147483647),
            _ => v,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
enum Cell {
    Int(i64),
    Str(ErbStr),
}

#[derive(Clone)]
struct DtColumn {
    name: ErbStr,
    ty: DtType,
    allow_dbn: bool,
    /// `None` = .NET `DefaultValue == DBNull`。
    default: Option<Cell>,
}

struct DtTable {
    name: ErbStr,
    case_sensitive: bool,
    /// `DataTable._caseSensitiveUserSet`（Kotlin `MapDataTableMethods.kt:725-735`）：
    /// 记录用户是否调过 CaseSensitive setter；写 schema 表元素时据此输出
    /// `msdata:CaseSensitive="True"/"False"`，与值无关。
    case_sensitive_user_set: bool,
    columns: Vec<DtColumn>,
    rows: Vec<Vec<Option<Cell>>>,
    pk_col: Option<ErbStr>,
}

impl DtTable {
    fn col_index(&self, name: &ErbStr) -> Option<usize> {
        self.columns.iter().position(|c| {
            if self.case_sensitive {
                c.name == *name
            } else {
                eq_ignore_case(&c.name, name)
            }
        })
    }

    fn find_row(&self, id: i64) -> Option<usize> {
        self.rows.iter().position(|r| matches!(r.first(), Some(Some(Cell::Int(v))) if *v == id))
    }

    fn empty_cell(col: &DtColumn) -> Option<Cell> {
        col.default.clone()
    }

    fn new_row(&self) -> Vec<Option<Cell>> {
        self.columns.iter().map(Self::empty_cell).collect()
    }
}

impl DataTableStates {
    fn find(&self, name: &ErbStr) -> Option<usize> {
        self.tables.iter().position(|t| t.name == *name)
    }
}

/// Kotlin `String.equals(other, ignoreCase = true)`（JVM `regionMatches(true, ...)`，
/// 按 Unicode 大小写折叠）：两侧解码为 UTF-8 后 `to_lowercase` 比较。
/// DT 列名在 ERB 域为 ASCII，折叠结果与旧 ASCII 逐码元实现一致；非 ASCII 列名也对齐 Kotlin
/// （`MapDataTableMethods.kt:466-468` `isKnownCond` 同口径）。
fn eq_ignore_case(a: &ErbStr, b: &ErbStr) -> bool {
    let au = a.units();
    let bu = b.units();
    if au.len() != bu.len() {
        return false;
    }
    // JVM String.equals(ignoreCase=true) 逐 UTF-16 码元比：x==y，否则
    // Character.toUpperCase(char) 相等，否则 Character.toLowerCase(char) 相等。
    // 单码元映射不展开（İ lower→i，ß upper 不展开成 SS）；孤立代理项原样比较。
    au.iter().zip(bu.iter()).all(|(&x, &y)| {
        if x == y {
            return true;
        }
        if jdk_char_upper(x) == jdk_char_upper(y) {
            return true;
        }
        jdk_char_lower(x) == jdk_char_lower(y)
    })
}

fn jdk_char_upper(unit: u16) -> u16 {
    let mut mapped = rusera_vm_text::upper_units(&[unit]);
    if mapped.len() == 1 { mapped.remove(0) } else { unit }
}

fn jdk_char_lower(unit: u16) -> u16 {
    if unit == 0x0130 {
        return 0x0069;
    }
    let mut mapped = rusera_vm_text::lower_units(&[unit]);
    if mapped.len() == 1 { mapped.remove(0) } else { unit }
}

#[cfg(test)]
mod eq_ignore_case_tests {
    use super::{eq_ignore_case, parse_xml_root, MAX_XML_DEPTH};
    use rusera_vm_types::ErbStr;

    #[test]
    fn ascii_and_unicode_case_fold() {
        assert!(eq_ignore_case(&ErbStr::from_str("Name"), &ErbStr::from_str("NAME")));
        assert!(eq_ignore_case(&ErbStr::from_str("café"), &ErbStr::from_str("CAFÉ")));
        assert!(!eq_ignore_case(&ErbStr::from_str("Name"), &ErbStr::from_str("Nama")));
        // JVM equalsIgnoreCase 单码元：İ 与 i 相等（全量小写会展开 i+U+0307 而误判不等）。
        assert!(eq_ignore_case(&ErbStr::from_str("\u{0130}"), &ErbStr::from_str("i")));
        // ß 的 upper 全量展开 SS，但单字符 API 不展开；长度不同/折叠不产生新匹配。
        assert!(!eq_ignore_case(&ErbStr::from_str("ß"), &ErbStr::from_str("SS")));
        assert!(eq_ignore_case(&ErbStr::from_str("ß"), &ErbStr::from_str("ß")));
        // 孤立代理项按码元比较不 panic、不误等。
        let lone = ErbStr::from_units(&[0xD800]);
        assert!(eq_ignore_case(&lone, &lone));
        assert!(!eq_ignore_case(&lone, &ErbStr::from_str("a")));
    }

    #[test]
    fn malformed_xml_prologues_return_errors_instead_of_looping() {
        for bad in ["<?xml", "<!-- comment", "<!DOCTYPE"] {
            let err = parse_xml_root(bad).expect_err("unterminated prologue must fail");
            assert!(err.contains("缺少结束标记"), "{err}");
        }
        let mut deep = String::new();
        for _ in 0..=MAX_XML_DEPTH {
            deep.push_str("<a>");
        }
        for _ in 0..=MAX_XML_DEPTH {
            deep.push_str("</a>");
        }
        let err = parse_xml_root(&deep).expect_err("excessive nesting must fail");
        assert!(err.contains("嵌套超过上限"), "{err}");
    }
}

fn eq_ascii_lower(s: &ErbStr, lower: &str) -> bool {
    let mut buf = String::new();
    for ch in char::decode_utf16(s.units().iter().copied()) {
        match ch {
            Ok(c) => buf.push(c.to_ascii_lowercase()),
            Err(_) => return false,
        }
    }
    buf == lower
}

fn table_index(ctx: &StatefulContext<'_>, name: &ErbStr) -> Option<usize> {
    ctx.state.data_tables.find(name)
}

/// DT_COLUMN_OPTIONS（C# `FunctionIdentifier.cs:2539-2578`）。
///
/// 返回 `Some(code)` 表示 exec 应写 `RESULT`：缺表 `-1`（:2547）、缺列 `0`（:2552）；
/// `None` 表示成功——C# 成功路径只把 Default 值写入列 `DefaultValue`（:2561-2574），
/// 不写 `RESULT`。DTOptions 目前仅 `Default=0`（`SpDtColumnOptions.cs:7-10`），
/// lowering 已把各 Default 值按位打包进 `args[2..]`（cols 全为 Default）。
///
/// 官方在缺表/缺列后仍继续解引用（:2549/:2554）会 NRE（`specs/isa.yaml:2551-2562`
/// 在册疑似缺陷）；Rust 按 `RESULT` 语义在缺表/缺列时提前返回，不 panic。
pub(crate) fn dt_column_options(
    args: &[Option<Value>],
    ctx: &mut StatefulContext<'_>,
) -> Result<Option<i64>, ErbError> {
    let dt_name = req_str(args, 0, "DT_COLUMN_OPTIONS")?;
    let col_name = req_str(args, 1, "DT_COLUMN_OPTIONS")?;
    let Some(ti) = ctx.state.data_tables.find(dt_name) else {
        return Ok(Some(-1));
    };
    let table = &mut ctx.state.data_tables.tables[ti];
    let Some(ci) = table.col_index(col_name) else {
        return Ok(Some(0));
    };
    let is_string = table.columns[ci].ty == DtType::String;
    let ty = table.columns[ci].ty;
    for value in args.iter().skip(2) {
        let Some(v) = value else { continue };
        match v {
            Value::Str(s) => {
                if !is_string {
                    return Err(code_err(format!(
                        "DT_COLUMN_OPTIONS 列 {} 为整数类型，不能写字符串 Default（C# :2563-2566 类型校验）",
                        col_name.units_s()
                    )));
                }
                table.columns[ci].default = Some(Cell::Str(s.clone()));
            }
            Value::Int(x) => {
                if is_string {
                    return Err(code_err(format!(
                        "DT_COLUMN_OPTIONS 列 {} 为字符串类型，不能写整数 Default（C# :2563-2566）",
                        col_name.units_s()
                    )));
                }
                // C# :2573 Utils.DataTable.ConvertInt 按列类型收敛。
                table.columns[ci].default = Some(Cell::Int(ty.clamp(*x)));
            }
            Value::Real(r) => {
                if is_string {
                    return Err(code_err(format!(
                        "DT_COLUMN_OPTIONS 列 {} 为字符串类型，不能写浮点 Default",
                        col_name.units_s()
                    )));
                }
                table.columns[ci].default = Some(Cell::Int(ty.clamp(r.0 as i64)));
            }
        }
    }
    Ok(None)
}

fn code_err(message: String) -> ErbError {
    raw_code_err(message)
}

fn internal(at: &str, detail: String) -> ErbError {
    ErbError::Internal {
        at: "rusera-vm-builtins::stateful::datatable",
        detail: format!("{at}: {detail}"),
    }
}

/// 写一个单元格（`FunctionMethodCreator.cs:2210-2251`）。空值可达路径：`DT_CELL_SET`
/// 与 `DT_ROW_ADD` 成对形态的空位实参（`OmitStart = 1`，FunctionMethodCreator.cs:2142-2150）。
fn set_cell(
    t: &mut DtTable,
    row: &mut Vec<Option<Cell>>,
    col_name: &ErbStr,
    fn_name: &str,
    v: Option<&Value>,
) -> Result<(), ErbError> {
    if eq_ascii_lower(col_name, "id") {
        return Err(code_err(format!("函数 {fn_name} 不能写入 id 列")));
    }
    let Some(ci) = t.col_index(col_name) else {
        return Err(code_err(format!(
            "函数 {fn_name} 指定的列 {col_name} 不存在"
        )));
    };
    let col = &t.columns[ci];
    match v {
        None => {
            // `v == null → row[name] = DBNull.Value`（FunctionMethodCreator.cs:2215）。
            // 空位实参只来自 DT_ROW_ADD 的成对形态（OmitStart = 1，:2142-2150），新行尚未
            // 挂表，.NET 在写入点不抛：不可空列由 Rows.Add 提交边界（commit_added_row，
            // :2318）拦截。已挂表的 DT_CELL_SET 有自己的即时闸，不走本函数。
            row[ci] = None;
        }
        Some(Value::Str(s)) => {
            if col.ty != DtType::String {
                return Err(code_err(format!(
                    "函数 {fn_name} 的列 {col_name} 需要整数值"
                )));
            }
            row[ci] = Some(Cell::Str(s.clone()));
        }
        Some(Value::Int(x)) => {
            if col.ty == DtType::String {
                return Err(code_err(format!(
                    "函数 {fn_name} 的列 {col_name} 需要字符串值"
                )));
            }
            row[ci] = Some(Cell::Int(col.ty.clamp(*x)));
        }
        Some(Value::Real(_)) => {
            let need = if col.ty == DtType::String {
                "字符串"
            } else {
                "整数"
            };
            return Err(code_err(format!(
                "函数 {fn_name} 的列 {col_name} 需要{need}值"
            )));
        }
    }
    Ok(())
}

fn cell_row(t: &DtTable, row_key: i64, by_id: bool) -> Option<usize> {
    if by_id {
        t.find_row(row_key)
    } else if row_key >= 0 && (row_key as usize) < t.rows.len() {
        Some(row_key as usize)
    } else {
        None
    }
}

fn next_row_id(ctx: &mut StatefulContext<'_>, fn_name: &str) -> Result<i64, ErbError> {
    let Some(clock) = ctx.hosts.clock() else {
        return Err(missing_port(fn_name, "ClockPort"));
    };
    let ticks = clock.now_local().ticks;
    let pool = &mut ctx.state.data_tables;
    let id = if ticks > pool.last_row_id {
        ticks
    } else {
        pool.last_row_id + 1
    };
    pool.last_row_id = id;
    Ok(id)
}

/// 值参可实现的 DT 内建调用入口。未实现的形态返回 `Unsupported`（不假成功）。
pub(crate) fn invoke(
    name: &str,
    args: &[Option<Value>],
    ctx: &mut StatefulContext<'_>,
) -> Result<Value, ErbError> {
    match name {
        "DT_CREATE" => {
            let table_name = req_str(args, 0, name)?.clone();
            if ctx.state.data_tables.find(&table_name).is_some() {
                return Ok(int_value(0));
            }
            let id_col = DtColumn {
                name: ErbStr::from_str("id"),
                ty: DtType::Int64,
                allow_dbn: false,
                default: None,
            };
            ctx.state.data_tables.tables.push(DtTable {
                name: table_name,
                // DT_CREATE 显式 `CaseSensitive = true`（Kotlin :1995）⇒ setter 置 userSet。
                case_sensitive: true,
                case_sensitive_user_set: true,
                columns: vec![id_col],
                rows: Vec::new(),
                pk_col: Some(ErbStr::from_str("id")),
            });
            Ok(int_value(1))
        }
        "DT_EXIST" => {
            let table_name = req_str(args, 0, name)?;
            Ok(int_value(if table_index(ctx, table_name).is_some() {
                1
            } else {
                0
            }))
        }
        "DT_RELEASE" => {
            let table_name = req_str(args, 0, name)?.clone();
            // C#: 存在则删，恒返回 1（Kotlin dtRelease 同形）。
            if let Some(i) = ctx.state.data_tables.find(&table_name) {
                ctx.state.data_tables.tables.remove(i);
            }
            Ok(int_value(1))
        }
        "DT_CLEAR" => {
            let table_name = req_str(args, 0, name)?.clone();
            let Some(i) = ctx.state.data_tables.find(&table_name) else {
                return Ok(int_value(-1));
            };
            ctx.state.data_tables.tables[i].rows.clear();
            Ok(int_value(1))
        }
        "DT_NOCASE" => {
            let table_name = req_str(args, 0, name)?.clone();
            let x = req_int(args, 1, name)?;
            let Some(i) = ctx.state.data_tables.find(&table_name) else {
                return Ok(int_value(-1));
            };
            // 方向：传 0 = 大小写敏感（:1975 `CaseSensitive = (GetIntValue() == 0)`）。
            // setter 无条件置 `_caseSensitiveUserSet`（Kotlin :731）。
            let t = &mut ctx.state.data_tables.tables[i];
            t.case_sensitive = x == 0;
            t.case_sensitive_user_set = true;
            Ok(int_value(1))
        }
        "DT_COLUMN_ADD" => dt_column_add(name, args, ctx),
        "DT_COLUMN_EXIST" => {
            let table_name = req_str(args, 0, name)?.clone();
            let col_name = req_str(args, 1, name)?.clone();
            let Some(i) = ctx.state.data_tables.find(&table_name) else {
                return Ok(int_value(-1));
            };
            let Some(ci) = ctx.state.data_tables.tables[i].col_index(&col_name) else {
                return Ok(int_value(0));
            };
            Ok(int_value(
                ctx.state.data_tables.tables[i].columns[ci].ty.code(),
            ))
        }
        "DT_COLUMN_REMOVE" => {
            let table_name = req_str(args, 0, name)?.clone();
            let col_name = req_str(args, 1, name)?.clone();
            let Some(i) = ctx.state.data_tables.find(&table_name) else {
                return Ok(int_value(-1));
            };
            let t = &mut ctx.state.data_tables.tables[i];
            let Some(ci) = t.col_index(&col_name) else {
                return Ok(int_value(0));
            };
            if eq_ascii_lower(&col_name, "id") {
                return Ok(int_value(0));
            }
            t.columns.remove(ci);
            for row in &mut t.rows {
                if ci < row.len() {
                    row.remove(ci);
                }
            }
            Ok(int_value(1))
        }
        "DT_COLUMN_LENGTH" => {
            let table_name = req_str(args, 0, name)?;
            let Some(i) = table_index(ctx, table_name) else {
                return Ok(int_value(-1));
            };
            Ok(int_value(ctx.state.data_tables.tables[i].columns.len() as i64))
        }
        "DT_ROW_ADD" => dt_row_add(name, args, ctx),
        "DT_ROW_SET" => dt_row_set(name, args, ctx),
        "DT_ROW_REMOVE" => {
            let table_name = req_str(args, 0, name)?.clone();
            if args.len() == 3 {
                return Err(unsupported(
                    name,
                    "3 参形态需要整数一维数组变量引用（ref-aware dispatch）",
                ));
            }
            let id = req_int(args, 1, name)?;
            let Some(i) = ctx.state.data_tables.find(&table_name) else {
                return Ok(int_value(-1));
            };
            let t = &mut ctx.state.data_tables.tables[i];
            let Some(ri) = t.find_row(id) else {
                return Ok(int_value(0));
            };
            t.rows.remove(ri);
            Ok(int_value(1))
        }
        "DT_ROW_LENGTH" => {
            let table_name = req_str(args, 0, name)?;
            let Some(i) = table_index(ctx, table_name) else {
                return Ok(int_value(-1));
            };
            Ok(int_value(ctx.state.data_tables.tables[i].rows.len() as i64))
        }
        "DT_CELL_GET" => {
            let table_name = req_str(args, 0, name)?.clone();
            let row_key = req_int(args, 1, name)?;
            let col_name = req_str(args, 2, name)?.clone();
            let by_id = args.len() == 4 && matches!(args[3], Some(Value::Int(x)) if x != 0);
            let Some(i) = ctx.state.data_tables.find(&table_name) else {
                return Ok(int_value(0));
            };
            let t = &ctx.state.data_tables.tables[i];
            let Some(ri) = cell_row(t, row_key, by_id) else {
                return Ok(int_value(0));
            };
            let Some(ci) = t.col_index(&col_name) else {
                return Ok(int_value(0));
            };
            match t.rows[ri].get(ci).cloned().flatten() {
                None => Ok(int_value(0)),
                Some(Cell::Int(v)) => Ok(int_value(v)),
                Some(Cell::Str(s)) => {
                    let text = s.units_s();
                    // .NET Convert.ToInt64(string) 容忍首尾空白（与 dt_from_xml 的整数解析一致）。
                    match text.trim().parse::<i64>() {
                        Ok(v) => Ok(int_value(v)),
                        Err(_) => Err(code_err(format!(
                            "函数 DT_CELL_GET 的单元格不是整数：{text}"
                        ))),
                    }
                }
            }
        }
        "DT_CELL_ISNULL" => {
            let table_name = req_str(args, 0, name)?.clone();
            let row_key = req_int(args, 1, name)?;
            let col_name = req_str(args, 2, name)?.clone();
            let by_id = args.len() == 4 && matches!(args[3], Some(Value::Int(x)) if x != 0);
            let Some(i) = ctx.state.data_tables.find(&table_name) else {
                return Ok(int_value(-1));
            };
            let t = &ctx.state.data_tables.tables[i];
            let (Some(ri), Some(ci)) = (cell_row(t, row_key, by_id), t.col_index(&col_name)) else {
                return Ok(int_value(-2));
            };
            Ok(int_value(
                if t.rows[ri].get(ci).cloned().flatten().is_none() {
                    1
                } else {
                    0
                },
            ))
        }
        "DT_CELL_GETS" => {
            let table_name = req_str(args, 0, name)?.clone();
            let row_key = req_int(args, 1, name)?;
            let col_name = req_str(args, 2, name)?.clone();
            let by_id = args.len() == 4 && matches!(args[3], Some(Value::Int(x)) if x != 0);
            let Some(i) = ctx.state.data_tables.find(&table_name) else {
                return Ok(str_value(ErbStr::empty()));
            };
            let t = &ctx.state.data_tables.tables[i];
            let (Some(ri), Some(ci)) = (cell_row(t, row_key, by_id), t.col_index(&col_name)) else {
                return Ok(str_value(ErbStr::empty()));
            };
            match t.rows[ri].get(ci).cloned().flatten() {
                None => Ok(str_value(ErbStr::empty())),
                Some(Cell::Str(s)) => Ok(str_value(s)),
                Some(Cell::Int(v)) => {
                    if by_id {
                        // Kotlin 复刻 .NET `(string)obj` 强转：byId 取到非字符串格 → 想定外中止。
                        return Err(internal(
                            "DT_CELL_GETS",
                            "复刻 .NET InvalidCastException（FunctionMethodCreator.cs:2529 (string)obj）：DT_CELL_GETS 按 id 取到非字符串单元格".to_string(),
                        ));
                    }
                    Ok(str_value(ErbStr::from_str(&v.to_string())))
                }
            }
        }
        "DT_CELL_SET" => {
            let table_name = req_str(args, 0, name)?.clone();
            let row_key = req_int(args, 1, name)?;
            let col_name = req_str(args, 2, name)?.clone();
            let Some(i) = ctx.state.data_tables.find(&table_name) else {
                return Ok(int_value(-1));
            };
            let by_id = args.len() == 5 && matches!(args[4], Some(Value::Int(x)) if x != 0);
            if eq_ascii_lower(&col_name, "id") {
                return Ok(int_value(0));
            }
            let value = args.get(3).and_then(|v| v.clone());
            let t = &mut ctx.state.data_tables.tables[i];
            let (Some(ri), Some(ci)) = (cell_row(t, row_key, by_id), t.col_index(&col_name)) else {
                return Ok(int_value(-3));
            };
            let col = &t.columns[ci];
            match value {
                None => {
                    if !col.allow_dbn {
                        return Err(internal(
                            "DT_CELL_SET",
                            format!(
                                "复刻 .NET NoNullAllowedException（FunctionMethodCreator.cs:2598）：列 {} 不可空，不能写 DBNull；原值保持不变",
                                col.name.units_s()
                            ),
                        ));
                    }
                    t.rows[ri][ci] = None;
                    Ok(int_value(1))
                }
                Some(Value::Str(s)) => {
                    if col.ty == DtType::String {
                        t.rows[ri][ci] = Some(Cell::Str(s));
                        Ok(int_value(1))
                    } else {
                        Ok(int_value(-2))
                    }
                }
                Some(Value::Int(v)) => {
                    if col.ty == DtType::String {
                        Ok(int_value(-2))
                    } else {
                        let ty = col.ty;
                        t.rows[ri][ci] = Some(Cell::Int(ty.clamp(v)));
                        Ok(int_value(1))
                    }
                }
                Some(Value::Real(_)) => Ok(int_value(-2)),
            }
        }
        "DT_FROMXML" => {
            let table_name = req_str(args, 0, name)?.clone();
            let schema = req_str(args, 1, name)?.units_s();
            let data = req_str(args, 2, name)?.units_s();
            let Ok(t) = dt_from_xml(&table_name.units_s(), &schema, &data) else {
                return Ok(int_value(0));
            };
            let pool = &mut ctx.state.data_tables;
            if let Some(i) = pool.find(&table_name) {
                pool.tables[i] = t;
            } else {
                pool.tables.push(t);
            }
            Ok(int_value(1))
        }
        "DT_COLUMN_NAMES" => dt_column_names(name, args, ctx),
        "DT_SELECT" => dt_select(name, args, ctx),
        "DT_TOXML" => dt_to_xml(name, args, ctx),
        other => Err(ErbError::Internal {
            at: "rusera-vm-builtins::stateful::datatable::invoke",
            detail: format!("unexpected datatable builtin {other}"),
        }),
    }
}

fn dt_column_add(
    name: &str,
    args: &[Option<Value>],
    ctx: &mut StatefulContext<'_>,
) -> Result<Value, ErbError> {
    let table_name = req_str(args, 0, name)?.clone();
    let col_name = req_str(args, 1, name)?.clone();
    let Some(i) = ctx.state.data_tables.find(&table_name) else {
        return Ok(int_value(-1));
    };
    let t = &mut ctx.state.data_tables.tables[i];
    if t.col_index(&col_name).is_some() {
        return Ok(int_value(0));
    }
    let ty = if args.len() >= 3 {
        match args.get(2).and_then(|v| v.as_ref()) {
            Some(Value::Str(s)) => DtType::from_name(&s.units_s()),
            Some(Value::Int(v)) => DtType::from_code(*v),
            _ => None,
        }
        .ok_or_else(|| code_err("函数 DT_COLUMN_ADD 指定了不支持的类型".to_string()))?
    } else {
        DtType::String
    };
    let allow_dbn = args.len() != 4 || !matches!(args.get(3), Some(Some(Value::Int(0))));
    let col = DtColumn {
        name: col_name,
        ty,
        allow_dbn: true,
        default: None,
    };
    t.columns.push(col);
    let width = t.columns.len();
    for row in &mut t.rows {
        while row.len() < width {
            let ci = row.len();
            let cell = DtTable::empty_cell(&t.columns[ci]);
            row.push(cell);
        }
    }
    if !allow_dbn {
        if !t.rows.is_empty() {
            return Err(internal(
                "DT_COLUMN_ADD",
                format!(
                    "复刻 .NET DataException（FunctionMethodCreator.cs:2119 AllowDBNull setter）：列 {} 含 DBNull 值（表内已有 {} 行），不能设为不可空；列已加入且保持可空",
                    t.columns.last().map(|c| c.name.units_s()).unwrap_or_default(),
                    t.rows.len()
                ),
            ));
        }
        t.columns.last_mut().unwrap().allow_dbn = false;
    }
    Ok(int_value(1))
}

fn dt_row_add(
    name: &str,
    args: &[Option<Value>],
    ctx: &mut StatefulContext<'_>,
) -> Result<Value, ErbError> {
    let table_name = req_str(args, 0, name)?.clone();
    let Some(i) = ctx.state.data_tables.find(&table_name) else {
        return Ok(int_value(-1));
    };
    if args.len() == 4 {
        return Err(unsupported(
            name,
            "4 参数组形态 (name, strArray, anyArray, count) 需要数组变量引用（ref-aware dispatch）",
        ));
    }
    if args.len() > 1 && args.len() % 2 == 0 {
        return Err(code_err(format!(
            "DT_ROW_ADD函数: 参数数量({})不满足1+2n",
            args.len()
        )));
    }
    let id = next_row_id(ctx, name)?;
    let t = &mut ctx.state.data_tables.tables[i];
    let mut row = t.new_row();
    if row.is_empty() {
        // 表至少含 id 列（DT_CREATE 建表），此支仅防御异常状态。
        row.push(Some(Cell::Int(id)));
    } else {
        row[0] = Some(Cell::Int(id));
    }
    let mut j = 1;
    while j < args.len() {
        let col_name = req_str(args, j, name)?.clone();
        // 空位实参（尾随逗号）合法保留为 None（`OmitStart = 1`，FunctionMethodCreator.cs:2142-2150），
        // 由 set_cell 按 `v == null → DBNull`（:2215）落列；不可空列由 Rows.Add 闸（:2318）挡。
        let v = args.get(j + 1).and_then(|v| v.as_ref());
        set_cell(t, &mut row, &col_name, name, v)?;
        j += 2;
    }
    let ret = commit_added_row(t, row, id)?;
    Ok(int_value(ret))
}

/// DT_ROW_ADD 提交边界（Kotlin MapDataTableMethods.kt:1156-1196）：不可空列 DBNull
/// 闸 → 主键唯一闸 → 入表，返回新行 id。标量成对形态与数组组形态共用，避免两处复制。
fn commit_added_row(
    t: &mut DtTable,
    row: Vec<Option<Cell>>,
    id: i64,
) -> Result<i64, ErbError> {
    for (ci, col) in t.columns.iter().enumerate() {
        if !col.allow_dbn && row.get(ci).cloned().flatten().is_none() {
            return Err(internal(
                "DT_ROW_ADD",
                format!(
                    "复刻 .NET NoNullAllowedException（FunctionMethodCreator.cs:2318 Rows.Add）：列 {} 不可空而新行未赋值且无 DefaultValue，行未落表",
                    col.name.units_s()
                ),
            ));
        }
    }
    if let Some(pk) = t.pk_col.clone() {
        if let Some(pk_idx) = t.col_index(&pk) {
            if let Some(pv) = row.get(pk_idx).cloned().flatten() {
                if t.rows.iter().any(|r| r.get(pk_idx).cloned().flatten().as_ref() == Some(&pv)) {
                    return Err(internal(
                        "DT_ROW_ADD",
                        format!(
                            "复刻 .NET ConstraintException（FunctionMethodCreator.cs:2318 Rows.Add，主键 :2001）：列 {} 受主键唯一约束，值已存在，行未落表",
                            t.columns[pk_idx].name.units_s()
                        ),
                    ));
                }
            }
        }
    }
    let ret = match row.first() {
        Some(Some(Cell::Int(v))) => *v,
        _ => id,
    };
    t.rows.push(row);
    Ok(ret)
}

fn dt_row_set(
    name: &str,
    args: &[Option<Value>],
    ctx: &mut StatefulContext<'_>,
) -> Result<Value, ErbError> {
    let table_name = req_str(args, 0, name)?.clone();
    let row_id = req_int(args, 1, name)?;
    let Some(i) = ctx.state.data_tables.find(&table_name) else {
        return Ok(int_value(-1));
    };
    let t = &mut ctx.state.data_tables.tables[i];
    let Some(ri) = t.find_row(row_id) else {
        return Ok(int_value(-2));
    };
    if args.len() == 5 {
        return Err(unsupported(
            name,
            "5 参数组形态 (name, id, strArray, anyArray, count) 需要数组变量引用（ref-aware dispatch）",
        ));
    }
    if args.len() < 4 || args.len() % 2 != 0 {
        return Err(code_err(format!(
            "DT_ROW_SET函数: 参数个数不匹配 (实参个数 {}，组起点 2，组长 2)",
            args.len()
        )));
    }
    let mut n = 0i64;
    let mut j = 2;
    while j < args.len() {
        let col_name = req_str(args, j, name)?.clone();
        let Some(v) = args.get(j + 1).and_then(|v| v.as_ref()) else {
            return Err(code_err(format!(
                "DT_ROW_SET函数: 第{}个参数不能省略",
                j + 2
            )));
        };
        let mut row = std::mem::take(&mut t.rows[ri]);
        let r = set_cell(t, &mut row, &col_name, name, Some(v));
        t.rows[ri] = row;
        r?;
        j += 2;
        n += 1;
    }
    Ok(int_value(n))
}

/// exec evalRef 专用：DT_ROW_ADD 4 参数组形态 `(name, strArray, anyArray, count)`
/// （Kotlin MapDataTableMethods.kt:1121-1133）。列名数组恒为字符串；值数组按其存储
/// 类型分流字符串/整数；写入数 `n = min(列名数, count, 值数)`。返回新行 id。
pub fn invoke_dt_row_add_ref(
    ctx: &mut StatefulContext<'_>,
    table_name: &str,
    names_array: &str,
    values_array: &str,
    count: i64,
) -> Result<i64, ErbError> {
    let table_name = ErbStr::from_str(table_name);
    let Some(i) = ctx.state.data_tables.find(&table_name) else {
        return Ok(-1);
    };
    let id = next_row_id(ctx, "DT_ROW_ADD")?;
    let port = ctx
        .hosts
        .variable_store()
        .ok_or_else(|| missing_port("DT_ROW_ADD", "VariableStorePort"))?;
    let name_len = port.array_len(names_array)?;
    let value_len = port.array_len(values_array)?;
    let values_are_str = port.array_is_str(values_array)?;
    let n = std::cmp::min(name_len.max(0), count.max(0)).min(value_len.max(0)) as usize;
    let t = &mut ctx.state.data_tables.tables[i];
    let mut row = t.new_row();
    if row.is_empty() {
        row.push(Some(Cell::Int(id)));
    } else {
        row[0] = Some(Cell::Int(id));
    }
    for k in 0..n {
        let col_name = port.read_str_var(names_array, k as i64)?;
        let value = if values_are_str {
            Value::Str(port.read_str_var(values_array, k as i64)?)
        } else {
            Value::Int(port.read_int_var(values_array, k as i64)?)
        };
        set_cell(t, &mut row, &col_name, "DT_ROW_ADD", Some(&value))?;
    }
    commit_added_row(t, row, id)
}

/// exec evalRef 专用：DT_ROW_SET 5 参数组形态 `(name, id, strArray, anyArray, count)`
/// （Kotlin MapDataTableMethods.kt:1210-1223）。行 id 不存在返 -2；成功返写入对数。
pub fn invoke_dt_row_set_ref(
    ctx: &mut StatefulContext<'_>,
    table_name: &str,
    row_id: i64,
    names_array: &str,
    values_array: &str,
    count: i64,
) -> Result<i64, ErbError> {
    let table_name = ErbStr::from_str(table_name);
    let Some(i) = ctx.state.data_tables.find(&table_name) else {
        return Ok(-1);
    };
    let port = ctx
        .hosts
        .variable_store()
        .ok_or_else(|| missing_port("DT_ROW_SET", "VariableStorePort"))?;
    let t = &mut ctx.state.data_tables.tables[i];
    let Some(ri) = t.find_row(row_id) else {
        return Ok(-2);
    };
    let name_len = port.array_len(names_array)?;
    let value_len = port.array_len(values_array)?;
    let values_are_str = port.array_is_str(values_array)?;
    let k = std::cmp::min(name_len.max(0), count.max(0)).min(value_len.max(0)) as usize;
    let mut n = 0i64;
    for j in 0..k {
        let col_name = port.read_str_var(names_array, j as i64)?;
        let value = if values_are_str {
            Value::Str(port.read_str_var(values_array, j as i64)?)
        } else {
            Value::Int(port.read_int_var(values_array, j as i64)?)
        };
        let mut row = std::mem::take(&mut t.rows[ri]);
        let r = set_cell(t, &mut row, &col_name, "DT_ROW_SET", Some(&value));
        t.rows[ri] = row;
        r?;
        n += 1;
    }
    Ok(n)
}

/// exec evalRef 专用：DT_ROW_REMOVE 3 参数组形态 `(name, intArray, count)`
/// （Kotlin MapDataTableMethods.kt:1263-1274）。count 先按 i32 截断再与数组长度取 min；
/// 删除主键落在 id 集合内的行，返回删除行数。
pub fn invoke_dt_row_remove_ref(
    ctx: &mut StatefulContext<'_>,
    table_name: &str,
    ids_array: &str,
    count: i64,
) -> Result<i64, ErbError> {
    let table_name = ErbStr::from_str(table_name);
    let Some(i) = ctx.state.data_tables.find(&table_name) else {
        return Ok(-1);
    };
    let port = ctx
        .hosts
        .variable_store()
        .ok_or_else(|| missing_port("DT_ROW_REMOVE", "VariableStorePort"))?;
    let arr_len = port.array_len(ids_array)?;
    // Kotlin :1266-1269：count 先 (int) 截断（Long→Int32 低 32 位回绕）再 min(数组长度)。
    let n = std::cmp::min((count as i32).max(0) as usize, arr_len.max(0) as usize);
    if n == 0 {
        return Ok(0);
    }
    let mut ids = std::collections::HashSet::new();
    for k in 0..n {
        ids.insert(port.read_int_var(ids_array, k as i64)?);
    }
    let t = &mut ctx.state.data_tables.tables[i];
    // 先整体校验主键列再删除：任何一行主键非整数时报错且表保持原样（不留下半删状态）。
    if t.rows.iter().any(|row| {
        !matches!(
            row.first().and_then(|c| c.as_ref()),
            Some(Cell::Int(_))
        )
    }) {
        return Err(code_err(
            "函数 DT_ROW_REMOVE 的行的主键（第 0 列）不是整数".to_string(),
        ));
    }
    let before = t.rows.len();
    t.rows.retain(|row| match row.first().and_then(|c| c.as_ref()) {
        Some(Cell::Int(id)) => !ids.contains(id),
        // 上面已校验全部行为整数主键，此分支不可达；保留行比误删安全。
        _ => true,
    });
    let removed = (before - t.rows.len()) as i64;
    Ok(removed)
}

// ---- DT_FROMXML：最小 XML 反解 + schema/data 装载（对齐 Kotlin MapDataTableMethods.kt:1847-2008）----

#[derive(Clone, Debug, Default)]
struct XmlElem {
    name: String,
    attrs: Vec<(String, String)>,
    children: Vec<XmlElem>,
    text: String,
}

impl XmlElem {
    fn attr(&self, key: &str) -> Option<&str> {
        self.attrs.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
    }
    fn children_named<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a XmlElem> {
        self.children.iter().filter(move |c| c.name == name)
    }
    fn child_named(&self, name: &str) -> Option<&XmlElem> {
        self.children.iter().find(|c| c.name == name)
    }
    fn descendants_named<'a>(&'a self, name: &str, out: &mut Vec<&'a XmlElem>) {
        for c in &self.children {
            if c.name == name {
                out.push(c);
            }
            c.descendants_named(name, out);
        }
    }
    fn inner_text(&self) -> String {
        let mut s = self.text.clone();
        for c in &self.children {
            s.push_str(&c.inner_text());
        }
        s
    }
}

struct XmlParse<'a> {
    src: &'a str,
    pos: usize,
}

const MAX_XML_DEPTH: usize = 256;

impl<'a> XmlParse<'a> {
    fn new(src: &'a str) -> Self {
        let mut s = src;
        if let Some(rest) = s.strip_prefix('\u{FEFF}') {
            s = rest;
        }
        Self { src: s, pos: 0 }
    }
    fn rest(&self) -> &'a str {
        &self.src[self.pos..]
    }
    fn skip_ws(&mut self) {
        while let Some(c) = self.rest().chars().next() {
            if c.is_whitespace() {
                self.pos += c.len_utf8();
            } else {
                break;
            }
        }
    }
    fn skip_until(&mut self, pat: &str) -> Result<(), String> {
        match self.rest().find(pat) {
            Some(i) => {
                self.pos += i + pat.len();
                Ok(())
            }
            None => Err(format!("XML 缺少结束标记 {pat}")),
        }
    }
    fn skip_misc(&mut self) -> Result<(), String> {
        loop {
            self.skip_ws();
            let r = self.rest();
            if r.starts_with("<?") {
                self.skip_until("?>")?;
            } else if r.starts_with("<!--") {
                self.skip_until("-->")?;
            } else if r.starts_with("<!") {
                self.skip_until(">")?;
            } else {
                return Ok(());
            }
        }
    }
    fn parse_name(&mut self) -> Result<String, String> {
        let start = self.pos;
        while let Some(c) = self.rest().chars().next() {
            if c.is_whitespace() || matches!(c, '/' | '>' | '=' | '<') {
                break;
            }
            self.pos += c.len_utf8();
        }
        if self.pos == start {
            return Err("XML 名称为空".to_string());
        }
        Ok(self.src[start..self.pos].to_string())
    }
    fn parse_attrs(&mut self) -> Result<Vec<(String, String)>, String> {
        let mut attrs = Vec::new();
        loop {
            self.skip_ws();
            let r = self.rest();
            if r.starts_with("/>") || r.starts_with('>') {
                break;
            }
            let key = self.parse_name()?;
            self.skip_ws();
            if !self.rest().starts_with('=') {
                return Err(format!("XML 属性 {key} 缺少 ="));
            }
            self.pos += 1;
            self.skip_ws();
            let q = self.rest().chars().next().ok_or_else(|| "XML 属性值缺失".to_string())?;
            if q != '"' && q != '\'' {
                return Err(format!("XML 属性 {key} 缺少引号"));
            }
            self.pos += q.len_utf8();
            let start = self.pos;
            match self.rest().find(q) {
                Some(i) => {
                    let raw = &self.src[start..start + i];
                    self.pos += i + q.len_utf8();
                    attrs.push((key, decode_xml_entities(raw)));
                }
                None => return Err(format!("XML 属性 {key} 未闭合")),
            }
        }
        Ok(attrs)
    }
    fn parse_elem(&mut self, depth: usize) -> Result<XmlElem, String> {
        if depth >= MAX_XML_DEPTH {
            return Err(format!("XML 嵌套超过上限 {MAX_XML_DEPTH}"));
        }
        self.skip_misc()?;
        if !self.rest().starts_with('<') {
            return Err("XML 缺少元素".to_string());
        }
        self.pos += 1;
        let name = self.parse_name()?;
        let attrs = self.parse_attrs()?;
        if self.rest().starts_with("/>") {
            self.pos += 2;
            return Ok(XmlElem { name, attrs, children: Vec::new(), text: String::new() });
        }
        if !self.rest().starts_with('>') {
            return Err(format!("XML 起始标签 {name} 未闭合"));
        }
        self.pos += 1;
        let mut elem = XmlElem { name: name.clone(), attrs, children: Vec::new(), text: String::new() };
        loop {
            if self.pos >= self.src.len() {
                return Err(format!("XML 元素 {name} 未闭合"));
            }
            let r = self.rest();
            if r.starts_with("</") {
                self.pos += 2;
                let close = self.parse_name()?;
                self.skip_ws();
                if !self.rest().starts_with('>') {
                    return Err(format!("XML 结束标签 {close} 未闭合"));
                }
                self.pos += 1;
                if close != name {
                    return Err(format!("XML 标签不匹配：{name} vs {close}"));
                }
                return Ok(elem);
            } else if r.starts_with("<!--") {
                self.skip_until("-->")?;
            } else if r.starts_with("<![CDATA[") {
                self.pos += "<![CDATA[".len();
                let start = self.pos;
                match self.rest().find("]]>") {
                    Some(i) => {
                        elem.text.push_str(&self.src[start..start + i]);
                        self.pos += i + 3;
                    }
                    None => return Err("XML CDATA 未闭合".to_string()),
                }
            } else if r.starts_with("<?") {
                self.skip_until("?>")?;
            } else if r.starts_with('<') {
                elem.children.push(self.parse_elem(depth + 1)?);
            } else {
                let start = self.pos;
                let end_rel = self.rest().find('<').ok_or_else(|| format!("XML 元素 {name} 未闭合"))?;
                let raw = &self.src[start..start + end_rel];
                elem.text.push_str(&decode_xml_entities(raw));
                self.pos += end_rel;
            }
        }
    }
}

fn decode_xml_entities(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        let after = &rest[i + 1..];
        let Some(j) = after.find(';') else {
            out.push('&');
            rest = after;
            continue;
        };
        let ent = &after[..j];
        let decoded = match ent {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            _ if ent.starts_with("#x") || ent.starts_with("#X") => {
                u32::from_str_radix(&ent[2..], 16).ok().and_then(char::from_u32)
            }
            _ if ent.starts_with('#') => ent[1..].parse::<u32>().ok().and_then(char::from_u32),
            _ => None,
        };
        match decoded {
            Some(c) => out.push(c),
            None => {
                out.push('&');
                out.push_str(ent);
                out.push(';');
            }
        }
        rest = &after[j + 1..];
    }
    out.push_str(rest);
    out
}

fn parse_xml_root(src: &str) -> Result<XmlElem, String> {
    let mut p = XmlParse::new(src);
    p.skip_misc()?;
    if p.rest().starts_with("<![CDATA[") || p.rest().is_empty() {
        return Err("XML 缺少根元素".to_string());
    }
    p.parse_elem(0)
}

/// W26-L2 `MAP_FROMXML`（Kotlin `MapDataTableMethods.kt:563-586`）复用的简单 XML DOM：
/// 解析 `<map><p><k>键</k><v>值</v></p>...</map>`，返回 `(键, 值)` 对。
/// 非 `map` 根返回空 Vec（调用方按成功 no-op，Kotlin :578）；每个 `<p>` 须恰有一个
/// `<k>` 与一个 `<v>` 才收录（Kotlin :581-583）。键/值取解码后的文本。
///
/// 口径裁决：Kotlin `MapDataTableMethods.kt:583` 键取 `innerText`、值取 `innerXml()`；
/// 本核值取 `inner_text()`（解码后文本）。MAP 值在 eraTW 为扁平字符串，且 `MAP_TOXML`
/// （Kotlin :429-431）按字符串插值原样写出、不做 XML 转义，语料 `<v>` 不含嵌套元素与
/// 实体重序列化，故 innerXml 的子元素标记/实体再转义在本复刻子集内无观测差异。
/// 若未来支持嵌套 `<v>`，需先在 `XmlElem` 补 `inner_xml()` 序列化器（当前 DOM 仅存解码
/// 文本与子节点、丢失文本/子节点交错顺序），并同步补往返测试。
pub(super) fn parse_map_xml_pairs(src: &str) -> Result<Vec<(String, String)>, String> {
    let root = parse_xml_root(src)?;
    if root.name != "map" {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    for p in root.children.iter().filter(|e| e.name == "p") {
        let ks: Vec<&XmlElem> = p.children_named("k").collect();
        let vs: Vec<&XmlElem> = p.children_named("v").collect();
        if ks.len() == 1 && vs.len() == 1 {
            out.push((ks[0].inner_text(), vs[0].inner_text()));
        }
    }
    Ok(out)
}

fn parse_ms_case(raw: &str) -> Result<bool, String> {
    if raw.eq_ignore_ascii_case("true") {
        Ok(true)
    } else if raw.eq_ignore_ascii_case("false") {
        Ok(false)
    } else {
        Err(format!("msdata:CaseSensitive 非法布尔值：{raw}"))
    }
}

fn dt_type_from_schema(s: &str) -> DtType {
    match s {
        "xs:byte" => DtType::Int8,
        "xs:short" => DtType::Int16,
        "xs:int" => DtType::Int32,
        "xs:long" => DtType::Int64,
        _ => DtType::String,
    }
}

fn dt_from_xml(name: &str, schema_src: &str, data_src: &str) -> Result<DtTable, String> {
    let schema = parse_xml_root(schema_src)?;
    let data = parse_xml_root(data_src)?;
    let dataset = schema
        .children_named("xs:element")
        .find(|e| e.attr("msdata:IsDataSet").is_some());
    let table_elem = if let Some(ds) = dataset {
        let mut d = Vec::new();
        ds.descendants_named("xs:element", &mut d);
        d.into_iter().find(|e| e.attr("name") == Some(name))
    } else {
        schema.children_named("xs:element").find(|e| e.attr("name") == Some(name))
    }
    .ok_or_else(|| format!("schema 缺少表 {name} 的定义"))?;
    if let Some(ds) = dataset {
        if let Some(v) = ds.attr("msdata:CaseSensitive") {
            parse_ms_case(v)?;
        }
    }
    let mut seqs = Vec::new();
    table_elem.descendants_named("xs:sequence", &mut seqs);
    let seq = *seqs.first().ok_or_else(|| "schema 缺少 xs:sequence".to_string())?;
    let mut case_sensitive = false;
    let mut case_user_set = false;
    if let Some(v) = table_elem.attr("msdata:CaseSensitive") {
        case_sensitive = parse_ms_case(v)?;
        // ReadXmlSchema 只在表元素带该属性时走 CaseSensitive setter（Kotlin :1900-1905）。
        case_user_set = true;
    }
    let mut columns = Vec::new();
    for el in seq.children_named("xs:element") {
        let Some(col_name) = el.attr("name") else { continue };
        let ty = dt_type_from_schema(el.attr("type").unwrap_or(""));
        let allow_dbn = el.attr("minOccurs").unwrap_or("1") == "0";
        let default = match el.attr("default") {
            None => None,
            Some(raw) if ty == DtType::String => Some(Cell::Str(ErbStr::from_str(raw))),
            Some(raw) => {
                let v = raw
                    .trim()
                    .parse::<i64>()
                    .map_err(|_| format!("schema 列 {col_name} 的 default 不是整数：{raw}"))?;
                Some(Cell::Int(ty.clamp(v)))
            }
        };
        columns.push(DtColumn {
            name: ErbStr::from_str(col_name),
            ty,
            allow_dbn,
            default,
        });
    }
    let mut fields = Vec::new();
    if let Some(ds) = dataset {
        ds.descendants_named("xs:field", &mut fields);
    } else {
        schema.descendants_named("xs:field", &mut fields);
    }
    let key_field = fields.first().and_then(|e| e.attr("xpath")).map(ErbStr::from_str);
    let mut t = DtTable {
        name: ErbStr::from_str(name),
        case_sensitive,
        case_sensitive_user_set: case_user_set,
        columns,
        rows: Vec::new(),
        pk_col: None,
    };
    if let Some(kf) = key_field {
        if t.col_index(&kf).is_some() {
            t.pk_col = Some(kf);
        }
    }
    let mut rows_nodes = Vec::new();
    data.descendants_named(name, &mut rows_nodes);
    for node in rows_nodes {
        let mut row = Vec::with_capacity(t.columns.len());
        for col in &t.columns {
            let col_name = col.name.units_s();
            match node.child_named(&col_name) {
                None => {
                    let initial = DtTable::empty_cell(col);
                    if initial.is_none() && !col.allow_dbn {
                        return Err(format!("列 {col_name} 不可空而数据行缺元素且无 DefaultValue"));
                    }
                    row.push(initial);
                }
                Some(cell) => {
                    let text = cell.inner_text();
                    let cell_val = match col.ty {
                        DtType::String => Cell::Str(ErbStr::from_str(&text)),
                        _ => {
                            let v = text
                                .trim()
                                .parse::<i64>()
                                .map_err(|_| format!("数据列 {col_name} 的值不是整数：{text}"))?;
                            Cell::Int(col.ty.clamp(v))
                        }
                    };
                    row.push(Some(cell_val));
                }
            }
        }
        t.rows.push(row);
    }
    if let Some(pk) = t.pk_col.clone() {
        if let Some(pki) = t.col_index(&pk) {
            let mut seen = std::collections::HashSet::new();
            for row in &t.rows {
                if let Some(Some(Cell::Int(id))) = row.get(pki) {
                    if !seen.insert(*id) {
                        return Err(format!("主键列 {} 出现重复值 {id}", pk.units_s()));
                    }
                }
            }
        }
    }
    Ok(t)
}

// ======================================================================
// W28-L3：DT_COLUMN_NAMES / DT_SELECT / DT_TOXML（Kotlin MapDataTableMethods.kt:1009-1661）
// ======================================================================

/// DT_COLUMN_NAMES(name [, destArray])：值参形态只覆盖 1 参写 RESULTS；
/// 2 参显式目标数组是 VarRef，走 [`invoke_dt_column_names_ref`]。
fn dt_column_names(name: &str, args: &[Option<Value>], ctx: &mut StatefulContext<'_>) -> Result<Value, ErbError> {
    let table_name = req_str(args, 0, name)?.clone();
    let Some(ti) = ctx.state.data_tables.find(&table_name) else {
        return Ok(int_value(-1));
    };
    if args.len() >= 2 {
        return Err(unsupported(
            name,
            "第 2 参目标数组为 VarRef 引用，值参路径不可达；exec evalRef 通道请调 invoke_dt_column_names_ref",
        ));
    }
    let port = ctx
        .hosts
        .variable_store()
        .ok_or_else(|| missing_port(name, "VariableStorePort"))?;
    let n = column_names_into(&ctx.state.data_tables.tables[ti], port, "RESULTS")?;
    Ok(int_value(n))
}

/// exec evalRef 专用：把表列名写进显式字符串数组（下标 0 起），返回列数。
pub fn invoke_dt_column_names_ref(
    ctx: &mut StatefulContext<'_>,
    table_name: &str,
    dest: &str,
) -> Result<i64, ErbError> {
    let Some(ti) = ctx
        .state
        .data_tables
        .find(&ErbStr::from_str(table_name))
    else {
        return Ok(-1);
    };
    let port = ctx
        .hosts
        .variable_store()
        .ok_or_else(|| missing_port("DT_COLUMN_NAMES", "VariableStorePort"))?;
    column_names_into(&ctx.state.data_tables.tables[ti], port, dest)
}

fn column_names_into(
    table: &DtTable,
    port: &mut dyn VariableStorePort,
    dest: &str,
) -> Result<i64, ErbError> {
    let col_count = table.columns.len() as i64;
    let len = port.array_len(dest)?;
    for i in 0..col_count {
        if i >= len {
            // 复刻 FunctionMethodCreator.cs:2081 裸数组无界写的越界异常（Kotlin :1034-1037）。
            return Err(raw_code_err(format!(
                "DT_COLUMN_NAMES 写目标数组下标 {i} 越界（目标长度 {len}）——复刻 FunctionMethodCreator.cs:2081 的裸数组无界写"
            )));
        }
        port.write_str_var(dest, i, &table.columns[i as usize].name)?;
    }
    Ok(col_count)
}

/// DT_SELECT(name [, filter [, sort]] [, resultArray])：值参形态覆盖 1..3 参
/// （无目标数组，写 RESULT 计数头 + id 槽）；4 参显式目标数组是 VarRef，
/// 走 [`invoke_dt_select_ref`]。
fn dt_select(name: &str, args: &[Option<Value>], ctx: &mut StatefulContext<'_>) -> Result<Value, ErbError> {
    let table_name = req_str(args, 0, name)?.clone();
    let Some(ti) = ctx.state.data_tables.find(&table_name) else {
        return Ok(int_value(-1));
    };
    let filter = opt_string_arg(args, 1, name)?;
    let sort = opt_string_arg(args, 2, name)?;
    if args.len() == 4 {
        return Err(unsupported(
            name,
            "第 4 参目标数组为 VarRef 引用，值参路径不可达；exec evalRef 通道请调 invoke_dt_select_ref",
        ));
    }
    let port = ctx
        .hosts
        .variable_store()
        .ok_or_else(|| missing_port(name, "VariableStorePort"))?;
    let ids = select_row_ids(&ctx.state.data_tables.tables[ti], filter.as_deref(), sort.as_deref())?;
    write_select_ids(&ids, port, "RESULT", SelectIdLayout::ResultWithCount)?;
    Ok(int_value(ids.len() as i64))
}

/// exec evalRef 专用：按 filter/sort 选行，把命中行 id 从下标 0 起写进显式
/// 整数数组（不写计数头，Kotlin :1430-1433），返回命中数。
pub fn invoke_dt_select_ref(
    ctx: &mut StatefulContext<'_>,
    table_name: &str,
    filter: Option<&str>,
    sort: Option<&str>,
    dest: &str,
) -> Result<i64, ErbError> {
    let Some(ti) = ctx
        .state
        .data_tables
        .find(&ErbStr::from_str(table_name))
    else {
        return Ok(-1);
    };
    let port = ctx
        .hosts
        .variable_store()
        .ok_or_else(|| missing_port("DT_SELECT", "VariableStorePort"))?;
    let ids = select_row_ids(&ctx.state.data_tables.tables[ti], filter, sort)?;
    write_select_ids(&ids, port, dest, SelectIdLayout::ExplicitTarget)?;
    Ok(ids.len() as i64)
}

fn opt_string_arg(args: &[Option<Value>], i: usize, name: &str) -> Result<Option<String>, ErbError> {
    match args.get(i).and_then(|v| v.as_ref()) {
        None => Ok(None),
        Some(Value::Str(s)) => Ok(Some(erb_to_string(s))),
        Some(_) => Err(code_err(format!("函数 {name} 的第 {} 个参数必须是字符串", i + 1))),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SelectIdLayout {
    /// 无目标数组的 RESULT 形态：计数写 `RESULT:0`，id 从 1 起。
    ResultWithCount,
    /// 显式目标数组：id 从 0 起，不写计数。
    ExplicitTarget,
}

/// 把命中行 id 写进结果数组。`ResultWithCount`：
/// 计数写 `RESULT:0`，id 从 `RESULT:1` 起，且按数组长度截断（Kotlin :1426-1429）；
/// `ExplicitTarget`：id 从下标 0 起，不写计数（:1430-1433）。
fn write_select_ids(
    ids: &[i64],
    port: &mut dyn VariableStorePort,
    dest: &str,
    layout: SelectIdLayout,
) -> Result<(), ErbError> {
    let len = port.array_len(dest)?;
    if layout == SelectIdLayout::ResultWithCount {
        let n = std::cmp::min(ids.len() as i64, std::cmp::max(len - 1, 0));
        for i in 0..n {
            port.write_int_var(dest, i as i64 + 1, ids[i as usize])?;
        }
        if len > 0 {
            port.write_int_var(dest, 0, ids.len() as i64)?;
        }
    } else {
        let n = std::cmp::min(ids.len() as i64, len.max(0));
        for i in 0..n {
            port.write_int_var(dest, i as i64, ids[i as usize])?;
        }
    }
    Ok(())
}

fn select_row_ids(
    table: &DtTable,
    filter: Option<&str>,
    sort: Option<&str>,
) -> Result<Vec<i64>, ErbError> {
    let indices = dt_select_rows(table, filter, sort)?;
    let mut ids = Vec::with_capacity(indices.len());
    for ri in indices {
        let id = table
            .rows
            .get(ri)
            .and_then(|r| r.first())
            .and_then(|c| c.as_ref())
            .and_then(|cell| match cell {
                Cell::Int(v) => Some(*v),
                Cell::Str(_) => None,
            })
            .ok_or_else(|| internal("DT_SELECT", format!("行 {ri} 缺少整数 id 主键")))?;
        ids.push(id);
    }
    Ok(ids)
}

/// DT_TOXML(name [, schemaRef])：返回**数据** XML；1 参形态把 schema 写
/// RESULTS:1（RESULTS 长度 > 1 时，Kotlin :1652-1655）；2 参 schemaRef 是
/// VarRef，走 [`invoke_dt_to_xml_ref`]。
fn dt_to_xml(name: &str, args: &[Option<Value>], ctx: &mut StatefulContext<'_>) -> Result<Value, ErbError> {
    let table_name = req_str(args, 0, name)?.clone();
    let Some(ti) = ctx.state.data_tables.find(&table_name) else {
        return Ok(str_value(ErbStr::empty()));
    };
    let table = &ctx.state.data_tables.tables[ti];
    let schema = dt_schema_xml(table);
    let data = dt_data_xml(table).map_err(code_err)?;
    if args.len() >= 2 {
        return Err(unsupported(
            name,
            "第 2 参 schema 目标数组为 VarRef 引用，值参路径不可达；exec evalRef 通道请调 invoke_dt_to_xml_ref",
        ));
    }
    // 必须能读 RESULTS 长度才能决定是否写 schema；缺端口不得静默跳过副作用。
    let port = ctx
        .hosts
        .variable_store()
        .ok_or_else(|| missing_port("DT_TOXML", "VariableStorePort"))?;
    let len = port.array_len("RESULTS")?;
    if len > 1 {
        port.write_str_var("RESULTS", 1, &ErbStr::from_str(&schema))?;
    }
    Ok(str_value(ErbStr::from_str(&data)))
}

/// exec evalRef 专用：把 schema 写进显式字符串数组下标 0，返回数据 XML。
pub fn invoke_dt_to_xml_ref(
    ctx: &mut StatefulContext<'_>,
    table_name: &str,
    schema_dest: &str,
) -> Result<String, ErbError> {
    let Some(ti) = ctx
        .state
        .data_tables
        .find(&ErbStr::from_str(table_name))
    else {
        return Ok(String::new());
    };
    let table = &ctx.state.data_tables.tables[ti];
    let schema = dt_schema_xml(table);
    let data = dt_data_xml(table).map_err(code_err)?;
    let port = ctx
        .hosts
        .variable_store()
        .ok_or_else(|| missing_port("DT_TOXML", "VariableStorePort"))?;
    port.write_str_var(schema_dest, 0, &ErbStr::from_str(&schema))?;
    Ok(data)
}

// ---- DT_SELECT filter/sort 子集（Kotlin MapDataTableMethods.kt:1437-1642）----

#[derive(Debug)]
struct DtSelCond {
    ci: usize,
    op: String,
    str_lit: Option<String>,
    int_lit: Option<i64>,
}

#[derive(Debug)]
struct DtSelKey {
    ci: usize,
    desc: bool,
}

fn dt_sel_error(kind: &str, raw: &str) -> ErbError {
    raw_code_err(format!("函数 DT_SELECT 的{kind}表达式超出支持子集：{raw}"))
}

fn skip_ws(ch: &[char], mut i: usize) -> usize {
    while i < ch.len() && ch[i].is_whitespace() {
        i += 1;
    }
    i
}

/// `DataTable.Select(filter[, sort])` 的表达式列名解析：.NET 表达式解析器走
/// `Columns[name]` 大小写不敏感索引器（`CaseSensitive=true` 只作用于字符串值比较），
/// 先精确命中，未命中再忽略大小写回退；与 [DtTable::col_index] 的 `CaseSensitive`
/// 口径区分（eraFL 新版 UPDATE.ERB 的 `DT_SELECT("WEAPON_STOCK", @"ID = {…}")`）。
fn dt_select_col_index(t: &DtTable, name: &ErbStr) -> Option<usize> {
    if let Some(ci) = t.col_index(name) {
        return Some(ci);
    }
    t.columns.iter().position(|c| eq_ignore_case(&c.name, name))
}

fn parse_dt_select_filter(t: &DtTable, raw: &str) -> Result<Vec<DtSelCond>, ErbError> {
    let ch: Vec<char> = raw.chars().collect();
    let n = ch.len();
    let mut i = 0;
    let mut conds = Vec::new();
    loop {
        i = skip_ws(&ch, i);
        let col_start = i;
        while i < n && !ch[i].is_whitespace() && ch[i] != '=' && ch[i] != '<' && ch[i] != '>' {
            i += 1;
        }
        if i == col_start {
            return Err(dt_sel_error("筛选", raw));
        }
        let col_name: String = ch[col_start..i].iter().collect();
        i = skip_ws(&ch, i);
        let op_start = i;
        while i < n && (ch[i] == '=' || ch[i] == '<' || ch[i] == '>') {
            i += 1;
        }
        let op: String = ch[op_start..i].iter().collect();
        if !matches!(op.as_str(), "=" | "<>" | ">" | "<" | ">=" | "<=") {
            return Err(dt_sel_error("筛选", raw));
        }
        i = skip_ws(&ch, i);
        if i >= n {
            return Err(dt_sel_error("筛选", raw));
        }
        let mut str_lit = None;
        let mut int_lit = None;
        if ch[i] == '\'' {
            i += 1;
            let mut sb = String::new();
            let mut closed = false;
            while i < n {
                if ch[i] == '\'' {
                    if i + 1 < n && ch[i + 1] == '\'' {
                        sb.push('\'');
                        i += 2;
                    } else {
                        i += 1;
                        closed = true;
                        break;
                    }
                } else {
                    sb.push(ch[i]);
                    i += 1;
                }
            }
            if !closed {
                return Err(dt_sel_error("筛选", raw));
            }
            str_lit = Some(sb);
        } else {
            let lit_start = i;
            if ch[i] == '-' || ch[i] == '+' {
                i += 1;
            }
            let d_start = i;
            while i < n && ch[i].is_ascii_digit() {
                i += 1;
            }
            if i == d_start {
                return Err(dt_sel_error("筛选", raw));
            }
            let lit: String = ch[lit_start..i].iter().collect();
            int_lit = Some(
                lit.parse::<i64>()
                    .map_err(|_| dt_sel_error("筛选", raw))?,
            );
        }
        let ci = dt_select_col_index(t, &ErbStr::from_str(&col_name))
            .ok_or_else(|| code_err(format!("函数 DT_SELECT 的筛选表达式找不到列 {col_name}：{raw}")))?;
        let col = &t.columns[ci];
        if (col.ty == DtType::String) != str_lit.is_some() {
            return Err(dt_sel_error("筛选", raw));
        }
        conds.push(DtSelCond {
            ci,
            op,
            str_lit,
            int_lit,
        });
        i = skip_ws(&ch, i);
        if i >= n {
            break;
        }
        let and_ok = i + 3 <= n
            && ch[i..i + 3]
                .iter()
                .zip("and".chars())
                .all(|(a, b)| a.to_ascii_lowercase() == b)
            && (i + 3 >= n || !(ch[i + 3].is_alphanumeric() || ch[i + 3] == '_'));
        if and_ok {
            i += 3;
        } else {
            return Err(dt_sel_error("筛选", raw));
        }
    }
    Ok(conds)
}

fn parse_dt_select_sort(t: &DtTable, raw: &str) -> Result<Vec<DtSelKey>, ErbError> {
    let mut keys = Vec::new();
    for piece in raw.split(',') {
        let p = piece.trim();
        if p.is_empty() {
            return Err(dt_sel_error("排序", raw));
        }
        let (col_name, dir) = match p.find(char::is_whitespace) {
            None => (p, ""),
            Some(sp) => (p[..sp].trim(), p[sp..].trim()),
        };
        let ci = dt_select_col_index(t, &ErbStr::from_str(col_name))
            .ok_or_else(|| code_err(format!("函数 DT_SELECT 的排序表达式找不到列 {col_name}：{raw}")))?;
        let desc = match dir {
            "" | "ASC" | "asc" => false,
            "DESC" | "desc" => true,
            _ => return Err(dt_sel_error("排序", raw)),
        };
        keys.push(DtSelKey { ci, desc });
    }
    Ok(keys)
}

/// 单元格字符串比较（Kotlin `DtStringComparer.compare`，MapDataTableMethods.kt:693-712）。
/// 主序 = 简单小写折叠后的码元序；`case_sensitive=true` 时折叠相同再比大小写等级。
fn dt_string_compare(a: &str, b: &str, case_sensitive: bool) -> Ordering {
    // 两趟都直接迭代 chars，不再为每次比较分配 ac/bc 两份 Vec<char>。
    for (ca, cb) in a.chars().zip(b.chars()) {
        let fa = ca.to_lowercase().next().unwrap_or(ca);
        let fb = cb.to_lowercase().next().unwrap_or(cb);
        if fa != fb {
            return if fa < fb { Ordering::Less } else { Ordering::Greater };
        }
    }
    // 折叠后前缀相同：按 Unicode 标量数（原 ac/bc.len()）短者小。
    let a_len = a.chars().count();
    let b_len = b.chars().count();
    if a_len != b_len {
        return a_len.cmp(&b_len);
    }
    if !case_sensitive {
        return Ordering::Equal;
    }
    for (ca, cb) in a.chars().zip(b.chars()) {
        if ca == cb {
            continue;
        }
        let ra = case_rank(ca);
        let rb = case_rank(cb);
        if ra != rb {
            return if ra < rb { Ordering::Less } else { Ordering::Greater };
        }
        return if ca < cb { Ordering::Less } else { Ordering::Greater };
    }
    Ordering::Equal
}

fn case_rank(c: char) -> u8 {
    if c.is_lowercase() {
        0
    } else if c.is_uppercase() {
        1
    } else {
        2
    }
}

fn dt_sel_row_matches(t: &DtTable, row: &[Option<Cell>], conds: &[DtSelCond]) -> bool {
    for cond in conds {
        let Some(cell) = row.get(cond.ci).and_then(|c| c.as_ref()) else {
            return false;
        };
        let cmp = match t.columns[cond.ci].ty {
            DtType::String => {
                let Cell::Str(s) = cell else { return false };
                let lit = cond.str_lit.as_deref().unwrap_or("");
                dt_string_compare(&s.units_s(), lit, t.case_sensitive)
            }
            _ => {
                let Cell::Int(v) = cell else { return false };
                v.cmp(&cond.int_lit.unwrap_or(0))
            }
        };
        let hit = match cond.op.as_str() {
            "=" => cmp == Ordering::Equal,
            "<>" => cmp != Ordering::Equal,
            ">" => cmp == Ordering::Greater,
            "<" => cmp == Ordering::Less,
            ">=" => cmp >= Ordering::Equal,
            _ => cmp <= Ordering::Equal,
        };
        if !hit {
            return false;
        }
    }
    true
}

fn dt_sel_compare_cells(t: &DtTable, a: &[Option<Cell>], b: &[Option<Cell>], ci: usize) -> Ordering {
    let ca = a.get(ci).and_then(|c| c.as_ref());
    let cb = b.get(ci).and_then(|c| c.as_ref());
    match t.columns[ci].ty {
        DtType::String => {
            let sa = match ca {
                Some(Cell::Str(s)) => Some(s),
                _ => None,
            };
            let sb = match cb {
                Some(Cell::Str(s)) => Some(s),
                _ => None,
            };
            match (sa, sb) {
                (Some(x), Some(y)) => dt_string_compare(&x.units_s(), &y.units_s(), t.case_sensitive),
                (None, None) => Ordering::Equal,
                (None, Some(_)) => Ordering::Less,
                (Some(_), None) => Ordering::Greater,
            }
        }
        _ => {
            let la = match ca {
                Some(Cell::Int(v)) => Some(*v),
                _ => None,
            };
            let lb = match cb {
                Some(Cell::Int(v)) => Some(*v),
                _ => None,
            };
            match (la, lb) {
                (Some(x), Some(y)) => x.cmp(&y),
                (None, None) => Ordering::Equal,
                (None, Some(_)) => Ordering::Less,
                (Some(_), None) => Ordering::Greater,
            }
        }
    }
}

fn dt_select_rows(
    t: &DtTable,
    filter: Option<&str>,
    sort: Option<&str>,
) -> Result<Vec<usize>, ErbError> {
    let mut picked: Vec<usize> = match filter {
        None => (0..t.rows.len()).collect(),
        Some(f) if f.trim().is_empty() => (0..t.rows.len()).collect(),
        Some(f) => {
            let conds = parse_dt_select_filter(t, f)?;
            t.rows
                .iter()
                .enumerate()
                .filter(|(_, r)| dt_sel_row_matches(t, r, &conds))
                .map(|(i, _)| i)
                .collect()
        }
    };
    let Some(sort) = sort else {
        return Ok(picked);
    };
    if sort.trim().is_empty() {
        return Ok(picked);
    }
    let keys = parse_dt_select_sort(t, sort)?;
    // 稳定排序：并键保留 NewRow 序（Kotlin :1613-1641）。
    picked.sort_by(|&ia, &ib| {
        for k in &keys {
            let c = dt_sel_compare_cells(t, &t.rows[ia], &t.rows[ib], k.ci);
            if c != Ordering::Equal {
                return if k.desc { c.reverse() } else { c };
            }
        }
        Ordering::Equal
    });
    Ok(picked)
}

// ---- DT_TOXML schema/data 序列化（Kotlin MapDataTableMethods.kt:1692-1844）----

fn xml_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            other => out.push(other),
        }
    }
    out
}

fn xml_attr(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            other => out.push(other),
        }
    }
    out
}

fn cell_to_xml_string(cell: &Cell) -> String {
    match cell {
        Cell::Str(s) => s.units_s(),
        Cell::Int(v) => v.to_string(),
    }
}

/// `DataTable.WriteXmlSchema(StringWriter)` 逐字节复刻（Kotlin :1767-1816）。
fn dt_schema_xml(t: &DtTable) -> String {
    const CRLF: &str = "\r\n";
    let mut sb = String::new();
    sb.push_str("<?xml version=\"1.0\" encoding=\"utf-16\"?>");
    sb.push_str(CRLF);
    sb.push_str(
        "<xs:schema id=\"NewDataSet\" xmlns=\"\" xmlns:xs=\"http://www.w3.org/2001/XMLSchema\" xmlns:msdata=\"urn:schemas-microsoft-com:xml-msdata\">",
    );
    sb.push_str(CRLF);
    sb.push_str("  <xs:element name=\"NewDataSet\" msdata:IsDataSet=\"true\" msdata:MainDataTable=\"");
    sb.push_str(&xml_attr(&t.name.units_s()));
    sb.push('"');
    if t.case_sensitive {
        sb.push_str(" msdata:CaseSensitive=\"true\"");
    }
    sb.push_str(" msdata:UseCurrentLocale=\"true\">");
    sb.push_str(CRLF);
    sb.push_str("    <xs:complexType>");
    sb.push_str(CRLF);
    sb.push_str("      <xs:choice minOccurs=\"0\" maxOccurs=\"unbounded\">");
    sb.push_str(CRLF);
    sb.push_str("        <xs:element name=\"");
    sb.push_str(&xml_attr(&t.name.units_s()));
    sb.push('"');
    if t.case_sensitive_user_set {
        sb.push_str(" msdata:CaseSensitive=\"");
        sb.push_str(if t.case_sensitive { "True" } else { "False" });
        sb.push('"');
    }
    sb.push('>');
    sb.push_str(CRLF);
    sb.push_str("          <xs:complexType>");
    sb.push_str(CRLF);
    sb.push_str("            <xs:sequence>");
    sb.push_str(CRLF);
    for col in &t.columns {
        sb.push_str("              <xs:element name=\"");
        sb.push_str(&xml_attr(&col.name.units_s()));
        sb.push_str("\" type=\"");
        sb.push_str(col.ty.schema());
        sb.push('"');
        if let Some(default) = &col.default {
            sb.push_str(" default=\"");
            sb.push_str(&xml_attr(&cell_to_xml_string(default)));
            sb.push('"');
        }
        if col.allow_dbn {
            sb.push_str(" minOccurs=\"0\"");
        }
        sb.push_str(" />");
        sb.push_str(CRLF);
    }
    sb.push_str("            </xs:sequence>");
    sb.push_str(CRLF);
    sb.push_str("          </xs:complexType>");
    sb.push_str(CRLF);
    sb.push_str("        </xs:element>");
    sb.push_str(CRLF);
    sb.push_str("      </xs:choice>");
    sb.push_str(CRLF);
    sb.push_str("    </xs:complexType>");
    sb.push_str(CRLF);
    if let Some(pk) = &t.pk_col {
        sb.push_str("    <xs:unique name=\"Constraint1\" msdata:PrimaryKey=\"true\">");
        sb.push_str(CRLF);
        sb.push_str("      <xs:selector xpath=\".//");
        sb.push_str(&xml_attr(&t.name.units_s()));
        sb.push_str("\" />");
        sb.push_str(CRLF);
        sb.push_str("      <xs:field xpath=\"");
        sb.push_str(&xml_attr(&pk.units_s()));
        sb.push_str("\" />");
        sb.push_str(CRLF);
        sb.push_str("    </xs:unique>");
        sb.push_str(CRLF);
    }
    sb.push_str("  </xs:element>");
    sb.push_str(CRLF);
    sb.push_str("</xs:schema>");
    sb
}

/// XML 元素名合法性（NCName 的实用子集：首字符字母/下划线/冒号，其余字母数字 `-_.:`）。
/// 表名/列名直接作元素名，非法字符无法靠实体转义变成合法标签，必须在序列化时拒绝。
fn is_valid_xml_name(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    let start_ok = first == '_' || first == ':' || first.is_alphabetic();
    start_ok
        && chars.all(|c| c == '-' || c == '.' || c == '_' || c == ':' || c.is_alphanumeric())
}

/// `DataTable.WriteXml(StringWriter)` 逐字节复刻（Kotlin :1829-1844）。
/// 表名/列名不是合法 XML 元素名时返回错误（否则产出无法被 `DT_FROMXML` 回读的坏 XML）。
fn dt_data_xml(t: &DtTable) -> Result<String, String> {
    const CRLF: &str = "\r\n";
    let table_name = t.name.units_s();
    if !is_valid_xml_name(&table_name) {
        return Err(format!("DT_TOXML：表名不是合法的 XML 元素名：{table_name:?}"));
    }
    for col in &t.columns {
        let col_name = col.name.units_s();
        if !is_valid_xml_name(&col_name) {
            return Err(format!(
                "DT_TOXML：列名不是合法的 XML 元素名：{col_name:?}"
            ));
        }
    }
    let mut sb = String::new();
    sb.push_str("<DocumentElement>");
    sb.push_str(CRLF);
    for row in &t.rows {
        sb.push_str("  <");
        sb.push_str(&table_name);
        sb.push('>');
        sb.push_str(CRLF);
        for (ci, cell) in row.iter().enumerate() {
            let Some(cell) = cell else { continue };
            let Some(col) = t.columns.get(ci) else { continue };
            sb.push_str("    <");
            sb.push_str(&col.name.units_s());
            sb.push('>');
            sb.push_str(&xml_text(&cell_to_xml_string(cell)));
            sb.push_str("</");
            sb.push_str(&col.name.units_s());
            sb.push('>');
            sb.push_str(CRLF);
        }
        sb.push_str("  </");
        sb.push_str(&table_name);
        sb.push('>');
        sb.push_str(CRLF);
    }
    sb.push_str("</DocumentElement>");
    Ok(sb)
}


#[cfg(test)]
mod host_builtins_fix_tests {
    use super::*;
    use crate::stateful::{invoke_stateful_named, Hosts, StatefulState};

    struct ArrStore(Vec<i64>);
    impl VariableStorePort for ArrStore {
        fn array_len(&self, _name: &str) -> Result<i64, ErbError> {
            Ok(self.0.len() as i64)
        }
        fn write_int_var(&mut self, _n: &str, _i: i64, _v: i64) -> Result<(), ErbError> {
            Ok(())
        }
        fn write_str_var(&mut self, _n: &str, _i: i64, _v: &ErbStr) -> Result<(), ErbError> {
            Ok(())
        }
        fn read_int_var(&self, _name: &str, index: i64) -> Result<i64, ErbError> {
            Ok(self.0[index as usize])
        }
        fn is_defined(&self, _name: &str) -> Result<bool, ErbError> {
            Ok(true)
        }
        fn enum_names(
            &self,
            _kind: rusera_vm_ports::variable_store::EnumKind,
        ) -> Result<Vec<String>, ErbError> {
            Ok(Vec::new())
        }
    }

    fn table(name: &str, rows: Vec<Vec<Option<Cell>>>) -> DtTable {
        DtTable {
            name: ErbStr::from_str(name),
            case_sensitive: true,
            case_sensitive_user_set: false,
            columns: Vec::new(),
            rows,
            pk_col: Some(ErbStr::from_str("id")),
        }
    }

    #[test]
    fn row_remove_ref_validation_failure_keeps_all_rows() {
        let mut state = StatefulState::new();
        state.data_tables.tables.push(table(
            "T",
            vec![
                vec![Some(Cell::Str(ErbStr::from_str("bad")))],
                vec![Some(Cell::Int(2))],
            ],
        ));
        let mut store = ArrStore(vec![1]);
        let mut ctx = StatefulContext::new(
            Hosts::builder().variable_store(&mut store).build(),
            &mut state,
        );
        let err = invoke_dt_row_remove_ref(&mut ctx, "T", "IDS", 1)
            .expect_err("non-integer primary key must fail");
        assert!(matches!(err, ErbError::Code { .. }), "{err:?}");
        assert_eq!(ctx.state.data_tables.tables[0].rows.len(), 2, "failed validation must not drain rows");
        assert_eq!(ctx.state.data_tables.tables[0].rows[1][0], Some(Cell::Int(2)));
        // 校验通过时正常删除命中行。
        let mut state = StatefulState::new();
        state.data_tables.tables.push(table(
            "T",
            vec![vec![Some(Cell::Int(1))], vec![Some(Cell::Int(2))]],
        ));
        let mut ctx = StatefulContext::new(
            Hosts::builder().variable_store(&mut store).build(),
            &mut state,
        );
        assert_eq!(invoke_dt_row_remove_ref(&mut ctx, "T", "IDS", 1).unwrap(), 1);
        assert_eq!(ctx.state.data_tables.tables[0].rows.len(), 1);
    }

    #[test]
    fn data_xml_rejects_names_that_cannot_be_xml_elements() {
        assert!(dt_data_xml(&table("ok_name", vec![])).is_ok());
        let err = dt_data_xml(&table("a&b", vec![])).expect_err("illegal element name");
        assert!(err.contains("XML"), "{err}");
        let err = dt_data_xml(&table("has space", vec![])).expect_err("illegal element name");
        assert!(err.contains("XML"), "{err}");
    }

    #[test]
    fn cell_get_trims_whitespace_like_convert_to_int64() {
        let mut state = StatefulState::new();
        let mut t = table("T", vec![vec![Some(Cell::Int(1)), Some(Cell::Str(ErbStr::from_str("  42  ")))]]);
        t.columns.push(DtColumn {
            name: ErbStr::from_str("id"),
            ty: DtType::Int64,
            allow_dbn: false,
            default: None,
        });
        t.columns.push(DtColumn {
            name: ErbStr::from_str("V"),
            ty: DtType::String,
            allow_dbn: false,
            default: None,
        });
        state.data_tables.tables.push(t);
        let hosts = Hosts::default();
        let mut ctx = StatefulContext::new(hosts, &mut state);
        let got = invoke_stateful_named(
            "DT_CELL_GET",
            &[
                Some(Value::Str(ErbStr::from_str("T"))),
                Some(Value::Int(0)),
                Some(Value::Str(ErbStr::from_str("V"))),
            ],
            &mut ctx,
        )
        .unwrap();
        assert_eq!(got, Value::Int(42));
    }
}
