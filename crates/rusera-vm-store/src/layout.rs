//! 变量定义、存储分族与系统布局（4.981 移植口径）。
//!
//! 锚：
//! - `core-vm/src/jvmMain/kotlin/com/rusera/port/core/vars/SystemLayout.kt`（161 个具名系统/角色/局部/浮点/伪变量/CSV 常量/ GAMEBASE 名字→code 总表）
//! - `VariableCode.kt`（code 标志位与 `isSavedata`）
//! - `VariableSizes.kt`（出厂默认尺寸；int1D 65×1000、str1D 7×100、int2D 6×[100,100]、
//!   int3D 2×[100,100,100]、charaInt1D 84×100、charaStr1D 1×100、charaInt2D [1,1]；
//!   覆盖 FLAG=10000、ITEMPRICE=maxDataList[6]=1000、RANDDATA=625、STR=maxDataList[10]=20000、
//!   TALENT/CFLAG=1000、JUEL/GOTJUEL=200；float1D 2×10）
//! - `VariableRegistry.kt`（注册顺序与每族 dims；`NamedVarDef` 与 Kotlin `VarDef` 逐字段对齐）
//!
//! 名字表、code、关键词表、CSV 文件名一律由 `gen/gen_variable_layout.py` 从 Kotlin 导出到
//! `layout_generated.rs` 与 `tests/data/system_layout_golden.tsv`（禁止手抄）；改 Kotlin 面后重跑生成器。

use std::collections::HashMap;
use std::sync::OnceLock;

use crate::layout_generated::{
    CHARA_INT0D, CHARA_INT1D, CHARA_INT2D, CHARA_STR0D, CHARA_STR1D, CSV_CONSTS, CSV_FILES,
    FLOAT_SCALAR, GAMEBASE_INT, GAMEBASE_STR, INT1D, INT2D, INT3D, KEYWORDS, LOCAL_FLOAT,
    LOCAL_INT, LOCAL_STR, PSEUDO, STR0D, STR1D, VC_ARRAY_1D, VC_ARRAY_2D, VC_ARRAY_3D, VC_CALC,
    VC_CHARACTER_DATA,
    VC_EXTENDED, VC_GLOBAL_VAR, VC_GLOBALS_VAR, VC_INTEGER, VC_ISASSI, VC_LOCAL_FLAG, VC_LOWERCASE,
    VC_NAME_VAR, VC_SAVE_EXTENDED, VC_STRING, VC_UNCHANGEABLE,
};

/// `VariableSizes.maxDataList`（29 项），供 CSV 列尺寸与 CDFLAG/ITEMPRICE/STR 派生。
pub const MAX_DATA: [u32; 29] = [
    100, 100, 1000, 200, 1000, 100, 1000, 100, 1000, 100, 20000, 100, 100, 10000, 1000, 1000, 100,
    100, 1000, 1, 1, 20000, 100, 100, 1000, 100, 100, 100, 100,
];

/// 稀疏覆盖层容量上限（`recon/core-vars-entity.md`: cap 65536）。
pub const SPARSE_LIMIT: usize = 1 << 16;

/// 4.981 fork 的局部浮点默认长度（`ConstantData.cs:211-217`）。
pub const FLOAT_DEFAULT_SIZE: u32 = 10;

/// 存 dims 用的整数 2D/3D 默认尺寸（`VariableSizes.kt:105-109`）。
pub const INT2D_DIMS: [u32; 2] = [100, 100];
pub const INT3D_DIMS: [u32; 3] = [100, 100, 100];
/// 角色 2D 默认尺寸（CDFLAG，`VariableSizes.kt:117`）。
pub const CHARA_INT2D_DIMS: [u32; 2] = [1, 1];

