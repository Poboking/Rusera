// Error-family oracle vectors for the V1 golden matrix (lane w6-oracle2).
//
// Counterpart of ExecVectorsCapture.kt (core-vm-testkit), but specialised on the
// *error* observable: verbatim CodeEE message, structured position fields
// (funcName / 0-based line / displayLine / pc), whether the throwable is a CodeEE,
// the result / console after a caught TRYC-style block, and the uncaught abort
// state (status=error, return_int=null).
//
// Expectations are NOT hand-written: this generator compiles every ERB snippet
// with LineParser + ErbProgramCompiler and runs it on the real JVM ProcessRuntime
// (same harness as ExecVectorsCapture). The emitted JSON/TSV is the Kotlin oracle
// output; fixtures/kernel-vectors/errors/ is committed from a run of this file.
//
// User variables that ERB would declare with #DIM/#DIMF/#DIMS are created directly
// on VariableStore via DimSpec + declareUserVar (the #DIM lines are preprocessing,
// not FunctionCode, so the ExecVectorsCapture harness never carried them).
//
// Output tree (deterministic; gen_error_vectors.py runs twice and compares sha):
//   <out>/cases/<case_id>.erb    source text (input)
//   <out>/cases/<case_id>.json   expected error-family vector
//   <out>/manifest.tsv           index, case_id order
//
// JSON schema `rusera-kernel-error-vector/v1` adds to the exec vector schema:
//   error_is_codeee, error_func, error_line0 (internal 0-based), error_display_line
//   (1-based public display line), error_pc, setup (declared user vars).
package oracle.capture

import com.rusera.port.core.compile.ErbProgramCompiler
import com.rusera.port.core.compile.FuncSig
import com.rusera.port.core.compile.CompileException
import com.rusera.port.core.compat.StringCompareDialect
import com.rusera.port.core.err.CodeEE
import com.rusera.port.core.err.erbDisplayLine
import com.rusera.port.core.expr.OperandType
import com.rusera.port.core.expr.VarInfo
import com.rusera.port.core.fn.Builtins
import com.rusera.port.core.host.ConsoleSink
import com.rusera.port.core.host.NoopConsoleSink
import com.rusera.port.core.proc.FuncMeta
import com.rusera.port.core.proc.FunctionTable
import com.rusera.port.core.proc.ProcessRuntime
import com.rusera.port.core.stmt.LineParser
import com.rusera.port.core.stmt.StmtParseException
import com.rusera.port.core.stmt.StmtResolver
import com.rusera.port.core.stmt.StrictSymbolResolver
import com.rusera.port.core.vars.DimSpec
import com.rusera.port.core.vars.VariableStore
import java.nio.charset.StandardCharsets
import java.nio.file.Files
import java.nio.file.Path
import java.nio.file.Paths
import java.security.MessageDigest
import java.util.Locale

private const val SCHEMA = "rusera-kernel-error-vector/v1"
private const val HEX = "0123456789abcdef"

private class FuncDef(val name: String, val params: List<String>, val body: List<String>)

private class Vector(
    val id: String,
    val group: String,
    val anchor: String,
    val note: String,
    val funcs: List<FuncDef>,
    val vars: List<DimSpec> = emptyList(),
    val entry: String = "MAIN",
) {
    fun sourceText(): String {
        val sb = StringBuilder()
        for ((i, f) in funcs.withIndex()) {
            if (i > 0) sb.append('\n')
            sb.append('@').append(f.name)
            if (f.params.isNotEmpty()) sb.append('(').append(f.params.joinToString(", ")).append(')')
            sb.append('\n')
            for (line in f.body) sb.append(line).append('\n')
        }
        return sb.toString()
    }
}

private class CaseResult(
    val id: String,
    val group: String,
    val entry: String,
    val anchor: String,
    val note: String,
    val sourceSha: String,
    val setup: String,
    val status: String,
    val returnInt: Long?,
    val resultInt: Long?,
    val resultStrHex: String,
    val consoleHex: String,
    val errorClass: String,
    val errorMessageHex: String,
    val errorMessage: String,
    val errorIsCodeEE: Boolean,
    val errorFunc: String,
    val errorLine0: Int,
    val errorDisplayLine: Int,
    val errorPc: Int,
    val causeClass: String,
    val causeMessageHex: String,
)

private class RecordingConsoleSink : ConsoleSink by NoopConsoleSink {
    val text = StringBuilder()

