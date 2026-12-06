package io.github.flochiii.stutterwatch

import android.Manifest
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.graphics.Typeface
import android.net.Uri
import android.os.Build
import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.compose.setContent
import androidx.activity.result.contract.ActivityResultContracts
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import androidx.compose.foundation.*
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyRow
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.text.BasicText
import androidx.compose.foundation.text.TextAutoSize
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.Alignment
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.nativeCanvas
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.draw.clip
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.rememberTextMeasurer
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.core.content.ContextCompat
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import org.json.JSONArray
import org.json.JSONObject
import rikka.shizuku.Shizuku
import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale

private val Background=Color(0xff191c21)
private val Panel=Color(0xff242931)
private val Line=Color(0xff3d4652)
private val Blue=Color(0xff80b4ff)
private val Orange=Color(0xffefb65c)
private val Ink=Color(0xffe1e5eb)
private val Red=Color(0xffff6870)

class MainActivity : ComponentActivity() {
    private val notifications=registerForActivityResult(ActivityResultContracts.RequestPermission()) { startRecording() }
    private val permission=Shizuku.OnRequestPermissionResultListener { _, grant ->
        if(grant==PackageManager.PERMISSION_GRANTED) MonitorRuntime.action(this,RecordingService.CONFIGURE,true)
    }
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        Shizuku.addRequestPermissionResultListener(permission)
        MonitorRuntime.load(this)
        setContent {
            val prefs by MonitorRuntime.preferences.collectAsStateWithLifecycle()
            val state by MonitorRuntime.view.collectAsStateWithLifecycle()
            val font=remember { FontFamily(Typeface.createFromAsset(assets,"fonts/NotoSans-Regular.ttf")) }
            val typography=Typography().let { it.copy(bodyLarge=it.bodyLarge.copy(fontFamily=font),bodyMedium=it.bodyMedium.copy(fontFamily=font),labelLarge=it.labelLarge.copy(fontFamily=font),titleMedium=it.titleMedium.copy(fontFamily=font)) }
            MaterialTheme(colorScheme=darkColorScheme(primary=Blue,secondary=Orange,background=Background,surface=Background,surfaceVariant=Panel,onSurface=Ink,onBackground=Ink,primaryContainer=Panel,onPrimaryContainer=Ink,secondaryContainer=Panel,onSecondaryContainer=Ink,surfaceContainer=Panel,surfaceContainerHigh=Panel,surfaceContainerHighest=Panel,surfaceContainerLow=Background,surfaceContainerLowest=Background,outline=Line),typography=typography) {
                MonitorApp(prefs,state,::startWithPermission,::chooseShizuku)
            }
        }
    }
    private fun startRecording()=MonitorRuntime.action(this,RecordingService.START,true)
    override fun onStart() {
        super.onStart()
        // Some manufacturers defer the update/boot receiver until the app is opened.
        if(PreferenceStore(this).read().desired && !MonitorRuntime.view.value.running) {
            MonitorRuntime.action(this,RecordingService.START)
        }
    }
    private fun startWithPermission() {
        if(Build.VERSION.SDK_INT>=33 && ContextCompat.checkSelfPermission(this,Manifest.permission.POST_NOTIFICATIONS)!=PackageManager.PERMISSION_GRANTED) notifications.launch(Manifest.permission.POST_NOTIFICATIONS)
        else startRecording()
    }
    private fun chooseShizuku() {
        if(runCatching { Shizuku.pingBinder() }.getOrDefault(false)) {
            if(Shizuku.checkSelfPermission()!=PackageManager.PERMISSION_GRANTED) Shizuku.requestPermission(1)
            else MonitorRuntime.action(this,RecordingService.CONFIGURE,true)
        } else startActivity(Intent(Intent.ACTION_VIEW,Uri.parse("https://shizuku.rikka.app/guide/setup/")))
    }
    override fun onDestroy() { Shizuku.removeRequestPermissionResultListener(permission); super.onDestroy() }
}