/// 存储分族。tag 值用于 SKey.family（family 修正：防跨族同 array/pos/elem 碰撞）。
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Storage {
    GInt1,
    GInt2,
    GInt3,
    GStr1,
    CInt1,
    CInt2,
    CStr1,
    Csv,
    Ref,
    Forbid,
    /// 4.981 `#DIMF` 一维浮点数组（`TypeIsFloat` 用户变量）。
    Float1,
    /// 0 维浮点标量（`FloatScalarVariableToken` / `FloatScalar`）。
    Float0,
    /// `#DIMF` 2D/3D 与角色浮点：C# 4.981 装载拒载（`VariableData.cs:469-474,553-559,585-591`）；
    /// 保留独立存储族供 Rust 侧形状/预算完备性与反例测试，不伪造 Kotlin 可达声明。
    Float2,
    Float3,
    CFloat1,
    CFloat2,
    CFloat3,
    /// `LOCALF`/`ARGF` 一维局部浮点（`LocalFloat1DVariableToken`，按函数持久）。
    LocalFloat,
    /// 动态作用域浮点（`DynamicFloatUserVar`，进入作用域才分配）。
    DynamicFloat,
    /// 系统 0 维字符串（`SAVEDATA_TEXT`，`SystemLayout.kt:61-64`）。每列 1 格，store 实存。
    GStr0,
    /// 角色 0 维整数（`ISASSI`/`NO`，`SystemLayout.kt:80-84`）。角色表里每角色 1 格。
    CInt0,
    /// 角色 0 维字符串（`NAME`/`CALLNAME`/`NICKNAME`/`MASTERNAME`，`SystemLayout.kt:86-92`）。
    CStr0,
    /// 函数局部整数（`LOCAL`/`ARG`）——语言层布局归属（exec 帧持有），store 不分配数据列。
    LocalInt,
    /// 函数局部字符串（`LOCALS`/`ARGS`）——同上。
    LocalStr,
    /// 伪变量/常量/`GAMEBASE_*`（`RAND`/`CHARANUM`/`__INT_MAX__` 等，`SystemLayout.kt:149-168,202-219`）——运行时求值，无存储列。
    Pseudo,
}

impl Storage {
    pub fn tag(self) -> u16 {
        match self {
            Storage::GInt1 => 1,
            Storage::GInt2 => 2,
            Storage::GInt3 => 3,
            Storage::GStr1 => 4,
            Storage::CInt1 => 5,
            Storage::CInt2 => 6,
            Storage::CStr1 => 7,
            Storage::Csv => 8,
            Storage::Forbid => 9,
            Storage::Ref => 10,
            Storage::Float1 => 11,
            Storage::Float0 => 12,
            Storage::Float2 => 13,
            Storage::Float3 => 14,
            Storage::CFloat1 => 15,
            Storage::CFloat2 => 16,
            Storage::CFloat3 => 17,
            Storage::LocalFloat => 18,
            Storage::DynamicFloat => 19,
            Storage::GStr0 => 20,
            Storage::CInt0 => 21,
            Storage::CStr0 => 22,
            Storage::LocalInt => 23,
            Storage::LocalStr => 24,
            Storage::Pseudo => 25,
        }
    }

    pub fn is_chara(self) -> bool {
        matches!(
            self,
            Storage::CInt1
                | Storage::CInt2
                | Storage::CStr1
                | Storage::CFloat1
                | Storage::CFloat2
                | Storage::CFloat3
                | Storage::CInt0
                | Storage::CStr0
        )
    }

    pub fn is_str(self) -> bool {
        matches!(
            self,
            Storage::GStr1 | Storage::CStr1 | Storage::Csv | Storage::GStr0 | Storage::CStr0
        )
    }

    /// 是否在系统布局里占固定数据列（`system_defs` 可枚举）。
    /// `LocalInt`/`LocalStr`/`Pseudo` 由 exec/运行时持有；`LocalFloat`/`DynamicFloat` 按函数帧/作用域
    /// 惰性分配（`local_floats`/`dynamic_float_data`），都不在固定系统列里。
    pub fn has_store_columns(self) -> bool {
        !matches!(
            self,
            Storage::LocalInt
                | Storage::LocalStr
                | Storage::Pseudo
                | Storage::LocalFloat
                | Storage::DynamicFloat
        )
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum VarType {
    Int,
    Str,
    Ref,
    /// 4.981 `TypeIsFloat`（`UserDefinedVariable.cs:14`、`VariableToken.IsFloat`）。
    Float,
}

/// 伪变量/常量种类（`PseudoKind` 枚举名，来自 `SystemLayout.kt` 的 `PseudoKind.*`）。
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum PseudoKind {
    Rand,
    CharaNum,
    LastLoadText,
    LastLoadVersion,
    LastLoadNo,
    LineCount,
    IsTimeout,
    IntMax,
    IntMin,
    EmueraVersion,
    WindowTitle,
    MoneyLabel,
    DrawLineStr,
    DebugFile,
    DebugFunction,
    DebugLine,
    GameBaseStr,
    GameBaseInt,
}

impl PseudoKind {
    /// 大写符号名（ERB 源码里书写的形式）；运行时按名分派用。
    pub fn symbol(self) -> &'static str {
        match self {
            PseudoKind::Rand => "RAND",
            PseudoKind::CharaNum => "CHARANUM",
            PseudoKind::LastLoadText => "LASTLOAD_TEXT",
            PseudoKind::LastLoadVersion => "LASTLOAD_VERSION",
            PseudoKind::LastLoadNo => "LASTLOAD_NO",
            PseudoKind::LineCount => "LINECOUNT",
            PseudoKind::IsTimeout => "ISTIMEOUT",
            PseudoKind::IntMax => "INT_MAX",
            PseudoKind::IntMin => "INT_MIN",
            PseudoKind::EmueraVersion => "EMUERA_VERSION",
            PseudoKind::WindowTitle => "WINDOW_TITLE",
            PseudoKind::MoneyLabel => "MONEYLABEL",
            PseudoKind::DrawLineStr => "DRAWLINESTR",
            PseudoKind::DebugFile => "DEBUG_FILE",
            PseudoKind::DebugFunction => "DEBUG_FUNCTION",
            PseudoKind::DebugLine => "DEBUG_LINE",
            PseudoKind::GameBaseStr => "GAMEBASE_*",
            PseudoKind::GameBaseInt => "GAMEBASE_*",
        }
    }
}

/// 关键字下标映射（`SystemLayout.KeywordSpec`，`ConstantData.cs:914-1204`）。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct KeywordSpec {
    pub table: &'static str,
    pub dim: i32,
    pub by_dim: bool,
}

