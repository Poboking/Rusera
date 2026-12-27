//! SQL XML 导入/导出五个函数的宿主实现。
//!
//! 语义锚：
//! - `SQL_IMPORT_MAP_XML`：`SqlMethods.kt:276-312`（注册/参数/连接未连接返 0）、`:564-645`
//!   （`importKeyValueRows` 显式事务、`parseMapXml`）；
//! - `SQL_IMPORT_DT_XML` / `SQL_EXPORT_DT_XML` / `SQL_EXPORT_MAP_XML` / `SQL_IMPORT_XML_CUSTOM`：
//!   `SqlXmlMethods.kt:32-222`（流程）与 `:229-437`（schema/rows/SQL/映射/收集）、
//!   `:443-513`（文件、事务、文案、转义、标识符引用）。
use std::collections::HashSet;

use rusera_vm_types::{ErbError, Value};
use rusqlite::Connection;

use crate::driver::{self, connection_key, SqlValue};
use crate::format::{arg_text, code_err, SqlBind};
use crate::xml::{self, full_name, is_xml_whitespace, XmlElement, XmlEvent, XmlNode};
use ::xml::reader::ParserConfig;
use crate::RustSqlitePort;

const XML_DECLARATION: &str = "<?xml version=\"1.0\" encoding=\"utf-8\"?>";

/// `SqlXmlMethods.kt:229` `DtColumn`：列名、是否 INTEGER、是否 `id` 主键。
struct DtColumn {
    name: String,
    integer: bool,
    primary_key: bool,
}

/// reader 取列的失败：CodeEE 原样传播，驱动原生失败按 Kotlin `SqlNativeException` 被导出
/// 函数 catch 成 `exportFailure`。
enum XmlErr {
    Code(ErbError),
    Native(String),
}

fn export_failure(prefix: &str, fname: &str, err: XmlErr) -> ErbError {
    match err {
        XmlErr::Code(e) => e,
        XmlErr::Native(msg) => code_err(format!("{prefix}：{fname}：{msg}")),
    }
}

/// `SqlXmlMethods.kt:504` `quoteIdentifier`：双引号包、内部双引号成对转义。
fn quote_identifier(raw: &str) -> String {
    let mut quoted = String::with_capacity(raw.len() + 2);
    quoted.push('"');
    for c in raw.chars() {
        if c == '"' {
            quoted.push('"');
        }
        quoted.push(c);
    }
    quoted.push('"');
    quoted
}

fn find_attr<'a>(element: &'a XmlElement, name: &str) -> Option<&'a str> {
    element
        .attributes
        .iter()
        .find(|(k, _)| k == name)
        .map(|(_, v)| v.as_str())
}

fn collect_elements_ref<'a>(element: &'a XmlElement, out: &mut Vec<&'a XmlElement>) {
    out.push(element);
    for child in &element.children {
        if let XmlNode::Element(e) = child {
            collect_elements_ref(e, out);
        }
    }
}

fn collect_named_ref<'a>(element: &'a XmlElement, name: &str, out: &mut Vec<&'a XmlElement>) {
    if element.name == name {
        out.push(element);
    }
    for child in &element.children {
        if let XmlNode::Element(e) = child {
            collect_named_ref(e, name, out);
        }
    }
}

fn is_integer_column(declared: Option<&str>, ms_type: Option<&str>) -> bool {
    if matches!(ms_type, Some("System.Int64") | Some("System.Int32")) {
        return true;
    }
    matches!(
        declared,
        Some("xs:long") | Some("xs:int") | Some("xs:integer") | Some("xs:short") | Some("xs:byte")
    )
}

// ── DT schema / rows 解析（SqlXmlMethods.kt:229-290） ─────────────────────

