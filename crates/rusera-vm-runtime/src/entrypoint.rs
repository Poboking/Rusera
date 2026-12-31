//! 运行入口、分片推进、执行结果错误与映像交叉校验。
//!
//! 公共函数由根模块 re-export；实现只显式导入所需执行面与适配类型。

use crate::fmt;
use crate::program;
use crate::AdaptedImage;
use crate::AdapterError;
use crate::ConsoleDelta;
use crate::DeferredGap;
use crate::FlatStmtSource;
use crate::FnId;
use crate::ImageCheckReport;
use crate::KernelExec;
use crate::ParamNameCheck;
use crate::PrintKind;
use crate::Program;
use crate::ProgramImage;
use crate::StmtIdx;

/// `deferred` 的顺序由 `lower_program_inner` 的发射循环保证非递减（`stmt` 随发射递增）。
pub(crate) fn deferred_gap_at(deferred: &[DeferredGap], stmt: StmtIdx) -> Option<&DeferredGap> {
    debug_assert!(
        deferred.windows(2).all(|w| w[0].stmt <= w[1].stmt),
        "deferred gaps must be sorted by stmt for binary search"
    );
    let idx = deferred.partition_point(|g| g.stmt < stmt);
    deferred.get(idx).filter(|g| g.stmt == stmt)
}

pub(crate) fn deferred_gap_info(deferred: &[DeferredGap], stmt: StmtIdx) -> Option<(u32, &str)> {
    deferred_gap_at(deferred, stmt).map(|g| (g.pc, g.what.as_str()))
}

/// 把控制台增量转成金标准 `events.jsonl` 行（`seq` 取 exec 控制台序号；空文本块不落事件）。
pub fn console_event_lines(delta: &ConsoleDelta) -> Vec<String> {
    let mut out = Vec::new();
    for chunk in &delta.chunks {
        match chunk.kind {
            PrintKind::Newline => {
                out.push(format!("{{\"seq\":{},\"kind\":\"newline\"}}", chunk.seq));
            }
            PrintKind::Text => {
                if chunk.text.is_empty() {
                    continue;
                }
                let mut hex = String::with_capacity(chunk.text.units().len() * 4);
                for u in chunk.text.units() {
                    let lo = (u & 0x00FF) as u8;
                    let hi = (u >> 8) as u8;
                    hex.push_str(&format!("{lo:02x}{hi:02x}"));
                }
                out.push(format!(
                    "{{\"seq\":{},\"kind\":\"print\",\"utf16le_hex\":\"{hex}\"}}",
                    chunk.seq
                ));
            }
        }
    }
    out
}

/// Typed failure returned by [`run_entry_typed`] / [`run_entry_id_typed`].
#[derive(Debug, Clone, PartialEq)]
pub enum RunEntryError {
    BudgetExhausted {
        max_steps: u64,
    },
    Call(rusera_vm_exec::CallError),
    Step(rusera_vm_exec::CallError),
    Aborted {
        steps: u64,
    },
    Suspended {
        name: String,
        awaiting: rusera_vm_exec::Awaiting,
        steps: u64,
    },
    NoProgress {
        name: String,
        steps: u64,
    },
    EntryOutOfRange {
        entry: FnId,
        function_count: u32,
    },
}

impl fmt::Display for RunEntryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BudgetExhausted { max_steps } => write!(f, "step budget {max_steps} exhausted"),
            Self::Call(error) => write!(f, "call_function: {error}"),
            Self::Step(error) => write!(f, "step: {error}"),
            Self::Aborted { steps } => write!(f, "aborted after {steps} steps"),
            Self::Suspended {
                name,
                awaiting,
                steps,
            } => write!(
                f,
                "entry `{name}` suspended awaiting {awaiting:?} after {steps} steps"
            ),
            Self::NoProgress { name, steps } => write!(
                f,
                "entry `{name}` made zero instruction progress after {steps} steps"
            ),
            Self::EntryOutOfRange {
                entry,
                function_count,
            } => write!(
                f,
                "entry function id {entry} out of range 0..{function_count}"
            ),
        }
    }
}

impl std::error::Error for RunEntryError {}

/// 跑一个已适配映像的入口函数直到 `Returned`（分片调用 `step`），保留结构化失败原因。
pub fn run_entry_typed(
    kernel: &mut KernelExec<AdaptedImage>,
    name: &str,
    max_steps: u64,
    slice: u64,
) -> Result<(i64, u64), RunEntryError> {
    if max_steps == 0 {
        return Err(RunEntryError::BudgetExhausted { max_steps });
    }
    let slice = slice.max(1);
    let mut out = kernel
        .call_function(name, slice.min(max_steps), 0)
        .map_err(RunEntryError::Call)?;
    let mut used = 0u64;
    loop {
        match &out.kind {
            rusera_vm_exec::YieldKind::Returned { has_value, int } => {
                let value = if *has_value { *int } else { 0 };
                return Ok((value, used.saturating_add(out.executed)));
            }
            rusera_vm_exec::YieldKind::Aborted => {
                return Err(RunEntryError::Aborted { steps: used })
            }
            rusera_vm_exec::YieldKind::BudgetExhausted { executed } => {
                used = used.saturating_add(*executed);
                if used >= max_steps {
                    return Err(RunEntryError::BudgetExhausted { max_steps });
                }
                if *executed == 0 {
                    return Err(match kernel.awaiting() {
                        Some(awaiting) => RunEntryError::Suspended {
                            name: name.to_string(),
                            awaiting,
                            steps: used,
                        },
                        None => RunEntryError::NoProgress {
                            name: name.to_string(),
                            steps: used,
                        },
                    });
                }
                let left = (max_steps - used).min(slice);
                out = kernel.step(left, 0).map_err(RunEntryError::Step)?;
            }
        }
    }
}

