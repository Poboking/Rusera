//! XPath 子集选择器 + XML 文档池（W28-L5 移植 `core-vm/.../xml/XmlPath.kt`、`XmlPool.kt`）。
//!
//! 对应 .NET `XmlDocument.SelectNodes` 覆盖基准与语料实际用到的子集（Kotlin `XmlPath.kt:4-60`）。
//! 与既有 [`crate::xml`]（SQL 导入专用最小 DOM）隔离：本模块用 arena 树（节点下标即身份，
//! 预序 rank 即文档序），不改动 `xml.rs`/`xml_methods.rs`。
//!
//! 支持：绝对/相对路径、`//` 后代缩写、`a | b` 联合；child/descendant/self/parent/ancestor/
//! following-sibling/preceding-sibling/attribute 轴与 `.`/`..`/`@x` 缩写；元素名/`*`/`text()`/
//! `comment()`/`node()` 测试；`[n]`/`[last()]`/`[@a]`/`[@a='v']`/`[tag]`/`[tag='v']`/
//! `[text()='v']`/`[.='v']`/`[*]`/`[@*]` 谓词。
//!
//! 关键语义（锚点见各函数注释）：元素名大小写敏感；谓词按每个上下文节点求位置（`//a[1]`
//! = 每个父的第 1 个 a）；反向轴按反向文档序给位置、结果归一文档序；联合按文档序去重；
//! text()/node() 合并相邻 Text/CDATA 段只取段首；带前缀名字恒报错（无 namespace manager）；
//! 无前缀名测试受默认 xmlns 约束、属性不受影响；xmlns 声明不属属性轴。

use std::collections::{BTreeMap, HashMap};
use ::xml::reader::{ParserConfig, XmlEvent};
use crate::xml::{full_name, XmlTextTree};

/// XML 元素嵌套上限，与 `.NET XmlParser` 的移植口径一致。
pub(crate) const MAX_ELEMENT_DEPTH: usize = 512;

/// XPath 解析/求值错误（Kotlin `XmlPathException`，`XmlPath.kt:80`）。
#[derive(Debug, Clone)]
pub struct XmlPathError(pub String);
impl std::fmt::Display for XmlPathError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}
impl std::error::Error for XmlPathError {}
fn err(msg: impl Into<String>) -> XmlPathError {
    XmlPathError(msg.into())
}

// ---------------------------------------------------------------------------
// Arena DOM
// ---------------------------------------------------------------------------

/// 节点种类。属性也是 arena 节点（`parent` 指向元素），便于属性轴与文档序统一处理。
#[derive(Debug, Clone)]
pub enum XKind {
    Document,
    /// `default_ns` = 该元素生效的默认命名空间 URI。xml-rs 只给出合并后的命名空间映射，
    /// 解析时会把新增/复位的声明还原为 `xmlns`/`xmlns:*` 属性节点，保证写出可往返。
    Element { name: String, attrs: Vec<usize>, default_ns: String },
    Attribute { name: String, value: String },
    Text(String),
    CData(String),
    Comment(String),
    ProcessingInstruction { name: String, data: String },
}

/// arena 节点：父指针 + 子节点（元素的 children 不含属性；属性在 `Element.attrs`）。
#[derive(Debug, Clone)]
pub struct XNode {
    pub kind: XKind,
    pub parent: Option<usize>,
    pub children: Vec<usize>,
}

/// 解析后的 XML 文档（arena + 预序 rank）。
#[derive(Debug, Clone)]
pub struct XDocument {
    pub nodes: Vec<XNode>,
    pub doc: usize,
    pub root: Option<usize>,
    rank: Vec<usize>,
}

impl XDocument {
    /// 空文档（`XML_DOCUMENT` 空/全空白文本兜底，Kotlin `XmlDocument()`；W28-L5r5）。
    pub fn empty() -> Self {
        let doc = 0usize;
        XDocument {
            nodes: vec![XNode { kind: XKind::Document, parent: None, children: Vec::new() }],
            doc,
            root: None,
            rank: vec![0],
        }
    }

