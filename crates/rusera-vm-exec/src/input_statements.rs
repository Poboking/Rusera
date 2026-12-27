//! W27-L4：Input 族 + WAIT / INITRAND / INPUTMOUSEKEY 补齐（语句槽 dispatch 台账）。
//!
//! 语义锚（注释一行一锚）：
//! - INPUTANY 整数/字符串互斥写回：Kotlin `core-vm/.../sem/StatementExecutor.kt:781-792`
//!   （`InputType.INT` + `ANY_VALUE`：`writesInt` → RESULT:0，否则 RESULTS:0）。
//! - INPUTMOUSEKEY 超时整组：C# `EmueraConsole.cs:1044-1048`（`RESULT[0]=4`，1..5 清零）、
//!   `Process.cs:393-401`；Kotlin `StatementExecutor.kt:805-810`。
//! - INPUTMOUSEKEY 的 CBG 按钮点击整组：C# `Process.cs:306-315`、
//!   `EmueraConsole.cs:1341-1342,1368-1378`；Kotlin `QueueInputSink.kt:1216-1221,1754-1768`
//!   （`RESULT:0..5=(1,mouseButtonBits,clientX,clientYFromTop-clientHeightPx,colorValue,0)`）。
//! - INITRAND = `SetRand(RANDDATA)` 状态装载（非 reseed(0)）：C# `VariableEvaluator.cs:222-225`
//!   （`InitRanddata() => rand.SetRand(RANDDATA)`）、`FunctionIdentifier.cs:1757-1776`；
//!   Kotlin `StatementExecutor.kt:559-568`（`rng.loadState(RANDDATA)`）。

use crate::error::CallError;
use crate::source::{FlatStmtSource, VarRef};
use crate::vm::{Awaiting, ExtendedYield, KernelExec};
use crate::wait::WaitSpec;
use rusera_vm_rng::RANDDATA_LEN;
use rusera_vm_types::{ErbError, ErbStr};

impl<S: FlatStmtSource> KernelExec<S> {
    /// 写 INPUTMOUSEKEY 的 `RESULT:0..5` 整组（超时零组与 CBG 点击共用唯一写入路径）。
    ///
    /// 同时写系统 `RESULT` 仓储与 FlatImage 保留全局槽 `GlobalInt(i)`，与
    /// [`KernelExec::write_text_result`] 的双写口径一致（真实 erbc 经 runtime 把 RESULT:i
    /// 解析为 `VarRef::SysInt`；最小 FlatImage 测试走 GlobalInt 镜像）。
    fn write_mousekey_result_group(&mut self, values: [i64; 6]) -> Result<(), CallError> {
        for (i, value) in values.into_iter().enumerate() {
            let slot = i as u32;
            self.write_result_slot(slot, value)
                .map_err(CallError::Erb)?;
            // 无 named RESULT 声明的最小 FlatImage 把 GlobalInt(0..6) 当 RESULT:0..5 的
            // legacy 别名；真实 erbc 由 write_result_slot 按 result_slots 镜像，不重复写。
            if self.image().getvar_result_slots() == 0 {
                if let Some(global) = self.globals_int.get_mut(i) {
                    *global = value;
                }
            }
        }
        Ok(())
    }

    /// INPUTMOUSEKEY 超时：`RESULT:0..5 = 4,0,0,0,0,0`（C# `EmueraConsole.cs:1044-1048`）。
    pub(crate) fn mousekey_timeout_group(&mut self) -> Result<(), CallError> {
        self.write_mousekey_result_group([4, 0, 0, 0, 0, 0])
    }

