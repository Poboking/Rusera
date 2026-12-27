//! XML 导出/导入族定向单测。
//!
//! 锚：`SqlMethods.kt:276-312` / `:564-645`（MAP XML）、`SqlXmlMethods.kt:32-222` / `:229-437`
//! / `:443-513`（DT / 自定义 XML）。
use super::*;

fn s(text: &str) -> Option<Value> {
    Some(Value::Str(ErbStr::from_str(text)))
}

fn code_msg(err: ErbError) -> String {
    match err {
        ErbError::Code { message, .. } => message.to_string(),
        other => panic!("expected ErbError::Code, got {other:?}"),
    }
}

fn temp_root(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "rusera-vm-sql-xml-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn write(root: &Path, rel: &str, text: &str) {
    let path = root.join(rel);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(path, text).unwrap();
}

fn port_in(root: &Path) -> RustSqlitePort {
    RustSqlitePort::new(root, root.join("sql"))
}

#[test]
fn import_map_xml_reads_entries_replace_and_trim() {
    let root = temp_root("map-read");
    write(
        &root,
        "plugins/tw.csv.xml",
        "\u{feff}<?xml version=\"1.0\" encoding=\"utf-8\"?>\n\
         <map>\n\
         <p><k> 玄武 </k><v> 值&amp;1 </v></p>\n\
         <p><k>empty</k><v></v></p>\n\
         <p><k><![CDATA[cd&ata]]></k><v><![CDATA[<raw>]]></v></p>\n\
         </map>\n",
    );
    let mut port = port_in(&root);
    port.sql_connect(&[s("mem")]).unwrap();

    // 未连接返回 0（SqlMethods.kt:276-312 / SqlSession.kt:281-284）。
    assert_eq!(
        port.sql_import_map_xml(&[s("nope"), s("tbl"), s("plugins/tw.csv.xml")])
            .unwrap(),
        Value::Int(0)
    );

    // 表名大小写保留、按表建表；trim 后去空白（XmlText.innerText）。
    assert_eq!(
        port.sql_import_map_xml(&[s("mem"), s("KeyVals"), s("plugins/tw.csv.xml")])
            .unwrap(),
        Value::Int(1)
    );
    // innerText 不 trim（XmlNode.kt XmlText.innerText = text）：键值保留源文本空白。
    assert_eq!(
        port.sql_execute_scalar_string(&[s("mem"), s("SELECT v FROM keyvals WHERE k=' 玄武 '")])
            .unwrap(),
        Value::Str(ErbStr::from_str(" 值&1 "))
    );
    assert_eq!(
        port.sql_execute_scalar_long(&[s("mem"), s("SELECT COUNT(*) FROM keyvals")])
            .unwrap(),
        Value::Int(3)
    );
    assert_eq!(
        port.sql_execute_scalar_string(&[s("mem"), s("SELECT v FROM keyvals WHERE k='empty'")])
            .unwrap(),
        Value::Str(ErbStr::from_str(""))
    );
    assert_eq!(
        port.sql_execute_scalar_string(&[s("mem"), s("SELECT k FROM keyvals WHERE k='cd&ata'")])
            .unwrap(),
        Value::Str(ErbStr::from_str("cd&ata"))
    );

    // 二次导入先 DELETE 再插；旧键消失（importKeyValueRows）。
    write(
        &root,
        "plugins/tw2.xml",
        "<map><p><k>only</k><v>2</v></p></map>",
    );
    assert_eq!(
        port.sql_import_map_xml(&[s("mem"), s("KeyVals"), s("plugins/tw2.xml")])
            .unwrap(),
        Value::Int(1)
    );
    assert_eq!(
        port.sql_execute_scalar_long(&[s("mem"), s("SELECT COUNT(*) FROM keyvals")])
            .unwrap(),
        Value::Int(1)
    );
}

