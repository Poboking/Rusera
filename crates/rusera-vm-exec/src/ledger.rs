//! 250 opcode 覆盖台账：行由 `rusera-vm-tables::OPCODES` 驱动，不手抄名字/编号。
//! 覆盖级：Implemented（本执行器已挂槽并有对拍用例）/ Partial（挂槽但只覆盖别名子集）/
//! Pending（语句类槽缺失）/ CompileOnly（非语句槽，适配器降级或编译期消化；无运行时语句派发）。
//! 每条 carrier 都写明依据：已实现/部分实现指向站点与 handler，Pending 指向缺口所属宿主面，
//! CompileOnly 指向适配器降级或 Kotlin OpcodeTable 的「运行时无行为」结论。
#![forbid(unsafe_code)]

use rusera_vm_tables::{OpcodeClass, OpcodeRow, OPCODES};

/// 单个 opcode 的覆盖级别。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Coverage {
    Implemented,
    Partial,
    Pending,
    CompileOnly,
}

impl Coverage {
    pub fn as_str(self) -> &'static str {
        match self {
            Coverage::Implemented => "implemented",
            Coverage::Partial => "partial",
            Coverage::Pending => "pending",
            Coverage::CompileOnly => "compile_only",
        }
    }
}

/// 一行覆盖记录。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LedgerRow {
    pub id: u16,
    pub name: &'static str,
    pub class: OpcodeClass,
    pub coverage: Coverage,
    pub carrier: &'static str,
}

/// 汇总计数（`total == implemented + partial + pending + compile_only`）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct LedgerSummary {
    pub total: usize,
    pub implemented: usize,
    pub partial: usize,
    pub pending: usize,
    pub compile_only: usize,
}

/// 非语句槽（Internal 0..28 / Stack 202..243 / Extension 198..201、244..249）的逐槽依据。
/// 适配器映射位置：`crates/rusera-vm-runtime/src/lib.rs` `lower_pc` 的 `match opcode`。
fn non_statement_basis(row: &OpcodeRow) -> &'static str {
    match row.class {
        OpcodeClass::Stack => {
            "栈机槽（_STK_*）：编译期生成的表达式栈序列，由适配器还原为表达式 arena（expr.rs 的 EXPR_* 求值），不在 250 槽语句派发面"
        }
        OpcodeClass::Internal => match row.name {
            "_NOP" => "内部槽：适配器 lower_pc(0) → OP_NOP（h_nop），无独立语句槽",
            "_HALT" => "内部槽：宿主停机控制（适配器未映射到 FlatImage），无语句派发",
            "_SET_INT" | "_SET_STR" => "内部槽：适配器 lower_pc(2|3) → OP_ASSIGN",
            "_MOV_INT" | "_MOV_STR" => "内部槽：适配器 lower_pc(4|5) → OP_ASSIGN",
            "_ADD" | "_SUB" | "_MUL" | "_DIV" | "_MOD" => {
                "内部槽：适配器 lower_pc(6..=10) → OP_ASSIGN + EXPR_ADD/SUB/MUL/DIV/MOD"
            }
            "_NEG" => "内部槽：适配器 lower_pc(11) → OP_ASSIGN + EXPR_NEG",
            "_EQ" | "_NE" | "_LT" | "_LE" | "_GT" | "_GE" => {
                "内部槽：适配器 lower_pc(12..=17) → OP_ASSIGN + EXPR_EQ..GE"
            }
            "_NOT" => "内部槽：适配器 lower_pc(18) → OP_ASSIGN + EXPR_NOT",
            "_JUMP" => "内部槽：适配器 lower_pc(19) → OP_JUMP（h_jump）",
            "_JUMP_IF_FALSE" => "内部槽：适配器 lower_pc(20) → OP_JUMP_IF_FALSE（h_jump_if_false）",
            "_JUMP_IF_TRUE" => "内部槽：适配器 lower_pc(21) → OP_JUMP_IF_FALSE（取反条件）",
            "_CALL" => "内部槽：适配器 lower_pc(22) → OP_CALL（h_call）",
            "_RET" => "内部槽：适配器 lower_pc(23) → OP_RETURN（h_return）",
            "_PRINT_INT" | "_PRINT_STR" => "内部槽：适配器 lower_pc(24|25) → OP_PRINTV",
            "_PRINT_LITERAL" => "内部槽：适配器 lower_pc(26) → OP_PRINT",
            "_EVAL_INT" | "_EVAL_STR" => "内部槽：适配器 lower_pc(27|28) → OP_ASSIGN",
            _ => "内部槽：不在 250 槽语句派发面（适配器降级或宿主控制）",
        },
        OpcodeClass::Extension => match row.name {
            "_CALL_BY_NAME" => "扩展槽：运行期名字解析调用，对应 exec 的 Site::CallForm / OP_CALLFORM（h_callform）",
            "_JUMP_BY_NAME" => "扩展槽：GOTOFORM 运行期名字解析，exec 侧当前无站点（缺口：GOTOFORM/TRYGOTOFORM 接线）",
            "_JUMP_DYN" => "扩展槽：动态跳转目标，exec 侧当前无站点（缺口）",
            "_RETS" => "扩展槽：#FUNCTIONS 字符串返回通道，exec 侧当前无站点（缺口）",
            "_RETF" => "扩展槽：浮点返回通道；W28-L2 经 VM 级 float_result 寄存器落地（vm.rs:416-418、952-961；call.rs:919-1001），嵌套帧 RETURNF 写寄存器、表达式内调用经 do_return_capture 回 Value::Real；Kotlin code/Vm.kt:1121、2449-2482",
            "_CALL_STR" => "扩展槽：适配器 lower_driver lower_pc(245) → OP_W21_L4 kind13 (extended_statements::h_w21_l4)；W22-L4 运行期解析调用串并经 Action::CallTyped 压实参（字面量实参；TRYC 命中槽/Blank/NotFound 按 Kotlin Vm.kt:2286-2397）",
            "_EVAL_INT_JZ" => "扩展槽：适配器 lower_pc(246) → OP_ASSIGN + OP_JUMP_IF_FALSE",
            "_LT_JZ" => "扩展槽：适配器 lower_pc(247) → OP_JUMP_IF_FALSE(a < b)",
            "_GT_JZ" => "扩展槽：适配器 lower_pc(248) → OP_JUMP_IF_FALSE(a > b)",
            "_EVAL_FLOAT" => "扩展槽：浮点实参求值（isa.yaml EXPR_FLOAT 说明），适配器未映射（缺口）",
            _ => "扩展槽：不在 250 槽语句派发面（编译期扩展/适配器降级）",
        },
        _ => "非语句槽：不在 250 槽语句派发面",
    }
}

