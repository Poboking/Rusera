//! 配置读取内建（`GETCONFIG` / `GETCONFIGS`）。
//!
//! C# 锚：
//! - `Creator.Method.cs:6800-6851` `GetConfigMethod`：
//!   - 空键 → `CodeEE Lang.Error.ArgIsEmptyString(Name, 1)`；
//!   - `ConfigData.GetConfigValueInERB` 返回 null → `CodeEE Lang.Error.InvalidConfigName(str)`
//!     （`Emuera/Runtime/Config/ConfigData.cs:500+`，文案 `配置名"{0}"非法`）；
//!   - 类型不符 → `CodeEE Lang.Error.InvalidType(Name, "GETCONFIGS"/"GETCONFIG")`；
//!   - 命中：整数型返回 SingleLongTerm 值，字符串型返回字符串值（颜色按 RGB 数值）。

use crate::stateful::{
    int_value, lang_error, missing_port, raw_code_err, req_int, req_str, str_value,
    StatefulContext,
};
use rusera_vm_ports::host_state::{ConfigPort, ConfigTerm};
use rusera_vm_types::{ErbError, ErbStr, Value};

/// C# `ConfigData.cs:159` 工厂默认货币标签（`ConfigItem<string>(MoneyLabel, "$")`）。
const DEFAULT_MONEY_LABEL: &str = "$";
/// C# `ConfigData.cs:160` 工厂默认标签位置（`ConfigItem<bool>(MoneyFirst, t: true)`）。
const DEFAULT_MONEY_FIRST: bool = true;

/// 解析货币标签与位置（C# `ConfigData.cs:159-160` 出厂默认 `"$"` 前缀、`MoneyFirst=true`）。
///
/// 供 MONEYSTR 内建（[`invoke_moneystr`]）与 PRINT_SHOPITEM 语句（exec `display`）
/// 共用同一配置口径，避免在调用方散落副本（铁律 11）。端口未注入或键缺失时回退出厂默认；
/// `MONEYLABEL` 接受字符串/整数，`MONEYFIRST` 接受 0/非 0 整数或 `1/true/yes` 字符串。
pub fn resolve_money_config<P: ConfigPort + ?Sized>(mut port: Option<&mut P>) -> (ErbStr, bool) {
    let label = match port.as_deref_mut() {
        Some(p) => match p.config_term(&ErbStr::from_str("MONEYLABEL")) {
            Some(ConfigTerm::Str(s)) => s,
            Some(ConfigTerm::Int(n)) => ErbStr::from_str(&n.to_string()),
            None => ErbStr::from_str(DEFAULT_MONEY_LABEL),
        },
        None => ErbStr::from_str(DEFAULT_MONEY_LABEL),
    };
    let money_first = match port.as_deref_mut() {
        Some(p) => match p.config_term(&ErbStr::from_str("MONEYFIRST")) {
            Some(ConfigTerm::Int(n)) => n != 0,
            Some(ConfigTerm::Str(s)) => matches!(
                s.to_string().trim().to_ascii_lowercase().as_str(),
                "1" | "true" | "yes"
            ),
            None => DEFAULT_MONEY_FIRST,
        },
        None => DEFAULT_MONEY_FIRST,
    };
    (label, money_first)
}

/// C# `ConfigData.cs:164` 出厂 BAR 实部字符（`ConfigSpec.kt:238` `BarChar1='*'`）。
const DEFAULT_BAR_CHAR1: char = '*';
/// C# `ConfigData.cs:165` 出厂 BAR 空部字符（`ConfigSpec.kt:239` `BarChar2='.'`）。
const DEFAULT_BAR_CHAR2: char = '.';

