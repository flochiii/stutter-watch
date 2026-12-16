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
    private var targets=org.json.JSONArray()
    private var lastTarget=""
    private var targetTruncated=false
    @Synchronized fun protect() {
        protectUntil=maxOf(protectUntil,SystemClock.elapsedRealtime()+10_000)
        protected=file!=null
        file?.let { TraceArchive.protectActive(it) }
        TraceArchive.protectRecent(context,System.currentTimeMillis()-30_000,System.currentTimeMillis()+10_000)
    }
    @Synchronized fun tick(backend: IStats?, full: Boolean, observation: JSONObject? = null) {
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
            targets=org.json.JSONArray();lastTarget="";targetTruncated=false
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
                if(!TraceArchive.isProtected(current)) current.delete()
                retryAt=SystemClock.elapsedRealtime()+30_000
                MonitorRuntime.update { state -> state.copy(detail=it.message.orEmpty()) }
            }
        }
        if(file!=null && observation!=null) {
            val pkg=observation.optString("target_package")
            val layer=observation.optString("layer")
            val pids=observation.optJSONArray("target_pids") ?: org.json.JSONArray()
            val identity="$pkg\n$layer\n$pids"
            val now=SystemClock.elapsedRealtimeNanos()
            if(identity!=lastTarget) {
                if(targets.length()>0) targets.getJSONObject(targets.length()-1).put("end_ns",now)
                if(targets.length()<128) targets.put(JSONObject().put("package",pkg).put("layer",layer).put("pids",pids).put("start_ns",now).put("end_ns",now))
                else targetTruncated=true
                lastTarget=identity
            } else if(targets.length()>0) targets.getJSONObject(targets.length()-1).put("end_ns",now)
        }
    }
    @Synchronized fun stop(backend: IStats?) {
        val current=file ?: return
        val status=runCatching { JSONObject((backend ?: lastBackend)?.stopTrace() ?: "{}") }.getOrDefault(JSONObject())
        if(targets.length()>0 && !targetTruncated) targets.getJSONObject(targets.length()-1).put("end_ns",SystemClock.elapsedRealtimeNanos())
        val destination=root.resolve(current.name.removeSuffix(".partial")+if(protected) "-protected.perfetto-trace" else ".perfetto-trace")
        if(current.length()>0 || protected || TraceArchive.isProtected(current)) {
            if(current.renameTo(destination)) {
                destination.resolveSibling(destination.name+".meta.json").writeText(
                JSONObject().put("complete",status.optInt("exit",-1)==0 && destination.length() in 1..17L*1024*1024).put("bytes",destination.length()).put("protected",protected)
                    .put("start_ms",startMs).put("end_ms",System.currentTimeMillis())
                    .put("boot_count",TraceArchive.bootCount(context)).put("start_elapsed_ms",startElapsed).put("end_elapsed_ms",SystemClock.elapsedRealtime())
                    .put("window_complete",!protected || SystemClock.elapsedRealtime()>=protectUntil)
                    .put("schema_version",2).put("android_sdk",android.os.Build.VERSION.SDK_INT).put("targets",targets)
                    .put("target_selection_complete",!targetTruncated).put("timebase","boot_monotonic")
                    .put("granularity","per_frame").put("provenance","android.surfaceflinger.frametimeline")
                    .put("loss_status","unknown")
                    .put("analysis_state",if(destination.length() in 1..17L*1024*1024) "trace_processing" else "trace_error")
                    .put("hardware","${android.os.Build.MANUFACTURER} ${android.os.Build.MODEL}")
                    .put("os","Android ${android.os.Build.VERSION.RELEASE}")
                    .put("power_mode",PreferenceStore(context).read().energy.name)
                    .put("source",status.optString("id")).put("detail",status.optString("detail")).toString())
                if(destination.length() in 1..17L*1024*1024) TraceArchive.enqueue(context.applicationContext, destination)
            }
        } else current.delete()
        file=null; lastBackend=null; protected=false
        TraceArchive.stopped(current)
        if(SystemClock.elapsedRealtime()>=protectUntil) protectUntil=0
        maintain()
    }
    private fun maintain() {
        TraceArchive.maintain(context)
    }
    private fun File.resolveSibling(name: String)=parentFile!!.resolve(name)
}
