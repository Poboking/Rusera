//! `CharacterPort` 的真实 CSV 模板实现：从 `<game_root>/CSV` 递归装载 `CHARA*.csv`。
//!
//! 自 `rusera-realturn/src/character_port.rs` 下沉到共享 `rusera-vm-save`：realturn 驱动与
//! `rusera-desktop` 宿主共用同一份角色模板装载/查询 semantics。`rusera-realturn::character_port`
//! 保留同名 re-export，L2 调用方（`driver.rs`）与 `tests/character_port.rs` 零改动。
//!
//! 语义锚：Kotlin `CharaCsvLoader.kt:54-391`、`VarMethods.kt:107-189`。本实现覆盖
//! `EXISTCSV` / `CSVNAME` / `CSVCALLNAME` / `CSVNICKNAME` / `CSVMASTERNAME` / `CSVCSTR` /
//! `CSVBASE..CSVJUEL`；模板名字键经系统 CSV 关键字表（`KeywordTables::csv_lookup`）翻译为下标。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use rusera_vm_exec::KeywordTables;
use rusera_vm_ports::host_state::{CharCsvIntField, CharCsvStrField, CharaCsvSnapshot, CharacterPort};
use rusera_vm_store::VariableSizes;
use rusera_vm_types::{CodeErrorKind, ErbError, ErbStr};

#[cfg(test)]
mod diagnostic_tests {
    use super::*;
    use std::cell::RefCell;

    #[test]
    fn unreadable_and_undecodable_chara_files_enter_load_errors_with_path() {
        let tables = KeywordTables::new();
        let sizes = VariableSizes::default();
        let paths = vec![PathBuf::from("CSV/CHARA_read_error.csv"), PathBuf::from("CSV/CHARA_bad_bytes.csv")];
        let inputs = vec![
            Err("注入：拒绝访问".to_string()),
            Ok(vec![b'V', 0x81, 0x20]),
        ];
        let (templates, errors) = parallel_parse_chara(&inputs, &paths, &tables, &sizes);
        assert!(templates.is_empty());
        assert_eq!(errors.len(), 2, "{errors:?}");
        assert!(errors.iter().any(|e| e.contains("CHARA_read_error.csv") && e.contains("拒绝访问")));
        assert!(errors.iter().any(|e| e.contains("CHARA_bad_bytes.csv") && e.contains("解码失败")));
    }

    struct FixedLookup {
        calls: RefCell<Vec<(i64, Option<bool>)>>,
        table: Vec<(i64, bool, i64)>, // (NO, is_sp, row)
    }

    impl CharaNoLookup for FixedLookup {
        fn find_chara_by_no(&self, no: i64, want_sp: Option<bool>) -> Result<i64, ErbError> {
            self.calls.borrow_mut().push((no, want_sp));
            Ok(self
                .table
                .iter()
                .find(|(n, sp, _)| *n == no && want_sp.map_or(true, |want| *sp == want))
                .map(|(_, _, row)| *row)
                .unwrap_or(-1))
        }
    }

    fn lookup_port() -> (FsCharacterPort, Rc<FixedLookup>) {
        let lookup = Rc::new(FixedLookup {
            calls: RefCell::new(Vec::new()),
            table: vec![(7, false, 2), (7, true, 5), (9, true, 6)],
        });
        let root = std::env::temp_dir().join("rusera_vm_save_character_port_missing_root");
        let mut port = FsCharacterPort::new(&root, &KeywordTables::new(), &VariableSizes::default());
        port = port.with_chara_lookup(lookup.clone());
        (port, lookup)
    }

    fn code_message(err: ErbError) -> String {
        match err {
            ErbError::Code { message, .. } => message.to_string(),
            other => format!("{other:?}"),
        }
    }

    #[test]
    fn chara_lookup_requires_injected_port_and_reports_explicit_code_error() {
        let root = std::env::temp_dir().join("rusera_vm_save_character_port_missing_root");
        let mut port = FsCharacterPort::new(&root, &KeywordTables::new(), &VariableSizes::default());
        let err = port.get_chara(7, 0).unwrap_err();
        let text = code_message(err);
        assert!(text.contains("未注入运行期角色表查询端口"), "{text}");
        let err = port.with_sp_enabled(true).get_spchara(7).unwrap_err();
        let text = code_message(err);
        assert!(text.contains("未注入运行期角色表查询端口"), "{text}");
    }

