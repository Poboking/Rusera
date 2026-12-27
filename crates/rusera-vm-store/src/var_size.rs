//! 变量尺寸配置（`VariableSizes.kt` + `VariableSizeLoader.kt` 的纯逻辑移植）。
//!
//! 锚：
//! - `core-vm/src/jvmMain/kotlin/com/rusera/port/core/vars/VariableSizes.kt`（99-157 出厂表，
//!   167-195 名字解析，202-298 `applySize` 写入 switch，308-413 联动与 CDFLAG/PALAM 专例）
//! - `core-vm/src/jvmMain/kotlin/com/rusera/port/core/data/csv/VariableSizeLoader.kt:55-222`
//!   （文件装载、逐行 `changeOne`、维度/上下限校验、告警文案）
//! - `ConstantData.cs:262-307`（`loadVariableSizeData`）、`:309-551`（`changeVariableSizeData`）、
//!   `:553-670`（`decideActualArraySize`）
//!
//! 纯逻辑：不读文件、不依赖 runtime；磁盘装载在 `rusera-vm-runtime` 的 `var_size.rs` 完成。
//! 与 Kotlin 的有意差异沿用 Kotlin KDoc：2D/3D 总元素乘积按 Long 精确判（不复刻 int 回绕）；
//! CDFLAG 冲突告警后保留 CDFLAG 侧（不抛 CodeEE，见 `decideActualArraySize`）。

use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

use crate::layout::{
    chara_int1d_default, code_dimension, code_low_index, csv_slot, int1d_default, str1d_default,
    CHARA_INT2D_DIMS, FLOAT_DEFAULT_SIZE, INT2D_DIMS, INT3D_DIMS, MAX_DATA,
};
use crate::layout_generated::{
    CHARA_INT0D, CHARA_INT1D, CHARA_INT2D, CHARA_STR0D, CHARA_STR1D, CSV_CONSTS, FLOAT_SCALAR,
    GAMEBASE_INT, GAMEBASE_STR, INT1D, INT2D, INT3D, LOCAL_FLOAT, LOCAL_INT, LOCAL_STR, PSEUDO,
    STR0D, STR1D, VC_CALC, VC_CAN_FORBID, VC_CHARACTER_DATA, VC_LOCAL_FLAG, VC_STRING,
};

/// 1D 单维上限（`VariableSizeLoader.kt:51`）。
const MAX_DIM: i32 = 1_000_000;
/// 2D 总元素上限。
const MAX_2D_ELEMENTS: i64 = 1_000_000;
/// 3D 总元素上限。
const MAX_3D_ELEMENTS: i64 = 10_000_000;

#[derive(Clone, Copy)]
enum CoupleBank {
    Int1,
    Str1,
    CharaInt1,
    CharaStr1,
}

/// 变量尺寸表（`VariableSizes.kt:97-157`）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VariableSizes {
    pub int1d: [u32; 65],
    pub str1d: [u32; 7],
    pub int2d: [[u32; 2]; 6],
    pub int3d: [[u32; 3]; 2],
    pub chara_int1d: [u32; 84],
    pub chara_str1d: [u32; 1],
    pub chara_int2d: [[u32; 2]; 1],
    pub float1d: [u32; 2],
    pub max_data_list: [u32; 29],
    /// 已改尺寸的 code（`changedCodes`，`VariableSizes.kt:426`；`decideActualArraySize` 末尾清空）。
    changed: HashSet<u32>,
}

impl Default for VariableSizes {
    fn default() -> Self {
        Self {
            int1d: int1d_default(),
            str1d: str1d_default(),
            int2d: [INT2D_DIMS; 6],
            int3d: [INT3D_DIMS; 2],
            chara_int1d: chara_int1d_default(),
            chara_str1d: [100; 1],
            chara_int2d: [CHARA_INT2D_DIMS; 1],
            float1d: [FLOAT_DEFAULT_SIZE; 2],
            max_data_list: MAX_DATA,
            changed: HashSet::new(),
        }
    }
}

