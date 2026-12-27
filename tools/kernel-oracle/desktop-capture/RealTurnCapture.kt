package oracle.capture

import androidx.sqlite.driver.bundled.BundledSQLiteDriver
import com.rusera.port.core.host.InputRequest
import com.rusera.port.core.loader.BootMetadata
import com.rusera.port.core.loader.ProgramLoader
import com.rusera.port.core.proc.GameSession
import com.rusera.port.core.proc.NoSaveSystemOps
import com.rusera.port.core.proc.SessionIdentity
import com.rusera.port.core.proc.SessionRuntime
import com.rusera.port.core.proc.SessionUi
import com.rusera.port.core.proc.StateStep
import com.rusera.port.desktop.ScriptPump
import com.rusera.port.render.view.ScreenLayout
import com.rusera.port.sqlite.AndroidXSqliteDriver
import java.io.File
import java.io.PrintWriter
import java.net.InetAddress
import java.nio.file.Files
import java.nio.file.Path
import java.nio.file.Paths
import java.security.MessageDigest
import java.time.Instant
import kotlin.system.exitProcess

/**
 * Kernel oracle real-turn capture (WAVE2 w2-oracle).
 *
 * Drives the Kotlin desktop VM (core-vm, headless, no wgpu) through the real
 * BEGIN TITLE -> new game -> first screen chain, capturing at every input wait:
 *   - full console display lines as UTF-16LE lowercase hex (events.jsonl + console/screen-NN.txt.hex)
 *   - runtime state / InputRequest / last StateStep (state.json)
 *   - metadata + environment (capture.json)
 *
 * Deterministic fields only in events.jsonl / state.json; wall-clock numbers stay in capture.json.
 */
private const val CONSOLE_COLUMNS = 199
private const val SCHEMA_CAPTURE = "kernel-oracle-real-turn/v1"
private const val SCHEMA_STATE = "kernel-oracle-real-turn-state/v1"

private class Opts {
    var erbcDir: String = ""
    var gameDir: String = ""
    var workDir: String = ""
    var outDir: String = ""
    var caseName: String = "title-newgame-firstscreen"
    var scriptPath: String? = null
    var stopOn: String? = null
    var timeoutMs: Long = 900_000L
    var maxScreens: Int = 600
    var screenW: Int = 2400
    var screenH: Int = 1350
    var densityDpi: Int = 160
    var frameGate: Boolean = false
    var sourceGameDir: String? = null
    var saveOps: Boolean = true
}

private fun parseArgs(args: Array<String>): Opts {
    val o = Opts()
    var i = 0
    while (i < args.size) {
        val a = args[i]
        fun next(): String {
            i += 1
            if (i >= args.size) error("missing value for $a")
            return args[i]
        }
        when (a) {
            "--erbc-dir" -> o.erbcDir = next()
            "--game-dir" -> o.gameDir = next()
            "--work" -> o.workDir = next()
            "--out" -> o.outDir = next()
            "--case" -> o.caseName = next()
            "--script" -> o.scriptPath = next()
            "--stop-on" -> o.stopOn = next()
            "--timeout-ms" -> o.timeoutMs = next().toLong()
            "--max-screens" -> o.maxScreens = next().toInt()
            "--screen-w" -> o.screenW = next().toInt()
            "--screen-h" -> o.screenH = next().toInt()
            "--dpi" -> o.densityDpi = next().toInt()
            "--frame-gate" -> o.frameGate = true
            "--source-game-dir" -> o.sourceGameDir = next()
            "--no-save-ops" -> o.saveOps = false
            else -> error("unknown arg: $a")
        }
        i += 1
    }
    require(o.erbcDir.isNotEmpty() && o.gameDir.isNotEmpty() && o.workDir.isNotEmpty() && o.outDir.isNotEmpty()) {
        "required: --erbc-dir --game-dir --work --out"
    }
    return o
}

private fun sha256Hex(path: Path): String {
    val md = MessageDigest.getInstance("SHA-256")
    Files.newInputStream(path).use { ins ->
        val buf = ByteArray(1 shl 20)
        while (true) {
            val n = ins.read(buf)
            if (n < 0) break
            md.update(buf, 0, n)
        }
    }
    return md.digest().joinToString("") { "%02x".format(it) }
}