    override fun print(text: String) {
        this.text.append(text)
    }

    override fun print(text: String, lineEnd: Boolean) {
        this.text.append(text)
    }

    override fun printLine(text: String) {
        this.text.append(text).append('\n')
    }

    override fun printPlain(text: String) {
        this.text.append(text)
    }

    override fun newLine() {
        this.text.append('\n')
    }
}

private fun parseFn(text: String): FuncDef {
    val lines = text.trimIndent().lines().map { it.trim() }.filter { it.isNotEmpty() && !it.startsWith(";") }
    require(lines.isNotEmpty()) { "empty function text" }
    val header = Regex("^@([^\\s(]+)(?:\\((.*)\\))?\\s*$")
    val m = header.matchEntire(lines[0]) ?: throw IllegalArgumentException("bad function header: ${lines[0]}")
    val name = m.groupValues[1].uppercase()
    val argList = m.groupValues[2].trim()
    val params = if (argList.isEmpty()) emptyList() else argList.split(",").map { it.trim() }.filter { it.isNotEmpty() }
    return FuncDef(name, params, lines.drop(1))
}

private fun utf16leHex(s: String): String {
    val sb = StringBuilder(s.length * 4)
    for (ch in s) {
        val v = ch.code
        sb.append(HEX[(v ushr 4) and 0xF]).append(HEX[v and 0xF])
            .append(HEX[(v ushr 12) and 0xF]).append(HEX[(v ushr 8) and 0xF])
    }
    return sb.toString()
}

private fun sha256(bytes: ByteArray): String {
    val d = MessageDigest.getInstance("SHA-256").digest(bytes)
    val sb = StringBuilder(d.size * 2)
    for (b in d) {
        val v = b.toInt() and 0xFF
        sb.append(HEX[v ushr 4]).append(HEX[v and 0xF])
    }
    return sb.toString()
}

private fun jsonStr(s: String): String {
    val sb = StringBuilder(s.length + 2)
    sb.append('"')
    for (ch in s) {
        when (ch) {
            '\\' -> sb.append("\\\\")
            '"' -> sb.append("\\\"")
            '\n' -> sb.append("\\n")
            '\r' -> sb.append("\\r")
            '\t' -> sb.append("\\t")
            else -> if (ch.code < 0x20) sb.append(String.format(Locale.ROOT, "\\u%04x", ch.code)) else sb.append(ch)
        }
    }
    sb.append('"')
    return sb.toString()
}

private fun tsvField(s: String): String = s.replace('\t', ' ').replace('\n', ' ').replace('\r', ' ')

private fun setupText(vars: List<DimSpec>): String =
    vars.joinToString("; ") { spec ->
        val t = when {
            spec.isFloat -> "float"
            spec.isStr -> "str"
            else -> "int"
        }
        val shape = if (spec.dims.isEmpty()) "scalar" else spec.dims.joinToString("x", prefix = "[", postfix = "]")
        "${spec.name}:$t$shape"
    }

/**
 * Parser-side symbol resolver that adds the fixture's own `DimSpec` declarations to
 * [StrictSymbolResolver]. The ExecVectorsCapture harness has no #DIM support (only
 * FunctionCode lines), so user variables that ERB would declare with `#DIM/#DIMF/#DIMS`
 * must be visible to both LineParser (parse-time typing) and VariableStore (runtime).
 */
private class VarAwareResolver(specs: List<DimSpec>) : StmtResolver {
    private val byName = specs.associateBy { it.name.uppercase() }

    override fun resolveVariable(name: String, subKey: String?): VarInfo? {
        val s = byName[name.uppercase()]
        if (s != null) {
            val t = when {
                s.isFloat -> OperandType.FLOAT
                s.isStr -> OperandType.STR
                else -> OperandType.INT
            }
            return VarInfo(s.name.uppercase(), t, s.dims.size, isCharacterData = false, isConst = s.isConst)
        }
        return StrictSymbolResolver.resolveVariable(name, subKey)
    }

    override fun resolveFunction(name: String): OperandType? = StrictSymbolResolver.resolveFunction(name)

    override fun canReturnFloat(name: String): Boolean = StrictSymbolResolver.canReturnFloat(name)

    override fun canBeReferencedBare(name: String): Boolean = StrictSymbolResolver.canBeReferencedBare(name)
}

