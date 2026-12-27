//! `rusera-desktop-native` 的 CLI 参数解析。
//!
//! 所有开关、跨开关校验与 `--input` 规格语法都收敛在本模块；binary 只做流程分派。
//! 测试直接对 [`parse_args`] / [`parse_input_spec`] / [`resolve_inputs`] 与
//! [`Args::validate`] 断言，不依赖真实 erbc。
//!
//! `--input` 规格映射到 `rusera-vm-session::InputEvent`（`submit_input` 的类型）：
//! - `line:<text>` → `InputEvent::Line(text)`（`WAIT_INPUT` 的文本/数值输入）
//! - `choice:<n>` → `InputEvent::Choice(n)`（菜单选择；开屏 0=新游戏，1=读档）
//! - `cancel` → `InputEvent::Cancel`（取消等待，不解除等待）
//! - `@<file>` / 无前缀且为已存在文件 → 每行一条规格（空行与 `#` 注释跳过）
//! - 其它裸字符串 → `InputEvent::Line(原文)`
//!
//! 指针/按键/时钟类事件（`key:` `click:` `move:` `text:` `wait:` `ime:` `scroll:`
//! `button:` `raw:`）不在 `InputEvent` 支持面内：解析时显式报错，不静默忽略。

use std::path::{Path, PathBuf};

use rusera_vm_session::InputEvent as SessionInput;

/// 解析结果：`--help` 或一组已解析参数。
#[derive(Debug)]
pub enum Parsed {
    Help,
    Args(Args),
}

/// `rusera-desktop-native` 的全部命令行参数（默认值 = 现状）。
#[derive(Clone, Debug)]
pub struct Args {
    pub erbc_dir: Option<PathBuf>,
    pub erbc: Option<PathBuf>,
    pub meta: Option<PathBuf>,
    pub stmt_idx: Option<PathBuf>,
    pub erim: Option<PathBuf>,
    pub entry: Option<String>,
    pub budget: u64,
    pub max_steps: u32,
    pub max_frames: u32,
    pub shot: Option<PathBuf>,
    pub wgpu_window: bool,
    pub live: bool,
    pub width: u32,
    pub height: u32,
    pub assets: Option<PathBuf>,
    pub font: Option<PathBuf>,
    pub family: Option<String>,
    pub title: Option<String>,
    pub heap_limit: Option<u64>,
    pub print_lines: bool,
    pub script: Option<String>,
    /// 真实游戏根（资源/存档/配置根）：CLI 层显式校验存在且为目录；
    /// `--assets` 未给且 `<game-dir>/assets/fonts` 存在时作为字体目录。
    pub game_dir: Option<PathBuf>,
    /// 回合数（`--turns`，>=1；默认 1 与现状单拍一致）。
    pub turns: u32,
    /// 调试用：游戏根 `resources/` 下的相对位图路径（解码进 gfx blob 表并整幅落屏）；
    /// 必须与 `--game-dir` 同给。
    pub image: Option<PathBuf>,
    /// 原始 `--input` 规格（按出现顺序；第 k 条给第 k 回合）。
    pub inputs: Vec<String>,
}

impl Default for Args {
    fn default() -> Self {
        Args {
            erbc_dir: None,
            erbc: None,
            meta: None,
            stmt_idx: None,
            erim: None,
            entry: None,
            budget: 1_000_000,
            max_steps: 10_000,
            max_frames: 0,
            shot: None,
            wgpu_window: false,
            live: false,
            width: 960,
            height: 540,
            assets: None,
            font: None,
            family: None,
            title: None,
            heap_limit: None,
            print_lines: false,
            script: None,
            game_dir: None,
            turns: 1,
            image: None,
            inputs: Vec::new(),
        }
    }
}

/// `--input` 规格里保留但不受支持的事件前缀（显式报错）。
pub const UNSUPPORTED_INPUT_PREFIXES: &[&str] = &[
    "key", "click", "move", "text", "wait", "ime", "scroll", "button", "raw",
];

