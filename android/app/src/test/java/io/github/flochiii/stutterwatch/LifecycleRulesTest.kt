package io.github.flochiii.stutterwatch

import org.junit.Assert.*
import org.junit.Test

class LifecycleRulesTest {
    @Test fun updatesKeepRecordingIntentButUserStopsAndUnknownStopsDoNot() {
        assertFalse(LifecycleRules.explicitUserStop("stop io.example.recorder due to installPackageLI"))
        assertTrue(LifecycleRules.explicitUserStop("stop io.example.recorder due to stop app"))
        assertTrue(LifecycleRules.explicitUserStop("force-stop by user"))
        assertTrue(LifecycleRules.explicitUserStop(null))
    }
}
