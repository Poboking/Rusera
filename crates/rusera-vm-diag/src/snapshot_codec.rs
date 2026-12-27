//! 诊断快照容器 v1（移植 `core-vm/.../snapshot/RuntimeSnapshot.kt`）。
//!
//! 外层 GZIP，解压后布局（Kotlin `RuntimeSnapshot.kt:25-34`）：
//! `RTSNP1\0`(7B) + u32le version(=1) + u32le headerLen + header(UTF-8 key=value)
//! + 重复节表 `u16le nameLen;name;u32le bodyLen;body` + `u16le 0` 终止。
//! 节 body：`i32 fieldCount` + 每字段 `u16le nameLen;name;u8 tag;value`。
//! 未知 tag 拒收、未知节名保留（Kotlin `:41-42`）。坏档一律 [`SnapshotError`]，不裸奔越界。
//!
//! 与 Kotlin 的差异：gzip 由本 crate 直接用 `flate2` 实现（Kotlin 走 `CompressionPort` 注入）；
//! 文件 IO（decodeFile/writeFile）属宿主端口，本模块只给字节编解码，落盘由调用方做原子写。

use flate2::read::GzDecoder;
use flate2::Compression;
use std::io::{Read, Write};

/// 容器魔数 `RTSNP1\0`（7 字节，Kotlin `RuntimeSnapshot.kt:62`）。
pub const MAGIC: [u8; 7] = [0x52, 0x54, 0x53, 0x4E, 0x50, 0x31, 0x00];
/// 当前格式版本（Kotlin `:65`）。
pub const VERSION: i32 = 1;
/// 单文件压缩后上限 16 MiB（Kotlin `:68`）。
pub const DEFAULT_MAX_BYTES: i64 = 16 * 1024 * 1024;
/// 解压后上限 64 MiB，防压缩炸弹（Kotlin `:71`）。
pub const MAX_UNCOMPRESSED_BYTES: i64 = 64 * 1024 * 1024;
/// 头部文本上限 64 KiB（Kotlin `:84`）。
pub const MAX_HEADER_BYTES: usize = 64 * 1024;
const MAX_TRIM_ROUNDS: usize = 24;
const MAX_FIELD_COUNT: i32 = 1_000_000;
const MAX_LIST_COUNT: i32 = 4_000_000;
const MAX_TEXT_BYTES: usize = 48 * 1024 * 1024;

const TAG_TEXT: u8 = b'S'; // 0x53
const TAG_INT: u8 = b'I'; // 0x49
const TAG_BOOL: u8 = b'B'; // 0x42
const TAG_TEXT_LIST: u8 = b'L'; // 0x4C
const TAG_INT_LIST: u8 = b'N'; // 0x4E
const TAG_BLOB: u8 = b'R'; // 0x52

/// 快照不可解析（Kotlin `SnapshotFormatException`，`RuntimeSnapshot.kt:159`）。
#[derive(Debug, Clone)]
pub struct SnapshotError(pub String);

impl std::fmt::Display for SnapshotError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}
impl std::error::Error for SnapshotError {}

fn err(msg: impl Into<String>) -> SnapshotError {
    SnapshotError(msg.into())
}

/// 节字段取值（tag 1:1 映射，Kotlin `RuntimeSnapshot.kt:99-117`）。
#[derive(Debug, Clone, PartialEq)]
pub enum SnapshotValue {
    Text(String),
    Int64(i64),
    Bool(bool),
    TextList(Vec<String>),
    IntList(Vec<i64>),
    Blob(Vec<u8>),
}

impl SnapshotValue {
    pub fn as_text(&self) -> Option<&str> {
        match self {
            SnapshotValue::Text(s) => Some(s),
            _ => None,
        }
    }
    pub fn as_i64(&self) -> Option<i64> {
        match self {
            SnapshotValue::Int64(v) => Some(*v),
            _ => None,
        }
    }
}

/// 一个分节：节名 + 有序字段表（Kotlin `Section`，`:120-126`；Rust 用 Vec 保序）。
#[derive(Debug, Clone, PartialEq)]
pub struct SnapshotSection {
    pub name: String,
    pub fields: Vec<(String, SnapshotValue)>,
}

