package io.github.flochiii.stutterwatch

import android.annotation.SuppressLint
import android.content.Context
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.Paint
import android.graphics.Path
import android.graphics.PixelFormat
import android.graphics.Typeface
import android.graphics.drawable.GradientDrawable
import android.text.SpannableStringBuilder
import android.text.Spanned
import android.text.style.ForegroundColorSpan
import android.view.Gravity
import android.view.MotionEvent
import android.view.View
import android.view.WindowManager
import android.widget.LinearLayout
import android.widget.TextView
import org.json.JSONArray
import java.util.Locale
import kotlin.math.roundToInt

data class OverlayGraphSpec(
    val id: String,
    val style: String,
    val metrics: List<String>,
)

fun parseOverlayGraphs(jsonText: String): List<OverlayGraphSpec> {
    val arr = runCatching { JSONArray(jsonText) }.getOrNull() ?: return emptyList()
    return (0 until arr.length()).mapNotNull { i ->
        val obj = arr.optJSONObject(i) ?: return@mapNotNull null
        val id = obj.optString("id", "g${i + 1}")
        val style = obj.optString("style", "line")
        val metricsArr = obj.optJSONArray("metrics") ?: JSONArray()
        val metrics = (0 until metricsArr.length()).mapNotNull { j ->
            metricsArr.optString(j).takeIf { it.isNotBlank() }
        }
        OverlayGraphSpec(id, style, metrics)
    }
}

fun encodeOverlayGraphs(graphs: List<OverlayGraphSpec>): String {
    val arr = JSONArray()
    for (g in graphs) {
        arr.put(
            org.json.JSONObject()
                .put("id", g.id)
                .put("style", g.style)
                .put("metrics", JSONArray(g.metrics))
        )
    }
    return arr.toString()
}

class Overlay(private val context: Context) : AutoCloseable {
    private val windowManager = context.getSystemService(WindowManager::class.java)
    private var container: LinearLayout? = null
    private var textBlock: TextView? = null
    private var graphsContainer: LinearLayout? = null
    private var layoutParams: WindowManager.LayoutParams? = null
    private var lastLocked: Boolean? = null
    private val metricHistory = mutableMapOf<String, ArrayDeque<Float>>()
    private var lastSampleTs: Long = -1L

    private fun pushSample(key: String, value: Double?) {
        val v = value?.toFloat() ?: return
        if (!v.isFinite()) return
        val q = metricHistory.getOrPut(key) { ArrayDeque(180) }
        if (q.size >= 180) q.removeFirst()
        q.addLast(v)
    }

