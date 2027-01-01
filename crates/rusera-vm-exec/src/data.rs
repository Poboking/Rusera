//! M3b 数据表语义：`DATA` / `DATAFORM` 插入、`DATALIST`..`ENDLIST` 成组、`STRDATA` 读取、`RESETDATA` 复位。
//!
//! 语义锚（C# skia 4.981，只读参考）：
//! - 消费/求值时机：`Process.ScriptProc.cs:837-863`（`STRDATA`：空表 → `JumpTo` 不写变量；否则
//!   `GetNextRand(dataList.Count)` 选组；组内逐行 `(ExpressionArgument)line.Argument.Term.GetStrValue(exm)`，
//!   行间插 `'\n'`，最后 `Var.SetValue(str)`）。DATA 行自身在 C# 不执行（由消费者 `JumpTo(func.JumpTo)` 跳过），
//!   这里落成「登记句柄、消费时求值」。
//! - 成组：`ErbLoader.cs:1466-1499`（单行 DATA/DATAFORM 各自成 len=1 组；DATALIST 开 tempLineList，
//!   DATA/DATAFORM 往 tempLineList 追加，ENDLIST 把 tempLineList 作为一组加入 dataList，空组也保留并仅告警）。
//! - RESETDATA：`Instraction.Child.cs:1955-1968`（`ResetData()` + `ResetStyle()`）→
//!   `VariableEvaluator.cs:1727-1744`（清 EM 保存池 / `SetDefaultLocalValue` / `SetDefaultValue` / 删角色）。
#![forbid(unsafe_code)]

use rusera_vm_types::{ErbError, ErbStr, ExecErrorKind, Value};

use crate::source::*;
use crate::vm::{DataItem, KernelExec};

impl<S: FlatStmtSource> KernelExec<S> {
    /// 记一笔数据表条目开销（Variables 类，每条 8 字节句柄）。
    fn charge_data_item(&mut self) -> Result<(), ErbError> {
        let bytes = core::mem::size_of::<DataItem>() as u64;
        match self.budget.try_charge(rusera_vm_ports::BudgetClass::Variables, bytes) {
            Ok(()) => {
                self.data_charged += bytes;
                Ok(())
            }
            Err(be) => {
                self.record_oom(rusera_vm_ports::BudgetClass::Variables, &be);
                Err(self.poison_error())
            }
        }
    }

    /// 清空数据表并归还 Variables 记账（RESETDATA / 失败 / 调用复位共用）。
    pub(crate) fn clear_data_table(&mut self) {
        self.data_table.clear();
        if self.data_charged > 0 {
            self.budget
                .release(rusera_vm_ports::BudgetClass::Variables, self.data_charged);
            self.data_charged = 0;
        }
    }

    /// `DATA` / `DATAFORM`：向数据表插入一条**未求值**句柄（打开中的 DATALIST 内则追加到当前组）。
    pub(crate) fn insert_data_item(&mut self, item: DataItem) -> Result<(), ErbError> {
        self.charge_data_item()?;
        match &mut self.data_table.open {
            Some(open) => open.push(item),
            None => self.data_table.groups.push(vec![item]),
        }
        Ok(())
    }

    /// `DATALIST`：开启一个多行数据组。不可嵌套（C# `ErbLoader.cs:1086-1090` UnexpectedDatalist：
    /// DATALIST 的父行只能是 PRINTDATA/STRDATA）。
    pub(crate) fn open_data_list(&mut self) -> Result<(), ErbError> {
        if self.data_table.open.is_some() {
            return Err(self.exec_error(ExecErrorKind::SiteMismatch, "datalist nested inside datalist"));
        }
        self.data_table.open = Some(Vec::new());
        Ok(())
    }

    /// `ENDLIST`：闭合当前数据组并压入数据表（空组也保留：C# 仅告警 `DatalistDataIsMissing`，
    /// 仍 `dataList.Add(tempLineList)`，`ErbLoader.cs:1453-1464`）。
    pub(crate) fn close_data_list(&mut self) -> Result<(), ErbError> {
        let Some(group) = self.data_table.open.take() else {
            return Err(self.exec_error(ExecErrorKind::SiteMismatch, "endlist without datalist"));
        };
        self.data_table.groups.push(group);
        Ok(())
    }

