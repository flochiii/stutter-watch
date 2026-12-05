package io.github.flochiii.stutterwatch

import android.content.Context
import android.content.Intent
import android.net.Uri
import android.os.Build
import android.provider.Settings
import androidx.core.content.FileProvider
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import org.json.JSONObject
import java.io.File
import java.net.HttpURLConnection
import java.net.URL
import java.security.MessageDigest

data class AndroidUpdateInfo(
    val version: String,
    val apkName: String,
    val apkUrl: String,
    val sha256Url: String,
    val releaseUrl: String,
)

object AppUpdater {
    private const val LATEST_API = "https://api.github.com/repos/flochiii/stutter-watch/releases/latest"
    private val ALLOWED_HOSTS = setOf("github.com", "objects.githubusercontent.com", "release-assets.githubusercontent.com")

    fun parseSemVer(raw: String): Triple<Int, Int, Int>? {
        val cleaned = raw.trim().removePrefix("v").removePrefix("V")
        if (cleaned.isEmpty() || cleaned.contains('-')) return null
        val parts = cleaned.split('.')
        if (parts.size != 3) return null
        val major = parts[0].toIntOrNull() ?: return null
        val minor = parts[1].toIntOrNull() ?: return null
        val patch = parts[2].toIntOrNull() ?: return null
        return Triple(major, minor, patch)
    }

    fun isNewer(candidate: String, current: String): Boolean {
        val c = parseSemVer(candidate) ?: return false
        val cur = parseSemVer(current) ?: return false
        if (c.first != cur.first) return c.first > cur.first
        if (c.second != cur.second) return c.second > cur.second
        return c.third > cur.third
    }

    fun isAllowedUrl(rawUrl: String): Boolean = runCatching {
        val uri = Uri.parse(rawUrl)
        uri.scheme.equals("https", ignoreCase = true) && uri.host?.lowercase() in ALLOWED_HOSTS
    }.getOrDefault(false)

    suspend fun check(): Result<AndroidUpdateInfo?> = withContext(Dispatchers.IO) {
        runCatching {
            val conn = (URL(LATEST_API).openConnection() as HttpURLConnection).apply {
                connectTimeout = 10_000
                readTimeout = 15_000
                setRequestProperty("Accept", "application/vnd.github+json")
                setRequestProperty("User-Agent", "stutter-watch/${BuildConfig.VERSION_NAME}")
            }
            val code = conn.responseCode
            require(code == 200) { "HTTP $code" }
            val body = conn.inputStream.bufferedReader().use { it.readText() }
            val json = JSONObject(body)
            if (json.optBoolean("draft") || json.optBoolean("prerelease")) return@runCatching null
            val tag = json.optString("tag_name")
            if (!isNewer(tag, BuildConfig.VERSION_NAME)) return@runCatching null
            val version = tag.trim().removePrefix("v").removePrefix("V")
            val assets = json.optJSONArray("assets") ?: return@runCatching null
            val preferArm64 = Build.SUPPORTED_64_BIT_ABIS.any { it == "arm64-v8a" }
            val preferredName = "stutter-watch-android-v$version-arm64.apk"
            val universalName = "stutter-watch-android-v$version-universal.apk"
            var apkName: String? = null
            var apkUrl: String? = null
            var shaUrl: String? = null
            for (i in 0 until assets.length()) {
                val asset = assets.optJSONObject(i) ?: continue
                val name = asset.optString("name")
                val url = asset.optString("browser_download_url")
                if (!isAllowedUrl(url)) continue
                when (name) {
                    "SHA256SUMS.txt" -> shaUrl = url
                    preferredName -> if (preferArm64) { apkName = name; apkUrl = url }
                    universalName -> if (apkUrl == null) { apkName = name; apkUrl = url }
                }
            }
            val finalApkName = apkName ?: return@runCatching null
            val finalApkUrl = apkUrl ?: return@runCatching null
            val finalShaUrl = shaUrl ?: return@runCatching null
            val htmlUrl = json.optString("html_url").takeIf { isAllowedUrl(it) } ?: "https://github.com/flochiii/stutter-watch/releases/latest"
            AndroidUpdateInfo(version, finalApkName, finalApkUrl, finalShaUrl, htmlUrl)
        }
    }