impl SnapshotSection {
    pub fn new(name: impl Into<String>) -> Self {
        Self { name: name.into(), fields: Vec::new() }
    }
    pub fn field(&self, key: &str) -> Option<&SnapshotValue> {
        self.fields.iter().find(|(k, _)| k == key).map(|(_, v)| v)
    }
    pub fn text(&self, key: &str) -> Option<&str> {
        self.field(key).and_then(SnapshotValue::as_text)
    }
    pub fn long(&self, key: &str) -> Option<i64> {
        self.field(key).and_then(SnapshotValue::as_i64)
    }
    pub fn set(&mut self, key: impl Into<String>, value: SnapshotValue) {
        let key = key.into();
        if let Some(slot) = self.fields.iter_mut().find(|(k, _)| *k == key) {
            slot.1 = value;
        } else {
            self.fields.push((key, value));
        }
    }
}

/// 头部（Kotlin `Header`，`:137-143`）。project/extra 用 Vec 保写入序。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SnapshotHeader {
    pub build_stamp: String,
    pub created_at: String,
    pub save_identity: String,
    pub project_identity: Vec<(String, String)>,
    pub extra: Vec<(String, String)>,
}

/// 一份快照（Kotlin `Snapshot`，`:146-156`）。
#[derive(Debug, Clone, PartialEq)]
pub struct Snapshot {
    pub header: SnapshotHeader,
    pub sections: Vec<SnapshotSection>,
    pub truncated: bool,
}

impl Snapshot {
    pub fn section(&self, name: &str) -> Option<&SnapshotSection> {
        self.sections.iter().find(|s| s.name == name)
    }
    pub fn section_names(&self) -> Vec<&str> {
        self.sections.iter().map(|s| s.name.as_str()).collect()
    }
}

/// 容器入口（Kotlin `object RuntimeSnapshot`，`:56`）。
pub struct RuntimeSnapshot;

impl RuntimeSnapshot {
    /// 编码为落盘字节（外层 GZIP），不施加体积上限（Kotlin `:171-197`）。
    pub fn encode(snapshot: &Snapshot) -> Result<Vec<u8>, SnapshotError> {
        let mut body = Vec::new();
        body.extend_from_slice(&MAGIC);
        put_i32(&mut body, VERSION);
        let header_bytes = encode_header(&snapshot.header, snapshot.truncated)?;
        if header_bytes.len() > MAX_HEADER_BYTES {
            return Err(err(format!(
                "头部过大（{} > {}）：项目身份键过多？",
                header_bytes.len(),
                MAX_HEADER_BYTES
            )));
        }
        put_i32(&mut body, count_i32(header_bytes.len(), "头部字节数")?);
        body.extend_from_slice(&header_bytes);
        for section in &snapshot.sections {
            let name_bytes = section.name.as_bytes();
            if name_bytes.is_empty() || name_bytes.len() > 0xFFFF {
                return Err(err(format!("节名长度非法（{}）: {}", name_bytes.len(), section.name)));
            }
            let payload = encode_section(section)?;
            put_u16(&mut body, name_bytes.len() as u16);
            body.extend_from_slice(name_bytes);
            put_i32(&mut body, count_i32(payload.len(), &format!("节 {} 字节数", section.name))?);
            body.extend_from_slice(&payload);
        }
        put_u16(&mut body, 0);
        gzip_deflate(&body)
    }

    /// 编码并在超 `max_bytes` 时反复截断最长节（Kotlin `:206-221`）。
    pub fn encode_within(snapshot: &Snapshot, max_bytes: i64) -> Result<Vec<u8>, SnapshotError> {
        let mut current = snapshot.clone();
        let mut bytes = Self::encode(&current)?;
        let mut round = 0usize;
        while bytes.len() as i64 > max_bytes && round < MAX_TRIM_ROUNDS {
            let Some(trimmed) = trim_once(&current)? else { break };
            current = Snapshot { truncated: true, ..trimmed };
            bytes = Self::encode(&current)?;
            round += 1;
        }
        Ok(bytes)
    }

