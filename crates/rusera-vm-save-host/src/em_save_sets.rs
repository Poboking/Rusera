//! EM 存档名单（`EmSaveSets.kt` → `ConstantData.cs:1309-1408`）。
//!
//! 解析 `<csvDir>/VarExt*.csv`（递归，大小写不敏感前缀/后缀），按 `\r\n`/`\r`/`\n`
//! 切行，逐行识别九条指令（`SAVE_MAPS`/`SAVE_XMLS`/`SAVE_DTS`、`GLOBAL_*`、`STATIC_*`）。
//! 名单内名字按原样字符串保存（区分大小写），去重并保持首次出现顺序。
//!
//! - 单文件解码：BOM → 严格 UTF-8 → 严格 CP932；任一文件解码/读取失败 ⇒ 放弃**全部
//!   剩余文件**（不是跳过这一个），因为多收后续文件会让 SAVE/SAVEGLOBAL 写出原版不
//!   写的扩展段。
//! - 接受集 = `save ∪ global`；`staticSets` 只服务 RESETGLOBAL 清空，不进接受集。

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use crate::error::{ErrorKind, SaveError};

/// `EmDataNames`：三张容器名单（有序、去重）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EmDataNames {
    pub maps: Vec<String>,
    pub xmls: Vec<String>,
    pub dts: Vec<String>,
}

impl EmDataNames {
    pub const EMPTY: Self = Self {
        maps: Vec::new(),
        xmls: Vec::new(),
        dts: Vec::new(),
    };

    pub fn new(maps: Vec<String>, xmls: Vec<String>, dts: Vec<String>) -> Self {
        Self { maps, xmls, dts }
    }

    pub fn is_empty(&self) -> bool {
        self.maps.is_empty() && self.xmls.is_empty() && self.dts.is_empty()
    }

    /// `save ∪ global`：按三张表各自去重（保序）。
    pub fn union(&self, other: &Self) -> Self {
        fn merge(a: &[String], b: &[String]) -> Vec<String> {
            let mut out: Vec<String> = Vec::with_capacity(a.len() + b.len());
            let mut seen: HashSet<String> = HashSet::with_capacity(a.len() + b.len());
            for name in a.iter().chain(b.iter()) {
                if seen.insert(name.clone()) {
                    out.push(name.clone());
                }
            }
            out
        }
        Self {
            maps: merge(&self.maps, &other.maps),
            xmls: merge(&self.xmls, &other.xmls),
            dts: merge(&self.dts, &other.dts),
        }
    }
}

/// 解析出的 EM 存档名单（对应 `EmSaveSets`）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EmSaveSets {
    pub save: EmDataNames,
    pub global: EmDataNames,
    /// `STATIC_MAPS` / `STATIC_XMLS` / `STATIC_DTS`：只用于 RESETGLOBAL 清空。
    pub static_sets: EmDataNames,
}

impl EmSaveSets {
    pub const EMPTY: Self = Self {
        save: EmDataNames::EMPTY,
        global: EmDataNames::EMPTY,
        static_sets: EmDataNames::EMPTY,
    };

    /// 装载接受集：`Save* ∪ Global*`（`static_sets` **不在**此集）。
    pub fn load_accept(&self) -> EmDataNames {
        self.save.union(&self.global)
    }
}

#[derive(Default)]
struct Pools {
    save_maps: Vec<String>,
    save_xmls: Vec<String>,
    save_dts: Vec<String>,
    global_maps: Vec<String>,
    global_xmls: Vec<String>,
    global_dts: Vec<String>,
    static_maps: Vec<String>,
    static_xmls: Vec<String>,
    static_dts: Vec<String>,
}

fn add_all(target: &mut Vec<String>, names: &[String]) {
    let mut seen: HashSet<String> = target.iter().cloned().collect();
    for name in names {
        if seen.insert(name.clone()) {
            target.push(name.clone());
        }
    }
}

impl Pools {
    fn apply_directive(&mut self, directive: &str, names: &[String], ignore_case: bool) -> bool {
        let eq = |expected: &str| {
            if ignore_case {
                directive.eq_ignore_ascii_case(expected)
            } else {
                directive == expected
            }
        };
        if eq("SAVE_MAPS") {
            add_all(&mut self.save_maps, names);
        } else if eq("SAVE_XMLS") {
            add_all(&mut self.save_xmls, names);
        } else if eq("SAVE_DTS") {
            add_all(&mut self.save_dts, names);
        } else if eq("GLOBAL_MAPS") {
            add_all(&mut self.global_maps, names);
        } else if eq("GLOBAL_XMLS") {
            add_all(&mut self.global_xmls, names);
        } else if eq("GLOBAL_DTS") {
            add_all(&mut self.global_dts, names);
        } else if eq("STATIC_XMLS") {
            add_all(&mut self.static_xmls, names);
        } else if eq("STATIC_MAPS") {
            add_all(&mut self.static_maps, names);
        } else if eq("STATIC_DTS") {
            add_all(&mut self.static_dts, names);
        } else {
            return false;
        }
        true
    }

