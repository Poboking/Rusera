//! 设备端补丁编译（compile_patch）：Kotlin PatchCompiler 的 Rust 对等入口。
//!
//! 契约位置：CONTRACT-RUST-ALL.md 第 1 节铁律 4「编译器同源」—— 设备端补丁编译 = tools/erbcc-rs
//! 的一个入口，绝不另写第二个编译器。故本模块不含任何解析 / 降级 / 发射逻辑，只复用三条既有链：
//!
//!   源文本 --(family::collect_jobs_with_options：全量同一条前端)--> Vec<Unit>
//!          --(family::emit_unit_at + 四池 commit/relink：全量同一条发射链)--> 指令流 + 四池
//!          --(CodeBuilder::build -> Program::encode：全量同一个容器写侧)--> program.erbc 字节
//!
//! 本模块只做补丁特有的三件装配：
//!
//! 1. 容器口径 = **零基线**（pc / 池槽全是段内下标）。Kotlin PatchCompiler 走 CodeBuilder 的
//!    六个基线参数，把补丁段编成「base + 新增」的**绝对窗口**（PatchCompiler.kt:797-805）；
//!    Rust 的 ir::Program 只做单段（ir.rs:18-23 明写「只做单段全 0 基线」），且 encode 按
//!    [0, 段内条数) 判界（ir.rs:990-1035），容器里放绝对 pc / 绝对语句下标会被写侧当场拒绝。
//!    故本模块产出**零基线补丁模块**（这正是 Rust 侧链接契约要的形态：rusera-vm-patch 的
//!    LinkableModule 只收零基线模块，linkable_module.rs:63-90），绝对窗口的换算交给装载 / 链接侧：
//!    补丁头六个 base-* 字段 + 本模块的 base_counts / base_calls / PatchFunctionRecord.entry_pc
//!    就是全部换算输入。绝对窗口的逐字节对齐需要给 ir::Program 加 instruction_base（一处校验
//!    一处写入），属 ir.rs 面，已进交付的「需组长接线」。
//! 2. _CALL 语义三分（Kotlin externalFunctionIndex，PatchCompiler.kt:825）：目标名先在补丁函数
//!    表里查（命中则写段内函数下标），再到 base 函数表里查（命中则 `a = -1` 并把
//!    (段内 pc, base 绝对下标, 名字) 记进 base_calls），都不中则 `a = -1` 且进 unresolved_calls
//!    （运行期「未定义的函数」，与 Kotlin 同向）。_CALL.a 是唯一被 PoolRef::Function 分类的槽
//!    （shard_relocation.rs:199），故三分按 pc 记录。
//! 3. 入口名与函数定位（Kotlin 步骤 11.5 / 12 的入口回退，PatchCompiler.kt:879-894）：
//!    entry-function 无运行语义，只作补丁头的定位信息；调用方给的入口不在编译出的函数里时回退成
//!    装载序首个函数并出告警（一个纯诊断字段不该毒化整包）。
//!
//! ## 与 Kotlin 的已知差异（逐条登记，禁静默）
//!
//! - BootMetadata 侧车：由调用方以 PatchCompileRequest 的显式字段注入（base_functions /
//!   ref_private_dims / macros）。侧车解析不归本 lane。
//! - SymbolTable（CSV 用户变量 + constantKeywordLookup）：未注入；表达式位按本段声明面解析。
//!   方向安全（未知名走解析失败），但「常量关键字下标」在设备端会保留成按名查找。
//! - 形参默认值补位：只补本段函数头声明的默认值（family 解析期已补）；base 侧 param-defaults
//!   未注入，故「空侧车 + base 目标省略实参」的 I6-④ 硬拒尚未实现（Kotlin PatchCompiler.kt:904-960）。
//! - 签名指纹（SignatureExport + BaseSignatureCatalog.fingerprint）：未导出（erbcc-rs 无
//!   rusera-vm-patch 依赖，Cargo.toml 非本 lane 所有）。
//! - 全局 #DIM 收集：本段 `.ERH` 走内存扫描（`DeclTypes::scan_from_sources`）；base 侧全局声明
//!   由请求的 `base_globals` 注入（C 项：`merge_external_decls`，补丁自带的 ERH 优先）。
//!
//! ## 源文本怎么进前端（B 项：内存源，不落盘）
//!
//! 走 `family::collect_jobs_from_memory`（family.rs 内的内存源驱动）：同一套前端
//! （`prescan_one_file` / `parse_one_text` / `LooseTables` / `StmtParser`），但**不 walk 目录、
//! 不读盘、不依赖 ja-JP 冻结键表**（`load_order::walk_erb` 对未知文件名缺键即 panic，玩家的口上
//! 包名当然不在表里）。补丁源顺序 = 传入序，`rel` 原样进诊断面（`Unit.file` / 报错 / position）。
//!
//! FORM 子词符号表与全局声明也都改成内存扫描 + 会话装表（A 项：`form_brace::scan_sources` +
//! `install` 线程局部会话），不再有进程级钉死/临时目录副作用。

use std::collections::HashMap;

use crate::family::{self, Calls, DeclTypes};
use crate::ir::CodeBuilder;
use crate::lexer::LexerConfig;
use crate::shard_relocation::{self, PoolMaps, StmtMaps};
use crate::stmt::FunctionTables;
use crate::tables::OpcodeTable;

/// 跨语言语义表：函数码表（erbcc dump-funcodes 的导出物，与 family 单测同源）。
pub const FUNCODES_TSV: &str = include_str!("../tests/data/funcodes.tsv");

/// 跨语言语义表：指令 / 别名 / kinds 表（erbcc dump-opcodes 的导出物）。
pub const OPCODES_TSV: &str = include_str!("../tests/data/opcodes.tsv");

/// 一条补丁源文件（Kotlin PatchCompiler.SourceFile，PatchCompiler.kt:204）。
///
/// rel_path 只作诊断定位（报错文案与 position 字段），不参与任何路径构造：导出链
/// （ModImportCompilePipeline.compileRelPath，ModImportCompilePipeline.kt:56-57）传的是落盘主名，
/// 故本模块照 Kotlin 口径把它当纯字符串，另在物化时做一次越界防护。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PatchSourceFile {
    pub rel_path: String,
    pub text: String,
}

impl PatchSourceFile {
    pub fn new(rel_path: impl Into<String>, text: impl Into<String>) -> Self {
        PatchSourceFile { rel_path: rel_path.into(), text: text.into() }
    }
}

/// base 产物的基线计数（Kotlin PatchCompiler.BaseCounts，PatchCompiler.kt:210-220）：
/// 六个绝对口径读数，与补丁头 base-* 字段同源。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PatchBaseCounts {
    pub instruction_count: u32,
    pub function_count: u32,
    pub statement_count: u32,
    pub string_count: u32,
    pub long_count: u32,
    pub expr_count: u32,
}

impl PatchBaseCounts {
    /// base 指令流的字数（CodeBuilder.codeBase 的单位是字，PatchCompiler.kt:219）。
    pub fn code_words(&self) -> u32 {
        self.instruction_count.saturating_mul(crate::ir::WORDS as u32)
    }

    /// 本段第一条指令的绝对 pc（= instruction_count；codeBase / WORDS，Program.kt:1501-1507）。
    pub fn instruction_base(&self) -> u32 {
        self.instruction_count
    }
}

/// base 函数的返回通道三态（侧车 method-types 段的投影，PatchCompiler.kt:669-677）。
///
/// 表达式位调用要靠它决定降级路径：INT / STR 方法进 intMethods / strMethods 桶（走 _CALL 降级），
/// FLOAT 方法（4.981 fork 的 #FUNCTIONF）不进任何桶、保持 FuncCall 节点交运行期重入
/// （与全量路 buildExprCallTable 的 FLOAT -> unknownMethods 逐字同口径）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PatchBaseMethod {
    /// 非方法（普通 @标签）：表达式位调用保持 FuncCall 节点（不降级）。
    #[default]
    NonMethod,
    /// #FUNCTION（整型返回）。
    Int,
    /// #FUNCTIONS（字符串返回）。
    Str,
    /// #FUNCTIONF（浮点返回，4.981 fork）。
    Float,
}

