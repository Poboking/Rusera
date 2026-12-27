//! 关键字表（`GETNUM` / `GETNUMB` / `ERDNAME` 的数据面）：`KeywordTable` × `KeywordTables`。
//!
//! 语义锚（4.981 C#）：
//! - 关键字 → 编号：`ConstantData.cs:1209-1234`（`TryKeywordToInteger`：空关键字直接未命中；
//!   第一跳系统表 `GetKeywordDictionary`，第二跳仅 `erdNameToIntDics`）。
//! - 编号 → 关键字：`ConstantData.cs:1237-1253`（`TryIntegerToKeyword`：`value < 0` 未命中、
//!   `varname` 空未命中、只查 ERD 字典、取首个 `x.Value == value` 条目、空键当未命中）。
//! - 系统表选择：`ConstantData.cs:1274-1552`（`GetKeywordDictionary`）。
//! - 系统 CSV 表路由：`rusera-vm-store` `layout.rs` 的 `KeywordSpec { table, dim, by_dim }` +
//!   `lookup_keyword`（`spec.table` 已是具体表名，如 `CDFLAG1` / `CDFLAG2`）。
//! - 关键字比较大小写敏感（`Dictionary<string,int>` 默认比较器）；变量名系统侧统一转 ASCII
//!   大写后再查 `lookup_keyword`，ERD 键由镜像侧给出规范大写（`NAME` / `NAME@n`，
//!   文件键锚 `ErhLoader.cs:311,322-334`）。
//!
//! 与 Kotlin 的两处分歧（按 recon 取 4.981 C# 语义）：
//! - `VarMethods.kt:878-886` `keywordNameOf` 还会回退查系统表；C# `TryIntegerToKeyword`
//!   只查 ERD 字典 ⇒ 裸系统变量名反查恒空串。
//! - `VarMethods.kt:240-263` / `VariableStore.kt` 匿名表按 `(大写名)`；C# ERD 名/值来自
//!   `ErhLoader.cs:305-342` 的 `data.Name` / `data.Name@dim`（这里统一规范为 ASCII 大写键，
//!   见 recon §4.1）。

use std::collections::HashMap;

/// 关键词表按关系 CSV 列路由的系统变量名（`specs/engine-profiles.input.yaml:181-191`）。
pub const RELATION_ROUTED_KEYWORDS: &[&str] = &["NAME", "CALLNAME", "RELATION"];

/// 受 `getnum_nickname_mastername` 门控的名单；snake 4.981 该开关为 false ⇒ 恒 `-1`。
pub const RELATION_GATED_KEYWORDS: &[&str] = &["NICKNAME", "MASTERNAME"];

/// `GETNUM` 等关键字查找时系统变量名所走的关系 CSV 档位。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RelationKeywordRoute {
    /// 关系 CSV 列路由（`NAME` / `CALLNAME` / `RELATION`）——需要 `CharacterPort`/关系字典，
    /// 当前 exec 未接线，按显式「端口未实现」错误处理（不静默 `-1`）。
    Routed,
    /// 受 `getnum_nickname_mastername` 门控（`NICKNAME` / `MASTERNAME`）——snake 4.981 开关为
    /// false，`GetKeywordDictionary` 无对应 case ⇒ 恒 `-1`。
    Gated,
    /// 非关系路由名（走普通系统关键字表 / CSV 关键字表）。
    None,
}

/// 按变量名判关系路由档位（Unicode 大写规范化；纯 ASCII 保持无分配快路径）。
pub fn relation_keyword_route(name: &str) -> RelationKeywordRoute {
    let is_match = |known: &str| {
        if name.is_ascii() {
            name.eq_ignore_ascii_case(known)
        } else {
            crate::source::upper_ident(name) == known
        }
    };
    if RELATION_ROUTED_KEYWORDS
        .iter()
        .any(|known| is_match(known))
    {
        RelationKeywordRoute::Routed
    } else if RELATION_GATED_KEYWORDS
        .iter()
        .any(|known| is_match(known))
    {
        RelationKeywordRoute::Gated
    } else {
        RelationKeywordRoute::None
    }
}

