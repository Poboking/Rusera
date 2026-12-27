//! Mod 存档侧车编解码：
//! - `MST1` 存储段（Kotlin `ModStorageSection.kt`，v1 双读 + v2 写出）；
//! - `R2PK` 分片包装 + `R2CV` Mod CSV 值段（Kotlin `ModCsvValueCodec.kt`）。
//!
//! 全部大端定宽整数 + UTF-8；MST1 键/包名按 UTF-8 字节序升序（非 canonical 输入拒载）。

use std::cmp::Ordering;
use std::collections::HashSet;

use crate::entity_ref::cmp_utf16;
use crate::error::{ErrorKind, SaveError};

/// 分片载荷（sidecar 里按 packageId 分片；孤儿片原样透传）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackageChunk {
    pub package_id: String,
    pub payload: Vec<u8>,
}

/// Mod 存档值（对应 `ModValue`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModValue {
    Int(i64),
    Str(String),
}

/// 一个 package 的存储段。`entries` 保持插入序（解码顺序 = canonical 升序）。
/// 值为 `None` = 存在的 tombstone（键存在、值为 null），不是缺键。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModStorageSection {
    pub package_id: String,
    pub entries: Vec<(String, Option<ModValue>)>,
    pub orphan: bool,
    /// 作者面数据版本（`EraMod.dataVersion`）；v1 旧档解出补 0。
    pub data_version: i32,
}

impl ModStorageSection {
    pub fn new(package_id: impl Into<String>, entries: Vec<(String, Option<ModValue>)>) -> Self {
        Self {
            package_id: package_id.into(),
            entries,
            orphan: false,
            data_version: 0,
        }
    }

    pub fn get(&self, key: &str) -> Option<&Option<ModValue>> {
        self.entries
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v)
    }

    pub fn is_tombstone(&self, key: &str) -> bool {
        matches!(self.get(key), Some(None))
    }
}

fn mst_err(kind: ErrorKind, reason: &str, offset: usize, detail: &str) -> SaveError {
    SaveError::new(
        kind,
        offset,
        format!("{reason} at offset {offset}: {detail}"),
    )
}

const MST_MAGIC: i32 = 0x4D53_5431;
/// 当前写出版本；v2 = 每段末尾追加 i32 dataVersion。
pub const MST_VERSION: i32 = 2;
const MST_LEGACY_VERSION: i32 = 1;
const MAX_U16_UTF8_BYTES: usize = 0xFFFF;

/// 编码 MST1（恒写 v2；按 packageId 的 UTF-8 字节序升序，键按 UTF-8 字节序升序）。
pub fn mod_storage_encode(sections: &[ModStorageSection]) -> Result<Vec<u8>, SaveError> {
    for section in sections {
        if section.data_version < 0 {
            return Err(SaveError::new(
                ErrorKind::InvalidStructure,
                0,
                format!("dataVersion 不能为负：{}", section.data_version),
            ));
        }
    }
    let mut ordered: Vec<&ModStorageSection> = sections.iter().collect();
    ordered.sort_by(|a, b| a.package_id.as_bytes().cmp(b.package_id.as_bytes()));
    let mut out = Vec::new();
    out.extend_from_slice(&MST_MAGIC.to_be_bytes());
    out.extend_from_slice(&(MST_VERSION as u16).to_be_bytes());
    out.extend_from_slice(&(ordered.len() as i32).to_be_bytes());
    let mut previous: Option<&[u8]> = None;
    for section in ordered {
        let package_bytes = utf8(section.package_id.as_str(), "packageId")?;
        if let Some(prev) = previous {
            if prev == package_bytes {
                return Err(SaveError::new(
                    ErrorKind::NonCanonical,
                    0,
                    format!("Duplicate packageId: {}", section.package_id),
                ));
            }
        }
        previous = Some(package_bytes);
        out.extend_from_slice(&(package_bytes.len() as u16).to_be_bytes());
        out.extend_from_slice(&package_bytes);
        out.extend_from_slice(&(section.entries.len() as i32).to_be_bytes());
        let mut entries: Vec<(&str, &Option<ModValue>)> = section
            .entries
            .iter()
            .map(|(k, v)| (k.as_str(), v))
            .collect();
        entries.sort_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));
        for (key, value) in entries {
            let key_bytes = utf8(key, "key")?;
            out.extend_from_slice(&(key_bytes.len() as u16).to_be_bytes());
            out.extend_from_slice(&key_bytes);
            match value {
                None => out.push(0),
                Some(ModValue::Int(v)) => {
                    out.push(1);
                    out.extend_from_slice(&v.to_be_bytes());
                }
                Some(ModValue::Str(s)) => {
                    out.push(2);
                    let text = utf8(s.as_str(), "string value")?;
                    out.extend_from_slice(&(text.len() as u16).to_be_bytes());
                    out.extend_from_slice(&text);
                }
            }
        }
        out.extend_from_slice(&section.data_version.to_be_bytes());
    }
    Ok(out)
}

