package io.github.flochiii.stutterwatch

import android.content.Context
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import java.io.File
import java.nio.file.Files
import java.security.KeyStore
import java.security.SecureRandom
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec

/**
 * Hardware-backed (where available) Android Keystore wrapper for the 256-bit
 * `.swlog` container master key. Only the AES-GCM-wrapped key blob + IV are
 * stored in `noBackupFilesDir`; the raw key is held in memory only.
 */
internal object LogKeyStore {
    private const val PROVIDER = "AndroidKeyStore"
    private const val ALIAS = "stutter_watch_swlog_master_key_v1"
    private const val TRANSFORMATION = "AES/GCM/NoPadding"
    private const val BLOB_NAME = "swlog.key.enc"
    private const val IV_LEN = 12
    private const val KEY_LEN = 32
    private const val TAG_BITS = 128

    @Synchronized
    fun loadOrCreateHex(context: Context): String? = runCatching {
        val blobFile = File(context.noBackupFilesDir, BLOB_NAME)
        val raw = if (blobFile.exists() && !Files.isSymbolicLink(blobFile.toPath())) {
            unwrap(blobFile.readBytes())
        } else {
            val fresh = ByteArray(KEY_LEN).also { SecureRandom().nextBytes(it) }
            val sealed = wrap(fresh)
            val tmp = File(context.noBackupFilesDir, "$BLOB_NAME.tmp")
            try {
                context.noBackupFilesDir.mkdirs()
                tmp.writeBytes(sealed)
                if (!tmp.renameTo(blobFile)) {
                    if (blobFile.exists() && !Files.isSymbolicLink(blobFile.toPath())) {
                        unwrap(blobFile.readBytes())
                    } else {
                        error("Could not persist wrapped log key")
                    }
                } else {
                    fresh
                }
            } finally {
                tmp.delete()
            }
        }
        try {
            raw.joinToString("") { "%02x".format(it.toInt() and 0xff) }
        } finally {
            raw.fill(0)
        }
    }.onFailure { error ->
        DiagnosticLog.warn("LogKeyStore", "Android Keystore unavailable; using 0600 fallback", error)
    }.getOrNull()

    private fun secretKey(): SecretKey {
        val ks = KeyStore.getInstance(PROVIDER).apply { load(null) }
        (ks.getKey(ALIAS, null) as? SecretKey)?.let { return it }
        val gen = KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, PROVIDER)
        gen.init(
            KeyGenParameterSpec.Builder(
                ALIAS,
                KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT,
            )
                .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
                .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
                .setKeySize(256)
                .setRandomizedEncryptionRequired(true)
                .build(),
        )
        return gen.generateKey()
    }

    private fun wrap(plain: ByteArray): ByteArray {
        val cipher = Cipher.getInstance(TRANSFORMATION)
        cipher.init(Cipher.ENCRYPT_MODE, secretKey())
        val iv = cipher.iv
        require(iv.size == IV_LEN) { "Unexpected GCM IV length" }
        val ct = cipher.doFinal(plain)
        return iv + ct
    }

    private fun unwrap(blob: ByteArray): ByteArray {
        require(blob.size > IV_LEN + 16) { "Wrapped log key is truncated" }
        val iv = blob.copyOfRange(0, IV_LEN)
        val ct = blob.copyOfRange(IV_LEN, blob.size)
        val cipher = Cipher.getInstance(TRANSFORMATION)
        cipher.init(Cipher.DECRYPT_MODE, secretKey(), GCMParameterSpec(TAG_BITS, iv))
        return cipher.doFinal(ct)
    }
}