private fun runVector(v: Vector): CaseResult {
    val sourceText = v.sourceText()
    val sourceSha = sha256(sourceText.toByteArray(StandardCharsets.UTF_8))
    val parser = LineParser(VarAwareResolver(v.vars))
    val compiler = ErbProgramCompiler()

    var returnInt: Long? = null
    var resultInt: Long? = null
    var resultStrHex = ""
    val console = RecordingConsoleSink()
    var status = "ok"
    var errorClass = ""
    var errorMessage = ""
    var errorMessageHex = ""
    var errorIsCodeEE = false
    var errorFunc = ""
    var errorLine0 = -1
    var errorDisplayLine = -1
    var errorPc = -1
    var causeClass = ""
    var causeMessageHex = ""

    fun recordError(e: Throwable) {
        status = "error"
        errorClass = e.javaClass.simpleName
        errorMessage = e.message ?: ""
        errorMessageHex = utf16leHex(errorMessage)
        if (e is CodeEE) {
            errorIsCodeEE = true
            errorFunc = e.funcName ?: ""
            errorLine0 = e.line
            errorDisplayLine = e.displayLine
            errorPc = e.pc
        } else if (e is StmtParseException) {
            errorLine0 = e.line
            errorDisplayLine = e.displayLine
        } else if (e is CompileException) {
            errorFunc = e.functionName ?: ""
            errorLine0 = e.line
            errorDisplayLine = erbDisplayLine(e.line)
        }
        var cur: Throwable? = e.cause
        var depth = 0
        while (cur != null && depth < 12) {
            if (causeClass.isEmpty()) {
                causeClass = cur.javaClass.simpleName
                causeMessageHex = utf16leHex(cur.message ?: "")
            }
            cur = cur.cause
            depth++
        }
    }

    try {
        // The loader resolves call targets against the whole program's label set, so every
        // function must be visible as `knownFunctions` while compiling any one of them.
        // Without this, `known` is empty and a TRYC call to a real callee degrades into a
        // compile-time "missing" jump (caught, but the callee never runs).
        val allNames = v.funcs.map { it.name.uppercase() }.toSet()
        for (f in v.funcs) {
            val stmts = f.body.mapIndexed { i, text ->
                if (text.startsWith("$")) parser.parseLabelLine(text, i + 1) else parser.parseCodeLine(text, i + 1)
            }
            compiler.compileFunction(
                FuncSig(f.name, arity = f.params.size, paramNames = f.params),
                stmts,
                knownFunctions = allNames,
            )
        }
        val program = compiler.build(v.entry)
        val metas = program.functions.mapIndexed { i, info ->
            val params = v.funcs.firstOrNull { it.name == info.upperKey }?.params ?: emptyList()
            val strCount = params.count { it.endsWith("$") || it == "ARGS" || it.startsWith("ARGS:") }
            FuncMeta(
                index = i,
                key = info.upperKey,
                name = info.name,
                argIntCount = params.size - strCount,
                argStrCount = strCount,
            )
        }
        val table = FunctionTable(metas)
        val store = VariableStore()
        for (spec in v.vars) store.declareUserVar(spec)
        val runtime = ProcessRuntime(
            program, store, table,
            consoleSink = console,
            stringCompareDialect = StringCompareDialect.FIXED,
        )
        try {
            returnInt = runtime.callFunction(v.entry)
        } catch (e: Throwable) {
            recordError(e)
        }
        try {
            resultInt = store.readInt("RESULT", LongArray(0))
        } catch (_: Throwable) {
            resultInt = null
        }
        try {
            resultStrHex = utf16leHex(store.readStr("RESULTS", LongArray(0)))
        } catch (_: Throwable) {
            resultStrHex = ""
        }
    } catch (e: Throwable) {
        status = "compile_error"
        errorClass = e.javaClass.simpleName
        errorMessage = e.message ?: ""
        errorMessageHex = utf16leHex(errorMessage)
        if (e is StmtParseException) {
            errorLine0 = e.line
            errorDisplayLine = e.displayLine
        } else if (e is CompileException) {
            errorFunc = e.functionName ?: ""
            errorLine0 = e.line
            errorDisplayLine = erbDisplayLine(e.line)
        }
        var c: Throwable? = e.cause
        if (c != null) {
            causeClass = c.javaClass.simpleName
            causeMessageHex = utf16leHex(c.message ?: "")
        }
    }

    return CaseResult(
        id = v.id, group = v.group, entry = v.entry, anchor = v.anchor, note = v.note,
        sourceSha = sourceSha, setup = setupText(v.vars), status = status, returnInt = returnInt,
        resultInt = resultInt, resultStrHex = resultStrHex,
        consoleHex = utf16leHex(console.text.toString()),
        errorClass = errorClass, errorMessageHex = errorMessageHex, errorMessage = errorMessage,
        errorIsCodeEE = errorIsCodeEE, errorFunc = errorFunc, errorLine0 = errorLine0,
        errorDisplayLine = errorDisplayLine, errorPc = errorPc,
        causeClass = causeClass, causeMessageHex = causeMessageHex,
    )
}