fn utf8<'a>(text: &'a str, label: &str) -> Result<&'a [u8], SaveError> {
    let bytes = text.as_bytes();
    if bytes.len() > MAX_U16_UTF8_BYTES {
        return Err(SaveError::new(
            ErrorKind::LimitExceeded,
            0,
            format!("{label} exceeds u16 UTF-8 length: {}", bytes.len()),
        ));
    }
    Ok(bytes)
}

/// MST1 大端读取薄适配：字节移动/定宽整数解码统一走 `entity::beio::BeReader`，
/// 本层只负责 MST 的标签化错误（reason/offset/kind）。
struct BeReader<'a> {
    inner: crate::entity::beio::BeReader<'a>,
}

impl<'a> BeReader<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self {
            inner: crate::entity::beio::BeReader::new(bytes),
        }
    }

    fn remaining(&self) -> usize {
        self.inner.remaining()
    }

    fn require_bytes(&self, size: usize, label: &str, reason: &str, kind: ErrorKind) -> Result<(), SaveError> {
        if size > self.remaining() {
            return Err(mst_err(
                kind,
                reason,
                self.inner.position(),
                &format!(
                    "{label} needs {size} bytes; {} remain",
                    self.remaining()
                ),
            ));
        }
        Ok(())
    }

    fn require_count(&self, count: u64, min_size: usize, label: &str) -> Result<(), SaveError> {
        if count > (self.remaining() as u64) / (min_size as u64) {
            return Err(mst_err(
                ErrorKind::Truncated,
                "TRUNCATED",
                self.inner.position(),
                &format!("{count} {label} cannot fit in {} bytes", self.remaining()),
            ));
        }
        Ok(())
    }

    fn uint8(&mut self, label: &str) -> Result<u8, SaveError> {
        self.require_bytes(1, label, "TRUNCATED", ErrorKind::Truncated)?;
        Ok(self.inner.read_u8().expect("require_bytes 已校验剩余字节"))
    }

    fn uint16(&mut self, label: &str) -> Result<u16, SaveError> {
        self.require_bytes(2, label, "TRUNCATED", ErrorKind::Truncated)?;
        Ok(self.inner.read_u16().expect("require_bytes 已校验剩余字节"))
    }

    fn int32(&mut self, label: &str) -> Result<i32, SaveError> {
        self.require_bytes(4, label, "TRUNCATED", ErrorKind::Truncated)?;
        Ok(self.inner.read_i32().expect("require_bytes 已校验剩余字节"))
    }

    fn int64(&mut self, label: &str) -> Result<i64, SaveError> {
        self.require_bytes(8, label, "TRUNCATED", ErrorKind::Truncated)?;
        Ok(self.inner.read_i64().expect("require_bytes 已校验剩余字节"))
    }

    fn text(&mut self, label: &str) -> Result<(&'a str, &'a [u8]), SaveError> {
        let size = self.uint16(&format!("{label} length"))? as usize;
        self.require_bytes(size, label, "TRUNCATED", ErrorKind::Truncated)?;
        let start = self.inner.position();
        let slice = self.inner.read_bytes(size).expect("require_bytes 已校验剩余字节");
        let text = std::str::from_utf8(slice).map_err(|_| {
                mst_err(
                    ErrorKind::InvalidString,
                    "INVALID_UTF8",
                    start,
                    &format!("Invalid UTF-8 in {label}"),
                )
            })?;
        Ok((text, slice))
    }
}