    /// CBG 按钮点击整组回写：`RESULT:0..5 = (1, mouseButtonBits, clientX,
    /// clientYFromTop-clientHeightPx, colorValue, 0)` 后续跑。
    ///
    /// 语义权威：
    /// - Kotlin `QueueInputSink.kt:1216-1221,1754-1768`：左键缺省位 `0x100000`，颜色值落
    ///   `RESULT:4`，Y 以底左为原点（客户区顶左 Y 减客户区高度）；
    /// - C# `Process.cs:306-315` 的 `InputResult5` 六元组，
    ///   `EmueraConsole.cs:1341-1342,1368-1378` 的按钮/坐标/取色值来源。
    ///
    /// 仅在 `Awaiting::Input` 且当前为 `WaitSpec::WaitKey | TimedWaitKey`（`INPUTMOUSEKEY`）
    /// 时消费；其它等待不写任何 `RESULT` 槽。限时等待在超时前由本入口消费，超时后仍由
    /// [`Self::mousekey_timeout_group`] 写 `(4,0,0,0,0,0)`。
    pub fn resume_cbg_button(
        &mut self,
        color_value: i64,
        client_x: i32,
        client_y_from_top: i32,
        client_height_px: u32,
        mouse_button_bits: i64,
        max_instructions: u64,
    ) -> Result<ExtendedYield, CallError> {
        if self.awaiting != Some(Awaiting::Input) {
            return Err(CallError::Erb(self.exec_error(
                rusera_vm_types::ExecErrorKind::InvalidOperand,
                "resume_cbg_button without input wait",
            )));
        }
        if !matches!(
            self.wait_spec,
            Some(WaitSpec::WaitKey | WaitSpec::TimedWaitKey { .. })
        ) {
            return Err(CallError::Erb(self.exec_error(
                rusera_vm_types::ExecErrorKind::InvalidOperand,
                "resume_cbg_button without primitive mousekey wait",
            )));
        }
        // 顶左坐标 → Emuera/C# 底左原点负 Y；先提升到 i64，避免极端高度 u32 转 i32 溢出。
        let client_y = i64::from(client_y_from_top) - i64::from(client_height_px);
        self.write_mousekey_result_group([
            1,
            mouse_button_bits,
            i64::from(client_x),
            client_y,
            color_value,
            0,
        ])?;
        self.awaiting = None;
        self.wait_spec = None;
        self.input_any_value = false;
        self.run_ext(max_instructions)
    }

    /// 原语等值输入提交（CBG 按钮值 / 原语鼠标取色单值回调）：写 `RESULT:0` 后续跑。
    ///
    /// C# 锚：`EmueraConsole.cs:1348-1351` `InputMouseKey` 汇交输入结果续跑；单值入口对齐
    /// 壳层 `submitCbgButtonValue` / `submitMappedColor` 的整数结果契约（`write_int_result`
    /// 双写系统 `RESULT` 与 `GlobalInt(0)` 镜像）。
    pub fn resume_primitive_int(
        &mut self,
        value: i64,
        max_instructions: u64,
    ) -> Result<ExtendedYield, CallError> {
        if self.awaiting != Some(Awaiting::Input) {
            return Err(CallError::Erb(self.exec_error(
                rusera_vm_types::ExecErrorKind::InvalidOperand,
                "resume_primitive_int without input wait",
            )));
        }
        self.write_int_result(value)?;
        self.awaiting = None;
        self.wait_spec = None;
        self.input_any_value = false;
        self.run_ext(max_instructions)
    }

    /// INPUTANY 提交值写回（Kotlin `StatementExecutor.kt:781-792`）：
    /// 去空白后能解析为 i64 → `RESULT:0`；否则按字符串写 `RESULTS:0`，二者互斥。
    pub(crate) fn commit_any_value(&mut self, units: &[u16]) -> Result<(), CallError> {
        let text = String::from_utf16(units).unwrap_or_default();
        match text.trim().parse::<i64>() {
            Ok(value) => {
                self.write_int_result(value)?;
            }
            Err(_) => {
                let value = ErbStr::from_units(units);
                if let Some(id) = self.sys.resolve("RESULTS") {
                    self.sys
                        .write_str(id, &[0], value.clone())
                        .map_err(CallError::Erb)?;
                }
                self.write_str_var(VarRef::GlobalStr(0), value)
                    .map_err(CallError::Erb)?;
            }
        }
        Ok(())
    }

    /// INITRAND：从系统数组 `RANDDATA[0..624]` 装载 SFMT 状态（C# `VariableEvaluator.cs:222-225`）。
    ///
    /// `RANDDATA` 缺失（最小 FlatImage 无系统仓储）时按全零状态装载，等价于空 RANDDATA
    /// 的确定性初态；真实 erbc 会话的系统 store 恒有该 625 槽定义。
    pub(crate) fn init_rand(&mut self) -> Result<(), ErbError> {
        let mut words = [0u64; RANDDATA_LEN];
        if let Some(id) = self.sys.resolve("RANDDATA") {
            for i in 0..RANDDATA_LEN {
                let v = self.sys.read_int(id, &[i as i64])?;
                // C# RANDDATA 为 int[625]（[0..623] 状态字、[624] idx）；位模式原样转 u64，
                // load_state_words 内部对状态字取低 32 位、idx 按 i32 还原。
                words[i] = v as u64;
            }
        }
        self.load_rng_state_words(&words);
        Ok(())
    }
}
