package io.github.flochiii.stutterwatch

import android.app.ActivityManager
import android.app.Application
import android.app.ApplicationExitInfo
import android.content.Context
import android.content.Intent
import android.os.Build
import androidx.core.content.ContextCompat
import kotlinx.coroutines.*
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import org.json.JSONObject
import java.io.IOException

enum class Access { Standard, Shizuku, Root }
enum class Energy { Eco, Full }

data class Preferences(
    val access: Access = Access.Standard,
    val energy: Energy = Energy.Eco,
    val language: String = "en",
    val autostart: Boolean = true,
    val desired: Boolean = false,
    val paused: Boolean = false,
    val overlay: Boolean = false,
    val overlayLocked: Boolean = false,
    val overlayX: Int = 24,
    val overlayY: Int = 140,
    val overlayCompact: Boolean = false,
    val overlayGraph: Boolean = true,
    val overlayOpacity: Int = 85,
    val overlayScalePct: Int = 100,
    val uiScalePct: Int = 100,
    val overlayAccent: String = "rtss_orange",
    val overlayTextOutline: Boolean = true,
    val overlayGraphWidthDp: Int = 180,
    val overlayGraphsJson: String = """[{"id":"g1","style":"line","metrics":["frametime_ms"]},{"id":"g2","style":"line","metrics":["fps"]}]""",
    val overlayCpu: Boolean = true,
    val overlayRam: Boolean = true,
    val overlayFps: Boolean = true,
    val overlayFrameMs: Boolean = true,
    val overlayCpuFreq: Boolean = false,
    val overlayCpuTemp: Boolean = false,
    val overlayCpuHeadroom: Boolean = false,
    val overlayGpuFreq: Boolean = false,
    val overlayGpuTemp: Boolean = false,
    val overlayGpuHeadroom: Boolean = false,
    val overlayBatteryPct: Boolean = false,
    val overlayBatteryTemp: Boolean = false,
    val overlayBatteryPower: Boolean = false,
    val memory: Boolean = true,
    val battery: Boolean = true,
    val thermal: Boolean = true,
    val cpu: Boolean = true,
    val gpu: Boolean = false,
    val frames: Boolean = true,
    val detailed: Boolean = false,
    val target: String = "",
    val budgetMb: Int = 500,
    val retentionHours: Int = 24,
    val autoCheckUpdates: Boolean = true,
    val lastUpdateCheckMs: Long = 0L,
    val dismissedVersion: String = "",
)

