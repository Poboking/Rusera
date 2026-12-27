//! Kotlin→Rust 移植：`mod/ModScopedWriteGate.kt:37`（受控写的作用域授权闸，v35 / REQ-MODAPI-RW-MOTIVE）。
//!
//! 角色量写（`CFLAG:好感度` / 裸 `RELATION`）与数组显式下标写的授权表。fail-closed：
//! - 角色量：键大写归一后逐字匹配，另有裸变量名兜底（声明 `RELATION` 即放行 `RELATION:任意角色`）；
//! - 数组：变量名大写归一后匹配，放行该数组任意显式下标；
//! - 其余当场返回错误，点名 packageId 与键，不静默吞写。
//!
//! 装载期 `build` 逐条校验坏 grant（变量存在性 / 角色量 / 非 const / 非 forbid / 类型与授权位一致 /
//! 数组 argCount∈1..2 且 SAVEDATA），首个原因即终局。
//!
//! Rust 适配：Kotlin `WriteGrantDeclaration` / `VarDef` 以本模块 DTO 承载；`defOf` 与 `canonicalize`
//! 以注入闭包承载（生产分别接 `VariableStore.registry::def` 与 `VariableStore.canonicalScopedKey`），
//! 本 crate 零依赖、不造静态全局。`ModScopedWrite` facade 经注入的 `submit` 排队到转移边界、
//! `apply_int_at` 落库（对齐 `ModScopedWrite.kt:229`）。
//!
//! 锚：`ModScopedWriteGate.kt:37`（类）、`:61` authorizeCharacter、`:86` authorizeArray、`:103` canonicalKey、
//! `:115` build、`:131` validate、`:164` characterGrantRejections、`:191` arrayGrantRejections、
//! `:229` ModScopedWrite。

use std::collections::HashMap;
use std::sync::Arc;

/// 一个 mod 包 manifest 里的写授权声明（`WriteGrantDeclaration` 的 Rust 映射）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WriteGrantDeclaration {
    pub name: String,
    /// true = STR 通道；false = INT 通道。
    pub is_str: bool,
}

/// 引擎变量定义快照（`VarDef` 中授权校验实际读取的字段子集）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct VarDefSnapshot {
    pub is_character_data: bool,
    pub is_const: bool,
    pub is_forbid: bool,
    pub is_savedata: bool,
    pub arg_count: i32,
    pub is_str_type: bool,
    pub is_float: bool,
}

/// 授权闸错误（消息逐条点名 packageId 与键、期望 vs 实际）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModScopedWriteError(pub String);

impl std::fmt::Display for ModScopedWriteError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for ModScopedWriteError {}

type Canonicalize = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;

/// 受控写作用域授权闸（`ModScopedWriteGate.kt:37`）。
pub struct ModScopedWriteGate {
    /// packageId →（归一角色键 → 授权类型位）；含裸变量名条目（兜底匹配）。
    char_grants_by_package: HashMap<String, HashMap<String, bool>>,
    /// packageId →（归一数组变量名 → 授权类型位）。
    array_grants_by_package: HashMap<String, HashMap<String, bool>>,
    /// 授权键归一键（装载期与调用点共用一个闭包；返回 None = 解析不出来 ⇒ 未授权）。
    canonicalize: Canonicalize,
}

impl std::fmt::Debug for ModScopedWriteGate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ModScopedWriteGate")
            .field("char_grants_by_package", &self.char_grants_by_package)
            .field("array_grants_by_package", &self.array_grants_by_package)
            .finish_non_exhaustive()
    }
}

