//! W28-L2：MacroTable 符号查询（Kotlin `core/fn/SymbolQueryMethods.kt`）。
//!
//! - `ENUMFUNCBEGINSWITH/ENDSWITH/WITH`：用户函数名枚举，复用 variable.rs 的
//!   `EnumKind::Function` + 源表顺序过滤（`SymbolQueryMethods.kt:119-127,282-324`）。
//! - `EXISTFUNCTION`：位码 Plain=1 / IntMethod=2 / StringMethod=3 / 缺失=0
//!   （`SymbolQueryMethods.kt:65-69,173-177`）。
//! - `EXISTMETH`：IntMethod=1 / StringMethod=2 / 其余=0（`:74-84`）。
//! - `GETMETH`/`GETMETHS`：需用户函数调用通道（Kotlin host.invokeUserFunction），
//!   host 禁改，本 lane 诚实 Unsupported（见最终交付清单）。
//! - `GETDOINGFUNCTION` 已由 Debug 域落地（debug.rs；stateful.rs:1103 测试），不重复迁移。

use rusera_vm_types::{ErbError, Value};

use rusera_vm_ports::variable_store::{EnumAction, EnumKind, UserFuncKind};
use crate::stateful::{
    as_str, invoke_enum_names_ref, missing_port, raw_code_err, required, unsupported,
    StatefulContext,
};

/// MacroTable 域放行名（与 inventory Owner::MacroTable 7 行一致）。
pub const DISPATCHED_NAMES: &[&str] = &[
    "ENUMFUNCBEGINSWITH",
    "ENUMFUNCENDSWITH",
    "ENUMFUNCWITH",
    "EXISTFUNCTION",
    "EXISTMETH",
    "GETMETH",
    "GETMETHS",
];

pub(crate) fn invoke(
    name: &str,
    args: &[Option<Value>],
    ctx: &mut StatefulContext<'_>,
) -> Result<Value, ErbError> {
    match name {
        "ENUMFUNCBEGINSWITH" => enum_func(ctx, EnumAction::BeginsWith, args),
        "ENUMFUNCENDSWITH" => enum_func(ctx, EnumAction::EndsWith, args),
        "ENUMFUNCWITH" => enum_func(ctx, EnumAction::With, args),
        "EXISTFUNCTION" => exist_function(args, ctx),
        "EXISTMETH" => exist_meth(args, ctx),
        "GETMETH" | "GETMETHS" => Err(unsupported(
            name,
            "用户函数调用通道 invokeUserFunction 未接线（host 禁改；需 exec/host 侧调用通道与惰性默认值求值）",
        )),
        other => Err(raw_code_err(format!("unexpected macro_table builtin {other}"))),
    }
}

/// ENUMFUNC*：前缀/后缀/包含过滤用户函数名，命中写 RESULTS（Kotlin :119-127）。
fn enum_func(
    ctx: &mut StatefulContext<'_>,
    action: EnumAction,
    args: &[Option<Value>],
) -> Result<Value, ErbError> {
    let prefix = as_str(required(args, 0, "ENUMFUNC")?)?.to_string();
    let n = invoke_enum_names_ref(ctx, EnumKind::Function, action, &prefix, "RESULTS")?;
    Ok(Value::Int(n))
}

/// EXISTFUNCTION(name)：缺失 0 / 普通函数 1 / #FUNCTION 2 / #FUNCTIONS 3。
fn exist_function(
    args: &[Option<Value>],
    ctx: &mut StatefulContext<'_>,
) -> Result<Value, ErbError> {
    let name = as_str(required(args, 0, "EXISTFUNCTION")?)?.to_string();
    let Some(port) = ctx.hosts.variable_store() else {
        return Err(missing_port("EXISTFUNCTION", "VariableStorePort"));
    };
    let bits = match port.user_function_kind(&name)? {
        None => 0,
        Some(UserFuncKind::Plain) => 1,
        Some(UserFuncKind::IntMethod) => 2,
        Some(UserFuncKind::StringMethod) => 3,
    };
    Ok(Value::Int(bits))
}

/// EXISTMETH(name)：#FUNCTION 1 / #FUNCTIONS 2 / 其余（含普通函数、缺失）0。
fn exist_meth(args: &[Option<Value>], ctx: &mut StatefulContext<'_>) -> Result<Value, ErbError> {
    let name = as_str(required(args, 0, "EXISTMETH")?)?.to_string();
    let Some(port) = ctx.hosts.variable_store() else {
        return Err(missing_port("EXISTMETH", "VariableStorePort"));
    };
    let bits = match port.user_function_kind(&name)? {
        Some(UserFuncKind::IntMethod) => 1,
        Some(UserFuncKind::StringMethod) => 2,
        _ => 0,
    };
    Ok(Value::Int(bits))
}
