//! SaveCapture 未认领切片透传规划 + 角色块切片计划 + EM 名过滤。
//!
//! Kotlin `save/SaveCapture.kt` 的核心变量/角色发射已由 [`crate::bridge::SaveBridge`]
//! （跟随 SaveCapture.kt + CharaFileIO.kt + SaveData.kt）覆盖；本模块只补 bridge 未覆盖的
//! **纯规划/选择**段（ADR-005 例外 L15/L17/L23/L28）：
//!
//! 1. [`CharaSlicePlan`]：角色块未认领切片按当前角色表 `NO` 桶匹配（唯一才挂、缺失/歧义丢弃留痕）；
//! 2. 顶层未认领切片选择（normal/global，L15）与 EM 段未认领容器名过滤（L28，按本档声明表）；
//! 3. [`UnclaimedSliceSource`] 端口：store.aux `SaveUnclaimedPassthrough` 的宿主适配面
//!    （FileSystemOps 真实盘 IO 不移植；切片数据来源由 session/runtime 注入）。
//!
//! 真实字节写入（`writer.raw` / `CharaFileIO.emitCharacter` 相位放置）属 bridge/壳层，
//! 本模块只产出「选哪些切片、挂哪个 NO、为何丢弃」的可测试决策。
//!
//! ## 工作区接线状态（2026-12-27 全仓 rg）
//!
//! `UnclaimedSliceSource`、`select_top_level`、`select_em`、`build_chara_plan` 在
//! `rusera-vm-save` 之外的 crates 生产代码与集成测试中调用点均为 0，当前是**待接线的宿主端口合同**，
//! 并非已废弃或测试专用。精确装配需求（由 session/runtime 存档编排所有者落位）：
//! 1. 实现 `UnclaimedSliceSource`，数据源 = 读档时保存到 `VariableStore.aux` 的
//!    `SaveUnclaimedPassthrough` 原始切片；不得在 save crate 恢复盘 IO；
//! 2. Normal/Global 发射时分别调用 `select_top_level(source, global)` 与
//!    `select_em(source, global, &declared)`，把返回切片交给 bridge/壳层 raw 段写入点，
//!    并把 `failure` 送 `SaveDiagnostics`；
//! 3. 角色块发射前调用 `build_chara_plan(source, current_nos)`，按
//!    `CharaSlicePlan::slices_for(no)` 与 `CharaSlicePhase` 放系统/用户切片，结束取 drop 诊断。
//!
//! 锚：`SaveCapture.kt:368-543`。

use std::collections::{HashMap, HashSet};

use crate::em_save_sets::EmDataNames;
use crate::error::{ErrorKind, SaveError};

/// 角色块内切片的块内相位（L17 身份绑定 + L23 相位保真）。
///
/// SYSTEM 项落 `Separator` 之前、用户 `#DIM CHARADATA` 项落之后；缺 `Separator` 时由
/// 发射侧补一个。锚：`SaveCapture.kt:463-465`。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CharaSlicePhase {
    /// 系统项（Separator 之前）。
    System,
    /// 用户 `#DIM CHARADATA` 项（Separator 之后）。
    User,
}

/// 一条角色块未认领切片（自带块内相位与原始字节）。锚：`SaveCapture.kt:463`。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnclaimedCharaSlice {
    pub key: String,
    pub bytes: Vec<u8>,
    pub phase: CharaSlicePhase,
}

/// 一条顶层/EM 未认领原始切片（原样透传，不解析不重编码）。锚：`SaveCapture.kt:388`。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnclaimedRawSlice {
    pub key: String,
    pub bytes: Vec<u8>,
}

/// 角色桶丢弃诊断（发射结束后未被使用的桶）。锚：`SaveCapture.kt:486-501`。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CharaSliceDropDiagnostic {
    pub no: i64,
    /// 丢弃原因（当前表无该 NO / 该 NO 出现 N 次身份歧义）。
    pub reason: String,
    pub keys: Vec<String>,
}