private fun utf16leHex(s: String): String =
    s.toByteArray(Charsets.UTF_16LE).joinToString("") { "%02x".format(it) }

private fun jstr(s: String?): String {
    if (s == null) return "null"
    val sb = StringBuilder(s.length + 2)
    sb.append('"')
    for (ch in s) {
        when (ch) {
            '"' -> sb.append("\\\"")
            '\\' -> sb.append("\\\\")
            '\n' -> sb.append("\\n")
            '\r' -> sb.append("\\r")
            '\t' -> sb.append("\\t")
            '\b' -> sb.append("\\b")
            '\u000c' -> sb.append("\\f")
            else -> {
                val c = ch.code
                if (c < 0x20 || c == 0x7f || (c in 0x80..0x9f) || c == 0x2028 || c == 0x2029) {
                    sb.append("\\u%04x".format(c))
                } else {
                    sb.append(ch)
                }
            }
        }
    }
    sb.append('"')
    return sb.toString()
}

private fun reqJson(req: InputRequest?): String {
    if (req == null) return "null"
    return "{" +
        "\"type\":" + jstr(req.type.name) + "," +
        "\"form\":" + jstr(req.form.name) + "," +
        "\"one_input\":" + req.oneInput + "," +
        "\"has_def\":" + req.hasDef + "," +
        "\"def_int\":" + req.defInt + "," +
        "\"def_str\":" + jstr(req.defStr) + "," +
        "\"time_limit\":" + req.timeLimit + "," +
        "\"display_time\":" + req.displayTime + "," +
        "\"time_up_message\":" + jstr(req.timeUpMessage) + "," +
        "\"mouse_input\":" + req.mouseInput + "," +
        "\"script_line\":" + req.scriptLine + "," +
        "\"macro_enabled\":" + req.macroEnabled + "," +
        "\"no_focus\":" + req.noFocus + "," +
        "\"need_value\":" + req.needValue +
        "}"
}

private fun stepJson(step: StateStep?): String {
    if (step == null) return "null"
    val b = step.blocker
    return "{" +
        "\"outcome\":" + jstr(step.outcome.name) + "," +
        "\"handler\":" + jstr(step.handler) + "," +
        "\"from\":" + jstr(step.from?.name) + "," +
        "\"to\":" + jstr(step.to?.name) + "," +
        "\"called_function\":" + jstr(step.calledFunction) + "," +
        "\"blocker\":" + (if (b == null) "null" else jstr(b.tuple())) +
        "}"
}

private fun defaultSubmit(req: InputRequest?): String {
    if (req == null) return ""
    if (req.hasDef) {
        return if (req.type == InputRequest.InputType.STR) req.defStr else req.defInt.toString()
    }
    return if (req.type == InputRequest.InputType.STR) "" else "0"
}

private fun isAutoForm(req: InputRequest?): Boolean {
    if (req == null) return true
    return when (req.form) {
        InputRequest.RequestForm.ANY_KEY,
        InputRequest.RequestForm.ENTER_KEY,
        InputRequest.RequestForm.VOID -> true
        else -> false
    }
}

fun main(args: Array<String>) {
    val code = try {
        run(parseArgs(args))
    } catch (t: Throwable) {
        System.err.println("[real-turn][FATAL] ${t.javaClass.name}: ${t.message}")
        t.printStackTrace()
        2
    }
    exitProcess(code)
}

