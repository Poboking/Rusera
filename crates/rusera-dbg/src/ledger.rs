//! bug 台账（与 Kotlin `Ledger.kt` 的 `CmdLedger` / `Ledger` 同口径）：
//! - `sweep.jsonl` 终态记录 → 按 key 取最后一条（RUNNING 跳过）；
//! - 指纹 = sha256(cls | funcName | line | pc | 归一化 message)，归一化 = `[0-9]+`→`#`、
//!   连续空白折叠成单空格、去首尾；
//! - diff 以指纹为最小单位：head 有 base 无 = 新增（base 该函数无任何失败）/
//!   回归（base 该函数曾以别的指纹失败）；base 有 head 无 = 修复；两侧都有 = 共有。

use std::collections::HashMap;
use std::hash::Hash;
use std::path::Path;

use crate::jsonl::{self, JVal};
use crate::sha256::sha256_hex;

/// 一条 sweep 终态记录（sweep.jsonl 的一行；schema 与 Kotlin `SweptRecord` 同字段同名）。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SweptRecord {
    pub fn_name: String,
    pub key: String,
    pub status: String,
    pub cls: String,
    pub line: i32,
    pub pc: i32,
    pub msg: String,
    pub steps: i64,
    pub elapsed_ms: i64,
    pub covered: i32,
    pub stmts: i32,
    pub file: String,
}

impl SweptRecord {
    pub fn failed(&self) -> bool {
        self.status != "PASS"
    }

    /// 语句覆盖率%（一位小数；分母不可得时 "-1"）。
    pub fn cover_pct(&self) -> String {
        if self.covered < 0 || self.stmts <= 0 {
            "-1".to_string()
        } else {
            format!("{:.1}", self.covered as f64 * 100.0 / self.stmts as f64)
        }
    }

    pub fn to_json(&self) -> String {
        serde_json::json!({
            "fn": self.fn_name, "key": self.key, "status": self.status, "cls": self.cls,
            "line": self.line, "pc": self.pc, "msg": self.msg, "steps": self.steps,
            "elapsedMs": self.elapsed_ms, "covered": self.covered, "stmts": self.stmts,
            "coverPct": self.cover_pct(), "file": self.file,
        }).to_string()
    }

    /// 从平面对象字段还原（缺字段按默认；无 key 返回 None）。
    pub fn from_fields(fields: &[(String, JVal)]) -> Option<SweptRecord> {
        let get = |k: &str| jsonl::field(fields, k);
        let key = get("key")?.as_str().to_string();
        Some(SweptRecord {
            fn_name: get("fn").map(|v| v.as_str().to_string()).unwrap_or_else(|| key.clone()),
            key,
            status: get("status").map(|v| v.as_str().to_string()).unwrap_or_else(|| "-".into()),
            cls: get("cls").map(|v| v.as_str().to_string()).unwrap_or_else(|| "-".into()),
            line: get("line").and_then(|v| v.as_i64()).map(|v| v as i32).unwrap_or(-1),
            pc: get("pc").and_then(|v| v.as_i64()).map(|v| v as i32).unwrap_or(-1),
            msg: get("msg").map(|v| v.as_str().to_string()).unwrap_or_default(),
            steps: get("steps").and_then(|v| v.as_i64()).unwrap_or(-1),
            elapsed_ms: get("elapsedMs").and_then(|v| v.as_i64()).unwrap_or(-1),
            covered: get("covered").and_then(|v| v.as_i64()).map(|v| v as i32).unwrap_or(-1),
            stmts: get("stmts").and_then(|v| v.as_i64()).map(|v| v as i32).unwrap_or(-1),
            file: get("file").map(|v| v.as_str().to_string()).unwrap_or_else(|| "-".into()),
        })
    }

    pub fn from_line(line: &str) -> Option<SweptRecord> {
        let fields = jsonl::parse_flat(line)?;
        SweptRecord::from_fields(&fields)
    }
}

