//! 国内镜像仓更新清单（发布物 `manifest.txt`）的数据模型与解析。
//!
//! 语义锚：`core-vm/src/jvmMain/kotlin/com/rusera/port/core/update/UpdateManifest.kt`。
//! 消费侧宽容：未知键只 warning、可选组坏只 warning 并当缺席、必填组坏/格式过高/半份清单才拒。
//! 本模块只负责读，不碰网络/文件系统（铁律 4）。

use std::collections::{HashMap, HashSet};

use crate::block_delta::BlockDeltaManifest;
use crate::model::{ApkChannel, ApkPatch, Artifact, AssetsChannel, ModPatchChannel, UpdateInfo};
use crate::policy::UpdatePolicy;

/// 解析结果。锚 `UpdateManifest.kt:99-106`。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ManifestRead {
    /// 解析成功（可能带 warnings）。
    Ready(UpdateInfo),
    /// 解析失败：problems 是可直接上屏的中文原因。
    Rejected(Vec<String>),
}

/// 清单解析入口（对应 Kotlin `object UpdateManifest`）。
pub struct UpdateManifest;

impl UpdateManifest {
    /// 本客户端认识的清单格式版本；高于它就拒。锚 `UpdateManifest.kt:262`。
    pub const FORMAT_SUPPORTED: i32 = 1;
    /// 清单文本体积上限（文档常量；Kotlin parse 未强制，保留对齐）。锚 `UpdateManifest.kt:265`。
    pub const MAX_MANIFEST_BYTES: i64 = 64 * 1024;
    /// 单个下载文件字节数上限（4 GiB）。锚 `UpdateManifest.kt:268`。
    pub const MAX_ARTIFACT_BYTES: i64 = 4 * 1024 * 1024 * 1024;
    /// note 显示长度上限（字符）。锚 `UpdateManifest.kt:271`。
    pub const MAX_NOTE_CHARS: usize = 500;
    /// 无 assets-base-version 键（或值非法）时的读数：-1。锚 `UpdateManifest.kt:279`。
    pub const NO_ASSETS_BASE_VERSION: i64 = -1;
    /// 无 min-supported-version 键（或值非法）时的读数：-1。锚 `UpdateManifest.kt:287`。
    pub const NO_MIN_SUPPORTED_VERSION: i64 = -1;