/// base 函数表的一条记录（Kotlin BootMetadata.functions + method-types 的投影，
/// PatchCompiler.kt:497-500）。
///
/// 同键多记录是合法的（事件成员 + 合成入口在侧车同键并存），调用方按装载序传入，本模块取
/// 最后一条为胜者（Kotlin for (m in metadata.functions) baseIndexByName[m.key] = m.index）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PatchBaseFunction {
    /// 大写的函数键（Symbols 的查找口径）。
    pub key: String,
    /// 该函数在 base 函数表里的绝对下标。
    pub index: i32,
    /// 形参数（FuncMeta.argIntCount + argStrCount）：喂发射器的缺省实参补位判定。
    pub arity: i32,
    /// 返回通道三态。
    pub method: PatchBaseMethod,
}

impl PatchBaseFunction {
    /// 只给名字与下标（形参数 0、非方法）：够解析静态 _CALL 的存在性。
    pub fn new(key: impl Into<String>, index: i32) -> Self {
        PatchBaseFunction { key: key.into(), index, arity: 0, method: PatchBaseMethod::NonMethod }
    }

    /// 带形状（侧车 method-types 与 FuncMeta 形参数齐全时的口径）。
    pub fn with_shape(
        key: impl Into<String>,
        index: i32,
        arity: i32,
        method: PatchBaseMethod,
    ) -> Self {
        PatchBaseFunction { key: key.into(), index, arity, method }
    }
}

/// base 侧全局变量声明的一条（C 项注入面）。
///
/// 字段口径 = `BootMetadata.global-dims` 段的 `PrivateDim`/`DimSpec` 投影：
/// 名字原文 / 类型三态 / 维数（1..3）/ CHARADATA / CONST。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PatchBaseGlobal {
    pub name: String,
    pub ty: PatchOperandType,
    pub dim: i32,
    pub chara_data: bool,
    pub is_const: bool,
}

impl PatchBaseGlobal {
    pub fn new(name: impl Into<String>, ty: PatchOperandType, dim: i32) -> Self {
        PatchBaseGlobal { name: name.into(), ty, dim, chara_data: false, is_const: false }
    }

    /// 补丁内部用的 `(名字, OperandType, 维数, CHARADATA, CONST)` 元组。
    fn as_decl(&self) -> (String, crate::expr::OperandType, i32, bool, bool) {
        (
            self.name.clone(),
            self.ty.into_operand_type(),
            self.dim.clamp(1, 3),
            self.chara_data,
            self.is_const,
        )
    }
}

/// 变量类型三态（与 Kotlin `DimSpec` 的两个布尔位同口径：isFloat 优先于 isStr）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PatchOperandType {
    #[default]
    Int,
    Str,
    Float,
}

impl PatchOperandType {
    fn into_operand_type(self) -> crate::expr::OperandType {
        match self {
            PatchOperandType::Int => crate::expr::OperandType::Int,
            PatchOperandType::Str => crate::expr::OperandType::Str,
            PatchOperandType::Float => crate::expr::OperandType::Float,
        }
    }
}

/// base 侧形参默认值的一个**可注入字面量**（Kotlin padOmittedArgs 只认字面量，
/// ErbProgramCompiler.kt:2123-2140）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PatchLiteral {
    Int(i64),
    Str(String),
}

impl PatchLiteral {
    fn to_expr(&self) -> crate::expr::Expr {
        match self {
            PatchLiteral::Int(v) => crate::expr::Expr::IntLiteral(*v, -1, -1),
            PatchLiteral::Str(s) => crate::expr::Expr::StrLiteral(s.clone(), -1, -1),
        }
    }
}

/// 编译请求。字段与 Kotlin PatchCompiler 的构造参数 + compile(sources, entryFunction) 一一对应。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PatchCompileRequest {
    /// 补丁源（装载序 = 调用方给的顺序；Kotlin 不自行排序，PatchCompiler.kt:1486-1487）。
    pub sources: Vec<PatchSourceFile>,
    /// base 的六个基线计数（PatchCompiler.BaseCounts）。
    pub base_counts: PatchBaseCounts,
    /// base 函数表（键大写 -> 绝对下标）；_CALL 到 base 的解析面。
    pub base_functions: Vec<PatchBaseFunction>,
    /// 补丁入口函数名（补丁头 entry-function 字段；缺失时回退装载序首函数）。
    pub entry_function: String,
    /// [[替换名]] 字典（键 = 整串 [[原名]]，值 = 新名）；空 = 不展开
    /// （Kotlin renameDic = null 的旧行为，PatchCompiler.kt:162）。
    pub rename_dic: Vec<(String, String)>,
    /// 词法宏表（侧车 dim-config 段的宏，PatchCompiler.kt:492）：键在 macro_ignore_case = true 下
    /// 按大写归一查表。
    pub macros: Vec<(String, String)>,
    /// 关键字名表目录（`<game>/CSV`，C 项补：CSV 关键字折叠注入缝）。
    ///
    /// Some(dir) ⇒ 用 `keywords::load(dir)` 装表（与 family-cmp / rustcompile 同一份表口径），
    /// 之后 `M_CFLAG:LOCAL:后宫居住标记` 这类在解析期折成 `IntLiteral`；None ⇒ 不装表，
    /// 保持 `KeywordIndexArg` 交运行期按名查（方向安全，绝不猜 0）。
    ///
    /// 语义注意：关键字表是**进程级一次**装配（expr.rs:23-28 的 OnceLock，与 rustcompile 的
    /// 契约同源）。设备进程只服务一份语料，故首次装配即终态；若同一进程要换语料，需要先重开
    /// 进程（TODO(verify)：给 expr.rs 加可替换的会话表，属下一批文件面）。
    pub keyword_csv_dir: Option<String>,
    /// base 侧形参默认值（BootMetadata param-defaults 段的投影，D 项）。
    ///
    /// 键 = 大写函数键，值 = 与形参等长的位表（None = 该位无可注入默认值）。注入后
    /// padOmittedArgs 会把省略位补成字面量（与 PC 全量编译同向）；整表为空时才会触发
    /// I6-④ 的「省略实参 = 静默错值」硬拒（见出口闸）。
    pub base_param_defaults: Vec<(String, Vec<Option<PatchLiteral>>)>,
    /// base 侧全局变量声明（BootMetadata global-dims 段的投影，C 项）。
    ///
    /// 设备端没有语料可扫，补丁源里引用 base 全局（M_CFLAG / 角色口上变量 / K53_…）只能靠
    /// 这张表进宽松符号表；不注入则那些语句会被记成 unsupported（本模块出口前 fail-closed）。
    pub base_globals: Vec<PatchBaseGlobal>,
    /// base 侧私有 #DIM REF 形参名（BootMetadata.privateDims 的 REF 位投影，
    /// PatchCompiler.kt:501-508）：键 = base 函数键（大写），值 = REF 名（大写）。
    pub ref_private_dims: Vec<(String, Vec<String>)>,
    /// 同名函数重复定义的告警门（原版 Config.WarnNormalFunctionOverloading，PatchCompiler.kt:190）：
    /// 缺省 true = 保住既有设备行为。
    pub warn_normal_function_overloading: bool,
}

impl PatchCompileRequest {
    /// 最小请求（基线计数与 base 函数表留空）。warn_normal_function_overloading 按 Kotlin 缺省置 true。
    pub fn new(
        sources: Vec<PatchSourceFile>,
        base_counts: PatchBaseCounts,
        entry_function: impl Into<String>,
    ) -> Self {
        PatchCompileRequest {
            sources,
            base_counts,
            base_functions: Vec::new(),
            entry_function: entry_function.into(),
            rename_dic: Vec::new(),
            macros: Vec::new(),
            ref_private_dims: Vec::new(),
            base_globals: Vec::new(),
            base_param_defaults: Vec::new(),
            keyword_csv_dir: None,
            warn_normal_function_overloading: true,
        }
    }
}

impl Default for PatchCompileRequest {
    fn default() -> Self {
        PatchCompileRequest::new(Vec::new(), PatchBaseCounts::default(), String::new())
    }
}

