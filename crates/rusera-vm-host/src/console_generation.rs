//! W26-L4：`core/host/LineBufferConsoleSink.kt` 的 Console C3 纯状态机余项。
//!
//! 两块点名语义（W25-L4 `host_logic/console_sink.rs` 显式剩余）：
//! 1. **帧发布门 / 一次性 flush**（FRAMEGATE-ATOMIC）：`publishFrame/holdFrame/flushGateOnce/
//!    publishOptionsIfDirty`，锚 `host/LineBufferConsoleSink.kt:2626-2695`；
//!    写侧脏标记与 revision 推进口径见 `:2646-2681`。
//! 2. **按钮选项世代**（`newGeneration/stampButtonGeneration/moveLastButtonGeneration/
//!    markGenerationUpdated/isCurrentGeneration`），锚 `:1033-1139` 与 `:1222-1223`；
//!    C# 权威 `EmueraConsole.cs:770-823,2724,2740,1188,1246`。
//!
//! 本模块只落**不碰显示行/像素/时钟**的决策核：帧门的「开/关/脏/revision/选项脏」与世代
//! 状态机。显示行整份拷贝、`frameOptions` 重算、`onFramePublished` 回调由宿主装配在调用点
//! 完成（`flush` 返回的 [`FrameFlush`] 即「该抓帧/该重算选项」信号），避免在并行 lane 改
//! `console_sink.rs` 大文件。

#![forbid(unsafe_code)]

// ===========================================================================
// 帧发布门（FRAMEGATE-ATOMIC）
// ===========================================================================

/// 一次 `flush_gate_once` 的决策结果（宿主据此抓显示行/重算选项/发回调）。
/// 锚：`host/LineBufferConsoleSink.kt:2665-2695`。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameFlush {
    /// 本次是否真的产出了一份新发布帧（脏帧被整份抓取、revision 已 +1）。
    pub frame_published: bool,
    /// flush 后的帧 revision（无脏则不变；重复发布幂等）。
    pub revision: u64,
    /// 本次是否需要重算帧口径选项快照（`optionsDirty` 被消费）。
    pub options_published: bool,
}

/// 帧发布门状态机。
///
/// - `enabled=false`（一屏一帧关闭，构造参数 `frameGateEnabled`，`LineBufferConsoleSink.kt:138`）：
///   闸恒开，写侧直通；`flush` 不抓帧、不 bump revision，只消费选项脏（`:2668-2671`）。
/// - `enabled=true`：`hold_frame` 关闸后写侧只记脏（`note_write`），`publish_frame` 一次性
///   解冻并把冻结段整份发布（`:2626-2681`）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FrameGate {
    enabled: bool,
    /// `publishGateOpen`（`:2460`，初值 true）。
    open: bool,
    /// `gateDirty`（`:2463`）：关闸期间有写。
    dirty: bool,
    /// `revision`：发布帧版本号，仅在脏帧 flush 时 +1（`:2677`）。
    revision: u64,
    /// `optionsDirty`（`:2536`，初值 true）：帧口径选项快照需重算。
    options_dirty: bool,
}

impl Default for FrameGate {
    /// 默认启用帧门（与 `LineBufferConsoleSink` 构造缺省 `frameGateEnabled=true` 一致）。
    fn default() -> Self {
        Self::new(true)
    }
}

impl FrameGate {
    /// 构造；`enabled` 对应 Kotlin 构造参数 `frameGateEnabled`（默认 true）。
    pub fn new(enabled: bool) -> Self {
        Self {
            enabled,
            open: true,
            dirty: false,
            revision: 0,
            options_dirty: true,
        }
    }

    pub fn enabled(&self) -> bool {
        self.enabled
    }
    pub fn is_open(&self) -> bool {
        self.open
    }
    pub fn is_dirty(&self) -> bool {
        self.dirty
    }
    pub fn revision(&self) -> u64 {
        self.revision
    }
    pub fn options_dirty(&self) -> bool {
        self.options_dirty
    }

