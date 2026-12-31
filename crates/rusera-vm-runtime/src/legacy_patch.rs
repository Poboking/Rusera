//! legacy `ModPatchLoader` 二进制补丁叠加链（W28-L3）。
//!
//! 端到端链路（旧 `.patch` 文件兼容路径）：
//!
//! ```text
//! PatchArtifacts.read(bytes)          // rusera-vm-patch：文本头 + 内嵌 .erbc，容器级 probe
//!   → check_against(base identity)   // 七项 base 身份闸（SHA-256 + 六读数）
//!   → program::decode(body)           // rusera-vm-ir：补丁体解码（绝对下标，不做自身范围校验）
//!   → program_overlay::overlay(...)   // rusera-vm-ir：六基线对齐 + 机械池拼接 + 窗口自检
//! ```
//!
//! **生产替代关系**：现 Mod 分发走 ERBM manifest + `rusera-vm-patch::linker::ModuleLinker`
//! （容器级依赖/声明域）与 `rusera-vm-patch::program_module_linker::ProgramModuleLinker`
//! （零基线程序级候选/LSC/残桩）。本模块只服务历史 `.patch` 二进制叠加，不接新 Mod 流程。
//!
//! 语义锚：Kotlin `core/patch/PatchArtifacts.kt`（read/check）、`core/code/ProgramOverlay.kt`
//! （overlay）、legacy `ModPatchLoader`（`PatchArtifacts.read → ErbcReader.decode →
//! ProgramOverlay.overlay` 全仓此前无 Rust 落点，本模块补齐编排）。
//!
//! 段 2/3 池：`ProgramOverlay::overlay` 已用 `merge_expr_pools`/`merge_stmt_pools` 做节点/串
//! 下标重基并放进 `OverlayImage.expr_pool`/`stmt_pool`；要写回 `Program` 可经
//! `CodeBuilder::append_expr_pool_direct`/`append_stmt_pool_direct` 直写（保留全局下标）。

use rusera_vm_ir::program::{self, Program};
use rusera_vm_ir::program_overlay::{self, OverlayBases, OverlayError, OverlayImage};
use rusera_vm_patch::header::{PatchBaseIdentity, PatchIdentityMismatch};
use rusera_vm_patch::{PatchArtifacts, PatchError};

/// 叠加结果报告（计数 + 产物；产物本身是机械拼接 DTO，见 [`OverlayImage`]）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LegacyOverlayReport {
    pub patch_entry: String,
    pub body_size: usize,
    pub merged_instructions: usize,
    pub merged_functions: usize,
    pub appended_constants: usize,
    pub appended_strings: usize,
    pub appended_expr_roots: usize,
    pub appended_statements: usize,
    pub expr_stmt_pool_merged: bool,
}

/// Structured failures of legacy patch application and stream probing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LegacyPatchError {
    PatchRead(PatchError),
    IdentityMismatch(Vec<PatchIdentityMismatch>),
    BodyDecode(String),
    BaselineOutOfRange {
        field: &'static str,
        value: u64,
    },
    BaselineMultiplyOverflow {
        field: &'static str,
    },
    Overlay(OverlayError),
    MergedPoolShorter {
        pool: &'static str,
        merged: usize,
        base: usize,
    },
    ProbeHeader {
        message: String,
    },
    ProbeProgramDecode {
        message: String,
    },
}

impl std::fmt::Display for LegacyPatchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::PatchRead(error) => write!(f, "{error}"),
            Self::IdentityMismatch(mismatches) => {
                write!(f, "补丁 base 身份校验失败: {mismatches:?}")
            }
            Self::BodyDecode(error) => write!(f, "补丁体 .erbc 解码失败: {error}"),
            Self::BaselineOutOfRange { field, value } => {
                write!(f, "legacy 补丁基线 {field}={value} 超出 i32 范围")
            }
            Self::BaselineMultiplyOverflow { field } => {
                write!(f, "legacy 补丁基线 {field} 乘法溢出")
            }
            Self::Overlay(error) => write!(f, "{error}"),
            Self::MergedPoolShorter { pool, merged, base } => {
                write!(f, "legacy overlay 返回的{pool}短于基线 ({merged} < {base})")
            }
            Self::ProbeHeader { message } => write!(f, "{message}"),
            Self::ProbeProgramDecode { message } => {
                write!(f, "容器头合法但程序解码失败: {message}")
            }
        }
    }
}

