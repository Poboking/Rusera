//! 嵌套调用 hook 的双桶实参投影（`proc/NestedHookArgs.kt`）。
//!
//! 把调用点实参投影成 hook 的 int/str 双桶：有逐位元数据时按类型桶连续校验，
//! 任一不满足（省略位 / 越界 / 桶序断裂）整体放弃投影返回 `None`，调用方走原生调用、
//! 不凭空补 0/空串；无元数据（`.erbc` v1 无实参类型段）时全部按 int 桶从调用方帧读。
//!
//! `HookCallArg` 是 L3 `code.CallArg` 的最小结构接口（本 lane 不依赖 L3 未合代码），
//! 字段语义对齐 `CallArg.isStr/present/position/bucket`。
// 锚：proc/NestedHookArgs.kt:9

/// 一次「可被钩子接管的嵌套调用」的双桶实参（`NestedHookArgs.kt:9`）。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NestedHookArgs {
    /// 前 int 项 = 整数桶（按调用序）。
    pub int_args: Vec<i64>,
    /// 后 str 项 = 字符串桶（按调用序）。
    pub str_args: Vec<String>,
}

/// 逐位实参元数据的最小接口（对应 L3 `code.CallArg`，`NestedHookArgs.kt:21-24`）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HookCallArg {
    /// 是否字符串桶（否则整数桶）。
    pub is_str: bool,
    /// 调用点是否写了该实参（`false` = 省略位，由被调装载期默认值顶替）。
    pub present: bool,
    /// 调用点实参位置（须 `< argc`）。
    pub position: i32,
    /// 类型桶内序号（须在调用序上连续 `0..n-1`）。
    pub bucket: i32,
}

/// 把调用点实参投影成 hook 双桶（`NestedHookArgs.kt:33-44`）。
///
/// `call_args=None`（`.erbc` v1 产物）→ 实参全部按 int 桶位置从 `read_int` 读，str 桶空；
/// `Some(meta)` → 走 [`decode_by_meta`] 逐位校验投影。返回 `None` = 不能安全投影，
/// 调用方**不得**派发 hook（走原生调用）。
pub fn decode_nested_hook_args(
    call_args: Option<&[HookCallArg]>,
    argc: i32,
    mut read_int: impl FnMut(i32) -> i64,
    mut read_str: impl FnMut(i32) -> String,
) -> Option<NestedHookArgs> {
    match call_args {
        None => {
            let n = argc.max(0) as usize;
            let int_args = (0..n).map(|i| read_int(i as i32)).collect();
            Some(NestedHookArgs {
                int_args,
                str_args: Vec::new(),
            })
        }
        Some(meta) => decode_by_meta(meta, argc, &mut read_int, &mut read_str),
    }
}

/// 有逐位元数据时的投影（校验失败整体放弃，`NestedHookArgs.kt:47-68`）。
fn decode_by_meta(
    call_args: &[HookCallArg],
    argc: i32,
    read_int: &mut impl FnMut(i32) -> i64,
    read_str: &mut impl FnMut(i32) -> String,
) -> Option<NestedHookArgs> {
    let mut int_count = 0i32;
    let mut str_count = 0i32;
    let mut continuous = true;
    for a in call_args {
        let expected = if a.is_str { str_count } else { int_count };
        continuous &= a.present && a.position < argc && a.bucket == expected;
        if a.is_str {
            str_count += 1;
        } else {
            int_count += 1;
        }
    }
    if !continuous {
        return None;
    }
    let mut ints = vec![0i64; int_count as usize];
    let mut strs = vec![String::new(); str_count as usize];
    for a in call_args {
        if a.is_str {
            strs[a.bucket as usize] = read_str(a.bucket);
        } else {
            ints[a.bucket as usize] = read_int(a.bucket);
        }
    }
    Some(NestedHookArgs {
        int_args: ints,
        str_args: strs,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn v1_no_meta_reads_all_int_bucket() {
        // 锚：proc/NestedHookArgs.kt:39-42（callArgs == null 分支）
        let args = decode_nested_hook_args(None, 3, |i| i64::from(i) * 10, |_| "x".to_string()).unwrap();
        assert_eq!(args.int_args, vec![0, 10, 20]);
        assert!(args.str_args.is_empty());
        // 负 argc 夹到 0。
        let empty = decode_nested_hook_args(None, -2, |_| 1, |_| "x".to_string()).unwrap();
        assert!(empty.int_args.is_empty());
    }

    #[test]
    fn meta_mixed_buckets_project_in_order() {
        // 锚：proc/NestedHookArgs.kt:56-67
        let meta = [
            HookCallArg { is_str: false, present: true, position: 0, bucket: 0 },
            HookCallArg { is_str: true, present: true, position: 1, bucket: 0 },
            HookCallArg { is_str: false, present: true, position: 2, bucket: 1 },
        ];
        let args = decode_nested_hook_args(
            Some(&meta),
            3,
            |b| match b {
                0 => 100,
                1 => 200,
                _ => -1,
            },
            |b| if b == 0 { "s0".to_string() } else { "s1".to_string() },
        )
        .unwrap();
        assert_eq!(args.int_args, vec![100, 200]);
        assert_eq!(args.str_args, vec!["s0"]);
    }

    #[test]
    fn meta_gap_or_discontinuity_aborts_projection() {
        // 省略位（present=false）→ None（NestedHookArgs.kt:23-25）。
        let gap = [HookCallArg { is_str: false, present: false, position: 0, bucket: 0 }];
        assert!(decode_nested_hook_args(Some(&gap), 1, |_| 0, |_| String::new()).is_none());

        // 桶序断裂（期望 0 却给 1）→ None。
        let broken = [HookCallArg { is_str: false, present: true, position: 0, bucket: 1 }];
        assert!(decode_nested_hook_args(Some(&broken), 1, |_| 0, |_| String::new()).is_none());

        // 位置越界 → None。
        let oob = [HookCallArg { is_str: false, present: true, position: 5, bucket: 0 }];
        assert!(decode_nested_hook_args(Some(&oob), 1, |_| 0, |_| String::new()).is_none());
    }
}
