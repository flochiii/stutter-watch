package io.github.flochiii.stutterwatch

import java.io.Closeable
import java.io.File
import java.nio.file.AtomicMoveNotSupportedException
import java.nio.file.Files
import java.nio.file.StandardCopyOption
import java.util.UUID

/** A sidecar proves ownership of picker/derived copies left by process death. */
internal class OwnedImport private constructor(val file: File, private val marker: File) : Closeable {
    override fun close() {
        check(!Files.isSymbolicLink(file.toPath())) { "Owned import was replaced by a link" }
        if (file.exists()) {
            check(file.isFile) { "Owned import was replaced by a non-file" }
            check(file.delete()) { "Cannot remove internal import copy" }
        }
        check(!marker.exists() || marker.delete()) { "Cannot remove import ownership marker" }
    }
    companion object {
        const val RESERVE = 64L * 1024 * 1024
        private const val OWNER = "stutter-watch.android-import.v1\n"
        private const val MARKER_SUFFIX = ".sw-import-owner"
        private const val TEMP_MARKER_PREFIX = ".sw-import-owner-"
        private const val TEMP_MARKER_SUFFIX = ".tmp"
        private const val RECOVERY_AGE = 86_400_000L
        private val NAME_PATTERN = Regex("sw-import-[0-9a-f-]{36}\\.(csv|jsonl|jsonl\\.lz4|frames\\.json)")
        private val TEMP_MARKER_PATTERN = Regex("\\.sw-import-owner-[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}\\.tmp")
        fun create(root: File, suffix: String): OwnedImport {
            require(suffix in setOf("csv", "jsonl", "jsonl.lz4", "frames.json"))
            check(root.mkdirs() || root.isDirectory)
            check(!Files.isSymbolicLink(root.toPath())) { "Import directory cannot be a link" }
            check(root.usableSpace > RESERVE) { "Import would consume the recording disk reserve" }
            val file = root.resolve("sw-import-${UUID.randomUUID()}.$suffix")
            val marker = root.resolve(".${file.name}$MARKER_SUFFIX")
            // Reserve the payload exclusively before publishing ownership. This means a
            // marker can never authorize deletion of a pre-existing file after a crash.
            check(file.createNewFile()) { "Import filename collision" }
            val pending = root.resolve("$TEMP_MARKER_PREFIX${UUID.randomUUID()}$TEMP_MARKER_SUFFIX")
            try {
                check(pending.createNewFile()) { "Import marker filename collision" }
                pending.writeText(OWNER + file.name)
                try {
                    Files.move(pending.toPath(), marker.toPath(), StandardCopyOption.ATOMIC_MOVE)
                } catch (error: AtomicMoveNotSupportedException) {
                    throw IllegalStateException("Cannot atomically publish import ownership marker", error)
                }
            } catch (error: Exception) {
                pending.delete()
                if (!Files.isSymbolicLink(file.toPath())) file.delete()
                throw error
            }
            return OwnedImport(file, marker)
        }
        fun recover(root: File, now: Long = System.currentTimeMillis()) {
            try {
                if (!root.isDirectory || Files.isSymbolicLink(root.toPath())) return
                val entries = root.listFiles().orEmpty()
                entries.filter(::isTemporaryMarker).forEach { safely { removeStaleTemporary(it, now) } }
                entries.filter { it.name.startsWith(".") && it.name.endsWith(MARKER_SUFFIX) }.forEach { marker ->
                    safely { recoverMarker(root, marker, now) }
                }
            } catch (_: Exception) {
                // Recovery is best effort during startup; inaccessible directories must not
                // prevent other archive recovery from running.
            }
        }

        private fun isTemporaryMarker(file: File): Boolean = TEMP_MARKER_PATTERN.matches(file.name)

        private fun oldEnough(file: File, now: Long): Boolean {
            val modified = file.lastModified()
            return modified <= now && now - modified >= RECOVERY_AGE
        }

        private fun removeStaleTemporary(file: File, now: Long) {
            if (!file.isFile || Files.isSymbolicLink(file.toPath()) || !oldEnough(file, now)) return
            file.delete()
        }

        private fun recoverMarker(root: File, marker: File, now: Long) {
            if (!marker.isFile || Files.isSymbolicLink(marker.toPath()) || marker.length() > 256 || !oldEnough(marker, now)) return
            val name = marker.name.removePrefix(".").removeSuffix(MARKER_SUFFIX)
            if (!NAME_PATTERN.matches(name)) return
            if (marker.readText(Charsets.UTF_8) == OWNER + name) OwnedImport(root.resolve(name), marker).close()
        }

        private inline fun safely(action: () -> Unit) {
            try { action() } catch (_: Exception) { /* Continue with other markers. */ }
        }
    }
}
