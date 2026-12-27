//! `UPDATECHECK` 语句的决策表（原版 `UpdateCheck_Instruction.DoInstruction` 0–5 六个 RESULT）。
//!
//! 语义锚：`core-vm/src/jvmMain/kotlin/com/rusera/port/core/update/UpdateCheckDecision.kt`；
//! C# 原版 `reference/emuera-cs/MinorShift.Emuera.GameProc.Function/FunctionIdentifier.cs:2757-2839`。
//! 纯函数层：不碰网络/弹框/文件系统；宿主能力经 [`UpdateCheckHost`] 注入。

/// 已是最新版本（原版 :2822）。锚 `UpdateCheckDecision.kt:46`。
pub const RESULT_UP_TO_DATE: i64 = 0;
/// 有新版本，玩家选「否」（原版 :2815）。锚 `UpdateCheckDecision.kt:49`。
pub const RESULT_DECLINED: i64 = 1;
/// 有新版本，玩家选「是」且已把链接交给系统（原版 :2804）。锚 `UpdateCheckDecision.kt:52`。
pub const RESULT_OPENED: i64 = 2;
/// 无法检查：URL 没配/取回内容不对/任何异常。锚 `UpdateCheckDecision.kt:55`。
pub const RESULT_ERROR: i64 = 3;
/// 配置禁止 UPDATECHECK（原版 :2769）。锚 `UpdateCheckDecision.kt:58`。
pub const RESULT_FORBIDDEN: i64 = 4;
/// 没有可用网络（原版 :2774）。锚 `UpdateCheckDecision.kt:61`。
pub const RESULT_NO_NETWORK: i64 = 5;

/// 从取回的流里读到的前两行。锚 `UpdateCheckDecision.kt:69`。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RemoteInfo {
    pub version_name: Option<String>,
    pub download_url: Option<String>,
}

impl RemoteInfo {
    pub fn new(version_name: Option<String>, download_url: Option<String>) -> Self {
        Self { version_name, download_url }
    }
}

/// [`precheck`] 的结果。锚 `UpdateCheckDecision.kt:72-79`。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Precheck {
    /// 前三道闸放行：可以去取 URL。
    Fetch(String),
    /// 已经定案（4/5/3），不许再发请求。
    Settled(i64),
}

/// [`after_fetch`] 的结果。锚 `UpdateCheckDecision.kt:82-94`。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FetchOutcome {
    /// 已经定案（3=内容不对，0=版本相同）。
    Settled(i64),
    /// 远端版本不同 ⇒ 要问玩家。
    Ask { new_version_name: String, download_url: String },
}

/// 前三道纯判定：配置禁令 → 网络 → URL 是否为空。锚 `UpdateCheckDecision.kt:103-113`。
pub fn precheck(forbid_update_check: bool, network_available: bool, update_check_url: Option<&str>) -> Precheck {
    if crate::policy::UpdatePolicy::forbidden_by_config(forbid_update_check) {
        return Precheck::Settled(RESULT_FORBIDDEN);
    }
    if !network_available {
        return Precheck::Settled(RESULT_NO_NETWORK);
    }
    // 原版 == null || == ""（:2779）——不 trim、不判形状。
    let Some(url) = update_check_url else {
        return Precheck::Settled(RESULT_ERROR);
    };
    if url.is_empty() {
        return Precheck::Settled(RESULT_ERROR);
    }
    Precheck::Fetch(url.to_string())
}

/// 取回内容之后的判定：两行齐不齐 → 版本名同不同。锚 `UpdateCheckDecision.kt:121-131`。
pub fn after_fetch(remote: Option<&RemoteInfo>, local_version_name: Option<&str>) -> FetchOutcome {
    let Some(remote) = remote else {
        return FetchOutcome::Settled(RESULT_ERROR);
    };
    let (Some(line1), Some(line2)) = (&remote.version_name, &remote.download_url) else {
        return FetchOutcome::Settled(RESULT_ERROR);
    };
    if line1.is_empty() || line2.is_empty() {
        return FetchOutcome::Settled(RESULT_ERROR);
    }
    // 原版 .NET 字符串 != 是序值比较（:2800），不折叠大小写、不 trim；本地缺省空串。
    if line1 == local_version_name.unwrap_or("") {
        return FetchOutcome::Settled(RESULT_UP_TO_DATE);
    }
    FetchOutcome::Ask {
        new_version_name: line1.clone(),
        download_url: line2.clone(),
    }
}

