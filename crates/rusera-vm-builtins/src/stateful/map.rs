//! `MAP_*` 字符串映射表内建（C# `VEvaluator.VariableData.DataStringMaps`，
//! `Dictionary<string, Dictionary<string, string>>`）。
//!
//! 顺序语义：C# `Dictionary` 在无删除时按插入序枚举；删除后重新插入的键排到末尾，
//! 覆盖已存在键保持原位。本实现用 `Vec` 保持同样的枚举顺序。
//!
//! C# 锚（fork `Emuera/Runtime/Script/Statements/Function/Creator.Method.cs`）：
//! - `MapManagementMethod`（2155-2180）：`MAP_CREATE` 已存在→0，否则建空表→1；
//!   `MAP_EXIST` 1/0；`MAP_RELEASE` 存在则删，恒返回 1。
//! - `MapDataOperationMethod`（2181-2220）：表缺失→`-1`；`MAP_SET` 写入后→1；
//!   `MAP_HAS`→1/0；`MAP_REMOVE` 删键（`Dictionary.Remove` 结果被忽略）→1；
//!   `MAP_CLEAR`→1；`MAP_SIZE`→条目数。
//! - `MapGetStrMethod`（2221-2321）：表缺失→`""`；`MAP_GET` 键缺失→`""`；
//!   `MAP_GETKEYS` 1 参 → 逗号拼接键；2/3 参 → 写 `RESULTS_ARRAY`/变量数组并设
//!   `RESULT = 键数`（2 参返回 `RESULTS` 串；3 参返回 `""`，第 1 参必须是变量引用）；
//!   `MAP_TOXML` → 不转义的 `<map><p><k>..</k><v>..</v></p>...</map>`。
//! - `MapValuesMethod`（2360-2432）：同 GETKEYS 但取列；1 参逗号拼接。
//! - `MapMergeMethod`（2434-2452）：任一表缺失→0；否则 `dest[k]=v` 复制→1。
//! - `MapRemoveIfMethod`（2454-2503）：表缺失→0；模式
//!   `KEY_CONTAINS / KEY_PREFIX / KEY_SUFFIX / VAL_CONTAINS / VAL_EQ / VAL_NE`，
//!   其它→`-1`；否则删除匹配键并返回删除数。
//! - `MapFindKeyMethod`（2505-2573）：表缺失→`""`（不写 RESULT）；模式
//!   `KEY_CONTAINS / KEY_PREFIX / KEY_SUFFIX / VAL_CONTAINS / VAL_EQ`；结果逗号拼接；
//!   `RESULT = sb.Length>0 ? sb.ToString().Split(',').Length : 0`（按逗号计数）。
//! - `MapToStringMethod`（2575-2602）：`sep` 缺省 `,`，`kvSep` 缺省 `=`。
//! - `MapFromXmlMethod`（2322-2358）：已落地（`map.rs` 的 `MAP_FROMXML` 臂复用
//!   `datatable::parse_map_xml_pairs` 手写 XML DOM；目标表缺失返 0、解析错 CodeEE，
//!   合并写回不清空既有键；定向测试 `tests/map_fromxml.rs`）。

use crate::stateful::units;
use crate::stateful::{
    erb_to_string, int_value, missing_port, opt_str, raw_code_err, req_int, req_str, str_value,
    unsupported, StatefulContext,
};
use rusera_vm_types::{ErbError, ErbStr, Value};

/// 全部字符串映射表（显式状态，挂在 `StatefulState` 上）。
#[derive(Default)]
pub struct MapStates {
    entries: Vec<NamedMap>,
}

struct NamedMap {
    name: ErbStr,
    pairs: Vec<(ErbStr, ErbStr)>,
}

impl MapStates {
    fn find(&self, name: &ErbStr) -> Option<usize> {
        self.entries.iter().position(|m| &m.name == name)
    }