/// 把一张表的 `(name, code)` 对喂给 f，按 `layoutPairs` 顺序（`VariableSizes.kt:428-447`）。
fn for_each_layout_pair(mut f: impl FnMut(&'static str, u32)) {
    for &(n, c) in INT1D {
        f(n, c);
    }
    for &(n, c) in STR1D {
        f(n, c);
    }
    for &(n, c) in STR0D {
        f(n, c);
    }
    for &(n, c) in INT2D {
        f(n, c);
    }
    for &(n, c) in INT3D {
        f(n, c);
    }
    for &(n, c) in CHARA_INT0D {
        f(n, c);
    }
    for &(n, c) in CHARA_STR0D {
        f(n, c);
    }
    for &(n, c) in CHARA_INT1D {
        f(n, c);
    }
    for &(n, c) in CHARA_STR1D {
        f(n, c);
    }
    for &(n, c) in CHARA_INT2D {
        f(n, c);
    }
    for &(n, c) in LOCAL_INT {
        f(n, c);
    }
    for &(n, c) in LOCAL_STR {
        f(n, c);
    }
    for &(n, c) in LOCAL_FLOAT {
        f(n, c);
    }
    for &(n, c) in FLOAT_SCALAR {
        f(n, c);
    }
    for &(n, c) in CSV_CONSTS {
        f(n, c);
    }
    for &(n, c, _) in PSEUDO {
        f(n, c);
    }
    for &(n, c) in GAMEBASE_STR {
        f(n, c);
    }
    for &(n, c) in GAMEBASE_INT {
        f(n, c);
    }
}

/// `layoutPairs` 的只读索引：名字/ code 查找均为 O(1)，只构建一次；不参与存档与输出顺序。
struct LayoutIndex {
    /// 同名后项覆盖前项（对齐 Kotlin `toMap()`）。
    by_name: HashMap<&'static str, u32>,
    /// 同 code 保留首个注册名（对齐旧 `found.is_none()` 扫描）。
    by_code: HashMap<u32, &'static str>,
}

fn layout_index() -> &'static LayoutIndex {
    static INDEX: OnceLock<LayoutIndex> = OnceLock::new();
    INDEX.get_or_init(|| {
        let mut by_name: HashMap<&'static str, u32> = HashMap::new();
        let mut by_code: HashMap<u32, &'static str> = HashMap::new();
        for_each_layout_pair(|name, code| {
            by_name.insert(name, code);
            by_code.entry(code).or_insert(name);
        });
        LayoutIndex { by_name, by_code }
    })
}

/// `VariableSizes.variableCode`：名字 → code（`toMap`，后项覆盖前项）。
pub fn variable_code(name: &str) -> Option<u32> {
    layout_index().by_name.get(name).copied()
}

/// 布局内建名必有 code；缺失属于生成表与代码不一致的硬错误。
fn code_of(name: &str) -> u32 {
    variable_code(name).unwrap_or_else(|| panic!("layout_generated 缺少变量 {name}"))
}

fn slot_of(name: &str) -> usize {
    code_low_index(code_of(name)) as usize
}

/// `VariableSizes.codeName`：code → 首个注册名；未知回退 `0x<hex>`。
pub fn code_name(code: u32) -> String {
    match layout_index().by_code.get(&code) {
        Some(name) => (*name).to_string(),
        None => format!("0x{code:x}"),
    }
}

fn is_array(code: u32) -> bool {
    code_dimension(code) != 0
}

fn is_local(code: u32) -> bool {
    (code & VC_LOCAL_FLAG) == VC_LOCAL_FLAG
}

fn is_calc(code: u32) -> bool {
    (code & VC_CALC) == VC_CALC
}

fn can_forbid(code: u32) -> bool {
    (code & VC_CAN_FORBID) == VC_CAN_FORBID
}

fn is_character(code: u32) -> bool {
    (code & VC_CHARACTER_DATA) == VC_CHARACTER_DATA
}

fn is_string(code: u32) -> bool {
    (code & VC_STRING) == VC_STRING
}

fn is_float(code: u32) -> bool {
    code == code_of("LOCALF") || code == code_of("ARGF") || code == code_of("RESULTF")
}

fn is_csv_name_code(code: u32) -> bool {
    CSV_CONSTS.iter().any(|&(_, c)| c == code)
}

fn join_x(dims: &[i32]) -> String {
    dims.iter()
        .map(|d| d.to_string())
        .collect::<Vec<_>>()
        .join(" x ")
}