/// 角色块未认领切片写侧计划（Kotlin `private class CharaSlicePlan`，`:470-508`）。
///
/// 桶以**读档时**角色 `NO` 为键；发射前一次性统计当前角色表每个桶键出现次数：
/// - 恰好一次 ⇒ 该块回写自己的桶（身份唯一）；
/// - 一次都没有 ⇒ 桶丢弃（角色被删/替换）；
/// - 多次 ⇒ 桶丢弃（当前表 NO 重复，身份歧义，宁可丢也不挂错人）。
#[derive(Debug, Clone)]
pub struct CharaSlicePlan {
    buckets: HashMap<i64, Vec<UnclaimedCharaSlice>>,
    current_no_counts: HashMap<i64, i32>,
    used: HashSet<i64>,
}

impl CharaSlicePlan {
    /// 由读档桶 + 当前角色表 NO 列构造计划（只统计桶内出现过的 NO）。锚：`:525-543`。
    pub fn new(
        buckets: HashMap<i64, Vec<UnclaimedCharaSlice>>,
        current_nos: &[i64],
    ) -> Self {
        let mut current_no_counts: HashMap<i64, i32> = HashMap::with_capacity(buckets.len() * 2);
        for no in current_nos {
            if buckets.contains_key(no) {
                *current_no_counts.entry(*no).or_insert(0) += 1;
            }
        }
        Self {
            buckets,
            current_no_counts,
            used: HashSet::new(),
        }
    }

    /// 空计划（未装配 / 无角色块未知键 / 取计划失败）：零成本、零留痕。锚：`:505-507`。
    pub fn empty() -> Self {
        Self {
            buckets: HashMap::new(),
            current_no_counts: HashMap::new(),
            used: HashSet::new(),
        }
    }

    /// 当前角色块（按其 NO 身份）应回写的切片：身份唯一才交出，随后记入 used。
    /// 锚：`SaveCapture.kt:478-483`。
    pub fn slices_for(&mut self, no: i64) -> &[UnclaimedCharaSlice] {
        let unique = self.current_no_counts.get(&no).copied().unwrap_or(0) == 1;
        if unique {
            if self.buckets.contains_key(&no) {
                self.used.insert(no);
                return self.buckets.get(&no).map(Vec::as_slice).unwrap_or(&[]);
            }
        }
        &[]
    }

    /// 发射结束后仍没被用到的桶 = 当前角色表找不到唯一身份 ⇒ 丢弃并留痕。锚：`:486-501`。
    pub fn dropped_diagnostics(&self) -> Vec<CharaSliceDropDiagnostic> {
        let mut out = Vec::new();
        for (no, entries) in &self.buckets {
            if self.used.contains(no) {
                continue;
            }
            let occurrences = self.current_no_counts.get(no).copied().unwrap_or(0);
            let reason = if occurrences == 0 {
                "当前角色表里没有该 NO（角色被删/被替换）".to_string()
            } else {
                format!("当前角色表里该 NO 出现 {occurrences} 次（身份歧义）")
            };
            let keys = entries.iter().map(|e| e.key.clone()).collect();
            out.push(CharaSliceDropDiagnostic { no: *no, reason, keys });
        }
        out.sort_by_key(|d| d.no);
        out
    }

    /// 计划是否为空（无桶）。
    pub fn is_empty(&self) -> bool {
        self.buckets.is_empty()
    }
}

/// EM 段三张表（Map/Xml/DT）名字并集（只读判据）。锚：`SaveCapture.kt:441-449`。
pub fn em_declared_name_set(names: &EmDataNames) -> HashSet<String> {
    let size = names.maps.len() + names.xmls.len() + names.dts.len();
    if size == 0 {
        return HashSet::new();
    }
    let mut out = HashSet::with_capacity(size * 2);
    out.extend(names.maps.iter().cloned());
    out.extend(names.xmls.iter().cloned());
    out.extend(names.dts.iter().cloned());
    out
}