    /// 解析 XML 文本为 arena 树（xml-rs；保留全部文本/注释，纯空白也作 Text）。
    pub fn parse(text: &str) -> Result<XDocument, String> {
        let mut nodes: Vec<XNode> = Vec::new();
        let doc = nodes.len();
        nodes.push(XNode { kind: XKind::Document, parent: None, children: Vec::new() });
        let mut stack: Vec<usize> = Vec::new();
        // 仅用于还原声明位置；XmlEvent::StartElement.namespace 是合并继承后的有效映射。
        let mut namespaces: Vec<BTreeMap<String, String>> = Vec::new();
        let mut root: Option<usize> = None;
        let reader = ParserConfig::new()
            .ignore_comments(false)
            .create_reader(text.as_bytes());
        for event in reader {
            let event = event.map_err(|e| e.to_string())?;
            match event {
                XmlEvent::StartElement { name, attributes, namespace, .. } => {
                    if stack.len() >= MAX_ELEMENT_DEPTH {
                        return Err("XML 嵌套过深".into());
                    }
                    let active: BTreeMap<String, String> = namespace
                        .0
                        .into_iter()
                        .filter(|(prefix, _)| prefix != "xml" && prefix != "xmlns")
                        .collect();
                    let parent_active = namespaces.last();
                    let mut declarations = Vec::new();
                    for (prefix, uri) in &active {
                        if parent_active.and_then(|p| p.get(prefix)) == Some(uri) {
                            continue;
                        }
                        if prefix.is_empty() && uri.is_empty() {
                            continue;
                        }
                        declarations.push((
                            if prefix.is_empty() { "xmlns".to_string() } else { format!("xmlns:{prefix}") },
                            uri.clone(),
                        ));
                    }
                    // xmlns="" 在 xml-rs 中表现为默认映射消失，而不是空 URI 映射。
                    if parent_active
                        .and_then(|p| p.get(""))
                        .is_some_and(|uri| !uri.is_empty())
                        && active.get("").is_none_or(String::is_empty)
                    {
                        declarations.push(("xmlns".to_string(), String::new()));
                    }
                    // 先入元素节点拿稳定下标，再建属性节点（属性 parent 指向该下标）；
                    // 不能先建属性再用预取的 idx，否则属性插入后元素实际下标漂移、父子接错。
                    let default_ns = active.get("").cloned().unwrap_or_default();
                    let idx = nodes.len();
                    nodes.push(XNode {
                        kind: XKind::Element {
                            name: full_name(&name),
                            attrs: Vec::new(),
                            default_ns,
                        },
                        parent: stack.last().copied(),
                        children: Vec::new(),
                    });
                    if let Some(parent) = stack.last() {
                        nodes[*parent].children.push(idx);
                    } else {
                        if root.is_some() {
                            return Err("XML 存在多个根元素".into());
                        }
                        root = Some(idx);
                        nodes[doc].children.push(idx);
                    }
                    let mut attr_ids = Vec::with_capacity(attributes.len() + declarations.len());
                    for attr in attributes {
                        let aid = nodes.len();
                        nodes.push(XNode {
                            kind: XKind::Attribute { name: full_name(&attr.name), value: attr.value },
                            parent: Some(idx),
                            children: Vec::new(),
                        });
                        attr_ids.push(aid);
                    }
                    for (name, value) in declarations {
                        let aid = nodes.len();
                        nodes.push(XNode {
                            kind: XKind::Attribute { name, value },
                            parent: Some(idx),
                            children: Vec::new(),
                        });
                        attr_ids.push(aid);
                    }
                    if let XKind::Element { attrs, .. } = &mut nodes[idx].kind {
                        *attrs = attr_ids;
                    }
                    namespaces.push(active);
                    stack.push(idx);
                }
                XmlEvent::EndElement { .. } => {
                    stack.pop();
                    namespaces.pop();
                }
                XmlEvent::Characters(s) | XmlEvent::Whitespace(s) => {
                    if let Some(parent) = stack.last() {
                        let idx = nodes.len();
                        nodes.push(XNode { kind: XKind::Text(s), parent: Some(*parent), children: Vec::new() });
                        nodes[*parent].children.push(idx);
                    }
                }
                XmlEvent::CData(s) => {
                    if let Some(parent) = stack.last() {
                        let idx = nodes.len();
                        nodes.push(XNode { kind: XKind::CData(s), parent: Some(*parent), children: Vec::new() });
                        nodes[*parent].children.push(idx);
                    }
                }
                XmlEvent::Comment(s) => {
                    if let Some(parent) = stack.last() {
                        let idx = nodes.len();
                        nodes.push(XNode { kind: XKind::Comment(s), parent: Some(*parent), children: Vec::new() });
                        nodes[*parent].children.push(idx);
                    }
                }
                XmlEvent::ProcessingInstruction { name, data } => {
                    if let Some(parent) = stack.last() {
                        let idx = nodes.len();
                        nodes.push(XNode {
                            kind: XKind::ProcessingInstruction { name, data: data.unwrap_or_default() },
                            parent: Some(*parent),
                            children: Vec::new(),
                        });
                        nodes[*parent].children.push(idx);
                    }
                }
                _ => {}
            }
        }
        if !stack.is_empty() {
            return Err("XML 文档未闭合".into());
        }
        let mut rank = vec![0usize; nodes.len()];
        let mut next = 0usize;
        assign_rank(&nodes, doc, &mut rank, &mut next);
        Ok(XDocument { nodes, doc, root, rank })
    }

    /// 文档序 rank（预序：元素 → 属性 → 子节点）。
    pub fn order(&self, idx: usize) -> usize {
        self.rank[idx]
    }

    /// 增删节点后重建预序 rank（写侧 mutation 后调用；W28-L5r5）。
    pub fn reindex(&mut self) {
        self.rank = vec![0usize; self.nodes.len()];
        let mut next = 0usize;
        assign_rank(&self.nodes, self.doc, &mut self.rank, &mut next);
    }

    /// 可达性压缩：只保留从文档节点能走到的元素/属性/子节点，重排稳定下标并重建 rank。
    ///
    /// 写操作（替换子树、删除节点、InnerXml/InnerText 覆盖）先让旧节点成为孤儿；在候选
    /// 文档提交前调用本函数回收，避免长期存活的池文档随历史写次数线性膨胀。
    /// 返回回收的节点数。调用后外部不得再持有旧下标（本模块的下标均为单次调用内局部量）。
    pub fn compact(&mut self) -> usize {
        let mut live = vec![false; self.nodes.len()];
        let mut stack = vec![self.doc];
        while let Some(idx) = stack.pop() {
            if live[idx] {
                continue;
            }
            live[idx] = true;
            match &self.nodes[idx].kind {
                XKind::Document | XKind::Element { .. } => {
                    if let XKind::Element { attrs, .. } = &self.nodes[idx].kind {
                        stack.extend(attrs.iter().copied());
                    }
                    stack.extend(self.nodes[idx].children.iter().copied());
                }
                _ => {}
            }
        }
        let removed = live.iter().filter(|is_live| !**is_live).count();
        if removed == 0 {
            return 0;
        }
        let mut map = vec![usize::MAX; self.nodes.len()];
        let mut next = 0usize;
        for (old, &is_live) in live.iter().enumerate() {
            if is_live {
                map[old] = next;
                next += 1;
            }
        }
        let old_nodes = std::mem::take(&mut self.nodes);
        let mut nodes = Vec::with_capacity(next);
        for (old, node) in old_nodes.into_iter().enumerate() {
            if !live[old] {
                continue;
            }
            let kind = match node.kind {
                XKind::Element { name, attrs, default_ns } => XKind::Element {
                    name,
                    attrs: attrs.into_iter().map(|a| map[a]).collect(),
                    default_ns,
                },
                other => other,
            };
            nodes.push(XNode {
                kind,
                parent: node.parent.map(|p| {
                    debug_assert_ne!(map[p], usize::MAX);
                    map[p]
                }),
                children: node
                    .children
                    .into_iter()
                    .map(|c| {
                        debug_assert_ne!(map[c], usize::MAX);
                        map[c]
                    })
                    .collect(),
            });
        }
        self.nodes = nodes;
        self.doc = map[self.doc];
        self.root = self.root.map(|r| map[r]);
        self.reindex();
        removed
    }

