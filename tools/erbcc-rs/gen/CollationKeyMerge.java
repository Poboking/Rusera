// R9-A 冻结键表**并集**生成器（第七批）：只依赖 JDK，不依赖 Kotlin 侧 jar。
//
// 背景：`data/ja-jp-collation-keys.tsv` 原本是「某一版语料的名字全集快照」。换语料（4.980 / 4.981）
// 就会互相顶掉 —— 4.980 有 53 个名字不在表里 ⇒ Rust 装载序退化。表本质是「名字 → ja-JP 排序键」
// 的**映射**，正确的做法是并集：读现有表 + 只为表外名字算键 + 写回（老条目**逐字节保留**）。
//
// 键算法与 `LoadOrderDump.java:42-46` 完全同源：Collator.getInstance(Locale.JAPANESE) +
// TERTIARY + getCollationKey(name).toByteArray() 的 hex；TSV 仍按 Java String 自然序（UTF-16 码元序）
// 排序写回，键值不变，只追加。
//
// 用法：
//   javac -encoding UTF-8 -d gen/classes gen/CollationKeyMerge.java
//   java -cp gen/classes CollationKeyMerge <existingTsv> <outTsv> <corpusRoot>...
//
// 输出：stdout 报告 base/added/kept/total 与每条语料根的新增条数；<outTsv> 为并集表。
// 退出码：0 成功；2 参数/IO 错误。

import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.Paths;
import java.text.Collator;
import java.util.ArrayList;
import java.util.HexFormat;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.TreeMap;
import java.util.stream.Stream;

public final class CollationKeyMerge {

    /** 与 LoadOrderDump.java:42-46 / Kotlin nameComparator(JA_JP) 完全同配置。 */
    static final Collator COLLATOR = Collator.getInstance(Locale.JAPANESE);
    static {
        COLLATOR.setStrength(Collator.TERTIARY);
    }

    public static void main(String[] args) throws Exception {
        if (args.length < 3) {
            System.err.println("usage: CollationKeyMerge <existingTsv> <outTsv> <corpusRoot>...");
            System.exit(2);
        }
        Path existingTsv = Paths.get(args[0]);
        Path outTsv = Paths.get(args[1]);
        List<Path> roots = new ArrayList<>();
        for (int i = 2; i < args.length; i++) {
            roots.add(Paths.get(args[i]).toAbsolutePath().normalize());
        }

        // 现有表：逐行原样读入（name -> hex）。老条目绝不重算、绝不改写（键字节必须逐字节稳定）。
        Map<String, String> table = new TreeMap<>();
        long baseLines = 0;
        if (Files.isRegularFile(existingTsv)) {
            for (String line : Files.readAllLines(existingTsv, StandardCharsets.UTF_8)) {
                if (line.isEmpty()) {
                    continue;
                }
                int tab = line.indexOf('\t');
                if (tab <= 0) {
                    continue;
                }
                baseLines++;
                table.putIfAbsent(line.substring(0, tab), line.substring(tab + 1));
            }
        }
        long base = table.size();

        // 每个语料根：只为**表外**名字算键（含目录名与文件名，口径同 LoadOrderDump 的 Files.walk）。
        Map<String, Long> addedByRoot = new LinkedHashMap<>();
        List<String> firstAdded = new ArrayList<>();
        for (Path root : roots) {
            if (!Files.isDirectory(root)) {
                System.err.println("corpus root not a directory: " + root);
                System.exit(2);
            }
            long added = 0;
            try (Stream<Path> walk = Files.walk(root)) {
                for (Path p : (Iterable<Path>) walk::iterator) {
                    if (p.equals(root)) {
                        continue;
                    }
                    String name = p.getFileName().toString();
                    if (table.containsKey(name)) {
                        continue;
                    }
                    byte[] key = COLLATOR.getCollationKey(name).toByteArray();
                    table.put(name, HexFormat.of().formatHex(key));
                    added++;
                    if (firstAdded.size() < 8) {
                        firstAdded.add(name);
                    }
                }
            }
            addedByRoot.put(root.toString(), added);
        }

        StringBuilder tsv = new StringBuilder();
        for (Map.Entry<String, String> e : table.entrySet()) {
            tsv.append(e.getKey().replace("\t", "\\t").replace("\n", "\\n"))
                    .append('\t').append(e.getValue()).append('\n');
        }
        Files.createDirectories(outTsv.toAbsolutePath().getParent());
        Files.write(outTsv, tsv.toString().getBytes(StandardCharsets.UTF_8));

        long addedTotal = table.size() - base;
        System.out.println("[merge] base=" + base + " (lines=" + baseLines + ")");
        for (Map.Entry<String, Long> e : addedByRoot.entrySet()) {
            System.out.println("[merge] root=" + e.getKey() + " added=" + e.getValue());
        }
        System.out.println("[merge] added=" + addedTotal + " kept=" + base + " total=" + table.size());
        System.out.println("[merge] firstAdded=" + firstAdded);
        System.out.println("[merge] out=" + outTsv.toAbsolutePath());
    }

    private CollationKeyMerge() {}
}