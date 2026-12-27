//! 更新通道纯判定层：镜像候选顺序、地址/文件名合法性、版本比较、冷却、空间闸、差量选件、
//! 灰度、镜像健康度。
//!
//! 语义锚：`core-vm/src/jvmMain/kotlin/com/rusera/port/core/update/UpdatePolicy.kt`。
//! 本模块不碰网络/文件系统/Android API（铁律 4）；HTTP、下载、解包归 app 壳。

use std::collections::HashMap;

use crate::model::{ApkPatch, Artifact, DataArtifactKind, MirrorHealth, UpdateInfo};
use crate::signature::Verdict;

/// 更新策略纯函数集合（对应 Kotlin `object UpdatePolicy`）。
pub struct UpdatePolicy;

impl UpdatePolicy {
    /// 两次自动检查最小间隔（毫秒）：12 小时。锚 `UpdatePolicy.kt:33`。
    pub const CHECK_INTERVAL_MILLIS: i64 = 12 * 60 * 60 * 1000;
    /// 半截下载 `.part` 可信年龄上限：7 天。锚 `UpdatePolicy.kt:43`。
    pub const PART_MAX_AGE_MILLIS: i64 = 7 * 24 * 60 * 60 * 1000;
    /// 下载重试等待档位（毫秒），下标即 attempt。锚 `UpdatePolicy.kt:51`。
    pub const RETRY_BACKOFF_MILLIS: &'static [i64] = &[1_000, 2_000, 5_000, 15_000, 30_000];
    /// 同时参与回退的镜像上限。锚 `UpdatePolicy.kt:54`。
    pub const MAX_MIRRORS: usize = 8;
    /// 灰度分桶数。锚 `UpdatePolicy.kt:57`。
    pub const ROLLOUT_BUCKETS: i32 = 100;
    /// 清单缺席 rollout-percentage 时的读数：100 = 全量。锚 `UpdatePolicy.kt:60`。
    pub const FULL_ROLLOUT_PERCENTAGE: i32 = 100;
    /// 连续失败达到该数的内置源判近期失联。锚 `UpdatePolicy.kt:63`。
    pub const MIRROR_DEMOTE_FAILURES: i32 = 3;
    /// 最后一次成功距今超过该时长也算失联（7 天）。锚 `UpdatePolicy.kt:66`。
    pub const MIRROR_STALE_AFTER_MILLIS: i64 = 7 * 24 * 60 * 60 * 1000;
    /// 单条镜像地址长度上限。锚 `UpdatePolicy.kt:69`。
    pub const MAX_MIRROR_CHARS: usize = 512;
    /// 下载后给系统留的余量（字节）：512 MiB。锚 `UpdatePolicy.kt:72`。
    pub const MIN_FREE_HEADROOM_BYTES: i64 = 512 * 1024 * 1024;
    /// 盘上从没写过数据版本时的读数。锚 `UpdatePolicy.kt:75`。
    pub const NO_ASSETS_INSTALLED: i64 = 0;
    /// 数据版本标记可信读数上界：1_000_000。锚 `UpdatePolicy.kt:257`。
    pub const DATA_VERSION_MARKER_MAX: i64 = 1_000_000;
    /// 从本机哪个 versionCode 起只接受签名清单。锚 `UpdatePolicy.kt:605`。
    pub const SIGNED_MANIFEST_REQUIRED_FROM_APK_CODE: i64 = 18;

