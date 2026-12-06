package io.github.flochiii.stutterwatch

import android.annotation.SuppressLint
import android.content.Context
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.Paint
import android.graphics.PixelFormat
import android.graphics.Typeface
import android.graphics.drawable.GradientDrawable
import android.view.Gravity
import android.view.MotionEvent
import android.view.View
import android.view.WindowManager
import android.widget.LinearLayout
import android.widget.TextView
import org.json.JSONArray
import java.util.Locale
import kotlin.math.roundToInt

class Overlay(private val context: Context) : AutoCloseable {
    private val windowManager = context.getSystemService(WindowManager::class.java)
    private var container: LinearLayout? = null
    private var headerText: TextView? = null
    private var bodyText: TextView? = null
    private var graphView: FrametimeGraphView? = null
    private var layoutParams: WindowManager.LayoutParams? = null
    private var lastLocked: Boolean? = null
    private val frameHistory = ArrayDeque<Float>(90)
    private var lastSampleTs: Long = -1L

    @SuppressLint("ClickableViewAccessibility")
    fun update(prefs: Preferences, state: ViewState) {
        if (!prefs.overlay || !state.running || !android.provider.Settings.canDrawOverlays(context)) {
            close()
            return
        }
        val points = state.snapshot.optJSONArray("points")
        val latest = points?.let { if (it.length() > 0) it.optJSONObject(it.length() - 1) else null }
        val metrics = latest?.optJSONObject("metrics")
        val ts = latest?.optLong("timestamp_ms", -1L) ?: -1L
        val fps = metrics?.optDouble("fps")?.takeIf { !it.isNaN() }
        val frameMs = metrics?.optDouble("frame_duration_ms")?.takeIf { !it.isNaN() }
            ?: metrics?.optDouble("frame_ms")?.takeIf { !it.isNaN() }
        if (ts > 0L && ts != lastSampleTs) {
            lastSampleTs = ts
            val sampleFt = frameMs?.toFloat() ?: fps?.takeIf { it > 0.0 }?.let { (1000.0 / it).toFloat() }
            if (sampleFt != null && sampleFt.isFinite() && sampleFt > 0f) {
                if (frameHistory.size >= 90) frameHistory.removeFirst()
                frameHistory.addLast(sampleFt)
            }
        }

        val cpu = latest?.optDouble("cpu")?.takeIf { !it.isNaN() }
        val ram = latest?.optDouble("ram")?.takeIf { !it.isNaN() }
        val cpuFreq = metrics?.optDouble("cpu_frequency_mhz")?.takeIf { !it.isNaN() }
        val cpuHeadroom = metrics?.optDouble("cpu_headroom")?.takeIf { !it.isNaN() }
        val gpuHeadroom = metrics?.optDouble("gpu_headroom")?.takeIf { !it.isNaN() }
        val batPct = metrics?.optDouble("battery_pct")?.takeIf { !it.isNaN() }
        val batTemp = metrics?.optDouble("battery_temperature_c")?.takeIf { !it.isNaN() }
        val batPower = metrics?.optDouble("battery_power_w")?.takeIf { !it.isNaN() }

        val density = context.resources.displayMetrics.density
        val alpha = (prefs.overlayOpacity.coerceIn(25, 100) * 242 / 100)

        if (container == null || lastLocked != prefs.overlayLocked) {
            close()
            lastLocked = prefs.overlayLocked
            val root = LinearLayout(context).apply {
                orientation = LinearLayout.VERTICAL
                val padH = (8 * density).roundToInt()
                val padV = (5 * density).roundToInt()
                setPadding(padH, padV, padH, padV)
            }
            val header = TextView(context).apply {
                typeface = Typeface.MONOSPACE
                textSize = 11.5f
                setTextColor(Color.rgb(255, 168, 56))
            }
            val body = TextView(context).apply {
                typeface = Typeface.MONOSPACE
                textSize = 11f
                setTextColor(Color.rgb(232, 238, 246))
            }
            val graph = FrametimeGraphView(context).apply {
                val lp = LinearLayout.LayoutParams(
                    (176 * density).roundToInt(),
                    (36 * density).roundToInt()
                ).apply {
                    topMargin = (4 * density).roundToInt()
                }
                layoutParams = lp
            }
            root.addView(header)
            root.addView(body)
            root.addView(graph)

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
                            startX = params.x
                            startY = params.y
                            touchX = event.rawX
                            touchY = event.rawY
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
                headerText = header
                bodyText = body
                graphView = graph
                layoutParams = params
            }
        }

        val root = container ?: return
        root.background = GradientDrawable().apply {
            setColor(Color.argb(alpha, 12, 16, 22))
            setStroke((1 * density).roundToInt().coerceAtLeast(1), Color.argb(alpha, 54, 68, 90))
            cornerRadius = 4 * density
        }