    suspend fun downloadAndInstall(
        context: Context,
        info: AndroidUpdateInfo,
        onProgress: (Int) -> Unit,
    ): Result<Boolean> = withContext(Dispatchers.IO) {
        runCatching {
            val updatesDir = File(context.cacheDir, "updates").apply { mkdirs() }
            updatesDir.listFiles()?.forEach { it.delete() }

            val sumsText = downloadText(info.sha256Url)
            val expectedSha = sumsText.lineSequence()
                .map { it.trim() }
                .filter { it.isNotEmpty() }
                .firstNotNullOfOrNull { line ->
                    val parts = line.split(Regex("\\s+"), limit = 2)
                    if (parts.size == 2 && parts[1].removePrefix("*") == info.apkName) parts[0].lowercase() else null
                } ?: error("Checksum missing for ${info.apkName}")

            val apkFile = File(updatesDir, info.apkName)
            val digest = MessageDigest.getInstance("SHA-256")
            downloadFile(info.apkUrl, apkFile, digest, onProgress)
            val actualSha = digest.digest().joinToString("") { "%02x".format(it) }
            require(actualSha == expectedSha) { "SHA-256 mismatch" }

            withContext(Dispatchers.Main) {
                if (!context.packageManager.canRequestPackageInstalls()) {
                    val permIntent = Intent(
                        Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES,
                        Uri.parse("package:${context.packageName}"),
                    ).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                    context.startActivity(permIntent)
                    false
                } else {
                    val uri = FileProvider.getUriForFile(context, "${context.packageName}.fileprovider", apkFile)
                    val install = Intent(Intent.ACTION_VIEW).apply {
                        setDataAndType(uri, "application/vnd.android.package-archive")
                        addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_ACTIVITY_NEW_TASK)
                    }
                    context.startActivity(install)
                    true
                }
            }
        }
    }

    private fun downloadText(rawUrl: String): String {
        require(isAllowedUrl(rawUrl)) { "Disallowed URL" }
        val conn = openFollowed(rawUrl)
        return conn.inputStream.bufferedReader().use { it.readText() }
    }

    private fun downloadFile(rawUrl: String, dest: File, digest: MessageDigest, onProgress: (Int) -> Unit) {
        require(isAllowedUrl(rawUrl)) { "Disallowed URL" }
        val conn = openFollowed(rawUrl)
        val total = conn.contentLengthLong
        var downloaded = 0L
        var lastPct = -1
        conn.inputStream.use { input ->
            dest.outputStream().use { output ->
                val buf = ByteArray(16384)
                while (true) {
                    val n = input.read(buf)
                    if (n < 0) break
                    output.write(buf, 0, n)
                    digest.update(buf, 0, n)
                    downloaded += n
                    if (total > 0) {
                        val pct = ((downloaded * 100L) / total).toInt().coerceIn(0, 100)
                        if (pct != lastPct) { lastPct = pct; onProgress(pct) }
                    }
                }
            }
        }
    }

    private fun openFollowed(rawUrl: String): HttpURLConnection {
        var url = rawUrl
        repeat(5) {
            require(isAllowedUrl(url)) { "Disallowed redirect" }
            val conn = (URL(url).openConnection() as HttpURLConnection).apply {
                instanceFollowRedirects = false
                connectTimeout = 10_000
                readTimeout = 30_000
                setRequestProperty("User-Agent", "stutter-watch/${BuildConfig.VERSION_NAME}")
            }
            val code = conn.responseCode
            if (code in 300..399) {
                val loc = conn.getHeaderField("Location") ?: error("Redirect missing location")
                conn.disconnect()
                url = loc
            } else {
                require(code == 200) { "HTTP $code" }
                return conn
            }
        }
        error("Too many redirects")
    }
}
