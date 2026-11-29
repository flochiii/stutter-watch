package io.github.flochiii.stutterwatch

/** Reads actual frame work, without treating a static window's low FPS as a stall. */
class GfxFrames {
    data class Frame(val intendedNs: Long, val durationMs: Double, val pid: Int?)
    data class Reading(val misses: Long, val longestMs: Double?, val observations: List<Frame> = emptyList())
    private val lastFrame = mutableMapOf<Int?,Long>()
    private var lastCount: Long? = null
    private var initialized = false

    fun read(text: String, nowUptimeNs: Long): Reading {
        var columns = emptyList<String>()
        val frames = linkedMapOf<Pair<Int?,Long>, Pair<Double, Boolean?>>()
        var pid: Int? = null
        for (line in text.lineSequence()) {
            Regex("Graphics info for pid (\\d+)").find(line)?.let { pid=it.groupValues[1].toIntOrNull();columns=emptyList() }
            if (line.startsWith("Flags,")) { columns = line.trimEnd(',').split(','); continue }
            if (columns.isEmpty() || !line.startsWith("0,")) continue
            val fields = line.trimEnd(',').split(',')
            fun number(name: String): Long? = fields.getOrNull(columns.indexOf(name))?.toLongOrNull()
            val intended = number("IntendedVsync") ?: continue
            val completed = number("FrameCompleted") ?: continue
            if (intended <= 0 || completed <= intended || completed > nowUptimeNs || nowUptimeNs - completed > 5_000_000_000L) continue
            val duration = (completed - intended) / 1_000_000.0
            if (duration > 10_000) continue
            val deadline = number("FrameDeadline")?.takeIf { it > intended && it < Long.MAX_VALUE }
            if(frames.size<2048) frames[pid to intended] = duration to deadline?.let { completed > it }
        }
        val count = Regex("Janky frames:\\s*(\\d+)").find(text)?.groupValues?.get(1)?.toLongOrNull()
        val freshFrames = frames.filterKeys { it.second > (lastFrame[it.first] ?: 0L) }
        val fresh = freshFrames.values
        val misses = if (fresh.any { it.second != null }) fresh.count { it.second == true }.toLong()
            else if (count != null && lastCount != null && count >= lastCount!!) count - lastCount!! else 0L
        lastCount = count
        frames.keys.forEach { key ->lastFrame[key.first]=maxOf(lastFrame[key.first] ?: 0,key.second) }
        if(lastFrame.size>64) {val live=frames.keys.map {it.first}.toSet();lastFrame.keys.retainAll(live)}
        if (!initialized) { initialized = true; return Reading(0, null) }
        return Reading(misses, fresh.maxOfOrNull { it.first },freshFrames.map {(key,value)->Frame(key.second,value.first,key.first)})
    }
}
