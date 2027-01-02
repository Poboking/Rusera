//! M3c 有状态/宿主内建层（lane K6）。
//!
//! 结构：
//! - 宿主能力一律经 [`Hosts`] 里的 trait 对象注入（端口定义在
//!   `rusera-vm-ports::host_state`）；本模块不直接读系统时钟、不产生随机数、
//!   不碰文件/进程/界面状态，也没有静态可变全局；
//! - 内建自身持有的显式状态（`GETKEY` 的 key toggle、`MAP_*` 字符串映射表）
//!   全部落在调用方持有的 [`StatefulState`] 里，由 exec 在每次表达式求值时传入
//!   （对齐 C# `GlobalStatic`/`VEvaluator.VariableData.DataStringMaps` 的生命周期）；
//! - 340 个内建的逐项归属见 [`inventory`]。
//!
//! 接线状态：本文件只提供独立可测的 [`invoke_stateful`]；exec 的
//! `invoke_named`/表达式求值分支切换由组长接线（K5 共享 `lib.rs`）。

pub mod inventory;

mod audio;
mod character;
mod config;
mod console;
mod datatable;
mod debug;
mod entity;
mod flow;
mod graphics;
mod input;
mod map;
mod rng;
mod savefile;
mod sprite;
mod sql;
mod state;
mod style;
mod time;
mod units;
mod macro_table;
mod variable;
mod xml;

use rusera_vm_ports::host_state::{
    AudioPort, CharacterPort, ClockPort, ConfigPort, ConsolePort, DebugPort, EntityPort,
    GraphicsPort, HostQueryPort, InputPort, ProcessPort, ResultPort, RngPort, SaveFilePort,
    SpritePort, SqlPort, StyleStatePort,
};
use rusera_vm_tables::BuiltinId;
use rusera_vm_types::{CodeErrorKind, ErbError, ErbStr, Value};

pub(crate) use crate::args::{as_int, as_str, raw_code_err, req_int, req_str, required};

pub use state::StatefulState;

/// graphics 域已端口分派的全部注册名（graphics.rs 分派臂的活清单，供测试与
/// 上层核对；`is_implemented` 直接引用同一常量，避免放行面与分派面漂移）。
pub use graphics::DISPATCHED_NAMES as GRAPHICS_DISPATCHED_NAMES;

/// sprite 域台账默认实现放行的注册名（sprite.rs 分派臂的活清单）。
pub use sprite::DISPATCHED_NAMES as SPRITE_DISPATCHED_NAMES;

/// Variable 查询域已端口分派的注册名（variable.rs 分派臂的活清单）。
pub use variable::DISPATCHED_NAMES as VARIABLE_DISPATCHED_NAMES;

/// exec evalRef 通道专用入口（显式目标数组 / 符号枚举目标），由 lead 接线调用。
pub use datatable::{
    invoke_dt_column_names_ref, invoke_dt_row_add_ref, invoke_dt_row_remove_ref,
    invoke_dt_row_set_ref, invoke_dt_select_ref, invoke_dt_to_xml_ref,
};
pub use variable::invoke_enum_names_ref;
pub use map::invoke_map_getkeys_ref;
/// 货币标签/位置共享解析核（MONEYSTR 与 exec PRINT_SHOPITEM 共用，C# ConfigData.cs:159-160）。
pub use config::{resolve_bar_chars, resolve_money_config};

/// 变量存储 / 符号查询端口（DT 结果数组写 + ENUM/ISDEFINED）。
/// 权威定义已迁 [`rusera_vm_ports::variable_store`]；此处保留旧公开路径兼容。
pub use rusera_vm_ports::variable_store::{EnumAction, EnumKind, UserFuncKind, VariableStorePort};

/// W28-L2：XML 域放行名（xml.rs 分派臂活清单，is_implemented 同源）。
pub use xml::DISPATCHED_NAMES as XML_DISPATCHED_NAMES;

/// W28-L2：MacroTable 符号查询域放行名（macro_table.rs 分派臂活清单）。
pub use macro_table::DISPATCHED_NAMES as MACRO_TABLE_DISPATCHED_NAMES;

