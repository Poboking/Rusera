//! W28-L2 宿主系统操作端口：UPDATECHECK 与 DOTRAIN/CALLTRAIN/STOPCALLTRAIN。
//!
//! 语义锚：
//! - UPDATECHECK：Kotlin `StatementExecutor.kt:1338-1340`（`ops(ctx).updateCheck()`
//!   返回值写 RESULT）；`ExecContext.kt:130-131` 无宿主默认抛 CodeEE
//!   「UPDATECHECK 需要宿主提供网络能力」；C# `FunctionIdentifier.cs:2757-2839`
//!   （更新检查状态码 0..=5 写 RESULT）。
//! - CALLTRAIN/STOPCALLTRAIN/DOTRAIN：Kotlin `StatementExecutor.kt:1341-1354`
//!   （`ops(ctx).callTrain/stopCallTrain/doTrain`；DOTRAIN 另有 proc 层
//!   `doTrainHook` 优先于宿主端口）；C# `Process.cs:1918-1954`（训练调用宿主回调）。
//!
//! UPDATECHECK 是 **fail-closed**：宿主未注入 [`UpdateCheckPort`] 时 exec 直接抛 CodeEE
//! 「UPDATECHECK 需要宿主提供网络能力（SystemOps）」，不写 RESULT、不伪造「已是最新」；
//! 注入端口后由端口返回码写 RESULT，端口 `Err(msg)` 转为 `UPDATECHECK: {msg}` CodeEE。
//! desktop/Android 宿主必须经 `rusera-vm-host::HostBundle::set_update_check_port` 显式注入
//! 真实实现（卸下即恢复 fail-closed）。训练请求仍进 exec 事件台账（无端口仅记录请求）。

/// UPDATECHECK 宿主更新检查端口。
pub trait UpdateCheckPort: Send {
    /// 执行更新检查，返回写入 RESULT 的状态码（C# 0..=5：0 无更新 / 1 有更新 / …）。
    /// 未注入本端口时 exec 不调用任何默认实现而直接抛 CodeEE；`Err(msg)` 同样不写 RESULT。
    fn update_check(&mut self) -> Result<i64, String>;
}

/// DOTRAIN/CALLTRAIN/STOPCALLTRAIN 训练宿主端口。
pub trait TrainPort: Send {
    /// CALLTRAIN：按训练编号发起一次训练调用（C# `Process.cs:1918-1954`）。
    fn call_train(&mut self, train_no: i64) -> Result<(), String>;

    /// STOPCALLTRAIN：停止进行中的训练调用。
    fn stop_call_train(&mut self) -> Result<(), String>;

    /// DOTRAIN：立即执行一次训练。
    fn do_train(&mut self, train_no: i64) -> Result<(), String>;
}