/// `--help` 正文（全部参数与含义；`--input` 语法与不支持项都在此写明）。
pub fn usage() -> &'static str {
    "usage: rusera-desktop-native (--erbc-dir DIR | --erbc F --meta F --stmt-idx F | --erim F)\n\
     \x20 [--game-dir DIR] [--turns N] [--input SPEC]...\n\
     \x20 [--entry NAME] [--budget N] [--max-steps N] [--frames N] [--shot FILE.png]\n\
     \x20 [--wgpu] [--live] [--size WxH] [--assets DIR] [--font FILE] [--family NAME] [--title TEXT]\n\
     \x20 [--heap-limit BYTES] [--print-lines]\n\
     \x20 [--script SPEC]\n\
     \n\
     装载:\n\
     \x20 --erbc-dir DIR            编译产物目录（erbc.v1 + meta + stmt.idx）\n\
     \x20 --erbc F --meta F --stmt-idx F  分开指定程序三件套\n\
     \x20 --erim F                 扁平 erim 程序\n\
     \x20 --entry NAME             入口函数名（默认装载入口 SYSTEM_TITLE）\n\
     \n\
     路径/回合（仅离屏 headless 泵；与 --script/--wgpu/--live 互斥）:\n\
     \x20 --game-dir DIR           真实游戏根（必须存在且为目录）；--assets 未给且\n\
     \x20                         <DIR>/assets/fonts 存在时作字体目录\n\
     \x20 --image REL             调试：把 <DIR>/resources/<REL> 解码进 gfx 表并整幅落屏\n\
     \x20 --turns N                回合数（N>=1，默认 1 = 现状单拍）；每回合泵到下一个终止/等待读数\n\
     \x20 --input SPEC             按回合喂给会话的输入事件（可重复；第 k 条给第 k 回合，仅 native）\n\
     \x20                         line:<text>   InputEvent::Line(text)（WAIT_INPUT 文本/数值）\n\
     \x20                         choice:<n>    InputEvent::Choice(n)（开屏 0=新游戏 1=读档）\n\
     \x20                         cancel        InputEvent::Cancel（取消等待，不解除等待）\n\
     \x20                         @<file>       从文件读：每行一条 SPEC，空行与 # 开头为注释\n\
     \x20                         <file>        无前缀且是已存在文件 => 按文件读取\n\
     \x20                         <text>        其它裸字符串 => InputEvent::Line(text)\n\
     \x20                         不支持的事件类型 key:/click:/move:/text:/wait:/ime:/scroll:/button:/raw:\n\
     \x20                         直接报错 \"unsupported input kind '<kind>:'\"，不静默忽略\n\
     \x20 --script SPEC            CPU 无窗口交互脚本（与 --input/--turns>1 互斥）：\n\
     \x20                         wait:<ms>,digit:<0-9>,enter,back,esc,char:<c>,\n\
     \x20                         text:<s>,move:<x>:<y>,click:<x>:<y>,space,up,down,left,right,tab,goto_title\n\
     \n\
     泵限制/呈现:\n\
     \x20 --budget N               单次调用指令预算（默认 1000000）\n\
     \x20 --max-steps N            最多泵拍数（默认 10000）\n\
     \x20 --frames N               最多呈现帧数（0=不限）\n\
     \x20 --size WxH               画布尺寸（默认 960x540）\n\
     \x20 --assets DIR             字体资源目录（读 DIR 与 DIR/fonts 下的 ttf/otf）\n\
     \x20 --font FILE              追加单个字体文件；--family NAME 字体族（默认 Sarasa Mono SC）\n\
     \x20 --title TEXT             窗口标题；--heap-limit BYTES 堆上限；--print-lines 打印 LINE i: text\n\
     \x20 --shot FILE.png          离屏时抓终帧 PNG\n\
     \n\
     窗口:\n\
     \x20 --wgpu | --pump          开 wgpu 窗口并进入 live 事件循环（--live 隐含 --wgpu）\n\
     \x20 --live                   同 --wgpu（保持窗口等待输入）\n\
     \n\
     \x20 -h, --help               打印本帮助并退出\n\
     \n\
     注: `--game-dir`/`--turns`/`--input` 同时支持 `--flag=value` 写法；未知参数报错退出。"
}

fn has_known_prefix(spec: &str) -> bool {
    spec == "cancel" || spec.starts_with("line:") || spec.starts_with("choice:")
}