    #[test]
    fn chara_lookup_get_chara_and_spchara_follow_sp_gate_and_want_flag() {
        let (mut port, lookup) = lookup_port();
        // SP 关：get_chara 不筛 SP；get_spchara 明确 CodeEE。
        assert_eq!(port.get_chara(7, 0).unwrap(), 2);
        assert_eq!(lookup.calls.borrow().as_slice(), &[(7, None)]);
        assert!(port.get_spchara(7).is_err());

        let mut port = port.with_sp_enabled(true);
        lookup.calls.borrow_mut().clear();
        // want_sp=0：仅非 SP。
        assert_eq!(port.get_chara(7, 0).unwrap(), 2);
        assert_eq!(lookup.calls.borrow().as_slice(), &[(7, Some(false))]);
        lookup.calls.borrow_mut().clear();
        // want_sp!=0：先非 SP，命中即返回。
        assert_eq!(port.get_chara(7, 1).unwrap(), 2);
        assert_eq!(lookup.calls.borrow().as_slice(), &[(7, Some(false))]);
        // 只有 SP 的 NO=9：先非 SP 落空，再查 SP。
        lookup.calls.borrow_mut().clear();
        assert_eq!(port.get_chara(9, 1).unwrap(), 6);
        assert_eq!(
            lookup.calls.borrow().as_slice(),
            &[(9, Some(false)), (9, Some(true))]
        );
        lookup.calls.borrow_mut().clear();
        assert_eq!(port.get_spchara(9).unwrap(), 6);
        assert_eq!(lookup.calls.borrow().as_slice(), &[(9, Some(true))]);
    }

    struct MemoryCsvSource {
        files: Vec<PathBuf>,
        bytes: HashMap<PathBuf, Vec<u8>>,
    }

    impl CharaCsvSource for MemoryCsvSource {
        fn discover(&self, _csv_dir: &Path) -> Vec<PathBuf> {
            self.files.clone()
        }

        fn read(&self, path: &Path) -> Result<Vec<u8>, String> {
            self.bytes
                .get(path)
                .cloned()
                .ok_or_else(|| "读取失败: 注入".to_string())
        }
    }

    #[test]
    fn prefetch_collects_through_injected_byte_source_without_touching_disk() {
        let root = PathBuf::from("虚拟根目录");
        let good = root.join("CSV").join("CHARA_ok.csv");
        let bad = root.join("CSV").join("CHARA_missing.csv");
        let ignored = root.join("CSV").join("README.txt");
        let source = MemoryCsvSource {
            files: vec![ignored, good.clone(), bad.clone()],
            bytes: HashMap::from([(good.clone(), b"NO,1\nNAME,Alice\n".to_vec())]),
        };
        let tables = KeywordTables::new();
        let sizes = VariableSizes::default();
        let prefetch = CharaPrefetch::collect_with(&root, &source);
        assert_eq!(prefetch.paths, vec![bad.clone(), good]);
        let mut port = prefetch.build(&tables, &sizes);
        assert!(port.exist_csv(1, 0).unwrap());
        let err = code_message(port.get_chara(1, 0).unwrap_err());
        assert!(err.contains("未注入运行期角色表查询端口"), "{err}");
        let errors = port.load_errors().to_vec();
        assert_eq!(errors.len(), 1);
        assert!(
            errors[0].contains("CHARA_missing.csv") && errors[0].contains("读取失败"),
            "{errors:?}"
        );
    }
}

#[derive(Default, Clone)]
struct Template {
    name: String,
    callname: String,
    nickname: String,
    mastername: String,
    int_vals: Vec<HashMap<i64, i64>>,
    cstr: HashMap<i64, String>,
}

/// 运行期角色表查询端口：由宿主注入（生产 = `VariableStore` 的角色 `NO`/`CFLAG` 列扫描）。
///
/// `FsCharacterPort` 自身只持 CSV 模板，不持运行期角色表；`GETCHARA`/`GETSPCHARA`
/// 在 exec 侧已直接扫 store（`vm.rs:1306-1345`）。本端口供直接调用 `CharacterPort`
/// 的宿主使用：注入后按 NO 返回首个匹配的活跃角色下标，未注入时显式 CodeEE（不静默 -1）。
pub trait CharaNoLookup {
    /// `want_sp`: `None` = 不筛 SP；`Some(false)` = 仅非 SP；`Some(true)` = 仅 SP
    /// （SP 角色 = `CFLAG[0] != 0`）。未找到返回 `Ok(-1)`。
    fn find_chara_by_no(&self, no: i64, want_sp: Option<bool>) -> Result<i64, ErbError>;
}

