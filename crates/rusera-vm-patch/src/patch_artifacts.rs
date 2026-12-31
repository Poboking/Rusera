//! 补丁产物（移植 `core/patch/PatchArtifacts.kt`）：文本头 + 内嵌的**完整合法 `.erbc`**。
//!
//! ```text
//! patch 文件 = 文本头（UTF-8、LF、逐行 "key value"）+ 一行 "---" + 原始 .erbc 字节
//! ```
//!
//! 补丁体只做容器级结构校验（`rusera_vm_ir::container::parse`：magic/版本/段表/标志位自洽），
//! **不做整段解码**：补丁里的指令下标是绝对下标（base + 新增），单独 decode 必然越出自身
//! 范围，会把合法补丁误判成坏产物（`PatchArtifacts.kt:25-35`）。整段解码与拼接后线性自检
//! 归 legacy 叠加链（runtime `w28_l3_legacy_patch`）与程序级链接器。
//!
//! 生产替代关系：legacy `.patch` 二进制叠加链（本模块 + `ProgramOverlay`）是旧 ModPatchLoader
//! 路径；现生产 Mod 分发走 ERBM manifest + `linker`/`program_module_linker` 程序级链接，
//! 本模块保留给旧补丁文件读取与身份校验。
//!
//! 语义锚：`PatchArtifacts.kt:44-176`（read/of/write/checkAgainst/sha256）；
//! 头编解码在 [`crate::header`]（`PatchHeader.kt`）。

use crate::error::PatchError;
use crate::header::{self, PatchBaseIdentity, PatchHeader, PatchIdentityMismatch};
use rusera_vm_ir::container;

/// 补丁产物：文本头 + 内嵌 `.erbc` 体（内部副本，外部拿不到可改写引用）。
#[derive(Debug, Clone, PartialEq)]
pub struct PatchArtifacts {
    header: PatchHeader,
    body: Vec<u8>,
}

impl PatchArtifacts {
    /// 补丁文本头（只读）。
    pub fn header(&self) -> &PatchHeader {
        &self.header
    }

    /// 补丁体字节数（= 内嵌 `.erbc` 字节数）。
    pub fn body_size(&self) -> usize {
        self.body.len()
    }

    /// 补丁体副本（内嵌的完整 `.erbc` 容器）。
    pub fn body_bytes(&self) -> Vec<u8> {
        self.body.clone()
    }

    /// 序列化成补丁文件字节：文本头（UTF-8、LF）+ 原始 `.erbc` 字节。
    /// 确定性：头按固定序编码，体原样字节 ⇒ 同模型两次调用逐字节相同。
    /// 锚：`PatchArtifacts.kt:63-69`。
    pub fn write(&self) -> Result<Vec<u8>, PatchError> {
        let head = self.header.encode()?;
        let mut out = Vec::with_capacity(head.len() + self.body.len());
        out.extend_from_slice(head.as_bytes());
        out.extend_from_slice(&self.body);
        Ok(out)
    }

    /// 身份校验（不变量 I3）：逐项比对 7 个 base 读数，不符返回全部差异（不短路）。
    /// 锚：`PatchArtifacts.kt:76-78` + `PatchHeader.kt:540-572`。
    pub fn check_against(
        &self,
        base: &PatchBaseIdentity,
    ) -> Result<(), Vec<PatchIdentityMismatch>> {
        self.header.check_against(base)
    }

    /// 写侧入口：头 + 补丁体 → 产物（**先校验体**，I8「写完立刻读回」左移到构造期）。
    /// 锚：`PatchArtifacts.kt:86-92`。
    pub fn of(header: PatchHeader, body: Vec<u8>) -> Result<Self, PatchError> {
        require_container(&body)?;
        Ok(Self { header, body })
    }

    /// 读侧入口：补丁文件字节 → 产物。全或无：头解析失败、`---` 缺失、体缺失/截断/
    /// 不是 `.erbc` 容器都在返回对象之前报错（I5）。锚：`PatchArtifacts.kt:102-107`。
    pub fn read(bytes: &[u8]) -> Result<Self, PatchError> {
        let parsed = header::parse(bytes)?;
        let body = bytes
            .get(parsed.body_offset..)
            .ok_or_else(|| {
                PatchError::header("补丁产物", "头结束偏移越界：补丁体缺失或截断")
            })?
            .to_vec();
        require_container(&body)?;
        Ok(Self {
            header: parsed.header,
            body,
        })
    }

    /// 编译器摘要（`compiler` 字段写侧口径）。
    /// 对齐 Kotlin `PatchArtifacts.kt:110-114`（`Version.NAME + " " + Version.VERSION`）；
    /// 该字段仅用于「这份补丁是谁编的」定位、读侧不校验内容（非身份闸），Rust 侧用 crate
    /// 版本占位，不复制 Kotlin `Version` 常量以免跨语言版本漂移。
    pub fn compiler_summary() -> String {
        format!("rusera-vm-patch {}", env!("CARGO_PKG_VERSION"))
    }

    /// 字节的 SHA-256，**小写十六进制**（`base-sha256` 字段口径）。
    /// 锚：`PatchArtifacts.kt:122-123`（Kotlin 走 `HashingPort`；Rust 侧委托共享 `rusera_vm_types::sha256`
    /// 单一实现，不再保留本 crate 副本）。
    pub fn sha256_hex(bytes: &[u8]) -> String {
        rusera_vm_types::sha256::sha256_hex(bytes)
    }
}