/// headless 精灵台账（8 个纯状态名的单一语义实现；host 层 `HostSprite` 委托它，
/// 避免在宿主侧复制状态机）。
pub use sprite::SpriteLedger;

/// 有状态/宿主域（与 [`inventory::Owner::group`] 对应）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum StatefulGroup {
    Time,
    Rng,
    Map,
    Audio,
    Input,
    /// 名字保留历史：实际分派 `flow::invoke`，覆盖注册表 Owner::FlowProcess 的四名
    /// FLOWINPUT/FLOWINPUTS/HOTKEY_STATE/HOTKEY_STATE_INIT（流程输入与热键轮询共用此组；
    /// 与音频结果组 `Audio`、通用 `Input` 互不重叠）。
    FlowProcess,
    Config,
    Debug,
    Console,
    DataTable,
    StyleState,
    Sql,
    SaveFile,
    Character,
    Entity,
    Sprite,
    Graphics,
    Variable,
    Xml,
    MacroTable,
}

/// 运行控制/查询域端口组（时钟、随机、流程、配置、调试）。
#[derive(Default)]
pub struct HostRuntimePorts<'a> {
    pub clock: Option<&'a mut dyn ClockPort>,
    pub rng: Option<&'a mut dyn RngPort>,
    pub process: Option<&'a mut dyn ProcessPort>,
    pub config: Option<&'a mut dyn ConfigPort>,
    pub debug: Option<&'a mut dyn DebugPort>,
}

/// 输入/控制台交互域端口组。
#[derive(Default)]
pub struct HostInteractionPorts<'a> {
    pub input: Option<&'a mut dyn InputPort>,
    pub console: Option<&'a mut dyn ConsolePort>,
}

/// 呈现域端口组（音频、RESULT、样式、实体与图形/精灵）。
#[derive(Default)]
pub struct HostPresentationPorts<'a> {
    pub audio: Option<&'a mut dyn AudioPort>,
    pub result: Option<&'a mut dyn ResultPort>,
    pub style: Option<&'a mut dyn StyleStatePort>,
    pub entity: Option<&'a mut dyn EntityPort>,
    pub sprite: Option<&'a mut dyn SpritePort>,
    pub graphics: Option<&'a mut dyn GraphicsPort>,
}

/// 持久化/外部资源域端口组（SQL、存档槽、角色文件）。
#[derive(Default)]
pub struct HostPersistencePorts<'a> {
    pub sql: Option<&'a mut dyn SqlPort>,
    pub save_file: Option<&'a mut dyn SaveFilePort>,
    pub character: Option<&'a mut dyn CharacterPort>,
}

/// 变量存储 / 符号查询域端口组（W28-L3：DT 结果数组写、ENUM*/ISDEFINED）。
/// 执行器 ref 通道可按单次调用注入；与宿主长期接口分组的生命周期边界一致。
#[derive(Default)]
pub struct HostVariablePorts<'a> {
    pub variable_store: Option<&'a mut dyn VariableStorePort>,
}

/// 只读运行期查询域（字体/客户区/读档/超时/调试/版本）。
///
/// 与可变端口分离：只保存共享只读引用，不要求 `&mut`、无锁，可在表达式查询热路径
/// 与其他可变端口同时借用。`None` = 未注入，由查询消费方使用文档化兼容缺省。
#[derive(Default)]
pub struct HostQueryPorts<'a> {
    pub host_query: Option<&'a dyn HostQueryPort>,
}

/// 宿主端口集合（按域分组）。任一槽为 `None` 表示宿主未提供该能力；调用到对应内建时
/// 返回 `CodeErrorKind::Unsupported`（消息 `有状态内建 {name}：宿主端口 {port} 未注入`）。
///
/// 组装优先走 [`HostsBuilder`]（默认全空、链式/域设置、`build`）；
/// 读取使用同名访问方法（如 [`Self::clock`] / [`Self::clock_ref`]）。
/// 子域字段公开，便于需要同时借用同域或跨域端口时直接拆分字段借用。
#[derive(Default)]
pub struct Hosts<'a> {
    pub runtime: HostRuntimePorts<'a>,
    pub interaction: HostInteractionPorts<'a>,
    pub presentation: HostPresentationPorts<'a>,
    pub persistence: HostPersistencePorts<'a>,
    pub variable: HostVariablePorts<'a>,
    pub query: HostQueryPorts<'a>,
}