    /// 解析落盘字节；任何不合规都抛 [`SnapshotError`]（Kotlin `:224-255`）。
    pub fn decode(bytes: &[u8]) -> Result<Snapshot, SnapshotError> {
        let body = gunzip_inflate_bounded(bytes)?;
        let mut r = Reader::new(&body);
        let magic = r.take(MAGIC.len(), "魔数")?;
        if magic != MAGIC {
            return Err(err(format!(
                "magic 不是 RTSNP1（实测 {}；本文件不是 v1 快照）",
                hex_preview(&magic)
            )));
        }
        let version = r.i32("version")?;
        if version != VERSION {
            return Err(err(format!("版本={version}（本读侧只认 {VERSION}；用对应版本的读侧或重采）")));
        }
        let header_len = r.i32("headerLen")?;
        if header_len < 0 || header_len as usize > MAX_HEADER_BYTES {
            return Err(err(format!("headerLen={header_len}（合法区间 0..{MAX_HEADER_BYTES}）")));
        }
        let header_text = r.text(header_len as usize, "头部")?;
        let (header, truncated) = decode_header(&header_text)?;
        let mut sections = Vec::new();
        loop {
            let name_len = r.u16("节表长度")?;
            if name_len == 0 {
                break;
            }
            let name = r.text(name_len as usize, "节名")?;
            let body_len = r.i32(&format!("节 {name} 长度"))?;
            if body_len < 0 {
                return Err(err(format!("节 {name} 的长度={body_len}（负数非法）")));
            }
            let payload = r.take(body_len as usize, &format!("节 {name} 正文"))?;
            sections.push(decode_section(&name, &payload)?);
        }
        r.expect_end("节表")?;
        Ok(Snapshot { header, sections, truncated })
    }

    /// 只探 gzip 外壳 + 解压前 7 字节是否等于魔数（Kotlin `:291-300`）。
    pub fn is_snapshot(bytes: &[u8]) -> bool {
        if bytes.len() < 4 || bytes[0] != 0x1F || bytes[1] != 0x8B {
            return false;
        }
        let mut dec = GzDecoder::new(bytes);
        let mut head = [0u8; 7];
        match dec.read_exact(&mut head) {
            Ok(()) => head == MAGIC,
            Err(_) => false,
        }
    }

    /// 默认构建戳：`version` + 可选编译指纹（Kotlin `:303-306`；Rust 无系统性质，由宿主注入）。
    pub fn default_build_stamp(version: &str, stamp: Option<&str>) -> String {
        match stamp.map(str::trim).filter(|s| !s.is_empty()) {
            Some(s) => format!("{version}+{s}"),
            None => version.to_string(),
        }
    }
}

/// 自动落盘开关判式（Kotlin `RuntimeSnapshotAutoDump`，`RuntimeSnapshot.kt:688-699`）。
pub struct RuntimeSnapshotAutoDump;

impl RuntimeSnapshotAutoDump {
    /// 系统性质名（Kotlin `:691`）。
    pub const PROPERTY: &'static str = "rusera.snapshot.autodump";
    /// 缺省 false；仅显式 `true`（大小写不敏感、去空白）才开（Kotlin `:698-699`）。
    pub fn enabled(raw: Option<&str>) -> bool {
        raw.map(|s| s.trim().eq_ignore_ascii_case("true")).unwrap_or(false)
    }
}

// ---------------------------------------------------------------------------
// 头部
// ---------------------------------------------------------------------------

const KEY_BUILD_STAMP: &str = "buildStamp";
const KEY_CREATED_AT: &str = "createdAt";
const KEY_SAVE_IDENTITY: &str = "saveIdentity";
const KEY_TRUNCATED: &str = "truncated";
const PROJECT_PREFIX: &str = "project.";

fn encode_header(header: &SnapshotHeader, truncated: bool) -> Result<Vec<u8>, SnapshotError> {
    let mut text = String::new();
    text.push_str(KEY_BUILD_STAMP);
    text.push('=');
    text.push_str(&escape_header(&header.build_stamp));
    text.push('\n');
    text.push_str(KEY_CREATED_AT);
    text.push('=');
    text.push_str(&escape_header(&header.created_at));
    text.push('\n');
    text.push_str(KEY_SAVE_IDENTITY);
    text.push('=');
    text.push_str(&escape_header(&header.save_identity));
    text.push('\n');
    text.push_str(KEY_TRUNCATED);
    text.push('=');
    text.push_str(if truncated { "true" } else { "false" });
    text.push('\n');
    for (file, sha) in &header.project_identity {
        text.push_str(PROJECT_PREFIX);
        text.push_str(&escape_header(file));
        text.push('=');
        text.push_str(&escape_header(sha));
        text.push('\n');
    }
    for (key, value) in &header.extra {
        // 不可表示的键/值不得静默丢弃：返回错误让调用方决定（否则写出读不回的头部）。
        if key.is_empty()
            || key.contains('=')
            || key.contains('\n')
            || key.contains('\\')
            || value.contains('\n')
            || value.contains('\\')
        {
            return Err(err(format!(
                "头部 extra 不可编码：key={key:?}（空/含 '='/换行/反斜杠均非法）"
            )));
        }
        text.push_str(&escape_header(key));
        text.push('=');
        text.push_str(&escape_header(value));
        text.push('\n');
    }
    Ok(text.into_bytes())
}