/// CHARA CSV 字节来源端口：把文件系统发现/读取从纯解析核心剥离。
///
/// 纯解析路径（[`CharaPrefetch::collect_with`] + [`CharaPrefetch::build`]）只依赖本 trait；
/// 宿主文件系统适配器在 [`crate::character_port_fs::FsCharaCsvSource`]（端口层模块，
/// 内核路径零 `std::fs` 依赖）。
pub trait CharaCsvSource: Send + Sync {
    /// 递归列出 `<csv_dir>` 下的普通文件（可跟随重解析点；调用方负责排序/筛选）。
    fn discover(&self, csv_dir: &Path) -> Vec<PathBuf>;
    /// 读取一个 CSV 文件字节；失败返回诊断文本（该文件模板入 load_errors）。
    fn read(&self, path: &Path) -> Result<Vec<u8>, String>;
}

pub struct FsCharacterPort {
    templates: HashMap<i64, Template>,
    sizes: VariableSizes,
    /// `Config.CompatiSPChara`（默认 false）；生产由宿主经 [`FsCharacterPort::with_sp_enabled`]
    /// 注入（desktop legacy/session、realturn driver 均已接线，config 键 `ConfigKey::CompatiSPChara`）。
    sp_enabled: bool,
    /// 装载期被中止的坏 CSV 文件错误（Kotlin `CsvLoader` 续行 CodeEE 的无 Result 构造器收集通道）；
    /// 坏文件模板不入表，其余文件继续。宿主可在启动后经 [`FsCharacterPort::load_errors`] 读取告警。
    load_errors: Vec<String>,
    /// 运行期角色表查询端口（可选注入；未注入时 GETCHARA/GETSPCHARA 显式报错）。
    chara_lookup: Option<Rc<dyn CharaNoLookup>>,
}

impl FsCharacterPort {
    /// 显式设置 SP 角色开关（对应 `Config.CompatiSPChara`；默认关）。
    pub fn with_sp_enabled(mut self, enabled: bool) -> Self {
        self.sp_enabled = enabled;
        self
    }

    /// 注入运行期角色表 NO 查询端口（供 `get_chara`/`get_spchara` 使用）。
    pub fn with_chara_lookup(mut self, lookup: Rc<dyn CharaNoLookup>) -> Self {
        self.chara_lookup = Some(lookup);
        self
    }

    /// 装载期被中止的坏 CSV 文件错误（对齐 Kotlin `CsvLoader` 续行 CodeEE，
    /// `CsvLoader.kt:150-172`）。`new`/`build` 无 Result 通道，故收集于此：坏文件模板不入表、
    /// 其余文件继续；宿主可在启动后读取并告警/上报。空切片表示全部文件正常。
    pub fn load_errors(&self) -> &[String] {
        &self.load_errors
    }
}

/// chara CSV 磁盘 I/O 预取结果。递归收集 `CHARA*.csv` 并并行 `fs::read`
/// （瓶颈是 junction/杀软对逐文件 open/read 的固定延迟，与 `KeywordTables`/`VariableSizes`
/// 无关），可在 `from_image` 适配期间于后台线程跑；`build` 阶段再做解码/解析（需关键字表）。
/// 读失败的文件以 `None` 占位，与旧实现「静默跳过」语义一致；`files` 已排序，合并 last-wins
/// 顺序与旧串行逐字相同。
pub struct CharaPrefetch {
    bytes: Vec<Result<Vec<u8>, String>>,
    /// 与 `bytes` 同序的 CHARA CSV 路径（错误消息定位用；`collect` 时保存）。
    paths: Vec<PathBuf>,
}

impl CharaPrefetch {
    /// 经注入的字节来源预取（无文件系统约定的纯入口，供宿主/测试替换实现）。
    pub fn collect_with(game_root: &Path, source: &dyn CharaCsvSource) -> Self {
        let csv_dir = game_root.join("CSV");
        let mut files = source.discover(&csv_dir);
        files.sort();
        let char_files: Vec<PathBuf> = files
            .into_iter()
            .filter(|path| {
                let fname = path
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("")
                    .to_string();
                let lower = fname.to_ascii_lowercase();
                lower.starts_with("chara") && lower.ends_with(".csv")
            })
            .collect();
        let bytes = parallel_read_chara_bytes(&char_files, source);
        Self { bytes, paths: char_files }
    }

