//! `program.meta`（BootMetadata 文本侧车，format-version 3）只读解码。
//!
//! 格式与 `loader/BootMetadata.kt`（记录一览 KDoc / `encode`）同源：逐行 text，
//! 字符串为 `"..."`（转义 `\" \\ \n \r \t \uXXXX`），整数裸写。段序固定，可选段
//! （`str-constants` / `load-warnings` / `param-defaults` / `method-types`）可缺省；
//! `end` 之后的 `signatures N` + N 行 `signature ...` 为旁路签名块，原样保留。
//!
//! M0 只解码内核/装载需要的字段结构；表达式记号（`data-sections` groups、
//! `param-defaults` 载荷）按原始文本保留，留给后续 oracle 对拍再细分。

#[derive(Debug, Clone, PartialEq, Default)]
pub struct BootMeta {
    pub format_version: u32,
    pub engine: String,
    pub program_sha256: Option<String>,
    pub functions: Vec<FunctionMeta>,
    pub global_dims: Vec<GlobalDim>,
    pub private_dims: Vec<PrivateDim>,
    pub dim_parse_config: DimParseConfig,
    /// 生产零读者旁路段的校验计数（解码时逐 token 校验、校验后丢弃物化内容）。
    pub counts: BootMetaCounts,
    /// `(FuncKey, 原始载荷文本)`（形参默认值；M0 不做表达式记号解析）。
    pub param_defaults: Vec<(String, String)>,
    /// 未识别但被保留的行（向后兼容用；正常 v3 产出为空）。
    pub unresolved: Vec<String>,
}

/// 旁路段校验计数。这些段在 Rust 生产面（runtime/realturn/vm-native/dbg/bench）零读者，
/// 解码时仍逐 token 做形状/转义校验（错误检测不削弱），但不构造持久 `String`/`Vec` 物化，
/// 仅保留计数供 ir 测试与可观测。`load_warnings` 用 `Option` 保留“段缺省 vs 段存在但 0 条”。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct BootMetaCounts {
    pub labelsets: u32,
    pub label_lines: u32,
    pub files: u32,
    pub data_sections: u32,
    pub load_warnings: Option<u32>,
    pub method_types: u32,
    pub signatures: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FunctionMeta {
    pub index: u32,
    pub def_index: u32,
    pub key: std::sync::Arc<str>,
    pub name: std::sync::Arc<str>,
    pub flags: u32,
    pub arg_int_count: u32,
    pub arg_str_count: u32,
    pub local_size: u32,
    pub locals_size: u32,
    pub float_local_size: Option<u32>,
    pub returns_float: Option<bool>,
    pub position: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct GlobalDim {
    pub file: String,
    pub line: i32,
    pub raw: String,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct PrivateDimSpec {
    pub is_str: bool,
    pub is_const: bool,
    pub is_ref: bool,
    pub is_global: bool,
    pub is_savedata: bool,
    pub is_chara_data: bool,
    pub is_static: bool,
    pub is_private: bool,
    pub is_float: bool,
    /// `None` = 标量（`-`）；`Some(vec![])` = 空维列表（保守保留）。
    pub dims: Option<Vec<i64>>,
    pub defaults_int: Option<Vec<i64>>,
    pub defaults_str: Option<Vec<String>>,
    pub defaults_float: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct PrivateDim {
    pub function_key: String,
    pub name: String,
    /// 声明所属函数的装载序定义索引（`FuncMeta.def_index`）。
    ///
    /// v3 可选 `private-dim` 行尾原子 `@<u32>`：旧侧车无该原子 ⇒ `None`
    /// （生产装载按旧体引用路径兼容）；新产物逐条写入 ⇒ `Some`，是归属的唯一权威，
    /// 不从函数体引用或函数基名反推。同名兄弟函数可各有同名的私有变量。
    pub owner_def_index: Option<u32>,
    pub spec: PrivateDimSpec,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DimParseConfig {
    pub system_save_in_binary: bool,
    pub macros: Vec<(String, String)>,
    pub int_constants: Vec<(String, i64)>,
    pub str_constants: Vec<(String, String)>,
}

/// 解码 `.meta` 文本。失败 = 明文错误串（调用方包 `LoadError::Meta`）。
///
/// 启动性能：`functions`（13 万行）与 `private-dims`（2.8 万行）两段占 meta 解码
/// 大头且与前面的 labels/files/data-sections 无数据依赖。先按行扫描定位这两段
/// 边界，后台线程并行解析；主线程照旧顺序解析其余段，到对应位置直接接收结果并
/// 仅按空行口径跳过原始行以对齐后续段。任何结构/语义错误都返回与顺序实现相同
/// 的错误串；边界扫描失败则直接退回原顺序路径。
pub fn decode<'t>(text: &'t str) -> Result<BootMeta, String> {
    if let Some(markers) = scan_parallel_markers(text) {
        return std::thread::scope(|scope| {
            let (ftx, frx) = std::sync::mpsc::channel::<Result<Vec<FunctionMeta>, String>>();
            let (ptx, prx) = std::sync::mpsc::channel::<Result<Vec<PrivateDim>, String>>();
            scope.spawn(move || {
                let _ = ftx.send(parse_functions_segment(&markers.functions));
            });
            scope.spawn(move || {
                let _ = ptx.send(parse_private_dims_segment(&markers.private_dims));
            });
            decode_inner(text, Some(&frx), Some(&prx))
        });
    }
    decode_inner(text, None, None)
}

struct ParallelSegment<'t> {
    body: &'t str,
    base_line: usize,
    count: usize,
}

struct ParallelMarkers<'t> {
    functions: ParallelSegment<'t>,
    private_dims: ParallelSegment<'t>,
}

/// 仅扫行首关键字定位 `functions`/`private-dims` 段的字节区间与起始行号；
/// 任一头部不是合法计数就返回 None（退回顺序解码，错误语义完全不变）。
fn scan_parallel_markers(text: &str) -> Option<ParallelMarkers<'_>> {
    let bytes = text.as_bytes();
    let mut pos = 0usize;
    let mut ln = 0usize;
    let mut f_head: Option<(usize, usize, usize)> = None;
    let mut f_end: Option<usize> = None;
    let mut p_head: Option<(usize, usize, usize)> = None;
    let mut p_end: Option<usize> = None;
    while pos < bytes.len() {
        let line_start = pos;
        let nl = memchr_nl(&bytes[pos..]);
        let mut line_end = pos + nl;
        let mut next = line_end + 1;
        if nl == bytes.len() - pos {
            next = bytes.len();
        }
        if line_end > pos && bytes[line_end - 1] == b'\r' {
            line_end -= 1;
        }
        let line = std::str::from_utf8(&bytes[pos..line_end]).ok()?;
        if let Some((k, rest)) = split_kw(line) {
            match k {
                "functions" if f_head.is_none() && f_end.is_none() => {
                    let n = parse_u32(rest.trim(), ln).ok()? as usize;
                    f_head = Some((next, ln + 1, n));
                }
                "global-dims" if f_head.is_some() && f_end.is_none() => {
                    f_end = Some(line_start);
                }
                "private-dims" if f_end.is_some() && p_head.is_none() => {
                    let n = parse_u32(rest.trim(), ln).ok()? as usize;
                    p_head = Some((next, ln + 1, n));
                }
                "dim-config" if p_head.is_some() && p_end.is_none() => {
                    p_end = Some(line_start);
                    break;
                }
                _ => {}
            }
        }
        pos = next;
        ln += 1;
    }
    let (f_start, f_base, f_count) = f_head?;
    let f_end = f_end?;
    let (p_start, p_base, p_count) = p_head?;
    let p_end = p_end?;
    if f_start > f_end || p_start > p_end || f_end > text.len() || p_end > text.len() {
        return None;
    }
    Some(ParallelMarkers {
        functions: ParallelSegment {
            body: &text[f_start..f_end],
            base_line: f_base,
            count: f_count,
        },
        private_dims: ParallelSegment {
            body: &text[p_start..p_end],
            base_line: p_base,
            count: p_count,
        },
    })
}