/// 解析 BAR/BARL 实部与空部字符（Kotlin `StatementExecutor.kt:5557-5559` 由 `ctx.config`
/// 喂入 `createBar`，C# `ExpressionMediator.cs:130-159`）。供 exec `display::h_bar`
/// 与宿主配置共用同一 `ConfigPort` 口径（铁律 11），避免调用方散落默认值副本。
/// 端口未注入、键缺失或值非法时回退出厂 `*`/`.`；字符串取首个 UTF-16 码元（可表示为
/// Unicode 标量时），整数按非负 Unicode 码点解析；负整数/孤立代理项/越界码点回落默认。
pub fn resolve_bar_chars<P: ConfigPort + ?Sized>(mut port: Option<&mut P>) -> (char, char) {
    let char_of = |term: Option<ConfigTerm>, default: char| -> char {
        match term {
            Some(ConfigTerm::Str(s)) => s
                .units()
                .first()
                .copied()
                .and_then(|unit| char::from_u32(u32::from(unit)))
                .unwrap_or(default),
            Some(ConfigTerm::Int(n)) => u32::try_from(n)
                .ok()
                .and_then(char::from_u32)
                .unwrap_or(default),
            None => default,
        }
    };
    let c1 = match port.as_deref_mut() {
        Some(p) => char_of(p.config_term(&ErbStr::from_str("BARCHAR1")), DEFAULT_BAR_CHAR1),
        None => DEFAULT_BAR_CHAR1,
    };
    let c2 = match port.as_deref_mut() {
        Some(p) => char_of(p.config_term(&ErbStr::from_str("BARCHAR2")), DEFAULT_BAR_CHAR2),
        None => DEFAULT_BAR_CHAR2,
    };
    (c1, c2)
}

pub(crate) fn invoke(
    name: &str,
    args: &[Option<Value>],
    ctx: &mut StatefulContext<'_>,
) -> Result<Value, ErbError> {
    // W20-L5 P1-2：MONEYSTR 第 1 参是整数（与 GETCONFIG 的字符串键不同），先分流。
    if name.eq_ignore_ascii_case("MONEYSTR") {
        return invoke_moneystr(name, args, ctx);
    }
    let key = req_str(args, 0, name)?;
    if key.is_empty() {
        return Err(lang_error("ArgIsEmptyString", name, &["1".to_string()]));
    }
    let port = match ctx.hosts.config() {
        Some(port) => port,
        None => return Err(missing_port(name, "ConfigPort")),
    };
    let term = match port.config_term(key) {
        Some(t) => t,
        // C# `ConfigData.cs:505`：`string.Format(InvalidConfigName, text)`，{0} 是键名而非函数名。
        None => {
            let key_text = key.to_string();
            return Err(lang_error("InvalidConfigName", &key_text, &[]));
        }
    };
    match (name, term) {
        ("GETCONFIG", ConfigTerm::Int(v)) => Ok(int_value(v)),
        ("GETCONFIGS", ConfigTerm::Str(s)) => Ok(str_value(s)),
        ("GETCONFIG", ConfigTerm::Str(_)) => Err(lang_error(
            "InvalidType",
            name,
            &["GETCONFIGS".to_string()],
        )),
        ("GETCONFIGS", ConfigTerm::Int(_)) => Err(lang_error(
            "InvalidType",
            name,
            &["GETCONFIG".to_string()],
        )),
        (other, _) => Err(ErbError::Internal {
            at: "rusera-vm-builtins::stateful::config::invoke",
            detail: format!("unexpected config builtin {other}"),
        }),
    }
}

/// MONEYSTR（C# `FunctionMethodCreator.cs:3873-3921`；Kotlin `PureMethods.kt:1837-1847`）。
///
/// 标签与位置从宿主 `ConfigPort` 读 `MONEYLABEL`/`MONEYFIRST`（键名大小写不敏感，
/// 由 [`rusera_vm_host::HostConfig`] 归一化）；端口未注入或键缺失时回退 C# 工厂默认
/// （`ConfigData.cs:159-160`：`"$"` 前缀、`MoneyFirst=true`），与原版未改配置时一致。
/// 文本格式化复用 `rusera_vm_text::moneystr`（与 TOSTR 同源 .NET 格式），不在此手抄。
fn invoke_moneystr(
    name: &str,
    args: &[Option<Value>],
    ctx: &mut StatefulContext<'_>,
) -> Result<Value, ErbError> {
    let value = req_int(args, 0, name)?;
    let fmt = match args.get(1).and_then(|v| v.as_ref()) {
        None => None,
        Some(Value::Str(s)) => Some(s.units()),
        Some(_) => return Err(raw_code_err("函数参数类型错误：需要字符串".to_string())),
    };
    // 标签/位置解析与 PRINT_SHOPITEM 共用 [`resolve_money_config`]；无端口/缺键回退出厂默认，
    // 格式化真实执行，仅配置来源缺省，不是假成功。
    let (label, money_first) = resolve_money_config(ctx.hosts.config());
    match rusera_vm_text::moneystr(value, fmt, label.units(), money_first) {
        Ok(units) => Ok(str_value(ErbStr::from_units(&units))),
        Err(e) => Err(raw_code_err(String::from_utf16_lossy(&e.message_units()))),
    }
}

