//! `patch-format.yaml` text header codec (`PatchHeader.kt`).
//!
//! Form: UTF-8 LF text lines `key value`; v1 需 15 个必填键，v2 可带可选
//! `private-dims` / `function-metas` 引号载荷。键按解码器状态机出现，未知键
//! 被忽略以维持 Kotlin 兼容读取；最后以单独 `---` 结束，其后立即是嵌入的
//! `.erbc` 体。行解码严格 UTF-8，每行最多剥一个尾随 CR，与
//! `PatchHeaderCodec.LineCursor` 一致。

use crate::error::PatchError;

pub const PATCH_FORMAT_VERSION_1: i32 = 1;
pub const PATCH_FORMAT_VERSION_2: i32 = 2;
pub const HEADER_END_MARKER: &str = "---";
pub const SHA256_HEX_LENGTH: usize = 64;
pub const FIELD_PRIVATE_DIMS: &str = "private-dims";
pub const FIELD_FUNCTION_METAS: &str = "function-metas";

pub const FIELD_NAMES: [&str; 15] = [
    "erbc-patch",
    "base-instructions",
    "base-functions",
    "base-statements",
    "base-strings",
    "base-longs",
    "base-exprs",
    "base-sha256",
    "compiler",
    "patch-functions",
    "patch-statements",
    "patch-strings",
    "patch-longs",
    "patch-exprs",
    "entry-function",
];

const FIELD_FORMAT: &str = FIELD_NAMES[0];
const FIELD_BASE_INSTRUCTIONS: &str = FIELD_NAMES[1];
const FIELD_BASE_FUNCTIONS: &str = FIELD_NAMES[2];
const FIELD_BASE_STATEMENTS: &str = FIELD_NAMES[3];
const FIELD_BASE_STRINGS: &str = FIELD_NAMES[4];
const FIELD_BASE_LONGS: &str = FIELD_NAMES[5];
const FIELD_BASE_EXPRS: &str = FIELD_NAMES[6];
const FIELD_BASE_SHA256: &str = FIELD_NAMES[7];
const FIELD_COMPILER: &str = FIELD_NAMES[8];
const FIELD_PATCH_FUNCTIONS: &str = FIELD_NAMES[9];
const FIELD_PATCH_STATEMENTS: &str = FIELD_NAMES[10];
const FIELD_PATCH_STRINGS: &str = FIELD_NAMES[11];
const FIELD_PATCH_LONGS: &str = FIELD_NAMES[12];
const FIELD_PATCH_EXPRS: &str = FIELD_NAMES[13];
const FIELD_ENTRY_FUNCTION: &str = FIELD_NAMES[14];

fn known_field(name: &str) -> bool {
    FIELD_NAMES.contains(&name) || name == FIELD_PRIVATE_DIMS || name == FIELD_FUNCTION_METAS
}

