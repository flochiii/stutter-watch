package io.github.flochiii.stutterwatch

/** Retains immutable point references; the JNI bridge transmits only new points. */
internal class ChartHistory<T>(private val limit: Int = 6002) {
    var generation = ""
        private set
    var cursor = 0L
        private set
    private var first = 0L
    private val points = java.util.ArrayDeque<T>()

    fun append(nextGeneration: String, nextCursor: Long, oldest: Long, reset: Boolean, delta: List<T>): List<T> {
        if (reset || generation != nextGeneration) {
            points.clear()
            first = oldest
        }
        generation = nextGeneration
        while (first < oldest && points.isNotEmpty()) { points.removeFirst(); first++ }
        delta.forEach { points.addLast(it) }
        while (points.size > limit) { points.removeFirst(); first++ }
        cursor = nextCursor
        return points.toList()
    }
}
