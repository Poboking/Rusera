//! `RAND`（整数随机）。
//!
//! C# 锚：`reference/emuera-cs/MinorShift.Emuera.GameData.Function/FunctionMethodCreator.cs:4027-4072`
//! （1.824 基线，specs/builtin-functions.yaml 权威口径）：
//! ```text
//! num = 0; intValue = args[0]  (1 参)
//! num = args[0] (若不为 null), intValue = args[1]  (2 参，首参可为省略槽)
//! if intValue <= num {
//!   if num == 0 → CodeEE NegativeMaximum(Name, intValue)
//!   else        → CodeEE MaximumLowerThanMinimum(Name, intValue)
//! }
//! return GetNextRand(intValue - num) + num
//! ```
//! 裁决（铁律 2，specs/builtin-functions.yaml:185-192 confidence high）：fork 4.981 同函数
//! 改为「max<=min 告警一次并返回 min」（浮点分支走 `GetNextRandDouble`），与 1.824 权威
//! 语义冲突；本实现以 specs + 上述 C# 锚为准（max<=min 抛 NegativeMaximum /
//! MaximumLowerThanMinimum），不采纳 fork 偏差。若复刻目标 4.981 语料依赖该告警返回值，
//! 属语料侧官方 bug，走 `devtools/corpus-patches/` 内容补丁，不在引擎核心复刻错误语义。

use crate::stateful::{int_value, lang_error, missing_port, opt_int, req_int, StatefulContext};
use rusera_vm_types::{ErbError, Value};

pub(crate) fn invoke(
    name: &str,
    args: &[Option<Value>],
    ctx: &mut StatefulContext<'_>,
) -> Result<Value, ErbError> {
    let (min, max) = if args.len() == 1 {
        (0i64, req_int(args, 0, name)?)
    } else {
        let min = opt_int(args, 0)?.unwrap_or(0);
        let max = req_int(args, 1, name)?;
        (min, max)
    };
    if max <= min {
        if min == 0 {
            return Err(lang_error(
                "NegativeMaximum",
                name,
                &[max.to_string()],
            ));
        }
        return Err(lang_error(
            "MaximumLowerThanMinimum",
            name,
            &[max.to_string()],
        ));
    }
    let bound = max.wrapping_sub(min);
    let rng = match ctx.hosts.rng() {
        Some(rng) => rng,
        None => return Err(missing_port(name, "RngPort")),
    };
    Ok(int_value(rng.next_rand(bound).wrapping_add(min)))
}
