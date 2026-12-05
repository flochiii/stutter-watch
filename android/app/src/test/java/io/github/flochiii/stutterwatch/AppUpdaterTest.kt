package io.github.flochiii.stutterwatch

import org.junit.Assert.*
import org.junit.Test

class AppUpdaterTest {
    @Test fun comparesSemVerAndIgnoresPrereleases() {
        assertTrue(AppUpdater.isNewer("v0.5.1", "0.5.0"))
        assertTrue(AppUpdater.isNewer("0.6.0", "0.5.1"))
        assertFalse(AppUpdater.isNewer("v0.5.1", "0.5.1"))
        assertFalse(AppUpdater.isNewer("v0.5.2-rc1", "0.5.1"))
        assertFalse(AppUpdater.isNewer("invalid", "0.5.1"))
    }
}