/// 解析一条 `--input` 规格为 `rusera-vm-session::InputEvent`。
pub fn parse_input_spec(spec: &str) -> Result<SessionInput, String> {
    if let Some(rest) = spec.strip_prefix("line:") {
        return Ok(SessionInput::Line(rest.to_string()));
    }
    if let Some(rest) = spec.strip_prefix("choice:") {
        let n: i64 = rest
            .trim()
            .parse()
            .map_err(|_| format!("--input: choice expects an integer, got {rest:?}"))?;
        return Ok(SessionInput::Choice(n));
    }
    if spec == "cancel" {
        return Ok(SessionInput::Cancel);
    }
    if spec.is_empty() {
        return Err("--input: empty spec (use 'line:' for an empty line)".to_string());
    }
    if let Some((kind, _)) = spec.split_once(':') {
        if UNSUPPORTED_INPUT_PREFIXES.contains(&kind) {
            return Err(format!(
                "--input: unsupported input kind '{kind}:' (supported: line:<text>, choice:<n>, cancel, @<file>)"
            ));
        }
    }
    // 裸字符串：按 WAIT_INPUT 文本行处理（保留原文，包括首尾空白与冒号）。
    Ok(SessionInput::Line(spec.to_string()))
}

/// 读一个输入文件：每行一条规格（去尾 CR；空行与 `#` 开头注释跳过）。
pub fn parse_input_file(path: &Path) -> Result<Vec<SessionInput>, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("--input file {}: {e}", path.display()))?;
    let mut out = Vec::new();
    // `str::lines` 已剥掉 `\n` 与 `\r\n` 两种行终止符，不再重复 trim 尾部 CR。
    for (idx, line) in text.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        out.push(
            parse_input_spec(line).map_err(|e| format!("{}:{}: {e}", path.display(), idx + 1))?,
        );
    }
    Ok(out)
}

/// 展开全部 `--input` 规格（按顺序）：`@<file>` 或已存在文件展开为多条，其余一条。
pub fn resolve_inputs(specs: &[String]) -> Result<Vec<SessionInput>, String> {
    let mut out = Vec::new();
    for spec in specs {
        if let Some(p) = spec.strip_prefix('@') {
            if p.is_empty() {
                return Err("--input: '@' needs a file path".to_string());
            }
            let events = parse_input_file(Path::new(p))?;
            if events.is_empty() {
                return Err(format!("--input file {p}: no input events"));
            }
            out.extend(events);
        } else if !has_known_prefix(spec) && Path::new(spec).is_file() {
            let events = parse_input_file(Path::new(spec))?;
            if events.is_empty() {
                return Err(format!("--input file {spec}: no input events"));
            }
            out.extend(events);
        } else {
            out.push(parse_input_spec(spec)?);
        }
    }
    Ok(out)
}

/// 日志里描述一条输入事件（调试读数；文本行用 `Debug` 引号显示，调用方按调试日志
/// 的敏感性口径管理其输出）。
pub fn describe_input(input: &SessionInput) -> String {
    match input {
        SessionInput::Line(s) => format!("line({s:?})"),
        SessionInput::Choice(n) => format!("choice({n})"),
        SessionInput::Cancel => "cancel".to_string(),
        SessionInput::Vm(ev) => format!("vm({ev:?})"),
    }
}

