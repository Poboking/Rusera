//! `AdaptedImage` 的装载/归并/懒状态生命周期（原 `lib.rs` 同名 impl 机械迁出）。
//!
//! 子模块可直接访问根模块私有字段；所有方法签名、分发顺序与行为保持原样。

use crate::lazy;
use crate::lower_program_inner;
use crate::open_program_image;
use crate::program;
use crate::verify_against_image;
use crate::AdaptedImage;
use crate::AdapterError;
use crate::BootMeta;
use crate::DeferredGap;
use crate::ErdSourcePrefetch;
use crate::FlatImage;
use crate::FlatStmtSource;
use crate::FnId;
use crate::GapNeutral;
use crate::GlobalPlan;
use crate::ImageCheckReport;
use crate::LazyStats;
use crate::LazyTimingStats;
use crate::LoadOptions;
use crate::Path;
use crate::Program;
use crate::ProgramImage;

impl AdaptedImage {
    /// 从 erbc-out 目录（`program.erbc` / `program.meta` / `program.stmt.idx`）载入并适配。
    pub fn open(dir: &Path) -> Result<Self, AdapterError> {
        Self::open_with(dir, LoadOptions::default())
    }

    /// 同 [`AdaptedImage::open`]，可传 [`LoadOptions`]（>1 块窗口）。
    pub fn open_with(dir: &Path, options: LoadOptions) -> Result<Self, AdapterError> {
        let image = open_program_image(dir, &options)?;
        Self::from_image(&image)
    }

    /// W25-L3：打开 IR 映像后，在 [`Self::from_image`]（decoded/verify/boot_lazy，CPU 密集）
    /// 期间于后台线程预取 ERD 源文件发现（文件系统遍历，与用户声明无关）。调用方在装载
    /// 关键字表前 `join` 句柄并把 [`ErdSourcePrefetch`] 传给
    /// [`load_keyword_tables_with_sizes_from_image_prefetched`]，使 ~360ms 目录遍历与适配重叠。
    /// `use_erd=false` 时不启动线程，返回 `None`。预取内容与现场发现逐字一致。
    pub fn open_with_erd_prefetch(
        erbc_dir: &Path,
        game_root: &Path,
        use_erd: bool,
    ) -> Result<(Self, Option<std::thread::JoinHandle<ErdSourcePrefetch>>), AdapterError> {
        let image = open_program_image(erbc_dir, &LoadOptions::default())?;
        let prefetch = if use_erd {
            let root = game_root.to_path_buf();
            Some(std::thread::spawn(move || {
                ErdSourcePrefetch::discover(&root)
            }))
        } else {
            None
        };
        let adapted = Self::from_image(&image)?;
        Ok((adapted, prefetch))
    }

    /// 兼容 / 对拍用：`open_with` 的 W6 eager 全量降级版本（`is_lazy() == false`）。
    /// 需要「全部函数 `entry/end` 与全量 flat 语句表」的工具（dbg、静态覆盖探针）走这里。
    pub fn open_eager(dir: &Path) -> Result<Self, AdapterError> {
        Self::open_with_eager(dir, LoadOptions::default())
    }

    /// 同 [`AdaptedImage::open_eager`]，可传 [`LoadOptions`]。
    pub fn open_with_eager(dir: &Path, options: LoadOptions) -> Result<Self, AdapterError> {
        let image = open_program_image(dir, &options)?;
        Self::from_image_eager(&image)
    }

    /// 从已装载的 `ProgramImage` 适配为 `KernelExec` 可执行映像。
    ///
    /// 只使用映像访问器（`decoded()` / `raw_bytes()` / `call_args()` / `functions()`），
    /// 不触碰磁盘；同一映像可反复适配且结果确定。
    pub fn from_image(image: &ProgramImage) -> Result<Self, AdapterError> {
        Self::from_image_with_plan(image, None)
    }

    /// W28-L3 r25：同 [`Self::from_image`]，但把调用方用真实 CSV/ERD seed 建好的全局
    /// `#DIM` plan 直接传入 `boot_lazy` 烤入（`LazyState.globals`），使 exec 降级消费的内层
    /// plan 与外层 `RuntimeBoot.global_plan` 同源（单一语义拥有者）。[`Self::from_image`]
    /// 等既有 pub 签名保持不变（kernel-ffi/desktop/vm-bench 调用面不动）。
    pub fn from_image_with_global_plan(
        image: &ProgramImage,
        global_plan: GlobalPlan,
    ) -> Result<Self, AdapterError> {
        Self::from_image_with_plan(image, Some(global_plan))
    }

