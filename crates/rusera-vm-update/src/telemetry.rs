//! 更新漏斗遥测基座（P1-4，本波只落基座、不接线）。
//!
//! 语义锚：`core-vm/src/jvmMain/kotlin/com/rusera/port/core/update/UpdateTelemetry.kt`。
//! 事件校验、手写 JSON 行编码、定长缓冲 + 年龄上限 + 失败冷却、整批持久化协调；
//! 发送（HTTP）归 app 壳，经 [`UpdateTelemetryStorage`] 与 send 闭包注入。零设备标识。
//!
//! 线程口径：Kotlin 用 `synchronized`；Rust 侧以 `&mut self` 独占访问（VM 线程拥有实例），
//! 不引入静态可变全局（铁律 4）。

use std::collections::VecDeque;

use crate::model::DataArtifactKind;

/// 待发事件持久化口（app 壳给文件实现，单测给内存假件）。锚 `UpdateTelemetry.kt:56-62`。
pub trait UpdateTelemetryStorage {
    /// 读回全部待发行；读不出来（无文件/IO 错）返回空表。
    fn load(&mut self) -> Vec<String>;
    /// 整批覆盖写待发行。
    fn save(&mut self, lines: &[String]);
}

/// 一条匿名事件。锚 `UpdateTelemetry.kt:65-78`。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UpdateTelemetryEvent {
    pub name: String,
    pub at_millis: i64,
    pub version: Option<i64>,
    pub kind: Option<String>,
    pub size_bytes: Option<i64>,
    pub force: Option<bool>,
    pub failure: Option<String>,
    pub outcome: Option<String>,
    pub status: Option<String>,
}

/// 缓冲上限（条）。锚 `UpdateTelemetry.kt:482`。
pub const MAX_BUFFER: usize = 32;
/// 单条最长驻留（毫秒）：48 小时。锚 `UpdateTelemetry.kt:485`。
pub const MAX_AGE_MILLIS: i64 = 48 * 60 * 60 * 1000;
/// 发送失败后的冷却窗（毫秒）：5 分钟。锚 `UpdateTelemetry.kt:493`。
pub const FAILURE_COOLDOWN_MILLIS: i64 = 5 * 60 * 1000;
/// 类别/失败类别标签长度上限。锚 `UpdateTelemetry.kt:496`。
pub const MAX_DIM_CHARS: usize = 40;

pub const EVENT_CHECK_STARTED: &str = "check_started";
pub const EVENT_CHECK_OK: &str = "check_ok";
pub const EVENT_CHECK_FAILED: &str = "check_failed";
pub const EVENT_OFFER_SHOWN: &str = "offer_shown";
pub const EVENT_OFFER_ACTION: &str = "offer_action";
pub const EVENT_DOWNLOAD_STARTED: &str = "download_started";
pub const EVENT_DOWNLOAD_FINISHED: &str = "download_finished";
pub const EVENT_DOWNLOAD_CANCELLED: &str = "download_cancelled";
pub const EVENT_DOWNLOAD_FAILED: &str = "download_failed";
pub const EVENT_INSTALL_REQUESTED: &str = "install_requested";
pub const EVENT_INSTALL_RESULT: &str = "install_result";
pub const EVENT_ASSETS_APPLIED: &str = "assets_applied";

pub const EVENT_NAMES: &[&str] = &[
    EVENT_CHECK_STARTED,
    EVENT_CHECK_OK,
    EVENT_CHECK_FAILED,
    EVENT_OFFER_SHOWN,
    EVENT_OFFER_ACTION,
    EVENT_DOWNLOAD_STARTED,
    EVENT_DOWNLOAD_FINISHED,
    EVENT_DOWNLOAD_CANCELLED,
    EVENT_DOWNLOAD_FAILED,
    EVENT_INSTALL_REQUESTED,
    EVENT_INSTALL_RESULT,
    EVENT_ASSETS_APPLIED,
];

pub const KIND_APK: &str = "apk";
pub const KIND_ASSETS: &str = "assets";
pub const KIND_ARTIFACT: &[&str] = &[KIND_APK, KIND_ASSETS];

pub const ACTION_DOWNLOAD: &str = "download";
pub const ACTION_SKIP: &str = "skip";
pub const ACTION_DECLINE: &str = "decline";
pub const KIND_ACTION: &[&str] = &[ACTION_DOWNLOAD, ACTION_SKIP, ACTION_DECLINE];

