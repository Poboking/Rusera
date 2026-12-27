//! BEGIN 全状态机的显式状态图（`proc/SystemStateGraph.kt`）。
//!
//! 对应 C# `Process.cs:1995-2045` 的分派表 + `Process.cs:2105-2645` 各 handler。
//! 图只描述 handler 驱动的关系；脚本执行 `BEGIN <type>` 引起的跳转不在此图内
//! （那是 `ProcessState.Begin()` 行为，由 `BeginFlow.select` 处理）。
//!
//! 本模块为**声明式伴生图**：节点/迁移表在 Kotlin 源 `listOf(node(...))` 的 33 个节点基础上，
//! 补登记 Rust `BeginFlow` 已接管、但 Kotlin 图未列出的存档/读档入口与读档三态节点
//! （共 43 个，= `SystemStateCode::ALL` 基数，见 `graph_covers_every_system_state_code`），
//! `guard`/`evidence` 保留原版分支条件与 C#/Kotlin 行号锚。
//!
//! **权威边界（勿误读）**：
//! - 唯一在运行期使用的查询是 [`SystemStateGraph::entry_state_of`]（`BeginFlow::select` 解析
//!   `BEGIN <type>` 的入口态，对齐 Kotlin `BeginFlow.kt:750` 与 `ProcessState.cs:225-256`）；
//! - 真正执行的状态迁移与守卫在 `begin_flow.rs` 的 `step()` 分派及 `step_*` handler
//!   （Kotlin 侧同样只以本表做入口解析；表不是 dispatch oracle，不保证与每一步的瞬态写回逐条同构，
//!   例如脚本内 `BEGIN`/`DOTRAIN` 钩子与分步拆解出的自环）；
//! - `nodes()/node_of()/allowed_targets()/is_legal()/require_transition()` 是结构查询与测试口径；
//!   改动 `SystemStateCode` 或 `BeginFlow` handler 时必须同步本表（覆盖闸会红）。
// 锚：proc/SystemStateGraph.kt:45

use std::collections::HashMap;
use std::fmt;
use std::sync::LazyLock;

use crate::{BeginType, SystemStateCode};

/// 一条 handler 内可能写入的下一状态（`proc/SystemStateGraph.kt:17`）。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct StateTransition {
    pub to: SystemStateCode,
    /// 触发该迁移的条件（原版代码里的 if/分支）。
    pub guard: &'static str,
    pub evidence: &'static str,
}

/// 状态节点（`proc/SystemStateGraph.kt:24`）。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct StateNode {
    pub state: SystemStateCode,
    /// 原版 handler 方法名（`systemProcessDictionary` 的值）。
    pub handler: &'static str,
    pub enter: &'static str,
    pub exit: &'static str,
    pub transitions: &'static [StateTransition],
    /// 无合法出口时的原版失败语义。
    pub failure: &'static str,
    pub evidence: &'static str,
}

/// 非法状态迁移（测试与 `SystemStateGraph::require_transition` 用，`proc/SystemStateGraph.kt:37`）。
#[derive(Debug, Clone)]
pub struct IllegalSystemTransition {
    pub from: SystemStateCode,
    pub to: SystemStateCode,
    pub allowed: Vec<SystemStateCode>,
}

impl fmt::Display for IllegalSystemTransition {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "非法系统状态迁移 {:?} -> {:?}；允许：{:?}",
            self.from, self.to, self.allowed
        )
    }
}

impl std::error::Error for IllegalSystemTransition {}