    /// 用关键字表/尺寸表解码解析预取字节，产出角色模板端口。
    pub fn build(self, tables: &KeywordTables, sizes: &VariableSizes) -> FsCharacterPort {
        let (templates, load_errors) =
            parallel_parse_chara(&self.bytes, &self.paths, tables, sizes);
        FsCharacterPort {
            templates,
            sizes: sizes.clone(),
            sp_enabled: false,
            load_errors,
            chara_lookup: None,
        }
    }
}

/// 并行读入 CHARA CSV 字节（I/O 阶段，与关键字表无关）。
///
/// 旧实现串行 `fs::read`+`decode_text`+`load_file`，168 个小文件（共约 291KB）的墙钟主要
/// 是逐文件 open/read 经 junction/杀软的固定延迟（实测约 0.4s），而非 CPU 解析。按排序后
/// 文件均分块，worker 各自 `fs::read`，结果按全局下标写回 `Option<Vec<u8>>`（读失败 = None，
/// 与旧 `let Ok(bytes) = fs::read(path) else { continue }` 静默跳过一致）。
/// 8 worker 已达 ~7.5x 重叠，提到 16 无收益（I/O 子系统/杀软过滤已近串行），维持 8 上限。
fn parallel_read_chara_bytes(
    files: &[PathBuf],
    source: &dyn CharaCsvSource,
) -> Vec<Result<Vec<u8>, String>> {
    let n = files.len();
    let mut out: Vec<Result<Vec<u8>, String>> = (0..n).map(|_| Err("未读取".to_string())).collect();
    if n == 0 {
        return out;
    }
    let threads = std::thread::available_parallelism()
        .map(|p| p.get())
        .unwrap_or(4)
        .min(8)
        .max(2);
    let chunk = (n + threads - 1) / threads;
    std::thread::scope(|scope| {
        let mut handles = Vec::with_capacity(threads);
        for c in 0..threads {
            let lo = c * chunk;
            let hi = (lo + chunk).min(n);
            if lo >= hi {
                continue;
            }
            let slice = &files[lo..hi];
            handles.push(scope.spawn(move || {
                let mut local: Vec<(usize, Result<Vec<u8>, String>)> = Vec::with_capacity(hi - lo);
                for (k, path) in slice.iter().enumerate() {
                    local.push((lo + k, source.read(path)));
                }
                local
            }));
        }
        for h in handles {
            for (idx, bytes) in h.join().expect("chara read worker panicked") {
                out[idx] = bytes;
            }
        }
    });
    out
}

/// 并行解码+解析预取的 CHARA CSV 字节（CPU 阶段，需关键字表/尺寸表）。
///
/// 按全局下标均分块，worker 各自解码（BOM/UTF-8/CP932）并 `load_file` 产出独立 `HashMap`；
/// 主线程按块序、块内文件序 `extend` 合并，重复 NO 的「后文件覆盖前文件」顺序与旧串行逐字
/// 一致。解码失败（`decode_text` 返回 None）按旧语义静默跳过（不产出 map）。
fn parallel_parse_chara(
    bytes: &[Result<Vec<u8>, String>],
    paths: &[PathBuf],
    tables: &KeywordTables,
    sizes: &VariableSizes,
) -> (HashMap<i64, Template>, Vec<String>) {
    let n = bytes.len();
    if n == 0 {
        return (HashMap::new(), Vec::new());
    }
    let threads = std::thread::available_parallelism()
        .map(|p| p.get())
        .unwrap_or(4)
        .min(8)
        .max(2);
    let chunk = (n + threads - 1) / threads;
    let per_chunk: Vec<(Vec<HashMap<i64, Template>>, Vec<String>)> = std::thread::scope(|scope| {
        let mut handles = Vec::with_capacity(threads);
        for c in 0..threads {
            let lo = c * chunk;
            let hi = (lo + chunk).min(n);
            if lo >= hi {
                continue;
            }
            let slice = &bytes[lo..hi];
            handles.push(scope.spawn(move || {
                let mut out = Vec::with_capacity(hi - lo);
                let mut errors = Vec::new();
                for (k, raw_opt) in slice.iter().enumerate() {
                    let raw = match raw_opt {
                        Ok(raw) => raw,
                        Err(error) => {
                            errors.push(format!("{}: {error}", paths[lo + k].display()));
                            continue;
                        }
                    };
                    let Some(text) = decode_text(raw) else {
                        errors.push(format!(
                            "{}: 解码失败（既非 UTF-8 也非严格 CP932）",
                            paths[lo + k].display()
                        ));
                        continue;
                    };
                    let mut one = HashMap::new();
                    if let Err(e) = load_file(&text, tables, sizes, &mut one) {
                        // 续行符号违例等：对齐 Kotlin 中止本文件（模板不入表），错误收集到构造器。
                        errors.push(format!("{}: {e}", paths[lo + k].display()));
                        continue;
                    }
                    out.push(one);
                }
                (out, errors)
            }));
        }
        handles
            .into_iter()
            .map(|h| h.join().expect("chara parse worker panicked"))
            .collect()
    });
    // 块序 = 排序后文件的全局序；块内 out 序 = 文件序。extend 保 last-wins 覆盖语义。
    let mut merged = HashMap::with_capacity(n);
    let mut load_errors = Vec::new();
    for (chunk_maps, chunk_errors) in per_chunk {
        for one in chunk_maps {
            merged.extend(one);
        }
        load_errors.extend(chunk_errors);
    }
    (merged, load_errors)
}