fn decode_header(text: &str) -> Result<(SnapshotHeader, bool), SnapshotError> {
    let mut build_stamp = String::new();
    let mut created_at = String::new();
    let mut save_identity = String::new();
    let mut truncated = false;
    let mut project = Vec::new();
    let mut extra = Vec::new();
    for line in text.split('\n') {
        if line.is_empty() {
            continue;
        }
        let at = line.find('=');
        let Some(at) = at else {
            return Err(err(format!("头部行缺 '='（{}）", line.chars().take(48).collect::<String>())));
        };
        if at == 0 {
            return Err(err(format!("头部行缺 '='（{}）", line.chars().take(48).collect::<String>())));
        }
        let key = unescape_header(&line[..at]);
        let value = unescape_header(&line[at + 1..]);
        if key == KEY_BUILD_STAMP {
            build_stamp = value;
        } else if key == KEY_CREATED_AT {
            created_at = value;
        } else if key == KEY_SAVE_IDENTITY {
            save_identity = value;
        } else if key == KEY_TRUNCATED {
            truncated = value.eq_ignore_ascii_case("true");
        } else if let Some(rest) = key.strip_prefix(PROJECT_PREFIX) {
            project.push((rest.to_string(), value));
        } else {
            extra.push((key, value));
        }
    }
    Ok((SnapshotHeader { build_stamp, created_at, save_identity, project_identity: project, extra }, truncated))
}

fn escape_header(raw: &str) -> String {
    raw.replace('\\', "\\\\").replace('\n', "\\n").replace('\r', "\\r")
}

fn unescape_header(raw: &str) -> String {
    if !raw.contains('\\') {
        return raw.to_string();
    }
    let chars: Vec<char> = raw.chars().collect();
    let mut out = String::with_capacity(raw.len());
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c != '\\' || i == chars.len() - 1 {
            out.push(c);
            i += 1;
            continue;
        }
        match chars[i + 1] {
            'n' => out.push('\n'),
            'r' => out.push('\r'),
            '\\' => out.push('\\'),
            // 未知转义保留原反斜杠+字符，与 escape_header 对称（\t 不再被吃掉反斜杠）。
            d => {
                out.push('\\');
                out.push(d);
            }
        }
        i += 2;
    }
    out
}

// ---------------------------------------------------------------------------
// 节
// ---------------------------------------------------------------------------

fn encode_section(section: &SnapshotSection) -> Result<Vec<u8>, SnapshotError> {
    let mut out = Vec::new();
    put_i32(&mut out, count_i32(section.fields.len(), "字段数")?);
    for (name, value) in &section.fields {
        let name_bytes = name.as_bytes();
        if name_bytes.is_empty() || name_bytes.len() > 0xFFFF {
            return Err(err(format!(
                "节 {} 字段名长度非法（{} 字节）：{name:?}",
                section.name,
                name_bytes.len()
            )));
        }
        put_u16(&mut out, name_bytes.len() as u16);
        out.extend_from_slice(name_bytes);
        match value {
            SnapshotValue::Text(v) => {
                out.push(TAG_TEXT);
                put_bytes(&mut out, v.as_bytes())?;
            }
            SnapshotValue::Int64(v) => {
                out.push(TAG_INT);
                put_i64(&mut out, *v);
            }
            SnapshotValue::Bool(v) => {
                out.push(TAG_BOOL);
                out.push(if *v { 1 } else { 0 });
            }
            SnapshotValue::TextList(items) => {
                out.push(TAG_TEXT_LIST);
                put_i32(&mut out, count_i32(items.len(), "文本列表条数")?);
                for item in items {
                    put_bytes(&mut out, item.as_bytes())?;
                }
            }
            SnapshotValue::IntList(items) => {
                out.push(TAG_INT_LIST);
                put_i32(&mut out, count_i32(items.len(), "整数列表条数")?);
                for item in items {
                    put_i64(&mut out, *item);
                }
            }
            SnapshotValue::Blob(bytes) => {
                out.push(TAG_BLOB);
                put_bytes(&mut out, bytes)?;
            }
        }
    }
    Ok(out)
}