/// 节点表（逐节点对齐 `SystemStateGraph.kt:83-381`）。
const NODES: &[StateNode] = &[
    // ---- 标题 / 新游戏 ----
    StateNode {
        state: SystemStateCode::TitleBegin,
        handler: "beginTitle",
        enter: "BEGIN TITLE 或启动完成（Process.cs:346 / :484）",
        exit: "SYSTEM_TITLE 被调用 → Normal；缺失 → 画默认标题后进 Openning",
        transitions: &[
            StateTransition { to: SystemStateCode::Normal, guard: "callFunction(\"SYSTEM_TITLE\", force=false) == true", evidence: "Process.cs:2136-2140" },
            StateTransition { to: SystemStateCode::Openning, guard: "SYSTEM_TITLE 缺失 → openingInput()", evidence: "Process.cs:2141-2165" },
            StateTransition { to: SystemStateCode::TitleBegin, guard: "isCTrain && ClearCommands() → 直接返回", evidence: "Process.cs:2107-2110" },
        ],
        failure: "无（SYSTEM_TITLE 缺失不是错误，由宿主画默认标题）",
        evidence: "Process.cs:2105-2159",
    },
    StateNode {
        state: SystemStateCode::Openning,
        handler: "endOpenning",
        enter: "openingInput() 已设置 WaitInput（Process.cs:2161-2165）",
        exit: "systemResult 0 → First_Begin；1 → 读档；其他 → 重新等输入",
        transitions: &[
            StateTransition { to: SystemStateCode::FirstBegin, guard: "systemResult == 0", evidence: "Process.cs:2169-2180" },
            StateTransition { to: SystemStateCode::OpenningTitleLoadgame, guard: "systemResult == 1 且 TITLE_LOADGAME 存在", evidence: "Process.cs:2181-2186" },
            StateTransition { to: SystemStateCode::LoadGameOpenningBegin, guard: "systemResult == 1 且 TITLE_LOADGAME 缺失", evidence: "Process.cs:2187-2190" },
            StateTransition { to: SystemStateCode::Openning, guard: "systemResult 非 0/1 → 重新等输入", evidence: "Process.cs:2192-2198" },
        ],
        failure: "无效值：deleteLine(1) + 临时行 + 重新等输入（不是异常）",
        evidence: "Process.cs:2167-2199",
    },
    StateNode {
        state: SystemStateCode::FirstBegin,
        handler: "beginFirst",
        enter: "Openning(systemResult=0) 或脚本 BEGIN FIRST",
        exit: "先置 Normal，再派发 EVENTFIRST（force=true）",
        transitions: &[
            StateTransition { to: SystemStateCode::Normal, guard: "始终（置状态发生在调用之前）", evidence: "Process.cs:2203" },
        ],
        failure: "EVENTFIRST 缺失 → CodeEE FuncIsNotFound（force 语义，Process.cs:2207）",
        evidence: "Process.cs:2201-2209",
    },
    StateNode {
        state: SystemStateCode::OpenningTitleLoadgame,
        handler: "endTitleLoadgame",
        enter: "TITLE_LOADGAME 函数返回",
        exit: "无条件回到标题",
        transitions: &[
            StateTransition { to: SystemStateCode::TitleBegin, guard: "无条件", evidence: "Process.cs:2213" },
        ],
        failure: "无",
        evidence: "Process.cs:2211-2214",
    },
    StateNode {
        state: SystemStateCode::LoadGameOpenningBegin,
        handler: "beginLoadGameOpening",
        enter: "TITLE_LOADGAME 缺失时的读档界面",
        exit: "进入读档输入等待",
        transitions: &[
            StateTransition { to: SystemStateCode::LoadGameOpenningWaitInput, guard: "读档界面已显示", evidence: "Process.cs:2757-2814" },
        ],
        failure: "宿主无读档界面 → 阻塞（BOOT-2 不实现）",
        evidence: "Process.cs:2189 / Process.cs:2699-2704",
    },
    // LoadGameOpenning_WaitInput 的 handler 体属 M4 存档层；本节点只补图闭包。
    StateNode {
        state: SystemStateCode::LoadGameOpenningWaitInput,
        handler: "loadGameWaitInput",
        enter: "printSaveDataText() 末尾 setWaitInput 后（Process.cs:2802-2814）",
        exit: "宿主选定存档 → 载入流程（BOOT-2 未接管）",
        transitions: &[],
        failure: "宿主能力缺失 → 阻塞（不是原版错误路径）",
        evidence: "Process.cs:2817-2945 邻域",
    },

    // ---- 训练（回合主循环）----
    StateNode {
        state: SystemStateCode::TrainBegin,
        handler: "beginTrain",
        enter: "BEGIN TRAIN 或读档后 BEGIN TRAIN",
        exit: "重置训练状态 → Train_CallEventTrain → 派发 EVENTTRAIN（force=false）",
        transitions: &[
            StateTransition { to: SystemStateCode::TrainCallEventTrain, guard: "始终", evidence: "Process.cs:2219" },
        ],
        failure: "EVENTTRAIN 缺失不是错误：下一状态 handler 直接走 endCallEventTrain",
        evidence: "Process.cs:2216-2224",
    },
    StateNode {
        state: SystemStateCode::TrainCallEventTrain,
        handler: "endCallEventTrain",
        enter: "EVENTTRAIN 返回 / 缺失",
        exit: "NEXTCOM>=0 → Train_CallEventCom；否则 → SHOW_STATUS(force) → Train_CallShowStatus",
        transitions: &[
            StateTransition { to: SystemStateCode::TrainCallEventCom, guard: "NEXTCOM >= 0", evidence: "Process.cs:2228-2234" },
            StateTransition { to: SystemStateCode::TrainCallShowStatus, guard: "NEXTCOM < 0", evidence: "Process.cs:2240-2241" },
        ],
        failure: "SHOW_STATUS 缺失 → CodeEE（force=true，Process.cs:2240）",
        evidence: "Process.cs:2226-2242",
    },
    StateNode {
        state: SystemStateCode::TrainCallShowStatus,
        handler: "endCallShowStatus",
        enter: "SHOW_STATUS 返回",
        exit: "清空 comAble / lastCalledComable / printComCount → Train_CallComAbleXX",
        transitions: &[
            StateTransition { to: SystemStateCode::TrainCallComAbleXX, guard: "无条件", evidence: "Process.cs:2246-2254" },
        ],
        failure: "无",
        evidence: "Process.cs:2244-2255",
    },
    StateNode {
        state: SystemStateCode::TrainCallComAbleXX,
        handler: "endCallComAbleXX",
        enter: "comAble 清空后 / 每个 COM_ABLE<n> 返回后",
        exit: "逐个 COM_ABLE<n>；遍历完 → SHOW_USERCOM(force) → Train_CallShowUserCom",
        transitions: &[
            StateTransition { to: SystemStateCode::TrainCallComAbleXX, guard: "当前 COM_ABLE<n> 存在并已调用", evidence: "Process.cs:2309-2310" },
            StateTransition { to: SystemStateCode::TrainCallShowUserCom, guard: "TrainName 遍历完", evidence: "Process.cs:2312-2318" },
        ],
        failure: "SHOW_USERCOM 缺失 → CodeEE（force=true，Process.cs:2317）",
        evidence: "Process.cs:2263-2319",
    },
    StateNode {
        state: SystemStateCode::TrainCallShowUserCom,
        handler: "endCallShowUserCom",
        enter: "SHOW_USERCOM 返回",
        exit: "非 CTrain → Train_WaitInput；CTrain 且还有指令 → trainWaitInput",
        transitions: &[
            StateTransition { to: SystemStateCode::TrainWaitInput, guard: "!isCTrain", evidence: "Process.cs:2328-2332" },
            StateTransition { to: SystemStateCode::TrainCallEventCom, guard: "isCTrain 且 count < coms.Count", evidence: "Process.cs:2333-2338" },
        ],
        failure: "无（等输入）",
        evidence: "Process.cs:2321-2339",
    },
    StateNode {
        state: SystemStateCode::TrainWaitInput,
        handler: "trainWaitInput",
        enter: "用户指令选择完成",
        exit: "有效指令 → SELECTCOM + callEventCom；否则 USERCOM(force)",
        transitions: &[
            StateTransition { to: SystemStateCode::TrainCallEventCom, guard: "选中了可执行指令", evidence: "Process.cs:2362-2366" },
            StateTransition { to: SystemStateCode::TrainCallEventComEnd, guard: "未选中有效指令", evidence: "Process.cs:2372-2374" },
        ],
        failure: "USERCOM 缺失 → CodeEE（force=true，Process.cs:2374）",
        evidence: "Process.cs:2341-2375",
    },
    StateNode {
        state: SystemStateCode::TrainCallEventCom,
        handler: "endEventCom",
        enter: "callEventCom()/endCallEventTrain 后派发 EVENTCOM（force=false）",
        exit: "EVENTCOM 返回或缺失 → COM{SELECTCOM}(force) → Train_CallComXX",
        transitions: &[
            StateTransition { to: SystemStateCode::TrainCallComXX, guard: "始终", evidence: "Process.cs:2396-2399" },
        ],
        failure: "COM{SELECTCOM} 缺失 → CodeEE（force=true，Process.cs:2399）",
        evidence: "Process.cs:2384-2400",
    },
    StateNode {
        state: SystemStateCode::TrainCallComXX,
        handler: "endCallComXX",
        enter: "COM<n> 返回",
        exit: "RESULT==0 → Train_CallEventComEnd；否则 SOURCE_CHECK(force) → Train_CallSourceCheck",
        transitions: &[
            StateTransition { to: SystemStateCode::TrainCallEventComEnd, guard: "RESULT == 0", evidence: "Process.cs:2404-2407" },
            StateTransition { to: SystemStateCode::TrainCallSourceCheck, guard: "RESULT != 0", evidence: "Process.cs:2409-2410" },
        ],
        failure: "SOURCE_CHECK 缺失 → CodeEE（force=true，Process.cs:2410）",
        evidence: "Process.cs:2402-2411",
    },
    StateNode {
        state: SystemStateCode::TrainCallSourceCheck,
        handler: "endCallSourceCheck",
        enter: "SOURCE_CHECK 返回",
        exit: "UpdateAfterSourceCheck → EVENTCOMEND(force=false) → Train_CallEventComEnd",
        transitions: &[
            StateTransition { to: SystemStateCode::TrainCallEventComEnd, guard: "始终", evidence: "Process.cs:2416-2420" },
        ],
        failure: "EVENTCOMEND 缺失不是错误，直接 endCallEventComEnd",
        evidence: "Process.cs:2413-2422",
    },
    StateNode {
        state: SystemStateCode::TrainCallEventComEnd,
        handler: "endCallEventComEnd",
        enter: "EVENTCOMEND 返回 / COM 链结束",
        exit: "①临时行校验失败 → Train_CallShowUserCom；②AUTO_SAVE==\"前\" → 内联自动存档链；③CALLTRAIN 队列耗尽 → CALLTRAINEND(force=false)，否则回 endCallEventTrain",
        transitions: &[
            StateTransition { to: SystemStateCode::TrainCallShowUserCom, guard: "LastLineIsTemporary && !isCTrain && needCheck（末行空临时行先删 2 逻辑行 + 画无效值临时行）", evidence: "Process.cs:2426-2436" },
            StateTransition { to: SystemStateCode::TrainCallEventTrain, guard: "否则 → endCallEventTrain（本移植的一步拆分）", evidence: "Process.cs:2449-2455" },
            StateTransition { to: SystemStateCode::TrainCallEventCom, guard: "endCallEventTrain 且 NEXTCOM >= 0", evidence: "Process.cs:2455 → 2228-2234" },
            StateTransition { to: SystemStateCode::TrainCallShowStatus, guard: "endCallEventTrain 且 NEXTCOM < 0", evidence: "Process.cs:2455 → 2240-2241" },
        ],
        failure: "宿主缺 saveTo（「前」档）→ BLOCKED，不伪造成败（移植侧扩展）",
        evidence: "Process.cs:2424-2456（「前」分支出自裁定报告引新版 :1849-1891，TODO(verify)）",
    },
    StateNode {
        state: SystemStateCode::TrainDoTrain,
        handler: "doTrain",
        enter: "DOTRAIN 指令（仅 Train_CallEventTrain/ShowUserCom/EventComEnd 允许，Process.cs:1934）",
        exit: "SELECTCOM = doTrainSelectCom → callEventCom",
        transitions: &[
            StateTransition { to: SystemStateCode::TrainCallEventCom, guard: "无条件", evidence: "Process.cs:2379-2381" },
        ],
        failure: "非法状态 → CodeEE CanNotUseDotrainHere（Process.cs:1936-1937）",
        evidence: "Process.cs:2377-2382",
    },

    // ---- 训练后 / 能力提升 / 回合结束 ----
    StateNode {
        state: SystemStateCode::AfterTrainBegin,
        handler: "beginAfterTrain",
        enter: "BEGIN AFTERTRAIN",
        exit: "置 Normal → EVENTEND(force=true)",
        transitions: &[
            StateTransition { to: SystemStateCode::Normal, guard: "始终", evidence: "Process.cs:2463-2464" },
        ],
        failure: "EVENTEND 缺失 → CodeEE（force=true，Process.cs:2464）",
        evidence: "Process.cs:2458-2466",
    },
    StateNode {
        state: SystemStateCode::AblupBegin,
        handler: "beginAblup",
        enter: "BEGIN ABLUP",
        exit: "Ablup_CallShowJuel → SHOW_JUEL(force)",
        transitions: &[
            StateTransition { to: SystemStateCode::AblupCallShowJuel, guard: "始终", evidence: "Process.cs:2473-2474" },
        ],
        failure: "SHOW_JUEL 缺失 → CodeEE（force=true，Process.cs:2474）",
        evidence: "Process.cs:2468-2476",
    },
    StateNode {
        state: SystemStateCode::AblupCallShowJuel,
        handler: "endCallShowJuel",
        enter: "SHOW_JUEL 返回",
        exit: "Ablup_CallShowAblupSelect → SHOW_ABLUP_SELECT(force)",
        transitions: &[
            StateTransition { to: SystemStateCode::AblupCallShowAblupSelect, guard: "始终", evidence: "Process.cs:2480-2481" },
        ],
        failure: "SHOW_ABLUP_SELECT 缺失 → CodeEE（force=true，Process.cs:2481）",
        evidence: "Process.cs:2478-2482",
    },
    StateNode {
        state: SystemStateCode::AblupCallShowAblupSelect,
        handler: "endCallShowAblupSelect",
        enter: "SHOW_ABLUP_SELECT 返回",
        exit: "setWaitInput → Ablup_WaitInput",
        transitions: &[
            StateTransition { to: SystemStateCode::AblupWaitInput, guard: "始终", evidence: "Process.cs:2486-2487" },
        ],
        failure: "无（等输入）",
        evidence: "Process.cs:2484-2488",
    },
    StateNode {
        state: SystemStateCode::AblupWaitInput,
        handler: "ablupWaitInput",
        enter: "能力提升选择完成",
        exit: "0..99 → ABLUP{n}(force=false)；其他 → USERABLUP(force=true)",
        transitions: &[
            StateTransition { to: SystemStateCode::AblupCallAblupXX, guard: "systemResult 0..99 或 USERABLUP 分支", evidence: "Process.cs:2494-2508" },
            StateTransition { to: SystemStateCode::AblupWaitInput, guard: "ABLUP{n} 缺失 → 清行后重新等输入", evidence: "Process.cs:2496-2502" },
        ],
        failure: "ABLUP{n} 缺失不是错误：清行 + 重新等输入（Process.cs:2496-2502）",
        evidence: "Process.cs:2490-2510",
    },
    StateNode {
        state: SystemStateCode::AblupCallAblupXX,
        handler: "endCallAblupXX",
        enter: "ABLUP{n} / USERABLUP 返回",
        exit: "临时行 → 重新显示选择；否则 beginAblup()",
        transitions: &[
            StateTransition { to: SystemStateCode::AblupCallShowAblupSelect, guard: "LastLineIsTemporary", evidence: "Process.cs:2514-2523" },
            StateTransition { to: SystemStateCode::AblupBegin, guard: "否则", evidence: "Process.cs:2526" },
        ],
        failure: "无",
        evidence: "Process.cs:2512-2528",
    },
    StateNode {
        state: SystemStateCode::TurnendBegin,
        handler: "beginTurnend",
        enter: "BEGIN TURNEND",
        exit: "EVENTTURNEND(force=true) → Normal（状态写在调用之后）",
        transitions: &[
            StateTransition { to: SystemStateCode::Normal, guard: "始终", evidence: "Process.cs:2535-2536" },
        ],
        failure: "EVENTTURNEND 缺失 → CodeEE（force=true，Process.cs:2535）",
        evidence: "Process.cs:2530-2538",
    },

    // ---- 商店 / 自动存档 ----
    StateNode {
        state: SystemStateCode::ShopBegin,
        handler: "beginShop",
        enter: "BEGIN SHOP（calledWhenNormal 记录来源状态，Process.cs:227-236）",
        exit: "Shop_CallEventShop → EVENTSHOP(force=false)",
        transitions: &[
            StateTransition { to: SystemStateCode::ShopCallEventShop, guard: "始终", evidence: "Process.cs:2545-2549" },
        ],
        failure: "EVENTSHOP 缺失不是错误：下一状态 handler 走 endCallEventShop",
        evidence: "Process.cs:2540-2551",
    },
    StateNode {
        state: SystemStateCode::ShopCallEventShop,
        handler: "endCallEventShop",
        enter: "EVENTSHOP 返回 / 缺失",
        exit: "saveTarget>=0 → 不重复进 AUTO_SAVE；AutoSave 开启且 calledWhenNormal → beginAutoSave；否则复位 saveTarget=-1 → AutoSave_Skipped",
        transitions: &[
            StateTransition { to: SystemStateCode::AutoSaveCallUniqueAutosave, guard: "SYSTEM_AUTOSAVE 存在", evidence: "Process.cs:2565-2571" },
            StateTransition { to: SystemStateCode::AutoSaveCallSaveInfo, guard: "SYSTEM_AUTOSAVE 缺失且 SAVEINFO 存在", evidence: "Process.cs:2572-2578" },
            StateTransition { to: SystemStateCode::AutoSaveSkipped, guard: "AutoSave 关闭 / calledWhenNormal=false", evidence: "Process.cs:2561" },
            StateTransition { to: SystemStateCode::ShopCallShowShop, guard: "闸命中 / SAVEINFO 缺失当场收口", evidence: "Process.cs:1656-1659(报告引新版) / :2576-2577 / :2594-2600" },
        ],
        failure: "存档失败不在此状态报（见 AutoSave_CallSaveInfo 的 endAutoSaveCallSaveInfo）",
        evidence: "Process.cs:2553-2563 + :2565-2579",
    },
    StateNode {
        state: SystemStateCode::AutoSaveCallSaveInfo,
        handler: "endAutoSaveCallSaveInfo",
        enter: "SAVEINFO 返回 / beginAutoSave 当场直调（SAVEINFO 缺失）",
        exit: "saveTarget==99 ⇒ host.saveTo(99, SAVEDATA_TEXT)；失败 ⇒ 两行报错 + ReadAnyKey；无论成败复位 saveTarget=-1 后 endAutoSave()",
        transitions: &[
            StateTransition { to: SystemStateCode::ShopCallShowShop, guard: "!state.isBegun", evidence: "Process.cs:2589 → 2594-2600" },
            StateTransition { to: SystemStateCode::ShopBegin, guard: "state.isBegun（挂起的 BEGIN）", evidence: "Process.cs:2589 → 2594-2598" },
        ],
        failure: "SHOW_SHOP 缺失 → CodeEE（force=true，Process.cs:2600）；宿主缺 saveTo → BLOCKED（移植侧扩展，不伪造）",
        evidence: "Process.cs:2581-2601",
    },
    StateNode {
        state: SystemStateCode::AutoSaveCallUniqueAutosave,
        handler: "endAutoSave",
        enter: "SYSTEM_AUTOSAVE 返回（该函数自管实存，注册表 :2032 直挂裸 endAutoSave）",
        exit: "同 endAutoSaveCallSaveInfo 的收口半边（isBegun → BEGIN；否则 SHOW_SHOP）",
        transitions: &[
            StateTransition { to: SystemStateCode::ShopCallShowShop, guard: "!state.isBegun", evidence: "Process.cs:2594-2600" },
            StateTransition { to: SystemStateCode::ShopBegin, guard: "state.isBegun", evidence: "Process.cs:2594-2598" },
        ],
        failure: "SHOW_SHOP 缺失 → CodeEE（force=true）",
        evidence: "Process.cs:2032 / :2592-2601",
    },
    StateNode {
        state: SystemStateCode::AutoSaveSkipped,
        handler: "(无)",
        enter: "endCallEventShop 直接赋值（不是 runSystemProc 的入口）",
        exit: "立即调用 endAutoSaveCallSaveInfo()（Process.cs:2561-2562）；saveTarget 已复位 -1 ⇒ :2583 判据不成立、不触实档",
        transitions: &[
            StateTransition { to: SystemStateCode::ShopCallShowShop, guard: "!state.isBegun", evidence: "Process.cs:2594-2600" },
            StateTransition { to: SystemStateCode::ShopBegin, guard: "state.isBegun", evidence: "Process.cs:2594-2598" },
        ],
        failure: "同 AutoSave_CallSaveInfo",
        evidence: "Process.cs:2555 / :2561-2562",
    },
    StateNode {
        state: SystemStateCode::ShopCallShowShop,
        handler: "endCallShowShop",
        enter: "SHOW_SHOP 返回",
        exit: "setWaitInput → Shop_WaitInput",
        transitions: &[
            StateTransition { to: SystemStateCode::ShopWaitInput, guard: "始终", evidence: "Process.cs:2605-2606" },
        ],
        failure: "无（等输入）",
        evidence: "Process.cs:2603-2607",
    },
    StateNode {
        state: SystemStateCode::ShopWaitInput,
        handler: "shopWaitInput",
        enter: "商店选择完成",
        exit: "有效购买/用户商品 → Shop_CallEventBuy；无效 → endCallShowShop 回本状态重等输入（不重跑 SHOW_SHOP）",
        transitions: &[
            StateTransition { to: SystemStateCode::ShopCallEventBuy, guard: "ItemSales && BuyItem 或 USERSHOP 分支", evidence: "Process.cs:2611-2639" },
            StateTransition { to: SystemStateCode::ShopWaitInput, guard: "购买失败/库存不足 → endCallShowShop()", evidence: "Process.cs:2632 / :2603-2607" },
        ],
        failure: "无（无效值只打印临时行，Process.cs:2624-2632）",
        evidence: "Process.cs:2609-2640",
    },
    StateNode {
        state: SystemStateCode::ShopCallEventBuy,
        handler: "endCallEventBuy",
        enter: "EVENTBUY 返回 / 缺失",
        exit: "临时行 → 重显商店；否则 endAutoSave()",
        transitions: &[
            StateTransition { to: SystemStateCode::ShopCallShowShop, guard: "LastLineIsTemporary", evidence: "Process.cs:2644-2653" },
            StateTransition { to: SystemStateCode::AutoSaveSkipped, guard: "否则 → endAutoSave()", evidence: "Process.cs:2656" },
        ],
        failure: "无",
        evidence: "Process.cs:2642-2658",
    },

    // ---- 常态 ----
    StateNode {
        state: SystemStateCode::Normal,
        handler: "endNormal",
        enter: "SYSTEM_TITLE / EVENTFIRST / EVENTEND / EVENTTURNEND 后",
        exit: "无：脚本函数栈空即视为“预期之外的脚本结束”",
        transitions: &[],
        failure: "CodeEE UnexpectedScriptEnd（Process.cs:2959-2962）",
        evidence: "Process.cs:2039 / Process.cs:2959-2962",
    },
    // ---- 存档/读档界面与读档三态（Rust BeginFlow 已接管；Kotlin 声明图未列的补全节点）----
    StateNode {
        state: SystemStateCode::SaveGameBegin,
        handler: "beginSaveGame",
        enter: "BEGIN SAVEGAME / 脚本置态（BeginFlow.kt:2234-2263）",
        exit: "打印单行问句 + 宿主槽位列表 → SaveGameWaitInput，等待槽位输入",
        transitions: &[
            StateTransition { to: SystemStateCode::SaveGameWaitInput, guard: "始终（setWaitInput，Process.cs:2802）", evidence: "Process.cs:2685-2690 / :2757-2815" },
        ],
        failure: "无（交宿主等待输入；宿主缺输入面时本移植落 AwaitInput/HOST_INPUT）",
        evidence: "Process.cs:2685-2690 / :2757-2815；BeginFlow.kt:2234-2263",
    },
    StateNode {
        state: SystemStateCode::LoadGameBegin,
        handler: "beginLoadGame",
        enter: "BEGIN LOADGAME / 脚本置态（BeginFlow.kt:2234-2263）",
        exit: "打印单行问句 + 宿主槽位列表 → LoadGameWaitInput，等待槽位输入",
        transitions: &[
            StateTransition { to: SystemStateCode::LoadGameWaitInput, guard: "始终（setWaitInput，Process.cs:2802）", evidence: "Process.cs:2692-2697 / :2757-2815" },
        ],
        failure: "无（交宿主等待输入）",
        evidence: "Process.cs:2692-2697 / :2757-2815；BeginFlow.kt:2234-2263",
    },
    StateNode {
        state: SystemStateCode::SaveGameWaitInput,
        handler: "saveGameWaitInput",
        enter: "SaveGameBegin 打印槽位后",
        exit: "槽位选择四段 handler 需宿主 dataIsAvailable/page/saveTarget；BOOT-2 未接管",
        transitions: &[
            StateTransition { to: SystemStateCode::SaveGameWaitInput, guard: "Rust BOOT-2：blocked_not_implemented 自环（不改状态）", evidence: "BeginFlow.kt:2221-2225；Process.cs:2790-2815" },
        ],
        failure: "BLOCKED（NotImplemented）",
        evidence: "BeginFlow.kt:2221-2225；Process.cs:2790-2815",
    },
    StateNode {
        state: SystemStateCode::SaveGameWaitInputOverwrite,
        handler: "saveGameWaitInputOverwrite",
        enter: "SaveGameWaitInput 选定已有槽位后的覆写确认（Process.cs:2790-2815）",
        exit: "BOOT-2 未接管（需宿主槽位/页面状态）",
        transitions: &[
            StateTransition { to: SystemStateCode::SaveGameWaitInputOverwrite, guard: "Rust BOOT-2：blocked_not_implemented 自环（不改状态）", evidence: "BeginFlow.kt:2221-2225；Process.cs:2790-2815" },
        ],
        failure: "BLOCKED（NotImplemented）",
        evidence: "BeginFlow.kt:2221-2225；Process.cs:2790-2815",
    },
    StateNode {
        state: SystemStateCode::SaveGameCallSaveInfo,
        handler: "endCallSaveInfo",
        enter: "保存槽位确认后调 SAVEINFO（Process.cs:2790-2815）",
        exit: "BOOT-2 未接管（需宿主槽位/页面状态）",
        transitions: &[
            StateTransition { to: SystemStateCode::SaveGameCallSaveInfo, guard: "Rust BOOT-2：blocked_not_implemented 自环（不改状态）", evidence: "BeginFlow.kt:2221-2225；Process.cs:2790-2815" },
        ],
        failure: "BLOCKED（NotImplemented）",
        evidence: "BeginFlow.kt:2221-2225；Process.cs:2790-2815",
    },
    StateNode {
        state: SystemStateCode::LoadGameWaitInput,
        handler: "loadGameWaitInput",
        enter: "LoadGameBegin 打印槽位后",
        exit: "槽位选择/读档 apply 需宿主 dataIsAvailable/page/saveTarget；BOOT-2 未接管",
        transitions: &[
            StateTransition { to: SystemStateCode::LoadGameWaitInput, guard: "Rust BOOT-2：blocked_not_implemented 自环（不改状态）", evidence: "BeginFlow.kt:2221-2225；Process.cs:2790-2815" },
        ],
        failure: "BLOCKED（NotImplemented）",
        evidence: "BeginFlow.kt:2221-2225；Process.cs:2790-2815",
    },
    StateNode {
        state: SystemStateCode::SystemReloaderb,
        handler: "systemReloaderb",
        enter: "读档后系统重载（Process.cs:2699-2704 一带的 reload 入口）",
        exit: "BOOT-2 未接管（需宿主读档/重载编排）",
        transitions: &[
            StateTransition { to: SystemStateCode::SystemReloaderb, guard: "Rust BOOT-2：blocked_not_implemented 自环（不改状态）", evidence: "BeginFlow.kt:2221-2225；Process.cs:2790-2815" },
        ],
        failure: "BLOCKED（NotImplemented）",
        evidence: "BeginFlow.kt:2221-2225；Process.cs:2790-2815",
    },
    StateNode {
        state: SystemStateCode::LoadDataDataLoaded,
        handler: "beginDataLoaded",
        enter: "LOADDATA 成功后原版把 state 置 LoadData_DataLoaded（BeginFlow.kt:789）",
        exit: "进 LoadData_CallSystemLoad 调 SYSTEM_LOADEND",
        transitions: &[
            StateTransition { to: SystemStateCode::LoadDataCallSystemLoad, guard: "始终", evidence: "Process.cs:2660-2667" },
        ],
        failure: "无（脚本调用失败按 NotCalled 报告，不吞）",
        evidence: "Process.cs:2660-2667；BeginFlow.kt:2140-2149",
    },
    StateNode {
        state: SystemStateCode::LoadDataCallSystemLoad,
        handler: "endSystemLoad",
        enter: "beginDataLoaded 调 SYSTEM_LOADEND 后",
        exit: "卸临时载入图片名表 → 进 LoadData_CallEventLoad 调 EVENTLOAD",
        transitions: &[
            StateTransition { to: SystemStateCode::LoadDataCallEventLoad, guard: "始终", evidence: "Process.cs:2669-2678" },
        ],
        failure: "无",
        evidence: "Process.cs:2669-2678；BeginFlow.kt:2158-2169",
    },
    StateNode {
        state: SystemStateCode::LoadDataCallEventLoad,
        handler: "endEventLoad",
        enter: "endSystemLoad 调 EVENTLOAD 后",
        exit: "发 onSaveLoaded → endAutoSave：!isBegun → SHOP；isBegun → 本态等下一步消费挂起 BEGIN",
        transitions: &[
            StateTransition { to: SystemStateCode::LoadDataCallEventLoad, guard: "state.isBegun（endAutoSave 不切态，下一步 begin_at_script_return 重入）", evidence: "Process.cs:2680-2683 / :2592-2601" },
            StateTransition { to: SystemStateCode::ShopCallShowShop, guard: "!state.isBegun → SHOW_SHOP", evidence: "Process.cs:2680-2683 / :2592-2601" },
        ],
        failure: "SHOW_SHOP 缺失 → NotCalled（不伪造已展示）",
        evidence: "Process.cs:2680-2683 / :2592-2601；BeginFlow.kt:2178-2184",
    },
];