/// EM 未认领切片写回闸：**只跳过本档声明表里的名字**（L28）。
///
/// 名字此刻在本档声明表 ⇒ `EmDataPools.emitSnapshot` 已按活值写过，再写切片会同名两条；
/// 名字只出现在另一域表 ⇒ 本档 emitSnapshot 不写它，按本档表过滤则原样保留。
/// 锚：`SaveCapture.kt:411-434`。
pub fn filter_unclaimed_em(
    slices: Vec<UnclaimedRawSlice>,
    declared: &EmDataNames,
) -> Vec<UnclaimedRawSlice> {
    let declared_names = em_declared_name_set(declared);
    if declared_names.is_empty() {
        return slices;
    }
    slices
        .into_iter()
        .filter(|s| !declared_names.contains(&s.key))
        .collect()
}

/// 未认领切片数据源端口（Kotlin `SaveUnclaimedPassthrough` 经 `store.aux` 的宿主适配面）。
///
/// **接线点（lead）**：在 session/runtime 层从 `VariableStore.aux` 取出读档时保存的
/// `SaveUnclaimedPassthrough`，实现本 trait。FileSystemOps 的真实盘 IO 不移植；本 trait
/// 只描述「读档时被丢弃的原始切片」的读取面。
pub trait UnclaimedSliceSource {
    /// 普通档顶层变量段切片（L15，变量段末尾、EOF 之前）。
    fn normal_slices(&self) -> Result<Vec<UnclaimedRawSlice>, SaveError>;
    /// 全局档顶层变量段切片（L15，全局域）。
    fn global_slices(&self) -> Result<Vec<UnclaimedRawSlice>, SaveError>;
    /// EM 段未认领容器切片（L28）；`global` 区分 SAVE_*/GLOBAL_* 域。
    fn em_slices(&self, global: bool) -> Result<Vec<UnclaimedRawSlice>, SaveError>;
    /// 角色块桶：NO → 该块应回写的切片（L17/L23）。
    fn chara_slices(&self) -> Result<HashMap<i64, Vec<UnclaimedCharaSlice>>, SaveError>;
}

/// 切片选择结果：成功切片 + 失败留痕（Kotlin runCatching 失败时丢弃全部切片并 note）。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PassthroughSelection {
    pub slices: Vec<UnclaimedRawSlice>,
    /// 取切片失败时的诊断消息（调用方喂 SaveDiagnostics；成功为 None）。
    pub failure: Option<String>,
}

/// 顶层未认领切片选择（L15）：失败面 = 丢弃全部 + 留痕，已知条目照常发射。锚：`:368-389`。
pub fn select_top_level<S: UnclaimedSliceSource + ?Sized>(
    source: &S,
    global: bool,
) -> PassthroughSelection {
    let result = if global {
        source.global_slices()
    } else {
        source.normal_slices()
    };
    match result {
        Ok(slices) => PassthroughSelection { slices, failure: None },
        Err(e) => PassthroughSelection {
            slices: Vec::new(),
            failure: Some(format!(
                "未认领键切片丢弃：{:?}: {}",
                e.kind,
                e.message
            )),
        },
    }
}

/// EM 未认领切片选择 + 本档声明表过滤（L28）。锚：`:411-434`。
pub fn select_em<S: UnclaimedSliceSource + ?Sized>(
    source: &S,
    global: bool,
    declared: &EmDataNames,
) -> PassthroughSelection {
    match source.em_slices(global) {
        Ok(slices) => PassthroughSelection {
            slices: filter_unclaimed_em(slices, declared),
            failure: None,
        },
        Err(e) => PassthroughSelection {
            slices: Vec::new(),
            failure: Some(format!(
                "EM 段未认领切片丢弃：{:?}: {}",
                e.kind,
                e.message
            )),
        },
    }
}

