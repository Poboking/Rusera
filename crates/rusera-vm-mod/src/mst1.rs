//! `MST1` mod storage sections (`specs/mod-save.yaml`, `ModStorageSection.kt`).
//!
//! Big-endian fixed-width integers plus unsigned UTF-8 byte-order keys, no
//! Unicode normalization. v1 sections lack the trailing `dataVersion`; writing
//! always produces v2. Decoding accepts v1 (filling `dataVersion = 0`) so an
//! old save migrates on its next write without rewriting the old bytes in
//! place.

use std::collections::BTreeMap;

use crate::binary::{Reader, Writer};
use crate::error::{ErrorKind, ModCompatError};

pub const MAGIC: u32 = 0x4D53_5431;
pub const VERSION: u16 = 2;
pub const LEGACY_VERSION: u16 = 1;
pub const MAX_U16_UTF8_BYTES: usize = 0xFFFF;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModValue {
    Int(i64),
    Str(String),
}

/// One package's storage section. `entries` is ordered by UTF-8 byte order
/// (`String`'s `Ord`), with `None` representing a tombstone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModStorageSection {
    pub package_id: String,
    pub entries: BTreeMap<String, Option<ModValue>>,
    pub orphan: bool,
    pub data_version: i32,
}

impl ModStorageSection {
    pub fn new(package_id: impl Into<String>) -> Self {
        Self {
            package_id: package_id.into(),
            entries: BTreeMap::new(),
            orphan: false,
            data_version: 0,
        }
    }

    pub fn is_tombstone(&self, key: &str) -> bool {
        matches!(self.entries.get(key), Some(None))
    }
}

fn utf8_checked<'a>(text: &'a str, label: &str) -> Result<&'a [u8], ModCompatError> {
    let bytes = text.as_bytes();
    if bytes.len() > MAX_U16_UTF8_BYTES {
        return Err(ModCompatError::new(
            ErrorKind::LimitExceeded,
            format!("{label} exceeds u16 UTF-8 length: {}", bytes.len()),
        ));
    }
    Ok(bytes)
}

pub fn encode_mst1(sections: &[ModStorageSection]) -> Result<Vec<u8>, ModCompatError> {
    let mut ordered: Vec<(&[u8], &ModStorageSection)> = Vec::with_capacity(sections.len());
    for section in sections {
        ordered.push((
            utf8_checked(&section.package_id, "packageId")?,
            section,
        ));
    }
    ordered.sort_by(|a, b| a.0.cmp(&b.0));
    let mut out = Writer::new();
    out.write_i32(MAGIC as i32);
    out.write_u16(VERSION);
    let count = i32::try_from(ordered.len()).map_err(|_| {
        ModCompatError::new(ErrorKind::LimitExceeded, "section count exceeds i32")
    })?;
    out.write_i32(count);
    let mut previous: Option<&[u8]> = None;
    for (package_bytes, section) in &ordered {
        if previous == Some(*package_bytes) {
            return Err(ModCompatError::new(
                ErrorKind::DuplicatePackage,
                format!("Duplicate packageId: {}", section.package_id),
            ));
        }
        previous = Some(package_bytes);
        write_section(&mut out, package_bytes, section)?;
    }
    Ok(out.into_bytes())
}

fn write_section(
    out: &mut Writer,
    package_bytes: &[u8],
    section: &ModStorageSection,
) -> Result<(), ModCompatError> {
    out.write_u16(package_bytes.len() as u16);
    out.write_bytes(package_bytes);
    let entry_count = i32::try_from(section.entries.len()).map_err(|_| {
        ModCompatError::new(ErrorKind::LimitExceeded, "entry count exceeds i32")
    })?;
    out.write_i32(entry_count);
    if section.data_version < 0 {
        return Err(ModCompatError::new(
            ErrorKind::InvalidDataVersion,
            format!("dataVersion must be non-negative: {}", section.data_version),
        ));
    }
    for (key, value) in &section.entries {
        let key_bytes = utf8_checked(key, "key")?;
        out.write_u16(key_bytes.len() as u16);
        out.write_bytes(key_bytes);
        match value {
            None => out.write_u8(0),
            Some(ModValue::Int(v)) => {
                out.write_u8(1);
                out.write_i64(*v);
            }
            Some(ModValue::Str(s)) => {
                out.write_u8(2);
                let text = utf8_checked(s, "string value")?;
                out.write_u16(text.len() as u16);
                out.write_bytes(text);
            }
        }
    }
    out.write_i32(section.data_version);
    Ok(())
}

