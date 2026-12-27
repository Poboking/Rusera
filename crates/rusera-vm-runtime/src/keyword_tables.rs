//! W7-KEYWORD：运行期关键字表装载（系统 CSV 表 + ERD 用户关键字字典）。
//!
//! ## 语义锚（4.981 C# / Kotlin 移植）
//! - 系统 CSV 表：`ConstantData.cs:2070-2168`（`loadDataTo`）、`:822-869`（关键字/别名
//!   字典构建，循环升序 + `ContainsKey` 首定义优先）、`:2173-2235`（`loadAliases`）；
//!   Kotlin `CsvLoader.loadNameTable` / `loadAliases`。
//! - ERD 用户字典：Kotlin `UserKeywordTables.kt`（`discover` / `namesByIndex` / `load` /
//!   `install`）与 `GameSession.kt:1182-1193,1301-1314`（`Config.UseERD` 门控）；
//!   C# `ErhLoader.cs:342-388`（`PrepareERDFileNames`）、`ConstantData.cs:1035-1157`
//!   （`UserDefineLoadData`）。
//! - 编码/行文法：Kotlin `DetectedTextDecoder.kt`（BOM → 严格 UTF-8 → 严格 CP932）、
//!   `CsvLoader.readEnabledLines`（`;!;`/`;^;` 跳过标记、`{` `}` 行连接）。
//! - `Config.UseERD` 默认 true：`ConfigData.cs:134`（`"Use ERD"`）。
//!
//! ## 与 C# 4.981 的口径差异（按 Kotlin 移植，记 TODO(verify)）
//! - C# `ConstantData.cs:818,872-895` 的 `ERD_PRESET`（`mergePresetErdFromErbDir`，扫描
//!   ERB 目录 `*.erd` 按预设表名合并）Kotlin 移植未实现；本装载器随 Kotlin，不做预设合并。
//! - `KeywordTable` 的编号为 `u32`：负编号别名（C# `int.TryParse` 允许负数）无法登记，
//!   装载时记告警并跳过（C# 里负编号只会让 `GETNUM` 返回负数，语料未使用）。
//! - `STR`（slot 10）**不建关键字反查表**（C# `ConstantData.cs:711-716` 仅跳过 nameToIntDics/
//!   aliases；Kotlin `indexKeywords = slot != 10`），但 `Str.csv` 仍装载进前向名字表并注册为
//!   `csv("Str")`（W25-L2/L3），供 L1 `apply_csv_names` 回填 `Storage::GStr1`。
//! - 约定：ERD 字典键 = 变量名 ASCII 大写（1 维 `NAME`，多维 `NAME@(e+1)`，`e` 为 0 基维度）；
//!   多维各维独立建表（Kotlin `UserKeywordTables.install`）。`global_dims` 已支持 CHARADATA
//!   扁平槽位并保留 `is_chara_data` 元数据；但本装载器 `build_erd_tables` 当前显式过滤
//!   `rank >= 1 && !is_chara_data`，即 **CHARADATA 尚不建 ERD 关键字表**（不会挂错偏移），
//!   待角色命名空间/关键字接线后另行放开。

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use rusera_vm_exec::{FlatStmtSource, KeywordTable, KeywordTables, KeywordVarMeta};
use rusera_vm_store::layout_generated::CSV_FILES;

/// `Str.csv` 在 `CSV_FILES` 中的槽号：其值只进前向名字表，不建别名/关键字反查。
const STR_CSV_SLOT: usize = 10;

/// `#DIM` 装载期 `GETNUM` 折叠投影：大写表/ERD 键 → 关键字 → 编号。
///
/// 与 [`KeywordTables`] 同批装载、在同一插入点镜像采集（`KeywordTable.by_name` 为 exec 私有，
/// 无法事后枚举）；键口径与 `KeywordTables.csv`（表 id）/`KeywordTables.erd`（`NAME`/`NAME@n`）一致。
pub type KeywordFoldTables = HashMap<String, HashMap<String, i64>>;

/// 关键字装载报告（告警为可忽略的纯数据；`warnings` 为空即静默）。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct KeywordLoadReport {
    /// 是否按 `USE ERD` 装载了用户 ERD 字典。
    pub use_erd: bool,
    /// 实际尝试读取的 ERD 源文件数（ERB 递归 `*.erd` + `<root>/CSV/*.csv`）。
    pub erd_files: usize,
    /// 实际找到的系统 CSV 表文件数（`<root>/CSV/<NAME>.csv`，不含 STR）。
    pub csv_files: usize,
    /// 注册进 `KeywordTables::erd` 的表数（含空表：Kotlin `registerKeywordTable` 无条件登记）。
    pub erd_tables: usize,
    /// 注册进 `KeywordTables::csv` 的表数。
    pub csv_tables: usize,
    /// 装载告警（坏行/重复关键字/重复登记/编码失败等）。
    pub warnings: Vec<String>,
}

impl KeywordLoadReport {
    /// 告警逐条文本（空 → 空迭代；宿主可据此静默）。
    pub fn warnings(&self) -> &[String] {
        &self.warnings
    }
}

/// 装载运行期关键字表：系统 CSV 表（`<root>/CSV`）+ 用户 ERD 字典（`use_erd` 为真时）。
///
/// - `decls`：镜像里所有用户 `#DIM` 声明（`FlatStmtSource::keyword_var_decls()`）。
/// - 缺 CSV / ERD 目录或空文件都是合法输入（对应表不注册，不报错）。
/// - 不 panic；读取/解码/语法问题进 `report.warnings`，坏文件整文件跳过。
pub fn load_keyword_tables(
    game_root: &Path,
    use_erd: bool,
    decls: &[KeywordVarMeta],
) -> (KeywordTables, KeywordLoadReport) {
    // Kotlin `GameDataLoader` 顺序：先 `VariableSizeLoader.load`（决定 `maxDataList`），再建
    // 名字表与 `VariableRegistry`（`VariableRegistry.kt:77` 的 `csvTables` 长度取 `maxDataList[slot]`）。
    let mut size_warnings = Vec::new();
    let (sizes, _found) =
        crate::var_size::load_variable_sizes_with_status(game_root, &mut size_warnings);
    let (tables, mut report) = load_keyword_tables_with_sizes(game_root, use_erd, decls, &sizes);
    if !size_warnings.is_empty() {
        // Kotlin `GameDataLoader` 共用同一条 warnings 通道：尺寸告警在前、关键字表告警在后。
        size_warnings.extend(report.warnings);
        report.warnings = size_warnings;
    }
    (tables, report)
}

/// CSV 系统表阶段的线程内产出（注册项 + 告警 + 计数 + GETNUM 折叠投影），主线程按旧顺序合并。
struct CsvBuild {
    registrations: Vec<(String, KeywordTable)>,
    fold: Vec<(String, HashMap<String, i64>)>,
    warnings: Vec<String>,
    csv_files: usize,
    csv_tables: usize,
}

/// ERD 用户字典阶段的线程内产出。
struct ErdBuild {
    registrations: Vec<(String, KeywordTable)>,
    fold: Vec<(String, HashMap<String, i64>)>,
    warnings: Vec<String>,
    erd_files: usize,
    erd_tables: usize,
}

/// 同 [`load_keyword_tables`]，但尺寸表由调用方提供（已从 `VariableSize.csv` 装载并经
/// `decideActualArraySize` 调和的 [`rusera_vm_store::VariableSizes`]）。
pub fn load_keyword_tables_with_sizes(
    game_root: &Path,
    use_erd: bool,
    decls: &[KeywordVarMeta],
    sizes: &rusera_vm_store::VariableSizes,
) -> (KeywordTables, KeywordLoadReport) {
    let (tables, report, _fold) =
        load_keyword_tables_with_sizes_inner(game_root, use_erd, decls, sizes, None);
    (tables, report)
}

