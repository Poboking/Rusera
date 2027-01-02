//! M3c 有状态/宿主内建层定向单测（lane K6）。
//!
//! 全部宿主能力用测试内 Fake 端口注入（不碰真实时钟/文件/界面）；断言口径
//! 来自 fork `Emuera/Runtime/Script/Statements/Function/Creator.Method.cs` 的
//! 对应行（见 `src/stateful/*.rs` 头部锚）。

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use rusera_vm_builtins::stateful::inventory::{self, Owner};
use rusera_vm_builtins::stateful::{
    handler_group, invoke_stateful, invoke_stateful_named, is_implemented, supported_ids,
    GRAPHICS_DISPATCHED_NAMES, MACRO_TABLE_DISPATCHED_NAMES, SPRITE_DISPATCHED_NAMES,
    VARIABLE_DISPATCHED_NAMES, XML_DISPATCHED_NAMES, Hosts, StatefulContext, StatefulGroup,
    StatefulState,
};
use rusera_vm_builtins::resolve_id;
use rusera_vm_ports::host_state::{
    AudioChannel, AudioCommand, AudioPort, ClockPort, ConfigPort, ConfigTerm, ConsolePort,
    DebugPort, FlowInputState, HostDateTime, InputPort, KeyInput, ProcessPort, ResultPort, RngPort,
    SoundInfo,
};
use rusera_vm_tables::BUILTINS;
use rusera_vm_types::{CodeErrorKind, ErbError, ErbStr, Value};

// ───────────── 值/结果助手 ─────────────

fn int(v: i64) -> Option<Value> {
    Some(Value::Int(v))
}

fn strv(s: &str) -> Option<Value> {
    Some(Value::Str(ErbStr::from_str(s)))
}

fn call(
    name: &str,
    args: &[Option<Value>],
    ctx: &mut StatefulContext<'_>,
) -> Result<Value, ErbError> {
    invoke_stateful_named(name, args, ctx)
}

fn int_of(r: Result<Value, ErbError>) -> i64 {
    match r {
        Ok(Value::Int(v)) => v,
        Ok(_) => panic!("expected Int value"),
        Err(_) => panic!("expected Int value, got error"),
    }
}

fn str_of(r: Result<Value, ErbError>) -> String {
    match r {
        Ok(Value::Str(s)) => s.to_string(),
        Ok(_) => panic!("expected Str value"),
        Err(_) => panic!("expected Str value, got error"),
    }
}

fn err_of(r: Result<Value, ErbError>) -> (CodeErrorKind, String) {
    match r {
        Err(ErbError::Code { kind, message, .. }) => (kind, message.to_string()),
        Err(_) => panic!("expected ErbError::Code"),
        Ok(_) => panic!("expected error, got value"),
    }
}

fn code_msg(r: Result<Value, ErbError>) -> String {
    let (kind, msg) = err_of(r);
    assert!(matches!(kind, CodeErrorKind::Other), "expected CodeErrorKind::Other, got {msg}");
    msg
}

fn unsupported_msg(r: Result<Value, ErbError>) -> String {
    let (kind, msg) = err_of(r);
    assert!(matches!(kind, CodeErrorKind::Unsupported), "expected Unsupported, got {msg}");
    msg
}

// ───────────── Fake 端口 ─────────────

struct FakeClock {
    now: HostDateTime,
    calls: usize,
}

impl ClockPort for FakeClock {
    fn now_local(&mut self) -> HostDateTime {
        self.calls += 1;
        self.now
    }
}

#[derive(Default)]
struct FakeRng {
    bounds: Vec<i64>,
    next: Vec<i64>,
    cursor: usize,
}

impl RngPort for FakeRng {
    fn next_rand(&mut self, bound: i64) -> i64 {
        self.bounds.push(bound);
        let v = self.next.get(self.cursor).copied().unwrap_or(0);
        self.cursor += 1;
        v
    }
    fn next_real(&mut self) -> f64 {
        0.5
    }
}

struct FakeAudio {
    channels: usize,
    bgm_playing: bool,
    playing: Vec<bool>,
    applied: Vec<(AudioChannel, AudioCommand)>,
    existing: Vec<String>,
    infos: HashMap<AudioChannel, SoundInfo>,
}

impl FakeAudio {
    fn new(channels: usize) -> Self {
        Self {
            channels,
            bgm_playing: false,
            playing: vec![false; channels],
            applied: Vec::new(),
            existing: Vec::new(),
            infos: HashMap::new(),
        }
    }
}

impl AudioPort for FakeAudio {
    fn sound_channel_count(&mut self) -> usize {
        self.channels
    }
    fn is_playing(&mut self, channel: AudioChannel) -> bool {
        match channel {
            AudioChannel::Bgm => self.bgm_playing,
            AudioChannel::Sound(i) => self.playing.get(i).copied().unwrap_or(false),
        }
    }
    fn info(&mut self, channel: AudioChannel) -> Option<SoundInfo> {
        self.infos.get(&channel).copied()
    }
    fn apply(&mut self, channel: AudioChannel, command: AudioCommand) {
        self.applied.push((channel, command));
    }
    fn sound_exists(&mut self, file: &ErbStr) -> bool {
        let s = file.to_string();
        self.existing.iter().any(|e| *e == s)
    }
}

/// 记录 `RESULT:index` 整数数组写回（GETSOUNDORBGMINFO 省略第 2 参形式）。
/// `Rc<RefCell>` 句柄让 `ctx` 持有 `&mut` 端口期间测试仍可经克隆句柄读取。
#[derive(Default)]
struct FakeInt1dResult {
    writes: Rc<RefCell<Vec<(i64, i64)>>>,
}

impl ResultPort for FakeInt1dResult {
    fn set_result_int(&mut self, _value: i64) {}
    fn set_result_int1d(&mut self, index: i64, value: i64) -> Result<(), ErbError> {
        self.writes.borrow_mut().push((index, value));
        Ok(())
    }
}

struct FakeInputData {
    active: bool,
    keys: Vec<KeyInput>,
    latch: Vec<bool>,
    x: i64,
    y: i64,
    button: String,
    skip: bool,
    mes_skip: bool,
    input_macro_enabled: bool,
    sequence_input: Option<ErbStr>,
    key_state_calls: usize,
    consumed: Vec<i64>,
}

impl Default for FakeInputData {
    fn default() -> Self {
        Self {
            active: true,
            keys: vec![KeyInput::default(); 256],
            latch: vec![false; 256],
            x: 0,
            y: 0,
            button: String::new(),
            skip: false,
            mes_skip: false,
            input_macro_enabled: true,
            sequence_input: None,
            key_state_calls: 0,
            consumed: Vec::new(),
        }
    }
}

/// 句柄式 Fake：测试线程可在 ctx 持有 `&mut dyn InputPort` 期间经克隆句柄改
/// 键位/激活状态（模拟外部窗口事件）。
#[derive(Clone, Default)]
struct FakeInput(Rc<RefCell<FakeInputData>>);

impl FakeInput {
    fn with<R>(&self, f: impl FnOnce(&mut FakeInputData) -> R) -> R {
        f(&mut self.0.borrow_mut())
    }
}

impl InputPort for FakeInput {
    fn is_active(&mut self) -> bool {
        self.with(|d| d.active)
    }
    fn key_state(&mut self, key_code: i64) -> KeyInput {
        self.with(|d| {
            d.key_state_calls += 1;
            d.keys.get(key_code as usize).copied().unwrap_or_default()
        })
    }
    fn consume_key_latch(&mut self, key_code: i64) -> bool {
        self.with(|d| {
            let idx = key_code as usize;
            let old = d.latch.get(idx).copied().unwrap_or(false);
            if let Some(slot) = d.latch.get_mut(idx) {
                *slot = false;
            }
            if old {
                d.consumed.push(key_code);
            }
            old
        })
    }
    fn mouse_x(&mut self) -> i64 {
        self.with(|d| d.x)
    }
    fn mouse_y(&mut self) -> i64 {
        self.with(|d| d.y)
    }
    fn mouse_button(&mut self) -> ErbStr {
        let b = self.with(|d| d.button.clone());
        ErbStr::from_str(&b)
    }
    fn is_skip_print(&mut self) -> bool {
        self.with(|d| d.skip)
    }
    fn mes_skip(&mut self) -> bool {
        self.with(|d| d.mes_skip)
    }
    fn set_input_macro_enabled(&mut self, enabled: bool) {
        self.with(|d| d.input_macro_enabled = enabled);
    }
    fn input_macro_enabled(&mut self) -> bool {
        self.with(|d| d.input_macro_enabled)
    }
    fn set_sequence_input(&mut self, text: ErbStr) {
        self.with(|d| d.sequence_input = Some(text));
    }
    fn take_sequence_input(&mut self) -> Option<ErbStr> {
        self.with(|d| d.sequence_input.take())
    }
}

#[derive(Default)]
struct FakeProcess {
    flow: FlowInputState,
    hotkeys: Vec<(i64, i64)>,
    inits: Vec<i64>,
}

impl ProcessPort for FakeProcess {
    fn flow_input(&mut self) -> &mut FlowInputState {
        &mut self.flow
    }
    fn hotkey_state_set(&mut self, key: i64, state: i64) -> Result<(), ErbError> {
        if key < 0 {
            return Err(ErbError::Code {
                kind: CodeErrorKind::Other,
                message: ErbStr::from_str("fake hotkey out of range"),
                line: 0,
            });
        }
        self.hotkeys.push((key, state));
        Ok(())
    }
    fn hotkey_state_init(&mut self, key: i64) -> Result<(), ErbError> {
        if key < 0 {
            return Err(ErbError::Code {
                kind: CodeErrorKind::Other,
                message: ErbStr::from_str("fake hotkey init negative"),
                line: 0,
            });
        }
        self.inits.push(key);
        Ok(())
    }
}

struct FakeConfig {
    terms: Vec<(String, ConfigTerm)>,
}

impl ConfigPort for FakeConfig {
    fn config_term(&mut self, key: &ErbStr) -> Option<ConfigTerm> {
        let name = key.to_string();
        self.terms
            .iter()
            .find(|(k, _)| *k == name)
            .map(|(_, t)| t.clone())
    }
}

struct FakeDebug {
    doing: String,
    memory: Option<i64>,
    clear: Option<i64>,
    logs: Vec<(String, bool)>,
}

impl DebugPort for FakeDebug {
    fn doing_function(&mut self) -> ErbStr {
        ErbStr::from_str(&self.doing)
    }
    fn memory_usage(&mut self) -> Option<i64> {
        self.memory
    }
    fn clear_memory(&mut self) -> Option<i64> {
        self.clear
    }
    fn output_log(&mut self, filename: &ErbStr, hide_info: bool) {
        self.logs.push((filename.to_string(), hide_info));
    }
}

struct FakeConsole {
    lines: Vec<String>,
    empty: bool,
    bars: Vec<(String, String)>,
    textbox: String,
    html_printed: Vec<(i64, String)>,
    printing: String,
}

impl Default for FakeConsole {
    fn default() -> Self {
        Self {
            lines: Vec::new(),
            empty: false,
            bars: Vec::new(),
            textbox: String::new(),
            html_printed: Vec::new(),
            printing: String::new(),
        }
    }
}

impl ConsolePort for FakeConsole {
    fn display_line_count(&mut self) -> usize {
        self.lines.len()
    }
    fn display_line(&mut self, index: usize) -> ErbStr {
        ErbStr::from_str(self.lines.get(index).map(String::as_str).unwrap_or(""))
    }
    fn empty_line(&mut self) -> bool {
        self.empty
    }
    fn st_bar(&mut self, key: &ErbStr) -> ErbStr {
        let k = key.to_string();
        let v = self
            .bars
            .iter()
            .find(|(kk, _)| *kk == k)
            .map(|(_, v)| v.clone())
            .unwrap_or_default();
        ErbStr::from_str(&v)
    }
    fn text_box(&mut self) -> ErbStr {
        ErbStr::from_str(&self.textbox)
    }
    fn set_text_box(&mut self, text: &ErbStr) {
        self.textbox = text.to_string();
    }
    fn html_get_printed_str(&mut self, line_no: i64) -> ErbStr {
        let v = self
            .html_printed
            .iter()
            .find(|(n, _)| *n == line_no)
            .map(|(_, s)| s.clone())
            .unwrap_or_default();
        ErbStr::from_str(&v)
    }
    fn html_pop_printing_str(&mut self) -> ErbStr {
        ErbStr::from_str(&self.printing)
    }
}

/// 句柄式 Fake：ctx 持 `&mut dyn ResultPort` 时测试仍可读已写回值。
#[derive(Clone, Default)]
struct FakeResult(Rc<RefCell<Vec<i64>>>);

impl FakeResult {
    fn values(&self) -> Vec<i64> {
        self.0.borrow().clone()
    }
}

impl ResultPort for FakeResult {
    fn set_result_int(&mut self, value: i64) {
        self.0.borrow_mut().push(value);
    }
}

// ───────────── 清点表 / 注册面核验 ─────────────

