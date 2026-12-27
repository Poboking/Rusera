//! 「约会中／路人子」现场只读读数（`proc/DatingForensics.kt`）。
//!
//! 通用读数机制：读哪个变量、用哪个元素号、取哪一位由 [`ForensicsLayout`] 注入，
//! 取值算法本身不含任何 era 游戏语料知识；宿主未注入布局（[`ForensicsLayout::disabled`]）
//! 时整段 `is_empty`、零读取。全程只读、逐格降级为 `None`，绝不抛、不改状态。
//!
//! `ForensicsVariableReader` 是活 store 的最小读接口（对应 Kotlin `VariableStore` 的
//! `readInt/characters.count/charaPointer`）；生产适配器在崩溃诊断接线层实现，
//! 单测用内存 fake。隐私口径：只出数值与角色下标，不取 NAME/CSTR 字符串。
// 锚：proc/DatingForensics.kt:76

use crate::{ForensicsLabels, ForensicsLayout};

/// 活变量 store 的只读最小接口（`DatingForensics.kt:190-196,234`）。
pub trait ForensicsVariableReader {
    /// 读整型变量 `name[indices...]`；变量未声明/越界返回 `None`（对应 `store.readInt`）。
    fn read_int(&self, name: &str, indices: &[i64]) -> Option<i64>;
    /// 角色表 count（`store.characters.count`）。
    fn character_count(&self) -> Option<i32>;
    /// MASTER 角色指针（`store.charaPointer(masterVar)`）；数组被禁/无指针返回 `None`。
    fn chara_pointer(&self, master_var: &str) -> Option<i64>;
}

/// 约会/路人现场读数（`DatingForensics.kt:76-120`）；`None` = 该格读不到。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DatingForensics {
    pub main_map: Option<i64>,
    pub chara_num: Option<i32>,
    pub mismatch_count: Option<i32>,
    pub mismatch_details: Option<Vec<String>>,
    pub gmf_map_bit: Option<i64>,
    pub gmf_home_map: Option<i64>,
    pub home_map: Option<i64>,
    pub home_mismatch_count: Option<i32>,
    pub home_mismatch_details: Option<Vec<String>>,
    pub date_travel: Option<i64>,
    pub master_date: Option<i64>,
    pub master_pos: Option<i64>,
    pub master_together: Option<i64>,
    pub affair_target: Option<i64>,
    pub target_date: Option<i64>,
    pub target_pos: Option<i64>,
    pub target_together: Option<i64>,
    pub random_chara_num: Option<i64>,
    pub mob_talent: Option<i64>,
    pub forget_bit: Option<i64>,
}

impl DatingForensics {
    /// 语料基准（MAIN_MAP / RANDOM_CHARANUM）一个都没读到 = 这行无信息量（`DatingForensics.kt:126`）。
    pub fn is_empty(&self) -> bool {
        self.main_map.is_none() && self.random_chara_num.is_none()
    }

    /// 单行渲染：缺字段不出现，明细空表只留计数（`DatingForensics.kt:133-162`）。
    pub fn render(&self, labels: &ForensicsLabels) -> String {
        let mut out = labels.title.clone();
        let mut first = true;
        let mut part = |text: &str| {
            if !first {
                out.push(' ');
            }
            first = false;
            out.push_str(text);
        };
        if let Some(v) = self.main_map {
            part(&format!("{}={v}", labels.main_map));
        }
        if let Some(v) = self.gmf_map_bit {
            part(&format!("{}={v}", labels.gmf_bit));
        }
        if let Some(v) = self.gmf_home_map {
            part(&format!("{}={v}", labels.gmf_home_map));
        }
        if let Some(v) = self.home_map {
            part(&format!("{}={v}", labels.home_map));
        }
        if let Some(c) = self.mismatch_count {
            part(&format!("{}={c}/{}", labels.mismatch, self.chara_num.unwrap_or(0)));
        }
        if let Some(d) = &self.mismatch_details {
            if !d.is_empty() {
                part(&format!("{}[{}]", labels.detail_prefix, d.join(",")));
            }
        }
        if let Some(c) = self.home_mismatch_count {
            part(&format!("{}={c}/{}", labels.home_mismatch, self.chara_num.unwrap_or(0)));
        }
        if let Some(d) = &self.home_mismatch_details {
            if !d.is_empty() {
                part(&format!("{}[{}]", labels.home_detail_prefix, d.join(",")));
            }
        }
        if let Some(v) = self.date_travel {
            part(&format!("{}={v}", labels.date_travel));
        }
        if let Some(v) = self.master_date {
            part(&format!("{}={v}", labels.master_date));
        }
        if let Some(v) = self.master_pos {
            part(&format!("{}={v}", labels.master_pos));
        }
        if let Some(v) = self.master_together {
            part(&format!("{}={v}", labels.master_together));
        }
        if let Some(v) = self.affair_target {
            part(&format!("{}={v}", labels.affair_target));
        }
        if let Some(v) = self.target_date {
            part(&format!("{}={v}", labels.target_date));
        }
        if let Some(v) = self.target_pos {
            part(&format!("{}={v}", labels.target_pos));
        }
        if let Some(v) = self.target_together {
            part(&format!("{}={v}", labels.target_together));
        }
        if let Some(v) = self.random_chara_num {
            part(&format!("{}={v}", labels.random_chara));
        }
        if let Some(v) = self.mob_talent {
            part(&format!("{}={v}", labels.mob_talent));
        }
        if let Some(v) = self.forget_bit {
            part(&format!("{}={v}", labels.forget_bit));
        }
        out
    }