class PreferenceStore(private val context: Context) {
    private val prefs = context.getSharedPreferences("monitor", Context.MODE_PRIVATE)
    fun rootWasAuthorized() = prefs.getBoolean("rootAuthorized", false)
    fun rememberRootAuthorization(allowed: Boolean) { prefs.edit().putBoolean("rootAuthorized", allowed).apply() }
    fun read() = Preferences(
        access = runCatching { Access.valueOf(prefs.getString("access", "Standard")!!) }.getOrDefault(Access.Standard),
        energy = runCatching { Energy.valueOf(prefs.getString("energy", "Eco")!!) }.getOrDefault(Energy.Eco),
        language = prefs.getString("language", "en") ?: "en",
        autostart = prefs.getBoolean("autostart", true), desired = prefs.getBoolean("desired", false), paused = prefs.getBoolean("paused", false),
        overlay = prefs.getBoolean("overlay", false),
        overlayLocked = prefs.getBoolean("overlayLocked", false),
        overlayX = prefs.getInt("overlayX", 24),
        overlayY = prefs.getInt("overlayY", 140),
        overlayCompact = prefs.getBoolean("overlayCompact", false),
        overlayGraph = prefs.getBoolean("overlayGraph", true),
        overlayOpacity = prefs.getInt("overlayOpacity", 85).coerceIn(0, 100),
        overlayScalePct = prefs.getInt("overlayScalePct", 100).coerceIn(75, 160),
        uiScalePct = prefs.getInt("uiScalePct", 100).coerceIn(75, 150),
        overlayAccent = prefs.getString("overlayAccent", "rtss_orange") ?: "rtss_orange",
        overlayTextOutline = prefs.getBoolean("overlayTextOutline", true),
        overlayGraphWidthDp = prefs.getInt("overlayGraphWidthDp", 180).coerceIn(120, 360),
        overlayGraphsJson = prefs.getString("overlayGraphsJson", null)
            ?: """[{"id":"g1","style":"line","metrics":["frametime_ms"]},{"id":"g2","style":"line","metrics":["fps"]}]""",
        overlayCpu = prefs.getBoolean("overlayCpu", true),
        overlayRam = prefs.getBoolean("overlayRam", true),
        overlayFps = prefs.getBoolean("overlayFps", true),
        overlayFrameMs = prefs.getBoolean("overlayFrameMs", true),
        overlayCpuFreq = prefs.getBoolean("overlayCpuFreq", false),
        overlayCpuTemp = prefs.getBoolean("overlayCpuTemp", false),
        overlayCpuHeadroom = prefs.getBoolean("overlayCpuHeadroom", false),
        overlayGpuFreq = prefs.getBoolean("overlayGpuFreq", false),
        overlayGpuTemp = prefs.getBoolean("overlayGpuTemp", false),
        overlayGpuHeadroom = prefs.getBoolean("overlayGpuHeadroom", false),
        overlayBatteryPct = prefs.getBoolean("overlayBatteryPct", false),
        overlayBatteryTemp = prefs.getBoolean("overlayBatteryTemp", false),
        overlayBatteryPower = prefs.getBoolean("overlayBatteryPower", false),
        memory = prefs.getBoolean("memory", true), battery = prefs.getBoolean("battery", true), thermal = prefs.getBoolean("thermal", true),
        cpu = prefs.getBoolean("cpu", true), gpu = prefs.getBoolean("gpu", false), frames = prefs.getBoolean("frames", true), detailed = prefs.getBoolean("detailed", false),
        target = prefs.getString("target", "") ?: "", budgetMb = prefs.getInt("budgetMb", 500), retentionHours = prefs.getInt("retentionHours", 24),
        autoCheckUpdates = prefs.getBoolean("autoCheckUpdates", true),
        lastUpdateCheckMs = prefs.getLong("lastUpdateCheckMs", 0L),
        dismissedVersion = prefs.getString("dismissedVersion", "") ?: "",
    )
    fun save(value: Preferences) {
        prefs.edit().apply {
            putString("access", value.access.name); putString("energy", value.energy.name); putString("language", value.language)
            putBoolean("autostart", value.autostart); putBoolean("desired", value.desired); putBoolean("paused", value.paused)
            putBoolean("overlay", value.overlay)
            putBoolean("overlayLocked", value.overlayLocked)
            putInt("overlayX", value.overlayX)
            putInt("overlayY", value.overlayY)
            putBoolean("overlayCompact", value.overlayCompact)
            putBoolean("overlayGraph", value.overlayGraph)
            putInt("overlayOpacity", value.overlayOpacity)
            putInt("overlayScalePct", value.overlayScalePct)
            putInt("uiScalePct", value.uiScalePct)
            putString("overlayAccent", value.overlayAccent)
            putBoolean("overlayTextOutline", value.overlayTextOutline)
            putInt("overlayGraphWidthDp", value.overlayGraphWidthDp)
            putString("overlayGraphsJson", value.overlayGraphsJson)
            putBoolean("overlayCpu", value.overlayCpu)
            putBoolean("overlayRam", value.overlayRam)
            putBoolean("overlayFps", value.overlayFps)
            putBoolean("overlayFrameMs", value.overlayFrameMs)
            putBoolean("overlayCpuFreq", value.overlayCpuFreq)
            putBoolean("overlayCpuTemp", value.overlayCpuTemp)
            putBoolean("overlayCpuHeadroom", value.overlayCpuHeadroom)
            putBoolean("overlayGpuFreq", value.overlayGpuFreq)
            putBoolean("overlayGpuTemp", value.overlayGpuTemp)
            putBoolean("overlayGpuHeadroom", value.overlayGpuHeadroom)
            putBoolean("overlayBatteryPct", value.overlayBatteryPct)
            putBoolean("overlayBatteryTemp", value.overlayBatteryTemp)
            putBoolean("overlayBatteryPower", value.overlayBatteryPower)
            putBoolean("memory", value.memory); putBoolean("battery", value.battery); putBoolean("thermal", value.thermal)
            putBoolean("cpu", value.cpu); putBoolean("gpu", value.gpu); putBoolean("frames", value.frames); putBoolean("detailed", value.detailed)
            putString("target", value.target); putInt("budgetMb", value.budgetMb); putInt("retentionHours", value.retentionHours)
            putBoolean("autoCheckUpdates", value.autoCheckUpdates); putLong("lastUpdateCheckMs", value.lastUpdateCheckMs); putString("dismissedVersion", value.dismissedVersion)
        }.apply()
        MonitorRuntime.preferences.value = value
    }
    fun respectUserStop() {
        if (Build.VERSION.SDK_INT < 30) return
        val exit = context.getSystemService(ActivityManager::class.java)
            .getHistoricalProcessExitReasons(context.packageName, 0, 4).firstOrNull() ?: return
        if (exit.timestamp > prefs.getLong("lastExit", 0)) {
            if (exit.reason == ApplicationExitInfo.REASON_USER_REQUESTED && LifecycleRules.explicitUserStop(exit.description)) save(read().copy(desired = false, paused = false))
            prefs.edit().putLong("lastExit", exit.timestamp).apply()
        }
    }
}

