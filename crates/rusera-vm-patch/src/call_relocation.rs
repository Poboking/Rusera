//! Kotlin→Rust 移植：`patch/CallRelocation.kt` + `patch/ModuleDescriptor.kt` 的 `CallSentinels`。
//!
//! `_CALL.a` 操作数的链接期决议（M2-1 Linker 指令重定位核心，ABI-4/7）。一个函数体内的
//! 调用点只有四种来源，判序**不可换**（两个 super 哨兵也是负数）：
//!
//! | `a` | 含义 | 链接产物 |
//! |---|---|---|
//! | [`CALL_SUPER_SENTINEL`] | 调用「本函数的前一同名实现」 | 前实现物理下标，`_CALL.b` 必须置 DIRECT 位；无前实现 = 链接错误 |
//! | [`TRY_CALL_SUPER_SENTINEL`] | 同上但可缺 | 有前实现同 CALL_SUPER；没有 = 整条语句折 NOP |
//! | 其余负值 | 外部导入哨兵 `-(extIdx+1)` | 已解析 → LSC 胜者物理下标；未解析 → [`CallOutcome::MissingByName`] |
//! | `>= 0` | 模块内下标 | 净偏移重定位后的绝对物理下标 |
//!
//! 本模块只做算术与查表，不碰 kernel `Program`、不写指令字；真正改写由链接器拿到
//! [`CallOutcome`] 后执行。`SymbolCatalog`（kernel LSC）与 `ExternalImportTable` 经
//! [`SuperCatalog`] / [`ImportTableView`] 两个最小 trait 注入；本 crate 仅依赖 ir，不持 kernel 类型。
//!
//! 锚：`CallRelocation.kt:26-107`（resolve/Outcome）、`ModuleDescriptor.kt:521-558`
//! （CallSentinels 常量与编解码）。C# 口径：`CalledFunction.cs:98-109`、
//! `FunctionIdentifier.cs:3577-3588`（缺名残桩运行期语义）。

/// CALL_SUPER 编译期哨兵（`ModuleDescriptor.kt:522`）。
pub const CALL_SUPER_SENTINEL: i32 = i32::MIN;
/// TRYCALL_SUPER 编译期哨兵（无 super 折 NOP，`ModuleDescriptor.kt:525`）。
pub const TRY_CALL_SUPER_SENTINEL: i32 = i32::MIN + 1;
/// 导入编号上界（`ModuleDescriptor.kt:533`；与装载器 FUNC_COUNT_MAX 同量级）。
pub const IMPORT_INDEX_MAX: i32 = 1 << 20;
/// `_CALL.b` bit27：直调物理下标、绕过 dispatch（`ModuleDescriptor.kt:542`，真源 Opcode）。
pub const DIRECT_CALL_FLAG: u32 = 0x0800_0000;
/// `_CALL.b` bit31：TRY 族缺目标时整条语句折 NOP（`Opcode.TRY_FLAG`）。
pub const TRY_CALL_FLAG: i32 = i32::MIN;

/// `_CALL.a` 无法决议（super 缺失 / 导入越域 / 配置错误）——链接期整组拒绝
/// （`CallRelocation.kt:110`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallRelocationError(pub String);

impl std::fmt::Display for CallRelocationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}
impl std::error::Error for CallRelocationError {}

/// 决议结果（调用方据此改写指令字，`CallRelocation.kt:29-50`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CallOutcome {
    /// 模块内调用：绝对物理下标（编译产物基线下标 0 起 + 净偏移）。
    Internal { absolute_index: i32 },
    /// 外部导入：LSC 胜者物理下标（与导入包的链接位置无关）。
    External { absolute_index: i32 },
    /// CALL_SUPER / TRY_CALL_SUPER 命中：绝对物理下标 + 必须置 DIRECT 位。
    SuperCall { absolute_index: i32 },
    /// TRYCALL_SUPER 无前实现：整条语句折 NOP，不写任何返回槽。
    NoSuperNop,
    /// 未解析外部导入（S9 改判）：不带物理下标，链接器按名查缺名残桩表后改写 `a`。
    MissingByName { name: String },
}

/// 导入表条目的最小只读视图（[`crate::import_table::PackageImports`] 实现）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImportEntryView<'a> {
    Resolved {
        name: &'a str,
        import_index: i32,
        physical_index: i32,
    },
    Unresolved {
        name: &'a str,
        import_index: i32,
        reason: &'a str,
    },
}

