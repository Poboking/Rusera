//! XML 脚本内建 18 方法**纯求值核**（W28-L5r5 移植 `core-vm/.../fn/XmlMethods.kt`）。
//!
//! 覆盖 `registerXmlMethods` 的全部 18 条：`XML_DOCUMENT / XML_RELEASE / XML_EXIST / XML_GET /
//! XML_GET_BYNAME / XML_SET / XML_SET_BYNAME / XML_TOSTR / XML_ADDNODE / XML_ADDNODE_BYNAME /
//! XML_ADDATTRIBUTE / XML_ADDATTRIBUTE_BYNAME / XML_REMOVENODE / XML_REMOVENODE_BYNAME /
//! XML_REMOVEATTRIBUTE / XML_REMOVEATTRIBUTE_BYNAME / XML_REPLACE / XML_REPLACE_BYNAME`。
//!
//! 本模块**不依赖** exec/builtins/host/store：入参用 [`XmlArg`]（已求值的 Int/Str），
//! 出参用 [`XmlMethodResult`]（整数/文本 + XML_GET 命中文本 + inline 文档写回串）。
//! builtins 注册闭包（`&[Option<Value>]` ↔ [`XmlArg`]、store 写回、`RESULTS`/字符串数组）归 l2，
//! 见交付「需接线清单」。
//!
//! 语义锚：
//! - 第一参数解析（整数→池键十进制；字符串+BYNAME→池键；字符串+非 BYNAME→现场解析）：
//!   `XmlMethods.kt:47-55,209-227`；
//! - XML_GET 第三参结果写入与 style 1..4：`XmlMethods.kt:195-213,320-352`；
//! - XML_SET style 0/1/2：`XmlMethods.kt:358-431`；
//! - XML_ADDNODE/ATTRIBUTE method 0/1/2：`XmlMethods.kt:463-568`；
//! - XML_REMOVENODE/ATTRIBUTE：`XmlMethods.kt:590-631`；
//! - XML_REPLACE（2 参整文档替换 / 3+ 参节点替换）：`XmlMethods.kt:637-708`；
//! - 插入/替换深度闸：`XmlMethods.kt:736-790`（上限 `XmlParser.kt:42` = 512）。
//!
//! 与只读选择器 [`crate::xpath`] 的关系：本模块在其 arena 模型（[`XDocument`]/[`XNode`]/
//! [`XKind`]/[`XmlPool`]/[`select`]）上补**序列化、可变编辑与方法分发**；不另起 DOM。

use std::fmt;

use crate::xpath::{select, XDocument, XKind, XNode, XmlPool};
use crate::xml::{push_escaped_xml_attr_value, push_escaped_xml_text};

/// XML 方法求值错误（builtins 接线时转 `ErbError`/CodeEE；本核不依赖 types）。
#[derive(Debug, Clone)]
pub struct XmlMethodError(pub String);

impl fmt::Display for XmlMethodError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}
impl std::error::Error for XmlMethodError {}

fn err(msg: impl Into<String>) -> XmlMethodError {
    XmlMethodError(msg.into())
}

/// 已求值参数（l2 把 `Value::Int/Str` 映射进来；浮点首参由 l2 先转十进制文本）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum XmlArg {
    Int(i64),
    Str(String),
    /// 脚本里显式省略/空槽（`args[i]` 为 None）：与真正的空字符串区分。
    Omitted,
}

impl XmlArg {
    #[inline]
    pub fn is_omitted(&self) -> bool {
        matches!(self, XmlArg::Omitted)
    }
    /// `xmlStr`（`XmlMethods.kt:173-179`）：整数取十进制文本，字符串原样。
    pub fn as_str_coerce(&self) -> String {
        match self {
            XmlArg::Int(i) => i.to_string(),
            XmlArg::Str(s) => s.clone(),
            XmlArg::Omitted => String::new(),
        }
    }
    pub fn as_int(&self) -> i64 {
        match self {
            XmlArg::Int(i) => *i,
            XmlArg::Str(s) => s.parse::<i64>().unwrap_or(0),
            XmlArg::Omitted => 0,
        }
    }
}

/// Kotlin `e.getOrNull(i)`：越界与 `Omitted` 槽都返回 `None`。
#[inline]
fn present(args: &[XmlArg], i: usize) -> Option<&XmlArg> {
    args.get(i).filter(|a| !a.is_omitted())
}

/// 方法返回值。
#[derive(Debug, Clone, PartialEq)]
pub enum XmlValue {
    Int(i64),
    Str(String),
}

impl Default for XmlValue {
    fn default() -> Self {
        XmlValue::Int(0)
    }
}

/// 一次方法调用的纯结果。
#[derive(Debug, Clone, Default)]
pub struct XmlMethodResult {
    pub value: XmlValue,
    /// `XML_GET` 命中节点按 style 导出的文本（l2 写入字符串数组/`RESULTS`）。
    pub matched: Vec<String>,
    /// 现场解析（inline）文档被改后的 `outerXml`；池中文档为 `None`（无需写回变量）。
    pub inline_outer: Option<String>,
}

impl XmlMethodResult {
    fn int(v: i64) -> Self {
        Self { value: XmlValue::Int(v), ..Default::default() }
    }
    fn text(s: impl Into<String>) -> Self {
        Self { value: XmlValue::Str(s.into()), ..Default::default() }
    }
}

/// 每 VM 一份的 XML 方法核（持有 [`XmlPool`]；无静态全局，铁律 4）。
#[derive(Debug, Default)]
pub struct XmlMethodCore {
    pool: XmlPool,
}

impl XmlMethodCore {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn pool(&self) -> &XmlPool {
        &self.pool
    }
    pub fn pool_mut(&mut self) -> &mut XmlPool {
        &mut self.pool
    }

    /// 分发 18 个方法名；未知名返回错误（builtins 注册面应已覆盖，此为防御）。
    pub fn invoke(&mut self, name: &str, args: &[XmlArg]) -> Result<XmlMethodResult, XmlMethodError> {
        match name {
            "XML_DOCUMENT" => self.m_document(args),
            "XML_EXIST" => self.m_exist(args),
            "XML_RELEASE" => self.m_release(args),
            "XML_TOSTR" => self.m_tostr(args),
            "XML_GET" => self.m_get(args, false),
            "XML_GET_BYNAME" => self.m_get(args, true),
            "XML_SET" => self.m_set(args, false),
            "XML_SET_BYNAME" => self.m_set(args, true),
            "XML_ADDNODE" => self.m_add_node(args, false, false),
            "XML_ADDNODE_BYNAME" => self.m_add_node(args, true, false),
            "XML_ADDATTRIBUTE" => self.m_add_node(args, false, true),
            "XML_ADDATTRIBUTE_BYNAME" => self.m_add_node(args, true, true),
            "XML_REMOVENODE" => self.m_remove(args, false, false),
            "XML_REMOVENODE_BYNAME" => self.m_remove(args, true, false),
            "XML_REMOVEATTRIBUTE" => self.m_remove(args, false, true),
            "XML_REMOVEATTRIBUTE_BYNAME" => self.m_remove(args, true, true),
            "XML_REPLACE" => self.m_replace(args, false),
            "XML_REPLACE_BYNAME" => self.m_replace(args, true),
            other => Err(err(format!("XML 方法核未覆盖：{other}"))),
        }
    }
}

// ---------------------------------------------------------------------------
// 错误文案（XmlMethods.kt:251-266）
// ---------------------------------------------------------------------------

/// XML_GET 家族的官方前缀名（`XmlMethods.kt:249`）。
pub const XML_GET_MSG_NAME: &str = "XML_GET";