/// 同 [`load_keyword_tables_with_sizes`]，额外返回 `#DIM` 装载期 `GETNUM` 折叠投影
/// （[`KeywordFoldTables`]），供 runtime boot 喂 `rusera_vm_fn::pc_dim_parse_config`。
pub fn load_keyword_tables_with_sizes_and_fold(
    game_root: &Path,
    use_erd: bool,
    decls: &[KeywordVarMeta],
    sizes: &rusera_vm_store::VariableSizes,
) -> (KeywordTables, KeywordLoadReport, KeywordFoldTables) {
    load_keyword_tables_with_sizes_inner(game_root, use_erd, decls, sizes, None)
}

/// W25-L3：同 [`load_keyword_tables_with_sizes`]，但 ERD 源文件发现（文件系统遍历，
/// 与 `decls` 无关）可由调用方在 `from_image` 期间后台预取，经 [`ErdSourcePrefetch`] 传入，
/// 使 360ms 级目录遍历与映像适配并行；预取内容与现场 `discover_erd_sources` 逐字一致。
pub fn load_keyword_tables_with_sizes_prefetched(
    game_root: &Path,
    use_erd: bool,
    decls: &[KeywordVarMeta],
    sizes: &rusera_vm_store::VariableSizes,
    erd_prefetch: Option<ErdSourcePrefetch>,
) -> (KeywordTables, KeywordLoadReport) {
    let (tables, report, _fold) = load_keyword_tables_with_sizes_inner(
        game_root,
        use_erd,
        decls,
        sizes,
        erd_prefetch.map(ErdPrefetch::Ready),
    );
    (tables, report)
}

pub(crate) fn load_keyword_tables_with_sizes_inner(
    game_root: &Path,
    use_erd: bool,
    decls: &[KeywordVarMeta],
    sizes: &rusera_vm_store::VariableSizes,
    erd: Option<ErdPrefetch>,
) -> (KeywordTables, KeywordLoadReport, KeywordFoldTables) {
    let mut tables = KeywordTables::new();
    let mut keyword_fold = KeywordFoldTables::new();
    let mut report = KeywordLoadReport {
        use_erd,
        ..KeywordLoadReport::default()
    };
    // 性能：CSV 系统表（写 `tables.csv`）与 ERD 用户字典（写 `tables.erd`）互不依赖，
    // 告警也各自收集；放 scoped 线程并行（旧实现串行 csv≈264ms + erd≈417ms ≈ 682ms）。
    // 线程只产出注册项/告警/计数，主线程按「先 CSV 后 ERD」的旧串行顺序合并：
    // 表注册结果与 `report.warnings` 顺序与串行逐字一致（CSV 告警在前、ERD 告警在后）。
    let (csv_join, erd_join) = std::thread::scope(|scope| {
        let h_csv = scope.spawn(|| build_csv_tables(game_root, sizes));
        let h_erd = scope.spawn(move || {
            if !use_erd {
                return None;
            }
            // 发现句柄在 ERD 工作线程内 join：与 CSV 表构建并行，避免调用方在 bundle 前阻塞。
            let prefetch = match erd {
                Some(ErdPrefetch::Ready(p)) => Some(p),
                Some(ErdPrefetch::Handle(h)) => match h.join() {
                    Ok(p) => Some(p),
                    Err(_) => {
                        // 预取线程 panic 不应把调用方一起炸掉：现场重扫并保留显式告警。
                        let (sources, total, mut warnings) = discover_erd_sources(game_root);
                        warnings.insert(
                            0,
                            "ERD prefetch worker panicked; rescanned synchronously".to_string(),
                        );
                        Some(ErdSourcePrefetch {
                            sources,
                            total,
                            warnings,
                        })
                    }
                },
                None => None,
            };
            Some(build_erd_tables(game_root, decls, prefetch))
        });
        (h_csv.join(), h_erd.join())
    });
    let csv = match csv_join {
        Ok(csv) => csv,
        Err(_) => CsvBuild {
            registrations: Vec::new(),
            fold: Vec::new(),
            warnings: vec!["CSV keyword worker panicked; CSV keyword tables skipped".to_string()],
            csv_files: 0,
            csv_tables: 0,
        },
    };
    let erd = match erd_join {
        Ok(erd) => erd,
        Err(_) if use_erd => Some(ErdBuild {
            registrations: Vec::new(),
            fold: Vec::new(),
            warnings: vec!["ERD keyword worker panicked; ERD keyword tables skipped".to_string()],
            erd_files: 0,
            erd_tables: 0,
        }),
        Err(_) => None,
    };
    for (table_id, table) in csv.registrations {
        tables.set_csv(table_id, table);
    }
    for (table_id, fold_table) in csv.fold {
        keyword_fold.insert(table_id.to_ascii_uppercase(), fold_table);
    }
    report.warnings.extend(csv.warnings);
    report.csv_files = csv.csv_files;
    report.csv_tables = csv.csv_tables;
    if let Some(erd) = erd {
        for (erd_name, table) in erd.registrations {
            tables.set_erd(erd_name, table);
        }
        for (erd_name, fold_table) in erd.fold {
            keyword_fold.insert(erd_name.to_ascii_uppercase(), fold_table);
        }
        report.warnings.extend(erd.warnings);
        report.erd_files = erd.erd_files;
        report.erd_tables = erd.erd_tables;
    }
    (tables, report, keyword_fold)
}

/// 便携入口：直接从镜像取 `keyword_var_decls()` 后 [`load_keyword_tables`]。
pub fn load_keyword_tables_from_image<S: FlatStmtSource + ?Sized>(
    game_root: &Path,
    use_erd: bool,
    image: &S,
) -> (KeywordTables, KeywordLoadReport) {
    load_keyword_tables(game_root, use_erd, &image.keyword_var_decls())
}

/// 同 [`load_keyword_tables_from_image`]，尺寸表由调用方提供。
pub fn load_keyword_tables_with_sizes_from_image<S: FlatStmtSource + ?Sized>(
    game_root: &Path,
    use_erd: bool,
    image: &S,
    sizes: &rusera_vm_store::VariableSizes,
) -> (KeywordTables, KeywordLoadReport) {
    load_keyword_tables_with_sizes(game_root, use_erd, &image.keyword_var_decls(), sizes)
}

/// W25-L3：同 [`load_keyword_tables_with_sizes_from_image`]，但 ERD 源发现用调用方预取结果。
pub fn load_keyword_tables_with_sizes_from_image_prefetched<S: FlatStmtSource + ?Sized>(
    game_root: &Path,
    use_erd: bool,
    image: &S,
    sizes: &rusera_vm_store::VariableSizes,
    erd_prefetch: Option<ErdSourcePrefetch>,
) -> (KeywordTables, KeywordLoadReport) {
    load_keyword_tables_with_sizes_prefetched(
        game_root,
        use_erd,
        &image.keyword_var_decls(),
        sizes,
        erd_prefetch,
    )
}

/// 读 `<game_root>/emuera.config` 的 `USE ERD`（`ConfigData.cs:134` 默认 true）。
///
/// 行文法：`KEY:VALUE`（首个 `:` 分隔，key 大小写不敏感）；bool 文法 `ConfigItem.cs:233-250`：
/// 整数（非零 true）、`YES`/`TRUE`/`前`、`NO`/`FALSE`/`後`；后出现的行覆盖前文。
pub fn read_use_erd_config(game_root: &Path) -> bool {
    // 兼容旧调用方：仍返回原 bool；非 NotFound 的读取故障经 stderr 明示，不再静默。
    let mut warnings = Vec::new();
    let value = read_use_erd_config_with_diagnostics(game_root, &mut warnings);
    for warning in warnings {
        eprintln!("{warning}");
    }
    value
}