    fn child_nodes(&self, idx: usize) -> &[usize] {
        match &self.nodes[idx].kind {
            XKind::Document | XKind::Element { .. } => &self.nodes[idx].children,
            _ => &[],
        }
    }

    fn element_attrs(&self, idx: usize) -> &[usize] {
        match &self.nodes[idx].kind {
            XKind::Element { attrs, .. } => attrs,
            _ => &[],
        }
    }

    fn attr_value(&self, idx: usize, name: &str) -> Option<String> {
        for &aid in self.element_attrs(idx) {
            if let XKind::Attribute { name: an, value } = &self.nodes[aid].kind {
                if an == name {
                    return Some(value.clone());
                }
            }
        }
        None
    }

    fn string_value(&self, idx: usize) -> String {
        match &self.nodes[idx].kind {
            XKind::Comment(s) | XKind::ProcessingInstruction { data: s, .. } => s.clone(),
            XKind::Attribute { value, .. } => value.clone(),
            XKind::Text(s) | XKind::CData(s) => s.clone(),
            _ => {
                let mut out = String::new();
                append_inner_text(self, idx, &mut out);
                out
            }
        }
    }
}

/// XPath arena 节点适配 `xml::XmlTextTree`，使 innerText 遍历与 SQL XML DOM 共用唯一实现。
struct ArenaTextNode<'a> {
    doc: &'a XDocument,
    idx: usize,
}

impl XmlTextTree for ArenaTextNode<'_> {
    fn own_text(&self) -> Option<&str> {
        match &self.doc.nodes[self.idx].kind {
            XKind::Text(s) | XKind::CData(s) => Some(s),
            _ => None,
        }
    }

    fn visit_children(&self, out: &mut String, recurse: &mut dyn FnMut(&Self, &mut String)) {
        if matches!(
            &self.doc.nodes[self.idx].kind,
            XKind::Element { .. } | XKind::Document
        ) {
            for &child in &self.doc.nodes[self.idx].children {
                recurse(&ArenaTextNode { doc: self.doc, idx: child }, out);
            }
        }
    }
}

pub(crate) fn append_inner_text(doc: &XDocument, idx: usize, out: &mut String) {
    let node = ArenaTextNode { doc, idx };
    crate::xml::append_inner_text(&node, out);
}

pub(crate) fn inner_text(doc: &XDocument, idx: usize) -> String {
    let node = ArenaTextNode { doc, idx };
    crate::xml::inner_text_of(&node)
}

fn assign_rank(nodes: &[XNode], idx: usize, rank: &mut [usize], next: &mut usize) {
    rank[idx] = *next;
    *next += 1;
    if let XKind::Element { attrs, .. } = &nodes[idx].kind {
        for a in attrs {
            rank[*a] = *next;
            *next += 1;
        }
    }
    for c in &nodes[idx].children {
        assign_rank(nodes, *c, rank, next);
    }
}

// ---------------------------------------------------------------------------
// 求值入口
// ---------------------------------------------------------------------------

/// 选中节点列表（文档序、去重）。Kotlin `XmlPath.select`（`XmlPath.kt:85-92`）。
pub fn select(doc: &XDocument, path: &str) -> Result<Vec<usize>, XmlPathError> {
    let branches = split_union(path)?;
    if branches.len() == 1 {
        return select_path(doc, &branches[0], path);
    }
    let mut collected = Vec::new();
    for b in &branches {
        collected.extend(select_path(doc, b, path)?);
    }
    Ok(sort_doc_order(doc, collected))
}

/// 入口别名（Kotlin `object XmlPath`）。
pub struct XmlPath;
impl XmlPath {
    pub fn select(doc: &XDocument, path: &str) -> Result<Vec<usize>, XmlPathError> {
        select(doc, path)
    }
}

fn select_path(doc: &XDocument, path: &str, full_path: &str) -> Result<Vec<usize>, XmlPathError> {
    if path.trim() == "/" {
        return Ok(vec![doc.doc]);
    }
    let steps = parse(path, full_path)?;
    let mut ctx = vec![doc.doc];
    for step in &steps {
        let mut merged = Vec::new();
        for node in &ctx {
            let candidates = axis_nodes(doc, *node, step.axis)
                .into_iter()
                .filter(|n| matches_test(doc, *n, step))
                .collect::<Vec<_>>();
            merged.extend(apply_predicates(doc, candidates, &step.predicates)?);
        }
        ctx = if ctx.len() == 1 && !step.axis.reverse() {
            merged
        } else {
            sort_doc_order(doc, merged)
        };
    }
    Ok(ctx)
}

fn sort_doc_order(doc: &XDocument, mut nodes: Vec<usize>) -> Vec<usize> {
    if nodes.len() <= 1 {
        return nodes;
    }
    let mut seen = std::collections::HashSet::new();
    nodes.retain(|n| seen.insert(*n));
    nodes.sort_by_key(|n| doc.order(*n));
    nodes
}

// ---------------------------------------------------------------------------
// 语法
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
enum Axis {
    Child, Descendant, DescendantOrSelf, SelfAxis, Parent, Ancestor, AncestorOrSelf,
    FollowingSibling, PrecedingSibling, Attribute,
}
impl Axis {
    fn reverse(self) -> bool {
        matches!(self, Axis::Parent | Axis::Ancestor | Axis::AncestorOrSelf | Axis::PrecedingSibling)
    }
    fn of_name(name: &str, full_path: &str) -> Result<Axis, XmlPathError> {
        Ok(match name {
            "child" => Axis::Child,
            "descendant" => Axis::Descendant,
            "descendant-or-self" => Axis::DescendantOrSelf,
            "self" => Axis::SelfAxis,
            "parent" => Axis::Parent,
            "ancestor" => Axis::Ancestor,
            "ancestor-or-self" => Axis::AncestorOrSelf,
            "following-sibling" => Axis::FollowingSibling,
            "preceding-sibling" => Axis::PrecedingSibling,
            "attribute" => Axis::Attribute,
            _ => return Err(err(format!("'{full_path}' has an invalid token."))),
        })
    }
}