/// 解析错误文案：XML_GET 家族走官方 `XML_GET函数:"{text}"的解析错误:{cause}`。
pub fn parse_error_message(msg_name: &str, text: &str, cause: &str) -> String {
    if msg_name == XML_GET_MSG_NAME {
        format!("XML_GET函数:\"{text}\"的解析错误:{cause}")
    } else {
        format!("{msg_name}函数:\"{text}\"解析错误:{cause}")
    }
}

/// XPath 错误文案（`XmlMethods.kt:258-266`）。
pub fn path_error_message(fn_name: &str, path: &str, cause: &str) -> String {
    if fn_name == XML_GET_MSG_NAME {
        format!("XML_GET函数:XPath\"{path}\"的解析错误:{cause}")
    } else {
        format!("{fn_name}函数:XPath\"{path}\"解析错误:{cause}")
    }
}

// ---------------------------------------------------------------------------
// 节点序列化 / 文本导出（XmlNode.kt outerXml/innerXml/innerText/name/value）
// ---------------------------------------------------------------------------

/// 节点 outerXml（文档节点 = 全部子节点拼接）。
pub fn outer_xml(doc: &XDocument, idx: usize) -> String {
    let mut out = String::new();
    write_serialized_node(doc, idx, &mut out);
    out
}

/// 节点 innerXml（全部子节点序列化拼接）。
pub fn inner_xml(doc: &XDocument, idx: usize) -> String {
    let mut out = String::new();
    if let XKind::Element { .. } | XKind::Document = &doc.nodes[idx].kind {
        for c in &doc.nodes[idx].children {
            write_serialized_node(doc, *c, &mut out);
        }
    }
    out
}

/// 节点 innerText（递归收集元素下 Text/CData；`XmlMethods.kt:347` style 1）。
pub fn inner_text(doc: &XDocument, idx: usize) -> String {
    crate::xpath::inner_text(doc, idx)
}

/// .NET `XmlNode.Name`（`XmlMethods.kt:350` style 4）。
pub fn node_name(doc: &XDocument, idx: usize) -> String {
    match &doc.nodes[idx].kind {
        XKind::Element { name, .. } | XKind::Attribute { name, .. } => name.clone(),
        XKind::Text(_) => "#text".into(),
        XKind::CData(_) => "#cdata-section".into(),
        XKind::Comment(_) => "#comment".into(),
        XKind::ProcessingInstruction { name, .. } => name.clone(),
        XKind::Document => "#document".into(),
    }
}

/// .NET `XmlNode.Value`（style 0；元素/文档为空串）。
pub fn node_value(doc: &XDocument, idx: usize) -> String {
    match &doc.nodes[idx].kind {
        XKind::Attribute { value, .. }
        | XKind::Text(value)
        | XKind::CData(value)
        | XKind::Comment(value)
        | XKind::ProcessingInstruction { data: value, .. } => value.clone(),
        _ => String::new(),
    }
}

/// `OutPutNode`（`XmlMethods.kt:346-352`）：style 1=InnerText、2=InnerXml、3=OuterXml、
/// 4=Name，其余（含 0/越界）=Value。style 从 1 开始，0 取 Value。
pub fn node_text(doc: &XDocument, idx: usize, style: i64) -> String {
    match style {
        1 => inner_text(doc, idx),
        2 => inner_xml(doc, idx),
        3 => outer_xml(doc, idx),
        4 => node_name(doc, idx),
        _ => node_value(doc, idx),
    }
}

fn write_serialized_node(doc: &XDocument, idx: usize, out: &mut String) {
    let node = &doc.nodes[idx];
    match &node.kind {
        XKind::Document => {
            for c in &node.children {
                write_serialized_node(doc, *c, out);
            }
        }
        XKind::Element { name, attrs, .. } => {
            out.push('<');
            out.push_str(name);
            for a in attrs {
                if let XKind::Attribute { name: an, value } = &doc.nodes[*a].kind {
                    out.push(' ');
                    out.push_str(an);
                    out.push_str("=\"");
                    push_escaped_xml_attr_value(value, out);
                    out.push('"');
                }
            }
            if node.children.is_empty() {
                out.push_str("/>");
            } else {
                out.push('>');
                for c in &node.children {
                    write_serialized_node(doc, *c, out);
                }
                out.push_str("</");
                out.push_str(name);
                out.push('>');
            }
        }
        XKind::Attribute { name, value } => {
            out.push_str(name);
            out.push_str("=\"");
            push_escaped_xml_attr_value(value, out);
            out.push('"');
        }
        XKind::Text(t) => push_escaped_xml_text(t, out),
        XKind::CData(t) => {
            out.push_str("<![CDATA[");
            out.push_str(t);
            out.push_str("]]>");
        }
        XKind::Comment(t) => {
            out.push_str("<!--");
            out.push_str(t);
            out.push_str("-->");
        }
        XKind::ProcessingInstruction { name, data } => {
            out.push_str("<?");
            out.push_str(name);
            out.push(' ');
            out.push_str(data);
            out.push_str("?>");
        }
    }
}

// ---------------------------------------------------------------------------
// 文档来源解析（XmlMethods.kt:196-227）
// ---------------------------------------------------------------------------

/// 解析第一参数的结果：池键（Pooled）或现场解析文档（Inline）。
#[derive(Debug)]
enum DocSource {
    Pooled(String),
    Inline(XDocument),
}

impl XmlMethodCore {
    /// 通用来源解析（REPLACE 2 参整文档形态由 `replace_whole` 放开）。
    fn resolve_source(
        &self,
        first: &XmlArg,
        by_name: bool,
        msg_name: &str,
        arg_count: usize,
        replace_whole: bool,
    ) -> Result<DocSource, XmlMethodError> {
        match first {
            // 整数表达式 → 键 = 十进制文本，恒查池（XmlMethods.kt:217-219）。
            XmlArg::Int(i) => Ok(DocSource::Pooled(i.to_string())),
            XmlArg::Omitted => Err(err(format!("函数 {msg_name} 的第 1 个参数缺失"))),
            XmlArg::Str(text) => {
                if by_name {
                    Ok(DocSource::Pooled(text.clone()))
                } else if replace_whole && arg_count == 2 {
                    // XML_REPLACE 2 参 = 整文档替换，字符串首参是池键（XmlMethods.kt:647,650-654）。
                    Ok(DocSource::Pooled(text.clone()))
                } else {
                    Ok(DocSource::Inline(parse_inline(text, msg_name)?))
                }
            }
        }
    }

    /// 只读访问文档；池缺失返回 `None`（调用方按原版返回 -1）。
    fn with_read_doc<F>(&self, source: &DocSource, f: F) -> Result<XmlMethodResult, XmlMethodError>
    where
        F: FnOnce(&XDocument) -> Result<XmlMethodResult, XmlMethodError>,
    {
        match source {
            DocSource::Pooled(key) => match self.pool.get(key) {
                Some(doc) => f(doc),
                None => Ok(XmlMethodResult::int(-1)),
            },
            DocSource::Inline(doc) => f(doc),
        }
    }

