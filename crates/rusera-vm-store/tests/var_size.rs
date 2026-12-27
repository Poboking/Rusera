//! W10-ITEM：`VariableSize.csv` 装载纯逻辑定向回归。
//!
//! 锚：`VariableSizes.kt`（99-157 出厂表、237-298 `applySize`、308-413 联动）、
//! `VariableSizeLoader.kt`（55-222 `load`/`changeOne`/`warnIgnoredExtraDims`）。
//! 真实语料夹具 `tests/data/variable_size_realturn.csv` = realturn 游戏根
//! `CSV/VariableSize.csv` 原样副本（138 行，102 条启用行）。

use rusera_vm_store::layout::{named_system_defs, system_defs_with_sizes, INT2D_DIMS, INT3D_DIMS};
use rusera_vm_store::var_size::{code_name, variable_code, VariableSizes};
use rusera_vm_store::{Storage, VariableStore};

const REALTURN_VARIABLE_SIZE: &str = include_str!("data/variable_size_realturn.csv");

/// 与 `CsvLoader.readEnabledLines` 同口径地取启用行（本夹具无 `{`/`}` 续行、无 BOM 问题）。
fn enabled_lines(text: &str) -> Vec<String> {
    text.trim_start_matches('\u{feff}')
        .lines()
        .map(|l| l.trim_start_matches([' ', '\t']))
        .filter(|l| !l.is_empty() && !l.starts_with(';'))
        .map(str::to_string)
        .collect()
}

fn load_text(text: &str) -> (VariableSizes, Vec<String>) {
    let mut sizes = VariableSizes::default();
    let mut warnings = Vec::new();
    let lines = enabled_lines(text);
    for raw in &lines {
        sizes.change_one(raw, &mut warnings);
    }
    sizes.decide_actual_array_size(&mut warnings);
    (sizes, warnings)
}

fn apply_lines<'a>(lines: impl IntoIterator<Item = &'a str>) -> (VariableSizes, Vec<String>) {
    let mut sizes = VariableSizes::default();
    let mut warnings = Vec::new();
    for raw in lines {
        sizes.change_one(raw, &mut warnings);
    }
    sizes.decide_actual_array_size(&mut warnings);
    (sizes, warnings)
}

#[test]
fn defaults_match_factory_table() {
    let s = VariableSizes::default();
    assert_eq!(s.int1d[3], 10000); // FLAG
    assert_eq!(s.int1d[60], 1000); // ITEMPRICE
    assert_eq!(s.int1d[64], 625); // RANDDATA
    assert_eq!(s.str1d[1], 20000); // STR
    assert_eq!(s.chara_int1d[3], 1000); // TALENT
    assert_eq!(s.chara_int1d[9], 1000); // CFLAG
    assert_eq!(s.chara_int1d[10], 200); // JUEL
    assert_eq!(s.chara_int1d[15], 200); // GOTJUEL
    assert_eq!(s.max_data_list[6], 1000); // ITEMNAME
    assert_eq!(s.float1d, [10, 10]); // LOCALF/ARGF
    assert_eq!(s.int2d, [INT2D_DIMS; 6]);
    assert_eq!(s.int3d, [INT3D_DIMS; 2]);
    assert!(s.changed().is_empty());
}

