package io.github.flochiii.stutterwatch

import android.content.Context
import android.os.Build
import java.io.File
import java.io.PrintWriter
import java.io.RandomAccessFile
import java.io.StringWriter
import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale
import java.util.TimeZone

/** Internal rotating diagnostic & crash logger (100 MB silent cap, separate from history budget). */
object DiagnosticLog {
    private const val MAX_TOTAL_BYTES = 100L * 1024L * 1024L
    private const val MAX_FILE_BYTES = 10L * 1024L * 1024L
    private const val PENDING_CRASH = "crash-pending.txt"
    private val lock = Any()
    @Volatile private var dir: File? = null
    private var currentFile: File? = null
    private var seq = 0

    fun init(context: Context) {
        val target = context.applicationContext.filesDir.resolve("diagnostics")
        target.mkdirs()
        dir = target
        enforceCap(target)
    }

    fun installCrashHandler(context: Context) {
        init(context)
        val appCtx = context.applicationContext
        val previous = Thread.getDefaultUncaughtExceptionHandler()
        Thread.setDefaultUncaughtExceptionHandler { thread, throwable ->
            runCatching {
                val sw = StringWriter()
                throwable.printStackTrace(PrintWriter(sw))
                val prefs = runCatching { PreferenceStore(appCtx).read() }.getOrNull()
                val text = buildString {
                    appendLine("Timestamp UTC: ${utcNow()}")
                    appendLine("Version: ${BuildConfig.VERSION_NAME} (${BuildConfig.VERSION_CODE})")
                    appendLine("Device: ${Build.MANUFACTURER} ${Build.MODEL} (Android ${Build.VERSION.RELEASE}, API ${Build.VERSION.SDK_INT})")
                    appendLine("Thread: ${thread.name}")
                    if (prefs != null) {
                        appendLine("Access: ${prefs.access}, Energy: ${prefs.energy}, Target: ${prefs.target.ifBlank { "auto" }}")
                    }
                    appendLine("Exception:")
                    appendLine(sw.toString())
                }
                dir?.resolve(PENDING_CRASH)?.writeText(text)
                log("CRASH", "UncaughtException", "${thread.name}: ${throwable.message}\n$sw")
            }
            previous?.uncaughtException(thread, throwable)
        }
    }

    fun info(component: String, message: String) = log("INFO", component, message)
    fun warn(component: String, message: String, error: Throwable? = null) =
        log("WARN", component, formatError(message, error))
    fun error(component: String, message: String, error: Throwable? = null) =
        log("ERROR", component, formatError(message, error))

    private fun formatError(message: String, error: Throwable?): String {
        if (error == null) return message
        val sw = StringWriter()
        error.printStackTrace(PrintWriter(sw))
        return "$message | ${error.javaClass.name}: ${error.message}\n$sw"
    }

    private fun log(level: String, component: String, message: String) {
        val targetDir = dir ?: return
        synchronized(lock) {
            val file = currentFile?.takeIf { it.exists() && it.length() < MAX_FILE_BYTES }
                ?: run {
                    seq = (seq + 1) % 1000
                    val stamp = SimpleDateFormat("yyyyMMdd-HHmmss", Locale.ROOT).apply {
                        timeZone = TimeZone.getTimeZone("UTC")
                    }.format(Date())
                    targetDir.resolve("diag-$stamp-${seq.toString().padStart(3, '0')}.log").also {
                        currentFile = it
                    }
                }
            runCatching {
                file.appendText("[${utcNow()}] [$level] [$component] $message\n")
            }
            enforceCap(targetDir)
        }
    }

    private fun enforceCap(targetDir: File) {
        val logs = targetDir.listFiles { f -> f.isFile && f.name.startsWith("diag-") && f.name.endsWith(".log") }
            ?.sortedBy { it.lastModified() }
            ?: return
        var total = logs.sumOf { it.length() }
        for (f in logs) {
            if (total <= MAX_TOTAL_BYTES) break
            val len = f.length()
            if (f.delete()) total -= len
        }
    }