#[test]
fn inventory_covers_all_340_rows_and_matches_groups() {
    assert_eq!(BUILTINS.len(), 340);
    assert_eq!(inventory::INVENTORY.len(), 340);

    let mut counts: HashMap<&'static str, usize> = HashMap::new();
    let mut group_counts: HashMap<&'static str, usize> = HashMap::new();
    for (i, row) in BUILTINS.iter().enumerate() {
        let name = row.name;
        // 注册表顺序与清点表一致（同集合、同序）。
        assert_eq!(inventory::INVENTORY[i].0, name, "inventory order mismatch at {i}");
        let owner = inventory::owner_of(name).unwrap_or_else(|| panic!("missing owner for {name}"));
        assert_eq!(owner.is_stateful(), owner.group().is_some(), "is_stateful must agree with group for {name}");
        let id = resolve_id(name).unwrap_or_else(|| panic!("resolve_id failed for {name}"));
        assert_eq!(handler_group(id), owner.group(), "group mismatch for {name}");
        let ready_group = match handler_group(id) {
            Some(
                StatefulGroup::Time
                | StatefulGroup::Rng
                | StatefulGroup::Map
                | StatefulGroup::Audio
                | StatefulGroup::Input
                | StatefulGroup::FlowProcess
                | StatefulGroup::Config
                | StatefulGroup::Debug
                | StatefulGroup::Console
                | StatefulGroup::DataTable
                | StatefulGroup::StyleState
                | StatefulGroup::SaveFile
                | StatefulGroup::Character
                | StatefulGroup::Entity
                | StatefulGroup::Sql,
            ) => true,
            // Graphics 放行面与宿主实际实现清单同源（30 名）。
            Some(StatefulGroup::Graphics) => GRAPHICS_DISPATCHED_NAMES.contains(&name),
            // Sprite 放行面与 sprite.rs 常量同源（8 个纯状态名 + 6 个像素/动画名）。
            Some(StatefulGroup::Sprite) => SPRITE_DISPATCHED_NAMES.contains(&name),
            // Variable 放行面与 variable.rs 常量同源（ISDEFINED + 6 ENUM）。
            Some(StatefulGroup::Variable) => VARIABLE_DISPATCHED_NAMES.contains(&name),
            // W28-L2：XML 18 名 / MacroTable 7 名与各自分派臂常量同源。
            Some(StatefulGroup::Xml) => XML_DISPATCHED_NAMES.contains(&name),
            Some(StatefulGroup::MacroTable) => MACRO_TABLE_DISPATCHED_NAMES.contains(&name),
            _ => false,
        };
        assert_eq!(
            is_implemented(id),
            ready_group && !matches!(name, "ENUMFILES" | "GLOAD" | "GSAVE"),
            "is_implemented mismatch for {name}"
        );
        counts.insert(owner_name(owner), counts.get(owner_name(owner)).copied().unwrap_or(0) + 1);
        if let Some(g) = owner.group() {
            let key = group_name(g);
            group_counts.insert(key, group_counts.get(key).copied().unwrap_or(0) + 1);
        }
    }

    // 逐项归属计数（与 specs 生成的 340 行注册面一致）
    let count = |k: &str| counts.get(k).copied().unwrap_or(0);
    // 已进 pure dispatch 的原 PurePending（ALLSAMES/BARSTR/HTML_ESCAPE/
    // HTML_TOPLAINTEXT/STRFIND/STRLENS/SUBSTRING/TOFULL/TOHALF）改标 Pure；
    // MONEYSTR 于 W20-L5 P1-2 迁入 Config 有状态域（读宿主 MoneyLabel/MoneyFirst）；
    // 17 个数组折叠/正则/STRFORM/HTML 行族已由 exec 专用求值核承载（expr.rs 分派 +
    // w22/w25/w26 车道），标 ExecEval（group=None，不占 builtins 状态域），PurePending 清零。
    assert_eq!(count("Pure"), 57);
    assert_eq!(count("ExecEval"), 17);
    assert_eq!(count("Time"), 4);
    assert_eq!(count("Rng"), 1);
    assert_eq!(count("Map"), 16);
    assert_eq!(count("Audio"), 6);
    assert_eq!(count("Input"), 9);
    assert_eq!(count("FlowProcess"), 4);
    // W20-L5 P1-2：MONEYSTR 从 Pure 迁入 Config 域（读 MoneyLabel/MoneyFirst）。
    assert_eq!(count("Config"), 3);
    assert_eq!(count("Debug"), 4);
    assert_eq!(count("Console"), 7);
    assert_eq!(count("Variable"), 20);
    assert_eq!(count("MacroTable"), 7);
    assert_eq!(count("DataTable"), 21);
    assert_eq!(count("Xml"), 18);
    assert_eq!(count("Sql"), 24);
    assert_eq!(count("Character"), 19);
    assert_eq!(count("Entity"), 24);
    assert_eq!(count("SaveFile"), 10);
    assert_eq!(count("StyleState"), 11);
    assert_eq!(count("Sprite"), 14);
    assert_eq!(count("Graphics"), 44);
    let total: usize = counts.values().sum();
    assert_eq!(total, 340);
    assert_eq!(inventory::INVENTORY.len(), 340);

    // 有状态/宿主域成员数：15 个 StatefulGroup 域合计 266（含 Graphics 44、Variable 20、
    // W28-L2 新增 Xml 18、MacroTable 7）。
    // supported_ids 是各域放行面扣除 DEFERRED 后的活计数（Graphics 只算宿主
    // HostGraphicsState 真实实现的 30 个注册名；缺端口仍报 missing_port）。
    let group_total: usize = group_counts.values().sum();
    assert_eq!(group_total, 266);
    assert_eq!(group_counts.get("Time"), Some(&4));
    assert_eq!(group_counts.get("Rng"), Some(&1));
    assert_eq!(group_counts.get("Map"), Some(&16));
    assert_eq!(group_counts.get("Audio"), Some(&6));
    assert_eq!(group_counts.get("Input"), Some(&9));
    assert_eq!(group_counts.get("FlowProcess"), Some(&4));
    assert_eq!(group_counts.get("Config"), Some(&3));
    assert_eq!(group_counts.get("Debug"), Some(&4));
    assert_eq!(group_counts.get("Console"), Some(&7));
    assert_eq!(group_counts.get("DataTable"), Some(&21));
    assert_eq!(group_counts.get("StyleState"), Some(&11));
    assert_eq!(group_counts.get("Sql"), Some(&24));
    assert_eq!(group_counts.get("SaveFile"), Some(&10));
    assert_eq!(group_counts.get("Character"), Some(&19));
    assert_eq!(group_counts.get("Entity"), Some(&24));
    assert_eq!(group_counts.get("Sprite"), Some(&14));
    assert_eq!(group_counts.get("Graphics"), Some(&44));
    assert_eq!(group_counts.get("Variable"), Some(&20));
    assert_eq!(group_counts.get("Xml"), Some(&18));
    assert_eq!(group_counts.get("MacroTable"), Some(&7));
    // Graphics 30 名进入放行面（14 个仅 trait 默认 Unsupported 的名字已收出）；
    // W20-L5 MONEYSTR 迁入
    // Config 放行面 +1 → 198；W22-L2 FINDCHARA/FINDLASTCHARA 移出 DEFERRED +2 → 200；
    // W22-L2 SPRITECREATED 等 8 个 sprite 纯状态名进台账放行面 +8 → 208；
    // W24-L4 SPRITECREATE/GETCOLOR/DISPOSEALL/ANIMECREATE/ANIMEADDFRAME/ANIMEFRAME
    // 6 个像素/动画名随真实 SpritePort 后端放行 +6 → 214；
    // W26-L2 MAP_FROMXML 落地（复用 datatable XML DOM）移出 DEFERRED +1 → 215；
    // W28-L3 DT_COLUMN_NAMES/DT_SELECT/DT_TOXML 值参形态落地 +3 → 218；
    // W28-L3 Variable 域 ISDEFINED + 6 ENUM 放行 +7 → 225；
    // W28-L2 Xml 18 + MacroTable 7 放行 +25；L17-P3-1 收出 14 个虚高图形名 → 236。
    assert_eq!(supported_ids().len(), 236);
    // 定时器两项计入覆盖。
    let set_anime = resolve_id("SETANIMETIMER").unwrap();
    let get_anime = resolve_id("GETANIMETIMER").unwrap();
    assert!(is_implemented(set_anime));
    assert!(is_implemented(get_anime));
    // COLOR_FROMNAME 是纯值函数（唯一实现），不得再被有状态 Graphics 分派抢占。
    let color_id = resolve_id("COLOR_FROMNAME").unwrap();
    assert!(!is_implemented(color_id));
    assert!(rusera_vm_builtins::handler_group(color_id).is_some());
    // 原基础缓冲/CBG 子集。
    assert!(is_implemented(resolve_id("GCLEAR").unwrap()));
    assert!(is_implemented(resolve_id("GDRAWLINE").unwrap()));
    assert!(is_implemented(resolve_id("CBGCLEAR").unwrap()));
    // HostGraphicsState 真实覆写的图形方法保持放行（示例覆盖缓冲、绘制、画笔与背景层）。
    for name in [
        "BITMAP_CACHE_ENABLE",
        "CBGSETBUTTONSPRITE",
        "CBGSETSPRITE",
        "CBGREMOVERANGE",
        "GCREATEFROMFILE",
        "GFILLRECTANGLE",
        "GDRAWG",
        "GDRAWSPRITE",
        "GGETBRUSH",
        "GGETCOLOR",
        "GGETPEN",
    ] {
        assert!(is_implemented(resolve_id(name).unwrap()), "{name} should be implemented");
    }
    // GSAVE 归 SaveFile 且在 DEFERRED，仍不在放行面。
    assert!(!is_implemented(resolve_id("GSAVE").unwrap()));
    // W24-L4：SPRITECREATE 等 6 个像素/动画名随真实 SpritePort 后端放行；
    // SPRITEPOSX 等 8 个纯状态名由 sprite 台账实现。
    assert!(is_implemented(resolve_id("SPRITECREATE").unwrap()));
    assert!(is_implemented(resolve_id("SPRITEANIMEFRAME").unwrap()));
    assert!(is_implemented(resolve_id("SPRITEPOSX").unwrap()));
    // 放行面常量与活注册表/归属一致：仅宿主真实实现的 30 名放行。
    assert_eq!(GRAPHICS_DISPATCHED_NAMES.len(), 30);
    for name in GRAPHICS_DISPATCHED_NAMES {
        let id = resolve_id(name).unwrap_or_else(|| panic!("{name} not in live registry"));
        assert_eq!(handler_group(id), Some(StatefulGroup::Graphics), "{name} group");
        assert!(is_implemented(id), "{name} implemented");
    }
    for name in [
        "CHKFONT", "CLIENTHEIGHT", "CLIENTWIDTH", "GDASHSTYLE", "GDRAWGWITHMASK",
        "GDRAWGWITHROTATE", "GDRAWTEXT", "GGETFONT", "GGETFONTSIZE", "GGETFONTSTYLE",
        "GGETTEXTSIZE", "GSETFONT", "MOVETEXTBOX", "RESUMETEXTBOX",
    ] {
        assert!(!is_implemented(resolve_id(name).unwrap()), "{name} must not be advertised");
    }
    // Sprite 14 名（8 状态 + 6 像素/动画）全部可解析、归 Sprite 域且已放行。
    assert_eq!(SPRITE_DISPATCHED_NAMES.len(), 14);
    for name in SPRITE_DISPATCHED_NAMES {
        let id = resolve_id(name).unwrap_or_else(|| panic!("{name} not in live registry"));
        assert_eq!(handler_group(id), Some(StatefulGroup::Sprite), "{name} group");
        assert!(is_implemented(id), "{name} implemented");
    }
}

fn owner_name(o: Owner) -> &'static str {
    match o {
        Owner::Pure => "Pure",
        Owner::ExecEval => "ExecEval",
        Owner::Time => "Time",
        Owner::Rng => "Rng",
        Owner::Map => "Map",
        Owner::Audio => "Audio",
        Owner::Input => "Input",
        Owner::FlowProcess => "FlowProcess",
        Owner::Config => "Config",
        Owner::Debug => "Debug",
        Owner::Console => "Console",
        Owner::Variable => "Variable",
        Owner::MacroTable => "MacroTable",
        Owner::DataTable => "DataTable",
        Owner::Xml => "Xml",
        Owner::Sql => "Sql",
        Owner::Character => "Character",
        Owner::Entity => "Entity",
        Owner::SaveFile => "SaveFile",
        Owner::StyleState => "StyleState",
        Owner::Sprite => "Sprite",
        Owner::Graphics => "Graphics",
    }
}

fn group_name(g: StatefulGroup) -> &'static str {
    match g {
        StatefulGroup::Time => "Time",
        StatefulGroup::Rng => "Rng",
        StatefulGroup::Map => "Map",
        StatefulGroup::Audio => "Audio",
        StatefulGroup::Input => "Input",
        StatefulGroup::FlowProcess => "FlowProcess",
        StatefulGroup::Config => "Config",
        StatefulGroup::Debug => "Debug",
        StatefulGroup::Console => "Console",
        StatefulGroup::DataTable => "DataTable",
        StatefulGroup::StyleState => "StyleState",
        StatefulGroup::Sql => "Sql",
        StatefulGroup::SaveFile => "SaveFile",
        StatefulGroup::Character => "Character",
        StatefulGroup::Entity => "Entity",
        StatefulGroup::Sprite => "Sprite",
        StatefulGroup::Graphics => "Graphics",
        StatefulGroup::Variable => "Variable",
        StatefulGroup::Xml => "Xml",
        StatefulGroup::MacroTable => "MacroTable",
    }
}