fn parse_dt_schema(text: &str, path: &str, fname: &str) -> Result<Vec<DtColumn>, ErbError> {
    let doc = xml::parse_document(text, true).map_err(|msg| {
        code_err(format!(
            "流式导入 DT XML 失败：{fname}：XML 解析失败（{path}）：{msg}"
        ))
    })?;
    let mut elements: Vec<&XmlElement> = Vec::new();
    if let Some(root) = doc.root() {
        collect_elements_ref(root, &mut elements);
    }
    let mut columns: Vec<DtColumn> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for element in elements {
        let Some(name) = find_attr(element, "name").map(str::to_string) else {
            continue;
        };
        let declared = find_attr(element, "type");
        let ms_type = find_attr(element, "msdata:DataType");
        let local = element
            .name
            .split_once(':')
            .map(|(_, rest)| rest)
            .unwrap_or(&element.name);
        if local != "element" || (declared.is_none() && ms_type.is_none()) {
            continue;
        }
        let column = DtColumn {
            integer: is_integer_column(declared, ms_type),
            primary_key: name.eq_ignore_ascii_case("id"),
            name,
        };
        if seen.insert(column.name.clone()) {
            columns.push(column);
        }
    }
    if columns.is_empty() {
        return Err(code_err(format!(
            "流式导入 DT XML 失败：{fname}：架构文件 {path} 没有找到列定义"
        )));
    }
    Ok(columns)
}

fn parse_dt_rows(
    text: &str,
    path: &str,
    table_name: &str,
    columns: &[DtColumn],
    fname: &str,
) -> Result<Vec<Vec<Option<String>>>, ErbError> {
    let doc = xml::parse_document(text, true).map_err(|msg| {
        code_err(format!(
            "流式导入 DT XML 失败：{fname}：XML 解析失败（{path}）：{msg}"
        ))
    })?;
    let mut rows: Vec<&XmlElement> = Vec::new();
    if let Some(root) = doc.root() {
        collect_named_ref(root, table_name, &mut rows);
    }
    Ok(rows
        .iter()
        .map(|row| {
            columns
                .iter()
                .map(|column| {
                    let exact = row.children.iter().find_map(|child| match child {
                        XmlNode::Element(e) if e.name == column.name => Some(e),
                        _ => None,
                    });
                    let cell = exact.or_else(|| {
                        row.children.iter().find_map(|child| match child {
                            XmlNode::Element(e) if e.name.eq_ignore_ascii_case(&column.name) => {
                                Some(e)
                            }
                            _ => None,
                        })
                    });
                    cell.map(xml::inner_text)
                })
                .collect()
        })
        .collect())
}

fn build_create_table_sql(quoted_table: &str, columns: &[DtColumn]) -> String {
    let defs: Vec<String> = columns
        .iter()
        .map(|column| {
            let ty = if column.integer { "INTEGER" } else { "TEXT" };
            let pk = if column.primary_key { " PRIMARY KEY" } else { "" };
            format!("{} {ty}{pk}", quote_identifier(&column.name))
        })
        .collect();
    format!(
        "CREATE TABLE IF NOT EXISTS {quoted_table} ({})",
        defs.join(", ")
    )
}

fn build_insert_sql(quoted_table: &str, columns: &[DtColumn]) -> String {
    let names: Vec<String> = columns
        .iter()
        .map(|column| quote_identifier(&column.name))
        .collect();
    let placeholders: Vec<String> = (0..columns.len()).map(|i| format!("@{i}")).collect();
    format!(
        "INSERT OR REPLACE INTO {quoted_table} ({}) VALUES ({})",
        names.join(", "),
        placeholders.join(", ")
    )
}

