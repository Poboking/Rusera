//! XML 导入/导出用的最小 DOM + 路径/文件助手。
//!
//! 语义锚：`core-vm/.../core/xml/XmlParser.kt` / `XmlNode.kt`（`innerText` 只拼 Text/CData，
//! `innerXml` = 子节点 OuterXml；`preserveWhitespace=false` 丢纯空白文本节点）与
//! `SqlXmlMethods.kt:29-30,443-455,503-513`（`XmlText(raw).outerXml()` 文本转义、
//! FileOps 相对根路径）。解析器本身用 xml-rs（成熟库，AGENTS 规则 13）；错误文案尾部来自
//! xml-rs 而非 Kotlin `XmlParseException`（TODO(verify)，前缀逐字对齐）。
use std::path::Path;

use ::xml::name::OwnedName;
pub(crate) use ::xml::reader::XmlEvent;
use ::xml::reader::ParserConfig;
use crate::xpath::MAX_ELEMENT_DEPTH;

/// 文档节点（只建 SQL XML 导入需要的五种）。
#[derive(Clone, Debug)]
pub(crate) enum XmlNode {
    Element(XmlElement),
    Text(String),
    CData(String),
    Comment(String),
    ProcessingInstruction { name: String, data: String },
}

#[derive(Clone, Debug)]
pub(crate) struct XmlElement {
    /// 带前缀的完整名（`xs:element`、`p`）。
    pub(crate) name: String,
    /// `(完整属性名, 值)`；带前缀属性保留 `msdata:DataType` 形态。
    pub(crate) attributes: Vec<(String, String)>,
    pub(crate) children: Vec<XmlNode>,
    /// `.NET XmlElement.IsEmpty`：源为自闭合 `<a/>`（或新建元素）⇒ true；
    /// 源为显式空开闭 `<a></a>` ⇒ false，此后即使无子节点也序列化回 `<a></a>`
    /// （Kotlin `XmlNode.kt:13-17,151-161,286-293`；`XmlParser.kt:167-171`）。
    pub(crate) is_empty_element: bool,
}

impl Default for XmlElement {
    fn default() -> Self {
        Self {
            name: String::new(),
            attributes: Vec::new(),
            children: Vec::new(),
            is_empty_element: true,
        }
    }
}

pub(crate) struct XmlDocument {
    root: Option<XmlElement>,
}

impl XmlDocument {
    pub(crate) fn root(&self) -> Option<&XmlElement> {
        self.root.as_ref()
    }
}

pub(crate) fn full_name(name: &OwnedName) -> String {
    match &name.prefix {
        Some(prefix) => format!("{prefix}:{}", name.local_name),
        None => name.local_name.clone(),
    }
}

pub(crate) fn is_xml_whitespace(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| matches!(c, ' ' | '\t' | '\n' | '\r'))
}

/// 跳过 `<!...>` 声明（含 `<!DOCTYPE ... [ ... ]>` 内部子集）。
/// 引号内的 `>`/`[`/`]` 与子集内的注释/PI 不参与定界；返回声明结束后的字节下标。
fn skip_markup_declaration(b: &[u8], start: usize) -> Option<usize> {
    let n = b.len();
    let mut j = start + 2;
    let mut brackets = 0usize;
    let mut quote = 0u8;
    while j < n {
        if quote != 0 {
            if b[j] == quote {
                quote = 0;
            }
            j += 1;
            continue;
        }
        if b[j..].starts_with(b"<!--") {
            let rel = b[j + 4..].windows(3).position(|w| w == b"-->")?;
            j = j + 4 + rel + 3;
            continue;
        }
        if b[j..].starts_with(b"<?") {
            let rel = b[j + 2..].windows(2).position(|w| w == b"?>")?;
            j = j + 2 + rel + 2;
            continue;
        }
        match b[j] {
            b'"' | b'\'' => quote = b[j],
            b'[' => brackets += 1,
            b']' => brackets = brackets.saturating_sub(1),
            b'>' if brackets == 0 => return Some(j + 1),
            _ => {}
        }
        j += 1;
    }
    None
}

