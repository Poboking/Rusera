//! v3 `.rt2` 侧车 entity-ref 声明段 codec（W15-M ②）。
//!
//! 语义权威：`core-vm/src/jvmMain/kotlin/com/rusera/port/core/save/EntityRefDeclarationCodec.kt:14-133`
//! 与 `specs/mod-save.yaml` 的 `declaration_segment`。固定大端布局：
//! `i32 magic=ERF3 | u16 version=1 | i32 count | count × (i32 pkgLen + UTF-8 |
//! i32 keyLen + UTF-8 | u8 scope)`。
//!
//! 口径（与 Kotlin 逐条对齐）：
//! - 段长 10..=8 MiB；count 0..=2^20；packageId 1..=1024 字节；canonical key 1..=512 字节；
//!   scope 编码 0..=2（`EntityRefScope`：NORMAL/GLOBAL/CHARA，`EntityRefDeclaration.kt:4`）。
//! - key 必须非空、`key == key.to_uppercase()`（Kotlin `TextCase.upper` = Unicode ROOT，
//!   `TextCase.kt:24-26`）、无首尾空白。
//! - 条目按 `(packageId, key, scope ordinal)` 严格升序；重复/乱序拒绝；段尾不得有多余字节。
//! - 编码端先排序再逐条校验，排序后重复同样拒绝（确定性输出）。
//!
//! 本 codec 只负责声明段字节；侧车容器的 v2/v3 边界与迁移在 [`crate::sidecar`]。

use crate::binary::{Reader, Writer};
use crate::error::{ErrorKind, ModCompatError};

/// `ERF3`（0x45524633，大端字节序即 ASCII "ERF3"）。
pub const MAGIC: i32 = 0x4552_4633;
pub const VERSION: u16 = 1;
pub const MAX_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_ENTRIES: usize = 1 << 20;
const MAX_NAME_BYTES: usize = 1024;
const MAX_KEY_BYTES: usize = 512;

/// entity-ref 持久化作用域（ordinal 即线上字节，顺序钉死 `EntityRefScope.kt:4`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntityRefScope {
    Normal = 0,
    Global = 1,
    Chara = 2,
}

impl EntityRefScope {
    pub fn from_code(code: u8) -> Option<Self> {
        match code {
            0 => Some(Self::Normal),
            1 => Some(Self::Global),
            2 => Some(Self::Chara),
            _ => None,
        }
    }

    pub fn code(self) -> u8 {
        self as u8
    }
}

/// 一条 freeze 裁决后的持久实体引用声明（Kotlin `DeclaredEntityRef`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntityRefDeclaration {
    pub package_id: String,
    pub key: String,
    pub scope: EntityRefScope,
}

impl EntityRefDeclaration {
    pub fn new(package_id: impl Into<String>, key: impl Into<String>, scope: EntityRefScope) -> Self {
        Self {
            package_id: package_id.into(),
            key: key.into(),
            scope,
        }
    }
}

fn err(kind: ErrorKind, message: impl Into<String>) -> ModCompatError {
    ModCompatError::new(kind, message)
}

/// 严格解码声明段；任何截断/魔数/版本/容量/排序/编码违例都返回结构化错误，不做静默修补。
pub fn decode_declarations(bytes: &[u8]) -> Result<Vec<EntityRefDeclaration>, ModCompatError> {
    if !(10..=MAX_BYTES).contains(&bytes.len()) {
        return Err(err(
            ErrorKind::LimitExceeded,
            format!("entity-ref 声明段长度越界：{}（合法 10..={MAX_BYTES}）", bytes.len()),
        ));
    }
    let mut input = Reader::new(bytes);
    let magic = input.read_i32()?;
    if magic != MAGIC {
        return Err(err(
            ErrorKind::BadMagic,
            format!("entity-ref 声明段魔数不符：{magic:#010x}（期望 {MAGIC:#010x}）"),
        ));
    }
    let version = input.read_u16()?;
    if version != VERSION {
        return Err(err(
            ErrorKind::UnsupportedVersion,
            format!("entity-ref 声明段版本不支持：{version}（期望 {VERSION}）"),
        ));
    }
    let count = input.read_i32()?;
    if !(0..=MAX_ENTRIES as i32).contains(&count) {
        return Err(err(
            ErrorKind::InvalidCount,
            format!("entity-ref 声明数越界：{count}（合法 0..={MAX_ENTRIES}）"),
        ));
    }
    let count = count as usize;
    let mut result = Vec::with_capacity(count);
    for _ in 0..count {
        let package_id = read_text(&mut input, MAX_NAME_BYTES, "packageId")?;
        let key = read_text(&mut input, MAX_KEY_BYTES, "canonical key")?;
        let scope_code = input.read_u8()?;
        let scope = EntityRefScope::from_code(scope_code).ok_or_else(|| {
            err(
                ErrorKind::InvalidField,
                format!("entity-ref scope 编码非法：{scope_code}（合法 0..=2）"),
            )
        })?;
        let declaration = EntityRefDeclaration {
            package_id,
            key,
            scope,
        };
        validate(&declaration)?;
        if let Some(prev) = result.last() {
            if compare(prev, &declaration) >= std::cmp::Ordering::Equal {
                return Err(err(
                    ErrorKind::NonCanonicalOrder,
                    format!(
                        "entity-ref 声明重复或排序错误：{}/{}",
                        declaration.package_id, declaration.key
                    ),
                ));
            }
        }
        result.push(declaration);
    }
    if input.remaining() != 0 {
        return Err(err(
            ErrorKind::TrailingData,
            format!("entity-ref 声明段尾部多余字节：{}", input.remaining()),
        ));
    }
    Ok(result)
}

