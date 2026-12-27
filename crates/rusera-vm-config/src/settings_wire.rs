//! 设置面的 wire 编解码（op 25..29 的载荷与回复）。
//!
//! 字节口径与 `rusera-kernel-wire` 一致：小端；`Text` = `u32` UTF-16 码元数 + UTF-16LE 字节；
//! `Blob` = `u32` 字节数 + 原始字节。本 crate 不依赖 wire（依赖方向是 wire → 内核），
//! 所以这里自带最小读写器，字节形态逐字节对齐；跨 crate 往返由
//! `crates/rusera-kernel-wire/tests/settings_wire.rs` 钉住。
//!
//! | op | 请求 | 回复 |
//! |---|---|---|
//! | 25 `SETTINGS_SNAPSHOT` | `factory_config: Blob` | [`encode_snapshot`] |
//! | 26 `SETTINGS_APPLY` | `key: Text`, `value: Text` | [`encode_apply_reply`] |
//! | 27 `SETTINGS_RESET` | `scope: u8` | [`encode_reset_reply`] |
//! | 28 `SETTINGS_SAVE` | （空） | [`encode_save_reply`] |
//! | 29 `SETTINGS_DISCARD` | （空） | [`encode_discard_reply`] |

use crate::effective::ConfigClampKind;
use crate::key::ConfigKey;
use crate::settings::{
    SettingsEntryView, SettingsGroupView, SettingsLoadDiagnostics, SettingsNoticeView,
    SettingsResetOutcome, SettingsResetScope, SettingsSaveOutcome, SettingsSnapshot,
};
use crate::spec::ConfigGroup;
use crate::value::ConfigValueType;
use crate::settings_model::{
    SettingsConstraint, SettingsKind, SettingsRejectReason, SettingsSetResult,
};

/// 全部设置面 blob 的格式版本；改布局必须 +1（读取端按版本拒绝）。
pub const SETTINGS_WIRE_VERSION: u8 = 1;

/// 设置面字节写出器（小端）。
#[derive(Default)]
pub struct SettingsWriter {
    out: Vec<u8>,
}

impl SettingsWriter {
    pub fn new() -> SettingsWriter {
        SettingsWriter { out: Vec::new() }
    }

    pub fn u8v(&mut self, v: u8) {
        self.out.push(v);
    }

    pub fn u32v(&mut self, v: u32) {
        self.out.extend_from_slice(&v.to_le_bytes());
    }

    pub fn i32v(&mut self, v: i32) {
        self.out.extend_from_slice(&v.to_le_bytes());
    }

    pub fn i64v(&mut self, v: i64) {
        self.out.extend_from_slice(&v.to_le_bytes());
    }

    /// `Text`：`u32` 码元数 + UTF-16LE（不校验代理对，与 wire 同口径）。
    pub fn text(&mut self, s: &str) {
        let units: Vec<u16> = s.encode_utf16().collect();
        self.u32v(units.len() as u32);
        for u in units {
            self.out.extend_from_slice(&u.to_le_bytes());
        }
    }

    /// `Blob`：`u32` 字节数 + 原始字节。
    pub fn blob(&mut self, b: &[u8]) {
        self.u32v(b.len() as u32);
        self.out.extend_from_slice(b);
    }

    pub fn finish(self) -> Vec<u8> {
        self.out
    }
}