    @SuppressLint("ClickableViewAccessibility")
    fun update(prefs: Preferences, state: ViewState) {
        if (!prefs.overlay || !state.running || !android.provider.Settings.canDrawOverlays(context)) {
            close()
            return
        }
        val points = state.snapshot.optJSONArray("points")
        val latest = state.snapshot.optJSONObject("latest")
            ?: points?.let { if (it.length() > 0) it.optJSONObject(it.length() - 1) else null }
        val metrics = latest?.optJSONObject("metrics")
        val ts = latest?.optLong("ts", -1L)?.takeIf { it > 0L }
            ?: latest?.optLong("timestamp_ms", -1L)
            ?: -1L

        val fps = metrics?.optDouble("fps")?.takeIf { !it.isNaN() }
        val rawFrameMs = metrics?.optDouble("frame_duration_ms")?.takeIf { !it.isNaN() }
            ?: metrics?.optDouble("frame_ms")?.takeIf { !it.isNaN() }
        val frameMs = rawFrameMs ?: fps?.takeIf { it > 0.0 }?.let { 1000.0 / it }
        val cpu = latest?.optDouble("cpu")?.takeIf { !it.isNaN() }
        val ram = latest?.optDouble("ram")?.takeIf { !it.isNaN() }
        val cpuFreq = metrics?.optDouble("cpu_frequency_mhz")?.takeIf { !it.isNaN() }
        val cpuTemp = metrics?.optDouble("cpu_temperature_c")?.takeIf { !it.isNaN() }
        val cpuHeadroom = metrics?.optDouble("cpu_headroom")?.takeIf { !it.isNaN() }
        val gpuFreq = metrics?.optDouble("gpu_frequency_mhz")?.takeIf { !it.isNaN() }
        val gpuTemp = metrics?.optDouble("gpu_temperature_c")?.takeIf { !it.isNaN() }
        val gpuHeadroom = metrics?.optDouble("gpu_headroom")?.takeIf { !it.isNaN() }
        val batPct = metrics?.optDouble("battery_pct")?.takeIf { !it.isNaN() }
        val batTemp = metrics?.optDouble("battery_temperature_c")?.takeIf { !it.isNaN() }
        val batPower = metrics?.optDouble("battery_power_w")?.takeIf { !it.isNaN() }

        if (ts > 0L && ts != lastSampleTs) {
            lastSampleTs = ts
            pushSample("frametime_ms", frameMs)
            pushSample("fps", fps)
            pushSample("cpu_pct", cpu)
            pushSample("cpu_freq_mhz", cpuFreq)
            pushSample("cpu_temp_c", cpuTemp)
            pushSample("cpu_headroom", cpuHeadroom)
            pushSample("gpu_freq_mhz", gpuFreq)
            pushSample("gpu_temp_c", gpuTemp)
            pushSample("gpu_headroom", gpuHeadroom)
            pushSample("ram_pct", ram)
            pushSample("battery_pct", batPct)
            pushSample("battery_temp_c", batTemp)
            pushSample("battery_power_w", batPower)
        }

        val dm = context.resources.displayMetrics
        val density = dm.density
        val screenWidthDp = (dm.widthPixels / density).toInt()
        val scale = prefs.overlayScalePct.coerceIn(75, 160) / 100f
        val alpha = (prefs.overlayOpacity.coerceIn(0, 100) * 232 / 100)

        if (container == null || lastLocked != prefs.overlayLocked) {
            close()
            lastLocked = prefs.overlayLocked
            val root = LinearLayout(context).apply {
                orientation = LinearLayout.VERTICAL
                val padH = (6 * density).roundToInt()
                val padV = (4 * density).roundToInt()
                setPadding(padH, padV, padH, padV)
            }
            val tv = TextView(context).apply {
                typeface = Typeface.MONOSPACE
                setLineSpacing(0f, 1.05f)
            }
            val gBox = LinearLayout(context).apply {
                orientation = LinearLayout.VERTICAL
            }
            root.addView(tv)
            root.addView(gBox)

            val flags = WindowManager.LayoutParams.FLAG_NOT_FOCUSABLE or
                if (prefs.overlayLocked) WindowManager.LayoutParams.FLAG_NOT_TOUCHABLE else 0
            val params = WindowManager.LayoutParams(
                WindowManager.LayoutParams.WRAP_CONTENT,
                WindowManager.LayoutParams.WRAP_CONTENT,
                WindowManager.LayoutParams.TYPE_APPLICATION_OVERLAY,
                flags,
                PixelFormat.TRANSLUCENT
            ).apply {
                gravity = Gravity.TOP or Gravity.START
                x = prefs.overlayX.coerceAtLeast(0)
                y = prefs.overlayY.coerceAtLeast(0)
            }

            if (!prefs.overlayLocked) {
                var startX = 0
                var startY = 0
                var touchX = 0f
                var touchY = 0f
                root.setOnTouchListener { _, event ->
                    when (event.actionMasked) {
                        MotionEvent.ACTION_DOWN -> {
                            startX = params.x; startY = params.y
                            touchX = event.rawX; touchY = event.rawY
                            true
                        }
                        MotionEvent.ACTION_MOVE -> {
                            params.x = (startX + (event.rawX - touchX)).roundToInt().coerceAtLeast(0)
                            params.y = (startY + (event.rawY - touchY)).roundToInt().coerceAtLeast(0)
                            runCatching { windowManager.updateViewLayout(root, params) }
                            true
                        }
                        MotionEvent.ACTION_UP, MotionEvent.ACTION_CANCEL -> {
                            val store = PreferenceStore(context)
                            store.save(store.read().copy(overlayX = params.x, overlayY = params.y))
                            true
                        }
                        else -> false
                    }
                }
            }

            runCatching { windowManager.addView(root, params) }.onSuccess {
                container = root
                textBlock = tv
                graphsContainer = gBox
                layoutParams = params
            }.onFailure { e ->
                DiagnosticLog.error("Overlay", "Failed to add WindowManager overlay", e)
            }
        }

        val root = container ?: return
        root.background = GradientDrawable().apply {
            setColor(if (alpha == 0) Color.TRANSPARENT else Color.argb(alpha, 14, 17, 22))
            if (alpha > 20) setStroke((1 * density).roundToInt().coerceAtLeast(1), Color.argb(alpha, 54, 62, 74))
            cornerRadius = 2 * density
        }

        val params = layoutParams
        if (params != null && prefs.overlayLocked && (params.x != prefs.overlayX || params.y != prefs.overlayY)) {
            params.x = prefs.overlayX.coerceAtLeast(0)
            params.y = prefs.overlayY.coerceAtLeast(0)
            runCatching { windowManager.updateViewLayout(root, params) }
        }

        val labelCol = when (prefs.overlayAccent) {
            "severity" -> Color.rgb(183, 167, 156)
            "cyan" -> Color.rgb(118, 173, 255)
            "green" -> Color.rgb(114, 220, 150)
            "white" -> Color.WHITE
            else -> Color.rgb(255, 152, 40)
        }
        val valCol = Color.rgb(235, 229, 225)
        val tv = textBlock ?: return
        tv.textSize = 10.5f * scale
        if (prefs.overlayTextOutline) tv.setShadowLayer(2.2f, 1f, 1f, Color.BLACK)
        else tv.setShadowLayer(0f, 0f, 0f, Color.TRANSPARENT)

        val sb = SpannableStringBuilder()
        fun appendSpan(text: String, color: Int) {
            val start = sb.length
            sb.append(text)
            sb.setSpan(ForegroundColorSpan(color), start, sb.length, Spanned.SPAN_EXCLUSIVE_EXCLUSIVE)
        }
        fun appendLine(label: String, valueText: String, valueColor: Int = valCol) {
            if (sb.isNotEmpty()) sb.append("\n")
            appendSpan(label, labelCol)
            appendSpan(" ", valCol)
            appendSpan(valueText, valueColor)
        }

        val fpsParts = buildList {
            if (prefs.overlayFps) add(fps?.let { String.format(Locale.ROOT, "%.0f", it) } ?: "—")
            if (prefs.overlayFrameMs) add("${frameMs?.let { String.format(Locale.ROOT, "%.1f", it) } ?: "—"}ms")
        }
        val cpuParts = buildList {
            if (prefs.overlayCpu) add(cpu?.let { String.format(Locale.ROOT, "%.0f%%", it) } ?: "—%")
            if (prefs.overlayCpuFreq) add("${cpuFreq?.let { String.format(Locale.ROOT, "%.0f", it) } ?: "—"}MHz")
            if (prefs.overlayCpuTemp) add("${cpuTemp?.let { String.format(Locale.ROOT, "%.0f°C", it) } ?: "—°C"}")
            if (prefs.overlayCpuHeadroom) add("CH:${cpuHeadroom?.let { String.format(Locale.ROOT, "%.0f%%", it) } ?: "—"}")
        }
        val gpuParts = buildList {
            if (prefs.overlayGpuFreq) add("${gpuFreq?.let { String.format(Locale.ROOT, "%.0f", it) } ?: "—"}MHz")
            if (prefs.overlayGpuTemp) add("${gpuTemp?.let { String.format(Locale.ROOT, "%.0f°C", it) } ?: "—°C"}")
            if (prefs.overlayGpuHeadroom) add("GH:${gpuHeadroom?.let { String.format(Locale.ROOT, "%.0f%%", it) } ?: "—"}")
        }
        val batParts = buildList {
            if (prefs.overlayBatteryPct) add(batPct?.let { String.format(Locale.ROOT, "%.0f%%", it) } ?: "—%")
            if (prefs.overlayBatteryTemp) add(batTemp?.let { String.format(Locale.ROOT, "%.1f°C", it) } ?: "—°C")
            if (prefs.overlayBatteryPower) add(batPower?.let { String.format(Locale.ROOT, "%.1fW", it) } ?: "—W")
        }

        if (prefs.overlayCompact) {
            val inline = buildList {
                if (fpsParts.isNotEmpty()) add("FPS " + fpsParts.joinToString(" "))
                if (cpuParts.isNotEmpty()) add("CPU " + cpuParts.joinToString(" "))
                if (gpuParts.isNotEmpty()) add("GPU " + gpuParts.joinToString(" "))
                if (prefs.overlayRam) add("RAM ${ram?.let { String.format(Locale.ROOT, "%.0f%%", it) } ?: "—"}")
                if (batParts.isNotEmpty()) add("BAT " + batParts.joinToString(" "))
            }
            appendSpan(inline.joinToString("  ").ifEmpty { "Stutter Watch" }, valCol)
        } else {
            if (fpsParts.isNotEmpty()) {
                val fCol = if (prefs.overlayAccent == "severity" && fps != null) {
                    when {
                        fps < 30.0 -> Color.rgb(255, 88, 96)
                        fps < 60.0 -> Color.rgb(255, 200, 72)
                        else -> Color.rgb(114, 220, 150)
                    }
                } else valCol
                appendLine("FPS", fpsParts.joinToString("  "), fCol)
            }
            if (cpuParts.isNotEmpty()) appendLine("CPU", cpuParts.joinToString("  "))
            if (gpuParts.isNotEmpty()) appendLine("GPU", gpuParts.joinToString("  "))
            if (prefs.overlayRam) appendLine("RAM", ram?.let { String.format(Locale.ROOT, "%.0f%%", it) } ?: "—")
            if (batParts.isNotEmpty()) appendLine("BAT", batParts.joinToString("  "))
        }
        tv.visibility = if (sb.isNotEmpty()) View.VISIBLE else View.GONE
        tv.text = sb

        val gBox = graphsContainer ?: return
        val specs = if (prefs.overlayGraph) parseOverlayGraphs(prefs.overlayGraphsJson) else emptyList()
        if (specs.isEmpty()) {
            gBox.visibility = View.GONE
            gBox.removeAllViews()
        } else {
            gBox.visibility = View.VISIBLE
            val maxDp = (screenWidthDp * 0.72f).roundToInt().coerceAtLeast(120)
            val gwPx = (prefs.overlayGraphWidthDp.coerceIn(120, maxDp) * density * scale).roundToInt()
            val ghPx = ((if (prefs.overlayCompact) 26 else 40) * density * scale).roundToInt()
            gBox.orientation = if (prefs.overlayCompact) LinearLayout.HORIZONTAL else LinearLayout.VERTICAL
            while (gBox.childCount < specs.size) {
                gBox.addView(TelemetryGraphView(context))
            }
            while (gBox.childCount > specs.size) {
                gBox.removeViewAt(gBox.childCount - 1)
            }
            val eachW = if (prefs.overlayCompact) (gwPx / specs.size.coerceAtLeast(1)).coerceAtLeast(48) else gwPx
            specs.forEachIndexed { idx, spec ->
                val gv = gBox.getChildAt(idx) as TelemetryGraphView
                val lp = LinearLayout.LayoutParams(eachW, ghPx).apply {
                    if (prefs.overlayCompact) {
                        if (idx > 0) marginStart = (4 * density).roundToInt()
                    } else {
                        topMargin = (3 * density).roundToInt()
                    }
                }
                gv.layoutParams = lp
                val seriesMap = spec.metrics.associateWith { m -> metricHistory[m]?.toList().orEmpty() }
                gv.setData(spec, seriesMap, !prefs.overlayCompact, prefs.overlayTextOutline)
            }
        }
    }

