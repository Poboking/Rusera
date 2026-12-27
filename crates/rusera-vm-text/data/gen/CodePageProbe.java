// 码页（CP936/CP949/CP950）编码 oracle + LangCodec.strlen 向量生成器（JDK 17，本机 Temurin 17.0.21.1）。
//
// 运行（在 workspace-android/crates/rusera-vm-text 下）：
//   javac -encoding UTF-8 -d <out> data/gen/CodePageProbe.java
//   java -cp <out> CodePageProbe data
//
// 产出（UTF-8、LF，无表头）：
// 1. `data/codepage_encode.tsv`：65,536 行，每行 `unit<TAB>cp936<TAB>cp949<TAB>cp950`
//    - unit = 单个 UTF-16 码元（0x0000..0xFFFF，含孤立代理）的 4 位小写 hex；
//    - 三列 = 该单码元串经 `Charset.forName(name).encode(String)`（lenient REPLACE，默认替换字节
//      0x3F）的输出字节小写 hex；不可映射 / 孤立代理 = `3f`。
//    字符集主名与 Kotlin `JvmTextCodecPort.resolveCharset`（core-platform/.../JvmTextCodecPort.kt:154-169,
//    :183/:187/:191）一致：CP936=`GBK`，CP949=`x-windows-949`，CP950=`Big5`。
//    本表同时是「全 65,536 码元逐项对拍 oracle」与 Rust `codepage.rs` 的映射表来源（不手抄）。
// 2. `data/codepage_vectors.tsv`：人工构造的代表串向量，每行
//    `charset<TAB>case<TAB>units_hex<TAB>encode_hex<TAB>strlen`
//    - charset ∈ {cp936, cp949, cp950}；units_hex = UTF-16 码元 4 位小写 hex 拼接；
//    - encode_hex = `Charset.encode(str)`（lenient REPLACE）输出字节 hex；
//    - strlen = Kotlin `LangCodec.strlen`（FormStringTerm.kt:405-413）口径：
//        全 ASCII 码元（< 0x80）→ 码元数；
//        无代理码元 → 整串 lenient 编码字节数（= `encodeWidth` :427-428）；
//        含代理码元 → 逐 UTF-16 码元 `charWidth`（:419，各码元单独成串 lenient 编码）累加。
//      注意整串编码会把合法代理对折成 1 个替换字节（JDK 行为），而含代理码元分支会按
//      两半各 1 字节计 2（.NET `GetByteCount` 逐码元同形；FormStringTerm.kt:394-404 注释）。
//
// 生成期自检（失败即抛）：
// - 0x00..0x7F 三码页都必须编码为同值 1 字节（ASCII 直通；Rust `< 0x80` 快路径的前提）；
// - 0x80..0xFFFF 非代理码元的结果只能是 2 字节或 `3f`（Rust 表只存 2 字节映射）；
// - 全部 0x10000..0x10FFFF 增补码位编码结果必须是单个 `3f`（无增补映射）；
// - 打印各码页映射计数供核对。
import java.io.IOException;
import java.nio.ByteBuffer;
import java.nio.charset.Charset;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.List;

public final class CodePageProbe {
    private static final String[] NAMES = {"GBK", "x-windows-949", "Big5"};
    private static final String[] LABELS = {"cp936", "cp949", "cp950"};

    private static String hexBytes(byte[] b) {
        StringBuilder sb = new StringBuilder(b.length * 2);
        for (byte x : b) {
            sb.append(String.format("%02x", x & 0xFF));
        }
        return sb.toString();
    }

    private static byte[] lenientEncode(Charset cs, String s) {
        // 与 Kotlin JvmTextCodecPort.encode:105 `charsetOf(charset).encode(text)` 同形。
        ByteBuffer bb = cs.encode(s);
        byte[] out = new byte[bb.remaining()];
        bb.get(out);
        return out;
    }

    private static String unitsHex(String s) {
        StringBuilder sb = new StringBuilder(s.length() * 4);
        for (int i = 0; i < s.length(); i++) {
            sb.append(String.format("%04x", (int) s.charAt(i)));
        }
        return sb.toString();
    }

