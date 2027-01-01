//! `VariableStore`：稠密向量列 + 稀疏覆盖层 + 字符变量二维表 + StringTable 池 +
//! REF 位置描述符 + 预算记账接入点。
//!
//! 语义锚：`poc/poc-varstore.md`（116 向量）、`recon/core-vars-entity.md`：
//! · `VariableStore.kt:4040-4168` checkFlat 顺序：IsForbid → 参数个数 → 角色行 → 逐维。
//! · `VariableStore.kt:1256-1380` 运行期只对 1D 内建/角色 int/str 越界走稀疏层（缺省 0/""）。
//! · `VariableData.cs:81-100` 下标按行主序线性化，错误用原始脚本值。
//! · `VariableStore.kt:1205-1254` `+=` 饱和加（SafeArithmetic）。
//! · `VariableStore.kt:1494-1548` 只读变量拒写。
//! · `SparseArray.cs:25-40` 稀疏容量 65536，缺省值写删键。
//! · 稀疏键带 family（Rust 修正）：legacy 模式 family=0 复刻 Kotlin 碰撞缺陷，
//!   固定模式 family=storage.tag() 防跨族碰撞（`poc/poc-varstore.md` V9）。

use std::collections::{BTreeMap, HashMap};

use crate::aux_slot::AuxSlotMap;
use crate::budget::BudgetSink;
use crate::error::{BudgetClass, StoreFault};
use crate::layout::{make_def, system_defs, Storage, VarDef, VarType, SPARSE_LIMIT};
use crate::pool::StringTable;
use crate::types::{ErbReal, ErbStr, SymbolService};

/// 稀疏键：带存储族标签，防全局/角色同列号同线性下标碰撞。
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct SKey {
    /// legacy 模式恒 0；固定模式 = `storage.tag()`。
    pub family: u16,
    pub array: u16,
    pub pos: i64,
    pub elem: i64,
}

/// 稀疏覆盖层物理布局：固定口径按 def id 分页（`fixed[def]` 直接 `Vec` 下标寻址），
/// 每页键仅 `(pos, elem)`；legacy 碰撞复现口径另存 `legacy[array]` 兼容页（`family` 恒 0，
/// 同列号全局/角色共享页，保留 V9/Kotlin 碰撞缺陷）。两套页互不混淆，切换模式不清旧条目，
/// 与旧单表按 `family` 标签共存的读写可见性一致。每页长度即该逻辑变量的配额计数，免维护
/// 独立计数表。
#[derive(Clone)]
struct SparseBank<T> {
    fixed: Vec<HashMap<(i64, i64), T>>,
    legacy: HashMap<u16, HashMap<(i64, i64), T>>,
    len: usize,
}

impl<T> Default for SparseBank<T> {
    fn default() -> Self {
        Self {
            fixed: Vec::new(),
            legacy: HashMap::new(),
            len: 0,
        }
    }
}

impl<T> SparseBank<T> {
    #[inline]
    fn len(&self) -> usize {
        self.len
    }

    fn get_fixed(&self, def: u32, pos: i64, elem: i64) -> Option<&T> {
        self.fixed.get(def as usize)?.get(&(pos, elem))
    }

    fn contains_fixed(&self, def: u32, pos: i64, elem: i64) -> bool {
        self.fixed
            .get(def as usize)
            .is_some_and(|page| page.contains_key(&(pos, elem)))
    }

    fn fixed_len(&self, def: usize) -> usize {
        self.fixed.get(def).map_or(0, HashMap::len)
    }

    fn insert_fixed(&mut self, def: u32, pos: i64, elem: i64, value: T) {
        let slot = def as usize;
        if self.fixed.len() <= slot {
            self.fixed.resize_with(slot + 1, HashMap::new);
        }
        if self.fixed[slot].insert((pos, elem), value).is_none() {
            self.len += 1;
        }
    }

    fn remove_fixed(&mut self, def: u32, pos: i64, elem: i64) -> Option<T> {
        let removed = self.fixed.get_mut(def as usize)?.remove(&(pos, elem));
        if removed.is_some() {
            self.len -= 1;
        }
        removed
    }

    fn get_legacy(&self, array: u16, pos: i64, elem: i64) -> Option<&T> {
        self.legacy.get(&array)?.get(&(pos, elem))
    }

    fn contains_legacy(&self, array: u16, pos: i64, elem: i64) -> bool {
        self.legacy
            .get(&array)
            .is_some_and(|page| page.contains_key(&(pos, elem)))
    }

    fn legacy_len(&self, array: u16) -> usize {
        self.legacy.get(&array).map_or(0, HashMap::len)
    }

    fn insert_legacy(&mut self, array: u16, pos: i64, elem: i64, value: T) {
        if self.legacy.entry(array).or_default().insert((pos, elem), value).is_none() {
            self.len += 1;
        }
    }

    fn remove_legacy(&mut self, array: u16, pos: i64, elem: i64) -> Option<T> {
        let removed = self.legacy.get_mut(&array)?.remove(&(pos, elem));
        if removed.is_some() {
            self.len -= 1;
        }
        removed
    }

    fn values(&self) -> impl Iterator<Item = &T> {
        self.fixed
            .iter()
            .flat_map(HashMap::values)
            .chain(self.legacy.values().flat_map(HashMap::values))
    }

    fn values_mut(&mut self) -> impl Iterator<Item = &mut T> {
        self.fixed
            .iter_mut()
            .flat_map(HashMap::values_mut)
            .chain(self.legacy.values_mut().flat_map(HashMap::values_mut))
    }

    fn clear(&mut self) {
        self.fixed.clear();
        self.legacy.clear();
        self.len = 0;
    }
}

/// 变量定位子（蓝图 §2.2.3 冻结）：def + bank 基址 + 线性化参数（每次索引经 store 解析）。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct VarLoc {
    pub def: u32,
    pub base: u32,
    pub dims: [u32; 3],
    pub rank: u8,
}

/// REF 槽值：NONE 或描述符（不是借用、不是指针）。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum RefVal {
    None,
    Target(VarLoc),
}

/// 一次串表压实的读数（Kotlin `StringPoolReclaim`，`VariableStore.kt:4603-4618`）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PoolCompactReport {
    /// 压实前池条目数（含 id 0 空串）。
    pub entries_before: usize,
    /// 压实后池条目数。
    pub entries_after: usize,
    /// 压实前池内串载荷字符数（UTF-16 code unit）。
    pub chars_before: u64,
    /// 压实后池内串载荷字符数。
    pub chars_after: u64,
}

/// [`VariableStore::run_transaction`] 的失败阶段：业务操作失败或提交时预算失败。
#[derive(Debug)]
pub enum StoreTransactionError<E> {
    Operation(E),
    Budget(StoreFault),
}

#[derive(Debug, Clone)]
struct CharaTable {
    count: usize,
    int1: Vec<Vec<i64>>,
    int2: Vec<Vec<i64>>,
    str1: Vec<Vec<u32>>,
    /// 角色 0 维整数（`ISASSI`/`NO`，`SystemLayout.kt:80-84`）。
    int0: Vec<Vec<i64>>,
    /// 角色 0 维字符串（`NAME`/`CALLNAME`/`NICKNAME`/`MASTERNAME`）。
    str0: Vec<Vec<u32>>,
    float1: Vec<Vec<f64>>,
    float2: Vec<Vec<f64>>,
    float3: Vec<Vec<f64>>,
}

#[derive(Clone, Copy)]
struct Slot {
    pos: usize,
    elem: usize,
}

/// 内部零分配错误族；转 `StoreFault` 时补变量名。
#[derive(Clone, Copy)]
enum F {
    OutOfMemory { class: BudgetClass, bytes: u64, committed: u64, limit: u64 },
    Forbid,
    ArgCount { expected: usize, got: usize },
    CharaOor { arg_no: i64, val: i64 },
    Oor { arg_no: i64, val: i64 },
    NotInt { actual: VarType, user: bool },
    NotStr { actual: VarType, user: bool },
    NotIntWrite { actual: VarType, user: bool },
    NotStrWrite { actual: VarType, user: bool },
    NotFloat,
    NotWritable,
    ZeroDArg,
    LocalOutsideFrame,
    DynamicOutsideScope,
    Internal(&'static str),
    SparseFull(&'static str),
}

/// 非变量专属的内部错误（定义/构造期等尚无变量上下文）统一构造点。
fn internal(msg: impl Into<String>) -> StoreFault {
    StoreFault::Internal(msg.into())
}

fn fault(name: &str, f: F) -> StoreFault {
    match f {
        F::Forbid => StoreFault::Forbid { name: name.to_string() },
        F::ArgCount { expected, got } => StoreFault::ArgCount {
            name: name.to_string(),
            expected,
            got,
        },
        F::CharaOor { arg_no, val } => StoreFault::CharaOor {
            name: name.to_string(),
            arg_no,
            val,
        },
        F::Oor { arg_no, val } => StoreFault::Oor { name: name.to_string(), arg_no, val },
        F::NotInt { actual, user } => StoreFault::NotInt { name: name.to_string(), actual, user },
        F::NotStr { actual, user } => StoreFault::NotStr { name: name.to_string(), actual, user },
        F::NotIntWrite { actual, user } => StoreFault::NotIntWrite { name: name.to_string(), actual, user },
        F::NotStrWrite { actual, user } => StoreFault::NotStrWrite { name: name.to_string(), actual, user },
        F::NotFloat => StoreFault::NotFloat { name: name.to_string() },
        F::NotWritable => StoreFault::NotWritable { name: name.to_string() },
        F::ZeroDArg => StoreFault::ZeroDArg { name: name.to_string() },
        F::LocalOutsideFrame => StoreFault::FloatLocalOutsideFrame { name: name.to_string() },
        F::DynamicOutsideScope => StoreFault::DynamicOutsideScope { name: name.to_string() },
        F::Internal(s) => internal(format!("{s}（变量 {name}）")),
        F::SparseFull(kind) => StoreFault::SparseFull {
            name: name.to_string(),
            kind,
            limit: SPARSE_LIMIT,
        },
        F::OutOfMemory { class, bytes, committed, limit } => StoreFault::OutOfMemory(crate::error::OutOfMem {
            class,
            requested: bytes,
            committed,
            limit,
        }),
    }
}

/// 变量仓储。单线程模型（R2：非原子计数、!Send/!Sync 由 ErbStr 的 Rc 保证）。
pub struct VariableStore {
    defs: Vec<VarDef>,
    by_name: HashMap<String, u32>,
    g_int1: Vec<Vec<i64>>,
    g_int2: Vec<Vec<i64>>,
    g_int3: Vec<Vec<i64>>,
    g_str1: Vec<Vec<u32>>,
    /// 系统 0 维字符串（`SAVEDATA_TEXT`，每列 1 格）。
    g_str0: Vec<Vec<u32>>,
    g_float0: Vec<Vec<f64>>,
    g_float1: Vec<Vec<f64>>,
    g_float2: Vec<Vec<f64>>,
    g_float3: Vec<Vec<f64>>,
    local_floats: HashMap<(String, String), Vec<f64>>,
    local_float_sizes: HashMap<(String, String), usize>,
    func_stack: Vec<String>,
    dynamic_float_data: HashMap<u32, Vec<f64>>,
    dynamic_float_stack: HashMap<u32, Vec<Vec<f64>>>,
    /// 函数键（大写）→ 该函数私有动态浮点 def id；enter/leave 免全量扫描 defs。
    dynamic_float_by_func: HashMap<String, Vec<u32>>,
    float_defaults: Vec<f64>,
    chars: CharaTable,
    /// 当前有效角色数（`CHARANUM`，从 0 起；`chars.count` 是槽容量）。
    chara_active: usize,
    csv: Vec<Vec<u32>>,
    pool: StringTable,
    sparse_ints: SparseBank<i64>,
    sparse_strs: SparseBank<u32>,
    legacy_sparse_key: bool,
    refs: Vec<RefVal>,
    /// 每个 REF 定义在共享 refs 银行中的起始槽；各变量独占 `[base, base + row_len)`。
    ref_bases: HashMap<u32, u32>,
    budget: Option<Box<dyn BudgetSink>>,
    usage_vars: u64,
    usage_strings: u64,
    /// 会话级 aux 槽（`save.wiring`/`save.sidecar`/`mod.events.handlers` 等）；不属存档内容。
    pub aux: AuxSlotMap,
    /// 符号元数据**共享句柄**（唯一权威状态在 `rusera_vm_types::SymbolService` 内）；store
    /// 仅保留兼容 API 的薄代理，不拥有/不复制符号表。Clone store 共享同一权威实例。
    symbols: SymbolService,
}

const SPARSE_INT_ENTRY: u64 = 32; // SKey(24) + i64(8)
const SPARSE_STR_ENTRY: u64 = 32; // SKey(24) + StrId(4) 对齐

impl VariableStore {
    /// 空仓储（用户变量由 `define` 追加；测试核心语义用 `new_system`）。
    pub fn empty(chara_count: usize) -> VariableStore {
        Self::from_defs(Vec::new(), chara_count)
    }

    /// 4.981 系统布局（chara_count 个角色槽，默认 128）。
    pub fn new_system(chara_count: usize) -> VariableStore {
        Self::from_defs(system_defs(), chara_count)
    }

    /// 按 `VariableSize.csv` 调整后的尺寸构造系统布局（`VariableSizes.kt:72`：
    /// 尺寸配置必须在构造 `VariableStore` 之前完成，存储池按此一次性分配）。
    pub fn new_system_with_sizes(
        chara_count: usize,
        sizes: &crate::var_size::VariableSizes,
    ) -> VariableStore {
        Self::from_defs(crate::layout::system_defs_with_sizes(sizes), chara_count)
    }

    pub fn from_defs(defs: Vec<VarDef>, chara_count: usize) -> VariableStore {
        fn ncols(defs: &[VarDef], want: Storage) -> usize {
            defs.iter()
                .filter(|d| d.storage == want)
                .map(|d| d.index as usize + 1)
                .max()
                .unwrap_or(0)
        }
        let mut g_int1 = vec![Vec::new(); ncols(&defs, Storage::GInt1)];
        let mut g_int2 = vec![Vec::new(); ncols(&defs, Storage::GInt2)];
        let mut g_int3 = vec![Vec::new(); ncols(&defs, Storage::GInt3)];
        let mut g_str1 = vec![Vec::new(); ncols(&defs, Storage::GStr1)];
        let mut g_str0 = vec![Vec::new(); ncols(&defs, Storage::GStr0)];
        let mut g_float0 = vec![Vec::new(); ncols(&defs, Storage::Float0)];
        let mut g_float1 = vec![Vec::new(); ncols(&defs, Storage::Float1)];
        let mut g_float2 = vec![Vec::new(); ncols(&defs, Storage::Float2)];
        let mut g_float3 = vec![Vec::new(); ncols(&defs, Storage::Float3)];
        let mut chars = CharaTable {
            count: chara_count,
            int1: vec![Vec::new(); ncols(&defs, Storage::CInt1)],
            int2: vec![Vec::new(); ncols(&defs, Storage::CInt2)],
            str1: vec![Vec::new(); ncols(&defs, Storage::CStr1)],
            int0: vec![Vec::new(); ncols(&defs, Storage::CInt0)],
            str0: vec![Vec::new(); ncols(&defs, Storage::CStr0)],
            float1: vec![Vec::new(); ncols(&defs, Storage::CFloat1)],
            float2: vec![Vec::new(); ncols(&defs, Storage::CFloat2)],
            float3: vec![Vec::new(); ncols(&defs, Storage::CFloat3)],
        };
        let mut csv = vec![Vec::new(); ncols(&defs, Storage::Csv)];
        let pool = StringTable::new();
        let mut usage_vars: u64 = 0;

        for d in &defs {
            let idx = d.index as usize;
            let row = d.row_len as usize;
            match d.storage {
                Storage::GInt1 => {
                    g_int1[idx] = vec![0i64; row];
                    usage_vars += (row * 8) as u64;
                }
                Storage::GInt2 => {
                    g_int2[idx] = vec![0i64; row];
                    usage_vars += (row * 8) as u64;
                }
                Storage::GInt3 => {
                    g_int3[idx] = vec![0i64; row];
                    usage_vars += (row * 8) as u64;
                }
                Storage::GStr1 => {
                    g_str1[idx] = vec![0u32; row];
                    usage_vars += (row * 4) as u64;
                }
                Storage::GStr0 => {
                    g_str0[idx] = vec![0u32; row];
                    usage_vars += (row * 4) as u64;
                }
                Storage::Float1 => {
                    g_float1[idx] = vec![0.0f64; row];
                    usage_vars += (row * 8) as u64;
                }
                Storage::Float0 => {
                    g_float0[idx] = vec![0.0f64; row];
                    usage_vars += (row * 8) as u64;
                }
                Storage::Float2 => {
                    g_float2[idx] = vec![0.0f64; row];
                    usage_vars += (row * 8) as u64;
                }
                Storage::Float3 => {
                    g_float3[idx] = vec![0.0f64; row];
                    usage_vars += (row * 8) as u64;
                }
                Storage::CFloat1 => {
                    chars.float1[idx] = vec![0.0f64; chara_count.saturating_mul(row)];
                    usage_vars += (chara_count.saturating_mul(row) * 8) as u64;
                }
                Storage::CFloat2 => {
                    chars.float2[idx] = vec![0.0f64; chara_count.saturating_mul(row)];
                    usage_vars += (chara_count.saturating_mul(row) * 8) as u64;
                }
                Storage::CFloat3 => {
                    chars.float3[idx] = vec![0.0f64; chara_count.saturating_mul(row)];
                    usage_vars += (chara_count.saturating_mul(row) * 8) as u64;
                }
                Storage::CInt1 => {
                    chars.int1[idx] = vec![0i64; chara_count.saturating_mul(row)];
                    usage_vars += (chara_count.saturating_mul(row) * 8) as u64;
                }
                Storage::CInt2 => {
                    chars.int2[idx] = vec![0i64; chara_count.saturating_mul(row)];
                    usage_vars += (chara_count.saturating_mul(row) * 8) as u64;
                }
                Storage::CStr1 => {
                    chars.str1[idx] = vec![0u32; chara_count.saturating_mul(row)];
                    usage_vars += (chara_count.saturating_mul(row) * 4) as u64;
                }
                Storage::CInt0 => {
                    chars.int0[idx] = vec![0i64; chara_count.saturating_mul(row)];
                    usage_vars += (chara_count.saturating_mul(row) * 8) as u64;
                }
                Storage::CStr0 => {
                    chars.str0[idx] = vec![0u32; chara_count.saturating_mul(row)];
                    usage_vars += (chara_count.saturating_mul(row) * 4) as u64;
                }
                Storage::Csv => {
                    // 初值口径：官方 `names[slot] = new string[MaxDataList[slot]]`，元素为 null，
                    // 取值前由 loadDataTo 填充；未装载 CSV 时读出空串（StringTable id 0）。
                    // 锚：reference/emuera-cs/ConstantData.cs:676-680（names[i] = new string[MaxDataList[i]]、
                    //     ItemPrice = new long[MaxDataList[6]]）、:682-710 loadDataTo；
                    //     reference/emuera-skia-4.981/Emuera/.../ConstantData.cs:70,128-130（count=29, names[count+1]）、
                    //     :769,788（README/DATA.CSV 装载后才有值）。
                    csv[idx] = vec![0u32; row];
                    usage_vars += (row * 4) as u64;
                }
                // 局部/动态浮点惰性分配；REF/FORBID 无数据列；局部整数/字符串与伪变量由
                // exec 帧与运行时持有，store 不分配（`Storage::has_store_columns` 为 false）。
                Storage::LocalFloat
                | Storage::DynamicFloat
                | Storage::Ref
                | Storage::Forbid
                | Storage::LocalInt
                | Storage::LocalStr
                | Storage::Pseudo => {}
            }
        }
        let by_name = defs
            .iter()
            .enumerate()
            .map(|(i, d)| (d.name.clone(), i as u32))
            .collect();
        let float_defaults = vec![0.0; defs.len()];
        VariableStore {
            defs,
            by_name,
            g_int1,
            g_int2,
            g_int3,
            g_str1,
            g_str0,
            g_float0,
            g_float1,
            g_float2,
            g_float3,
            local_floats: HashMap::new(),
            local_float_sizes: HashMap::new(),
            func_stack: Vec::new(),
            dynamic_float_data: HashMap::new(),
            dynamic_float_stack: HashMap::new(),
            dynamic_float_by_func: HashMap::new(),
            float_defaults,
            chars,
            chara_active: 0,
            csv,
            pool,
            sparse_ints: SparseBank::default(),
            sparse_strs: SparseBank::default(),
            // 修正口径为默认：family 标签隔离全局/角色/类型，旧 Kotlin 碰撞行为仅显式复现。
            legacy_sparse_key: false,
            refs: Vec::new(),
            ref_bases: HashMap::new(),
            budget: None,
            usage_vars,
            usage_strings: 0,
            aux: AuxSlotMap::new(),
            symbols: SymbolService::new(),
        }
    }

    /// 把一条 CSV 名字表项写进 `Storage::Csv` 列族（`csv[slot][index]`）。
    /// Kotlin 锚：`VariableStore.kt:1137` `Storage.CSV_CONST -> registry.csvTables[def.index][elem]`，
    /// 名字表由 `GameDataLoader` 读 `<root>/CSV/*.CSV` 第 2 列建立（`CsvLoader.kt:363-379`）。
    /// 下标越界返回 `Internal`（装载期已按 `maxDataList[slot]` 校验，正常不会发生）。
    pub fn set_csv_name(&mut self, slot: usize, index: usize, name: &str) -> Result<(), StoreFault> {
        let row_len = self
            .csv
            .get(slot)
            .map(Vec::len)
            .ok_or(internal("csv bank out of range"))?;
        if index >= row_len {
            return Err(internal("csv row out of range"));
        }
        let before = self.pool.chars_total();
        let sid = self.pool.intern(name);
        let added = self.pool.chars_total() - before;
        if added > 0 {
            self.charge(BudgetClass::Strings, added * 2)?;
        }
        self.csv[slot][index] = sid;
        Ok(())
    }

    // ---------------- 定义面 ----------------

    /// 兼容的无 Result 定义入口。新代码需处理预算失败/槽形状冲突时用 [`Self::try_define`]；
    /// 本入口仅在所有既有测试的无预算场景成功，异常显式 panic 并带具体故障，不再静默漏记账。
    pub fn define(&mut self, def: VarDef) -> u32 {
        match self.try_define(def) {
            Ok(id) => id,
            Err(error) => panic!("VariableStore::define 失败（请改用 try_define）: {error}"),
        }
    }

    /// 追加定义；仅为真正新建的列计 Variables，既存同形槽幂等复用，异形槽显式拒绝。
    pub fn try_define(&mut self, def: VarDef) -> Result<u32, StoreFault> {
        if let Some(&previous_id) = self.by_name.get(&def.name) {
            // 完全相同定义重放是幂等（返回既有 id，不再追加影子 def）；异形同名才显式拒绝。
            if self.defs.get(previous_id as usize) == Some(&def) {
                return Ok(previous_id);
            }
            return Err(StoreFault::DuplicateName {
                name: def.name.clone(),
                previous_id,
            });
        }
        let id = self.defs.len() as u32;
        let idx = def.index as usize;
        let row = def.row_len as usize;
        let chars = self.chars.count.saturating_mul(row);
        let (exists, found) = match def.storage {
            Storage::GInt1 => (self.g_int1.len() > idx, self.g_int1.get(idx).map_or(0, Vec::len)),
            Storage::GInt2 => (self.g_int2.len() > idx, self.g_int2.get(idx).map_or(0, Vec::len)),
            Storage::GInt3 => (self.g_int3.len() > idx, self.g_int3.get(idx).map_or(0, Vec::len)),
            Storage::GStr1 => (self.g_str1.len() > idx, self.g_str1.get(idx).map_or(0, Vec::len)),
            Storage::CInt1 => (self.chars.int1.len() > idx, self.chars.int1.get(idx).map_or(0, Vec::len)),
            Storage::CInt2 => (self.chars.int2.len() > idx, self.chars.int2.get(idx).map_or(0, Vec::len)),
            Storage::CStr1 => (self.chars.str1.len() > idx, self.chars.str1.get(idx).map_or(0, Vec::len)),
            Storage::Csv => (self.csv.len() > idx, self.csv.get(idx).map_or(0, Vec::len)),
            Storage::Float0 => (self.g_float0.len() > idx, self.g_float0.get(idx).map_or(0, Vec::len)),
            Storage::Float1 => (self.g_float1.len() > idx, self.g_float1.get(idx).map_or(0, Vec::len)),
            Storage::Float2 => (self.g_float2.len() > idx, self.g_float2.get(idx).map_or(0, Vec::len)),
            Storage::Float3 => (self.g_float3.len() > idx, self.g_float3.get(idx).map_or(0, Vec::len)),
            Storage::CFloat1 => (self.chars.float1.len() > idx, self.chars.float1.get(idx).map_or(0, Vec::len)),
            Storage::CFloat2 => (self.chars.float2.len() > idx, self.chars.float2.get(idx).map_or(0, Vec::len)),
            Storage::CFloat3 => (self.chars.float3.len() > idx, self.chars.float3.get(idx).map_or(0, Vec::len)),
            Storage::GStr0 => (self.g_str0.len() > idx, self.g_str0.get(idx).map_or(0, Vec::len)),
            Storage::CInt0 => (self.chars.int0.len() > idx, self.chars.int0.get(idx).map_or(0, Vec::len)),
            Storage::CStr0 => (self.chars.str0.len() > idx, self.chars.str0.get(idx).map_or(0, Vec::len)),
            _ => (false, 0),
        };
        let expected = if def.storage.is_chara() && def.storage.has_store_columns() { chars } else { row };
        // resize_with 留下的空列是尚未定义的占位符，可按新形状分配；已存在非零列异形则拒绝。
        let placeholder = exists && found == 0 && expected > 0;
        if exists && found != expected && !placeholder {
            return Err(StoreFault::ColumnShapeConflict {
                name: def.name.clone(),
                storage: match def.storage {
                    Storage::GInt1 => "GInt1",
                    Storage::GInt2 => "GInt2",
                    Storage::GInt3 => "GInt3",
                    Storage::GStr1 => "GStr1",
                    Storage::CInt1 => "CInt1",
                    Storage::CInt2 => "CInt2",
                    Storage::CStr1 => "CStr1",
                    Storage::Csv => "Csv",
                    Storage::Float0 => "Float0",
                    Storage::Float1 => "Float1",
                    Storage::Float2 => "Float2",
                    Storage::Float3 => "Float3",
                    Storage::CFloat1 => "CFloat1",
                    Storage::CFloat2 => "CFloat2",
                    Storage::CFloat3 => "CFloat3",
                    Storage::GStr0 => "GStr0",
                    Storage::CInt0 => "CInt0",
                    Storage::CStr0 => "CStr0",
                    _ => "无数据列",
                },
                expected,
                found,
            });
        }
        if (!exists || placeholder) && def.storage.has_store_columns() {
            let element_bytes = if def.storage.is_str() || def.storage == Storage::Csv { 4u64 } else { 8u64 };
            let bytes = (expected as u64)
                .checked_mul(element_bytes)
                .ok_or(internal("definition budget overflow"))?;
            // 只计真正新增的一列；POD 分配的既有 usage 从此刻起完整包含本 store 列。
            self.charge(BudgetClass::Variables, bytes)?;
        }
        // 与 `from_defs` 同口径：每种有数据列的 storage 按其 [index] 槽分配列；
        // 槽已存在时保留原列（与上一版仅 Float*/CFloat*/GStr0/CInt0/CStr0 的
        // 既有行为一致，避免重复 define 覆盖已写数据）。锚：Kotlin
        // `VariableStore.kt` 各变量族按注册表建列（VariableData.cs:3014-3139 注册序），
        // 用户 #DIM 追加走同一存储列族；Rust 旧实现漏掉 GInt*/GStr1/CInt*/CStr1/Csv
        // 导致 `empty()+define()` 读这些族报 Internal("bank out of range")。
        match def.storage {
            Storage::GInt1 | Storage::GInt2 | Storage::GInt3 => {
                let bank = match def.storage {
                    Storage::GInt1 => &mut self.g_int1,
                    Storage::GInt2 => &mut self.g_int2,
                    _ => &mut self.g_int3,
                };
                if bank.len() <= idx {
                    bank.resize_with(idx + 1, Vec::new);
                    bank[idx] = vec![0i64; row];
                } else if expected > 0 && bank[idx].is_empty() {
                    bank[idx] = vec![0i64; row];
                }
            }
            Storage::GStr1 => {
                if self.g_str1.len() <= idx {
                    self.g_str1.resize_with(idx + 1, Vec::new);
                    self.g_str1[idx] = vec![0u32; row];
                } else if expected > 0 && self.g_str1[idx].is_empty() {
                    self.g_str1[idx] = vec![0u32; row];
                }
            }
            Storage::CInt1 | Storage::CInt2 => {
                let bank = match def.storage {
                    Storage::CInt1 => &mut self.chars.int1,
                    _ => &mut self.chars.int2,
                };
                if bank.len() <= idx {
                    bank.resize_with(idx + 1, Vec::new);
                    bank[idx] = vec![0i64; chars];
                } else if expected > 0 && bank[idx].is_empty() {
                    bank[idx] = vec![0i64; chars];
                }
            }
            Storage::CStr1 => {
                if self.chars.str1.len() <= idx {
                    self.chars.str1.resize_with(idx + 1, Vec::new);
                    self.chars.str1[idx] = vec![0u32; chars];
                } else if expected > 0 && self.chars.str1[idx].is_empty() {
                    self.chars.str1[idx] = vec![0u32; chars];
                }
            }
            Storage::Csv => {
                if self.csv.len() <= idx {
                    self.csv.resize_with(idx + 1, Vec::new);
                    self.csv[idx] = vec![0u32; row];
                } else if expected > 0 && self.csv[idx].is_empty() {
                    self.csv[idx] = vec![0u32; row];
                }
            }
            Storage::Float0 | Storage::Float1 | Storage::Float2 | Storage::Float3 => {
                let (bank, n) = match def.storage {
                    Storage::Float0 => (&mut self.g_float0, row),
                    Storage::Float1 => (&mut self.g_float1, row),
                    Storage::Float2 => (&mut self.g_float2, row),
                    _ => (&mut self.g_float3, row),
                };
                if bank.len() <= idx {
                    bank.resize_with(idx + 1, Vec::new);
                    bank[idx] = vec![0.0; n];
                } else if expected > 0 && bank[idx].is_empty() {
                    bank[idx] = vec![0.0; n];
                }
            }
            Storage::CFloat1 | Storage::CFloat2 | Storage::CFloat3 => {
                let bank = match def.storage {
                    Storage::CFloat1 => &mut self.chars.float1,
                    Storage::CFloat2 => &mut self.chars.float2,
                    _ => &mut self.chars.float3,
                };
                if bank.len() <= idx {
                    bank.resize_with(idx + 1, Vec::new);
                    bank[idx] = vec![0.0; chars];
                } else if expected > 0 && bank[idx].is_empty() {
                    bank[idx] = vec![0.0; chars];
                }
            }
            Storage::GStr0 => {
                if self.g_str0.len() <= idx {
                    self.g_str0.resize_with(idx + 1, Vec::new);
                    self.g_str0[idx] = vec![0u32; row];
                } else if expected > 0 && self.g_str0[idx].is_empty() {
                    self.g_str0[idx] = vec![0u32; row];
                }
            }
            Storage::CInt0 => {
                if self.chars.int0.len() <= idx {
                    self.chars.int0.resize_with(idx + 1, Vec::new);
                    self.chars.int0[idx] = vec![0i64; chars];
                } else if expected > 0 && self.chars.int0[idx].is_empty() {
                    self.chars.int0[idx] = vec![0i64; chars];
                }
            }
            Storage::CStr0 => {
                if self.chars.str0.len() <= idx {
                    self.chars.str0.resize_with(idx + 1, Vec::new);
                    self.chars.str0[idx] = vec![0u32; chars];
                } else if expected > 0 && self.chars.str0[idx].is_empty() {
                    self.chars.str0[idx] = vec![0u32; chars];
                }
            }
            // 局部/动态浮点惰性分配；REF/FORBID 无数据列；局部整数/字符串与伪变量由
            // exec 帧与运行时持有，store 不分配（`Storage::has_store_columns` 为 false）。
            Storage::LocalFloat
            | Storage::DynamicFloat
            | Storage::Ref
            | Storage::Forbid
            | Storage::LocalInt
            | Storage::LocalStr
            | Storage::Pseudo => {}
        }
        self.by_name.insert(def.name.clone(), id);
        if def.storage == Storage::DynamicFloat {
            if let Some(owner) = &def.private_of {
                self.dynamic_float_by_func
                    .entry(owner.to_ascii_uppercase())
                    .or_default()
                    .push(id);
            }
        }
        self.defs.push(def);
        self.float_defaults.push(0.0);
        Ok(id)
    }

    /// 追加用户 `#DIM ... CHARADATA` 变量：自动选该角色存储族当前最大槽之后的唯一槽，
    /// 建立 `chars.count × 声明行宽` 的 SoA 列并计入 Variables 预算。仅接受 store 实际支持的
    /// 角色数组族（`CInt1`/`CInt2`/`CStr1`）；`dims` 是去掉隐式角色首维后的声明维度。
    ///
    /// 返回 def id 可直接传 `sort_characters_by_int/str` 及 `read/write_*_def`。
    pub fn define_user_chara_var(
        &mut self,
        name: impl Into<String>,
        storage: Storage,
        dims: &[u32],
    ) -> Result<u32, StoreFault> {
        let next_index = match storage {
            Storage::CInt1 => self.chars.int1.len(),
            Storage::CInt2 => self.chars.int2.len(),
            Storage::CStr1 => self.chars.str1.len(),
            _ => {
                return Err(internal(
                    "用户 CHARADATA 仅支持 CInt1/CInt2/CStr1 角色数组存储族",
                ))
            }
        };
        let index = u16::try_from(next_index)
            .map_err(|_| internal("用户 CHARADATA 列槽超过 u16 容量"))?;
        let def = crate::layout::make_def(name, storage, index, dims, true);
        self.try_define(def)
    }

    /// 追加一个 REF 槽列（长度 len），返回定义号；每个变量在 refs 银行独占一段槽。
    pub fn define_ref_var(&mut self, name: impl Into<String>, len: u32) -> Result<u32, StoreFault> {
        let bytes = (len as usize * std::mem::size_of::<RefVal>()) as u64;
        let base = u32::try_from(self.refs.len())
            .map_err(|_| internal("REF bank offset overflow"))?;
        let end = (base as usize).checked_add(len as usize)
            .ok_or(internal("REF bank length overflow"))?;
        self.charge(BudgetClass::Variables, bytes)?;
        let def = make_def(name, Storage::Ref, 0, &[len], true);
        if self.refs.len() < end {
            self.refs.resize(end, RefVal::None);
        }
        let id = self.try_define(def)?;
        self.ref_bases.insert(id, base);
        Ok(id)
    }

    pub fn def_count(&self) -> usize {
        self.defs.len()
    }

    pub fn defs(&self) -> &[VarDef] {
        &self.defs
    }

    // ---------------- 符号查询元数据：权威在 `rusera_vm_types::SymbolService`，以下为兼容薄代理 ----------------

    /// 指向本 store 所代理的共享符号权威（同一 `Rc<RefCell<…>>`，不复制元数据）。
    pub fn symbol_service(&self) -> &SymbolService {
        &self.symbols
    }

    /// 共享权威句柄的独立 clone（`Rc` 引用计数 +1；exec/runtime 读取/注入用）。
    pub fn share_symbols(&self) -> SymbolService {
        self.symbols.share()
    }

    /// 装载/初始化装配：绑定外部权威服务（之后 store 代理与外部服务修改互见）。
    pub fn with_symbol_service(mut self, symbols: SymbolService) -> Self {
        self.symbols = symbols;
        self
    }

    /// 同 [`Self::with_symbol_service`]，供已持有 `&mut VariableStore` 的装配路径换绑。
    pub fn install_symbol_service(&mut self, symbols: SymbolService) {
        self.symbols = symbols;
    }

    /// 注入 `#DEFINE` 宏名表（装配/宿主侧；ISDEFINED/ENUMMACRO 数据源，不属存档）。
    pub fn set_macro_names(&mut self, names: Vec<String>) {
        self.symbols.set_macro_names(names);
    }

    /// `#DEFINE` 宏名表（源表顺序）只读借用守卫；直接借权威表，无快照复制。
    pub fn macro_names(&self) -> std::cell::Ref<'_, Vec<String>> {
        self.symbols.macro_names()
    }

    /// 注入用户函数种类（`kind`：1=普通 @label、2=`#FUNCTION`、3=`#FUNCTIONS`；
    /// 键统一大写；EXISTFUNCTION/EXISTMETH 数据源）。
    pub fn set_user_function_kind(&mut self, name: &str, kind: u8) {
        self.symbols.set_user_function_kind(name, kind);
    }

    /// 按大写名查用户函数种类（1/2/3；未注入返 `None`）。规范大写标量查找零分配。
    pub fn user_function_kind(&self, name: &str) -> Option<u8> {
        self.symbols.user_function_kind(name)
    }

    /// 全部用户函数种类（大写键 → 1/2/3；ENUMFUNC 合并去重用）。
    /// 返回按名称升序的独立 BTreeMap，不把内部 HashMap 随机种子泄漏给调用方。
    /// （兼容快照 API；exec 热路径改用 [`Self::symbol_service`] / `SymbolService` 借用视图。）
    pub fn user_function_kinds(&self) -> BTreeMap<String, u8> {
        self.symbols.user_function_kinds_snapshot()
    }

    /// 注入 RELATION 逆引关键词快照（装配层从角色模板表抽取；对应 Kotlin
    /// `relationKeywords()` 的整表快照，VariableStore.kt:2228-2229）。
    pub fn set_relation_keywords(&mut self, table: BTreeMap<String, i64>) {
        self.symbols.set_relation_keywords(table);
    }

    /// 增量登记一个 RELATION 逆引键（首到先得，对齐 Kotlin `templatesByName.putIfAbsent`，
    /// VariableStore.kt:2200-2204）；已存在的键不覆盖。
    pub fn insert_relation_keyword(&mut self, keyword: impl Into<String>, no: i64) {
        self.symbols.insert_relation_keyword(keyword, no);
    }

    /// RELATION 逆引关键词表（键 → 角色 NO；未注入为空表）只读借用守卫。
    pub fn relation_keywords(&self) -> std::cell::Ref<'_, BTreeMap<String, i64>> {
        self.symbols.relation_keywords()
    }