#[test]
fn import_map_xml_error_messages() {
    let root = temp_root("map-err");
    let mut port = port_in(&root);
    port.sql_connect(&[s("mem")]).unwrap();

    // 找不到文件（SqlSession.kt:181）。
    let msg = code_msg(
        port.sql_import_map_xml(&[s("mem"), s("t"), s("plugins/missing.xml")])
            .unwrap_err(),
    );
    assert_eq!(msg, "SQL_IMPORT_MAP_XML：找不到文件 plugins/missing.xml");

    // 坏 XML。
    write(&root, "bad.xml", "<map><p>");
    let msg = code_msg(
        port.sql_import_map_xml(&[s("mem"), s("t"), s("bad.xml")])
            .unwrap_err(),
    );
    assert!(
        msg.starts_with("函数 SQL_IMPORT_MAP_XML：XML 解析失败（bad.xml）："),
        "msg={msg}"
    );

    // 空 map：没有 <p> 键值对。
    write(&root, "empty.xml", "<map></map>");
    let msg = code_msg(
        port.sql_import_map_xml(&[s("mem"), s("t"), s("empty.xml")])
            .unwrap_err(),
    );
    assert_eq!(
        msg,
        "函数 SQL_IMPORT_MAP_XML：empty.xml 里没有找到 <p><k>..</k><v>..</v></p> 键值对"
    );

    // 缺 <v> 的条目被跳过，整体仍空 → 同上。
    write(&root, "half.xml", "<map><p><k>x</k></p></map>");
    let msg = code_msg(
        port.sql_import_map_xml(&[s("mem"), s("t"), s("half.xml")])
            .unwrap_err(),
    );
    assert!(msg.contains("没有找到 <p><k>..</k><v>..</v></p> 键值对"), "msg={msg}");

    // 缺参：arg_text 的 CodeEE（SqlMethods.kt:545-552）。
    let msg = code_msg(port.sql_import_map_xml(&[s("mem")]).unwrap_err());
    assert_eq!(msg, "函数 SQL_IMPORT_MAP_XML 缺少第 2 个参数");
}

#[test]
fn import_map_xml_stream_extracts_edges() {
    let root = temp_root("map-stream");
    write(
        &root,
        "plugins/edge.xml",
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n\
         <map>\n\
         <!-- comment ignored -->\n\
         <p attr=\"x\"><v>v-first</v><k>k-order</k></p>\n\
         <p><k>dup</k><k>dup-second</k><v>dup-val</v></p>\n\
         <p><k>nest</k><v>a<b>b</b>c</v></p>\n\
         <p><k>ws</k><v>  keep  </v></p>\n\
         <p><k>cdata</k><v><![CDATA[<raw>&]]></v></p>\n\
         </map>\n",
    );
    let mut port = port_in(&root);
    port.sql_connect(&[s("mem")]).unwrap();
    port.sql_import_map_xml(&[s("mem"), s("KV"), s("plugins/edge.xml")])
        .unwrap();

    // v 在 k 前：k/v 各自按名查找，与文档顺序无关。
    assert_eq!(
        port.sql_execute_scalar_string(&[s("mem"), s("SELECT v FROM kv WHERE k='k-order'")])
            .unwrap(),
        Value::Str(ErbStr::from_str("v-first"))
    );
    // 重复 k 取第一个（对齐 DOM find_map 首匹配）。
    assert_eq!(
        port.sql_execute_scalar_string(&[s("mem"), s("SELECT v FROM kv WHERE k='dup'")])
            .unwrap(),
        Value::Str(ErbStr::from_str("dup-val"))
    );
    // k/v 内嵌套元素文本递归拼接（inner_text 语义）。
    assert_eq!(
        port.sql_execute_scalar_string(&[s("mem"), s("SELECT v FROM kv WHERE k='nest'")])
            .unwrap(),
        Value::Str(ErbStr::from_str("abc"))
    );
    // 源文本空白保留（innerText 不 trim）。
    assert_eq!(
        port.sql_execute_scalar_string(&[s("mem"), s("SELECT v FROM kv WHERE k='ws'")])
            .unwrap(),
        Value::Str(ErbStr::from_str("  keep  "))
    );
    // CDATA 原样保留（不做实体解码）。
    assert_eq!(
        port.sql_execute_scalar_string(&[s("mem"), s("SELECT v FROM kv WHERE k='cdata'")])
            .unwrap(),
        Value::Str(ErbStr::from_str("<raw>&"))
    );
    // 5 个 <p> 各一条；注释/属性不产生条目。
    assert_eq!(
        port.sql_execute_scalar_long(&[s("mem"), s("SELECT COUNT(*) FROM kv")])
            .unwrap(),
        Value::Int(5)
    );
}