/// 补丁函数的编译产物（Kotlin FuncMeta 的对等读数，PatchCompiler.kt:962-998）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PatchFunctionRecord {
    /// 绝对函数下标（base.function_count + 段内下标）。
    pub index: i32,
    /// Program 函数名（事件成员 = 事件名#绝对下标，PatchCompiler.kt:781-782；合成入口 = 裸事件名）。
    pub name: String,
    /// FuncMeta 键（大写归一的裸函数名；事件成员 = 裸事件名，PatchCompiler.kt:974）。
    pub key: String,
    pub arity: i32,
    pub slot_count: i32,
    /// 绝对入口 pc（base.instruction_count + 段内 pc）。
    pub entry_pc: i32,
    /// 定位串（文件:行号，1 基；合成事件入口为 ·event-entry·）。
    pub position: String,
    /// 事件成员位（Symbols.isEventLabelName，合成入口恒 false）。
    pub is_event: bool,
}

/// 补丁产物的计数面：段内条数 + 绝对计数（Kotlin PatchHeader.headerOf 的取数口径，
/// PatchCompiler.kt:1374-1392：patch-* 五项 = 绝对计数 - base 计数）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PatchCounts {
    /// 本段指令条数（program.code.len()）。
    pub instruction_count: u32,
    /// 本段函数表条数（含合成事件入口）。
    pub function_count: u32,
    pub statement_count: u32,
    pub string_count: u32,
    pub long_count: u32,
    pub expr_count: u32,
}

impl PatchCounts {
    /// 绝对口径：base + 本段（补丁段拼在 base 之后，PatchCompiler.kt:1383-1387）。
    pub fn absolute(&self, base: &PatchBaseCounts) -> PatchCounts {
        PatchCounts {
            instruction_count: base.instruction_count + self.instruction_count,
            function_count: base.function_count + self.function_count,
            statement_count: base.statement_count + self.statement_count,
            string_count: base.string_count + self.string_count,
            long_count: base.long_count + self.long_count,
            expr_count: base.expr_count + self.expr_count,
        }
    }
}

/// 编译产物：补丁段的内嵌 .erbc 字节 + 装配面需要的全部追加读数。
///
/// 四件套映射（PatchArtifacts / ErbModuleContainer 的写侧输入）：
/// - erbc：补丁体（= 完整合法 .erbc 容器，下标是绝对口径）；
/// - stmt_idx：program.stmt.idx 侧车（段 3 偏移表 + 记录区 CRC）；
/// - counts + base_counts：补丁头六个 base-* 与五个 patch-* 字段的唯一取数面；
/// - functions：function-metas 可选段（方法位 / 返回通道 / #LOCALSIZE 族）的补丁窗口读数。
///
/// .meta 侧车不产：补丁没有 program.meta（Kotlin 的 functionMetas 直接进补丁头可选段，
/// PatchCompiler.kt:1394-1440）。
///
/// ## pc 口径（本产物与 Kotlin 补丁体的唯一差异面，消费方必读）
///
/// - **池下标与 _CALL 目标 = 绝对**（与 Kotlin 一致）：串 / 常量 / 表达式 / 语句池槽已按六基线
///   平移（步骤 9），_CALL.a 直接是 base 绝对下标或 base.function_count + 段内下标；
/// - **pc = 段内**（与 Kotlin 不同）：函数 entryPc / $标签 pc / 段 7 调用点 pc 都从本段 0 起算，
///   绝对 pc = 段内 pc + base_counts.instruction_count。原因是 Rust 的 ir::Program 只做单段
///   （ir.rs:18-23 明写「只做单段全 0 基线」）且 encode 按 [0, code.len()) 判界（ir.rs:990-1015），
///   容器里放绝对 pc 会被写侧当场拒绝。函数记录里的 entry_pc 字段已给**绝对**值，
///   消费方拼接时按它 + 段内 pc 换算即可（装载侧本来就要按 base 平移 pc）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PatchCompileOutput {
    pub erbc: Vec<u8>,
    pub stmt_idx: Vec<u8>,
    pub base_counts: PatchBaseCounts,
    pub counts: PatchCounts,
    pub functions: Vec<PatchFunctionRecord>,
    /// 实际生效的入口名（定位信息，无运行语义；Kotlin PatchResult.entryFunction）。
    pub entry_function: String,
    /// 解析期非致命告警（level 1 语义，不参与成败判定）。
    pub parse_warnings: Vec<String>,
    /// 补丁函数真实签名指纹（Kotlin PatchResult.signatures 的对等物）。
    ///
    /// 键 = 大写函数键，值 = SHA-256 十六进制小写（规范串的指纹）。渲染与指纹都走
    /// rusera-vm-patch::signature_render（与内核读侧同一份算法，契约 §1.4 编译器同源）。
    /// 覆盖路径拿**补丁自己的**签名去比 base 指纹（不是抄 base 签名来绕过 ABI 闸）。
    pub signatures: std::collections::BTreeMap<String, String>,
    /// 规范串原文（键同上）——**诊断 / 对拍用**：指纹不等时先比这里，能直接看出是哪一位
    /// 形参的类型码 / 默认值 / REF / 维度分叉（Kotlin 侧同值在 SignatureExport.export 的中间态）。
    pub signature_canonicals: std::collections::BTreeMap<String, String>,
    /// 未解析的静态 _CALL 目标（补丁函数表与 base 函数表都没有该键）。
    pub unresolved_calls: Vec<String>,
    /// 指向 base 函数的静态调用点：(段内 pc, base 绝对下标, 大写函数名)。
    ///
    /// 补丁体里这些站点的 _CALL.a 写 -1（零基线容器不能表达 base 绝对下标，ir.rs 只做单段），
    /// 目标身份只在这张表里。装载 / 链接侧要么按本表把 a 改成 base 绝对下标（Kotlin 补丁头的
    /// 绝对窗口口径），要么按 import 表解析（ERBM 零基线口径）。空表 = 没有调用 base 的站点。
    pub base_calls: Vec<(i32, i32, String)>,
}

impl PatchCompileOutput {
    /// 绝对计数（含 base）。
    pub fn absolute_counts(&self) -> PatchCounts {
        self.counts.absolute(&self.base_counts)
    }

    /// 签名段文本（`signatures N` + 连续 `signature KEY <canonical>`，与 `program.meta` 尾部同格式）。
    ///
    /// H 项：段格式的唯一实现在 `meta_build::signature_section`（键按 UTF-16 码元序排序、
    /// 空表不写段头），补丁侧只做组装 —— 禁止第二份段渲染器。
    pub fn signature_section(&self) -> String {
        let rows: Vec<(String, String)> = self
            .signature_canonicals
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        crate::meta_build::signature_section(&rows)
    }
}

/// 补丁编译失败（Kotlin PatchCompiler.PatchCompileException 的对等物，PatchCompiler.kt:223）。
///
/// 消息面与 Kotlin 逐句对齐（同一份文案由导出链翻译上屏），故以 Display 承载原文而非枚举串。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PatchCompileError {
    /// 补丁源为空（Kotlin require(sources.isNotEmpty())，PatchCompiler.kt:471）。
    EmptySources,
    /// 入口函数名为空（PatchCompiler.kt:472）。
    EmptyEntry,
    /// 源里没有任何 @函数（PatchCompiler.kt:523）或全部函数逐个作废（:738）。
    NoFunctions { detail: String },
    /// 源相对路径非法（空 / 绝对 / 含 ..）—— 物化期拒绝，不落到临时目录之外。
    BadSourcePath { rel_path: String },
    /// 调用 base 函数省略了实参，而 base 侧没有 param-defaults 段（I6-④）。
    ///
    /// Kotlin PatchCompiler.kt:904-960：全量编译会补位、补丁不会 ⇒ 同一行 ERB 两种行为
    /// = 静默错值。这里 fail-closed 拒编并点名调用方与被调。
    OmittedBaseArgs { detail: String },
    /// 有语句没接上（未支持族 / 不量形态）：产物会**静默少代码**，故出口前拒编。
    ///
    /// 与全量链的 fail_closed_on_uncovered 同判据（rustcompile.rs:1464-1527）。补丁源的
    /// 语句多数引用 base 侧全局变量，缺符号表注入时正是从这条门暴露出来（见模块头差异表）。
    Uncovered { detail: String },
    /// 前端解析 / 词法失败（family::collect_jobs_with_options 的 Err）。
    Parse(String),
    /// 发射 / 归并 / 平移失败。
    Emit(String),
    /// 容器收尾失败（CodeBuilder::build）。
    Build(String),
    /// 容器编码失败（Program::encode）。
    Encode(String),
    /// 段 3 侧车编码失败（sidecars::stmt_idx_from_program）。
    StmtIdx(String),
    /// 语义表装载失败（跨语言 TSV）。
    Tables(String),
}