    fn from_image_with_plan(
        image: &ProgramImage,
        global_plan: Option<GlobalPlan>,
    ) -> Result<Self, AdapterError> {
        // 磁盘 erbc 主链统一走「惰性壳 + mmap 映射池」：不物化 205 万条 Stmt 与 213 万局部串，
        // 语句记录与局部串直接留在只读 mmap 页，函数首次降级时按需解出、降完即释放。
        let mapped = std::sync::Arc::new(
            image
                .mapped_stmt_pool()
                .map_err(|e| AdapterError::Decode(e.to_string()))?,
        );
        let prog_owned = image
            .decoded_lazy_shell()
            .map_err(|e| AdapterError::Decode(e.to_string()))?
            .into_owned();
        Self::assemble_owned_inner(image, prog_owned, global_plan, Some(mapped), None)
    }

    /// 调用方已并行完成 `decoded_lazy_shell().into_owned()` 与 `MappedStmtPool` 构建时的装配入口。
    pub fn from_shell_owned(
        image: &ProgramImage,
        prog_shell: Program<'static>,
        global_plan: GlobalPlan,
        mapped: std::sync::Arc<rusera_vm_ir::MappedStmtPool>,
    ) -> Result<Self, AdapterError> {
        Self::assemble_owned_inner(image, prog_shell, Some(global_plan), Some(mapped), None)
    }

    /// 同 [`Self::from_shell_owned`]，同时接管段 2 表达式节点只读池（极简壳路径：
    /// `prog.exprs.nodes` 为空壳，按 `_EVAL_*` 根号局部解码）。
    pub fn from_shell_owned_with_expr(
        image: &ProgramImage,
        prog_shell: Program<'static>,
        global_plan: GlobalPlan,
        mapped: std::sync::Arc<rusera_vm_ir::MappedStmtPool>,
        mapped_expr: Option<std::sync::Arc<rusera_vm_ir::MappedExprPool>>,
    ) -> Result<Self, AdapterError> {
        Self::assemble_owned_inner(image, prog_shell, Some(global_plan), Some(mapped), mapped_expr)
    }

    /// W28-L3 r27：调用方已在后台线程完成 `image.decoded().into_owned()`（与
    /// bundle/global_plan 并行），此处跳过重复解码，直接走 call_args/verify/assemble。
    /// 与 [`Self::from_image_with_global_plan`] 同口径；既有 pub 签名保持不变。
    pub fn from_owned_image_program(
        image: &ProgramImage,
        prog_owned: Program<'static>,
        global_plan: GlobalPlan,
    ) -> Result<Self, AdapterError> {
        Self::assemble_from_owned(image, prog_owned, Some(global_plan))
    }

    /// 已持有 owned [`Program<'static>`] 时的统一装配：call_args → verify → move 进
    /// [`Self::assemble_lazy`]。`from_image_with_plan`（现场解码）与 r27 后台并行解码路径
    /// 共用此单一拥有者，装配语义不散落两份。
    fn assemble_from_owned(
        image: &ProgramImage,
        prog_owned: Program<'static>,
        global_plan: Option<GlobalPlan>,
    ) -> Result<Self, AdapterError> {
        Self::assemble_owned_inner(image, prog_owned, global_plan, None, None)
    }