const KIND_ARTIFACT_EVENTS: &[&str] = &[
    EVENT_OFFER_SHOWN,
    EVENT_DOWNLOAD_STARTED,
    EVENT_DOWNLOAD_FINISHED,
    EVENT_DOWNLOAD_CANCELLED,
    EVENT_DOWNLOAD_FAILED,
];

pub const OUTCOME_SUCCESS: &str = "success";
pub const OUTCOME_CANCELLED: &str = "cancelled";
pub const OUTCOME_FAILED: &str = "failed";
pub const OUTCOMES: &[&str] = &[OUTCOME_SUCCESS, OUTCOME_CANCELLED, OUTCOME_FAILED];
pub const APPLY_OUTCOMES: &[&str] = &[OUTCOME_SUCCESS, OUTCOME_FAILED];

pub const KIND_BLOCK_DELTA: &str = "block_delta";
pub const KIND_FILE_DELTA: &str = "file_delta";
pub const KIND_FULL: &str = "full";
pub const KIND_DATA_ARTIFACT: &[&str] = &[KIND_BLOCK_DELTA, KIND_FILE_DELTA, KIND_FULL];

const KNOWN_KEYS: &[&str] = &[
    "event", "at", "version", "kind", "sizeBytes", "force", "failure", "outcome", "status",
];

/// 更新漏斗遥测实例。锚 `UpdateTelemetry.kt:49-53`。
pub struct UpdateTelemetry {
    storage: Box<dyn UpdateTelemetryStorage>,
    now_millis: Box<dyn Fn() -> i64>,
    send: Box<dyn Fn(&[String]) -> bool>,
    buffer: VecDeque<UpdateTelemetryEvent>,
    retry_not_before_millis: i64,
    dropped_events: i64,
    last_drop_reason: Option<String>,
}

impl UpdateTelemetry {
    /// 构造并从 storage 恢复待发行。锚 `UpdateTelemetry.kt:49-94`。
    pub fn new(
        storage: Box<dyn UpdateTelemetryStorage>,
        now_millis: impl Fn() -> i64 + 'static,
        send: impl Fn(&[String]) -> bool + 'static,
    ) -> Self {
        let mut telemetry = Self {
            storage,
            now_millis: Box::new(now_millis),
            send: Box::new(send),
            buffer: VecDeque::new(),
            retry_not_before_millis: 0,
            dropped_events: 0,
            last_drop_reason: None,
        };
        telemetry.restore();
        telemetry
    }

    /// 校验并记录一条事件。锚 `UpdateTelemetry.kt:108-124`。
    pub fn record(&mut self, event: UpdateTelemetryEvent) -> bool {
        if Self::validate(&event).is_some() {
            return false;
        }
        let now = (self.now_millis)();
        if let Some(first) = self.buffer.front() {
            if now - first.at_millis >= MAX_AGE_MILLIS {
                self.maybe_flush_locked(now);
            }
        }
        self.buffer.push_back(event);
        if self.buffer.len() > MAX_BUFFER {
            self.maybe_flush_locked(now);
            self.drop_overflow_locked();
        }
        self.persist_locked();
        true
    }

    /// 当前待发条数。锚 `UpdateTelemetry.kt:127`。
    pub fn pending_count(&self) -> usize {
        self.buffer.len()
    }

    /// 因硬上限丢掉的事件总条数。锚 `UpdateTelemetry.kt:130`。
    pub fn dropped_count(&self) -> i64 {
        self.dropped_events
    }

    /// 最近一次丢最旧的原因。锚 `UpdateTelemetry.kt:133`。
    pub fn last_drop_reason(&self) -> Option<&str> {
        self.last_drop_reason.as_deref()
    }

    /// 手动冲刷（冷启动补发位）；不受失败冷却限制。锚 `UpdateTelemetry.kt:143-147`。
    pub fn flush_now(&mut self) -> bool {
        if self.buffer.is_empty() {
            return true;
        }
        let now = (self.now_millis)();
        self.flush_locked(now);
        self.buffer.is_empty()
    }

    fn maybe_flush_locked(&mut self, now: i64) {
        if now < self.retry_not_before_millis {
            return;
        }
        self.flush_locked(now);
    }

    fn flush_locked(&mut self, now: i64) {
        if self.buffer.is_empty() {
            return;
        }
        let lines: Vec<String> = self.buffer.iter().map(Self::encode).collect();
        if (self.send)(&lines) {
            self.buffer.clear();
            self.retry_not_before_millis = 0;
            self.persist_locked();
        } else {
            self.retry_not_before_millis = now + FAILURE_COOLDOWN_MILLIS;
        }
    }