#[test]
fn pure_oracle_names_route_away_from_stateful() {
    // 复用现有纯内建 oracle（只读，不改 golden）：其覆盖的 35 个名称不得被
    // 有状态层接管，否则接线后 `invoke_stateful` 会与 `invoke_pure` 抢同一批名称。
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/kernel-vectors/builtins/pure_vectors.tsv");
    let text = std::fs::read_to_string(&path).expect("pure_vectors.tsv must exist");
    let mut names: Vec<String> = Vec::new();
    let mut rows = 0usize;
    for line in text.lines() {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let name = line.split('\t').next().unwrap();
        rows += 1;
        if !names.iter().any(|n| n == name) {
            names.push(name.to_string());
        }
    }
    assert_eq!(rows, 256);
    // 夹具含大小写变体 MIN(×5)/Min/min（大小写不敏感解析到同一内建），
    // 原名去重 45、规范化后 43 个内建。
    assert_eq!(names.len(), 45);
    let mut canonical: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    for name in &names {
        let id = rusera_vm_tables::builtin_id_ci(name)
            .unwrap_or_else(|| panic!("oracle name {name} not in registry"));
        let canon = rusera_vm_tables::BUILTINS[id.0 as usize].name;
        canonical.insert(canon.to_string());
        assert_eq!(handler_group(id), None, "{name} must stay pure");
        assert_eq!(inventory::owner_of(canon), Some(Owner::Pure), "{canon} owner");
        assert!(!is_implemented(id));
    }
    assert_eq!(canonical.len(), 43);
}

#[test]
fn dispatch_rejects_non_stateful_and_unknown_names() {
    let mut state = StatefulState::new();
    let mut ctx = StatefulContext::new(Hosts::default(), &mut state);
    assert_eq!(handler_group(resolve_id("MIN").unwrap()), None);
    let msg = unsupported_msg(invoke_stateful(
        resolve_id("MIN").unwrap(),
        &[int(5), int(2)],
        &mut ctx,
    ));
    assert!(msg.contains("不属于有状态/宿主层"), "{msg}");
    assert_eq!(
        code_msg(call("NO_SUCH_BUILTIN", &[], &mut ctx)),
        "未定义的函数 NO_SUCH_BUILTIN"
    );
}

// ───────────── 时间 ─────────────

fn fixed_clock() -> FakeClock {
    FakeClock {
        now: HostDateTime {
            year: 2026,
            month: 12,
            day: 19,
            hour: 8,
            minute: 16,
            second: 24,
            millisecond: 123,
            ticks: 6_387_000_000_123_456_789,
        },
        calls: 0,
    }
}

#[test]
fn time_builtins_use_clock_port() {
    let mut clock = fixed_clock();
    let ticks = clock.now.ticks;
    let mut state = StatefulState::new();
    let mut ctx = StatefulContext::new(
        Hosts::builder().clock(&mut clock as &mut dyn ClockPort).build(),
        &mut state,
    );
    assert_eq!(int_of(call("GETTIME", &[], &mut ctx)), 20261219081624123);
    assert_eq!(str_of(call("GETTIMES", &[], &mut ctx)), "2026/12/19 08:16:24");
    assert_eq!(int_of(call("GETMILLISECOND", &[], &mut ctx)), ticks / 10_000);
    assert_eq!(int_of(call("GETSECOND", &[], &mut ctx)), ticks / 10_000_000);
    assert_eq!(ctx.hosts.clock_ref().map(|_| ()), Some(()));
    drop(ctx);
    assert_eq!(clock.calls, 4);
}

#[test]
fn time_arity_and_missing_port() {
    let mut clock = fixed_clock();
    let mut state = StatefulState::new();
    let mut ctx = StatefulContext::new(
        Hosts::builder().clock(&mut clock as &mut dyn ClockPort).build(),
        &mut state,
    );
    assert_eq!(code_msg(call("GETTIME", &[int(1)], &mut ctx)), "GETTIME函数: 不需要参数");
    assert_eq!(code_msg(call("GETTIMES", &[int(1)], &mut ctx)), "GETTIMES函数: 不需要参数");
    drop(ctx);

    let mut ctx = StatefulContext::new(Hosts::default(), &mut state);
    let msg = unsupported_msg(call("GETTIME", &[], &mut ctx));
    assert!(msg.contains("ClockPort"), "{msg}");
}

// ───────────── RAND ─────────────

#[test]
fn rand_bounds_and_errors() {
    let mut rng = FakeRng {
        bounds: Vec::new(),
        next: vec![4, 2, 0],
        cursor: 0,
    };
    let mut state = StatefulState::new();
    let mut ctx = StatefulContext::new(
        Hosts::builder().rng(&mut rng as &mut dyn RngPort).build(),
        &mut state,
    );
    // RAND(min, max) → next_rand(max - min) + min
    assert_eq!(int_of(call("RAND", &[int(1), int(10)], &mut ctx)), 5);
    // RAND(max) → min=0
    assert_eq!(int_of(call("RAND", &[int(5)], &mut ctx)), 2);
    // 2 参且首参省略槽 → min=0
    assert_eq!(int_of(call("RAND", &[None, int(7)], &mut ctx)), 0);
    drop(ctx);
    assert_eq!(rng.bounds, vec![9, 5, 7]);
    let cursor_after_ok = rng.cursor;
    assert_eq!(cursor_after_ok, 3, "RAND 成功调用才消耗随机端口");

    let mut ctx = StatefulContext::new(
        Hosts::builder().rng(&mut rng as &mut dyn RngPort).build(),
        &mut state,
    );
    assert_eq!(
        code_msg(call("RAND", &[int(0), int(0)], &mut ctx)),
        "函数RAND: 最大值被指定为0或0以下的值(0)"
    );
    assert_eq!(
        code_msg(call("RAND", &[int(-2)], &mut ctx)),
        "函数RAND: 最大值被指定为0或0以下的值(-2)"
    );
    assert_eq!(
        code_msg(call("RAND", &[int(5), int(3)], &mut ctx)),
        "函数RAND: 最大值被指定为小于或等于最小值的值(3)"
    );
    assert_eq!(
        code_msg(call("RAND", &[int(5), int(5)], &mut ctx)),
        "函数RAND: 最大值被指定为小于或等于最小值的值(5)"
    );
    // 出错时不得消耗随机数端口
    assert_eq!(rng.cursor, cursor_after_ok, "errors must not call rng port");
}

#[test]
fn rand_missing_port_and_type_errors() {
    let mut state = StatefulState::new();
    let mut ctx = StatefulContext::new(Hosts::default(), &mut state);
    let msg = unsupported_msg(call("RAND", &[int(5)], &mut ctx));
    assert!(msg.contains("RngPort"), "{msg}");
    assert_eq!(
        code_msg(call("RAND", &[strv("x")], &mut ctx)),
        "函数参数类型错误：需要数值"
    );
    assert_eq!(
        code_msg(call("RAND", &[int(1), int(2), int(3)], &mut ctx)),
        "RAND函数: 需要1个参数，但传入了3个"
    );
}

// ───────────── 输入 ─────────────

#[test]
fn input_key_toggle_and_triggered_edges() {
    let mut input = FakeInput::default();
    input.with(|d| {
        d.keys[65] = KeyInput {
            down: true,
            low_bit: true,
        }
    });
    let mut state = StatefulState::new();
    assert_eq!(state.key_toggle_at(65), Some(0));

    {
        let mut port = input.clone();
        let mut ctx = StatefulContext::new(
            Hosts::builder().input(&mut port as &mut dyn InputPort).build(),
            &mut state,
        );
        // GETKEY：down 即 1；toggle 写成 (low_bit)+1 = 2
        assert_eq!(int_of(call("GETKEY", &[int(65)], &mut ctx)), 1);
        // GETKEYTRIGGERED：old=2 new=2 → 无变化且 down → 0
        assert_eq!(int_of(call("GETKEYTRIGGERED", &[int(65)], &mut ctx)), 0);
        // low_bit 翻转为 false → new=1 != old=2，down → 1
        input.with(|d| d.keys[65].low_bit = false);
        assert_eq!(int_of(call("GETKEYTRIGGERED", &[int(65)], &mut ctx)), 1);
        // 再调用一次 old=new=1 → 0
        assert_eq!(int_of(call("GETKEYTRIGGERED", &[int(65)], &mut ctx)), 0);
        // 松开按键：down=false → GETKEY 0、GETKEYTRIGGERED 0（但 toggle 仍更新）
        input.with(|d| {
            d.keys[65] = KeyInput {
                down: false,
                low_bit: true,
            }
        });
        assert_eq!(int_of(call("GETKEY", &[int(65)], &mut ctx)), 0);
        assert_eq!(int_of(call("GETKEYTRIGGERED", &[int(65)], &mut ctx)), 0);
    }
    assert_eq!(state.key_toggle_at(65), Some(2));

    // 越界键码不改变 toggle、不查端口
    let calls_before = input.with(|d| d.key_state_calls);
    {
        let mut ctx = StatefulContext::new(
            Hosts::builder().input(&mut input as &mut dyn InputPort).build(),
            &mut state,
        );
        assert_eq!(int_of(call("GETKEY", &[int(256)], &mut ctx)), 0);
        assert_eq!(int_of(call("GETKEY", &[int(-1)], &mut ctx)), 0);
        assert_eq!(int_of(call("GETKEYTRIGGERED", &[int(999)], &mut ctx)), 0);
    }
    assert_eq!(input.with(|d| d.key_state_calls), calls_before);
    assert_eq!(state.key_toggle_at(65), Some(2));
    assert_eq!(state.key_toggle_at(0), Some(0));

    // latch：即便 down=false，ConsumeKeyLatch 命中仍返回 1
    input.with(|d| d.latch[66] = true);
    {
        let mut ctx = StatefulContext::new(
            Hosts::builder().input(&mut input as &mut dyn InputPort).build(),
            &mut state,
        );
        assert_eq!(int_of(call("GETKEYTRIGGERED", &[int(66)], &mut ctx)), 1);
        // latch 消耗后第二次回落 0
        assert_eq!(int_of(call("GETKEYTRIGGERED", &[int(66)], &mut ctx)), 0);
    }
    assert_eq!(input.with(|d| d.consumed.clone()), vec![66]);

    // 主窗口未激活：先返回 0，不看键码也不动 toggle，也不做类型校验
    input.with(|d| d.active = false);
    let calls_before = input.with(|d| d.key_state_calls);
    {
        let mut ctx = StatefulContext::new(
            Hosts::builder().input(&mut input as &mut dyn InputPort).build(),
            &mut state,
        );
        assert_eq!(int_of(call("GETKEY", &[int(65)], &mut ctx)), 0);
        assert_eq!(int_of(call("GETKEY", &[strv("x")], &mut ctx)), 0);
        assert_eq!(int_of(call("GETKEYTRIGGERED", &[None], &mut ctx)), 0);
    }
    assert_eq!(input.with(|d| d.key_state_calls), calls_before);
    assert_eq!(state.key_toggle_at(65), Some(2));

    // 激活状态下的类型错误
    input.with(|d| d.active = true);
    {
        let mut ctx = StatefulContext::new(
            Hosts::builder().input(&mut input as &mut dyn InputPort).build(),
            &mut state,
        );
        assert_eq!(
            code_msg(call("GETKEY", &[strv("x")], &mut ctx)),
            "函数参数类型错误：需要数值"
        );
        assert_eq!(
            code_msg(call("GETKEY", &[], &mut ctx)),
        "GETKEY函数: 需要1个参数，但传入了0个"
        );
    }
}

#[test]
fn input_readers_and_missing_port() {
    let mut input = FakeInput::default();
    input.with(|d| {
        d.x = 340;
        d.y = 720;
        d.button = "確定".to_string();
        d.skip = true;
        d.mes_skip = true;
        d.active = false;
    });
    let mut state = StatefulState::new();
    let mut ctx = StatefulContext::new(
        Hosts::builder().input(&mut input as &mut dyn InputPort).build(),
        &mut state,
    );
    assert_eq!(int_of(call("MOUSEX", &[], &mut ctx)), 340);
    assert_eq!(int_of(call("MOUSEY", &[], &mut ctx)), 720);
    assert_eq!(str_of(call("MOUSEB", &[], &mut ctx)), "確定");
    assert_eq!(int_of(call("ISACTIVE", &[], &mut ctx)), 0);
    assert_eq!(int_of(call("ISSKIP", &[], &mut ctx)), 1);
    assert_eq!(int_of(call("MESSKIP", &[], &mut ctx)), 1);
    assert_eq!(int_of(call("MOUSESKIP", &[], &mut ctx)), 1);
    assert_eq!(code_msg(call("MOUSEX", &[int(1)], &mut ctx)), "MOUSEX函数: 不需要参数");
    drop(ctx);

    let mut ctx = StatefulContext::new(Hosts::default(), &mut state);
    let msg = unsupported_msg(call("ISACTIVE", &[], &mut ctx));
    assert!(msg.contains("InputPort"), "{msg}");
}