/// 确定性有序 map（Vec 保首次插入序 + HashMap 索引，插入/查询 O(1)）。
#[derive(Clone, Debug)]
pub struct OrderedMap<K, V> {
    items: Vec<(K, V)>,
    index: HashMap<K, usize>,
}

impl<K: Eq + Hash + Clone, V> Default for OrderedMap<K, V> {
    fn default() -> Self {
        Self::new()
    }
}

impl<K: Eq + Hash + Clone, V> OrderedMap<K, V> {
    pub fn new() -> Self {
        OrderedMap { items: Vec::new(), index: HashMap::new() }
    }
    pub fn insert(&mut self, k: K, v: V) {
        if let Some(&slot) = self.index.get(&k) {
            self.items[slot].1 = v;
        } else {
            let slot = self.items.len();
            self.index.insert(k.clone(), slot);
            self.items.push((k, v));
        }
    }
    pub fn contains_key(&self, k: &K) -> bool {
        self.index.contains_key(k)
    }
    pub fn get(&self, k: &K) -> Option<&V> {
        self.index.get(k).map(|&slot| &self.items[slot].1)
    }
    pub fn len(&self) -> usize {
        self.items.len()
    }
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }
    pub fn iter(&self) -> impl Iterator<Item = &(K, V)> {
        self.items.iter()
    }
    pub fn values(&self) -> impl Iterator<Item = &V> {
        self.items.iter().map(|(_, v)| v)
    }
    pub fn keys(&self) -> impl Iterator<Item = &K> {
        self.items.iter().map(|(k, _)| k)
    }
    pub fn retain_keys(&mut self, keep: &dyn Fn(&K) -> bool) {
        self.items.retain(|(k, _)| keep(k));
        self.index = self.items.iter().enumerate().map(|(i, (k, _))| (k.clone(), i)).collect();
    }
}

/// message 归一化：`[0-9]+` → `#`，空白段折叠为单空格，去首尾。
pub fn normalize_message(m: &str) -> String {
    let mut out = String::with_capacity(m.len());
    let mut in_digits = false;
    let mut in_ws = false;
    let mut started = false;
    for ch in m.chars() {
        if ch.is_ascii_digit() {
            if !in_digits {
                out.push('#');
                in_digits = true;
            }
            in_ws = false;
            started = true;
        } else if matches!(ch, ' ' | '\t' | '\n' | '\x0b' | '\x0c' | '\r') {
            if started && !in_ws {
                out.push(' ');
                in_ws = true;
            }
            in_digits = false;
        } else {
            out.push(ch);
            in_digits = false;
            in_ws = false;
            started = true;
        }
    }
    out.trim().to_string()
}

/// sha256(cls | funcName | line | pc | 归一化 message)，小写十六进制；funcName 缺省 `-`。
pub fn fingerprint(cls: &str, func_name: Option<&str>, line: i32, pc: i32, message: &str) -> String {
    let material = format!(
        "{}|{}|{}|{}|{}",
        cls,
        func_name.unwrap_or("-"),
        line,
        pc,
        normalize_message(message)
    );
    sha256_hex(material.as_bytes())
}

/// 读 sweep.jsonl 终态记录：同 key 取最后一条，跳过 RUNNING（BOM 容错在 parse_flat 里）。
pub fn load_terminal(path: &Path) -> Result<OrderedMap<String, SweptRecord>, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("读 sweep.jsonl 失败 {}: {e}", path.display()))?;
    let mut by_key: OrderedMap<String, SweptRecord> = OrderedMap::new();
    for (line_no, line) in text.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let fields = jsonl::parse_flat(line)
            .ok_or_else(|| format!("sweep.jsonl 第{}行不是合法平面 JSON 对象", line_no + 1))?;
        let status = jsonl::field(&fields, "status").map(|v| v.as_str().to_string());
        if status.as_deref() == Some("RUNNING") {
            continue;
        }
        let rec = SweptRecord::from_fields(&fields)
            .ok_or_else(|| format!("sweep.jsonl 第{}行记录字段不完整", line_no + 1))?;
        by_key.insert(rec.key.clone(), rec);
    }
    Ok(by_key)
}