impl ModScopedWriteGate {
    /// 角色量写授权（调用点闸）：候选键逐个尝试（原文 → 数字归一键 → 各自裸变量名），任一命中即放行，
    /// 类型须与通道一致；全不命中或类型不符返回错误（`:61`）。
    pub fn authorize_character(
        &self,
        package_id: &str,
        keys: &[String],
        want_str: bool,
    ) -> Result<(), ModScopedWriteError> {
        let granted = keys.iter().find_map(|key| {
            let canonical = (self.canonicalize)(key)?;
            let table = self.char_grants_by_package.get(package_id)?;
            if let Some(g) = table.get(&canonical) {
                return Some(*g);
            }
            // 裸变量名兜底：`CFLAG:好感度` 归一后 `CFLAG:12`，取冒号前的变量名。
            let bare = canonical.split(':').next().unwrap_or(canonical.as_str());
            table.get(bare).copied()
        });
        let Some(granted) = granted else {
            return Err(ModScopedWriteError(format!(
                "角色变量写未授权：{package_id}/{}（manifest 的 character-write-grants 未声明该键（或该裸变量名）；未声明的键不可写 —— fail-closed，不静默吞写）",
                keys.first().map(String::as_str).unwrap_or("")
            )));
        };
        if granted != want_str {
            return Err(ModScopedWriteError(format!(
                "角色变量写类型不符：{package_id}/{}（character-write-grants 声明为 {}，本入口是 {} 通道；不隐式转换）",
                keys.first().map(String::as_str).unwrap_or(""),
                if granted { "STR" } else { "INT" },
                if want_str { "STR" } else { "INT" }
            )));
        }
        Ok(())
    }

    /// 数组显式下标写授权：变量名命中即放行（下标由调用点给），类型须一致（`:86`）。
    pub fn authorize_array(
        &self,
        package_id: &str,
        name: &str,
        want_str: bool,
    ) -> Result<(), ModScopedWriteError> {
        let canonical = (self.canonicalize)(name).unwrap_or_else(|| Self::canonical_key(name));
        let granted = self
            .array_grants_by_package
            .get(package_id)
            .and_then(|table| table.get(&canonical))
            .copied();
        let Some(granted) = granted else {
            return Err(ModScopedWriteError(format!(
                "数组元素写未授权：{package_id}/{name}（manifest 的 array-write-grants 未声明该变量；未声明的键不可写 —— fail-closed，不静默吞写）"
            )));
        };
        if granted != want_str {
            return Err(ModScopedWriteError(format!(
                "数组写类型不符：{package_id}/{name}（array-write-grants 声明为 {}，本入口是 {} 通道；不隐式转换）",
                if granted { "STR" } else { "INT" },
                if want_str { "STR" } else { "INT" }
            )));
        }
        Ok(())
    }

    /// 键的大写归一（trim + 大写，IGNORE CASE）（`:103`）。
    pub fn canonical_key(key: &str) -> String {
        key.trim().to_uppercase()
    }

    /// 装配相位构造点（生产唯一入口）：两张授权表 → 校验后的闸（`:115`）。
    ///
    /// `def_of` = 键 → 引擎变量定义（生产接 `VariableStore.registry::def`，大小写不敏感）；
    /// `canonicalize` 缺省 = 大写原文（台架/无语料）。校验失败返回 [`ModScopedWriteError`]。
    pub fn build(
        character_grants_by_package: HashMap<String, Vec<WriteGrantDeclaration>>,
        array_grants_by_package: HashMap<String, Vec<WriteGrantDeclaration>>,
        def_of: &dyn Fn(&str) -> Option<VarDefSnapshot>,
        canonicalize: Option<Arc<dyn Fn(&str) -> Option<String> + Send + Sync>>,
    ) -> Result<Self, ModScopedWriteError> {
        let canon: Arc<dyn Fn(&str) -> Option<String> + Send + Sync> =
            canonicalize.unwrap_or_else(|| Arc::new(|s: &str| Some(Self::canonical_key(s))));
        let char_table = Self::validate(
            character_grants_by_package,
            def_of,
            canon.as_ref(),
            Self::character_grant_rejections,
        )?;
        let array_table = Self::validate(
            array_grants_by_package,
            def_of,
            canon.as_ref(),
            Self::array_grant_rejections,
        )?;
        Ok(Self {
            char_grants_by_package: char_table,
            array_grants_by_package: array_table,
            canonicalize: canon,
        })
    }

