//! R9-A 装载序尺子（造尺子 + 装载序）。
//!
//! 目标：让 Rust 侧的语料遍历与 Kotlin `core-vm/.../frontend/Symbols.kt` 的
//! `LabelTable.loadOrder`（:725）/ `erhOrder`（:742）**同 cfg 口径**——
//! 同层文件按 ja-JP `Collator`（`Locale.JAPANESE` + `TERTIARY`）排序 → 同层子目录排序 →
//! 深度优先递归（`getFiles` :752-769）。
//!
//! 为什么不直接在运行期起 JVM：R9-A 出口要求 Rust 构建期/运行期**不依赖 JVM**。
//! 因此 ja-JP 排序所需的比较键由 `gen/LoadOrderDump.java` 一次性在 JDK17 下冻结到
//! `data/ja-jp-collation-keys.tsv`（`Collator.getCollationKey(name).toByteArray()` 的 hex），
//! 并已在生成器内**实证**「键字节无符号字典序 == `collator.compare` 全序」（对全部目录层
//! 直接子项 + 去重名字全集逐一相同，见 `data/load-order-manifest.json`）。
//!
//! ## 排序面三态（2026-12-25 第六批：可观测退化）
//!
//! - **Frozen**：本层全部名字都在冻结表里 ⇒ 按键字节序（== JDK `collator.compare` 全序），
//!   与历史产物逐字节一致。
//! - **Degraded**：本层出现表外名字（新语料 / 玩家口上包名）⇒ **该层**改用 UTF-16 码元序，
//!   并打一条 stderr 告警（含首个表外名字与条数）；**不再 panic**。
//! - 硬错只剩 IO；[`collation_key`] / [`ja_jp_cmp`] 这把「尺子」仍对表外名字硬错，
//!   供 `tests/load_order_parity.rs` 与生成器校验用（尺子不许自欺，遍历面才允许退化）。
//!
//! 退化的代价是**可观测的**：`WalkOutcome.collation / degraded_names / warning` 三件套随
//! 遍历结果一起返回，`family::CollectOutcome` 透传，编译链在 Degraded 时打告警行。
//! 语料新增/改名文件后仍应重跑 `gen/dump-load-order.ps1` 把表补齐（补齐即回到 Frozen）。
//!
//! 参照序（`data/load-order-erb.txt` / `load-order-erh.txt`）来自**真实 Kotlin 实现**，
//! 由 `tests/load_order_parity.rs` 逐路径全等且同序断言；本模块只负责「按冻结键走」，
//! 不自带参照序，避免自证。
//!
//! ## 键表是**并集**，不是某一版语料的快照（第七批）
//!
//! 键表本质是「名字 → ja-JP 排序键」的映射。4.980（canonical 编译基准）与 4.981 各有约 50 个
//! 互不相交的名字，谁做快照都会把对方顶成表外名字。现在表 = 两版的**并集**：
//! `gen/CollationKeyMerge.java`（只依赖 JDK）读现有表 + 只为表外名字算键 + 追加写回，
//! 老条目逐字节保留 ⇒ 两份语料都命中 `Frozen`，各自的排序键都正确。
//! 需要再纳入第三份语料时跑 `gen/merge-collation-keys.ps1 -CorpusRoot <ERB 根>`，
//! 并把 `data/load-order-manifest.json` 的 `artifactHashes` / `keyTableUnion` 一并对齐。

use std::cmp::Ordering;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// 冻结的 ja-JP CollationKey 表（`name \t hex(key bytes)`）。
///
/// 内容 = 4.980 ∪ 4.981 的并集（见模块头）；快照由 `gen/dump-load-order.ps1` 产，
/// 增量由 `gen/merge-collation-keys.ps1` 追加。运行期只读、不依赖 JVM。
const KEY_TABLE_TSV: &str = include_str!("../data/ja-jp-collation-keys.tsv");

/// 装载序 fail-closed 错误。调用方应让它硬失败（panic / `?` 上抛），不得吞掉后退回序数序。
#[derive(Debug)]
pub struct LoadOrderError {
    /// 错误类别：`missing-collation-key` / `io`。
    pub kind: &'static str,
    /// 触发错误的文件名（缺键时）或路径（IO 时）。
    pub name: String,
    pub path: PathBuf,
    pub message: String,
}