#[test]
fn export_map_xml_writes_entries_with_escaping() {
    let root = temp_root("map-write");
    let mut port = port_in(&root);
    port.sql_connect(&[s("mem")]).unwrap();
    port.sql_execute_nonquery(&[
        s("mem"),
        s("CREATE TABLE kv (k TEXT, v TEXT)"),
    ])
    .unwrap();
    port.sql_execute_nonquery(&[
        s("mem"),
        s("INSERT INTO kv VALUES ('<x> & \"k\"', '<x> \"q\"'), ('nul', NULL), ('empty', '')"),
    ])
    .unwrap();

    // 输出走 FileOps 根 = 游戏根（Android GameHost.kt:2561 writeRoot=gameRoot；
    // 与 SQLite 数据文件 writeRoot=<game_root>/sql 不是同一个根）。
    assert_eq!(
        port.sql_export_map_xml(&[s("mem"), s("kv"), s("out/map.xml")])
            .unwrap(),
        Value::Int(1)
    );
    let text = std::fs::read_to_string(root.join("out/map.xml")).unwrap();
    assert!(text.starts_with("<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<map>\n"), "text={text}");
    // 键和值都必须按 XML 文本转义；原 Kotlin 只转义键，含 `<`/`&` 的值会产出损坏 XML。
    assert!(
        text.contains("  <p><k>&lt;x&gt; &amp; \"k\"</k><v>&lt;x&gt; \"q\"</v></p>\n"),
        "text={text}"
    );
    // VNull 写空串（SqlXmlMethods.kt:84-88）。
    assert!(text.contains("  <p><k>nul</k><v></v></p>\n"), "text={text}");
    assert!(text.contains("  <p><k>empty</k><v></v></p>\n"), "text={text}");
    assert!(text.ends_with("</map>\n"), "text={text}");

    // 未连接返回 0，且不落文件。
    assert_eq!(
        port.sql_export_map_xml(&[s("missing"), s("kv"), s("out2.xml")])
            .unwrap(),
        Value::Int(0)
    );
    assert!(!root.join("out2.xml").exists());

    // 表不存在：SELECT 失败按 exportFailure 包裹。
    let msg = code_msg(
        port.sql_export_map_xml(&[s("mem"), s("no_such, table"), s("out3.xml")])
            .unwrap_err(),
    );
    assert!(
        msg.starts_with("导出 MAP XML 失败：SQL_EXPORT_MAP_XML："),
        "msg={msg}"
    );
}

