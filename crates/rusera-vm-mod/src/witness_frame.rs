//! Kotlin→Rust 移植：`mod/WitnessFrame.kt` + `mod/WitnessFrameReader.kt`。
//!
//! 在场者帧读数（M4 旁路只读）：读 TARGET → 锚点位置 → 扫角色表找同位置者 →
//! 收关系槽 → 拼 metadata。读数算法通用，「用哪个 CFLAG 元素号当位置、关系槽叫什么」
//! 由宿主注入的 [`WitnessLayout`] 决定；关态（`position_slot = None`）零调用、恒 `None`。
//!
//! 与 Kotlin 的差异（注入缝，非桩）：
//! - `WitnessStoreReader.of(VariableStore)` 依赖 core 变量库，本边界 crate 不持有，
//!   由宿主实现 [`WitnessStoreReader`] trait 后经 [`WitnessFrameReader::new`] 注入；
//! - `WitnessFrame.interactionContext` 依赖 modapi `EntityId`/`InteractionContext`，
//!   属宿主装配面，本模块只保留 [`WitnessFrame::metadata`] 只读载荷。
//!
//! 锚：`WitnessFrame.kt:35-177`（布局/帧/metadata 常量）、`WitnessFrameReader.kt:14-90`
//! （read/锚点/建帧/关系渲染）。C# 口径：`VariableData.cs:28-31,3026,3014,3034,451-454,3085`。

/// 布局缺省在场者上限（`WitnessLayout.maxMembers` 默认值，`WitnessFrame.kt:8`）。
pub const DEFAULT_MAX_MEMBERS: usize = 32;

/// 在场者读数的语料坐标布局（`WitnessFrame.kt:35-64`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WitnessLayout {
    /// CFLAG 的「現在位置」元素号；`None` = 关态（零读取、不产帧）。
    position_slot: Option<i64>,
    /// 关系槽：槽名 → CFLAG 元素号；输出序 = 声明序（`WitnessFrame.kt:37`）。
    relation_slots: Vec<(String, i64)>,
    cflag_var: String,
    target_var: String,
    day_var: String,
    time_var: String,
    /// 1D 全局变量取用下标（无下标即 0 号，`WitnessFrame.kt:42`）。
    scalar_index: i64,
    /// metadata 关系键前缀：前缀 + "." + 槽名（`WitnessFrame.kt:43`）。
    relation_key_prefix: String,
    max_members: usize,
}

impl Default for WitnessLayout {
    fn default() -> Self {
        Self {
            position_slot: None,
            relation_slots: Vec::new(),
            cflag_var: "CFLAG".to_string(),
            target_var: "TARGET".to_string(),
            day_var: "DAY".to_string(),
            time_var: "TIME".to_string(),
            scalar_index: 0,
            relation_key_prefix: "witness".to_string(),
            max_members: DEFAULT_MAX_MEMBERS,
        }
    }
}

impl WitnessLayout {
    pub fn position_slot(&self) -> Option<i64> {
        self.position_slot
    }

    pub fn relation_slots(&self) -> &[(String, i64)] {
        &self.relation_slots
    }

    pub fn cflag_var(&self) -> &str {
        &self.cflag_var
    }

    pub fn target_var(&self) -> &str {
        &self.target_var
    }

    pub fn day_var(&self) -> &str {
        &self.day_var
    }

    pub fn time_var(&self) -> &str {
        &self.time_var
    }

    pub fn scalar_index(&self) -> i64 {
        self.scalar_index
    }

    pub fn relation_key_prefix(&self) -> &str {
        &self.relation_key_prefix
    }

    pub fn max_members(&self) -> usize {
        self.max_members
    }

    /// 关态布局：宿主未配置语料坐标时使用，`read()` 恒 `None`、零读取（`WitnessFrame.kt:60`）。
    pub fn disabled() -> Self {
        Self::default()
    }

    /// 构造并校验布局（Kotlin `init` 块的 fail-closed 闸，`WitnessFrame.kt:46-53`）。
    pub fn new(
        position_slot: Option<i64>,
        relation_slots: Vec<(String, i64)>,
        cflag_var: impl Into<String>,
        target_var: impl Into<String>,
        day_var: impl Into<String>,
        time_var: impl Into<String>,
        scalar_index: i64,
        relation_key_prefix: impl Into<String>,
        max_members: usize,
    ) -> Result<Self, String> {
        let layout = Self {
            position_slot,
            relation_slots,
            cflag_var: cflag_var.into(),
            target_var: target_var.into(),
            day_var: day_var.into(),
            time_var: time_var.into(),
            scalar_index,
            relation_key_prefix: relation_key_prefix.into(),
            max_members,
        };
        layout.validate()?;
        Ok(layout)
    }