fn decode_section(name: &str, payload: &[u8]) -> Result<SnapshotSection, SnapshotError> {
    let mut r = Reader::new(payload);
    let count = r.i32(&format!("节 {name} 的字段数"))?;
    if count < 0 || count > MAX_FIELD_COUNT {
        return Err(err(format!("节 {name} 的字段数={count}（合法区间 0..{MAX_FIELD_COUNT}）")));
    }
    let mut fields: Vec<(String, SnapshotValue)> = Vec::with_capacity(count.min(64) as usize);
    let mut seen_names: std::collections::HashSet<String> = std::collections::HashSet::new();
    for k in 0..count {
        let name_len = r.u16(&format!("节 {name} 第 {k} 个字段名长度"))?;
        let field_name = r.text(name_len as usize, &format!("节 {name} 第 {k} 个字段名"))?;
        let tag = r.u8(&format!("节 {name} 字段 {field_name} 的类型"))?;
        let value = match tag {
            TAG_TEXT => {
                let len = checked_i32_len(&mut r, &format!("字段 {field_name} 文本长度"))?;
                SnapshotValue::Text(r.text(len, &format!("字段 {field_name} 文本"))?)
            }
            TAG_INT => SnapshotValue::Int64(r.i64(&format!("字段 {field_name}"))?),
            TAG_BOOL => SnapshotValue::Bool(r.u8(&format!("字段 {field_name}"))? != 0),
            TAG_TEXT_LIST => {
                let n = read_count(&mut r, &format!("字段 {field_name} 项数"))?;
                let mut items = Vec::with_capacity(n.min(1024) as usize);
                for i in 0..n {
                    let len = checked_i32_len(&mut r, &format!("字段 {field_name} 第 {i} 项长度"))?;
                    items.push(r.text(len, &format!("字段 {field_name} 第 {i} 项"))?);
                }
                SnapshotValue::TextList(items)
            }
            TAG_INT_LIST => {
                let n = read_count(&mut r, &format!("字段 {field_name} 项数"))?;
                let mut items = Vec::with_capacity(n.min(1024) as usize);
                for i in 0..n {
                    items.push(r.i64(&format!("字段 {field_name} 第 {i} 项"))?);
                }
                SnapshotValue::IntList(items)
            }
            TAG_BLOB => {
                let len = checked_i32_len(&mut r, &format!("字段 {field_name} 字节数"))?;
                SnapshotValue::Blob(r.take(len, &format!("字段 {field_name} 字节"))?)
            }
            other => {
                return Err(err(format!(
                    "节 {name} 字段 {field_name} 的类型标记=0x{:02x} 不可识别（坏档或更新版本）",
                    other
                )));
            }
        };
        // 哈希查重 O(1)，不再对已有字段线性扫描（最坏 O(n²)）；保留首次出现顺序。
        if !seen_names.insert(field_name.clone()) {
            return Err(err(format!("节 {name} 出现重复字段 {field_name}")));
        }
        fields.push((field_name, value));
    }
    r.expect_end(&format!("节 {name} 正文"))?;
    Ok(SnapshotSection { name: name.to_string(), fields })
}

fn read_count(r: &mut Reader, what: &str) -> Result<i32, SnapshotError> {
    let n = r.i32(what)?;
    if n < 0 || n > MAX_LIST_COUNT {
        return Err(err(format!("{what}={n}（合法区间 0..{MAX_LIST_COUNT}）")));
    }
    Ok(n)
}

/// 读 i32 长度并显式拒绝负数（报「不能为负」而非依赖上限兜底的「过大」）。
fn checked_i32_len(r: &mut Reader, what: &str) -> Result<usize, SnapshotError> {
    let n = r.i32(what)?;
    usize::try_from(n).map_err(|_| err(format!("{what} 不能为负：{n}")))
}

// ---------------------------------------------------------------------------
// 截断
// ---------------------------------------------------------------------------

