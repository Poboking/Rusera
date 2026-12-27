//! [W25-L1] Kotlin `core/proc` 批量移植第三批：零宿主依赖的运行时纯类型/策略。
//!
//! - `ForensicsLabels`：现场诊断报告展示标签注入面（`proc/ForensicsLabels.kt`）。
//! - `NestedChannelProbe`：嵌套 VM 通道墙钟探针 trait（`proc/NestedChannelProbe.kt`），缺省 null=零行为。
//! - `EngineFunctionPolicy`：引擎级函数屏蔽策略（`proc/EngineFunctionPolicy.kt`）；
//!   运行期位图 `StubTable` 依赖 L3 `code.Program`，本批只落名字策略，`StubTable::of` 待 L3 合流。
//!
//! 均为新增公共 API，不改既有派发；注释锚格式 `proc/<File>.kt:<行号>`。

use std::collections::HashSet;

/// 现场诊断报告的**展示标签**（领域无关注入面，`proc/ForensicsLabels.kt:12`）。
///
/// core 只保留中性英文 [`ForensicsLabels::default`]（无 eraTW 专有词）；eraTW 中文标签由
/// 宿主侧 `RuseraForensicsLayout.RUSERA_LABELS` 注入。字段全为可构造字符串，宿主可整体替换。
// 锚：proc/ForensicsLabels.kt:12
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ForensicsLabels {
    pub title: String,
    pub main_map: String,
    pub gmf_bit: String,
    pub gmf_home_map: String,
    pub home_map: String,
    pub mismatch: String,
    pub home_mismatch: String,
    pub detail_prefix: String,
    pub home_detail_prefix: String,
    pub date_travel: String,
    pub master_date: String,
    pub master_pos: String,
    pub master_together: String,
    pub affair_target: String,
    pub target_date: String,
    pub target_pos: String,
    pub target_together: String,
    pub random_chara: String,
    pub mob_talent: String,
    pub forget_bit: String,
}

impl Default for ForensicsLabels {
    /// 中性标签：core 默认展示，无 eraTW 专有词（`ForensicsLabels.kt:37-58`）。
    fn default() -> Self {
        Self {
            title: "field:".to_string(),
            main_map: "mainMap".to_string(),
            gmf_bit: "gmfBit".to_string(),
            gmf_home_map: "gmfHomeMap".to_string(),
            home_map: "homeMap".to_string(),
            mismatch: "dating!=main".to_string(),
            home_mismatch: "dating!=home".to_string(),
            detail_prefix: "detail".to_string(),
            home_detail_prefix: "homeDetail".to_string(),
            date_travel: "dateTravel".to_string(),
            master_date: "masterDating".to_string(),
            master_pos: "masterPos".to_string(),
            master_together: "masterTogether".to_string(),
            affair_target: "affairTarget".to_string(),
            target_date: "targetDating".to_string(),
            target_pos: "targetPos".to_string(),
            target_together: "targetTogether".to_string(),
            random_chara: "mobNo".to_string(),
            mob_talent: "mobTalent".to_string(),
            forget_bit: "forgetBit".to_string(),
        }
    }
}

/// 嵌套 VM 通道的墙钟探针端口（`proc/NestedChannelProbe.kt:15`；带计时接线时可注入）。
///
/// 缺省 `None` = 生产零行为；接线点（`exprCallUserMethodRef` / `invokeUserMethod` /
/// `onFunctionEnter`/`Exit` / `VirtualMachine.run` 重置段）全部先判空再计时。
/// 实现**不得阻塞、不得抛**；时间单位一律 ns。
// 锚：proc/NestedChannelProbe.kt:15
/// `stage_ns` 阶段槽下标：arg/ref/toValue/scratch/total/run/reset/enter/exit/ret（ns）。
pub const STAGE_ARG_NS: usize = 0;
pub const STAGE_REF_NS: usize = 1;
pub const STAGE_TO_VALUE_NS: usize = 2;
pub const STAGE_SCRATCH_NS: usize = 3;
pub const STAGE_TOTAL_NS: usize = 4;
pub const STAGE_RUN_NS: usize = 5;
pub const STAGE_RESET_NS: usize = 6;
pub const STAGE_ENTER_NS: usize = 7;
pub const STAGE_EXIT_NS: usize = 8;
pub const STAGE_RET_NS: usize = 9;
/// 阶段槽位数（`stage_ns` 数组长度固定 10）。
pub const STAGE_COUNT: usize = 10;

