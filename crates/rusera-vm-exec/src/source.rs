//! 平铺语句源模型与运行期镜像。
//!
//! `rusera-vm-ir::ProgramImage` 是编译产物层；本文件的 [`FlatStmtSource`] + [`FlatImage`]
//! 是 exec 执行器实际消费的扁平内存镜像，覆盖 M0 至 W29 的语句/表达式/变量表。
//! `ProgramBuilder` 用于运行期降级与合成夹具；[`FlatImage::encode`] 的 ERIM v1 编解码只服务
//! 可静态表示的旧式子集，内存态多变体站点会由 `encode` 显式拒绝，不再静默写残缺镜像。
#![forbid(unsafe_code)]

use std::collections::{BTreeMap, HashMap};

pub type StmtIdx = u32;
pub type ExprIdx = u32;
pub type FnId = u32;
pub type FormIdx = u32;

pub const NO_EXPR: ExprIdx = u32::MAX;
pub const NO_DST: u32 = u32::MAX;
/// 尾调标记：Site::CallTyped 的 dst 槽位用此哨兵表示 `_CALL`/`_CALL_BY_NAME` 的
/// JUMP 位（原地替换当前帧，返回值直达当前帧的调用者）。真实帧槽数远小于该值。
pub const TAIL_CALL_DST: u32 = u32::MAX - 1;

/// canonical 250 槽派发表长度；exec 内部 lowering 另分配 241..243 与 255 等扩展编号。
pub const OP_COUNT: usize = 250;

// ---- M0 opcodes ----
pub const OP_NOP: u8 = 0;
pub const OP_ASSIGN: u8 = 1;
pub const OP_ADD_ASSIGN: u8 = 2;
pub const OP_SUB_ASSIGN: u8 = 3;
pub const OP_MUL_ASSIGN: u8 = 4;
pub const OP_DIV_ASSIGN: u8 = 5;
pub const OP_JUMP: u8 = 6;
pub const OP_JUMP_IF_FALSE: u8 = 7;
pub const OP_CALL: u8 = 8;
pub const OP_CALLFORM: u8 = 9;
pub const OP_RETURN: u8 = 10;
pub const OP_PRINT: u8 = 11;
pub const OP_PRINTV: u8 = 12;
pub const OP_PRINTFORM: u8 = 13;
// M3a 控制流 / 等待（opcode 14..=22；250 槽表其余位置仍为 UnsupportedStatement）。
pub const OP_BRANCH: u8 = 14;
pub const OP_WHILE: u8 = 15;
pub const OP_WEND: u8 = 16;
pub const OP_FOR: u8 = 17;
pub const OP_NEXT: u8 = 18;
pub const OP_SWITCH: u8 = 19;
pub const OP_WAIT_INPUT: u8 = 20;
pub const OP_WAIT_TIME: u8 = 21;
// M3a2: BREAK/CONTINUE (target is fixed by the emitter into Site; the executor does not rebuild lexical structure).
pub const OP_BREAK: u8 = 22;
pub const OP_CONTINUE: u8 = 23;
// M3b: DO/LOOP/RESTART/GOTO + DATA/DATALIST/STRDATA/RESETDATA（DO 是 ENDIF 行 36 的别名，无自身 250 行槽位）。
pub const OP_DO: u8 = 24;
pub const OP_LOOP: u8 = 25;
pub const OP_RESTART: u8 = 26;
pub const OP_GOTO: u8 = 27;
pub const OP_DATA: u8 = 28;
pub const OP_DATALIST: u8 = 29;
pub const OP_STRDATA: u8 = 30;
pub const OP_RESETDATA: u8 = 31;
/// A1：带形参表绑定的调用（对应 `Site::CallTyped`）。
pub const OP_CALL_TYPED: u8 = 32;
/// A3：CLEARLINE —— 从控制台尾部删除最近 N 个逻辑行（`EmueraConsole.cs:2999-3051`）。
pub const OP_CLEARLINE: u8 = 33;
/// A3：SETCOLOR / SETBGCOLOR。
pub const OP_SET_COLOR: u8 = 34;
/// A3：RESETCOLOR / RESETBGCOLOR。
pub const OP_RESET_COLOR: u8 = 35;
/// A3：THROW。
pub const OP_THROW: u8 = 36;
/// A3：ASSERT。
pub const OP_ASSERT: u8 = 37;
/// A3：ALIGNMENT。
pub const OP_ALIGNMENT: u8 = 38;
/// A3：REDRAW。
pub const OP_REDRAW: u8 = 39;
/// A3：LOADGLOBAL（`FunctionIdentifier.cs:1815-1834`）。
pub const OP_LOAD_GLOBAL: u8 = 40;
/// A3：SAVEGLOBAL（`FunctionIdentifier.cs:1801-1813`）。
pub const OP_SAVE_GLOBAL: u8 = 41;
/// A3：STOPBGM（`FunctionIdentifier.cs:2706-2718`）。
pub const OP_STOP_BGM: u8 = 42;
/// A3：STOPSOUND（`FunctionIdentifier.cs:2654-2676`）。
pub const OP_STOP_SOUND: u8 = 43;
/// 4.981 上游：TEXT_BGC_ON / TEXT_BGC_OFF（正文区背景色；无 1.824 对应物，
/// Kotlin `StatementExecutor.kt:611-626` / `GraphicsSink.kt:215-232`）。
pub const OP_SET_TEXT_BG: u8 = 44;
/// VARSET 整变量/区间赋值（`Site::VarSet`；Kotlin `execVarSetFlat`）。
pub const OP_VARSET: u8 = 45;
/// W12：`_CALL_BY_NAME` 运行期按名解析调用（`Site::CallByName`）。
pub const OP_CALL_BY_NAME: u8 = 46;
/// SETBIT/CLEARBIT/INVERTBIT 单次位操作（`Site::Bit`，Kotlin `execBit`）。
pub const OP_BIT: u8 = 47;
/// SPLIT 语句（`Site::Split`，Kotlin `execSplit`/`execSplitFlat`）。
pub const OP_SPLIT: u8 = 48;
/// FONTSTYLE/FONTBOLD/FONTITALIC/FONTREGULAR（`Site::FontStyle`）。
pub const OP_FONT_STYLE: u8 = 49;
/// `HTML_PRINT`（`Site::HtmlPrint`）。
pub const OP_HTML_PRINT: u8 = 50;
/// `CUSTOMDRAWLINE` / `DRAWLINEFORM`（`Site::CustomDrawLine`）。
pub const OP_CUSTOM_DRAWLINE: u8 = 51;
/// ADDCHARA / ADDSPCHARA 等角色表语句。
pub const OP_ADDCHARA: u8 = 52;
/// BEGIN / FORCE_BEGIN（切换 BEGIN 入口；表达式为入口标签名）。
pub const OP_BEGIN: u8 = 53;
/// CVARSET（角色变量跨角色批量写）。
pub const OP_CVARSET: u8 = 54;
/// PRINTBUTTON / PRINTBUTTONC / PRINTBUTTONLC（按钮文本 + 可选按钮值）。
pub const OP_PRINT_BUTTON: u8 = 55;
/// SETFONT（C# `Process.cs:1531-1534`；Kotlin `StatementExecutor.kt:515-518`）：
/// 求字符串后写控制台字体名状态；空串恢复宿主默认字体（`EmueraConsole.cs:2826-2836`）。
pub const OP_SET_FONT: u8 = 56;
/// STRLEN / STRLENFORM / STRLENU / STRLENFORMU（C# `FunctionIdentifier.cs:699-729`；
/// Kotlin `StatementExecutor.kt:859-868`）：求字符串/Form 文本长度写 `RESULT[0]`；
/// `unicode` 为真取 UTF-16 码元数（U 后缀），否则取界面语言码页字节数（默认 CP932）。
pub const OP_STRLEN_FORM: u8 = 57;
/// PRINTDATA / PRINTDATAL / PRINTDATAW / PRINTDATAD / PRINTDATAK 家族
/// （C# `FunctionIdentifier.cs:270-319`；Kotlin `StatementExecutor.kt:1833-1892`）：
/// 从数据表随机选组逐行打印，L/W 后缀尾换行（W 再等键），可选把选中下标写目标变量。
pub const OP_PRINT_DATA: u8 = 58;

// ===== W19 OP 预留段（区间见 docs/agent/CONTRACT-RUST-KERNEL-W19.md；只在本 lane 标记行下方追加本 lane 的 OP_ 常量）=====
// OP 59..=78
/// W19-L1 SKIPDISP x：`skipPrint = (x != 0)`，并写 `RESULT:0 = 1/0`。
/// 锚：Kotlin `StatementExecutor.kt:1043-1048`；C# `Process.cs:1587-1594`。
pub const OP_SKIP_DISP: u8 = 59;
/// W19-L1 NOSKIP：保存当前 skipPrint 后清零。
/// 锚：Kotlin `StatementExecutor.kt:1049-1053`；C# `Process.cs:1595-1602`。
pub const OP_NOSKIP: u8 = 60;
/// W19-L1 ENDNOSKIP：恢复 NOSKIP 保存的 skipPrint。
/// 锚：Kotlin `StatementExecutor.kt:1054-1057`；C# `Process.cs:1603-1613`。
pub const OP_END_NOSKIP: u8 = 61;
/// W19-L1 PRINTPLAIN / PRINTPLAINFORM：求值字符串后无样式纯文本输出（不换行）。
/// 锚：Kotlin `StatementExecutor.kt:398-407`（`printPlain`，复位 useUserStyle/useSetColorStyle）。
pub const OP_PRINT_PLAIN: u8 = 62;
/// W19-L1 REUSELASTLINE：求值字符串作为临时行输出（替换最后一行的宿主显示语义待接）。
/// 锚：Kotlin `StatementExecutor.kt:459-462`；C# `FunctionIdentifier.cs:668-681`。
pub const OP_REUSE_LAST_LINE: u8 = 63;
/// W19-L1 PRINTFORMS/L/W：外层字符串求值后运行期二次 FORM 解析（当前先按求值串原样输出，
/// 二次解析待运行期表达式重入端口，见 w19_l1.rs KDoc）。
/// 锚：Kotlin `StatementExecutor.kt:3099-3101`（`ctx.runtimeForm`）；C# `FunctionIdentifier.cs:203-209`。
pub const OP_PRINT_FORMS: u8 = 64;
/// W19-L1 SETCOLORBYNAME：颜色名经 COLOR_FROMNAME 解析为 RGB 后设前景色。
/// 锚：Kotlin `StatementExecutor.kt:485-488`（`colorByName` → `setForeColor`）；C# `Process.cs:1440-1454`。
pub const OP_SET_COLOR_BY_NAME: u8 = 65;
//
//
// OP 79..=86
/// TWAIT(198)：限时等待（第2参 0=EnterKey 提交即走/超时照走；非0=Void 仅超时），不写 RESULT。
pub const OP_TWAIT: u8 = 79;
/// AWAIT(11)：display 类帧让出/限时睡眠（可选毫秒参；缺省 -1=不睡只让出，合法 0..=10000）。
pub const OP_AWAIT: u8 = 80;
//
// OP 87..=94
/// W19-L3 P0-5：`_CALL` 带 TRY 位（flags 0x80000000）的静态调用。语义与
/// [`OP_CALL_TYPED`] 同源（Kotlin `Vm.kt:2179-2201` 静态 `_CALL` 不读 bit31，
/// 已解析目标运行期惰性）；仅在被调下标越界（未定义）且 is_try 时吞掉并写 0。
pub const OP_CALL_TYPED_TRY: u8 = 87;
//
//
// OP 95..=118
/// P0-4 ARRAYCOPY（tag23 SP_COPY_ARRAY；两参为数组名表达式，exec 按名解析后逐格复制）。
pub const OP_ARRAY_COPY: u8 = 95;
/// P0-4 ARRAYSHIFT（tag14 SP_ARRAY_SHIFT；`Site::ArrayShift`）。
pub const OP_ARRAY_SHIFT: u8 = 96;
/// P0-4 ARRAYREMOVE（tag13 SP_ARRAY_CONTROL；`Site::ArrayRemove`）。
pub const OP_ARRAY_REMOVE: u8 = 97;
/// P0-4 SWAP（tag41 SP_SWAP_VAR；`Site::Swap`）。
pub const OP_SWAP: u8 = 98;
/// P0-4 ARRAYSORT（tag15 SP_ARRAY_SORT；`Site::ArraySort`）。
pub const OP_ARRAY_SORT: u8 = 99;
/// P0-7 长尾小语句族合并站点（`Site::W19Long`，kind 见 `w19_l4.rs`）。
pub const OP_W19_LONG: u8 = 100;
//
// OP 119..=140
//
//
// ===== W19 OP 预留段 end =====

// ===== W20 OP 预留段（区间见 docs/agent/CONTRACT-RUST-KERNEL-W20.md；只在本 lane 标记行下方追加本 lane 的 OP_ 常量） =====
// [W20-L1] OP 101..=124
/// W20-L1 SAVEDATA（`Site::SaveData`；C# `Process.cs:1327-1349`）。
pub const OP_SAVE_DATA: u8 = 101;
/// W20-L1 LOADDATA（`Site::LoadData`；C# `Process.cs:1841-1860`）。
pub const OP_LOAD_DATA: u8 = 102;
/// W20-L1 SAVEGAME/LOADGAME/SAVELOADGAME（`Site::SaveLoadGame`；C# `FunctionIdentifier.cs:2956-2980`）。
pub const OP_SAVE_LOAD_GAME: u8 = 103;
/// W20-L1 RESETGLOBAL（`Site::ResetGlobal`；C# `VariableEvaluator.cs:1348`）。
pub const OP_RESET_GLOBAL: u8 = 104;
/// W20-L1 SAVEVAR（`Site::SaveVar`；C# `VariableEvaluator.cs:2332-2408`）。
pub const OP_SAVE_VAR: u8 = 105;
/// W20-L1 LOADVAR（`Site::LoadVar`；C# `VariableEvaluator.cs:2332-2408`）。
pub const OP_LOAD_VAR: u8 = 106;
/// W20-L1 DELDATA（`Site::DelData`；C# `VariableEvaluator.cs:2687-2730`）。
pub const OP_DEL_DATA: u8 = 107;
//
//
// [W20-L2] OP 125..=154
//
//
// [W20-L3] OP 155..=189
//
//
// [W20-L5] OP 190..=219
//
//
// ===== W20 OP 预留段（区间见 docs/agent/CONTRACT-RUST-KERNEL-W20.md；只在本 lane 标记行下方追加本 lane 的 OP_ 常量） end =====
// ===== OP 预留段（区间见 docs/agent/CONTRACT-RUST-KERNEL-W21.md；只在本 lane 标记行下方追加本 lane 的 OP_ 常量） =====
// [W21-L4] OP 220..=239
/// W21-L4 Golden：12 条 no-fields 长尾语句 + opcode245 `_CALL_STR` 统一站点（`Site::W21L4`）。
pub const OP_W21_L4: u8 = 220;
//
// [W21-L5] OP 预留 240；241..=243 已由下方 W27-L1 Flow/异常调用族使用，244..=254 未分配。
// ===== W21 OP 预留段（区间见 docs/agent/CONTRACT-RUST-KERNEL-W21.md；只在本 lane 标记行下方追加本 lane 的 OP_ 常量） end =====

// ===== W27-L1 Flow/异常/调用族 OP（exec 内部 lowered 编号；canonical 槽名见 ledger.rs） =====
/// W27-L1 RETURNF（canonical 45）：浮点返回，`Site::Return` 承载数值表达式。
pub const OP_RETURNF: u8 = 241;
/// W27-L1 RETURNFORM（canonical 46）：FORM 串逗号整数表首项返回，`Site::Return` 承载串表达式。
pub const OP_RETURNFORM: u8 = 242;
/// W27-L1 CALLSHARP（canonical 135）：宿主 #SHARP 桥（无头默认静默跳过），`Site::CallByName` 承载常量名。
pub const OP_CALLSHARP: u8 = 243;
/// W20-L1 独立角色存档槽（runtime lower_stmt 直接分配；不再复用 W19Long kind2/3 包装）。
pub const OP_LOADCHARA: u8 = 244;
pub const OP_SAVECHARA: u8 = 245;

/// 降级哨兵：适配层遇到 M0 未映射的 erbc pc 时放入一条该 op 的语句，
/// 执行到它必须报 `UnsupportedStatement`（带 gap 原因），不是 `InvalidOpcode`。
pub const OP_GAP: u8 = 255;

// ---- 表达式 kind ----
pub const EXPR_INT: u8 = 0;
pub const EXPR_STR: u8 = 1;
pub const EXPR_LOCAL_INT: u8 = 2;
pub const EXPR_LOCAL_STR: u8 = 3;
pub const EXPR_ARG_INT: u8 = 4;
pub const EXPR_ARG_STR: u8 = 5;
pub const EXPR_GLOBAL_INT: u8 = 6;
pub const EXPR_GLOBAL_STR: u8 = 7;
pub const EXPR_ADD: u8 = 8;
pub const EXPR_SUB: u8 = 9;
pub const EXPR_MUL: u8 = 10;
pub const EXPR_DIV: u8 = 11;
pub const EXPR_MOD: u8 = 12;
pub const EXPR_EQ: u8 = 13;
pub const EXPR_NE: u8 = 14;
pub const EXPR_LT: u8 = 15;
pub const EXPR_LE: u8 = 16;
pub const EXPR_GT: u8 = 17;
pub const EXPR_GE: u8 = 18;
pub const EXPR_AND: u8 = 19;
pub const EXPR_OR: u8 = 20;
pub const EXPR_NOT: u8 = 21;
pub const EXPR_NEG: u8 = 22;
// M3a 表达式：安全算术、位运算、浮点/字符串拼接、三目。
pub const EXPR_SAFE_ADD: u8 = 23;
pub const EXPR_SAFE_SUB: u8 = 24;
pub const EXPR_SAFE_MUL: u8 = 25;
pub const EXPR_SAFE_DIV: u8 = 26;
pub const EXPR_SAFE_MOD: u8 = 27;
pub const EXPR_SAFE_NEG: u8 = 28;
pub const EXPR_NAND: u8 = 29;
pub const EXPR_NOR: u8 = 30;
pub const EXPR_XOR: u8 = 31;
pub const EXPR_BIT_AND: u8 = 32;
pub const EXPR_BIT_OR: u8 = 33;
pub const EXPR_BIT_XOR: u8 = 34;
pub const EXPR_BIT_NOT: u8 = 35;
pub const EXPR_SHL: u8 = 36;
pub const EXPR_SHR: u8 = 37;
pub const EXPR_FLOAT: u8 = 38;
pub const EXPR_STR_ADD: u8 = 39;
pub const EXPR_STR_MUL: u8 = 40;
pub const EXPR_TERNARY: u8 = 41;
pub const EXPR_SYSTEM_COUNT: u8 = 42;
// M3d：函数调用表达式（`rec.a` = `call_exprs` 下标；实参/调用名在附加表里）。
pub const EXPR_FUNC_CALL: u8 = 43;
// M3a-K4：自增/自减与关键字下标（flat 编码见各常量注释）。
/// 前缀自增：`a` = `VarRef::kind()`，`b` = 下标；返回**新值**（Kotlin `Unary(INCREMENT)`）。
pub const EXPR_INC: u8 = 44;
/// 前缀自减：同 `EXPR_INC`，返回**新值**（Kotlin `Unary(DECREMENT)`）。
pub const EXPR_DEC: u8 = 45;
/// 后缀自增：返回**旧值**（Kotlin `UnaryAfter(INCREMENT)`）。
pub const EXPR_INC_AFTER: u8 = 46;
/// 后缀自减：返回**旧值**（Kotlin `UnaryAfter(DECREMENT)`）。
pub const EXPR_DEC_AFTER: u8 = 47;
/// 关键字下标：`a` = `expr_str` 下标（变量名字符串池 id），
/// `b` = `expr_const` 偏移（槽 b = dim，槽 b+1 = keyword 表达式下标）。
/// Kotlin `KeywordIndexArg`（`expr/Expr.kt:556-602`）。
pub const EXPR_KEYWORD_INDEX: u8 = 48;
/// A2 系统变量读（整数）：`a` = `call_expr` 记录号（名字串 + 动态下标表达式表）。
pub const EXPR_SYS_INT: u8 = 49;
/// A2 系统变量读（字符串）：`a` = `call_expr` 记录号。
pub const EXPR_SYS_STR: u8 = 50;
/// `FormString` 表达式（`ExprNode::FormString`，`@"..."` 模板）：`a` =
/// `form_expr_pieces` 起始下标，`b` = 片段条数。语义锚：Kotlin
/// `expr/FormStringTerm.kt:70-142`、C# `StrForm.cs:45-96`。
pub const EXPR_FORM: u8 = 51;
/// 动态下标用户变量读（整数）：`a` = `dyn_vars` 记录号（基址种类/基槽/声明维度/下标表达式表），
/// 运行时逐维求值下标并按行主序展平（C# `VariableEvaluator.cs` 下标取值路径）。
pub const EXPR_DYN_INT: u8 = 52;
/// 动态下标用户变量读（字符串）：`a` = `dyn_vars` 记录号。
pub const EXPR_DYN_STR: u8 = 53;
/// W9-REF：REF 形参位的实参名字（`rec.a` = 变量名字符串池 id，`rec.b` = 0）。
/// 只作为 `CallArgSpec.expr` 出现在 REF 形参对应的调用点位置，由 exec 调用点处理器
/// 识别后按名解析为左值别名（不参与普通表达式求值）。
pub const EXPR_REF_ARG: u8 = 54;
/// `_CALL` 实参位的**延迟类型错误**：`rec.a` = 错误消息字符串池 id（由 runtime lowering 在
/// 降级期按被调名/实参序号拼好，锚 C# 4.981 `Process.CalledFunction.cs:174-198`
/// `CanNotConvertFloatToInt` / `CanNotConvertFloatToStr`、Kotlin `floatArgTypeError`）。
/// 只作为 `CallArgSpec.expr` 出现在「浮点实参送入整型/字符串形参」的位置，exec 调用点
/// 处理器在绑定期直接抛该消息（不参与普通表达式求值）。
pub const EXPR_ARG_ERROR: u8 = 55;
/// `_CALL_BY_NAME` 的裸变量实参：`a` = 变量名字符串池 id，`b` = 调用方值临时槽表达式。
/// 被调函数在运行期才解析，故同时携带「若形参为 REF 则按名绑定 / 否则求值 b」。
pub const EXPR_REF_ARG_VALUE: u8 = 56;
/// W17-L4 用户 FLOAT 全局变量读槽：`a` = Real 全局槽下标（`FlatImage::global_real_count`）。
/// 与整型通道分离：不新增 `VarRef` 变体（避免 L1 `call.rs` 穷尽匹配），读经
/// `KernelExec::read_global_real`，写经 `KernelExec::write_global_real` / 浮点赋值截断。
pub const EXPR_GLOBAL_REAL: u8 = 57;

// ===== W19 EXPR 预留段（只在本 lane 标记行下方追加本 lane 的 EXPR_ 常量）=====
// EXPR 59..=63
//
//
// EXPR 64..=68
//
//
// EXPR 69..=76
//
//
// EXPR 77..=88
//
//
// EXPR 89..=104
//
//
// ===== W19 EXPR 预留段 end =====

// ===== W20 EXPR 预留段（只在本 lane 标记行下方追加本 lane 的 EXPR_ 常量） =====
// [W20-L1] EXPR 58..=73
//
//
// [W20-L2] EXPR 74..=99
/// W20-L2 B5：函数帧私有 FLOAT 变量读槽（`a` = 帧内 `locals_float` 绝对槽下标）。
/// 与 W17 全局 REAL 通道同口径：不进 INT/STR 算术桶，读经 `KernelExec::read_local_real`，
/// 写经 `KernelExec::write_local_real` / `assign` 的 Real 臂。
pub const EXPR_LOCAL_REAL: u8 = 74;
//
//
// [W20-L3] EXPR 100..=129
//
//
// [W20-L5] EXPR 130..=149
//
//
// ===== W20 EXPR 预留段（只在本 lane 标记行下方追加本 lane 的 EXPR_ 常量） end =====
// ===== EXPR 预留段（只在本 lane 标记行下方追加本 lane 的 EXPR_ 常量） =====
// [W21-L4] EXPR 150..=154
//
//
// [W21-L5] EXPR 155..=159
/// [W21-L5] 未绑定函数体 REF 读表达式：exec 求值即 EmptyRefVar（无载荷）。
pub const EXPR_UNBOUND_REF: u8 = 155;
//
// ===== W21 EXPR 预留段（只在本 lane 标记行下方追加本 lane 的 EXPR_ 常量） end =====

/// W19：上限放宽到保留区之外（原 58）；解码校验只看 `kind >= EXPR_KIND_COUNT`。
pub const EXPR_KIND_COUNT: u8 = 160;

/// W17-L4 continue-on-gap：缺口在中性执行结果中的位置分类（记账与工具产物用）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GapNeutral {
    /// 语句位：整条未映射语句被跳过（无目标写，等价空语句）。
    Statement,
    /// 表达式结果位：缺口位于表达式求值位，中性结果为 0（数值）/空串。
    ExprResult,
    /// 调用返回位：缺口位于调用返回位，中性返回值为 0。
    CallReturn,
}

// ---- FormString 表达式片段 kind ----
/// 纯文本片段：`expr` = 字符串池下标（UTF-16 单元）。
pub const FORM_PIECE_TEXT: u8 = 0;
/// `{expr[,width[,LEFT|RIGHT]]}`：仅数值型；`expr` 值表达式、`width` 宽度表达式或 `NO_EXPR`。
pub const FORM_PIECE_CURLY: u8 = 1;
/// `%expr[,width[,LEFT|RIGHT]]%`：仅字符串型；`expr` 值表达式、`width` 宽度表达式或 `NO_EXPR`。
pub const FORM_PIECE_PERCENT: u8 = 2;
/// `\@cond?then#else\@`：`expr` 条件、`truthy`/`falsy` 分支（Str 槽表达式）。
pub const FORM_PIECE_YEN_AT: u8 = 3;
/// `form_expr_pieces` 单条磁盘字节数（kind u8 + align_left u8 + 2B pad + 4×u32）。
pub const FORM_EXPR_PIECE_BYTES: usize = 20;

// ---- 复合赋值 op ----
pub const COP_ADD: u8 = 1;
pub const COP_SUB: u8 = 2;
pub const COP_MUL: u8 = 3;
pub const COP_DIV: u8 = 4;

// ---- Site kind ----
pub const SITE_NONE: u8 = 0;
pub const SITE_ASSIGN: u8 = 1;
pub const SITE_COMPOUND: u8 = 2;
pub const SITE_JUMP: u8 = 3;
pub const SITE_JUMP_IF_FALSE: u8 = 4;
pub const SITE_CALL: u8 = 5;
pub const SITE_CALLFORM: u8 = 6;
pub const SITE_RETURN: u8 = 7;
pub const SITE_PRINT: u8 = 8;
pub const SITE_PRINTV: u8 = 9;
pub const SITE_PRINTFORM: u8 = 10;
pub const SITE_BRANCH: u8 = 11;
pub const SITE_WHILE: u8 = 12;
pub const SITE_WEND: u8 = 13;
pub const SITE_FOR: u8 = 14;
pub const SITE_NEXT: u8 = 15;
pub const SITE_SWITCH: u8 = 16;
pub const SITE_WAIT_INPUT: u8 = 17;
pub const SITE_WAIT_TIME: u8 = 18;
pub const SITE_BREAK: u8 = 19;
pub const SITE_CONTINUE: u8 = 20;
// M3b 站点
pub const SITE_DO: u8 = 21;
pub const SITE_LOOP: u8 = 22;
pub const SITE_RESTART: u8 = 23;
pub const SITE_GOTO: u8 = 24;
pub const SITE_DATA: u8 = 25;
pub const SITE_DATAFORM: u8 = 26;
pub const SITE_DATALIST: u8 = 27;
pub const SITE_ENDLIST: u8 = 28;
pub const SITE_STRDATA: u8 = 29;
pub const SITE_RESETDATA: u8 = 30;
/// A1：带形参表绑定的调用（`spec_start/spec_len` 指向 `call_arg_specs`）。
pub const SITE_CALL_TYPED: u8 = 31;
/// A3：CLEARLINE。
pub const SITE_CLEARLINE: u8 = 32;
/// A3：SETCOLOR / SETBGCOLOR。
pub const SITE_SET_COLOR: u8 = 33;
/// A3：RESETCOLOR / RESETBGCOLOR。
pub const SITE_RESET_COLOR: u8 = 34;
/// A3：THROW。
pub const SITE_THROW: u8 = 35;
/// A3：ASSERT。
pub const SITE_ASSERT: u8 = 36;
/// A3：ALIGNMENT。
pub const SITE_ALIGNMENT: u8 = 37;
/// A3：REDRAW。
pub const SITE_REDRAW: u8 = 38;
/// A3：LOADGLOBAL（结果写入 `dst`；C# `:1815-1834` 写 `RESULT[0]`）。
pub const SITE_LOAD_GLOBAL: u8 = 39;
/// A3：SAVEGLOBAL（无字段；C# `:1801-1813`）。
pub const SITE_SAVE_GLOBAL: u8 = 40;
/// A3：STOPBGM（无字段；C# `FunctionIdentifier.cs:2706-2718`）。
pub const SITE_STOP_BGM: u8 = 41;
/// A3：STOPSOUND（无字段；C# `FunctionIdentifier.cs:2654-2676`）。
pub const SITE_STOP_SOUND: u8 = 42;
/// 4.981 上游：TEXT_BGC_ON/OFF（rgb 表达式 + 不透明度表达式；`rgb < 0` = 关闭哨兵，
/// Kotlin `StatementExecutor.kt:611-626`）。
pub const SITE_SET_TEXT_BG: u8 = 43;
/// 批量赋值 `SET X:..., v1, v2, ...`（`ArgBody::SetArray` / `SP_SET_ARRAY`，tag 37）。
pub const SITE_SET_ARRAY: u8 = 44;
/// 4.981 调试输出 `DEBUGPRINT*`（`DEBUGPRINT/DEBUGPRINTL/DEBUGPRINTFORM/DEBUGPRINTFORML`）：
/// 模板求值后丢弃，不写控制台。生产 Kotlin 的 debug 通道为 `NoopDebugSink`
/// （`ExecContext.kt:225`）；C# 仅在 `Program.DebugMode` 时记录（`EmueraConsole.cs:2122-2126`，
/// 本移植 `debugMode` 恒 false：`ErbPreprocessor.kt:61` / `Symbols.kt:367`）。
pub const SITE_DEBUG_PRINT: u8 = 45;
/// A3 语句级 FORM 的 EXPR_FORM 形态（宽度/对齐、动态 YenAt、字面花括号见
/// `rusera-vm-runtime/src/stmt_print.rs`）用于 THROW：求值 `expr`（`EXPR_FORM`，
/// 非 `Str` 结果按 `eval_form` 口径报错），以展开后的字符串抛 `CodeErrorKind::Other`。
pub const SITE_THROWV: u8 = 46;
/// 同上用于 `DEBUGPRINTFORM*`：求值 `expr`（`EXPR_FORM`）后丢弃（不写控制台），错误照常传播。
pub const SITE_DEBUG_PRINTV: u8 = 47;
/// VARSET 整变量/区间赋值（`ArgTag::SP_VAR_SET`，U32x4）。
pub const SITE_VARSET: u8 = 48;
/// W12：`_CALL_BY_NAME` 运行期按名解析调用（`Site::CallByName`）。
pub const SITE_CALL_BY_NAME: u8 = 49;
/// SETBIT/CLEARBIT/INVERTBIT：对 `dst` 做一次位运算（`op` 1=置位 0=清位 2=取反）。
pub const SITE_BIT: u8 = 50;
/// SPLIT：把字符串按分隔串切分写入目标字符串数组，并可选写切分段数。
pub const SITE_SPLIT: u8 = 51;
/// 字体样式：mode 0=替换（`expr` 求值，缺省 0）、1=OR 粗体、2=OR 斜体、3=复位。
pub const SITE_FONT_STYLE: u8 = 52;
/// HTML_PRINT：expr 为字符串表达式，dst_kind 存 option（0/1）。
pub const SITE_HTML_PRINT: u8 = 53;
/// CUSTOMDRAWLINE / DRAWLINEFORM：expr 为画线字符串表达式。
pub const SITE_CUSTOM_DRAWLINE: u8 = 54;
/// INPUT / INPUTS / TINPUT / TINPUTS（数值/文本输入等待；`Site::Input`）。
pub const SITE_INPUT: u8 = 55;
/// ADDCHARA（角色表追加；expr 为 CSV 编号表达式）。
pub const SITE_ADD_CHARA: u8 = 56;
/// BEGIN（入口标签表达式）。
pub const SITE_BEGIN: u8 = 57;
/// CVARSET（角色变量批量写入；载荷复用 `varset_recs`，字段语义见 `Site::CVarSet`）。
pub const SITE_CVAR_SET: u8 = 58;
/// PRINTBUTTON / PRINTBUTTONC / PRINTBUTTONLC：text 为按钮文本，word 为按钮值（可 NO_EXPR），
/// align 0=普通、1=右对齐（C）、2=左对齐（LC）。
pub const SITE_PRINT_BUTTON: u8 = 59;
/// SETFONT：expr 为字体名表达式（字符串；空串=恢复默认字体）。
pub const SITE_SET_FONT: u8 = 60;
/// STRLENFORM：expr 为已求值字符串表达式（Form 经 EXPR_FORM 降级）；r[1] 为 unicode 标志。
pub const SITE_STRLEN_FORM: u8 = 61;
/// PRINTDATA 家族：r[1] 位掩码（bit0 newline / bit1 wait / bit2 is_d / bit3 is_k / bit4 has_dest），
/// r[2] 为 dest VarRef kind，r[8..12] 为 dest index。
pub const SITE_PRINT_DATA: u8 = 62;

// ===== W19 SITE 预留段（只在本 lane 标记行下方追加本 lane 的 SITE_ 常量）=====
// SITE 63..=84
/// W19-L1 SKIPDISP 站点：`expr` = 开关值表达式（求值后 `!= 0`）。
pub const SITE_SKIP_DISP: u8 = 63;
/// W19-L1 NOSKIP 站点（无载荷）。
pub const SITE_NO_SKIP: u8 = 64;
/// W19-L1 ENDNOSKIP 站点（无载荷）。
pub const SITE_END_NO_SKIP: u8 = 65;
/// W19-L1 PRINTPLAIN/PRINTPLAINFORM 站点：`expr` = 待输出字符串表达式。
pub const SITE_PRINT_PLAIN: u8 = 66;
/// W19-L1 REUSELASTLINE 站点：`expr` = 临时行字符串表达式。
pub const SITE_REUSE_LAST_LINE: u8 = 67;
/// W19-L1 PRINTFORMS 站点：`expr` = 外层字符串；`newline`/`wait` 同 PRINT 族位。
pub const SITE_PRINT_FORMS: u8 = 68;
/// W19-L1 SETCOLORBYNAME 站点：`expr` = 颜色名字符串表达式。
pub const SITE_SET_COLOR_BY_NAME: u8 = 69;
//
//
// SITE 85..=94
/// TWAIT：`time`=限时毫秒表达式（第1参，先求值）；`form`=形态表达式（第2参，后求值；
/// 0=EnterKey 提交即走/超时照走，非0=Void 仅超时）。
pub const SITE_TWAIT: u8 = 85;
/// AWAIT：`expr`=可选毫秒表达式（`NO_EXPR`=缺省，C# 取 -1，不睡只让出）。
pub const SITE_AWAIT: u8 = 86;
//
// SITE 95..=104
/// W19-L3 P0-5：`_CALL` TRY 位的静态调用站点（载荷同 [`Site::CallTyped`]，多 `is_try`）。
pub const SITE_CALL_TYPED_TRY: u8 = 95;
//
//
// SITE 105..=128
/// ARRAYCOPY：`src`/`dst` 为数组名表达式（字符串），exec 按名解析用户数组后逐格复制。
pub const SITE_ARRAY_COPY: u8 = 105;
/// ARRAYSHIFT：`dst` 为数组基址 VarRef，`len` 为一维声明长度，`is_str` 选桶；
/// `shift/fill/start/end` 为已降级表达式（`end == NO_EXPR` 表示缺省到末尾）。
pub const SITE_ARRAY_SHIFT: u8 = 106;
/// ARRAYREMOVE：`dst` 数组基址，`start/count` 为表达式（`count <= 0` 表示删到末尾）。
pub const SITE_ARRAY_REMOVE: u8 = 107;
/// SWAP：`a`/`b` 为两个变量引用（元素或整变量），exec 按桶交换。
pub const SITE_SWAP: u8 = 108;
/// ARRAYSORT：`order` 1=升序 2=降序（WireEnum.SORT_*，ErbcFormat.kt:365-366）；
/// `start/end` 为表达式（`end == NO_EXPR` 表示排到末尾；显式 0 = 整条 no-op）。
pub const SITE_ARRAY_SORT: u8 = 109;
/// P0-7 长尾合并站点：`kind` 选语句族（见 `w19_l4.rs` 的 `W19LongKind`），`a/b/c` 为表达式。
pub const SITE_W19_LONG: u8 = 110;
/// PRINT_IMG 专用内存态站点：三名 + 逐项 `(表达式, isPx)` 布局/缩放参数。
pub const SITE_PRINT_IMG: u8 = 232;
//
// SITE 129..=150
//
//
// ===== W19 SITE 预留段 end =====
// ===== W20 SITE 预留段（只在本 lane 标记行下方追加本 lane 的 SITE_ 常量） =====
// [W20-L1] SITE 111..=140
pub const SITE_SAVE_DATA: u8 = 111;
pub const SITE_LOAD_DATA: u8 = 112;
pub const SITE_SAVE_LOAD_GAME: u8 = 113;
pub const SITE_RESET_GLOBAL: u8 = 114;
pub const SITE_SAVE_VAR: u8 = 115;
pub const SITE_LOAD_VAR: u8 = 116;
pub const SITE_DEL_DATA: u8 = 117;
/// SAVEVAR 带变量名子集：`savevar_names[names_start..names_start+names_len]` 侧表。
pub const SITE_SAVE_VAR_LIST: u8 = 118;
/// PRINT*D 系列（C# `IsPrintDFunction`）：本次输出前景用默认色，持久 userStyle 不改。
pub const SITE_PRINT_DEFAULT_FORE: u8 = 119;
/// PRINTV*D / 表达式形态：同 [`SITE_PRINT_DEFAULT_FORE`]。
pub const SITE_PRINTV_DEFAULT_FORE: u8 = 120;
//
//
// [W20-L2] SITE 141..=170
//
//
// [W20-L3] SITE 171..=205
//
//
// [W20-L5] SITE 206..=230
//
//
// ===== W20 SITE 预留段（只在本 lane 标记行下方追加本 lane 的 SITE_ 常量） end =====
// ===== SITE 预留段（只在本 lane 标记行下方追加本 lane 的 SITE_ 常量） =====
// [W21-L4] SITE 231..=244
/// W21-L4 Golden 统一站点 id（内存态，runtime 适配器构造，不走 ERIM 定长记录）。
pub const SITE_W21_L4: u8 = 231;
//
// [W21-L5] SITE 245..=254
//
//
// ===== W21 SITE 预留段（只在本 lane 标记行下方追加本 lane 的 SITE_ 常量） end =====


// ---- 输入语句 kind（`Site::Input.kind`）----
pub const INPUT_KIND_NUMBER: u8 = 1;
pub const INPUT_KIND_TEXT: u8 = 2;
pub const INPUT_KIND_TNUMBER: u8 = 3;
pub const INPUT_KIND_TTEXT: u8 = 4;
/// W27-L4：INPUTANY —— 提交值能解析整数写 RESULT:0，否则写 RESULTS:0（互斥，Kotlin StatementExecutor.kt:781-792）。
pub const INPUT_KIND_ANYVALUE: u8 = 9;
/// W27-L4：INPUTMOUSEKEY —— 可选超时 time（ms）；超时整组写 RESULT:0..5 = 4,0,0,0,0,0（C# EmueraConsole.cs:1044-1048）。
pub const INPUT_KIND_MOUSEKEY: u8 = 10;

// ---- VarRef kind ----
pub const VAR_LOCAL_INT: u8 = 0;
pub const VAR_LOCAL_STR: u8 = 1;
pub const VAR_ARG_INT: u8 = 2;
pub const VAR_ARG_STR: u8 = 3;
pub const VAR_GLOBAL_INT: u8 = 4;
pub const VAR_GLOBAL_STR: u8 = 5;
/// 系统只读 `COUNT`（REPEAT/REND 的循环计数；FOR 用其具名变量）。
pub const VAR_SYSTEM_COUNT: u8 = 6;
/// A2 系统变量（`rusera-vm-store` 实存 def 或伪变量）；index = `call_expr` 记录号。
pub const VAR_SYS_INT: u8 = 7;
pub const VAR_SYS_STR: u8 = 8;
/// 动态下标用户变量（`dyn_vars` 记录号）：下标表达式运行时求值（整数/字符串）。
pub const VAR_DYN_INT: u8 = 9;
pub const VAR_DYN_STR: u8 = 10;
/// W20-L2 B5：函数帧私有 FLOAT 变量（`locals_float` 桶；index = 帧内绝对槽）。
pub const VAR_LOCAL_FLOAT: u8 = 11;
/// [W21-L5] 函数体内未绑定的 `#DIM REF`/`#DIMS REF`（无实参、无 `REF X=Y` 绑定）：
/// 读写即抛 EmptyRefVar（C# `VariableToken.cs:3635-3656`；`ReferenceToken.ScopeIn` 置 array=null）。
pub const VAR_UNBOUND_REF: u8 = 12;
/// [W21-L5] 静态私有 FLOAT 进程级 REAL 全局槽（镜像 W17 `globals_real`；index = REAL 桶下标）。
pub const VAR_GLOBAL_REAL: u8 = 13;
/// 系统 store 实存变量（`base` = store def id；REF 实参解析用）。
pub const VAR_STORE_INT: u8 = 14;
pub const VAR_STORE_STR: u8 = 15;

/// 变量引用（flat 下标；#DIM / 索引访问在编译期已折叠）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum VarRef {
    LocalInt(u32),
    LocalStr(u32),
    /// W20-L2 B5：函数帧私有 FLOAT 槽（`KernelExec::locals_float`）。
    LocalFloat(u32),
    ArgInt(u32),
    ArgStr(u32),
    GlobalInt(u32),
    GlobalStr(u32),
    /// 系统变量 `COUNT`（当前 REPEAT 计数；index 恒 0）。
    SystemCount,
    /// A2：系统变量（`rusera-vm-store` def 或伪变量）；index = `call_expr` 记录号
    /// （名字串 + 动态下标表达式，见 [`CallExprRec`]）。
    SysInt(u32),
    SysStr(u32),
    /// 动态下标用户变量（index = `dyn_vars` 记录号）：运行时求值下标并展平到用户变量槽。
    DynInt(u32),
    DynStr(u32),
    /// [W21-L5] 未绑定的函数体 REF 变量：读写一律 EmptyRefVar 故障（无槽、无下标）。
    UnboundRef,
    /// [W21-L5] 静态私有 FLOAT 的进程级 REAL 全局槽（`globals_real` 桶；W17 存储）。
    GlobalReal(u32),
    /// W24-L1：动态下标精确命中 REF 数组形参别名的元素（直连别名目标绝对槽 + 偏移）。
    /// 由 `resolve_dyn_var` 按 DynVar 记录保留的形参基槽生成；读写臂直接经
    /// `ref_read/write_*` 落盘，不再经帧内扁平槽区间首匹配（相邻 REF 数组形参
    /// 别名区间重叠会串写，见 C# `ProcessState.cs:439-441`）。
    RefElem {
        target: crate::vm::RefTarget,
        off: u32,
    },
}

impl VarRef {
    pub fn kind(self) -> u8 {
        match self {
            VarRef::LocalInt(_) => VAR_LOCAL_INT,
            VarRef::LocalStr(_) => VAR_LOCAL_STR,
            VarRef::LocalFloat(_) => VAR_LOCAL_FLOAT,
            VarRef::ArgInt(_) => VAR_ARG_INT,
            VarRef::ArgStr(_) => VAR_ARG_STR,
            VarRef::GlobalInt(_) => VAR_GLOBAL_INT,
            VarRef::GlobalStr(_) => VAR_GLOBAL_STR,
            VarRef::SystemCount => VAR_SYSTEM_COUNT,
            VarRef::SysInt(_) => VAR_SYS_INT,
            VarRef::SysStr(_) => VAR_SYS_STR,
            VarRef::DynInt(_) => VAR_DYN_INT,
            VarRef::DynStr(_) => VAR_DYN_STR,
            VarRef::UnboundRef => VAR_UNBOUND_REF,
            VarRef::GlobalReal(_) => VAR_GLOBAL_REAL,
            VarRef::RefElem { target, .. } => match target {
                crate::vm::RefTarget::LocalInt(_) => VAR_LOCAL_INT,
                crate::vm::RefTarget::LocalStr(_) => VAR_LOCAL_STR,
                crate::vm::RefTarget::GlobalInt(_) => VAR_GLOBAL_INT,
                crate::vm::RefTarget::GlobalStr(_) => VAR_GLOBAL_STR,
                crate::vm::RefTarget::ArgInt(_) => VAR_ARG_INT,
                crate::vm::RefTarget::ArgStr(_) => VAR_ARG_STR,
                crate::vm::RefTarget::SysInt { .. } => VAR_SYS_INT,
                crate::vm::RefTarget::SysStr { .. } => VAR_SYS_STR,
            },
        }
    }
    pub fn index(self) -> u32 {
        match self {
            VarRef::LocalInt(i)
            | VarRef::LocalStr(i)
            | VarRef::LocalFloat(i)
            | VarRef::ArgInt(i)
            | VarRef::ArgStr(i)
            | VarRef::GlobalInt(i)
            | VarRef::GlobalStr(i)
            | VarRef::SysInt(i)
            | VarRef::SysStr(i)
            | VarRef::DynInt(i)
            | VarRef::DynStr(i)
            | VarRef::GlobalReal(i) => i,
            VarRef::RefElem { off, .. } => off,
            VarRef::SystemCount | VarRef::UnboundRef => 0,
        }
    }
    pub fn from_parts(kind: u8, index: u32) -> Option<VarRef> {
        match kind {
            VAR_LOCAL_INT => Some(VarRef::LocalInt(index)),
            VAR_LOCAL_STR => Some(VarRef::LocalStr(index)),
            VAR_LOCAL_FLOAT => Some(VarRef::LocalFloat(index)),
            VAR_ARG_INT => Some(VarRef::ArgInt(index)),
            VAR_ARG_STR => Some(VarRef::ArgStr(index)),
            VAR_GLOBAL_INT => Some(VarRef::GlobalInt(index)),
            VAR_GLOBAL_STR => Some(VarRef::GlobalStr(index)),
            VAR_SYSTEM_COUNT => Some(VarRef::SystemCount),
            VAR_SYS_INT => Some(VarRef::SysInt(index)),
            VAR_SYS_STR => Some(VarRef::SysStr(index)),
            VAR_DYN_INT => Some(VarRef::DynInt(index)),
            VAR_DYN_STR => Some(VarRef::DynStr(index)),
            VAR_UNBOUND_REF => Some(VarRef::UnboundRef),
            VAR_GLOBAL_REAL => Some(VarRef::GlobalReal(index)),
            _ => None,
        }
    }
}

/// 表达式记录（12 字节，刻意对齐）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExprRec {
    pub kind: u8,
    pub a: u32,
    pub b: u32,
}

/// FOR / REPEAT 描述（M3a 扩展段；旧镜像无此段时 count=0）。
/// - `var=None` 表示 REPEAT（计数值暴露为只读 `COUNT`）；`Some` 为 FOR 的用户变量。
/// - `start/end/step` 为表达式下标，`step==NO_EXPR` 表默认 1。
/// - `body` = FOR 后第一条语句；`next_pc` = 对应 NEXT/REND 语句下标。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ForRec {
    pub var: Option<VarRef>,
    pub start: ExprIdx,
    pub end: ExprIdx,
    pub step: ExprIdx,
    pub body: StmtIdx,
    pub next_pc: StmtIdx,
}

/// SWITCH 单个 CASE 描述。
/// kind：0=EQ_INT（`a` 为整型常量）、1=EQ_STR（`a` 为字符串池下标）、
/// 2=RANGE_INT（`a..=b` 闭区间，TODO(verify) 上界闭包）、3=ELSE。
pub const SWITCH_EQ_INT: u8 = 0;
pub const SWITCH_EQ_STR: u8 = 1;
pub const SWITCH_RANGE_INT: u8 = 2;
pub const SWITCH_ELSE: u8 = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SwitchCase {
    pub kind: u8,
    pub a: i64,
    pub b: i64,
    pub target: StmtIdx,
}

/// 批量赋值记录（`Site::SetArray` 的载荷）。
///
/// `dst` 为起始元素引用；`room` 是该起始位置在「最后一维一行」内还能连续写入的
/// 元素上限（标量 = 1，系统变量 = `u32::MAX` 由 store 逐元素校验）。
/// `set_array_vals[val_start .. val_start + val_len]` 是逐个右值表达式。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SetArrayRec {
    pub dst: VarRef,
    pub room: u32,
    pub val_start: u32,
    pub val_len: u32,
}

/// SPLIT 语句记录（`Site::Split` 的载荷）。
/// `target`/`split` 为待切字符串与分隔串表达式；`num_kind == 0xFF` 表示未给计数目标；
/// `dst` 为目标 STR 变量起始槽（`LocalStr`/`GlobalStr`）；`cap` 为最后一维可写元素数上限。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SplitRec {
    pub target: ExprIdx,
    pub split: ExprIdx,
    pub num_kind: u8,
    pub num_index: u32,
    pub dst_kind: u8,
    pub dst_index: u32,
    pub cap: u32,
}

/// `split_recs` 单条磁盘字节数（8×u32）。
const SPLIT_REC_BYTES: usize = 32;

/// VARSET 整体赋值记录（`Site::VarSet` 的载荷）。
///
/// `dst` 为目标变量的起始槽引用；帧型变量（`LocalInt(0)`/`LocalStr(0)`/`ArgInt(0)`/
/// `ArgStr(0)`）与 `COUNT`（`GlobalInt(count_base)`）的 `len` 为 `u32::MAX`，运行期按当前帧/
/// 全局槽区长度取界。系统变量（`SysInt/SysStr(rec)`）的 `len`/`rank` 为 0，运行期按
/// `SysVars::def(name)` 取声明。`rank` 为声明维度数（标量按 1 存，与 Kotlin `#DIM X`
/// 派生 `dims=[1]` 对齐）。`term`/`start`/`end` 为值/区间端点表达式（缺省 = `NO_EXPR`）。
/// `name_sid` = 字符串池下标（原名，供错误文案 `{变量名}` 使用）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VarSetRec {
    pub dst: VarRef,
    pub len: u32,
    pub rank: u8,
    pub is_str: bool,
    pub term: ExprIdx,
    pub start: ExprIdx,
    pub end: ExprIdx,
    pub name_sid: u32,
}

/// `varset_recs` 单条磁盘字节数。
const VARSET_REC_BYTES: usize = 32;

/// `FormString` 表达式片段（`EXPR_FORM` 的载荷表）。
///
/// - `FORM_PIECE_TEXT`：`expr` = 字符串池下标；`width`/`truthy`/`falsy` 恒 `NO_EXPR`；
/// - `FORM_PIECE_CURLY` / `FORM_PIECE_PERCENT`：`expr` = 值表达式，`width` = 宽度表达式或
///   `NO_EXPR`，`align_left` = 左对齐（`LEFT` → `padEnd`）；`truthy`/`falsy` 恒 `NO_EXPR`；
/// - `FORM_PIECE_YEN_AT`：`expr` = 条件表达式，`truthy`/`falsy` = 真/假分支表达式（Str 槽），
///   `width` 恒 `NO_EXPR`、`align_left` 恒 false。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FormExprPiece {
    pub kind: u8,
    pub align_left: bool,
    pub expr: ExprIdx,
    pub width: ExprIdx,
    pub truthy: ExprIdx,
    pub falsy: ExprIdx,
}

/// 动态下标用户变量记录（`VarRef::DynInt/DynStr` 的 index）：`base_kind` 为
/// `VAR_LOCAL_INT..=VAR_GLOBAL_STR` 之一，`base_slot` 是该变量在对应分型 arena 里的
/// 起始平铺槽；`args` = 下标表达式（逐维求值，行主序展平），`dims` = 声明维度
/// （空 = 一维无声明维度，槽界由 arena 长度在运行期校验）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DynVarRec {
    pub base_kind: u8,
    pub base_slot: u32,
    pub args_start: u32,
    pub args_len: u32,
    pub dims_start: u32,
    pub dims_len: u32,
}

/// `dyn_vars` 单条磁盘字节数（base_kind u8 + 3B pad + 5×u32）。
const DYN_VAR_REC_BYTES: usize = 24;

/// `Site::W21L4` 变长实参上限（与侧表化之前的 `[ExprIdx; 16]` 同宽；处理器用它开栈缓冲，
/// 不需要为取几个实参复制整个 `Site`）。
pub const W21L4_ARGS_MAX: usize = 16;

/// `Site::ArrayShift` 的稀有宽载荷；枚举内仅存 `Box` 指针。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ArrayShiftSite {
    pub dst: VarRef,
    pub len: u32,
    pub is_str: bool,
    pub shift: ExprIdx,
    pub fill: ExprIdx,
    pub start: ExprIdx,
    pub end: ExprIdx,
}

/// `Site::ArrayRemove` 的稀有宽载荷。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ArrayRemoveSite {
    pub dst: VarRef,
    pub len: u32,
    pub is_str: bool,
    pub start: ExprIdx,
    pub count: ExprIdx,
}

/// `Site::Swap` 的稀有宽载荷。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SwapSite {
    pub a: VarRef,
    pub b: VarRef,
}

/// `Site::ArraySort` 的稀有宽载荷。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ArraySortSite {
    pub dst: VarRef,
    pub len: u32,
    pub is_str: bool,
    pub order: u8,
    pub start: ExprIdx,
    pub end: ExprIdx,
}

/// W21-L4 Golden 长尾站点的宽载荷：12 条 no-fields 语句与 `_CALL_STR` 共享。
///
/// `kind` 选语句族；`a/b/c/d` 为标量/表达式载荷，`dst` 为主目标（POWER）。
/// `num_dst` 是命中标志侧表下标（`u32::MAX` = 无），`args_start/arg_count`
/// 是变长实参侧表窗口。Site 内仅保存 `Box` 指针，避免每个普通语句都承担本载荷。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct W21L4Site {
    pub kind: u8,
    pub a: ExprIdx,
    pub b: ExprIdx,
    pub c: ExprIdx,
    pub d: u32,
    pub dst: VarRef,
    pub num_dst: u32,
    pub args_start: u32,
    pub arg_count: u8,
}

/// 语句的语义站点（与 op 分离存放）。
///
/// 高频/小载荷变体内联保持原布局；五个稀有宽载荷变体（ArrayShift/ArrayRemove/
/// Swap/ArraySort/W21L4）只存 `Box<...Site>`。普通语句不承担堆分配；这些变体
/// 构造时分配一次。ERIM 线格式仍由 `site_kind` / 字段访问器原字节编解码。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Site {
    None,
    Assign {
        dst: VarRef,
        expr: ExprIdx,
    },
    Compound {
        op: u8,
        dst: VarRef,
        expr: ExprIdx,
    },
    Jump {
        target: StmtIdx,
    },
    JumpIfFalse {
        expr: ExprIdx,
        target: StmtIdx,
    },
    Call {
        callee: FnId,
        arg_start: u16,
        arg_len: u16,
        dst: u32,
    },
    CallForm {
        form: FormIdx,
        arg_start: u16,
        arg_len: u16,
        dst: u32,
    },
    /// A1：按被调函数形参表（`func_params(callee)`）逐位绑定实参。
    /// 实参规格在 `call_arg_specs[spec_start .. spec_start + spec_len]`。
    CallTyped {
        callee: FnId,
        spec_start: u32,
        spec_len: u16,
        dst: u32,
        /// 调用位是否字符串返回（`_CALL` 的 STR_RET 标志，`Vm.kt:2179`）：
        /// `_RETS`/`_RET` 的返回值写调用者字符串槽（`Vm.kt:3137-3153`）。
        ret_str: bool,
    },
    /// W12：`_CALL_BY_NAME` 运行期按名解析（TRY/JUMP/CALLF/STR_RET 位与 `_CALL` 同口径）。
    /// 名称是当前帧 `name` 表达式的字符串值；实参走 `call_arg_specs`。
    CallByName {
        name: ExprIdx,
        spec_start: u32,
        spec_len: u16,
        dst: u32,
        ret_str: bool,
        is_try: bool,
        is_callf: bool,
        is_jump: bool,
    },
    Return {
        expr: ExprIdx,
    },
    Print {
        form: FormIdx,
        newline: bool,
        /// W/N 后缀（`flag & 0x200`）：打印后等待任意键（C# `FunctionIdentifier.cs:309-315`）。
        wait: bool,
    },
    /// PRINT*D：输出冻结默认前景但保留其它用户样式，结束后恢复持久前景。
    PrintDefaultFore {
        form: FormIdx,
        newline: bool,
        wait: bool,
    },
    PrintValue {
        expr: ExprIdx,
        newline: bool,
        wait: bool,
    },
    /// PRINTV*D / PRINTFORM*D 的表达式降级形态；前景规则同 [`Site::PrintDefaultFore`]。
    PrintValueDefaultFore {
        expr: ExprIdx,
        newline: bool,
        wait: bool,
    },
    PrintForm {
        form: FormIdx,
        newline: bool,
        wait: bool,
    },
    /// 4.981 调试输出（`DEBUGPRINT*`，`FunctionIdentifier.cs:540-582` /
    /// `StatementExecutor.kt:1200-1209`）：按 `Print` 同一套 FORM 展开求值，结果丢弃。
    /// `newline` 照样载荷（`DEBUGPRINTL/DEBUGPRINTFORML`），但无调试宿主观测，仅保留形态。
    DebugPrint {
        form: FormIdx,
        newline: bool,
    },
    /// 调试输出的表达式形态（`DEBUGPRINTFORM*` 的 FormString 走 `EXPR_FORM` 叶子）：
    /// 求值 `expr` 后丢弃；`newline` 保留形态。
    DebugPrintValue {
        expr: ExprIdx,
        newline: bool,
    },
    /// M3a 通用条件分支：条件为假跳 `target`（IF/ELSEIF/SIF 统一用）。
    Branch {
        expr: ExprIdx,
        target: StmtIdx,
    },
    /// WHILE 头：条件真进入 body（Next），假跳 `target`（WEND 之后）。
    WhileCheck {
        expr: ExprIdx,
        target: StmtIdx,
    },
    /// WEND：重新求值条件，真跳回 `body`，假前进到 WEND 之后（与 C# 一致：不重复执行 WHILE 行）。
    WhileEnd {
        expr: ExprIdx,
        body: StmtIdx,
    },
    ForInit {
        rec: u32,
    },
    Next {
        rec: u32,
    },
    Switch {
        expr: ExprIdx,
        case_start: u32,
        case_len: u32,
        /// 无 CASE 命中且无 CASEELSE 时的默认跳转（ENDSELECT 之后）。
        target: StmtIdx,
    },
    WaitInput,
    WaitTime {
        expr: ExprIdx,
    },
    /// M3a2 BREAK: `target` = exit of the innermost loop (the line after Next/WhileEnd).
    /// Pops FOR/REPEAT loop entries and bumps the counter once before exiting
    /// (C# Instraction.Child.cs:3562-3568: BREAK cycles COUNT once; WHILE/DO have no counter).
    Break {
        target: StmtIdx,
    },
    /// M3a2 CONTINUE: `target` = loop increment point (Next line for FOR/REPEAT; WhileCheck or WhileEnd line for WHILE/DO).
    /// The increment and re-test are performed at that line (net effect matches Instraction.Child.cs:3580-3611).
    Continue {
        target: StmtIdx,
    },
    /// M3b DO 循环头标记（opcode 别名 ENDIF=36 variant 2）：运行时无行为；
    /// 对应的 LOOP 站点 `body` 指向本条之后的第一条语句（Kotlin ErbProgramCompiler.kt:1294-1296）。
    Do,
    /// M3b LOOP 条件尾行（40）：`expr` 真（或 `NO_EXPR` = 无条件）跳回 `body`，假落出循环。
    /// 配对 DO 的 `func.JumpTo` 语义（C# Instraction.Child.cs:3682-3683）。
    Loop {
        expr: ExprIdx,
        body: StmtIdx,
    },
    /// M3b RESTART（43）：跳回当前帧函数入口 `FuncMeta.entry`（同帧，局部变量保留）。
    Restart,
    /// M3b GOTO（38）静态 `$标签`：跳到当前函数内的语句目标 `target`（与 `Jump` 的区别是
    /// 运行期校验 `target` 落在当前帧函数 `[entry, end)` 内；前后向均可，无额外回跳限制）。
    Goto {
        target: StmtIdx,
    },
    /// M3b DATA（166）：「数据表」插入一条延迟求值的字符串表达式句柄。
    Data {
        expr: ExprIdx,
    },
    /// M3b DATAFORM（166 的 variant 1）：插入一条延迟求值的模板句柄。
    DataForm {
        form: FormIdx,
    },
    /// M3b DATALIST（167）：开启一个多行数据组（不可嵌套）。
    DataList,
    /// M3b ENDLIST（167 的 variant 1）：闭合当前数据组并压入数据表（空组也保留）。
    EndList,
    /// M3b STRDATA（169）：从数据表随机取一组，按序求值并用 `'\n'` 连接写入字符串变量 `dst`。
    StrData {
        dst: VarRef,
    },
    /// M3b RESETDATA（159）：复位数据表与变量（局部/全局槽/COUNT）。
    ResetData,
    /// A3 CLEARLINE：`lines` 求值后从控制台尾部删除最近 N 个逻辑行；
    /// N<=0 或控制台为空时不动（`EmueraConsole.cs:2999-3051` 的 `while (num < argNum && Count != 0)`）。
    ClearLine {
        lines: ExprIdx,
    },
    /// A3 SETCOLOR/SETBGCOLOR：`back` 为背景色；`single` 为真时仅 `r` 是打包 RGB 表达式
    /// （`(v & 0xFF0000)>>16 / (v & 0xFF00)>>8 / v & 0xFF`），否则 `r,g,b` 三通道。
    SetColor {
        back: bool,
        single: bool,
        r: ExprIdx,
        g: ExprIdx,
        b: ExprIdx,
    },
    /// A3 RESETCOLOR/RESETBGCOLOR：恢复默认前景/背景色。
    ResetColor {
        back: bool,
    },
    /// A3 THROW：展开模板 form 后抛 `CodeErrorKind::Other`（C# `Process.cs:1796-1797`）。
    Throw {
        form: FormIdx,
    },
    /// THROW 的表达式形态（非平凡 FormString 走 `EXPR_FORM` 叶子）：求值 `expr`
    /// 得字符串后抛 `CodeErrorKind::Other`。
    ThrowValue {
        expr: ExprIdx,
    },
    /// A3 ASSERT：条件为 0 抛 CodeEE（`Process.cs:1790-1795`）。
    Assert {
        cond: ExprIdx,
    },
    /// A3 ALIGNMENT：字符串表达式，运行期取 LEFT/CENTER/RIGHT。
    Alignment {
        expr: ExprIdx,
    },
    /// A3 REDRAW：整型表达式（重绘模式）。
    Redraw {
        expr: ExprIdx,
    },
    /// A3 LOADGLOBAL：读全局存档，成功写 1 / 失败写 0 到 `dst`（`RESULT[0]`；
    /// C# `FunctionIdentifier.cs:1815-1834`）。
    LoadGlobal {
        dst: VarRef,
    },
    /// A3 SAVEGLOBAL：写全局存档（C# `FunctionIdentifier.cs:1801-1813`）。
    SaveGlobal,
    /// A3 STOPBGM：停 BGM 声道（`FunctionIdentifier.cs:2706-2718`；`GlobalStatic.cs:44` 的
    /// `Bgm` 恒非空）。宿主注入时经 `AudioPort::apply(Bgm, Stop)`。
    StopBgm,
    /// A3 STOPSOUND：先把全部音效槽 materialize，再停掉正在播的声道
    /// （`FunctionIdentifier.cs:2654-2676`；Kotlin `SoundChannelTable.kt:143-153`）。
    StopSound,
    /// TEXT_BGC_ON/OFF：`rgb < 0` 清除正文区背景色，否则设置 `(rgb, opacity 百分比)`。
    /// 关闭路径由 lowering 写常量 `-1` / `0`（Kotlin `StatementExecutor.kt:621-625`）。
    SetTextBg {
        rgb: ExprIdx,
        opacity: ExprIdx,
    },
    /// SP_SET_ARRAY：从 `rec` 指向的 [`SetArrayRec`] 取起始左值与右值表批量写入。
    SetArray {
        rec: u32,
    },
    /// VARSET：从 `rec` 指向的 [`VarSetRec`] 取目标/区间/值整体赋值。
    VarSet {
        rec: u32,
    },
    /// SETBIT/CLEARBIT/INVERTBIT 的单个位项：`op` 1=置位 0=清位 2=取反；
    /// `arg_no` 是出错文案「第N参数」的 N（项序 + 2，Kotlin `StatementExecutor.kt:4516-4541`）。
    Bit {
        dst: VarRef,
        op: u8,
        arg_no: u8,
        expr: ExprIdx,
    },
    /// SPLIT：载荷在 `split_recs[rec]`。
    Split {
        rec: u32,
    },
    /// FONTSTYLE/FONTBOLD/FONTITALIC/FONTREGULAR（`Process.cs:1508-1530`；
    /// Kotlin `StatementExecutor.kt:499-514`）：mode 0=替换 expr（NO_EXPR=0），1/2=OR 1/2，3=复位 0。
    FontStyle {
        mode: u8,
        expr: ExprIdx,
    },
    /// HTML_PRINT 字符串, option（0/1）。
    HtmlPrint {
        expr: ExprIdx,
        option: u8,
    },
    /// CUSTOMDRAWLINE / DRAWLINEFORM 字符串。
    CustomDrawLine {
        expr: ExprIdx,
    },
    /// INPUT / INPUTS / TINPUT / TINPUTS：`kind` 见 INPUT_KIND_*；
    /// `time` 为超时毫秒（仅 T*，NO_EXPR=缺省 0），`def` 为默认值表达式（NO_EXPR=缺省 0/空串）。
    Input {
        kind: u8,
        time: ExprIdx,
        def: ExprIdx,
    },
    /// ADDCHARA / ADDSPCHARA：expr 为角色模板编号（CSV NO）。
    AddChara {
        expr: ExprIdx,
    },
    /// BEGIN / FORCE_BEGIN：入口标签名表达式。
    Begin {
        expr: ExprIdx,
    },
    /// CVARSET：载荷在 `varset_recs[rec]`（dst=系统变量引用、rank=0/1 是否带元素下标、
    /// is_str=值类型、term=写入值、start/end=角色区间、len=标量目标时求值并丢弃的下标表达式、
    /// name_sid=变量名）。
    CVarSet {
        rec: u32,
    },
    /// PRINTBUTTON / PRINTBUTTONC / PRINTBUTTONLC：按钮文本 + 可选按钮值。
    PrintButton {
        text: ExprIdx,
        word: ExprIdx,
        align: u8,
    },
    /// SETFONT（`Process.cs:1531-1534`；Kotlin `StatementExecutor.kt:515-518`）：
    /// expr 为字体名表达式（字符串；`NO_EXPR`/空串 = 恢复宿主默认字体）。
    SetFont {
        expr: ExprIdx,
    },
    /// STRLENFORM/STRLENFORMU：`expr` 求值为字符串后取长度写 `RESULT[0]`；
    /// `unicode=true` 取 UTF-16 码元数（U 后缀），否则取码页字节数（C# `GetStrlenLang`）。
    StrlenForm {
        expr: ExprIdx,
        unicode: bool,
    },
    /// PRINTDATA* 家族（C# `FunctionIdentifier.cs:270-319`）：随机选数据组逐行输出。
    /// `dest` 为可选的选中下标回写变量；`newline`=L 后缀尾换行；`wait`=W 后缀换行+等键；
    /// `is_d`=D 后缀独立数据窗/取色样式、`is_k`=K 后缀字符串类型转换；两项端口尚未接线，
    /// `exec_print_data` 在取组与写 `dest` 之前显式报 `UnsupportedStatement`，不伪装普通文本。
    PrintData {
        dest: Option<VarRef>,
        newline: bool,
        wait: bool,
        is_d: bool,
        is_k: bool,
    },
    // ===== W19 Site 变体预留段（只在本 lane 标记行下方追加本 lane 的 Site 变体）=====
    /// SKIPDISP x：`expr` 求值为开关整数；handler 置 `skip_print=(v!=0)` 并写 RESULT:0。
    SkipDisp { expr: ExprIdx },
    /// NOSKIP：保存 skip_print 后清零（单槽 save_skip，忠实 Kotlin/C# 语义）。
    NoSkip,
    /// ENDNOSKIP：按 save_skip 恢复 skip_print。
    EndNoSkip,
    /// PRINTPLAIN/PRINTPLAINFORM：`expr` 求值为字符串，纯文本输出（不换行）。
    PrintPlain { expr: ExprIdx },
    /// REUSELASTLINE：`expr` 求值为字符串，作为临时行输出。
    ReuseLastLine { expr: ExprIdx },
    /// PRINTFORMS/L/W：`expr` 为外层字符串；`newline`/`wait` 携带 PRINT 族行尾/等待位。
    PrintForms { expr: ExprIdx, newline: bool, wait: bool },
    /// SETCOLORBYNAME：`expr` 求值为颜色名；handler 经 COLOR_FROMNAME 解析后设前景色。
    SetColorByName { expr: ExprIdx },
    //
    //
    /// TWAIT(198)：`time`=限时毫秒（第1参，先求值）；`form`=形态（第2参，后求值；
    /// 0=EnterKey 提交即走/超时照走，非0=Void 仅超时）。不写 RESULT
    /// （C# `FunctionIdentifier.cs:808-824`；Kotlin `StatementExecutor.kt:727-760`）。
    TWait {
        time: ExprIdx,
        form: ExprIdx,
    },
    /// AWAIT(11)：display 类帧让出/限时睡眠；`expr`=`NO_EXPR` 表示缺省（C# 取 -1，不睡只让出）。
    /// 合法值 0..=10000ms（C# `FunctionIdentifier.cs:2581-2606`；Kotlin `StatementExecutor.kt:1236-1259`）。
    Await {
        expr: ExprIdx,
    },
    //
    /// W19-L3 P0-5：`_CALL` flags 0x80000000（TRYCALL 族）静态调用。
    /// 载荷与 [`Site::CallTyped`] 一致，`is_try` 保留 TRY 标志供 exec 边界判定。
    CallTypedTry {
        callee: FnId,
        spec_start: u32,
        spec_len: u16,
        dst: u32,
        ret_str: bool,
        is_try: bool,
    },
    //
    //
    /// ARRAYCOPY（tag23）：`src`/`dst` 为数组名表达式（求值为字符串）。
    ArrayCopy { src: ExprIdx, dst: ExprIdx },
    /// ARRAYSHIFT（tag14）：一维数组区间平移/填充（稀有宽载荷装箱）。
    ArrayShift(Box<ArrayShiftSite>),
    /// ARRAYREMOVE（tag13）：一维数组删除区间并左移、尾部补 0/空串。
    ArrayRemove(Box<ArrayRemoveSite>),
    /// SWAP（tag41）：交换两个同类型变量（元素）。
    Swap(Box<SwapSite>),
    /// ARRAYSORT（tag15）：一维数组区间排序（`order` 1=升 2=降）。
    ArraySort(Box<ArraySortSite>),
    /// P0-7 长尾小语句族合并站点（`kind` 见 `crate::w19_l4::W19LongKind`）。
    W19Long { kind: u8, a: ExprIdx, b: ExprIdx, c: ExprIdx },
    /// PRINT_IMG 专用站点：parts 在既有表达式侧表里以 `expr | (isPx << 31)` 编码，保持站点紧凑。
    PrintImg { name: ExprIdx, name_b: ExprIdx, name_m: ExprIdx, parts_start: u32, parts_len: u8 },
    //
    //
    //
    // ===== W19 Site 变体预留段 end =====
    // ===== W20 Site 变体预留段（只在本 lane 标记行下方追加本 lane 的 Site 变体） =====
    // [W20-L1]
    /// SAVEDATA(slot, saveText)：槽位号与存档描述两个表达式。
    SaveData { slot: ExprIdx, text: ExprIdx },
    /// LOADDATA(slot)。
    LoadData { slot: ExprIdx },
    /// SAVEGAME/LOADGAME/SAVELOADGAME；`save=true` 存、`false` 读。
    SaveLoadGame { save: bool },
    /// RESETGLOBAL（无载荷）。
    ResetGlobal,
    /// SAVEVAR(name, mes, vars)：变量名、描述、代表变量表达式（多变量列表的首项；
    /// 完整变量列表经宿主 SaveBridge Var 域抓取，见 delivery TODO(verify)）。
    SaveVar { name: ExprIdx, mes: ExprIdx, vars: ExprIdx },
    /// SAVEVAR 带变量名子集（内存态多变体站点；名字 UTF-16 → Rust String 存侧表）。
    SaveVarList { name: ExprIdx, mes: ExprIdx, names_start: u32, names_len: u32 },
    /// LOADVAR(name)。
    LoadVar { name: ExprIdx },
    /// DELDATA(slot)。
    DelData { slot: ExprIdx },
    //
    //
    // [W20-L2]
    //
    //
    // [W20-L3]
    //
    //
    // [W20-L5]
    //
    //
    // ===== W20 Site 变体预留段（只在本 lane 标记行下方追加本 lane 的 Site 变体） end =====
    // ===== Site 变体预留段（只在本 lane 标记行下方追加本 lane 的 Site 变体） =====
    // [W21-L4]
    /// W21-L4 Golden：12 条 no-fields 长尾语句 + opcode245 `_CALL_STR` 统一站点。
    /// 宽载荷见 [`W21L4Site`]；枚举内仅保存其 `Box` 指针。
    W21L4(Box<W21L4Site>),
    //
    // [W21-L5]
    //
    //
    // ===== W21 Site 变体预留段（只在本 lane 标记行下方追加本 lane 的 Site 变体） end =====


}

impl Site {
    pub fn kind(&self) -> u8 {
        match self {
            Site::None => SITE_NONE,
            Site::Assign { .. } => SITE_ASSIGN,
            Site::Compound { .. } => SITE_COMPOUND,
            Site::Jump { .. } => SITE_JUMP,
            Site::JumpIfFalse { .. } => SITE_JUMP_IF_FALSE,
            Site::Call { .. } => SITE_CALL,
            Site::CallForm { .. } => SITE_CALLFORM,
            Site::CallTyped { .. } => SITE_CALL_TYPED,
            Site::Return { .. } => SITE_RETURN,
            Site::Print { .. } => SITE_PRINT,
            Site::PrintDefaultFore { .. } => SITE_PRINT_DEFAULT_FORE,
            Site::PrintValue { .. } => SITE_PRINTV,
            Site::PrintValueDefaultFore { .. } => SITE_PRINTV_DEFAULT_FORE,
            Site::PrintForm { .. } => SITE_PRINTFORM,
            Site::DebugPrint { .. } => SITE_DEBUG_PRINT,
            Site::DebugPrintValue { .. } => SITE_DEBUG_PRINTV,
            Site::Branch { .. } => SITE_BRANCH,
            Site::WhileCheck { .. } => SITE_WHILE,
            Site::WhileEnd { .. } => SITE_WEND,
            Site::ForInit { .. } => SITE_FOR,
            Site::Next { .. } => SITE_NEXT,
            Site::Switch { .. } => SITE_SWITCH,
            Site::WaitInput => SITE_WAIT_INPUT,
            Site::WaitTime { .. } => SITE_WAIT_TIME,
            Site::Break { .. } => SITE_BREAK,
            Site::Continue { .. } => SITE_CONTINUE,
            Site::Do => SITE_DO,
            Site::Loop { .. } => SITE_LOOP,
            Site::Restart => SITE_RESTART,
            Site::Goto { .. } => SITE_GOTO,
            Site::Data { .. } => SITE_DATA,
            Site::DataForm { .. } => SITE_DATAFORM,
            Site::DataList => SITE_DATALIST,
            Site::EndList => SITE_ENDLIST,
            Site::StrData { .. } => SITE_STRDATA,
            Site::ResetData => SITE_RESETDATA,
            Site::ClearLine { .. } => SITE_CLEARLINE,
            Site::SetColor { .. } => SITE_SET_COLOR,
            Site::ResetColor { .. } => SITE_RESET_COLOR,
            Site::Throw { .. } => SITE_THROW,
            Site::ThrowValue { .. } => SITE_THROWV,
            Site::Assert { .. } => SITE_ASSERT,
            Site::Alignment { .. } => SITE_ALIGNMENT,
            Site::Redraw { .. } => SITE_REDRAW,
            Site::LoadGlobal { .. } => SITE_LOAD_GLOBAL,
            Site::SaveGlobal => SITE_SAVE_GLOBAL,
            Site::StopBgm => SITE_STOP_BGM,
            Site::StopSound => SITE_STOP_SOUND,
            Site::SetTextBg { .. } => SITE_SET_TEXT_BG,
            Site::SetArray { .. } => SITE_SET_ARRAY,
            Site::VarSet { .. } => SITE_VARSET,
            Site::CallByName { .. } => SITE_CALL_BY_NAME,
            Site::Bit { .. } => SITE_BIT,
            Site::Split { .. } => SITE_SPLIT,
            Site::FontStyle { .. } => SITE_FONT_STYLE,
            Site::HtmlPrint { .. } => SITE_HTML_PRINT,
            Site::CustomDrawLine { .. } => SITE_CUSTOM_DRAWLINE,
            Site::Input { .. } => SITE_INPUT,
            Site::AddChara { .. } => SITE_ADD_CHARA,
            Site::Begin { .. } => SITE_BEGIN,
            Site::CVarSet { .. } => SITE_CVAR_SET,
            Site::PrintButton { .. } => SITE_PRINT_BUTTON,
            Site::SetFont { .. } => SITE_SET_FONT,
            Site::StrlenForm { .. } => SITE_STRLEN_FORM,
            Site::PrintData { .. } => SITE_PRINT_DATA,
            // ===== W19 site_kind 映射预留段（只在本 lane 标记行下方追加本 lane 的映射臂）=====
            Site::SkipDisp { .. } => SITE_SKIP_DISP,
            Site::NoSkip => SITE_NO_SKIP,
            Site::EndNoSkip => SITE_END_NO_SKIP,
            Site::PrintPlain { .. } => SITE_PRINT_PLAIN,
            Site::ReuseLastLine { .. } => SITE_REUSE_LAST_LINE,
            Site::PrintForms { .. } => SITE_PRINT_FORMS,
            Site::SetColorByName { .. } => SITE_SET_COLOR_BY_NAME,
            //
            Site::TWait { .. } => SITE_TWAIT,
            Site::Await { .. } => SITE_AWAIT,
            //
            Site::CallTypedTry { .. } => SITE_CALL_TYPED_TRY,
            //
            //
            Site::ArrayCopy { .. } => SITE_ARRAY_COPY,
            Site::ArrayShift(_) => SITE_ARRAY_SHIFT,
            Site::ArrayRemove(_) => SITE_ARRAY_REMOVE,
            Site::Swap(_) => SITE_SWAP,
            Site::ArraySort(_) => SITE_ARRAY_SORT,
            Site::W19Long { .. } => SITE_W19_LONG,
            Site::PrintImg { .. } => SITE_PRINT_IMG,
            //
            //
            //
            // ===== W19 site_kind 映射预留段 end =====
            // ===== W20 site_kind 映射预留段（只在本 lane 标记行下方追加本 lane 的映射臂） =====
            // [W20-L1]
            Site::SaveData { .. } => SITE_SAVE_DATA,
            Site::LoadData { .. } => SITE_LOAD_DATA,
            Site::SaveLoadGame { .. } => SITE_SAVE_LOAD_GAME,
            Site::ResetGlobal => SITE_RESET_GLOBAL,
            Site::SaveVar { .. } => SITE_SAVE_VAR,
            Site::SaveVarList { .. } => SITE_SAVE_VAR_LIST,
            Site::LoadVar { .. } => SITE_LOAD_VAR,
            Site::DelData { .. } => SITE_DEL_DATA,
            //
            //
            // [W20-L2]
            //
            //
            // [W20-L3]
            //
            //
            // [W20-L5]
            //
            //
            // ===== W20 site_kind 映射预留段（只在本 lane 标记行下方追加本 lane 的映射臂） end =====
            // ===== site_kind 映射预留段（只在本 lane 标记行下方追加本 lane 的映射臂） =====
            // [W21-L4]
            Site::W21L4(_) => SITE_W21_L4,
            //
            // [W21-L5]
            //
            //
            // ===== W21 site_kind 映射预留段（只在本 lane 标记行下方追加本 lane 的映射臂） end =====


        }
    }
}

/// 打印模板：`template_str` 为字符串池下标；`pieces` 是模板切出的片段，
/// 每个占位片段对应一条 int 表达式（`FormSite.expr_ids` 里顺序对应）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Form {
    pub template_str: u32,
    pub piece_start: u32,
    pub piece_len: u32,
}

/// 模板片段：占位表达式与模板文本由类型明确区分，不再用 `unit_start==u32::MAX` /
/// `unit_len==0` 哨兵组合表达两种状态。
///
/// `Text` 的 `unit_start/unit_len` 指向 `template_str` 的 UTF-16 代码元区间，且
/// `unit_len` 必须非零；空字面量 form 以 `piece_len==0` 表示。ERIM v1 的 8 字节
/// wire 记录只作为序列化映射：Placeholder ↔ `(u32::MAX, 0)`，Text ↔ `(start, len)`。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum FormPiece {
    /// 求值表达式池中的一个占位（`{...}`）。
    Placeholder,
    /// 非空模板文本片段。
    Text { unit_start: u32, unit_len: u32 },
}

/// 仅用于 ERIM v1 字节映射的占位起点标记；枚举语义不暴露该哨兵。
const FORM_PIECE_WIRE_PLACEHOLDER_START: u32 = u32::MAX;

impl FormPiece {
    pub const fn placeholder() -> Self {
        Self::Placeholder
    }

    pub const fn text(unit_start: u32, unit_len: u32) -> Self {
        Self::Text { unit_start, unit_len }
    }

    pub const fn is_placeholder(self) -> bool {
        matches!(self, Self::Placeholder)
    }

    pub const fn text_span(self) -> Option<(u32, u32)> {
        match self {
            Self::Placeholder => None,
            Self::Text { unit_start, unit_len } => Some((unit_start, unit_len)),
        }
    }

    /// 编码 ERIM v1 的 8 字节 piece；显式拒绝零长 Text 与占用保留起点的 Text。
    fn encode_wire(self) -> Result<[u8; 8], String> {
        match self {
            Self::Placeholder => {
                let mut out = [0u8; 8];
                out[..4].copy_from_slice(&FORM_PIECE_WIRE_PLACEHOLDER_START.to_le_bytes());
                Ok(out)
            }
            Self::Text { unit_start, unit_len } => {
                if unit_len == 0 {
                    return Err(err("invalid form piece: text unit_len must be non-zero"));
                }
                if unit_start == FORM_PIECE_WIRE_PLACEHOLDER_START {
                    return Err(err("invalid form piece: placeholder start reserved for Placeholder"));
                }
                let mut out = [0u8; 8];
                out[..4].copy_from_slice(&unit_start.to_le_bytes());
                out[4..].copy_from_slice(&unit_len.to_le_bytes());
                Ok(out)
            }
        }
    }

    /// 解码 ERIM v1 的 8 字节 piece；只接受规范 Placeholder `(MAX,0)` 与正长度 Text。
    fn decode_wire(raw: &[u8]) -> Result<Self, String> {
        let unit_start = u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]);
        let unit_len = u32::from_le_bytes([raw[4], raw[5], raw[6], raw[7]]);
        if unit_len == 0 {
            return if unit_start == FORM_PIECE_WIRE_PLACEHOLDER_START {
                Ok(Self::Placeholder)
            } else {
                Err(err("invalid form piece: text unit_len must be non-zero"))
            };
        }
        if unit_start == FORM_PIECE_WIRE_PLACEHOLDER_START {
            return Err(err("invalid form piece: placeholder start requires zero unit_len"));
        }
        Ok(Self::Text { unit_start, unit_len })
    }
}

/// 函数元数据（@NAME 体）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FuncMeta {
    pub name: String,
    pub entry: StmtIdx,
    pub end: StmtIdx,
    pub local_int: u32,
    pub local_str: u32,
    pub arg_int: u32,
    pub arg_str: u32,
    /// 前 `int_required` 个 int 实参必须显式传入。
    pub int_required: u32,
    pub str_required: u32,
    /// 对应 arg 下标 `int_required..arg_int`。
    pub int_defaults: Vec<i64>,
    pub str_defaults: Vec<u32>,
}

/// M3d：函数调用表达式记录（`ExprRec{kind: EXPR_FUNC_CALL, a: call_idx}` 指向它）。
///
/// `name` 是字符串池下标（UTF-16；解析按注册表大小写不敏感）；`arg_start`/`arg_len`
/// 指向 `call_args` 里的连续实参槽位，`NO_EXPR` 表示省略的实参。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CallExprRec {
    pub name: u32,
    pub arg_start: u32,
    pub arg_len: u32,
}

/// A1：一个形参的绑定目标（callee 帧内槽位；按形参定义顺序对应实参位置）。
///
/// 依据：`core-vm .../proc/ProcessRuntime.kt:3778-3795`（`ARG`/`ARGS` 系形参写
/// 参数桶对应下标）与 `:3797-3860`（系统/局部/私有变量形参写变量槽；REF 另走别名）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParamTarget {
    /// 序列形参 `ARG` / `ARG:n`：写 `args_int[n]`（缺省下标 0，
    /// `ProcessRuntime.kt:3783` `index = if (idx.isEmpty()) 0L else idx[0]`）。
    ArgInt(u32),
    /// 序列形参 `ARGS` / `ARGS:n`：写 `args_str[n]`。
    ArgStr(u32),
    /// 具名/私有形参：写变量槽（`VarRef` 在 callee 帧内解释；全局槽写全局表）。
    Var(VarRef),
}

/// A1：一个形参位的绑定规则。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ParamSlot {
    pub target: ParamTarget,
    /// true = 字符串型形参（省略位写 `""`）。
    pub is_str: bool,
    /// true = REF 形参：`target` 是 callee 帧内的别名描述槽（`Var` + `LocalInt/LocalStr`
    /// 基址），调用时由 exec 绑定到实参所指变量并在帧生命周期内解引用。
    pub is_ref: bool,
    /// 仅 `is_ref=true` 时有意义：true = **标量 REF 形参**（C# 4.981
    /// `Process.CalledFunction.cs:249-256` 形参 `Dimension==0`，按单元素 ElementRef 绑定，
    /// 接受标量实参）；false = **数组 REF 形参**（`:257-269` `Dimension>0`，标量实参必须
    /// 报 RequireArrayBecauseRefArg，不得静默放宽）。
    pub ref_scalar: bool,
}

/// A1：调用点一个实参位。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CallArgSpec {
    /// 实参表达式下标；`NO_EXPR` 表示省略。
    pub expr: ExprIdx,
    /// 调用点是否显式给出该位实参（`false` = 省略位 → 写形参默认值）。
    pub present: bool,
}

/// A1：形参缺省值（`program.meta` 的 `param-defaults`；只收字面量，
/// `BootMetadata.kt:225-240`）。省略位写缺省值，无缺省值写隐式 `0` / `""`
/// （`ProcessRuntime.kt:4097-4200` `bindOmittedArgDefault`）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParamDefault {
    Int(i64),
    /// `FlatImage::string` 池下标。
    Str(u32),
}

/// 变量声明尺寸（`VARSIZE` 用）：`rank` 个元素维，`dims[0..rank]` 为各维长度。
/// 角色变量的 `dims` 不含角色位置（Kotlin `VariableStore.getLength` 注释：
/// `CharaVariableToken.GetLength(dimension)` 直接索引元素尺寸）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VarDims {
    pub rank: u8,
    pub dims: [u32; 3],
}

// ── FlatStmtSource 单一方法清单 ────────────────────────────────────────────
//
// 83 个读接口只在此处声明一次。define_flat_source! 同时生成：
// 1. 兼容的宽 trait `FlatStmtSource`（直接实现者仍可写原始 impl）；
// 2. 六个按读取域划分的窄视图 trait（blanket，供泛型只约束所需域）；
// 3. `FlatSourceHooks`：包装器只提供 inner/inner_mut 并覆盖真正特化的方法，
//    默认转发全部读接口（包括原宽 trait 中带默认体的侧表/元数据读法）；
// 4. 通用 `FlatSourceDelegate<S>`：仅保存 S，零额外分配委托所有读取。
//
// 新增/修改方法的唯一位置是下方 define_flat_source! 清单；宽 trait、窄视图、
// hooks 默认体、blanket 与 delegate 都由它展开，避免新增默认方法时 wrapper 静默漏转。

macro_rules! __flat_source_trait_item {
    (ref, $name:ident, ($($arg:ident : $ty:ty),*), $ret:ty) => {
        fn $name(&self $(, $arg : $ty)*) -> $ret;
    };
    (mut, $name:ident, ($($arg:ident : $ty:ty),*), $ret:ty) => {
        fn $name(&mut self $(, $arg : $ty)*) -> $ret;
    };
    (ref, $name:ident, ($($arg:ident : $ty:ty),*), $ret:ty, $body:block) => {
        fn $name(&self $(, $arg : $ty)*) -> $ret $body
    };
    (mut, $name:ident, ($($arg:ident : $ty:ty),*), $ret:ty, $body:block) => {
        fn $name(&mut self $(, $arg : $ty)*) -> $ret $body
    };
}

macro_rules! __flat_source_narrow_forward {
    (ref, $name:ident, ($($arg:ident : $ty:ty),*), $ret:ty) => {
        #[inline]
        fn $name(&self $(, $arg : $ty)*) -> $ret {
            <Self as FlatStmtSource>::$name(self $(, $arg)*)
        }
    };
    (mut, $name:ident, ($($arg:ident : $ty:ty),*), $ret:ty) => {
        #[inline]
        fn $name(&mut self $(, $arg : $ty)*) -> $ret {
            <Self as FlatStmtSource>::$name(self $(, $arg)*)
        }
    };
}

macro_rules! __flat_source_hooks_default {
    (ref, $name:ident, ($($arg:ident : $ty:ty),*), $ret:ty) => {
        #[inline]
        fn $name(&self $(, $arg : $ty)*) -> $ret {
            <Self::Inner as FlatStmtSource>::$name(self.inner() $(, $arg)*)
        }
    };
    (mut, $name:ident, ($($arg:ident : $ty:ty),*), $ret:ty) => {
        #[inline]
        fn $name(&mut self $(, $arg : $ty)*) -> $ret {
            <Self::Inner as FlatStmtSource>::$name(self.inner_mut() $(, $arg)*)
        }
    };
}

macro_rules! __flat_source_blanket_forward {
    (ref, $name:ident, ($($arg:ident : $ty:ty),*), $ret:ty) => {
        #[inline]
        fn $name(&self $(, $arg : $ty)*) -> $ret {
            <Self as FlatSourceHooks>::$name(self $(, $arg)*)
        }
    };
    (mut, $name:ident, ($($arg:ident : $ty:ty),*), $ret:ty) => {
        #[inline]
        fn $name(&mut self $(, $arg : $ty)*) -> $ret {
            <Self as FlatSourceHooks>::$name(self $(, $arg)*)
        }
    };
}

macro_rules! define_flat_source {
    (
        $(
            $narrow:ident {
                $(
                    $recv:ident $name:ident ( $($arg:ident : $ty:ty),* ) -> $ret:ty $(= $body:block)? ;
                )*
            }
        )*
    ) => {
        /// 平铺语句源完整读接口（兼容原有实现者与 `S: FlatStmtSource` 约束）。
        ///
        /// 方法由下方单一清单生成；只需读某一域的泛型可改约束对应 `FlatSource*`
        /// 窄视图。包装器可实现 [`FlatSourceHooks`] 自动获得完整转发。
        pub trait FlatStmtSource {
            $(
                $(
                    __flat_source_trait_item!(
                        $recv, $name, ($($arg : $ty),*), $ret $(, $body)?
                    );
                )*
            )*
        }

        $(
            /// 按职责划分的只读窄视图；任何完整 [`FlatStmtSource`] 自动实现。
            pub trait $narrow {
                $(
                    __flat_source_trait_item!(
                        $recv, $name, ($($arg : $ty),*), $ret
                    );
                )*
            }

            impl<T: FlatStmtSource + ?Sized> $narrow for T {
                $(
                    __flat_source_narrow_forward!(
                        $recv, $name, ($($arg : $ty),*), $ret
                    );
                )*
            }
        )*

        /// 包装器委托钩子：唯一必需项是内层引用访问器，其余读方法默认全转发。
        /// 自定义行为只需覆盖对应方法；不会因漏写某个带默认体的读法而静默读空表。
        pub trait FlatSourceHooks {
            type Inner: FlatStmtSource + ?Sized;
            fn inner(&self) -> &Self::Inner;
            fn inner_mut(&mut self) -> &mut Self::Inner;

            $(
                $(
                    __flat_source_hooks_default!(
                        $recv, $name, ($($arg : $ty),*), $ret
                    );
                )*
            )*
        }

        // T 即使为 ?Sized（含 trait object）也由 Hooks 的转发方法静态派发。
        impl<T: FlatSourceHooks + ?Sized> FlatStmtSource for T {
            $(
                $(
                    __flat_source_blanket_forward!(
                        $recv, $name, ($($arg : $ty),*), $ret
                    );
                )*
            )*
        }

        /// 通用零拷贝委托器：所有读方法转发给 `self.0`，无装箱/克隆/额外分配。
        #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
        pub struct FlatSourceDelegate<S: ?Sized>(pub S);

        impl<S: FlatStmtSource + ?Sized> FlatSourceHooks for FlatSourceDelegate<S> {
            type Inner = S;
            fn inner(&self) -> &S {
                &self.0
            }
            fn inner_mut(&mut self) -> &mut S {
                &mut self.0
            }
        }
    };
}

define_flat_source! {
    FlatSourceCode {
        ref stmt_count() -> u32;
        ref op(pc: StmtIdx) -> u8;
        ref site(pc: StmtIdx) -> Site;
        ref call_typed_site(pc: StmtIdx) -> Option<(FnId, u32, u16, u32, bool)>;
        ref html_print_site(pc: StmtIdx) -> Option<(ExprIdx, u8)>;
        ref assign_site(pc: StmtIdx) -> Option<(VarRef, ExprIdx)>;
        ref jump_target_site(pc: StmtIdx) -> Option<StmtIdx>;
        ref jump_if_false_site(pc: StmtIdx) -> Option<(ExprIdx, StmtIdx)>;
        mut prepare_function(_fn_id: FnId) -> Result<(), PrepareError> = {
        Ok(())
    };
        ref is_lazy_image() -> bool = {
        false
    };
    }
    FlatSourceValues {
        ref expr_count() -> u32;
        ref expr(e: ExprIdx) -> ExprRec;
        ref expr_const(idx: u32) -> i64;
        ref expr_const_count() -> u32 = {
        0
    };
        ref expr_str(idx: u32) -> u32;
        ref expr_str_count() -> u32 = {
        0
    };
        ref form_count() -> u32;
        ref form(f: FormIdx) -> Form;
        ref form_piece(idx: u32) -> FormPiece;
        ref expr_pool(f: FormIdx) -> &[ExprIdx];
        ref form_piece_count(f: FormIdx) -> u32;
        ref string(id: u32) -> &[u16];
        ref string_count() -> u32;
        ref form_expr_piece(_idx: u32) -> Option<FormExprPiece> = {
        None
    };
        ref dyn_var(_idx: u32) -> Option<DynVarRec> = {
        None
    };
        ref dyn_var_arg(_idx: u32) -> Option<ExprIdx> = {
        None
    };
        ref dyn_var_dim(_idx: u32) -> Option<u32> = {
        None
    };
        ref expr_var_ref(_e: ExprIdx, _fn_id: u32) -> Option<ExprVarRef> = {
        None
    };
    }
    FlatSourceCalls {
        ref function_count() -> u32;
        ref resolve_function(name: &str) -> Option<FnId>;
        ref func(id: FnId) -> &FuncMeta;
        ref func_local_float(_fn_id: FnId) -> u32 = {
        0
    };
        ref func_local_window(_fn_id: FnId) -> Option<u32> = {
        None
    };
        ref for_rec_count() -> u32 = {
        0
    };
        ref for_rec(_idx: u32) -> ForRec = {
        ForRec {
            var: None,
            start: NO_EXPR,
            end: NO_EXPR,
            step: NO_EXPR,
            body: 0,
            next_pc: 0,
        }
    };
        ref switch_case_count() -> u32 = {
        0
    };
        ref switch_case(_idx: u32) -> SwitchCase = {
        SwitchCase {
            kind: 255,
            a: 0,
            b: 0,
            target: 0,
        }
    };
        ref call_expr_count() -> u32 = {
        0
    };
        ref call_expr(_idx: u32) -> CallExprRec = {
        CallExprRec::default()
    };
        ref call_arg_count() -> u32 = {
        0
    };
        ref call_arg(_idx: u32) -> ExprIdx = {
        NO_EXPR
    };
        ref func_params(_fn_id: FnId) -> &[ParamSlot] = {
        &[]
    };
        ref call_arg_spec_count() -> u32 = {
        0
    };
        ref call_arg_spec(_idx: u32) -> CallArgSpec = {
        CallArgSpec {
            expr: NO_EXPR,
            present: false,
        }
    };
        ref func_param_defaults(_fn_id: FnId) -> &[Option<ParamDefault>] = {
        &[]
    };
    }
    FlatSourceTables {
        ref global_counts() -> (u32, u32);
        ref global_int_init() -> &[(u32, i64)] = {
        &[]
    };
        ref global_str_init() -> &[(u32, String)] = {
        &[]
    };
        ref global_real_count() -> u32 = {
        0
    };
        ref global_real_init() -> &[(u32, f64)] = {
        &[]
    };
        ref set_array_rec(_rec: u32) -> Option<SetArrayRec> = {
        None
    };
        ref set_array_val(_idx: u32) -> Option<ExprIdx> = {
        None
    };
        ref varset_rec(_rec: u32) -> Option<VarSetRec> = {
        None
    };
        ref split_rec(_rec: u32) -> Option<SplitRec> = {
        None
    };
        ref w21l4_args(_start: u32, _len: u8) -> &[ExprIdx] = {
        &[]
    };
        ref w21l4_num_dst(_idx: u32) -> Option<VarRef> = {
        None
    };
        ref savevar_name_count() -> usize = {
        0
    };
        ref savevar_name(_idx: u32) -> Option<&str> = {
        None
    };
        ref wait_spec(_pc: StmtIdx) -> Option<crate::wait::WaitSpec> = {
        None
    };
        ref data_section(_pc: StmtIdx) -> Option<&[Vec<crate::vm::DataItem>]> = {
        None
    };
        ref func_local_int_init() -> &[(u32, u32, i64)] = {
        &[]
    };
        ref func_local_str_init() -> &[(u32, u32, u32)] = {
        &[]
    };
        ref global_static_int_reset_slots() -> &[(u32, u32)] = {
        &[]
    };
        ref global_static_int_reset_defaults() -> &[(u32, i64)] = {
        &[]
    };
        ref global_static_str_reset_slots() -> &[(u32, u32)] = {
        &[]
    };
        ref global_static_str_reset_defaults() -> &[(u32, String)] = {
        &[]
    };
        ref global_const_slot(_slot: u32, _is_str: bool) -> bool = {
        false
    };
        ref global_const_ranges() -> &[(u32, u32, bool)] = {
        &[]
    };
    }
    FlatSourceVars {
        ref var_dims(_name: &str, _fn_id: u32) -> Option<VarDims> = {
        None
    };
        ref private_int_init(_fn_id: FnId) -> &[(u32, i64)] = {
        &[]
    };
        ref private_str_init(_fn_id: FnId) -> &[(u32, String)] = {
        &[]
    };
        ref private_const_locals(_fn_id: FnId) -> &[(u32, u32, bool)] = {
        &[]
    };
        ref named_user_var(_name: &str, _fn_id: u32) -> NamedVarLookup = {
        NamedVarLookup::Missing
    };
        ref var_meta_at(_fn_id: u32, _vr: VarRef) -> Option<NamedVar> = {
        None
    };
        ref var_name_at(_fn_id: u32, _vr: VarRef) -> Option<String> = {
        None
    };
        ref getvar_result_slots() -> u32 = {
        0
    };
        ref getvar_count_base() -> u32 = {
        0
    };
        ref getvar_count_slots() -> u32 = {
        0
    };
        ref keyword_var(_name: &str, _fn_id: u32) -> KeywordVarLookup = {
        KeywordVarLookup::Missing
    };
        ref keyword_var_decls() -> Vec<KeywordVarMeta> = {
        Vec::new()
    };
        ref w21_l5_unbound_ref_name(_fn_id: u32, _stmt: StmtIdx) -> Option<String> = {
        None
    };
    }
    FlatSourceDiag {
        ref stmt_source_line(_stmt: StmtIdx) -> Option<i32> = { None };
        ref gap_info(_stmt: StmtIdx) -> Option<(u32, &str)> = {
        None
    };
        ref gap_class(_stmt: StmtIdx) -> Option<GapNeutral> = {
        None
    };
        ref mapped_bytes() -> u64 = {
        0
    };
        ref strings_bytes() -> u64 = {
        0
    };
        ref block_window_bytes() -> u64 = {
        0
    };
        ref block_blocks() -> u32 = {
        0
    };
        ref stmt_erbc_pc(_stmt: StmtIdx) -> Option<u32> = {
        None
    };
    }
}

/// 关键字表变量元数据（`keyword_var` / `keyword_var_decls` 的查询结果）。
///
/// 语义锚：C# `UserDefinedVariableData`（`ErhLoader.cs:305-342`）与 `VariableTerm`。
/// `name` 为声明原名（`#DIM` 声明名），`rank` 1..=3，`dims` 各维尺寸（未用维为 0）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeywordVarMeta {
    pub name: String,
    pub rank: u8,
    pub dims: [u32; 3],
    pub is_chara_data: bool,
    pub is_user: bool,
}

/// `keyword_var` 查询结果：`Missing` 未知名；`Unsupported` 降级期判定不能保证语义的
/// 声明（原因原样携带，GETNUMB 走显式错误而非静默 -1）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum KeywordVarLookup {
    Missing,
    Found(KeywordVarMeta),
    Unsupported(String),
}

/// 表达式首参还原出的变量引用名。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExprVarRef {
    /// 变量名（用户变量为声明原名；系统变量为源码中的系统名）。
    pub name: String,
    /// 是否系统变量（决定 GETNUM 第一跳走系统表还是用户 ERD 第二跳）。
    pub is_system: bool,
}

/// 降级期算好的用户变量寻址信息（GETVAR/GETVARS 运行期按名解析用）。
///
/// `kind` 取 `VAR_LOCAL_INT`/`VAR_LOCAL_STR`/`VAR_GLOBAL_INT`/`VAR_GLOBAL_STR`；
/// `base` 对 Local 槽是帧内相对下标（执行期再加 `Frame::int_base/str_base`），
/// 对 Global 槽是全局数组的绝对下标（已含 `global_int_base/global_str_base`）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NamedVar {
    pub kind: u8,
    pub base: u32,
    pub len: u32,
    pub rank: u8,
    pub dims: [u32; 3],
    pub is_str: bool,
}

/// 名字查询结果。`Unsupported` 是降级期就判定当前运行期不能保证该声明语义的绑定
/// （REF/CONST/CHARADATA/浮点/重复声明等，原因原样来自降级计划）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NamedVarLookup {
    Missing,
    Found(NamedVar),
    Unsupported(String),
}

/// 按函数下标与名字索引的用户变量表。键一律归一成 ASCII 大写
/// （Emuera 标识符 `OrdinalIgnoreCase`；Kotlin `userVar` 的 upperOf 回退）。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NamedVarTable {
    result_slots: u32,
    count_base: u32,
    count_slots: u32,
    private: Vec<BTreeMap<String, NamedVarLookup>>,
    globals: BTreeMap<String, NamedVarLookup>,
    /// 声明原名反查（键 = `(kind, base)`，值 = 声明原名）；`insert_private`/`insert_global`
    /// 登记 `Found` 时同步写入。FlatImage 的 GETNUM/ERDNAME 首参还原与关键字表元数据用。
    private_names: Vec<HashMap<(u8, u32), String>>,
    global_names: HashMap<(u8, u32), String>,
}

/// ERB 标识符大小写归一：ASCII 仍走零额外语义变化的 `to_ascii_uppercase`，
/// 非 ASCII 走 Unicode `to_uppercase`（与 C# OrdinalIgnoreCase/Kotlin upperOf
/// 对标识符的折叠口径一致；保留 ß→SS 等 Unicode 映射）。
pub(crate) fn upper_ident(s: &str) -> String {
    if s.is_ascii() {
        s.to_ascii_uppercase()
    } else {
        s.to_uppercase()
    }
}

impl NamedVarTable {
    pub fn new(result_slots: u32, count_base: u32, count_slots: u32) -> Self {
        Self {
            result_slots,
            count_base,
            count_slots,
            private: Vec::new(),
            globals: BTreeMap::new(),
            private_names: Vec::new(),
            global_names: HashMap::new(),
        }
    }
    pub fn insert_private(&mut self, fn_id: u32, name: &str, value: NamedVarLookup) {
        let idx = fn_id as usize;
        if self.private.len() <= idx {
            self.private.resize_with(idx + 1, BTreeMap::new);
            self.private_names.resize_with(idx + 1, HashMap::new);
        }
        if let NamedVarLookup::Found(nv) = &value {
            self.private_names[idx].insert((nv.kind, nv.base), name.to_string());
        }
        self.private[idx].insert(upper_ident(name), value);
    }
    pub fn insert_global(&mut self, name: &str, value: NamedVarLookup) {
        if let NamedVarLookup::Found(nv) = &value {
            self.global_names.insert((nv.kind, nv.base), name.to_string());
        }
        self.globals.insert(upper_ident(name), value);
    }
    pub fn result_slots(&self) -> u32 {
        self.result_slots
    }
    pub fn count_base(&self) -> u32 {
        self.count_base
    }
    pub fn count_slots(&self) -> u32 {
        self.count_slots
    }
    pub fn lookup(&self, name: &str, fn_id: u32) -> NamedVarLookup {
        // 建表时键已统一大写（insert_private/insert_global），这里复用「精确 → ASCII
        // 大写回退」helper 保持函数/变量按名解析同一规则；私有优先于全局。
        if let Some(m) = self.private.get(fn_id as usize) {
            if let Some(v) = resolve_btree_name_exact_then_upper(m, name) {
                return v.clone();
            }
        }
        match resolve_btree_name_exact_then_upper(&self.globals, name) {
            Some(v) => v.clone(),
            None => NamedVarLookup::Missing,
        }
    }
    /// `(kind, base)` → 声明原名（当前函数私有优先，其次全局）。
    pub fn declared_name(&self, kind: u8, base: u32, fn_id: u32) -> Option<&str> {
        if let Some(m) = self.private_names.get(fn_id as usize) {
            if let Some(n) = m.get(&(kind, base)) {
                return Some(n.as_str());
            }
        }
        self.global_names.get(&(kind, base)).map(String::as_str)
    }
    /// GETNUMB / ERD 表装载的 `keyword_var` 视图：先按 GETVAR 语义查用户变量，再把
    /// `NamedVar` 转成 `KeywordVarMeta`（`is_user = true`；FlatImage 的 `NamedVar` 不携带
    /// `CHARADATA` 位，此路径一律 `is_chara_data = false`，运行时 `AdaptedImage` 以镜像
    /// 自带元数据为准）。
    pub fn keyword_var(&self, name: &str, fn_id: u32) -> KeywordVarLookup {
        match self.lookup(name, fn_id) {
            NamedVarLookup::Missing => KeywordVarLookup::Missing,
            NamedVarLookup::Unsupported(reason) => KeywordVarLookup::Unsupported(reason),
            NamedVarLookup::Found(nv) => KeywordVarLookup::Found(KeywordVarMeta {
                name: upper_ident(name),
                rank: nv.rank,
                dims: nv.dims,
                is_chara_data: false,
                is_user: true,
            }),
        }
    }
    /// 枚举本镜像全部用户 `#DIM` 声明（`name` 统一大写，按名去重、保留首次出现）。
    /// 每个名字桶内部按 ASCII 大写名排序，消除底层 `HashMap` 随机迭代顺序；稳定优先级为
    /// 函数下标升序的私有声明，其后全局声明。
    pub fn keyword_var_decls(&self) -> Vec<KeywordVarMeta> {
        let mut out: Vec<KeywordVarMeta> = Vec::new();
        let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
        let mut push = |nv: &NamedVar, name_upper: &str| {
            if !seen.insert(name_upper.to_string()) {
                return;
            }
            out.push(KeywordVarMeta {
                name: name_upper.to_string(),
                rank: nv.rank,
                dims: nv.dims,
                is_chara_data: false,
                is_user: true,
            });
        };
        for m in &self.private {
            for (up, v) in m {
                if let NamedVarLookup::Found(nv) = v {
                    push(nv, up);
                }
            }
        }
        for (up, v) in &self.globals {
            if let NamedVarLookup::Found(nv) = v {
                push(nv, up);
            }
        }
        out
    }
}

/// `stmt_pcs` 表中的「无源 pc」哨兵（手工镜像 / 降级哨兵语句）。
pub const NO_ERBC_PC: u32 = u32::MAX;

/// 平铺镜像（FlatImage）：所有 M0 表一次载入。
// W17-L4：含 `f64` Real 初值，无法派生 `Eq`（f64 无 Eq）；`PartialEq` 足够断言。
/// 镜像/Builer 共用的追加标量表（ImageTables 第1批：全局初值/复位布局/SAVEVAR名单）。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ImageTables {
    pub funcs: Vec<FuncMeta>,
    pub ops: Vec<u8>,
    pub sites: Vec<Site>,
    pub exprs: Vec<ExprRec>,
    pub expr_consts: Vec<i64>,
    pub expr_str_ids: Vec<u32>,
    pub forms: Vec<Form>,
    pub pieces: Vec<FormPiece>,
    pub expr_pool: Vec<Vec<ExprIdx>>,
    pub strings: Vec<Vec<u16>>,
    pub call_exprs: Vec<CallExprRec>,
    pub call_args: Vec<ExprIdx>,
    pub global_int_init: Vec<(u32, i64)>,
    pub global_str_init: Vec<(u32, String)>,
    pub global_real_init: Vec<(u32, f64)>,
    pub global_static_int_reset_slots: Vec<(u32, u32)>,
    pub global_static_int_reset_defaults: Vec<(u32, i64)>,
    pub global_static_str_reset_slots: Vec<(u32, u32)>,
    pub global_static_str_reset_defaults: Vec<(u32, String)>,
    pub savevar_names: Vec<String>,
    pub func_params: Vec<Vec<ParamSlot>>,
    pub func_param_defaults: Vec<Vec<Option<ParamDefault>>>,
    pub func_local_int_init: Vec<(u32, u32, i64)>,
    pub func_local_str_init: Vec<(u32, u32, u32)>,
    pub func_local_float: Vec<u32>,
    // L32-P3-4：原分居 FlatImage / ProgramBuilder 的剩余主表与元数据，统一为镜像唯一权威。
    pub globals_int: u32,
    pub globals_str: u32,
    pub globals_real: u32,
    pub block_blocks: u32,
    pub stmt_pcs: Vec<u32>,
    pub private_int_init: Vec<Vec<(u32, i64)>>,
    pub private_str_init: Vec<Vec<(u32, String)>>,
    pub private_const_locals: Vec<Vec<(u32, u32, bool)>>,
    pub global_const: Vec<(u32, u32, bool)>,
    pub split_recs: Vec<SplitRec>,
    pub set_array_recs: Vec<SetArrayRec>,
    pub set_array_vals: Vec<ExprIdx>,
    pub for_recs: Vec<ForRec>,
    pub switch_cases: Vec<SwitchCase>,
    pub call_arg_specs: Vec<CallArgSpec>,
    pub w21l4_args: Vec<ExprIdx>,
    pub w21l4_num_dst: Vec<VarRef>,
    pub wait_specs: Vec<Option<crate::wait::WaitSpec>>,
    pub form_expr_pieces: Vec<FormExprPiece>,
    pub dyn_vars: Vec<DynVarRec>,
    pub dyn_var_args: Vec<ExprIdx>,
    pub dyn_var_dims: Vec<u32>,
    pub varset_recs: Vec<VarSetRec>,
    pub named_vars: NamedVarTable,
    pub stmt_source_lines: Vec<Option<i32>>,
    pub data_sections: std::collections::BTreeMap<StmtIdx, Vec<Vec<crate::vm::DataItem>>>,

}

/// L32-P3-4：剩余主表的唯一追加实现。FlatImage / ProgramBuilder 的同名入口只做薄委托；
/// 两者 Deref/DerefMut 同一 `ImageTables`，不再各持一份平行 Vec。
impl ImageTables {
    pub fn add_split_rec(&mut self, rec: SplitRec) -> u32 {
        self.split_recs.push(rec);
        (self.split_recs.len() - 1) as u32
    }

    pub fn push_w21l4_args(&mut self, args: &[ExprIdx]) -> u32 {
        let start = self.w21l4_args.len() as u32;
        self.w21l4_args.extend_from_slice(args);
        start
    }

    pub fn push_w21l4_num_dst(&mut self, dst: Option<VarRef>) -> u32 {
        match dst {
            Some(v) => {
                self.w21l4_num_dst.push(v);
                (self.w21l4_num_dst.len() - 1) as u32
            }
            None => u32::MAX,
        }
    }

    pub fn push_set_array_val(&mut self, e: ExprIdx) -> u32 {
        self.set_array_vals.push(e);
        (self.set_array_vals.len() - 1) as u32
    }

    pub fn add_set_array_rec(&mut self, rec: SetArrayRec) -> u32 {
        self.set_array_recs.push(rec);
        (self.set_array_recs.len() - 1) as u32
    }

    pub fn add_varset_rec(&mut self, rec: VarSetRec) -> u32 {
        self.varset_recs.push(rec);
        (self.varset_recs.len() - 1) as u32
    }

    pub fn add_call_arg_spec(&mut self, spec: CallArgSpec) -> u32 {
        self.call_arg_specs.push(spec);
        (self.call_arg_specs.len() - 1) as u32
    }
}

/// 函数名精确索引：开放寻址 + FNV-1a，直接比较 `FuncMeta.name`，不持有
/// 13 万份名字 String 克隆；内存只占紧凑 `Vec<u32>`，解析无 SipHash。
#[derive(Clone, Debug, PartialEq, Default)]
struct FuncNameIndex {
    slots: Vec<u32>,
    mask: usize,
}

impl FuncNameIndex {
    #[inline]
    fn fnv1a(bytes: &[u8]) -> u64 {
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        for &b in bytes {
            h ^= b as u64;
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
        h
    }

    fn build(funcs: &[FuncMeta]) -> Result<Self, &'static str> {
        if funcs.is_empty() {
            return Ok(Self::default());
        }
        let cap = (funcs.len().saturating_mul(2)).next_power_of_two().max(16);
        let mask = cap - 1;
        let mut slots = vec![0u32; cap];
        for (i, f) in funcs.iter().enumerate() {
            let mut idx = (Self::fnv1a(f.name.as_bytes()) as usize) & mask;
            loop {
                let cur = slots[idx];
                if cur == 0 {
                    slots[idx] = (i as u32) + 1;
                    break;
                }
                if funcs[(cur - 1) as usize].name == f.name {
                    return Err("duplicate function name");
                }
                idx = (idx + 1) & mask;
            }
        }
        Ok(Self { slots, mask })
    }

    #[inline]
    fn get(&self, name: &str, funcs: &[FuncMeta]) -> Option<FnId> {
        if self.slots.is_empty() {
            return None;
        }
        let mut idx = (Self::fnv1a(name.as_bytes()) as usize) & self.mask;
        loop {
            let cur = self.slots[idx];
            if cur == 0 {
                return None;
            }
            let id = cur - 1;
            if funcs[id as usize].name == name {
                return Some(id);
            }
            idx = (idx + 1) & self.mask;
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct FlatImage {
    name_index: FuncNameIndex,
    /// 所有逻辑主表、元数据与运行时表均归此共享结构；FlatImage 只额外持有函数名索引。
    tables: ImageTables,
}

impl FlatImage {
    fn tables(&self) -> &ImageTables { &self.tables }

    pub fn string_count_u(&self) -> u32 {
        self.strings.len() as u32
    }
    pub fn stmt_count_u(&self) -> u32 {
        self.ops.len() as u32
    }
    pub fn function_count_u(&self) -> u32 {
        self.funcs.len() as u32
    }
}

impl std::ops::Deref for FlatImage {
    type Target = ImageTables;
    fn deref(&self) -> &ImageTables { &self.tables }
}
impl std::ops::DerefMut for FlatImage {
    fn deref_mut(&mut self) -> &mut ImageTables { &mut self.tables }
}

/// 懒降级（w7-lazy）：把 `ProgramBuilder` 的追加面原样加到 `FlatImage` 上，供运行时
/// 逐个函数体追加降级结果（append-only，已分配的 `StmtIdx`/`ExprIdx`/`FormIdx` 不变）。
/// 方法体与 `ProgramBuilder` 同名方法同构（同一张表、同一个下标空间）。
impl FlatImage {
    pub fn set_named_vars(&mut self, table: NamedVarTable) {
        self.named_vars = table;
    }
    pub fn globals(&mut self, ints: u32, strs: u32) {
        self.globals_int = ints;
        self.globals_str = strs;
    }
    pub fn push_global_int_init(&mut self, idx: u32, value: i64) {
        self.global_int_init.push((idx, value));
    }
    pub fn push_global_str_init(&mut self, idx: u32, value: String) {
        self.global_str_init.push((idx, value));
    }
    /// 追加 SAVEVAR 变量名子集侧表条目，返回其下标（lazy LowerSink 装配入口）。
    pub fn push_savevar_name(&mut self, name: String) -> u32 {
        let start = self.savevar_names.len() as u32;
        self.savevar_names.push(name);
        start
    }
    /// W17-L4：声明 Real 全局槽数量（FLOAT 通道；与 `globals(ints, strs)` 独立）。
    pub fn globals_real(&mut self, n: u32) {
        self.globals_real = n;
    }
    /// W17-L4：追加一条 Real 全局初值 `(槽下标, f64)`。
    pub fn push_global_real_init(&mut self, idx: u32, value: f64) {
        self.global_real_init.push((idx, value));
    }
    /// 追加一条动态私有 INT 压帧初值（`#DIM CONST YOUBI = ...` 等）。
    pub fn push_func_local_int_init(&mut self, fn_id: u32, slot: u32, value: i64) {
        self.func_local_int_init.push((fn_id, slot, value));
    }
    /// 追加一条动态私有 STR 压帧初值（字符串池下标）。
    pub fn push_func_local_str_init(&mut self, fn_id: u32, slot: u32, sid: u32) {
        self.func_local_str_init.push((fn_id, slot, sid));
    }

    /// W20-L2 B5：写入某函数的私有 FLOAT 帧槽数（runtime 降载后、`finish`/`KernelExec::new` 前）。
    pub fn set_func_local_float(&mut self, fn_id: u32, count: u32) {
        let i = fn_id as usize;
        if self.func_local_float.len() <= i {
            self.func_local_float.resize(i + 1, 0);
        }
        self.func_local_float[i] = count;
    }
    /// 追加 SPLIT 记录，返回其在 `split_recs` 中的下标。
    pub fn add_split_rec(&mut self, rec: SplitRec) -> u32 {
        self.tables.add_split_rec(rec)
    }
    /// [rall-l4] `Site::W21L4` 变长实参侧表（`FlatImage` 作为 `LowerSink` 时的装配入口）。
    pub fn push_w21l4_args(&mut self, args: &[ExprIdx]) -> u32 {
        self.tables.push_w21l4_args(args)
    }

    /// [rall-l4] `Site::W21L4` 命中标志目标侧表；返回下标（`u32::MAX` 表示不落表）。
    pub fn push_w21l4_num_dst(&mut self, dst: Option<VarRef>) -> u32 {
        self.tables.push_w21l4_num_dst(dst)
    }
    pub fn push_set_array_val(&mut self, e: ExprIdx) -> u32 {
        self.tables.push_set_array_val(e)
    }
    pub fn set_array_val_count(&self) -> u32 {
        self.set_array_vals.len() as u32
    }
    pub fn add_set_array_rec(&mut self, rec: SetArrayRec) -> u32 {
        self.tables.add_set_array_rec(rec)
    }
    pub fn add_varset_rec(&mut self, rec: VarSetRec) -> u32 {
        self.tables.add_varset_rec(rec)
    }
    pub fn set_block_blocks(&mut self, n: u32) {
        self.block_blocks = n;
    }
    pub fn push_string(&mut self, s: &str) -> u32 {
        self.strings.push(s.encode_utf16().collect());
        (self.strings.len() - 1) as u32
    }
    pub fn push_string_units(&mut self, u: &[u16]) -> u32 {
        self.strings.push(u.to_vec());
        (self.strings.len() - 1) as u32
    }
    /// W17-L4：关键字下标 `var[dim, keyword]` 编码（与 `ProgramBuilder::keyword_index` 同构，
    /// 供 lazy 路径直接追加到 append-only 的 `FlatImage`）。
    pub fn keyword_index(&mut self, var_name: &str, dim: u32, keyword: ExprIdx) -> ExprIdx {
        let sid = self.push_string(var_name);
        self.expr_str_ids.push(sid);
        let str_ref = (self.expr_str_ids.len() - 1) as u32;
        self.expr_consts.push(dim as i64);
        let off = (self.expr_consts.len() - 1) as u32;
        self.expr_consts.push(keyword as i64);
        self.add_expr(EXPR_KEYWORD_INDEX, str_ref, off)
    }
    pub fn add_expr(&mut self, kind: u8, a: u32, b: u32) -> ExprIdx {
        self.exprs.push(ExprRec { kind, a, b });
        (self.exprs.len() - 1) as u32
    }
    pub fn add_form_expr(&mut self, pieces: &[FormExprPiece]) -> ExprIdx {
        let start = self.form_expr_pieces.len() as u32;
        self.form_expr_pieces.extend_from_slice(pieces);
        self.add_expr(EXPR_FORM, start, pieces.len() as u32)
    }
    pub fn add_dyn_var_ref(
        &mut self,
        base_kind: u8,
        base_slot: u32,
        dims: &[u32],
        args: &[ExprIdx],
    ) -> u32 {
        let dims_start = self.dyn_var_dims.len() as u32;
        self.dyn_var_dims.extend_from_slice(dims);
        let args_start = self.dyn_var_args.len() as u32;
        self.dyn_var_args.extend_from_slice(args);
        self.dyn_vars.push(DynVarRec {
            base_kind,
            base_slot,
            args_start,
            args_len: args.len() as u32,
            dims_start,
            dims_len: dims.len() as u32,
        });
        (self.dyn_vars.len() - 1) as u32
    }
    pub fn int_const(&mut self, v: i64) -> ExprIdx {
        self.expr_consts.push(v);
        let idx = (self.expr_consts.len() - 1) as u32;
        self.add_expr(EXPR_INT, idx, 0)
    }
    pub fn str_const(&mut self, s: &str) -> ExprIdx {
        let sid = self.push_string(s);
        self.expr_str_ids.push(sid);
        let idx = (self.expr_str_ids.len() - 1) as u32;
        self.add_expr(EXPR_STR, idx, 0)
    }
    pub fn var_expr(&mut self, var: VarRef) -> ExprIdx {
        if matches!(var, VarRef::RefElem { .. }) {
            // 运行期瞬时 REF 元素无静态表达式编码；旧签名以 NO_EXPR 哨兵 fail-closed。
            // 新调用方使用 try_var_expr 得到显式错误，不再 unreachable panic。
            return NO_EXPR;
        }
        let kind = match var {
            VarRef::LocalInt(_) => EXPR_LOCAL_INT,
            VarRef::LocalFloat(_) => EXPR_LOCAL_REAL,
            VarRef::LocalStr(_) => EXPR_LOCAL_STR,
            VarRef::ArgInt(_) => EXPR_ARG_INT,
            VarRef::ArgStr(_) => EXPR_ARG_STR,
            VarRef::GlobalInt(_) => EXPR_GLOBAL_INT,
            VarRef::GlobalStr(_) => EXPR_GLOBAL_STR,
            VarRef::SystemCount => EXPR_SYSTEM_COUNT,
            VarRef::SysInt(_) => EXPR_SYS_INT,
            VarRef::SysStr(_) => EXPR_SYS_STR,
            VarRef::DynInt(_) => EXPR_DYN_INT,
            VarRef::DynStr(_) => EXPR_DYN_STR,
            VarRef::UnboundRef => EXPR_UNBOUND_REF,
            VarRef::GlobalReal(_) => EXPR_GLOBAL_REAL,
            VarRef::RefElem { .. } => EXPR_INT,
        };
        self.add_expr(kind, var.index(), 0)
    }
    /// 可失败版本：运行期瞬时 `RefElem` 不属于静态表达式镜像，返回 `Err` 而非 panic。
    pub fn try_var_expr(&mut self, var: VarRef) -> Result<ExprIdx, &'static str> {
        if matches!(var, VarRef::RefElem { .. }) {
            return Err("RefElem is runtime-resolved and cannot be encoded into a static expr");
        }
        Ok(self.var_expr(var))
    }
    pub fn add_sys_ref(&mut self, name: &str, indices: &[ExprIdx]) -> u32 {
        let name_sid = self.push_string(name);
        let arg_start = self.call_args.len() as u32;
        self.call_args.extend_from_slice(indices);
        self.call_exprs.push(CallExprRec {
            name: name_sid,
            arg_start,
            arg_len: indices.len() as u32,
        });
        (self.call_exprs.len() - 1) as u32
    }
    pub fn float_const(&mut self, v: f64) -> ExprIdx {
        let bits = v.to_bits();
        self.expr_consts.push((bits & 0xFFFF_FFFF) as i64);
        let lo = (self.expr_consts.len() - 1) as u32;
        self.expr_consts.push((bits >> 32) as i64);
        self.add_expr(EXPR_FLOAT, lo, 0)
    }
    pub fn ternary(&mut self, cond: ExprIdx, t: ExprIdx, f: ExprIdx) -> ExprIdx {
        self.expr_consts.push(t as i64);
        let idx = (self.expr_consts.len() - 1) as u32;
        self.expr_consts.push(f as i64);
        self.add_expr(EXPR_TERNARY, cond, idx)
    }
    pub fn add_func_call(&mut self, name: &str, args: &[ExprIdx]) -> ExprIdx {
        let name_sid = self.push_string(name);
        let arg_start = self.call_args.len() as u32;
        self.call_args.extend_from_slice(args);
        self.call_exprs.push(CallExprRec {
            name: name_sid,
            arg_start,
            arg_len: args.len() as u32,
        });
        let call_idx = (self.call_exprs.len() - 1) as u32;
        self.add_expr(EXPR_FUNC_CALL, call_idx, 0)
    }
    pub fn binary(&mut self, kind: u8, a: ExprIdx, b: ExprIdx) -> ExprIdx {
        self.add_expr(kind, a, b)
    }
    pub fn unary(&mut self, kind: u8, a: ExprIdx) -> ExprIdx {
        self.add_expr(kind, a, 0)
    }
    pub fn literal_form(&mut self, text: &str) -> FormIdx {
        let sid = self.push_string(text);
        let piece = self.pieces.len() as u32;
        let len = self.strings[sid as usize].len() as u32;
        // 空字面量归一为零个片段：Text 的非零长度是类型不变量，不再写 (0,0) 哨兵。
        if len > 0 {
            self.pieces.push(FormPiece::Text { unit_start: 0, unit_len: len });
        }
        self.forms.push(Form {
            template_str: sid,
            piece_start: piece,
            piece_len: u32::from(len > 0),
        });
        self.expr_pool.push(Vec::new());
        (self.forms.len() - 1) as u32
    }
    pub fn template_form(&mut self, template: &str, placeholder_exprs: &[ExprIdx]) -> FormIdx {
        let template_units: Vec<u16> = template.encode_utf16().collect();
        let sid = self.push_string_units(&template_units);
        let piece_start = self.pieces.len() as u32;
        let mut pieces = Vec::new();
        let mut i = 0usize;
        let mut seg_start = 0usize;
        while i < template_units.len() {
            if template_units[i] == b'{' as u16 {
                if i > seg_start {
                    pieces.push(FormPiece::Text {
                        unit_start: seg_start as u32,
                        unit_len: (i - seg_start) as u32,
                    });
                }
                // 跳过占位文本到 '}'
                let mut j = i + 1;
                while j < template_units.len() && template_units[j] != b'}' as u16 {
                    j += 1;
                }
                pieces.push(FormPiece::Placeholder);
                i = if j < template_units.len() { j + 1 } else { j };
                seg_start = i;
            } else {
                i += 1;
            }
        }
        if seg_start < template_units.len() {
            pieces.push(FormPiece::Text {
                unit_start: seg_start as u32,
                unit_len: (template_units.len() - seg_start) as u32,
            });
        }
        self.pieces.extend_from_slice(&pieces);
        let form = Form {
            template_str: sid,
            piece_start,
            piece_len: pieces.len() as u32,
        };
        self.forms.push(form);
        self.expr_pool.push(placeholder_exprs.to_vec());
        (self.forms.len() - 1) as u32
    }

    pub fn add_func(&mut self, meta: FuncMeta) -> FnId {
        self.funcs.push(meta);
        (self.funcs.len() - 1) as u32
    }
    pub fn set_func_params(&mut self, fn_id: FnId, params: Vec<ParamSlot>) {
        let i = fn_id as usize;
        if self.func_params.len() <= i {
            self.func_params.resize(i + 1, Vec::new());
        }
        self.func_params[i] = params;
    }
    pub fn add_call_arg_spec(&mut self, spec: CallArgSpec) -> u32 {
        self.tables.add_call_arg_spec(spec)
    }
    pub fn set_func_param_defaults(&mut self, fn_id: FnId, defs: Vec<Option<ParamDefault>>) {
        let i = fn_id as usize;
        if self.func_param_defaults.len() <= i {
            self.func_param_defaults.resize(i + 1, Vec::new());
        }
        self.func_param_defaults[i] = defs;
    }
    pub fn add_stmt(&mut self, op: u8, site: Site) -> StmtIdx {
        self.ops.push(op);
        self.sites.push(site);
        self.stmt_pcs.push(NO_ERBC_PC);
        self.stmt_source_lines.push(None);
        (self.ops.len() - 1) as u32
    }

    /// 登记某条已分配语句的 erbc 源 pc（诊断上下文用；不参与二进制编码）。
    pub fn set_stmt_erbc_pc(&mut self, stmt: StmtIdx, erbc_pc: u32) {
        let idx = stmt as usize;
        if self.stmt_pcs.len() <= idx {
            self.stmt_pcs.resize(idx + 1, NO_ERBC_PC);
        }
        self.stmt_pcs[idx] = erbc_pc;
    }
    pub fn set_stmt_source_line(&mut self, stmt: StmtIdx, line: i32) {
        let idx = stmt as usize;
        if self.stmt_source_lines.len() <= idx {
            self.stmt_source_lines.resize(idx + 1, None);
        }
        self.stmt_source_lines[idx] = Some(line);
    }
    /// W29：登记 PRINTDATA/STRDATA 的静态数据节。
    pub fn add_data_section(&mut self, pc: StmtIdx, groups: Vec<Vec<crate::vm::DataItem>>) {
        self.data_sections.insert(pc, groups);
    }

    /// 懒降级：登记指定语句的输入等待规格（与 `ProgramBuilder::set_wait_spec` 写同一侧表）。
    pub fn set_wait_spec(&mut self, pc: StmtIdx, spec: crate::wait::WaitSpec) {
        let idx = pc as usize;
        if self.wait_specs.len() <= idx {
            self.wait_specs.resize(idx + 1, None);
        }
        self.wait_specs[idx] = Some(spec);
    }

    /// 懒降级：把某个函数的 `[entry, end)` 语句窗口写进函数表（先降级成功再调用）。
    pub fn set_func_window(&mut self, fn_id: FnId, entry: StmtIdx, end: StmtIdx) {
        if let Some(f) = self.funcs.get_mut(fn_id as usize) {
            f.entry = entry;
            f.end = end;
        }
    }

    /// 懒降级：取函数当前已发布的语句窗口（未降级时为 `(0, 0)`）。
    pub fn func_window(&self, fn_id: FnId) -> Option<(StmtIdx, StmtIdx)> {
        self.funcs.get(fn_id as usize).map(|f| (f.entry, f.end))
    }

    /// 懒降级检查点：唯一快照就是共享 `ImageTables`；函数名索引可由其 funcs 重建。
    pub fn checkpoint(&self) -> FlatImageCheckpoint {
        FlatImageCheckpoint { tables: self.tables.clone() }
    }

    /// 懒降级轻量检查点（仅记录各追加表长度；lower_body 只追加并向新语句槽写元数据）。
    /// 供 `LazyState::ensure` 热路径使用，避免每降级一个函数就深克隆整张镜像表。
    pub fn checkpoint_append(&self) -> FlatImageAppendCheckpoint {
        FlatImageAppendCheckpoint {
            funcs: self.funcs.len(),
            ops: self.ops.len(),
            sites: self.sites.len(),
            exprs: self.exprs.len(),
            expr_consts: self.expr_consts.len(),
            expr_str_ids: self.expr_str_ids.len(),
            forms: self.forms.len(),
            pieces: self.pieces.len(),
            expr_pool: self.expr_pool.len(),
            strings: self.strings.len(),
            call_exprs: self.call_exprs.len(),
            call_args: self.call_args.len(),
            global_int_init: self.global_int_init.len(),
            global_str_init: self.global_str_init.len(),
            global_real_init: self.global_real_init.len(),
            global_static_int_reset_slots: self.global_static_int_reset_slots.len(),
            global_static_int_reset_defaults: self.global_static_int_reset_defaults.len(),
            global_static_str_reset_slots: self.global_static_str_reset_slots.len(),
            global_static_str_reset_defaults: self.global_static_str_reset_defaults.len(),
            savevar_names: self.savevar_names.len(),
            func_params: self.func_params.len(),
            func_param_defaults: self.func_param_defaults.len(),
            func_local_int_init: self.func_local_int_init.len(),
            func_local_str_init: self.func_local_str_init.len(),
            func_local_float: self.func_local_float.len(),
            stmt_pcs: self.stmt_pcs.len(),
            private_int_init: self.private_int_init.len(),
            private_str_init: self.private_str_init.len(),
            private_const_locals: self.private_const_locals.len(),
            global_const: self.global_const.len(),
            split_recs: self.split_recs.len(),
            set_array_recs: self.set_array_recs.len(),
            set_array_vals: self.set_array_vals.len(),
            for_recs: self.for_recs.len(),
            switch_cases: self.switch_cases.len(),
            call_arg_specs: self.call_arg_specs.len(),
            w21l4_args: self.w21l4_args.len(),
            w21l4_num_dst: self.w21l4_num_dst.len(),
            wait_specs: self.wait_specs.len(),
            form_expr_pieces: self.form_expr_pieces.len(),
            dyn_vars: self.dyn_vars.len(),
            dyn_var_args: self.dyn_var_args.len(),
            dyn_var_dims: self.dyn_var_dims.len(),
            varset_recs: self.varset_recs.len(),
            stmt_source_lines: self.stmt_source_lines.len(),
        }
    }

    /// `checkpoint_append` 对应回滚：截掉降级期间追加的表尾，并丢弃新语句槽的数据节。
    pub fn rollback_append(&mut self, cp: &FlatImageAppendCheckpoint) {
        self.funcs.truncate(cp.funcs);
        self.ops.truncate(cp.ops);
        self.sites.truncate(cp.sites);
        self.exprs.truncate(cp.exprs);
        self.expr_consts.truncate(cp.expr_consts);
        self.expr_str_ids.truncate(cp.expr_str_ids);
        self.forms.truncate(cp.forms);
        self.pieces.truncate(cp.pieces);
        self.expr_pool.truncate(cp.expr_pool);
        self.strings.truncate(cp.strings);
        self.call_exprs.truncate(cp.call_exprs);
        self.call_args.truncate(cp.call_args);
        self.global_int_init.truncate(cp.global_int_init);
        self.global_str_init.truncate(cp.global_str_init);
        self.global_real_init.truncate(cp.global_real_init);
        self.global_static_int_reset_slots.truncate(cp.global_static_int_reset_slots);
        self.global_static_int_reset_defaults.truncate(cp.global_static_int_reset_defaults);
        self.global_static_str_reset_slots.truncate(cp.global_static_str_reset_slots);
        self.global_static_str_reset_defaults.truncate(cp.global_static_str_reset_defaults);
        self.savevar_names.truncate(cp.savevar_names);
        self.func_params.truncate(cp.func_params);
        self.func_param_defaults.truncate(cp.func_param_defaults);
        self.func_local_int_init.truncate(cp.func_local_int_init);
        self.func_local_str_init.truncate(cp.func_local_str_init);
        self.func_local_float.truncate(cp.func_local_float);
        self.stmt_pcs.truncate(cp.stmt_pcs);
        self.private_int_init.truncate(cp.private_int_init);
        self.private_str_init.truncate(cp.private_str_init);
        self.private_const_locals.truncate(cp.private_const_locals);
        self.global_const.truncate(cp.global_const);
        self.split_recs.truncate(cp.split_recs);
        self.set_array_recs.truncate(cp.set_array_recs);
        self.set_array_vals.truncate(cp.set_array_vals);
        self.for_recs.truncate(cp.for_recs);
        self.switch_cases.truncate(cp.switch_cases);
        self.call_arg_specs.truncate(cp.call_arg_specs);
        self.w21l4_args.truncate(cp.w21l4_args);
        self.w21l4_num_dst.truncate(cp.w21l4_num_dst);
        self.wait_specs.truncate(cp.wait_specs);
        self.form_expr_pieces.truncate(cp.form_expr_pieces);
        self.dyn_vars.truncate(cp.dyn_vars);
        self.dyn_var_args.truncate(cp.dyn_var_args);
        self.dyn_var_dims.truncate(cp.dyn_var_dims);
        self.varset_recs.truncate(cp.varset_recs);
        self.stmt_source_lines.truncate(cp.stmt_source_lines);
        self.data_sections.split_off(&(cp.ops as u32));
    }

    /// 懒降级回滚：整张共享表恢复，并从恢复后的 funcs 重建精确名字索引。
    pub fn rollback(&mut self, cp: &FlatImageCheckpoint) {
        self.tables.clone_from(&cp.tables);
        self.name_index = FuncNameIndex::build(&self.funcs).unwrap_or_default();
    }
}

/// 懒降级检查点：单一共享表快照（取代散装逐字段长度/副本）。
#[derive(Clone, Debug, PartialEq)]
pub struct FlatImageCheckpoint {
    tables: ImageTables,
}

/// 追加式检查点（`LazyState::ensure` 热路径）：只记各表长度，降级失败时截回。
#[derive(Clone, Debug, PartialEq)]
pub struct FlatImageAppendCheckpoint {
    funcs: usize, ops: usize, sites: usize, exprs: usize, expr_consts: usize,
    expr_str_ids: usize, forms: usize, pieces: usize, expr_pool: usize, strings: usize,
    call_exprs: usize, call_args: usize, global_int_init: usize, global_str_init: usize,
    global_real_init: usize, global_static_int_reset_slots: usize,
    global_static_int_reset_defaults: usize, global_static_str_reset_slots: usize,
    global_static_str_reset_defaults: usize, savevar_names: usize, func_params: usize,
    func_param_defaults: usize, func_local_int_init: usize, func_local_str_init: usize,
    func_local_float: usize, stmt_pcs: usize, private_int_init: usize,
    private_str_init: usize, private_const_locals: usize, global_const: usize,
    split_recs: usize, set_array_recs: usize, set_array_vals: usize, for_recs: usize,
    switch_cases: usize, call_arg_specs: usize, w21l4_args: usize, w21l4_num_dst: usize,
    wait_specs: usize, form_expr_pieces: usize, dyn_vars: usize, dyn_var_args: usize,
    dyn_var_dims: usize, varset_recs: usize, stmt_source_lines: usize,
}

/// 懒降级钩子错误：某个函数体在 `prepare_function` 时无法降级（erbc 层 pc + 原因）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PrepareError {
    pub erbc_pc: u32,
    pub what: String,
}

/// 按名解析的统一大小写规则：先精确匹配（声明原名优先），未命中再按大写形态
/// 找已存在的条目。与 `rusera-vm-ir::ProgramImage::function` 的「exact →
/// func_index_upper」同序（见 `rusera-vm-ir/src/image.rs:684-697`）；区别是这里
/// `upper_ident` 对非 ASCII 也做大写归一。函数表本身按原始名字精确判重，允许
/// `Map紹介_0` / `MAP紹介_0` 这样仅大小写不同的两条声明并存（Kotlin
/// `CodeBuilder.declareFunction:3093-3103` 的 `nameToIndex.put(name, …)` 与
/// `ErbcReader:457-460` 的 `seenNames.add(name)` 均不做大小写折叠）。
fn resolve_name_exact_then_upper<'a, V>(map: &'a HashMap<String, V>, name: &str) -> Option<&'a V> {
    if let Some(value) = map.get(name) {
        return Some(value);
    }
    let upper = upper_ident(name);
    if upper != name {
        map.get(&upper)
    } else {
        None
    }
}

/// `BTreeMap` 版本：已是大写键的名字无需分配即可精确命中；仅混合/小写输入回退规范化键。
fn resolve_btree_name_exact_then_upper<'a, V>(
    map: &'a BTreeMap<String, V>,
    name: &str,
) -> Option<&'a V> {
    if let Some(value) = map.get(name) {
        return Some(value);
    }
    let upper = upper_ident(name);
    if upper != name {
        map.get(&upper)
    } else {
        None
    }
}

impl FlatStmtSource for FlatImage {
    #[inline]
    fn stmt_count(&self) -> u32 {
        self.ops.len() as u32
    }
    fn stmt_erbc_pc(&self, stmt: StmtIdx) -> Option<u32> {
        self.stmt_pcs.get(stmt as usize).copied().filter(|p| *p != NO_ERBC_PC)
    }
    fn stmt_source_line(&self, stmt: StmtIdx) -> Option<i32> {
        self.stmt_source_lines.get(stmt as usize).copied().flatten()
    }
    fn data_section(&self, pc: StmtIdx) -> Option<&[Vec<crate::vm::DataItem>]> {
        self.data_sections.get(&pc).map(Vec::as_slice)
    }
    #[inline]
    fn function_count(&self) -> u32 {
        self.funcs.len() as u32
    }
    #[inline]
    fn expr_count(&self) -> u32 {
        self.exprs.len() as u32
    }
    fn form_count(&self) -> u32 {
        self.forms.len() as u32
    }
    #[inline]
    fn op(&self, pc: StmtIdx) -> u8 {
        self.ops[pc as usize]
    }
    #[inline]
    fn site(&self, pc: StmtIdx) -> Site {
        self.sites[pc as usize].clone()
    }
    #[inline]
    fn call_typed_site(&self, pc: StmtIdx) -> Option<(FnId, u32, u16, u32, bool)> {
        match &self.sites[pc as usize] {
            Site::CallTyped {
                callee,
                spec_start,
                spec_len,
                dst,
                ret_str,
            } => Some((*callee, *spec_start, *spec_len, *dst, *ret_str)),
            _ => None,
        }
    }
    #[inline]
    fn html_print_site(&self, pc: StmtIdx) -> Option<(ExprIdx, u8)> {
        match &self.sites[pc as usize] {
            Site::HtmlPrint { expr, option } => Some((*expr, *option)),
            _ => None,
        }
    }
    #[inline]
    fn assign_site(&self, pc: StmtIdx) -> Option<(VarRef, ExprIdx)> {
        match &self.sites[pc as usize] {
            Site::Assign { dst, expr } => Some((*dst, *expr)),
            _ => None,
        }
    }
    #[inline]
    fn jump_target_site(&self, pc: StmtIdx) -> Option<StmtIdx> {
        match &self.sites[pc as usize] {
            Site::Jump { target } => Some(*target),
            _ => None,
        }
    }
    #[inline]
    fn jump_if_false_site(&self, pc: StmtIdx) -> Option<(ExprIdx, StmtIdx)> {
        match &self.sites[pc as usize] {
            Site::JumpIfFalse { expr, target } => Some((*expr, *target)),
            _ => None,
        }
    }
    #[inline]
    fn expr(&self, e: ExprIdx) -> ExprRec {
        self.exprs[e as usize]
    }
    #[inline]
    fn expr_const(&self, idx: u32) -> i64 {
        self.expr_consts[idx as usize]
    }
    fn expr_const_count(&self) -> u32 {
        self.expr_consts.len() as u32
    }
    #[inline]
    fn expr_str(&self, idx: u32) -> u32 {
        self.expr_str_ids[idx as usize]
    }
    fn expr_str_count(&self) -> u32 {
        self.expr_str_ids.len() as u32
    }
    #[inline]
    fn form(&self, f: FormIdx) -> Form {
        self.forms[f as usize]
    }
    #[inline]
    fn form_piece(&self, idx: u32) -> FormPiece {
        self.pieces[idx as usize]
    }
    #[inline]
    fn expr_pool(&self, f: FormIdx) -> &[ExprIdx] {
        &self.expr_pool[f as usize]
    }
    fn form_piece_count(&self, f: FormIdx) -> u32 {
        self.forms[f as usize].piece_len
    }
    #[inline]
    fn string(&self, id: u32) -> &[u16] {
        &self.strings[id as usize]
    }
    #[inline]
    fn string_count(&self) -> u32 {
        self.strings.len() as u32
    }
    fn resolve_function(&self, name: &str) -> Option<FnId> {
        // W16-L1：动态 `_CALL_BY_NAME` 拼出的名字可能与 erbc 函数表声明大小写不同
        // （如声明 `MAP紹介_0`、运行期拼出 `Map紹介_0`）；精确未命中时按 ASCII 大写
        // 回退，口径与 `ProgramImage::function` 一致。ASCII 栈缓冲免堆分配。
        if let Some(id) = self.name_index.get(name, &self.funcs) {
            return Some(id);
        }
        let bytes = name.as_bytes();
        if bytes.len() <= 128 && bytes.is_ascii() {
            let mut buf = [0u8; 128];
            for (i, &b) in bytes.iter().enumerate() {
                buf[i] = b.to_ascii_uppercase();
            }
            let upper = std::str::from_utf8(&buf[..bytes.len()]).ok()?;
            if upper != name {
                return self.name_index.get(upper, &self.funcs);
            }
            return None;
        }
        let upper = upper_ident(name);
        if upper != name {
            self.name_index.get(&upper, &self.funcs)
        } else {
            None
        }
    }
    #[inline]
    fn func(&self, id: FnId) -> &FuncMeta {
        &self.funcs[id as usize]
    }
    #[inline]
    fn global_counts(&self) -> (u32, u32) {
        (self.globals_int, self.globals_str)
    }
    fn global_int_init(&self) -> &[(u32, i64)] {
        &self.global_int_init
    }
    fn global_str_init(&self) -> &[(u32, String)] {
        &self.global_str_init
    }
    fn global_real_count(&self) -> u32 {
        self.globals_real
    }
    fn global_real_init(&self) -> &[(u32, f64)] {
        &self.global_real_init
    }
    fn savevar_name_count(&self) -> usize {
        self.savevar_names.len()
    }
    fn savevar_name(&self, idx: u32) -> Option<&str> {
        self.savevar_names.get(idx as usize).map(String::as_str)
    }
    fn global_static_int_reset_slots(&self) -> &[(u32, u32)] {
        &self.global_static_int_reset_slots
    }
    fn global_static_int_reset_defaults(&self) -> &[(u32, i64)] {
        &self.global_static_int_reset_defaults
    }
    fn global_static_str_reset_slots(&self) -> &[(u32, u32)] {
        &self.global_static_str_reset_slots
    }
    fn global_static_str_reset_defaults(&self) -> &[(u32, String)] {
        &self.global_static_str_reset_defaults
    }
    #[inline]
    fn private_int_init(&self, fn_id: FnId) -> &[(u32, i64)] {
        self.private_int_init.get(fn_id as usize).map(Vec::as_slice).unwrap_or(&[])
    }
    #[inline]
    fn private_str_init(&self, fn_id: FnId) -> &[(u32, String)] {
        self.private_str_init.get(fn_id as usize).map(Vec::as_slice).unwrap_or(&[])
    }
    #[inline]
    fn private_const_locals(&self, fn_id: FnId) -> &[(u32, u32, bool)] {
        self.private_const_locals.get(fn_id as usize).map(Vec::as_slice).unwrap_or(&[])
    }
    fn global_const_slot(&self, slot: u32, is_str: bool) -> bool {
        self.global_const
            .iter()
            .any(|(base, len, s)| *s == is_str && slot >= *base && slot < base.saturating_add(*len))
    }
    fn global_const_ranges(&self) -> &[(u32, u32, bool)] {
        &self.global_const
    }
    fn func_local_int_init(&self) -> &[(u32, u32, i64)] {
        &self.func_local_int_init
    }
    fn func_local_str_init(&self) -> &[(u32, u32, u32)] {
        &self.func_local_str_init
    }
    #[inline]
    fn func_local_float(&self, fn_id: FnId) -> u32 {
        self.func_local_float.get(fn_id as usize).copied().unwrap_or(0)
    }
    fn set_array_rec(&self, rec: u32) -> Option<SetArrayRec> {
        self.set_array_recs.get(rec as usize).copied()
    }
    fn set_array_val(&self, idx: u32) -> Option<ExprIdx> {
        self.set_array_vals.get(idx as usize).copied()
    }
    fn varset_rec(&self, rec: u32) -> Option<VarSetRec> {
        self.varset_recs.get(rec as usize).copied()
    }
    fn split_rec(&self, rec: u32) -> Option<SplitRec> {
        self.split_recs.get(rec as usize).copied()
    }
    fn w21l4_args(&self, start: u32, len: u8) -> &[ExprIdx] {
        let from = start as usize;
        let to = from.saturating_add(len as usize);
        self.w21l4_args.get(from..to).unwrap_or(&[])
    }
    fn w21l4_num_dst(&self, idx: u32) -> Option<VarRef> {
        self.w21l4_num_dst.get(idx as usize).copied()
    }
    fn mapped_bytes(&self) -> u64 {
        self.ops.len() as u64
            + self.stmt_source_lines.len() as u64 * core::mem::size_of::<Option<i32>>() as u64
            + self.sites.len() as u64 * core::mem::size_of::<Site>() as u64
            + self.exprs.len() as u64 * core::mem::size_of::<ExprRec>() as u64
            + self.w21l4_args.len() as u64 * core::mem::size_of::<ExprIdx>() as u64
            + self.w21l4_num_dst.len() as u64 * core::mem::size_of::<VarRef>() as u64
            + self.call_exprs.len() as u64 * 12
            + self.call_args.len() as u64 * 4
            + self.set_array_recs.len() as u64 * 20
            + self.set_array_vals.len() as u64 * 4
            + self.form_expr_pieces.len() as u64 * FORM_EXPR_PIECE_BYTES as u64
            + self.dyn_vars.len() as u64 * DYN_VAR_REC_BYTES as u64
            + self.dyn_var_args.len() as u64 * 4
            + self.dyn_var_dims.len() as u64 * 4
            + self.varset_recs.len() as u64 * VARSET_REC_BYTES as u64
            + self.split_recs.len() as u64 * SPLIT_REC_BYTES as u64
    }
    fn strings_bytes(&self) -> u64 {
        self.strings
            .iter()
            .map(|s| rusera_vm_types::align8(12 + s.len() * 2) as u64)
            .sum()
    }
    fn block_window_bytes(&self) -> u64 {
        0
    }
    fn block_blocks(&self) -> u32 {
        self.block_blocks
    }
    #[inline]
    fn for_rec_count(&self) -> u32 {
        self.for_recs.len() as u32
    }
    #[inline]
    fn for_rec(&self, idx: u32) -> ForRec {
        self.for_recs[idx as usize]
    }
    #[inline]
    fn switch_case_count(&self) -> u32 {
        self.switch_cases.len() as u32
    }
    #[inline]
    fn switch_case(&self, idx: u32) -> SwitchCase {
        self.switch_cases[idx as usize]
    }
    #[inline]
    fn wait_spec(&self, pc: StmtIdx) -> Option<crate::wait::WaitSpec> {
        self.wait_specs.get(pc as usize).and_then(|s| s.clone())
    }
    #[inline]
    fn call_expr_count(&self) -> u32 {
        self.call_exprs.len() as u32
    }
    #[inline]
    fn call_expr(&self, idx: u32) -> CallExprRec {
        self.call_exprs[idx as usize]
    }
    #[inline]
    fn call_arg_count(&self) -> u32 {
        self.call_args.len() as u32
    }
    #[inline]
    fn call_arg(&self, idx: u32) -> ExprIdx {
        self.call_args[idx as usize]
    }
    #[inline]
    fn func_params(&self, fn_id: FnId) -> &[ParamSlot] {
        self.func_params
            .get(fn_id as usize)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }
    fn call_arg_spec_count(&self) -> u32 {
        self.call_arg_specs.len() as u32
    }
    fn call_arg_spec(&self, idx: u32) -> CallArgSpec {
        self.call_arg_specs[idx as usize]
    }
    #[inline]
    fn func_param_defaults(&self, fn_id: FnId) -> &[Option<ParamDefault>] {
        self.func_param_defaults
            .get(fn_id as usize)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }
    fn form_expr_piece(&self, idx: u32) -> Option<FormExprPiece> {
        self.form_expr_pieces.get(idx as usize).copied()
    }
    fn dyn_var(&self, idx: u32) -> Option<DynVarRec> {
        self.dyn_vars.get(idx as usize).copied()
    }
    fn dyn_var_arg(&self, idx: u32) -> Option<ExprIdx> {
        self.dyn_var_args.get(idx as usize).copied()
    }
    fn dyn_var_dim(&self, idx: u32) -> Option<u32> {
        self.dyn_var_dims.get(idx as usize).copied()
    }
    /// FlatImage 不携带用户变量声明尺寸表（dims 由运行时适配器 `AdaptedImage::var_dims`
    /// 经 `VarDimsTable` 注入）；直接跑镜像时一律 `None`（= 未知名，`VARSIZE` 报错路径）。
    /// `TODO(verify)`：若后续把 `#DIM` 尺寸折进 FlatImage，需在此接线而非留默认。
    fn var_dims(&self, _name: &str, _fn_id: u32) -> Option<VarDims> {
        None
    }
    fn named_user_var(&self, name: &str, fn_id: u32) -> NamedVarLookup {
        self.named_vars.lookup(name, fn_id)
    }
    fn var_meta_at(&self, fn_id: u32, vr: VarRef) -> Option<NamedVar> {
        let (kind, base) = match vr {
            VarRef::LocalInt(i) => (VAR_LOCAL_INT, i),
            VarRef::LocalStr(i) => (VAR_LOCAL_STR, i),
            VarRef::GlobalInt(i) => (VAR_GLOBAL_INT, i),
            VarRef::GlobalStr(i) => (VAR_GLOBAL_STR, i),
            _ => return None,
        };
        let name = self.named_vars.declared_name(kind, base, fn_id)?;
        match self.named_vars.lookup(name, fn_id) {
            NamedVarLookup::Found(nv) => Some(nv),
            _ => None,
        }
    }
    fn var_name_at(&self, fn_id: u32, vr: VarRef) -> Option<String> {
        let (kind, base) = match vr {
            VarRef::LocalInt(i) => (VAR_LOCAL_INT, i),
            VarRef::LocalStr(i) => (VAR_LOCAL_STR, i),
            VarRef::GlobalInt(i) => (VAR_GLOBAL_INT, i),
            VarRef::GlobalStr(i) => (VAR_GLOBAL_STR, i),
            _ => return None,
        };
        self.named_vars.declared_name(kind, base, fn_id).map(str::to_string)
    }
    fn getvar_result_slots(&self) -> u32 {
        self.named_vars.result_slots()
    }
    fn getvar_count_base(&self) -> u32 {
        self.named_vars.count_base()
    }
    fn getvar_count_slots(&self) -> u32 {
        self.named_vars.count_slots()
    }
    fn keyword_var(&self, name: &str, fn_id: u32) -> KeywordVarLookup {
        self.named_vars.keyword_var(name, fn_id)
    }
    fn keyword_var_decls(&self) -> Vec<KeywordVarMeta> {
        self.named_vars.keyword_var_decls()
    }
    /// FlatImage：仅可由镜像还原的用户变量引用（Local/Global 经声明原名反查，Sys 经
    /// `call_expr` 名串）。Arg/Dyn/COUNT 等无名字来源 → `None`（运行时适配器另行实现）。
    fn expr_var_ref(&self, e: ExprIdx, fn_id: u32) -> Option<ExprVarRef> {
        let rec = self.exprs.get(e as usize)?;
        match rec.kind {
            EXPR_LOCAL_INT => self
                .named_vars
                .declared_name(VAR_LOCAL_INT, rec.a, fn_id)
                .map(|name| ExprVarRef { name: name.to_string(), is_system: false }),
            EXPR_LOCAL_STR => self
                .named_vars
                .declared_name(VAR_LOCAL_STR, rec.a, fn_id)
                .map(|name| ExprVarRef { name: name.to_string(), is_system: false }),
            EXPR_GLOBAL_INT => self
                .named_vars
                .declared_name(VAR_GLOBAL_INT, rec.a, fn_id)
                .map(|name| ExprVarRef { name: name.to_string(), is_system: false }),
            EXPR_GLOBAL_STR => self
                .named_vars
                .declared_name(VAR_GLOBAL_STR, rec.a, fn_id)
                .map(|name| ExprVarRef { name: name.to_string(), is_system: false }),
            EXPR_SYS_INT | EXPR_SYS_STR => {
                let crec = self.call_exprs.get(rec.a as usize)?;
                let units = self.strings.get(crec.name as usize)?;
                Some(ExprVarRef {
                    name: String::from_utf16(units).ok()?,
                    is_system: true,
                })
            }
            _ => None,
        }
    }
}

/// 二进制镜像编解码用魔数 / 版本。
mod erim_decode;

pub const IMAGE_MAGIC: &[u8; 4] = b"ERIM";
/// 旧版/窄函数表：单函数字段压缩为 16 位，编码字节保持不变。
pub const IMAGE_VERSION: u16 = 1;
/// 宽函数表（v2）：仅当任一函数字段超过 16 位时使用；函数头保留字携带高位。
pub const IMAGE_VERSION_WIDE: u16 = 2;
/// v2 函数头 `h[0]` 标记；v1 此位必须为 0。
const WIDE_FUNC_TAG: u32 = 0x5749_4445; // "WIDE"
const HEADER_BYTES: usize = 56;
const SITE_REC_BYTES: usize = 16;
const EXPR_REC_BYTES: usize = 12;
const FUNC_REC_BYTES: usize = 40;
const EXT_MAGIC: &[u8; 4] = b"EXM3";
const EXT_FOR_BYTES: usize = 28;
const EXT_CASE_BYTES: usize = 32;
const EXT_CALL_BYTES: usize = 12;

fn err(msg: &str) -> String {
    format!("bad artifact: {msg}")
}

/// 可覆盖写操作的反向日志；仅在存在活动 `ProgramBuilderMark` 时记录。
/// 旧值以 `mem::replace` 移入日志（零 clone），回滚按逆序恢复。
#[derive(Clone, Debug)]
enum BuilderUndo {
    Globals { ints: u32, strs: u32 },
    GlobalsReal(u32),
    BlockBlocks(u32),
    NamedVars(NamedVarTable),
    GlobalStaticReset {
        int_slots: Vec<(u32, u32)>,
        int_defaults: Vec<(u32, i64)>,
        str_slots: Vec<(u32, u32)>,
        str_defaults: Vec<(u32, String)>,
    },
    GlobalConst(Vec<(u32, u32, bool)>),
    PrivateInt { idx: usize, old: Option<Vec<(u32, i64)>> },
    PrivateStr { idx: usize, old: Option<Vec<(u32, String)>> },
    PrivateConst { idx: usize, old: Option<Vec<(u32, u32, bool)>> },
    FuncLocalFloat { idx: usize, old: Option<u32> },
    FuncParams { idx: usize, old: Option<Vec<ParamSlot>> },
    FuncParamDefaults { idx: usize, old: Option<Vec<Option<ParamDefault>>> },
    StmtPc { idx: usize, old: Option<u32> },
    StmtSourceLine { idx: usize, old: Option<Option<i32>> },
    WaitSpec { idx: usize, old: Option<Option<crate::wait::WaitSpec>> },
    DataSection { pc: StmtIdx, old: Option<Vec<Vec<crate::vm::DataItem>>> },
    ForBounds { idx: usize, old: ForRec },
    Site { idx: usize, old: Site },
}

/// `ProgramBuilder` 的低开销事务标记：只保存各追加表的长度、活动深度与反向日志游标。
/// 创建/commit 不 clone 整表；`rollback_to` 截断新追加项并逆序撤销期间的覆盖写。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProgramBuilderMark {
    undo_len: usize,
    depth: u32,
    funcs: usize,
    ops: usize,
    sites: usize,
    exprs: usize,
    expr_consts: usize,
    expr_str_ids: usize,
    forms: usize,
    pieces: usize,
    expr_pool: usize,
    strings: usize,
    call_exprs: usize,
    call_args: usize,
    global_int_init: usize,
    global_str_init: usize,
    global_real_init: usize,
    global_static_int_reset_slots: usize,
    global_static_int_reset_defaults: usize,
    global_static_str_reset_slots: usize,
    global_static_str_reset_defaults: usize,
    savevar_names: usize,
    func_params: usize,
    func_param_defaults: usize,
    func_local_int_init: usize,
    func_local_str_init: usize,
    func_local_float: usize,
    stmt_pcs: usize,
    private_int_init: usize,
    private_str_init: usize,
    private_const_locals: usize,
    global_const: usize,
    split_recs: usize,
    set_array_recs: usize,
    set_array_vals: usize,
    for_recs: usize,
    switch_cases: usize,
    call_arg_specs: usize,
    wait_specs: usize,
    form_expr_pieces: usize,
    dyn_vars: usize,
    dyn_var_args: usize,
    dyn_var_dims: usize,
    varset_recs: usize,
    stmt_source_lines: usize,
    w21l4_args: usize,
    w21l4_num_dst: usize,
}

/// 平铺镜像构建器（供测试 / FFI 装载侧 / 适配器使用）。
#[derive(Clone, Debug, Default)]
pub struct ProgramBuilder {
    /// 与 FlatImage 共用同一张表；finish 仅验证并移动它，不再从十余个旁支字段拼装。
    tables: ImageTables,
    /// 活动 mark 期间覆盖写的反向日志；无活动 mark 时恒空且不记录。
    undo: Vec<BuilderUndo>,
    /// 活动 mark 深度（仅用于 LIFO commit 校验与嵌套回滚）。
    mark_depth: u32,
}


impl std::ops::Deref for ProgramBuilder {
    type Target = ImageTables;
    fn deref(&self) -> &ImageTables { &self.tables }
}
impl std::ops::DerefMut for ProgramBuilder {
    fn deref_mut(&mut self) -> &mut ImageTables { &mut self.tables }
}

impl ProgramBuilder {
    pub fn new() -> Self {
        Self::default()
    }

    /// 开始一个可回滚事务并返回低开销标记（仅记录表长度/日志游标，不复制表）。
    /// 可嵌套；需按 LIFO 调用 [`Self::commit`] 或 [`Self::rollback_to`]。
    /// 标记期间通过本类型方法追加的所有池项与覆盖写都会在失败回滚时恢复。
    pub fn checkpoint(&mut self) -> ProgramBuilderMark {
        self.mark_depth = self
            .mark_depth
            .checked_add(1)
            .expect("ProgramBuilder mark depth overflow");
        ProgramBuilderMark {
            undo_len: self.undo.len(),
            depth: self.mark_depth,
            funcs: self.tables.funcs.len(),
            ops: self.tables.ops.len(),
            sites: self.tables.sites.len(),
            exprs: self.tables.exprs.len(),
            expr_consts: self.tables.expr_consts.len(),
            expr_str_ids: self.tables.expr_str_ids.len(),
            forms: self.tables.forms.len(),
            pieces: self.tables.pieces.len(),
            expr_pool: self.tables.expr_pool.len(),
            strings: self.tables.strings.len(),
            call_exprs: self.tables.call_exprs.len(),
            call_args: self.tables.call_args.len(),
            global_int_init: self.tables.global_int_init.len(),
            global_str_init: self.tables.global_str_init.len(),
            global_real_init: self.tables.global_real_init.len(),
            global_static_int_reset_slots: self.tables.global_static_int_reset_slots.len(),
            global_static_int_reset_defaults: self.tables.global_static_int_reset_defaults.len(),
            global_static_str_reset_slots: self.tables.global_static_str_reset_slots.len(),
            global_static_str_reset_defaults: self.tables.global_static_str_reset_defaults.len(),
            savevar_names: self.tables.savevar_names.len(),
            func_params: self.tables.func_params.len(),
            func_param_defaults: self.tables.func_param_defaults.len(),
            func_local_int_init: self.tables.func_local_int_init.len(),
            func_local_str_init: self.tables.func_local_str_init.len(),
            func_local_float: self.tables.func_local_float.len(),
            stmt_pcs: self.stmt_pcs.len(),
            private_int_init: self.private_int_init.len(),
            private_str_init: self.private_str_init.len(),
            private_const_locals: self.private_const_locals.len(),
            global_const: self.global_const.len(),
            split_recs: self.split_recs.len(),
            set_array_recs: self.set_array_recs.len(),
            set_array_vals: self.set_array_vals.len(),
            for_recs: self.for_recs.len(),
            switch_cases: self.switch_cases.len(),
            call_arg_specs: self.call_arg_specs.len(),
            wait_specs: self.wait_specs.len(),
            form_expr_pieces: self.form_expr_pieces.len(),
            dyn_vars: self.dyn_vars.len(),
            dyn_var_args: self.dyn_var_args.len(),
            dyn_var_dims: self.dyn_var_dims.len(),
            varset_recs: self.varset_recs.len(),
            stmt_source_lines: self.stmt_source_lines.len(),
            w21l4_args: self.w21l4_args.len(),
            w21l4_num_dst: self.w21l4_num_dst.len(),
        }
    }

    /// 成功提交标记。最外层 commit 丢弃整个反向日志（无整表 clone）；内层 commit
    /// 保留日志供外层回滚使用。调用方只保留一个活动标记时等价于 O(1) commit。
    pub fn commit(&mut self, mark: ProgramBuilderMark) {
        assert_eq!(
            self.mark_depth, mark.depth,
            "ProgramBuilder marks must be committed in LIFO order"
        );
        self.mark_depth = mark.depth - 1;
        if self.mark_depth == 0 {
            self.undo.clear();
        }
    }

    /// 回滚到 `mark`：先逆序撤销期间的覆盖写（标量/槽位替换/Map 插入），再截断所有
    /// 追加表到 mark 记录的长度。回滚后新分配从恢复的末尾继续，pool/索引不会留孤儿。
    pub fn rollback_to(&mut self, mark: ProgramBuilderMark) {
        assert!(mark.depth <= self.mark_depth, "stale ProgramBuilderMark");
        while self.undo.len() > mark.undo_len {
            let undo = self.undo.pop().expect("undo length checked");
            self.restore_undo(undo);
        }
        self.truncate_to(mark);
        self.mark_depth = mark.depth - 1;
    }

    fn restore_undo(&mut self, undo: BuilderUndo) {
        match undo {
            BuilderUndo::Globals { ints, strs } => {
                self.globals_int = ints;
                self.globals_str = strs;
            }
            BuilderUndo::GlobalsReal(n) => self.globals_real = n,
            BuilderUndo::BlockBlocks(n) => self.block_blocks = n,
            BuilderUndo::NamedVars(table) => self.named_vars = table,
            BuilderUndo::GlobalStaticReset { int_slots, int_defaults, str_slots, str_defaults } => {
                self.tables.global_static_int_reset_slots = int_slots;
                self.tables.global_static_int_reset_defaults = int_defaults;
                self.tables.global_static_str_reset_slots = str_slots;
                self.tables.global_static_str_reset_defaults = str_defaults;
            }
            BuilderUndo::GlobalConst(intervals) => self.global_const = intervals,
            BuilderUndo::PrivateInt { idx, old: Some(v) } => self.private_int_init[idx] = v,
            BuilderUndo::PrivateInt { old: None, .. } => {}
            BuilderUndo::PrivateStr { idx, old: Some(v) } => self.private_str_init[idx] = v,
            BuilderUndo::PrivateStr { old: None, .. } => {}
            BuilderUndo::PrivateConst { idx, old: Some(v) } => self.private_const_locals[idx] = v,
            BuilderUndo::PrivateConst { old: None, .. } => {}
            BuilderUndo::FuncLocalFloat { idx, old: Some(v) } => self.tables.func_local_float[idx] = v,
            BuilderUndo::FuncLocalFloat { old: None, .. } => {}
            BuilderUndo::FuncParams { idx, old: Some(v) } => self.tables.func_params[idx] = v,
            BuilderUndo::FuncParams { old: None, .. } => {}
            BuilderUndo::FuncParamDefaults { idx, old: Some(v) } => self.tables.func_param_defaults[idx] = v,
            BuilderUndo::FuncParamDefaults { old: None, .. } => {}
            BuilderUndo::StmtPc { idx, old: Some(v) } => self.stmt_pcs[idx] = v,
            BuilderUndo::StmtPc { old: None, .. } => {}
            BuilderUndo::StmtSourceLine { idx, old: Some(v) } => self.stmt_source_lines[idx] = v,
            BuilderUndo::StmtSourceLine { old: None, .. } => {}
            BuilderUndo::WaitSpec { idx, old: Some(v) } => self.wait_specs[idx] = v,
            BuilderUndo::WaitSpec { old: None, .. } => {}
            BuilderUndo::DataSection { pc, old: Some(v) } => {
                self.data_sections.insert(pc, v);
            }
            BuilderUndo::DataSection { pc, old: None } => {
                self.data_sections.remove(&pc);
            }
            BuilderUndo::ForBounds { idx, old } => self.for_recs[idx] = old,
            BuilderUndo::Site { idx, old } => self.tables.sites[idx] = old,
        }
    }

    fn truncate_to(&mut self, m: ProgramBuilderMark) {
        self.tables.funcs.truncate(m.funcs);
        self.tables.ops.truncate(m.ops);
        self.tables.sites.truncate(m.sites);
        self.tables.exprs.truncate(m.exprs);
        self.tables.expr_consts.truncate(m.expr_consts);
        self.tables.expr_str_ids.truncate(m.expr_str_ids);
        self.tables.forms.truncate(m.forms);
        self.tables.pieces.truncate(m.pieces);
        self.tables.expr_pool.truncate(m.expr_pool);
        self.tables.strings.truncate(m.strings);
        self.tables.call_exprs.truncate(m.call_exprs);
        self.tables.call_args.truncate(m.call_args);
        self.tables.global_int_init.truncate(m.global_int_init);
        self.tables.global_str_init.truncate(m.global_str_init);
        self.tables.global_real_init.truncate(m.global_real_init);
        self.tables.global_static_int_reset_slots.truncate(m.global_static_int_reset_slots);
        self.tables.global_static_int_reset_defaults.truncate(m.global_static_int_reset_defaults);
        self.tables.global_static_str_reset_slots.truncate(m.global_static_str_reset_slots);
        self.tables.global_static_str_reset_defaults.truncate(m.global_static_str_reset_defaults);
        self.tables.savevar_names.truncate(m.savevar_names);
        self.tables.func_params.truncate(m.func_params);
        self.tables.func_param_defaults.truncate(m.func_param_defaults);
        self.tables.func_local_int_init.truncate(m.func_local_int_init);
        self.tables.func_local_str_init.truncate(m.func_local_str_init);
        self.tables.func_local_float.truncate(m.func_local_float);
        self.stmt_pcs.truncate(m.stmt_pcs);
        self.private_int_init.truncate(m.private_int_init);
        self.private_str_init.truncate(m.private_str_init);
        self.private_const_locals.truncate(m.private_const_locals);
        self.global_const.truncate(m.global_const);
        self.split_recs.truncate(m.split_recs);
        self.set_array_recs.truncate(m.set_array_recs);
        self.set_array_vals.truncate(m.set_array_vals);
        self.for_recs.truncate(m.for_recs);
        self.switch_cases.truncate(m.switch_cases);
        self.call_arg_specs.truncate(m.call_arg_specs);
        self.wait_specs.truncate(m.wait_specs);
        self.form_expr_pieces.truncate(m.form_expr_pieces);
        self.dyn_vars.truncate(m.dyn_vars);
        self.dyn_var_args.truncate(m.dyn_var_args);
        self.dyn_var_dims.truncate(m.dyn_var_dims);
        self.varset_recs.truncate(m.varset_recs);
        self.stmt_source_lines.truncate(m.stmt_source_lines);
        self.w21l4_args.truncate(m.w21l4_args);
        self.w21l4_num_dst.truncate(m.w21l4_num_dst);
    }

    /// 装配 GETVAR/GETVARS 的用户变量寻址表（降级期最后一步写入）。
    pub fn set_named_vars(&mut self, table: NamedVarTable) {
        if self.mark_depth > 0 {
            let old = std::mem::replace(&mut self.named_vars, table);
            self.undo.push(BuilderUndo::NamedVars(old));
        } else {
            self.named_vars = table;
        }
    }

    pub fn globals(&mut self, ints: u32, strs: u32) {
        if self.mark_depth > 0 {
            self.undo.push(BuilderUndo::Globals {
                ints: self.globals_int,
                strs: self.globals_str,
            });
        }
        self.globals_int = ints;
        self.globals_str = strs;
    }

    /// 追加一条全局 INT 初值（`#DIM CONST` 等；槽位须 < `globals(ints, _)`，`finish` 校验）。
    pub fn push_global_int_init(&mut self, idx: u32, value: i64) {
        self.global_int_init.push((idx, value));
    }

    /// 追加一条全局 STR 初值（`#DIMS CONST` 等；槽位须 < `globals(_, strs)`，`finish` 校验）。
    pub fn push_global_str_init(&mut self, idx: u32, value: String) {
        self.global_str_init.push((idx, value));
    }

    /// W17-L4：声明 Real 全局槽数量（FLOAT 通道；与 `globals(ints, strs)` 独立）。
    pub fn globals_real(&mut self, n: u32) {
        if self.mark_depth > 0 {
            self.undo.push(BuilderUndo::GlobalsReal(self.globals_real));
        }
        self.globals_real = n;
    }

    /// W17-L4：追加一条 Real 全局初值 `(槽下标, f64)`（槽位须 < `globals_real(n)`）。
    pub fn push_global_real_init(&mut self, idx: u32, value: f64) {
        self.global_real_init.push((idx, value));
    }
    /// 登记静态私有 INT/STR 的 RESETDATA 复位布局；用户 `GLOBAL` 不在区间内，跨复位保留。
    pub fn set_global_static_reset_layout(
        &mut self,
        int_slots: Vec<(u32, u32)>,
        int_defaults: Vec<(u32, i64)>,
        str_slots: Vec<(u32, u32)>,
        str_defaults: Vec<(u32, String)>,
    ) {
        if self.mark_depth > 0 {
            let old = BuilderUndo::GlobalStaticReset {
                int_slots: std::mem::replace(&mut self.global_static_int_reset_slots, int_slots),
                int_defaults: std::mem::replace(&mut self.global_static_int_reset_defaults, int_defaults),
                str_slots: std::mem::replace(&mut self.global_static_str_reset_slots, str_slots),
                str_defaults: std::mem::replace(&mut self.global_static_str_reset_defaults, str_defaults),
            };
            self.undo.push(old);
        } else {
            self.global_static_int_reset_slots = int_slots;
            self.global_static_int_reset_defaults = int_defaults;
            self.global_static_str_reset_slots = str_slots;
            self.global_static_str_reset_defaults = str_defaults;
        }
    }

/// 写入全局 CONST 槽写保护区间（适配层装配；区间为绝对槽位，与 `VarRef::GlobalInt/GlobalStr` 同口径）。
    pub fn set_global_const(&mut self, intervals: Vec<(u32, u32, bool)>) {
        if self.mark_depth > 0 {
            let old = std::mem::replace(&mut self.global_const, intervals);
            self.undo.push(BuilderUndo::GlobalConst(old));
        } else {
            self.global_const = intervals;
        }
    }

    /// 写入某函数的私有局部帧初值与 CONST 写保护区间（测试 / 适配层装配；生产由 `AdaptedImage` 填充）。
    pub fn set_private_init(
        &mut self,
        fn_id: FnId,
        ints: Vec<(u32, i64)>,
        strs: Vec<(u32, String)>,
        consts: Vec<(u32, u32, bool)>,
    ) {
        let i = fn_id as usize;
        let tracking = self.mark_depth > 0;
        if tracking {
            let mut incoming = Some(ints);
            let old = if i < self.private_int_init.len() {
                Some(std::mem::replace(&mut self.private_int_init[i], incoming.take().unwrap()))
            } else {
                None
            };
            if let Some(v) = incoming {
                self.private_int_init.resize(i + 1, Vec::new());
                self.private_int_init[i] = v;
            }
            self.undo.push(BuilderUndo::PrivateInt { idx: i, old });
            let mut incoming = Some(strs);
            let old = if i < self.private_str_init.len() {
                Some(std::mem::replace(&mut self.private_str_init[i], incoming.take().unwrap()))
            } else {
                None
            };
            if let Some(v) = incoming {
                self.private_str_init.resize(i + 1, Vec::new());
                self.private_str_init[i] = v;
            }
            self.undo.push(BuilderUndo::PrivateStr { idx: i, old });
            let mut incoming = Some(consts);
            let old = if i < self.private_const_locals.len() {
                Some(std::mem::replace(&mut self.private_const_locals[i], incoming.take().unwrap()))
            } else {
                None
            };
            if let Some(v) = incoming {
                self.private_const_locals.resize(i + 1, Vec::new());
                self.private_const_locals[i] = v;
            }
            self.undo.push(BuilderUndo::PrivateConst { idx: i, old });
        } else {
            self.private_int_init.resize(i + 1, Vec::new());
            self.private_int_init[i] = ints;
            self.private_str_init.resize(i + 1, Vec::new());
            self.private_str_init[i] = strs;
            self.private_const_locals.resize(i + 1, Vec::new());
            self.private_const_locals[i] = consts;
        }
    }

    /// 追加一条动态私有 INT 压帧初值（槽位须 < `func(fn_id).local_int`，`finish` 校验）。
    pub fn push_func_local_int_init(&mut self, fn_id: u32, slot: u32, value: i64) {
        self.func_local_int_init.push((fn_id, slot, value));
    }

    /// 追加一条动态私有 STR 压帧初值（字符串池下标；`finish` 校验）。
    pub fn push_func_local_str_init(&mut self, fn_id: u32, slot: u32, sid: u32) {
        self.func_local_str_init.push((fn_id, slot, sid));
    }

    /// W20-L2 B5：写入某函数的私有 FLOAT 帧槽数（runtime 降载后、`finish`/`KernelExec::new` 前）。
    pub fn set_func_local_float(&mut self, fn_id: u32, count: u32) {
        let i = fn_id as usize;
        let mut incoming = Some(count);
        let old = if self.mark_depth > 0 && i < self.func_local_float.len() {
            Some(std::mem::replace(&mut self.func_local_float[i], incoming.take().unwrap()))
        } else {
            None
        };
        if let Some(v) = incoming {
            self.func_local_float.resize(i + 1, 0);
            self.func_local_float[i] = v;
        }
        if self.mark_depth > 0 {
            self.undo.push(BuilderUndo::FuncLocalFloat { idx: i, old });
        }
    }

    /// 追加 SPLIT 记录，返回其在 `split_recs` 中的下标。
    pub fn add_split_rec(&mut self, rec: SplitRec) -> u32 {
        self.tables.add_split_rec(rec)
    }

    /// [rall-l4] 追加 `Site::W21L4` 变长实参，返回侧表起始下标（builder 侧）。
    pub fn push_w21l4_args(&mut self, args: &[ExprIdx]) -> u32 {
        self.tables.push_w21l4_args(args)
    }

    /// [rall-l4] `Site::W21L4` 命中标志目标侧表（builder 侧）。
    pub fn push_w21l4_num_dst(&mut self, dst: Option<VarRef>) -> u32 {
        self.tables.push_w21l4_num_dst(dst)
    }
    pub fn push_savevar_name(&mut self, name: String) -> u32 {
        let start = self.savevar_names.len() as u32;
        self.savevar_names.push(name);
        start
    }

    /// 追加一条批量赋值右值表达式，返回其在 `set_array_vals` 中的下标。
    pub fn push_set_array_val(&mut self, e: ExprIdx) -> u32 {
        self.tables.push_set_array_val(e)
    }

    /// 当前批量赋值右值表达式条数（下一条 `push_set_array_val` 的下标）。
    pub fn set_array_val_count(&self) -> u32 {
        self.set_array_vals.len() as u32
    }

    /// 追加一条批量赋值记录，返回其 rec 号（`Site::SetArray { rec }` 指向它）。
    pub fn add_set_array_rec(&mut self, rec: SetArrayRec) -> u32 {
        self.tables.add_set_array_rec(rec)
    }
    /// 追加一条 VARSET 记录，返回其 rec 号（`Site::VarSet { rec }` 指向它）。
    pub fn add_varset_rec(&mut self, rec: VarSetRec) -> u32 {
        self.tables.add_varset_rec(rec)
    }

    pub fn set_block_blocks(&mut self, n: u32) {
        if self.mark_depth > 0 {
            self.undo.push(BuilderUndo::BlockBlocks(self.block_blocks));
        }
        self.block_blocks = n;
    }

    pub fn stmt_count(&self) -> u32 {
        self.ops.len() as u32
    }

    pub fn push_string(&mut self, s: &str) -> u32 {
        self.strings.push(s.encode_utf16().collect());
        (self.strings.len() - 1) as u32
    }

    pub fn push_string_units(&mut self, u: &[u16]) -> u32 {
        self.strings.push(u.to_vec());
        (self.strings.len() - 1) as u32
    }

    pub fn add_expr(&mut self, kind: u8, a: u32, b: u32) -> ExprIdx {
        self.exprs.push(ExprRec { kind, a, b });
        (self.exprs.len() - 1) as u32
    }

    /// 追加 `FormString` 表达式片段并生成一条 `EXPR_FORM` 表达式记录
    /// （`a` = 片段起始，`b` = 条数）。
    pub fn add_form_expr(&mut self, pieces: &[FormExprPiece]) -> ExprIdx {
        let start = self.form_expr_pieces.len() as u32;
        self.form_expr_pieces.extend_from_slice(pieces);
        self.add_expr(EXPR_FORM, start, pieces.len() as u32)
    }

    /// 追加动态下标用户变量引用并返回 `dyn_vars` 记录号（`VarRef::DynInt/DynStr` 的 index）。
    /// `base_kind` 取 `VAR_LOCAL_INT..=VAR_GLOBAL_STR`，`base_slot` 为该变量在分型 arena 的起始槽，
    /// `dims` 为声明维度（空 = 一维），`args` 为逐维下标表达式。
    pub fn add_dyn_var_ref(
        &mut self,
        base_kind: u8,
        base_slot: u32,
        dims: &[u32],
        args: &[ExprIdx],
    ) -> u32 {
        let dims_start = self.dyn_var_dims.len() as u32;
        self.dyn_var_dims.extend_from_slice(dims);
        let args_start = self.dyn_var_args.len() as u32;
        self.dyn_var_args.extend_from_slice(args);
        self.dyn_vars.push(DynVarRec {
            base_kind,
            base_slot,
            args_start,
            args_len: args.len() as u32,
            dims_start,
            dims_len: dims.len() as u32,
        });
        (self.dyn_vars.len() - 1) as u32
    }

    pub fn int_const(&mut self, v: i64) -> ExprIdx {
        self.expr_consts.push(v);
        let idx = (self.expr_consts.len() - 1) as u32;
        self.add_expr(EXPR_INT, idx, 0)
    }

    pub fn str_const(&mut self, s: &str) -> ExprIdx {
        let sid = self.push_string(s);
        self.expr_str_ids.push(sid);
        let idx = (self.expr_str_ids.len() - 1) as u32;
        self.add_expr(EXPR_STR, idx, 0)
    }

    pub fn var_expr(&mut self, var: VarRef) -> ExprIdx {
        if matches!(var, VarRef::RefElem { .. }) {
            // 同 FlatImage：旧 API 无 Result，以 NO_EXPR fail-closed；优先用 try_var_expr。
            return NO_EXPR;
        }
        let kind = match var {
            VarRef::LocalInt(_) => EXPR_LOCAL_INT,
            VarRef::LocalFloat(_) => EXPR_LOCAL_REAL,
            VarRef::LocalStr(_) => EXPR_LOCAL_STR,
            VarRef::ArgInt(_) => EXPR_ARG_INT,
            VarRef::ArgStr(_) => EXPR_ARG_STR,
            VarRef::GlobalInt(_) => EXPR_GLOBAL_INT,
            VarRef::GlobalStr(_) => EXPR_GLOBAL_STR,
            VarRef::SystemCount => EXPR_SYSTEM_COUNT,
            VarRef::SysInt(_) => EXPR_SYS_INT,
            VarRef::SysStr(_) => EXPR_SYS_STR,
            VarRef::DynInt(_) => EXPR_DYN_INT,
            VarRef::DynStr(_) => EXPR_DYN_STR,
            VarRef::UnboundRef => EXPR_UNBOUND_REF,
            VarRef::GlobalReal(_) => EXPR_GLOBAL_REAL,
            // W24-L1：RefElem 是运行期 resolve_dyn_var 产出的瞬时 REF 元素引用，
            // 不进静态表达式镜像，构建期不可能出现。
            VarRef::RefElem { .. } => EXPR_INT,
        };
        self.add_expr(kind, var.index(), 0)
    }

    /// 可失败版本（与 FlatImage::try_var_expr 同口径）。
    pub fn try_var_expr(&mut self, var: VarRef) -> Result<ExprIdx, &'static str> {
        if matches!(var, VarRef::RefElem { .. }) {
            return Err("RefElem is runtime-resolved and cannot be encoded into a static expr");
        }
        Ok(self.var_expr(var))
    }

    /// A2 系统变量引用：`name` 进字符串池，下标表达式进 `call_args`，
    /// 记录进 `call_exprs`；返回 `call_expr` 记录号（`VarRef::SysInt/SysStr` 的 index）。
    pub fn add_sys_ref(&mut self, name: &str, indices: &[ExprIdx]) -> u32 {
        let name_sid = self.push_string(name);
        let arg_start = self.call_args.len() as u32;
        self.call_args.extend_from_slice(indices);
        self.call_exprs.push(CallExprRec {
            name: name_sid,
            arg_start,
            arg_len: indices.len() as u32,
        });
        (self.call_exprs.len() - 1) as u32
    }

    /// M3a：f64 常量（拆成两个 i64 常量槽，避免改动 ExprRec/镜像头形状）。
    pub fn float_const(&mut self, v: f64) -> ExprIdx {
        let bits = v.to_bits();
        self.expr_consts.push((bits & 0xFFFF_FFFF) as i64);
        let lo = (self.expr_consts.len() - 1) as u32;
        self.expr_consts.push((bits >> 32) as i64);
        self.add_expr(EXPR_FLOAT, lo, 0)
    }

    /// M3a：三目 `cond ? t : f`（t/f 下标存进两个常量槽）。
    pub fn ternary(&mut self, cond: ExprIdx, t: ExprIdx, f: ExprIdx) -> ExprIdx {
        self.expr_consts.push(t as i64);
        let idx = (self.expr_consts.len() - 1) as u32;
        self.expr_consts.push(f as i64);
        self.add_expr(EXPR_TERNARY, cond, idx)
    }

    /// M3d：函数调用表达式（`EXPR_FUNC_CALL`）。名字按 UTF-16 入串池；
    /// `args` 里的 `NO_EXPR` 表示省略的实参槽位。解析规则由 exec 决定：
    /// 镜像内同名用户函数优先，其次纯内建表（`rusera-vm-builtins`），未命中给
    /// Kotlin 同款 `未定义的函数` CodeEE。
    pub fn add_func_call(&mut self, name: &str, args: &[ExprIdx]) -> ExprIdx {
        let name_sid = self.push_string(name);
        let arg_start = self.call_args.len() as u32;
        self.call_args.extend_from_slice(args);
        self.call_exprs.push(CallExprRec {
            name: name_sid,
            arg_start,
            arg_len: args.len() as u32,
        });
        let call_idx = (self.call_exprs.len() - 1) as u32;
        self.add_expr(EXPR_FUNC_CALL, call_idx, 0)
    }

    /// M3a-K4：前缀/后缀自增自减（`EXPR_INC`/`EXPR_DEC`/`EXPR_INC_AFTER`/`EXPR_DEC_AFTER`）。
    pub fn inc_dec(&mut self, kind: u8, var: VarRef) -> ExprIdx {
        self.add_expr(kind, var.kind() as u32, var.index())
    }

    /// M3a-K4：关键字下标 `var[dim, keyword]`（`EXPR_KEYWORD_INDEX`）。
    /// 变量名入字符串池并经 `expr_str` 表引用（与 `EXPR_STR` 同路），
    /// dim 与 keyword 表达式下标进 `expr_const` 槽。
    pub fn keyword_index(&mut self, var_name: &str, dim: u32, keyword: ExprIdx) -> ExprIdx {
        let sid = self.push_string(var_name);
        self.expr_str_ids.push(sid);
        let str_ref = (self.expr_str_ids.len() - 1) as u32;
        self.expr_consts.push(dim as i64);
        let off = (self.expr_consts.len() - 1) as u32;
        self.expr_consts.push(keyword as i64);
        self.add_expr(EXPR_KEYWORD_INDEX, str_ref, off)
    }

    pub fn add_for_rec(&mut self, var: Option<VarRef>, start: ExprIdx, end: ExprIdx, step: ExprIdx) -> u32 {
        self.for_recs.push(ForRec {
            var,
            start,
            end,
            step,
            body: 0,
            next_pc: 0,
        });
        (self.for_recs.len() - 1) as u32
    }

    pub fn set_for_bounds(&mut self, rec: u32, body: StmtIdx, next_pc: StmtIdx) -> Result<(), String> {
        let idx = rec as usize;
        let Some(old) = self.for_recs.get(idx).copied() else {
            return Err(err("for rec out of range"));
        };
        if self.mark_depth > 0 {
            self.undo.push(BuilderUndo::ForBounds { idx, old });
        }
        let r = &mut self.for_recs[idx];
        r.body = body;
        r.next_pc = next_pc;
        Ok(())
    }

    pub fn add_switch_case(&mut self, kind: u8, a: i64, b: i64, target: StmtIdx) -> u32 {
        self.switch_cases.push(SwitchCase { kind, a, b, target });
        (self.switch_cases.len() - 1) as u32
    }

    /// 回填前向跳转/分支站点（测试与控制流构建器用）。
    pub fn patch_site(&mut self, pc: StmtIdx, site: Site) -> Result<(), String> {
        let idx = pc as usize;
        if idx >= self.sites.len() {
            return Err(err("patch pc out of range"));
        }
        if self.mark_depth > 0 {
            let old = std::mem::replace(&mut self.sites[idx], site);
            self.undo.push(BuilderUndo::Site { idx, old });
        } else {
            self.sites[idx] = site;
        }
        Ok(())
    }

    pub fn binary(&mut self, kind: u8, a: ExprIdx, b: ExprIdx) -> ExprIdx {
        self.add_expr(kind, a, b)
    }

    pub fn unary(&mut self, kind: u8, a: ExprIdx) -> ExprIdx {
        self.add_expr(kind, a, 0)
    }

    /// 字面文本模板（单片段）。
    pub fn literal_form(&mut self, text: &str) -> FormIdx {
        let sid = self.push_string(text);
        let piece = self.pieces.len() as u32;
        let len = self.strings[sid as usize].len() as u32;
        // 空字面量归一为零个片段：Text 的非零长度是类型不变量，不再写 (0,0) 哨兵。
        if len > 0 {
            self.pieces.push(FormPiece::Text { unit_start: 0, unit_len: len });
        }
        self.forms.push(Form {
            template_str: sid,
            piece_start: piece,
            piece_len: u32::from(len > 0),
        });
        self.expr_pool.push(Vec::new());
        (self.forms.len() - 1) as u32
    }

    /// 带占位符的模板：`template` 里用 `{...}` 包住占位；调用方按占位顺序依次给表达式。
    /// 占位文本本身（花括号内）被忽略，切片与占位一一对应。
    pub fn template_form(&mut self, template: &str, placeholder_exprs: &[ExprIdx]) -> FormIdx {
        let template_units: Vec<u16> = template.encode_utf16().collect();
        let sid = self.push_string_units(&template_units);
        let piece_start = self.pieces.len() as u32;
        let mut pieces = Vec::new();
        let mut i = 0usize;
        let mut seg_start = 0usize;
        while i < template_units.len() {
            if template_units[i] == b'{' as u16 {
                if i > seg_start {
                    pieces.push(FormPiece::Text {
                        unit_start: seg_start as u32,
                        unit_len: (i - seg_start) as u32,
                    });
                }
                // 跳过占位文本到 '}'
                let mut j = i + 1;
                while j < template_units.len() && template_units[j] != b'}' as u16 {
                    j += 1;
                }
                pieces.push(FormPiece::Placeholder);
                i = if j < template_units.len() { j + 1 } else { j };
                seg_start = i;
            } else {
                i += 1;
            }
        }
        if seg_start < template_units.len() {
            pieces.push(FormPiece::Text {
                unit_start: seg_start as u32,
                unit_len: (template_units.len() - seg_start) as u32,
            });
        }
        self.pieces.extend_from_slice(&pieces);
        let form = Form {
            template_str: sid,
            piece_start,
            piece_len: pieces.len() as u32,
        };
        self.forms.push(form);
        self.expr_pool.push(placeholder_exprs.to_vec());
        (self.forms.len() - 1) as u32
    }

    pub fn add_func(&mut self, meta: FuncMeta) -> FnId {
        self.funcs.push(meta);
        (self.funcs.len() - 1) as u32
    }

    /// A1：写入函数的形参绑定表（必须在 `finish` 前调用）。
    pub fn set_func_params(&mut self, fn_id: FnId, params: Vec<ParamSlot>) {
        let i = fn_id as usize;
        let mut incoming = Some(params);
        let old = if self.mark_depth > 0 && i < self.func_params.len() {
            Some(std::mem::replace(&mut self.func_params[i], incoming.take().unwrap()))
        } else {
            None
        };
        if let Some(v) = incoming {
            self.func_params.resize(i + 1, Vec::new());
            self.func_params[i] = v;
        }
        if self.mark_depth > 0 {
            self.undo.push(BuilderUndo::FuncParams { idx: i, old });
        }
    }

    /// A1：追加一个调用点实参规格，返回其下标（写入 `Site::CallTyped::spec_start`）。
    pub fn add_call_arg_spec(&mut self, spec: CallArgSpec) -> u32 {
        self.tables.add_call_arg_spec(spec)
    }

    /// A1：写入函数的形参缺省值表（须在 `finish` 前调用）。
    pub fn set_func_param_defaults(&mut self, fn_id: FnId, defs: Vec<Option<ParamDefault>>) {
        let i = fn_id as usize;
        let mut incoming = Some(defs);
        let old = if self.mark_depth > 0 && i < self.func_param_defaults.len() {
            Some(std::mem::replace(&mut self.func_param_defaults[i], incoming.take().unwrap()))
        } else {
            None
        };
        if let Some(v) = incoming {
            self.func_param_defaults.resize(i + 1, Vec::new());
            self.func_param_defaults[i] = v;
        }
        if self.mark_depth > 0 {
            self.undo.push(BuilderUndo::FuncParamDefaults { idx: i, old });
        }
    }

    pub fn add_stmt(&mut self, op: u8, site: Site) -> StmtIdx {
        self.ops.push(op);
        self.sites.push(site);
        self.stmt_pcs.push(NO_ERBC_PC);
        self.stmt_source_lines.push(None);
        (self.ops.len() - 1) as u32
    }

    /// 登记某条已分配语句的 erbc 源 pc（诊断上下文用；不参与二进制编码）。
    pub fn set_stmt_erbc_pc(&mut self, stmt: StmtIdx, erbc_pc: u32) {
        let idx = stmt as usize;
        let old = (self.mark_depth > 0 && idx < self.stmt_pcs.len()).then(|| {
            std::mem::replace(&mut self.stmt_pcs[idx], erbc_pc)
        });
        if old.is_some() {
            self.undo.push(BuilderUndo::StmtPc { idx, old });
            return;
        }
        if self.stmt_pcs.len() <= idx {
            self.stmt_pcs.resize(idx + 1, NO_ERBC_PC);
        }
        self.stmt_pcs[idx] = erbc_pc;
        if self.mark_depth > 0 {
            self.undo.push(BuilderUndo::StmtPc { idx, old: None });
        }
    }
    pub fn set_stmt_source_line(&mut self, stmt: StmtIdx, line: i32) {
        let idx = stmt as usize;
        let old = if self.mark_depth > 0 && idx < self.stmt_source_lines.len() {
            Some(std::mem::replace(&mut self.stmt_source_lines[idx], Some(line)))
        } else {
            None
        };
        if old.is_some() {
            self.undo.push(BuilderUndo::StmtSourceLine { idx, old });
            return;
        }
        if self.stmt_source_lines.len() <= idx {
            self.stmt_source_lines.resize(idx + 1, None);
        }
        self.stmt_source_lines[idx] = Some(line);
        if self.mark_depth > 0 {
            self.undo.push(BuilderUndo::StmtSourceLine { idx, old: None });
        }
    }
    /// W29：登记 PRINTDATA/STRDATA 的静态数据节。
    pub fn add_data_section(&mut self, pc: StmtIdx, groups: Vec<Vec<crate::vm::DataItem>>) {
        let old = self.data_sections.insert(pc, groups);
        if self.mark_depth > 0 {
            self.undo.push(BuilderUndo::DataSection { pc, old });
        }
    }

    /// W2-wire：为指定语句登记输入等待规格（`pc` 必须已由 `add_stmt` 分配）。
    /// 规格只存于 builder/镜像，不参与二进制编码（runtime lowering 尚未降级 INPUT/WAIT 族）。
    pub fn set_wait_spec(&mut self, pc: StmtIdx, spec: crate::wait::WaitSpec) {
        let idx = pc as usize;
        let mut incoming = Some(spec);
        let old = if self.mark_depth > 0 && idx < self.wait_specs.len() {
            Some(std::mem::replace(&mut self.wait_specs[idx], incoming.take()))
        } else {
            None
        };
        if old.is_some() {
            self.undo.push(BuilderUndo::WaitSpec { idx, old });
            return;
        }
        if self.wait_specs.len() <= idx {
            self.wait_specs.resize(idx + 1, None);
        }
        self.wait_specs[idx] = incoming;
        if self.mark_depth > 0 {
            self.undo.push(BuilderUndo::WaitSpec { idx, old: None });
        }
    }

    pub fn finish(self) -> Result<FlatImage, String> {
        // 直接移动共享表，不再 clone 13 万 FuncMeta / 形参表 / 全量语句表（旧实现首行
        // `self.tables.clone()` 在启动期复制整个镜像元数据）。
        let ProgramBuilder { mut tables, .. } = self;
        if tables.ops.len() != tables.sites.len() {
            return Err(err("ops/sites length mismatch"));
        }
        if tables.ops.len() > u32::MAX as usize {
            return Err(err("too many statements"));
        }
        if tables.wait_specs.len() > tables.ops.len() {
            return Err(err("wait spec pc out of range"));
        }
        tables.wait_specs.resize(tables.ops.len(), None);
        if tables.stmt_pcs.len() > tables.ops.len() {
            return Err(err("stmt pc table longer than statements"));
        }
        tables.stmt_pcs.resize(tables.ops.len(), NO_ERBC_PC);
        tables.stmt_source_lines.resize(tables.ops.len(), None);
        for f in tables.funcs.iter() {
            // 只拒声明原名完全相同的条目；大小写变体是不同 canonical 名，
            // 精确匹配优先、upper fallback 另行处理（与 Kotlin/IR 同口径）。
            validate_func(f, tables.ops.len() as u32)?;
        }
        let name_index = FuncNameIndex::build(&tables.funcs).map_err(err)?;
        for (i, site) in tables.sites.iter().enumerate() {
            validate_site(
                site,
                &tables.exprs,
                &tables.forms,
                tables.funcs.len() as u32,
                i,
                tables.ops.len(),
                &tables.for_recs,
                &tables.switch_cases,
                tables.set_array_recs.len(),
                tables.varset_recs.len(),
                tables.split_recs.len(),
                &tables.w21l4_args,
                &tables.w21l4_num_dst,
                tables.call_arg_specs.len(),
                tables.savevar_names.len(),
            )?;
        }
        validate_set_arrays(&tables.set_array_recs, &tables.set_array_vals, tables.exprs.len())?;
        validate_param_tables(
            &tables.funcs,
            &tables.func_params,
            &tables.call_arg_specs,
            tables.exprs.len(),
            &tables.sites,
            tables.globals_int,
            tables.globals_str,
        )?;
        validate_m3a(
            &tables.for_recs,
            &tables.switch_cases,
            tables.exprs.len(),
            tables.strings.len(),
            tables.ops.len(),
        )?;
        validate_m3b(&tables.sites, tables.exprs.len(), tables.forms.len(), tables.ops.len())?;
        validate_forms(&tables.forms, &tables.pieces, &tables.expr_pool, &tables.exprs, &tables.strings)?;
        validate_calls(&tables.call_exprs, &tables.call_args, tables.exprs.len(), tables.strings.len())?;
        validate_form_exprs(&tables.exprs, &tables.form_expr_pieces, tables.exprs.len(), tables.strings.len())?;
        validate_dyn_vars(&tables.dyn_vars, &tables.dyn_var_args, &tables.dyn_var_dims, tables.exprs.len())?;
        validate_varsets(&tables.varset_recs, tables.exprs.len(), tables.strings.len())?;
        for (&pc, groups) in &tables.data_sections {
            if pc as usize >= tables.ops.len() {
                return Err(err("data section consumer pc out of range"));
            }
            for g in groups {
                for item in g {
                    match *item {
                        crate::vm::DataItem::Expr(e) => {
                            if e as usize >= tables.exprs.len() {
                                return Err(err("data section expr out of range"));
                            }
                        }
                        crate::vm::DataItem::Form(f) => {
                            if f as usize >= tables.forms.len() {
                                return Err(err("data section form out of range"));
                            }
                        }
                    }
                }
            }
        }
        for defs in &tables.func_param_defaults {
            for d in defs {
                if let Some(ParamDefault::Str(sid)) = d {
                    if *sid as usize >= tables.strings.len() {
                        return Err(err("param default string out of range"));
                    }
                }
            }
        }
        for (i, f) in tables.forms.iter().enumerate() {
            let start = f.piece_start as usize;
            let len = f.piece_len as usize;
            let ph = tables.pieces
                .get(start..start + len)
                .map_or(0, |ps| ps.iter().filter(|p| p.is_placeholder()).count());
            let pool = tables.expr_pool.get(i).map(|p| p.as_slice()).unwrap_or(&[]);
            if ph != pool.len() {
                return Err(err("form placeholder/pool mismatch"));
            }
            for e in pool {
                if *e as usize >= tables.exprs.len() {
                    return Err(err("pool expr out of range"));
                }
            }
        }
        for &(idx, _) in &tables.global_int_init {
            if idx >= tables.globals_int {
                return Err(err("global int init index out of range"));
            }
        }
        for (idx, _) in &tables.global_str_init {
            if *idx >= tables.globals_str {
                return Err(err("global str init index out of range"));
            }
        }
        for &(idx, _) in &tables.global_real_init {
            if idx >= tables.globals_real {
                return Err(err("global real init index out of range"));
            }
        }
        for &(fn_id, slot, _) in &tables.func_local_int_init {
            let f = tables
                .funcs
                .get(fn_id as usize)
                .ok_or_else(|| err("local int init function out of range"))?;
            if slot >= f.local_int {
                return Err(err("local int init slot out of range"));
            }
        }
        for &(fn_id, slot, sid) in &tables.func_local_str_init {
            let f = tables
                .funcs
                .get(fn_id as usize)
                .ok_or_else(|| err("local str init function out of range"))?;
            if slot >= f.local_str {
                return Err(err("local str init slot out of range"));
            }
            if sid as usize >= tables.strings.len() {
                return Err(err("local str init string out of range"));
            }
        }
        for r in &tables.split_recs {
            if (r.target as usize) >= tables.exprs.len() || (r.split as usize) >= tables.exprs.len() {
                return Err(err("split rec expr out of range"));
            }
        }
        Ok(FlatImage { name_index, tables })
    }

    /// 编码为版本化二进制镜像（FFI LoadArtifact 读的就是它）。
    pub fn encode(&self) -> Result<Vec<u8>, String> {
        if let Some((pc, site)) = self
            .sites
            .iter()
            .enumerate()
            .find_map(|(pc, site)| memory_only_site_name(site).map(|name| (pc, name)))
        {
            return Err(format!(
                "ERIM cannot encode memory-only site {site} at statement {pc}; keep in ProgramBuilder::finish image"
            ));
        }
        let wide = self.funcs.iter().any(func_meta_needs_wide);
        let version = if wide { IMAGE_VERSION_WIDE } else { IMAGE_VERSION };
        let mut out = Vec::new();
        out.extend_from_slice(IMAGE_MAGIC);
        out.extend_from_slice(&version.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // flags
        out.extend_from_slice(&(self.ops.len() as u32).to_le_bytes());
        out.extend_from_slice(&(self.exprs.len() as u32).to_le_bytes());
        out.extend_from_slice(&(self.expr_consts.len() as u32).to_le_bytes());
        out.extend_from_slice(&(self.expr_str_ids.len() as u32).to_le_bytes());
        out.extend_from_slice(&(self.forms.len() as u32).to_le_bytes());
        out.extend_from_slice(&(self.pieces.len() as u32).to_le_bytes());
        out.extend_from_slice(&(self.strings.len() as u32).to_le_bytes());
        out.extend_from_slice(&(self.funcs.len() as u32).to_le_bytes());
        out.extend_from_slice(&self.globals_int.to_le_bytes());
        out.extend_from_slice(&self.globals_str.to_le_bytes());
        out.extend_from_slice(&self.block_blocks.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes()); // reserved
        debug_assert_eq!(out.len(), HEADER_BYTES);

        out.extend_from_slice(&self.ops);
        for s in &self.sites {
            out.extend_from_slice(&site_to_rec(s));
        }
        for e in &self.exprs {
            out.push(e.kind);
            out.extend_from_slice(&[0u8; 3]);
            out.extend_from_slice(&e.a.to_le_bytes());
            out.extend_from_slice(&e.b.to_le_bytes());
        }
        for c in &self.expr_consts {
            out.extend_from_slice(&c.to_le_bytes());
        }
        for s in &self.expr_str_ids {
            out.extend_from_slice(&s.to_le_bytes());
        }
        for f in &self.forms {
            out.extend_from_slice(&f.template_str.to_le_bytes());
            out.extend_from_slice(&f.piece_start.to_le_bytes());
            out.extend_from_slice(&f.piece_len.to_le_bytes());
        }
        for p in &self.pieces {
            out.extend_from_slice(&p.encode_wire()?);
        }
        for s in &self.strings {
            out.extend_from_slice(&(s.len() as u32).to_le_bytes());
            for u in s {
                out.extend_from_slice(&u.to_le_bytes());
            }
        }
        // 每个 form 的占位表达式池（按 form 顺序）。
        for i in 0..self.forms.len() {
            let pool = &self.expr_pool[i];
            out.extend_from_slice(&(pool.len() as u32).to_le_bytes());
            for e in pool {
                out.extend_from_slice(&e.to_le_bytes());
            }
        }
        // 函数段：每函数 = 40 字节头 + 名称（len + utf16 units） + int 默认值 + str 默认值。
        for f in &self.funcs {
            // v1：六字段全部 <=u16，打包进 h[3..5]，其余保留字为 0（旧字节完全不变）。
            // v2：h[0] 标记 + h[6..8] 依次携带 (local_int,local_str)/(arg_int,arg_str)/
            // (int_required,str_required) 的高 16 位；低 16 位仍留在 h[3..5]，
            // 所以读取旧槽位的诊断/工具仍能看到低段，新解码器按 u32 无损重组。
            let h: [u32; 10] = [
                if wide { WIDE_FUNC_TAG } else { 0 },
                f.entry,
                f.end,
                ((f.local_int & 0xFFFF) << 16) | (f.local_str & 0xFFFF),
                ((f.arg_int & 0xFFFF) << 16) | (f.arg_str & 0xFFFF),
                ((f.int_required & 0xFFFF) << 16) | (f.str_required & 0xFFFF),
                if wide { pack_wide_halves(f.local_int, f.local_str) } else { 0 },
                if wide { pack_wide_halves(f.arg_int, f.arg_str) } else { 0 },
                if wide { pack_wide_halves(f.int_required, f.str_required) } else { 0 },
                0,
            ];
            for v in h {
                out.extend_from_slice(&v.to_le_bytes());
            }
            let name_units: Vec<u16> = f.name.encode_utf16().collect();
            out.extend_from_slice(&(name_units.len() as u32).to_le_bytes());
            for u in name_units {
                out.extend_from_slice(&u.to_le_bytes());
            }
            out.extend_from_slice(&(f.int_defaults.len() as u32).to_le_bytes());
            for d in &f.int_defaults {
                out.extend_from_slice(&d.to_le_bytes());
            }
            out.extend_from_slice(&(f.str_defaults.len() as u32).to_le_bytes());
            for d in &f.str_defaults {
                out.extend_from_slice(&d.to_le_bytes());
            }
        }
        // M3a 扩展段：仅在存在 FOR/SWITCH 记录时追加；旧镜像（无扩展）字节形状保持原样。
        // M3d：有函数调用表达式时同样追加扩展段（FOR/SWITCH 计数写 0，尾部追加调用表）。
        if !self.for_recs.is_empty()
            || !self.switch_cases.is_empty()
            || !self.call_exprs.is_empty()
            || !self.call_arg_specs.is_empty()
            || self.func_params.iter().any(|p| !p.is_empty())
            || self.func_param_defaults.iter().any(|d| !d.is_empty())
            || !self.global_int_init.is_empty()
            || !self.global_str_init.is_empty()
            || !self.func_local_int_init.is_empty()
            || !self.func_local_str_init.is_empty()
            || !self.split_recs.is_empty()
            || !self.set_array_recs.is_empty()
            || !self.set_array_vals.is_empty()
            || !self.form_expr_pieces.is_empty()
        || !self.dyn_vars.is_empty()
        || !self.dyn_var_args.is_empty()
        || !self.dyn_var_dims.is_empty()
        || !self.varset_recs.is_empty()
        {
            out.extend_from_slice(EXT_MAGIC);
            out.extend_from_slice(&1u32.to_le_bytes());
            out.extend_from_slice(&(self.for_recs.len() as u32).to_le_bytes());
            for r in &self.for_recs {
                let (vk, vi) = match r.var {
                    Some(v) => (v.kind(), v.index()),
                    None => (u8::MAX, 0),
                };
                out.push(vk);
                out.extend_from_slice(&[0u8; 3]);
                out.extend_from_slice(&vi.to_le_bytes());
                out.extend_from_slice(&r.start.to_le_bytes());
                out.extend_from_slice(&r.end.to_le_bytes());
                out.extend_from_slice(&r.step.to_le_bytes());
                out.extend_from_slice(&r.body.to_le_bytes());
                out.extend_from_slice(&r.next_pc.to_le_bytes());
            }
            out.extend_from_slice(&(self.switch_cases.len() as u32).to_le_bytes());
            for c in &self.switch_cases {
                out.push(c.kind);
                out.extend_from_slice(&[0u8; 3]);
                out.extend_from_slice(&c.a.to_le_bytes());
                out.extend_from_slice(&c.b.to_le_bytes());
                out.extend_from_slice(&c.target.to_le_bytes());
                out.extend_from_slice(&0u32.to_le_bytes());
            }
            // M3d 调用表：每条 12 字节（name/arg_start/arg_len）+ 实参槽位 u32 列表。
            out.extend_from_slice(&(self.call_exprs.len() as u32).to_le_bytes());
            for c in &self.call_exprs {
                out.extend_from_slice(&c.name.to_le_bytes());
                out.extend_from_slice(&c.arg_start.to_le_bytes());
                out.extend_from_slice(&c.arg_len.to_le_bytes());
            }
            out.extend_from_slice(&(self.call_args.len() as u32).to_le_bytes());
            for a in &self.call_args {
                out.extend_from_slice(&a.to_le_bytes());
            }
            // A1：形参绑定表 + 调用点实参规格表（旧镜像无此段，解码时按 off<len 判有无）。
            out.extend_from_slice(&(self.func_params.len() as u32).to_le_bytes());
            for params in &self.func_params {
                out.extend_from_slice(&(params.len() as u32).to_le_bytes());
                for p in params {
                    match p.target {
                        ParamTarget::ArgInt(n) => {
                            out.push(0);
                            out.extend_from_slice(&[0u8; 3]);
                            out.extend_from_slice(&n.to_le_bytes());
                        }
                        ParamTarget::ArgStr(n) => {
                            out.push(1);
                            out.extend_from_slice(&[0u8; 3]);
                            out.extend_from_slice(&n.to_le_bytes());
                        }
                        ParamTarget::Var(v) => {
                            out.push(2);
                            out.push(v.kind());
                            out.extend_from_slice(&[0u8; 2]);
                            out.extend_from_slice(&v.index().to_le_bytes());
                        }
                    }
                    out.push(p.is_str as u8);
                    out.push(p.is_ref as u8);
                    out.extend_from_slice(&[0u8; 2]);
                }
            }
            out.extend_from_slice(&(self.call_arg_specs.len() as u32).to_le_bytes());
            for s in &self.call_arg_specs {
                out.extend_from_slice(&s.expr.to_le_bytes());
                out.push(s.present as u8);
                out.extend_from_slice(&[0u8; 3]);
            }
            // A1：形参缺省值表（可选尾段；旧镜像无此段 = 全部无显式默认值）。
            out.extend_from_slice(&(self.func_param_defaults.len() as u32).to_le_bytes());
            for defs in &self.func_param_defaults {
                out.extend_from_slice(&(defs.len() as u32).to_le_bytes());
                for d in defs {
                    match d {
                        None => out.push(0),
                        Some(ParamDefault::Int(v)) => {
                            out.push(1);
                            out.extend_from_slice(&v.to_le_bytes());
                        }
                        Some(ParamDefault::Str(sid)) => {
                            out.push(2);
                            out.extend_from_slice(&sid.to_le_bytes());
                        }
                    }
                }
            }
            // 全局变量初值段（可选尾段；旧镜像无此段 = 全零/空串）。
            out.extend_from_slice(&(self.global_int_init.len() as u32).to_le_bytes());
            for (idx, v) in &self.global_int_init {
                out.extend_from_slice(&idx.to_le_bytes());
                out.extend_from_slice(&v.to_le_bytes());
            }
            out.extend_from_slice(&(self.global_str_init.len() as u32).to_le_bytes());
            for (idx, s) in &self.global_str_init {
                out.extend_from_slice(&idx.to_le_bytes());
                let units: Vec<u16> = s.encode_utf16().collect();
                out.extend_from_slice(&(units.len() as u32).to_le_bytes());
                for u in units {
                    out.extend_from_slice(&u.to_le_bytes());
                }
            }
            // SP_SET_ARRAY 批量赋值表（可选尾段）：rec 每条 20 字节，其后右值表达式表。
            out.extend_from_slice(&(self.set_array_recs.len() as u32).to_le_bytes());
            for r in &self.set_array_recs {
                out.push(r.dst.kind());
                out.extend_from_slice(&[0u8; 3]);
                out.extend_from_slice(&r.dst.index().to_le_bytes());
                out.extend_from_slice(&r.room.to_le_bytes());
                out.extend_from_slice(&r.val_start.to_le_bytes());
                out.extend_from_slice(&r.val_len.to_le_bytes());
            }
            out.extend_from_slice(&(self.set_array_vals.len() as u32).to_le_bytes());
            for e in &self.set_array_vals {
                out.extend_from_slice(&e.to_le_bytes());
            }
            // FormString 表达式片段表（可选尾段；旧镜像无此段）。20 字节/条。
            out.extend_from_slice(&(self.form_expr_pieces.len() as u32).to_le_bytes());
            for p in &self.form_expr_pieces {
                out.push(p.kind);
                out.push(p.align_left as u8);
                out.extend_from_slice(&[0u8; 2]);
                out.extend_from_slice(&p.expr.to_le_bytes());
                out.extend_from_slice(&p.width.to_le_bytes());
                out.extend_from_slice(&p.truthy.to_le_bytes());
                out.extend_from_slice(&p.falsy.to_le_bytes());
            }
            // 动态下标用户变量表（可选尾段；旧镜像无此段）。rec 每条 24 字节，
            // 其后下标表达式表与声明维度表（各 u32）。
            out.extend_from_slice(&(self.dyn_vars.len() as u32).to_le_bytes());
            for r in &self.dyn_vars {
                out.push(r.base_kind);
                out.extend_from_slice(&[0u8; 3]);
                out.extend_from_slice(&r.base_slot.to_le_bytes());
                out.extend_from_slice(&r.args_start.to_le_bytes());
                out.extend_from_slice(&r.args_len.to_le_bytes());
                out.extend_from_slice(&r.dims_start.to_le_bytes());
                out.extend_from_slice(&r.dims_len.to_le_bytes());
            }
            out.extend_from_slice(&(self.dyn_var_args.len() as u32).to_le_bytes());
            for e in &self.dyn_var_args {
                out.extend_from_slice(&e.to_le_bytes());
            }
            out.extend_from_slice(&(self.dyn_var_dims.len() as u32).to_le_bytes());
            for d in &self.dyn_var_dims {
                out.extend_from_slice(&d.to_le_bytes());
            }
            // VARSET 记录表（可选尾段；旧镜像无此段）。每条 32 字节。
            out.extend_from_slice(&(self.varset_recs.len() as u32).to_le_bytes());
            for r in &self.varset_recs {
                out.push(r.dst.kind());
                out.push(r.rank);
                out.push(r.is_str as u8);
                out.push(0);
                out.extend_from_slice(&r.dst.index().to_le_bytes());
                out.extend_from_slice(&r.len.to_le_bytes());
                out.extend_from_slice(&r.term.to_le_bytes());
                out.extend_from_slice(&r.start.to_le_bytes());
                out.extend_from_slice(&r.end.to_le_bytes());
                out.extend_from_slice(&r.name_sid.to_le_bytes());
                out.extend_from_slice(&[0u8; 4]);
            }
            // 动态私有变量压帧初值（可选尾段；旧镜像无此段 = 全零/空串）。
            out.extend_from_slice(&(self.func_local_int_init.len() as u32).to_le_bytes());
            for &(fn_id, slot, v) in &self.func_local_int_init {
                out.extend_from_slice(&fn_id.to_le_bytes());
                out.extend_from_slice(&slot.to_le_bytes());
                out.extend_from_slice(&v.to_le_bytes());
            }
            out.extend_from_slice(&(self.func_local_str_init.len() as u32).to_le_bytes());
            for &(fn_id, slot, sid) in &self.func_local_str_init {
                out.extend_from_slice(&fn_id.to_le_bytes());
                out.extend_from_slice(&slot.to_le_bytes());
                out.extend_from_slice(&sid.to_le_bytes());
            }
            // SPLIT 记录表（可选尾段）。
            out.extend_from_slice(&(self.split_recs.len() as u32).to_le_bytes());
            for r in &self.split_recs {
                out.extend_from_slice(&r.target.to_le_bytes());
                out.extend_from_slice(&r.split.to_le_bytes());
                out.extend_from_slice(&(r.num_kind as u32).to_le_bytes());
                out.extend_from_slice(&r.num_index.to_le_bytes());
                out.extend_from_slice(&(r.dst_kind as u32).to_le_bytes());
                out.extend_from_slice(&r.dst_index.to_le_bytes());
                out.extend_from_slice(&r.cap.to_le_bytes());
                out.extend_from_slice(&0u32.to_le_bytes());
            }
        }
        Ok(out)
    }

    pub fn decode(bytes: &[u8]) -> Result<FlatImage, String> {
        erim_decode::decode(bytes)
    }
}

/// 是否有任一函数元数据字段超过旧版打包槽的 16 位。
fn func_meta_needs_wide(f: &FuncMeta) -> bool {
    [f.local_int, f.local_str, f.arg_int, f.arg_str, f.int_required, f.str_required]
        .into_iter()
        .any(|v| v > u16::MAX as u32)
}

/// 把两个 u32 的高 16 位打入一个保留字（低半 = a，高半 = b）；低 16 位仍在旧打包槽。
fn pack_wide_halves(a: u32, b: u32) -> u32 {
    (a >> 16) | ((b >> 16) << 16)
}

fn validate_func(f: &FuncMeta, stmt_count: u32) -> Result<(), String> {
    if f.entry > stmt_count || f.end > stmt_count || f.entry > f.end {
        return Err(err("function range out of bounds"));
    }
    if f.int_required > f.arg_int || f.str_required > f.arg_str {
        return Err(err("required args exceed arg count"));
    }
    // local/arg 槽数保留完整 u32：真实蛇版脚本可超过 16 位（ERIM v2 宽函数头无损承载）。
    // 运行时 Frame/预算/槽索引本来就是 u32；这里只校验计数与默认值表的一致性。
    if f.int_defaults.len() as u32 != f.arg_int - f.int_required
        || f.str_defaults.len() as u32 != f.arg_str - f.str_required
    {
        return Err(err("defaults length mismatch"));
    }
    Ok(())
}

/// A1：校验形参绑定表与调用点实参规格表。
fn validate_param_tables(
    funcs: &[FuncMeta],
    func_params: &[Vec<ParamSlot>],
    specs: &[CallArgSpec],
    expr_count: usize,
    sites: &[Site],
    globals_int: u32,
    globals_str: u32,
) -> Result<(), String> {
    if func_params.len() > funcs.len() {
        return Err(err("func_params longer than funcs"));
    }
    for (fi, params) in func_params.iter().enumerate() {
        let Some(f) = funcs.get(fi) else {
            return Err(err("func_params index out of range"));
        };
        for p in params {
            if p.is_ref {
                // W9-REF：REF 形参槽只能以变量槽承载（callee 帧内别名描述槽）。
                match p.target {
                    ParamTarget::Var(
                        VarRef::LocalInt(_) | VarRef::LocalStr(_) | VarRef::GlobalInt(_) | VarRef::GlobalStr(_),
                    ) => {}
                    _ => return Err(err("REF param target must be a variable slot")),
                }
            }
            match p.target {
                ParamTarget::ArgInt(n) => {
                    if n >= f.arg_int {
                        return Err(err("param target arg int out of range"));
                    }
                }
                ParamTarget::ArgStr(n) => {
                    if n >= f.arg_str {
                        return Err(err("param target arg str out of range"));
                    }
                }
                ParamTarget::Var(v) => match v {
                    VarRef::LocalInt(i) => {
                        if i >= f.local_int {
                            return Err(err(&format!(
                                "param target local int out of range fi={fi} slot={i} local_int={} param={p:?}",
                                f.local_int
                            )));
                        }
                    }
                    VarRef::LocalStr(i) => {
                        if i >= f.local_str {
                            return Err(err(&format!(
                                "param target local str out of range fi={fi} slot={i} local_str={} param={p:?}",
                                f.local_str
                            )));
                        }
                    }
                    // W20-L2 B5：FLOAT 形参槽随帧桶贯通前，参数表校验 fail-closed；
                    // 私有 FLOAT 变量（非形参）不走此校验。
                    VarRef::LocalFloat(_) => {
                        return Err(err("float parameter target not yet supported in W20-L2"));
                    }
                    VarRef::ArgInt(i) => {
                        if i >= f.arg_int {
                            return Err(err("param target arg int slot out of range"));
                        }
                    }
                    VarRef::ArgStr(i) => {
                        if i >= f.arg_str {
                            return Err(err("param target arg str slot out of range"));
                        }
                    }
                    VarRef::GlobalInt(i) => {
                        if i >= globals_int {
                            return Err(err("param target global int out of range"));
                        }
                    }
                    VarRef::GlobalStr(i) => {
                        if i >= globals_str {
                            return Err(err("param target global str out of range"));
                        }
                    }
                    VarRef::SystemCount => {
                        return Err(err("param target cannot bind system count"));
                    }
                    // B2/B4：系统变量形参（TARGET/PLAYER 等）经 SysInt/SysStr 记录在调用
                    // 时刻写回系统 store；记录由降级期 `add_sys_ref` 发射，运行期
                    // `write_sys_int/write_sys_str` 做名字/类型/下标/可写严格校验，此处放行。
                    VarRef::SysInt(_) | VarRef::SysStr(_) => {}
                    VarRef::DynInt(_) | VarRef::DynStr(_) => {
                        return Err(err("param target cannot bind dynamic variable"));
                    }
                    // [W21-L5] 未绑定函数体 REF 无槽，不能作调用形参目标（fail-closed）。
                    VarRef::UnboundRef => {
                        return Err(err("param target cannot bind unbound REF variable"));
                    }
                    // [W21-L5] 静态 REAL 私有槽不作 W19 REF 形参目标（REAL 别名未在 W19 贯通）。
                    VarRef::GlobalReal(_) => {
                        return Err(err("param target cannot bind global REAL private variable"));
                    }
                    // W24-L1：RefElem 是运行期解析出的 REF 元素，不能作静态形参目标。
                    VarRef::RefElem { .. } => {
                        return Err(err("param target cannot bind a runtime REF element"));
                    }
                },
            }
        }
    }
    for s in specs {
        if s.expr != NO_EXPR && s.expr as usize >= expr_count {
            return Err(err("call arg spec expr out of range"));
        }
    }
    for site in sites {
        if let Site::CallTyped {
            callee,
            spec_start,
            spec_len,
            ..
        } = *site
        {
            if callee as usize >= funcs.len() {
                return Err(err("typed call target out of range"));
            }
            let end = (spec_start as usize)
                .checked_add(spec_len as usize)
                .ok_or_else(|| err("typed call spec range overflow"))?;
            if end > specs.len() {
                return Err(err("typed call spec range out of range"));
            }
        }
    }
    Ok(())
}

/// M3d：调用表校验（名字串下标、实参区间、实参表达式下标；`NO_EXPR` 是省略槽位）。
fn validate_calls(
    calls: &[CallExprRec],
    args: &[ExprIdx],
    expr_count: usize,
    string_count: usize,
) -> Result<(), String> {
    for c in calls {
        if c.name as usize >= string_count {
            return Err(err("call name string out of range"));
        }
        let start = c.arg_start as usize;
        let len = c.arg_len as usize;
        let end = start
            .checked_add(len)
            .ok_or_else(|| err("call arg range overflow"))?;
        if end > args.len() {
            return Err(err("call arg range out of range"));
        }
        for e in &args[start..end] {
            if *e != NO_EXPR && *e as usize >= expr_count {
                return Err(err("call arg expr out of range"));
            }
        }
    }
    Ok(())
}

fn validate_site(
    site: &Site,
    exprs: &[ExprRec],
    forms: &[Form],
    func_count: u32,
    _pc: usize,
    stmt_count: usize,
    for_recs: &[ForRec],
    switch_cases: &[SwitchCase],
    set_array_len: usize,
    varset_len: usize,
    split_len: usize,
    w21l4_args: &[ExprIdx],
    w21l4_num_dst: &[VarRef],
    call_arg_specs_len: usize,
    savevar_name_count: usize,
) -> Result<(), String> {
    let expr_ok = |e: ExprIdx| -> bool { (e as usize) < exprs.len() || e == NO_EXPR };
    let form_ok = |f: FormIdx| -> bool { (f as usize) < forms.len() };
    let target_ok = |t: StmtIdx| -> bool { (t as usize) < stmt_count };
    let spec_range_ok = |start: u32, len: u16| -> bool {
        start
            .checked_add(len as u32)
            .is_some_and(|end| end as usize <= call_arg_specs_len)
    };
    match site.clone() {
        Site::None => Ok(()),
        Site::Assign { expr, .. } => {
            if expr_ok(expr) {
                Ok(())
            } else {
                Err(err("assign expr out of range"))
            }
        }
        Site::Compound { expr, .. } => {
            if expr_ok(expr) {
                Ok(())
            } else {
                Err(err("compound expr out of range"))
            }
        }
        Site::Jump { target } => {
            if target_ok(target) {
                Ok(())
            } else {
                Err(err("jump target out of range"))
            }
        }
        Site::JumpIfFalse { expr, target } => {
            if expr_ok(expr) && target_ok(target) {
                Ok(())
            } else if !expr_ok(expr) {
                Err(err("jump expr out of range"))
            } else {
                Err(err("jump-if-false target out of range"))
            }
        }
        Site::Call { callee, .. } => {
            if callee < func_count {
                Ok(())
            } else {
                Err(err("call target out of range"))
            }
        }
        Site::CallForm { form, .. } => {
            if form_ok(form) {
                Ok(())
            } else {
                Err(err("callform form out of range"))
            }
        }
        Site::CallTyped { callee, .. } => {
            if callee < func_count {
                Ok(())
            } else {
                Err(err("typed call target out of range"))
            }
        }
        // W19-L3 P0-5：TRY 静态调用允许越界被调（exec 边界吞掉并写 0）；非 try 仍拒。
        Site::CallTypedTry { callee, is_try, spec_start, spec_len, .. } => {
            if !spec_range_ok(spec_start, spec_len) {
                Err(err("typed try call spec range out of range"))
            } else if callee < func_count || is_try {
                Ok(())
            } else {
                Err(err("typed try call target out of range"))
            }
        }
        Site::CallByName { name, spec_start, spec_len, .. } => {
            if !expr_ok(name) {
                Err(err("call-by-name name expr out of range"))
            } else if !spec_range_ok(spec_start, spec_len) {
                Err(err("call-by-name spec range out of range"))
            } else {
                Ok(())
            }
        }
        Site::Return { .. } => Ok(()),
        Site::Print { form, .. }
        | Site::PrintDefaultFore { form, .. }
        | Site::PrintForm { form, .. }
        | Site::DebugPrint { form, .. } => {
            if form_ok(form) {
                Ok(())
            } else {
                Err(err("print form out of range"))
            }
        }
        Site::PrintValue { expr, .. } | Site::PrintValueDefaultFore { expr, .. } => {
            if expr_ok(expr) {
                Ok(())
            } else {
                Err(err("printv expr out of range"))
            }
        }
        Site::DebugPrintValue { expr, .. } => {
            if expr_ok(expr) {
                Ok(())
            } else {
                Err(err("debugprintv expr out of range"))
            }
        }
        Site::Branch { expr, target } | Site::WhileCheck { expr, target } => {
            if !expr_ok(expr) {
                return Err(err("branch expr out of range"));
            }
            if target_ok(target) {
                Ok(())
            } else {
                Err(err("branch target out of range"))
            }
        }
        Site::WhileEnd { expr, body } => {
            if !expr_ok(expr) {
                return Err(err("wend expr out of range"));
            }
            if target_ok(body) {
                Ok(())
            } else {
                Err(err("wend body target out of range"))
            }
        }
        Site::ForInit { rec } | Site::Next { rec } => {
            if (rec as usize) < for_recs.len() {
                Ok(())
            } else {
                Err(err("for rec out of range"))
            }
        }
        Site::Switch { expr, case_start, case_len, target } => {
            if !expr_ok(expr) {
                return Err(err("switch expr out of range"));
            }
            if case_len > u16::MAX as u32 {
                return Err(err("switch case range too large"));
            }
            let end = (case_start as usize).checked_add(case_len as usize);
            if end.map_or(true, |e| e > switch_cases.len()) {
                return Err(err("switch case range out of range"));
            }
            if target_ok(target) {
                Ok(())
            } else {
                Err(err("switch target out of range"))
            }
        }
        Site::WaitInput => Ok(()),
        Site::WaitTime { expr } => {
            if expr_ok(expr) {
                Ok(())
            } else {
                Err(err("wait time expr out of range"))
            }
        }
        Site::Break { target } | Site::Continue { target } => {
            if target_ok(target) {
                Ok(())
            } else {
                Err(err("break/continue target out of range"))
            }
        }
        Site::Do | Site::Restart | Site::DataList | Site::EndList | Site::ResetData => Ok(()),
        Site::Loop { expr, body } => {
            if expr_ok(expr) && target_ok(body) {
                Ok(())
            } else if !expr_ok(expr) {
                Err(err("loop expr out of range"))
            } else {
                Err(err("loop body out of range"))
            }
        }
        Site::Goto { target } => {
            if target_ok(target) {
                Ok(())
            } else {
                Err(err("goto target out of range"))
            }
        }
        Site::Data { expr } => {
            if expr_ok(expr) {
                Ok(())
            } else {
                Err(err("data expr out of range"))
            }
        }
        Site::DataForm { form } => {
            if form_ok(form) {
                Ok(())
            } else {
                Err(err("dataform form out of range"))
            }
        }
        Site::StrData { dst } => {
            // [W21-L3] STRDATA 目标可为命名系统字符串数组（如 RESULTS，runtime 降为
            // VarRef::SysStr；执行臂 h_strdata→strdata_select→write_str_var 已支持）。
            // 旧校验漏 SysStr，导致真实 erbc eager 全量降级在首个 STRDATA→RESULTS 处误拒。
            if matches!(
                dst,
                VarRef::LocalStr(_)
                    | VarRef::ArgStr(_)
                    | VarRef::GlobalStr(_)
                    | VarRef::DynStr(_)
                    | VarRef::SysStr(_)
            ) {
                Ok(())
            } else {
                Err(err("strdata dst must be a string variable"))
            }
        }
        Site::ClearLine { lines } => {
            if expr_ok(lines) {
                Ok(())
            } else {
                Err(err("clearline expr out of range"))
            }
        }
        Site::SetColor { r, g, b, .. } => {
            if expr_ok(r) && expr_ok(g) && expr_ok(b) {
                Ok(())
            } else {
                Err(err("setcolor expr out of range"))
            }
        }
        Site::ResetColor { .. } => Ok(()),
        Site::FontStyle { expr, .. } => {
            if expr == NO_EXPR || expr_ok(expr) {
                Ok(())
            } else {
                Err(err("fontstyle expr out of range"))
            }
        }
        Site::HtmlPrint { expr, .. } => {
            if expr == NO_EXPR || expr_ok(expr) {
                Ok(())
            } else {
                Err(err("htmlprint expr out of range"))
            }
        }
        Site::CustomDrawLine { expr } => {
            if expr == NO_EXPR || expr_ok(expr) {
                Ok(())
            } else {
                Err(err("drawline expr out of range"))
            }
        }
        Site::Input { kind, time, def } => {
            let kind_ok = matches!(
                kind,
                INPUT_KIND_NUMBER..=INPUT_KIND_TTEXT
                    | INPUT_KIND_ANYVALUE
                    | INPUT_KIND_MOUSEKEY
            );
            if !kind_ok {
                Err(err("input kind out of range"))
            } else if (time == NO_EXPR || expr_ok(time)) && (def == NO_EXPR || expr_ok(def)) {
                Ok(())
            } else {
                Err(err("input expr out of range"))
            }
        }
        Site::AddChara { expr } => {
            if expr == NO_EXPR || expr_ok(expr) {
                Ok(())
            } else {
                Err(err("addchara expr out of range"))
            }
        }
        Site::Begin { expr } => {
            if expr == NO_EXPR || expr_ok(expr) {
                Ok(())
            } else {
                Err(err("begin expr out of range"))
            }
        }
        Site::Throw { form } => {
            if form_ok(form) {
                Ok(())
            } else {
                Err(err("throw form out of range"))
            }
        }
        Site::ThrowValue { expr } => {
            if expr_ok(expr) {
                Ok(())
            } else {
                Err(err("throwv expr out of range"))
            }
        }
        Site::Assert { cond } => {
            if expr_ok(cond) {
                Ok(())
            } else {
                Err(err("assert expr out of range"))
            }
        }
        Site::Alignment { expr } | Site::Redraw { expr } => {
            if expr_ok(expr) {
                Ok(())
            } else {
                Err(err("alignment/redraw expr out of range"))
            }
        }
        Site::LoadGlobal { dst } => {
            if matches!(
                dst,
                VarRef::LocalInt(_) | VarRef::ArgInt(_) | VarRef::GlobalInt(_) | VarRef::DynInt(_)
            ) {
                Ok(())
            } else {
                Err(err("loadglobal dst must be an int variable"))
            }
        }
        Site::SaveGlobal => Ok(()),
        Site::StopBgm | Site::StopSound => Ok(()),
        Site::SetTextBg { rgb, opacity } => {
            if expr_ok(rgb) && expr_ok(opacity) {
                Ok(())
            } else {
                Err(err("text background color expr out of range"))
            }
        }
        Site::SetArray { rec } => {
            if (rec as usize) < set_array_len {
                Ok(())
            } else {
                Err(err("set array rec out of range"))
            }
        }
        Site::VarSet { rec } => {
            if (rec as usize) < varset_len {
                Ok(())
            } else {
                Err(err("varset rec out of range"))
            }
        }
        Site::CVarSet { rec } => {
            if (rec as usize) < varset_len {
                Ok(())
            } else {
                Err(err("cvar set rec out of range"))
            }
        }
        Site::PrintButton { text, word, align } => {
            if align > 2 {
                Err(err("printbutton align out of range"))
            } else if (text == NO_EXPR || expr_ok(text)) && (word == NO_EXPR || expr_ok(word)) {
                Ok(())
            } else {
                Err(err("printbutton expr out of range"))
            }
        }
        Site::SetFont { expr } => {
            if expr == NO_EXPR || expr_ok(expr) {
                Ok(())
            } else {
                Err(err("setfont expr out of range"))
            }
        }
        Site::StrlenForm { expr, .. } => {
            if expr == NO_EXPR || expr_ok(expr) {
                Ok(())
            } else {
                Err(err("strlenform expr out of range"))
            }
        }
        Site::PrintData { .. } => Ok(()),
        Site::Bit { op, expr, .. } => {
            if op > 2 {
                Err(err("bit op out of range"))
            } else if expr_ok(expr) {
                Ok(())
            } else {
                Err(err("bit expr out of range"))
            }
        }
        Site::Split { rec } => {
            if (rec as usize) < split_len {
                Ok(())
            } else {
                Err(err("split rec out of range"))
            }
        }
        // 数组族 / W19Long 的表达式下标越界校验（NO_EXPR 合法）。
        Site::ArrayCopy { src, dst } => {
            if expr_ok(src) && expr_ok(dst) {
                Ok(())
            } else {
                Err(err("arraycopy expr out of range"))
            }
        }
        Site::ArrayShift(payload) => {
            let (shift, fill, start, end) = (
                payload.shift,
                payload.fill,
                payload.start,
                payload.end,
            );
            if [shift, fill, start, end].iter().all(|&e| expr_ok(e)) {
                Ok(())
            } else {
                Err(err("arrayshift expr out of range"))
            }
        }
        Site::ArrayRemove(payload) => {
            let (start, count) = (payload.start, payload.count);
            if expr_ok(start) && expr_ok(count) {
                Ok(())
            } else {
                Err(err("arrayremove expr out of range"))
            }
        }
        Site::Swap(_) => Ok(()),
        Site::ArraySort(payload) => {
            let (start, end) = (payload.start, payload.end);
            if expr_ok(start) && expr_ok(end) {
                Ok(())
            } else {
                Err(err("arraysort expr out of range"))
            }
        }
        Site::W19Long { a, b, c, .. } => {
            if [a, b, c].iter().all(|&e| expr_ok(e)) {
                Ok(())
            } else {
                Err(err("w19long expr out of range"))
            }
        }
        Site::PrintImg { name, name_b, name_m, parts_start, parts_len } => {
            let from = parts_start as usize;
            let to = from.saturating_add(parts_len as usize);
            let Some(parts) = w21l4_args.get(from..to) else {
                return Err(err("print_img parts side table out of range"));
            };
            if [name, name_b, name_m].iter().all(|&e| expr_ok(e))
                && parts.iter().all(|&packed| expr_ok(packed & 0x7fff_ffff))
            { Ok(()) } else { Err(err("print_img expr out of range")) }
        }
        // [W21-L4] W21L4 表达式下标校验（NO_EXPR 合法；args 只校验前 arg_count 个）。
        // [rall-l4] args 改侧表后判据加一条：侧表区间不足 `arg_count` 条也是越界（fail-closed，
        // 与旧内联数组「多出来的是 NO_EXPR、越界即拒」等价）。
        Site::W21L4(payload) => {
            let (a, b, c) = (payload.a, payload.b, payload.c);
            let (args_start, arg_count, num_dst) =
                (payload.args_start, payload.arg_count, payload.num_dst);
            if arg_count as usize > W21L4_ARGS_MAX {
                return Err(err(&format!(
                    "w21l4 arg_count {arg_count} exceeds {W21L4_ARGS_MAX}"
                )));
            }
            let from = args_start as usize;
            let to = from.saturating_add(arg_count as usize);
            let Some(args) = w21l4_args.get(from..to) else {
                return Err(err("w21l4 args side table out of range"));
            };
            let mut ok = expr_ok(a) && expr_ok(b) && expr_ok(c);
            for &e in args {
                ok &= expr_ok(e);
            }
            if ok {
                let num_ok = num_dst == u32::MAX
                    || (num_dst as usize) < w21l4_num_dst.len();
                if num_ok {
                    Ok(())
                } else {
                    Err(err("w21l4 num_dst side table index out of range"))
                }
            } else {
                Err(err("w21l4 expr out of range"))
            }
        }
        // TWAIT/AWAIT 两参/单参表达式下标校验（NO_EXPR 合法）。
        Site::TWait { time, form } => {
            if expr_ok(time) && expr_ok(form) {
                Ok(())
            } else {
                Err(err("twait expr out of range"))
            }
        }
        Site::Await { expr } => {
            if expr == NO_EXPR || expr_ok(expr) {
                Ok(())
            } else {
                Err(err("await expr out of range"))
            }
        }
        // SKIPDISP 校验开关表达式在界内；NOSKIP/ENDNOSKIP 无载荷。
        Site::SkipDisp { expr } => {
            if expr_ok(expr) {
                Ok(())
            } else {
                Err(err("skipdisp expr out of range"))
            }
        }
        Site::NoSkip | Site::EndNoSkip => Ok(()),
        // PRINTPLAIN/REUSELASTLINE/PRINTFORMS/SETCOLORBYNAME 校验字符串表达式在界内。
        Site::PrintPlain { expr }
        | Site::ReuseLastLine { expr }
        | Site::PrintForms { expr, .. }
        | Site::SetColorByName { expr } => {
            if expr_ok(expr) {
                Ok(())
            } else {
                Err(err("print expr out of range"))
            }
        }
        // [W20-L1] 存档/读档语句族站点表达式下标校验。
        Site::SaveData { slot, text } => {
            if expr_ok(slot) && expr_ok(text) {
                Ok(())
            } else {
                Err(err("savedata expr out of range"))
            }
        }
        Site::LoadData { slot } | Site::DelData { slot } | Site::LoadVar { name: slot } => {
            if expr_ok(slot) {
                Ok(())
            } else {
                Err(err("save io expr out of range"))
            }
        }
        Site::SaveVar { name, mes, vars } => {
            if expr_ok(name) && expr_ok(mes) && expr_ok(vars) {
                Ok(())
            } else {
                Err(err("savevar expr out of range"))
            }
        }
        Site::SaveVarList { name, mes, names_start, names_len } => {
            if !expr_ok(name) || !expr_ok(mes) {
                Err(err("savevar list expr out of range"))
            } else if names_start
                .checked_add(names_len)
                .is_none_or(|end| end as usize > savevar_name_count)
            {
                Err(err("savevar names side table out of range"))
            } else {
                Ok(())
            }
        }
        Site::SaveLoadGame { .. } | Site::ResetGlobal => Ok(()),
    }
}

/// 校验 VARSET 记录表：目标种类合法（仅允许槽型/系统占位，不允许动态下标）、
/// 三条表达式下标在界内或 `NO_EXPR`、名字串下标在界内。
fn validate_varsets(recs: &[VarSetRec], expr_len: usize, str_len: usize) -> Result<(), String> {
    let expr_ok = |e: ExprIdx| -> bool { (e as usize) < expr_len || e == NO_EXPR };
    for r in recs {
        match r.dst.kind() {
            VAR_LOCAL_INT | VAR_LOCAL_STR | VAR_ARG_INT | VAR_ARG_STR | VAR_GLOBAL_INT
            | VAR_GLOBAL_STR | VAR_SYS_INT | VAR_SYS_STR => {}
            _ => return Err(err("varset dst kind not supported")),
        }
        if !expr_ok(r.term) || !expr_ok(r.start) || !expr_ok(r.end) {
            return Err(err("varset expr out of range"));
        }
        if (r.name_sid as usize) >= str_len {
            return Err(err("varset name sid out of range"));
        }
        if r.rank > 3 {
            return Err(err("varset rank out of range"));
        }
        let dst_str = matches!(
            r.dst,
            VarRef::LocalStr(_) | VarRef::ArgStr(_) | VarRef::GlobalStr(_) | VarRef::SysStr(_)
        );
        if dst_str != r.is_str {
            return Err(err("varset is_str disagrees with dst kind"));
        }
    }
    Ok(())
}

/// 校验动态下标用户变量表：基址种类、下标表达式区间、声明维度区间均在界内。
fn validate_dyn_vars(
    recs: &[DynVarRec],
    args: &[ExprIdx],
    dims: &[u32],
    expr_len: usize,
) -> Result<(), String> {
    for r in recs {
        if r.base_kind > VAR_GLOBAL_STR {
            return Err(err("dyn var base kind invalid"));
        }
        let a_start = r.args_start as usize;
        let a_end = a_start
            .checked_add(r.args_len as usize)
            .ok_or_else(|| err("dyn var args range overflow"))?;
        if a_end > args.len() {
            return Err(err("dyn var args out of bounds"));
        }
        for &e in &args[a_start..a_end] {
            if e as usize >= expr_len {
                return Err(err("dyn var arg expr out of range"));
            }
        }
        let d_start = r.dims_start as usize;
        let d_end = d_start
            .checked_add(r.dims_len as usize)
            .ok_or_else(|| err("dyn var dims range overflow"))?;
        if d_end > dims.len() {
            return Err(err("dyn var dims out of bounds"));
        }
        for &d in &dims[d_start..d_end] {
            if d == 0 {
                return Err(err("dyn var dim must be positive"));
            }
        }
    }
    Ok(())
}

/// 校验 SP_SET_ARRAY 批量赋值表：rec 的下标区间与右值表达式均在界内，目标类型受支持。
fn validate_set_arrays(
    recs: &[SetArrayRec],
    vals: &[ExprIdx],
    expr_len: usize,
) -> Result<(), String> {
    for r in recs {
        let ok_dst = matches!(
            r.dst,
            VarRef::LocalInt(_)
                | VarRef::LocalStr(_)
                | VarRef::ArgInt(_)
                | VarRef::ArgStr(_)
                | VarRef::GlobalInt(_)
                | VarRef::GlobalStr(_)
                | VarRef::SysInt(_)
                | VarRef::SysStr(_)
                | VarRef::DynInt(_)
                | VarRef::DynStr(_)
        );
        if !ok_dst {
            return Err(err("set array dst kind unsupported"));
        }
        let start = r.val_start as usize;
        let len = r.val_len as usize;
        let end = start.checked_add(len).ok_or_else(|| err("set array val range overflow"))?;
        if end > vals.len() {
            return Err(err("set array val range out of bounds"));
        }
        for &e in &vals[start..end] {
            if e as usize >= expr_len {
                return Err(err("set array val expr out of range"));
            }
        }
    }
    Ok(())
}

/// `EXPR_FORM` 片段区间与各片段内部下标校验（`form_expr_pieces` 载荷）。
fn validate_form_exprs(
    exprs: &[ExprRec],
    pieces: &[FormExprPiece],
    expr_len: usize,
    string_len: usize,
) -> Result<(), String> {
    for rec in exprs {
        if rec.kind != EXPR_FORM {
            continue;
        }
        let start = rec.a as usize;
        let len = rec.b as usize;
        if len == 0 {
            return Err(err("form expr has no pieces"));
        }
        let end = start.checked_add(len).ok_or_else(|| err("form expr range overflow"))?;
        let Some(slice) = pieces.get(start..end) else {
            return Err(err("form expr piece range out of bounds"));
        };
        for p in slice {
            match p.kind {
                FORM_PIECE_TEXT => {
                    if p.expr as usize >= string_len {
                        return Err(err("form expr text string out of range"));
                    }
                    if p.width != NO_EXPR || p.truthy != NO_EXPR || p.falsy != NO_EXPR {
                        return Err(err("form expr text piece carries expressions"));
                    }
                }
                FORM_PIECE_CURLY | FORM_PIECE_PERCENT => {
                    if p.expr as usize >= expr_len {
                        return Err(err("form expr value out of range"));
                    }
                    if p.width != NO_EXPR && p.width as usize >= expr_len {
                        return Err(err("form expr width out of range"));
                    }
                    if p.truthy != NO_EXPR || p.falsy != NO_EXPR {
                        return Err(err("form expr conversion piece carries branches"));
                    }
                }
                FORM_PIECE_YEN_AT => {
                    if p.expr as usize >= expr_len {
                        return Err(err("form expr condition out of range"));
                    }
                    if p.truthy as usize >= expr_len || p.falsy as usize >= expr_len {
                        return Err(err("form expr branch out of range"));
                    }
                    if p.width != NO_EXPR || p.align_left {
                        return Err(err("form expr yen-at piece carries width"));
                    }
                }
                _ => return Err(err("bad form expr piece kind")),
            }
        }
    }
    Ok(())
}

/// M3b 目标界校验（与 `validate_m3a` 同口径）：GOTO 目标、LOOP body、DATA/DATAFORM 句柄均在界内。
fn validate_m3b(sites: &[Site], expr_len: usize, form_len: usize, stmt_len: usize) -> Result<(), String> {
    for site in sites {
        match site.clone() {
            Site::Goto { target } => {
                if target as usize >= stmt_len {
                    return Err(err("goto target out of range"));
                }
            }
            Site::Loop { expr, body } => {
                if expr != NO_EXPR && expr as usize >= expr_len {
                    return Err(err("loop expr out of range"));
                }
                if body as usize >= stmt_len {
                    return Err(err("loop body out of range"));
                }
            }
            Site::Data { expr } => {
                if expr != NO_EXPR && expr as usize >= expr_len {
                    return Err(err("data expr out of range"));
                }
            }
            Site::DataForm { form } => {
                if form as usize >= form_len {
                    return Err(err("dataform form out of range"));
                }
            }
            _ => {}
        }
    }
    Ok(())
}

/// M3a 扩展表校验：表达式/目标 pc/字符串 case 下标均在界内。
fn validate_m3a(
    for_recs: &[ForRec],
    switch_cases: &[SwitchCase],
    expr_len: usize,
    string_len: usize,
    stmt_len: usize,
) -> Result<(), String> {
    let eok = |e: ExprIdx| -> bool { e == NO_EXPR || (e as usize) < expr_len };
    for r in for_recs {
        if !eok(r.start) || !eok(r.end) || !eok(r.step) || r.start == NO_EXPR || r.end == NO_EXPR {
            return Err(err("for expression out of range"));
        }
        if let Some(v) = r.var {
            if !matches!(
                v,
                VarRef::LocalInt(_) | VarRef::ArgInt(_) | VarRef::GlobalInt(_) | VarRef::DynInt(_)
            ) {
                return Err(err("for var must be int"));
            }
        }
        if r.body as usize >= stmt_len || r.next_pc as usize >= stmt_len {
            return Err(err("for loop target out of range"));
        }
    }
    for c in switch_cases {
        if c.kind > SWITCH_ELSE {
            return Err(err("bad switch case kind"));
        }
        if c.kind == SWITCH_EQ_STR && (c.a < 0 || c.a as usize >= string_len) {
            return Err(err("switch case string out of range"));
        }
        if c.target as usize >= stmt_len {
            return Err(err("switch case target out of range"));
        }
    }
    Ok(())
}

fn validate_forms(
    forms: &[Form],
    pieces: &[FormPiece],
    _expr_pool: &[Vec<ExprIdx>],
    _exprs: &[ExprRec],
    strings: &[Vec<u16>],
) -> Result<(), String> {
    for f in forms {
        let ts = f.template_str as usize;
        let Some(s) = strings.get(ts) else {
            return Err(err("form template string out of range"));
        };
        let start = f.piece_start as usize;
        let len = f.piece_len as usize;
        let Some(ps) = pieces.get(start..start + len) else {
            return Err(err("form pieces out of range"));
        };
        for p in ps {
            match *p {
                FormPiece::Placeholder => continue,
                FormPiece::Text { unit_start, unit_len } => {
                    if unit_len == 0 {
                        return Err(err("invalid form piece: text unit_len must be non-zero"));
                    }
                    if unit_start == FORM_PIECE_WIRE_PLACEHOLDER_START {
                        return Err(err(
                            "invalid form piece: placeholder start reserved for Placeholder",
                        ));
                    }
                    let end = (unit_start as usize).checked_add(unit_len as usize);
                    if end.map_or(true, |e| e > s.len()) {
                        return Err(err("form piece out of range"));
                    }
                }
            }
        }
    }
    Ok(())
}

/// ERIM v1 的 16 字节站点记录无法表达的站点；`encode` 必须显式失败而非写出半截镜像。
fn memory_only_site_name(site: &Site) -> Option<&'static str> {
    match site {
        Site::ArrayCopy { .. } => Some("ArrayCopy"),
        Site::ArrayShift(_) => Some("ArrayShift"),
        Site::ArrayRemove(_) => Some("ArrayRemove"),
        Site::Swap(_) => Some("Swap"),
        Site::ArraySort(_) => Some("ArraySort"),
        Site::W19Long { .. } => Some("W19Long"),
        Site::PrintImg { .. } => Some("PrintImg"),
        Site::W21L4(_) => Some("W21L4"),
        Site::SaveVarList { .. } => Some("SaveVarList"),
        _ => None,
    }
}

fn site_to_rec(site: &Site) -> [u8; SITE_REC_BYTES] {
    let mut r = [0u8; SITE_REC_BYTES];
    r[0] = site.kind();
    match site.clone() {
        Site::None => {}
        Site::Assign { dst, expr } => {
            r[1] = dst.kind();
            r[8..12].copy_from_slice(&dst.index().to_le_bytes());
            r[12..16].copy_from_slice(&expr.to_le_bytes());
        }
        Site::Compound { op, dst, expr } => {
            r[1] = dst.kind();
            r[2] = op;
            r[8..12].copy_from_slice(&dst.index().to_le_bytes());
            r[12..16].copy_from_slice(&expr.to_le_bytes());
        }
        Site::Jump { target } => {
            r[8..12].copy_from_slice(&target.to_le_bytes());
        }
        Site::JumpIfFalse { expr, target } => {
            r[8..12].copy_from_slice(&expr.to_le_bytes());
            r[12..16].copy_from_slice(&target.to_le_bytes());
        }
        Site::Call {
            callee,
            arg_start,
            arg_len,
            dst,
        } => {
            r[8..12].copy_from_slice(&callee.to_le_bytes());
            r[4..8].copy_from_slice(&((arg_start as u32) | ((arg_len as u32) << 16)).to_le_bytes());
            r[12..16].copy_from_slice(&dst.to_le_bytes());
        }
        Site::CallForm {
            form,
            arg_start,
            arg_len,
            dst,
        } => {
            r[8..12].copy_from_slice(&form.to_le_bytes());
            r[4..8].copy_from_slice(&((arg_start as u32) | ((arg_len as u32) << 16)).to_le_bytes());
            r[12..16].copy_from_slice(&dst.to_le_bytes());
        }
        Site::CallTyped {
            callee,
            spec_start,
            spec_len,
            dst,
            ret_str,
        } => {
            r[8..12].copy_from_slice(&callee.to_le_bytes());
            r[4..8].copy_from_slice(&spec_start.to_le_bytes());
            r[1..3].copy_from_slice(&spec_len.to_le_bytes());
            r[3] = u8::from(ret_str);
            r[12..16].copy_from_slice(&dst.to_le_bytes());
        }
        Site::CallTypedTry {
            callee,
            spec_start,
            spec_len,
            dst,
            ret_str,
            is_try,
        } => {
            // W19-L3：复用 CallTyped 布局，r[3] bit1 存 is_try（bit0 仍为 ret_str）。
            r[8..12].copy_from_slice(&callee.to_le_bytes());
            r[4..8].copy_from_slice(&spec_start.to_le_bytes());
            r[1..3].copy_from_slice(&spec_len.to_le_bytes());
            r[3] = u8::from(ret_str) | (u8::from(is_try) << 1);
            r[12..16].copy_from_slice(&dst.to_le_bytes());
        }
        Site::CallByName {
            name,
            spec_start,
            spec_len,
            dst,
            ret_str,
            is_try,
            is_callf,
            is_jump,
        } => {
            r[1] = u8::from(ret_str)
                | (u8::from(is_try) << 1)
                | (u8::from(is_callf) << 2)
                | (u8::from(is_jump) << 3);
            r[2..4].copy_from_slice(&spec_len.to_le_bytes());
            r[4..8].copy_from_slice(&spec_start.to_le_bytes());
            r[8..12].copy_from_slice(&name.to_le_bytes());
            r[12..16].copy_from_slice(&dst.to_le_bytes());
        }
        Site::Return { expr } => {
            r[8..12].copy_from_slice(&expr.to_le_bytes());
        }
        Site::Print { form, newline, wait } => {
            r[1] = newline as u8 | ((wait as u8) << 1);
            r[8..12].copy_from_slice(&form.to_le_bytes());
        }
        Site::PrintValue { expr, newline, wait } => {
            r[1] = newline as u8 | ((wait as u8) << 1);
            r[8..12].copy_from_slice(&expr.to_le_bytes());
        }
        Site::PrintDefaultFore { form, newline, wait } => {
            r[1] = newline as u8 | ((wait as u8) << 1);
            r[8..12].copy_from_slice(&form.to_le_bytes());
        }
        Site::PrintValueDefaultFore { expr, newline, wait } => {
            r[1] = newline as u8 | ((wait as u8) << 1);
            r[8..12].copy_from_slice(&expr.to_le_bytes());
        }
        Site::PrintForm { form, newline, wait } => {
            r[1] = newline as u8 | ((wait as u8) << 1);
            r[8..12].copy_from_slice(&form.to_le_bytes());
        }
        Site::DebugPrint { form, newline } => {
            r[1] = newline as u8;
            r[8..12].copy_from_slice(&form.to_le_bytes());
        }
        Site::DebugPrintValue { expr, newline } => {
            r[1] = newline as u8;
            r[8..12].copy_from_slice(&expr.to_le_bytes());
        }
        Site::Branch { expr, target } => {
            r[8..12].copy_from_slice(&expr.to_le_bytes());
            r[12..16].copy_from_slice(&target.to_le_bytes());
        }
        Site::WhileCheck { expr, target } => {
            r[8..12].copy_from_slice(&expr.to_le_bytes());
            r[12..16].copy_from_slice(&target.to_le_bytes());
        }
        Site::WhileEnd { expr, body } => {
            r[8..12].copy_from_slice(&expr.to_le_bytes());
            r[12..16].copy_from_slice(&body.to_le_bytes());
        }
        Site::ForInit { rec } | Site::Next { rec } => {
            r[8..12].copy_from_slice(&rec.to_le_bytes());
        }
        Site::Switch { expr, case_start, case_len, target } => {
            r[4..8].copy_from_slice(&case_start.to_le_bytes());
            r[8..12].copy_from_slice(&expr.to_le_bytes());
            r[12..16].copy_from_slice(&target.to_le_bytes());
            r[1] = 0;
            // case_len 存到 2..4 两字节旁（u32 太大时校验拒绝）。
            if case_len > u16::MAX as u32 {
                r[2] = 0xFF;
                r[3] = 0xFF;
            } else {
                r[2..4].copy_from_slice(&(case_len as u16).to_le_bytes());
            }
        }
        Site::WaitInput => {}
        Site::WaitTime { expr } => {
            r[8..12].copy_from_slice(&expr.to_le_bytes());
        }
        Site::Break { target } | Site::Continue { target } => {
            r[8..12].copy_from_slice(&target.to_le_bytes());
        }
        Site::Do | Site::Restart | Site::DataList | Site::EndList | Site::ResetData => {}
        Site::Loop { expr, body } => {
            r[8..12].copy_from_slice(&expr.to_le_bytes());
            r[12..16].copy_from_slice(&body.to_le_bytes());
        }
        Site::Goto { target } => {
            r[8..12].copy_from_slice(&target.to_le_bytes());
        }
        Site::Data { expr } | Site::DataForm { form: expr } => {
            r[8..12].copy_from_slice(&expr.to_le_bytes());
        }
        Site::StrData { dst } => {
            r[1] = dst.kind();
            r[8..12].copy_from_slice(&dst.index().to_le_bytes());
        }
        Site::ClearLine { lines } => {
            r[8..12].copy_from_slice(&lines.to_le_bytes());
        }
        Site::SetColor { back, single, r: cr, g, b } => {
            r[1] = (back as u8) | ((single as u8) << 1);
            r[4..8].copy_from_slice(&b.to_le_bytes());
            r[8..12].copy_from_slice(&cr.to_le_bytes());
            r[12..16].copy_from_slice(&g.to_le_bytes());
        }
        Site::ResetColor { back } => {
            r[1] = back as u8;
        }
        Site::Throw { form } => {
            r[8..12].copy_from_slice(&form.to_le_bytes());
        }
        Site::ThrowValue { expr } => {
            r[8..12].copy_from_slice(&expr.to_le_bytes());
        }
        Site::Assert { cond } => {
            r[8..12].copy_from_slice(&cond.to_le_bytes());
        }
        Site::Alignment { expr } | Site::Redraw { expr } => {
            r[8..12].copy_from_slice(&expr.to_le_bytes());
        }
        Site::LoadGlobal { dst } => {
            r[1] = dst.kind();
            r[8..12].copy_from_slice(&dst.index().to_le_bytes());
        }
        Site::SaveGlobal | Site::StopBgm | Site::StopSound => {}
        Site::SetTextBg { rgb, opacity } => {
            r[8..12].copy_from_slice(&rgb.to_le_bytes());
            r[12..16].copy_from_slice(&opacity.to_le_bytes());
        }
        Site::SetArray { rec } => {
            r[8..12].copy_from_slice(&rec.to_le_bytes());
        }
        Site::VarSet { rec } => {
            r[8..12].copy_from_slice(&rec.to_le_bytes());
        }
        Site::CVarSet { rec } => {
            r[8..12].copy_from_slice(&rec.to_le_bytes());
        }
        Site::PrintButton { text, word, align } => {
            r[1] = align;
            r[8..12].copy_from_slice(&text.to_le_bytes());
            r[12..16].copy_from_slice(&word.to_le_bytes());
        }
        Site::SetFont { expr } => {
            r[8..12].copy_from_slice(&expr.to_le_bytes());
        }
        Site::StrlenForm { expr, unicode } => {
            r[1] = u8::from(unicode);
            r[8..12].copy_from_slice(&expr.to_le_bytes());
        }
        Site::PrintData { dest, newline, wait, is_d, is_k } => {
            let mut flags = 0u8;
            if newline { flags |= 0x01; }
            if wait { flags |= 0x02; }
            if is_d { flags |= 0x04; }
            if is_k { flags |= 0x08; }
            if let Some(d) = dest {
                flags |= 0x10;
                r[2] = d.kind();
                r[8..12].copy_from_slice(&d.index().to_le_bytes());
            }
            r[1] = flags;
        }
        Site::Bit { dst, op, arg_no, expr } => {
            r[1] = dst.kind();
            r[2] = op;
            r[3] = arg_no;
            r[8..12].copy_from_slice(&dst.index().to_le_bytes());
            r[12..16].copy_from_slice(&expr.to_le_bytes());
        }
        Site::Split { rec } => {
            r[8..12].copy_from_slice(&rec.to_le_bytes());
        }
        Site::FontStyle { mode, expr } => {
            r[1] = mode;
            r[8..12].copy_from_slice(&expr.to_le_bytes());
        }
        Site::HtmlPrint { expr, option } => {
            r[1] = option;
            r[8..12].copy_from_slice(&expr.to_le_bytes());
        }
        Site::CustomDrawLine { expr } => {
            r[8..12].copy_from_slice(&expr.to_le_bytes());
        }
        Site::Input { kind, time, def } => {
            r[1] = kind;
            r[8..12].copy_from_slice(&time.to_le_bytes());
            r[12..16].copy_from_slice(&def.to_le_bytes());
        }
        Site::AddChara { expr } => {
            r[8..12].copy_from_slice(&expr.to_le_bytes());
        }
        Site::Begin { expr } => {
            r[8..12].copy_from_slice(&expr.to_le_bytes());
        }
        // 内存态站点（数组族 / W19Long）：site_from_rec 对这些 kind 显式返回 None，
        // 这里仅写 kind 字节（r[0] 已由 site.kind() 填入），不编码多字段；
        // ERIM 侧车序列化待组长接线（见 site_from_rec 的 臂）。
        Site::ArrayCopy { .. }
        | Site::ArrayShift(_)
        | Site::ArrayRemove(_)
        | Site::Swap(_)
        | Site::ArraySort(_)
        | Site::W19Long { .. }
        | Site::PrintImg { .. }
        | Site::W21L4(_) => {}
        // TWAIT：time=a(8..12)、form=c(12..16)；AWAIT：expr=a(8..12)。
        Site::TWait { time, form } => {
            r[8..12].copy_from_slice(&time.to_le_bytes());
            r[12..16].copy_from_slice(&form.to_le_bytes());
        }
        Site::Await { expr } => {
            r[8..12].copy_from_slice(&expr.to_le_bytes());
        }
        // SKIPDISP/NOSKIP/ENDNOSKIP 编码（site_to_rec 原无 W19 标记段，
        // 新 Site 变体必须在此补编码臂，否则穷尽 match 编译失败；仅追加本 lane 条目）。
        Site::SkipDisp { expr } => {
            r[8..12].copy_from_slice(&expr.to_le_bytes());
        }
        Site::NoSkip | Site::EndNoSkip => {}
        // PRINTPLAIN/REUSELASTLINE 编码 expr 于 r[8..12]；PRINTFORMS 另编码两标志位。
        Site::PrintPlain { expr } | Site::ReuseLastLine { expr } => {
            r[8..12].copy_from_slice(&expr.to_le_bytes());
        }
        Site::PrintForms { expr, newline, wait } => {
            r[8..12].copy_from_slice(&expr.to_le_bytes());
            r[12] = u8::from(newline);
            r[13] = u8::from(wait);
        }
        Site::SetColorByName { expr } => {
            r[8..12].copy_from_slice(&expr.to_le_bytes());
        }
        // [W20-L1] 存档/读档语句族站点编码（16 字节定长记录；SaveVar 用 w4 存 mes）。
        Site::SaveData { slot, text } => {
            r[8..12].copy_from_slice(&slot.to_le_bytes());
            r[12..16].copy_from_slice(&text.to_le_bytes());
        }
        Site::LoadData { slot } | Site::DelData { slot } => {
            r[8..12].copy_from_slice(&slot.to_le_bytes());
        }
        Site::SaveLoadGame { save } => {
            r[1] = u8::from(save);
        }
        Site::ResetGlobal => {}
        Site::SaveVar { name, mes, vars } => {
            r[8..12].copy_from_slice(&name.to_le_bytes());
            r[4..8].copy_from_slice(&mes.to_le_bytes());
            r[12..16].copy_from_slice(&vars.to_le_bytes());
        }
        Site::SaveVarList { .. } => {
            // 内存态多字段站点：encode 入口已 fail-closed，不会写到此半截记录。
        }
        Site::LoadVar { name } => {
            r[8..12].copy_from_slice(&name.to_le_bytes());
        }
    }
    r
}

fn site_from_rec(b: &[u8]) -> Option<Site> {
    let kind = b[0];
    let dst_kind = b[1];
    let op = b[2];
    let w4 = u32::from_le_bytes([b[4], b[5], b[6], b[7]]);
    let a = u32::from_le_bytes([b[8], b[9], b[10], b[11]]);
    let c = u32::from_le_bytes([b[12], b[13], b[14], b[15]]);
    let dst_from = || VarRef::from_parts(dst_kind, a);
    Some(match kind {
        SITE_NONE => Site::None,
        SITE_ASSIGN => Site::Assign {
            dst: dst_from()?,
            expr: c,
        },
        SITE_COMPOUND => Site::Compound {
            op,
            dst: dst_from()?,
            expr: c,
        },
        SITE_JUMP => Site::Jump { target: a },
        SITE_JUMP_IF_FALSE => Site::JumpIfFalse { expr: a, target: c },
        SITE_CALL => Site::Call {
            callee: a,
            arg_start: (w4 & 0xFFFF) as u16,
            arg_len: (w4 >> 16) as u16,
            dst: c,
        },
        SITE_CALLFORM => Site::CallForm {
            form: a,
            arg_start: (w4 & 0xFFFF) as u16,
            arg_len: (w4 >> 16) as u16,
            dst: c,
        },
        SITE_CALL_TYPED => Site::CallTyped {
            callee: a,
            spec_start: w4,
            spec_len: u16::from_le_bytes([b[1], b[2]]),
            dst: c,
            ret_str: b[3] != 0,
        },
        SITE_CALL_BY_NAME => Site::CallByName {
            name: a,
            spec_start: w4,
            spec_len: u16::from_le_bytes([b[2], b[3]]),
            dst: c,
            ret_str: (dst_kind & 1) != 0,
            is_try: (dst_kind & 2) != 0,
            is_callf: (dst_kind & 4) != 0,
            is_jump: (dst_kind & 8) != 0,
        },
        SITE_RETURN => Site::Return { expr: a },
        SITE_PRINT => Site::Print {
            form: a,
            newline: dst_kind & 1 != 0,
            wait: dst_kind & 2 != 0,
        },
        SITE_PRINTV => Site::PrintValue {
            expr: a,
            newline: dst_kind & 1 != 0,
            wait: dst_kind & 2 != 0,
        },
        SITE_PRINT_DEFAULT_FORE => Site::PrintDefaultFore {
            form: a,
            newline: dst_kind & 1 != 0,
            wait: dst_kind & 2 != 0,
        },
        SITE_PRINTV_DEFAULT_FORE => Site::PrintValueDefaultFore {
            expr: a,
            newline: dst_kind & 1 != 0,
            wait: dst_kind & 2 != 0,
        },
        SITE_PRINTFORM => Site::PrintForm {
            form: a,
            newline: dst_kind & 1 != 0,
            wait: dst_kind & 2 != 0,
        },
        SITE_DEBUG_PRINT => Site::DebugPrint {
            form: a,
            newline: dst_kind != 0,
        },
        SITE_DEBUG_PRINTV => Site::DebugPrintValue {
            expr: a,
            newline: dst_kind != 0,
        },
        SITE_BRANCH => Site::Branch { expr: a, target: c },
        SITE_WHILE => Site::WhileCheck { expr: a, target: c },
        SITE_WEND => Site::WhileEnd { expr: a, body: c },
        SITE_FOR => Site::ForInit { rec: a },
        SITE_NEXT => Site::Next { rec: a },
        SITE_SWITCH => Site::Switch {
            expr: a,
            case_start: w4,
            case_len: u16::from_le_bytes([b[2], b[3]]) as u32,
            target: c,
        },
        SITE_WAIT_INPUT => Site::WaitInput,
        SITE_WAIT_TIME => Site::WaitTime { expr: a },
        SITE_BREAK => Site::Break { target: a },
        SITE_CONTINUE => Site::Continue { target: a },
        SITE_DO => Site::Do,
        SITE_LOOP => Site::Loop { expr: a, body: c },
        SITE_RESTART => Site::Restart,
        SITE_GOTO => Site::Goto { target: a },
        SITE_DATA => Site::Data { expr: a },
        SITE_DATAFORM => Site::DataForm { form: a },
        SITE_DATALIST => Site::DataList,
        SITE_ENDLIST => Site::EndList,
        SITE_STRDATA => Site::StrData { dst: dst_from()? },
        SITE_RESETDATA => Site::ResetData,
        SITE_CLEARLINE => Site::ClearLine { lines: a },
        SITE_SET_COLOR => Site::SetColor {
            back: (dst_kind & 1) != 0,
            single: (dst_kind & 2) != 0,
            r: a,
            g: c,
            b: w4,
        },
        SITE_RESET_COLOR => Site::ResetColor { back: (dst_kind & 1) != 0 },
        SITE_THROW => Site::Throw { form: a },
        SITE_THROWV => Site::ThrowValue { expr: a },
        SITE_ASSERT => Site::Assert { cond: a },
        SITE_ALIGNMENT => Site::Alignment { expr: a },
        SITE_REDRAW => Site::Redraw { expr: a },
        SITE_LOAD_GLOBAL => Site::LoadGlobal { dst: dst_from()? },
        SITE_SAVE_GLOBAL => Site::SaveGlobal,
        SITE_STOP_BGM => Site::StopBgm,
        SITE_STOP_SOUND => Site::StopSound,
        SITE_SET_TEXT_BG => Site::SetTextBg { rgb: a, opacity: c },
        SITE_SET_ARRAY => Site::SetArray { rec: a },
        SITE_VARSET => Site::VarSet { rec: a },
        SITE_BIT => Site::Bit {
            dst: dst_from()?,
            op,
            arg_no: b[3],
            expr: c,
        },
        SITE_SPLIT => Site::Split { rec: a },
        SITE_FONT_STYLE => Site::FontStyle { mode: dst_kind, expr: a },
        SITE_HTML_PRINT => Site::HtmlPrint { expr: a, option: dst_kind },
        SITE_CUSTOM_DRAWLINE => Site::CustomDrawLine { expr: a },
        SITE_INPUT => Site::Input { kind: dst_kind, time: a, def: c },
        SITE_ADD_CHARA => Site::AddChara { expr: a },
        SITE_BEGIN => Site::Begin { expr: a },
        SITE_CVAR_SET => Site::CVarSet { rec: a },
        SITE_PRINT_BUTTON => Site::PrintButton { text: a, word: c, align: dst_kind },
        SITE_SET_FONT => Site::SetFont { expr: a },
        SITE_STRLEN_FORM => Site::StrlenForm { expr: a, unicode: dst_kind != 0 },
        SITE_PRINT_DATA => Site::PrintData {
            dest: if dst_kind & 0x10 != 0 {
                Some(VarRef::from_parts(b[2], a)?)
            } else {
                None
            },
            newline: dst_kind & 0x01 != 0,
            wait: dst_kind & 0x02 != 0,
            is_d: dst_kind & 0x04 != 0,
            is_k: dst_kind & 0x08 != 0,
        },
        // ===== W19 site_from_rec 解码预留段（只在本 lane 标记行下方追加本 lane 的解码臂）=====
        SITE_SKIP_DISP => Site::SkipDisp { expr: a },
        SITE_NO_SKIP => Site::NoSkip,
        SITE_END_NO_SKIP => Site::EndNoSkip,
        SITE_PRINT_PLAIN => Site::PrintPlain { expr: a },
        SITE_REUSE_LAST_LINE => Site::ReuseLastLine { expr: a },
        SITE_PRINT_FORMS => Site::PrintForms { expr: a, newline: b[12] != 0, wait: b[13] != 0 },
        SITE_SET_COLOR_BY_NAME => Site::SetColorByName { expr: a },
        //
        SITE_TWAIT => Site::TWait { time: a, form: c },
        SITE_AWAIT => Site::Await { expr: a },
        //
        SITE_CALL_TYPED_TRY => Site::CallTypedTry {
            callee: a,
            spec_start: w4,
            spec_len: u16::from_le_bytes([b[1], b[2]]),
            dst: c,
            ret_str: b[3] & 1 != 0,
            is_try: b[3] & 2 != 0,
        },
        //
        //
        // W19-L4 站点（数组族 / W19Long）由 runtime 适配器经 ProgramBuilder 内存构造，
        // 不走 16 字节 ERIM 定长记录；其多字段（len/is_str/多个 ExprIdx）无法塞进
        // 现有 16 字节布局。二进制序列化若后续需要，应加侧车记录（同 SetArrayRec），
        // 届时在此补解码臂。当前显式返回 None，避免半解码伪装成功。
        SITE_ARRAY_COPY
        | SITE_ARRAY_SHIFT
        | SITE_ARRAY_REMOVE
        | SITE_SWAP
        | SITE_ARRAY_SORT
        | SITE_W19_LONG
        | SITE_W21_L4 => return None,
        //
        //
        //
        // ===== W19 site_from_rec 解码预留段 end =====
        // ===== W20 site_from_rec 解码预留段（只在本 lane 标记行下方追加本 lane 的解码臂） =====
        // [W20-L1]
        SITE_SAVE_DATA => Site::SaveData { slot: a, text: c },
        SITE_LOAD_DATA => Site::LoadData { slot: a },
        SITE_SAVE_LOAD_GAME => Site::SaveLoadGame { save: dst_kind != 0 },
        SITE_RESET_GLOBAL => Site::ResetGlobal,
        SITE_SAVE_VAR => Site::SaveVar { name: a, mes: w4, vars: c },
        SITE_LOAD_VAR => Site::LoadVar { name: a },
        SITE_DEL_DATA => Site::DelData { slot: a },
        //
        //
        // [W20-L2]
        //
        //
        // [W20-L3]
        //
        //
        // [W20-L5]
        //
        //
        // ===== W20 site_from_rec 解码预留段（只在本 lane 标记行下方追加本 lane 的解码臂） end =====
        // ===== site_from_rec 解码预留段（只在本 lane 标记行下方追加本 lane 的解码臂） =====
        // [W21-L4]
        //
        //
        // [W21-L5]
        //
        //
        // ===== W21 site_from_rec 解码预留段（只在本 lane 标记行下方追加本 lane 的解码臂） end =====


        _ => return None,
    })
}

#[cfg(test)]
mod source_regression_tests {
    use super::*;
    use crate::vm::RefTarget;

    fn meta(name: &str, entry: u32, end: u32) -> FuncMeta {
        FuncMeta {
            name: name.to_string(), entry, end,
            local_int: 0, local_str: 0, arg_int: 0, arg_str: 0,
            int_required: 0, str_required: 0, int_defaults: Vec::new(), str_defaults: Vec::new(),
        }
    }

    fn one_return_builder() -> ProgramBuilder {
        let mut b = ProgramBuilder::new();
        b.globals(1, 0);
        b.add_stmt(OP_RETURN, Site::Return { expr: NO_EXPR });
        let end = b.stmt_count();
        b.add_func(meta("MAIN", 0, end));
        b
    }

    #[test]
    fn encode_rejects_memory_only_sites_instead_of_dropping_fields() {
        let mut b = one_return_builder();
        b.add_stmt(OP_W19_LONG, Site::W19Long { kind: 15, a: NO_EXPR, b: NO_EXPR, c: NO_EXPR });
        let err = b.encode().unwrap_err();
        assert!(err.contains("memory-only site W19Long"), "{err}");
    }

    #[test]
    fn wide_func_meta_survives_finish_and_erim_roundtrip_without_truncation() {
        // 真实最新蛇版 @Qol_MC_CHILD_LIST 的局部 int 槽数；旧 ERIM v1 打包槽只容纳 u16。
        let mut b = one_return_builder();
        if let Some(f) = b.funcs.first_mut() {
            f.local_int = 93_121;
            f.local_str = 70_000;
        }
        let bytes = b.encode().expect("ERIM v2 carries wide counts");
        let _image = b.finish().expect("wide local counts are valid runtime metadata");
        assert_eq!(u16::from_le_bytes([bytes[4], bytes[5]]), IMAGE_VERSION_WIDE);
        let back = ProgramBuilder::decode(&bytes).expect("v2 decode");
        let got = &back.funcs[0];
        assert_eq!(got.local_int, 93_121);
        assert_eq!(got.local_str, 70_000);
        // 旧 v1 路径仍是原始字节格式：小函数保持 IMAGE_VERSION，且打包半字必须拆开。
        let mut legacy_b = one_return_builder();
        {
            let f = legacy_b.funcs.first_mut().unwrap();
            f.local_int = 3;
            f.local_str = 7;
        }
        let legacy = legacy_b.encode().unwrap();
        assert_eq!(u16::from_le_bytes([legacy[4], legacy[5]]), IMAGE_VERSION);
        let legacy_back = ProgramBuilder::decode(&legacy).expect("v1 decode");
        let legacy_main = &legacy_back.funcs[0];
        assert_eq!(legacy_main.local_int, 3, "v1 high half must decode as local_int");
        assert_eq!(legacy_main.local_str, 7, "v1 low half must decode as local_str");
    }

    #[test]
    fn erim_v2_rejects_bad_wide_tag_and_v1_reserved_garbage() {
        let mut b = one_return_builder();
        if let Some(f) = b.funcs.first_mut() {
            f.local_int = 93_121;
        }
        let bytes = b.encode().unwrap();
        let mut bad_tag = bytes.clone();
        // v2 的 h[0] 位于首个函数头；通过合法编码再改坏标记验证解码 fail-closed。
        let pos = bytes.windows(4).position(|w| w == WIDE_FUNC_TAG.to_le_bytes()).expect("wide tag");
        bad_tag[pos..pos + 4].copy_from_slice(&0u32.to_le_bytes());
        assert_eq!(ProgramBuilder::decode(&bad_tag).unwrap_err(), err("bad wide function header"));
        let mut bad_v1 = one_return_builder().encode().unwrap();
        let p = bad_v1.windows(4).position(|w| w == WIDE_FUNC_TAG.to_le_bytes());
        assert!(p.is_none());
        // v1 的 MAIN 函数头 h[0] 为 0；将其改为非零必须被拒。
        let main_name = "MAIN".encode_utf16().flat_map(|u| u.to_le_bytes()).collect::<Vec<u8>>();
        let name_pos = bad_v1.windows(main_name.len()).position(|w| w == main_name.as_slice()).unwrap();
        let h0 = name_pos - 44;
        bad_v1[h0..h0 + 4].copy_from_slice(&1u32.to_le_bytes());
        assert_eq!(ProgramBuilder::decode(&bad_v1).unwrap_err(), err("bad reserved field in function header"));
    }

    #[test]
    fn finish_rejects_w21l4_over_sixteen_args_and_bad_jump_target() {
        let mut b = one_return_builder();
        let start = b.push_w21l4_args(&[NO_EXPR; W21L4_ARGS_MAX + 1]);
        b.add_stmt(OP_W21_L4, Site::W21L4(Box::new(W21L4Site {
            kind: 1, a: NO_EXPR, b: NO_EXPR, c: NO_EXPR, d: 0,
            dst: VarRef::GlobalInt(0), num_dst: u32::MAX,
            args_start: start, arg_count: (W21L4_ARGS_MAX + 1) as u8,
        })));
        let err = b.finish().unwrap_err();
        assert!(err.contains("arg_count 17 exceeds 16"), "{err}");

        let mut b = one_return_builder();
        b.add_stmt(OP_JUMP, Site::Jump { target: 99 });
        let err = b.finish().unwrap_err();
        assert!(err.contains("jump target out of range"), "{err}");
    }

    #[test]
    fn checkpoint_rollback_restores_scalars_maps_and_side_tables() {
        let mut img = one_return_builder().finish().unwrap();
        let before = img.clone();
        let cp = img.checkpoint();
        img.globals(9, 9);
        img.globals_real(4);
        img.set_block_blocks(7);
        img.push_global_int_init(0, 42);
        img.push_global_real_init(0, 2.5);
        img.push_w21l4_args(&[NO_EXPR]);
        img.push_w21l4_num_dst(Some(VarRef::GlobalInt(0)));
        img.add_stmt(OP_NOP, Site::None);
        img.add_func(meta("EXTRA", 1, 2));
        img.set_func_params(0, vec![ParamSlot {
            target: ParamTarget::ArgInt(0), is_str: false, is_ref: false, ref_scalar: false,
        }]);
        img.set_func_param_defaults(0, vec![Some(ParamDefault::Int(9))]);
        img.set_func_local_float(0, 3);
        img.set_named_vars(NamedVarTable::new(1, 2, 3));
        img.set_wait_spec(0, crate::wait::WaitSpec::AnyKey);
        img.add_data_section(0, vec![Vec::new()]);
        img.private_int_init = vec![vec![(0, 7)]];
        img.private_str_init = vec![vec![(0, "mutable".into())]];
        img.private_const_locals = vec![vec![(0, 1, false)]];
        img.global_const.push((0, 1, false));
        img.push_set_array_val(NO_EXPR);
        img.set_array_recs.push(SetArrayRec {
            dst: VarRef::GlobalInt(0), room: 1, val_start: 0, val_len: 1,
        });
        img.add_split_rec(SplitRec {
            target: NO_EXPR, split: NO_EXPR, num_kind: 0xFF, num_index: 0,
            dst_kind: VarRef::GlobalStr(0).kind(), dst_index: 0, cap: 1,
        });
        img.for_recs.push(ForRec {
            var: None, start: NO_EXPR, end: NO_EXPR, step: NO_EXPR, body: 0, next_pc: 0,
        });
        img.switch_cases.push(SwitchCase { kind: 0, a: 0, b: 0, target: 0 });
        img.add_call_arg_spec(CallArgSpec { expr: NO_EXPR, present: true });
        img.add_varset_rec(VarSetRec {
            dst: VarRef::GlobalInt(0), len: 1, rank: 1, is_str: false,
            term: NO_EXPR, start: NO_EXPR, end: NO_EXPR, name_sid: 0,
        });
        img.set_stmt_erbc_pc(0, 456);
        img.set_stmt_source_line(0, 99);

        img.rollback(&cp);
        assert_eq!(img, before, "rollback must restore every mutable table");
    }

    #[test]
    fn image_tables_are_the_single_authority_for_builder_image_clone_and_append_delegates() {
        let mut b = one_return_builder();
        let valid_expr = b.int_const(0);
        let valid_sid = b.push_string("GVAR");
        b.globals(3, 2);
        b.globals_real(1);
        b.set_block_blocks(4);
        b.set_private_init(0, vec![(0, 7)], vec![(0, "s".into())], vec![(0, 1, false)]);
        b.global_const.push((0, 1, false));
        b.set_stmt_erbc_pc(0, 123);
        b.set_stmt_source_line(0, 45);
        b.set_wait_spec(0, crate::wait::WaitSpec::AnyKey);
        b.add_data_section(0, vec![Vec::new()]);
        let mut named = NamedVarTable::new(1, 1, 1);
        named.insert_global("VISIBLE", NamedVarLookup::Missing);
        b.set_named_vars(named);
        assert_eq!(b.add_call_arg_spec(CallArgSpec { expr: valid_expr, present: true }), 0);
        assert_eq!(b.push_w21l4_args(&[NO_EXPR]), 0);
        assert_eq!(b.push_w21l4_num_dst(Some(VarRef::GlobalInt(0))), 0);
        assert_eq!(b.push_set_array_val(valid_expr), 0);
        assert_eq!(b.add_set_array_rec(SetArrayRec {
            dst: VarRef::GlobalInt(0), room: 1, val_start: 0, val_len: 1,
        }), 0);
        assert_eq!(b.add_varset_rec(VarSetRec {
            dst: VarRef::GlobalInt(0), len: 1, rank: 1, is_str: false,
            term: valid_expr, start: valid_expr, end: valid_expr, name_sid: valid_sid,
        }), 0);
        assert_eq!(b.add_split_rec(SplitRec {
            target: valid_expr, split: valid_expr, num_kind: 0xFF, num_index: 0,
            dst_kind: VarRef::GlobalStr(0).kind(), dst_index: 0, cap: 1,
        }), 0);

        // finish resizes only three statement-parallel arrays to ops.len(); all remaining
        // shared fields must be byte-for-byte the very same builder ImageTables snapshot.
        let mut expected = b.tables.clone();
        expected.wait_specs.resize(expected.ops.len(), None);
        expected.stmt_pcs.resize(expected.ops.len(), NO_ERBC_PC);
        expected.stmt_source_lines.resize(expected.ops.len(), None);
        let img = b.finish().expect("fully populated shared tables validate");
        assert_eq!(img.tables, expected, "FlatImage stores the complete ImageTables as sole authority");

        let mut cloned = img.clone();
        assert_eq!(cloned.tables, img.tables, "clone carries the same complete table snapshot");
        cloned.push_w21l4_args(&[NO_EXPR, NO_EXPR]);
        cloned.push_w21l4_num_dst(None);
        cloned.push_set_array_val(NO_EXPR);
        cloned.add_split_rec(SplitRec {
            target: NO_EXPR, split: NO_EXPR, num_kind: 0, num_index: 0,
            dst_kind: VarRef::GlobalInt(0).kind(), dst_index: 0, cap: 1,
        });
        assert_ne!(cloned.tables, img.tables, "clone mutations never alias the original image table");
        assert_eq!(img.wait_specs, vec![Some(crate::wait::WaitSpec::AnyKey)]);
        assert_eq!(img.stmt_pcs, vec![123]);
        assert_eq!(img.stmt_source_lines, vec![Some(45)]);
        assert_eq!(img.data_sections.len(), 1);
        assert_eq!(img.call_arg_specs.len(), 1);
        assert_eq!(img.split_recs.len(), 1);
    }

    #[test]
    fn form_piece_enum_wire_mapping_roundtrips_and_rejects_noncanonical_bytes() {
        let placeholder = FormPiece::Placeholder;
        assert!(placeholder.is_placeholder());
        assert_eq!(placeholder.text_span(), None);
        assert_eq!(placeholder.encode_wire().unwrap(), [0xFF, 0xFF, 0xFF, 0xFF, 0, 0, 0, 0]);
        assert_eq!(FormPiece::decode_wire(&[0xFF, 0xFF, 0xFF, 0xFF, 0, 0, 0, 0]).unwrap(), placeholder);

        for (start, len) in [(0, 1), (3, 2), (7, u32::MAX - 1)] {
            let text = FormPiece::Text { unit_start: start, unit_len: len };
            assert!(!text.is_placeholder());
            assert_eq!(text.text_span(), Some((start, len)));
            let wire = text.encode_wire().unwrap();
            assert_eq!(u32::from_le_bytes(wire[..4].try_into().unwrap()), start);
            assert_eq!(u32::from_le_bytes(wire[4..].try_into().unwrap()), len);
            assert_eq!(FormPiece::decode_wire(&wire).unwrap(), text);
            assert_eq!(FormPiece::text(start, len), text);
        }
        assert_eq!(FormPiece::placeholder(), FormPiece::Placeholder);

        for (wire, fragment) in [
            ([0, 0, 0, 0, 0, 0, 0, 0], "text unit_len must be non-zero"),
            ([7, 0, 0, 0, 0, 0, 0, 0], "text unit_len must be non-zero"),
            ([0xFF, 0xFF, 0xFF, 0xFF, 1, 0, 0, 0], "placeholder start requires zero unit_len"),
        ] {
            let err = FormPiece::decode_wire(&wire).unwrap_err();
            assert!(err.contains(fragment), "{err}");
        }
        for bad in [
            FormPiece::Text { unit_start: 0, unit_len: 0 },
            FormPiece::Text { unit_start: u32::MAX, unit_len: 0 },
            FormPiece::Text { unit_start: u32::MAX, unit_len: 1 },
        ] {
            let err = bad.encode_wire().unwrap_err();
            assert!(err.contains("invalid form piece"), "{err}");
        }
    }

    #[test]
    fn form_piece_variants_preserve_utf16_boundaries_and_erim_roundtrip() {
        let mut b = one_return_builder();
        let seven = b.int_const(7);
        let empty = b.literal_form("");
        let plain = b.literal_form("AB");
        let mixed = b.template_form("😀{}終", &[seven]);
        let only_placeholder = b.template_form("{}", &[seven]);
        let leading_placeholder = b.template_form("{}tail", &[seven]);
        let trailing_placeholder = b.template_form("head{}", &[seven]);
        let forms = b.forms.clone();
        let pieces = b.pieces.clone();
        let span = |form: FormIdx| {
            let f = forms[form as usize];
            let start = f.piece_start as usize;
            &pieces[start..start + f.piece_len as usize]
        };
        assert_eq!(span(empty), &[]);
        assert_eq!(span(plain), &[FormPiece::Text { unit_start: 0, unit_len: 2 }]);
        // 😀 占两个 UTF-16 代码元：文本起点/长度按单元，而非 Unicode 标量数。
        assert_eq!(span(mixed), &[
            FormPiece::Text { unit_start: 0, unit_len: 2 },
            FormPiece::Placeholder,
            FormPiece::Text { unit_start: 4, unit_len: 1 },
        ]);
        assert_eq!(span(only_placeholder), &[FormPiece::Placeholder]);
        assert_eq!(span(leading_placeholder), &[
            FormPiece::Placeholder,
            FormPiece::Text { unit_start: 2, unit_len: 4 },
        ]);
        assert_eq!(span(trailing_placeholder), &[
            FormPiece::Text { unit_start: 0, unit_len: 4 },
            FormPiece::Placeholder,
        ]);
        assert!(pieces.iter().all(|p| !matches!(p, FormPiece::Text { unit_len: 0, .. })));

        let bytes = b.encode().expect("valid enum pieces encode");
        let decoded = ProgramBuilder::decode(&bytes).expect("ERIM roundtrip decodes to enum");
        assert_eq!(decoded.forms, forms);
        assert_eq!(decoded.pieces, pieces);
        assert_eq!(decoded.expr_pool, b.expr_pool);

        // 定位真实 ERIM piece 段，注入非规范零长 Text 与保留起点。
        let stmt_count = u32::from_le_bytes(bytes[8..12].try_into().unwrap()) as usize;
        let expr_count = u32::from_le_bytes(bytes[12..16].try_into().unwrap()) as usize;
        let const_count = u32::from_le_bytes(bytes[16..20].try_into().unwrap()) as usize;
        let str_id_count = u32::from_le_bytes(bytes[20..24].try_into().unwrap()) as usize;
        let form_count = u32::from_le_bytes(bytes[24..28].try_into().unwrap()) as usize;
        let piece_off = HEADER_BYTES
            + stmt_count
            + stmt_count * SITE_REC_BYTES
            + expr_count * EXPR_REC_BYTES
            + const_count * 8
            + str_id_count * 4
            + form_count * 12;
        let mut zero_len = bytes.clone();
        zero_len[piece_off..piece_off + 8].copy_from_slice(&[0; 8]);
        let err = ProgramBuilder::decode(&zero_len).unwrap_err();
        assert!(err.contains("text unit_len must be non-zero"), "{err}");
        let mut reserved = bytes.clone();
        reserved[piece_off..piece_off + 8].copy_from_slice(&[0xFF, 0xFF, 0xFF, 0xFF, 1, 0, 0, 0]);
        let err = ProgramBuilder::decode(&reserved).unwrap_err();
        assert!(err.contains("placeholder start requires zero unit_len"), "{err}");
    }

    #[test]
    fn text_piece_zero_length_and_reserved_start_rejected_by_encode_and_finish() {
        for bad in [
            FormPiece::Text { unit_start: 0, unit_len: 0 },
            FormPiece::Text { unit_start: u32::MAX, unit_len: 1 },
        ] {
            let mut b = one_return_builder();
            let fid = b.literal_form("AB");
            let piece_idx = b.forms[fid as usize].piece_start as usize;
            b.pieces[piece_idx] = bad;
            let enc_err = b.encode().unwrap_err();
            assert!(enc_err.contains("invalid form piece"), "{enc_err}");
            let finish_err = b.finish().unwrap_err();
            assert!(finish_err.contains("invalid form piece"), "{finish_err}");
        }
    }

    #[test]
    fn keyword_var_decls_is_sorted_and_first_private_wins() {
        let mut table = NamedVarTable::new(0, 0, 0);
        let nv = |base| NamedVar { kind: VAR_GLOBAL_INT, base, len: 1, rank: 1, dims: [1, 0, 0], is_str: false };
        table.insert_private(0, "ZED", NamedVarLookup::Found(nv(0)));
        table.insert_private(0, "ALPHA", NamedVarLookup::Found(nv(1)));
        table.insert_private(1, "BETA", NamedVarLookup::Found(nv(2)));
        table.insert_private(1, "ALPHA", NamedVarLookup::Found(nv(3)));
        table.insert_global("GAMMA", NamedVarLookup::Found(nv(4)));
        let names: Vec<String> = table.keyword_var_decls().into_iter().map(|m| m.name).collect();
        assert_eq!(names, vec!["ALPHA", "ZED", "BETA", "GAMMA"]);
        assert_eq!(table.keyword_var_decls()[0].dims, [1, 0, 0]);
    }

    #[test]
    fn try_var_expr_reports_runtime_ref_element_without_panic() {
        let mut img = one_return_builder().finish().unwrap();
        let err = img.try_var_expr(VarRef::RefElem { target: RefTarget::LocalInt(0), off: 0 }).unwrap_err();
        assert!(err.contains("RefElem"));
        let ref_elem = VarRef::RefElem { target: RefTarget::SysStr { def: 7, base: 0 }, off: 2 };
        assert_eq!(ref_elem.kind(), VAR_SYS_STR, "RefElem kind must preserve target class");
        assert_eq!(ref_elem.index(), 2);
        assert_eq!(img.var_expr(ref_elem), NO_EXPR, "legacy API fails closed instead of panicking");

        let mut b = one_return_builder();
        assert!(b.try_var_expr(VarRef::RefElem { target: RefTarget::LocalInt(0), off: 0 }).is_err());
        assert_eq!(b.var_expr(ref_elem), NO_EXPR);
    }

    #[test]
    fn unicode_function_name_lookup_exact_first_then_upper_fallback() {
        let mut b = one_return_builder();
        // 声明名本身是全大写形态；混合/小写查询走 upper fallback，精确命中仍优先。
        b.add_func(meta("MAP紹介_0", 0, 1));
        let img = b.finish().unwrap();
        let id = FlatStmtSource::resolve_function(&img, "MAP紹介_0").expect("exact uppercase");
        assert_eq!(FlatStmtSource::resolve_function(&img, "Map紹介_0"), Some(id));
        assert_eq!(FlatStmtSource::resolve_function(&img, "map紹介_0"), Some(id));
    }

    #[test]
    fn builder_rejects_only_exact_duplicate_function_names() {
        let mut b = one_return_builder();
        b.add_func(meta("Map紹介_0", 0, 1));
        b.add_func(meta("MAP紹介_0", 0, 1));
        let img = b.finish().expect("case-distinct raw names are legal");
        assert_eq!(FlatStmtSource::resolve_function(&img, "Map紹介_0"), Some(1));
        assert_eq!(FlatStmtSource::resolve_function(&img, "MAP紹介_0"), Some(2));
        assert_eq!(FlatStmtSource::resolve_function(&img, "map紹介_0"), Some(2));

        let dup = one_return_builder();
        assert!(dup.finish().is_ok(), "fixture starts with unique MAIN");
        let mut dup = one_return_builder();
        dup.add_func(meta("MAIN", 0, 1));
        assert!(dup.finish().unwrap_err().contains("duplicate function name"));
    }

    fn builder_table_lengths(b: &ProgramBuilder) -> Vec<usize> {
        vec![
            b.funcs.len(), b.ops.len(), b.sites.len(), b.exprs.len(), b.expr_consts.len(),
            b.expr_str_ids.len(), b.forms.len(), b.pieces.len(), b.expr_pool.len(), b.strings.len(),
            b.call_exprs.len(), b.call_args.len(), b.global_int_init.len(), b.global_str_init.len(),
            b.global_real_init.len(), b.global_static_int_reset_slots.len(),
            b.global_static_int_reset_defaults.len(), b.global_static_str_reset_slots.len(),
            b.global_static_str_reset_defaults.len(), b.savevar_names.len(), b.func_params.len(),
            b.func_param_defaults.len(), b.func_local_int_init.len(), b.func_local_str_init.len(),
            b.func_local_float.len(), b.stmt_pcs.len(), b.private_int_init.len(),
            b.private_str_init.len(), b.private_const_locals.len(), b.global_const.len(),
            b.split_recs.len(), b.set_array_recs.len(), b.set_array_vals.len(), b.for_recs.len(),
            b.switch_cases.len(), b.call_arg_specs.len(), b.wait_specs.len(),
            b.form_expr_pieces.len(), b.dyn_vars.len(), b.dyn_var_args.len(), b.dyn_var_dims.len(),
            b.varset_recs.len(), b.stmt_source_lines.len(), b.w21l4_args.len(),
            b.w21l4_num_dst.len(),
        ]
    }

    #[test]
    fn builder_checkpoint_rollback_restores_all_tables_and_reuses_indices() {
        let mut b = one_return_builder();
        let baseline = b.clone().finish().expect("baseline valid");
        let before_lengths = builder_table_lengths(&b);
        let base_ops = b.ops.len();
        let base_exprs = b.exprs.len();
        let mark = b.checkpoint();

        // Trial eager-lowering residue across append-only pools and side tables.
        let i = b.int_const(123);
        let s = b.str_const("ghost");
        let call = b.add_func_call("GHOST", &[i, s]);
        let _ = b.float_const(3.5);
        let _ = b.ternary(i, s, call);
        let _ = b.keyword_index("GHOST", 0, i);
        let _ = b.add_sys_ref("ITEM", &[i]);
        let _ = b.add_form_expr(&[FormExprPiece {
            kind: 0, align_left: false, expr: i, width: NO_EXPR, truthy: NO_EXPR, falsy: NO_EXPR,
        }]);
        let _ = b.template_form("ghost{}", &[i]);
        let _ = b.literal_form("ghost-literal");
        let _ = b.add_dyn_var_ref(VAR_GLOBAL_INT, 0, &[2, 3], &[i, s]);
        let _ = b.push_set_array_val(i);
        let _ = b.add_set_array_rec(SetArrayRec {
            dst: VarRef::GlobalInt(0), room: 1, val_start: 0, val_len: 1,
        });
        let _ = b.add_varset_rec(VarSetRec {
            dst: VarRef::GlobalInt(0), len: 1, rank: 1, is_str: false,
            term: i, start: i, end: i, name_sid: 0,
        });
        let _ = b.add_split_rec(SplitRec {
            target: s, split: s, num_kind: 0xFF, num_index: 0,
            dst_kind: VarRef::GlobalStr(0).kind(), dst_index: 0, cap: 1,
        });
        let _ = b.add_call_arg_spec(CallArgSpec { expr: i, present: true });
        let rec = b.add_for_rec(Some(VarRef::GlobalInt(0)), i, s, i);
        b.set_for_bounds(rec, 0, 0).unwrap();
        let _ = b.add_switch_case(0, 1, 2, 0);
        let pc = b.add_stmt(OP_NOP, Site::None);
        b.patch_site(pc, Site::None).unwrap();
        b.set_stmt_erbc_pc(pc, 999);
        b.set_stmt_source_line(pc, 88);
        b.set_wait_spec(pc, crate::wait::WaitSpec::AnyKey);
        b.add_data_section(pc, Vec::new());
        b.push_w21l4_args(&[i, s]);
        b.push_w21l4_num_dst(Some(VarRef::GlobalInt(0)));
        b.push_savevar_name("GHOST_VAR".into());
        b.push_global_int_init(0, 55);
        b.push_global_str_init(0, "ghost-init".into());
        b.push_global_real_init(0, 2.5);
        b.push_func_local_int_init(0, 0, 9);
        b.push_func_local_str_init(0, 0, 0);
        b.add_func(meta("GHOST", 0, 0));
        b.set_func_local_float(1, 4);
        b.set_func_params(1, vec![ParamSlot {
            target: ParamTarget::ArgInt(0), is_str: false, is_ref: false, ref_scalar: false,
        }]);
        b.set_func_param_defaults(1, vec![Some(ParamDefault::Int(7))]);
        b.set_global_static_reset_layout(
            vec![(0, 1)], vec![(0, 2)], vec![(0, 3)], vec![(0, "reset".into())],
        );
        b.set_global_const(vec![(0, 1, false)]);
        b.set_private_init(1, vec![(0, 5)], vec![(0, "p".into())], vec![(0, 1, false)]);
        let mut trial_named = NamedVarTable::new(0, 0, 0);
        trial_named.insert_global("GHOST", NamedVarLookup::Missing);
        b.set_named_vars(trial_named);
        b.set_block_blocks(77);
        b.globals(9, 9);
        b.globals_real(9);
        assert!(b.ops.len() > base_ops && b.exprs.len() > base_exprs);
        assert!(!b.undo.is_empty(), "overwrites during mark are journaled");

        b.rollback_to(mark);
        assert_eq!(b.mark_depth, 0);
        assert!(b.undo.is_empty());
        assert_eq!(builder_table_lengths(&b), before_lengths, "all 45 append tables return to mark lengths");
        assert_eq!(b.globals_int, 1);
        assert_eq!(b.globals_str, 0);
        assert_eq!(b.globals_real, 0);
        assert_eq!(b.block_blocks, 0);
        assert!(b.global_const.is_empty());
        assert!(b.func_local_float.is_empty());
        assert!(b.named_vars.keyword_var_decls().is_empty(), "named vars restored to empty baseline");
        assert_eq!(b.clone().finish().unwrap(), baseline, "rollback image equals never-appended baseline");

        // Post-rollback appends continue from pristine indices; no orphan pool entries poison finish.
        let fresh_int = b.int_const(7);
        assert_eq!(fresh_int, base_exprs as u32, "expr pool reuses baseline tail");
        let fresh_str = b.str_const("fresh");
        assert_eq!(fresh_str, base_exprs as u32 + 1);
        assert_eq!(b.strings.len(), 1, "only fresh string remains in pool");
        assert_eq!(b.literal_form("fresh-form"), 0);
        let fresh_pc = b.add_stmt(OP_NOP, Site::None);
        assert_eq!(fresh_pc, base_ops as u32, "stmt index resumes at mark tail");
        assert_eq!(b.forms.len(), 1);
        assert_eq!(b.expr_pool.len(), 1);
        assert!(b.finish().is_ok(), "fresh allocations after rollback form a valid image");
    }

    #[test]
    fn builder_rollback_undoes_overwrites_of_existing_state() {
        let mut b = one_return_builder();
        b.set_global_static_reset_layout(
            vec![(0, 1)], vec![(0, 2)], vec![(0, 3)], vec![(0, "base".into())],
        );
        b.set_global_const(vec![(0, 1, false)]);
        b.set_private_init(0, vec![(0, 1)], vec![(0, "p".into())], vec![(0, 1, false)]);
        b.set_func_local_float(0, 1);
        b.set_func_params(0, vec![]);
        b.set_func_param_defaults(0, vec![]);
        b.set_stmt_erbc_pc(0, 123);
        b.set_stmt_source_line(0, 1);
        b.set_wait_spec(0, crate::wait::WaitSpec::AnyKey);
        b.add_data_section(0, vec![vec![]]);
        let rec = b.add_for_rec(None, NO_EXPR, NO_EXPR, NO_EXPR);
        let baseline_for = b.for_recs[rec as usize];
        let baseline_site = b.sites[0].clone();
        let mark = b.checkpoint();

        b.set_global_static_reset_layout(vec![], vec![], vec![], vec![]);
        b.set_global_const(vec![(1, 2, true)]);
        b.set_private_init(0, vec![(0, 9)], vec![], vec![]);
        b.set_named_vars({
            let mut t = NamedVarTable::new(0, 0, 0);
            t.insert_global("TRIAL", NamedVarLookup::Missing);
            t
        });
        b.set_func_local_float(0, 9);
        b.set_func_params(0, vec![ParamSlot {
            target: ParamTarget::ArgInt(0), is_str: false, is_ref: false, ref_scalar: false,
        }]);
        b.set_func_param_defaults(0, vec![Some(ParamDefault::Int(9))]);
        b.set_stmt_erbc_pc(0, 456);
        b.set_stmt_source_line(0, 9);
        b.set_wait_spec(0, crate::wait::WaitSpec::WaitKey);
        b.add_data_section(0, vec![vec![], vec![]]);
        b.patch_site(0, Site::None).unwrap();
        b.set_for_bounds(rec, 5, 6).unwrap();
        let rec2 = b.add_for_rec(None, NO_EXPR, NO_EXPR, NO_EXPR);
        b.set_for_bounds(rec2, 1, 2).unwrap();
        b.set_block_blocks(7);
        b.globals(8, 8);
        b.globals_real(2);

        b.rollback_to(mark);
        assert!(b.undo.is_empty());
        assert_eq!(b.global_const, vec![(0, 1, false)]);
        assert_eq!(b.tables.global_static_int_reset_slots, vec![(0, 1)]);
        assert_eq!(b.tables.global_static_int_reset_defaults, vec![(0, 2)]);
        assert_eq!(b.tables.global_static_str_reset_slots, vec![(0, 3)]);
        assert_eq!(b.tables.global_static_str_reset_defaults, vec![(0, "base".to_string())]);
        assert_eq!(b.private_int_init, vec![vec![(0, 1)]]);
        assert_eq!(b.private_str_init, vec![vec![(0, "p".to_string())]]);
        assert_eq!(b.private_const_locals, vec![vec![(0, 1, false)]]);
        assert_eq!(b.tables.func_local_float, vec![1]);
        assert_eq!(b.tables.func_params, vec![Vec::<ParamSlot>::new()]);
        assert_eq!(b.tables.func_param_defaults, vec![Vec::<Option<ParamDefault>>::new()]);
        assert_eq!(b.stmt_pcs[0], 123);
        assert_eq!(b.stmt_source_lines[0], Some(1));
        assert_eq!(b.wait_specs[0], Some(crate::wait::WaitSpec::AnyKey));
        assert_eq!(b.data_sections.get(&0).map(Vec::len), Some(1));
        assert_eq!(b.sites[0], baseline_site);
        assert_eq!(b.for_recs.len(), 1);
        assert_eq!(b.for_recs[0], baseline_for);
        assert!(b.named_vars.keyword_var_decls().is_empty());
        assert_eq!(b.block_blocks, 0);
        assert_eq!(b.globals_int, 1);
        assert_eq!(b.globals_str, 0);
        assert_eq!(b.globals_real, 0);
    }

    #[test]
    fn builder_nested_mark_commit_keeps_outer_undo_and_outer_commit_clears_log() {
        let mut b = one_return_builder();
        let outer = b.checkpoint();
        b.set_block_blocks(5);
        b.set_global_const(vec![(0, 1, false)]);
        let inner = b.checkpoint();
        b.set_block_blocks(9);
        b.globals_real(4);
        b.commit(inner);
        assert_eq!(b.mark_depth, 1);
        assert_eq!(b.block_blocks, 9);
        assert!(!b.undo.is_empty(), "inner commit retains undo entries for outer rollback");
        b.rollback_to(outer);
        assert_eq!(b.mark_depth, 0);
        assert!(b.undo.is_empty());
        assert_eq!(b.block_blocks, 0);
        assert_eq!(b.globals_real, 0);
        assert!(b.global_const.is_empty());

        let mark = b.checkpoint();
        b.set_block_blocks(3);
        b.commit(mark);
        assert_eq!(b.mark_depth, 0);
        assert_eq!(b.block_blocks, 3);
        assert!(b.undo.is_empty(), "outer commit drops undo log without cloning tables");
    }
}

#[cfg(test)]
mod flat_source_delegate_tests {
    use super::*;

    /// 仅以窄视图约束即可读取该域，不需要 `S: FlatStmtSource` 宽约束。
    fn read_code<S: FlatSourceCode + ?Sized>(s: &S) -> (u32, u8) {
        (s.stmt_count(), s.op(0))
    }
    fn read_values<S: FlatSourceValues + ?Sized>(s: &S) -> (u32, i64, &[ExprIdx], &[u16]) {
        (
            s.expr_count(),
            s.expr_const(0),
            s.expr_pool(0),
            s.string(0),
        )
    }
    fn read_calls<S: FlatSourceCalls + ?Sized>(s: &S) -> (u32, Option<FnId>, &[ParamSlot]) {
        (s.function_count(), s.resolve_function("PROBE"), s.func_params(0))
    }
    fn read_tables<S: FlatSourceTables + ?Sized>(
        s: &S,
    ) -> (u32, &[(u32, i64)], &[ExprIdx], usize) {
        (
            s.global_counts().0,
            s.global_int_init(),
            s.w21l4_args(0, 1),
            s.savevar_name_count(),
        )
    }
    fn read_vars<S: FlatSourceVars + ?Sized>(s: &S) -> (Option<VarDims>, u32, Option<String>) {
        (s.var_dims("PROBE", 0), s.getvar_count_slots(), s.var_name_at(0, VarRef::GlobalInt(0)))
    }
    fn read_diag<S: FlatSourceDiag + ?Sized>(s: &S) -> (Option<i32>, Option<u32>, u64) {
        (s.stmt_source_line(0), s.stmt_erbc_pc(0), s.mapped_bytes())
    }

    /// 包装器只写两个内层访问器；83 个读方法全部由 FlatSourceHooks 默认体转发。
    struct HookProbe {
        inner: FlatImage,
    }
    impl FlatSourceHooks for HookProbe {
        type Inner = FlatImage;
        fn inner(&self) -> &FlatImage {
            &self.inner
        }
        fn inner_mut(&mut self) -> &mut FlatImage {
            &mut self.inner
        }
    }

    fn rich_flat_image() -> FlatImage {
        let mut b = ProgramBuilder::new();
        b.globals(3, 2);
        b.globals_real(1);
        let e0 = b.int_const(7);
        let sid = b.push_string("PROBE");
        b.add_stmt(OP_RETURN, Site::Return { expr: e0 });
        let end = b.stmt_count();
        b.add_func(FuncMeta {
            name: "MAIN".into(),
            entry: 0,
            end,
            local_int: 2,
            local_str: 1,
            arg_int: 1,
            arg_str: 1,
            int_required: 0,
            str_required: 0,
            int_defaults: vec![9],
            str_defaults: vec![sid],
        });
        b.push_global_int_init(0, 42);
        b.push_global_str_init(1, "GS".into());
        b.global_real_init.push((0, 1.5));
        b.global_static_int_reset_slots.push((1, 2));
        b.global_static_int_reset_defaults.push((1, 6));
        b.global_static_str_reset_slots.push((1, 1));
        b.global_static_str_reset_defaults.push((1, "RS".into()));
        b.push_savevar_name("SAVED".into());
        b.push_func_local_int_init(0, 0, 55);
        b.push_func_local_str_init(0, 0, sid);
        b.func_local_float = vec![2];
        b.set_private_init(0, vec![(0, 8)], vec![(0, "P".into())], vec![(0, 1, false)]);
        b.global_const.push((0, 1, false));
        b.func_params = vec![vec![ParamSlot {
            target: ParamTarget::ArgInt(0),
            is_str: false,
            is_ref: false,
            ref_scalar: false,
        }]];
        b.func_param_defaults = vec![vec![Some(ParamDefault::Int(9))]];
        b.call_exprs.push(CallExprRec { name: sid, arg_start: 0, arg_len: 1 });
        b.call_args.push(e0);
        b.form_expr_pieces.push(FormExprPiece {
            kind: 1,
            align_left: false,
            expr: e0,
            width: NO_EXPR,
            truthy: NO_EXPR,
            falsy: NO_EXPR,
        });
        b.dyn_vars.push(DynVarRec {
            base_kind: 1,
            base_slot: 0,
            args_start: 0,
            args_len: 1,
            dims_start: 0,
            dims_len: 0,
        });
        b.dyn_var_args.push(e0);
        b.dyn_var_dims.push(4);
        b.for_recs.push(ForRec {
            var: Some(VarRef::GlobalInt(0)),
            start: e0,
            end: e0,
            step: NO_EXPR,
            body: 0,
            next_pc: 0,
        });
        b.switch_cases.push(SwitchCase { kind: 0, a: 3, b: 4, target: 0 });
        b.add_call_arg_spec(CallArgSpec { expr: e0, present: true });
        b.push_w21l4_args(&[e0]);
        b.push_w21l4_num_dst(Some(VarRef::GlobalInt(0)));
        b.push_set_array_val(e0);
        b.add_set_array_rec(SetArrayRec {
            dst: VarRef::GlobalInt(0),
            room: 1,
            val_start: 0,
            val_len: 1,
        });
        b.add_varset_rec(VarSetRec {
            dst: VarRef::GlobalInt(0),
            len: 1,
            rank: 1,
            is_str: false,
            term: e0,
            start: e0,
            end: e0,
            name_sid: sid,
        });
        b.add_split_rec(SplitRec {
            target: e0,
            split: e0,
            num_kind: 0xff,
            num_index: 0,
            dst_kind: VarRef::GlobalStr(0).kind(),
            dst_index: 0,
            cap: 1,
        });
        b.set_stmt_erbc_pc(0, 123);
        b.set_stmt_source_line(0, 45);
        b.set_wait_spec(0, crate::wait::WaitSpec::AnyKey);
        b.add_data_section(0, vec![Vec::new()]);
        let mut named = NamedVarTable::new(1, 1, 1);
        named.insert_global("VISIBLE", NamedVarLookup::Missing);
        b.set_named_vars(named);
        b.set_block_blocks(4);
        let mut img = b.finish().expect("rich fixture");
        img.exprs = vec![ExprRec { kind: 1, a: 2, b: 3 }];
        img.expr_str_ids = vec![sid];
        img.forms = vec![Form { template_str: 0, piece_start: 0, piece_len: 1 }];
        img.pieces = vec![FormPiece::Text { unit_start: 0, unit_len: 1 }];
        img.expr_pool = vec![vec![e0, e0]];
        img
    }

    fn assert_same<A: FlatStmtSource + ?Sized, B: FlatStmtSource + ?Sized>(
        a: &mut A,
        b: &mut B,
    ) {
    assert_eq!(<A as FlatStmtSource>::stmt_count(a), <B as FlatStmtSource>::stmt_count(b), "stmt_count");
    assert_eq!(<A as FlatStmtSource>::op(a, 0), <B as FlatStmtSource>::op(b, 0), "op");
    assert_eq!(<A as FlatStmtSource>::site(a, 0), <B as FlatStmtSource>::site(b, 0), "site");
    assert_eq!(<A as FlatStmtSource>::prepare_function(a, 0), <B as FlatStmtSource>::prepare_function(b, 0), "prepare_function");
    assert_eq!(<A as FlatStmtSource>::is_lazy_image(a), <B as FlatStmtSource>::is_lazy_image(b), "is_lazy_image");
    assert_eq!(<A as FlatStmtSource>::expr_count(a), <B as FlatStmtSource>::expr_count(b), "expr_count");
    assert_eq!(<A as FlatStmtSource>::expr(a, 0), <B as FlatStmtSource>::expr(b, 0), "expr");
    assert_eq!(<A as FlatStmtSource>::expr_const(a, 0), <B as FlatStmtSource>::expr_const(b, 0), "expr_const");
    assert_eq!(<A as FlatStmtSource>::expr_const_count(a), <B as FlatStmtSource>::expr_const_count(b), "expr_const_count");
    assert_eq!(<A as FlatStmtSource>::expr_str(a, 0), <B as FlatStmtSource>::expr_str(b, 0), "expr_str");
    assert_eq!(<A as FlatStmtSource>::expr_str_count(a), <B as FlatStmtSource>::expr_str_count(b), "expr_str_count");
    assert_eq!(<A as FlatStmtSource>::form_count(a), <B as FlatStmtSource>::form_count(b), "form_count");
    assert_eq!(<A as FlatStmtSource>::form(a, 0), <B as FlatStmtSource>::form(b, 0), "form");
    assert_eq!(<A as FlatStmtSource>::form_piece(a, 0), <B as FlatStmtSource>::form_piece(b, 0), "form_piece");
    assert_eq!(<A as FlatStmtSource>::expr_pool(a, 0), <B as FlatStmtSource>::expr_pool(b, 0), "expr_pool");
    assert_eq!(<A as FlatStmtSource>::form_piece_count(a, 0), <B as FlatStmtSource>::form_piece_count(b, 0), "form_piece_count");
    assert_eq!(<A as FlatStmtSource>::string(a, 0), <B as FlatStmtSource>::string(b, 0), "string");
    assert_eq!(<A as FlatStmtSource>::string_count(a), <B as FlatStmtSource>::string_count(b), "string_count");
    assert_eq!(<A as FlatStmtSource>::form_expr_piece(a, 0), <B as FlatStmtSource>::form_expr_piece(b, 0), "form_expr_piece");
    assert_eq!(<A as FlatStmtSource>::dyn_var(a, 0), <B as FlatStmtSource>::dyn_var(b, 0), "dyn_var");
    assert_eq!(<A as FlatStmtSource>::dyn_var_arg(a, 0), <B as FlatStmtSource>::dyn_var_arg(b, 0), "dyn_var_arg");
    assert_eq!(<A as FlatStmtSource>::dyn_var_dim(a, 0), <B as FlatStmtSource>::dyn_var_dim(b, 0), "dyn_var_dim");
    assert_eq!(<A as FlatStmtSource>::expr_var_ref(a, 0, 0), <B as FlatStmtSource>::expr_var_ref(b, 0, 0), "expr_var_ref");
    assert_eq!(<A as FlatStmtSource>::function_count(a), <B as FlatStmtSource>::function_count(b), "function_count");
    assert_eq!(<A as FlatStmtSource>::resolve_function(a, "PROBE"), <B as FlatStmtSource>::resolve_function(b, "PROBE"), "resolve_function");
    assert_eq!(<A as FlatStmtSource>::func(a, 0), <B as FlatStmtSource>::func(b, 0), "func");
    assert_eq!(<A as FlatStmtSource>::func_local_float(a, 0), <B as FlatStmtSource>::func_local_float(b, 0), "func_local_float");
    assert_eq!(<A as FlatStmtSource>::func_local_window(a, 0), <B as FlatStmtSource>::func_local_window(b, 0), "func_local_window");
    assert_eq!(<A as FlatStmtSource>::for_rec_count(a), <B as FlatStmtSource>::for_rec_count(b), "for_rec_count");
    assert_eq!(<A as FlatStmtSource>::for_rec(a, 0), <B as FlatStmtSource>::for_rec(b, 0), "for_rec");
    assert_eq!(<A as FlatStmtSource>::switch_case_count(a), <B as FlatStmtSource>::switch_case_count(b), "switch_case_count");
    assert_eq!(<A as FlatStmtSource>::switch_case(a, 0), <B as FlatStmtSource>::switch_case(b, 0), "switch_case");
    assert_eq!(<A as FlatStmtSource>::call_expr_count(a), <B as FlatStmtSource>::call_expr_count(b), "call_expr_count");
    assert_eq!(<A as FlatStmtSource>::call_expr(a, 0), <B as FlatStmtSource>::call_expr(b, 0), "call_expr");
    assert_eq!(<A as FlatStmtSource>::call_arg_count(a), <B as FlatStmtSource>::call_arg_count(b), "call_arg_count");
    assert_eq!(<A as FlatStmtSource>::call_arg(a, 0), <B as FlatStmtSource>::call_arg(b, 0), "call_arg");
    assert_eq!(<A as FlatStmtSource>::func_params(a, 0), <B as FlatStmtSource>::func_params(b, 0), "func_params");
    assert_eq!(<A as FlatStmtSource>::call_arg_spec_count(a), <B as FlatStmtSource>::call_arg_spec_count(b), "call_arg_spec_count");
    assert_eq!(<A as FlatStmtSource>::call_arg_spec(a, 0), <B as FlatStmtSource>::call_arg_spec(b, 0), "call_arg_spec");
    assert_eq!(<A as FlatStmtSource>::func_param_defaults(a, 0), <B as FlatStmtSource>::func_param_defaults(b, 0), "func_param_defaults");
    assert_eq!(<A as FlatStmtSource>::global_counts(a), <B as FlatStmtSource>::global_counts(b), "global_counts");
    assert_eq!(<A as FlatStmtSource>::global_int_init(a), <B as FlatStmtSource>::global_int_init(b), "global_int_init");
    assert_eq!(<A as FlatStmtSource>::global_str_init(a), <B as FlatStmtSource>::global_str_init(b), "global_str_init");
    assert_eq!(<A as FlatStmtSource>::global_real_count(a), <B as FlatStmtSource>::global_real_count(b), "global_real_count");
    assert_eq!(<A as FlatStmtSource>::global_real_init(a), <B as FlatStmtSource>::global_real_init(b), "global_real_init");
    assert_eq!(<A as FlatStmtSource>::set_array_rec(a, 0), <B as FlatStmtSource>::set_array_rec(b, 0), "set_array_rec");
    assert_eq!(<A as FlatStmtSource>::set_array_val(a, 0), <B as FlatStmtSource>::set_array_val(b, 0), "set_array_val");
    assert_eq!(<A as FlatStmtSource>::varset_rec(a, 0), <B as FlatStmtSource>::varset_rec(b, 0), "varset_rec");
    assert_eq!(<A as FlatStmtSource>::split_rec(a, 0), <B as FlatStmtSource>::split_rec(b, 0), "split_rec");
    assert_eq!(<A as FlatStmtSource>::w21l4_args(a, 0, 1), <B as FlatStmtSource>::w21l4_args(b, 0, 1), "w21l4_args");
    assert_eq!(<A as FlatStmtSource>::w21l4_num_dst(a, 0), <B as FlatStmtSource>::w21l4_num_dst(b, 0), "w21l4_num_dst");
    assert_eq!(<A as FlatStmtSource>::savevar_name_count(a), <B as FlatStmtSource>::savevar_name_count(b), "savevar_name_count");
    assert_eq!(<A as FlatStmtSource>::savevar_name(a, 0), <B as FlatStmtSource>::savevar_name(b, 0), "savevar_name");
    assert_eq!(<A as FlatStmtSource>::wait_spec(a, 0), <B as FlatStmtSource>::wait_spec(b, 0), "wait_spec");
    assert_eq!(<A as FlatStmtSource>::data_section(a, 0), <B as FlatStmtSource>::data_section(b, 0), "data_section");
    assert_eq!(<A as FlatStmtSource>::func_local_int_init(a), <B as FlatStmtSource>::func_local_int_init(b), "func_local_int_init");
    assert_eq!(<A as FlatStmtSource>::func_local_str_init(a), <B as FlatStmtSource>::func_local_str_init(b), "func_local_str_init");
    assert_eq!(<A as FlatStmtSource>::global_static_int_reset_slots(a), <B as FlatStmtSource>::global_static_int_reset_slots(b), "global_static_int_reset_slots");
    assert_eq!(<A as FlatStmtSource>::global_static_int_reset_defaults(a), <B as FlatStmtSource>::global_static_int_reset_defaults(b), "global_static_int_reset_defaults");
    assert_eq!(<A as FlatStmtSource>::global_static_str_reset_slots(a), <B as FlatStmtSource>::global_static_str_reset_slots(b), "global_static_str_reset_slots");
    assert_eq!(<A as FlatStmtSource>::global_static_str_reset_defaults(a), <B as FlatStmtSource>::global_static_str_reset_defaults(b), "global_static_str_reset_defaults");
    assert_eq!(<A as FlatStmtSource>::global_const_slot(a, 0, false), <B as FlatStmtSource>::global_const_slot(b, 0, false), "global_const_slot");
    assert_eq!(<A as FlatStmtSource>::var_dims(a, "PROBE", 0), <B as FlatStmtSource>::var_dims(b, "PROBE", 0), "var_dims");
    assert_eq!(<A as FlatStmtSource>::private_int_init(a, 0), <B as FlatStmtSource>::private_int_init(b, 0), "private_int_init");
    assert_eq!(<A as FlatStmtSource>::private_str_init(a, 0), <B as FlatStmtSource>::private_str_init(b, 0), "private_str_init");
    assert_eq!(<A as FlatStmtSource>::private_const_locals(a, 0), <B as FlatStmtSource>::private_const_locals(b, 0), "private_const_locals");
    assert_eq!(<A as FlatStmtSource>::named_user_var(a, "PROBE", 0), <B as FlatStmtSource>::named_user_var(b, "PROBE", 0), "named_user_var");
    assert_eq!(<A as FlatStmtSource>::var_meta_at(a, 0, VarRef::GlobalInt(0)), <B as FlatStmtSource>::var_meta_at(b, 0, VarRef::GlobalInt(0)), "var_meta_at");
    assert_eq!(<A as FlatStmtSource>::var_name_at(a, 0, VarRef::GlobalInt(0)), <B as FlatStmtSource>::var_name_at(b, 0, VarRef::GlobalInt(0)), "var_name_at");
    assert_eq!(<A as FlatStmtSource>::getvar_result_slots(a), <B as FlatStmtSource>::getvar_result_slots(b), "getvar_result_slots");
    assert_eq!(<A as FlatStmtSource>::getvar_count_base(a), <B as FlatStmtSource>::getvar_count_base(b), "getvar_count_base");
    assert_eq!(<A as FlatStmtSource>::getvar_count_slots(a), <B as FlatStmtSource>::getvar_count_slots(b), "getvar_count_slots");
    assert_eq!(<A as FlatStmtSource>::keyword_var(a, "PROBE", 0), <B as FlatStmtSource>::keyword_var(b, "PROBE", 0), "keyword_var");
    assert_eq!(<A as FlatStmtSource>::keyword_var_decls(a), <B as FlatStmtSource>::keyword_var_decls(b), "keyword_var_decls");
    assert_eq!(<A as FlatStmtSource>::w21_l5_unbound_ref_name(a, 0, 0), <B as FlatStmtSource>::w21_l5_unbound_ref_name(b, 0, 0), "w21_l5_unbound_ref_name");
    assert_eq!(<A as FlatStmtSource>::stmt_source_line(a, 0), <B as FlatStmtSource>::stmt_source_line(b, 0), "stmt_source_line");
    assert_eq!(<A as FlatStmtSource>::gap_info(a, 0), <B as FlatStmtSource>::gap_info(b, 0), "gap_info");
    assert_eq!(<A as FlatStmtSource>::gap_class(a, 0), <B as FlatStmtSource>::gap_class(b, 0), "gap_class");
    assert_eq!(<A as FlatStmtSource>::mapped_bytes(a), <B as FlatStmtSource>::mapped_bytes(b), "mapped_bytes");
    assert_eq!(<A as FlatStmtSource>::strings_bytes(a), <B as FlatStmtSource>::strings_bytes(b), "strings_bytes");
    assert_eq!(<A as FlatStmtSource>::block_window_bytes(a), <B as FlatStmtSource>::block_window_bytes(b), "block_window_bytes");
    assert_eq!(<A as FlatStmtSource>::block_blocks(a), <B as FlatStmtSource>::block_blocks(b), "block_blocks");
    assert_eq!(<A as FlatStmtSource>::stmt_erbc_pc(a, 0), <B as FlatStmtSource>::stmt_erbc_pc(b, 0), "stmt_erbc_pc");
    }

    #[test]
    fn all_83_reads_match_flat_image_through_hooks_and_delegate_without_loss() {
        let mut raw = rich_flat_image();
        // 原宽 trait 默认体为 0/空；Hooks/delegate 必须透传这些非默认值，不能退回默认。
        let raw_w: &dyn FlatStmtSource = &raw;
        assert!(raw_w.expr_const_count() > 0);
        assert!(raw_w.expr_str_count() > 0);
        assert!(!raw_w.global_int_init().is_empty());
        assert!(!raw_w.global_str_init().is_empty());
        assert!(!raw_w.global_real_init().is_empty());
        assert!(!raw_w.private_int_init(0).is_empty());
        assert!(!raw_w.private_str_init(0).is_empty());
        assert!(!raw_w.private_const_locals(0).is_empty());
        assert!(raw_w.global_const_slot(0, false));
        assert!(!raw_w.func_local_int_init().is_empty());
        assert!(!raw_w.func_local_str_init().is_empty());
        assert!(raw_w.func_local_float(0) > 0);
        assert!(raw_w.set_array_rec(0).is_some());
        assert!(raw_w.set_array_val(0).is_some());
        assert!(raw_w.varset_rec(0).is_some());
        assert!(raw_w.split_rec(0).is_some());
        assert!(!raw_w.w21l4_args(0, 1).is_empty());
        assert!(raw_w.w21l4_num_dst(0).is_some());
        assert!(raw_w.for_rec_count() > 0);
        assert!(raw_w.switch_case_count() > 0);
        assert!(raw_w.call_expr_count() > 0);
        assert!(raw_w.call_arg_count() > 0);
        assert!(!raw_w.func_params(0).is_empty());
        assert!(raw_w.call_arg_spec_count() > 0);
        assert!(!raw_w.func_param_defaults(0).is_empty());
        assert!(raw_w.form_expr_piece(0).is_some());
        assert!(raw_w.dyn_var(0).is_some());
        assert!(raw_w.dyn_var_arg(0).is_some());
        assert!(raw_w.dyn_var_dim(0).is_some());
        assert!(raw_w.global_real_count() > 0);
        assert!(raw_w.savevar_name_count() > 0);
        assert!(raw_w.savevar_name(0).is_some());
        assert!(raw_w.stmt_source_line(0).is_some());
        assert!(!raw_w.global_static_int_reset_slots().is_empty());
        assert!(!raw_w.global_static_int_reset_defaults().is_empty());
        assert!(!raw_w.global_static_str_reset_slots().is_empty());
        assert!(!raw_w.global_static_str_reset_defaults().is_empty());
        assert!(raw_w.stmt_erbc_pc(0).is_some());
        assert!(raw_w.wait_spec(0).is_some());
        assert!(raw_w.data_section(0).is_some());
        assert!(raw_w.mapped_bytes() > 0 || raw_w.strings_bytes() > 0 || raw_w.block_window_bytes() > 0);

        let mut delegate = FlatSourceDelegate(raw.clone());
        let mut hook_probe = HookProbe { inner: raw.clone() };

        // 六域窄约束无需宽 trait bound；也验证 dyn 只暴露该域。
        assert_eq!(read_code(&delegate), (raw_w.stmt_count(), raw_w.op(0)));
        assert_eq!(read_values(&delegate), (raw_w.expr_count(), raw_w.expr_const(0), raw_w.expr_pool(0), raw_w.string(0)));
        assert_eq!(read_calls(&delegate), (raw_w.function_count(), raw_w.resolve_function("PROBE"), raw_w.func_params(0)));
        assert_eq!(read_tables(&delegate), (raw_w.global_counts().0, raw_w.global_int_init(), raw_w.w21l4_args(0, 1), raw_w.savevar_name_count()));
        assert_eq!(read_vars(&delegate), (raw_w.var_dims("PROBE", 0), raw_w.getvar_count_slots(), raw_w.var_name_at(0, VarRef::GlobalInt(0))));
        assert_eq!(read_diag(&delegate), (raw_w.stmt_source_line(0), raw_w.stmt_erbc_pc(0), raw_w.mapped_bytes()));
        let code_obj: &dyn FlatSourceCode = &delegate;
        assert_eq!(code_obj.stmt_count(), raw_w.stmt_count());
        let values_obj: &dyn FlatSourceValues = &delegate;
        assert_eq!(values_obj.expr_pool(0), raw_w.expr_pool(0));
        drop(raw_w);

        assert_same(&mut raw, &mut delegate);
        assert_same(&mut raw, &mut hook_probe);
    }
}
