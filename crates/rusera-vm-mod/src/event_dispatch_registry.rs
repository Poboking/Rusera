//! Kotlin→Rust 移植：`mod/EventDispatchRegistry.kt:42`（运行期事件处理器注册表，RT2 P1）。
//!
//! 事件成员链仍由构建期 `EventRegistry` 四桶视图唯一派生；本表只承载**运行期注册的处理器**，
//! 与 ERB 成员在同一桶位混排。四桶序 ONLY→PRI→NORMAL→LATER 与 SINGLE 截断语义归引擎派发，
//! 本表不含派发判定。ONLY 桶运行期拒绝（`EventDispatchRegistry.kt:198`）。
//!
//! Rust 适配：处理器以 `Box<dyn FnMut()>` 存储，`register` 返回带 id 的 [`EventRegistration`]
//! 句柄供 `unregister`；引擎派发侧用 [`EventDispatchRegistry::handlers_of`] 取 id 并经
//! [`EventDispatchRegistry::invoke_handler`] 调用（后续 ModEventWiring/ProcessRuntime 接线）。
//!
//! 锚：`EventDispatchRegistry.kt:42`（类）、`:99`（trigger）、`:123`（exists）、
//! `:168`（declare）、`:191`（register）、`:293`（最近候选编辑距离）。

use std::collections::{HashMap, HashSet};

/// 事件四桶（`EventBucket` ordinal 直接当桶位下标；ONLY 运行期禁注册）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EventBucket {
    /// 构建期旗标桶；运行期注册拒绝（执行完即终止整条链，`EventDispatchRegistry.kt:198`）。
    Only = 0,
    Pri = 1,
    Normal = 2,
    Later = 3,
}

impl EventBucket {
    pub fn ordinal(self) -> usize {
        self as usize
    }

    pub fn from_ordinal(index: usize) -> Option<Self> {
        match index {
            0 => Some(EventBucket::Only),
            1 => Some(EventBucket::Pri),
            2 => Some(EventBucket::Normal),
            3 => Some(EventBucket::Later),
            _ => None,
        }
    }
}

/// 注册句柄：`unregister` 按 (key, slot, id) 精确移除（`EventDispatchRegistry.kt:211`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventRegistration {
    pub key: String,
    pub slot: usize,
    pub id: u64,
}

/// 注册表错误（消息对齐 Kotlin 拒绝文案）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EventDispatchError {
    BlankKey,
    OnlyBucketRejected { package_id: String, event_key: String },
    UnknownEvent { origin: String, event_key: String, key: String, nearest: Vec<String> },
    TriggerBridgeMissing { origin: String, event_key: String },
    /// `declare` 撞到语料已有事件（命名空间分离；`EventDispatchRegistry.kt:172`）。
    DeclareKnownCollision { package_id: String, event_key: String },
}

impl std::fmt::Display for EventDispatchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            EventDispatchError::BlankKey => write!(f, "事件键不能为空（eventKey 按大写归一）"),
            EventDispatchError::OnlyBucketRejected { package_id, event_key } => write!(
                f,
                "events.register 不接受 ONLY 桶（{package_id}/{event_key}）：原版 #ONLY 是构建期分桶的「执行完即终止整条事件链」，运行期插入会让 base 与其它 mod 的同事件成员全部失效；要拦截或替换事件请用 hooks 的 PREFIX + HookResult.SkipOriginal（§20.1）"
            ),
            EventDispatchError::UnknownEvent { origin, event_key, nearest, .. } => {
                let hint = if nearest.is_empty() {
                    String::new()
                } else {
                    format!("；最接近的候选：{}", nearest.join(", "))
                };
                write!(
                    f,
                    "未知事件名 \"{event_key}\"（来自 {origin}）：构建期 EventRegistry 里没有这个事件，拼错的处理器永远不会被派发，故注册当场拒绝（不静默失效）{hint}；如果这是 mod 自定义事件，先 events.declare 声明话题再注册"
                )
            }
            EventDispatchError::TriggerBridgeMissing { origin, event_key } => write!(
                f,
                "事件主动触发通道未装配（{origin} / events.trigger({event_key})）：宿主未执行 ModEventWiring.install（事件派发接线缺失）；不静默丢弃触发"
            ),
            EventDispatchError::DeclareKnownCollision { package_id, event_key } => write!(
                f,
                "事件 \"{event_key}\"（来自 {package_id}）是语料已有事件，不能声明为自定义事件：直接 events.register 搭进它的四桶链即可（自定义事件域与语料事件命名空间分离）"
            ),
        }
    }
}

