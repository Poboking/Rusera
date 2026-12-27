//! 内核符号查询元数据的唯一权威：`#DEFINE` 宏名表、用户函数种类、RELATION 逆引关键词。
//!
//! 这些数据全部由装配/装载侧注入、不属存档内容，也不参与变量存储的布局/预算/事务值语义。
//! 本模块只承载纯数据与单线程共享句柄：`VariableStore` 的兼容同名 API 与 `KernelExec`
//! 的符号查询都指向同一个 [`SymbolService`]（`Rc<RefCell<SymbolMetadata>>`），不再各持副本。
//!
//! 读取约定：
//! - `macro_names` / `user_function_kinds` / `relation_keywords` 返回 [`Ref`] 借用守卫，热路径
//!   直接借用内部表，不整表克隆；调用方勿在持有守卫时再次写同一服务（会按 `RefCell` 契约 panic）。
//! - `user_function_kind` 标量查找对规范大写名零分配；仅含 ASCII 小写时按历史语义分配大写回退。
//! - 用户函数种类内部用 `BTreeMap`，迭代天然按名升序，不依赖随机哈希种子；`kind` 数值约定
//!   1=普通 @label、2=`#FUNCTION`、3=`#FUNCTIONS`。

use std::cell::{Ref, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;

/// 符号元数据本体（权威状态仅存在于共享句柄内的一份）。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SymbolMetadata {
    macro_names: Vec<String>,
    user_func_kinds: BTreeMap<String, u8>,
    relation_keywords: BTreeMap<String, i64>,
}

impl SymbolMetadata {
    /// 规范大写名零分配查种类；含 ASCII 小写时按历史 `to_ascii_uppercase` 回退。
    fn lookup_kind(&self, name: &str) -> Option<u8> {
        if name.bytes().any(|b| b.is_ascii_lowercase()) {
            self.user_func_kinds
                .get(&name.to_ascii_uppercase())
                .copied()
        } else {
            self.user_func_kinds.get(name).copied()
        }
    }
}

/// 单线程共享的符号元数据权威句柄。`Clone` 仅增加 `Rc` 引用计数（同一份数据，修改互见）。
///
/// 非 `Send`/`Sync`，与 `ErbStr`/`VariableStore` 的内核单线程模型一致。
#[derive(Clone, Default)]
pub struct SymbolService {
    inner: Rc<RefCell<SymbolMetadata>>,
}

impl SymbolService {
    pub fn new() -> Self {
        Self::default()
    }

    /// 共享同一权威状态的另一个句柄（`Rc::clone`，不复制元数据）。
    #[inline]
    pub fn share(&self) -> Self {
        self.clone()
    }

