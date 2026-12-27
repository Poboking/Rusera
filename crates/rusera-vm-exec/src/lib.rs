//! rusera-vm-exec —— Emuera 兼容内核执行器：`KernelExec` 状态机、250 槽派发及 W19–W29
//! 扩展语句/表达式、数据表、调用帧、存档桥与系统变量仓储。
//!
//! 所有权归属 WAVE-18 lane `k0-exec`；冻结面见 `docs/agent/CONTRACT-RUST-KERNEL.md` §2.4/§4.3。
//! 单线程设计：`KernelExec` 不实现 `Sync` 共享（内部仅 `abort_flag` 是原子，供宿主跨线程置位）。
#![forbid(unsafe_code)]

mod call;
mod chara_template;
mod console_retention;
mod data;
mod data_print;
mod dispatch;
mod error;
mod expr;
mod getvar;
pub mod keyword;
mod flow;
mod form_render;
mod global_save;
mod html_line;
pub mod ledger;
mod real_format;
mod source;
mod sysvar;
pub use sysvar::{PseudoVarId, SysVars};
pub mod wait;
mod vm;

// ===== W19 新模块声明预留段（只在本 lane 标记行下方追加本 lane 的 `mod w19_lN...;`）=====
mod console_statements;
//
mod wait_statements;
//
mod try_call;
//
//
mod long_statements;
//
//
//
// ===== W19 新模块声明预留段 end =====
// ===== W20 新模块声明预留段（只在本 lane 标记行下方追加本 lane 的 `mod w20_lN...;`） =====
// [W20-L1]
mod game_save;
mod save_statements;
pub use game_save::{GameSave, GameSaveError, GameSaveFailure};
/// W28-L2：RESETDATA 的 EM 保存池/会话级复位钩子（session/host 注入）。
pub use data::ResetDataHook;
//
//
// [W20-L2]
//
//
// [W20-L3]
pub(crate) mod clearline_skip;
//
//
// [W20-L5]
//
//
// ===== W20 新模块声明预留段（只在本 lane 标记行下方追加本 lane 的 `mod w20_lN...;`） end =====
// ===== 新模块声明预留段（只在本 lane 标记行下方追加本 lane 的 `mod w21_lN...;`） =====
// [W21-L4]
mod extended_statements;
//
// [W21-L5]
mod unbound_ref;
// [W22-L5] 未绑定 REF 故障文案格式化（供集成测试断言 C# 对齐形状）；旧名保留一版兼容。
pub use unbound_ref::{format_empty_ref_message, w21_l5_format_empty_ref_message};

// 兼容旧模块路径（保留一版）：并发收尾中的旧引用可继续解析，新代码只走语义模块。
#[doc(hidden)]
pub(crate) mod w19_l4 {
    pub(crate) use crate::long_statements::*;
}
#[doc(hidden)]
pub(crate) mod w20_l1 {
    pub(crate) use crate::save_statements::*;
}
//
//
// ===== W21 新模块声明预留段（只在本 lane 标记行下方追加本 lane 的 `mod w21_lN...;`） end =====

// ===== W27-L1 Flow/异常/调用族 dispatch 台账（RETURNF/RETURNFORM/CALLSHARP 新 handler） =====
mod flow_statements;

// ===== W25-L1 Kotlin proc/stmt 批量移植（wave/w25-l1，契约 CONTRACT-RUST-KERNEL-W25.md §L1）=====
mod begin_proc;
pub use begin_proc::{
    BeginKeywordError, BeginType, EchoInputMode, FunctionExitKind, FunctionProbe, LineIdentityIds,
    SystemStateCode,
};

