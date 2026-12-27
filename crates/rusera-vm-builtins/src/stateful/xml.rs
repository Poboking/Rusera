//! W28-L4：XML_* 18 个内建（Kotlin `core/fn/XmlMethods.kt`）。
//!
//! 全部 18 个方法委托 `rusera-vm-sql::xpath_methods::XmlMethodCore`（l5 已合入的纯求值核：
//! 池生命周期、XML_GET 命中导出、SET/ADDNODE/REMOVENODE/REPLACE/ADDATTRIBUTE 写族与
//! outerXml 序列化）。本层只做：
//! 1. `&[Option<Value>]` ↔ `XmlArg` 映射；
//! 2. `XmlMethodResult.matched` → 字符串数组目标写回（exec ref 通道注入 `xml_string_target`，
//!    或值参通道第 3 参整数非 0 → `RESULTS`，Kotlin `xmlWriteGetResult`，XmlMethods.kt:320-340）；
//! 3. `XmlMethodResult.inline_outer` → 首参字符串 VarRef 写回（exec ref 通道注入
//!    `xml_inline_target`，Kotlin `xmlWriteBack`，XmlMethods.kt:292-299）。
//!
//! 语义锚：XmlMethods.kt:113-150（注册）、:161-179（键/文本）、:209-227（首参来源）、
//! :305-352（XML_GET/结果写/style）、:358-457（XML_SET）、:463-568（ADDNODE/ATTRIBUTE）、
//! :590-631（REMOVENODE/ATTRIBUTE）、:637-708（REPLACE）。

use rusera_vm_sql::xpath_methods::{XmlArg, XmlValue};
use rusera_vm_types::{ErbError, ErbStr, Value};

use crate::stateful::{missing_port, raw_code_err, StatefulContext};

/// XML 域放行名（与 inventory Owner::Xml 18 行一致；`is_implemented` 同源）。
pub const DISPATCHED_NAMES: &[&str] = &[
    "XML_DOCUMENT",
    "XML_EXIST",
    "XML_RELEASE",
    "XML_TOSTR",
    "XML_GET",
    "XML_GET_BYNAME",
    "XML_SET",
    "XML_SET_BYNAME",
    "XML_ADDNODE",
    "XML_ADDNODE_BYNAME",
    "XML_ADDATTRIBUTE",
    "XML_ADDATTRIBUTE_BYNAME",
    "XML_REMOVENODE",
    "XML_REMOVENODE_BYNAME",
    "XML_REMOVEATTRIBUTE",
    "XML_REMOVEATTRIBUTE_BYNAME",
    "XML_REPLACE",
    "XML_REPLACE_BYNAME",
];

pub(crate) fn invoke(
    name: &str,
    args: &[Option<Value>],
    ctx: &mut StatefulContext<'_>,
) -> Result<Value, ErbError> {
    // XmlMethodCore::invoke 的参数契约是 &[XmlArg]（Int(i64)/Str(String)/Omitted），
    // 与 &[Option<Value>] 类型不同，且 Real 需要格式化为十进制 String；因此必须构造
    // 这一份拥有所有权的映射 Vec，无法零拷贝借用原实参切片。
    let xml_args: Vec<XmlArg> = args
        .iter()
        .map(|a| match a {
            Some(Value::Int(i)) => XmlArg::Int(*i),
            Some(Value::Str(s)) => XmlArg::Str(s.to_string()),
            // 浮点首参按十进制文本（Kotlin xmlStr 仅 Int/Str；Real 为保守窄化）。
            Some(Value::Real(r)) => XmlArg::Str(format!("{}", r.0)),
            // 省略槽：保留为 Omitted，求值核按 Kotlin getOrNull(i) 区分缺席与空字符串。
            None => XmlArg::Omitted,
        })
        .collect();

    let result = ctx
        .state
        .xml_core
        .invoke(name, &xml_args)
        .map_err(|e| raw_code_err(e.0))?;

    // XML_GET 命中节点文本写回（Kotlin xmlWriteGetResult :320-340）。
    if name == "XML_GET" || name == "XML_GET_BYNAME" {
        if let Some(target) = ctx.xml_string_target.take() {
            write_matched(ctx, &target, &result.matched)?;
        } else if let Some(Value::Int(flag)) = args.get(2).and_then(|v| v.as_ref()) {
            if *flag != 0 {
                write_matched(ctx, "RESULTS", &result.matched)?;
            }
        }
    }

    // inline 文档写族：改后 outerXml 写回首参字符串变量（Kotlin xmlWriteBack :292-299）。
    // 下标由 exec ref 通道在运行期从 VarRef 动态下标求值得到（角色串 [role, elem] 两维）。
    if let Some(outer) = result.inline_outer {
        if let Some(target) = ctx.xml_inline_target.take() {
            let port = ctx
                .hosts
                .variable_store()
                .ok_or_else(|| missing_port(name, "VariableStorePort"))?;
            port.write_str_var_at(&target.name, &target.indices, &ErbStr::from_str(&outer))?;
        }
    }

    Ok(match result.value {
        XmlValue::Int(i) => Value::Int(i),
        XmlValue::Str(s) => Value::Str(ErbStr::from_str(&s)),
    })
}

/// 把 `matched` 按 `min(命中数, 目标数组长度)` 写入字符串一维数组（Kotlin :326-329）。
/// 缺端口/读长度/写回任何错误都上抛：请求写回却被静默跳过等于假成功。
fn write_matched(
    ctx: &mut StatefulContext<'_>,
    target: &str,
    matched: &[String],
) -> Result<(), ErbError> {
    let port = ctx
        .hosts
        .variable_store()
        .ok_or_else(|| missing_port("XML_GET", "VariableStorePort"))?;
    let cap = port.array_len(target)?.max(0) as usize;
    let n = matched.len().min(cap);
    for (i, text) in matched.iter().take(n).enumerate() {
        port.write_str_var(target, i as i64, &ErbStr::from_str(text))?;
    }
    Ok(())
}
