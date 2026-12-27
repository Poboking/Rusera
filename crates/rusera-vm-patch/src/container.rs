//! RT2 self-designed module container (`ModuleContainer.kt`, `ERBM` / `ERBC`).
//!
//! Physical layout (all multi-byte integers little-endian):
//! `magic[4] "ERBM" (MODULE) | "ERBC" (LINKED_PROGRAM) | u16 containerVersion=3 |
//! u16 headerLen | header text (UTF-8, LF, 3 fixed fields + "---") | payload`.
//!
//! There is no Emuera C# counterpart for this container; the semantic source
//! is the Kotlin oracle `ModuleContainer.kt` plus `specs/patch-format.yaml`
//! and `specs/erbc-format.md`.

use crate::error::{PatchError, PatchErrorKind};
use crate::le::{Cursor, Sink};
use std::collections::BTreeSet;

pub const MAGIC_MODULE_TEXT: &str = "ERBM";
pub const MAGIC_LINKED_TEXT: &str = "ERBC";
pub const MODULE_CONTAINER_VERSION: u16 = 3;
pub const LINKED_CONTAINER_VERSION: u16 = 3;
pub const ISA_VERSION: i32 = 3;
pub const PREFIX_BYTES: usize = 8;
pub const TERMINATOR: &str = "---";

pub const IMPORT_RELOCATION: u32 = 0x1;
pub const DISPATCH_ISA: u32 = 0x2;
pub const SYMBOL_CATALOG: u32 = 0x4;
pub const KNOWN_MASK: u32 = IMPORT_RELOCATION | DISPATCH_ISA | SYMBOL_CATALOG;
pub const REQUIRED_MASK: u32 = KNOWN_MASK;

/// `CALL SUPER` / `TRYCALL SUPER` compile-time sentinels (`ModuleDescriptor.kt:213-249`).
pub use crate::call_relocation::{CALL_SUPER_SENTINEL, TRY_CALL_SUPER_SENTINEL};
/// Import index upper bound: `-(importIdx + 1)` must not wrap into the super sentinel.
pub const IMPORT_INDEX_MAX: i64 = 1 << 20;

pub const MIN_MARKER_OPCODE: u16 = 29;
pub const MAX_MARKER_OPCODE: u16 = 197;
pub const MAX_OPCODE: i32 = 249;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContainerRole {
    Module,
    LinkedProgram,
}