    /// 写侧访问：池文档可变编辑；inline 文档编辑后回传 outerXml。
    fn with_write_doc<F>(
        &mut self,
        source: DocSource,
        f: F,
    ) -> Result<XmlMethodResult, XmlMethodError>
    where
        F: FnOnce(&mut XDocument) -> Result<XmlMethodResult, XmlMethodError>,
    {
        match source {
            DocSource::Pooled(key) => match self.pool.get_mut(&key) {
                Some(doc) => {
                    let result = f(doc)?;
                    doc.compact();
                    Ok(result)
                }
                None => Ok(XmlMethodResult::int(-1)),
            },
            DocSource::Inline(mut doc) => {
                let mut result = f(&mut doc)?;
                doc.compact();
                result.inline_outer = Some(outer_xml(&doc, doc.doc));
                Ok(result)
            }
        }
    }
}

fn parse_inline(text: &str, msg_name: &str) -> Result<XDocument, XmlMethodError> {
    XDocument::parse(text).map_err(|cause| err(parse_error_message(msg_name, text, &cause)))
}

fn select_nodes(
    doc: &XDocument,
    path: &str,
    fn_name: &str,
) -> Result<Vec<usize>, XmlMethodError> {
    select(doc, path).map_err(|e: crate::xpath::XmlPathError| {
        err(path_error_message(fn_name, path, &e.0))
    })
}

// ---------------------------------------------------------------------------
// 池生命周期（XmlMethods.kt:113-130）
// ---------------------------------------------------------------------------

impl XmlMethodCore {
    /// XML_DOCUMENT：已存在返 0 不解析；空/全空白文本建空文档；成功 1（`:113-123`）。
    fn m_document(&mut self, args: &[XmlArg]) -> Result<XmlMethodResult, XmlMethodError> {
        let key = present(args, 0)
            .ok_or_else(|| err("函数 XML_DOCUMENT 的第 1 个参数缺失"))?
            .as_str_coerce();
        if self.pool.contains(&key) {
            return Ok(XmlMethodResult::int(0));
        }
        let text = args
            .get(1)
            .map(|a| a.as_str_coerce())
            .unwrap_or_default();
        let doc = if text.trim().is_empty() {
            XDocument::empty()
        } else {
            parse_inline(&text, XML_GET_MSG_NAME)?
        };
        self.pool.create(key, doc);
        Ok(XmlMethodResult::int(1))
    }

    /// XML_EXIST：存在 1 / 不存在 0（`:125`）。
    fn m_exist(&self, args: &[XmlArg]) -> Result<XmlMethodResult, XmlMethodError> {
        let key = present(args, 0)
            .ok_or_else(|| err("函数 XML_EXIST 的第 1 个参数缺失"))?
            .as_str_coerce();
        Ok(XmlMethodResult::int(if self.pool.contains(&key) { 1 } else { 0 }))
    }

    /// XML_RELEASE：不存在 0 / 删除成功 1（`:127`）。
    fn m_release(&mut self, args: &[XmlArg]) -> Result<XmlMethodResult, XmlMethodError> {
        let key = present(args, 0)
            .ok_or_else(|| err("函数 XML_RELEASE 的第 1 个参数缺失"))?
            .as_str_coerce();
        Ok(XmlMethodResult::int(if self.pool.release(&key) { 1 } else { 0 }))
    }

    /// XML_TOSTR：缺失文档返回空串（`:130`），不是错误。
    fn m_tostr(&self, args: &[XmlArg]) -> Result<XmlMethodResult, XmlMethodError> {
        let key = present(args, 0)
            .ok_or_else(|| err("函数 XML_TOSTR 的第 1 个参数缺失"))?
            .as_str_coerce();
        let text = self
            .pool
            .get(&key)
            .map(|d| outer_xml(d, d.doc))
            .unwrap_or_default();
        Ok(XmlMethodResult::text(text))
    }
}

// ---------------------------------------------------------------------------
// XML_GET（XmlMethods.kt:305-352）
// ---------------------------------------------------------------------------

impl XmlMethodCore {
    fn m_get(&self, args: &[XmlArg], by_name: bool) -> Result<XmlMethodResult, XmlMethodError> {
        let fn_name = if by_name { "XML_GET_BYNAME" } else { "XML_GET" };
        let first = present(args, 0)
            .ok_or_else(|| err(format!("函数 {fn_name} 的第 1 个参数缺失")))?;
        let source = self.resolve_source(first, by_name, XML_GET_MSG_NAME, args.len(), false)?;
        let path = present(args, 1)
            .ok_or_else(|| err(format!("函数 {fn_name} 的第 2 个参数缺失")))?
            .as_str_coerce();
        let style = if args.len() == 4 {
            args[3].as_int()
        } else {
            0
        };
        self.with_read_doc(&source, |doc| {
            let nodes = select_nodes(doc, &path, XML_GET_MSG_NAME)?;
            let matched = nodes.iter().map(|n| node_text(doc, *n, style)).collect();
            Ok(XmlMethodResult { value: XmlValue::Int(nodes.len() as i64), matched, inline_outer: None })
        })
    }
}

// ---------------------------------------------------------------------------
// XML_SET（XmlMethods.kt:358-457）
// ---------------------------------------------------------------------------

impl XmlMethodCore {
    fn m_set(&mut self, args: &[XmlArg], by_name: bool) -> Result<XmlMethodResult, XmlMethodError> {
        let fn_name = if by_name { "XML_SET_BYNAME" } else { "XML_SET" };
        let first = present(args, 0)
            .ok_or_else(|| err(format!("函数 {fn_name} 的第 1 个参数缺失")))?;
        let source = self.resolve_source(first, by_name, fn_name, args.len(), false)?;
        let path = present(args, 1)
            .ok_or_else(|| err(format!("函数 {fn_name} 的第 2 个参数缺失")))?
            .as_str_coerce();
        let text = present(args, 2)
            .ok_or_else(|| err(format!("函数 {fn_name} 的第 3 个参数缺失")))?
            .as_str_coerce();
        let apply_all = args.len() >= 4 && args[3].as_int() != 0;
        let mut style = if args.len() == 5 { args[4].as_int() } else { 0 };
        if style > 2 || style < 0 {
            style = 0;
        }
        self.with_write_doc(source, |doc| {
            let nodes = select_nodes(doc, &path, fn_name)?;
            if nodes.is_empty() {
                return Ok(XmlMethodResult::int(0));
            }
            // `XmlMethods.kt:368-376`：多命中且 applyAll 为假时**一个也不改**，只把命中数
            // 返回给脚本；单命中无论 applyAll 与否都改唯一节点。
            if nodes.len() != 1 && !apply_all {
                return Ok(XmlMethodResult::int(nodes.len() as i64));
            }
            // 任一节点写入失败时整次调用不改变原文档；候选文档承担全部部分修改。
            let mut candidate = doc.clone();
            for n in &nodes {
                set_node(&mut candidate, *n, &text, style, fn_name)?;
            }
            *doc = candidate;
            Ok(XmlMethodResult::int(nodes.len() as i64))
        })
    }
}

