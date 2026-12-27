//! 实体/角色扩展运行时宿主默认实现（`EntityPort`，A4-R5）。
//!
//! 本宿主没有装配 `EntityRuntime`（Kotlin `fn/EntityMethods.kt:38-70` 的
//! `c.host.entityRuntime` 缺省为 null）。按 Kotlin 逐条语义锚复刻「未装配」行为：
//!
//! - **合法旁路组**（`EntityMethods.kt:83-84`、`registerEntityAuxMethods`、
//!   `registerEntityProjectMethods`）：
//!   - `ROSTER_GENERATION` → 0（无 projector）；
//!   - `MOD_IS_ACTIVE` → 0（先看 runtime 再看实参类型，未装配时不校验类型）；
//!   - `HAS_SUPER` → 0；
//!   - `ENTITY_TO_CHARA` → -1（`EntityIdCodec`/`EntityContracts` 无投射旁路）；
//!   - `CHARA_TO_ENTITY` → 0（`EntityIdCodec.NULL`）。
//! - **CodeEE 组**（`EntityMethods.kt:125-126` `emRuntime`）：
//!   实体 CRUD、字段、关系、QUERY、PROJECT/UNPROJECT、ENTITY_RAND 一律
//!   `函数 {name}：实体运行时未装配`（`user-instrumented` 装配后再接真实内核）。

use rusera_vm_ports::host_state::EntityPort;
use rusera_vm_types::{ErbError, Value};

/// 未装配实体运行时的默认端口实现。
#[derive(Clone, Copy, Debug, Default)]
pub struct HostEntity;

impl HostEntity {
    fn dispatch(&mut self, name: &str, _args: &[Option<Value>]) -> Result<Value, ErbError> {
        match name {
            // EntityMethods.kt:510-514：无 projector ⇒ 0
            "ROSTER_GENERATION" => Ok(Value::Int(0)),
            // EntityMethods.kt:521-526：runtime 未装配先返回 0（类型校验在 runtime 之后）
            "MOD_IS_ACTIVE" => Ok(Value::Int(0)),
            // EntityMethods.kt:535-540：无 catalog / runtime ⇒ 0
            "HAS_SUPER" => Ok(Value::Int(0)),
            // EntityMethods.kt:480-491：无 projector ⇒ -1
            "ENTITY_TO_CHARA" => Ok(Value::Int(-1)),
            // EntityMethods.kt:499-505：无 projector ⇒ EntityIdCodec.NULL = 0
            "CHARA_TO_ENTITY" => Ok(Value::Int(0)),
            // EntityMethods.kt:125-126：emRuntime 抛 CodeEE「函数 $fn：实体运行时未装配」
            _ => Err(crate::host_code_ee(format!("函数 {name}：实体运行时未装配"))),
        }
    }
}

/// 把 `EntityPort` 的具名扩展点全部委托给本宿主唯一的未装配语义实现。
/// 必须覆写具名方法（而非仅 `invoke`）：默认 `invoke` 也走这些具名方法。
macro_rules! host_entity_methods {
    ($($method:ident => $name:literal),* $(,)?) => {
        $(fn $method(&mut self, args: &[Option<Value>]) -> Result<Value, ErbError> {
            self.dispatch($name, args)
        })*
    };
}

impl EntityPort for HostEntity {
    host_entity_methods! {
        chara_to_entity => "CHARA_TO_ENTITY",
        entity_add_rel => "ENTITY_ADD_REL",
        entity_create => "ENTITY_CREATE",
        entity_del_rel => "ENTITY_DEL_REL",
        entity_destroy => "ENTITY_DESTROY",
        entity_exists => "ENTITY_EXISTS",
        entity_get_int => "ENTITY_GET_INT",
        entity_get_state => "ENTITY_GET_STATE",
        entity_get_str => "ENTITY_GET_STR",
        entity_has_rel => "ENTITY_HAS_REL",
        entity_project_chara => "ENTITY_PROJECT_CHARA",
        entity_query_count => "ENTITY_QUERY_COUNT",
        entity_query_fill => "ENTITY_QUERY_FILL",
        entity_query_rel_count => "ENTITY_QUERY_REL_COUNT",
        entity_query_rel_fill => "ENTITY_QUERY_REL_FILL",
        entity_rand => "ENTITY_RAND",
        entity_set_int => "ENTITY_SET_INT",
        entity_set_state => "ENTITY_SET_STATE",
        entity_set_str => "ENTITY_SET_STR",
        entity_to_chara => "ENTITY_TO_CHARA",
        entity_unproject_chara => "ENTITY_UNPROJECT_CHARA",
        has_super => "HAS_SUPER",
        mod_is_active => "MOD_IS_ACTIVE",
        roster_generation => "ROSTER_GENERATION",
    }
}