impl VariableSizes {
    /// 写入一条尺寸（`VariableSizes.kt:237-298`）。`false` = 此前已改过该 code。
    pub fn apply_size(&mut self, code: u32, dims: &[i32]) -> Result<bool, String> {
        if is_calc(code) || code == code_of("RANDDATA") {
            return Err(format!("该变量尺寸不可修改：{}", code_name(code)));
        }
        let low = code_low_index(code) as usize;
        let dim = code_dimension(code) as usize;
        if dim == 0 || dims.len() != dim {
            return Err(format!(
                "变量 {} 需要 {} 维尺寸，实际 {} 个",
                code_name(code),
                dim,
                dims.len()
            ));
        }
        if dims.iter().any(|&d| d < 0) {
            return Err(format!("数组长度不能为负数（{}）", join_x(dims)));
        }
        if dims.iter().any(|&d| d == 0) && !(can_forbid(code) && dims.iter().all(|&d| d == 0)) {
            return Err(format!("数组长度必须为正数（{}）", join_x(dims)));
        }
        let d0 = dims[0] as u32;
        if is_float(code) {
            if low >= self.float1d.len() {
                return Err(format!("变量 {} 槽位越界", code_name(code)));
            }
            self.float1d[low] = d0;
        } else if code == code_of("ITEMPRICE") || code == code_of("ITEMNAME") {
            self.int1d[slot_of("ITEMPRICE")] = d0;
            self.max_data_list[csv_slot("ITEM.CSV")] = d0;
        } else if code == code_of("STR") {
            self.str1d[slot_of("STR")] = d0;
            self.max_data_list[csv_slot("STR.CSV")] = d0;
        } else if is_csv_name_code(code) {
            let Some(slot) = self.max_data_list.get_mut(low) else {
                return Err(format!("变量 {} 槽位越界", code_name(code)));
            };
            *slot = d0;
        } else if is_character(code) {
            match dim {
                1 => {
                    if is_string(code) {
                        if low >= self.chara_str1d.len() {
                            return Err(format!("变量 {} 槽位越界", code_name(code)));
                        }
                        self.chara_str1d[low] = d0;
                    } else {
                        if low >= self.chara_int1d.len() {
                            return Err(format!("变量 {} 槽位越界", code_name(code)));
                        }
                        self.chara_int1d[low] = d0;
                    }
                }
                2 => {
                    if low >= self.chara_int2d.len() {
                        return Err(format!("变量 {} 槽位越界", code_name(code)));
                    }
                    self.chara_int2d[low] = [d0, dims[1] as u32];
                }
                _ => return Err(format!("不支持的角色变量维度：{}", code_name(code))),
            }
        } else {
            match dim {
                1 => {
                    if is_string(code) {
                        if low >= self.str1d.len() {
                            return Err(format!("变量 {} 槽位越界", code_name(code)));
                        }
                        self.str1d[low] = d0;
                    } else {
                        if low >= self.int1d.len() {
                            return Err(format!("变量 {} 槽位越界", code_name(code)));
                        }
                        self.int1d[low] = d0;
                    }
                }
                2 => {
                    if is_string(code) {
                        return Err(format!("不支持的系统字符串 2 维变量：{}", code_name(code)));
                    }
                    if low >= self.int2d.len() {
                        return Err(format!("变量 {} 槽位越界", code_name(code)));
                    }
                    self.int2d[low] = [d0, dims[1] as u32];
                }
                _ => {
                    if is_string(code) {
                        return Err(format!("不支持的系统字符串 3 维变量：{}", code_name(code)));
                    }
                    if low >= self.int3d.len() {
                        return Err(format!("变量 {} 槽位越界", code_name(code)));
                    }
                    self.int3d[low] = [d0, dims[1] as u32, dims[2] as u32];
                }
            }
        }
        Ok(self.changed.insert(code))
    }