    /// 写侧入口：闸关时只记脏（`gateDirty=true`）；闸开时变更已直通发布帧，不记门脏。
    /// 对应 Kotlin 写路径 `if (!publishGateOpen) gateDirty = true`。
    pub fn note_write(&mut self) {
        if self.enabled && !self.open {
            self.dirty = true;
        }
    }

    /// 无条件置脏（宿主在选项/样式变化时调用，等价写侧直写 `gateDirty`）。
    pub fn mark_dirty(&mut self) {
        self.dirty = true;
    }

    /// 标记帧口径选项快照需重算（`moveLastButtonGeneration` 等世代前移的唯一置脏口，
    /// `LineBufferConsoleSink.kt:1105-1109`）。
    pub fn mark_options_dirty(&mut self) {
        self.options_dirty = true;
    }

    /// `publishFrame()`（`:2626-2629`）：解冻 + 一次性 flush。
    pub fn publish_frame(&mut self) -> FrameFlush {
        self.open = true;
        self.flush_gate_once()
    }

    /// `holdFrame()`（`:2640-2644`）：关闸；一屏一帧关闭时直接返回（永不冻结）。
    pub fn hold_frame(&mut self) {
        if !self.enabled {
            return;
        }
        self.open = false;
    }

    /// `flushGateOnce()`（`:2665-2681`）：脏帧整份发布并推进 revision；选项脏独立消费。
    pub fn flush_gate_once(&mut self) -> FrameFlush {
        if !self.enabled {
            // 逃生阀：闸恒开，不抓帧、不 bump；只消费选项脏。
            let options_published = self.publish_options_if_dirty();
            return FrameFlush {
                frame_published: false,
                revision: self.revision,
                options_published,
            };
        }
        let mut frame_published = false;
        if self.dirty {
            self.dirty = false;
            self.revision += 1; // 发布帧先写 publishedLines、revision 后写（`:2674-2677`）。
            frame_published = true;
        }
        let options_published = self.publish_options_if_dirty();
        FrameFlush {
            frame_published,
            revision: self.revision,
            options_published,
        }
    }

    /// `publishOptionsIfDirty()`（`:2691-2695`）：有脏才重算，整份替换帧选项快照。
    pub fn publish_options_if_dirty(&mut self) -> bool {
        if !self.options_dirty {
            return false;
        }
        self.options_dirty = false;
        true
    }
}

// ===========================================================================
// 按钮选项世代（newGeneration 状态机）
// ===========================================================================

/// 一次输入等待的世代分支输入。
///
/// 对应 Kotlin `InputRequest` 的两个判定字段（`LineBufferConsoleSink.kt:1041-1048`）：
/// - `script_line`：`request.scriptLine`（函数单调 id + pc 打包）；`-1` 时退回行水位。
/// - `int_branch`：`type == INT && form != ANY_VALUE`；裸 INPUT（ANY_VALUE）归 STR 支。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GenerationInput {
    pub script_line: i64,
    pub int_branch: bool,
}

impl GenerationInput {
    pub fn new(script_line: i64, int_branch: bool) -> Self {
        Self {
            script_line,
            int_branch,
        }
    }
}

/// 按钮世代状态机（原版 `EmueraConsole.cs:783-823` 的逐句移植）。
///
/// 世代前移同时把帧口径选项快照置脏（[`ButtonGeneration::options_dirty`]），宿主装配时
/// 转发到 [`FrameGate::mark_options_dirty`]，对应 `moveLastButtonGeneration`（`:1105-1109`）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ButtonGeneration {
    /// `newButtonGeneration`（`:4270`，初值 0）：下一颗按钮盖的世代。
    new_generation: i64,
    /// `lastButtonGeneration`（`:4269`，初值 0）：当前可点按钮世代。
    last_generation: i64,
    /// `lastButtonIsInput`（`:4260`，初值 **true**）：上一等待是否 INT 支。
    last_button_is_input: bool,
    /// `updatedGeneration`（`:4261`，初值 false）：按钮构造是否已盖新世代。
    updated_generation: bool,
    /// `lastInputLine`（`:4273`，初值 `Long.MIN_VALUE`）。
    last_input_line: i64,
    /// 世代前移置脏的选项快照标志（`moveLastButtonGeneration` 内 `optionsDirty=true`）。
    options_dirty: bool,
}