    /// 逐包逐条校验，坏 grant 当场返回错误（首个原因即终局，不攒批、不降级）（`:131`）。
    fn validate(
        grants_by_package: HashMap<String, Vec<WriteGrantDeclaration>>,
        def_of: &dyn Fn(&str) -> Option<VarDefSnapshot>,
        canonicalize: &dyn Fn(&str) -> Option<String>,
        rejections: fn(&str, &WriteGrantDeclaration, Option<&VarDefSnapshot>) -> Option<String>,
    ) -> Result<HashMap<String, HashMap<String, bool>>, ModScopedWriteError> {
        let mut out: HashMap<String, HashMap<String, bool>> = HashMap::new();
        let mut packages: Vec<_> = grants_by_package.into_iter().collect();
        packages.sort_by(|a, b| a.0.cmp(&b.0));
        for (package_id, grants) in packages {
            if grants.is_empty() {
                continue;
            }
            let mut table = HashMap::new();
            for grant in &grants {
                // 角色键的变量部分 = 第一个冒号之前；数组键就是整名（不含冒号）。
                let var_part = grant.name.split(':').next().unwrap_or(grant.name.as_str());
                let def = def_of(var_part);
                if let Some(reason) = rejections(&package_id, grant, def.as_ref()) {
                    return Err(ModScopedWriteError(reason));
                }
                let canonical = canonicalize(&grant.name).ok_or_else(|| {
                    ModScopedWriteError(format!(
                        "{} 的关键字在本局解析不出来（CSV 名字表 / 角色名表没有它）；坏 grant 装载期整链拒",
                        grant.name
                    ))
                })?;
                table.insert(canonical, grant.is_str);
            }
            out.insert(package_id, table);
        }
        Ok(out)
    }

    /// 角色 grant 判据链（首个非 None 即拒绝原因；全部放行返回 None）（`:164`）。
    /// 不校验元素下标（关键字是否在本局 CSV/角色名表只有装载完语料才知道）。
    fn character_grant_rejections(
        package_id: &str,
        grant: &WriteGrantDeclaration,
        def: Option<&VarDefSnapshot>,
    ) -> Option<String> {
        let key = &grant.name;
        let Some(def) = def else {
            return Some(format!(
                "character-write-grants 键不存在：{package_id}/{key}（引擎变量表里没有变量「{}」；坏 grant 装载期整链拒）",
                key.split(':').next().unwrap_or(key)
            ));
        };
        if !def.is_character_data {
            return Some(format!(
                "character-write-grants 键不是角色变量：{package_id}/{key}（全局量写走 write-grants + gameState.setIntVar；坏 grant 装载期整链拒）"
            ));
        }
        if def.is_const {
            return Some(format!("character-write-grants 键是常量：{package_id}/{key}（CSV/GAMEBASE 常量与 #DIM CONST 不可写；坏 grant 装载期整链拒）"));
        }
        if def.is_forbid {
            return Some(format!("character-write-grants 键尺寸为 0：{package_id}/{key}（IsForbid 变量不可使用；坏 grant 装载期整链拒）"));
        }
        if def.is_float {
            return Some(format!("character-write-grants 键类型不符：{package_id}/{key}（引擎定义是 FLOAT，本写面只有 INT 通道；坏 grant 装载期整链拒）"));
        }
        if def.is_str_type != grant.is_str {
            return Some(format!(
                "character-write-grants 键类型不符：{package_id}/{key}（引擎定义是 {}，授权写的是 {}；本版只开 INT，不隐式转换，坏 grant 装载期整链拒）",
                if def.is_str_type { "STR" } else { "INT" },
                if grant.is_str { "STR" } else { "INT" }
            ));
        }
        None
    }