#[inline]
fn memchr_nl(bytes: &[u8]) -> usize {
    match bytes.iter().position(|&b| b == b'\n') {
        Some(i) => i,
        None => bytes.len(),
    }
}

struct SegReader<'t> {
    lines: std::str::Lines<'t>,
    next_line_no: usize,
}

impl<'t> SegReader<'t> {
    fn new(seg: &ParallelSegment<'t>) -> Self {
        Self { lines: seg.body.lines(), next_line_no: seg.base_line }
    }
    fn next_nonempty(&mut self) -> Result<(usize, &'t str), String> {
        for line in self.lines.by_ref() {
            let ln = self.next_line_no;
            self.next_line_no += 1;
            if is_blank(line) {
                continue;
            }
            return Ok((ln, line));
        }
        Err("meta 意外结束".to_string())
    }
}

fn parse_functions_segment(seg: &ParallelSegment<'_>) -> Result<Vec<FunctionMeta>, String> {
    let mut r = SegReader::new(seg);
    let mut out = Vec::with_capacity(seg.count.min(1 << 20));
    let mut toks_buf: Vec<Tok<'_>> = Vec::new();
    for _ in 0..seg.count {
        let (ln, line) = r.next_nonempty()?;
        let (k, rest) = split_kw(line).ok_or_else(|| format!("第 {ln} 行语法错"))?;
        if k != "function" {
            return Err(format!("第 {ln} 行：期望 function，实际 {k}"));
        }
        tokenize_into(&mut toks_buf, rest, ln)?;
        out.push(parse_function(&toks_buf, ln)?);
    }
    Ok(out)
}

fn parse_private_dims_segment(seg: &ParallelSegment<'_>) -> Result<Vec<PrivateDim>, String> {
    let mut r = SegReader::new(seg);
    let mut out = Vec::with_capacity(seg.count.min(1 << 20));
    let mut seen: std::collections::HashMap<String, usize> =
        std::collections::HashMap::with_capacity(seg.count.min(1 << 20));
    let mut toks_buf: Vec<Tok<'_>> = Vec::new();
    for _ in 0..seg.count {
        let (ln, line) = r.next_nonempty()?;
        let (k, rest) = split_kw(line).ok_or_else(|| format!("第 {ln} 行语法错"))?;
        if k != "private-dim" {
            return Err(format!("第 {ln} 行：期望 private-dim，实际 {k}"));
        }
        tokenize_into(&mut toks_buf, rest, ln)?;
        let dim = parse_private_dim(&toks_buf, ln)?;
        let key = match dim.owner_def_index {
            Some(owner) => format!("o:{owner}\0{}", dim.name.to_uppercase()),
            None => format!("k:{}\0{}", dim.function_key.to_uppercase(), dim.name),
        };
        if let Some(prev_ln) = seen.insert(key, ln) {
            return Err(match dim.owner_def_index {
                Some(owner) => format!(
                    "第 {ln} 行 private-dim 同 owner 私有变量重复: ownerDefIndex={owner}/{}（首见第 {prev_ln} 行）",
                    dim.name
                ),
                None => format!(
                    "第 {ln} 行：private-dim 声明重复: {}/{}（首见第 {prev_ln} 行）",
                    dim.function_key, dim.name
                ),
            });
        }
        out.push(dim);
    }
    Ok(out)
}

