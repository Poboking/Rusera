//! `HeapBudget`：单线程软上限预算账本（契约 §2.3 / §2.6.1）。
//!
//! - 计数一律 `Cell`（非原子；内核单线程，不引入 `unsafe`）。
//! - `limit == 0` 表示未设软上限（默认值，只经 `set_limit` 注入）。
//! - 8 个 `BudgetClass` 固定序，与 `rusera-kernel-wire::stats::BUDGET_CLASS_NAMES`
//!   的下标一一对应；本 crate 不依赖 wire，同序由 `tests/wire_alignment.rs` 钉住。
//! - `try_charge` 只在成功后改账；越限/溢出返回 [`BudgetError`] 且零改动。
//! - `release` 饱和递减且只按该类实际持有量扣，保持 `live == Σ class_live`。
//! - poisoned 后拒绝一切变更（`try_charge`/`release`/`set_limit`），只读快照、
//!   `last_error` 与状态查询仍可用；abort 只标记当前调用中止，可 `clear_abort` 复位。
#![forbid(unsafe_code)]

use std::cell::Cell;
use std::mem::size_of;

use rusera_vm_types::{ErbError, ErbStr, ExecErrorKind, ERBSTR_HEADER_BYTES};

/// 预算类别（与 rusera-kernel-wire `stats.rs` 的 BUDGET_CLASS_* 常量同序）。
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BudgetClass {
    ProgramResident = 0,
    BlockWindow = 1,
    Variables = 2,
    Strings = 3,
    Console = 4,
    Modules = 5,
    Saves = 6,
    Media = 7,
}

impl BudgetClass {
    pub const COUNT: usize = 8;

    /// 固定序全表（下标 == `index()` == wire `BUDGET_CLASS_*` 序号）。
    pub const ALL: [BudgetClass; Self::COUNT] = [
        BudgetClass::ProgramResident,
        BudgetClass::BlockWindow,
        BudgetClass::Variables,
        BudgetClass::Strings,
        BudgetClass::Console,
        BudgetClass::Modules,
        BudgetClass::Saves,
        BudgetClass::Media,
    ];

    pub const fn index(self) -> usize {
        self as usize
    }

    pub const fn from_u8(v: u8) -> Option<BudgetClass> {
        match v {
            0 => Some(BudgetClass::ProgramResident),
            1 => Some(BudgetClass::BlockWindow),
            2 => Some(BudgetClass::Variables),
            3 => Some(BudgetClass::Strings),
            4 => Some(BudgetClass::Console),
            5 => Some(BudgetClass::Modules),
            6 => Some(BudgetClass::Saves),
            7 => Some(BudgetClass::Media),
            _ => None,
        }
    }
}

/// 逻辑字符串字节：`align8(12 + 2·len_units)`（与 `ErbStr` 的 `StrBuf` 口径同式）。
///
/// 注意：长度为 0 时该公式给出 16；但运行时空串走 `ErbStr::empty()` 单例、
/// `ErbStr::buf_bytes()` 对空串记 0。实际按存活串记账请用 [`string_live_bytes`]。
#[inline]
pub const fn string_bytes(len_units: u32) -> u64 {
    let n = ERBSTR_HEADER_BYTES as u64 + 2 * len_units as u64;
    (n + 7) & !7
}

/// 存活字符串实际应记字节：空串 0，其余 `align8(12 + 2·len)`。
#[inline]
pub const fn string_live_bytes(len_units: u32) -> u64 {
    if len_units == 0 {
        0
    } else {
        string_bytes(len_units)
    }
}

/// 一次 try_charge 被软上限（或溢出/poisoned）拒绝时的观测。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BudgetError {
    pub class: BudgetClass,
    /// 本次申请字节数。
    pub requested: u64,
    /// 拒绝时该类别的已记字节。
    pub class_live: u64,
    /// 拒绝时总已记字节（= `last_error` 的 `committed`）。
    pub live: u64,
    /// 当时软上限（0 = 未设上限）。
    pub limit: u64,
}

