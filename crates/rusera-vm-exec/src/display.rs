//! W27-L2：Display 渲染/样式/工具提示族 —— exec 派发侧。
//!
//! 本族槽位经既有 [`crate::source::Site::W19Long`] 载体（`OP_W19_LONG` 已在
//! `DispatchTable::new()` 挂 `long_statements::h_w19_long`）进入真实执行路径：`long_statements` 把
//! 本模块登记的 `kind` 委托到 [`h_w27_long`]。PRINT_RECT/PRINT_SPACE 复用 W20-L3
//! 已占的 kind16/17（runtime 适配器 `lower_stmt.rs:1838-1859` 已降这两槽）。
//!
//! 语义权威（只读，行号随 4.981 / 1.824 基线）：
//! - BAR/BARL：Kotlin `sem/StatementExecutor.kt:467-476`，CreateBar `:5561-5574`；
//! - SETBGCOLORBYNAME：`StatementExecutor.kt:489-492`（前景同名槽在 `console_statements`）；
//! - HTML_PRINT_ISLAND/_CLEAR：`:634-643`；
//! - PRINT_ABL/PRINT_PALAM：`:422-458`，字符串化复用 W26-L4 `print_chara_data`；
//! - PRINT_ITEM：`:1362-1369` + `havingItemsString :5319-5336`；
//! - PRINT_SHOPITEM：`:1370-1403`；
//! - PRINT_RECT/PRINT_SPACE：`:648-663`；
//! - SETBGIMAGE/REMOVEBGIMAGE/CLEARBGIMAGE：`:664-686`；
//! - PRINT_IMG：`:647` + `execPrintImgFlat :2762-2789`。
//!
//! TOOLTIP_* 八槽在 Kotlin core-vm 被显式降级为 `ExecResult.Normal // TODO(M4)`
//! （`StatementExecutor.kt:1421-1424,4149-4152`），runtime 降 `OP_NOP`，台账改判
//! `compile_only`，本模块不建 handler。

#![forbid(unsafe_code)]

use rusera_vm_store::VariableStore;
use rusera_vm_types::{ErbError, ErbStr, ExecErrorKind};

use crate::dispatch::Action;
use crate::source::{FlatStmtSource, ExprIdx, Site, StmtIdx, NO_EXPR};
use crate::vm::KernelExec;
use crate::print_chara_data::{
    chara_data_code_error, character_data_string, character_param_string, CharaDataFamily,
    CharaDataReader, PALAM_SLOT_COUNT,
};

/// W27-L2 使用的 kind 统一来自 [`crate::long_statements::long_kind`]（单一编号表）。
pub(crate) use crate::long_statements::long_kind as display_kind;

/// 是否为本 lane 登记的 W19Long kind（含复用的 16/17）。
pub(crate) fn is_display_kind(kind: u8) -> bool {
    matches!(kind, display_kind::PRINT_RECT | display_kind::PRINT_SPACE)
        || (kind >= display_kind::BAR && kind <= display_kind::PRINT_IMG)
}

/// W19Long 统一入口：由 `long_statements::h_w19_long` 委托。`a/b/c` 为该 kind 的表达式载荷。
pub(crate) fn h_w27_long<S: FlatStmtSource>(
    e: &mut KernelExec<S>,
    kind: u8,
    a: ExprIdx,
    b: ExprIdx,
    c: ExprIdx,
) -> Result<Action, ErbError> {
    match kind {
        display_kind::BAR => h_bar(e, a, b, c, false),
        display_kind::BARL => h_bar(e, a, b, c, true),
        display_kind::SET_BG_COLOR_BY_NAME => h_set_bg_color_by_name(e, a),
        display_kind::HTML_ISLAND => h_html_island(e, a),
        display_kind::HTML_ISLAND_CLEAR => h_html_island_clear(e),
        display_kind::PRINT_ABL => h_print_abl(e, a),
        display_kind::PRINT_PALAM => h_print_palam(e, a),
        display_kind::PRINT_ITEM => h_print_item(e),
        display_kind::PRINT_SHOPITEM => h_print_shopitem(e),
        display_kind::SET_BG_IMAGE => h_set_bg_image(e, a, b, c),
        display_kind::REMOVE_BG_IMAGE => h_remove_bg_image(e, a),
        display_kind::CLEAR_BG_IMAGE => h_clear_bg_image(e),
        display_kind::PRINT_IMG => h_print_img(e, a, b, c),
        display_kind::PRINT_RECT => h_print_shape(e, a, b, c, true),
        display_kind::PRINT_SPACE => h_print_shape(e, a, b, c, false),
        _ => Err(e.code_error("W27-L2 unknown W19Long kind")),
    }
}

