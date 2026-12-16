package io.github.flochiii.stutterwatch

import java.io.ByteArrayOutputStream
import java.io.File
import java.io.FileOutputStream
import java.net.HttpURLConnection
import java.net.URL

internal object UpdateHttp {
    const val METADATA_LIMIT = 2 * 1024 * 1024
    const val SIGNATURE_LIMIT = 16 * 1024
    const val APK_LIMIT = 256 * 1024 * 1024
    const val MAX_REDIRECTS = 5
    const val TOTAL_TIMEOUT_MS = 120_000L
    private val cdnHosts = setOf("objects.githubusercontent.com", "release-assets.githubusercontent.com")

    fun allowedUrl(raw: String): Boolean = runCatching {
        require(raw.length <= 16 * 1024 && raw.all { it.code in 0x21..0x7e })
        val url = URL(raw)
        url.protocol == "https" && url.userInfo == null && url.port in setOf(-1, 443)
            && url.host in (cdnHosts + "github.com" + "api.github.com")
            && url.ref == null && !url.path.contains('%') && url.path.none { it == '\\' }
            && url.path.split('/').none { it == "." || it == ".." }
    }.getOrDefault(false)

    fun canonicalTag(tag: String): Boolean {
        val version = AppUpdater.parseSemVer(tag) ?: return false
        return tag == "v${version.first}.${version.second}.${version.third}"
            || tag == "${version.first}.${version.second}.${version.third}"
    }

    fun releaseAssetUrl(raw: String, tag: String, name: String): Boolean {
        if (!canonicalTag(tag) || !name.matches(Regex("[A-Za-z0-9._-]{1,255}"))) return false
        return raw == "https://github.com/flochiii/stutter-watch/releases/download/$tag/$name"
    }

    fun releasesPageUrl(raw: String): Boolean {
        if (!allowedUrl(raw)) return false
        val url = URL(raw)
        return url.host == "github.com" && url.query == null &&
            (url.path == "/flochiii/stutter-watch/releases"
                || url.path == "/flochiii/stutter-watch/releases/latest"
                || url.path.startsWith("/flochiii/stutter-watch/releases/tag/")
                    && canonicalTag(url.path.substringAfterLast('/')))
    }

    fun expectedChecksum(manifest: ByteArray, assetName: String): String {
        val text = manifest.toString(Charsets.UTF_8)
        return text.lineSequence().map(String::trim).firstNotNullOfOrNull { line ->
            val fields = line.split(Regex("\\s+"), limit = 2)
            if (fields.size == 2 && fields[1].removePrefix("*") == assetName
                && fields[0].matches(Regex("[A-Fa-f0-9]{64}"))) fields[0].lowercase() else null
        } ?: error("Checksum missing for $assetName")
    }

    fun request(
        raw: String, maxBytes: Int, apiRequest: Boolean = false, totalTimeoutMs: Long = TOTAL_TIMEOUT_MS,
        open: (String) -> HttpURLConnection = ::connection,
    ): ByteArray {
        require(maxBytes >= 0 && (apiRequest && raw == AppUpdater.latestApiUrl() || releaseAssetUrlFromUrl(raw)))
        val deadline = System.nanoTime() + totalTimeoutMs * 1_000_000L
        var current = raw
        for (redirect in 0..MAX_REDIRECTS) {
            require(System.nanoTime() < deadline) { "Update request exceeded its total timeout" }
            require(allowedUrl(current))
            val conn = open(current)
            try {
                configure(conn, deadline)
                val status = conn.responseCode
                if (isRedirect(status)) {
                    require(redirect < MAX_REDIRECTS) { "Too many update redirects" }
                    current = redirectTarget(current, conn.getHeaderField("Location"), raw, apiRequest)
                    continue
                }
                require(status == HttpURLConnection.HTTP_OK) { "HTTP $status" }
                val length = conn.contentLengthLong
                require(length < 0 || length <= maxBytes) { "Update response exceeds size limit" }
                val body = conn.inputStream.use { input ->
                    val output = ByteArrayOutputStream(if (length >= 0) length.coerceAtMost(1024 * 1024L).toInt() else 0)
                    val buffer = ByteArray(32 * 1024)
                    while (true) {
                        require(System.nanoTime() < deadline) { "Update request exceeded its total timeout" }
                        val count = input.read(buffer)
                        if (count < 0) break
                        require(output.size().toLong() + count <= maxBytes) { "Update response exceeds size limit" }
                        output.write(buffer, 0, count)
                    }
                    output.toByteArray()
                }
                require(length < 0 || body.size.toLong() == length) { "Truncated update response" }
                return body
            } finally {
                conn.disconnect()
            }
        }
        error("Too many update redirects")
    }