    /// 单行 `changeVariableSizeData`（`VariableSizeLoader.kt:73-206`）。
    pub fn change_one(&mut self, raw: &str, warnings: &mut Vec<String>) {
        let cols: Vec<&str> = raw.split(',').collect();
        if cols.len() < 2 {
            warnings.push(format!("VariableSize.csv: 列数不足，已跳过（{raw}）"));
            return;
        }
        let name = cols[0].trim();
        let Some(code) = variable_code(name) else {
            warnings.push(format!(
                "VariableSize.csv: 未知或不可改尺寸的变量（{name}）"
            ));
            return;
        };
        if !is_array(code) {
            warnings.push(format!("VariableSize.csv: 0 维变量不可改尺寸（{name}）"));
            return;
        }
        if is_calc(code) || code == code_of("RANDDATA") {
            warnings.push(format!("VariableSize.csv: 该变量尺寸不可修改（{name}）"));
            return;
        }
        let Some(first) = cols[1].trim().parse::<i32>().ok() else {
            warnings.push(format!("VariableSize.csv: 尺寸非整数，已跳过（{raw}）"));
            return;
        };
        if first <= 0 {
            if first == 0 {
                warnings.push(format!(
                    "VariableSize.csv: 数组长度无法为 0（禁用该变量请将长度设置为负值），已跳过（{raw}）"
                ));
                return;
            }
            if !can_forbid(code) {
                warnings.push(format!(
                    "VariableSize.csv: 该变量不可禁用，数组长度不能为负，已跳过（{raw}）"
                ));
                return;
            }
            warn_ignored_extra_dims(&cols, 2, "1", warnings);
            let dims = vec![0i32; code_dimension(code) as usize];
            self.apply_csv_size(code, &dims, name, warnings);
            return;
        }
        let dims: Vec<i32> = match code_dimension(code) {
            1 => {
                warn_ignored_extra_dims(&cols, 2, "1", warnings);
                if !is_local(code) && first < 100 {
                    warnings.push(format!(
                        "VariableSize.csv: 内部变量尺寸不能小于 100，已跳过（{raw}）"
                    ));
                    return;
                }
                if first > MAX_DIM {
                    warnings.push(format!(
                        "VariableSize.csv: 1 维变量尺寸不能超过 {MAX_DIM}，已跳过（{raw}）"
                    ));
                    return;
                }
                vec![first]
            }
            2 => {
                if cols.len() < 3 {
                    warnings.push(format!(
                        "VariableSize.csv: 2 维变量缺少第 2 个尺寸，已跳过（{raw}）"
                    ));
                    return;
                }
                warn_ignored_extra_dims(&cols, 3, "2", warnings);
                let Some(second) = cols[2].trim().parse::<i32>().ok() else {
                    warnings.push(format!(
                        "VariableSize.csv: 第 2 个尺寸非整数，已跳过（{raw}）"
                    ));
                    return;
                };
                if first < 1 || second < 1 {
                    warnings.push(format!(
                        "VariableSize.csv: 2 维尺寸不能小于 1，已跳过（{raw}）"
                    ));
                    return;
                }
                if first > MAX_DIM || second > MAX_DIM {
                    warnings.push(format!(
                        "VariableSize.csv: 2 维单维尺寸不能超过 {MAX_DIM}，已跳过（{raw}）"
                    ));
                    return;
                }
                if first as i64 * second as i64 > MAX_2D_ELEMENTS {
                    warnings.push(format!(
                        "VariableSize.csv: 2 维总元素不能超过 {MAX_2D_ELEMENTS}，已跳过（{raw}）"
                    ));
                    return;
                }
                vec![first, second]
            }
            _ => {
                if cols.len() < 4 {
                    warnings.push(format!(
                        "VariableSize.csv: 3 维变量缺少第 3 个尺寸，已跳过（{raw}）"
                    ));
                    return;
                }
                warn_ignored_extra_dims(&cols, 4, "3", warnings);
                let Some(second) = cols[2].trim().parse::<i32>().ok() else {
                    warnings.push(format!(
                        "VariableSize.csv: 第 2 个尺寸非整数，已跳过（{raw}）"
                    ));
                    return;
                };
                let Some(third) = cols[3].trim().parse::<i32>().ok() else {
                    warnings.push(format!(
                        "VariableSize.csv: 第 3 个尺寸非整数，已跳过（{raw}）"
                    ));
                    return;
                };
                if first < 1 || second < 1 || third < 1 {
                    warnings.push(format!(
                        "VariableSize.csv: 3 维尺寸不能小于 1，已跳过（{raw}）"
                    ));
                    return;
                }
                if first > MAX_DIM || second > MAX_DIM || third > MAX_DIM {
                    warnings.push(format!(
                        "VariableSize.csv: 3 维单维尺寸不能超过 {MAX_DIM}，已跳过（{raw}）"
                    ));
                    return;
                }
                if first as i64 * second as i64 * third as i64 > MAX_3D_ELEMENTS {
                    warnings.push(format!(
                        "VariableSize.csv: 3 维总元素不能超过 {MAX_3D_ELEMENTS}，已跳过（{raw}）"
                    ));
                    return;
                }
                vec![first, second, third]
            }
        };
        self.apply_csv_size(code, &dims, name, warnings);
    }