/// 同 [`read_use_erd_config`]，但把读取失败诊断写入 `warnings` 供统一装载报告。
///
/// 文件不存在沿用官方默认 `USE ERD = true` 且不告警；存在却因权限/路径/IO 失败读不到时
/// 同样回落默认 true，但保留 `io::ErrorKind` 与路径上下文，调用方可展示/测试。
pub fn read_use_erd_config_with_diagnostics(game_root: &Path, warnings: &mut Vec<String>) -> bool {
    let path = game_root.join("emuera.config");
    let raw = match fs::read(&path) {
        Ok(raw) => raw,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return true,
        Err(err) => {
            warnings.push(format!(
                "{}: 读取失败（{:?}: {err}），USE ERD 回落默认 true",
                path.display(),
                err.kind()
            ));
            return true;
        }
    };
    let text =
        decode_keyword_text(&raw).unwrap_or_else(|| String::from_utf8_lossy(&raw).into_owned());
    let mut value = true;
    for line in split_lines(&text) {
        let Some((key, val)) = line.split_once(':') else {
            continue;
        };
        if key.trim().eq_ignore_ascii_case("USE ERD") {
            if let Some(b) = parse_bool(val.trim()) {
                value = b;
            }
        }
    }
    value
}

fn parse_bool(raw: &str) -> Option<bool> {
    match raw.to_uppercase().as_str() {
        "YES" | "TRUE" | "前" => Some(true),
        "NO" | "FALSE" | "後" => Some(false),
        _ => raw.parse::<i64>().ok().map(|v| v != 0),
    }
}

// ---------------------------------------------------------------------------
// 编码与行读取（Kotlin DetectedTextDecoder + CsvLoader.readEnabledLines）
// ---------------------------------------------------------------------------

/// Kr/Kotlin `DetectedTextDecoder` 口径：BOM（UTF-8 严格 / UTF-16·32 宽松）→ 严格 UTF-8 →
/// 严格 CP932（`rusera_vm_text::cp932::decode_strict`）；全部失败 → `None`（整文件跳过）。
fn decode_keyword_text(raw: &[u8]) -> Option<String> {
    if raw.starts_with(&[0xEF, 0xBB, 0xBF]) {
        return std::str::from_utf8(&raw[3..]).ok().map(str::to_string);
    }
    if raw.starts_with(&[0xFF, 0xFE, 0x00, 0x00]) {
        return Some(decode_utf32(&raw[4..], true));
    }
    if raw.starts_with(&[0xFF, 0xFE]) {
        return Some(decode_utf16(&raw[2..], true));
    }
    if raw.starts_with(&[0x00, 0x00, 0xFE, 0xFF]) {
        return Some(decode_utf32(&raw[4..], false));
    }
    if raw.starts_with(&[0xFE, 0xFF]) {
        return Some(decode_utf16(&raw[2..], false));
    }
    if let Ok(s) = std::str::from_utf8(raw) {
        return Some(s.to_string());
    }
    let units = rusera_vm_text::cp932::decode_strict(raw).ok()?;
    Some(String::from_utf16_lossy(&units))
}

fn decode_utf16(bytes: &[u8], little: bool) -> String {
    let mut units = Vec::with_capacity(bytes.len() / 2);
    let mut chunks = bytes.chunks_exact(2);
    for c in &mut chunks {
        units.push(if little {
            u16::from_le_bytes([c[0], c[1]])
        } else {
            u16::from_be_bytes([c[0], c[1]])
        });
    }
    let mut s = String::from_utf16_lossy(&units);
    if !chunks.remainder().is_empty() {
        s.push('\u{FFFD}');
    }
    s
}

fn decode_utf32(bytes: &[u8], little: bool) -> String {
    let mut out = String::new();
    let mut chunks = bytes.chunks_exact(4);
    for c in &mut chunks {
        let cp = if little {
            u32::from_le_bytes([c[0], c[1], c[2], c[3]])
        } else {
            u32::from_be_bytes([c[0], c[1], c[2], c[3]])
        };
        out.push(char::from_u32(cp).unwrap_or('\u{FFFD}'));
    }
    for _ in chunks.remainder() {
        out.push('\u{FFFD}');
    }
    out
}

/// `\r\n` / `\r` / `\n` 断行（尾部换行不产生空行；Kotlin `splitLines`）。
fn split_lines(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let bytes = text.as_bytes();
    let mut start = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'\r' => {
                out.push(&text[start..i]);
                i += if i + 1 < bytes.len() && bytes[i + 1] == b'\n' {
                    2
                } else {
                    1
                };
                start = i;
            }
            b'\n' => {
                out.push(&text[start..i]);
                i += 1;
                start = i;
            }
            _ => i += 1,
        }
    }
    if start < bytes.len() {
        out.push(&text[start..]);
    }
    out
}

/// 跳过行首空白（空格/Tab）与 `;!;` / `;^;` 行（Kotlin `CsvLoader.stripLeadingWs`）。
fn strip_leading_ws(line: &str) -> &str {
    let b = line.as_bytes();
    let mut i = 0usize;
    loop {
        while i < b.len() && (b[i] == b' ' || b[i] == b'\t') {
            i += 1;
        }
        if i < b.len() && b[i] == b';' {
            let rest = &line[i..];
            if rest.starts_with(";!;") || rest.starts_with(";^;") {
                i += 3;
                continue;
            }
        }
        return &line[i..];
    }
}

/// 读启用行（Kotlin `CsvLoader.readEnabledLines`）：空行/`;` 注释/`;!;`/`;^;` 丢弃、
/// `{` `}` 行连接合并为一行（以空格分隔）。解码失败或语法错误整文件跳过 + 告警。
pub(crate) fn read_enabled_lines(
    path: &Path,
    display: &str,
    warnings: &mut Vec<String>,
) -> Vec<String> {
    let raw = match fs::read(path) {
        Ok(r) => r,
        Err(err) => {
            warnings.push(format!(
                "{display}: 打开文件失败（{:?}: {err}），已跳过",
                err.kind()
            ));
            return Vec::new();
        }
    };
    let text = match decode_keyword_text(&raw) {
        Some(t) => t,
        None => {
            warnings.push(format!(
                "{display}: 无法识别编码（CP932/UTF-8 解码失败），已跳过"
            ));
            return Vec::new();
        }
    };
    let lines = split_lines(&text);
    let mut out = Vec::new();
    let mut error: Option<String> = None;
    let mut i = 0usize;
    while i < lines.len() {
        let raw_line = lines[i];
        i += 1;
        let t = strip_leading_ws(raw_line);
        if t.is_empty() || t.starts_with(';') {
            continue;
        }
        if t.starts_with('}') {
            error = Some(format!("意料之外的行连接结束符号'}}'（第{i}行）"));
            break;
        }
        if t.starts_with('{') {
            if raw_line.trim() != "{" {
                error = Some(format!(
                    "行连接开始符号'{{'所在的行不能包含'{{'以外的文字（第{i}行）"
                ));
                break;
            }
            let mut merged = String::new();
            let mut closed = false;
            while i < lines.len() {
                let body = lines[i];
                i += 1;
                let span = body.trim_start();
                if !span.is_empty() {
                    if span.starts_with('}') {
                        if span.trim_end() == "}" {
                            closed = true;
                            break;
                        }
                        error = Some(format!(
                            "行连接结束符号'}}'所在的行不能包含'}}'以外的文字（第{i}行）"
                        ));
                        break;
                    }
                    if span == "{" {
                        error = Some(format!("意料之外的行连接开始符号'{{'（第{i}行）"));
                        break;
                    }
                    merged.push_str(body);
                    merged.push(' ');
                }
            }
            if error.is_some() {
                break;
            }
            if !closed {
                error = Some(format!(
                    "使用了行连接开始符号'{{'但没有找到结束符号'}}'（第{i}行）"
                ));
                break;
            }
            let m = strip_leading_ws(&merged);
            if m.is_empty() || m.starts_with(';') {
                continue;
            }
            out.push(m.to_string());
            continue;
        }
        out.push(t.to_string());
    }
    if let Some(msg) = error {
        warnings.push(format!("{display}: {msg}，整文件已跳过"));
        return Vec::new();
    }
    out
}