/// 取 `Program` 的 base 身份读数（只读；字段对应 `PatchArtifacts.kt:163-176` 表）。
///
/// 调用方手里有 base `program.erbc` 字节时把其 SHA-256 传入（64 位小写十六进制）；
/// `Program` 模型本身不记哈希。
pub fn patch_base_identity(
    instruction_count: i32,
    function_count: i32,
    statement_count: i32,
    string_count: i32,
    long_count: i32,
    expr_count: i32,
    sha256: &str,
) -> Result<PatchBaseIdentity, PatchError> {
    if !header::is_lower_hex_sha256(sha256) {
        return Err(PatchError::header(
            "base-sha256",
            format!(
                "base sha256 必须是 {} 位小写十六进制：{sha256:?}",
                header::SHA256_HEX_LENGTH
            ),
        ));
    }
    Ok(PatchBaseIdentity {
        instruction_count,
        function_count,
        statement_count,
        string_count,
        long_count,
        expr_count,
        sha256: sha256.to_string(),
    })
}

/// 补丁体容器级校验：空体 ⇒ 缺体；其余走 ir 权威头解析（magic/版本/段表/标志位）。
/// 锚：`PatchArtifacts.kt:131-142`（Kotlin 调 `ErbcReader.probe`）。
fn require_container(body: &[u8]) -> Result<(), PatchError> {
    if body.is_empty() {
        return Err(PatchError::header(
            "补丁体",
            format!(
                "补丁体缺失：补丁体必须是一份完整的 .erbc（至少 {} 字节），实为 0 字节",
                container::HEADER_BYTES
            ),
        ));
    }
    container::parse(body).map_err(|e| {
        PatchError::header(
            "补丁体",
            format!(
                "补丁体不是结构自洽的 .erbc 容器：{}",
                container::message_of(&e)
            ),
        )
    })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusera_vm_ir::program::{FuncInfo, Inst, Program};

    fn minimal_erbc() -> Vec<u8> {
        let prog = Program {
            version: 1,
            strings: vec!["S".to_string().into()],
            constants: vec![],
            exprs: None,
            stmts: None,
            functions: vec![FuncInfo {
                name: "F".to_string().into(),
                entry_pc: 0,
                arity: 0,
                slot_count: 1,
                labels: vec![],
                param_names: vec![],
            }],
            entry_function: 0,
            global_slots: 0,
            code: vec![Inst::new(23, -1, 0, 0)].into(),
            lines: None,
            call_args: vec![],
        };
        prog.encode().expect("最小 v1 erbc 可编码")
    }

    fn minimal_header() -> PatchHeader {
        PatchHeader {
            base_instruction_count: 1,
            base_function_count: 1,
            base_statement_count: 0,
            base_string_count: 1,
            base_long_count: 0,
            base_expr_count: 0,
            base_sha256: "0".repeat(64),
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
        }
    }

    #[test]
    fn sha256_matches_known_vectors() {
        assert_eq!(
            PatchArtifacts::sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            PatchArtifacts::sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        // 56 字节正好跨 padding 两块的经典向量。
        assert_eq!(
            PatchArtifacts::sha256_hex(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
        // 多完整块（1,000,000 × 'a'）验证压缩迭代状态跨块连续。
        assert_eq!(
            PatchArtifacts::sha256_hex(&vec![b'a'; 1_000_000]),
            "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0"
        );
    }

    #[test]
    fn write_read_roundtrip_preserves_body_and_header() {
        let body = minimal_erbc();
        let artifacts = PatchArtifacts::of(minimal_header(), body.clone()).unwrap();
        let bytes = artifacts.write().unwrap();
        let reread = PatchArtifacts::read(&bytes).unwrap();
        assert_eq!(reread.body_bytes(), body);
        assert_eq!(reread.header().entry_function, "F");
        assert_eq!(reread.body_size(), body.len());
    }

    #[test]
    fn read_rejects_bad_body_and_missing_marker() {
        // 合法头 + 坏体（magic 不对）。
        let mut h = minimal_header();
        h.base_sha256 = PatchArtifacts::sha256_hex(b"base");
        let head = h.encode().unwrap();
        let mut bad = head.into_bytes();
        bad.extend_from_slice(b"XXXX-not-erbc");
        assert!(PatchArtifacts::read(&bad).is_err());
        // 连头都不是。
        assert!(PatchArtifacts::read(b"no header here").is_err());
    }

    #[test]
    fn check_against_reports_mismatch_and_ok() {
        let artifacts = PatchArtifacts::of(minimal_header(), minimal_erbc()).unwrap();
        let good = patch_base_identity(1, 1, 0, 1, 0, 0, &"0".repeat(64)).unwrap();
        assert!(artifacts.check_against(&good).is_ok());
        let bad = patch_base_identity(99, 1, 0, 1, 0, 0, &"0".repeat(64)).unwrap();
        let mismatches = artifacts.check_against(&bad).unwrap_err();
        assert!(mismatches.iter().any(|m| m.field == "base-instructions"));
        // 非法 sha 长度在构造期拒。
        assert!(patch_base_identity(1, 1, 0, 1, 0, 0, "abc").is_err());
    }
}
