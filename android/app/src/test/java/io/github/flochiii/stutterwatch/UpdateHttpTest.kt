package io.github.flochiii.stutterwatch

import org.junit.Assert.*
import org.junit.Test
import java.io.ByteArrayInputStream
import java.io.File
import java.net.HttpURLConnection
import java.net.URL
import java.nio.file.Files
import java.security.MessageDigest

class UpdateHttpTest {
    private class FakeConnection(
        url: String,
        private val status: Int = 200,
        private val body: ByteArray = byteArrayOf(),
        private val headers: Map<String, String> = emptyMap(),
        private val declaredLength: Long = body.size.toLong(),
    ) : HttpURLConnection(URL(url)) {
        override fun disconnect() {}
        override fun usingProxy() = false
        override fun connect() {}
        override fun getResponseCode() = status
        override fun getHeaderField(name: String): String? = headers.entries.firstOrNull { it.key.equals(name, true) }?.value
        override fun getContentLengthLong() = declaredLength
        override fun getInputStream() = ByteArrayInputStream(body)
    }

    private val tag = "v0.7.0"
    private val asset = "stutter-watch-android-v0.7.0-universal.apk"
    private val url = "https://github.com/flochiii/stutter-watch/releases/download/$tag/$asset"

    @Test fun acceptsOnlyHttpsUrlsAndExactReleasePaths() {
        assertTrue(UpdateHttp.releaseAssetUrl(url, tag, asset))
        assertFalse(UpdateHttp.releaseAssetUrl(url, "v0.7.1", asset))
        assertFalse(UpdateHttp.releaseAssetUrl(url, tag, "../$asset"))
        for (bad in listOf(
            "http://github.com/flochiii/stutter-watch/releases/download/$tag/$asset",
            "https://github.com.evil.example/flochiii/stutter-watch/releases/download/$tag/$asset",
            "https://github.com@evil.example/flochiii/stutter-watch/releases/download/$tag/$asset",
            "https://github.com/flochiii/stutter-watch/releases/download/$tag/%2e%2e",
            "https://github.com/flochiii/stutter-watch/releases/download/$tag/$asset#fragment",
            "https://evil.example/releases/download/$tag/$asset",
        )) assertFalse("$bad must be rejected", UpdateHttp.allowedUrl(bad))
    }

    @Test fun rejectsUnsafeRedirectsBeforeOpeningAnotherConnection() {
        for (location in listOf(
            "http://release-assets.githubusercontent.com/github-production-release-asset/1/x",
            "https://evil.example/file",
            "https://github.com/another/project/releases/download/$tag/$asset",
            "https://release-assets.githubusercontent.com/unrelated/x",
            "//evil.example/file",
        )) {
            var calls = 0
            val error = runCatching {
                UpdateHttp.request(url, 32, open = { current ->
                    calls++
                    FakeConnection(current, 302, headers = mapOf("Location" to location))
                })
            }.exceptionOrNull()
            assertNotNull("Expected rejected redirect: $location", error)
            assertEquals(location, 1, calls)
        }
    }

    @Test fun permitsBoundedReleaseAssetRedirectToGithubCdn() {
        val cdn = "https://release-assets.githubusercontent.com/github-production-release-asset/1/file?token=abc"
        var calls = 0
        val result = UpdateHttp.request(url, 4, open = { current ->
            calls++
            if (current == url) FakeConnection(current, 302, headers = mapOf("Location" to cdn))
            else FakeConnection(current, body = byteArrayOf(1, 2, 3))
        })
        assertArrayEquals(byteArrayOf(1, 2, 3), result)
        assertEquals(2, calls)
    }

    @Test fun capsStreamingAndRejectsTruncatedDeclaredBodies() {
        val oversized = runCatching {
            UpdateHttp.request(url, 3, open = { FakeConnection(it, body = byteArrayOf(1, 2, 3, 4), declaredLength = -1) })
        }.exceptionOrNull()
        assertNotNull(oversized)
        val truncated = runCatching {
            UpdateHttp.request(url, 4, open = { FakeConnection(it, body = byteArrayOf(1, 2, 3), declaredLength = 4) })
        }.exceptionOrNull()
        assertNotNull(truncated)
        val declared = runCatching {
            UpdateHttp.request(url, 3, open = { FakeConnection(it, body = byteArrayOf(1), declaredLength = 4) })
        }.exceptionOrNull()
        assertNotNull(declared)
    }

    @Test fun apkDownloadVerifiesHashAndDeletesFailedPartial() {
        val directory = Files.createTempDirectory("sw-update-test").toFile()
        try {
            val payload = byteArrayOf(0, 1, 2, 3, 4)
            val hash = MessageDigest.getInstance("SHA-256").digest(payload)
                .joinToString("") { "%02x".format(it.toInt() and 0xff) }
            val output = File(directory, "candidate.partial")
            UpdateHttp.download(url, tag, asset, hash, output, {}, open = { FakeConnection(it, body = payload) })
            assertArrayEquals(payload, output.readBytes())
            val failed = File(directory, "failed.partial")
            val error = runCatching {
                UpdateHttp.download(url, tag, asset, "0".repeat(64), failed, {}, open = { FakeConnection(it, body = payload) })
            }.exceptionOrNull()
            assertNotNull(error)
            assertFalse(failed.exists())
        } finally {
            directory.deleteRecursively()
        }
    }

    @Test fun checksumParserRequiresTheRequestedExactAsset() {
        val manifest = "0".repeat(64) + "  $asset\n" + "1".repeat(64) + "  other.apk\n"
        assertEquals("0".repeat(64), UpdateHttp.expectedChecksum(manifest.toByteArray(), asset))
        assertTrue(runCatching { UpdateHttp.expectedChecksum(manifest.toByteArray(), "missing.apk") }.isFailure)
    }
}