struct EventEntry {
    id: u64,
    package_id: String,
    handler: Box<dyn FnMut()>,
}

/// 运行期事件处理器注册表（`EventDispatchRegistry.kt:42`）。
pub struct EventDispatchRegistry {
    /// 事件键（大写归一）→ 四桶各自的注册序处理器列表。
    buckets: HashMap<String, [Vec<EventEntry>; 4]>,
    /// 已知事件名（canonical 后）；空集 = 不校验（台架/旧装配）。
    known_events: HashSet<String>,
    /// mod 自定义事件话题（canonical，会话内累计，幂等）。
    declared_events: HashSet<String>,
    /// 主动触发桥（`ModEventWiring.install` 装配；None = 未装配，trigger 显式 fail-closed）。
    trigger_bridge: Option<Box<dyn FnMut(&str) -> bool>>,
    next_id: u64,
}

impl Default for EventDispatchRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl EventDispatchRegistry {
    pub fn new() -> Self {
        Self {
            buckets: HashMap::new(),
            known_events: HashSet::new(),
            declared_events: HashSet::new(),
            trigger_bridge: None,
            next_id: 1,
        }
    }

    /// 装配/撤销主动触发桥；传 None 回到未装配态（`EventDispatchRegistry.kt:84`）。
    pub fn adopt_trigger_bridge(&mut self, bridge: Option<Box<dyn FnMut(&str) -> bool>>) {
        self.trigger_bridge = bridge;
    }

    /// 主动触发一次事件（`EventDispatchRegistry.kt:99`）；返回桥的派发结果。
    pub fn trigger(&mut self, event_key: &str, origin: &str) -> Result<bool, EventDispatchError> {
        if event_key.trim().is_empty() {
            return Err(EventDispatchError::BlankKey);
        }
        let key = canonical_key(event_key);
        let known = &self.known_events;
        if !known.is_empty() && !known.contains(&key) && !self.declared_events.contains(&key) {
            return Err(EventDispatchError::UnknownEvent {
                origin: origin.to_string(),
                event_key: event_key.to_string(),
                key: key.clone(),
                nearest: nearest_event_names(&key, known),
            });
        }
        let bridge = self
            .trigger_bridge
            .as_mut()
            .ok_or_else(|| EventDispatchError::TriggerBridgeMissing {
                origin: origin.to_string(),
                event_key: event_key.to_string(),
            })?;
        Ok(bridge(&key))
    }

    /// 只读查询：事件名是否已知或已声明（空白 key 恒 false；`EventDispatchRegistry.kt:123`）。
    pub fn exists(&self, event_key: &str) -> bool {
        if event_key.trim().is_empty() {
            return false;
        }
        let key = canonical_key(event_key);
        self.declared_events.contains(&key)
            || (!self.known_events.is_empty() && self.known_events.contains(&key))
    }

    /// 已知事件名的字典序稳定排序副本（`EventDispatchRegistry.kt:140`）。
    pub fn known_event_keys(&self) -> Vec<String> {
        let mut v: Vec<String> = self.known_events.iter().cloned().collect();
        v.sort();
        v
    }

    /// 采纳已知事件名集合作为注册存在性闸（`EventDispatchRegistry.kt:148`）。
    pub fn adopt_known_events(&mut self, keys: impl IntoIterator<Item = String>) {
        self.known_events = keys.into_iter().map(|k| canonical_key(&k)).collect();
    }

    /// 声明 mod 自定义事件话题（幂等；与语料事件相撞 = 错误；`EventDispatchRegistry.kt:168`）。
    pub fn declare(&mut self, event_key: &str, package_id: &str) -> Result<(), EventDispatchError> {
        if event_key.trim().is_empty() {
            return Err(EventDispatchError::BlankKey);
        }
        let key = canonical_key(event_key);
        if !self.known_events.is_empty() && self.known_events.contains(&key) {
            return Err(EventDispatchError::DeclareKnownCollision {
                package_id: package_id.to_string(),
                event_key: event_key.to_string(),
            });
        }
        self.declared_events.insert(key);
        Ok(())
    }

