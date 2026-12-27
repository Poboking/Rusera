//! `program.meta` 的 `global-dims` 段原文（ERH 里的全局 `#DIM` / `#DIMS` / `#DIMF`）→ 全局用户变量
//! 装载计划：声明名、尺寸、类型、初值（CONST/默认值）。
//!
//! 为什么必须有这一层：反编译口径里 ERH 先于 ERB 装载，每条顶级 `#DIM` 在装载期进变量池
//! （C# `ErhLoader.cs:249-338` `analyzeSharpDimLines` 不动点解析→`:267` 注册；`Process.cs:309/:313`
//! 先 ERH 后 ERB）。`program.meta` 只带原文（`GlobalDim{file,line,raw}`），不在运行期解析就
//! 没有名字可查，`LAST_BGI_GID` 之类首个引用点即 `variable ... cannot be resolved`。
//!
//! 锚点（逐条语义都落在这两处，非手抄推断）：
//! - Kotlin `SystemVariableBootstrap.kt:132-164`：`stripComment`（`;` 引号外到行尾；引号内 `\` 转义
//!   下一字符；`"` 与 `'` 各自为定界符）。
//! - Kotlin `SystemVariableBootstrap.kt:167-180`：`splitDeclaration`（`#DIM`/`#DIMS`/`#DIMF`，
//!   关键字大写归一）。
//! - Kotlin `SystemVariableBootstrap.kt:312-398`：`install`（逐条 `DimParser.parse`；
//!   `:357-367` 全局 `REF` 被拒 `ErhLoader.cs:262-265` 抛 `NotImplCodeEE`、`:328-331` catch ⇒ warn 2
//!   且不注册；`:368-381` `declareUserVar` + `intConstants`/`strConstants` 标量 CONST 覆盖；
//!   `:476-493` `rememberConstant` 只认标量 `dims.size == 1 && totalSize == 1` 的 `CONST`）。
//! - Kotlin `UserVariables.kt:488-…`（`DimParser`）：尺寸/初值常量折叠；`UserVariables.kt:469-474` /
//!   `:896-…` 整数字面量形态（`0x` / `0b` / `p` 乘 2 的 n 次方 / `e` 乘 10 的 n 次方，十六进制尾数
//!   后 `p` 的指数位也按十六进制读）。
//!
//! 支持面：标量与数组（尺寸与初值为常量表达式）；`CHARADATA` 声明按 `[角色槽 0..256, 声明维…]`
//! 平铺为普通全局槽位（`len * CHARA_CAPACITY`，见 [`GlobalBinding`]），并保留 `is_const` 标记。
//! `CONST` 可支持的标量声明会产出只读槽区间（[`GlobalPlan::global_const_intervals`]），由
//! eager `lower_driver` / `lazy` 装配写入镜像；写路径由 exec 按该区间拒绝覆写。
//! `REF` / `#DIMF` 全局、零/负数或超限尺寸、无法常量折叠的尺寸/初值，以及
//! 多维 `CONST`、缺初值的 `CONST`、带初值的 `CHARADATA` 等组合记 `unsupported` 原因——
//! 引用点显式报不支持，不静默给错值。
//!
//! 所有尺寸/整型初值/字符串初值（含位运算、移位、十六进制指数、字符串重复与 `@"..."` 嵌套插值）
//! 都只调用 `rusera-vm-vars::try_eval_dim_*`；本模块仅做声明结构、顶层逗号切片和全局槽分配，
//! 不保留第二求值器或 fallback。
//!
//! TODO(verify)：`SAVEDATA` 存档序列化、`DYNAMIC` 的 `RESETDIM` 仍未接；`STATIC`/`GLOBAL`/
//! `SAVEDATA` 标志目前按普通全局槽位存放，读写寻址一致但不附带各自生命周期语义。

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use rusera_vm_exec::KeywordVarMeta;
use rusera_vm_fn::pc_dim_parse_config_shared;
use rusera_vm_ir::BootMeta;
use rusera_vm_vars::{
    parse_dim_declaration_with_config, try_eval_dim_expr, try_eval_dim_string,
    DimParseConfig as VmDimParseConfig,
};

use crate::keyword_tables::KeywordFoldTables;

/// 角色槽容量（与 `rusera-vm-session` 的 `VariableStore::new_system_with_sizes(256, …)`
/// 一致；eraTW `人物数量上限 = 200`，256 覆盖全量模板装载）：
/// CHARADATA 用户变量按 `[角色槽, 声明维…]` 平铺进全局用户槽位区。
pub const CHARA_CAPACITY: u32 = 256;

/// 一条全局用户变量的可寻址绑定（相对全局用户 INT/STR 区起点）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GlobalBinding {
    /// true = `#DIMS` 字符串桶；false = `#DIM` 整数桶。
    pub is_str: bool,
    /// true = `#DIM CHARADATA`：索引首维是角色槽，声明维从第 2 维起。
    pub is_chara: bool,
    /// 相对全局用户 INT/STR 区起点的展平基址（`unsupported.is_some()` 时无意义，填 0）。
    pub base: u32,
    /// 展平元素总数（标量 = 1）。
    pub len: u32,
    /// 声明各维长度（标量 = `[]`）；用于 `static_flat_index` 的多维下标展平。
    pub dims: Vec<u32>,
    /// `true` = 声明带 `CONST` 标志（只读；C# `ConstantToken.SetValue` 抛 AssignToConst，
    /// Kotlin `VariableStore.kt:2005/2119` `v.spec.isConst` 守卫）。
    pub is_const: bool,
    /// `Some(reason)` = 该声明存在当前运行期不能保证语义的形态；引用点显式 Unsupported。
    pub unsupported: Option<String>,
}

/// 全部全局 `#DIM` 声明的装载计划。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GlobalPlan {
    /// 原名（区分大小写）→ 绑定。
    by_name: BTreeMap<String, GlobalBinding>,
    /// ASCII 大写名 → 原名 key（Emuera 标识符大小写不敏感，`IdentifierDictionary` OrdinalIgnoreCase）。
    by_upper: BTreeMap<String, String>,
    /// 全局用户 INT 槽数（相对全局静态区之后追加）。
    pub int_slots: u32,
    /// 全局用户 STR 槽数（相对全局静态私有 STR 之后追加）。
    pub str_slots: u32,
    /// 全局用户 REAL 槽数（进程级 REAL 桶起点预留；当前全局 FLOAT 声明尚未接入，
    /// 恒 0。静态私有 REAL 以本值为 base 分配，后续接入时只在这里计数，避免与用户槽重叠）。
    pub real_slots: u32,
    /// `(相对全局用户 INT 区槽位, 初值)`。
    pub int_init: Vec<(u32, i64)>,
    /// `(相对全局用户 STR 区槽位, 初值)`。
    pub str_init: Vec<(u32, String)>,
}

impl GlobalPlan {
    /// 测试/未来全局 FLOAT 投影入口：设置用户 REAL 保留槽数（不影响 INT/STR 表）。
    pub(crate) fn with_real_slots(mut self, real_slots: u32) -> Self {
        self.real_slots = real_slots;
        self
    }

    fn has_decl(&self, name: &str) -> bool {
        self.by_upper.contains_key(&name.to_ascii_uppercase())
    }

    fn insert_unsupported(
        &mut self,
        name: String,
        reason: String,
        is_str: bool,
        is_chara: bool,
        is_const: bool,
    ) {
        self.by_upper
            .entry(name.to_ascii_uppercase())
            .or_insert_with(|| name.clone());
        self.by_name.insert(
            name,
            GlobalBinding {
                is_str,
                is_chara,
                base: 0,
                len: 0,
                dims: Vec::new(),
                is_const,
                unsupported: Some(reason),
            },
        );
    }