// ---------------------------------------------------------------------------
// 文件发现（Kotlin CsvLoader.resolveFile / UserKeywordTables.discover）
// ---------------------------------------------------------------------------

/// 大小写不敏感解析目录内文件（Kotlin `CsvLoader.resolveFile`）：直接命中优先，其次扫目录
/// 按文件名忽略大小写匹配。
pub(crate) fn resolve_file(dir: &Path, file_name: &str) -> Result<Option<PathBuf>, std::io::Error> {
    if !dir.is_dir() {
        return Ok(None);
    }
    let direct = dir.join(file_name);
    if direct.is_file() {
        return Ok(Some(direct));
    }
    let mut entries: Vec<PathBuf> = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if path.is_file() {
            entries.push(path);
        }
    }
    entries.sort();
    Ok(entries.into_iter().find(|p| {
        p.file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.eq_ignore_ascii_case(file_name))
    }))
}

/// 文件基础键：文件名（含扩展名）去掉最后一个 `.` 之后的部分并大写（Kotlin `baseKey`）。
fn base_key(path: &Path) -> String {
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .to_string();
    match name.rfind('.') {
        Some(pos) => name[..pos].to_ascii_uppercase(),
        None => name.to_ascii_uppercase(),
    }
}

fn has_ext_ignore_case(path: &Path, ext: &str) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case(ext))
}

/// W23-L3 perf：并行递归收集 `<erb>` 下全部 `*.erd` 文件（未排序）。
///
/// 多 worker 共享一个 `Mutex<Vec<PathBuf>>` 目录栈做 DFS：worker 弹出目录后在锁外 `read_dir`
/// 遍历，子目录压回共享栈、`.erd` 文件进各自本地 `Vec`，结束后汇总。目录判定（`file_type`
/// 自带属性，重解析点/未知类型回退 `is_dir` 跟随链接）与扩展名过滤和旧串行实现一致；
/// 遍历顺序不影响结果（调用方统一排序）。scoped 线程保证 join 后无残留线程。
fn collect_erd_files_parallel(erb: &Path) -> (Vec<PathBuf>, Vec<String>) {
    let workers = std::thread::available_parallelism()
        .map(|p| p.get())
        .unwrap_or(4)
        .min(8)
        .max(2);
    let stack = Mutex::new(vec![erb.to_path_buf()]);
    let collected = Mutex::new(Vec::new());
    let warnings = Mutex::new(Vec::new());
    std::thread::scope(|scope| {
        for _ in 0..workers {
            let stack = &stack;
            let collected = &collected;
            let warnings = &warnings;
            scope.spawn(move || {
                let mut local: Vec<PathBuf> = Vec::new();
                let mut local_warnings: Vec<String> = Vec::new();
                loop {
                    let dir = stack.lock().unwrap_or_else(|e| e.into_inner()).pop();
                    let Some(dir) = dir else { break };
                    let rd = match fs::read_dir(&dir) {
                        Ok(rd) => rd,
                        Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                        Err(e) => {
                            local_warnings
                                .push(format!("ERD 目录读取失败（{}）：{e}", dir.display()));
                            continue;
                        }
                    };
                    for entry in rd {
                        let entry = match entry {
                            Ok(entry) => entry,
                            Err(e) => {
                                local_warnings
                                    .push(format!("ERD 目录项读取失败（{}）：{e}", dir.display()));
                                continue;
                            }
                        };
                        let p = entry.path();
                        let ft = match entry.file_type() {
                            Ok(ft) => ft,
                            Err(e) => {
                                local_warnings.push(format!(
                                    "ERD 目录项类型读取失败（{}）：{e}",
                                    p.display()
                                ));
                                continue;
                            }
                        };
                        // 不跟随目录符号链接/重解析点，避免环；普通文件 symlink 同样忽略。
                        if ft.is_dir() {
                            stack.lock().unwrap_or_else(|e| e.into_inner()).push(p);
                        } else if ft.is_file() && has_ext_ignore_case(&p, "erd") {
                            local.push(p);
                        }
                    }
                }
                collected
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .append(&mut local);
                warnings
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .append(&mut local_warnings);
            });
        }
    });
    let result = collected.into_inner().unwrap_or_else(|e| e.into_inner());
    let mut warns = warnings.into_inner().unwrap_or_else(|e| e.into_inner());
    warns.sort();
    (result, warns)
}

/// ERD 源发现（Kotlin `UserKeywordTables.discover`）：`<root>/ERB` 递归 `*.erd` +
/// `<root>/CSV` 顶层 `*.csv`；键 = 大写去扩展名文件名；同键文件按「ERB（路径升序）→ CSV
/// （路径升序）」排列（Kotlin 为 walk 顺序，这里排序保证告警稳定）。
fn discover_erd_sources(game_root: &Path) -> (HashMap<String, Vec<PathBuf>>, usize, Vec<String>) {
    let mut map: HashMap<String, Vec<PathBuf>> = HashMap::new();
    let mut total = 0usize;

    // [W21-L3] 递归发现热在 Windows 上对每个条目额外 `path.is_dir()` 元数据调用
    // （ERB 树 5k+ 条目，实测 discover≈4.0s）。改用 read_dir 自带 file_type
    // （FindFirstFile/FindNextFile 已带属性），普通文件/目录零额外 stat；仅重解析点/
    // 未知类型回退 `path.is_dir()` 跟随链接，与旧实现一致。去掉每目录 sort：最终
    // `erd_files.sort()` / `csvs.sort()` 已保证同键文件「ERB 路径升序 → CSV 路径升序」。
    let erb = game_root.join("ERB");
    // W23-L3 perf：ERB 树递归发现（5k+ 条目，旧串行 DFS 实测 discover≈442ms）改多 worker
    // 共享栈并行遍历；遍历顺序无关（下方统一 sort + 同键「ERB 路径升序 → CSV 路径升序」），
    // 目录判定/符号链接跟随/扩展名过滤与旧串行逐字一致，仅并行化 read_dir 等待。
    let (mut erd_files, warnings) = collect_erd_files_parallel(&erb);
    erd_files.sort();
    for p in erd_files {
        let key = base_key(&p);
        map.entry(key).or_default().push(p);
        total += 1;
    }

    let csv_dir = game_root.join("CSV");
    if let Ok(rd) = fs::read_dir(&csv_dir) {
        let mut csvs: Vec<PathBuf> = Vec::new();
        for entry in rd.flatten() {
            let p = entry.path();
            let ft = entry.file_type().ok();
            let is_file = match &ft {
                Some(t) if t.is_file() => true,
                Some(t) if t.is_symlink() => p.is_file(),
                Some(_) => false,
                None => p.is_file(),
            };
            if is_file && has_ext_ignore_case(&p, "csv") {
                csvs.push(p);
            }
        }
        csvs.sort();
        for p in csvs {
            let key = base_key(&p);
            map.entry(key).or_default().push(p);
            total += 1;
        }
    }
    (map, total, warnings)
}

