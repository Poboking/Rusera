//! `proc/FuncMeta.kt` 运行期函数元数据 + `FunctionTable` 名字解析/事件分桶。
//!
//! 与 exec 既有 [`crate::FuncMeta`]（`source.rs:1414`，VM 编译期帧元数据：entry/end/arg/defaults）
//! **不同层**：本模块移植的是 Kotlin `proc/FuncMeta` 的**装载期函数表**语义——事件旗标
//! （isEvent/isMethod/isOnly/isPri/isLater/isSingle/returns*）、`defIndex` 装载序、
//! `position` 压实、事件四桶派发序与源文件归因。VM 热路径的按下标取元数据仍走
//! `FlatStmtSource::func(FnId)`；本表是宿主装配/事件派发/诊断面的查询结构，待
//! ProcessRuntime/BeginFlow 批次接线。
//!
//! Kotlin 的 w0..w5 位域打包是 JVM 常驻内存优化（56B→40B），Rust 直接用命名字段，语义不变。
// 锚：proc/FuncMeta.kt:32

use std::collections::HashMap;

use crate::{FuncMeta as VmFuncMeta, NestedHookArgs};

/// 装载期单个 `@函数` 的运行期元数据（`FuncMeta.kt:32-82`）。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProcFuncMeta {
    /// 程序函数表下标（= Program.functions index，_CALL 的 a 操作数）。
    pub index: i32,
    /// 归一化函数键（大写）。
    pub key: String,
    /// 源码书写名（报错用）。
    pub name: String,
    pub is_event: bool,
    pub is_method: bool,
    pub is_only: bool,
    pub is_pri: bool,
    pub is_later: bool,
    pub is_single: bool,
    /// 整型形参数（ARG 桶绑定个数）。
    pub arg_int_count: i32,
    /// 字符串形参数（ARGS 桶绑定个数）。
    pub arg_str_count: i32,
    /// `#LOCALSIZE n`；未声明 0。
    pub local_size: i32,
    /// `#LOCALSSIZE n`。
    pub locals_size: i32,
    /// `#LOCALFSIZE n`（4.981 fork 浮点局部长度）。
    pub float_local_size: i32,
    /// `#FUNCTIONS`（字符串返回）。
    pub returns_str: bool,
    /// `#FUNCTIONF`（浮点返回，4.981 fork）。
    pub returns_float: bool,
    /// 装载序号（事件同桶内按此升序）。
    pub def_index: i32,
    /// 装载来源（`ERB/FILE.ERB:42`）；压实后存文件前缀，行号在 `pos_line`。
    pub position: String,
    /// position 是否已压实为「前缀 + 行号」。
    pub position_packed: bool,
    /// 压实档行号（16 位域）。
    pub pos_line: i32,
}

impl ProcFuncMeta {
    /// 构造一个最小合法 meta（`name=key`、`def_index=index`、其余缺省），并做构造期值域校验。
    pub fn new(index: i32, key: impl Into<String>) -> Result<Self, String> {
        let key = key.into();
        if !(0..=INDEX_MASK).contains(&index) {
            return Err(format!("函数下标越 {INDEX_BITS} 位域: {index}"));
        }
        Ok(Self {
            index,
            key: key.clone(),
            name: key,
            def_index: index,
            ..Self::default()
        })
    }

    /// 事件执行桶集合（`FuncMeta.kt:232-238`，逐字对齐四个平行 if）：
    /// 无旗标→[2]；`#PRI`→[1]；`#LATER`→[3]；`#PRI`+`#LATER`→[1,3]；`#ONLY`→[0,2]。
    pub fn event_buckets(&self) -> Vec<i32> {
        let mut buckets = Vec::new();
        if self.is_only {
            buckets.push(BUCKET_ONLY);
        }
        if self.is_pri {
            buckets.push(BUCKET_PRI);
        }
        if !self.is_pri && !self.is_later {
            buckets.push(BUCKET_NORMAL);
        }
        if self.is_later {
            buckets.push(BUCKET_LATER);
        }
        buckets
    }

    /// `position` 读值：压实后由「前缀 + ':' + 行号」重建，与原文逐字节相同（`FuncMeta.kt:190-191`）。
    pub fn position_display(&self) -> String {
        if self.position_packed {
            format!("{}:{}", self.position, self.pos_line)
        } else {
            self.position.clone()
        }
    }