/// 设置面字节读取器（截断一律拒；`is_empty` 供调用方判尾）。
pub struct SettingsReader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> SettingsReader<'a> {
    pub fn new(buf: &'a [u8]) -> SettingsReader<'a> {
        SettingsReader { buf, pos: 0 }
    }

    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let end = self.pos.checked_add(n)?;
        if end > self.buf.len() {
            return None;
        }
        let slice = &self.buf[self.pos..end];
        self.pos = end;
        Some(slice)
    }

    pub fn u8v(&mut self) -> Option<u8> {
        self.take(1).map(|b| b[0])
    }

    pub fn u32v(&mut self) -> Option<u32> {
        let b = self.take(4)?;
        Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    pub fn i32v(&mut self) -> Option<i32> {
        let b = self.take(4)?;
        Some(i32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    pub fn i64v(&mut self) -> Option<i64> {
        let b = self.take(8)?;
        Some(i64::from_le_bytes(b.try_into().ok()?))
    }

    pub fn text(&mut self) -> Option<String> {
        let n = self.u32v()? as usize;
        let bytes = self.take(n.checked_mul(2)?)?;
        let mut units: Vec<u16> = Vec::with_capacity(n);
        let mut i = 0usize;
        while i + 2 <= bytes.len() {
            units.push(u16::from_le_bytes([bytes[i], bytes[i + 1]]));
            i += 2;
        }
        Some(String::from_utf16_lossy(&units))
    }

    pub fn blob(&mut self) -> Option<Vec<u8>> {
        let n = self.u32v()? as usize;
        self.take(n).map(|b| b.to_vec())
    }

    pub fn is_empty(&self) -> bool {
        self.pos >= self.buf.len()
    }

    /// 尚未消费的字节数：用于把不可信计数换算成有界的预分配上限。
    fn remaining(&self) -> usize {
        self.buf.len().saturating_sub(self.pos)
    }
}

/// 预分配上限：计数来自不可信输入时，最多按「剩余字节 / 每元素最小字节数」预留，
/// 真正的边界校验仍由逐项读取完成（畸形计数只会提前读失败，不会先 OOM）。
fn bounded_cap(count: usize, remaining: usize, min_elem_bytes: usize) -> usize {
    count.min(remaining / min_elem_bytes.max(1))
}

#[cfg(test)]
mod bounded_cap_tests {
    use super::bounded_cap;

    #[test]
    fn untrusted_counts_cannot_drive_unbounded_preallocation() {
        assert_eq!(bounded_cap(u32::MAX as usize, 12, 6), 2);
        assert_eq!(bounded_cap(5, 0, 24), 0);
        assert_eq!(bounded_cap(3, 1000, 24), 3);
        assert_eq!(bounded_cap(3, 1000, 0), 3, "zero minimum must not divide by zero");
    }
}

// ===== 枚举码（wire 上只走整数，跨语言按此表）=====

/// `ConfigGroup` → 码（0 GAME / 1 DEBUG / 2 REPLACE）。
pub fn group_code(group: ConfigGroup) -> u8 {
    match group {
        ConfigGroup::Game => 0,
        ConfigGroup::Debug => 1,
        ConfigGroup::Replace => 2,
    }
}

pub fn group_from_code(code: u8) -> Option<ConfigGroup> {
    match code {
        0 => Some(ConfigGroup::Game),
        1 => Some(ConfigGroup::Debug),
        2 => Some(ConfigGroup::Replace),
        _ => None,
    }
}

/// `SettingsKind` → 码（0 BOOL / 1 INT / 2 STRING / 3 ENUM，`SettingsModel.kt:14-19`）。
pub fn kind_code(kind: SettingsKind) -> u8 {
    match kind {
        SettingsKind::Bool => 0,
        SettingsKind::Int => 1,
        SettingsKind::String => 2,
        SettingsKind::Enum => 3,
    }
}

pub fn kind_from_code(code: u8) -> Option<SettingsKind> {
    match code {
        0 => Some(SettingsKind::Bool),
        1 => Some(SettingsKind::Int),
        2 => Some(SettingsKind::String),
        3 => Some(SettingsKind::Enum),
        _ => None,
    }
}

/// `ConfigValueType` → 码 = 它在 [`ConfigValueType::ALL`] 里的下标（13 成员，顺序由活注册表导出）。
pub fn value_type_code(t: ConfigValueType) -> u8 {
    ConfigValueType::ALL
        .iter()
        .position(|x| *x == t)
        .unwrap_or(0) as u8
}

pub fn value_type_from_code(code: u8) -> Option<ConfigValueType> {
    ConfigValueType::ALL.get(code as usize).copied()
}

/// `SettingsRejectReason` → 码（0 未知键 / 1 类型不符 / 2 文本非法 / 3 空文本 / 4 越界 / 5 被钉住）。
pub fn reject_code(reason: SettingsRejectReason) -> u8 {
    match reason {
        SettingsRejectReason::UnknownId => 0,
        SettingsRejectReason::TypeMismatch => 1,
        SettingsRejectReason::InvalidText => 2,
        SettingsRejectReason::EmptyText => 3,
        SettingsRejectReason::OutOfRange => 4,
        SettingsRejectReason::Fixed => 5,
        SettingsRejectReason::ReadOnlyGroup => 6,
    }
}

pub fn reject_from_code(code: u8) -> Option<SettingsRejectReason> {
    match code {
        0 => Some(SettingsRejectReason::UnknownId),
        1 => Some(SettingsRejectReason::TypeMismatch),
        2 => Some(SettingsRejectReason::InvalidText),
        3 => Some(SettingsRejectReason::EmptyText),
        4 => Some(SettingsRejectReason::OutOfRange),
        5 => Some(SettingsRejectReason::Fixed),
        6 => Some(SettingsRejectReason::ReadOnlyGroup),
        _ => None,
    }
}

/// `SettingsResetScope` → 码（0 只读组 / 1 出厂组）。
pub fn reset_scope_code(scope: SettingsResetScope) -> u8 {
    match scope {
        SettingsResetScope::None => 0,
        SettingsResetScope::Factory => 1,
    }
}

pub fn reset_scope_from_code(code: u8) -> Option<SettingsResetScope> {
    match code {
        0 => Some(SettingsResetScope::None),
        1 => Some(SettingsResetScope::Factory),
        _ => None,
    }
}

/// `ConfigClampKind` → 码（顺序即 `effective.rs` 的声明序）。
pub fn clamp_kind_code(kind: ConfigClampKind) -> u8 {
    match kind {
        ConfigClampKind::TooSmallFontSize => 0,
        ConfigClampKind::LineHeightLessThanFontSize => 1,
        ConfigClampKind::TooSmallDisplaySaveData => 2,
        ConfigClampKind::TooLargeDisplaySaveData => 3,
        ConfigClampKind::TooSmallLogSize => 4,
        ConfigClampKind::WinapiUnsupported => 5,
    }
}

pub fn clamp_kind_from_code(code: u8) -> Option<ConfigClampKind> {
    match code {
        0 => Some(ConfigClampKind::TooSmallFontSize),
        1 => Some(ConfigClampKind::LineHeightLessThanFontSize),
        2 => Some(ConfigClampKind::TooSmallDisplaySaveData),
        3 => Some(ConfigClampKind::TooLargeDisplaySaveData),
        4 => Some(ConfigClampKind::TooSmallLogSize),
        5 => Some(ConfigClampKind::WinapiUnsupported),
        _ => None,
    }
}
// ===== 快照（op 25 的回复）=====

/// 快照 → blob 字节。
///
/// 布局：`version(u8)`、诊断段、生效面标量段、组表、条目表、夹取提示表（顺序见各段注释）。
pub fn encode_snapshot(snapshot: &SettingsSnapshot) -> Vec<u8> {
    let mut w = SettingsWriter::new();
    w.u8v(SETTINGS_WIRE_VERSION);
    // 诊断段（`SettingsStore.kt:27-38` 的可见部分）。
    w.u8v(bool_code(snapshot.diagnostics.file_exists));
    w.i32v(snapshot.diagnostics.aborted_at_line.unwrap_or(-1));
    w.u32v(snapshot.diagnostics.dropped_lines as u32);
    w.u32v(snapshot.diagnostics.warning_count as u32);
    w.text(&snapshot.diagnostics.first_warning);
    match &snapshot.diagnostics.error {
        None => w.u8v(0),
        Some(e) => {
            w.u8v(1);
            w.text(e);
        }
    }
    // 生效面标量段（设置页导入/导出存档要用的三项 + 槽数，`SettingsActivity.kt:1145-1151`）。
    w.i32v(snapshot.save_data_nos);
    w.u8v(bool_code(snapshot.system_save_in_binary));
    w.u8v(bool_code(snapshot.zip_save_data));
    w.u8v(bool_code(snapshot.use_save_folder));
    w.u8v(bool_code(snapshot.english_config_output));
    w.u8v(bool_code(snapshot.dirty));
    // 组表。
    w.u32v(snapshot.groups.len() as u32);
    for group in &snapshot.groups {
        w.u8v(group_code(group.group));
        w.u8v(bool_code(group.editable));
        w.text(group.file_name);
    }
    // 条目表（`ConfigStore` 顺序 = `ConfigSpecTable.all` 拼接序）。
    w.u32v(snapshot.entries.len() as u32);
    for entry in &snapshot.entries {
        w.text(entry.key);
        w.u8v(group_code(entry.group));
        w.u8v(kind_code(entry.kind));
        w.u8v(value_type_code(entry.value_type));
        w.u8v(entry_flags(entry));
        w.u8v(reset_scope_code(entry.reset_scope));
        w.text(&entry.value);
        w.text(&entry.default_value);
        w.text(&entry.effective_value);
        w.text(entry.page);
        encode_constraint(&mut w, &entry.constraint);
    }
    // 夹取提示表（只给数据，不给文案）。
    w.u32v(snapshot.notices.len() as u32);
    for notice in &snapshot.notices {
        w.u8v(clamp_kind_code(notice.kind));
        match notice.key {
            None => w.u8v(0),
            Some(k) => {
                w.u8v(1);
                w.text(k);
            }
        }
        w.text(&notice.requested);
        w.text(&notice.effective);
    }
    w.finish()
}

fn bool_code(v: bool) -> u8 {
    if v {
        1
    } else {
        0
    }
}

fn entry_flags(entry: &SettingsEntryView) -> u8 {
    let mut flags = 0u8;
    if entry.fixed {
        flags |= 1;
    }
    if entry.needs_restart {
        flags |= 2;
    }
    if entry.value_is_true {
        flags |= 4;
    }
    if entry.effective_differs {
        flags |= 8;
    }
    flags
}

fn encode_constraint(w: &mut SettingsWriter, constraint: &SettingsConstraint) {
    match constraint {
        SettingsConstraint::None => w.u8v(0),
        SettingsConstraint::IntBounds { min, max } => {
            w.u8v(1);
            w.i32v(*min);
            w.i32v(*max);
        }
        SettingsConstraint::LongBounds { min, max } => {
            w.u8v(4);
            w.i64v(*min);
            w.i64v(*max);
        }
        SettingsConstraint::Choices(choices) => {
            w.u8v(2);
            w.u32v(choices.len() as u32);
            for c in choices {
                w.text(c);
            }
        }
        SettingsConstraint::TextLength {
            min_length,
            max_length,
        } => {
            w.u8v(3);
            w.i32v(*min_length);
            w.i32v(*max_length);
        }
    }
}

/// 快照 blob → 结构（Kotlin 侧不需要，Rust 侧用于跨语言往返与 ffi 自检）。
pub fn decode_snapshot(bytes: &[u8]) -> Option<SettingsSnapshot> {
    let mut r = SettingsReader::new(bytes);
    if r.u8v()? != SETTINGS_WIRE_VERSION {
        return None;
    }
    let file_exists = r.u8v()? != 0;
    let aborted = r.i32v()?;
    let dropped_lines = r.u32v()? as usize;
    let warning_count = r.u32v()? as usize;
    let first_warning = r.text()?;
    let error = match r.u8v()? {
        0 => None,
        1 => Some(r.text()?),
        _ => return None,
    };
    let save_data_nos = r.i32v()?;
    let system_save_in_binary = r.u8v()? != 0;
    let zip_save_data = r.u8v()? != 0;
    let use_save_folder = r.u8v()? != 0;
    let english_config_output = r.u8v()? != 0;
    let dirty = r.u8v()? != 0;
    let group_count = r.u32v()? as usize;
    let mut groups: Vec<SettingsGroupView> =
        Vec::with_capacity(bounded_cap(group_count, r.remaining(), 6));
    for _ in 0..group_count {
        let group = group_from_code(r.u8v()?)?;
        let editable = r.u8v()? != 0;
        let file_name_wire = r.text()?;
        let file_name = crate::settings::group_file_name(group);
        if file_name_wire != file_name {
            return None;
        }
        groups.push(SettingsGroupView {
            group,
            file_name,
            editable,
            entries: Vec::new(),
        });
    }
    let entry_count = r.u32v()? as usize;
    let mut entries: Vec<SettingsEntryView> =
        Vec::with_capacity(bounded_cap(entry_count, r.remaining(), 24));
    for _ in 0..entry_count {
        let key = canonical_key(r.text()?)?;
        let group = group_from_code(r.u8v()?)?;
        let kind = kind_from_code(r.u8v()?)?;
        let value_type = value_type_from_code(r.u8v()?)?;
        let flags = r.u8v()?;
        let reset_scope = reset_scope_from_code(r.u8v()?)?;
        let value = r.text()?;
        let default_value = r.text()?;
        let effective_value = r.text()?;
        let page = canonical_page(r.text()?)?;
        let constraint = decode_constraint(&mut r)?;
        entries.push(SettingsEntryView {
            key,
            group,
            kind,
            value_type,
            value,
            value_is_true: flags & 4 != 0,
            default_value,
            effective_value,
            effective_differs: flags & 8 != 0,
            constraint,
            fixed: flags & 1 != 0,
            needs_restart: flags & 2 != 0,
            reset_scope,
            page,
        });
    }
    for group in groups.iter_mut() {
        group.entries = entries.iter().filter(|e| e.group == group.group).cloned().collect();
    }
    let notice_count = r.u32v()? as usize;
    let mut notices: Vec<SettingsNoticeView> =
        Vec::with_capacity(bounded_cap(notice_count, r.remaining(), 13));
    for _ in 0..notice_count {
        let kind = clamp_kind_from_code(r.u8v()?)?;
        let key = match r.u8v()? {
            0 => None,
            1 => Some(canonical_key(r.text()?)?),
            _ => return None,
        };
        let requested = r.text()?;
        let effective = r.text()?;
        notices.push(SettingsNoticeView {
            kind,
            key,
            requested,
            effective,
        });
    }
    if !r.is_empty() {
        return None;
    }
    Some(SettingsSnapshot {
        diagnostics: SettingsLoadDiagnostics {
            file_exists,
            aborted_at_line: if aborted < 0 { None } else { Some(aborted) },
            dropped_lines,
            warning_count,
            first_warning,
            first_warning_key: None,
            error,
        },
        entries,
        groups,
        save_data_nos,
        system_save_in_binary,
        zip_save_data,
        use_save_folder,
        english_config_output,
        notices,
        dirty,
    })
}

/// 解码校验：key 必须是已知配置键名（ASCII 大小写不敏感），返回枚举自带的静态规范名。
fn canonical_key(s: String) -> Option<&'static str> {
    ConfigKey::from_name(&s).map(|k| k.name())
}

/// 解码校验：page 必须是 [`crate::settings::PAGE_ORDER`] 之一或只读组的 `"OTHER"`。
fn canonical_page(s: String) -> Option<&'static str> {
    crate::settings::PAGE_ORDER
        .iter()
        .copied()
        .find(|p| *p == s)
        .or_else(|| (s == "OTHER").then_some("OTHER"))
}