private fun writeCaseJson(r: CaseResult): String {
    fun num(v: Long?): String = v?.toString() ?: "null"
    val sb = StringBuilder()
    sb.append("{\n")
    sb.append("  \"schema\": ").append(jsonStr(SCHEMA)).append(",\n")
    sb.append("  \"case_id\": ").append(jsonStr(r.id)).append(",\n")
    sb.append("  \"group\": ").append(jsonStr(r.group)).append(",\n")
    sb.append("  \"entry\": ").append(jsonStr(r.entry)).append(",\n")
    sb.append("  \"anchor\": ").append(jsonStr(r.anchor)).append(",\n")
    sb.append("  \"note\": ").append(jsonStr(r.note)).append(",\n")
    sb.append("  \"setup\": ").append(jsonStr(r.setup)).append(",\n")
    sb.append("  \"source_sha256\": ").append(jsonStr(r.sourceSha)).append(",\n")
    sb.append("  \"status\": ").append(jsonStr(r.status)).append(",\n")
    sb.append("  \"return_int\": ").append(num(r.returnInt)).append(",\n")
    sb.append("  \"result_int\": ").append(num(r.resultInt)).append(",\n")
    sb.append("  \"result_str_utf16le_hex\": ").append(jsonStr(r.resultStrHex)).append(",\n")
    sb.append("  \"console_utf16le_hex\": ").append(jsonStr(r.consoleHex)).append(",\n")
    sb.append("  \"error_class\": ").append(jsonStr(r.errorClass)).append(",\n")
    sb.append("  \"error_message_utf16le_hex\": ").append(jsonStr(r.errorMessageHex)).append(",\n")
    sb.append("  \"error_is_codeee\": ").append(r.errorIsCodeEE).append(",\n")
    sb.append("  \"error_func\": ").append(jsonStr(r.errorFunc)).append(",\n")
    sb.append("  \"error_line0\": ").append(r.errorLine0).append(",\n")
    sb.append("  \"error_display_line\": ").append(r.errorDisplayLine).append(",\n")
    sb.append("  \"error_pc\": ").append(r.errorPc).append(",\n")
    sb.append("  \"cause_class\": ").append(jsonStr(r.causeClass)).append(",\n")
    sb.append("  \"cause_message_utf16le_hex\": ").append(jsonStr(r.causeMessageHex)).append("\n")
    sb.append("}\n")
    return sb.toString()
}

private fun anchorComment(line: String): String = "emuera-skia-4.981 $line"