fn build_dt_schema(table_name: &str, columns: &[DtColumn]) -> String {
    let table = xml::escape_xml_text(table_name).replace('"', "&quot;");
    let mut text = String::new();
    text.push_str(XML_DECLARATION);
    text.push('\n');
    text.push_str(&format!(
        "<xs:schema id=\"{table}\" xmlns=\"\" xmlns:xs=\"http://www.w3.org/2001/XMLSchema\" xmlns:msdata=\"urn:schemas-microsoft-com:xml-msdata\">\n"
    ));
    text.push_str(&format!(
        "  <xs:element name=\"{table}\" msdata:IsDataSet=\"true\">\n"
    ));
    text.push_str("    <xs:complexType>\n");
    text.push_str("      <xs:choice minOccurs=\"0\" maxOccurs=\"unbounded\">\n");
    text.push_str(&format!("        <xs:element name=\"{table}\">\n"));
    text.push_str("          <xs:complexType>\n");
    text.push_str("            <xs:sequence>\n");
    for column in columns {
        let name = xml::escape_xml_text(&column.name).replace('"', "&quot;");
        text.push_str(&format!("              <xs:element name=\"{name}\""));
        if column.integer {
            text.push_str(" msdata:DataType=\"System.Int64\" type=\"xs:long\"");
        } else {
            text.push_str(" type=\"xs:string\"");
        }
        text.push_str(" minOccurs=\"0\" />\n");
    }
    text.push_str("            </xs:sequence>\n");
    text.push_str("          </xs:complexType>\n");
    text.push_str("        </xs:element>\n");
    text.push_str("      </xs:choice>\n");
    text.push_str("    </xs:complexType>\n");
    text.push_str("  </xs:element>\n");
    text.push_str("</xs:schema>\n");
    text
}

// ── 通用 XML 导入映射（SqlXmlMethods.kt:389-423） ────────────────────────

fn parse_mappings(raw: &str, fname: &str) -> Result<Vec<(String, String)>, ErbError> {
    let mut mapping: Vec<(String, String)> = Vec::new();
    for entry in raw.split(',') {
        let eq = entry.find('=');
        let bad_shape = matches!(eq, None | Some(0)) || eq.is_some_and(|i| i + 1 == entry.len());
        let Some(eq) = eq else {
            return Err(code_err(format!(
                "自定义 XML 导入失败：{fname}：列映射 \"{raw}\" 不是 Col=表达式 形态"
            )));
        };
        if bad_shape {
            return Err(code_err(format!(
                "自定义 XML 导入失败：{fname}：列映射 \"{raw}\" 不是 Col=表达式 形态"
            )));
        }
        let key = entry[..eq].trim();
        let expression = entry[eq + 1..].trim();
        if key.is_empty() || expression.is_empty() {
            return Err(code_err(format!(
                "自定义 XML 导入失败：{fname}：列映射 \"{raw}\" 含空列名或空表达式"
            )));
        }
        if let Some(existing) = mapping.iter_mut().find(|(k, _)| k == key) {
            existing.1 = expression.to_string();
        } else {
            mapping.push((key.to_string(), expression.to_string()));
        }
    }
    if mapping.is_empty() {
        return Err(code_err(format!(
            "自定义 XML 导入失败：{fname}：列映射为空"
        )));
    }
    Ok(mapping)
}

fn select_node<'a>(start: &'a XmlElement, path: &str) -> Option<&'a XmlElement> {
    let mut current = start;
    for segment in path.split('/') {
        let name = segment.trim();
        if name.is_empty() || name == "." {
            continue;
        }
        current = current.children.iter().find_map(|child| match child {
            XmlNode::Element(e) if e.name == name => Some(e),
            _ => None,
        })?;
    }
    Some(current)
}

fn evaluate_mapping(row: &XmlElement, expression: &str) -> Option<String> {
    if let Some(attr) = expression.strip_prefix('@') {
        return find_attr(row, attr).map(str::to_string);
    }
    if let Some(path) = expression.strip_suffix("(xml)") {
        return select_node(row, path).map(xml::inner_xml);
    }
    select_node(row, expression).map(xml::inner_text)
}

// ── MAP XML（SqlMethods.kt:564-645） ─────────────────────────────────────

