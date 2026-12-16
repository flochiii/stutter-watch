package io.github.flochiii.stutterwatch

import org.junit.Assert.*
import org.junit.Test
import java.nio.file.Files

class OwnedImportTest {
    @Test fun recoveryRemovesOnlyOldCopiesWithTheirExactOwnershipMarker() {
        val root = Files.createTempDirectory("owned-import-test").toFile()
        try {
            val owned = OwnedImport.create(root, "frames.json")
            owned.file.writeText("partial import")
            val marker = root.resolve(".${owned.file.name}.sw-import-owner")
            val legacy = root.resolve("picker-1.jsonl").apply { writeText("keep") }
            val recent = OwnedImport.create(root, "csv")
            val now = System.currentTimeMillis()
            marker.setLastModified(now - 86_400_001)
            OwnedImport.recover(root, now)
            assertFalse(owned.file.exists()); assertFalse(marker.exists())
            assertTrue(legacy.exists()); assertTrue(recent.file.exists())
            recent.close()
            assertTrue(legacy.exists())
        } finally { root.deleteRecursively() }
    }
    @Test fun anUnrecognizedMarkerNeverAuthorizesDeletion() {
        val root = Files.createTempDirectory("owned-import-test").toFile()
        try {
            val owned = OwnedImport.create(root, "jsonl")
            val marker = root.resolve(".${owned.file.name}.sw-import-owner")
            marker.writeText("unknown")
            marker.setLastModified(1)
            OwnedImport.recover(root)
            assertTrue(owned.file.exists()); assertTrue(marker.exists())
        } finally { root.deleteRecursively() }
    }

    @Test fun malformedAndNonFileMarkersDoNotBlockRecoveryOfOtherMarkers() {
        val root = Files.createTempDirectory("owned-import-test").toFile()
        try {
            val owned = OwnedImport.create(root, "csv")
            val ownedMarker = root.resolve(".${owned.file.name}.sw-import-owner")
            val malformed = root.resolve(".sw-import-00000000-0000-0000-0000-000000000001.csv.sw-import-owner")
                .apply { writeText("partial or corrupted marker"); setLastModified(1) }
            val nonFile = root.resolve(".sw-import-00000000-0000-0000-0000-000000000002.csv.sw-import-owner")
                .apply { mkdir() }
            ownedMarker.setLastModified(1)

            OwnedImport.recover(root, System.currentTimeMillis())

            assertFalse(owned.file.exists())
            assertFalse(ownedMarker.exists())
            assertTrue(malformed.exists())
            assertTrue(nonFile.exists())
        } finally { root.deleteRecursively() }
    }

    @Test fun oldInterruptedMarkerWritesAreRemovedWithoutDeletingPayloads() {
        val root = Files.createTempDirectory("owned-import-test").toFile()
        try {
            val pending = root.resolve(".sw-import-owner-00000000-0000-0000-0000-000000000003.tmp")
                .apply { writeText("stutter-watch.android-import.v1\nsw-import-00000000-0000-0000-0000-000000000003.csv") }
            val possiblePayload = root.resolve("sw-import-00000000-0000-0000-0000-000000000003.csv")
                .apply { writeText("preserve without final exact ownership marker") }
            val now = System.currentTimeMillis()
            pending.setLastModified(now - 86_400_001)

            OwnedImport.recover(root, now)

            assertFalse(pending.exists())
            assertTrue(possiblePayload.exists())
        } finally { root.deleteRecursively() }
    }

    @Test fun anOwnedMarkerCannotDeleteAnEmptyDirectoryPayload() {
        val root = Files.createTempDirectory("owned-import-test").toFile()
        try {
            val name = "sw-import-00000000-0000-0000-0000-000000000004.csv"
            val payload = root.resolve(name).apply { assertTrue(mkdir()) }
            val marker = root.resolve(".$name.sw-import-owner")
                .apply { writeText("stutter-watch.android-import.v1\n$name"); setLastModified(1) }

            OwnedImport.recover(root, System.currentTimeMillis())

            assertTrue(payload.exists())
            assertTrue(payload.isDirectory)
            assertTrue(marker.exists())
        } finally { root.deleteRecursively() }
    }
}
