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
            if(overlaps) File(file.path.removeSuffix(".meta.json")+".protected").createNewFile()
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
                meta.put("file", archive.name).put("bytes", archive.length()).put("analysis_state", "trace_processing")
                write(metaFile, meta); refresh(context)
                meta.put("analysis", analyze(context, archive)).put("analysis_state", "complete").remove("analysis_error")
            } catch (_: DeferredAnalysis) {
                meta.put("analysis_state","trace_waiting_memory").remove("analysis_error")
            } catch (error: Exception) {
                meta.put("analysis_state", "trace_error").put("analysis_error", error.javaClass.simpleName)
            } finally {
                runCatching { write(metaFile, meta) }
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
    private fun analyze(context: Context, file: File): JSONObject {
        if(!canAnalyze(context)) throw DeferredAnalysis()
        val executable = File(context.applicationInfo.nativeLibraryDir, "libperfetto_processor.so")
        check(executable.canExecute()) { "Trace processor unavailable" }
        val sql = """
            SELECT hex(json_object(
              'frames',count(*),
              'late',coalesce(sum(CASE WHEN on_time_finish=0 THEN 1 ELSE 0 END),0),
              'long_frames',coalesce(sum(CASE WHEN dur>=100000000 THEN 1 ELSE 0 END),0),
              'max_frame_ms',max(dur)/1000000.0,
              'start_ns',(SELECT start_ts FROM trace_bounds),
              'end_ns',(SELECT end_ts FROM trace_bounds)
            )) AS result FROM actual_frame_timeline_slice WHERE upid IS NOT NULL AND dur>0
        """.trimIndent()
        val process = ProcessBuilder(executable.absolutePath, "query", "--quiet", "--format", "csv", file.absolutePath, sql).start()
        val readers = Executors.newFixedThreadPool(2)
        fun read(input: java.io.InputStream): String = input.use {
            val output = java.io.ByteArrayOutputStream(); val buffer = ByteArray(4096)
            while (true) {
                val count = it.read(buffer); if (count < 0) break
                check(output.size() + count <= 65536) { "Analysis output exceeds limit" }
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
            check(hex.length in 2..65536 && hex.length % 2 == 0 && hex.all { it in '0'..'9' || it in 'a'..'f' || it in 'A'..'F' })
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