#[derive(Clone)]
enum NodeTest {
    Name(String), AnyName, TextNode, CommentNode, AnyNode,
}

struct Step {
    axis: Axis,
    node_test: NodeTest,
    predicates: Vec<Predicate>,
}

#[derive(Clone)]
enum CompareValue {
    Text(String), Num(f64),
}

#[derive(Clone)]
enum Predicate {
    Position(i32),
    /// 纯数字位置超出可表示/可达的上下文长度；XPath 数值比较语义恒不命中。
    PositionUnreachable,
    Last, HasAttr(String), HasChild(String), HasAnyChildElement, HasAnyAttr,
    HasText, AttrCompare(String, CompareValue), TextCompare(CompareValue), SelfCompare(CompareValue),
    ChildTextCompare(String, CompareValue),
}

fn split_union(path: &str) -> Result<Vec<String>, XmlPathError> {
    let mut parts = Vec::new();
    let mut start = 0;
    let mut depth = 0i32;
    let mut quote: Option<char> = None;
    for (k, ch) in path.char_indices() {
        if let Some(q) = quote {
            if ch == q {
                quote = None;
            }
            continue;
        }
        match ch {
            '\'' | '"' => quote = Some(ch),
            '[' => depth += 1,
            ']' => depth -= 1,
            '|' if depth == 0 => {
                parts.push(path[start..k].to_string());
                start = k + ch.len_utf8();
            }
            _ => {}
        }
    }
    parts.push(path[start..].to_string());
    if parts.len() > 1 && parts.iter().any(|p| p.trim().is_empty()) {
        return Err(err("XPath 联合分支为空"));
    }
    Ok(parts)
}

fn parse(path: &str, full_path: &str) -> Result<Vec<Step>, XmlPathError> {
    let s = path.trim();
    if s.is_empty() {
        return Err(err("XPath 为空"));
    }
    let mut steps = Vec::new();
    let mut i = 0usize;
    if s.starts_with("//") {
        steps.push(Step { axis: Axis::DescendantOrSelf, node_test: NodeTest::AnyNode, predicates: Vec::new() });
        i = 2;
    } else if s.starts_with('/') {
        i = 1;
    }
    if i >= s.len() {
        return Err(err("XPath 没有步"));
    }
    while i < s.len() {
        let start = i;
        let mut depth = 0i32;
        let mut quote: Option<char> = None;
        while i < s.len() {
            let ch = s[i..]
                .chars()
                .next()
                .ok_or_else(|| err("XPath 出现非法字节边界"))?;
            if let Some(q) = quote {
                if ch == q {
                    quote = None;
                }
                i += ch.len_utf8();
                continue;
            }
            match ch {
                '\'' | '"' => quote = Some(ch),
                '[' => depth += 1,
                ']' => {
                    depth -= 1;
                    if depth < 0 {
                        return Err(err("XPath 括号不匹配"));
                    }
                }
                '/' if depth == 0 => break,
                _ => {}
            }
            i += ch.len_utf8();
        }
        if depth != 0 {
            return Err(err("XPath 括号不匹配"));
        }
        if quote.is_some() {
            return Err(err("XPath 引号未闭合"));
        }
        let seg = &s[start..i];
        if seg.is_empty() {
            return Err(err("XPath 出现空的步"));
        }
        steps.push(parse_step(seg, full_path)?);
        if i < s.len() {
            if s.as_bytes().get(i + 1) == Some(&b'/') {
                steps.push(Step { axis: Axis::DescendantOrSelf, node_test: NodeTest::AnyNode, predicates: Vec::new() });
                i += 2;
            } else {
                i += 1;
            }
            if i >= s.len() {
                return Err(err("XPath 不能以 / 结尾"));
            }
        }
    }
    Ok(steps)
}

fn parse_step(seg: &str, full_path: &str) -> Result<Step, XmlPathError> {
    if seg == "." {
        return Ok(Step { axis: Axis::SelfAxis, node_test: NodeTest::AnyNode, predicates: Vec::new() });
    }
    if seg == ".." {
        return Ok(Step { axis: Axis::Parent, node_test: NodeTest::AnyNode, predicates: Vec::new() });
    }
    let mut k = 0usize;
    let mut axis = Axis::Child;
    let mut explicit_axis = false;
    let first_bracket = seg.find('[');
    let dc = seg.find("::").filter(|it| first_bracket.is_none_or(|b| *it < b));
    if let Some(dc) = dc {
        axis = Axis::of_name(seg[..dc].trim(), full_path)?;
        explicit_axis = true;
        k = dc + 2;
        if k >= seg.len() {
            return Err(err(format!("XPath 轴缺少节点测试：{seg}")));
        }
    }
    if seg[k..].starts_with('@') {
        if explicit_axis {
            return Err(err(format!("XPath 轴后面不能再带 @：{seg}")));
        }
        axis = Axis::Attribute;
        k += 1;
    }
    if k >= seg.len() {
        return Err(err("XPath 步缺少名字"));
    }
    let bracket = seg[k..].find('[').map(|b| b + k);
    let test_end = bracket.unwrap_or(seg.len());
    let node_test = parse_node_test(seg[k..test_end].trim(), seg, full_path)?;
    let predicates = parse_predicates(seg, test_end, full_path)?;
    Ok(Step { axis, node_test, predicates })
}

fn parse_node_test(raw: &str, seg: &str, full_path: &str) -> Result<NodeTest, XmlPathError> {
    Ok(match raw {
        "" => return Err(err(format!("XPath 步缺少名字：{seg}"))),
        "*" => NodeTest::AnyName,
        "text()" => NodeTest::TextNode,
        "comment()" => NodeTest::CommentNode,
        "node()" => NodeTest::AnyNode,
        _ => {
            if raw.contains(':') {
                return Err(err(qualified_name_message(raw, full_path)));
            }
            if raw.ends_with(')') {
                return Err(err(format!("不支持的 XPath 节点测试：{raw}")));
            }
            NodeTest::Name(raw.to_string())
        }
    })
}

const NS_NAMESPACE_MANAGER_MSG: &str =
    "Namespace Manager or XsltContext needed. This query has a prefix, variable, or user-defined function.";

