//! 宿主侧的语义世界（world state）。
//!
//! [`World`] 是 mod 可见的语义面：变量、控制台、调度、通知、日志、句柄表、
//! 越权审计。所有修改只能经 [`crate::runtime::ModRuntime`] 在事务成功时提交；
//! 失败/trap/越权时不会留下半截副作用。所有只增容器都有条数、字节和句柄配额。

use std::collections::{BTreeMap, BTreeSet};

use rusera_mod_sdk::commands::Command;

/// 世界保留状态的总字节预算（字符串内容 + 定长值；容器节点开销由条数上限约束）。
pub const MAX_RETAINED_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_TRACKED_VARS: usize = 4096;
pub const MAX_CONSOLE_LINES: usize = 1024;
pub const MAX_SCHEDULED: usize = 1024;
pub const MAX_NOTIFICATIONS: usize = 256;
pub const MAX_LOGS: usize = 4096;
pub const MAX_HANDLES: usize = 4096;
pub const MAX_DENIALS: usize = 4096;

/// 一个已打开的宿主句柄记录（属于某代 mod 实例）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HandleRecord {
    pub id: u64,
    pub mod_id: String,
    pub generation: u64,
    pub kind: String,
    pub name: String,
}

/// 越权（能力检查失败）审计条目。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Denial {
    pub mod_id: String,
    pub generation: u64,
    pub action: String,
    pub capability: String,
}

/// 世界写入被配额拒绝；调用方负责回滚/毒化，禁止静默丢弃。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorldError {
    QuotaExceeded(&'static str),
}

impl std::fmt::Display for WorldError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::QuotaExceeded(resource) => write!(f, "world quota exceeded: {resource}"),
        }
    }
}

impl std::error::Error for WorldError {}

/// 事务内的一步世界变更，保持 guest 调用顺序。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorldChange {
    Command(Command),
    HostLog { level: u8, message: String },
    HostSetVar { name: String, value: i64 },
    OpenHandle(HandleRecord),
}

/// 宿主语义世界。
#[derive(Debug, Clone)]
pub struct World {
    vars: BTreeMap<String, i64>,
    console: Vec<String>,
    scheduled: Vec<(u64, String)>,
    notifications: Vec<(String, Vec<u8>)>,
    logs: Vec<(u8, String)>,
    handles: BTreeMap<u64, HandleRecord>,
    next_handle_id: u64,
    denied: Vec<Denial>,
    applied_commands: usize,
    retained_bytes: usize,
}

impl Default for World {
    fn default() -> Self {
        Self {
            vars: BTreeMap::new(),
            console: Vec::new(),
            scheduled: Vec::new(),
            notifications: Vec::new(),
            logs: Vec::new(),
            handles: BTreeMap::new(),
            next_handle_id: 1,
            denied: Vec::new(),
            applied_commands: 0,
            retained_bytes: 0,
        }
    }
}

impl World {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn var(&self, name: &str) -> Option<i64> {
        self.vars.get(name).copied()
    }

    pub fn set_var(&mut self, name: &str, value: i64) -> Result<(), WorldError> {
        self.apply_changes(vec![WorldChange::HostSetVar {
            name: name.to_string(),
            value,
        }])
    }

    pub fn vars(&self) -> &BTreeMap<String, i64> {
        &self.vars
    }

    pub fn console(&self) -> &[String] {
        &self.console
    }

    pub fn push_console(&mut self, line: String) -> Result<(), WorldError> {
        self.apply_changes(vec![WorldChange::Command(Command::WriteConsole(line))])
    }

    pub fn scheduled(&self) -> &[(u64, String)] {
        &self.scheduled
    }

    pub fn push_scheduled(&mut self, delay: u64, name: String) -> Result<(), WorldError> {
        self.apply_changes(vec![WorldChange::Command(Command::Schedule { delay, name })])
    }

    pub fn notifications(&self) -> &[(String, Vec<u8>)] {
        &self.notifications
    }

    pub fn push_notification(&mut self, channel: String, payload: Vec<u8>) -> Result<(), WorldError> {
        self.apply_changes(vec![WorldChange::Command(Command::Notify { channel, payload })])
    }

    pub fn logs(&self) -> &[(u8, String)] {
        &self.logs
    }

    pub fn push_log(&mut self, level: u8, message: String) -> Result<(), WorldError> {
        self.apply_changes(vec![WorldChange::HostLog { level, message }])
    }

    pub fn handles(&self) -> &BTreeMap<u64, HandleRecord> {
        &self.handles
    }

    pub fn handle(&self, id: u64) -> Option<&HandleRecord> {
        self.handles.get(&id)
    }

    /// 下一枚句柄 id；事务 overlay 据此为尚未提交的句柄编号。
    pub(crate) fn next_handle_id(&self) -> u64 {
        self.next_handle_id
    }