impl LoadOrderError {
    fn missing_key(name: &str) -> Self {
        Self {
            kind: "missing-collation-key",
            name: name.to_string(),
            path: PathBuf::from(name),
            message: format!(
                "ja-JP 装载序缺冻结排序键：{name:?}。禁止静默退化到 Unicode/序数序；\
                 请跑 gen/merge-collation-keys.ps1 -CorpusRoot <ERB 根> 把该名字并进 \
                 data/ja-jp-collation-keys.tsv（并集补齐），并复核 load-order-manifest.json 哈希。"
            ),
        }
    }

    fn io(dir: &Path, source: std::io::Error) -> Self {
        Self {
            kind: "io",
            name: dir.to_string_lossy().into_owned(),
            path: dir.to_path_buf(),
            message: format!("读取目录失败 {}: {source}", dir.display()),
        }
    }
}

impl std::fmt::Display for LoadOrderError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "[{}] {} (name={}, path={})",
            self.kind,
            self.message,
            self.name,
            self.path.display()
        )
    }
}

impl std::error::Error for LoadOrderError {}

/// 一次遍历的排序面状态（可观测退化，见模块头）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Collation {
    /// 本批名字全在冻结键表内：键字节序，与历史产物一致。
    #[default]
    Frozen,
    /// 本批出现表外名字：**该层**退化为 UTF-16 码元序（含告警）。
    Degraded,
}

/// 遍历结果：路径序 + 退化可观测面。
#[derive(Debug, Clone, Default)]
pub struct WalkOutcome {
    pub files: Vec<PathBuf>,
    pub collation: Collation,
    /// 触发退化的表外名字（去重，按发现序，最多 16 条；全量计数见 `degraded_count`）。
    pub degraded_names: Vec<String>,
    pub degraded_count: usize,
    /// 退化告警文本（Frozen 时 None）。调用方要打 stderr 就打这一行，别自己拼。
    pub warning: Option<String>,
}

impl WalkOutcome {
    fn frozen(files: Vec<PathBuf>) -> Self {
        WalkOutcome { files, collation: Collation::Frozen, degraded_names: Vec::new(), degraded_count: 0, warning: None }
    }
}

/// 遍历期的退化累加器（一次顶层调用一份）。
#[derive(Default)]
struct Report {
    count: usize,
    names: Vec<String>,
}

impl Report {
    fn note(&mut self, name: &str) {
        self.count += 1;
        if self.names.len() < 16 && !self.names.iter().any(|n| n == name) {
            self.names.push(name.to_string());
        }
    }

    fn finish(self, files: Vec<PathBuf>) -> WalkOutcome {
        if self.count == 0 {
            return WalkOutcome::frozen(files);
        }
        let first = self.names.first().cloned().unwrap_or_default();
        let warning = format!(
            "装载序退化（R9-A）：ja-JP 冻结键表缺 {} 个名字（首个 {first:?}），该层改用 UTF-16 码元序；重跑 gen/dump-load-order.ps1 可补齐",
            self.count
        );
        WalkOutcome {
            files,
            collation: Collation::Degraded,
            degraded_names: self.names,
            degraded_count: self.count,
            warning: Some(warning),
        }
    }
}

/// UTF-16 码元序（Java/Kotlin `String.compareTo` 口径）：退化层的排序尺子。
///
/// 自足实现（不借 `crate::utf16_order`）：本模块会被集成测试用 `#[path]` 内联，
/// 依赖 crate root 的模块会让内联编译失败。
fn utf16_cmp(a: &str, b: &str) -> Ordering {
    let mut ai = a.encode_utf16();
    let mut bi = b.encode_utf16();
    loop {
        match (ai.next(), bi.next()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(x), Some(y)) => match x.cmp(&y) {
                Ordering::Equal => continue,
                o => return o,
            },
        }
    }
}

fn hex_decode(hex: &str) -> Option<Vec<u8>> {
    let h = hex.as_bytes();
    if h.len() % 2 != 0 {
        return None;
    }
    let mut out = Vec::with_capacity(h.len() / 2);
    for i in (0..h.len()).step_by(2) {
        let hi = (h[i] as char).to_digit(16)?;
        let lo = (h[i + 1] as char).to_digit(16)?;
        out.push((hi * 16 + lo) as u8);
    }
    Some(out)
}

/// 解析冻结键表（进程内只解析一次）。
fn key_table() -> &'static HashMap<String, Vec<u8>> {
    static TABLE: OnceLock<HashMap<String, Vec<u8>>> = OnceLock::new();
    TABLE.get_or_init(|| {
        let mut map = HashMap::new();
        for line in KEY_TABLE_TSV.lines() {
            let line = line.trim_end_matches('\r');
            let Some((name, hex)) = line.split_once('\t') else {
                continue;
            };
            if let Some(bytes) = hex_decode(hex.trim()) {
                map.insert(name.to_string(), bytes);
            }
        }
        map
    })
}

