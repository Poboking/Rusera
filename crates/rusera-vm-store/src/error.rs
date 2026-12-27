//! store 错误族与预算记账类型（蓝图 §2.2.3 / §2.3.1 / §2.3.2）。

use std::fmt;

use crate::layout::VarType;

/// 蓝图 §2.3.1 `BudgetClass`：store 只触碰这两类。
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum BudgetClass {
    Variables,
    Strings,
}
#[cfg(test)]
mod regression_tests {
    use super::*;

    #[test]
    fn out_of_mem_display_uses_chinese_store_diagnostics_with_all_accounting_fields() {
        let oom = OutOfMem { class: BudgetClass::Strings, requested: 64, committed: 12, limit: 40 };
        let text = oom.to_string();
        assert_eq!(text, "内存不足：类别=Strings 请求=64 已提交=12 上限=40");
        assert!(!text.contains("out of memory"));
    }
}

/// 蓝图 §2.3.2/§2.3.3 `OutOfMem { class, requested, committed, limit }`。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct OutOfMem {
    pub class: BudgetClass,
    pub requested: u64,
    pub committed: u64,
    pub limit: u64,
}

impl fmt::Display for OutOfMem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "内存不足：类别={:?} 请求={} 已提交={} 上限={}",
            self.class, self.requested, self.committed, self.limit
        )
    }
}

/// store 层错误。文案照 `poc/poc-varstore.md`（Kotlin `VariableStore.kt:4040-4168`
/// 错误族与 `specs/error-texts.yaml` 同源），`Display` 输出与 POC `fail_text` 一致。
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum StoreFault {
    Forbid {
        name: String,
    },
    ArgCount {
        name: String,
        expected: usize,
        got: usize,
    },
    CharaOor {
        name: String,
        arg_no: i64,
        val: i64,
    },
    Oor {
        name: String,
        arg_no: i64,
        val: i64,
    },
    NotInt {
        name: String,
        actual: VarType,
        /// 用户变量（`#DIM` 声明）走 `UserVar` 基类文案；系统定义走 `wrongTypeError`。
        user: bool,
    },
    NotStr {
        name: String,
        actual: VarType,
        user: bool,
    },
    NotIntWrite {
        name: String,
        actual: VarType,
        user: bool,
    },
    NotStrWrite {
        name: String,
        actual: VarType,
        user: bool,
    },
    NotFloat {
        name: String,
    },
    NotWritable {
        name: String,
    },
    /// `ZeroDVarHasArg`（VariableStore.kt `checkFloatScalarSlot`）。
    ZeroDArg {
        name: String,
    },
    /// `LOCALF` 无函数帧（`VariableStore.kt:1030-1045`）。
    FloatLocalOutsideFrame {
        name: String,
    },
    /// `DynamicFloatUserVar.arr()`（`VariableStore.kt:507-508`）。
    DynamicOutsideScope {
        name: String,
    },
    Undefined {
        name: String,
    },
    /// 内部不变量失败。经变量读写入口上报时消息尾部附变量名（见 store `fault`）。
    Internal(String),
    PoolOutOfRange {
        id: u32,
        size: usize,
    },
    OutOfMemory(OutOfMem),
    BadRef,
    /// REF 槽尚未绑定目标（`LangKey.EmptyRefVar`）：
    /// Kotlin `VarErrorText.kt:61-63`（`emptyRefVar`）/ `VariableStore.kt:1620-1624`、
    /// `:4136-4137`；文案 zhs 与 `rusera-vm-tables` 的 `error_texts.rs` 行 `EmptyRefVar` 一致。
    EmptyRef {
        name: String,
    },
    /// 1D 越界稀疏覆盖层容量已满；写入必须显式失败而非静默丢弃。
    SparseFull {
        name: String,
        kind: &'static str,
        limit: usize,
    },
    /// 定义试图复用同一存储槽但行宽/角色容量与现有列不一致；拒绝破坏已有数据。
    ColumnShapeConflict {
        name: String,
        storage: &'static str,
        expected: usize,
        found: usize,
    },
    /// 已存在同名定义；拒绝后写者静默遮蔽旧 def id 与其可读数据。
    DuplicateName {
        name: String,
        previous_id: u32,
    },
}

/// `wrongTypeError` 的实型标签（`VariableStore.kt:1141-1148`: FLOAT→浮点、STR→字符串、INT→整数）。
fn type_label(typ: VarType) -> &'static str {
    match typ {
        VarType::Int => "整数",
        VarType::Str => "字符串",
        VarType::Float => "浮点",
        VarType::Ref => "引用",
    }
}