    /// 清单文本 → ManifestRead（纯函数）。锚 `UpdateManifest.kt:335-491`。
    pub fn parse(text: &str) -> ManifestRead {
        // L29-P3-10：MAX_MANIFEST_BYTES 必须实际生效，拒绝超长输入而不是无界解析。
        if text.len() as i64 > Self::MAX_MANIFEST_BYTES {
            return ManifestRead::Rejected(vec![format!(
                "清单文本超长：{} 字节 > {}",
                text.len(),
                Self::MAX_MANIFEST_BYTES
            )]);
        }
        let mut problems: Vec<String> = Vec::new();
        let mut warnings: Vec<String> = Vec::new();
        // 保序键值表（Kotlin LinkedHashMap），线性查找；清单 ≤64KiB，O(n²) 可忽略。
        let mut values: Vec<(String, String)> = Vec::new();
        let mut mirrors: Vec<String> = Vec::new();
        let mut duplicate_keys: Vec<String> = Vec::new();
        let mut duplicate_line_nos: HashMap<String, usize> = HashMap::new();
        let mut line_no = 0usize;

        // P2-1：UTF-8 BOM 在首行会粘成键名首字符，解析前剥掉（验签吃原始字节，不在此剥）。
        let body = text.strip_prefix('\u{FEFF}').unwrap_or(text);
        for raw in body.split('\n') {
            line_no += 1;
            let line = raw.trim_end_matches('\r').trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let Some(space) = line.find(' ') else {
                problems.push(format!("第 {line_no} 行不是「键 值」：{line}"));
                continue;
            };
            if space == 0 {
                problems.push(format!("第 {line_no} 行不是「键 值」：{line}"));
                continue;
            }
            let key = &line[..space];
            let value = line[space + 1..].trim().to_string();
            if key == KEY_MIRROR {
                mirrors.push(value);
                continue;
            }
            if kv_contains(&values, key) {
                if !duplicate_keys.iter().any(|k| k == key) {
                    duplicate_keys.push(key.to_string());
                }
                duplicate_line_nos.entry(key.to_string()).or_insert(line_no);
                continue;
            }
            values.push((key.to_string(), value));
        }

        // P1-2 重复键分档。
        // 保序（按首次出现）：warning 顺序不能依赖 HashMap 迭代序。
        let mut ignored_groups: Vec<(String, Vec<String>)> = Vec::new();
        for key in &duplicate_keys {
            if REQUIRED_KEYS.contains(&key.as_str()) {
                problems.push(format!(
                    "第 {} 行键名重复：{key}",
                    duplicate_line_nos.get(key).copied().unwrap_or(0)
                ));
                continue;
            }
            if let Some(group) = OPTIONAL_KEY_GROUP
                .iter()
                .find(|(k, _)| k == key)
                .map(|(_, g)| *g)
            {
                match ignored_groups.iter_mut().find(|(g, _)| g == group) {
                    Some((_, keys)) => keys.push(key.clone()),
                    None => ignored_groups.push((group.to_string(), vec![key.clone()])),
                }
            } else {
                warnings.push(format!(
                    "第 {} 行键名重复：{key}，保留第一次出现的值",
                    duplicate_line_nos.get(key).copied().unwrap_or(0)
                ));
            }
        }
        if !problems.is_empty() {
            return ManifestRead::Rejected(problems);
        }
        for (group, keys) in &ignored_groups {
            warnings.push(format!(
                "可选组 {group} 键名重复（{}）：整组忽略",
                keys.join("、")
            ));
            let removed: HashSet<&str> = OPTIONAL_KEY_GROUP
                .iter()
                .filter(|(_, g)| g == group)
                .map(|(k, _)| *k)
                .collect();
            values.retain(|(k, _)| !removed.contains(k.as_str()));
        }

        let Some(format_text) = kv_get(&values, KEY_FORMAT) else {
            return ManifestRead::Rejected(vec!["清单没有 update-format 行（不是 rusera 更新清单？）".to_string()]);
        };
        let Ok(format) = format_text.parse::<i32>() else {
            return ManifestRead::Rejected(vec![format!("{KEY_FORMAT} 不是整数：{format_text}")]);
        };
        if format > Self::FORMAT_SUPPORTED {
            return ManifestRead::Rejected(vec![format!(
                "清单格式 {format}，本客户端只支持到 {}：请先更新应用",
                Self::FORMAT_SUPPORTED
            )]);
        }
        if format < 1 {
            return ManifestRead::Rejected(vec![format!("{KEY_FORMAT} 必须为正整数：{format_text}")]);
        }

        for (key, _) in &values {
            if !KNOWN_KEYS.contains(&key.as_str()) && !key.starts_with(KEY_MODPATCH_PREFIX) {
                warnings.push(format!("忽略不认识的键：{key}"));
            }
        }

        let apk = read_apk(&values, &mut problems);
        let assets = read_assets(&values, &mut problems);
        if !problems.is_empty() {
            return ManifestRead::Rejected(problems);
        }

        let mod_patches = read_mod_patches(&values, &mut warnings);
        if apk.is_none() && assets.is_none() && mod_patches.is_empty() {
            return ManifestRead::Rejected(vec!["清单没有任何更新通道，疑似截断".to_string()]);
        }

        let apk_patch = read_apk_patch(&values, apk.as_ref(), &mut warnings);
        let assets_full = read_optional_artifact(
            &values,
            KEY_ASSETS_FULL_FILE,
            KEY_ASSETS_FULL_SIZE,
            KEY_ASSETS_FULL_SHA,
            &mut warnings,
        );
        let assets_delta = read_optional_artifact(
            &values,
            KEY_ASSETS_DELTA_FILE,
            KEY_ASSETS_DELTA_SIZE,
            KEY_ASSETS_DELTA_SHA,
            &mut warnings,
        );
        let values_map: HashMap<String, String> = values.iter().cloned().collect();
        let block_delta_read = BlockDeltaManifest::parse(&values_map);
        if let Some(problem) = block_delta_read.problem.as_deref() {
            warnings.push(format!("{problem}：块级差量不启用，回落文件级差量或全量"));
        }
        let assets_base_version = read_base_version(&values, &mut warnings);
        let min_supported_version = read_min_supported_version(&values, &mut warnings);

        let mut clean_mirrors: Vec<String> = Vec::new();
        for (index, raw) in mirrors.iter().enumerate() {
            match UpdatePolicy::normalize_mirror(Some(raw)) {
                None => warnings.push(format!("第 {} 条 mirror 不合法，已丢弃：{raw}", index + 1)),
                Some(normalized) if !clean_mirrors.contains(&normalized) => clean_mirrors.push(normalized),
                _ => {}
            }
        }
        if clean_mirrors.len() > UpdatePolicy::MAX_MIRRORS {
            warnings.push(format!(
                "mirror 超过 {} 条，只取前 {} 条",
                UpdatePolicy::MAX_MIRRORS,
                UpdatePolicy::MAX_MIRRORS
            ));
        }

        let note = match kv_get(&values, KEY_NOTE) {
            Some(n) if crate::text_units(n) > Self::MAX_NOTE_CHARS => {
                let truncated: String = n.chars().take(Self::MAX_NOTE_CHARS).collect();
                format!("{truncated}…")
            }
            Some(n) => n.to_string(),
            None => String::new(),
        };

        let cert_sha = match kv_get(&values, KEY_APK_CERT) {
            None => String::new(),
            Some(raw) => match UpdatePolicy::normalize_sha(Some(raw)) {
                Some(sha) => sha,
                None => {
                    warnings.push(format!("{KEY_APK_CERT} 形状不对，按未声明处理：{raw}"));
                    String::new()
                }
            },
        };

        let rollout_percentage = read_rollout_percentage(&values, &mut warnings);

        ManifestRead::Ready(UpdateInfo {
            format,
            generated: kv_get(&values, KEY_GENERATED).unwrap_or("").to_string(),
            note,
            apk,
            assets,
            mirrors: clean_mirrors.into_iter().take(UpdatePolicy::MAX_MIRRORS).collect(),
            warnings,
            assets_full,
            assets_delta,
            assets_base_version,
            apk_cert_sha256: cert_sha,
            apk_patch,
            rollout_percentage,
            manifest_signature: kv_get(&values, KEY_MANIFEST_SIGNATURE).unwrap_or("").to_string(),
            sig_alg: kv_get(&values, KEY_SIG_ALG).unwrap_or("").to_string(),
            sig_key_id: kv_get(&values, KEY_SIG_KEY_ID).unwrap_or("").to_string(),
            min_supported_version,
            assets_block_delta: block_delta_read.artifact,
            mod_patches,
        })
    }
}