/// 按文档顺序预扫描每个**起始标签**是否自闭合（`<a/>`），与 [`parse_document`] 的
/// xml-rs StartElement 事件一一对应（结束标签 `</a>` 不计数）。xml-rs 事件流不保留
/// `<a/>` 与 `<a></a>` 的语法区别，而 .NET/Kotlin 的 `XmlElement.IsEmpty` 要求显式空
/// 开闭标签序列化回 `<a></a>`（`XmlNode.kt:13-17,151-161,286-293`）。注释/CDATA/PI/
/// DOCTYPE（含内部子集）整段跳过；属性值内的 `>`、`/` 不参与判定。
/// 任何未闭合构造都显式报错，绝不返回截断的对齐表。
fn scan_self_closing(text: &str) -> Result<Vec<bool>, String> {
    let b = text.as_bytes();
    let n = b.len();
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < n {
        if b[i] != b'<' {
            i += 1;
            continue;
        }
        if b[i..].starts_with(b"<!--") {
            if let Some(rel) = b[i + 4..].windows(3).position(|w| w == b"-->") {
                i = i + 4 + rel + 3;
            } else {
                return Err("XML 自闭合预扫描失败：注释未闭合".to_string());
            }
            continue;
        }
        if b[i..].starts_with(b"<![CDATA[") {
            if let Some(rel) = b[i + 9..].windows(3).position(|w| w == b"]]>") {
                i = i + 9 + rel + 3;
            } else {
                return Err("XML 自闭合预扫描失败：CDATA 未闭合".to_string());
            }
            continue;
        }
        if b[i..].starts_with(b"<?") {
            if let Some(rel) = b[i + 2..].windows(2).position(|w| w == b"?>") {
                i = i + 2 + rel + 2;
            } else {
                return Err("XML 自闭合预扫描失败：处理指令未闭合".to_string());
            }
            continue;
        }
        if b[i..].starts_with(b"<!") {
            // DOCTYPE 可带 `[ <!ENTITY ...> ]` 内部子集；必须整段跳过而非停在子集内首个 `>`。
            let Some(next) = skip_markup_declaration(b, i) else {
                return Err("XML 自闭合预扫描失败：声明未闭合".to_string());
            };
            i = next;
            continue;
        }
        if i + 1 < n && b[i + 1] == b'/' {
            // 结束标签 `</a>`：跳到 `>`，不计数。
            if let Some(rel) = b[i..].iter().position(|&c| c == b'>') {
                i += rel + 1;
            } else {
                return Err("XML 自闭合预扫描失败：结束标签未闭合".to_string());
            }
            continue;
        }
        // 普通起始标签：引号外找结束 `>`，检查其前一个非空白字节是否为 `/`。
        let mut j = i + 1;
        let mut quote = 0u8;
        let mut gt = None;
        while j < n {
            let c = b[j];
            if quote != 0 {
                if c == quote {
                    quote = 0;
                }
            } else {
                match c {
                    b'"' | b'\'' => quote = c,
                    b'>' => {
                        gt = Some(j);
                        break;
                    }
                    _ => {}
                }
            }
            j += 1;
        }
        let Some(gt) = gt else {
            return Err("XML 自闭合预扫描失败：起始标签未闭合".to_string());
        };
        let mut k = gt;
        while k > i + 1 && matches!(b[k - 1], b' ' | b'\t' | b'\n' | b'\r') {
            k -= 1;
        }
        out.push(k > i + 1 && b[k - 1] == b'/');
        i = gt + 1;
    }
    Ok(out)
}

