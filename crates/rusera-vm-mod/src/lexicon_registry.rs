//! Kotlin→Rust 移植：`mod/LexiconRegistry.kt`。
//!
//! 词库插排原语（ModDX-4 Lane M3-1，core 机制第一刀）：槽 → 加权池 + 防重复抽取
//! （Anti-Repeat Deck）。per-slot 词条池、加权不放回抽取、抽尽整栈重置。
//!
//! 范围裁定（`LexiconRegistry.kt:22-24`）：只落 core 纯机制；作者面 API、词条数据装载、
//! 百分号嵌套快速解析、Builtins 指令留给后续波。本类不依赖 mod-api，也不进 Builtins 注册面。
//!
//! 移植侧扩展，无 C# 对应物（era 原版与 1.824 反编译基线均无 mod 词库池概念；
//! 口径判例同 `GameTickDriver.kt:144`）：语义权威 = 本波契约判据 1–5。
//!
//! 随机源同源裁定（`LexiconRegistry.kt:29-33`）：只经 [`LexiconRng`] 单缝消费注入实例
//! （生产装配传 Sfmt19937 即同源；决策种子 → per-mod 派生流的装配归后续波）。
//! 禁 kotlin.random（AGENTS 铁律 4）；构造注入 ⇒ 同 seed 同序列可测。
//!
//! 抽取语义（判据 3，Anti-Repeat Deck）：
//! - 轮内不放回：同轮 n 条池前 n 抽两两不同；权重只决定先后概率，不改变「每轮每条恰好一次」；
//! - 抽尽整栈重置：抽走最后一条的瞬间牌堆恢复完整池（含全部权重），下一抽即新轮首抽；
//! - 牌堆顺序 = 条目落表顺序；[`LexiconRegistry::define`] 追加词条即重置该槽牌堆。
//!
//! 去重口径（判据 1）：同槽内 text 全局唯一，跨 define 也查重；重复 fail-closed，
//! 不静默覆盖/跳过。批量 define 原子：批内任一违规整批不落、牌堆不动。
//! 空集语义（判据 4）：未知 slot / 空池不抛——[`LexiconRegistry::entries`] 返回空、
//! [`LexiconRegistry::pick`] 返回 `Ok(None)`（不消费随机流）。
//!
//! 锚：`LexiconRegistry.kt:11-169`。

use std::collections::{HashMap, HashSet};

/// 词库随机源缝（`LexiconRegistry.kt:30` 的 `RandProvider.next`）。
///
/// 实现须返回 `[0, total_weight)` 内的非负整数；越界由注册表 fail-closed 拒绝。
pub trait LexiconRng {
    fn next(&self, total_weight: i64) -> i64;
}

/// 词库条目：`{text, weight}`（`LexiconRegistry.kt:11-16`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LexiconEntry {
    text: String,
    weight: i64,
}

impl LexiconEntry {
    /// 校验挂构造（fail-closed 单点）：weight ≥ 1、text 非空白（`LexiconRegistry.kt:12-15`）。
    pub fn new(text: impl Into<String>, weight: i64) -> Result<Self, LexiconError> {
        let text = text.into();
        if weight < 1 {
            return Err(LexiconError(format!(
                "词条 weight 必须 ≥ 1，实参={weight}（0/负权重 fail-closed 拒）"
            )));
        }
        if text.trim().is_empty() {
            return Err(LexiconError("词条 text 不能空白（fail-closed）".to_string()));
        }
        Ok(Self { text, weight })
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn weight(&self) -> i64 {
        self.weight
    }
}

/// 词库注册表错误（构造/批校验/随机源违约）；消息只进诊断，不被调用方解析。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LexiconError(pub String);

impl std::fmt::Display for LexiconError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl std::error::Error for LexiconError {}

/// 单槽词条池（`LexiconRegistry.kt:157-168`）。
#[derive(Debug, Default)]
struct LexPool {
    /// 完整池（落表序）。
    items: Vec<LexiconEntry>,
    /// 查重集（同槽 text 全局唯一）。
    texts: HashSet<String>,
    /// 未抽走的剩余条目（牌堆）。
    deck: Vec<LexiconEntry>,
    /// 牌堆耗尽触发的整栈重置次数（仅 drawWeighted 内耗尽计数；define 重置不计）。
    reshuffles: u64,
}

impl LexPool {
    /// 牌堆整栈恢复为完整池（抽尽重置 / define 追加共用同一口径，`LexiconRegistry.kt:164-167`）。
    fn rebuild_deck(&mut self) {
        self.deck.clear();
        self.deck.extend(self.items.iter().cloned());
    }
}

/// 词库插排注册表（`LexiconRegistry.kt:55-169`）；全部状态挂实例，无静态可变全局。
#[derive(Debug)]
pub struct LexiconRegistry<R: LexiconRng> {
    rng: R,
    pools: HashMap<String, LexPool>,
}

impl<R: LexiconRng> LexiconRegistry<R> {
    pub fn new(rng: R) -> Self {
        Self {
            rng,
            pools: HashMap::new(),
        }
    }