// ── 键名常量（锚 UpdateManifest.kt:289-322）──────────────────────────────

const KEY_FORMAT: &str = "update-format";
const KEY_GENERATED: &str = "generated";
const KEY_NOTE: &str = "note";
const KEY_MIRROR: &str = "mirror";
const KEY_APK_CODE: &str = "apk-version-code";
const KEY_APK_NAME: &str = "apk-version-name";
const KEY_APK_FILE: &str = "apk-file";
const KEY_APK_SIZE: &str = "apk-size";
const KEY_APK_SHA: &str = "apk-sha256";
const KEY_APK_CERT: &str = "apk-cert-sha256";
const KEY_APK_PATCH_FILE: &str = "apk-patch-file";
const KEY_APK_PATCH_SIZE: &str = "apk-patch-size";
const KEY_APK_PATCH_SHA: &str = "apk-patch-sha256";
const KEY_APK_PATCH_MIN_CODE: &str = "apk-patch-min-version-code";
const KEY_ASSETS_VERSION: &str = "assets-version";
const KEY_ASSETS_FILE: &str = "assets-file";
const KEY_ASSETS_SIZE: &str = "assets-size";
const KEY_ASSETS_SHA: &str = "assets-sha256";
const KEY_ASSETS_FULL_FILE: &str = "assets-full-file";
const KEY_ASSETS_FULL_SIZE: &str = "assets-full-size";
const KEY_ASSETS_FULL_SHA: &str = "assets-full-sha256";
const KEY_ASSETS_DELTA_FILE: &str = "assets-delta-file";
const KEY_ASSETS_DELTA_SIZE: &str = "assets-delta-size";
const KEY_ASSETS_DELTA_SHA: &str = "assets-delta-sha256";
const KEY_ASSETS_BASE_VERSION: &str = "assets-base-version";
const KEY_ROLLOUT_PERCENTAGE: &str = "rollout-percentage";
const KEY_MANIFEST_SIGNATURE: &str = "manifest-signature";
const KEY_SIG_ALG: &str = "sig-alg";
const KEY_SIG_KEY_ID: &str = "sig-key-id";
const KEY_MIN_SUPPORTED_VERSION: &str = "min-supported-version";
const KEY_MODPATCH_PREFIX: &str = "modpatch-";
const MODPATCH_KEY_SUFFIXES: [&str; 4] = ["-version", "-file", "-size", "-sha256"];

fn kv_get<'a>(values: &'a [(String, String)], key: &str) -> Option<&'a str> {
    values.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
}