// ---------------------------------------------------------------------------
// ERD 表（Kotlin UserKeywordTables.namesByIndex / load / install）
// ---------------------------------------------------------------------------

/// `namesByIndex`：`下标,关键字[,额外列]`；首列 trim 后按 i32 解析（Kotlin `toIntOrNull`），
/// 列数 < 2 / 非整数 / 负下标丢弃；关键字列不 trim；同下标后者覆盖（含空串覆盖）。
fn names_by_index(lines: &[String]) -> HashMap<i32, String> {
    let mut out: HashMap<i32, String> = HashMap::new();
    for line in lines {
        let mut cols = line.splitn(3, ',');
        let (Some(c0), Some(c1)) = (cols.next(), cols.next()) else {
            continue;
        };
        let Ok(index) = c0.trim().parse::<i32>() else {
            continue;
        };
        if index < 0 {
            continue;
        }
        out.insert(index, c1.to_string());
    }
    out
}

/// ERD 预取输入：已就绪的发现结果（旧 pub 入口），或后台发现线程句柄（生产主链把 join
/// 放进 ERD 工作线程，与 CSV 表构建并行，避免在 bundle 前显式阻塞）。
pub(crate) enum ErdPrefetch {
    Ready(ErdSourcePrefetch),
    Handle(std::thread::JoinHandle<ErdSourcePrefetch>),
}

/// W25-L3：ERD 源文件发现的预取结果（与用户声明无关，可在 `from_image` 期间后台遍历）。
/// 内容与现场调用 [`discover_erd_sources`] 逐字一致（同排序/同键分组）。
pub struct ErdSourcePrefetch {
    sources: HashMap<String, Vec<PathBuf>>,
    total: usize,
    warnings: Vec<String>,
}

impl ErdSourcePrefetch {
    pub fn discover(game_root: &Path) -> Self {
        let (sources, total, warnings) = discover_erd_sources(game_root);
        Self {
            sources,
            total,
            warnings,
        }
    }
}

fn build_erd_tables(
    game_root: &Path,
    decls: &[KeywordVarMeta],
    prefetch: Option<ErdSourcePrefetch>,
) -> ErdBuild {
    let (sources, total, mut warnings) = match prefetch {
        Some(p) => (p.sources, p.total, p.warnings),
        None => discover_erd_sources(game_root),
    };
    let mut registrations: Vec<(String, KeywordTable)> = Vec::new();
    let mut fold: Vec<(String, HashMap<String, i64>)> = Vec::new();
    let mut erd_tables = 0usize;

    // 稳定顺序：按声明名（大写）升序（`keyword_var_decls` 来自 HashMap 遍历，顺序不稳定；
    // 排序只影响重复登记告警的先后，不影响注册结果）。
    let mut sorted: Vec<&KeywordVarMeta> = decls
        .iter()
        .filter(|d| d.rank >= 1 && !d.is_chara_data)
        .collect();
    sorted.sort_by(|a, b| {
        a.name
            .to_ascii_uppercase()
            .cmp(&b.name.to_ascii_uppercase())
    });

    let mut seen_requests: HashSet<String> = HashSet::new();
    let mut registered: HashSet<String> = HashSet::new();

    for meta in sorted {
        let name_upper = meta.name.to_ascii_uppercase();
        let rank = meta.rank as usize;
        let extract = |e: usize| -> Option<u32> {
            let v = *meta.dims.get(e)?;
            if v == 0 {
                None
            } else {
                Some(v)
            }
        };
        for e in 0..rank {
            let (erd_name, extent) = if rank == 1 {
                (name_upper.clone(), extract(0))
            } else {
                (format!("{name_upper}@{}", e + 1), extract(e))
            };
            let Some(extent) = extent else { continue };
            let Some(files) = sources.get(&erd_name) else {
                continue;
            };
            let mut group_key: String = erd_name.clone();
            group_key.push('\0');
            let mut first = true;
            for f in files {
                if !first {
                    group_key.push('\0');
                }
                first = false;
                group_key.push_str(&f.to_string_lossy());
            }
            let dedupe = format!("{erd_name}#{extent}\0{group_key}");
            if !seen_requests.insert(dedupe) {
                continue;
            }
            let mut table_warnings: Vec<String> = Vec::new();
            let loaded = load_erd_table(files, &erd_name, extent as usize, &mut table_warnings);
            let Some((table, fold_table)) = loaded else {
                warnings.extend(table_warnings);
                continue;
            };
            warnings.extend(table_warnings);
            if !registered.insert(erd_name.clone()) {
                warnings.push(format!(
                    "变量{erd_name}的定义重复（ERD 表已登记，忽略后续请求）"
                ));
                continue;
            }
            erd_tables += 1;
            fold.push((erd_name.clone(), fold_table));
            registrations.push((erd_name, table));
        }
    }
    ErdBuild {
        registrations,
        fold,
        warnings,
        erd_files: total,
        erd_tables,
    }
}

/// 读一组同键 ERD 文件并跨文件合并：`i in 0 until extent` 逐下标取 `by_index[i]`，
/// 空关键字跳过；关键字重复（跨文件/同文件跨下标）→ 告警 + `None`（整表不注册）。
/// 成功时同时返回 `(KeywordTable, 关键字→编号)` 折叠投影（与插入点同序镜像）。
fn load_erd_table(
    files: &[PathBuf],
    erd_name: &str,
    extent: usize,
    warnings: &mut Vec<String>,
) -> Option<(KeywordTable, HashMap<String, i64>)> {
    let mut by_file: Vec<(usize, HashMap<i32, String>)> = Vec::new();
    for (fi, path) in files.iter().enumerate() {
        let display = path.display().to_string();
        let lines = read_enabled_lines(path, &display, warnings);
        by_file.push((fi, names_by_index(&lines)));
    }
    let mut table = KeywordTable::new();
    let mut fold_table: HashMap<String, i64> = HashMap::new();
    let mut origin: HashMap<String, usize> = HashMap::new();
    for (fi, by_index) in &by_file {
        for i in 0..extent {
            let Ok(idx) = i32::try_from(i) else { break };
            let Some(keyword) = by_index.get(&idx) else {
                continue;
            };
            if keyword.is_empty() {
                continue;
            }
            if let Some(prev) = origin.get(keyword) {
                warnings.push(format!(
                    "变量\"{erd_name}\"的替换名\"{keyword}\"的定义重复。（文件1 - {}）（文件2 - {}）",
                    files[*prev].display(),
                    files[*fi].display()
                ));
                return None;
            }
            origin.insert(keyword.clone(), *fi);
            table.insert_keyword(keyword, i as u32);
            fold_table.entry(keyword.clone()).or_insert(i as i64);
        }
    }
    Some((table, fold_table))
}

// ---------------------------------------------------------------------------
// 系统 CSV 表（ConstantData.loadDataTo / loadAliases）
// ---------------------------------------------------------------------------