    fn apply_csv_size(&mut self, code: u32, dims: &[i32], name: &str, warnings: &mut Vec<String>) {
        match self.apply_size(code, dims) {
            Ok(true) => {}
            Ok(false) => warnings.push(format!(
                "VariableSize.csv: 变量尺寸重复定义（{name}），以最后一次为准"
            )),
            Err(error) => warnings.push(format!(
                "VariableSize.csv: 变量 {name} 尺寸应用失败：{error}，已忽略该行"
            )),
        }
    }

    /// 全部行装载完后调用一次（`VariableSizes.kt:308-413`）。
    pub fn decide_actual_array_size(&mut self, warnings: &mut Vec<String>) {
        // 23 条主数组↔名字表联动（`VariableSizes.kt:472-496`，顺序照抄）。
        let couplings: [(&str, &str, u8); 23] = [
            ("ABL", "ABLNAME", 1),
            ("TALENT", "TALENTNAME", 1),
            ("EXP", "EXPNAME", 1),
            ("MARK", "MARKNAME", 1),
            ("BASE", "BASENAME", 1),
            ("SOURCE", "SOURCENAME", 1),
            ("EX", "EXNAME", 1),
            ("EQUIP", "EQUIPNAME", 1),
            ("TEQUIP", "TEQUIPNAME", 1),
            ("FLAG", "FLAGNAME", 0),
            ("TFLAG", "TFLAGNAME", 0),
            ("CFLAG", "CFLAGNAME", 1),
            ("TCVAR", "TCVARNAME", 1),
            ("CSTR", "CSTRNAME", 2),
            ("STAIN", "STAINNAME", 1),
            ("STR", "STRNAME", 3),
            ("TSTR", "TSTRNAME", 3),
            ("SAVESTR", "SAVESTRNAME", 3),
            ("GLOBAL", "GLOBALNAME", 0),
            ("GLOBALS", "GLOBALSNAME", 3),
            ("DAY", "DAYNAME", 0),
            ("TIME", "TIMENAME", 0),
            ("MONEY", "MONEYNAME", 0),
        ];
        for (main_name, name_name, kind) in couplings {
            let main = variable_code(main_name).expect("主数组名存在");
            let name = variable_code(name_name).expect("名字表名存在");
            match kind {
                0 => self.couple_1d(main, name, CoupleBank::Int1, warnings),
                1 => self.couple_1d(main, name, CoupleBank::CharaInt1, warnings),
                2 => self.couple_1d(main, name, CoupleBank::CharaStr1, warnings),
                _ => self.couple_1d(main, name, CoupleBank::Str1, warnings),
            }
        }
        self.decide_palam_juel(warnings);
        self.decide_cdflag(warnings);
        self.changed.clear();
    }

    fn couple_bank_value(&self, bank: CoupleBank, slot: usize) -> u32 {
        match bank {
            CoupleBank::Int1 => self.int1d[slot],
            CoupleBank::Str1 => self.str1d[slot],
            CoupleBank::CharaInt1 => self.chara_int1d[slot],
            CoupleBank::CharaStr1 => self.chara_str1d[slot],
        }
    }