fn check_order(
    previous: Option<&[u8]>,
    current: &[u8],
    offset: usize,
    duplicate_reason: &str,
) -> Result<(), SaveError> {
    let Some(prev) = previous else {
        return Ok(());
    };
    match prev.cmp(current) {
        Ordering::Equal => Err(mst_err(
            ErrorKind::NonCanonical,
            duplicate_reason,
            offset,
            "Duplicate identity",
        )),
        Ordering::Greater => Err(mst_err(
            ErrorKind::NonCanonical,
            "NON_CANONICAL_ORDER",
            offset,
            "Expected ascending UTF-8 byte order",
        )),
        Ordering::Less => Ok(()),
    }
}

/// 解码 MST1（接受 v1/v2；v1 段 dataVersion 补 0）。`known_packages` 决定 orphan 位。
pub fn mod_storage_decode(
    bytes: &[u8],
    known_packages: &HashSet<String>,
) -> Result<Vec<ModStorageSection>, SaveError> {
    let mut input = BeReader::new(bytes);
    let magic = input.int32("magic")?;
    if magic != MST_MAGIC {
        return Err(mst_err(
            ErrorKind::BadMagic,
            "BAD_MAGIC",
            0,
            "Expected MST1",
        ));
    }
    let version = input.uint16("version")? as i32;
    if version != MST_VERSION && version != MST_LEGACY_VERSION {
        return Err(mst_err(
            ErrorKind::UnsupportedVersion,
            "UNSUPPORTED_VERSION",
            4,
            &format!("Unsupported version {version}"),
        ));
    }
    let count = input.int32("section count")?;
    if count < 0 {
        return Err(mst_err(
            ErrorKind::InvalidStructure,
            "INVALID_COUNT",
            6,
            &format!("Negative section count {count}"),
        ));
    }
    input.require_count(count as u64, 6, "sections")?;
    let mut sections = Vec::with_capacity(count as usize);
    let mut previous_package: Option<&[u8]> = None;
    for _ in 0..count {
        let package_offset = input.inner.position();
        let (package_text, package_bytes) = input.text("packageId")?;
        check_order(
            previous_package,
            package_bytes,
            package_offset,
            "DUPLICATE_PACKAGE",
        )?;
        previous_package = Some(package_bytes);
        let entry_count_offset = input.inner.position();
        let entry_count_signed = input.int32("key count")?;
        if entry_count_signed < 0 {
            return Err(mst_err(
                ErrorKind::InvalidStructure,
                "INVALID_COUNT",
                entry_count_offset,
                &format!("Negative key count {entry_count_signed}"),
            ));
        }
        let entry_count = entry_count_signed as u64;
        input.require_count(entry_count, 3, "entries")?;
        let mut entries: Vec<(String, Option<ModValue>)> = Vec::new();
        let mut previous_key: Option<&[u8]> = None;
        for _ in 0..entry_count {
            let key_offset = input.inner.position();
            let (key_text, key_bytes) = input.text("key")?;
            check_order(
                previous_key,
                key_bytes,
                key_offset,
                "DUPLICATE_KEY",
            )?;
            previous_key = Some(key_bytes);
            let type_offset = input.inner.position();
            let value_kind = input.uint8("value type")?;
            let value = match value_kind {
                0 => None,
                1 => Some(ModValue::Int(input.int64("LONG value")?)),
                2 => Some(ModValue::Str(input.text("STR value")?.0.to_owned())),
                other => {
                    return Err(mst_err(
                        ErrorKind::InvalidTag,
                        "UNKNOWN_VALUE_TYPE",
                        type_offset,
                        &format!("Unknown value type {other}"),
                    ));
                }
            };
            entries.push((key_text.to_owned(), value));
        }
        let data_version = if version < MST_VERSION {
            0
        } else {
            let data_version_offset = input.inner.position();
            let value = input.int32("data version")?;
            if value < 0 {
                return Err(mst_err(
                    ErrorKind::InvalidStructure,
                    "INVALID_DATA_VERSION",
                    data_version_offset,
                    &format!("Negative data version {value}"),
                ));
            }
            value
        };
        let orphan = !known_packages.contains(package_text);
        sections.push(ModStorageSection {
            package_id: package_text.to_owned(),
            entries,
            orphan,
            data_version,
        });
    }
    if input.remaining() != 0 {
        return Err(mst_err(
            ErrorKind::InvalidStructure,
            "TRAILING_DATA",
            input.inner.position(),
            &format!("Trailing {} bytes", input.remaining()),
        ));
    }
    Ok(sections)
}