// ───────────── 流式输入 / 热键 ─────────────

#[test]
fn flowinput_and_hotkey_state() {
    let mut proc = FakeProcess::default();
    let mut state = StatefulState::new();
    {
        let mut ctx = StatefulContext::new(
            Hosts::builder().process(&mut proc as &mut dyn ProcessPort).build(),
            &mut state,
        );
        // 1 参只改 def，其余保持原值
        assert_eq!(int_of(call("FLOWINPUT", &[int(7)], &mut ctx)), 0);
        // 4 参全量
        assert_eq!(
            int_of(call("FLOWINPUT", &[int(1), int(0), int(2), int(0)], &mut ctx)),
            0
        );
        // 省略中间槽：保持原值
        assert_eq!(
            int_of(call("FLOWINPUT", &[int(3), None, int(1)], &mut ctx)),
            0
        );
    }
    assert_eq!(
        proc.flow,
        FlowInputState {
            def: 3,
            input: false,
            can_skip: true,
            force_skip: false,
            string_mode: false,
            def_string: ErbStr::empty(),
        }
    );
    {
        let mut ctx = StatefulContext::new(
            Hosts::builder().process(&mut proc as &mut dyn ProcessPort).build(),
            &mut state,
        );
        assert_eq!(int_of(call("FLOWINPUTS", &[int(1)], &mut ctx)), 0);
        assert_eq!(int_of(call("FLOWINPUTS", &[int(0), strv("abc")], &mut ctx)), 0);
        assert_eq!(int_of(call("FLOWINPUTS", &[int(1), None], &mut ctx)), 0);
        assert_eq!(int_of(call("HOTKEY_STATE", &[int(1), int(2)], &mut ctx)), 0);
        assert_eq!(int_of(call("HOTKEY_STATE_INIT", &[int(9)], &mut ctx)), 0);
        // 端口错误必须原样上抛，不能把失败写成成功。
        let err = call("HOTKEY_STATE", &[int(-1), int(2)], &mut ctx).unwrap_err();
        match err {
            ErbError::Code { message, .. } => {
                assert!(message.to_string().contains("fake hotkey out of range"), "{message:?}")
            }
            other => panic!("expected CodeEE, got {other:?}"),
        }
        let err = call("HOTKEY_STATE_INIT", &[int(-1)], &mut ctx).unwrap_err();
        match err {
            ErbError::Code { message, .. } => {
                assert!(message.to_string().contains("fake hotkey init negative"), "{message:?}")
            }
            other => panic!("expected CodeEE, got {other:?}"),
        }
    }
    assert!(proc.flow.string_mode);
    assert_eq!(proc.flow.def_string.to_string(), "abc");
    assert_eq!(proc.hotkeys, vec![(1, 2)]);
    assert_eq!(proc.inits, vec![9]);

    let mut ctx = StatefulContext::new(
        Hosts::builder().process(&mut proc as &mut dyn ProcessPort).build(),
        &mut state,
    );
    // HOTKEY_STATE 表行 min=1 但 C# 必填第 2 参
    assert_eq!(
        code_msg(call("HOTKEY_STATE", &[int(1)], &mut ctx)),
        "HOTKEY_STATE函数: 第2个参数不能省略"
    );
    assert_eq!(
        code_msg(call("FLOWINPUT", &[], &mut ctx)),
        "FLOWINPUT函数: 需要1个参数，但传入了0个"
    );
    assert_eq!(
        code_msg(call("FLOWINPUTS", &[int(1), int(2)], &mut ctx)),
        "函数参数类型错误：需要字符串"
    );
    assert_eq!(
        code_msg(call("FLOWINPUT", &[strv("x")], &mut ctx)),
        "函数参数类型错误：需要数值"
    );
    // 出错的调用不得改状态
    drop(ctx);
    assert_eq!(proc.flow.def, 3);

    let mut ctx = StatefulContext::new(Hosts::default(), &mut state);
    let msg = unsupported_msg(call("FLOWINPUT", &[int(1)], &mut ctx));
    assert!(msg.contains("ProcessPort"), "{msg}");
}

// ───────────── 配置 ─────────────

#[test]
fn config_get_types_and_errors() {
    let mut cfg = FakeConfig {
        terms: vec![
            ("A".to_string(), ConfigTerm::Int(800)),
            ("B".to_string(), ConfigTerm::Str(ErbStr::from_str("hello"))),
        ],
    };
    let mut state = StatefulState::new();
    let mut ctx = StatefulContext::new(
        Hosts::builder().config(&mut cfg as &mut dyn ConfigPort).build(),
        &mut state,
    );
    assert_eq!(int_of(call("GETCONFIG", &[strv("A")], &mut ctx)), 800);
    assert_eq!(str_of(call("GETCONFIGS", &[strv("B")], &mut ctx)), "hello");
    assert_eq!(
        code_msg(call("GETCONFIG", &[strv("B")], &mut ctx)),
        "函数GETCONFIG: 类型错误 (请使用GETCONFIGS函数)"
    );
    assert_eq!(
        code_msg(call("GETCONFIGS", &[strv("A")], &mut ctx)),
        "函数GETCONFIGS: 类型错误 (请使用GETCONFIG函数)"
    );
    assert_eq!(
        code_msg(call("GETCONFIG", &[strv("nope")], &mut ctx)),
        "配置名\"nope\"非法"
    );
    assert_eq!(
        code_msg(call("GETCONFIG", &[strv("")], &mut ctx)),
        "函数GETCONFIG: 第1个参数是空字符串"
    );
    assert_eq!(
        code_msg(call("GETCONFIG", &[int(1)], &mut ctx)),
        "函数参数类型错误：需要字符串"
    );
    assert_eq!(
        code_msg(call("GETCONFIG", &[], &mut ctx)),
        "GETCONFIG函数: 需要1个参数，但传入了0个"
    );
    drop(ctx);

    let mut ctx = StatefulContext::new(Hosts::default(), &mut state);
    let msg = unsupported_msg(call("GETCONFIG", &[strv("A")], &mut ctx));
    assert!(msg.contains("ConfigPort"), "{msg}");
}

// ───────────── 调试 / 日志 ─────────────

#[test]
fn debug_builtins_and_outputlog_hide_flag() {
    let mut dbg = FakeDebug {
        doing: "EVENTTRAIN".to_string(),
        memory: Some(123_456),
        clear: Some(4096),
        logs: Vec::new(),
    };
    let mut state = StatefulState::new();
    {
        let mut ctx = StatefulContext::new(
            Hosts::builder().debug(&mut dbg as &mut dyn DebugPort).build(),
            &mut state,
        );
        assert_eq!(str_of(call("GETDOINGFUNCTION", &[], &mut ctx)), "EVENTTRAIN");
        assert_eq!(int_of(call("GETMEMORYUSAGE", &[], &mut ctx)), 123_456);
        assert_eq!(int_of(call("CLEARMEMORY", &[], &mut ctx)), 4096);
        assert_eq!(int_of(call("OUTPUTLOG", &[], &mut ctx)), 1);
        assert_eq!(int_of(call("OUTPUTLOG", &[strv("a.log")], &mut ctx)), 1);
        assert_eq!(
            int_of(call("OUTPUTLOG", &[strv("a.log"), int(1)], &mut ctx)),
            1
        );
        // hideInfo 仅 ==1 为 true（2 → false）
        assert_eq!(
            int_of(call("OUTPUTLOG", &[strv("b.log"), int(2)], &mut ctx)),
            1
        );
        // 第 1 参省略槽：filename 默认 ""
        assert_eq!(
            int_of(call("OUTPUTLOG", &[None, int(0)], &mut ctx)),
            1
        );
        assert_eq!(
            code_msg(call("OUTPUTLOG", &[int(1)], &mut ctx)),
            "函数参数类型错误：需要字符串"
        );
        assert_eq!(
            code_msg(call("OUTPUTLOG", &[strv("a"), strv("x")], &mut ctx)),
            "函数参数类型错误：需要数值"
        );
        assert_eq!(
            code_msg(call("OUTPUTLOG", &[strv("a"), int(0), int(0)], &mut ctx)),
        "OUTPUTLOG函数: 需要0个参数，但传入了3个"
        );
    }
    assert_eq!(
        dbg.logs,
        vec![
            ("".to_string(), false),
            ("a.log".to_string(), false),
            ("a.log".to_string(), true),
            ("b.log".to_string(), false),
            ("".to_string(), false),
        ]
    );

    // 异常口径（None）→ 0
    dbg.memory = None;
    dbg.clear = None;
    {
        let mut ctx = StatefulContext::new(
            Hosts::builder().debug(&mut dbg as &mut dyn DebugPort).build(),
            &mut state,
        );
        assert_eq!(int_of(call("GETMEMORYUSAGE", &[], &mut ctx)), 0);
        assert_eq!(int_of(call("CLEARMEMORY", &[], &mut ctx)), 0);
    }
    let mut ctx = StatefulContext::new(Hosts::default(), &mut state);
    let msg = unsupported_msg(call("GETDOINGFUNCTION", &[], &mut ctx));
    assert!(msg.contains("DebugPort"), "{msg}");
}

// ───────────── 控制台查询 ─────────────

#[test]
fn console_display_line_edges() {
    let mut console = FakeConsole {
        lines: vec!["a".to_string(), "b".to_string(), "c".to_string()],
        ..Default::default()
    };
    let mut state = StatefulState::new();
    {
        let mut ctx = StatefulContext::new(
            Hosts::builder().console(&mut console as &mut dyn ConsolePort).build(),
            &mut state,
        );
        assert_eq!(str_of(call("GETDISPLAYLINE", &[int(0)], &mut ctx)), "a");
        assert_eq!(str_of(call("GETDISPLAYLINE", &[int(2)], &mut ctx)), "c");
        assert_eq!(str_of(call("GETDISPLAYLINE", &[int(3)], &mut ctx)), "");
        assert_eq!(str_of(call("GETDISPLAYLINE", &[int(-1)], &mut ctx)), "c");
        assert_eq!(str_of(call("GETDISPLAYLINE", &[int(-3)], &mut ctx)), "a");
        assert_eq!(str_of(call("GETDISPLAYLINE", &[int(-4)], &mut ctx)), "");
        assert_eq!(
            str_of(call("GETDISPLAYLINE", &[int(i64::MIN)], &mut ctx)),
            ""
        );
        // 第 1 参省略槽 → 0（表行 omit 语义在层内兜底）
        assert_eq!(str_of(call("GETDISPLAYLINE", &[None], &mut ctx)), "a");
    }
    // 空行列表：任何下标都是 ""
    console.lines.clear();
    {
        let mut ctx = StatefulContext::new(
            Hosts::builder().console(&mut console as &mut dyn ConsolePort).build(),
            &mut state,
        );
        assert_eq!(str_of(call("GETDISPLAYLINE", &[int(0)], &mut ctx)), "");
        assert_eq!(str_of(call("GETDISPLAYLINE", &[int(-1)], &mut ctx)), "");
    }
}

#[test]
fn console_textbox_stbar_and_html() {
    let mut console = FakeConsole {
        empty: true,
        bars: vec![("KEY".to_string(), "[BAR]".to_string())],
        textbox: "init".to_string(),
        html_printed: vec![(2, "<b>x</b>".to_string())],
        printing: "<i>p</i>".to_string(),
        ..Default::default()
    };
    let mut state = StatefulState::new();
    {
        let mut ctx = StatefulContext::new(
            Hosts::builder().console(&mut console as &mut dyn ConsolePort).build(),
            &mut state,
        );
        assert_eq!(str_of(call("GETTEXTBOX", &[], &mut ctx)), "init");
        assert_eq!(
            int_of(call("SETTEXTBOX", &[strv("new")], &mut ctx)),
            1
        );
        assert_eq!(str_of(call("GETTEXTBOX", &[], &mut ctx)), "new");
        assert_eq!(int_of(call("LINEISEMPTY", &[], &mut ctx)), 1);
        assert_eq!(str_of(call("GETLINESTR", &[strv("KEY")], &mut ctx)), "[BAR]");
        assert_eq!(str_of(call("GETLINESTR", &[strv("OTHER")], &mut ctx)), "");
        assert_eq!(
            code_msg(call("GETLINESTR", &[strv("")], &mut ctx)),
            "函数GETLINESTR: 第1个参数是空字符串"
        );
        assert_eq!(
            code_msg(call("GETLINESTR", &[int(1)], &mut ctx)),
            "函数参数类型错误：需要字符串"
        );
        assert_eq!(
            str_of(call("HTML_GETPRINTEDSTR", &[int(2)], &mut ctx)),
            "<b>x</b>"
        );
        assert_eq!(str_of(call("HTML_GETPRINTEDSTR", &[int(0)], &mut ctx)), "");
        assert_eq!(
            code_msg(call("HTML_GETPRINTEDSTR", &[int(-1)], &mut ctx)),
            "函数HTML_GETPRINTEDSTR: 第1个参数被是负值(-1)"
        );
        assert_eq!(
            str_of(call("HTML_POPPRINTINGSTR", &[], &mut ctx)),
            "<i>p</i>"
        );
        assert_eq!(
            code_msg(call("SETTEXTBOX", &[int(1)], &mut ctx)),
            "函数参数类型错误：需要字符串"
        );
        assert_eq!(
            code_msg(call("SETTEXTBOX", &[], &mut ctx)),
        "SETTEXTBOX函数: 需要1个参数，但传入了0个"
        );
        assert_eq!(
            code_msg(call("GETTEXTBOX", &[int(1)], &mut ctx)),
            "GETTEXTBOX函数: 不需要参数"
        );
        // 参数校验失败不得改 textbox
        assert_eq!(console.textbox, "new");
    }
    drop(state);
    let mut default_state = StatefulState::new();
    let mut ctx = StatefulContext::new(Hosts::default(), &mut default_state);
    let msg = unsupported_msg(call("GETTEXTBOX", &[], &mut ctx));
    assert!(msg.contains("ConsolePort"), "{msg}");
}