#[test]
fn realturn_csv_all_rows_apply_and_itemname_is_1200() {
    let (s, warnings) = load_text(REALTURN_VARIABLE_SIZE);
    assert!(
        warnings.is_empty(),
        "realturn VariableSize.csv 告警: {warnings:?}"
    );
    assert!(
        s.changed().is_empty(),
        "decideActualArraySize 后 changed 必须清空"
    );

    // 整数数组
    assert_eq!(
        s.int1d[variable_code("FLAG").unwrap() as usize & 0xffff],
        10000
    );
    assert_eq!(
        s.int1d[variable_code("TFLAG").unwrap() as usize & 0xffff],
        1000
    );
    assert_eq!(s.int1d[variable_code("A").unwrap() as usize & 0xffff], 200);
    assert_eq!(s.int1d[variable_code("Z").unwrap() as usize & 0xffff], 200);
    assert_eq!(
        s.int1d[variable_code("SELECTCOM").unwrap() as usize & 0xffff],
        1000
    );
    // 局部/全局：GLOBAL 走 int1D；LOCAL/ARG 走 int1D 的 local 槽
    assert_eq!(
        s.int1d[variable_code("GLOBAL").unwrap() as usize & 0xffff],
        100
    );
    assert_eq!(
        s.int1d[variable_code("LOCAL").unwrap() as usize & 0xffff],
        200
    );
    assert_eq!(
        s.int1d[variable_code("ARG").unwrap() as usize & 0xffff],
        200
    );
    // ITEMNAME/ITEMPRICE 同步：maxDataList[6] 与 int1D[60] 同改
    assert_eq!(s.max_data_list[6], 1200);
    assert_eq!(s.int1d[60], 1200);
    // 其余 CSV 名字表：名字表尺寸只写 maxDataList[slot]
    assert_eq!(s.max_data_list[0], 100); // ABLNAME
    assert_eq!(s.max_data_list[1], 200); // EXPNAME
    assert_eq!(s.max_data_list[2], 1000); // TALENTNAME
    assert_eq!(s.max_data_list[3], 200); // PALAMNAME
    assert_eq!(s.max_data_list[4], 1000); // TRAINNAME
    assert_eq!(s.max_data_list[5], 100); // BASENAME
    assert_eq!(s.max_data_list[7], 100); // SOURCENAME 实际槽?? 下方按 variable_code 断言
                                         // 字符串主数组 STR 与 STR.CSV 名字表同步
    assert_eq!(s.str1d[1], 20000);
    assert_eq!(s.max_data_list[10], 20000);
    assert_eq!(
        s.str1d[variable_code("TSTR").unwrap() as usize & 0xffff],
        200
    );
    assert_eq!(
        s.str1d[variable_code("SAVESTR").unwrap() as usize & 0xffff],
        100
    );
    assert_eq!(
        s.str1d[variable_code("RESULTS").unwrap() as usize & 0xffff],
        200
    );
    assert_eq!(
        s.str1d[variable_code("GLOBALS").unwrap() as usize & 0xffff],
        100
    );
    // 角色整数
    assert_eq!(
        s.chara_int1d[variable_code("TALENT").unwrap() as usize & 0xffff],
        1000
    );
    assert_eq!(
        s.chara_int1d[variable_code("CFLAG").unwrap() as usize & 0xffff],
        10000
    );
    assert_eq!(
        s.chara_int1d[variable_code("PALAM").unwrap() as usize & 0xffff],
        200
    );
    assert_eq!(
        s.chara_int1d[variable_code("JUEL").unwrap() as usize & 0xffff],
        200
    );
    assert_eq!(
        s.chara_int1d[variable_code("BASE").unwrap() as usize & 0xffff],
        100
    );
    assert_eq!(
        s.chara_int1d[variable_code("SOURCE").unwrap() as usize & 0xffff],
        250
    );
    assert_eq!(
        s.chara_int1d[variable_code("TCVAR").unwrap() as usize & 0xffff],
        1000
    );
    assert_eq!(
        s.chara_int1d[variable_code("NOWEX").unwrap() as usize & 0xffff],
        100
    );
    assert_eq!(
        s.chara_int1d[variable_code("RELATION").unwrap() as usize & 0xffff],
        200
    );
    // 角色字符串
    assert_eq!(s.chara_str1d[0], 100); // CSTR
                                       // 2 维系统数组
    assert_eq!(
        s.int2d[variable_code("DA").unwrap() as usize & 0xffff],
        [100, 100]
    );
    assert_eq!(
        s.int2d[variable_code("DITEMTYPE").unwrap() as usize & 0xffff],
        [100, 100]
    );
}

