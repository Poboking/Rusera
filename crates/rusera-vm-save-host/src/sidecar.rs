//! `.rt2` sidecar 容器到存档领域类型的**薄适配层**。
//!
//! 唯一容器实现在 `rusera_vm_mod::sidecar`（编码、CRC32、v2/v3、长度/容量/UTF-8/声明校验）；
//! 本模块只做 save 领域 DTO ↔ vm-mod DTO 映射与历史 `SaveError` 诊断翻译，不复制字节布局或解析逻辑。

use crate::entity_ref::{self, DeclaredEntityRef};
use crate::error::{ErrorKind, SaveError};
use crate::mod_save::PackageChunk;

pub const MAGIC: i32 = 0x4552_5432;
pub const FORMAT_VERSION: u16 = 2;
pub const FORMAT_VERSION_V3: u16 = 3;
pub const MAX_GRAPH_BYTES: usize = 64 * 1024 * 1024;
pub const MAX_REGISTRY_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_VIRTUAL_NO_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_DECISION_STATE_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_JOB_STATE_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_CHUNKS: usize = 4096;
pub const MAX_CHUNK_BYTES: usize = 32 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SidecarBinding {
    pub unique_code: i64,
    pub script_version: i64,
    pub save_text_hash: i32,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SidecarStateSegments {
    pub decision_state: Vec<u8>,
    pub job_state: Vec<u8>,
}

impl SidecarStateSegments {
    pub const EMPTY: Self = Self {
        decision_state: Vec::new(),
        job_state: Vec::new(),
    };
    pub fn is_empty(&self) -> bool {
        self.decision_state.is_empty() && self.job_state.is_empty()
    }
}

/// 存档域侧的 `.rt2` 逻辑内容（字段沿用 save 调用面命名）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SidecarSaveBundle {
    pub binding: SidecarBinding,
    pub registry_snapshot: Vec<u8>,
    pub entity_graph_payload: Vec<u8>,
    pub chunks: Vec<PackageChunk>,
    pub virtual_no_snapshot: Vec<u8>,
    pub state_segments: SidecarStateSegments,
    pub entity_ref_declaration_payload: Vec<u8>,
}

impl SidecarSaveBundle {
    /// 存档域 entity-ref 声明解码（模型归属 save；容器隔离由 vm-mod 完成）。
    pub fn entity_ref_declarations(&self) -> Result<Vec<DeclaredEntityRef>, SaveError> {
        if self.entity_ref_declaration_payload.is_empty() {
            Ok(Vec::new())
        } else {
            entity_ref::decode(&self.entity_ref_declaration_payload)
        }
    }

    pub fn matches_binding(&self, other: &SidecarBinding) -> bool {
        &self.binding == other
    }

    fn to_authority(&self) -> rusera_vm_mod::sidecar::SidecarSaveBundle {
        rusera_vm_mod::sidecar::SidecarSaveBundle {
            binding: rusera_vm_mod::sidecar::SidecarBinding {
                unique_code: self.binding.unique_code,
                script_version: self.binding.script_version,
                save_text_hash: self.binding.save_text_hash,
            },
            registry_snapshot: self.registry_snapshot.clone(),
            virtual_no_snapshot: self.virtual_no_snapshot.clone(),
            entity_graph_payload: self.entity_graph_payload.clone(),
            chunks: self
                .chunks
                .iter()
                .map(|chunk| rusera_vm_mod::sidecar::PackageChunk {
                    package_id: chunk.package_id.clone(),
                    payload: chunk.payload.clone(),
                })
                .collect(),
            entity_ref_declaration: self.entity_ref_declaration_payload.clone(),
            state_segments: rusera_vm_mod::sidecar::SidecarStateSegments {
                decision_state: self.state_segments.decision_state.clone(),
                job_state: self.state_segments.job_state.clone(),
            },
        }
    }

    fn from_authority(bundle: rusera_vm_mod::sidecar::SidecarSaveBundle) -> Self {
        Self {
            binding: SidecarBinding {
                unique_code: bundle.binding.unique_code,
                script_version: bundle.binding.script_version,
                save_text_hash: bundle.binding.save_text_hash,
            },
            registry_snapshot: bundle.registry_snapshot,
            virtual_no_snapshot: bundle.virtual_no_snapshot,
            entity_graph_payload: bundle.entity_graph_payload,
            chunks: bundle
                .chunks
                .into_iter()
                .map(|chunk| PackageChunk {
                    package_id: chunk.package_id,
                    payload: chunk.payload,
                })
                .collect(),
            entity_ref_declaration_payload: bundle.entity_ref_declaration,
            state_segments: SidecarStateSegments {
                decision_state: bundle.state_segments.decision_state,
                job_state: bundle.state_segments.job_state,
            },
        }
    }

    /// 委托 vm-mod 唯一编码器；save 层仅保留原有声明段严格预检与分类错误适配。
    pub fn encode(&self) -> Result<Vec<u8>, SaveError> {
        if !self.entity_ref_declaration_payload.is_empty() {
            entity_ref::decode(&self.entity_ref_declaration_payload)?;
        }
        rusera_vm_mod::sidecar::encode(&self.to_authority()).map_err(map_container_error)
    }
}