impl Default for ButtonGeneration {
    fn default() -> Self {
        Self::new()
    }
}

impl ButtonGeneration {
    pub fn new() -> Self {
        Self {
            new_generation: 0,
            last_generation: 0,
            last_button_is_input: true,
            updated_generation: false,
            last_input_line: i64::MIN,
            options_dirty: true,
        }
    }

    pub fn new_generation_value(&self) -> i64 {
        self.new_generation
    }
    pub fn last_generation_value(&self) -> i64 {
        self.last_generation
    }
    pub fn last_button_is_input(&self) -> bool {
        self.last_button_is_input
    }
    pub fn options_dirty(&self) -> bool {
        self.options_dirty
    }
    pub fn take_options_dirty(&mut self) -> bool {
        let d = self.options_dirty;
        self.options_dirty = false;
        d
    }

    /// `newGeneration(request)`（`:1033-1067`）：输入等待入口的世代推进。
    pub fn new_generation(&mut self, input: GenerationInput) {
        let current_line = if input.script_line >= 0 {
            input.script_line
        } else {
            self.last_input_line
        };
        if !self.updated_generation && current_line != self.last_input_line {
            self.move_last_button_generation(self.new_generation);
        } else {
            self.updated_generation = false;
        }
        self.last_input_line = current_line;

        if input.int_branch {
            if self.last_generation == self.new_generation {
                self.new_generation += 1;
            } else if !self.last_button_is_input {
                self.move_last_button_generation(self.new_generation);
            }
            self.last_button_is_input = true;
        } else {
            if self.last_generation == self.new_generation {
                self.new_generation += 1;
            } else if self.last_button_is_input {
                self.move_last_button_generation(self.new_generation);
            }
            self.last_button_is_input = false;
        }
    }

    /// `stampButtonGeneration()`（`:1073-1078`）：按钮对象构造时盖世代并置脏。
    pub fn stamp_button_generation(&mut self) -> i64 {
        let generation = self.new_generation;
        self.move_last_button_generation(generation);
        self.updated_generation = true;
        generation
    }

    /// `moveLastButtonGeneration(to)`（`:1105-1109`）：世代前移唯一写口，同时置选项脏。
    pub fn move_last_button_generation(&mut self, to: i64) {
        if self.last_generation == to {
            return;
        }
        self.last_generation = to;
        self.options_dirty = true;
    }

    /// `markGenerationUpdated()`（`:1137-1139`）：只置脏，不动 `lastButtonGeneration`
    /// （Process 侧「非法输入 → 重显菜单但不重印按钮」路径）。
    pub fn mark_generation_updated(&mut self) {
        self.updated_generation = true;
    }
}