// ---------------------------------------------------------------------------
// Mod CSV 值段 / R2PK 分片包装
// ---------------------------------------------------------------------------

/// 字符身份（对应 `CharIdentity`）。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum CharIdentity {
    CsvNo(i32),
    Entity(i64),
}

/// CSV 值槽（对应 `CsvValueSlot`）。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CsvValueSlot {
    pub package_id: String,
    pub table_id: String,
    pub keyword: String,
    pub identity: CharIdentity,
}

/// CSV 值（对应 `CsvValue`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CsvValue {
    Int(i64),
    Str(String),
}

/// 有序映射（保持首次插入序；重复键后值覆盖）。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ModCsvValueBag {
    entries: Vec<(CsvValueSlot, CsvValue)>,
}

impl ModCsvValueBag {
    pub const EMPTY: Self = Self {
        entries: Vec::new(),
    };

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn entries(&self) -> &[(CsvValueSlot, CsvValue)] {
        &self.entries
    }

    pub fn get(&self, slot: &CsvValueSlot) -> Option<&CsvValue> {
        self.entries
            .iter()
            .find(|(k, _)| k == slot)
            .map(|(_, v)| v)
    }

    pub fn insert(&mut self, slot: CsvValueSlot, value: CsvValue) {
        if let Some(pos) = self.entries.iter().position(|(k, _)| *k == slot) {
            self.entries[pos].1 = value;
        } else {
            self.entries.push((slot, value));
        }
    }

    pub fn of(pairs: Vec<(CsvValueSlot, CsvValue)>) -> Self {
        let mut bag = Self::default();
        for (slot, value) in pairs {
            bag.insert(slot, value);
        }
        bag
    }
}

const PACKAGE_MAGIC: i32 = 0x5232_504B;
const CSV_MAGIC: i32 = 0x5232_4356;
const CSV_VERSION: u16 = 1;
const KIND_CSV_NO: u8 = 0;
const KIND_ENTITY: u8 = 1;
const VALUE_INT: u8 = 0;
const VALUE_STR: u8 = 1;
const MAX_TEXT_BYTES: usize = 0xFFFF;

fn csv_fail(kind: ErrorKind, message: impl Into<String>) -> SaveError {
    SaveError::new(kind, 0, message)
}

fn identity_kind(identity: &CharIdentity) -> u8 {
    match identity {
        CharIdentity::CsvNo(_) => KIND_CSV_NO,
        CharIdentity::Entity(_) => KIND_ENTITY,
    }
}

fn identity_sort_value(identity: &CharIdentity) -> i64 {
    match identity {
        CharIdentity::CsvNo(no) => *no as i64,
        CharIdentity::Entity(id) => *id,
    }
}

fn write_csv_text(out: &mut Vec<u8>, text: &str) -> Result<(), SaveError> {
    let bytes = text.as_bytes();
    if bytes.len() > MAX_TEXT_BYTES {
        return Err(csv_fail(
            ErrorKind::LimitExceeded,
            format!("Mod CSV 文本超 u16 长度上限: {}", bytes.len()),
        ));
    }
    out.extend_from_slice(&(bytes.len() as u16).to_be_bytes());
    out.extend_from_slice(bytes);
    Ok(())
}