fn decode_constraint(r: &mut SettingsReader<'_>) -> Option<SettingsConstraint> {
    match r.u8v()? {
        0 => Some(SettingsConstraint::None),
        1 => {
            let min = r.i32v()?;
            let max = r.i32v()?;
            Some(SettingsConstraint::IntBounds { min, max })
        }
        2 => {
            let n = r.u32v()? as usize;
            let mut choices = Vec::with_capacity(bounded_cap(n, r.remaining(), 4));
            for _ in 0..n {
                choices.push(r.text()?);
            }
            Some(SettingsConstraint::Choices(choices))
        }
        3 => {
            let min_length = r.i32v()?;
            let max_length = r.i32v()?;
            Some(SettingsConstraint::TextLength {
                min_length,
                max_length,
            })
        }
        4 => {
            let min = r.i64v()?;
            let max = r.i64v()?;
            Some(SettingsConstraint::LongBounds { min, max })
        }
        _ => None,
    }
}

// ===== 写回/重置/保存/丢弃的回复 =====

/// op 26 回复：`version`、`accepted(u8)`、`reason(u8)`、`key`、`value`（被接受值的文本形态）、`message`。
///
/// 内核结果没有 UI 文案；`rejected_message` 是 FFI/壳层按既定协议语言渲染的明细，已接受时忽略。
/// 保留原 `message: Text` 槽，避免破坏 Android 设置页的既有 v1 解码器。
pub fn encode_apply_reply(result: &SettingsSetResult, rejected_message: &str) -> Vec<u8> {
    let mut w = SettingsWriter::new();
    w.u8v(SETTINGS_WIRE_VERSION);
    match result {
        SettingsSetResult::Applied { id, value } => {
            w.u8v(1);
            w.u8v(reject_code(SettingsRejectReason::UnknownId));
            w.text(id);
            w.text(&crate::settings::display(value));
            w.text("");
        }
        SettingsSetResult::Rejected {
            id,
            reason,
            detail: _,
        } => {
            w.u8v(0);
            w.u8v(reject_code(*reason));
            w.text(id);
            w.text("");
            w.text(rejected_message);
        }
    }
    w.finish()
}

