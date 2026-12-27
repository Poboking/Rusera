//! Kotlin→Rust 移植：`mod/HookPipeline.kt`（函数 Hook 执行引擎，§20.1 ABI-9）。
//!
//! 执行序（`HookPipeline.kt:21-28`）：dispatch 目标 → Prefix hooks（priority 升序+声明序）
//! → 目标函数体（`skipOriginal` 时跳过）→ Postfix hooks。结果协议：
//! `Continue` / `Replace(value)`（立即返回、跳过原函数与其余 hook）/ `SkipOriginal`（跳过原函数体，
//! Postfix 照常）。处理器异常 per-mod 隔离进 [`HookOutcome::failures`]；原函数异常不吞，先补跑
//! `runOnFailure` 的 Postfix 再原样上抛。`continueOnHandlerFailure=false` 的槽首次处理器异常后撤销。
//!
//! 与 Kotlin 的映射差异（注入缝，非桩）：
//! - patch `DeclaredHook`/`HookPhase` 未移植，以 [`DeclaredHook`] 本地 DTO + [`HookPhase`] 承载；
//! - mod-api `HookContext/HookResult/ModCallArg/ModValue` 以本模块最小 owned 类型承载；
//! - `RuntimeDiagnostics` 以 [`HookDiagnostics`] trait 注入（宿主桥接）；
//! - selector 展开（Kotlin `HookTargetExpansion`/`HookTargetSelector`）在本模块内实现同口径最小 glob
//!   （`*`/`?`、字面前缀剪枝、字典序目录、`allowEmpty` 零命中放行、原子绑定回滚）；
//!   精确的冲突判定/候选距离常量留 `TODO(verify)` 对齐 Kotlin 实测。
//!
//! 已接已落资产：[`ModHandlerBudget`]（慢调用计数）、[`ModTimingLedger`]（`hook.<target>.<PHASE>` scope）。
//!
//! 锚点：`HookPipeline.kt:70`（类）、`:255`（dispatch）、`:208`（bind）、`:526`（of）、
//! `:588`（bindSelector）、`:472`（HookSlot）、`:494`（HookOutcome）。

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use crate::handler_budget::{ModHandlerBudget, REASON_SLOW};
use crate::timing_ledger::ModTimingLedger;

// ===== 基础类型 =====

/// Hook 相位（Kotlin `patch.HookPhase` / mod-api `HookPhase` 同形）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HookPhase {
    Prefix,
    Postfix,
}

impl HookPhase {
    pub fn name(self) -> &'static str {
        match self {
            HookPhase::Prefix => "PREFIX",
            HookPhase::Postfix => "POSTFIX",
        }
    }
}

/// Hook 结果协议（`HookPipeline.kt:35-37`）。
#[derive(Debug, Clone)]
pub enum HookResult {
    Continue,
    Replace(ModValue),
    SkipOriginal,
}

/// 最小 mod 值（mod-api `ModValue` 的本 crate 承载；派发只透传/替换，不做类型运算）。
#[derive(Debug, Clone, PartialEq)]
pub enum ModValue {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(String),
}

/// 一次调用实参（Kotlin `ModCallArg`；`isolatedArgs` 只用到这三个字段）。
#[derive(Debug, Clone, PartialEq)]
pub struct ModCallArg {
    pub is_string: bool,
    pub int_value: i64,
    pub str_value: String,
}

impl ModCallArg {
    pub fn int(is_string: bool, int_value: i64, str_value: impl Into<String>) -> Self {
        Self {
            is_string,
            int_value,
            str_value: str_value.into(),
        }
    }
}

/// Hook 处理器只读/可写上下文（Kotlin `HookContext`）。
#[derive(Debug, Clone)]
pub struct HookContext {
    pub package_id: String,
    pub target_key: String,
    pub phase: HookPhase,
    pub args: Vec<ModCallArg>,
    pub declared_arity: usize,
    pub return_value: Option<ModValue>,
}

/// Hook 处理器（Kotlin `HookHandler.onHook`）；返回 `Err` 计为处理器失败并隔离。
pub type HookHandler = Box<dyn FnMut(&mut HookContext) -> Result<HookResult, String>>;

/// 一条 hook 槽（`HookPipeline.kt:472`）。
#[derive(Debug, Clone, PartialEq)]
pub struct HookSlot {
    pub target_key: String,
    pub package_id: String,
    pub phase: HookPhase,
    pub priority: i32,
    pub order: usize,
    pub may_mutate_args: bool,
    pub may_mutate_return: bool,
    pub run_on_failure: bool,
    pub continue_on_handler_failure: bool,
    pub declared_target_key: String,
}

/// 处理器失败记录（`HookPipeline.kt:486`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HookFailure {
    pub package_id: String,
    pub target_key: String,
    pub phase: HookPhase,
    pub cause: String,
}

/// 一次带 hook 调用的终局（`HookPipeline.kt:494`）。
#[derive(Debug, Clone)]
pub struct HookOutcome {
    pub return_value: Option<ModValue>,
    pub original_ran: bool,
    pub replaced: bool,
    pub failures: Vec<HookFailure>,
    /// 整条 hook 链执行后的实参（只有 may_mutate_args 槽的修改会回流）。
    pub args: Vec<ModCallArg>,
}

/// 只读投影行（mod-api `HookRegistration` 引擎侧单源，`HookPipeline.kt:188`）。
#[derive(Debug, Clone, PartialEq)]
pub struct HookRegistrationView {
    pub function_key: String,
    pub kind: HookPhase,
    pub priority: i32,
    pub package_id: String,
    pub declared_target_key: String,
}