#[test]
fn realturn_csv_name_slots_follow_low_index() {
    let (s, warnings) = load_text(REALTURN_VARIABLE_SIZE);
    assert!(warnings.is_empty(), "{warnings:?}");
    // 29 槽全部按 code 低 16 位落 `maxDataList`（VariableRegistry.kt:77 的 csvTables 长度）。
    let expect = [
        ("ABLNAME", 100),
        ("EXPNAME", 200),
        ("TALENTNAME", 1000),
        ("PALAMNAME", 200),
        ("TRAINNAME", 1000),
        ("BASENAME", 100),
        ("ITEMNAME", 1200),
        ("SOURCENAME", 250),
        ("EXNAME", 100),
        ("EQUIPNAME", 100),
        ("TEQUIPNAME", 1000),
        ("FLAGNAME", 10000),
        ("TFLAGNAME", 1000),
        ("CFLAGNAME", 10000),
    ];
    for (name, want) in expect {
        let code = variable_code(name).unwrap_or_else(|| panic!("未知变量 {name}"));
        let slot = (code & 0xffff) as usize;
        assert_eq!(s.max_data_list[slot], want, "{name} slot {slot}");
    }
    // 未在该文件出现的 CSV 表保持出厂值
    assert_eq!(s.max_data_list[16], 1000); // TCVARNAME（TCVAR,1000 联动跟随）
    assert_eq!(s.max_data_list[21], 20000); // STRNAME
    assert_eq!(s.max_data_list[22], 200); // TSTRNAME（TSTR,200 联动跟随）
    assert_eq!(s.max_data_list[23], 100); // SAVESTRNAME
    assert_eq!(s.max_data_list[24], 100); // GLOBALNAME
    assert_eq!(s.max_data_list[25], 100); // GLOBALSNAME
    assert_eq!(s.max_data_list[26], 100); // DAYNAME
    assert_eq!(s.max_data_list[27], 100); // TIMENAME
    assert_eq!(s.max_data_list[28], 100); // MONEYNAME
}