/// op 26 回复解码：`(accepted, reason, key, value, message)`。
pub fn decode_apply_reply(bytes: &[u8]) -> Option<(bool, SettingsRejectReason, String, String, String)> {
    let mut r = SettingsReader::new(bytes);
    if r.u8v()? != SETTINGS_WIRE_VERSION {
        return None;
    }
    let accepted = r.u8v()? != 0;
    let reason = reject_from_code(r.u8v()?)?;
    let key = r.text()?;
    let value = r.text()?;
    let message = r.text()?;
    if !r.is_empty() {
        return None;
    }
    Some((accepted, reason, key, value, message))
}

/// op 27 回复：`version`、`written(u32)`、`pinned(u32)`、`failed(u32)`（v1 追加诊断字段）。
pub fn encode_reset_reply(outcome: SettingsResetOutcome) -> Vec<u8> {
    let mut w = SettingsWriter::new();
    w.u8v(SETTINGS_WIRE_VERSION);
    w.u32v(outcome.written as u32);
    w.u32v(outcome.pinned as u32);
    w.u32v(outcome.failed as u32);
    w.finish()
}

pub fn decode_reset_reply(bytes: &[u8]) -> Option<SettingsResetOutcome> {
    let mut r = SettingsReader::new(bytes);
    if r.u8v()? != SETTINGS_WIRE_VERSION {
        return None;
    }
    let written = r.u32v()? as usize;
    let pinned = r.u32v()? as usize;
    // 向后兼容旧 3 字段回复：缺 failed 视为 0；新回复必须完整且无尾随字节。
    let failed = if r.is_empty() { 0 } else { r.u32v()? as usize };
    if !r.is_empty() {
        return None;
    }
    Some(SettingsResetOutcome { written, pinned, failed })
}

