package io.github.flochiii.stutterwatch

import android.graphics.Bitmap
import android.graphics.Paint
import android.graphics.RectF
import android.graphics.Typeface
import android.text.Layout
import android.text.StaticLayout
import android.text.TextPaint
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.nativeCanvas
import androidx.compose.ui.graphics.toArgb
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextDecoration
import androidx.compose.ui.text.withStyle
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import org.json.JSONArray
import org.json.JSONObject
import java.io.OutputStream
import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale
import java.util.TimeZone

internal val CardBg = Color(0xff191c21)
internal val CardPanel = Color(0xff242931)
internal val CardChartBg = Color(0xff1e232b)
internal val CardLine = Color(0xff3d4652)
internal val CardBlue = Color(0xff80b4ff)
internal val CardOrange = Color(0xffefb65c)
internal val CardInk = Color(0xffe1e5eb)
internal val CardMuted = Color(0xff9aa5b5)
internal val CardRed = Color(0xffff6870)
internal val CardGreen = Color(0xff5ed38b)

internal data class IncidentCardData(
    val id: String,
    val conclusion: String,
    val events: String,
    val suspectsLine: String,
    val hasSuspects: Boolean,
    val foreground: String,
    val peaks: String,
    val timestampUtc: String,
    val severity: String,
    val shareMarkdown: String,
) {
    fun accentColor(): Color = when (severity) {
        "critical" -> CardRed
        "warning" -> CardOrange
        else -> CardBlue
    }
}

internal fun parseIncidentCardData(detail: JSONObject, tr: Translations): IncidentCardData {
    val header = detail.optJSONObject("header")
    val analysis = detail.optJSONObject("analysis")
    val startMs = header?.optLong("start_ms") ?: 0L
    val utcFallback = if (startMs > 0L) {
        SimpleDateFormat("yyyy-MM-dd HH:mm:ss 'UTC'", Locale.ROOT).apply {
            timeZone = TimeZone.getTimeZone("UTC")
        }.format(Date(startMs))
    } else {
        "UTC"
    }
    return IncidentCardData(
        id = header?.optString("id").orEmpty().ifBlank { "capture" },
        conclusion = analysis?.optString("conclusion").orEmpty().ifBlank { tr["analysis_no_delay"] },
        events = analysis?.optString("events").orEmpty().ifBlank { "—" },
        suspectsLine = analysis?.optString("suspects_line").orEmpty().ifBlank { tr["analysis_no_suspects"] },
        hasSuspects = analysis?.optBoolean("has_suspects") == true,
        foreground = analysis?.optString("foreground").orEmpty(),
        peaks = analysis?.optString("peaks").orEmpty(),
        timestampUtc = analysis?.optString("timestamp_utc").orEmpty().ifBlank { utcFallback },
        severity = analysis?.optString("severity").orEmpty().ifBlank { "info" },
        shareMarkdown = analysis?.optString("share_markdown").orEmpty(),
    )
}

internal fun sanitizeIncidentId(rawId: String): String =
    rawId.filter { it.isLetterOrDigit() || it == '-' }.ifBlank { "capture" }

internal fun defaultPngFileName(detail: JSONObject): String =
    "stutter-watch-incident-${sanitizeIncidentId(detail.optJSONObject("header")?.optString("id").orEmpty())}.png"

private data class CardPlotSeries(val label: String, val color: Color, val getter: (JSONObject) -> Double?)

private data class CardPlotSpec(
    val title: String,
    val series: List<CardPlotSeries>,
    val fixedMax: Double?,
    val alertMask: Int,
)

internal data class NormalizedBand(val startX: Float, val endX: Float, val severe: Boolean)

internal data class NormalizedSegment(val x: Float, val y: Float, val connect: Boolean)

internal data class NormalizedSeries(val color: Color, val segments: List<NormalizedSegment>)