/// 完整决策表（一次性求值）。锚 `UpdateCheckDecision.kt:151-168`。
pub fn decide(
    forbid_update_check: bool,
    network_available: bool,
    update_check_url: Option<&str>,
    remote: Option<&RemoteInfo>,
    local_version_name: Option<&str>,
    user_accepted: Option<bool>,
) -> i64 {
    match precheck(forbid_update_check, network_available, update_check_url) {
        Precheck::Settled(result) => result,
        Precheck::Fetch(_) => match after_fetch(remote, local_version_name) {
            FetchOutcome::Settled(result) => result,
            FetchOutcome::Ask { .. } => match user_accepted {
                None => RESULT_ERROR,
                Some(true) => RESULT_OPENED,
                Some(false) => RESULT_DECLINED,
            },
        },
    }
}

/// 询问框标题。锚 `UpdateCheckDecision.kt:178`。
pub const ASK_TITLE: &str = "更新检查";

/// 询问框正文（{0}=远端版本名、{1}=下载地址）。锚 `UpdateCheckDecision.kt:187-188`。
pub fn ask_message(new_version_name: &str, download_url: &str) -> String {
    format!("新版本（{new_version_name}）已经发布。打开URL吗？\n链接地址:{download_url}")
}

/// `UPDATECHECK` 需要的宿主能力面：网络、取远端前两行、问玩家、打开链接。
/// 锚 `UpdateCheckDecision.kt:207-243`。宿主实现由 app 壳装配；core 只接受已取回的两行文本。
pub trait UpdateCheckHost {
    /// 生效配置的 ForbidUpdateCheck（逐次现读，不缓存构造期快照）。
    fn forbid_update_check(&self) -> bool;
    /// 网络是否可用。
    fn is_network_available(&self) -> bool;
    /// 取回 url 内容并交出前两行；None = 取不到（对应原版两个 catch 支，落 RESULT=3）。
    fn fetch_version_info(&self, url: &str) -> Option<RemoteInfo>;
    /// 问玩家；true=是、false=否/关框、None=没问到（超时/弹不出）⇒ RESULT=3。
    fn ask_open_link(&self, title: &str, message: &str) -> Option<bool>;
    /// 把下载地址交给系统打开；抛异常 = 打开失败，调用方按原版 catch 把 RESULT 从 2 改写成 3。
    fn open_download_link(&self, url: &str);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn precheck_order_forbidden_before_network() {
        assert_eq!(precheck(true, false, Some("u")), Precheck::Settled(RESULT_FORBIDDEN));
        assert_eq!(precheck(false, false, Some("u")), Precheck::Settled(RESULT_NO_NETWORK));
        assert_eq!(precheck(false, true, Some("")), Precheck::Settled(RESULT_ERROR));
        assert_eq!(precheck(false, true, None), Precheck::Settled(RESULT_ERROR));
        assert_eq!(precheck(false, true, Some("https://x")), Precheck::Fetch("https://x".into()));
    }

    #[test]
    fn after_fetch_version_compare_and_ask() {
        let same = RemoteInfo::new(Some("1.0".into()), Some("u".into()));
        assert_eq!(after_fetch(Some(&same), Some("1.0")), FetchOutcome::Settled(RESULT_UP_TO_DATE));
        let newer = RemoteInfo::new(Some("2.0".into()), Some("u".into()));
        assert!(matches!(after_fetch(Some(&newer), Some("1.0")), FetchOutcome::Ask { .. }));
        assert_eq!(after_fetch(None, Some("1.0")), FetchOutcome::Settled(RESULT_ERROR));
        let missing_url = RemoteInfo::new(Some("2.0".into()), None);
        assert_eq!(after_fetch(Some(&missing_url), Some("1.0")), FetchOutcome::Settled(RESULT_ERROR));
    }

    #[test]
    fn decide_user_answer_mapping() {
        let remote = RemoteInfo::new(Some("2.0".into()), Some("u".into()));
        assert_eq!(decide(false, true, Some("u"), Some(&remote), Some("1.0"), Some(true)), RESULT_OPENED);
        assert_eq!(decide(false, true, Some("u"), Some(&remote), Some("1.0"), Some(false)), RESULT_DECLINED);
        assert_eq!(decide(false, true, Some("u"), Some(&remote), Some("1.0"), None), RESULT_ERROR);
    }
}
