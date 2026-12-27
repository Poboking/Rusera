//! 快照各节采集器（移植 `snapshot/RuntimeSnapshotSections.kt`）。
//!
//! Kotlin 原版直接依赖 `VariableStore` / `LineBufferConsoleSink` / 三池 / `SaveCapture+SaveCodec`
//! （store/host/save 属其他 lane 与禁改面）。本模块只移植**纯数据整形与字段口径**：
//! 调用方把只读面采成 [`SectionFaces`] 注入，`collect` 按 `KNOWN_SECTIONS` 顺序产出六节。
//! 真实 `VariableStore`/控制台/资源池/存档字节的装配写进交付「需接线」清单，不越界改禁改 crate。
//!
//! 口径（Kotlin `RuntimeSnapshotSections.kt:33-38`）：拿不到就缺席不猜；变量节失败只留 `error=`
//! 不中断其余节；`pc` 无读口如实写 `unavailable`（Kotlin `:101-103`，TODO(verify) 见交付）。

use crate::snapshot_codec::{SnapshotSection, SnapshotValue};

pub const VM: &str = "vm";
pub const VARS: &str = "vars";
pub const RNG: &str = "rng";
pub const DISPLAY: &str = "display";
pub const RESOURCES: &str = "resources";
pub const EVENTS: &str = "events";

/// v1 认识的节名（顺序 = collect 产出序，Kotlin `:61`）。
pub const KNOWN_SECTIONS: [&str; 6] = [VM, VARS, RNG, DISPLAY, RESOURCES, EVENTS];
/// 资源节精灵名最多列多少个（Kotlin `:64`）。
pub const RESOURCE_NAME_LIMIT: usize = 64;
/// 显示节尾文本行数（Kotlin `:67`）。
pub const DISPLAY_TAIL_LINES: usize = 200;
/// 帧局部每变量导出元素数（Kotlin `:232`）。
pub const VM_FRAME_ELEMS: i32 = 8;

/// 显示节按钮区间（Kotlin `console.buttons()` 元素的整形输入）。
#[derive(Debug, Clone)]
pub struct ButtonSpan {
    pub line_index: i64,
    pub start_col: i64,
    pub end_col: i64,
    pub value: String,
}

/// 资源池统计（Kotlin `gfx.stats()` / `sprites.size/resourceSize/names` / `cbg.snapshot`）。
#[derive(Debug, Clone, Default)]
pub struct ResourceStats {
    pub gfx_entries: Option<i64>,
    pub gfx_created: Option<i64>,
    pub gfx_pixel_bytes: Option<i64>,
    pub gfx_demoted: Option<i64>,
    pub gfx_source_misses: Option<i64>,
    pub sprite_count: Option<i64>,
    pub sprite_resource_count: Option<i64>,
    pub sprite_names: Option<Vec<String>>,
    pub cbg_layers: Option<i64>,
}

/// 变量节采集结果（Kotlin `SaveCapture.normal` + `SaveCodec.write` 的产物）。
#[derive(Debug, Clone, Default)]
pub struct VarsFace {
    /// 引擎存档字节（复用 SAVEDATA 编码）；None = 抓取失败，此时 `error` 应填。
    pub bytes: Option<Vec<u8>>,
    pub encoding: String,
    pub compressed: bool,
    pub characters: i64,
    pub saved_user_vars: i64,
    /// 失败时的 `类名: message`（Kotlin `:136`）；成功为 None。
    pub error: Option<String>,
}

/// 六节的注入只读面；字段全 Option，缺省 = 该面未装配，对应字段整段缺席。
#[derive(Debug, Clone, Default)]
pub struct SectionFaces {
    /// VM 节：callDepth（None = 取失败，写 -1 口径见 vm_section）。
    pub call_depth: Option<i64>,
    pub frames: Vec<String>,
    /// RNG 节：SFMT 625 元素状态；空表 = provider absent。
    pub rng_state: Vec<i64>,
    /// DISPLAY 节。
    pub display_tail: Vec<String>,
    pub display_buttons: Vec<ButtonSpan>,
    pub line_count: i64,
    pub display_line_count: i64,
    pub revision: i64,
    pub tail_limit: i64,
    /// RESOURCES 节。
    pub resources: ResourceStats,
    /// VARS 节。
    pub vars: VarsFace,
    /// EVENTS 节（旧在前）。
    pub events: Vec<String>,
}

/// 采集器入口（Kotlin `object RuntimeSnapshotSections`，`:40`）。
pub struct RuntimeSnapshotSections;

