//! 函数形参摘要：名称/下标拆解、命名与系统变量绑定、S 表达式与默认值解码、
//! 按声明/元数据/参数名三方对账的 `summarize_func_params`。
//!
//! 根模块 re-export 内部入口；各实现通过 crate 路径显式导入所需类型。

use crate::flatten_row_major;
use crate::AdapterError;
use crate::BootMeta;
use crate::FunctionLookup;
use crate::HashMap;
use crate::ParamDefault;
use crate::ParamSlot;
use crate::ParamTarget;
use crate::PrivateBinding;
use crate::PrivatePlan;
use crate::PrivateSlot;
use crate::Program;
use crate::ProgramBuilder;
use crate::RowMajorError;
use crate::VarRef;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct FuncParamSummary {
    /// 声明形参个数（`int` 桶计数，= `ARGS` 之外形参项数）。
    pub(crate) arg_int: u32,
    pub(crate) arg_str: u32,
    /// 声明数组长度：`max(形参个数, max(下标 + 1))`（Kotlin
    /// `VariableStore.LocalLengths.declaredLength`，`VariableStore.kt:3050-3082`、
    /// `ProcessRuntime.kt:845-850,873-874`；C# `ErbLoader.cs:565-576,612-613`）。
    /// 稀疏形参 `@F(ARG, ARG:3)` 必须按 4 开——按个数开会在 `ARG:3` 写回时越界。
    pub(crate) arg_int_len: u32,
    pub(crate) arg_str_len: u32,
    /// `Some(reason)` = 该函数含当前 exec 不能绑定的形参（REF / 未映射的具名或系统变量）；
    /// 指向它的调用点在降级期落 fail-closed 占位（函数入口哨兵）。
    pub(crate) unsupported: Option<String>,
    /// A1：逐位形参绑定表（与 `param_names` 等长、顺序一致）。
    pub(crate) params: Vec<ParamSlot>,
    /// A1：逐位形参缺省值（与 `param_names` 等长；`None` = 该位无默认值）。
    pub(crate) defaults: Vec<Option<ParamDefault>>,
}

/// 形参名 `NAME[:n[:m]]$` 的拆解：去掉尾部 `$`、按冒号分段取首段（trim）。
/// 语义锚：`ProcessRuntime.kt:4030`（`buildParamPlans`：`removeSuffix("$").split(':')`）。
pub(crate) fn split_param_name(p: &str) -> (String, Vec<String>) {
    let trimmed = p.trim();
    let trimmed = trimmed.strip_suffix('$').unwrap_or(trimmed);
    let mut parts = trimmed.split(':');
    let base = parts.next().unwrap_or("").trim().to_string();
    let subs = parts.map(|s| s.trim().to_string()).collect();
    (base, subs)
}

/// 形参下标的各段必须是十进制整数（`ProcessRuntime.kt:4067-4077` `foldParamSubscripts`：
/// 非 `Long` 即 CodeEE「函数定义的参数下标必须指定为一个常量」；装载期已拒，这里只防御）。
pub(crate) fn parse_param_subscripts(subs: &[String]) -> Result<Vec<i64>, String> {
    let mut out = Vec::with_capacity(subs.len());
    for s in subs {
        match s.parse::<i64>() {
            Ok(v) => out.push(v),
            Err(_) => {
                return Err(format!(
                    "parameter subscript `{s}` is not an integer literal"
                ))
            }
        }
    }
    Ok(out)
}