internal data class ChartModel(
    val empty: Boolean,
    val max: Double,
    val startLabel: String,
    val endLabel: String,
    val bands: List<NormalizedBand>,
    val series: List<NormalizedSeries>,
)

private fun incidentPlotSpecs(points: List<JSONObject>, tr: Translations): List<CardPlotSpec> {
    val cpuRam = CardPlotSpec(
        title = tr["graph_cpu"],
        series = listOf(
            CardPlotSeries("CPU", CardBlue) { it.optDouble("cpu").takeIf(Double::isFinite) },
            CardPlotSeries(tr["memory"], CardOrange) { it.optDouble("ram").takeIf(Double::isFinite) },
        ),
        fixedMax = 100.0,
        alertMask = 1 or 4,
    )
    val hasDur = points.any { it.optJSONObject("metrics")?.optDouble("frame_duration_ms")?.isFinite() == true }
    val hasFrameMs = points.any { it.optJSONObject("metrics")?.optDouble("frame_ms")?.isFinite() == true }
    val frameTime = when {
        hasDur -> CardPlotSpec(
            title = tr["frame_duration"],
            series = listOf(CardPlotSeries(tr["frame_duration"], CardOrange) {
                it.optJSONObject("metrics")?.optDouble("frame_duration_ms")?.takeIf(Double::isFinite)
            }),
            fixedMax = null,
            alertMask = 8,
        )
        hasFrameMs -> CardPlotSpec(
            title = tr["frame_time"],
            series = listOf(CardPlotSeries(tr["frame_time"], CardOrange) {
                it.optJSONObject("metrics")?.optDouble("frame_ms")?.takeIf(Double::isFinite)
            }),
            fixedMax = null,
            alertMask = 8,
        )
        else -> CardPlotSpec(
            title = tr["frame_time"],
            series = listOf(CardPlotSeries(tr["frame_time"], CardOrange) {
                it.optJSONObject("metrics")?.optDouble("frame_duration_ms")?.takeIf(Double::isFinite)
                    ?: it.optJSONObject("metrics")?.optDouble("frame_ms")?.takeIf(Double::isFinite)
            }),
            fixedMax = null,
            alertMask = 8,
        )
    }
    val fps = CardPlotSpec(
        title = tr["fps"],
        series = listOf(CardPlotSeries(tr["fps"], CardBlue) {
            it.optJSONObject("metrics")?.optDouble("fps")?.takeIf(Double::isFinite)
        }),
        fixedMax = null,
        alertMask = 8,
    )
    val hasTemp = points.any { it.optJSONObject("metrics")?.optDouble("battery_temperature_c")?.isFinite() == true }
    val device = if (hasTemp) {
        CardPlotSpec(
            title = tr["temperature"],
            series = listOf(CardPlotSeries(tr["battery_temperature"], CardOrange) {
                it.optJSONObject("metrics")?.optDouble("battery_temperature_c")?.takeIf(Double::isFinite)
            }),
            fixedMax = null,
            alertMask = 4096,
        )
    } else {
        CardPlotSpec(
            title = tr["battery"] + ", %",
            series = listOf(CardPlotSeries(tr["battery"], CardBlue) {
                it.optJSONObject("metrics")?.optDouble("battery_pct")?.takeIf(Double::isFinite)
            }),
            fixedMax = 100.0,
            alertMask = 0,
        )
    }
    return listOf(cpuRam, frameTime, fps, device)
}