    /// 装配期 position 压实入口（`FuncMeta.kt:200-209`）；不可无损反解析时原样保留。
    pub fn pack_position(&mut self, prefix: &str, line: i32) {
        if self.position_packed {
            return;
        }
        if !(0..=SIZE16_MASK).contains(&line) {
            return;
        }
        self.position = prefix.to_string();
        self.pos_line = line;
        self.position_packed = true;
    }

    /// 逐字节反解析判据（`FuncMeta.kt:359-373`）：末冒号后是无前置零的十进制行号。
    pub fn split_position(raw: &str) -> Option<(String, i32)> {
        if raw.is_empty() {
            return None;
        }
        let cut = raw.rfind(':')?;
        if cut <= 0 || cut == raw.len() - 1 {
            return None;
        }
        let digits = &raw[cut + 1..];
        let mut v: i64 = 0;
        for ch in digits.chars() {
            if !ch.is_ascii_digit() {
                return None;
            }
            v = v * 10 + i64::from(ch as u8 - b'0');
            if v > i64::from(i32::MAX) {
                return None;
            }
        }
        if digits.len() > 1 && digits.starts_with('0') {
            return None;
        }
        if v.to_string() != digits {
            return None;
        }
        Some((raw[..cut].to_string(), v as i32))
    }
}

/// 事件四桶编号（`LabelDictionary.cs:243-246`，`FuncMeta.kt:345-348`）。
pub const BUCKET_ONLY: i32 = 0;
pub const BUCKET_PRI: i32 = 1;
pub const BUCKET_NORMAL: i32 = 2;
pub const BUCKET_LATER: i32 = 3;
pub const INDEX_BITS: i32 = 20;
pub const INDEX_MASK: i32 = (1 << INDEX_BITS) - 1;
pub const ARG_MASK: i32 = 0xFF;
pub const SIZE16_MASK: i32 = 0xFFFF;

/// 名字三态分类（`FuncMeta.kt:551`）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TargetKind {
    NonEvent,
    Event,
    NotFound,
}

/// 运行期函数表：名字解析 + 事件分桶执行序（`FuncMeta.kt:393-604`）。
///
/// Rust 用 `metas`（装载序，单一所有）+ 下标映射，避免 Kotlin 三份引用背衬；
/// 非事件函数重名后装载者生效，事件函数全部保留、按桶执行。
#[derive(Debug, Default)]
pub struct FunctionTable {
    /// 装载序（`def_index` 非降），单一所有。
    metas: Vec<ProcFuncMeta>,
    /// 函数下标 → `metas` 位置。
    by_index: Vec<Option<usize>>,
    /// 非事件函数：大写键 → `metas` 位置（后装载者覆盖）。
    non_event: HashMap<String, usize>,
    /// 事件函数：大写键 → 全部成员位置（装载序）。
    event_members: HashMap<String, Vec<usize>>,
    /// 事件成员键 → 最后一位（诊断面代表成员）。
    event_member: HashMap<String, usize>,
}