/// 解码角色 CSV 字节：BOM UTF-8 优先 → 严格 UTF-8 → CP932 严格解码。
///
/// 对齐 Kotlin `CsvLoader.decodeDetected`（CsvLoader.kt:100-138）：带 BOM 按 UTF-8；
/// 无 BOM 先试 UTF-8，失败再按 CP932（windows-31j）严格解码；CP932 也失败则整文件跳过
/// （返回 `None`，调用方不装载），不再用 `from_utf8_lossy` 把非法字节替换成 U+FFFD 静默吞错。
fn decode_text(raw: &[u8]) -> Option<String> {
    if let Some(rest) = raw.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        if let Ok(s) = std::str::from_utf8(rest) {
            return Some(s.to_string());
        }
    }
    if let Ok(s) = std::str::from_utf8(raw) {
        return Some(s.to_string());
    }
    match rusera_vm_text::cp932::decode_strict(raw) {
        Ok(units) => String::from_utf16(&units).ok(),
        Err(_) => None,
    }
}

/// 去掉行首空格/Tab，并跳过 `;!;` / `;^;` 标记本身（标记后内容保留）。
/// 对齐 Kotlin `CsvLoader.stripLeadingWs`（CsvLoader.kt:100-138）。
fn strip_leading_ws(raw: &str) -> &str {
    let mut line = raw.trim_start_matches([' ', '\t']);
    loop {
        if let Some(rest) = line.strip_prefix(";!;") {
            line = rest;
        } else if let Some(rest) = line.strip_prefix(";^;") {
            line = rest;
        } else {
            break;
        }
    }
    line
}

/// 把物理行归并为逻辑行，对齐 Kotlin `CsvLoader.readEnabledLines`（CsvLoader.kt:140-186）：
/// - 行首空白与 `;!;` / `;^;` 标记由 [`strip_leading_ws`] 处理；裸 `;` 注释与空行跳过；
/// - 整行 trim 后恰为 `{` 开始多行连接，块内物理行原样以空格拼接（不剥行首、不过滤 `;`），
///   直到 trimStart 后以 `}` 开头且 trimEnd 恰为 `}` 的闭合行（闭合行本身不入合并）；
/// - 合并结果再经 strip，空或 `;` 开头则丢弃；
/// - 续行符号违例（孤立 `}`、`{` 行带文字、EOF 未闭合、闭合行带文字、块内单独 `{`）对齐
///   Kotlin 抛 CodeEE（CsvLoader.kt:150/154/160/169/172），此处返回带 1-based 行号的错误；
///   由 [`load_file`] 传播到 worker，按「中止本文件、模板不入表」处置（见 [`FsCharacterPort::load_errors`]）。
fn logical_lines(text: &str) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    let mut block: Option<String> = None;
    for (idx, physical) in text.lines().enumerate() {
        let line_no = idx + 1;
        if let Some(buf) = block.as_mut() {
            let span = physical.trim_start_matches([' ', '\t']);
            if span.starts_with('}') {
                // 闭合行 trim 两端后必须恰为 `}`（Kotlin CsvLoader.kt:166-170）。
                if span.trim_end_matches([' ', '\t']) == "}" {
                    // 闭合行不入合并（Kotlin CsvLoader.kt:166-170 break 前不 append）。
                    let merged = strip_leading_ws(buf).trim_end().to_string();
                    block = None;
                    if !merged.is_empty() && !merged.starts_with(';') {
                        out.push(merged);
                    }
                    continue;
                }
                return Err(format!(
                    "行连接结束符号'}}'所在的行不能包含'}}'以外的文字（第{line_no}行）"
                ));
            }
            if span == "{" {
                // 块内不允许再出现单独的 `{`（Kotlin CsvLoader.kt:171-172，只 TrimStart 后比较）。
                return Err(format!("意料之外的行连接开始符号'{{'（第{line_no}行）"));
            }
            buf.push_str(physical);
            buf.push(' ');
            continue;
        }
        let t = strip_leading_ws(physical);
        if t.is_empty() || t.starts_with(';') {
            continue;
        }
        if t.starts_with('}') {
            // 孤立闭合：Kotlin CsvLoader.kt:150 抛 continuationError。
            return Err(format!("意料之外的行连接结束符号'}}'（第{line_no}行）"));
        }
        if t.starts_with('{') {
            // `{` 行必须整行只有一个 `{`（Kotlin CsvLoader.kt:152-155，.NET Trim 两端）。
            if physical.trim() == "{" {
                block = Some(String::new());
                continue;
            }
            return Err(format!(
                "行连接开始符号'{{'所在的行不能包含'{{'以外的文字（第{line_no}行）"
            ));
        }
        out.push(t.trim_end().to_string());
    }
    if block.is_some() {
        // EOF 仍未遇到结束行（Kotlin CsvLoader.kt:158-161）。
        return Err(format!(
            "使用了行连接开始符号'{{'但没有找到结束符号'}}'（第{}行）",
            text.lines().count()
        ));
    }
    Ok(out)
}