@Composable private fun MonitorApp(prefs: Preferences,state: ViewState,start:()->Unit,shizuku:()->Unit) {
    val context=LocalContext.current
    val scope=rememberCoroutineScope()
    val tr=remember(prefs.language) { Translations(context,prefs.language) }
    val cardTypeface=remember { Typeface.createFromAsset(context.assets,"fonts/NotoSans-Regular.ttf") }
    var tab by remember { mutableIntStateOf(0) }
    var information by remember { mutableStateOf<String?>(null) }
    var incidentFeedback by remember { mutableStateOf<String?>(null) }
    var showCardPreview by remember { mutableStateOf(false) }
    var updateInfo by remember { mutableStateOf<AndroidUpdateInfo?>(null) }
    var updateBusy by remember { mutableStateOf(false) }
    var updateStatus by remember { mutableStateOf("") }
    fun checkUpdates(manual: Boolean) {
        if (updateBusy) return
        updateBusy = true
        if (manual) updateStatus = tr["updates_checking"]
        scope.launch {
            val res = AppUpdater.check()
            updateBusy = false
            val now = System.currentTimeMillis()
            val cur = PreferenceStore(context).read()
            PreferenceStore(context).save(cur.copy(lastUpdateCheckMs = now))
            res.onSuccess { info ->
                updateInfo = info
                updateStatus = when {
                    info != null -> tr["updates_available"].replace("{version}", info.version)
                    manual -> tr["updates_up_to_date"]
                    else -> ""
                }
            }.onFailure {
                if (manual) updateStatus = tr["updates_failed"]
            }
        }
    }
    fun installUpdate() {
        val info = updateInfo ?: return
        if (updateBusy) return
        updateBusy = true
        updateStatus = tr["updates_downloading"].replace("{percent}", "0")
        scope.launch {
            val res = AppUpdater.downloadAndInstall(context, info) { pct ->
                updateStatus = tr["updates_downloading"].replace("{percent}", pct.toString())
            }
            updateBusy = false
            res.onSuccess { launched ->
                updateStatus = if (launched) tr["updates_installing"] else ""
            }.onFailure { e ->
                updateStatus = e.message?.takeIf { it.isNotBlank() } ?: tr["updates_failed"]
            }
        }
    }
    LaunchedEffect(Unit) {
        if (prefs.autoCheckUpdates && System.currentTimeMillis() - prefs.lastUpdateCheckMs >= 12L * 3600_000L) {
            checkUpdates(false)
        }
    }
    val createPngLauncher=rememberLauncherForActivityResult(ActivityResultContracts.CreateDocument("image/png")) { uri ->
        val current=state.incident
        if(uri!=null && current!=null) {
            scope.launch {
                val saved=withContext(Dispatchers.IO) {
                    runCatching {
                        context.contentResolver.openOutputStream(uri)?.use { stream ->
                            renderIncidentCardPng(current,tr,cardTypeface,stream)
                        } ?: false
                    }.isSuccess
                }
                if(saved) {
                    showCardPreview=false
                    incidentFeedback=tr["saved_png"]
                }
            }
        }
    }
    LaunchedEffect(state.incident) {
        incidentFeedback=null
        showCardPreview=false
    }
    fun save(next: Preferences,manual: Boolean=false) {
        PreferenceStore(context).save(next)
        if(state.running) MonitorRuntime.action(context,RecordingService.CONFIGURE,manual)
    }
    Surface(color=Background,modifier=Modifier.fillMaxSize()) {
        Column(Modifier.fillMaxSize().windowInsetsPadding(WindowInsets.safeDrawing).padding(horizontal=14.dp)) {
            Row(Modifier.fillMaxWidth().padding(top=8.dp,bottom=4.dp),verticalAlignment=Alignment.CenterVertically) {
                Icon(painterResource(R.drawable.ic_monitor),contentDescription=null,tint=Blue,modifier=Modifier.size(24.dp))
                Text("Stutter Watch",modifier=Modifier.padding(start=10.dp).weight(1f),style=MaterialTheme.typography.titleMedium)
                Text(tr[state.status],color=if(state.status=="recorder_error") Red else Ink.copy(alpha=.7f),fontSize=12.sp)
            }
            val tabKeys = listOf("live","data","incidents","library","settings")
            LazyRow(Modifier.fillMaxWidth().padding(vertical=6.dp),horizontalArrangement=Arrangement.spacedBy(6.dp)) {
                itemsIndexed(tabKeys) { index, key ->
                    val selected = tab == index
                    TextButton(
                        onClick = { tab = index },
                        shape = RoundedCornerShape(6.dp),
                        modifier = Modifier
                            .height(36.dp)
                            .background(if (selected) Color(0xff142030) else Panel, RoundedCornerShape(6.dp))
                            .border(1.dp, if (selected) Blue else Line, RoundedCornerShape(6.dp)),
                        contentPadding = PaddingValues(horizontal = 14.dp, vertical = 4.dp)
                    ) {
                        Text(tr[key], maxLines = 1, fontSize = 12.5.sp, color = if (selected) Color.White else Ink)
                    }
                }
            }
            Row(Modifier.fillMaxWidth(),horizontalArrangement=Arrangement.spacedBy(8.dp)) {
                if(!state.running) Control(tr["start"],Modifier.fillMaxWidth(),start)
                else {
                    Control(tr["mark"],Modifier.weight(1f)) { MonitorRuntime.action(context,RecordingService.MARK) }
                    Control(tr[if(prefs.paused) "resume" else "pause"],Modifier.weight(1f)) { MonitorRuntime.action(context,RecordingService.PAUSE) }
                    Control(tr["stop"],Modifier.weight(1f)) { MonitorRuntime.action(context,RecordingService.STOP) }
                }
            }
            HorizontalDivider(Modifier.padding(vertical=10.dp),color=Line)
            updateInfo?.takeIf { it.version != prefs.dismissedVersion }?.let { info ->
                Surface(color=Panel,shape=RoundedCornerShape(4.dp),border=BorderStroke(1.dp,Blue),modifier=Modifier.fillMaxWidth().padding(bottom=8.dp)) {
                    Row(Modifier.fillMaxWidth().padding(horizontal=10.dp,vertical=8.dp),verticalAlignment=Alignment.CenterVertically,horizontalArrangement=Arrangement.spacedBy(8.dp)) {
                        Text(tr["updates_available"].replace("{version}",info.version),fontSize=12.sp,color=Ink,modifier=Modifier.weight(1f))
                        TextButton({ installUpdate() },enabled=!updateBusy,contentPadding=PaddingValues(horizontal=8.dp,vertical=2.dp)) { Text(tr["updates_install"],fontSize=12.sp,color=Blue) }
                        TextButton({ save(prefs.copy(dismissedVersion=info.version)) },enabled=!updateBusy,contentPadding=PaddingValues(horizontal=4.dp,vertical=2.dp)) { Text("×",fontSize=14.sp,color=Ink.copy(alpha=.7f)) }
                    }
                }
            }
            when(tab) {
                0 -> MonitorCharts(state.snapshot.optJSONArray("points") ?: JSONArray(),tr,prefs,state,Modifier.weight(1f))
                1 -> LazyColumn(Modifier.weight(1f),verticalArrangement=Arrangement.spacedBy(4.dp)) {
                    item { Section(tr["access"]) }
                    item { Row(horizontalArrangement=Arrangement.spacedBy(6.dp)) { Access.entries.forEach { access ->
                        FilterChip(selected=prefs.access==access,onClick={save(prefs.copy(access=access),access==Access.Root)},label={Text(tr[access.name.lowercase()],maxLines=1)},shape=RoundedCornerShape(3.dp),modifier=Modifier.weight(1f).height(42.dp))
                    } } }
                    item { Text(tr[state.helper],color=Ink.copy(alpha=.7f),fontSize=12.sp) }
                    if(prefs.access==Access.Shizuku) item {
                        Row(Modifier.fillMaxWidth(),horizontalArrangement=Arrangement.spacedBy(8.dp)) {
                            Control(tr["setup_shizuku"],Modifier.weight(1f),onClick=shizuku)
                            OutlinedButton(
                                onClick = {
                                    if (state.running) MonitorRuntime.action(context, RecordingService.RECONNECT, true)
                                    else save(prefs.copy(access = Access.Shizuku), true)
                                },
                                modifier = Modifier.weight(1f).height(42.dp),
                                shape = RoundedCornerShape(3.dp)
                            ) { Text(tr["shizuku_retry"], maxLines = 1, fontSize = 12.sp) }
                        }
                        Text(tr["shizuku_help"],fontSize=12.sp,color=Ink.copy(alpha=.7f))
                    }
                    if(prefs.access==Access.Root) item { Text(tr["root_help"],fontSize=12.sp,color=Ink.copy(alpha=.7f)) }
                    item { Section(tr["collection"]) }
                    item { SourceRow(tr["cpu_total"],prefs.cpu,{save(prefs.copy(cpu=it))}) { information="cpu_help" } }
                    item { SourceRow(tr["memory"],prefs.memory,{save(prefs.copy(memory=it))}) { information="memory_help" } }
                    item { SourceRow(tr["fps"],prefs.frames,{save(prefs.copy(frames=it))}) { information="frames_help" } }
                    item { SourceRow(tr["battery"],prefs.battery,{save(prefs.copy(battery=it))}) { information="battery_help" } }
                    item { SourceRow(tr["thermal"],prefs.thermal,{save(prefs.copy(thermal=it))}) { information="thermal_help" } }
                    item { SourceRow(tr["gpu_sensors"],prefs.gpu,{save(prefs.copy(gpu=it))}) { information="gpu_help" } }
                    item { SourceRow(tr["detailed"],prefs.detailed,{save(prefs.copy(detailed=it))}) { information="trace_help" } }
                    item { TargetEditor(prefs,tr) { save(it) } }
                    item { Section(tr["source_status"]) }
                    val statuses=state.snapshot.optJSONObject("status") ?: JSONObject()
                    items(statuses.keys().asSequence().toList().sorted(),key={it}) { name ->
                        val source=statuses.optJSONObject(name)
                        val available=source?.optBoolean("available")==true
                        val label=when(name) {"cpu"->"cpu_total";"frames"->"fps";"gpu"->"gpu_sensors";else->name}
                        Column(Modifier.padding(vertical=5.dp)) {
                            Text(tr[label],color=if(available) Blue else Ink)
                            Text(tr[if(available) "active" else source?.optString("reason").orEmpty().ifBlank { "unknown" }],fontSize=12.sp,color=Ink.copy(alpha=.65f))
                        }
                    }
                    item { Text("${Build.MANUFACTURER} ${Build.MODEL} · Android ${Build.VERSION.RELEASE} · ${Build.SUPPORTED_ABIS.joinToString()}",fontSize=11.sp,color=Ink.copy(alpha=.5f),modifier=Modifier.padding(vertical=12.dp)) }
                }
                2 -> {
                    val detail=state.incident
                    if(detail!=null) {
                        val card=remember(detail,tr) { parseIncidentCardData(detail,tr) }
                        Row(Modifier.fillMaxWidth(),horizontalArrangement=Arrangement.spacedBy(6.dp)) {
                            Control(tr["close"],Modifier.weight(1f)) {
                                showCardPreview=false
                                incidentFeedback=null
                                MonitorRuntime.update { it.copy(incident=null) }
                            }
                            Control(tr["copy_summary"],Modifier.weight(1f)) {
                                val clipboard=context.getSystemService(Context.CLIPBOARD_SERVICE) as? ClipboardManager
                                clipboard?.setPrimaryClip(ClipData.newPlainText("Stutter Watch summary",card.shareMarkdown))
                                incidentFeedback=tr["copied"]
                            }
                            Control(tr["save_png"],Modifier.weight(1f)) {
                                showCardPreview=true
                                createPngLauncher.launch(defaultPngFileName(detail))
                            }
                        }
                        incidentFeedback?.let { msg ->
                            Text(msg,color=CardGreen,fontSize=12.sp,modifier=Modifier.padding(top=4.dp))
                        }
                        MonitorCharts(
                            data=detail.optJSONArray("points") ?: JSONArray(),
                            tr=tr,
                            prefs=prefs,
                            state=state,
                            modifier=Modifier.weight(1f).padding(top=6.dp),
                            headerContent={
                                item("analysis-banner") { IncidentAnalysisBanner(card,tr) }
                                detail.optString("measured_markdown").takeIf {it.isNotBlank()}?.let {markdown ->item("measured-analysis") {MarkdownBlock(markdown)}}
                            },
                        )
                        if(showCardPreview) {
                            IncidentCardPreviewDialog(
                                detail=detail,
                                tr=tr,
                                onSaveAgain={ createPngLauncher.launch(defaultPngFileName(detail)) },
                                onDismiss={ showCardPreview=false },
                            )
                        }
                    } else LazyColumn(Modifier.weight(1f)) {
                        if(state.incidents.length()==0 && state.traces.length()==0) item { Text(tr["empty"],modifier=Modifier.padding(vertical=16.dp),color=Ink.copy(alpha=.65f)) }
                        if(state.incidents.length()>0) item { Section(tr["incidents"]) }
                        items((0 until state.incidents.length()).map { state.incidents.getJSONObject(it) },key={it.getString("id")}) { incident ->
                            Column(Modifier.fillMaxWidth().clickable { MonitorRuntime.selectIncident(incident.getString("id")) }.padding(vertical=12.dp)) {
                                Text(time(incident.optLong("start_ms")),color=Blue)
                                val reason=incident.optJSONArray("triggers")?.optJSONObject(0)?.optString("reason").orEmpty()
                                Text(tr[if(reason=="manual_mark") "event_manual" else if(reason=="memory_pressure") "event_memory" else reason])
                                Text(tr[if(incident.optBoolean("complete")) "complete" else "provisional"],fontSize=12.sp,color=Ink.copy(alpha=.65f))
                            }
                            HorizontalDivider(color=Line)
                        }
                        if(state.traces.length()>0) item { Section(tr["trace_files"]) }
                        items((0 until state.traces.length()).map {state.traces.getJSONObject(it)},key={"trace:"+it.getString("id")}) { trace ->
                            val analysis=trace.optJSONObject("analysis")
                            Column(Modifier.fillMaxWidth().padding(vertical=12.dp)) {
                                Text(time(trace.optLong("timestamp")),color=Blue)
                                Text(tr[if(trace.optBoolean("protected") && !trace.optBoolean("window_complete",true)) "provisional" else if(trace.optBoolean("complete")) "complete" else "trace_incomplete"],fontSize=12.sp,color=Ink.copy(alpha=.7f))
                                if(trace.optBoolean("protected")) Text(tr["protected_capture"],fontSize=12.sp,color=Blue)
                                if(analysis?.optBoolean("available")==false) Text(tr[analysis.optString("reason","trace_schema_unavailable")],fontSize=12.sp)
                                else if(analysis!=null && analysis.optLong("frames")>0) {
                                    Text("${tr["frame_count"]}: ${analysis.optLong("frames")} · ${tr["android_frame_jank"]}: ${analysis.optLong("late")}",fontSize=12.sp)
                                    Text("${tr["app_jank"]}: ${analysis.optInt("app_jank")} · ${tr["sf_jank"]}: ${analysis.optInt("surfaceflinger_jank")} · ${tr["unknown"]}: ${analysis.optInt("unknown_jank")}",fontSize=12.sp)
                                    val maximum=analysis.optDouble("max_frame_ms")
                                    Text("${tr["max_frame_duration"]}: ${format(maximum)}",fontSize=12.sp,color=if(maximum>=100) Red else Ink)
                                } else Text(tr[if(analysis!=null) "no_recorded_frames" else trace.optString("analysis_state","trace_processing")],fontSize=12.sp,color=Ink.copy(alpha=.7f))
                            }
                            HorizontalDivider(color=Line)
                        }
                    }
                }
                3 -> CaptureWorkbench(tr,state,Modifier.weight(1f))
                4 -> LazyColumn(Modifier.weight(1f),verticalArrangement=Arrangement.spacedBy(6.dp)) {
                    item { Section(tr["language"]) }
                    item { LanguagePicker(prefs,tr) { save(prefs.copy(language=it)) } }
                    item { Section(tr["energy"]) }
                    item { Row(horizontalArrangement=Arrangement.spacedBy(8.dp)) { Energy.entries.forEach { mode -> FilterChip(selected=prefs.energy==mode,onClick={save(prefs.copy(energy=mode))},label={Text(tr[mode.name.lowercase()])},shape=RoundedCornerShape(3.dp),modifier=Modifier.weight(1f).height(42.dp)) } } }
                    item { Text(tr[if(prefs.energy==Energy.Eco) "eco_help" else "full_help"],fontSize=12.sp,color=Ink.copy(alpha=.7f)) }
                    item { SourceRow(tr["autostart"],prefs.autostart,{save(prefs.copy(autostart=it))}) { information="bg_settings" } }
                    item { Control(tr["unrestricted"]) { context.startActivity(Intent(android.provider.Settings.ACTION_APPLICATION_DETAILS_SETTINGS,Uri.parse("package:${context.packageName}"))) } }
                    item { Section(tr["overlay"]) }
                    item { SourceRow(tr["overlay"],prefs.overlay,{ enabled ->
                        if(enabled && !android.provider.Settings.canDrawOverlays(context)) context.startActivity(Intent(android.provider.Settings.ACTION_MANAGE_OVERLAY_PERMISSION,Uri.parse("package:${context.packageName}")))
                        save(prefs.copy(overlay=enabled))
                    }) { information="overlay_permission" } }
                    if(prefs.overlay && !android.provider.Settings.canDrawOverlays(context)) item {
                        Control(tr["overlay_permission"]) { context.startActivity(Intent(android.provider.Settings.ACTION_MANAGE_OVERLAY_PERMISSION,Uri.parse("package:${context.packageName}"))) }
                    }
                    item { SourceRow(tr["overlay_lock"],prefs.overlayLocked,{save(prefs.copy(overlayLocked=it))}) { information="overlay_drag_hint" } }
                    item { Text(tr["overlay_drag_hint"],fontSize=12.sp,color=Ink.copy(alpha=.7f)) }
                    item { Control(tr["overlay_reset_pos"]) { save(prefs.copy(overlayX=24,overlayY=140)) } }
                    item { SourceRow(tr["overlay_compact"],prefs.overlayCompact,{save(prefs.copy(overlayCompact=it))}) { information="overlay" } }
                    item { SourceRow(tr["overlay_graph"],prefs.overlayGraph,{save(prefs.copy(overlayGraph=it))}) { information="frames_help" } }
                    item {
                        Column(Modifier.fillMaxWidth().padding(vertical=4.dp)) {
                            Text("${tr["overlay_opacity"]}: ${prefs.overlayOpacity}%",fontSize=13.sp,color=Ink)
                            Slider(
                                value = prefs.overlayOpacity.toFloat(),
                                onValueChange = { save(prefs.copy(overlayOpacity = it.toInt().coerceIn(25, 100))) },
                                valueRange = 25f..100f
                            )
                        }
                    }
                    item { SourceRow(tr["fps"],prefs.overlayFps,{save(prefs.copy(overlayFps=it))}) { information="frames_help" } }
                    item { SourceRow(tr["frame_duration"],prefs.overlayFrameMs,{save(prefs.copy(overlayFrameMs=it))}) { information="frames_help" } }
                    item { SourceRow("CPU",prefs.overlayCpu,{save(prefs.copy(overlayCpu=it))}) { information="cpu_help" } }
                    item { SourceRow(tr["cpu_frequency"],prefs.overlayCpuFreq,{save(prefs.copy(overlayCpuFreq=it))}) { information="cpu_help" } }
                    item { SourceRow(tr["cpu_headroom"],prefs.overlayCpuHeadroom,{save(prefs.copy(overlayCpuHeadroom=it))}) { information="cpu_help" } }
                    item { SourceRow(tr["gpu_headroom"],prefs.overlayGpuHeadroom,{save(prefs.copy(overlayGpuHeadroom=it))}) { information="gpu_help" } }
                    item { SourceRow("RAM",prefs.overlayRam,{save(prefs.copy(overlayRam=it))}) { information="memory_help" } }
                    item { SourceRow(tr["battery"],prefs.overlayBatteryPct,{save(prefs.copy(overlayBatteryPct=it))}) { information="battery_help" } }
                    item { SourceRow(tr["battery_temperature"],prefs.overlayBatteryTemp,{save(prefs.copy(overlayBatteryTemp=it))}) { information="battery_help" } }
                    item { SourceRow(tr["battery_power"],prefs.overlayBatteryPower,{save(prefs.copy(overlayBatteryPower=it))}) { information="battery_power_help" } }
                    item { HistoryEditor(prefs,tr) { save(it) } }
                    item { Section(tr["settings_updates"]) }
                    item {
                        Row(Modifier.fillMaxWidth(),horizontalArrangement=Arrangement.SpaceBetween,verticalAlignment=Alignment.CenterVertically) {
                            Text(tr["updates_auto_check"],fontSize=14.sp,modifier=Modifier.weight(1f))
                            Switch(prefs.autoCheckUpdates,{ save(prefs.copy(autoCheckUpdates=it)) })
                        }
                    }
                    item {
                        Row(Modifier.fillMaxWidth(),verticalAlignment=Alignment.CenterVertically,horizontalArrangement=Arrangement.spacedBy(10.dp)) {
                            OutlinedButton({ checkUpdates(true) },enabled=!updateBusy) { Text(tr["updates_check_now"]) }
                            Text("v${BuildConfig.VERSION_NAME}",fontSize=12.sp,color=Ink.copy(alpha=.7f))
                        }
                    }
                    if(updateStatus.isNotBlank()) item { Text(updateStatus,fontSize=12.sp,color=Blue) }
                }
            }
            if(state.detail.isNotBlank()) TextButton(onClick={information="technical"}) { Text(tr["details"],fontSize=12.sp) }
            val usage=state.snapshot.optJSONObject("writer")?.optJSONObject("usage")
            Text("${tr["ordinary"]}: ${format(((usage?.optDouble("ordinary_bytes") ?: 0.0)+state.traceOrdinaryBytes)/1_000_000)} / ${prefs.budgetMb} MB · ${tr["protected"]}: ${format(((usage?.optDouble("protected_bytes") ?: 0.0)+state.traceProtectedBytes)/1_000_000)} MB",fontSize=11.sp,maxLines=1,modifier=Modifier.padding(vertical=8.dp),color=Ink.copy(alpha=.7f))
        }
        information?.let { key -> AlertDialog(onDismissRequest={information=null},title={Text(tr["info"])},text={Text(if(key=="technical") state.detail else tr[key])},confirmButton={TextButton(onClick={information=null}) {Text(tr["close"])} }) }
    }
}