fn qualified_name_message(raw: &str, full_path: &str) -> String {
    let first = raw.find(':').unwrap_or(0);
    let prefix = &raw[..first];
    let local = &raw[first + 1..];
    let single_colon = raw.find(':').map(|p| raw[p + 1..].find(':').is_none()).unwrap_or(true);
    let nc = |s: &str| {
        let mut chars = s.chars();
        matches!(chars.next(), Some(c) if c.is_ascii_alphabetic() || c == '_')
            && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '_'))
    };
    let well_formed = nc(prefix) && (local == "*" || nc(local)) && single_colon;
    if well_formed {
        return NS_NAMESPACE_MANAGER_MSG.to_string();
    }
    if !single_colon || prefix.is_empty() {
        format!("'{full_path}' has an invalid token.")
    } else if local.is_empty() || raw.chars().any(char::is_whitespace) {
        format!("'{full_path}' has an invalid qualified name.")
    } else {
        format!("'{full_path}' has an invalid token.")
    }
}

fn require_plain_name(name: &str, full_path: &str) -> Result<(), XmlPathError> {
    if name.contains(':') {
        return Err(err(qualified_name_message(name, full_path)));
    }
    Ok(())
}

fn parse_predicates(seg: &str, from: usize, full_path: &str) -> Result<Vec<Predicate>, XmlPathError> {
    let mut out = Vec::new();
    let mut k = from;
    while k < seg.len() {
        if !seg[k..].starts_with('[') {
            return Err(err(format!("XPath 谓词外出现多余字符：{seg}")));
        }
        let mut depth = 0i32;
        let mut quote: Option<char> = None;
        let mut close = None;
        let mut j = k;
        while j < seg.len() {
            let ch = seg[j..]
                .chars()
                .next()
                .ok_or_else(|| err("XPath 谓词出现非法字节边界"))?;
            if let Some(q) = quote {
                if ch == q {
                    quote = None;
                }
            } else {
                match ch {
                    '\'' | '"' => quote = Some(ch),
                    '[' => depth += 1,
                    ']' => {
                        depth -= 1;
                        if depth == 0 {
                            close = Some(j);
                            break;
                        }
                    }
                    _ => {}
                }
            }
            j += ch.len_utf8();
        }
        let close = close.ok_or_else(|| err("XPath 谓词未闭合"))?;
        let inner = seg[k + 1..close].trim();
        out.push(parse_predicate(inner, full_path)?);
        k = close + 1;
    }
    Ok(out)
}

fn parse_predicate(text: &str, full_path: &str) -> Result<Predicate, XmlPathError> {
    if text.is_empty() {
        return Err(err("XPath 空谓词"));
    }
    if text.chars().all(|c| c.is_ascii_digit()) {
        let n = text.parse::<i64>().ok();
        return Ok(Predicate::Position(match n {
            Some(n) if (1..=i32::MAX as i64).contains(&n) => n as i32,
            _ => return Ok(Predicate::PositionUnreachable),
        }));
    }
    if text == "last()" {
        return Ok(Predicate::Last);
    }
    if text == "text()" {
        return Ok(Predicate::HasText);
    }
    if text == "*" {
        return Ok(Predicate::HasAnyChildElement);
    }
    if text == "@*" {
        return Ok(Predicate::HasAnyAttr);
    }
    if let Some(eq) = index_of_top_level_equals(text) {
        if eq > 0 && text.as_bytes().get(eq - 1) == Some(&b'!') {
            return Err(err(format!("不支持的 XPath 谓词：[{text}]")));
        }
        let lhs = text[..eq].trim();
        let value = parse_compare_value(text[eq + 1..].trim())?;
        return Ok(if let Some(attr) = lhs.strip_prefix('@') {
            let name = attr.trim();
            require_plain_name(name, full_path)?;
            Predicate::AttrCompare(name.to_string(), value)
        } else if lhs == "text()" {
            Predicate::TextCompare(value)
        } else if lhs == "." {
            Predicate::SelfCompare(value)
        } else if lhs.ends_with("()") {
            return Err(err(format!("不支持的 XPath 函数：{lhs}")));
        } else if lhs.is_empty() {
            return Err(err(format!("XPath 谓词左值为空：[{text}]")));
        } else {
            require_plain_name(lhs, full_path)?;
            Predicate::ChildTextCompare(lhs.to_string(), value)
        });
    }
    if let Some(attr) = text.strip_prefix('@') {
        let name = attr.trim();
        require_plain_name(name, full_path)?;
        return Ok(Predicate::HasAttr(name.to_string()));
    }
    if text.chars().all(|c| !matches!(c, ' ' | '[' | ']' | '(' | ')' | '=' | '<' | '>' | '!' | '|' | '/' | '@'))
        && !text.is_empty()
    {
        require_plain_name(text, full_path)?;
        return Ok(Predicate::HasChild(text.to_string()));
    }
    if text.contains(':') {
        return Err(err(qualified_name_message(text, full_path)));
    }
    Err(err(format!("不支持的 XPath 谓词：[{text}]")))
}

fn index_of_top_level_equals(text: &str) -> Option<usize> {
    let mut quote: Option<char> = None;
    for (k, ch) in text.char_indices() {
        if let Some(q) = quote {
            if ch == q {
                quote = None;
            }
        } else if matches!(ch, '\'' | '"') {
            quote = Some(ch);
        } else if ch == '=' {
            return Some(k);
        }
    }
    None
}

fn parse_compare_value(raw: &str) -> Result<CompareValue, XmlPathError> {
    if raw.len() >= 2 {
        let q = raw.chars().next().unwrap();
        if (q == '\'' || q == '"') && raw.chars().last() == Some(q) {
            return Ok(CompareValue::Text(raw[1..raw.len() - 1].to_string()));
        }
    }
    match xpath_number(raw) {
        Some(n) => Ok(CompareValue::Num(n)),
        None => Err(err(format!("XPath 谓词右值既不是引号字面量也不是数值：{raw}"))),
    }
}

// ---------------------------------------------------------------------------
// 求值
// ---------------------------------------------------------------------------