    /// 主数组↔名字表联动单源（`VariableSizes.kt:472-496`）；四类数组仅取值银行不同。
    fn couple_1d(&mut self, main: u32, name: u32, bank: CoupleBank, warnings: &mut Vec<String>) {
        let name_slot = code_low_index(name) as usize;
        let main_slot = code_low_index(main) as usize;
        let main_changed = self.changed.contains(&main);
        let name_changed = self.changed.contains(&name);
        let main_len = self.couple_bank_value(bank, main_slot);
        let set_main = |this: &mut Self, value: u32| match bank {
            CoupleBank::Int1 => this.int1d[main_slot] = value,
            CoupleBank::Str1 => this.str1d[main_slot] = value,
            CoupleBank::CharaInt1 => this.chara_int1d[main_slot] = value,
            CoupleBank::CharaStr1 => this.chara_str1d[main_slot] = value,
        };
        if main_changed && name_changed {
            let name_len = self.max_data_list[name_slot];
            if main_len != name_len {
                let max = main_len.max(name_len);
                set_main(self, max);
                self.max_data_list[name_slot] = max;
                if main_len == 0 || name_len == 0 {
                    warnings.push(format!(
                        "VariableSize.csv: {} 与 {} 有一侧尺寸为 0（禁用），已同时取 {}",
                        code_name(main),
                        code_name(name),
                        max
                    ));
                } else {
                    warnings.push(format!(
                        "VariableSize.csv: 主数组与名字表尺寸不一致（{}={} / {}={}），已同时取最大值 {}",
                        code_name(main),
                        main_len,
                        code_name(name),
                        name_len,
                        max
                    ));
                }
            }
        } else if name_changed {
            let value = self.max_data_list[name_slot];
            set_main(self, value);
        } else if main_changed {
            self.max_data_list[name_slot] = main_len;
        }
    }

    fn decide_palam_juel(&mut self, warnings: &mut Vec<String>) {
        let palam = code_of("PALAM");
        let juel = code_of("JUEL");
        let palam_name = code_of("PALAMNAME");
        let palam_slot = slot_of("PALAM");
        let juel_slot = slot_of("JUEL");
        let palam_name_slot = slot_of("PALAMNAME");
        if self.changed.contains(&palam) || self.changed.contains(&juel) {
            let max = self.chara_int1d[palam_slot].max(self.chara_int1d[juel_slot]);
            if self.changed.contains(&palam_name) {
                if self.max_data_list[palam_name_slot] != max {
                    let merged = self.max_data_list[palam_name_slot].max(max);
                    self.max_data_list[palam_name_slot] = merged;
                    if self.chara_int1d[palam_slot] == max {
                        self.chara_int1d[palam_slot] = merged;
                    }
                    if self.chara_int1d[juel_slot] == max {
                        self.chara_int1d[juel_slot] = merged;
                    }
                    warnings.push(format!(
                        "VariableSize.csv: PALAM/JUEL 与 PALAMNAME 尺寸不一致，已同时取最大值 {}",
                        merged
                    ));
                }
            } else {
                self.max_data_list[palam_name_slot] = max;
            }
        } else if self.changed.contains(&palam_name) {
            self.chara_int1d[palam_slot] = self.max_data_list[palam_name_slot];
            if self.max_data_list[palam_name_slot] < self.chara_int1d[juel_slot] {
                warnings.push(format!(
                    "VariableSize.csv: PALAMNAME 小于 JUEL，PALAMNAME 已提升到 {}",
                    self.chara_int1d[juel_slot]
                ));
                self.max_data_list[palam_name_slot] = self.chara_int1d[juel_slot];
            }
        }
    }