/// 变量定义（蓝图 §2.2.3 `VarDef` 的 store 侧形态）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VarDef {
    /// 规范名（大写；名字归一化由注册表负责，store 只按此名索引）。
    pub name: String,
    pub storage: Storage,
    /// 同族列序号。
    pub index: u16,
    pub dims: [u32; 3],
    pub rank: u8,
    pub typ: VarType,
    pub is_forbid: bool,
    pub writable: bool,
    /// 常量位（Kotlin `VariableStore.kt:719-721` `isConst`：用户变量取 `spec.isConst`，
    /// 系统/注册表变量取 `registry.def(name)?.isConst`，后者由 `code_is_const(code)` 决定）。
    /// 系统定义在 `make_def` 由 `writable = !code_is_const(code)` 反推；`Storage::Forbid`
    /// 是禁止写入哨兵而非常量，排除。CSV 常量存储 `writable=false` 且 `storage=Csv`，记为常量。
    pub is_const: bool,
    /// 用户 `#DIM GLOBAL` 标记。`reset_local_values` 跳过全局用户变量；
    /// `reset_global_float_values` 只复位这一组（`VariableStore.kt:4428-4456`，
    /// spec `VariableData.cs:3347-3375`）。系统定义与普通测试定义缺省 false。
    pub is_global: bool,
    /// 私有变量所属函数键（大写）。`None` = 全局/系统/内建。
    ///
    /// 对应 Kotlin `privateVars[funcKey]` 的归属：`enterFunction` 对本函数私有动态变量
    /// 逐个 `scopeIn()`、`leaveFunction` 逐个 `scopeOut()`（`VariableStore.kt:3339-3344,
    /// 3379`）。store 层只对 `Storage::DynamicFloat` 消费此字段（其它族的动态变量不在本 crate）。
    pub private_of: Option<String>,
    /// 由 `#DIM/#DIMF/#DIMS` 声明的用户变量（Kotlin `UserVar` 分支）vs 系统/内建定义
    /// （Kotlin `VarDef` 分支）。错类型读写文案两路不同（见 `StoreFault` Display）：
    /// 用户整/串变量的跨型通道走 `UserVar` 基类（`UserVariables.kt:1884-1899`），
    /// 系统定义走 `wrongTypeError`（`VariableStore.kt:1141-1148`）；浮点两路同文。
    pub is_user: bool,
    /// 单行（非角色变量一行；角色变量每角色一行）元素数 = dims 乘积（rank0 = 1）。
    pub row_len: u64,
}

impl VarDef {
    pub fn is_chara(&self) -> bool {
        self.storage.is_chara()
    }

    /// 下标参数个数 = rank + (角色变量 ? 1 : 0)。
    pub fn arg_count(&self) -> usize {
        self.rank as usize + usize::from(self.is_chara())
    }

    /// 合法线性长度（rank0 = 1；角色变量不含角色行乘数）。
    pub fn elem_count(&self) -> u64 {
        self.row_len
    }
}

/// Kotlin `VariableRegistry` 注册出的具名 `VarDef` 金样形态（含 `code` 与 `savedata`/`keyword` 元信息）。
///
/// `pseudo = Some(kind)` 表示该行是伪变量/常量/GAMEBASE（`storage == Pseudo`，`index = 0`）；
/// `storage` 用 Rust `Storage` 同名值表示 Kotlin `Storage` 枚举（`CSV_CONST → Csv`、`G_STR0 → GStr0`、
/// `C_INT0 → CInt0`、`C_STR0 → CStr0`、`L_INT → LocalInt`、`L_STR → LocalStr`、`L_FLOAT → LocalFloat`、
/// `G_FLOAT0 → Float0`、`PSEUDO → Pseudo`）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NamedVarDef {
    pub name: String,
    pub storage: Storage,
    pub index: u16,
    /// Kotlin `VariableCode` 原值（标志位 + 低 16 位槽）。
    pub code: u32,
    pub typ: VarType,
    pub rank: u8,
    pub dims: [u32; 3],
    /// Kotlin `isConst == false`。
    pub writable: bool,
    pub global: bool,
    pub savedata: bool,
    pub pseudo: Option<PseudoKind>,
    pub keyword: Option<KeywordSpec>,
}

