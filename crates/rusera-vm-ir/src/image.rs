//! `ProgramImage`：erbc v2 只读程序映像（容器校验 + 串池 UTF-16 arena + 侧车
//! `.stmt.idx` + `BootMeta` + 函数表 + 语句块重建）。
//!
//! 装载语义（契约 §2.4 / §4.3 / F2）：
//! - 磁盘格式只读：`program.erbc`（v1|v2 容器）、`program.meta`（text v3）、
//!   `program.stmt.idx`（ERSTMT01 v1|v2 侧车）。缺侧车回退顺序扫描记录区。
//! - 装载期拒收面 = `container::parse`（magic/版本/段数/偏移）+
//!   段边界（`section_range`）+ 各段解码器 + `.stmt.idx` 头/偏移/`recordBytes`/
//!   CRC32 校验 + `.meta` 严格表解析；失败一律 `LoadError`，无静默跳过。
//! - `ProgramStrings` 一次性把段 0 UTF-8 串池解码成 UTF-16 扁平 arena（常驻）。
//! - 语句池不在开窗时全量物化：保留 erbc 字节 + 记录区偏移表，`build_block`
//!   按全局 32 位 pc 区间逐条解出语句记录并织成 `Block` SoA（`FlatStmt` 副本）。
//! - 表达式/常量/指令段：M0 需要字段照解（constants/code/lines）。块内 `Block.nodes`
//!   保持预留；`ProgramImage::node` 直接按需提供段 3 的语句池局部 `ExprNode`。
//! - 原始字节是 open 时**一次读入**的对齐私有不可变快照（`Arc<AlignedBytes>`），不再 mmap 外部
//!   构建产物。打开后外部截断/替换/删除文件只影响磁盘，已打开映像仍可安全读取；装载期
//!   文件变更由所有权/边界校验转成 `LoadError`，不会把 SIGBUS/访问违例带进进程。
//! - 原始字节/解码视图：`raw_bytes()` 零拷贝借出同一份私有快照；段 5 在小端且对齐时经
//!   bytemuck 安全零拷贝借用为 `&[Inst]`，不再保留未对齐裸转换。`param_names` 在装载期从段
//!   8 填进 `FuncMeta`；`call_args()`/`decoded()` 按需解码，不新增常驻副本（借用绑定 `&self`）。

use std::collections::HashMap;
use std::fs;
use std::io::Read;
use std::ops::Deref;
use std::path::Path;
use std::sync::{Arc, OnceLock};

use crate::block::{Block, FlatStmt, FlatStmtSource};
use crate::builder::BlockBuilder;
use crate::container::{self, ContainerHeader};
use crate::error::{LoadError, Lookup};
use crate::meta::{self, BootMeta};
use crate::program::{self, Arg, CallSite, CaseItem, ExprNode, Inst, Program, Stmt, StmtBody};
use crate::stmtidx::{StmtIdx, VerifiedStmtIdx};
use crate::strings::ProgramStrings;

/// 默认块粒度（语句/块）。
pub const BLOCK_STMTS: u32 = 4096;
/// 默认块窗容量（块）。
pub const DEFAULT_MAX_BLOCKS: u32 = 8;

/// 装载选项（0 = 默认值）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct LoadOptions {
    /// 0 = 默认 8。
    pub window_max_blocks: u32,
    /// 0 = 默认 4096。
    pub block_stmts: u32,
}

impl LoadOptions {
    pub fn resolved_max_blocks(&self) -> u32 {
        if self.window_max_blocks == 0 {
            DEFAULT_MAX_BLOCKS
        } else {
            self.window_max_blocks
        }
    }
    pub fn resolved_block_stmts(&self) -> u32 {
        if self.block_stmts == 0 {
            BLOCK_STMTS
        } else {
            self.block_stmts
        }
    }
}

/// 函数号（erbc 段 4 函数表下标）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FuncId(pub u32);

/// 函数元数据（erbc 段 4 解码后的 owned 形态）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FuncMeta {
    pub index: u32,
    pub name: String,
    pub entry_pc: i32,
    pub arity: i32,
    pub slot_count: i32,
    pub labels: Vec<(String, i32)>,
    pub param_names: Vec<String>,
}

impl FuncMeta {
    /// 声明形参个数（= `arity`，erbc 函数表口径；`param_names` 是 v2 段 8 的名字表，
    /// 无段 8/未带名时为空）。与 decoded `FuncInfo.arity` 同源同值。
    pub fn param_count(&self) -> usize {
        self.arity.max(0) as usize
    }
}

/// 映像常驻统计（给 `KernelStats` 填字段）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct ProgramStats {
    /// 兼容旧字段名：当前值是 `program.erbc` 只读 mmap（或回退堆快照）的字节数。
    pub mapped_program_bytes: u64,
    pub program_strings_bytes: u64,
    pub program_strings_count: u32,
    pub functions: u32,
    pub stmts: u32,
    pub code_insts: u32,
    pub meta_bytes: u64,
    pub stmt_idx_bytes: u64,
}

/// 句柄：`stmts` 里第 i 条语句的语句池局部 `code` 名（当 `ProgramImage` 可解释时）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StmtSummary {
    pub pc: u32,
    pub tag: u8,
    pub line: i32,
    pub raw: u32,
    pub code: u32,
}

/// 段 5 指令流视图：从只读映射/对齐快照零拷贝借用，或非小端/未对齐时退回 owned 副本。
enum CodeView {
    /// (段起点字节偏移, 指令条数)：字节在 `ProgramImage::raw` 的私有快照里。
    Borrowed { off: usize, len: usize },
    Owned(Vec<Inst>),
}

impl CodeView {
    fn as_slice<'a>(&'a self, raw: &'a AlignedBytes) -> &'a [Inst] {
        match self {
            CodeView::Owned(v) => v.as_slice(),
            CodeView::Borrowed { off, len } => {
                if *len == 0 {
                    return &[];
                }
                let bytes = &raw.as_bytes()[*off..*off + *len * std::mem::size_of::<Inst>()];
                // AlignedBytes 以 u64 分配（align 8 ≥ align_of::<Inst>() 4），off/长度在 open
                // 已校验，Pod 视图无需 unsafe；失败按空切片处理，不让坏布局触发 panic。
                bytemuck::try_cast_slice(bytes).unwrap_or(&[])
            }
        }
    }
}