/// diff 结果：新增/回归/修复/共有，各为「指纹 → 记录」有序表。
#[derive(Clone, Debug, Default)]
pub struct DiffResult {
    pub added: OrderedMap<String, SweptRecord>,
    pub regressed: OrderedMap<String, SweptRecord>,
    pub fixed: OrderedMap<String, SweptRecord>,
    pub common: OrderedMap<String, SweptRecord>,
}

fn failures_by_fp<'a, I: Iterator<Item = &'a SweptRecord>>(records: I) -> OrderedMap<String, SweptRecord> {
    let mut out: OrderedMap<String, SweptRecord> = OrderedMap::new();
    for rec in records {
        if !rec.failed() {
            continue;
        }
        let fp = fingerprint(&rec.cls, Some(&rec.fn_name), rec.line, rec.pc, &rec.msg);
        if !out.contains_key(&fp) {
            out.insert(fp, rec.clone());
        }
    }
    out
}

pub fn diff(base: &OrderedMap<String, SweptRecord>, head: &OrderedMap<String, SweptRecord>) -> DiffResult {
    let base_fails = failures_by_fp(base.values());
    let head_fails = failures_by_fp(head.values());
    let base_failed_keys: Vec<String> = base
        .values()
        .filter(|r| r.failed())
        .map(|r| r.key.clone())
        .collect();

    let mut added: OrderedMap<String, SweptRecord> = OrderedMap::new();
    let mut regressed: OrderedMap<String, SweptRecord> = OrderedMap::new();
    for (fp, rec) in head_fails.iter() {
        if base_fails.contains_key(fp) {
            continue;
        }
        if base_failed_keys.contains(&rec.key) {
            regressed.insert(fp.clone(), rec.clone());
        } else {
            added.insert(fp.clone(), rec.clone());
        }
    }
    let mut fixed: OrderedMap<String, SweptRecord> = OrderedMap::new();
    let mut common: OrderedMap<String, SweptRecord> = OrderedMap::new();
    for (fp, rec) in base_fails.iter() {
        if head_fails.contains_key(fp) {
            common.insert(fp.clone(), rec.clone());
        } else {
            fixed.insert(fp.clone(), rec.clone());
        }
    }
    DiffResult {
        added,
        regressed,
        fixed,
        common,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn malformed_ledger_line_is_reported_with_line_number() {
        let path = std::env::temp_dir().join(format!("rusera-ledger-bad-{}.jsonl", std::process::id()));
        std::fs::write(&path, "not-json\n").unwrap();
        let err = load_terminal(&path).unwrap_err();
        assert!(err.contains("第1行"), "unexpected error: {err}");
        let _ = std::fs::remove_file(&path);
    }
}

/// 按 Kotlin `CmdLedger.render` 的文本格式输出 diff。
pub fn render_diff(d: &DiffResult) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "ledger diff: 新增 {} / 回归 {} / 修复 {} / 共有 {}\n\n",
        d.added.len(),
        d.regressed.len(),
        d.fixed.len(),
        d.common.len()
    ));
    let section = |out: &mut String, title: &str, entries: &OrderedMap<String, SweptRecord>| {
        out.push_str(&format!("== {title} ({}) ==\n", entries.len()));
        for (fp, rec) in entries.iter() {
            out.push_str(&format!(
                "  [{}] {} {}:{}:{} fp={}\n",
                rec.status,
                rec.cls,
                rec.fn_name,
                rec.line,
                rec.pc,
                fp.chars().take(12).collect::<String>()
            ));
            let msg = normalize_message(&rec.msg);
            let short: String = msg.chars().take(120).collect();
            out.push_str(&format!("    msg={short}\n"));
        }
        out.push('\n');
    };
    section(&mut out, "新增 NEW", &d.added);
    section(&mut out, "回归 REGRESSED", &d.regressed);
    section(&mut out, "修复 FIXED", &d.fixed);
    out.push_str(&format!("== 共有 UNCHANGED ({}) ==\n", d.common.len()));
    out
}
