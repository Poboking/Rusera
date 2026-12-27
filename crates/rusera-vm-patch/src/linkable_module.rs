//! 链接输入契约（移植 `core/patch/LinkableModule.kt`，M2-1 ABI-4）。
//!
//! 未链接的 `.erbc` 容器形态在进链接器前由容器读取方展开成本 trait 的三样数据 + 一个
//! 签名查询；链接器只消费本 trait，不读容器字节、不碰 IO。
//!
//! - [`LinkableModule::program_bases`]：**零基线**模块编译产物六基线（全 0）；带基线补丁
//!   窗口走 `ProgramOverlay` 直拼路，两条路不许混；
//! - [`ModuleCandidateSource::functions`]：与模块函数表同序同长的运行期元数据，
//!   `index` 为模块内 0 基稠密下标；
//! - [`ModuleCandidateSource::signature_hash_of`]：完整签名指纹，未知键/未导出 = 空串。
//!
//! 语义锚：`LinkableModule.kt:47-101`（接口 + `validate` 三判据）。

use crate::link_candidate_assembler::{CandidateMeta, ModuleCandidateSource};

/// 统一复用 IR 的唯一六基线拥有者（含负值/4字对齐校验）；本 crate 不再维护无校验副本。
pub use rusera_vm_ir::program_base::ProgramBase as ProgramBases;

/// 链接输入形状病态（零基线不符 / 元数据与函数表不同长 / 下标非稠密）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkableModuleError(pub String);

impl std::fmt::Display for LinkableModuleError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}
impl std::error::Error for LinkableModuleError {}

/// 程序级链接器消费的模块契约（Kotlin `interface LinkableModule` 的 Rust 投影）。
///
/// 继承 [`ModuleCandidateSource`] 获得候选装配只读面；本 trait 追加零基线与函数表长度
/// 两个程序形态判据。kernel 侧实现（runtime 桥接 `rusera_vm_ir::program::Program`）
/// runtime/程序级链接器实现该契约；本 crate 已依赖 rusera-vm-ir，但 DTO/trait 面不持 kernel 类型。
pub trait LinkableModule: ModuleCandidateSource {
    /// 模块编译产物六基线（零基线模块必须全 0）。
    fn program_bases(&self) -> ProgramBases;

    /// 模块编译产物函数表条数（与 [`ModuleCandidateSource::functions`] 同长）。
    fn program_function_count(&self) -> usize;

    /// 形状校验（链接器入口与容器读取方共用的 fail-closed 判据）。
    ///
    /// 1. 六基线全 0（带基线补丁窗口走 ProgramOverlay 直拼路）；
    /// 2. `functions` 与程序函数表同长；
    /// 3. `functions[i].index == i` 稠密 0 基。
    ///
    /// 锚：`LinkableModule.kt:76-100`。
    fn validate(&self) -> Result<(), LinkableModuleError> {
        let pkg = self.package_id();
        let b = self.program_bases();
        if b != ProgramBases::NONE {
            return Err(LinkableModuleError(format!(
                "模块 [{pkg}] 的编译产物不是零基线形态（codeBase={} statementBase={} stringBase={} longBase={} exprBase={} functionBase={}）——链接器只收零基线 Module；带基线补丁窗口走 ProgramOverlay 直拼路",
                b.code_base, b.statement_base, b.string_base, b.long_base, b.expr_base, b.function_base
            )));
        }
        let fns = self.functions();
        if fns.len() != self.program_function_count() {
            return Err(LinkableModuleError(format!(
                "模块 [{pkg}] 的 functions（{} 条）与编译产物函数表（{} 条）不同长——FuncMeta 与函数记录必须一一对应",
                fns.len(),
                self.program_function_count()
            )));
        }
        for (i, meta) in fns.iter().enumerate() {
            if meta.index != i as i32 {
                return Err(LinkableModuleError(format!(
                    "模块 [{pkg}] 的 functions[{i}].index={} 不是模块内 0 基稠密下标（期望 {i}；空洞或重复会让链接后的函数窗口重叠）",
                    meta.index
                )));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct MockModule {
        pkg: String,
        bases: ProgramBases,
        fns: Vec<CandidateMeta>,
        program_fn_count: usize,
    }

    impl ModuleCandidateSource for MockModule {
        fn package_id(&self) -> &str {
            &self.pkg
        }
        fn functions(&self) -> &[CandidateMeta] {
            &self.fns
        }
        fn declared_override(&self, _key: &str) -> bool {
            false
        }
        fn signature_hash_of(&self, _key: &str) -> String {
            String::new()
        }
    }

    impl LinkableModule for MockModule {
        fn program_bases(&self) -> ProgramBases {
            self.bases
        }
        fn program_function_count(&self) -> usize {
            self.program_fn_count
        }
    }

    fn dense_fns(n: usize) -> Vec<CandidateMeta> {
        (0..n)
            .map(|i| CandidateMeta::new(i as i32, format!("F{i}"), format!("f{i}")))
            .collect()
    }

    #[test]
    fn valid_zero_baseline_module_passes() {
        let m = MockModule {
            pkg: "mod".into(),
            bases: ProgramBases::NONE,
            fns: dense_fns(2),
            program_fn_count: 2,
        };
        assert!(m.validate().is_ok());
    }

    #[test]
    fn nonzero_baseline_rejected() {
        let m = MockModule {
            pkg: "mod".into(),
            bases: ProgramBases {
                code_base: 4,
                ..ProgramBases::NONE
            },
            fns: dense_fns(1),
            program_fn_count: 1,
        };
        assert!(m.validate().is_err());
    }

    #[test]
    fn length_mismatch_and_non_dense_index_rejected() {
        let m = MockModule {
            pkg: "mod".into(),
            bases: ProgramBases::NONE,
            fns: dense_fns(2),
            program_fn_count: 3,
        };
        assert!(m.validate().is_err());

        let mut bad = dense_fns(2);
        bad[1].index = 5;
        let m2 = MockModule {
            pkg: "mod2".into(),
            bases: ProgramBases::NONE,
            fns: bad,
            program_fn_count: 2,
        };
        assert!(m2.validate().is_err());
    }
}