@Composable private fun ButtonLabel(text:String) { BasicText(text,maxLines=1,style=MaterialTheme.typography.labelLarge.copy(color=Ink),autoSize=TextAutoSize.StepBased(minFontSize=10.sp,maxFontSize=12.sp,stepSize=0.5.sp)) }
@Composable private fun Control(text: String,modifier:Modifier=Modifier,onClick:()->Unit) { FilledTonalButton(onClick=onClick,modifier=modifier.heightIn(min=42.dp),shape=RoundedCornerShape(3.dp),contentPadding=PaddingValues(horizontal=8.dp,vertical=6.dp)) {ButtonLabel(text)} }
@Composable private fun Section(text:String) { Text(text,style=MaterialTheme.typography.titleMedium,modifier=Modifier.padding(top=14.dp,bottom=6.dp)) }
@Composable private fun SourceRow(label:String,checked:Boolean,change:(Boolean)->Unit,info:()->Unit) {
    Row(Modifier.fillMaxWidth().heightIn(min=48.dp),verticalAlignment=Alignment.CenterVertically) {
        Row(Modifier.weight(1f).heightIn(min=48.dp).clip(RoundedCornerShape(3.dp)).toggleable(value=checked,role=Role.Checkbox,onValueChange=change),verticalAlignment=Alignment.CenterVertically) {
            Checkbox(checked=checked,onCheckedChange=null,modifier=Modifier.padding(horizontal=12.dp))
            Text(label,modifier=Modifier.weight(1f),fontSize=14.sp)
        }
        TextButton(onClick=info,contentPadding=PaddingValues(4.dp)) {Text("ⓘ",fontSize=16.sp)}
    }
}
@Composable private fun LanguagePicker(prefs:Preferences,tr:Translations,change:(String)->Unit) {
    var expanded by remember { mutableStateOf(false) }
    Box { Control(Translations.languages.firstOrNull {it.first==prefs.language}?.second ?: "English") {expanded=true}
        DropdownMenu(expanded=expanded,onDismissRequest={expanded=false},modifier=Modifier.heightIn(max=260.dp)) { Translations.languages.forEach { (code,name) -> DropdownMenuItem(text={Text(name)},onClick={change(code);expanded=false}) } }
    }
}
@Composable private fun TargetEditor(prefs:Preferences,tr:Translations,save:(Preferences)->Unit) {
    var target by remember(prefs.target) {mutableStateOf(prefs.target)}
    Section(tr["target"])
    OutlinedTextField(value=target,onValueChange={target=it.take(200)},label={Text(tr["target_package"])},placeholder={Text(tr["target_auto"])},singleLine=true,modifier=Modifier.fillMaxWidth())
    TextButton(onClick={ if(target.isBlank() || target.matches(Regex("[A-Za-z][A-Za-z0-9_.]{1,199}"))) save(prefs.copy(target=target.trim())) }) {Text(tr["apply"])}
}
@Composable private fun HistoryEditor(prefs:Preferences,tr:Translations,save:(Preferences)->Unit) {
    var budget by remember(prefs.budgetMb) {mutableStateOf(prefs.budgetMb.toString())}
    var hours by remember(prefs.retentionHours) {mutableStateOf(prefs.retentionHours.toString())}
    Section(tr["history_settings"])
    OutlinedTextField(value=budget,onValueChange={budget=it.filter(Char::isDigit).take(4)},label={Text(tr["budget"])},singleLine=true,modifier=Modifier.fillMaxWidth())
    OutlinedTextField(value=hours,onValueChange={hours=it.filter(Char::isDigit).take(3)},label={Text(tr["retention"])},singleLine=true,modifier=Modifier.fillMaxWidth().padding(top=8.dp))
    TextButton(onClick={val b=budget.toIntOrNull();val h=hours.toIntOrNull();if(b!=null && b in 10..4096 && h!=null && h in 1..168) save(prefs.copy(budgetMb=b,retentionHours=h))}) {Text(tr["apply"])}
}