// ───────────── 音频 ─────────────

#[test]
fn audio_exists_and_playing() {
    let mut audio = FakeAudio::new(2);
    audio.existing.push("a.ogg".to_string());
    audio.bgm_playing = true;
    audio.playing[0] = true;
    let mut state = StatefulState::new();
    let mut ctx = StatefulContext::new(
        Hosts::builder().audio(&mut audio as &mut dyn AudioPort).build(),
        &mut state,
    );
    assert_eq!(int_of(call("EXISTSOUND", &[strv("a.ogg")], &mut ctx)), 1);
    assert_eq!(int_of(call("EXISTSOUND", &[strv("b.ogg")], &mut ctx)), 0);
    assert_eq!(int_of(call("ISPLAYINGBGM", &[], &mut ctx)), 1);
    assert_eq!(int_of(call("ISPLAYINGSOUND", &[int(0)], &mut ctx)), 0);
    assert_eq!(int_of(call("ISPLAYINGSOUND", &[int(1)], &mut ctx)), -1);
    assert_eq!(int_of(call("ISPLAYINGSOUND", &[int(2)], &mut ctx)), -1);
    assert_eq!(int_of(call("ISPLAYINGSOUND", &[int(-1)], &mut ctx)), -1);
    assert_eq!(
        code_msg(call("ISPLAYINGSOUND", &[], &mut ctx)),
        "ISPLAYINGSOUND函数: 第1个参数不能省略"
    );
    assert_eq!(
        code_msg(call("EXISTSOUND", &[int(1)], &mut ctx)),
        "函数参数类型错误：需要字符串"
    );
    assert_eq!(
        code_msg(call("EXISTSOUND", &[strv("a"), strv("b")], &mut ctx)),
        "EXISTSOUND函数: 需要1个参数，但传入了2个"
    );
    assert_eq!(
        code_msg(call("ISPLAYINGBGM", &[int(1)], &mut ctx)),
        "ISPLAYINGBGM函数: 不需要参数"
    );
    drop(ctx);
    let mut ctx = StatefulContext::new(Hosts::default(), &mut state);
    let msg = unsupported_msg(call("EXISTSOUND", &[strv("a.ogg")], &mut ctx));
    assert!(msg.contains("AudioPort"), "{msg}");
}

#[test]
fn audio_bgm_and_sound_control_ops() {
    let mut audio = FakeAudio::new(2);
    let mut state = StatefulState::new();
    {
        let mut ctx = StatefulContext::new(
            Hosts::builder().audio(&mut audio as &mut dyn AudioPort).build(),
            &mut state,
        );
        // BGM：1 参 ops
        assert_eq!(int_of(call("BGMCONTROL", &[int(0)], &mut ctx)), 1);
        assert_eq!(int_of(call("BGMCONTROL", &[int(1)], &mut ctx)), 1);
        assert_eq!(int_of(call("BGMCONTROL", &[int(2)], &mut ctx)), 1);
        assert_eq!(int_of(call("BGMCONTROL", &[int(3)], &mut ctx)), -2);
        assert_eq!(int_of(call("BGMCONTROL", &[int(9)], &mut ctx)), -2);
        // BGM：变速
        assert_eq!(int_of(call("BGMCONTROL", &[int(3), int(150)], &mut ctx)), 1);
        assert_eq!(
            int_of(call("BGMCONTROL", &[int(3), int(150), int(0)], &mut ctx)),
            1
        );
        assert_eq!(
            int_of(call("BGMCONTROL", &[int(3), int(150), int(1)], &mut ctx)),
            1
        );
        assert_eq!(int_of(call("BGMCONTROL", &[int(0), int(5)], &mut ctx)), -2);
        // SOUND：2 参 ops
        assert_eq!(int_of(call("SOUNDCONTROL", &[int(0), int(0)], &mut ctx)), 1);
        assert_eq!(int_of(call("SOUNDCONTROL", &[int(0), int(1)], &mut ctx)), 1);
        assert_eq!(int_of(call("SOUNDCONTROL", &[int(0), int(2)], &mut ctx)), 1);
        assert_eq!(int_of(call("SOUNDCONTROL", &[int(0), int(5)], &mut ctx)), -2);
        // 通道越界先于 op 判断
        assert_eq!(int_of(call("SOUNDCONTROL", &[int(-1), int(0)], &mut ctx)), -1);
        assert_eq!(int_of(call("SOUNDCONTROL", &[int(2), int(0)], &mut ctx)), -1);
        assert_eq!(
            int_of(call("SOUNDCONTROL", &[int(2), int(99), int(1), int(1)], &mut ctx)),
            -1
        );
        // SOUND：变速（第 3 参省略 → 保留音调）
        assert_eq!(int_of(call("SOUNDCONTROL", &[int(0), int(3), int(120)], &mut ctx)), 1);
        assert_eq!(
            int_of(call("SOUNDCONTROL", &[int(1), int(3), int(80), int(1)], &mut ctx)),
            1
        );
        assert_eq!(
            int_of(call("SOUNDCONTROL", &[int(0), int(3), int(80), int(0)], &mut ctx)),
            1
        );
        // 3 参非变速 → -2
        assert_eq!(int_of(call("SOUNDCONTROL", &[int(0), int(0), int(1)], &mut ctx)), -2);
        assert_eq!(
            code_msg(call("SOUNDCONTROL", &[int(0)], &mut ctx)),
        "SOUNDCONTROL函数: 需要2个参数，但传入了1个"
        );
        assert_eq!(
            code_msg(call("BGMCONTROL", &[], &mut ctx)),
        "BGMCONTROL函数: 需要1个参数，但传入了0个"
        );
    }
    use AudioChannel::{Bgm, Sound};
    use AudioCommand::{Pause, Resume, SetSpeed, Stop};
    assert_eq!(
        audio.applied,
        vec![
            (Bgm, Pause),
            (Bgm, Resume),
            (Bgm, Stop),
            (Bgm, SetSpeed { speed_percent: 150, preserve_pitch: true }),
            (Bgm, SetSpeed { speed_percent: 150, preserve_pitch: true }),
            (Bgm, SetSpeed { speed_percent: 150, preserve_pitch: false }),
            (Sound(0), Pause),
            (Sound(0), Resume),
            (Sound(0), Stop),
            (Sound(0), SetSpeed { speed_percent: 120, preserve_pitch: true }),
            (Sound(1), SetSpeed { speed_percent: 80, preserve_pitch: false }),
            (Sound(0), SetSpeed { speed_percent: 80, preserve_pitch: true }),
        ]
    );
}

#[test]
fn audio_info_full_form() {
    let mut audio = FakeAudio::new(2);
    audio.infos.insert(
        AudioChannel::Bgm,
        SoundInfo {
            total_ms: 90_000,
            current_ms: 12_345,
            playing: true,
            volume: 80,
            speed_percent: 150,
        },
    );
    audio.infos.insert(
        AudioChannel::Sound(0),
        SoundInfo {
            total_ms: 1_000,
            current_ms: 10,
            playing: false,
            volume: 50,
            speed_percent: 100,
        },
    );
    let mut state = StatefulState::new();
    let mut audio_result = FakeInt1dResult::default();
    let writes = audio_result.writes.clone();
    let mut ctx = StatefulContext::new(
        Hosts::builder().audio(&mut audio as &mut dyn AudioPort).result(&mut audio_result as &mut dyn ResultPort).build(),
        &mut state,
    );
    assert_eq!(int_of(call("GETSOUNDORBGMINFO", &[int(-1), int(1)], &mut ctx)), 90_000);
    assert_eq!(int_of(call("GETSOUNDORBGMINFO", &[int(-1), int(2)], &mut ctx)), 12_345);
    assert_eq!(int_of(call("GETSOUNDORBGMINFO", &[int(-1), int(3)], &mut ctx)), 1);
    assert_eq!(int_of(call("GETSOUNDORBGMINFO", &[int(-1), int(4)], &mut ctx)), 80);
    assert_eq!(int_of(call("GETSOUNDORBGMINFO", &[int(-1), int(5)], &mut ctx)), 150);
    assert_eq!(int_of(call("GETSOUNDORBGMINFO", &[int(-1), int(6)], &mut ctx)), 0);
    assert_eq!(int_of(call("GETSOUNDORBGMINFO", &[int(-1), int(0)], &mut ctx)), 0);
    assert_eq!(int_of(call("GETSOUNDORBGMINFO", &[int(0), int(2)], &mut ctx)), 10);
    assert_eq!(int_of(call("GETSOUNDORBGMINFO", &[int(0), int(3)], &mut ctx)), 0);
    assert_eq!(int_of(call("GETSOUNDORBGMINFO", &[int(0), int(1)], &mut ctx)), 1_000);
    // 通道越界（含 -2）→ 0
    assert_eq!(int_of(call("GETSOUNDORBGMINFO", &[int(2), int(1)], &mut ctx)), 0);
    assert_eq!(int_of(call("GETSOUNDORBGMINFO", &[int(-2), int(1)], &mut ctx)), 0);
    // 合法通道但宿主未给 Sound 对象 → 0
    assert_eq!(int_of(call("GETSOUNDORBGMINFO", &[int(1), int(1)], &mut ctx)), 0);
    // 第 2 参省略（槽缺失）→ 写 RESULT_ARRAY[0..4] 并返回 [0] 总长（C# 8811-8816）。
    assert_eq!(int_of(call("GETSOUNDORBGMINFO", &[int(-1)], &mut ctx)), 90_000);
    assert_eq!(
        writes.borrow().as_slice(),
        &[(0, 90_000), (1, 12_345), (2, 1), (3, 80), (4, 150)]
    );
    // 显式 null 槽（Some(None)）同省略形式。
    writes.borrow_mut().clear();
    assert_eq!(int_of(call("GETSOUNDORBGMINFO", &[int(-1), None], &mut ctx)), 90_000);
    assert_eq!(
        writes.borrow().as_slice(),
        &[(0, 90_000), (1, 12_345), (2, 1), (3, 80), (4, 150)]
    );
    // 合法通道但宿主未给 Sound 对象 → 0，且不写数组（C# sound==null 先于数组写）。
    writes.borrow_mut().clear();
    assert_eq!(int_of(call("GETSOUNDORBGMINFO", &[int(1)], &mut ctx)), 0);
    assert!(writes.borrow().is_empty());
    assert_eq!(
        code_msg(call("GETSOUNDORBGMINFO", &[int(0), int(1), int(1)], &mut ctx)),
        "GETSOUNDORBGMINFO函数: 需要1个参数，但传入了3个"
    );
    assert_eq!(
        code_msg(call("GETSOUNDORBGMINFO", &[], &mut ctx)),
        "GETSOUNDORBGMINFO函数: 需要1个参数，但传入了0个"
    );
}

#[test]
fn audio_info_omitted_form_without_result_port_fails_closed() {
    let mut audio = FakeAudio::new(1);
    audio.infos.insert(
        AudioChannel::Bgm,
        SoundInfo {
            total_ms: 100,
            current_ms: 1,
            playing: false,
            volume: 10,
            speed_percent: 100,
        },
    );
    let mut state = StatefulState::new();
    // 不注入 result 端口：省略第 2 参的数组形式必须 fail-closed，不假装写回。
    let mut ctx = StatefulContext::new(
        Hosts::builder().audio(&mut audio as &mut dyn AudioPort).build(),
        &mut state,
    );
    let msg = unsupported_msg(call("GETSOUNDORBGMINFO", &[int(-1)], &mut ctx));
    assert!(msg.contains("ResultPort"), "{msg}");
}

// ───────────── MAP ─────────────