    /// 数组 grant 判据链（`:191`）。
    fn array_grant_rejections(
        package_id: &str,
        grant: &WriteGrantDeclaration,
        def: Option<&VarDefSnapshot>,
    ) -> Option<String> {
        let key = &grant.name;
        let Some(def) = def else {
            return Some(format!("array-write-grants 键不存在：{package_id}/{key}（引擎变量表里没有这个名字；坏 grant 装载期整链拒）"));
        };
        if def.is_character_data {
            return Some(format!("array-write-grants 键是角色变量：{package_id}/{key}（角色量写走 character-write-grants + characterWrite.setInt；坏 grant 装载期整链拒）"));
        }
        if !(1..=2).contains(&def.arg_count) {
            return Some(format!("array-write-grants 键不可按显式下标寻址：{package_id}/{key}（{} 个下标的变量，本写面只达 1 维 / 2 维；坏 grant 装载期整链拒）", def.arg_count));
        }
        if !def.is_savedata {
            return Some(format!("array-write-grants 键不是 SAVEDATA：{package_id}/{key}（非 SAVEDATA 数组每次读档重建，写进去下一帧就没了；坏 grant 装载期整链拒）"));
        }
        if def.is_const {
            return Some(format!("array-write-grants 键是常量：{package_id}/{key}（CSV/GAMEBASE 常量与 #DIM CONST 不可写；坏 grant 装载期整链拒）"));
        }
        if def.is_forbid {
            return Some(format!("array-write-grants 键尺寸为 0：{package_id}/{key}（IsForbid 变量不可使用；坏 grant 装载期整链拒）"));
        }
        if def.is_float {
            return Some(format!("array-write-grants 键类型不符：{package_id}/{key}（引擎定义是 FLOAT，本写面只有 INT 通道；坏 grant 装载期整链拒）"));
        }
        if def.is_str_type != grant.is_str {
            return Some(format!(
                "array-write-grants 键类型不符：{package_id}/{key}（引擎定义是 {}，授权写的是 {}；本版只开 INT，不隐式转换，坏 grant 装载期整链拒）",
                if def.is_str_type { "STR" } else { "INT" },
                if grant.is_str { "STR" } else { "INT" }
            ));
        }
        None
    }
}

/// 一个 mod 包的作用域写 facade（`ModScopedWrite.kt:229`；`CharacterWriteApi`/`ArrayWriteApi` 生产供给）。
///
/// 语义链：① 授权闸在调用点当场判（fail-fast）；② 通过后经 `submit` 排队到转移边界，落库体在 VM 线程执行。
pub struct ModScopedWrite<'a> {
    pub package_id: String,
    pub gate: &'a ModScopedWriteGate,
    /// 排队到转移边界（生产接 `RuntimeScheduler.submit`）。
    pub submit: &'a dyn Fn(Box<dyn FnOnce() + 'a>),
    /// 落库体（生产接 `StoreCharacterWriteApi` 的 `applyIntAt`）。
    pub apply_int_at: &'a dyn Fn(&str, &[i64], i64),
}

impl<'a> ModScopedWrite<'a> {
    /// 角色量写：授权键与落库寻址由同一个 `(name, indices)` 目标派生，调用方不再能
    /// 分开传「被授权的键」和「实际写的目标」。派生规则与生产包装一致：
    /// `NAME[:indices[1..]]`（`indices[0]` 是 charIndex，不进入变量键）。
    pub fn enqueue_character_int(
        &self,
        name: &str,
        indices: &[i64],
        value: i64,
    ) -> Result<(), ModScopedWriteError> {
        let key = character_grant_key(name, indices)?;
        self.gate
            .authorize_character(&self.package_id, std::slice::from_ref(&key), false)?;
        let apply = self.apply_int_at;
        let n = name.to_string();
        let idx = indices.to_vec();
        (self.submit)(Box::new(move || apply(&n, &idx, value)));
        Ok(())
    }

    /// 数组元素写：name 即变量名，indices 是显式下标（`:248`）。
    pub fn enqueue_array_int(
        &self,
        name: &str,
        indices: &[i64],
        value: i64,
    ) -> Result<(), ModScopedWriteError> {
        self.gate.authorize_array(&self.package_id, name, false)?;
        let apply = self.apply_int_at;
        let n = name.to_string();
        let idx = indices.to_vec();
        (self.submit)(Box::new(move || apply(&n, &idx, value)));
        Ok(())
    }