        val params = layoutParams
        if (params != null && prefs.overlayLocked && (params.x != prefs.overlayX || params.y != prefs.overlayY)) {
            params.x = prefs.overlayX.coerceAtLeast(0)
            params.y = prefs.overlayY.coerceAtLeast(0)
            runCatching { windowManager.updateViewLayout(root, params) }
        }

        val headerParts = buildList {
            if (prefs.overlayFps) add("FPS ${fps?.let { String.format(Locale.ROOT, "%.0f", it) } ?: "—"}")
            if (prefs.overlayFrameMs) add("${frameMs?.let { String.format(Locale.ROOT, "%.1f", it) } ?: "—"}ms")
        }
        val metricParts = buildList {
            if (prefs.overlayCpu) add("CPU ${cpu?.let { String.format(Locale.ROOT, "%.0f%%", it) } ?: "—"}")
            if (prefs.overlayCpuFreq) add("${cpuFreq?.let { String.format(Locale.ROOT, "%.0f", it) } ?: "—"}MHz")
            if (prefs.overlayCpuHeadroom) add("CH ${cpuHeadroom?.let { String.format(Locale.ROOT, "%.0f%%", it) } ?: "—"}")
            if (prefs.overlayGpuHeadroom) add("GH ${gpuHeadroom?.let { String.format(Locale.ROOT, "%.0f%%", it) } ?: "—"}")
            if (prefs.overlayRam) add("RAM ${ram?.let { String.format(Locale.ROOT, "%.0f%%", it) } ?: "—"}")
            if (prefs.overlayBatteryPct) add("BAT ${batPct?.let { String.format(Locale.ROOT, "%.0f%%", it) } ?: "—"}")
            if (prefs.overlayBatteryTemp) add("${batTemp?.let { String.format(Locale.ROOT, "%.1f°C", it) } ?: "—"}")
            if (prefs.overlayBatteryPower) add("${batPower?.let { String.format(Locale.ROOT, "%.1fW", it) } ?: "—"}")
        }

        if (prefs.overlayCompact) {
            headerText?.visibility = View.VISIBLE
            headerText?.text = (headerParts + metricParts).joinToString(" · ").ifEmpty { "Stutter Watch" }
            bodyText?.visibility = View.GONE
            graphView?.visibility = View.GONE
        } else {
            headerText?.visibility = if (headerParts.isNotEmpty()) View.VISIBLE else View.GONE
            headerText?.text = headerParts.joinToString("  ")
            bodyText?.visibility = if (metricParts.isNotEmpty()) View.VISIBLE else View.GONE
            bodyText?.text = metricParts.chunked(2).joinToString("\n") { it.joinToString("  ") }
            graphView?.visibility = if (prefs.overlayGraph) View.VISIBLE else View.GONE
            if (prefs.overlayGraph) {
                graphView?.setSamples(frameHistory.toList())
            }
        }
    }

    override fun close() {
        container?.let { runCatching { windowManager.removeView(it) } }
        container = null
        headerText = null
        bodyText = null
        graphView = null
        layoutParams = null
        lastLocked = null
    }
}

private class FrametimeGraphView(context: Context) : View(context) {
    private var samples: List<Float> = emptyList()
    private val bgPaint = Paint().apply { color = Color.argb(180, 8, 11, 16) }
    private val linePaint = Paint().apply {
        color = Color.argb(130, 106, 158, 216)
        strokeWidth = 2f
    }
    private val greenPaint = Paint().apply { color = Color.rgb(86, 204, 132) }
    private val amberPaint = Paint().apply { color = Color.rgb(255, 168, 56) }
    private val redPaint = Paint().apply { color = Color.rgb(235, 92, 92) }

    fun setSamples(values: List<Float>) {
        samples = values
        invalidate()
    }

    override fun onDraw(canvas: Canvas) {
        super.onDraw(canvas)
        val w = width.toFloat()
        val h = height.toFloat()
        if (w <= 0f || h <= 0f) return
        canvas.drawRect(0f, 0f, w, h, bgPaint)
        val maxFt = (samples.maxOrNull() ?: 33.3f).coerceIn(33.3f, 80f)
        val budgetY = h - (16.67f / maxFt) * h
        canvas.drawLine(0f, budgetY, w, budgetY, linePaint)
        if (samples.isEmpty()) return
        val step = w / samples.size.coerceAtLeast(1)
        samples.forEachIndexed { idx, ft ->
            val frac = (ft / maxFt).coerceIn(0.05f, 1f)
            val x0 = idx * step
            val x1 = (x0 + (step - 1f).coerceAtLeast(1f)).coerceAtMost(w)
            val y0 = h - frac * (h - 2f)
            val paint = when {
                ft <= 16.7f -> greenPaint
                ft <= 33.3f -> amberPaint
                else -> redPaint
            }
            canvas.drawRect(x0, y0, x1, h, paint)
        }
    }
}