/// `program.erbc` 的只读对齐视图。
///
/// 生产路径直接只读 mmap 文件：428 MB 容器本体是**文件页（clean file-backed）**，既不计入
/// 匿名 Native Heap，也不必在 open 时整份读入并复制进堆；未触达的段（如 205 万条语句记录）
/// 按需缺页，启动显著更快且可被内核回收。映射页天然 4 KiB 对齐，段 5 的 `Inst` 仍可经
/// bytemuck 安全建立零拷贝视图。
///
/// 空文件或平台不支持 mmap 时退回带 8 字节对齐的堆快照（`Box<[u64]>`）。erbc 三件套位于
/// 应用私有只读资产目录，安装完成后运行期不再改写（更新走整目录替换）；若在会话中途被外部
/// 进程强行截断，映射访问可能触发 SIGBUS，这属于被破坏的安装态，不在正常支持路径内。
pub(crate) enum AlignedBytes {
    Mapped(memmap2::Mmap),
    Heap { words: Box<[u64]>, len: usize },
}

impl AlignedBytes {
    // 全局 deny(unsafe_code) 的经审计例外（与 program.rs 的段 5/6 整块拷贝同类）：
    // 仅此处只读 mmap 调用需要 unsafe；SAFETY 说明见函数体内。
    #[allow(unsafe_code)]
    fn read_from(path: &Path) -> Result<Self, LoadError> {
        let mut file = fs::File::open(path)
            .map_err(|e| LoadError::io(e.kind(), format!("{}: {e}", path.display())))?;
        let file_len = file
            .metadata()
            .map_err(|e| LoadError::io(e.kind(), format!("{}: {e}", path.display())))?
            .len();
        let len = usize::try_from(file_len).map_err(|_| {
            LoadError::io(
                std::io::ErrorKind::InvalidData,
                format!("{}: 文件长度 {file_len} 超过本机寻址上限", path.display()),
            )
        })?;
        if len > isize::MAX as usize {
            return Err(LoadError::io(
                std::io::ErrorKind::InvalidData,
                format!("{}: 文件长度 {len} 超过 Rust 缓冲上限", path.display()),
            ));
        }
        if len > 0 {
            // SAFETY: 仅只读映射应用私有、运行期不可变的 erbc 资产；映射生命周期内文件内容
            // 不被本进程改写（见类型注释）。mmap 失败时才回退堆读取，旧行为兜底。
            if let Ok(map) = unsafe { memmap2::MmapOptions::new().map(&file) } {
                if map.len() == len {
                    return Ok(Self::Mapped(map));
                }
            }
        }
        let word_count = len.checked_add(7).map(|n| n / 8).ok_or_else(|| {
            LoadError::io(
                std::io::ErrorKind::InvalidData,
                format!("{}: 文件长度 {len} 字节对齐上取整溢出", path.display()),
            )
        })?;
        let mut words = vec![0u64; word_count].into_boxed_slice();
        let bytes = bytemuck::cast_slice_mut::<u64, u8>(&mut words);
        if len > 0 {
            file.read_exact(&mut bytes[..len])
                .map_err(|e| LoadError::io(e.kind(), format!("{}: {e}", path.display())))?;
        }
        Ok(Self::Heap { words, len })
    }

    #[inline]
    pub(crate) fn as_bytes(&self) -> &[u8] {
        match self {
            Self::Mapped(map) => &map[..],
            Self::Heap { words, len } => &bytemuck::cast_slice::<u64, u8>(words)[..*len],
        }
    }

    /// 提示内核回收该只读映射当前的物理页驻留（`MADV_DONTNEED`）。
    ///
    /// 只读文件映射的内容不丢：映射仍有效，后续访问会从文件透明缺页恢复。用于启动/解码
    /// 完成后释放 erbc 的 clean file-backed 驻留页，降低待机内存占用，同时保留零拷贝视图。
    /// 堆回退形态是匿名内存，没有等价的无损回收语义，直接空操作。
    #[allow(unsafe_code)]
    pub(crate) fn advise_dontneed(&self) {
        #[cfg(unix)]
        if let Self::Mapped(map) = self {
            if !map.is_empty() {
                // SAFETY: map 是活的只读文件映射，指针/长度来自该映射本身；MADV_DONTNEED 对
                // 文件映射仅丢弃页表驻留，不改写文件内容，之后按正常缺页路径重新装入。
                unsafe {
                    let _ = libc::madvise(
                        map.as_ptr() as *mut libc::c_void,
                        map.len(),
                        libc::MADV_DONTNEED,
                    );
                }
            }
        }
    }
}

impl Deref for AlignedBytes {
    type Target = [u8];

    #[inline]
    fn deref(&self) -> &[u8] {
        self.as_bytes()
    }
}

