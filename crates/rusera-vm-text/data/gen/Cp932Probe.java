// CP932（windows-31j）解码 oracle 生成器：strict 错误口径 + REPLACE 输出。
// 运行：
//   javac -encoding UTF-8 -d <out> Cp932Probe.java
//   java -cp <out> Cp932Probe > ../../cp932_decode_oracle.tsv
// 输出 4 列：`hex<TAB>strict<TAB>detail<TAB>replace_hex`
//   - strict = ok：detail = 输出 UTF-16 码元的 4 位大写 hex 串
//   - strict = M / U：detail = 第一个错误的字节偏移（十进制）
//   - replace_hex = CodingErrorAction.REPLACE（默认替换 U+FFFD）下的输出码元 hex。
// 输入覆盖：256 个单字节；65,536 个双字节对；18^3 个三字节组合（代表性字节类）；
// 10^4 个四字节组合（小字母表）。
import java.nio.ByteBuffer;
import java.nio.CharBuffer;
import java.nio.charset.Charset;
import java.nio.charset.CharsetDecoder;
import java.nio.charset.CoderResult;
import java.nio.charset.CodingErrorAction;

public final class Cp932Probe {
    private static final Charset CS = Charset.forName("windows-31j");

    private static String unitsHex(CharBuffer out) {
        out.flip();
        StringBuilder sb = new StringBuilder(out.length() * 4);
        while (out.hasRemaining()) {
            sb.append(String.format("%04X", (int) out.get()));
        }
        return sb.toString();
    }

    private static String strict(byte[] bytes) {
        CharsetDecoder dec = CS.newDecoder()
                .onMalformedInput(CodingErrorAction.REPORT)
                .onUnmappableCharacter(CodingErrorAction.REPORT);
        ByteBuffer in = ByteBuffer.wrap(bytes);
        CharBuffer out = CharBuffer.allocate(bytes.length * 2 + 4);
        CoderResult cr;
        while (true) {
            cr = dec.decode(in, out, true);
            if (cr.isOverflow()) {
                continue;
            }
            if (cr.isError()) {
                String kind = cr.isMalformed() ? "M" : "U";
                return kind + "\t" + in.position();
            }
            break;
        }
        cr = dec.flush(out);
        if (cr.isError()) {
            String kind = cr.isMalformed() ? "M" : "U";
            return kind + "\t" + in.position();
        }
        return "ok\t" + unitsHex(out);
    }

    private static String replace(byte[] bytes) {
        CharsetDecoder dec = CS.newDecoder()
                .onMalformedInput(CodingErrorAction.REPLACE)
                .onUnmappableCharacter(CodingErrorAction.REPLACE);
        ByteBuffer in = ByteBuffer.wrap(bytes);
        CharBuffer out = CharBuffer.allocate(bytes.length * 2 + 4);
        CoderResult cr;
        while (true) {
            cr = dec.decode(in, out, true);
            if (cr.isOverflow()) {
                continue;
            }
            if (cr.isError()) {
                throw new IllegalStateException("REPLACE reported: " + cr);
            }
            break;
        }
        cr = dec.flush(out);
        if (cr.isError()) {
            throw new IllegalStateException("flush REPLACE reported: " + cr);
        }
        return unitsHex(out);
    }

    private static void emit(byte[] b) {
        StringBuilder hex = new StringBuilder(b.length * 2);
        for (byte x : b) {
            hex.append(String.format("%02X", x & 0xFF));
        }
        System.out.println(hex + "\t" + strict(b) + "\t" + replace(b));
    }

    public static void main(String[] args) {
        for (int a = 0; a < 256; a++) {
            emit(new byte[] {(byte) a});
        }
        for (int a = 0; a < 256; a++) {
            for (int b = 0; b < 256; b++) {
                emit(new byte[] {(byte) a, (byte) b});
            }
        }
        int[] alpha3 = {
            0x00, 0x20, 0x30, 0x7E, 0x7F, 0x80, 0x81, 0x85, 0x9F,
            0xA0, 0xA1, 0xDF, 0xE0, 0xEA, 0xFC, 0xFD, 0xFE, 0xFF
        };
        for (int a : alpha3) {
            for (int b : alpha3) {
                for (int c : alpha3) {
                    emit(new byte[] {(byte) a, (byte) b, (byte) c});
                }
            }
        }
        int[] alpha4 = {
            0x41, 0x7F, 0x80, 0x81, 0xA0, 0xA1, 0xDF, 0xE0, 0xFD, 0xFF
        };
        for (int a : alpha4) {
            for (int b : alpha4) {
                for (int c : alpha4) {
                    for (int d : alpha4) {
                        emit(new byte[] {(byte) a, (byte) b, (byte) c, (byte) d});
                    }
                }
            }
        }
    }
}