fn decode_inner<'t>(
    text: &'t str,
    functions_rx: Option<&std::sync::mpsc::Receiver<Result<Vec<FunctionMeta>, String>>>,
    private_rx: Option<&std::sync::mpsc::Receiver<Result<Vec<PrivateDim>, String>>>,
) -> Result<BootMeta, String> {
    // 容忍 BOM（产生器不写，但宿主拷贝可能带）。
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut lines = text.lines().enumerate().peekable();
    let mut m = BootMeta::default();
    // 跨行复用的记号缓冲（函数段 122k 行、私有声明段 26k 行）。
    let mut toks_buf: Vec<Tok<'t>> = Vec::new();
    // rall-l4：分段读数（`ERBCC_TIMING=1` 才记；关闭态每次 lap 只是一次布尔判断）。
    let mut tm = crate::timing::Timing::from_env("meta");

    // ---- 头部三行（强制） ----
    let (ln, line) = lines.next().ok_or("meta 为空")?;
    let kw = must_kw(ln, line, "format-version")?;
    m.format_version = parse_u32(kw, ln)?;
    if m.format_version != 3 {
        return Err(format!("第 {ln} 行：format-version {}（仅支持 3）", m.format_version));
    }
    let (ln, line) = lines.peek().copied().ok_or("meta 缺 engine 行")?;
    let (k, rest) = split_kw(line).ok_or_else(|| format!("第 {ln} 行语法错"))?;
    if k != "engine" {
        return Err(format!("第 {ln} 行：期望 engine，实际 {k}"));
    }
    lines.next();
    m.engine = parse_single_quoted(rest, ln)?;
    let (ln, line) = lines.peek().copied().ok_or("meta 缺 program-sha256 行")?;
    let (k, rest) = split_kw(line).ok_or_else(|| format!("第 {ln} 行语法错"))?;
    if k != "program-sha256" {
        return Err(format!("第 {ln} 行：期望 program-sha256，实际 {k}"));
    }
    lines.next();
    let sha = rest.trim();
    m.program_sha256 = if sha == "-" {
        None
    } else {
        let toks = tokenize_line(rest, ln)?;
        match toks.as_slice() {
            [Tok::Str(s)] if s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()) => {
                Some(s.to_string())
            }
            _ => return Err(format!("第 {ln} 行：program-sha256 不是 64 位十六进制串或 -")),
        }
    };

    // ---- labels（生产零读者：逐 token 校验后丢弃，仅计 labelset/label 行数） ----
    let n = expect_count(&mut lines, "labels")?;
    for _ in 0..n {
        let (ln, line) = next_nonempty(&mut lines)?;
        let (k, rest) = split_kw(line).ok_or_else(|| format!("第 {ln} 行语法错"))?;
        if k != "labelset" {
            return Err(format!("第 {ln} 行：期望 labelset，实际 {k}"));
        }
        let l = validate_labelset_header(rest, ln)?;
        m.counts.labelsets += 1;
        for _ in 0..l {
            let (ln, line) = next_nonempty(&mut lines)?;
            let (k, rest) = split_kw(line).ok_or_else(|| format!("第 {ln} 行语法错"))?;
            if k != "label" {
                return Err(format!("第 {ln} 行：期望 label，实际 {k}"));
            }
            validate_label_line(rest, ln)?;
            m.counts.label_lines += 1;
        }
    }
    tm.lap("labels");
    // ---- files（生产零读者：逐 token 校验后丢弃，仅计数） ----
    let n = expect_count(&mut lines, "files")?;
    for _ in 0..n {
        let (ln, line) = next_nonempty(&mut lines)?;
        let (k, rest) = split_kw(line).ok_or_else(|| format!("第 {ln} 行语法错"))?;
        if k != "file" {
            return Err(format!("第 {ln} 行：期望 file，实际 {k}"));
        }
        validate_file_line(rest, ln)?;
        m.counts.files += 1;
    }
    tm.lap("files");
    // ---- data-sections（生产零读者：下标 + 整段词法校验后丢弃载荷物化） ----
    let n = expect_count(&mut lines, "data-sections")?;
    for _ in 0..n {
        let (ln, line) = next_nonempty(&mut lines)?;
        let (k, rest) = split_kw(line).ok_or_else(|| format!("第 {ln} 行语法错"))?;
        if k != "datasec" {
            return Err(format!("第 {ln} 行：期望 datasec，实际 {k}"));
        }
        validate_datasec_line(rest, ln)?;
        m.counts.data_sections += 1;
    }
    tm.lap("datasec");
    // ---- functions ----
    let n = expect_count(&mut lines, "functions")?;
    if let Some(rx) = functions_rx {
        let parsed = rx
            .recv()
            .map_err(|_| "meta functions 并行解码线程异常中断".to_string())??;
        if parsed.len() != n as usize {
            return Err(format!(
                "第 {ln} 行：functions 并行解码条数 {} 与声明 {n} 不符",
                parsed.len()
            ));
        }
        // 仅按空行口径推进原迭代器到 global-dims 段首，不重复分词/分配。
        for _ in 0..n {
            next_nonempty(&mut lines)?;
        }
        m.functions = parsed;
    } else {
        m.functions.reserve(n.min(1 << 20) as usize);
        for _ in 0..n {
            let (ln, line) = next_nonempty(&mut lines)?;
            let (k, rest) = split_kw(line).ok_or_else(|| format!("第 {ln} 行语法错"))?;
            if k != "function" {
                return Err(format!("第 {ln} 行：期望 function，实际 {k}"));
            }
            tokenize_into(&mut toks_buf, rest, ln)?;
            m.functions.push(parse_function(&toks_buf, ln)?);
        }
    }
    tm.lap("functions");
    // ---- global-dims ----
    let n = expect_count(&mut lines, "global-dims")?;
    m.global_dims.reserve(n.min(1 << 20) as usize);
    for _ in 0..n {
        let (ln, line) = next_nonempty(&mut lines)?;
        let (k, rest) = split_kw(line).ok_or_else(|| format!("第 {ln} 行语法错"))?;
        if k != "global-dim" {
            return Err(format!("第 {ln} 行：期望 global-dim，实际 {k}"));
        }
        let mut it = tokenize_line(rest, ln)?.into_iter();
        let file = match it.next() {
            Some(Tok::Str(s)) => s.to_string(),
            _ => return Err(format!("第 {ln} 行 global-dim 形状非法")),
        };
        let line_no = match it.next() {
            Some(Tok::Bare(v)) => parse_i32(v, ln)?,
            _ => return Err(format!("第 {ln} 行 global-dim 形状非法")),
        };
        let raw = match it.next() {
            Some(Tok::Str(s)) => s.to_string(),
            _ => return Err(format!("第 {ln} 行 global-dim 形状非法")),
        };
        if it.next().is_some() {
            return Err(format!("第 {ln} 行 global-dim 形状非法"));
        }
        m.global_dims.push(GlobalDim { file, line: line_no, raw });
    }
    tm.lap("global-dims");
    // ---- private-dims ----
    let n = expect_count(&mut lines, "private-dims")?;
    if let Some(rx) = private_rx {
        let parsed = rx
            .recv()
            .map_err(|_| "meta private-dims 并行解码线程异常中断".to_string())??;
        if parsed.len() != n as usize {
            return Err(format!(
                "private-dims 并行解码条数 {} 与声明 {n} 不符",
                parsed.len()
            ));
        }
        for _ in 0..n {
            next_nonempty(&mut lines)?;
        }
        m.private_dims = parsed;
    } else {
        m.private_dims.reserve(n.min(1 << 20) as usize);
        let mut seen_private_dim: std::collections::HashMap<String, usize> =
            std::collections::HashMap::with_capacity(n.min(1 << 20) as usize);
        for _ in 0..n {
            let (ln, line) = next_nonempty(&mut lines)?;
            let (k, rest) = split_kw(line).ok_or_else(|| format!("第 {ln} 行语法错"))?;
            if k != "private-dim" {
                return Err(format!("第 {ln} 行：期望 private-dim，实际 {k}"));
            }
            tokenize_into(&mut toks_buf, rest, ln)?;
            let dim = parse_private_dim(&toks_buf, ln)?;
            // 旧侧车（无 owner 原子）保持原口径：`(function_key, name)` 精确去重；
            // 新侧车按声明 owner 去重：同一 owner 下 ASCII 大小写不敏感的私有名仍是重复，
            // 不同 owner 的同名声明（同名兄弟函数的私有变量）互相独立。
            let key = match dim.owner_def_index {
                Some(owner) => format!("o:{owner}\0{}", dim.name.to_uppercase()),
                None => format!(
                    "k:{}\0{}",
                    dim.function_key.to_uppercase(),
                    dim.name
                ),
            };
            if let Some(prev_ln) = seen_private_dim.insert(key, ln) {
                return Err(match dim.owner_def_index {
                    Some(owner) => format!(
                        "第 {ln} 行 private-dim 同 owner 私有变量重复: ownerDefIndex={owner}/{}（首见第 {prev_ln} 行）",
                        dim.name
                    ),
                    None => format!(
                        "第 {ln} 行：private-dim 声明重复: {}/{}（首见第 {prev_ln} 行）",
                        dim.function_key, dim.name
                    ),
                });
            }
            m.private_dims.push(dim);
        }
    }
    tm.lap("private-dims");
    // ---- dim-config ----
    let (ln, line) = next_nonempty(&mut lines)?;
    let (k, rest) = split_kw(line).ok_or_else(|| format!("第 {ln} 行语法错"))?;
    if k != "dim-config" {
        return Err(format!("第 {ln} 行：期望 dim-config，实际 {k}"));
    }
    m.dim_parse_config.system_save_in_binary = parse_bit(rest.trim(), ln)?;
    // ---- macros / constants ----
    let n = expect_count(&mut lines, "macros")?;
    m.dim_parse_config.macros.reserve(n.min(1 << 20) as usize);
    for _ in 0..n {
        let (ln, line) = next_nonempty(&mut lines)?;
        let (k, rest) = split_kw(line).ok_or_else(|| format!("第 {ln} 行语法错"))?;
        if k != "macro" {
            return Err(format!("第 {ln} 行：期望 macro，实际 {k}"));
        }
        match tokenize_line(rest, ln)?.as_slice() {
            [Tok::Str(a), Tok::Str(b)] => m.dim_parse_config.macros.push((a.to_string(), b.to_string())),
            _ => return Err(format!("第 {ln} 行 macro 形状非法")),
        }
    }
    let n = expect_count(&mut lines, "constants")?;
    m.dim_parse_config.int_constants.reserve(n.min(1 << 20) as usize);
    for _ in 0..n {
        let (ln, line) = next_nonempty(&mut lines)?;
        let (k, rest) = split_kw(line).ok_or_else(|| format!("第 {ln} 行语法错"))?;
        if k != "const" {
            return Err(format!("第 {ln} 行：期望 const，实际 {k}"));
        }
        match tokenize_line(rest, ln)?.as_slice() {
            [Tok::Str(name), Tok::Bare(v)] => {
                let v = v.parse::<i64>().map_err(|_| format!("第 {ln} 行 const 值非 i64"))?;
                m.dim_parse_config.int_constants.push((name.to_string(), v));
            }
            _ => return Err(format!("第 {ln} 行 const 形状非法")),
        }
    }
    tm.lap("dim-config+macros");
    // ---- 可选段：str-constants / load-warnings / param-defaults / method-types ----
    if peek_kw(&mut lines, "str-constants") {
        let n = expect_count(&mut lines, "str-constants")?;
        m.dim_parse_config.str_constants.reserve(n.min(1 << 20) as usize);
        for _ in 0..n {
            let (ln, line) = next_nonempty(&mut lines)?;
            let (k, rest) = split_kw(line).ok_or_else(|| format!("第 {ln} 行语法错"))?;
            if k != "str-const" {
                return Err(format!("第 {ln} 行：期望 str-const，实际 {k}"));
            }
            match tokenize_line(rest, ln)?.as_slice() {
                [Tok::Str(a), Tok::Str(b)] => {
                    m.dim_parse_config.str_constants.push((a.to_string(), b.to_string()))
                }
                _ => return Err(format!("第 {ln} 行 str-const 形状非法")),
            }
        }
    }
    if peek_kw(&mut lines, "load-warnings") {
        let n = expect_count(&mut lines, "load-warnings")?;
        m.counts.load_warnings = Some(n);
        for _ in 0..n {
            let (ln, line) = next_nonempty(&mut lines)?;
            let (k, rest) = split_kw(line).ok_or_else(|| format!("第 {ln} 行语法错"))?;
            if k != "load-warn" {
                return Err(format!("第 {ln} 行：期望 load-warn，实际 {k}"));
            }
            validate_load_warn_line(rest, ln)?;
        }
    }
    if peek_kw(&mut lines, "param-defaults") {
        let n = expect_count(&mut lines, "param-defaults")?;
        m.param_defaults.reserve(n.min(1 << 20) as usize);
        for _ in 0..n {
            let (ln, line) = next_nonempty(&mut lines)?;
            let (k, rest) = split_kw(line).ok_or_else(|| format!("第 {ln} 行语法错"))?;
            if k != "param-default" {
                return Err(format!("第 {ln} 行：期望 param-default，实际 {k}"));
            }
            let toks = tokenize_line(rest, ln)?;
            let key = match toks.first() {
                Some(Tok::Str(s)) => s.to_string(),
                _ => return Err(format!("第 {ln} 行 param-default 缺函数键")),
            };
            let payload = render_tokens(&toks[1..]);
            m.param_defaults.push((key, payload));
        }
    }
    if peek_kw(&mut lines, "method-types") {
        let n = expect_count(&mut lines, "method-types")?;
        for _ in 0..n {
            let (ln, line) = next_nonempty(&mut lines)?;
            let (k, rest) = split_kw(line).ok_or_else(|| format!("第 {ln} 行语法错"))?;
            if k != "method-type" {
                return Err(format!("第 {ln} 行：期望 method-type，实际 {k}"));
            }
            validate_method_type_line(rest, ln)?;
            m.counts.method_types += 1;
        }
    }
    tm.lap("optional-secs");
    // ---- end（允许未知的尾部纯文本行仅当以 `end` 结束） ----
    match lines.next() {
        Some((_ln, line)) if line.trim() == "end" => {}
        Some((ln, line)) => {
            return Err(format!("第 {ln} 行：期望 end，实际 {line:?}"));
        }
        None => return Err("meta 缺 end 行".to_string()),
    }
    // ---- 旁路签名块（`signatures N` + N 行 `signature ...`） ----
    if let Some((ln, line)) = lines.peek().copied() {
        if let Some((k, rest)) = split_kw(line) {
            if k == "signatures" {
                lines.next();
                let n = parse_u32(rest.trim(), ln)?;
                m.counts.signatures = n;
                for _ in 0..n {
                    match lines.next() {
                        Some((ln, line)) => {
                            if !line.starts_with("signature ") && !line.starts_with("signature\t") {
                                return Err(format!("第 {ln} 行：期望 signature 行"));
                            }
                        }
                        None => return Err(format!("签名块声明 {n} 行，实际不足")),
                    }
                }
            }
        }
    }
    for (ln, line) in lines {
        if line.trim().is_empty() {
            continue;
        }
        return Err(format!("第 {ln} 行：end 之后出现未预期内容 {line:?}"));
    }
    tm.lap("tail+signatures");
    tm.report();
    Ok(m)
}