object NativeCore {
    init { System.loadLibrary("stutter_android") }
    @Volatile private var logKeyLoaded = false
    @JvmStatic external fun exchange(command: String, payload: String): String
    @Synchronized
    private fun ensureLogKey(context: Context) {
        if (logKeyLoaded) return
        val appContext = context.applicationContext ?: context
        val keyHex = LogKeyStore.loadOrCreateHex(appContext)
        if (keyHex != null) {
            runCatching {
                request(
                    "set_log_key",
                    JSONObject()
                        .put("directory", appContext.filesDir.resolve("recordings").absolutePath)
                        .put("key_hex", keyHex)
                        .toString(),
                )
            }.onFailure { error ->
                DiagnosticLog.warn("NativeCore", "Could not register Android Keystore key", error)
            }
        }
        logKeyLoaded = true
    }
    fun request(command: String, payload: String = ""): JSONObject {
        val result = JSONObject(exchange(command, payload))
        if (result.has("error")) throw IOException(result.getString("error"))
        return result
    }
    fun verifyReleaseManifest(manifest: ByteArray, signature: ByteArray) {
        require(manifest.size <= 64 * 1024 && signature.size <= UpdateHttp.SIGNATURE_LIMIT)
        fun hex(bytes: ByteArray) = bytes.joinToString("") { "%02x".format(it.toInt() and 0xff) }
        request("verify_release_manifest", JSONObject()
            .put("manifest_hex", hex(manifest)).put("signature_hex", hex(signature)).toString())
    }
    fun open(context: Context) {
        ensureLogKey(context)
        configure(context,"open")
    }
    fun workbench(context: Context, command: String, payload: JSONObject=JSONObject()): JSONObject {
        ensureLogKey(context)
        return request("workbench",JSONObject().put("directory",context.filesDir.resolve("recordings").absolutePath)
            .put("command",command).put("payload",payload).toString())
    }
    fun configure(context: Context, command: String="configure") {
        val preferences = PreferenceStore(context).read()
        request(command, JSONObject().put("directory", context.filesDir.resolve("recordings").absolutePath)
            .put("budget_mb", preferences.budgetMb).put("retention_hours", preferences.retentionHours)
            .put("external_ordinary_bytes",TraceArchive.usage(context).ordinary).toString())
    }
}

data class ViewState(
    val running: Boolean = false,
    val status: String = "stopped",
    val snapshot: JSONObject = JSONObject(),
    val incidents: org.json.JSONArray = org.json.JSONArray(),
    val incident: JSONObject? = null,
    val detail: String = "",
    val helper: String = "standard",
    val traces: org.json.JSONArray = org.json.JSONArray(),
    val traceOrdinaryBytes: Long = 0,
    val traceProtectedBytes: Long = 0,
    val traceOffset: Int = 0,
    val traceTotal: Int = 0,
)

