package io.github.flochiii.stutterwatch

import android.content.Context
import org.json.JSONArray
import org.json.JSONObject
import java.io.File
import java.security.MessageDigest
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.Executors
import java.util.concurrent.TimeUnit
import java.util.zip.GZIPInputStream
import java.util.zip.GZIPOutputStream

/** One bounded, app-UID analysis process at a time. Recording never waits for analysis. */
object TraceArchive {
    private class DeferredAnalysis : Exception()
    private fun canAnalyze(context: Context): Boolean {
        val memory=android.app.ActivityManager.MemoryInfo()
        context.getSystemService(android.app.ActivityManager::class.java).getMemoryInfo(memory)
        return !memory.lowMemory && memory.availMem>=512L*1024*1024
    }
    private val active=ConcurrentHashMap.newKeySet<String>()
    fun started(file: File) { active.add(file.absolutePath) }
    fun stopped(file: File) { active.remove(file.absolutePath) }
    private fun base(file: File): String {
        var path=file.absolutePath.removeSuffix(".meta.json.tmp").removeSuffix(".meta.json").removeSuffix(".gzip.tmp").removeSuffix(".protected").removeSuffix(".gz")
        if(path.endsWith(".partial")) path=path.removeSuffix(".partial")+".perfetto-trace"
        return path
    }
    @Synchronized fun protectActive(file: File) { File(base(file)+".protected").createNewFile() }
    data class Usage(val ordinary: Long, val protected: Long)
    fun usage(context: Context): Usage {
        var ordinary=0L;var protected=0L
        context.filesDir.resolve("traces").listFiles().orEmpty().filter { it.isFile }.forEach { file ->
            if(isProtected(file)) protected+=file.length()
            else ordinary+=file.length()
        }
        return Usage(ordinary,protected)
    }
    private val worker = Executors.newSingleThreadExecutor()
    private val pending = ConcurrentHashMap.newKeySet<String>()
    fun busy(file: File) = pending.contains(file.absolutePath.removeSuffix(".gz"))
    fun isProtected(file: File) = file.name.contains("-protected") || File(base(file)+".protected").exists()
    fun bootCount(context: Context)=runCatching { android.provider.Settings.Global.getInt(context.contentResolver,android.provider.Settings.Global.BOOT_COUNT,-1) }.getOrDefault(-1)
    @Synchronized fun protectRecent(context: Context, fromMs: Long, untilMs: Long) {
        val root=context.filesDir.resolve("traces")
        val boot=bootCount(context)
        val offset=android.os.SystemClock.elapsedRealtime()-System.currentTimeMillis()
        root.listFiles().orEmpty().filter {it.name.endsWith(".meta.json")}.forEach { file ->
            val meta=runCatching {JSONObject(file.readText())}.getOrNull() ?: return@forEach
            val start=meta.optLong("start_ms",file.name.removePrefix("trace-").substringBefore('-').substringBefore('.').toLongOrNull() ?: 0)
            val end=meta.optLong("end_ms",start+60_000)
            val overlaps=if(boot>=0 && meta.optInt("boot_count",-1)==boot && meta.has("start_elapsed_ms")) {
                meta.optLong("start_elapsed_ms")<=untilMs+offset && meta.optLong("end_elapsed_ms")>=fromMs+offset
            } else start<=untilMs && end>=fromMs
            if(overlaps) {
                File(file.path.removeSuffix(".meta.json")+".protected").createNewFile()
                protectDerived(context,meta)
            }
        }
        refresh(context)
    }
    @Synchronized fun enqueue(context: Context, file: File) {
        if(!file.isFile) return
        val key = file.absolutePath.removeSuffix(".gz")
        if (!pending.add(key)) return
        worker.execute {
            val metaFile = File(key + ".meta.json")
            val meta = runCatching { JSONObject(metaFile.readText()) }.getOrDefault(JSONObject())
            try {
                val archive = if (file.name.endsWith(".gz")) file else compress(file)
                val original=digest(archive,archive.name.endsWith(".gz"))
                meta.put("original_sha256",original.second.joinToString("") {"%02x".format(it.toInt() and 255)}).put("uncompressed_bytes",original.first)
                meta.put("file", archive.name).put("bytes", archive.length()).put("analysis_state", "trace_processing")
                write(metaFile, meta); refresh(context)
                meta.put("analysis", analyze(context, archive, meta)).put("analysis_state", "complete").remove("analysis_error")
            } catch (_: DeferredAnalysis) {
                meta.put("analysis_state","trace_waiting_memory").remove("analysis_error")
            } catch (error: Exception) {
                meta.put("analysis_state", "trace_error").put("analysis_error", error.javaClass.simpleName)
            } finally {
                runCatching { write(metaFile, meta);if(meta.optBoolean("protected")) protectDerived(context,meta) }
                pending.remove(key)
                refresh(context)
            }
        }
    }
    private fun write(file: File, value: JSONObject) {
        if(File(file.path.removeSuffix(".meta.json")+".protected").exists()) value.put("protected",true)
        val temporary = File(file.path + ".tmp")
        temporary.writeText(value.toString())
        check(temporary.renameTo(file)) { "Cannot save trace metadata" }
    }
    private fun digest(file: File, compressed: Boolean): Pair<Long, ByteArray> {
        val hash = MessageDigest.getInstance("SHA-256")
        var bytes = 0L
        val input = if (compressed) GZIPInputStream(file.inputStream()) else file.inputStream()
        input.use { stream ->
            val buffer = ByteArray(32768)
            while (true) {
                val count = stream.read(buffer); if (count < 0) break
                bytes += count; check(bytes <= 17L * 1024 * 1024) { "Trace exceeds limit" }
                hash.update(buffer, 0, count)
            }
        }
        return bytes to hash.digest()
    }
    internal fun compress(file: File): File {
        check(file.length() in 1..17L * 1024 * 1024) { "Invalid trace size" }
        val destination = File(file.path + ".gz")
        val temporary = File(file.path + ".gzip.tmp")
        val original = digest(file, false)
        try {
            GZIPOutputStream(temporary.outputStream()).use { output -> file.inputStream().use { it.copyTo(output) } }
            val restored = digest(temporary, true)
            check(original.first == restored.first && original.second.contentEquals(restored.second)) { "Trace verification failed" }
            if (destination.exists()) {
                val existing = digest(destination, true)
                check(original.first == existing.first && original.second.contentEquals(existing.second)) { "Archive collision" }
            } else check(temporary.renameTo(destination)) { "Cannot save compressed trace" }
            destination.setLastModified(file.lastModified())
            check(file.delete()) { "Cannot remove verified raw trace" }
            return destination
        } finally { temporary.delete() }
    }
    private fun analyze(context: Context, file: File, meta: JSONObject): JSONObject {
        if(!canAnalyze(context)) throw DeferredAnalysis()
        fun unavailable(reason: String) = JSONObject().put("available",false).put("reason",reason)
            .put("source","android_frametimeline").put("kind","work_duration")
        if(meta.optInt("android_sdk",0) in 1..30) return unavailable("trace_android_version")
        val executable = File(context.applicationInfo.nativeLibraryDir, "libperfetto_processor.so")
        if(!executable.canExecute()) return unavailable("trace_processor_unavailable")
        val targets=meta.optJSONArray("targets") ?: return unavailable("trace_target_unavailable")
        val selections=(0 until minOf(targets.length(),128)).mapNotNull { index ->
            val target=targets.optJSONObject(index) ?: return@mapNotNull null
            val pids=target.optJSONArray("pids") ?: JSONArray()
            val layer=target.optString("layer")
            val pkg=target.optString("package")
            if(layer.isBlank() || pkg.isBlank()) return@mapNotNull null
            TraceFrames.Target(pkg,layer,(0 until pids.length()).map {pids.optInt(it)},target.optLong("start_ns"),target.optLong("end_ns"))
        }
        if(selections.isEmpty()) return unavailable("trace_target_unavailable")
        val schema=runCatching { query(executable,file,"SELECT hex(json_object('frame_columns',(SELECT group_concat(name) FROM pragma_table_info('actual_frame_timeline_slice')),'process_columns',(SELECT group_concat(name) FROM pragma_table_info('process'))))") }.getOrNull()
            ?: return unavailable("trace_schema_unavailable")
        val columns=schema.optString("frame_columns").split(',').toSet()
        val processColumns=schema.optString("process_columns").split(',').toSet()
        if(!TraceFrames.supportsSchema(columns,processColumns)) return unavailable("trace_schema_unavailable")
        val output=query(executable,file,TraceFrames.query(selections,processColumns.containsAll(setOf("start_ts","end_ts"))))
        val rows=output.optJSONArray("frames") ?: JSONArray()
        val bounded=JSONArray()
        val observations=JSONArray()
        var app=0;var sf=0;var unknown=0;var janky=0;var maximum:Double?=null
        val complete=meta.optBoolean("complete") && meta.optBoolean("target_selection_complete",true) && rows.length()<=TraceFrames.LIMIT
        for(index in 0 until minOf(rows.length(),TraceFrames.LIMIT)) {
            val frame=rows.getJSONObject(index)
            val ms=frame.getLong("dur")/1_000_000.0
            maximum=maxOf(maximum ?: 0.0,ms)
            val causes=TraceFrames.classifications(frame.optString("jank_type"))
            if("app" in causes) app++
            if("surfaceflinger" in causes) sf++
            if("unknown" in causes) unknown++
            if(causes.isNotEmpty()) janky++
            bounded.put(frame)
            observations.put(JSONObject().put("timestamp_ms",frame.getLong("ts")/1_000_000.0).put("time_basis","monotonic")
                .put("utc_anchor_ms",meta.optLong("start_ms")-meta.optLong("start_elapsed_ms"))
                .put("source","android_frametimeline").put("process_id",frame.optInt("pid"))
                .put("jank_type",frame.optString("jank_type"))
                .put("stream_id","${frame.optInt("upid")}:${frame.optString("layer")}").put("kind","work_duration")
                .put("duration_ms",ms).put("completeness",if(complete) "complete" else "partial").put("sampling","per_frame"))
        }
        // A separate derived file carries observations; the archived source is never rewritten.
        val derived=context.filesDir.resolve("recordings").apply {mkdirs()}.resolve(file.name.removeSuffix(".gz")+".frames.json")
        derived.writeText(JSONObject().put("observations",observations).put("source_file",file.name).put("complete",complete).toString())
        val imported=try {NativeCore.workbench(context,"import_frames",JSONObject().put("path",derived.name).put("target",selections.first().packageName)
            .put("start_ms",meta.optLong("start_ms")).put("complete",complete).put("hardware",meta.optString("hardware"))
            .put("os",meta.optString("os")).put("power_mode",meta.optString("power_mode")).put("protected",meta.optBoolean("protected")))} finally {derived.delete()}
        return output.put("frames",bounded.length()).put("available",true).put("complete",complete)
            .put("app_jank",app).put("surfaceflinger_jank",sf).put("unknown_jank",unknown).put("late",janky)
            .put("max_frame_ms",maximum ?: JSONObject.NULL).put("source","android_frametimeline").put("kind","work_duration")
            .put("selection",targets).put("derived_file",imported.optString("file")).put("granularity","per_frame")
            .put("loss_status","unknown").put("timebase","boot_monotonic")
    }
    private fun protectDerived(context:Context,meta:JSONObject) {
        val name=meta.optJSONObject("analysis")?.optString("derived_file").orEmpty()
        if(!name.matches(Regex("stutter-trace-[A-Za-z0-9._-]+\\.jsonl\\.lz4"))) return
        val root=context.filesDir.resolve("recordings")
        val source=root.resolve(name)
        if(source.isFile) {
            val destination=root.resolve("protected").apply {mkdirs()}.resolve(name)
            if(!destination.exists()) source.renameTo(destination)
        }
    }
    private fun query(executable: File, file: File, sql: String): JSONObject {
        val process = ProcessBuilder(executable.absolutePath, "query", "--quiet", "--format", "csv", file.absolutePath, sql).start()
        val readers = Executors.newFixedThreadPool(2)
        fun read(input: java.io.InputStream): String = input.use {
            val output = java.io.ByteArrayOutputStream(); val buffer = ByteArray(4096)
            while (true) {
                val count = it.read(buffer); if (count < 0) break
                check(output.size() + count <= 16*1024*1024) { "Analysis output exceeds limit" }
                output.write(buffer, 0, count)
            }
            output.toString("UTF-8")
        }
        val stdout = readers.submit<String> { read(process.inputStream) }
        val stderr = readers.submit<String> { read(process.errorStream) }
        return try {
            check(process.waitFor(25, TimeUnit.SECONDS)) { "Analysis timed out" }
            check(process.exitValue() == 0) { "Trace analysis failed" }
            val hex = stdout.get(2, TimeUnit.SECONDS).trim().lineSequence().last().removeSurrounding("\"")
            check(hex.length in 2..16*1024*1024 && hex.length % 2 == 0 && hex.all { it in '0'..'9' || it in 'a'..'f' || it in 'A'..'F' })
            val data = ByteArray(hex.length / 2) { hex.substring(it*2, it*2+2).toInt(16).toByte() }
            stderr.get(2, TimeUnit.SECONDS)
            JSONObject(data.toString(Charsets.UTF_8))
        } finally {
            if (process.isAlive) process.destroyForcibly()
            process.inputStream.close(); process.errorStream.close(); process.outputStream.close()
            stdout.cancel(true); stderr.cancel(true); readers.shutdownNow()
        }
    }
    fun refresh(context: Context) {
        val root = context.filesDir.resolve("traces")
        val rows = root.listFiles().orEmpty().filter { it.name.endsWith(".meta.json") }
            .sortedByDescending { it.name }.take(256).mapNotNull { file ->
                runCatching {
                    JSONObject(file.readText()).put("id", file.name)
                        .also { if(File(file.path.removeSuffix(".meta.json")+".protected").exists()) it.put("protected",true) }
                        .also { row ->row.optJSONObject("analysis")?.let {analysis ->if(!analysis.has("selection")) analysis.put("available",false).put("reason","trace_target_unavailable")} }
                        .put("timestamp", file.name.removePrefix("trace-").substringBefore('-').substringBefore('.').toLongOrNull() ?: 0)
                }.getOrNull()
            }
        val usage=usage(context)
        MonitorRuntime.update { it.copy(traces = JSONArray(rows),traceOrdinaryBytes=usage.ordinary,traceProtectedBytes=usage.protected) }
    }
    fun recover(context: Context) {
        recoverInterrupted(context)
        maintain(context)
        refresh(context)
        context.filesDir.resolve("traces").listFiles().orEmpty()
            .filter { it.name.endsWith(".perfetto-trace") || it.name.endsWith(".perfetto-trace.gz") }
            .sortedByDescending { it.name }.take(32).forEach { file ->
                val meta = runCatching { JSONObject(File(file.path.removeSuffix(".gz") + ".meta.json").readText()) }.getOrNull()
                if (meta?.optJSONObject("analysis") == null) enqueue(context.applicationContext, file)
            }
    }
    fun maintain(context: Context) {
        val prefs=PreferenceStore(context).read()
        val total=prefs.budgetMb.toLong()*1_000_000
        // Keep room for the measured chart history even when detailed traces fill up.
        val traceLimit=total-minOf(total/4,32_000_000L)
        rotate(context.filesDir.resolve("traces"),traceLimit,System.currentTimeMillis()-prefs.retentionHours*3_600_000L)
    }
    @Synchronized internal fun rotate(root: File, limit: Long, cutoff: Long) {
        var kept=0L
        root.listFiles().orEmpty().filter { it.name.startsWith("trace-") && (it.name.endsWith(".perfetto-trace") || it.name.endsWith(".perfetto-trace.gz")) }
            .sortedByDescending {it.lastModified()}.forEach { file ->
                if(isProtected(file) || busy(file)) return@forEach
                val bytes=file.length()
                if(file.lastModified()<cutoff || bytes>limit-kept) {
                    if(file.delete()) File(file.path.removeSuffix(".gz")+".meta.json").delete()
                } else kept+=bytes
            }
    }
    fun retryDeferred(context: Context) {
        if(!canAnalyze(context)) return
        context.filesDir.resolve("traces").listFiles().orEmpty()
            .filter {it.name.endsWith(".meta.json")}.sortedByDescending {it.name}.take(32)
            .firstOrNull {runCatching {JSONObject(it.readText()).optString("analysis_state")=="trace_waiting_memory" && !busy(File(it.path.removeSuffix(".meta.json")))}.getOrDefault(false)}
            ?.let { meta ->
                val file=File(meta.path.removeSuffix(".meta.json")+".gz")
                if(file.isFile) enqueue(context.applicationContext,file)
            }
    }
    fun recoverInterrupted(context: Context) {
        val root=context.filesDir.resolve("traces")
        root.listFiles().orEmpty().filter {it.name.matches(Regex("trace-[0-9]+\\.partial")) && it.absolutePath !in active && System.currentTimeMillis()-it.lastModified()>=10_000}.forEach { partial ->
            if(partial.length()==0L) { partial.delete();return@forEach }
            if(partial.length()>17L*1024*1024) return@forEach
            val destination=File(base(partial))
            if(!destination.exists() && partial.renameTo(destination)) {
                val meta=JSONObject().put("complete",false).put("protected",isProtected(destination))
                    .put("window_complete",false).put("bytes",destination.length()).put("source","interrupted")
                    .put("start_ms",partial.name.removePrefix("trace-").substringBefore('.').toLongOrNull() ?: 0)
                    .put("end_ms",destination.lastModified())
                write(File(destination.path+".meta.json"),meta)
                enqueue(context.applicationContext,destination)
            }
        }
    }
}