#[test]
fn apply_size_switch_branches_and_throws() {
    let mut s = VariableSizes::default();
    // float 1D
    let localf = variable_code("LOCALF").unwrap();
    let argf = variable_code("ARGF").unwrap();
    assert_eq!(s.apply_size(localf, &[20]), Ok(true));
    assert_eq!(s.float1d[0], 20);
    assert_eq!(s.apply_size(argf, &[30]), Ok(true));
    assert_eq!(s.float1d[1], 30);
    // 浮点 CanForbid：负数改写成全 0（装载层）
    assert_eq!(s.apply_size(localf, &[0]), Ok(false));
    assert_eq!(s.float1d[0], 0);
    // 浮点项不参与联动（decideActualArraySize 后仍保持 0/30）
    let mut w = Vec::new();
    s.decide_actual_array_size(&mut w);
    assert_eq!((s.float1d[0], s.float1d[1]), (0, 30));
    // ITEMPRICE/ITEMNAME 特例
    let itemname = variable_code("ITEMNAME").unwrap();
    assert_eq!(s.apply_size(itemname, &[1500]), Ok(true));
    assert_eq!((s.int1d[60], s.max_data_list[6]), (1500, 1500));
    assert_eq!(s.apply_size(itemname, &[1500]), Ok(false));
    // STR 特例
    let strc = variable_code("STR").unwrap();
    assert_eq!(s.apply_size(strc, &[12345]), Ok(true));
    assert_eq!((s.str1d[1], s.max_data_list[10]), (12345, 12345));
    // 其余 CSV 名字表只写 maxDataList
    let flag_name = variable_code("FLAGNAME").unwrap();
    assert_eq!(s.apply_size(flag_name, &[7000]), Ok(true));
    assert_eq!(s.max_data_list[13], 7000);
    assert_eq!(
        s.int1d[3], 10000,
        "FLAGNAME 只改 maxDataList，不直接写 int1D"
    );
    // 角色 1 维整数/字符串、2 维
    assert_eq!(
        s.apply_size(variable_code("CFLAG").unwrap(), &[9000]),
        Ok(true)
    );
    assert_eq!(s.chara_int1d[9], 9000);
    assert_eq!(
        s.apply_size(variable_code("CSTR").unwrap(), &[150]),
        Ok(true)
    );
    assert_eq!(s.chara_str1d[0], 150);
    assert_eq!(
        s.apply_size(variable_code("CDFLAG").unwrap(), &[4, 5]),
        Ok(true)
    );
    assert_eq!(s.chara_int2d[0], [4, 5]);
    // 系统 1/2/3 维
    assert_eq!(
        s.apply_size(variable_code("FLAG").unwrap(), &[8000]),
        Ok(true)
    );
    assert_eq!(s.int1d[3], 8000);
    assert_eq!(
        s.apply_size(variable_code("DA").unwrap(), &[6, 7]),
        Ok(true)
    );
    assert_eq!(
        s.int2d[variable_code("DA").unwrap() as usize & 0xffff],
        [6, 7]
    );
    assert_eq!(
        s.apply_size(variable_code("TA").unwrap(), &[2, 3, 4]),
        Ok(true)
    );
    assert_eq!(
        s.int3d[variable_code("TA").unwrap() as usize & 0xffff],
        [2, 3, 4]
    );

    // 抛错口径（VariableSizes.kt:238-252）
    let mut s2 = VariableSizes::default();
    let e = s2
        .apply_size(variable_code("RANDDATA").unwrap(), &[10])
        .unwrap_err();
    assert_eq!(e, "该变量尺寸不可修改：RANDDATA");
    let e = s2
        .apply_size(variable_code("RAND").unwrap(), &[10])
        .unwrap_err();
    assert_eq!(e, "该变量尺寸不可修改：RAND");
    let e = s2
        .apply_size(variable_code("DA").unwrap(), &[10])
        .unwrap_err();
    assert_eq!(e, "变量 DA 需要 2 维尺寸，实际 1 个");
    let e = s2
        .apply_size(variable_code("PALAMLV").unwrap(), &[-1])
        .unwrap_err();
    assert_eq!(e, "数组长度不能为负数（-1）");
    let e = s2
        .apply_size(variable_code("PALAMLV").unwrap(), &[0])
        .unwrap_err();
    assert_eq!(e, "数组长度必须为正数（0）");
    // CanForbid 全 0 接受（LOCALF 带 CAN_FORBID）
    assert_eq!(
        s2.apply_size(variable_code("LOCALF").unwrap(), &[0]),
        Ok(true)
    );
    assert_eq!(s2.float1d[0], 0);
    // 0 维浮点标量
    let e = s2
        .apply_size(variable_code("RESULTF").unwrap(), &[1])
        .unwrap_err();
    assert_eq!(e, "变量 RESULTF 需要 0 维尺寸，实际 1 个");
    // 系统字符串 2 维不存在（STR 是 1D；构造不了 2D 字符串 code，走不到该 arm）
    assert_eq!(code_name(variable_code("FLAG").unwrap()), "FLAG");
    assert_eq!(code_name(0xdead_beef), "0xdeadbeef");
}

