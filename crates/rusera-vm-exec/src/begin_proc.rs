//! [W25-L1] Kotlin `core/proc` 批量移植第一批：零宿主依赖的运行时纯类型。
//!
//! 波次契约 `CONTRACT-RUST-KERNEL-W25.md` §L1（proc+stmt → rusera-vm-exec/runtime）。
//! 本批只落「无 JVM/宿主依赖、exec 自有语义」的类型，均为新增公共 API，不改既有派发，
//! 故对现有 suite 零行为回退；ProcessRuntime 消费点（BEGIN 状态机、帧生命周期探针、
//! 行身份挂 store.aux）在后续批次接到 KernelExec / session。
//!
//! 注释锚格式：`proc/<File>.kt:<行号>`（Kotlin 规格）；C# 锚见各类型 KDoc。

use std::collections::HashMap;
use std::fmt;

use crate::FuncMeta;

/// 原版 `SystemStateCode`（`MinorShift.Emuera.Runtime.Script/SystemStateCode.cs:3-50`）镜像。
///
/// 数值必须与 C# 一值不差：上位标志位（`__CAN_SAVE__`/`__CAN_BEGIN__`）与状态值按位或，
/// 原版靠 `(code & __CAN_BEGIN__) == __CAN_BEGIN__` 判定 BEGIN 在当前状态是否可用
/// （`ProcessState.cs:179-184`）。状态进入/退出语义在 `SystemStateGraph`（后续批次），
/// 执行在 BeginFlow（session/realturn 侧）。
// 锚：proc/SystemStateCode.kt:13
// 判别值、正向枚举与反向 `of_code` 全部由同一份声明生成，新增状态只改一处。
macro_rules! system_state_codes {
    ($($(#[$meta:meta])* $name:ident = $code:literal),+ $(,)?) => {
        #[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
        #[repr(i32)]
        pub enum SystemStateCode {
            $($(#[$meta])* $name = $code),+
        }

        impl SystemStateCode {
            /// 全部合法枚举值（供往返/唯一性测试与状态图枚举）。
            pub const ALL: &'static [Self] = &[$(Self::$name),+];

            /// 反查（存档/回放恢复状态时用）；未知数值返回 `None`。
            // 锚：proc/SystemStateCode.kt:80
            pub fn of_code(code: i32) -> Option<Self> {
                match code {
                    $($code => Some(Self::$name),)+
                    _ => None,
                }
            }
        }
    };
}

system_state_codes! {
    TitleBegin = 0,
    Openning = 1,

    TrainBegin = 16,
    TrainCallEventTrain = 17,
    TrainCallShowStatus = 18,
    TrainCallComAbleXX = 19,
    TrainCallShowUserCom = 20,
    TrainWaitInput = 21,
    TrainCallEventCom = 131094,
    TrainCallComXX = 131095,
    TrainCallSourceCheck = 131096,
    TrainCallEventComEnd = 131097,
    TrainDoTrain = 26,

    AfterTrainBegin = 131104,

    AblupBegin = 48,
    AblupCallShowJuel = 49,
    AblupCallShowAblupSelect = 50,
    AblupWaitInput = 51,
    AblupCallAblupXX = 131124,

    TurnendBegin = 131136,

    ShopBegin = 65616,
    ShopCallEventShop = 196689,
    ShopCallShowShop = 65618,
    ShopWaitInput = 65619,
    ShopCallEventBuy = 196692,

    SaveGameBegin = 256,
    SaveGameWaitInput = 257,
    SaveGameWaitInputOverwrite = 258,
    SaveGameCallSaveInfo = 259,
    LoadGameBegin = 272,
    LoadGameWaitInput = 273,
    LoadGameOpenningBegin = 288,
    LoadGameOpenningWaitInput = 289,
    AutoSaveCallSaveInfo = 513,
    AutoSaveCallUniqueAutosave = 514,
    AutoSaveSkipped = 515,
    LoadDataDataLoaded = 528,
    LoadDataCallSystemLoad = 131601,
    LoadDataCallEventLoad = 131602,
    OpenningTitleLoadgame = 544,
    SystemReloaderb = 560,
    FirstBegin = 576,

    Normal = 262143,
}

impl SystemStateCode {
    /// `__CAN_SAVE__`（SystemStateCode.cs:5）：存档流程可用。
    // 锚：proc/SystemStateCode.kt:67
    pub const CAN_SAVE: i32 = 65536;
    /// `__CAN_BEGIN__`（SystemStateCode.cs:6）：BEGIN 指令在该状态可用。
    // 锚：proc/SystemStateCode.kt:70
    pub const CAN_BEGIN: i32 = 131072;

    /// 状态数值（与 C# 一值不差）。
    pub fn code(self) -> i32 {
        self as i32
    }

    /// `__CAN_SAVE__` 位查询。
    pub fn can_save(self) -> bool {
        (self.code() & Self::CAN_SAVE) == Self::CAN_SAVE
    }

    /// `__CAN_BEGIN__` 位查询。
    pub fn can_begin(self) -> bool {
        (self.code() & Self::CAN_BEGIN) == Self::CAN_BEGIN
    }

}

/// 键入回显（ECHO-INPUT）引擎档位（GameSession 装配期配置项）。
///
/// `REPLICA` 逐字复刻原版回显行；`SUPPRESSED` 不落显示行，改由行账本计 LINECOUNT 并在
/// `deleteLine` 折算。缺省 `REPLICA`：core 装置与既有定向用例吃原版口径，玩家侧由壳层偏好映射。
// 锚：proc/EchoInputMode.kt:25
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum EchoInputMode {
    /// 原版复刻：交付的生效文本照常打成一行普通显示行。
    #[default]
    Replica,
    /// 不复刻回显：不落显示行，只在引擎行账本留一笔待折算逻辑行。
    Suppressed,
}

/// BEGIN 入口类型 → 目标函数名映射（`proc/BeginType.kt:26`；C# `Process.cs:2136-2546` 系统处理链）。
///
/// 每个 BeginType 在 `Begin()` 后由对应 system proc 发起第一次函数调用；`target_function`
/// 为目标函数名，`is_event` 标记是否事件函数，`force` 标记缺失时是否按 force 语义报错。
/// 入口字符串大小写敏感（原版裸 C# string switch，`ProcessState.cs:139-161`），同时接受
/// 关键字与目标函数名（移植侧超集，`BeginType.kt:67-76`）。
// 锚：proc/BeginType.kt:26
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum BeginType {
    Title,
    First,
    Train,
    AfterTrain,
    Ablup,
    Turnend,
    Shop,
}

impl BeginType {
    /// 三类派生语义的唯一描述表：`(目标函数, 是否事件, force)`。
    /// `BeginType.kt:31-37` 的同一行三元组；其它 getter 只读此表，禁止各自再写一份 match。
    fn descriptor(self) -> (&'static str, bool, bool) {
        use BeginType::*;
        match self {
            Title => ("SYSTEM_TITLE", false, false),
            First => ("EVENTFIRST", true, true),
            Train => ("EVENTTRAIN", true, false),
            AfterTrain => ("EVENTEND", true, true),
            Ablup => ("SHOW_ABLUP_SELECT", false, true),
            Turnend => ("EVENTTURNEND", true, true),
            Shop => ("EVENTSHOP", true, false),
        }
    }

    /// 目标函数名（`BeginType.kt:31-37`）。
    pub fn target_function(self) -> &'static str {
        self.descriptor().0
    }

    /// 是否事件函数（`BeginType.kt:31-37` isEvent 列）。
    pub fn is_event(self) -> bool {
        self.descriptor().1
    }

    /// 缺失时是否 force 报错（`BeginType.kt:31-37` force 列）。
    pub fn force(self) -> bool {
        self.descriptor().2
    }

    /// `BEGIN <keyword>` 字符串入口（`ProcessState.SetBegin(string,bool)`，`ProcessState.cs:135-167`）。
    ///
    /// 大小写敏感；先 `trim()` 再匹配，错误文案用**原始** keyword（`BeginType.kt:67-76`）。
    // 锚：proc/BeginType.kt:67
    pub fn from_keyword(keyword: &str) -> Result<Self, BeginKeywordError> {
        let trimmed = keyword.trim();
        let bt = match trimmed {
            "SHOP" | "EVENTSHOP" => BeginType::Shop,
            "TRAIN" | "EVENTTRAIN" => BeginType::Train,
            "AFTERTRAIN" | "EVENTEND" => BeginType::AfterTrain,
            "ABLUP" | "SHOW_ABLUP_SELECT" => BeginType::Ablup,
            "TURNEND" | "EVENTTURNEND" => BeginType::Turnend,
            "FIRST" | "EVENTFIRST" => BeginType::First,
            "TITLE" | "SYSTEM_TITLE" => BeginType::Title,
            _ => return Err(BeginKeywordError(keyword.to_string())),
        };
        Ok(bt)
    }
}

/// 未识别 BEGIN 关键字错误（对应 Kotlin `CodeEE`，文案对齐 zhs 表形 `Lang.cs:3118`）。
// 锚：proc/BeginType.kt:75
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BeginKeywordError(pub String);

impl fmt::Display for BeginKeywordError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "BEGIN的关键字\"{}\"没有定义", self.0)
    }
}