    /// https 基址归一；不合法返回 None。锚 `UpdatePolicy.kt:105-130`。
    pub fn normalize_mirror(url: Option<&str>) -> Option<String> {
        let url = url?;
        let trimmed = url.trim();
        if trimmed.is_empty() || crate::text_units(trimmed) > Self::MAX_MIRROR_CHARS {
            return None;
        }
        if trimmed
            .chars()
            .any(|c| c.is_whitespace() || (c as u32) < 0x21 || (c as u32) == 0x7F)
        {
            return None;
        }
        if !trimmed.starts_with("https://") {
            return None;
        }
        if trimmed.contains('\\') {
            return None;
        }
        let without_scheme = &trimmed["https://".len()..];
        if without_scheme.is_empty() || without_scheme.starts_with('/') {
            return None;
        }
        if without_scheme.contains('?') || without_scheme.contains('#') || without_scheme.contains('@') {
            return None;
        }
        let authority = without_scheme.split('/').next().unwrap_or("");
        if authority.is_empty() {
            return None;
        }
        let host_raw = authority.split(':').next().unwrap_or("");
        let port = if authority.contains(':') {
            Some(&authority[host_raw.len() + 1..])
        } else {
            None
        };
        if let Some(p) = port {
            if p.is_empty() || !p.chars().all(|c| c.is_ascii_digit()) {
                return None;
            }
        }
        let host = host_raw.to_lowercase().trim_end_matches('.').to_string();
        if host.is_empty() || !host.contains('.') {
            return None;
        }
        if !host
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '.' || c == '-')
        {
            return None;
        }
        let normalized_host = match port {
            Some(p) => format!("{host}:{p}"),
            None => host,
        };
        let rest = &without_scheme[authority.len()..];
        let mut normalized = format!("https://{normalized_host}{rest}");
        if !normalized.ends_with('/') {
            normalized.push('/');
        }
        Some(normalized)
    }

    /// 镜像候选序：内置表最前，其次持久化表，最后清单声明表；逐个归一并去重，截断到上限。
    /// 锚 `UpdatePolicy.kt:138-151`。
    pub fn mirror_order(
        built_in: &[String],
        persisted: &[String],
        declared: &[String],
    ) -> Vec<String> {
        let mut ordered: Vec<String> = Vec::new();
        for group in [built_in, persisted, declared] {
            for raw in group {
                if let Some(n) = Self::normalize_mirror(Some(raw)) {
                    if !ordered.contains(&n) {
                        ordered.push(n);
                    }
                }
            }
        }
        ordered.truncate(Self::MAX_MIRRORS);
        ordered
    }

    /// 把（已归一的）基址与清单文件名拼成下载地址。锚 `UpdatePolicy.kt:154-155`。
    pub fn download_url(mirror_base: &str, file_name: &str) -> String {
        Self::normalize_mirror(Some(mirror_base)).unwrap_or_default() + file_name
    }

    /// 下载文件名合法性：只许 `A-Za-z0-9._+-`，不许 `..`。锚 `UpdatePolicy.kt:164-169`。
    pub fn is_artifact_file_name(name: &str) -> bool {
        if name.is_empty() || crate::text_units(name) > 200 {
            return false;
        }
        if name.contains("..") || name == "." || name.starts_with('-') {
            return false;
        }
        name.chars().all(|c| {
            c.is_ascii_uppercase() || c.is_ascii_lowercase() || c.is_ascii_digit()
                || c == '.' || c == '_' || c == '+' || c == '-'
        })
    }

    /// 摘要归一：64 位十六进制，大小写都收，返回小写；形状不对返回 None。
    /// 锚 `UpdatePolicy.kt:172-176`。
    pub fn normalize_sha(sha: Option<&str>) -> Option<String> {
        let trimmed = sha?.trim().to_lowercase();
        if trimmed.len() != 64 {
            return None;
        }
        if trimmed.chars().all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c)) {
            Some(trimmed)
        } else {
            None
        }
    }

    /// 数据是否需要更新：暂存版本严格大于盘上版本。锚 `UpdatePolicy.kt:185-186`。
    pub fn data_update_needed(staged_version: i64, installed_version: i64) -> bool {
        staged_version > installed_version
    }

    /// 随包解包是否进入让位档：盘上数据版本高于 APK 随包版本。锚 `UpdatePolicy.kt:213-214`。
    pub fn unpack_suppressed_by_newer_disk_data(disk_data_version: i64, bundled_version_code: i64) -> bool {
        disk_data_version > bundled_version_code
    }

    /// 随包/更新解包逐文件判据表。锚 `UpdatePolicy.kt:236-245`。
    pub fn bundled_asset_needs_copy(
        force_replace: bool,
        defers_to_disk: bool,
        target_present: bool,
        shape_stale: bool,
    ) -> bool {
        match (force_replace, defers_to_disk) {
            (true, _) => true,
            (false, true) => !target_present,
            (false, false) => !target_present || shape_stale,
        }
    }

    /// 数据版本标记坏值对称化：解析失败/负值/超界一律归 0。锚 `UpdatePolicy.kt:269-272`。
    pub fn sanitize_data_version_marker(raw: &str) -> i64 {
        let parsed = raw.trim().parse::<i64>().unwrap_or(0);
        if (1..=Self::DATA_VERSION_MARKER_MAX).contains(&parsed) {
            parsed
        } else {
            0
        }
    }

    /// 盘上数据版本有效读数：marker 与文件级摘要取大，各过同一道坏值界。
    /// 锚 `UpdatePolicy.kt:291-295`。
    pub fn effective_disk_data_version(marker_version: i64, digest_version: i64) -> i64 {
        let marker = if (1..=Self::DATA_VERSION_MARKER_MAX).contains(&marker_version) {
            marker_version
        } else {
            0
        };
        let digest = if (1..=Self::DATA_VERSION_MARKER_MAX).contains(&digest_version) {
            digest_version
        } else {
            0
        };
        marker.max(digest)
    }

    /// 整包是否需要更新：清单版本严格大于本地版本。锚 `UpdatePolicy.kt:298-301`。
    pub fn apk_update_needed(current_version_code: i64, info: &UpdateInfo) -> bool {
        info.apk
            .as_ref()
            .map_or(false, |apk| apk.version_code > current_version_code)
    }

    /// 整包代码补丁能不能用：四条全成立。锚 `UpdatePolicy.kt:320-330`。
    pub fn apk_patch_usable(
        patch: Option<&ApkPatch>,
        current_version_code: i64,
        artifacts_on_disk: bool,
        full_size_bytes: i64,
    ) -> bool {
        let Some(patch) = patch else {
            return false;
        };
        current_version_code > 0
            && current_version_code >= patch.min_version_code
            && artifacts_on_disk
            && full_size_bytes > 0
            && patch.artifact.size_bytes < full_size_bytes
    }

    /// 整包通道最终要下的那件：补丁可用 ⇒ 补丁；否则 ⇒ 整包。锚 `UpdatePolicy.kt:341-352`。
    pub fn apk_artifact_for<'a>(
        info: &'a UpdateInfo,
        current_version_code: i64,
        artifacts_on_disk: bool,
    ) -> Option<&'a Artifact> {
        let apk = info.apk.as_ref()?;
        if Self::apk_patch_usable(
            info.apk_patch.as_ref(),
            current_version_code,
            artifacts_on_disk,
            apk.artifact.size_bytes,
        ) {
            info.apk_patch.as_ref().map(|p| &p.artifact)
        } else {
            Some(&apk.artifact)
        }
    }

    /// 数据包是否需要更新：清单版本严格大于盘上已应用版本。锚 `UpdatePolicy.kt:360-363`。
    pub fn assets_update_needed(installed_version: i64, info: &UpdateInfo) -> bool {
        info.assets
            .as_ref()
            .map_or(false, |assets| Self::data_update_needed(assets.version, installed_version))
    }

    /// 该不该做这次自动检查。锚 `UpdatePolicy.kt:371-379`。
    pub fn is_check_due(last_check_millis: i64, now_millis: i64, interval_millis: i64) -> bool {
        if last_check_millis <= 0 {
            return true;
        }
        let elapsed = now_millis - last_check_millis;
        elapsed < 0 || elapsed >= interval_millis
    }

    /// 空间闸：可用字节同时装得下 needed 并留 headroom 余量。锚 `UpdatePolicy.kt:387-391`。
    pub fn has_enough_space(usable_bytes: i64, needed_bytes: i64, headroom: i64) -> bool {
        usable_bytes > 0 && usable_bytes - needed_bytes >= headroom
    }

    /// 网络类型是否允许自动下载大文件：只有 Wi-Fi 与不计量以太网放行。锚 `UpdatePolicy.kt:399`。
    pub fn auto_download_allowed(is_unmetered: bool) -> bool {
        is_unmetered
    }

    /// 章不一致是否该拦下这次下载。锚 `UpdatePolicy.kt:409-413`。
    pub fn cert_blocks_install(local_cert_sha256: &str, declared_cert_sha256: &str) -> bool {
        let (Some(local), Some(declared)) = (
            Self::normalize_sha(Some(local_cert_sha256)),
            Self::normalize_sha(Some(declared_cert_sha256)),
        ) else {
            return false;
        };
        local != declared
    }

    /// 一句话说明「这次要下多少」：MiB 向上取整，不足 1 MiB 报 KiB。锚 `UpdatePolicy.kt:416-421`。
    pub fn size_label(bytes: i64) -> String {
        if bytes < 0 {
            return "未知大小".to_string();
        }
        let mib = 1024_i64 * 1024;
        if bytes < mib {
            format!("{} KiB", (bytes + 1023) / 1024)
        } else {
            format!("{} MiB", (bytes + mib - 1) / mib)
        }
    }

    /// 差量包能不能用：三件齐全 + 基线版本恰好等于盘上版本 + 盘可信。锚 `UpdatePolicy.kt:451-456`。
    pub fn delta_usable(
        delta: Option<&Artifact>,
        base_version: i64,
        installed_version: i64,
        disk_trusted: bool,
    ) -> bool {
        delta.is_some()
            && base_version >= 1
            && base_version == installed_version
            && disk_trusted
    }

    /// 数据通道实际要下的全量件：新键 assets-full-* 齐全用新键，否则回落 assets-*。
    /// 锚 `UpdatePolicy.kt:465`。
    pub fn full_data_artifact(info: &UpdateInfo) -> Option<&Artifact> {
        info.assets_full
            .as_ref()
            .or_else(|| info.assets.as_ref().map(|a| &a.artifact))
    }

    /// 数据通道最终要下的那件（三参形）：差量可用 ⇒ 差量；否则 ⇒ 全量。锚 `UpdatePolicy.kt:475-484`。
    pub fn data_artifact_for<'a>(
        info: &'a UpdateInfo,
        installed_version: i64,
        disk_trusted: bool,
    ) -> Option<&'a Artifact> {
        if Self::delta_usable(
            info.assets_delta.as_ref(),
            info.assets_base_version,
            installed_version,
            disk_trusted,
        ) {
            info.assets_delta.as_ref()
        } else {
            Self::full_data_artifact(info)
        }
    }

    /// 块级差量能不能用：与 delta_usable 同一条闸。锚 `UpdatePolicy.kt:496-501`。
    pub fn block_delta_usable(
        block_delta: Option<&Artifact>,
        base_version: i64,
        installed_version: i64,
        disk_trusted: bool,
    ) -> bool {
        Self::delta_usable(block_delta, base_version, installed_version, disk_trusted)
    }

    /// 数据通道最终要下的那件（四参形）：优先块级，否则走三参形。锚 `UpdatePolicy.kt:517-527`。
    pub fn data_artifact_for_with_block<'a>(
        info: &'a UpdateInfo,
        block_delta: Option<&'a Artifact>,
        installed_version: i64,
        disk_trusted: bool,
    ) -> Option<&'a Artifact> {
        if Self::block_delta_usable(
            block_delta,
            info.assets_base_version,
            installed_version,
            disk_trusted,
        ) {
            block_delta
        } else {
            Self::data_artifact_for(info, installed_version, disk_trusted)
        }
    }

    /// 这次走的哪一档（给日志与遥测用，不参与决定）。锚 `UpdatePolicy.kt:535-547`。
    pub fn data_artifact_kind(
        info: &UpdateInfo,
        block_delta: Option<&Artifact>,
        installed_version: i64,
        disk_trusted: bool,
    ) -> DataArtifactKind {
        if Self::block_delta_usable(
            block_delta,
            info.assets_base_version,
            installed_version,
            disk_trusted,
        ) {
            DataArtifactKind::BlockDelta
        } else if Self::delta_usable(
            info.assets_delta.as_ref(),
            info.assets_base_version,
            installed_version,
            disk_trusted,
        ) {
            DataArtifactKind::FileDelta
        } else if Self::full_data_artifact(info).is_some() {
            DataArtifactKind::Full
        } else {
            DataArtifactKind::None
        }
    }

    /// 断点续传 Range 起始偏移；任何一点不合法返回 0。锚 `UpdatePolicy.kt:566-577`。
    pub fn resume_offset(
        part_bytes: i64,
        declared_size: i64,
        age_millis: i64,
        max_age_millis: i64,
    ) -> i64 {
        if part_bytes <= 0 || declared_size <= 0 || part_bytes > declared_size || age_millis > max_age_millis {
            return 0;
        }
        part_bytes
    }

    /// 第 attempt 次失败后再等多久；None = 档位走完。锚 `UpdatePolicy.kt:590-591`。
    pub fn retry_backoff_millis(attempt: usize) -> Option<i64> {
        Self::RETRY_BACKOFF_MILLIS.get(attempt).copied()
    }

    /// 清单本体验签策略：signed_required 时 UNSIGNED 也按 INVALID。锚 `UpdatePolicy.kt:624-633`。
    pub fn verify_manifest_policy(manifest_text: &str, signed_required: bool) -> Verdict {
        let verdict = crate::signature::verify(manifest_text);
        if signed_required && verdict == Verdict::Unsigned {
            Verdict::Invalid
        } else {
            verdict
        }
    }

    /// 强制更新判定：本机 versionCode 低于清单 min-supported-version。锚 `UpdatePolicy.kt:646-647`。
    pub fn is_force_update_required(current_version_code: i64, min_supported_version: i64) -> bool {
        current_version_code > 0
            && min_supported_version > 0
            && current_version_code < min_supported_version
    }

    /// 该版本是否已被玩家跳过（只对同一 versionCode 生效）。锚 `UpdatePolicy.kt:660-661`。
    pub fn is_version_suppressed(version_code: i64, skipped_version_code: i64) -> bool {
        skipped_version_code > 0 && skipped_version_code == version_code
    }

    /// 更新面是否被配置禁止。锚 `UpdatePolicy.kt:676`。
    pub fn forbidden_by_config(forbid_update_check: bool) -> bool {
        forbid_update_check
    }

    /// 灰度分桶判定：百分比 percentage 选中 bucket 落在 0..percentage-1 的设备。
    /// 锚 `UpdatePolicy.kt:693-697`。
    pub fn rollout_selected(percentage: i32, bucket: i32) -> bool {
        let effective = if (0..=Self::FULL_ROLLOUT_PERCENTAGE).contains(&percentage) {
            percentage
        } else {
            Self::FULL_ROLLOUT_PERCENTAGE
        };
        let b = if (0..Self::ROLLOUT_BUCKETS).contains(&bucket) {
            bucket
        } else {
            0
        };
        b < effective
    }

    /// 这次更新要不要推给这台设备：强制档优先于灰度。锚 `UpdatePolicy.kt:713-719`。
    pub fn update_selected(
        rollout_percentage: i32,
        bucket: i32,
        current_version_code: i64,
        min_supported_version: i64,
    ) -> bool {
        Self::is_force_update_required(current_version_code, min_supported_version)
            || Self::rollout_selected(rollout_percentage, bucket)
    }

    /// 某条内置源近期是否失联：只有验签判死算失联。锚 `UpdatePolicy.kt:730-731`。
    pub fn mirror_fetch_healthy(verdict: Verdict) -> bool {
        verdict != Verdict::Invalid
    }

    /// 带健康度的镜像候选序：近期失联内置源降位但不删除。锚 `UpdatePolicy.kt:759-784`。
    pub fn mirror_order_with_health(
        built_in: &[String],
        persisted: &[String],
        declared: &[String],
        health: &HashMap<String, MirrorHealth>,
        now_millis: i64,
        failure_threshold: i32,
        stale_millis: i64,
    ) -> Vec<String> {
        let mut healthy = Vec::new();
        let mut demoted = Vec::new();
        for raw in built_in {
            let Some(base) = Self::normalize_mirror(Some(raw)) else {
                continue;
            };
            let state = health.get(&base);
            if let Some(state) = state {
                if Self::is_mirror_unhealthy(state, now_millis, failure_threshold, stale_millis) {
                    demoted.push(base);
                } else {
                    healthy.push(base);
                }
            } else {
                healthy.push(base);
            }
        }
        let mut reordered = healthy;
        reordered.extend(demoted);
        Self::mirror_order(&reordered, persisted, declared)
    }

    /// 某条内置源近期是否失联。锚 `UpdatePolicy.kt:734-745`。
    fn is_mirror_unhealthy(
        health: &MirrorHealth,
        now_millis: i64,
        failure_threshold: i32,
        stale_millis: i64,
    ) -> bool {
        if failure_threshold >= 1 && health.consecutive_failures >= failure_threshold {
            return true;
        }
        if health.last_success_millis <= 0 {
            return false;
        }
        now_millis - health.last_success_millis > stale_millis
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_mirror_shape() {
        assert_eq!(
            UpdatePolicy::normalize_mirror(Some("https://A.Example./x")),
            Some("https://a.example/x/".to_string())
        );
        assert_eq!(UpdatePolicy::normalize_mirror(Some("http://a.example/")), None);
        assert_eq!(UpdatePolicy::normalize_mirror(Some("https://user@a.example/")), None);
        assert_eq!(UpdatePolicy::normalize_mirror(Some("https://a.example/?x=1")), None);
        assert_eq!(UpdatePolicy::normalize_mirror(Some("https://a.example:abc/")), None);
        assert_eq!(
            UpdatePolicy::normalize_mirror(Some("https://a.example:8443/")),
            Some("https://a.example:8443/".to_string())
        );
    }

    #[test]
    fn mirror_order_priority_dedupe_cap() {
        let built = vec!["https://b.example/".to_string(), "https://a.example/".to_string()];
        let persisted = vec!["https://a.example/".to_string(), "https://c.example/".to_string()];
        let declared = vec!["https://d.example/".to_string()];
        let order = UpdatePolicy::mirror_order(&built, &persisted, &declared);
        assert_eq!(
            order,
            vec![
                "https://b.example/",
                "https://a.example/",
                "https://c.example/",
                "https://d.example/"
            ]
        );
    }

    #[test]
    fn delta_requires_exact_base_and_trust() {
        let art = Artifact::new("d.zip", 10, "a".repeat(64));
        assert!(UpdatePolicy::delta_usable(Some(&art), 6, 6, true));
        assert!(!UpdatePolicy::delta_usable(Some(&art), 5, 6, true));
        assert!(!UpdatePolicy::delta_usable(Some(&art), 6, 7, true));
        assert!(!UpdatePolicy::delta_usable(Some(&art), 6, 6, false));
        assert!(!UpdatePolicy::delta_usable(None, 6, 6, true));
    }

    #[test]
    fn rollout_bucket_semantics() {
        assert!(UpdatePolicy::rollout_selected(10, 0));
        assert!(UpdatePolicy::rollout_selected(10, 9));
        assert!(!UpdatePolicy::rollout_selected(10, 10));
        // 坏百分比回落 100（全量），坏 bucket 回落 0（最不易挡）。
        assert!(UpdatePolicy::rollout_selected(999, 50));
        assert!(UpdatePolicy::rollout_selected(0, 0) == false);
    }

    #[test]
    fn resume_offset_and_size_label() {
        assert_eq!(UpdatePolicy::resume_offset(100, 1000, 1000, 1000), 100);
        assert_eq!(UpdatePolicy::resume_offset(100, 1000, 999_999, 1000), 0);
        assert_eq!(UpdatePolicy::resume_offset(1001, 1000, 0, 1000), 0);
        assert_eq!(UpdatePolicy::size_label(0), "0 KiB");
        assert_eq!(UpdatePolicy::size_label(2 * 1024 * 1024), "2 MiB");
        assert_eq!(UpdatePolicy::size_label(-1), "未知大小");
    }
}