    /// 不存在则建空表；返回是否新建。
    fn create(&mut self, name: &ErbStr) -> bool {
        if self.find(name).is_some() {
            false
        } else {
            self.entries.push(NamedMap {
                name: name.clone(),
                pairs: Vec::new(),
            });
            true
        }
    }

    fn release(&mut self, name: &ErbStr) {
        if let Some(i) = self.find(name) {
            self.entries.remove(i);
        }
    }
}

fn pair_get<'a>(pairs: &'a [(ErbStr, ErbStr)], key: &ErbStr) -> Option<&'a ErbStr> {
    pairs.iter().find(|(k, _)| k == key).map(|(_, v)| v)
}

fn pair_has(pairs: &[(ErbStr, ErbStr)], key: &ErbStr) -> bool {
    pairs.iter().any(|(k, _)| k == key)
}

/// `dict[key] = value`：存在则覆盖（原位），不存在则追加到末尾。
fn pair_set(pairs: &mut Vec<(ErbStr, ErbStr)>, key: &ErbStr, value: &ErbStr) {
    if let Some((_, v)) = pairs.iter_mut().find(|(k, _)| k == key) {
        *v = value.clone();
    } else {
        pairs.push((key.clone(), value.clone()));
    }
}

fn pair_remove(pairs: &mut Vec<(ErbStr, ErbStr)>, key: &ErbStr) {
    if let Some(i) = pairs.iter().position(|(k, _)| k == key) {
        pairs.remove(i);
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum MatchMode {
    KeyContains,
    KeyPrefix,
    KeySuffix,
    ValContains,
    ValEq,
    ValNe,
}

impl MatchMode {
    fn parse(s: &ErbStr, allow_ne: bool) -> Option<Self> {
        let mode = if units::eq_ascii(s, "KEY_CONTAINS") {
            MatchMode::KeyContains
        } else if units::eq_ascii(s, "KEY_PREFIX") {
            MatchMode::KeyPrefix
        } else if units::eq_ascii(s, "KEY_SUFFIX") {
            MatchMode::KeySuffix
        } else if units::eq_ascii(s, "VAL_CONTAINS") {
            MatchMode::ValContains
        } else if units::eq_ascii(s, "VAL_EQ") {
            MatchMode::ValEq
        } else if allow_ne && units::eq_ascii(s, "VAL_NE") {
            MatchMode::ValNe
        } else {
            return None;
        };
        Some(mode)
    }

    fn matches(self, key: &ErbStr, val: &ErbStr, needle: &ErbStr) -> bool {
        let n = needle.units();
        match self {
            MatchMode::KeyContains => units::contains(key.units(), n),
            MatchMode::KeyPrefix => units::starts_with(key.units(), n),
            MatchMode::KeySuffix => units::ends_with(key.units(), n),
            MatchMode::ValContains => units::contains(val.units(), n),
            MatchMode::ValEq => val.units() == n,
            MatchMode::ValNe => val.units() != n,
        }
    }
}

/// `GetKeys` / `GetValues` 1 参形式的逗号拼接文本。
fn comma_join<'a, I: IntoIterator<Item = &'a ErbStr>>(items: I) -> ErbStr {
    units::join(items.into_iter().map(ErbStr::units), &units::utf16(","))
}

/// `MAP_GETKEYS` 2/3 参写回核（Kotlin `MapDataTableMethods.kt:397-426`；
/// C# `FunctionMethodCreator.cs:2962-3027`）。
///
/// - `dest = None`（2 参 `(name, flag)`）：`flag == 0` 返 `""`；否则键按插入序写
///   `RESULTS`（受 `RESULTS` 长度截断），`RESULT = 键总数`（不随截断变），返回
///   `RESULTS[0]`（空则 `""`）。注意第 2 参是**开关**而非数组（原版设计，非笔误）。
/// - `dest = Some(dest)`（3 参 `(name, destStrArray, flag)`）：`flag == 0` 返 `""`；
///   键写目标字符串一维数组（受其长度截断），`RESULT = 键总数`，返回 `""`。
/// - 缺表一律返 `""`（Kotlin :398）。
pub fn invoke_map_getkeys_ref(
    ctx: &mut StatefulContext<'_>,
    map_name: &str,
    dest: Option<&str>,
    flag: i64,
) -> Result<Value, ErbError> {
    let map_name = ErbStr::from_str(map_name);
    let Some(idx) = ctx.state.maps.find(&map_name) else {
        return Ok(str_value(ErbStr::empty()));
    };
    if flag == 0 {
        return Ok(str_value(ErbStr::empty()));
    }
    let keys: Vec<ErbStr> = ctx.state.maps.entries[idx]
        .pairs
        .iter()
        .map(|(k, _)| k.clone())
        .collect();
    let total = keys.len() as i64;
    let port = ctx
        .hosts
        .variable_store()
        .ok_or_else(|| missing_port("MAP_GETKEYS", "VariableStorePort"))?;
    match dest {
        None => {
            let len = port.array_len("RESULTS")?;
            let mut first: Option<ErbStr> = None;
            for (i, key) in keys.iter().enumerate().take(len.max(0) as usize) {
                port.write_str_var("RESULTS", i as i64, key)?;
                if i == 0 {
                    first = Some(key.clone());
                }
            }
            // writeResult0：RESULT[0] = 键总数（Kotlin :424，即使 RESULTS 被截断）。
            port.write_int_var("RESULT", 0, total)?;
            Ok(str_value(first.unwrap_or_else(ErbStr::empty)))
        }
        Some(dest) => {
            let len = port.array_len(dest)?;
            for (i, key) in keys.iter().enumerate().take(len.max(0) as usize) {
                port.write_str_var(dest, i as i64, key)?;
            }
            port.write_int_var("RESULT", 0, total)?;
            Ok(str_value(ErbStr::empty()))
        }
    }
}

pub(crate) fn invoke(
    name: &str,
    args: &[Option<Value>],
    ctx: &mut StatefulContext<'_>,
) -> Result<Value, ErbError> {
    // 先把实参按 C# 取值顺序取出（参数表达式在调用前已求值）。
    match name {
        "MAP_CREATE" => {
            let map = req_str(args, 0, name)?.clone();
            let created = ctx.state.maps.create(&map);
            Ok(int_value(i64::from(created)))
        }
        "MAP_EXIST" => {
            let map = req_str(args, 0, name)?;
            Ok(int_value(i64::from(ctx.state.maps.find(map).is_some())))
        }
        "MAP_RELEASE" => {
            let map = req_str(args, 0, name)?.clone();
            ctx.state.maps.release(&map);
            Ok(int_value(1))
        }
        "MAP_SET" => {
            let map = req_str(args, 0, name)?.clone();
            let key = req_str(args, 1, name)?.clone();
            let value = req_str(args, 2, name)?.clone();
            let Some(idx) = ctx.state.maps.find(&map) else {
                return Ok(int_value(-1));
            };
            pair_set(&mut ctx.state.maps.entries[idx].pairs, &key, &value);
            Ok(int_value(1))
        }
        "MAP_HAS" => {
            let map = req_str(args, 0, name)?;
            let key = req_str(args, 1, name)?;
            let Some(idx) = ctx.state.maps.find(map) else {
                return Ok(int_value(-1));
            };
            let has = pair_has(&ctx.state.maps.entries[idx].pairs, key);
            Ok(int_value(i64::from(has)))
        }
        "MAP_REMOVE" => {
            let map = req_str(args, 0, name)?.clone();
            let key = req_str(args, 1, name)?.clone();
            let Some(idx) = ctx.state.maps.find(&map) else {
                return Ok(int_value(-1));
            };
            pair_remove(&mut ctx.state.maps.entries[idx].pairs, &key);
            Ok(int_value(1))
        }
        "MAP_CLEAR" => {
            let map = req_str(args, 0, name)?;
            let Some(idx) = ctx.state.maps.find(map) else {
                return Ok(int_value(-1));
            };
            ctx.state.maps.entries[idx].pairs.clear();
            Ok(int_value(1))
        }
        "MAP_SIZE" => {
            let map = req_str(args, 0, name)?;
            let Some(idx) = ctx.state.maps.find(map) else {
                return Ok(int_value(-1));
            };
            Ok(int_value(ctx.state.maps.entries[idx].pairs.len() as i64))
        }
        "MAP_GET" => {
            let map = req_str(args, 0, name)?;
            let key = req_str(args, 1, name)?;
            let Some(idx) = ctx.state.maps.find(map) else {
                return Ok(str_value(ErbStr::empty()));
            };
            Ok(str_value(
                pair_get(&ctx.state.maps.entries[idx].pairs, key)
                    .cloned()
                    .unwrap_or_else(ErbStr::empty),
            ))
        }
        "MAP_GETKEYS" => {
            let map = req_str(args, 0, name)?;
            if args.len() == 1 {
                let Some(idx) = ctx.state.maps.find(map) else {
                    return Ok(str_value(ErbStr::empty()));
                };
                let keys = comma_join(
                    ctx.state.maps.entries[idx]
                        .pairs
                        .iter()
                        .map(|(k, _)| k),
                );
                return Ok(str_value(keys));
            }
            if args.len() == 2 {
                // 2 参 `(name, flag)`：flag 是开关；写 RESULTS 需 VariableStorePort。
                let flag = req_int(args, 1, name)?;
                return invoke_map_getkeys_ref(ctx, &erb_to_string(map), None, flag);
            }
            // 3 参 `(name, destStrArray, flag)` 第 2 参是目标数组 VarRef，值参通道
            // 已把它按值求值、丢失身份；exec 经 eval_ref_stateful 的 Map 分支
            // （StoreVariablePort）调 invoke_map_getkeys_ref。
            Err(unsupported(
                name,
                "3 参形式第 2 参为字符串数组变量引用，需 exec evalRef Map 通道（invoke_map_getkeys_ref）",
            ))
        }
        "MAP_TOXML" => {
            let map = req_str(args, 0, name)?;
            let Some(idx) = ctx.state.maps.find(map) else {
                return Ok(str_value(ErbStr::empty()));
            };
            let mut out: Vec<u16> = Vec::new();
            out.extend(units::utf16("<map>"));
            for (k, v) in &ctx.state.maps.entries[idx].pairs {
                out.extend(units::utf16("<p><k>"));
                out.extend_from_slice(k.units());
                out.extend(units::utf16("</k><v>"));
                out.extend_from_slice(v.units());
                out.extend(units::utf16("</v></p>"));
            }
            out.extend(units::utf16("</map>"));
            Ok(str_value(ErbStr::from_units(&out)))
        }
        "MAP_TOSTRING" => {
            let map = req_str(args, 0, name)?;
            let Some(idx) = ctx.state.maps.find(map) else {
                return Ok(str_value(ErbStr::empty()));
            };
            let sep: Vec<u16> = match opt_str(args, 1)? {
                Some(s) => s.units().to_vec(),
                None => units::utf16(","),
            };
            let kv_sep: Vec<u16> = match opt_str(args, 2)? {
                Some(s) => s.units().to_vec(),
                None => units::utf16("="),
            };
            let mut out: Vec<u16> = Vec::new();
            let mut first = true;
            for (k, v) in &ctx.state.maps.entries[idx].pairs {
                if !first {
                    out.extend_from_slice(&sep);
                }
                first = false;
                out.extend_from_slice(k.units());
                out.extend_from_slice(&kv_sep);
                out.extend_from_slice(v.units());
            }
            Ok(str_value(ErbStr::from_units(&out)))
        }
        "MAP_MERGE" => {
            let dest = req_str(args, 0, name)?;
            let src = req_str(args, 1, name)?;
            let (Some(d), Some(s)) = (ctx.state.maps.find(dest), ctx.state.maps.find(src)) else {
                return Ok(int_value(0));
            };
            if d == s {
                // 自合并：逐键赋同值，无结构变化。
                return Ok(int_value(1));
            }
            let copied: Vec<(ErbStr, ErbStr)> = ctx.state.maps.entries[s].pairs.clone();
            for (k, v) in &copied {
                pair_set(&mut ctx.state.maps.entries[d].pairs, k, v);
            }
            Ok(int_value(1))
        }
        "MAP_REMOVEIF" => {
            let map = req_str(args, 0, name)?;
            let needle = req_str(args, 1, name)?;
            let mode_str = req_str(args, 2, name)?;
            let Some(idx) = ctx.state.maps.find(map) else {
                return Ok(int_value(0));
            };
            let Some(mode) = MatchMode::parse(mode_str, true) else {
                return Ok(int_value(-1));
            };
            let entries = &mut ctx.state.maps.entries[idx].pairs;
            let before = entries.len();
            entries.retain(|(k, v)| !mode.matches(k, v, needle));
            Ok(int_value((before - entries.len()) as i64))
        }
        "MAP_FINDKEY" => {
            let map = req_str(args, 0, name)?;
            let needle = req_str(args, 1, name)?;
            let mode_str = req_str(args, 2, name)?;
            let Some(idx) = ctx.state.maps.find(map) else {
                return Ok(str_value(ErbStr::empty()));
            };
            let result = match MatchMode::parse(mode_str, false) {
                None => ErbStr::empty(),
                Some(mode) => comma_join(
                    ctx.state.maps.entries[idx]
                        .pairs
                        .iter()
                        .filter(|(k, v)| mode.matches(k, v, needle))
                        .map(|(k, _)| k),
                ),
            };
            // RESULT = 结果串按逗号切分的段数（C# Split(',') 语义，键自身含逗号时同样计入）。
            let count = if result.units().is_empty() {
                0
            } else {
                result
                    .units()
                    .iter()
                    .filter(|&&u| u == b',' as u16)
                    .count() as i64
                    + 1
            };
            let Some(result_port) = ctx.hosts.result() else {
                return Err(missing_port(name, "ResultPort"));
            };
            result_port.set_result_int(count);
            Ok(str_value(result))
        }
        "MAP_FROMXML" => {
            // Kotlin MapDataTableMethods.kt:563-586（C# FunctionMethodCreator.cs:2322-2358）。
            let map = req_str(args, 0, name)?.clone();
            let src = req_str(args, 1, name)?;
            // 目标表不存在 → 0；先判存在再解析，缺表时不报 XML 错（Kotlin :564）。
            let Some(idx) = ctx.state.maps.find(&map) else {
                return Ok(int_value(0));
            };
            let src_text = char::decode_utf16(src.units().iter().copied())
                .collect::<Result<String, _>>()
                .map_err(|_| {
                    raw_code_err(
                        "MAP_FROMXML函数: 第2个参数包含未配对的 UTF-16 代理项，无法无损解析 XML",
                    )
                })?;
            let pairs = crate::stateful::datatable::parse_map_xml_pairs(&src_text).map_err(|e| {
                // 错误文案只带源文本前 160 个标量预览，避免把整段超长 XML 塞进诊断。
                let preview: String = src_text.chars().take(160).collect();
                let suffix = if src_text.chars().count() > 160 { "…（已截断）" } else { "" };
                raw_code_err(format!("MAP_FROMXML函数:\"{preview}{suffix}\"解析错误:{e}"))
            })?;
            // 合并写入（覆盖同键、追加新键），不清空既有条目（Kotlin dest[k]=v）。
            let entries = &mut ctx.state.maps.entries[idx].pairs;
            for (k, v) in pairs {
                pair_set(entries, &ErbStr::from_str(&k), &ErbStr::from_str(&v));
            }
            Ok(int_value(1))
        }
        other => Err(ErbError::Internal {
            at: "rusera-vm-builtins::stateful::map::invoke",
            detail: format!("unexpected map builtin {other}"),
        }),
    }
}