    /// 当前数据源（静态节优先，否则运行时表）中选中组的条目数；无该组返回 `None`。
    pub(crate) fn data_group_len(&self, pc: StmtIdx, group: usize) -> Option<usize> {
        match self.image().data_section(pc) {
            Some(section) => section.get(group).map(Vec::len),
            None => self.data_table.groups.get(group).map(Vec::len),
        }
    }

    /// 取一个 `DataItem`（Copy，不克隆整表）；静态节存在时不回落运行时表。
    pub(crate) fn data_item_at(
        &self,
        pc: StmtIdx,
        group: usize,
        item: usize,
    ) -> Option<DataItem> {
        match self.image().data_section(pc) {
            Some(section) => section.get(group)?.get(item).copied(),
            None => self.data_table.groups.get(group)?.get(item).copied(),
        }
    }

    /// `PRINTDATA*` / `STRDATA` 共用的数据组选择：拒绝未闭合 DATALIST、按表长
    /// `next_bound`、校验下标并返回选中组。空表返回 `None`（调用方保持各自的不写目标语义）。
    pub(crate) fn select_data_group(
        &mut self,
        pc: StmtIdx,
        open_message: &'static str,
    ) -> Result<Option<usize>, ErbError> {
        if self.data_table.open.is_some() {
            return Err(self.exec_error(ExecErrorKind::SiteMismatch, open_message));
        }
        let static_section = self.image().data_section(pc);
        let count = static_section
            .map(|section| section.len())
            .unwrap_or(self.data_table.groups.len());
        if count == 0 {
            return Ok(None);
        }
        let idx = self.rng.next_bound(count as i64);
        if idx < 0 || idx as usize >= count {
            return Err(self.exec_error(ExecErrorKind::InvalidOperand, "data table index out of range"));
        }
        Ok(Some(idx as usize))
    }

    /// `STRDATA dst`：从数据表随机选一组，按序求值并以 `'\n'` 连接写入字符串变量 `dst`。
    ///
    /// - 打开中的 DATALIST 未闭合 → `SiteMismatch`（结构性错误）。
    /// - 空表 → 不写变量直接前进（C# `Process.ScriptProc.cs:840-844`：`dataList.Count == 0` → 仅 `JumpTo`）。
    /// - 选组下标 `next_bound(len)` ∈ `[0, len)`；`groups.get(idx)` 再防越界（表被并发清空等异常态报 InvalidOperand）。
    /// - 组内条目延迟求值：`DataItem::Expr(NO_EXPR)` 视为空串（C# `STR_NULLABLE` 无参 DATA）；
    ///   非字符串求值结果 → `InvalidOperand`。
    pub(crate) fn strdata_select(&mut self, pc: StmtIdx, dst: VarRef) -> Result<(), ErbError> {
        // W29：优先消费静态数据节；旧夹具无节时回落运行时 data_table。
        let Some(group_idx) = self.select_data_group(pc, "strdata while datalist is open")? else {
            return Ok(());
        };
        let item_count = self.data_group_len(pc, group_idx).ok_or_else(|| {
            self.exec_error(ExecErrorKind::InvalidOperand, "data table group missing")
        })?;
        let mut units: Vec<u16> = Vec::new();
        for i in 0..item_count {
            if i > 0 {
                units.push(b'\n' as u16);
            }
            let item = self.data_item_at(pc, group_idx, i).ok_or_else(|| {
                self.exec_error(ExecErrorKind::InvalidOperand, "data table item missing")
            })?;
            match item {
                DataItem::Expr(NO_EXPR) => {}
                DataItem::Expr(e) => match self.eval_value(e)? {
                    Value::Str(s) => units.extend_from_slice(s.units()),
                    Value::Int(_) | Value::Real(_) => {
                        return Err(self.exec_error(ExecErrorKind::InvalidOperand, "data expression must be string"))
                    }
                },
                DataItem::Form(f) => {
                    let s = self.expand_form(f)?;
                    units.extend_from_slice(s.units());
                }
            }
        }
        let s = ErbStr::from_units(&units);
        self.charge_string(&s)?;
        self.write_str_var(dst, s)
    }