/// 外部导入表查询缝（`CallRelocation.kt:88` 的 `table.entryAt`）。
pub trait ImportTableView {
    /// 哨兵解码 extIdx → 任一表条目；越域 = `None`（病态产物）。
    fn entry_at(&self, ext_idx: i32) -> Option<ImportEntryView<'_>>;
    /// 表内条目总数（已解析 + 未解析），用于越域诊断。
    fn entry_count(&self) -> usize;
    /// 完整枚举表条目，默认实现遍历 extIdx 并拒绝任何空洞/越界计数；
    /// 高效实现可直接借用自身向量，避免逐槽线性查找。
    fn entries(&self) -> Result<Vec<ImportEntryView<'_>>, String> {
        let count = i32::try_from(self.entry_count())
            .map_err(|_| format!("导入表条目数 {} 超出 i32", self.entry_count()))?;
        let mut out = Vec::with_capacity(self.entry_count());
        for ext_idx in 0..count {
            match self.entry_at(ext_idx) {
                Some(entry) => out.push(entry),
                None => return Err(format!("导入表 extIdx={ext_idx} 为空洞（条目数 {count}）")),
            }
        }
        Ok(out)
    }
}

/// 最终 LSC 的 super 决议缝（`CallRelocation.kt:72` 的 `catalog.superIndexOf`）。
pub trait SuperCatalog {
    /// 本函数的前一同名实现物理下标；无 = 负值。
    fn super_index_of(&self, containing_function: i32) -> i32;
}

/// 外部导入哨兵编码：extIdx → 负下标；越界当场拒绝（`ModuleDescriptor.kt:545-548`）。
pub fn external_sentinel(ext_idx: i32) -> Result<i32, CallRelocationError> {
    if !(0..=IMPORT_INDEX_MAX).contains(&ext_idx) {
        return Err(CallRelocationError(format!(
            "extIdx 越域: {ext_idx}（合法 0..{IMPORT_INDEX_MAX}）"
        )));
    }
    Ok(-(ext_idx + 1))
}

/// 是否外部导入哨兵（先排除两个 super 哨兵，`ModuleDescriptor.kt:551-552`）。
pub fn is_external_sentinel(a: i32) -> bool {
    a < 0 && a != CALL_SUPER_SENTINEL && a != TRY_CALL_SUPER_SENTINEL
}

/// 外部导入哨兵解码；非外部哨兵报错（`ModuleDescriptor.kt:555-558`）。
pub fn external_index_of(a: i32) -> Result<i32, CallRelocationError> {
    if !is_external_sentinel(a) {
        return Err(CallRelocationError(format!("不是外部导入哨兵: {a}")));
    }
    Ok(-(a + 1))
}

/// 决议一个 `_CALL.a`（`CallRelocation.kt:62-106`）。
///
/// - `a`：指令的 `a` 操作数（编译产物形态，未回填）；
/// - `containing_function`：**绝对物理下标**（本调用点所在函数），super 决议对象；
/// - `net_offset`：目标全局起始下标 − 模块编译期自带 base（零基线模块 base=0）；
/// - `imports`：本 Package 的外部导入表（无表但出现外部哨兵 = 配置错误）；
/// - `catalog`：全部模块 + base 的最终 LSC；
/// - `where_`：诊断定位前缀（函数名 + PC 等，可选）。
pub fn resolve_call(
    a: i32,
    containing_function: i32,
    net_offset: i64,
    imports: Option<&dyn ImportTableView>,
    catalog: &dyn SuperCatalog,
    where_: &str,
) -> Result<CallOutcome, CallRelocationError> {
    let at = if where_.is_empty() {
        String::new()
    } else {
        format!("（{where_}）")
    };

    if a == CALL_SUPER_SENTINEL {
        let super_index = catalog.super_index_of(containing_function);
        if super_index < 0 {
            return Err(CallRelocationError(format!(
                "CALL_SUPER 没有前一同名实现（函数物理下标 {containing_function}）{at}"
            )));
        }
        return Ok(CallOutcome::SuperCall { absolute_index: super_index });
    }
    if a == TRY_CALL_SUPER_SENTINEL {
        let super_index = catalog.super_index_of(containing_function);
        return Ok(if super_index < 0 {
            CallOutcome::NoSuperNop
        } else {
            CallOutcome::SuperCall { absolute_index: super_index }
        });
    }
    if is_external_sentinel(a) {
        let ext_idx = external_index_of(a)?;
        let table = imports.ok_or_else(|| {
            CallRelocationError(format!(
                "外部导入哨兵 {a} 出现在没有导入表的 Package 里{at}"
            ))
        })?;
        return match table.entry_at(ext_idx) {
            None => Err(CallRelocationError(format!(
                "外部导入槽越域：extIdx={ext_idx}，导入表共 {} 项{at}",
                table.entry_count()
            ))),
            Some(ImportEntryView::Resolved { physical_index, .. }) => {
                Ok(CallOutcome::External { absolute_index: physical_index })
            }
            Some(ImportEntryView::Unresolved { name, .. }) => {
                Ok(CallOutcome::MissingByName { name: name.to_string() })
            }
        };
    }

    // 判序走到这里时 a 必 >= 0：所有负值要么是 super 哨兵、要么是外部导入哨兵。
    let absolute = a as i64 + net_offset;
    if !(0..=i32::MAX as i64).contains(&absolute) {
        return Err(CallRelocationError(format!(
            "净偏移重定位后下标越界：{a} + {net_offset} = {absolute}{at}"
        )));
    }
    Ok(CallOutcome::Internal { absolute_index: absolute as i32 })
}