    /// 按名查绑定：先精确，再 ASCII 大小写不敏感。
    pub fn lookup(&self, name: &str) -> Option<&GlobalBinding> {
        if let Some(b) = self.by_name.get(name) {
            return Some(b);
        }
        self.by_upper
            .get(&name.to_ascii_uppercase())
            .and_then(|key| self.by_name.get(key))
    }

    /// 已登记声明条数（不是 INT/STR 槽数；槽数见 `int_slots`/`str_slots`）。
    pub fn decl_count(&self) -> usize {
        self.by_name.len()
    }

    pub fn is_empty(&self) -> bool {
        self.by_name.is_empty()
    }

    /// 全部声明（原名为 key；`VARSIZE` 尺寸台账等只读用途）。
    pub fn entries(&self) -> impl Iterator<Item = (&str, &GlobalBinding)> {
        self.by_name.iter().map(|(k, v)| (k.as_str(), v))
    }
}

/// `SystemVariableBootstrap.stripComment`（Kotlin `SystemVariableBootstrap.kt:132-164`）：
/// 引号外 `;` 起到行尾（只吞当前物理行）；引号内 `\` 带过下一字符；`"` 与 `'` 各自定界。
pub fn strip_comment(raw: &str) -> String {
    let chars: Vec<char> = raw.chars().collect();
    let mut out = String::with_capacity(raw.len());
    let mut i = 0usize;
    let mut quote: Option<char> = None;
    while i < chars.len() {
        let c = chars[i];
        if let Some(q) = quote {
            if c == '\\' && i + 1 < chars.len() {
                out.push(c);
                out.push(chars[i + 1]);
                i += 2;
                continue;
            }
            if c == q {
                quote = None;
            }
            out.push(c);
            i += 1;
            continue;
        }
        if c == '"' || c == '\'' {
            quote = Some(c);
            out.push(c);
            i += 1;
            continue;
        }
        if c == ';' {
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
            }
            continue;
        }
        out.push(c);
        i += 1;
    }
    out
}