#[test]
fn change_one_validation_messages_match_kotlin_loader() {
    let cases: &[(&str, &str)] = &[
        ("FLAG", "VariableSize.csv: 列数不足，已跳过（FLAG）"),
        ("NOPE,100", "VariableSize.csv: 未知或不可改尺寸的变量（NOPE）"),
        ("NO,100", "VariableSize.csv: 0 维变量不可改尺寸（NO）"),
        ("RANDDATA,100", "VariableSize.csv: 该变量尺寸不可修改（RANDDATA）"),
        ("FLAG,abc", "VariableSize.csv: 尺寸非整数，已跳过（FLAG,abc）"),
        (
            "FLAG,0",
            "VariableSize.csv: 数组长度无法为 0（禁用该变量请将长度设置为负值），已跳过（FLAG,0）",
        ),
        (
            "PALAMLV,-1",
            "VariableSize.csv: 该变量不可禁用，数组长度不能为负，已跳过（PALAMLV,-1）",
        ),
        (
            "FLAG,99",
            "VariableSize.csv: 内部变量尺寸不能小于 100，已跳过（FLAG,99）",
        ),
        (
            "FLAG,1000001",
            "VariableSize.csv: 1 维变量尺寸不能超过 1000000，已跳过（FLAG,1000001）",
        ),
        (
            "DA,100",
            "VariableSize.csv: 2 维变量缺少第 2 个尺寸，已跳过（DA,100）",
        ),
        (
            "DA,100,x",
            "VariableSize.csv: 第 2 个尺寸非整数，已跳过（DA,100,x）",
        ),
        (
            "DA,0,100",
            "VariableSize.csv: 数组长度无法为 0（禁用该变量请将长度设置为负值），已跳过（DA,0,100）",
        ),
        (
            "DA,100,0",
            "VariableSize.csv: 2 维尺寸不能小于 1，已跳过（DA,100,0）",
        ),
        (
            "DA,1000001,1",
            "VariableSize.csv: 2 维单维尺寸不能超过 1000000，已跳过（DA,1000001,1）",
        ),
        (
            "DA,1001,1000",
            "VariableSize.csv: 2 维总元素不能超过 1000000，已跳过（DA,1001,1000）",
        ),
        (
            "TA,2,3",
            "VariableSize.csv: 3 维变量缺少第 3 个尺寸，已跳过（TA,2,3）",
        ),
        (
            "TA,2,x,4",
            "VariableSize.csv: 第 2 个尺寸非整数，已跳过（TA,2,x,4）",
        ),
        (
            "TA,2,3,y",
            "VariableSize.csv: 第 3 个尺寸非整数，已跳过（TA,2,3,y）",
        ),
        (
            "TA,0,3,4",
            "VariableSize.csv: 数组长度无法为 0（禁用该变量请将长度设置为负值），已跳过（TA,0,3,4）",
        ),
        (
            "TA,2,0,4",
            "VariableSize.csv: 3 维尺寸不能小于 1，已跳过（TA,2,0,4）",
        ),
        (
            "TA,1000001,1,1",
            "VariableSize.csv: 3 维单维尺寸不能超过 1000000，已跳过（TA,1000001,1,1）",
        ),
        (
            "TA,1001,100,100",
            "VariableSize.csv: 3 维总元素不能超过 10000000，已跳过（TA,1001,100,100）",
        ),
    ];
    for (raw, want) in cases {
        let (_, warnings) = apply_lines([*raw]);
        assert_eq!(warnings, vec![want.to_string()], "raw={raw}");
    }
}

#[test]
fn change_one_accepts_local_lower_bound_extra_dims_and_duplicates() {
    // 局部变量下限 1（IsLocal 豁免 100）
    let (s, w) = apply_lines(["LOCAL,1", "ARG,1"]);
    assert!(w.is_empty(), "{w:?}");
    assert_eq!(
        s.int1d[variable_code("LOCAL").unwrap() as usize & 0xffff],
        1
    );
    // 多余维度告警（下一列存在、非空、首字符数字）
    let (_, w) = apply_lines(["FLAG,5000,999"]);
    assert_eq!(
        w,
        vec!["VariableSize.csv: 忽略第 3 个及之后的尺寸（按 1 维变量解析）".to_string()]
    );
    let (_, w) = apply_lines(["DA,50,60,70"]);
    assert_eq!(
        w,
        vec!["VariableSize.csv: 忽略第 4 个及之后的尺寸（按 2 维变量解析）".to_string()]
    );
    // 多余列非数字：不告警
    let (_, w) = apply_lines(["FLAG,5000,x"]);
    assert!(w.is_empty(), "{w:?}");
    // 重复定义：第二次返回 Ok(false) → 告警，以最后一次为准
    let (s, w) = apply_lines(["FLAG,5000", "FLAG,6000"]);
    assert_eq!(
        w,
        vec!["VariableSize.csv: 变量尺寸重复定义（FLAG），以最后一次为准".to_string()]
    );
    assert_eq!(
        s.int1d[variable_code("FLAG").unwrap() as usize & 0xffff],
        6000
    );
    // 负数 CanForbid（LOCALF）：改写为全 0，不告警
    let (s, w) = apply_lines(["LOCALF,-1"]);
    assert!(w.is_empty(), "{w:?}");
    assert_eq!(s.float1d[0], 0);
    // 0 长度对所有变量都非法（即便 CanForbid）
    let (_, w) = apply_lines(["LOCALF,0"]);
    assert_eq!(
        w,
        vec!["VariableSize.csv: 数组长度无法为 0（禁用该变量请将长度设置为负值），已跳过（LOCALF,0）"
            .to_string()]
    );
    // RESULTF 0 维 → 先被 0 维拒绝
    let (_, w) = apply_lines(["RESULTF,5"]);
    assert_eq!(
        w,
        vec!["VariableSize.csv: 0 维变量不可改尺寸（RESULTF）".to_string()]
    );
}

