// CP932（windows-31j）编码 oracle 生成器：strict 错误偏移 + REPLACE 输出。
// 运行：
//   javac -encoding UTF-8 -d <out> Cp932EncodeProbe.java
//   java -cp <out> Cp932EncodeProbe > ../../cp932_encode_oracle.tsv
// 输出 4 列：`utf16_hex<TAB>strict<TAB>detail<TAB>replace_hex`
//   - strict = ok：detail = 输出字节的小写 hex 串
//   - strict = E：detail = 第一个不可映射/畸形字符的 UTF-16 码元偏移（十进制）
//   - replace_hex = CodingErrorAction.REPLACE（默认替换字节 '?'=0x3F）下的输出字节 hex。
// 输入覆盖：全部 BMP 非代理码点（63,488 行）；跨全平面的等距 astral 抽样；
// 以 {A, ÿ, Σ, 　, D800, DBFF, DC00, DFFF, FFFD} 为字母表的长度 1..3 序列；
// 若干手工代理/星界组合。
import java.nio.ByteBuffer;
import java.nio.CharBuffer;
import java.nio.charset.Charset;
import java.nio.charset.CharsetEncoder;
import java.nio.charset.CoderResult;
import java.nio.charset.CodingErrorAction;

public final class Cp932EncodeProbe {
    private static final Charset CS = Charset.forName("windows-31j");

    private static String bytesHex(ByteBuffer out) {
        out.flip();
        StringBuilder sb = new StringBuilder(out.remaining() * 2);
        while (out.hasRemaining()) {
            sb.append(String.format("%02x", out.get() & 0xFF));
        }
        return sb.toString();
    }

    private static String strict(char[] chars) {
        CharsetEncoder enc = CS.newEncoder()
                .onMalformedInput(CodingErrorAction.REPORT)
                .onUnmappableCharacter(CodingErrorAction.REPORT);
        CharBuffer in = CharBuffer.wrap(chars);
        ByteBuffer out = ByteBuffer.allocate(chars.length * 4 + 16);
        CoderResult cr;
        while (true) {
            cr = enc.encode(in, out, true);
            if (cr.isOverflow()) {
                continue;
            }
            if (cr.isError()) {
                return "E\t" + in.position();
            }
            break;
        }
        cr = enc.flush(out);
        if (cr.isError()) {
            return "E\t" + in.position();
        }
        return "ok\t" + bytesHex(out);
    }

    private static String replace(char[] chars) {
        CharsetEncoder enc = CS.newEncoder()
                .onMalformedInput(CodingErrorAction.REPLACE)
                .onUnmappableCharacter(CodingErrorAction.REPLACE);
        CharBuffer in = CharBuffer.wrap(chars);
        ByteBuffer out = ByteBuffer.allocate(chars.length * 4 + 16);
        CoderResult cr;
        while (true) {
            cr = enc.encode(in, out, true);
            if (cr.isOverflow()) {
                continue;
            }
            if (cr.isError()) {
                throw new IllegalStateException("REPLACE reported: " + cr);
            }
            break;
        }
        cr = enc.flush(out);
        if (cr.isError()) {
            throw new IllegalStateException("flush REPLACE reported: " + cr);
        }
        return bytesHex(out);
    }

    private static void emit(char[] chars) {
        StringBuilder hex = new StringBuilder(chars.length * 4);
        for (char c : chars) {
            hex.append(String.format("%04x", (int) c));
        }
        System.out.println(hex + "\t" + strict(chars) + "\t" + replace(chars));
    }

    private static char[] cps(int[] units) {
        char[] chars = new char[units.length];
        for (int i = 0; i < units.length; i++) {
            chars[i] = (char) units[i];
        }
        return chars;
    }

    public static void main(String[] args) {
        for (int c = 0; c <= 0xFFFF; c++) {
            if (c >= 0xD800 && c <= 0xDFFF) {
                continue;
            }
            emit(new char[] {(char) c});
        }
        for (int cp = 0x10000; cp <= 0x10FFFF; cp += 4096) {
            int v = cp - 0x10000;
            emit(new char[] {(char) (0xD800 + (v >> 10)), (char) (0xDC00 + (v & 0x3FF))});
        }
        emit(new char[] {0xD83D, 0xDE00});
        emit(new char[] {0xD83D, 0xDE00, 0x0041});
        emit(new char[] {0x0041, 0xD83D, 0xDE00, 0x0042});
        int[] alpha = {0x0041, 0x00FF, 0x03A3, 0x3000, 0xD800, 0xDBFF, 0xDC00, 0xDFFF, 0xFFFD};
        for (int a : alpha) {
            emit(cps(new int[] {a}));
        }
        for (int a : alpha) {
            for (int b : alpha) {
                emit(cps(new int[] {a, b}));
            }
        }
        for (int a : alpha) {
            for (int b : alpha) {
                for (int c : alpha) {
                    emit(cps(new int[] {a, b, c}));
                }
            }
        }
        emit(cps(new int[] {0xD800, 0xDC00}));
        emit(cps(new int[] {0xDBFF, 0xDFFF}));
        emit(cps(new int[] {0xDBFF, 0xDFFF, 0xDC00}));
        emit(cps(new int[] {0x0041, 0xDC00}));
        emit(cps(new int[] {0xD800, 0x0041}));
    }
}