/// 解析 argv（不含 argv[0]）。遇到 `-h`/`--help` 立即返回 [`Parsed::Help`]；
/// 未知参数与缺值返回 `Err`。
pub fn parse_args(argv: &[String]) -> Result<Parsed, String> {
    let mut a = Args::default();
    let mut i = 0;
    let next = |i: &mut usize, flag: &str, inline: Option<&str>| -> Result<String, String> {
        if let Some(v) = inline {
            return Ok(v.to_string());
        }
        *i += 1;
        argv.get(*i)
            .cloned()
            .ok_or_else(|| format!("missing value for {flag}"))
    };
    while i < argv.len() {
        let raw = argv[i].as_str();
        let (flag, inline) = match raw.split_once('=') {
            Some((f, v)) if matches!(f, "--game-dir" | "--turns" | "--input") => (f, Some(v)),
            _ => (raw, None),
        };
        match flag {
            "--erbc-dir" => a.erbc_dir = Some(PathBuf::from(next(&mut i, flag, inline)?)),
            "--erbc" => a.erbc = Some(PathBuf::from(next(&mut i, flag, inline)?)),
            "--meta" => a.meta = Some(PathBuf::from(next(&mut i, flag, inline)?)),
            "--stmt-idx" => a.stmt_idx = Some(PathBuf::from(next(&mut i, flag, inline)?)),
            "--erim" => a.erim = Some(PathBuf::from(next(&mut i, flag, inline)?)),
            "--entry" => a.entry = Some(next(&mut i, flag, inline)?),
            "--budget" => {
                a.budget = next(&mut i, flag, inline)?
                    .parse()
                    .map_err(|e| format!("--budget: {e}"))?
            }
            "--max-steps" => {
                a.max_steps = next(&mut i, flag, inline)?
                    .parse()
                    .map_err(|e| format!("--max-steps: {e}"))?
            }
            "--frames" => {
                a.max_frames = next(&mut i, flag, inline)?
                    .parse()
                    .map_err(|e| format!("--frames: {e}"))?
            }
            "--shot" => a.shot = Some(PathBuf::from(next(&mut i, flag, inline)?)),
            "--wgpu" | "--pump" => {
                // 窗口模式即交互循环（等待相位保持事件循环收输入/定时/重绘）。
                a.wgpu_window = true;
                a.live = true;
            }
            "--live" => {
                // 保持窗口等待输入：隐含 --wgpu（无窗口则无输入来源）。
                a.live = true;
                a.wgpu_window = true;
            }
            "--script" => a.script = Some(next(&mut i, flag, inline)?),
            "--size" => {
                let s = next(&mut i, flag, inline)?;
                let (w, h) = s
                    .split_once('x')
                    .ok_or_else(|| format!("--size: expected WxH, got {s}"))?;
                a.width = w.parse().map_err(|e| format!("--size: {e}"))?;
                a.height = h.parse().map_err(|e| format!("--size: {e}"))?;
            }
            "--assets" => a.assets = Some(PathBuf::from(next(&mut i, flag, inline)?)),
            "--font" => a.font = Some(PathBuf::from(next(&mut i, flag, inline)?)),
            "--family" => a.family = Some(next(&mut i, flag, inline)?),
            "--title" => a.title = Some(next(&mut i, flag, inline)?),
            "--heap-limit" => {
                a.heap_limit = Some(
                    next(&mut i, flag, inline)?
                        .parse()
                        .map_err(|e| format!("--heap-limit: {e}"))?,
                )
            }
            "--print-lines" => a.print_lines = true,
            "--game-dir" => a.game_dir = Some(PathBuf::from(next(&mut i, flag, inline)?)),
            "--turns" => {
                let v = next(&mut i, flag, inline)?;
                let n: u32 = v
                    .parse()
                    .map_err(|_| format!("--turns: expected integer >= 1, got {v:?}"))?;
                if n == 0 {
                    return Err("--turns: must be >= 1".to_string());
                }
                a.turns = n;
            }
            "--input" => a.inputs.push(next(&mut i, flag, inline)?),
            "--image" => a.image = Some(PathBuf::from(next(&mut i, flag, inline)?)),
            "-h" | "--help" => return Ok(Parsed::Help),
            other => return Err(format!("unknown flag: {other}\n{}", usage())),
        }
        i += 1;
    }
    Ok(Parsed::Args(a))
}