pub fn decode_mst1(
    bytes: &[u8],
    known_packages: &[&str],
) -> Result<Vec<ModStorageSection>, ModCompatError> {
    let mut input = Reader::new(bytes);
    let magic = input.read_i32().map_err(|e| e.at_offset0())?;
    if magic as u32 != MAGIC {
        return Err(ModCompatError::at(
            ErrorKind::BadMagic,
            0,
            "Expected MST1",
        ));
    }
    let version = input.read_u16().map_err(|e| e.at_offset0())?;
    if version != VERSION && version != LEGACY_VERSION {
        return Err(ModCompatError::at(
            ErrorKind::UnsupportedVersion,
            4,
            format!("Unsupported version {version}"),
        ));
    }
    let count = input.read_i32().map_err(|e| e.at_offset0())?;
    if count < 0 {
        return Err(ModCompatError::at(
            ErrorKind::InvalidCount,
            6,
            format!("Negative section count {count}"),
        ));
    }
    let count = count as u32 as usize;
    require_count(&input, count, 6, "sections")?;
    let mut sections = Vec::with_capacity(count);
    let mut previous_package: Option<Vec<u8>> = None;
    for _ in 0..count {
        let package_offset = input.position();
        let (package_id, package_bytes) = read_text(&mut input, "packageId")?;
        check_order(
            previous_package.as_deref(),
            &package_bytes,
            package_offset,
            ErrorKind::DuplicatePackage,
        )?;
        previous_package = Some(package_bytes);
        let entry_count_raw = input.read_i32().map_err(|e| e.at_offset0())?;
        if entry_count_raw < 0 {
            return Err(ModCompatError::at(
                ErrorKind::InvalidCount,
                input.position(),
                format!("Negative entry count {entry_count_raw}"),
            ));
        }
        let entry_count = entry_count_raw as usize;
        require_count(&input, entry_count, 3, "entries")?;
        let mut entries = BTreeMap::new();
        let mut previous_key: Option<Vec<u8>> = None;
        for _ in 0..entry_count {
            let key_offset = input.position();
            let (key, key_bytes) = read_text(&mut input, "key")?;
            check_order(
                previous_key.as_deref(),
                &key_bytes,
                key_offset,
                ErrorKind::DuplicateKey,
            )?;
            previous_key = Some(key_bytes);
            let type_offset = input.position();
            let value = match input.read_u8()? {
                0 => None,
                1 => Some(ModValue::Int(input.read_i64()?)),
                2 => Some(ModValue::Str(read_text(&mut input, "STR value")?.0)),
                other => {
                    return Err(ModCompatError::at(
                        ErrorKind::UnknownValueType,
                        type_offset,
                        format!("Unknown value type {other}"),
                    ))
                }
            };
            entries.insert(key, value);
        }
        let data_version = if version < VERSION {
            0
        } else {
            let offset = input.position();
            let value = input.read_i32()?;
            if value < 0 {
                return Err(ModCompatError::at(
                    ErrorKind::InvalidDataVersion,
                    offset,
                    format!("Negative data version {value}"),
                ));
            }
            value
        };
        let orphan = !known_packages.iter().any(|k| *k == package_id);
        sections.push(ModStorageSection {
            package_id,
            entries,
            orphan,
            data_version,
        });
    }
    if input.remaining() != 0 {
        return Err(ModCompatError::at(
            ErrorKind::TrailingData,
            input.position(),
            format!("Trailing {} bytes", input.remaining()),
        ));
    }
    Ok(sections)
}

fn require_count(
    input: &Reader<'_>,
    count: usize,
    minimum_size: usize,
    label: &str,
) -> Result<(), ModCompatError> {
    if count > input.remaining() / minimum_size {
        return Err(ModCompatError::at(
            ErrorKind::Truncated,
            input.position(),
            format!(
                "{count} {label} cannot fit in {} bytes",
                input.remaining()
            ),
        ));
    }
    Ok(())
}

fn read_text(
    input: &mut Reader<'_>,
    label: &str,
) -> Result<(String, Vec<u8>), ModCompatError> {
    let size = usize::from(input.read_u16()?);
    let start = input.position();
    let raw = input.read_bytes(size).map_err(|e| match e.offset {
        Some(_) => e,
        None => ModCompatError::at(e.kind, start, e.message),
    })?;
    let text = match std::str::from_utf8(raw) {
        Ok(text) => text.to_owned(),
        Err(_) => {
            return Err(ModCompatError::at(
                ErrorKind::InvalidUtf8,
                start,
                format!("Invalid UTF-8 in {label}"),
            ))
        }
    };
    Ok((text, raw.to_vec()))
}

fn check_order(
    previous: Option<&[u8]>,
    current: &[u8],
    offset: usize,
    duplicate: ErrorKind,
) -> Result<(), ModCompatError> {
    let Some(previous) = previous else {
        return Ok(());
    };
    match previous.cmp(current) {
        std::cmp::Ordering::Equal => Err(ModCompatError::at(
            duplicate,
            offset,
            "Duplicate identity",
        )),
        std::cmp::Ordering::Greater => Err(ModCompatError::at(
            ErrorKind::NonCanonicalOrder,
            offset,
            "Expected ascending UTF-8 byte order",
        )),
        std::cmp::Ordering::Less => Ok(()),
    }
}

trait OffsetZero {
    fn at_offset0(self) -> Self;
}

impl OffsetZero for ModCompatError {
    fn at_offset0(self) -> Self {
        match self.offset {
            Some(_) => self,
            None => ModCompatError::at(self.kind, 0, self.message),
        }
    }
}