fn build_csv_tables(game_root: &Path, sizes: &rusera_vm_store::VariableSizes) -> CsvBuild {
    let csv_dir = game_root.join("CSV");
    let mut warnings: Vec<String> = Vec::new();
    let mut registrations: Vec<(String, KeywordTable)> = Vec::new();
    let mut fold: Vec<(String, HashMap<String, i64>)> = Vec::new();
    let mut csv_files = 0usize;
    let mut csv_tables = 0usize;
    // 一次性列出 CSV 目录并建「小写文件名 → 排序后首个路径」索引。旧实现每个槽位
    // （含缺失槽位）都走 resolve_file 回退扫描：read_dir + collect + sort + 逐条 is_file
    // stat，28 槽 × 68 条目重复扫描。索引语义与 resolve_file 完全一致：先精确直连
    // `dir/name`（Windows 大小写不敏感），未命中再取排序后首个大小写不敏感匹配。
    let mut csv_index: HashMap<String, PathBuf> = HashMap::new();
    if let Ok(rd) = fs::read_dir(&csv_dir) {
        let mut entries: Vec<PathBuf> = Vec::new();
        for entry in rd.flatten() {
            let p = entry.path();
            let ft = entry.file_type().ok();
            let is_file = match &ft {
                Some(t) if t.is_file() => true,
                Some(t) if t.is_symlink() => p.is_file(),
                Some(_) => false,
                None => p.is_file(),
            };
            if is_file {
                entries.push(p);
            }
        }
        entries.sort();
        for p in entries {
            if let Some(name) = p.file_name().and_then(|n| n.to_str()) {
                csv_index.entry(name.to_ascii_lowercase()).or_insert(p);
            }
        }
    }
    let resolve_csv = |file_name: &str| -> Option<PathBuf> {
        let direct = csv_dir.join(file_name);
        if direct.is_file() {
            return Some(direct);
        }
        csv_index.get(&file_name.to_ascii_lowercase()).cloned()
    };
    for (slot, file_name) in CSV_FILES.iter().enumerate() {
        // C# ConstantData.cs:711-716 对 slot10(STR) 仅跳过关键字反查
        // （nameToIntDics / aliases），**不跳过 names 装载**；故此处不再整体 continue，
        // Str.csv 仍走解析 + `insert_name` 前向名字表，别名/关键字反查块在下方 `if slot != 10`
        // 内跳过；`csv_tables`/`registrations` 对 slot10 保留，使 `KeywordTables::csv("Str")` 可取。
        let Some(path) = resolve_csv(file_name) else {
            continue;
        };
        csv_files += 1;
        let table_id = file_name
            .rsplit_once('.')
            .map(|(stem, _)| stem.to_string())
            .unwrap_or_else(|| file_name.to_string());
        // Kotlin `VariableRegistry.kt:77,454`：`csvTables = Array(29){ CsvNameTable(this,
        // sizes.maxDataList[slot]) }`，长度来自经 `VariableSize.csv` 调和的尺寸表。
        // `VariableSizes::max_data_list` 是定长 `[u32; 29]`，直接按槽取使表长/槽号错误暴露。
        let extent = sizes.max_data_list[slot] as usize;
        let extent_i32 = i32::try_from(extent).unwrap_or(i32::MAX);
        let lines = read_enabled_lines(&path, file_name, &mut warnings);
        let mut by_index: BTreeMap<i32, String> = BTreeMap::new();
        for raw in &lines {
            let mut cols = raw.splitn(3, ',');
            let (Some(c0), Some(c1)) = (cols.next(), cols.next()) else {
                warnings.push(format!("{file_name}({slot}): 列数不足，已跳过（{raw}）"));
                continue;
            };
            let Ok(index) = c0.trim().parse::<i32>() else {
                warnings.push(format!("{file_name}({slot}): 首列非整数，已跳过（{raw}）"));
                continue;
            };
            if extent == 0 {
                warnings.push(format!(
                    "{file_name}({slot}): 数组长度为 0，该槽已禁用（ProhibitedArrayName），剩余行不再读"
                ));
                break;
            }
            if index < 0 || index >= extent_i32 {
                warnings.push(format!(
                    "{file_name}({slot}): 下标 {index} 越界（长度 {extent}），已跳过"
                ));
                continue;
            }
            if by_index.contains_key(&index) {
                warnings.push(format!(
                    "{file_name}({slot}): 下标 {index} 已定义，后者覆盖（{raw}）"
                ));
            }
            by_index.insert(index, c1.to_string());
        }
        let mut table = KeywordTable::new();
        let mut fold_table: HashMap<String, i64> = HashMap::new();
        // 升序登记：重名关键字取最小下标（C# `names` 数组扫描 + `ContainsKey` 守卫）。
        for (idx, name) in &by_index {
            if let Ok(u) = u32::try_from(*idx) {
                table.insert_name(u, name);
                fold_table.entry(name.clone()).or_insert(u as i64);
            }
        }
        // 别名 `.als`（同目录、同名 stem）：`别名编号,别名名`，别名列 trim；同别名重复告警跳过；
        // 不同别名可指向同编号；CSV 名优先（别名走 `insert_keyword` 首次定义守卫）。
        // slot10(STR) 对齐 C# ConstantData.cs:713 的 continue——只跳别名/关键字反查，
        // 不跳上面的 `insert_name` 名字装载；Str.als 本不存在，包进条件仅为语义对齐。
        if slot != STR_CSV_SLOT {
            let alias_name = format!("{table_id}.als");
            if let Some(alias_path) = resolve_csv(&alias_name) {
                let alias_lines = read_enabled_lines(&alias_path, &alias_name, &mut warnings);
                let mut seen: HashSet<String> = HashSet::new();
                for raw in &alias_lines {
                    let mut cols = raw.splitn(3, ',');
                    let (Some(c0), Some(c1)) = (cols.next(), cols.next()) else {
                        warnings.push(format!("{alias_name}: 列数不足，已跳过（{raw}）"));
                        continue;
                    };
                    let Ok(index) = c0.trim().parse::<i32>() else {
                        warnings.push(format!("{alias_name}: 首列非整数，已跳过（{raw}）"));
                        continue;
                    };
                    let alias = c1.trim();
                    if alias.is_empty() {
                        continue;
                    }
                    if !seen.insert(alias.to_string()) {
                        warnings.push(format!("别名\"{alias}\"已被定义，已跳过"));
                        continue;
                    }
                    let Ok(u) = u32::try_from(index) else {
                        warnings.push(format!(
                            "{alias_name}: 别名\"{alias}\"的编号 {index} 为负，KeywordTable 仅支持无符号编号，已跳过"
                        ));
                        continue;
                    };
                    table.insert_keyword(alias, u);
                    fold_table.entry(alias.to_string()).or_insert(u as i64);
                }
            }
        }
        csv_tables += 1;
        fold.push((table_id.clone(), fold_table));
        registrations.push((table_id, table));
    }
    CsvBuild {
        registrations,
        fold,
        warnings,
        csv_files,
        csv_tables,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TempRoot;

    fn decl(name: &str, rank: u8, dims: [u32; 3]) -> KeywordVarMeta {
        KeywordVarMeta {
            name: name.to_string(),
            rank,
            dims,
            is_chara_data: false,
            is_user: true,
        }
    }

    // ---------------- 编码 ----------------

    #[test]
    fn decode_bom_utf8_and_utf16_and_cp932_fallback() {
        let utf8_bom = [&[0xEF, 0xBB, 0xBF][..], "1,あ".as_bytes()].concat();
        assert_eq!(decode_keyword_text(&utf8_bom).as_deref(), Some("1,あ"));
        // UTF-16LE BOM
        let mut le = vec![0xFF, 0xFE];
        for u in "1,A".encode_utf16() {
            le.extend_from_slice(&u.to_le_bytes());
        }
        assert_eq!(decode_keyword_text(&le).as_deref(), Some("1,A"));
        // UTF-16BE BOM
        let mut be = vec![0xFE, 0xFF];
        for u in "1,B".encode_utf16() {
            be.extend_from_slice(&u.to_be_bytes());
        }
        assert_eq!(decode_keyword_text(&be).as_deref(), Some("1,B"));
        // 无 BOM 的 CP932（"あ"= 0x82 0xA0）在 UTF-8 严格解码失败后回落 CP932
        let cp932 = [b'1', b',', 0x82, 0xA0];
        assert_eq!(decode_keyword_text(&cp932).as_deref(), Some("1,あ"));
        // 乱码字节：全部失败 → None（整文件跳过）
        assert_eq!(decode_keyword_text(&[0xFF, 0xFF, 0xFF]), None);
        // UTF-8 BOM + 非法字节：BOM 分支严格解码失败 → None（不回退 CP932）
        assert_eq!(decode_keyword_text(&[0xEF, 0xBB, 0xBF, 0xFF, 0xFF]), None);
    }

    // ---------------- 行读取 ----------------

    #[test]
    fn read_enabled_lines_skips_comments_handles_continuation() {
        let root = TempRoot::new("lines");
        root.write(
            "t.csv",
            b"; comment\r\n  ;!; still comment\r\n\t;^; x\r\n0,A\r\n{\r\n1,B\r\n}\r\n\r\n  ;tail",
        );
        let mut warnings = Vec::new();
        let lines = read_enabled_lines(&root.path().join("t.csv"), "t.csv", &mut warnings);
        // Kotlin stripLeadingWs（CsvLoader.kt:262-274）：`;!;` / `;^;` 只是跳过标记，
        // 其后正文照常构成本行（不是注释）；只有裸 `;` 才是注释。
        assert_eq!(
            lines,
            vec![
                "still comment".to_string(),
                "x".to_string(),
                "0,A".to_string(),
                "1,B ".to_string()
            ]
        );
        assert!(warnings.is_empty(), "{warnings:?}");
    }

    #[test]
    fn read_enabled_lines_skips_whole_file_on_continuation_error_and_bad_encoding() {
        let root = TempRoot::new("bad");
        root.write("unclosed.csv", b"0,A\n{\n1,B\n");
        root.write("bad.csv", &[0xFF, 0xFF, 0xFF]);
        let mut warnings = Vec::new();
        assert!(read_enabled_lines(
            &root.path().join("unclosed.csv"),
            "unclosed.csv",
            &mut warnings
        )
        .is_empty());
        assert!(
            read_enabled_lines(&root.path().join("bad.csv"), "bad.csv", &mut warnings).is_empty()
        );
        assert_eq!(warnings.len(), 2, "{warnings:?}");
        // 缺文件也不 panic
        assert!(
            read_enabled_lines(&root.path().join("none.csv"), "none.csv", &mut warnings).is_empty()
        );
        assert_eq!(warnings.len(), 3);
        assert!(
            warnings[1].contains("无法识别编码"),
            "解码失败须与 IO 错误区分: {warnings:?}"
        );
        assert!(
            warnings[2].contains("打开文件失败") && warnings[2].contains("NotFound"),
            "缺文件告警须保留 io::ErrorKind 上下文: {warnings:?}"
        );
    }

    // ---------------- CSV 表 ----------------

    #[test]
    fn csv_tables_names_aliases_duplicates_and_bounds() {
        let root = TempRoot::new("csv");
        // ABL 表（MAX_DATA[0]=100）：同下标覆盖（后者赢）、坏行丢弃、重名取小下标、
        // 越界丢弃、别名（trim、重复跳过、不同别名同编号允许）。
        root.write(
            "CSV/Abl.CSV",
            b"; comment\n0,First\n0,Alpha\n1,Alpha\n2,Beta\n3,  spaced \nx,bad\n200,Out\n9\n1.5,BadIdx\n",
        );
        root.write(
            "CSV/Abl.als",
            b"2, AliasA \n5,AliasA\n1,AliasB\n2,AliasC\n2,AliasD\n",
        );
        let (tables, report) = load_keyword_tables(root.path(), true, &[]);
        assert_eq!(report.csv_tables, 1, "{report:?}");
        assert_eq!(report.csv_files, 1);
        let ab = tables.csv("ABL").expect("ABL table");
        // 同下标后者覆盖：0 → Alpha；重名 Alpha 先登记 0（升序扫描），1 的 Alpha 不覆盖。
        assert_eq!(ab.keyword_index("Alpha"), Some(0));
        assert_eq!(ab.keyword_index("First"), None);
        assert_eq!(ab.keyword_index("Beta"), Some(2));
        // 关键字列不 trim
        assert_eq!(ab.keyword_index("  spaced "), Some(3));
        assert_eq!(ab.keyword_index("spaced"), None);
        // 别名：trim 后登记；AliasA 首次 (2) 生效，第二次 (5) 告警跳过；AliasB=1 不同别名同编号允许。
        assert_eq!(ab.keyword_index("AliasA"), Some(2));
        assert_eq!(ab.keyword_index("AliasB"), Some(1));
        assert_eq!(ab.keyword_index("AliasC"), Some(2));
        assert_eq!(ab.keyword_index("AliasD"), Some(2));
        // 反查（ERDNAME 只查 ERD，这里只测表内反查）
        assert_eq!(ab.keyword_name(2), Some("Beta"));
        // 告警：越界、列数不足、非整数、重复下标、重复别名
        let w = report.warnings.join("\n");
        assert!(w.contains("越界"), "{w}");
        assert!(w.contains("列数不足"), "{w}");
        assert!(w.contains("首列非整数"), "{w}");
        assert!(w.contains("后者覆盖"), "{w}");
        assert!(w.contains("别名\"AliasA\"已被定义"), "{w}");
        // 用例：register 的表大小合理（names 槽覆盖到 3）
        assert_eq!(ab.name_at(0).as_deref(), Some("Alpha"));
    }

    #[test]
    fn csv_empty_root_is_legal_and_erd_skipped_when_disabled() {
        let root = TempRoot::new("empty");
        root.write("ERB/Foo.erd", b"0,FOO\n");
        let d = [decl("FOO", 1, [10, 0, 0])];
        let (tables, report) = load_keyword_tables(root.path(), false, &d);
        assert!(tables.is_empty(), "{tables:?}");
        assert_eq!(report.erd_tables, 0);
        assert_eq!(report.erd_files, 0, "禁用 ERD 不扫描源");
        assert!(report.warnings.is_empty());
        // 启用 ERD 时同名 CSV 源也可作为 ERD 源（<root>/CSV/Foo.csv 在 discover 里）
        let (tables, report) = load_keyword_tables(root.path(), true, &d);
        assert_eq!(report.erd_tables, 1, "{report:?}");
        assert_eq!(tables.erd_lookup("FOO", "FOO"), Some(0));
    }

    // ---------------- ERD ----------------

    #[test]
    fn erd_multidim_multi_file_last_index_wins_and_duplicate_keyword_warns() {
        let root = TempRoot::new("erd");
        // 1 维 FOO（10）：子目录 ERB/sub 的 badge.erd 也参与；同下标后者覆盖；空名/坏行丢弃。
        root.write("ERB/sub/Foo.erd", b"1,Y\n3,W\n");
        root.write("ERB/Foo.erd", b"0,First\n0,X\n1,\n2,  sp \nbad\n-1,Neg\n");
        // 多维 BAR（2x2）：BAR@1 / BAR@2；CSV 顶层 Foo.csv 键 FOO。
        root.write("ERB/bar@1.erd", b"0,A1\n1,A2\n");
        root.write("ERB/bar@2.erd", b"0,B1\n1,B2\n");
        root.write("CSV/Foo.csv", b"0,Zed\n");
        let decls = [
            decl("FOO", 1, [10, 0, 0]),
            decl("BAR", 2, [2, 2, 0]),
            decl("MISSING", 1, [5, 0, 0]),
        ];
        let (tables, report) = load_keyword_tables(root.path(), true, &decls);
        assert_eq!(
            report.erd_tables, 3,
            "BAR@1+BAR@2+FOO（CSV/Foo.csv 是 FOO 表的第二个文件）: {report:?}"
        );
        assert_eq!(report.erd_files, 5, "{report:?}");
        let foo = tables.erd("FOO").expect("FOO");
        // 文件顺序：ERB/Foo.erd → ERB/sub/Foo.erd → CSV/Foo.csv。
        // 跨文件是关键字并集（Kotlin load：逐文件逐下标登记 keyword→i，重复关键字整表拒绝）：
        // 0 → X（Foo.erd 行内后写覆盖 First）；CSV/Foo.csv 的 Zed 也登记到 0（两个关键字同号）。
        // 1 → Y（sub/Foo.erd 覆盖 ERB/Foo.erd 的空串）；"  sp " 不 trim。
        assert_eq!(foo.keyword_index("X"), Some(0));
        assert_eq!(foo.keyword_index("First"), None);
        assert_eq!(foo.keyword_index("Y"), Some(1));
        assert_eq!(foo.keyword_index("  sp "), Some(2));
        assert_eq!(foo.keyword_index("W"), Some(3));
        assert_eq!(foo.keyword_index("Zed"), Some(0));
        // 反查编号 0 → 插入序最早的 X（C# TryIntegerToKeyword 的 FirstOrDefault 等价）。
        assert_eq!(foo.keyword_name(0), Some("X"));
        // 多维
        assert_eq!(tables.erd_lookup("BAR@1", "A1"), Some(0));
        assert_eq!(tables.erd_lookup("BAR@2", "B2"), Some(1));
        assert_eq!(tables.erd_name("BAR@2", 1), Some("B2"));
        // 缺失变量：不注册、无告警
        assert!(tables.erd("MISSING").is_none());
        assert!(report.warnings.is_empty(), "{:?}", report.warnings);
    }

    #[test]
    fn erd_duplicate_keyword_drops_whole_table_and_duplicate_register_warns() {
        let root = TempRoot::new("dup");
        // 同文件跨下标重复关键字 → 整表不注册
        root.write("ERB/Foo.erd", b"0,A\n1,SAME\n2,SAME\n");
        // 声明名大小写不同、维度长度不同 → 去重键不同，第二次登记告警
        root.write("ERB/Dup.erd", b"0,DK\n");
        let decls = [
            decl("FOO", 1, [5, 0, 0]),
            decl("DUP", 1, [5, 0, 0]),
            decl("dup", 1, [6, 0, 0]),
        ];
        let (tables, report) = load_keyword_tables(root.path(), true, &decls);
        assert!(
            tables.erd("FOO").is_none(),
            "FOO 重复关键字整表不注册: {report:?}"
        );
        assert!(tables.erd("DUP").is_some());
        let w = report.warnings.join("\n");
        assert!(w.contains("的定义重复"), "{w}");
        // 重复登记：DUP 与 dup 折叠后同一键、但长度不同 → 只注册一次（首个），第二个告警
        assert!(w.contains("ERD 表已登记"), "{w}");
        assert_eq!(report.erd_tables, 1, "{report:?}");
    }

    #[test]
    fn empty_erd_table_is_still_registered() {
        let root = TempRoot::new("emptyerd");
        root.write("ERB/FOO.erd", b"; only comment\n");
        let d = [decl("FOO", 1, [5, 0, 0])];
        let (tables, report) = load_keyword_tables(root.path(), true, &d);
        assert_eq!(report.erd_tables, 1);
        let foo = tables.erd("FOO").expect("registered even if empty");
        assert_eq!(foo.keyword_index("A"), None);
        assert!(report.warnings.is_empty());
    }

    #[test]
    fn use_erd_config_grammar() {
        let root = TempRoot::new("cfg");
        assert!(read_use_erd_config(root.path()), "缺配置默认 true");
        root.write("emuera.config", b"USE ERD:NO\n");
        assert!(!read_use_erd_config(root.path()));
        root.write("emuera.config", "USE ERD: 假\nUSE ERD: YES\n".as_bytes());
        assert!(read_use_erd_config(root.path()));
        root.write("emuera.config", b"USE ERD:0\n");
        assert!(!read_use_erd_config(root.path()));
        // 缺失保持静默默认 true；存在但不可作为文件读取须保留诊断、仍回落 true。
        let unreadable = TempRoot::new("cfg-io");
        let mut warnings = Vec::new();
        assert!(read_use_erd_config_with_diagnostics(
            unreadable.path(),
            &mut warnings
        ));
        assert!(warnings.is_empty(), "NotFound 不应告警: {warnings:?}");
        fs::create_dir_all(unreadable.path().join("emuera.config")).unwrap();
        assert!(read_use_erd_config_with_diagnostics(
            unreadable.path(),
            &mut warnings
        ));
        assert_eq!(warnings.len(), 1, "读文件失败必须显式告警: {warnings:?}");
        assert!(
            warnings[0].contains("读取失败") && warnings[0].contains("回落默认 true"),
            "{warnings:?}"
        );
    }

    #[test]
    fn csv_erd_parallel_merge_order_and_determinism() {
        // CSV/ERD 两阶段 scoped 并行后，主线程按旧序「先 CSV 后 ERD」合并；
        // 守护 warnings 阶段顺序与重复装载确定性（并行调度不得改变合并结果）。
        let root = TempRoot::new("w23merge");
        root.write("CSV/Abl.CSV", b"0,Alpha\nx,bad\n");
        root.write("ERB/Foo.erd", b"0,A\n1,SAME\n2,SAME\n");
        let d = [decl("FOO", 1, [5, 0, 0])];

        let (tables, report) = load_keyword_tables(root.path(), true, &d);
        assert_eq!(report.csv_tables, 1, "{report:?}");
        assert_eq!(
            report.erd_tables, 0,
            "重复关键字 ERD 整表不注册: {report:?}"
        );
        assert!(tables.csv("ABL").is_some(), "CSV 系统表应注册");
        assert!(tables.erd("FOO").is_none());

        let csv_idx = report
            .warnings
            .iter()
            .position(|w| w.contains("首列非整数"))
            .expect("CSV 坏行告警");
        let erd_idx = report
            .warnings
            .iter()
            .position(|w| w.contains("定义重复"))
            .expect("ERD 重复关键字告警");
        assert!(
            csv_idx < erd_idx,
            "warnings 必须 CSV 在前、ERD 在后: {report:?}"
        );

        let (tables2, report2) = load_keyword_tables(root.path(), true, &d);
        assert_eq!(report2.csv_tables, report.csv_tables);
        assert_eq!(report2.erd_tables, report.erd_tables);
        assert_eq!(
            report2.warnings, report.warnings,
            "并行合并结果重复装载须逐字一致"
        );
        assert_eq!(
            tables2.csv("ABL").expect("ABL").keyword_index("Alpha"),
            Some(0)
        );
        assert!(tables2.erd("FOO").is_none());
    }

    #[test]
    fn erd_read_dir_errors_are_reported_not_swallowed() {
        let root = TempRoot::new("erderr");
        root.write("ERB", b"not a directory");
        let d = [decl("FOO", 1, [5, 0, 0])];
        let (_tables, report) = load_keyword_tables(root.path(), true, &d);
        assert!(
            report
                .warnings
                .iter()
                .any(|w| w.contains("ERD 目录读取失败") && w.contains("ERB")),
            "expected surfaced ERD traversal error, got {:?}",
            report.warnings
        );
    }
}
