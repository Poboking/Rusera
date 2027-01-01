//! A2 仓储/sysvar 桥：把 VM 对系统变量名的解析与读写收敛到 `rusera-vm-store`。
//!
//! 口径：
//! - `SysVars::resolve` 只返回 `VariableStore::new_system` 的实存 def（204 个：
//!   全局/角色/CSV/标量浮点 + 合成槽 + `FORBID_VAR`）；名字大小写不敏感。
//! - 伪变量（Kotlin `VariableRegistry.kt:392-442`：16 个 `PSEUDO` + 12 个
//!   `GAMEBASE_*`）不进实存 def 表，由 [`SysVars::resolve_pseudo`] 单独返回
//!   [`PseudoVarId`]，供 exec 把 RAND/时钟/GAMEBASE 路由到 RNG/宿主端口。
//! - 读写走 store 公共严格 API（`read_int_def` / `write_int_def` / `read_str_def` /
//!   `write_str_def` / `read_real_def` / `write_real_def`，对应 Kotlin
//!   `VariableStore.kt:724-728`、`:1399-1407` 的 `readInt`/`readStr`/`writeInt`/
//!   `writeStr`/`writeReal` 严格口径；稀疏背板 `readSparse*Oor` 归调用方按
//!   动态下标单独处理，见 `VariableStore.kt:1203-1205`）。
//! - 语义错（`StoreFault` 的非内部项）→ `ErbError::Code(Other)`，文案用 `StoreFault`
//!   的既有中文 `Display`；预算溢出 → `ErbError::Exec(OutOfMemory)`；内部不变量失败
//!   → `ErbError::Internal`。全程不 panic。

use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};

/// 解析热路径用 FNV-1a 64 位替代 SipHash：系统变量名是短 ASCII 标识符，
/// 且 204 项小表无需抗碰撞强度。
#[derive(Default)]
struct FnvHasher(u64);

impl Hasher for FnvHasher {
    #[inline]
    fn finish(&self) -> u64 {
        self.0
    }
    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        let mut h = if self.0 == 0 { 0xcbf2_9ce4_8422_2325 } else { self.0 };
        for &b in bytes {
            h ^= b as u64;
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
        self.0 = h;
    }
}

type FastNameMap<V> = HashMap<String, V, BuildHasherDefault<FnvHasher>>;

use rusera_vm_store::{
    named_system_defs, ErbReal, ErbStr, PseudoKind, Storage, StoreFault, StoreTransactionError,
    VarType, VariableStore,
};
use rusera_vm_types::{CodeErrorKind, ErbError, ExecErrorKind};

/// 伪变量标识（由 `named_system_defs()` 的 `Storage::Pseudo` 行生成，不手抄名字表）。
///
/// `kind` 决定求值通道：`Rand` 走 RNG；`CharaNum` 走角色表计数；`GameBaseInt`/
/// `GameBaseStr` 用 `name()` 查 GAMEBASE；其余为时钟/配置/调试端口。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PseudoVarId {
    name: std::rc::Rc<str>,
    kind: PseudoKind,
    typ: VarType,
}

impl PseudoVarId {
    /// 规范化大写名（`SystemLayout.kt` 导出名），如 `__INT_MAX__`、`GAMEBASE_TITLE`。
    pub fn name(&self) -> &str {
        &self.name
    }

    /// 伪变量种类；RAND 为 1 维（带一个上界下标），其余为 0 维。
    pub fn kind(&self) -> PseudoKind {
        self.kind
    }

    /// 值类型：整数（`VarType::Int`）或字符串（`VarType::Str`）。
    pub fn typ(&self) -> VarType {
        self.typ
    }

    /// 是否整数类伪变量（`pseudoInt`，`VariableStore.kt:3888-3900`）。
    pub fn is_int(&self) -> bool {
        self.typ == VarType::Int
    }

    /// 是否字符串类伪变量（`pseudoStr`，`VariableStore.kt:3902-3912`）。
    pub fn is_str(&self) -> bool {
        self.typ == VarType::Str
    }

    /// 下标个数：`RAND` 需 1 个上界下标，其余 0 个（`VariableStore.kt:3943+`）。
    pub fn arity(&self) -> usize {
        if self.kind == PseudoKind::Rand { 1 } else { 0 }
    }
}