// ---------------------------------------------------------------------------

fn must_kw<'a>(ln: usize, line: &'a str, want: &str) -> Result<&'a str, String> {
    let (k, rest) = split_kw(line).ok_or_else(|| format!("第 {ln} 行语法错"))?;
    if k != want {
        return Err(format!("第 {ln} 行：期望 {want}，实际 {k}"));
    }
    Ok(rest.trim())
}

/// 首个空白处切 `(关键字, 余下)`。
///
/// rall-l4：按字节扫（分隔符是 ASCII，UTF-8 续字节 ≥0x80 永不误匹配）。旧实现对每一行
/// 走 `char::find`（UTF-8 逐码点解码）——552k 行 × 平均 40 字符 ≈ 50 ms 纯解码开销。
fn split_kw(line: &str) -> Option<(&str, &str)> {
    let b = line.as_bytes();
    let mut s = 0usize;
    while s < b.len() && (b[s] == b' ' || b[s] == b'\t' || b[s] == b'\r') {
        s += 1;
    }
    if s >= b.len() {
        return None;
    }
    let mut e = s;
    while e < b.len() && b[e] != b' ' && b[e] != b'\t' && b[e] != b'\r' {
        e += 1;
    }
    Some((&line[s..e], &line[e..]))
}

fn peek_kw<'a, I: Iterator<Item = (usize, &'a str)>>(
    lines: &mut std::iter::Peekable<I>,
    want: &str,
) -> bool {
    matches!(lines.peek(), Some((_, line)) if split_kw(line).map(|(k, _)| k == want).unwrap_or(false))
}