    fn assemble_owned_inner(
        image: &ProgramImage,
        mut prog_owned: Program<'static>,
        global_plan: Option<GlobalPlan>,
        mapped: Option<std::sync::Arc<rusera_vm_ir::MappedStmtPool>>,
        mapped_expr: Option<std::sync::Arc<rusera_vm_ir::MappedExprPool>>,
    ) -> Result<Self, AdapterError> {
        let call_args = image
            .call_args()
            .map_err(|e| AdapterError::Decode(e.to_string()))?;
        // 生产 release 启动不为同源两次解码做全量深比较/逐函数名字克隆；debug 或显式
        // 环境开关才跑交叉校验，仍保留 raw_bytes_len/sites/args 轻量计数报告。
        let checks =
            if cfg!(debug_assertions) || std::env::var_os("RUSERA_RUNTIME_CROSS_CHECK").is_some() {
                verify_against_image(&prog_owned, image, &call_args)?
            } else {
                ImageCheckReport {
                    raw_bytes_len: image.raw_bytes().len(),
                    functions: Vec::new(),
                    call_args_sites: call_args.len(),
                    call_args_args: call_args.iter().map(|s| s.args.len()).sum(),
                }
            };
        let st = image.stats();
        // 生产路径：`prog.call_args` 与上面 `image.call_args()` 同解析器，且 verify 已独立
        // 比对一致（verify_against_image）；直接 move 进 LazyState，省去 boot 末尾对 15 万
        // 调用点的再一次深克隆。image 侧 `call_args` 仅服务于 verify，到此即可丢弃。
        let owned_call_args = std::mem::take(&mut prog_owned.call_args);
        Self::assemble_lazy_mapped(
            prog_owned,
            owned_call_args,
            Some(image.functions()),
            Some(image.meta()),
            checks,
            st.mapped_program_bytes,
            st.program_strings_bytes,
            image.block_count().max(1),
            global_plan,
            mapped,
            mapped_expr,
        )
    }

    /// 兼容 / 对拍用：W6 的 eager 全量降级（一次性 lower 全部函数，`is_lazy() == false`）。
    pub fn from_image_eager(image: &ProgramImage) -> Result<Self, AdapterError> {
        let prog = image
            .decoded()
            .map_err(|e| AdapterError::Decode(e.to_string()))?;
        let call_args = image
            .call_args()
            .map_err(|e| AdapterError::Decode(e.to_string()))?;
        let checks = verify_against_image(&prog, image, &call_args)?;
        let (inner, deferred, var_dims, private_init, local_windows) = lower_program_inner(
            &prog,
            &call_args,
            Some(image.functions()),
            Some(image.meta()),
            true,
            None,
        )?;
        let entry_id = prog.entry_function;
        let entry_name = prog
            .functions
            .get(entry_id as usize)
            .map(|f| f.name.to_string())
            .ok_or_else(|| AdapterError::Invalid {
                pc: 0,
                what: format!("entry_function {} out of range", prog.entry_function),
            })?;
        if entry_id >= inner.function_count() {
            return Err(AdapterError::Invalid {
                pc: 0,
                what: format!("entry_function {entry_id} missing from adapted function table"),
            });
        }
        let gap_classes = deferred
            .iter()
            .map(|gap| {
                prog.code
                    .get(gap.pc as usize)
                    .map_or(GapNeutral::Statement, |ins| {
                        lazy::gap_class_for_opcode(ins.op)
                    })
            })
            .collect();
        let st = image.stats();
        let block_blocks = image.block_count().max(1);
        Ok(AdaptedImage {
            inner,
            entry_id,
            entry_name,
            mapped_bytes: st.mapped_program_bytes,
            strings_bytes: st.program_strings_bytes,
            block_window_bytes: 0,
            block_blocks,
            checks,
            deferred,
            gap_classes,
            var_dims_table: var_dims,
            private_init,
            local_windows,
            lazy: None,
        })
    }