/// 单张关键字表：编号 ↔ 关键字（模板参数 `TABLE_KEY` 如 `ABL` / `CDFLAG1` / `FOO`）。
///
/// C# `Dictionary<string,int>` 语义：
/// - `by_name`：关键字（精确、大小写敏感）→ 编号；首次插入优先（`ContainsKey` 守卫）。
/// - `names`：编号槽（`Optional<string>`；空名/未占槽为 `None`）。
/// - `order`：关键字插入序（`TryIntegerToKeyword` 的 `FirstOrDefault` 等价：首个匹配编号者）。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct KeywordTable {
    names: Vec<Option<String>>,
    by_name: HashMap<String, u32>,
    order: Vec<String>,
    /// 编号 → 首个登记的关键字，避免热路径按插入序线性反查。
    first_by_value: HashMap<u32, String>,
}

impl KeywordTable {
    pub fn new() -> Self {
        Self::default()
    }

    /// 登记 CSV 首列名字（编号 `index` 槽）。空名只扩 `names` 槽位、不进关键字表。
    pub fn insert_name(&mut self, index: u32, name: &str) {
        let i = index as usize;
        if self.names.len() <= i {
            self.names.resize(i + 1, None);
        }
        if name.is_empty() {
            return;
        }
        if self.names[i].is_none() {
            self.names[i] = Some(name.to_string());
        }
        self.insert_keyword(name, index);
    }

    /// 登记关键字列/别名（`by_name` 首次定义优先）。空关键字忽略。
    pub fn insert_keyword(&mut self, keyword: &str, index: u32) {
        if keyword.is_empty() {
            return;
        }
        let i = index as usize;
        if self.names.len() <= i {
            self.names.resize(i + 1, None);
        }
        if !self.by_name.contains_key(keyword) {
            self.by_name.insert(keyword.to_string(), index);
            self.order.push(keyword.to_string());
            self.first_by_value
                .entry(index)
                .or_insert_with(|| keyword.to_string());
        }
    }

    /// 关键字 → 编号（精确、大小写敏感；空串不命中）。
    pub fn keyword_index(&self, keyword: &str) -> Option<i64> {
        if keyword.is_empty() {
            return None;
        }
        self.by_name.get(keyword).map(|&v| i64::from(v))
    }

    /// 编号 → 首个登记的关键字（插入序；`value < 0` 或越界/未命中 → `None`）。
    pub fn keyword_name(&self, value: i64) -> Option<&str> {
        if value < 0 {
            return None;
        }
        let target = u32::try_from(value).ok()?;
        self.first_by_value.get(&target).map(String::as_str)
    }

    /// 编号槽数（`MaxDataList` 等价的 `names.len()`）；空表 = 0。
    pub fn len(&self) -> usize {
        self.names.len()
    }

    pub fn is_empty(&self) -> bool {
        self.names.is_empty()
    }

    /// 编号槽名字（`names[index]`；越界/空槽 → `None`）。
    pub fn name_at(&self, index: u32) -> Option<&str> {
        self.names
            .get(index as usize)
            .and_then(|n| n.as_deref())
    }

    /// 是否登记了该关键字（精确、大小写敏感）。
    pub fn contains_keyword(&self, keyword: &str) -> bool {
        !keyword.is_empty() && self.by_name.contains_key(keyword)
    }
}

/// 镜像携带的两类关键字表：ERD 用户字典（`erdNameToIntDics`）与系统 CSV 表。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct KeywordTables {
    erd: HashMap<String, KeywordTable>,
    csv: HashMap<String, KeywordTable>,
}

impl KeywordTables {
    pub fn new() -> Self {
        Self::default()
    }

    /// 登记 ERD 字典；调用方给规范大写键（`NAME` 或 `NAME@n`，`ErhLoader.cs:311,322-334`）。
    pub fn set_erd(&mut self, erd_key: impl Into<String>, table: KeywordTable) {
        self.erd.insert(erd_key.into(), table);
    }