fn kv_contains(values: &[(String, String)], key: &str) -> bool {
    values.iter().any(|(k, _)| k == key)
}

/// `apk-*` 组：全缺席 → None；齐了逐字段验形状。锚 `UpdateManifest.kt:581-601`。
fn read_apk(values: &[(String, String)], problems: &mut Vec<String>) -> Option<ApkChannel> {
    let keys = [KEY_APK_FILE, KEY_APK_SIZE, KEY_APK_SHA, KEY_APK_CODE, KEY_APK_NAME];
    let present: Vec<&&str> = keys.iter().filter(|k| kv_contains(values, k)).collect();
    if present.is_empty() {
        return None;
    }
    if present.len() != keys.len() {
        let missing: Vec<&str> = keys.iter().filter(|k| !kv_contains(values, k)).copied().collect();
        problems.push(format!("apk 通道声明不完整，缺：{}", missing.join(" ")));
        return None;
    }
    let code_raw = kv_get(values, KEY_APK_CODE).unwrap_or("");
    let code = code_raw.parse::<i64>().ok().filter(|v| *v > 0);
    let Some(code) = code else {
        problems.push(format!("{KEY_APK_CODE} 必须是正整数：{code_raw}"));
        return None;
    };
    let name = kv_get(values, KEY_APK_NAME).unwrap_or("");
    if name.is_empty() {
        problems.push(format!("{KEY_APK_NAME} 是空串"));
        return None;
    }
    let artifact = read_artifact(values, KEY_APK_FILE, KEY_APK_SIZE, KEY_APK_SHA, problems)?;
    Some(ApkChannel {
        version_code: code,
        version_name: name.to_string(),
        artifact,
    })
}

/// `assets-*` 组：版本号从 1 起。锚 `UpdateManifest.kt:660-676`。
fn read_assets(values: &[(String, String)], problems: &mut Vec<String>) -> Option<AssetsChannel> {
    let keys = [KEY_ASSETS_FILE, KEY_ASSETS_SIZE, KEY_ASSETS_SHA, KEY_ASSETS_VERSION];
    let present: Vec<&&str> = keys.iter().filter(|k| kv_contains(values, k)).collect();
    if present.is_empty() {
        return None;
    }
    if present.len() != keys.len() {
        let missing: Vec<&str> = keys.iter().filter(|k| !kv_contains(values, k)).copied().collect();
        problems.push(format!("assets 通道声明不完整，缺：{}", missing.join(" ")));
        return None;
    }
    let version_raw = kv_get(values, KEY_ASSETS_VERSION).unwrap_or("");
    let version = version_raw.parse::<i64>().ok().filter(|v| *v >= 1);
    let Some(version) = version else {
        problems.push(format!("{KEY_ASSETS_VERSION} 必须是 ≥1 的整数：{version_raw}"));
        return None;
    };
    let artifact = read_artifact(values, KEY_ASSETS_FILE, KEY_ASSETS_SIZE, KEY_ASSETS_SHA, problems)?;
    Some(AssetsChannel {
        version,
        artifact,
    })
}

/// 三条一起读：文件名形状、字节数区间、摘要 64 位十六进制。锚 `UpdateManifest.kt:679-702`。
fn read_artifact(
    values: &[(String, String)],
    key_file: &str,
    key_size: &str,
    key_sha: &str,
    problems: &mut Vec<String>,
) -> Option<Artifact> {
    let file_name = kv_get(values, key_file).unwrap_or("");
    if !UpdatePolicy::is_artifact_file_name(file_name) {
        problems.push(format!(
            "{key_file} 不是合法文件名（只许 A-Za-z0-9._+-，不许带路径）：{file_name}"
        ));
        return None;
    }
    let size_raw = kv_get(values, key_size).unwrap_or("");
    let size = size_raw.parse::<i64>().ok().filter(|v| *v > 0 && *v <= UpdateManifest::MAX_ARTIFACT_BYTES);
    let Some(size) = size else {
        problems.push(format!(
            "{key_size} 不在 1 … {} 区间：{size_raw}",
            UpdateManifest::MAX_ARTIFACT_BYTES
        ));
        return None;
    };
    let sha_raw = kv_get(values, key_sha);
    let Some(sha) = UpdatePolicy::normalize_sha(sha_raw) else {
        problems.push(format!("{key_sha} 不是 64 位十六进制：{}", sha_raw.unwrap_or("")));
        return None;
    };
    Some(Artifact::new(file_name, size, sha))
}