// ===== BAR / BARL =====

/// CreateBar 纯核（Kotlin `StatementExecutor.kt:5561-5574`；C# `ExpressionMediator.cs:130-159`）。
/// 实/空部字符由 [`h_bar`] 经 `resolve_bar_chars` 从宿主 `ConfigPort` 解析，缺省 `*`/`.`
/// （`ConfigSpec.kt:238-239`；Kotlin `StatementExecutor.kt:5557-5559` 由 `ctx.config` 喂入）。
/// CreateBar 接受的严格上界（Kotlin `CreateBar`：length >= 100 报「BAR过长」）。
const BAR_LENGTH_EXCLUSIVE_MAX: i64 = 100;

fn create_bar(v: i64, max: i64, length: i64, ch1: char, ch2: char) -> Result<String, &'static str> {
    if max <= 0 {
        return Err("BAR的最大值不为正值");
    }
    if length <= 0 {
        return Err("BAR的长度不为正值");
    }
    if length >= BAR_LENGTH_EXCLUSIVE_MAX {
        return Err("BAR过长");
    }
    let mut filled = v.saturating_mul(length) / max;
    if filled < 0 {
        filled = 0;
    }
    if filled > length {
        filled = length;
    }
    let mut out = String::with_capacity((length as usize) + 2);
    out.push('[');
    for _ in 0..filled {
        out.push(ch1);
    }
    for _ in filled..length {
        out.push(ch2);
    }
    out.push(']');
    Ok(out)
}

fn h_bar<S: FlatStmtSource>(
    e: &mut KernelExec<S>,
    v_expr: ExprIdx,
    max_expr: ExprIdx,
    len_expr: ExprIdx,
    newline: bool,
) -> Result<Action, ErbError> {
    let v = if v_expr == NO_EXPR { 0 } else { e.eval_int_trunc(v_expr)? };
    let max = if max_expr == NO_EXPR { 0 } else { e.eval_int_trunc(max_expr)? };
    let len = if len_expr == NO_EXPR { 0 } else { e.eval_int_trunc(len_expr)? };
    // 实/空部字符与 MONEYSTR/PRINT_SHOPITEM 共用 builtins ConfigPort 解析核（铁律 11）：
    // 宿主注入 BARCHAR1/BARCHAR2（C# ConfigData.cs:164-165 出厂 */.），缺端口/缺键回退默认。
    let (ch1, ch2) = match e.host_mut() {
        Some(host) => rusera_vm_builtins::stateful::resolve_bar_chars(Some(host.config_mut())),
        None => ('*', '.'),
    };
    let bar = create_bar(v, max, len, ch1, ch2).map_err(|m| e.code_error(m))?;
    e.emit_text(ErbStr::from_str(&bar), newline)?;
    Ok(Action::Next)
}

// ===== SETBGCOLORBYNAME =====

fn h_set_bg_color_by_name<S: FlatStmtSource>(
    e: &mut KernelExec<S>,
    expr: ExprIdx,
) -> Result<Action, ErbError> {
    let name = e.eval_value(expr)?;
    let rgb = match rusera_vm_builtins::invoke_named("COLOR_FROMNAME", &[Some(name)])? {
        rusera_vm_types::Value::Int(v) => v,
        _ => return Err(e.code_error("SETBGCOLORBYNAME 颜色名解析未返回整数")),
    };
    if rgb < 0 {
        return Err(e.code_error("SETBGCOLORBYNAME 指定了无法识别的颜色名"));
    }
    let rgb = (
        ((rgb & 0xFF_0000) >> 16) as u8,
        ((rgb & 0xFF00) >> 8) as u8,
        (rgb & 0xFF) as u8,
    );
    e.set_console_color(true, rgb);
    crate::dispatch::sync_host_style(e);
    Ok(Action::Next)
}

// ===== HTML_PRINT_ISLAND / _CLEAR =====