fn split_csv_row(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_quotes = false;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        if in_quotes {
            if c == '"' {
                if chars.peek() == Some(&'"') {
                    cur.push('"');
                    chars.next();
                } else {
                    in_quotes = false;
                }
            } else {
                cur.push(c);
            }
        } else if c == '"' {
            in_quotes = true;
        } else if c == ',' {
            out.push(std::mem::take(&mut cur));
        } else {
            cur.push(c);
        }
    }
    out.push(cur);
    out
}

fn leading_int(raw: &str) -> Option<i64> {
    let s = raw.trim_start();
    let mut end = 0usize;
    let mut chars = s.char_indices().peekable();
    if let Some((_, c)) = chars.peek().copied() {
        if c == '-' || c == '+' {
            end = c.len_utf8();
        }
    }
    let start_digits = end;
    for (i, c) in s.char_indices().skip_while(|(i, _)| *i < start_digits) {
        if c.is_ascii_digit() {
            end = i + 1;
        } else {
            break;
        }
    }
    if end <= start_digits {
        return None;
    }
    s[..end].parse::<i64>().ok()
}

fn table_id_for_tag(tag: &str) -> Option<(&'static str, usize, usize)> {
    // (关键字表 id, 数值容器槽 0..9, VariableSizes.chara_int1d 界下标)
    match tag {
        "MARK" | "刻印" => Some(("MARK", 0, 5)),
        "経験" | "EXP" => Some(("EXP", 1, 4)),
        "能力" | "ABL" => Some(("ABL", 2, 2)),
        "基礎" | "BASE" => Some(("BASE", 3, 1)),
        "素質" | "TALENT" => Some(("TALENT", 4, 3)),
        "相性" | "RELATION" => Some(("RELATION", 5, 11)),
        "フラグ" | "CFLAG" => Some(("CFLAG", 6, 9)),
        "装着物" | "EQUIP" => Some(("EQUIP", 7, 12)),
        "珠" | "JUEL" => Some(("JUEL", 8, 10)),
        _ => None,
    }
}