/// 取某个文件名的冻结 ja-JP 排序键字节。
///
/// 缺键即 [`LoadOrderError`]（fail-closed），不提供任何 Unicode/序数兜底。
pub fn collation_key(name: &str) -> Result<&'static [u8], LoadOrderError> {
    match key_table().get(name) {
        Some(k) => Ok(k.as_slice()),
        None => Err(LoadOrderError::missing_key(name)),
    }
}

/// 按 ja-JP 冻结键比较两个文件名（键字节无符号字典序，等价于 JDK `collator.compare`）。
/// 任一名字缺键即硬错。
///
/// 尺子公开 API：lib 内遍历走 [`walk_sorted`] 的内部排序，本函数主要供集成测试/外部复用，
/// 故在 lib 构建下允许 dead_code 警告。
#[allow(dead_code)]
pub fn ja_jp_cmp(a: &str, b: &str) -> Result<Ordering, LoadOrderError> {
    let ka = collation_key(a)?;
    let kb = collation_key(b)?;
    Ok(ka.cmp(kb))
}

/// 复刻 Kotlin `getFiles(dir, suffix, sort=true, cmp=JA_JP)`（Symbols.kt:752-769）：
///
/// 1. 列 `dir` 直接子项；
/// 2. 普通文件且文件名小写以 `suffix` 结尾 → 排序；
/// 3. 子目录 → 排序；
/// 4. **先追加本层全部文件，再按排序后的目录顺序逐个递归追加**（同层文件 → 同层子目录 → 深度优先）。
///
/// 与 Kotlin 一致：`dir` 不是目录时返回空列表（`Files.isDirectory` 守卫）。
///
/// 排序面（第六批）：**本层**名字全在冻结表 ⇒ 键字节序（Frozen）；出现表外名字 ⇒ **本层**
/// 退化为 UTF-16 码元序（Degraded，告警随 [`WalkOutcome`] 返回，不再 panic）。
pub fn walk_sorted_ext(root: &Path, suffix: &str) -> Result<WalkOutcome, LoadOrderError> {
    let mut rep = Report::default();
    let files = walk_sorted_rec(root, suffix, &mut rep)?;
    Ok(rep.finish(files))
}

/// 兼容旧签名（只返路径）：lib 内遍历走 `*_ext`，本函数供集成测试/外部复用，故 allow(dead_code)。
#[allow(dead_code)]
pub fn walk_sorted(root: &Path, suffix: &str) -> Result<Vec<PathBuf>, LoadOrderError> {
    let out = walk_sorted_ext(root, suffix)?;
    emit_warning(&out);
    Ok(out.files)
}

/// 一次遍历的退化告警打点（stderr；Frozen 时静默）。不许静默退化 —— 告警是契约的一部分。
/// 兼容包装用的告警打点（lib 内已由 walk_ext_strict 直接打，故 allow(dead_code)）。
#[allow(dead_code)]
fn emit_warning(out: &WalkOutcome) {
    if let Some(w) = &out.warning {
        eprintln!("{w}");
    }
}