fn h_html_island<S: FlatStmtSource>(
    e: &mut KernelExec<S>,
    expr: ExprIdx,
) -> Result<Action, ErbError> {
    // Kotlin `:638`：`if (!ctx.skipPrint) ctx.console.addHtmlIsland(...)`。
    if e.skip_print {
        return Ok(Action::Next);
    }
    let text = e.eval_text(expr)?;
    if let Some(host) = e.host_mut() {
        host.console_mut().add_html_island(text);
    }
    Ok(Action::Next)
}

fn h_html_island_clear<S: FlatStmtSource>(e: &mut KernelExec<S>) -> Result<Action, ErbError> {
    // Kotlin `:641-642`：无条件 clearHtmlIslands（无 skipPrint 门控）。
    if let Some(host) = e.host_mut() {
        host.console_mut().clear_html_islands();
    }
    Ok(Action::Next)
}

// ===== PRINT_ABL / PRINT_PALAM（W26 纯核 + store 适配器）=====

/// 把系统 [`VariableStore`] 适配到 W26 [`CharaDataReader`]。
///
/// 逻辑名字 `ABL`/`ITEM` 等对应 Kotlin `registry.csvTable` 的逻辑表名，而 Rust 仓储里
/// 的实际列名是 `ABLNAME`/`ITEMNAME` 等；二者只在边界映射一次。读失败保留原仓储错误并
/// 上抛为 CodeEE，绝不回落假 0/空串。
pub(crate) struct StoreReader<'a> {
    store: &'a VariableStore,
}

impl<'a> StoreReader<'a> {
    pub(crate) fn new(store: &'a VariableStore) -> Self {
        Self { store }
    }

    fn storage_column(table: &str) -> &str {
        if table.eq_ignore_ascii_case("ABL") {
            "ABLNAME"
        } else if table.eq_ignore_ascii_case("TALENT") {
            "TALENTNAME"
        } else if table.eq_ignore_ascii_case("EXP") {
            "EXPNAME"
        } else if table.eq_ignore_ascii_case("MARK") {
            "MARKNAME"
        } else if table.eq_ignore_ascii_case("PALAM") {
            "PALAMNAME"
        } else if table.eq_ignore_ascii_case("ITEM") {
            "ITEMNAME"
        } else {
            table
        }
    }

    fn fault(var: &str, operation: &str, fault: rusera_vm_store::StoreFault) -> ErbError {
        chara_data_code_error(format!(
            "角色数据显示读取 {var} 的{operation}失败：{fault}"
        ))
    }

    pub(crate) fn read_int_from(
        store: &VariableStore,
        var: &str,
        indices: &[i64],
    ) -> Result<i64, ErbError> {
        store
            .read_int(var, indices)
            .map_err(|fault| Self::fault(var, "整数", fault))
    }

    pub(crate) fn csv_name_from(
        store: &VariableStore,
        table: &str,
        index: usize,
    ) -> Result<String, ErbError> {
        let column = Self::storage_column(table);
        let index = i64::try_from(index)
            .map_err(|_| chara_data_code_error(format!("CSV 名字表 {column} 下标溢出({index})")))?;
        store
            .read_str(column, &[index])
            .map(|s| s.to_string())
            .map_err(|fault| Self::fault(column, "字符串", fault))
    }

    pub(crate) fn var_length_from(store: &VariableStore, var: &str) -> Result<usize, ErbError> {
        // 仓储已持有 by_name 哈希索引；直接走一次查表，避免每次遍历整个 defs 表。
        let Some(id) = store.def_id(var) else {
            return Err(Self::fault(
                var,
                "长度",
                rusera_vm_store::StoreFault::Undefined { name: var.to_string() },
            ));
        };
        let Some(def) = store.def_by_id(id) else {
            return Err(chara_data_code_error(format!(
                "角色数据显示读取 {var} 的长度失败：定义 id={id} 缺失"
            )));
        };
        let dim = if def.rank >= 2 {
            def.dims.get(1)
        } else {
            def.dims.first()
        };
        let Some(&len) = dim else {
            return Err(chara_data_code_error(format!(
                "角色数据显示读取 {var} 的长度失败：变量缺少元素维度"
            )));
        };
        usize::try_from(len)
            .map_err(|_| chara_data_code_error(format!("变量 {var} 的长度溢出({len})")))
    }