/// 系统变量仓储桥（A2）：`VariableStore::new_system` + 名字索引 + 伪变量索引。
pub struct SysVars {
    store: VariableStore,
    by_name: FastNameMap<u32>,
    pseudo_by_name: FastNameMap<u32>,
    /// 伪变量定义表（下标即 `pseudo_by_name` 的值；`PseudoVarId::name` 为 `Rc<str>`，
    /// 克隆只增引用计数不分配）。
    pseudo_list: Vec<PseudoVarId>,
    /// 保留整数系统槽的稳定 def id（store 定义表在桥生命周期内不变）。
    result_id: Option<u32>,
    count_id: Option<u32>,
}

impl SysVars {
    /// 建一个 4.981 系统变量仓储（`chara_count` 个角色槽；调用方通常传 128）。
    pub fn new(chara_count: usize) -> Self {
        Self::from_store(VariableStore::new_system(chara_count))
    }

    /// 用已构造好的系统 store 建桥（`VariableSizes` 注入：宿主按 `VariableSize.csv` 调和后的
    /// 尺寸建 [`VariableStore::new_system_with_sizes`]，再交 [`KernelExec::set_system_store`]）。
    /// `by_name` 从 `store.defs()` 重建；`pseudo_by_name` 与尺寸无关（`named_system_defs` 的 Pseudo 行）。
    pub fn from_store(store: VariableStore) -> Self {
        let mut by_name: FastNameMap<u32> =
            HashMap::with_capacity_and_hasher(store.def_count(), Default::default());
        for (id, def) in store.defs().iter().enumerate() {
            by_name.insert(crate::source::upper_ident(&def.name), id as u32);
        }
        let mut pseudo_by_name: FastNameMap<u32> = FastNameMap::default();
        let mut pseudo_list: Vec<PseudoVarId> = Vec::new();
        for nd in named_system_defs() {
            if nd.storage == Storage::Pseudo {
                if let Some(kind) = nd.pseudo {
                    let up = crate::source::upper_ident(&nd.name);
                    let idx = pseudo_list.len() as u32;
                    pseudo_list.push(PseudoVarId {
                        name: std::rc::Rc::from(nd.name.as_str()),
                        kind,
                        typ: nd.typ,
                    });
                    pseudo_by_name.insert(up, idx);
                }
            }
        }
        let result_id = by_name.get("RESULT").copied();
        let count_id = by_name.get("COUNT").copied();
        Self { store, by_name, pseudo_by_name, pseudo_list, result_id, count_id }
    }

    /// `RESULT` 实存定义 id；构造桥时缓存，热路径无需字符串哈希。
    #[inline]
    pub(crate) fn result_id(&self) -> Option<u32> {
        self.result_id
    }

    /// `COUNT` 实存定义 id；构造桥时缓存，热路径无需字符串哈希。
    #[inline]
    pub(crate) fn count_id(&self) -> Option<u32> {
        self.count_id
    }

    /// 解析实存系统变量名（ASCII 热路径 + 非 ASCII Unicode 大写折叠）。
    /// 伪变量返回 `None`，改用 [`Self::resolve_pseudo`]。
    pub fn resolve(&self, name: &str) -> Option<u32> {
        if name.is_empty() {
            return None;
        }
        if let Some(id) = self.by_name.get(name) {
            return Some(*id);
        }
        self.by_name.get(&crate::source::upper_ident(name)).copied()
    }

    /// 解析伪变量名（大小写不敏感；16 个 `PSEUDO` + 12 个 `GAMEBASE_*`）。
    pub fn resolve_pseudo(&self, name: &str) -> Option<PseudoVarId> {
        self.pseudo_index(name).and_then(|i| self.pseudo_list.get(i as usize).cloned())
    }

    fn pseudo_index(&self, name: &str) -> Option<u32> {
        if name.is_empty() {
            return None;
        }
        if let Some(id) = self.pseudo_by_name.get(name) {
            return Some(*id);
        }
        self.pseudo_by_name.get(&crate::source::upper_ident(name)).copied()
    }

    /// 伪变量名（UTF-16 单元）→ 伪变量表下标；热路径零堆分配。
    pub(crate) fn resolve_pseudo_units_index(&self, units: &[u16]) -> Option<u32> {
        let mut buf = [0u8; 128];
        if let Some(key) = uppercase_ascii_units(units, &mut buf) {
            return self.pseudo_by_name.get(key).copied();
        }
        self.pseudo_index(&String::from_utf16_lossy(units))
    }

    /// 按伪变量表下标取定义（缓存命中路径用）。
    pub(crate) fn pseudo_at(&self, idx: u32) -> Option<&PseudoVarId> {
        self.pseudo_list.get(idx as usize)
    }