    fun pendingCrash(context: Context): String? {
        val file = context.applicationContext.filesDir.resolve("diagnostics/$PENDING_CRASH")
        return if (file.isFile) runCatching { file.readText() }.getOrNull()?.takeIf { it.isNotBlank() } else null
    }

    fun acknowledgeCrash(context: Context) {
        val target = context.applicationContext.filesDir.resolve("diagnostics")
        val pending = target.resolve(PENDING_CRASH)
        if (pending.exists()) {
            val archive = target.resolve("crash-${System.currentTimeMillis()}.txt")
            if (!pending.renameTo(archive)) pending.delete()
        }
    }

    fun buildReportText(context: Context): String {
        val appCtx = context.applicationContext
        val prefs = runCatching { PreferenceStore(appCtx).read() }.getOrNull()
        val state = MonitorRuntime.view.value
        val target = appCtx.filesDir.resolve("diagnostics")
        val raw = buildString {
            appendLine("=== Stutter Watch Android Diagnostic & Crash Report ===")
            appendLine("Generated UTC: ${utcNow()}")
            appendLine("Version: ${BuildConfig.VERSION_NAME} (${BuildConfig.VERSION_CODE})")
            appendLine("Device: ${Build.MANUFACTURER} ${Build.MODEL}")
            appendLine("Android: ${Build.VERSION.RELEASE} (SDK ${Build.VERSION.SDK_INT}), ABIs: ${Build.SUPPORTED_ABIS.joinToString()}")
            if (prefs != null) {
                appendLine("Access: ${prefs.access}, Helper: ${state.helper}, Status: ${state.status}, Energy: ${prefs.energy}")
                appendLine("Overlay: ${prefs.overlay}, OverlayWidthDp: ${prefs.overlayGraphWidthDp}, Target: ${prefs.target.ifBlank { "auto" }}")
            }
            if (state.detail.isNotBlank()) appendLine("Last detail: ${state.detail}")
            appendLine()
            val pending = pendingCrash(appCtx)
            if (!pending.isNullOrBlank()) {
                appendLine("=== Unacknowledged Crash ===")
                appendLine(pending)
                appendLine()
            }
            val files = target.listFiles { f ->
                f.isFile && (f.name.endsWith(".log") || f.name.startsWith("crash-"))
            }?.sortedBy { it.lastModified() }?.takeLast(12).orEmpty()
            for (f in files) {
                appendLine("--- ${f.name} ---")
                appendLine(readTail(f, 512L * 1024L))
            }
        }
        return redactPaths(appCtx, raw)
    }

    private fun readTail(file: File, maxBytes: Long): String = runCatching {
        RandomAccessFile(file, "r").use { raf ->
            val len = raf.length()
            val start = (len - maxBytes).coerceAtLeast(0L)
            val count = (len - start).toInt()
            val buffer = ByteArray(count)
            raf.seek(start)
            raf.readFully(buffer)
            String(buffer, Charsets.UTF_8)
        }
    }.getOrDefault("[Diagnostic file could not be read]")

    internal fun redactPaths(context: Context, text: String): String {
        var out = text
        val pkg = context.packageName
        for (prefix in listOf(context.filesDir.absolutePath, context.cacheDir.absolutePath)) {
            if (prefix.isNotBlank()) out = out.replace(prefix, "<APP_DIR>")
        }
        out = out.replace(Regex("/data/user/\\d+/${Regex.escape(pkg)}"), "<APP_DIR>")
        out = out.replace("/data/data/$pkg", "<APP_DIR>")
        return out
    }

    fun exportReportFile(context: Context): File {
        val outDir = context.applicationContext.cacheDir.resolve("reports").apply { mkdirs() }
        val file = outDir.resolve("stutter-watch-android-report-${System.currentTimeMillis()}.log")
        file.writeText(buildReportText(context))
        return file
    }

    private fun utcNow(): String = SimpleDateFormat("yyyy-MM-dd'T'HH:mm:ss.SSS'Z'", Locale.ROOT).apply {
        timeZone = TimeZone.getTimeZone("UTC")
    }.format(Date())
}
