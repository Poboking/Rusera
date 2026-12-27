//! `rusera-dbg` / `rusera-realturn` 共用的纯命令行 token 解析规则。
//!
//! 两类 CLI 的字段各不相同，但 `--name=value` / `--name value` 的切分、取值和
//! 布尔旗标拒绝内联值必须单源，避免一边收紧、另一边静默吞值。

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NamedArg<'a> {
    pub name: &'a str,
    pub inline: Option<&'a str>,
}

/// 切分一个长选项：`--k=v` → `(name="--k", inline=Some("v"))`；普通位置参数原样。
pub fn split_option(arg: &str) -> NamedArg<'_> {
    if arg.starts_with("--") {
        if let Some((name, value)) = arg.split_once('=') {
            return NamedArg {
                name,
                inline: Some(value),
            };
        }
    }
    NamedArg {
        name: arg,
        inline: None,
    }
}

/// 取当前选项的值：优先 `=` 后内联值，否则消费下一 argv 项。
pub fn take_option_value(
    argv: &[String],
    index: &mut usize,
    name: &str,
    inline: Option<&str>,
) -> Result<String, String> {
    if let Some(value) = inline {
        return Ok(value.to_string());
    }
    let next = index
        .checked_add(1)
        .and_then(|i| argv.get(i))
        .cloned()
        .ok_or_else(|| format!("缺少参数值：{name}"))?;
    *index += 1;
    Ok(next)
}

/// 布尔旗标不接受 `--flag=value`；静默忽略会掩盖拼写/取值错误。
pub fn reject_option_value(name: &str, inline: Option<&str>) -> Result<(), String> {
    if inline.is_some() {
        Err(format!("{name} 不接受参数值"))
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_take_and_boolean_rules_are_strict() {
        assert_eq!(
            split_option("--steps=7"),
            NamedArg {
                name: "--steps",
                inline: Some("7")
            }
        );
        assert_eq!(
            split_option("--steps"),
            NamedArg {
                name: "--steps",
                inline: None
            }
        );
        assert_eq!(
            split_option("positional"),
            NamedArg {
                name: "positional",
                inline: None
            }
        );
        let argv = vec!["--steps".to_string(), "9".to_string()];
        let mut i = 0;
        assert_eq!(
            take_option_value(&argv, &mut i, "--steps", None).unwrap(),
            "9"
        );
        assert_eq!(i, 1);
        assert!(take_option_value(&argv, &mut i, "--missing", None).is_err());
        assert!(reject_option_value("--resume", Some("true")).is_err());
        assert!(reject_option_value("--resume", None).is_ok());
    }
}