type Lines<'a> = std::iter::Peekable<std::iter::Enumerate<std::str::Lines<'a>>>;

/// 空行判据按字节（只认空格/制表/回车；与 `str::trim().is_empty()` 对 ASCII 空白等价，
/// 且不逐码点解码）。
#[inline]
fn is_blank(line: &str) -> bool {
    line.as_bytes()
        .iter()
        .all(|c| matches!(c, b' ' | b'\t' | b'\r'))
}

fn next_nonempty<'a>(lines: &mut Lines<'a>) -> Result<(usize, &'a str), String> {
    for (ln, line) in lines.by_ref() {
        if is_blank(line) {
            continue;
        }
        return Ok((ln, line));
    }
    Err("meta 意外结束".to_string())
}

fn expect_count<'a>(lines: &mut Lines<'a>, kw: &str) -> Result<u32, String> {
    let (ln, line) = next_nonempty(lines)?;
    let (k, rest) = split_kw(line).ok_or_else(|| format!("第 {ln} 行语法错"))?;
    if k != kw {
        return Err(format!("第 {ln} 行：期望 {kw}，实际 {k}"));
    }
    parse_u32(rest.trim(), ln)
}

fn parse_u32(s: &str, ln: usize) -> Result<u32, String> {
    s.parse::<u32>().map_err(|_| format!("第 {ln} 行：{s:?} 不是 u32"))
}

fn parse_i32(s: &str, ln: usize) -> Result<i32, String> {
    s.parse::<i32>().map_err(|_| format!("第 {ln} 行：{s:?} 不是 i32"))
}

fn parse_bit(s: &str, ln: usize) -> Result<bool, String> {
    match s {
        "0" => Ok(false),
        "1" => Ok(true),
        _ => Err(format!("第 {ln} 行：位字段 {s:?} 不是 0/1")),
    }
}

fn parse_single_quoted(rest: &str, ln: usize) -> Result<String, String> {
    match tokenize_line(rest, ln)?.as_slice() {
        [Tok::Str(s)] => Ok(s.to_string()),
        _ => Err(format!("第 {ln} 行：期望单个引号串")),
    }
}