#[test]
fn dt_export_then_import_roundtrip() {
    let root = temp_root("dt-round");
    let mut port = port_in(&root);
    port.sql_connect(&[s("mem")]).unwrap();
    port.sql_execute_nonquery(&[
        s("mem"),
        s("CREATE TABLE items (id INTEGER PRIMARY KEY, na_me TEXT, score REAL)"),
    ])
    .unwrap();
    port.sql_execute_nonquery(&[
        s("mem"),
        s("INSERT INTO items VALUES (1, 'a&b', 1.5), (2, NULL, 2.0)"),
    ])
    .unwrap();

    assert_eq!(
        port.sql_export_dt_xml(&[
            s("mem"),
            s("items"),
            s("out/items_schema.xml"),
            s("out/items_data.xml")
        ])
        .unwrap(),
        Value::Int(1)
    );
    let schema = std::fs::read_to_string(root.join("out/items_schema.xml")).unwrap();
    let data = std::fs::read_to_string(root.join("out/items_data.xml")).unwrap();
    // id 主键 + INTEGER；TEXT 列 xs:string；表名/列名在标签与属性里。
    assert!(schema.contains("<xs:element name=\"id\" msdata:DataType=\"System.Int64\" type=\"xs:long\" minOccurs=\"0\" />"), "schema={schema}");
    assert!(schema.contains("<xs:element name=\"score\" type=\"xs:string\" minOccurs=\"0\" />"), "schema={schema}");
    assert!(schema.contains("<xs:element name=\"na_me\" type=\"xs:string\" minOccurs=\"0\" />"), "schema={schema}");
    assert!(data.contains("  <items>\n    <id>1</id>\n    <na_me>a&amp;b</na_me>\n    <score>1.5</score>\n  </items>\n"), "data={data}");
    // NULL 单元格省略（appendDtRowCells）。
    assert!(!data.contains("<na_me></na_me>"), "data={data}");

    // 回灌到第二个表/新连接：列映射逐列、id 主键、值往返。
    port.sql_connect(&[s("copy")]).unwrap();
    // 导出与导入都走 FileOps 根 = 游戏根（本测试 port_in 的 seed_root=root，落盘到
    // root/out/...）；与 SQLite 数据文件的 writeRoot=root/sql 不是同一个根。
    assert_eq!(
        port.sql_import_dt_xml(&[
            s("copy"),
            s("items2"),
            s("out/items_schema.xml"),
            s("out/items_data.xml")
        ])
        .map_err(code_msg)
        .unwrap(),
        Value::Int(1)
    );
    // schema 里表名是 items，行元素也是 items —— parseDtRows 按 tableName 找行；
    // 这里传入的 tableName 与 schema 表名不同，先验证“找不到行 = 0 行”。
    assert_eq!(
        port.sql_execute_scalar_long(&[s("copy"), s("SELECT COUNT(*) FROM items2")])
            .unwrap(),
        Value::Int(0)
    );

    // 正常口径：表名一致，映射行写进新表。
    assert_eq!(
        port.sql_import_dt_xml(&[
            s("copy"),
            s("items"),
            s("out/items_schema.xml"),
            s("out/items_data.xml")
        ])
        .map_err(|e| code_msg(e))
        .unwrap(),
        Value::Int(1)
    );
    assert_eq!(
        port.sql_execute_scalar_long(&[s("copy"), s("SELECT COUNT(*) FROM items")])
            .unwrap(),
        Value::Int(2)
    );
    assert_eq!(
        port.sql_execute_scalar_string(&[
            s("copy"),
            s("SELECT na_me FROM items WHERE id=1")
        ])
        .unwrap(),
        Value::Str(ErbStr::from_str("a&b"))
    );
    // 空 TEXT 单元格 → 空串（不是 NULL；如 SQLite 允许）。
    assert_eq!(
        port.sql_execute_scalar_long(&[
            s("copy"),
            s("SELECT COUNT(*) FROM items WHERE id=2")
        ])
        .unwrap(),
        Value::Int(1)
    );
}

#[test]
fn dt_import_error_messages_and_not_connected() {
    let root = temp_root("dt-err");
    write(&root, "plain.xml", "<DocumentElement><t/></DocumentElement>");
    let mut port = port_in(&root);

    // 未连接返回 0，且不读文件（即使文件缺失也不报错）。
    assert_eq!(
        port.sql_import_dt_xml(&[s("nope"), s("t"), s("no_schema.xml"), s("no_data.xml")])
            .unwrap(),
        Value::Int(0)
    );

    port.sql_connect(&[s("mem")]).unwrap();
    let msg = code_msg(
        port.sql_import_dt_xml(&[s("mem"), s("t"), s("no_schema.xml"), s("no_data.xml")])
            .unwrap_err(),
    );
    assert_eq!(msg, "SQL_IMPORT_DT_XML: 找不到架构文件 'no_schema.xml'");

    // Kotlin importDtXml：先读架构文件、再读数据文件，之后才解析（SqlXmlMethods.kt:43-46）。
    let msg = code_msg(
        port.sql_import_dt_xml(&[s("mem"), s("t"), s("plain.xml"), s("no_data.xml")])
            .unwrap_err(),
    );
    assert_eq!(msg, "SQL_IMPORT_DT_XML: 找不到数据文件 'no_data.xml'");
    write(&root, "plain_data.xml", "<DocumentElement><t/></DocumentElement>");
    let msg = code_msg(
        port.sql_import_dt_xml(&[s("mem"), s("t"), s("plain.xml"), s("plain_data.xml")])
            .unwrap_err(),
    );
    assert_eq!(msg, "流式导入 DT XML 失败：SQL_IMPORT_DT_XML：架构文件 plain.xml 没有找到列定义");

    write(&root, "schema.xml", "<?xml version=\"1.0\"?><xs:schema xmlns:xs=\"http://www.w3.org/2001/XMLSchema\"><xs:element name=\"id\" type=\"xs:string\"/></xs:schema>");
    let msg = code_msg(
        port.sql_import_dt_xml(&[s("mem"), s("t"), s("schema.xml"), s("missing_data.xml")])
            .unwrap_err(),
    );
    assert_eq!(msg, "SQL_IMPORT_DT_XML: 找不到数据文件 'missing_data.xml'");

    write(&root, "data.xml", "<DocumentElement><t>");
    let msg = code_msg(
        port.sql_import_dt_xml(&[s("mem"), s("t"), s("schema.xml"), s("data.xml")])
            .unwrap_err(),
    );
    assert!(
        msg.starts_with("流式导入 DT XML 失败：SQL_IMPORT_DT_XML：XML 解析失败（data.xml）："),
        "msg={msg}"
    );
}