/// W21 装载诊断：未启用时不取时钟、不分配 marks、不输出；仅此对象接触 eprintln。
struct OpenDiagnostics {
    enabled: bool,
    start: Option<std::time::Instant>,
    marks: Vec<(&'static str, u128)>,
}

impl OpenDiagnostics {
    fn new() -> Self {
        let enabled = std::env::var_os("W21_L3_OPEN_TIMING").is_some_and(|v| !v.is_empty() && v != "0");
        Self { enabled, start: enabled.then(std::time::Instant::now), marks: Vec::new() }
    }
    fn begin(&self) -> Option<std::time::Instant> {
        if self.enabled { Some(std::time::Instant::now()) } else { None }
    }
    fn mark(&mut self, name: &'static str, since: Option<std::time::Instant>) {
        if self.enabled {
            if let Some(t) = since { self.marks.push((name, t.elapsed().as_millis())); }
        }
    }
    fn mark_ms(&mut self, name: &'static str, ms: u128) {
        if self.enabled { self.marks.push((name, ms)); }
    }
    fn enabled(&self) -> bool { self.enabled }
    fn report(&self, functions_len: usize, mismatch: usize, missing: usize) {
        if !self.enabled { return; }
        eprintln!("[W21-L3 open] functions={functions_len} param_name_count_mismatch={mismatch} names_missing_with_arity={missing}");
        let total = self.start.map_or(0, |t| t.elapsed().as_millis());
        eprintln!("[W21-L3 open] ProgramImage::open total={total}ms");
        for (name, ms) in &self.marks { eprintln!("    {ms:>6}ms  {name}"); }
    }
}

/// 只读程序映像。
pub struct ProgramImage {
    /// `program.erbc` 打开时的只读 mmap 视图（mmap 不可用时退回对齐堆快照）。与 `MappedStmtPool` 共享同一份
    /// `Arc<AlignedBytes>`，两者只读借出，不复制整份文件；映射期间文件必须保持不变。
    pub(crate) raw: Arc<AlignedBytes>,
    header: ContainerHeader,
    strings: ProgramStrings,
    meta: BootMeta,
    pub(crate) stmt_idx: VerifiedStmtIdx,
    block_stmts: u32,
    max_blocks: u32,
    functions: Vec<FuncMeta>,
    /// 函数名 → 函数号。装载期已「重名即拒」，故一名恰一号（不需要 `Vec` 承载歧义）。
    func_index: HashMap<String, u32, crate::fxhash::FxBuildHasher>,
    /// 已是 ASCII 大写的函数名按名排序；供大小写回退零分配二分，不改变“仅命中实际大写键”语义。
    func_index_upper: Vec<(String, u32)>,
    entry_function: u32,
    global_slots: u32,
    /// 段 5 指令流：映射/快照满足 `Inst` 对齐，常年走安全 Pod 零拷贝借用；仅在非小端/未对齐
    /// 的理论分支退回 owned `Vec<Inst>`。
    code: CodeView,
    lines: Vec<i32>,
    constants: Vec<i64>,
    // [W24-L3] 段 3 局部串表惰性物化：open 热路径不解析 213 万串，仅在 stmt_code_name /
    // stmt_local_strings 访问器首次调用时从 raw 段 3 串表字节解析（k0 等小夹具/诊断用）。
    stmt_local_strings: OnceLock<Vec<String>>,
    /// 段 3 语句池局部表达式节点；首次 `node()`/`stmt_nodes()` 才解析，之后只读复用。
    stmt_nodes: OnceLock<Result<Vec<ExprNode>, LoadError>>,
    /// `FlatStmtSource` 的按块惰性载荷缓存：每块只解一次，节点/载荷切片直接借用缓存，
    /// 因而 `FlatStmt` 的偏移与 `body_extra`/`arg_extra` 的切片始终处于同一布局。
    flat_blocks: Box<[OnceLock<Result<Block, LoadError>>]>,
    pub(crate) stmt_local_strings_end: usize,
    pub(crate) stmt_section_off: usize,
    pub(crate) stmt_records_off: usize,
    pub(crate) stmt_records_len: usize,
    pub(crate) stmt_count: u32,
    stats: ProgramStats,
}

impl ProgramImage {
    /// 打开四件套中的 `program.erbc` + `program.meta` + `program.stmt.idx`
    /// （`stmt_idx` 不存在时回退顺序扫描记录区）。
    pub fn open(
        erbc: &Path,
        meta_path: &Path,
        stmt_idx_path: &Path,
        opts: &LoadOptions,
    ) -> Result<Self, LoadError> {
        let mut diag = OpenDiagnostics::new();
        // [W22-L3] meta 侧车（62MB 文本）读+解码与 program.erbc 读/段解码/CRC 无数据依赖，
        // 放独立线程在多核上与主装载链重叠（旧实现串行排在 stmt CRC 之后，~0.95s 纯等待）。
        // 线程只拥有 meta_path 副本，纯函数解码；主链在 meta 阶段 join，错误照常 fail-closed。
        let meta_path_owned = meta_path.to_path_buf();
        let meta_timing = diag.enabled();
        let meta_join = std::thread::spawn(move || -> Result<(BootMeta, u128, u64), LoadError> {
            let t = meta_timing.then(std::time::Instant::now);
            // meta 也只读成一次性私有快照，解码出 owned BootMeta 后临时字节随即释放。
            let bytes = AlignedBytes::read_from(&meta_path_owned)
                .map_err(|e| LoadError::Meta(format!("{}: {e}", meta_path_owned.display())))?;
            let text = std::str::from_utf8(bytes.as_bytes())
                .map_err(|e| LoadError::Meta(format!("{}: meta 非 UTF-8: {e}", meta_path_owned.display())))?;
            let text_len = text.len() as u64;
            let meta = meta::decode(text)
                .map_err(|e| LoadError::Meta(format!("{}: {e}", meta_path_owned.display())))?;
            Ok((meta, t.map_or(0, |t| t.elapsed().as_millis()), text_len))
        });
        let t_stage = diag.begin();
        let raw = AlignedBytes::read_from(erbc)?;
        diag.mark("read_erbc", t_stage);
        let t_stage = diag.begin();
        let header = container::parse(&raw).map_err(|e| LoadError::Format(container::message_of(&e)))?;
        diag.mark("container_parse", t_stage);
        let version = header.version;
        if version != 1 && version != 2 {
            return Err(LoadError::UnsupportedVersion { got: version, expected: "1|2" });
        }
        let scount = header.section_count as usize;
        let expected = if version == 1 {
            container::SECTION_COUNT_V1
        } else {
            container::SECTION_COUNT_V2
        };
        if scount != expected {
            return Err(LoadError::Format(format!(
                "段数 {scount} 与容器版本 v{version} 不一致（期望 {expected}）"
            )));
        }
        let section = |s: usize| -> Result<Option<&[u8]>, LoadError> {
            if !header.is_present(s) {
                return Ok(None);
            }
            let (from, to) = header
                .section_range(s, raw.len())
                .map_err(|e| LoadError::Format(container::message_of(&e)))?;
            Ok(Some(&raw[from..to]))
        };

        let t_secs = diag.begin();
        let t_s0 = diag.begin();
        // 段 0：UTF-8 串池 → UTF-16 扁平 arena。
        let strings = match section(container::SECTION_STRINGS)? {
            Some(b) => ProgramStrings::decode_section(b)
                .map_err(|e| LoadError::Format(format!("段 0：{e}")))?,
            None => ProgramStrings::default(),
        };

        diag.mark("sec0_strings", t_s0);
        let t_s1 = diag.begin();
        // 段 1：整数常量。
        let constants = match section(container::SECTION_CONSTANTS)? {
            Some(b) => program::decode_constants_raw(b)
                .map_err(|e| LoadError::Format(format!("段 1：{e}")))?,
            None => Vec::new(),
        };

        diag.mark("sec1_consts", t_s1);
        let t_s4 = diag.begin();
        // 段 4：函数表（必需）。
        let func_body = section(container::SECTION_FUNCTIONS)?
            .ok_or_else(|| LoadError::Format("容器缺段 4（函数表）".to_string()))?;
        let (raw_funcs, entry_function, global_slots) = program::decode_functions_raw(func_body)
            .map_err(|e| LoadError::Format(format!("段 4：{e}")))?;
        let mut functions = Vec::with_capacity(raw_funcs.len());
        // rall-l4：12.2 万条函数名 → 索引。默认 SipHash 在建表 + 查名字两头都在热路径上，
        // 换 crate 自带的 FxHasher（同构 `HashMap` 语义，仅哈希函数不同）。
        let mut func_index: HashMap<String, u32, crate::fxhash::FxBuildHasher> =
            HashMap::with_capacity_and_hasher(
                raw_funcs.len(),
                crate::fxhash::FxBuildHasher::default(),
            );
        for (i, f) in raw_funcs.iter().enumerate() {
            let name = f.name.to_string();
            // 函数名重复即拒（与 Program::decode 的 validate_functions 同判据）。
            if func_index.contains_key(&name) {
                return Err(LoadError::Format(format!("函数重复声明: {name}")));
            }
            let entry_pc = f.entry_pc;
            if entry_pc < 0 {
                return Err(LoadError::Format(format!("函数 {name} 的 entryPc={entry_pc} 为负")));
            }
            if f.arity < 0 || f.slot_count < 0 {
                return Err(LoadError::Format(format!(
                    "函数 {name} 的 arity/slotCount 为负: {}/{}",
                    f.arity, f.slot_count
                )));
            }
            func_index.insert(name.clone(), i as u32);
            functions.push(FuncMeta {
                index: i as u32,
                name,
                entry_pc,
                arity: f.arity,
                slot_count: f.slot_count,
                labels: f.labels.iter().map(|(n, pc)| (n.to_string(), *pc)).collect(),
                param_names: f.param_names.iter().map(|n| n.to_string()).collect(),
            });
        }
        let mut func_index_upper: Vec<(String, u32)> = func_index
            .iter()
            .filter(|(name, _)| name.chars().all(|c| !c.is_ascii_lowercase()))
            .map(|(name, id)| (name.clone(), *id))
            .collect();
        func_index_upper.sort_unstable_by(|a, b| a.0.cmp(&b.0));

        diag.mark("sec4_functions", t_s4);
        let t_s8 = diag.begin();
        // 段 8：形参名表（v2 可选；与 Program::decode 同判据：条数必须等于函数表条数）。
        if let Some(param_body) = section(container::SECTION_PARAM_NAMES)? {
            let names = program::decode_param_names_raw(param_body)
                .map_err(|e| LoadError::Format(format!("段 8：{e}")))?;
            if names.len() != functions.len() {
                return Err(LoadError::Format(format!(
                    "段 8 函数条数({})与段 4 函数表({})不符",
                    names.len(),
                    functions.len()
                )));
            }
            for (f, n) in functions.iter_mut().zip(names) {
                f.param_names = n.into_iter().map(|s| s.into_owned()).collect();
            }
        }

        diag.mark("sec8_param_names", t_s8);
        let t_s5 = diag.begin();
        // 段 5：指令流（必需）。对齐私有快照可直接建立 Inst 的 Pod 视图（小端且段起点对齐）；
        // 非小端/未对齐才退回一次性 owned 拷贝。bytemuck 校验对齐/长度，无 unsafe 裸转换。
        let code_body = section(container::SECTION_CODE)?
            .ok_or_else(|| LoadError::Format("容器缺段 5（指令流）".to_string()))?;
        let code_off = (code_body.as_ptr() as usize) - (raw.as_ptr() as usize);
        // 段体 = `u32 count` + count 条 `4×i32` 记录，视图跳过前 4 字节计数字。
        let code_records_off = code_off + 4;
        let code_view = match program::code_section_len(code_body)
            .map_err(|e| LoadError::Format(format!("段 5：{e}")))?
        {
            Some(count)
                if cfg!(target_endian = "little")
                    && code_records_off % std::mem::align_of::<Inst>() == 0 =>
            {
                CodeView::Borrowed { off: code_records_off, len: count }
            }
            _ => CodeView::Owned(
                program::code_units_copy(code_body)
                    .map_err(|e| LoadError::Format(format!("段 5：{e}")))?,
            ),
        };
        // entryPc 必须落在指令流内（与 Program::decode 一致）。
        let pc_len = code_view.as_slice(&raw).len();
        if !functions.is_empty() && (entry_function as usize) >= functions.len() {
            return Err(LoadError::Format(format!(
                "entryFunction={entry_function} 越界（函数表 {} 个）",
                functions.len()
            )));
        }
        for f in &functions {
            if f.entry_pc as usize >= pc_len {
                return Err(LoadError::Format(format!(
                    "函数 {} 的 entryPc={} 越界（本段 pc 区间 [0, {pc_len})",
                    f.name, f.entry_pc
                )));
            }
        }

        diag.mark("sec5_code", t_s5);
        if diag.enabled() {
            diag.mark_ms(
                if matches!(code_view, CodeView::Borrowed { .. }) {
                    "sec5_code_zero_copy"
                } else {
                    "sec5_code_owned"
                },
                0,
            );
        }
        let t_s6 = diag.begin();
        // 段 6：行号表（可选）。
        let lines = match section(container::SECTION_LINES)? {
            Some(b) => program::lines_units_copy(b)
                .map_err(|e| LoadError::Format(format!("段 6：{e}")))?,
            None => Vec::new(),
        };

        diag.mark("sec6_lines", t_s6);
        let t_s7 = diag.begin();
        // 段 7：调用点实参表（v2 可选）。装载期做一次解码 + 与 `Program::decode` 共用判据的
        // 校验（坏段 7 在 open 即拒，不让 `ProgramImage::open` 成功而 `decoded()` 失败）；
        // 解码结果不常驻（原始字节已在 `raw` 里；`call_args()` 按需再解，零常驻副本）。
        if let Some(ca_body) = section(container::SECTION_CALL_ARGS)? {
            program::validate_call_args_section(ca_body, pc_len)
                .map_err(|e| LoadError::Format(format!("段 7：{e}")))?;
        }
        diag.mark("sec7_call_args", t_s7);
        diag.mark("sections_0_1_4_5_6_7", t_secs);
        let t_stmt = diag.begin();

        // 段 3：语句池（M0 只保留头部 + 记录区定位；语句按块解）。
        let mut stmt_local_strings_end = 0usize;
        let mut stmt_count: u32 = 0;
        let mut stmt_records_off = 0usize;
        let mut stmt_records_len = 0usize;
        let stmt_section_off;
        let stmt_idx_owned;
        let stmt_idx_bytes_read: u64;
        match section(container::SECTION_STATEMENTS)? {
            Some(body) => {
                stmt_section_off = (body.as_ptr() as usize) - (raw.as_ptr() as usize);
                let (_node_count, declared_count, after_strings) =
                    program::stmt_section_head(body)
                        .map_err(|e| LoadError::Format(format!("段 3 头部：{e}")))?;
                // 串表字节区间（相对 raw 的绝对偏移），供访问器惰性解析；open 期不物化。
                stmt_local_strings_end = stmt_section_off + after_strings;
                let scanned_rec_off = program::stmt_skip_nodes_to_records(body)
                    .map_err(|e| LoadError::Format(format!("段 3 节点区：{e}")))?;
                let idx_bytes_read = match fs::read(stmt_idx_path) {
                    Ok(b) => Some(b),
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
                    Err(e) => return Err(LoadError::io(e.kind(), format!("{}: {e}", stmt_idx_path.display()))),
                };
                stmt_idx_bytes_read = idx_bytes_read.as_ref().map_or(0, |b| b.len() as u64);
                let trusted = idx_bytes_read.as_deref().and_then(|idx_bytes| {
                    let idx = StmtIdx::parse(idx_bytes).ok()?;
                    if idx.len() as usize != declared_count as usize { return None; }
                    let rec_len = usize::try_from(idx.record_bytes).ok()?;
                    let rec_off = body.len().checked_sub(rec_len)?;
                    if rec_off != scanned_rec_off { return None; }
                    idx.into_verified(&body[rec_off..]).ok().map(|verified| (verified, rec_off, rec_len))
                });
                if let Some((idx, rec_off, rec_len)) = trusted {
                    stmt_records_off = rec_off;
                    stmt_records_len = rec_len;
                    stmt_count = idx.len();
                    stmt_idx_owned = idx;
                } else {
                    let recs = &body[scanned_rec_off..];
                    let offsets = program::stmt_scan_offsets(recs, declared_count)
                        .map_err(|e| LoadError::Format(format!("段 3 记录区：{e}")))?;
                    stmt_records_off = scanned_rec_off;
                    stmt_records_len = recs.len();
                    stmt_count = declared_count as u32;
                    let rec_len = u32::try_from(recs.len())
                        .map_err(|_| LoadError::Format("段 3 记录区长度溢出 u32".to_string()))?;
                    stmt_idx_owned = VerifiedStmtIdx::from_scanned_offsets(rec_len, offsets);
                }
            }
            None => {
                stmt_section_off = 0;
                let idx_bytes = fs::read(stmt_idx_path).map_err(|e| {
                    LoadError::io(e.kind(), format!("{}: {e}", stmt_idx_path.display()))
                })?;
                stmt_idx_bytes_read = idx_bytes.len() as u64;
                let idx = StmtIdx::parse(&idx_bytes)
                    .map_err(|e| LoadError::StmtIdx(format!("{}: {e}", stmt_idx_path.display())))?;
                if idx.len() != 0 {
                    return Err(LoadError::StmtIdx("容器无段 3（语句池）但侧车语句数非 0".to_string()));
                }
                stmt_idx_owned = VerifiedStmtIdx::from_empty_claim(idx);
            }
        }
        diag.mark("stmt_head_idx", t_stmt);
        // 元数据侧车（text v3）：与主链并行预取，此处 join（含读+解码，失败即拒）。
        let (meta, meta_ms, meta_text_len) = meta_join
            .join()
            .map_err(|e| LoadError::Meta(format!("meta decode thread panicked: {e:?}")))??;
        diag.mark_ms("meta_read_decode", meta_ms);
        let meta_bytes = meta_text_len;
        let stmt_idx_bytes = stmt_idx_bytes_read;

        let block_stmts = opts.resolved_block_stmts();
        if block_stmts == 0 {
            return Err(LoadError::Format("block_stmts 不能为 0".to_string()));
        }
        let max_blocks = opts.resolved_max_blocks();
        let block_count = if stmt_count == 0 {
            0
        } else {
            (stmt_count - 1) / block_stmts + 1
        };
        let flat_blocks = (0..block_count)
            .map(|_| OnceLock::new())
            .collect::<Vec<_>>()
            .into_boxed_slice();

        let stats = ProgramStats {
            mapped_program_bytes: raw.len() as u64,
            program_strings_bytes: strings.arena_bytes(),
            program_strings_count: strings.count(),
            functions: functions.len() as u32,
            stmts: stmt_count,
            code_insts: pc_len as u32,
            meta_bytes,
            stmt_idx_bytes,
        };
        let mismatch = functions.iter().filter(|f| f.param_names.len() != f.param_count()).count();
        let missing = functions.iter().filter(|f| f.param_names.is_empty() && f.arity > 0).count();
        diag.report(functions.len(), mismatch, missing);

        Ok(ProgramImage {
            raw: Arc::new(raw),
            header,
            strings,
            meta,
            stmt_idx: stmt_idx_owned,
            block_stmts,
            max_blocks,
            functions,
            func_index,
            func_index_upper,
            entry_function,
            global_slots,
            code: code_view,
            lines,
            constants,
            stmt_local_strings: OnceLock::new(),
            stmt_nodes: OnceLock::new(),
            flat_blocks,
            stmt_local_strings_end,
            stmt_section_off,
            stmt_records_off,
            stmt_records_len,
            stmt_count,
            stats,
        })
    }