fn parse_function(toks: &[Tok<'_>], ln: usize) -> Result<FunctionMeta, String> {
    let bad = || format!("第 {ln} 行 function 形状非法");
    fn bare<'a>(t: &'a Tok<'a>) -> Option<&'a str> {
        if let Tok::Bare(s) = t {
            Some(s)
        } else {
            None
        }
    }
    // index defIndex "key" "name" flags argInt argStr localSize localsSize
    // [floatLocalSize [returnsFloat]] "position"
    if toks.len() < 10 {
        return Err(bad());
    }
    let index = parse_u32(bare(&toks[0]).ok_or_else(bad)?, ln)?;
    let def_index = parse_u32(bare(&toks[1]).ok_or_else(bad)?, ln)?;
    let flags = parse_u32(bare(&toks[4]).ok_or_else(bad)?, ln)?;
    let arg_int_count = parse_u32(bare(&toks[5]).ok_or_else(bad)?, ln)?;
    let arg_str_count = parse_u32(bare(&toks[6]).ok_or_else(bad)?, ln)?;
    let local_size = parse_u32(bare(&toks[7]).ok_or_else(bad)?, ln)?;
    let locals_size = parse_u32(bare(&toks[8]).ok_or_else(bad)?, ln)?;
    let extras = &toks[9..toks.len() - 1];
    let (float_local_size, returns_float) = match extras.len() {
        0 => (None, None),
        1 => (Some(parse_u32(bare(&extras[0]).ok_or_else(bad)?, ln)?), None),
        2 => {
            let fls = parse_u32(bare(&extras[0]).ok_or_else(bad)?, ln)?;
            let rf = parse_bit(bare(&extras[1]).ok_or_else(bad)?, ln)?;
            (Some(fls), Some(rf))
        }
        _ => return Err(bad()),
    };
    // key/name/position 三条字符串按所有权移出，避免逐函数 clone（真实语料 122k 条）。
    let pos = match toks.last().unwrap() {
        Tok::Str(s) => s.to_string(),
        _ => return Err(bad()),
    };
    let key: &str = match &toks[2] {
        Tok::Str(s) => s.as_ref(),
        _ => return Err(bad()),
    };
    let name_raw: &str = match &toks[3] {
        Tok::Str(s) => s.as_ref(),
        _ => return Err(bad()),
    };
    // 真实语料 130,545 条函数 key 与 name 全部同串：共享同一份 Arc<str>，省一半名字分配。
    let name: std::sync::Arc<str> = std::sync::Arc::from(name_raw);
    let key = if key == name_raw { name.clone() } else { std::sync::Arc::from(key) };
    Ok(FunctionMeta {
        index,
        def_index,
        key,
        name,
        flags,
        arg_int_count,
        arg_str_count,
        local_size,
        locals_size,
        float_local_size,
        returns_float,
        position: pos,
    })
}

fn parse_private_dim(toks: &[Tok], ln: usize) -> Result<PrivateDim, String> {
    let bad = || format!("第 {ln} 行 private-dim 形状非法");
    // "funcKey" "name" b b b b b b b b b dims defaultsInt defaultsStr [defaultsFloat]
    if toks.len() < 14 {
        return Err(bad());
    }
    let function_key = match &toks[0] {
        Tok::Str(s) => s.to_string(),
        _ => return Err(bad()),
    };
    let name = match &toks[1] {
        Tok::Str(s) => s.to_string(),
        _ => return Err(bad()),
    };
    let bit_at = |i: usize| -> Result<bool, String> {
        match &toks[i] {
            Tok::Bare(s) => parse_bit(s, ln),
            _ => Err(bad()),
        }
    };
    let is_str = bit_at(2)?;
    let is_const = bit_at(3)?;
    let is_ref = bit_at(4)?;
    let is_global = bit_at(5)?;
    let is_savedata = bit_at(6)?;
    let is_chara_data = bit_at(7)?;
    let is_static = bit_at(8)?;
    let is_private = bit_at(9)?;
    let is_float = bit_at(10)?;
    let dims = match &toks[11] {
        Tok::Bare(s) if *s == "-" => None,
        Tok::Bare(csv) => {
            let mut v = Vec::new();
            for p in csv.split(',') {
                v.push(p.trim().parse::<i64>().map_err(|_| bad())?);
            }
            Some(v)
        }
        _ => return Err(bad()),
    };
    let defaults_int = match &toks[12] {
        Tok::Bare(s) if *s == "-" => None,
        Tok::Str(s) if s.is_empty() => Some(Vec::new()),
        Tok::Bare(csv) => {
            let mut v = Vec::new();
            for p in csv.split(',') {
                v.push(p.trim().parse::<i64>().map_err(|_| bad())?);
            }
            Some(v)
        }
        _ => return Err(bad()),
    };
    // defaultsStr: `-` | `(...)` 引号串列表。tokenize 会产出 `(` `"a"` ... `)`，聚合。
    let mut i = 13;
    let defaults_str = match &toks[i] {
        Tok::Bare(s) if *s == "-" => {
            i += 1;
            None
        }
        Tok::ParenOpen => {
            i += 1;
            let mut v = Vec::new();
            loop {
                match toks.get(i) {
                    Some(Tok::ParenClose) => {
                        i += 1;
                        break;
                    }
                    Some(Tok::Str(s)) => {
                        v.push(s.to_string());
                        i += 1;
                    }
                    _ => return Err(bad()),
                }
            }
            Some(v)
        }
        _ => return Err(bad()),
    };
    // v3 行尾可选原子：`[<defaultsFloat>] [@<ownerDefIndex>]`。owner 以 `@` 开头，
    // 与裸浮点无歧义；旧侧车没有 `@...` ⇒ owner=None。
    let mut defaults_float = None;
    let mut owner_def_index = None;
    if let Some(tok) = toks.get(i) {
        match tok {
            Tok::Bare(s) if s.starts_with('@') => {
                owner_def_index = Some(parse_owner_def_index(s, ln)?);
                i += 1;
            }
            Tok::Bare(s) => {
                defaults_float = Some(s.parse::<f64>().map_err(|_| bad())?);
                i += 1;
                if let Some(Tok::Bare(o)) = toks.get(i) {
                    if o.starts_with('@') {
                        owner_def_index = Some(parse_owner_def_index(o, ln)?);
                        i += 1;
                    }
                }
            }
            _ => return Err(bad()),
        }
    }
    if i != toks.len() {
        return Err(bad());
    }
    Ok(PrivateDim {
        function_key,
        name,
        owner_def_index,
        spec: PrivateDimSpec {
            is_str,
            is_const,
            is_ref,
            is_global,
            is_savedata,
            is_chara_data,
            is_static,
            is_private,
            is_float,
            dims,
            defaults_int,
            defaults_str,
            defaults_float,
        },
    })
}

/// 解析 v3 `private-dim` 行尾的权威 owner 原子 `@<u32>`。
/// 只接受 ASCII 十进制非负整数（拒绝 `@`、`@-1`、`@+1`、`@1x`）。
fn parse_owner_def_index(s: &str, ln: usize) -> Result<u32, String> {
    let digits = s.strip_prefix('@').unwrap_or("");
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return Err(format!(
            "第 {ln} 行 private-dim ownerDefIndex 形状非法（期望 @<非负整数>）: {s}"
        ));
    }
    digits
        .parse::<u32>()
        .map_err(|_| format!("第 {ln} 行 private-dim ownerDefIndex 超出 u32: {s}"))
}

// ---------------------------------------------------------------------------
// 词法：引号串 / 裸记号 / 括号

/// 词法记号（rall-l4 借用化）：普通串/裸记号一律借用输入行切片，只有含转义序列的
/// 引号串才 `Cow::Owned`。旧实现逐 token `String`：真实语料 `.meta` 552k 行、
/// `function` 段 122k 行×约 13 token，一次性 ~200 万次堆分配是 meta 解码 395 ms 的主因。
#[derive(Debug, Clone, PartialEq, Eq)]
enum Tok<'a> {
    Str(std::borrow::Cow<'a, str>),
    Bare(&'a str),
    ParenOpen,
    ParenClose,
}

/// 复用缓冲的记号化（真实语料 552k 行，逐行新建/释放 `Vec` 是纯浪费）：调用方清空一次缓冲
/// 反复使用；所有行同属 `.meta` 文本的同一个生命周期，故缓冲可跨行复用。
fn tokenize_into<'a>(out: &mut Vec<Tok<'a>>, s: &'a str, ln: usize) -> Result<(), String> {
    // W25-L3：按字节扫描（分隔符/转义符均为 ASCII，UTF-8 多字节续字节 ≥0x80 不会误匹配），
    // 去掉旧实现每行 `s.chars().collect::<Vec<char>>()` 的整块分配与逐 char 索引；引号串普通
    // 字符段按字节切片直接 append，仅转义序列落字符。产出 Tok 与旧实现逐字一致。
    out.clear();
    let b = s.as_bytes();
    let n = b.len();
    let mut i = 0usize;
    while i < n {
        let c = b[i];
        if c == b' ' || c == b'\t' || c == b'\r' {
            i += 1;
            continue;
        }
        match c {
            b'(' => {
                out.push(Tok::ParenOpen);
                i += 1;
            }
            b')' => {
                out.push(Tok::ParenClose);
                i += 1;
            }
            b'"' => {
                i += 1;
                // 无转义的引号串（真实语料里压倒性多数：文件路径 / 函数键 / 名字）直接借用切片。
                let quote_start = i;
                let mut buf = String::new();
                let mut has_escape = false;
                let mut seg_start = i;
                loop {
                    if i >= n {
                        return Err(format!("第 {ln} 行：引号串未闭合"));
                    }
                    let ch = b[i];
                    if ch == b'"' {
                        i += 1;
                        if has_escape {
                            buf.push_str(&s[seg_start..i - 1]);
                            out.push(Tok::Str(std::borrow::Cow::Owned(buf)));
                        } else {
                            out.push(Tok::Str(std::borrow::Cow::Borrowed(&s[quote_start..i - 1])));
                        }
                        break;
                    }
                    if ch == b'\\' {
                        has_escape = true;
                        buf.push_str(&s[seg_start..i]);
                        i += 1;
                        let esc = *b.get(i).ok_or_else(|| format!("第 {ln} 行：转义截断"))?;
                        match esc {
                            b'"' => {
                                buf.push('"');
                                i += 1;
                            }
                            b'\\' => {
                                buf.push('\\');
                                i += 1;
                            }
                            b'n' => {
                                buf.push('\n');
                                i += 1;
                            }
                            b'r' => {
                                buf.push('\r');
                                i += 1;
                            }
                            b't' => {
                                buf.push('\t');
                                i += 1;
                            }
                            b'u' => {
                                if i + 4 >= n {
                                    return Err(format!("第 {ln} 行：\\u 转义截断"));
                                }
                                let hex = std::str::from_utf8(&b[i + 1..i + 5])
                                    .map_err(|_| format!("第 {ln} 行：\\u 转义不是 ASCII 十六进制"))?;
                                let v = u32::from_str_radix(hex, 16)
                                    .map_err(|_| format!("第 {ln} 行：\\u{hex} 不是十六进制"))?;
                                let ch2 = char::from_u32(v)
                                    .ok_or_else(|| format!("第 {ln} 行：\\u{hex} 不是合法码点"))?;
                                buf.push(ch2);
                                i += 5;
                            }
                            other if other.is_ascii_graphic() => {
                                return Err(format!("第 {ln} 行：未知转义 \\{}", other as char))
                            }
                            other => {
                                return Err(format!("第 {ln} 行：未知转义字节 \\x{other:02X}"))
                            }
                        }
                        seg_start = i;
                    } else {
                        i += 1;
                    }
                }
            }
            _ => {
                let start = i;
                while i < n && !matches!(b[i], b' ' | b'\t' | b'\r' | b'(' | b')') {
                    i += 1;
                }
                out.push(Tok::Bare(&s[start..i]));
            }
        }
    }
    Ok(())
}