    fn into_sets(self) -> EmSaveSets {
        EmSaveSets {
            save: EmDataNames::new(self.save_maps, self.save_xmls, self.save_dts),
            global: EmDataNames::new(self.global_maps, self.global_xmls, self.global_dts),
            static_sets: EmDataNames::new(self.static_maps, self.static_xmls, self.static_dts),
        }
    }
}

/// 解析 `<csvDir>/VarExt*.csv`（递归）。
///
/// 目录/读文件/解码失败显式返回错误；根目录不存在是正常空名单。
pub fn parse_em_save_sets(csv_dir: &Path, ignore_case: bool) -> Result<EmSaveSets, SaveError> {
    match std::fs::metadata(csv_dir) {
        Ok(meta) if meta.is_dir() => {}
        Ok(_) => return Ok(EmSaveSets::EMPTY),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(EmSaveSets::EMPTY),
        Err(error) => {
            return Err(SaveError::new(
                ErrorKind::InvalidStructure,
                0,
                format!("读取 EM 名单目录 {} 失败: {error}", csv_dir.display()),
            ))
        }
    }
    let mut files = Vec::new();
    walk_files(csv_dir, &mut files).map_err(|error| {
        SaveError::new(
            ErrorKind::InvalidStructure,
            0,
            format!("遍历 EM 名单目录 {} 失败: {error}", csv_dir.display()),
        )
    })?;
    let mut csv_files: Vec<PathBuf> = files
        .into_iter()
        .filter(|path| {
            path.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(matches_var_ext_pattern)
        })
        .collect();
    // 文件顺序按名字（完整路径）排序，只为读档条目顺序确定。
    csv_files.sort_by(|a, b| a.to_string_lossy().cmp(&b.to_string_lossy()));
    let mut pools = Pools::default();
    for path in csv_files {
        let bytes = std::fs::read(&path).map_err(|error| {
            SaveError::new(ErrorKind::InvalidStructure, 0, format!("读取 EM 名单 {} 失败: {error}", path.display()))
        })?;
        let text = crate::text::decode_detected_text(&bytes).map_err(|mut error| {
            error.message = format!("解码 EM 名单 {} 失败: {}", path.display(), error.message);
            error
        })?;
        ingest_lines(&text, ignore_case, &mut pools);
    }
    Ok(pools.into_sets())
}

/// 用内存中的 (文件名/路径, 字节) 列表解析（测试/宿主虚拟 FS 用）。
///
/// `files` 中仅名字匹配 `VarExt*.csv` 的条目参与；调用方负责排序（或按给定顺序）。
/// 解码失败返回分类错误，不交付只解析了一半的名单。
pub fn parse_em_save_sets_from_bytes<'a, I>(files: I, ignore_case: bool) -> Result<EmSaveSets, SaveError>
where
    I: IntoIterator<Item = (&'a str, Vec<u8>)>,
{
    let mut pools = Pools::default();
    for (name, bytes) in files {
        let Some(base) = Path::new(name).file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if !matches_var_ext_pattern(base) {
            continue;
        }
        let text = crate::text::decode_detected_text(&bytes).map_err(|mut error| {
            error.message = format!("解码 EM 名单 {name} 失败: {}", error.message);
            error
        })?;
        ingest_lines(&text, ignore_case, &mut pools);
    }
    Ok(pools.into_sets())
}

fn walk_files(dir: &Path, out: &mut Vec<PathBuf>) -> std::io::Result<()> {
    let mut stack = vec![dir.to_path_buf()];
    let mut visited: HashSet<PathBuf> = HashSet::new();
    while let Some(current) = stack.pop() {
        let canonical = std::fs::canonicalize(&current)?;
        if !visited.insert(canonical) {
            continue;
        }
        for entry in std::fs::read_dir(&current)? {
            let entry = entry?;
            let path = entry.path();
            let metadata = entry.metadata()?;
            if metadata.is_dir() {
                stack.push(path);
            } else if metadata.is_file() {
                out.push(path);
            }
        }
    }
    Ok(())
}

/// `Directory.GetFiles(csvPath, "VarExt*.csv")`：前缀 + 后缀，大小写不敏感（Windows 口径）。
fn matches_var_ext_pattern(file_name: &str) -> bool {
    let lower = file_name.to_ascii_lowercase();
    lower.starts_with("varext") && lower.ends_with(".csv")
}

fn ingest_lines(text: &str, ignore_case: bool, pools: &mut Pools) {
    for raw in split_lines(text) {
        let Some(body) = line_body(&raw) else {
            continue;
        };
        let parts: Vec<&str> = body.split(',').collect();
        if parts.len() < 2 || parts[0].is_empty() {
            continue;
        }
        let names: Vec<String> = parts[1..].iter().map(|p| p.trim().to_string()).collect();
        pools.apply_directive(parts[0], &names, ignore_case);
    }
}

/// `File.ReadAllLines` 切行：`\r\n` / `\r` / `\n` 三种行尾都算。
fn split_lines(text: &str) -> Vec<String> {
    if text.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut current = String::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\r' => {
                out.push(std::mem::take(&mut current));
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
            }
            '\n' => out.push(std::mem::take(&mut current)),
            _ => current.push(c),
        }
    }
    out.push(current);
    out
}