impl PatchCompileError {
    /// 上屏文案（与 Kotlin 同句；导出链按本串翻译 / 透传）。
    pub fn message(&self) -> String {
        match self {
            PatchCompileError::EmptySources => "补丁源为空：至少要有一个 ERB 文件".to_string(),
            PatchCompileError::EmptyEntry => "entry-function 不能为空".to_string(),
            PatchCompileError::NoFunctions { detail } => detail.clone(),
            PatchCompileError::BadSourcePath { rel_path } => format!(
                "补丁源相对路径非法（不许为空 / 绝对 / 含 ..）：{rel_path:?}"
            ),
            PatchCompileError::Uncovered { detail } => detail.clone(),
            PatchCompileError::OmittedBaseArgs { detail } => detail.clone(),
            PatchCompileError::Parse(e) => e.clone(),
            PatchCompileError::Emit(e) => e.clone(),
            PatchCompileError::Build(e) => format!("补丁段收尾失败（CodeBuilder.build）：{e}"),
            PatchCompileError::Encode(e) => format!("补丁体编码失败（Program.encode）：{e}"),
            PatchCompileError::StmtIdx(e) => format!("补丁段 3 侧车编码失败：{e}"),
            PatchCompileError::Tables(e) => format!("跨语言语义表装载失败：{e}"),
        }
    }
}

impl std::fmt::Display for PatchCompileError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message())
    }
}

impl std::error::Error for PatchCompileError {}