/// 一次性记号化（小段/单行场景；大段走 [`tokenize_into`] 复用缓冲）。
fn tokenize_line(s: &str, ln: usize) -> Result<Vec<Tok<'_>>, String> {
    let mut out = Vec::new();
    tokenize_into(&mut out, s, ln)?;
    Ok(out)
}

fn render_tokens(toks: &[Tok<'_>]) -> String {
    let mut s = String::new();
    for (i, t) in toks.iter().enumerate() {
        if i > 0 {
            s.push(' ');
        }
        match t {
            Tok::Str(v) => {
                s.push('"');
                for c in v.chars() {
                    match c {
                        '"' => s.push_str("\\\""),
                        '\\' => s.push_str("\\\\"),
                        '\n' => s.push_str("\\n"),
                        '\r' => s.push_str("\\r"),
                        '\t' => s.push_str("\\t"),
                        c => s.push(c),
                    }
                }
                s.push('"');
            }
            Tok::Bare(v) => s.push_str(v),
            Tok::ParenOpen => s.push('('),
            Tok::ParenClose => s.push(')'),
        }
    }
    s
}

// ---------------------------------------------------------------------------
// 零分配校验扫描器（生产零读者旁路段专用）
//
// 规则与 [`tokenize_line`] 逐字节对齐（空白/括号/引号串与转义），但不构造解码后的
// `String`：旁路段（files/labels/data-sections/method-types/load-warnings）在 Rust
// 生产面零读者，解码只需逐 token 校验形状与词法、校验后丢弃物化内容。错误检测不削弱：
// 未闭合引号、非法转义、坏 `\u`、数值字段非整数、token 数不符均在 decode 期报错。

struct Scan<'a> {
    b: &'a [u8],
    i: usize,
    ln: usize,
}

enum ScanTok<'a> {
    Str,
    Bare(&'a str),
    ParenOpen,
    ParenClose,
}

impl<'a> Scan<'a> {
    fn new(s: &'a str, ln: usize) -> Self {
        Self { b: s.as_bytes(), i: 0, ln }
    }

    fn next(&mut self) -> Result<Option<ScanTok<'a>>, String> {
        let n = self.b.len();
        while self.i < n && matches!(self.b[self.i], b' ' | b'\t' | b'\r') {
            self.i += 1;
        }
        if self.i >= n {
            return Ok(None);
        }
        let c = self.b[self.i];
        match c {
            b'(' => {
                self.i += 1;
                Ok(Some(ScanTok::ParenOpen))
            }
            b')' => {
                self.i += 1;
                Ok(Some(ScanTok::ParenClose))
            }
            b'"' => {
                self.i += 1;
                loop {
                    if self.i >= n {
                        return Err(format!("第 {} 行：引号串未闭合", self.ln));
                    }
                    let ch = self.b[self.i];
                    if ch == b'"' {
                        self.i += 1;
                        break;
                    }
                    if ch == b'\\' {
                        self.i += 1;
                        let esc = *self
                            .b
                            .get(self.i)
                            .ok_or_else(|| format!("第 {} 行：转义截断", self.ln))?;
                        match esc {
                            b'"' | b'\\' | b'n' | b'r' | b't' => {
                                self.i += 1;
                            }
                            b'u' => {
                                if self.i + 4 >= n {
                                    return Err(format!("第 {} 行：\\u 转义截断", self.ln));
                                }
                                let hex = std::str::from_utf8(&self.b[self.i + 1..self.i + 5])
                                    .map_err(|_| format!("第 {} 行：\\u 非 ASCII 十六进制", self.ln))?;
                                let v = u32::from_str_radix(hex, 16)
                                    .map_err(|_| format!("第 {} 行：\\u{hex} 不是十六进制", self.ln))?;
                                char::from_u32(v)
                                    .ok_or_else(|| format!("第 {} 行：\\u{hex} 不是合法码点", self.ln))?;
                                self.i += 5;
                            }
                            other if other.is_ascii_graphic() => {
                                return Err(format!("第 {} 行：未知转义 \\{}", self.ln, other as char))
                            }
                            other => {
                                return Err(format!("第 {} 行：未知转义字节 \\x{other:02X}", self.ln))
                            }
                        }
                    } else {
                        self.i += 1;
                    }
                }
                Ok(Some(ScanTok::Str))
            }
            _ => {
                let start = self.i;
                while self.i < n
                    && !matches!(self.b[self.i], b' ' | b'\t' | b'\r' | b'(' | b')')
                {
                    self.i += 1;
                }
                let word = std::str::from_utf8(&self.b[start..self.i])
                    .map_err(|_| format!("第 {} 行：记号非 UTF-8", self.ln))?;
                Ok(Some(ScanTok::Bare(word)))
            }
        }
    }

    /// 期望恰好结束（无多余 token）。
    fn expect_end(&mut self) -> Result<(), String> {
        if self.next()?.is_some() {
            return Err(format!("第 {} 行：多余 token", self.ln));
        }
        Ok(())
    }
}