    /// 中性默认标签渲染（`DatingForensics.kt:165`）。
    pub fn render_default(&self) -> String {
        self.render(&ForensicsLabels::default())
    }
}

/// 宿主注入位号只接受 `0..64`（i64 有效位）；非法布局降级为 `None`，绝不 panic/回绕。
fn bit_of(value: i64, bit: i32) -> Option<i64> {
    let bit = u32::try_from(bit).ok()?;
    if bit >= i64::BITS {
        return None;
    }
    Some((value >> bit) & 1)
}

/// 从活 store 按注入的 `layout` 取读数（`DatingForensics.kt:190-276`）。
pub fn dating_forensics(reader: &dyn ForensicsVariableReader, layout: &ForensicsLayout) -> DatingForensics {
    let read = |name: Option<&str>, indices: &[i64]| -> Option<i64> {
        name.and_then(|n| reader.read_int(n, indices))
    };

    let main_map = read(layout.main_map_var.as_deref(), &[layout.main_map_index]);
    let chara_num = reader.character_count();

    // 4.981 GET_HOME_MAP() 复算：GETBIT 位算法 = (值 shr 位) and 1（DatingForensics.kt:198-208）。
    let gmf_map_bit = layout
        .gmf_fix_var
        .as_deref()
        .and_then(|v| read(Some(v), &[0]))
        .and_then(|x| bit_of(x, layout.gmf_map_bit));
    let gmf_home_map = read(layout.gmf_home_map_var.as_deref(), &[0]);
    let home_map = match gmf_map_bit {
        None => None,
        Some(0) => main_map,
        Some(_) => gmf_home_map,
    };

    // 判式逐字复刻语料：4.980 CHK_DATENOW(v) = (v != MAIN_MAP)；4.981 = (v != GET_HOME_MAP())。
    let mismatch = |basis: Option<i64>| -> Option<(i32, Vec<String>)> {
        let dating_slot = layout.cflag_dating?;
        let basis = basis?;
        let chara_num = chara_num?;
        let mut details = Vec::new();
        let mut count = 0i32;
        for no in 0..chara_num {
            let v = reader.read_int(&layout.cflag_var, &[i64::from(no), dating_slot]);
            if let Some(v) = v {
                if v != basis {
                    count += 1;
                    if details.len() < layout.mismatch_detail_limit as usize {
                        details.push(format!("{no}:{v}"));
                    }
                }
            }
        }
        Some((count, details))
    };

    let mismatch_main = mismatch(main_map);
    let mismatch_home = mismatch(home_map);

    let master = reader.chara_pointer(&layout.master_var);
    let master_cflag = |slot: Option<i64>| -> Option<i64> {
        let m = master?;
        if m < 0 {
            return None;
        }
        let s = slot?;
        reader.read_int(&layout.cflag_var, &[m, s])
    };
    let master_date = master_cflag(layout.cflag_dating);
    let master_pos = master_cflag(layout.cflag_position);
    let master_together = master_cflag(layout.cflag_together);

    let random_chara_num = read(layout.random_chara_var.as_deref(), &[0]);
    let mob_talent = random_chara_num.and_then(|n| {
        layout
            .talent_mobgirl
            .and_then(|slot| reader.read_int(&layout.talent_var, &[n, slot]))
    });
    let forget_bit = layout
        .tflag_once_per_day
        .and_then(|slot| reader.read_int(&layout.tflag_var, &[slot]))
        .and_then(|x| bit_of(x, layout.forget_bit));
    let date_travel = layout
        .tflag_date_travel
        .and_then(|slot| reader.read_int(&layout.tflag_var, &[slot]));
    let affair_target = layout
        .flag_affair_target
        .and_then(|slot| reader.read_int(&layout.flag_var, &[slot]));
    let read_target = |elem: Option<i64>| -> Option<i64> {
        let t = affair_target?;
        if t < 0 {
            return None;
        }
        let e = elem?;
        reader.read_int(&layout.cflag_var, &[t, e])
    };

    DatingForensics {
        main_map,
        chara_num,
        mismatch_count: mismatch_main.as_ref().map(|(c, _)| *c),
        mismatch_details: mismatch_main.map(|(_, d)| d),
        gmf_map_bit,
        gmf_home_map,
        home_map,
        home_mismatch_count: mismatch_home.as_ref().map(|(c, _)| *c),
        home_mismatch_details: mismatch_home.map(|(_, d)| d),
        date_travel,
        master_date,
        master_pos,
        master_together,
        affair_target,
        target_date: read_target(layout.cflag_dating),
        target_pos: read_target(layout.cflag_position),
        target_together: read_target(layout.cflag_together),
        random_chara_num,
        mob_talent,
        forget_bit,
    }
}