/// `SetNode`（`XmlMethods.kt:388-431`）。
fn set_node(
    doc: &mut XDocument,
    idx: usize,
    text: &str,
    style: i64,
    fn_name: &str,
) -> Result<(), XmlMethodError> {
    let kind = &doc.nodes[idx].kind;
    let is_element = matches!(kind, XKind::Element { .. });
    let is_attribute = matches!(kind, XKind::Attribute { .. });
    let is_simple = matches!(
        kind,
        XKind::Text(_)
            | XKind::CData(_)
            | XKind::Comment(_)
            | XKind::ProcessingInstruction { .. }
    );
    match style {
        1 => {
            if is_element {
                replace_element_with_text(doc, idx, text);
            } else if is_attribute {
                set_attr_value(doc, idx, text);
            } else if is_simple {
                set_simple_value(doc, idx, text);
            } else {
                return Err(xml_set_value_error(doc, idx, fn_name));
            }
        }
        2 => {
            if is_element {
                let kids = parse_fragment_into(text, doc, fn_name)?;
                guard_child_depth(doc, idx, &kids, fn_name)?;
                for k in &kids {
                    doc.nodes[*k].parent = Some(idx);
                }
                doc.nodes[idx].children = kids;
                doc.reindex();
            } else if is_attribute {
                set_attr_value(doc, idx, text);
            } else {
                return Err(err(format!(
                    "{fn_name}函数:不能给节点类型 '{}' 设置 InnerXml（原版 InvalidOperationException）",
                    node_name(doc, idx)
                )))
            }
        }
        _ => {
            if is_attribute {
                set_attr_value(doc, idx, text);
            } else if is_simple {
                set_simple_value(doc, idx, text);
            } else {
                return Err(xml_set_value_error(doc, idx, fn_name));
            }
        }
    }
    Ok(())
}

fn xml_set_value_error(doc: &XDocument, idx: usize, fn_name: &str) -> XmlMethodError {
    err(format!(
        "{fn_name}函数:不能给节点类型 '{}' 赋值（原版 InvalidOperationException）",
        node_name(doc, idx)
    ))
}

fn set_attr_value(doc: &mut XDocument, idx: usize, value: &str) {
    if let XKind::Attribute { value: v, .. } = &mut doc.nodes[idx].kind {
        *v = value.to_string();
    }
}

fn set_simple_value(doc: &mut XDocument, idx: usize, value: &str) {
    match &mut doc.nodes[idx].kind {
        XKind::Text(v) | XKind::CData(v) | XKind::Comment(v) => *v = value.to_string(),
        XKind::ProcessingInstruction { data, .. } => *data = value.to_string(),
        _ => {}
    }
}

/// 元素 InnerText 赋值：保留一个空 Text 子节点（`.NET` 对空串也建文本节点，`XmlMethods.kt:391-396`）。
fn replace_element_with_text(doc: &mut XDocument, el: usize, text: &str) {
    let tid = doc.nodes.len();
    doc.nodes.push(XNode {
        kind: XKind::Text(text.to_string()),
        parent: Some(el),
        children: Vec::new(),
    });
    doc.nodes[el].children = vec![tid];
    doc.reindex();
}

/// 把片段文本解析进目标文档 arena（SET style=2 多节点 InnerXml）。
fn parse_fragment_into(text: &str, dst: &mut XDocument, fn_name: &str) -> Result<Vec<usize>, XmlMethodError> {
    let wrapped = format!("<__xml_frag__>{text}</__xml_frag__>");
    let frag = XDocument::parse(&wrapped)
        .map_err(|cause| err(parse_error_message(fn_name, text, &cause)))?;
    let wrapper = frag
        .root
        .ok_or_else(|| err(format!("{fn_name}函数:片段没有根元素")))?;
    let mut out = Vec::new();
    for c in &frag.nodes[wrapper].children {
        out.push(clone_node_into(&frag, *c, dst, None));
    }
    Ok(out)
}

/// 跨文档深拷贝节点（含属性），父指针重映射到 `new_parent`。
fn clone_node_into(src: &XDocument, src_idx: usize, dst: &mut XDocument, new_parent: Option<usize>) -> usize {
    let src_node = &src.nodes[src_idx];
    let new_idx = dst.nodes.len();
    dst.nodes.push(XNode {
        kind: src_node.kind.clone(),
        parent: new_parent,
        children: Vec::new(),
    });
    if let XKind::Element { attrs, .. } = &src_node.kind {
        let mut new_attrs = Vec::new();
        for a in attrs {
            new_attrs.push(clone_node_into(src, *a, dst, Some(new_idx)));
        }
        if let XKind::Element { attrs: da, .. } = &mut dst.nodes[new_idx].kind {
            *da = new_attrs;
        }
    }
    for c in &src_node.children {
        let cid = clone_node_into(src, *c, dst, Some(new_idx));
        dst.nodes[new_idx].children.push(cid);
    }
    new_idx
}

// ---------------------------------------------------------------------------
// XML_ADDNODE / XML_ADDATTRIBUTE（XmlMethods.kt:463-568）
// ---------------------------------------------------------------------------

impl XmlMethodCore {
    fn m_add_node(
        &mut self,
        args: &[XmlArg],
        by_name: bool,
        attribute: bool,
    ) -> Result<XmlMethodResult, XmlMethodError> {
        let fn_name = match (attribute, by_name) {
            (true, true) => "XML_ADDATTRIBUTE_BYNAME",
            (true, false) => "XML_ADDATTRIBUTE",
            (false, true) => "XML_ADDNODE_BYNAME",
            (false, false) => "XML_ADDNODE",
        };
        let first = present(args, 0)
            .ok_or_else(|| err(format!("函数 {fn_name} 的第 1 个参数缺失")))?;
        let source = self.resolve_source(first, by_name, fn_name, args.len(), false)?;
        let path = present(args, 1)
            .ok_or_else(|| err(format!("函数 {fn_name} 的第 2 个参数缺失")))?
            .as_str_coerce();
        let method_index = if attribute { 5 } else { 4 };
        let mut method = if args.len() >= method_index {
            args[method_index - 1].as_int() as i32
        } else {
            0
        };
        if method > 2 || method < 0 {
            method = 0;
        }
        let apply_all_index = if attribute { 6 } else { 5 };
        let apply_all = args.len() == apply_all_index && args[apply_all_index - 1].as_int() != 0;

        self.with_write_doc(source, |doc| {
            let nodes = select_nodes(doc, &path, fn_name)?;
            if nodes.is_empty() {
                return Ok(XmlMethodResult::int(0));
            }
            // 模板：属性 = 单个 Attribute 节点；节点 = 解析片段的根元素（每次插入深拷贝）。
            let attr_template: Option<XNode> = if attribute {
                let name = present(args, 2)
                    .ok_or_else(|| err(format!("函数 {fn_name} 的第 3 个参数缺失")))?
                    .as_str_coerce();
                let value = args.get(3).map(|a| a.as_str_coerce()).unwrap_or_default();
                Some(XNode {
                    kind: XKind::Attribute { name, value },
                    parent: None,
                    children: Vec::new(),
                })
            } else {
                None
            };
            let elem_template: Option<XDocument> = if !attribute {
                let frag_text = present(args, 2)
                    .ok_or_else(|| err(format!("函数 {fn_name} 的第 3 个参数缺失")))?
                    .as_str_coerce();
                let frag = XDocument::parse(&frag_text)
                    .map_err(|cause| err(parse_error_message(fn_name, &frag_text, &cause)))?;
                if frag.root.is_none() {
                    return Err(err(format!("{fn_name}函数:第 3 个参数不是 XML 元素")));
                }
                Some(frag)
            } else {
                None
            };

            let targets: Vec<usize> = if nodes.len() != 1 {
                if apply_all {
                    nodes.clone()
                } else {
                    vec![nodes[0]]
                }
            } else {
                nodes.clone()
            };

            let mut candidate = doc.clone();
            for target in targets {
                let child_id = if attribute {
                    let tpl = attr_template.as_ref().unwrap().clone();
                    let id = candidate.nodes.len();
                    candidate.nodes.push(tpl);
                    id
                } else {
                    let frag = elem_template.as_ref().unwrap();
                    let root = frag.root.unwrap();
                    clone_node_into(frag, root, &mut candidate, None)
                };
                let ok = insert_node(&mut candidate, target, child_id, method, attribute, fn_name)?;
                if !ok && method > 0 {
                    return Ok(XmlMethodResult::int(0));
                }
            }
            candidate.reindex();
            *doc = candidate;
            Ok(XmlMethodResult::int(nodes.len() as i64))
        })
    }
}

