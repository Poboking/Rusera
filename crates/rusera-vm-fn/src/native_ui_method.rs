//! C 档 `CALLSHARP "ANDROID_UI"` 的 core 侧纯决策（源 `core/fn/NativeUiMethod.kt`，71 行）。
//!
//! 本模块只把「桥返回结果 → 出参槽值 / 让出边界 / 诊断文案」这条**无副作用决策**离线化；
//! 下列宿主面不越界（`host/**`、`exec/**` 禁改）：
//! - `NativeUiBridge.await(request, timeoutMs)` 阻塞调用与 `runCatching` 异常兜底（桥实现/宿主装配）；
//! - `NativeParam` 出参槽（`args[args.len()-1]`）的实际写回与实参类型转换（语句执行层）；
//! - `NativeMethodRegistry` 注册名 `ANDROID_UI`（`PluginMethods.kt` 注册闭包，需接线）。
//!
//! ## 契约（`NativeUiMethod.kt:16-29`）
//! - params 数组**不含方法名**：args[0]=screenId、args[1]=intArg、args[2..]=后续实参，
//!   **出参索引恒为 args.size - 1**；实参不足按缺省 screenId=""、intArg=0；出参索引越界则不写。
//! - **阻塞在 VM 线程**：只调一次 `await`，不自旋不轮询；等待原语由 bridge 实现。
//! - **严禁复用 FragmentSurface 的 800ms 单拍熔断**：等待时限 = 宿主注入的 `timeout_ms`。
//! - **只有真等过才上报让出**：`waited == true` 时调用一次让出回调；立刻返回（关态 NOT_ENABLED、
//!   BUSY 拒接、参数错误）**不上报**，否则死循环 ERB 反复 CALLSHARP 会在关态下把段落计数无限归零。
//! - 出参：OK 写 `int_value`，其余一律 -1。TIMEOUT 额外打一行诊断；NOT_ENABLED/BUSY/CLOSED 安静。
//! - **绝不抛异常出 execute**：CALLSHARP 既有策略是「不抛不中断」，脚本继续往下跑。

/// 缺省等待上限（毫秒）；宿主可按包/屏幕另行注入（`NativeUiMethod.kt:69`）。
pub const DEFAULT_TIMEOUT_MS: i64 = 30_000;

/// `NativeUiResult.code` 取值（`host/NativeUiBridge.kt:51-66`）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(i32)]
pub enum NativeUiCode {
    /// 成功（`NativeUiBridge.kt:51`）。
    Ok = 0,
    /// 宿主侧失败（窗口异常 / 节点不存在等，`:54`）；桥抛异常时也兜底成此码。
    Failed = 1,
    /// 宿主注入的等待时限内未就绪（`:57`）。
    Timeout = 2,
    /// 宿主未启用 UI 桥（关态直接返回此码，零节点，`:60`）。
    NotEnabled = 3,
    /// 宿主正忙（已有一次 UI 交互在跑，`:63`）。
    Busy = 4,
    /// 会话 / 界面已关闭，等待方被唤醒（`:66`）。
    Closed = 5,
}

impl NativeUiCode {
    /// 从桥返回的整型码解析；未知码按 [`NativeUiCode::Failed`] 保守处理（非 OK 一律 -1）。
    pub fn from_code(code: i64) -> Self {
        match code {
            0 => NativeUiCode::Ok,
            1 => NativeUiCode::Failed,
            2 => NativeUiCode::Timeout,
            3 => NativeUiCode::NotEnabled,
            4 => NativeUiCode::Busy,
            5 => NativeUiCode::Closed,
            _ => NativeUiCode::Failed,
        }
    }

    pub fn code(self) -> i64 {
        self as i64
    }
}

/// 桥返回结果的纯数据投影（`host/NativeUiBridge.kt:43-46` + `waited` 契约）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NativeUiOutcome {
    pub code: NativeUiCode,
    /// OK 时写回出参的整数值；非 OK 忽略（出参一律 -1）。
    pub int_value: i64,
    /// 桥是否**确实阻塞等待过**（关态/BUSY/参数错误立刻返回 = false）。
    pub waited: bool,
}