/// MAP XML 专用流式提取：只保留根直接子条目（对齐 DOM 版遍历 `root.children` 且不校验
/// 条目标签名）下的直接子 `<k>`/`<v>` 文本，跳过通用 DOM 构建（`parse_document` 的
/// 自闭合预扫与全量元素/属性/子节点分配）。文本语义与 `parse_document(preserve_whitespace=false)`
/// 加 `inner_text` 一致：纯空白 Characters 与 Whitespace 事件丢弃，CData 保留，k/v 内嵌套
/// 元素的 Text/CData 递归累积，注释/PI/属性不计；k/v 各取第一个（对齐 `find_map`）。
fn parse_map_pairs_stream(text: &str) -> Result<Option<Vec<(String, String)>>, String> {
    #[derive(Clone, Copy)]
    enum KvKind {
        Key,
        Val,
    }

    let mut pairs: Vec<(String, String)> = Vec::new();
    let mut depth = 0usize;
    let mut root_seen = false;
    let mut entry_active = false;
    let mut key_buf: Option<String> = None;
    let mut val_buf: Option<String> = None;
    let mut kv: Option<(KvKind, usize)> = None;

    let reader = ParserConfig::new()
        .ignore_comments(false)
        .create_reader(text.as_bytes());
    for event in reader {
        let event = event.map_err(|e| e.to_string())?;
        match event {
            XmlEvent::StartElement { name, .. } => {
                depth += 1;
                if depth == 1 {
                    if root_seen {
                        return Err("XML 存在多个根元素".to_string());
                    }
                    root_seen = true;
                } else if depth == 2 {
                    // 根的直接子元素即条目候选（DOM 版不校验标签名）。
                    entry_active = true;
                    key_buf = None;
                    val_buf = None;
                    kv = None;
                } else if entry_active && depth == 3 {
                    let tag = full_name(&name);
                    if tag == "k" && key_buf.is_none() {
                        key_buf = Some(String::new());
                        kv = Some((KvKind::Key, depth));
                    } else if tag == "v" && val_buf.is_none() {
                        val_buf = Some(String::new());
                        kv = Some((KvKind::Val, depth));
                    }
                }
            }
            XmlEvent::EndElement { .. } => {
                if let Some((_, kv_depth)) = kv {
                    if depth == kv_depth {
                        kv = None;
                    }
                }
                if entry_active && depth == 2 {
                    if let (Some(k), Some(v)) = (key_buf.take(), val_buf.take()) {
                        pairs.push((k, v));
                    }
                    entry_active = false;
                    key_buf = None;
                    val_buf = None;
                    kv = None;
                }
                depth -= 1;
            }
            XmlEvent::Characters(s) => {
                if let Some((kind, _)) = kv {
                    if !is_xml_whitespace(&s) {
                        if let Some(buf) = match kind {
                            KvKind::Key => key_buf.as_mut(),
                            KvKind::Val => val_buf.as_mut(),
                        } {
                            buf.push_str(&s);
                        }
                    }
                }
            }
            XmlEvent::CData(s) => {
                if let Some((kind, _)) = kv {
                    if let Some(buf) = match kind {
                        KvKind::Key => key_buf.as_mut(),
                        KvKind::Val => val_buf.as_mut(),
                    } {
                        buf.push_str(&s);
                    }
                }
            }
            XmlEvent::Whitespace(_) => {
                // preserve_whitespace=false：元素间纯空白不进 innerText。
            }
            _ => {}
        }
    }
    if !root_seen {
        return Ok(None);
    }
    Ok(Some(pairs))
}

fn parse_map_xml(text: &str, path: &str) -> Result<Vec<(String, String)>, ErbError> {
    let pairs = match parse_map_pairs_stream(text) {
        Ok(Some(pairs)) => pairs,
        Ok(None) => {
            return Err(code_err(format!(
                "函数 SQL_IMPORT_MAP_XML：{path} 没有根元素"
            )));
        }
        Err(msg) => {
            return Err(code_err(format!(
                "函数 SQL_IMPORT_MAP_XML：XML 解析失败（{path}）：{msg}"
            )));
        }
    };
    if pairs.is_empty() {
        return Err(code_err(format!(
            "函数 SQL_IMPORT_MAP_XML：{path} 里没有找到 <p><k>..</k><v>..</v></p> 键值对"
        )));
    }
    Ok(pairs)
}

impl RustSqlitePort {
    // ── 内部 reader/nonquery 助手 ────────────────────────────────────────

    fn xml_open_reader(&mut self, key: &str, sql: &str) -> Result<i64, String> {
        self.driver.open_reader(key, sql, &[])
    }

    fn xml_close_handle(&mut self, handle: i64) {
        let _ = self.driver.close_reader(handle);
    }

