package io.github.flochiii.stutterwatch

import org.junit.Assert.*
import org.junit.Test

class ChartHistoryTest {
    @Test fun appendsDeltasAndDropsExpiredPointsWithoutWallClockOrdering() {
        val history = ChartHistory<Long>(3)
        assertEquals(listOf(100L, 90L), history.append("one", 2, 0, true, listOf(100L, 90L)))
        assertEquals(listOf(100L, 90L, 80L), history.append("one", 3, 0, false, listOf(80L)))
        assertEquals(listOf(90L, 80L, 70L), history.append("one", 4, 1, false, listOf(70L)))
        assertEquals(listOf(80L, 70L), history.append("one", 4, 2, false, emptyList()))
        assertEquals(4L, history.cursor)
    }
    @Test fun reopenedRecorderAndExpiredCursorResetTheCache() {
        val history = ChartHistory<Int>()
        history.append("one", 2, 0, true, listOf(1, 2))
        assertEquals(listOf(3), history.append("two", 1, 0, true, listOf(3)))
        assertEquals(listOf(9), history.append("two", 9, 8, true, listOf(9)))
    }
}