/// `#DIM` / `#DIMS` / `#DIMF` 关键字与声明体；非 DIM 行返回 `None`
/// （`SystemVariableBootstrap.kt:167-180`：关键字 `uppercase()` 后判等）。
fn split_declaration(raw: &str) -> Option<(DimKeyword, &str)> {
    let text = raw.trim_start_matches(|c: char| c == '\u{feff}' || c == ' ' || c == '\t');
    if !text.starts_with('#') {
        return None;
    }
    let sp = text.find(|c: char| c == ' ' || c == '\t' || c == '\n' || c == '\r')?;
    let kw = &text[..sp];
    let kw_up = kw.to_ascii_uppercase();
    let kind = match kw_up.as_str() {
        "#DIM" => DimKeyword::Dim,
        "#DIMS" => DimKeyword::DimS,
        "#DIMF" => DimKeyword::DimF,
        _ => return None,
    };
    Some((kind, text[sp..].trim_start()))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DimKeyword {
    Dim,
    DimS,
    DimF,
}

#[derive(Debug, Default)]
struct ParsedDecl {
    is_str: bool,
    is_chara: bool,
    len: u32,
    dims: Vec<u32>,
    int_init: Vec<i64>,
    str_init: Vec<String>,
    is_const: bool,
    unsupported: Option<String>,
}

#[derive(Clone, Copy)]
struct RawChar {
    byte: usize,
    ch: char,
}

fn raw_chars(text: &str) -> Vec<RawChar> {
    text.char_indices()
        .map(|(byte, ch)| RawChar { byte, ch })
        .collect()
}

fn skip_normal_string(chars: &[RawChar], start: usize) -> usize {
    let quote = chars[start].ch;
    let mut i = start + 1;
    while i < chars.len() {
        let c = chars[i].ch;
        if c == '\\' {
            i += 2;
            continue;
        }
        if c == quote {
            if chars.get(i + 1).map(|c| c.ch) == Some(quote) {
                i += 2;
                continue;
            }
            return i + 1;
        }
        i += 1;
    }
    chars.len()
}

fn skip_interp_string(chars: &[RawChar], start: usize) -> usize {
    skip_raw_formatted(chars, start, 0)
}

fn skip_raw_formatted(chars: &[RawChar], at: usize, depth: u32) -> usize {
    if depth >= 128 {
        return chars.len();
    }
    let mut i = at + 2;
    while i < chars.len() {
        let c = chars[i].ch;
        if c == '\\' {
            i += 2;
            continue;
        }
        if c == '"' {
            return i + 1;
        }
        if c == '{' || c == '%' {
            if let Some(end) = find_raw_embedded(chars, i + 1, c, depth + 1) {
                i = end + 1;
                continue;
            }
        }
        i += 1;
    }
    chars.len()
}

/// Structural twin of the formatted-string delimiter walk used only to keep
/// commas inside `{...}`/`%...%` opaque. Value evaluation stays in vm-vars.
fn find_raw_embedded(chars: &[RawChar], start: usize, open: char, depth: u32) -> Option<usize> {
    if depth >= 128 {
        return None;
    }
    let mut i = start;
    let mut brace_depth = 0usize;
    while i < chars.len() {
        let c = chars[i].ch;
        if c == '@' && chars.get(i + 1).map(|x| x.ch) == Some('"') {
            let next = skip_raw_formatted(chars, i, depth + 1);
            if next >= chars.len() {
                return None;
            }
            i = next;
            continue;
        }
        if c == '"' || c == '\'' {
            let next = skip_normal_string(chars, i);
            if next >= chars.len() {
                return None;
            }
            i = next;
            continue;
        }
        if open == '%' {
            if c == '%' {
                return Some(i);
            }
        } else if c == '{' {
            brace_depth += 1;
        } else if c == '}' {
            if brace_depth == 0 {
                return Some(i);
            }
            brace_depth -= 1;
        }
        i += 1;
    }
    None
}

fn skip_strings(chars: &[RawChar], i: &mut usize) -> bool {
    let c = chars[*i].ch;
    if c == '"' || c == '\'' {
        *i = skip_normal_string(chars, *i);
        return true;
    }
    if c == '@' && chars.get(*i + 1).map(|c| c.ch) == Some('"') {
        *i = skip_interp_string(chars, *i);
        return true;
    }
    false
}

/// Locate the declaration's single initializer-assignment `=`. Operators
/// `== != <= >=`, quoted strings and interpolated strings are skipped.
fn initializer_eq_byte(body: &str) -> Option<usize> {
    let chars = raw_chars(body);
    let mut i = 0usize;
    let mut depth = 0i32;
    while i < chars.len() {
        if skip_strings(&chars, &mut i) {
            continue;
        }
        let c = chars[i].ch;
        match c {
            '(' => depth += 1,
            ')' => depth = (depth - 1).max(0),
            '=' if depth == 0
                && chars.get(i + 1).map(|c| c.ch) != Some('=')
                && !matches!(
                    i.checked_sub(1).map(|p| chars[p].ch),
                    Some('=' | '!' | '<' | '>')
                ) =>
            {
                return Some(chars[i].byte);
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// Split an initializer's raw source at top-level commas. Parentheses and all
/// string forms (normal/single-quoted/`@"..."`) are opaque to the splitter;
/// evaluating each slice is exclusively `rusera-vm-vars`' responsibility.
fn split_initializer_parts(rest: &str) -> Vec<&str> {
    let chars = raw_chars(rest);
    let mut parts = Vec::new();
    let mut start = 0usize;
    let mut i = 0usize;
    let mut depth = 0i32;
    while i < chars.len() {
        if skip_strings(&chars, &mut i) {
            continue;
        }
        let c = chars[i].ch;
        match c {
            '(' => depth += 1,
            ')' => depth = (depth - 1).max(0),
            ',' if depth == 0 => {
                parts.push(rest[start..chars[i].byte].trim());
                start = chars[i].byte + c.len_utf8();
            }
            _ => {}
        }
        i += 1;
    }
    parts.push(rest[start..].trim());
    parts
}

/// Parse failure still has to reserve the declared name. Take the last
/// identifier before the first top-level comma or initializer `=`.
fn fallback_name(body: &str) -> Option<String> {
    let stop = initializer_eq_byte(body).unwrap_or(body.len());
    let prefix = &body[..stop];
    let chars = raw_chars(prefix);
    let mut depth = 0i32;
    let mut i = 0usize;
    let mut last: Option<String> = None;
    let mut ident = String::new();
    fn flush(ident: &mut String, last: &mut Option<String>) {
        if !ident.is_empty() {
            *last = Some(std::mem::take(ident));
        }
    }
    while i < chars.len() {
        let c = chars[i].ch;
        if c == '"' || c == '\'' || (c == '@' && chars.get(i + 1).map(|x| x.ch) == Some('"')) {
            flush(&mut ident, &mut last);
            let mut j = i;
            skip_strings(&chars, &mut j);
            i = j;
            continue;
        }
        match c {
            '(' => {
                flush(&mut ident, &mut last);
                depth += 1;
            }
            ')' => {
                flush(&mut ident, &mut last);
                depth = (depth - 1).max(0);
            }
            ',' if depth == 0 => break,
            _ if c.is_alphanumeric() || c == '_' => ident.push(c),
            _ => flush(&mut ident, &mut last),
        }
        i += 1;
    }
    flush(&mut ident, &mut last);
    last
}
fn parse_declaration(
    kind: DimKeyword,
    body: &str,
    cfg: &VmDimParseConfig,
) -> Result<(String, ParsedDecl), String> {
    // 声明头 / 标志 / 维度表达式统一交 vars 纯核折叠（单一语义拥有者：VARSIZE/GETNUM/COLOR/
    // UNICODE/GETLINESTR/POWER/STRLENSU folder、宏与 int/str 常量），不再在 runtime 留第二份
    // bare 维度解析器。
    let kind_word = match kind {
        DimKeyword::Dim => "#DIM",
        DimKeyword::DimS => "#DIMS",
        DimKeyword::DimF => "#DIMF",
    };
    let spec = parse_dim_declaration_with_config(kind_word, body, false, Some(cfg))
        .map_err(|e| e.to_string())?;
    let name = spec.name;
    let mut decl = ParsedDecl {
        is_str: spec.is_str || matches!(kind, DimKeyword::DimS),
        is_chara: spec.is_chara_data,
        is_const: spec.is_const,
        len: 1,
        dims: Vec::new(),
        ..ParsedDecl::default()
    };

    // 运行期策略：REF / #DIMF 全局声明不注册（对齐旧 runtime 口径与回归测试）。
    if spec.is_ref {
        decl.unsupported = Some(
            "global REF declaration rejected at load (ErhLoader.cs:262-265 NotImplCodeEE, warn 2, not registered)"
                .to_string(),
        );
        return Ok((name, decl));
    }
    if matches!(kind, DimKeyword::DimF) {
        decl.unsupported = Some(
            "#DIMF global declaration rejected at load (ErhLoader.cs:257-260, warn 2, not registered)"
                .to_string(),
        );
        return Ok((name, decl));
    }

    // 维度：vars 已折叠为 i64 字面量；运行期校验正数 / u32 宽度 / 乘积（槽位为 u32）。
    let mut prod: u64 = 1;
    for d in &spec.dims {
        if *d <= 0 {
            return Err(format!("non-positive dimension {d} for `{name}`"));
        }
        let Ok(du) = u32::try_from(*d) else {
            return Err(format!("dimension {d} out of u32 range for `{name}`"));
        };
        match prod.checked_mul(du as u64) {
            Some(p) if p <= u32::MAX as u64 => prod = p,
            _ => return Err(format!("dimension product overflow for `{name}`")),
        }
        decl.dims.push(du);
    }
    decl.len = prod as u32;
    if decl.is_chara && decl.dims.len() > 2 {
        return Err(format!(
            "CHARADATA variable `{name}` supports at most 2 dimensions"
        ));
    }
    if decl.dims.len() > 3 {
        return Err(format!("variable `{name}` supports at most 3 dimensions"));
    }

    // Declarations are split only structurally here. Every initializer slice is
    // evaluated by the single authoritative `rusera-vm-vars` engine (integers,
    // bit/shift/logical operators, literal scaling, string concat/repeat and
    // `@"..."` interpolation); runtime keeps no second evaluator/fallback.
    let init_eq = initializer_eq_byte(body);
    let has_init = init_eq.is_some();
    let init_rest = init_eq.map(|eq| &body[eq + 1..]).unwrap_or("");

    // ---- 初值段 ----
    if decl.is_const && decl.dims.len() >= 2 {
        decl.unsupported = Some(format!(
            "CONST variable `{name}` cannot be multi-dimensional"
        ));
    } else if decl.is_const && !has_init {
        decl.unsupported = Some(format!("CONST variable `{name}` requires an initializer"));
    } else if has_init && decl.unsupported.is_none() {
        if decl.is_chara {
            decl.unsupported = Some(format!(
                "CHARADATA variable `{name}` cannot have an initializer"
            ));
        } else if decl.dims.len() >= 2 {
            decl.unsupported = Some(format!(
                "multi-dimensional variable `{name}` cannot have an initializer"
            ));
        } else if init_rest.trim().is_empty() {
            decl.unsupported = Some(format!("initializer of `{name}` cannot be empty"));
        } else {
            let parts = split_initializer_parts(init_rest);
            for (part_idx, part) in parts.iter().enumerate() {
                // 仅末尾逗号（Kotlin `UserVariables.kt:711-723`）允许；中间空元素是缺失初值，
                // 不得 continue 成「后面的值前移一格」。
                if part.is_empty() {
                    if part_idx + 1 == parts.len() {
                        break;
                    }
                    decl.unsupported = Some(format!(
                        "initializer of `{name}` has an empty element before index {part_idx}"
                    ));
                    break;
                }
                let evaluated = if decl.is_str {
                    try_eval_dim_string(part, cfg).map(|s| {
                        decl.str_init.push(s);
                    })
                } else {
                    try_eval_dim_expr(part, cfg).map(|v| decl.int_init.push(v))
                };
                if let Err(e) = evaluated {
                    let kind = if decl.is_str { "string " } else { "" };
                    decl.unsupported = Some(format!("{kind}initializer of `{name}`: {e}"));
                    break;
                }
            }
        }
    }
    // `str-const` 段是 erbcc 折叠后的最终常量值（含 native-plugin constOverrides，
    // 如 `模型API = native:ai-chat`）；字符串 CONST 声明的初值必须取它，不能回读磁盘
    // 原文里的未覆盖字面量，否则运行期读取 `模型API == "native:ai-chat"` 判假。
    if decl.unsupported.is_none() && decl.is_const && decl.is_str {
        if let Some(v) = cfg.str_constants.get(&name.to_ascii_uppercase()) {
            decl.str_init = vec![v.clone()];
        }
    }
    if decl.unsupported.is_none() {
        let init_len = if decl.is_str {
            decl.str_init.len()
        } else {
            decl.int_init.len()
        };
        if has_init && init_len == 0 {
            decl.unsupported = Some(format!("initializer of `{name}` cannot be empty"));
        }
        if decl.dims.is_empty() {
            if init_len > 1 {
                decl.dims = vec![init_len as u32];
                decl.len = init_len as u32;
            }
        } else if init_len > decl.len as usize {
            decl.unsupported = Some(format!(
                "initializer has {init_len} values but `{name}` has {} elements",
                decl.len
            ));
        }
        if decl.unsupported.is_none()
            && decl.is_const
            && init_len != 0
            && init_len as u64 != decl.len as u64
        {
            decl.unsupported = Some(format!(
                "CONST variable `{name}` needs exactly {} initializers, got {init_len}",
                decl.len
            ));
        }
    }
    Ok((name, decl))
}

/// 构建全局 `#DIM` 计划（按 `meta.global_dims` 声明顺序分配槽位，与 Kotlin `install`
/// 顺序注册一致，`SystemVariableBootstrap.kt:312-398`）。
///
/// 常量表来自 `meta.dim_parse_config.int_constants`（erbcc 对 `#DIM CONST X = n` 的编译期折叠；
/// 运行期用同一表折尺寸/初值，不让折叠口径分叉）。
pub fn build_global_plan(
    meta: &BootMeta,
    var_sizes: &HashMap<String, Vec<i64>>,
    keyword_tables: &KeywordFoldTables,
) -> GlobalPlan {
    build_global_plan_shared(
        meta,
        Arc::new(var_sizes.clone()),
        Arc::new(keyword_tables.clone()),
    )
}

/// 同一装载计划的共享表入口：CSV/ERD 表已在 `Arc` 中时只克隆引用计数，不再整表深拷。
pub(crate) fn build_global_plan_shared(
    meta: &BootMeta,
    var_sizes: Arc<HashMap<String, Vec<i64>>>,
    keyword_tables: Arc<KeywordFoldTables>,
) -> GlobalPlan {
    let mut plan = GlobalPlan::default();
    if meta.global_dims.is_empty() {
        return plan;
    }
    // 维度折叠配置：PC 基准 folder + 本映像 meta 常量/宏；var_sizes/keyword_tables 由
    // runtime boot 从同一批 CSV/ERD 装载投影（见 GameDataBundle）。
    let cfg = build_dim_parse_config_shared(meta, var_sizes, keyword_tables);
    for gd in &meta.global_dims {
        let cleaned = strip_comment(&gd.raw);
        let Some((kind, body)) = split_declaration(&cleaned) else {
            // 非 DIM 行不进变量表（`BootMeta.global_dims` 按收集点只收 #DIM/#DIMS/#DIMF，
            // 这里保守忽略：无名字可查时不污染命名空间）。
            continue;
        };
        let (name, decl) = match parse_declaration(kind, body, &cfg) {
            Ok(v) => v,
            Err(e) => {
                // 解析失败的声明仍要占名字：否则引用点只剩泛化的"未定义变量"，查不到原因。
                // 保留名字 + unsupported 原因（与 Kotlin `install` 失败记 failures 不注册同口径，
                // 这里更显式：引用时报声明原文解析失败，不静默当 0）。
                let Some(name) = fallback_name(body) else {
                    continue;
                };
                if plan.has_decl(&name) {
                    continue;
                }
                plan.insert_unsupported(
                    name,
                    format!(
                        "global declaration `{}` parse failed: {e} ({}.{})",
                        gd.raw.trim(),
                        gd.file,
                        gd.line
                    ),
                    matches!(kind, DimKeyword::DimS),
                    false,
                    false,
                );
                continue;
            }
        };
        if plan.has_decl(&name) {
            // 重复声明：保留第一条（Kotlin `declareUserVar` 抛重复异常 → install 记失败，不覆盖）。
            continue;
        }
        let is_str = decl.is_str;
        let is_chara = decl.is_chara;
        let is_const = decl.is_const;
        if let Some(reason) = decl.unsupported {
            plan.insert_unsupported(name, reason, is_str, is_chara, is_const);
            continue;
        }
        let base = if is_str {
            plan.str_slots
        } else {
            plan.int_slots
        };
        let alloc_len = if is_chara {
            match decl.len.checked_mul(CHARA_CAPACITY) {
                Some(v) => v,
                None => {
                    plan.insert_unsupported(
                        name.clone(),
                        format!("global slot count overflow at `{name}`"),
                        is_str,
                        is_chara,
                        is_const,
                    );
                    continue;
                }
            }
        } else {
            decl.len
        };
        let Some(next) = base.checked_add(alloc_len) else {
            plan.insert_unsupported(
                name.clone(),
                format!("global slot count overflow at `{name}`"),
                is_str,
                is_chara,
                is_const,
            );
            continue;
        };
        if is_str {
            plan.str_slots = next;
            for (i, s) in decl.str_init.iter().enumerate() {
                plan.str_init.push((base + i as u32, s.clone()));
            }
        } else {
            plan.int_slots = next;
            for (i, v) in decl.int_init.iter().enumerate() {
                plan.int_init.push((base + i as u32, *v));
            }
        }
        plan.by_upper
            .entry(name.to_ascii_uppercase())
            .or_insert(name.clone());
        plan.by_name.insert(
            name,
            GlobalBinding {
                is_str,
                is_chara,
                base,
                len: alloc_len,
                dims: decl.dims,
                is_const,
                unsupported: None,
            },
        );
    }
    plan
}

/// 构造 vars 核维度折叠配置：PC 基准纯函数 folder（VARSIZE/GETNUM/COLOR/UNICODE/GETLINESTR/
/// POWER/STRLENSU，199 列宽）+ 本映像 meta 的宏/int/str 常量与存档开关。
/// `var_sizes`/`keyword_tables` 为运行期 CSV/ERD 投影；次级仅 meta 路径（ERD 声明投影、
/// lazy 空 seed）传空表，其维度表达式不依赖运行期 CSV。
fn build_dim_parse_config_shared(
    meta: &BootMeta,
    var_sizes: Arc<HashMap<String, Vec<i64>>>,
    keyword_tables: Arc<KeywordFoldTables>,
) -> VmDimParseConfig {
    let mut cfg = pc_dim_parse_config_shared(var_sizes, keyword_tables, None);
    for (name, v) in &meta.dim_parse_config.int_constants {
        cfg.int_constants.insert(name.to_ascii_uppercase(), *v);
    }
    for (name, v) in &meta.dim_parse_config.str_constants {
        cfg.str_constants
            .insert(name.to_ascii_uppercase(), v.clone());
    }
    for (name, body) in &meta.dim_parse_config.macros {
        cfg.macros.insert(name.to_ascii_uppercase(), body.clone());
    }
    cfg.system_save_in_binary = meta.dim_parse_config.system_save_in_binary;
    cfg
}

/// ERD 装载专用轻量声明投影（不建 [`GlobalPlan`]、不做槽位/初值/const 簿记）。
///
/// 仅复用 vars 核解析每条 `#DIM` 头（名 / CHARADATA / 折叠后维数），产出 [`KeywordVarMeta`]
/// 供 `crate::keyword_tables::build_erd_tables` 取 name/rank/dims/is_chara。口径对齐旧
/// `FlatImage::keyword_var_decls` 的「仅 Found 全局」：
/// - 空 seed 下 VARSIZE/GETNUM 等依赖运行期表的维无法折叠、或维非正/越界 → 跳过；
/// - REF / `#DIMF` 全局声明不注册（与 [`build_global_plan`] 同口径，ErhLoader.cs:257-265）；
/// - `is_chara_data` 取权威 `DimSpec.is_chara_data`（ERD 过滤 `!is_chara_data` 据此排除）；
/// - 仅全局绑定：ERD 是全局用户关键字字典，私有局部 `#DIM` 没有全局 ERD 源；
/// - 按大写名去重保留首条（与旧 FlatImage 去重、ERD 稳定排序一致）。
pub(crate) fn project_erd_keyword_decls(
    meta: &BootMeta,
    var_sizes: &HashMap<String, Vec<i64>>,
    keyword_tables: &KeywordFoldTables,
) -> Vec<KeywordVarMeta> {
    project_erd_keyword_decls_shared(
        meta,
        Arc::new(var_sizes.clone()),
        Arc::new(keyword_tables.clone()),
    )
}

/// 同 [`project_erd_keyword_decls`]，共享装载表引用计数（不深拷 CSV/ERD 大表）。
pub(crate) fn project_erd_keyword_decls_shared(
    meta: &BootMeta,
    var_sizes: Arc<HashMap<String, Vec<i64>>>,
    keyword_tables: Arc<KeywordFoldTables>,
) -> Vec<KeywordVarMeta> {
    let cfg = build_dim_parse_config_shared(meta, var_sizes, keyword_tables);
    let mut out = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for gd in &meta.global_dims {
        let cleaned = strip_comment(&gd.raw);
        let Some((kind, body)) = split_declaration(&cleaned) else {
            continue;
        };
        if kind == DimKeyword::DimF {
            continue;
        }
        let kind_word = match kind {
            DimKeyword::Dim => "#DIM",
            DimKeyword::DimS => "#DIMS",
            DimKeyword::DimF => "#DIMF",
        };
        let Ok(spec) = parse_dim_declaration_with_config(kind_word, body, false, Some(&cfg)) else {
            continue;
        };
        if spec.is_ref {
            continue;
        }
        // 仅保留可折叠为正整数的维度；标量（rank=0）不进 ERD（build_erd_tables 也要 rank>=1）。
        let mut dims = [0u32; 3];
        let mut rank = 0u8;
        let mut valid = true;
        for (i, d) in spec.dims.iter().take(3).enumerate() {
            if *d <= 0 {
                valid = false;
                break;
            }
            let Ok(du) = u32::try_from(*d) else {
                valid = false;
                break;
            };
            dims[i] = du;
            rank = (i + 1) as u8;
        }
        if !valid || rank == 0 {
            continue;
        }
        let name = spec.name.to_ascii_uppercase();
        if !seen.insert(name.clone()) {
            continue;
        }
        out.push(KeywordVarMeta {
            name,
            rank,
            dims,
            is_chara_data: spec.is_chara_data,
            is_user: true,
        });
    }
    out
}

/// 全局 CONST 槽写保护区间（绝对槽位），供适配层落到可执行镜像。
impl GlobalPlan {
    pub fn global_const_intervals(&self, int_base: u32, str_base: u32) -> Vec<(u32, u32, bool)> {
        let mut out = Vec::new();
        for b in self.by_name.values() {
            if !b.is_const || b.unsupported.is_some() {
                continue;
            }
            let base = if b.is_str {
                str_base.saturating_add(b.base)
            } else {
                int_base.saturating_add(b.base)
            };
            out.push((base, b.len, b.is_str));
        }
        out.sort_unstable_by_key(|&(base, _, is_str)| (is_str, base));
        let mut merged: Vec<(u32, u32, bool)> = Vec::with_capacity(out.len());
        for (base, len, is_str) in out {
            if let Some(last) = merged.last_mut() {
                if last.2 == is_str && last.0.saturating_add(last.1) == base {
                    last.1 = last.1.saturating_add(len);
                    continue;
                }
            }
            merged.push((base, len, is_str));
        }
        merged
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusera_vm_ir::meta::GlobalDim;
    use rusera_vm_ir::DimParseConfig;

    fn meta_with(decls: &[&str], consts: &[(&str, i64)]) -> BootMeta {
        BootMeta {
            global_dims: decls
                .iter()
                .enumerate()
                .map(|(i, raw)| GlobalDim {
                    file: "TEST.ERH".into(),
                    line: i as i32 + 1,
                    raw: (*raw).into(),
                })
                .collect(),
            dim_parse_config: DimParseConfig {
                int_constants: consts.iter().map(|(k, v)| ((*k).to_string(), *v)).collect(),
                ..DimParseConfig::default()
            },
            ..BootMeta::default()
        }
    }

    #[test]
    fn scalar_plain_and_const_int_and_str_are_registered() {
        let meta = meta_with(
            &[
                "#DIM LAST_BGI_GID",
                "#DIM CONST NOW_VERSION = 20261116",
                "#DIMS CONST eraTW_Version = \"4.981\"",
                "#DIM  CONST  hexv = 0x10",
                "#DIM CONST bit = 1p4 ; コメント",
            ],
            &[],
        );
        let plan = build_global_plan(&meta, &HashMap::new(), &HashMap::new());
        let gid = plan
            .lookup("LAST_BGI_GID")
            .expect("scalar plain registered");
        assert_eq!(
            (gid.is_str, gid.base, gid.len, &gid.dims),
            (false, 0, 1, &Vec::<u32>::new())
        );
        assert!(gid.unsupported.is_none());
        let ver = plan.lookup("now_version").expect("case-insensitive lookup");
        assert_eq!((ver.base, ver.len), (1, 1));
        let s = plan.lookup("RUSERA_VERSION").expect("DIMS const registered");
        assert_eq!((s.is_str, s.base, s.len), (true, 0, 1));
        let hexv = plan.lookup("hexv").expect("hex literal");
        let bit = plan.lookup("bit").expect("power literal");
        assert_eq!((hexv.base, bit.base), (2, 3));
        assert_eq!(
            plan.int_init,
            vec![(1, 20261116), (2, 16), (3, 16)],
            "CONST initializers land at declared slots"
        );
        assert_eq!(plan.str_init, vec![(0, "4.981".to_string())]);
        assert_eq!((plan.int_slots, plan.str_slots), (4, 1));
    }

    #[test]
    fn authoritative_dim_folder_folds_initializer_expressions() {
        let meta = meta_with(
            &[
                "#DIM CONST POWER_VALUE = POWER(2, 5)",
                "#DIM CONST SIZE_VALUE = VARSIZE(\"PALAM\") + 1",
            ],
            &[],
        );
        let mut var_sizes = HashMap::new();
        var_sizes.insert("PALAM".to_string(), vec![1200]);
        let plan = build_global_plan(&meta, &var_sizes, &HashMap::new());
        let mut values = HashMap::new();
        for (name, binding) in plan.entries() {
            if binding.unsupported.is_none() {
                if let Some((_, value)) =
                    plan.int_init.iter().find(|(slot, _)| *slot == binding.base)
                {
                    values.insert(name.to_string(), *value);
                }
            }
        }
        assert_eq!(values.get("POWER_VALUE"), Some(&32));
        assert_eq!(values.get("SIZE_VALUE"), Some(&1201));
    }

    #[test]
    fn extended_initializers_match_direct_authoritative_api() {
        let mut meta = meta_with(
            &[
                "#DIM CONST BITS = (0xF0 & 0x3C) | (1 << 4)",
                "#DIM CONST SHIFT = -16 >> 2",
                "#DIM CONST HEX_POW = 0x10p10 + 1e2",
                "#DIM CONST LOGIC = !0 + (2 >= 1) << 2",
                "#DIM CONST MACRO_USE = MASK >> 1",
                "#DIM EXT_DIM, (0xF0 & 0x3C) >> 2",
                "#DIM MASKED_DIM, MASK >> 1",
                r#"#DIMS CONST INTERP = @"v{BASE+1}:{0x10p2}:{BITS >> 4}:{HEAD}""#,
                r#"#DIMS CONST NESTED = @"{POWER(2,3)}-{@"{POWER(2,4)}"}""#,
                r#"#DIMS CONST REPEAT = "ab" * 2 + HEAD"#,
                "#DIMS CONST PLUS_COERCE = HEAD + 1e2 + 1",
            ],
            // erbcc projects scalar CONST declarations into int_constants;
            // BITS is both a declaration below and a fold-time constant used
            // by the later INTERP initializer.
            &[("BASE", 5), ("BITS", 0x30)],
        );
        meta.dim_parse_config
            .macros
            .push(("MASK".into(), "BASE | 0x30".into()));
        meta.dim_parse_config
            .str_constants
            .push(("HEAD".into(), "H".into()));

        let cfg = build_dim_parse_config_shared(
            &meta,
            Arc::new(HashMap::new()),
            Arc::new(KeywordFoldTables::default()),
        );
        let plan = build_global_plan(&meta, &HashMap::new(), &HashMap::new());

        let int_cases = [
            ("BITS", "(0xF0 & 0x3C) | (1 << 4)", 0x30),
            ("SHIFT", "-16 >> 2", -4),
            ("HEX_POW", "0x10p10 + 1e2", 1_048_676),
            ("LOGIC", "!0 + (2 >= 1) << 2", 8),
            ("MACRO_USE", "MASK >> 1", 0x1a),
        ];
        for (name, expr, expected) in int_cases {
            let binding = plan.lookup(name).expect("int declaration registered");
            assert!(
                binding.unsupported.is_none(),
                "{name}: {:?}",
                binding.unsupported
            );
            let actual = plan
                .int_init
                .iter()
                .find_map(|(slot, value)| (*slot == binding.base).then_some(*value))
                .unwrap_or_else(|| panic!("{name}: initializer slot missing"));
            let direct = try_eval_dim_expr(expr, &cfg)
                .unwrap_or_else(|e| panic!("{name} direct authority failed: {e}"));
            assert_eq!(direct, expected, "{name}: hand expectation");
            assert_eq!(
                actual, direct,
                "{name}: runtime initializer must equal direct authority"
            );
        }
        for (name, expr, expected) in [
            ("EXT_DIM", "(0xF0 & 0x3C) >> 2", 12u32),
            ("MASKED_DIM", "MASK >> 1", 26u32),
        ] {
            let binding = plan.lookup(name).expect("extended dimension registered");
            assert!(
                binding.unsupported.is_none(),
                "{name}: {:?}",
                binding.unsupported
            );
            assert_eq!(binding.dims, vec![expected], "{name}");
            assert_eq!(
                try_eval_dim_expr(expr, &cfg).unwrap(),
                i64::from(expected),
                "{name}: dimension and direct authority"
            );
        }

        let str_cases = [
            (
                "INTERP",
                r#"@"v{BASE+1}:{0x10p2}:{BITS >> 4}:{HEAD}""#,
                "v6:64:3:H",
            ),
            ("NESTED", r#"@"{POWER(2,3)}-{@"{POWER(2,4)}"}""#, "8-16"),
            ("REPEAT", r#""ab" * 2 + HEAD"#, "ababH"),
            ("PLUS_COERCE", "HEAD + 1e2 + 1", "H1001"),
        ];
        for (name, expr, expected) in str_cases {
            let binding = plan.lookup(name).expect("str declaration registered");
            assert!(
                binding.unsupported.is_none(),
                "{name}: {:?}",
                binding.unsupported
            );
            let actual = plan
                .str_init
                .iter()
                .find_map(|(slot, value)| (*slot == binding.base).then_some(value.as_str()))
                .unwrap_or_else(|| panic!("{name}: initializer slot missing"));
            let direct = try_eval_dim_string(expr, &cfg)
                .unwrap_or_else(|e| panic!("{name} direct authority failed: {e}"));
            assert_eq!(direct, expected, "{name}: hand expectation");
            assert_eq!(
                actual, direct,
                "{name}: runtime initializer must equal direct authority"
            );
        }
    }

    #[test]
    fn array_dims_with_constant_expression_and_init_list() {
        let meta = meta_with(
            &[
                "#DIM MAX_PANTS = 8",
                "#DIM PANTS, MAX_PANTS + 2",
                "#DIMS NAMES, 2",
                "#DIMS THREE = \"a\", \"b\", \"c\"",
                "#DIM LIST = 10, 20, 30",
                "#DIM MATRIX, 2, 3",
            ],
            &[("MAX_PANTS", 8)],
        );
        let plan = build_global_plan(&meta, &HashMap::new(), &HashMap::new());
        let pants = plan.lookup("PANTS").expect("array");
        assert_eq!(
            (pants.base, pants.len, pants.dims.clone()),
            (1, 10, vec![10])
        );
        let names = plan.lookup("NAMES").expect("str array");
        assert_eq!(
            (names.is_str, names.base, names.len, names.dims.clone()),
            (true, 0, 2, vec![2])
        );
        let three = plan.lookup("THREE").expect("str init list");
        assert_eq!((three.base, three.len), (2, 3));
        let list = plan.lookup("LIST").expect("int init list");
        assert_eq!((list.base, list.len), (11, 3));
        assert_eq!(plan.int_init, vec![(0, 8), (11, 10), (12, 20), (13, 30)]);
        assert_eq!(
            plan.str_init,
            vec![(2, "a".into()), (3, "b".into()), (4, "c".into())]
        );
        let matrix = plan.lookup("MATRIX").expect("2d");
        assert_eq!(
            (matrix.base, matrix.len, matrix.dims.clone()),
            (14, 6, vec![2, 3])
        );
        assert_eq!((plan.int_slots, plan.str_slots), (20, 5));
    }

    #[test]
    fn runtime_seed_tables_drive_varsize_and_getnum_dim_folding() {
        // 生产 boot 从 CSV/ERD 同批装载投影出的 seed，经 pc_dim_parse_config 进入 #DIM 折叠。
        let meta = meta_with(
            &[
                "#DIM PALAM, VARSIZE(\"PALAM\")",
                "#DIM TALENT, GETNUM(TALENT, \"人类\")",
            ],
            &[],
        );
        let mut var_sizes = HashMap::new();
        var_sizes.insert("PALAM".to_string(), vec![1200]);
        let mut keyword_tables = HashMap::new();
        let mut talent = HashMap::new();
        talent.insert("人类".to_string(), 3_i64);
        keyword_tables.insert("TALENT".to_string(), talent);

        let plan = build_global_plan(&meta, &var_sizes, &keyword_tables);
        let palam = plan.lookup("PALAM").expect("varsize dim registered");
        assert_eq!(palam.dims, vec![1200]);
        assert!(palam.unsupported.is_none());
        let talent = plan.lookup("TALENT").expect("getnum dim registered");
        assert_eq!(talent.dims, vec![3]);
        assert!(talent.unsupported.is_none());
    }

    #[test]
    fn erd_projection_receives_runtime_var_sizes_and_keyword_fold() {
        let meta = meta_with(
            &[
                "#DIM SIZE_FROM_CSV, VARSIZE(\"PALAM\")",
                "#DIM SIZE_FROM_ERD, GETNUM(TALENT, \"人类\")",
            ],
            &[],
        );
        let no_sizes = project_erd_keyword_decls(&meta, &HashMap::new(), &HashMap::new());
        assert!(no_sizes.iter().all(|d| d.name != "SIZE_FROM_CSV"));

        let mut var_sizes = HashMap::new();
        var_sizes.insert("PALAM".to_string(), vec![1200]);
        let mut keyword_tables = HashMap::new();
        let mut talent = HashMap::new();
        talent.insert("人类".to_string(), 3_i64);
        keyword_tables.insert("TALENT".to_string(), talent);
        let declared = project_erd_keyword_decls(&meta, &var_sizes, &keyword_tables);
        let csv_decl = declared
            .iter()
            .find(|d| d.name == "SIZE_FROM_CSV")
            .expect("VARSIZE declaration must not be dropped");
        assert_eq!(csv_decl.dims[0], 1200);
        let erd_decl = declared
            .iter()
            .find(|d| d.name == "SIZE_FROM_ERD")
            .expect("GETNUM declaration must not be dropped");
        assert_eq!(erd_decl.dims[0], 3);
    }

    #[test]
    fn unsupported_forms_keep_name_with_explicit_reason() {
        let meta = meta_with(
            &[
                "#DIM CHARADATA SAVEDATA PANTS_TEMP, MAXPANTS",
                "#DIM REF X",
                "#DIMF F, 4",
                "#DIMS INTERP = @\"v{NOW_VERSION}\"",
                "#DIM BADDIM, UNKNOWN_CONST",
                "#DIM CONST DUP = 1",
                "#DIM CONST DUP = 2",
            ],
            &[("MAXPANTS", 6)],
        );
        let plan = build_global_plan(&meta, &HashMap::new(), &HashMap::new());
        let pants = plan.lookup("PANTS_TEMP").expect("PANTS_TEMP registered");
        assert!(pants.is_chara, "CHARADATA flag preserved");
        assert_eq!(
            (pants.base, pants.len, pants.dims.clone()),
            (0, 6 * CHARA_CAPACITY, vec![6])
        );
        assert!(pants.unsupported.is_none());
        for name in ["X", "F", "INTERP", "BADDIM"] {
            let b = plan
                .lookup(name)
                .unwrap_or_else(|| panic!("{name} registered"));
            assert!(
                b.unsupported.is_some(),
                "{name} must be explicit unsupported"
            );
        }
        assert!(plan
            .lookup("X")
            .unwrap()
            .unsupported
            .as_ref()
            .unwrap()
            .contains("REF"));
        assert!(plan
            .lookup("F")
            .unwrap()
            .unsupported
            .as_ref()
            .unwrap()
            .contains("#DIMF"));
        assert!(plan
            .lookup("BADDIM")
            .unwrap()
            .unsupported
            .as_ref()
            .unwrap()
            .contains("UNKNOWN_CONST"));
        // 重复声明只保留第一条（值 1 入初值，不再追加 2）；DUP 排在 CHARADATA 槽之后。
        let dup = plan.lookup("DUP").expect("DUP registered");
        assert_eq!(plan.int_init, vec![(dup.base, 1)]);
        assert_eq!(plan.int_slots, 6 * CHARA_CAPACITY + 1);
    }

    #[test]
    fn comment_strip_respects_quotes_and_escapes() {
        assert_eq!(strip_comment("#DIM X = 1 ; tail"), "#DIM X = 1 ");
        assert_eq!(
            strip_comment("#DIMS S = \"a;b\" ; tail"),
            "#DIMS S = \"a;b\" "
        );
        // `\"` 引号内转义不解引号：`;` 仍在串内；闭合引号后的 `;` 才起注释。
        assert_eq!(
            strip_comment("#DIMS S = \"a\\\";b\";t\""),
            "#DIMS S = \"a\\\";b\""
        );
        assert_eq!(strip_comment("#DIMS S = 'a;b' ; x"), "#DIMS S = 'a;b' ");
    }

    #[test]
    fn numeric_literals_follow_lexer_forms() {
        let cfg = VmDimParseConfig::new();
        assert_eq!(try_eval_dim_expr("123", &cfg).unwrap(), 123);
        assert_eq!(try_eval_dim_expr("0x1F", &cfg).unwrap(), 31);
        assert_eq!(try_eval_dim_expr("1p0", &cfg).unwrap(), 1);
        assert_eq!(try_eval_dim_expr("1p4", &cfg).unwrap(), 16);
        assert_eq!(try_eval_dim_expr("0x10p10", &cfg).unwrap(), 16 * 65536);
        assert_eq!(try_eval_dim_expr("1e3", &cfg).unwrap(), 1000);
        assert_eq!(
            try_eval_dim_expr("0b102", &cfg).unwrap_err().message(),
            "invalid digit `2` in integer literal"
        );
    }

    #[test]
    fn explicit_zero_dimension_rejected_but_bare_scalar_is_rank_zero() {
        // 显式 `#DIM Z, 0`：尺寸求值为 0，`parse_declaration` 记 `non-positive dimension 0`，
        // 不写入 dims（名字保留以便降级期给出精确原因）；裸标量 `#DIM SCALAR`（无逗号 dim 段）
        // 是 rank=0 标量：由 `parse_declaration` 预置 len=1、dims 空并正常注册。
        let meta = meta_with(&["#DIM Z, 0", "#DIM SCALAR"], &[]);
        let plan = build_global_plan(&meta, &HashMap::new(), &HashMap::new());
        let z = plan
            .lookup("Z")
            .expect("zero-dim name retained with reason");
        assert!(
            z.unsupported
                .as_ref()
                .unwrap()
                .contains("non-positive dimension 0"),
            "z.unsupported={:?}",
            z.unsupported
        );
        let s = plan.lookup("SCALAR").expect("bare scalar registered");
        assert_eq!((s.len, &s.dims), (1, &Vec::<u32>::new()));
        assert!(s.unsupported.is_none());
    }

    /// CN_COLORMATRIX_DIC / CN_DICTIONARY_RESOURCES 形态的多行 `+` 串初值。
    /// C# 装载期 `UserDefinedVariableData.cs:405` Restructure 折叠 `PlusStrStr`
    /// （`OperatorMethodManager.cs:28-45`），`:416` 取 SingleStrTerm.Str；Rust 侧在
    /// 装载期把整条常量拼接表达式求值为单一串初值，不许跳过/置空。
    #[test]
    fn string_plus_chain_init_and_str_const_ref() {
        let meta = BootMeta {
            global_dims: vec![
                GlobalDim {
                    file: "CN_GRAPHIC/Main.ERH".into(),
                    line: 1,
                    // 外层 `{ }` 块经 erbcc 合并为单行 raw：`"" + "[青:0]..." + ...`
                    raw: "#DIMS CONST CN_COLORMATRIX_DIC = \"\" + \"[青:0]\" + \"[赤:1]\"".into(),
                },
                GlobalDim {
                    file: "CN_DICTIONARY.ERH".into(),
                    line: 2,
                    raw: "#DIMS CN_DICTIONARY_RESOURCES = DICT_HEAD + \"|\" + 42".into(),
                },
                GlobalDim {
                    file: "X.ERH".into(),
                    line: 3,
                    raw: "#DIMS PAREN = (\"a\" + \"b\") + \"c\"".into(),
                },
                GlobalDim {
                    file: "BAD.ERH".into(),
                    line: 4,
                    raw: "#DIMS BAD_REF = \"x\" + UNKNOWN_STR_CONST".into(),
                },
            ],
            dim_parse_config: DimParseConfig {
                int_constants: vec![],
                str_constants: vec![("DICT_HEAD".to_string(), "[字典头]".to_string())],
                ..DimParseConfig::default()
            },
            ..BootMeta::default()
        };
        let plan = build_global_plan(&meta, &HashMap::new(), &HashMap::new());

        let cm = plan
            .lookup("CN_COLORMATRIX_DIC")
            .expect("colormatrix registered");
        assert!(
            cm.unsupported.is_none(),
            "plus chain must fold: {:?}",
            cm.unsupported
        );
        assert_eq!(cm.base, 0);
        assert!(plan.str_init.contains(&(0, "[青:0][赤:1]".to_string())));

        let dr = plan
            .lookup("CN_DICTIONARY_RESOURCES")
            .expect("dictionary registered");
        assert!(
            dr.unsupported.is_none(),
            "str const + int literal: {:?}",
            dr.unsupported
        );
        assert_eq!(dr.base, 1);
        assert!(plan.str_init.contains(&(1, "[字典头]|42".to_string())));

        let paren = plan.lookup("PAREN").expect("paren chain registered");
        assert_eq!(paren.base, 2);
        assert!(plan.str_init.contains(&(2, "abc".to_string())));

        // 未解析的串常量引用必须显式 unsupported（fail-closed），不得静默置空/占槽。
        let bad = plan.lookup("BAD_REF").expect("bad ref name retained");
        assert!(
            bad.unsupported.is_some(),
            "unresolved ident must be explicit: {:?}",
            bad.unsupported
        );
        assert!(bad
            .unsupported
            .as_ref()
            .unwrap()
            .contains("UNKNOWN_STR_CONST"));
        // 仅三条合法声明占串槽（BAD_REF 降级不占槽、不产生初值）。
        assert_eq!(plan.str_init.len(), 3);
    }

    #[test]
    fn constant_expressions_follow_emuera_precedence_and_operator_set() {
        let meta = meta_with(
            &[
                "#DIM CONST P1 = 1 & 3 + 1",
                "#DIM CONST P2 = 4 & 3 + 1",
                "#DIM CONST P3 = 2 + 1 << 2",
                "#DIM CONST P4 = 1 | 2 & 4",
                "#DIM CONST P5 = 1 < 2",
                "#DIM CONST P6 = !0",
                "#DIM CONST P7 = 1 == 1 && 0 != 1",
                "#DIM CONST P8 = 1 << 64",
                "#DIM CONST P9 = 8 >> 64",
                "#DIM CONST P10 = 0xFFFFFFFFFFFFFFFF",
                "#DIMS CONST S1 = \"-\" * 3",
                "#DIMS CONST S2 = 2 * \"ab\"",
                "#DIMS CONST S3 = @\"a%1+1%b{2+2}\"",
            ],
            &[],
        );
        let plan = build_global_plan(&meta, &HashMap::new(), &HashMap::new());
        let ints: HashMap<u32, i64> = plan.int_init.iter().copied().collect();
        for (name, expected) in [
            ("P1", 0),
            ("P2", 4),
            ("P3", 12),
            ("P4", 0),
            ("P5", 1),
            ("P6", 1),
            ("P7", 1),
            ("P8", 1),
            ("P9", 8),
            ("P10", -1),
        ] {
            let b = plan
                .lookup(name)
                .unwrap_or_else(|| panic!("{name} registered"));
            assert!(b.unsupported.is_none(), "{name}: {:?}", b.unsupported);
            assert_eq!(ints.get(&b.base), Some(&expected), "{name}");
        }
        let strings: HashMap<u32, &str> = plan
            .str_init
            .iter()
            .map(|(slot, s)| (*slot, s.as_str()))
            .collect();
        for (name, expected) in [("S1", "---"), ("S2", "abab"), ("S3", "a2b4")] {
            let b = plan.lookup(name).unwrap();
            assert!(b.unsupported.is_none(), "{name}: {:?}", b.unsupported);
            assert_eq!(strings.get(&b.base), Some(&expected), "{name}");
        }
    }

    #[test]
    fn string_escapes_and_form_delimiters_match_lexical_analyzer() {
        let mut meta = meta_with(
            &[
                r#"#DIMS CONST E1 = "a\Sb""#,
                r#"#DIMS CONST E2 = "a\eb""#,
                r#"#DIMS CONST E3 = "a\rb""#,
                "#DIMS CONST E4 = \"a\\\nb\"",
                r#"#DIMS CONST F1 = @"a\%b""#,
                r#"#DIMS CONST F2 = @"a\Sb""#,
                r#"#DIMS CONST F3 = @"a\eb""#,
                r#"#DIMS CONST F4 = @"a%STR_CONST%b""#,
                r#"#DIMS BAD = @"a%1+1""#,
            ],
            &[("VALUE", 7)],
        );
        meta.dim_parse_config
            .str_constants
            .push(("STR_CONST".into(), "XY".into()));
        let plan = build_global_plan(&meta, &HashMap::new(), &HashMap::new());
        let strings: HashMap<u32, &str> = plan
            .str_init
            .iter()
            .map(|(slot, s)| (*slot, s.as_str()))
            .collect();
        for (name, expected) in [
            ("E1", "a\u{3000}b"),
            ("E2", "a\\eb"),
            ("E3", "arb"),
            ("E4", "ab"),
            ("F1", "a%b"),
            ("F2", "a\u{3000}b"),
            ("F3", "aeb"),
            ("F4", "aXYb"),
        ] {
            let b = plan
                .lookup(name)
                .unwrap_or_else(|| panic!("{name} registered"));
            assert!(b.unsupported.is_none(), "{name}: {:?}", b.unsupported);
            assert_eq!(strings.get(&b.base), Some(&expected), "{name}");
        }
        assert!(plan
            .lookup("BAD")
            .unwrap()
            .unsupported
            .as_ref()
            .unwrap()
            .contains("unclosed `%`"));
    }

    #[test]
    fn initializer_grammar_rejects_empty_interior_and_invalid_constraints() {
        let meta = meta_with(
            &[
                "#DIM TRAILING = 1,",
                "#DIM BADGAP = 1,,3",
                "#DIM CONST NEEDS_INIT",
                "#DIM CHARADATA CHAR_INIT, 2 = 1",
                "#DIM MATRIX_INIT, 2, 2 = 1",
                "#DIM CONST SHORT, 3 = 1",
                "#DIM DUP",
                "#DIM dup",
            ],
            &[],
        );
        let plan = build_global_plan(&meta, &HashMap::new(), &HashMap::new());
        assert_eq!(plan.lookup("TRAILING").unwrap().unsupported, None);
        assert_eq!(plan.int_init, vec![(0, 1)]);
        for name in ["BADGAP", "NEEDS_INIT", "CHAR_INIT", "MATRIX_INIT", "SHORT"] {
            let b = plan
                .lookup(name)
                .unwrap_or_else(|| panic!("{name} retained"));
            assert!(
                b.unsupported.is_some(),
                "{name} must be explicit unsupported"
            );
        }
        assert!(plan
            .lookup("BADGAP")
            .unwrap()
            .unsupported
            .as_ref()
            .unwrap()
            .contains("empty element"));
        assert_eq!(
            plan.int_slots, 2,
            "case-insensitive duplicate must not allocate"
        );
        assert_eq!(
            plan.lookup("DUP").unwrap().base,
            plan.lookup("dup").unwrap().base
        );
    }

    #[test]
    fn case_insensitive_duplicate_and_splitter_skips_relational_equals() {
        let meta = meta_with(&["#DIM FOO", "#DIM foo"], &[]);
        let plan = build_global_plan(&meta, &HashMap::new(), &HashMap::new());
        assert_eq!(plan.int_slots, 1);
        assert_eq!(plan.lookup("Foo").unwrap().base, 0);

        let body = "A, 1 <= 2 = 3";
        let eq = initializer_eq_byte(body).expect("single initializer assignment");
        assert_eq!(
            body[eq + 1..].trim(),
            "3",
            "relational <= and == must not be split as initializer '='"
        );
        assert_eq!(initializer_eq_byte("A, 1 == 2 != 3"), None);
    }

    #[test]
    fn const_intervals_are_sorted_and_adjacent_ranges_merged() {
        let meta = meta_with(
            &[
                "#DIM CONST Z = 1",
                "#DIM MID",
                "#DIM CONST A = 2",
                "#DIM CONST B = 3",
                "#DIM FILL",
            ],
            &[],
        );
        let plan = build_global_plan(&meta, &HashMap::new(), &HashMap::new());
        assert_eq!(
            plan.global_const_intervals(100, 200),
            vec![(100, 1, false), (102, 2, false)]
        );
    }

    #[test]
    fn slot_overflow_registers_upper_alias_with_reason() {
        let decls: Vec<String> = (0..17)
            .map(|i| format!("#DIM CHARADATA C{i:02}, 1000000"))
            .collect();
        let refs: Vec<&str> = decls.iter().map(String::as_str).collect();
        let meta = meta_with(&refs, &[]);
        let plan = build_global_plan(&meta, &HashMap::new(), &HashMap::new());
        let overflow = plan
            .lookup("c16")
            .expect("overflow binding reachable by lower-case alias");
        assert!(
            overflow.unsupported.as_ref().unwrap().contains("overflow"),
            "{:?}",
            overflow.unsupported
        );
    }
}