    /// 本布局是否启用（宿主是否给了位置格）；关态时读取口一次都不调用（`WitnessFrame.kt:56`）。
    pub fn enabled(&self) -> bool {
        self.position_slot.is_some()
    }

    fn validate(&self) -> Result<(), String> {
        if self.max_members == 0 {
            return Err(format!("maxMembers 必须为正：{}", self.max_members));
        }
        if self.scalar_index < 0 {
            return Err(format!("scalarIndex 不能为负：{}", self.scalar_index));
        }
        if self.relation_key_prefix.trim().is_empty() {
            return Err("relationKeyPrefix 不能为空".to_string());
        }
        for (name, _) in &self.relation_slots {
            if !is_valid_slot_name(name) {
                return Err(format!(
                    "关系槽名只允许 [A-Za-z][A-Za-z0-9_]{{0,31}}：{name}"
                ));
            }
        }
        Ok(())
    }
}

/// 槽名正则 `[A-Za-z][A-Za-z0-9_]{0,31}`（`WitnessFrame.kt:62`；本 crate 零依赖，手写判定）。
fn is_valid_slot_name(name: &str) -> bool {
    let mut chars = name.chars();
    match chars.next() {
        Some(c) if c.is_ascii_alphabetic() => {}
        _ => return false,
    }
    let rest_len = name.len() - 1;
    if rest_len > 31 {
        return false;
    }
    name.chars().skip(1).all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// witness 读数的取值口（只读，`WitnessFrame.kt:70-91`）。
///
/// 变量未声明 / 下标越界 = `None`（**绝不抛**）；生产实现包一层 `VariableStore` 并
/// `runCatching` 折 null，witness 是旁路读数，不许把主流程带死。
pub trait WitnessStoreReader {
    /// 按变量名 + 下标读一格；变量未声明 / 下标越界 = `None`。
    fn read_int(&self, var_name: &str, indices: &[i64]) -> Option<i64>;
    /// 角色表行数（CHARANUM）；读不到 = `None`。
    fn chara_count(&self) -> Option<i32>;
}

/// 一名在场者：角色号 + 本布局声明的关系槽读数（`WitnessFrame.kt:98-101`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WitnessMember {
    pub chara_no: i64,
    /// 只含读得到的槽（未声明 / 越界的槽缺键）；键序 = 布局声明序。
    pub relations: Vec<(String, i64)>,
}

/// 一帧在场者读数（M4，只读快照，`WitnessFrame.kt:115-177`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WitnessFrame {
    pub anchor: i64,
    pub target_position: i64,
    pub day: Option<i64>,
    pub time: Option<i64>,
    pub members: Vec<WitnessMember>,
    /// metadata 关系键（已含布局前缀）→ 值；键序 = 布局声明序。
    pub relations: Vec<(String, String)>,
    pub truncated: bool,
}

impl WitnessFrame {
    /// metadata 在场者键（`WitnessFrame.kt:160`）。
    pub const META_WITNESS: &'static str = "witness";
    /// metadata 在场者数键（`WitnessFrame.kt:163`）。
    pub const META_WITNESS_COUNT: &'static str = "witnessCount";
    /// metadata 锚点角色号键（`WitnessFrame.kt:166`）。
    pub const META_TARGET: &'static str = "target";
    /// metadata 锚点位置键（`WitnessFrame.kt:169`）。
    pub const META_TARGET_POS: &'static str = "targetPos";
    /// metadata DAY 键（`WitnessFrame.kt:172`）。
    pub const META_DAY: &'static str = "day";
    /// metadata TIME 键（`WitnessFrame.kt:175`）。
    pub const META_TIME: &'static str = "time";

    /// 在场者角色号（升序，`WitnessFrame.kt:125`）。
    pub fn witness_nos(&self) -> Vec<i64> {
        self.members.iter().map(|m| m.chara_no).collect()
    }

    /// 引擎读出的只读载荷（`WitnessFrame.kt:134-144`）。
    ///
    /// 键序固定 = witness / witnessCount / target / targetPos / day / time + 布局关系序，
    /// 同状态逐字节确定性，可当缓存键或日志比对。
    pub fn metadata(&self) -> Vec<(String, String)> {
        let mut out: Vec<(String, String)> = Vec::with_capacity(6 + self.relations.len());
        let witness = self
            .members
            .iter()
            .map(|m| m.chara_no.to_string())
            .collect::<Vec<_>>()
            .join(",");
        out.push((Self::META_WITNESS.to_string(), witness));
        out.push((
            Self::META_WITNESS_COUNT.to_string(),
            self.members.len().to_string(),
        ));
        out.push((Self::META_TARGET.to_string(), self.anchor.to_string()));
        out.push((
            Self::META_TARGET_POS.to_string(),
            self.target_position.to_string(),
        ));
        if let Some(day) = self.day {
            out.push((Self::META_DAY.to_string(), day.to_string()));
        }
        if let Some(time) = self.time {
            out.push((Self::META_TIME.to_string(), time.to_string()));
        }
        out.extend(self.relations.iter().cloned());
        out
    }
}

