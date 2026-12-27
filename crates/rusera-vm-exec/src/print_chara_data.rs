//! W26-L4：`core/sem/PrintCharaData.kt` 等价移植（PRINT_ABL/TALENT/MARK/EXP/PALAM 角色数据字符串化）。
//!
//! 语义锚（Kotlin 源 `sem/PrintCharaData.kt`，C# 权威在 `reference/emuera-cs/`）：
//! - 四家族骨架：`sem/PrintCharaData.kt:43-81`；C# `VariableEvaluator.cs:1066-1140`
//!   （PRINT_ABL :1076-1091、PRINT_TALENT :1092-1106、PRINT_MARK :1107-1122、PRINT_EXP :1123-1137）。
//! - PRINT_PALAM 进度条：`sem/PrintCharaData.kt:105-137`；C# `VariableEvaluator.cs:1142-1199`。
//! - 越界文案：`sem/PrintCharaData.kt:24,147-151`；C# `VariableEvaluator.cs:1069-1072,1144-1147`
//!   （官方简中语言包 `Error.OoRCharaNum`）。
//!
//! 接线说明：Kotlin 侧经 `ExecContext.variables`（VariableStore）+ `registry.csvTable` 取数；
//! Rust 侧对应 `KernelExec.sys.store()`（`rusera-vm-store::VariableStore::read_int(name, &[..])`、
//! `active_chara_count()`）与系统 store 的 CSV 名字列族。本模块把**字符串化算法**收敛到窄 trait
//! [`CharaDataReader`]，exec 派发槽（opcode 74/78）注册与 store 适配器由接线步补上
//! （见交付报告「需组长接线」），避免在并行 lane 中改动共享的 `dispatch.rs`/`source.rs`。

#![forbid(unsafe_code)]

use rusera_vm_types::{CodeErrorKind, ErbError, ErbStr};

/// 角色数据读取面（Kotlin `ExecContext.variables` + `registry.csvTable` 的窄抽象）。
pub trait CharaDataReader {
    /// 注册角色数（Kotlin `ctx.variables.characters.count`）。
    fn char_count(&self) -> usize;
    /// 读角色/系统整数变量；`indices` 对应 Kotlin `readInt(name, longArrayOf(...))`
    /// （ABL 等为 `[target, element]`，PALAMLV 为 `[level]`）。
    fn read_int(&self, var: &str, indices: &[i64]) -> Result<i64, ErbError>;
    /// CSV 名字表第 `index` 项（Kotlin `registry.csvTable(table)[i]`；空串 = 空位）。
    fn csv_name(&self, table: &str, index: usize) -> Result<String, ErbError>;
    /// CSV 名字表长度（Kotlin `nameTable.size`）。
    fn csv_len(&self, table: &str) -> Result<usize, ErbError>;
    /// 变量元素尺寸（Kotlin `store.getLength(varName, 0)`，不含角色位置）。
    fn var_length(&self, var: &str) -> Result<usize, ErbError>;
}

/// PRINT_ABL / PRINT_TALENT / PRINT_MARK / PRINT_EXP 四家族。
/// 锚：`sem/PrintCharaData.kt:46-52`（FunctionCode 分派）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CharaDataFamily {
    /// PRINT_ABL：名字 + "LV" + 值 + 空格。
    Abl,
    /// PRINT_TALENT：名字外裹半角方括号，无分隔空格。
    Talent,
    /// PRINT_MARK：同 PRINT_ABL 形态。
    Mark,
    /// PRINT_EXP：名字 + 值 + 空格，无 LV 前缀。
    Exp,
}

/// 兼容旧公开导出的错误别名。角色数据显示链路统一返回明确的 [`ErbError::Code`]，
/// 保留别名只为不破坏既有 crate 公开导出面。
pub type CharaDataError = ErbError;

/// 格式化/读取失败统一落为脚本可见的 CodeEE（具体错误文案由上层保留）。
pub(crate) fn chara_data_code_error(message: impl Into<String>) -> ErbError {
    ErbError::Code {
        kind: CodeErrorKind::Other,
        message: ErbStr::from_str(&message.into()),
        line: -1,
    }
}

/// 官方简中越界文案（`sem/PrintCharaData.kt:24`；lang emuera-zhs.xml:312 Error.OoRCharaNum）。
pub const OOR_CHARA_MESSAGE: &str = "试图引用一个不存在的注册角色";