#[test]
fn map_crud_and_insertion_order() {
    let mut state = StatefulState::new();
    let mut ctx = StatefulContext::new(Hosts::default(), &mut state);
    assert_eq!(int_of(call("MAP_CREATE", &[strv("m")], &mut ctx)), 1);
    assert_eq!(int_of(call("MAP_CREATE", &[strv("m")], &mut ctx)), 0);
    assert_eq!(int_of(call("MAP_EXIST", &[strv("m")], &mut ctx)), 1);
    assert_eq!(int_of(call("MAP_EXIST", &[strv("none")], &mut ctx)), 0);

    assert_eq!(int_of(call("MAP_SET", &[strv("m"), strv("a"), strv("1")], &mut ctx)), 1);
    assert_eq!(int_of(call("MAP_SET", &[strv("m"), strv("b"), strv("2")], &mut ctx)), 1);
    assert_eq!(int_of(call("MAP_SET", &[strv("m"), strv("c"), strv("3")], &mut ctx)), 1);
    assert_eq!(str_of(call("MAP_GET", &[strv("m"), strv("a")], &mut ctx)), "1");
    assert_eq!(str_of(call("MAP_GET", &[strv("m"), strv("zz")], &mut ctx)), "");
    // 覆盖已存在键：保持原位
    assert_eq!(int_of(call("MAP_SET", &[strv("m"), strv("a"), strv("9")], &mut ctx)), 1);
    assert_eq!(str_of(call("MAP_GET", &[strv("m"), strv("a")], &mut ctx)), "9");
    assert_eq!(str_of(call("MAP_GETKEYS", &[strv("m")], &mut ctx)), "a,b,c");
    assert_eq!(int_of(call("MAP_SIZE", &[strv("m")], &mut ctx)), 3);
    assert_eq!(int_of(call("MAP_HAS", &[strv("m"), strv("a")], &mut ctx)), 1);
    assert_eq!(int_of(call("MAP_HAS", &[strv("m"), strv("zz")], &mut ctx)), 0);

    // 删除 b 后重插：排到末尾
    assert_eq!(int_of(call("MAP_REMOVE", &[strv("m"), strv("b")], &mut ctx)), 1);
    assert_eq!(int_of(call("MAP_REMOVE", &[strv("m"), strv("missing")], &mut ctx)), 1);
    assert_eq!(str_of(call("MAP_GETKEYS", &[strv("m")], &mut ctx)), "a,c");
    assert_eq!(int_of(call("MAP_SIZE", &[strv("m")], &mut ctx)), 2);
    assert_eq!(int_of(call("MAP_HAS", &[strv("m"), strv("b")], &mut ctx)), 0);
    assert_eq!(int_of(call("MAP_SET", &[strv("m"), strv("b"), strv("2")], &mut ctx)), 1);
    assert_eq!(str_of(call("MAP_GETKEYS", &[strv("m")], &mut ctx)), "a,c,b");

    // 清空
    assert_eq!(int_of(call("MAP_CLEAR", &[strv("m")], &mut ctx)), 1);
    assert_eq!(int_of(call("MAP_SIZE", &[strv("m")], &mut ctx)), 0);
    assert_eq!(str_of(call("MAP_GETKEYS", &[strv("m")], &mut ctx)), "");
    assert_eq!(str_of(call("MAP_GET", &[strv("m"), strv("a")], &mut ctx)), "");

    // 释放
    assert_eq!(int_of(call("MAP_RELEASE", &[strv("m")], &mut ctx)), 1);
    assert_eq!(int_of(call("MAP_EXIST", &[strv("m")], &mut ctx)), 0);
    // 释放不存在的表仍返回 1
    assert_eq!(int_of(call("MAP_RELEASE", &[strv("m")], &mut ctx)), 1);

    // Unicode 名/键/值（UTF-16 等值）
    assert_eq!(int_of(call("MAP_CREATE", &[strv("表")], &mut ctx)), 1);
    assert_eq!(int_of(call("MAP_SET", &[strv("表"), strv("键"), strv("值")], &mut ctx)), 1);
    assert_eq!(str_of(call("MAP_GET", &[strv("表"), strv("键")], &mut ctx)), "值");
    assert_eq!(str_of(call("MAP_GETKEYS", &[strv("表")], &mut ctx)), "键");
}

#[test]
fn map_xml_and_tostring() {
    let mut state = StatefulState::new();
    let mut ctx = StatefulContext::new(Hosts::default(), &mut state);
    assert_eq!(int_of(call("MAP_CREATE", &[strv("m")], &mut ctx)), 1);
    for (k, v) in [("a", "1"), ("b", "2"), ("c", "3")] {
        assert_eq!(
            int_of(call("MAP_SET", &[strv("m"), strv(k), strv(v)], &mut ctx)),
            1
        );
    }
    assert_eq!(
        str_of(call("MAP_TOXML", &[strv("m")], &mut ctx)),
        "<map><p><k>a</k><v>1</v></p><p><k>b</k><v>2</v></p><p><k>c</k><v>3</v></p></map>"
    );
    assert_eq!(
        str_of(call("MAP_TOSTRING", &[strv("m")], &mut ctx)),
        "a=1,b=2,c=3"
    );
    assert_eq!(
        str_of(call("MAP_TOSTRING", &[strv("m"), strv(";")], &mut ctx)),
        "a=1;b=2;c=3"
    );
    assert_eq!(
        str_of(call("MAP_TOSTRING", &[strv("m"), strv(";"), strv(":")], &mut ctx)),
        "a:1;b:2;c:3"
    );
    // 第 2 参省略槽 → sep 缺省 ","
    assert_eq!(
        str_of(call("MAP_TOSTRING", &[strv("m"), None, strv(":")], &mut ctx)),
        "a:1,b:2,c:3"
    );

    // 不转义：C# 直接拼 sb.Append
    assert_eq!(int_of(call("MAP_CREATE", &[strv("raw")], &mut ctx)), 1);
    assert_eq!(
        int_of(call("MAP_SET", &[strv("raw"), strv("<&>"), strv("\"x\"")], &mut ctx)),
        1
    );
    assert_eq!(
        str_of(call("MAP_TOXML", &[strv("raw")], &mut ctx)),
        "<map><p><k><&></k><v>\"x\"</v></p></map>"
    );
    assert_eq!(
        str_of(call("MAP_TOSTRING", &[strv("raw"), strv(""), strv("")], &mut ctx)),
        "<&>\"x\""
    );
    // 参数类型
    assert_eq!(
        code_msg(call("MAP_TOSTRING", &[strv("m"), int(1)], &mut ctx)),
        "函数参数类型错误：需要字符串"
    );
    assert_eq!(
        code_msg(call("MAP_CREATE", &[int(1)], &mut ctx)),
        "函数参数类型错误：需要字符串"
    );
}

#[test]
fn map_merge_removeif_findkey() {
    let mut result = FakeResult::default();
    let res = result.clone();
    let mut state = StatefulState::new();
    {
        let mut ctx = StatefulContext::new(
            Hosts::builder().result(&mut result as &mut dyn ResultPort).build(),
            &mut state,
        );
        // 准备 dest/src
        assert_eq!(int_of(call("MAP_CREATE", &[strv("dest")], &mut ctx)), 1);
        for (k, v) in [("a", "1"), ("b", "2"), ("c", "3")] {
            assert_eq!(
                int_of(call("MAP_SET", &[strv("dest"), strv(k), strv(v)], &mut ctx)),
                1
            );
        }
        assert_eq!(int_of(call("MAP_CREATE", &[strv("src")], &mut ctx)), 1);
        for (k, v) in [("b", "20"), ("d", "4"), ("x", "5")] {
            assert_eq!(
                int_of(call("MAP_SET", &[strv("src"), strv(k), strv(v)], &mut ctx)),
                1
            );
        }
        assert_eq!(
            int_of(call("MAP_MERGE", &[strv("dest"), strv("src")], &mut ctx)),
            1
        );
        assert_eq!(str_of(call("MAP_GETKEYS", &[strv("dest")], &mut ctx)), "a,b,c,d,x");
        assert_eq!(str_of(call("MAP_GET", &[strv("dest"), strv("b")], &mut ctx)), "20");
        assert_eq!(int_of(call("MAP_SIZE", &[strv("dest")], &mut ctx)), 5);
        // 任一表缺失 → 0；自合并 → 1 且不变
        assert_eq!(
            int_of(call("MAP_MERGE", &[strv("dest"), strv("nope")], &mut ctx)),
            0
        );
        assert_eq!(
            int_of(call("MAP_MERGE", &[strv("nope"), strv("src")], &mut ctx)),
            0
        );
        assert_eq!(
            int_of(call("MAP_MERGE", &[strv("dest"), strv("dest")], &mut ctx)),
            1
        );
        assert_eq!(int_of(call("MAP_SIZE", &[strv("dest")], &mut ctx)), 5);

        // MAP_REMOVEIF
        assert_eq!(int_of(call("MAP_CREATE", &[strv("r")], &mut ctx)), 1);
        for (k, v) in [("k1", "v1"), ("k2", "v2"), ("k3", "xx"), ("other", "vv")] {
            assert_eq!(
                int_of(call("MAP_SET", &[strv("r"), strv(k), strv(v)], &mut ctx)),
                1
            );
        }
        assert_eq!(
            int_of(call("MAP_REMOVEIF", &[strv("r"), strv("v"), strv("NOPE")], &mut ctx)),
            -1
        );
        assert_eq!(int_of(call("MAP_SIZE", &[strv("r")], &mut ctx)), 4);
        assert_eq!(
            int_of(call("MAP_REMOVEIF", &[strv("r"), strv("vv"), strv("VAL_EQ")], &mut ctx)),
            1
        );
        assert_eq!(str_of(call("MAP_GETKEYS", &[strv("r")], &mut ctx)), "k1,k2,k3");
        assert_eq!(
            int_of(call("MAP_REMOVEIF", &[strv("r"), strv("v1"), strv("VAL_NE")], &mut ctx)),
            2
        );
        assert_eq!(str_of(call("MAP_GETKEYS", &[strv("r")], &mut ctx)), "k1");
        assert_eq!(
            int_of(call("MAP_REMOVEIF", &[strv("r"), strv("k"), strv("KEY_PREFIX")], &mut ctx)),
            1
        );
        assert_eq!(int_of(call("MAP_SIZE", &[strv("r")], &mut ctx)), 0);
        // 其余模式
        assert_eq!(int_of(call("MAP_CREATE", &[strv("r2")], &mut ctx)), 1);
        for (k, v) in [("ab", "x1"), ("cb", "x2"), ("cd", "y")] {
            assert_eq!(
                int_of(call("MAP_SET", &[strv("r2"), strv(k), strv(v)], &mut ctx)),
                1
            );
        }
        assert_eq!(
            int_of(call("MAP_REMOVEIF", &[strv("r2"), strv("x"), strv("VAL_CONTAINS")], &mut ctx)),
            2
        );
        assert_eq!(str_of(call("MAP_GETKEYS", &[strv("r2")], &mut ctx)), "cd");
        assert_eq!(
            int_of(call("MAP_REMOVEIF", &[strv("r2"), strv("d"), strv("KEY_SUFFIX")], &mut ctx)),
            1
        );
        assert_eq!(int_of(call("MAP_SIZE", &[strv("r2")], &mut ctx)), 0);

        // MAP_FINDKEY
        assert_eq!(int_of(call("MAP_CREATE", &[strv("f")], &mut ctx)), 1);
        for (k, v) in [("alpha", "1"), ("beta", "2"), ("a,b", "3"), ("gamma", "12")] {
            assert_eq!(
                int_of(call("MAP_SET", &[strv("f"), strv(k), strv(v)], &mut ctx)),
                1
            );
        }
        let find = |needle: &str, mode: &str, ctx: &mut StatefulContext<'_>, res: &FakeResult| -> String {
            let before = res.values().len();
            let out = str_of(call(
                "MAP_FINDKEY",
                &[strv("f"), strv(needle), strv(mode)],
                ctx,
            ));
            assert_eq!(res.values().len(), before + 1, "MAP_FINDKEY must write RESULT once");
            out
        };
        let out = find("a", "KEY_CONTAINS", &mut ctx, &res);
        assert_eq!(out, "alpha,beta,a,b,gamma");
        assert_eq!(*res.values().last().unwrap(), 5);
        let out = find("a", "KEY_PREFIX", &mut ctx, &res);
        assert_eq!(out, "alpha,a,b");
        assert_eq!(*res.values().last().unwrap(), 3);
        let out = find("a", "KEY_SUFFIX", &mut ctx, &res);
        assert_eq!(out, "alpha,beta,gamma");
        assert_eq!(*res.values().last().unwrap(), 3);
        let out = find("1", "VAL_CONTAINS", &mut ctx, &res);
        assert_eq!(out, "alpha,gamma");
        assert_eq!(*res.values().last().unwrap(), 2);
        let out = find("2", "VAL_EQ", &mut ctx, &res);
        assert_eq!(out, "beta");
        assert_eq!(*res.values().last().unwrap(), 1);
        // 无匹配："" + RESULT=0
        let out = find("zzz", "KEY_PREFIX", &mut ctx, &res);
        assert_eq!(out, "");
        assert_eq!(*res.values().last().unwrap(), 0);
        // VAL_NE 不在 FINDKEY 支持集合（C# allow_ne=false）→ "" + RESULT=0
        let out = find("2", "VAL_NE", &mut ctx, &res);
        assert_eq!(out, "");
        assert_eq!(*res.values().last().unwrap(), 0);

        // 表缺失："" 且不写 RESULT
        let before = res.values().len();
        assert_eq!(
            str_of(call(
                "MAP_FINDKEY",
                &[strv("nope"), strv("a"), strv("KEY_CONTAINS")],
                &mut ctx
            )),
            ""
        );
        assert_eq!(res.values().len(), before);
        assert_eq!(
            code_msg(call("MAP_FINDKEY", &[strv("f"), strv("a")], &mut ctx)),
            "MAP_FINDKEY函数: 需要3个参数，但传入了2个"
        );
    }
}

