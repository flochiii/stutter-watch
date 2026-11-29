package io.github.flochiii.stutterwatch

import org.junit.Assert.*
import org.junit.Test
import java.nio.file.Files
import java.util.zip.GZIPInputStream

class TraceArchiveTest {
    @Test fun compressionKeepsExactBytesBeforeRemovingRawInput() {
        val directory = Files.createTempDirectory("trace-archive-test").toFile()
        try {
            val raw = directory.resolve("trace-1.perfetto-trace")
            val bytes = ByteArray(131072) { (it % 251).toByte() }
            raw.writeBytes(bytes)
            val archive = TraceArchive.compress(raw)
            assertFalse(raw.exists())
            assertArrayEquals(bytes, GZIPInputStream(archive.inputStream()).use { it.readBytes() })
            assertTrue(archive.length() < bytes.size)
        } finally { directory.deleteRecursively() }
    }
    @Test fun conflictingArchiveNeverDeletesTheOriginal() {
        val directory = Files.createTempDirectory("trace-archive-test").toFile()
        try {
            val raw = directory.resolve("trace-2.perfetto-trace")
            val bytes = ByteArray(1024) { 42 }
            raw.writeBytes(bytes)
            directory.resolve(raw.name + ".gz").writeText("invalid archive")
            try { TraceArchive.compress(raw); fail("Expected a collision failure") } catch (_: java.io.IOException) { }
            assertTrue(raw.exists())
            assertArrayEquals(bytes, raw.readBytes())
        } finally { directory.deleteRecursively() }
    }
}