/// `labelset "key" <u32 内层 label 数>`：返回内层 label 数。
fn validate_labelset_header(rest: &str, ln: usize) -> Result<u32, String> {
    let mut sc = Scan::new(rest, ln);
    if !matches!(sc.next()?, Some(ScanTok::Str)) {
        return Err(format!("第 {ln} 行 labelset 形状非法"));
    }
    let l = match sc.next()? {
        Some(ScanTok::Bare(num)) => parse_u32(num, ln)?,
        _ => return Err(format!("第 {ln} 行 labelset 形状非法")),
    };
    sc.expect_end()?;
    Ok(l)
}

/// `label "name" <i32 pc>`。
fn validate_label_line(rest: &str, ln: usize) -> Result<(), String> {
    let mut sc = Scan::new(rest, ln);
    if !matches!(sc.next()?, Some(ScanTok::Str)) {
        return Err(format!("第 {ln} 行 label 形状非法"));
    }
    match sc.next()? {
        Some(ScanTok::Bare(pc)) => parse_i32(pc, ln)?,
        _ => return Err(format!("第 {ln} 行 label 形状非法")),
    };
    sc.expect_end()
}

/// `file "path" "sha"`：恰好两个引号串。
fn validate_file_line(rest: &str, ln: usize) -> Result<(), String> {
    let mut sc = Scan::new(rest, ln);
    if !matches!(sc.next()?, Some(ScanTok::Str)) {
        return Err(format!("第 {ln} 行 file 形状非法"));
    }
    if !matches!(sc.next()?, Some(ScanTok::Str)) {
        return Err(format!("第 {ln} 行 file 形状非法"));
    }
    sc.expect_end()
}

/// `datasec <u32 idx> <payload...>`：下标为整数且载荷非空；其余 token 仅做词法校验。
fn validate_datasec_line(rest: &str, ln: usize) -> Result<(), String> {
    let mut sc = Scan::new(rest, ln);
    let first = sc
        .next()?
        .ok_or_else(|| format!("第 {ln} 行 datasec 载荷为空"))?;
    match first {
        ScanTok::Bare(idx) => parse_u32(idx, ln)?,
        _ => return Err(format!("第 {ln} 行 datasec 下标非整数")),
    };
    let mut has_payload = false;
    while sc.next()?.is_some() {
        has_payload = true;
    }
    if !has_payload {
        return Err(format!("第 {ln} 行 datasec 载荷为空"));
    }
    Ok(())
}

/// `load-warn "file" <i32 line> "message"`。
fn validate_load_warn_line(rest: &str, ln: usize) -> Result<(), String> {
    let mut sc = Scan::new(rest, ln);
    if !matches!(sc.next()?, Some(ScanTok::Str)) {
        return Err(format!("第 {ln} 行 load-warn 形状非法"));
    }
    match sc.next()? {
        Some(ScanTok::Bare(line_no)) => parse_i32(line_no, ln)?,
        _ => return Err(format!("第 {ln} 行 load-warn 形状非法")),
    };
    if !matches!(sc.next()?, Some(ScanTok::Str)) {
        return Err(format!("第 {ln} 行 load-warn 形状非法"));
    }
    sc.expect_end()
}

/// `method-type "key" <I|S|U>`。
fn validate_method_type_line(rest: &str, ln: usize) -> Result<(), String> {
    let mut sc = Scan::new(rest, ln);
    if !matches!(sc.next()?, Some(ScanTok::Str)) {
        return Err(format!("第 {ln} 行 method-type 形状非法"));
    }
    let t = match sc.next()? {
        Some(ScanTok::Bare(t)) if t.len() == 1 => t,
        _ => return Err(format!("第 {ln} 行 method-type 形状非法")),
    };
    let c = t.as_bytes()[0];
    if !matches!(c, b'I' | b'S' | b'U') {
        return Err(format!("第 {ln} 行 method-type 类型 {t} 不是 I/S/U"));
    }
    sc.expect_end()
}

#[cfg(test)]
mod private_dim_owner_tests {
    use super::*;

    fn meta(private_dims: &[&str]) -> String {
        let mut s = String::from(
            "format-version 3\nengine \"test\"\nprogram-sha256 -\n\
             labels 0\nfiles 0\ndata-sections 0\nfunctions 0\nglobal-dims 0\n",
        );
        s.push_str(&format!("private-dims {}\n", private_dims.len()));
        for row in private_dims {
            s.push_str("private-dim ");
            s.push_str(row);
            s.push('\n');
        }
        s.push_str(
            "dim-config 0\nmacros 0\nconstants 0\nstr-constants 0\nend\n",
        );
        s
    }

    fn row(key: &str, name: &str, tail: &str) -> String {
        format!("\"{key}\" \"{name}\" 0 0 0 0 0 0 0 1 0 - - -{tail}")
    }

    #[test]
    fn owner_is_optional_on_legacy_and_parsed_after_float() {
        let r0 = row("EVENTEND", "LEGACY", "");
        let r1 = row("EVENTEND", "OWNED", " @6241");
        let r2 = row("EVENTEND", "FLOAT_OWNED", " 1.5 @6242");
        let m = decode(&meta(&[&r0, &r1, &r2])).expect("valid owner metadata");
        assert_eq!(m.private_dims[0].owner_def_index, None);
        assert_eq!(m.private_dims[1].owner_def_index, Some(6241));
        assert_eq!(m.private_dims[1].name, "OWNED");
        assert_eq!(m.private_dims[2].spec.defaults_float, Some(1.5));
        assert_eq!(m.private_dims[2].owner_def_index, Some(6242));
    }

    #[test]
    fn same_name_siblings_with_distinct_owners_are_independent() {
        let a = row("EVENTEND", "SHARED", " @2389");
        let b = row("EVENTEND", "SHARED", " @6240");
        let m = decode(&meta(&[&a, &b])).expect("不同 owner 的同名兄弟声明合法");
        assert_eq!(m.private_dims.len(), 2);
        assert_eq!(m.private_dims[0].owner_def_index, Some(2389));
        assert_eq!(m.private_dims[1].owner_def_index, Some(6240));
    }

    #[test]
    fn same_owner_case_insensitive_duplicate_is_rejected() {
        let a = row("EVENTEND", "Shared", " @6240");
        let b = row("EVENTEND", "SHARED", " @6240");
        let err = decode(&meta(&[&a, &b])).unwrap_err();
        assert!(err.contains("同 owner 私有变量重复"), "{err}");
        assert!(err.contains("ownerDefIndex=6240"), "{err}");
    }

    #[test]
    fn legacy_duplicate_keeps_reject_and_malformed_owner_is_rejected() {
        let a = row("EVENTEND", "X", "");
        let b = row("EVENTEND", "X", "");
        let err = decode(&meta(&[&a, &b])).unwrap_err();
        assert!(err.contains("private-dim 声明重复"), "{err}");
        for bad in [" @", " @-1", " @+1", " @12x", " @4294967296", " @1 @2", " 1.5 @x"] {
            let r = row("EVENTEND", "X", bad);
            assert!(decode(&meta(&[&r])).is_err(), "{bad} 应被拒");
        }
    }
}