    pub fn def_by_id(&self, id: u32) -> Option<&VarDef> {
        self.defs.get(id as usize)
    }

    /// 名字解析：先精确，再 ASCII 大写回退（Kotlin 注册表统一大写，`VariableRegistry.kt:477-531`）。
    pub fn def_id(&self, name: &str) -> Option<u32> {
        if let Some(&id) = self.by_name.get(name) {
            return Some(id);
        }
        let up = name.to_ascii_uppercase();
        self.by_name.get(&up).copied()
    }

    pub fn resolve(&self, name: &str) -> Result<u32, StoreFault> {
        self.def_id(name).ok_or_else(|| StoreFault::Undefined { name: name.to_string() })
    }

    /// 当前作用域解析到的 `name` 是否恰为指定 `code` 的系统变量定义。
    /// 用于 PICKUPCHARA 等按 `Identifier.Code` 豁免的站点（C# `Process.ScriptProc.cs:284`；
    /// Kotlin `VariableStore.isSystemVarCode`）。
    pub fn is_system_var_code(&self, name: &str, code: u32) -> bool {
        let Some(id) = self.def_id(name) else {
            return false;
        };
        let Some(def) = self.def_by_id(id) else {
            return false;
        };
        !def.is_user && crate::var_size::variable_code(&def.name) == Some(code)
    }

    /// 角色槽**预分配容量**（SoA 银行长度，构造时给定，默认 128/256）。
    ///
    /// 这不是官方 `CharacterList.Count`：后者是活跃登记数，见 [`Self::active_chara_count`]。
    /// 角色变量的角色位闸必须用活跃数（C# `CharaVariableToken.cs:58`
    /// `arguments[0] >= varData.CharacterList.Count`；Kotlin `VariableStore.kt:1241`
    /// `pos >= characters.count`），不得用容量冒充。
    pub fn chara_count(&self) -> usize {
        self.chars.count
    }

    /// 当前活跃登记角色数（`CHARANUM` / C# `CharacterList.Count`；0 起）。
    ///
    /// 由 [`Self::add_chara_slot`]（ADDCHARA）递增、[`Self::delete_chara_slot`] /
    /// [`Self::clear_characters`] 递减；存档桥装载时由 [`Self::set_active_chara_count`] 同步。
    pub fn active_chara_count(&self) -> usize {
        self.chara_active
    }

    /// 存档装载：把活跃登记数同步为存档角色块数（C# 读档重建 `CharacterList.Count`）。
    ///
    /// 仅存档桥 `apply`/`restore` 使用；`n` 不得超过预分配容量（`chars.count`），
    /// 否则返回 [`StoreFault::CharaOor`]。调用方须在写入角色块**之前**设置，使角色位闸放行。
    pub fn set_active_chara_count(&mut self, n: usize) -> Result<(), StoreFault> {
        if n > self.chars.count {
            return Err(StoreFault::CharaOor {
                name: "LOAD".to_string(),
                arg_no: 1,
                val: n as i64,
            });
        }
        self.chara_active = n;
        Ok(())
    }

    /// 角色 bank 的整列清零（`clear_characters`）。
    fn clear_chara_bank_all<T: Copy + Default>(bank: &mut [Vec<T>]) {
        for col in bank {
            col.fill(T::default());
        }
    }

    /// 角色 bank 中单槽行清零；不移动其他行、不改活动数。
    fn clear_chara_bank_slot<T: Copy + Default>(bank: &mut [Vec<T>], cap: usize, pos: usize) {
        let cap = cap.max(1);
        for col in bank {
            let row = col.len() / cap;
            let Some(start) = pos.checked_mul(row) else { continue };
            let Some(range) = start.checked_add(row).and_then(|end| col.get_mut(start..end)) else {
                continue;
            };
            range.fill(T::default());
        }
    }

    fn shift_chara_bank<T: Copy>(bank: &mut [Vec<T>], cap: usize, pos: usize, active: usize, zero: T) {
        for col in bank {
            Self::shift_chara_column_left(col, cap, pos, active, zero);
        }
    }

    fn copy_chara_bank<T: Copy>(bank: &mut [Vec<T>], cap: usize, from: usize, to: usize) {
        for col in bank {
            Self::copy_chara_column(col, cap, from, to);
        }
    }

    fn swap_chara_bank<T: Copy>(bank: &mut [Vec<T>], cap: usize, a: usize, b: usize) {
        for col in bank {
            Self::swap_chara_column(col, cap, a, b);
        }
    }

    fn permute_chara_bank<T: Copy>(bank: &mut [Vec<T>], cap: usize, perm: &[usize], n: usize) {
        for col in bank {
            Self::permute_chara_column(col, cap, perm, n);
        }
    }

    /// 追加一个角色槽（清零该槽的角色数组），返回新角色位置（0 起）。
    pub fn add_chara_slot(&mut self) -> Result<usize, StoreFault> {
        if self.chara_active >= self.chars.count {
            return Err(StoreFault::CharaOor {
                name: "ADDCHARA".to_string(),
                arg_no: 1,
                val: self.chara_active as i64,
            });
        }
        let pos = self.chara_active;
        let cap = self.chars.count;
        Self::clear_chara_bank_slot(&mut self.chars.int1, cap, pos);
        Self::clear_chara_bank_slot(&mut self.chars.int2, cap, pos);
        Self::clear_chara_bank_slot(&mut self.chars.int0, cap, pos);
        Self::clear_chara_bank_slot(&mut self.chars.str1, cap, pos);
        Self::clear_chara_bank_slot(&mut self.chars.str0, cap, pos);
        Self::clear_chara_bank_slot(&mut self.chars.float1, cap, pos);
        Self::clear_chara_bank_slot(&mut self.chars.float2, cap, pos);
        Self::clear_chara_bank_slot(&mut self.chars.float3, cap, pos);
        let dropped_i = Self::transform_chara_sparse(&self.defs, &mut self.sparse_ints, |old| (old != pos as i64).then_some(old));
        let dropped_s = Self::transform_chara_sparse(&self.defs, &mut self.sparse_strs, |old| (old != pos as i64).then_some(old));
        self.release(BudgetClass::Variables, dropped_i as u64 * SPARSE_INT_ENTRY + dropped_s as u64 * SPARSE_STR_ENTRY);
        self.chara_active += 1;
        Ok(pos)
    }

    /// 动态扩容角色 SoA 银行容量（`LOADCHARA` 的 `CharacterList.AddRange` 追加语义）。
    ///
    /// 官方 `VariableEvaluator.LoadChara`（`VariableEvaluator.cs:2285-2316`）把存档角色
    /// 逐个读入 `List<CharacterData>` 后 `varData.CharacterList.AddRange(list)`（:2315），
    /// 角色列表按需增长；Rust 侧角色银行在构造时按 `chara_count` 一次性分配
    /// （[`Self::new_system`]/[`Self::new_system_with_sizes`]），[`Self::add_chara_slot`]
    /// 仅在预分配容量内激活。本方法在**不移动既有角色位置**的前提下给全部角色 SoA 列
    /// 追加零初始化槽位并抬高 `chars.count`；`chara_active` 不变，新槽随后由
    /// [`Self::add_chara_slot`] 或 [`Self::set_active_chara_count`] 激活。
    ///
    /// 仅追加、不压缩、不改既有下标；`min <= chars.count` 时 no-op。
    /// 限制：`new_system(0)`/[`Self::empty`] 构造时角色列为空、无法反推每列行宽，
    /// 此时扩容为 no-op（生产装配均用正容量，如 session 注入的 256）。
    pub fn ensure_chara_capacity(&mut self, min: usize) -> Result<(), StoreFault> {
        let old = self.chars.count;
        if min <= old {
            return Ok(());
        }
        let added = min - old;
        let mut added_bytes = 0u64;
        for def in &self.defs {
            if def.storage.is_chara() && def.storage.has_store_columns() {
                let element_bytes = if def.storage.is_str() { 4u64 } else { 8u64 };
                let bytes = u64::try_from(def.row_len)
                    .ok()
                    .and_then(|width| width.checked_mul(added as u64))
                    .and_then(|cells| cells.checked_mul(element_bytes))
                    .ok_or(internal("chara capacity budget overflow"))?;
                added_bytes = added_bytes
                    .checked_add(bytes)
                    .ok_or(internal("chara capacity budget overflow"))?;
            }
        }
        // 预算先行：拒绝扩容不改变任何列、count 或 usage。
        self.charge(BudgetClass::Variables, added_bytes)?;
        fn grow<T: Default + Clone>(
            bank: &mut [Vec<T>],
            storage: Storage,
            defs: &[VarDef],
            new_count: usize,
        ) {
            for (column_index, col) in bank.iter_mut().enumerate() {
                let width = defs
                    .iter()
                    .find(|d| d.storage == storage && d.index as usize == column_index)
                    .map(|d| d.row_len as usize)
                    .unwrap_or(0);
                col.resize(new_count.saturating_mul(width), T::default());
            }
        }
        grow(&mut self.chars.int1, Storage::CInt1, &self.defs, min);
        grow(&mut self.chars.int2, Storage::CInt2, &self.defs, min);
        grow(&mut self.chars.int0, Storage::CInt0, &self.defs, min);
        grow(&mut self.chars.str1, Storage::CStr1, &self.defs, min);
        grow(&mut self.chars.str0, Storage::CStr0, &self.defs, min);
        grow(&mut self.chars.float1, Storage::CFloat1, &self.defs, min);
        grow(&mut self.chars.float2, Storage::CFloat2, &self.defs, min);
        grow(&mut self.chars.float3, Storage::CFloat3, &self.defs, min);
        self.chars.count = min;
        Ok(())
    }