/// 递归主体：每层独立判 Frozen / Degraded（未受污染的历史层保持 ja-JP 键序，产物字节不变）。
fn walk_sorted_rec(
    root: &Path,
    suffix: &str,
    rep: &mut Report,
) -> Result<Vec<PathBuf>, LoadOrderError> {
    if !root.is_dir() {
        return Ok(Vec::new());
    }

    // 本层先收集（名字, 路径）不排序，再一次性判定本层尺子：
    // 任一名字缺键 ⇒ 本层**整层**退化（逐项混合两把尺子的序没有语义）。
    let mut raw_files: Vec<(String, PathBuf)> = Vec::new();
    let mut raw_dirs: Vec<(String, PathBuf)> = Vec::new();
    let entries = fs::read_dir(root).map_err(|e| LoadOrderError::io(root, e))?;
    for entry in entries {
        let entry = entry.map_err(|e| LoadOrderError::io(root, e))?;
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        // 用目录枚举已缓存的 file_type() 判类型，**不再** path.is_dir()/is_file()：
        // 后者每个条目额外一次 stat（Windows 上本项目语料实测单次毫秒级，5085 条目合计数十秒，
        // 是 walk+sort 从 175ms 退化到 ~20s 的根因）。枚举结果里已带类型，零额外 syscall。
        let ft = entry.file_type().map_err(|e| LoadOrderError::io(root, e))?;
        if ft.is_dir() {
            raw_dirs.push((name, path));
        } else if ft.is_file()
            && name
                .get(name.len().saturating_sub(suffix.len())..)
                .map(|tail| tail.eq_ignore_ascii_case(suffix))
                .unwrap_or(false)
        {
            raw_files.push((name, path));
        }
    }

    let table = key_table();
    let mut degraded = false;
    for (name, _) in raw_files.iter().chain(raw_dirs.iter()) {
        if !table.contains_key(name) {
            degraded = true;
            rep.note(name);
        }
    }

    let mut out: Vec<PathBuf> = Vec::with_capacity(raw_files.len() + raw_dirs.len());
    if degraded {
        // 退化尺子：UTF-16 码元序（Java/Kotlin String.compareTo 口径）。
        raw_files.sort_by(|a, b| utf16_cmp(&a.0, &b.0));
        raw_dirs.sort_by(|a, b| utf16_cmp(&a.0, &b.0));
    } else {
        // 键字节序即 ja-JP 全序；稳定排序保留同键时的枚举次序（语料 TERTIARY 下实测无并列）。
        raw_files.sort_by(|a, b| table[a.0.as_str()].cmp(&table[b.0.as_str()]));
        raw_dirs.sort_by(|a, b| table[a.0.as_str()].cmp(&table[b.0.as_str()]));
    }
    for (_, path) in raw_files {
        out.push(path);
    }
    for (_, dir) in raw_dirs {
        out.extend(walk_sorted_rec(&dir, suffix, rep)?);
    }
    Ok(out)
}

/// 递归找名字含 `#` 的子目录（复刻 `loadOrder` 的 hashDirs 扫描，Symbols.kt:729-733）。
fn find_hash_dirs(root: &Path) -> Result<Vec<PathBuf>, LoadOrderError> {
    fn rec(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), LoadOrderError> {
        let Ok(entries) = fs::read_dir(dir) else {
            return Ok(());
        };
        for entry in entries.flatten() {
            // 同 `walk_sorted`：用枚举缓存类型，避免逐项 stat。
            let Ok(ft) = entry.file_type() else { continue };
            if ft.is_dir() {
                let path = entry.path();
                let name = entry.file_name().to_string_lossy().into_owned();
                if name.contains('#') {
                    out.push(path.clone());
                }
                rec(&path, out)?;
            }
        }
        Ok(())
    }
    let mut out = Vec::new();
    rec(root, &mut out)?;
    Ok(out)
}

/// 复刻 Kotlin `LabelTable.loadOrder(corpus)`（Symbols.kt:725-739）：
/// 先取常规 `.erb` 序；若存在名字含 `#` 的目录，把这些目录内的 `.erb` 前置并去重。
/// 本语料 hashDirs 为空（生成器实测 `hashDirsContainingHash=0`），故等价于 [`walk_sorted`]。
///
/// 退化面：整次 erb 遍历共用一份 `Report`（主 walk + hashDirs 内的 walk），告警只打一次。
pub fn walk_erb_ext(root: &Path) -> Result<WalkOutcome, LoadOrderError> {
    let mut rep = Report::default();
    let erb = walk_sorted_rec(root, ".erb", &mut rep)?;
    let hash_dirs = find_hash_dirs(root)?;
    if hash_dirs.is_empty() {
        return Ok(rep.finish(erb));
    }

    let mut first: Vec<PathBuf> = Vec::new();
    let mut first_set: std::collections::HashSet<PathBuf> = std::collections::HashSet::new();
    for dir in &hash_dirs {
        for file in walk_sorted_rec(dir, ".erb", &mut rep)? {
            let norm = file.canonicalize().unwrap_or_else(|_| file.clone());
            if first_set.insert(norm) {
                first.push(file);
            }
        }
    }
    let mut erb = erb;
    erb.retain(|p| {
        let norm = p.canonicalize().unwrap_or_else(|_| p.clone());
        !first_set.contains(&norm)
    });
    first.extend(erb);
    Ok(rep.finish(first))
}

/// 兼容旧签名（只返路径）；同 walk_sorted 的 allow(dead_code) 理由。
#[allow(dead_code)]
pub fn walk_erb(root: &Path) -> Result<Vec<PathBuf>, LoadOrderError> {
    let out = walk_erb_ext(root)?;
    emit_warning(&out);
    Ok(out.files)
}

/// 复刻 Kotlin `LabelTable.erhOrder(corpus)`（Symbols.kt:742-743）：独立扫 `.erh`。
pub fn walk_erh_ext(root: &Path) -> Result<WalkOutcome, LoadOrderError> {
    walk_sorted_ext(root, ".erh")
}