/// `Hosts` 唯一链式装配面：`Hosts::builder().clock(&mut clock).result(&mut result).build()`。
/// 仅设置实际注入的端口，其余域默认全空；需要整组注入时用 `runtime/interaction/...`。
#[derive(Default)]
pub struct HostsBuilder<'a> {
    hosts: Hosts<'a>,
}

macro_rules! host_port_api {
    ($(
        $getter:ident / $getter_ref:ident / $setter:ident / $builder_opt:ident
            => $group:ident . $field:ident : $port:ident
    );+ $(;)?) => {
        impl<'a> Hosts<'a> {
            pub fn builder() -> HostsBuilder<'a> {
                HostsBuilder::default()
            }
            $(
                /// 取可变端口；未注入返回 `None`（不伪造能力）。
                pub fn $getter(&mut self) -> Option<&mut (dyn $port + 'a)> {
                    self.$group.$field.as_deref_mut()
                }
                /// 只读查询端口；未注入返回 `None`。
                pub fn $getter_ref(&self) -> Option<&(dyn $port + 'a)> {
                    self.$group.$field.as_deref()
                }
                /// 动态重注入/卸下端口（兼容旧字段赋值场景；常规装配用 builder）。
                pub fn $setter(&mut self, port: Option<&'a mut dyn $port>) {
                    self.$group.$field = port;
                }
            )+
        }

        impl<'a> HostsBuilder<'a> {
            $(
                /// 注入一个端口并继续链式装配。
                pub fn $getter(mut self, port: &'a mut dyn $port) -> Self {
                    self.hosts.$group.$field = Some(port);
                    self
                }
                /// 注入或保留空的 `Option` 端口槽。
                pub fn $builder_opt(mut self, port: Option<&'a mut dyn $port>) -> Self {
                    self.hosts.$group.$field = port;
                    self
                }
            )+
            /// 完成装配。
            pub fn build(self) -> Hosts<'a> {
                self.hosts
            }

            /// 整组设置运行控制/查询端口。
            pub fn runtime(mut self, ports: HostRuntimePorts<'a>) -> Self {
                self.hosts.runtime = ports;
                self
            }
            /// 整组设置输入/控制台端口。
            pub fn interaction(mut self, ports: HostInteractionPorts<'a>) -> Self {
                self.hosts.interaction = ports;
                self
            }
            /// 整组设置呈现域端口。
            pub fn presentation(mut self, ports: HostPresentationPorts<'a>) -> Self {
                self.hosts.presentation = ports;
                self
            }
            /// 整组设置持久化/外部资源端口。
            pub fn persistence(mut self, ports: HostPersistencePorts<'a>) -> Self {
                self.hosts.persistence = ports;
                self
            }
            /// 整组设置变量存储/符号查询端口。
            pub fn variable(mut self, ports: HostVariablePorts<'a>) -> Self {
                self.hosts.variable = ports;
                self
            }
        }
    };
}

host_port_api! {
    clock / clock_ref / set_clock / clock_opt => runtime.clock: ClockPort;
    rng / rng_ref / set_rng / rng_opt => runtime.rng: RngPort;
    process / process_ref / set_process / process_opt => runtime.process: ProcessPort;
    config / config_ref / set_config / config_opt => runtime.config: ConfigPort;
    debug / debug_ref / set_debug / debug_opt => runtime.debug: DebugPort;
    input / input_ref / set_input / input_opt => interaction.input: InputPort;
    console / console_ref / set_console / console_opt => interaction.console: ConsolePort;
    audio / audio_ref / set_audio / audio_opt => presentation.audio: AudioPort;
    result / result_ref / set_result / result_opt => presentation.result: ResultPort;
    style / style_ref / set_style / style_opt => presentation.style: StyleStatePort;
    entity / entity_ref / set_entity / entity_opt => presentation.entity: EntityPort;
    sprite / sprite_ref / set_sprite / sprite_opt => presentation.sprite: SpritePort;
    graphics / graphics_ref / set_graphics / graphics_opt => presentation.graphics: GraphicsPort;
    sql / sql_ref / set_sql / sql_opt => persistence.sql: SqlPort;
    save_file / save_file_ref / set_save_file / save_file_opt => persistence.save_file: SaveFilePort;
    character / character_ref / set_character / character_opt => persistence.character: CharacterPort;
    variable_store / variable_store_ref / set_variable_store / variable_store_opt
        => variable.variable_store: VariableStorePort;
}