private fun format(value:Double?,digits:Int=1)=value?.takeIf {it.isFinite()}?.let {String.format(Locale.ROOT,"%.${digits}f",it)} ?: "—"
private fun time(ms:Long)=SimpleDateFormat("HH:mm:ss",Locale.ROOT).format(Date(ms))
private fun JSONArray.objects()=(0 until length()).map {getJSONObject(it)}
private fun JSONObject.metric(key:String):Double?=optJSONObject("metrics")?.optDouble(key)?.takeIf {it.isFinite()}
private fun JSONObject.number(key:String):Double?=optDouble(key).takeIf {it.isFinite()}
private data class PlotSeries(val name:String,val color:Color,val get:(JSONObject)->Double?)

@Composable private fun MonitorCharts(
    data:JSONArray,
    tr:Translations,
    prefs:Preferences,
    state:ViewState,
    modifier:Modifier,
    headerContent:(androidx.compose.foundation.lazy.LazyListScope.()->Unit)?=null,
) {
    val points=remember(data) {data.objects()}
    LazyColumn(modifier,verticalArrangement=Arrangement.spacedBy(12.dp)) {
        headerContent?.invoke(this)
        item("cpu") { Plot(tr["graph_cpu"],points,listOf(PlotSeries("CPU",Blue) {it.number("cpu")},PlotSeries(tr["memory"],Orange) {it.number("ram")}),100.0,tr,alertMask=1 or 4) }
        if(prefs.frames) item("fps") {
            val unavailable = if(state.incident==null) {
                val key = if(state.helper in setOf("helper_start_failed", "access_lost", "shizuku_required", "root_required")) state.helper
                    else state.snapshot.optJSONObject("status")?.optJSONObject("frames")?.optString("reason").orEmpty()
                key.takeIf { it.isNotBlank() }?.let { tr[it] }
            } else null
            Plot(tr["fps"],points,listOf(PlotSeries(tr["fps"],Blue) {it.metric("fps")}),null,tr,alertMask=8,emptyReason=unavailable)
        }
        if(points.any {it.metric("frame_duration_ms")!=null}) item("duration") {Plot(tr["frame_duration"],points,listOf(PlotSeries(tr["frame_duration"],Orange) {it.metric("frame_duration_ms")}),null,tr,alertMask=8)}
        if(points.any {it.metric("frame_ms")!=null}) item("frames") {Plot(tr["frame_time"],points,listOf(PlotSeries(tr["frame_time"],Orange) {it.metric("frame_ms")}),null,tr,alertMask=8)}
        if(prefs.battery) item("battery") { Plot(tr["battery"]+", %",points,listOf(PlotSeries(tr["battery"],Blue) {it.metric("battery_pct")}),100.0,tr) }
        if(prefs.battery) item("temperature") { Plot(tr["temperature"],points,listOf(PlotSeries(tr["battery_temperature"],Orange) {it.metric("battery_temperature_c")}),null,tr) }
        if(points.any {it.metric("battery_power_w")!=null}) item("battery-power") {Plot(tr["battery_power"],points,listOf(PlotSeries(tr["battery_power"],Blue) {it.metric("battery_power_w")}),null,tr,allowNegative=true)}
        if(points.any {it.metric("battery_current_ma")!=null}) item("battery-current") {Plot(tr["battery_current"],points,listOf(PlotSeries(tr["battery_current"],Blue) {it.metric("battery_current_ma")}),null,tr,allowNegative=true)}
        if(points.any {it.metric("battery_voltage_v")!=null}) item("battery-voltage") {Plot(tr["battery_voltage"],points,listOf(PlotSeries(tr["battery_voltage"],Orange) {it.metric("battery_voltage_v")}),null,tr)}
        if(points.any {it.metric("cpu_frequency_mhz")!=null}) item("frequency") { Plot(tr["cpu_frequency"],points,listOf(PlotSeries("CPU",Blue) {it.metric("cpu_frequency_mhz")}),null,tr) }
        if(points.any {it.metric("cpu_headroom")!=null}) item("cpu-headroom") {Plot(tr["cpu_headroom"],points,listOf(PlotSeries("CPU",Blue) {it.metric("cpu_headroom")}),100.0,tr)}
        if(points.any {it.metric("gpu_headroom")!=null}) item("gpu-headroom") {Plot(tr["gpu_headroom"],points,listOf(PlotSeries("GPU",Orange) {it.metric("gpu_headroom")}),100.0,tr)}
        if(points.isEmpty()) item {Text(tr[if(state.running) "no_data" else "never_started"],fontSize=12.sp,color=Ink.copy(alpha=.65f))}
    }
}