private fun computeChartModel(points: List<JSONObject>, spec: CardPlotSpec): ChartModel {
    val values = points.flatMap { p -> spec.series.mapNotNull { it.getter(p) } }
    if (values.isEmpty()) {
        return ChartModel(true, 1.0, "", "", emptyList(), emptyList())
    }
    val max = spec.fixedMax ?: ((values.maxOrNull() ?: 1.0) * 1.12).coerceAtLeast(1.0)
    val end = points.lastOrNull()?.optLong("ts") ?: 0L
    val start = (end - 600_000L).coerceAtLeast(points.firstOrNull()?.optLong("ts") ?: end)
    val duration = (end - start).coerceAtLeast(1000L)

    val bands = mutableListOf<NormalizedBand>()
    var bandStart: Float? = null
    var bandEnd = 0f
    var bandTime = 0L
    var bandSevere = false
    fun flushBand() {
        bandStart?.let { bands += NormalizedBand(it, bandEnd, bandSevere) }
        bandStart = null
    }
    points.forEach { p ->
        val ts = p.optLong("ts")
        if (ts < start || ts > end || p.optInt("alerts") and spec.alertMask == 0) {
            flushBand()
            return@forEach
        }
        val nx = (ts - start).toFloat() / duration
        val severe = p.optInt("alerts") and spec.alertMask and (8 or 4 or 4096) != 0
        if (bandStart != null && (ts - bandTime !in 1..3000 || severe != bandSevere)) flushBand()
        if (bandStart == null) {
            bandStart = nx
            bandSevere = severe
        }
        bandEnd = nx
        bandTime = ts
    }
    flushBand()

    val normalizedSeries = spec.series.map { s ->
        val segments = mutableListOf<NormalizedSegment>()
        var hasLast = false
        var lastTime = 0L
        var session = ""
        points.forEach { p ->
            val now = p.optLong("ts")
            val sid = p.optJSONObject("metrics")?.optString("session_id").orEmpty()
            val v = s.getter(p)
            if (v == null || now < start || now > end) {
                hasLast = false
                return@forEach
            }
            val nx = ((now - start).toFloat() / duration).coerceIn(0f, 1f)
            val ny = 1f - (v / max).toFloat().coerceIn(0f, 1f)
            val connect = hasLast && now - lastTime in 1..3000 && sid == session
            segments += NormalizedSegment(nx, ny, connect)
            hasLast = true
            lastTime = now
            session = sid
        }
        NormalizedSeries(s.color, segments)
    }

    val fmt = SimpleDateFormat("HH:mm:ss", Locale.ROOT)
    return ChartModel(
        empty = false,
        max = max,
        startLabel = fmt.format(Date(start)),
        endLabel = fmt.format(Date(end)),
        bands = bands,
        series = normalizedSeries,
    )
}

@Composable
internal fun IncidentAnalysisBanner(
    card: IncidentCardData,
    tr: Translations,
    compact: Boolean = false,
) {
    val accent = card.accentColor()
    Row(
        modifier = Modifier
            .fillMaxWidth()
            .background(accent.copy(alpha = 0.14f), RoundedCornerShape(4.dp))
            .border(1.dp, accent.copy(alpha = 0.42f), RoundedCornerShape(4.dp))
            .height(IntrinsicSize.Min),
    ) {
        Box(
            modifier = Modifier
                .width(3.dp)
                .fillMaxHeight()
                .background(accent, RoundedCornerShape(topStart = 4.dp, bottomStart = 4.dp)),
        )
        Column(
            modifier = Modifier.padding(horizontal = 10.dp, vertical = if (compact) 7.dp else 9.dp),
            verticalArrangement = Arrangement.spacedBy(if (compact) 3.dp else 4.dp),
        ) {
            Text(
                text = card.conclusion,
                color = if (card.severity == "critical") CardRed else CardInk,
                fontSize = if (compact) 11.sp else 13.sp,
                fontWeight = FontWeight.Medium,
            )
            val eventLine = buildString {
                append(tr["analysis_events"]).append(": ").append(card.events)
                if (card.foreground.isNotBlank()) {
                    append("  ·  ").append(tr["analysis_foreground"]).append(": ").append(card.foreground)
                }
            }
            Text(
                text = eventLine,
                color = CardInk.copy(alpha = 0.88f),
                fontSize = if (compact) 10.sp else 12.sp,
            )
            Text(
                text = buildAnnotatedString {
                    withStyle(
                        SpanStyle(
                            fontWeight = FontWeight.Medium,
                            textDecoration = if (card.hasSuspects) TextDecoration.Underline else TextDecoration.None,
                            color = if (card.hasSuspects) CardBlue else CardInk,
                        )
                    ) {
                        append(tr["analysis_suspects"])
                        append(":")
                    }
                    append(" ")
                    append(card.suspectsLine)
                },
                color = CardInk,
                fontSize = if (compact) 10.sp else 12.sp,
            )
            if (card.peaks.isNotBlank()) {
                Text(
                    text = "${tr["analysis_peaks"]}: ${card.peaks}",
                    color = CardMuted,
                    fontSize = if (compact) 10.sp else 11.sp,
                )
            }
        }
    }
}