/// 可选三件套组：整组缺席 → None；缺半组/形状不对 → warning + None。锚 `UpdateManifest.kt:717-740`。
fn read_optional_artifact(
    values: &[(String, String)],
    key_file: &str,
    key_size: &str,
    key_sha: &str,
    warnings: &mut Vec<String>,
) -> Option<Artifact> {
    let keys = [key_file, key_size, key_sha];
    let present: Vec<&&str> = keys.iter().filter(|k| kv_contains(values, k)).collect();
    if present.is_empty() {
        return None;
    }
    let group = key_file.strip_suffix("-file").unwrap_or(key_file);
    if present.len() != keys.len() {
        let missing: Vec<&str> = keys.iter().filter(|k| !kv_contains(values, k)).copied().collect();
        warnings.push(format!(
            "可选组 {group} 声明不完整，缺：{}：整组忽略，回落全量",
            missing.join(" ")
        ));
        return None;
    }
    let mut problems = Vec::new();
    let artifact = read_artifact(values, key_file, key_size, key_sha, &mut problems);
    if artifact.is_none() {
        warnings.push(format!(
            "{}：可选组 {group} 整组忽略，回落全量",
            problems.join("；")
        ));
    }
    artifact
}

/// `assets-base-version`：无键/非法 → -1 并告警。锚 `UpdateManifest.kt:748-756`。
fn read_base_version(values: &[(String, String)], warnings: &mut Vec<String>) -> i64 {
    let Some(raw) = kv_get(values, KEY_ASSETS_BASE_VERSION) else {
        return UpdateManifest::NO_ASSETS_BASE_VERSION;
    };
    match raw.parse::<i64>() {
        Ok(v) if v >= 1 => v,
        _ => {
            warnings.push(format!(
                "{KEY_ASSETS_BASE_VERSION} 不是 ≥1 的整数：{raw}：按无基线处理，差量不启用"
            ));
            UpdateManifest::NO_ASSETS_BASE_VERSION
        }
    }
}

/// `rollout-percentage`：无键 → 100（不告警）；坏值 → warning + 100。锚 `UpdateManifest.kt:768-776`。
fn read_rollout_percentage(values: &[(String, String)], warnings: &mut Vec<String>) -> i32 {
    let Some(raw) = kv_get(values, KEY_ROLLOUT_PERCENTAGE) else {
        return UpdatePolicy::FULL_ROLLOUT_PERCENTAGE;
    };
    match raw.parse::<i32>() {
        Ok(v) if (0..=UpdatePolicy::FULL_ROLLOUT_PERCENTAGE).contains(&v) => v,
        _ => {
            warnings.push(format!(
                "{KEY_ROLLOUT_PERCENTAGE} 不是 0..100 的整数：{raw}：按 100 全量处理"
            ));
            UpdatePolicy::FULL_ROLLOUT_PERCENTAGE
        }
    }
}

/// `min-supported-version`：无键/非法 → -1 并告警。锚 `UpdateManifest.kt:786-797`。
fn read_min_supported_version(values: &[(String, String)], warnings: &mut Vec<String>) -> i64 {
    let Some(raw) = kv_get(values, KEY_MIN_SUPPORTED_VERSION) else {
        return UpdateManifest::NO_MIN_SUPPORTED_VERSION;
    };
    match raw.parse::<i64>() {
        Ok(v) if v >= 1 => v,
        _ => {
            warnings.push(format!("{KEY_MIN_SUPPORTED_VERSION} 不是 ≥1 的整数：{raw}：按无强制档处理"));
            UpdateManifest::NO_MIN_SUPPORTED_VERSION
        }
    }
}

