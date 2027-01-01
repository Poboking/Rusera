//! W28-R2-L3 r16：runtime 一次性 boot 装载门面（生产一次装载主链的 runtime 独占收口）。
//!
//! 把 r13/r15 已落地的零件收成一条链，供 session/desktop/realturn 替换现有「分点手工组合」
//! （现状调用点在禁改面：`rusera-desktop/src/session.rs:558/562`、`rusera-desktop/src/legacy.rs:279/283`、
//! `rusera-realturn/src/driver.rs:470/478/502`；本路只提供门面与接缝，不擅自改这些调用点）：
//!
//! 1. [`ProgramImage::open`] 打开 erbc-out 三文件（`program.erbc`/`program.meta`/`program.stmt.idx`）；
//! 2. [`AdaptedImage::from_image`] 走 lazy 适配（只预降入口函数，与 desktop session.rs:544 同口径）；
//! 3. [`build_global_plan`] 从 `program.meta` 的 global-dims 段建全局变量装载计划；
//! 4. [`load_game_data_bundle_from_image`] 一次性装 sizes + GameBase + 29 槽关键字表/ERD，
//!    告警在 bundle 内按 size→gamebase→keyword 归并（r15）。
//!
//! 内存 Program 路径（Mod 链接/解码产物，无 `ProgramImage`）走 [`RuntimeBoot::from_program`]：
//! `AdaptedImage::from_program` + 调用方提供的 keyword 声明（内存路径无 `image.keyword_var_decls`），
//! global plan 为空（无 BootMeta）。
//!
//! 游戏数据装载本身 infallible（缺 CSV/ERD 回默认并在 report 留计数/告警）；只有 IR 打开与适配是硬错误。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use rusera_vm_exec::KeywordVarMeta;
use rusera_vm_ir::program::Program;
use rusera_vm_ir::{BootMeta, LoadError, LoadOptions, ProgramImage};

use crate::game_data_bundle::{
    load_game_data_bundle, load_game_data_bundle_resolved_with_erd_handle, GameDataBundle,
};
use crate::global_dims::{
    build_global_plan_shared, project_erd_keyword_decls, project_erd_keyword_decls_shared,
    GlobalPlan,
};
use crate::keyword_tables::ErdSourcePrefetch;
use crate::{AdaptedImage, AdapterError};

/// boot 装载硬错误：IR 映像打开或 lazy 适配失败；游戏数据装载不产生硬错误。
#[derive(Debug)]
pub enum RuntimeBootError {
    /// `ProgramImage::open` 失败（容器/CRC/meta 解码/版本门）。
    Load(LoadError),
    /// `AdaptedImage::from_image` / `from_program` 失败（decoded/verify/boot_lazy/入口降级）。
    Adapt(AdapterError),
}

impl std::fmt::Display for RuntimeBootError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RuntimeBootError::Load(e) => write!(f, "boot 装载 IR 映像失败: {e}"),
            RuntimeBootError::Adapt(e) => write!(f, "boot 适配镜像失败: {e}"),
        }
    }
}

impl std::error::Error for RuntimeBootError {}

/// 一次生产 boot 的完整产物。
///
/// - `erbc_dir`：磁盘路径为 `Some`（erbc-out 目录，可经 [`RuntimeBoot::erbc_path`] 取 `program.erbc`）；
///   内存 Program 路径为 `None`。
/// - `image`：磁盘路径为 `Some`（持有 `ProgramImage`，`meta()`/`functions()`/`raw_bytes()` 可用）；
///   内存 Program 路径为 `None`。
/// - `adapted`：lazy 适配镜像（`is_lazy() == true`），执行期按需降级函数体。
/// - `global_plan`：`program.meta` global-dims 装载计划（内存路径为空）。
/// - `game_data`：sizes + GameBase + 关键字表/ERD 与归并告警（r15 统一入口）。
///
/// 不派生 `Debug`：`ProgramImage` 未实现 `Debug`；需要诊断时逐字段打印。
pub struct RuntimeBoot {
    pub erbc_dir: Option<PathBuf>,
    /// 实际打开的 ERBC 文件路径；标准入口为 `<erbc_dir>/program.erbc`，
    /// [`Self::open_with_paths`] 可为任意文件名。内存路径为 `None`。
    pub erbc_file: Option<PathBuf>,
    pub image: Option<ProgramImage>,
    pub adapted: AdaptedImage,
    pub global_plan: GlobalPlan,
    pub game_data: GameDataBundle,
}