    /// 供 `canWrite` 用的纯查询（不排队、不改状态）：角色量（`:254`）。
    pub fn grant_character(&self, name: &str, indices: &[i64]) -> Result<(), ModScopedWriteError> {
        let key = character_grant_key(name, indices)?;
        self.gate
            .authorize_character(&self.package_id, std::slice::from_ref(&key), false)
    }

    /// 供 `canWrite` 用的纯查询：数组（`:257`）。
    pub fn grant_array(&self, name: &str) -> Result<(), ModScopedWriteError> {
        self.gate.authorize_array(&self.package_id, name, false)
    }
}

/// 从实际落库目标派生唯一授权键；空下标/带冒号的伪基础名直接拒绝。
fn character_grant_key(name: &str, indices: &[i64]) -> Result<String, ModScopedWriteError> {
    if name.trim().is_empty() || name.contains(':') {
        return Err(ModScopedWriteError(format!(
            "角色变量写目标非法：{name:?}（必须是已解析的变量基础名）"
        )));
    }
    if indices.is_empty() {
        return Err(ModScopedWriteError(format!(
            "角色变量写目标缺少 charIndex：{name}"
        )));
    }
    let mut key = ModScopedWriteGate::canonical_key(name);
    for index in &indices[1..] {
        key.push(':');
        key.push_str(&index.to_string());
    }
    Ok(key)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    fn char_grants() -> HashMap<String, Vec<WriteGrantDeclaration>> {
        let mut m = HashMap::new();
        m.insert(
            "pkg".to_string(),
            vec![
                WriteGrantDeclaration { name: "CFLAG:好感度".into(), is_str: true },
                WriteGrantDeclaration { name: "RELATION".into(), is_str: false },
            ],
        );
        m
    }

    fn array_grants() -> HashMap<String, Vec<WriteGrantDeclaration>> {
        let mut m = HashMap::new();
        m.insert("pkg".to_string(), vec![WriteGrantDeclaration { name: "MYARR".into(), is_str: false }]);
        m
    }

    /// 测试用变量定义：CFLAG/RELATION 为角色量（类型位与授权一致），MYARR 为 SAVEDATA 一维数组。
    fn test_def(name: &str) -> Option<VarDefSnapshot> {
        match name {
            "CFLAG" => Some(VarDefSnapshot {
                is_character_data: true,
                is_str_type: true,
                ..Default::default()
            }),
            "RELATION" => Some(VarDefSnapshot {
                is_character_data: true,
                is_str_type: false,
                ..Default::default()
            }),
            "MYARR" => Some(VarDefSnapshot {
                is_savedata: true,
                arg_count: 1,
                is_str_type: false,
                ..Default::default()
            }),
            _ => None,
        }
    }

    #[test]
    fn character_exact_and_bare_fallback_and_type_mismatch() {
        let gate = ModScopedWriteGate::build(char_grants(), HashMap::new(), &test_def, None).unwrap();
        // 精确 STR 授权。
        gate.authorize_character("pkg", &["CFLAG:好感度".into()], true).unwrap();
        // 裸变量名兜底：RELATION 是 INT，`RELATION:任意角色` 命中裸键。
        gate.authorize_character("pkg", &["RELATION:任意角色".into()], false).unwrap();
        // 类型不符：INT 授权走 STR 通道。
        assert!(gate.authorize_character("pkg", &["RELATION".into()], true).is_err());
        // 未声明键 fail-closed。
        assert!(gate.authorize_character("pkg", &["NOPE".into()], false).is_err());
        // 别的包看不到。
        assert!(gate.authorize_character("other", &["RELATION".into()], false).is_err());
    }

    #[test]
    fn array_grant_matches_uppercase_and_rejects_type() {
        let gate = ModScopedWriteGate::build(HashMap::new(), array_grants(), &test_def, None).unwrap();
        gate.authorize_array("pkg", "myarr", false).unwrap();
        assert!(gate.authorize_array("pkg", "MYARR", true).is_err());
        assert!(gate.authorize_array("pkg", "OTHER", false).is_err());
    }

    #[test]
    fn build_validates_bad_grants_and_canonicalize_failure() {
        // 角色 grant：变量不存在。
        let mut cg = char_grants();
        cg.insert("p2".into(), vec![WriteGrantDeclaration { name: "MISSING".into(), is_str: false }]);
        let err = ModScopedWriteGate::build(cg, HashMap::new(), &|_| None, None).unwrap_err();
        assert!(err.0.contains("键不存在"));

        // 数组 grant：非 SAVEDATA / 角色量 / 下标数非法。
        let mut ag = HashMap::new();
        ag.insert(
            "p3".into(),
            vec![WriteGrantDeclaration { name: "BADARR".into(), is_str: false }],
        );
        let defs = |name: &str| match name {
            "BADARR" => Some(VarDefSnapshot {
                is_character_data: false,
                is_const: false,
                is_forbid: false,
                is_savedata: false,
                arg_count: 1,
                is_str_type: false,
                is_float: false,
            }),
            _ => None,
        };
        let err = ModScopedWriteGate::build(HashMap::new(), ag, &defs, None).unwrap_err();
        assert!(err.0.contains("不是 SAVEDATA"));

        // canonicalize 解析失败 ⇒ 装载期拒。
        let cg2 = char_grants();
        let err = ModScopedWriteGate::build(
            cg2,
            HashMap::new(),
            &test_def,
            Some(Arc::new(|_s: &str| None)),
        )
        .unwrap_err();
        assert!(err.0.contains("解析不出来"));
    }

    #[test]
    fn facade_queues_only_after_authorization() {
        let gate = ModScopedWriteGate::build(char_grants(), array_grants(), &test_def, None).unwrap();
        let applied = Arc::new(Mutex::new(Vec::<(String, Vec<i64>, i64)>::new()));
        let applied_clone = Arc::clone(&applied);
        let submit = |job: Box<dyn FnOnce() + '_>| job();
        let apply = |name: &str, indices: &[i64], value: i64| {
            applied_clone.lock().unwrap().push((name.to_string(), indices.to_vec(), value));
        };
        let facade = ModScopedWrite {
            package_id: "pkg".into(),
            gate: &gate,
            submit: &submit,
            apply_int_at: &apply,
        };
        facade.enqueue_array_int("myarr", &[1, 2], 42).unwrap();
        assert_eq!(applied.lock().unwrap().len(), 1);
        // 未授权不排队。
        assert!(facade.enqueue_array_int("nope", &[0], 1).is_err());
        assert_eq!(applied.lock().unwrap().len(), 1);
    }

    #[test]
    fn character_authorization_is_bound_to_the_actual_write_target() {
        let mut grants = HashMap::new();
        grants.insert(
            "pkg".to_string(),
            vec![WriteGrantDeclaration { name: "RELATION".into(), is_str: false }],
        );
        let gate = ModScopedWriteGate::build(grants, HashMap::new(), &test_def, None).unwrap();
        let applied = Arc::new(Mutex::new(Vec::<(String, Vec<i64>, i64)>::new()));
        let sink = Arc::clone(&applied);
        let submit = |job: Box<dyn FnOnce() + '_>| job();
        let apply = |name: &str, indices: &[i64], value: i64| {
            sink.lock().unwrap().push((name.to_string(), indices.to_vec(), value));
        };
        let facade = ModScopedWrite {
            package_id: "pkg".into(),
            gate: &gate,
            submit: &submit,
            apply_int_at: &apply,
        };
        // 只有 RELATION 授权；实际目标 CFLAG 即使调用方撒谎也派不出授权键。
        assert!(facade.enqueue_character_int("CFLAG", &[0, 1], 7).is_err());
        assert!(facade.grant_character("CFLAG", &[0, 1]).is_err());
        assert!(facade.enqueue_character_int("RELATION", &[], 7).is_err());
        assert!(applied.lock().unwrap().is_empty());
        facade.enqueue_character_int("RELATION", &[3], 7).unwrap();
        assert_eq!(&*applied.lock().unwrap(), &[("RELATION".to_string(), vec![3], 7)]);
    }
}