impl Args {
    /// 装载前的跨开关校验，并展开 `--input`（错误一律冒泡，不静默忽略）。
    pub fn validate(&self) -> Result<Vec<SessionInput>, String> {
        if let Some(dir) = &self.game_dir {
            let md =
                std::fs::metadata(dir).map_err(|e| format!("--game-dir {}: {e}", dir.display()))?;
            if !md.is_dir() {
                return Err(format!("--game-dir {}: not a directory", dir.display()));
            }
        }
        if self.image.is_some() && self.game_dir.is_none() {
            return Err("--image 需要同给 --game-dir（资源按游戏根 resources/ 根化）".to_string());
        }
        if self.script.is_some() {
            if self.wgpu_window {
                return Err("--script 是 CPU 无窗口脚本驱动，不要与 --wgpu/--live 同用".to_string());
            }
            if !self.inputs.is_empty() {
                return Err("--script 与 --input 互斥：脚本自带输入事件".to_string());
            }
            if self.turns > 1 {
                return Err("--script 与 --turns>1 互斥：全部 op 由 --script SPEC 决定".to_string());
            }
        }
        let inputs = resolve_inputs(&self.inputs)?;
        if (!inputs.is_empty() || self.turns > 1) && (self.wgpu_window || self.live) {
            return Err(
                "--input/--turns>1 只用于离屏 headless 泵，不要与 --wgpu/--live 同用".to_string(),
            );
        }
        if inputs.len() > self.turns as usize {
            return Err(format!(
                "--input 展开 {} 条，但 --turns={}：每回合最多一条输入；请提高 --turns 或减少 --input",
                inputs.len(),
                self.turns
            ));
        }
        Ok(inputs)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn argv(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn defaults_match_w2() {
        let Parsed::Args(a) = parse_args(&argv(&["--erim", "x.erim"])).unwrap() else {
            panic!("expected args");
        };
        assert_eq!(a.turns, 1);
        assert!(a.inputs.is_empty());
        assert_eq!(a.budget, 1_000_000);
        assert_eq!(a.game_dir, None);
    }

    #[test]
    fn parses_new_flags_both_spellings() {
        let Parsed::Args(a) = parse_args(&argv(&[
            "--erim",
            "x.erim",
            "--turns=3",
            "--input",
            "line:7",
            "--input=choice:0",
            "--game-dir",
            "C:/games/rusera",
        ]))
        .unwrap() else {
            panic!("expected args");
        };
        assert_eq!(a.turns, 3);
        assert_eq!(a.inputs, vec!["line:7".to_string(), "choice:0".to_string()]);
        assert_eq!(a.game_dir, Some(PathBuf::from("C:/games/rusera")));
    }

    #[test]
    fn input_specs_map_to_session_input_events() {
        assert_eq!(
            parse_input_spec("line:7").unwrap(),
            SessionInput::Line("7".into())
        );
        assert_eq!(
            parse_input_spec("line:").unwrap(),
            SessionInput::Line(String::new())
        );
        assert_eq!(
            parse_input_spec("choice:0").unwrap(),
            SessionInput::Choice(0)
        );
        assert_eq!(
            parse_input_spec("choice:-2").unwrap(),
            SessionInput::Choice(-2)
        );
        assert_eq!(parse_input_spec("cancel").unwrap(), SessionInput::Cancel);
        assert_eq!(
            parse_input_spec("hello").unwrap(),
            SessionInput::Line("hello".into())
        );
        assert_eq!(
            parse_input_spec("a:b").unwrap(),
            SessionInput::Line("a:b".into())
        );
    }

    #[test]
    fn unsupported_input_kinds_error() {
        for spec in [
            "key:13",
            "click:10:20",
            "move:1:2",
            "text:hi",
            "wait:100",
            "ime:abc",
        ] {
            let e = parse_input_spec(spec).unwrap_err();
            assert!(e.contains("unsupported input kind"), "{spec} -> {e}");
        }
        let e = parse_input_spec("choice:abc").unwrap_err();
        assert!(e.contains("choice expects an integer"), "{e}");
        let e = parse_input_spec("").unwrap_err();
        assert!(e.contains("empty spec"), "{e}");
    }

    #[test]
    fn turns_zero_or_non_integer_error() {
        let e = parse_args(&argv(&["--erim", "x.erim", "--turns", "0"])).unwrap_err();
        assert!(e.contains("--turns"), "{e}");
        let e = parse_args(&argv(&["--erim", "x.erim", "--turns", "abc"])).unwrap_err();
        assert!(e.contains("--turns"), "{e}");
    }

    #[test]
    fn unknown_flag_errors() {
        let e = parse_args(&argv(&["--erim", "x.erim", "--wat"])).unwrap_err();
        assert!(e.contains("unknown flag: --wat"), "{e}");
    }

    #[test]
    fn help_flag_wins() {
        assert!(matches!(
            parse_args(&argv(&["--erim", "x.erim", "--help"])).unwrap(),
            Parsed::Help
        ));
        assert!(matches!(parse_args(&argv(&["-h"])).unwrap(), Parsed::Help));
    }

    #[test]
    fn usage_lists_all_arguments() {
        let u = usage();
        for flag in [
            "--erbc-dir",
            "--erbc",
            "--meta",
            "--stmt-idx",
            "--erim",
            "--entry",
            "--budget",
            "--max-steps",
            "--frames",
            "--shot",
            "--wgpu",
            "--live",
            "--size",
            "--assets",
            "--font",
            "--family",
            "--title",
            "--heap-limit",
            "--print-lines",
            "--script",
            "--game-dir",
            "--turns",
            "--input",
            "--image",
            "--help",
            "choice:",
            "cancel",
            "goto_title",
            "unsupported input kind",
        ] {
            assert!(u.contains(flag), "usage missing {flag}");
        }
    }
}