    /// `RESETDATA`：复位数据表、系统内建变量、静态私有变量与活动局部实例。
    ///
    /// 对齐：`VariableEvaluator.ResetData`（`VariableEvaluator.cs:1727-1744`）：
    /// `SetDefaultLocalValue()`（各函数 LOCAL 实例清零）+ `SetDefaultValue()`（数据系数组清零；
    /// 跳过 GLOBAL/GLOBALS，`VariableData.cs:654-655/675-676`）+ `DeleteAllCharacters`；
    /// `RESETDATA_Instruction` 另调 `Console.ResetStyle()`（`Instraction.Child.cs:1965-1966`）。
    ///
    /// 复位边界（`VariableData.cs:626-632/644-747`、`VariableStore.kt:4251-4310/4428-4456`）：
    /// - 系统内建 int/str/float 数组经 `VariableStore::reset_data` 清零（含稀疏层与串池压实）；
    /// - 用户 `GLOBAL/GLOBALS` 槽不碰；静态私有 INT/STR 仅按镜像提供的复位区间与默认值恢复，
    ///   FLOAT 全局桶整桶按声明初值恢复；
    /// - 局部量只复位每个活动函数最内层帧的 LOCALS，外层递归帧与实参保留。
    /// 生产 `AdaptedImage` 的静态 INT/STR 复位布局仍须 runtime 适配器转发；未提供时保留全局槽，
    /// 不做“全清后猜默认值”的破坏性兜底。
    pub(crate) fn exec_reset_data(&mut self) {
        self.clear_data_table();

        // 每个活动函数只复位其最内层实例（递归外层保留）；args/ref_aliases 不动。
        let active_frames: Vec<crate::vm::Frame> = self.frames.iter().rev().copied().collect();
        let mut reset_functions: Vec<u32> = Vec::new();
        for frame in active_frames {
            if reset_functions.contains(&frame.fn_id) {
                continue;
            }
            reset_functions.push(frame.fn_id);
            let int_start = frame.int_base as usize;
            let int_end = int_start.saturating_add(frame.int_len as usize);
            if let Some(range) = self.locals_int.get_mut(int_start..int_end) {
                range.fill(0);
            }
            let float_start = frame.float_base as usize;
            let float_end = float_start.saturating_add(frame.float_len as usize);
            if let Some(range) = self.locals_float.get_mut(float_start..float_end) {
                range.fill(0.0);
            }
            let str_start = frame.str_base as usize;
            let str_end = str_start.saturating_add(frame.str_len as usize);
            if let Some(range) = self.locals_str.get_mut(str_start..str_end) {
                for s in range {
                    *s = None;
                }
            }
        }

        // 静态私有复位布局可用时：用户 GLOBAL/GLOBALS 是保留全局槽，只清显式标记的静态区间。
        // 旧 FlatImage/未接布局的适配器没有区分 GLOBAL 与 static 的元数据，保持历史镜像语义：
        // 全清后回填 global_*_init，供既有合成镜像与契约测试使用。
        let int_ranges = self.image().global_static_int_reset_slots().to_vec();
        if int_ranges.is_empty() {
            self.globals_int.fill(0);
            let legacy_init = self.image().global_int_init().to_vec();
            for (idx, v) in legacy_init {
                if let Some(slot) = self.globals_int.get_mut(idx as usize) {
                    *slot = v;
                }
            }
        } else {
            let int_defaults = self.image().global_static_int_reset_defaults().to_vec();
            for (base, len) in int_ranges {
                let start = base as usize;
                let end = start.saturating_add(len as usize);
                if let Some(range) = self.globals_int.get_mut(start..end) {
                    range.fill(0);
                }
            }
            for (idx, v) in int_defaults {
                if let Some(slot) = self.globals_int.get_mut(idx as usize) {
                    *slot = v;
                }
            }
        }
        let str_ranges = self.image().global_static_str_reset_slots().to_vec();
        if str_ranges.is_empty() {
            self.globals_str.fill(ErbStr::empty());
            let legacy_init = self.image().global_str_init().to_vec();
            for (idx, s) in legacy_init {
                if let Some(slot) = self.globals_str.get_mut(idx as usize) {
                    *slot = ErbStr::from_str(&s);
                }
            }
        } else {
            let str_defaults = self.image().global_static_str_reset_defaults().to_vec();
            for (base, len) in str_ranges {
                let start = base as usize;
                let end = start.saturating_add(len as usize);
                if let Some(range) = self.globals_str.get_mut(start..end) {
                    for slot in range {
                        *slot = ErbStr::empty();
                    }
                }
            }
            for (idx, s) in str_defaults {
                if let Some(slot) = self.globals_str.get_mut(idx as usize) {
                    *slot = ErbStr::from_str(&s);
                }
            }
        }
        // FLOAT 全局桶只承载用户静态私有浮点，无内置保留槽；回填声明初值。
        let real_init = self.image().global_real_init().to_vec();
        self.globals_real.fill(0.0);
        for (idx, v) in real_init {
            if let Some(slot) = self.globals_real.get_mut(idx as usize) {
                *slot = v;
            }
        }
        self.reset_repeat_count_best_effort();
        // W15-A：RESETDATA 附带的 Console.ResetStyle()（C# `Instraction.Child.cs:1965-1966` →
        // `EmueraConsole.cs:2838-2842` `userStyle = defaultStyle; alignment = LEFT`）。
        // 复位集严格对齐 Kotlin `ConsoleSink.resetStyle`（`ConsoleSink.kt:380-385`）：
        // 前景色 + 字体样式位 + 字体名 + 对齐；**不含**背景色（`EmueraConsole.cs:200`/`:2844-2858`
        // 的 bgColor 独立于 ResetStyle）、文本底（TEXT_BGC）与重绘模式（`ConsoleSink.kt:370-371`）。
        self.console_fore = None;
        self.console_font_style = 0;
        self.console_font = ErbStr::empty();
        self.console_alignment = crate::vm::Alignment::Left;
        // W17-L1：RESETDATA 的 ResetStyle 同步宿主样式快照（CURRENTALIGN/GETCOLOR/...
        // 经 HostStyleState 读取）；back/text_bg/redraw 按 Kotlin resetStyle 口径不复位，
        // sync 仅镜像当前 exec 值，不会把它们误清。
        crate::dispatch::sync_host_style(self);
        // 内建非角色系统数与角色表由 store 的同一复位入口清零（含稀疏覆盖/串池压实）。
        self.sys.store_mut().reset_data();
        // RESULT/COUNT 的保留槽派生镜像回到唯一权威（系统 RESULT=默认、循环 COUNT=0）。
        self.sync_reserved_from_store(false);
        // W28-L2：EM 保存池/会话级复位 seam（默认 None=no-op；session/host 经
        // KernelExec::set_reset_data_hook 注入）。exec 纯内核不持有 EM 保存池
        // （rusera-vm-save / rusera-vm-session，其他 lane 独占），故只在复位完成后回调。
        if let Some(hook) = self.reset_data_hook.as_deref_mut() {
            hook.on_reset_data();
        }
    }
}