fn matches_test(doc: &XDocument, node: usize, step: &Step) -> bool {
    let kind = &doc.nodes[node].kind;
    match &step.node_test {
        NodeTest::AnyNode => !is_text_node(kind) || starts_text_run(doc, node),
        NodeTest::TextNode => is_text_node(kind) && starts_text_run(doc, node),
        NodeTest::CommentNode => matches!(kind, XKind::Comment(_)),
        NodeTest::AnyName => {
            if step.axis == Axis::Attribute {
                matches!(kind, XKind::Attribute { .. })
            } else {
                matches!(kind, XKind::Element { .. })
            }
        }
        NodeTest::Name(name) => {
            if step.axis == Axis::Attribute {
                matches!(kind, XKind::Attribute { name: an, .. } if an == name)
            } else {
                element_name_matches(doc, node, name)
            }
        }
    }
}

/// 无前缀元素名测试：名字相等且不在默认命名空间中（属性名不走此规则）。
fn element_name_matches(doc: &XDocument, element: usize, name: &str) -> bool {
    matches!(
        &doc.nodes[element].kind,
        XKind::Element { name: en, default_ns, .. } if en == name && default_ns.is_empty()
    )
}

fn is_text_node(kind: &XKind) -> bool {
    matches!(kind, XKind::Text(_) | XKind::CData(_))
}

fn starts_text_run(doc: &XDocument, node: usize) -> bool {
    let Some(parent) = doc.nodes[node].parent else { return true };
    let list = doc.child_nodes(parent);
    let Some(idx) = list.iter().position(|n| *n == node) else { return true };
    if idx == 0 {
        return true;
    }
    !is_text_node(&doc.nodes[list[idx - 1]].kind)
}

fn descendants(doc: &XDocument, node: usize) -> Vec<usize> {
    let mut out = Vec::new();
    fn walk(doc: &XDocument, n: usize, out: &mut Vec<usize>) {
        for &c in doc.child_nodes(n) {
            out.push(c);
            walk(doc, c, out);
        }
    }
    walk(doc, node, &mut out);
    out
}

fn axis_nodes(doc: &XDocument, node: usize, axis: Axis) -> Vec<usize> {
    match axis {
        Axis::Child => doc.child_nodes(node).to_vec(),
        Axis::Descendant => descendants(doc, node),
        Axis::DescendantOrSelf => {
            let mut out = vec![node];
            out.extend(descendants(doc, node));
            out
        }
        Axis::SelfAxis => vec![node],
        Axis::Parent => doc.nodes[node].parent.into_iter().collect(),
        Axis::Ancestor => {
            let mut out = Vec::new();
            let mut p = doc.nodes[node].parent;
            while let Some(idx) = p {
                out.push(idx);
                p = doc.nodes[idx].parent;
            }
            out
        }
        Axis::AncestorOrSelf => {
            let mut out = Vec::new();
            let mut p = Some(node);
            while let Some(idx) = p {
                out.push(idx);
                p = doc.nodes[idx].parent;
            }
            out
        }
        Axis::FollowingSibling => siblings(doc, node, true),
        Axis::PrecedingSibling => siblings(doc, node, false),
        Axis::Attribute => attribute_axis(doc, node),
    }
}

fn siblings(doc: &XDocument, node: usize, following: bool) -> Vec<usize> {
    if matches!(doc.nodes[node].kind, XKind::Attribute { .. }) {
        return Vec::new();
    }
    let Some(parent) = doc.nodes[node].parent else { return Vec::new() };
    let list = doc.child_nodes(parent);
    let Some(idx) = list.iter().position(|n| *n == node) else { return Vec::new() };
    if following {
        list[idx + 1..].to_vec()
    } else if idx == 0 {
        Vec::new()
    } else {
        list[..idx].iter().rev().copied().collect()
    }
}

fn attribute_axis(doc: &XDocument, element: usize) -> Vec<usize> {
    doc.element_attrs(element)
        .iter()
        .filter(|a| {
            let name = match &doc.nodes[**a].kind {
                XKind::Attribute { name, .. } => name.as_str(),
                _ => return false,
            };
            name != "xmlns" && !name.starts_with("xmlns:")
        })
        .copied()
        .collect()
}

fn apply_predicates(doc: &XDocument, nodes: Vec<usize>, predicates: &[Predicate]) -> Result<Vec<usize>, XmlPathError> {
    let mut cur = nodes;
    for p in predicates {
        cur = match p {
            Predicate::Position(n) => {
                if *n >= 1 && (*n as usize) <= cur.len() {
                    vec![cur[*n as usize - 1]]
                } else {
                    Vec::new()
                }
            }
            Predicate::PositionUnreachable => Vec::new(),
            Predicate::Last => cur.last().copied().into_iter().collect(),
            Predicate::HasAttr(name) => cur
                .into_iter()
                .filter(|n| {
                    matches!(&doc.nodes[*n].kind, XKind::Element { .. })
                        && !is_ns_decl(doc, *n, name)
                        && doc.attr_value(*n, name).is_some()
                })
                .collect(),
            Predicate::HasChild(name) => cur
                .into_iter()
                .filter(|n| {
                    matches!(&doc.nodes[*n].kind, XKind::Element { .. })
                        && doc.child_nodes(*n).iter().any(|c| element_name_matches(doc, *c, name))
                })
                .collect(),
            Predicate::HasAnyChildElement => cur
                .into_iter()
                .filter(|n| {
                    matches!(&doc.nodes[*n].kind, XKind::Element { .. })
                        && doc.child_nodes(*n).iter().any(|c| matches!(&doc.nodes[*c].kind, XKind::Element { .. }))
                })
                .collect(),
            Predicate::HasAnyAttr => cur
                .into_iter()
                .filter(|n| matches!(&doc.nodes[*n].kind, XKind::Element { .. }) && !attribute_axis(doc, *n).is_empty())
                .collect(),
            Predicate::HasText => cur
                .into_iter()
                .filter(|n| {
                    matches!(&doc.nodes[*n].kind, XKind::Element { .. })
                        && doc.child_nodes(*n).iter().any(|c| is_text_node(&doc.nodes[*c].kind))
                })
                .collect(),
            Predicate::AttrCompare(name, value) => cur
                .into_iter()
                .filter(|n| {
                    if is_ns_decl(doc, *n, name) {
                        return false;
                    }
                    doc.attr_value(*n, name).map(|v| compare(&v, value)).unwrap_or(false)
                })
                .collect(),
            Predicate::TextCompare(value) => cur.into_iter().filter(|n| node_has_text_segment(doc, *n, value)).collect(),
            Predicate::SelfCompare(value) => cur.into_iter().filter(|n| compare(&doc.string_value(*n), value)).collect(),
            Predicate::ChildTextCompare(name, value) => cur
                .into_iter()
                .filter(|n| {
                    matches!(&doc.nodes[*n].kind, XKind::Element { .. })
                        && doc.child_nodes(*n).iter().any(|c| {
                            element_name_matches(doc, *c, name) && compare(&doc.string_value(*c), value)
                        })
                })
                .collect(),
        };
    }
    Ok(cur)
}