    /// 同 [`Self::resolve`]，但直接吃 image 的 UTF-16 名字单元：热读路径把 ASCII
    /// 单元大写进栈缓冲后以 `&str` 查大写键表，不落堆；超长/非 ASCII（系统变量名
    /// 理论上均为 ASCII 标识符）回退 [`Self::resolve`] 保语义。
    pub fn resolve_units(&self, units: &[u16]) -> Option<u32> {
        let mut buf = [0u8; 128];
        if let Some(key) = uppercase_ascii_units(units, &mut buf) {
            return self.by_name.get(key).copied();
        }
        self.resolve(&String::from_utf16_lossy(units))
    }

    /// 同 [`Self::resolve_pseudo`]，UTF-16 热路径零堆分配（回退同上）。
    pub fn resolve_pseudo_units(&self, units: &[u16]) -> Option<PseudoVarId> {
        self.resolve_pseudo_units_index(units)
            .and_then(|i| self.pseudo_list.get(i as usize).cloned())
    }

    /// 实存 def 的只读定义（供调用方查 rank/dims/typ；未知 id → `None`）。
    pub fn def(&self, id: u32) -> Option<&rusera_vm_store::VarDef> {
        self.store.def_by_id(id)
    }

    /// 角色槽个数。
    pub fn chara_count(&self) -> usize {
        self.store.chara_count()
    }

    /// 只读访问底层 store（供 exec 的存档/调试/预算接线；不替代本桥方法）。
    pub fn store(&self) -> &VariableStore {
        &self.store
    }

    /// 可变访问底层 store（供 exec 装预算/切换浮点帧等）。
    pub fn store_mut(&mut self) -> &mut VariableStore {
        &mut self.store
    }

    /// 读整数（严格）：类型不符 / 下标数不符 / 越界 / IsForbid / 只读约束均在
    /// 读路径触发；角色下标先于分量下标校验。
    pub fn read_int(&self, def: u32, idx: &[i64]) -> Result<i64, ErbError> {
        match self.store.read_int_def(def, idx) {
            Ok(v) => Ok(v),
            Err(f) => {
                let name = self.store.def_by_id(def).map(|d| d.name.as_str());
                Err(map_fault_at(name, "read_int", idx, f))
            }
        }
    }

    /// 写整数（严格）：类型 → 可写 → 下标（Kotlin `writeIntEntry`，`VariableStore.kt:1419-1453`）。
    pub fn write_int(&mut self, def: u32, idx: &[i64], v: i64) -> Result<(), ErbError> {
        match self.store.write_int_def(def, idx, v) {
            Ok(()) => Ok(()),
            Err(f) => {
                let name = self.store.def_by_id(def).map(|d| d.name.as_str());
                Err(map_fault_at(name, "write_int", idx, f))
            }
        }
    }

    /// 读字符串（严格）：返回 `ErbStr` 的独立句柄（内部为共享 `Rc`）。
    pub fn read_str(&self, def: u32, idx: &[i64]) -> Result<ErbStr, ErbError> {
        match self.store.read_str_def(def, idx) {
            Ok(v) => Ok(v.clone()),
            Err(f) => {
                let name = self.store.def_by_id(def).map(|d| d.name.as_str());
                Err(map_fault_at(name, "read_str", idx, f))
            }
        }
    }

    /// 写字符串（严格）：先校验类型/可写/下标再驻留入池（`VariableStore.kt:1456+`）。
    pub fn write_str(&mut self, def: u32, idx: &[i64], v: ErbStr) -> Result<(), ErbError> {
        match self.store.write_str_def(def, idx, &v) {
            Ok(()) => Ok(()),
            Err(f) => {
                let name = self.store.def_by_id(def).map(|d| d.name.as_str());
                Err(map_fault_at(name, "write_str", idx, f))
            }
        }
    }

    /// 读浮点（严格）：仅 `Float*` lane；整数/字符串变量报「不是浮点变量」。
    pub fn read_real(&self, def: u32, idx: &[i64]) -> Result<ErbReal, ErbError> {
        match self.store.read_real_def(def, idx) {
            Ok(v) => Ok(v),
            Err(f) => {
                let name = self.store.def_by_id(def).map(|d| d.name.as_str());
                Err(map_fault_at(name, "read_real", idx, f))
            }
        }
    }

