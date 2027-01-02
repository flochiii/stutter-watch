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
import java.security.MessageDigest
import java.nio.file.Files

data class AndroidUpdateInfo(
    val version: String,
    val tag: String,
    val apkName: String,
    val apkUrl: String,
    val sha256Url: String,
    val signatureUrl: String,
    val releaseUrl: String,
)

object AppUpdater {
    private const val LATEST_API = "https://api.github.com/repos/flochiii/stutter-watch/releases/latest"
    fun latestApiUrl() = LATEST_API

    fun parseSemVer(raw: String): Triple<Int, Int, Int>? {
        val cleaned = raw.trim().removePrefix("v").removePrefix("V")
        if (cleaned.isEmpty() || cleaned.contains('-') || cleaned.contains('+')) return null
        val parts = cleaned.split('.')
        if (parts.size != 3) return null
        val major = parts[0].toIntOrNull() ?: return null
        val minor = parts[1].toIntOrNull() ?: return null
        val patch = parts[2].toIntOrNull() ?: return null
        if (major < 0 || minor < 0 || patch < 0) return null
        return Triple(major, minor, patch)
    }

    fun isNewer(candidate: String, current: String): Boolean {
        val c = parseSemVer(candidate) ?: return false
        val cur = parseSemVer(current) ?: return false
        if (c.first != cur.first) return c.first > cur.first
        if (c.second != cur.second) return c.second > cur.second
        return c.third > cur.third
    }

    fun isAllowedUrl(rawUrl: String): Boolean = UpdateHttp.allowedUrl(rawUrl)

    suspend fun check(): Result<AndroidUpdateInfo?> = withContext(Dispatchers.IO) {
        runCatching {
            val json = JSONObject(UpdateHttp.request(LATEST_API, UpdateHttp.METADATA_LIMIT, apiRequest = true).toString(Charsets.UTF_8))
            if (json.optBoolean("draft") || json.optBoolean("prerelease")) return@runCatching null
            val tag = json.optString("tag_name")
            if (!UpdateHttp.canonicalTag(tag) || !isNewer(tag, BuildConfig.VERSION_NAME)) return@runCatching null
            val version = tag.removePrefix("v")
            val assets = json.optJSONArray("assets") ?: return@runCatching null
            val preferArm64 = Build.SUPPORTED_64_BIT_ABIS.any { it == "arm64-v8a" }
            val preferredName = "stutter-watch-android-v$version-arm64.apk"
            val universalName = "stutter-watch-android-v$version-universal.apk"
            var apk: Pair<String, String>? = null
            var sums: String? = null
            var signature: String? = null
            for (i in 0 until assets.length()) {
                val asset = assets.optJSONObject(i) ?: continue
                val name = asset.optString("name")
                val url = asset.optString("browser_download_url")
                if (!UpdateHttp.releaseAssetUrl(url, tag, name)) continue
                when (name) {
                    "SHA256SUMS.txt" -> sums = url
                    "SHA256SUMS.txt.minisig" -> signature = url
                    preferredName -> if (preferArm64) apk = name to url
                    universalName -> if (apk == null) apk = name to url
                }
            }
            val (apkName, apkUrl) = apk ?: return@runCatching null
            val manifestUrl = sums ?: return@runCatching null
            val signatureUrl = signature ?: return@runCatching null
            val releaseUrl = json.optString("html_url")
                .takeIf(UpdateHttp::releasesPageUrl)
                ?: "https://github.com/flochiii/stutter-watch/releases/latest"
            AndroidUpdateInfo(version, tag, apkName, apkUrl, manifestUrl, signatureUrl, releaseUrl)
        }
    }