    fn xml_reader_read_step(&mut self, handle: i64) -> Option<Result<bool, String>> {
        self.driver.reader_read(handle)
    }

    fn xml_reader_value_checked(
        &mut self,
        handle: i64,
        index: i32,
        fname: &str,
    ) -> Result<SqlValue, XmlErr> {
        match self.driver.reader_value(handle, index) {
            Ok(v) => Ok(v),
            Err(crate::driver::ReaderValueError::Missing) => Err(XmlErr::Code(code_err(
                format!("函数 {fname}：无效的 Reader ID：{handle}"),
            ))),
            Err(crate::driver::ReaderValueError::NoRow) => Err(XmlErr::Code(code_err(
                format!("函数 {fname}：Reader {handle} 尚未 READ 到有效行"),
            ))),
            Err(crate::driver::ReaderValueError::Native(msg)) => Err(XmlErr::Native(msg)),
        }
    }

    /// 批量导入统一入口：取连接 → driver 单事务批量执行 → 错误按 SQL 失败口径包装。
    fn run_import_batch(
        &mut self,
        key: &str,
        fname: &str,
        setup: &[&str],
        insert_sql: &str,
        rows: Vec<Vec<SqlBind>>,
    ) -> Result<(), ErbError> {
        let Some(cell) = self.driver.connections.get_mut(key) else {
            return Err(code_err(format!("数据库连接 \"{key}\" 不存在")));
        };
        cell.execute_import_batch(setup, insert_sql, &rows)
            .map_err(|msg| Self::sql_failure(fname, insert_sql, msg))?;
        Ok(())
    }

    fn run_import_transaction<F>(
        &mut self,
        key: &str,
        fname: &str,
        prefix: &str,
        block: F,
    ) -> Result<(), ErbError>
    where
        F: FnOnce(&Connection) -> Result<(), String>,
    {
        let Some(cell) = self.driver.connections.get(key) else {
            return Err(code_err(format!(
                "{prefix}：{fname}：数据库连接 \"{key}\" 不存在"
            )));
        };
        cell.with_transaction(block)
            .map_err(|msg| code_err(format!("{prefix}：{fname}：{msg}")))
    }

    // ── SQL_IMPORT_MAP_XML ───────────────────────────────────────────────

    fn import_key_value_rows(
        &mut self,
        key: &str,
        table_name: &str,
        pairs: &[(String, String)],
        fname: &str,
    ) -> Result<(), ErbError> {
        let quoted = quote_identifier(table_name);
        let create = format!("CREATE TABLE IF NOT EXISTS {quoted} (k TEXT PRIMARY KEY, v TEXT)");
        let delete = format!("DELETE FROM {quoted}");
        let insert = format!("INSERT OR REPLACE INTO {quoted} (k, v) VALUES (@0, @1)");
        let rows: Vec<Vec<SqlBind>> = pairs
            .iter()
            .map(|(k, v)| vec![SqlBind::Text(k.clone()), SqlBind::Text(v.clone())])
            .collect();
        self.run_import_batch(
            key,
            fname,
            &[create.as_str(), delete.as_str()],
            &insert,
            rows,
        )
    }

    pub(crate) fn m_import_map_xml(
        &mut self,
        args: &[Option<Value>],
    ) -> Result<Value, ErbError> {
        let fname = "SQL_IMPORT_MAP_XML";
        let db_name = arg_text(args, 0, fname)?;
        let table_name = arg_text(args, 1, fname)?;
        let path = arg_text(args, 2, fname)?;
        let key = connection_key(&db_name);
        if !self.driver.connections.contains_key(&key) {
            return Ok(Value::Int(0));
        }
        let root = self.driver.seed_root().to_path_buf();
        let Some(text) = xml::read_text(&root, &path) else {
            return Err(code_err(format!(
                "SQL_IMPORT_MAP_XML：找不到文件 {path}"
            )));
        };
        let pairs = parse_map_xml(&text, &path)?;
        self.import_key_value_rows(&key, &table_name, &pairs, fname)?;
        Ok(Value::Int(1))
    }

    // ── SQL_EXPORT_MAP_XML ───────────────────────────────────────────────