impl std::error::Error for BeginKeywordError {}

/// 脚本行身份位的「函数键 → 单调 id」分配表（AUD-b5-linestamp）。
///
/// 原版 `Process.getCurrentLine`（EmueraConsole.cs:789-797）交出行对象引用、消费端只做相等
/// 比较；移植侧改为按首次见到顺序发单调 id（从 0 起、恒非负），token 取 `[id:32][pc:32]`，
/// 同一函数同一 pc 恒同值、换语句即变、不同函数不同 id。表按串内容查（不看 hash）。
/// 仅在 VM 线程调用（ADR-003），不加锁；生命周期挂运行时状态（Rust 侧后续挂 KernelExec 字段）。
// 锚：proc/LineIdentityIds.kt:24
#[derive(Default, Debug)]
pub struct LineIdentityIds {
    ids: HashMap<String, u32>,
    next: u32,
}

impl LineIdentityIds {
    pub fn new() -> Self {
        Self::default()
    }

    /// 取该函数键的稳定 id；首次见到时按顺序分配（恒非负）。
    // 锚：proc/LineIdentityIds.kt:31
    pub fn id_of(&mut self, key: &str) -> u32 {
        if let Some(&id) = self.ids.get(key) {
            return id;
        }
        let id = self.next;
        self.next += 1;
        self.ids.insert(key.to_string(), id);
        id
    }

