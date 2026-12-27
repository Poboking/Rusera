//! W27-L1 语句槽 dispatch 台账：Flow / 异常 / 调用族。
//!
//! 本文件只放本 lane 新增的 exec 侧 handler；族内已由既有槽覆盖的语句
//! （BEGIN/FORCE_BEGIN/AWAIT/GOTO/CALL/IF/ELSEIF/SIF/RETURN/SELECTCASE/
//! CALLEVENT/CALLF/TRYCALLF）在 `D:/work/w27-ledger-l1.tsv` 登记，不在此重复造轮子。
//!
//! 语义锚（一行一锚）：
//! - RETURNF：C# `FunctionIdentifier.cs:3444-3485`（ReturnF 求浮点项后 `state.Return`）；
//!   Kotlin `StatementExecutor.kt:4195-4208`（RETURNF 经 `_RETF`/Return 通道回调用者）。
//! - RETURNFORM：C# `FunctionIdentifier.cs:3213-3240`（FORM 求值成串后按逗号切整数表，
//!   `SetResultX(list)` 后 `state.Return(RESULT)`）。
//! - CALLSHARP：C# `FunctionIdentifier.cs:1169-1235`（PluginManager 宿主原生方法桥）；
//!   Kotlin `StatementExecutor.kt:2825-2938`（execCallSharp），`resolveSharpMethod` 未命中即
//!   静默跳过（`StatementExecutor.kt:2897-2898`）。
#![forbid(unsafe_code)]

use rusera_vm_types::{ErbError, ErbReal, ExecErrorKind, Value};
use rusera_vm_ports::sharp_call::SharpValue;

use crate::dispatch::Action;
use crate::source::{FlatStmtSource, Site, StmtIdx, VarRef, NO_EXPR};
use crate::vm::KernelExec;

/// RETURNF（canonical 45）：求数值返回值并经 [`Action::Return`] 交 `do_return`。
///
/// 与普通 RETURN 的差别仅在返回值类型：RETURNF 必须是浮点（整数入参按 C# 浮点项提升）。
/// W28-L2 `_RETF` 通道（Kotlin `code/Vm.kt:2449-2482`、`StatementExecutor.kt:4195-4208`；
/// C# `FunctionIdentifier.cs:3444-3485`）：`do_return` 把 `Real` 写入 VM 级
/// `float_result` 寄存器——嵌套语句调用时调用方经该寄存器消费浮点结果（帧槽无浮点列，
/// 非 STR 返回位的 int 槽按 `leaveFrame(0L)` 写 0）；顶层经
/// [`KernelExec::float_result`] / `take_float_result` 取走。
pub(crate) fn h_returnf<S: FlatStmtSource>(
    e: &mut KernelExec<S>,
    pc: StmtIdx,
) -> Result<Action, ErbError> {
    match e.image().site(pc) {
        Site::Return { expr } => {
            if expr == NO_EXPR {
                return Ok(Action::Return { value: None });
            }
            let v = e.eval_value(expr)?;
            let f = match v {
                Value::Real(f) => f,
                Value::Int(i) => ErbReal(i as f64),
                Value::Str(_) => {
                    return Err(e.exec_error(
                        ExecErrorKind::InvalidOperand,
                        "RETURNF requires a numeric value",
                    ));
                }
            };
            Ok(Action::Return {
                value: Some(Value::Real(f)),
            })
        }
        _ => Err(e.exec_error(ExecErrorKind::SiteMismatch, "returnf site mismatch")),
    }
}

/// RETURNFORM（canonical 46）：FORM 展开后逐段用运行期表达式求值，整表写 RESULT 再返回首项。
struct KernelIntEval<'a, S: FlatStmtSource>(&'a mut KernelExec<S>);

impl<S: FlatStmtSource> crate::runtime_int_list::RuntimeIntExprEvaluator
    for KernelIntEval<'_, S>
{
    fn eval_int_expr(
        &mut self,
        segment: &str,
    ) -> Result<i64, crate::runtime_int_list::RuntimeIntEvalError> {
        use crate::runtime_int_list::RuntimeIntEvalError;
        let value = self.0.eval_runtime_expr(segment).map_err(|e| {
            RuntimeIntEvalError::new(segment, format!("{e:?}"))
        })?;
        crate::expr::value_to_i64(&value)
            .ok_or_else(|| RuntimeIntEvalError::new(segment, "表达式结果不是数值"))
    }
}

pub(crate) fn h_returnform<S: FlatStmtSource>(
    e: &mut KernelExec<S>,
    pc: StmtIdx,
) -> Result<Action, ErbError> {
    match e.image().site(pc) {
        Site::Return { expr } => {
            if expr == NO_EXPR {
                return Ok(Action::Return { value: Some(Value::Int(0)) });
            }
            let text = match e.eval_value(expr)? {
                Value::Int(i) => return Ok(Action::Return { value: Some(Value::Int(i)) }),
                Value::Real(f) => return Ok(Action::Return { value: Some(Value::Int(rusera_vm_types::double_to_long(f.0))) }),
                Value::Str(s) => s,
            };
            let values = {
                let mut eval = KernelIntEval(e);
                crate::runtime_int_list::parse_runtime_int_list_with(
                    &String::from_utf16_lossy(text.units()),
                    &mut eval,
                )
            }.map_err(|err| e.code_error(&format!("RETURNFORM: {}", err.message())))?;
            for (i, value) in values.iter().enumerate() {
                e.write_int_var(VarRef::GlobalInt(i as u32), *value)?;
            }
            let first = values.first().copied().unwrap_or(0);
            Ok(Action::Return {
                value: Some(Value::Int(first)),
            })
        }
        _ => Err(e.exec_error(
            ExecErrorKind::SiteMismatch,
            "returnform site mismatch",
        )),
    }
}