impl RuntimeSnapshotSections {
    /// 采全部节，顺序 = [`KNOWN_SECTIONS`]（Kotlin `collect`，`:76-90`）。
    pub fn collect(faces: &SectionFaces) -> Vec<SnapshotSection> {
        vec![
            Self::vm(faces.call_depth, &faces.frames),
            Self::vars(&faces.vars),
            Self::rng(&faces.rng_state),
            Self::display(
                &faces.display_tail,
                &faces.display_buttons,
                faces.line_count,
                faces.display_line_count,
                faces.revision,
                faces.tail_limit,
            ),
            Self::resources(&faces.resources),
            Self::events(&faces.events),
        ]
    }

    /// 调用栈节（Kotlin `vm`，`:93-107`）。depth 取不到传 None → -1。
    pub fn vm(call_depth: Option<i64>, frames: &[String]) -> SnapshotSection {
        let mut sec = SnapshotSection::new(VM);
        sec.set("callDepth", SnapshotValue::Int64(call_depth.unwrap_or(-1)));
        sec.set("frames", SnapshotValue::TextList(frames.to_vec()));
        // TODO(verify)：Kotlin `Vm.kt` 的 pc 在 run() 里是局部变量，核心层无读口；
        // 如实写 unavailable，不为快照给 VM 加字段（Kotlin `:101-103`）。
        sec.set("pc", SnapshotValue::Text("unavailable".into()));
        sec.set(
            "framesSource",
            SnapshotValue::Text(format!("VariableStore.frameSnapshotLines(maxElems={VM_FRAME_ELEMS})")),
        );
        sec
    }

    /// 变量节（Kotlin `vars`，`:115-137`）：成功写字节与元数据，失败只留 error。
    pub fn vars(face: &VarsFace) -> SnapshotSection {
        let mut sec = SnapshotSection::new(VARS);
        if let Some(error) = &face.error {
            // 失败时已采到的字节是排障证据，一并保留（不因 error 存在而丢弃）。
            if let Some(bytes) = &face.bytes {
                sec.set("bytes", SnapshotValue::Blob(bytes.clone()));
            }
            sec.set("error", SnapshotValue::Text(error.clone()));
            return sec;
        }
        let Some(bytes) = &face.bytes else {
            // 非法状态（字节与错误都缺）不得伪装成正常元数据节。
            sec.set("error", SnapshotValue::Text("vars face 不一致：bytes 与 error 均为空".into()));
            return sec;
        };
        sec.set("bytes", SnapshotValue::Blob(bytes.clone()));
        sec.set("encoding", SnapshotValue::Text(face.encoding.clone()));
        sec.set("compressed", SnapshotValue::Bool(face.compressed));
        sec.set("characters", SnapshotValue::Int64(face.characters));
        sec.set("savedUserVars", SnapshotValue::Int64(face.saved_user_vars));
        sec.set(
            "scope",
            SnapshotValue::Text("SAVEDATA 位过滤（SaveCapture 口径）：非 SAVEDATA 变量不入档".into()),
        );
        sec
    }

    /// 随机数节（Kotlin `rng`，`:145-158`）。
    pub fn rng(state: &[i64]) -> SnapshotSection {
        let mut sec = SnapshotSection::new(RNG);
        if state.is_empty() {
            sec.set("provider", SnapshotValue::Text("absent".into()));
            sec.set("state", SnapshotValue::IntList(Vec::new()));
        } else {
            sec.set("provider", SnapshotValue::Text("sfmt19937".into()));
            sec.set("state", SnapshotValue::IntList(state.to_vec()));
            sec.set("cursor", SnapshotValue::Int64(state[state.len() - 1]));
            sec.set("stateLen", SnapshotValue::Int64(state.len() as i64));
        }
        sec
    }

    /// 显示节（Kotlin `display`，`:167-181`）。
    pub fn display(
        tail: &[String],
        buttons: &[ButtonSpan],
        line_count: i64,
        display_lines: i64,
        revision: i64,
        tail_limit: i64,
    ) -> SnapshotSection {
        let button_lines: Vec<String> = buttons
            .iter()
            .map(|b| format!("{}:{}-{}={}", b.line_index, b.start_col, b.end_col, b.value))
            .collect();
        let mut sec = SnapshotSection::new(DISPLAY);
        sec.set("tail", SnapshotValue::TextList(tail.to_vec()));
        sec.set("buttons", SnapshotValue::TextList(button_lines));
        sec.set("lineCount", SnapshotValue::Int64(line_count));
        sec.set("displayLines", SnapshotValue::Int64(display_lines));
        sec.set("revision", SnapshotValue::Int64(revision));
        sec.set("tailLimit", SnapshotValue::Int64(tail_limit));
        sec
    }