    /// 清空全部角色数据（`RESETDATA` / `DeleteAllCharacters`）。
    ///
    /// 角色槽计数归零，并把角色 SoA 银行（int0/int1/int2/str0/str1/float1-3）整列清零。
    /// 只动角色银行，不碰全局 `g_*` 银行，因此非 CHARADATA 的全局 CONST 初值不受影响
    /// （Kotlin `VariableStore.resetData` → `deleteAllCharacters`，VariableStore.kt:4373-4384；
    /// C# `VariableEvaluator.cs:1241-1249` 的 DelCharacter 按槽 Dispose + RemoveAt）。
    pub fn clear_characters(&mut self) {
        Self::clear_chara_bank_all(&mut self.chars.int0);
        Self::clear_chara_bank_all(&mut self.chars.int1);
        Self::clear_chara_bank_all(&mut self.chars.int2);
        Self::clear_chara_bank_all(&mut self.chars.str0);
        Self::clear_chara_bank_all(&mut self.chars.str1);
        Self::clear_chara_bank_all(&mut self.chars.float1);
        Self::clear_chara_bank_all(&mut self.chars.float2);
        Self::clear_chara_bank_all(&mut self.chars.float3);
        let dropped_i = Self::transform_chara_sparse(&self.defs, &mut self.sparse_ints, |_| None);
        let dropped_s = Self::transform_chara_sparse(&self.defs, &mut self.sparse_strs, |_| None);
        self.release(BudgetClass::Variables, dropped_i as u64 * SPARSE_INT_ENTRY + dropped_s as u64 * SPARSE_STR_ENTRY);
        self.chara_active = 0;
    }

    /// 清空单个角色槽的角色数据（`DELCHARA` 的按槽区间清理）。
    ///
    /// 仅清零该槽在各角色银行中的行区间；不做 Kotlin `CharacterTable.removeAt` 的左移压缩、
    /// 也不递减活动计数（Rust 侧槽位压缩与 DELCHARA 派发变体待接线，见交付「需组长接线」）。
    /// 越界（`pos >= chara_active`）返回 `StoreFault::CharaOor`，对齐 C#
    /// `VariableEvaluator.cs:1243-1246` 的 OoRDelChara 判定。
    pub fn clear_chara_slot(&mut self, pos: usize) -> Result<(), StoreFault> {
        if pos >= self.chara_active {
            return Err(StoreFault::CharaOor {
                name: "DELCHARA".to_string(),
                arg_no: 1,
                val: pos as i64,
            });
        }
        let cap = self.chars.count;
        Self::clear_chara_bank_slot(&mut self.chars.int1, cap, pos);
        Self::clear_chara_bank_slot(&mut self.chars.int2, cap, pos);
        Self::clear_chara_bank_slot(&mut self.chars.int0, cap, pos);
        Self::clear_chara_bank_slot(&mut self.chars.str1, cap, pos);
        Self::clear_chara_bank_slot(&mut self.chars.str0, cap, pos);
        Self::clear_chara_bank_slot(&mut self.chars.float1, cap, pos);
        Self::clear_chara_bank_slot(&mut self.chars.float2, cap, pos);
        Self::clear_chara_bank_slot(&mut self.chars.float3, cap, pos);
        Ok(())
    }

    /// 把角色银行某一列的第 `pos` 槽删除：`pos+1..active` 行左移一格，
    /// 尾槽（旧 `active-1` 行）清零。`cap` 是槽容量，`row = col.len() / cap` 为每槽元素数。
    ///
    /// 净效果对齐 C# `VariableEvaluator.cs:1241-1249`（先 `Dispose()` 目标槽再
    /// `CharacterList.RemoveAt` 左移）与 Kotlin `CharacterTable.removeAt`
    /// （`CharacterTable.kt:164-169` + `shiftBlock` 左移、`count--`）：
    /// 活动槽 `0..active-1` 依次为旧 `0..pos-1`、`pos+1..active-1`，尾槽不可达且清零。
    fn shift_chara_column_left<T: Copy>(col: &mut [T], cap: usize, pos: usize, active: usize, zero: T) {
        let row = col.len() / cap.max(1);
        if row == 0 || pos >= active || active > cap {
            return;
        }
        let move_elems = (active - pos - 1) * row;
        if move_elems > 0 {
            let src = (pos + 1) * row;
            // copy_within 走 memmove 语义，源/目的区间重叠也安全（左移）。
            col.copy_within(src..src + move_elems, pos * row);
        }
        let tail = (active - 1) * row;
        for v in col.iter_mut().skip(tail).take(row) {
            *v = zero;
        }
    }

    /// DELCHARA：按槽删除角色（左移压缩 + 尾槽清零 + `chara_active` 递减）。
    ///
    /// 越界（`pos < 0` 或 `pos >= chara_active`）返回 `StoreFault::CharaOor`，
    /// 对齐 C# `VariableEvaluator.cs:1243-1246` 的 `OoRDelChara` 判定（先判后删）。
    /// 与 [`Self::clear_chara_slot`] 的区别：后者只清零不压缩、不递减，仅供不改变
    /// 角色数的按槽清理；DELCHARA 必须走本方法。
    pub fn delete_character(&mut self, pos: i64) -> Result<(), StoreFault> {
        if pos < 0 || pos as usize >= self.chara_active {
            return Err(StoreFault::CharaOor {
                name: "DELCHARA".to_string(),
                arg_no: 1,
                val: pos,
            });
        }
        let pos = pos as usize;
        let active = self.chara_active;
        let cap = self.chars.count.max(1);
        Self::shift_chara_bank(&mut self.chars.int1, cap, pos, active, 0i64);
        Self::shift_chara_bank(&mut self.chars.int2, cap, pos, active, 0i64);
        Self::shift_chara_bank(&mut self.chars.int0, cap, pos, active, 0i64);
        Self::shift_chara_bank(&mut self.chars.str1, cap, pos, active, 0u32);
        Self::shift_chara_bank(&mut self.chars.str0, cap, pos, active, 0u32);
        Self::shift_chara_bank(&mut self.chars.float1, cap, pos, active, 0.0f64);
        Self::shift_chara_bank(&mut self.chars.float2, cap, pos, active, 0.0f64);
        Self::shift_chara_bank(&mut self.chars.float3, cap, pos, active, 0.0f64);
        let dropped_i = Self::transform_chara_sparse(&self.defs, &mut self.sparse_ints, |old| {
            if old == pos as i64 { None } else if old > pos as i64 { Some(old - 1) } else { Some(old) }
        });
        let dropped_s = Self::transform_chara_sparse(&self.defs, &mut self.sparse_strs, |old| {
            if old == pos as i64 { None } else if old > pos as i64 { Some(old - 1) } else { Some(old) }
        });
        self.release(BudgetClass::Variables, dropped_i as u64 * SPARSE_INT_ENTRY + dropped_s as u64 * SPARSE_STR_ENTRY);
        self.chara_active -= 1;
        Ok(())
    }

    /// 复制单个角色槽行：`from` 行 → `to` 行（逐列覆盖）。
    /// 越界（任一位置 `<0` 或 `>= chara_active`）返回 `StoreFault::CharaOor`。
    /// 锚：Kotlin `VariableStore.copyCharacter(from, to)`（`VariableStore.kt:2441-2449`）
    /// → `CharacterTable.copy(to, from)`（`CharacterTable.kt:171-183`）；
    /// C# `VariableEvaluator.cs:1368-1376` 的 `CopyTo` 方向（源 x → 目标 Count-1）。
    fn copy_chara_column<T: Copy>(col: &mut [T], cap: usize, from: usize, to: usize) {
        let row = col.len() / cap.max(1);
        if row == 0 {
            return;
        }
        let (fs, ts) = (from * row, to * row);
        col.copy_within(fs..fs + row, ts);
    }

    /// COPYCHARA：把 `from` 号角色复制到 `to` 号槽（目标槽被源覆盖，角色数不变）。
    /// 锚：Kotlin `VariableStore.kt:2441-2449`（先判 from/to 越界，文案「复制的原/目标角色不存在」）。
    pub fn copy_character(&mut self, from: i64, to: i64) -> Result<(), StoreFault> {
        if from < 0 || from as usize >= self.chara_active {
            return Err(StoreFault::CharaOor {
                name: "COPYCHARA".to_string(),
                arg_no: 1,
                val: from,
            });
        }
        if to < 0 || to as usize >= self.chara_active {
            return Err(StoreFault::CharaOor {
                name: "COPYCHARA".to_string(),
                arg_no: 2,
                val: to,
            });
        }
        let (from, to) = (from as usize, to as usize);
        if from == to {
            return Ok(());
        }
        let cap = self.chars.count.max(1);
        Self::copy_chara_bank(&mut self.chars.int1, cap, from, to);
        Self::copy_chara_bank(&mut self.chars.int2, cap, from, to);
        Self::copy_chara_bank(&mut self.chars.int0, cap, from, to);
        Self::copy_chara_bank(&mut self.chars.str1, cap, from, to);
        Self::copy_chara_bank(&mut self.chars.str0, cap, from, to);
        Self::copy_chara_bank(&mut self.chars.float1, cap, from, to);
        Self::copy_chara_bank(&mut self.chars.float2, cap, from, to);
        Self::copy_chara_bank(&mut self.chars.float3, cap, from, to);
        let (int_add, int_remove) = Self::sparse_copy_counts(&self.defs, &self.sparse_ints, from as i64, to as i64);
        let (str_add, str_remove) = Self::sparse_copy_counts(&self.defs, &self.sparse_strs, from as i64, to as i64);
        let additions = int_add + str_add;
        let removals = int_remove + str_remove;
        if additions > removals {
            self.charge_core(BudgetClass::Variables, (additions - removals) as u64 * SPARSE_INT_ENTRY)
                .map_err(|f| fault("COPYCHARA", f))?;
        }
        Self::copy_chara_sparse(&self.defs, &mut self.sparse_ints, from as i64, to as i64);
        Self::copy_chara_sparse(&self.defs, &mut self.sparse_strs, from as i64, to as i64);
        if removals > additions {
            self.release(BudgetClass::Variables, (removals - additions) as u64 * SPARSE_INT_ENTRY);
        }
        Ok(())
    }

    /// 交换两个角色槽行（逐列交换）。`a == b` 时不动。
    /// 锚：Kotlin `VariableStore.swapCharacters`（`VariableStore.kt:2472-2488`）
    /// → `CharacterTable.swap`（`CharacterTable.kt:273-287`，同位早退）；
    /// C# `VariableEvaluator.cs:1378-1395`（`x == y` 不动，先统一判界）。
    fn swap_chara_column<T: Copy>(col: &mut [T], cap: usize, a: usize, b: usize) {
        let row = col.len() / cap.max(1);
        if row == 0 || a == b {
            return;
        }
        for k in 0..row {
            col.swap(a * row + k, b * row + k);
        }
    }

    /// SWAPCHARA：交换 `a`/`b` 两个角色槽（角色数不变）。
    /// 越界返回 `StoreFault::CharaOor`；`a == b` 幂等成功。
    pub fn swap_characters(&mut self, a: i64, b: i64) -> Result<(), StoreFault> {
        if a < 0 || a as usize >= self.chara_active {
            return Err(StoreFault::CharaOor {
                name: "SWAPCHARA".to_string(),
                arg_no: 1,
                val: a,
            });
        }
        if b < 0 || b as usize >= self.chara_active {
            return Err(StoreFault::CharaOor {
                name: "SWAPCHARA".to_string(),
                arg_no: 2,
                val: b,
            });
        }
        let (a, b) = (a as usize, b as usize);
        if a == b {
            return Ok(());
        }
        let cap = self.chars.count.max(1);
        Self::swap_chara_bank(&mut self.chars.int1, cap, a, b);
        Self::swap_chara_bank(&mut self.chars.int2, cap, a, b);
        Self::swap_chara_bank(&mut self.chars.int0, cap, a, b);
        Self::swap_chara_bank(&mut self.chars.str1, cap, a, b);
        Self::swap_chara_bank(&mut self.chars.str0, cap, a, b);
        Self::swap_chara_bank(&mut self.chars.float1, cap, a, b);
        Self::swap_chara_bank(&mut self.chars.float2, cap, a, b);
        Self::swap_chara_bank(&mut self.chars.float3, cap, a, b);
        Self::transform_chara_sparse(&self.defs, &mut self.sparse_ints, |old| {
            Some(if old == a as i64 { b as i64 } else if old == b as i64 { a as i64 } else { old })
        });
        Self::transform_chara_sparse(&self.defs, &mut self.sparse_strs, |old| {
            Some(if old == a as i64 { b as i64 } else if old == b as i64 { a as i64 } else { old })
        });
        Ok(())
    }

    /// ADDCOPYCHARA：先校验源 `src` 越界（不追加），再追加一个空角色槽，
    /// 最后把 `src` 号角色复制到新追加的尾位，返回新槽位置。
    /// 锚：Kotlin `VariableStore.addCopyCharacter`（`VariableStore.kt:2458-2465`，
    /// 判界先于 `addPseudoCharacter`）；C# `VariableEvaluator.cs:1368-1376`
    /// （`AddPseudoCharacter()` 后 `CharacterList[x].CopyTo(CharacterList[Count-1])`）。
    pub fn add_copy_character(&mut self, src: i64) -> Result<usize, StoreFault> {
        if src < 0 || src as usize >= self.chara_active {
            return Err(StoreFault::CharaOor {
                name: "ADDCOPYCHARA".to_string(),
                arg_no: 1,
                val: src,
            });
        }
        let pos = self.add_chara_slot()?;
        self.copy_character(src, pos as i64)?;
        Ok(pos)
    }

    /// PICKUPCHARA：把 `no_list` 中的角色按给定顺序挪到表头，其余从表尾删除；
    /// MASTER/TARGET/ASSI 三个角色指针重绑到各自角色的新位置，未被选中的指针归 -1。
    ///
    /// 锚：C# `VariableEvaluator.cs:1288-1353`（`PickUpChara`）+ `Process.cs:1267-1283`
    /// （语句层实参校验）；Kotlin `VariableStore.pickUpCharacters`
    /// （`VariableStore.kt:2530-2559`）。
    ///
    /// 与 Kotlin 同口径：指针读在 forbid/0 长数组时返回 -1（`charaPointer`，
    /// `VariableStore.kt:2501-2504`）；指针写在 forbid 时静默丢弃（`:2507-2510`）。
    pub fn pickup_characters(&mut self, no_list: &[i64]) -> Result<(), StoreFault> {
        self.run_transaction(false, |trial| trial.pickup_characters_inner(no_list))
            .map_err(|error| match error {
                StoreTransactionError::Operation(error) | StoreTransactionError::Budget(error) => error,
            })
    }

    fn read_chara_pointer(&self, name: &str) -> Result<i64, StoreFault> {
        match self.read_int(name, &[0]) {
            Ok(value) => Ok(value),
            Err(StoreFault::Forbid { .. } | StoreFault::ZeroDArg { .. } | StoreFault::Oor { .. }) => Ok(-1),
            Err(error) => Err(error),
        }
    }

    fn write_chara_pointer(&mut self, name: &str, value: i64) -> Result<(), StoreFault> {
        match self.write_int(name, &[0], value) {
            Ok(()) => Ok(()),
            Err(StoreFault::Forbid { .. } | StoreFault::ZeroDArg { .. } | StoreFault::Oor { .. }) => Ok(()),
            Err(error) => Err(error),
        }
    }

    fn pickup_characters_inner(&mut self, no_list: &[i64]) -> Result<(), StoreFault> {
        // 先校验完整名单；禁止先清指针后才发现越界，把失败留在半改状态。
        // 去重 + 跳过负数（保持首次出现序），head/next 把原先 O(n²) 的
        // `contains`/`indexOf` 压到 O(n)，与原写法逐句等价（Kotlin :1295-1317）。
        let mut picked: Vec<i64> = Vec::new();
        let mut heads: std::collections::HashMap<i64, isize> = std::collections::HashMap::new();
        for &v in no_list {
            if v >= 0 && v as usize >= self.chara_active {
                return Err(StoreFault::CharaOor { name: "PICKUPCHARA".to_string(), arg_no: 1, val: v });
            }
            if v >= 0 && !heads.contains_key(&v) {
                heads.insert(v, -1);
                picked.push(v);
            }
        }
        let mut next = vec![-1isize; picked.len()];
        for idx in (0..picked.len()).rev() {
            let v = picked[idx];
            next[idx] = heads.get(&v).copied().unwrap_or(-1);
            heads.insert(v, idx as isize);
        }
        let old_target = self.read_chara_pointer("TARGET")?;
        let old_assi = self.read_chara_pointer("ASSI")?;
        let old_master = self.read_chara_pointer("MASTER")?;
        // 先全部写 -1：未被选中的指针之后保持 -1（Kotlin :2534-2536）。
        self.write_chara_pointer("TARGET", -1)?;
        self.write_chara_pointer("ASSI", -1)?;
        self.write_chara_pointer("MASTER", -1)?;

        // 交换就位 + 指针重绑（Kotlin :2543-2552）。
        for j in 0..picked.len() {
            let jl = j as i64;
            if picked[j] != jl {
                self.swap_characters(picked[j], jl)?;
                let k = heads.get(&jl).copied().unwrap_or(-1);
                if k > j as isize {
                    let k = k as usize;
                    picked[k] = picked[j];
                    heads.insert(jl, next[k]);
                }
            }
            if self.read_chara_pointer("TARGET")? < 0 && picked[j] == old_target {
                self.write_chara_pointer("TARGET", jl)?;
            }
            if self.read_chara_pointer("ASSI")? < 0 && picked[j] == old_assi {
                self.write_chara_pointer("ASSI", jl)?;
            }
            if self.read_chara_pointer("MASTER")? < 0 && picked[j] == old_master {
                self.write_chara_pointer("MASTER", jl)?;
            }
        }

        // 尾段降序删除（Kotlin :2554-2558）。
        let active = self.chara_active;
        if picked.len() < active {
            for num in (picked.len()..active).rev() {
                self.delete_character(num as i64)?;
            }
        }
        Ok(())
    }

    /// SORTCHARA：按整型角色变量键稳定排序全部活跃角色行（asc=true 升序）。
    /// fixMaster 口径：MASTER 摘出排序后插回原槽位、不重定位；仅 TARGET/ASSI
    /// 按旧→新位置重绑（C# `VariableEvaluator.cs:1414-1466`）。
    /// 锚：Kotlin `StatementExecutor.kt:987-1005` → `VariableStore.sortCharactersByInt`；
    /// C# `FunctionIdentifier.cs:1465-1489` + `VariableEvaluator.cs:1408 SetSortKey`。
    pub fn sort_characters_by_int(
        &mut self,
        def_id: u32,
        elem: &[i64],
        asc: bool,
    ) -> Result<(), StoreFault> {
        let n = self.chara_active;
        if n <= 1 {
            return Ok(());
        }
        let mut keys: Vec<(i64, usize)> = Vec::with_capacity(n);
        for c in 0..n {
            let mut slot = Vec::with_capacity(1 + elem.len());
            slot.push(c as i64);
            slot.extend_from_slice(elem);
            let v = self.read_int_def(def_id, &slot)?;
            keys.push((v, c));
        }
        self.apply_chara_sort(keys, asc)
    }

    /// SORTCHARA 字符串键版本（同 [`Self::sort_characters_by_int`]，键按 UTF-16 串字典序）。
    pub fn sort_characters_by_str(
        &mut self,
        def_id: u32,
        elem: &[i64],
        asc: bool,
    ) -> Result<(), StoreFault> {
        let n = self.chara_active;
        if n <= 1 {
            return Ok(());
        }
        let mut keys: Vec<(Vec<u16>, usize)> = Vec::with_capacity(n);
        for c in 0..n {
            let mut slot = Vec::with_capacity(1 + elem.len());
            slot.push(c as i64);
            slot.extend_from_slice(elem);
            let s = self.read_str_def(def_id, &slot)?;
            // C# String 比较是 UTF-16 code unit 序；不得先转 UTF-8/标量或做有损解码。
            keys.push((s.units().to_vec(), c));
        }
        self.apply_chara_sort(keys, asc)
    }

    /// 整型/字符串排序共用尾部：稳定键序 → fixMaster 钉位 → 行重排 → TARGET/ASSI 重绑。
    fn apply_chara_sort<K: Ord>(
        &mut self,
        mut keys: Vec<(K, usize)>,
        asc: bool,
    ) -> Result<(), StoreFault> {
        let n = keys.len();
        keys.sort_by(|x, y| {
            let c = if asc { x.0.cmp(&y.0) } else { y.0.cmp(&x.0) };
            if c == std::cmp::Ordering::Equal {
                x.1.cmp(&y.1)
            } else {
                c
            }
        });
        let sorted_old: Vec<usize> = keys.iter().map(|(_, old)| *old).collect();
        let master = Self::read_optional_sort_pointer(self, "MASTER")?;
        let pin = (0..n as i64).contains(&master);
        if pin && n <= 2 {
            // C# VariableEvaluator.cs:1433-1436：fixMaster 钉位且角色数 ≤2 时不重排。
            return Ok(());
        }
        let order = Self::fix_master_order(n, master, pin, &sorted_old);
        self.permute_chara_rows(&order);
        self.remap_chara_pointers(&order)?;
        Ok(())
    }

    /// 按 `perm[new_pos] = old_pos` 重排全部角色 SoA 银行的活跃行（int/str/float 列）。
    fn permute_chara_rows(&mut self, perm: &[usize]) {
        let cap = self.chars.count.max(1);
        let n = perm.len();
        Self::permute_chara_bank(&mut self.chars.int0, cap, perm, n);
        Self::permute_chara_bank(&mut self.chars.int1, cap, perm, n);
        Self::permute_chara_bank(&mut self.chars.int2, cap, perm, n);
        Self::permute_chara_bank(&mut self.chars.str0, cap, perm, n);
        Self::permute_chara_bank(&mut self.chars.str1, cap, perm, n);
        Self::permute_chara_bank(&mut self.chars.float1, cap, perm, n);
        Self::permute_chara_bank(&mut self.chars.float2, cap, perm, n);
        Self::permute_chara_bank(&mut self.chars.float3, cap, perm, n);
        let mut inverse = vec![usize::MAX; n];
        for (new_pos, &old_pos) in perm.iter().enumerate().take(n) {
            if old_pos < n {
                inverse[old_pos] = new_pos;
            }
        }
        let dropped_i = Self::transform_chara_sparse(&self.defs, &mut self.sparse_ints, |old| {
            old.try_into().ok().and_then(|i: usize| inverse.get(i).copied())
                .filter(|&i| i != usize::MAX).map(|i| i as i64)
        });
        let dropped_s = Self::transform_chara_sparse(&self.defs, &mut self.sparse_strs, |old| {
            old.try_into().ok().and_then(|i: usize| inverse.get(i).copied())
                .filter(|&i| i != usize::MAX).map(|i| i as i64)
        });
        self.release(BudgetClass::Variables, dropped_i as u64 * SPARSE_INT_ENTRY + dropped_s as u64 * SPARSE_STR_ENTRY);
    }

    /// 原地按 `perm[new] = old` 重排单列：只暂存一行 + visited 位图，不再整列 `to_vec`。
    fn permute_chara_column<T: Copy>(col: &mut [T], cap: usize, perm: &[usize], n: usize) {
        let row = col.len() / cap;
        if row == 0 || n == 0 || n > perm.len() || n.saturating_mul(row) > col.len() {
            return;
        }
        if perm[..n].iter().any(|&src| src >= n) {
            return;
        }
        let mut visited = vec![false; n];
        let mut saved = col[..row].to_vec();
        for start in 0..n {
            if visited[start] {
                continue;
            }
            saved.copy_from_slice(&col[start * row..(start + 1) * row]);
            let mut current = start;
            loop {
                visited[current] = true;
                let source = perm[current];
                if source == start {
                    col[current * row..(current + 1) * row].copy_from_slice(&saved);
                    break;
                }
                // 源节点尚未被本次环写入（仍是旧行），copy_within 处理可能的重叠。
                col.copy_within(source * row..(source + 1) * row, current * row);
                current = source;
                if visited[current] {
                    break;
                }
            }
        }
    }

    /// fixMaster 排序序：MASTER 有效时把其旧槽位钉在原位（摘出排序后插回同位置），
    /// 其余角色按稳定排序填充；MASTER 无效时全量排序。
    /// 锚：C# `VariableEvaluator.cs:1414-1466`（fixMaster 摘出/插回，`:1455` 不重定位 MASTER）；
    /// Kotlin `VariableStore.kt:2592-2622`。
    fn fix_master_order(n: usize, master: i64, pin: bool, sorted_old: &[usize]) -> Vec<usize> {
        let rest: Vec<usize> = sorted_old
            .iter()
            .copied()
            .filter(|&old| !(pin && old as i64 == master))
            .collect();
        let mut order = vec![0usize; n];
        let mut ri = 0;
        for pos in 0..n {
            if pin && pos as i64 == master {
                order[pos] = master as usize;
            } else {
                order[pos] = rest[ri];
                ri += 1;
            }
        }
        order
    }