impl BudgetError {
    /// 转成稳定的 OOM 观测（`committed` = 拒绝时总已记字节）。
    pub fn oom_report(&self) -> OomReport {
        OomReport::from_error(self)
    }

    /// 稳定前缀：`class=<n> requested=<bytes> committed=<bytes> limit=<bytes>`。
    pub fn last_error_prefix(&self) -> String {
        self.oom_report().last_error_prefix()
    }

    /// 转成内核语义错误：`ErbError::Exec { kind: ExecErrorKind::OutOfMemory, .. }`。
    pub fn to_erb_error(&self) -> ErbError {
        self.oom_report().to_erb_error()
    }
}

/// OOM 观测（供 poisoned 状态与 `last_error` 首行使用）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OomReport {
    pub class: BudgetClass,
    pub requested: u64,
    /// 失败时刻全局已记字节。
    pub committed: u64,
    pub limit: u64,
}

/// OOM 稳定前缀的唯一格式化实现。
///
/// `class_index` 是 `BudgetClass::index()`（也是 kernel-wire 的类别序号）。exec 等
/// 消费方只需保留数值字段，经本函数生成文本，禁止再手写一份 `class=… requested=…`
/// 模板导致两处文案漂移。
pub fn format_oom_prefix(class_index: u8, requested: u64, committed: u64, limit: u64) -> String {
    format!("class={class_index} requested={requested} committed={committed} limit={limit}")
}

impl OomReport {
    pub fn from_error(e: &BudgetError) -> Self {
        OomReport {
            class: e.class,
            requested: e.requested,
            committed: e.live,
            limit: e.limit,
        }
    }

    /// 从 wire/exec 使用的数值类别序号重建观测；越界序号返回 `None`，不伪造成某个类别。
    pub fn from_index(class_index: u8, requested: u64, committed: u64, limit: u64) -> Option<Self> {
        BudgetClass::from_u8(class_index).map(|class| Self {
            class,
            requested,
            committed,
            limit,
        })
    }

    /// `class=<n>` 的 `<n>`（即 `BudgetClass::index()` / wire 类别序号）。
    #[inline]
    pub const fn class_index(&self) -> u8 {
        self.class as u8
    }

    /// 稳定前缀：`class=<n> requested=<bytes> committed=<bytes> limit=<bytes>`。
    pub fn last_error_prefix(&self) -> String {
        format_oom_prefix(
            self.class_index(),
            self.requested,
            self.committed,
            self.limit,
        )
    }

    /// 转成内核语义错误（沿用 `ErbError::Exec` + `ExecErrorKind::OutOfMemory`，
    /// 线号 M0 无行号表取 -1）。
    pub fn to_erb_error(&self) -> ErbError {
        self.to_erb_error_at(-1)
    }

    /// 以调用方提供的脚本行号构造语义错误；有行号上下文时优先本入口，
    /// 文本前缀仍由 [`format_oom_prefix`] 统一生成。
    pub fn to_erb_error_at(&self, line: i32) -> ErbError {
        ErbError::Exec {
            kind: ExecErrorKind::OutOfMemory,
            message: ErbStr::from_str(&self.last_error_prefix()),
            line,
        }
    }
}

/// 会话操作种类（只用于 poisoned 判定；内核按自身命令面挑对应项）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BudgetOp {
    Call,
    Step,
    Stats,
    LastError,
    Close,
    SetHeapLimit,
    Release,
    Other,
}

impl BudgetOp {
    /// poisoned 后仅允许观测/收尾：stats、last_error、close。
    #[inline]
    pub const fn allowed_when_poisoned(self) -> bool {
        matches!(
            self,
            BudgetOp::Stats | BudgetOp::LastError | BudgetOp::Close
        )
    }
}

/// 会话预算状态。`Aborted` 只表示当前调用中止，可复位；`Poisoned` 是终态。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BudgetState {
    #[default]
    Active,
    Poisoned,
    Aborted,
}