/// 绑定句柄（Kotlin `Registration`）；`unregister` 按 token 身份移除。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HookRegistration {
    key: BindingKey,
    token: u64,
}

/// selector 声明身份（`HookPipeline.kt:623` `SelectorClaim`）。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SelectorClaim {
    pub package_id: String,
    pub phase: HookPhase,
    pub selector: String,
}

/// 装配期 hook 声明 DTO（patch `DeclaredHook` 的本 crate 最小承载）。
#[derive(Debug, Clone)]
pub struct DeclaredHook {
    pub package_id: String,
    /// 原始目标键（精确函数键或含 `*`/`?` 的 selector 原文）。
    pub target_key: String,
    pub phase: HookPhase,
    pub priority: i32,
    pub may_mutate_args: bool,
    pub may_mutate_return: bool,
    pub run_on_failure: bool,
    pub continue_on_handler_failure: bool,
    pub allow_empty: bool,
}

// ===== 诊断注入 =====

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HookDiagOutcome {
    Ok,
    Failed,
    Rejected,
}

#[derive(Debug, Clone)]
pub struct HookDiagRecord {
    pub target_key: String,
    pub package_id: Option<String>,
    pub outcome: HookDiagOutcome,
    pub reason_code: String,
    pub detail: Option<String>,
}

/// HOOK 诊断 sink（宿主桥接到 `RuntimeDiagnostics`；本 crate 无该类型）。
pub trait HookDiagnostics {
    fn record_hook(&self, rec: HookDiagRecord);
}

// ===== 错误 =====

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HookError {
    SlotNotDeclared(String),
    DuplicateBinding(String),
    SelectorInvalid(String),
    SelectorUnbound(String),
    SelectorSlotMissing(String),
    SelectorTooManyMatches { selector: String, count: usize, max: usize },
    DepthExceeded { depth: usize, max: usize },
    OriginalFailed { cause: String, failures: Vec<HookFailure> },
}

impl std::fmt::Display for HookError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            HookError::SlotNotDeclared(s) => write!(f, "hook 槽未声明：{s}"),
            HookError::DuplicateBinding(s) => write!(f, "hook 处理器重复绑定：{s}"),
            HookError::SelectorInvalid(s) => write!(f, "hook selector 非法：{s}"),
            HookError::SelectorUnbound(s) => write!(f, "hook selector 未绑定：{s}"),
            HookError::SelectorSlotMissing(s) => write!(f, "hook selector 展开键缺槽：{s}"),
            HookError::SelectorTooManyMatches { selector, count, max } => {
                write!(f, "hook selector {selector} 命中 {count} 键，超过上限 {max}")
            }
            HookError::DepthExceeded { depth, max } => {
                write!(f, "hook 派发深度越界：depth={depth} max={max}")
            }
            HookError::OriginalFailed { cause, failures } => write!(
                f,
                "原函数执行失败：{cause}（此前 hook 失败 {} 条）",
                failures.len()
            ),
        }
    }
}

impl std::error::Error for HookError {}

// ===== 管线 =====

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct BindingKey {
    target_key: String,
    phase: HookPhase,
    package_id: String,
}

/// 派发深度默认上限（装配侧可覆盖）。TODO(verify): 对齐 Kotlin `DispatchDepthGuard.DEFAULT_MAX_DEPTH` 实测值。
pub const DEFAULT_MAX_DEPTH: usize = 32;
const DEFAULT_MAX_MATCHES: usize = 1000; // TODO(verify): 对齐 HookTargetExpansion.DEFAULT_MAX_MATCHES
const REASON_DEPTH_EXCEEDED: &str = "DEPTH_EXCEEDED";
const REASON_HANDLER_THREW: &str = "HANDLER_THREW";
const REASON_SLOT_RETIRED: &str = "HANDLER_THREW_SLOT_RETIRED";
const REASON_UNREGISTERED: &str = "UNREGISTERED_SLOT";

/// 函数 Hook 执行引擎（`HookPipeline.kt:70`）。
pub struct HookPipeline {
    slots_by_target: HashMap<String, Vec<HookSlot>>,
    handlers: HashMap<BindingKey, (u64, HookHandler)>,
    retired_slots: HashSet<BindingKey>,
    next_token: u64,
    diagnostics: Option<Box<dyn HookDiagnostics>>,
    budget: Option<ModHandlerBudget>,
    timing: Option<ModTimingLedger>,
    clock: Rc<dyn Fn() -> u64>,
    depth: usize,
    max_depth: usize,
    selector_catalog: Option<Vec<String>>,
    empty_selector_claims: HashSet<SelectorClaim>,
}

impl HookPipeline {
    /// 从已展开槽表构建（装配期 `HookTargetExpansion` 之后的入口；槽表已按目标字典序+priority/order 排好）。
    pub fn from_slots(
        slots: Vec<HookSlot>,
        diagnostics: Option<Box<dyn HookDiagnostics>>,
        max_depth: usize,
        universe: Option<&HashSet<String>>,
        empty_claims: HashSet<SelectorClaim>,
    ) -> Self {
        let mut grouped: HashMap<String, Vec<HookSlot>> = HashMap::new();
        for slot in slots {
            grouped.entry(slot.target_key.clone()).or_default().push(slot);
        }
        for list in grouped.values_mut() {
            list.sort_by(|a, b| (a.priority, a.order).cmp(&(b.priority, b.order)));
        }
        let catalog = universe.map(|u| {
            let mut v: Vec<String> = u.iter().map(|k| canonical_key(k)).filter(|k| !k.is_empty()).collect();
            v.sort();
            v.dedup();
            v
        });
        Self {
            slots_by_target: grouped,
            handlers: HashMap::new(),
            retired_slots: HashSet::new(),
            next_token: 1,
            diagnostics,
            budget: None,
            timing: None,
            clock: Rc::new(crate::util::clock_nanos),
            depth: 0,
            max_depth: max_depth.max(1),
            selector_catalog: catalog,
            empty_selector_claims: empty_claims,
        }
    }