    /** Kotlin `LangCodec.strlen` FormStringTerm.kt:405-413 的直译。 */
    private static int kotlinStrlen(Charset cs, String str) {
        boolean allAscii = true;
        for (int i = 0; i < str.length(); i++) {
            if (str.charAt(i) >= 0x80) {
                allAscii = false;
                break;
            }
        }
        if (allAscii) {
            return str.length();
        }
        boolean hasSurrogate = false;
        for (int i = 0; i < str.length(); i++) {
            char c = str.charAt(i);
            if (Character.isHighSurrogate(c) || Character.isLowSurrogate(c)) {
                hasSurrogate = true;
                break;
            }
        }
        if (!hasSurrogate) {
            return lenientEncode(cs, str).length;
        }
        int bytes = 0;
        for (int i = 0; i < str.length(); i++) {
            bytes += lenientEncode(cs, str.substring(i, i + 1)).length;
        }
        return bytes;
    }

    public static void main(String[] args) throws IOException {
        Path dataDir = Path.of(args.length > 0 ? args[0] : "data");
        Charset[] css = new Charset[NAMES.length];
        for (int k = 0; k < NAMES.length; k++) {
            css[k] = Charset.forName(NAMES[k]);
        }

        List<String> rows = new ArrayList<>(65536);
        int[] mappedNonAscii = new int[NAMES.length];
        for (int u = 0; u <= 0xFFFF; u++) {
            String s = String.valueOf((char) u);
            StringBuilder row = new StringBuilder(24);
            row.append(String.format("%04x", u));
            for (int k = 0; k < NAMES.length; k++) {
                byte[] b = lenientEncode(css[k], s);
                row.append('\t').append(hexBytes(b));
                if (u < 0x80) {
                    if (b.length != 1 || (b[0] & 0xFF) != u) {
                        throw new IllegalStateException(
                                LABELS[k] + " ASCII 直通不成立: u=" + String.format("%04x", u) + " -> " + hexBytes(b));
                    }
                } else if (u >= 0xD800 && u <= 0xDFFF) {
                    if (b.length != 1 || (b[0] & 0xFF) != 0x3F) {
                        throw new IllegalStateException(
                                LABELS[k] + " 孤立代理应为 3f: u=" + String.format("%04x", u) + " -> " + hexBytes(b));
                    }
                } else if (b.length == 2) {
                    mappedNonAscii[k]++;
                } else if (!(b.length == 1 && (b[0] & 0xFF) == 0x3F)) {
                    throw new IllegalStateException(
                            LABELS[k] + " 非 ASCII 非代理码元结果非 2 字节/3f: u="
                                    + String.format("%04x", u) + " -> " + hexBytes(b));
                }
            }
            rows.add(row.toString());
        }
        Files.write(dataDir.resolve("codepage_encode.tsv"), rows);

        // 增补码位：三码页都无映射，整串编码必须是单个替换字节 3f。
        for (int cp = 0x10000; cp <= 0x10FFFF; cp++) {
            String s = new String(Character.toChars(cp));
            for (int k = 0; k < NAMES.length; k++) {
                byte[] b = lenientEncode(css[k], s);
                if (b.length != 1 || (b[0] & 0xFF) != 0x3F) {
                    throw new IllegalStateException(
                            LABELS[k] + " 增补码位应为 3f: cp=" + String.format("%X", cp) + " -> " + hexBytes(b));
                }
            }
        }
        for (int k = 0; k < NAMES.length; k++) {
            System.err.println(LABELS[k] + "(" + NAMES[k] + ") mapped_non_ascii=" + mappedNonAscii[k]);
        }

        List<String> vectors = new ArrayList<>();
        for (int k = 0; k < NAMES.length; k++) {
            for (String[] c : casesFor(k)) {
                String label = c[0];
                String text = c[1];
                byte[] enc = lenientEncode(css[k], text);
                int len = kotlinStrlen(css[k], text);
                vectors.add(LABELS[k] + "\t" + label + "\t" + unitsHex(text) + "\t" + hexBytes(enc) + "\t" + len);
            }
        }
        Files.write(dataDir.resolve("codepage_vectors.tsv"), vectors);
        System.err.println("codepage_encode.tsv rows=" + rows.size() + " vectors=" + vectors.size());
    }

