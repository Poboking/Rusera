//! CALLSHARP 宿主原生方法桥（按名分派 / 实参转换 / by-ref 回写）。
//!
//! 语义锚：
//! - Kotlin `core-vm/src/jvmMain/kotlin/com/rusera/port/core/sem/StatementExecutor.kt:2825-2935`
//!   （`execCallSharpFlat` / `callSharpRows`：`resolveSharpMethod` 未命中即早退、
//!   `toNativeParam` 实参转换、调用结束后按 `VarRef` 位置 `writeBackNativeArg` 回写）；
//! - C# `MinorShift.Emuera.GameProc.Function/FunctionIdentifier.cs:1212-1234`
//!   （`CALLSHARP`：`PluginMethodParameterBuilder` 按 `IsString` 分 str/int 槽，
//!   `method.Invoke` 后把 by-ref 出参写回 RowArgs 变量）。
//!
//! 本模块只定义契约与值类型；desktop/Android 宿主实现 [`SharpCallPort`] 并经
//! `rusera-vm-host::HostBundle::set_sharp_call_port` 注入。exec 调用点只经
//! `HostBundle::sharp_call_port_mut` 统一取用；无宿主或方法未注册时保持 Kotlin
//! 「resolveSharpMethod 返回 null → 静默跳过」语义（不求值实参、不回写）。

use rusera_vm_types::ErbStr;

/// CALLSHARP 实参/出参值（对齐 C# 插件参数的 int/str 两槽；浮点按 int 槽截断转换）。
#[derive(Clone, Debug, PartialEq)]
pub enum SharpValue {
    /// 整数槽（C# `intValue`；布尔/枚举/浮点均落此槽）。
    Int(i64),
    /// 字符串槽（C# `strValue`）。
    Str(ErbStr),
}

impl SharpValue {
    /// 整数槽取值；字符串槽返回 0（对齐 C# 非字符串参数的 int 转换兜底）。
    pub fn as_int(&self) -> i64 {
        match self {
            SharpValue::Int(v) => *v,
            SharpValue::Str(_) => 0,
        }
    }
}

/// CALLSHARP 调用错误。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SharpCallError {
    /// 方法名未在宿主注册（exec 侧通常先 [`SharpCallPort::has_method`] 判定；
    /// 此变体供端口内部在 `invoke` 时兜底）。
    NotFound(String),
    /// 宿主方法执行失败；消息原样上抛为 ERB 代码错误（CodeEE）。
    Failed(String),
}

impl std::fmt::Display for SharpCallError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SharpCallError::NotFound(n) => write!(f, "CALLSHARP method not found: {n}"),
            SharpCallError::Failed(m) => write!(f, "CALLSHARP host method failed: {m}"),
        }
    }
}

impl std::error::Error for SharpCallError {}

/// CALLSHARP 宿主桥：按方法名分派、实参转换、by-ref 出参原地回写。
///
/// 调用契约（exec 侧保证）：
/// 1. 先 [`SharpCallPort::has_method`]；未注册则整条语句静默跳过（不求值实参、不回写），
///    对齐 Kotlin `resolveSharpMethod` 返回 null 的早退语义；
/// 2. `args` 按位置对齐调用实参表，省略槽由 exec 补 `SharpValue::Int(0)`；
/// 3. 方法可原地修改 `args[i]` 作为 by-ref 出参；exec 在 `invoke` 返回后，仅对
///    原本是变量引用的实参位置把值写回调用者变量槽（对齐 Kotlin `writeBackNativeArg`）。
pub trait SharpCallPort: Send {
    /// 方法是否已注册（未命中时 exec 静默跳过整条 CALLSHARP 语句）。
    fn has_method(&self, name: &str) -> bool;

    /// 调用方法；`args` 原地承载入参/出参。未命中返回 [`SharpCallError::NotFound`]。
    fn invoke(&mut self, name: &str, args: &mut [SharpValue]) -> Result<(), SharpCallError>;
}