    /// 从声明快照构建（`HookPipeline.kt:526` `of`）：精确键原样成槽，selector 按 universe 展开。
    pub fn of_declarations(
        declarations: Vec<DeclaredHook>,
        diagnostics: Option<Box<dyn HookDiagnostics>>,
        max_depth: usize,
        universe: Option<&HashSet<String>>,
    ) -> Result<Self, HookError> {
        let mut slots: Vec<HookSlot> = Vec::new();
        let mut empty_claims: HashSet<SelectorClaim> = HashSet::new();
        for (order, d) in declarations.into_iter().enumerate() {
            let raw = d.target_key.trim().to_string();
            if raw.is_empty() {
                continue;
            }
            validate_selector(&raw)?;
            let has_wildcard = has_wildcard(&raw);
            if has_wildcard {
                if d.allow_empty {
                    empty_claims.insert(SelectorClaim {
                        package_id: d.package_id.clone(),
                        phase: d.phase,
                        selector: canonical_key(&raw),
                    });
                }
                let catalog = universe.ok_or_else(|| {
                    HookError::SelectorUnbound(format!(
                        "{} 含通配符但未注入 universe（selector 声明 fail-closed）",
                        raw
                    ))
                })?;
                let pattern = canonical_key(&raw);
                let mut hits: Vec<String> = catalog
                    .iter()
                    .map(|k| canonical_key(k))
                    .filter(|k| !k.is_empty() && selector_matches(&pattern, k))
                    .collect();
                hits.sort();
                hits.dedup();
                if hits.len() > DEFAULT_MAX_MATCHES {
                    return Err(HookError::SelectorTooManyMatches {
                        selector: raw,
                        count: hits.len(),
                        max: DEFAULT_MAX_MATCHES,
                    });
                }
                for hit in hits {
                    slots.push(HookSlot {
                        target_key: hit,
                        package_id: d.package_id.clone(),
                        phase: d.phase,
                        priority: d.priority,
                        order,
                        may_mutate_args: d.may_mutate_args,
                        may_mutate_return: d.may_mutate_return,
                        run_on_failure: d.run_on_failure,
                        continue_on_handler_failure: d.continue_on_handler_failure,
                        declared_target_key: raw.clone(),
                    });
                }
            } else {
                let key = canonical_key(&raw);
                slots.push(HookSlot {
                    target_key: key.clone(),
                    package_id: d.package_id.clone(),
                    phase: d.phase,
                    priority: d.priority,
                    order,
                    may_mutate_args: d.may_mutate_args,
                    may_mutate_return: d.may_mutate_return,
                    run_on_failure: d.run_on_failure,
                    continue_on_handler_failure: d.continue_on_handler_failure,
                    declared_target_key: key,
                });
            }
        }
        Ok(Self::from_slots(slots, diagnostics, max_depth, universe, empty_claims))
    }

    pub fn with_budget(mut self, budget: ModHandlerBudget) -> Self {
        self.budget = Some(budget);
        self
    }
    pub fn with_timing(mut self, timing: ModTimingLedger) -> Self {
        self.timing = Some(timing);
        self
    }
    pub fn with_clock(mut self, clock: Rc<dyn Fn() -> u64>) -> Self {
        self.clock = clock;
        self
    }

    pub fn slots_of(&self, target_key: &str) -> Vec<HookSlot> {
        self.slots_by_target
            .get(&canonical_key(target_key))
            .cloned()
            .unwrap_or_default()
    }

    pub fn has_hooks(&self, target_key: &str) -> bool {
        !self.slots_of(target_key).is_empty()
    }

    /// 全部已声明槽只读投影（`HookPipeline.kt:188`）。
    pub fn registrations(&self) -> Vec<HookRegistrationView> {
        let mut rows: Vec<HookRegistrationView> = self
            .slots_by_target
            .values()
            .flatten()
            .map(|s| HookRegistrationView {
                function_key: s.target_key.clone(),
                kind: s.phase,
                priority: s.priority,
                package_id: s.package_id.clone(),
                declared_target_key: s.declared_target_key.clone(),
            })
            .collect();
        rows.sort_by(|a, b| {
            (
                &a.function_key,
                a.priority,
                a.kind.name(),
                &a.package_id,
                &a.declared_target_key,
            )
                .cmp(&(
                    &b.function_key,
                    b.priority,
                    b.kind.name(),
                    &b.package_id,
                    &b.declared_target_key,
                ))
        });
        rows
    }

    pub fn declared_target_key_of(
        &self,
        target_key: &str,
        phase: HookPhase,
        package_id: &str,
    ) -> Option<String> {
        self.slots_of(target_key)
            .into_iter()
            .find(|s| s.phase == phase && s.package_id == package_id)
            .map(|s| s.declared_target_key)
    }