/// 三维数组形状的唯一投影：超过 3 维按既有契约截取，rank ≤3、乘积饱和 u64。
fn dims_shape(dims: &[u32]) -> ([u32; 3], u8, u64) {
    let mut shape = [0u32; 3];
    for (slot, &extent) in shape.iter_mut().zip(dims.iter().take(3)) {
        *slot = extent;
    }
    let rank = dims.len().min(3) as u8;
    let row_len = dims.iter().take(3).fold(1u64, |acc, &extent| acc.saturating_mul(extent as u64));
    (shape, rank, row_len)
}

/// 构造一个定义；dims 按 rank 截取（最多三维），乘积用饱和 u64（POC i64 checked 的延续）。
pub fn make_def(
    name: impl Into<String>,
    storage: Storage,
    index: u16,
    dims: &[u32],
    writable: bool,
) -> VarDef {
    let (d, rank, row_len) = dims_shape(dims);
    let typ = match storage {
        Storage::Ref => VarType::Ref,
        s if s.is_str() => VarType::Str,
        Storage::Float1
        | Storage::Float0
        | Storage::Float2
        | Storage::Float3
        | Storage::CFloat1
        | Storage::CFloat2
        | Storage::CFloat3
        | Storage::LocalFloat
        | Storage::DynamicFloat => VarType::Float,
        _ => VarType::Int,
    };
    VarDef {
        name: name.into(),
        storage,
        index,
        dims: d,
        rank,
        typ,
        is_forbid: storage == Storage::Forbid,
        writable,
        // 见字段文档：writable 由调用方按 `!code_is_const(code)` 传入；Forbid 哨兵除外。
        is_const: !writable && storage != Storage::Forbid,
        is_global: false,
        private_of: None,
        is_user: false,
        row_len,
    }
}

// ---------------------------------------------------------------------------
// VariableCode 判据（逐分支对照 VariableCode.kt:258-316）
// ---------------------------------------------------------------------------

#[inline]
pub fn code_low_index(code: u32) -> u16 {
    (code & VC_LOWERCASE) as u16
}

#[inline]
pub fn code_is_const(code: u32) -> bool {
    (code & VC_UNCHANGEABLE) == VC_UNCHANGEABLE
}

#[inline]
pub fn code_is_global(code: u32) -> bool {
    code == VC_GLOBAL_VAR || code == VC_GLOBALS_VAR
}

#[inline]
pub fn code_dimension(code: u32) -> u8 {
    if code & VC_ARRAY_3D == VC_ARRAY_3D {
        3
    } else if code & VC_ARRAY_2D == VC_ARRAY_2D {
        2
    } else if code & VC_ARRAY_1D == VC_ARRAY_1D {
        1
    } else {
        0
    }
}

/// 存档标记（`VariableCode.kt:296-316`，源 `VariableToken.cs:88-154`）。
pub fn code_is_savedata(code: u32, name: &str) -> bool {
    if code == VC_GLOBAL_VAR || code == VC_GLOBALS_VAR {
        return true;
    }
    if code & VC_SAVE_EXTENDED == VC_SAVE_EXTENDED {
        return true;
    }
    if code & (VC_EXTENDED | VC_CALC | VC_UNCHANGEABLE | VC_LOCAL_FLAG) != 0 {
        return false;
    }
    if name.starts_with("NOTUSE_") {
        return false;
    }
    let vci = code_low_index(code);
    // `VariableCode.kt:302` 0x281E_0000 = 3D|2D|CHARADATA|1D|STRING|INTEGER。
    let save_shape_mask = VC_ARRAY_3D | VC_ARRAY_2D | VC_CHARACTER_DATA | VC_ARRAY_1D
        | VC_STRING | VC_INTEGER;
    match code & save_shape_mask {
        c if c == VC_ISASSI || c == VC_NAME_VAR => vci < 2,
        // 0x1A0000：角色 1 维整数。
        c if c == (VC_CHARACTER_DATA | VC_ARRAY_1D | VC_INTEGER) => vci < 17,
        // Integer/Str 带下标（非变量名）的 code 不参与存档：Kotlin 对 `vci < 0` 判 false。
        // 0x1C0000：角色 1 维字符串。
        c if c == (VC_CHARACTER_DATA | VC_ARRAY_1D | VC_STRING) => false,
        c if c == VC_INTEGER => false,
        c if c == VC_STRING => false,
        // 0x0A0000：全局 1 维整数；0x0C0000：全局 1 维字符串。
        c if c == (VC_ARRAY_1D | VC_INTEGER) => vci < 60,
        c if c == (VC_ARRAY_1D | VC_STRING) => vci < 1,
        _ => false,
    }
}