/// 节点索引表（`SystemStateGraph.kt:383` associateBy）。初始化期校验所有迁移目标已登记
/// （对应 Kotlin `init { require(nodes.containsKey(tr.to)) }`，`:385-392`）。
static NODE_MAP: LazyLock<HashMap<SystemStateCode, StateNode>> = LazyLock::new(|| {
    let mut map = HashMap::new();
    for node in NODES {
        map.insert(node.state, *node);
    }
    for node in NODES {
        for tr in node.transitions {
            assert!(
                map.contains_key(&tr.to),
                "状态图引用了未登记的状态 {:?}（来自 {:?}）",
                tr.to,
                node.state
            );
        }
    }
    map
});

/// BEGIN 全状态机显式状态图（`proc/SystemStateGraph.kt:45`）。
pub struct SystemStateGraph;

impl SystemStateGraph {
    /// `ProcessState.Begin(BeginType)` 的初始状态（`ProcessState.cs:225-256`，`SystemStateGraph.kt:48`）。
    pub fn entry_state_of(type_: BeginType) -> SystemStateCode {
        use BeginType::*;
        match type_ {
            Shop => SystemStateCode::ShopBegin,
            Train => SystemStateCode::TrainBegin,
            AfterTrain => SystemStateCode::AfterTrainBegin,
            Ablup => SystemStateCode::AblupBegin,
            Turnend => SystemStateCode::TurnendBegin,
            First => SystemStateCode::FirstBegin,
            Title => SystemStateCode::TitleBegin,
        }
    }