/// 一次读数的锚点中间态（`WitnessFrame.kt:180-184`，私有不出口）。
#[derive(Debug, Clone, Copy)]
struct WitnessAnchor {
    chara_no: i64,
    position: i64,
    chara_count: i32,
}

/// 在场者帧读取器（`WitnessFrameReader.kt:14-90`）。
pub struct WitnessFrameReader<'a, R: WitnessStoreReader + ?Sized> {
    reader: &'a R,
    layout: WitnessLayout,
}

impl<'a, R: WitnessStoreReader + ?Sized> WitnessFrameReader<'a, R> {
    pub fn new(reader: &'a R, layout: WitnessLayout) -> Self {
        Self { reader, layout }
    }

    /// 本读取器是否可能产帧（关态时宿主可据此整段旁路，连 reader 都不建，`WitnessFrameReader.kt:19`）。
    pub fn enabled(&self) -> bool {
        self.layout.enabled()
    }

    /// 读一帧；锚点无效 / 位置读不到 = `None`（不产半截帧、不抛，`WitnessFrameReader.kt:22-25`）。
    pub fn read(&self) -> Option<WitnessFrame> {
        let slot = self.layout.position_slot?;
        let anchor = self.read_anchor(slot)?;
        Some(self.build_frame(anchor, slot))
    }

    fn read_anchor(&self, slot: i64) -> Option<WitnessAnchor> {
        let count = self.reader.chara_count()?.max(0);
        if count <= 0 {
            return None;
        }
        let no = self
            .reader
            .read_int(&self.layout.target_var, &[self.layout.scalar_index])?;
        if !(0..count as i64).contains(&no) {
            return None;
        }
        let position = self
            .reader
            .read_int(&self.layout.cflag_var, &[no, slot])?;
        Some(WitnessAnchor {
            chara_no: no,
            position,
            chara_count: count,
        })
    }

    fn build_frame(&self, anchor: WitnessAnchor, slot: i64) -> WitnessFrame {
        let slot_order = &self.layout.relation_slots;
        let present: Vec<i64> = (0..anchor.chara_count)
            .map(|i| i as i64)
            .filter(|chara_no| *chara_no != anchor.chara_no)
            .filter(|chara_no| {
                self.reader
                    .read_int(&self.layout.cflag_var, &[*chara_no, slot])
                    == Some(anchor.position)
            })
            .collect();
        let kept: Vec<i64> = present.iter().copied().take(self.layout.max_members).collect();
        let members: Vec<WitnessMember> = kept
            .iter()
            .map(|chara_no| WitnessMember {
                chara_no: *chara_no,
                relations: self.read_relations(*chara_no, slot_order),
            })
            .collect();
        let truncated = present.len() > kept.len();
        let relations = self.render_relations(&members, slot_order);
        WitnessFrame {
            anchor: anchor.chara_no,
            target_position: anchor.position,
            day: self
                .reader
                .read_int(&self.layout.day_var, &[self.layout.scalar_index]),
            time: self
                .reader
                .read_int(&self.layout.time_var, &[self.layout.scalar_index]),
            members,
            relations,
            truncated,
        }
    }

    fn read_relations(
        &self,
        chara_no: i64,
        slot_order: &[(String, i64)],
    ) -> Vec<(String, i64)> {
        let mut out = Vec::with_capacity(slot_order.len());
        for (name, slot) in slot_order {
            if let Some(value) = self
                .reader
                .read_int(&self.layout.cflag_var, &[chara_no, *slot])
            {
                out.push((name.clone(), value));
            }
        }
        out
    }

    /// 关系键：每槽一键，值 = 该槽有读数的成员「角色号:值」升序逗号连（`WitnessFrameReader.kt:72-83`）。
    ///
    /// 未灌过的格子读数是 0（CFLAG 缺省 0）也照搬；键集由布局决定，数据全空也出键
    /// （值为空串仅当整槽一格都读不到）。
    fn render_relations(
        &self,
        members: &[WitnessMember],
        slot_order: &[(String, i64)],
    ) -> Vec<(String, String)> {
        let mut out = Vec::with_capacity(slot_order.len());
        for (name, _) in slot_order {
            let mut parts: Vec<String> = Vec::new();
            for member in members {
                if let Some((_, value)) = member.relations.iter().find(|(n, _)| n == name) {
                    parts.push(format!("{}:{}", member.chara_no, value));
                }
            }
            out.push((format!("{}.{name}", self.layout.relation_key_prefix), parts.join(",")));
        }
        out
    }
}