private fun run(o: Opts): Int {
    val erbcDir = Paths.get(o.erbcDir).toAbsolutePath().normalize()
    val gameDir = Paths.get(o.gameDir).toAbsolutePath().normalize()
    val workDir = Paths.get(o.workDir).toAbsolutePath().normalize()
    val outDir = Paths.get(o.outDir).toAbsolutePath().normalize()
    Files.createDirectories(workDir.resolve("sql"))
    Files.createDirectories(outDir.resolve("console"))

    val erbcPath = erbcDir.resolve("program.erbc")
    val metaPath = erbcDir.resolve("program.meta")
    val idxPath = erbcDir.resolve("program.stmt.idx")
    for (p in listOf(erbcPath, metaPath, idxPath)) {
        require(Files.isRegularFile(p)) { "missing runtime artifact: $p" }
    }

    // script: one line per scripted (non any-key) wait; blank line / exhausted = host default.
    val scriptLines: List<String> = o.scriptPath?.let { sp ->
        Files.readAllLines(Paths.get(sp), Charsets.UTF_8).map { line ->
            // keep raw text except strip trailing CR
            line.trimEnd('\r')
        }
    } ?: emptyList()

    val layout = ScreenLayout.fixedColumns(o.screenW, o.densityDpi, CONSOLE_COLUMNS)
    println("[real-turn] loading erbc=$erbcPath layout canvasW=${layout.canvasWidthPx} fontPx=${layout.fontPixelSize}")

    val program = ProgramLoader.loadMapped(erbcPath)
    val metadata = BootMetadata.read(metaPath.toString())
    val sqlDriver = AndroidXSqliteDriver(BundledSQLiteDriver(), gameDir, workDir.resolve("sql"))
    val session = GameSession(
        sessionIdentity = SessionIdentity(gameRoot = gameDir, program = program, metadata = metadata),
        sessionRuntime = SessionRuntime(
            randSeed = 20260226L,
            // default production wiring: null -> FileSystemOps(store, RootedSaveFileIo(gameRoot...)).
            // Writing happens only inside the gameRoot (sav/ dat/), hence --game-dir must be an
            // isolated root (junctions for read-only corpus subtrees, real sav/ dat/ dirs).
            systemOps = if (o.saveOps) null else NoSaveSystemOps,
            sqlDriver = sqlDriver,
        ),
        sessionUi = SessionUi(
            consoleWidth = CONSOLE_COLUMNS,
            frameGateEnabled = o.frameGate,
            clientWidthPx = layout.canvasWidthPx.toLong(),
            clientHeightPx = o.screenH.toLong(),
            deviceFontPixelSize = layout.fontPixelSize,
        ),
    )
    val sink = session.inputSink
    val console = session.console
    val rt = session.runtime
    val pump = ScriptPump(session)

    val captureStarted = Instant.now()
    val startNs = System.nanoTime()
    val deadlineNs = startNs + o.timeoutMs * 1_000_000L

    val eventsFile = outDir.resolve("events.jsonl")
    val eventsWriter = PrintWriter(Files.newBufferedWriter(eventsFile, Charsets.UTF_8))
    val screens = mutableListOf<String>()   // state.json screen objects
    var seq = 0L
    var screenIdx = 0
    var scriptIdx = 0
    var status = "RUNNING"
    var lastSubmit: String? = null
    var terminalBeforeClose: String? = null

    fun waitUntil(cond: () -> Boolean): Boolean {
        while (true) {
            if (cond()) return true
            if (System.nanoTime() > deadlineNs) return false
            if (!pump.threadAlive && pump.terminal == null) { /* keep waiting for terminal set in finally */ }
            Thread.sleep(5)
        }
    }

    try {
        pump.start()
        while (status == "RUNNING") {
            // 1) wait for: a wait point ready to consume input, or terminal
            val ready = waitUntil { (sink.isAwaiting && sink.pendingCount == 0) || pump.terminal != null }
            if (!ready) { status = "TIMEOUT"; break }
            if (pump.terminal != null) { status = "COMPLETED"; break }
            if (!(sink.isAwaiting && sink.pendingCount == 0)) continue

            // 2) decide submission — mirrors ExploreBoot/BootRecipe semantics (ExploreBoot.kt,
            //    ExploreDriver.bootNextActionLocked/bootActionFor/feederSubmit):
            //    * any-key wait (readAnyKey path): consumes the next script step only when it is
            //      a blank/"Enter" advance step; otherwise auto-passes without consuming.
            //    * value wait (waitInput path): consumes the next script step; blank/"Enter" = 0;
            //      numeric text on INT wait = int; text (or STR wait) = string; exhausted recipe =
            //      defaultAdvance (INT -> 0, STR -> "").
            val req = sink.awaiting
            val anyKey = req == null || sink.awaitingAnyKey ||
                req.form == InputRequest.RequestForm.ANY_KEY ||
                req.form == InputRequest.RequestForm.ENTER_KEY
            val rawPending = if (scriptIdx < scriptLines.size) scriptLines[scriptIdx] else null
            fun isEnterStep(s: String): Boolean {
                val t = s.trim()
                return t.isEmpty() || t.equals("Enter", ignoreCase = true)
            }
            var auto = true
            var submitInt = false
            var submitText: String? = null
            var usedStep: Int? = null
            if (anyKey) {
                if (rawPending != null && isEnterStep(rawPending)) {
                    usedStep = scriptIdx + 1
                    scriptIdx += 1
                    auto = false
                }
                submitInt = true
                submitText = "0"   // PassAnyKey -> submitInt(0)
            } else if (rawPending != null) {
                usedStep = scriptIdx + 1
                scriptIdx += 1
                auto = false
                val t = rawPending.trim()
                val n = t.toLongOrNull()
                if (isEnterStep(rawPending)) {
                    submitInt = true
                    submitText = "0"          // Enter on value wait -> FeedInt(0)
                } else if (n == null) {
                    submitInt = false
                    submitText = t          // FeedStr(raw)
                } else if (req != null && req.type == InputRequest.InputType.STR) {
                    submitInt = false
                    submitText = t          // numeric recipe on STR wait -> FeedStr(raw)
                } else {
                    submitInt = true
                    submitText = n.toString()
                }
            } else {
                auto = true
                if (req != null && req.type == InputRequest.InputType.STR) {
                    submitInt = false
                    submitText = ""
                } else {
                    submitInt = true
                    submitText = "0"
                }
            }

            // 3) capture screen at wait point
            val lines = console.lines()
            val visibleText = StringBuilder()
            val hexLines = ArrayList<String>(lines.size)
            // events.jsonl holds only print/newline records (compare_golden.py minimal-golden schema).
            // Per-screen wait/submit/request metadata lives in state.json screens[] and capture.json.
            val sbState = StringBuilder()
            sbState.append("\n  {\"step\":$screenIdx,\"script_step\":").append(usedStep?.toString() ?: "null")
                .append(",\"auto\":").append(auto)
                .append(",\"wait_kind\":").append(jstr(if (anyKey) "any_key" else "value"))
                .append(",\"submit\":").append(jstr(submitText))
                .append(",\"submit_via\":").append(jstr(if (submitInt) "int" else "str"))
                .append(",\"awaiting_any_key\":").append(anyKey)
                .append(",\"request\":").append(reqJson(req))
                .append(",\"system_state\":").append(jstr(rt.systemState.name))
                .append(",\"current_function\":").append(jstr(rt.currentFunctionKey()))
                .append(",\"real_consumed_seq\":").append(sink.lastConsumedSeq)
                .append(",\"console_lines\":").append(lines.size)
                .append(",\"last_step\":").append(stepJson(pump.lastStep))
                .append("}")
            screens.add(sbState.toString())

            for ((li, line) in lines.withIndex()) {
                val text = console.textOf(line)
                val hex = utf16leHex(text)
                hexLines.add(hex)
                visibleText.append(text).append('\n')
                if (text.isNotEmpty()) {
                    eventsWriter.println("{\"seq\":" + (seq++) + ",\"kind\":\"print\",\"utf16le_hex\":\"" + hex + "\",\"step\":" + screenIdx + ",\"line\":" + li + "}")
                }
                if (line.isLineEnd) {
                    eventsWriter.println("{\"seq\":" + (seq++) + ",\"kind\":\"newline\",\"step\":$screenIdx,\"line\":$li}")
                }
            }
            val hexDoc = buildString {
                append("# screen ").append(screenIdx).append("; display lines=").append(lines.size)
                append("; encoding=UTF-16LE lowercase hex; one display line per record\n")
                for ((li, h) in hexLines.withIndex()) {
                    append(li).append('\t').append(h).append('\n')
                }
            }
            Files.write(outDir.resolve("console").resolve("screen-%03d.txt.hex".format(screenIdx)), hexDoc.toByteArray(Charsets.UTF_8))

            println("[real-turn] screen#$screenIdx auto=$auto submit=${submitText?.let { jstr(it) }} " +
                "state=${rt.systemState.name} fn=${rt.currentFunctionKey()} lines=${lines.size} " +
                "req=${req?.let { "${it.type}/${it.form} def=${it.hasDef}:${it.defInt}:${it.defStr}" }} anyKey=$anyKey " +
                "elapsedMs=${(System.nanoTime() - startNs) / 1_000_000L}")

            // 4) stop conditions
            val stopToken = o.stopOn
            val tailProbe = console.tailText(200)
            if (stopToken != null && tailProbe.any { it.contains(stopToken) }) {
                status = "STOPPED_ON"
                lastSubmit = null
                break
            }
            if (screenIdx + 1 >= o.maxScreens) {
                status = "MAX_SCREENS"
                lastSubmit = null
                break
            }

            // 5) submit and wait for consumption
            val seqBefore = sink.lastConsumedSeq
            val submitted = if (submitInt) sink.submitInt(submitText.toLong()) else sink.submit(submitText, false)
            lastSubmit = submitText
            if (!submitted) {
                println("[real-turn][WARN] submit rejected at screen#$screenIdx text=${jstr(submitText)}; waiting for state change")
            }
            val consumed = waitUntil {
                pump.terminal != null || !sink.isAwaiting || sink.lastConsumedSeq > seqBefore
            }
            if (!consumed) { status = "TIMEOUT_AFTER_SUBMIT"; break }
            screenIdx += 1
            eventsWriter.flush()
        }
    } finally {
        eventsWriter.flush()
        eventsWriter.close()
        terminalBeforeClose = pump.terminal
        runCatching { session.close() }
        runCatching { pump.join(2000) }
    }

    val elapsedMs = (System.nanoTime() - startNs) / 1_000_000L
    // Read before session.close(): closing the session makes the pump record an
    // INPUT_SINK_CLOSED terminal, which is a teardown artifact, not VM behavior.
    val terminal = terminalBeforeClose

    // state.json
    val stateText = buildString {
        append("{\n")
        append("  \"schema\": ").append(jstr(SCHEMA_STATE)).append(",\n")
        append("  \"case\": ").append(jstr(o.caseName)).append(",\n")
        append("  \"status\": ").append(jstr(status)).append(",\n")
        append("  \"terminal\": ").append(jstr(terminal)).append(",\n")
        append("  \"final_console_lines\": ").append(runCatching { console.displayLineCount }.getOrDefault(-1)).append(",\n")
        append("  \"screens\": [")
        screens.forEachIndexed { i, s -> if (i > 0) append(","); append(s) }
        append("\n  ]\n}\n")
    }
    Files.write(outDir.resolve("state.json"), stateText.toByteArray(Charsets.UTF_8))

    // capture.json
    val artifacts = listOf("program.erbc", "program.meta", "program.stmt.idx").joinToString(",") { name ->
        val p = erbcDir.resolve(name)
        "{\"name\":${jstr(name)},\"bytes\":${Files.size(p)},\"sha256\":${jstr(sha256Hex(p))}}"
    }
    val manifestTxt = erbcDir.resolve("manifest.txt")
    val manifestSha = if (Files.isRegularFile(manifestTxt)) jstr(sha256Hex(manifestTxt)) else "null"
    val varSizeCsv = gameDir.resolve("CSV").resolve("VariableSize.csv")
    val varSizeSha = if (Files.isRegularFile(varSizeCsv)) jstr(sha256Hex(varSizeCsv)) else "null"
    val erbCount = runCatching {
        Files.walk(gameDir.resolve("ERB")).use { st -> st.filter { Files.isRegularFile(it) }.count() }
    }.getOrDefault(-1L)
    val csvCount = runCatching {
        Files.walk(gameDir.resolve("CSV")).use { st -> st.filter { Files.isRegularFile(it) }.count() }
    }.getOrDefault(-1L)
    val scriptRaw = if (o.scriptPath != null) Files.readAllBytes(Paths.get(o.scriptPath!!)) else ByteArray(0)
    // Canonical LF bytes: git core.autocrlf on Windows turns the checked-out script CRLF while the
    // captured lines are identical; hash the same script deterministically across hosts.
    val scriptCanonical = String(scriptRaw, Charsets.UTF_8)
        .replace("\r\n", "\n").replace('\r', '\n').toByteArray(Charsets.UTF_8)
    val scriptSha = MessageDigest.getInstance("SHA-256").digest(scriptCanonical).joinToString("") { "%02x".format(it) }
    val hostname = runCatching { InetAddress.getLocalHost().hostName }.getOrDefault("unknown")

    val captureText = buildString {
        append("{\n")
        append("  \"schema\": ").append(jstr(SCHEMA_CAPTURE)).append(",\n")
        append("  \"case\": ").append(jstr(o.caseName)).append(",\n")
        append("  \"status\": ").append(jstr(status)).append(",\n")
        append("  \"terminal\": ").append(jstr(terminal)).append(",\n")
        append("  \"entry\": \"BEGIN TITLE -> new game -> first screen (ScriptPump beginStep(TITLE)/resumeSystem, headless, no wgpu)\",\n")
        append("  \"console_encoding\": \"UTF-16LE lowercase hex; one record per display line in console/screen-NNN.txt.hex; events.jsonl print records carry the same bytes in utf16le_hex; newline events mark DisplayLine.isLineEnd\",\n")
        append("  \"screens\": ").append(screens.size).append(",\n")
        append("  \"inputs_scripted_consumed\": ").append(scriptIdx).append(",\n")
        append("  \"inputs_scripted_total\": ").append(scriptLines.size).append(",\n")
        append("  \"script\": {\"path\":").append(jstr(o.scriptPath)).append(",\"sha256\":").append(jstr(scriptSha))
            .append(",\"lines\":[").append(scriptLines.joinToString(",") { jstr(it) }).append("]},\n")
        append("  \"stop_on\": ").append(jstr(o.stopOn)).append(",\n")
        append("  \"erbc\": {\"dir\":").append(jstr(erbcDir.toString())).append(",\"artifacts\":[").append(artifacts)
            .append("],\"manifest_sha256\":").append(manifestSha).append(",\"layouts\":{\"version\":")
            .append(runCatching { com.rusera.port.core.loader.MappedErbc.open(erbcPath).use { it.header.version } }.getOrNull() ?: -1)
            .append("}},\n")
        append("  \"metadata\": {\"engine_tag\":").append(jstr(metadata.engineTag))
            .append(",\"functions\":").append(metadata.functions.size)
            .append(",\"labels\":").append(metadata.labels.size)
            .append(",\"program_sha256\":").append(jstr(metadata.programSha256)).append("},\n")
        append("  \"corpus\": {\"dir\":").append(jstr(gameDir.toString()))
            .append(",\"source_dir\":").append(jstr(o.sourceGameDir))
            .append(",\"save_ops\":").append(jstr(if (o.saveOps) "FileSystemOps(default; writes gameRoot/sav,dat)" else "NoSaveSystemOps"))
            .append(",\"erb_files\":").append(erbCount)
            .append(",\"csv_files\":").append(csvCount)
            .append(",\"variable_size_csv_sha256\":").append(varSizeSha).append("},\n")
        append("  \"environment\": {\"os\":").append(jstr(System.getProperty("os.name")))
            .append(",\"os_version\":").append(jstr(System.getProperty("os.version")))
            .append(",\"os_arch\":").append(jstr(System.getProperty("os.arch")))
            .append(",\"java_version\":").append(jstr(System.getProperty("java.version")))
            .append(",\"java_vm\":").append(jstr(System.getProperty("java.vm.name")))
            .append(",\"hostname\":").append(jstr(hostname))
            .append(",\"console_columns\":").append(CONSOLE_COLUMNS)
            .append(",\"screen_w\":").append(o.screenW)
            .append(",\"screen_h\":").append(o.screenH)
            .append(",\"density_dpi\":").append(o.densityDpi)
            .append(",\"canvas_width_px\":").append(layout.canvasWidthPx)
            .append(",\"font_pixel_size\":").append(layout.fontPixelSize)
            .append(",\"frame_gate_enabled\":").append(o.frameGate)
            .append(",\"rand_seed\":20260226},\n")
        append("  \"started_at_utc\": ").append(jstr(captureStarted.toString())).append(",\n")
        append("  \"elapsed_ms\": ").append(elapsedMs).append("\n")
        append("}\n")
    }
    Files.write(outDir.resolve("capture.json"), captureText.toByteArray(Charsets.UTF_8))

    println("[real-turn] DONE status=$status terminal=$terminal screens=${screens.size} elapsedMs=$elapsedMs out=$outDir")
    return when (status) {
        "COMPLETED", "STOPPED_ON" -> 0
        else -> 3
    }
}