/// 169 条语句槽的逐项登记（名字来自 OPCODES 表，只在此处做语义归类，不复制表顺序）。
/// 未列出的名字走 `None` 的通用 Pending 兜底；表新增名字时由 [`ledger_is_exhaustive`] 测试提醒。
fn statement_entry(name: &str) -> Option<(Coverage, &'static str)> {
    Some(match name {
        "LOOP" => (Coverage::Implemented, "Site::Loop / OP_LOOP (h_loop)：条件真回 body；无参恒真回跳；CONTINUE 可落 LOOP 行"),
        "RESTART" => (Coverage::Implemented, "Site::Restart / OP_RESTART (h_restart)：同帧回当前函数入口（局部保留，循环栈截到帧基）"),
        "BREAK" => (Coverage::Implemented, "Site::Break / OP_BREAK (h_break)（FOR/REPEAT 补一步；WHILE/DO 直接跳出）"),
        "CONTINUE" => (Coverage::Implemented, "Site::Continue / OP_CONTINUE (h_continue)（Next/WhileCheck/WhileEnd/Loop）"),
        "REPEAT" => (Coverage::Implemented, "Site::ForInit / OP_FOR (h_for)，含 FOR 别名"),
        "REND" => (Coverage::Implemented, "Site::Next / OP_NEXT (h_next)，含 NEXT 别名"),
        "WHILE" => (Coverage::Implemented, "Site::WhileCheck / OP_WHILE (h_while)"),
        "WEND" => (Coverage::Implemented, "Site::WhileEnd / OP_WEND (h_wend)"),
        "GOTO" => (Coverage::Implemented, "OP_GOTO/h_goto(dispatch.rs:1168) 静态函数内标签；GOTOFORM/TRYGOTO 等动态名经 OP_CALL_BY_NAME is_jump 尾调（h_call_by_name tail, dispatch.rs:477-480）与 OP_JUMP/h_jump(dispatch.rs:363)；C# FunctionIdentifier.cs:3681-3718；Kotlin ErbProgramCompiler.kt:182-183"),
        "CALL" => (Coverage::Implemented, "OP_CALL/h_call(dispatch.rs:385)、OP_CALL_TYPED/h_call_typed(403)、OP_CALLFORM/h_callform(584)、OP_CALL_BY_NAME/h_call_by_name(464)，TRY 走 OP_CALL_TYPED_TRY；C# FunctionIdentifier.cs:3577-3588；Kotlin Vm.kt:2206-2245"),
        "IF" => (Coverage::Implemented, "IF 多分支降为 OP_JUMP_IF_FALSE/h_jump_if_false(dispatch.rs:370) 与 OP_JUMP/h_jump(dispatch.rs:363) 跳转链；C# FunctionIdentifier.cs:3116-3142；Kotlin StatementExecutor.kt:4155（编译为 VM 跳转）"),
        "ELSEIF" => (Coverage::Implemented, "ELSEIF/ELSE/CASE/CASEELSE 为 IF 分支臂，运行期仅 JumpTo 块尾（C# FunctionIdentifier.cs:3089-3092），降为 OP_JUMP/h_jump(363) 与条件跳；Kotlin StatementExecutor.kt:4155"),
        "SIF" => (Coverage::Implemented, "单行 IF 条件假时跳过下一语句（C# FunctionIdentifier.cs:3072-3078 ShiftNextLine），降为 OP_JUMP_IF_FALSE/h_jump_if_false(dispatch.rs:370)；Kotlin StatementExecutor.kt:4155"),
        "ENDIF" => (Coverage::CompileOnly, "C# DoInstruction 空体（FunctionIdentifier.cs:3103-3105），Kotlin sem no-op（StatementExecutor.kt:4155）；ENDSELECT/ENDCATCH/ENDFUNC 同为块结束标记，DO 别名(variant2)由 OP_DO/h_do(dispatch.rs:1113) 空标记承载，本槽无运行时派发"),
        "RETURN" => (Coverage::Implemented, "OP_RETURN/h_return(dispatch.rs:610)→Action::Return→do_return(call.rs:905)；C# FunctionIdentifier.cs:3250-3271；Kotlin StatementExecutor.kt:4195-4208"),
        "SELECTCASE" => (Coverage::Implemented, "OP_SWITCH/h_switch(dispatch.rs:791) 支持 int/str/range/else 分支；C# FunctionIdentifier.cs:3153-3209；Kotlin StatementExecutor.kt:4155"),
        "BEGIN" => (Coverage::Implemented, "OP_BEGIN/h_begin(dispatch.rs:978)→Action::Begin→vm.rs begin_request 让出；C# FunctionIdentifier.cs:2930-2936；Kotlin StatementExecutor.kt:4144-4146；runtime lower_stmt.rs:964 发射"),
        "FORCE_BEGIN" => (Coverage::Implemented, "与 BEGIN 同槽 OP_BEGIN/h_begin；1.824 C# 两指令运行期同形均 force:true（FunctionIdentifier.cs:2947-2953），Kotlin 同发 Begin 载荷（StatementExecutor.kt:4144-4146）；force 标志 exec 未单列，语义等价"),
        "CALLEVENT" => (Coverage::Implemented, "静态事件名由 Kotlin 编译器降为 _CALL（ErbProgramCompiler.kt:3590-3597）→OP_CALL_TYPED/h_call_typed(dispatch.rs:403)，动态名走 OP_CALL_BY_NAME/h_call_by_name(dispatch.rs:464)；C# FunctionIdentifier.cs:3618-3626 IntoFunction"),
        "CATCH" => (Coverage::CompileOnly, "C# 运行期仅 state.JumpTo(JumpToEndCatch)（FunctionIdentifier.cs:3282-3285），Kotlin sem 层 no-op（StatementExecutor.kt:4167），catch 入口跳转编译期降为 _JUMP/OP_JUMP/h_jump(dispatch.rs:363)；exec 异常状态机 TRY/CATCH 分发属 R10 二期，本槽无独立 dispatch"),
        "RETURNF" => (Coverage::Implemented, "OP_RETURNF/h_returnf(flow_statements.rs) 求数值(整数提升浮点)→Action::Return→do_return；W28-L2 嵌套帧/顶层/表达式三通道浮点回写 float_result（call.rs:919-1001、1026-1031）；C# FunctionIdentifier.cs:3444-3485 state.ReturnF；Kotlin StatementExecutor.kt:4195-4208、code/Vm.kt:2449-2482"),
        "RETURNFORM" => (Coverage::Partial, "OP_RETURNFORM/h_returnform 只完成 FORM 展开串逗号首项整数返回；C# FunctionIdentifier.cs:3213-3240 / Kotlin StatementExecutor.kt:4216-4224；段内表达式运行期归约未接"),
        "TRYCALLLIST" => (Coverage::CompileOnly, "Kotlin 编译器把结构块展开为首个存在的 _CALL(try) 或无指令（ErbProgramCompiler.kt:3419-3440），exec 无独立 OP；C# PC 解释器运行期遍历 Process.cs:1864-1890 为上游语义，Rust/Kotlin 端口编译期消化"),
        "TRYGOTOLIST" => (Coverage::CompileOnly, "Kotlin 编译器展开为首个存在标签的 _JUMP 或无指令（ErbProgramCompiler.kt:3441-3455），exec 无独立 OP；C# Process.cs:1891-1917；编译期消化"),
        "PRINT" => (Coverage::Implemented, "h_print/h_printv/h_printform（dispatch.rs:620/647/663）经 emit_form/emit_value_text→format_real_units 覆盖浮点 dotnet 格式化；PRINTDATA 为独立 OP_PRINT_DATA 槽"),
        "CLEARLINE" => (Coverage::Implemented, "Site::ClearLine / OP_CLEARLINE (clearline_skip::h_clearline_skip_gated，覆盖原 h_clearline)：skip_print 时不删行"),
        "CLEARTEXTBOX" => (Coverage::Implemented, "OP_W19_LONG kind15 (long_statements::h_w19_long)：host.set_text_box 清空文本框（W20-L3）"),
        "HTML_PRINTC" => (Coverage::Implemented, "OP_HTML_PRINT + Site::HtmlPrint{expr,option}：tag27 校验并透传 option（W20-L3）"),
        "HTML_PRINTLC" => (Coverage::Implemented, "OP_HTML_PRINT + Site::HtmlPrint{expr,option}：tag27 校验并透传 option（W20-L3）"),
        "PRINT_RECT" => (Coverage::Implemented, "OP_W19_LONG kind16→h_print_shape(rect) 落 host.graphics display_shapes，前景缺省 0xC0C0C0（Kotlin StatementExecutor.kt:648-657）"),
        "PRINT_SPACE" => (Coverage::Implemented, "OP_W19_LONG kind17→h_print_shape(space) 落 host.graphics display_shapes（Kotlin StatementExecutor.kt:658-660）"),
        "ALIGNMENT" => (Coverage::Implemented, "OP_ALIGNMENT→h_alignment（dispatch.rs:1804）写宿主对齐状态，Kotlin StatementExecutor.kt:500-505"),
        "BAR" => (Coverage::Implemented, "OP_W19_LONG kind40/41→display::h_bar，create_bar 对齐 Kotlin StatementExecutor.kt:5561-5574（max/length 非法抛 CodeEE）；实/空部字符经 builtins resolve_bar_chars 读宿主 ConfigPort BARCHAR1/2，缺省 */.（ConfigSpec.kt:238-239）"),
        "CLEARBGIMAGE" => (Coverage::Implemented, "OP_W19_LONG kind51→h_clear_bg_image 落 host.graphics 清空账本（Kotlin StatementExecutor.kt:684-686，无条件执行）"),
        "CUSTOMDRAWLINE" => (Coverage::Implemented, "OP_CUSTOM_DRAWLINE→h_custom_drawline（dispatch.rs:1285），DRAWLINE/DRAWLINEFORM 经 lower_stmt.rs:649-664 降同槽"),
        "DRAWLINE" => (Coverage::Implemented, "runtime lower_stmt.rs:649-655 降 OP_CUSTOM_DRAWLINE 缺省字符 \"-\"，h_custom_drawline（dispatch.rs:1285）真实绘制"),
        "DRAWLINEFORM" => (Coverage::Implemented, "runtime lower_stmt.rs:657-664 降 OP_CUSTOM_DRAWLINE，h_custom_drawline 同槽处理"),
        "FONTBOLD" => (Coverage::Implemented, "OP_FONT_STYLE→h_fontstyle（dispatch.rs:1621）mode1，lower_stmt.rs:700-703 映射"),
        "FONTITALIC" => (Coverage::Implemented, "OP_FONT_STYLE mode2（h_fontstyle dispatch.rs:1621），lower_stmt.rs:700-703"),
        "FONTREGULAR" => (Coverage::Implemented, "OP_FONT_STYLE mode0（h_fontstyle dispatch.rs:1621），lower_stmt.rs:700-703"),
        "FONTSTYLE" => (Coverage::Implemented, "OP_FONT_STYLE→h_fontstyle（dispatch.rs:1621）按样式掩码设字体，Kotlin StatementExecutor.kt:1508-1530"),
        "HTML_PRINT" => (Coverage::Implemented, "OP_HTML_PRINT→h_html_print（dispatch.rs:1339），tag27 文本与 option 透传"),
        "HTML_PRINT_ISLAND" => (Coverage::Implemented, "OP_W19_LONG kind43→h_html_island 落 host.console html_islands 账本（Kotlin StatementExecutor.kt:634-639，skipPrint 门控）"),
        "HTML_PRINT_ISLAND_CLEAR" => (Coverage::Implemented, "OP_W19_LONG kind44→h_html_island_clear 清空 host 岛账本（Kotlin StatementExecutor.kt:641-643，无条件）"),
        "PRINTBUTTON" => (Coverage::Implemented, "OP_PRINT_BUTTON→h_print_button（dispatch.rs:1372）真实发按钮文本与世代，Kotlin StatementExecutor.kt:1997-2025"),
        "PRINTBUTTONC" => (Coverage::Partial, "OP_PRINT_BUTTON 当前仅发按钮文本；C/LC 像素制表 padding 需宿主字体宽度量与 display 派发臂（Kotlin StatementExecutor.kt:1997-2025），C 后缀语义未闭合"),
        "PRINTPLAIN" => (Coverage::Implemented, "OP_PRINT_PLAIN→console_statements::h_print_plain（dispatch.rs:115）不换行纯文本"),
        "PRINT_ABL" => (Coverage::Implemented, "OP_W19_LONG kind45→h_print_abl，复用 W26 character_data_string(Abl)（Kotlin StatementExecutor.kt:422-432）"),
        "PRINT_DATA" => (Coverage::Partial, "OP_PRINT_DATA→h_print_data 打印基础数据块；PRINTDATAD 数据窗样式与 PRINTDATAK 字符宽度转换尚未接线，运行时显式 UnsupportedStatement"),
        "PRINT_IMG" => (Coverage::Partial, "OP_W19_LONG kind52→h_print_img 只完成 name/nameb/namem 三参；混合 (num,isPx) 列表需语法变体专用 Site（Kotlin StatementExecutor.kt:2758-2789），当前载体未闭合"),
        "PRINT_ITEM" => (Coverage::Implemented, "OP_W19_LONG kind47→h_print_item，having_items_string 对齐 Kotlin StatementExecutor.kt:5319-5336（前缀所持アイテム：，空则なし）"),
        "PRINT_PALAM" => (Coverage::Implemented, "OP_W19_LONG kind46→h_print_palam，复用 W26 character_param_string 0..99 逐项 printC 并按 printCPerLine 分行（Kotlin StatementExecutor.kt:433-458）"),
        "PRINT_SHOPITEM" => (Coverage::Implemented, "OP_W19_LONG kind48→h_print_shopitem（display.rs:360），bound=min(ITEMSALES,ITEM,ITEMPRICE) 跳过 0 项（Kotlin StatementExecutor.kt:1370-1403；C# Process.cs:1214-1253）；金钱标签/位置经 builtins stateful::resolve_money_config 读宿主 ConfigPort MONEYLABEL/MONEYFIRST，缺省 $/true（ConfigData.cs:159-160）"),
        "REDRAW" => (Coverage::Implemented, "OP_REDRAW→h_redraw（dispatch.rs:1827）重绘请求落宿主"),
        "REMOVEBGIMAGE" => (Coverage::Implemented, "OP_W19_LONG kind50→h_remove_bg_image 落 host 移除命令（Kotlin StatementExecutor.kt:679-683）"),
        "RESETBGCOLOR" => (Coverage::Implemented, "OP_RESET_COLOR→h_resetcolor（dispatch.rs:1703）back=true 复位背景色"),
        "RESETCOLOR" => (Coverage::Implemented, "OP_RESET_COLOR→h_resetcolor（dispatch.rs:1703）back=false 复位前景色"),
        "REUSELASTLINE" => (Coverage::Implemented, "OP_REUSE_LAST_LINE→console_statements::h_reuse_last_line（dispatch.rs:116）临时行复用"),
        "SETBGCOLOR" => (Coverage::Implemented, "OP_SET_COLOR→h_setcolor（dispatch.rs:1248）back=true 设背景色"),
        "SETBGCOLORBYNAME" => (Coverage::Implemented, "OP_W19_LONG kind42→h_set_bg_color_by_name，复用 COLOR_FROMNAME 解析并设背景（Kotlin StatementExecutor.kt:489-492）"),
        "SETBGIMAGE" => (Coverage::Implemented, "OP_W19_LONG kind49→h_set_bg_image 落 host 背景图命令含 depth/opacity（Kotlin StatementExecutor.kt:664-678）"),
        "SETCOLOR" => (Coverage::Implemented, "OP_SET_COLOR→h_setcolor（dispatch.rs:1248）back=false 设前景色"),
        "SETCOLORBYNAME" => (Coverage::Implemented, "OP_SET_COLOR_BY_NAME→console_statements::h_set_color_by_name（dispatch.rs:118）COLOR_FROMNAME 设前景"),
        "SETFONT" => (Coverage::Implemented, "OP_SET_FONT→h_set_font（dispatch.rs:1650）设置字体"),
        "TOOLTIP_CUSTOM" => (Coverage::CompileOnly, "Kotlin StatementExecutor.kt:1421-1424 与 4149-4152 双路径显式 ExecResult.Normal TODO(M4) 无运行时行为，lower_stmt.rs:610-614 降 OP_NOP"),
        "TOOLTIP_FORMAT" => (Coverage::CompileOnly, "Kotlin StatementExecutor.kt:1421-1424/4149-4152 显式 no-op TODO(M4)，lower_stmt.rs:610-614 降 OP_NOP"),
        "TOOLTIP_IMG" => (Coverage::CompileOnly, "Kotlin StatementExecutor.kt:1421-1424/4149-4152 显式 no-op TODO(M4)，lower_stmt.rs:610-614 降 OP_NOP"),
        "TOOLTIP_SETCOLOR" => (Coverage::CompileOnly, "Kotlin StatementExecutor.kt:1421-1424/4149-4152 显式 no-op TODO(M4)，lower_stmt.rs:610-614 降 OP_NOP"),
        "TOOLTIP_SETDELAY" => (Coverage::CompileOnly, "Kotlin StatementExecutor.kt:1421-1424/4149-4152 显式 no-op TODO(M4)，lower_stmt.rs:610-614 降 OP_NOP"),
        "TOOLTIP_SETDURATION" => (Coverage::CompileOnly, "Kotlin StatementExecutor.kt:1421-1424/4149-4152 显式 no-op TODO(M4)，lower_stmt.rs:610-614 降 OP_NOP"),
        "TOOLTIP_SETFONT" => (Coverage::CompileOnly, "Kotlin StatementExecutor.kt:1421-1424/4149-4152 显式 no-op TODO(M4)，lower_stmt.rs:610-614 降 OP_NOP"),
        "TOOLTIP_SETFONTSIZE" => (Coverage::CompileOnly, "Kotlin StatementExecutor.kt:1421-1424/4149-4152 显式 no-op TODO(M4)，lower_stmt.rs:610-614 降 OP_NOP"),
        "AWAIT" => (Coverage::Implemented, "OP_AWAIT/wait_statements::h_await→Action::AwaitTime；runtime lower_stmt.rs:1340；C# FunctionIdentifier.cs:2581-2606；Kotlin StatementExecutor.kt:1236-1259"),
        "SET" => (Coverage::Implemented, "OP_ASSIGN→h_assign 覆盖 Site::Assign 标量/动态下标与 Site::SetArray 批量（dispatch.rs:53/205；expr.rs:3705/3767；C# FunctionIdentifier.cs:606-666）；DIM/ERASE 非本槽且本端口 opcodes 无该 opcode"),
        "ADDCHARA" => (Coverage::Implemented, "OP_ADDCHARA (h_addchara)：追加模板槽（ADDVOIDCHARA 同槽零值 expr）"),
        "ADDVOIDCHARA" => (Coverage::Implemented, "OP_ADDCHARA (h_addchara)：追加模板槽（ADDVOIDCHARA 同槽零值 expr）"),
        "ENCODETOUNI" => (Coverage::Implemented, "builtins pure/strings.rs ENCODETOUNI（inventory Owner::Pure）"),
        "POWER" => (Coverage::Implemented, "OP_W21_L4 kind7 (extended_statements::h_w21_l4) 语句面 powf+NaN/Inf/i64 溢出校验；builtins pure/math.rs POWER 表达式面（inventory Owner::Pure）"),
        "HTML_TAGSPLIT" => (Coverage::Implemented, "OP_W21_L4 kind8 (extended_statements::h_w21_l4)：按 <...> 切段写目标串数组 + 可选 num(-1 未闭合)"),
        "PRINTCPERLINE" => (Coverage::Implemented, "builtins stateful/style.rs PRINTCPERLINE（StyleStatePort，缺省 3）"),
        "SAVENOS" => (Coverage::Implemented, "builtins stateful/savefile.rs SAVENOS（SaveFilePort.save_nos）"),
        "ADDCOPYCHARA" => (Coverage::Implemented, "OP_W21_L4 kind1..4 (extended_statements::h_w21_l4 → store copy/add_copy/swap/pickup_characters)：角色槽实拷贝/交换/拾取重绑"),
        "COPYCHARA" => (Coverage::Implemented, "OP_W21_L4 kind1..4 (extended_statements::h_w21_l4 → store copy/add_copy/swap/pickup_characters)：角色槽实拷贝/交换/拾取重绑"),
        "PICKUPCHARA" => (Coverage::Implemented, "OP_W21_L4 kind1..4 (extended_statements::h_w21_l4 → store copy/add_copy/swap/pickup_characters)：角色槽实拷贝/交换/拾取重绑"),
        "SWAPCHARA" => (Coverage::Implemented, "OP_W21_L4 kind1..4 (extended_statements::h_w21_l4 → store copy/add_copy/swap/pickup_characters)：角色槽实拷贝/交换/拾取重绑"),
        "ADDDEFCHARA" => (Coverage::Implemented, "W19Long kind28→variable_slots::add_def_chara（CSV0 槽分配+模板回填，宿主 exist_csv 守卫；Kotlin StatementExecutor.kt:943-949）"),
        "DELALLCHARA" => (Coverage::Implemented, "W19Long kind26→variable_slots::del_all_chara→VariableStore::clear_characters（Kotlin StatementExecutor.kt:968-970；C# VariableEvaluator.cs:1275-1286）"),
        "SORTCHARA" => (Coverage::Implemented, "W19Long kind31→variable_slots::sort_chara→store::sort_characters_by_int/str+行置换+MASTER/TARGET/ASSI 重绑（Kotlin StatementExecutor.kt:987-1005；C# FunctionIdentifier.cs:1465-1489）"),
        "VARSIZE" => (Coverage::Implemented, "OP_W21_L4 kind6 (extended_statements::h_w21_l4 → VarDimsTable)：按 rank 写 RESULT[0..rank)"),
        "ARRAYCOPY" => (Coverage::Implemented, "OP_ARRAY_COPY→long_statements::h_array_copy（dispatch.rs:126；runtime lower_stmt.rs:1366 tag23 SP_COPY_ARRAY）"),
        "ARRAYREMOVE" => (Coverage::Implemented, "OP_ARRAY_REMOVE→long_statements::h_array_remove（dispatch.rs:128；lower_stmt.rs:1429 tag13）"),
        "ARRAYSHIFT" => (Coverage::Implemented, "OP_ARRAY_SHIFT→long_statements::h_array_shift（dispatch.rs:127；lower_stmt.rs:1378 tag14）"),
        "ARRAYSORT" => (Coverage::Implemented, "OP_ARRAY_SORT→long_statements::h_array_sort（dispatch.rs:130；lower_stmt.rs:1482 tag15）"),
        "CUPCHECK" => (Coverage::Implemented, "W19Long kind30→variable_slots::cupcheck 忠实宿主门控故障（ExecContext.kt:140 SystemOps；C# VariableEvaluator.cs:1841-1901），运行期 fault 非 compile_only"),
        "CVARSET" => (Coverage::Implemented, "OP_CVARSET→h_cvarset（dispatch.rs:76；lower_stmt.rs:248 tag18；Kotlin StatementExecutor.kt:2259-2333）"),
        "METHOD" => (Coverage::Implemented, "OP_ASSIGN 写 RESULT/RESULTS→h_assign（lower_stmt.rs:2174-2214；Kotlin StatementExecutor.kt:880-899；C# FunctionIdentifier.cs:584-604）"),
        "REF" => (Coverage::Implemented, "W19Long kind27→variable_slots::ref_fault 复现上游显式 NotImplCodeEE（Kotlin StatementExecutor.kt:1407-1408；C# FunctionIdentifier.cs:1972-1994），运行期 fault 非 compile_only"),
        "RESET_STAIN" => (Coverage::Implemented, "W19Long kind4→variable_slots::reset_stain 写默认 [0,0,2,1,8]+越界文案（Kotlin StatementExecutor.kt:1024-1040；C# VariableEvaluator.cs:1903-1930）"),
        "SETBIT" => (Coverage::Implemented, "OP_BIT 逐项→h_bit（dispatch.rs:65/231；lower_stmt.rs:375；Kotlin StatementExecutor.kt:4516-4541）"),
        "SPLIT" => (Coverage::Implemented, "OP_SPLIT→h_split（dispatch.rs:66/257；lower_stmt.rs:414；Kotlin StatementExecutor.kt:2471-2491）"),
        "STRLEN" => (Coverage::Implemented, "OP_STRLEN_FORM→h_strlen_form（dispatch.rs:72；本 lane 扩 lower_stmt.rs:778 裸 STRLEN/STRLENU 同槽；C# FunctionIdentifier.cs:699-729）"),
        "SWAP" => (Coverage::Implemented, "OP_SWAP→long_statements::h_swap（dispatch.rs:129；lower_stmt.rs:1470 tag41）"),
        "TIMES" => (Coverage::Implemented, "OP_ASSIGN MUL 倍率→h_assign（lower_stmt.rs:228；Kotlin StatementExecutor.kt:2371-2434；C# Instraction.Child.cs:1435-1460）"),
        "UPCHECK" => (Coverage::Implemented, "W19Long kind29→variable_slots::upcheck 忠实宿主门控故障（ExecContext.kt:139 SystemOps；C# VariableEvaluator.cs:1780-1839），运行期 fault 非 compile_only"),
        "VARI" => (Coverage::Implemented, "OP_ASSIGN 标量私有初值→h_assign（lower_stmt.rs:1941 private_scalar；C# FunctionIdentifier.cs:33-45；Kotlin StatementExecutor.kt:1898-1936）"),
        "VARS" => (Coverage::Implemented, "OP_ASSIGN 标量私有串初值→h_assign（lower_stmt.rs:1941；C# FunctionIdentifier.cs:53-65；Kotlin StatementExecutor.kt:1898-1936）"),
        "VARSET" => (Coverage::Implemented, "OP_VARSET→h_varset（dispatch.rs:54/219；lower_stmt.rs:355；Kotlin StatementExecutor.kt:2195-2240）"),
        "FUNC" => (Coverage::CompileOnly, "Call 定义头：函数声明仅解析期/元数据（FuncMeta）使用，运行时无行为（OpcodeTable.kt:386）"),
        "CALLF" => (Coverage::Implemented, "静态 CALLF 降为 _CALL/OP_CALL_TYPED/h_call_typed(dispatch.rs:403)，动态名走 _CALL_BY_NAME bit29→OP_CALL_BY_NAME/h_call_by_name(is_callf, dispatch.rs:464)；C# FunctionIdentifier.cs:1146-1166；Kotlin ErbProgramCompiler.kt:3504-3519"),
        "CALLSHARP" => (Coverage::Partial, "OP_CALLSHARP/h_callsharp 只完成常量名解析与无头跳过（Kotlin StatementExecutor.kt:2897-2898）；Android SharpCallPort 实参转换与 by-ref 回写未接（C# FunctionIdentifier.cs:1169-1235）"),
        "TRYCALLF" => (Coverage::Implemented, "TRY 形态走 OP_CALL_TYPED_TRY/try_call 与 h_call_by_name(is_try, dispatch.rs:464)，未定义被调吞掉并写 0；C# FunctionIdentifier.cs:1271-1286；Kotlin ErbProgramCompiler.kt:3498-3519"),
        "WAIT" => (Coverage::Implemented, "runtime 降 EnterKey（WAIT stop_mes_skip=false / FORCEWAIT stop_mes_skip=true）与 AnyKey（WAITANYKEY）三分；MesSkip 跳过非 NeedValue 非 StopMesskip 等待，FORCEWAIT 进入即清 mes_skip（C# FunctionIdentifier.cs:773-784,794-797、EmueraConsole.cs:1502-1515），限时形态由 TWAIT/OP_WAIT_TIME 承担"),
        "TWAIT" => (Coverage::Implemented, "Site::WaitTime / OP_WAIT_TIME (h_wait_time)"),
        "BINPUT" => (Coverage::Implemented, "Site::Input 数字形态经 h_wait_input 构造 WaitSpec::Number 挂 OP_WAIT_INPUT，宿主 InputPort 提交后 resume_with 写回 RESULT；C# FunctionIdentifier.cs:2113-2122"),
        "BINPUTS" => (Coverage::Implemented, "Site::Input 文本形态经 h_wait_input 构造 WaitSpec::Text 挂 OP_WAIT_INPUT，提交写回 RESULTS；C# FunctionIdentifier.cs:2113-2122（BINPUTS 同族）"),
        "INPUT" => (Coverage::Implemented, "Site::Input 数字形态（def 缺省）→ WaitSpec::Number 挂 OP_WAIT_INPUT，resume_with 写 RESULT；Kotlin StatementExecutor.kt:746-778"),
        "INPUTANY" => (Coverage::Implemented, "Site::Input ANYVALUE(kind9) 复用 Text 草稿态并置 input_any_value，resume_with 按整数→RESULT:0、否则→RESULTS:0 互斥写回；Kotlin StatementExecutor.kt:781-792，C# FunctionIdentifier.cs:2095-2110"),
        "INPUTMOUSEKEY" => (Coverage::Implemented, "Site::Input MOUSEKEY(kind10)：无参 WaitKey、time>0 构造 TimedWaitKey，超时 resume_timeout 整组写 RESULT:0..5=4,0,0,0,0,0；C# FunctionIdentifier.cs:2067-2093、EmueraConsole.cs:1044-1048"),
        "INPUTS" => (Coverage::Implemented, "Site::Input 文本形态（def 缺省）→ WaitSpec::Text 挂 OP_WAIT_INPUT，提交写 RESULTS；Kotlin StatementExecutor.kt:746-778"),
        "ONEBINPUT" => (Coverage::Implemented, "Site::Input 数字形态（ONE 单次）→ WaitSpec::Number 挂 OP_WAIT_INPUT；C# FunctionIdentifier.cs:2113-2122 BINPUT 同族"),
        "ONEBINPUTS" => (Coverage::Implemented, "Site::Input 文本形态（ONE 单次）→ WaitSpec::Text 挂 OP_WAIT_INPUT；C# BINPUTS 同族"),
        "ONEINPUT" => (Coverage::Implemented, "Site::Input 数字形态（ONE 单次）→ WaitSpec::Number 挂 OP_WAIT_INPUT；Kotlin StatementExecutor.kt:746-778"),
        "ONEINPUTS" => (Coverage::Implemented, "Site::Input 文本形态（ONE 单次）→ WaitSpec::Text 挂 OP_WAIT_INPUT；Kotlin StatementExecutor.kt:746-778"),
        "TINPUT" => (Coverage::Implemented, "Site::Input 数字形态带 time 表达式，h_wait_input 求值后构造 WaitSpec::Number{timeout_ms} 挂 OP_WAIT_INPUT；Kotlin StatementExecutor.kt:746-778"),
        "TINPUTS" => (Coverage::Implemented, "Site::Input 文本形态带 time 表达式，构造 WaitSpec::Text{timeout_ms} 挂 OP_WAIT_INPUT；Kotlin StatementExecutor.kt:746-778"),
        "WAITANYKEY" => (Coverage::Implemented, "runtime 降 WaitInput{spec:Some(WaitSpec::AnyKey)}，AwaitInput 经 image.wait_spec 挂任意键确认态；C# FunctionIdentifier.cs:786-798 ReadAnyKey(anykey:true)"),
        "RESETDATA" => (Coverage::Implemented, "OP_RESETDATA→h_resetdata→exec_reset_data（data.rs:131）复位数据表/locals/globals 回填/repeat_count/控制台样式 sync/clear_characters；EM 保存池经 ResetDataHook（data.rs:189，set_reset_data_hook）回调 session/host，gotoTitle 的 store 总复位由 l4 ComposedStoreReset 调 VariableStore::reset_data（w28_l4_session_ports.rs:107-114）"),
        "SAVEDATA" => (Coverage::Implemented, "Site::SaveData / OP_SAVE_DATA (save_statements::h_save_data)：参数 CodeEE 校验 + slot_service::save_slot 落 saveNN.sav"),
        "LOADDATA" => (Coverage::Implemented, "Site::LoadData / OP_LOAD_DATA (save_statements::h_load_data)：slot_service::load_slot 读档恢复 store；缺档 ExeEE Fault"),
        "DELDATA" => (Coverage::Implemented, "Site::DelData / OP_DEL_DATA (save_statements::h_del_data)：SavePort::delete；只读 CodeEE"),
        "SAVELOADGAME" => (Coverage::Implemented, "OP_SAVE_LOAD_GAME{save:true}→h_save_load_game→KernelExec::save_game 走 GameSave 钩子；session HeadlessGameMenu 落固定自动槽 99，交互式菜单由宿主实现；C# FunctionIdentifier.cs:3951-3952、ProcessState.cs:190-200"),
        "SAVEGAME" => (Coverage::Implemented, "OP_SAVE_LOAD_GAME{save:true}→GameSave::save_game；rusera-vm-session HeadlessGameMenu 经 FsGameSave 落自动槽 save99（全量 store 快照）；C# FunctionIdentifier.cs:3951 SAVELOADGAME_Instruction(isSave:true)"),
        "LOADGAME" => (Coverage::Implemented, "OP_SAVE_LOAD_GAME{save:false}→GameSave::load_game；HeadlessGameMenu 从自动槽 99 读档恢复 VariableStore，缺档 Fault；C# FunctionIdentifier.cs:3952 isSave:false"),
        "SAVEGLOBAL" => (Coverage::Implemented, "Site::SaveGlobal/LoadGlobal / OP_SAVE_GLOBAL/OP_LOAD_GLOBAL (h_save_global/h_load_global)：GlobalSave 钩子（LOADGLOBAL 写 RESULT）"),
        "LOADGLOBAL" => (Coverage::Implemented, "Site::SaveGlobal/LoadGlobal / OP_SAVE_GLOBAL/OP_LOAD_GLOBAL (h_save_global/h_load_global)：GlobalSave 钩子（LOADGLOBAL 写 RESULT）"),
        "RESETGLOBAL" => (Coverage::Implemented, "Site::ResetGlobal / OP_RESET_GLOBAL (save_statements::h_reset_global)：清扁平全局 + store.reset_values()"),
        "SAVECHARA" => (Coverage::Implemented, "OP_W19_LONG kind3/kind2 (save_statements::h_w19_long → h_save_chara/h_load_chara)：SaveBridge CharVar 域 dat/chara*.dat；LOADCHARA RESULT=1/0"),
        "LOADCHARA" => (Coverage::Implemented, "OP_W19_LONG kind3/kind2 (save_statements::h_w19_long → h_save_chara/h_load_chara)：SaveBridge CharVar 域 dat/chara*.dat；LOADCHARA RESULT=1/0"),
        "SAVEVAR" => (Coverage::Partial, "OP_SAVE_VAR/LOAD_VAR 已接 SaveBridge Var 域；SAVEVAR 的变量名单参数尚未由 lowering 展开，当前恒保存全量用户变量"),
        "LOADVAR" => (Coverage::Implemented, "Site::SaveVar/LoadVar / OP_SAVE_VAR/OP_LOAD_VAR (save_statements::h_save_var/h_load_var)：SaveBridge Var 域"),
        "PUTFORM" => (Coverage::Implemented, "OP_W21_L4 kind5 (extended_statements::h_w21_l4)：追加系统串 SAVEDATA_TEXT"),
        "DT_COLUMN_OPTIONS" => (Coverage::Implemented, "OP_W21_L4 kind12 (extended_statements::h_w21_l4)：W22-L4 语句面 stateful 通道（DataTable 列默认值，缺表-1/缺列0 RESULT，C# FunctionIdentifier.cs:2545-2577）"),
        "DATA" => (Coverage::Implemented, "Site::Data/DataForm / OP_DATA (h_data)，含 DATAFORM 别名：数据表插入延迟求值句柄"),
        "DATALIST" => (Coverage::Implemented, "Site::DataList/EndList / OP_DATALIST (h_datalist)，含 ENDLIST 别名：多行数据组成组"),
        "STRDATA" => (Coverage::Implemented, "Site::StrData / OP_STRDATA (h_strdata)：数据表随机取组、延迟求值、'\\n' 连接写回；静态 data_section 优先、旧夹具回落运行时 data_table"),
        "DO_NOTHING" => (Coverage::CompileOnly, "别名无操作槽：ENDDATA 等 marker 别名（OpcodeTable.kt:466,1279,1327-1337），无运行时行为；DISABLE_INPUT_MACRO/ENABLE_INPUT_MACRO/SEQUENCEINPUT 三个别名在 W21-L4 改走 OP_W21_L4 kind9..11，W22-L4 已落真实 HostInput 宏开关/序列预填状态与 session 请求透传"),
        "DEBUGCLEAR" => (Coverage::CompileOnly, "Kotlin StatementExecutor.kt:1207-1209 调 ctx.debug.clear()，生产 ctx.debug 为 NoopDebugSink（ExecContext.kt:225），适配器降 OP_NOP，无运行时语句派发"),
        "DEBUGPRINT" => (Coverage::Implemented, "OP_PRINT 的 Site::DebugPrint/DebugPrintValue（dispatch.rs h_print）求值占位表达式/调用副作用后丢弃、不写控制台；Kotlin StatementExecutor.kt:1201-1206 + NoopDebugSink"),
        "STOPBGM" => (Coverage::Implemented, "OP_STOP_BGM (h_stop_bgm)：audio_mut().apply(Bgm, Stop)"),
        "STOPSOUND" => (Coverage::Implemented, "OP_STOP_SOUND (h_stop_sound)：逐声道 info/is_playing/apply Stop"),
        "ASSERT" => (Coverage::Implemented, "OP_ASSERT (h_assert)"),
        "THROW" => (Coverage::Implemented, "OP_THROW (h_throw)"),
        "SKIPDISP" => (Coverage::Implemented, "OP_SKIP_DISP (console_statements::h_skip_disp)：skip_print 态文本漏斗"),
        "RANDOMIZE" => (Coverage::Implemented, "OP_W19_LONG kind7 (long_statements::h_w19_long → reseed_rng(seed))"),
        "INITRAND" => (Coverage::Implemented, "OP_W19_LONG kind8 调 init_rand 读系统数组 RANDDATA[0..624] 经 load_rng_state_words 装载 SFMT 状态（纠正旧 reseed(0)）；C# VariableEvaluator.cs:222-225 SetRand(RANDDATA)、FunctionIdentifier.cs:1757-1776"),
        "GETTIME" => (Coverage::Implemented, "builtins stateful/time.rs GETTIME（ClockPort）"),
        "CALLTRAIN" => (Coverage::Partial, "OP_W19_LONG kind57 已派发 TrainPort 并写有界 w27_train 观测日志；会话/proc 训练状态机消费尚未接线（Kotlin StatementExecutor.kt:1341-1343）"),
        "DOTRAIN" => (Coverage::Partial, "OP_W19_LONG kind5 已派发 TrainPort 并写 w27_train Do 观测事件；proc doTrainHook 状态门仍待会话层接线（Kotlin StatementExecutor.kt:1347-1354）"),
        "DUMPRAND" => (Coverage::Partial, "OP_W19_LONG kind9 快照 RNG 状态并写回 RANDDATA；Kotlin 的 !useNewRandom 门控与 RandProvider 注入未接（StatementExecutor.kt:547-557），headless 恒快照"),
        "ENDNOSKIP" => (Coverage::Implemented, "OP_END_NOSKIP（console_statements::h_end_no_skip）结束 NOSKIP 跳过态；Kotlin StatementExecutor.kt:1055-1058，与 NOSKIP 配对"),
        "FORCEKANA" => (Coverage::Partial, "OP_W19_LONG kind55 仅完成 0..=3 参数校验（Kotlin StatementExecutor.kt:1062-1066）；假名转换效果需宿主 StrConv/假名端口，尚未接线"),
        "FORCE_QUIT" => (Coverage::Implemented, "OP_W19_LONG kind59（system_statements::h_quit）返回 Action::Quit{force=true}，run_ext 写 quit_request 清帧 Returned；Kotlin StatementExecutor.kt:4180 ExecResult.Quit(force)"),
        "FORCE_QUIT_AND_RESTART" => (Coverage::Implemented, "OP_W19_LONG kind61（system_statements::h_quit）Action::Quit{restart=true,force=true}；Kotlin StatementExecutor.kt:4181"),
        "NOSKIP" => (Coverage::Implemented, "OP_NOSKIP（console_statements::h_no_skip）进入不跳过态；Kotlin StatementExecutor.kt:1049-1054"),
        "PLAYBGM" => (Coverage::Implemented, "OP_W19_LONG kind13 经 w27 包装器委托 W25-L4 音频路径（long_statements 音频 handler）：host.audio Play Bgm；Kotlin StatementExecutor.kt:1224-1226"),
        "PLAYSOUND" => (Coverage::Implemented, "OP_W19_LONG kind11 经 w27 包装器委托 W25-L4 音频路径：host.audio Play Sound；Kotlin StatementExecutor.kt:1212-1220"),
        "QUIT" => (Coverage::Implemented, "OP_W19_LONG kind10（system_statements::h_quit）Action::Quit{restart=false,force=false}→quit_request；Kotlin StatementExecutor.kt:4178 ExecResult.Quit()"),
        "QUIT_AND_RESTART" => (Coverage::Implemented, "OP_W19_LONG kind60（system_statements::h_quit）Action::Quit{restart=true}；Kotlin StatementExecutor.kt:4179"),
        "SETBGMVOLUME" => (Coverage::Implemented, "OP_W19_LONG kind53（system_statements::h_set_bgm_volume）host.audio.set_volume(Bgm,clamp 0..100)；Kotlin StatementExecutor.kt:1233-1235"),
        "SETSOUNDVOLUME" => (Coverage::Implemented, "OP_W19_LONG kind12 经 w27 包装器委托 W25-L4 音频路径：host.audio.set_volume(Sound)；Kotlin StatementExecutor.kt:1230-1232"),
        "SKIPLOG" => (Coverage::Implemented, "OP_W19_LONG kind54（system_statements::h_skip_log）写 exec mes_skip 并同步 host.input.set_mes_skip；Kotlin StatementExecutor.kt:1059-1060"),
        "STOPCALLTRAIN" => (Coverage::Implemented, "OP_W19_LONG kind58（system_statements::h_stop_call_train）派发宿主 TrainPort 并落入有界 w27_train Stop 事件（最近256条/drain 清空）；Kotlin StatementExecutor.kt:1344-1346"),
        "UPDATECHECK" => (Coverage::Implemented, "OP_W19_LONG kind56（system_statements::h_update_check）必须经宿主 update_check_port 执行并把返回码写 RESULT（Kotlin StatementExecutor.kt:1338-1340 ops.updateCheck / ExecContext.kt:130-131）；未注入端口或端口报错均显式 CodeEE，不写 RESULT=0、无 headless fallback/默认标记"),
        _ => return None,
    })
}

