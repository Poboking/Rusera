//! 变量存储 / 符号查询端口（W28-L3）。
//!
//! 端口层只定义契约：`DT_COLUMN_NAMES` / `DT_SELECT` / `DT_TOXML` 的
//! RESULTS/RESULT 数组写回，以及 `ISDEFINED` / `ENUMVAR*` / `ENUMMACRO*` 的
//! 符号表查询。真实实现由 exec/host 注入（委托 `rusera-vm-store` 的
//! `VariableStore` 与宏/用户变量注册表），builtins 不直接持有存储。
//!
//! 语义信源：
//! - DT 结果数组写：`core-vm/.../fn/MapDataTableMethods.kt:1013-1024`
//!   （DT_COLUMN_NAMES）、`:1424-1433`（DT_SELECT）、`:1653-1658`（DT_TOXML）；
//! - ENUM/ISDEFINED：`core-vm/.../fn/SymbolQueryMethods.kt:54-60`、`:282-324`。

use rusera_vm_types::{ErbError, ErbStr};

/// 符号枚举类别（Kotlin `SymbolQueryMethods.kt:135` `EnumKind`）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum EnumKind {
    /// 系统/用户变量（`ENUMVAR*`）。
    Variable,
    /// 宏（`ENUMMACRO*`）。
    Macro,
    /// 用户函数（`ENUMFUNC*`；本 lane 暂未放行，端口先备齐）。
    Function,
}

/// 枚举匹配动作（Kotlin `SymbolQueryMethods.kt:138` `EnumAction`）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EnumAction {
    BeginsWith,
    EndsWith,
    With,
}

/// 用户函数种类（Kotlin `SymbolQueryMethods.kt:67-83` `UserFunctionKind`）。
/// `EXISTFUNCTION` 位码：Plain=1 / IntMethod=2 / StringMethod=3 / 缺失=0；
/// `EXISTMETH` 只区分方法：IntMethod=1 / StringMethod=2 / 其余=0。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UserFuncKind {
    /// 普通 `@label` 函数（EXISTFUNCTION 位 1；EXISTMETH 返 0）。
    Plain,
    /// `#FUNCTION` 数值方法（EXISTFUNCTION 位 2；EXISTMETH 返 1）。
    IntMethod,
    /// `#FUNCTIONS` 字符串方法（EXISTFUNCTION 位 3；EXISTMETH 返 2）。
    StringMethod,
}

/// 变量数组 / 符号表端口。
///
/// 所有方法均为 `&mut self`（写）或 `&self`（读）；实现须对象安全。
/// 缺端口时调用方返回 `CodeErrorKind::Unsupported`（`missing_port`），绝不假成功。
pub trait VariableStorePort {
    /// 一维数组当前长度（`RESULTS` / `RESULT` 或显式目标数组名）。
    /// 对应 Kotlin `c.store.getLength(name, -1)`（`MapDataTableMethods.kt:1013,1425,1653`）。
    fn array_len(&self, name: &str) -> Result<i64, ErbError>;

    /// 写整数一维数组槽 `name[index] = value`。
    fn write_int_var(&mut self, name: &str, index: i64, value: i64) -> Result<(), ErbError>;

    /// 写字符串一维数组槽 `name[index] = value`。
    ///
    /// 字符串按 [`ErbStr`] 的 UTF-16 码元原样搬运（保留孤立代理项），
    /// 端口实现不得经 `String`/`from_utf16_lossy` 中转。
    fn write_str_var(&mut self, name: &str, index: i64, value: &ErbStr) -> Result<(), ErbError>;

    /// 读一维整数数组槽 `name[index]`（DT_ROW_REMOVE 的 id 数组、
    /// DT_ROW_ADD/SET 的整型值数组）。默认未实现；exec 适配器覆盖，测试 fake 按需实现。
    fn read_int_var(&self, name: &str, index: i64) -> Result<i64, ErbError> {
        let _ = (name, index);
        Err(ErbError::Internal {
            at: "VariableStorePort::read_int_var",
            detail: "该端口未实现整数数组读".to_string(),
        })
    }

    /// 读一维字符串数组槽 `name[index]`（DT_ROW_ADD/SET 的列名与字符串值数组）。
    ///
    /// 返回 UTF-16 码元无损的 [`ErbStr`]（允许孤立代理项）。
    fn read_str_var(&self, name: &str, index: i64) -> Result<ErbStr, ErbError> {
        let _ = (name, index);
        Err(ErbError::Internal {
            at: "VariableStorePort::read_str_var",
            detail: "该端口未实现字符串数组读".to_string(),
        })
    }

    /// 数组元素是否为字符串存储（DT_ROW_ADD/SET 的 anyArray 按此分流 str/int；
    /// 对应 Kotlin `e.isStrAt(2)` 的静态类型判定，MapDataTableMethods.kt:1125,1213）。
    fn array_is_str(&self, name: &str) -> Result<bool, ErbError> {
        let _ = name;
        Err(ErbError::Internal {
            at: "VariableStorePort::array_is_str",
            detail: "该端口未实现数组元素类型查询".to_string(),
        })
    }

    /// 写字符串变量槽（多维下标）：标量 `[]`、一维数组 `[i]`、角色字符串 `[role, elem]`。
    /// exec 适配器直接落 `VariableStore::write_str_def`（Kotlin `xmlWriteBack` 按
    /// `VarRef.indices` 运行期求值后原样写回，XmlMethods.kt:292-299）。
    /// 默认实现把单下标委托给 [`write_str_var`]；多维/标量由真实适配器覆盖。
    fn write_str_var_at(
        &mut self,
        name: &str,
        indices: &[i64],
        value: &ErbStr,
    ) -> Result<(), ErbError> {
        match indices {
            [i] => self.write_str_var(name, *i, value),
            _ => Err(ErbError::Internal {
                at: "VariableStorePort::write_str_var_at",
                detail: format!("{name} 多维/标量字符串写回未由该端口实现支持"),
            }),
        }
    }

    /// `ISDEFINED(name)`：符号（宏/变量）是否已定义。
    /// 口径由宿主实现（Kotlin `SymbolQueryMethods.kt:54-60` 查 `macroNames`
    /// 且大小写不敏感；lead 接线时可合并变量表）。
    fn is_defined(&self, name: &str) -> Result<bool, ErbError>;

    /// 某类符号的全量名（**源表顺序**，不排序）；builtins 侧再做
    /// 前缀/后缀/包含过滤（`SymbolQueryMethods.kt:282-302`）。
    fn enum_names(&self, kind: EnumKind) -> Result<Vec<String>, ErbError>;

    /// `EXISTFUNCTION` / `EXISTMETH`：按大写名查用户函数种类；缺省 `None`
    /// （exec 侧用户函数元数据表未接入时，两函数按缺失返 0，不伪造存在）。
    fn user_function_kind(&self, _name: &str) -> Result<Option<UserFuncKind>, ErbError> {
        Ok(None)
    }

    /// `GETDOINGFUNCTION`：当前正在执行的用户函数名；缺省 `None` → 空串
    /// （Kotlin `SymbolQueryMethods.kt:114-116`：`doingFunction ?: ""`）。
    fn doing_function(&self) -> Result<Option<String>, ErbError> {
        Ok(None)
    }
}