fn pseudo_index() -> &'static HashMap<&'static str, PseudoKind> {
    static INDEX: OnceLock<HashMap<&'static str, PseudoKind>> = OnceLock::new();
    INDEX.get_or_init(|| {
        let mut map = HashMap::new();
        for &(name, _, kind) in PSEUDO {
            map.insert(name, kind);
        }
        for &(name, _) in GAMEBASE_STR {
            map.insert(name, PseudoKind::GameBaseStr);
        }
        for &(name, _) in GAMEBASE_INT {
            map.insert(name, PseudoKind::GameBaseInt);
        }
        map
    })
}

/// 查找伪变量名。规范大写输入零分配直接命中；兼容历史行为，非大写输入按 ASCII 大写回退。
pub fn lookup_pseudo(name: &str) -> Option<PseudoKind> {
    let index = pseudo_index();
    if let Some(kind) = index.get(name) {
        return Some(*kind);
    }
    if name.bytes().any(|b| b.is_ascii_lowercase()) {
        return index.get(name.to_ascii_uppercase().as_str()).copied();
    }
    None
}

fn keyword_index() -> &'static HashMap<&'static str, KeywordSpec> {
    static INDEX: OnceLock<HashMap<&'static str, KeywordSpec>> = OnceLock::new();
    INDEX.get_or_init(|| {
        KEYWORDS
            .iter()
            .map(|&(name, table, dim, by_dim)| (name, KeywordSpec { table, dim, by_dim }))
            .collect()
    })
}

/// 关键词下标表查找（`SystemLayout.keywords`）。入参须为规范大写名（执行层统一先大写，
/// 小写查询返回 `None` 是既有契约，见 `rusera-vm-exec/tests/keyword.rs`）。
pub fn lookup_keyword(name: &str) -> Option<KeywordSpec> {
    keyword_index().get(name).copied()
}

/// CSV 槽位 → 文件名（29 项，`ConstantData.cs:678-706`）。
pub fn csv_file_name(slot: usize) -> Option<&'static str> {
    CSV_FILES.get(slot).copied()
}

/// CSV 槽位 → ERB 常量名（`SystemLayout.kt` 的 `CSV_CONSTS`，按 low16 槽位匹配）。
/// 槽位 10（STR.CSV）在 Kotlin 注册表里未具名，返回 `None`（`system_defs` 用合成名 `CSV_10`）。
pub fn csv_const_name(slot: usize) -> Option<&'static str> {
    CSV_CONSTS
        .iter()
        .find(|&&(_, code)| code_low_index(code) as usize == slot)
        .map(|&(n, _)| n)
}

/// CSV 槽位（`CSV_FILES` / `maxDataList` 下标）按文件名 O(29) 推导，避免硬编码槽号。
pub(crate) fn csv_slot(file: &str) -> usize {
    CSV_FILES
        .iter()
        .position(|candidate| *candidate == file)
        .unwrap_or_else(|| panic!("layout_generated::CSV_FILES 缺少 {file}"))
}

// ---------------------------------------------------------------------------
// 出厂尺寸（`VariableSizes.kt:99-135` + init 覆盖）
// ---------------------------------------------------------------------------

pub fn int1d_default() -> [u32; 65] {
    let mut a = [1000u32; 65];
    let slot = |name: &str| code_low_index(crate::var_size::variable_code(name).expect("layout 表缺少变量")) as usize;
    a[slot("FLAG")] = 10000; // FLAG
    a[slot("ITEMPRICE")] = MAX_DATA[csv_slot("ITEM.CSV")]; // ITEMPRICE
    a[slot("RANDDATA")] = 625; // RANDDATA
    a
}

pub fn str1d_default() -> [u32; 7] {
    let mut a = [100u32; 7];
    let slot = code_low_index(crate::var_size::variable_code("STR").expect("layout 表缺少 STR")) as usize;
    a[slot] = MAX_DATA[csv_slot("STR.CSV")];
    a
}

pub fn chara_int1d_default() -> [u32; 84] {
    let mut a = [100u32; 84];
    let slot = |name: &str| code_low_index(crate::var_size::variable_code(name).expect("layout 表缺少变量")) as usize;
    a[slot("TALENT")] = 1000;
    a[slot("CFLAG")] = 1000;
    a[slot("JUEL")] = 200;
    a[slot("GOTJUEL")] = 200;
    a
}