#[test]
fn export_dt_xml_unknown_table_and_not_connected() {
    let root = temp_root("dt-export-err");
    let mut port = port_in(&root);
    assert_eq!(
        port.sql_export_dt_xml(&[s("nope"), s("t"), s("s.xml"), s("d.xml")])
            .unwrap(),
        Value::Int(0)
    );
    port.sql_connect(&[s("mem")]).unwrap();
    let msg = code_msg(
        port.sql_export_dt_xml(&[s("mem"), s("t"), s("s.xml"), s("d.xml")])
            .unwrap_err(),
    );
    assert_eq!(
        msg,
        "导出 DT XML 失败：SQL_EXPORT_DT_XML：表 t 不存在或没有列"
    );
}

#[test]
fn import_xml_custom_maps_text_attr_and_xml() {
    let root = temp_root("custom");
    write(
        &root,
        "in.xml",
        "<root><row code=\"A1\"><name> 甲 </name><child><x>1</x><y k=\"v\"/></child></row>\
         <row code=\"B2\"><name>乙</name></row></root>",
    );
    let mut port = port_in(&root);
    port.sql_connect(&[s("mem")]).unwrap();
    assert_eq!(
        port.sql_import_xml_custom(&[
            s("mem"),
            s("things"),
            s("in.xml"),
            s("/root/row"),
            s("code=@code,name=name,sub=child(xml),missing=nope")
        ])
        .unwrap(),
        Value::Int(1)
    );
    assert_eq!(
        port.sql_execute_scalar_long(&[s("mem"), s("SELECT COUNT(*) FROM things")])
            .unwrap(),
        Value::Int(2)
    );
    // innerText 原样（XmlText.innerText = text，不 trim）。
    assert_eq!(
        port.sql_execute_scalar_string(&[s("mem"), s("SELECT name FROM things WHERE code='A1'")])
            .unwrap(),
        Value::Str(ErbStr::from_str(" 甲 "))
    );
    let sub = port
        .sql_execute_scalar_string(&[s("mem"), s("SELECT sub FROM things WHERE code='A1'")])
        .unwrap();
    // (xml) = 选中元素的 InnerXml（子节点 OuterXml，不含该元素自身标签）。
    assert_eq!(sub, Value::Str(ErbStr::from_str("<x>1</x><y k=\"v\" />")));

    // 未连接 / 文件缺失 → 0；映射坏形态 → 错误文案。
    assert_eq!(
        port.sql_import_xml_custom(&[s("no"), s("t"), s("in.xml"), s("row"), s("a=b")])
            .unwrap(),
        Value::Int(0)
    );
    assert_eq!(
        port.sql_import_xml_custom(&[s("mem"), s("t"), s("missing.xml"), s("row"), s("a=b")])
            .unwrap(),
        Value::Int(0)
    );
    let msg = code_msg(
        port.sql_import_xml_custom(&[s("mem"), s("t"), s("in.xml"), s("row"), s("novalue")])
            .unwrap_err(),
    );
    assert_eq!(
        msg,
        "自定义 XML 导入失败：SQL_IMPORT_XML_CUSTOM：列映射 \"novalue\" 不是 Col=表达式 形态"
    );
    let msg = code_msg(
        port.sql_import_xml_custom(&[s("mem"), s("t"), s("in.xml"), s("row"), s("=a,b=c")])
            .unwrap_err(),
    );
    assert!(msg.contains("不是 Col=表达式 形态"), "msg={msg}");
    let msg = code_msg(
        port.sql_import_xml_custom(&[s("mem"), s("t"), s("in.xml"), s("row"), s("a = ,b=c")])
            .unwrap_err(),
    );
    assert!(msg.contains("含空列名或空表达式"), "msg={msg}");
}