    /// 是否指向同一个权威实例（强一致断言用；克隆句柄/Store 代理/Exec 视图应为 true）。
    pub fn same_instance(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.inner, &other.inner)
    }

    /// 借用完整元数据快照（只读守卫；用于诊断/测试，不复制数据）。
    pub fn borrow_metadata(&self) -> Ref<'_, SymbolMetadata> {
        self.inner.borrow()
    }

    /// 仅测试/快照用途的深拷贝（生产热路径应使用各借用访问器）。
    pub fn snapshot(&self) -> SymbolMetadata {
        self.inner.borrow().clone()
    }

    /// 整表替换 `#DEFINE` 宏名表（保留源表顺序）。
    pub fn set_macro_names(&self, names: Vec<String>) {
        self.inner.borrow_mut().macro_names = names;
    }

    /// 借用宏名表（源表顺序；ISDEFINED/ENUMMACRO 数据源）。
    pub fn macro_names(&self) -> Ref<'_, Vec<String>> {
        Ref::map(self.inner.borrow(), |meta| &meta.macro_names)
    }

    /// 注入/覆盖单个用户函数种类（键按 ASCII 大写归一）。
    pub fn set_user_function_kind(&self, name: &str, kind: u8) {
        self.inner
            .borrow_mut()
            .user_func_kinds
            .insert(name.to_ascii_uppercase(), kind);
    }

    /// 标量查找（规范大写零分配；含 ASCII 小写按历史大写回退）。
    pub fn user_function_kind(&self, name: &str) -> Option<u8> {
        self.inner.borrow().lookup_kind(name)
    }

    /// 借用全部用户函数种类（大写键升序；热路径免整表克隆）。
    pub fn user_function_kinds(&self) -> Ref<'_, BTreeMap<String, u8>> {
        Ref::map(self.inner.borrow(), |meta| &meta.user_func_kinds)
    }

    /// 独立升序快照（兼容旧 `VariableStore::user_function_kinds` 返回值；非热路径）。
    pub fn user_function_kinds_snapshot(&self) -> BTreeMap<String, u8> {
        self.inner.borrow().user_func_kinds.clone()
    }

    /// 整表替换 RELATION 逆引关键词表。
    pub fn set_relation_keywords(&self, table: BTreeMap<String, i64>) {
        self.inner.borrow_mut().relation_keywords = table;
    }

    /// 增量登记 RELATION 逆引键（首到先得，已存在不覆盖）；返回是否实际新增。
    pub fn insert_relation_keyword(&self, keyword: impl Into<String>, no: i64) -> bool {
        let mut meta = self.inner.borrow_mut();
        let key = keyword.into();
        if meta.relation_keywords.contains_key(&key) {
            return false;
        }
        meta.relation_keywords.insert(key, no);
        true
    }

    /// 借用 RELATION 逆引关键词表。
    pub fn relation_keywords(&self) -> Ref<'_, BTreeMap<String, i64>> {
        Ref::map(self.inner.borrow(), |meta| &meta.relation_keywords)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cloned_handles_share_one_authoritative_state() {
        let authority = SymbolService::new();
        let proxy = authority.share();
        assert!(authority.same_instance(&proxy));
        proxy.set_macro_names(vec!["B".into(), "A".into()]);
        assert_eq!(&*authority.macro_names(), &["B".to_string(), "A".to_string()]);
        authority.set_user_function_kind("func_b", 3);
        proxy.set_user_function_kind("FUNC_A", 2);
        assert_eq!(proxy.user_function_kind("func_b"), Some(3));
        assert_eq!(authority.user_function_kind("FUNC_A"), Some(2));
        assert_eq!(proxy.user_function_kind("func_a"), Some(2));
        // 迭代按名字升序，不依赖插入顺序或随机哈希种子。
        let keys: Vec<String> = authority.user_function_kinds().keys().cloned().collect();
        assert_eq!(keys, vec!["FUNC_A".to_string(), "FUNC_B".to_string()]);
        // 另一实例完全隔离。
        let other = SymbolService::new();
        assert!(!authority.same_instance(&other));
        assert!(other.macro_names().is_empty());
        assert_eq!(other.user_function_kind("FUNC_A"), None);
    }

    #[test]
    fn relation_keywords_replace_and_first_wins_insert() {
        let service = SymbolService::new();
        assert!(service.relation_keywords().is_empty());
        assert!(service.insert_relation_keyword("NAME", 7));
        assert!(!service.insert_relation_keyword("NAME", 99));
        let mut table = BTreeMap::new();
        table.insert("CALLNAME".to_string(), 3);
        service.set_relation_keywords(table);
        assert_eq!(service.relation_keywords().get("NAME"), None);
        assert_eq!(service.relation_keywords().get("CALLNAME"), Some(&3));
    }

    #[test]
    fn snapshot_is_independent_but_live_views_see_updates() {
        let service = SymbolService::new();
        service.set_user_function_kind("Z", 1);
        let snapshot = service.user_function_kinds_snapshot();
        service.set_user_function_kind("A", 2);
        assert_eq!(snapshot.len(), 1, "历史快照不随后续写变化");
        let guard = service.user_function_kinds();
        assert_eq!(guard.len(), 2, "借用视图直接读权威当前状态");
        drop(guard);
    }
}