fn kw_of(name: &str) -> Option<KeywordSpec> {
    lookup_keyword(name)
}

/// Kotlin `VariableRegistry` 的 161 个具名 def，注册顺序与字段逐项对照（见 `tests/layout_parity.rs`）。
pub fn named_system_defs() -> Vec<NamedVarDef> {
    let int1d = int1d_default();
    let str1d = str1d_default();
    let cint1d = chara_int1d_default();
    let mut out: Vec<NamedVarDef> = Vec::with_capacity(161);

    let mut emit = |name: &str, storage: Storage, index: u16, code: u32, typ: VarType,
                    dims: &[u32], writable: bool, global: bool, savedata: bool,
                    pseudo: Option<PseudoKind>| {
        let (d, rank, _row_len) = dims_shape(dims);
        out.push(NamedVarDef {
            name: name.to_string(),
            storage,
            index,
            code,
            typ,
            rank,
            dims: d,
            writable,
            global,
            savedata,
            pseudo,
            keyword: kw_of(name),
        });
    };

    // buildIntegerArrays: int1D, int2D, int3D
    for &(name, code) in INT1D {
        let idx = code_low_index(code) as usize;
        emit(name, Storage::GInt1, idx as u16, code, VarType::Int, &[int1d[idx]],
             !code_is_const(code), code_is_global(code), code_is_savedata(code, name), None);
    }
    for &(name, code) in INT2D {
        emit(name, Storage::GInt2, code_low_index(code), code, VarType::Int, &INT2D_DIMS,
             !code_is_const(code), code_is_global(code), code_is_savedata(code, name), None);
    }
    for &(name, code) in INT3D {
        emit(name, Storage::GInt3, code_low_index(code), code, VarType::Int, &INT3D_DIMS,
             !code_is_const(code), code_is_global(code), code_is_savedata(code, name), None);
    }
    // buildStringArrays: str1D, str0D
    for &(name, code) in STR1D {
        let idx = code_low_index(code) as usize;
        emit(name, Storage::GStr1, idx as u16, code, VarType::Str, &[str1d[idx]],
             !code_is_const(code), code_is_global(code), code_is_savedata(code, name), None);
    }
    for &(name, code) in STR0D {
        emit(name, Storage::GStr0, 0, code, VarType::Str, &[],
             !code_is_const(code), false, code_is_savedata(code, name), None);
    }
    // buildCharacterArrays
    for &(name, code) in CHARA_INT0D {
        emit(name, Storage::CInt0, code_low_index(code), code, VarType::Int, &[],
             true, false, code_is_savedata(code, name), None);
    }
    for &(name, code) in CHARA_STR0D {
        emit(name, Storage::CStr0, code_low_index(code), code, VarType::Str, &[],
             true, false, code_is_savedata(code, name), None);
    }
    for &(name, code) in CHARA_INT1D {
        let idx = code_low_index(code) as usize;
        emit(name, Storage::CInt1, idx as u16, code, VarType::Int, &[cint1d[idx]],
             true, false, code_is_savedata(code, name), None);
    }
    for &(name, code) in CHARA_STR1D {
        emit(name, Storage::CStr1, code_low_index(code), code, VarType::Str, &[100],
             true, false, code_is_savedata(code, name), None);
    }
    for &(name, code) in CHARA_INT2D {
        emit(name, Storage::CInt2, code_low_index(code), code, VarType::Int, &CHARA_INT2D_DIMS,
             true, false, code_is_savedata(code, name), None);
    }
    // buildLocals
    for &(name, code) in LOCAL_INT {
        let idx = code_low_index(code) as usize;
        emit(name, Storage::LocalInt, idx as u16, code, VarType::Int, &[int1d[idx]],
             true, false, code_is_savedata(code, name), None);
    }
    for &(name, code) in LOCAL_STR {
        let idx = code_low_index(code) as usize;
        emit(name, Storage::LocalStr, idx as u16, code, VarType::Str, &[str1d[idx]],
             true, false, code_is_savedata(code, name), None);
    }
    // buildFloats（4.981 fork 浮点）
    for &(name, code) in LOCAL_FLOAT {
        let idx = code_low_index(code);
        emit(name, Storage::LocalFloat, idx, code, VarType::Float, &[FLOAT_DEFAULT_SIZE],
             true, false, code_is_savedata(code, name), None);
    }
    for &(name, code) in FLOAT_SCALAR {
        emit(name, Storage::Float0, code_low_index(code), code, VarType::Float, &[],
             true, false, code_is_savedata(code, name), None);
    }
    // buildPseudo: pseudo 16 + gameBaseStr + gameBaseInt
    for &(name, code, kind) in PSEUDO {
        let rank = code_dimension(code) as usize;
        let dims = [0u32; 3];
        let typ = if code & VC_STRING == VC_STRING { VarType::Str } else { VarType::Int };
        emit(name, Storage::Pseudo, 0, code, typ, &dims[..rank],
             !code_is_const(code), false, false, Some(kind));
    }
    for &(name, code) in GAMEBASE_STR {
        emit(name, Storage::Pseudo, 0, code, VarType::Str, &[], false, false, false,
             Some(PseudoKind::GameBaseStr));
    }
    for &(name, code) in GAMEBASE_INT {
        emit(name, Storage::Pseudo, 0, code, VarType::Int, &[], false, false, false,
             Some(PseudoKind::GameBaseInt));
    }
    // buildCsvConstants
    for &(name, code) in CSV_CONSTS {
        let slot = code_low_index(code) as usize;
        emit(name, Storage::Csv, slot as u16, code, VarType::Str, &[MAX_DATA[slot]],
             false, false, false, None);
    }
    out
}