    /// 写浮点（严格）：仅可写 `Float*` lane；`RESULTF` 为 0 维标量。
    pub fn write_real(&mut self, def: u32, idx: &[i64], v: ErbReal) -> Result<(), ErbError> {
        match self.store.write_real_def(def, idx, v) {
            Ok(()) => Ok(()),
            Err(f) => {
                let name = self.store.def_by_id(def).map(|d| d.name.as_str());
                Err(map_fault_at(name, "write_real", idx, f))
            }
        }
    }

    /// 批量写整数（Kotlin `VariableStore.setValues` 的 registry 路径）：
    /// 下标按最后一维从 `indices.last()` 起连续递增；先用 `check_element` 逐项预检
    /// （越界/维数不符/IsForbid），全过后再写，避免半写入。
    pub fn set_values_int(&mut self, name: &str, indices: &[i64], values: &[i64]) -> Result<(), ErbError> {
        let Some(id) = self.resolve(name) else {
            if let Some(p) = self.resolve_pseudo(name) {
                return Err(code_fault(&format!("试图赋值给伪变量\"{}\"", p.name())));
            }
            return Err(code_fault(&format!("未定义的变量 {name}")));
        };
        let Some(def) = self.store.def_by_id(id) else {
            return Err(ErbError::Internal { at: "sysvar", detail: "system variable definition missing".into() });
        };
        if def.typ != VarType::Int {
            return Err(code_fault(&format!("变量 {} 不是整数数组", def.name)));
        }
        let idxs = shifted_indices(indices, values.len());
        for ix in &idxs {
            self.store.check_element(id, ix).map_err(map_fault)?;
        }
        for (ix, &v) in idxs.iter().zip(values.iter()) {
            self.store.write_int_def(id, ix, v).map_err(map_fault)?;
        }
        Ok(())
    }

    /// 批量写字符串（同上，走 `write_str_def`）。
    pub fn set_values_str(&mut self, name: &str, indices: &[i64], values: &[ErbStr]) -> Result<(), ErbError> {
        let Some(id) = self.resolve(name) else {
            if let Some(p) = self.resolve_pseudo(name) {
                return Err(code_fault(&format!("试图赋值给伪变量\"{}\"", p.name())));
            }
            return Err(code_fault(&format!("未定义的变量 {name}")));
        };
        let Some(def) = self.store.def_by_id(id) else {
            return Err(ErbError::Internal { at: "sysvar", detail: "system variable definition missing".into() });
        };
        if def.typ != VarType::Str {
            return Err(code_fault(&format!("变量 {} 不是字符串数组", def.name)));
        }
        let def_name = def.name.clone();
        let idxs = shifted_indices(indices, values.len());
        for ix in &idxs {
            self.store
                .check_element(id, ix)
                .map_err(|f| map_fault_at(Some(&def_name), "set_values_str", ix, f))?;
        }
        // 预算只在 run_transaction 提交时按整体增量扣；任一写入/预算失败都不改原 store，
        // 不留下「前几格已写、后几格 OOM」的半写状态。
        let outcome = self.store.run_transaction(false, |trial| {
            for (ix, v) in idxs.iter().zip(values.iter()) {
                trial
                    .write_str_def(id, ix, v)
                    .map_err(|f| map_fault_at(Some(&def_name), "set_values_str", ix, f))?;
            }
            Ok(())
        });
        match outcome {
            Ok(()) => Ok(()),
            Err(StoreTransactionError::Operation(e)) => Err(e),
            Err(StoreTransactionError::Budget(f)) => {
                Err(map_fault_at(Some(&def_name), "set_values_str(commit)", &[], f))
            }
        }
    }
}

/// 把 UTF-16 名字单元按 ASCII 大写进 `buf`，返回可查 HashMap 的 `&str`。
/// 空切片 / 超长 / 含非 ASCII 单元 → `None`（调用方回退堆路径）。
fn uppercase_ascii_units<'a>(units: &[u16], buf: &'a mut [u8]) -> Option<&'a str> {
    if units.is_empty() || units.len() > buf.len() {
        return None;
    }
    for (i, &u) in units.iter().enumerate() {
        if u >= 128 {
            return None;
        }
        buf[i] = (u as u8).to_ascii_uppercase();
    }
    std::str::from_utf8(&buf[..units.len()]).ok()
}

/// 把起始下标展开为每个右值元素的下标：空下标按 Kotlin `setValues` 补 `[0]`，
/// 最后一维从 `start` 连续 +1。
fn shifted_indices(indices: &[i64], n: usize) -> Vec<Vec<i64>> {
    let base: Vec<i64> = if indices.is_empty() { vec![0] } else { indices.to_vec() };
    let last = base.len() - 1;
    let start = base[last];
    (0..n)
        .map(|i| {
            let mut ix = base.clone();
            ix[last] = start.saturating_add(i as i64);
            ix
        })
        .collect()
}