/// `Insert`（`XmlMethods.kt:513-568`）。返回 false = 无父/目标类型不符（method>0 时上层转 0）。
fn insert_node(
    doc: &mut XDocument,
    target: usize,
    child: usize,
    method: i32,
    attribute: bool,
    fn_name: &str,
) -> Result<bool, XmlMethodError> {
    if !attribute {
        guard_insert_depth(doc, target, child, method, fn_name)?;
        return match method {
            0 => match &doc.nodes[target].kind {
                XKind::Element { .. } => {
                    doc.nodes[child].parent = Some(target);
                    doc.nodes[target].children.push(child);
                    Ok(true)
                }
                XKind::Document => Err(xml_second_root_error(fn_name)),
                _ => Err(err(format!("{fn_name}函数:目标节点不能包含子节点"))),
            },
            1 => insert_relative(doc, target, child, true, fn_name),
            _ => insert_relative(doc, target, child, false, fn_name),
        };
    }
    // 属性插入。
    if !matches!(&doc.nodes[child].kind, XKind::Attribute { .. }) {
        return Ok(false);
    }
    if method > 0 && !matches!(&doc.nodes[target].kind, XKind::Attribute { .. }) {
        return Ok(false);
    }
    let attr_name = match &doc.nodes[child].kind {
        XKind::Attribute { name, .. } => name.clone(),
        _ => unreachable!(),
    };
    match method {
        0 => {
            let is_element = matches!(&doc.nodes[target].kind, XKind::Element { .. });
            if !is_element {
                return Err(err(format!("{fn_name}函数:目标节点不是元素，不能追加属性")));
            }
            let duplicate = match &doc.nodes[target].kind {
                XKind::Element { attrs, .. } => attrs
                    .iter()
                    .any(|a| matches!(&doc.nodes[*a].kind, XKind::Attribute { name: n, .. } if n == &attr_name)),
                _ => false,
            };
            if duplicate {
                return Err(err(format!("{fn_name}函数:属性 {attr_name} 已存在")));
            }
            doc.nodes[child].parent = Some(target);
            if let XKind::Element { attrs, .. } = &mut doc.nodes[target].kind {
                attrs.push(child);
            }
            Ok(true)
        }
        1 | 2 => {
            let owner = match doc.nodes[target].parent {
                Some(p) if matches!(&doc.nodes[p].kind, XKind::Element { .. }) => p,
                _ => return Ok(false),
            };
            let duplicate = match &doc.nodes[owner].kind {
                XKind::Element { attrs, .. } => attrs
                    .iter()
                    .any(|a| matches!(&doc.nodes[*a].kind, XKind::Attribute { name: n, .. } if n == &attr_name)),
                _ => false,
            };
            if duplicate {
                return Err(err(format!("{fn_name}函数:属性 {attr_name} 已存在")));
            }
            let pos = match &doc.nodes[owner].kind {
                XKind::Element { attrs, .. } => attrs.iter().position(|a| *a == target),
                _ => None,
            };
            let Some(pos) = pos else { return Ok(false) };
            doc.nodes[child].parent = Some(owner);
            if let XKind::Element { attrs, .. } = &mut doc.nodes[owner].kind {
                if method == 1 {
                    attrs.insert(pos, child);
                } else {
                    attrs.insert(pos + 1, child);
                }
            }
            Ok(true)
        }
        _ => Ok(false),
    }
}

fn insert_relative(
    doc: &mut XDocument,
    target: usize,
    child: usize,
    before: bool,
    fn_name: &str,
) -> Result<bool, XmlMethodError> {
    let Some(parent) = doc.nodes[target].parent else { return Ok(false) };
    match &doc.nodes[parent].kind {
        XKind::Element { .. } | XKind::Document => {
            let pos = doc.nodes[parent].children.iter().position(|c| *c == target);
            let Some(pos) = pos else { return Ok(false) };
            doc.nodes[child].parent = Some(parent);
            if before {
                doc.nodes[parent].children.insert(pos, child);
            } else {
                doc.nodes[parent].children.insert(pos + 1, child);
            }
            Ok(true)
        }
        _ => Err(xml_second_root_error(fn_name)),
    }
}

fn xml_second_root_error(fn_name: &str) -> XmlMethodError {
    err(format!(
        "{fn_name}函数:不能在文档节点下插入第二个根元素（原版 InvalidOperationException: This document already has a 'DocumentElement' node.）"
    ))
}

// ---------------------------------------------------------------------------
// XML_REMOVENODE / XML_REMOVEATTRIBUTE（XmlMethods.kt:590-631）
// ---------------------------------------------------------------------------

impl XmlMethodCore {
    fn m_remove(
        &mut self,
        args: &[XmlArg],
        by_name: bool,
        attribute: bool,
    ) -> Result<XmlMethodResult, XmlMethodError> {
        let fn_name = match (attribute, by_name) {
            (true, true) => "XML_REMOVEATTRIBUTE_BYNAME",
            (true, false) => "XML_REMOVEATTRIBUTE",
            (false, true) => "XML_REMOVENODE_BYNAME",
            (false, false) => "XML_REMOVENODE",
        };
        let first = present(args, 0)
            .ok_or_else(|| err(format!("函数 {fn_name} 的第 1 个参数缺失")))?;
        let source = self.resolve_source(first, by_name, fn_name, args.len(), false)?;
        let path = present(args, 1)
            .ok_or_else(|| err(format!("函数 {fn_name} 的第 2 个参数缺失")))?
            .as_str_coerce();
        let apply_all = args.len() == 3 && args[2].as_int() != 0;
        self.with_write_doc(source, |doc| {
            let nodes = select_nodes(doc, &path, fn_name)?;
            if nodes.is_empty() {
                return Ok(XmlMethodResult::int(0));
            }
            let targets: Vec<usize> = if nodes.len() != 1 {
                if apply_all {
                    nodes.clone()
                } else {
                    vec![nodes[0]]
                }
            } else {
                nodes.clone()
            };
            let mut candidate = doc.clone();
            for n in targets {
                let ok = remove_node(&mut candidate, n, attribute, fn_name)?;
                if !ok {
                    return Ok(XmlMethodResult::int(0));
                }
            }
            candidate.reindex();
            *doc = candidate;
            Ok(XmlMethodResult::int(nodes.len() as i64))
        })
    }
}

fn remove_node(doc: &mut XDocument, node: usize, attribute: bool, fn_name: &str) -> Result<bool, XmlMethodError> {
    if attribute {
        if !matches!(&doc.nodes[node].kind, XKind::Attribute { .. }) {
            return Ok(false);
        }
        let owner = match doc.nodes[node].parent {
            Some(p) if matches!(&doc.nodes[p].kind, XKind::Element { .. }) => p,
            _ => return Ok(false),
        };
        if let XKind::Element { attrs, .. } = &mut doc.nodes[owner].kind {
            attrs.retain(|a| *a != node);
        }
        doc.nodes[node].parent = None;
        return Ok(true);
    }
    if matches!(&doc.nodes[node].kind, XKind::Attribute { .. }) {
        return Err(err(format!(
            "{fn_name}函数:不能用 XML_REMOVENODE 删除属性节点（原版 ArgumentException）"
        )));
    }
    let Some(parent) = doc.nodes[node].parent else { return Ok(false) };
    match &doc.nodes[parent].kind {
        XKind::Element { .. } | XKind::Document => {
            doc.nodes[parent].children.retain(|c| *c != node);
            doc.nodes[node].parent = None;
            Ok(true)
        }
        _ => Ok(false),
    }
}