    pub fn is_slot_retired(&self, target_key: &str, phase: HookPhase, package_id: &str) -> bool {
        self.retired_slots.contains(&BindingKey {
            target_key: canonical_key(target_key),
            phase,
            package_id: package_id.to_string(),
        })
    }

    pub fn retired_slot_count(&self) -> usize {
        self.retired_slots.len()
    }

    /// 本包当前绑定数与已退槽数（`HookPipeline.kt:140`）。
    pub fn binding_counts_of(&self, package_id: &str) -> (usize, usize) {
        let bound = self
            .handlers
            .keys()
            .filter(|k| k.package_id == package_id)
            .count();
        let retired = self
            .retired_slots
            .iter()
            .filter(|k| k.package_id == package_id)
            .count();
        (bound, retired)
    }

    /// 绑定处理器到已声明槽（`HookPipeline.kt:208`）；未声明/重复绑定拒绝。
    pub fn bind(
        &mut self,
        target_key: &str,
        phase: HookPhase,
        package_id: &str,
        handler: HookHandler,
    ) -> Result<HookRegistration, HookError> {
        let key = canonical_key(target_key);
        let slot = self
            .slots_of(&key)
            .into_iter()
            .find(|s| s.phase == phase && s.package_id == package_id)
            .ok_or_else(|| {
                self.record_hook(
                    &key,
                    Some(package_id),
                    HookDiagOutcome::Rejected,
                    REASON_UNREGISTERED,
                    Some(format!("phase={}", phase.name())),
                );
                HookError::SlotNotDeclared(format!("{key}/{}/{package_id}", phase.name()))
            })?;
        let binding = BindingKey {
            target_key: slot.target_key.clone(),
            phase,
            package_id: package_id.to_string(),
        };
        if self.handlers.contains_key(&binding) {
            return Err(HookError::DuplicateBinding(format!(
                "{}/{}/{package_id}",
                slot.target_key,
                phase.name()
            )));
        }
        let token = self.next_token;
        self.next_token += 1;
        self.handlers.insert(binding.clone(), (token, handler));
        self.retired_slots.remove(&binding);
        Ok(HookRegistration { key: binding, token })
    }

    pub fn unregister(&mut self, registration: &HookRegistration) {
        if let Some((token, _)) = self.handlers.get(&registration.key) {
            if *token == registration.token {
                self.handlers.remove(&registration.key);
            }
        }
        self.retired_slots.remove(&registration.key);
    }

    /// selector 多键原子绑定（对应 Kotlin `HookPipeline.bindSelector`，`HookPipeline.kt:588`）。
    ///
    /// Rust 下单个 `Box<dyn FnMut>` 无法 Clone 到多个展开键，故以处理器工厂逐键产出；
    /// 先整轮校验所有展开键都有本包本相位槽，再逐键 `bind`，任一失败回滚已绑（原子性）。
    /// 零命中 + 声明 `allowEmpty` ⇒ 返回空句柄（no-op）；否则 `SelectorUnbound`。
    pub fn bind_selector_factory<F>(
        &mut self,
        selector: &str,
        phase: HookPhase,
        package_id: &str,
        mut factory: F,
    ) -> Result<Vec<HookRegistration>, HookError>
    where
        F: FnMut(&str) -> HookHandler,
    {
        validate_selector(selector)?;
        let canonical_selector = canonical_key(selector);
        let hits = self.selector_hits(&canonical_selector);
        if hits.is_empty() {
            let claim = SelectorClaim {
                package_id: package_id.to_string(),
                phase,
                selector: canonical_selector.clone(),
            };
            if self.empty_selector_claims.contains(&claim) {
                return Ok(Vec::new());
            }
            return Err(HookError::SelectorUnbound(selector_unbound_message(
                selector,
                phase,
                package_id,
                self.selector_catalog.as_deref(),
            )));
        }
        for key in &hits {
            let has_slot = self
                .slots_of(key)
                .iter()
                .any(|s| s.phase == phase && s.package_id == package_id);
            if !has_slot {
                return Err(HookError::SelectorSlotMissing(format!(
                    "{key}/{}/{package_id}（selector \"{selector}\"）",
                    phase.name()
                )));
            }
        }
        let mut bound: Vec<HookRegistration> = Vec::with_capacity(hits.len());
        for key in &hits {
            match self.bind(key, phase, package_id, factory(key)) {
                Ok(reg) => bound.push(reg),
                Err(e) => {
                    for reg in bound.iter().rev() {
                        self.unregister(reg);
                    }
                    return Err(e);
                }
            }
        }
        Ok(bound)
    }

    fn selector_hits(&self, canonical_selector: &str) -> Vec<String> {
        let Some(catalog) = self.selector_catalog.as_deref() else {
            return Vec::new();
        };
        let prefix = literal_prefix(canonical_selector);
        catalog
            .iter()
            .filter(|k| k.starts_with(&prefix) && selector_matches(canonical_selector, k))
            .cloned()
            .collect()
    }