#[test]
fn import_xml_custom_row_xpath_uses_last_segment_like_upstream() {
    // 锚 SqlXmlMethods.kt:198-203：rowXPath 只取最后非空段，从根递归收集同名元素，
    // `/root/items/row` 的前缀不限制作用域，`/other/row` 等其它路径下的 row 也会被收集。
    let root = temp_root("custom-rowxpath");
    write(
        &root,
        "nested.xml",
        "<root><items><row><name>inside</name></row></items>\
         <row><name>top</name></row>\
         <other><row><name>other</name></row></other></root>",
    );
    let mut port = port_in(&root);
    port.sql_connect(&[s("mem")]).unwrap();
    assert_eq!(
        port.sql_import_xml_custom(&[
            s("mem"),
            s("rows"),
            s("nested.xml"),
            s("/root/items/row"),
            s("name=name"),
        ])
        .unwrap(),
        Value::Int(1)
    );
    assert_eq!(
        port.sql_execute_scalar_long(&[s("mem"), s("SELECT COUNT(*) FROM rows")])
            .unwrap(),
        Value::Int(3)
    );
    let names = port
        .sql_execute_scalar_string(&[
            s("mem"),
            s("SELECT group_concat(name, ',') FROM rows ORDER BY rowid"),
        ])
        .unwrap();
    assert_eq!(names, Value::Str(ErbStr::from_str("inside,top,other")));
}

#[test]
fn r25_batch_import_matches_rowwise_oracle() {
    // W28-L5r25：批量导入（单事务 + 复用 INSERT stmt）必须与旧逐行 INSERT OR REPLACE
    // 结果逐行一致（重复键去重、空值、中文、XML 转义/CDATA）。
    let root = temp_root("r25-batch-equiv");
    write(
        &root,
        "plugins/m.xml",
        "<map>\
         <p><k> 键A </k><v>值&amp;1</v></p>\
         <p><k>empty</k><v></v></p>\
         <p><k>dup</k><v>first</v></p>\
         <p><k>dup</k><v>second</v></p>\
         <p><k>cd</k><v><![CDATA[<raw>]]></v></p>\
         </map>",
    );

    // A：优化后批量导入路径。
    let mut batch = port_in(&root);
    batch.sql_connect(&[s("mem")]).unwrap();
    assert_eq!(
        batch.sql_import_map_xml(&[s("mem"), s("KV"), s("plugins/m.xml")]).unwrap(),
        Value::Int(1)
    );

    // B：旧逐行 oracle（CREATE/DELETE/逐行 INSERT OR REPLACE，与 W9 基线同 SQL 语义）。
    let mut rowwise = port_in(&root);
    rowwise.sql_connect(&[s("mem")]).unwrap();
    rowwise
        .sql_execute_nonquery(&[s("mem"), s("CREATE TABLE IF NOT EXISTS KV (k TEXT PRIMARY KEY, v TEXT)")])
        .unwrap();
    rowwise
        .sql_execute_nonquery(&[s("mem"), s("DELETE FROM KV")])
        .unwrap();
    for (k, v) in [
        (" 键A ", "值&1"),
        ("empty", ""),
        ("dup", "second"),
        ("cd", "<raw>"),
    ] {
        let sql = format!(
            "INSERT OR REPLACE INTO KV (k, v) VALUES ('{}', '{}')",
            k.replace('\'', "''"),
            v.replace('\'', "''")
        );
        rowwise.sql_execute_nonquery(&[s("mem"), s(sql.as_str())]).unwrap();
    }

    for k in [" 键A ", "empty", "dup", "cd"] {
        let sql = format!("SELECT v FROM KV WHERE k='{}'", k.replace('\'', "''"));
        let a = batch.sql_execute_scalar_string(&[s("mem"), s(sql.as_str())]).unwrap();
        let b = rowwise.sql_execute_scalar_string(&[s("mem"), s(sql.as_str())]).unwrap();
        assert_eq!(a, b, "key={k}");
    }
    assert_eq!(
        batch.sql_execute_scalar_long(&[s("mem"), s("SELECT COUNT(*) FROM KV")]).unwrap(),
        Value::Int(4)
    );
    assert_eq!(
        rowwise.sql_execute_scalar_long(&[s("mem"), s("SELECT COUNT(*) FROM KV")]).unwrap(),
        Value::Int(4)
    );
}