mod system_state_graph;
pub use system_state_graph::{
    IllegalSystemTransition, StateNode, StateTransition, SystemStateGraph,
};
mod engine_policy;
pub use engine_policy::{
    EngineFunctionPolicy, ForensicsLabels, ForensicsLayout, NestedChannelProbe,
};
mod script_screen;
pub use script_screen::{ScriptPixels, ScriptScreenState};
mod nested_hook;
pub use nested_hook::{decode_nested_hook_args, HookCallArg, NestedHookArgs};
mod statement_probe;
pub use statement_probe::{
    StatementExecutionCounter, StatementProbe, StmtOutcome, NO_STMT_INDEX,
};
mod stub_table;
pub use stub_table::{FunctionNameSource, StubTable};
mod dating_forensics;
pub use dating_forensics::{dating_forensics, dating_forensics_disabled, DatingForensics, ForensicsVariableReader};
mod engine_stamp;
pub use engine_stamp::{parse_engine_stamp, EngineStampRead, StampTargetInfo, ASSET_NAME as ENGINE_STAMP_ASSET_NAME, SCHEMA_VERSION as ENGINE_STAMP_SCHEMA_VERSION};
mod sysvar_bootstrap;
pub use sysvar_bootstrap::{
    filter_erb_function_dim_declarations, is_discarded_erb_dim_source, is_unresolved_constant,
    system_save_in_binary_from, parse_bool_literal, BootstrapFailure, RawDeclaration as SysvarRawDeclaration,
    ERB_FUNCTION_DIM_REASON, GLOBAL_REF_DECL_REASON, INVALID_SHARP_REASON,
};
mod func_meta;
pub use func_meta::{FunctionTable, NestedHookTarget, ProcFuncMeta, TargetKind};
mod console_begin_host;
pub use console_begin_host::{
    script_version_text, BeginConsoleSink, BeginInputPort, BeginWaitKind, ConsoleBeginHost,
    GameBaseData, ShopHostModelPort, SkipStateSlot,
};
mod begin_flow;
pub use begin_flow::{
    BeginCallPort, BeginFlow, BeginFlowMemory, BeginHost, BeginHostConsole, BeginHostInput,
    BeginHostLifecycle, BeginHostSave, BeginHostShop, BeginHostTrain, BlockerKind, FlowBlocker,
    StateStep, AUTO_SAVE_SLOT, INVALID_VALUE_TEXT,
};
mod begin_calls;
pub use begin_calls::{KernelBeginCalls, KernelBeginCallsSnapshot};
// BeginFlow 状态机的步结果枚举与 vm::StepOutcome（内核 yield 结构体）同名，别名导出避免冲突。
pub use begin_flow::StepOutcome as BeginStepOutcome;

// ===== W26-L4：core/expr 余件（Token 模型 + Operator 文本反查；expr/Token.kt、expr/Operator.kt）=====
// L35-P3-1 复核（2026-12-27）：全仓零生产调用方；仅模块自测保留（cfg(test)），撤公开导出。
#[cfg(test)]
mod expr_tokens;

// ===== W27-L4：Input 族 + WAIT/INITRAND/INPUTMOUSEKEY 台账补齐（dispatch 真实挂槽）=====
mod input_statements;

// ===== W26-L4：core/sem 余件（PRINT_ABL/TALENT/MARK/EXP/PALAM 字符串化；sem/PrintCharaData.kt）=====
mod print_chara_data;
pub use print_chara_data::{
    character_data_string, character_param_string, CharaDataError, CharaDataFamily, CharaDataReader,
    OOR_CHARA_MESSAGE,
};

// ===== W27-L2：Display 渲染/样式/工具提示族（BAR/HTML island/背景图/PRINT_* 等，经 W19Long 载体）=====
mod display;
// ===== W27-L3：语句槽 dispatch 台账 Rust 化（Variable/数组/角色表族，复用 W19Long 站点）=====
mod variable_slots;
// L35-P3-1 复核（2026-12-27）：函数种类/宏名播种 helper 全仓无生产调用方（仅 variable_slots
// 自测）；生产 EXISTFUNCTION/ENUMMACRO 数据源接线属 session 装配面，当前 helper 收 cfg(test)、
// 不对外导出。
// ===== W27-L5：Other/系统/调试族语句槽（QUIT 家族/SKIPLOG/FORCEKANA/UPDATECHECK/训练/DUMPRAND/SETBGMVOLUME）=====
mod system_statements;
pub use system_statements::{QuitRequest, TrainEvent, TrainKind};