    fn decide_cdflag(&mut self, warnings: &mut Vec<String>) {
        let cdflag = code_of("CDFLAG");
        let name1 = code_of("CDFLAGNAME1");
        let name2 = code_of("CDFLAGNAME2");
        let main_slot = slot_of("CDFLAG");
        let name1_slot = slot_of("CDFLAGNAME1");
        let name2_slot = slot_of("CDFLAGNAME2");
        let names_changed = self.changed.contains(&name1) || self.changed.contains(&name2);
        let main_changed = self.changed.contains(&cdflag);
        let width = self.chara_int2d[main_slot][0] as usize;
        let height = self.chara_int2d[main_slot][1] as usize;
        let names = (
            self.max_data_list[name1_slot] as usize,
            self.max_data_list[name2_slot] as usize,
        );
        if main_changed && names_changed {
            if width != names.0 || height != names.1 {
                warnings.push(format!(
                    "VariableSize.csv: CDFLAG 的 2 维尺寸（{} x {}）与 CDFLAGNAME1/2（{} x {}）不一致；C# 在此抛 CodeEE，本移植告警后保留 CDFLAG 侧",
                    width, height, names.0, names.1
                ));
            }
        } else if names_changed {
            let w = names.0;
            let h = names.1;
            if (w as u64) * (h as u64) > 1_000_000 {
                warnings.push(format!(
                    "VariableSize.csv: CDFLAG 元素数超过 1000000（{} x {}）",
                    w, h
                ));
            } else {
                self.chara_int2d[main_slot] = [w as u32, h as u32];
            }
        } else if main_changed {
            self.max_data_list[name1_slot] = width as u32;
            self.max_data_list[name2_slot] = height as u32;
        }
    }

    /// 已改尺寸变量 code 的只读快照（`VariableSizes.kt:420`）。
    pub fn changed(&self) -> &HashSet<u32> {
        &self.changed
    }
}

/// 多余尺寸告警（`VariableSizeLoader.kt:212-222`）。
fn warn_ignored_extra_dims(cols: &[&str], index: usize, dim: &str, warnings: &mut Vec<String>) {
    if cols.len() <= index {
        return;
    }
    let extra = cols[index].trim();
    if extra.is_empty() || !extra.as_bytes().first().is_some_and(|b| b.is_ascii_digit()) {
        return;
    }
    warnings.push(format!(
        "VariableSize.csv: 忽略第 {} 个及之后的尺寸（按 {} 维变量解析）",
        index + 1,
        dim
    ));
}

#[cfg(test)]
mod regression_tests {
    use super::*;

    #[test]
    fn csv_size_apply_error_is_logged_and_does_not_mark_changed() {
        let mut sizes = VariableSizes::default();
        let flag = variable_code("FLAG").expect("FLAG code");
        let mut warnings = Vec::new();
        // change_one 两个最终提交分支都走 apply_csv_size；直接喂不合法维数触发真实 apply_size Err。
        sizes.apply_csv_size(flag, &[], "FLAG", &mut warnings);
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(warnings[0].contains("FLAG") && warnings[0].contains("尺寸应用失败"), "{warnings:?}");
        assert!(warnings[0].contains("需要 1 维尺寸"), "保留 apply_size 原始 Err 诊断: {warnings:?}");
        assert!(!sizes.changed.contains(&flag), "失败行不得登记为已改尺寸");
    }

    #[test]
    fn layout_index_matches_generated_codes_and_derived_slots() {
        // 索引化后的名字/code 查询语义与原线性扫描一致：精确、区分大小写、首注册名优先。
        for (name, code) in [
            ("ITEMPRICE", 21_692_476u32),
            ("ITEMNAME", 1_078_788_102),
            ("STR", 851_969),
            ("RANDDATA", 285_868_096),
            ("LOCALF", 50_921_472),
            ("ARGF", 50_921_473),
            ("RESULTF", 16_777_217),
        ] {
            assert_eq!(variable_code(name), Some(code), "{name}");
            assert_eq!(code_name(code), name);
        }
        assert_eq!(variable_code("flag"), None);
        assert_eq!(code_name(0xdead_beef), "0xdeadbeef");
        // 原先 maxDataList/PALAM/CDFLAG 的裸槽号，现在由生成 code 的低 16 位推导。
        for (name, slot) in [
            ("ITEMPRICE", 60usize),
            ("ITEMNAME", 6),
            ("STR", 1),
            ("RESULTF", 1),
            ("PALAM", 6),
            ("JUEL", 10),
            ("PALAMNAME", 3),
            ("CDFLAG", 0),
            ("CDFLAGNAME1", 19),
            ("CDFLAGNAME2", 20),
        ] {
            assert_eq!(slot_of(name), slot, "{name}");
        }
        assert_eq!(csv_slot("ITEM.CSV"), 6);
        assert_eq!(csv_slot("STR.CSV"), 10);
        assert_eq!(csv_slot("CDFLAG1.CSV"), 19);
        assert_eq!(csv_slot("CDFLAG2.CSV"), 20);
    }
}