    pub(crate) fn csv_len_from(store: &VariableStore, table: &str) -> Result<usize, ErbError> {
        Self::var_length_from(store, Self::storage_column(table))
    }
}

impl<'a> CharaDataReader for StoreReader<'a> {
    fn char_count(&self) -> usize {
        self.store.active_chara_count()
    }

    fn read_int(&self, var: &str, indices: &[i64]) -> Result<i64, ErbError> {
        Self::read_int_from(self.store, var, indices)
    }

    fn csv_name(&self, table: &str, index: usize) -> Result<String, ErbError> {
        Self::csv_name_from(self.store, table, index)
    }

    fn csv_len(&self, table: &str) -> Result<usize, ErbError> {
        Self::csv_len_from(self.store, table)
    }

    fn var_length(&self, var: &str) -> Result<usize, ErbError> {
        Self::var_length_from(self.store, var)
    }
}

fn h_print_abl<S: FlatStmtSource>(
    e: &mut KernelExec<S>,
    target_expr: ExprIdx,
) -> Result<Action, ErbError> {
    if e.skip_print {
        return Ok(Action::Next);
    }
    let target = if target_expr == NO_EXPR {
        0
    } else {
        e.eval_int_trunc(target_expr)?
    };
    emit_print_abl(e, target)?;
    Ok(Action::Next)
}

/// 已求值目标的 PRINT_ABL 输出核；供包装器在调用投影端口前只求值一次目标表达式。
pub(crate) fn emit_print_abl<S: FlatStmtSource>(
    e: &mut KernelExec<S>,
    target: i64,
) -> Result<(), ErbError> {
    let text = {
        let reader = StoreReader::new(e.system_store());
        character_data_string(&reader, target, CharaDataFamily::Abl)?
    };
    e.emit_text(ErbStr::from_str(&text), true)?;
    Ok(())
}

fn h_print_palam<S: FlatStmtSource>(
    e: &mut KernelExec<S>,
    target_expr: ExprIdx,
) -> Result<Action, ErbError> {
    // Kotlin `:437`：skipPrint 时整条抑制（含收尾换行），裸换行不经过 emit_text 漏斗，故手动门控。
    if e.skip_print {
        return Ok(Action::Next);
    }
    let target = if target_expr == NO_EXPR {
        0
    } else {
        e.eval_int_trunc(target_expr)?
    };
    emit_print_palam(e, target)?;
    Ok(Action::Next)
}

/// 已求值目标的 PRINT_PALAM 输出核；供包装器在调用投影端口前只求值一次目标表达式。
pub(crate) fn emit_print_palam<S: FlatStmtSource>(
    e: &mut KernelExec<S>,
    target: i64,
) -> Result<(), ErbError> {
    let per_line = e
        .host()
        .map(|h| h.style().print_c_per_line())
        .unwrap_or(0);
    let mut printed = 0_i64;
    for i in 0..PALAM_SLOT_COUNT {
        let cell = {
            let reader = StoreReader::new(e.system_store());
            character_param_string(&reader, target, i)?
        };
        let Some(cell) = cell else { continue };
        // printC 右对齐：纯核已对数值做 `{:>6}`，整格对齐宽度由宿主渲染端补（TODO(verify)）。
        e.emit_text(ErbStr::from_str(&cell), false)?;
        printed += 1;
        if per_line > 0 && printed % per_line == 0 {
            e.emit_bare_newline()?;
        }
    }
    let dirty = if per_line > 0 {
        printed % per_line != 0
    } else {
        printed > 0
    };
    if dirty {
        e.emit_bare_newline()?;
    }
    Ok(())
}

// ===== PRINT_ITEM / PRINT_SHOPITEM =====

/// PRINT_ITEM 所持物品串（Kotlin `StatementExecutor.kt:5319-5336`；C# `VariableEvaluator.cs:1037-1063`）。
fn having_items_string(store: &VariableStore) -> Result<String, ErbError> {
    let reader = StoreReader::new(store);
    let num = reader.var_length("ITEM")?.min(reader.csv_len("ITEM")?);
    let mut out = String::from("所持アイテム：");
    let mut count = 0;
    for i in 0..num {
        let v = reader.read_int("ITEM", &[i as i64])?;
        if v == 0 {
            continue;
        }
        count += 1;
        let name = reader.csv_name("ITEM", i)?;
        if !name.is_empty() {
            out.push_str(&name);
        }
        out.push('(');
        out.push_str(&v.to_string());
        out.push_str(") ");
    }
    if count == 0 {
        out.push_str("なし");
    }
    Ok(out)
}