/// `isCurrentGeneration(value)`（`:1222-1223`）：提交值是否属于当前帧发布选项集。
///
/// **没有「当前页无按钮就一律放行」的兜底**：空集 ⇒ false（原版逐颗 `continue`，
/// `EmueraConsole.cs:2724,2740`）。`published_submit_values` 由宿主从 `publishedOptions()`
/// 的 `submitValue` 集合传入（帧一致快照）。
pub fn is_current_generation(value: &str, published_submit_values: &[String]) -> bool {
    published_submit_values.iter().any(|v| v == value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_gate_disabled_never_bumps_revision_but_flushes_options() {
        let mut g = FrameGate::new(false);
        assert!(g.is_open()); // 初值 open=true
        g.mark_dirty();
        let f = g.publish_frame();
        assert!(!f.frame_published);
        assert_eq!(f.revision, 0);
        assert!(f.options_published); // 初值 options_dirty=true
        assert!(!g.options_dirty());
        // 选项已消费，再次 publish 不重复重算。
        let f2 = g.publish_frame();
        assert!(!f2.options_published);
        // hold 在关闭档是 no-op（闸恒开）。
        g.hold_frame();
        assert!(g.is_open());
    }

    #[test]
    fn frame_gate_enabled_coalesces_dirty_and_idempotent_publish() {
        let mut g = FrameGate::new(true);
        g.hold_frame();
        assert!(!g.is_open());
        g.note_write(); // 关闸写侧只记脏
        assert!(g.is_dirty());
        let f = g.publish_frame();
        assert!(f.frame_published);
        assert_eq!(f.revision, 1);
        assert!(!g.is_dirty());
        assert!(g.is_open());
        // 无脏重复发布：不 bump revision（幂等）。
        let f2 = g.publish_frame();
        assert!(!f2.frame_published);
        assert_eq!(f2.revision, 1);
    }

    #[test]
    fn frame_gate_options_dirty_independent_of_frame_dirty() {
        let mut g = FrameGate::new(true);
        g.hold_frame();
        // 无帧脏，但世代前移置了选项脏。
        g.mark_options_dirty();
        let f = g.publish_frame();
        assert!(!f.frame_published);
        assert_eq!(f.revision, 0);
        assert!(f.options_published);
    }

    #[test]
    fn generation_first_int_input_advances_new_but_keeps_last_until_stamp() {
        let mut gen = ButtonGeneration::new();
        // 初始 last==new==0、lastButtonIsInput=true。首个 INT 等待：new 0→1，last 仍 0。
        gen.new_generation(GenerationInput::new(100, true));
        assert_eq!(gen.new_generation_value(), 1);
        assert_eq!(gen.last_generation_value(), 0);
        assert!(gen.last_button_is_input());
        // 按钮构造盖世代 1：last 0→1，置选项脏。
        let stamped = gen.stamp_button_generation();
        assert_eq!(stamped, 1);
        assert_eq!(gen.last_generation_value(), 1);
        assert!(gen.options_dirty());
    }

    #[test]
    fn generation_str_branch_after_int_moves_last_then_advances_new() {
        let mut gen = ButtonGeneration::new();
        gen.new_generation(GenerationInput::new(100, true)); // new=1,last=0,isInput=true
        // 紧接着 STR 等待（脚本行推进）：首块 !updated && 行变 ⇒ moveLast(new=1)，last 0→1；
        // 随后 STR 支见 last==new(1) ⇒ new 自增到 2；isInput=false。
        gen.new_generation(GenerationInput::new(101, false));
        assert_eq!(gen.last_generation_value(), 1);
        assert_eq!(gen.new_generation_value(), 2);
        assert!(!gen.last_button_is_input());
    }

    #[test]
    fn generation_line_change_without_updated_moves_last_and_mark_updated_keeps_last() {
        let mut gen = ButtonGeneration::new();
        // 模拟上一页按钮已 stamp（updated=true, last=0/new=0 初始）。
        gen.stamp_button_generation(); // last=0, updated=true
        // 脚本行推进但 updated=true ⇒ else 支复位 updated，last 不动。
        gen.new_generation(GenerationInput::new(200, false));
        assert_eq!(gen.last_generation_value(), 0);
        // markGenerationUpdated 只置脏、不前移。
        gen.mark_generation_updated();
        assert!(gen.updated_generation);
        assert_eq!(gen.last_generation_value(), 0);
    }

    #[test]
    fn is_current_generation_has_no_empty_fallback() {
        assert!(!is_current_generation("2000", &[]));
        let opts = vec!["2000".to_string(), "2500".to_string()];
        assert!(is_current_generation("2000", &opts));
        assert!(!is_current_generation("9999", &opts));
    }
}