impl std::error::Error for LegacyPatchError {}

impl From<PatchError> for LegacyPatchError {
    fn from(error: PatchError) -> Self {
        Self::PatchRead(error)
    }
}

impl From<OverlayError> for LegacyPatchError {
    fn from(error: OverlayError) -> Self {
        Self::Overlay(error)
    }
}

/// 端到端应用一份 legacy 二进制补丁文件到 base 程序。
///
/// `base_identity` 由调用方从 base 字节 SHA-256 与 base 统计构造（[`patch_base_identity`]）；
/// 身份不符、补丁体解码失败、基线不对齐或窗口越界均返回 `Err`（fail-closed，不产出半成品）。
pub fn apply_legacy_binary_patch(
    base: &Program<'_>,
    patch_file_bytes: &[u8],
    base_identity: &PatchBaseIdentity,
) -> Result<(PatchArtifacts, OverlayImage, LegacyOverlayReport), String> {
    apply_legacy_binary_patch_typed(base, patch_file_bytes, base_identity)
        .map_err(|error| error.to_string())
}

/// Typed core of [`apply_legacy_binary_patch`].
pub fn apply_legacy_binary_patch_typed(
    base: &Program<'_>,
    patch_file_bytes: &[u8],
    base_identity: &PatchBaseIdentity,
) -> Result<(PatchArtifacts, OverlayImage, LegacyOverlayReport), LegacyPatchError> {
    let artifacts = PatchArtifacts::read(patch_file_bytes)?;
    artifacts
        .check_against(base_identity)
        .map_err(LegacyPatchError::IdentityMismatch)?;

    let body = artifacts.body_bytes();
    // 补丁体下标按 base 基线绝对化，走跳过 standalone 写回自检的 overlay 解码入口。
    let patch = program::decode_patch_overlay(&body).map_err(LegacyPatchError::BodyDecode)?;

    // 基线以 base 解码实际统计为准（头声明值已由 check_against 与调用方 identity 核对）。
    let count_i32 = |n: usize, field: &'static str| -> Result<i32, LegacyPatchError> {
        i32::try_from(n).map_err(|_| LegacyPatchError::BaselineOutOfRange {
            field,
            value: n as u64,
        })
    };
    let bases = OverlayBases {
        code_words: count_i32(base.code.len(), "指令数")?.checked_mul(4).ok_or(
            LegacyPatchError::BaselineMultiplyOverflow {
                field: "code_words",
            },
        )?,
        function_count: count_i32(base.functions.len(), "函数数")?,
        statement_count: match base.stmts.as_ref() {
            Some(p) => count_i32(p.stmts.len(), "语句数")?,
            None => 0,
        },
        string_count: count_i32(base.strings.len(), "字符串数")?,
        long_count: count_i32(base.constants.len(), "常量数")?,
        expr_count: match base.exprs.as_ref() {
            Some(p) => count_i32(p.roots.len(), "表达式根数")?,
            None => 0,
        },
        global_slots: i32::try_from(base.global_slots).map_err(|_| {
            LegacyPatchError::BaselineOutOfRange {
                field: "全局槽数",
                value: u64::from(base.global_slots),
            }
        })?,
    };
    let image = program_overlay::overlay(base, &patch, bases)?;

    let report = LegacyOverlayReport {
        patch_entry: artifacts.header().entry_function.clone(),
        body_size: artifacts.body_size(),
        merged_instructions: image.code.len(),
        merged_functions: image.functions.len(),
        appended_constants: image
            .constants
            .len()
            .checked_sub(base.constants.len())
            .ok_or(LegacyPatchError::MergedPoolShorter {
                pool: "常量池",
                merged: image.constants.len(),
                base: base.constants.len(),
            })?,
        appended_strings: image.strings.len().checked_sub(base.strings.len()).ok_or(
            LegacyPatchError::MergedPoolShorter {
                pool: "字符串池",
                merged: image.strings.len(),
                base: base.strings.len(),
            },
        )?,
        appended_expr_roots: image.appended_expr_roots,
        appended_statements: image.appended_statements,
        expr_stmt_pool_merged: image.expr_stmt_pool_merged,
    };
    Ok((artifacts, image, report))
}