/// 兼容旧签名（只返路径）；同 walk_sorted 的 allow(dead_code) 理由。
#[allow(dead_code)]
pub fn walk_erh(root: &Path) -> Result<Vec<PathBuf>, LoadOrderError> {
    let out = walk_erh_ext(root)?;
    emit_warning(&out);
    Ok(out.files)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_root(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let p = std::env::temp_dir().join(format!("r9a-load-order-{tag}-{}-{nanos}", std::process::id()));
        fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn key_table_parses_and_covers_corpus_names() {
        let t = key_table();
        assert!(t.len() > 4000, "键表应覆盖全语料名字，实际 {}", t.len());
        assert!(t.contains_key("BATTLE.ERB"));
        assert!(t.contains_key("ANOTHER_TALK.ERB"));
        assert!(t.contains_key("DIM.ERH"));
        assert!(collation_key("BATTLE.ERB").unwrap().len() > 0);
    }

    #[test]
    fn known_ja_jp_order_matches_frozen_prefix() {
        // 与 data/load-order-erb.txt 首三条一致：ANOTHER_TALK < BATTLE < CHARA_LIST。
        assert_eq!(ja_jp_cmp("ANOTHER_TALK.ERB", "BATTLE.ERB").unwrap(), Ordering::Less);
        assert_eq!(ja_jp_cmp("BATTLE.ERB", "CHARA_LIST.ERB").unwrap(), Ordering::Less);
        assert_eq!(ja_jp_cmp("BATTLE.ERB", "ANOTHER_TALK.ERB").unwrap(), Ordering::Greater);
    }

    #[test]
    fn missing_name_is_fail_closed_no_unicode_fallback() {
        let err = collation_key("ZZZ_NOT_IN_TABLE_9f3a2b.ERB").expect_err("缺键必须硬错");
        assert_eq!(err.kind, "missing-collation-key");
        assert!(err.message.contains("fail-closed") || err.message.contains("禁止静默退化"));
        // 比较器同样硬错，绝不退回码点/序数序。
        assert!(ja_jp_cmp("ZZZ_NOT_IN_TABLE_9f3a2b.ERB", "BATTLE.ERB").is_err());
    }

    #[test]
    fn walk_sorted_files_first_then_sorted_dirs_recurse() {
        let root = temp_root("recurse");
        // 根层两个文件（键序 ANOTHER_TALK < BATTLE）。
        fs::write(root.join("BATTLE.ERB"), b"").unwrap();
        fs::write(root.join("ANOTHER_TALK.ERB"), b"").unwrap();
        // 子目录用语料内已知名字（键表按名字收录，与类型无关），内含一个 erb。
        let sub = root.join("CHARA_LIST.ERB");
        fs::create_dir_all(&sub).unwrap();
        fs::write(sub.join("SYSTEM.ERB"), b"").unwrap();

        let got = walk_sorted(&root, ".erb").unwrap();
        let rel: Vec<String> = got
            .iter()
            .map(|p| p.strip_prefix(&root).unwrap().to_string_lossy().replace('\\', "/"))
            .collect();
        assert_eq!(
            rel,
            vec![
                "ANOTHER_TALK.ERB".to_string(),
                "BATTLE.ERB".to_string(),
                "CHARA_LIST.ERB/SYSTEM.ERB".to_string(),
            ]
        );
        let _ = fs::remove_dir_all(&root);
    }

    /// 第六批改判：表外名字**不再 panic**，而是本层退化 + 告警（尺子 API 仍硬错，见上一条用例）。
    #[test]
    fn walk_unknown_file_degrades_with_warning() {
        let root = temp_root("unknown");
        fs::write(root.join("ZZZ_UNKNOWN_9f3a2b.ERB"), b"").unwrap();
        let out = walk_sorted_ext(&root, ".erb").expect("表外名字不再 hard error");
        assert_eq!(out.collation, Collation::Degraded);
        assert_eq!(out.files.len(), 1);
        assert_eq!(out.degraded_count, 1);
        assert!(out.degraded_names.contains(&"ZZZ_UNKNOWN_9f3a2b.ERB".to_string()));
        let w = out.warning.expect("退化必须有告警文本");
        assert!(w.contains("ZZZ_UNKNOWN_9f3a2b.ERB"), "{w}");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn walk_missing_root_returns_empty_like_kotlin() {
        let root = std::env::temp_dir().join(format!("r9a-does-not-exist-{}", std::process::id()));
        assert!(walk_sorted(&root, ".erb").unwrap().is_empty());
    }
}