/// 行首空白/注释跳过后的正文（`EraStreamReader.ReadEnabledLine`）。
///
/// - 行首 `' '`/`\t` 跳过；`c.code <= 32` 的控制字符处返回剩余正文；
/// - `;!;` / `;^;` 是跳过的标记（不在正文内）；其他 `;` 起为注释 ⇒ 整行作废；
/// - 全空白行返回 `None`。
fn line_body(line: &str) -> Option<String> {
    let mut i = 0;
    loop {
        if i >= line.len() {
            return None;
        }
        let rest = &line[i..];
        let c = rest.chars().next()?;
        if c == ' ' || c == '\t' {
            i += 1;
            continue;
        }
        if (c as u32) <= 32 {
            return Some(rest.to_string());
        }
        if c == ';' {
            if rest.starts_with(";!;") || rest.starts_with(";^;") {
                i += 3;
                continue;
            }
            return None;
        }
        return Some(rest.to_string());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_nine_directives_and_union() {
        let csv = "\
SAVE_MAPS, m1 ,m2,\r
save_xmls,x1\r\n\
 ; comment line\r
;!;SAVE_DTS,d1\n\
GLOBAL_MAPS,g1,m1\n\
STATIC_XMLS,sx\n\
UNKNOWN,zzz\n\
SAVE_MAPS\n\
,dropped\n";
        let sets = parse_em_save_sets_from_bytes([("VarExt_a.csv", csv.as_bytes().to_vec())], true).unwrap();
        assert_eq!(sets.save.maps, vec!["m1", "m2", ""]);
        assert_eq!(sets.save.xmls, vec!["x1"]);
        assert_eq!(sets.save.dts, vec!["d1"]);
        assert_eq!(sets.global.maps, vec!["g1", "m1"]);
        assert_eq!(sets.static_sets.xmls, vec!["sx"]);
        let accept = sets.load_accept();
        assert_eq!(accept.maps, vec!["m1", "m2", "", "g1"]);
        assert!(sets.static_sets.maps.is_empty());
        assert!(sets.static_sets.dts.is_empty());
    }

    #[test]
    fn case_sensitive_names_and_ignore_case_directive() {
        let csv = "save_maps,dt_x\n";
        let sets = parse_em_save_sets_from_bytes([("VarExt.csv", csv.as_bytes().to_vec())], true).unwrap();
        assert_eq!(sets.save.maps, vec!["dt_x"]);
        let sets_ci_off =
            parse_em_save_sets_from_bytes([("VarExt.csv", csv.as_bytes().to_vec())], false).unwrap();
        assert!(sets_ci_off.save.maps.is_empty());
    }

    #[test]
    fn decode_failure_stops_remaining_files() {
        let mut bad = b"V".to_vec();
        // 0x81 0x20 in CP932 is invalid; not valid UTF-8 either.
        bad.extend_from_slice(&[0x81, 0x20]);
        let files = vec![
            ("VarExt_a.csv", b"SAVE_MAPS,ok\n".to_vec()),
            ("VarExt_b.csv", bad),
            ("VarExt_c.csv", b"SAVE_MAPS,after\n".to_vec()),
        ];
        let error = parse_em_save_sets_from_bytes(files, true).expect_err("bad file must fail whole load");
        assert!(error.message.contains("VarExt_b.csv"), "{error}");
    }

    #[test]
    fn cp932_file_is_decoded() {
        // "SAVE_MAPS," + "表" in CP932 (0x95 0x5C)
        let mut bytes = b"SAVE_MAPS,".to_vec();
        bytes.extend_from_slice(&[0x95, 0x5C]);
        bytes.push(b'\n');
        let sets = parse_em_save_sets_from_bytes([("varext.CSV", bytes)], true).unwrap();
        assert_eq!(sets.save.maps, vec!["表"]);
    }

    #[test]
    fn ordered_union_dedup_matches_first_occurrence_for_large_lists() {
        let a: Vec<String> = (0..2000).map(|i| format!("MAP_{}", i % 1500)).collect();
        let b: Vec<String> = (0..2000).rev().map(|i| format!("MAP_{}", i % 1700)).collect();
        let left = EmDataNames::new(a.clone(), vec!["X".into(), "X".into()], Vec::new());
        let right = EmDataNames::new(b.clone(), vec!["x".into(), "X".into()], Vec::new());
        let union = left.union(&right);
        let mut expected = Vec::new();
        for name in a.iter().chain(b.iter()) {
            if !expected.iter().any(|existing| existing == name) {
                expected.push(name.clone());
            }
        }
        assert_eq!(union.maps, expected, "HashSet 仅用于去重，输出必须保持首次出现顺序");
        assert_eq!(union.xmls, vec!["X", "x"], "名单区分大小写且保序");
    }
}
