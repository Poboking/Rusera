//! Kotlin→Rust 移植：`mod/ModVersionGate.kt`（mod 安装期版本/能力/指纹闸失败类型）。
//! 锚：`mod/ModVersionGate.kt:13`（API 版本）、`:22`（数据降级）、`:32`（迁移失败）、
//! `:48`（能力位缺失）、`:65`（包指纹不符）。
//!
//! 与 Kotlin 同形：五个失败类型的**消息本身即玩家/作者可读原因**，装配侧按
//! `mod.install pkg=… active=false failure=<简单类名>: <消息>` 打日志。Rust 侧用一个
//! `enum` 承载五族；`ModApiCapability` 在本 crate 无依赖，能力位以 `Vec<String>`（wire 名）
//! 解耦，由宿主装配时把能力枚举映射成稳定字符串。

use std::fmt;

/// mod 装载期版本协商失败（`ModVersionGate.kt` 五个异常的 Rust 合并形态）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModInstallFailure {
    /// API/ABI 版本低于 mod 要求（`ModApiVersionMismatchException`，`:13`）。
    ApiVersionMismatch {
        package_id: String,
        required_api_version: i32,
        kernel_api_version: i32,
    },
    /// 存档数据版本高于 mod 声明，拒绝静默降级（`ModDataVersionDowngradeException`，`:22`）。
    DataVersionDowngrade {
        package_id: String,
        stored_data_version: i32,
        declared_data_version: i32,
    },
    /// `EraMod.onMigrate` 抛错（`ModDataMigrationException`，`:32`）；`cause` 由调用方
    /// 格式化为 `"<cause 简单类名>: <message>"` 后注入。
    DataMigrationFailed {
        package_id: String,
        from_data_version: i32,
        to_data_version: i32,
        cause: String,
    },
    /// 作者声明的能力位宿主未接线（`ModCapabilityMissingException`，`:48`）。
    CapabilityMissing {
        package_id: String,
        missing_capabilities: Vec<String>,
    },
    /// 档内实现指纹与当前装载不一致，防串档（`ModPackageFingerprintMismatchException`，`:65`）。
    PackageFingerprintMismatch {
        package_id: String,
        stored_fingerprint: String,
        current_fingerprint: String,
    },
}

impl ModInstallFailure {
    /// 对应 Kotlin 异常的简单类名（日志 `failure=` 通道用，`ModVersionGate.kt:10`）。
    pub fn failure_name(&self) -> &'static str {
        match self {
            ModInstallFailure::ApiVersionMismatch { .. } => "ModApiVersionMismatchException",
            ModInstallFailure::DataVersionDowngrade { .. } => "ModDataVersionDowngradeException",
            ModInstallFailure::DataMigrationFailed { .. } => "ModDataMigrationException",
            ModInstallFailure::CapabilityMissing { .. } => "ModCapabilityMissingException",
            ModInstallFailure::PackageFingerprintMismatch { .. } => {
                "ModPackageFingerprintMismatchException"
            }
        }
    }

    /// 失败所属 mod 包 id（五族都带 packageId）。
    pub fn package_id(&self) -> &str {
        match self {
            ModInstallFailure::ApiVersionMismatch { package_id, .. }
            | ModInstallFailure::DataVersionDowngrade { package_id, .. }
            | ModInstallFailure::DataMigrationFailed { package_id, .. }
            | ModInstallFailure::CapabilityMissing { package_id, .. }
            | ModInstallFailure::PackageFingerprintMismatch { package_id, .. } => package_id,
        }
    }
}

impl fmt::Display for ModInstallFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ModInstallFailure::ApiVersionMismatch {
                package_id,
                required_api_version,
                kernel_api_version,
            } => write!(
                f,
                "mod {package_id} 需要 mod API v{required_api_version}，本体内核只到 v{kernel_api_version}"
            ),
            ModInstallFailure::DataVersionDowngrade {
                package_id,
                stored_data_version,
                declared_data_version,
            } => write!(
                f,
                "mod {package_id} 的数据版本降级：存档记录 v{stored_data_version}，mod 只声明到 v{declared_data_version}（拒绝装载，避免旧版 mod 写坏新版数据）"
            ),
            ModInstallFailure::DataMigrationFailed {
                package_id,
                from_data_version,
                to_data_version,
                cause,
            } => write!(
                f,
                "mod {package_id} 数据迁移 v{from_data_version}→v{to_data_version} 失败：{cause}"
            ),
            ModInstallFailure::CapabilityMissing {
                package_id,
                missing_capabilities,
            } => write!(
                f,
                "mod {package_id} 声明了本宿主未接线的能力位：{}",
                missing_capabilities.join("、")
            ),
            ModInstallFailure::PackageFingerprintMismatch {
                package_id,
                stored_fingerprint,
                current_fingerprint,
            } => write!(
                f,
                "mod {package_id} 的存档指纹不符：旧数据属于另一个实现（档里记录 {stored_fingerprint}，当前装载 {current_fingerprint}）—— 拒绝装载，旧数据整段保留不破坏（防串档）"
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn api_and_downgrade_messages_match_kotlin() {
        let api = ModInstallFailure::ApiVersionMismatch {
            package_id: "era.demo".into(),
            required_api_version: 23,
            kernel_api_version: 22,
        };
        assert_eq!(api.failure_name(), "ModApiVersionMismatchException");
        assert_eq!(api.package_id(), "era.demo");
        assert!(api.to_string().contains("需要 mod API v23"));
        assert!(api.to_string().contains("只到 v22"));

        let down = ModInstallFailure::DataVersionDowngrade {
            package_id: "era.demo".into(),
            stored_data_version: 9,
            declared_data_version: 4,
        };
        assert!(down.to_string().contains("数据版本降级"));
        assert!(down.to_string().contains("v9"));
        assert!(down.to_string().contains("v4"));
    }

    #[test]
    fn migration_capability_fingerprint_messages() {
        let mig = ModInstallFailure::DataMigrationFailed {
            package_id: "p".into(),
            from_data_version: 1,
            to_data_version: 2,
            cause: "IllegalStateException: boom".into(),
        };
        assert!(mig.to_string().contains("v1→v2 失败"));
        assert!(mig.to_string().contains("IllegalStateException: boom"));

        let cap = ModInstallFailure::CapabilityMissing {
            package_id: "p".into(),
            missing_capabilities: vec!["SAVE_SLOT".into(), "HOOK".into()],
        };
        assert_eq!(cap.failure_name(), "ModCapabilityMissingException");
        assert!(cap.to_string().contains("SAVE_SLOT、HOOK"));

        let fp = ModInstallFailure::PackageFingerprintMismatch {
            package_id: "p".into(),
            stored_fingerprint: "aaa".into(),
            current_fingerprint: "bbb".into(),
        };
        assert!(fp.to_string().contains("档里记录 aaa"));
        assert!(fp.to_string().contains("当前装载 bbb"));
        assert!(fp.to_string().contains("防串档"));
    }
}
