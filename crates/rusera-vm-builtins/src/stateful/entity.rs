//! entity 域内建：逐名参数入口 + 端口方法分派。
//!
//! 参数个数由 `invoke_stateful` 统一按活注册表 `check_arity` 校验；逐名调用对应
//! `EntityPort` 方法（默认缺端口 Unsupported，宿主实现后即可接管）。
use crate::stateful::{missing_port, StatefulContext};
use rusera_vm_types::{ErbError, Value};

pub(crate) fn invoke(
    name: &str,
    args: &[Option<Value>],
    ctx: &mut StatefulContext<'_>,
) -> Result<Value, ErbError> {
    let p = match ctx.hosts.entity() {
        Some(p) => p,
        None => return Err(missing_port(name, "EntityPort")),
    };
    match name {
        "CHARA_TO_ENTITY" => p.chara_to_entity(args),
        "ENTITY_ADD_REL" => p.entity_add_rel(args),
        "ENTITY_CREATE" => p.entity_create(args),
        "ENTITY_DEL_REL" => p.entity_del_rel(args),
        "ENTITY_DESTROY" => p.entity_destroy(args),
        "ENTITY_EXISTS" => p.entity_exists(args),
        "ENTITY_GET_INT" => p.entity_get_int(args),
        "ENTITY_GET_STATE" => p.entity_get_state(args),
        "ENTITY_GET_STR" => p.entity_get_str(args),
        "ENTITY_HAS_REL" => p.entity_has_rel(args),
        "ENTITY_PROJECT_CHARA" => p.entity_project_chara(args),
        "ENTITY_QUERY_COUNT" => p.entity_query_count(args),
        "ENTITY_QUERY_FILL" => p.entity_query_fill(args),
        "ENTITY_QUERY_REL_COUNT" => p.entity_query_rel_count(args),
        "ENTITY_QUERY_REL_FILL" => p.entity_query_rel_fill(args),
        "ENTITY_RAND" => p.entity_rand(args),
        "ENTITY_SET_INT" => p.entity_set_int(args),
        "ENTITY_SET_STATE" => p.entity_set_state(args),
        "ENTITY_SET_STR" => p.entity_set_str(args),
        "ENTITY_TO_CHARA" => p.entity_to_chara(args),
        "ENTITY_UNPROJECT_CHARA" => p.entity_unproject_chara(args),
        "HAS_SUPER" => p.has_super(args),
        "MOD_IS_ACTIVE" => p.mod_is_active(args),
        "ROSTER_GENERATION" => p.roster_generation(args),
        other => Err(ErbError::Internal {
            at: "rusera-vm-builtins::stateful::entity::invoke",
            detail: format!("unexpected builtin {other}"),
        }),
    }
}