/// 预算快照（OP_STATS / FFI 填充用）。字段名与 `KernelStats` 的映射见各 accessor。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BudgetSnapshot {
    /// wire `heap_used`。
    pub live: u64,
    /// wire `heap_peak`。
    pub peak: u64,
    /// wire `alloc_count`。
    pub alloc_count: u64,
    /// wire `heap_soft_limit`。
    pub limit: u64,
    /// wire `class_committed[0..8]`（同序）。
    pub class_live: [u64; BudgetClass::COUNT],
}

impl BudgetSnapshot {
    #[inline]
    pub const fn heap_used(&self) -> u64 {
        self.live
    }

    #[inline]
    pub const fn heap_peak(&self) -> u64 {
        self.peak
    }

    #[inline]
    pub const fn heap_soft_limit(&self) -> u64 {
        self.limit
    }

    #[inline]
    pub const fn class_committed(&self) -> [u64; BudgetClass::COUNT] {
        self.class_live
    }

    #[inline]
    pub fn class_committed_of(&self, class: BudgetClass) -> u64 {
        self.class_live[class.index()]
    }

    /// 账实一致：`Σ class_committed == heap_used` 且 `heap_peak >= heap_used`（无溢出）。
    pub fn is_consistent(&self) -> bool {
        let mut sum: u64 = 0;
        for v in self.class_live {
            match sum.checked_add(v) {
                Some(s) => sum = s,
                None => return false,
            }
        }
        sum == self.live && self.peak >= self.live
    }
}

/// 单线程非原子预算账本。
///
/// - `limit() == 0` 表示未设软上限（不拒绝任何申请）。
/// - `try_charge` 成功才记账；失败不改动任何计数。
/// - `release` 饱和递减，不允许把 live 减成负数。
/// - `poison` 后为终态：账本冻结，只允许 `snapshot`/`last_error`/状态查询。
#[derive(Debug, Default)]
pub struct HeapBudget {
    limit: Cell<u64>,
    live: Cell<u64>,
    peak: Cell<u64>,
    alloc_count: Cell<u64>,
    class_live: Cell<[u64; BudgetClass::COUNT]>,
    state: Cell<BudgetState>,
    poison: Cell<Option<OomReport>>,
}

impl HeapBudget {
    pub const fn new() -> Self {
        HeapBudget {
            limit: Cell::new(0),
            live: Cell::new(0),
            peak: Cell::new(0),
            alloc_count: Cell::new(0),
            class_live: Cell::new([0; BudgetClass::COUNT]),
            state: Cell::new(BudgetState::Active),
            poison: Cell::new(None),
        }
    }

    #[inline]
    pub fn limit(&self) -> u64 {
        self.limit.get()
    }

    /// 设置软上限（0 = 不限）。只影响之后的 try_charge 判定，不回退已记字节。
    /// poisoned 后忽略（账本冻结）。
    #[inline]
    pub fn set_limit(&self, bytes: u64) {
        if !self.is_poisoned() {
            self.limit.set(bytes);
        }
    }

    #[inline]
    pub fn live(&self) -> u64 {
        self.live.get()
    }

    #[inline]
    pub fn peak(&self) -> u64 {
        self.peak.get()
    }

    #[inline]
    pub fn alloc_count(&self) -> u64 {
        self.alloc_count.get()
    }

    #[inline]
    pub fn class_live(&self, class: BudgetClass) -> u64 {
        self.class_live.get()[class.index()]
    }

    #[inline]
    pub fn state(&self) -> BudgetState {
        self.state.get()
    }

    #[inline]
    pub fn is_poisoned(&self) -> bool {
        self.state.get() == BudgetState::Poisoned
    }

    #[inline]
    pub fn is_aborted(&self) -> bool {
        self.state.get() == BudgetState::Aborted
    }

    /// 最近一次 OOM 报告（未 poisoned 为 `None`）。
    #[inline]
    pub fn poison_report(&self) -> Option<OomReport> {
        self.poison.get()
    }

    /// wire `poison_class`：poison 来源类别序号；未 poisoned 为 0。
    #[inline]
    pub fn poison_class(&self) -> u8 {
        self.poison.get().map_or(0, |r| r.class_index())
    }

