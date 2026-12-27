// Core-vm Kotlin 配置注册表导出探针（I4：跨语言表只导出不手抄）。
//
// 由 tools/kernel-oracle/gen/gen_config_vectors.py 用 javac 编到临时目录，再用
// core-vm-jvm.jar + kotlin-stdlib 运行，把 Kotlin 活注册表（ConfigKey / ConfigSpecTable /
// ConfigEnumKind / ConfigValueType / ConfigApplyMode.HOT_KEYS）导出为 TSV。
// Rust crate `rusera-vm-config` 用 include_str! 读这些 TSV 并在测试里断言。
//
// 输出列约定见 gen_config_vectors.py 顶部注释。字符串单元格做 \ -> \\、\t -> \t、
// \n -> \n、\r -> \r 转义；默认值用 "TYPE:payload" 编码，列表项以 U+001F 分隔。
import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.Comparator;
import java.util.List;

import com.rusera.port.core.config.ConfigApplyMode;
import com.rusera.port.core.config.ConfigEnumKind;
import com.rusera.port.core.config.ConfigGroup;
import com.rusera.port.core.config.ConfigKey;
import com.rusera.port.core.config.ConfigSpec;
import com.rusera.port.core.config.ConfigSpecTable;
import com.rusera.port.core.config.ConfigValue;
import com.rusera.port.core.config.ConfigValueType;

public final class ConfigSpecProbe {

    private static final char US = '\u001f';

    public static void main(String[] args) throws Exception {
        if (args.length != 1) {
            System.err.println("usage: ConfigSpecProbe <out-dir>");
            System.exit(2);
        }
        Path out = Path.of(args[0]);
        Files.createDirectories(out);

        // 1) ConfigKey：声明序（= Kotlin ordinal）与外显 code。
        StringBuilder keys = new StringBuilder();
        ConfigKey[] keyValues = ConfigKey.values();
        for (int i = 0; i < keyValues.length; i++) {
            ConfigKey k = keyValues[i];
            keys.append(i).append('\t').append(k.getCode()).append('\t').append(k.name()).append('\n');
        }
        write(out.resolve("config_keys.tsv"), keys.toString());

        // 2) ConfigSpecTable.all（= game + replace + debug 的查找序）逐条导出。
        ConfigSpecTable table = ConfigSpecTable.INSTANCE;
        List<ConfigSpec> all = table.getAll();
        StringBuilder specs = new StringBuilder();
        for (int i = 0; i < all.size(); i++) {
            ConfigSpec s = all.get(i);
            ConfigKey key = s.getKey();
            ConfigValue def = s.getDefaultValue();
            String redirect = s.getRedirectOnReadTo() == null
                    ? ""
                    : Integer.toString(s.getRedirectOnReadTo().getCode());
            kotlin.ranges.IntRange range = s.getGuiIntRange();
            String lo = range == null ? "" : Integer.toString(range.getFirst());
            String hi = range == null ? "" : Integer.toString(range.getLast());
            specs.append(i).append('\t')
                    .append(key.getCode()).append('\t')
                    .append(key.name()).append('\t')
                    .append(s.getGroup().name()).append('\t')
                    .append(s.getValueType().name()).append('\t')
                    .append(esc(s.getJpLabel())).append('\t')
                    .append(esc(s.getEnLabel())).append('\t')
                    .append(esc(encodeValue(def))).append('\t')
                    .append(redirect).append('\t')
                    .append(lo).append('\t')
                    .append(hi).append('\n');
        }
        write(out.resolve("config_specs.tsv"), specs.toString());

        // 3) ConfigEnumKind 常量表（顺序即序号）。
        StringBuilder enums = new StringBuilder();
        for (ConfigEnumKind kind : ConfigEnumKind.values()) {
            List<String> constants = kind.getConstants();
            for (int i = 0; i < constants.size(); i++) {
                enums.append(kind.name()).append('\t').append(i).append('\t')
                        .append(esc(constants.get(i))).append('\n');
            }
        }
        write(out.resolve("config_enums.tsv"), enums.toString());

        // 4) ConfigValueType 元数据 + 计数。
        StringBuilder meta = new StringBuilder();
        meta.append("key_count\t").append(keyValues.length).append('\n');
        meta.append("all_count\t").append(all.size()).append('\n');
        meta.append("game_count\t").append(table.getGameCount()).append('\n');
        meta.append("debug_count\t").append(table.getDebugCount()).append('\n');
        meta.append("replace_count\t").append(table.getReplaceCount()).append('\n');
        for (ConfigGroup g : ConfigGroup.values()) {
            meta.append("group_count.").append(g.name()).append('\t')
                    .append(table.specsOf(g).size()).append('\n');
        }
        for (ConfigValueType vt : ConfigValueType.values()) {
            meta.append("value_type.").append(vt.name()).append(".try_parse_returns_true\t")
                    .append(vt.getTryParseReturnsTrue() ? "true" : "false").append('\n');
            meta.append("value_type.").append(vt.name()).append(".enum_kind\t")
                    .append(vt.getEnumKind() == null ? "" : vt.getEnumKind().name()).append('\n');
        }
        write(out.resolve("config_meta.tsv"), meta.toString());

        // 5) 热更键表（ConfigApplyMode.HOT_KEYS，定义在 SettingsModel.kt，按枚举序排序）。
        List<ConfigKey> hot = new ArrayList<>(ConfigApplyMode.Companion.getHOT_KEYS());
        hot.sort(Comparator.comparingInt(ConfigKey::ordinal));
        StringBuilder hotOut = new StringBuilder();
        for (ConfigKey k : hot) {
            hotOut.append(k.ordinal()).append('\t').append(k.getCode()).append('\t')
                    .append(k.name()).append('\n');
        }
        write(out.resolve("config_hot_keys.tsv"), hotOut.toString());
    }