/// 编码 R2CV 值段（按 包/表/关键字/身份形态/身份值 升序）。
pub fn mod_csv_encode(bag: &ModCsvValueBag) -> Result<Vec<u8>, SaveError> {
    let mut ordered: Vec<&(CsvValueSlot, CsvValue)> = bag.entries.iter().collect();
    ordered.sort_by(|a, b| {
        let (ka, kb) = (&a.0, &b.0);
        cmp_utf16(&ka.package_id, &kb.package_id)
            .then_with(|| cmp_utf16(&ka.table_id, &kb.table_id))
            .then_with(|| cmp_utf16(&ka.keyword, &kb.keyword))
            .then_with(|| identity_kind(&ka.identity).cmp(&identity_kind(&kb.identity)))
            .then_with(|| identity_sort_value(&ka.identity).cmp(&identity_sort_value(&kb.identity)))
    });
    let mut out = Vec::new();
    out.extend_from_slice(&CSV_MAGIC.to_be_bytes());
    out.extend_from_slice(&CSV_VERSION.to_be_bytes());
    out.extend_from_slice(&(ordered.len() as i32).to_be_bytes());
    for (slot, value) in ordered {
        write_csv_text(&mut out, &slot.package_id)?;
        write_csv_text(&mut out, &slot.table_id)?;
        write_csv_text(&mut out, &slot.keyword)?;
        match &slot.identity {
            CharIdentity::CsvNo(no) => {
                out.push(KIND_CSV_NO);
                out.extend_from_slice(&no.to_be_bytes());
            }
            CharIdentity::Entity(id) => {
                out.push(KIND_ENTITY);
                out.extend_from_slice(&id.to_be_bytes());
            }
        }
        match value {
            CsvValue::Int(v) => {
                out.push(VALUE_INT);
                out.extend_from_slice(&v.to_be_bytes());
            }
            CsvValue::Str(s) => {
                out.push(VALUE_STR);
                write_csv_text(&mut out, s)?;
            }
        }
    }
    Ok(out)
}

/// R2CV 大端读取薄适配：字节移动/定宽整数解码统一走 `entity::beio::BeReader`，
/// 本层保留 CSV 段既有的越界文案与 UTF-8 lossy 文本口径。
struct CsvReader<'a> {
    inner: crate::entity::beio::BeReader<'a>,
}

impl<'a> CsvReader<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self {
            inner: crate::entity::beio::BeReader::new(bytes),
        }
    }

    fn remaining(&self) -> usize {
        self.inner.remaining()
    }

    fn short(&self) -> SaveError {
        csv_fail(
            ErrorKind::Truncated,
            format!(
                "Mod CSV 值段字节不足: ByteReader 越界 at byte {}",
                self.inner.position()
            ),
        )
    }

    fn u8(&mut self) -> Result<u8, SaveError> {
        self.inner.read_u8().map_err(|_| self.short())
    }

    fn u16(&mut self) -> Result<u16, SaveError> {
        self.inner.read_u16().map_err(|_| self.short())
    }

    fn i32(&mut self) -> Result<i32, SaveError> {
        self.inner.read_i32().map_err(|_| self.short())
    }

    fn i64(&mut self) -> Result<i64, SaveError> {
        self.inner.read_i64().map_err(|_| self.short())
    }

    fn text(&mut self) -> Result<String, SaveError> {
        let length = self.u16()? as usize;
        let slice = self.take(length)?;
        Ok(String::from_utf8_lossy(slice).into_owned())
    }

    fn take(&mut self, length: usize) -> Result<&'a [u8], SaveError> {
        self.inner.read_bytes(length).map_err(|_| self.short())
    }
}