/// 编译一个补丁包：输出补丁 erbc 四件套里本层能产的两件（program.erbc / program.stmt.idx）
/// 与补丁头的全部取数面（六个 base-* 读 base_counts，五个 patch-* = counts）。
pub fn compile_patch(req: &PatchCompileRequest) -> Result<PatchCompileOutput, PatchCompileError> {
    // ---- 步骤 0：require 面（Kotlin compileLocked 头两行，PatchCompiler.kt:471-472）----
    if req.sources.is_empty() {
        return Err(PatchCompileError::EmptySources);
    }
    if req.entry_function.trim().is_empty() {
        return Err(PatchCompileError::EmptyEntry);
    }
    let fts = FunctionTables::from_tsv(FUNCODES_TSV).map_err(PatchCompileError::Tables)?;
    let ops = OpcodeTable::from_tsv(OPCODES_TSV).map_err(PatchCompileError::Tables)?;

    // ---- 步骤 0.5：关键字名表注入（C 项补；None = 不装，保持 KeywordIndexArg）----
    // 会话层装配（G 项）：作用域结束自动恢复上一层，多个补丁编译互不污染；
    // 不再写环境层（那是全量编译链的兼容面，首次胜出，长驻进程不该碰）。
    //
    // 表内容 = 系统槽（CSV/`.als`，来自 keyword_csv_dir）+ ERD 用户变量表（I 项：补丁源里自带的
    // `.erd` / `*.csv`，内存源扫描）。两者都为空 ⇒ 不装会话（= 全部不折，旧行为）。
    let erd_sources: Vec<(String, Vec<u8>)> = req
        .sources
        .iter()
        .filter(|s| {
            let l = s.rel_path.to_ascii_lowercase();
            l.ends_with(".erd") || l.ends_with(".csv")
        })
        .map(|s| {
            (
                normalize_rel(&s.rel_path).unwrap_or_else(|| s.rel_path.clone()),
                s.text.clone().into_bytes(),
            )
        })
        .collect();
    let needs_kw = req.keyword_csv_dir.is_some() || !erd_sources.is_empty();
    let _kw_session = if needs_kw {
        let mut kt = match req.keyword_csv_dir.as_deref() {
            Some(dir) => crate::keywords::KeywordTables::load(std::path::Path::new(dir)),
            None => crate::keywords::KeywordTables::empty(),
        };
        if !erd_sources.is_empty() {
            kt.load_erd_from_sources(&erd_sources);
        }
        Some(crate::expr::install_owned(kt))
    } else {
        None
    };

    // ---- 步骤 1：内存源直接进全量同一条前端（family::collect_jobs_from_memory）----
    // 不落盘、不 walk、不依赖 ja-JP 冻结键表：rel 原样进诊断面（B 项）。
    let mut rels: Vec<String> = Vec::with_capacity(req.sources.len());
    let mut mem: Vec<family::MemorySource> = Vec::with_capacity(req.sources.len());
    let mut text_by_rel: HashMap<String, String> = HashMap::new();
    for s in &req.sources {
        let rel = normalize_rel(&s.rel_path).ok_or_else(|| PatchCompileError::BadSourcePath {
            rel_path: s.rel_path.clone(),
        })?;
        rels.push(rel.clone());
        text_by_rel.insert(rel.clone(), s.text.clone());
        mem.push(family::MemorySource::new(rel, s.text.clone().into_bytes()));
    }
    let cfg = lexer_config(&req.macros);
    // 替换名按长键优先（family::load_rename_dic 的同一口径：避免短键吃掉长键边界）。
    let mut rename = req.rename_dic.clone();
    rename.sort_by_key(|(k, _)| std::cmp::Reverse(k.chars().count()));
    // base 侧全局声明（C 项）：注入后补丁源里的 base 全局不再落 unsupported。
    let external_decls: Vec<(String, crate::expr::OperandType, i32, bool, bool)> =
        req.base_globals.iter().map(|g| g.as_decl()).collect();
    let outcome = family::collect_jobs_from_memory_with_decls(
        &mem,
        &fts,
        &ops,
        &cfg,
        &rename,
        &external_decls,
    )
    .map_err(PatchCompileError::Parse)?;
    let mut warnings: Vec<String> = Vec::new();
    for f in &outcome.failures {
        warnings.push(format!("{}:{} 解析失败：{}", f.file, f.line + 1, f.message));
    }
    // 未接族 / 不量语句 fail-closed：emit 会把它们静默丢掉（family.rs 的 unsupported 计数），
    // 补丁少掉几行没人知道 —— 与「禁静默错值」同族，出口前拒编并点名函数。
    fail_closed_on_uncovered(&outcome.units)?;
    if outcome.units.is_empty() {
        let first = outcome
            .failures
            .first()
            .map(|f| format!("{}:{} {}", f.file, f.line + 1, f.message))
            .unwrap_or_else(|| "无".to_string());
        return Err(PatchCompileError::NoFunctions {
            detail: format!(
                "补丁源里没有任何 @函数定义（{} 条解析失败，首条：{}）",
                outcome.failures.len(),
                first
            ),
        });
    }

    // ---- 步骤 2：包内同名 = 后定义者生效（Kotlin prescan 的 heads.put 覆盖语义，
    //      PatchCompiler.kt:1119-1136）：位置取首次出现，内容取最后定义。 ----
    let mut order: Vec<String> = Vec::new();
    let mut winner: HashMap<String, usize> = HashMap::new();
    for (i, u) in outcome.units.iter().enumerate() {
        let key = u.name.clone();
        match winner.get(&key).copied() {
            Some(old) => {
                if req.warn_normal_function_overloading
                    && !crate::symbols_native::is_event_label_name(&key)
                {
                    let prev = &outcome.units[old];
                    let now = &outcome.units[i];
                    warnings.push(format!(
                        "函数 {} 重复定义，后定义者生效：{}:{} 覆盖 {}:{}（原版对同名函数覆盖只告警不拒绝，spec: LabelDictionary.cs:107-113 + ConfigData.cs:99）",
                        key,
                        now.file,
                        now.line + 1,
                        prev.file,
                        prev.line + 1
                    ));
                }
                winner.insert(key, i);
            }
            None => {
                order.push(key.clone());
                winner.insert(key, i);
            }
        }
    }

    // ---- 步骤 3：入口解析 + 回退（Kotlin 步骤 11.5 / 12，PatchCompiler.kt:879-894）----
    let entry_key = uppercase(&req.entry_function);
    let effective_entry = if winner.contains_key(&entry_key) {
        entry_key.clone()
    } else {
        let fallback = order.first().cloned().unwrap_or_default();
        warnings.push(format!(
            "入口函数 {} 不在编译出的补丁函数里（整段被 [SKIPSTART]/[IF 宏] 包住，或预扫与编译器的宏表判定不同源）；改用装载序首个函数 {} 作定位用入口（entry-function 无运行语义，不影响执行）",
            req.entry_function, fallback
        ));
        fallback
    };

    // ---- 步骤 4：base 函数表（同键取最后一条 = 装载序胜者，PatchCompiler.kt:497-498）----
    let mut base_index: HashMap<String, i32> = HashMap::new();
    for f in &req.base_functions {
        base_index.insert(uppercase(&f.key), f.index);
    }

    // ---- 步骤 5：逐函数发射（段内 pc / 四池归并 / 函数与标签声明）----
    // 编译期函数全集 = base 函数名 + 本段函数名（Kotlin compiledKeys，PatchCompiler.kt:753-755）。
    // 缺了 base 侧名字，静态 CALL 到 base 函数会走「没有找到指定的函数」的 THROW 哨兵
    // （family.rs:7349-7362 的 knows 判据）—— 那正是 Kotlin externalFunctionIndex 要挡住的分叉。
    let calls = merged_calls(&outcome.units, &req.base_functions, &req.base_param_defaults);
    // 全局 `#DIM`（.erh 面）走内存扫描（与 collect_jobs_from_memory 内部同一判据）。
    let decl_pairs: Vec<(String, Vec<u8>)> =
        mem.iter().map(|m| (m.rel.clone(), m.bytes.clone())).collect();
    let mut decls_scan = DeclTypes::scan_from_sources(&decl_pairs);
    if !external_decls.is_empty() {
        decls_scan.merge_external_decls(&external_decls);
    }
    let decls = std::sync::Arc::new(decls_scan);

    let mut cb = CodeBuilder::new();
    let instr_base = req.base_counts.instruction_count as i32;
    let fn_base = req.base_counts.function_count as i32;
    let mut records: Vec<PatchFunctionRecord> = Vec::new();
    let mut patch_index: HashMap<String, i32> = HashMap::new();
    let mut pending_calls: Vec<(i32, String)> = Vec::new();
    let mut ref_names: HashMap<String, Vec<String>> = HashMap::new();
    let mut ref_param_names: HashMap<String, Vec<String>> = HashMap::new();
    let mut ref_sites: Vec<family::RefArgSite> = Vec::new();
    let mut event_members: Vec<(String, i32)> = Vec::new();
    // 签名源（按装载序）：最后统一 render + fingerprint（BTreeMap 按键排序落盘，确定性）。
    let mut sig_sources: Vec<(String, rusera_vm_patch::w25_l5_base_signature_catalog::Signature)> =
        Vec::new();

    for (slot, key) in order.iter().enumerate() {
        let u = &outcome.units[winner[key]];
        let is_event = crate::symbols_native::is_event_label_name(key);
        // pc 口径：全部**段内**（数组下标）。绝对 pc = 段内 + base.instruction_count，由
        // 记录面（PatchFunctionRecord.entry_pc）与装载/链接侧换算，容器里不烘 base
        // （ir.rs:18-23 只做单段）。
        let unit_pc = cb.here();
        let (mut preds, labels, next_temp, unit_refs, pools) =
            family::emit_unit_at(u, &ops, &calls, &decls, &mut cb, 0)
                .map_err(|e| PatchCompileError::Emit(format!("{} 发射失败：{e}", key)))?;
        // 四池归并（与 family::emit_unit 的归并段逐行同款：串 / 常量按值去重、语句身份追加、
        // 表达式先串后节点再根）。归并后指令里的池槽是「本段全局」下标。
        let sc = pools.strings.commit(&mut cb);
        let cc = pools.constants.commit(&mut cb);
        let sa = pools.stmt_arena.commit(&mut cb);
        let smaps = StmtMaps { string: &sa.string, node: &sa.node };
        let tc = pools
            .statements
            .commit_relinked(&mut cb, &smaps)
            .map_err(|e| PatchCompileError::Emit(format!("{} 段 3 归并失败：{e}", key)))?;
        let ec = pools.expr.commit(&mut cb);
        let maps = PoolMaps {
            string: &sc.map,
            constant: &cc.map,
            statement: &tc.map,
            expr: &ec.root,
        };
        shard_relocation::relink_pool_slots(&mut preds, &maps)
            .map_err(|e| PatchCompileError::Emit(format!("{} 池槽重定位失败：{e}", key)))?;

        // 指令搬进全局 builder（等价于逐条 emit，走一次 append），同时记 _CALL 站点。
        let mut code = Vec::with_capacity(preds.len());
        let mut line_tab = Vec::with_capacity(preds.len());
        for (i, p) in preds.iter().enumerate() {
            code.push(p.inst);
            line_tab.push(p.line);
            if let Some(target) = &p.target {
                pending_calls.push((unit_pc + i as i32, target.clone()));
            }
        }
        cb.append_code(code, line_tab);

        // 函数名：事件成员 = 事件名#绝对下标（CorpusCompile.kt:474 同款形状；事件名本身留给合成
        // 入口，CodeBuilder 对同名 declareFunction 有 require 闸）。
        let program_name = if is_event {
            format!("{}#{}", key, fn_base + slot as i32)
        } else {
            key.clone()
        };
        let arity = u.arity;
        let slot_count = arity.max(next_temp as i32);
        let pnames = label_param_names(&text_by_rel, &u.file, &u.name, u.line);
        // 签名（Kotlin 步骤 9.5，PatchCompiler.kt:1000-1043）：形参项原文 + 逐位默认值 +
        // 返回通道三态；事件成员同样入表（Kotlin slices 含事件成员，键 = 裸事件名）。
        if let Some(sig) = function_signature(u, text_by_rel.get(&u.file), &pnames) {
            sig_sources.push((key.clone(), sig));
        }
        if u.local_refs.is_empty() {
            // 与 DimSpecLayout.refParamNamesOf 同口径：胜者无私有 REF 声明则不参与 REF 回填。
            ref_names.remove(key);
        } else {
            ref_names.insert(key.clone(), u.local_refs.iter().map(|n| uppercase(n)).collect());
        }
        if !pnames.is_empty() {
            ref_param_names.insert(key.clone(), pnames.clone());
        }
        let fn_idx = cb
            .declare_function(&program_name, unit_pc, arity, slot_count, pnames)
            .map_err(|e| PatchCompileError::Emit(format!("声明函数 {program_name} 失败：{e}")))?;
        for (lname, lpc) in &labels {
            cb.declare_label(fn_idx, lname, unit_pc + *lpc).map_err(|e| {
                PatchCompileError::Emit(format!("声明标签 {program_name}/{lname} 失败：{e}"))
            })?;
        }
        patch_index.insert(key.clone(), fn_idx as i32);
        if is_event {
            event_members.push((key.clone(), fn_idx as i32));
        }
        records.push(PatchFunctionRecord {
            index: fn_base + fn_idx as i32,
            name: program_name,
            key: key.clone(),
            arity,
            slot_count,
            entry_pc: instr_base + unit_pc,
            position: format!("{}:{}", u.file, u.line + 1),
            is_event,
        });
        ref_sites.extend(unit_refs);
    }

    // ---- 步骤 6：合成事件入口（Kotlin 步骤 11.5，PatchCompiler.kt:850-878）----
    // 每个「补丁定义了成员的」事件名编一个 0 参入口（Program 名 = 裸事件名、isEvent = false）：
    // 先 _CALL base 同名合成入口（下标 = baseIndexByName 的最后一条），再 _CALL 补丁成员，_RET 收尾。
    let call_op = ops
        .opcode_index("_CALL")
        .ok_or_else(|| PatchCompileError::Emit("指令表缺 _CALL".to_string()))?;
    let ret_op = ops
        .opcode_index("_RET")
        .ok_or_else(|| PatchCompileError::Emit("指令表缺 _RET".to_string()))?;
    // 零基线容器口径：base 入口写 -1 并进 base_calls，成员写段内下标（同步骤 8 的三分）。
    let mut base_calls: Vec<(i32, i32, String)> = Vec::new();
    for (event_key, member_local) in &event_members {
        let entry_pc = cb.here();
        if let Some(&base_entry) = base_index.get(event_key) {
            let pc = cb.emit(call_op, -1, 0, crate::ir::NONE, -1);
            base_calls.push((pc, base_entry, event_key.clone()));
        }
        cb.emit(call_op, *member_local, 0, crate::ir::NONE, -1);
        cb.emit(ret_op, crate::ir::NONE, 0, 0, -1);
        let idx = cb
            .declare_function(event_key, entry_pc, 0, 0, Vec::new())
            .map_err(|e| PatchCompileError::Emit(format!("声明事件入口 {event_key} 失败：{e}")))?;
        cb.set_function_slots(idx, 0)
            .map_err(|e| PatchCompileError::Emit(format!("设置事件入口槽失败：{e}")))?;
        records.push(PatchFunctionRecord {
            index: fn_base + idx as i32,
            name: event_key.clone(),
            key: event_key.clone(),
            arity: 0,
            slot_count: 0,
            entry_pc: instr_base + entry_pc,
            position: "·event-entry·".to_string(),
            is_event: false,
        });
    }

    // ---- 步骤 7：REF 形参位回填（patchRefArgEvals，ErbProgramCompiler.kt:665-690）----
    let mut merged_ref_names: HashMap<String, Vec<String>> = HashMap::new();
    for (k, v) in &req.ref_private_dims {
        merged_ref_names.insert(uppercase(k), v.iter().map(|n| uppercase(n)).collect());
    }
    for (k, v) in &ref_names {
        merged_ref_names.insert(k.clone(), v.clone());
    }
    if !ref_sites.is_empty() {
        family::patch_ref_arg_evals(&mut cb, &ref_sites, &merged_ref_names, &ref_param_names)
            .map_err(|e| PatchCompileError::Emit(format!("patchRefArgEvals: {e}")))?;
    }

    // ---- 步骤 8：静态 _CALL 目标名 -> 函数表下标回填（三分语义见模块头）----
    //
    // 零基线容器口径（ir.rs:18-23 明写只做单段全 0 基线）：补丁函数给段内下标；base 函数给
    // -1 并把 (pc, base 绝对下标, 名字) 记进 base_calls —— 绝对窗口的换算属装载 / 链接侧
    // （补丁头六个 base-* 字段 + 本表就是全部换算输入）。
    let mut unresolved: Vec<String> = Vec::new();
    for (pc, target) in &pending_calls {
        let key = uppercase(target);
        let raw = match (patch_index.get(&key), base_index.get(&key)) {
            (Some(local), _) => *local,
            (None, Some(&base)) => {
                base_calls.push((*pc, base, key.clone()));
                -1
            }
            (None, None) => {
                if !unresolved.iter().any(|k| k == &key) {
                    unresolved.push(key.clone());
                }
                -1
            }
        };
        cb.patch(*pc, 1, raw)
            .map_err(|e| PatchCompileError::Emit(format!("回填 _CALL@{pc} 失败：{e}")))?;
    }

    // ---- 步骤 8.5：I6-④ 空 base 侧车 + base 目标省略实参 → 拒编（Kotlin 步骤 12，:904-960）----
    //
    // 判据：base 侧完全没有 param-defaults 段（无法编译期补位）时，任何「调用 base 函数且实参
    // 位数 < 该函数形参数」或「存在 present=false 的残位」都是静默错值 —— PC 全量编译会补上，
    // 补丁不会。注入了默认值（base_param_defaults 非空）时不拒：省略位已由 padOmittedArgs 补齐。
    if req.base_param_defaults.is_empty() {
        let mut arg_count: HashMap<&str, i32> = HashMap::new();
        for f in &req.base_functions {
            arg_count.insert(f.key.as_str(), f.arity);
        }
        let sites = cb.call_args_snapshot().to_vec();
        for (pc, target) in &pending_calls {
            let Some(arity) = arg_count.get(target.as_str()).copied() else { continue };
            if arity <= 0 {
                continue;
            }
            // 零实参调用在段 7 不登记站点（空表直接 return）⇒ 找不到站点 = 实参数 0。
            let site = sites.iter().find(|s| s.pc == *pc as u32);
            let present = site.map(|s| s.args.len() as i32).unwrap_or(0);
            let missing = site.and_then(|s| s.args.iter().position(|a| !a.present));
            let omitted = present < arity || missing.is_some();
            if !omitted {
                continue;
            }
            let pos = missing
                .map(|i| format!("，第 {} 位无默认值", i + 1))
                .unwrap_or_default();
            return Err(PatchCompileError::OmittedBaseArgs {
                detail: format!(
                    "补丁调用 base 函数 {} 省略了实参{pos}，而本侧车没有 param-defaults 段",
                    target
                ),
            });
        }
    }
    // ---- 步骤 10：收尾与编码 ----
    let entry_idx = patch_index.get(&effective_entry).copied().unwrap_or(0).max(0) as u32;
    let program = cb.build(entry_idx).map_err(PatchCompileError::Build)?;
    // 产物约定自检（零基线：pc / 池槽全是段内下标），出口前 fail-closed。
    assert_zero_base(&program).map_err(PatchCompileError::Emit)?;
    let erbc = program.encode().map_err(PatchCompileError::Encode)?;
    let stmt_idx =
        crate::sidecars::stmt_idx_from_program(&program).map_err(PatchCompileError::StmtIdx)?;
    let counts = PatchCounts {
        instruction_count: program.code.len() as u32,
        function_count: program.functions.len() as u32,
        statement_count: program.stmts.as_ref().map(|s| s.stmts.len()).unwrap_or(0) as u32,
        string_count: program.strings.len() as u32,
        long_count: program.constants.len() as u32,
        expr_count: program.exprs.as_ref().map(|p| p.roots.len()).unwrap_or(0) as u32,
    };
    Ok(PatchCompileOutput {
        erbc,
        stmt_idx,
        base_counts: req.base_counts,
        counts,
        functions: records,
        entry_function: effective_entry,
        parse_warnings: warnings,
        signature_canonicals: rusera_vm_patch::signature_render::export(&sig_sources),
        signatures: rusera_vm_patch::signature_render::export(&sig_sources)
            .into_iter()
            .map(|(k, canonical)| (k, sha256_hex(&canonical)))
            .collect(),
        unresolved_calls: unresolved,
        base_calls,
    })
}