    pub(crate) fn m_export_map_xml(
        &mut self,
        args: &[Option<Value>],
    ) -> Result<Value, ErbError> {
        let fname = "SQL_EXPORT_MAP_XML";
        let db_name = arg_text(args, 0, fname)?;
        let table_name = arg_text(args, 1, fname)?;
        let path = arg_text(args, 2, fname)?;
        let key = connection_key(&db_name);
        if !self.driver.connections.contains_key(&key) {
            return Ok(Value::Int(0));
        }
        let root = self.driver.seed_root().to_path_buf();
        let quoted = quote_identifier(&table_name);
        let mut text = format!("{XML_DECLARATION}\n<map>\n");
        let handle = match self.xml_open_reader(&key, &format!("SELECT k, v FROM {quoted}")) {
            Ok(h) => h,
            Err(msg) => {
                return Err(code_err(format!("导出 MAP XML 失败：{fname}：{msg}")));
            }
        };
        let outcome = self.collect_map_rows(handle, fname, &mut text);
        self.xml_close_handle(handle);
        if let Err(err) = outcome {
            return Err(export_failure("导出 MAP XML 失败", fname, err));
        }
        text.push_str("</map>\n");
        if !xml::write_text(&root, &path, &text) {
            return Err(code_err(format!(
                "导出 MAP XML 失败：{fname}：写入文件失败 {path}"
            )));
        }
        Ok(Value::Int(1))
    }

    fn collect_map_rows(
        &mut self,
        handle: i64,
        fname: &str,
        text: &mut String,
    ) -> Result<(), XmlErr> {
        loop {
            match self.xml_reader_read_step(handle) {
                Some(Ok(true)) => {
                    let key_value = self.xml_reader_value_checked(handle, 0, fname)?;
                    let value = self.xml_reader_value_checked(handle, 1, fname)?;
                    text.push_str("  <p><k>");
                    text.push_str(&xml::escape_xml_text(&key_value.as_text()));
                    text.push_str("</k><v>");
                    if !matches!(value, SqlValue::VNull) {
                        text.push_str(&xml::escape_xml_text(&value.as_text()));
                    }
                    text.push_str("</v></p>\n");
                }
                Some(Ok(false)) => return Ok(()),
                Some(Err(msg)) => return Err(XmlErr::Native(msg)),
                None => return Ok(()),
            }
        }
    }

    // ── SQL_EXPORT_DT_XML ────────────────────────────────────────────────

    pub(crate) fn m_export_dt_xml(
        &mut self,
        args: &[Option<Value>],
    ) -> Result<Value, ErbError> {
        let fname = "SQL_EXPORT_DT_XML";
        let db_name = arg_text(args, 0, fname)?;
        let table_name = arg_text(args, 1, fname)?;
        let schema_path = arg_text(args, 2, fname)?;
        let data_path = arg_text(args, 3, fname)?;
        let key = connection_key(&db_name);
        if !self.driver.connections.contains_key(&key) {
            return Ok(Value::Int(0));
        }
        let root = self.driver.seed_root().to_path_buf();
        let quoted = quote_identifier(&table_name);
        let columns = self.table_columns(&key, &table_name, &quoted, fname)?;
        let mut data = format!("{XML_DECLARATION}\n<DocumentElement>\n");
        let handle = match self.xml_open_reader(&key, &format!("SELECT * FROM {quoted}")) {
            Ok(h) => h,
            Err(msg) => {
                return Err(code_err(format!("导出 DT XML 失败：{fname}：{msg}")));
            }
        };
        let outcome = self.append_dt_rows(handle, &columns, &table_name, fname, &mut data);
        self.xml_close_handle(handle);
        if let Err(err) = outcome {
            return Err(export_failure("导出 DT XML 失败", fname, err));
        }
        data.push_str("</DocumentElement>\n");
        let schema = build_dt_schema(&table_name, &columns);
        if !xml::write_text(&root, &schema_path, &schema) {
            return Err(code_err(format!(
                "导出 DT XML 失败：{fname}：写入文件失败 {schema_path}"
            )));
        }
        if !xml::write_text(&root, &data_path, &data) {
            return Err(code_err(format!(
                "导出 DT XML 失败：{fname}：写入文件失败 {data_path}"
            )));
        }
        Ok(Value::Int(1))
    }