/// 解码 R2CV 值段。
pub fn mod_csv_decode(bytes: &[u8]) -> Result<ModCsvValueBag, SaveError> {
    if bytes.len() < 4 {
        return Err(csv_fail(
            ErrorKind::Truncated,
            format!("Mod CSV 值段长度不足: {}", bytes.len()),
        ));
    }
    let mut input = CsvReader::new(bytes);
    if input.i32()? != CSV_MAGIC {
        return Err(csv_fail(
            ErrorKind::BadMagic,
            "Mod CSV 值段魔数不符",
        ));
    }
    let version = input.u16()?;
    if version != CSV_VERSION {
        return Err(csv_fail(
            ErrorKind::UnsupportedVersion,
            format!("Mod CSV 版本 {version} 不支持（本引擎 v{CSV_VERSION}）"),
        ));
    }
    let count = input.i32()?;
    if count < 0 || count as usize > input.remaining() {
        return Err(csv_fail(
            ErrorKind::InvalidStructure,
            format!(
                "Mod CSV 值段条目数非法: {count}（剩余 {}）",
                input.remaining()
            ),
        ));
    }
    let mut bag = ModCsvValueBag::default();
    for _ in 0..count {
        let package_id = input.text()?;
        let table_id = input.text()?;
        let keyword = input.text()?;
        let identity = match input.u8()? {
            KIND_CSV_NO => {
                let no = input.i32()?;
                if no <= 0 {
                    return Err(csv_fail(
                        ErrorKind::InvalidStructure,
                        format!("Mod CSV 值段的 CSV 番号非法: {no}"),
                    ));
                }
                CharIdentity::CsvNo(no)
            }
            KIND_ENTITY => CharIdentity::Entity(input.i64()?),
            other => {
                return Err(csv_fail(
                    ErrorKind::InvalidTag,
                    format!("Mod CSV 值段身份形态未知: {other}"),
                ));
            }
        };
        let value = match input.u8()? {
            VALUE_INT => CsvValue::Int(input.i64()?),
            VALUE_STR => CsvValue::Str(input.text()?),
            other => {
                return Err(csv_fail(
                    ErrorKind::InvalidTag,
                    format!("Mod CSV 值段值形态未知: {other}"),
                ));
            }
        };
        bag.insert(
            CsvValueSlot {
                package_id,
                table_id,
                keyword,
                identity,
            },
            value,
        );
    }
    if input.remaining() != 0 {
        return Err(csv_fail(
            ErrorKind::InvalidStructure,
            format!("Mod CSV 值段尾部多余 {} 字节", input.remaining()),
        ));
    }
    Ok(bag)
}

/// R2PK 拆包结果：MST1 存储载荷 + 本包 CSV 注入值。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModCsvChunkPayload {
    pub storage: Vec<u8>,
    pub csv: ModCsvValueBag,
}

fn has_package_magic(bytes: &[u8]) -> bool {
    bytes.len() >= 4
        && i32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) == PACKAGE_MAGIC
}

/// 读取 R2PK 内的长度前缀字节段；长度字段非法统一归 LimitExceeded。
fn read_csv_blob(input: &mut CsvReader<'_>, label: &str) -> Result<Vec<u8>, SaveError> {
    let length = input.i32()?;
    if length < 0 || length as usize > input.remaining() {
        return Err(csv_fail(
            ErrorKind::LimitExceeded,
            format!(
                "Mod CSV {label} 长度越界: {length}（剩余 {}）",
                input.remaining()
            ),
        ));
    }
    Ok(input.take(length as usize)?.to_vec())
}

/// 编码 R2PK 分片：CSV 空 ⇒ 原样返回 storage（旧档/无值档逐字节不变）。
pub fn mod_csv_encode_package(storage: &[u8], csv: &ModCsvValueBag) -> Result<Vec<u8>, SaveError> {
    if csv.is_empty() {
        return Ok(storage.to_vec());
    }
    let csv_bytes = mod_csv_encode(csv)?;
    let mut out = Vec::new();
    out.extend_from_slice(&PACKAGE_MAGIC.to_be_bytes());
    out.extend_from_slice(&CSV_VERSION.to_be_bytes());
    out.extend_from_slice(&(storage.len() as i32).to_be_bytes());
    out.extend_from_slice(storage);
    out.extend_from_slice(&(csv_bytes.len() as i32).to_be_bytes());
    out.extend_from_slice(&csv_bytes);
    Ok(out)
}