/// 未接族 / 不量语句的 fail-closed 门（与全量链 rustcompile.rs:1464-1527 同判据）。
///
/// 补丁源的语句大量引用 base 侧全局变量 / 方法；缺符号表注入时 family 会把它们记进
/// Unit.unsupported / Unit.form_skips 并在 emit 期跳过 —— 产物会**静默少代码**。这里拒编并
/// 列出前若干个函数与计数，让「缺哪一面」在编译期就可见（而不是运行时行为诡异）。
fn fail_closed_on_uncovered(units: &[family::Unit]) -> Result<(), PatchCompileError> {
    let mut bad: Vec<String> = Vec::new();
    let mut unsupported = 0usize;
    let mut form_skips = 0usize;
    for u in units {
        if u.unsupported == 0 && u.form_skips == 0 {
            continue;
        }
        unsupported += u.unsupported;
        form_skips += u.form_skips;
        if bad.len() < 20 {
            bad.push(format!(
                "@{}（{}:{}，未支持 {} 条 / 不量 {} 条；分布 {:?}）",
                u.name,
                u.file,
                u.line + 1,
                u.unsupported,
                u.form_skips,
                u.classes
            ));
        }
    }
    if unsupported == 0 && form_skips == 0 {
        return Ok(());
    }
    Err(PatchCompileError::Uncovered {
        detail: format!(
            "补丁源里有语句没接上（未支持 {unsupported} 条 / 不量 {form_skips} 条），拒编以免产物静默少代码：{}",
            bad.join("；")
        ),
    })
}