    /// 打包身份位：高 32 位 = 函数 id，低 32 位 = pc；结果恒非负，避开 `-1` 未接线哨兵。
    // 锚：proc/LineIdentityIds.kt:46
    pub fn token_of(&mut self, key: &str, pc: i32) -> i64 {
        let id = self.id_of(key);
        ((id as i64) << 32) | ((pc as i64) & 0xFFFF_FFFF)
    }

    /// 已分配 id 的函数数（诊断/用例读数）。
    // 锚：proc/LineIdentityIds.kt:50
    pub fn size(&self) -> usize {
        self.ids.len()
    }
}

/// 函数帧离开方式（见 [`FunctionProbe`] outcome 语义：宿主层现只能给出 EXIT）。
// 锚：proc/FunctionProbe.kt:36
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum FunctionExitKind {
    /// 帧离开（正常返回 / 尾跳 / 异常 / _HALT / Unwind 在宿主层不可分辨，统一此值）。
    #[default]
    Exit,
}

/// 函数级观测口（DBG4 P3）：函数帧进入后 / 离开时由运行时在 VM 线程同步回调。
///
/// 生产路径缺省为 `None` = 零行为（先判空再整块跳过；null 路径零分配）。`meta` 可为 `None`
/// （无元数据的函数帧照样进出）。回调实现不得阻塞、不得抛；探针异常由运行时吞弃，不得反噬执行流。
// 锚：proc/FunctionProbe.kt:26
pub trait FunctionProbe {
    /// 函数帧进入后回调（实参绑定之后、被调函数第一条指令之前）。
    fn on_function_enter(&mut self, meta: Option<&FuncMeta>);