private fun buildVectors(): List<Vector> {
    val out = ArrayList<Vector>()

    out.add(
        buildOne(
            "undef_var_read", "undef-var",
            anchorComment("VariableData.cs / OperatorMethod.cs 变量不存在 → CodeEE（Kotlin VariableStore.kt:725 `未定义的变量`）"),
            "读取未声明变量：记录 CodeEE 文案逐字、funcName、0 基 line 与 1 基 displayLine（出错行在 body 第 2 行）。",
        ) {
            fn("@MAIN\nLOCAL = 1\nPRINTFORM %NOSUCHVAR%\nRETURN 0")
        }
    )

    out.add(
        buildOne(
            "undef_var_write", "undef-var",
            anchorComment("VariableData.cs 变量不存在 → CodeEE（Kotlin VariableStore.kt:725 同族）"),
            "给未声明变量赋值：与读取同族的 CodeEE，位置字段钉在赋值行。",
        ) {
            fn("@MAIN\nLOCAL = 1\nNOSUCHVAR = 7\nRETURN 0")
        }
    )

    out.add(
        buildOne(
            "str_var_as_int", "type-mismatch",
            anchorComment("VariableData.cs GetIntValue 字符串变量 → CodeEE（Kotlin VariableStore.kt 类型不匹配族）"),
            "把 #DIMS 字符串变量当整数读取（赋值目标 LOCAL 为整型）：类型不匹配族。",
            vars = listOf(DimSpec("USTR", isStr = true, dims = intArrayOf())),
        ) {
            fn("@MAIN\nUSTR = \"abc\"\nLOCAL = 3\nLOCAL = USTR\nRETURN 0")
        }
    )

    out.add(
        buildOne(
            "user_func_arg_int_to_str_coerced", "coercion",
            anchorComment("Instraction.Child.cs ConvertArg：整数实参可隐式转字符串形参（观察：ok，非错误）"),
            "调用 @SUBS(S) 传整数实参（观察：Rust/Kotlin 均隐式转成字符串，不抛错；留作 coercion 对照）。",
        ) {
            fn("@MAIN\nCALL SUBS(1)\nRETURN 0")
            fn("@SUBS(S)\nRETURN 0")
        }
    )

    out.add(
        buildOne(
            "float_div_by_zero_runtime", "runtime-error",
            anchorComment("OperatorErrorText DIVIDE_BY_ZERO_TEXT「除数为0的除法运算」+ CodeEE 位置戳"),
            "浮点 1.0/0.0 的运行期除零错误（独立对照：确认除零在 MAIN 直接抛出而不被静默）。",
        ) {
            fn("@MAIN\nLOCAL = 1\nLOCAL = 1.0 / 0.0\nRETURN 0")
        }
    )

    out.add(
        buildOne(
            "array_index_oob_read", "index-oob",
            anchorComment("VariableData.cs:81-100 下标越界 → CodeEE（Kotlin VariableStore.checkElement）"),
            "1 维整型数组 A[3] 读 A[5]：越界族，记录越界文案与结构化位置。",
            vars = listOf(DimSpec("UARR", isStr = false, dims = intArrayOf(3))),
        ) {
            fn("@MAIN\nUARR:0 = 1\nLOCAL = 2\nLOCAL = UARR:5\nRETURN 0")
        }
    )

    out.add(
        buildOne(
            "array_index_oob_write", "index-oob",
            anchorComment("VariableData.cs:81-100 下标越界 → CodeEE（Kotlin VariableStore.checkElement）"),
            "1 维整型数组 A[3] 写 A[7]：越界族写侧。",
            vars = listOf(DimSpec("UARR", isStr = false, dims = intArrayOf(3))),
        ) {
            fn("@MAIN\nLOCAL = 1\nUARR:0 = 1\nUARR:7 = 2\nRETURN 0")
        }
    )

    out.add(
        buildOne(
            "system_array_index_oob", "index-oob",
            anchorComment("VariableData.cs:81-100 下标越界 → CodeEE（Kotlin VariableStore.checkElement）"),
            "系统整型数组 FLAG 越界读（FLAG:1000000，默认容量 10000）：不依赖夹具变量声明的越界对照。",
        ) {
            fn("@MAIN\nLOCAL = 1\nLOCAL = FLAG:1000000\nRETURN 0")
        }
    )

    out.add(
        buildOne(
            "local_array_index_oob", "index-oob",
            anchorComment("VariableData.cs GetIntValue 1 维数组越界 → CodeEE（Kotlin VariableStore.checkElement）"),
            "系统整型局部数组 LOCAL 越界写（LOCAL:1000）：越界族的局部数组代表。",
        ) {
            fn("@MAIN\nLOCAL:1000 = 1\nRETURN 0")
        }
    )

    out.add(
        buildOne(
            "int_div_zero_warning", "warning",
            anchorComment("OperatorMethod.cs:4448-4454 整数 0 除算 → Warn 并返回 0（Kotlin 同口径，警告文案「零除: a / b」）"),
            "整数 7 / 0 不抛异常，输出警告并存 0（与 float 除零 CodeEE 对照）；捕获 console 警告逐字与返回 0。",
        ) {
            fn("@MAIN\nLOCAL = 7 / 0\nRETURN LOCAL")
        }
    )

    out.add(
        buildOne(
            "undef_user_func_call", "undef-func",
            anchorComment("Instraction.Child.cs:3822-3824 非 TRY 调用缺失函数 → CodeEE(NotDefinedFunc)"),
            "CALL 不存在的用户函数：未捕获态，CodeEE 文案逐字 + 行号。",
        ) {
            fn("@MAIN\nLOCAL = 1\nCALL NO_SUCH_FUNC()\nRETURN 0")
        }
    )

    out.add(
        buildOne(
            "user_func_arg_count_mismatch", "arg-mismatch",
            anchorComment("Instraction.Child.cs ConvertArg / ArgsCountNotMatches"),
            "调用 @SUB(A) 少传实参（CALL SUB()）：参数数量不匹配族。",
        ) {
            fn("@MAIN\nCALL SUB()\nRETURN 0")
            fn("@SUB(A)\nRETURN A")
        }
    )

    out.add(
        buildOne(
            "user_func_arg_count_surplus", "arg-mismatch",
            anchorComment("Instraction.Child.cs ConvertArg / ArgsCountNotMatches"),
            "调用 @SUB(A) 多传一个实参（CALL SUB(1, 2)）：观察 Kotlin oracle 是忽略尾参还是报错。",
        ) {
            fn("@MAIN\nCALL SUB(1, 2)\nRETURN 0")
            fn("@SUB(A)\nRETURN A")
        }
    )

    out.add(
        buildOne(
            "user_func_arg_type_mismatch", "arg-mismatch",
            anchorComment("Instraction.Child.cs ConvertArg 实参类型转换失败 → CodeEE"),
            "调用 @SUB(A)（整型形参）传字符串实参：参数类型不匹配族。",
        ) {
            fn("@MAIN\nCALL SUB(\"x\")\nRETURN 0")
            fn("@SUB(A)\nRETURN A")
        }
    )

    out.add(
        buildOne(
            "builtin_arg_type_mismatch", "builtin-arg",
            anchorComment("IdentifierDictionary.cs:3631-3634 CheckArgumentType → CodeEE（Kotlin PureMethods STRLEN）"),
            "内建 STRLEN 传整数实参：内建参数类型不匹配族。",
        ) {
            fn("@MAIN\nLOCAL = 1\nLOCAL = STRLENS(1)\nRETURN 0")
        }
    )

    out.add(
        buildOne(
            "builtin_arg_count_mismatch", "builtin-arg",
            anchorComment("IdentifierDictionary.cs:3631-3634 引数が多すぎます / ArgsCountNotMatches"),
            "内建 POWER 只传 1 个实参（需要 2 个）：内建参数数量不匹配族。",
        ) {
            fn("@MAIN\nLOCAL = 1\nLOCAL = POWER(2)\nRETURN 0")
        }
    )

    out.add(
        buildOne(
            "host_not_wired_textbox", "host-not-wired",
            anchorComment("DebugMiscMethods GETTEXTBOX：宿主未注入 BuiltinHost.textBox → CodeEE（需要宿主接线）"),
            "宿主未接线的内建 GETTEXTBOX：占位名单归零后（Builtins.placeholderNames()==0）仍存在的「内建未实现」形态；以 oracle 实跑为准。",
        ) {
            fn("@MAIN\nLOCAL = 1\nPRINTFORM %GETTEXTBOX()%\nRETURN 0")
        }
    )

    out.add(
        buildOne(
            "tryc_catches_missing_func", "tryc",
            anchorComment("Instraction.Child.cs:3818-3844 TRYC 系 CALL：缺失函数时 JumpTo(CATCH 体首)，不进 CodeEE"),
            "TRYCCALL 不存在的函数：CATCH 分支执行、随后 ENDCATCH 之后继续（status=ok，console 钉住 CAUGHT/DONE）。",
        ) {
            fn(
                "@MAIN\nTRYCCALL NO_SUCH_FUNC()\nPRINTL NOT_CAUGHT\nCATCH\nPRINTL CAUGHT\nENDCATCH\nPRINTL DONE\nRETURN 0"
            )
        }
    )

    out.add(
        buildOne(
            "tryc_catches_call_arg_mismatch", "tryc",
            anchorComment("Instraction.Child.cs:3832-3842 ConvertArg 失败且 isTry → JumpTo(CATCH 体首)"),
            "TRYCCALL 实参类型不匹配：按 C# 4.981 应进 CATCH 而不是抛 CodeEE；以 oracle 实跑为准。",
        ) {
            fn(
                "@MAIN\nTRYCCALL SUB(\"x\")\nPRINTL NOT_CAUGHT\nCATCH\nPRINTL CAUGHT\nENDCATCH\nPRINTL DONE\nRETURN 0"
            )
            fn("@SUB(A)\nRETURN A")
        }
    )

    out.add(
        buildOne(
            "tryc_does_not_catch_runtime_zerodiv", "tryc",
            anchorComment("Instraction.Child.cs:3843-3846 TRYC 只包住缺失函数/实参转换，函数体内运行期 CodeEE 照常抛出"),
            "TRYCCALL 到内部 1.0/0.0 的用户函数：运行期 CodeEE 不由 TRYC 捕获（status=error，CATCH 未执行）——钉住 TRYC 边界。",
        ) {
            fn(
                "@MAIN\nTRYCCALL DIVZERO()\nPRINTL NOT_CAUGHT\nCATCH\nPRINTL CAUGHT\nENDCATCH\nPRINTL DONE\nRETURN 0"
            )
            fn("@DIVZERO()\nPRINTL IN\nLOCAL = 1.0 / 0.0\nPRINTL AFTER\nRETURN 0")
        }
    )

    out.add(
        buildOne(
            "tryc_success_path", "tryc",
            anchorComment("Instraction.Child.cs CALL_Instruction 命中目标：正常执行 callee，不跳 CATCH"),
            "TRYCCALL 命中已存在函数：正对照，钉住 callee 输出与 CATCH 体不执行。",
        ) {
            fn(
                "@MAIN\nTRYCCALL OK()\nPRINTL NO_CATCH\nCATCH\nPRINTL CAUGHT\nENDCATCH\nPRINTL DONE\nRETURN 0"
            )
            fn("@OK()\nPRINTL CALLEE\nRETURN 0")
        }
    )

    return out
}