fn h_print_item<S: FlatStmtSource>(e: &mut KernelExec<S>) -> Result<Action, ErbError> {
    if e.skip_print {
        return Ok(Action::Next);
    }
    let text = {
        having_items_string(e.system_store())?
    };
    e.emit_text(ErbStr::from_str(&text), true)?;
    Ok(Action::Next)
}

fn h_print_shopitem<S: FlatStmtSource>(e: &mut KernelExec<S>) -> Result<Action, ErbError> {
    // Kotlin `:1373`：skipPrint 整条抑制。
    if e.skip_print {
        return Ok(Action::Next);
    }
    let per_line = e
        .host()
        .map(|h| h.style().print_c_per_line())
        .unwrap_or(0);
    // 金钱标签/位置与 MONEYSTR 共用 builtins 解析核（C# Process.cs:1236-1242；
    // ConfigData.cs:159-160 出厂 "$"/true）：宿主 ConfigPort 注入 MONEYLABEL/MONEYFIRST，
    // 缺端口/缺键回退出厂默认。Kotlin StatementExecutor.kt:1387-1391 为简单拼接（非千分位 moneystr）。
    let (money_label, money_first) = match e.host_mut() {
        Some(host) => rusera_vm_builtins::stateful::resolve_money_config(Some(host.config_mut())),
        None => (ErbStr::from_str("$"), true),
    };
    let money_label = money_label.to_string();
    let (sales_len, name_len, price_len) = {
        let store = e.system_store();
        let reader = StoreReader::new(store);
        (
            reader.var_length("ITEMSALES")?,
            reader.csv_len("ITEM")?,
            reader.var_length("ITEMPRICE")?,
        )
    };
    let mut bound = sales_len.min(name_len);
    if price_len < bound {
        bound = price_len;
    }
    let mut printed = 0_i64;
    for k in 0..bound {
        let (sales, name, price) = {
            let store = e.system_store();
            let reader = StoreReader::new(store);
            (
                reader.read_int("ITEMSALES", &[k as i64])?,
                reader.csv_name("ITEM", k)?,
                reader.read_int("ITEMPRICE", &[k as i64])?,
            )
        };
        if sales == 0 {
            continue;
        }
        let money = if money_first {
            format!("{money_label}{price}")
        } else {
            format!("{price}{money_label}")
        };
        let cell = format!("[{k}] {name}({money})");
        e.emit_text(ErbStr::from_str(&cell), false)?;
        printed += 1;
        if per_line > 0 && printed % per_line == 0 {
            e.emit_bare_newline()?;
        }
    }
    let dirty = if per_line > 0 {
        printed % per_line != 0
    } else {
        printed > 0
    };
    if dirty {
        e.emit_bare_newline()?;
    }
    Ok(Action::Next)
}

// ===== PRINT_RECT / PRINT_SPACE =====

fn h_print_shape<S: FlatStmtSource>(
    e: &mut KernelExec<S>,
    a: ExprIdx,
    b: ExprIdx,
    c: ExprIdx,
    rect: bool,
) -> Result<Action, ErbError> {
    // Kotlin `:651`：`if (!ctx.skipPrint)`；宿主图形命令是副作用，需手动门控。
    if e.skip_print {
        return Ok(Action::Next);
    }
    // 权威 Kotlin `StatementExecutor.kt:662-676`：SP_PRINT_SHAPE 是**变长** MixedList，
    // 每个元素是 (数值表达式, isPx 标志)；PRINT_RECT / PRINT_SPACE 都取整表原序转发。
    // `W19Long kind16/17` 是 W20/W27 旧站点兼容路径（只装 3 个 ExprIdx、无 px 位），仅供
    // 手织 ProgramBuilder 夹具或历史站点使用；生产 runtime 降级已改为 `Site::PrintImg`
    // packed 形态（三名字槽全 NO_EXPR + 首项 kind tag + 每项 `expr|isPx<<31`），见
    // [`h_print_img_site`] / `forward_packed_shape`。此处保留旧 3/1 项可观测行为。
    let mut params = Vec::new();
    for expr in [a, b, c] {
        if expr != NO_EXPR {
            params.push((e.eval_int_trunc(expr)?, false));
        }
    }
    if rect {
        // Kotlin `:657`：取执行时点前景色，未 SETCOLOR 回落 0xC0C0C0（ConfigData.cs:68）。
        let color = e
            .host()
            .and_then(|h| h.style().snapshot().fore)
            .map(|c| (c[0], c[1], c[2]))
            .unwrap_or((0xC0, 0xC0, 0xC0));
        if let Some(host) = e.host_mut() {
            host.graphics_mut().print_rect(params, color);
        }
    } else if let Some(host) = e.host_mut() {
        host.graphics_mut().print_space(params);
    }
    Ok(Action::Next)
}