    private static void write(Path p, String body) throws IOException {
        Files.write(p, body.getBytes(StandardCharsets.UTF_8));
    }

    private static String esc(String s) {
        StringBuilder b = new StringBuilder(s.length() + 8);
        for (int i = 0; i < s.length(); i++) {
            char c = s.charAt(i);
            switch (c) {
                case '\\': b.append("\\\\"); break;
                case '\t': b.append("\\t"); break;
                case '\n': b.append("\\n"); break;
                case '\r': b.append("\\r"); break;
                default: b.append(c); break;
            }
        }
        return b.toString();
    }

    private static String encodeValue(ConfigValue v) {
        if (v instanceof ConfigValue.Bool) {
            return "BOOL:" + (((ConfigValue.Bool) v).getValue() ? "true" : "false");
        }
        if (v instanceof ConfigValue.IntValue) {
            return "INT:" + ((ConfigValue.IntValue) v).getValue();
        }
        if (v instanceof ConfigValue.LongValue) {
            return "LONG:" + ((ConfigValue.LongValue) v).getValue();
        }
        if (v instanceof ConfigValue.StringValue) {
            return "STRING:" + esc(((ConfigValue.StringValue) v).getValue());
        }
        if (v instanceof ConfigValue.CharValue) {
            return "CHAR:" + (int) ((ConfigValue.CharValue) v).getValue();
        }
        if (v instanceof ConfigValue.ColorValue) {
            ConfigValue.ColorValue c = (ConfigValue.ColorValue) v;
            return "COLOR:" + c.getR() + "," + c.getG() + "," + c.getB();
        }
        if (v instanceof ConfigValue.StringList) {
            List<String> items = ((ConfigValue.StringList) v).getValue();
            StringBuilder b = new StringBuilder("STRING_LIST:");
            for (int i = 0; i < items.size(); i++) {
                if (i > 0) b.append(US);
                b.append(esc(items.get(i)));
            }
            return b.toString();
        }
        if (v instanceof ConfigValue.LongList) {
            List<Long> items = ((ConfigValue.LongList) v).getValue();
            StringBuilder b = new StringBuilder("LONG_LIST:");
            for (int i = 0; i < items.size(); i++) {
                if (i > 0) b.append(US);
                b.append(items.get(i));
            }
            return b.toString();
        }
        if (v instanceof ConfigValue.EnumValue) {
            ConfigValue.EnumValue e = (ConfigValue.EnumValue) v;
            return "ENUM:" + e.getKind().name() + ":" + esc(e.getConstant());
        }
        throw new IllegalStateException("unknown ConfigValue: " + v);
    }
}
