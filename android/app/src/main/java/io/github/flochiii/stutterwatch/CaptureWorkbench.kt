package io.github.flochiii.stutterwatch

import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.text.withStyle
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import org.json.JSONArray
import org.json.JSONObject
import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale

private val CardSurface = Color(0xff242931)
private val CardBorder = Color(0xff3d4652)
private val AccentBlue = Color(0xff80b4ff)
private val AccentAmber = Color(0xffefb65c)
private val MutedInk = Color(0xff9ca7b7)

/** File operations and shared Rust analysis always run off the UI thread. */
@Composable internal fun CaptureWorkbench(tr: Translations, state: ViewState, modifier: Modifier = Modifier) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    var library by remember { mutableStateOf(JSONObject()) }
    var selected by remember { mutableStateOf<String?>(null) }
    var metadata by remember { mutableStateOf(JSONObject()) }
    var scenesText by remember { mutableStateOf("") }
    var regions by remember { mutableStateOf(JSONArray()) }
    var query by remember { mutableStateOf("") }
    var before by remember { mutableStateOf<String?>(null) }
    var after by remember { mutableStateOf<String?>(null) }
    var result by remember { mutableStateOf<JSONObject?>(null) }
    var resultSelection by remember { mutableStateOf(JSONObject()) }
    var busy by remember { mutableStateOf(false) }
    var feedback by remember { mutableStateOf("") }
    var fps by remember { mutableStateOf("60") }
    var profileName by remember { mutableStateOf("default") }
    var sources by remember { mutableStateOf(setOf<String>()) }
    var collectionSources by remember { mutableStateOf(setOf("cpu_total", "memory", "frames", "battery", "thermal")) }
    var runs by remember { mutableStateOf(listOf<String>()) }
    var regionName by remember { mutableStateOf("") }
    var regionStart by remember { mutableStateOf("") }
    var regionEnd by remember { mutableStateOf("") }
    var activeRegion by remember { mutableStateOf<JSONObject?>(null) }
    var processFilter by remember { mutableStateOf("") }
    var streamFilter by remember { mutableStateOf("") }
    var pendingDeleteId by remember { mutableStateOf<String?>(null) }
    var showDetails by remember { mutableStateOf(false) }
    var listCollapsed by remember { mutableStateOf(false) }

    fun options() = JSONObject().put("target_fps", fps.toDoubleOrNull() ?: 60.0).put("selected_sources", JSONArray(sources.toList())).also { opts ->
        activeRegion?.let { opts.put("start_ms", it.getDouble("start_ms")).put("end_ms", it.getDouble("end_ms")) }
        processFilter.toIntOrNull()?.let { opts.put("process_id", it) }
        streamFilter.takeIf { it.isNotBlank() }?.let { opts.put("stream_id", it) }
    }

    fun run(operation: String, payload: JSONObject = JSONObject(), success: (JSONObject) -> Unit = {}) {
        if (busy) return
        busy = true
        feedback = ""
        scope.launch {
            val response = withContext(Dispatchers.IO) { runCatching { NativeCore.workbench(context, operation, payload) } }
            busy = false
            response.onSuccess { success(it) }.onFailure { feedback = it.message.orEmpty() }
        }
    }

    fun selectAndAnalyze(id: String) {
        if (busy) return
        selected = id
        activeRegion = null
        busy = true
        feedback = ""
        val opts = JSONObject().put("target_fps", fps.toDoubleOrNull() ?: 60.0).put("selected_sources", JSONArray(sources.toList())).also { o ->
            processFilter.toIntOrNull()?.let { o.put("process_id", it) }
            streamFilter.takeIf { it.isNotBlank() }?.let { o.put("stream_id", it) }
        }
        scope.launch {
            val res = withContext(Dispatchers.IO) {
                runCatching {
                    val meta = NativeCore.workbench(context, "load_metadata", JSONObject().put("id", id))
                    val selection = JSONObject().put("id", id).put("options", opts)
                    val analysis = NativeCore.workbench(context, "analyze", selection)
                    Triple(meta, selection, analysis)
                }
            }
            busy = false
            res.onSuccess { (meta, selection, analysis) ->
                metadata = meta.getJSONObject("metadata")
                val scenes = metadata.optJSONArray("scenes") ?: JSONArray()
                scenesText = (0 until scenes.length()).joinToString(", ") { scenes.getString(it) }
                regions = meta.optJSONArray("regions") ?: JSONArray()
                resultSelection = selection
                result = analysis
            }.onFailure { feedback = it.message.orEmpty() }
        }
    }

    fun autoCompareIfReady(nextBefore: String?, nextAfter: String?) {
        if (nextBefore != null && nextAfter != null && nextBefore != nextAfter && !busy) {
            val selection = JSONObject().put("before", nextBefore).put("after", nextAfter).put("options", options())
            run("compare", selection) {
                result = it
                resultSelection = JSONObject(selection.toString()).put("id", nextAfter)
            }
        }
    }

    fun loadPage(offset: Int) = run("list", JSONObject().put("query", query).put("offset",offset).put("limit",200)) { library = it }
    fun refresh() = loadPage(0)
    fun edit(key: String, value: String) { metadata = JSONObject(metadata.toString()).put(key, value) }

    val saveMarkdown = rememberLauncherForActivityResult(ActivityResultContracts.CreateDocument("text/markdown")) { uri ->
        val data = result
        if (uri != null && data != null) scope.launch {
            feedback = withContext(Dispatchers.IO) {
                runCatching {
                    context.contentResolver.openOutputStream(uri)!!.use { it.write(data.optString("markdown").toByteArray()) }
                    tr["saved_export"]
                }.getOrElse { it.message.orEmpty() }
            }
        }
    }
    val savePng = rememberLauncherForActivityResult(ActivityResultContracts.CreateDocument("image/png")) { uri ->
        val selection = JSONObject(resultSelection.toString()).put("format", "png")
        if (uri != null && result != null) scope.launch {
            feedback = withContext(Dispatchers.IO) {
                runCatching {
                    val exported = NativeCore.workbench(context, "export", selection).getString("filename")
                    check(exported.matches(Regex("analysis-[0-9]+(?:-[0-9]+-[0-9]+)?\\.png")))
                    val file = context.filesDir.resolve("recordings/exports").resolve(exported)
                    val lease = NativeCore.workbench(context, "lease_export", JSONObject().put("filename", exported))
                        .getString("lease_id")
                    try {
                        check(file.isFile && !java.nio.file.Files.isSymbolicLink(file.toPath())) {
                            "Internal export is unavailable"
                        }
                        val output = context.contentResolver.openOutputStream(uri)
                            ?: error("Could not open the selected destination")
                        output.use { stream -> file.inputStream().use { it.copyTo(stream) } }
                    } finally {
                        val released = NativeCore.workbench(
                            context,
                            "release_export_lease",
                            JSONObject().put("lease_id", lease),
                        )
                        check(released.optBoolean("released")) { "Could not release internal export lease" }
                    }
                    tr["saved_export"]
                }.getOrElse { it.message.orEmpty() }
            }
        }
    }
    val importer = rememberLauncherForActivityResult(ActivityResultContracts.OpenDocument()) { uri ->
        if (uri != null && !busy) {
            busy = true
            scope.launch {
                val response = withContext(Dispatchers.IO) {
                    runCatching {
                        val name = android.provider.OpenableColumns.DISPLAY_NAME.let { column ->
                            context.contentResolver.query(uri, arrayOf(column), null, null, null)?.use { if (it.moveToFirst()) it.getString(0) else null }
                        }
                        val suffix = when {
                            name?.endsWith(".csv", true) == true -> "csv"
                            name?.endsWith(".swlog", true) == true -> "swlog"
                            else -> "swlog"
                        }
                        OwnedImport.create(context.filesDir.resolve("recordings"), suffix).use { owned ->
                            val temporary = owned.file
                            context.contentResolver.openInputStream(uri)!!.use { input ->
                                temporary.outputStream().use { output ->
                                    val buffer = ByteArray(32768)
                                    var size = 0L
                                    while (true) {
                                        val count = input.read(buffer)
                                        if (count < 0) break
                                        size += count
                                        check(size <= 128L * 1024 * 1024) { "Capture exceeds 128 MB" }
                                        check(temporary.parentFile!!.usableSpace > OwnedImport.RESERVE + count) { "Import would consume the recording disk reserve" }
                                        output.write(buffer, 0, count)
                                    }
                                }
                            }
                            check(temporary.parentFile!!.usableSpace > OwnedImport.RESERVE + temporary.length()) { "Import would consume the recording disk reserve" }
                            NativeCore.workbench(context, "import", JSONObject().put("path", temporary.name))
                        }
                    }
                }
                response.onSuccess { library = it; feedback = tr["import_complete"] }.onFailure { feedback = it.message.orEmpty() }
                busy = false
            }
        }
    }

    LaunchedEffect(Unit) { refresh() }

    val captures = library.optJSONArray("captures") ?: JSONArray()
    val captureList = (0 until captures.length()).map { captures.getJSONObject(it) }
    fun displayLabel(id: String?): String? {
        if (id == null) return null
        val cap = captureList.firstOrNull { it.optString("id") == id } ?: return id.take(8)
        val meta = cap.optJSONObject("metadata") ?: JSONObject()
        val named = meta.optString("name").trim()
        if (named.isNotBlank()) return named
        val modMs = cap.optLong("modified_ms", 0L)
        val stamp = if (modMs > 0L) SimpleDateFormat("MM-dd HH:mm", Locale.ROOT).format(Date(modMs)) else id.take(8)
        val target = meta.optString("target").trim()
        return if (target.isNotBlank()) "$stamp · $target" else stamp
    }

    LazyColumn(modifier, verticalArrangement = Arrangement.spacedBy(8.dp)) {
        item {
            Text(tr["capture_library"], style = MaterialTheme.typography.titleMedium)
            Text(tr["analysis_hint_mobile"], fontSize = 12.sp, color = MutedInk)
        }
        item {
            OutlinedTextField(
                query,
                { query = it },
                label = { Text(tr["search_captures"]) },
                singleLine = true,
                modifier = Modifier.fillMaxWidth()
            )
        }
        item {
            Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                Button(::refresh, enabled = !busy) { Text(tr["refresh"], maxLines = 1) }
                OutlinedButton({ importer.launch(arrayOf("text/*", "application/octet-stream", "application/json")) }, enabled = !busy) {
                    Text(tr["import_capture"], maxLines = 1)
                }
                OutlinedButton({ showDetails = !showDetails }, modifier = Modifier.weight(1f)) {
                    Text((if (showDetails) "▾ " else "▸ ") + tr["details_filters"], maxLines = 1, overflow = TextOverflow.Ellipsis)
                }
            }
        }
        item {
            Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.End) {
                OutlinedButton(
                    { listCollapsed = !listCollapsed },
                    contentPadding = PaddingValues(horizontal = 12.dp, vertical = 4.dp),
                    modifier = Modifier.height(34.dp)
                ) {
                    Text(
                        (if (listCollapsed) "▾ " else "▴ ") + tr[if (listCollapsed) "expand_list" else "collapse_list"],
                        fontSize = 12.sp,
                        maxLines = 1
                    )
                }
            }
        }
        if (busy) item { LinearProgressIndicator(Modifier.fillMaxWidth()) }
        if (feedback.isNotBlank()) item { Text(feedback, fontSize = 12.sp, color = AccentBlue) }
        if (library.optInt("offset")>0 || !library.isNull("next_offset")) item {
            val offset = library.optInt("offset")
            val next = library.optInt("next_offset",-1)
            Row(verticalAlignment=Alignment.CenterVertically,horizontalArrangement=Arrangement.spacedBy(8.dp)) {
                OutlinedButton({ loadPage((offset-200).coerceAtLeast(0)) },enabled=!busy && offset>0) { Text(tr["trace_previous_page"]) }
                Text("${offset+1}–${offset+captureList.size} / ${library.optInt("total")}",fontSize=12.sp)
                OutlinedButton({ loadPage(next) },enabled=!busy && next>=0) { Text(tr["trace_next_page"]) }
            }
        }

        if (before != null || after != null) {
            item {
                Surface(color = CardSurface, shape = RoundedCornerShape(4.dp), border = BorderStroke(1.dp, CardBorder)) {
                    Row(Modifier.fillMaxWidth().padding(horizontal = 10.dp, vertical = 8.dp), horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                        Text("● ${tr["set_before"]}: ${displayLabel(before) ?: "—"}", fontSize = 12.sp, color = AccentBlue, modifier = Modifier.weight(1f), maxLines = 1, overflow = TextOverflow.Ellipsis)
                        Text("◆ ${tr["set_after"]}: ${displayLabel(after) ?: "—"}", fontSize = 12.sp, color = AccentAmber, modifier = Modifier.weight(1f), maxLines = 1, overflow = TextOverflow.Ellipsis)
                    }
                }
            }
        }

        if (captureList.isEmpty()) item { Text(tr["library_empty"], fontSize = 12.sp, color = MutedInk) }
        else if (!listCollapsed) {
            item {
                val boxHeight = if (captureList.size >= 3) 204.dp else (captureList.size * 102).dp
                Surface(
                    color = Color(0xff181c22),
                    shape = RoundedCornerShape(6.dp),
                    border = BorderStroke(1.dp, CardBorder),
                    modifier = Modifier.fillMaxWidth().height(boxHeight)
                ) {
                    LazyColumn(
                        Modifier.fillMaxSize().padding(6.dp),
                        verticalArrangement = Arrangement.spacedBy(6.dp)
                    ) {
                        items(captureList, key = { it.getString("id") }) { capture ->
                            val id = capture.getString("id")
                            val meta = capture.optJSONObject("metadata") ?: JSONObject()
                            val modMs = capture.optLong("modified_ms", 0L)
                            val stamp = if (modMs > 0L) SimpleDateFormat("MM-dd HH:mm", Locale.ROOT).format(Date(modMs)) else ""
                            val segs = capture.optInt("segments", 1)
                            val bytes = capture.optLong("bytes", 0L)
                            val sizeText = if (bytes >= 1024 * 1024) String.format(Locale.ROOT, "%.1f MB", bytes / 1048576.0) else "${(bytes + 512) / 1024} KB"
                            val segText = if (segs > 1) "$sizeText ($segs)" else sizeText
                            val isSelected = selected == id
                            val borderCol = when {
                                before == id -> AccentBlue
                                after == id -> AccentAmber
                                isSelected -> AccentBlue.copy(alpha = 0.7f)
                                else -> CardBorder
                            }
                            val title = buildString {
                                if (before == id) append("● ")
                                if (after == id) append("◆ ")
                                append(meta.optString("name").ifBlank { stamp.ifBlank { id.take(8) } })
                            }
                            Surface(color = CardSurface, shape = RoundedCornerShape(4.dp), border = BorderStroke(1.dp, borderCol)) {
                                Column(Modifier.fillMaxWidth().padding(horizontal = 10.dp, vertical = 6.dp)) {
                                    Text(title, color = AccentBlue, fontWeight = FontWeight.Medium, maxLines = 1, overflow = TextOverflow.Ellipsis)
                                    Text(listOf(stamp, meta.optString("target"), meta.optJSONArray("scenes")?.join(", ").orEmpty(), segText).filter { it.isNotBlank() }.joinToString(" · "), fontSize = 11.5.sp, color = MutedInk, maxLines = 1, overflow = TextOverflow.Ellipsis)
                                    Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(4.dp), verticalAlignment = Alignment.CenterVertically) {
                                        OutlinedButton({ selectAndAnalyze(id) }, enabled = !busy, shape = RoundedCornerShape(6.dp), border = BorderStroke(1.dp, CardBorder), colors = ButtonDefaults.outlinedButtonColors(containerColor = Color(0xff191c21), contentColor = AccentBlue), contentPadding = PaddingValues(horizontal = 8.dp, vertical = 2.dp), modifier = Modifier.height(30.dp)) { Text(tr["select"], fontSize = 12.sp) }
                                        OutlinedButton({
                                            before = id
                                            autoCompareIfReady(id, after)
                                        }, enabled = !busy, shape = RoundedCornerShape(6.dp), border = BorderStroke(1.dp, if (before == id) AccentBlue else CardBorder), colors = ButtonDefaults.outlinedButtonColors(containerColor = Color(0xff191c21), contentColor = if (before == id) AccentBlue else Color(0xffe1e5eb)), contentPadding = PaddingValues(horizontal = 8.dp, vertical = 2.dp), modifier = Modifier.height(30.dp)) {
                                            Text(tr[if (before == id) "before_selected" else "set_before"], fontSize = 12.sp)
                                        }
                                        OutlinedButton({
                                            after = id
                                            autoCompareIfReady(before, id)
                                        }, enabled = !busy, shape = RoundedCornerShape(6.dp), border = BorderStroke(1.dp, if (after == id) AccentBlue else CardBorder), colors = ButtonDefaults.outlinedButtonColors(containerColor = Color(0xff191c21), contentColor = if (after == id) AccentBlue else Color(0xffe1e5eb)), contentPadding = PaddingValues(horizontal = 8.dp, vertical = 2.dp), modifier = Modifier.height(30.dp)) {
                                            Text(tr[if (after == id) "after_selected" else "set_after"], fontSize = 12.sp)
                                        }
                                        Spacer(Modifier.weight(1f))
                                        OutlinedButton({ pendingDeleteId = id }, enabled = !busy, shape = RoundedCornerShape(6.dp), border = BorderStroke(1.dp, Color(0xffff6870).copy(alpha = 0.6f)), colors = ButtonDefaults.outlinedButtonColors(containerColor = Color(0xff191c21), contentColor = Color(0xffff6870)), contentPadding = PaddingValues(horizontal = 8.dp, vertical = 2.dp), modifier = Modifier.height(30.dp)) {
                                            Text(tr["delete_capture"], color = Color(0xffff6870), fontSize = 12.sp)
                                        }
                                    }
                                    if (showDetails) {
                                        OutlinedButton({ runs = if (id in runs) runs - id else (runs + id).take(16) }, shape = RoundedCornerShape(6.dp), border = BorderStroke(1.dp, CardBorder), colors = ButtonDefaults.outlinedButtonColors(containerColor = Color(0xff191c21)), contentPadding = PaddingValues(horizontal = 8.dp, vertical = 2.dp), modifier = Modifier.height(28.dp)) {
                                            Text(tr[if (id in runs) "remove_run" else "add_run"], fontSize = 11.sp)
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }

        if (showDetails) {
            item { Text(tr["analysis_profiles"], style = MaterialTheme.typography.titleMedium) }
            item { OutlinedTextField(profileName, { profileName = it }, label = { Text(tr["profile_name"]) }, singleLine = true, modifier = Modifier.fillMaxWidth()) }
            item { OutlinedTextField(fps, { fps = it }, label = { Text(tr["target_fps"]) }, singleLine = true, modifier = Modifier.fillMaxWidth()) }
            item { Text(tr["analysis_sources"], fontSize = 12.sp, color = MutedInk) }
            item {
                Row(horizontalArrangement = Arrangement.spacedBy(4.dp)) {
                    listOf("gfxinfo", "surfaceflinger_present", "android_frametimeline").forEach { source ->
                        val selectedSource = source in sources
                        FilterChip(
                            selectedSource,
                            { sources = if (selectedSource) sources - source else sources + source },
                            label = { Text(when (source) { "gfxinfo" -> "Gfx"; "surfaceflinger_present" -> "Present"; else -> "Timeline" }) },
                            shape = RoundedCornerShape(6.dp),
                            border = FilterChipDefaults.filterChipBorder(
                                enabled = true,
                                selected = selectedSource,
                                borderColor = CardBorder,
                                selectedBorderColor = AccentBlue,
                                borderWidth = 1.dp,
                                selectedBorderWidth = 1.dp
                            ),
                            colors = FilterChipDefaults.filterChipColors(
                                containerColor = Color(0xff191c21),
                                selectedContainerColor = AccentBlue.copy(alpha = 0.16f)
                            )
                        )
                    }
                }
            }
            item { Text(tr["source_filter_help"], fontSize = 12.sp, color = MutedInk) }
            item { OutlinedButton({ sources = emptySet() }, shape = RoundedCornerShape(6.dp), border = BorderStroke(1.dp, CardBorder), colors = ButtonDefaults.outlinedButtonColors(containerColor = Color(0xff191c21))) { Text(tr["all_frame_sources"]) } }
            item { OutlinedTextField(processFilter, { processFilter = it }, label = { Text(tr["analysis_process"]) }, singleLine = true, modifier = Modifier.fillMaxWidth()) }
            item { OutlinedTextField(streamFilter, { streamFilter = it }, label = { Text(tr["analysis_surface"]) }, singleLine = true, modifier = Modifier.fillMaxWidth()) }
            item { Text(tr["profile_collection"], fontSize = 12.sp, color = MutedInk) }
            listOf("cpu_total" to "cpu_total", "memory" to "memory", "frames" to "fps", "gpu" to "gpu_sensors", "battery" to "battery", "thermal" to "thermal", "detailed" to "detailed").forEach { (key, label) ->
                item {
                    Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.SpaceBetween, verticalAlignment = Alignment.CenterVertically) {
                        Text(tr[label])
                        Switch(key in collectionSources, { enabled -> collectionSources = if (enabled) collectionSources + key else collectionSources - key })
                    }
                }
            }
            item {
                Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
                    OutlinedButton({
                        runCatching {
                            val current = PreferenceStore(context).read()
                            PreferenceStore(context).save(
                                current.copy(
                                    cpu = "cpu_total" in collectionSources || "cpu_cores" in collectionSources,
                                    memory = "memory" in collectionSources,
                                    frames = "frames" in collectionSources || sources.isNotEmpty(),
                                    gpu = "gpu" in collectionSources,
                                    battery = "battery" in collectionSources,
                                    thermal = "thermal" in collectionSources,
                                    detailed = "detailed" in collectionSources
                                )
                            )
                            if (state.running) MonitorRuntime.action(context, RecordingService.CONFIGURE)
                        }.onSuccess { feedback = tr["profile_applied"] }.onFailure { feedback = it.message.orEmpty() }
                    }) { Text(tr["apply_profile_sources"]) }
                    Text(tr["profile_access_help"], fontSize = 12.sp, color = MutedInk)
                }
            }
            item {
                Row(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                    OutlinedButton({
                        run("save_profile", JSONObject().put("name", profileName).put("profile", JSONObject().put("name", profileName).put("target_fps", fps.toDoubleOrNull() ?: 60.0).put("selected_sources", JSONArray(collectionSources.toList())).put("analysis_options", options()))) {
                            feedback = tr["saved_export"]; refresh()
                        }
                    }, enabled = !busy) { Text(tr["save_profile"]) }
                    OutlinedButton({
                        run("load_profile", JSONObject().put("name", profileName)) {
                            val profile = it.getJSONObject("profile")
                            fps = profile.optDouble("target_fps", 60.0).toString()
                            val values = profile.optJSONArray("selected_sources") ?: JSONArray()
                            collectionSources = (0 until values.length()).map { idx -> values.getString(idx) }.toSet()
                            val opts = profile.optJSONObject("analysis_options") ?: JSONObject()
                            val providers = opts.optJSONArray("selected_sources") ?: JSONArray()
                            sources = (0 until providers.length()).map { idx -> providers.getString(idx) }.toSet()
                            processFilter = if (opts.isNull("process_id")) "" else opts.optString("process_id")
                            streamFilter = if (opts.isNull("stream_id")) "" else opts.optString("stream_id")
                            activeRegion = if (!opts.isNull("start_ms") && !opts.isNull("end_ms")) JSONObject().put("start_ms", opts.optDouble("start_ms")).put("end_ms", opts.optDouble("end_ms")) else null
                        }
                    }, enabled = !busy) { Text(tr["load_profile"]) }
                }
            }
            val profiles = library.optJSONArray("profiles") ?: JSONArray()
            if (profiles.length() > 0) item {
                Text("${tr["available_profiles"]}: " + (0 until profiles.length()).joinToString(", ") { profiles.optJSONObject(it)?.optString("name") ?: profiles.optString(it) }, fontSize = 12.sp, color = MutedInk)
            }
            if (selected != null) {
                item { Text(tr["session_details"], style = MaterialTheme.typography.titleMedium) }
                listOf("name" to "session_name", "target" to "target_package", "notes" to "session_notes", "hardware" to "condition_hardware", "os" to "condition_os", "driver" to "condition_driver", "power_mode" to "condition_power").forEach { (key, label) ->
                    item { OutlinedTextField(metadata.optString(key), { edit(key, it) }, label = { Text(tr[label]) }, singleLine = key != "notes", modifier = Modifier.fillMaxWidth()) }
                }
                item { OutlinedTextField(scenesText, { scenesText = it }, label = { Text(tr["session_scenes"]) }, modifier = Modifier.fillMaxWidth()) }
                item {
                    Button({
                        val next = JSONObject(metadata.toString()).put("scenes", JSONArray(scenesText.split(',').map { it.trim() }.filter { it.isNotEmpty() }))
                        run("save_metadata", JSONObject().put("id", selected).put("metadata", next).put("regions", regions)) { metadata = next; feedback = tr["saved_export"] }
                    }, enabled = !busy) { Text(tr["save_session"]) }
                }
                item { Text(tr["scene_regions"], style = MaterialTheme.typography.titleMedium); Text(tr["region_time_help"], fontSize = 12.sp, color = MutedInk) }
                item { OutlinedTextField(regionName, { regionName = it }, label = { Text(tr["region_name"]) }, modifier = Modifier.fillMaxWidth()) }
                item {
                    Row(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                        OutlinedTextField(regionStart, { regionStart = it }, label = { Text(tr["region_start"]) }, modifier = Modifier.weight(1f))
                        OutlinedTextField(regionEnd, { regionEnd = it }, label = { Text(tr["region_end"]) }, modifier = Modifier.weight(1f))
                    }
                }
                item {
                    OutlinedButton({
                        val start = regionStart.toDoubleOrNull()
                        val end = regionEnd.toDoubleOrNull()
                        if (start != null && end != null && start >= 0 && end > start && regionName.isNotBlank()) {
                            val next = JSONArray(regions.toString()).put(JSONObject().put("name", regionName).put("start_ms", start).put("end_ms", end))
                            run("save_regions", JSONObject().put("id", selected).put("regions", next)) { regions = next }
                        } else feedback = tr["invalid_region"]
                    }, enabled = !busy) { Text(tr["add_region"]) }
                }
                item { OutlinedButton({ activeRegion = null; selectAndAnalyze(selected!!) }, shape = RoundedCornerShape(6.dp), border = BorderStroke(1.dp, CardBorder), colors = ButtonDefaults.outlinedButtonColors(containerColor = Color(0xff191c21))) { Text(tr["entire_capture"]) } }
                items((0 until regions.length()).map { regions.getJSONObject(it) }) { region ->
                    Row(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                        OutlinedButton({ activeRegion = region; val sel = JSONObject().put("id", selected).put("options", options()); run("analyze", sel) { result = it; resultSelection = sel } }, shape = RoundedCornerShape(6.dp), border = BorderStroke(1.dp, if (activeRegion == region) AccentBlue else CardBorder), colors = ButtonDefaults.outlinedButtonColors(containerColor = Color(0xff191c21))) {
                            Text((if (activeRegion == region) "✓ " else "") + region.optString("name") + " · ${region.optDouble("start_ms")}–${region.optDouble("end_ms")} ms")
                        }
                        OutlinedButton({
                            val next = JSONArray()
                            for (i in 0 until regions.length()) if (regions.getJSONObject(i) != region) next.put(regions.getJSONObject(i))
                            run("save_regions", JSONObject().put("id", selected).put("regions", next)) { regions = next; activeRegion = null }
                        }, shape = RoundedCornerShape(6.dp), border = BorderStroke(1.dp, CardBorder), colors = ButtonDefaults.outlinedButtonColors(containerColor = Color(0xff191c21))) { Text("×") }
                    }
                }
            }
            item { Text("${tr["repeated_runs"]}: ${runs.size}/16", style = MaterialTheme.typography.titleMedium); Text(tr["run_spread_help"], fontSize = 12.sp, color = MutedInk) }
            item {
                Button({
                    run("summarize", JSONObject().put("ids", JSONArray(runs)).put("options", options())) {
                        result = it
                        resultSelection = JSONObject().put("ids", JSONArray(runs)).put("options", options())
                    }
                }, enabled = !busy && runs.size >= 2) { Text(tr["show_run_spread"]) }
            }
        }

        result?.let { data ->
            data.optJSONObject("verdict")?.let { verdict ->
                val summary = verdict.optString("summary_eli5")
                if (summary.isNotBlank()) {
                    item {
                        Surface(
                            color = CardSurface,
                            shape = RoundedCornerShape(10.dp),
                            border = BorderStroke(1.dp, AccentAmber),
                            modifier = Modifier.fillMaxWidth()
                        ) {
                            Column(Modifier.padding(12.dp), verticalArrangement = Arrangement.spacedBy(4.dp)) {
                                Text("Verdict", color = AccentAmber, fontWeight = FontWeight.SemiBold, fontSize = 13.sp)
                                Text(summary, color = Color.White, fontSize = 13.sp)
                                val topHyp = verdict.optJSONArray("hypotheses")?.optJSONObject(0)
                                val action = topHyp?.optJSONArray("actions")?.optString(0).orEmpty()
                                if (action.isNotBlank()) {
                                    Text(action, color = MutedInk, fontSize = 12.sp)
                                }
                            }
                        }
                    }
                }
            }
            if (data.has("before")) item { ComparisonTable(data, tr) }
            item { AnalysisCharts(data, tr) }
            val md = data.optString("markdown")
            if (md.isNotBlank()) {
                item {
                    Text(tr["analysis_evidence"], style = MaterialTheme.typography.titleMedium)
                    MarkdownBlock(md)
                }
            }
            item {
                Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    OutlinedButton({ saveMarkdown.launch("capture-analysis.md") }) { Text("Markdown") }
                    OutlinedButton({ savePng.launch("capture-analysis.png") }, enabled = !resultSelection.has("ids")) { Text("PNG") }
                }
            }
        }

        item {
            val latest = state.snapshot.optJSONObject("latest")?.optJSONObject("metrics") ?: JSONObject()
            val cpuStr = latest.optDouble("own_cpu_pct").takeIf { it.isFinite() }?.let { String.format(Locale.ROOT, "%.1f%%", it) } ?: "—"
            val memStr = latest.optDouble("own_memory_bytes").takeIf { it.isFinite() }?.let { String.format(Locale.ROOT, "%.1f MB", it / 1048576.0) } ?: "—"
            val writer = state.snapshot.optJSONObject("writer")
            val writerErr = writer?.optString("error").orEmpty().takeIf { it.isNotBlank() && it != "null" }
            val writerText = when {
                writer == null -> "—"
                writerErr != null -> writerErr
                else -> tr["active"]
            }
            Surface(color = CardSurface, shape = RoundedCornerShape(4.dp), border = BorderStroke(1.dp, CardBorder)) {
                Text(
                    "${tr["recorder_health"]}: CPU $cpuStr · RAM $memStr · ${tr["writer_status"]}: $writerText",
                    fontSize = 11.sp,
                    color = if (writerErr != null) Color(0xffff6870) else MutedInk,
                    modifier = Modifier.fillMaxWidth().padding(horizontal = 10.dp, vertical = 8.dp)
                )
            }
        }
    }

    pendingDeleteId?.let { deleteId ->
        AlertDialog(
            onDismissRequest = { pendingDeleteId = null },
            title = { Text(tr["delete_confirm_title"]) },
            text = { Text(tr["delete_confirm_body"]) },
            confirmButton = {
                TextButton({
                    pendingDeleteId = null
                    run("delete", JSONObject().put("id", deleteId).put("query", query)) {
                        library = it
                        if (selected == deleteId) { selected = null; activeRegion = null; result = null }
                        if (before == deleteId) before = null
                        if (after == deleteId) after = null
                        runs = runs - deleteId
                        feedback = tr["deleted_capture"]
                    }
                }) { Text(tr["delete_capture"], color = Color(0xffff6870)) }
            },
            dismissButton = { TextButton({ pendingDeleteId = null }) { Text(tr["cancel"]) } }
        )
    }
}

@Composable internal fun MarkdownBlock(markdown: String) {
    val lines = remember(markdown) { markdown.lines() }
    Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
        var i = 0
        while (i < lines.size) {
            val line = lines[i].trim()
            if (line.isEmpty()) { i++; continue }
            if (line.startsWith("|") && i + 1 < lines.size && lines[i + 1].trim().matches(Regex("^\\|?\\s*:?-+:?\\s*(\\|\\s*:?-+:?\\s*)+\\|?$"))) {
                val headers = line.trim('|').split('|').map { it.trim() }
                val rows = mutableListOf<List<String>>()
                i += 2
                while (i < lines.size && lines[i].trim().startsWith("|")) {
                    rows.add(lines[i].trim().trim('|').split('|').map { it.trim() })
                    i++
                }
                Surface(color = CardSurface, shape = RoundedCornerShape(4.dp), border = BorderStroke(1.dp, CardBorder)) {
                    Column(Modifier.fillMaxWidth().padding(8.dp), verticalArrangement = Arrangement.spacedBy(4.dp)) {
                        Row(Modifier.fillMaxWidth()) {
                            headers.forEachIndexed { idx, h ->
                                Text(h, Modifier.weight(if (idx == 0) 1.4f else 1f), fontSize = 11.sp, fontWeight = FontWeight.SemiBold, color = MutedInk)
                            }
                        }
                        HorizontalDivider(color = CardBorder)
                        rows.forEach { row ->
                            Row(Modifier.fillMaxWidth()) {
                                headers.indices.forEach { idx ->
                                    Text(row.getOrElse(idx) { "" }, Modifier.weight(if (idx == 0) 1.4f else 1f), fontSize = 11.sp, color = Color(0xffe1e5eb))
                                }
                            }
                        }
                    }
                }
                continue
            }
            when {
                line.startsWith("#") -> {
                    val heading = line.trimStart('#').trim()
                    Text(heading, fontSize = 13.sp, fontWeight = FontWeight.SemiBold, color = AccentBlue, modifier = Modifier.padding(top = 4.dp))
                }
                line.startsWith("- ") || line.startsWith("* ") -> {
                    SelectionContainer {
                        Text(formatInlineMarkdown("• " + line.drop(2).trim()), fontSize = 12.sp, color = Color(0xffe1e5eb))
                    }
                }
                else -> {
                    SelectionContainer {
                        Text(formatInlineMarkdown(line), fontSize = 12.sp, color = MutedInk)
                    }
                }
            }
            i++
        }
    }
}

private fun formatInlineMarkdown(text: String) = buildAnnotatedString {
    var idx = 0
    while (idx < text.length) {
        val start = text.indexOf("**", idx)
        if (start < 0) {
            append(text.substring(idx))
            break
        }
        append(text.substring(idx, start))
        val end = text.indexOf("**", start + 2)
        if (end < 0) {
            append(text.substring(start))
            break
        }
        withStyle(SpanStyle(fontWeight = FontWeight.SemiBold, color = Color(0xffe1e5eb))) {
            append(text.substring(start + 2, end))
        }
        idx = end + 2
    }
}

@Composable private fun ComparisonTable(data: JSONObject, tr: Translations) {
    val metrics = data.optJSONObject("result")?.optJSONObject("metrics") ?: return
    val keys = metrics.keys().asSequence().toList()
    if (keys.isEmpty()) return
    val higherIsBetter = setOf("fps", "low_1pct_fps", "low_01pct_fps")
    Surface(color = CardSurface, shape = RoundedCornerShape(4.dp), border = BorderStroke(1.dp, CardBorder)) {
        Column(Modifier.fillMaxWidth().padding(10.dp), verticalArrangement = Arrangement.spacedBy(4.dp)) {
            Text(tr["comparison_table"], style = MaterialTheme.typography.titleMedium)
            Row(Modifier.fillMaxWidth()) {
                Text("", Modifier.weight(1.4f), fontSize = 11.sp)
                Text(tr["set_before"], Modifier.weight(1f), fontSize = 11.sp, color = AccentBlue, fontWeight = FontWeight.SemiBold)
                Text(tr["set_after"], Modifier.weight(1f), fontSize = 11.sp, color = AccentAmber, fontWeight = FontWeight.SemiBold)
                Text(tr["comparison_delta"], Modifier.weight(1f), fontSize = 11.sp, color = MutedInk, fontWeight = FontWeight.SemiBold)
            }
            HorizontalDivider(color = CardBorder)
            keys.forEach { key ->
                val row = metrics.optJSONObject(key) ?: return@forEach
                val before = if (row.isNull("before")) null else row.optDouble("before")
                val after = if (row.isNull("after")) null else row.optDouble("after")
                val delta = if (row.isNull("absolute_change")) null else row.optDouble("absolute_change")
                val good = when {
                    delta == null || !delta.isFinite() || delta == 0.0 -> null
                    key in higherIsBetter -> delta > 0.0
                    else -> delta < 0.0
                }
                val deltaColor = when (good) {
                    true -> Color(0xff72bc96)
                    false -> Color(0xffff6870)
                    null -> MutedInk
                }
                val fmt = { v: Double? -> v?.takeIf { it.isFinite() }?.let { String.format(Locale.ROOT, "%.2f", it) } ?: "—" }
                val deltaStr = delta?.takeIf { it.isFinite() }?.let { String.format(Locale.ROOT, "%+.2f", it) } ?: "—"
                Row(Modifier.fillMaxWidth()) {
                    Text(key, Modifier.weight(1.4f), fontSize = 11.sp)
                    Text(fmt(before), Modifier.weight(1f), fontSize = 11.sp, color = AccentBlue)
                    Text(fmt(after), Modifier.weight(1f), fontSize = 11.sp, color = AccentAmber)
                    Text(deltaStr, Modifier.weight(1f), fontSize = 11.sp, color = deltaColor)
                }
            }
        }
    }
}

@Composable private fun TimelineMetricOverlay(title: String, unit: String, reports: List<Pair<String, JSONObject?>>, metric: String) {
    val curves = reports.mapIndexed { idx, (_, report) ->
        val tl = report?.optJSONArray("timeline") ?: JSONArray()
        val pts = mutableListOf<Triple<Double, Double, Boolean>>()
        for (i in 0 until tl.length()) {
            val pt = tl.getJSONObject(i)
            val m = pt.optJSONObject("metrics") ?: continue
            if (!m.has(metric) || m.isNull(metric)) continue
            val v = m.optDouble(metric)
            val t = pt.optDouble("timestamp_ms") / 1000.0
            if (v.isFinite() && t.isFinite()) pts += Triple(t, v, !pt.isNull("gap_before_ms"))
        }
        idx to pts
    }
    val all = curves.flatMap { it.second }
    if (all.isEmpty()) return
    val maxX = all.maxOf { it.first }.coerceAtLeast(1.0)
    val maxY = all.maxOf { it.second }.coerceAtLeast(1.0) * 1.1
    Column {
        Text("$title · 0–${String.format(Locale.ROOT, "%.1f", maxY)}$unit", fontSize = 12.sp)
        Canvas(Modifier.fillMaxWidth().height(110.dp)) {
            curves.forEach { (idx, pts) ->
                if (pts.isEmpty()) return@forEach
                val path = Path()
                var started = false
                pts.forEach { (t, v, gap) ->
                    val x = (t / maxX * size.width).toFloat()
                    val y = (size.height * (1.0 - v / maxY)).toFloat().coerceIn(0f, size.height)
                    if (gap) started = false
                    if (!started) { path.moveTo(x, y); started = true } else path.lineTo(x, y)
                }
                drawPath(path, if (idx == 0) AccentBlue else AccentAmber, style = Stroke(2f))
            }
        }
    }
}

@Composable private fun AnalysisCharts(data: JSONObject, tr: Translations) {
    val reports = if (data.has("before")) listOf(tr["set_before"] to data.optJSONObject("before"), tr["set_after"] to data.optJSONObject("after")) else listOf("" to data.optJSONObject("result"))
    Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
        reports.forEach { (label, report) ->
            val series = report?.optJSONArray("series") ?: JSONArray()
            for (index in 0 until minOf(series.length(), 8)) {
                val frame = series.getJSONObject(index)
                val points = frame.optJSONArray("points") ?: JSONArray()
                val stats = frame.optJSONObject("statistics") ?: JSONObject()
                Text(listOf(label, frame.optString("source"), frame.optString("kind"), "PID ${frame.opt("process_id") ?: "—"}").filter { it.isNotBlank() }.joinToString(" · "), fontSize = 12.sp)
                frame.optString("stream_id").takeIf { it.isNotBlank() && it != "null" }?.let { Text(it, fontSize = 11.sp, color = MutedInk) }
                if (points.length() > 0) {
                    val values = (0 until points.length()).map { points.getJSONObject(it) }
                    val first = values.first().optDouble("timestamp_ms")
                    val last = values.last().optDouble("timestamp_ms")
                    val max = values.maxOf { it.optDouble("duration_ms", 0.0) }.coerceAtLeast(stats.optDouble("budget_ms", 1.0)) * 1.1
                    Text("${tr["frame_time"]} · 0–${"%.1f".format(Locale.ROOT, max)} ms · ${"%.2f".format(Locale.ROOT, (last - first) / 1000)} s", fontSize = 11.sp)
                    Canvas(Modifier.fillMaxWidth().height(150.dp)) {
                        val span = (last - first).coerceAtLeast(1.0)
                        val path = Path()
                        var started = false
                        val budget = stats.optDouble("budget_ms", 0.0)
                        drawLine(AccentAmber, Offset(0f, (size.height * (1 - budget / max)).toFloat()), Offset(size.width, (size.height * (1 - budget / max)).toFloat()), 1f)
                        values.forEach { point ->
                            val x = ((point.optDouble("timestamp_ms") - first) / span * size.width).toFloat()
                            val y = (size.height * (1 - point.optDouble("duration_ms") / max)).toFloat()
                            if (!point.isNull("gap_before_ms")) started = false
                            if (!started) { path.moveTo(x, y); started = true } else path.lineTo(x, y)
                        }
                        drawPath(path, AccentBlue, style = Stroke(2f))
                    }
                    Text("${tr["frame_budget_line"]}: ${stats.optDouble("budget_ms")} ms", fontSize = 11.sp, color = MutedInk)
                    val bins = stats.optJSONArray("histogram") ?: JSONArray()
                    if (bins.length() > 0) {
                        Text(tr["frame_histogram"], fontSize = 12.sp)
                        val highest = (0 until bins.length()).maxOf { bins.getJSONObject(it).optInt("count") }.coerceAtLeast(1)
                        Canvas(Modifier.fillMaxWidth().height(70.dp)) {
                            val width = size.width / bins.length()
                            for (bin in 0 until bins.length()) {
                                val height = size.height * bins.getJSONObject(bin).optInt("count") / highest
                                drawRect(AccentBlue, Offset(bin * width, size.height - height), androidx.compose.ui.geometry.Size((width - 2f).coerceAtLeast(1f), height))
                            }
                        }
                        Text((0 until bins.length()).joinToString(" · ") {
                            val bin = bins.getJSONObject(it)
                            "${bin.optDouble("lower_ms")}–${if (bin.isNull("upper_ms")) "∞" else bin.optDouble("upper_ms")}: ${bin.optInt("count")}"
                        }, fontSize = 10.sp, color = MutedInk)
                    }
                } else Text(tr["no_recorded_frames"], fontSize = 12.sp, color = MutedInk)
            }
        }
        TimelineMetricOverlay(tr["cpu_memory_chart"], "%", reports, "cpu_pct")
        TimelineMetricOverlay(tr["memory"], "%", reports, "ram_used_pct")
        TimelineMetricOverlay(tr["thermal_battery_chart"], " °C", reports, "battery_temperature_c")
    }
}