impl FunctionTable {
    pub fn new(metas: Vec<ProcFuncMeta>) -> Result<Self, String> {
        for m in &metas {
            if !(0..=INDEX_MASK).contains(&m.index) {
                return Err(format!("函数下标越 {INDEX_BITS} 位域: {}", m.index));
            }
            if m.arg_int_count < 0 || m.arg_int_count > ARG_MASK
                || m.arg_str_count < 0 || m.arg_str_count > ARG_MASK
            {
                return Err(format!("形参个数越 8 位域: {} / {}", m.arg_int_count, m.arg_str_count));
            }
            if m.local_size < 0 || m.local_size >= i32::MAX
                || m.locals_size < 0 || m.locals_size >= i32::MAX
                || m.float_local_size < 0 || m.float_local_size >= i32::MAX
            {
                return Err("局部长度越官方合法域".to_string());
            }
        }

        // 装载序 = def_index 非降；已有序时零拷贝复用（稳定排序，`FuncMeta.kt:472-477`）。
        let sorted = if is_def_index_sorted(&metas) {
            metas
        } else {
            let mut m = metas;
            m.sort_by_key(|x| x.def_index);
            m
        };

        let max_index = sorted.iter().map(|m| m.index).max().unwrap_or(-1);
        let mut by_index: Vec<Option<usize>> = vec![None; (max_index + 1).max(0) as usize];
        for (pos, m) in sorted.iter().enumerate() {
            let Some(slot) = by_index.get_mut(m.index as usize) else {
                continue;
            };
            if let Some(previous) = *slot {
                return Err(format!(
                    "重复的函数下标 {}: 先前装载 {}，再次装载 {}",
                    m.index, sorted[previous].key, m.key
                ));
            }
            *slot = Some(pos);
        }

        let mut table = Self {
            metas: sorted,
            by_index,
            non_event: HashMap::new(),
            event_members: HashMap::new(),
            event_member: HashMap::new(),
        };

        for (pos, m) in table.metas.iter().enumerate() {
            let key = m.key.to_ascii_uppercase();
            if m.is_event {
                table.event_members.entry(key.clone()).or_default().push(pos);
                table.event_member.insert(key, pos);
            } else {
                // spec: LabelDictionary.cs:60-68 直接赋值，最后装载者留下。
                table.non_event.insert(key, pos);
            }
        }

        table.compact_positions();
        Ok(table)
    }

    /// 装配期 position 压实（`FuncMeta.kt:500-511`）：等值前缀跨 meta 归一。
    fn compact_positions(&mut self) {
        let mut prefixes: HashMap<String, String> = HashMap::new();
        for m in self.metas.iter_mut() {
            if m.position_packed {
                continue;
            }
            let Some((prefix, line)) = ProcFuncMeta::split_position(&m.position) else {
                continue;
            };
            let shared = prefixes.entry(prefix.clone()).or_insert(prefix).clone();
            m.pack_position(&shared, line);
        }
    }

    /// 是否存在该名字的任意定义（事件或非事件，`FuncMeta.kt:514-517`）。
    pub fn contains(&self, key: &str) -> bool {
        let k = key.to_ascii_uppercase();
        self.non_event.contains_key(&k) || self.event_members.contains_key(&k)
    }

    /// 非事件函数生效定义；事件名或未知名返回 `None`（`FuncMeta.kt:520`）。
    pub fn non_event(&self, key: &str) -> Option<&ProcFuncMeta> {
        self.non_event
            .get(&key.to_ascii_uppercase())
            .map(|&p| &self.metas[p])
    }

    /// 事件派发序：(成员, 桶位)，外层桶 ONLY→PRI→NORMAL→LATER、同桶内装载序
    /// （`FuncMeta.kt:533-542`）。成员命中几个桶就出现几次。
    pub fn event_dispatch_order(&self, key: &str) -> Option<Vec<(&ProcFuncMeta, i32)>> {
        let members = self.event_members.get(&key.to_ascii_uppercase())?;
        let mut out = Vec::new();
        for bucket in BUCKET_ONLY..=BUCKET_LATER {
            for &pos in members {
                let m = &self.metas[pos];
                if m.event_buckets().contains(&bucket) {
                    out.push((m, bucket));
                }
            }
        }
        Some(out)
    }

    /// 事件成员桶序列表（含重复项，`FuncMeta.kt:548`）。
    pub fn event_call_order(&self, key: &str) -> Option<Vec<&ProcFuncMeta>> {
        Some(self.event_dispatch_order(key)?.into_iter().map(|(m, _)| m).collect())
    }

    /// 运行期按名分类（IGNORE CASE，`FuncMeta.kt:554-561`）。
    pub fn classify(&self, key: &str) -> TargetKind {
        let k = key.to_ascii_uppercase();
        if self.non_event.contains_key(&k) {
            TargetKind::NonEvent
        } else if self.event_members.contains_key(&k) {
            TargetKind::Event
        } else {
            TargetKind::NotFound
        }
    }

    /// 按程序函数下标取元数据（`FuncMeta.kt:563-564`）。
    pub fn by_function_index(&self, index: i32) -> Option<&ProcFuncMeta> {
        if index < 0 {
            return None;
        }
        self.by_index.get(index as usize).and_then(|p| p.as_ref()).map(|&p| &self.metas[p])
    }