    fn drop_overflow_locked(&mut self) {
        if self.buffer.len() <= MAX_BUFFER {
            return;
        }
        let mut dropped = 0i64;
        while self.buffer.len() > MAX_BUFFER {
            self.buffer.pop_front();
            dropped += 1;
        }
        self.dropped_events += dropped;
        self.last_drop_reason = Some(format!(
            "缓冲超过 {MAX_BUFFER} 条且发送失败：丢掉最旧的 {dropped} 条（只保留最近 {MAX_BUFFER} 条）"
        ));
    }

    fn persist_locked(&mut self) {
        let lines: Vec<String> = self.buffer.iter().map(Self::encode).collect();
        self.storage.save(&lines);
    }

    fn restore(&mut self) {
        let loaded = self.storage.load();
        let mut dropped = 0i64;
        for line in loaded {
            let Some(event) = Self::parse_line(&line) else {
                dropped += 1;
                continue;
            };
            if Self::validate(&event).is_some() {
                dropped += 1;
                continue;
            }
            self.buffer.push_back(event);
        }
        if dropped > 0 {
            self.dropped_events += dropped;
            self.last_drop_reason =
                Some(format!("恢复遥测时丢弃 {dropped} 条非法/无法解析事件"));
        }
    }

    /// 逐事件裁定维度合法性；None = 合法。锚 `UpdateTelemetry.kt:222-282`。
    pub fn validate(event: &UpdateTelemetryEvent) -> Option<String> {
        if !EVENT_NAMES.contains(&event.name.as_str()) {
            return Some(format!("未知事件名 {}", event.name));
        }
        if event.at_millis <= 0 {
            return Some("时间戳非法".to_string());
        }
        if let Some(v) = event.version {
            if v <= 0 {
                return Some("版本号非法".to_string());
            }
        }
        if let Some(s) = event.size_bytes {
            if s < 0 {
                return Some("大小非法".to_string());
            }
        }
        if let Some(f) = &event.failure {
            // Kotlin `isBlank()`：纯空白与空串同判非法。
            if f.trim().is_empty() {
                return Some("失败类别空白".to_string());
            }
            if crate::text_units(f) > MAX_DIM_CHARS {
                return Some("失败类别超长".to_string());
            }
        }

        let kinds_allowed: Option<&[&str]> = if KIND_ARTIFACT_EVENTS.contains(&event.name.as_str()) {
            Some(KIND_ARTIFACT)
        } else if event.name == EVENT_OFFER_ACTION {
            Some(KIND_ACTION)
        } else {
            None
        };
        if let Some(allowed) = kinds_allowed {
            let Some(kind) = &event.kind else {
                return Some(format!("{} 缺 kind", event.name));
            };
            if !allowed.contains(&kind.as_str()) {
                return Some(format!("{} kind 非法：{kind}", event.name));
            }
        } else if event.kind.is_some() && event.name != EVENT_ASSETS_APPLIED {
            return Some(format!("{} 不允许 kind", event.name));
        }

        if event.force.is_some() && event.name != EVENT_OFFER_SHOWN {
            return Some(format!("{} 不允许 force", event.name));
        }

        let failure_allowed = event.name == EVENT_CHECK_FAILED
            || event.name == EVENT_DOWNLOAD_FAILED
            || (event.name == EVENT_ASSETS_APPLIED && event.outcome.as_deref() == Some(OUTCOME_FAILED));
        if failure_allowed && event.failure.is_none() {
            return Some(format!("{} 缺 failure", event.name));
        }
        if !failure_allowed && event.failure.is_some() {
            return Some(format!("{} 不允许 failure", event.name));
        }

        let size_allowed = event.name == EVENT_DOWNLOAD_FINISHED || event.name == EVENT_DOWNLOAD_FAILED;
        if !size_allowed && event.size_bytes.is_some() {
            return Some(format!("{} 不允许 sizeBytes", event.name));
        }

        match event.name.as_str() {
            EVENT_INSTALL_RESULT => {
                let Some(outcome) = &event.outcome else {
                    return Some("install_result 缺 outcome".to_string());
                };
                if !OUTCOMES.contains(&outcome.as_str()) {
                    return Some(format!("install_result outcome 非法：{outcome}"));
                }
                if let Some(status) = &event.status {
                    if outcome != OUTCOME_FAILED {
                        return Some("install_result 只在 failed 档带 status".to_string());
                    }
                    if !Self::is_status_tag(status) {
                        return Some(format!("install_result status 非法：{status}"));
                    }
                }
            }
            EVENT_ASSETS_APPLIED => {
                let Some(outcome) = &event.outcome else {
                    return Some("assets_applied 缺 outcome".to_string());
                };
                if !APPLY_OUTCOMES.contains(&outcome.as_str()) {
                    return Some(format!("assets_applied outcome 非法：{outcome}"));
                }
                if let Some(kind) = &event.kind {
                    if !KIND_DATA_ARTIFACT.contains(&kind.as_str()) {
                        return Some(format!("assets_applied kind 非法：{kind}"));
                    }
                }
                if outcome == OUTCOME_SUCCESS && event.kind.is_none() {
                    return Some("assets_applied 成功档缺 kind".to_string());
                }
                if outcome == OUTCOME_FAILED {
                    if let Some(failure) = &event.failure {
                        if !Self::is_status_tag(failure) {
                            return Some(format!("assets_applied failure 非法：{failure}"));
                        }
                    }
                }
                if event.status.is_some() {
                    return Some("assets_applied 不允许 status".to_string());
                }
            }
            _ => {
                if event.outcome.is_some() {
                    return Some(format!("{} 不允许 outcome", event.name));
                }
                if event.status.is_some() {
                    return Some(format!("{} 不允许 status", event.name));
                }
            }
        }
        None
    }