    /// 执行一次带 hook 的调用（`HookPipeline.kt:255`）。
    /// `original` 是 dispatch 解析出的目标函数体；其 `Err` 不被吞（先补跑失败后缀再上抛）。
    pub fn dispatch<F>(
        &mut self,
        target_key: &str,
        args: &[ModCallArg],
        declared_arity: Option<usize>,
        mut original: F,
    ) -> Result<HookOutcome, HookError>
    where
        F: FnMut(&mut [ModCallArg]) -> Result<Option<ModValue>, String>,
    {
        self.depth += 1;
        if self.depth > self.max_depth {
            self.depth -= 1;
            self.record_hook(
                target_key,
                None,
                HookDiagOutcome::Failed,
                REASON_DEPTH_EXCEEDED,
                Some(format!("depth={};maxDepth={}", self.depth + 1, self.max_depth)),
            );
            return Err(HookError::DepthExceeded {
                depth: self.depth + 1,
                max: self.max_depth,
            });
        }
        let mut current_args = args.to_vec();
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            self.dispatch_inner(target_key, &mut current_args, declared_arity, &mut original)
        }));
        self.depth -= 1;
        match result {
            Ok(outcome) => outcome,
            Err(payload) => std::panic::resume_unwind(payload),
        }
    }

    fn dispatch_inner<F>(
        &mut self,
        target_key: &str,
        args: &mut [ModCallArg],
        declared_arity: Option<usize>,
        original: &mut F,
    ) -> Result<HookOutcome, HookError>
    where
        F: FnMut(&mut [ModCallArg]) -> Result<Option<ModValue>, String>,
    {
        let arity = declared_arity.unwrap_or(args.len());
        let slots = self.slots_of(target_key);
        if slots.is_empty() {
            let value = original(args).map_err(|cause| HookError::OriginalFailed {
                cause,
                failures: Vec::new(),
            })?;
            return Ok(HookOutcome {
                return_value: value,
                original_ran: true,
                replaced: false,
                failures: Vec::new(),
                args: args.to_vec(),
            });
        }

        // 收集本拍绑定（跳过已撤销槽）；快照隔离：派发期间 bind/unbind 不影响本轮。
        let mut bound: Vec<(HookSlot, BindingKey)> = Vec::new();
        for slot in &slots {
            let key = BindingKey {
                target_key: slot.target_key.clone(),
                phase: slot.phase,
                package_id: slot.package_id.clone(),
            };
            if self.retired_slots.contains(&key) {
                continue;
            }
            if self.handlers.contains_key(&key) {
                bound.push((slot.clone(), key));
            }
        }
        if bound.is_empty() {
            let value = original(args).map_err(|cause| HookError::OriginalFailed {
                cause,
                failures: Vec::new(),
            })?;
            return Ok(HookOutcome {
                return_value: value,
                original_ran: true,
                replaced: false,
                failures: Vec::new(),
                args: args.to_vec(),
            });
        }

        let mut failures: Vec<HookFailure> = Vec::new();

        // ---- Prefix ----
        let mut skip_original = false;
        for (slot, key) in &bound {
            if slot.phase != HookPhase::Prefix {
                continue;
            }
            let mut ctx = self.build_context(slot, args, arity, None);
            let outcome = self.invoke_handler(slot, key, &mut ctx);
            let outcome = self.accept_handler_args(slot, &mut ctx, args, outcome);
            match outcome {
                Ok(HookResult::Continue) => {}
                Ok(HookResult::Replace(value)) => {
                    return Ok(HookOutcome {
                        return_value: Some(value),
                        original_ran: false,
                        replaced: true,
                        failures,
                        args: args.to_vec(),
                    });
                }
                Ok(HookResult::SkipOriginal) => skip_original = true,
                Err(cause) => self.handle_handler_failure(slot, key, cause, &mut failures),
            }
        }

        // ---- 原函数 ----
        let mut return_value: Option<ModValue> = None;
        let mut original_ran = false;
        if !skip_original {
            match original(args) {
                Ok(v) => {
                    return_value = v;
                    original_ran = true;
                }
                Err(cause) => {
                    self.run_failure_postfix(&bound, args, arity, &mut failures);
                    return Err(HookError::OriginalFailed { cause, failures });
                }
            }
        }

        // ---- Postfix ----
        let mut current = return_value;
        let mut replaced = false;
        for (slot, key) in &bound {
            if slot.phase != HookPhase::Postfix {
                continue;
            }
            let mut ctx = self.build_context(slot, args, arity, current.clone());
            let outcome = self.invoke_handler(slot, key, &mut ctx);
            let outcome = self.accept_handler_args(slot, &mut ctx, args, outcome);
            match outcome {
                Ok(HookResult::Continue) => {
                    if slot.may_mutate_return {
                        current = ctx.return_value;
                    }
                }
                Ok(HookResult::Replace(value)) => {
                    current = Some(value);
                    replaced = true;
                    break;
                }
                Ok(HookResult::SkipOriginal) => {}
                Err(cause) => self.handle_handler_failure(slot, key, cause, &mut failures),
            }
        }

        Ok(HookOutcome {
            return_value: current,
            original_ran,
            replaced,
            failures,
            args: args.to_vec(),
        })
    }

    /// 只有声明 may_mutate_args 且处理器成功返回的槽，才把实参修改回写到调用链；
    /// 未授权槽/失败处理器即使改了 ctx.args 也一律丢弃。
    fn accept_handler_args(
        &self,
        slot: &HookSlot,
        ctx: &mut HookContext,
        args: &mut [ModCallArg],
        outcome: Result<HookResult, String>,
    ) -> Result<HookResult, String> {
        let outcome = outcome?;
        if slot.may_mutate_args {
            if ctx.args.len() != args.len() {
                return Err(format!(
                    "handler changed arg count {} -> {} (may_mutate_args allows value edits only)",
                    args.len(),
                    ctx.args.len()
                ));
            }
            args.clone_from_slice(&ctx.args);
        }
        Ok(outcome)
    }

    fn build_context(
        &self,
        slot: &HookSlot,
        args: &[ModCallArg],
        arity: usize,
        return_value: Option<ModValue>,
    ) -> HookContext {
        // 未声明 mayMutateArgs 时逐槽克隆实参（改不回流）；声明了的直接给克隆副本（Rust 所有权下不回传调用方）。
        let isolated: Vec<ModCallArg> = args.to_vec();
        HookContext {
            package_id: slot.package_id.clone(),
            target_key: slot.target_key.clone(),
            phase: slot.phase,
            args: isolated,
            declared_arity: arity,
            return_value,
        }
    }

    fn invoke_handler(
        &mut self,
        slot: &HookSlot,
        key: &BindingKey,
        ctx: &mut HookContext,
    ) -> Result<HookResult, String> {
        let t0 = (self.clock)();
        let result = if let Some((_, handler)) = self.handlers.get_mut(key) {
            handler(ctx)
        } else {
            Err("handler missing".to_string())
        };
        let elapsed = (self.clock)().saturating_sub(t0);
        let mut diag = self.diagnostics.as_mut();
        if let Some(budget) = self.budget.as_mut() {
            let op = format!("{}.{}", slot.target_key, slot.phase.name());
            budget.observe(&slot.package_id, &op, elapsed, |p, o, e, th| {
                if let Some(d) = diag.as_deref_mut() {
                    d.record_hook(HookDiagRecord {
                        target_key: slot.target_key.clone(),
                        package_id: Some(p.to_string()),
                        outcome: HookDiagOutcome::Ok,
                        reason_code: REASON_SLOW.to_string(),
                        detail: Some(format!("op={o};elapsed={e};threshold={th}")),
                    });
                }
            });
        }
        if let Some(timing) = self.timing.as_mut() {
            timing.record(
                &slot.package_id,
                &format!("hook.{}.{}", slot.target_key, slot.phase.name()),
                elapsed as i64,
            );
        }
        result
    }

    fn handle_handler_failure(
        &mut self,
        slot: &HookSlot,
        key: &BindingKey,
        cause: String,
        failures: &mut Vec<HookFailure>,
    ) {
        failures.push(HookFailure {
            package_id: slot.package_id.clone(),
            target_key: slot.target_key.clone(),
            phase: slot.phase,
            cause: cause.clone(),
        });
        self.record_hook(
            &slot.target_key,
            Some(&slot.package_id),
            HookDiagOutcome::Failed,
            REASON_HANDLER_THREW,
            Some(cause),
        );
        if slot.continue_on_handler_failure {
            return;
        }
        if !self.retired_slots.insert(key.clone()) {
            return;
        }
        self.handlers.remove(key);
        self.record_hook(
            &slot.target_key,
            Some(&slot.package_id),
            HookDiagOutcome::Rejected,
            REASON_SLOT_RETIRED,
            Some("处理器首次抛异常，槽已撤销（continueOnHandlerFailure=false）".to_string()),
        );
    }

    fn run_failure_postfix(
        &mut self,
        bound: &[(HookSlot, BindingKey)],
        args: &[ModCallArg],
        arity: usize,
        failures: &mut Vec<HookFailure>,
    ) {
        for (slot, key) in bound {
            if slot.phase != HookPhase::Postfix || !slot.run_on_failure {
                continue;
            }
            if self.retired_slots.contains(key) {
                continue;
            }
            let mut ctx = self.build_context(slot, args, arity, None);
            if let Err(cause) = self.invoke_handler(slot, key, &mut ctx) {
                self.handle_handler_failure(slot, key, cause, failures);
            }
        }
    }

    fn record_hook(
        &self,
        target_key: &str,
        package_id: Option<&str>,
        outcome: HookDiagOutcome,
        reason_code: &str,
        detail: Option<String>,
    ) {
        if let Some(diag) = self.diagnostics.as_ref() {
            diag.record_hook(HookDiagRecord {
                target_key: target_key.to_string(),
                package_id: package_id.map(str::to_string),
                outcome,
                reason_code: reason_code.to_string(),
                detail,
            });
        }
    }
}