impl ContainerRole {
    pub fn wire(self) -> &'static str {
        match self {
            ContainerRole::Module => "MODULE",
            ContainerRole::LinkedProgram => "LINKED_PROGRAM",
        }
    }

    pub fn magic_text(self) -> &'static str {
        match self {
            ContainerRole::Module => MAGIC_MODULE_TEXT,
            ContainerRole::LinkedProgram => MAGIC_LINKED_TEXT,
        }
    }

    pub fn container_version(self) -> u16 {
        match self {
            ContainerRole::Module => MODULE_CONTAINER_VERSION,
            ContainerRole::LinkedProgram => LINKED_CONTAINER_VERSION,
        }
    }

    pub fn from_wire(s: &str) -> Option<Self> {
        match s {
            "MODULE" => Some(ContainerRole::Module),
            "LINKED_PROGRAM" => Some(ContainerRole::LinkedProgram),
            _ => None,
        }
    }

    pub fn from_magic(s: &str) -> Option<Self> {
        match s {
            MAGIC_MODULE_TEXT => Some(ContainerRole::Module),
            MAGIC_LINKED_TEXT => Some(ContainerRole::LinkedProgram),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContainerDescriptor {
    pub package_id: String,
    pub version: String,
    pub requires: Vec<String>,
    pub load_after: Vec<String>,
    pub artifact_sha256: String,
}

/// Pool reference category, ordinal order = Kotlin `PoolRef` declaration order
/// (`OpcodeRelocation.kt:1-39`): NONE, CONSTANT, STRING, EXPR, EXPR_NULLABLE,
/// STATEMENT, FUNCTION.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PoolRef {
    None = 0,
    Constant = 1,
    Str = 2,
    Expr = 3,
    ExprNullable = 4,
    Statement = 5,
    Function = 6,
}

impl PoolRef {
    pub fn from_ordinal(v: u8) -> Option<Self> {
        match v {
            0 => Some(PoolRef::None),
            1 => Some(PoolRef::Constant),
            2 => Some(PoolRef::Str),
            3 => Some(PoolRef::Expr),
            4 => Some(PoolRef::ExprNullable),
            5 => Some(PoolRef::Statement),
            6 => Some(PoolRef::Function),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelocationEntry {
    pub pc: i32,
    pub opcode: u16,
    pub slot: u8,
    pub category: PoolRef,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportMeta {
    pub kind: u8,
    pub name: String,
    pub signature: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ZeroBasePools {
    pub long_count: i32,
    pub string_count: i32,
    pub expr_count: i32,
    pub statement_count: i32,
    pub base_marker: i32,
    pub code_words: Vec<i32>,
    pub pool_blob: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkedSegments {
    pub symbol_catalog: Vec<u8>,
    pub dispatch: Vec<u8>,
    pub event_registry: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModuleContainer {
    pub role: ContainerRole,
    pub required_features: i32,
    pub isa_version: i32,
    pub descriptor: ContainerDescriptor,
    pub imports: Vec<String>,
    pub call_targets: Vec<i32>,
    pub relocations: Vec<RelocationEntry>,
    pub exports: Vec<ExportMeta>,
    pub pools: Option<ZeroBasePools>,
    pub linked_segments: Option<LinkedSegments>,
}

fn fail(field: &str, message: impl Into<String>) -> PatchError {
    PatchError::new(PatchErrorKind::InvalidField, field, message)
}

fn u32_count<T: TryInto<u32> + std::fmt::Display>(n: T, field: &str) -> Result<u32, PatchError> {
    let text = n.to_string();
    n.try_into().map_err(|_| PatchError::new(
        PatchErrorKind::Limit,
        field,
        format!("计数/长度 {text} 不在 u32 可表示范围"),
    ))
}

/// `OpcodeRelocation.of(op)` 的 Rust 口径（数值与 `Opcode.kt` 常量一致）。
pub fn relocation_for_opcode(opcode: i32) -> Result<(PoolRef, PoolRef, PoolRef), PatchError> {
    use PoolRef::{Constant, Expr, ExprNullable, None, Statement, Str, Function};
    if !(0..=MAX_OPCODE).contains(&opcode) {
        return Err(PatchError::new(
            PatchErrorKind::Relocation,
            format!("opcode={opcode}"),
            format!("越出 0..{MAX_OPCODE}：无重定位分类（字节码损坏）"),
        ));
    }
    let op = opcode as u16;
    let triples: (PoolRef, PoolRef, PoolRef) = match op {
        2 => (None, Constant, None),          // _SET_INT
        3 => (None, Str, None),               // _SET_STR
        22 => (Function, None, None),         // _CALL
        26 => (Str, None, None),              // _PRINT_LITERAL
        27 | 28 => (Expr, None, None),        // _EVAL_INT / _EVAL_STR
        MIN_MARKER_OPCODE..=MAX_MARKER_OPCODE => (Statement, None, None),
        202 => (Constant, None, None),        // _STK_PUSH_IMM
        203 => (Str, None, None),             // _STK_PUSH_STR
        207..=211 => (Str, None, None),       // _STK_*_VAR_*
        244 => (ExprNullable, None, None),    // _RETF
        246 => (Expr, None, None),            // _EVAL_INT_JZ
        249 => (Expr, None, None),            // _EVAL_FLOAT
        _ => (None, None, None),
    };
    Ok(triples)
}

pub fn validate_required_features(bits: u32) -> Result<(), PatchError> {
    let unknown = bits & !KNOWN_MASK;
    if unknown != 0 {
        return Err(PatchError::new(
            PatchErrorKind::InvalidFeature,
            "REQUIRED_FEATURES",
            format!("未知位 0x{unknown:x}"),
        ));
    }
    let missing = REQUIRED_MASK & !bits;
    if missing != 0 {
        return Err(PatchError::new(
            PatchErrorKind::InvalidFeature,
            "REQUIRED_FEATURES",
            format!("缺必需位 0x{missing:x}"),
        ));
    }
    Ok(())
}

pub fn validate_call_targets(call_targets: &[i32], import_count: usize) -> Result<(), PatchError> {
    for (i, &a) in call_targets.iter().enumerate() {
        if a >= 0 {
            continue;
        }
        if a == CALL_SUPER_SENTINEL || a == TRY_CALL_SUPER_SENTINEL {
            continue;
        }
        // externalIndexOf(a) = -(a + 1)
        let ext_idx = -(i64::from(a) + 1);
        if ext_idx > IMPORT_INDEX_MAX {
            return Err(PatchError::new(
                PatchErrorKind::CallTarget,
                "imports",
                format!("callTargets[{i}] _CALL.a={a} 解出 extIdx={ext_idx} 越 IMPORT_INDEX_MAX={IMPORT_INDEX_MAX}"),
            ));
        }
        if ext_idx >= import_count as i64 {
            return Err(PatchError::new(
                PatchErrorKind::CallTarget,
                "imports",
                format!("callTargets[{i}] 外部引用 extIdx={ext_idx} 越出 imports 表({import_count} 项)"),
            ));
        }
    }
    Ok(())
}

pub fn validate_relocations(relocations: &[RelocationEntry]) -> Result<(), PatchError> {
    let mut seen = BTreeSet::new();
    for (i, r) in relocations.iter().enumerate() {
        if !seen.insert((r.pc, r.slot)) {
            return Err(PatchError::new(
                PatchErrorKind::Relocation,
                format!("relocations[{i}]"),
                format!("同一 (pc={}, slot={}) 重定位重复声明", r.pc, r.slot),
            ));
        }
        let (a, b, c) = relocation_for_opcode(i32::from(r.opcode))
            .map_err(|e| PatchError::new(PatchErrorKind::Relocation, format!("relocations[{i}]"), e.message))?;
        let expected = match r.slot {
            0 => a,
            1 => b,
            2 => c,
            other => {
                return Err(PatchError::new(
                    PatchErrorKind::Relocation,
                    format!("relocations[{i}]"),
                    format!("操作数槽 {other} 非法"),
                ))
            }
        };
        if r.category != expected {
            return Err(PatchError::new(
                PatchErrorKind::Relocation,
                format!("relocations[{i}]"),
                format!(
                    "声明类别 {:?} 与 OpcodeRelocation 机器表（opcode={} 槽 {} = {:?}）冲突",
                    r.category, r.opcode, r.slot, expected
                ),
            ));
        }
    }
    Ok(())
}

fn validate_for_write(model: &ModuleContainer) -> Result<(), PatchError> {
    if model.isa_version != ISA_VERSION {
        return Err(fail(
            "ISA_VERSION",
            format!("写侧 {} 越界", model.isa_version),
        ));
    }
    let bits = u32::try_from(model.required_features)
        .map_err(|_| PatchError::new(PatchErrorKind::InvalidFeature, "REQUIRED_FEATURES", "位集越界"))?;
    validate_required_features(bits)?;
    match model.role {
        ContainerRole::Module => {
            let Some(p) = &model.pools else {
                return Err(fail("MODULE", "载荷应为零基线四池且无 Linked 三段"));
            };
            if model.linked_segments.is_some() {
                return Err(fail("MODULE", "载荷应为零基线四池且无 Linked 三段"));
            }
            if p.base_marker != 0 {
                return Err(fail("零基线", format!("写侧 baseMarker={} 非 0", p.base_marker)));
            }
            validate_call_targets(&model.call_targets, model.imports.len())?;
            validate_relocations(&model.relocations)?;
        }
        ContainerRole::LinkedProgram => {
            if model.linked_segments.is_none() || model.pools.is_some() {
                return Err(fail("LINKED_PROGRAM", "载荷应为三段且无零基线四池"));
            }
            if !model.imports.is_empty()
                || !model.call_targets.is_empty()
                || !model.relocations.is_empty()
            {
                return Err(fail("LINKED_PROGRAM", "写侧残留导入/重定位/哨兵"));
            }
        }
    }
    Ok(())
}

fn build_header_bytes(model: &ModuleContainer) -> Vec<u8> {
    format!(
        "CONTAINER_ROLE {}\nREQUIRED_FEATURES 0x{:x}\nISA_VERSION {}\n{}\n",
        model.role.wire(),
        model.required_features,
        model.isa_version,
        TERMINATOR
    )
    .into_bytes()
}

fn write_payload(model: &ModuleContainer) -> Result<Vec<u8>, PatchError> {
    let mut out = Sink::new();
    out.str(&model.descriptor.package_id)?;
    out.str(&model.descriptor.version)?;
    out.str_list(&model.descriptor.requires)?;
    out.str_list(&model.descriptor.load_after)?;
    out.str(&model.descriptor.artifact_sha256)?;
    out.str_list(&model.imports)?;
    out.u32(u32_count(model.call_targets.len(), "callTargets")?);
    for &t in &model.call_targets {
        out.i32(t);
    }
    out.u32(u32_count(model.relocations.len(), "relocations")?);
    for r in &model.relocations {
        out.i32(r.pc);
        out.u16(r.opcode);
        out.u8(r.slot);
        out.u8(r.category as u8);
    }
    out.u32(u32_count(model.exports.len(), "exports")?);
    for e in &model.exports {
        out.u8(e.kind);
        out.str(&e.name)?;
        out.str(&e.signature)?;
    }
    match model.role {
        ContainerRole::Module => {
            if let Some(p) = &model.pools {
                if p.code_words.len() % 4 != 0 {
                    return Err(fail("codeWords", "指令流不是 4 字对齐"));
                }
                out.u32(u32_count(p.long_count, "longCount")?);
                out.u32(u32_count(p.string_count, "stringCount")?);
                out.u32(u32_count(p.expr_count, "exprCount")?);
                out.u32(u32_count(p.statement_count, "statementCount")?);
                out.u32(u32_count(p.base_marker, "baseMarker")?);
                out.u32(u32_count(p.code_words.len(), "codeWords.count")?);
                for &w in &p.code_words {
                    out.i32(w);
                }
                out.u32(u32_count(p.pool_blob.len(), "poolBlob.bytes")?);
                out.bytes(&p.pool_blob);
            }
        }
        ContainerRole::LinkedProgram => {
            out.u32(0);
            out.u32(0);
            if let Some(s) = &model.linked_segments {
                out.blob(&s.symbol_catalog)?;
                out.blob(&s.dispatch)?;
                out.blob(&s.event_registry)?;
            }
        }
    }
    Ok(out.into_bytes())
}

struct ParsedHeader {
    role: ContainerRole,
    required_features: i32,
    isa_version: i32,
}

fn parse_features(text: &str) -> Result<i32, PatchError> {
    let Some(hex) = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) else {
        return Err(PatchError::new(
            PatchErrorKind::InvalidFeature,
            "REQUIRED_FEATURES",
            format!("必须是 0x 前缀十六进制位集：'{text}'"),
        ));
    };
    if hex.is_empty() || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(PatchError::new(
            PatchErrorKind::InvalidFeature,
            "REQUIRED_FEATURES",
            format!("非法十六进制：'{text}'"),
        ));
    }
    let value = u64::from_str_radix(hex, 16).map_err(|_| {
        PatchError::new(
            PatchErrorKind::InvalidFeature,
            "REQUIRED_FEATURES",
            format!("位集越出 64 位：'{text}'"),
        )
    })?;
    if value > i32::MAX as u64 {
        return Err(PatchError::new(
            PatchErrorKind::InvalidFeature,
            "REQUIRED_FEATURES",
            format!("位集越 Int 域：'{text}'"),
        ));
    }
    Ok(value as i32)
}

fn parse_header(
    bytes: &[u8],
    expected_role_by_magic: ContainerRole,
    version: u16,
) -> Result<ParsedHeader, PatchError> {
    let text = std::str::from_utf8(bytes)
        .map_err(|_| PatchError::header("头部", "不是合法 UTF-8"))?;
    if text.contains('\r') {
        return Err(PatchError::header("头部", "出现 CR（只认 LF 换行）"));
    }
    let mut lines: Vec<&str> = text.split('\n').collect();
    if lines.last().is_some_and(|l| l.is_empty()) {
        lines.pop();
    }
    if lines.len() != 4 {
        return Err(PatchError::header(
            "头部字段",
            format!(
                "应有 3 个强制字段加 1 行终止 {TERMINATOR}，实为 {} 行",
                lines.len()
            ),
        ));
    }
    let expected_keys = ["CONTAINER_ROLE", "REQUIRED_FEATURES", "ISA_VERSION"];
    let mut values: [&str; 3] = [""; 3];
    for (i, key) in expected_keys.iter().enumerate() {
        let Some((k, v)) = lines[i].split_once(' ') else {
            return Err(PatchError::header(
                *key,
                format!("第 {} 行不是 key value 形：{}", i + 1, lines[i]),
            ));
        };
        if k != *key {
            return Err(PatchError::header(
                *key,
                format!(
                    "第 {} 行字段应为 {key}，实为 {k}（缺一/乱序/重复/未知键）",
                    i + 1
                ),
            ));
        }
        values[i] = v;
    }
    if lines[3] != TERMINATOR {
        return Err(PatchError::header(
            "头部",
            format!("缺终止行 {TERMINATOR}，实为 {}", lines[3]),
        ));
    }
    let role = ContainerRole::from_wire(values[0]).ok_or_else(|| {
        PatchError::header(
            "CONTAINER_ROLE",
            format!("非法值 '{}'（只认 MODULE / LINKED_PROGRAM）", values[0]),
        )
    })?;
    let expected_version = role.container_version();
    if version != expected_version {
        return Err(PatchError::header(
            "版本",
            format!(
                "containerVersion={version} 与 CONTAINER_ROLE={} 期望的 {expected_version} 不符",
                role.wire()
            ),
        ));
    }
    let features = parse_features(values[1])?;
    validate_required_features(features as u32)?;
    let isa_version: i32 = values[2]
        .parse()
        .map_err(|_| {
            PatchError::header(
                "ISA_VERSION",
                format!("不是十进制整数：'{}'", values[2]),
            )
        })?;
    if isa_version != ISA_VERSION {
        return Err(PatchError::header(
            "ISA_VERSION",
            format!("{isa_version} 越界（只认 {ISA_VERSION}）"),
        ));
    }
    if role != expected_role_by_magic {
        return Err(PatchError::header(
            "CONTAINER_ROLE",
            format!(
                "{} 与 magic 推出的 {} 不一致",
                role.wire(),
                expected_role_by_magic.wire()
            ),
        ));
    }
    Ok(ParsedHeader {
        role,
        required_features: features,
        isa_version,
    })
}

pub fn probe(bytes: &[u8]) -> Option<ContainerRole> {
    if bytes.len() < PREFIX_BYTES {
        return None;
    }
    let magic = std::str::from_utf8(&bytes[..4]).ok()?;
    let role = ContainerRole::from_magic(magic)?;
    let version = u16::from_le_bytes([bytes[4], bytes[5]]);
    if version == role.container_version() {
        Some(role)
    } else {
        None
    }
}

pub fn encode(model: &ModuleContainer) -> Result<Vec<u8>, PatchError> {
    validate_for_write(model)?;
    let header = build_header_bytes(model);
    if header.len() > u16::MAX as usize {
        return Err(fail("headerLen", "文本头超过 u16 上界"));
    }
    let payload = write_payload(model)?;
    let mut out = Sink::new();
    out.bytes(model.role.magic_text().as_bytes());
    out.u16(model.role.container_version());
    out.u16(header.len() as u16);
    out.bytes(&header);
    out.bytes(&payload);
    Ok(out.into_bytes())
}

pub fn decode(bytes: &[u8]) -> Result<ModuleContainer, PatchError> {
    if bytes.len() < PREFIX_BYTES {
        return Err(PatchError::new(
            PatchErrorKind::TooShort,
            "长度",
            format!("容器不足前缀 {PREFIX_BYTES} 字节，实为 {}", bytes.len()),
        ));
    }
    let mut cur = Cursor::new(bytes);
    let magic_bytes = cur.bytes(4)?;
    let magic = std::str::from_utf8(magic_bytes).map_err(|_| {
        PatchError::new(
            PatchErrorKind::BadMagic,
            "magic",
            "不是 ASCII 的 ERBM 或 ERBC",
        )
    })?;
    let role = ContainerRole::from_magic(magic).ok_or_else(|| {
        PatchError::new(
            PatchErrorKind::BadMagic,
            "magic",
            format!(
                "不符：期望 {MAGIC_MODULE_TEXT} 或 {MAGIC_LINKED_TEXT}，实为 [{magic}]"
            ),
        )
    })?;
    let version = cur.u16()?;
    let header_len = usize::from(cur.u16()?);
    if header_len > cur.remaining() {
        return Err(PatchError::header(
            "headerLen",
            format!("{header_len} 越过剩余字节 {}", cur.remaining()),
        ));
    }
    let header_bytes = cur.bytes(header_len)?;
    let header = parse_header(header_bytes, role, version)?;
    let payload = cur.remaining_bytes()?;
    match header.role {
        ContainerRole::Module => read_module_payload(&header, payload),
        ContainerRole::LinkedProgram => read_linked_payload(&header, payload),
    }
}

struct Common {
    descriptor: ContainerDescriptor,
    imports: Vec<String>,
    call_targets: Vec<i32>,
    relocations: Vec<RelocationEntry>,
    exports: Vec<ExportMeta>,
}

fn read_common(cur: &mut Cursor<'_>) -> Result<Common, PatchError> {
    let package_id = cur.str()?;
    let version = cur.str()?;
    let requires = cur.str_list()?;
    let load_after = cur.str_list()?;
    let artifact_sha256 = cur.str()?;
    let descriptor = ContainerDescriptor {
        package_id,
        version,
        requires,
        load_after,
        artifact_sha256,
    };
    let imports = cur.str_list()?;
    if imports.len() as i64 > IMPORT_INDEX_MAX + 1 {
        return Err(PatchError::new(
            PatchErrorKind::CallTarget,
            "imports",
            format!("导入表 {} 项越 IMPORT_INDEX_MAX={IMPORT_INDEX_MAX}", imports.len()),
        ));
    }
    let call_target_count = cur.count("callTargets", 4)?;
    let mut call_targets = Vec::with_capacity(call_target_count);
    for _ in 0..call_target_count {
        call_targets.push(cur.i32()?);
    }
    let reloc_count = cur.count("relocations", 8)?;
    let mut relocations = Vec::with_capacity(reloc_count);
    for _ in 0..reloc_count {
        let pc = cur.i32()?;
        let opcode = cur.u16()?;
        let slot = cur.u8()?;
        let category_ordinal = cur.u8()?;
        let category = PoolRef::from_ordinal(category_ordinal).ok_or_else(|| {
            PatchError::new(
                PatchErrorKind::Relocation,
                "relocations",
                format!("类别序号 {category_ordinal} 越 PoolRef 域"),
            )
        })?;
        relocations.push(RelocationEntry {
            pc,
            opcode,
            slot,
            category,
        });
    }
    let export_count = cur.count("exports", 1)?;
    let mut exports = Vec::with_capacity(export_count);
    for _ in 0..export_count {
        let kind = cur.u8()?;
        let name = cur.str()?;
        let signature = cur.str()?;
        exports.push(ExportMeta {
            kind,
            name,
            signature,
        });
    }
    Ok(Common {
        descriptor,
        imports,
        call_targets,
        relocations,
        exports,
    })
}

fn read_module_payload(header: &ParsedHeader, payload: &[u8]) -> Result<ModuleContainer, PatchError> {
    let mut cur = Cursor::new(payload);
    let c = read_common(&mut cur)?;
    validate_call_targets(&c.call_targets, c.imports.len())?;
    validate_relocations(&c.relocations)?;
    let long_count = cur.u32()? as i32;
    let string_count = cur.u32()? as i32;
    let expr_count = cur.u32()? as i32;
    let statement_count = cur.u32()? as i32;
    let base_marker = cur.i32()?;
    if base_marker != 0 {
        return Err(fail(
            "零基线",
            format!("baseMarker={base_marker} 非 0，Module 态只允许零基线四池"),
        ));
    }
    let code_count = cur.count("codeWords", 4)?;
    if code_count % 4 != 0 {
        return Err(fail(
            "codeWords",
            format!("指令流 {code_count} 字不是 4 字对齐"),
        ));
    }
    let mut code_words = Vec::with_capacity(code_count);
    for _ in 0..code_count {
        code_words.push(cur.i32()?);
    }
    let pool_blob_len = cur.count("poolBlob", 1)?;
    let pool_blob = cur.bytes(pool_blob_len)?.to_vec();
    if cur.remaining() != 0 {
        return Err(fail(
            "payload",
            format!("MODULE 载荷尾部残留 {} 字节", cur.remaining()),
        ));
    }
    Ok(ModuleContainer {
        role: header.role,
        required_features: header.required_features,
        isa_version: header.isa_version,
        descriptor: c.descriptor,
        imports: c.imports,
        call_targets: c.call_targets,
        relocations: c.relocations,
        exports: c.exports,
        pools: Some(ZeroBasePools {
            long_count,
            string_count,
            expr_count,
            statement_count,
            base_marker,
            code_words,
            pool_blob,
        }),
        linked_segments: None,
    })
}

fn read_linked_payload(header: &ParsedHeader, payload: &[u8]) -> Result<ModuleContainer, PatchError> {
    let mut cur = Cursor::new(payload);
    let c = read_common(&mut cur)?;
    if !c.imports.is_empty() || !c.call_targets.is_empty() || !c.relocations.is_empty() {
        return Err(fail(
            "LINKED_PROGRAM",
            "残留导入/重定位/哨兵：Linked 态三段前不许有任何导入表或重定位表项",
        ));
    }
    let import_residue = cur.u32()?;
    let reloc_residue = cur.u32()?;
    if import_residue != 0 || reloc_residue != 0 {
        return Err(fail(
            "LINKED_PROGRAM",
            format!(
                "出口自检字段非零（importResidue={import_residue} relocResidue={reloc_residue}）"
            ),
        ));
    }
    let linked_segments = LinkedSegments {
        symbol_catalog: cur.blob()?,
        dispatch: cur.blob()?,
        event_registry: cur.blob()?,
    };
    if cur.remaining() != 0 {
        return Err(fail(
            "payload",
            format!("LINKED_PROGRAM 载荷尾部残留 {} 字节", cur.remaining()),
        ));
    }
    Ok(ModuleContainer {
        role: header.role,
        required_features: header.required_features,
        isa_version: header.isa_version,
        descriptor: c.descriptor,
        imports: c.imports,
        call_targets: c.call_targets,
        relocations: c.relocations,
        exports: c.exports,
        pools: None,
        linked_segments: Some(linked_segments),
    })
}