fn is_ns_decl(doc: &XDocument, element: usize, name: &str) -> bool {
    if !matches!(&doc.nodes[element].kind, XKind::Element { .. }) {
        return false;
    }
    name == "xmlns" || name.starts_with("xmlns:")
}

fn node_has_text_segment(doc: &XDocument, node: usize, value: &CompareValue) -> bool {
    let kids = doc.child_nodes(node);
    let mut idx = 0;
    while idx < kids.len() {
        if !is_text_node(&doc.nodes[kids[idx]].kind) {
            idx += 1;
            continue;
        }
        let mut sb = String::new();
        let mut j = idx;
        while j < kids.len() && is_text_node(&doc.nodes[kids[j]].kind) {
            match &doc.nodes[kids[j]].kind {
                XKind::Text(s) | XKind::CData(s) => sb.push_str(s),
                _ => {}
            }
            j += 1;
        }
        if compare(&sb, value) {
            return true;
        }
        idx = j;
    }
    false
}

fn compare(actual: &str, value: &CompareValue) -> bool {
    match value {
        CompareValue::Text(v) => actual == v,
        CompareValue::Num(n) => xpath_number(actual).map(|x| x == *n).unwrap_or(false),
    }
}

/// XPath 1.0 `number(string)`：去首尾 XML 空白后须是完整数值字面量（Kotlin `xpathNumber`，`XmlPath.kt:760-765`）。
fn xpath_number(text: &str) -> Option<f64> {
    let s = text.trim_matches(|c: char| matches!(c, ' ' | '\t' | '\r' | '\n'));
    if s.is_empty() {
        return None;
    }
    let b = s.as_bytes();
    let mut i = 0;
    if matches!(b.first(), Some(&b'-') | Some(&b'+')) {
        i = 1;
    }
    let mut before = 0;
    while i < b.len() && b[i].is_ascii_digit() {
        before += 1;
        i += 1;
    }
    let mut after = 0;
    if i < b.len() && b[i] == b'.' {
        i += 1;
        while i < b.len() && b[i].is_ascii_digit() {
            after += 1;
            i += 1;
        }
    }
    if i != b.len() || (before == 0 && after == 0) {
        return None;
    }
    s.parse::<f64>().ok()
}

// ---------------------------------------------------------------------------
// XML 文档池（XmlPool.kt）
// ---------------------------------------------------------------------------

/// 每 VM 一份的 XML 文档池（Kotlin `XmlPool`，`XmlPool.kt:21`）。区分大小写、保留创建顺序。
#[derive(Debug, Default)]
pub struct XmlPool {
    docs: HashMap<String, XDocument>,
    order: Vec<String>,
}