/// 校验段内池槽的判界口径与本模块的产物约定是否一致（自检用，不参与产物）。
///
/// 为什么要有这条：Rust 的 ir::Program 只做单段（ir.rs:18-23），encode 按 [0, 段内条数) 判界
/// （ir.rs:990-1035）。故本模块的容器一律**零基线**：池槽 / pc 全是段内下标，绝对窗口的换算
/// 全部交给装载 / 链接侧（补丁头六个 base-* + base_calls 表）。谁把 base 再加一遍，这里先炸。
pub fn assert_zero_base(program: &crate::ir::Program<'_>) -> Result<(), String> {
    let n = program.code.len() as i32;
    for f in &program.functions {
        if f.entry_pc < 0 || f.entry_pc >= n {
            return Err(format!("函数 {} 的 entryPc={} 不在段内区间 [0,{n})", f.name, f.entry_pc));
        }
        for (name, pc) in &f.labels {
            if *pc < 0 || *pc >= n {
                return Err(format!("函数 {} 的标签 ${name} pc={pc} 不在段内区间 [0,{n})", f.name));
            }
        }
    }
    for site in &program.call_args {
        if site.pc as i32 >= n {
            return Err(format!("调用点 pc={} 不在段内区间 [0,{n})", site.pc));
        }
    }
    Ok(())
}

/// 编译期函数全集：本段单元 + base 侧函数的**合成单元**（只为喂发射器的 known / arity / 方法三桶）。
///
/// 为什么造合成单元而不是改 family：Calls 的字段私有、只有 from_units 一个公开构造面
/// （family.rs:4145-4177 / :4230-4266）。Kotlin 侧的 compiledKeys 同样是「base 键 ∪ 本段键」
/// 一张名字集合（PatchCompiler.kt:753-755），合成单元与它语义等价，且不改别人的文件。
fn merged_calls(
    units: &[family::Unit],
    base: &[PatchBaseFunction],
    base_defaults: &[(String, Vec<Option<PatchLiteral>>)],
) -> Calls {
    let defaults_by_key: HashMap<String, &Vec<Option<PatchLiteral>>> = base_defaults
        .iter()
        .map(|(k, v)| (uppercase(k), v))
        .collect();
    let mut all: Vec<family::Unit> = units.to_vec();
    let mut seen: std::collections::HashSet<String> =
        units.iter().map(|u| uppercase(&u.name)).collect();
    for f in base {
        let key = uppercase(&f.key);
        if !seen.insert(key.clone()) {
            continue;
        }
        all.push(synthetic_base_unit(&key, f, defaults_by_key.get(&key).copied()));
    }
    Calls::from_units(&all)
}

/// base 函数的合成 Unit：只有名字 / 形参数 / 返回通道三样，无体、无默认值、无局部声明。
///
/// 空体保证 inline 形状表不会被伪造（inline_shape_of 只看体形状，family.rs:4245-4247）；
/// defaults 留空则 padOmittedArgs 不补位（base 侧 param-defaults 未注入，见模块头差异表）。
fn synthetic_base_unit(
    key: &str,
    f: &PatchBaseFunction,
    defaults: Option<&Vec<Option<PatchLiteral>>>,
) -> family::Unit {
    let defaults: Vec<Option<crate::expr::Expr>> = defaults
        .map(|row| row.iter().map(|d| d.as_ref().map(PatchLiteral::to_expr)).collect())
        .unwrap_or_default();
    let (is_method, returns_str, returns_float) = match f.method {
        PatchBaseMethod::NonMethod => (false, false, false),
        PatchBaseMethod::Int => (true, false, false),
        PatchBaseMethod::Str => (true, true, false),
        PatchBaseMethod::Float => (true, false, true),
    };
    family::Unit {
        name: key.to_string(),
        file: String::new(),
        arity: f.arity,
        defaults,
        is_method,
        is_only: false,
        is_pri: false,
        is_later: false,
        returns_float,
        returns_str,
        line: 0,
        stmts: Vec::new(),
        unsupported: 0,
        form_skips: 0,
        local_vars: HashMap::new(),
        local_refs: Vec::new(),
        classes: HashMap::new(),
        case_fails: Vec::new(),
        param_errors: Vec::new(),
    }
}

/// 词法配置：与 Kotlin PatchCompiler.kt:492 逐字段同口径（宏表 + 大小写不敏感查表 + 其余出厂默认）。
fn lexer_config(macros: &[(String, String)]) -> LexerConfig {
    let mut cfg = LexerConfig::default();
    if !macros.is_empty() {
        let mut map = std::collections::BTreeMap::new();
        for (k, v) in macros {
            map.insert(uppercase(k), v.clone());
        }
        cfg.macros = std::sync::Arc::new(map);
        cfg.macro_ignore_case = true;
    }
    cfg
}

/// Kotlin String.uppercase()（Locale.ROOT）口径 —— 键面必须同源，否则函数查找与写盘序都会分叉
/// （java_unicode_upper.rs 模块头：JDK 17 与 rustc 的 95 行差异）。
fn uppercase(s: &str) -> String {
    crate::java_unicode_upper::uppercase_str(s)
}