// ---------------------------------------------------------------------------
// XML_REPLACE（XmlMethods.kt:637-708）
// ---------------------------------------------------------------------------

impl XmlMethodCore {
    fn m_replace(&mut self, args: &[XmlArg], by_name: bool) -> Result<XmlMethodResult, XmlMethodError> {
        let fn_name = if by_name { "XML_REPLACE_BYNAME" } else { "XML_REPLACE" };
        // 新片段：3 参及以上取第 3 参（下标 2），2 参形态取第 2 参（下标 1）（`:639-640`）。
        let new_text = if args.len() > 2 {
            present(args, 2)
        } else {
            present(args, 1)
        }
        .ok_or_else(|| err(format!("函数 {fn_name} 缺少新片段参数")))?
        .as_str_coerce();
        // 原版先解析新片段再取文档（`:641-642`），解析错误优先于 -1。
        let new_doc = XDocument::parse(&new_text)
            .map_err(|cause| err(parse_error_message(fn_name, &new_text, &cause)))?;
        let first = present(args, 0)
            .ok_or_else(|| err(format!("函数 {fn_name} 的第 1 个参数缺失")))?;

        // 2 参整文档替换 / 整数首参 / BYNAME 字符串首参 → 池。
        let pooled = match first {
            XmlArg::Int(i) => Some(i.to_string()),
            XmlArg::Str(s) if by_name || args.len() == 2 => Some(s.clone()),
            XmlArg::Str(_) => None,
            XmlArg::Omitted => return Err(err(format!("函数 {fn_name} 的第 1 个参数缺失"))),
        };
        if let Some(key) = pooled {
            if args.len() == 2 {
                // 整文档替换（`:650-654`）。
                self.pool.put(key, new_doc);
                return Ok(XmlMethodResult::int(1));
            }
            let Some(doc) = self.pool.get_mut(&key) else {
                return Ok(XmlMethodResult::int(-1));
            };
            return Self::replace_nodes(doc, args, &new_doc, fn_name);
        }
        // 非 BYNAME 字符串 + 3+ 参：现场解析首参文档。
        let XmlArg::Str(text) = first else {
            return Ok(XmlMethodResult::int(-1));
        };
        let mut doc = parse_inline(text, fn_name)?;
        let result = Self::replace_nodes(&mut doc, args, &new_doc, fn_name)?;
        let mut result = result;
        result.inline_outer = Some(outer_xml(&doc, doc.doc));
        Ok(result)
    }

    /// 节点级替换（池/inline 共用；自由函数避免与池可变借用冲突）。
    fn replace_nodes(
        doc: &mut XDocument,
        args: &[XmlArg],
        new_doc: &XDocument,
        fn_name: &str,
    ) -> Result<XmlMethodResult, XmlMethodError> {
        let path = present(args, 1)
            .ok_or_else(|| err(format!("函数 {fn_name} 的第 2 个参数缺失")))?
            .as_str_coerce();
        let nodes = select_nodes(doc, &path, fn_name)?;
        if nodes.is_empty() {
            return Ok(XmlMethodResult::int(0));
        }
        let root = new_doc
            .root
            .ok_or_else(|| err(format!("{fn_name}函数:第 3 个参数不是 XML 元素")))?;
        let apply_all = args.len() >= 4 && args[3].as_int() != 0;
        let targets: Vec<usize> = if nodes.len() != 1 {
            if apply_all {
                nodes.clone()
            } else {
                vec![nodes[0]]
            }
        } else {
            nodes.clone()
        };
        let mut candidate = doc.clone();
        for target in targets {
            let new_id = clone_node_into(new_doc, root, &mut candidate, None);
            let ok = replace_node(&mut candidate, target, new_id, fn_name)?;
            if !ok {
                return Ok(XmlMethodResult::int(0));
            }
        }
        candidate.reindex();
        *doc = candidate;
        doc.compact();
        Ok(XmlMethodResult::int(nodes.len() as i64))
    }
}

fn replace_node(doc: &mut XDocument, node: usize, new_node: usize, fn_name: &str) -> Result<bool, XmlMethodError> {
    if matches!(&doc.nodes[node].kind, XKind::Attribute { .. }) {
        return Err(err(format!(
            "{fn_name}函数:不能替换属性节点（原版 ArgumentException）"
        )));
    }
    guard_replace_depth(doc, node, new_node, fn_name)?;
    let Some(parent) = doc.nodes[node].parent else { return Ok(false) };
    let pos = doc.nodes[parent].children.iter().position(|c| *c == node);
    let Some(pos) = pos else { return Ok(false) };
    doc.nodes[new_node].parent = Some(parent);
    doc.nodes[parent].children[pos] = new_node;
    doc.nodes[node].parent = None;
    Ok(true)
}

// ---------------------------------------------------------------------------
// 深度闸（XmlMethods.kt:736-790；上限 XmlParser.kt:42 = 512）
// ---------------------------------------------------------------------------

const MAX_ELEMENT_DEPTH: usize = crate::xpath::MAX_ELEMENT_DEPTH;

fn element_depth(doc: &XDocument, idx: usize) -> usize {
    let mut depth = 0;
    let mut p = doc.nodes[idx].parent;
    while let Some(cur) = p {
        if matches!(&doc.nodes[cur].kind, XKind::Element { .. }) {
            depth += 1;
        }
        p = doc.nodes[cur].parent;
    }
    depth
}

fn subtree_element_depth(doc: &XDocument, root: usize) -> usize {
    let mut max = 0usize;
    let mut stack = vec![(root, 0usize)];
    while let Some((idx, depth)) = stack.pop() {
        if !matches!(&doc.nodes[idx].kind, XKind::Element { .. }) {
            continue;
        }
        if depth > max {
            max = depth;
        }
        for c in &doc.nodes[idx].children {
            stack.push((*c, depth + 1));
        }
    }
    max
}

fn depth_error(fn_name: &str) -> XmlMethodError {
    err(format!(
        "{fn_name}函数:XML 元素嵌套超过 {MAX_ELEMENT_DEPTH} 层，序列化时会栈溢出（原版同样崩溃，本实现中止脚本）"
    ))
}

fn guard_insert_depth(
    doc: &XDocument,
    target: usize,
    child: usize,
    method: i32,
    fn_name: &str,
) -> Result<(), XmlMethodError> {
    if !matches!(&doc.nodes[child].kind, XKind::Element { .. }) {
        return Ok(());
    }
    let container = if method == 0 {
        target
    } else {
        doc.nodes[target].parent.unwrap_or(target)
    };
    let base = if matches!(&doc.nodes[container].kind, XKind::Element { .. }) {
        element_depth(doc, container) + 1
    } else {
        0
    };
    if base + subtree_element_depth(doc, child) > MAX_ELEMENT_DEPTH {
        return Err(depth_error(fn_name));
    }
    Ok(())
}

fn guard_child_depth(doc: &XDocument, target: usize, kids: &[usize], fn_name: &str) -> Result<(), XmlMethodError> {
    let base = element_depth(doc, target) + 1;
    for k in kids {
        if matches!(&doc.nodes[*k].kind, XKind::Element { .. })
            && base + subtree_element_depth(doc, *k) > MAX_ELEMENT_DEPTH
        {
            return Err(depth_error(fn_name));
        }
    }
    Ok(())
}