#[test]
fn decide_actual_array_size_couplings_and_specials() {
    // 只改名字表 → 主数组跟随（FLAGNAME ↔ FLAG）
    let (s, w) = apply_lines(["FLAGNAME,5000"]);
    assert!(w.is_empty(), "{w:?}");
    assert_eq!(s.int1d[3], 5000);
    assert_eq!(s.max_data_list[13], 5000);

    // 只改主数组 → 名字表跟随（FLAG → FLAGNAME）
    let (s, w) = apply_lines(["FLAG,7000"]);
    assert!(w.is_empty(), "{w:?}");
    assert_eq!(s.int1d[3], 7000);
    assert_eq!(s.max_data_list[13], 7000);

    // 两边都改且不等 → 取 max + 告警
    let (s, w) = apply_lines(["FLAG,1000", "FLAGNAME,2000"]);
    assert_eq!(
        w,
        vec![
            "VariableSize.csv: 主数组与名字表尺寸不一致（FLAG=1000 / FLAGNAME=2000），已同时取最大值 2000"
                .to_string()
        ]
    );
    assert_eq!((s.int1d[3], s.max_data_list[13]), (2000, 2000));

    // 角色主数组 ↔ 名字表
    let (s, w) = apply_lines(["TALENTNAME,500"]);
    assert!(w.is_empty(), "{w:?}");
    assert_eq!(s.chara_int1d[3], 500);
    let (s, w) = apply_lines(["TALENT,1500"]);
    assert!(w.is_empty(), "{w:?}");
    assert_eq!(s.max_data_list[2], 1500);

    // PALAM/JUEL ↔ PALAMNAME 专例
    let (s, w) = apply_lines(["PALAM,300", "PALAMNAME,200"]);
    assert_eq!(
        w,
        vec![
            "VariableSize.csv: PALAM/JUEL 与 PALAMNAME 尺寸不一致，已同时取最大值 300".to_string()
        ]
    );
    assert_eq!((s.chara_int1d[6], s.max_data_list[3]), (300, 300));
    let (s, w) = apply_lines(["PALAM,300"]);
    assert!(w.is_empty(), "{w:?}");
    assert_eq!(s.max_data_list[3], 300);
    let (s, w) = apply_lines(["PALAMNAME,120"]);
    assert_eq!(
        w,
        vec!["VariableSize.csv: PALAMNAME 小于 JUEL，PALAMNAME 已提升到 200".to_string()]
    );
    // Kotlin `decideActualArraySize`：先 charaInt1D[6] = maxDataList[3]（120），再提升 maxDataList[3]
    // 到 JUEL(200)；charaInt1D[6] 保持 120（与 Kotlin 同行同序，勿“顺手修正”）。
    assert_eq!((s.chara_int1d[6], s.max_data_list[3]), (120, 200));

    // 边界值 1000000 / 1000×1000（等于上限）合法
    let (s, w) = apply_lines(["FLAG,1000000", "DA,1000,1000"]);
    assert!(w.is_empty(), "{w:?}");
    assert_eq!(s.int1d[3], 1000000);
    assert_eq!(s.int2d[1], [1000, 1000]); // DA 槽 1
                                          // CDFLAG 专例：仅改名字表 → charaInt2D 跟随（内部变量下限 100）
    let (s, w) = apply_lines(["CDFLAGNAME1,150"]);
    assert!(w.is_empty(), "{w:?}");
    assert_eq!(s.chara_int2d[0], [150, 1]);
    let (s, w) = apply_lines(["CDFLAG,2,3"]);
    assert!(w.is_empty(), "{w:?}");
    assert_eq!((s.max_data_list[19], s.max_data_list[20]), (2, 3));
    // 两边都改且不一致：告警并保留 CDFLAG 侧（不抛 CodeEE）
    let (s, w) = apply_lines(["CDFLAG,2,3", "CDFLAGNAME1,150"]);
    assert_eq!(
        w,
        vec![
            "VariableSize.csv: CDFLAG 的 2 维尺寸（2 x 3）与 CDFLAGNAME1/2（150 x 1）不一致；C# 在此抛 CodeEE，本移植告警后保留 CDFLAG 侧"
                .to_string()
        ]
    );
    assert_eq!(s.chara_int2d[0], [2, 3]);
    // 仅改 CDFLAG 主数组 → CDFLAGNAME1/2 跟随
    let (s, w) = apply_lines(["CDFLAG,7,8"]);
    assert!(w.is_empty(), "{w:?}");
    assert_eq!(
        (s.chara_int2d[0], s.max_data_list[19], s.max_data_list[20]),
        ([7, 8], 7, 8)
    );
    // 名字表乘积超 1M：告警且不改 charaInt2D
    let (s, w) = apply_lines(["CDFLAGNAME1,2000", "CDFLAGNAME2,1000"]);
    assert_eq!(
        w,
        vec!["VariableSize.csv: CDFLAG 元素数超过 1000000（2000 x 1000）".to_string()]
    );
    assert_eq!(s.chara_int2d[0], [1, 1]);
}