    /// `status` 短标签判据：只收字母数字与点/下划线/连字符。锚 `UpdateTelemetry.kt:292-293`。
    pub fn is_status_tag(status: &str) -> bool {
        !status.is_empty()
        && crate::text_units(status) <= MAX_DIM_CHARS
            && status
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
    }

    /// 编码一条事件为 JSON 行；字段序固定，null 维度整个不出现。锚 `UpdateTelemetry.kt:300-311`。
    pub fn encode(event: &UpdateTelemetryEvent) -> String {
        let mut s = String::with_capacity(128);
        s.push_str("{\"event\":");
        s.push_str(&Self::quote(&event.name));
        s.push_str(",\"at\":");
        s.push_str(&event.at_millis.to_string());
        if let Some(v) = event.version {
            s.push_str(",\"version\":");
            s.push_str(&v.to_string());
        }
        if let Some(k) = &event.kind {
            s.push_str(",\"kind\":");
            s.push_str(&Self::quote(k));
        }
        if let Some(n) = event.size_bytes {
            s.push_str(",\"sizeBytes\":");
            s.push_str(&n.to_string());
        }
        if let Some(f) = event.force {
            s.push_str(",\"force\":");
            s.push_str(if f { "true" } else { "false" });
        }
        if let Some(f) = &event.failure {
            s.push_str(",\"failure\":");
            s.push_str(&Self::quote(f));
        }
        if let Some(o) = &event.outcome {
            s.push_str(",\"outcome\":");
            s.push_str(&Self::quote(o));
        }
        if let Some(st) = &event.status {
            s.push_str(",\"status\":");
            s.push_str(&Self::quote(st));
        }
        s.push('}');
        s
    }

    /// 解一行 JSON 还原事件；形状不对/缺必填键返回 None。锚 `UpdateTelemetry.kt:317-364`。
    pub fn parse_line(line: &str) -> Option<UpdateTelemetryEvent> {
        // 通用 JSON 交给成熟库：代理对转义还原、尾随垃圾拒绝、类型严格由 serde_json 保证。
        let value: serde_json::Value = serde_json::from_str(line.trim()).ok()?;
        let obj = value.as_object()?;
        if obj.keys().any(|k| !KNOWN_KEYS.contains(&k.as_str())) {
            return None;
        }
        let name = obj.get("event")?.as_str()?.to_string();
        let at = obj.get("at")?.as_i64()?;
        let str_field = |k: &str| -> Option<Option<String>> {
            match obj.get(k) {
                None | Some(serde_json::Value::Null) => Some(None),
                Some(serde_json::Value::String(s)) => Some(Some(s.clone())),
                Some(_) => None,
            }
        };
        let force = match obj.get("force") {
            None | Some(serde_json::Value::Null) => None,
            Some(serde_json::Value::Bool(b)) => Some(*b),
            // 非布尔 force 是坏行，不能静默当缺省。
            Some(_) => return None,
        };
        Some(UpdateTelemetryEvent {
            name,
            at_millis: at,
            version: obj.get("version").and_then(serde_json::Value::as_i64),
            kind: str_field("kind")?,
            size_bytes: obj.get("sizeBytes").and_then(serde_json::Value::as_i64),
            force,
            failure: str_field("failure")?,
            outcome: str_field("outcome")?,
            status: str_field("status")?,
        })
    }