impl fmt::Display for StoreFault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StoreFault::Forbid { name } => {
                write!(f, "变量 {name} 的尺寸为 0（IsForbid），不可使用")
            }
            StoreFault::ArgCount { name, expected, got } => {
                write!(f, "变量 {name} 需要 {expected} 个下标（实际 {got}）")
            }
            StoreFault::CharaOor { name, arg_no, val } => write!(
                f,
                "角色数组变量\"{name}\"的第{arg_no}个变量({val})超出角色登记编号的最大范围"
            ),
            StoreFault::Oor { name, arg_no, val } => {
                write!(f, "数组变量\"{name}\"的第{arg_no}参数({val})超出数组范围")
            }
            // 类型错文案两路来源（Kotlin 实测）：
            // - 用户变量（`UserVar` 基类 `UserVariables.kt:1885-1899`）：整/串跨型 →
            //   「不是整数变量」/「不是字符串变量」；写跨型未覆写故落到基类
            //   「是常量，不能赋值」；浮点覆写 `VariableStore.kt:448-458` 四句实型文案。
            // - 系统定义 `wrongTypeError`（`VariableStore.kt:1141-1148`）：恒为
            //   「是{实型}变量，不能{动作}」。
            StoreFault::NotInt { name, actual, user } => {
                if *user && *actual != VarType::Float {
                    write!(f, "变量 {name} 不是整数变量")
                } else {
                    write!(f, "变量 {name} 是{}变量，不能当整数读取", type_label(*actual))
                }
            }
            StoreFault::NotStr { name, actual, user } => {
                if *user && *actual != VarType::Float {
                    write!(f, "变量 {name} 不是字符串变量")
                } else {
                    write!(f, "变量 {name} 是{}变量，不能当字符串读取", type_label(*actual))
                }
            }
            StoreFault::NotIntWrite { name, actual, user } => {
                if *user && *actual != VarType::Float {
                    write!(f, "变量 {name} 是常量，不能赋值")
                } else {
                    write!(f, "变量 {name} 是{}变量，不能写入整数", type_label(*actual))
                }
            }
            StoreFault::NotStrWrite { name, actual, user } => {
                if *user && *actual != VarType::Float {
                    write!(f, "变量 {name} 是常量，不能赋值")
                } else {
                    write!(f, "变量 {name} 是{}变量，不能写入字符串", type_label(*actual))
                }
            }
            // resolveFloatEntry（VariableStore.kt:818-825）。
            StoreFault::NotFloat { name } => write!(f, "变量 {name} 不是浮点变量"),
            StoreFault::NotWritable { name } => write!(f, "变量 {name} 是常量，不能赋值"),
            StoreFault::ZeroDArg { name } => {
                write!(f, "变量\"{name}\"不是数组却带了一个参数")
            }
            StoreFault::FloatLocalOutsideFrame { name } => {
                write!(f, "变量 {name} 只能在函数内使用")
            }
            StoreFault::DynamicOutsideScope { name } => {
                write!(f, "动态变量 {name} 在当前作用域外被访问")
            }
            // 未定义变量带输入名：Kotlin `CodeEE("未定义的变量 $name")`；
            // 官方 `NotDefinedVar` 也带 `{0}`（1.824 Lang.cs:2218 / 4.981 Lang.cs:762）。
            StoreFault::Undefined { name } => write!(f, "未定义的变量 {name}"),
            StoreFault::Internal(s) => write!(f, "内部错误：{s}"),
            StoreFault::PoolOutOfRange { id, size } => {
                write!(f, "字符串驻留池下标 {id} 越界（池大小 {size}）")
            }
            StoreFault::OutOfMemory(o) => write!(f, "{o}"),
            StoreFault::BadRef => f.write_str("内部错误：bad variable reference"),
            StoreFault::EmptyRef { name } => {
                write!(f, "引用类型变量\"{name}\"缺少引用对象")
            }
            StoreFault::SparseFull { name, kind, limit } => {
                write!(f, "变量 {name} 的{kind}稀疏覆盖层已达容量上限 {limit}，拒绝新下标写入")
            }
            StoreFault::ColumnShapeConflict { name, storage, expected, found } => write!(
                f,
                "变量 {name} 的 {storage} 槽已有列长度 {found}，与新定义所需 {expected} 不一致"
            ),
            StoreFault::DuplicateName { name, previous_id } => write!(
                f,
                "变量 {name} 重复定义（已登记为 def {previous_id}），拒绝静默遮蔽"
            ),
        }
    }
}

impl std::error::Error for StoreFault {}