pub trait NestedChannelProbe {
    /// 一次嵌套方法调用结束（`NestedChannelProbe.kt:29-41`）。
    ///
    /// `stage_ns` 为 10 段耗时（ns），下标见 `STAGE_*_NS` 常量（对齐 Kotlin
    /// arg/ref/toValue/scratch/total/run/reset/enter/exit/ret 顺序）。
    fn on_call(&mut self, name: &str, stage_ns: [i64; STAGE_COUNT]);
}
/// 引擎级函数屏蔽策略（**引擎策略，不是语料改动**，`proc/EngineFunctionPolicy.kt:34`）。
///
/// 命中屏蔽表的函数在调用边界被短路为空体 `RETURN`（不建帧、不复制实参），三种调用形态
/// 与根级 API 走同一张表。匹配口径大小写不敏感（原版 `OrdinalIgnoreCase`，`Config.cs:33`）。
// 锚：proc/EngineFunctionPolicy.kt:34
pub struct EngineFunctionPolicy;

impl EngineFunctionPolicy {
    /// eraTW 标题彩蛋：6573 帧 `AWAIT 16` + 一个 MP3，纯装饰（`ERB/TITLE.ERB:123`）。
    // 锚：proc/EngineFunctionPolicy.kt:37
    pub const BAD_APPLE: &'static str = "BADAPPLE";

    /// 出厂屏蔽集（`EngineFunctionPolicy.kt:43`）。新增条目须写清「为何默认关掉」，只放零玩法贡献函数。
    pub const DEFAULT_DISABLED: &'static [&'static str] = &[Self::BAD_APPLE];

    /// 归一化宿主传入的名字集（去空白、大写、丢空串、保序去重）。
    ///
    /// 空集是合法输入 = 全部放行（设置页关掉开关时的口径，`EngineFunctionPolicy.kt:50-58`）。
    /// Kotlin 返回 `LinkedHashSet`（保序）；Rust 用保序去重 `Vec<String>` 表达同一集合语义。
    // 锚：proc/EngineFunctionPolicy.kt:50
    pub fn normalize(names: &[String]) -> Vec<String> {
        let mut out: Vec<String> = Vec::with_capacity(names.len());
        let mut seen: HashSet<String> = HashSet::with_capacity(names.len());
        for raw in names {
            let key = raw.trim().to_uppercase();
            if key.is_empty() || !seen.insert(key.clone()) {
                continue;
            }
            out.push(key);
        }
        out
    }
}

/// 现场诊断口的语料坐标布局（`proc/ForensicsLayout.kt:21`）。
///
/// 全部字段是坐标（不含读数结果）；`None` = 该维度在宿主语料不存在，读数降级为 null。
/// 宿主不注入时用 [`ForensicsLayout::disabled`]（诊断口整段空、零读取、零 eraTW 知识）。
// 锚：proc/ForensicsLayout.kt:21
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ForensicsLayout {
    /// `#DIM SAVEDATA` 基准变量（eraTW = MAIN_MAP）。
    pub main_map_var: Option<String>,
    /// 主基准取值的 0 号元素下标（恒为 0，显式化避免猜）。
    pub main_map_index: i64,
    /// 角色号基准变量（eraTW = RANDOM_CHARANUM），None = 无路人子语义。
    pub random_chara_var: Option<String>,
    /// GMF 开关位所在变量（eraTW = GENSOKYO_MAP_FIX）。
    pub gmf_fix_var: Option<String>,
    /// GMF 开时家地图基准变量（eraTW = GMF_HOME_MAP）。
    pub gmf_home_map_var: Option<String>,
    /// MASTER 角色指针变量名（一般 = MASTER）。
    pub master_var: String,
    /// `CFLAG` 变量名（era 系列通用系统变量，保留默认）。
    pub cflag_var: String,
    /// `TALENT` 变量名。
    pub talent_var: String,
    /// `TFLAG` 变量名。
    pub tflag_var: String,
    /// `FLAG` 变量名。
    pub flag_var: String,
    /// CFLAG 的「约会中」元素号。
    pub cflag_dating: Option<i64>,
    /// CFLAG 的「現在位置」元素号。
    pub cflag_position: Option<i64>,
    /// CFLAG 的「同行」元素号。
    pub cflag_together: Option<i64>,
    /// FLAG 的「约会的对象」元素号。
    pub flag_affair_target: Option<i64>,
    /// TFLAG 的「约会道中」元素号。
    pub tflag_date_travel: Option<i64>,
    /// TFLAG 的「一日一回」元素号。
    pub tflag_once_per_day: Option<i64>,
    /// TALENT 的「路人」元素号。
    pub talent_mobgirl: Option<i64>,
    /// 忘记位在「一日一回」里的位号。
    pub forget_bit: i32,
    /// 「幻想乡大地图」开关位在 gmf_fix_var 里的位号。
    pub gmf_map_bit: i32,
    /// 明细最多几条（崩溃报告行长有限；通用展示参数）。
    pub mismatch_detail_limit: i32,
}

impl Default for ForensicsLayout {
    fn default() -> Self {
        Self::disabled()
    }
}

