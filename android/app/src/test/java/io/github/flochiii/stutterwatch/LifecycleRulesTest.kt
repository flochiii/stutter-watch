package io.github.flochiii.stutterwatch

import org.junit.Assert.*
import org.junit.Test

class LifecycleRulesTest {
    @Test fun ecoSleepRequiresThirtySecondsAndWakesImmediately() {
        assertFalse(LifecycleRules.ecoSleep(Energy.Eco, false, 1000, 30999))
        assertTrue(LifecycleRules.ecoSleep(Energy.Eco, false, 1000, 31000))
        assertFalse(LifecycleRules.ecoSleep(Energy.Eco, true, 1000, 31000))
        assertFalse(LifecycleRules.ecoSleep(Energy.Full, false, 1000, 31000))
        assertFalse(LifecycleRules.ecoSleep(Energy.Eco, false, 1000, 999))
    }
    @Test fun updatesKeepRecordingIntentButUserStopsAndUnknownStopsDoNot() {
        assertFalse(LifecycleRules.explicitUserStop("stop io.example.recorder due to installPackageLI"))
        assertTrue(LifecycleRules.explicitUserStop("stop io.example.recorder due to stop app"))
        assertTrue(LifecycleRules.explicitUserStop("force-stop by user"))
        assertTrue(LifecycleRules.explicitUserStop(null))
    }
}