private class Builder(private val funcs: ArrayList<FuncDef>) {
    fun fn(text: String) {
        funcs.add(parseFn(text))
    }
}

private fun buildOne(
    id: String,
    group: String,
    anchor: String,
    note: String,
    vars: List<DimSpec> = emptyList(),
    body: Builder.() -> Unit,
): Vector {
    val funcs = ArrayList<FuncDef>()
    Builder(funcs).body()
    return Vector(id, group, anchor, note, funcs, vars)
}

private fun run(args: Array<String>): Int {
    val outDir: Path = when {
        args.isNotEmpty() -> Paths.get(args[0])
        else -> {
            System.err.println("usage: GenErrorVectors <out-dir>")
            return 2
        }
    }
    val casesDir = outDir.resolve("cases")
    Files.createDirectories(casesDir)
    // 清掉旧产物：case 改名/删除后残留 json 会被误读成当前向量。
    Files.list(casesDir).use { stream ->
        stream.filter { it.fileName.toString().endsWith(".json") || it.fileName.toString().endsWith(".erb") }
            .forEach { Files.deleteIfExists(it) }
    }
    val vectors = buildVectors()
    val ids = vectors.map { it.id }
    check(ids.size == ids.toSet().size) { "duplicate case_id in error vectors" }
    val manifest = StringBuilder()
    manifest.append("case_id\tgroup\tstatus\terror_class\terror_line0\terror_display_line\terror_func\terror_pc\tmessage_utf16le_hex\tconsole_utf16le_hex\tnote\n")
    for (v in vectors) {
        val r = runVector(v)
        Files.write(casesDir.resolve("${v.id}.erb"), v.sourceText().toByteArray(StandardCharsets.UTF_8))
        Files.write(casesDir.resolve("${v.id}.json"), writeCaseJson(r).toByteArray(StandardCharsets.UTF_8))
        manifest.append(v.id).append('\t').append(v.group).append('\t').append(r.status).append('\t')
            .append(r.errorClass).append('\t').append(r.errorLine0).append('\t').append(r.errorDisplayLine).append('\t')
            .append(tsvField(r.errorFunc)).append('\t').append(r.errorPc).append('\t')
            .append(r.errorMessageHex).append('\t').append(r.consoleHex).append('\t')
            .append(tsvField(v.note)).append('\n')
        // Observable stderr/stdout progress is intentionally terse; the committed JSON is the oracle.
        println("case ${v.id}: status=${r.status} class=${r.errorClass} line0=${r.errorLine0} display=${r.errorDisplayLine} func=${r.errorFunc} msg=${r.errorMessage}")
    }
    Files.write(outDir.resolve("manifest.tsv"), manifest.toString().toByteArray(StandardCharsets.UTF_8))
    println("placeholders=${Builtins.registry.placeholderNames().size}")
    return 0
}

fun main(args: Array<String>) {
    kotlin.system.exitProcess(run(args))
}