    fn table_columns(
        &mut self,
        key: &str,
        table_name: &str,
        quoted: &str,
        fname: &str,
    ) -> Result<Vec<DtColumn>, ErbError> {
        let handle = match self.xml_open_reader(key, &format!("PRAGMA table_info({quoted})")) {
            Ok(h) => h,
            Err(msg) => {
                return Err(code_err(format!("导出 DT XML 失败：{fname}：{msg}")));
            }
        };
        let mut columns: Vec<DtColumn> = Vec::new();
        let outcome: Result<(), XmlErr> = (|| {
            loop {
                match self.xml_reader_read_step(handle) {
                    Some(Ok(true)) => {
                        let name = self.xml_reader_value_checked(handle, 1, fname)?.as_text();
                        if name.is_empty() {
                            continue;
                        }
                        let declared = self.xml_reader_value_checked(handle, 2, fname)?.as_text();
                        columns.push(DtColumn {
                            integer: declared.to_ascii_lowercase().contains("int"),
                            // 上游只按列名 id 判主键（SqlXmlMethods.kt:321-323）。
                            primary_key: name.eq_ignore_ascii_case("id"),
                            name,
                        });
                    }
                    Some(Ok(false)) => break,
                    Some(Err(msg)) => return Err(XmlErr::Native(msg)),
                    None => break,
                }
            }
            Ok(())
        })();
        self.xml_close_handle(handle);
        if let Err(err) = outcome {
            return Err(export_failure("导出 DT XML 失败", fname, err));
        }
        if columns.is_empty() {
            return Err(code_err(format!(
                "导出 DT XML 失败：{fname}：表 {table_name} 不存在或没有列"
            )));
        }
        Ok(columns)
    }

    fn append_dt_rows(
        &mut self,
        handle: i64,
        columns: &[DtColumn],
        table_name: &str,
        fname: &str,
        data: &mut String,
    ) -> Result<(), XmlErr> {
        loop {
            match self.xml_reader_read_step(handle) {
                Some(Ok(true)) => {
                    data.push_str(&format!("  <{table_name}>\n"));
                    for (i, column) in columns.iter().enumerate() {
                        let value =
                            self.xml_reader_value_checked(handle, i as i32, fname)?;
                        if matches!(value, SqlValue::VNull) {
                            continue;
                        }
                        data.push_str(&format!("    <{}>", column.name));
                        data.push_str(&xml::escape_xml_text(&value.as_text()));
                        data.push_str(&format!("</{}>\n", column.name));
                    }
                    data.push_str(&format!("  </{table_name}>\n"));
                }
                Some(Ok(false)) => return Ok(()),
                Some(Err(msg)) => return Err(XmlErr::Native(msg)),
                None => return Ok(()),
            }
        }
    }

    // ── SQL_IMPORT_DT_XML ────────────────────────────────────────────────

    pub(crate) fn m_import_dt_xml(
        &mut self,
        args: &[Option<Value>],
    ) -> Result<Value, ErbError> {
        let fname = "SQL_IMPORT_DT_XML";
        let db_name = arg_text(args, 0, fname)?;
        let table_name = arg_text(args, 1, fname)?;
        let schema_path = arg_text(args, 2, fname)?;
        let data_path = arg_text(args, 3, fname)?;
        let key = connection_key(&db_name);
        if !self.driver.connections.contains_key(&key) {
            return Ok(Value::Int(0));
        }
        let root = self.driver.seed_root().to_path_buf();
        let Some(schema_text) = xml::read_text(&root, &schema_path) else {
            return Err(code_err(format!(
                "SQL_IMPORT_DT_XML: 找不到架构文件 '{schema_path}'"
            )));
        };
        let Some(data_text) = xml::read_text(&root, &data_path) else {
            return Err(code_err(format!(
                "SQL_IMPORT_DT_XML: 找不到数据文件 '{data_path}'"
            )));
        };
        let columns = parse_dt_schema(&schema_text, &schema_path, fname)?;
        let rows = parse_dt_rows(&data_text, &data_path, &table_name, &columns, fname)?;
        let quoted = quote_identifier(&table_name);
        let create = build_create_table_sql(&quoted, &columns);
        let insert = build_insert_sql(&quoted, &columns);
        self.run_import_transaction(&key, fname, "流式导入 DT XML 失败", |conn| {
            driver::execute_nonquery_raw(conn, &create, &[])?;
            for row in &rows {
                let params: Vec<SqlBind> = row
                    .iter()
                    .map(|cell| match cell {
                        Some(text) => SqlBind::Text(text.clone()),
                        None => SqlBind::Null,
                    })
                    .collect();
                driver::execute_nonquery_raw(conn, &insert, &params)?;
            }
            Ok(())
        })?;
        Ok(Value::Int(1))
    }