fn trim_once(snapshot: &Snapshot) -> Result<Option<Snapshot>, SnapshotError> {
    if snapshot.sections.is_empty() {
        return Ok(None);
    }
    let mut victim_index = -1i32;
    let mut victim_size = -1i64;
    for (index, section) in snapshot.sections.iter().enumerate() {
        let size = encode_section(section)?.len() as i64;
        if size > victim_size {
            victim_size = size;
            victim_index = index as i32;
        }
    }
    if victim_index < 0 {
        return Ok(None);
    }
    let idx = victim_index as usize;
    let victim = &snapshot.sections[idx];
    let trimmed_fields = trim_fields(&victim.fields);
    // 单次克隆 header/节表后原地修剪，避免 sections.clone() 再 snapshot.clone() 克隆两遍。
    let mut next = snapshot.clone();
    if trimmed_fields.is_empty() {
        next.sections.remove(idx);
    } else {
        next.sections[idx] = SnapshotSection { name: victim.name.clone(), fields: trimmed_fields };
    }
    Ok(Some(next))
}

fn trim_fields(fields: &[(String, SnapshotValue)]) -> Vec<(String, SnapshotValue)> {
    if fields.is_empty() {
        return fields.to_vec();
    }
    let mut victim_key: Option<&str> = None;
    let mut victim_size = -1i64;
    for (key, value) in fields {
        let size = weight_of(value);
        if size > victim_size {
            victim_size = size;
            victim_key = Some(key.as_str());
        }
    }
    // fields 非空且 weight_of 非负，循环至少命中一项，victim_key 必为 Some。
    let key = victim_key.expect("non-empty fields must select a trim victim");
    let victim = fields.iter().find(|(k, _)| k == key).map(|(_, v)| v);
    let trimmed = victim.and_then(trim_value);
    let mut out = Vec::with_capacity(fields.len());
    for (k, v) in fields {
        if k == key {
            if let Some(t) = &trimmed {
                out.push((k.clone(), t.clone()));
            }
        } else {
            out.push((k.clone(), v.clone()));
        }
    }
    out
}

fn weight_of(value: &SnapshotValue) -> i64 {
    match value {
        SnapshotValue::Text(s) => s.encode_utf16().count() as i64,
        SnapshotValue::Int64(_) => 8,
        SnapshotValue::Bool(_) => 1,
        SnapshotValue::TextList(items) => {
            items.iter().map(|s| s.encode_utf16().count() as i64 + 2).sum()
        }
        SnapshotValue::IntList(items) => items.len() as i64 * 8,
        SnapshotValue::Blob(bytes) => bytes.len() as i64,
    }
}

fn trim_value(value: &SnapshotValue) -> Option<SnapshotValue> {
    match value {
        SnapshotValue::Text(s) => {
            let half = s.chars().count() / 2;
            if half == 0 {
                None
            } else {
                let head: String = s.chars().take(half).collect();
                Some(SnapshotValue::Text(format!("{head}…")))
            }
        }
        SnapshotValue::TextList(items) => {
            let half = items.len() / 2;
            if half == 0 { None } else { Some(SnapshotValue::TextList(items[..half].to_vec())) }
        }
        SnapshotValue::IntList(items) => {
            let half = items.len() / 2;
            if half == 0 { None } else { Some(SnapshotValue::IntList(items[..half].to_vec())) }
        }
        SnapshotValue::Blob(bytes) => {
            let half = bytes.len() / 2;
            if half == 0 { None } else { Some(SnapshotValue::Blob(bytes[..half].to_vec())) }
        }
        SnapshotValue::Int64(_) | SnapshotValue::Bool(_) => None,
    }
}

// ---------------------------------------------------------------------------
// 字节工具
// ---------------------------------------------------------------------------

struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, at: 0 }
    }
    fn remaining(&self) -> usize {
        self.bytes.len().saturating_sub(self.at)
    }
    fn require(&self, n: usize, what: &str) -> Result<(), SnapshotError> {
        if n > self.remaining() {
            return Err(err(format!(
                "{what} 越界（需要 {n} 字节，偏移 {} 处只剩 {}）",
                self.at,
                self.remaining()
            )));
        }
        Ok(())
    }
    fn u8(&mut self, what: &str) -> Result<u8, SnapshotError> {
        self.require(1, what)?;
        let v = self.bytes[self.at];
        self.at += 1;
        Ok(v)
    }
    fn u16(&mut self, what: &str) -> Result<u16, SnapshotError> {
        self.require(2, what)?;
        let v = self.bytes[self.at] as u16 | ((self.bytes[self.at + 1] as u16) << 8);
        self.at += 2;
        Ok(v)
    }
    fn i32(&mut self, what: &str) -> Result<i32, SnapshotError> {
        self.require(4, what)?;
        let mut v = 0i32;
        for k in 0..4 {
            v |= (self.bytes[self.at + k] as i32) << (8 * k);
        }
        self.at += 4;
        Ok(v)
    }
    fn i64(&mut self, what: &str) -> Result<i64, SnapshotError> {
        self.require(8, what)?;
        let mut v = 0i64;
        for k in 0..8 {
            v |= (self.bytes[self.at + k] as i64) << (8 * k);
        }
        self.at += 8;
        Ok(v)
    }
    fn take(&mut self, n: usize, what: &str) -> Result<Vec<u8>, SnapshotError> {
        self.require(n, what)?;
        if n > MAX_TEXT_BYTES {
            return Err(err(format!("{what} 过大（{n} > {MAX_TEXT_BYTES}）")));
        }
        let out = self.bytes[self.at..self.at + n].to_vec();
        self.at += n;
        Ok(out)
    }
    fn text(&mut self, n: usize, what: &str) -> Result<String, SnapshotError> {
        if n > MAX_TEXT_BYTES {
            return Err(err(format!("{what} 过大（{n} > {MAX_TEXT_BYTES}）")));
        }
        let raw = self.take(n, what)?;
        String::from_utf8(raw).map_err(|e| err(format!("{what} 不是合法 UTF-8：{e}")))
    }
    fn expect_end(&self, what: &str) -> Result<(), SnapshotError> {
        if self.remaining() != 0 {
            return Err(err(format!("{what} 之后还有 {} 字节多余数据", self.remaining())));
        }
        Ok(())
    }
}

fn put_u16(out: &mut Vec<u8>, v: u16) {
    out.extend_from_slice(&v.to_le_bytes());
}
fn put_i32(out: &mut Vec<u8>, v: i32) {
    out.extend_from_slice(&v.to_le_bytes());
}
fn put_i64(out: &mut Vec<u8>, v: i64) {
    out.extend_from_slice(&v.to_le_bytes());
}
fn put_bytes(out: &mut Vec<u8>, bytes: &[u8]) -> Result<(), SnapshotError> {
    put_i32(out, count_i32(bytes.len(), "字节块长度")?);
    out.extend_from_slice(bytes);
    Ok(())
}

/// `usize → i32` 不得静默截断：超过 i32::MAX 的计数/长度返回 [`SnapshotError`]。
fn count_i32(len: usize, what: &str) -> Result<i32, SnapshotError> {
    i32::try_from(len).map_err(|_| err(format!("{what} 超出 i32 上限：{len}")))
}

fn gzip_deflate(raw: &[u8]) -> Result<Vec<u8>, SnapshotError> {
    // 固定 gzip 头 mtime=0、OS=255(unknown)，跨时刻/平台输出确定。
    let mut enc = flate2::GzBuilder::new()
        .mtime(0)
        .operating_system(255)
        .write(Vec::new(), Compression::default());
    enc.write_all(raw).map_err(|e| err(format!("gzip 压缩失败：{e}")))?;
    enc.finish().map_err(|e| err(format!("gzip 收尾失败：{e}")))
}

fn gunzip_inflate_bounded(bytes: &[u8]) -> Result<Vec<u8>, SnapshotError> {
    let mut dec = GzDecoder::new(bytes);
    let mut out = Vec::new();
    let mut chunk = [0u8; 64 * 1024];
    loop {
        let n = dec.read(&mut chunk).map_err(|e| err(format!("gzip 外壳解不开或超过解压上限：{e}")))?;
        if n == 0 {
            break;
        }
        if out.len() as i64 + n as i64 > MAX_UNCOMPRESSED_BYTES {
            return Err(err(format!("gzip 解压超过上限 {MAX_UNCOMPRESSED_BYTES} 字节")));
        }
        out.extend_from_slice(&chunk[..n]);
    }
    Ok(out)
}

