//! 两份 v1 快照的首个分歧定位（移植 `snapshot/RuntimeSnapshotDiff.kt`）。
//!
//! 纯函数、确定顺序（Kotlin `:11-21`）：头部标量 → 头部 project 键字典序 → 按 a 节序逐节
//! （缺席记 `(section)`）→ 补 b 独有节；节内按 a 字段序、列表按下标、Blob 按字节首差。
//! 第一条分歧即「首差」，顺序固定是硬要求。

use crate::snapshot_codec::{Snapshot, SnapshotSection, SnapshotValue};
use sha2::{Digest, Sha256};

/// 单值展示上限（字符），Kotlin `RuntimeSnapshotDiff.kt:32`。
pub const MAX_VALUE_CHARS: usize = 120;
/// 头部比对伪节名（Kotlin `:49`）。
pub const HEADER: &str = "header";

/// 一处分歧（Kotlin `Divergence`，`:35`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotDivergence {
    pub section: String,
    pub path: String,
    pub a: String,
    pub b: String,
}

/// diff 结果（Kotlin `Result`，`:43-46`）。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SnapshotDiffResult {
    pub same: bool,
    pub divergences: Vec<SnapshotDivergence>,
}

impl SnapshotDiffResult {
    pub fn first(&self) -> Option<&SnapshotDivergence> {
        self.divergences.first()
    }
}

/// 首差定位唯一公开入口（Kotlin `object RuntimeSnapshotDiff`，`:52-57`）。
pub struct RuntimeSnapshotDiff;
impl RuntimeSnapshotDiff {
    /// 比对两份快照；不再保留同名自由函数别名。
    pub fn diff(a: &Snapshot, b: &Snapshot) -> SnapshotDiffResult {
        let mut out = Vec::new();
        diff_header(a, b, &mut out);
        diff_sections(a, b, &mut out);
        SnapshotDiffResult { same: out.is_empty(), divergences: out }
    }
}

fn diff_header(a: &Snapshot, b: &Snapshot, out: &mut Vec<SnapshotDivergence>) {
    let ha = &a.header;
    let hb = &b.header;
    add_if_differs(out, "buildStamp", &ha.build_stamp, &hb.build_stamp, HEADER);
    add_if_differs(out, "createdAt", &ha.created_at, &hb.created_at, HEADER);
    add_if_differs(out, "saveIdentity", &ha.save_identity, &hb.save_identity, HEADER);
    add_if_differs(out, "truncated", &a.truncated.to_string(), &b.truncated.to_string(), HEADER);
    let mut keys: Vec<&str> = ha.project_identity.iter().map(|(k, _)| k.as_str())
        .chain(hb.project_identity.iter().map(|(k, _)| k.as_str())).collect();
    keys.sort();
    keys.dedup();
    for key in keys {
        let va = ha.project_identity.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str());
        let vb = hb.project_identity.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str());
        if va != vb {
            out.push(SnapshotDivergence {
                section: HEADER.to_string(),
                path: format!("project.{key}"),
                a: render_nullable(va),
                b: render_nullable(vb),
            });
        }
    }
    // extra（诊断附加键）同样参与比对：按字典序 union，排除仅内部保留前缀。
    const RESERVED: [&str; 4] = ["buildStamp", "createdAt", "saveIdentity", "truncated"];
    let mut extra_keys: Vec<&str> = ha.extra.iter().map(|(k, _)| k.as_str())
        .chain(hb.extra.iter().map(|(k, _)| k.as_str()))
        .filter(|k| !RESERVED.contains(k) && !k.starts_with("project.") && !k.is_empty())
        .collect();
    extra_keys.sort_unstable();
    extra_keys.dedup();
    for key in extra_keys {
        let va = ha.extra.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str());
        let vb = hb.extra.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str());
        if va != vb {
            out.push(SnapshotDivergence {
                section: HEADER.to_string(),
                path: format!("extra.{key}"),
                a: render_nullable(va),
                b: render_nullable(vb),
            });
        }
    }
}

fn diff_sections(a: &Snapshot, b: &Snapshot, out: &mut Vec<SnapshotDivergence>) {
    let b_by_name: std::collections::HashMap<&str, &SnapshotSection> =
        b.sections.iter().map(|s| (s.name.as_str(), s)).collect();
    let mut seen = std::collections::HashSet::new();
    for section in &a.sections {
        seen.insert(section.name.clone());
        match b_by_name.get(section.name.as_str()) {
            None => out.push(SnapshotDivergence {
                section: section.name.clone(),
                path: "(section)".into(),
                a: "present".into(),
                b: "absent".into(),
            }),
            Some(other) => diff_section(section, other, out),
        }
    }
    for section in &b.sections {
        if !seen.contains(&section.name) {
            out.push(SnapshotDivergence {
                section: section.name.clone(),
                path: "(section)".into(),
                a: "absent".into(),
                b: "present".into(),
            });
        }
    }
}