    // ── SQL_IMPORT_XML_CUSTOM ────────────────────────────────────────────

    pub(crate) fn m_import_xml_custom(
        &mut self,
        args: &[Option<Value>],
    ) -> Result<Value, ErbError> {
        let fname = "SQL_IMPORT_XML_CUSTOM";
        let db_name = arg_text(args, 0, fname)?;
        let table_name = arg_text(args, 1, fname)?;
        let path = arg_text(args, 2, fname)?;
        let row_xpath = arg_text(args, 3, fname)?;
        let mappings_raw = arg_text(args, 4, fname)?;
        let key = connection_key(&db_name);
        if !self.driver.connections.contains_key(&key) {
            return Ok(Value::Int(0));
        }
        let root_path = self.driver.seed_root().to_path_buf();
        let Some(text) = xml::read_text(&root_path, &path) else {
            return Ok(Value::Int(0));
        };
        let mapping = parse_mappings(&mappings_raw, fname)?;
        // 语义锚 `SqlXmlMethods.kt:198-204`：rowXPath 只取最后一个非空段，随后从根递归收集
        // 同名元素；前缀段不参与匹配。这是上游口径，测试
        // `import_xml_custom_row_xpath_uses_last_segment_like_upstream` 钉住。
        let Some(target) = row_xpath
            .split('/')
            .filter(|segment| !segment.trim().is_empty())
            .last()
        else {
            return Err(code_err(format!(
                "自定义 XML 导入失败：{fname}：rowXPath 为空"
            )));
        };
        let doc = xml::parse_document(&text, false).map_err(|msg| {
            code_err(format!(
                "自定义 XML 导入失败：{fname}：XML 解析失败（{path}）：{msg}"
            ))
        })?;
        let mut rows: Vec<&XmlElement> = Vec::new();
        if let Some(root) = doc.root() {
            collect_named_ref(root, target, &mut rows);
        }
        let quoted = quote_identifier(&table_name);
        let column_defs: Vec<String> = mapping
            .iter()
            .map(|(column, _)| format!("{} TEXT", quote_identifier(column)))
            .collect();
        let create = format!(
            "CREATE TABLE IF NOT EXISTS {quoted} ({})",
            column_defs.join(", ")
        );
        let column_names: Vec<String> = mapping
            .iter()
            .map(|(column, _)| quote_identifier(column))
            .collect();
        let placeholders: Vec<String> = (0..mapping.len()).map(|i| format!("@{i}")).collect();
        let insert = format!(
            "INSERT INTO {quoted} ({}) VALUES ({})",
            column_names.join(", "),
            placeholders.join(", ")
        );
        self.run_import_transaction(&key, fname, "自定义 XML 导入失败", |conn| {
            driver::execute_nonquery_raw(conn, &create, &[])?;
            for row in &rows {
                let params: Vec<SqlBind> = mapping
                    .iter()
                    .map(|(_, expression)| match evaluate_mapping(row, expression) {
                        Some(value) => SqlBind::Text(value),
                        None => SqlBind::Null,
                    })
                    .collect();
                driver::execute_nonquery_raw(conn, &insert, &params)?;
            }
            Ok(())
        })?;
        Ok(Value::Int(1))
    }
}