/// 形参常量下标 → 私有变量行主序展平下标（缺省尾部维 = 0），并校验界内。
pub(crate) fn fold_param_index(consts: &[i64], dims: &[u32], len: u32) -> Result<u32, String> {
    let idx: u64 = if dims.is_empty() {
        match consts {
            [] => 0,
            [v] => {
                if *v < 0 {
                    return Err(format!("negative parameter subscript {v}"));
                }
                *v as u64
            }
            _ => return Err("parameter subscript rank exceeds scalar".into()),
        }
    } else {
        if consts.len() > dims.len() {
            return Err(format!(
                "parameter subscript rank {} exceeds declared rank {}",
                consts.len(),
                dims.len()
            ));
        }
        match flatten_row_major(dims, |d| match consts.get(d) {
            Some(v) if *v < 0 => Err(format!("negative parameter subscript {v} at dimension {d}")),
            Some(v) => Ok(Some(*v as u64)),
            None => Ok(None),
        }) {
            Ok(flat) => flat,
            Err(RowMajorError::Index(e)) => return Err(e),
            Err(RowMajorError::OutOfBounds {
                dimension: d,
                index: i,
                size: dim,
            }) => {
                return Err(format!(
                    "parameter subscript {i} out of bounds for dimension {d} (size {dim})"
                ));
            }
        }
    };
    if idx >= len as u64 {
        return Err(format!(
            "parameter subscript {idx} out of bounds (len {len})"
        ));
    }
    Ok(idx as u32)
}

pub(crate) fn private_binding<'p>(
    private: &'p PrivatePlan,
    fi: usize,
    name: &str,
) -> Option<&'p PrivateBinding> {
    let table = private.by_func.get(fi)?;
    table.get(&name.to_ascii_uppercase())
}