/// `apk-patch-*` 组：任何不对只 warning + None。锚 `UpdateManifest.kt:612-657`。
fn read_apk_patch(
    values: &[(String, String)],
    apk: Option<&ApkChannel>,
    warnings: &mut Vec<String>,
) -> Option<ApkPatch> {
    let keys = [
        KEY_APK_PATCH_FILE,
        KEY_APK_PATCH_SIZE,
        KEY_APK_PATCH_SHA,
        KEY_APK_PATCH_MIN_CODE,
    ];
    let present: Vec<&&str> = keys.iter().filter(|k| kv_contains(values, k)).collect();
    let missing: Vec<&str> = keys.iter().filter(|k| !kv_contains(values, k)).copied().collect();
    let min_code_raw = kv_get(values, KEY_APK_PATCH_MIN_CODE);
    let min_code = min_code_raw.and_then(|r| r.parse::<i64>().ok());
    let mut problems = Vec::new();
    let artifact = if present.len() == keys.len() && apk.is_some() {
        read_artifact(
            values,
            KEY_APK_PATCH_FILE,
            KEY_APK_PATCH_SIZE,
            KEY_APK_PATCH_SHA,
            &mut problems,
        )
    } else {
        None
    };

    if present.is_empty() {
        return None;
    }
    if apk.is_none() {
        warnings.push("apk-patch 组出现了却没有 apk 组（补丁是整包的替代件）：该组忽略".to_string());
        return None;
    }
    if !missing.is_empty() {
        warnings.push(format!(
            "可选组 apk-patch 声明不完整，缺：{}：整组忽略，回落整包",
            missing.join(" ")
        ));
        return None;
    }
    let min_code = min_code.filter(|v| *v >= 1);
    let Some(min_code) = min_code else {
        warnings.push(format!(
            "{KEY_APK_PATCH_MIN_CODE} 不是 ≥1 的整数：{}：整组忽略，回落整包",
            min_code_raw.unwrap_or("")
        ));
        return None;
    };
    let Some(artifact) = artifact else {
        warnings.push(format!(
            "{}：可选组 apk-patch 整组忽略，回落整包",
            problems.join("；")
        ));
        return None;
    };
    Some(ApkPatch {
        artifact,
        min_version_code: min_code,
    })
}

/// 官方 mod 修复补丁组（`modpatch-<pkg>-*`）。锚 `UpdateManifest.kt:507-530`。
fn read_mod_patches(values: &[(String, String)], warnings: &mut Vec<String>) -> Vec<ModPatchChannel> {
    let mut packages: Vec<String> = Vec::new();
    for (key, _) in values {
        if !key.starts_with(KEY_MODPATCH_PREFIX) {
            continue;
        }
        match classify_mod_patch_key(key) {
            Some(problem) => warnings.push(problem),
            None => {
                let pkg = mod_patch_key_package(key);
                if !packages.contains(&pkg) {
                    packages.push(pkg);
                }
            }
        }
    }
    if packages.is_empty() {
        return Vec::new();
    }
    let mut channels = Vec::new();
    for pkg in packages {
        let (channel, problem) = mod_patch_channel_of(&pkg, values);
        if let Some(problem) = problem {
            warnings.push(problem);
        } else if let Some(channel) = channel {
            channels.push(channel);
        }
    }
    channels
}

/// modpatch 键归类：None = 合法；Some = 告警原话。锚 `UpdateManifest.kt:537-543`。
fn classify_mod_patch_key(key: &str) -> Option<String> {
    let rest = key.strip_prefix(KEY_MODPATCH_PREFIX).unwrap_or(key);
    let suffix = MODPATCH_KEY_SUFFIXES.iter().find(|s| rest.ends_with(*s));
    let Some(suffix) = suffix else {
        return Some(format!(
            "忽略不认识的键：{key}（modpatch 组只认 {} 后缀）",
            MODPATCH_KEY_SUFFIXES.join("/")
        ));
    };
    let pkg = rest.strip_suffix(suffix).unwrap_or(rest);
    if package_id_valid(pkg) {
        None
    } else {
        Some(format!("{key} 的包名形状不对：{pkg}：该包整组忽略"))
    }
}

/// modpatch 键 → pkg（形状已验，纯剥段）。锚 `UpdateManifest.kt:546-550`。
fn mod_patch_key_package(key: &str) -> String {
    let rest = key.strip_prefix(KEY_MODPATCH_PREFIX).unwrap_or(key);
    let suffix = MODPATCH_KEY_SUFFIXES.iter().find(|s| rest.ends_with(*s));
    match suffix {
        Some(s) => rest.strip_suffix(s).unwrap_or(rest).to_string(),
        None => rest.to_string(),
    }
}