@Composable
internal fun IncidentCardPreviewDialog(
    detail: JSONObject,
    tr: Translations,
    onSaveAgain: () -> Unit,
    onDismiss: () -> Unit,
) {
    val card = remember(detail) { parseIncidentCardData(detail, tr) }
    val points = remember(detail) {
        val arr = detail.optJSONArray("points") ?: JSONArray()
        (0 until arr.length()).map { arr.getJSONObject(it) }
    }
    val plots = remember(points, tr) { incidentPlotSpecs(points, tr) }

    Dialog(
        onDismissRequest = onDismiss,
        properties = DialogProperties(usePlatformDefaultWidth = false),
    ) {
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .padding(horizontal = 12.dp, vertical = 16.dp)
                .verticalScroll(rememberScrollState()),
            horizontalAlignment = Alignment.CenterHorizontally,
        ) {
            Column(
                modifier = Modifier
                    .fillMaxWidth()
                    .background(CardBg, RoundedCornerShape(6.dp))
                    .border(1.dp, CardLine, RoundedCornerShape(6.dp))
                    .padding(12.dp),
                verticalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Text(
                        text = "Stutter Watch",
                        color = CardBlue,
                        fontSize = 13.sp,
                        fontWeight = FontWeight.SemiBold,
                    )
                    Spacer(Modifier.weight(1f))
                    Text(
                        text = card.timestampUtc,
                        color = CardMuted,
                        fontSize = 11.sp,
                    )
                }
                IncidentAnalysisBanner(card = card, tr = tr, compact = true)
                plots.chunked(2).forEach { rowPlots ->
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                    ) {
                        rowPlots.forEach { spec ->
                            CardMiniChart(spec = spec, points = points, tr = tr, modifier = Modifier.weight(1f))
                        }
                    }
                }
                Text(
                    text = "github.com/flochiii/stutter-watch",
                    color = CardMuted,
                    fontSize = 10.sp,
                )
            }
            Row(
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(top = 8.dp),
                horizontalArrangement = Arrangement.spacedBy(8.dp, Alignment.End),
            ) {
                OutlinedButton(
                    onClick = onDismiss,
                    shape = RoundedCornerShape(6.dp),
                    border = BorderStroke(1.dp, Color(0xff3d4652)),
                    colors = ButtonDefaults.outlinedButtonColors(
                        containerColor = Color(0xff191c21),
                        contentColor = CardInk,
                    ),
                ) {
                    Text(tr["close"], color = CardInk, fontSize = 12.sp)
                }
                OutlinedButton(
                    onClick = onSaveAgain,
                    shape = RoundedCornerShape(6.dp),
                    border = BorderStroke(1.dp, Color(0xff3d4652)),
                    colors = ButtonDefaults.outlinedButtonColors(
                        containerColor = CardPanel,
                        contentColor = CardInk,
                    ),
                ) {
                    Text(tr["save_png"], fontSize = 12.sp)
                }
            }
        }
    }
}