    /// 自定义事件话题快照（字典序稳定；`EventDispatchRegistry.kt:180`）。
    pub fn declared_event_keys(&self) -> Vec<String> {
        let mut v: Vec<String> = self.declared_events.iter().cloned().collect();
        v.sort();
        v
    }

    /// 注册一个事件处理器（`EventDispatchRegistry.kt:191`）；返回撤销句柄。
    pub fn register(
        &mut self,
        event_key: &str,
        bucket: EventBucket,
        package_id: &str,
        handler: impl FnMut() + 'static,
    ) -> Result<EventRegistration, EventDispatchError> {
        if event_key.trim().is_empty() {
            return Err(EventDispatchError::BlankKey);
        }
        if bucket == EventBucket::Only {
            return Err(EventDispatchError::OnlyBucketRejected {
                package_id: package_id.to_string(),
                event_key: event_key.to_string(),
            });
        }
        let key = canonical_key(event_key);
        if !self.known_events.is_empty()
            && !self.known_events.contains(&key)
            && !self.declared_events.contains(&key)
        {
            return Err(EventDispatchError::UnknownEvent {
                origin: package_id.to_string(),
                event_key: event_key.to_string(),
                key: key.clone(),
                nearest: nearest_event_names(&key, &self.known_events),
            });
        }
        let slot = bucket.ordinal();
        let id = self.next_id;
        self.next_id += 1;
        let entry = EventEntry {
            id,
            package_id: package_id.to_string(),
            handler: Box::new(handler),
        };
        self.buckets
            .entry(key.clone())
            .or_insert_with(|| std::array::from_fn(|_| Vec::new()))[slot]
            .push(entry);
        Ok(EventRegistration { key, slot, id })
    }

    /// 撤销注册（`EventDispatchRegistry.kt:211` 的 `unregister`）。
    pub fn unregister(&mut self, registration: &EventRegistration) {
        let key = canonical_key(&registration.key);
        if let Some(buckets) = self.buckets.get_mut(&key) {
            if let Some(vec) = buckets.get_mut(registration.slot) {
                vec.retain(|e| e.id != registration.id);
            }
        }
    }

    /// 该事件名是否有任何运行期注册（`EventDispatchRegistry.kt:219`）。
    pub fn has_handlers(&self, event_key: &str) -> bool {
        let key = canonical_key(event_key);
        self.buckets
            .get(&key)
            .map(|b| b.iter().any(|v| !v.is_empty()))
            .unwrap_or(false)
    }

    /// 某事件某桶的处理器 id 快照（按注册序；桶位越界/未注册返回空；`EventDispatchRegistry.kt:223`）。
    pub fn handlers_of(&self, event_key: &str, bucket_index: usize) -> Vec<u64> {
        let key = canonical_key(event_key);
        self.buckets
            .get(&key)
            .and_then(|b| b.get(bucket_index))
            .map(|v| v.iter().map(|e| e.id).collect())
            .unwrap_or_default()
    }

    /// 按 id 调用某桶处理器（引擎派发缝；找到并调用返回 true）。
    pub fn invoke_handler(&mut self, event_key: &str, bucket: EventBucket, id: u64) -> bool {
        let key = canonical_key(event_key);
        let Some(vec) = self.buckets.get_mut(&key).and_then(|b| b.get_mut(bucket.ordinal())) else {
            return false;
        };
        let Some(pos) = vec.iter().position(|e| e.id == id) else {
            return false;
        };
        (vec[pos].handler)();
        true
    }

    /// 诊断只读：本包在四桶里的处理器数（下标 = 桶 ordinal，ONLY 恒 0；`EventDispatchRegistry.kt:232`）。
    pub fn counts_of(&self, package_id: &str) -> [usize; 4] {
        let mut counts = [0usize; 4];
        for buckets in self.buckets.values() {
            for (slot, vec) in buckets.iter().enumerate() {
                counts[slot] += vec.iter().filter(|e| e.package_id == package_id).count();
            }
        }
        counts
    }
}

/// 事件键归一：去空白 + 大写（`EventDispatchRegistry.kt:249`）。
fn canonical_key(key: &str) -> String {
    crate::util::canonical_key(key)
}