    /// `DataArtifactKind` → 第 7 拍 kind 标签的唯一映射。锚 `UpdateTelemetry.kt:583-589`。
    pub fn data_artifact_kind_label(kind: Option<DataArtifactKind>) -> Option<&'static str> {
        match kind {
            Some(DataArtifactKind::BlockDelta) => Some(KIND_BLOCK_DELTA),
            Some(DataArtifactKind::FileDelta) => Some(KIND_FILE_DELTA),
            Some(DataArtifactKind::Full) => Some(KIND_FULL),
            Some(DataArtifactKind::None) | None => None,
        }
    }

    /// 最小转义：引号、反斜杠、控制字符。锚 `UpdateTelemetry.kt:367-382`。
    fn quote(s: &str) -> String {
        let mut out = String::with_capacity(s.len() + 8);
        out.push('"');
        for c in s.chars() {
            match c {
                '\\' => out.push_str("\\\\"),
                '"' => out.push_str("\\\""),
                '\n' => out.push_str("\\n"),
                '\r' => out.push_str("\\r"),
                '\t' => out.push_str("\\t"),
                c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
                c => out.push(c),
            }
        }
        out.push('"');
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;

    struct MemStorage {
        lines: Rc<RefCell<Vec<String>>>,
    }
    impl UpdateTelemetryStorage for MemStorage {
        fn load(&mut self) -> Vec<String> {
            self.lines.borrow().clone()
        }
        fn save(&mut self, lines: &[String]) {
            *self.lines.borrow_mut() = lines.to_vec();
        }
    }

    fn new_telemetry(
        lines: Rc<RefCell<Vec<String>>>,
        send_ok: bool,
    ) -> UpdateTelemetry {
        UpdateTelemetry::new(
            Box::new(MemStorage { lines: lines.clone() }),
            || 1000,
            move |_: &[String]| send_ok,
        )
    }

    #[test]
    fn valid_event_encode_parse_roundtrip() {
        let event = UpdateTelemetryEvent {
            name: EVENT_DOWNLOAD_FINISHED.into(),
            at_millis: 123,
            version: Some(6),
            kind: Some(KIND_APK.into()),
            size_bytes: Some(999),
            ..Default::default()
        };
        assert!(UpdateTelemetry::validate(&event).is_none());
        let line = UpdateTelemetry::encode(&event);
        let parsed = UpdateTelemetry::parse_line(&line).expect("parse");
        assert_eq!(parsed, event);
    }

    #[test]
    fn invalid_event_rejected() {
        let bad = UpdateTelemetryEvent { name: "nope".into(), at_millis: 1, ..Default::default() };
        assert!(UpdateTelemetry::validate(&bad).is_some());
        let bad_kind = UpdateTelemetryEvent {
            name: EVENT_OFFER_SHOWN.into(),
            at_millis: 1,
            kind: Some("video".into()),
            ..Default::default()
        };
        assert!(UpdateTelemetry::validate(&bad_kind).is_some());
    }

    #[test]
    fn failed_send_keeps_buffer_and_flush_now_clears() {
        let lines = Rc::new(RefCell::new(Vec::new()));
        let mut t = new_telemetry(lines.clone(), false);
        let ev = UpdateTelemetryEvent { name: EVENT_CHECK_OK.into(), at_millis: 1000, ..Default::default() };
        assert!(t.record(ev.clone()));
        assert_eq!(t.pending_count(), 1);
        assert!(!t.flush_now());
        assert_eq!(t.pending_count(), 1);
        // 发送恢复后手动冲刷成功。
        t.send = Box::new(|_| true);
        assert!(t.flush_now());
        assert_eq!(t.pending_count(), 0);
        assert!(lines.borrow().is_empty(), "成功后应清盘");
    }

    #[test]
    fn overflow_drops_oldest_when_send_fails() {
        let lines = Rc::new(RefCell::new(Vec::new()));
        let mut t = new_telemetry(lines, false);
        for i in 0..(MAX_BUFFER + 3) {
            let ev = UpdateTelemetryEvent {
                name: EVENT_CHECK_OK.into(),
                at_millis: 1000 + i as i64,
                ..Default::default()
            };
            assert!(t.record(ev));
        }
        assert_eq!(t.pending_count(), MAX_BUFFER);
        assert_eq!(t.dropped_count(), 3);
        assert!(t.last_drop_reason().is_some());
    }
}