/// `XmlParser.parse(text, preserveWhitespace)`：`preserveWhitespace=false` 时丢纯空白文本节点
/// （对应 Kotlin 解析器的 `Whitespace` 丢弃；CDATA 原样保留）。
pub(crate) fn parse_document(
    text: &str,
    preserve_whitespace: bool,
) -> Result<XmlDocument, String> {
    // xml-rs 事件流不保留 `<a/>` 与 `<a></a>` 的语法区别；按文档顺序预扫描每个起始标签的
    // 自闭合性，与下方 StartElement 事件一一对应（结束标签不计数）。
    let self_closing = scan_self_closing(text)?;
    let mut sc_idx = 0usize;
    let mut stack: Vec<XmlElement> = Vec::new();
    let mut root: Option<XmlElement> = None;
    let reader = ParserConfig::new()
        .ignore_comments(false)
        .create_reader(text.as_bytes());
    for event in reader {
        let event = event.map_err(|e| e.to_string())?;
        match event {
            XmlEvent::StartElement {
                name, attributes, ..
            } => {
                if stack.len() >= MAX_ELEMENT_DEPTH {
                    return Err("XML 嵌套过深".to_string());
                }
                let Some(&is_empty_element) = self_closing.get(sc_idx) else {
                    return Err("XML 自闭合预扫描与解析事件失配".to_string());
                };
                sc_idx += 1;
                let mut element = XmlElement {
                    name: full_name(&name),
                    attributes: Vec::with_capacity(attributes.len()),
                    children: Vec::new(),
                    is_empty_element,
                };
                for attr in attributes {
                    element
                        .attributes
                        .push((full_name(&attr.name), attr.value));
                }
                stack.push(element);
            }
            XmlEvent::EndElement { .. } => {
                let Some(element) = stack.pop() else {
                    return Err("XML 标签不匹配".to_string());
                };
                match stack.last_mut() {
                    Some(parent) => parent.children.push(XmlNode::Element(element)),
                    None => {
                        if root.is_none() {
                            root = Some(element);
                        } else {
                            return Err("XML 存在多个根元素".to_string());
                        }
                    }
                }
            }
            XmlEvent::Characters(s) => {
                if let Some(current) = stack.last_mut() {
                    if preserve_whitespace || !is_xml_whitespace(&s) {
                        current.children.push(XmlNode::Text(s));
                    }
                }
            }
            XmlEvent::Whitespace(s) => {
                if preserve_whitespace {
                    if let Some(current) = stack.last_mut() {
                        current.children.push(XmlNode::Text(s));
                    }
                }
            }
            XmlEvent::CData(s) => {
                if let Some(current) = stack.last_mut() {
                    current.children.push(XmlNode::CData(s));
                }
            }
            XmlEvent::Comment(s) => {
                if let Some(current) = stack.last_mut() {
                    current.children.push(XmlNode::Comment(s));
                }
            }
            XmlEvent::ProcessingInstruction { name, data } => {
                if let Some(current) = stack.last_mut() {
                    current
                        .children
                        .push(XmlNode::ProcessingInstruction {
                            name,
                            data: data.unwrap_or_default(),
                        });
                }
            }
            _ => {}
        }
    }
        if !stack.is_empty() {
            return Err("XML 文档未闭合".to_string());
        }
        if sc_idx != self_closing.len() {
            return Err("XML 自闭合预扫描与解析事件失配".to_string());
        }
        Ok(XmlDocument { root })
}

/// InnerText 遍历的统一抽象：`sql::xml` 的树与 XPath arena 都只暴露「本节点文本叶」与
/// 「把子节点交给递归回调」，遍历/拼接算法只保留在 [`append_inner_text`] 一份。
pub(crate) trait XmlTextTree: Sized {
    /// 文本叶返回自身内容；元素/文档等非叶返回 `None`。
    fn own_text(&self) -> Option<&str> {
        None
    }
    /// 按文档顺序遍历直接子节点：文本直接追加，元素/文档等交给 `recurse`，注释/PI 忽略。
    fn visit_children(&self, out: &mut String, recurse: &mut dyn FnMut(&Self, &mut String));
}

pub(crate) fn append_inner_text<T: XmlTextTree>(node: &T, out: &mut String) {
    if let Some(text) = node.own_text() {
        out.push_str(text);
        return;
    }
    node.visit_children(out, &mut |child, out| {
        append_inner_text(child, out);
    });
}

