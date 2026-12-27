//! [W21-L5] L5 Vars：exec 侧未绑定 REF 故障与静态私有 FLOAT 全局槽辅助。
//!
//! 语义锚（蛇版 4.981，与 1.824 同形）：
//! - `reference/emuera-skia-4.981/Emuera/Runtime/Script/Statements/Variable/VariableToken.cs:3635-3656`
//!   `ReferenceStrScalarToken.GetStrValue/SetValue`：`array == null`（且非 `_elementRef`/`_isNullRef`）
//!   时 `throw new CodeEE(string.Format(trerror.EmptyRefVar.Text, varName))`；INT/FLOAT 版同形
//!   （`:3501-3502`、`:3580-3581`）。
//! - `ReferenceToken.cs:91-114` `ScopeIn()` 进入函数时把 `array` 置空（保存旧值到 arrayList），
//!   故函数体内无实参、无 `REF X = Y` 绑定的 `#DIM REF`/`#DIMS REF` 在首次读写时即空引用故障。
//! - formal REF 形参（W19 `ref_aliases`）在调用期经 `bind_ref_param` 绑定到实参变量，
//!   不走本故障路径。

use rusera_vm_types::ErbError;

use crate::source::FlatStmtSource;
use crate::vm::KernelExec;

/// [W22-L5] 未绑定函数体 REF 故障文案（对齐 C# `trerror.EmptyRefVar`）。
///
/// 内核无本地化配置，固定输出简体中文一档（C# `VariableToken.cs:3636` 读 / `:3652` 写，
/// `string.Format(trerror.EmptyRefVar.Text, varName)`）：`引用类型变量"{0}"缺少引用对象`；
/// 不再把中/日两语拼进同一条消息。`fn_name` 是引擎诊断上下文（当前函数名）；`var_name`
/// 缺省时退化为通用占位，但始终保留 `EmptyRefVar` 标记以便断言与日志检索。
pub fn format_empty_ref_message(fn_name: Option<&str>, var_name: Option<&str>) -> String {
    let mut msg = match var_name {
        Some(n) if !n.is_empty() => {
            format!("引用类型变量\"{n}\"缺少引用对象（EmptyRefVar）")
        }
        _ => "引用类型变量未绑定（EmptyRefVar）".to_string(),
    };
    if let Some(f) = fn_name.filter(|f| !f.is_empty()) {
        msg.push_str(&format!(" [函数 {f}]"));
    }
    msg
}

impl<S: FlatStmtSource> KernelExec<S> {
    /// [W21-L5]/[W22-L5] 未绑定函数体 REF 的读写故障（对应 C# `EmptyRefVar`）。
    ///
    /// 函数名取自当前栈帧（`Frame.fn_id` → `FuncMeta.name`）；变量名经
    /// [`FlatStmtSource::w21_l5_unbound_ref_name`] 钩子由镜像回填，缺省时文案退化为通用占位
    /// （fail-closed 不变）。
    pub(crate) fn unbound_ref_error(&self) -> ErbError {
        let (fn_name, var_name) = match self.frames.last() {
            Some(f) => {
                let fn_name = self.image().func(f.fn_id).name.clone();
                let var_name = self.image().w21_l5_unbound_ref_name(f.fn_id, f.pc);
                (Some(fn_name), var_name)
            }
            None => (None, None),
        };
        let msg = format_empty_ref_message(fn_name.as_deref(), var_name.as_deref());
        // C# `VariableToken.cs:3635-3656`：未绑定 REF 的读写是脚本级 CodeEE，
        // 走 `code_error` 而不是 Exec/InvalidOperand 通道。
        self.code_error(&msg)
    }
}

/// 兼容旧公开名（保留一版）；新调用统一用 [`format_empty_ref_message`]。
pub fn w21_l5_format_empty_ref_message(fn_name: Option<&str>, var_name: Option<&str>) -> String {
    format_empty_ref_message(fn_name, var_name)
}