impl<'a> Hosts<'a> {
    /// 取只读运行期查询端口；未注入返回 `None`。
    pub fn host_query_ref(&self) -> Option<&'a dyn HostQueryPort> {
        self.query.host_query
    }

    /// 兼容动态设置入口：注入/卸下只读查询端口。
    pub fn set_host_query(&mut self, port: Option<&'a dyn HostQueryPort>) {
        self.query.host_query = port;
    }
}

impl<'a> HostsBuilder<'a> {
    /// 注入一个只读运行期查询端口并继续链式装配。
    pub fn host_query(mut self, port: &'a dyn HostQueryPort) -> Self {
        self.hosts.query.host_query = Some(port);
        self
    }

    /// 注入或保留空的只读查询端口槽。
    pub fn host_query_opt(mut self, port: Option<&'a dyn HostQueryPort>) -> Self {
        self.hosts.query.host_query = port;
        self
    }

    /// 整组设置只读运行期查询端口。
    pub fn query(mut self, ports: HostQueryPorts<'a>) -> Self {
        self.hosts.query = ports;
        self
    }
}

/// XML 写族 inline 文档写回目标：变量名 + 运行期求值出的下标。
/// 空下标 = 标量/一维数组首槽；角色字符串为 `[role, elem]` 两维（XmlMethods.kt:292-299）。
#[derive(Clone, Debug, Default)]
pub(crate) struct XmlInlineTarget {
    pub name: String,
    pub indices: Vec<i64>,
}

/// 一次有状态内建调用所需的全部上下文：宿主端口 + 内建自身状态。
pub struct StatefulContext<'a> {
    pub hosts: Hosts<'a>,
    pub state: &'a mut StatefulState,
    /// W28-L4：exec ref 通道指定的 XML_GET 字符串数组目标名（保留 VarRef 身份；
    /// 命中节点文本经 `VariableStorePort::write_str_var` 写入该数组）。
    pub(crate) xml_string_target: Option<String>,
    /// W28-L4/R5：exec ref 通道指定的 XML 写族 inline 文档写回目标（首参字符串 VarRef；
    /// 核返回 `inline_outer` 后按 `indices` 写回；角色字符串为 `[role, elem]` 两维）。
    pub(crate) xml_inline_target: Option<XmlInlineTarget>,
}

impl<'a> StatefulContext<'a> {
    pub fn new(hosts: Hosts<'a>, state: &'a mut StatefulState) -> Self {
        Self {
            hosts,
            state,
            xml_string_target: None,
            xml_inline_target: None,
        }
    }

    /// exec ref 通道注入 XML_GET 字符串数组目标名（VarRef 身份保留）。
    pub fn set_xml_string_target(&mut self, name: String) {
        self.xml_string_target = Some(name);
    }

    /// exec ref 通道注入 XML 写族 inline 文档首参写回目标名（无动态下标，标量/一维首槽）。
    pub fn set_xml_inline_target(&mut self, name: String) {
        self.xml_inline_target = Some(XmlInlineTarget {
            name,
            indices: Vec::new(),
        });
    }

    /// exec ref 通道注入 XML 写族 inline 文档首参写回目标名 + 运行期下标（角色二维等）。
    pub fn set_xml_inline_target_at(&mut self, name: String, indices: Vec<i64>) {
        self.xml_inline_target = Some(XmlInlineTarget { name, indices });
    }
}

/// 显式延后的名称：即使归属域已就绪，也不计入 [`supported_ids`]，调用时由各域
/// 实现返回 `Unsupported`（缺端口 / 跨 ref-store 边界），绝不假成功。
/// `MAP_FROMXML` 已于 W26-L2 落地（复用 datatable.rs 手写 XML DOM，见 `map.rs`）；
/// `DT_COLUMN_NAMES`/`DT_SELECT`/`DT_TOXML` 已于 W28-L3 落地值参形态（RESULTS/RESULT
/// 写回经 `VariableStorePort`；显式目标数组的 ref-aware 形态走专用通道，见 datatable.rs）。
const DEFERRED: &[&str] = &["ENUMFILES", "GLOAD", "GSAVE"];

