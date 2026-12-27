package savebridge.oracle

import com.eratw.port.core.data.save.SaveData
import com.eratw.port.core.data.save.SaveFormat
import java.nio.file.Files
import java.nio.file.Path
import java.security.MessageDigest

private fun rebuilt(data: SaveData): SaveData = SaveData(
    fileType = data.fileType,
    uniqueCode = data.uniqueCode,
    scriptVersion = data.scriptVersion,
    text = data.text,
    characters = data.characters,
    variables = data.variables,
    emData = data.emData,
    compressed = data.compressed,
    version = data.version,
    droppedVariables = data.droppedVariables,
    droppedCharacterVariables = data.droppedCharacterVariables,
)

private fun sha256(bytes: ByteArray): String =
    MessageDigest.getInstance("SHA-256").digest(bytes).joinToString("") { "%02x".format(it) }

fun main(args: Array<String>) {
    require(args.size == 3 || args.size == 2) { "usage: transcode <in> <out> | hash <in>" }
    when (args[0]) {
        "transcode" -> {
            val data = SaveFormat.read(Files.readAllBytes(Path.of(args[1])))
            val sourcePayload = SaveFormat.encodePayload(data)
            val output = SaveFormat.write(rebuilt(data))
            Files.write(Path.of(args[2]), output)
            println("kotlin_payload_sha256=${sha256(sourcePayload)}")
            println("kotlin_bytes=${output.size}")
        }
        "hash" -> {
            val data = SaveFormat.read(Files.readAllBytes(Path.of(args[1])))
            println("kotlin_payload_sha256=${sha256(SaveFormat.encodePayload(data))}")
            println("kotlin_characters=${data.characters.size}")
            println("kotlin_variables=${data.variables.size}")
        }
        else -> error("unknown mode ${args[0]}")
    }
}