    pub fn strings(&self) -> &ProgramStrings {
        &self.strings
    }

    pub fn meta(&self) -> &BootMeta {
        &self.meta
    }

    pub fn header(&self) -> &ContainerHeader {
        &self.header
    }

    pub fn stmt_idx(&self) -> &StmtIdx {
        &self.stmt_idx
    }

    pub fn block_stmts(&self) -> u32 {
        self.block_stmts
    }

    pub fn max_blocks(&self) -> u32 {
        self.max_blocks
    }

    pub fn stats(&self) -> &ProgramStats {
        &self.stats
    }

    pub fn code(&self) -> &[Inst] {
        self.code.as_slice(&self.raw)
    }

    pub fn lines(&self) -> &[i32] {
        &self.lines
    }

    pub fn constants(&self) -> &[i64] {
        &self.constants
    }

    pub fn functions(&self) -> &[FuncMeta] {
        &self.functions
    }

    /// 原始 `program.erbc` 字节（与 `open` 快照逐字节相同）。
    ///
    /// 生命周期绑 `&self`：`raw` 是 `open` 时一次读入的对齐私有快照，这里零拷贝
    /// 借出；调用方拿不到可变引用，外部文件截断/替换也不会改变借用期间的内容或地址。
    pub fn raw_bytes(&self) -> &[u8] {
        self.raw.as_bytes()
    }

