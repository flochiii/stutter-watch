package io.github.flochiii.stutterwatch

import android.content.Context
import android.os.ParcelFileDescriptor
import android.os.SystemClock
import org.json.JSONObject
import java.io.File

/** Owns only this app's bounded trace segments. Raw files are never uploaded. */
class TraceController(private val context: Context) {
    private val root=context.filesDir.resolve("traces").apply { mkdirs() }
    private var file: File?=null
    private var lastBackend: IStats?=null
    private var protectUntil=0L
    private var protected=false
    private var retryAt=0L
    private var maintainedAt=0L
    private var startMs=0L
    private var startElapsed=0L
    @Synchronized fun protect() {
        protectUntil=maxOf(protectUntil,SystemClock.elapsedRealtime()+10_000)
        protected=file!=null
        file?.let { TraceArchive.protectActive(it) }
        TraceArchive.protectRecent(context,System.currentTimeMillis()-30_000,System.currentTimeMillis()+10_000)
    }
    @Synchronized fun tick(backend: IStats?, full: Boolean) {
        if(SystemClock.elapsedRealtime()-maintainedAt>=5000) {
            maintainedAt=SystemClock.elapsedRealtime()
            TraceArchive.recoverInterrupted(context)
            TraceArchive.retryDeferred(context)
            maintain()
            NativeCore.configure(context)
            TraceArchive.refresh(context)
        }
        if(backend==null) { stop(lastBackend); return }
        if(file!=null) {
            val status=runCatching { JSONObject(backend.traceStatus()) }.getOrNull()
            if(status?.optBoolean("running")==false || (protected && SystemClock.elapsedRealtime()>=protectUntil)) stop(backend)
        }
        if(file==null && SystemClock.elapsedRealtime()>=retryAt) {
            maintain()
            if(root.usableSpace<96L*1024*1024) { retryAt=SystemClock.elapsedRealtime()+60_000; return }
            val current=root.resolve("trace-${System.currentTimeMillis()}.partial")
            startMs=System.currentTimeMillis()
            startElapsed=SystemClock.elapsedRealtime()
            protected=SystemClock.elapsedRealtime()<protectUntil
            TraceArchive.started(current)
            runCatching {
                if(protected) TraceArchive.protectActive(current)
                ParcelFileDescriptor.open(current,ParcelFileDescriptor.MODE_CREATE or ParcelFileDescriptor.MODE_TRUNCATE or ParcelFileDescriptor.MODE_WRITE_ONLY).use { fd ->
                    backend.startTrace(fd,full)
                }
            }.onSuccess {
                file=current; lastBackend=backend
                MonitorRuntime.update { state -> state.copy(detail="",helper=state.helper) }
            }.onFailure {
                TraceArchive.stopped(current)
                current.delete(); retryAt=SystemClock.elapsedRealtime()+30_000
                MonitorRuntime.update { state -> state.copy(detail=it.message.orEmpty()) }
            }
        }
    }
    @Synchronized fun stop(backend: IStats?) {
        val current=file ?: return
        val status=runCatching { JSONObject((backend ?: lastBackend)?.stopTrace() ?: "{}") }.getOrDefault(JSONObject())
        val destination=root.resolve(current.name.removeSuffix(".partial")+if(protected) "-protected.perfetto-trace" else ".perfetto-trace")
        if(current.length()>0 && current.length()<=17L*1024*1024) {
            if(current.renameTo(destination)) {
                destination.resolveSibling(destination.name+".meta.json").writeText(
                JSONObject().put("complete",status.optInt("exit",-1)==0).put("bytes",destination.length()).put("protected",protected)
                    .put("start_ms",startMs).put("end_ms",System.currentTimeMillis())
                    .put("boot_count",TraceArchive.bootCount(context)).put("start_elapsed_ms",startElapsed).put("end_elapsed_ms",SystemClock.elapsedRealtime())
                    .put("window_complete",!protected || SystemClock.elapsedRealtime()>=protectUntil)
                    .put("source",status.optString("id")).put("detail",status.optString("detail")).toString())
                TraceArchive.enqueue(context.applicationContext, destination)
            }
        } else current.delete()
        file=null; lastBackend=null; protected=false
        TraceArchive.stopped(current)
        if(SystemClock.elapsedRealtime()>=protectUntil) protectUntil=0
        maintain()
    }
    private fun maintain() {
        val prefs=PreferenceStore(context).read()
        val files=root.listFiles()?.filter { (it.name.endsWith(".perfetto-trace") || it.name.endsWith(".perfetto-trace.gz")) && !TraceArchive.isProtected(it) && !TraceArchive.busy(it) }?.sortedByDescending { it.lastModified() }.orEmpty()
        var bytes=0L; val cutoff=System.currentTimeMillis()-prefs.retentionHours*3_600_000L
        for(file in files) {
            bytes+=file.length()
            if(file.lastModified()<cutoff || bytes>prefs.budgetMb.toLong()*1_000_000) { file.delete(); file.resolveSibling(file.name.removeSuffix(".gz")+".meta.json").delete() }
        }
    }
    private fun File.resolveSibling(name: String)=parentFile!!.resolve(name)
}