fn guard_replace_depth(doc: &XDocument, node: usize, new_node: usize, fn_name: &str) -> Result<(), XmlMethodError> {
    if matches!(&doc.nodes[new_node].kind, XKind::Element { .. })
        && element_depth(doc, node) + subtree_element_depth(doc, new_node) > MAX_ELEMENT_DEPTH
    {
        return Err(depth_error(fn_name));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn core_with(xml: &str) -> XmlMethodCore {
        let mut c = XmlMethodCore::new();
        c.invoke("XML_DOCUMENT", &[XmlArg::Str("GDOC".into()), XmlArg::Str(xml.into())])
            .unwrap();
        c
    }

    #[test]
    fn pool_lifecycle_and_tostr() {
        let mut c = XmlMethodCore::new();
        assert_eq!(c.invoke("XML_EXIST", &[XmlArg::Str("G".into())]).unwrap().value, XmlValue::Int(0));
        assert_eq!(
            c.invoke("XML_DOCUMENT", &[XmlArg::Str("G".into()), XmlArg::Str("<r><a>1</a></r>".into())]).unwrap().value,
            XmlValue::Int(1)
        );
        // 已存在不覆盖。
        assert_eq!(
            c.invoke("XML_DOCUMENT", &[XmlArg::Str("G".into()), XmlArg::Str("<r/>".into())]).unwrap().value,
            XmlValue::Int(0)
        );
        assert_eq!(c.invoke("XML_EXIST", &[XmlArg::Str("G".into())]).unwrap().value, XmlValue::Int(1));
        let tostr = c.invoke("XML_TOSTR", &[XmlArg::Str("G".into())]).unwrap();
        assert!(matches!(tostr.value, XmlValue::Str(s) if s.contains("<a>1</a>")));
        assert_eq!(c.invoke("XML_RELEASE", &[XmlArg::Str("G".into())]).unwrap().value, XmlValue::Int(1));
        assert_eq!(c.invoke("XML_EXIST", &[XmlArg::Str("G".into())]).unwrap().value, XmlValue::Int(0));
        // 缺失文档 TOSTR 为空串而非错误。
        let missing = c.invoke("XML_TOSTR", &[XmlArg::Str("NO".into())]).unwrap();
        assert_eq!(missing.value, XmlValue::Str(String::new()));
    }

    #[test]
    fn get_query_and_node_text_styles() {
        let mut c = core_with("<r><a id='1'>hello</a><a id='2'>world</a></r>");
        // 字符串池键走 XML_GET_BYNAME（非 BYNAME 的字符串首参按现场 XML 源解析，Kotlin :221-226）。
        let r = c.invoke("XML_GET_BYNAME", &[
            XmlArg::Str("GDOC".into()),
            XmlArg::Str("/r/a".into()),
            XmlArg::Int(0),
            XmlArg::Int(1),
        ]).unwrap();
        assert_eq!(r.value, XmlValue::Int(2));
        // style=1 InnerText。
        assert_eq!(r.matched, vec!["hello".to_string(), "world".to_string()]);
        let r4 = c.invoke("XML_GET_BYNAME", &[
            XmlArg::Str("GDOC".into()), XmlArg::Str("/r/a[@id='1']".into()),
            XmlArg::Int(0), XmlArg::Int(4),
        ]).unwrap();
        assert_eq!(r4.matched, vec!["a".to_string()]);
        // 整数首参恒查池；缺失返回 -1（Kotlin :161-172）。
        let miss = c.invoke("XML_GET", &[XmlArg::Int(99), XmlArg::Str("/r".into())]).unwrap();
        assert_eq!(miss.value, XmlValue::Int(-1));
    }

    #[test]
    fn inline_set_add_remove_replace_roundtrip() {
        let mut c = XmlMethodCore::new();
        let mut xml = "<r><a>1</a></r>".to_string();
        // XML_SET style=1 改文本（inline 首参）。
        let r = c.invoke("XML_SET", &[
            XmlArg::Str(xml.clone()), XmlArg::Str("/r/a".into()), XmlArg::Str("2".into()),
            XmlArg::Int(0), XmlArg::Int(1),
        ]).unwrap();
        assert_eq!(r.value, XmlValue::Int(1));
        xml = r.inline_outer.expect("inline 写回");
        assert!(xml.contains("<a>2</a>"), "got {xml}");

        // XML_ADDNODE method=0 追加子元素。
        let r = c.invoke("XML_ADDNODE", &[
            XmlArg::Str(xml.clone()), XmlArg::Str("/r".into()), XmlArg::Str("<b/>".into()), XmlArg::Int(0),
        ]).unwrap();
        assert_eq!(r.value, XmlValue::Int(1));
        xml = r.inline_outer.unwrap();
        assert!(xml.contains("<b/>"), "got {xml}");

        // XML_ADDATTRIBUTE method=0。
        let r = c.invoke("XML_ADDATTRIBUTE", &[
            XmlArg::Str(xml.clone()), XmlArg::Str("/r/a".into()), XmlArg::Str("k".into()),
            XmlArg::Str("v".into()), XmlArg::Int(0),
        ]).unwrap();
        assert_eq!(r.value, XmlValue::Int(1));
        xml = r.inline_outer.unwrap();
        assert!(xml.contains("k=\"v\""), "got {xml}");

        // XML_REPLACE 节点替换。
        let r = c.invoke("XML_REPLACE", &[
            XmlArg::Str(xml.clone()), XmlArg::Str("/r/a".into()), XmlArg::Str("<c>3</c>".into()),
        ]).unwrap();
        assert_eq!(r.value, XmlValue::Int(1));
        xml = r.inline_outer.unwrap();
        assert!(xml.contains("<c>3</c>") && !xml.contains("<a"), "got {xml}");

        // XML_REMOVENODE 删除 /r/c。
        let r = c.invoke("XML_REMOVENODE", &[
            XmlArg::Str(xml.clone()), XmlArg::Str("/r/c".into()),
        ]).unwrap();
        assert_eq!(r.value, XmlValue::Int(1));
        xml = r.inline_outer.unwrap();
        assert!(!xml.contains("<c>"), "got {xml}");
    }

    #[test]
    fn xml_set_multi_hit_without_apply_all_reports_count_without_mutating() {
        let mut c = XmlMethodCore::new();
        let src = "<r><a>1</a><a>2</a></r>";
        // 锚 XmlMethods.kt:368-376：多命中且 applyAll 为假 → 返回命中数但不改文档。
        let r = c
            .invoke(
                "XML_SET",
                &[XmlArg::Str(src.into()), XmlArg::Str("/r/a".into()), XmlArg::Str("9".into())],
            )
            .unwrap();
        assert_eq!(r.value, XmlValue::Int(2));
        assert_eq!(r.inline_outer.as_deref(), Some(src));
        let r = c
            .invoke(
                "XML_SET",
                &[
                    XmlArg::Str(src.into()),
                    XmlArg::Str("/r/a".into()),
                    XmlArg::Str("9".into()),
                    XmlArg::Int(0),
                ],
            )
            .unwrap();
        assert_eq!(r.value, XmlValue::Int(2));
        assert_eq!(r.inline_outer.as_deref(), Some(src));
        // applyAll 为真才写全部命中。
        let r = c
            .invoke(
                "XML_SET",
                &[
                    XmlArg::Str(src.into()),
                    XmlArg::Str("/r/a".into()),
                    XmlArg::Str("9".into()),
                    XmlArg::Int(1),
                    XmlArg::Int(1),
                ],
            )
            .unwrap();
        assert_eq!(r.value, XmlValue::Int(2));
        assert_eq!(r.inline_outer.as_deref(), Some("<r><a>9</a><a>9</a></r>"));
        // 单命中即使不传 applyAll 也照常写入。
        let r = c
            .invoke(
                "XML_SET",
                &[
                    XmlArg::Str(src.into()),
                    XmlArg::Str("/r/a[2]".into()),
                    XmlArg::Str("8".into()),
                    XmlArg::Int(0),
                    XmlArg::Int(1),
                ],
            )
            .unwrap();
        assert_eq!(r.value, XmlValue::Int(1));
        assert_eq!(r.inline_outer.as_deref(), Some("<r><a>1</a><a>8</a></r>"));
    }

    #[test]
    fn serializer_shares_dotnet_escaping_and_inner_text() {
        let mut c = core_with("<r><a>t&amp;x</a></r>");
        let value = "a\"b<c>&d\ne\rf\tg\u{1}";
        let r = c
            .invoke(
                "XML_ADDATTRIBUTE_BYNAME",
                &[
                    XmlArg::Str("GDOC".into()),
                    XmlArg::Str("/r".into()),
                    XmlArg::Str("k".into()),
                    XmlArg::Str(value.into()),
                    XmlArg::Int(0),
                ],
            )
            .unwrap();
        assert_eq!(r.value, XmlValue::Int(1));
        let text = match c.invoke("XML_TOSTR", &[XmlArg::Str("GDOC".into())]).unwrap().value {
            XmlValue::Str(s) => s,
            other => panic!("unexpected {other:?}"),
        };
        // 属性值统一走 xml.rs 的 XmlText.outerXml 口径：引号/控制符/CR/LF 都转义。
        assert!(
            text.contains("k=\"a&quot;b&lt;c&gt;&amp;d&#xA;e&#xD;f\tg&#x1;\""),
            "text={text}"
        );
        // innerText 走同一 XmlTextTree 遍历，实体已解码且不含属性。
        let got = c
            .invoke(
                "XML_GET_BYNAME",
                &[
                    XmlArg::Str("GDOC".into()),
                    XmlArg::Str("/r/a".into()),
                    XmlArg::Omitted,
                    XmlArg::Int(1),
                ],
            )
            .unwrap();
        assert_eq!(got.matched, vec!["t&x".to_string()]);
    }

    #[test]
    fn repeated_mutations_compact_arena_and_keep_results() {
        let mut c = core_with("<r><a>1</a><a>2</a></r>");
        let initial = c.pool().get("GDOC").unwrap().nodes.len();
        let mut peak = initial;
        for i in 0..200 {
            let r = c
                .invoke(
                    "XML_SET_BYNAME",
                    &[
                        XmlArg::Str("GDOC".into()),
                        XmlArg::Str("/r/a[1]".into()),
                        XmlArg::Str(format!("<b>{i}</b>")),
                        XmlArg::Int(1),
                        XmlArg::Int(2),
                    ],
                )
                .unwrap();
            assert_eq!(r.value, XmlValue::Int(1));
            peak = peak.max(c.pool().get("GDOC").unwrap().nodes.len());
        }
        assert!(peak <= initial + 2, "peak={peak} initial={initial}");
        let got = c
            .invoke(
                "XML_GET_BYNAME",
                &[
                    XmlArg::Str("GDOC".into()),
                    XmlArg::Str("/r/a[1]/b".into()),
                    XmlArg::Omitted,
                    XmlArg::Int(1),
                ],
            )
            .unwrap();
        assert_eq!(got.matched, vec!["199".to_string()]);

        for _ in 0..100 {
            c.invoke(
                "XML_ADDNODE_BYNAME",
                &[
                    XmlArg::Str("GDOC".into()),
                    XmlArg::Str("/r/a[2]".into()),
                    XmlArg::Str("<x/>".into()),
                ],
            )
            .unwrap();
            c.invoke(
                "XML_REMOVENODE_BYNAME",
                &[XmlArg::Str("GDOC".into()), XmlArg::Str("/r/a[2]/x".into())],
            )
            .unwrap();
            peak = peak.max(c.pool().get("GDOC").unwrap().nodes.len());
        }
        for _ in 0..100 {
            c.invoke(
                "XML_REPLACE_BYNAME",
                &[
                    XmlArg::Str("GDOC".into()),
                    XmlArg::Str("/r/a[2]".into()),
                    XmlArg::Str("<a>z</a>".into()),
                ],
            )
            .unwrap();
            peak = peak.max(c.pool().get("GDOC").unwrap().nodes.len());
        }
        assert!(peak <= initial + 3, "peak={peak} initial={initial}");
        let all = c
            .invoke(
                "XML_GET_BYNAME",
                &[
                    XmlArg::Str("GDOC".into()),
                    XmlArg::Str("/r/a".into()),
                    XmlArg::Omitted,
                    XmlArg::Int(1),
                ],
            )
            .unwrap();
        assert_eq!(all.value, XmlValue::Int(2));
        assert_eq!(all.matched, vec!["199".to_string(), "z".to_string()]);
    }
}

#[cfg(test)]
mod omitted_arg_tests {
    use super::*;

    #[test]
    fn omitted_slots_are_missing_not_empty_strings() {
        let mut c = XmlMethodCore::new();
        c.invoke("XML_DOCUMENT", &[XmlArg::Str("G".into()), XmlArg::Str("<r><a>1</a></r>".into())]).unwrap();
        // 必填第 2 参缺席 → 报「第 2 个参数缺失」，不能拿空路径去选择。
        let e = c.invoke("XML_GET_BYNAME", &[XmlArg::Str("G".into()), XmlArg::Omitted]).unwrap_err();
        assert!(e.0.contains("第 2 个参数缺失"), "{}", e.0);
        // 首参缺席同样报缺失。
        let e = c.invoke("XML_TOSTR", &[XmlArg::Omitted]).unwrap_err();
        assert!(e.0.contains("第 1 个参数缺失"), "{}", e.0);
        // 可选中段 Omitted 保持 Kotlin optLong 缺省 0：XML_SET 3 参 + 两个 Omitted 槽仍成功。
        let ok = c.invoke(
            "XML_SET_BYNAME",
            &[XmlArg::Str("G".into()), XmlArg::Str("/r/a".into()), XmlArg::Str("7".into()), XmlArg::Omitted, XmlArg::Int(1)],
        ).unwrap();
        assert_eq!(ok.value, XmlValue::Int(1));
        // 第 4 参 Omitted → optLong 缺省 style=0（元素 Value 为空串），不是错误。
        let got = c.invoke("XML_GET_BYNAME", &[XmlArg::Str("G".into()), XmlArg::Str("/r/a".into()), XmlArg::Omitted, XmlArg::Omitted]).unwrap();
        assert_eq!(got.matched, vec![String::new()]);
        let got1 = c.invoke("XML_GET_BYNAME", &[XmlArg::Str("G".into()), XmlArg::Str("/r/a".into()), XmlArg::Omitted, XmlArg::Int(1)]).unwrap();
        assert_eq!(got1.matched, vec!["7".to_string()]);
        // XML_DOCUMENT 第 2 参 Omitted 等价空文本 → 建空文档。
        let mut c2 = XmlMethodCore::new();
        assert_eq!(c2.invoke("XML_DOCUMENT", &[XmlArg::Str("E".into()), XmlArg::Omitted]).unwrap().value, XmlValue::Int(1));
        assert_eq!(c2.invoke("XML_TOSTR", &[XmlArg::Str("E".into())]).unwrap().value, XmlValue::Str(String::new()));
    }
}
