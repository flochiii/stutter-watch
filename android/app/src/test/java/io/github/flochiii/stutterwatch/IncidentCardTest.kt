package io.github.flochiii.stutterwatch

import org.junit.Assert.*
import org.junit.Test
import java.io.File

class IncidentCardTest {
    @Test fun sanitizesIncidentIdAndChecksLocalizedShareKeys() {
        assertEquals("12345evil", sanitizeIncidentId("12345/../evil"))
        assertEquals("capture", sanitizeIncidentId("///"))

        val entries = Regex("\"([^\"]+)\"\\s*:\\s*\"((?:[^\"\\\\]|\\\\.)*)\"")
        val desktopLocales = File("../../locales")
        for (lang in setOf("de", "en", "es", "fr", "pl", "pt", "ru", "uk", "zh", "ja")) {
            val map = entries.findAll(File(desktopLocales, "$lang.json").readText())
                .associate { it.groupValues[1] to it.groupValues[2] }
            for (key in listOf("copy_summary", "copied", "save_png", "saved_png", "analysis_events", "analysis_suspects", "analysis_peaks", "analysis_foreground", "android_frame_jank", "android_thermal")) {
                assertTrue("$lang missing $key", !map[key].isNullOrBlank())
            }
        }
    }
}