@Composable private fun Plot(title:String,points:List<JSONObject>,series:List<PlotSeries>,fixedMax:Double?,tr:Translations,alertMask:Int=0,emptyReason:String?=null,allowNegative:Boolean=false) {
    val values=points.flatMap { p ->series.mapNotNull {it.get(p)} }
    val empty=values.isEmpty()
    val max=fixedMax ?: ((values.maxOrNull() ?: 1.0)*1.12).coerceAtLeast(1.0)
    val min=if(allowNegative) minOf(0.0,(values.minOrNull() ?: 0.0)*1.12) else 0.0
    val span=(max-min).coerceAtLeast(.000001)
    val end=points.lastOrNull()?.optLong("ts") ?: System.currentTimeMillis()
    val start=(end-600_000).coerceAtLeast(points.firstOrNull()?.optLong("ts") ?: end)
    val font=remember {android.graphics.Paint(android.graphics.Paint.ANTI_ALIAS_FLAG).apply {color=0xffaab7c7.toInt();textSize=24f}}
    Column {
        Text(title,fontSize=14.sp,color=Ink)
        Row(Modifier.padding(vertical=4.dp),horizontalArrangement=Arrangement.spacedBy(16.dp)) {series.forEach {s ->
            Text("━ ${s.name}  ${format(points.lastOrNull()?.let(s.get))}",color=s.color,fontSize=12.sp)
        }}
        if(empty) Text(emptyReason ?: tr["no_data"],color=Ink.copy(alpha=.5f),fontSize=12.sp,modifier=Modifier.padding(vertical=12.dp))
        else Canvas(Modifier.fillMaxWidth().height(170.dp)) {
            val left=38.dp.toPx();val top=8.dp.toPx();val width=size.width-left;val height=size.height-28.dp.toPx()
            font.textSize=10.sp.toPx()
            for(i in 0..4) {
                val y=top+height*i/4f
                drawLine(Line,Offset(left,y),Offset(size.width,y),1f)
                drawContext.canvas.nativeCanvas.drawText(format(min+span*(4-i)/4,if(span<10) 1 else 0),0f,y+4.dp.toPx(),font)
            }
            val duration=(end-start).coerceAtLeast(1000)
            var bandStart:Float?=null;var bandEnd=0f;var bandTime=0L;var bandSevere=false
            fun finishBand() {
                bandStart?.let { first ->
                    val x=(first-1.dp.toPx()).coerceAtLeast(left)
                    val right=(bandEnd+1.dp.toPx()).coerceAtMost(size.width)
                    drawRect((if(bandSevere) Red else Orange).copy(alpha=.2f),Offset(x,top),Size((right-x).coerceAtLeast(0f),height))
                }
                bandStart=null
            }
            points.forEach { p ->
                val ts=p.optLong("ts")
                if(ts<start || ts>end || p.optInt("alerts") and alertMask==0) {finishBand();return@forEach}
                val x=left+(ts-start).toFloat()/duration*width
                val severe=p.optInt("alerts") and alertMask and (8 or 4 or 4096)!=0
                if(bandStart!=null && (ts-bandTime !in 1..3000 || severe!=bandSevere)) finishBand()
                if(bandStart==null) {bandStart=x;bandSevere=severe}
                bandEnd=x;bandTime=ts
            }
            finishBand()
            series.forEach {s ->
                val path=Path()
                var last:Offset?=null;var lastTime=0L;var session="";var target=""
                points.forEach {p ->
                    val now=p.optLong("ts");val meta=p.optJSONObject("metrics")
                    val sid=meta?.optString("session_id").orEmpty();val pkg=meta?.optString("target_package").orEmpty()
                    val value=s.get(p)
                    if(value==null || now<start || now>end) {last=null;return@forEach}
                    val point=Offset(left+(now-start).toFloat()/duration*width,top+height-((value-min)/span).toFloat().coerceIn(0f,1f)*height)
                    if(last!=null && now-lastTime in 1..3000 && sid==session && (s.name!=tr["fps"] || pkg==target)) path.lineTo(point.x,point.y)
                    else path.moveTo(point.x,point.y)
                    last=point;lastTime=now;session=sid;target=pkg
                }
                drawPath(path,s.color,style=Stroke(width=1.5f))
            }
            drawContext.canvas.nativeCanvas.drawText(time(start),left,top+height+18.dp.toPx(),font)
            val endLabel=time(end);drawContext.canvas.nativeCanvas.drawText(endLabel,size.width-font.measureText(endLabel),top+height+18.dp.toPx(),font)
        }
    }
}