    /// 向 `slot` 追加词条（批量；空列表 = 空池占位，slot 先注册、词条后补；
    /// 对已有槽是 no-op——词条不动、牌堆不重置，`LexiconRegistry.kt:66-87`）。
    ///
    /// 校验先整批后落表（原子性）：批内任何一条违规，整批拒，不留半注册态。
    pub fn define(&mut self, slot: &str, entries: &[LexiconEntry]) -> Result<(), LexiconError> {
        if slot.trim().is_empty() {
            return Err(LexiconError("词库 slot 不能空白（fail-closed）".to_string()));
        }
        if entries.is_empty() {
            self.pools.entry(slot.to_string()).or_default();
            return Ok(());
        }
        // 只借用现有查重集；批内也用 &str，校验通过后仅在持久池落一份 owned key。
        let existing_texts = self.pools.get(slot).map(|p| &p.texts);
        let mut batch_texts: HashSet<&str> = HashSet::with_capacity(entries.len());
        for entry in entries {
            if !batch_texts.insert(entry.text.as_str()) {
                return Err(LexiconError(format!(
                    "词库批内 text 重复：slot={slot} text={}（fail-closed，不静默去重）",
                    entry.text
                )));
            }
            if existing_texts.is_some_and(|texts| texts.contains(entry.text.as_str())) {
                return Err(LexiconError(format!(
                    "词库同槽 text 重复：slot={slot} text={}（fail-closed，不覆盖不跳过）",
                    entry.text
                )));
            }
        }
        let pool = self.pools.entry(slot.to_string()).or_default();
        pool.items.extend(entries.iter().cloned());
        pool.texts.extend(entries.iter().map(|entry| entry.text.clone()));
        pool.rebuild_deck();
        Ok(())
    }

    /// 加权不放回抽取一条 text；未知 slot / 空池返回 `Ok(None)`（不抛、不消费随机流，
    /// `LexiconRegistry.kt:95-99`）。
    pub fn pick(&mut self, slot: &str) -> Result<Option<String>, LexiconError> {
        let Some(pool) = self.pools.get_mut(slot) else {
            return Ok(None);
        };
        if pool.items.is_empty() {
            return Ok(None);
        }
        Self::draw_weighted(&self.rng, pool).map(Some)
    }

    /// 满牌堆单抽：消费一次 rng 按累计游标取条、摘牌，摘空即整栈重置
    /// （`LexiconRegistry.kt:107-132`）。随机源越界 / 游标未命中 fail-closed 抛错。
    fn draw_weighted(rng: &R, pool: &mut LexPool) -> Result<String, LexiconError> {
        let total_weight = pool
            .deck
            .iter()
            .try_fold(0_i64, |sum, entry| sum.checked_add(entry.weight))
            .ok_or_else(|| LexiconError("词库总权重溢出 i64（fail-closed）".to_string()))?;
        let draw = rng.next(total_weight);
        if draw < 0 || draw >= total_weight {
            return Err(LexiconError(format!(
                "词库随机源越界：draw={draw} 不在 0..{}（fail-closed）",
                total_weight - 1
            )));
        }
        let mut cumulative = 0_i64;
        let mut chosen_index: Option<usize> = None;
        for (index, entry) in pool.deck.iter().enumerate() {
            cumulative = cumulative
                .checked_add(entry.weight)
                .ok_or_else(|| LexiconError("词库累计权重溢出 i64（fail-closed）".to_string()))?;
            if draw < cumulative {
                chosen_index = Some(index);
                break;
            }
        }
        let chosen_index = chosen_index.ok_or_else(|| {
            LexiconError(format!(
                "词库抽取未命中任何词条：draw={draw} total={total_weight}（fail-closed，随机源缝违约）"
            ))
        })?;
        let chosen = pool.deck.remove(chosen_index);
        if pool.deck.is_empty() {
            pool.deck.extend(pool.items.iter().cloned()); // 抽尽整栈重置
            pool.reshuffles += 1;
        }
        Ok(chosen.text)
    }

    /// 牌堆耗尽触发的整栈重置次数（只读）；未知 slot / 从未抽尽返回 0
    /// （`LexiconRegistry.kt:140`）。define 追加的 rebuild 不计入。
    pub fn reshuffle_count(&self, slot: &str) -> u64 {
        self.pools.get(slot).map(|p| p.reshuffles).unwrap_or(0)
    }

    /// 槽内全部 text（落表顺序快照）；未知 slot 返回空表（`LexiconRegistry.kt:143-144`）。
    pub fn entries(&self, slot: &str) -> Vec<String> {
        self.pools
            .get(slot)
            .map(|p| p.items.iter().map(|e| e.text.clone()).collect())
            .unwrap_or_default()
    }

    /// 摘除以 `prefix` 开头的全部槽（按包作用域整包清场，槽键 = `<packageId>/<slot>`）；
    /// 返回摘掉的槽数，幂等（`LexiconRegistry.kt:150-154`）。
    pub fn evict_prefix(&mut self, prefix: &str) -> usize {
        let doomed: Vec<String> = self
            .pools
            .keys()
            .filter(|k| k.starts_with(prefix))
            .cloned()
            .collect();
        for key in &doomed {
            self.pools.remove(key);
        }
        doomed.len()
    }
}
