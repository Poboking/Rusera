import java.lang.reflect.Field;
import java.lang.reflect.Method;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Paths;
import java.text.BreakIterator;
import java.util.Locale;

/**
 * JDK 17 oracle export for the text crate (ASCII source only).
 *
 * Usage:
 *   java --add-opens java.base/sun.text=ALL-UNNAMED \
 *        --add-opens java.base/java.lang=ALL-UNNAMED \
 *        WordBreakTablesProbe.java <outDir>
 *
 * Writes:
 *   <outDir>/jdk17_wordbreak_tables.tsv  sun.text.RuleBasedBreakIterator word state machine
 *   <outDir>/jdk17_wordbreak_cats.tsv    code point -> word-break category (IGNORE = -1)
 *   <outDir>/jdk17_cased_ranges.tsv      java.lang.ConditionalSpecialCasing.isCased ranges
 */
public class WordBreakTablesProbe {
    public static void main(String[] args) throws Exception {
        String out = args[0];
        BreakIterator b = BreakIterator.getWordInstance(Locale.ROOT);
        Class<?> c = b.getClass();
        Field fst = c.getDeclaredField("stateTable"); fst.setAccessible(true);
        Field fe = c.getDeclaredField("endStates"); fe.setAccessible(true);
        Field fl = c.getDeclaredField("lookaheadStates"); fl.setAccessible(true);
        Field fn = c.getDeclaredField("numCategories"); fn.setAccessible(true);
        Field fb = c.getDeclaredField("backwardsStateTable"); fb.setAccessible(true);
        Method lc = c.getDeclaredMethod("lookupCategory", int.class); lc.setAccessible(true);
        short[] st = (short[]) fst.get(b);
        boolean[] es = (boolean[]) fe.get(b);
        boolean[] ls = (boolean[]) fl.get(b);
        short[] bs = (short[]) fb.get(b);
        int nc = fn.getInt(b);
        int ns = es.length;

        StringBuilder t = new StringBuilder();
        t.append("# JDK 17 sun.text.RuleBasedBreakIterator word tables (WordBreakIteratorData), exported via reflection\n");
        t.append("states\t").append(ns).append("\ncategories\t").append(nc).append("\n");
        t.append("endStates");
        for (int i = 0; i < ns; i++) t.append('\t').append(es[i] ? 1 : 0);
        t.append("\nlookaheadStates");
        for (int i = 0; i < ns; i++) t.append('\t').append(ls[i] ? 1 : 0);
        t.append("\nbackwardsStates");
        for (int i = 0; i < bs.length; i++) t.append('\t').append(bs[i]);
        t.append("\nstate\tcat\tnext\n");
        for (int s = 0; s < ns; s++) for (int k = 0; k < nc; k++) {
            t.append(s).append('\t').append(k).append('\t').append(st[s * nc + k]).append('\n');
        }
        Files.write(Paths.get(out, "jdk17_wordbreak_tables.tsv"), t.toString().getBytes(StandardCharsets.US_ASCII));

        StringBuilder cats = new StringBuilder();
        cats.append("# code point ranges -> JDK 17 word-break category (lookupCategory); -1 = IGNORE (Cf)\n");
        cats.append("start\tend\tcat\n");
        BreakIterator b2 = BreakIterator.getWordInstance(Locale.ROOT);
        int prev = Integer.MIN_VALUE;
        int start = 0;
        for (int cp = 0; cp <= 0x10FFFF; cp++) {
            int cat = (Integer) lc.invoke(b2, cp);
            if (cat != prev) {
                if (cp > 0) cats.append(String.format("%X\t%X\t%d%n", start, cp - 1, prev));
                start = cp;
                prev = cat;
            }
        }
        cats.append(String.format("%X\t%X\t%d%n", start, 0x10FFFF, prev));
        Files.write(Paths.get(out, "jdk17_wordbreak_cats.tsv"), cats.toString().getBytes(StandardCharsets.US_ASCII));

        Class<?> cs = Class.forName("java.lang.ConditionalSpecialCasing");
        Method isCased = cs.getDeclaredMethod("isCased", int.class);
        isCased.setAccessible(true);
        StringBuilder cased = new StringBuilder();
        cased.append("# JDK 17 (17.0.21.1) ConditionalSpecialCasing.isCased oracle ranges: start<TAB>end (hex, inclusive).\n");
        cased.append("# cased = Character.getType in {Lu,Ll,Lt} OR explicit Other_Uppercase/Lowercase ranges\n");
        prev = 0;
        start = 0;
        for (int cp = 0; cp <= 0x10FFFF; cp++) {
            int v = ((Boolean) isCased.invoke(null, cp)) ? 1 : 0;
            if (cp == 0) {
                prev = v;
                start = 0;
                continue;
            }
            if (v != prev) {
                if (prev == 1) cased.append(String.format("%X\t%X%n", start, cp - 1));
                start = cp;
                prev = v;
            }
        }
        if (prev == 1) cased.append(String.format("%X\t%X%n", start, 0x10FFFF));
        Files.write(Paths.get(out, "jdk17_cased_ranges.tsv"), cased.toString().getBytes(StandardCharsets.US_ASCII));
        System.out.println("states=" + ns + " categories=" + nc + " stateTableLen=" + st.length + " casedWritten");
    }
}