/// SHA-256 十六进制小写（与 Kotlin SignatureExport.fingerprint 同口径，SignatureExport.kt:123-124）。
fn sha256_hex(text: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    h.update(text.as_bytes());
    let d = h.finalize();
    let mut out = String::with_capacity(d.len() * 2);
    for b in d {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

/// 一个函数的签名（Kotlin PatchCompiler.kt:1012-1040 的 mapNotNull 段）。
///
/// 形参项取 FuncLabelStmt.paramRefs 原文（含 :n 下标，见 pnames）；逐位默认值取
/// Unit.defaults（family 已折成可注入字面量）；非字面量 / 无默认值的分辨靠形参段原文里的
/// 等号（Kotlin ParamDefault.expr == null 走 N + raw，:216-220）。
fn function_signature(
    u: &family::Unit,
    line: Option<&String>,
    pnames: &[String],
) -> Option<rusera_vm_patch::w25_l5_base_signature_catalog::Signature> {
    use rusera_vm_patch::signature_render as sig;
    let segments = line.map(|l| label_param_segments(l)).unwrap_or_default();
    let mut params: Vec<rusera_vm_patch::w25_l5_base_signature_catalog::SigParam> =
        Vec::with_capacity(pnames.len());
    for (i, param_ref) in pnames.iter().enumerate() {
        let name = param_ref.split(':').next().unwrap_or(param_ref.as_str());
        let seg = segments.get(i).map(String::as_str).unwrap_or("");
        let default = default_of(u.defaults.get(i).and_then(|d| d.as_ref()), seg);
        params.push(sig::param_of(name, param_ref, default));
    }
    let ret = if !u.is_method {
        sig::ReturnChannel::Unknown
    } else if u.returns_float {
        sig::ReturnChannel::Float
    } else if u.returns_str {
        sig::ReturnChannel::Str
    } else {
        sig::ReturnChannel::Int
    };
    Some(rusera_vm_patch::w25_l5_base_signature_catalog::Signature {
        params,
        return_channel: ret.code(),
    })
}

/// 逐位默认值三态（Kotlin SignatureExport.defaultOf，:216-220）。
///
/// - Rust 侧有可注入字面量 ⇒ L + Kotlin data-class 形态文本（Kotlin 用的是 expr.toString()）；
/// - 有 `=` 但折不出字面量 ⇒ N + 形参段里的原文（Kotlin ParamDefault.raw）；
/// - 没有 `=` ⇒ 无默认值（-）。
fn default_of(
    expr: Option<&crate::expr::Expr>,
    seg: &str,
) -> rusera_vm_patch::w25_l5_base_signature_catalog::SigDefault {
    use rusera_vm_patch::signature_render as sig;
    if let Some(e) = expr {
        return sig::default_literal(&kotlin_expr_text(e));
    }
    match seg.split_once('=') {
        Some((_, raw)) => sig::default_raw(raw.trim()),
        None => sig::default_none(),
    }
}

/// Kotlin data-class toString 口径的表达式文本（只覆盖能出现在形参默认值位的字面量）。
///
/// Kotlin 的 SignatureExport 直接拿 Expr.toString()（data class 形态，含 line/col），
/// 故这里必须逐字复刻那个形态，不能输出 Rust 的 Debug。
fn kotlin_expr_text(e: &crate::expr::Expr) -> String {
    use crate::expr::Expr;
    match e {
        Expr::IntLiteral(v, line, col) => format!("IntLiteral(value={v}, line={line}, col={col})"),
        Expr::StrLiteral(s, line, col) => format!("StrLiteral(value={s}, line={line}, col={col})"),
        Expr::FloatLiteral(v, line, col) => format!("FloatLiteral(value={v}, line={line}, col={col})"),
        other => format!("{other:?}"),
    }
}

/// 形参段（顶层逗号切片，引号 / 括号 / 中括号 / 花括号内不切）：与 rustcompile 的
/// split_top_level_commas 同判据，只取括号内的形参正文。
fn label_param_segments(line: &str) -> Vec<String> {
    let t = line.trim_start_matches('\u{feff}').trim();
    let rest = t.strip_prefix('@').unwrap_or(t);
    let Some(open) = rest.find('(') else {
        // 逗号式函数头（@F, A, B）不在签名面（Kotlin funcTypes 只收 #FUNCTION 族，且
        // 形参项原文同样来自括号式解析）⇒ 返回空表。
        return Vec::new();
    };
    let inner = balanced_inner(&rest[open + 1..]);
    let mut out: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut depth = 0i32;
    let mut quote: Option<char> = None;
    let mut prev = '\0';
    for c in inner.chars() {
        if let Some(q) = quote {
            cur.push(c);
            if c == q && prev != '\\' {
                quote = None;
            }
            prev = c;
            continue;
        }
        match c {
            '"' | '\'' => {
                quote = Some(c);
                cur.push(c);
            }
            '(' | '[' | '{' => {
                depth += 1;
                cur.push(c);
            }
            ')' | ']' | '}' => {
                depth -= 1;
                cur.push(c);
            }
            ',' if depth == 0 => {
                out.push(std::mem::take(&mut cur));
            }
            _ => cur.push(c),
        }
        prev = c;
    }
    if !cur.trim().is_empty() {
        out.push(cur);
    }
    out.into_iter().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect()
}

/// 取括号内正文（引号感知；无匹配右括号时返回整段）。
fn balanced_inner(s: &str) -> String {
    let mut depth = 0i32;
    let mut quote: Option<char> = None;
    let mut prev = '\0';
    let mut out = String::new();
    for c in s.chars() {
        if let Some(q) = quote {
            out.push(c);
            if c == q && prev != '\\' {
                quote = None;
            }
            prev = c;
            continue;
        }
        match c {
            '"' | '\'' => {
                quote = Some(c);
                out.push(c);
            }
            '(' | '[' | '{' => {
                depth += 1;
                out.push(c);
            }
            ')' | ']' | '}' => {
                if depth == 0 {
                    return out;
                }
                depth -= 1;
                out.push(c);
            }
            _ => out.push(c),
        }
        prev = c;
    }
    out
}

/// 从物化后的源文本取函数头的形参名（Kotlin FuncSig.paramNames = FuncLabelStmt.paramRefs）。
///
/// family 不导出形参名，rustcompile 的 precompute_param_names 也是回源标签行现取
/// （rustcompile.rs:1528-1602 的同一判据）；此处复用其 pub(crate) 的 parse_label_param_names，
/// 只补「找标签行」这一步（定位失败返回空表 = 不写形参名，与桩化路径同向）。
fn label_param_names(
    text_by_rel: &HashMap<String, String>,
    file: &str,
    name: &str,
    hint_line: i32,
) -> Vec<String> {
    let Some(text) = text_by_rel.get(file) else {
        return Vec::new();
    };
    match find_label_line(text, name, hint_line) {
        Some(line) => crate::rustcompile::parse_label_param_names(&line),
        None => Vec::new(),
    }
}

/// 在源文本里找函数头行：优先按 0 基行号，再 ±10 行窗口（与 rustcompile.rs:1729-1761 同判据）。
fn find_label_line(text: &str, name: &str, hint_line: i32) -> Option<String> {
    let lines = crate::logical::split_lines(text);
    let idx = hint_line.max(0) as usize;
    let hit = |l: &str| -> bool {
        let t = l.trim_start_matches('\u{feff}').trim_start();
        let Some(rest) = t.strip_prefix('@') else {
            return false;
        };
        let nm: String = rest
            .chars()
            .take_while(|c| {
                !matches!(c, '(' | ',' | ')' | '=' | '[' | ']' | ' ' | '\t' | '\r' | '\n')
            })
            .collect();
        nm.eq_ignore_ascii_case(name)
    };
    if let Some(l) = lines.get(idx) {
        if hit(l) {
            return Some(l.clone());
        }
    }
    let lo = idx.saturating_sub(10);
    let hi = (idx + 10).min(lines.len());
    lines.get(lo..hi).and_then(|w| w.iter().find(|l| hit(l)).cloned())
}

/// 源相对路径归一（诊断面口径）：反斜杠折斜杠，剔前导 ./，拒绝空 / 含 ..。
fn normalize_rel(rel: &str) -> Option<String> {
    let s = rel.replace('\\', "/");
    let mut out: Vec<&str> = Vec::new();
    for part in s.split('/') {
        match part {
            "" | "." => continue,
            ".." => return None,
            p => out.push(p),
        }
    }
    if out.is_empty() {
        return None;
    }
    Some(out.join("/"))
}

/// ja-JP 冻结键表里可用于物化的 .ERB 名，按**键字节升序**（= load_order::walk_sorted 的排序面）。
///
/// 表本身是 dump-load-order.ps1 的导出物（load_order.rs:30 的同一份），这里只读不改：
/// 解析 `名字<TAB>hex 键`，滤掉非 .ERB 与含 Windows 非法字符的名字，按键字节排序。
pub fn frozen_erb_names() -> &'static Vec<String> {
    static NAMES: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();
    NAMES.get_or_init(|| {
        let mut rows: Vec<(Vec<u8>, String)> = Vec::new();
        for line in FROZEN_COLLATION_TSV.lines() {
            let line = line.trim_end_matches('\r');
            let Some((name, hex)) = line.split_once('\t') else {
                continue;
            };
            if !name.to_ascii_lowercase().ends_with(".erb") {
                continue;
            }
            if name.chars().any(|c| {
                matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*' | '/' | '\\') || (c as u32) < 0x20
            }) {
                continue;
            }
            let Some(key) = hex_bytes(hex.trim()) else { continue };
            rows.push((key, name.to_string()));
        }
        rows.sort_by(|a, b| a.0.cmp(&b.0));
        rows.into_iter().map(|(_, n)| n).collect()
    })
}

/// 十六进制串 -> 字节（奇数长度或非 hex 返回 None）。
fn hex_bytes(s: &str) -> Option<Vec<u8>> {
    if s.len() % 2 != 0 {
        return None;
    }
    let mut out = Vec::with_capacity(s.len() / 2);
    let b = s.as_bytes();
    let mut i = 0usize;
    while i < b.len() {
        let hi = (b[i] as char).to_digit(16)?;
        let lo = (b[i + 1] as char).to_digit(16)?;
        out.push(((hi << 4) | lo) as u8);
        i += 2;
    }
    Some(out)
}

/// ja-JP 冻结键表（dump-load-order.ps1 的导出物；与 load_order.rs:30 同一份文件）。
const FROZEN_COLLATION_TSV: &str = include_str!("../data/ja-jp-collation-keys.tsv");