impl XmlPool {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn size(&self) -> usize {
        self.docs.len()
    }
    pub fn get(&self, key: &str) -> Option<&XDocument> {
        self.docs.get(key)
    }
    /// 可变取文档（XML_SET/ADDNODE/REMOVENODE/REPLACE 写侧核用；W28-L5r5）。
    pub fn get_mut(&mut self, key: &str) -> Option<&mut XDocument> {
        self.docs.get_mut(key)
    }
    pub fn contains(&self, key: &str) -> bool {
        self.docs.contains_key(key)
    }
    /// 放入/覆盖（`XML_REPLACE` 整文档替换路径，Kotlin `:34-36`）。
    pub fn put(&mut self, key: impl Into<String>, doc: XDocument) {
        let key = key.into();
        if !self.docs.contains_key(&key) {
            self.order.push(key.clone());
        }
        self.docs.insert(key, doc);
    }
    /// `XML_DOCUMENT` Create：已存在返回 false 且不覆盖（Kotlin `:39-43`）。
    pub fn create(&mut self, key: impl Into<String>, doc: XDocument) -> bool {
        let key = key.into();
        if self.docs.contains_key(&key) {
            return false;
        }
        self.order.push(key.clone());
        self.docs.insert(key, doc);
        true
    }
    /// `XML_RELEASE`：不存在返回 false（Kotlin `:46`）。
    pub fn release(&mut self, key: &str) -> bool {
        if self.docs.remove(key).is_some() {
            self.order.retain(|k| k != key);
            true
        } else {
            false
        }
    }
    pub fn clear(&mut self) {
        self.docs.clear();
        self.order.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc(xml: &str) -> XDocument {
        XDocument::parse(xml).unwrap()
    }

    fn names(doc: &XDocument, nodes: &[usize]) -> Vec<String> {
        nodes
            .iter()
            .map(|n| match &doc.nodes[*n].kind {
                XKind::Element { name, .. } => name.clone(),
                XKind::Attribute { name, .. } => format!("@{name}"),
                XKind::Text(s) => format!("#text:{s}"),
                _ => "?".to_string(),
            })
            .collect()
    }

    #[test]
    fn absolute_and_descendant_path() {
        let d = doc("<root><a><b/></a><a/></root>");
        let r = select(&d, "/root/a").unwrap();
        assert_eq!(names(&d, &r), vec!["a", "a"]);
        let r2 = select(&d, "//b").unwrap();
        assert_eq!(names(&d, &r2), vec!["b"]);
    }

    #[test]
    fn position_predicate_per_context_and_attr() {
        let d = doc("<root><a id='1'/><a id='2'/></root>");
        // //a[1] = 每个父的第 1 个 a（这里 root 下两个 a，取第一个）。
        let r = select(&d, "//a[1]").unwrap();
        assert_eq!(names(&d, &r), vec!["a"]);
        let r2 = select(&d, "/root/a[@id='2']").unwrap();
        assert_eq!(names(&d, &r2), vec!["a"]);
        let r3 = select(&d, "/root/a/@id").unwrap();
        assert_eq!(names(&d, &r3), vec!["@id", "@id"]);
    }

    #[test]
    fn oversized_numeric_position_predicate_is_explicitly_unreachable() {
        let huge = "9".repeat(200);
        assert!(matches!(parse_predicate(&huge, "a[999…]").unwrap(), Predicate::PositionUnreachable));
        let over_i32 = (i32::MAX as i64 + 1).to_string();
        assert!(matches!(parse_predicate(&over_i32, "a[2147483648]").unwrap(), Predicate::PositionUnreachable));
        let d = doc("<r><a>1</a><a>2</a></r>");
        assert!(select(&d, &format!("/r/a[{huge}]")).unwrap().is_empty());
        assert!(select(&d, &format!("/r/a[{over_i32}]")).unwrap().is_empty());
        // 边界 i32::MAX 仍是合法位置值但同样远超此文档长度；合法小位置不受影响。
        assert_eq!(select(&d, "/r/a[2]").unwrap().len(), 1);
    }

    #[test]
    fn prefix_name_errors_and_default_ns() {
        let d = doc("<r xmlns='urn:d'><c/></r>");
        // 默认 ns 下无前缀名测试合法但 0 命中（Kotlin XmlPath.kt:39-40），不是 Err。
        let r = select(&d, "/r").unwrap();
        assert!(r.is_empty());
        // 带前缀名字恒报错（无 namespace manager，Kotlin :32-38）。
        assert!(select(&d, "/a:b").is_err());
        // 属性名测试不受默认 ns 影响：用 `*` 元素步绕过元素名的 ns 约束后取 @a。
        let d2 = doc("<r xmlns='urn:d' a='1'/>");
        let r2 = select(&d2, "/*/@a").unwrap();
        assert_eq!(names(&d2, &r2), vec!["@a"]);
        // 而 /r 元素步本身受默认 ns 约束 ⇒ 0 命中（故 /r/@a 也为空）。
        assert!(select(&d2, "/r/@a").unwrap().is_empty());
    }

    #[test]
    fn xml_pool_create_release() {
        let mut pool = XmlPool::new();
        let d = doc("<r/>");
        assert!(pool.create("GDOC", d.clone()));
        assert!(!pool.create("GDOC", d));
        assert_eq!(pool.size(), 1);
        assert!(pool.release("GDOC"));
        assert!(!pool.release("GDOC"));
    }

    #[test]
    fn non_ascii_paths_and_predicates_never_mix_char_and_byte_offsets() {
        let d = doc("<根><名字/><a 名字='值'><名字>值</名字></a></根>");
        assert_eq!(names(&d, &select(&d, "//名字").unwrap()), vec!["名字", "名字"]);
        assert!(select(&d, "/根/a").is_ok());
        let by_attr = select(&d, "//a[@名字='值']").unwrap();
        assert_eq!(names(&d, &by_attr), vec!["a"]);
        let by_child = select(&d, "//a[名字='值']").unwrap();
        assert_eq!(names(&d, &by_child), vec!["a"]);
        let err = select(&d, "//a[名字!=1]").expect_err("!= stays unsupported");
        assert!(err.to_string().contains("不支持"), "{err}");
    }

    #[test]
    fn namespace_declarations_survive_serialization_and_roundtrip() {
        let source = "<r xmlns='urn:d' xmlns:p='urn:p' a='1'><p:c/><s xmlns=''><d/></s></r>";
        let d = doc(source);
        let out = crate::xpath_methods::outer_xml(&d, d.doc);
        assert_eq!(
            out,
            "<r a=\"1\" xmlns=\"urn:d\" xmlns:p=\"urn:p\"><p:c/><s xmlns=\"\"><d/></s></r>",
            "默认/前缀/复位声明必须保留（属性统一双引号）"
        );
        let reparsed = doc(&out);
        // 属性轴排除 xmlns 声明。
        assert_eq!(names(&reparsed, &select(&reparsed, "/*/@*").unwrap()), vec!["@a"]);
        assert_eq!(names(&reparsed, &select(&reparsed, "//d").unwrap()), vec!["d".to_string()]);
        assert!(select(&d, "//c").unwrap().is_empty(), "前缀声明恢复后 c 仍属命名空间");
    }

    #[test]
    fn child_name_predicates_obey_default_namespace_and_reset() {
        let d = doc("<r xmlns='urn:d'><c>x</c><s xmlns=''><c>y</c></s></r>");
        // 默认命名空间内无前缀 c 不命中谓词；复位 xmlns='' 后 s 下的 c 才是无命名空间。
        assert!(select(&d, "/*[c]").unwrap().is_empty());
        assert!(select(&d, "/*[c='x']").unwrap().is_empty());
        let hits = select(&d, "//s[c]").unwrap();
        assert_eq!(names(&d, &hits), vec!["s".to_string()]);
        let hits = select(&d, "//s[c='y']").unwrap();
        assert_eq!(names(&d, &hits), vec!["s".to_string()]);
    }

    #[test]
    fn parser_keeps_comments_and_rejects_excessive_depth() {
        let d = doc("<r><!--keep--><a>1</a></r>");
        assert!(select(&d, "//comment()").unwrap().len() == 1);
        assert!(crate::xpath_methods::outer_xml(&d, d.doc).contains("<!--keep-->"));
        let deep = format!("{}{}", "<a>".repeat(MAX_ELEMENT_DEPTH + 1), "</a>".repeat(MAX_ELEMENT_DEPTH + 1));
        let e = XDocument::parse(&deep).expect_err("depth must be bounded");
        assert!(e.contains("嵌套过深"), "{e}");
    }
}