impl RuntimeBoot {
    /// 磁盘 erbc 目录 + 游戏根的一次性 boot（生产主链唯一入口）。
    ///
    /// - `erbc_dir`：含 `program.erbc`/`program.meta`/`program.stmt.idx` 的目录（通常即 erbc.v1）。
    /// - `game_root`：含 `CSV/`、`ERB/`、`emuera.config` 的游戏根；缺 CSV 时 bundle 回默认。
    /// - `use_erd`：是否装载 ERD 用户字典（调用侧通常先经 [`crate::read_use_erd_config`] 读配置）。
    ///   为 `true` 时门面内部后台启动 ERD 目录遍历，与 IR 打开/lazy 适配 CPU 段重叠
    ///   （同 [`AdaptedImage::open_with_erd_prefetch`]，lib.rs:307），bundle 装载前 join。
    /// - `options`：IR 装载选项（块窗口等），生产用 [`LoadOptions::default`]。
    pub fn open(
        erbc_dir: &Path,
        game_root: &Path,
        use_erd: bool,
        options: LoadOptions,
    ) -> Result<Self, RuntimeBootError> {
        let erbc_file = erbc_dir.join("program.erbc");
        let meta_file = erbc_dir.join("program.meta");
        let stmt_file = erbc_dir.join("program.stmt.idx");
        Self::open_resolved(
            erbc_dir.to_path_buf(),
            &erbc_file,
            &meta_file,
            &stmt_file,
            game_root,
            use_erd,
            options,
        )
    }