fn map_container_error(error: rusera_vm_mod::sidecar::SidecarFormatError) -> SaveError {
    let inner = error.error;
    let message = inner.message;
    let (kind, text) = if message == "侧车 CRC 校验失败" {
        (ErrorKind::InvalidStructure, "CRC32 不符（容器损坏）".to_string())
    } else if let Some(length) = message
        .strip_prefix("侧车长度不足：")
        .and_then(|rest| rest.split(" <").next())
    {
        (ErrorKind::InvalidStructure, format!("长度不足: {length}"))
    } else if inner.kind == rusera_vm_mod::ErrorKind::BadMagic {
        (ErrorKind::BadMagic, "魔数不符".to_string())
    } else if message.contains("packageId 非合法 UTF-8") {
        (
            ErrorKind::InvalidStructure,
            "分片名不是合法 UTF-8（拒绝有损替换/合并）".to_string(),
        )
    } else if message.contains("越界") || message.contains("超容量") {
        (ErrorKind::LimitExceeded, message)
    } else {
        let kind = match inner.kind {
            rusera_vm_mod::ErrorKind::BadMagic => ErrorKind::BadMagic,
            rusera_vm_mod::ErrorKind::UnsupportedVersion => ErrorKind::UnsupportedVersion,
            rusera_vm_mod::ErrorKind::Truncated => ErrorKind::Truncated,
            rusera_vm_mod::ErrorKind::InvalidUtf8 => ErrorKind::InvalidString,
            rusera_vm_mod::ErrorKind::LimitExceeded => ErrorKind::LimitExceeded,
            _ => ErrorKind::InvalidStructure,
        };
        (kind, message)
    };
    SaveError::new(kind, inner.offset.unwrap_or(0), text)
}

/// 委托 vm-mod 唯一容器解码器（含 CRC、版本、容量与严格 UTF-8），再映射回 save DTO。
pub fn decode(bytes: &[u8]) -> Result<SidecarSaveBundle, SaveError> {
    rusera_vm_mod::sidecar::decode(bytes)
        .map(SidecarSaveBundle::from_authority)
        .map_err(map_container_error)
}

#[cfg(test)]
mod regression_tests {
    use super::*;
    use flate2::Crc;

    #[test]
    fn save_container_is_byte_identical_to_vm_mod_authority_and_invalid_utf8_is_mapped() {
        let bundle = SidecarSaveBundle {
            binding: SidecarBinding { unique_code: 7, script_version: 9, save_text_hash: 42 },
            registry_snapshot: vec![1, 2],
            entity_graph_payload: vec![3, 4, 5],
            chunks: vec![PackageChunk { package_id: "pkg.unique".to_string(), payload: vec![6, 7] }],
            virtual_no_snapshot: vec![8, 9],
            state_segments: SidecarStateSegments { decision_state: vec![10], job_state: vec![11] },
            entity_ref_declaration_payload: Vec::new(),
        };
        let save_bytes = bundle.encode().unwrap();
        let authority_bytes = rusera_vm_mod::sidecar::encode(&bundle.to_authority()).unwrap();
        assert_eq!(save_bytes, authority_bytes, "save 薄封装必须命中 vm-mod 唯一编码器");
        let decoded = decode(&save_bytes).unwrap();
        assert_eq!(decoded, bundle);
        assert_eq!(rusera_vm_mod::sidecar::decode(&save_bytes).unwrap(), bundle.to_authority());

        let marker = b"pkg.unique";
        let mut bad = save_bytes.clone();
        let at = bad.windows(marker.len()).position(|w| w == marker).unwrap();
        bad[at] = 0xFF;
        let body_len = bad.len() - 4;
        let mut crc = Crc::new();
        crc.update(&bad[..body_len]);
        bad[body_len..].copy_from_slice(&(crc.sum() as u32).to_be_bytes());
        assert!(rusera_vm_mod::sidecar::decode(&bad).is_err());
        let mapped = decode(&bad).expect_err("authority rejects invalid package name");
        assert_eq!(mapped.kind, ErrorKind::InvalidStructure);
        assert_eq!(mapped.message, "分片名不是合法 UTF-8（拒绝有损替换/合并）");
    }

    #[test]
    fn legacy_crc_and_short_diagnostics_are_preserved_while_using_authority_decoder() {
        let error = decode(&vec![0u8; 45]).unwrap_err();
        assert_eq!(error.message, "长度不足: 45");
        let mut bytes = SidecarSaveBundle {
            binding: SidecarBinding { unique_code: 1, script_version: 2, save_text_hash: 3 },
            registry_snapshot: vec![], entity_graph_payload: vec![],
            chunks: vec![PackageChunk { package_id: "p".into(), payload: vec![] }],
            virtual_no_snapshot: vec![], state_segments: SidecarStateSegments::EMPTY,
            entity_ref_declaration_payload: vec![],
        }.encode().unwrap();
        let last = bytes.len() - 1;
        bytes[last] = bytes[last].wrapping_add(1);
        assert_eq!(decode(&bytes).unwrap_err().message, "CRC32 不符（容器损坏）");
    }
}