fn classify(row: &OpcodeRow) -> (Coverage, &'static str) {
    if !row.class.is_statement_class() {
        return (Coverage::CompileOnly, non_statement_basis(row));
    }
    statement_entry(row.name)
        .unwrap_or((Coverage::Pending, "缺失：语句面未挂槽（见产物缺口表）"))
}

/// 供台账完整性测试使用：返回未登记的语句槽名字（正常应始终为空）。
pub fn unregistered_statement_names() -> Vec<&'static str> {
    OPCODES
        .iter()
        .filter(|r| r.class.is_statement_class() && statement_entry(r.name).is_none())
        .map(|r| r.name)
        .collect()
}

/// 250 行台账（顺序 = `OPCODES` 表顺序，`id` 连续 0..250）。
pub fn ledger() -> Vec<LedgerRow> {
    OPCODES
        .iter()
        .map(|r| {
            let (coverage, carrier) = classify(r);
            LedgerRow {
                id: r.id,
                name: r.name,
                class: r.class,
                coverage,
                carrier,
            }
        })
        .collect()
}

/// 汇总四档计数。
pub fn ledger_summary() -> LedgerSummary {
    let mut s = LedgerSummary::default();
    for row in ledger() {
        s.total += 1;
        match row.coverage {
            Coverage::Implemented => s.implemented += 1,
            Coverage::Partial => s.partial += 1,
            Coverage::Pending => s.pending += 1,
            Coverage::CompileOnly => s.compile_only += 1,
        }
    }
    s
}

/// TSV 导出（id, name, class, coverage, carrier）。
pub fn ledger_tsv() -> String {
    let mut out = String::from("id\tname\tclass\tcoverage\tcarrier\n");
    for row in ledger() {
        out.push_str(&format!(
            "{}\t{}\t{}\t{}\t{}\n",
            row.id,
            row.name,
            row.class.name(),
            row.coverage.as_str(),
            row.carrier
        ));
    }
    out
}