@Composable
private fun CardMiniChart(
    spec: CardPlotSpec,
    points: List<JSONObject>,
    tr: Translations,
    modifier: Modifier = Modifier,
) {
    val model = remember(points, spec) { computeChartModel(points, spec) }
    val labelPaint = remember { Paint(Paint.ANTI_ALIAS_FLAG).apply { color = CardMuted.toArgb() } }

    Column(
        modifier = modifier
            .background(CardChartBg, RoundedCornerShape(4.dp))
            .border(1.dp, CardLine, RoundedCornerShape(4.dp))
            .padding(6.dp),
        verticalArrangement = Arrangement.spacedBy(3.dp),
    ) {
        Text(text = spec.title, color = CardInk, fontSize = 10.sp, maxLines = 1)
        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            spec.series.forEach { s ->
                Text(text = "■ ${s.label}", color = s.color, fontSize = 9.sp, maxLines = 1)
            }
        }
        if (model.empty) {
            Box(Modifier.fillMaxWidth().height(92.dp), contentAlignment = Alignment.Center) {
                Text(tr["no_data"], color = CardMuted, fontSize = 9.sp)
            }
        } else {
            Canvas(Modifier.fillMaxWidth().height(92.dp)) {
                val leftPad = 24.dp.toPx()
                val topPad = 4.dp.toPx()
                val bottomPad = 14.dp.toPx()
                val plotW = (size.width - leftPad).coerceAtLeast(1f)
                val plotH = (size.height - topPad - bottomPad).coerceAtLeast(1f)
                labelPaint.textSize = 8.sp.toPx()

                for (i in 0..4) {
                    val y = topPad + plotH * i / 4f
                    drawLine(CardLine.copy(alpha = 0.55f), Offset(leftPad, y), Offset(size.width, y), 1f)
                    val tick = String.format(Locale.ROOT, "%.0f", model.max * (4 - i) / 4.0)
                    drawContext.canvas.nativeCanvas.drawText(tick, 0f, y + 3.dp.toPx(), labelPaint)
                }

                val bandMargin = 1.dp.toPx()
                model.bands.forEach { b ->
                    val x = (leftPad + b.startX * plotW - bandMargin).coerceAtLeast(leftPad)
                    val right = (leftPad + b.endX * plotW + bandMargin).coerceAtMost(size.width)
                    val color = if (b.severe) CardRed else CardOrange
                    drawRect(color.copy(alpha = 0.24f), Offset(x, topPad), Size((right - x).coerceAtLeast(0f), plotH))
                }

                model.series.forEach { s ->
                    val path = Path()
                    s.segments.forEach { seg ->
                        val px = leftPad + seg.x * plotW
                        val py = topPad + seg.y * plotH
                        if (seg.connect) path.lineTo(px, py) else path.moveTo(px, py)
                    }
                    drawPath(path, s.color, style = Stroke(width = 1.6f))
                }

                val yText = topPad + plotH + 11.dp.toPx()
                drawContext.canvas.nativeCanvas.drawText(model.startLabel, leftPad, yText, labelPaint)
                drawContext.canvas.nativeCanvas.drawText(
                    model.endLabel,
                    size.width - labelPaint.measureText(model.endLabel),
                    yText,
                    labelPaint,
                )
            }
        }
    }
}