    /// 显式三文件入口：ERBC 容器、`program.meta`、`program.stmt.idx` 可用任意文件名/别名路径。
    ///
    /// 与 [`Self::open`] 共用同一校验、适配与游戏数据装配链；`erbc_dir` 记录 ERBC 的父目录
    ///（空父目录归一为 `.`），[`Self::erbc_path`] 返回本入口实际使用的 ERBC 文件路径。
    /// 侧车不存在/不可读/格式损坏仍分别由 `ProgramImage::open` 返回 `LoadError`。
    pub fn open_with_paths(
        erbc_path: &Path,
        meta_path: &Path,
        stmt_idx_path: &Path,
        game_root: &Path,
        use_erd: bool,
        options: LoadOptions,
    ) -> Result<Self, RuntimeBootError> {
        let erbc_dir = erbc_path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."))
            .to_path_buf();
        Self::open_resolved(
            erbc_dir,
            erbc_path,
            meta_path,
            stmt_idx_path,
            game_root,
            use_erd,
            options,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn open_resolved(
        erbc_dir: PathBuf,
        erbc_path: &Path,
        meta_path: &Path,
        stmt_idx_path: &Path,
        game_root: &Path,
        use_erd: bool,
        options: LoadOptions,
    ) -> Result<Self, RuntimeBootError> {
        let perf_start = std::time::Instant::now();
        let perf_file = game_root.join("update").join("rusera-boot-perf.txt");
        let mut perf_out = String::new();
        let t_image = std::time::Instant::now();
        let image = ProgramImage::open(erbc_path, meta_path, stmt_idx_path, &options)
            .map_err(RuntimeBootError::Load)?;
        perf_out.push_str(&format!("image_open={}ms\n", t_image.elapsed().as_millis()));
        // IR 打开成功后再启动预取线程，避免装载失败路径遗留 detached worker。
        let erd_handle = if use_erd {
            let root = game_root.to_path_buf();
            Some(std::thread::spawn(move || {
                ErdSourcePrefetch::discover(&root)
            }))
        } else {
            None
        };
        // W28-L3 r27：`image.decoded()`（整份 erbc 重解 + into_owned，debug 下约
        // 1.3–1.8s CPU）与主线程 decls/bundle/global_plan（CSV/ERD 装载，约 0.3–0.5s）无数据
        // 依赖，放 scoped 线程并行；join 后走 `from_owned_image_program` 跳过重复 decoded。
        // r26 的 ERD 发现句柄仍在 bundle 内 join（与 CSV 构建并行），不受影响。
        let (game_data, global_plan, decode_join, mapped_join, expr_join, phase_ms) =
            std::thread::scope(|s| {
                let decode_handle = s.spawn(|| {
                    let t = std::time::Instant::now();
                    let r = image.decoded_lazy_shell_compact().map(|p| p.into_owned());
                    (r, t.elapsed().as_millis())
                });
                let mapped_handle = s.spawn(|| {
                    let t = std::time::Instant::now();
                    let r = image.mapped_stmt_pool();
                    (r, t.elapsed().as_millis())
                });
                let expr_handle = s.spawn(|| {
                    let t = std::time::Instant::now();
                    let r = image.mapped_expr_pool();
                    (r, t.elapsed().as_millis())
                });
            // r26：先从镜像 meta 轻量投影 ERD 声明（不建整份空 seed GlobalPlan），解开
            // bundle↔adapted 循环；再载 CSV/ERD seed，最后以真实 seed plan 装配 adapted，
            // 使 boot_lazy 烤入的内层 plan 与外层同源（r25 seed-threading）。
            // 第一遍在真实 VariableSize 装载后投影声明（VARSIZE 已可折）；名字表装载后
            // 若有依赖 GETNUM 的维度解析出更大 extent，再以最终声明做至多两轮不动点重载。
            let mut used_decls = Vec::new();
            let t_bundle = std::time::Instant::now();
            let mut game_data = load_game_data_bundle_resolved_with_erd_handle(
                game_root,
                use_erd,
                erd_handle,
                |_sizes, var_sizes| {
                    used_decls =
                        project_erd_keyword_decls(image.meta(), var_sizes, &HashMap::new());
                    used_decls.clone()
                },
            );
            let mut shared_tables = None;
            for _ in 0..2 {
                // 把本轮表零拷贝移入 Arc；project/build 只克隆引用计数。若声明变化需要重载，
                // `game_data` 整体换成新 bundle；收敛时下方 try_unwrap 把原表零拷贝还回。
                let shared_var_sizes = Arc::new(std::mem::take(&mut game_data.var_sizes));
                let shared_keyword_fold = Arc::new(std::mem::take(&mut game_data.keyword_fold));
                let next_decls = project_erd_keyword_decls_shared(
                    image.meta(),
                    Arc::clone(&shared_var_sizes),
                    Arc::clone(&shared_keyword_fold),
                );
                if next_decls == used_decls {
                    shared_tables = Some((shared_var_sizes, shared_keyword_fold));
                    break;
                }
                used_decls = next_decls;
                game_data = load_game_data_bundle(game_root, use_erd, &used_decls, None);
            }
            let (shared_var_sizes, shared_keyword_fold) = shared_tables.unwrap_or_else(|| {
                (
                    Arc::new(std::mem::take(&mut game_data.var_sizes)),
                    Arc::new(std::mem::take(&mut game_data.keyword_fold)),
                )
            });
            let bundle_ms = t_bundle.elapsed().as_millis();
            let t_plan = std::time::Instant::now();
            let global_plan = build_global_plan_shared(
                image.meta(),
                Arc::clone(&shared_var_sizes),
                Arc::clone(&shared_keyword_fold),
            );
            // 配置在 build 返回时已释放；正常仅剩本线程两个 Arc，try_unwrap 零拷贝还原。
            // 若未来配置长期持有引用，才走 clone 兜底保证 GameDataBundle 字段完整。
            game_data.var_sizes =
                Arc::try_unwrap(shared_var_sizes).unwrap_or_else(|a| (*a).clone());
            game_data.keyword_fold =
                Arc::try_unwrap(shared_keyword_fold).unwrap_or_else(|a| (*a).clone());
            (
                game_data,
                global_plan,
                decode_handle.join(),
                mapped_handle.join(),
                expr_handle.join(),
                (bundle_ms, t_plan.elapsed().as_millis()),
            )
        });
        let (bundle_ms, plan_ms) = phase_ms;
        let decoded_prog = match decode_join {
            Ok((Ok(p), ms)) => { perf_out.push_str(&format!("decode_shell={ms}ms\n")); p }
            Ok((Err(e), _)) => return Err(RuntimeBootError::Adapt(AdapterError::Decode(e.to_string()))),
            Err(e) => {
                return Err(RuntimeBootError::Adapt(AdapterError::Decode(format!(
                    "decoded 线程 panic: {e:?}"
                ))))
            }
        };
        let mapped_pool = match mapped_join {
            Ok((Ok(m), ms)) => { perf_out.push_str(&format!("mapped_stmt={ms}ms\n")); std::sync::Arc::new(m) }
            Ok((Err(e), _)) => return Err(RuntimeBootError::Adapt(AdapterError::Decode(e.to_string()))),
            Err(e) => {
                return Err(RuntimeBootError::Adapt(AdapterError::Decode(format!(
                    "mapped pool 线程 panic: {e:?}"
                ))))
            }
        };
        let expr_pool = match expr_join {
            Ok((Ok(m), ms)) => { perf_out.push_str(&format!("mapped_expr={ms}ms\n")); std::sync::Arc::new(m) }
            Ok((Err(e), _)) => return Err(RuntimeBootError::Adapt(AdapterError::Decode(e.to_string()))),
            Err(e) => {
                return Err(RuntimeBootError::Adapt(AdapterError::Decode(format!(
                    "mapped expr pool 线程 panic: {e:?}"
                ))))
            }
        };
        // 真实 plan 传入 boot_lazy：槽位基址/初值/var_dims 在烤入前即按真实折叠布局确定，
        // 避免事后替换 LazyState.globals 导致的全局槽越界（r24 已证伪事后注入）。
        // 段 2/段 3 节点与语句、局部串全部不物化进 `Program`（极简壳），由映射池按需供给。
        let t_adapt = std::time::Instant::now();
        let adapted = AdaptedImage::from_shell_owned_with_expr(
            &image,
            decoded_prog,
            global_plan.clone(),
            mapped_pool,
            Some(expr_pool),
        )
        .map_err(RuntimeBootError::Adapt)?;
        perf_out.push_str(&format!(
            "bundle={bundle_ms}ms plan={plan_ms}ms adapt={}ms scope_total_from_image≈? total_before_advise={}ms\n",
            t_adapt.elapsed().as_millis(),
            perf_start.elapsed().as_millis(),
        ));
        let _ = std::fs::write(&perf_file, &perf_out);
        // 解码与适配结束后 erbc 只读映射的主要访问已完成：立即让内核回收 clean file-backed
        // 驻留页（映射保持有效，后续按需缺页回读）。这一步把启动期 touched 的 200+ MB 文件页
        // 从 PSS 中释放，但不改变任何零拷贝视图/语义。
        image.advise_raw_dontneed();
        Ok(Self {
            erbc_dir: Some(erbc_dir),
            erbc_file: Some(erbc_path.to_path_buf()),
            image: Some(image),
            adapted,
            global_plan,
            game_data,
        })
    }

    /// 内存 `Program<'static>` 主入口（Mod 链接 / `Program::decode` 产物）。
    ///
    /// 与 [`Self::open`] 的差异：无 `ProgramImage`（`image=None`、`meta()=None`、`global_plan` 为空）；
    /// keyword 声明由调用方显式提供（内存路径没有 `image.keyword_var_decls()`），无声明时传 `&[]`。
    pub fn from_program(
        game_root: &Path,
        program: Program<'static>,
        use_erd: bool,
        decls: &[KeywordVarMeta],
    ) -> Result<Self, RuntimeBootError> {
        let adapted = AdaptedImage::from_program(program).map_err(RuntimeBootError::Adapt)?;
        let global_plan = GlobalPlan::default();
        let game_data = load_game_data_bundle(game_root, use_erd, decls, None);
        Ok(Self {
            erbc_dir: None,
            erbc_file: None,
            image: None,
            adapted,
            global_plan,
            game_data,
        })
    }

    /// 归并后的游戏数据装载告警（size → GameBase → 关键字表/ERD）。
    pub fn warnings(&self) -> &[String] {
        self.game_data.warnings()
    }

    /// 磁盘路径的 `BootMeta`（内存路径为 `None`）。
    pub fn meta(&self) -> Option<&BootMeta> {
        self.image.as_ref().map(ProgramImage::meta)
    }

    /// 是否走 lazy 函数降级（`from_image`/`from_program` 均为 true）。
    pub fn is_lazy(&self) -> bool {
        self.adapted.is_lazy()
    }

    /// erbc-out 目录（磁盘路径为 `Some`；内存 Program 为 `None`）。
    pub fn erbc_dir(&self) -> Option<&Path> {
        self.erbc_dir.as_deref()
    }

    /// `program.erbc` 完整路径（磁盘路径为 `Some`；内存路径为 `None`）。
    pub fn erbc_path(&self) -> Option<PathBuf> {
        self.erbc_file.clone()
    }

    /// lazy 适配镜像只读访问（执行期按需降级；调用方也可直接用 `boot.adapted` 字段）。
    pub fn adapted(&self) -> &AdaptedImage {
        &self.adapted
    }

    /// 全局 `#DIM` 装载计划只读访问。
    pub fn global_plan(&self) -> &GlobalPlan {
        &self.global_plan
    }

    /// 游戏数据 bundle 只读访问（`game_data.keywords` / `.sizes` / `.game_base` / `.report`）。
    pub fn game_data(&self) -> &GameDataBundle {
        &self.game_data
    }

    /// 按值拆解为各部件，供 l1/l4 在禁改调用点一次替换后逐字段移动（`AdaptedImage`/`ProgramImage` 非 Clone）。
    pub fn into_parts(self) -> BootParts {
        BootParts {
            erbc_dir: self.erbc_dir,
            erbc_file: self.erbc_file,
            image: self.image,
            adapted: self.adapted,
            global_plan: self.global_plan,
            game_data: self.game_data,
        }
    }
}

/// [`RuntimeBoot::into_parts`] 的按值拆解产物。
pub struct BootParts {
    pub erbc_dir: Option<PathBuf>,
    pub erbc_file: Option<PathBuf>,
    pub image: Option<ProgramImage>,
    pub adapted: AdaptedImage,
    pub global_plan: GlobalPlan,
    pub game_data: GameDataBundle,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::default_fixtures_root;
    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    static SEQ: AtomicU64 = AtomicU64::new(0);

    struct TempRoot(PathBuf);

    impl TempRoot {
        fn new(tag: &str) -> Self {
            let n = SEQ.fetch_add(1, Ordering::Relaxed);
            let dir =
                std::env::temp_dir().join(format!("rusera-boot-{tag}-{}-{n}", std::process::id()));
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
        fn path(&self) -> &Path {
            &self.0
        }
        fn write(&self, rel: &str, bytes: &[u8]) {
            let p = self.0.join(rel);
            if let Some(parent) = p.parent() {
                fs::create_dir_all(parent).unwrap();
            }
            fs::write(p, bytes).unwrap();
        }
    }

    impl Drop for TempRoot {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn small_fixture() -> PathBuf {
        default_fixtures_root().join("kernel-m0").join("erbc-out")
    }

    /// 真实语料只从调用方显式环境选择，禁止指向其他 worktree 的绝对路径。
    /// 两项真实语料测试默认 `#[ignore]`；显式 `--ignored` 但未配置或目录不完整时直接失败。
    fn real_corpus_dir() -> PathBuf {
        let raw = std::env::var_os("RUSERA_ERBC_DIR").unwrap_or_else(|| {
            panic!("RUSERA_ERBC_DIR must point to <erbcc>/build/erbc-out/erbc.v1 for ignored corpus tests")
        });
        let dir = PathBuf::from(raw);
        assert!(
            dir.join("program.erbc").is_file(),
            "RUSERA_ERBC_DIR does not contain program.erbc: {}",
            dir.display()
        );
        dir
    }

    #[test]
    fn open_small_fixture_boot_composes_all_layers() {
        let fx = small_fixture();
        if !fx.join("program.erbc").is_file() {
            eprintln!("skip: 小夹具缺失 {fx:?}");
            return;
        }
        let game = TempRoot::new("open");
        let boot = RuntimeBoot::open(&fx, game.path(), false, LoadOptions::default())
            .expect("RuntimeBoot::open 小夹具");
        assert!(boot.image.is_some());
        assert!(boot.meta().is_some());
        assert!(boot.is_lazy());
        assert!(!boot.adapted.entry_name.is_empty());
        // 空游戏根：bundle 回默认、不 panic、无告警。
        assert!(!boot.game_data.csv_dir_present);
        assert!(boot.warnings().is_empty());
        // r17：erbc 路径、只读访问器与 into_parts 拆解。
        assert!(boot
            .erbc_path()
            .is_some_and(|p| p.ends_with("program.erbc")));
        assert!(boot.adapted().is_lazy());
        let parts = boot.into_parts();
        assert!(parts.image.is_some() && parts.erbc_dir.is_some());
        assert!(parts.adapted.is_lazy());
        assert!(!parts.game_data.csv_dir_present);
        // use_erd=true：门面内部后台 ERD 预取线程在空游戏根上 join 并回默认，不 panic。
        let boot_erd = RuntimeBoot::open(&fx, game.path(), true, LoadOptions::default())
            .expect("RuntimeBoot::open use_erd 预取路径");
        assert!(boot_erd.is_lazy());
        assert!(boot_erd.adapted().is_lazy());
    }

    #[test]
    fn open_with_paths_accepts_nonstandard_sidecar_names_and_fails_closed() {
        let fx = small_fixture();
        if !fx.join("program.erbc").is_file() {
            eprintln!("skip: 小夹具缺失 {fx:?}");
            return;
        }
        let root = TempRoot::new("explicit-sidecars");
        let erbc = root.path().join("custom.erbc");
        let meta = root.path().join("custom.meta");
        let stmt = root.path().join("custom.idx");
        fs::copy(fx.join("program.erbc"), &erbc).unwrap();
        fs::copy(fx.join("program.meta"), &meta).unwrap();
        fs::copy(fx.join("program.stmt.idx"), &stmt).unwrap();
        let game = TempRoot::new("explicit-game");
        let boot = RuntimeBoot::open_with_paths(
            &erbc,
            &meta,
            &stmt,
            game.path(),
            false,
            LoadOptions::default(),
        )
        .expect("explicit nonstandard sidecars must boot");
        assert_eq!(boot.erbc_path().as_deref(), Some(erbc.as_path()));
        assert_eq!(boot.erbc_dir(), Some(root.path()));
        assert!(boot.is_lazy() && boot.meta().is_some());
        let parts = boot.into_parts();
        assert_eq!(parts.erbc_file.as_deref(), Some(erbc.as_path()));

        let missing = root.path().join("missing.meta");
        let err = RuntimeBoot::open_with_paths(
            &erbc,
            &missing,
            &stmt,
            game.path(),
            false,
            LoadOptions::default(),
        )
        .err()
        .expect("missing explicit meta must fail");
        assert!(matches!(err, RuntimeBootError::Load(_)), "{err}");
    }

    #[test]
    fn from_memory_program_boot_uses_empty_image_and_bundle() {
        let fx = small_fixture();
        if !fx.join("program.erbc").is_file() {
            eprintln!("skip: 小夹具缺失 {fx:?}");
            return;
        }
        let image = ProgramImage::open(
            &fx.join("program.erbc"),
            &fx.join("program.meta"),
            &fx.join("program.stmt.idx"),
            &LoadOptions::default(),
        )
        .expect("open fixture image");
        let program = image.decoded().expect("decoded").into_owned();

        let game = TempRoot::new("prog");
        game.write("CSV/VariableSize.csv", b"ITEMNAME,1200\n");
        let boot = RuntimeBoot::from_program(game.path(), program, false, &[])
            .expect("RuntimeBoot::from_program");
        assert!(boot.image.is_none());
        assert!(boot.meta().is_none());
        assert!(boot.is_lazy());
        assert_eq!(boot.game_data.sizes.max_data_list[6], 1200);
        assert!(boot.game_data.csv_dir_present);
        // 内存 Program 路径无 erbc 目录/路径。
        assert!(boot.erbc_dir().is_none());
        assert!(boot.erbc_path().is_none());
        assert!(boot.adapted().is_lazy());
    }

    #[test]
    #[ignore = "requires RUSERA_ERBC_DIR=<erbcc>/build/erbc-out/erbc.v1"]
    fn open_real_corpus_boot_lazy_and_global_plan() {
        let dir = real_corpus_dir();
        let game = TempRoot::new("real");
        let boot = RuntimeBoot::open(&dir, game.path(), false, LoadOptions::default())
            .expect("真实语料 RuntimeBoot::open");
        assert!(boot.image.is_some());
        assert!(boot.is_lazy());
        assert!(!boot.adapted.entry_name.is_empty());
        assert!(
            boot.global_plan.decl_count() > 0,
            "真实语料应有 global-dims 装载计划"
        );
        // 空游戏根 CSV：bundle 默认、缺文件静默无告警。
        assert!(!boot.game_data.csv_dir_present);
        assert!(boot.warnings().is_empty());
    }

    #[test]
    #[ignore = "requires RUSERA_ERBC_DIR=<erbcc>/build/erbc-out/erbc.v1"]
    fn open_real_corpus_seeds_csv_varsize_into_adapted_plan() {
        // W28-L3 r25：seed-threading 端到端断言。真实语料 `addGemDateRecord` 声明为
        // `#DIM CHARADATA addGemDateRecord, VARSIZE("PALAM")`（program.meta:383019）；
        // 仅给临时根写一行 VariableSize.csv（PALAM,1200），boot 前投影成 var_sizes seed，
        // 经 from_image_with_global_plan 烤进 LazyState.globals。
        let dir = real_corpus_dir();
        let game = TempRoot::new("palam");
        game.write("CSV/VariableSize.csv", b"PALAM,1200\n");
        let boot = RuntimeBoot::open(&dir, game.path(), false, LoadOptions::default())
            .expect("seeded RuntimeBoot::open");
        // exec 降级实际消费的内层 LazyState.globals 必须已折叠，而非 unsupported。
        let inner = boot
            .adapted
            .boot_global_plan()
            .expect("lazy adapted carries boot global plan");
        let record = inner
            .lookup("addGemDateRecord")
            .expect("addGemDateRecord declared");
        assert!(
            record.unsupported.is_none(),
            "VARSIZE(\"PALAM\") must fold with CSV seed, got {:?}",
            record.unsupported
        );
        assert_eq!(record.dims, vec![1200]);
        assert!(record.is_chara, "CHARADATA flag preserved");
        // 外层 RuntimeBoot.global_plan 与内层同源同值（单一语义拥有者）。
        let outer = boot
            .global_plan
            .lookup("addGemDateRecord")
            .expect("outer addGemDateRecord");
        assert_eq!(outer.dims, vec![1200]);
        assert!(outer.unsupported.is_none());
    }
}