// ===== selector glob / 消息（同口径最小实现） =====

fn canonical_key(key: &str) -> String {
    crate::util::canonical_key(key)
}

fn has_wildcard(s: &str) -> bool {
    s.contains('*') || s.contains('?')
}

fn validate_selector(selector: &str) -> Result<(), HookError> {
    let s = selector.trim();
    if s.is_empty() {
        return Err(HookError::SelectorInvalid("selector 为空".to_string()));
    }
    if s.chars().any(|c| !c.is_ascii_alphanumeric() && !matches!(c, '*' | '?' | '_' | '.' | ':' | '-' | '/')) {
        return Err(HookError::SelectorInvalid(format!("selector 含非法字符：{selector}")));
    }
    Ok(())
}

fn literal_prefix(pattern: &str) -> String {
    pattern
        .chars()
        .take_while(|c| *c != '*' && *c != '?')
        .collect()
}

/// 通配匹配：`*` 匹配任意序列，`?` 匹配单个字符（大写归一后比较）。
fn selector_matches(pattern: &str, key: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let k: Vec<char> = key.chars().collect();
    let (np, nk) = (p.len(), k.len());
    let mut dp = vec![vec![false; nk + 1]; np + 1];
    dp[0][0] = true;
    for i in 1..=np {
        if p[i - 1] == '*' {
            dp[i][0] = dp[i - 1][0];
        }
        for j in 1..=nk {
            if p[i - 1] == '*' {
                dp[i][j] = dp[i - 1][j] || dp[i][j - 1];
            } else if p[i - 1] == '?' || p[i - 1] == k[j - 1] {
                dp[i][j] = dp[i - 1][j - 1];
            }
        }
    }
    dp[np][nk]
}