/// `StoreFault` → `ErbError`：
/// - 脚本语义错（Kotlin `CodeEE` 族）→ `ErbError::Code { kind: Other, line: -1 }`，文案原样保留；
/// - 预算溢出（`StoreFault::OutOfMemory`）→ `ErbError::Exec { kind: OutOfMemory, line: -1 }`；
/// - 内部不变量失败（`Internal` / `PoolOutOfRange` / `BadRef`）→ `ErbError::Internal`。
pub(crate) fn map_fault(fault: StoreFault) -> ErbError {
    match fault {
        StoreFault::Internal(detail) => ErbError::Internal {
            at: "sysvar",
            detail: detail.to_string(),
        },
        StoreFault::BadRef => ErbError::Internal {
            at: "sysvar",
            detail: "bad variable reference".to_string(),
        },
        StoreFault::OutOfMemory(o) => ErbError::Exec {
            kind: ExecErrorKind::OutOfMemory,
            message: ErbStr::from_str(&o.to_string()),
            line: -1,
        },
        other @ StoreFault::PoolOutOfRange { .. } => ErbError::Internal {
            at: "sysvar",
            detail: other.to_string(),
        },
        other => ErbError::Code {
            kind: CodeErrorKind::Other,
            message: ErbStr::from_str(&other.to_string()),
            line: -1,
        },
    }
}

/// 给系统变量读写的 `StoreFault` 保留变量名、操作与下标上下文，再按统一规则映射。
fn map_fault_at(name: Option<&str>, op: &str, idx: &[i64], fault: StoreFault) -> ErbError {
    let detail = fault.to_string();
    let context = format!("{}[{op}({idx:?})]: {detail}", name.unwrap_or("<unknown>"));
    match fault {
        StoreFault::Internal(_) => ErbError::Internal {
            at: "sysvar",
            detail: context,
        },
        StoreFault::BadRef => ErbError::Internal {
            at: "sysvar",
            detail: context,
        },
        StoreFault::OutOfMemory(_) => ErbError::Exec {
            kind: ExecErrorKind::OutOfMemory,
            message: ErbStr::from_str(&context),
            line: -1,
        },
        other @ StoreFault::PoolOutOfRange { .. } => ErbError::Internal {
            at: "sysvar",
            detail: format!("{} ({context})", other),
        },
        other => map_fault(other),
    }
}