/// 编码声明段：先按 `(packageId, key, scope)` 确定性排序，逐条校验，排序后重复即拒。
pub fn encode_declarations(
    declarations: &[EntityRefDeclaration],
) -> Result<Vec<u8>, ModCompatError> {
    if declarations.len() > MAX_ENTRIES {
        return Err(err(
            ErrorKind::LimitExceeded,
            format!("entity-ref 声明数超容量：{} > {MAX_ENTRIES}", declarations.len()),
        ));
    }
    let mut ordered: Vec<EntityRefDeclaration> = declarations.to_vec();
    ordered.sort_by(|a, b| compare(a, b));
    let mut previous: Option<&EntityRefDeclaration> = None;
    for declaration in &ordered {
        validate(declaration)?;
        if let Some(prev) = previous {
            if compare(prev, declaration) >= std::cmp::Ordering::Equal {
                return Err(err(
                    ErrorKind::DuplicateKey,
                    format!(
                        "entity-ref 声明重复或未严格排序：{}/{}",
                        declaration.package_id, declaration.key
                    ),
                ));
            }
        }
        previous = Some(declaration);
    }

    let mut out = Writer::new();
    out.write_i32(MAGIC);
    out.write_u16(VERSION);
    out.write_i32(ordered.len() as i32);
    for declaration in &ordered {
        write_text(&mut out, &declaration.package_id, MAX_NAME_BYTES, "packageId")?;
        write_text(&mut out, &declaration.key, MAX_KEY_BYTES, "canonical key")?;
        out.write_u8(declaration.scope.code());
    }
    if out.len() > MAX_BYTES {
        return Err(err(
            ErrorKind::LimitExceeded,
            format!("entity-ref 声明段超容量：{} > {MAX_BYTES}", out.len()),
        ));
    }
    Ok(out.into_bytes())
}

fn compare(a: &EntityRefDeclaration, b: &EntityRefDeclaration) -> std::cmp::Ordering {
    match crate::utf16::cmp_code_units(&a.package_id, &b.package_id) {
        std::cmp::Ordering::Equal => {}
        other => return other,
    }
    match crate::utf16::cmp_code_units(&a.key, &b.key) {
        std::cmp::Ordering::Equal => {}
        other => return other,
    }
    a.scope.code().cmp(&b.scope.code())
}

fn validate(declaration: &EntityRefDeclaration) -> Result<(), ModCompatError> {
    if declaration.package_id.is_empty() {
        return Err(err(ErrorKind::InvalidField, "entity-ref packageId 为空"));
    }
    if declaration.key.is_empty()
        || declaration.key != declaration.key.to_uppercase()
    {
        return Err(err(
            ErrorKind::InvalidField,
            format!(
                "entity-ref key 不是 canonical 大写形：{:?}",
                declaration.key
            ),
        ));
    }
    if declaration.key.trim() != declaration.key {
        return Err(err(
            ErrorKind::InvalidField,
            format!("entity-ref key 含首尾空白：{:?}", declaration.key),
        ));
    }
    Ok(())
}

fn read_text(input: &mut Reader<'_>, cap: usize, what: &str) -> Result<String, ModCompatError> {
    let length = input.read_i32()?;
    if !(1..=cap as i32).contains(&length) {
        return Err(err(
            ErrorKind::InvalidField,
            format!("{what} 长度越界：{length}（合法 1..={cap}）"),
        ));
    }
    let length = length as usize;
    if length > input.remaining() {
        return Err(err(
            ErrorKind::Truncated,
            format!("{what} 长度 {length} 超出剩余字节 {}", input.remaining()),
        ));
    }
    let raw = input.read_bytes(length)?;
    String::from_utf8(raw.to_vec()).map_err(|e| {
        err(ErrorKind::InvalidUtf8, format!("{what} 不是合法 UTF-8：{e}"))
    })
}

fn write_text(out: &mut Writer, text: &str, cap: usize, what: &str) -> Result<(), ModCompatError> {
    let bytes = text.as_bytes();
    if bytes.len() > cap {
        return Err(err(
            ErrorKind::LimitExceeded,
            format!("{what} 超容量：{} > {cap}", bytes.len()),
        ));
    }
    out.write_i32(bytes.len() as i32);
    out.write_bytes(bytes);
    Ok(())
}