    /// 函数键 → 源文件显示名（`FuncMeta.kt:577-581`，诊断面）。
    pub fn source_file_of(&self, key: &str) -> Option<String> {
        let k = key.to_ascii_uppercase();
        let pos = self.non_event.get(&k).or_else(|| self.event_member.get(&k))?;
        Self::file_of_position(&self.metas[*pos].position_display())
    }

    /// Program 函数下标 → 源文件显示名（`FuncMeta.kt:592`，运行期帧归因主通道）。
    pub fn source_file_of_index(&self, index: i32) -> Option<String> {
        self.by_function_index(index)
            .map(|m| Self::file_of_position(&m.position_display()))
            .flatten()
    }

    /// `position`（`文件:行号` / 合成标记）→ 文件显示名（`FuncMeta.kt:595-600`）。
    fn file_of_position(pos: &str) -> Option<String> {
        if pos.is_empty() || pos.starts_with('·') {
            return None;
        }
        let cut = pos.rfind(':');
        let file = if let Some(c) = cut {
            if c > 0 { &pos[..c] } else { pos }
        } else {
            pos
        };
        if file.is_empty() { None } else { Some(file.to_string()) }
    }

    /// 全部元数据（装载序，`FuncMeta.kt:603`）。
    pub fn all(&self) -> &[ProcFuncMeta] {
        &self.metas
    }
}

/// 输入是否已按 `def_index` 非降（稳定排序判据，`FuncMeta.kt:618-625`）。
fn is_def_index_sorted(metas: &[ProcFuncMeta]) -> bool {
    let mut prev: Option<i32> = None;
    for m in metas {
        if let Some(p) = prev {
            if p > m.def_index {
                return false;
            }
        }
        prev = Some(m.def_index);
    }
    true
}