/// 至多 `limit` 个最接近的已知事件名，按（编辑距离，名字）排序（`EventDispatchRegistry.kt:293`）。
fn nearest_event_names(key: &str, known: &HashSet<String>) -> Vec<String> {
    let mut scored: Vec<(usize, String)> = known
        .iter()
        .map(|name| (edit_distance(key, name), name.clone()))
        .collect();
    scored.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    scored.into_iter().take(3).map(|(_, name)| name).collect()
}

/// Levenshtein 编辑距离（逐行滚动两行；`EventDispatchRegistry.kt:302`）。
fn edit_distance(a: &str, b: &str) -> usize {
    crate::util::levenshtein(a, b)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    #[test]
    fn register_unregister_and_counts() {
        let mut reg = EventDispatchRegistry::new();
        let h1 = reg.register("USERCOM", EventBucket::Normal, "pkgA", || {}).unwrap();
        let h2 = reg.register("USERCOM", EventBucket::Normal, "pkgB", || {}).unwrap();
        assert!(reg.has_handlers("usercom"));
        assert_eq!(reg.counts_of("pkgA"), [0, 0, 1, 0]);
        assert_eq!(reg.counts_of("pkgB"), [0, 0, 1, 0]);
        assert_eq!(reg.handlers_of("USERCOM", EventBucket::Normal.ordinal()).len(), 2);
        reg.unregister(&h1);
        assert_eq!(reg.counts_of("pkgA"), [0, 0, 0, 0]);
        assert_eq!(reg.counts_of("pkgB"), [0, 0, 1, 0]);
        assert_eq!(reg.handlers_of("USERCOM", 2).len(), 1);
        assert_eq!(
            reg.register("X", EventBucket::Only, "p", || {}).unwrap_err(),
            EventDispatchError::OnlyBucketRejected {
                package_id: "p".into(),
                event_key: "X".into()
            }
        );
        assert_eq!(reg.register("  ", EventBucket::Normal, "p", || {}).unwrap_err(), EventDispatchError::BlankKey);
        let _ = h2;
    }

    #[test]
    fn known_gate_declare_and_nearest() {
        let mut reg = EventDispatchRegistry::new();
        reg.adopt_known_events(["USERCOM".to_string(), "USERINIT".to_string()]);
        let err = reg.register("USERCOMX", EventBucket::Normal, "p", || {}).unwrap_err();
        match err {
            EventDispatchError::UnknownEvent { nearest, .. } => assert!(nearest.contains(&"USERCOM".to_string())),
            other => panic!("unexpected {other:?}"),
        }
        reg.declare("MYEVENT", "p").unwrap();
        reg.register("myevent", EventBucket::Pri, "p", || {}).unwrap();
        assert!(reg.exists("MYEVENT"));
        assert_eq!(reg.declare("USERCOM", "p").unwrap_err().to_string().contains("语料已有事件"), true);
        assert_eq!(reg.known_event_keys(), vec!["USERCOM".to_string(), "USERINIT".to_string()]);
    }

    #[test]
    fn trigger_bridge_and_invoke() {
        let mut reg = EventDispatchRegistry::new();
        assert!(matches!(
            reg.trigger("USERCOM", "p"),
            Err(EventDispatchError::TriggerBridgeMissing { .. })
        ));
        let seen = Arc::new(AtomicUsize::new(0));
        let seen2 = seen.clone();
        reg.adopt_trigger_bridge(Some(Box::new(move |key: &str| {
            assert_eq!(key, "USERCOM");
            seen2.fetch_add(1, Ordering::SeqCst);
            true
        })));
        assert_eq!(reg.trigger("usercom", "p").unwrap(), true);
        assert_eq!(seen.load(Ordering::SeqCst), 1);

        let called = Arc::new(AtomicUsize::new(0));
        let called2 = called.clone();
        let h = reg.register("USERCOM", EventBucket::Normal, "p", move || {
            called2.fetch_add(1, Ordering::SeqCst);
        }).unwrap();
        assert!(reg.invoke_handler("USERCOM", EventBucket::Normal, h.id));
        assert_eq!(called.load(Ordering::SeqCst), 1);
        assert!(!reg.invoke_handler("USERCOM", EventBucket::Normal, 9999));
        assert!(!reg.exists(""));
    }
}