/// String-returning compatibility wrapper for existing CLI/example callers.
pub fn run_entry(
    kernel: &mut KernelExec<AdaptedImage>,
    name: &str,
    max_steps: u64,
    slice: u64,
) -> Result<(i64, u64), String> {
    run_entry_typed(kernel, name, max_steps, slice).map_err(|error| error.to_string())
}

/// 按函数表下标启动入口（例如 [`AdaptedImage::entry_function_id`]）。
///
/// 下标先经已适配函数表校验，再取该下标的函数名交给 `KernelExec::call_function`。
/// `KernelExec` 目前只公开按名字调用，因此名字查找仍留在 exec 内；这里不再由调用方
/// 假定入口名是 `MAIN`。待 exec 提供按 [`FnId`] 调用的入口后，可删去这层名字桥。
pub fn run_entry_id_typed(
    kernel: &mut KernelExec<AdaptedImage>,
    entry: FnId,
    max_steps: u64,
    slice: u64,
) -> Result<(i64, u64), RunEntryError> {
    let name = {
        let image = kernel.image();
        let count = image.flat().function_count();
        if entry >= count {
            return Err(RunEntryError::EntryOutOfRange {
                entry,
                function_count: count,
            });
        }
        image.flat().func(entry).name.clone()
    };
    run_entry_typed(kernel, &name, max_steps, slice)
}

/// String-returning compatibility wrapper around [`run_entry_id_typed`].
pub fn run_entry_id(
    kernel: &mut KernelExec<AdaptedImage>,
    entry: FnId,
    max_steps: u64,
    slice: u64,
) -> Result<(i64, u64), String> {
    run_entry_id_typed(kernel, entry, max_steps, slice).map_err(|error| error.to_string())
}

// ============================== 交叉校验 ==============================

pub(crate) fn verify_against_image<'a>(
    prog: &Program<'a>,
    image: &ProgramImage,
    img_call_args: &[program::CallSite<'a>],
) -> Result<ImageCheckReport, AdapterError> {
    let img_code = image.code();
    if img_code.len() != prog.code.len() {
        return Err(AdapterError::ImageMismatch(format!(
            "code len image={} program={}",
            img_code.len(),
            prog.code.len()
        )));
    }
    for (i, (a, b)) in img_code.iter().zip(prog.code.iter()).enumerate() {
        if a.op != b.op || a.a != b.a || a.b != b.b || a.c != b.c {
            let (aop, aa, ab, ac) = (a.op, a.a, a.b, a.c);
            let (bop, ba, bb, bc) = (b.op, b.a, b.b, b.c);
            return Err(AdapterError::ImageMismatch(format!(
                "code[{i}] image=({aop},{aa},{ab},{ac}) program=({bop},{ba},{bb},{bc})"
            )));
        }
    }
    if image.constants() != prog.constants.as_slice() {
        return Err(AdapterError::ImageMismatch(format!(
            "constants image={} program={}",
            image.constants().len(),
            prog.constants.len()
        )));
    }
    if image.entry_function() != prog.entry_function {
        return Err(AdapterError::ImageMismatch(format!(
            "entry_function image={} program={}",
            image.entry_function(),
            prog.entry_function
        )));
    }
    if image.global_slots() != prog.global_slots {
        return Err(AdapterError::ImageMismatch(format!(
            "global_slots image={} program={}",
            image.global_slots(),
            prog.global_slots
        )));
    }
    if image.functions().len() != prog.functions.len() {
        return Err(AdapterError::ImageMismatch(format!(
            "functions image={} program={}",
            image.functions().len(),
            prog.functions.len()
        )));
    }
    let mut checks = ImageCheckReport {
        raw_bytes_len: image.raw_bytes().len(),
        functions: Vec::with_capacity(prog.functions.len()),
        call_args_sites: img_call_args.len(),
        call_args_args: img_call_args.iter().map(|s| s.args.len()).sum(),
    };
    for (i, (im, pf)) in image
        .functions()
        .iter()
        .zip(prog.functions.iter())
        .enumerate()
    {
        if im.name != pf.name.as_ref()
            || im.entry_pc != pf.entry_pc
            || im.arity != pf.arity
            || im.slot_count != pf.slot_count
        {
            return Err(AdapterError::ImageMismatch(format!(
                "function[{i}] image=({},{},{},{}) program=({},{},{},{})",
                im.name,
                im.entry_pc,
                im.arity,
                im.slot_count,
                pf.name,
                pf.entry_pc,
                pf.arity,
                pf.slot_count
            )));
        }
        if im.param_names != pf.param_names {
            return Err(AdapterError::ImageMismatch(format!(
                "function[{i}] param_names image={:?} program={:?}",
                im.param_names, pf.param_names
            )));
        }
        let image_param_count = im.param_count();
        let decoded_param_count = pf.arity.max(0) as usize;
        if image_param_count != decoded_param_count {
            return Err(AdapterError::ImageMismatch(format!(
                "function[{i}] param_count image={} program={}",
                image_param_count, decoded_param_count
            )));
        }
        checks.functions.push(ParamNameCheck {
            function: pf.name.to_string(),
            image_param_count,
            decoded_param_count,
            param_names: im.param_names.clone(),
        });
    }
    if img_call_args != prog.call_args.as_slice() {
        let first_diff = img_call_args
            .iter()
            .zip(prog.call_args.iter())
            .position(|(a, b)| a != b);
        return Err(AdapterError::ImageMismatch(format!(
            "call_args image sites={} args={} program sites={} args={} first_diff_site={first_diff:?}",
            img_call_args.len(),
            checks.call_args_args,
            prog.call_args.len(),
            prog.call_args.iter().map(|s| s.args.len()).sum::<usize>()
        )));
    }
    Ok(checks)
}