/// 解码 R2PK（非 R2PK 魔数视为旧裸 MST1 载荷，csv 空）。
pub fn mod_csv_decode_package(bytes: &[u8]) -> Result<ModCsvChunkPayload, SaveError> {
    if !has_package_magic(bytes) {
        return Ok(ModCsvChunkPayload {
            storage: bytes.to_vec(),
            csv: ModCsvValueBag::EMPTY,
        });
    }
    let mut input = CsvReader::new(bytes);
    input.i32()?;
    let version = input.u16()?;
    if version != CSV_VERSION {
        return Err(csv_fail(
            ErrorKind::UnsupportedVersion,
            format!("Mod CSV 版本 {version} 不支持（本引擎 v{CSV_VERSION}）"),
        ));
    }
    let storage = read_csv_blob(&mut input, "存储载荷")?;
    let csv_bytes = read_csv_blob(&mut input, "CSV 值段")?;
    let csv = mod_csv_decode(&csv_bytes)?;
    if input.remaining() != 0 {
        return Err(csv_fail(
            ErrorKind::InvalidStructure,
            format!("Mod CSV 分片尾部多余 {} 字节", input.remaining()),
        ));
    }
    Ok(ModCsvChunkPayload { storage, csv })
}

/// 只并已激活包的分片 CSV 值（孤儿片不写回变量池）。
pub fn mod_csv_merge_applied(
    chunks: &[PackageChunk],
    applied_packages: &HashSet<String>,
) -> Result<ModCsvValueBag, SaveError> {
    let mut pairs: Vec<(CsvValueSlot, CsvValue)> = Vec::new();
    for chunk in chunks {
        if !applied_packages.contains(&chunk.package_id) {
            continue;
        }
        let payload = mod_csv_decode_package(&chunk.payload)?;
        for (slot, value) in payload.csv.entries {
            pairs.push((slot, value));
        }
    }
    Ok(ModCsvValueBag::of(pairs))
}

#[cfg(test)]
mod regression_tests {
    use super::*;

    #[test]
    fn mst1_negative_key_count_is_invalid_structure_not_truncated() {
        // magic "MST1" | version=2 | sections=1 | packageId="p" | keyCount=-1
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"MST1");
        bytes.extend_from_slice(&2u16.to_be_bytes());
        bytes.extend_from_slice(&1i32.to_be_bytes());
        bytes.extend_from_slice(&1u16.to_be_bytes());
        bytes.push(b'p');
        let count_offset = bytes.len();
        bytes.extend_from_slice(&(-1i32).to_be_bytes());
        let error = mod_storage_decode(&bytes, &HashSet::new()).expect_err("negative count must fail");
        assert_eq!(error.kind, ErrorKind::InvalidStructure, "{error}");
        assert!(error.message.starts_with(&format!("INVALID_COUNT at offset {count_offset}:")), "{error}");
        assert!(error.message.contains("Negative key count -1"), "{error}");
        assert_eq!(error.offset, count_offset);
    }

    #[test]
    fn r2pk_package_blob_length_errors_use_limit_exceeded_for_negative_and_oversized_counts() {
        for length in [-1i32, i32::MAX] {
            let mut bytes = Vec::new();
            bytes.extend_from_slice(b"R2PK");
            bytes.extend_from_slice(&1u16.to_be_bytes());
            bytes.extend_from_slice(&length.to_be_bytes());
            let error = mod_csv_decode_package(&bytes).expect_err("invalid blob length must fail");
            assert_eq!(error.kind, ErrorKind::LimitExceeded, "{error}");
            assert!(
                error.message.contains(&format!("Mod CSV 存储载荷 长度越界: {length}（剩余 0）")),
                "{error}"
            );
        }
    }
}