internal fun renderIncidentCardPng(
    detail: JSONObject,
    tr: Translations,
    typeface: Typeface?,
    out: OutputStream,
) {
    val width = 1200
    val height = 820
    val card = parseIncidentCardData(detail, tr)
    val pointsArr = detail.optJSONArray("points") ?: JSONArray()
    val points = (0 until pointsArr.length()).map { pointsArr.getJSONObject(it) }
    val plots = incidentPlotSpecs(points, tr)

    val bitmap = Bitmap.createBitmap(width, height, Bitmap.Config.ARGB_8888)
    try {
        val canvas = android.graphics.Canvas(bitmap)
        canvas.drawColor(CardBg.toArgb())

        val pad = 32f
        val fillPaint = Paint(Paint.ANTI_ALIAS_FLAG)
        val strokePaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
            style = Paint.Style.STROKE
            strokeWidth = 2f
            color = CardLine.toArgb()
        }
        canvas.drawRoundRect(RectF(8f, 8f, width - 8f, height - 8f), 10f, 10f, strokePaint)

        val titlePaint = TextPaint(Paint.ANTI_ALIAS_FLAG).apply {
            this.typeface = Typeface.create(typeface, Typeface.BOLD)
            textSize = 26f
            color = CardBlue.toArgb()
        }
        val mutedPaint = TextPaint(Paint.ANTI_ALIAS_FLAG).apply {
            this.typeface = typeface
            textSize = 18f
            color = CardMuted.toArgb()
        }
        val bodyPaint = TextPaint(Paint.ANTI_ALIAS_FLAG).apply {
            this.typeface = typeface
            textSize = 19f
            color = CardInk.toArgb()
        }

        canvas.drawText("Stutter Watch", pad, pad + 24f, titlePaint)
        val tsWidth = mutedPaint.measureText(card.timestampUtc)
        canvas.drawText(card.timestampUtc, width - pad - tsWidth, pad + 23f, mutedPaint)

        val bannerTop = pad + 44f
        val bannerTextW = (width - pad * 2f - 42f).toInt()
        val fgPart = if (card.foreground.isNotBlank()) "  ·  ${tr["analysis_foreground"]}: ${card.foreground}" else ""
        val bannerLines = listOfNotNull(
            card.conclusion,
            "${tr["analysis_events"]}: ${card.events}$fgPart",
            "${tr["analysis_suspects"]}: ${card.suspectsLine}",
            card.peaks.takeIf { it.isNotBlank() }?.let { "${tr["analysis_peaks"]}: $it" },
        ).joinToString("\n")
        var layout = StaticLayout.Builder
            .obtain(bannerLines, 0, bannerLines.length, bodyPaint, bannerTextW)
            .setAlignment(Layout.Alignment.ALIGN_NORMAL)
            .setLineSpacing(4f, 1.08f)
            .build()
        for (size in floatArrayOf(17f, 15.5f, 14f)) {
            if (layout.height <= 148) break
            bodyPaint.textSize = size
            layout = StaticLayout.Builder
                .obtain(bannerLines, 0, bannerLines.length, bodyPaint, bannerTextW)
                .setAlignment(Layout.Alignment.ALIGN_NORMAL)
                .setLineSpacing(3f, 1.06f)
                .build()
        }
        val bannerH = (layout.height + 26f).coerceAtLeast(112f)
        val bannerRect = RectF(pad, bannerTop, width - pad, bannerTop + bannerH)
        fillPaint.color = CardPanel.toArgb()
        canvas.drawRoundRect(bannerRect, 6f, 6f, fillPaint)
        fillPaint.color = card.accentColor().copy(alpha = 0.14f).toArgb()
        canvas.drawRoundRect(bannerRect, 6f, 6f, fillPaint)
        fillPaint.color = card.accentColor().toArgb()
        canvas.drawRect(pad, bannerTop, pad + 5f, bannerTop + bannerH, fillPaint)
        strokePaint.color = card.accentColor().copy(alpha = 0.45f).toArgb()
        canvas.drawRoundRect(bannerRect, 6f, 6f, strokePaint)

        canvas.save()
        canvas.translate(pad + 20f, bannerTop + 13f)
        layout.draw(canvas)
        canvas.restore()

        val chartsTop = bannerTop + bannerH + 18f
        val footerY = height - 22f
        val gapX = 20f
        val gapY = 16f
        val chartW = (width - pad * 2f - gapX) / 2f
        val chartH = ((footerY - 24f - chartsTop - gapY) / 2f).coerceAtLeast(190f)
        plots.forEachIndexed { idx, spec ->
            val col = idx % 2
            val row = idx / 2
            val left = pad + col * (chartW + gapX)
            val top = chartsTop + row * (chartH + gapY)
            drawBitmapChart(canvas, RectF(left, top, left + chartW, top + chartH), spec, points, tr, typeface)
        }

        canvas.drawText("github.com/flochiii/stutter-watch", pad, footerY, mutedPaint)

        bitmap.compress(Bitmap.CompressFormat.PNG, 100, out)
        out.flush()
    } finally {
        bitmap.recycle()
    }
}