fn selector_unbound_message(
    selector: &str,
    phase: HookPhase,
    package_id: &str,
    catalog: Option<&[String]>,
) -> String {
    let hint = match catalog {
        None => String::new(),
        Some(cat) => {
            let nearest = suggest(selector, cat);
            if nearest.is_empty() {
                String::new()
            } else {
                format!("；最接近的候选：{}", nearest.join(", "))
            }
        }
    };
    format!(
        "hook selector 未绑定：\"{selector}\"（来自 {package_id}，相位 {}）：Manifest.hooks 未声明该 selector（同一 universe 下展开命中 0 个键；零命中要合法须声明 allowEmpty=true）{hint}",
        phase.name()
    )
}

/// 至多 3 个相近候选（字面前缀/包含优先，再按编辑距离排序）。TODO(verify): 对齐 HookTargetSelector.suggest。
fn suggest(selector: &str, catalog: &[String]) -> Vec<String> {
    let prefix = literal_prefix(&canonical_key(selector));
    let mut scored: Vec<(usize, String)> = catalog
        .iter()
        .filter(|k| k.starts_with(&prefix) || (!prefix.is_empty() && k.contains(&prefix)))
        .map(|k| (levenshtein(selector, k), k.clone()))
        .collect();
    scored.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    scored.into_iter().take(3).map(|(_, k)| k).collect()
}