fn hex_preview(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Snapshot {
        let mut sec = SnapshotSection::new("vm");
        sec.set("callDepth", SnapshotValue::Int64(3));
        sec.set("frames", SnapshotValue::TextList(vec!["A".into(), "B".into()]));
        sec.set("blob", SnapshotValue::Blob(vec![1, 2, 3]));
        Snapshot {
            header: SnapshotHeader {
                build_stamp: "4.981".into(),
                created_at: "2026-12-22T00:00:00Z".into(),
                save_identity: "slot1".into(),
                project_identity: vec![("program.erbc".into(), "abc".into())],
                extra: vec![("k".into(), "v".into())],
            },
            sections: vec![sec],
            truncated: false,
        }
    }

    #[test]
    fn roundtrip_all_value_tags() {
        let snap = sample();
        let bytes = RuntimeSnapshot::encode(&snap).unwrap();
        assert!(RuntimeSnapshot::is_snapshot(&bytes));
        let back = RuntimeSnapshot::decode(&bytes).unwrap();
        assert_eq!(back, snap);
    }

    #[test]
    fn bad_magic_rejected() {
        let mut bytes = RuntimeSnapshot::encode(&sample()).unwrap();
        bytes[0] = 0x00;
        assert!(RuntimeSnapshot::decode(&bytes).is_err());
    }

    #[test]
    fn auto_dump_default_off_only_explicit_true() {
        assert!(!RuntimeSnapshotAutoDump::enabled(None));
        assert!(!RuntimeSnapshotAutoDump::enabled(Some(" false ")));
        assert!(RuntimeSnapshotAutoDump::enabled(Some("TRUE")));
    }
}

#[cfg(test)]
mod host_builtins_fix_tests {
    use super::*;

    #[test]
    fn invalid_field_names_and_header_extra_are_errors_not_truncated_or_dropped() {
        let bad_section = SnapshotSection {
            name: "vars".to_string(),
            fields: vec![(String::new(), SnapshotValue::Int64(1))],
        };
        let err = encode_section(&bad_section).expect_err("empty field name must fail");
        assert!(err.to_string().contains("字段名长度非法"), "{err}");
        let too_long = SnapshotSection {
            name: "vars".to_string(),
            fields: vec![("x".repeat(0x10000), SnapshotValue::Int64(1))],
        };
        assert!(encode_section(&too_long).is_err());
        let mut header = SnapshotHeader::default();
        header.extra.push(("bad=key".to_string(), "v".to_string()));
        let err = encode_header(&header, false).expect_err("'=' in extra key must fail");
        assert!(err.to_string().contains("不可编码"), "{err}");
        let mut header = SnapshotHeader::default();
        header.extra.push(("ok".to_string(), "line1\nline2".to_string()));
        assert!(encode_header(&header, false).is_err());
    }

    #[test]
    fn header_and_section_roundtrip_still_work_for_valid_input() {
        let snap = Snapshot {
            header: SnapshotHeader {
                build_stamp: "b1".to_string(),
                created_at: "t1".to_string(),
                save_identity: "s1".to_string(),
                project_identity: vec![("p".to_string(), "sha".to_string())],
                extra: vec![("custom".to_string(), "value".to_string())],
            },
            sections: vec![SnapshotSection {
                name: "vars".to_string(),
                fields: vec![("k".to_string(), SnapshotValue::Text("v".to_string()))],
            }],
            truncated: false,
        };
        let bytes = RuntimeSnapshot::encode(&snap).unwrap();
        let back = RuntimeSnapshot::decode(&bytes).unwrap();
        assert_eq!(back.header.extra, snap.header.extra);
        assert_eq!(back.section("vars").unwrap().text("k"), Some("v"));
    }
}

#[cfg(test)]
mod host_p4_codec_edge_tests {
    use super::*;

    #[test]
    fn unknown_header_escape_keeps_backslash_and_negative_length_reports_negative() {
        assert_eq!(unescape_header(r"a\tb\qz"), r"a\tb\qz");
        assert_eq!(unescape_header(r"line\nnext\\end"), "line\nnext\\end");
        let neg = (-7i32).to_le_bytes();
        let mut r = Reader::new(&neg);
        let e = checked_i32_len(&mut r, "字段长度").unwrap_err();
        assert!(e.0.contains("不能为负") && e.0.contains("-7"), "{:?}", e);
        let gz1 = gzip_deflate(b"same payload").unwrap();
        let gz2 = gzip_deflate(b"same payload").unwrap();
        assert_eq!(gz1, gz2);
        // gzip MTIME bytes 4..8 little-endian = 0.
        assert_eq!(&gz1[4..8], &[0, 0, 0, 0]);
    }
}