    /// 排序后只重绑 TARGET/ASSI（MASTER 钉位不重定位，C# `VariableEvaluator.cs:1455-1466`）；
    /// 指针越界（-1 或 >=n）时保持原值。
    fn read_optional_sort_pointer(&self, name: &str) -> Result<i64, StoreFault> {
        match self.read_int(name, &[0]) {
            Ok(value) => Ok(value),
            Err(StoreFault::Undefined { .. }) => Ok(-1),
            Err(error) => Err(error),
        }
    }

    fn remap_chara_pointers(&mut self, order: &[usize]) -> Result<(), StoreFault> {
        for name in ["TARGET", "ASSI"] {
            let old = match self.read_int(name, &[0]) {
                Ok(value) => value,
                Err(StoreFault::Undefined { .. }) => -1,
                Err(error) => return Err(error),
            };
            if old < 0 || old as usize >= order.len() {
                continue;
            }
            if let Some(new) = order.iter().position(|&old_pos| old_pos as i64 == old) {
                self.write_int(name, &[0], new as i64)?;
            }
        }
        Ok(())
    }

    pub fn pool(&self) -> &StringTable {
        &self.pool
    }

    /// 持久化/布局 dump 的规范顺序（按 def id 升序），供 oracle 对拍与快照排序用（§2.2.4）。
    pub fn layout_dump(&self) -> Vec<(u32, String, u16, u16, [u32; 3], u8, bool)> {
        self.defs
            .iter()
            .enumerate()
            .map(|(i, d)| {
                (i as u32, d.name.clone(), d.storage.tag(), d.index, d.dims, d.rank, d.writable)
            })
            .collect()
    }

    // ---------------- 预算记账 ----------------

    /// 装入预算 sink；先把当前常驻占用补记进账（失败即拒绝装入）。
    pub fn install_budget(&mut self, mut sink: Box<dyn BudgetSink>) -> Result<(), StoreFault> {
        if self.usage_vars > 0 {
            sink.try_charge(BudgetClass::Variables, self.usage_vars)
                .map_err(StoreFault::OutOfMemory)?;
        }
        if self.usage_strings > 0 {
            sink.try_charge(BudgetClass::Strings, self.usage_strings)
                .map_err(StoreFault::OutOfMemory)?;
        }
        self.budget = Some(sink);
        Ok(())
    }

    pub fn take_budget(&mut self) -> Option<Box<dyn BudgetSink>> {
        self.budget.take()
    }

    /// 事务式载入：在独立候选 store 上执行全部写入，函数成功且预算可提交后才整体换入。
    /// `reset_values=true` 从同声明的全新默认值开始（NORMAL 读档重建语义）；否则克隆当前值。
    /// 失败时原 store、aux、预算记账和值字节均保持调用前状态。
    pub fn run_transaction<T, E>(
        &mut self,
        reset_values: bool,
        operation: impl FnOnce(&mut Self) -> Result<T, E>,
    ) -> Result<T, StoreTransactionError<E>> {
        let mut trial = self.clone_for_transaction(reset_values);
        let value = operation(&mut trial).map_err(StoreTransactionError::Operation)?;
        let delta_vars = i128::from(trial.usage_vars) - i128::from(self.usage_vars);
        let delta_strings = i128::from(trial.usage_strings) - i128::from(self.usage_strings);
        if let Some(budget) = self.budget.as_mut() {
            let mut charged_vars = 0u64;
            if delta_vars > 0 {
                let amount = delta_vars as u64;
                budget
                    .try_charge(BudgetClass::Variables, amount)
                    .map_err(|error| StoreTransactionError::Budget(StoreFault::OutOfMemory(error)))?;
                charged_vars = amount;
            }
            if delta_strings > 0 {
                if let Err(error) = budget.try_charge(BudgetClass::Strings, delta_strings as u64) {
                    if charged_vars != 0 {
                        budget.uncharge(BudgetClass::Variables, charged_vars);
                    }
                    return Err(StoreTransactionError::Budget(StoreFault::OutOfMemory(error)));
                }
            }
            if delta_vars < 0 {
                budget.uncharge(BudgetClass::Variables, (-delta_vars) as u64);
            }
            if delta_strings < 0 {
                budget.uncharge(BudgetClass::Strings, (-delta_strings) as u64);
            }
        }
        trial.aux = std::mem::take(&mut self.aux);
        trial.budget = self.budget.take();
        *self = trial;
        Ok(value)
    }

    fn clone_for_transaction(&self, reset_values: bool) -> Self {
        if reset_values {
            // 保留原 SoA 容量但 active=0 且各值归默认；读写重建逐槽填存档值。
            let mut fresh = Self::from_defs(self.defs.clone(), self.chars.count);
            fresh.symbols = self.symbols.clone();
            fresh.dynamic_float_by_func = self.dynamic_float_by_func.clone();
            return fresh;
        }
        Self {
            defs: self.defs.clone(),
            by_name: self.by_name.clone(),
            g_int1: self.g_int1.clone(),
            g_int2: self.g_int2.clone(),
            g_int3: self.g_int3.clone(),
            g_str1: self.g_str1.clone(),
            g_str0: self.g_str0.clone(),
            g_float0: self.g_float0.clone(),
            g_float1: self.g_float1.clone(),
            g_float2: self.g_float2.clone(),
            g_float3: self.g_float3.clone(),
            local_floats: self.local_floats.clone(),
            local_float_sizes: self.local_float_sizes.clone(),
            func_stack: self.func_stack.clone(),
            dynamic_float_data: self.dynamic_float_data.clone(),
            dynamic_float_stack: self.dynamic_float_stack.clone(),
            dynamic_float_by_func: self.dynamic_float_by_func.clone(),
            float_defaults: self.float_defaults.clone(),
            chars: self.chars.clone(),
            chara_active: self.chara_active,
            csv: self.csv.clone(),
            pool: self.pool.clone(),
            sparse_ints: self.sparse_ints.clone(),
            sparse_strs: self.sparse_strs.clone(),
            legacy_sparse_key: self.legacy_sparse_key,
            refs: self.refs.clone(),
            ref_bases: self.ref_bases.clone(),
            budget: None,
            usage_vars: self.usage_vars,
            usage_strings: self.usage_strings,
            aux: AuxSlotMap::default(),
            symbols: self.symbols.clone(),
        }
    }

    pub fn usage(&self, class: BudgetClass) -> u64 {
        match class {
            BudgetClass::Variables => self.usage_vars,
            BudgetClass::Strings => self.usage_strings,
        }
    }

    fn charge(&mut self, class: BudgetClass, bytes: u64) -> Result<(), StoreFault> {
        if bytes == 0 {
            return Ok(());
        }
        if let Some(b) = self.budget.as_mut() {
            b.try_charge(class, bytes).map_err(StoreFault::OutOfMemory)?;
        }
        match class {
            BudgetClass::Variables => self.usage_vars = self.usage_vars.saturating_add(bytes),
            BudgetClass::Strings => self.usage_strings = self.usage_strings.saturating_add(bytes),
        }
        Ok(())
    }

    /// 记账失败把 OutOfMem 的四元组带进内部 F，供外层 `fault` 原样还原。
    fn charge_core(&mut self, class: BudgetClass, bytes: u64) -> Result<(), F> {
        self.charge(class, bytes).map_err(|e| match e {
            StoreFault::OutOfMemory(o) => F::OutOfMemory {
                class: o.class,
                bytes: o.requested,
                committed: o.committed,
                limit: o.limit,
            },
            _ => F::Internal("charge"),
        })
    }

    fn release(&mut self, class: BudgetClass, bytes: u64) {
        if bytes == 0 {
            return;
        }
        if let Some(b) = self.budget.as_mut() {
            b.uncharge(class, bytes);
        }
        match class {
            BudgetClass::Variables => self.usage_vars = self.usage_vars.saturating_sub(bytes),
            BudgetClass::Strings => self.usage_strings = self.usage_strings.saturating_sub(bytes),
        }
    }

    // ---------------- 核心校验（零分配） ----------------

    /// 扁平下标校验。`def` 由调用方已取（读写核顶部已 `defs.get(id)`），避免每次
    /// 读写重复一次 `Vec` 下标查找；校验体只依赖 `def`/`indices`。
    fn check_flat_inner(&self, def: &VarDef, indices: &[i64]) -> Result<Slot, F> {
        if def.is_forbid {
            return Err(F::Forbid);
        }
        let argc = def.arg_count();
        if indices.len() != argc {
            return Err(F::ArgCount { expected: argc, got: indices.len() });
        }
        let rank = def.rank as usize;
        if def.is_chara() {
            // 角色位闸（arg1）用**活跃登记数**而非预分配容量：C# `CharaVariableToken.cs:58`
            // `arguments[0] >= varData.CharacterList.Count`；Kotlin `VariableStore.kt:1241`
            // `pos >= characters.count`。容量 `chars.count` 只决定 SoA 银行长度。
            let pos = indices[0];
            if pos < 0 || pos >= self.chara_active as i64 {
                return Err(F::CharaOor { arg_no: 1, val: pos });
            }
            if rank == 0 {
                return Ok(Slot { pos: pos as usize, elem: 0 });
            }
            if rank == 1 {
                let v = indices[1];
                let n = def.dims[0] as i64;
                if v < 0 || v >= n {
                    return Err(F::CharaOor { arg_no: 2, val: v });
                }
                return Ok(Slot { pos: pos as usize, elem: v as usize });
            }
            let mut elem: i64 = 0;
            for d in 0..rank {
                let v = indices[d + 1];
                let n = def.dims[d] as i64;
                if v < 0 || v >= n {
                    return Err(F::CharaOor { arg_no: (d + 2) as i64, val: v });
                }
                elem = elem
                    .checked_mul(n)
                    .and_then(|x| x.checked_add(v))
                    .ok_or(F::Internal("flat index overflow"))?;
            }
            return Ok(Slot { pos: pos as usize, elem: elem as usize });
        }
        if rank == 0 {
            return Ok(Slot { pos: 0, elem: 0 });
        }
        if rank == 1 {
            let v = indices[0];
            let n = def.dims[0] as i64;
            if v < 0 || v >= n {
                return Err(F::Oor { arg_no: 1, val: v });
            }
            return Ok(Slot { pos: 0, elem: v as usize });
        }
        let mut elem: i64 = 0;
        for d in 0..rank {
            let v = indices[d];
            let n = def.dims[d] as i64;
            if v < 0 || v >= n {
                return Err(F::Oor { arg_no: (d + 1) as i64, val: v });
            }
            elem = elem
                .checked_mul(n)
                .and_then(|x| x.checked_add(v))
                .ok_or(F::Internal("flat index overflow"))?;
        }
        Ok(Slot { pos: 0, elem: elem as usize })
    }

    /// 蓝图 §2.2.3 `check_element`：维度/参数/IsForbid 校验，报变量名。
    ///
    /// 局部变量（`LocalInt`/`LocalStr`，Kotlin `Storage.L_INT`/`L_STR`）保留
    /// `VariableStore.kt:3990-4011` 原分支：Forbid → argCount → 必须 1 个下标；
    /// 帧内实际长度由 exec 帧持有（Kotlin `localSizeOf(f, def)`），store 层没有
    /// `topFrame`，与 Kotlin `topFrame == null` 时相同直接通过（:4000-4008）。
    /// 旧实现误走 `check_flat_inner`，会按静态 `dims[0]` 对局部变量报 Oor，
    /// 与「局部长度由函数声明决定、可大于默认 1000（:3987）」矛盾。
    pub fn check_element(&self, id: u32, indices: &[i64]) -> Result<(), StoreFault> {
        let name = self.def_name(id);
        let def = self
            .defs
            .get(id as usize)
            .ok_or_else(|| internal("bad var id"))?;
        if matches!(def.storage, Storage::LocalInt | Storage::LocalStr) {
            if def.is_forbid {
                return Err(StoreFault::Forbid { name: name.to_string() });
            }
            let argc = def.arg_count();
            if indices.len() != argc {
                return Err(StoreFault::ArgCount {
                    name: name.to_string(),
                    expected: argc,
                    got: indices.len(),
                });
            }
            // `argc == rank + is_chara`；局部变量 rank=1、非角色 ⇒ 到此处必为 1 个下标。
            // Kotlin :3999 的二次 `indices.size != 1` 在合法 def 上不可达，这里保留断言。
            debug_assert_eq!(indices.len(), 1, "LocalInt/LocalStr 必为 1 个下标");
            return Ok(());
        }
        self.check_flat_inner(&def, indices).map(|_| ()).map_err(|f| fault(name, f))
    }

    fn def_name(&self, id: u32) -> &str {
        self.defs.get(id as usize).map(|d| d.name.as_str()).unwrap_or("<bad id>")
    }

    fn cell(storage: Storage, slot: Slot, row_len: usize) -> usize {
        if storage.is_chara() {
            slot.pos * row_len + slot.elem
        } else {
            slot.elem
        }
    }

    // ---------------- 稠密读写（内部，按 id） ----------------

    fn read_int_core(&self, id: u32, indices: &[i64]) -> Result<i64, F> {
        let def = self.defs.get(id as usize).ok_or(F::Internal("bad var id"))?;
        if def.typ != VarType::Int {
            return Err(F::NotInt { actual: def.typ, user: def.is_user });
        }
        let slot = self.check_flat_inner(&def, indices)?;
        let (storage, idx, row_len) = (def.storage, def.index as usize, def.row_len as usize);
        let ci = Self::cell(storage, slot, row_len);
        match storage {
            Storage::GInt1 => self.g_int1.get(idx).and_then(|v| v.get(ci)).copied().ok_or(F::Internal("int bank out of range")),
            Storage::GInt2 => self.g_int2.get(idx).and_then(|v| v.get(ci)).copied().ok_or(F::Internal("int bank out of range")),
            Storage::GInt3 => self.g_int3.get(idx).and_then(|v| v.get(ci)).copied().ok_or(F::Internal("int bank out of range")),
            Storage::CInt1 => self.chars.int1.get(idx).and_then(|v| v.get(ci)).copied().ok_or(F::Internal("int bank out of range")),
            Storage::CInt2 => self.chars.int2.get(idx).and_then(|v| v.get(ci)).copied().ok_or(F::Internal("int bank out of range")),
            Storage::CInt0 => self.chars.int0.get(idx).and_then(|v| v.get(ci)).copied().ok_or(F::Internal("int bank out of range")),
            _ => Err(F::Internal("not an int array")),
        }
    }

    fn write_int_core(&mut self, id: u32, indices: &[i64], value: i64) -> Result<(), F> {
        let def = self.defs.get(id as usize).ok_or(F::Internal("bad var id"))?;
        if def.typ != VarType::Int {
            return Err(F::NotIntWrite { actual: def.typ, user: def.is_user });
        }
        if !def.writable {
            return Err(F::NotWritable);
        }
        let slot = self.check_flat_inner(&def, indices)?;
        let (storage, idx, row_len) = (def.storage, def.index as usize, def.row_len as usize);
        let ci = Self::cell(storage, slot, row_len);
        match storage {
            Storage::GInt1 => *self.g_int1.get_mut(idx).and_then(|v| v.get_mut(ci)).ok_or(F::Internal("int bank out of range"))? = value,
            Storage::GInt2 => *self.g_int2.get_mut(idx).and_then(|v| v.get_mut(ci)).ok_or(F::Internal("int bank out of range"))? = value,
            Storage::GInt3 => *self.g_int3.get_mut(idx).and_then(|v| v.get_mut(ci)).ok_or(F::Internal("int bank out of range"))? = value,
            Storage::CInt1 => *self.chars.int1.get_mut(idx).and_then(|v| v.get_mut(ci)).ok_or(F::Internal("int bank out of range"))? = value,
            Storage::CInt2 => *self.chars.int2.get_mut(idx).and_then(|v| v.get_mut(ci)).ok_or(F::Internal("int bank out of range"))? = value,
            Storage::CInt0 => *self.chars.int0.get_mut(idx).and_then(|v| v.get_mut(ci)).ok_or(F::Internal("int bank out of range"))? = value,
            _ => return Err(F::Internal("not an int array")),
        }
        Ok(())
    }

    fn read_str_core(&self, id: u32, indices: &[i64]) -> Result<&ErbStr, F> {
        let def = self.defs.get(id as usize).ok_or(F::Internal("bad var id"))?;
        if def.typ != VarType::Str {
            return Err(F::NotStr { actual: def.typ, user: def.is_user });
        }
        let slot = self.check_flat_inner(&def, indices)?;
        let (storage, idx, row_len) = (def.storage, def.index as usize, def.row_len as usize);
        let ci = Self::cell(storage, slot, row_len);
        let sid = match storage {
            Storage::GStr1 => self.g_str1.get(idx).and_then(|v| v.get(ci)).copied().ok_or(F::Internal("str bank out of range"))?,
            Storage::CStr1 => self.chars.str1.get(idx).and_then(|v| v.get(ci)).copied().ok_or(F::Internal("str bank out of range"))?,
            Storage::GStr0 => self.g_str0.get(idx).and_then(|v| v.get(ci)).copied().ok_or(F::Internal("str bank out of range"))?,
            Storage::CStr0 => self.chars.str0.get(idx).and_then(|v| v.get(ci)).copied().ok_or(F::Internal("str bank out of range"))?,
            Storage::Csv => self.csv.get(idx).and_then(|v| v.get(ci)).copied().ok_or(F::Internal("str bank out of range"))?,
            _ => return Err(F::Internal("not a str array")),
        };
        self.pool.lookup(sid).map_err(|_| F::Internal("string pool index out of range"))
    }

    fn write_str_core(&mut self, id: u32, indices: &[i64], value: &ErbStr) -> Result<(), F> {
        let def = self.defs.get(id as usize).ok_or(F::Internal("bad var id"))?;
        if def.typ != VarType::Str {
            return Err(F::NotStrWrite { actual: def.typ, user: def.is_user });
        }
        if !def.writable {
            return Err(F::NotWritable);
        }
        let slot = self.check_flat_inner(&def, indices)?;
        let (storage, idx, row_len) = (def.storage, def.index as usize, def.row_len as usize);
        if !matches!(storage, Storage::GStr1 | Storage::CStr1 | Storage::GStr0 | Storage::CStr0) {
            return Err(F::Internal("not a writable str array"));
        }
        let ci = Self::cell(storage, slot, row_len);
        let sid = self.intern_value(value)?;
        match storage {
            Storage::GStr1 => *self.g_str1.get_mut(idx).and_then(|v| v.get_mut(ci)).ok_or(F::Internal("str bank out of range"))? = sid,
            Storage::CStr1 => *self.chars.str1.get_mut(idx).and_then(|v| v.get_mut(ci)).ok_or(F::Internal("str bank out of range"))? = sid,
            Storage::GStr0 => *self.g_str0.get_mut(idx).and_then(|v| v.get_mut(ci)).ok_or(F::Internal("str bank out of range"))? = sid,
            Storage::CStr0 => *self.chars.str0.get_mut(idx).and_then(|v| v.get_mut(ci)).ok_or(F::Internal("str bank out of range"))? = sid,
            _ => return Err(F::Internal("not a writable str array")),
        }
        Ok(())
    }

    fn intern_value(&mut self, value: &ErbStr) -> Result<u32, F> {
        if let Some(id) = self.pool.id_of_units(value.units()) {
            return Ok(id);
        }
        let added_bytes = (value.units().len() as u64)
            .checked_mul(2)
            .ok_or(F::Internal("string budget overflow"))?;
        // 先过预算再改池：拒绝后池、字符计数与 usage_strings 一律保持原样。
        if added_bytes > 0 {
            self.charge_core(BudgetClass::Strings, added_bytes)?;
        }
        let sid = self.pool.intern_units(value.units());
        Ok(sid)
    }

    // ---------------- 实型（标量 / 静态 1-3D / 角色 1-3D / LOCALF / 动态） ----------------

    fn float_default(&self, id: u32) -> f64 {
        self.float_defaults.get(id as usize).copied().unwrap_or(0.0)
    }

    fn local_key(&self, def: &VarDef) -> Result<(String, String), F> {
        let fk = self.func_stack.last().cloned().ok_or(F::LocalOutsideFrame)?;
        Ok((fk, def.name.clone()))
    }

    fn local_float_size(&self, key: &(String, String), def: &VarDef) -> usize {
        self.local_float_sizes
            .get(key)
            .copied()
            .unwrap_or(def.row_len as usize)
    }

    fn read_local_float(&self, def: &VarDef, indices: &[i64]) -> Result<f64, F> {
        let key = self.local_key(def)?;
        if indices.len() != 1 {
            return Err(F::ArgCount { expected: 1, got: indices.len() });
        }
        let x = indices[0];
        let size = self.local_float_size(&key, def) as i64;
        if x < 0 || x >= size {
            return Err(F::Oor { arg_no: 1, val: x });
        }
        Ok(self
            .local_floats
            .get(&key)
            .and_then(|a| a.get(x as usize))
            .copied()
            .unwrap_or(0.0))
    }

    fn write_local_float(
        &mut self,
        name: &str,
        row_len: usize,
        indices: &[i64],
        value: f64,
    ) -> Result<(), F> {
        let fk = self.func_stack.last().cloned().ok_or(F::LocalOutsideFrame)?;
        let key = (fk, name.to_string());
        if indices.len() != 1 {
            return Err(F::ArgCount { expected: 1, got: indices.len() });
        }
        let x = indices[0];
        let size = self.local_float_sizes.get(&key).copied().unwrap_or(row_len);
        if x < 0 || x >= size as i64 {
            return Err(F::Oor { arg_no: 1, val: x });
        }
        if !self.local_floats.contains_key(&key) {
            self.charge_core(BudgetClass::Variables, (size * 8) as u64)?;
            // `LOCALF`/`ARGF` 是内建局部数组，没有声明初值，首次写分配恒零填充
            // （Kotlin `VariableStore.kt:931` `DoubleArray(e.size)`）。
            self.local_floats.insert(key.clone(), vec![0.0; size]);
        }
        self.local_floats
            .get_mut(&key)
            .and_then(|a| a.get_mut(x as usize))
            .map(|slot| *slot = value)
            .ok_or(F::Internal("local float size changed"))
    }

    fn read_real_core(&self, id: u32, indices: &[i64]) -> Result<f64, F> {
        // 只读引用即可（Storage/typ/index/row_len 均 Copy，LocalFloat 走 &def）；
        // 旧实现 `.cloned()` 每次浮点读克隆整个 VarDef（含 name String 与 dims Vec）。
        let def = self.defs.get(id as usize).ok_or(F::Internal("bad var id"))?;
        if def.typ != VarType::Float {
            // 4.981 `VariableToken.GetFloatValue` 在非浮点变量上抛
            // `CallNonFloatAsFloat`（`VariableToken.cs:101-128`）；Kotlin 为
            // `resolveFloatEntry` 的 `"变量 $name 不是浮点变量"`（`VariableStore.kt:818-825`）。
            return Err(F::NotFloat);
        }
        match def.storage {
            Storage::Float0 => {
                if !indices.is_empty() {
                    return Err(F::ZeroDArg);
                }
                return self
                    .g_float0
                    .get(def.index as usize)
                    .and_then(|v| v.first())
                    .copied()
                    .ok_or(F::Internal("float scalar bank out of range"));
            }
            Storage::LocalFloat => return self.read_local_float(def, indices),
            Storage::DynamicFloat => {
                let slot = self.check_flat_inner(&def, indices)?;
                let ci = Self::cell(def.storage, slot, def.row_len as usize);
                let data = self
                    .dynamic_float_data
                    .get(&id)
                    .ok_or(F::DynamicOutsideScope)?;
                return data.get(ci).copied().ok_or(F::Internal("dynamic float out of range"));
            }
            _ => {}
        }
        let slot = self.check_flat_inner(&def, indices)?;
        let (storage, idx, row_len) = (def.storage, def.index as usize, def.row_len as usize);
        let ci = Self::cell(storage, slot, row_len);
        let bank = match storage {
            Storage::Float1 => self.g_float1.get(idx),
            Storage::Float2 => self.g_float2.get(idx),
            Storage::Float3 => self.g_float3.get(idx),
            Storage::CFloat1 => self.chars.float1.get(idx),
            Storage::CFloat2 => self.chars.float2.get(idx),
            Storage::CFloat3 => self.chars.float3.get(idx),
            _ => return Err(F::Internal("not a float array")),
        };
        bank.and_then(|v| v.get(ci))
            .copied()
            .ok_or(F::Internal("float bank out of range"))
    }

