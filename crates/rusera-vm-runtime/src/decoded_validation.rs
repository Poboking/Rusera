//! r10 余账（r9 #2）：让 ir `Program::decode` 产物也能跑 patch 的装载/链接期边界预检。
//!
//! ir 不反向依赖 patch；runtime 同时依赖二者，故在此加薄适配器把 decoded `Program`
//! 转成 `link_validation` 的只读视图。**不接入 `AdaptedImage` 主装载链**：真实语料的
//! 历史哨兵/宽松编码不应被新增严格闸误杀；本入口供内存 e2e、调试工具与后续 session
//! 装载显式调用。语义权威：Kotlin `ProgramOverlay.kt:287`（checkPoolIndexBounds）、
//! `ErbcReader.kt:282`（requireJumpTargets）。

use rusera_vm_ir::program::{FuncInfo, Program};
use rusera_vm_patch::link_validation::{
    check_pool_index_bounds, require_jump_targets, JumpFunctionLike, LinkValidationError,
    PoolBoundsView,
};

/// ir [`FuncInfo`] → patch [`JumpFunctionLike`]。trait 与 type 均非 runtime 本地，
/// 按 orphan 规则用本地包装类型实现；校验只读标签 pc，经 `label_len`/`label_pc`
/// 直接借用 IR 标签表，零 String 分配、不物化 `(String,i32)` 中间列表。
struct IrFuncJump<'a> {
    func: &'a FuncInfo<'a>,
}

impl<'a> IrFuncJump<'a> {
    fn new(func: &'a FuncInfo<'a>) -> Self {
        Self { func }
    }
}

impl JumpFunctionLike for IrFuncJump<'_> {
    fn name(&self) -> &str {
        self.func.name.as_ref()
    }

    fn entry_pc(&self) -> i32 {
        self.func.entry_pc
    }

    fn label_pcs(&self) -> &[(String, i32)] {
        // 校验器已改走下面的零拷贝覆盖方法；保留所需 trait 方法但不物化任何标签文本。
        &[]
    }

    fn label_len(&self) -> usize {
        self.func.labels.len()
    }

    fn label_pc(&self, index: usize) -> Option<i32> {
        self.func.labels.get(index).map(|(_, pc)| *pc)
    }
}

/// 对 decoded [`Program`] 依次跑池引用判界与跳转目标归属（对齐链接器出口级严格度）。
///
/// `allow_call_sentinels`：`true` 放行 `_CALL.a` 负哨兵（模块级未解析外部导入相位）；
/// 独立 decoded 产物 / 拼接完成产物传 `false`（残留负哨兵即拒）。
pub fn validate_decoded_program(
    prog: &Program<'_>,
    allow_call_sentinels: bool,
) -> Result<(), LinkValidationError> {
    let mut code_words: Vec<i32> = Vec::with_capacity(prog.code.len() * 4);
    for inst in &prog.code {
        code_words.extend_from_slice(&[inst.op, inst.a, inst.b, inst.c]);
    }
    let view = PoolBoundsView {
        code_words: &code_words,
        function_count: prog.functions.len(),
        constant_count: prog.constants.len(),
        string_count: prog.strings.len(),
        expr_count: prog.exprs.as_ref().map(|p| p.nodes.len()).unwrap_or(0),
        statement_count: prog.stmts.as_ref().map(|p| p.stmts.len()).unwrap_or(0),
    };
    check_pool_index_bounds(&view, allow_call_sentinels)?;

    let funcs: Vec<IrFuncJump<'_>> = prog.functions.iter().map(IrFuncJump::new).collect();
    require_jump_targets(&code_words, &funcs)?;
    Ok(())
}

/// 内存装载入口：`Program::decode` 后立即跑 [`validate_decoded_program`]（r10 余账收口）。
///
/// 供 session/l4 内存 e2e 与调试工具一次性「解码 + 严检」；**不接入
/// [`AdaptedImage`] 主装载链**：真实语料每次装载额外全量扫描数百万指令有成本，且模块
/// 链接相位已由 `program_module_linker` 三阶段校验覆盖。
#[derive(Debug)]
pub enum DecodeValidateError {
    /// 容器/段解码失败（`Program::decode` 原文）。
    Decode(String),
    /// 解码成功但池引用/跳转归属预检失败。
    Validation(LinkValidationError),
}

impl std::fmt::Display for DecodeValidateError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DecodeValidateError::Decode(m) => write!(f, "program decode failed: {m}"),
            DecodeValidateError::Validation(e) => write!(f, "program validation failed: {e}"),
        }
    }
}
impl std::error::Error for DecodeValidateError {}