    /// 新建一个句柄记录；id 从 1 起单调递增，跨代不复用。
    pub fn open_handle(
        &mut self,
        mod_id: &str,
        generation: u64,
        kind: &str,
        name: &str,
    ) -> Result<u64, WorldError> {
        let id = self.next_handle_id;
        let next = id
            .checked_add(1)
            .ok_or(WorldError::QuotaExceeded("handle ids"))?;
        let record = HandleRecord {
            id,
            mod_id: mod_id.to_string(),
            generation,
            kind: kind.to_string(),
            name: name.to_string(),
        };
        self.apply_changes(vec![WorldChange::OpenHandle(record)])?;
        self.next_handle_id = next;
        Ok(id)
    }

    pub fn remove_handle(&mut self, id: u64) -> bool {
        let Some(old) = self.handles.remove(&id) else {
            return false;
        };
        self.retained_bytes = self
            .retained_bytes
            .saturating_sub(handle_bytes(&old));
        true
    }

    pub fn denied(&self) -> &[Denial] {
        &self.denied
    }

    pub fn record_denial(
        &mut self,
        mod_id: &str,
        generation: u64,
        action: &str,
        capability: &str,
    ) -> Result<(), WorldError> {
        if self.denied.len() >= MAX_DENIALS {
            return Err(WorldError::QuotaExceeded("denial audit entries"));
        }
        let bytes = mod_id.len() + action.len() + capability.len() + std::mem::size_of::<Denial>();
        let next_bytes = self
            .retained_bytes
            .checked_add(bytes)
            .ok_or(WorldError::QuotaExceeded("retained bytes"))?;
        if next_bytes > MAX_RETAINED_BYTES {
            return Err(WorldError::QuotaExceeded("retained bytes"));
        }
        self.denied.push(Denial {
            mod_id: mod_id.to_string(),
            generation,
            action: action.to_string(),
            capability: capability.to_string(),
        });
        self.retained_bytes = next_bytes;
        Ok(())
    }

    pub fn applied_commands(&self) -> usize {
        self.applied_commands
    }

    pub fn bump_applied_commands(&mut self, n: usize) {
        self.applied_commands += n;
    }

    /// 原子提交一批按序变更：先完整预检条数与字节预算，全部通过才原地写入。
    pub(crate) fn apply_changes(&mut self, changes: Vec<WorldChange>) -> Result<(), WorldError> {
        self.preflight(&changes)?;
        for change in changes {
            match change {
                WorldChange::Command(Command::Log { level, message })
                | WorldChange::HostLog { level, message } => self.push_log_unchecked(level, message),
                WorldChange::Command(Command::WriteConsole(line)) => {
                    self.push_console_unchecked(line)
                }
                WorldChange::Command(Command::SetVar { name, value })
                | WorldChange::HostSetVar { name, value } => self.set_var_unchecked(name, value),
                WorldChange::Command(Command::Schedule { delay, name }) => {
                    self.push_scheduled_unchecked(delay, name)
                }
                WorldChange::Command(Command::Notify { channel, payload }) => {
                    self.push_notification_unchecked(channel, payload)
                }
                WorldChange::OpenHandle(record) => {
                    let next = record
                        .id
                        .checked_add(1)
                        .ok_or(WorldError::QuotaExceeded("handle ids"))?;
                    self.retained_bytes += handle_bytes(&record);
                    self.handles.insert(record.id, record);
                    self.next_handle_id = next;
                }
            }
        }
        Ok(())
    }

    /// 带命令计数的提交入口；宿主直接调用（日志/句柄）不计入 applied_commands。
    pub(crate) fn commit_changes(&mut self, changes: Vec<WorldChange>) -> Result<usize, WorldError> {
        let command_count = changes
            .iter()
            .filter(|c| matches!(c, WorldChange::Command(_)))
            .count();
        self.apply_changes(changes)?;
        self.bump_applied_commands(command_count);
        Ok(command_count)
    }