    /// 函数帧离开时回调；帧已弹出、变量层 leaveFunction 之后。
    fn on_function_exit(&mut self, _meta: Option<&FuncMeta>, _outcome: FunctionExitKind) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn system_state_codes_match_csharp_values_and_flags() {
        // 锚：proc/SystemStateCode.kt:13-63（数值一值不差）
        assert_eq!(SystemStateCode::TrainCallEventCom.code(), 131094);
        assert_eq!(SystemStateCode::ShopCallEventShop.code(), 196689);
        assert_eq!(SystemStateCode::Normal.code(), 262143);
        assert_eq!(SystemStateCode::FirstBegin.code(), 576);

        // 标志位按位或：Shop_Begin = 65536(CAN_SAVE) | 80。
        assert!(SystemStateCode::ShopBegin.can_save());
        assert!(!SystemStateCode::ShopBegin.can_begin());
        // Normal = 0x3FFFF 同时带两标志。
        assert!(SystemStateCode::Normal.can_save());
        assert!(SystemStateCode::Normal.can_begin());
        // 裸状态不带标志。
        assert!(!SystemStateCode::FirstBegin.can_save());
        assert!(!SystemStateCode::FirstBegin.can_begin());

        assert_eq!(SystemStateCode::of_code(131094), Some(SystemStateCode::TrainCallEventCom));
        assert_eq!(SystemStateCode::of_code(262143), Some(SystemStateCode::Normal));
        assert_eq!(SystemStateCode::of_code(999_999), None);
    }

    #[test]
    fn echo_input_mode_defaults_to_replica() {
        assert_eq!(EchoInputMode::default(), EchoInputMode::Replica);
        assert_eq!(EchoInputMode::Suppressed, EchoInputMode::Suppressed);
    }

    #[test]
    fn begin_type_maps_keywords_and_function_aliases() {
        // 锚：proc/BeginType.kt:31-37,67-76
        assert_eq!(BeginType::from_keyword("FIRST").unwrap(), BeginType::First);
        assert_eq!(BeginType::from_keyword("EVENTFIRST").unwrap(), BeginType::First);
        assert_eq!(BeginType::from_keyword("TITLE").unwrap(), BeginType::Title);
        assert_eq!(BeginType::from_keyword("SYSTEM_TITLE").unwrap(), BeginType::Title);
        assert_eq!(BeginType::from_keyword("  SHOP ").unwrap(), BeginType::Shop); // trim 超集
        assert_eq!(BeginType::from_keyword("EVENTSHOP").unwrap(), BeginType::Shop);

        // 大小写敏感（原版裸 string switch）：小写不匹配。
        assert!(BeginType::from_keyword("first").is_err());
        let err = BeginType::from_keyword("BOGUS").unwrap_err();
        assert_eq!(err.to_string(), "BEGIN的关键字\"BOGUS\"没有定义");

        // 表列：target / is_event / force。
        assert_eq!(BeginType::Title.target_function(), "SYSTEM_TITLE");
        assert!(!BeginType::Title.is_event());
        assert!(!BeginType::Title.force());
        assert!(BeginType::First.is_event());
        assert!(BeginType::First.force());
        assert!(!BeginType::Train.force());
        assert!(BeginType::AfterTrain.force());
        assert!(!BeginType::Ablup.is_event());
        assert!(BeginType::Ablup.force());
        assert!(BeginType::Turnend.is_event() && BeginType::Turnend.force());
        assert!(BeginType::Shop.is_event() && !BeginType::Shop.force());
    }