/// ErbcStream 最小探针（W28-L3 对拍缺口）：容器头结构 + 解码统计，供链接/装配前预检。
///
/// 不碰 `rusera-vm-exec` 执行器；只做「流是否为合法 erbc、规模多大」的只读探测。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ErbcStreamProbe {
    pub version: u16,
    pub flags: u16,
    pub section_count: u16,
    pub instruction_count: usize,
    pub function_count: usize,
    pub has_lines: bool,
    pub has_call_args: bool,
}

/// 探测 erbc 字节流：先容器头解析（magic/版本/段表/标志位），再整段解码取规模。
pub fn probe_erbc_stream(bytes: &[u8]) -> Result<ErbcStreamProbe, String> {
    probe_erbc_stream_typed(bytes).map_err(|error| error.to_string())
}

/// Typed core of [`probe_erbc_stream`].
pub fn probe_erbc_stream_typed(bytes: &[u8]) -> Result<ErbcStreamProbe, LegacyPatchError> {
    let header =
        rusera_vm_ir::container::parse(bytes).map_err(|e| LegacyPatchError::ProbeHeader {
            message: rusera_vm_ir::container::message_of(&e),
        })?;
    let program = program::decode(bytes)
        .map_err(|message| LegacyPatchError::ProbeProgramDecode { message })?;
    Ok(ErbcStreamProbe {
        version: header.version,
        flags: header.flags,
        section_count: header.section_count,
        instruction_count: program.code.len(),
        function_count: program.functions.len(),
        has_lines: program.lines.is_some(),
        has_call_args: !program.call_args.is_empty(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusera_vm_ir::program::{FuncInfo, Inst, Program};
    use rusera_vm_patch::header::PatchHeader;
    use rusera_vm_patch::patch_base_identity;
    use std::borrow::Cow;

    fn prog(
        code: Vec<Inst>,
        fns: Vec<FuncInfo<'static>>,
        strings: Vec<&str>,
        constants: Vec<i64>,
    ) -> Program<'static> {
        Program {
            version: 1,
            strings: strings
                .into_iter()
                .map(|s| Cow::Owned(s.to_string()))
                .collect(),
            constants,
            exprs: None,
            stmts: None,
            functions: fns,
            entry_function: 0,
            global_slots: 0,
            code: code.into(),
            lines: None,
            call_args: vec![],
        }
    }

    fn fn_info(name: &str, entry_pc: i32) -> FuncInfo<'static> {
        FuncInfo {
            name: Cow::Owned(name.to_string()),
            entry_pc,
            arity: 0,
            slot_count: 1,
            labels: vec![],
            param_names: vec![],
        }
    }

    #[test]
    fn end_to_end_legacy_overlay_chain() {
        let base = prog(
            vec![Inst::new(23, -1, 0, 0)],
            vec![fn_info("F", 0)],
            vec!["S"],
            vec![10],
        );
        // 补丁体按 base 基线绝对化：函数 G entry=1，故补丁代码段至少 2 条以通过独立编码自检
        // （patch-local pc0 映射合并空间 pc1，即 G 入口）。
        let patch = prog(
            vec![Inst::new(23, -1, 0, 0), Inst::new(23, -1, 0, 0)],
            vec![fn_info("G", 1)],
            vec!["T"],
            vec![20],
        );
        let base_bytes = base.encode().unwrap();
        let patch_bytes = patch.encode().unwrap();
        let base_sha = PatchArtifacts::sha256_hex(&base_bytes);
        let identity = patch_base_identity(1, 1, 0, 1, 1, 0, &base_sha).unwrap();

        let header = PatchHeader {
            base_instruction_count: 1,
            base_function_count: 1,
            base_statement_count: 0,
            base_string_count: 1,
            base_long_count: 1,
            base_expr_count: 0,
            base_sha256: base_sha,
            compiler: "test".to_string(),
            patch_function_count: 1,
            patch_statement_count: 0,
            patch_string_count: 1,
            patch_long_count: 1,
            patch_expr_count: 0,
            entry_function: "G".to_string(),
            private_dims: vec![],
            function_metas: vec![],
            format_version: 1,
        };
        let artifacts = PatchArtifacts::of(header, patch_bytes).unwrap();
        let file_bytes = artifacts.write().unwrap();

        let (_art, image, report) =
            apply_legacy_binary_patch(&base, &file_bytes, &identity).unwrap();
        assert_eq!(image.code.len(), 3);
        assert_eq!(image.functions.len(), 2);
        assert_eq!(report.merged_instructions, 3);
        assert_eq!(report.merged_functions, 2);
        assert_eq!(report.appended_constants, 1);
        assert_eq!(report.appended_strings, 1);
        assert_eq!(report.patch_entry, "G");
    }

    #[test]
    fn probe_stream_reports_counts() {
        let base = prog(
            vec![Inst::new(23, -1, 0, 0)],
            vec![fn_info("F", 0)],
            vec!["S"],
            vec![],
        );
        let bytes = base.encode().unwrap();
        let probe = probe_erbc_stream(&bytes).unwrap();
        assert_eq!(probe.version, 1);
        assert_eq!(probe.instruction_count, 1);
        assert_eq!(probe.function_count, 1);
        assert!(!probe.has_call_args);
    }

    #[test]
    fn typed_probe_and_identity_errors_keep_stage() {
        assert!(matches!(
            probe_erbc_stream_typed(b"bad"),
            Err(LegacyPatchError::ProbeHeader { .. })
        ));

        let base = prog(
            vec![Inst::new(23, -1, 0, 0)],
            vec![fn_info("F", 0)],
            vec!["S"],
            vec![],
        );
        let base_bytes = base.encode().unwrap();
        let base_sha = PatchArtifacts::sha256_hex(&base_bytes);
        let identity = patch_base_identity(1, 1, 0, 1, 0, 0, &base_sha).unwrap();
        let patch = prog(
            vec![Inst::new(23, -1, 0, 0)],
            vec![fn_info("F", 0)],
            vec!["S"],
            vec![],
        );
        let patch_bytes = patch.encode().unwrap();
        let header = PatchHeader {
            base_instruction_count: 999,
            base_function_count: 1,
            base_statement_count: 0,
            base_string_count: 1,
            base_long_count: 0,
            base_expr_count: 0,
            base_sha256: base_sha,
            compiler: "test".to_string(),
            patch_function_count: 1,
            patch_statement_count: 0,
            patch_string_count: 1,
            patch_long_count: 0,
            patch_expr_count: 0,
            entry_function: "F".to_string(),
            private_dims: vec![],
            function_metas: vec![],
            format_version: 1,
        };
        let artifacts = PatchArtifacts::of(header, patch_bytes).unwrap();
        let bytes = artifacts.write().unwrap();
        match apply_legacy_binary_patch_typed(&base, &bytes, &identity) {
            Err(LegacyPatchError::IdentityMismatch(mismatches)) => {
                assert!(!mismatches.is_empty());
                assert!(mismatches.iter().any(|m| m.field.contains("instruction")));
            }
            other => panic!("expected typed identity mismatch, got {other:?}"),
        }
    }
}