fn diff_section(a: &SnapshotSection, b: &SnapshotSection, out: &mut Vec<SnapshotDivergence>) {
    for (name, value_a) in &a.fields {
        match b.field(name) {
            None => out.push(SnapshotDivergence {
                section: a.name.clone(),
                path: name.clone(),
                a: render_value(value_a),
                b: "absent".into(),
            }),
            Some(value_b) => diff_value(&a.name, name, value_a, value_b, out),
        }
    }
    for (name, value_b) in &b.fields {
        if !a.fields.iter().any(|(k, _)| k == name) {
            out.push(SnapshotDivergence {
                section: a.name.clone(),
                path: name.clone(),
                a: "absent".into(),
                b: render_value(value_b),
            });
        }
    }
}

fn diff_value(section: &str, path: &str, a: &SnapshotValue, b: &SnapshotValue, out: &mut Vec<SnapshotDivergence>) {
    match (a, b) {
        (SnapshotValue::Text(x), SnapshotValue::Text(y)) => add_if_differs(out, path, x, y, section),
        (SnapshotValue::Int64(x), SnapshotValue::Int64(y)) => add_if_differs(out, path, &x.to_string(), &y.to_string(), section),
        (SnapshotValue::Bool(x), SnapshotValue::Bool(y)) => add_if_differs(out, path, &x.to_string(), &y.to_string(), section),
        (SnapshotValue::TextList(x), SnapshotValue::TextList(y)) => diff_list(section, path, x, y, out),
        (SnapshotValue::IntList(x), SnapshotValue::IntList(y)) => {
            let sx: Vec<String> = x.iter().map(|v| v.to_string()).collect();
            let sy: Vec<String> = y.iter().map(|v| v.to_string()).collect();
            diff_list(section, path, &sx, &sy, out);
        }
        (SnapshotValue::Blob(x), SnapshotValue::Blob(y)) => diff_blob(section, path, x, y, out),
        _ => out.push(SnapshotDivergence {
            section: section.to_string(),
            path: path.to_string(),
            a: label(a).to_string(),
            b: label(b).to_string(),
        }),
    }
}

fn diff_list(section: &str, path: &str, a: &[String], b: &[String], out: &mut Vec<SnapshotDivergence>) {
    let limit = a.len().min(b.len());
    for i in 0..limit {
        if a[i] != b[i] {
            out.push(SnapshotDivergence {
                section: section.to_string(),
                path: format!("{path}[{i}]"),
                a: render_string(&a[i]),
                b: render_string(&b[i]),
            });
        }
    }
    if a.len() != b.len() {
        out.push(SnapshotDivergence {
            section: section.to_string(),
            path: format!("{path}.length"),
            a: a.len().to_string(),
            b: b.len().to_string(),
        });
    }
}

fn diff_blob(section: &str, path: &str, a: &[u8], b: &[u8], out: &mut Vec<SnapshotDivergence>) {
    let limit = a.len().min(b.len());
    let mut at: Option<usize> = None;
    for i in 0..limit {
        if a[i] != b[i] {
            at = Some(i);
            break;
        }
    }
    if let Some(i) = at {
        out.push(SnapshotDivergence {
            section: section.to_string(),
            path: format!("{path}[{i}]"),
            a: format!("0x{:02x}", a[i]),
            b: format!("0x{:02x}", b[i]),
        });
    }
    if a.len() != b.len() {
        out.push(SnapshotDivergence {
            section: section.to_string(),
            path: format!("{path}.length"),
            a: a.len().to_string(),
            b: b.len().to_string(),
        });
    }
}

fn add_if_differs(out: &mut Vec<SnapshotDivergence>, path: &str, a: &str, b: &str, section: &str) {
    if a != b {
        out.push(SnapshotDivergence {
            section: section.to_string(),
            path: path.to_string(),
            a: render_string(a),
            b: render_string(b),
        });
    }
}

fn label(value: &SnapshotValue) -> &'static str {
    match value {
        SnapshotValue::Text(_) => "text",
        SnapshotValue::Int64(_) => "int",
        SnapshotValue::Bool(_) => "bool",
        SnapshotValue::TextList(_) => "textList",
        SnapshotValue::IntList(_) => "intList",
        SnapshotValue::Blob(_) => "blob",
    }
}

fn render_value(value: &SnapshotValue) -> String {
    match value {
        SnapshotValue::Text(s) => render_string(s),
        SnapshotValue::Int64(v) => v.to_string(),
        SnapshotValue::Bool(v) => v.to_string(),
        SnapshotValue::TextList(items) => format!("textList(len={})", items.len()),
        SnapshotValue::IntList(items) => format!("intList(len={})", items.len()),
        SnapshotValue::Blob(bytes) => render_blob(bytes),
    }
}

fn render_nullable(raw: Option<&str>) -> String {
    match raw {
        None => "absent".to_string(),
        Some(s) => render_string(s),
    }
}

fn render_string(raw: &str) -> String {
    let one_line = raw
        .replace('\\', "\\\\")
        .replace('\n', "\\n")
        .replace('\r', "\\r")
        .replace('\t', "\\t");
    if one_line.chars().count() <= MAX_VALUE_CHARS {
        one_line
    } else {
        let head: String = one_line.chars().take(MAX_VALUE_CHARS).collect();
        format!("{head}…(len={})", one_line.chars().count())
    }
}