/// 4.981 系统布局（store 实存列）：具名系统/角色/CSV 定义 + 未命名槽位的合成名。
///
/// 合成名仅覆盖 Kotlin 未具名但 C# 实存数据的槽：`INT1_52..59`（int1 未用槽）、`INT1_61/62`
/// （局部槽不落 store 数据列，但保持旧 API 列数 65 的向后兼容）、`STR1_3/4`、`CINT1_21..83`、
/// `CSV_10`。具名行与 `named_system_defs()` 中 `storage.has_store_columns()` 的行逐字段一致。
pub fn system_defs() -> Vec<VarDef> {
    system_defs_with_sizes(&crate::var_size::VariableSizes::default())
}

/// 按经 `VariableSize.csv` 调整后的尺寸生成系统布局（`VariableRegistry` 的 `sizes` 注入）。
/// 锚：`VariableSizes.kt:88-157`（尺寸表）+ `VariableRegistry.kt:77,444-461`（CSV 名字表长度
/// = `maxDataList[slot]`、各数组族 dims 取 `VariableSizes` 各族）。
pub fn system_defs_with_sizes(sizes: &crate::var_size::VariableSizes) -> Vec<VarDef> {
    let int1d = sizes.int1d;
    let str1d = sizes.str1d;
    let cint1d = sizes.chara_int1d;
    let mut defs: Vec<VarDef> = Vec::with_capacity(203);

    // ---- 具名查找表（按槽位） ----
    let slot_name = |pairs: &[(&'static str, u32)], n: usize| -> Vec<Option<(&'static str, u32)>> {
        let mut v: Vec<Option<(&'static str, u32)>> = vec![None; n];
        for &(nm, code) in pairs {
            let idx = code_low_index(code) as usize;
            if idx < n {
                v[idx] = Some((nm, code));
            }
        }
        v
    };
    let int1n = slot_name(INT1D, 65);
    let str1n = slot_name(STR1D, 7);
    let int2n = slot_name(INT2D, 6);
    let int3n = slot_name(INT3D, 2);
    let ci0n = slot_name(CHARA_INT0D, 2);
    let cs0n = slot_name(CHARA_STR0D, 4);
    let ci1n = slot_name(CHARA_INT1D, 84);
    let cs1n = slot_name(CHARA_STR1D, 1);
    let ci2n = slot_name(CHARA_INT2D, 1);
    let csvn = slot_name(CSV_CONSTS, 29);

    for k in 0..65usize {
        let (name, writable) = match int1n[k] {
            Some((nm, code)) => (nm.to_string(), !code_is_const(code)),
            None => (format!("INT1_{k}"), k != 60),
        };
        defs.push(make_def(name, Storage::GInt1, k as u16, &[int1d[k]], writable));
    }
    for k in 0..7usize {
        let name = match str1n[k] {
            Some((nm, _)) => nm.to_string(),
            None => format!("STR1_{k}"),
        };
        defs.push(make_def(name, Storage::GStr1, k as u16, &[str1d[k]], true));
    }
    // 0 维系统字符串（SAVEDATA_TEXT）：每列 1 格，rank 0
    for &(name, code) in STR0D {
        defs.push(make_def(name, Storage::GStr0, 0, &[], !code_is_const(code)));
    }
    for k in 0..6usize {
        let name = match int2n[k] {
            Some((nm, _)) => nm.to_string(),
            None => format!("INT2_{k}"),
        };
        defs.push(make_def(name, Storage::GInt2, k as u16, &sizes.int2d[k], true));
    }
    for k in 0..2usize {
        let name = match int3n[k] {
            Some((nm, _)) => nm.to_string(),
            None => format!("INT3_{k}"),
        };
        defs.push(make_def(name, Storage::GInt3, k as u16, &sizes.int3d[k], true));
    }
    // 角色 0 维整数 / 字符串（每角色 1 格）
    for k in 0..2usize {
        let name = match ci0n[k] {
            Some((nm, _)) => nm.to_string(),
            None => format!("CINT0_{k}"),
        };
        defs.push(make_def(name, Storage::CInt0, k as u16, &[], true));
    }
    for k in 0..4usize {
        let name = match cs0n[k] {
            Some((nm, _)) => nm.to_string(),
            None => format!("CSTR0_{k}"),
        };
        defs.push(make_def(name, Storage::CStr0, k as u16, &[], true));
    }
    for k in 0..84usize {
        let name = match ci1n[k] {
            Some((nm, _)) => nm.to_string(),
            None => format!("CINT1_{k}"),
        };
        defs.push(make_def(name, Storage::CInt1, k as u16, &[cint1d[k]], true));
    }
    for k in 0..1usize {
        let name = match cs1n[k] {
            Some((nm, _)) => nm.to_string(),
            None => "CSTR1_0".to_string(),
        };
        defs.push(make_def(name, Storage::CStr1, k as u16, &[sizes.chara_str1d[k]], true));
    }
    for k in 0..1usize {
        let name = match ci2n[k] {
            Some((nm, _)) => nm.to_string(),
            None => "CINT2_0".to_string(),
        };
        defs.push(make_def(name, Storage::CInt2, k as u16, &sizes.chara_int2d[k], true));
    }
    for k in 0..29usize {
        let name = match csvn[k] {
            Some((nm, _)) => nm.to_string(),
            None => format!("CSV_{k}"),
        };
        defs.push(make_def(name, Storage::Csv, k as u16, &[sizes.max_data_list[k]], false));
    }
    // 标量浮点（4.981）：`RESULTF`（`Float0`，`SystemLayout.kt` FLOAT_SCALAR）。
    for &(name, code) in FLOAT_SCALAR {
        defs.push(make_def(
            name,
            Storage::Float0,
            code_low_index(code),
            &[],
            !code_is_const(code),
        ));
    }
    defs.push(make_def("FORBID_VAR", Storage::Forbid, 0, &[], false));
    defs
}

#[cfg(test)]
mod smoke {
    use super::*;

    #[test]
    fn generated_tables_have_expected_shapes() {
        assert_eq!(INT1D.len(), 55);
        assert_eq!(STR1D.len(), 5);
        assert_eq!(CSV_FILES.len(), 29);
        assert_eq!(KEYWORDS.len(), 42);
        assert_eq!(named_system_defs().len(), 161);
        assert_eq!(system_defs().len(), 204);
    }

    #[test]
    fn max_data_matches_golden_row_18() {
        // STAIN.CSV = 1000（VariableSizes.kt maxDataList 第 19 项）
        assert_eq!(MAX_DATA[18], 1000);
        assert_eq!(MAX_DATA[6], 1000); // ITEM.CSV → ITEMPRICE 长度
        assert_eq!(MAX_DATA[10], 20000); // STR.CSV → STR 长度
    }

    #[test]
    fn indexed_name_lookups_preserve_case_contract_and_pseudo_fallback() {
        // 关键词表要求规范大写（exec 侧既有契约），伪变量兼容历史大小写不敏感。
        assert!(lookup_keyword("ABL").is_some());
        assert!(lookup_keyword("abl").is_none());
        assert_eq!(lookup_pseudo("RAND"), Some(PseudoKind::Rand));
        assert_eq!(lookup_pseudo("rand"), Some(PseudoKind::Rand));
        assert_eq!(lookup_pseudo("NoSuchPseudo"), None);
        // 默认值槽位由生成表 code 推导，不再散落硬编码数字。
        let slot = |name: &str| code_low_index(crate::var_size::variable_code(name).unwrap()) as usize;
        let int1 = int1d_default();
        assert_eq!(int1[slot("FLAG")], 10000);
        assert_eq!(int1[slot("ITEMPRICE")], 1000);
        assert_eq!(int1[slot("RANDDATA")], 625);
        let str1 = str1d_default();
        assert_eq!(str1[slot("STR")], 20000);
        let cint1 = chara_int1d_default();
        assert_eq!(cint1[slot("TALENT")], 1000);
        assert_eq!(cint1[slot("CFLAG")], 1000);
        assert_eq!(cint1[slot("JUEL")], 200);
        assert_eq!(cint1[slot("GOTJUEL")], 200);
    }
}