    #[test]
    fn line_identity_ids_are_monotonic_stable_and_non_negative() {
        let mut ids = LineIdentityIds::new();
        assert_eq!(ids.size(), 0);
        let t0 = ids.token_of("TITLE_MAIN", 10);
        let t0b = ids.token_of("TITLE_MAIN", 10);
        let t1 = ids.token_of("TITLE_MAIN", 11);
        let t2 = ids.token_of("TESTLIFE", 3);
        assert_eq!(t0, t0b, "同函数同 pc 恒同值");
        assert_ne!(t0, t1, "换语句即变");
        assert_ne!(t0, t2, "不同函数不同 id");
        assert!(t0 >= 0 && t1 >= 0 && t2 >= 0, "token 恒非负，避开 -1 哨兵");
        assert_eq!(ids.size(), 2);
        // 高 32 位 = 函数 id（TITLE_MAIN=0, TESTLIFE=1）。
        assert_eq!((t0 >> 32) as u32, 0);
        assert_eq!((t2 >> 32) as u32, 1);
        assert_eq!(t0 & 0xFFFF_FFFF, 10);
    }

    #[test]
    fn function_probe_trait_object_receives_enter_and_exit() {
        struct CountingProbe {
            enters: u32,
            exits: u32,
        }
        impl FunctionProbe for CountingProbe {
            fn on_function_enter(&mut self, _meta: Option<&FuncMeta>) {
                self.enters += 1;
            }
            fn on_function_exit(&mut self, _meta: Option<&FuncMeta>, _outcome: FunctionExitKind) {
                self.exits += 1;
            }
        }
        let mut probe = CountingProbe { enters: 0, exits: 0 };
        probe.on_function_enter(None);
        probe.on_function_exit(None, FunctionExitKind::Exit);
        assert_eq!(probe.enters, 1);
        assert_eq!(probe.exits, 1);
        // 生产路径以 `Box<dyn FunctionProbe>` 持有，验证 trait object 形状可编译可调用。
        let mut boxed: Box<dyn FunctionProbe> =
            Box::new(CountingProbe { enters: 0, exits: 0 });
        boxed.on_function_enter(None);
        boxed.on_function_exit(None, FunctionExitKind::Exit);
    }

    #[test]
    fn system_state_code_all_roundtrips_uniquely() {
        let mut codes = std::collections::HashSet::new();
        for &state in SystemStateCode::ALL {
            assert!(codes.insert(state.code()), "duplicate SystemStateCode value {state:?}");
            assert_eq!(SystemStateCode::of_code(state.code()), Some(state));
        }
        assert_eq!(codes.len(), SystemStateCode::ALL.len());
        assert_eq!(SystemStateCode::ALL.len(), 43);
        assert_eq!(SystemStateCode::of_code(999_999), None);
    }

    #[test]
    fn begin_type_descriptor_is_single_source_for_three_getters() {
        let expected = [
            (BeginType::Title, "SYSTEM_TITLE", false, false),
            (BeginType::First, "EVENTFIRST", true, true),
            (BeginType::Train, "EVENTTRAIN", true, false),
            (BeginType::AfterTrain, "EVENTEND", true, true),
            (BeginType::Ablup, "SHOW_ABLUP_SELECT", false, true),
            (BeginType::Turnend, "EVENTTURNEND", true, true),
            (BeginType::Shop, "EVENTSHOP", true, false),
        ];
        for (kind, target, event, force) in expected {
            assert_eq!(kind.target_function(), target);
            assert_eq!(kind.is_event(), event);
            assert_eq!(kind.force(), force);
        }
    }
}
