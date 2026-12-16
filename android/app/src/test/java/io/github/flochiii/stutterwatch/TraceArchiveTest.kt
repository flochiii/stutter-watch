package io.github.flochiii.stutterwatch

import org.junit.Assert.*
import org.junit.Test
import java.nio.file.Files
import java.util.zip.GZIPInputStream

class TraceArchiveTest {
    @Test fun explicitUnprotectWorksForLegacyProtectedFilenames() {
        val directory = Files.createTempDirectory("trace-protection-test").toFile()
        try {
            val file = directory.resolve("trace-1-protected.perfetto-trace.gz").apply { writeText("protected data") }
            assertTrue(TraceArchive.isProtected(file))
            TraceArchive.markProtection(file, false)
            assertFalse(TraceArchive.isProtected(file))
            TraceArchive.markProtection(file, true)
            assertTrue(TraceArchive.isProtected(file))
            TraceArchive.rotate(directory, 0, Long.MAX_VALUE)
            assertTrue(file.exists())
        } finally { directory.deleteRecursively() }
    }
    @Test fun rotationKeepsNewerHistoryAndEveryProtectedCapture() {
        val directory=Files.createTempDirectory("trace-retention-test").toFile()
        try {
            fun trace(name:String,bytes:Int,modified:Long)=directory.resolve(name).apply {writeBytes(ByteArray(bytes));setLastModified(modified)}
            val older=trace("trace-1.perfetto-trace.gz",4000,1000)
            val newer=trace("trace-2.perfetto-trace.gz",4000,2000)
            val protected=trace("trace-3.perfetto-trace.gz",9000,500)
            TraceArchive.protectActive(protected)
            val unrelated=trace("unrelated.perfetto-trace.gz",9000,500)
            TraceArchive.rotate(directory,6000,0)
            assertFalse(older.exists());assertTrue(newer.exists())
            assertTrue(protected.exists());assertTrue(unrelated.exists())
            TraceArchive.rotate(directory,0,3000)
            assertFalse(newer.exists());assertTrue(protected.exists())
        } finally {directory.deleteRecursively()}
    }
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