    fun download(
        raw: String, tag: String, name: String, expectedBytes: String, destination: File,
        onProgress: (Int) -> Unit, totalTimeoutMs: Long = TOTAL_TIMEOUT_MS,
        open: (String) -> HttpURLConnection = ::connection,
    ) {
        require(releaseAssetUrl(raw, tag, name) && expectedBytes.matches(Regex("[a-f0-9]{64}")))
        val deadline = System.nanoTime() + totalTimeoutMs * 1_000_000L
        var current = raw
        var published = false
        try {
            for (redirect in 0..MAX_REDIRECTS) {
                require(System.nanoTime() < deadline) { "Update request exceeded its total timeout" }
                require(allowedUrl(current))
                val conn = open(current)
                try {
                    configure(conn, deadline)
                    val status = conn.responseCode
                    if (isRedirect(status)) {
                        require(redirect < MAX_REDIRECTS) { "Too many update redirects" }
                        current = redirectTarget(current, conn.getHeaderField("Location"), raw, false)
                        continue
                    }
                    require(status == HttpURLConnection.HTTP_OK) { "HTTP $status" }
                    val length = conn.contentLengthLong
                    require(length in 0..APK_LIMIT.toLong()) { "APK response has missing or excessive Content-Length" }
                    val digest = java.security.MessageDigest.getInstance("SHA-256")
                    var downloaded = 0L
                    var lastPct = -1
                    FileOutputStream(destination, false).use { output ->
                        conn.inputStream.use { input ->
                            val buffer = ByteArray(32 * 1024)
                            while (true) {
                                require(System.nanoTime() < deadline) { "Update request exceeded its total timeout" }
                                val count = input.read(buffer)
                                if (count < 0) break
                                downloaded += count
                                require(downloaded <= APK_LIMIT && downloaded <= length) { "APK response exceeds declared or configured size" }
                                output.write(buffer, 0, count)
                                digest.update(buffer, 0, count)
                                val pct = ((downloaded * 99L) / length).toInt().coerceIn(0, 99)
                                if (pct != lastPct) { lastPct = pct; onProgress(pct) }
                            }
                        }
                        output.fd.sync()
                    }
                    require(downloaded == length) { "Truncated APK response" }
                    val actual = digest.digest().joinToString("") { "%02x".format(it) }
                    require(actual == expectedBytes) { "SHA-256 mismatch" }
                    published = true
                    onProgress(100)
                    return
                } finally {
                    conn.disconnect()
                }
            }
            error("Too many update redirects")
        } finally {
            if (!published) destination.delete()
        }
    }

    private fun configure(conn: HttpURLConnection, deadline: Long) {
        val remaining = (deadline - System.nanoTime()).coerceAtLeast(1) / 1_000_000L
        require(remaining > 0) { "Update request exceeded its total timeout" }
        conn.instanceFollowRedirects = false
        conn.connectTimeout = minOf(10_000L, remaining).toInt()
        conn.readTimeout = minOf(15_000L, remaining).toInt()
        conn.setRequestProperty("Accept", "application/vnd.github+json")
        conn.setRequestProperty("User-Agent", "stutter-watch/${BuildConfig.VERSION_NAME}")
    }

    private fun isRedirect(code: Int) = code in setOf(301, 302, 303, 307, 308)

    private fun redirectTarget(current: String, location: String?, original: String, apiRequest: Boolean): String {
        require(!location.isNullOrEmpty() && location.length <= 16 * 1024)
        val target = when {
            location.startsWith("https://") -> location
            location.startsWith("/") && !location.startsWith("//") -> URL(URL(current), location).toString()
            else -> error("Unsupported update redirect")
        }
        require(allowedUrl(target)) { "Disallowed update redirect" }
        if (apiRequest) require(target == original) { "Release metadata redirect is not allowed" }
        else {
            val initial = URL(original)
            val redirected = URL(target)
            require(
                redirected.host == initial.host && redirected.path == initial.path
                    || redirected.host in cdnHosts
                    && redirected.path.startsWith("/github-production-release-asset")
                    && (redirected.path.length == "/github-production-release-asset".length
                        || redirected.path["/github-production-release-asset".length] in setOf('/', '-'))
            ) { "Disallowed release asset redirect" }
        }
        return target
    }

    private fun releaseAssetUrlFromUrl(raw: String): Boolean {
        val url = runCatching { URL(raw) }.getOrNull() ?: return false
        if (!allowedUrl(raw) || url.host != "github.com") return false
        val path = url.path.removePrefix("/flochiii/stutter-watch/releases/download/")
        return releaseAssetUrl(raw, path.substringBefore('/', ""), path.substringAfter('/', ""))
    }

    private fun connection(raw: String): HttpURLConnection = URL(raw).openConnection() as HttpURLConnection
}