/// 角色块计划构造（L17）：取桶失败 ⇒ 空计划 + 留痕，已知条目照常发射。锚：`:525-543`。
pub fn build_chara_plan<S: UnclaimedSliceSource + ?Sized>(
    source: &S,
    current_nos: &[i64],
) -> (CharaSlicePlan, Option<String>) {
    match source.chara_slices() {
        Ok(buckets) => {
            if buckets.is_empty() {
                return (CharaSlicePlan::empty(), None);
            }
            (CharaSlicePlan::new(buckets, current_nos), None)
        }
        Err(e) => (
            CharaSlicePlan::empty(),
            Some(format!(
                "角色块未认领切片丢弃：{:?}: {}",
                e.kind,
                e.message
            )),
        ),
    }
}

/// 兼容辅助：供外部调用者把切片写入发射流时的消息统一包成 capture 分类 `SaveError`。
/// 仅用于无上下文的格式错误；调用源已有具体 `ErrorKind` 时按同族错误构造保留分类。
/// 仓内选择器只把源错误的 `kind/message` 留痕到 `failure`，不改写成结构错误。
pub fn passthrough_error(message: impl Into<String>) -> SaveError {
    SaveError::new(ErrorKind::InvalidStructure, 0, message)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn capture_error(message: impl Into<String>) -> SaveError {
        SaveError::new(ErrorKind::InvalidStructure, 0, message)
    }

    fn em_names() -> EmDataNames {
        EmDataNames {
            maps: vec!["SAVE_MAPS".to_string(), "SHARED_MAP".to_string()],
            xmls: vec!["SAVE_XMLS".to_string()],
            dts: vec!["SAVE_DTS".to_string()],
        }
    }

    #[test]
    fn em_name_set_unions_three_tables() {
        let set = em_declared_name_set(&em_names());
        assert_eq!(set.len(), 4);
        assert!(set.contains("SAVE_MAPS"));
        assert!(set.contains("SAVE_XMLS"));
        assert!(set.contains("SAVE_DTS"));
        assert!(set.contains("SHARED_MAP"));
        assert!(em_declared_name_set(&EmDataNames::default()).is_empty());
    }

    #[test]
    fn em_filter_skips_declared_keeps_other_domain() {
        let slices = vec![
            UnclaimedRawSlice { key: "SAVE_MAPS".into(), bytes: vec![1] },
            UnclaimedRawSlice { key: "OTHER_DOMAIN".into(), bytes: vec![2] },
            UnclaimedRawSlice { key: "SAVE_DTS".into(), bytes: vec![3] },
        ];
        let kept = filter_unclaimed_em(slices, &em_names());
        let keys: Vec<&str> = kept.iter().map(|s| s.key.as_str()).collect();
        assert_eq!(keys, ["OTHER_DOMAIN"]);
    }

    #[test]
    fn chara_plan_unique_match_used_and_missing_dropped() {
        let mut buckets = HashMap::new();
        buckets.insert(
            100i64,
            vec![UnclaimedCharaSlice {
                key: "NO".into(),
                bytes: vec![1],
                phase: CharaSlicePhase::System,
            }],
        );
        buckets.insert(
            200i64,
            vec![UnclaimedCharaSlice {
                key: "X".into(),
                bytes: vec![2],
                phase: CharaSlicePhase::User,
            }],
        );
        // 当前表：100 唯一；200 缺失；300 不在桶。
        let mut plan = CharaSlicePlan::new(buckets, &[100, 300]);
        let original = plan.buckets.get(&100).unwrap().as_ptr();
        let slices = plan.slices_for(100);
        assert_eq!(slices.len(), 1);
        assert_eq!(slices[0].phase, CharaSlicePhase::System);
        assert_eq!(slices.as_ptr(), original, "slices_for只借原桶切片，不克隆整桶");
        // 重复取同一 NO 仍返回（幂等），used 已记。
        assert_eq!(plan.slices_for(100).len(), 1);
        // 200 缺失 → 空。
        assert!(plan.slices_for(200).is_empty());
        let dropped = plan.dropped_diagnostics();
        assert_eq!(dropped.len(), 1);
        assert_eq!(dropped[0].no, 200);
        assert!(dropped[0].reason.contains("没有该 NO"));
        assert_eq!(dropped[0].keys, ["X"]);
    }

    #[test]
    fn chara_plan_ambiguous_no_dropped() {
        let mut buckets = HashMap::new();
        buckets.insert(100i64, vec![UnclaimedCharaSlice { key: "A".into(), bytes: vec![], phase: CharaSlicePhase::User }]);
        let mut plan = CharaSlicePlan::new(buckets, &[100, 100]);
        assert!(plan.slices_for(100).is_empty());
        let dropped = plan.dropped_diagnostics();
        assert_eq!(dropped.len(), 1);
        assert!(dropped[0].reason.contains("出现 2 次"));
    }

    struct FakeSource {
        normal: Result<Vec<UnclaimedRawSlice>, SaveError>,
        global: Result<Vec<UnclaimedRawSlice>, SaveError>,
        em: Result<Vec<UnclaimedRawSlice>, SaveError>,
        chara: Result<HashMap<i64, Vec<UnclaimedCharaSlice>>, SaveError>,
    }
    impl UnclaimedSliceSource for FakeSource {
        fn normal_slices(&self) -> Result<Vec<UnclaimedRawSlice>, SaveError> { self.normal.clone() }
        fn global_slices(&self) -> Result<Vec<UnclaimedRawSlice>, SaveError> { self.global.clone() }
        fn em_slices(&self, _global: bool) -> Result<Vec<UnclaimedRawSlice>, SaveError> { self.em.clone() }
        fn chara_slices(&self) -> Result<HashMap<i64, Vec<UnclaimedCharaSlice>>, SaveError> { self.chara.clone() }
    }

    #[test]
    fn select_top_level_success_and_failure() {
        let src = FakeSource {
            normal: Ok(vec![UnclaimedRawSlice { key: "K".into(), bytes: vec![9] }]),
            global: Ok(vec![]),
            em: Ok(vec![]),
            chara: Ok(HashMap::new()),
        };
        let ok = select_top_level(&src, false);
        assert_eq!(ok.slices.len(), 1);
        assert!(ok.failure.is_none());

        let bad = FakeSource {
            normal: Err(capture_error("boom")),
            global: Ok(vec![]),
            em: Ok(vec![]),
            chara: Ok(HashMap::new()),
        };
        let failed = select_top_level(&bad, false);
        assert!(failed.slices.is_empty());
        assert!(failed.failure.as_ref().unwrap().contains("boom"));
    }

    #[test]
    fn select_em_filters_by_declared_table() {
        let src = FakeSource {
            normal: Ok(vec![]),
            global: Ok(vec![]),
            em: Ok(vec![
                UnclaimedRawSlice { key: "SAVE_MAPS".into(), bytes: vec![1] },
                UnclaimedRawSlice { key: "ORPHAN".into(), bytes: vec![2] },
            ]),
            chara: Ok(HashMap::new()),
        };
        let sel = select_em(&src, false, &em_names());
        assert_eq!(sel.slices.len(), 1);
        assert_eq!(sel.slices[0].key, "ORPHAN");
    }

    #[test]
    fn build_chara_plan_failure_returns_empty_with_diagnostic() {
        let src = FakeSource {
            normal: Ok(vec![]),
            global: Ok(vec![]),
            em: Ok(vec![]),
            chara: Err(capture_error("aux missing")),
        };
        let (plan, failure) = build_chara_plan(&src, &[1, 2]);
        assert!(plan.is_empty());
        assert!(failure.unwrap().contains("aux missing"));
    }
}