// ===== SETBGIMAGE / REMOVEBGIMAGE / CLEARBGIMAGE =====

fn h_set_bg_image<S: FlatStmtSource>(
    e: &mut KernelExec<S>,
    name_expr: ExprIdx,
    depth_expr: ExprIdx,
    opacity_expr: ExprIdx,
) -> Result<Action, ErbError> {
    // Kotlin `:664-678`：无条件执行（无 skipPrint 门控）。
    let name = if name_expr == NO_EXPR {
        String::new()
    } else {
        e.eval_text(name_expr)?.to_string()
    };
    let depth = if depth_expr == NO_EXPR {
        None
    } else {
        Some(e.eval_int_trunc(depth_expr)?)
    };
    let opacity = if opacity_expr == NO_EXPR {
        None
    } else {
        Some(e.eval_int_trunc(opacity_expr)?)
    };
    if let Some(host) = e.host_mut() {
        host.graphics_mut().set_bg_image(name, depth, opacity);
    }
    Ok(Action::Next)
}

fn h_remove_bg_image<S: FlatStmtSource>(
    e: &mut KernelExec<S>,
    name_expr: ExprIdx,
) -> Result<Action, ErbError> {
    let name = if name_expr == NO_EXPR {
        String::new()
    } else {
        e.eval_text(name_expr)?.to_string()
    };
    if let Some(host) = e.host_mut() {
        host.graphics_mut().remove_bg_image(name);
    }
    Ok(Action::Next)
}

fn h_clear_bg_image<S: FlatStmtSource>(e: &mut KernelExec<S>) -> Result<Action, ErbError> {
    if let Some(host) = e.host_mut() {
        host.graphics_mut().clear_bg_images();
    }
    Ok(Action::Next)
}

// ===== PRINT_IMG =====

fn h_print_img<S: FlatStmtSource>(
    e: &mut KernelExec<S>,
    name_expr: ExprIdx,
    name_b_expr: ExprIdx,
    name_m_expr: ExprIdx,
) -> Result<Action, ErbError> {
    // Kotlin `:2779`：`if (!ctx.skipPrint)`。
    if e.skip_print {
        return Ok(Action::Next);
    }
    let name = if name_expr == NO_EXPR {
        String::new()
    } else {
        e.eval_text(name_expr)?.to_string()
    };
    let name_b = if name_b_expr == NO_EXPR {
        None
    } else {
        Some(e.eval_text(name_b_expr)?.to_string())
    };
    let name_m = if name_m_expr == NO_EXPR {
        None
    } else {
        Some(e.eval_text(name_m_expr)?.to_string())
    };
    // 混合参数 `(num,isPx)` 列表未由 W19Long 三表达式载体携带（runtime 适配器未打包），
    // 先记名字与空参数；px/百分比解析按 ImageHolder 对齐留 TODO(verify)。
    if let Some(host) = e.host_mut() {
        host.graphics_mut()
            .print_image(name, name_b, name_m, Vec::new());
    }
    Ok(Action::Next)
}