    override fun close() {
        container?.let { runCatching { windowManager.removeView(it) } }
        container = null
        textBlock = null
        graphsContainer = null
        layoutParams = null
        lastLocked = null
    }
}

private class TelemetryGraphView(context: Context) : View(context) {
    private var spec: OverlayGraphSpec = OverlayGraphSpec("g1", "line", emptyList())
    private var series: Map<String, List<Float>> = emptyMap()
    private var showLabels: Boolean = true
    private var outline: Boolean = true

    private val borderPaint = Paint().apply {
        color = Color.rgb(54, 62, 74)
        style = Paint.Style.STROKE
        strokeWidth = 1.5f
    }
    private val ref60Paint = Paint().apply {
        color = Color.argb(120, 118, 173, 255)
        strokeWidth = 1.5f
    }
    private val ref30Paint = Paint().apply {
        color = Color.argb(120, 255, 200, 72)
        strokeWidth = 1.5f
    }
    private val labelPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        color = Color.rgb(183, 167, 156)
        typeface = Typeface.MONOSPACE
        textSize = 22f
    }
    private val valPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        color = Color.rgb(235, 229, 225)
        typeface = Typeface.MONOSPACE
        textSize = 22f
        textAlign = Paint.Align.RIGHT
    }
    private val seriesColors = intArrayOf(
        Color.rgb(255, 152, 40),
        Color.rgb(118, 173, 255),
        Color.rgb(114, 220, 150),
        Color.rgb(255, 200, 72),
        Color.rgb(255, 88, 96),
        Color.WHITE
    )

    fun setData(spec: OverlayGraphSpec, series: Map<String, List<Float>>, showLabels: Boolean, outline: Boolean) {
        this.spec = spec
        this.series = series
        this.showLabels = showLabels
        this.outline = outline
        invalidate()
    }

    override fun onDraw(canvas: Canvas) {
        super.onDraw(canvas)
        val w = width.toFloat()
        val h = height.toFloat()
        if (w <= 2f || h <= 2f) return
        canvas.drawRect(0.5f, 0.5f, w - 0.5f, h - 0.5f, borderPaint)

        var minV = Float.MAX_VALUE
        var maxV = -Float.MAX_VALUE
        for (vals in series.values) {
            for (v in vals) {
                if (v < minV) minV = v
                if (v > maxV) maxV = v
            }
        }
        if (minV > maxV) {
            minV = 0f; maxV = 100f
        }
        val isPctOnly = spec.metrics.isNotEmpty() && spec.metrics.all {
            it in setOf("cpu_pct", "ram_pct", "battery_pct", "cpu_headroom", "gpu_headroom")
        }
        val lo = if (isPctOnly) 0f else minOf(minV * 0.9f, 0f)
        val hi = if (isPctOnly) 100f else maxOf(maxV * 1.1f, lo + 10f)
        val span = (hi - lo).coerceAtLeast(1f)

        if ("frametime_ms" in spec.metrics) {
            if (16.67f <= hi) {
                val y = h - ((16.67f - lo) / span).coerceIn(0f, 1f) * (h - 2f)
                canvas.drawLine(1f, y, w - 1f, y, ref60Paint)
            }
            if (33.3f <= hi) {
                val y = h - ((33.3f - lo) / span).coerceIn(0f, 1f) * (h - 2f)
                canvas.drawLine(1f, y, w - 1f, y, ref30Paint)
            }
        } else if ("fps" in spec.metrics && 60f <= hi) {
            val y = h - ((60f - lo) / span).coerceIn(0f, 1f) * (h - 2f)
            canvas.drawLine(1f, y, w - 1f, y, ref60Paint)
        }

        val linePaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
            style = Paint.Style.STROKE
            strokeWidth = 2.2f
        }
        val fillPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
            style = Paint.Style.FILL
        }

        spec.metrics.forEachIndexed { idx, m ->
            val vals = series[m].orEmpty()
            if (vals.isEmpty()) return@forEachIndexed
            val col = seriesColors[idx % seriesColors.size]
            linePaint.color = col
            fillPaint.color = Color.argb(64, Color.red(col), Color.green(col), Color.blue(col))
            val n = vals.size
            val path = Path()
            val area = Path()
            vals.forEachIndexed { i, v ->
                val x = if (n <= 1) w - 2f else 1f + (i.toFloat() / (n - 1)) * (w - 2f)
                val norm = ((v - lo) / span).coerceIn(0.02f, 1f)
                val y = h - 1f - norm * (h - 2f)
                if (spec.style == "bars") {
                    canvas.drawLine(x, y, x, h - 1f, linePaint)
                } else {
                    if (i == 0) {
                        path.moveTo(x, y)
                        area.moveTo(x, h - 1f)
                        area.lineTo(x, y)
                    } else {
                        path.lineTo(x, y)
                        area.lineTo(x, y)
                    }
                }
            }
            if (spec.style != "bars") {
                if (spec.style == "area") {
                    val lastX = if (n <= 1) w - 2f else w - 1f
                    area.lineTo(lastX, h - 1f)
                    area.close()
                    canvas.drawPath(area, fillPaint)
                }
                canvas.drawPath(path, linePaint)
            }
        }

        if (showLabels) {
            val density = context.resources.displayMetrics.density
            labelPaint.textSize = 7.5f * density
            valPaint.textSize = 7.5f * density
            if (outline) {
                labelPaint.setShadowLayer(2f, 1f, 1f, Color.BLACK)
                valPaint.setShadowLayer(2f, 1f, 1f, Color.BLACK)
            }
            val firstVal = spec.metrics.firstOrNull()?.let { series[it]?.lastOrNull() }
            val valTxt = firstVal?.let { String.format(Locale.ROOT, "%.0f", it) }
            val valW = valTxt?.let { valPaint.measureText(it) + 6f * density } ?: 0f
            if (valTxt != null) {
                canvas.drawText(valTxt, w - 4f * density, 9f * density, valPaint)
            }
            val maxX = w - 4f * density - valW
            var lx = 4f * density
            if (spec.metrics.isEmpty()) {
                labelPaint.color = Color.rgb(183, 167, 156)
                canvas.drawText("—", lx, 9f * density, labelPaint)
            } else {
                spec.metrics.forEachIndexed { idx, m ->
                    if (idx > 0) {
                        labelPaint.color = Color.rgb(183, 167, 156)
                        val sw = labelPaint.measureText("+")
                        if (lx + sw + 4f * density > maxX) return@forEachIndexed
                        canvas.drawText("+", lx, 9f * density, labelPaint)
                        lx += sw
                    }
                    val lbl = shortLabel(m)
                    val lw = labelPaint.measureText(lbl)
                    if (lx + lw > maxX) {
                        labelPaint.color = Color.rgb(183, 167, 156)
                        if (lx + labelPaint.measureText("…") <= maxX) {
                            canvas.drawText("…", lx, 9f * density, labelPaint)
                        }
                        return
                    }
                    labelPaint.color = seriesColors[idx % seriesColors.size]
                    canvas.drawText(lbl, lx, 9f * density, labelPaint)
                    lx += lw
                }
            }
        }
    }

    private fun shortLabel(m: String): String = when (m) {
        "frametime_ms" -> "FT"
        "fps" -> "FPS"
        "cpu_pct" -> "CPU"
        "cpu_freq_mhz" -> "FREQ"
        "cpu_temp_c" -> "CTMP"
        "cpu_headroom" -> "CH"
        "gpu_freq_mhz" -> "GCLK"
        "gpu_temp_c" -> "GTMP"
        "gpu_headroom" -> "GH"
        "ram_pct" -> "RAM"
        "battery_pct" -> "BAT"
        "battery_temp_c" -> "BTMP"
        "battery_power_w" -> "BPWR"
        else -> m
    }
}