/// 逐包成败：返回 (channel, problem)。锚 `UpdateManifest.kt:556-578`。
fn mod_patch_channel_of(
    pkg: &str,
    values: &[(String, String)],
) -> (Option<ModPatchChannel>, Option<String>) {
    let group = format!("{KEY_MODPATCH_PREFIX}{pkg}");
    let missing: Vec<&str> = MODPATCH_KEY_SUFFIXES
        .iter()
        .filter(|s| !kv_contains(values, &format!("{group}{s}")))
        .copied()
        .collect();
    let version_raw = kv_get(values, &format!("{group}-version"));
    let version = version_raw.and_then(|r| r.parse::<i64>().ok()).filter(|v| *v >= 1);
    let mut sub_problems = Vec::new();
    let artifact = if missing.is_empty() && version.is_some() {
        read_artifact(
            values,
            &format!("{group}-file"),
            &format!("{group}-size"),
            &format!("{group}-sha256"),
            &mut sub_problems,
        )
    } else {
        None
    };
    let problem = if !missing.is_empty() {
        Some(format!(
            "可选组 {group} 声明不完整，缺：{}：该包整组忽略",
            missing.join(" ")
        ))
    } else if version.is_none() {
        Some(format!(
            "{group}-version 不是 ≥1 的整数：{}：该包整组忽略",
            version_raw.unwrap_or("")
        ))
    } else if artifact.is_none() {
        Some(format!("{}：可选组 {group} 整组忽略", sub_problems.join("；")))
    } else {
        None
    };
    match (problem, version, artifact) {
        (None, Some(version), Some(artifact)) => (
            Some(ModPatchChannel {
                package_id: pkg.to_string(),
                version,
                artifact,
            }),
            None,
        ),
        (None, _, _) => (
            None,
            Some(format!("可选组 {group} 内部校验不一致：整组忽略")),
        ),
        (problem, _, _) => (None, problem),
    }
}

/// pkg 形状：首字符字母数字，其余加 `._-`。锚 `UpdateManifest.kt:329`。
fn package_id_valid(pkg: &str) -> bool {
    let mut chars = pkg.chars();
    match chars.next() {
        Some(c) if c.is_ascii_alphanumeric() => {}
        _ => return false,
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '_' || c == '-')
}

/// 已知键集合。锚 `UpdateManifest.kt:799-835`。
const KNOWN_KEYS: &[&str] = &[
    KEY_FORMAT,
    KEY_GENERATED,
    KEY_NOTE,
    KEY_APK_CODE,
    KEY_APK_NAME,
    KEY_APK_FILE,
    KEY_APK_SIZE,
    KEY_APK_SHA,
    KEY_ASSETS_VERSION,
    KEY_ASSETS_FILE,
    KEY_ASSETS_SIZE,
    KEY_ASSETS_SHA,
    KEY_APK_CERT,
    KEY_APK_PATCH_FILE,
    KEY_APK_PATCH_SIZE,
    KEY_APK_PATCH_SHA,
    KEY_APK_PATCH_MIN_CODE,
    KEY_ASSETS_FULL_FILE,
    KEY_ASSETS_FULL_SIZE,
    KEY_ASSETS_FULL_SHA,
    KEY_ASSETS_DELTA_FILE,
    KEY_ASSETS_DELTA_SIZE,
    KEY_ASSETS_DELTA_SHA,
    KEY_ASSETS_BASE_VERSION,
    crate::block_delta::KEY_FILE,
    crate::block_delta::KEY_SIZE,
    crate::block_delta::KEY_SHA,
    KEY_ROLLOUT_PERCENTAGE,
    KEY_MANIFEST_SIGNATURE,
    KEY_SIG_ALG,
    KEY_SIG_KEY_ID,
    KEY_MIN_SUPPORTED_VERSION,
];

/// 必填键：重复 ⇒ 整份拒收。锚 `UpdateManifest.kt:843-854`。
const REQUIRED_KEYS: &[&str] = &[
    KEY_FORMAT,
    KEY_APK_CODE,
    KEY_APK_NAME,
    KEY_APK_FILE,
    KEY_APK_SIZE,
    KEY_APK_SHA,
    KEY_ASSETS_VERSION,
    KEY_ASSETS_FILE,
    KEY_ASSETS_SIZE,
    KEY_ASSETS_SHA,
];

/// 可选组键 → 组名。锚 `UpdateManifest.kt:864-885`。
const OPTIONAL_KEY_GROUP: &[(&str, &str)] = &[
    (KEY_ASSETS_FULL_FILE, "assets-full"),
    (KEY_ASSETS_FULL_SIZE, "assets-full"),
    (KEY_ASSETS_FULL_SHA, "assets-full"),
    (KEY_ASSETS_DELTA_FILE, "assets-delta"),
    (KEY_ASSETS_DELTA_SIZE, "assets-delta"),
    (KEY_ASSETS_DELTA_SHA, "assets-delta"),
    (crate::block_delta::KEY_FILE, "assets-blockdelta"),
    (crate::block_delta::KEY_SIZE, "assets-blockdelta"),
    (crate::block_delta::KEY_SHA, "assets-blockdelta"),
    (KEY_ASSETS_BASE_VERSION, "assets-base-version"),
    (KEY_ROLLOUT_PERCENTAGE, "rollout-percentage"),
    (KEY_MIN_SUPPORTED_VERSION, "min-supported-version"),
    (KEY_APK_CERT, "apk-cert-sha256"),
    (KEY_APK_PATCH_FILE, "apk-patch"),
    (KEY_APK_PATCH_SIZE, "apk-patch"),
    (KEY_APK_PATCH_SHA, "apk-patch"),
    (KEY_APK_PATCH_MIN_CODE, "apk-patch"),
    (KEY_MANIFEST_SIGNATURE, "签名声明"),
    (KEY_SIG_ALG, "签名声明"),
    (KEY_SIG_KEY_ID, "签名声明"),
];