fn load_file(
    text: &str,
    tables: &KeywordTables,
    sizes: &VariableSizes,
    templates: &mut HashMap<i64, Template>,
) -> Result<(), String> {
    let mut cur_no: Option<i64> = None;
    let mut cur = Template {
        int_vals: vec![HashMap::new(); 9],
        ..Template::default()
    };
    let mut flush = |no: Option<i64>, t: &mut Template| {
        if let Some(n) = no {
            templates.insert(n, std::mem::take(t));
            t.int_vals = vec![HashMap::new(); 9];
        }
    };
    for line in logical_lines(text)? {
        let line = line.trim_start_matches('\u{feff}');
        let cols = split_csv_row(line);
        if cols.len() < 2 || cols[0].trim().is_empty() {
            continue;
        }
        let tag_raw = cols[0].trim();
        let tag = tag_raw.to_ascii_uppercase();
        if tag == "NO" || tag_raw == "番号" {
            if cur_no.is_some() {
                continue;
            }
            if let Some(n) = leading_int(&cols[1]) {
                cur_no = Some(n);
            }
            continue;
        }
        if cur_no.is_none() {
            continue;
        }
        match tag.as_str() {
            "NAME" => cur.name = cols[1].clone(),
            "CALLNAME" => cur.callname = cols[1].clone(),
            "NICKNAME" => cur.nickname = cols[1].clone(),
            "MASTERNAME" => cur.mastername = cols[1].clone(),
            _ => {}
        }
        if tag_raw == "名前" {
            cur.name = cols[1].clone();
        } else if tag_raw == "呼び名" {
            cur.callname = cols[1].clone();
        } else if tag_raw == "あだ名" {
            cur.nickname = cols[1].clone();
        } else if tag_raw == "主人の呼び方" {
            cur.mastername = cols[1].clone();
        }
        if tag == "CSTR" {
            let key_raw = cols[1].trim_end();
            let key = leading_int(key_raw).or_else(|| {
                let bound = sizes.chara_str1d[0] as i64;
                let idx = tables.csv_lookup("CSTR", &cols[1])?;
                (idx >= 0 && idx < bound).then_some(idx)
            });
            if let Some(idx) = key {
                if idx >= 0 && (idx as u32) < sizes.chara_str1d[0] && cols.len() >= 3 {
                    cur.cstr.insert(idx, cols[2].clone());
                }
            }
            continue;
        }
        if let Some((table_id, slot, bound_idx)) = table_id_for_tag(&tag) {
            let bound = sizes.chara_int1d[bound_idx];
            let key = leading_int(cols[1].trim_end()).or_else(|| {
                let idx = tables.csv_lookup(table_id, &cols[1])?;
                (idx >= 0).then_some(idx)
            });
            if let Some(k) = key {
                if k >= 0 && k < bound as i64 {
                    let value = cols.get(2).and_then(|v| leading_int(v)).unwrap_or(1);
                    cur.int_vals[slot].insert(k, value);
                }
            }
        }
    }
    flush(cur_no, &mut cur);
    Ok(())
}

fn code_err(msg: String) -> ErbError {
    ErbError::Code {
        kind: CodeErrorKind::Other,
        message: ErbStr::from_str(&msg),
        line: 0,
    }
}

impl CharacterPort for FsCharacterPort {
    fn sp_chara_enabled(&mut self) -> bool {
        // 对应 Config.CompatiSPChara（Kotlin VarMethods.kt:107-113）；默认 false。
        // 生产由宿主经 with_sp_enabled 注入（desktop legacy/session、realturn driver 已接线），测试同入口。
        self.sp_enabled
    }

    /// `GETCHARA(no [, isSp])`：SP 关 → 不筛 SP 的首个匹配；SP 开 → `want_sp != 0` 先找
    /// 非 SP 再找 SP，否则仅非 SP（C# `FunctionMethodCreator.cs:3133-3152`）。
    fn get_chara(&mut self, no: i64, want_sp: i64) -> Result<i64, ErbError> {
        let Some(lookup) = self.chara_lookup.clone() else {
            return Err(code_err(
                "函数 GETCHARA: 未注入运行期角色表查询端口（FsCharacterPort 只持 CSV 模板；请注入 CharaNoLookup）"
                    .to_string(),
            ));
        };
        if !self.sp_enabled {
            return lookup.find_chara_by_no(no, None);
        }
        let non_sp = lookup.find_chara_by_no(no, Some(false))?;
        if want_sp == 0 || non_sp >= 0 {
            return Ok(non_sp);
        }
        lookup.find_chara_by_no(no, Some(true))
    }

    /// `GETSPCHARA(no)`：SP 关 → CodeEE（对齐 handler 门控）；SP 开 → 仅 SP 首命中。
    fn get_spchara(&mut self, no: i64) -> Result<i64, ErbError> {
        if !self.sp_enabled {
            return Err(code_err(
                "不能在标准设置下使用SP角色相关功能(请启用兼容性设置「使用SP角色」)".to_string(),
            ));
        }
        let Some(lookup) = self.chara_lookup.clone() else {
            return Err(code_err(
                "函数 GETSPCHARA: 未注入运行期角色表查询端口（FsCharacterPort 只持 CSV 模板；请注入 CharaNoLookup）"
                    .to_string(),
            ));
        };
        lookup.find_chara_by_no(no, Some(true))
    }