/// 名称 → 统一归属域（覆盖 inventory 里全部有状态/宿主域成员；`Pure*`/静态表域返回 None）。
///
/// 此处按名分派，与 `inventory::Owner::group` 必须一致（单测核验）。
/// 与 [`pure::handler_group`] 同型：首次调用按活表预计算 `id → Option<StatefulGroup>`
/// 静态表，之后 O(1)；否则每次 `inventory::owner_of` 都对 `INVENTORY` 做线性字符串扫描
/// （release 冒烟 stateful 分派约 15 万次）。缓存只依赖编译期静态 `INVENTORY` 与活表行名。
pub fn handler_group(id: BuiltinId) -> Option<StatefulGroup> {
    static GROUP_TABLE: std::sync::OnceLock<Vec<Option<StatefulGroup>>> = std::sync::OnceLock::new();
    let table = GROUP_TABLE.get_or_init(|| {
        (0..rusera_vm_tables::BUILTINS.len() as u16)
            .map(|i| {
                let row = BuiltinId(i).row()?;
                inventory::owner_of(row.name)?.group()
            })
            .collect()
    });
    table.get(id.0 as usize).copied().flatten()
}

/// 本 lane 可派发的全部内建 id（有状态/宿主中除 `DEFERRED` 外的实现面）。
pub fn supported_ids() -> Vec<BuiltinId> {
    (0u16..rusera_vm_tables::BUILTINS.len() as u16)
        .map(BuiltinId)
        .filter(|id| is_implemented(*id))
        .collect()
}

/// 该 id 是否为本 lane 可派发实现（`handler_group` + 非 DEFERRED）。
pub fn is_implemented(id: BuiltinId) -> bool {
    let Some(row) = id.row() else {
        return false;
    };
    let Some(group) = handler_group(id) else {
        return false;
    };
    // 域就绪判定与内建名绑定；Graphics 只放行宿主真实覆写的端口方法，
    // 其余仍归 inventory 但不计入 supported_ids。
    let domain_ready = match group {
        StatefulGroup::Time
        | StatefulGroup::Rng
        | StatefulGroup::Map
        | StatefulGroup::Audio
        | StatefulGroup::Input
        | StatefulGroup::FlowProcess
        | StatefulGroup::Config
        | StatefulGroup::Debug
        | StatefulGroup::Console
        | StatefulGroup::DataTable
        | StatefulGroup::StyleState
        | StatefulGroup::SaveFile
        | StatefulGroup::Character
        | StatefulGroup::Entity
        | StatefulGroup::Sql => true,
        // Graphics 放行面 = HostGraphicsState 真正实现的 GraphicsPort 方法；
        // 无 GraphicsPort 时 invoke 仍报 missing_port Unsupported。
        StatefulGroup::Graphics => graphics::DISPATCHED_NAMES.contains(&row.name),
        // Sprite 放行面 = sprite.rs DISPATCHED_NAMES：8 个纯状态名（台账状态机）+
        // 6 个像素/动画名（宿主 SpritePort 真实后端就绪后放行；无端口时 invoke 仍
        // 经 trait 默认报 SpritePort Unsupported，不假装成功）。
        StatefulGroup::Sprite => sprite::DISPATCHED_NAMES.contains(&row.name),
        // Variable 查询域放行面 = variable.rs DISPATCHED_NAMES（ISDEFINED + 6 ENUM）；
        // 无 VariableStorePort 时 invoke 仍报 missing_port Unsupported，不假装成功。
        StatefulGroup::Variable => variable::DISPATCHED_NAMES.contains(&row.name),
        // W28-L2：XML 18 名全部进 xml.rs 分派（写族缺 sql 变更 API 时运行期诚实 Unsupported）。
        StatefulGroup::Xml => xml::DISPATCHED_NAMES.contains(&row.name),
        // W28-L2：MacroTable 7 名进 macro_table.rs（GETMETH/GETMETHS 缺调用通道时 Unsupported）。
        StatefulGroup::MacroTable => macro_table::DISPATCHED_NAMES.contains(&row.name),
    };
    domain_ready && !DEFERRED.contains(&row.name)
}