    /// 懒降级镜像组装：boot 元数据 → 预降入口函数（使 `flat()` 一开就有可执行入口）。
    ///
    /// [W22-L3] `prog` 按值接收 `Program<'static>`：boot 末尾直接移动进 `LazyState`，
    /// 不再深拷贝整份程序。
    #[allow(clippy::too_many_arguments)]
    pub(super) fn assemble_lazy(
        prog: Program<'static>,
        call_args: Vec<program::CallSite<'static>>,
        image_funcs: Option<&[rusera_vm_ir::FuncMeta]>,
        meta: Option<&BootMeta>,
        checks: ImageCheckReport,
        mapped_bytes: u64,
        strings_bytes: u64,
        block_blocks: u32,
        global_plan: Option<GlobalPlan>,
    ) -> Result<Self, AdapterError> {
        Self::assemble_lazy_mapped(
            prog,
            call_args,
            image_funcs,
            meta,
            checks,
            mapped_bytes,
            strings_bytes,
            block_blocks,
            global_plan,
            None,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn assemble_lazy_mapped(
        prog: Program<'static>,
        call_args: Vec<program::CallSite<'static>>,
        image_funcs: Option<&[rusera_vm_ir::FuncMeta]>,
        meta: Option<&BootMeta>,
        checks: ImageCheckReport,
        mapped_bytes: u64,
        strings_bytes: u64,
        block_blocks: u32,
        global_plan: Option<GlobalPlan>,
        mapped: Option<std::sync::Arc<rusera_vm_ir::MappedStmtPool>>,
        mapped_expr: Option<std::sync::Arc<rusera_vm_ir::MappedExprPool>>,
    ) -> Result<Self, AdapterError> {
        // entry 元数据在 `boot_lazy` 移动 `prog` 之前取出（仅拷贝标量/名字）。
        let entry_id = prog.entry_function;
        let entry_name = prog
            .functions
            .get(entry_id as usize)
            .map(|f| f.name.to_string())
            .ok_or_else(|| AdapterError::Invalid {
                pc: 0,
                what: format!("entry_function {} out of range", prog.entry_function),
            })?;
        let boot = lazy::boot_lazy(
            prog,
            lazy::LazyBootConfig {
                call_args,
                image_funcs,
                meta,
                global_plan_override: global_plan,
                mapped,
                mapped_expr,
            },
        )?;
        if entry_id >= boot.inner.function_count() {
            return Err(AdapterError::Invalid {
                pc: 0,
                what: format!("entry_function {entry_id} missing from adapted function table"),
            });
        }
        let local_windows = vec![boot.lazy.tbase; boot.inner.function_count() as usize];
        let mut adapted = AdaptedImage {
            inner: boot.inner,
            entry_id,
            entry_name,
            mapped_bytes,
            strings_bytes,
            block_window_bytes: 0,
            block_blocks,
            checks,
            deferred: boot.deferred,
            gap_classes: Vec::new(),
            var_dims_table: boot.var_dims,
            private_init: boot.private_init,
            local_windows,
            lazy: Some(Box::new(boot.lazy)),
        };
        adapted
            .ensure_function(entry_id)
            .map_err(|pe| AdapterError::Invalid {
                pc: pe.erbc_pc,
                what: format!(
                    "entry function `{}` lazy lowering failed: {}",
                    adapted.entry_name, pe.what
                ),
            })?;
        Ok(adapted)
    }

    /// 兼容入口：把调用方持有的 `program.erbc` 字节与已装载 `ProgramImage` 适配。
    ///
    /// 先核对 `bytes == image.raw_bytes()`（同一字节源），再走 [`AdaptedImage::from_image`]；
    /// `raw_bytes()` 为映像自有内存，无需也不应求调用方另行读盘。
    pub fn from_image_and_bytes(image: &ProgramImage, bytes: &[u8]) -> Result<Self, AdapterError> {
        let raw = image.raw_bytes();
        if bytes != raw {
            return Err(AdapterError::ImageMismatch(format!(
                "caller bytes len={} differ from image.raw_bytes len={}",
                bytes.len(),
                raw.len()
            )));
        }
        Self::from_image(image)
    }

    /// 直接从已解码 / 已链接的 owned [`Program`] 懒降级（内存与 Mod 链接主入口）。
    ///
    /// 与 [`AdaptedImage::from_bytes`] 的区别：调用方已持有 `Program<'static>`
    /// （如 `w28_l3_program_link::link_manifest_containers` 的链接产物），无需
    /// `Program::encode` → [`AdaptedImage::from_bytes`] 往返解码；`call_args` 直接取自
    /// 程序自身。不持有 `ProgramImage` 的装载统计与形参表校验（与 `from_bytes` 同口径）。
    pub fn from_program(program: Program<'static>) -> Result<Self, AdapterError> {
        Self::from_program_with_stats(program, 0, 0)
    }

    /// [`AdaptedImage::from_program`] 的内部实现；字节入口借此保留 `mapped_bytes` 观测值。
    fn from_program_with_stats(
        mut program: Program<'static>,
        mapped_bytes: u64,
        strings_bytes: u64,
    ) -> Result<Self, AdapterError> {
        // 内存/Mod 路径调用点本就 owned：move 进 boot，不再 clone 一份。
        let call_args = std::mem::take(&mut program.call_args);
        Self::assemble_lazy(
            program,
            call_args,
            None,
            None,
            ImageCheckReport::default(),
            mapped_bytes,
            strings_bytes,
            1,
            None,
        )
    }

    /// 仅凭 `program.erbc` 字节降级（不持有 `ProgramImage` 的装载统计与形参表校验）。
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, AdapterError> {
        let prog = program::decode(bytes).map_err(AdapterError::Decode)?;
        let prog_owned = prog.into_owned();
        Self::from_program_with_stats(prog_owned, bytes.len() as u64, 0)
    }

    /// 是否走 W7-LAZY 按函数懒降级路径（`from_image` / `from_bytes` 为 true）。
    pub fn is_lazy(&self) -> bool {
        self.lazy.is_some()
    }

    /// 懒降级计数快照（eager 镜像返回 None）。
    pub fn lazy_stats(&self) -> Option<LazyStats> {
        self.lazy.as_deref().map(|l| l.stats)
    }

    /// 懒降级独立计时快照（eager 镜像返回 None）；与语义计数 [`Self::lazy_stats`] 分离。
    pub fn lazy_timing_stats(&self) -> Option<LazyTimingStats> {
        self.lazy.as_deref().map(|l| l.timing)
    }

    /// 确保 `fn_id` 的函数体已降级（幂等）。eager 镜像直接 Ok；懒路径首次调用触发
    /// 该函数 lowering 并发布语句窗口（`FuncMeta.entry/end`），失败缓存并重放同一错误。
    pub fn ensure_function(&mut self, fn_id: FnId) -> Result<(), rusera_vm_exec::PrepareError> {
        let AdaptedImage {
            inner,
            deferred,
            lazy,
            gap_classes,
            ..
        } = self;
        let Some(state) = lazy.as_deref_mut() else {
            return Ok(());
        };
        let before = deferred.len();
        state.ensure(fn_id, inner, deferred)?;
        let is_param_sentinel = deferred.len() == before + 1
            && state
                .fn_params
                .get(fn_id as usize)
                .is_some_and(|summary| summary.unsupported.is_some());
        for gap in &deferred[before..] {
            let class = if is_param_sentinel {
                GapNeutral::Statement
            } else {
                state
                    .prog
                    .code
                    .get(gap.pc as usize)
                    .map_or(GapNeutral::Statement, |ins| {
                        lazy::gap_class_for_opcode(ins.op)
                    })
            };
            gap_classes.push(class);
        }
        Ok(())
    }

    /// 懒降级状态里烤入的全局 `#DIM` 装载计划（`LazyState.globals`）。
    ///
    /// r25 起生产主链经 [`Self::from_image_with_global_plan`] 把真实 seed plan 传入，
    /// 故 exec 降级实际消费的就是这份；eager 镜像（`lazy=None`）返回 `None`。
    pub fn boot_global_plan(&self) -> Option<&GlobalPlan> {
        self.lazy.as_deref().map(|state| &state.globals)
    }

    /// erbc 入口函数名（`functions[entry_function].name`）。
    pub fn entry_function_name(&self) -> &str {
        &self.entry_name
    }

    /// erbc 入口函数索引（直接取 `program.entry_function`，不按名字 `MAIN` 猜）。
    pub fn entry_function_id(&self) -> FnId {
        self.entry_id
    }

    /// Named `LOCAL`/`LOCALS` window for an existing function (`Some(tbase)`),
    /// or `None` for an out-of-range function id. Read-only, allocation-free.
    pub fn func_local_window(&self, fn_id: FnId) -> Option<u32> {
        self.local_windows.get(fn_id as usize).copied()
    }

    /// 适配后的 `FlatImage`（测试/调试观察用）。
    pub fn flat(&self) -> &FlatImage {
        &self.inner
    }

    /// 从 `ProgramImage` 适配时实际取用的访问器校验摘要。
    pub fn image_checks(&self) -> &ImageCheckReport {
        &self.checks
    }

    /// 适配期未能静态降级的 erbc 指令清单（执行流落入即 `UnsupportedStatement`）。
    ///
    /// 空清单表示整份程序已全量静态降级；非空时每项给出 erbc pc、对应 exec 语句下标与原因。
    pub fn deferred_gaps(&self) -> &[DeferredGap] {
        &self.deferred
    }
}