#[cfg(test)]
mod host_builtins_fix_tests {
    use super::*;

    fn event(failure: Option<&str>) -> UpdateTelemetryEvent {
        UpdateTelemetryEvent {
            name: EVENT_CHECK_FAILED.to_string(),
            at_millis: 1_000,
            failure: failure.map(str::to_string),
            ..Default::default()
        }
    }

    #[test]
    fn validate_rejects_whitespace_only_failure_and_counts_utf16_units() {
        assert_eq!(UpdateTelemetry::validate(&event(Some("   \t\u{3000}"))), Some("失败类别空白".to_string()));
        assert_eq!(UpdateTelemetry::validate(&event(None)), Some("check_failed 缺 failure".to_string()));
        // 维度上限按 UTF-16 code unit：增补字符占 2。
        let emoji = "😀".repeat(MAX_DIM_CHARS / 2 + 1);
        assert_eq!(UpdateTelemetry::validate(&event(Some(&emoji))), Some("失败类别超长".to_string()));
    }
}

#[cfg(test)]
mod host_builtins_p3_json_tests {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;

    struct MemStorage(Rc<RefCell<Vec<String>>>);
    impl UpdateTelemetryStorage for MemStorage {
        fn load(&mut self) -> Vec<String> { self.0.borrow().clone() }
        fn save(&mut self, lines: &[String]) { *self.0.borrow_mut() = lines.to_vec(); }
    }

    #[test]
    fn serde_json_restores_surrogate_pairs_and_rejects_bad_force_and_trailing_junk() {
        let line = r#"{"event":"download_finished","at":10,"failure":"\uD83D\uDE00"}"#;
        let ev = UpdateTelemetry::parse_line(line).expect("valid JSON with surrogate pair");
        assert_eq!(ev.name, "download_finished");
        assert_eq!(ev.at_millis, 10);
        assert_eq!(ev.failure.as_deref(), Some("😀"), "UTF-16 surrogate pair must decode to one scalar");
        assert!(UpdateTelemetry::parse_line(r#"{"event":"check_failed","at":10,"force":"yes"}"#).is_none());
        assert!(UpdateTelemetry::parse_line(r#"{"event":"check_failed","at":10} trailing"#).is_none());
    }

    #[test]
    fn restore_counts_unparseable_and_invalid_lines_in_dropped_events() {
        let valid = UpdateTelemetryEvent {
            name: EVENT_CHECK_FAILED.into(),
            at_millis: 1000,
            failure: Some("network".into()),
            ..UpdateTelemetryEvent::default()
        };
        let valid_line = UpdateTelemetry::encode(&valid);
        let stored = Rc::new(RefCell::new(vec![
            "{not-json".to_string(),
            valid_line,
            format!(r#"{{"event":"{EVENT_CHECK_FAILED}","at":1000,"failure":"network","force":"bad"}}"#),
        ]));
        let tele = UpdateTelemetry::new(
            Box::new(MemStorage(Rc::clone(&stored))),
            || 2000,
            move |_| true,
        );
        assert_eq!(tele.pending_count(), 1, "only the valid line is restored");
        assert_eq!(tele.dropped_count(), 2, "both invalid lines must be counted, not silently skipped");
        assert!(tele.last_drop_reason().unwrap_or("").contains("2"), "{:?}", tele.last_drop_reason());
    }
}

#[cfg(test)]
mod host_p4_telemetry_tag_tests {
    use super::*;

    #[test]
    fn status_tag_predicate_matches_exact_ascii_set() {
        for good in ["a", "Z9._-", "asset_applied-ok.1"] {
            assert!(UpdateTelemetry::is_status_tag(good), "{good}");
        }
        for bad in ["", "a b", "标签", "a+b", "a/b", "a\u{0660}"] {
            assert!(!UpdateTelemetry::is_status_tag(bad), "{bad:?}");
        }
        let _: UpdateTelemetryEvent = UpdateTelemetryEvent::default();
    }
}