#[test]
fn system_defs_follow_sizes_and_store_bounds_match_kotlin() {
    let (sizes, warnings) = load_text(REALTURN_VARIABLE_SIZE);
    assert!(warnings.is_empty(), "{warnings:?}");
    // 注入尺寸后的系统定义：具名 def 与 named_system_defs 的数量/顺序一致（ID 不漂移）。
    let defs = system_defs_with_sizes(&sizes);
    let named = named_system_defs();
    assert_eq!(defs.len(), 204);
    assert_eq!(named.len(), 161);
    let def = |name: &str| defs.iter().find(|d| d.name == name).unwrap().clone();
    assert_eq!(def("ITEMNAME").dims, [1200, 0, 0]);
    assert_eq!(def("FLAG").dims, [10000, 0, 0]);
    assert_eq!(def("STR").dims, [20000, 0, 0]);
    assert_eq!(def("GLOBAL").dims, [100, 0, 0]);
    assert_eq!(def("CFLAG").dims, [10000, 0, 0]);
    assert_eq!(def("DA").dims, [100, 100, 0]);
    assert_eq!(def("TA").dims, [100, 100, 100]);
    // Kotlin VariableStore 按此分配：ITEMNAME[999] 可访问，ITEMNAME[1200] 越界
    let store = VariableStore::new_system_with_sizes(128, &sizes);
    assert_eq!(store.def_by_id(0).unwrap().name.is_empty(), false);
    let item_id = store
        .defs()
        .iter()
        .position(|d| d.name == "ITEMNAME")
        .unwrap() as u32;
    assert!(store.read_str_def(item_id, &[0]).is_ok());
    assert!(store.read_str_def(item_id, &[999]).is_ok());
    assert!(store.read_str_def(item_id, &[1199]).is_ok());
    assert!(store.read_str_def(item_id, &[1200]).is_err());
    // 名称表列是 Csv 族；STR 20000 可访问
    let str_id = store.defs().iter().position(|d| d.name == "STR").unwrap() as u32;
    assert!(store.read_str_def(str_id, &[19999]).is_ok());
    assert!(store.read_str_def(str_id, &[20000]).is_err());
    // 默认尺寸下 ITEMNAME[1000] 即越界
    let dflt = VariableStore::new_system(1);
    let d_item = dflt
        .defs()
        .iter()
        .position(|d| d.name == "ITEMNAME")
        .unwrap() as u32;
    assert!(dflt.read_str_def(d_item, &[999]).is_ok());
    assert!(dflt.read_str_def(d_item, &[1000]).is_err());
    assert_eq!(Storage::Csv.tag(), 8);
}