fn levenshtein(a: &str, b: &str) -> usize {
    crate::util::levenshtein(a, b)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;

    fn slot(target: &str, phase: HookPhase, pkg: &str, priority: i32) -> HookSlot {
        HookSlot {
            target_key: target.to_string(),
            package_id: pkg.to_string(),
            phase,
            priority,
            order: 0,
            may_mutate_args: false,
            may_mutate_return: false,
            run_on_failure: false,
            continue_on_handler_failure: true,
            declared_target_key: target.to_string(),
        }
    }

    fn pipeline() -> HookPipeline {
        let slots = vec![
            slot("FOO", HookPhase::Prefix, "pkg", 0),
            slot("FOO", HookPhase::Postfix, "pkg", 0),
        ];
        HookPipeline::from_slots(slots, None, 32, None, HashSet::new())
    }

    #[test]
    fn prefix_postfix_order_and_replace_short_circuit() {
        let mut p = pipeline();
        let log = Rc::new(RefCell::new(Vec::new()));
        let l = log.clone();
        p.bind("FOO", HookPhase::Prefix, "pkg", Box::new(move |_ctx| {
            l.borrow_mut().push("pre");
            Ok(HookResult::Continue)
        }))
        .unwrap();
        let l2 = log.clone();
        p.bind("FOO", HookPhase::Postfix, "pkg", Box::new(move |_ctx| {
            l2.borrow_mut().push("post");
            Ok(HookResult::Continue)
        }))
        .unwrap();
        let outcome = p
            .dispatch("foo", &[], None, |_| Ok(Some(ModValue::Int(42))))
            .unwrap();
        assert_eq!(*log.borrow(), vec!["pre", "post"]);
        assert!(outcome.original_ran);
        assert_eq!(outcome.return_value, Some(ModValue::Int(42)));

        // Prefix Replace 立即返回，原函数与 Postfix 都不跑。
        let mut p2 = pipeline();
        let ran = Rc::new(RefCell::new(false));
        let r = ran.clone();
        p2.bind("FOO", HookPhase::Prefix, "pkg", Box::new(move |_ctx| {
            Ok(HookResult::Replace(ModValue::Str("hooked".into())))
        }))
        .unwrap();
        let out = p2
            .dispatch("FOO", &[], None, move |_| {
                *r.borrow_mut() = true;
                Ok(Some(ModValue::Int(1)))
            })
            .unwrap();
        assert!(!*ran.borrow());
        assert!(out.replaced);
        assert_eq!(out.return_value, Some(ModValue::Str("hooked".into())));
    }

    #[test]
    fn handler_failure_isolated_and_slot_retired() {
        let mut p = HookPipeline::from_slots(
            vec![slot("BAR", HookPhase::Prefix, "pkg", 0)],
            None,
            32,
            None,
            HashSet::new(),
        );
        p.bind("BAR", HookPhase::Prefix, "pkg", Box::new(|_ctx| {
            Err("boom".to_string())
        }))
        .unwrap();
        let out = p
            .dispatch("BAR", &[], None, |_| Ok(Some(ModValue::Int(1))))
            .unwrap();
        assert_eq!(out.failures.len(), 1);
        assert!(out.original_ran);
        assert_eq!(p.retired_slot_count(), 0); // 默认 continueOnHandlerFailure=true

        // continueOnHandlerFailure=false：首次异常后撤槽。
        let mut s = slot("BAZ", HookPhase::Prefix, "pkg", 0);
        s.continue_on_handler_failure = false;
        let mut p2 = HookPipeline::from_slots(vec![s], None, 32, None, HashSet::new());
        p2.bind("BAZ", HookPhase::Prefix, "pkg", Box::new(|_ctx| {
            Err("boom".to_string())
        }))
        .unwrap();
        let _ = p2.dispatch("BAZ", &[], None, |_| Ok(Some(ModValue::Int(1)))).unwrap();
        assert_eq!(p2.retired_slot_count(), 1);
        assert!(p2.is_slot_retired("BAZ", HookPhase::Prefix, "pkg"));
        // 重新 bind 解除撤销。
        p2.bind("BAZ", HookPhase::Prefix, "pkg", Box::new(|_ctx| Ok(HookResult::Continue)))
            .unwrap();
        assert!(!p2.is_slot_retired("BAZ", HookPhase::Prefix, "pkg"));
    }

    #[test]
    fn skip_original_runs_postfix() {
        let mut p = pipeline();
        let post_ran = Rc::new(RefCell::new(false));
        let pr = post_ran.clone();
        p.bind("FOO", HookPhase::Prefix, "pkg", Box::new(|_ctx| {
            Ok(HookResult::SkipOriginal)
        }))
        .unwrap();
        p.bind("FOO", HookPhase::Postfix, "pkg", Box::new(move |_ctx| {
            *pr.borrow_mut() = true;
            Ok(HookResult::Continue)
        }))
        .unwrap();
        let original_ran = Rc::new(RefCell::new(false));
        let or = original_ran.clone();
        let out = p
            .dispatch("FOO", &[], None, move |_| {
                *or.borrow_mut() = true;
                Ok(Some(ModValue::Int(1)))
            })
            .unwrap();
        assert!(!*original_ran.borrow());
        assert!(*post_ran.borrow());
        assert!(!out.original_ran);
    }

    #[test]
    fn selector_glob_and_allow_empty_atomic() {
        let universe: HashSet<String> = ["FOO", "BAR", "BAZ"].iter().map(|s| s.to_string()).collect();
        let decls = vec![DeclaredHook {
            package_id: "pkg".to_string(),
            target_key: "B*".to_string(),
            phase: HookPhase::Prefix,
            priority: 0,
            may_mutate_args: false,
            may_mutate_return: false,
            run_on_failure: false,
            continue_on_handler_failure: true,
            allow_empty: false,
        }];
        let p = HookPipeline::of_declarations(decls, None, 32, Some(&universe)).unwrap();
        assert_eq!(p.slots_of("BAR").len(), 1);
        assert_eq!(p.slots_of("BAZ").len(), 1);
        assert_eq!(p.slots_of("FOO").len(), 0);

        // 零命中 + allowEmpty ⇒ 空绑定句柄（no-op）。
        let decls2 = vec![DeclaredHook {
            package_id: "pkg".to_string(),
            target_key: "ZZ*".to_string(),
            phase: HookPhase::Prefix,
            priority: 0,
            may_mutate_args: false,
            may_mutate_return: false,
            run_on_failure: false,
            continue_on_handler_failure: true,
            allow_empty: true,
        }];
        let mut p2 = HookPipeline::of_declarations(decls2, None, 32, Some(&universe)).unwrap();
        let regs = p2
            .bind_selector_factory("ZZ*", HookPhase::Prefix, "pkg", |_| {
                Box::new(|_ctx| Ok(HookResult::Continue))
            })
            .unwrap();
        assert!(regs.is_empty());
    }

    #[test]
    fn only_declared_mutators_propagate_prefix_args_to_original_and_postfix() {
        for allowed in [false, true] {
            let mut prefix = slot("FOO", HookPhase::Prefix, "pkg", 0);
            prefix.may_mutate_args = allowed;
            let mut p = HookPipeline::from_slots(vec![prefix], None, 32, None, HashSet::new());
            p.bind("FOO", HookPhase::Prefix, "pkg", Box::new(|ctx| {
                ctx.args[0].int_value = 99;
                Ok(HookResult::Continue)
            }))
            .unwrap();
            let seen = Rc::new(RefCell::new(-1));
            let sink = seen.clone();
            let out = p
                .dispatch(
                    "FOO",
                    &[ModCallArg::int(false, 1, "")],
                    None,
                    move |args| {
                        *sink.borrow_mut() = args[0].int_value;
                        Ok(Some(ModValue::Int(1)))
                    },
                )
                .unwrap();
            let expected = if allowed { 99 } else { 1 };
            assert_eq!(*seen.borrow(), expected);
            assert_eq!(out.args[0].int_value, expected);
        }
    }

    #[test]
    fn registration_projection_breaks_equal_primary_tuples_by_declared_key() {
        let mut b = slot("FOO", HookPhase::Prefix, "pkg", 0);
        b.declared_target_key = "B".into();
        b.target_key = "FOO".into();
        let mut a = b.clone();
        a.declared_target_key = "A".into();
        let p = HookPipeline::from_slots(vec![b, a], None, 32, None, HashSet::new());
        let keys: Vec<_> = p.registrations().into_iter().map(|r| r.declared_target_key).collect();
        assert_eq!(keys, vec!["A", "B"]);
    }

    #[test]
    fn original_failure_retains_prior_hook_failures() {
        let mut p = HookPipeline::from_slots(
            vec![slot("FOO", HookPhase::Prefix, "pkg", 0)],
            None,
            32,
            None,
            HashSet::new(),
        );
        p.bind("FOO", HookPhase::Prefix, "pkg", Box::new(|_| Err("hook-boom".into())))
            .unwrap();
        let err = p
            .dispatch("FOO", &[], None, |_| Err("original-boom".into()))
            .unwrap_err();
        match err {
            HookError::OriginalFailed { cause, failures } => {
                assert_eq!(cause, "original-boom");
                assert_eq!(failures.len(), 1);
                assert_eq!(failures[0].cause, "hook-boom");
            }
            other => panic!("unexpected error: {other:?}"),
        }
    }
}