    /// 登记系统 CSV 关键字表；键 = 大写表 id（`KeywordSpec.table`，如 `ABL` / `CDFLAG1`）。
    pub fn set_csv(&mut self, table_id: impl Into<String>, table: KeywordTable) {
        self.csv.insert(table_id.into(), table);
    }

    /// 直接取 ERD 字典（精确键）。
    pub fn erd(&self, erd_key: &str) -> Option<&KeywordTable> {
        self.erd.get(erd_key)
    }

    /// 直接取 CSV 关键字表（精确表 id）。
    pub fn csv(&self, table: &str) -> Option<&KeywordTable> {
        self.csv.get(table)
    }

    /// ERD 关键字查找（`C# ConstantData.cs:1209-1234` 第二跳：`erdNameToIntDics[varname].TryGetValue`）。
    /// `erd_key` / `keyword` 均按原样精确匹配；空关键字不命中。
    pub fn erd_lookup(&self, erd_key: &str, keyword: &str) -> Option<i64> {
        if keyword.is_empty() {
            return None;
        }
        self.erd.get(erd_key)?.keyword_index(keyword)
    }

    /// ERD 反查（`C# ConstantData.cs:1237-1253`：只查 ERD 字典、`value < 0`/空键未命中）。
    pub fn erd_name(&self, erd_key: &str, value: i64) -> Option<&str> {
        self.erd.get(erd_key)?.keyword_name(value)
    }

    /// 系统 CSV 表关键字查找（`GetKeywordDictionary` 第一跳）。空关键字不命中。
    pub fn csv_lookup(&self, table_id: &str, keyword: &str) -> Option<i64> {
        if keyword.is_empty() {
            return None;
        }
        self.csv.get(table_id)?.keyword_index(keyword)
    }

    pub fn is_empty(&self) -> bool {
        self.erd.is_empty() && self.csv.is_empty()
    }
}