    /// 全部节点（`SystemStateGraph.kt:383`）。
    pub fn nodes() -> &'static HashMap<SystemStateCode, StateNode> {
        &NODE_MAP
    }

    /// 节点查询；未登记返回 `None`（Kotlin `nodeOf` 对缺失抛 `error`，见 [`Self::require_node`]）。
    pub fn node_of(state: SystemStateCode) -> Option<&'static StateNode> {
        NODE_MAP.get(&state)
    }

    /// 节点查询；缺失即 panic（对齐 `SystemStateGraph.kt:395-396`）。
    pub fn require_node(state: SystemStateCode) -> &'static StateNode {
        NODE_MAP
            .get(&state)
            .unwrap_or_else(|| panic!("状态 {:?} 不在 BEGIN 状态图内（BOOT-2 未接管）", state))
    }

    /// 该状态的全部合法迁移目标（`SystemStateGraph.kt:398-400`）。
    pub fn allowed_targets(state: SystemStateCode) -> Vec<SystemStateCode> {
        NODE_MAP
            .get(&state)
            .map(|n| n.transitions.iter().map(|t| t.to).collect())
            .unwrap_or_default()
    }

    /// 迁移是否合法（`SystemStateGraph.kt:401-402`）。
    pub fn is_legal(from: SystemStateCode, to: SystemStateCode) -> bool {
        NODE_MAP
            .get(&from)
            .map(|n| n.transitions.iter().any(|t| t.to == to))
            .unwrap_or(false)
    }

    /// 测试/断言用：非法迁移返回 [`IllegalSystemTransition`]（`SystemStateGraph.kt:405-407`）。
    pub fn require_transition(
        from: SystemStateCode,
        to: SystemStateCode,
    ) -> Result<(), IllegalSystemTransition> {
        if Self::is_legal(from, to) {
            Ok(())
        } else {
            Err(IllegalSystemTransition {
                from,
                to,
                allowed: Self::allowed_targets(from),
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entry_state_matches_begin_type_table() {
        // 锚：proc/SystemStateGraph.kt:48-56
        assert_eq!(SystemStateGraph::entry_state_of(BeginType::Shop), SystemStateCode::ShopBegin);
        assert_eq!(SystemStateGraph::entry_state_of(BeginType::Train), SystemStateCode::TrainBegin);
        assert_eq!(SystemStateGraph::entry_state_of(BeginType::AfterTrain), SystemStateCode::AfterTrainBegin);
        assert_eq!(SystemStateGraph::entry_state_of(BeginType::Ablup), SystemStateCode::AblupBegin);
        assert_eq!(SystemStateGraph::entry_state_of(BeginType::Turnend), SystemStateCode::TurnendBegin);
        assert_eq!(SystemStateGraph::entry_state_of(BeginType::First), SystemStateCode::FirstBegin);
        assert_eq!(SystemStateGraph::entry_state_of(BeginType::Title), SystemStateCode::TitleBegin);
    }

    #[test]
    fn graph_closure_and_legal_queries() {
        // 访问 nodes() 即触发初始化期闭包校验（所有迁移目标已登记）。
        let _ = SystemStateGraph::nodes();
        assert_eq!(SystemStateGraph::node_of(SystemStateCode::TitleBegin).unwrap().handler, "beginTitle");
        assert!(SystemStateGraph::node_of(SystemStateCode::Normal).is_some());

        assert!(SystemStateGraph::is_legal(SystemStateCode::TitleBegin, SystemStateCode::Normal));
        assert!(SystemStateGraph::is_legal(SystemStateCode::TitleBegin, SystemStateCode::Openning));
        assert!(!SystemStateGraph::is_legal(SystemStateCode::TitleBegin, SystemStateCode::ShopBegin));

        let allowed = SystemStateGraph::allowed_targets(SystemStateCode::TitleBegin);
        assert!(allowed.contains(&SystemStateCode::Normal));
        assert!(allowed.contains(&SystemStateCode::Openning));
        assert!(allowed.contains(&SystemStateCode::TitleBegin));

        assert!(SystemStateGraph::require_transition(SystemStateCode::TrainBegin, SystemStateCode::TrainCallEventTrain).is_ok());
        let err = SystemStateGraph::require_transition(SystemStateCode::Normal, SystemStateCode::ShopBegin).unwrap_err();
        assert_eq!(err.from, SystemStateCode::Normal);
        assert_eq!(err.to, SystemStateCode::ShopBegin);
        assert!(err.allowed.is_empty()); // Normal 无出边
    }

    #[test]
    fn every_node_has_unique_state_and_handler() {
        let mut seen = std::collections::HashSet::new();
        for n in NODES {
            assert!(seen.insert(n.state), "重复节点 {:?}", n.state);
            assert!(!n.handler.is_empty());
        }
        // 关键训练主循环闭包：Train_CallEventComEnd 可回 Train_CallEventTrain。
        assert!(SystemStateGraph::is_legal(
            SystemStateCode::TrainCallEventComEnd,
            SystemStateCode::TrainCallEventTrain
        ));
    }

    #[test]
    fn graph_covers_every_system_state_code() {
        // 覆盖闸：枚举每增一态而图未补节点会在此变红（NODES 基数 = 43）。
        let _ = SystemStateGraph::nodes();
        let mut missing = Vec::new();
        for &code in SystemStateCode::ALL {
            if SystemStateGraph::node_of(code).is_none() {
                missing.push(format!("{code:?}"));
            }
        }
        assert!(missing.is_empty(), "状态图缺节点: {}", missing.join(", "));
        assert_eq!(SystemStateGraph::nodes().len(), SystemStateCode::ALL.len());
        // 每个节点都必须声明 handler 与证据锚；每个合法迁移目标本身也在图内。
        for &code in SystemStateCode::ALL {
            let node = SystemStateGraph::node_of(code).expect("covered");
            assert!(!node.handler.is_empty(), "{code:?} handler empty");
            assert!(!node.evidence.is_empty(), "{code:?} evidence empty");
            for target in SystemStateGraph::allowed_targets(code) {
                assert!(SystemStateGraph::node_of(target).is_some(), "{code:?} → {target:?} target missing");
            }
        }
        // 读档三态与存档入口是本次补全的实际语义边（不是只占位）：
        assert!(SystemStateGraph::is_legal(SystemStateCode::LoadDataDataLoaded, SystemStateCode::LoadDataCallSystemLoad));
        assert!(SystemStateGraph::is_legal(SystemStateCode::LoadDataCallSystemLoad, SystemStateCode::LoadDataCallEventLoad));
        assert!(SystemStateGraph::is_legal(SystemStateCode::LoadDataCallEventLoad, SystemStateCode::ShopCallShowShop));
        assert!(SystemStateGraph::is_legal(SystemStateCode::LoadDataCallEventLoad, SystemStateCode::LoadDataCallEventLoad));
        assert!(SystemStateGraph::is_legal(SystemStateCode::SaveGameBegin, SystemStateCode::SaveGameWaitInput));
        assert!(SystemStateGraph::is_legal(SystemStateCode::LoadGameBegin, SystemStateCode::LoadGameWaitInput));
        assert!(!SystemStateGraph::is_legal(SystemStateCode::LoadDataDataLoaded, SystemStateCode::ShopBegin));
    }
}