#[test]
fn map_missing_map_deferred_and_state_isolation() {
    let mut state = StatefulState::new();
    let mut other = StatefulState::new();
    let mut ctx = StatefulContext::new(Hosts::default(), &mut state);
    // 表缺失口径
    assert_eq!(int_of(call("MAP_SET", &[strv("nope"), strv("k"), strv("v")], &mut ctx)), -1);
    assert_eq!(int_of(call("MAP_HAS", &[strv("nope"), strv("k")], &mut ctx)), -1);
    assert_eq!(int_of(call("MAP_REMOVE", &[strv("nope"), strv("k")], &mut ctx)), -1);
    assert_eq!(int_of(call("MAP_CLEAR", &[strv("nope")], &mut ctx)), -1);
    assert_eq!(int_of(call("MAP_SIZE", &[strv("nope")], &mut ctx)), -1);
    assert_eq!(str_of(call("MAP_GET", &[strv("nope"), strv("k")], &mut ctx)), "");
    assert_eq!(str_of(call("MAP_GETKEYS", &[strv("nope")], &mut ctx)), "");
    assert_eq!(str_of(call("MAP_TOXML", &[strv("nope")], &mut ctx)), "");
    assert_eq!(str_of(call("MAP_TOSTRING", &[strv("nope")], &mut ctx)), "");
    // MAP_FROMXML 缺表先判存在 → 0（不解析 XML，Kotlin :564）。
    assert_eq!(int_of(call("MAP_FROMXML", &[strv("nope"), strv("<map/>")], &mut ctx)), 0);
    assert_eq!(
        int_of(call("MAP_REMOVEIF", &[strv("nope"), strv("a"), strv("KEY_PREFIX")], &mut ctx)),
        0
    );

    // MAP_GETKEYS 2/3 参已落地（W28-L2）：本 ctx 未注 VariableStorePort，2 参写
    // RESULTS fail-closed 报缺端口；3 参值参通道丢失目标数组 VarRef 身份，仍由 exec
    // evalRef Map 通道承接（写回语义见 tests/map_getkeys_ref.rs）。
    assert_eq!(int_of(call("MAP_CREATE", &[strv("m")], &mut ctx)), 1);
    let msg = unsupported_msg(call("MAP_GETKEYS", &[strv("m"), int(1)], &mut ctx));
    assert!(msg.contains("VariableStorePort"), "{msg}");
    let msg = unsupported_msg(call("MAP_GETKEYS", &[strv("m"), int(1), strv("arr")], &mut ctx));
    assert!(msg.contains("evalRef"), "{msg}");
    // MAP_FROMXML 已落地（W26-L2）：空 map 根成功 no-op 返 1。
    assert_eq!(int_of(call("MAP_FROMXML", &[strv("m"), strv("<map/>")], &mut ctx)), 1);
    assert_eq!(
        code_msg(call("MAP_SET", &[strv("m"), strv("a")], &mut ctx)),
        "MAP_SET函数: 需要3个参数，但传入了2个"
    );
    assert!(is_implemented(resolve_id("MAP_FROMXML").unwrap()));

    // 同一 state 内存在；另一 state 隔离
    assert_eq!(int_of(call("MAP_EXIST", &[strv("m")], &mut ctx)), 1);
    let mut ctx2 = StatefulContext::new(Hosts::default(), &mut other);
    assert_eq!(int_of(call("MAP_EXIST", &[strv("m")], &mut ctx2)), 0);

    // 缺 ResultPort：MAP_FINDKEY 报 Unsupported
    assert_eq!(int_of(call("MAP_SET", &[strv("m"), strv("k"), strv("v")], &mut ctx)), 1);
    let msg = unsupported_msg(call(
        "MAP_FINDKEY",
        &[strv("m"), strv("k"), strv("KEY_CONTAINS")],
        &mut ctx,
    ));
    assert!(msg.contains("ResultPort"), "{msg}");
}

// ───────────── 缺端口统一口径 ─────────────

#[test]
fn every_stateful_group_reports_missing_port() {
    let mut state = StatefulState::new();
    // 每个域一条合法实参调用（arity 通过后才会碰端口）
    let cases: Vec<(&str, Vec<Option<Value>>, &str)> = vec![
        ("GETTIME", vec![], "ClockPort"),
        ("RAND", vec![int(5)], "RngPort"),
        ("ISPLAYINGBGM", vec![], "AudioPort"),
        ("ISACTIVE", vec![], "InputPort"),
        ("HOTKEY_STATE_INIT", vec![int(1)], "ProcessPort"),
        ("GETCONFIG", vec![strv("A")], "ConfigPort"),
        ("GETMEMORYUSAGE", vec![], "DebugPort"),
        ("GETTEXTBOX", vec![], "ConsolePort"),
    ];
    for (name, args, port) in &cases {
        let mut ctx = StatefulContext::new(Hosts::default(), &mut state);
        let msg = unsupported_msg(call(name, args, &mut ctx));
        assert!(msg.contains(port), "{name}: {msg}");
    }
    // 缺 ResultPort 的 MAP_FINDKEY：建表后用默认端口调用
    let mut ctx = StatefulContext::new(Hosts::default(), &mut state);
    assert_eq!(int_of(call("MAP_CREATE", &[strv("m")], &mut ctx)), 1);
    assert_eq!(int_of(call("MAP_SET", &[strv("m"), strv("k"), strv("v")], &mut ctx)), 1);
    let msg = unsupported_msg(call(
        "MAP_FINDKEY",
        &[strv("m"), strv("k"), strv("KEY_CONTAINS")],
        &mut ctx,
    ));
    assert!(msg.contains("ResultPort"), "{msg}");
}

// ───────────── DataTable（Kotlin MapDataTableMethods 对照） ─────────────

fn dt_ctx<'a>(clock: &'a mut FakeClock, state: &'a mut StatefulState) -> StatefulContext<'a> {
    StatefulContext::new(
        Hosts::builder().clock(clock).build(),
        state,
    )
}

#[test]
fn dt_create_exist_release_clear_lifecycle() {
    let mut clock = fixed_clock();
    let mut state = StatefulState::new();
    let mut ctx = StatefulContext::new(
        Hosts::builder().clock(&mut clock as &mut dyn ClockPort).build(),
        &mut state,
    );
    assert_eq!(int_of(call("DT_EXIST", &[strv("T")], &mut ctx)), 0);
    assert_eq!(int_of(call("DT_CREATE", &[strv("T")], &mut ctx)), 1);
    assert_eq!(int_of(call("DT_CREATE", &[strv("T")], &mut ctx)), 0);
    assert_eq!(int_of(call("DT_EXIST", &[strv("T")], &mut ctx)), 1);
    assert_eq!(int_of(call("DT_COLUMN_LENGTH", &[strv("T")], &mut ctx)), 1);
    assert_eq!(int_of(call("DT_ROW_LENGTH", &[strv("T")], &mut ctx)), 0);
    assert_eq!(int_of(call("DT_CLEAR", &[strv("T")], &mut ctx)), 1);
    assert_eq!(int_of(call("DT_CLEAR", &[strv("missing")], &mut ctx)), -1);
    assert_eq!(int_of(call("DT_RELEASE", &[strv("T")], &mut ctx)), 1);
    assert_eq!(int_of(call("DT_RELEASE", &[strv("T")], &mut ctx)), 1);
    assert_eq!(int_of(call("DT_EXIST", &[strv("T")], &mut ctx)), 0);
}

#[test]
fn dt_columns_rows_cells_and_clamping() {
    let mut clock = fixed_clock();
    let ticks = clock.now.ticks;
    let mut state = StatefulState::new();
    let mut ctx = dt_ctx(&mut clock, &mut state);
    assert_eq!(int_of(call("DT_CREATE", &[strv("T")], &mut ctx)), 1);
    // 类型：第 3 参字符串走 NameToType，整数走 IntToCode；不支持的类型 CodeEE。
    assert_eq!(int_of(call("DT_COLUMN_ADD", &[strv("T"), strv("S"), strv("string")], &mut ctx)), 1);
    assert_eq!(int_of(call("DT_COLUMN_ADD", &[strv("T"), strv("B"), int(1)], &mut ctx)), 1);
    assert_eq!(int_of(call("DT_COLUMN_ADD", &[strv("T"), strv("S")], &mut ctx)), 0);
    assert_eq!(code_msg(call("DT_COLUMN_ADD", &[strv("T"), strv("Z"), int(99)], &mut ctx)), "函数 DT_COLUMN_ADD 指定了不支持的类型");
    assert_eq!(int_of(call("DT_COLUMN_ADD", &[strv("missing"), strv("X")], &mut ctx)), -1);
    assert_eq!(int_of(call("DT_COLUMN_LENGTH", &[strv("T")], &mut ctx)), 3);
    assert_eq!(int_of(call("DT_COLUMN_EXIST", &[strv("T"), strv("S")], &mut ctx)), 5);
    assert_eq!(int_of(call("DT_COLUMN_EXIST", &[strv("T"), strv("B")], &mut ctx)), 1);
    assert_eq!(int_of(call("DT_COLUMN_EXIST", &[strv("T"), strv("nope")], &mut ctx)), 0);

    let row1 = int_of(call("DT_ROW_ADD", &[strv("T"), strv("S"), strv("hello"), strv("B"), int(300)], &mut ctx));
    assert_eq!(row1, ticks);
    assert_eq!(int_of(call("DT_ROW_LENGTH", &[strv("T")], &mut ctx)), 1);
    // 饱和截断：INT8 300 → 127。
    assert_eq!(int_of(call("DT_CELL_GET", &[strv("T"), int(0), strv("B")], &mut ctx)), 127);
    assert_eq!(str_of(call("DT_CELL_GETS", &[strv("T"), int(0), strv("S")], &mut ctx)), "hello");
    assert_eq!(str_of(call("DT_CELL_GETS", &[strv("T"), int(0), strv("B")], &mut ctx)), "127");
    assert_eq!(int_of(call("DT_CELL_ISNULL", &[strv("T"), int(0), strv("S")], &mut ctx)), 0);
    // 类型不符：字符串列写整数 / 整数列写字符串 → CodeEE（成对形态）。
    let e = code_msg(call("DT_ROW_ADD", &[strv("T"), strv("S"), int(1)], &mut ctx));
    assert!(e.contains("需要字符串值"), "{e}");
    let e = code_msg(call("DT_ROW_ADD", &[strv("T"), strv("B"), strv("x")], &mut ctx));
    assert!(e.contains("需要整数值"), "{e}");
    // DT_CELL_SET 类型不符 → -2；省略值写 DBNull → 1；ISNULL=1、GET=0、GETS=""。
    assert_eq!(int_of(call("DT_CELL_SET", &[strv("T"), int(0), strv("B"), strv("bad")], &mut ctx)), -2);
    assert_eq!(int_of(call("DT_CELL_SET", &[strv("T"), int(0), strv("B"), int(-200), int(0)], &mut ctx)), 1);
    assert_eq!(int_of(call("DT_CELL_GET", &[strv("T"), int(0), strv("B")], &mut ctx)), -128);
    assert_eq!(int_of(call("DT_CELL_SET", &[strv("T"), int(0), strv("B")], &mut ctx)), 1);
    assert_eq!(int_of(call("DT_CELL_ISNULL", &[strv("T"), int(0), strv("B")], &mut ctx)), 1);
    assert_eq!(int_of(call("DT_CELL_GET", &[strv("T"), int(0), strv("B")], &mut ctx)), 0);
    assert_eq!(str_of(call("DT_CELL_GETS", &[strv("T"), int(0), strv("B")], &mut ctx)), "");
    // 写入 id 列（精确 id）被拒；DT_CELL_SET 对 ID 大小写不敏感返回 0。
    let e = code_msg(call("DT_ROW_ADD", &[strv("T"), strv("id"), int(1)], &mut ctx));
    assert!(e.contains("不能写入 id 列"), "{e}");
    assert_eq!(int_of(call("DT_CELL_SET", &[strv("T"), int(0), strv("ID"), int(1)], &mut ctx)), 0);
    // byId：对数值列按 id 取 GETS → Internal（复刻 InvalidCastException）；字符串列按 id GETS 正常。
    assert_eq!(int_of(call("DT_CELL_SET", &[strv("T"), int(0), strv("B"), int(5)], &mut ctx)), 1);
    assert_eq!(str_of(call("DT_CELL_GETS", &[strv("T"), int(row1), strv("S"), int(1)], &mut ctx)), "hello");
    assert!(matches!(
        call("DT_CELL_GETS", &[strv("T"), int(row1), strv("B"), int(1)], &mut ctx),
        Err(ErbError::Internal { .. })
    ));
}