pub(crate) fn inner_text_of<T: XmlTextTree>(node: &T) -> String {
    let mut out = String::new();
    append_inner_text(node, &mut out);
    out
}

impl XmlTextTree for XmlElement {
    fn visit_children(&self, out: &mut String, recurse: &mut dyn FnMut(&Self, &mut String)) {
        for node in &self.children {
            match node {
                XmlNode::Text(s) | XmlNode::CData(s) => out.push_str(s),
                XmlNode::Element(child) => recurse(child, out),
                XmlNode::Comment(_) | XmlNode::ProcessingInstruction { .. } => {}
            }
        }
    }
}

/// `.NET XmlNode.InnerText`：拼接全部后代 Text/CData；注释/PI 不计入。
pub(crate) fn inner_text(element: &XmlElement) -> String {
    inner_text_of(element)
}

/// `.NET XmlNode.InnerXml`：子节点 OuterXml 串接。
pub(crate) fn inner_xml(element: &XmlElement) -> String {
    let mut out = String::new();
    for node in &element.children {
        write_outer(node, &mut out);
    }
    out
}

fn write_outer(node: &XmlNode, out: &mut String) {
    match node {
        XmlNode::Element(e) => write_element(e, out),
        XmlNode::Text(s) => out.push_str(&escape_xml_text(s)),
        XmlNode::CData(s) => {
            out.push_str("<![CDATA[");
            out.push_str(s);
            out.push_str("]]>");
        }
        XmlNode::Comment(s) => {
            out.push_str("<!--");
            out.push_str(s);
            out.push_str("-->");
        }
        XmlNode::ProcessingInstruction { name, data } => {
            out.push_str("<?");
            out.push_str(name);
            if !data.is_empty() {
                out.push(' ');
                out.push_str(data);
            }
            out.push_str("?>");
        }
    }
}

fn write_element(element: &XmlElement, out: &mut String) {
    out.push('<');
    out.push_str(&element.name);
    for (name, value) in &element.attributes {
        out.push(' ');
        out.push_str(name);
        out.push_str("=\"");
        out.push_str(&escape_xml_attr_value(value));
        out.push('"');
    }
    if element.children.is_empty() && element.is_empty_element {
        // 仅自闭合/新建空元素写 `<a />`；源为显式 `<a></a>`（is_empty_element=false）
        // 即使无子节点也写开闭标签（Kotlin XmlNode.kt:13-17,286-293；XmlParser.kt:167-171）。
        out.push_str(" />");
        return;
    }
    out.push('>');
    for child in &element.children {
        write_outer(child, out);
    }
    out.push_str("</");
    out.push_str(&element.name);
    out.push('>');
}

/// `XmlText(raw).outerXml()`：`& < >` 转义；除 `\t`/`\n`/`\r` 外的 <0x20 控制符编 `&#xHEX;`。
pub(crate) fn push_escaped_xml_text(raw: &str, out: &mut String) {
    for c in raw.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '\t' | '\n' | '\r' => out.push(c),
            c if (c as u32) < 0x20 => out.push_str(&format!("&#x{:X};", c as u32)),
            c => out.push(c),
        }
    }
}

pub(crate) fn escape_xml_text(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    push_escaped_xml_text(raw, &mut out);
    out
}

/// 属性值转义：文本规则 + 双引号 + `\r`/`\n` 字符引用（`\t` 原样）。
pub(crate) fn push_escaped_xml_attr_value(raw: &str, out: &mut String) {
    for c in raw.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\r' => out.push_str("&#xD;"),
            '\n' => out.push_str("&#xA;"),
            '\t' => out.push('\t'),
            c if (c as u32) < 0x20 => out.push_str(&format!("&#x{:X};", c as u32)),
            c => out.push(c),
        }
    }
}

pub(crate) fn escape_xml_attr_value(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    push_escaped_xml_attr_value(raw, &mut out);
    out
}

