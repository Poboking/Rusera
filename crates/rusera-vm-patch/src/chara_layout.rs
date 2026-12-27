//! W28-L4：DeclarationRegistry 角色变量路由派生所需的**出厂布局只读表**。
//!
//! Kotlin `DeclarationRegistry.freeze` 在路由派生时 `VariableSizes()` 新建出厂实例
//! （DeclarationRegistry.kt:1133），并经 `SystemLayout.charaInt1D/charaStr1D` 按名查族、
//! `VariableCode.lowIndex` 取槽（DeclarationRegistry.kt:1315-1323）。freeze 不装载
//! `VARIABLESIZE.CSV`（装载期改写不进声明事务），故这里直接固化出厂默认尺寸即可，
//! 无需移植整张 VariableSizes/VariableCode 码表。
//!
//! 锚：
//! - `core-vm/.../core/vars/SystemLayout.kt:81-119`（charaInt0D/Str0D/Int1D/Str1D）
//! - `core-vm/.../core/vars/VariableSizes.kt:111-114,153-156`（出厂尺寸与四个覆盖）
//! - `core-vm/.../core/vars/VariableCode.kt:258`（lowIndex = code and 0xFFFF）
//! - `core-vm/.../core/patch/DeclarationRegistry.kt:1290-1323`（拒载名单与族派生）

/// 0 维角色变量族（SystemLayout.kt:81-92 的 charaInt0D + charaStr0D）。
///
/// `NO` 虽在集合内，但 [`rejected_chara_route_reason`] 的字面分支优先命中（身份列口径）。
pub fn zero_dim_chara_families() -> &'static [&'static str] {
    &["ISASSI", "NO", "NAME", "CALLNAME", "NICKNAME", "MASTERNAME"]
}

/// 路由 freeze 期拒载名单（DeclarationRegistry.kt:1297-1307）。
/// 返回 None = 不在名单（放行进派生）；返回串 = 拒载理由（进冲突报告）。
pub fn rejected_chara_route_reason(canonical: &str) -> Option<&'static str> {
    match canonical {
        "RELATION" => Some("关系格读写由关系投影桥独占（M5-3）；路由 RELATION 会与关系桥双写冲突"),
        "NO" => Some("NO 是身份列（虚拟 NO 由 VirtualCharaNoRegistry 独占写）；路由 NO 破坏身份面"),
        "CDFLAG" => Some("C_INT2 扁平格的「关键字与扁平格」映射语义未定义（M1-4B 整表排除沿用），不猜"),
        other if zero_dim_chara_families().contains(&other) => {
            Some("0 维角色变量在投射行上的语义未取证（RECON TODO-2 在案），v1 不开放")
        }
        _ => None,
    }
}

/// 系统角色 1 维整数族出厂表（SystemLayout.kt:95-117 顺序 = 低 16 位槽位 0..20）。
///
/// 尺寸默认 100（VariableSizes.kt:111 `IntArray(84) { 100 }`），四个覆盖见
/// VariableSizes.kt:153-156：TALENT(3)=1000、CFLAG(9)=1000、JUEL(10)=200、GOTJUEL(15)=200。
const CHARA_INT_1D: &[(&str, usize)] = &[
    ("BASE", 100),
    ("MAXBASE", 100),
    ("ABL", 100),
    ("TALENT", 1000),
    ("EXP", 100),
    ("MARK", 100),
    ("PALAM", 100),
    ("SOURCE", 100),
    ("EX", 100),
    ("CFLAG", 1000),
    ("JUEL", 200),
    ("RELATION", 100),
    ("EQUIP", 100),
    ("TEQUIP", 100),
    ("STAIN", 100),
    ("GOTJUEL", 200),
    ("NOWEX", 100),
    ("DOWNBASE", 100),
    ("CUP", 100),
    ("CDOWN", 100),
    ("TCVAR", 100),
];

/// 系统角色 1 维字符串族出厂表（SystemLayout.kt:119；VariableSizes.kt:114 长度 100）。
const CHARA_STR_1D: &[(&str, usize)] = &[("CSTR", 100)];

/// 系统角色变量族派生参数（DeclarationRegistry.kt:1315-1323）。
///
/// 返回 `(is_str, 出厂尺寸)`；None = 非 SystemLayout 注册名（用户角色变量：显式格放行，
/// 全跨度 freeze 拒）。canonical 必须已是大写归一形。
pub fn system_chara_family(canonical: &str) -> Option<(bool, usize)> {
    if let Some((_, size)) = CHARA_INT_1D.iter().find(|(name, _)| *name == canonical) {
        return Some((false, *size));
    }
    if let Some((_, size)) = CHARA_STR_1D.iter().find(|(name, _)| *name == canonical) {
        return Some((true, *size));
    }
    None
}