/// 语义错（Kotlin `CodeEE`）→ `ErbError::Code { kind: Other, line: -1 }`，文案原样保留。
fn code_fault(msg: &str) -> ErbError {
    ErbError::Code {
        kind: CodeErrorKind::Other,
        message: ErbStr::from_str(msg),
        line: -1,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::rc::Rc;
    use rusera_vm_store::budget::BudgetSink;

    struct FailStringsAfterArm {
        committed_vars: u64,
        committed_strings: u64,
        armed: Rc<Cell<bool>>,
    }

    impl BudgetSink for FailStringsAfterArm {
        fn try_charge(
            &mut self,
            class: rusera_vm_store::BudgetClass,
            bytes: u64,
        ) -> Result<(), rusera_vm_store::OutOfMem> {
            match class {
                rusera_vm_store::BudgetClass::Variables => {
                    self.committed_vars = self.committed_vars.saturating_add(bytes);
                }
                rusera_vm_store::BudgetClass::Strings => {
                    if self.armed.get() {
                        return Err(rusera_vm_store::OutOfMem {
                            class,
                            requested: bytes,
                            committed: self.committed_strings,
                            limit: self.committed_strings,
                        });
                    }
                    self.committed_strings = self.committed_strings.saturating_add(bytes);
                }
            }
            Ok(())
        }

        fn uncharge(&mut self, class: rusera_vm_store::BudgetClass, bytes: u64) {
            match class {
                rusera_vm_store::BudgetClass::Variables => {
                    self.committed_vars = self.committed_vars.saturating_sub(bytes);
                }
                rusera_vm_store::BudgetClass::Strings => {
                    self.committed_strings = self.committed_strings.saturating_sub(bytes);
                }
            }
        }
    }

    #[test]
    fn resolve_is_case_insensitive_and_separates_pseudo() {
        let sys = SysVars::new(128);
        assert!(sys.resolve("TALENT").is_some());
        assert_eq!(sys.resolve("talent"), sys.resolve("Talent"));
        assert_eq!(sys.resolve("cflag"), sys.resolve("CFLAG"));
        assert!(sys.resolve("flag").is_some());
        assert!(sys.resolve("RandData").is_some());
        assert!(sys.resolve("resultf").is_some());
        assert!(sys.resolve("").is_none());
        assert!(sys.resolve("NO_SUCH_SYSVAR").is_none());
        assert!(sys.resolve("RAND").is_none());
        assert!(sys.resolve("CHARANUM").is_none());
        let p = sys.resolve_pseudo("rand").expect("RAND is pseudo");
        assert_eq!(p.kind(), PseudoKind::Rand);
        assert_eq!(p.name(), "RAND");
        assert_eq!(p.arity(), 1);
        let cn = sys.resolve_pseudo("CharaNum").expect("CHARANUM is pseudo");
        assert_eq!(cn.kind(), PseudoKind::CharaNum);
        assert_eq!(cn.arity(), 0);
        assert!(sys.resolve_pseudo("TALENT").is_none());
    }

    #[test]
    fn resolve_units_matches_str_path_and_pseudo() {
        let sys = SysVars::new(128);
        let units = |s: &str| s.encode_utf16().collect::<Vec<u16>>();
        for name in ["TALENT", "talent", "cflag", "CFLAG", "RandData", "resultf"] {
            assert_eq!(sys.resolve_units(&units(name)), sys.resolve(name), "{name}");
        }
        assert!(sys.resolve_units(&units("NO_SUCH_SYSVAR")).is_none());
        assert!(sys.resolve_units(&units("RAND")).is_none()); // 伪变量不在实存表
        assert!(sys.resolve_units(&[]).is_none());
        let rand = sys.resolve_pseudo_units(&units("rand")).expect("RAND pseudo");
        assert_eq!(rand.kind(), PseudoKind::Rand);
        assert_eq!(
            sys.resolve_pseudo_units(&units("CharaNum")).map(|p| p.kind()),
            Some(PseudoKind::CharaNum)
        );
        assert!(sys.resolve_pseudo_units(&units("TALENT")).is_none());
        assert!(sys.resolve_pseudo_units(&[]).is_none());
        // 非 ASCII / 超长输入走堆回退分支：未知名均为 None 且不 panic。
        let non_ascii = "変数".encode_utf16().collect::<Vec<u16>>();
        assert!(sys.resolve_units(&non_ascii).is_none());
        assert!(sys.resolve_pseudo_units(&non_ascii).is_none());
        let long = "A".repeat(140).encode_utf16().collect::<Vec<u16>>();
        assert!(sys.resolve_units(&long).is_none());
    }

    #[test]
    fn set_values_str_budget_commit_failure_leaves_no_partial_writes() {
        let mut sys = SysVars::new(3);
        let before0 = sys.read_str(sys.resolve("RESULTS").unwrap(), &[0]).unwrap();
        let before1 = sys.read_str(sys.resolve("RESULTS").unwrap(), &[1]).unwrap();
        let armed = Rc::new(Cell::new(false));
        sys.store_mut()
            .install_budget(Box::new(FailStringsAfterArm {
                committed_vars: 0,
                committed_strings: 0,
                armed: armed.clone(),
            }))
            .unwrap();
        armed.set(true);
        let err = sys
            .set_values_str(
                "RESULTS",
                &[0],
                &[ErbStr::from_str("first"), ErbStr::from_str("second")],
            )
            .unwrap_err();
        assert!(matches!(
            err,
            ErbError::Exec { kind: ExecErrorKind::OutOfMemory, .. }
        ));
        let id = sys.resolve("RESULTS").unwrap();
        assert_eq!(sys.read_str(id, &[0]).unwrap(), before0);
        assert_eq!(sys.read_str(id, &[1]).unwrap(), before1);

        armed.set(false);
        sys.set_values_str(
            "RESULTS",
            &[0],
            &[ErbStr::from_str("first"), ErbStr::from_str("second")],
        )
        .unwrap();
        assert_eq!(
            String::from_utf16_lossy(sys.read_str(id, &[1]).unwrap().units()),
            "second"
        );
    }

    #[test]
    fn non_ascii_case_folding_uses_unicode_upper() {
        assert_eq!(crate::source::upper_ident("straße"), "STRASSE");
        assert_eq!(crate::source::upper_ident("éclair"), "ÉCLAIR");
        let sys = SysVars::new(3);
        assert!(sys.resolve("éclair").is_none());
    }
}