    private static List<String[]> casesFor(int k) {
        // 每个码页各有本地文字样本 + 外来文字（不可映射为主）样本 + 代理/边界样本。
        List<String[]> cs = new ArrayList<>();
        cs.add(new String[] {"empty", ""});
        cs.add(new String[] {"ascii_letters", "ABCxyz019"});
        cs.add(new String[] {"ascii_punct", " !~-_=+"});
        cs.add(new String[] {"ascii_controls", "\u0000\t\n\u007f"});
        cs.add(new String[] {"lone_high", "\uD83D"});
        cs.add(new String[] {"lone_low", "\uDE00"});
        cs.add(new String[] {"reversed_pair", "\uDE00\uD83D"});
        cs.add(new String[] {"emoji_pair", "\uD83D\uDE00"});
        cs.add(new String[] {"emoji_pair_in_text", "A\uD83D\uDE00B"});
        cs.add(new String[] {"lone_high_in_text", "A\uD83DB"});
        cs.add(new String[] {"lone_low_in_text", "A\uDE00B"});
        cs.add(new String[] {"mixed_surrogates", "A\uD83D\uDE00C\uD800D\uDFFFE"});
        cs.add(new String[] {"fullwidth_ascii", "ＡＢＣ１２３"});
        cs.add(new String[] {"fullwidth_space", "　"});
        cs.add(new String[] {"circled_digits", "①②③"});
        cs.add(new String[] {"punctuation_common", "·—※±"});
        switch (k) {
            case 0 -> { // CP936 GBK
                cs.add(new String[] {"hans_common", "简体中文测试"});
                cs.add(new String[] {"hans_actual_corpus_word", "可搬家角色搬家状态"});
                cs.add(new String[] {"hant_common", "繁體中文測試"});
                cs.add(new String[] {"japanese_kana", "日本語テスト"});
                cs.add(new String[] {"halfwidth_kana", "ｱｲｳｴｵｶｷｸｹｺ"});
                cs.add(new String[] {"hangul", "한국어"});
                cs.add(new String[] {"medicine_char", "药"});
                cs.add(new String[] {"mixed_ascii_han", "A汉B字C"});
                cs.add(new String[] {"long_mixed", "中文abc123ｱ漢字😀한글"});
            }
            case 1 -> { // CP949
                cs.add(new String[] {"hangul_common", "한국어 테스트"});
                cs.add(new String[] {"hangul_syllables", "가나다라마바사"});
                cs.add(new String[] {"hanja", "漢字"});
                cs.add(new String[] {"japanese_kana", "日本語テスト"});
                cs.add(new String[] {"hans_common", "简体中文"});
                cs.add(new String[] {"hant_common", "繁體中文"});
                cs.add(new String[] {"halfwidth_kana", "ｱｲｳｴｵ"});
                cs.add(new String[] {"mixed_ascii_hangul", "A한B글C"});
                cs.add(new String[] {"long_mixed", "한글abc123漢字😀简体"});
            }
            default -> { // CP950 Big5
                cs.add(new String[] {"hant_common", "繁體中文測試"});
                cs.add(new String[] {"hanzi", "漢字仮名"});
                cs.add(new String[] {"hans_common", "简体中文"});
                cs.add(new String[] {"japanese_kana", "日本語テスト"});
                cs.add(new String[] {"halfwidth_kana", "ｱｲｳｴｵ"});
                cs.add(new String[] {"hangul", "한국어"});
                cs.add(new String[] {"mixed_ascii_hant", "A繁B體C"});
                cs.add(new String[] {"long_mixed", "繁體abc123ｱ😀한글"});
            }
        }
        return cs;
    }
}