    fn write_real_core(&mut self, id: u32, indices: &[i64], value: f64) -> Result<(), F> {
        // 同 read_real_core：写核只需 &VarDef，避免每次浮点写克隆 name/dims。
        let def = self.defs.get(id as usize).ok_or(F::Internal("bad var id"))?;
        if def.typ != VarType::Float {
            return Err(F::NotFloat);
        }
        if !def.writable {
            return Err(F::NotWritable);
        }
        match def.storage {
            Storage::Float0 => {
                if !indices.is_empty() {
                    return Err(F::ZeroDArg);
                }
                let slot = self
                    .g_float0
                    .get_mut(def.index as usize)
                    .and_then(|v| v.first_mut())
                    .ok_or(F::Internal("float scalar bank out of range"))?;
                *slot = value;
                return Ok(());
            }
            Storage::LocalFloat => {
                // `write_local_float` 取 `&mut self`，与 `def` 对 `self.defs` 的不可变借用冲突；
                // 只复制键所需名字与行宽，不克隆整个 VarDef。
                let name = def.name.clone();
                let row_len = def.row_len as usize;
                return self.write_local_float(&name, row_len, indices, value);
            }
            Storage::DynamicFloat => {
                let slot = self.check_flat_inner(&def, indices)?;
                let ci = Self::cell(def.storage, slot, def.row_len as usize);
                let data = self
                    .dynamic_float_data
                    .get_mut(&id)
                    .ok_or(F::DynamicOutsideScope)?;
                *data.get_mut(ci).ok_or(F::Internal("dynamic float out of range"))? = value;
                return Ok(());
            }
            _ => {}
        }
        let slot = self.check_flat_inner(&def, indices)?;
        let (storage, idx, row_len) = (def.storage, def.index as usize, def.row_len as usize);
        let ci = Self::cell(storage, slot, row_len);
        let bank = match storage {
            Storage::Float1 => self.g_float1.get_mut(idx),
            Storage::Float2 => self.g_float2.get_mut(idx),
            Storage::Float3 => self.g_float3.get_mut(idx),
            Storage::CFloat1 => self.chars.float1.get_mut(idx),
            Storage::CFloat2 => self.chars.float2.get_mut(idx),
            Storage::CFloat3 => self.chars.float3.get_mut(idx),
            _ => return Err(F::Internal("not a float array")),
        };
        *bank
            .and_then(|v| v.get_mut(ci))
            .ok_or(F::Internal("float bank out of range"))? = value;
        Ok(())
    }

    // ---------------- 稀疏 1 维覆盖层 ----------------

    fn sparse_dim_len(def: &VarDef) -> Option<usize> {
        if def.rank == 1
            && matches!(
                def.storage,
                Storage::GInt1 | Storage::GStr1 | Storage::CInt1 | Storage::CStr1
            )
        {
            Some(def.row_len as usize)
        } else {
            None
        }
    }

    fn sparse_precheck(&self, id: u32, indices: &[i64]) -> Result<(), F> {
        let def = self.defs.get(id as usize).ok_or(F::Internal("bad var id"))?;
        if def.is_forbid {
            return Err(F::Forbid);
        }
        if indices.len() != def.arg_count() {
            return Err(F::ArgCount { expected: def.arg_count(), got: indices.len() });
        }
        if def.is_chara() {
            // 与 `check_flat_inner` 同口径：稀疏覆盖层的角色位前置闸也用活跃登记数
            // （C# `CharaVariableToken.cs:58`；Kotlin `VariableStore.kt:1241,1254`）。
            let pos = indices[0];
            if pos < 0 || pos >= self.chara_active as i64 {
                return Err(F::CharaOor { arg_no: 1, val: pos });
            }
        }
        Ok(())
    }

    /// 校验并返回 `(def_id, array/index, pos, elem)`。固定模式用 `(def_id,pos,elem)` 定位
    /// 该 def 专页；legacy 模式用 `(array,pos,elem)` 定位共享兼容页（同列号跨族碰撞如旧）。
    fn sparse_coords(&self, id: u32, indices: &[i64]) -> Result<(u32, u16, i64, i64), F> {
        self.sparse_precheck(id, indices)?;
        let def = &self.defs[id as usize];
        if def.is_chara() {
            Ok((id, def.index, indices[0], indices[1]))
        } else {
            Ok((id, def.index, 0, indices[0]))
        }
    }

    /// 以闭包重映射角色稀疏页条目的 `pos`；只处理固定页（legacy 兼容页 `family=0` 历史上不
    /// 参与角色行变换），返回被删除条目数供预算归还。
    fn transform_chara_sparse<V>(
        defs: &[VarDef],
        bank: &mut SparseBank<V>,
        mut remap: impl FnMut(i64) -> Option<i64>,
    ) -> usize {
        let mut removed = 0usize;
        for (def_id, def) in defs.iter().enumerate() {
            if !matches!(def.storage, Storage::CInt1 | Storage::CStr1) {
                continue;
            }
            let Some(page) = bank.fixed.get_mut(def_id) else {
                continue;
            };
            let old = std::mem::take(page);
            let old_len = old.len();
            for ((pos, elem), value) in old {
                match remap(pos) {
                    Some(new_pos) => {
                        page.insert((new_pos, elem), value);
                    }
                    None => {}
                }
            }
            let new_len = page.len();
            bank.len = bank.len + new_len - old_len;
            removed += old_len.saturating_sub(new_len);
        }
        removed
    }

    fn sparse_copy_counts<V>(defs: &[VarDef], bank: &SparseBank<V>, from: i64, to: i64) -> (usize, usize) {
        let mut additions = 0usize;
        let mut removals = 0usize;
        for (def_id, def) in defs.iter().enumerate() {
            if !matches!(def.storage, Storage::CInt1 | Storage::CStr1) {
                continue;
            }
            if let Some(page) = bank.fixed.get(def_id) {
                for &(pos, _) in page.keys() {
                    if pos == from {
                        additions += 1;
                    }
                    if pos == to {
                        removals += 1;
                    }
                }
            }
        }
        (additions, removals)
    }

    fn copy_chara_sparse<V: Copy>(
        defs: &[VarDef],
        bank: &mut SparseBank<V>,
        from: i64,
        to: i64,
    ) {
        for (def_id, def) in defs.iter().enumerate() {
            if !matches!(def.storage, Storage::CInt1 | Storage::CStr1) {
                continue;
            }
            let Some(page) = bank.fixed.get_mut(def_id) else {
                continue;
            };
            let old = std::mem::take(page);
            let old_len = old.len();
            let mut copies = Vec::new();
            for (key, value) in old {
                if key.0 == to {
                    continue;
                }
                if key.0 == from {
                    copies.push(((to, key.1), value));
                }
                page.insert(key, value);
            }
            for (key, value) in copies {
                page.insert(key, value);
            }
            let new_len = page.len();
            bank.len = bank.len + new_len - old_len;
        }
    }

    fn read_int_rt_inner(&self, id: u32, indices: &[i64]) -> Result<i64, F> {
        match self.read_int_core(id, indices) {
            Ok(v) => Ok(v),
            Err(e @ (F::Oor { .. } | F::CharaOor { .. })) => {
                if Self::sparse_dim_len(self.defs.get(id as usize).ok_or(F::Internal("bad var id"))?).is_none() {
                    return Err(e);
                }
                let (def, array, pos, elem) = self.sparse_coords(id, indices)?;
                let value = if self.legacy_sparse_key {
                    self.sparse_ints.get_legacy(array, pos, elem)
                } else {
                    self.sparse_ints.get_fixed(def, pos, elem)
                };
                Ok(value.copied().unwrap_or(0))
            }
            Err(e) => Err(e),
        }
    }

    fn write_int_rt_inner(&mut self, id: u32, indices: &[i64], value: i64) -> Result<(), F> {
        match self.write_int_core(id, indices, value) {
            Ok(()) => Ok(()),
            Err(e @ (F::Oor { .. } | F::CharaOor { .. })) => {
                if Self::sparse_dim_len(self.defs.get(id as usize).ok_or(F::Internal("bad var id"))?).is_none() {
                    return Err(e);
                }
                let (def, array, pos, elem) = self.sparse_coords(id, indices)?;
                if value == 0 {
                    let removed = if self.legacy_sparse_key {
                        self.sparse_ints.remove_legacy(array, pos, elem)
                    } else {
                        self.sparse_ints.remove_fixed(def, pos, elem)
                    };
                    if removed.is_some() {
                        self.release(BudgetClass::Variables, SPARSE_INT_ENTRY);
                    }
                } else {
                    let (exists, variable_count) = if self.legacy_sparse_key {
                        (
                            self.sparse_ints.contains_legacy(array, pos, elem),
                            self.sparse_ints.legacy_len(array),
                        )
                    } else {
                        (
                            self.sparse_ints.contains_fixed(def, pos, elem),
                            self.sparse_ints.fixed_len(def as usize),
                        )
                    };
                    if !exists {
                    if variable_count >= SPARSE_LIMIT {
                        return Err(F::SparseFull("整数"));
                    }
                    self.charge_core(BudgetClass::Variables, SPARSE_INT_ENTRY)?;
                    }
                    if self.legacy_sparse_key {
                        self.sparse_ints.insert_legacy(array, pos, elem, value);
                    } else {
                        self.sparse_ints.insert_fixed(def, pos, elem, value);
                    }
                }
                Ok(())
            }
            Err(e) => Err(e),
        }
    }

    fn read_str_rt_inner(&self, id: u32, indices: &[i64]) -> Result<&ErbStr, F> {
        match self.read_str_core(id, indices) {
            Ok(s) => Ok(s),
            Err(e @ (F::Oor { .. } | F::CharaOor { .. })) => {
                if Self::sparse_dim_len(self.defs.get(id as usize).ok_or(F::Internal("bad var id"))?).is_none() {
                    return Err(e);
                }
                let (def, array, pos, elem) = self.sparse_coords(id, indices)?;
                let sid = if self.legacy_sparse_key {
                    self.sparse_strs.get_legacy(array, pos, elem)
                } else {
                    self.sparse_strs.get_fixed(def, pos, elem)
                };
                match sid {
                    Some(&sid) => self.pool.lookup(sid).map_err(|_| F::Internal("string pool index out of range")),
                    None => Ok(self.pool.lookup(0).map_err(|_| F::Internal("empty string missing"))?),
                }
            }
            Err(e) => Err(e),
        }
    }

    fn write_str_rt_inner(&mut self, id: u32, indices: &[i64], value: &ErbStr) -> Result<(), F> {
        match self.write_str_core(id, indices, value) {
            Ok(()) => Ok(()),
            Err(e @ (F::Oor { .. } | F::CharaOor { .. })) => {
                if Self::sparse_dim_len(self.defs.get(id as usize).ok_or(F::Internal("bad var id"))?).is_none() {
                    return Err(e);
                }
                let (def, array, pos, elem) = self.sparse_coords(id, indices)?;
                if value.is_empty() {
                    let removed = if self.legacy_sparse_key {
                        self.sparse_strs.remove_legacy(array, pos, elem)
                    } else {
                        self.sparse_strs.remove_fixed(def, pos, elem)
                    };
                    if removed.is_some() {
                        self.release(BudgetClass::Variables, SPARSE_STR_ENTRY);
                    }
                } else {
                    let (exists, variable_count) = if self.legacy_sparse_key {
                        (
                            self.sparse_strs.contains_legacy(array, pos, elem),
                            self.sparse_strs.legacy_len(array),
                        )
                    } else {
                        (
                            self.sparse_strs.contains_fixed(def, pos, elem),
                            self.sparse_strs.fixed_len(def as usize),
                        )
                    };
                    if !exists {
                        if variable_count >= SPARSE_LIMIT {
                            return Err(F::SparseFull("字符串"));
                        }
                        self.charge_core(BudgetClass::Variables, SPARSE_STR_ENTRY)?;
                    }
                    let sid = if exists {
                        self.intern_value(value)?
                    } else {
                        match self.intern_value(value) {
                            Ok(sid) => sid,
                            Err(error) => {
                                self.release(BudgetClass::Variables, SPARSE_STR_ENTRY);
                                return Err(error);
                            }
                        }
                    };
                    if self.legacy_sparse_key {
                        self.sparse_strs.insert_legacy(array, pos, elem, sid);
                    } else {
                        self.sparse_strs.insert_fixed(def, pos, elem, sid);
                    }
                }
                Ok(())
            }
            Err(e) => Err(e),
        }
    }

    // ---------------- 按 id 公共 API ----------------

    pub fn read_int_def(&self, id: u32, indices: &[i64]) -> Result<i64, StoreFault> {
        self.read_int_core(id, indices).map_err(|f| fault(self.def_name(id), f))
    }

    pub fn write_int_def(&mut self, id: u32, indices: &[i64], value: i64) -> Result<(), StoreFault> {
        self.write_int_core(id, indices, value).map_err(|f| fault(self.def_name(id), f))
    }

    pub fn read_str_def(&self, id: u32, indices: &[i64]) -> Result<&ErbStr, StoreFault> {
        self.read_str_core(id, indices).map_err(|f| fault(self.def_name(id), f))
    }

    pub fn write_str_def(&mut self, id: u32, indices: &[i64], value: &ErbStr) -> Result<(), StoreFault> {
        self.write_str_core(id, indices, value).map_err(|f| fault(self.def_name(id), f))
    }

    /// 整 def 稠密数组批量覆盖写（存档 apply 热路径）：语义等价于按行优先下标逐元素
    /// [`Self::write_int_def`]，但只做一次类型/可写/角色位/长度校验，随后整行 `memcpy`。
    /// `pos`：角色变量传角色位，全局变量传 `None`；`values.len()` 必须等于该 def 的行宽
    /// （扁平数组元素数，即各维乘积；标量/0 维为 1）。
    pub fn write_int_def_all(&mut self, id: u32, pos: Option<usize>, values: &[i64]) -> Result<(), StoreFault> {
        self.write_int_all_core(id, pos, values)
            .map_err(|f| fault(self.def_name(id), f))
    }

    /// 浮点 def 稠密数组批量覆盖写（按 IEEE-754 位模式原样写入，同 [`Self::write_real_def`]）。
    pub fn write_real_def_all(&mut self, id: u32, pos: Option<usize>, values: &[f64]) -> Result<(), StoreFault> {
        self.write_real_all_core(id, pos, values)
            .map_err(|f| fault(self.def_name(id), f))
    }

    /// 字符串 def 稠密数组批量覆盖写（逐值入池后整行写回，同 [`Self::write_str_def`]）。
    pub fn write_str_def_all(&mut self, id: u32, pos: Option<usize>, values: &[ErbStr]) -> Result<(), StoreFault> {
        self.write_str_all_core(id, pos, values)
            .map_err(|f| fault(self.def_name(id), f))
    }

    fn write_int_all_core(&mut self, id: u32, pos: Option<usize>, values: &[i64]) -> Result<(), F> {
        let (storage, idx, start) = {
            let def = self.defs.get(id as usize).ok_or(F::Internal("bad var id"))?;
            if def.typ != VarType::Int {
                return Err(F::NotIntWrite { actual: def.typ, user: def.is_user });
            }
            if !def.writable {
                return Err(F::NotWritable);
            }
            let is_chara = def.is_chara();
            let row_len = def.row_len as usize;
            if values.len() != row_len {
                return Err(F::Internal("bulk length mismatch"));
            }
            let start = if is_chara {
                let Some(p) = pos else {
                    return Err(F::Internal("missing character position"));
                };
                if p >= self.chara_active as usize {
                    return Err(F::CharaOor { arg_no: 1, val: p as i64 });
                }
                p.checked_mul(row_len).ok_or(F::Internal("int bank overflow"))?
            } else {
                if pos.is_some() {
                    return Err(F::Internal("position for non-chara var"));
                }
                0
            };
            (def.storage, def.index as usize, start)
        };
        let end = start.checked_add(values.len()).ok_or(F::Internal("int bank overflow"))?;
        let row = match storage {
            Storage::GInt1 => self.g_int1.get_mut(idx),
            Storage::GInt2 => self.g_int2.get_mut(idx),
            Storage::GInt3 => self.g_int3.get_mut(idx),
            Storage::CInt1 => self.chars.int1.get_mut(idx),
            Storage::CInt2 => self.chars.int2.get_mut(idx),
            Storage::CInt0 => self.chars.int0.get_mut(idx),
            _ => return Err(F::Internal("not an int array")),
        }
        .ok_or(F::Internal("int bank out of range"))?;
        let dest = row.get_mut(start..end).ok_or(F::Internal("int bank out of range"))?;
        dest.copy_from_slice(values);
        Ok(())
    }

    fn write_real_all_core(&mut self, id: u32, pos: Option<usize>, values: &[f64]) -> Result<(), F> {
        let (storage, idx, start) = {
            let def = self.defs.get(id as usize).ok_or(F::Internal("bad var id"))?;
            if def.typ != VarType::Float {
                return Err(F::NotFloat);
            }
            if !def.writable {
                return Err(F::NotWritable);
            }
            let is_chara = def.is_chara();
            let row_len = def.row_len as usize;
            if values.len() != row_len {
                return Err(F::Internal("bulk length mismatch"));
            }
            let start = if is_chara {
                let Some(p) = pos else {
                    return Err(F::Internal("missing character position"));
                };
                if p >= self.chara_active as usize {
                    return Err(F::CharaOor { arg_no: 1, val: p as i64 });
                }
                p.checked_mul(row_len).ok_or(F::Internal("float bank overflow"))?
            } else {
                if pos.is_some() {
                    return Err(F::Internal("position for non-chara var"));
                }
                0
            };
            (def.storage, def.index as usize, start)
        };
        let end = start.checked_add(values.len()).ok_or(F::Internal("float bank overflow"))?;
        let row = match storage {
            Storage::Float0 => self.g_float0.get_mut(idx),
            Storage::Float1 => self.g_float1.get_mut(idx),
            Storage::Float2 => self.g_float2.get_mut(idx),
            Storage::Float3 => self.g_float3.get_mut(idx),
            Storage::CFloat1 => self.chars.float1.get_mut(idx),
            Storage::CFloat2 => self.chars.float2.get_mut(idx),
            Storage::CFloat3 => self.chars.float3.get_mut(idx),
            _ => return Err(F::Internal("not a float array")),
        }
        .ok_or(F::Internal("float bank out of range"))?;
        let dest = row.get_mut(start..end).ok_or(F::Internal("float bank out of range"))?;
        dest.copy_from_slice(values);
        Ok(())
    }

    fn write_str_all_core(&mut self, id: u32, pos: Option<usize>, values: &[ErbStr]) -> Result<(), F> {
        let (storage, idx, start) = {
            let def = self.defs.get(id as usize).ok_or(F::Internal("bad var id"))?;
            if def.typ != VarType::Str {
                return Err(F::NotStrWrite { actual: def.typ, user: def.is_user });
            }
            if !def.writable {
                return Err(F::NotWritable);
            }
            let is_chara = def.is_chara();
            let row_len = def.row_len as usize;
            if values.len() != row_len {
                return Err(F::Internal("bulk length mismatch"));
            }
            let start = if is_chara {
                let Some(p) = pos else {
                    return Err(F::Internal("missing character position"));
                };
                if p >= self.chara_active as usize {
                    return Err(F::CharaOor { arg_no: 1, val: p as i64 });
                }
                p.checked_mul(row_len).ok_or(F::Internal("str bank overflow"))?
            } else {
                if pos.is_some() {
                    return Err(F::Internal("position for non-chara var"));
                }
                0
            };
            (def.storage, def.index as usize, start)
        };
        if !matches!(storage, Storage::GStr1 | Storage::CStr1 | Storage::GStr0 | Storage::CStr0) {
            return Err(F::Internal("not a writable str array"));
        }
        let mut sids = Vec::with_capacity(values.len());
        for value in values {
            sids.push(self.intern_value(value)?);
        }
        let end = start.checked_add(sids.len()).ok_or(F::Internal("str bank overflow"))?;
        let row = match storage {
            Storage::GStr1 => self.g_str1.get_mut(idx),
            Storage::CStr1 => self.chars.str1.get_mut(idx),
            Storage::GStr0 => self.g_str0.get_mut(idx),
            Storage::CStr0 => self.chars.str0.get_mut(idx),
            _ => return Err(F::Internal("not a writable str array")),
        }
        .ok_or(F::Internal("str bank out of range"))?;
        let dest = row.get_mut(start..end).ok_or(F::Internal("str bank out of range"))?;
        dest.copy_from_slice(&sids);
        Ok(())
    }

    // ---------------- FINDCHARA / FINDLASTCHARA 角色变量扫描 ----------------

    /// FINDCHARA/FINDLASTCHARA 整型角色变量扫描（C# `VariableEvaluator.cs:1469-1549`
    /// `FindCharaMethod.FindChara`；Kotlin `VarMethods.kt:750-782` `findCharaVar`）。
    ///
    /// `def_id` 为角色整型变量（`VarDef::is_chara`）；`elem` 是角色位之后的固定分量下标
    /// （源引用下标丢弃角色位，Kotlin `ref.indices.drop(1)`）。扫描槽 = `[i] + elem`，
    /// `i` 遍历 `[start, end)`；`last=true` 时反向 `end-1 ..= start`（FINDLASTCHARA）。
    /// 命中返回角色槽 `i`，无命中返回 `None`。区间合法性（start/end 边界）由 exec 按官方
    /// 文案校验；本方法只做槽位读取与相等比较，不写任何角色表状态（官方语义无 LAST_CHARA 写）。
    pub fn find_chara_int(
        &self,
        def_id: u32,
        elem: &[i64],
        target: i64,
        start: i64,
        end: i64,
        last: bool,
    ) -> Result<Option<i64>, StoreFault> {
        self.find_chara(elem, &target, start, end, last, |s, slot| {
            s.read_int_def(def_id, slot)
        })
    }

    /// FINDCHARA/FINDLASTCHARA 字符串角色变量扫描（同 [`VariableStore::find_chara_int`]，
    /// 目标为字符串相等比较；C# `VariableEvaluator.cs:1497-1503` 字符串分支）。
    pub fn find_chara_str(
        &self,
        def_id: u32,
        elem: &[i64],
        target: &ErbStr,
        start: i64,
        end: i64,
        last: bool,
    ) -> Result<Option<i64>, StoreFault> {
        self.find_chara(elem, target, start, end, last, |s, slot| {
            s.read_str_def(def_id, slot).map(|s| s.clone())
        })
    }

    /// FINDCHARA 整型/字符串共用扫描骨架：复用单个 slot 缓冲，支持反向查找。
    fn find_chara<T: PartialEq>(
        &self,
        elem: &[i64],
        target: &T,
        start: i64,
        end: i64,
        last: bool,
        mut read: impl FnMut(&Self, &[i64]) -> Result<T, StoreFault>,
    ) -> Result<Option<i64>, StoreFault> {
        let mut slot: Vec<i64> = Vec::with_capacity(1 + elem.len());
        let mut probe = |i: i64, slot: &mut Vec<i64>| -> Result<bool, StoreFault> {
            slot.clear();
            slot.push(i);
            slot.extend_from_slice(elem);
            Ok(read(self, slot)? == *target)
        };
        if last {
            for i in (start..end).rev() {
                if probe(i, &mut slot)? {
                    return Ok(Some(i));
                }
            }
        } else {
            for i in start..end {
                if probe(i, &mut slot)? {
                    return Ok(Some(i));
                }
            }
        }
        Ok(None)
    }

    /// 浮点读（按 id）：4.981 `#DIMF` 一维数组（`VariableData` 的 `dataFloatArray` /
    /// `StaticFloat1DVariableToken.GetFloatValue`，`VariableToken.cs:2672-2760`）。
    pub fn read_real_def(&self, id: u32, indices: &[i64]) -> Result<ErbReal, StoreFault> {
        self.read_real_core(id, indices)
            .map(|v| ErbReal::from_bits(v.to_bits()))
            .map_err(|f| fault(self.def_name(id), f))
    }

    /// 浮点写（按 id）：按 IEEE-754 位模式原样写入（不做整数截断/转换）。
    pub fn write_real_def(&mut self, id: u32, indices: &[i64], value: ErbReal) -> Result<(), StoreFault> {
        self.write_real_core(id, indices, value.0)
            .map_err(|f| fault(self.def_name(id), f))
    }