/// 解码 erbc 字节并跑 [`validate_decoded_program`]；`allow_call_sentinels` 相位语义同该函数。
pub fn decode_validated_program<'a>(
    bytes: &'a [u8],
    allow_call_sentinels: bool,
) -> Result<Program<'a>, DecodeValidateError> {
    let prog = rusera_vm_ir::program::decode(bytes).map_err(DecodeValidateError::Decode)?;
    validate_decoded_program(&prog, allow_call_sentinels)
        .map_err(DecodeValidateError::Validation)?;
    Ok(prog)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusera_vm_ir::program::Inst;
    use std::borrow::Cow;

    fn base_program(code: Vec<Inst>, strings: Vec<&'static str>) -> Program<'static> {
        Program {
            version: 1,
            strings: strings.into_iter().map(Cow::Borrowed).collect(),
            constants: Vec::new(),
            exprs: None,
            stmts: None,
            functions: vec![FuncInfo {
                name: Cow::Borrowed("MAIN"),
                entry_pc: 0,
                arity: 0,
                slot_count: 0,
                labels: Vec::new(),
                param_names: Vec::new(),
            }],
            entry_function: 0,
            global_slots: 0,
            code: code.into(),
            lines: None,
            call_args: Vec::new(),
        }
    }

    #[test]
    fn decoded_program_pool_oob_rejected() {
        // op26 PRINT 字符串槽 a=99 越界（仅 1 条串）。
        let prog = base_program(
            vec![Inst::new(26, 99, 1, 0), Inst::new(23, -1, 0, 0)],
            vec!["P"],
        );
        let err = validate_decoded_program(&prog, false).expect_err("string oob rejected");
        assert!(err.0.contains("字符串"), "{}", err.0);
    }

    #[test]
    fn decoded_program_jump_oob_rejected() {
        // 函数区间 [0,2)（code 2 条）；_JUMP(19) rel=50 → 目标 51 越界。
        let prog = base_program(
            vec![Inst::new(19, 50, 0, 0), Inst::new(23, -1, 0, 0)],
            Vec::new(),
        );
        let err = validate_decoded_program(&prog, false).expect_err("jump oob rejected");
        assert!(err.0.contains("跳转目标"), "{}", err.0);
    }

    #[test]
    fn decoded_program_valid_passes() {
        // PRINT + RET：无跳转、无越界引用。
        let prog = base_program(
            vec![Inst::new(26, 0, 1, 0), Inst::new(23, -1, 0, 0)],
            vec!["P"],
        );
        validate_decoded_program(&prog, false).expect("valid program");
    }

    #[test]
    fn decode_validated_roundtrip_ok() {
        let prog = base_program(
            vec![Inst::new(26, 0, 1, 0), Inst::new(23, -1, 0, 0)],
            vec!["P"],
        );
        let bytes = prog.encode().expect("encode");
        let decoded = decode_validated_program(&bytes, false).expect("decode + validate");
        assert_eq!(decoded.code.len(), 2);
        assert_eq!(decoded.strings.len(), 1);
    }

    #[test]
    fn decode_validated_garbage_is_decode_error() {
        let err = decode_validated_program(b"not-an-erbc-container", false)
            .expect_err("bad container rejected at decode");
        assert!(matches!(err, DecodeValidateError::Decode(_)));
    }

    #[test]
    fn ir_jump_adapter_lends_labels_without_materializing_strings() {
        let dyn_op = rusera_vm_tables::opcode_by_name("_JUMP_DYN").expect("_JUMP_DYN opcode") as i32;
        let mut prog = base_program(
            vec![Inst::new(dyn_op, 0, 0, 0), Inst::new(23, -1, 0, 0)],
            Vec::new(),
        );
        prog.functions[0].labels = vec![(Cow::Borrowed("target"), 1)];
        let view = IrFuncJump::new(&prog.functions[0]);
        assert!(
            view.label_pcs().is_empty(),
            "不物化 owned (String,i32) 中间 Vec"
        );
        assert_eq!(view.label_len(), 1);
        assert_eq!(view.label_pc(0), Some(1));
        assert_eq!(view.label_pc(1), None);
        validate_decoded_program(&prog, false).expect("JUMP_DYN target=label[0].pc=1 in range");

        prog.code[0] = Inst::new(dyn_op, 9, 0, 0);
        let err = validate_decoded_program(&prog, false).expect_err("dynamic label index OOB");
        assert!(
            err.0.contains("共 1 个标签"),
            "overridden label_len drives diagnostics: {}",
            err.0
        );
    }
}