    /// poisoned 后允许的操作：仅 stats / last_error / close；其余返回 false。
    #[inline]
    pub fn op_allowed(&self, op: BudgetOp) -> bool {
        !self.is_poisoned() || op.allowed_when_poisoned()
    }

    /// poisoned 时的稳定 `last_error` 文本（未 poisoned 为 `None`）。
    pub fn last_error(&self) -> Option<String> {
        self.poison.get().map(|r| r.last_error_prefix())
    }

    fn reject(&self, class: BudgetClass, bytes: u64) -> BudgetError {
        BudgetError {
            class,
            requested: bytes,
            class_live: self.class_live.get()[class.index()],
            live: self.live.get(),
            limit: self.limit.get(),
        }
    }

    /// 预检：本次 `bytes` 是否会被拒绝（不改状态）。poisoned 时返回冻结的报告。
    pub fn check(&self, class: BudgetClass, bytes: u64) -> Result<(), BudgetError> {
        if let Some(r) = self.poison.get() {
            return Err(BudgetError {
                class: r.class,
                requested: r.requested,
                class_live: self.class_live.get()[r.class.index()],
                live: self.live.get(),
                limit: self.limit.get(),
            });
        }
        if bytes == 0 {
            return Ok(());
        }
        let limit = self.limit.get();
        let live = self.live.get();
        let fits = match live.checked_add(bytes) {
            Some(sum) => limit == 0 || sum <= limit,
            None => false,
        };
        if fits {
            Ok(())
        } else {
            Err(self.reject(class, bytes))
        }
    }

    /// 申请并从账本扣减；成功返回，失败不改任何计数。
    pub fn try_charge(&self, class: BudgetClass, bytes: u64) -> Result<(), BudgetError> {
        self.check(class, bytes)?;
        if bytes == 0 {
            return Ok(());
        }
        let live = self.live.get();
        let Some(new_live) = live.checked_add(bytes) else {
            return Err(self.reject(class, bytes));
        };
        let mut c = self.class_live.get();
        let Some(new_class) = c[class.index()].checked_add(bytes) else {
            return Err(self.reject(class, bytes));
        };
        c[class.index()] = new_class;
        self.class_live.set(c);
        self.live.set(new_live);
        if new_live > self.peak.get() {
            self.peak.set(new_live);
        }
        self.alloc_count.set(self.alloc_count.get().wrapping_add(1));
        Ok(())
    }

    /// 释放已记字节（饱和递减），返回**实际**释放的字节数。poisoned/零请求返回 0；
    /// 请求超过该类持有量时只释放持有量并返回该量，调用方可据此发现账务多报。
    pub fn release(&self, class: BudgetClass, bytes: u64) -> u64 {
        if self.is_poisoned() || bytes == 0 {
            return 0;
        }
        // 只按该类实际持有的量释放：避免「释放空类」把总账减穿，破坏 live == Σ class_live。
        let mut c = self.class_live.get();
        let held = c[class.index()];
        let dec = bytes.min(held);
        if dec == 0 {
            return 0;
        }
        c[class.index()] = held - dec;
        self.class_live.set(c);
        self.live.set(self.live.get().saturating_sub(dec));
        dec
    }

    /// 进入 poisoned 终态并记录首个 OOM 报告；已 poisoned 时保留首个报告。
    pub fn poison(&self, err: &BudgetError) -> OomReport {
        if let Some(r) = self.poison.get() {
            return r;
        }
        let r = OomReport::from_error(err);
        self.poison.set(Some(r));
        self.state.set(BudgetState::Poisoned);
        r
    }

    /// 申请；失败则记录 OOM 并进入 poisoned，返回拒绝观测（账本不再变化）。
    pub fn charge_or_poison(&self, class: BudgetClass, bytes: u64) -> Result<(), BudgetError> {
        match self.try_charge(class, bytes) {
            Ok(()) => Ok(()),
            Err(e) => {
                self.poison(&e);
                Err(e)
            }
        }
    }

    /// 标记当前调用中止（仅 Active → Aborted；Poisoned 保持终态）。返回是否变更。
    pub fn abort(&self) -> bool {
        if self.state.get() == BudgetState::Active {
            self.state.set(BudgetState::Aborted);
            true
        } else {
            false
        }
    }