    /// 整 def 整型元素批量只读切片（存档捕获批量读取用）。返回值与逐元素
    /// [`Self::read_int_def`] 完全相同；非整型 / 非稠密整型列回退 `Internal`。
    pub fn int_def_slice(&self, id: u32, pos: Option<usize>) -> Result<&[i64], StoreFault> {
        let def = self.defs.get(id as usize).ok_or(internal("bad var id"))?;
        if def.typ != VarType::Int {
            return Err(StoreFault::NotInt {
                name: def.name.clone(),
                actual: def.typ,
                user: def.is_user,
            });
        }
        let row = match def.storage {
            Storage::GInt1 => self.g_int1.get(def.index as usize),
            Storage::GInt2 => self.g_int2.get(def.index as usize),
            Storage::GInt3 => self.g_int3.get(def.index as usize),
            Storage::CInt1 => self.chars.int1.get(def.index as usize),
            Storage::CInt2 => self.chars.int2.get(def.index as usize),
            Storage::CInt0 => self.chars.int0.get(def.index as usize),
            _ => return Err(internal("not a dense int array")),
        }
        .ok_or(internal("int bank out of range"))?;
        let row_len = def.row_len as usize;
        let start = pos.map(|p| p.saturating_mul(row_len)).unwrap_or(0);
        let end = start
            .checked_add(row_len)
            .ok_or(internal("int bank overflow"))?;
        row.get(start..end)
            .ok_or(internal("int bank out of range"))
    }

    /// 整 def 浮点元素批量只读切片（存档捕获批量读取用）。位模式与逐元素
    /// [`Self::read_real_def`] 相同；非稠密浮点列回退 `Internal`。
    pub fn real_def_slice(&self, id: u32, pos: Option<usize>) -> Result<&[f64], StoreFault> {
        let def = self.defs.get(id as usize).ok_or(internal("bad var id"))?;
        if def.typ != VarType::Float {
            return Err(StoreFault::NotFloat { name: def.name.clone() });
        }
        let row = match def.storage {
            Storage::Float0 => self.g_float0.get(def.index as usize),
            Storage::Float1 => self.g_float1.get(def.index as usize),
            Storage::Float2 => self.g_float2.get(def.index as usize),
            Storage::Float3 => self.g_float3.get(def.index as usize),
            Storage::CFloat1 => self.chars.float1.get(def.index as usize),
            Storage::CFloat2 => self.chars.float2.get(def.index as usize),
            Storage::CFloat3 => self.chars.float3.get(def.index as usize),
            _ => return Err(internal("not a dense float array")),
        }
        .ok_or(internal("float bank out of range"))?;
        let row_len = def.row_len as usize;
        let start = pos.map(|p| p.saturating_mul(row_len)).unwrap_or(0);
        let end = start
            .checked_add(row_len)
            .ok_or(internal("float bank overflow"))?;
        row.get(start..end)
            .ok_or(internal("float bank out of range"))
    }


