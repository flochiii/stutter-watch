package io.github.flochiii.stutterwatch

/** SQL literals are data, never shell text. Selection is intentionally explicit and bounded. */
internal object TraceFrames {
    const val LIMIT = 20000
    fun supportsSchema(frame: Set<String>, process: Set<String>) =
        frame.containsAll(setOf("id","ts","dur","upid","surface_frame_token","display_frame_token","layer_name","jank_type","present_type")) && process.containsAll(setOf("upid","pid","name"))
    data class Target(val packageName: String, val layer: String, val pids: List<Int>, val startNs: Long, val endNs: Long)
    fun isPackageLayer(packageName:String,layer:String) = Regex("(?<![A-Za-z0-9_.])${Regex.escape(packageName)}(?![A-Za-z0-9_.])").containsMatchIn(layer)
    fun literal(value: String): String {
        require(value.length <= 1024 && value.none { it == '\u0000' })
        return "'" + value.replace("'", "''") + "'"
    }
    fun query(targets: List<Target>, processLifetime: Boolean): String {
        require(targets.isNotEmpty() && targets.size <= 128)
        val selection = targets.joinToString(" OR ") { target ->
            require(target.packageName.matches(Regex("[A-Za-z][A-Za-z0-9_.]{1,199}")))
            require(target.layer.isNotBlank() && target.startNs >= 0 && target.endNs >= target.startNs)
            val pkg = literal(target.packageName)
            val process = "(p.name=$pkg OR substr(p.name,1,${target.packageName.length+1})=${literal(target.packageName+":")})"
            val pids = target.pids.filter { it > 0 }.distinct().take(64)
            val pid = if (pids.isEmpty()) "" else " AND p.pid IN (${pids.joinToString(",")})"
            "($process$pid AND f.layer_name=${literal(target.layer)} AND f.ts>=${target.startNs} AND f.ts<=${target.endNs})"
        }
        val lifetime = if (processLifetime) " AND (p.start_ts IS NULL OR f.ts>=p.start_ts) AND (p.end_ts IS NULL OR f.ts<p.end_ts)" else ""
        return """
            WITH selected AS (
              SELECT f.id,f.ts,f.dur,f.upid,p.pid,f.layer_name,f.surface_frame_token,f.display_frame_token,
                     f.jank_type,f.present_type
              FROM actual_frame_timeline_slice f JOIN process p USING(upid)
              WHERE f.dur>0 AND f.surface_frame_token>0 AND ($selection)$lifetime
            ),
            first_ids AS (
              SELECT min(id) AS id FROM selected GROUP BY upid,layer_name,surface_frame_token
            ),
            bounded AS (
              SELECT s.* FROM selected s JOIN first_ids k ON s.id=k.id ORDER BY s.ts LIMIT ${LIMIT+1}
            )
            SELECT hex(json_object('frames',json((SELECT coalesce(json_group_array(json_object(
              'ts',ts,'dur',dur,'upid',upid,'pid',pid,'layer',layer_name,'token',surface_frame_token,
              'display_token',display_frame_token,'jank_type',jank_type,'present_type',present_type)), '[]') FROM bounded)),
              'duplicates',(SELECT count(*) FROM selected)-(SELECT count(*) FROM first_ids),
              'start_ns',(SELECT start_ts FROM trace_bounds),'end_ns',(SELECT end_ts FROM trace_bounds))) AS result
        """.trimIndent()
    }
    /** OS attribution only. on_time_finish is deliberately absent from this classification. */
    fun classifications(jank: String): Set<String> {
        val types = jank.split(',').map { it.trim().lowercase() }.toSet()
        val result=mutableSetOf<String>()
        if (types.any { it.contains("app deadline") }) result.add("app")
        if (types.any { it.contains("surfaceflinger") || it.contains("display hal") }) result.add("surfaceflinger")
        if (types.any { it.contains("unknown") || it.contains("dropped") || it.contains("prediction error") }) result.add("unknown")
        if(result.isEmpty() && types.any {it !in setOf("", "none", "buffer stuffing")}) result.add("unknown")
        return result
    }
}