#[cfg(test)]
mod bar_chars_tests {
    use super::*;
    use std::collections::HashMap;

    struct MockConfig {
        terms: HashMap<String, ConfigTerm>,
    }

    impl ConfigPort for MockConfig {
        fn config_term(&mut self, key: &ErbStr) -> Option<ConfigTerm> {
            self.terms.get(&key.to_string()).cloned()
        }
    }

    fn port(terms: Vec<(&str, ConfigTerm)>) -> MockConfig {
        MockConfig {
            terms: terms
                .into_iter()
                .map(|(k, v)| (k.to_string(), v))
                .collect(),
        }
    }

    #[test]
    fn no_port_uses_factory_defaults() {
        assert_eq!(resolve_bar_chars::<MockConfig>(None), ('*', '.'));
    }

    #[test]
    fn missing_keys_fall_back_to_defaults() {
        let mut p = port(vec![]);
        assert_eq!(resolve_bar_chars(Some(&mut p)), ('*', '.'));
    }

    #[test]
    fn str_terms_override_empty_str_falls_back() {
        let mut p = port(vec![
            ("BARCHAR1", ConfigTerm::Str(ErbStr::from_str("="))),
            ("BARCHAR2", ConfigTerm::Str(ErbStr::from_str("#"))),
        ]);
        assert_eq!(resolve_bar_chars(Some(&mut p)), ('=', '#'));

        let mut empty = port(vec![
            ("BARCHAR1", ConfigTerm::Str(ErbStr::from_str(""))),
            ("BARCHAR2", ConfigTerm::Int(0x2588)),
        ]);
        assert_eq!(resolve_bar_chars(Some(&mut empty)), ('*', '█'));
    }

    #[test]
    fn int_term_decodes_unicode_codepoint() {
        let mut p = port(vec![("BARCHAR1", ConfigTerm::Int(61))]);
        assert_eq!(resolve_bar_chars(Some(&mut p)), ('=', '.'));
    }
}

#[cfg(test)]
mod host_p4_bar_char_tests {
    use super::*;

    struct OneTerm(Option<ConfigTerm>);
    impl ConfigPort for OneTerm {
        fn config_term(&mut self, _key: &ErbStr) -> Option<ConfigTerm> {
            self.0.clone()
        }
    }

    #[test]
    fn bar_char_numeric_and_utf16_edges_fall_back_instead_of_wrapping() {
        let mut neg = OneTerm(Some(ConfigTerm::Int(-1)));
        assert_eq!(resolve_bar_chars(Some(&mut neg)).0, DEFAULT_BAR_CHAR1);
        let mut big = OneTerm(Some(ConfigTerm::Int(i64::from(u32::MAX) + 1)));
        assert_eq!(resolve_bar_chars(Some(&mut big)).0, DEFAULT_BAR_CHAR1);
        let mut good = OneTerm(Some(ConfigTerm::Int(0x41)));
        assert_eq!(resolve_bar_chars(Some(&mut good)).0, 'A');
        let mut lone = OneTerm(Some(ConfigTerm::Str(ErbStr::from_units(&[0xD800]))));
        assert_eq!(resolve_bar_chars(Some(&mut lone)).0, DEFAULT_BAR_CHAR1);
        let mut ascii = OneTerm(Some(ConfigTerm::Str(ErbStr::from_str("XY"))));
        assert_eq!(resolve_bar_chars(Some(&mut ascii)).0, 'X');
    }
}
