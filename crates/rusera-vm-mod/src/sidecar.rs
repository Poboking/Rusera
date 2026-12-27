//! `.rt2` sidecar save bundle container (`SidecarSaveBundle.kt`, `specs/mod-save.yaml`).
//!
//! Layout (big-endian):
//! `i32 magic=ERT2 | u16 version (2 or 3) | i64 uniqueCode | i64 scriptVersion |
//! i32 saveTextHash | blob registry | blob virtualNo | blob entityGraph |
//! i32 chunkCount | chunk* | [v3] blob entityRefDeclaration |
//! optional tail state segments (blob decisionState, blob jobState) |
//! trailing i32 crc32(body)`.
//!
//! The container does not interpret chunk payloads; it preserves every chunk
//! byte-for-byte, including orphans of disabled packages.

use std::fmt;

use crate::binary::{Reader, Writer};
use crate::durable::crc32;
use crate::entity_ref::{self, EntityRefDeclaration};
use crate::error::{ErrorKind, ModCompatError};

pub const MAGIC: i32 = 0x4552_5432;
pub const FORMAT_VERSION: u16 = 2;
pub const FORMAT_VERSION_V3: u16 = 3;
pub const MAX_GRAPH_BYTES: usize = 64 * 1024 * 1024;
pub const MAX_REGISTRY_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_VIRTUAL_NO_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_DECISION_STATE_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_JOB_STATE_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_DECLARATION_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_CHUNKS: usize = 4096;
pub const MAX_CHUNK_BYTES: usize = 32 * 1024 * 1024;
pub const MIN_BYTES: usize = 4 + 2 + 8 + 8 + 4 + 4 + 4 + 4 + 4 + 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SidecarBinding {
    pub unique_code: i64,
    pub script_version: i64,
    pub save_text_hash: i32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackageChunk {
    pub package_id: String,
    pub payload: Vec<u8>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SidecarStateSegments {
    pub decision_state: Vec<u8>,
    pub job_state: Vec<u8>,
}

impl SidecarStateSegments {
    pub const EMPTY: Self = Self {
        decision_state: Vec::new(),
        job_state: Vec::new(),
    };
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SidecarSaveBundle {
    pub binding: SidecarBinding,
    pub registry_snapshot: Vec<u8>,
    pub virtual_no_snapshot: Vec<u8>,
    pub entity_graph_payload: Vec<u8>,
    pub chunks: Vec<PackageChunk>,
    /// Raw `EntityRefDeclarationCodec` payload (v3 only, empty for v2).
    pub entity_ref_declaration: Vec<u8>,
    pub state_segments: SidecarStateSegments,
}

#[derive(Debug, Clone)]
pub struct SidecarFormatError {
    pub error: ModCompatError,
    pub declared_version: Option<u16>,
}

impl fmt::Display for SidecarFormatError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "SidecarFormatException: {}", self.error)
    }
}

impl std::error::Error for SidecarFormatError {}

impl From<ModCompatError> for SidecarFormatError {
    fn from(error: ModCompatError) -> Self {
        Self {
            error,
            declared_version: None,
        }
    }
}

fn format_err(message: impl Into<String>) -> SidecarFormatError {
    SidecarFormatError {
        error: ModCompatError::field(message),
        declared_version: None,
    }
}

fn check_blob_len(len: usize, cap: usize, label: &str) -> Result<(), SidecarFormatError> {
    if len > cap {
        return Err(format_err(format!(
            "侧车 {label} 长度越界：{len} > {cap}"
        )));
    }
    Ok(())
}

fn blob(out: &mut Writer, bytes: &[u8]) {
    out.write_i32(bytes.len() as i32);
    out.write_bytes(bytes);
}

fn read_blob(
    input: &mut Reader<'_>,
    body_len: usize,
    cap: usize,
    label: &str,
) -> Result<Vec<u8>, SidecarFormatError> {
    let len = input.read_i32().map_err(|e| {
        if e.kind == ErrorKind::Truncated {
            format_err("侧车截断")
        } else {
            format_err(e.message)
        }
    })?;
    if len < 0 {
        return Err(format_err(format!("侧车 {label} 长度为负：{len}")));
    }
    let len = len as usize;
    check_blob_len(len, cap, label)?;
    if len > body_len.saturating_sub(input.position()) {
        return Err(format_err(format!("侧车 {label} 越界")));
    }
    Ok(input.read_bytes(len).map_err(|_| format_err("侧车截断"))?.to_vec())
}