impl NativeUiOutcome {
    pub fn new(code: NativeUiCode, int_value: i64, waited: bool) -> Self {
        Self { code, int_value, waited }
    }
}

/// 发给宿主 UI 桥的请求（`host/NativeUiBridge.kt:15-19`）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NativeUiRequest {
    pub package_id: String,
    pub screen_id: String,
    pub int_arg: i64,
}

impl NativeUiRequest {
    /// 从 CALLSHARP 实参投影；缺省 screenId=""、intArg=0（`NativeUiMethod.kt:47-48`）。
    pub fn from_args(package_id: impl Into<String>, screen_id: Option<&str>, int_arg: Option<i64>) -> Self {
        Self {
            package_id: package_id.into(),
            screen_id: screen_id.unwrap_or("").to_string(),
            int_arg: int_arg.unwrap_or(0),
        }
    }
}

/// 一次 CALLSHARP ANDROID_UI 调用的离线决策结果。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NativeUiDispatch {
    /// 写回出参槽的值：OK = `int_value`，其余一律 -1（`NativeUiMethod.kt:62-64`）。
    pub out_value: i64,
    /// 是否应上报让出边界（仅 `waited == true`，`:53-55`）。
    pub yield_boundary: bool,
    /// TIMEOUT 时的单行诊断（宿主接 printError）；其余码 `None`（`:56-60`）。
    pub diagnostic: Option<String>,
}

/// 纯决策：桥结果 → 出参/让出/诊断。不碰桥、不碰出参槽。
pub fn plan_native_ui_call(timeout_ms: i64, outcome: NativeUiOutcome) -> NativeUiDispatch {
    let out_value = if outcome.code == NativeUiCode::Ok {
        outcome.int_value
    } else {
        -1
    };
    let diagnostic = if outcome.code == NativeUiCode::Timeout {
        Some(format!("CALLSHARP ANDROID_UI 超时（{timeout_ms}ms），继续执行"))
    } else {
        None
    };
    NativeUiDispatch {
        out_value,
        yield_boundary: outcome.waited,
        diagnostic,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ok_writes_int_and_yields_without_diagnostic() {
        let d = plan_native_ui_call(30_000, NativeUiOutcome::new(NativeUiCode::Ok, 42, true));
        assert_eq!(d.out_value, 42);
        assert!(d.yield_boundary);
        assert_eq!(d.diagnostic, None);
    }

    #[test]
    fn timeout_writes_minus_one_yields_and_diagnoses() {
        let d = plan_native_ui_call(1234, NativeUiOutcome::new(NativeUiCode::Timeout, 0, true));
        assert_eq!(d.out_value, -1);
        assert!(d.yield_boundary);
        assert_eq!(
            d.diagnostic.as_deref(),
            Some("CALLSHARP ANDROID_UI 超时（1234ms），继续执行")
        );
    }

    #[test]
    fn immediate_non_ok_is_quiet_and_does_not_yield() {
        // 关态 NOT_ENABLED 立刻返回：不上报让出、不诊断、出参 -1。
        let d = plan_native_ui_call(30_000, NativeUiOutcome::new(NativeUiCode::NotEnabled, 0, false));
        assert_eq!(d.out_value, -1);
        assert!(!d.yield_boundary);
        assert_eq!(d.diagnostic, None);
        // BUSY / CLOSED / FAILED 同形（FAILED 含桥抛异常兜底）。
        for code in [NativeUiCode::Busy, NativeUiCode::Closed, NativeUiCode::Failed] {
            let d = plan_native_ui_call(30_000, NativeUiOutcome::new(code, 99, false));
            assert_eq!(d.out_value, -1);
            assert!(!d.yield_boundary);
            assert_eq!(d.diagnostic, None);
        }
    }

    #[test]
    fn request_args_default_when_missing() {
        let req = NativeUiRequest::from_args("pkg", None, None);
        assert_eq!(req.screen_id, "");
        assert_eq!(req.int_arg, 0);
        let req2 = NativeUiRequest::from_args("pkg", Some("SHOP"), Some(1001));
        assert_eq!(req2.screen_id, "SHOP");
        assert_eq!(req2.int_arg, 1001);
        assert_eq!(NativeUiCode::from_code(99), NativeUiCode::Failed);
    }
}
