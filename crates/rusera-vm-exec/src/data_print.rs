//! W15-B `PRINTDATA` / `PRINTDATAL` / `PRINTDATAW` / `PRINTDATAD` / `PRINTDATAK` 执行。
//!
//! 语义锚（只读参考）：
//! - C# `FunctionIdentifier.cs:270-319`：`SkipPrint` 早退；`UseUserStyle=true`、
//!   `UseSetColorStyle = !IsPrintDFunction`；空 dataList 直接 `JumpTo` 返回且**不复位取色**；
//!   `GetNextRand(dataList.Count)` 选组；可选 `dest` 写选中下标；组内逐行 `GetStrValue`、
//!   K 后缀 `ConvertStringType`、`Console.Print`，行间 `NewLine`；L/W 后缀尾 `NewLine`，
//!   W 再 `ReadAnyKey`；末尾 `UseSetColorStyle=true`。
//! - Kotlin `StatementExecutor.kt:1833-1892`（`execPrintDataFlat`）：按语句池下标
//!   `ctx.dataSections?.groupsOf(index)` **静态分组**；exec 侧 M3b 是运行期全局 `data_table`
//!   （`data.rs`），二者作用域差异见报告 TODO(verify)，本实现忠实于运行期表的选组/输出形态。
//!
//! 本模块只做执行期选组与文本发射；DATA/DATAFORM/DATALIST/ENDLIST 的登记在 `data.rs`。
#![forbid(unsafe_code)]

use rusera_vm_types::{ErbError, ErbStr, ExecErrorKind, Value};

use crate::dispatch::Action;
use crate::source::*;
use crate::vm::{DataItem, KernelExec};

impl<S: FlatStmtSource> KernelExec<S> {
    /// 执行一条 PRINTDATA* 站点。
    ///
    /// - `dest`：可选，把随机选中的组下标写回该整型变量（C# `FunctionIdentifier.cs:296-299`）。
    /// - `newline`：L 后缀，整组打印后补一个换行（C# `IsLFunction` → `Console.NewLine()`）。
    /// - `wait`：W 后缀，补换行后返回 [`Action::AwaitInput`] 等键（C# `IsWFunction` → `ReadAnyKey`）。
    /// - `is_d`：D 后缀走独立数据窗/取色样式；数据窗端口未接线，显式报未支持，不伪装成普通
    ///   PRINTDATA。
    /// - `is_k`：K 后缀对每行做 `ConvertStringType`；转换表/端口未接线，显式报未支持。
    ///   两项在取组与写 `dest` 之前拒绝，避免部分副作用后才发现能力缺口。
    pub(crate) fn exec_print_data(
        &mut self,
        pc: StmtIdx,
        dest: Option<VarRef>,
        newline: bool,
        wait: bool,
        is_d: bool,
        is_k: bool,
    ) -> Result<Action, ErbError> {
        if is_d {
            return Err(self.exec_error(
                ExecErrorKind::UnsupportedStatement,
                "PRINTDATAD data-window style is not available in this kernel",
            ));
        }
        if is_k {
            return Err(self.exec_error(
                ExecErrorKind::UnsupportedStatement,
                "PRINTDATAK character-width conversion is not available in this kernel",
            ));
        }
        // W29：优先消费 lowering 期挂在 consumer 语句上的静态数据节；手工夹具/旧镜像
        // 无节时回落运行时 data_table（保持 M3b 既有测试语义）。
        let Some(group_idx) = self.select_data_group(pc, "printdata while datalist is open")? else {
            // C# FunctionIdentifier.cs:283-287：空表 → JumpTo 直接返回，不复位取色、不输出。
            return Ok(Action::Next);
        };
        let item_count = self.data_group_len(pc, group_idx).ok_or_else(|| {
            self.exec_error(ExecErrorKind::InvalidOperand, "data table group missing")
        })?;
        if let Some(dst) = dest {
            self.write_int_var(dst, group_idx as i64)?;
        }
        for i in 0..item_count {
            if i > 0 {
                // 行间换行（C# 每行 Print 后在非末行插 NewLine）。
                self.emit_text(ErbStr::from_str("\n"), false)?;
            }
            let item = self.data_item_at(pc, group_idx, i).ok_or_else(|| {
                self.exec_error(ExecErrorKind::InvalidOperand, "data table item missing")
            })?;
            let s = match item {
                DataItem::Expr(NO_EXPR) => ErbStr::empty(),
                DataItem::Expr(e) => match self.eval_value(e)? {
                    Value::Str(s) => s,
                    Value::Int(_) | Value::Real(_) => {
                        return Err(self.exec_error(
                            ExecErrorKind::InvalidOperand,
                            "data expression must be string",
                        ));
                    }
                },
                DataItem::Form(f) => self.expand_form(f)?,
            };
            self.emit_text(s, false)?;
        }
        if newline || wait {
            self.emit_text(ErbStr::from_str("\n"), false)?;
        }
        if wait && !self.skip_print {
            // W 后缀：打印完毕等待任意键（driver 输入循环据此挂起）；
            // SKIPDISP 期间随 IS_PRINT 跳过等待（C# FunctionIdentifier.cs:35；Instraction.Child.cs:268-269）。
            return Ok(Action::AwaitInput);
        }
        Ok(Action::Next)
    }
}