/// PRINT_PALAM 的固定档位数（C# `VariableEvaluator.cs:1142-1199` 固定遍历 0..99）。
pub(crate) const PALAM_SLOT_COUNT: i64 = 100;
/// PALAM 进度条固定格数（C# `:1178-1190` 每档恰 10 格）。
pub(crate) const PALAM_BAR_WIDTH: usize = 10;
/// 角色数据单行输出的预分配提示（不截断；仅避免首轮扩容）。
const DATA_LINE_PREALLOC: usize = 100;

fn check_target(reader: &dyn CharaDataReader, target: i64) -> Result<(), ErbError> {
    if target < 0 || target as usize >= reader.char_count() {
        return Err(chara_data_code_error(OOR_CHARA_MESSAGE));
    }
    Ok(())
}

/// 角色数据单条结构化项（名字非空且值非 0；`character_data_string` 与显示投影端口共用）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CharaDataEntry {
    pub name: String,
    pub value: i64,
}

impl CharaDataEntry {
    /// 按家族口径写入单行（`sem/PrintCharaData.kt:43-81`；C# `VariableEvaluator.cs:1066-1140`）。
    fn push_rendered(&self, out: &mut String, family: CharaDataFamily) {
        match family {
            CharaDataFamily::Talent => {
                // C# :1100-1103：[名字]
                out.push('[');
                out.push_str(&self.name);
                out.push(']');
            }
            CharaDataFamily::Exp => {
                // C# :1131-1134：名字 + 值 + 空格，无 LV。
                out.push_str(&self.name);
                out.push_str(&self.value.to_string());
                out.push(' ');
            }
            CharaDataFamily::Abl | CharaDataFamily::Mark => {
                // C# :1084-1088 / :1114-1118：名字 + "LV" + 值 + 空格。
                out.push_str(&self.name);
                out.push_str("LV");
                out.push_str(&self.value.to_string());
                out.push(' ');
            }
        }
    }

    /// 单个条目的展示文本（无行尾分隔空格；供结构化显示投影端口）。
    pub(crate) fn display(&self, family: CharaDataFamily) -> String {
        let mut out = String::new();
        match family {
            CharaDataFamily::Talent => {
                out.push('[');
                out.push_str(&self.name);
                out.push(']');
            }
            CharaDataFamily::Exp => {
                out.push_str(&self.name);
                out.push_str(&self.value.to_string());
            }
            CharaDataFamily::Abl | CharaDataFamily::Mark => {
                out.push_str(&self.name);
                out.push_str("LV");
                out.push_str(&self.value.to_string());
            }
        }
        out
    }
}

impl CharaDataFamily {
    fn columns(self) -> (&'static str, &'static str) {
        match self {
            CharaDataFamily::Abl => ("ABL", "ABL"),
            CharaDataFamily::Talent => ("TALENT", "TALENT"),
            CharaDataFamily::Mark => ("MARK", "MARK"),
            CharaDataFamily::Exp => ("EXP", "EXP"),
        }
    }
}

/// 单遍读取角色数据为结构化条目：值非 0 且名字非空才收录（C# `:1082`）。
///
/// 显示串与结构化投影共用这一次读取，避免 shell 侧为拼条目再读一遍仓储。
pub(crate) fn character_data_entries(
    reader: &dyn CharaDataReader,
    target: i64,
    family: CharaDataFamily,
) -> Result<Vec<CharaDataEntry>, ErbError> {
    check_target(reader, target)?;
    let (var_name, table_name) = family.columns();
    let bound = reader.var_length(var_name)?.min(reader.csv_len(table_name)?);
    let mut entries = Vec::new();
    for i in 0..bound {
        let value = reader.read_int(var_name, &[target, i as i64])?;
        let name = reader.csv_name(table_name, i)?;
        if value == 0 || name.is_empty() {
            continue;
        }
        entries.push(CharaDataEntry { name, value });
    }
    Ok(entries)
}