/// W28-L2 RESETDATA 的 EM 保存池/会话级复位钩子。
///
/// 语义锚：C# `VariableEvaluator.cs:1727-1744`（`ResetData` 清 EM 保存池 /
/// `SetDefaultValue` 数据系数组 / `DeleteAllCharacters`）与
/// `VariableData.cs:4006-4014`（`RemoveEMSaveData` 清 EM 保存池）。exec 纯内核不持有
/// EM 保存池（在 rusera-vm-save / rusera-vm-session，其他 lane 独占），故在此留干净 seam：
/// session/host 装配时经 [`KernelExec::set_reset_data_hook`] 注入；exec 在内核变量、角色表、
/// 样式复位完成后调用一次。默认 `None` = no-op（headless 不假装清了保存池）。
pub trait ResetDataHook: Send {
    /// RESETDATA 内核复位完成后调用；实现方负责清 EM 保存池等进程/会话级状态。
    fn on_reset_data(&mut self);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::source::{ProgramBuilder, Site, NO_EXPR};
    use crate::vm::{ExecConfig, Frame};

    fn frame(fn_id: u32, int_base: u32, int_len: u32, float_base: u32, float_len: u32) -> Frame {
        Frame {
            fn_id, pc: 0, int_base, int_len,
            str_base: int_base, str_len: int_len,
            arg_int_base: 0, arg_int_len: 0, arg_str_base: 0, arg_str_len: 0,
            ret_dst: 0, ret_str: false, tail_skip: 0, charged_vars: 0, loop_base: 0,
            ref_base: 0, ref_len: 0, float_base, float_len,
            const_int_lo: 0, const_int_hi: 0, const_str_lo: 0, const_str_hi: 0,
        }
    }