// 裸系统名反查用不到 `names` 槽位语义（C# `table[key]` 越界即未命中；keyword_name 扫描已覆盖），
// 保留 `len`/`name_at` 供后续 ERD 载入器与调试面板使用。
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keyword_table_exact_case_sensitive_and_first_wins() {
        let mut t = KeywordTable::new();
        t.insert_name(0, "A");
        t.insert_keyword("A", 0);
        t.insert_keyword("A", 1); // 首次定义优先
        t.insert_keyword("a", 2); // 大小写敏感：不同关键字
        t.insert_keyword("", 3); // 空关键字忽略
        assert_eq!(t.keyword_index("A"), Some(0));
        assert_eq!(t.keyword_index("a"), Some(2));
        assert_eq!(t.keyword_index(""), None);
        assert_eq!(t.keyword_index("B"), None);
        assert_eq!(t.keyword_name(0), Some("A"));
        assert_eq!(t.keyword_name(1), None);
        assert_eq!(t.keyword_name(2), Some("a"));
        assert_eq!(t.keyword_name(-1), None);
        assert_eq!(t.keyword_name(i64::MAX), None);
        assert_eq!(t.len(), 3); // names 槽数：0..=2（空关键字不占槽）
        assert_eq!(t.name_at(0), Some("A"));
        assert_eq!(t.name_at(1), None);
        assert_eq!(t.name_at(9), None);
        assert!(t.contains_keyword("A"));
        assert!(!t.contains_keyword(""));
    }

    #[test]
    fn keyword_table_reverse_takes_first_inserted_for_duplicate_value() {
        let mut t = KeywordTable::new();
        t.insert_keyword("X", 5);
        t.insert_keyword("Y", 5);
        assert_eq!(t.keyword_name(5), Some("X"));
        assert_eq!(t.keyword_index("Y"), Some(5));
    }

    #[test]
    fn keyword_table_empty_default() {
        let t = KeywordTable::new();
        assert!(t.is_empty());
        assert_eq!(t.len(), 0);
        assert_eq!(t.keyword_index("A"), None);
        assert_eq!(t.keyword_name(0), None);
        assert_eq!(t, KeywordTable::default());
    }

    #[test]
    fn keyword_tables_erd_and_csv_are_separate_namespaces() {
        let mut tables = KeywordTables::new();
        assert!(tables.is_empty());
        let mut ab = KeywordTable::new();
        ab.insert_name(0, "A");
        ab.insert_keyword("A", 0);
        let mut erd = KeywordTable::new();
        erd.insert_keyword("A", 7);
        tables.set_csv("ABL", ab);
        tables.set_erd("AME", erd);
        tables.set_erd("AME@2", {
            let mut t = KeywordTable::new();
            t.insert_keyword("A2", 9);
            t
        });
        assert_eq!(tables.csv_lookup("ABL", "A"), Some(0));
        assert_eq!(tables.erd_lookup("AME", "A"), Some(7));
        assert_eq!(tables.erd_lookup("AME@2", "A2"), Some(9));
        // ERD 键精确：不做大小写折叠；空关键字/未知表不命中。
        assert_eq!(tables.erd_lookup("ame", "A"), None);
        assert_eq!(tables.erd_lookup("AME", ""), None);
        assert_eq!(tables.erd_lookup("AME", "B"), None);
        assert_eq!(tables.csv_lookup("ABL", ""), None);
        assert_eq!(tables.csv_lookup("NOPE", "A"), None);
        // 反查只查 ERD 字典（C# 语义）：系统 CSV 表名/裸名不命中。
        assert_eq!(tables.erd_name("AME", 7), Some("A"));
        assert_eq!(tables.erd_name("AME", 8), None);
        assert_eq!(tables.erd_name("AME", -1), None);
        assert_eq!(tables.erd_name("AME@2", 9), Some("A2"));
        assert_eq!(tables.erd_name("ABL", 0), None);
        assert_eq!(tables.erd_name("UNKNOWN", 0), None);
        assert!(!tables.is_empty());
    }

    #[test]
    fn relation_route_table_matches_4_981_profile() {
        assert_eq!(relation_keyword_route("NAME"), RelationKeywordRoute::Routed);
        assert_eq!(relation_keyword_route("callname"), RelationKeywordRoute::Routed);
        assert_eq!(relation_keyword_route("RELATION"), RelationKeywordRoute::Routed);
        assert_eq!(relation_keyword_route("NICKNAME"), RelationKeywordRoute::Gated);
        assert_eq!(relation_keyword_route("mastername"), RelationKeywordRoute::Gated);
        assert_eq!(relation_keyword_route("ABL"), RelationKeywordRoute::None);
        assert_eq!(relation_keyword_route(""), RelationKeywordRoute::None);
    }

    #[test]
    fn system_csv_lookup_uses_store_keyword_spec_and_is_case_sensitive() {
        use rusera_vm_store::layout::lookup_keyword;
        // store `layout_generated.rs:287-289`：ABL / CDFLAGNAME1→CDFLAG1 / CDFLAG→CDFLAG1。
        let abl = lookup_keyword("ABL").expect("ABL spec");
        let cd1 = lookup_keyword("CDFLAGNAME1").expect("CDFLAGNAME1 spec");
        let cd2 = lookup_keyword("CDFLAGNAME2").expect("CDFLAGNAME2 spec");
        assert_eq!(abl.table, "ABL");
        assert_eq!(cd1.table, "CDFLAG1");
        assert_eq!(cd2.table, "CDFLAG2");
        // store 侧 lookup_keyword 大小写敏感（要求大写系统名）。
        assert!(
            lookup_keyword("abl").is_none(),
            "store lookup 要求大写名"
        );

        let mut tables = KeywordTables::new();
        let mut t = KeywordTable::new();
        t.insert_keyword("a", 0);
        tables.set_csv(abl.table, t);
        // 关键字大小写敏感：系统表里只有小写 "a"。
        assert_eq!(tables.csv_lookup("ABL", "a"), Some(0));
        assert_eq!(tables.csv_lookup("ABL", "A"), None);
    }
}