    fn exist_csv(&mut self, no: i64, _is_sp: i64) -> Result<bool, ErbError> {
        Ok(self.templates.contains_key(&no))
    }

    fn csv_str(
        &mut self,
        field: CharCsvStrField,
        no: i64,
        _is_sp: i64,
    ) -> Result<Option<ErbStr>, ErbError> {
        let Some(t) = self.templates.get(&no) else {
            return Ok(None);
        };
        let s = match field {
            CharCsvStrField::Name => &t.name,
            CharCsvStrField::CallName => &t.callname,
            CharCsvStrField::Nickname => &t.nickname,
            CharCsvStrField::MasterName => &t.mastername,
        };
        Ok(Some(ErbStr::from_str(s)))
    }

    fn csv_cstr(&mut self, no: i64, idx: i64, _is_sp: i64) -> Result<ErbStr, ErbError> {
        let Some(t) = self.templates.get(&no) else {
            return Err(code_err(format!("函数 CSVCSTR: 引用未定义的角色（NO {no}）")));
        };
        let size = self.sizes.chara_str1d[0] as i64;
        if idx < 0 || idx >= size {
            return Err(code_err(format!(
                "函数 CSVCSTR: 下标 {idx} 越界（CSTR 长度 {size}）"
            )));
        }
        Ok(ErbStr::from_str(t.cstr.get(&idx).map(String::as_str).unwrap_or("")))
    }

    fn csv_int(
        &mut self,
        field: CharCsvIntField,
        no: i64,
        idx: i64,
        _is_sp: i64,
    ) -> Result<i64, ErbError> {
        let (slot, bound_idx, name) = match field {
            CharCsvIntField::Base => (3, 1, "CSVBASE"),
            CharCsvIntField::Abl => (2, 2, "CSVABL"),
            CharCsvIntField::Mark => (0, 5, "CSVMARK"),
            CharCsvIntField::Exp => (1, 4, "CSVEXP"),
            CharCsvIntField::Relation => (5, 11, "CSVRELATION"),
            CharCsvIntField::Talent => (4, 3, "CSVTALENT"),
            CharCsvIntField::CFlag => (6, 9, "CSVCFLAG"),
            CharCsvIntField::Equip => (7, 12, "CSVEQUIP"),
            CharCsvIntField::Juel => (8, 10, "CSVJUEL"),
        };
        let Some(t) = self.templates.get(&no) else {
            return Err(code_err(format!("函数 {name}: 引用未定义的角色（NO {no}）")));
        };
        let var_name = name.trim_start_matches("CSV");
        let size = self.sizes.chara_int1d[bound_idx] as i64;
        if idx < 0 || idx >= size {
            return Err(code_err(format!(
                "函数 {name}: 下标 {idx} 越界（{var_name} 长度 {size}）"
            )));
        }
        Ok(t.int_vals[slot].get(&idx).copied().unwrap_or(0))
    }

    fn csv_snapshot(&mut self, no: i64, _is_sp: i64) -> Result<Option<CharaCsvSnapshot>, ErbError> {
        let Some(t) = self.templates.get(&no) else {
            return Ok(None);
        };
        let opt = |s: &str| {
            if s.is_empty() {
                None
            } else {
                Some(ErbStr::from_str(s))
            }
        };
        const SLOTS: [(usize, CharCsvIntField); 9] = [
            (3, CharCsvIntField::Base),
            (2, CharCsvIntField::Abl),
            (0, CharCsvIntField::Mark),
            (1, CharCsvIntField::Exp),
            (5, CharCsvIntField::Relation),
            (4, CharCsvIntField::Talent),
            (6, CharCsvIntField::CFlag),
            (7, CharCsvIntField::Equip),
            (8, CharCsvIntField::Juel),
        ];
        let mut int_vals = Vec::new();
        for (slot, field) in SLOTS {
            for (&idx, &v) in &t.int_vals[slot] {
                int_vals.push((field, idx, v));
            }
        }
        let mut cstr: Vec<(i64, ErbStr)> = Vec::new();
        for (&idx, s) in &t.cstr {
            if !s.is_empty() {
                cstr.push((idx, ErbStr::from_str(s)));
            }
        }
        Ok(Some(CharaCsvSnapshot {
            name: opt(&t.name),
            callname: opt(&t.callname),
            nickname: opt(&t.nickname),
            mastername: opt(&t.mastername),
            int_vals,
            cstr,
        }))
    }
}