    /// 启动解码/适配完成后回收 erbc 只读映射页的物理驻留（见 `AlignedBytes::advise_dontneed`）。
    /// 映射仍被 `raw`/`InstCode`/`MappedStmtPool` 共享持有，随后按需访问透明缺页，不改变语义。
    pub fn advise_raw_dontneed(&self) {
        self.raw.advise_dontneed();
    }

    /// decoded 只读视图：对 [`Self::raw_bytes`] 整份执行 `program::decode`。
    ///
    /// 返回的 `Program<'_>` 借自 `&self.raw`（生命周期 ≤ `&self`，无自引用）；每次调用
    /// 重新解码（零常驻副本，适合单次接线/对拍；高频调用方应自行持有返回值）。
    pub fn decoded(&self) -> Result<Program<'_>, LoadError> {
        // W25-L3：把已校验/扫描得到的 stmt.idx 侧车传给解码器，并行解析段 3 语句记录；
        // 侧车不可用时解码器内部回退串行，结果不变。
        program::decode_with_stmt_idx(self.raw.as_bytes(), Some(&self.stmt_idx))
            .map_err(LoadError::Format)
    }

    /// 段 7 调用点实参表（`Program::call_args` 的只读视图；v1/无段 7 ⇒ 空表）。
    ///
    /// 按需从 [`Self::raw_bytes`] 的段 7 解码（`CallArg.name` 借自 `&self`，零常驻副本），
    /// 校验判据与 `Program::decode` 共用 `program::validate_call_args_sites`（pc 严格升序、
    /// 落于指令流内、实参非空、站点内 `position` 不重复）。每次调用重新解码。
    pub fn call_args(&self) -> Result<Vec<CallSite<'_>>, LoadError> {
        if !self.header.is_present(container::SECTION_CALL_ARGS) {
            return Ok(Vec::new());
        }
        let (from, to) = self
            .header
            .section_range(container::SECTION_CALL_ARGS, self.raw.len())
            .map_err(|e| LoadError::Format(container::message_of(&e)))?;
        let sites = program::decode_call_args_raw(&self.raw[from..to])
            .map_err(|e| LoadError::Format(format!("段 7：{e}")))?;
        program::validate_call_args_sites(&sites, self.code().len())
            .map_err(|e| LoadError::Format(format!("段 7：{e}")))?;
        Ok(sites)
    }

    /// 形参默认值来源：`program.meta` 的 `param-defaults` 段原样载荷
    /// （`[(函数键, 渲染后的实参 token 文本)]`，见 [`BootMeta::param_defaults`]）。
    ///
    /// 与 [`Self::meta`] 同一份数据，不造第二份表；M0 未把载荷反序列化成
    /// `int_defaults`/`str_defaults`（M1 由 exec 侧/oracle 逐项对齐后再填，见报告 TODO）。
    pub fn param_defaults(&self) -> &[(String, String)] {
        &self.meta.param_defaults
    }

    pub fn entry_function(&self) -> u32 {
        self.entry_function
    }

    pub fn global_slots(&self) -> u32 {
        self.global_slots
    }

    pub fn stmt_count(&self) -> u32 {
        self.stmt_count
    }

    pub fn block_count(&self) -> u32 {
        if self.stmt_count == 0 {
            0
        } else {
            (self.stmt_count - 1) / self.block_stmts + 1
        }
    }

    /// 按名字查函数。`FAKE_` 等大小写规则以 oracle 为准；先精确匹配，再做 ASCII 大写回退
    /// （ERB 内置函数名在 Emuera 忽略大小写；M0 夹具函数名均大写）。
    pub fn function(&self, name: &str) -> Lookup<FuncId> {
        if let Some(&id) = self.func_index.get(name) {
            return Lookup::Found(FuncId(id));
        }
        if name.bytes().any(|b| b.is_ascii_lowercase()) {
            let ord = self.func_index_upper.binary_search_by(|(key, _)| {
                name.chars().map(|c| c.to_ascii_uppercase()).cmp(key.chars())
            });
            if let Ok(i) = ord { return Lookup::Found(FuncId(self.func_index_upper[i].1)); }
        }
        Lookup::NotFound
    }

    pub fn function_by_id(&self, id: FuncId) -> Option<&FuncMeta> {
        self.functions.get(id.0 as usize)
    }

    /// 全局 32 位 pc 所属块号。
    pub fn block_for_stmt(&self, s: u32) -> u32 {
        s / self.block_stmts
    }

    /// 记录区字节偏移（相对记录区起点）→ 语句下标（`stmt.idx` 二分）。
    pub fn stmt_of_record_offset(&self, byte_offset: u32) -> Option<u32> {
        let offs = self.stmt_idx.offsets();
        let pos = offs.partition_point(|&o| o <= byte_offset);
        if pos == 0 {
            return None;
        }
        Some(pos as u32 - 1)
    }

    /// 语句记录字节切片（按全局 pc）。
    fn stmt_record_slice(&self, pc: u32) -> Result<&[u8], LoadError> {
        if pc >= self.stmt_count {
            return Err(LoadError::Format(format!(
                "语句下标 {pc} 越界（stmtCount={}）",
                self.stmt_count
            )));
        }
        let (start, end) = self.stmt_idx.record_span(pc).ok_or_else(|| {
            LoadError::StmtIdx(format!("语句 {pc} 在 .stmt.idx 中无记录边界"))
        })?;
        let (start, end) = (start as usize, end as usize);
        if end > self.stmt_records_len || start > end {
            return Err(LoadError::StmtIdx(format!(
                "语句 {pc} 记录区间 [{start}, {end}) 越过记录区（{} B）",
                self.stmt_records_len
            )));
        }
        let base = self.stmt_records_off;
        Ok(&self.raw[self.stmt_section_off + base + start
            ..self.stmt_section_off + base + end])
    }

    /// 构建段 2 表达式节点只读视图（按根惰性解码，不常驻全量节点）。
    pub fn mapped_expr_pool(&self) -> Result<crate::MappedExprPool, LoadError> {
        if !self.header.is_present(container::SECTION_EXPRESSIONS) {
            return Ok(crate::MappedExprPool::empty(self.raw.clone()));
        }
        let (from, to) = self
            .header
            .section_range(container::SECTION_EXPRESSIONS, self.raw.len())
            .map_err(|e| LoadError::Format(container::message_of(&e)))?;
        crate::MappedExprPool::from_section(self.raw.clone(), from, to)
    }

    /// 构建段 3 零拷贝语句视图池（只读私有快照的记录/串表 + 紧凑 u32 偏移表）。
    pub fn mapped_stmt_pool(&self) -> Result<crate::MappedStmtPool, LoadError> {
        crate::MappedStmtPool::from_program_image(self)
    }

    /// 运行期惰性壳 `Program`：保留表达式节点池/根表/函数表/指令流等轻量结构，
    /// 不常驻 `stmts` 记录与局部串表 `strings`（由 `mapped_stmt_pool()` 按需供给）。
    pub fn decoded_lazy_shell(&self) -> Result<crate::program::Program<'_>, LoadError> {
        crate::program::decode_lazy_shell_shared(&self.raw, Some(&self.stmt_idx))
            .map_err(LoadError::Format)
    }

    /// 同 [`Self::decoded_lazy_shell`]，但段 3 语句节点区也不物化（节点由
    /// `mapped_stmt_pool()` 按函数/按需解码，`Program.stmts.nodes` 为空壳）。
    pub fn decoded_lazy_shell_compact(&self) -> Result<crate::program::Program<'_>, LoadError> {
        crate::program::decode_lazy_shell_compact_shared(&self.raw, Some(&self.stmt_idx))
            .map_err(LoadError::Format)
    }

    /// 解一条语句（owned `Stmt`；全局 pc）。
    pub fn decode_stmt(&self, pc: u32) -> Result<Stmt, LoadError> {
        let slice = self.stmt_record_slice(pc)?;
        program::decode_stmt_slice(slice, pc as usize)
            .map_err(|e| LoadError::Format(format!("语句 {pc}：{e}")))
    }

    /// 语句池局部名（`FlatStmt.code` 指向的表；越界返回 `None`）。
    ///
    /// [W24-L3] 局部串表惰性解析：open 热路径不物化 213 万串，仅在本访问器首次调用时从
    /// 保留的 `raw` 段 3 串表字节解析（k0 等小夹具/诊断用）；驱动执行走 decode 的 StmtPool。
    pub fn stmt_code_name(&self, code: u32) -> Option<Option<&str>> {
        let strings = self.stmt_local_strings.get_or_init(|| self.parse_stmt_local_strings());
        strings.get(code as usize).map(|s| Some(s.as_str()))
    }

    pub fn stmt_local_strings(&self) -> &[String] {
        let strings = self.stmt_local_strings.get_or_init(|| self.parse_stmt_local_strings());
        strings.as_slice()
    }

    /// 从 `raw` 中段 3 串表字节（node_count/stmt_count 之后的表体）解析 owned 局部串。
    /// 与 decode 的 `read_stmt_pool` 走同一 `read_string_table`（含 UTF-8 fail-closed）。
    fn parse_stmt_local_strings(&self) -> Vec<String> {
        let start = self.stmt_section_off + 8;
        let end = self.stmt_local_strings_end;
        if start >= end || end > self.raw.len() {
            return Vec::new();
        }
        match program::parse_stmt_local_strings(&self.raw[start..end]) {
            Ok(strings) => strings,
            Err(_) => Vec::new(),
        }
    }

    /// 语句摘要（全局 pc）。
    pub fn stmt_summary(&self, pc: u32) -> Result<StmtSummary, LoadError> {
        let st = self.decode_stmt(pc)?;
        Ok(StmtSummary { pc, tag: st.tag, line: st.line, raw: st.raw, code: st.code })
    }

    /// 段 3 语句池局部表达式节点（首次调用才从私有快照解码，之后只读复用）。
    pub fn stmt_nodes(&self) -> Result<&[ExprNode], LoadError> {
        self.stmt_nodes
            .get_or_init(|| self.parse_stmt_nodes())
            .as_deref()
            .map_err(Clone::clone)
    }

    fn parse_stmt_nodes(&self) -> Result<Vec<ExprNode>, LoadError> {
        if !self.header.is_present(container::SECTION_STATEMENTS) {
            return Ok(Vec::new());
        }
        let (from, to) = self
            .header
            .section_range(container::SECTION_STATEMENTS, self.raw.len())
            .map_err(|e| LoadError::Format(container::message_of(&e)))?;
        program::parse_stmt_pool_nodes(&self.raw[from..to])
            .map(|(_, nodes, _)| nodes)
            .map_err(|e| LoadError::Format(format!("段 3 节点区：{e}")))
    }

    /// 取段 3 局部表达式节点（越界/节点区损坏返回 `None`；需要错误细节走 [`Self::stmt_nodes`]）。
    pub fn stmt_node(&self, node_idx: u32) -> Option<&ExprNode> {
        self.stmt_nodes().ok()?.get(node_idx as usize)
    }

    fn block_out_of_range(&self, block_id: u32) -> LoadError {
        LoadError::Format(format!(
            "块号 {block_id} 越界（stmtCount={}，blockStmts={}，共 {} 块）",
            self.stmt_count,
            self.block_stmts,
            self.block_count()
        ))
    }

    fn build_block_value(&self, block_id: u32) -> Result<Block, LoadError> {
        let lo = (block_id as u64) * (self.block_stmts as u64);
        if lo >= self.stmt_count as u64 {
            return Err(self.block_out_of_range(block_id));
        }
        let lo = lo as u32;
        let hi = self.stmt_count.min(lo.saturating_add(self.block_stmts));
        let mut stmts = Vec::with_capacity((hi - lo) as usize);
        for pc in lo..hi {
            stmts.push(self.decode_stmt(pc)?);
        }
        Ok(BlockBuilder::build(block_id, lo, &stmts))
    }

    /// 按块惰性缓存：trait 的载荷借用与 `flat_stmt` 的偏移必须来自同一 `Block.payload`。
    /// 每块至多构建一次，后续访问直接返回缓存中的只读切片/记录。
    fn cached_block(&self, block_id: u32) -> Result<&Block, LoadError> {
        let slot = self
            .flat_blocks
            .get(block_id as usize)
            .ok_or_else(|| self.block_out_of_range(block_id))?;
        let built = slot.get_or_init(|| self.build_block_value(block_id));
        built.as_ref().map_err(Clone::clone)
    }

    /// 构建一块：`[block_id*block_stmts, min(.., stmt_count))` → `Block` SoA。
    ///
    /// `block_id` 越界（含空程序）→ `LoadError::Format`。`out` 可复用以减少重分配
    /// （调用方传入窗口内驱逐后的槽或临时块）。
    pub fn build_block(&self, block_id: u32, out: &mut Block) -> Result<(), LoadError> {
        *out = self.build_block_value(block_id)?;
        Ok(())
    }

    /// 取一条语句的扁平 `Copy` 记录；偏移相对其所属 `Block.payload`（按块惰性缓存）。
    /// 需要直接读取载荷时用 [`Self::stmt_body_extra`]/[`Self::stmt_arg_extra`] 或 trait 方法。
    pub fn flat_stmt(&self, pc: u32) -> Result<FlatStmt, LoadError> {
        if pc >= self.stmt_count {
            return Err(LoadError::Format(format!(
                "语句下标 {pc} 越界（stmtCount={}）",
                self.stmt_count
            )));
        }
        self.cached_block(self.block_for_stmt(pc))?
            .stmt_copy(pc)
            .ok_or_else(|| LoadError::Format(format!("内部错误：块缓存缺少语句 {pc}")))
    }

    /// 可失败版类字段载荷访问：`Ok(&[])` 表示合法无载荷，越界/布局错返回 `LoadError`。
    pub fn stmt_body_extra(&self, pc: u32) -> Result<&[u32], LoadError> {
        if pc >= self.stmt_count {
            return Err(LoadError::Format(format!(
                "语句下标 {pc} 越界（stmtCount={}）",
                self.stmt_count
            )));
        }
        self.cached_block(self.block_for_stmt(pc))?
            .stmt_body_extra(pc)
            .ok_or_else(|| LoadError::Format(format!("语句 {pc} 的类字段载荷布局缺失")))
    }

    /// 可失败版参数载荷访问：`Ok(&[])` 表示合法无载荷，越界/布局错返回 `LoadError`。
    pub fn stmt_arg_extra(&self, pc: u32) -> Result<&[u32], LoadError> {
        if pc >= self.stmt_count {
            return Err(LoadError::Format(format!(
                "语句下标 {pc} 越界（stmtCount={}）",
                self.stmt_count
            )));
        }
        self.cached_block(self.block_for_stmt(pc))?
            .stmt_arg_extra(pc)
            .ok_or_else(|| LoadError::Format(format!("语句 {pc} 的参数载荷布局缺失")))
    }
}