/// 按名称派发（`None` 省略槽语义与 `pure::invoke_named` 一致）。
pub fn invoke_stateful_named(
    name: &str,
    args: &[Option<Value>],
    ctx: &mut StatefulContext<'_>,
) -> Result<Value, ErbError> {
    let id = crate::resolve_id(name)
        .ok_or_else(|| raw_code_err(format!("未定义的函数 {name}")))?;
    invoke_stateful(id, args, ctx)
}

/// W22-L4：ERB 语句面宿主派发（语句码 `FunctionCode`，非 `BUILTINS` 函数注册面）。
///
/// DISABLE_INPUT_MACRO / ENABLE_INPUT_MACRO / SEQUENCEINPUT 是 Creator.Method 语句
/// （C# `Creator.Method.cs:9699-9736`），不在可调用内建函数活表中，故绕过 `resolve_id`
/// 直接进 Input 域分派；状态写入 `HostInput`（经 `ctx.hosts.input()` 端口）。
pub fn invoke_stateful_statement(
    name: &str,
    args: &[Option<Value>],
    ctx: &mut StatefulContext<'_>,
) -> Result<Value, ErbError> {
    match name {
        "DISABLE_INPUT_MACRO" | "ENABLE_INPUT_MACRO" | "SEQUENCEINPUT" => {
            input::invoke(name, args, ctx)
        }
        other => Err(raw_code_err(format!("未注册的宿主语句 {other}"))),
    }
}

/// W22-L4：DT_COLUMN_OPTIONS 语句专用通道。
/// 返回 `Some(code)` 表示 exec 应写 RESULT（缺表 -1 / 缺列 0）；`None` 表示成功
/// （C# 成功路径只写列 DefaultValue，不写 RESULT，FunctionIdentifier.cs:2539-2578）。
pub fn invoke_dt_column_options(
    args: &[Option<Value>],
    ctx: &mut StatefulContext<'_>,
) -> Result<Option<i64>, ErbError> {
    datatable::dt_column_options(args, ctx)
}

/// 按活注册表 id 派发有状态/宿主内建。
///
/// 顺序对齐 `invoke_pure`：id 有效 → 归属域 → 参数个数（`check_arity`）→ 域内分派。
/// 参数类型校验在域实现内按需进行（C# 的调用点即时取 `GetIntValue`/`GetStrValue`）。
pub fn invoke_stateful(
    id: BuiltinId,
    args: &[Option<Value>],
    ctx: &mut StatefulContext<'_>,
) -> Result<Value, ErbError> {
    let row = id.row().ok_or_else(|| ErbError::Internal {
        at: "rusera-vm-builtins::invoke_stateful",
        detail: format!("bad builtin id {}", id.0),
    })?;
    let group = handler_group(id).ok_or_else(|| ErbError::Code {
        kind: CodeErrorKind::Unsupported,
        message: ErbStr::from_str(&format!("内建 {} 不属于有状态/宿主层", row.name)),
        line: 0,
    })?;
    // 复用上面已取的 `row`：`check_arity` 内部会再做一次 `id.row()`，这里直接走
    // `pure::arity_ok`（与 `invoke_pure` 同一路径），省一次活表索引。
    crate::pure::arity_ok(row, args.len())?;
    let name = row.name;
    match group {
        StatefulGroup::Time => time::invoke(name, args, ctx),
        StatefulGroup::Rng => rng::invoke(name, args, ctx),
        StatefulGroup::Map => map::invoke(name, args, ctx),
        StatefulGroup::Audio => audio::invoke(name, args, ctx),
        StatefulGroup::Input => input::invoke(name, args, ctx),
        StatefulGroup::FlowProcess => flow::invoke(name, args, ctx),
        StatefulGroup::Config => config::invoke(name, args, ctx),
        StatefulGroup::Debug => debug::invoke(name, args, ctx),
        StatefulGroup::Console => console::invoke(name, args, ctx),
        StatefulGroup::DataTable => datatable::invoke(name, args, ctx),
        StatefulGroup::StyleState => style::invoke(name, args, ctx),
        StatefulGroup::Sql => sql::invoke(name, args, ctx),
        StatefulGroup::SaveFile => savefile::invoke(name, args, ctx),
        StatefulGroup::Character => character::invoke(name, args, ctx),
        StatefulGroup::Entity => entity::invoke(name, args, ctx),
        StatefulGroup::Sprite => sprite::invoke(name, args, ctx),
        StatefulGroup::Graphics => graphics::invoke(name, args, ctx),
        StatefulGroup::Variable => variable::invoke(name, args, ctx),
        StatefulGroup::Xml => xml::invoke(name, args, ctx),
        StatefulGroup::MacroTable => macro_table::invoke(name, args, ctx),
    }
}