// ===== W28-L4：proc 余件第二批（RETURNFORM 整数列表 / 场景边界端口 / BootHosts 纯件）=====
mod runtime_int_list;
pub use runtime_int_list::{
    parse_runtime_int_list_with, split_runtime_int_segments, RuntimeIntEvalError, RuntimeIntExprEvaluator,
};
mod scene_gate;
pub use scene_gate::{SceneChangeBoundaryPort};
mod boot_hosts;
pub use boot_hosts::{
    decode_with_detected_encoding, detect_bom, has_prefix, relativize_under_base, DetectedBom,
    TextCharset, TextCodecPort,
};
// L35-P3-1 复核（2026-12-27）：expandRuntimeForm 缓存/解析端口全仓零生产调用方；
// 仅模块自测保留（cfg(test)），撤公开导出。
#[cfg(test)]
mod runtime_form;
// W28-L4 第五批：kernel→host 注入缝（CharaDisplay/AsyncCall 端口 + dispatch 包装）。
// L35-P3-1（2026-12-27）：PNG 出堆无 exec 生产 producer，已删除 PngPayloadPort/spill_png_payload。
mod kernel_ports;
pub use kernel_ports::{AsyncCallPort, CharaDisplayPort};

pub use error::CallError;
pub use global_save::{GlobalSave, SAVE_GLOBAL_ERROR_TEXT};
pub use wait::{split_sequence_segments, truncate_utf16, WaitSpec};
pub use ledger::{
    ledger, ledger_summary, ledger_tsv, unregistered_statement_names, Coverage, LedgerRow,
    LedgerSummary,
};
// W27-L5 收口审计探针：M0 派发槽真实挂槽判定（函数指针 ≠ h_unsupported 哨兵）。
pub use dispatch::{statement_slot_wired, wired_slot_ops};
pub use real_format::{format_real, format_real_units};
pub use form_render::{
    render_conv, render_conv_i64, render_conv_i64_budgeted, render_conv_i64_with_strlen,
    render_yen_at, yen_at_selects_false,
};
pub use source::{
    CallArgSpec, CallExprRec, ExprIdx, ExprRec, FnId, Form, FormIdx, FormPiece, FlatImage,
    FlatImageCheckpoint, PrepareError,
    FlatStmtSource, ArrayShiftSite, ArrayRemoveSite, ArraySortSite, SwapSite, W21L4Site,
    FlatSourceCode, FlatSourceValues, FlatSourceCalls, FlatSourceTables,
    FlatSourceVars, FlatSourceDiag, FlatSourceHooks, FlatSourceDelegate,
    DynVarRec, FormExprPiece, FuncMeta, NamedVar, NamedVarLookup, NamedVarTable,
    ParamDefault, ParamSlot, ParamTarget, ProgramBuilder, ProgramBuilderMark, SetArrayRec, VarSetRec, SplitRec, Site, VarDims, StmtIdx, VarRef,
    ForRec, SwitchCase, NO_DST, NO_EXPR, TAIL_CALL_DST, ExprVarRef, KeywordVarLookup, KeywordVarMeta, GapNeutral,
};
pub use keyword::{
    relation_keyword_route, KeywordTable, KeywordTables, RelationKeywordRoute,
    RELATION_GATED_KEYWORDS, RELATION_ROUTED_KEYWORDS,
};
pub use vm::{
    Alignment, Awaiting, ConsoleChunk, ConsoleDelta, DataItem, ExecConfig, ExecStats, ExtendedYield,
    GapHit, GapSource, KernelExec, OomReport, PrintKind, RefTarget, StepOutcome, YieldKind,
    MAX_CALL_DEPTH, GameBaseConsts,
};
pub use console_retention::{
    ConsoleRetentionStats, DEFAULT_CONSOLE_RETENTION_CHUNKS, MIN_CONSOLE_RETENTION_CHUNKS,
};