/// `FlatStmtSource` 直接由 `ProgramImage` 实现：按块惰性解并常驻缓存。
///
/// `stmt(pc)` 返回的记录偏移相对所属块 payload；`body_extra`/`arg_extra` 从同一缓存块
/// 零拷贝借出真实词流，`node` 借出段 3 局部节点。trait 的不可失败签名对越界 pc 仍按空
/// 切片/None 处理，需要区分加载失败时走 [`ProgramImage::stmt_body_extra`] 等可失败入口。
impl FlatStmtSource for ProgramImage {
    fn stmt_count(&self) -> u32 {
        self.stmt_count
    }

    fn stmt(&self, pc: u32) -> Option<FlatStmt> {
        self.flat_stmt(pc).ok()
    }

    fn body_extra(&self, pc: u32) -> &[u32] {
        self.stmt_body_extra(pc).unwrap_or(&[])
    }

    fn arg_extra(&self, pc: u32) -> &[u32] {
        self.stmt_arg_extra(pc).unwrap_or(&[])
    }

    fn node(&self, node_idx: u32) -> Option<&ExprNode> {
        self.stmt_node(node_idx)
    }
}

// 让未用类型在文档/后续接线里可见（避免死导入告警）。
#[allow(dead_code)]
fn _keep_types(_: Option<&Arg>, _: Option<&CaseItem>, _: Option<&StmtBody>) {}