object MonitorRuntime {
    val preferences = MutableStateFlow(Preferences())
    private val mutable = MutableStateFlow(ViewState())
    val view = mutable.asStateFlow()
    val io = CoroutineScope(SupervisorJob() + Dispatchers.IO)
    fun update(transform: (ViewState) -> ViewState) { mutable.update(transform) }
    private var incidentsAt = 0L
    private val chartHistory = ChartHistory<JSONObject>()
    @Synchronized
    fun refresh(force: Boolean = false) {
        val visible = force || mutable.subscriptionCount.value > 0
        // The overlay already retains its own 180-point graph. Only the main
        // panel needs chart history; background and overlay polls need latest.
        val snapshot = if (visible) {
            val delta = NativeCore.request("delta", JSONObject().put("generation", chartHistory.generation)
                .put("cursor", chartHistory.cursor).toString())
            val points = delta.getJSONArray("points")
            val retained = chartHistory.append(delta.getString("generation"), delta.getLong("cursor"),
                delta.getLong("oldest_cursor"), delta.getBoolean("reset"),
                (0 until points.length()).map { points.getJSONObject(it) })
            delta.put("points", org.json.JSONArray(retained))
        } else NativeCore.request("latest")
        val now = android.os.SystemClock.elapsedRealtime()
        val incidents = if(visible && (force || now-incidentsAt >= 5000)) {
            incidentsAt = now
            org.json.JSONArray(NativeCore.exchange("incidents", ""))
        } else mutable.value.incidents
        update { it.copy(snapshot = snapshot, incidents = incidents) }
    }
    fun load(context: Context) = io.launch {
        runCatching { TraceArchive.recover(context.applicationContext); NativeCore.open(context); refresh(true) }.onFailure { e ->
            DiagnosticLog.error("MonitorRuntime", "NativeCore.open failed", e)
            update { it.copy(detail = e.message ?: "", status = "recorder_error") }
        }
    }
    fun selectIncident(id: String) = io.launch {
        val payload = JSONObject()
            .put("id", id)
            .put("language", preferences.value.language)
            .toString()
        runCatching { NativeCore.request("incident", payload) }
            .onSuccess { data -> update { it.copy(incident = data) } }
            .onFailure { e -> update { it.copy(detail = e.message ?: "") } }
    }
    fun action(context: Context, action: String, manual: Boolean = false) {
        val intent = Intent(context, RecordingService::class.java).setAction(action).putExtra("manual_access", manual)
        runCatching {
            if (action == RecordingService.START) ContextCompat.startForegroundService(context, intent)
            else if (view.value.running || action == RecordingService.STOP) context.startService(intent)
        }.onFailure { error ->
            DiagnosticLog.error("MonitorRuntime", "Recorder action failed", error)
            update { it.copy(detail = error.message.orEmpty()) }
        }
    }
}

class MonitorApplication : Application() {
    override fun onCreate() {
        super.onCreate()
        DiagnosticLog.installCrashHandler(this)
        DiagnosticLog.info("App", "MonitorApplication started v${BuildConfig.VERSION_NAME}")
        MonitorRuntime.io.launch {
            val retentionPrefs = getSharedPreferences("monitor", Context.MODE_PRIVATE)
            val intervalMs = 24L * 60 * 60 * 1000
            while (isActive) {
                val now = System.currentTimeMillis()
                val lastSuccess = retentionPrefs.getLong("lastExportCleanupMs", 0L)
                val due = lastSuccess == 0L || now < lastSuccess || now - lastSuccess >= intervalMs
                if (!due) {
                    delay((intervalMs - (now - lastSuccess)).coerceAtLeast(1L))
                    continue
                }
                val result = runCatching { NativeCore.workbench(this@MonitorApplication, "cleanup_exports") }
                result.onSuccess { report ->
                    retentionPrefs.edit().putLong("lastExportCleanupMs", now).apply()
                    val removed = report.optInt("removed_copies")
                    val deferred = report.optInt("deferred_copies")
                    if (removed > 0 || deferred > 0) {
                        DiagnosticLog.info(
                            "ExportRetention",
                            "Removed $removed expired internal exports; deferred $deferred in-use copies",
                        )
                    }
                }.onFailure { error ->
                    DiagnosticLog.warn("ExportRetention", "Could not maintain internal exports", error)
                }
                // Persist only successful checks; failures retry after one hour.
                delay(if (result.isSuccess) intervalMs else 60L * 60 * 1000)
            }
        }
        val store = PreferenceStore(this)
        store.respectUserStop()
        MonitorRuntime.preferences.value = store.read()
    }
}