private fun drawBitmapChart(
    canvas: android.graphics.Canvas,
    rect: RectF,
    spec: CardPlotSpec,
    points: List<JSONObject>,
    tr: Translations,
    typeface: Typeface?,
) {
    val bgPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply { color = CardChartBg.toArgb() }
    val borderPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        style = Paint.Style.STROKE
        strokeWidth = 1.5f
        color = CardLine.toArgb()
    }
    canvas.drawRoundRect(rect, 6f, 6f, bgPaint)
    canvas.drawRoundRect(rect, 6f, 6f, borderPaint)

    val titlePaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        this.typeface = typeface
        textSize = 18f
        color = CardInk.toArgb()
    }
    val legendPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        this.typeface = typeface
        textSize = 15f
    }
    val axisPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        this.typeface = typeface
        textSize = 14f
        color = CardMuted.toArgb()
    }

    canvas.drawText(spec.title, rect.left + 16f, rect.top + 26f, titlePaint)
    var lx = rect.left + 16f
    spec.series.forEach { s ->
        legendPaint.color = s.color.toArgb()
        val label = "■ ${s.label}"
        canvas.drawText(label, lx, rect.top + 48f, legendPaint)
        lx += legendPaint.measureText(label) + 18f
    }

    val model = computeChartModel(points, spec)
    if (model.empty) {
        val msg = tr["no_data"]
        canvas.drawText(msg, rect.centerX() - axisPaint.measureText(msg) / 2f, rect.centerY(), axisPaint)
        return
    }

    val plotLeft = rect.left + 52f
    val plotTop = rect.top + 64f
    val plotRight = rect.right - 16f
    val plotBottom = rect.bottom - 34f
    val plotW = (plotRight - plotLeft).coerceAtLeast(1f)
    val plotH = (plotBottom - plotTop).coerceAtLeast(1f)

    val gridPaint = Paint().apply { color = CardLine.copy(alpha = 0.55f).toArgb(); strokeWidth = 1f }
    for (i in 0..4) {
        val y = plotTop + plotH * i / 4f
        canvas.drawLine(plotLeft, y, plotRight, y, gridPaint)
        val label = String.format(Locale.ROOT, "%.0f", model.max * (4 - i) / 4.0)
        canvas.drawText(label, rect.left + 12f, y + 5f, axisPaint)
    }

    val bandPaint = Paint()
    model.bands.forEach { b ->
        val x = (plotLeft + b.startX * plotW - 2f).coerceAtLeast(plotLeft)
        val right = (plotLeft + b.endX * plotW + 2f).coerceAtMost(plotRight)
        val c = if (b.severe) CardRed else CardOrange
        bandPaint.color = c.copy(alpha = 0.24f).toArgb()
        canvas.drawRect(x, plotTop, right.coerceAtLeast(x), plotBottom, bandPaint)
    }

    val linePaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        style = Paint.Style.STROKE
        strokeWidth = 2.4f
    }
    model.series.forEach { s ->
        linePaint.color = s.color.toArgb()
        val path = android.graphics.Path()
        s.segments.forEach { seg ->
            val px = plotLeft + seg.x * plotW
            val py = plotTop + seg.y * plotH
            if (seg.connect) path.lineTo(px, py) else path.moveTo(px, py)
        }
        canvas.drawPath(path, linePaint)
    }

    canvas.drawText(model.startLabel, plotLeft, rect.bottom - 12f, axisPaint)
    canvas.drawText(model.endLabel, plotRight - axisPaint.measureText(model.endLabel), rect.bottom - 12f, axisPaint)
}