/// CALLSHARP（canonical 135）：宿主 `#SHARP` 原生方法调用槽。
///
/// 复用 [`Site::CallByName`] 站点承载方法名表达式与 `call_arg_specs` 实参表。
/// W28-L2 经 [`rusera_vm_ports::sharp_call::SharpCallPort`] 统一派发（Kotlin
/// `StatementExecutor.kt:2825-2935` `callSharpRows`；C# `FunctionIdentifier.cs:1212-1234`）：
/// 1. 方法名求值；无宿主端口或 `has_method` 未命中 → Kotlin `resolveSharpMethod` 返回
///    null 的静默跳过（不求值实参、不回写，`StatementExecutor.kt:2896-2898`）；
/// 2. 按位置求值实参（省略槽补 `Int(0)`，对齐 C# `ConvertTerm(null)` 补 0 且跳过回写）；
/// 3. `port.invoke` 原地执行，by-ref 出参写回仅对原本是变量引用的实参位置
///    （Kotlin `writeBackNativeArg`，`StatementExecutor.kt:2931-2934`）。
///
/// 返回实际执行的动作与**唯一一次求值**得到的方法名，供外层观察端口/场景闸门复用，
/// 禁止调用方为观察而再次求值方法名表达式。
pub(crate) struct CallSharpOutcome {
    pub action: Action,
    pub name: String,
}

pub(crate) fn h_callsharp<S: FlatStmtSource>(
    e: &mut KernelExec<S>,
    pc: StmtIdx,
) -> Result<CallSharpOutcome, ErbError> {
    let Site::CallByName {
        name,
        spec_start,
        spec_len,
        ..
    } = e.image().site(pc)
    else {
        return Err(e.exec_error(
            ExecErrorKind::SiteMismatch,
            "callsharp site mismatch",
        ));
    };

    // 方法名表达式求值（Kotlin resolveSharpMethod 先取 funcNameTerm 的字符串值）。
    let name = match e.eval_value(name)? {
        Value::Str(s) => s.to_string(),
        Value::Int(v) => v.to_string(),
        Value::Real(f) => f.0.to_string(),
    };

    // 无宿主端口或方法未注册 → 静默跳过（不求值实参、不回写）。
    let method_present = e
        .host()
        .and_then(|h| h.sharp_call_port())
        .map_or(false, |p| p.has_method(&name));
    if !method_present {
        return Ok(CallSharpOutcome {
            action: Action::Next,
            name,
        });
    }

    // 按位置求值实参；targets 记录每个实参是否为可写变量引用（by-ref 回写身份）。
    let mut args: Vec<SharpValue> = Vec::with_capacity(spec_len as usize);
    let mut targets: Vec<Option<VarRef>> = Vec::with_capacity(spec_len as usize);
    for i in 0..spec_len {
        let spec = e.image().call_arg_spec(spec_start + u32::from(i));
        if !spec.present {
            // 省略槽：C# 原版 ConvertTerm(null) 会 NRE，移植侧补 int 0 且无变量身份。
            args.push(SharpValue::Int(0));
            targets.push(None);
            continue;
        }
        let value = e.eval_value(spec.expr)?;
        let target = e.ref_var_from_expr(spec.expr);
        args.push(match value {
            Value::Int(v) => SharpValue::Int(v),
            Value::Str(s) => SharpValue::Str(s),
            // C# 插件参数仅 int/str 两槽；浮点按 int 槽截断（FunctionIdentifier.cs:1216）。
            Value::Real(f) => SharpValue::Int(rusera_vm_types::double_to_long(f.0.trunc())),
        });
        targets.push(target);
    }

    // 经统一宿主接口调用；host 借用在 invoke 返回后立即释放，再做变量回写。
    let invoke_result = {
        let Some(host) = e.host_mut() else {
            return Ok(CallSharpOutcome {
                action: Action::Next,
                name,
            });
        };
        let Some(port) = host.sharp_call_port_mut() else {
            return Ok(CallSharpOutcome {
                action: Action::Next,
                name,
            });
        };
        port.invoke(&name, &mut args)
    };
    if let Err(err) = invoke_result {
        return Err(e.code_error(&format!("CALLSHARP {name}: {err}")));
    }

    // by-ref 出参回写：仅原本是变量引用的实参位置（Kotlin writeBackNativeArg）。
    for (i, target) in targets.iter().enumerate() {
        let Some(var) = target else { continue };
        match &args[i] {
            SharpValue::Int(v) => e.write_int_var(var.clone(), *v)?,
            SharpValue::Str(s) => e.write_str_var(var.clone(), s.clone())?,
        }
    }
    Ok(CallSharpOutcome {
        action: Action::Next,
        name,
    })
}