fn render_blob(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let digest = hasher.finalize();
    let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    format!("bytes={} sha256={}…", bytes.len(), &hex[..16])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::snapshot_codec::SnapshotHeader;

    fn snap_with(secs: Vec<SnapshotSection>, truncated: bool) -> Snapshot {
        Snapshot { header: SnapshotHeader::default(), sections: secs, truncated }
    }

    #[test]
    fn header_and_section_order_first_divergence() {
        let mut a = SnapshotSection::new("vm");
        a.set("x", SnapshotValue::Int64(1));
        let mut b = SnapshotSection::new("vm");
        b.set("x", SnapshotValue::Int64(2));
        let r = RuntimeSnapshotDiff::diff(&snap_with(vec![a], false), &snap_with(vec![b], false));
        assert!(!r.same);
        assert_eq!(r.first().unwrap().path, "x");
        assert_eq!(r.first().unwrap().a, "1");
        assert_eq!(r.first().unwrap().b, "2");
    }

    #[test]
    fn list_length_and_element_difference() {
        let mut a = SnapshotSection::new("vm");
        a.set("items", SnapshotValue::TextList(vec!["a".into(), "b".into()]));
        let mut b = SnapshotSection::new("vm");
        b.set("items", SnapshotValue::TextList(vec!["c".into()]));
        let r = RuntimeSnapshotDiff::diff(&snap_with(vec![a], false), &snap_with(vec![b], false));
        let paths: Vec<&str> = r.divergences.iter().map(|d| d.path.as_str()).collect();
        // 下标按 min 长度比（items[0] 不同），长度差另记 items.length；不逐个记越界尾项。
        assert!(paths.contains(&"items[0]"));
        assert!(paths.contains(&"items.length"));
    }

    #[test]
    fn missing_section_is_reported_in_both_directions() {
        let mut a = SnapshotSection::new("vm");
        a.set("x", SnapshotValue::Int64(1));
        let mut only_b = SnapshotSection::new("audit");
        only_b.set("flag", SnapshotValue::Bool(true));
        // a 有 vm、b 无 → a present / b absent。
        let r = RuntimeSnapshotDiff::diff(&snap_with(vec![a.clone()], false), &snap_with(vec![only_b.clone()], false));
        assert!(!r.same);
        let lost = r.divergences.iter().find(|d| d.section == "vm").expect("missing vm on b");
        assert_eq!((lost.path.as_str(), lost.a.as_str(), lost.b.as_str()), ("(section)", "present", "absent"));
        // b 独有的 audit → a absent / b present。
        let gained = r.divergences.iter().find(|d| d.section == "audit").expect("extra audit on b");
        assert_eq!((gained.path.as_str(), gained.a.as_str(), gained.b.as_str()), ("(section)", "absent", "present"));
        // 单侧空快照同样分别记录。
        let left_only = RuntimeSnapshotDiff::diff(&snap_with(vec![a], false), &snap_with(vec![], false));
        assert!(left_only.divergences.iter().any(|d| d.section == "vm" && d.a == "present" && d.b == "absent"));
        let right_only = RuntimeSnapshotDiff::diff(&snap_with(vec![], false), &snap_with(vec![only_b], false));
        assert!(right_only.divergences.iter().any(|d| d.section == "audit" && d.a == "absent" && d.b == "present"));
    }
}

#[cfg(test)]
mod host_builtins_p3_tests {
    use super::*;
    use crate::snapshot_codec::{Snapshot, SnapshotHeader, SnapshotSection};

    fn snap(extra: Vec<(&str, &str)>, sections: Vec<SnapshotSection>) -> Snapshot {
        Snapshot {
            header: SnapshotHeader {
                extra: extra.into_iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
                ..Default::default()
            },
            sections,
            truncated: false,
        }
    }

    #[test]
    fn diff_compares_extra_keys_in_sorted_order() {
        let a = snap(vec![("zeta", "1"), ("alpha", "1")], vec![]);
        let b = snap(vec![], vec![]);
        let r = RuntimeSnapshotDiff::diff(&a, &b);
        assert!(!r.same);
        let paths: Vec<&str> = r.divergences.iter().map(|d| d.path.as_str()).collect();
        assert_eq!(paths, vec!["extra.alpha", "extra.zeta"]);
        assert_eq!(r.divergences[0].section, HEADER);
        assert_eq!(r.divergences[0].b, "absent");
        let same = RuntimeSnapshotDiff::diff(&a, &a.clone());
        assert!(same.same);
    }

    #[test]
    fn section_absent_uses_section_path_and_present_absent_wording() {
        let vm = SnapshotSection { name: "vm".into(), fields: vec![("callDepth".into(), SnapshotValue::Int64(1))] };
        let a = snap(vec![], vec![vm]);
        let b = snap(vec![], vec![]);
        let r = RuntimeSnapshotDiff::diff(&a, &b);
        assert_eq!(r.divergences.len(), 1);
        let d = &r.divergences[0];
        assert_eq!((d.section.as_str(), d.path.as_str(), d.a.as_str(), d.b.as_str()), ("vm", "(section)", "present", "absent"));
    }
}