    /// 清除 Aborted 复位为 Active（仅 Aborted → Active）。返回是否变更。
    pub fn clear_abort(&self) -> bool {
        if self.state.get() == BudgetState::Aborted {
            self.state.set(BudgetState::Active);
            true
        } else {
            false
        }
    }

    /// OOM 语义错误：poisoned 时用冻结报告；未 poisoned 时给零 requested 的兜底前缀。
    pub fn poison_error(&self) -> ErbError {
        match self.poison.get() {
            Some(r) => r.to_erb_error(),
            None => OomReport {
                class: BudgetClass::ProgramResident,
                requested: 0,
                committed: self.live.get(),
                limit: self.limit.get(),
            }
            .to_erb_error(),
        }
    }

    /// 申请并拿到 RAII 归还句柄；drop 时自动 `release` 同额。
    pub fn try_charge_grant(
        &self,
        class: BudgetClass,
        bytes: u64,
    ) -> Result<BudgetGrant<'_>, BudgetError> {
        self.try_charge(class, bytes)?;
        Ok(BudgetGrant {
            budget: self,
            class,
            bytes,
            active: bytes != 0,
        })
    }

    /// 先按 `additional * size_of::<T>()` charge、再 `Vec::try_reserve_exact(additional)`；
    /// 任一失败都归零，不留账。
    ///
    /// 成功返回的 grant 覆盖 `additional` 个 `T` 的容量，调用方需持有到该容量
    /// 被释放/缩容为止（或在释放时手动 `release`）。用 `try_reserve_exact` 避免几何扩容
    /// 实际容量大于 `additional` 而只记 requested 字节的少记；`try_reserve_exact` 的底层分配失败
    /// 也折成 [`BudgetError`]（requested = 申请字节，live 为回滚后的已记字节）。
    pub fn try_reserve_charged<T>(
        &self,
        class: BudgetClass,
        vec: &mut Vec<T>,
        additional: usize,
    ) -> Result<BudgetGrant<'_>, BudgetError> {
        let raw = (additional as u128) * (size_of::<T>() as u128);
        let bytes = match u64::try_from(raw) {
            Ok(b) => b,
            Err(_) => return Err(self.reject(class, u64::MAX)),
        };
        let grant = self.try_charge_grant(class, bytes)?;
        if additional == 0 {
            return Ok(grant);
        }
        if vec.try_reserve_exact(additional).is_err() {
            drop(grant); // 归还本笔 charge
            return Err(self.reject(class, bytes));
        }
        Ok(grant)
    }

    /// 账实一致（同 [`BudgetSnapshot::is_consistent`]）。
    pub fn is_consistent(&self) -> bool {
        self.snapshot().is_consistent()
    }

    /// 快照。
    pub fn snapshot(&self) -> BudgetSnapshot {
        BudgetSnapshot {
            live: self.live.get(),
            peak: self.peak.get(),
            alloc_count: self.alloc_count.get(),
            limit: self.limit.get(),
            class_live: self.class_live.get(),
        }
    }
}

/// RAII charge 句柄：drop 时归还同额；`disarm` 则把归还责任转交调用方。
#[derive(Debug)]
pub struct BudgetGrant<'a> {
    budget: &'a HeapBudget,
    class: BudgetClass,
    bytes: u64,
    active: bool,
}

impl BudgetGrant<'_> {
    #[inline]
    pub fn class(&self) -> BudgetClass {
        self.class
    }

    #[inline]
    pub fn bytes(&self) -> u64 {
        self.bytes
    }

    /// 放弃自动归还（例如容量被 move 给长期容器，由该容器 Drop 负责 release）。
    pub fn disarm(mut self) {
        self.active = false;
    }
}