// ───────────────────────── 公共错误/取参助手 ─────────────────────────

/// 未落地/缺端口的口径：`kind=Unsupported`，消息带内建名便于 exec 定位。
pub(crate) fn unsupported(name: &str, detail: &str) -> ErbError {
    ErbError::Code {
        kind: CodeErrorKind::Unsupported,
        message: ErbStr::from_str(&format!("有状态内建 {name}：{detail}")),
        line: 0,
    }
}

/// 宿主端口未注入（与 [`unsupported`] 同 kind，消息点名端口）。
pub(crate) fn missing_port(name: &str, port: &str) -> ErbError {
    unsupported(name, &format!("宿主端口 {port} 未注入"))
}

/// C# `Lang.Error` 文案（zh，`emuera-zhs.xml` id 见调用处）。
pub(crate) fn lang_error(id: &str, name: &str, extra: &[String]) -> ErbError {
    let template = match id {
        "ArgIsEmptyString" => "函数{0}: 第{1}个参数是空字符串",
        "ArgIsNegative" => "函数{0}: 第{1}个参数被是负值({2})",
        "NegativeMaximum" => "函数{0}: 最大值被指定为0或0以下的值({1})",
        "MaximumLowerThanMinimum" => "函数{0}: 最大值被指定为小于或等于最小值的值({1})",
        "InvalidType" => "函数{0}: 类型错误 (请使用{1}函数)",
        "InvalidConfigName" => "配置名\"{0}\"非法",
        other => {
            // 只有上面登记的文案会被调用点使用；其余 id 属实现缺陷，直接暴露。
            return ErbError::Internal {
                at: "rusera-vm-builtins::stateful::lang_error",
                detail: format!("unknown lang error id {other}"),
            };
        }
    };
    let mut out = String::with_capacity(template.len() + 16);
    let mut rest = template;
    while let Some(pos) = rest.find('{') {
        out.push_str(&rest[..pos]);
        let tail = &rest[pos + 1..];
        let end = match tail.find('}') {
            Some(e) => e,
            None => {
                out.push('{');
                rest = tail;
                continue;
            }
        };
        let idx = tail[..end].parse::<usize>().ok();
        match idx {
            Some(n) if n == 0 => out.push_str(name),
            Some(n) => match extra.get(n - 1) {
                Some(v) => out.push_str(v),
                None => {
                    out.push('{');
                    out.push_str(&tail[..end]);
                    out.push('}');
                }
            },
            None => {
                out.push('{');
                out.push_str(&tail[..end]);
                out.push('}');
            }
        }
        rest = &tail[end + 1..];
    }
    out.push_str(rest);
    raw_code_err(out)
}

/// 可选槽：缺席/None → `None`。
pub(crate) fn opt_int(args: &[Option<Value>], i: usize) -> Result<Option<i64>, ErbError> {
    crate::args::opt_int_present(args, i)
}

pub(crate) use crate::args::opt_str;

pub(crate) fn int_value(v: i64) -> Value {
    Value::Int(v)
}

pub(crate) fn str_value(s: ErbStr) -> Value {
    Value::Str(s)
}

/// `ErbStr`（UTF-16 码元）→ Rust `String`（非法代理按 U+FFFD 替换）。
pub(crate) fn erb_to_string(s: &ErbStr) -> String {
    char::decode_utf16(s.units().iter().copied())
        .map(|r| r.unwrap_or('\u{FFFD}'))
        .collect()
}