/// `GetCharacterDataString` 移植（PRINT_ABL/TALENT/MARK/EXP）。
/// 锚：`sem/PrintCharaData.kt:43-81`；C# `VariableEvaluator.cs:1066-1140`。
pub fn character_data_string(
    reader: &dyn CharaDataReader,
    target: i64,
    family: CharaDataFamily,
) -> Result<String, ErbError> {
    let entries = character_data_entries(reader, target, family)?;
    Ok(render_data_line(&entries, family))
}

/// 把结构化条目录成权威整行文本（与 `character_data_string` 同一渲染核，不重复读仓储）。
pub(crate) fn render_data_line(entries: &[CharaDataEntry], family: CharaDataFamily) -> String {
    let mut out = String::with_capacity(DATA_LINE_PREALLOC);
    for entry in entries {
        entry.push_rendered(&mut out, family);
    }
    out
}

/// PRINT_PALAM 单格的结构化产物：名字、`[进度条]`、右对齐宽 6 的数值文本。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CharaParamCell {
    pub name: String,
    pub bar: String,
    pub value_text: String,
}

impl CharaParamCell {
    /// 权威单元格文本：`名 + [进度条] + 数值(宽 6)`（C# `:1193-1198`）。
    pub(crate) fn render(&self) -> String {
        format!("{}{}{}", self.name, self.bar, self.value_text)
    }
}

/// `GetCharacterParamString` 的结构化核（PRINT_PALAM）；值 0 且名字空返回 `None`。
/// 锚：`sem/PrintCharaData.kt:105-137`；C# `VariableEvaluator.cs:1142-1199`。
pub(crate) fn character_param_cell(
    reader: &dyn CharaDataReader,
    target: i64,
    param_code: i64,
) -> Result<Option<CharaParamCell>, ErbError> {
    check_target(reader, target)?;
    let num = reader.read_int("PALAM", &[target, param_code])?; // C# :1148
    let param_index = usize::try_from(param_code).map_err(|_| {
        chara_data_code_error(format!("PRINT_PALAM 参数下标越界({param_code})"))
    })?;
    let text = reader.csv_name("PALAM", param_index)?; // C# :1150
    if num == 0 && text.is_empty() {
        return Ok(None); // C# :1151-1154
    }
    // 档位字符 cascade：未过 1 档 '-'，过 1 档 '='、2 档 '>'、3 档 '*'（C# :1159-1174）。
    let mut mark = '-';
    let mut threshold = reader.read_int("PALAMLV", &[1])?;
    if num >= threshold {
        mark = '=';
        threshold = reader.read_int("PALAMLV", &[2])?;
    }
    if num >= threshold {
        mark = '>';
        threshold = reader.read_int("PALAMLV", &[3])?;
    }
    if num >= threshold {
        mark = '*';
        threshold = reader.read_int("PALAMLV", &[4])?;
    }
    let mut bar = String::from("[");
    if threshold <= 0 || threshold <= num {
        // C# :1178-1180：阈值 <=0 或已达当前档 ⇒ 当前档字符 ×10。
        bar.extend(std::iter::repeat_n(mark, PALAM_BAR_WIDTH));
    } else if num <= 0 {
        // C# :1182-1184：值 <=0 ⇒ '.' ×10。
        bar.extend(std::iter::repeat_n('.', PALAM_BAR_WIDTH));
    } else {
        // C# :1186-1190：档字符 ×(值×10/阈值) + '.' 补齐 10 格。
        // 此分支保证 0 < num < threshold，比例必在 (0,10)；用 i128 计算中间积，
        // 避免 long 乘法回绕后转 usize 造成巨量填充（极端值下 C# 原式会溢出）。
        let filled = ((i128::from(num) * PALAM_BAR_WIDTH as i128 / i128::from(threshold)) as usize)
            .min(PALAM_BAR_WIDTH);
        bar.extend(std::iter::repeat_n(mark, filled));
        bar.extend(std::iter::repeat_n('.', PALAM_BAR_WIDTH - filled));
    }
    bar.push(']');
    // C# :1193-1198：不变文化、右对齐宽 6（ASCII 数字；Rust `{:>6}` 同口径补空格）。
    let value_text = format!("{num:>6}");
    Ok(Some(CharaParamCell {
        name: text,
        bar,
        value_text,
    }))
}