pub fn is_lower_hex_sha256(s: &str) -> bool {
    s.len() == SHA256_HEX_LENGTH
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn header_err(message: impl Into<String>) -> PatchError {
    PatchError::header("补丁头", message)
}

/// JSON-style quoted scalar (`PatchHeaderCodec.quote`): `"` `\` `\n` `\r` `\t`
/// plus `\uXXXX` (lowercase hex) for all other C0 controls. Always one line.
pub fn quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Parse one quoted token at `start` (a char index pointing at `"`).
/// Returns the decoded value and the char index just past the closing quote.
pub fn parse_quoted_at(text: &str, start: usize, what: &str) -> Result<(String, usize), PatchError> {
    let chars: Vec<char> = text.chars().collect();
    parse_quoted_chars(&chars, start, what)
}

fn parse_quoted_chars(chars: &[char], start: usize, what: &str) -> Result<(String, usize), PatchError> {
    if chars.get(start) != Some(&'"') {
        return Err(PatchError::header(
            what,
            "必须是引号串（形如 \"...\"）",
        ));
    }
    let mut i = start + 1;
    let mut out = String::new();
    loop {
        let Some(&c) = chars.get(i) else {
            return Err(PatchError::header(what, "引号串未闭合"));
        };
        if c == '"' {
            i += 1;
            break;
        }
        if c != '\\' {
            if (c as u32) < 0x20 {
                return Err(PatchError::header(
                    what,
                    format!(
                        "引号串里出现未转义的控制字符（0x{:x}）：写侧恒转义，读侧不认这种形态",
                        c as u32
                    ),
                ));
            }
            out.push(c);
            i += 1;
            continue;
        }
        i += 1;
        let Some(&n) = chars.get(i) else {
            return Err(PatchError::header(what, "的转义符后意外结束"));
        };
        match n {
            '"' => {
                out.push('"');
                i += 1;
            }
            '\\' => {
                out.push('\\');
                i += 1;
            }
            'n' => {
                out.push('\n');
                i += 1;
            }
            'r' => {
                out.push('\r');
                i += 1;
            }
            't' => {
                out.push('\t');
                i += 1;
            }
            'u' => {
                let unit = read_u16_escape(&chars, i + 1)
                    .ok_or_else(|| PatchError::header(what, "的 \\u 转义需要 4 位十六进制"))?;
                i += 5;
                if (0xD800..=0xDBFF).contains(&unit) {
                    // A valid surrogate pair is written as two consecutive
                    // \uXXXX escapes in the JVM string; combine them.
                    let low = if chars.get(i) == Some(&'\\') && chars.get(i + 1) == Some(&'u') {
                        read_u16_escape(&chars, i + 2)
                    } else {
                        None
                    };
                    let Some(low) = low.filter(|l| (0xDC00..=0xDFFF).contains(l)) else {
                        return Err(PatchError::header(
                            what,
                            "出现孤立的高位 UTF-16 代理项（Rust 字符串不能表示）",
                        ));
                    };
                    i += 6;
                    let code = 0x1_0000
                        + ((u32::from(unit) - 0xD800) << 10)
                        + (u32::from(low) - 0xDC00);
                    out.push(char::from_u32(code).ok_or_else(|| {
                        PatchError::header(what, "代理对未组合为合法 Unicode 标量")
                    })?);
                } else if (0xDC00..=0xDFFF).contains(&unit) {
                    return Err(PatchError::header(
                        what,
                        "出现孤立的低位 UTF-16 代理项（Rust 字符串不能表示）",
                    ));
                } else {
                    out.push(char::from_u32(u32::from(unit)).ok_or_else(|| {
                        PatchError::header(what, "出现孤立的 UTF-16 代理项（Rust 字符串不能表示）")
                    })?);
                }
            }
            other => {
                return Err(PatchError::header(
                    what,
                    format!("出现未知转义 \\{other}"),
                ));
            }
        }
    }
    Ok((out, i))
}

fn read_u16_escape(chars: &[char], start: usize) -> Option<u16> {
    if start + 4 > chars.len() {
        return None;
    }
    let mut value: u16 = 0;
    for &c in &chars[start..start + 4] {
        let d = c.to_digit(16)?;
        value = value.checked_mul(16)?.checked_add(d as u16)?;
    }
    Some(value)
}

fn skip_blank(chars: &[char], mut i: usize) -> usize {
    while matches!(chars.get(i), Some(' ' | '\t')) {
        i += 1;
    }
    i
}

fn parse_quoted_field(text: &str, field: &str) -> Result<String, PatchError> {
    let chars: Vec<char> = text.chars().collect();
    let i = skip_blank(&chars, 0);
    if chars.get(i) != Some(&'"') {
        return Err(PatchError::header(
            field,
            format!("{field} 必须是引号串（形如 \"...\"）"),
        ));
    }
    let (value, after) = parse_quoted_chars(&chars, i, field)?;
    let j = skip_blank(&chars, after);
    if j < chars.len() {
        return Err(PatchError::header(
            field,
            format!("{field} 有多余内容：{}", chars[j..].iter().collect::<String>()),
        ));
    }
    Ok(value)
}

/// 按 Kotlin/JVM `Double.toString()` 口径渲染私有维度浮点默认值（patch 文本头 v2）。
///
/// 精确委托纯 Rust 移植的 JDK17 `FloatingDecimal`（保留 Big/64位路径与舍入语义）：
/// 覆盖 `-0.0/NaN/Infinity/-Infinity`、subnormal、区间定点与科学计数版式；
/// 429 条真 JDK17 oracle 见 `tests/data/jdk17_double_oracle.txt` 并逐条回归。
/// 特殊值 `NaN`/`Infinity`/`-Infinity`/`±0.0`、十进制区间 `[1e-3, 1e7)`、区间外科学计数
/// （`E` 大写、尾数补 `.0`、指数不带前导零）。JVM `Double.toString` 不输出十六进制浮点
/// （那是 `Double.toHexString`），故无 hex 分支；Rust `{:?}`/`{:e}` 的最短表示与 JDK 同值。
pub fn kotlin_double_to_string(v: f64) -> String {
    crate::jdk_floating_decimal::to_java_format(v)
}

#[derive(Debug, Clone, PartialEq)]
pub struct PrivateDimSpec {
    pub name: String,
    pub is_str: bool,
    pub dims: Vec<i32>,
    pub is_const: bool,
    pub is_ref: bool,
    pub is_global: bool,
    pub is_savedata: bool,
    pub is_chara_data: bool,
    pub is_static: bool,
    pub is_private: bool,
    pub defaults_int: Option<Vec<i64>>,
    pub defaults_str: Option<Vec<String>>,
    pub defaults_float: Option<f64>,
    pub is_float: bool,
}

impl Default for PrivateDimSpec {
    fn default() -> Self {
        Self {
            name: String::new(),
            is_str: false,
            dims: Vec::new(),
            is_const: false,
            is_ref: false,
            is_global: false,
            is_savedata: false,
            is_chara_data: false,
            is_static: false,
            is_private: false,
            defaults_int: None,
            defaults_str: None,
            defaults_float: None,
            is_float: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct PrivateDim {
    pub function_key: String,
    pub spec: PrivateDimSpec,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FunctionMetaRecord {
    pub offset: i32,
    pub name: String,
    pub is_method: bool,
    pub returns_str: bool,
    pub returns_float: bool,
    pub float_local_size: i32,
    pub local_size: i32,
    pub locals_size: i32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PatchHeader {
    pub base_instruction_count: i32,
    pub base_function_count: i32,
    pub base_statement_count: i32,
    pub base_string_count: i32,
    pub base_long_count: i32,
    pub base_expr_count: i32,
    pub base_sha256: String,
    pub compiler: String,
    pub patch_function_count: i32,
    pub patch_statement_count: i32,
    pub patch_string_count: i32,
    pub patch_long_count: i32,
    pub patch_expr_count: i32,
    pub entry_function: String,
    pub private_dims: Vec<PrivateDim>,
    pub function_metas: Vec<FunctionMetaRecord>,
    pub format_version: i32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PatchBaseIdentity {
    pub instruction_count: i32,
    pub function_count: i32,
    pub statement_count: i32,
    pub string_count: i32,
    pub long_count: i32,
    pub expr_count: i32,
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PatchIdentityMismatch {
    pub field: String,
    pub expected: String,
    pub actual: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ParsedHeader {
    pub header: PatchHeader,
    /// Offset of the first byte of the embedded `.erbc` body.
    pub body_offset: usize,
}

impl PatchHeader {
    pub fn validate(&self) -> Result<(), PatchError> {
        if self.format_version != PATCH_FORMAT_VERSION_1 && self.format_version != PATCH_FORMAT_VERSION_2 {
            return Err(header_err(format!(
                "只产出补丁格式 v{PATCH_FORMAT_VERSION_1} 或 v{PATCH_FORMAT_VERSION_2}，收到 {}",
                self.format_version
            )));
        }
        if self.format_version < PATCH_FORMAT_VERSION_2
            && self
                .private_dims
                .iter()
                .any(|p| p.spec.is_float || p.spec.defaults_float.is_some())
        {
            return Err(header_err(format!(
                "补丁格式 v{} 的 private-dims 记录装不下浮点声明",
                self.format_version
            )));
        }
        let counts = [
            ("base-instructions", self.base_instruction_count),
            ("base-functions", self.base_function_count),
            ("base-statements", self.base_statement_count),
            ("base-strings", self.base_string_count),
            ("base-longs", self.base_long_count),
            ("base-exprs", self.base_expr_count),
            ("patch-functions", self.patch_function_count),
            ("patch-statements", self.patch_statement_count),
            ("patch-strings", self.patch_string_count),
            ("patch-longs", self.patch_long_count),
            ("patch-exprs", self.patch_expr_count),
        ];
        for (name, value) in counts {
            if value < 0 {
                return Err(header_err(format!("{name} 为负：{value}")));
            }
        }
        if !is_lower_hex_sha256(&self.base_sha256) {
            return Err(header_err(format!(
                "base-sha256 必须是 {SHA256_HEX_LENGTH} 位小写十六进制"
            )));
        }
        let upper_entry = rusera_vm_ir::java_unicode_upper::uppercase_str(&self.entry_function);
        if upper_entry.is_empty() {
            return Err(header_err("entry-function 为空"));
        }
        if self.entry_function != upper_entry {
            return Err(header_err(format!(
                "entry-function 必须大写归一，实为 {}",
                self.entry_function
            )));
        }
        let mut seen_dims: Vec<(&str, &str)> = Vec::with_capacity(self.private_dims.len());
        for p in &self.private_dims {
            if p.function_key.is_empty() {
                return Err(header_err("private-dims 的函数键为空"));
            }
            if p.function_key
                != rusera_vm_ir::java_unicode_upper::uppercase_str(&p.function_key)
            {
                return Err(header_err(format!(
                    "private-dims 的函数键必须大写归一：{}",
                    p.function_key
                )));
            }
            if p.spec.name.is_empty() {
                return Err(header_err(format!(
                    "private-dims 的变量名为空：{}",
                    p.function_key
                )));
            }
            for &d in &p.spec.dims {
                if d < 0 {
                    return Err(header_err(format!(
                        "private-dims 的维度为负：{}/{} = {d}",
                        p.function_key, p.spec.name
                    )));
                }
            }
            let key = (p.function_key.as_str(), p.spec.name.as_str());
            if seen_dims.contains(&key) {
                return Err(header_err(format!(
                    "private-dims 声明重复：{}/{}",
                    p.function_key, p.spec.name
                )));
            }
            seen_dims.push(key);
        }
        let mut seen_offsets: Vec<i32> = Vec::with_capacity(self.function_metas.len());
        for m in &self.function_metas {
            if m.offset < 0 || m.offset >= self.patch_function_count {
                return Err(header_err(format!(
                    "function-metas 的 offset 越出补丁函数窗口：{}（patch-functions = {}）",
                    m.offset, self.patch_function_count
                )));
            }
            if m.name.is_empty() {
                return Err(header_err(format!(
                    "function-metas 的函数名为空（offset = {}）",
                    m.offset
                )));
            }
            for (label, value) in [
                ("floatLocalSize", m.float_local_size),
                ("localSize", m.local_size),
                ("localsSize", m.locals_size),
            ] {
                if value < 0 || value == i32::MAX {
                    return Err(header_err(format!(
                        "function-metas 的 {label} 越官方合法域(0..int.MaxValue-1)：{value}（offset = {}）",
                        m.offset
                    )));
                }
            }
            if m.returns_float && !m.is_method {
                return Err(header_err(format!(
                    "function-metas 的 returnsFloat 只允许出现在方法上：#{} ",
                    m.name
                )));
            }
            if seen_offsets.contains(&m.offset) {
                return Err(header_err(format!(
                    "function-metas 的 offset 重复：{}（{}）",
                    m.offset, m.name
                )));
            }
            seen_offsets.push(m.offset);
        }
        Ok(())
    }

    /// Canonical text form (15 field lines + optional segment lines + `---\n`).
    pub fn encode(&self) -> Result<String, PatchError> {
        self.validate()?;
        let mut out = String::with_capacity(384);
        let fields: [(&str, String); 15] = [
            (FIELD_FORMAT, self.format_version.to_string()),
            (FIELD_BASE_INSTRUCTIONS, self.base_instruction_count.to_string()),
            (FIELD_BASE_FUNCTIONS, self.base_function_count.to_string()),
            (FIELD_BASE_STATEMENTS, self.base_statement_count.to_string()),
            (FIELD_BASE_STRINGS, self.base_string_count.to_string()),
            (FIELD_BASE_LONGS, self.base_long_count.to_string()),
            (FIELD_BASE_EXPRS, self.base_expr_count.to_string()),
            (FIELD_BASE_SHA256, quote(&self.base_sha256)),
            (FIELD_COMPILER, quote(&self.compiler)),
            (FIELD_PATCH_FUNCTIONS, self.patch_function_count.to_string()),
            (FIELD_PATCH_STATEMENTS, self.patch_statement_count.to_string()),
            (FIELD_PATCH_STRINGS, self.patch_string_count.to_string()),
            (FIELD_PATCH_LONGS, self.patch_long_count.to_string()),
            (FIELD_PATCH_EXPRS, self.patch_expr_count.to_string()),
            (
                FIELD_ENTRY_FUNCTION,
                quote(&rusera_vm_ir::java_unicode_upper::uppercase_str(
                    &self.entry_function,
                )),
            ),
        ];
        for (name, value) in fields {
            out.push_str(name);
            out.push(' ');
            out.push_str(&value);
            out.push('\n');
        }
        if !self.private_dims.is_empty() {
            out.push_str(FIELD_PRIVATE_DIMS);
            out.push(' ');
            out.push_str(&quote(&encode_private_dims(&self.private_dims, self.format_version)));
            out.push('\n');
        }
        if !self.function_metas.is_empty() {
            out.push_str(FIELD_FUNCTION_METAS);
            out.push(' ');
            out.push_str(&quote(&encode_function_metas(&self.function_metas)));
            out.push('\n');
        }
        out.push_str(HEADER_END_MARKER);
        out.push('\n');
        Ok(out)
    }

    /// Compare the 7 base identity readings in field order; on any mismatch
    /// every difference is returned (no short-circuit).
    pub fn check_against(
        &self,
        base: &PatchBaseIdentity,
    ) -> Result<(), Vec<PatchIdentityMismatch>> {
        let mut out = Vec::new();
        let mut count = |field: &str, expected: i32, actual: i32| {
            if expected != actual {
                out.push(PatchIdentityMismatch {
                    field: field.to_string(),
                    expected: expected.to_string(),
                    actual: actual.to_string(),
                });
            }
        };
        count(FIELD_BASE_INSTRUCTIONS, self.base_instruction_count, base.instruction_count);
        count(FIELD_BASE_FUNCTIONS, self.base_function_count, base.function_count);
        count(FIELD_BASE_STATEMENTS, self.base_statement_count, base.statement_count);
        count(FIELD_BASE_STRINGS, self.base_string_count, base.string_count);
        count(FIELD_BASE_LONGS, self.base_long_count, base.long_count);
        count(FIELD_BASE_EXPRS, self.base_expr_count, base.expr_count);
        if self.base_sha256 != base.sha256 {
            out.push(PatchIdentityMismatch {
                field: FIELD_BASE_SHA256.to_string(),
                expected: self.base_sha256.clone(),
                actual: base.sha256.clone(),
            });
        }
        if out.is_empty() {
            Ok(())
        } else {
            Err(out)
        }
    }
}

/// Strict UTF-8 line cursor: LF splits lines, one trailing CR is stripped,
/// empty lines are preserved and never skipped.
struct LineCursor<'a> {
    bytes: &'a [u8],
    pos: usize,
    line_no: usize,
}

impl<'a> LineCursor<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self {
            bytes,
            pos: 0,
            line_no: 0,
        }
    }

    fn next(&mut self) -> Result<Option<String>, PatchError> {
        if self.pos >= self.bytes.len() {
            return Ok(None);
        }
        let from = self.pos;
        let mut i = from;
        while i < self.bytes.len() && self.bytes[i] != b'\n' {
            i += 1;
        }
        let mut to = i;
        if to > from && self.bytes[to - 1] == b'\r' {
            to -= 1;
        }
        self.line_no += 1;
        self.pos = if i < self.bytes.len() { i + 1 } else { self.bytes.len() };
        std::str::from_utf8(&self.bytes[from..to])
            .map(|s| Some(s.to_string()))
            .map_err(|_| {
                header_err(format!(
                    "第 {} 行：补丁头不是合法 UTF-8（头必须是 UTF-8 文本，二进制只许出现在 {HEADER_END_MARKER} 之后）",
                    self.line_no
                ))
            })
    }
}

/// Parse a patch header from the first bytes of a patch artifact; the body
/// starts at `body_offset` and is not inspected here.
pub fn parse(bytes: &[u8]) -> Result<ParsedHeader, PatchError> {
    let mut cur = LineCursor::new(bytes);
    let mut values: Vec<(String, String, usize)> = Vec::with_capacity(20);
    loop {
        let Some(text) = cur.next()? else {
            return Err(header_err(format!(
                "补丁头不完整：读到文件尾也没遇到结束标记 {HEADER_END_MARKER}（头逐行 \"key value\"，必需 {} 项字段缺一即拒；已读 {} 项）",
                FIELD_NAMES.len(),
                values.len()
            )));
        };
        let line_no = cur.line_no;
        let sep = text.find([' ', '\t']);
        let (key, value): (String, String) = match sep {
            Some(sp) => (
                text[..sp].to_string(),
                text[sp + 1..].to_string(),
            ),
            None => (text.trim().to_string(), String::new()),
        };
        if key.is_empty() {
            return Err(header_err(format!(
                "第 {line_no} 行：空行（补丁头逐行 \"key value\"，空行不许出现在字段区）"
            )));
        }
        if key == HEADER_END_MARKER {
            if !value.trim().is_empty() {
                return Err(header_err(format!(
                    "第 {line_no} 行：{HEADER_END_MARKER} 行带载荷 {:?}（结束标记必须单独成行，其后才是 .erbc 字节）",
                    value
                )));
            }
            break;
        }
        if !known_field(&key) {
            // R7-E1: unknown fields are skipped and never bind to a known field.
            continue;
        }
        if values.iter().any(|(k, _, _)| *k == key) {
            let first = values.iter().find(|(k, _, _)| *k == key).map(|(_, _, n)| *n).unwrap_or(0);
            return Err(header_err(format!(
                "第 {line_no} 行：字段重复 {key}（首次出现在第 {first} 行）"
            )));
        }
        values.push((key, value, line_no));
    }
    let missing: Vec<&str> = FIELD_NAMES
        .iter()
        .copied()
        .filter(|name| !values.iter().any(|(k, _, _)| k == name))
        .collect();
    if !missing.is_empty() {
        return Err(header_err(format!(
            "第 {} 行：{HEADER_END_MARKER} 提前出现，缺少 {}（必需 {} 项字段，实读 {} 项）",
            cur.line_no,
            missing.join("、"),
            FIELD_NAMES.len(),
            values.len()
        )));
    }
    let header = build_header(&values)?;
    Ok(ParsedHeader {
        header,
        body_offset: cur.pos,
    })
}

fn build_header(values: &[(String, String, usize)]) -> Result<PatchHeader, PatchError> {
    let find = |name: &str| -> (String, usize) {
        let (_, value, line) = values
            .iter()
            .find(|(k, _, _)| k == name)
            .expect("caller verified all required fields exist");
        (value.clone(), *line)
    };
    let int_of = |name: &str| -> Result<i32, PatchError> {
        let (raw, line) = find(name);
        let text = raw.trim();
        let v: i32 = text.parse().map_err(|_| {
            header_err(format!("第 {line} 行：{name} 不是整数：{text:?}"))
        })?;
        if v < 0 {
            return Err(header_err(format!("第 {line} 行：{name} 不能为负：{v}")));
        }
        if text != v.to_string() {
            return Err(header_err(format!(
                "第 {line} 行：{name} 不是规范十进制整数（不许前导零/加号/负零）：{text:?}"
            )));
        }
        Ok(v)
    };
    let str_of = |name: &str| -> Result<String, PatchError> {
        let (raw, line) = find(name);
        parse_quoted_field(&raw, &format!("第 {line} 行：{name}"))
    };

    let version_line = find(FIELD_FORMAT).1;
    let version = int_of(FIELD_FORMAT)?;
    if version > PATCH_FORMAT_VERSION_2 {
        return Err(header_err(format!(
            "第 {version_line} 行：补丁格式版本 {version} 高于本引擎支持的 v{PATCH_FORMAT_VERSION_2}（不猜、不降级解释：请升级引擎，或用当前引擎重编补丁）"
        )));
    }
    if version != PATCH_FORMAT_VERSION_1 && version != PATCH_FORMAT_VERSION_2 {
        return Err(header_err(format!(
            "第 {version_line} 行：补丁格式版本 {version} 非法（合法值只有 v{PATCH_FORMAT_VERSION_1} 与 v{PATCH_FORMAT_VERSION_2}）"
        )));
    }
    let (sha, sha_line) = find(FIELD_BASE_SHA256);
    let sha_line_no = sha_line;
    let sha = parse_quoted_field(&sha, &format!("第 {sha_line_no} 行：{FIELD_BASE_SHA256}"))?;
    if !is_lower_hex_sha256(&sha) {
        return Err(header_err(format!(
            "第 {sha_line_no} 行：{FIELD_BASE_SHA256} 必须是 {SHA256_HEX_LENGTH} 位小写十六进制（实际 {} 个字符：{sha:?}）",
            sha.len()
        )));
    }
    let (entry_raw, entry_line) = find(FIELD_ENTRY_FUNCTION);
    let entry = parse_quoted_field(&entry_raw, &format!("第 {entry_line} 行：{FIELD_ENTRY_FUNCTION}"))?;
    if entry.is_empty() {
        return Err(header_err(format!("第 {entry_line} 行：{FIELD_ENTRY_FUNCTION} 不能为空")));
    }
    if entry != rusera_vm_ir::java_unicode_upper::uppercase_str(&entry) {
        return Err(header_err(format!(
            "第 {entry_line} 行：{FIELD_ENTRY_FUNCTION} 必须大写归一，实为 {entry:?}（写侧恒写大写；读侧不接受小写，免得同一份产物两种键）"
        )));
    }
    let private_dims = if values.iter().any(|(k, _, _)| k == FIELD_PRIVATE_DIMS) {
        let (raw, line) = find(FIELD_PRIVATE_DIMS);
        let payload = parse_quoted_field(&raw, &format!("第 {line} 行：{FIELD_PRIVATE_DIMS}"))?;
        decode_private_dims(&payload, version)?
    } else {
        Vec::new()
    };
    let function_metas = if values.iter().any(|(k, _, _)| k == FIELD_FUNCTION_METAS) {
        let (raw, line) = find(FIELD_FUNCTION_METAS);
        let payload = parse_quoted_field(&raw, &format!("第 {line} 行：{FIELD_FUNCTION_METAS}"))?;
        decode_function_metas(&payload)?
    } else {
        Vec::new()
    };
    let header = PatchHeader {
        base_instruction_count: int_of(FIELD_BASE_INSTRUCTIONS)?,
        base_function_count: int_of(FIELD_BASE_FUNCTIONS)?,
        base_statement_count: int_of(FIELD_BASE_STATEMENTS)?,
        base_string_count: int_of(FIELD_BASE_STRINGS)?,
        base_long_count: int_of(FIELD_BASE_LONGS)?,
        base_expr_count: int_of(FIELD_BASE_EXPRS)?,
        base_sha256: sha,
        compiler: str_of(FIELD_COMPILER)?,
        patch_function_count: int_of(FIELD_PATCH_FUNCTIONS)?,
        patch_statement_count: int_of(FIELD_PATCH_STATEMENTS)?,
        patch_string_count: int_of(FIELD_PATCH_STRINGS)?,
        patch_long_count: int_of(FIELD_PATCH_LONGS)?,
        patch_expr_count: int_of(FIELD_PATCH_EXPRS)?,
        entry_function: entry,
        private_dims,
        function_metas,
        format_version: version,
    };
    header.validate()?;
    Ok(header)
}

// ---------------------------------------------------------------------------
// private-dims segment
// ---------------------------------------------------------------------------

fn bit(b: bool) -> &'static str {
    if b {
        "1"
    } else {
        "0"
    }
}

pub fn encode_private_dims(dims: &[PrivateDim], version: i32) -> String {
    dims.iter()
        .map(|p| {
            let s = &p.spec;
            let mut parts: Vec<String> = vec![
                quote(&p.function_key),
                quote(&s.name),
                bit(s.is_str).to_string(),
                bit(s.is_const).to_string(),
                bit(s.is_ref).to_string(),
                bit(s.is_global).to_string(),
                bit(s.is_savedata).to_string(),
                bit(s.is_chara_data).to_string(),
                bit(s.is_static).to_string(),
                bit(s.is_private).to_string(),
            ];
            if version >= PATCH_FORMAT_VERSION_2 {
                parts.push(bit(s.is_float).to_string());
            }
            parts.push(if s.dims.is_empty() {
                "-".to_string()
            } else {
                s.dims
                    .iter()
                    .map(|d| d.to_string())
                    .collect::<Vec<_>>()
                    .join(",")
            });
            parts.push(match &s.defaults_int {
                None => "-".to_string(),
                Some(values) if values.is_empty() => "\"\"".to_string(),
                Some(values) => values
                    .iter()
                    .map(|v| v.to_string())
                    .collect::<Vec<_>>()
                    .join(","),
            });
            parts.push(match &s.defaults_str {
                None => "-".to_string(),
                Some(values) => {
                    let items: Vec<String> = values.iter().map(|v| quote(v)).collect();
                    format!("({})", items.join(" "))
                }
            });
            if version >= PATCH_FORMAT_VERSION_2 {
                parts.push(match s.defaults_float {
                    Some(v) => kotlin_double_to_string(v),
                    None => "-".to_string(),
                });
            }
            parts.join(" ")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn decode_private_dims(raw: &str, version: i32) -> Result<Vec<PrivateDim>, PatchError> {
    if raw.is_empty() {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    let mut seen: Vec<(String, String)> = Vec::new();
    for (idx, rec) in raw.split('\n').enumerate() {
        let no = idx + 1;
        let mut r = Record::new(rec, "private-dims", no)?;
        let function_key = r.quoted("函数键")?;
        let name = r.quoted("变量名")?;
        let key = (function_key.clone(), name.clone());
        if seen.contains(&key) {
            return Err(r.fail(format!(
                "声明重复 {function_key}/{name}"
            )));
        }
        seen.push(key);
        let is_str = r.bit("isStr")?;
        let is_const = r.bit("isConst")?;
        let is_ref = r.bit("isRef")?;
        let is_global = r.bit("isGlobal")?;
        let is_savedata = r.bit("isSavedata")?;
        let is_chara_data = r.bit("isCharaData")?;
        let is_static = r.bit("isStatic")?;
        let is_private = r.bit("isPrivate")?;
        let is_float = if version >= PATCH_FORMAT_VERSION_2 {
            r.bit("isFloat")?
        } else {
            false
        };
        let dims = r.dims_csv()?;
        let defaults_int = r.defaults_int()?;
        let defaults_str = r.defaults_str_list()?;
        let defaults_float = if version >= PATCH_FORMAT_VERSION_2 {
            r.defaults_float()?
        } else {
            None
        };
        r.end()?;
        out.push(PrivateDim {
            function_key,
            spec: PrivateDimSpec {
                name,
                is_str,
                dims,
                is_const,
                is_ref,
                is_global,
                is_savedata,
                is_chara_data,
                is_static,
                is_private,
                defaults_int,
                defaults_str,
                defaults_float,
                is_float,
            },
        });
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// function-metas segment
// ---------------------------------------------------------------------------

pub fn encode_function_metas(records: &[FunctionMetaRecord]) -> String {
    records
        .iter()
        .map(|m| {
            [
                m.offset.to_string(),
                quote(&m.name),
                bit(m.is_method).to_string(),
                bit(m.returns_str).to_string(),
                bit(m.returns_float).to_string(),
                m.float_local_size.to_string(),
                m.local_size.to_string(),
                m.locals_size.to_string(),
            ]
            .join(" ")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn decode_function_metas(raw: &str) -> Result<Vec<FunctionMetaRecord>, PatchError> {
    if raw.is_empty() {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    for (idx, rec) in raw.split('\n').enumerate() {
        let no = idx + 1;
        let mut r = Record::new(rec, "function-metas", no)?;
        let offset = r.int("offset")?;
        let name = r.quoted("函数名")?;
        let is_method = r.bit("isMethod")?;
        let returns_str = r.bit("returnsStr")?;
        let returns_float = r.bit("returnsFloat")?;
        let float_local_size = r.int("floatLocalSize")?;
        let local_size = r.int("localSize")?;
        let locals_size = r.int("localsSize")?;
        r.end()?;
        out.push(FunctionMetaRecord {
            offset,
            name,
            is_method,
            returns_str,
            returns_float,
            float_local_size,
            local_size,
            locals_size,
        });
    }
    Ok(out)
}

/// Token cursor for one line of a segment payload (`PrivateDimsCodec.Record`
/// / `FunctionMetasCodec.Record`). Bare tokens are runs of non-blank chars;
/// quoted tokens share `parse_quoted_at`.
struct Record {
    chars: Vec<char>,
    i: usize,
    section: &'static str,
    no: usize,
}

impl Record {
    fn new(text: &str, section: &'static str, no: usize) -> Result<Self, PatchError> {
        Ok(Self {
            chars: text.chars().collect(),
            i: 0,
            section,
            no,
        })
    }

    fn fail(&self, message: impl Into<String>) -> PatchError {
        PatchError::header(
            format!("{} 第 {} 条", self.section, self.no),
            message.into(),
        )
    }

    fn skip_blank(&mut self) {
        self.i = skip_blank(&self.chars, self.i);
    }

    fn quoted(&mut self, what: &str) -> Result<String, PatchError> {
        self.skip_blank();
        if self.chars.get(self.i) != Some(&'"') {
            let rest: String = self.chars[self.i..].iter().take(32).collect();
            return Err(self.fail(format!("{what} 必须是引号串，实为 {rest:?}")));
        }
        let what_full = format!("{} 第 {} 条：{what}", self.section, self.no);
        let (value, end) = parse_quoted_chars(&self.chars, self.i, &what_full)?;
        self.i = end;
        Ok(value)
    }

    fn bare(&mut self, what: &str) -> Result<String, PatchError> {
        self.skip_blank();
        if self.i >= self.chars.len() {
            return Err(self.fail(format!("{what} 缺失")));
        }
        let start = self.i;
        while self.i < self.chars.len() && self.chars[self.i] != ' ' && self.chars[self.i] != '\t' {
            self.i += 1;
        }
        Ok(self.chars[start..self.i].iter().collect())
    }

    fn bit(&mut self, what: &str) -> Result<bool, PatchError> {
        match self.bare(what)?.as_str() {
            "0" => Ok(false),
            "1" => Ok(true),
            other => Err(self.fail(format!("{what} 必须是 0/1，实为 \"{other}\""))),
        }
    }

    fn int(&mut self, what: &str) -> Result<i32, PatchError> {
        let t = self.bare(what)?;
        let v: i32 = t
            .parse()
            .map_err(|_| self.fail(format!("{what} 不是整数：\"{t}\"")))?;
        if v < 0 {
            return Err(self.fail(format!("{what} 不能为负：{v}")));
        }
        Ok(v)
    }

    fn dims_csv(&mut self) -> Result<Vec<i32>, PatchError> {
        let t = self.bare("维度表")?;
        if t == "-" {
            return Ok(Vec::new());
        }
        let mut out = Vec::new();
        for it in t.split(',') {
            let v: i32 = it
                .parse()
                .map_err(|_| self.fail(format!("维度表 不是整数：\"{it}\"")))?;
            if v < 0 {
                return Err(self.fail(format!("维度表 不能为负：{v}")));
            }
            out.push(v);
        }
        Ok(out)
    }

    fn defaults_int(&mut self) -> Result<Option<Vec<i64>>, PatchError> {
        let t = self.bare("整型默认值表")?;
        if t == "-" {
            return Ok(None);
        }
        if t == "\"\"" {
            return Ok(Some(Vec::new()));
        }
        let mut out = Vec::new();
        for it in t.split(',') {
            let v: i64 = it
                .parse()
                .map_err(|_| self.fail(format!("整型默认值表 不是整数：\"{it}\"")))?;
            out.push(v);
        }
        Ok(Some(out))
    }

    fn defaults_str_list(&mut self) -> Result<Option<Vec<String>>, PatchError> {
        self.skip_blank();
        match self.chars.get(self.i) {
            None => return Err(self.fail("字符串默认值表 缺失")),
            Some('-') => {
                self.i += 1;
                return Ok(None);
            }
            Some('(') => self.i += 1,
            Some(_) => {
                let rest: String = self.chars[self.i..].iter().take(32).collect();
                return Err(self.fail(format!("字符串默认值表 必须是括号列表或 -，实为 {rest:?}")));
            }
        }
        let mut out = Vec::new();
        loop {
            self.skip_blank();
            match self.chars.get(self.i) {
                None => return Err(self.fail("字符串默认值表 括号未闭合")),
                Some(')') => {
                    self.i += 1;
                    break;
                }
                Some(_) => out.push(self.quoted("字符串默认值表")?),
            }
        }
        Ok(Some(out))
    }

    fn defaults_float(&mut self) -> Result<Option<f64>, PatchError> {
        let t = self.bare("浮点初值")?;
        if t == "-" {
            return Ok(None);
        }
        let v: f64 = t
            .parse()
            .map_err(|_| self.fail(format!("浮点初值 不是浮点数：\"{t}\"")))?;
        if !v.is_finite() {
            return Err(self.fail(format!("浮点初值 不是有限数：\"{t}\"")));
        }
        Ok(Some(v))
    }

    fn end(&mut self) -> Result<(), PatchError> {
        self.skip_blank();
        if self.i < self.chars.len() {
            let rest: String = self.chars[self.i..].iter().take(32).collect();
            return Err(self.fail(format!("记录 有多余内容：{rest:?}")));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{kotlin_double_to_string, parse_quoted_field};

    #[test]
    fn quoted_escape_rejects_every_lone_low_surrogate_without_panicking() {
        for unit in [0xDC00u16, 0xDC7F, 0xDC80, 0xDFFF] {
            let input = format!("\"\\u{unit:04x}\"");
            let err = parse_quoted_field(&input, "compiler")
                .expect_err("lone low surrogate must be a header error");
            assert!(err.to_string().contains("代理项"), "{err}");
        }
        assert_eq!(
            parse_quoted_field("\"\\ud83d\\ude00\"", "compiler").unwrap(),
            "😀"
        );
    }

    #[test]
    fn kotlin_double_to_string_matches_jdk() {
        // 期望值由 JDK 17 `Double.toString` 对拍（2026-12-23，reference-host）；覆盖特殊值、
        // 十进制/科学计数边界与极端指数，钉住 patch 文本头浮点渲染的跨实现契约。
        let cases: &[(f64, &str)] = &[
            (0.0, "0.0"),
            (-0.0, "-0.0"),
            (f64::NAN, "NaN"),
            (f64::INFINITY, "Infinity"),
            (f64::NEG_INFINITY, "-Infinity"),
            (1.0, "1.0"),
            (-1.25, "-1.25"),
            (0.001, "0.001"),
            (9999999.0, "9999999.0"),
            (1e7, "1.0E7"),
            (1e-4, "1.0E-4"),
            (0.0001, "1.0E-4"),
            (1.23e-10, "1.23E-10"),
            (1e20, "1.0E20"),
            (123.456, "123.456"),
            (1e308, "1.0E308"),
            (-1e-308, "-1.0E-308"),
        ];
        for (v, expected) in cases {
            assert_eq!(&kotlin_double_to_string(*v), expected, "v={v}");
        }
    }
}