/// FileOps 相对根解析：`root.resolve(raw).normalize()`；越出根（或空路径）返回 None。
pub(crate) fn resolve_under(root: &Path, raw: &str) -> Option<std::path::PathBuf> {
    if raw.is_empty() {
        return None;
    }
    let unified = raw.replace('\\', "/");
    let candidate = {
        let path = Path::new(&unified);
        if path.is_absolute() {
            path.to_path_buf()
        } else {
            root.join(path)
        }
    };
    let normalized = crate::path::normalize_root(&candidate);
    if normalized.starts_with(root) {
        Some(normalized)
    } else {
        None
    }
}

/// FileOps.readText：解析失败/文件缺失/越根/非法 UTF-8 → None；严格解码 UTF-8（去 BOM）。
/// 绝不把坏字节替换成 U+FFFD 后导入数据库；需要 CP932 的调用方应在宿主读取层转码后传入。
pub(crate) fn read_text(root: &Path, raw: &str) -> Option<String> {
    let path = resolve_under(root, raw)?;
    if !path.is_file() {
        return None;
    }
    let bytes = std::fs::read(&path).ok()?;
    let bytes = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(&bytes);
    std::str::from_utf8(bytes).ok().map(str::to_owned)
}

/// FileOps.writeText(append=false)：同目录临时文件写完并 fsync 后原子替换，失败保留旧档。
pub(crate) fn write_text(root: &Path, raw: &str, text: &str) -> bool {
    let Some(path) = resolve_under(root, raw) else {
        return false;
    };
    crate::driver::atomic_replace_bytes(&path, text.as_bytes()).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn inner_xml_of_root(text: &str) -> String {
        let doc = parse_document(text, false).expect("parse");
        inner_xml(doc.root().expect("root"))
    }

    #[test]
    fn explicit_empty_open_close_preserved_like_dotnet() {
        // `<a/>` 自闭合 → `<a />`；`<b></b>` 显式空开闭与带属性显式空标签保留开闭
        // （Kotlin XmlNode.kt:13-17,286-293；XmlParser.kt:167-171）。
        let out = inner_xml_of_root("<root><a/><b></b><c x=\"1\"></c><d>t</d></root>");
        assert_eq!(out, "<a /><b></b><c x=\"1\"></c><d>t</d>");
    }

    #[test]
    fn scan_counts_only_real_start_tags() {
        // 注释/CDATA/PI 内的伪标签不计数；结束标签不计数；真实起始标签按序给标志。
        let flags =
            scan_self_closing("<root><!-- <x/> --><![CDATA[<y/>]]><?pi z?><a></a><b/>").unwrap();
        assert_eq!(flags, vec![false, false, true]);
    }

    #[test]
    fn doctype_internal_subset_keeps_self_closing_alignment() {
        // 内部子集里的 <!ENTITY ...> 与引号内 <a/> 不是起始标签；声明按方括号平衡整段跳过。
        let text = "<!DOCTYPE root [ <!ENTITY e \"<a/>\"> <!-- > ] --> ]><root><a></a><b/></root>";
        let flags = scan_self_closing(text).unwrap();
        assert_eq!(flags, vec![false, false, true]);
        let doc = parse_document(text, false).expect("xml-rs parses DOCTYPE internal subset");
        // 显式 <a></a> 保留开闭标签，自闭合 <b> 写 <b />；两者不因 DTD 内的伪 <a/> 错位。
        assert_eq!(inner_xml(doc.root().unwrap()), "<a></a><b />");
    }

    #[test]
    fn unterminated_pre_scan_construct_is_an_error_not_truncation() {
        assert!(scan_self_closing("<root><!-- never closed").is_err());
        assert!(scan_self_closing("<root><a").is_err());
        assert!(scan_self_closing("<!DOCTYPE root [ <!ENTITY e 'x'>").is_err());
        assert!(parse_document("<root><!-- never closed", false).is_err());
    }
}