    /// 声明期浮点初值（`UserDefinedVariable.cs:317-338` 的 default 广播）。须在写入前调用；
    /// 已分配的静态/角色列由全列填充，局部/动态列在首次分配时按此值广播。
    pub fn set_float_default(&mut self, id: u32, value: f64) -> Result<(), StoreFault> {
        let def = self.defs.get(id as usize).ok_or_else(|| internal(format!("bad var id {id}")))?;
        if def.typ != VarType::Float {
            return Err(StoreFault::NotFloat { name: def.name.clone() });
        }
        // `LOCALF`/`ARGF` 是内建局部数组而非 `#DIMF` 用户变量，没有声明初值：未分配读
        // 0.0（`VariableStore.kt:906`）、首次写分配零填充（`:931`）。本 API 对它们是 no-op。
        let storage = def.storage;
        let idx = def.index as usize;
        if storage == Storage::LocalFloat {
            return Ok(());
        }
        if let Some(slot) = self.float_defaults.get_mut(id as usize) {
            *slot = value;
        }
        match storage {
            Storage::Float0 | Storage::Float1 | Storage::Float2 | Storage::Float3 => {
                let bank = match storage {
                    Storage::Float0 => self.g_float0.get_mut(idx),
                    Storage::Float1 => self.g_float1.get_mut(idx),
                    Storage::Float2 => self.g_float2.get_mut(idx),
                    _ => self.g_float3.get_mut(idx),
                };
                if let Some(col) = bank {
                    col.fill(value);
                }
            }
            Storage::CFloat1 | Storage::CFloat2 | Storage::CFloat3 => {
                let bank = match storage {
                    Storage::CFloat1 => self.chars.float1.get_mut(idx),
                    Storage::CFloat2 => self.chars.float2.get_mut(idx),
                    _ => self.chars.float3.get_mut(idx),
                };
                if let Some(col) = bank {
                    col.fill(value);
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// 函数帧压栈（`enterFunction` 的 store 子集）。
    ///
    /// 除压入函数键（局部浮点 `LOCALF`/`ARGF` 的实例归属）外，还对本函数的私有动态浮点
    /// 变量逐个 `scopeIn()`——Kotlin `enterFunction` 对 `privateVars[key]` 全量 `scopeIn()`
    /// （`VariableStore.kt:3339-3344`），所以动态变量的分配随进帧自动发生，不靠调用方记得做。
    /// `scopeIn` 失败（预算不足）时回滚已压栈的作用域并弹帧（同 Kotlin `:3345-3356`）。
    pub fn enter_function(&mut self, func_key: &str) -> Result<(), StoreFault> {
        let key = func_key.to_ascii_uppercase();
        self.func_stack.push(key.clone());
        let ids: Vec<u32> = self
            .dynamic_float_by_func
            .get(&key)
            .cloned()
            .unwrap_or_default();
        let mut entered: Vec<u32> = Vec::new();
        for id in ids {
            match self.float_scope_in(id) {
                Ok(()) => entered.push(id),
                Err(e) => {
                    for id in entered.into_iter().rev() {
                        let _ = self.float_scope_out(id);
                    }
                    self.func_stack.pop();
                    return Err(e);
                }
            }
        }
        Ok(())
    }

    /// 函数帧出栈：对本函数私有动态浮点变量逐个 `scopeOut()`。Kotlin `leaveFunction`
    /// （`VariableStore.kt:3312-3316`）对帧私有表 `values.forEach { it.scopeOut() }`
    /// （`scopeOut` 定义 `VariableStore.kt:516`）；Rust 无逐帧 privMap，改为遍历全部
    /// `DynamicFloat` 定义按 `private_of == 本函数` 过滤，故函数体内才声明的私有动态浮点
    /// 也在 `defs` 内被覆盖。无帧时 no-op（配对由调用方保证；Kotlin 不配对抛 CodeEE）。
    pub fn leave_function(&mut self) {
        let Some(key) = self.func_stack.pop() else { return };
        let ids = self
            .dynamic_float_by_func
            .get(&key)
            .cloned()
            .unwrap_or_default();
        for id in ids {
            let _ = self.float_scope_out(id);
        }
    }

    /// `ARGF`/`#LOCALFSIZE` 的尺寸覆盖；尺寸变更使旧数组失效并在下次写时按新尺寸分配。
    pub fn set_local_float_size(&mut self, func_key: &str, name: &str, size: usize) -> Result<(), StoreFault> {
        let Some(id) = self.def_id(name) else {
            return Err(StoreFault::Undefined { name: name.to_string() });
        };
        let def = self.defs.get(id as usize).ok_or_else(|| internal(format!("bad var id {id}")))?;
        if def.storage != Storage::LocalFloat {
            return Err(StoreFault::NotFloat { name: def.name.clone() });
        }
        // 定义查找不区分大小写；尺寸覆盖键必须用定义里的规范名，才能命中 local_key。
        let key = (func_key.to_ascii_uppercase(), def.name.clone());
        if let Some(old) = self.local_floats.remove(&key) {
            self.release(BudgetClass::Variables, (old.len() * 8) as u64);
        }
        self.local_float_sizes.insert(key, size);
        Ok(())
    }

    /// 局部浮点数组清零并释放（`ClearLocalValue` 的浮点子集）；尺寸与函数键保留。
    pub fn clear_local_float_values(&mut self) {
        let bytes: u64 = self.local_floats.values().map(|v| (v.len() * 8) as u64).sum();
        self.local_floats.clear();
        self.release(BudgetClass::Variables, bytes);
    }

    /// 进入动态浮点作用域：保存当前列并压入按 default 新分配的列（`DynamicFloatUserVar.scopeIn`）。
    pub fn float_scope_in(&mut self, id: u32) -> Result<(), StoreFault> {
        let def = self.defs.get(id as usize).ok_or_else(|| internal(format!("bad var id {id}")))?;
        if def.storage != Storage::DynamicFloat {
            return Err(StoreFault::NotFloat { name: def.name.clone() });
        }
        let size = def.row_len as usize;
        self.charge(BudgetClass::Variables, (size * 8) as u64)?;
        if let Some(old) = self.dynamic_float_data.remove(&id) {
            self.dynamic_float_stack.entry(id).or_default().push(old);
        }
        self.dynamic_float_data.insert(id, vec![self.float_default(id); size]);
        Ok(())
    }

    /// 退出动态浮点作用域（`DynamicFloatUserVar.scopeOut`）；栈空时当前作用域失效。
    pub fn float_scope_out(&mut self, id: u32) -> Result<(), StoreFault> {
        let def = self.defs.get(id as usize).ok_or_else(|| internal(format!("bad var id {id}")))?;
        if def.storage != Storage::DynamicFloat {
            return Err(StoreFault::NotFloat { name: def.name.clone() });
        }
        if let Some(cur) = self.dynamic_float_data.remove(&id) {
            self.release(BudgetClass::Variables, (cur.len() * 8) as u64);
        }
        if let Some(prev) = self.dynamic_float_stack.get_mut(&id).and_then(|s| s.pop()) {
            self.dynamic_float_data.insert(id, prev);
        }
        Ok(())
    }

    /// 浮点 `+=`（Kotlin `plusFloatEntry`，`VariableStore.kt:939-944`：读 → IEEE 加 → 写，
    /// 返回新值；非原子，不做 fast-math）。
    pub fn add_assign_real_def(&mut self, id: u32, indices: &[i64], delta: ErbReal) -> Result<ErbReal, StoreFault> {
        let cur = self.read_real_def(id, indices)?;
        let next = ErbReal::from_bits((cur.0 + delta.0).to_bits());
        self.write_real_def(id, indices, next)?;
        Ok(next)
    }

    pub fn add_assign_real(&mut self, name: &str, indices: &[i64], delta: ErbReal) -> Result<ErbReal, StoreFault> {
        let id = self.name_resolve(name)?;
        self.add_assign_real_def(id, indices, delta)
    }

    pub fn read_int_rt_def(&self, id: u32, indices: &[i64]) -> Result<i64, StoreFault> {
        self.read_int_rt_inner(id, indices).map_err(|f| fault(self.def_name(id), f))
    }

    pub fn write_int_rt_def(&mut self, id: u32, indices: &[i64], value: i64) -> Result<(), StoreFault> {
        self.write_int_rt_inner(id, indices, value).map_err(|f| fault(self.def_name(id), f))
    }

    pub fn read_str_rt_def(&self, id: u32, indices: &[i64]) -> Result<&ErbStr, StoreFault> {
        self.read_str_rt_inner(id, indices).map_err(|f| fault(self.def_name(id), f))
    }

    pub fn write_str_rt_def(&mut self, id: u32, indices: &[i64], value: &ErbStr) -> Result<(), StoreFault> {
        self.write_str_rt_inner(id, indices, value).map_err(|f| fault(self.def_name(id), f))
    }

    /// `+=`（运行期口径）：饱和加，i64::MAX/MIN 不溢出回绕（SafeArithmetic）。
    pub fn add_assign_int_rt_def(&mut self, id: u32, indices: &[i64], delta: i64) -> Result<i64, StoreFault> {
        let cur = self.read_int_rt_def(id, indices)?;
        let nv = cur.saturating_add(delta);
        self.write_int_rt_def(id, indices, nv)?;
        Ok(nv)
    }

    // ---------------- 按名公共 API（resolve → id API；未定义沿用输入名） ----------------

    fn name_resolve(&self, name: &str) -> Result<u32, StoreFault> {
        self.resolve(name)
    }

    pub fn read_int(&self, name: &str, indices: &[i64]) -> Result<i64, StoreFault> {
        let id = self.name_resolve(name)?;
        self.read_int_def(id, indices)
    }

    pub fn write_int(&mut self, name: &str, indices: &[i64], value: i64) -> Result<(), StoreFault> {
        let id = self.name_resolve(name)?;
        self.write_int_def(id, indices, value)
    }

    pub fn read_str(&self, name: &str, indices: &[i64]) -> Result<&ErbStr, StoreFault> {
        let id = self.name_resolve(name)?;
        self.read_str_def(id, indices)
    }

    pub fn write_str(&mut self, name: &str, indices: &[i64], value: &ErbStr) -> Result<(), StoreFault> {
        let id = self.name_resolve(name)?;
        self.write_str_def(id, indices, value)
    }

    /// 浮点读（按名）：未定义带输入名报 `未定义的变量 {name}`；非浮点报 `变量 {name} 不是浮点变量`。
    pub fn read_real(&self, name: &str, indices: &[i64]) -> Result<ErbReal, StoreFault> {
        let id = self.name_resolve(name)?;
        self.read_real_def(id, indices)
    }

    /// 浮点写（按名）：`WF` 语义 = `writeFloat(name, indices, value)`（`VarVectorsCapture.kt:325-393`）。
    pub fn write_real(&mut self, name: &str, indices: &[i64], value: ErbReal) -> Result<(), StoreFault> {
        let id = self.name_resolve(name)?;
        self.write_real_def(id, indices, value)
    }

    pub fn read_int_rt(&self, name: &str, indices: &[i64]) -> Result<i64, StoreFault> {
        let id = self.name_resolve(name)?;
        self.read_int_rt_def(id, indices)
    }

    pub fn write_int_rt(&mut self, name: &str, indices: &[i64], value: i64) -> Result<(), StoreFault> {
        let id = self.name_resolve(name)?;
        self.write_int_rt_def(id, indices, value)
    }

    pub fn read_str_rt(&self, name: &str, indices: &[i64]) -> Result<&ErbStr, StoreFault> {
        let id = self.name_resolve(name)?;
        self.read_str_rt_def(id, indices)
    }

    pub fn write_str_rt(&mut self, name: &str, indices: &[i64], value: &ErbStr) -> Result<(), StoreFault> {
        let id = self.name_resolve(name)?;
        self.write_str_rt_def(id, indices, value)
    }

    pub fn add_assign_int_rt(&mut self, name: &str, indices: &[i64], delta: i64) -> Result<i64, StoreFault> {
        let id = self.name_resolve(name)?;
        self.add_assign_int_rt_def(id, indices, delta)
    }

    // ---------------- 稀疏层观测 ----------------

    pub fn sparse_int_len(&self) -> usize {
        self.sparse_ints.len()
    }

    pub fn sparse_str_len(&self) -> usize {
        self.sparse_strs.len()
    }

    pub fn legacy_sparse_key(&self) -> bool {
        self.legacy_sparse_key
    }

    /// true = legacy（family=0，复刻 Kotlin 碰撞缺陷）；false = 固定族标签（修正口径）。
    pub fn set_legacy_sparse_key(&mut self, legacy: bool) {
        self.legacy_sparse_key = legacy;
    }

    // ---------------- 蓝图 §2.2.3 位置描述符 API ----------------

    /// 计算定义 `id` 在存储族内的线性偏移（`base` = 角色行起点 × 行宽）。
    pub fn linearize(&self, id: u32, indices: &[i64]) -> Result<VarLoc, StoreFault> {
        let def = self.defs.get(id as usize).ok_or(internal("bad var id"))?;
        let slot = self.check_flat_inner(&def, indices).map_err(|f| fault(&def.name, f))?;
        let base = Self::cell(def.storage, slot, def.row_len as usize);
        Ok(VarLoc {
            def: id,
            base: base as u32,
            dims: def.dims,
            rank: def.rank,
        })
    }

    fn lin_len(def: &VarDef) -> u64 {
        def.elem_count()
    }

    /// lin 是相对于该定义行内的线性偏移（叠加 loc.base 后落到 bank）。
    pub fn loc_read_int(&self, loc: VarLoc, lin: u64) -> Result<i64, StoreFault> {
        let def = self.defs.get(loc.def as usize).ok_or(internal("bad var id"))?;
        if def.typ != VarType::Int {
            return Err(StoreFault::NotInt { name: def.name.clone(), actual: def.typ, user: def.is_user });
        }
        if lin >= Self::lin_len(def) {
            return Err(StoreFault::Oor { name: def.name.clone(), arg_no: 1, val: lin as i64 });
        }
        let idx = loc.base as u64 + lin;
        let (storage, col) = (def.storage, def.index as usize);
        let v = match storage {
            Storage::GInt1 => self.g_int1.get(col).and_then(|v| v.get(idx as usize)),
            Storage::GInt2 => self.g_int2.get(col).and_then(|v| v.get(idx as usize)),
            Storage::GInt3 => self.g_int3.get(col).and_then(|v| v.get(idx as usize)),
            Storage::CInt1 => self.chars.int1.get(col).and_then(|v| v.get(idx as usize)),
            Storage::CInt2 => self.chars.int2.get(col).and_then(|v| v.get(idx as usize)),
            Storage::CInt0 => self.chars.int0.get(col).and_then(|v| v.get(idx as usize)),
            _ => None,
        };
        v.copied().ok_or(StoreFault::BadRef)
    }

    pub fn loc_write_int(&mut self, loc: VarLoc, lin: u64, value: i64) -> Result<(), StoreFault> {
        let (name, typ, writable, storage, col, len, is_user) = {
            let def = self.defs.get(loc.def as usize).ok_or(internal("bad var id"))?;
            (def.name.clone(), def.typ, def.writable, def.storage, def.index as usize, Self::lin_len(def), def.is_user)
        };
        if typ != VarType::Int {
            return Err(StoreFault::NotIntWrite { name, actual: typ, user: is_user });
        }
        if !writable {
            return Err(StoreFault::NotWritable { name });
        }
        if lin >= len {
            return Err(StoreFault::Oor { name, arg_no: 1, val: lin as i64 });
        }
        let idx = (loc.base as u64 + lin) as usize;
        let slot = match storage {
            Storage::GInt1 => self.g_int1.get_mut(col).and_then(|v| v.get_mut(idx)),
            Storage::GInt2 => self.g_int2.get_mut(col).and_then(|v| v.get_mut(idx)),
            Storage::GInt3 => self.g_int3.get_mut(col).and_then(|v| v.get_mut(idx)),
            Storage::CInt1 => self.chars.int1.get_mut(col).and_then(|v| v.get_mut(idx)),
            Storage::CInt2 => self.chars.int2.get_mut(col).and_then(|v| v.get_mut(idx)),
            Storage::CInt0 => self.chars.int0.get_mut(col).and_then(|v| v.get_mut(idx)),
            _ => None,
        };
        *slot.ok_or(StoreFault::BadRef)? = value;
        Ok(())
    }

    pub fn loc_read_str(&self, loc: VarLoc, lin: u64) -> Result<&ErbStr, StoreFault> {
        let def = self.defs.get(loc.def as usize).ok_or(internal("bad var id"))?;
        if def.typ != VarType::Str {
            return Err(StoreFault::NotStr { name: def.name.clone(), actual: def.typ, user: def.is_user });
        }
        if lin >= Self::lin_len(def) {
            return Err(StoreFault::Oor { name: def.name.clone(), arg_no: 1, val: lin as i64 });
        }
        let idx = (loc.base as u64 + lin) as usize;
        let (storage, col) = (def.storage, def.index as usize);
        let sid = match storage {
            Storage::GStr1 => self.g_str1.get(col).and_then(|v| v.get(idx)),
            Storage::CStr1 => self.chars.str1.get(col).and_then(|v| v.get(idx)),
            Storage::GStr0 => self.g_str0.get(col).and_then(|v| v.get(idx)),
            Storage::CStr0 => self.chars.str0.get(col).and_then(|v| v.get(idx)),
            Storage::Csv => self.csv.get(col).and_then(|v| v.get(idx)),
            _ => None,
        };
        let sid = *sid.ok_or(StoreFault::BadRef)?;
        self.pool.lookup(sid).map_err(|_| internal("string pool index out of range"))
    }

    /// 位置描述符写字符串（`loc` 指向的列 + 行内偏移 `lin`）。
    /// 只写可写字符串族（`GStr0/GStr1/CStr0/CStr1`）；`Csv`/`GStr...` 只读语义与按 id 写一致。
    /// 借用池：先校验目标元素存在再 intern，避免无效写白记字符串预算。
    pub fn loc_write_str(&mut self, loc: VarLoc, lin: u64, value: &ErbStr) -> Result<(), StoreFault> {
        let res = (|| -> Result<(), F> {
            let def = self.defs.get(loc.def as usize).ok_or(F::Internal("bad var id"))?;
            if def.typ != VarType::Str {
                return Err(F::NotStrWrite { actual: def.typ, user: def.is_user });
            }
            if !def.writable {
                return Err(F::NotWritable);
            }
            if lin >= def.elem_count() {
                return Err(F::Oor { arg_no: 1, val: lin as i64 });
            }
            let (storage, col) = (def.storage, def.index as usize);
            if !matches!(storage, Storage::GStr0 | Storage::GStr1 | Storage::CStr0 | Storage::CStr1) {
                return Err(F::Internal("not a writable str array"));
            }
            let idx = (loc.base as u64 + lin) as usize;
            let present = match storage {
                Storage::GStr1 => self.g_str1.get(col).and_then(|v| v.get(idx)).is_some(),
                Storage::GStr0 => self.g_str0.get(col).and_then(|v| v.get(idx)).is_some(),
                Storage::CStr1 => self.chars.str1.get(col).and_then(|v| v.get(idx)).is_some(),
                Storage::CStr0 => self.chars.str0.get(col).and_then(|v| v.get(idx)).is_some(),
                _ => false,
            };
            if !present {
                return Err(F::Internal("str bank out of range"));
            }
            let sid = self.intern_value(value)?;
            match storage {
                Storage::GStr1 => self.g_str1[col][idx] = sid,
                Storage::GStr0 => self.g_str0[col][idx] = sid,
                Storage::CStr1 => self.chars.str1[col][idx] = sid,
                Storage::CStr0 => self.chars.str0[col][idx] = sid,
                _ => return Err(F::Internal("not a writable str array")),
            }
            Ok(())
        })();
        res.map_err(|f| fault(self.def_name(loc.def), f))
    }

    /// REF 槽读：槽位位于 `loc.base + lin`（refs bank）。越界/非 REF 返回 None。
    pub fn loc_read_ref(&self, loc: VarLoc, lin: u64) -> RefVal {
        self.ref_bank_index(loc.def, loc.base, lin)
            .and_then(|idx| self.refs.get(idx).copied())
            .unwrap_or(RefVal::None)
    }

    fn ref_bank_index(&self, def_id: u32, base: u32, lin: u64) -> Option<usize> {
        let def = self.defs.get(def_id as usize)?;
        if def.storage != Storage::Ref {
            return None;
        }
        let relative = u64::from(base).checked_add(lin)?;
        if relative >= def.row_len {
            return None;
        }
        let bank_base = u64::from(*self.ref_bases.get(&def_id)?);
        usize::try_from(bank_base.checked_add(relative)?).ok()
    }

    /// 把 REF 槽绑定到目标数组位置：只存描述符，目标写时由目标 loc 自身下标解析。
    /// 绑定 `REF`（标量）时 lin 恒 0；`REFARRAY`（数组别名）时 lin 同样恒 0，读写走 loc_read_*。
    pub fn loc_bind_ref(&mut self, ref_loc: VarLoc, target: VarLoc) -> Result<(), StoreFault> {
        let Some(ref_idx) = self.ref_bank_index(ref_loc.def, ref_loc.base, 0) else {
            return Err(StoreFault::BadRef);
        };
        let tdef = self.defs.get(target.def as usize).ok_or(StoreFault::BadRef)?;
        if matches!(tdef.storage, Storage::Forbid | Storage::Ref) {
            return Err(StoreFault::BadRef);
        }
        // 目标 base 必须落在该列 bank 的合法范围（行起点 + 行宽）。
        let bank_len = self.ref_bank_len(tdef.storage, tdef.index);
        let need = target.base as u64 + tdef.row_len;
        match bank_len {
            Some(n) if need <= n as u64 => {}
            _ => return Err(StoreFault::BadRef),
        }
        *self.refs.get_mut(ref_idx).ok_or(StoreFault::BadRef)? = RefVal::Target(target);
        Ok(())
    }

    /// 可作 REF 目标的存储族的列长（与 `loc_bind_ref`/`loc_resolve_ref` 共用同一闸）。
    fn ref_bank_len(&self, storage: Storage, index: u16) -> Option<usize> {
        let idx = index as usize;
        match storage {
            Storage::GInt1 => self.g_int1.get(idx).map(|v| v.len()),
            Storage::GInt2 => self.g_int2.get(idx).map(|v| v.len()),
            Storage::GInt3 => self.g_int3.get(idx).map(|v| v.len()),
            Storage::GStr1 => self.g_str1.get(idx).map(|v| v.len()),
            Storage::GStr0 => self.g_str0.get(idx).map(|v| v.len()),
            Storage::CInt1 => self.chars.int1.get(idx).map(|v| v.len()),
            Storage::CInt2 => self.chars.int2.get(idx).map(|v| v.len()),
            Storage::CInt0 => self.chars.int0.get(idx).map(|v| v.len()),
            Storage::CStr1 => self.chars.str1.get(idx).map(|v| v.len()),
            Storage::CStr0 => self.chars.str0.get(idx).map(|v| v.len()),
            Storage::Csv => self.csv.get(idx).map(|v| v.len()),
            Storage::Float1 => self.g_float1.get(idx).map(|v| v.len()),
            _ => None,
        }
    }

    /// REF 槽解析为目标 loc：未绑定抛 `EmptyRef`（Kotlin
    /// `VariableStore.kt:1620-1624` / `:4136-4137` → `VarErrorText.kt:61-63` `emptyRefVar`，
    /// 官方 `ReferenceToken.cs:32-43`；zhs 文案 = tables `error_texts.rs` `EmptyRefVar`）。
    /// 槽越界 / 非 REF 定义 / 目标不合法归 `BadRef`（内部不变量破坏）。
    pub fn loc_resolve_ref(&self, loc: VarLoc, lin: u64) -> Result<VarLoc, StoreFault> {
        let idx = self.ref_bank_index(loc.def, loc.base, lin).ok_or(StoreFault::BadRef)?;
        let def = self.defs.get(loc.def as usize).ok_or(StoreFault::BadRef)?;
        let slot = self.refs.get(idx).copied().ok_or(StoreFault::BadRef)?;
        match slot {
            RefVal::None => Err(StoreFault::EmptyRef { name: def.name.clone() }),
            RefVal::Target(t) => {
                let tdef = self.defs.get(t.def as usize).ok_or(StoreFault::BadRef)?;
                if matches!(tdef.storage, Storage::Forbid | Storage::Ref) {
                    return Err(StoreFault::BadRef);
                }
                let n = self
                    .ref_bank_len(tdef.storage, tdef.index)
                    .ok_or(StoreFault::BadRef)?;
                if t.base as u64 + tdef.row_len > n as u64 {
                    return Err(StoreFault::BadRef);
                }
                Ok(t)
            }
        }
    }

    // ---------------- 重置 ----------------

    /// 清空 store 侧游戏作用域 int/str/float 列与稀疏覆盖（Kotlin `resetValues`
    /// `VariableStore.kt:4251-4291` 的系统数组面：gInt1/2/3、gStr1/0、floatScalars、稀疏层）。
    ///
    /// 与 Kotlin 的列级差异（Rust 建模取舍，非未决 TODO）：Kotlin `resetValues` 显式跳过
    /// 持久 `GLOBAL_VAR`/`GLOBALS_VAR` 两列（`VariableStore.kt:4256-4260`、`:4273-4274`，
    /// 对应 `VariableData.cs:3398-3399/3417-3418`），那两列由独立的 `resetGlobalValues`
    /// （`VariableStore.kt:4357-4367`，RESETGLOBAL）处理。Rust 把跨存档持久的 GLOBAL/GLOBALS
    /// 帧放在 exec 侧 `KernelExec.globals_int/str`（`data.rs::exec_reset_data` 清零后回填
    /// `global_*_init`，`data.rs:141-156`；跨存档持久由 rusera-vm-session 保存桥负责），
    /// exec 读路径 `RefTarget::GlobalInt/Str` 也直读这两帧（`expr.rs:1496,1543`），故 store
    /// 的 `g_*` 银行按游戏作用域整列清零（由 `reset_data_clears_game_state_compacts_pool_but_keeps_csv`
    /// 测试锁定）。gotoTitle 的 store 总复位走 [`VariableStore::reset_data`]，session 侧经
    /// 会话层 `ComposedStoreReset` 调用。
    pub fn reset_values(&mut self) {
        for col in self.g_int1.iter_mut().chain(self.g_int2.iter_mut()).chain(self.g_int3.iter_mut()) {
            col.iter_mut().for_each(|v| *v = 0);
        }
        for col in self.chars.int1.iter_mut().chain(self.chars.int2.iter_mut()) {
            col.iter_mut().for_each(|v| *v = 0);
        }
        for col in self.chars.int0.iter_mut() {
            col.iter_mut().for_each(|v| *v = 0);
        }
        for col in self.g_str1.iter_mut().chain(self.chars.str1.iter_mut()) {
            col.iter_mut().for_each(|v| *v = 0);
        }
        for col in self.g_str0.iter_mut().chain(self.chars.str0.iter_mut()) {
            col.iter_mut().for_each(|v| *v = 0);
        }
        // `resetValues()` 只清标量浮点（`VariableData.cs:668-669`）；用户静态/局部浮点
        // 归 `resetLocalValues()`（`VariableData.cs` 的 user-vars 清零路径）。
        for col in self.g_float0.iter_mut() {
            col.iter_mut().for_each(|v| *v = 0.0);
        }
        let ints = self.sparse_ints.len() as u64;
        let strs = self.sparse_strs.len() as u64;
        self.sparse_ints.clear();
        self.sparse_strs.clear();
        self.release(BudgetClass::Variables, ints * SPARSE_INT_ENTRY + strs * SPARSE_STR_ENTRY);
    }

    /// `resetLocalValues` 的浮点子集：清局部浮点数组，并把静态用户/角色浮点复位到声明初值。
    /// 标量（`L_FLOAT`/`G_FLOAT0`）与动态作用域数组不由本方法处理。
    pub fn reset_local_values(&mut self) {
        // 浮点局部与 LOCAL/ARG 同族：RESETDATA 清零已分配数组但保留尺寸与已计
        // 预算（Kotlin `resetLocalValues` 对 `floatLocalsByFunc` 逐数组 fill(0.0)，
        // 不丢实例）；只有 `clearLocalValues` 才释放（对应 `clear_local_float_values`）。
        for bank in self.local_floats.values_mut() {
            bank.fill(0.0);
        }
        // `resetLocalValues` 复位函数局部 + 非 GLOBAL、非 CONST 的静态用户变量
        // （Kotlin `VariableStore.kt:4428-4456`：`v.spec.isStatic && !isConst &&
        // !isGlobal && !def.isCharacterData`；私有静态表同闸）。CHARADATA 列不由
        // 本方法复位，故这里不碰 CFloat1/2/3；动态作用域列也不动。
        for id in 0..self.defs.len() {
            let def = &self.defs[id];
            if !def.writable || def.is_global {
                continue;
            }
            let d = self.float_defaults.get(id).copied().unwrap_or(0.0);
            let idx = def.index as usize;
            match def.storage {
                Storage::Float1 => {
                    if let Some(col) = self.g_float1.get_mut(idx) {
                        col.fill(d);
                    }
                }
                Storage::Float2 => {
                    if let Some(col) = self.g_float2.get_mut(idx) {
                        col.fill(d);
                    }
                }
                Storage::Float3 => {
                    if let Some(col) = self.g_float3.get_mut(idx) {
                        col.fill(d);
                    }
                }
                _ => {}
            }
        }
    }

    /// 全局用户浮点复位（`resetGlobalValues` 的浮点子集；Kotlin
    /// `VariableStore.kt:4398-4410` 遍历 `globalUserVars` 调 `setDefault`）。
    /// 只动 `is_global` 的 1D/2D/3D 用户列，不动 CHARADATA、局部列与动态列。
    pub fn reset_global_float_values(&mut self) {
        for id in 0..self.defs.len() {
            let def = &self.defs[id];
            if !def.is_global || def.is_chara() {
                continue;
            }
            let d = self.float_defaults.get(id).copied().unwrap_or(0.0);
            let idx = def.index as usize;
            match def.storage {
                Storage::Float1 => {
                    if let Some(col) = self.g_float1.get_mut(idx) {
                        col.fill(d);
                    }
                }
                Storage::Float2 => {
                    if let Some(col) = self.g_float2.get_mut(idx) {
                        col.fill(d);
                    }
                }
                Storage::Float3 => {
                    if let Some(col) = self.g_float3.get_mut(idx) {
                        col.fill(d);
                    }
                }
                _ => {}
            }
        }
    }

    /// 复位链的串表压实（Kotlin `VariableStore.compactStringPool`，
    /// `VariableStore.kt:4477-4513`；C# 侧对应角色 Dispose + 串列清空后引用归还 GC，
    /// `VariableEvaluator.cs:1275-1285`）。
    ///
    /// 收集复位后仍可达的池下标（全部 store 侧持有面）→ `StringTable::compact` →
    /// **就地**改写每个载体槽。Rust 槽是 `u32`（无 Kotlin 的 -1 哨兵），死亡/越界 id
    /// 统一映到 0（池空串），保证不悬空、不静默读错别名。
    ///
    /// 载体清单（store 层；exec 帧局部串在 `KernelExec` 帧内，由 RESETDATA/帧释放处理，
    /// 不在本 store）：
    /// - `g_str1` / `g_str0` 系统串列（含 GLOBALS/STR/RESULTS）；
    /// - `chars.str1` / `chars.str0` 角色串列（复位后 `clear_characters` 已清零，仍扫描兜底）；
    /// - `sparse_strs` 稀疏串覆盖层；
    /// - `csv` CSV 名字表值银行（`set_csv_name` 经本池 intern，属池下标；Kotlin 侧
    ///   `csvTables` 为注册表形态，Rust 移植统一入池，故在此登记）。
    ///
    /// `refs`（`RefVal::Target(VarLoc)`）只存变量定位描述符，不持池下标；`aux`/`macro_names`/
    /// `relation_keywords` 持真串，均不登记。新增「把池下标存进长命对象」的面必须在此登记。
    ///
    /// 安全点契约（同 Kotlin `compactStringPool`）：调用时不得有 store 之外攥着的原始池下标
    /// （语句/表达式执行中途的待写回下标会被 remap 错指）；复位链在 RESETDATA/标题返回的
    /// 安全点调用。
    ///
    /// 返回 `None` 表示池只有空串、无可回收；否则返回收读数。
    pub fn compact_string_pool(&mut self) -> Option<PoolCompactReport> {
        let before_entries = self.pool.len();
        if before_entries <= 1 {
            return None;
        }
        let before_chars = self.pool.chars_total();

        // 阶段 A：只读扫描全部载体建存活掩码（不持有 pool 可变借用）。
        let mut live = self.pool.new_live_mask();
        for col in &self.g_str1 {
            mark_str_bank(&mut live, col);
        }
        for col in &self.g_str0 {
            mark_str_bank(&mut live, col);
        }
        for col in &self.chars.str1 {
            mark_str_bank(&mut live, col);
        }
        for col in &self.chars.str0 {
            mark_str_bank(&mut live, col);
        }
        for sid in self.sparse_strs.values() {
            mark_str_bank(&mut live, std::slice::from_ref(sid));
        }
        for col in &self.csv {
            mark_str_bank(&mut live, col);
        }

        // 阶段 B：压实（pool 可变借用，返回旧 id → 新 id 映射，-1 = 死亡）。
        let remap = self.pool.compact(&live);
        let after_entries = self.pool.len();
        let after_chars = self.pool.chars_total();
        if before_chars > after_chars {
            let reclaimed_units = before_chars - after_chars;
            self.release(BudgetClass::Strings, reclaimed_units.saturating_mul(2));
        }

        // 阶段 C：就地改写载体（不换 Vec 对象身份，REF 别名/列引用不断）。
        for col in &mut self.g_str1 {
            for slot in col.iter_mut() {
                *slot = remap_pool_id(*slot, &remap);
            }
        }
        for col in &mut self.g_str0 {
            for slot in col.iter_mut() {
                *slot = remap_pool_id(*slot, &remap);
            }
        }
        for col in &mut self.chars.str1 {
            for slot in col.iter_mut() {
                *slot = remap_pool_id(*slot, &remap);
            }
        }
        for col in &mut self.chars.str0 {
            for slot in col.iter_mut() {
                *slot = remap_pool_id(*slot, &remap);
            }
        }
        for sid in self.sparse_strs.values_mut() {
            *sid = remap_pool_id(*sid, &remap);
        }
        for col in &mut self.csv {
            for slot in col.iter_mut() {
                *slot = remap_pool_id(*slot, &remap);
            }
        }

        Some(PoolCompactReport {
            entries_before: before_entries,
            entries_after: after_entries,
            chars_before: before_chars,
            chars_after: after_chars,
        })
    }

    /// RESETDATA / 标题返回（gotoTitle）的 store 侧总复位入口。
    ///
    /// 语义锚：Kotlin `VariableStore.resetData()`（`VariableStore.kt:4419-4424`）=
    /// `resetLocalValues()` + `resetValues()` + `deleteAllCharacters()` + `compactStringPool()`；
    /// C# `VariableEvaluator.ResetData()`（`VariableEvaluator.cs:1336-1346`）=
    /// `RemoveEMSaveData` + `SetDefaultLocalValue` + `SetDefaultValue` + 角色 Dispose/Clear。
    /// 标题返回接缝：C# `Process.BeginTitle()`（`Process.cs:480-484`）即调 `ResetData()`。
    ///
    /// 复位边界（与 Kotlin 一致）：
    /// - 局部/静态用户浮点 → [`VariableStore::reset_local_values`]（int/str 局部帧在 exec 帧层，
    ///   随 RESETDATA/VM 拆除处理，不在 store）；
    /// - 系统 int/str/float0 列 + 稀疏覆盖 → [`VariableStore::reset_values`]（GLOBAL/GLOBALS
    ///   持久域由 runtime 在调用前摘出/恢复，见该方法 KDoc）；
    /// - 全部角色银行 → [`VariableStore::clear_characters`]；
    /// - 串池压实 → [`VariableStore::compact_string_pool`]。
    ///
    /// **不**调 [`VariableStore::reset_global_float_values`]：C# `SetDefaultGlobalValue` 属独立的
    /// `ResetGlobalData`（`VariableEvaluator.cs:1348-1353`），`ResetData` 不碰 GLOBAL 用户变量。
    /// CSV 名字表（`csv`）、宏表、relation_keywords、aux 为装载/宿主装配面，跨复位存活。
    ///
    /// `RemoveEMSaveData`（C# `VariableEvaluator.cs:1338`）的 EM 保存池/会话级清理由
    /// exec/runtime 的 RESETDATA 钩子承担（`rusera-vm-exec/src/lib.rs` RESETDATA EM 保存池注释），
    /// store 无该字段。
    pub fn reset_data(&mut self) {
        self.reset_local_values();
        self.reset_values();
        self.clear_characters();
        self.compact_string_pool();
    }
}

/// 把一个串列里的有效池下标标记进存活掩码（越界/0 跳过；id 0 恒为空串）。
fn mark_str_bank(live: &mut [bool], bank: &[u32]) {
    for &id in bank {
        if id >= 1 && (id as usize) < live.len() {
            live[id as usize] = true;
        }
    }
}

/// 按压实 remap 改写单个池下标；死亡（-1）或越界统一映到 0（池空串），避免悬空。
fn remap_pool_id(id: u32, remap: &[i32]) -> u32 {
    match remap.get(id as usize) {
        Some(new) if *new >= 0 => *new as u32,
        _ => 0,
    }
}

/// 浮点局部有效长度（Kotlin `VariableStore.kt:881-888` `resolveFloatLocalSize`）：
/// - `ARGF`：`max(档位 base, 形参声明长 float_arg)`（不进 `#LOCALFSIZE`）；
/// - `LOCALF`：`#LOCALFSIZE` 声明 `float_local > 0` 用声明（不抬档位下限），否则 `base`。
///
/// `base` = 注册表 `dims[0]`（`VariableSizes.float1D` 出厂 10，`VariableSizes.kt:136,469`）。
/// `is_argf` 对应 `def.code == VariableCode.ARGF`。结果供调用方喂 `set_local_float_size`。
pub fn resolve_local_float_size(is_argf: bool, base: usize, float_local: usize, float_arg: usize) -> usize {
    if is_argf {
        base.max(float_arg)
    } else if float_local > 0 {
        float_local
    } else {
        base
    }
}

#[cfg(test)]
mod relation_keywords_tests {
    use super::VariableStore;
    use std::collections::BTreeMap;

    #[test]
    fn relation_keywords_empty_by_default_and_snapshot_inject() {
        let mut store = VariableStore::new_system(1);
        assert!(store.relation_keywords().is_empty());
        let mut table = BTreeMap::new();
        table.insert("NAME".to_string(), 3i64);
        table.insert("CALLNAME".to_string(), 3);
        store.set_relation_keywords(table.clone());
        assert_eq!(&*store.relation_keywords(), &table);
    }

    #[test]
    fn insert_relation_keyword_is_first_wins() {
        let mut store = VariableStore::new_system(1);
        store.insert_relation_keyword("NAME", 7);
        store.insert_relation_keyword("NAME", 99); // 对齐 Kotlin putIfAbsent：不覆盖
        store.insert_relation_keyword("NICKNAME", 7);
        assert_eq!(store.relation_keywords().get("NAME"), Some(&7));
        assert_eq!(store.relation_keywords().get("NICKNAME"), Some(&7));
        assert_eq!(store.relation_keywords().len(), 2);
    }
}

#[cfg(test)]
mod store_behavior_tests {
    use super::*;
    use crate::error::StoreFault;
    use crate::types::ErbStr;

    #[test]
    fn compact_string_pool_remaps_every_store_carrier_and_drops_orphan() {
        let mut s = VariableStore::new_system(1);
        let a = s.pool.intern("AAA");
        let b = s.pool.intern("BBB");
        let c = s.pool.intern("CCC");
        let d = s.pool.intern("DDD");
        let e = s.pool.intern("EEE");
        let f = s.pool.intern("FFF");
        let orphan = s.pool.intern("ORPHAN"); // 不被任何载体引用

        // 各载体列可能在 new_system 已分配，push 后取末列下标，避免撞既有列。
        s.g_str1.push(vec![a, 9999]); // 9999 越界 → 压实后映到 0
        let g1 = s.g_str1.len() - 1;
        s.g_str0.push(vec![b]);
        let g0 = s.g_str0.len() - 1;
        s.chars.str0.push(vec![c]);
        let cs0 = s.chars.str0.len() - 1;
        s.chars.str1.push(vec![d]);
        let cs1 = s.chars.str1.len() - 1;
        s.sparse_strs.insert_legacy(0, 0, 0, e);
        s.csv.push(vec![f]);
        let csv = s.csv.len() - 1;

        let rep = s.compact_string_pool().expect("有可回收条目");
        assert!(rep.entries_after < rep.entries_before, "ORPHAN 被回收");
        assert_eq!(s.pool.lookup(s.g_str1[g1][0]).unwrap(), &ErbStr::from_str("AAA"));
        assert_eq!(s.g_str1[g1][1], 0, "越界 id 映到空串 0");
        assert_eq!(s.pool.lookup(s.g_str0[g0][0]).unwrap(), &ErbStr::from_str("BBB"));
        assert_eq!(s.pool.lookup(s.chars.str0[cs0][0]).unwrap(), &ErbStr::from_str("CCC"));
        assert_eq!(s.pool.lookup(s.chars.str1[cs1][0]).unwrap(), &ErbStr::from_str("DDD"));
        let sparse_id = *s.sparse_strs.values().next().unwrap();
        assert_eq!(s.pool.lookup(sparse_id).unwrap(), &ErbStr::from_str("EEE"));
        assert_eq!(s.pool.lookup(s.csv[csv][0]).unwrap(), &ErbStr::from_str("FFF"));
        assert!(s.pool.id_of("ORPHAN").is_none());
        assert_ne!(orphan, 0);
    }

    #[test]
    fn compact_string_pool_noop_when_only_empty() {
        let mut s = VariableStore::new_system(1);
        assert!(s.compact_string_pool().is_none());
    }

    #[test]
    fn reset_data_clears_game_state_compacts_pool_but_keeps_csv() {
        let mut s = VariableStore::new_system(4);
        s.add_chara_slot().unwrap();
        s.write_str("NAME", &[0], &ErbStr::from_str("Hero")).unwrap();
        s.write_int("FLAG", &[0], 12345).unwrap();

        let gsid = s.pool.intern("GLOBALSTR");
        s.g_str1.push(vec![gsid]);
        let _dead = s.pool.intern("DEAD"); // 未引用
        let keep = s.pool.intern("KEEP");
        let csv_idx = s.csv.len();
        s.csv.push(vec![keep]);

        s.reset_data();

        assert_eq!(s.active_chara_count(), 0);
        assert!(matches!(
            s.read_str("NAME", &[0]),
            Err(StoreFault::CharaOor { .. })
        ));
        assert_eq!(s.read_int("FLAG", &[0]).unwrap(), 0, "reset_values 清全局 int 列");
        // g_str1 被 reset_values 清零 → GLOBALSTR 无引用被压实；DEAD 本就无引用。
        assert!(s.pool.id_of("GLOBALSTR").is_none());
        assert!(s.pool.id_of("DEAD").is_none());
        // CSV 名字表是装载面，跨复位存活，槽位经 remap 后仍可读。
        let csv_id = s.csv[csv_idx][0];
        assert_eq!(s.pool.lookup(csv_id).unwrap(), &ErbStr::from_str("KEEP"));
        assert_eq!(s.pool.id_of("KEEP"), Some(csv_id));
    }

    #[test]
    fn itemname_csv_const_dim_follows_variable_sizes_default_1000_then_20000() {
        // realturn 冒烟回归：step0 报
        // `数组变量"ITEMNAME"的第1参数(1000)超出数组范围`。抛点 = check_flat_inner
        // rank1 非角色闸（store.rs F::Oor arg_no=1）；ITEMNAME 是 Storage::Csv slot6 常量，
        // dims[0] = sizes.max_data_list[6]，出厂默认 MAX_DATA[6]=1000（layout.rs）。
        let dflt = VariableStore::new_system(0);
        let id = dflt.resolve("ITEMNAME").expect("ITEMNAME 系统常量 def");
        assert_eq!(dflt.def_by_id(id).unwrap().dims[0], 1000);
        assert!(matches!(
            dflt.read_str("ITEMNAME", &[1000]),
            Err(StoreFault::Oor { arg_no: 1, val: 1000, .. })
        ));

        // 语料 CSV/VariableSize.csv:74 声明 `ITEMNAME,20000`（:73 ITEMNAME/ITEMPRICE 联动）；
        // 调和后经 new_system_with_sizes 建店，dims=20000，index 1000 合法（未填位读空串）。
        let mut sizes = crate::var_size::VariableSizes::default();
        let mut warnings = Vec::new();
        sizes.change_one("ITEMNAME,20000", &mut warnings);
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(sizes.max_data_list[6], 20000);
        let sized = VariableStore::new_system_with_sizes(256, &sizes);
        let id2 = sized.resolve("ITEMNAME").unwrap();
        assert_eq!(sized.def_by_id(id2).unwrap().dims[0], 20000);
        assert!(sized.read_str("ITEMNAME", &[1000]).is_ok());
    }

    #[test]
    fn ensure_chara_capacity_grows_soa_banks_keeps_positions_and_activates_new_slots() {
        // 对齐 C# VariableEvaluator.LoadChara 的 CharacterList.AddRange
        // （VariableEvaluator.cs:2315）——存档追加角色需动态扩容，而非仅构造期预分配。
        let mut s = VariableStore::new_system(2);
        assert_eq!(s.chara_count(), 2);
        assert_eq!(s.add_chara_slot().unwrap(), 0); // 激活槽 0
        s.write_str("NAME", &[0], &ErbStr::from_str("Hero")).unwrap();

        s.ensure_chara_capacity(5).unwrap();
        assert_eq!(s.chara_count(), 5, "容量抬高");
        assert_eq!(s.active_chara_count(), 1, "扩容不改活跃登记数");
        // 既有槽位 0 数据与位置不丢。
        assert_eq!(s.read_str("NAME", &[0]).unwrap(), &ErbStr::from_str("Hero"));

        s.set_active_chara_count(5).unwrap();
        assert_eq!(s.active_chara_count(), 5);
        s.write_str("NAME", &[4], &ErbStr::from_str("New")).unwrap();
        assert_eq!(s.read_str("NAME", &[4]).unwrap(), &ErbStr::from_str("New"));

        // 已足够大时 no-op。
        s.ensure_chara_capacity(3).unwrap();
        assert_eq!(s.chara_count(), 5);
    }

    #[test]
    fn string_budget_is_returned_after_compaction_and_failed_intern_is_atomic() {
        let mut s = VariableStore::new_system(0);
        let vars = s.usage(BudgetClass::Variables);
        s.install_budget(Box::new(crate::budget::LedgerBudget::new(vars + 3))).unwrap();
        let before_len = s.pool.len();
        let before_usage = s.usage(BudgetClass::Strings);
        let error = s.write_str("STR", &[0], &ErbStr::from_str("abcdef")).unwrap_err();
        assert!(matches!(error, StoreFault::OutOfMemory(_)), "{error:?}");
        assert_eq!(s.pool.len(), before_len, "预算拒绝不得先向池插入残留条目");
        assert_eq!(s.usage(BudgetClass::Strings), before_usage);
        assert_eq!(s.read_str("STR", &[0]).unwrap().units(), &[] as &[u16]);

        // 放开上限后成功驻留；压实无引用条目必须归还 Strings 预算，而非只增不减。
        let mut s = VariableStore::new_system(0);
        s.install_budget(Box::new(crate::budget::LedgerBudget::new(0))).unwrap();
        assert!(s.intern_value(&ErbStr::from_str("ORPHAN-ONLY")).is_ok());
        let used = s.usage(BudgetClass::Strings);
        assert!(used > 0);
        s.compact_string_pool().unwrap();
        assert_eq!(s.usage(BudgetClass::Strings), 0, "回收字符必须同步 uncharge");
        let mut budget = s.take_budget().unwrap();
        assert_eq!(budget.try_charge(BudgetClass::Strings, 1), Ok(()));
    }

    #[test]
    fn ensure_chara_capacity_charges_budget_atomically() {
        let mut s = VariableStore::new_system(2);
        s.set_active_chara_count(2).unwrap();
        let before_usage = s.usage(BudgetClass::Variables);
        let before = s.clone_for_transaction(false);
        let error = {
            let mut limited = s.clone_for_transaction(false);
            limited
                .install_budget(Box::new(crate::budget::LedgerBudget::new(before_usage + 16)))
                .unwrap();
            limited.ensure_chara_capacity(5).unwrap_err()
        };
        assert!(matches!(error, StoreFault::OutOfMemory(_)), "{error:?}");
        assert_eq!(s.chara_count(), before.chara_count());
        assert_eq!(s.usage(BudgetClass::Variables), before_usage);
        assert_eq!(s.read_str("NAME", &[1]).unwrap().units(), &[] as &[u16]);

        s.install_budget(Box::new(crate::budget::LedgerBudget::new(0))).unwrap();
        s.ensure_chara_capacity(5).unwrap();
        let after_usage = s.usage(BudgetClass::Variables);
        assert!(after_usage > before_usage, "新增 3 行 SoA 必须计入 Variables");
    }

    #[test]
    fn local_float_size_override_uses_canonical_definition_name() {
        let mut s = VariableStore::new_system(0);
        s.define(crate::layout::make_def("!LF_TEST", Storage::LocalFloat, 0, &[4], true));
        s.enter_function("Foo").unwrap();
        s.set_local_float_size("foo", "!lf_test", 8).unwrap();
        s.write_real("!LF_TEST", &[7], ErbReal(1.5)).unwrap();
        assert_eq!(s.read_real("!LF_TEST", &[7]).unwrap(), ErbReal(1.5));
    }

    #[test]
    fn sort_chara_string_keys_use_utf16_code_unit_order() {
        let mut s = VariableStore::new_system(4);
        for _ in 0..3 {
            s.add_chara_slot().unwrap();
        }
        let keys = [
            ErbStr::from_units(&[0xE000]),
            ErbStr::from_str("😀"), // D83D DE00
            ErbStr::from_units(&[0xDC00]),
        ];
        for (i, key) in keys.iter().enumerate() {
            s.write_str("NAME", &[i as i64], key).unwrap();
        }
        s.write_int("MASTER", &[0], -1).unwrap();
        let name_id = s.def_id("NAME").unwrap();
        s.sort_characters_by_str(name_id, &[], true).unwrap();
        let got: Vec<Vec<u16>> = (0..3)
            .map(|i| s.read_str("NAME", &[i]).unwrap().units().to_vec())
            .collect();
        assert_eq!(
            got,
            vec![
                vec![0xD83D, 0xDE00],
                vec![0xDC00],
                vec![0xE000],
            ],
            "UTF-16 order: D83D < DC00 < E000 (scalar order would put E000 first)"
        );
    }

    #[test]
    fn character_row_mutations_keep_sparse_overrides_attached_to_their_character() {
        let mut s = VariableStore::new_system(4);
        s.set_active_chara_count(4).unwrap();
        let iid = s.def_id("CFLAG").unwrap();
        let sid = s.def_id("CSTR").unwrap();
        s.write_int_rt_def(iid, &[3, -5], 33).unwrap();
        s.write_str_rt_def(sid, &[3, -5], &ErbStr::from_str("tail")).unwrap();

        s.swap_characters(1, 3).unwrap();
        assert_eq!(s.sparse_ints.len(), s.sparse_int_len());
        assert_eq!(s.sparse_strs.len(), s.sparse_str_len());
        assert_eq!(s.sparse_int_len(), 1);
        assert_eq!(s.sparse_str_len(), 1);
        assert_eq!(s.read_int_rt_def(iid, &[1, -5]).unwrap(), 33);
        assert_eq!(s.read_int_rt_def(iid, &[3, -5]).unwrap(), 0);
        assert_eq!(s.read_str_rt_def(sid, &[1, -5]).unwrap(), &ErbStr::from_str("tail"));
        assert!(s.read_str_rt_def(sid, &[3, -5]).unwrap().units().is_empty());

        s.copy_character(1, 2).unwrap();
        assert_eq!(s.read_int_rt_def(iid, &[2, -5]).unwrap(), 33);
        assert_eq!(s.read_str_rt_def(sid, &[2, -5]).unwrap(), &ErbStr::from_str("tail"));

        s.delete_character(1).unwrap();
        assert_eq!(s.read_int_rt_def(iid, &[1, -5]).unwrap(), 33, "旧 pos2 的复制值随行左移到 pos1");
        assert_eq!(s.read_int_rt_def(iid, &[2, -5]).unwrap(), 0);
        assert!(s.read_str_rt_def(sid, &[1, -5]).unwrap().units().is_empty() == false);

        // SORTCHARA 重排：稀疏覆盖与角色数据一同移动。
        let mut sorted = VariableStore::new_system(3);
        sorted.set_active_chara_count(3).unwrap();
        sorted.write_int("MASTER", &[0], -1).unwrap();
        for (pos, name) in ["c", "a", "b"].iter().enumerate() {
            sorted.write_str("NAME", &[pos as i64], &ErbStr::from_str(name)).unwrap();
            sorted.write_int_rt_def(iid, &[pos as i64, -7], 10 + pos as i64).unwrap();
        }
        let name_id = sorted.def_id("NAME").unwrap();
        sorted.sort_characters_by_str(name_id, &[], true).unwrap();
        for pos in 0..3i64 {
            let want = match pos { 0 => 11, 1 => 12, _ => 10 };
            assert_eq!(sorted.read_int_rt_def(iid, &[pos, -7]).unwrap(), want, "pos {pos}");
        }
        sorted.clear_characters();
        assert_eq!(sorted.sparse_int_len(), 0, "DELALLCHARA 必须清空角色稀疏条目");
        assert!(sorted.sparse_ints.fixed.iter().all(HashMap::is_empty));
    }

    #[test]
    fn copy_and_swap_report_the_actual_offending_argument() {
        let mut s = VariableStore::new_system(2);
        s.set_active_chara_count(2).unwrap();
        assert!(matches!(
            s.copy_character(0, 9),
            Err(StoreFault::CharaOor { arg_no: 2, val: 9, .. })
        ));
        assert!(matches!(
            s.swap_characters(9, 0),
            Err(StoreFault::CharaOor { arg_no: 1, val: 9, .. })
        ));
        assert!(matches!(
            s.swap_characters(0, -2),
            Err(StoreFault::CharaOor { arg_no: 2, val: -2, .. })
        ));
    }

    #[test]
    fn pickup_rejects_invalid_member_before_clearing_pointers() {
        let mut s = VariableStore::new_system(3);
        s.set_active_chara_count(3).unwrap();
        s.write_int("TARGET", &[0], 1).unwrap();
        s.write_int("ASSI", &[0], 2).unwrap();
        s.write_int("MASTER", &[0], 0).unwrap();
        let error = s.pickup_characters(&[2, 99]).unwrap_err();
        assert!(matches!(error, StoreFault::CharaOor { val: 99, .. }), "{error:?}");
        assert_eq!(s.read_int("TARGET", &[0]).unwrap(), 1);
        assert_eq!(s.read_int("ASSI", &[0]).unwrap(), 2);
        assert_eq!(s.read_int("MASTER", &[0]).unwrap(), 0);
    }

    #[test]
    fn pickup_dedups_duplicates_and_rebinds_pointers_like_kotlin_head_chain() {
        let mut s = VariableStore::new_system(5);
        s.set_active_chara_count(5).unwrap();
        s.write_int("TARGET", &[0], 3).unwrap();
        // Kotlin KernelAuditFixTest.pickupCharactersDedupSwapAndPointerRebind 同形：
        // 重复 3 + 负数项：去重跳负后 picked = [3,1]，逐个换位并重绑 TARGET。
        s.pickup_characters(&[3, 1, 3, -1]).unwrap();
        assert_eq!(s.active_chara_count(), 2);
        assert_eq!(s.read_int("TARGET", &[0]).unwrap(), 0);

        // Kotlin pickupCharactersDuplicateRewriteKeepsFirstIndexSemantics 同形：
        // picked = [1,0,2]：j=0 交换后回写 picked[1]=1，j=1 跳过，最终仍 3 个角色。
        let mut s = VariableStore::new_system(3);
        s.set_active_chara_count(3).unwrap();
        s.pickup_characters(&[1, 0, 2]).unwrap();
        assert_eq!(s.active_chara_count(), 3);
    }

    #[test]
    fn is_system_var_code_matches_resolved_definition_code() {
        let s = VariableStore::new_system(1);
        let target = crate::var_size::variable_code("TARGET").unwrap();
        assert!(s.is_system_var_code("TARGET", target));
        assert!(s.is_system_var_code("target", target), "名字解析大小写不敏感");
        assert!(!s.is_system_var_code("TARGET", target + 1));
        assert!(!s.is_system_var_code("NO_SUCH_VAR", target));

        // 同名用户变量不是系统变量：即便 code 字面匹配也不得豁免。
        let mut user = VariableStore::empty(1);
        let mut user_def = crate::layout::make_def("TARGET", Storage::GInt1, 0, &[1], true);
        user_def.is_user = true;
        user.try_define(user_def).unwrap();
        assert!(!user.is_system_var_code("TARGET", target));
    }

    #[test]
    fn distinct_ref_variables_do_not_alias_the_same_bank_slot() {
        let mut s = VariableStore::new_system(1);
        let a = s.define_ref_var("REF_A", 2).unwrap();
        let b = s.define_ref_var("REF_B", 2).unwrap();
        let a_slot = s.linearize(a, &[1]).unwrap();
        let b_slot = s.linearize(b, &[1]).unwrap();
        let a_zero = s.linearize(a, &[0]).unwrap();
        let target = s.linearize(s.def_id("ITEM").unwrap(), &[0]).unwrap();
        s.loc_bind_ref(a_slot, target).unwrap();
        assert_eq!(s.loc_resolve_ref(a_slot, 0).unwrap(), target);
        assert_eq!(s.loc_read_ref(a_slot, 0), RefVal::Target(target));
        assert_eq!(s.loc_read_ref(b_slot, 0), RefVal::None, "同下标不同 REF 变量不得别名");
        assert!(matches!(s.loc_resolve_ref(b_slot, 0), Err(StoreFault::EmptyRef { .. })));
        assert_eq!(s.loc_read_ref(a_zero, 0), RefVal::None);
        assert!(matches!(s.loc_resolve_ref(a_zero, 2), Err(StoreFault::BadRef)));
    }

    #[test]
    fn try_define_charges_new_columns_is_idempotent_for_same_shape_and_rejects_wrong_shape() {
        let mut s = VariableStore::empty(0);
        s.install_budget(Box::new(crate::budget::LedgerBudget::new(8))).unwrap();
        let too_large = crate::layout::make_def("BIG_F64", Storage::Float1, 0, &[64], true);
        let error = s.try_define(too_large.clone()).unwrap_err();
        assert!(matches!(error, StoreFault::OutOfMemory(_)), "{error:?}");
        assert_eq!(s.def_count(), 0);
        assert_eq!(s.usage(BudgetClass::Variables), 0, "拒绝分配不得记账");
        assert!(s.g_float1.is_empty(), "拒绝分配不得建半列");

        let mut s = VariableStore::empty(0);
        let d3 = crate::layout::make_def("GROW", Storage::GInt1, 0, &[3], true);
        s.try_define(d3).unwrap();
        assert_eq!(s.usage(BudgetClass::Variables), 3 * 8);
        s.write_int("GROW", &[2], 77).unwrap();
        let d4 = crate::layout::make_def("GROW", Storage::GInt1, 0, &[4], true);
        let error = s.try_define(d4).unwrap_err();
        assert!(matches!(error, StoreFault::DuplicateName { previous_id: 0, .. }), "{error:?}");
        let alias = crate::layout::make_def("GROW_ALIAS", Storage::GInt1, 0, &[4], true);
        let error = s.try_define(alias).unwrap_err();
        assert!(matches!(error, StoreFault::ColumnShapeConflict { expected: 4, found: 3, .. }), "{error:?}");
        assert_eq!(s.def_count(), 1);
        assert_eq!(s.usage(BudgetClass::Variables), 24);
        assert_eq!(s.read_int("GROW", &[2]).unwrap(), 77, "异形重复定义不得覆盖既有数据");
        let same = crate::layout::make_def("GROW", Storage::GInt1, 0, &[3], true);
        let new_id = s.try_define(same).unwrap();
        assert_eq!(new_id, 0, "完全相同定义重放返回既有 def id，不追加影子定义");
        assert_eq!(s.def_count(), 1);
        assert_eq!(s.usage(BudgetClass::Variables), 24, "同形槽复用不重复计费");
        assert_eq!(s.read_int_def(new_id, &[2]).unwrap(), 77);

        let mut s = VariableStore::empty(0);
        s.try_define(crate::layout::make_def("LATER", Storage::GInt2, 2, &[2, 2], true)).unwrap();
        s.try_define(crate::layout::make_def("EARLIER", Storage::GInt2, 0, &[3, 2], true)).unwrap();
        s.write_int("EARLIER", &[1, 1], 55).unwrap();
        assert_eq!(s.read_int("EARLIER", &[1, 1]).unwrap(), 55);
        assert_eq!(s.usage(BudgetClass::Variables), (4 + 6) * 8);
    }

    #[test]
    fn sparse_limit_is_per_variable_and_quota_is_reintroduced_after_delete() {
        let mut s = VariableStore::empty(0);
        let a = s.try_define(crate::layout::make_def("SP_A", Storage::GInt1, 0, &[4], true)).unwrap();
        let b = s.try_define(crate::layout::make_def("SP_B", Storage::GInt1, 1, &[4], true)).unwrap();
        for i in 0..SPARSE_LIMIT {
            s.write_int_rt_def(a, &[1000 + i as i64], 1).unwrap();
        }
        assert_eq!(s.sparse_int_len(), SPARSE_LIMIT);
        let error = s.write_int_rt_def(a, &[90000], 2).unwrap_err();
        assert!(matches!(error, StoreFault::SparseFull { .. }), "{error}");
        s.write_int_rt_def(b, &[1000], 7).unwrap();
        assert_eq!(s.read_int_rt_def(b, &[1000]).unwrap(), 7, "另一变量的独立配额仍可写");
        // 更新旧键不增计数；删除一个键归还配额并可再插入新键。
        s.write_int_rt_def(a, &[1000], 9).unwrap();
        s.write_int_rt_def(a, &[1000], 0).unwrap();
        assert_eq!(s.sparse_ints.fixed_len(a as usize), SPARSE_LIMIT - 1);
        s.write_int_rt_def(a, &[90000], 3).unwrap();
        assert_eq!(s.read_int_rt_def(a, &[90000]).unwrap(), 3);
        assert!(s.write_int_rt_def(a, &[90001], 4).is_err());
    }

    #[test]
    fn user_charadata_int_and_str_columns_sort_with_master_pin_and_pointer_remap() {
        let mut s = VariableStore::new_system(3);
        s.set_active_chara_count(3).unwrap();
        let user_rank = s.define_user_chara_var("USR_RANK", Storage::CInt1, &[2]).unwrap();
        let user_label = s.define_user_chara_var("USR_LABEL", Storage::CStr1, &[2]).unwrap();
        assert!(s.def_by_id(user_rank).unwrap().is_chara());
        for (pos, rank) in [30i64, 10, 20].into_iter().enumerate() {
            s.write_int_def(user_rank, &[pos as i64, 0], rank).unwrap();
        }
        s.write_int("MASTER", &[0], 1).unwrap();
        s.write_int("TARGET", &[0], 0).unwrap();
        s.write_int("ASSI", &[0], 2).unwrap();
        s.sort_characters_by_int(user_rank, &[0], true).unwrap();
        // 值 10 的旧 pos1 是 MASTER：钉在 pos1；旧2→新0，旧0→新2。
        assert_eq!(s.read_int("MASTER", &[0]).unwrap(), 1);
        assert_eq!(s.read_int("TARGET", &[0]).unwrap(), 2);
        assert_eq!(s.read_int("ASSI", &[0]).unwrap(), 0);
        for (pos, want) in [20i64, 10, 30].into_iter().enumerate() {
            assert_eq!(s.read_int_def(user_rank, &[pos as i64, 0]).unwrap(), want);
        }

        for (pos, label) in ["b", "c", "a"].into_iter().enumerate() {
            s.write_str_def(user_label, &[pos as i64, 0], &ErbStr::from_str(label)).unwrap();
        }
        s.sort_characters_by_str(user_label, &[0], true).unwrap();
        assert_eq!(s.read_int("MASTER", &[0]).unwrap(), 1);
        assert_eq!(s.read_int("TARGET", &[0]).unwrap(), 0);
        assert_eq!(s.read_int("ASSI", &[0]).unwrap(), 2);
        for (pos, want) in ["a", "c", "b"].into_iter().enumerate() {
            assert_eq!(s.read_str_def(user_label, &[pos as i64, 0]).unwrap(), &ErbStr::from_str(want));
            let rank = [30i64, 10, 20][pos];
            assert_eq!(s.read_int_def(user_rank, &[pos as i64, 0]).unwrap(), rank, "两次排序均搬运其他角色列");
        }
    }

    #[test]
    fn sort_pointer_read_errors_propagate_instead_of_silently_disabling_remap() {
        let mut s = VariableStore::empty(2);
        s.add_chara_slot().unwrap();
        s.add_chara_slot().unwrap();
        let key = s.define_user_chara_var("SORT_KEY", Storage::CInt1, &[1]).unwrap();
        for (pos, value) in [(0i64, 2i64), (1, 1)] {
            s.write_int_def(key, &[pos, 0], value).unwrap();
        }
        s.try_define(crate::layout::make_def("MASTER", Storage::GInt1, 0, &[1], true)).unwrap();
        s.write_int("MASTER", &[0], -1).unwrap();
        // TARGET 声明成字符串：读取角色指针时是真实类型错误，旧 unwrap_or(-1) 会静默跳过重绑。
        s.try_define(crate::layout::make_def("TARGET", Storage::GStr0, 0, &[], true)).unwrap();
        let error = s.sort_characters_by_int(key, &[0], true).unwrap_err();
        assert!(matches!(error, StoreFault::NotInt { .. }), "{error:?}");
        assert_eq!(s.read_int_def(key, &[0, 0]).unwrap(), 1, "排序键已搬，但错误必须交给调用方");
    }

    #[test]
    fn user_function_kinds_returns_sorted_snapshot_not_hash_iteration_order() {
        let mut s = VariableStore::empty(0);
        for (name, kind) in [("zeta", 1u8), ("ALPHA", 2), ("Beta", 3), ("ALPHA", 1)] {
            s.set_user_function_kind(name, kind);
        }
        let kinds = s.user_function_kinds();
        let keys: Vec<&str> = kinds.keys().map(String::as_str).collect();
        assert_eq!(keys, vec!["ALPHA", "BETA", "ZETA"]);
        assert_eq!(keys.iter().map(|key| kinds[*key]).collect::<Vec<_>>(), vec![1, 3, 1]);
        // 返回拥有独立快照，后续注入不回溯改写已取出的列表。
        s.set_user_function_kind("aaa", 2);
        assert_eq!(kinds.len(), 3);
        assert_eq!(s.user_function_kinds().len(), 4);
    }

    #[test]
    fn symbol_proxy_shares_one_authority_both_ways() {
        use crate::types::SymbolService;
        use std::collections::BTreeMap;

        let authority = SymbolService::new();
        let mut s = VariableStore::new_system(1).with_symbol_service(authority.share());
        assert!(s.symbol_service().same_instance(&authority));
        assert!(s.share_symbols().same_instance(&authority));
        // 事务候选与原 store 共享同一权威句柄（不再复制符号表）。
        let mut transaction_view = s.clone_for_transaction(false);
        assert!(transaction_view.symbol_service().same_instance(&authority));
        assert!(s.clone_for_transaction(true).symbol_service().same_instance(&authority));
        transaction_view.set_user_function_kind("via_trial", 3);
        assert_eq!(authority.user_function_kind("VIA_TRIAL"), Some(3));
        assert_eq!(s.user_function_kind("via_trial"), Some(3));

        // store 兼容写 → 权威立即可见；宏名保留源顺序。
        s.set_macro_names(vec!["BETA".into(), "ALPHA".into()]);
        assert_eq!(&*authority.macro_names(), &["BETA".to_string(), "ALPHA".to_string()]);
        s.set_user_function_kind("zeta", 1);
        s.set_user_function_kind("alpha", 2);
        s.set_user_function_kind("Beta", 3);
        s.set_user_function_kind("ALPHA", 1);
        assert_eq!(authority.user_function_kind("alpha"), Some(1));
        assert_eq!(
            authority.user_function_kinds().keys().map(String::as_str).collect::<Vec<_>>(),
            vec!["ALPHA", "BETA", "VIA_TRIAL", "ZETA"]
        );
        let mut table = BTreeMap::new();
        table.insert("NAME".to_string(), 7);
        s.set_relation_keywords(table);
        s.insert_relation_keyword("NICKNAME", 8);
        s.insert_relation_keyword("NICKNAME", 99);
        assert_eq!(authority.relation_keywords().get("NAME"), Some(&7));
        assert_eq!(authority.relation_keywords().get("NICKNAME"), Some(&8));

        // 权威写 → store 代理立即可见；快照与实时视图分离。
        authority.set_macro_names(vec!["AUTH_ONLY".into()]);
        assert_eq!(&*s.macro_names(), &["AUTH_ONLY".to_string()]);
        authority.set_user_function_kind("gamma", 3);
        assert_eq!(s.user_function_kind("Gamma"), Some(3));
        authority.insert_relation_keyword("CALLNAME", 9);
        assert_eq!(s.relation_keywords().get("CALLNAME"), Some(&9));
        let snapshot = s.user_function_kinds();
        authority.set_user_function_kind("delta", 2);
        assert_eq!(snapshot.len(), 5, "兼容快照不随权威后续写变化");
        assert_eq!(s.user_function_kinds().len(), 6, "代理新读看到最新状态");

        // reset_data 不属存档的符号元数据且不换绑权威。
        s.reset_data();
        assert!(s.symbol_service().same_instance(&authority));
        assert_eq!(&*s.macro_names(), &["AUTH_ONLY".to_string()]);
        assert_eq!(s.user_function_kind("GAMMA"), Some(3));
        assert_eq!(s.relation_keywords().get("CALLNAME"), Some(&9));

        // 另一 store 使用独立服务时不串数据。
        let isolated = VariableStore::new_system(1);
        assert!(!isolated.symbol_service().same_instance(&authority));
        assert!(isolated.macro_names().is_empty());
        assert_eq!(isolated.user_function_kind("GAMMA"), None);
    }
}