/// 未注入布局 = 禁用态，整段 is_empty、零读取（`DatingForensics.kt:282`）。
pub fn dating_forensics_disabled(reader: &dyn ForensicsVariableReader) -> DatingForensics {
    dating_forensics(reader, &ForensicsLayout::disabled())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    /// 内存 fake：`(变量名, 下标序列)` → 值；角色表 count 与 MASTER 指针单独给。
    struct FakeStore {
        ints: HashMap<(String, Vec<i64>), i64>,
        chara_count: i32,
        master_ptr: Option<i64>,
    }
    impl ForensicsVariableReader for FakeStore {
        fn read_int(&self, name: &str, indices: &[i64]) -> Option<i64> {
            self.ints.get(&(name.to_string(), indices.to_vec())).copied()
        }
        fn character_count(&self) -> Option<i32> {
            Some(self.chara_count)
        }
        fn chara_pointer(&self, _master_var: &str) -> Option<i64> {
            self.master_ptr
        }
    }

    fn era_like_layout() -> ForensicsLayout {
        let mut l = ForensicsLayout::disabled();
        l.main_map_var = Some("MAIN_MAP".to_string());
        l.random_chara_var = Some("RANDOM_CHARANUM".to_string());
        l.gmf_fix_var = Some("GENSOKYO_MAP_FIX".to_string());
        l.gmf_home_map_var = Some("GMF_HOME_MAP".to_string());
        l.cflag_dating = Some(12);
        l.cflag_position = Some(300);
        l.cflag_together = Some(320);
        l.flag_affair_target = Some(73);
        l.tflag_date_travel = Some(229);
        l.tflag_once_per_day = Some(199);
        l.talent_mobgirl = Some(300);
        l.forget_bit = 9;
        l.gmf_map_bit = 0;
        l.mismatch_detail_limit = 12;
        l
    }

    #[test]
    fn disabled_layout_reads_nothing_and_renders_title_only() {
        let store = FakeStore { ints: HashMap::new(), chara_count: 3, master_ptr: Some(0) };
        let f = dating_forensics_disabled(&store);
        assert!(f.is_empty());
        assert!(f.main_map.is_none() && f.random_chara_num.is_none());
        assert_eq!(f.render_default(), ForensicsLabels::default().title);
    }

    #[test]
    fn mismatch_dual_basis_and_target_reads() {
        let mut ints = HashMap::new();
        // MAIN_MAP=100；GMF 开（bit0=1）→ home=GMF_HOME_MAP=300。
        ints.insert(("MAIN_MAP".into(), vec![0]), 100);
        ints.insert(("GENSOKYO_MAP_FIX".into(), vec![0]), 1);
        ints.insert(("GMF_HOME_MAP".into(), vec![0]), 300);
        // 三个角色的 CFLAG:约会中(12)：100/200/100。
        ints.insert(("CFLAG".into(), vec![0, 12]), 100);
        ints.insert(("CFLAG".into(), vec![1, 12]), 200);
        ints.insert(("CFLAG".into(), vec![2, 12]), 100);
        // MASTER(角色0) 三格。
        ints.insert(("CFLAG".into(), vec![0, 12]), 100);
        ints.insert(("CFLAG".into(), vec![0, 300]), 9701);
        ints.insert(("CFLAG".into(), vec![0, 320]), 60);
        // 约会对象=1，其 CFLAG 三格。
        ints.insert(("FLAG".into(), vec![73]), 1);
        ints.insert(("CFLAG".into(), vec![1, 12]), 200);
        ints.insert(("CFLAG".into(), vec![1, 300]), 9702);
        ints.insert(("CFLAG".into(), vec![1, 320]), 60);
        // 路人子 + 天赋 + 一日一回位 + 道中倒计时。
        ints.insert(("RANDOM_CHARANUM".into(), vec![0]), 2);
        ints.insert(("TALENT".into(), vec![2, 300]), 1);
        ints.insert(("TFLAG".into(), vec![199]), 1 << 9);
        ints.insert(("TFLAG".into(), vec![229]), 5);

        let store = FakeStore { ints, chara_count: 3, master_ptr: Some(0) };
        let f = dating_forensics(&store, &era_like_layout());

        assert_eq!(f.main_map, Some(100));
        assert_eq!(f.gmf_map_bit, Some(1));
        assert_eq!(f.home_map, Some(300));
        // 4.980 基准 100：只有角色1 的 200 不等 → 1 个，明细 "1:200"。
        assert_eq!(f.mismatch_count, Some(1));
        assert_eq!(f.mismatch_details, Some(vec!["1:200".to_string()]));
        // 4.981 基准 300：三个都不等 → 3 个。
        assert_eq!(f.home_mismatch_count, Some(3));
        assert_eq!(f.home_mismatch_details.as_ref().map(|d| d.len()), Some(3));
        assert_eq!(f.master_pos, Some(9701));
        assert_eq!(f.master_together, Some(60));
        assert_eq!(f.affair_target, Some(1));
        assert_eq!(f.target_pos, Some(9702));
        assert_eq!(f.target_together, Some(60));
        assert_eq!(f.mob_talent, Some(1));
        assert_eq!(f.forget_bit, Some(1));
        assert_eq!(f.date_travel, Some(5));

        let line = f.render_default();
        assert!(line.contains("dating!=main=1/3"));
        assert!(line.contains("detail[1:200]"));
        assert!(line.contains("dating!=home=3/3"));
        assert!(line.contains("masterPos=9701"));
        assert!(line.contains("forgetBit=1"));
    }

    #[test]
    fn negative_master_pointer_degrades_master_reads_to_none() {
        let store = FakeStore { ints: HashMap::new(), chara_count: 0, master_ptr: Some(-1) };
        let f = dating_forensics(&store, &era_like_layout());
        assert!(f.master_date.is_none());
        assert!(f.master_pos.is_none());
        assert!(f.master_together.is_none());
    }

    #[test]
    fn out_of_range_bit_layouts_degrade_to_none_without_panic() {
        let mut ints = HashMap::new();
        ints.insert(("GENSOKYO_MAP_FIX".into(), vec![0]), i64::MIN);
        ints.insert(("TFLAG".into(), vec![199]), i64::MIN);
        ints.insert(("TFLAG".into(), vec![229]), 5);
        let store = FakeStore { ints, chara_count: 0, master_ptr: None };
        for bad in [-1, 64, 65, i32::MIN, i32::MAX] {
            let mut layout = era_like_layout();
            layout.gmf_map_bit = bad;
            layout.forget_bit = bad;
            let f = dating_forensics(&store, &layout);
            assert_eq!(f.gmf_map_bit, None, "GMF bit={bad} 必须降级 None");
            assert_eq!(f.home_map, None, "开关位不可读时不伪造 home 基准");
            assert_eq!(f.forget_bit, None, "forget bit={bad} 必须降级 None");
            assert_eq!(f.date_travel, Some(5), "其他诊断格仍正常读取");
        }
    }

    #[test]
    fn valid_bit_bounds_zero_and_sixty_three_are_read() {
        let mut ints = HashMap::new();
        ints.insert(("GENSOKYO_MAP_FIX".into(), vec![0]), i64::MIN | 1);
        ints.insert(("TFLAG".into(), vec![199]), i64::MIN | 1);
        let store = FakeStore { ints, chara_count: 0, master_ptr: None };
        for (bit, expected) in [(0, 1), (63, 1)] {
            let mut layout = era_like_layout();
            layout.gmf_map_bit = bit;
            layout.forget_bit = bit;
            let f = dating_forensics(&store, &layout);
            assert_eq!(f.gmf_map_bit, Some(expected), "GMF bit={bit}");
            assert_eq!(f.forget_bit, Some(expected), "forget bit={bit}");
        }
    }
}