    /// 资源节（Kotlin `resources`，`:190-220`）：池槽未装配时对应字段整段缺席（不是 0）。
    pub fn resources(stats: &ResourceStats) -> SnapshotSection {
        let mut sec = SnapshotSection::new(RESOURCES);
        if let Some(v) = stats.gfx_entries {
            sec.set("gfx.entries", SnapshotValue::Int64(v));
        }
        if let Some(v) = stats.gfx_created {
            sec.set("gfx.created", SnapshotValue::Int64(v));
        }
        if let Some(v) = stats.gfx_pixel_bytes {
            sec.set("gfx.pixelBytes", SnapshotValue::Int64(v));
        }
        if let Some(v) = stats.gfx_demoted {
            sec.set("gfx.demoted", SnapshotValue::Int64(v));
        }
        if let Some(v) = stats.gfx_source_misses {
            sec.set("gfx.sourceMisses", SnapshotValue::Int64(v));
        }
        if let Some(v) = stats.sprite_count {
            sec.set("sprite.count", SnapshotValue::Int64(v));
        }
        if let Some(v) = stats.sprite_resource_count {
            sec.set("sprite.resourceCount", SnapshotValue::Int64(v));
        }
        if let Some(names) = &stats.sprite_names {
            let mut sorted = names.clone();
            sorted.sort();
            let total = sorted.len() as i64;
            let listed: Vec<String> = sorted.into_iter().take(RESOURCE_NAME_LIMIT).collect();
            sec.set("sprite.names", SnapshotValue::TextList(listed));
            sec.set("sprite.namesTotal", SnapshotValue::Int64(total));
        }
        if let Some(v) = stats.cbg_layers {
            sec.set("cbg.layers", SnapshotValue::Int64(v));
        }
        sec
    }

    /// 事件节（Kotlin `events`，`:223-229`）。
    pub fn events(lines: &[String]) -> SnapshotSection {
        let mut sec = SnapshotSection::new(EVENTS);
        sec.set("lines", SnapshotValue::TextList(lines.to_vec()));
        sec.set("count", SnapshotValue::Int64(lines.len() as i64));
        sec
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collect_order_and_absent_faces() {
        let sections = RuntimeSnapshotSections::collect(&SectionFaces::default());
        let names: Vec<&str> = sections.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, KNOWN_SECTIONS);
        // 未装配 RNG → provider=absent；VM depth 失败 → -1。
        let rng = sections.iter().find(|s| s.name == RNG).unwrap();
        assert_eq!(rng.text("provider"), Some("absent"));
        let vm = sections.iter().find(|s| s.name == VM).unwrap();
        assert_eq!(vm.long("callDepth"), Some(-1));
        assert_eq!(vm.text("pc"), Some("unavailable"));
    }

    #[test]
    fn resources_names_sorted_limited_and_absent_not_zero() {
        let stats = ResourceStats {
            sprite_count: Some(3),
            sprite_names: Some(vec!["c".into(), "a".into(), "b".into()]),
            ..Default::default()
        };
        let sec = RuntimeSnapshotSections::resources(&stats);
        let names = match sec.field("sprite.names").unwrap() {
            SnapshotValue::TextList(v) => v.clone(),
            _ => panic!(),
        };
        assert_eq!(names, vec!["a", "b", "c"]);
        assert_eq!(sec.long("sprite.namesTotal"), Some(3));
        assert!(sec.field("gfx.entries").is_none());
    }
}

#[cfg(test)]
mod host_builtins_p3_tests {
    use super::*;

    fn face(bytes: Option<Vec<u8>>, error: Option<&str>) -> VarsFace {
        VarsFace {
            bytes,
            encoding: "utf-8".into(),
            compressed: false,
            characters: 0,
            saved_user_vars: 0,
            error: error.map(str::to_string),
        }
    }

    #[test]
    fn vars_error_keeps_captured_bytes_and_invalid_empty_state_is_visible() {
        let both = RuntimeSnapshotSections::vars(&face(Some(vec![1, 2, 3]), Some("boom")));
        assert!(both.field("bytes").is_some(), "captured bytes must not be dropped on error");
        assert_eq!(both.text("error"), Some("boom"));

        let neither = RuntimeSnapshotSections::vars(&face(None, None));
        assert!(neither.text("error").is_some(), "bytes=None && error=None must be surfaced as error");
        assert!(neither.field("encoding").is_none(), "invalid state must not masquerade as normal metadata");
        let ok = RuntimeSnapshotSections::vars(&face(Some(vec![9]), None));
        assert!(ok.text("error").is_none());
        assert!(ok.field("bytes").is_some());
    }
}