    #[test]
    fn resetdata_keeps_user_globals_resets_system_statics_and_inner_frame_only() {
        let mut b = ProgramBuilder::new();
        b.globals(3, 3);
        b.globals_real(2);
        b.push_global_real_init(0, 1.5);
        b.set_global_static_reset_layout(
            vec![(0, 2)], vec![(0, 7)],
            vec![(0, 2)], vec![(0, "default".to_string())],
        );
        b.add_stmt(crate::source::OP_RETURN, Site::Return { expr: NO_EXPR });
        b.add_func(crate::source::FuncMeta {
            name: "MAIN".to_string(), entry: 0, end: 1,
            local_int: 0, local_str: 0, arg_int: 0, arg_str: 0,
            int_required: 0, str_required: 0, int_defaults: vec![], str_defaults: vec![],
        });
        let mut exec = KernelExec::new(b.finish().unwrap(), ExecConfig::default());
        exec.globals_int = vec![99, 88, 77]; // [static a, static b, user GLOBAL]
        exec.globals_str = vec![ErbStr::from_str("old-a"), ErbStr::from_str("old-b"), ErbStr::from_str("keep")];
        exec.globals_real = vec![9.0, 8.0];
        exec.locals_int = vec![11, 12, 21, 31];
        exec.locals_str = vec![Some(ErbStr::from_str("o1")), Some(ErbStr::from_str("o2")), Some(ErbStr::from_str("m")), Some(ErbStr::from_str("i"))];
        exec.locals_float = vec![1.1, 1.2, 2.1, 3.1];
        exec.frames = vec![
            frame(1, 0, 2, 0, 2), // outer recursive invocation of fn 1: keep
            frame(2, 2, 1, 2, 1), // fn 2 innermost: reset
            frame(1, 3, 1, 3, 1), // fn 1 innermost: reset
        ];
        exec.sys.store_mut().write_int("FLAG", &[0], 12345).unwrap();
        exec.repeat_count = 77;

        exec.exec_reset_data();

        assert_eq!(exec.sys.store().read_int("FLAG", &[0]).unwrap(), 0, "builtin system store reset");
        assert_eq!(exec.globals_int, vec![7, 0, 77], "static defaults restored, user GLOBAL kept");
        assert_eq!(exec.globals_str[0].to_string(), "default");
        assert_eq!(exec.globals_str[1].to_string(), "");
        assert_eq!(exec.globals_str[2].to_string(), "keep");
        assert_eq!(exec.globals_real, vec![1.5, 0.0]);
        assert_eq!(exec.locals_int, vec![11, 12, 0, 0], "outer recursion preserved");
        assert_eq!(exec.locals_float, vec![1.1, 1.2, 0.0, 0.0]);
        assert_eq!(exec.locals_str[0].as_ref().unwrap().to_string(), "o1");
        assert!(exec.locals_str[2].as_ref().map_or(true, |s| s.is_empty()));
        assert_eq!(exec.repeat_count, 0);
    }

    #[test]
    fn printdatad_and_k_fail_explicitly_without_output() {
        let mut b = ProgramBuilder::new();
        b.globals(1, 0);
        b.add_stmt(crate::source::OP_RETURN, Site::Return { expr: NO_EXPR });
        b.add_func(crate::source::FuncMeta {
            name: "MAIN".to_string(), entry: 0, end: 1,
            local_int: 0, local_str: 0, arg_int: 0, arg_str: 0,
            int_required: 0, str_required: 0, int_defaults: vec![], str_defaults: vec![],
        });
        let img = b.finish().unwrap();
        for (is_d, is_k) in [(true, false), (false, true)] {
            let mut exec = KernelExec::new(img.clone(), ExecConfig::default());
            let got = exec.exec_print_data(0, None, false, false, is_d, is_k);
            assert!(matches!(got, Err(ErbError::Exec { kind: ExecErrorKind::UnsupportedStatement, .. })));
            assert!(exec.console.is_empty());
        }
    }
}