/// 一次「可被钩子接管的嵌套调用」解析结果（`NestedHookArgs.kt:12`）。
///
/// `meta` 接 exec 活的 VM 函数元数据 [`VmFuncMeta`]（`source.rs:1414`），
/// 对应 Kotlin `NestedHookTarget.meta: FuncMeta` 的运行期消费面；`args` 为双桶实参。
pub struct NestedHookTarget<'a> {
    pub meta: &'a VmFuncMeta,
    pub key: String,
    pub args: NestedHookArgs,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn meta(index: i32, key: &str, def_index: i32) -> ProcFuncMeta {
        ProcFuncMeta {
            index,
            key: key.to_string(),
            name: key.to_string(),
            def_index,
            ..ProcFuncMeta::default()
        }
    }

    #[test]
    fn event_buckets_match_four_parallel_ifs() {
        let mut m = meta(0, "E", 0);
        assert_eq!(m.event_buckets(), vec![2]);
        m.is_pri = true;
        assert_eq!(m.event_buckets(), vec![1]);
        m.is_pri = false;
        m.is_later = true;
        assert_eq!(m.event_buckets(), vec![3]);
        m.is_pri = true; // #PRI + #LATER 同体 → [1,3]，不进桶 2
        assert_eq!(m.event_buckets(), vec![1, 3]);
        m.is_pri = false;
        m.is_later = false;
        m.is_only = true; // #ONLY → [0,2]
        assert_eq!(m.event_buckets(), vec![0, 2]);
    }

    #[test]
    fn table_last_wins_and_event_dispatch_order() {
        let mut m0 = meta(0, "FOO", 0);
        m0.position = "ERB/A.ERB:10".into();
        let mut m1 = meta(1, "FOO", 1);
        m1.position = "ERB/A.ERB:20".into();
        let mut m2 = meta(2, "EV", 2);
        m2.is_event = true;
        m2.is_pri = true;
        let mut m3 = meta(3, "EV", 3);
        m3.is_event = true;
        m3.is_later = true;
        let mut m4 = meta(4, "EV", 4);
        m4.is_event = true;
        m4.is_only = true;
        m4.position = "·event-entry·".into();

        let table = FunctionTable::new(vec![m0, m1, m2, m3, m4]).unwrap();

        // 非事件重名后装载者生效。
        assert_eq!(table.non_event("foo").unwrap().index, 1);
        assert_eq!(table.classify("FOO"), TargetKind::NonEvent);
        assert_eq!(table.classify("EV"), TargetKind::Event);
        assert_eq!(table.classify("MISS"), TargetKind::NotFound);

        // 事件派发：桶 0(ONLY m4) → 1(PRI m2) → 2(NORMAL m4) → 3(LATER m3)。
        let order = table.event_dispatch_order("EV").unwrap();
        let indices: Vec<i32> = order.iter().map(|(m, _)| m.index).collect();
        let buckets: Vec<i32> = order.iter().map(|(_, b)| *b).collect();
        assert_eq!(indices, vec![4, 2, 4, 3]);
        assert_eq!(buckets, vec![0, 1, 2, 3]);
        assert_eq!(table.event_call_order("EV").unwrap().len(), 4);

        // 下标寻址与源文件归因。
        assert_eq!(table.by_function_index(1).unwrap().key, "FOO");
        assert!(table.by_function_index(99).is_none());
        assert_eq!(table.source_file_of_index(0).as_deref(), Some("ERB/A.ERB"));
        assert_eq!(table.source_file_of("FOO").as_deref(), Some("ERB/A.ERB"));
        // 合成标记不是源文件。
        assert!(table.source_file_of_index(4).is_none());
    }

    #[test]
    fn position_split_and_pack_roundtrip() {
        assert_eq!(ProcFuncMeta::split_position("ERB/FILE.ERB:42"), Some(("ERB/FILE.ERB".to_string(), 42)));
        assert_eq!(ProcFuncMeta::split_position("ERB/FILE.ERB:042"), None); // 前置零
        assert_eq!(ProcFuncMeta::split_position("no colon"), None);
        assert_eq!(ProcFuncMeta::split_position("a:"), None);
        assert_eq!(ProcFuncMeta::split_position("a:abc"), None);
        assert_eq!(ProcFuncMeta::split_position("a:12x"), None);

        let mut m = ProcFuncMeta::new(0, "F").unwrap();
        m.position = "ERB/FILE.ERB:42".into();
        m.pack_position("ERB/FILE.ERB", 42);
        assert!(m.position_packed);
        assert_eq!(m.position_display(), "ERB/FILE.ERB:42");
        // 重复压实 no-op。
        m.pack_position("OTHER", 99);
        assert_eq!(m.position_display(), "ERB/FILE.ERB:42");
        // 行号超 16 位域不压。
        let mut big = ProcFuncMeta::new(1, "G").unwrap();
        big.position = "ERB/X.ERB:70000".into();
        big.pack_position("ERB/X.ERB", 70000);
        assert!(!big.position_packed);
        assert_eq!(big.position_display(), "ERB/X.ERB:70000");
    }

    #[test]
    fn invalid_meta_rejected() {
        let bad_index = ProcFuncMeta { index: 1 << 20, ..meta(0, "X", 0) };
        assert!(FunctionTable::new(vec![bad_index]).is_err());
        let bad_arg = ProcFuncMeta { arg_int_count: 256, ..meta(0, "X", 0) };
        assert!(FunctionTable::new(vec![bad_arg]).is_err());
    }

    #[test]
    fn duplicate_function_index_is_rejected_with_both_names() {
        let err = FunctionTable::new(vec![meta(4, "FIRST", 0), meta(4, "SECOND", 1)])
            .expect_err("duplicate function index must fail table construction");
        assert!(err.contains("重复的函数下标 4"), "{err}");
        assert!(err.contains("FIRST"), "{err}");
        assert!(err.contains("SECOND"), "{err}");
    }

    #[test]
    fn nested_hook_target_holds_live_vm_meta() {
        let vm_meta = VmFuncMeta {
            name: "F".to_string(),
            entry: 0,
            end: 1,
            local_int: 0,
            local_str: 0,
            arg_int: 1,
            arg_str: 0,
            int_required: 1,
            str_required: 0,
            int_defaults: vec![],
            str_defaults: vec![],
        };
        let target = NestedHookTarget {
            meta: &vm_meta,
            key: "F".to_string(),
            args: NestedHookArgs { int_args: vec![7], str_args: vec![] },
        };
        assert_eq!(target.meta.arg_int, 1);
        assert_eq!(target.key, "F");
        assert_eq!(target.args.int_args, vec![7]);
    }
}