#[cfg(test)]
mod tests {
    use super::*;

    fn sha() -> String {
        "a".repeat(64)
    }

    fn minimal_manifest() -> String {
        format!(
            "update-format 1\n\
             apk-version-code 6\napk-version-name 0.2.4\n\
             apk-file a.apk\napk-size 100\napk-sha256 {sha}\n\
             assets-version 6\nassets-file a.zip\nassets-size 200\nassets-sha256 {sha}\n\
             mirror https://m.example/ \n",
            sha = sha()
        )
    }

    #[test]
    fn parses_minimal_manifest() {
        let read = UpdateManifest::parse(&minimal_manifest());
        let ManifestRead::Ready(info) = read else {
            panic!("expected Ready, got {read:?}");
        };
        assert_eq!(info.format, 1);
        assert_eq!(info.apk.as_ref().unwrap().version_code, 6);
        assert_eq!(info.assets.as_ref().unwrap().version, 6);
        assert_eq!(info.mirrors, vec!["https://m.example/".to_string()]);
        assert!(info.warnings.is_empty(), "合法清单不应有 warning: {:?}", info.warnings);
    }

    #[test]
    fn empty_manifest_rejected() {
        assert!(matches!(
            UpdateManifest::parse("note only\n"),
            ManifestRead::Rejected(_)
        ));
    }

    #[test]
    fn bad_optional_group_warns_but_keeps_manifest() {
        let mut text = minimal_manifest();
        text.push_str("assets-full-file f.zip\nassets-full-size notanint\n");
        let read = UpdateManifest::parse(&text);
        let ManifestRead::Ready(info) = read else {
            panic!("可选组坏不应拒单: {read:?}");
        };
        assert!(info.assets_full.is_none());
        assert!(info.warnings.iter().any(|w| w.contains("assets-full")));
    }

    #[test]
    fn duplicate_required_key_rejected() {
        let mut text = minimal_manifest();
        text.push_str("apk-version-code 7\n");
        assert!(matches!(
            UpdateManifest::parse(&text),
            ManifestRead::Rejected(_)
        ));
    }
}

#[cfg(test)]
mod host_builtins_fix_tests {
    use super::*;

    fn minimal() -> String {
        let sha = "a".repeat(64);
        format!(
            "update-format 1\napk-version-code 6\napk-version-name 0.2.4\napk-file a.apk\napk-size 100\napk-sha256 {sha}\nassets-version 6\nassets-file a.zip\nassets-size 200\nassets-sha256 {sha}\nmirror https://m.example/\n"
        )
    }

    #[test]
    fn oversized_manifest_is_rejected_before_parsing() {
        let big = "x".repeat(UpdateManifest::MAX_MANIFEST_BYTES as usize + 1);
        match UpdateManifest::parse(&big) {
            ManifestRead::Rejected(problems) => {
                assert!(problems.iter().any(|p| p.contains("超长")), "{problems:?}")
            }
            other => panic!("expected Rejected, got {other:?}"),
        }
    }

    #[test]
    fn duplicate_optional_groups_warn_in_stable_first_seen_order() {
        let mut text = minimal();
        // 先出现 assets-delta 组，再出现 assets-full 组：warning 顺序 = 首次出现序。
        text.push_str("assets-delta-file d.zip\nassets-delta-file e.zip\n");
        text.push_str("assets-full-file f.zip\nassets-full-file g.zip\n");
        let read = UpdateManifest::parse(&text);
        let ManifestRead::Ready(info) = read else {
            panic!("expected Ready, got {read:?}");
        };
        let groups: Vec<&str> = info
            .warnings
            .iter()
            .filter_map(|w| w.strip_prefix("可选组 ").and_then(|r| r.split(' ').next()))
            .collect();
        assert_eq!(groups, vec!["assets-delta", "assets-full"], "{:?}", info.warnings);
        assert!(info.assets_delta.is_none());
        assert!(info.assets_full.is_none());
    }
}