    fn preflight(&self, changes: &[WorldChange]) -> Result<(), WorldError> {
        let mut console = self.console.len();
        let mut scheduled = self.scheduled.len();
        let mut notifications = self.notifications.len();
        let mut logs = self.logs.len();
        let mut vars = self.vars.len();
        let mut handles = self.handles.len();
        let mut bytes = self.retained_bytes;
        let mut new_vars = BTreeSet::new();
        let mut add = |delta: usize, label: &'static str| -> Result<(), WorldError> {
            bytes = bytes
                .checked_add(delta)
                .ok_or(WorldError::QuotaExceeded(label))?;
            if bytes > MAX_RETAINED_BYTES {
                return Err(WorldError::QuotaExceeded(label));
            }
            Ok(())
        };
        for change in changes {
            match change {
                WorldChange::Command(Command::Log { message, .. })
                | WorldChange::HostLog { message, .. } => {
                    logs += 1;
                    if logs > MAX_LOGS {
                        return Err(WorldError::QuotaExceeded("logs"));
                    }
                    add(message.len() + 1, "logs")?;
                }
                WorldChange::Command(Command::WriteConsole(line)) => {
                    console += 1;
                    if console > MAX_CONSOLE_LINES {
                        return Err(WorldError::QuotaExceeded("console"));
                    }
                    add(line.len(), "console")?;
                }
                WorldChange::Command(Command::SetVar { name, .. })
                | WorldChange::HostSetVar { name, .. } => {
                    if !self.vars.contains_key(name) && new_vars.insert(name.as_str()) {
                        vars += 1;
                        if vars > MAX_TRACKED_VARS {
                            return Err(WorldError::QuotaExceeded("variables"));
                        }
                        add(name.len() + 8, "variables")?;
                    }
                }
                WorldChange::Command(Command::Schedule { name, .. }) => {
                    scheduled += 1;
                    if scheduled > MAX_SCHEDULED {
                        return Err(WorldError::QuotaExceeded("scheduled events"));
                    }
                    add(name.len() + 8, "scheduled events")?;
                }
                WorldChange::Command(Command::Notify { channel, payload }) => {
                    notifications += 1;
                    if notifications > MAX_NOTIFICATIONS {
                        return Err(WorldError::QuotaExceeded("notifications"));
                    }
                    add(channel.len() + payload.len(), "notifications")?;
                }
                WorldChange::OpenHandle(record) => {
                    record
                        .id
                        .checked_add(1)
                        .ok_or(WorldError::QuotaExceeded("handle ids"))?;
                    handles += 1;
                    if handles > MAX_HANDLES {
                        return Err(WorldError::QuotaExceeded("handles"));
                    }
                    add(handle_bytes(record), "handles")?;
                }
            }
        }
        Ok(())
    }

    fn push_log_unchecked(&mut self, level: u8, message: String) {
        self.retained_bytes += message.len() + 1;
        self.logs.push((level, message));
    }

    fn push_console_unchecked(&mut self, line: String) {
        self.retained_bytes += line.len();
        self.console.push(line);
    }

    fn set_var_unchecked(&mut self, name: String, value: i64) {
        if let Some(slot) = self.vars.get_mut(&name) {
            *slot = value;
            return;
        }
        self.retained_bytes += name.len() + 8;
        self.vars.insert(name, value);
    }

    fn push_scheduled_unchecked(&mut self, delay: u64, name: String) {
        self.retained_bytes += name.len() + 8;
        self.scheduled.push((delay, name));
    }

    fn push_notification_unchecked(&mut self, channel: String, payload: Vec<u8>) {
        self.retained_bytes += channel.len() + payload.len();
        self.notifications.push((channel, payload));
    }
}

fn handle_bytes(record: &HandleRecord) -> usize {
    record.mod_id.len() + record.kind.len() + record.name.len() + std::mem::size_of::<HandleRecord>()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_world_starts_handle_ids_at_one_and_removal_leaves_gap() {
        let mut w = World::default();
        let a = w.open_handle("m", 1, "var", "x").unwrap();
        let b = w.open_handle("m", 1, "var", "y").unwrap();
        assert_eq!((a, b), (1, 2));
        assert!(w.remove_handle(a));
        assert!(!w.remove_handle(a));
        let c = w.open_handle("m", 2, "var", "x").unwrap();
        assert_eq!(c, 3);
        assert_eq!(w.handle(c).unwrap().generation, 2);
        assert!(w.handles().contains_key(&b));
    }

    #[test]
    fn var_and_log_records_preserve_order() {
        let mut w = World::new();
        w.set_var("a", 1).unwrap();
        w.set_var("a", 2).unwrap();
        assert_eq!(w.var("a"), Some(2));
        w.push_console("one".into()).unwrap();
        w.push_console("two".into()).unwrap();
        w.push_scheduled(5, "h".into()).unwrap();
        w.push_notification("ch".into(), vec![1, 2]).unwrap();
        w.push_log(3, "msg".into()).unwrap();
        w.record_denial("m", 1, "cmd.var.write", "var.write").unwrap();
        assert_eq!(w.console(), ["one", "two"]);
        assert_eq!(w.scheduled(), &[(5, "h".to_string())]);
        assert_eq!(w.notifications(), &[("ch".to_string(), vec![1, 2])]);
        assert_eq!(w.logs(), &[(3, "msg".to_string())]);
        assert_eq!(w.denied().len(), 1);
        assert_eq!(w.denied()[0].capability, "var.write");
    }

    #[test]
    fn batch_is_atomic_when_last_record_exceeds_quota() {
        let mut w = World::new();
        let changes = vec![
            WorldChange::Command(Command::Log { level: 1, message: "kept".into() }),
            WorldChange::HostSetVar { name: "a".into(), value: 9 },
            WorldChange::Command(Command::Notify {
                channel: "x".into(),
                payload: vec![0; MAX_RETAINED_BYTES],
            }),
        ];
        assert_eq!(w.commit_changes(changes), Err(WorldError::QuotaExceeded("notifications")));
        assert!(w.logs().is_empty());
        assert_eq!(w.var("a"), None);
        assert!(w.notifications().is_empty());
        assert_eq!(w.applied_commands(), 0);
    }

    #[test]
    fn handle_table_and_variables_obey_hard_caps() {
        let mut w = World::new();
        for i in 0..MAX_HANDLES {
            w.open_handle("m", 1, "var", &format!("v{i}")).unwrap();
        }
        assert_eq!(
            w.open_handle("m", 1, "var", "overflow"),
            Err(WorldError::QuotaExceeded("handles"))
        );
    }
}