/// op 28 回复：`version`、`written(u8)`、`has_error(+Text)`、热更键表、重启键表。
pub fn encode_save_reply(outcome: &SettingsSaveOutcome) -> Vec<u8> {
    let mut w = SettingsWriter::new();
    w.u8v(SETTINGS_WIRE_VERSION);
    w.u8v(bool_code(outcome.written));
    match &outcome.error {
        None => w.u8v(0),
        Some(e) => {
            w.u8v(1);
            w.text(e);
        }
    }
    w.u32v(outcome.impact.hot.len() as u32);
    for key in &outcome.impact.hot {
        w.text(key.name());
    }
    w.u32v(outcome.impact.restart.len() as u32);
    for key in &outcome.impact.restart {
        w.text(key.name());
    }
    w.finish()
}

/// op 28 回复解码：`(written, error, hot, restart)`。
pub fn decode_save_reply(bytes: &[u8]) -> Option<(bool, Option<String>, Vec<String>, Vec<String>)> {
    let mut r = SettingsReader::new(bytes);
    if r.u8v()? != SETTINGS_WIRE_VERSION {
        return None;
    }
    let written = r.u8v()? != 0;
    let error = match r.u8v()? {
        0 => None,
        1 => Some(r.text()?),
        _ => return None,
    };
    let hot_n = r.u32v()? as usize;
    let mut hot = Vec::with_capacity(bounded_cap(hot_n, r.remaining(), 4));
    for _ in 0..hot_n {
        hot.push(r.text()?);
    }
    let restart_n = r.u32v()? as usize;
    let mut restart = Vec::with_capacity(bounded_cap(restart_n, r.remaining(), 4));
    for _ in 0..restart_n {
        restart.push(r.text()?);
    }
    if !r.is_empty() {
        return None;
    }
    Some((written, error, hot, restart))
}

/// op 29 回复：`version`、`restored(u32)`。
pub fn encode_discard_reply(restored: usize) -> Vec<u8> {
    let mut w = SettingsWriter::new();
    w.u8v(SETTINGS_WIRE_VERSION);
    w.u32v(restored as u32);
    w.finish()
}

pub fn decode_discard_reply(bytes: &[u8]) -> Option<usize> {
    let mut r = SettingsReader::new(bytes);
    if r.u8v()? != SETTINGS_WIRE_VERSION {
        return None;
    }
    let restored = r.u32v()? as usize;
    Some(restored)
}

#[cfg(test)]
mod long_bounds_wire_tests {
    use super::*;

    #[test]
    fn long_bounds_roundtrip_without_i32_narrowing() {
        let constraint = SettingsConstraint::LongBounds {
            min: i64::MIN + 1,
            max: i64::MAX - 1,
        };
        let mut writer = SettingsWriter::new();
        encode_constraint(&mut writer, &constraint);
        let bytes = writer.finish();
        let mut reader = SettingsReader::new(&bytes);
        assert_eq!(decode_constraint(&mut reader), Some(constraint));
        assert!(reader.is_empty());
    }
}