/// Encode a bundle exactly as `SidecarSaveBundle.encode` does: v3 when the
/// declaration payload is non-empty, state tail present when either state
/// segment is non-empty (both are then written, one possibly empty).
pub fn encode(bundle: &SidecarSaveBundle) -> Result<Vec<u8>, SidecarFormatError> {
    check_blob_len(bundle.registry_snapshot.len(), MAX_REGISTRY_BYTES, "registry")?;
    check_blob_len(
        bundle.virtual_no_snapshot.len(),
        MAX_VIRTUAL_NO_BYTES,
        "virtualNo",
    )?;
    check_blob_len(
        bundle.entity_graph_payload.len(),
        MAX_GRAPH_BYTES,
        "entityGraph",
    )?;
    if bundle.entity_ref_declaration.len() > MAX_DECLARATION_BYTES {
        return Err(format_err("侧车 entity-ref 声明长度越界"));
    }
    if bundle.chunks.len() > MAX_CHUNKS {
        return Err(format_err("侧车分片数量越界"));
    }
    check_blob_len(
        bundle.state_segments.decision_state.len(),
        MAX_DECISION_STATE_BYTES,
        "decisionState",
    )?;
    check_blob_len(
        bundle.state_segments.job_state.len(),
        MAX_JOB_STATE_BYTES,
        "jobState",
    )?;
    for chunk in &bundle.chunks {
        if chunk.package_id.is_empty() {
            return Err(format_err("侧车分片 packageId 为空"));
        }
        check_blob_len(chunk.payload.len(), MAX_CHUNK_BYTES, "chunk")?;
    }

    let version = if bundle.entity_ref_declaration.is_empty() {
        FORMAT_VERSION
    } else {
        FORMAT_VERSION_V3
    };
    let write_state = !bundle.state_segments.decision_state.is_empty()
        || !bundle.state_segments.job_state.is_empty();
    let mut out = Writer::new();
    out.write_i32(MAGIC);
    out.write_u16(version);
    out.write_i64(bundle.binding.unique_code);
    out.write_i64(bundle.binding.script_version);
    out.write_i32(bundle.binding.save_text_hash);
    blob(&mut out, &bundle.registry_snapshot);
    blob(&mut out, &bundle.virtual_no_snapshot);
    blob(&mut out, &bundle.entity_graph_payload);
    out.write_i32(bundle.chunks.len() as i32);
    for chunk in &bundle.chunks {
        blob(&mut out, chunk.package_id.as_bytes());
        blob(&mut out, &chunk.payload);
    }
    if version == FORMAT_VERSION_V3 {
        blob(&mut out, &bundle.entity_ref_declaration);
    }
    if write_state {
        blob(&mut out, &bundle.state_segments.decision_state);
        blob(&mut out, &bundle.state_segments.job_state);
    }
    let mut body = out.into_bytes();
    let checksum = crc32(&body);
    body.extend_from_slice(&checksum.to_be_bytes());
    Ok(body)
}

pub fn decode(bytes: &[u8]) -> Result<SidecarSaveBundle, SidecarFormatError> {
    decode_bytes(bytes)
}

impl SidecarSaveBundle {
    /// 解析 v3 entity-ref 声明段；v2（空段）返回空向量。
    /// 严格自校验口径与 Kotlin `SidecarSaveBundle.entityRefDeclarations` 一致
    /// （`SidecarSaveBundle.kt:290-293` 在容器解码期即调用 codec）。
    pub fn entity_ref_declarations(&self) -> Result<Vec<EntityRefDeclaration>, SidecarFormatError> {
        if self.entity_ref_declaration.is_empty() {
            return Ok(Vec::new());
        }
        entity_ref::decode_declarations(&self.entity_ref_declaration).map_err(Into::into)
    }
}

/// 把侧车 bundle 迁移到 v2：
/// - 已是 v2（声明段为空）：原样返回，`changed=false`；
/// - v3 声明段经 [`entity_ref::decode_declarations`] 严格解码后**语义为空**（codec 空帧，
///   即 10 字节 magic+version+count=0）：剥离声明段降为 v2，`changed=true`；
/// - v3 含非空声明：**fail-closed 拒绝**，绝不静默丢弃实体引用（丢字段会损坏存档）；
///   需经 EntityRefDeclarationCodec 做引用重映射/迁移后再降版（TODO(verify)：旧存档
///   entity-ref 到新声明模型的字段映射在 kernel 侧，本 crate 只提供解码/拒绝边界）。
pub fn migrate_to_v2_if_possible(
    bundle: SidecarSaveBundle,
) -> Result<(SidecarSaveBundle, bool), SidecarFormatError> {
    if bundle.entity_ref_declaration.is_empty() {
        return Ok((bundle, false));
    }
    let declarations = entity_ref::decode_declarations(&bundle.entity_ref_declaration)?;
    if declarations.is_empty() {
        let mut migrated = bundle;
        migrated.entity_ref_declaration = Vec::new();
        Ok((migrated, true))
    } else {
        Err(format_err(format!(
            "v3 entity-ref 声明非空（{} 条）；禁止静默丢弃，需经 EntityRefDeclarationCodec 迁移/重映射后再降版",
            declarations.len()
        )))
    }
}