/// 公开的 opcode 常量（测试与上层适配器使用）。
pub use source::{
    COP_ADD, COP_DIV, COP_MUL, COP_SUB, EXPR_ADD, EXPR_AND, EXPR_ARG_INT, EXPR_ARG_STR,
    EXPR_BIT_AND, EXPR_BIT_NOT, EXPR_BIT_OR, EXPR_BIT_XOR, EXPR_DIV, EXPR_EQ, EXPR_FLOAT,
    EXPR_FUNC_CALL, EXPR_GE, EXPR_GLOBAL_INT, EXPR_GLOBAL_STR, EXPR_GT, EXPR_INT, EXPR_LE, EXPR_LOCAL_INT,
    EXPR_LOCAL_STR, EXPR_LT, EXPR_MOD, EXPR_MUL, EXPR_NAND, EXPR_NE, EXPR_NEG, EXPR_NOR,
    EXPR_NOT, EXPR_OR, EXPR_SAFE_ADD, EXPR_SAFE_DIV, EXPR_SAFE_MOD, EXPR_SAFE_MUL, EXPR_SAFE_NEG,
    EXPR_SAFE_SUB, EXPR_SHL, EXPR_SHR, EXPR_STR, EXPR_STR_ADD, EXPR_STR_MUL, EXPR_SUB, EXPR_GLOBAL_REAL,
    EXPR_SYSTEM_COUNT, EXPR_TERNARY, EXPR_XOR, EXPR_DEC, EXPR_DEC_AFTER, EXPR_INC, EXPR_INC_AFTER,
    EXPR_ARG_ERROR, EXPR_KEYWORD_INDEX, EXPR_KIND_COUNT, EXPR_REF_ARG, EXPR_REF_ARG_VALUE, OP_ADD_ASSIGN, OP_ASSIGN, OP_BRANCH, OP_BREAK, OP_CALL,
    EXPR_FORM, FORM_PIECE_CURLY, FORM_PIECE_PERCENT, FORM_PIECE_TEXT, FORM_PIECE_YEN_AT,
    OP_CALLFORM, OP_CONTINUE, OP_COUNT, OP_DATA, OP_DATALIST, OP_DIV_ASSIGN, OP_DO, OP_FOR, OP_GAP, OP_GOTO,
    OP_JUMP, OP_JUMP_IF_FALSE, OP_LOOP, OP_MUL_ASSIGN, OP_NEXT, OP_NOP, OP_PRINT, OP_PRINTFORM,
    OP_PRINTV, OP_RESETDATA, OP_RESTART, OP_RETURN, OP_STRDATA, OP_SUB_ASSIGN, OP_SWITCH,
    OP_CALL_TYPED, OP_WAIT_INPUT, OP_WAIT_TIME, OP_WEND, OP_WHILE, SITE_ASSIGN, SITE_BREAK, SITE_CALL,
    SITE_CALLFORM, SITE_CALL_TYPED, OP_CLEARLINE, OP_SET_COLOR, OP_RESET_COLOR, OP_THROW,
    OP_ASSERT, OP_ALIGNMENT, OP_REDRAW, SITE_CLEARLINE, SITE_SET_COLOR, SITE_RESET_COLOR,
    SITE_THROW, SITE_ASSERT, SITE_ALIGNMENT, SITE_REDRAW,
    OP_LOAD_GLOBAL, OP_SAVE_GLOBAL, SITE_LOAD_GLOBAL, SITE_SAVE_GLOBAL,
    OP_STOP_BGM, OP_STOP_SOUND, SITE_STOP_BGM, SITE_STOP_SOUND,
    OP_SET_TEXT_BG, SITE_SET_TEXT_BG,
    OP_VARSET, SITE_VARSET,
    OP_CALL_BY_NAME, SITE_CALL_BY_NAME, OP_BIT, SITE_BIT, OP_SPLIT, SITE_SPLIT,
    OP_FONT_STYLE, SITE_FONT_STYLE, OP_HTML_PRINT, SITE_HTML_PRINT, OP_CUSTOM_DRAWLINE, SITE_CUSTOM_DRAWLINE,
    OP_ADDCHARA, SITE_ADD_CHARA, OP_BEGIN, SITE_BEGIN, OP_CVARSET, SITE_CVAR_SET,
    OP_PRINT_BUTTON, SITE_PRINT_BUTTON,
    OP_SET_FONT, SITE_SET_FONT,
    OP_STRLEN_FORM, SITE_STRLEN_FORM,
    OP_PRINT_DATA, SITE_PRINT_DATA,
    // ===== W19 再导出预留段（只在本 lane 标记行下方追加本 lane 新增的 OP_/SITE_/EXPR_ 常量）=====
    OP_SKIP_DISP, OP_NOSKIP, OP_END_NOSKIP,
    SITE_SKIP_DISP, SITE_NO_SKIP, SITE_END_NO_SKIP,
    OP_PRINT_PLAIN, OP_REUSE_LAST_LINE, OP_PRINT_FORMS, OP_SET_COLOR_BY_NAME,
    SITE_PRINT_PLAIN, SITE_REUSE_LAST_LINE, SITE_PRINT_FORMS, SITE_SET_COLOR_BY_NAME,
    //
    OP_TWAIT, OP_AWAIT, SITE_TWAIT, SITE_AWAIT,
    //
    OP_CALL_TYPED_TRY, SITE_CALL_TYPED_TRY,
    //
    //
    OP_ARRAY_COPY, OP_ARRAY_SHIFT, OP_ARRAY_REMOVE, OP_SWAP, OP_ARRAY_SORT, OP_W19_LONG,
    SITE_ARRAY_COPY, SITE_ARRAY_SHIFT, SITE_ARRAY_REMOVE, SITE_SWAP, SITE_ARRAY_SORT,
    SITE_W19_LONG,
    //
    //
    //
    // ===== W19 再导出预留段 end =====
    // ===== W20 再导出预留段（只在本 lane 标记行下方追加本 lane 新增的 OP_/SITE_/EXPR_ 常量） =====
    // [W20-L1]
    OP_SAVE_DATA, OP_LOAD_DATA, OP_SAVE_LOAD_GAME, OP_RESET_GLOBAL, OP_SAVE_VAR, OP_LOAD_VAR,
    OP_DEL_DATA,
    SITE_SAVE_DATA, SITE_LOAD_DATA, SITE_SAVE_LOAD_GAME, SITE_RESET_GLOBAL, SITE_SAVE_VAR, SITE_SAVE_VAR_LIST,
    SITE_LOAD_VAR, SITE_DEL_DATA,
    //
    //
    // [W20-L2]
    EXPR_LOCAL_REAL, VAR_LOCAL_FLOAT,
    //
    //
    // [W20-L3]
    //
    //
    // [W20-L5]
    //
    //
    // ===== W20 再导出预留段（只在本 lane 标记行下方追加本 lane 新增的 OP_/SITE_/EXPR_ 常量） end =====
    // ===== 再导出预留段（只在本 lane 标记行下方追加本 lane 新增的 OP_/SITE_/EXPR_ 常量） =====
    // [W21-L4]
    OP_W21_L4, SITE_W21_L4,
    //
    // [W21-L5]
    //
    //
    // ===== W21 再导出预留段（只在本 lane 标记行下方追加本 lane 新增的 OP_/SITE_/EXPR_ 常量） end =====

    // [W27-L1] Flow/异常/调用族新增 OP（复用既有 Site，无新 SITE_ 标签）。
    OP_RETURNF, OP_RETURNFORM, OP_CALLSHARP, OP_LOADCHARA, OP_SAVECHARA,

    SITE_INPUT, INPUT_KIND_NUMBER, INPUT_KIND_TEXT, INPUT_KIND_TNUMBER, INPUT_KIND_TTEXT,
    INPUT_KIND_ANYVALUE, INPUT_KIND_MOUSEKEY,
    SITE_CONTINUE, SITE_COMPOUND, SITE_DATA, SITE_DATAFORM, SITE_DATALIST, SITE_DO, SITE_ENDLIST,
    SITE_GOTO, SITE_JUMP, SITE_JUMP_IF_FALSE, SITE_LOOP, SITE_NONE, SITE_PRINT, SITE_PRINTFORM,
    SITE_PRINTV, SITE_RESETDATA, SITE_RESTART, SITE_RETURN, SITE_STRDATA,
    SWITCH_ELSE, SWITCH_EQ_INT, SWITCH_EQ_STR, SWITCH_RANGE_INT,
    VAR_ARG_INT, VAR_ARG_STR, VAR_GLOBAL_INT, VAR_GLOBAL_STR, VAR_LOCAL_INT, VAR_LOCAL_STR,
    VAR_SYSTEM_COUNT,
};