/// 单个形参项 → (是否占字符串桶, 可绑定的 `ParamSlot`, 不支持原因)。
/// 语义锚：`ProcessRuntime.kt:4028-4045`（`buildParamPlans`：`ParamPlan.isArg/isArgs`、
/// 私有变量 REF 判定 `store.userVar(...).spec.isRef`）、`:3778-3860`（`bindCallArgs`）。
pub(crate) fn classify_param(
    fi: usize,
    fname: &str,
    p: &str,
    dims: &HashMap<(usize, String), &rusera_vm_ir::PrivateDimSpec>,
    private: &PrivatePlan,
    b: &mut ProgramBuilder,
) -> (bool, Option<ParamSlot>, Option<String>) {
    let (base, subs) = split_param_name(p);
    if base.eq_ignore_ascii_case("ARG") || base.eq_ignore_ascii_case("ARGS") {
        let is_str = base.eq_ignore_ascii_case("ARGS");
        let consts = match parse_param_subscripts(&subs) {
            Ok(c) => c,
            Err(e) => {
                return (
                    is_str,
                    None,
                    Some(format!("function `{fname}` parameter `{p}`: {e}")),
                )
            }
        };
        let idx = match consts.as_slice() {
            [] => 0u32,
            // 下标 + 1 用于声明长度（`declaredLength`），留一格防 `u32::MAX + 1` 溢出。
            [v] if *v >= 0 && *v < u32::MAX as i64 => *v as u32,
            _ => {
                return (
                    is_str,
                    None,
                    Some(format!(
                        "function `{fname}` parameter `{p}`: subscript value out of range"
                    )),
                )
            }
        };
        let target = if is_str {
            ParamTarget::ArgStr(idx)
        } else {
            ParamTarget::ArgInt(idx)
        };
        return (
            is_str,
            Some(ParamSlot {
                target,
                is_str,
                is_ref: false,
                ref_scalar: false,
            }),
            None,
        );
    }
    let upper = base.to_ascii_uppercase();
    match dims.get(&(fi, upper)) {
        Some(spec) => {
            let is_str = spec.is_str;
            if spec.is_ref {
                // W9-REF：REF 形参绑定到 callee 帧内动态局部数组的声明基槽（`ParamSlot.is_ref=true`）；
                // exec 在 `push_callee_typed` 绑定时刻按实参变量名（`CallArg.name` → `EXPR_REF_ARG`）
                // 建立帧级别名（区间 = 声明的 `[base, base+len)`），读写经 expr.rs 解引用穿透。
                // C# 4.981 锚：`Process.CalledFunction.cs:7-100` SetTransporter（整数组 `GetArray()`）。
                if !subs.is_empty() {
                    return (
                        is_str,
                        None,
                        Some(format!(
                            "function `{fname}` has REF parameter `{p}` with fixed subscripts (not supported)"
                        )),
                    );
                }
                let Some(binding) = private_binding(private, fi, &base) else {
                    return (
                        is_str,
                        None,
                        Some(format!(
                            "function `{fname}` has REF parameter `{p}` bound to a private variable (no private-dims layout)"
                        )),
                    );
                };
                if let Some(reason) = &binding.unsupported {
                    return (
                        is_str,
                        None,
                        Some(format!("function `{fname}` parameter `{p}`: {reason}")),
                    );
                }
                // 无尺寸的 `#DIM REF X`：绑定到调用方实参数组的动态长度别名（长度在调用时确定，
                // 槽位仅在 callee 帧里保留 1 格作为别名基址）。
                let var = match binding.slot {
                    Some(PrivateSlot::LocalInt) => VarRef::LocalInt(binding.base),
                    Some(PrivateSlot::LocalStr) => VarRef::LocalStr(binding.base),
                    Some(_) => {
                        return (
                            is_str,
                            None,
                            Some(format!(
                                "function `{fname}` has REF parameter `{p}` with static/global storage (only dynamic local REF arrays supported)"
                            )),
                        )
                    }
                    None => {
                        return (
                            is_str,
                            None,
                            Some(format!("function `{fname}` parameter `{p}`: private variable has no slot")),
                        )
                    }
                };
                // REF 形参声明维（C# 4.981 `Process.CalledFunction.cs:249-269`）：
                // 无正静态维（裸 `#DIM REF X` / `#DIMS REF X`，erbc `dims=-`）对应 C# Dimension==0，
                // 走 `MatchType(allowChara=true, allowElementRef=true)`：标量/数组实参都接受，
                // 数组实参按元素引用绑定（SET_LETTER_TO 的 LETTER_TO 即裸 REF 但函数体按下标数组用）。
                // 有正静态维（`#DIMS REF X,2`）对应 Dimension>0：数组形参，标量实参必须 RequireArray。
                // TODO(verify)：当前 erbc 导出不持久化裸 REF 的标量/动态数组秩（GETEFFECTCOND 标量
                // EFFECT_SEED 与 SET_LETTER_TO 数组 LETTER_TO 的 private-dim 行完全同形），故裸 REF
                // 一律按 C# Dimension==0 宽松通道处理；待 erbc/IR 补 REF 声明维后改为精确读维。
                let ref_scalar = match &spec.dims {
                    None => true,
                    Some(d) => d.is_empty() || (d.len() == 1 && d[0] == 0),
                };
                return (
                    is_str,
                    Some(ParamSlot {
                        target: ParamTarget::Var(var),
                        is_str,
                        is_ref: true,
                        ref_scalar,
                    }),
                    None,
                );
            }
            let Some(binding) = private_binding(private, fi, &base) else {
                return (
                    is_str,
                    None,
                    Some(format!(
                        "function `{fname}` has named parameter `{p}` bound to a private variable (no private-dims layout)"
                    )),
                );
            };
            if let Some(reason) = &binding.unsupported {
                return (
                    is_str,
                    None,
                    Some(format!("function `{fname}` parameter `{p}`: {reason}")),
                );
            }
            let consts = match parse_param_subscripts(&subs) {
                Ok(c) => c,
                Err(e) => {
                    return (
                        is_str,
                        None,
                        Some(format!("function `{fname}` parameter `{p}`: {e}")),
                    )
                }
            };
            let idx = match fold_param_index(&consts, &binding.dims, binding.len) {
                Ok(i) => i,
                Err(e) => {
                    return (
                        is_str,
                        None,
                        Some(format!("function `{fname}` parameter `{p}`: {e}")),
                    )
                }
            };
            let Some(slot) = binding.slot else {
                return (
                    is_str,
                    None,
                    Some(format!(
                        "function `{fname}` parameter `{p}`: private variable has no slot"
                    )),
                );
            };
            let flat = match binding.base.checked_add(idx) {
                Some(f) => f,
                None => {
                    return (
                        is_str,
                        None,
                        Some(format!(
                            "function `{fname}` parameter `{p}`: private slot overflow"
                        )),
                    )
                }
            };
            let var = match slot {
                PrivateSlot::LocalInt => VarRef::LocalInt(flat),
                PrivateSlot::LocalStr => VarRef::LocalStr(flat),
                PrivateSlot::GlobalInt => VarRef::GlobalInt(flat),
                PrivateSlot::GlobalStr => VarRef::GlobalStr(flat),
            };
            (
                is_str,
                Some(ParamSlot {
                    target: ParamTarget::Var(var),
                    is_str,
                    is_ref: false,
                    ref_scalar: false,
                }),
                None,
            )
        }
        None => {
            let fallback_is_str = p.trim_end().ends_with('$');
            let upper = base.to_ascii_uppercase();
            // B2/B4：系统变量形参（Kotlin `ProcessRuntime.kt:3861-3904` writeSystemParam：
            // 按系统变量 def 定形、缺位补 0；`:4027-4045` buildParamPlans）。
            // - LOCAL/LOCALS：被调函数帧内局部槽（exec `locals_int`/`locals_str`；Rust store
            //   对 `Storage::LocalInt/LocalStr` 不背板，见 `rusera-vm-store/src/store.rs:842-870`，
            //   与 Kotlin 帧内 localSizeOf 口径一致），`LOCAL:1` 取下标 1，缺省 0。
            // - RESULT：共享全局整数槽 `GlobalInt(0)`（lower_expr 的 RESULT 读路径同槽）。
            // - TARGET/PLAYER：系统整数变量（store `GInt1` 标量槽，`layout_generated.rs`
            //   INT1D 表），经 `VarRef::SysInt` 记录在调用时写回系统 store（固定下标 0）。
            let system_slot: Option<ParamSlot> = match upper.as_str() {
                "LOCAL" | "LOCALS" | "RESULT" => {
                    let k = match parse_param_subscripts(&subs) {
                        Ok(c) => match c.as_slice() {
                            [] => 0u32,
                            [v] if *v >= 0 && *v < u32::MAX as i64 => *v as u32,
                            _ => {
                                return (
                                    fallback_is_str,
                                    None,
                                    Some(format!(
                                        "function `{fname}` parameter `{p}`: subscript value out of range"
                                    )),
                                )
                            }
                        },
                        Err(e) => {
                            return (
                                fallback_is_str,
                                None,
                                Some(format!("function `{fname}` parameter `{p}`: {e}")),
                            )
                        }
                    };
                    let is_str = upper == "LOCALS";
                    let target = match upper.as_str() {
                        "LOCAL" => ParamTarget::Var(VarRef::LocalInt(k)),
                        "LOCALS" => ParamTarget::Var(VarRef::LocalStr(k)),
                        _ => ParamTarget::Var(VarRef::GlobalInt(k)),
                    };
                    Some(ParamSlot {
                        target,
                        is_str,
                        is_ref: false,
                        ref_scalar: false,
                    })
                }
                "TARGET" | "PLAYER" => {
                    // 角色/目标下标系统变量在 store 中为 rank1 GInt1 槽（VariableSize 尺寸 ≥1），
                    // 系统形参位为标量，写回固定元素下标 0；动态下标形参不在此列。
                    let zero = b.int_const(0);
                    let rec = b.add_sys_ref(&upper, &[zero]);
                    Some(ParamSlot {
                        target: ParamTarget::Var(VarRef::SysInt(rec)),
                        is_str: false,
                        is_ref: false,
                        ref_scalar: false,
                    })
                }
                _ => None,
            };
            if let Some(slot) = system_slot {
                return (slot.is_str, Some(slot), None);
            }
            (
                fallback_is_str,
                None,
                Some(format!(
                    "function `{fname}` has named/system parameter `{p}` (system variable parameters need store binding)"
                )),
            )
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) enum Sexp {
    Atom(String),
    Quoted(Vec<u16>),
    List(Vec<Sexp>),
}

/// 解析 `program.meta` 经 `render_tokens` 归一化后的单行 S 表达式（`vm-ir/meta.rs:347`）。
pub(crate) fn parse_sexp(text: &str) -> Result<Vec<Sexp>, String> {
    let chars: Vec<char> = text.chars().collect();
    let mut pos = 0usize;
    let mut stack: Vec<Vec<Sexp>> = vec![Vec::new()];
    while pos < chars.len() {
        let c = chars[pos];
        match c {
            ' ' | '\t' | '\r' | '\n' => pos += 1,
            '(' => {
                stack.push(Vec::new());
                pos += 1;
            }
            ')' => {
                if stack.len() < 2 {
                    return Err("unbalanced `)` in param-defaults payload".into());
                }
                let items = stack.pop().unwrap();
                stack.last_mut().unwrap().push(Sexp::List(items));
                pos += 1;
            }
            '"' => {
                let (u, next) = parse_sexp_string(&chars, pos + 1)?;
                stack.last_mut().unwrap().push(Sexp::Quoted(u));
                pos = next;
            }
            _ => {
                let start = pos;
                while pos < chars.len() {
                    let d = chars[pos];
                    if d.is_whitespace() || d == '(' || d == ')' {
                        break;
                    }
                    pos += 1;
                }
                let atom: String = chars[start..pos].iter().collect();
                stack.last_mut().unwrap().push(Sexp::Atom(atom));
            }
        }
    }
    if stack.len() != 1 {
        return Err("unclosed `(` in param-defaults payload".into());
    }
    Ok(stack.pop().unwrap())
}

/// 解析带转义的引号串（`BootMetadata.kt:1165-1185` `quote`：`\"` `\\` `\n` `\r` `\t` `\uXXXX`）。
pub(crate) fn parse_sexp_string(chars: &[char], mut i: usize) -> Result<(Vec<u16>, usize), String> {
    let mut out: Vec<u16> = Vec::new();
    while i < chars.len() {
        let c = chars[i];
        if c == '"' {
            return Ok((out, i + 1));
        }
        if c == '\\' {
            i += 1;
            if i >= chars.len() {
                return Err("unterminated escape in param-defaults string".into());
            }
            match chars[i] {
                'n' => {
                    out.push('\n' as u16);
                    i += 1;
                }
                'r' => {
                    out.push('\r' as u16);
                    i += 1;
                }
                't' => {
                    out.push('\t' as u16);
                    i += 1;
                }
                '\\' => {
                    out.push('\\' as u16);
                    i += 1;
                }
                '"' => {
                    out.push('"' as u16);
                    i += 1;
                }
                'u' => {
                    if i + 4 >= chars.len() {
                        return Err("short \\u escape".into());
                    }
                    let mut v: u32 = 0;
                    for k in 1..=4 {
                        let h = chars[i + k]
                            .to_digit(16)
                            .ok_or_else(|| "bad \\u hex escape".to_string())?;
                        v = v * 16 + h;
                    }
                    out.push(v as u16);
                    i += 5;
                }
                other => {
                    out.push(other as u16);
                    i += 1;
                }
            }
            continue;
        }
        let mut buf = [0u16; 2];
        out.extend_from_slice(c.encode_utf16(&mut buf));
        i += 1;
    }
    Err("unterminated string in param-defaults payload".into())
}

/// `program.meta` 的 `param-defaults` 载荷（`BootMetadata.kt:1128-1138` `encodeExpr` 的
/// `(int V l c)` / `(str "..." l c)` / `-`，外层是逐位列表）。
pub(crate) fn parse_param_defaults(
    payload: &str,
    b: &mut ProgramBuilder,
) -> Result<Vec<Option<ParamDefault>>, String> {
    let items = parse_sexp(payload)?;
    let top = match items.as_slice() {
        [Sexp::List(v)] => v,
        _ => return Err("param-defaults payload is not a single list".into()),
    };
    let mut out = Vec::with_capacity(top.len());
    for item in top {
        match item {
            Sexp::Atom(a) if a == "-" => out.push(None),
            Sexp::List(parts) => {
                let tag = match parts.first() {
                    Some(Sexp::Atom(t)) => t.as_str(),
                    _ => return Err("param-default item without kind tag".into()),
                };
                match tag {
                    "int" => {
                        let v = match parts.get(1) {
                            Some(Sexp::Atom(a)) => a
                                .parse::<i64>()
                                .map_err(|_| format!("bad int default `{a}`"))?,
                            _ => return Err("int default without value".into()),
                        };
                        out.push(Some(ParamDefault::Int(v)));
                    }
                    "str" => {
                        let units = match parts.get(1) {
                            Some(Sexp::Quoted(u)) => u,
                            _ => return Err("str default without value".into()),
                        };
                        let sid = b.push_string_units(units);
                        out.push(Some(ParamDefault::Str(sid)));
                    }
                    other => {
                        return Err(format!(
                            "param-default literal kind `{other}` not supported"
                        ))
                    }
                }
            }
            _ => return Err("param-default item is not a list".into()),
        }
    }
    Ok(out)
}

pub(crate) fn summarize_func_params(
    prog: &Program<'_>,
    image_funcs: Option<&[rusera_vm_ir::FuncMeta]>,
    meta: Option<&BootMeta>,
    lookup: Option<&FunctionLookup<'_, '_>>,
    private: &PrivatePlan,
    dim_owners: Option<&[usize]>,
    b: &mut ProgramBuilder,
) -> Result<Vec<FuncParamSummary>, AdapterError> {
    // (函数下标, 大写私有名) → 声明 spec：直接复用 build_private_plan 已裁决的归属，
    // 不再用无体引用探测的 lk.resolve 重算第二套口径。
    let mut dims: HashMap<(usize, String), &rusera_vm_ir::PrivateDimSpec> = HashMap::new();
    let mut defaults_payload: HashMap<String, &str> = HashMap::new();
    if let Some(m) = meta {
        let _ = lookup.expect("FunctionLookup must be built alongside BootMeta");
        if let Some(owners) = dim_owners {
            for (dim_idx, dim) in m.private_dims.iter().enumerate() {
                let fi = owners.get(dim_idx).copied().filter(|&fi| fi != usize::MAX);
                if let Some(fi) = fi {
                    dims.insert((fi, dim.name.to_ascii_uppercase()), &dim.spec);
                }
            }
        }
        for (k, payload) in &m.param_defaults {
            defaults_payload.insert(k.to_ascii_uppercase(), payload.as_str());
        }
    }
    let mut out = Vec::with_capacity(prog.functions.len());
    for (fi, f) in prog.functions.iter().enumerate() {
        let image_param_names: Option<&[String]> = match image_funcs {
            Some(funcs) => {
                let image = funcs.get(fi).ok_or_else(|| AdapterError::Invalid {
                    pc: 0,
                    what: format!(
                        "image function metadata missing for function[{fi}] `{}` (image has {})",
                        f.name,
                        funcs.len()
                    ),
                })?;
                Some(image.param_names.as_slice())
            }
            None => None,
        };
        let mut s = FuncParamSummary::default();
        let param_names_len;
        match image_param_names {
            Some(names) => {
                param_names_len = names.len();
                for p in names {
                    let (is_str, slot, reason) =
                        classify_param(fi, f.name.as_ref(), p.as_str(), &dims, private, b);
                    if is_str {
                        s.arg_str += 1;
                    } else {
                        s.arg_int += 1;
                    }
                    if let Some(ps) = slot {
                        match ps.target {
                            ParamTarget::ArgInt(n) => {
                                s.arg_int_len = s.arg_int_len.max(n.saturating_add(1));
                            }
                            ParamTarget::ArgStr(n) => {
                                s.arg_str_len = s.arg_str_len.max(n.saturating_add(1));
                            }
                            ParamTarget::Var(_) => {}
                        }
                        s.params.push(ps);
                    }
                    if s.unsupported.is_none() {
                        s.unsupported = reason;
                    }
                }
            }
            None => {
                param_names_len = f.param_names.len();
                for p in &f.param_names {
                    let (is_str, slot, reason) =
                        classify_param(fi, f.name.as_ref(), p.as_ref(), &dims, private, b);
                    if is_str {
                        s.arg_str += 1;
                    } else {
                        s.arg_int += 1;
                    }
                    if let Some(ps) = slot {
                        match ps.target {
                            ParamTarget::ArgInt(n) => {
                                s.arg_int_len = s.arg_int_len.max(n.saturating_add(1));
                            }
                            ParamTarget::ArgStr(n) => {
                                s.arg_str_len = s.arg_str_len.max(n.saturating_add(1));
                            }
                            ParamTarget::Var(_) => {}
                        }
                        s.params.push(ps);
                    }
                    if s.unsupported.is_none() {
                        s.unsupported = reason;
                    }
                }
            }
        }
        // [rall-4] 段 8 形参名可能少于声明形参：stub/禁载函数按定义括号给 arity，
        // 但 `paramNames=[]`（`tools/erbcc-rs/src/family.rs:415` 的同一条口径）。形参
        // **个数**的权威是 erbc 段 4 的 arity（与 `program.meta` 的 argInt/argStr 计数同源），
        // 名字只决定逐位绑定与 int/str 归属；旧实现把「名字条数」当形参个数，命中
        // 261116 语料的 82 个 stub 函数时整份 eager 装载被拒（
        // `function \`X\` declared param_count 1 disagrees with params int=0 str=0`）。
        let declared_count = match image_funcs {
            Some(funcs) => funcs.get(fi).map(|im| im.param_count()).unwrap_or(0),
            None => f.arity.max(0) as usize,
        };
        if param_names_len < declared_count {
            // 缺名形参的 int/str 归属只能取自 meta 的逐函数声明计数；两者矛盾时以 arity
            // 为准（全部记 int 桶，`bindBuckets` 的保守侧）。
            let (meta_int, meta_str) = match (meta, lookup) {
                (Some(_), Some(lk)) => lk
                    .meta_function_by_index(fi)
                    .map(|fm| (fm.arg_int_count as usize, fm.arg_str_count as usize))
                    .unwrap_or((declared_count, 0)),
                _ => (declared_count, 0),
            };
            let (a, b) = if meta_int + meta_str == declared_count {
                (meta_int, meta_str)
            } else {
                (declared_count, 0)
            };
            s.arg_int = a as u32;
            s.arg_str = b as u32;
            if s.unsupported.is_none() {
                s.unsupported = Some(format!(
                    "function `{}` 段 8 只有 {}/{} 个形参名：缺名形参无法逐位绑定",
                    f.name,
                    param_names_len,
                    declared_count
                ));
            }
        }
        // 类型桶回退口径（`ProcessRuntime.kt:3474-3484` `bindBuckets`）：ARG/ARGS 长度至少为
        // 形参个数。稀疏形参 `@F(ARGS:2)` 时长度 = 下标 + 1（见 `arg_*_len`）。
        s.arg_int_len = s.arg_int_len.max(s.arg_int);
        s.arg_str_len = s.arg_str_len.max(s.arg_str);
        // 逐位默认值（只收 int/str 字面量；`CallDefaults.kt:55-70`、`BootMetadata.kt:2489-2510`）。
        if !defaults_payload.is_empty() {
            let key_owned = match meta {
                Some(_) => lookup
                    .expect("FunctionLookup must be built alongside BootMeta")
                    .meta_function_by_index(fi)
                    .map(|fm| fm.key.to_ascii_uppercase())
                    .unwrap_or_else(|| f.name.to_ascii_uppercase()),
                None => f.name.to_ascii_uppercase(),
            };
            if let Some(payload) = defaults_payload.get(key_owned.as_str()) {
                match parse_param_defaults(payload, b) {
                    Ok(defs) => {
                        if defs.len() != param_names_len {
                            if s.unsupported.is_none() {
                                s.unsupported = Some(format!(
                                    "function `{}` param-defaults length {} disagrees with param count {}",
                                    f.name,
                                    defs.len(),
                                    param_names_len
                                ));
                            }
                        } else {
                            s.defaults = defs;
                        }
                    }
                    Err(e) => {
                        if s.unsupported.is_none() {
                            s.unsupported = Some(format!(
                                "function `{}` param-defaults payload rejected: {e}",
                                f.name
                            ));
                        }
                    }
                }
            }
        }
        out.push(s);
    }
    Ok(out)
}