/// `GetCharacterParamString` 移植（PRINT_PALAM）。
/// 返回 `PALAM 名 + 进度条 + 数值(右对齐宽 6)`；值 0 且名字为空的项返回 `None`（调用方跳过）。
/// 锚：`sem/PrintCharaData.kt:105-137`；C# `VariableEvaluator.cs:1142-1199`。
pub fn character_param_string(
    reader: &dyn CharaDataReader,
    target: i64,
    param_code: i64,
) -> Result<Option<String>, ErbError> {
    Ok(character_param_cell(reader, target, param_code)?.map(|cell| cell.render()))
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    /// 测试用假读取面（Kotlin SemTestEnv 的精简等价）。
    struct FakeReader {
        char_count: usize,
        ints: HashMap<(String, Vec<i64>), i64>,
        csv: HashMap<String, Vec<String>>,
        lengths: HashMap<String, usize>,
        fault: Option<String>,
    }

    impl FakeReader {
        fn new(char_count: usize) -> Self {
            Self {
                char_count,
                ints: HashMap::new(),
                csv: HashMap::new(),
                lengths: HashMap::new(),
                fault: None,
            }
        }
        fn set_int(&mut self, var: &str, indices: &[i64], value: i64) {
            self.ints
                .insert((var.to_string(), indices.to_vec()), value);
        }
        fn set_csv(&mut self, table: &str, names: Vec<&str>) {
            self.csv
                .insert(table.to_string(), names.into_iter().map(str::to_string).collect());
        }
        fn set_len(&mut self, var: &str, len: usize) {
            self.lengths.insert(var.to_string(), len);
        }
        fn fail(&mut self, message: &str) {
            self.fault = Some(message.to_string());
        }
        fn injected_fault(&self) -> Result<(), ErbError> {
            match &self.fault {
                Some(message) => Err(chara_data_code_error(message.clone())),
                None => Ok(()),
            }
        }
    }

    impl CharaDataReader for FakeReader {
        fn char_count(&self) -> usize {
            self.char_count
        }
        fn read_int(&self, var: &str, indices: &[i64]) -> Result<i64, ErbError> {
            self.injected_fault()?;
            Ok(self
                .ints
                .get(&(var.to_string(), indices.to_vec()))
                .copied()
                .unwrap_or(0))
        }
        fn csv_name(&self, table: &str, index: usize) -> Result<String, ErbError> {
            self.injected_fault()?;
            Ok(self
                .csv
                .get(table)
                .and_then(|v| v.get(index))
                .cloned()
                .unwrap_or_default())
        }
        fn csv_len(&self, table: &str) -> Result<usize, ErbError> {
            self.injected_fault()?;
            Ok(self.csv.get(table).map(|v| v.len()).unwrap_or(0))
        }
        fn var_length(&self, var: &str) -> Result<usize, ErbError> {
            self.injected_fault()?;
            Ok(self.lengths.get(var).copied().unwrap_or(0))
        }
    }

    #[test]
    fn abl_skips_zero_and_empty_and_uses_lv_suffix() {
        let mut r = FakeReader::new(1);
        r.set_len("ABL", 3);
        r.set_csv("ABL", vec!["力", "", "知"]);
        r.set_int("ABL", &[0, 0], 10);
        r.set_int("ABL", &[0, 1], 99); // 名字空 ⇒ 跳过
        r.set_int("ABL", &[0, 2], 20);
        let out = character_data_string(&r, 0, CharaDataFamily::Abl).unwrap();
        assert_eq!(out, "力LV10 知LV20 ");
    }

    #[test]
    fn talent_wraps_brackets_exp_has_no_lv() {
        let mut r = FakeReader::new(1);
        r.set_len("TALENT", 2);
        r.set_csv("TALENT", vec!["剣", "魔"]);
        r.set_int("TALENT", &[0, 0], 3);
        r.set_int("TALENT", &[0, 1], 0);
        assert_eq!(
            character_data_string(&r, 0, CharaDataFamily::Talent).unwrap(),
            "[剣]"
        );

        let mut e = FakeReader::new(1);
        e.set_len("EXP", 2);
        e.set_csv("EXP", vec!["経験", ""]);
        e.set_int("EXP", &[0, 0], 1234);
        assert_eq!(
            character_data_string(&e, 0, CharaDataFamily::Exp).unwrap(),
            "経験1234 "
        );
    }

    #[test]
    fn palam_bar_cascade_padding_and_none() {
        let mut r = FakeReader::new(1);
        r.set_csv("PALAM", vec!["体力"]);
        r.set_int("PALAM", &[0, 0], 5);
        // PALAMLV 1..4 阈值：10/20/30/40。num=5 < 10 ⇒ '-' 档，阈值 10。
        r.set_int("PALAMLV", &[1], 10);
        r.set_int("PALAMLV", &[2], 20);
        r.set_int("PALAMLV", &[3], 30);
        r.set_int("PALAMLV", &[4], 40);
        let out = character_param_string(&r, 0, 0).unwrap().unwrap();
        // num=5 未过 1 档（阈值 10），mark='-'；else 分支左连续填充 5*10/10=5 个 '-'，
        // 余 5 格 '.'；数值右对齐宽 6。
        assert_eq!(out, "体力[-----.....]     5");

        // 达到 3 档（num=35 >= 30）⇒ '*'，阈值 40；35<40 ⇒ 35*10/40=8 个 '*'。
        r.set_int("PALAM", &[0, 0], 35);
        let out = character_param_string(&r, 0, 0).unwrap().unwrap();
        assert_eq!(out, "体力[********..]    35");

        // 值 0 且名字空 ⇒ None。
        let z = FakeReader::new(1);
        assert_eq!(character_param_string(&z, 0, 7).unwrap(), None);
    }

    #[test]
    fn palam_full_mark_at_top_tier_and_zero_threshold_quirk() {
        // 达顶档：num=40，阈值 10/20/30/40，级联到 mark='*'、threshold=40；
        // threshold<=num ⇒ '*' 满 10 格（C# :1178-1180）。
        let mut r = FakeReader::new(1);
        r.set_csv("PALAM", vec!["気力"]);
        r.set_int("PALAM", &[0, 0], 40);
        r.set_int("PALAMLV", &[1], 10);
        r.set_int("PALAMLV", &[2], 20);
        r.set_int("PALAMLV", &[3], 30);
        r.set_int("PALAMLV", &[4], 40);
        let out = character_param_string(&r, 0, 0).unwrap().unwrap();
        assert_eq!(out, "気力[**********]    40");

        // 怪癖：PALAMLV 全 0 时级联仍把 mark 推到 '*'，threshold<=0 分支满格 '*'。
        let mut z = FakeReader::new(1);
        z.set_csv("PALAM", vec!["気力"]);
        z.set_int("PALAM", &[0, 0], 1);
        z.set_int("PALAMLV", &[1], 0);
        let out = character_param_string(&z, 0, 0).unwrap().unwrap();
        assert!(out.contains("[**********]"));
    }

    #[test]
    fn palam_bar_large_values_do_not_overflow_or_underfill() {
        let mut r = FakeReader::new(1);
        r.set_csv("PALAM", vec!["極"]);
        r.set_int("PALAM", &[0, 0], i64::MAX - 1);
        r.set_int("PALAMLV", &[1], i64::MAX);
        let out = character_param_string(&r, 0, 0).unwrap().unwrap();
        assert_eq!(out, "極[---------.]9223372036854775806");
    }

    #[test]
    fn out_of_range_target_errors_with_official_message() {
        let r = FakeReader::new(2);
        let err = character_data_string(&r, 3, CharaDataFamily::Abl).unwrap_err();
        assert!(matches!(err, ErbError::Code { ref message, .. } if message.to_string() == OOR_CHARA_MESSAGE));
        let err2 = character_param_string(&r, -1, 0).unwrap_err();
        assert!(matches!(err2, ErbError::Code { ref message, .. } if message.to_string() == OOR_CHARA_MESSAGE));
    }

    #[test]
    fn reader_faults_propagate_as_code_error_in_both_formatters() {
        let mut r = FakeReader::new(1);
        r.set_len("ABL", 1);
        r.set_csv("ABL", vec!["力"]);
        r.fail("底层仓储读取故障");
        for err in [
            character_data_string(&r, 0, CharaDataFamily::Abl).unwrap_err(),
            character_param_string(&r, 0, 0).unwrap_err(),
        ] {
            match err {
                ErbError::Code { message, .. } => {
                    assert!(message.to_string().contains("底层仓储读取故障"));
                }
                other => panic!("expected CodeEE, got {other:?}"),
            }
        }
    }
}