impl ForensicsLayout {
    /// 禁用态：宿主未配置语料坐标（`ForensicsLayout.kt:69-83`）。
    pub fn disabled() -> Self {
        Self {
            main_map_var: None,
            main_map_index: 0,
            random_chara_var: None,
            gmf_fix_var: None,
            gmf_home_map_var: None,
            master_var: "MASTER".to_string(),
            cflag_var: "CFLAG".to_string(),
            talent_var: "TALENT".to_string(),
            tflag_var: "TFLAG".to_string(),
            flag_var: "FLAG".to_string(),
            cflag_dating: None,
            cflag_position: None,
            cflag_together: None,
            flag_affair_target: None,
            tflag_date_travel: None,
            tflag_once_per_day: None,
            talent_mobgirl: None,
            forget_bit: 0,
            gmf_map_bit: 0,
            mismatch_detail_limit: 12,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forensics_layout_disabled_matches_kotlin_companion() {
        // 锚：proc/ForensicsLayout.kt:69-83
        let d = ForensicsLayout::disabled();
        assert!(d.main_map_var.is_none());
        assert!(d.random_chara_var.is_none());
        assert!(d.gmf_fix_var.is_none());
        assert!(d.gmf_home_map_var.is_none());
        assert!(d.cflag_dating.is_none());
        assert!(d.cflag_position.is_none());
        assert!(d.cflag_together.is_none());
        assert!(d.flag_affair_target.is_none());
        assert!(d.tflag_date_travel.is_none());
        assert!(d.tflag_once_per_day.is_none());
        assert!(d.talent_mobgirl.is_none());
        assert_eq!(d.forget_bit, 0);
        assert_eq!(d.gmf_map_bit, 0);
        assert_eq!(d.master_var, "MASTER");
        assert_eq!(d.cflag_var, "CFLAG");
        assert_eq!(d.talent_var, "TALENT");
        assert_eq!(d.tflag_var, "TFLAG");
        assert_eq!(d.flag_var, "FLAG");
        assert_eq!(d.main_map_index, 0);
        assert_eq!(d.mismatch_detail_limit, 12);
        assert_eq!(ForensicsLayout::default(), d);
    }

    #[test]
    fn forensics_labels_default_carries_neutral_values() {
        // 锚：proc/ForensicsLabels.kt:37-58
        let l = ForensicsLabels::default();
        assert_eq!(l.title, "field:");
        assert_eq!(l.main_map, "mainMap");
        assert_eq!(l.mismatch, "dating!=main");
        assert_eq!(l.home_detail_prefix, "homeDetail");
        assert_eq!(l.master_date, "masterDating");
        assert_eq!(l.target_together, "targetTogether");
        assert_eq!(l.random_chara, "mobNo");
        assert_eq!(l.forget_bit, "forgetBit");
        // 20 个字段全部有非空默认。
        let all = [
            &l.title, &l.main_map, &l.gmf_bit, &l.gmf_home_map, &l.home_map, &l.mismatch,
            &l.home_mismatch, &l.detail_prefix, &l.home_detail_prefix, &l.date_travel,
            &l.master_date, &l.master_pos, &l.master_together, &l.affair_target, &l.target_date,
            &l.target_pos, &l.target_together, &l.random_chara, &l.mob_talent, &l.forget_bit,
        ];
        assert!(all.iter().all(|s| !s.is_empty()));
    }

    #[test]
    fn engine_function_policy_normalizes_and_defaults() {
        // 锚：proc/EngineFunctionPolicy.kt:43,50-58
        assert_eq!(EngineFunctionPolicy::DEFAULT_DISABLED, ["BADAPPLE"]);
        assert!(EngineFunctionPolicy::normalize(&[]).is_empty());
        let normalized = EngineFunctionPolicy::normalize(&[
            " badapple ".to_string(),
            "".to_string(),
            "Foo".to_string(),
            "FOO".to_string(),
            "  ".to_string(),
        ]);
        assert_eq!(normalized, ["BADAPPLE", "FOO"]); // trim+upper+丢空+保序去重
    }

    #[test]
    fn nested_channel_probe_trait_object_records_call() {
        // 锚：proc/NestedChannelProbe.kt:15-42
        struct Recorder {
            last_name: String,
            last_total: i64,
            calls: u32,
        }
        impl NestedChannelProbe for Recorder {
            fn on_call(&mut self, name: &str, stage_ns: [i64; STAGE_COUNT]) {
                self.last_name = name.to_string();
                self.last_total = stage_ns[STAGE_TOTAL_NS];
                self.calls += 1;
            }
        }
        let mut rec = Recorder { last_name: String::new(), last_total: 0, calls: 0 };
        {
            let probe: &mut dyn NestedChannelProbe = &mut rec;
            // 阶段顺序：arg=1, ref=2, toValue=3, scratch=4, total=1234, run=5..ret=9。
            probe.on_call("CHK_DATENOW", [1, 2, 3, 4, 1234, 5, 6, 7, 8, 9]);
        }
        assert_eq!(rec.last_name, "CHK_DATENOW");
        assert_eq!(rec.last_total, 1234);
        assert_eq!(rec.calls, 1);
    }
}