    suspend fun downloadAndInstall(
        context: Context,
        info: AndroidUpdateInfo,
        onProgress: (Int) -> Unit,
    ): Result<Boolean> = withContext(Dispatchers.IO) {
        runCatching {
            require(UpdateHttp.releaseAssetUrl(info.apkUrl, info.tag, info.apkName)
                && UpdateHttp.releaseAssetUrl(info.sha256Url, info.tag, "SHA256SUMS.txt")
                && UpdateHttp.releaseAssetUrl(info.signatureUrl, info.tag, "SHA256SUMS.txt.minisig")) {
                "Update assets do not belong to the selected release"
            }
            val updatesDir = File(context.cacheDir, "updates")
            ensureOwnedDirectory(updatesDir)
            val manifest = UpdateHttp.request(info.sha256Url, UpdateHttp.METADATA_LIMIT)
            val signature = UpdateHttp.request(info.signatureUrl, UpdateHttp.SIGNATURE_LIMIT)
            // Verify authenticity before requesting or downloading the APK.
            NativeCore.verifyReleaseManifest(manifest, signature)
            val expected = UpdateHttp.expectedChecksum(manifest, info.apkName)
            val finalApk = File(updatesDir, info.apkName)
            if (finalApk.exists()) {
                require(sha256(finalApk) == expected) { "Existing cached APK differs from the signed release" }
            } else {
                val temporary = File.createTempFile("stutter-watch-android-", ".partial", updatesDir)
                try {
                    UpdateHttp.download(info.apkUrl, info.tag, info.apkName, expected, temporary, onProgress)
                    require(temporary.isFile && temporary.length() > 0)
                    require(temporary.renameTo(finalApk)) { "Could not publish verified update APK" }
                } finally {
                    temporary.delete()
                }
            }
            installOrRequestPermission(context, finalApk)
        }
    }

    private fun sha256(file: File): String {
        val digest = MessageDigest.getInstance("SHA-256")
        file.inputStream().use { input ->
            val buffer = ByteArray(32 * 1024)
            while (true) {
                val count = input.read(buffer)
                if (count < 0) break
                digest.update(buffer, 0, count)
            }
        }
        return digest.digest().joinToString("") { "%02x".format(it.toInt() and 0xff) }
    }

    private fun ensureOwnedDirectory(directory: File) {
        val parentFile = directory.parentFile ?: error("Update cache has no parent")
        require(parentFile.isDirectory) { "Update cache parent is not a directory" }
        val owner = File(directory, "OWNER")
        if (!directory.exists()) {
            require(directory.mkdir()) { "Could not create update cache" }
            owner.outputStream().use { it.write("stutter-watch-owned-android-updates-v1\n".toByteArray()) }
        }
        require(directory.isDirectory && !Files.isSymbolicLink(directory.toPath())) {
            "Update cache is not a regular private directory"
        }
        // Use kernel inode equality so Android/OEM path aliases (e.g. /data/user/0 -> /data/data)
        // never trigger false failures from differing canonicalFile strings.
        val dirParent = directory.toPath().parent
        require(dirParent != null && Files.isSameFile(dirParent, parentFile.toPath())) {
            "Update cache resolved outside app cache directory"
        }
        if (!owner.exists() && (directory.listFiles()?.isEmpty() == true)) {
            owner.outputStream().use { it.write("stutter-watch-owned-android-updates-v1\n".toByteArray()) }
        }
        require(owner.isFile && !Files.isSymbolicLink(owner.toPath())
            && owner.readText() == "stutter-watch-owned-android-updates-v1\n") {
            "Unrecognized update cache; preserving files"
        }
        directory.listFiles()?.filter { file ->
            file != owner && file.isFile && !Files.isSymbolicLink(file.toPath())
                && file.name.startsWith("stutter-watch-android-") && file.name.endsWith(".partial")
                && System.currentTimeMillis() - file.lastModified() > 24 * 60 * 60 * 1000
        }?.forEach { it.delete() }
    }

    private suspend fun installOrRequestPermission(context: Context, apkFile: File): Boolean =
        withContext(Dispatchers.Main) {
            if (!context.packageManager.canRequestPackageInstalls()) {
                val intent = Intent(
                    Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES,
                    Uri.parse("package:${context.packageName}"),
                ).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                context.startActivity(intent)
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