impl Drop for BudgetGrant<'_> {
    fn drop(&mut self) {
        if self.active {
            self.budget.release(self.class, self.bytes);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn budget_unlimited_by_default() {
        let b = HeapBudget::new();
        assert_eq!(b.limit(), 0);
        assert!(b.try_charge(BudgetClass::Strings, u64::MAX / 2).is_ok());
        assert_eq!(b.live(), u64::MAX / 2);
        assert_eq!(b.peak(), u64::MAX / 2);
        assert_eq!(b.class_live(BudgetClass::Strings), u64::MAX / 2);
        assert_eq!(b.class_live(BudgetClass::Variables), 0);
        assert!(b.is_consistent());
    }

    #[test]
    fn budget_limit_rejects_without_mutation() {
        let b = HeapBudget::new();
        b.set_limit(100);
        assert!(b.try_charge(BudgetClass::Variables, 60).is_ok());
        let err = b.try_charge(BudgetClass::Console, 50).unwrap_err();
        assert_eq!(
            err,
            BudgetError {
                class: BudgetClass::Console,
                requested: 50,
                class_live: 0,
                live: 60,
                limit: 100
            }
        );
        assert_eq!(b.live(), 60);
        assert_eq!(b.class_live(BudgetClass::Console), 0);
        assert!(b.try_charge(BudgetClass::Variables, 40).is_ok());
        assert_eq!(b.peak(), 100);
        b.release(BudgetClass::Variables, 70);
        assert_eq!(b.live(), 30);
        assert_eq!(b.class_live(BudgetClass::Variables), 30);
        assert_eq!(b.peak(), 100);
        assert_eq!(b.alloc_count(), 2);
        assert!(b.is_consistent());
    }

    #[test]
    fn budget_saturates_and_consistency() {
        let b = &HeapBudget::new();
        b.set_limit(64);
        assert!(b.try_charge(BudgetClass::ProgramResident, 64).is_ok());
        assert!(b.try_charge(BudgetClass::Media, 1).is_err());
        b.release(BudgetClass::Media, 999); // 不会把总量减到负
        assert_eq!(b.snapshot().live, 64);
        assert_eq!(BudgetClass::COUNT, 8);
        assert_eq!(BudgetClass::from_u8(3), Some(BudgetClass::Strings));
        assert_eq!(BudgetClass::from_u8(8), None);
        assert_eq!(b.snapshot().class_committed(), b.snapshot().class_live);
    }

    #[test]
    fn budget_zero_bytes_charge_noops() {
        let b = HeapBudget::new();
        assert!(b.try_charge(BudgetClass::Variables, 0).is_ok());
        assert_eq!(b.alloc_count(), 0);
        // 越限的非零请求照常拒绝；零字节请求不改变账、也不受“刚好到限”影响。
        b.set_limit(10);
        assert!(b.try_charge(BudgetClass::Variables, 20).is_err());
        assert!(b.try_charge(BudgetClass::Variables, 0).is_ok());
        assert!(b.try_charge(BudgetClass::Variables, 10).is_ok());
        assert_eq!(b.live(), 10);
        assert!(b.try_charge(BudgetClass::Variables, 0).is_ok());
        assert!(b.try_charge(BudgetClass::Variables, 1).is_err());
        assert_eq!(b.live(), 10);
    }
}

#[cfg(test)]
mod host_p4_budget_accounting_tests {
    use super::*;

    #[test]
    fn release_reports_actual_and_reserve_exact_matches_charged_capacity() {
        let b = HeapBudget::new();
        b.try_charge(BudgetClass::Variables, 100).unwrap();
        assert_eq!(
            b.release(BudgetClass::Variables, 130),
            100,
            "超过持有量只释放实际持有并返回该量"
        );
        assert_eq!(b.live(), 0);
        assert_eq!(b.release(BudgetClass::Variables, 1), 0, "空类释放返回 0");
        let g = HeapBudget::new();
        let mut v: Vec<u64> = Vec::new();
        let grant = g
            .try_reserve_charged(BudgetClass::Strings, &mut v, 1)
            .unwrap();
        assert_eq!(v.capacity(), 1, "try_reserve_exact 不再几何扩容");
        assert_eq!(grant.bytes(), 8);
        assert_eq!(
            g.live(),
            v.capacity() as u64 * size_of::<u64>() as u64,
            "账本与实际容量字节一致"
        );
    }
}