/// PRINT_RECT / PRINT_SPACE 的 packed 形态转发（runtime `lower_print_shape` 产物）。
///
/// `packed[0]` = kind tag：高位 `isPx` 位编码 0=RECT / 1=SPACE，低 31 位仅为通过
/// `source.rs` packed 校验而借用的合法 ExprIdx（首项下标或空列表时的 `int_const(0)`），
/// **不求值**（避免首参被求值两次）。`packed[1..]` 为 `ExprIdx | isPx<<31`，逐项按
/// Kotlin `arg.param.map { (it.num?.getIntValue(ctx.eval) ?: 0L) to it.isPx }` 求值：
/// 值走整型通道（Real 向零截断、Str 报 InvalidOperand），保序并保留每项 `isPx`。
/// 调用方已处理 `skip_print` 门控（Kotlin `:3394`）。
fn forward_packed_shape<S: FlatStmtSource>(
    e: &mut KernelExec<S>,
    packed: &[u32],
) -> Result<Action, ErbError> {
    let Some(&tag) = packed.first() else {
        return Err(e.exec_error(
            ExecErrorKind::SiteMismatch,
            "print shape packed payload missing kind tag",
        ));
    };
    let rect = (tag & 0x8000_0000) == 0;
    let mut params: Vec<(i64, bool)> = Vec::with_capacity(packed.len() - 1);
    for &entry in &packed[1..] {
        let expr = entry & 0x7fff_ffff;
        let is_px = (entry & 0x8000_0000) != 0;
        let value = e.eval_int_trunc(expr)?;
        params.push((value, is_px));
    }
    if rect {
        // Kotlin `:657`：执行时点前景色，未 SETCOLOR 回落 0xC0C0C0（ConfigData.cs:68）。
        let color = e
            .host()
            .and_then(|h| h.style().snapshot().fore)
            .map(|c| (c[0], c[1], c[2]))
            .unwrap_or((0xC0, 0xC0, 0xC0));
        if let Some(host) = e.host_mut() {
            host.graphics_mut().print_rect(params, color);
        }
    } else if let Some(host) = e.host_mut() {
        host.graphics_mut().print_space(params);
    }
    Ok(Action::Next)
}

/// PRINT_IMG / PRINT_RECT / PRINT_SPACE 共用 packed 站点消费端。
///
/// - 真实 PRINT_IMG：首 name 由 Kotlin `ArgBuilders.printImg` 强制非空（`ArgBuilders.kt:1549-1551`），
///   故 `name != NO_EXPR`；沿用逐 part 保序保 `isPx` 求值。
/// - PRINT_RECT/PRINT_SPACE：runtime 约定三名字槽全 `NO_EXPR` 且 `parts_len >= 1`（首项 kind tag），
///   转入 [`forward_packed_shape`]。畸形 `PRINT_IMG`（三名全缺 + 空 parts）仍走图片分支，行为不变；
///   三名全缺却带非空 parts 的 PRINT_IMG 不是 Kotlin builder 可产生的形态（由 runtime `PRINT_IMG`
///   臂在缺参数记录时产空 parts 兜底），若手工构造该形态会被本判别误读为 shape。
pub(crate) fn h_print_img_site<S: FlatStmtSource>(
    e: &mut KernelExec<S>,
    pc: StmtIdx,
) -> Result<Action, ErbError> {
    let Site::PrintImg { name, name_b, name_m, parts_start, parts_len } = e.image().site(pc) else {
        return Err(e.exec_error(ExecErrorKind::SiteMismatch, "print_img site mismatch"));
    };
    if e.skip_print {
        return Ok(Action::Next);
    }
    let packed = e.image().w21l4_args(parts_start, parts_len).to_vec();
    if packed.len() != parts_len as usize {
        return Err(e.exec_error(ExecErrorKind::SiteMismatch, "print_img parts side table out of range"));
    }
    if name == NO_EXPR && name_b == NO_EXPR && name_m == NO_EXPR && !packed.is_empty() {
        return forward_packed_shape(e, &packed);
    }
    let name = if name == NO_EXPR { String::new() } else { e.eval_text(name)?.to_string() };
    let name_b = if name_b == NO_EXPR { None } else { Some(e.eval_text(name_b)?.to_string()) };
    let name_m = if name_m == NO_EXPR { None } else { Some(e.eval_text(name_m)?.to_string()) };
    let mut params = Vec::with_capacity(packed.len());
    for value in packed {
        params.push((e.eval_int_trunc(value & 0x7fff_ffff)?, value & 0x8000_0000 != 0));
    }
    if let Some(host) = e.host_mut() {
        host.graphics_mut().print_image(name, name_b, name_m, params);
    }
    Ok(Action::Next)
}