/// 字节级迁移入口：解码 → [`migrate_to_v2_if_possible`] → 重新编码。
/// v2 输入返回规范化重编码字节（`changed=false`）；v3 空声明帧降版（`changed=true`）；
/// v3 非空声明返回错误且不改动输入切片（调用方保留原 .rt2 字节）。
pub fn migrate_bytes_to_v2(bytes: &[u8]) -> Result<(Vec<u8>, bool), SidecarFormatError> {
    let bundle = decode(bytes)?;
    let (migrated, changed) = migrate_to_v2_if_possible(bundle)?;
    let out = encode(&migrated)?;
    Ok((out, changed))
}

fn decode_bytes(bytes: &[u8]) -> Result<SidecarSaveBundle, SidecarFormatError> {
    if bytes.len() < MIN_BYTES {
        return Err(format_err(format!(
            "侧车长度不足：{} < {MIN_BYTES}",
            bytes.len()
        )));
    }
    let body_len = bytes.len() - 4;
    let expected_crc = u32::from_be_bytes([
        bytes[body_len],
        bytes[body_len + 1],
        bytes[body_len + 2],
        bytes[body_len + 3],
    ]);
    if crc32(&bytes[..body_len]) != expected_crc {
        return Err(format_err("侧车 CRC 校验失败"));
    }
    let mut input = Reader::new(&bytes[..body_len]);
    let magic = input.read_i32().map_err(|_| format_err("侧车截断"))?;
    if magic != MAGIC {
        return Err(SidecarFormatError {
            error: ModCompatError::at(ErrorKind::BadMagic, 0, "侧车魔数不符"),
            declared_version: None,
        });
    }
    let version = input.read_u16().map_err(|_| format_err("侧车截断"))?;
    if version != FORMAT_VERSION && version != FORMAT_VERSION_V3 {
        return Err(SidecarFormatError {
            error: ModCompatError::at(
                ErrorKind::UnsupportedVersion,
                4,
                format!("侧车版本不符：{version}"),
            ),
            declared_version: Some(version),
        });
    }
    let unique_code = input.read_i64().map_err(|_| format_err("侧车截断"))?;
    let script_version = input.read_i64().map_err(|_| format_err("侧车截断"))?;
    let save_text_hash = input.read_i32().map_err(|_| format_err("侧车截断"))?;
    let registry_snapshot = read_blob(&mut input, body_len, MAX_REGISTRY_BYTES, "registry")?;
    let virtual_no_snapshot =
        read_blob(&mut input, body_len, MAX_VIRTUAL_NO_BYTES, "virtualNo")?;
    let entity_graph_payload =
        read_blob(&mut input, body_len, MAX_GRAPH_BYTES, "entityGraph")?;
    let chunk_count = input.read_i32().map_err(|_| format_err("侧车截断"))?;
    if !(0..=MAX_CHUNKS as i32).contains(&chunk_count) {
        return Err(format_err(format!("侧车分片数量越界：{chunk_count}")));
    }
    let mut chunks = Vec::with_capacity(chunk_count as usize);
    for _ in 0..chunk_count {
        let name_bytes = read_blob(&mut input, body_len, body_len, "chunkName")?;
        if name_bytes.is_empty() {
            return Err(format_err("侧车分片 packageId 为空"));
        }
        let package_id = std::str::from_utf8(&name_bytes)
            .map_err(|e| format_err(format!("侧车分片 packageId 非合法 UTF-8：{e}")))?
            .to_string();
        let payload = read_blob(&mut input, body_len, MAX_CHUNK_BYTES, "chunkPayload")?;
        chunks.push(PackageChunk {
            package_id,
            payload,
        });
    }
    let entity_ref_declaration = if version == FORMAT_VERSION_V3 {
        let declaration =
            read_blob(&mut input, body_len, MAX_DECLARATION_BYTES, "entityRefDeclaration")?;
        // Kotlin SidecarSaveBundle.kt:290-293：v3 容器解码期固定严格解码声明段，
        // 魔数/版本/排序/容量/scope 任一违例即拒载（不把坏段原样留给上层）。
        entity_ref::decode_declarations(&declaration).map_err(|e| SidecarFormatError {
            error: e,
            declared_version: Some(version),
        })?;
        declaration
    } else {
        Vec::new()
    };
    let remaining = body_len.saturating_sub(input.position());
    let state_segments = if remaining == 0 {
        SidecarStateSegments::EMPTY
    } else {
        let decision_state =
            read_blob(&mut input, body_len, MAX_DECISION_STATE_BYTES, "decisionState")?;
        let job_state = read_blob(&mut input, body_len, MAX_JOB_STATE_BYTES, "jobState")?;
        if input.remaining() != 0 {
            return Err(format_err(format!(
                "侧车尾段存在多余字节：{}",
                input.remaining()
            )));
        }
        SidecarStateSegments {
            decision_state,
            job_state,
        }
    };
    Ok(SidecarSaveBundle {
        binding: SidecarBinding {
            unique_code,
            script_version,
            save_text_hash,
        },
        registry_snapshot,
        virtual_no_snapshot,
        entity_graph_payload,
        chunks,
        entity_ref_declaration,
        state_segments,
    })
}