#[test]
fn dt_case_sensitive_flag_direction_and_row_set_remove() {
    let mut clock = fixed_clock();
    let mut state = StatefulState::new();
    let mut ctx = dt_ctx(&mut clock, &mut state);
    assert_eq!(int_of(call("DT_CREATE", &[strv("T")], &mut ctx)), 1);
    assert_eq!(int_of(call("DT_COLUMN_ADD", &[strv("T"), strv("Mix"), int(4)], &mut ctx)), 1);
    // 初始 CaseSensitive=true：列名大小写精确匹配。
    let e = code_msg(call("DT_ROW_ADD", &[strv("T"), strv("mix"), int(7)], &mut ctx));
    assert!(e.contains("指定的列 mix 不存在"), "{e}");
    // NOCASE 入参 0 → CaseSensitive=true（不变）；入参非 0 → false（忽略大小写）。
    assert_eq!(int_of(call("DT_NOCASE", &[strv("T"), int(0)], &mut ctx)), 1);
    assert_eq!(int_of(call("DT_COLUMN_EXIST", &[strv("T"), strv("mix")], &mut ctx)), 0);
    assert_eq!(int_of(call("DT_NOCASE", &[strv("T"), int(1)], &mut ctx)), 1);
    assert_eq!(int_of(call("DT_COLUMN_EXIST", &[strv("T"), strv("mix")], &mut ctx)), 4);
    assert_eq!(int_of(call("DT_NOCASE", &[strv("missing"), int(1)], &mut ctx)), -1);
    let id = int_of(call("DT_ROW_ADD", &[strv("T"), strv("mix"), int(7)], &mut ctx));
    assert_eq!(int_of(call("DT_CELL_GET", &[strv("T"), int(0), strv("Mix")], &mut ctx)), 7);
    // DT_ROW_SET：id 不存在 -2；成功返回写入对数；成对空值拒绝。
    assert_eq!(int_of(call("DT_ROW_SET", &[strv("T"), int(id + 55), strv("Mix"), int(8)], &mut ctx)), -2);
    assert_eq!(int_of(call("DT_ROW_SET", &[strv("T"), int(id), strv("Mix"), int(8), strv("Mix"), int(9)], &mut ctx)), 2);
    assert_eq!(int_of(call("DT_CELL_GET", &[strv("T"), int(0), strv("Mix")], &mut ctx)), 9);
    let e = code_msg(call("DT_ROW_SET", &[strv("T"), int(id), strv("Mix"), None], &mut ctx));
    assert!(e.contains("DT_ROW_SET函数: 第4个参数不能省略"), "{e}");
    // DT_ROW_REMOVE：按 id → 1；再删 → 0；缺表 -1。
    assert_eq!(int_of(call("DT_ROW_REMOVE", &[strv("T"), int(id)], &mut ctx)), 1);
    assert_eq!(int_of(call("DT_ROW_REMOVE", &[strv("T"), int(id)], &mut ctx)), 0);
    assert_eq!(int_of(call("DT_ROW_REMOVE", &[strv("missing"), int(id)], &mut ctx)), -1);
    // DT_COLUMN_REMOVE：id 不删；普通列删除并同步收窄行。
    assert_eq!(int_of(call("DT_COLUMN_REMOVE", &[strv("T"), strv("id")], &mut ctx)), 0);
    assert_eq!(int_of(call("DT_COLUMN_REMOVE", &[strv("T"), strv("Mix")], &mut ctx)), 1);
    assert_eq!(int_of(call("DT_COLUMN_LENGTH", &[strv("T")], &mut ctx)), 1);
}

#[test]
fn dt_clock_ids_pk_uniqueness_and_constraints() {
    let mut clock = fixed_clock();
    let ticks = clock.now.ticks;
    let mut state = StatefulState::new();
    // 无时钟端口时 DT_CREATE 可跑，DT_ROW_ADD 报缺端口。
    {
        let mut ctx = StatefulContext::new(Hosts::default(), &mut state);
        assert_eq!(int_of(call("DT_CREATE", &[strv("NoClock")], &mut ctx)), 1);
        let msg = unsupported_msg(call("DT_ROW_ADD", &[strv("NoClock")], &mut ctx));
        assert!(msg.contains("ClockPort"), "{msg}");
    }
    let mut ctx = dt_ctx(&mut clock, &mut state);
    assert_eq!(int_of(call("DT_CREATE", &[strv("T")], &mut ctx)), 1);
    assert_eq!(int_of(call("DT_COLUMN_ADD", &[strv("T"), strv("Req"), int(4), int(0)], &mut ctx)), 1);
    // 空表上 AllowDBNull=false 允许；新行缺该列 → Rows.Add 约束（Internal），行不落表。
    let first = int_of(call("DT_ROW_ADD", &[strv("T"), strv("Req"), int(1)], &mut ctx));
    assert_eq!(first, ticks);
    assert_eq!(int_of(call("DT_ROW_LENGTH", &[strv("T")], &mut ctx)), 1);
    assert!(matches!(
        call("DT_ROW_ADD", &[strv("T")], &mut ctx),
        Err(ErbError::Internal { .. })
    ));
    assert_eq!(int_of(call("DT_ROW_LENGTH", &[strv("T")], &mut ctx)), 1);
    // 时钟不动：nextRowId 严格递增 lastRowId+1；再建一列 AllowDBNull=false 撞已有行 →
    // DataException（列已加入且保持可空）。
    // 失败的 DT_ROW_ADD 已先消耗一个 id（dtRowAdd 先 nextRowId 再校验），故 +2。
    let second = int_of(call("DT_ROW_ADD", &[strv("T"), strv("Req"), int(2)], &mut ctx));
    assert_eq!(second, first + 2);
    assert!(matches!(
        call("DT_COLUMN_ADD", &[strv("T"), strv("Late"), int(4), int(0)], &mut ctx),
        Err(ErbError::Internal { .. })
    ));
    assert_eq!(int_of(call("DT_COLUMN_LENGTH", &[strv("T")], &mut ctx)), 3);
    // 空位实参（OmitStart = 1）→ 写 DBNull：可空列放行且入表；不可空列由 Rows.Add 闸
    // （Internal，行不落表）拦。多参数数组形态仍显式 Unsupported。
    let rows_before = int_of(call("DT_ROW_LENGTH", &[strv("T")], &mut ctx));
    let e = match call("DT_ROW_ADD", &[strv("T"), strv("Req"), None], &mut ctx) {
        Err(ErbError::Internal { at, detail }) => format!("{at}: {detail}"),
        other => panic!("expected Rows.Add Internal, got {other:?}"),
    };
    assert!(e.contains("Rows.Add") && e.contains("不可空"), "{e}");
    assert_eq!(int_of(call("DT_ROW_LENGTH", &[strv("T")], &mut ctx)), rows_before);
    let nullable = int_of(call(
        "DT_ROW_ADD",
        &[strv("T"), strv("Req"), int(3), strv("Late"), None],
        &mut ctx,
    ));
    assert!(nullable > second, "{nullable}");
    assert_eq!(int_of(call("DT_ROW_LENGTH", &[strv("T")], &mut ctx)), rows_before + 1);
    assert_eq!(
        int_of(call("DT_CELL_ISNULL", &[strv("T"), int(rows_before), strv("Late")], &mut ctx)),
        1
    );
    let msg = unsupported_msg(call("DT_ROW_ADD", &[strv("T"), strv("A"), strv("B"), int(1)], &mut ctx));
    assert!(msg.contains("数组变量引用"), "{msg}");
    let msg = unsupported_msg(call("DT_ROW_SET", &[strv("T"), int(first), strv("A"), strv("B"), int(1)], &mut ctx));
    assert!(msg.contains("数组变量引用"), "{msg}");
    let msg = unsupported_msg(call("DT_ROW_REMOVE", &[strv("T"), strv("A"), int(1)], &mut ctx));
    assert!(msg.contains("数组变量引用"), "{msg}");
}

#[test]
fn dt_row_ids_follow_injected_clock_and_stay_strictly_monotonic_on_rollback() {
    struct SteppingClock {
        ticks: std::rc::Rc<std::cell::Cell<i64>>,
        calls: std::rc::Rc<std::cell::Cell<usize>>,
    }
    impl ClockPort for SteppingClock {
        fn now_local(&mut self) -> HostDateTime {
            self.calls.set(self.calls.get() + 1);
            HostDateTime {
                year: 2026, month: 12, day: 27, hour: 3, minute: 0, second: 0,
                millisecond: 0, ticks: self.ticks.get(),
            }
        }
    }
    let base = 1_000_000i64;
    let ticks = std::rc::Rc::new(std::cell::Cell::new(base));
    let calls = std::rc::Rc::new(std::cell::Cell::new(0usize));
    let mut clock = SteppingClock { ticks: ticks.clone(), calls: calls.clone() };
    let mut state = StatefulState::new();
    let mut ctx = StatefulContext::new(
        Hosts::builder().clock(&mut clock as &mut dyn ClockPort).build(),
        &mut state,
    );
    assert_eq!(int_of(call("DT_CREATE", &[strv("T")], &mut ctx)), 1);
    let first = int_of(call("DT_ROW_ADD", &[strv("T")], &mut ctx));
    assert_eq!(first, base);
    // Host clock moves backwards: last id + 1, never a duplicate primary key.
    ticks.set(base - 10_000);
    let second = int_of(call("DT_ROW_ADD", &[strv("T")], &mut ctx));
    assert_eq!(second, first + 1);
    // A later forward clock jump is respected on the next allocation.
    ticks.set(base + 20_000);
    let third = int_of(call("DT_ROW_ADD", &[strv("T")], &mut ctx));
    assert_eq!(third, base + 20_000);
    drop(ctx);
    assert_eq!(calls.get(), 3);
}

#[test]
fn dt_three_implemented_and_xml_macro_domains_routed() {
    // W28-L3：DT_COLUMN_NAMES/DT_SELECT/DT_TOXML 值参形态已进 DataTable 放行面；
    // 无 VariableStorePort 时 invoke 报 missing_port（DT_TOXML 主返回为数据 XML，
    // schema 副作用缺端口时跳过，行为断言在 datatable_select_xml.rs）。
    for name in ["DT_COLUMN_NAMES", "DT_SELECT", "DT_TOXML"] {
        let id = resolve_id(name).expect(name);
        assert!(is_implemented(id), "{name} should be implemented");
    }
    // W28-L2：XML 18 名进 Xml 域、MacroTable 7 名进 MacroTable 域（is_implemented=true；
    // 写族/GETMETH 运行期缺 sql 变更 API/调用通道时返回 Unsupported，由定向测试覆盖）。
    for name in ["XML_DOCUMENT", "XML_GET", "XML_TOSTR", "XML_ADDNODE", "XML_REPLACE"] {
        let id = resolve_id(name).expect(name);
        assert_eq!(handler_group(id), Some(StatefulGroup::Xml), "{name} routed to Xml");
        assert!(is_implemented(id), "{name} should be implemented");
    }
    for name in ["ENUMFUNCBEGINSWITH", "EXISTFUNCTION", "EXISTMETH", "GETMETH"] {
        let id = resolve_id(name).expect(name);
        assert_eq!(
            handler_group(id),
            Some(StatefulGroup::MacroTable),
            "{name} routed to MacroTable"
        );
        assert!(is_implemented(id), "{name} should be implemented");
    }
}


#[test]
fn deferred_domain_groups_route_but_are_not_implemented_and_never_fake_success() {
    let mut state = StatefulState::new();
    // 新领域分组已接 handler_group（owner.group() 一致），但端口未注入 + 未实装：
    // is_implemented=false，invoke_stateful 明确报缺失端口 Unsupported。
    // W24-L4：SPRITECREATE 等 6 个 sprite 像素/动画名已随真实后端放行，移出本延后用例。
    let cases = [("ENUMFILES", "SaveFilePort"), ("GSAVE", "GraphicsPort")];
    for (name, port) in cases {
        let id = resolve_id(name).unwrap_or_else(|| panic!("resolve {name}"));
        assert!(matches!(
            handler_group(id),
            Some(
                StatefulGroup::Sql
                    | StatefulGroup::SaveFile
                    | StatefulGroup::Character
                    | StatefulGroup::Sprite
                    | StatefulGroup::Graphics
            )
        ), "{name} group");
        assert!(!is_implemented(id), "{name} must not count as implemented");
        // 走 invoke_stateful 看分组派发：缺端口时返回 Unsupported（参数先用合法形状）。
        let args: Vec<Option<Value>> = Vec::new();
        let mut ctx = StatefulContext::new(Hosts::default(), &mut state);
        let r = match invoke_stateful(id, &args, &mut ctx) {
            Err(ErbError::Code { kind: CodeErrorKind::Unsupported, message, .. }) => {
                assert!(message.to_string().contains(port) || message.to_string().contains("参数"), "{name}: {message}");
                true
            }
            Err(ErbError::Code { kind: CodeErrorKind::Other, .. }) => true, // 先撞 arity 校验亦不算假成功
            other => panic!("{name}: expected Unsupported/arity error, got {other:?}"),
        };
        assert!(r, "{name}");
    }
}
