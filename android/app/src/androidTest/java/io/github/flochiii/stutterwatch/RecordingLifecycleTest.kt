package io.github.flochiii.stutterwatch

import android.content.Intent
import android.os.Build
import android.os.SystemClock
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import androidx.test.uiautomator.UiDevice
import org.junit.Assert.*
import org.junit.Test
import org.junit.runner.RunWith

@RunWith(AndroidJUnit4::class)
class RecordingLifecycleTest {
    private val context = ApplicationProvider.getApplicationContext<android.content.Context>()
    private fun await(timeout:Long=15_000, condition:()->Boolean) {
        val until=SystemClock.elapsedRealtime()+timeout
        while(SystemClock.elapsedRealtime()<until) { if(runCatching(condition).getOrDefault(false)) return;Thread.sleep(100) }
        fail("Recording state did not settle before the deadline")
    }
    @Test fun backgroundPauseStopAndHistoryRestore() {
        // These tests run only on fresh emulator instances, never personal phones.
        check(Build.FINGERPRINT.contains("generic") || Build.MODEL.contains("sdk"))
        val instrumentation=InstrumentationRegistry.getInstrumentation()
        if(Build.VERSION.SDK_INT>=33) instrumentation.uiAutomation.grantRuntimePermission(context.packageName,"android.permission.POST_NOTIFICATIONS")
        PreferenceStore(context).save(Preferences(autostart=false))
        context.startActivity(Intent(context,MainActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
        await {NativeCore.request("snapshot").has("points")}
        MonitorRuntime.action(context,RecordingService.START,true)
        await {MonitorRuntime.view.value.running && MonitorRuntime.view.value.snapshot.optJSONArray("points")?.length()?.let {it>=3}==true}
        val device=UiDevice.getInstance(instrumentation)
        device.pressHome()
        val before=MonitorRuntime.view.value.snapshot.getJSONObject("latest").getLong("ts")
        await {MonitorRuntime.view.value.snapshot.getJSONObject("latest").getLong("ts")>before+1500}
        assertTrue(MonitorRuntime.view.value.running)
        device.sleep()
        await(45_000) {MonitorRuntime.view.value.status=="eco_idle"}
        device.wakeUp()
        instrumentation.uiAutomation.executeShellCommand("wm dismiss-keyguard").close()
        await {MonitorRuntime.view.value.status=="recording"}
        MonitorRuntime.action(context,RecordingService.PAUSE)
        await {MonitorRuntime.view.value.status=="paused"}
        Thread.sleep(1500)
        val paused=MonitorRuntime.view.value.snapshot.getJSONObject("latest").getLong("ts")
        Thread.sleep(1500)
        assertEquals(paused,MonitorRuntime.view.value.snapshot.getJSONObject("latest").getLong("ts"))
        // A quick restart must wait for the old writer, then create a working session.
        MonitorRuntime.action(context,RecordingService.STOP)
        MonitorRuntime.action(context,RecordingService.START,true)
        await {MonitorRuntime.view.value.status=="recording" && PreferenceStore(context).read().desired}
        val restarted=MonitorRuntime.view.value.snapshot.getJSONObject("latest").getLong("ts")
        await {MonitorRuntime.view.value.snapshot.getJSONObject("latest").getLong("ts")>restarted+1000}
        MonitorRuntime.action(context,RecordingService.STOP)
        await {MonitorRuntime.view.value.status=="stopped"}
        await {org.json.JSONObject(NativeCore.exchange("snapshot","")).has("error")}
        assertFalse(PreferenceStore(context).read().desired)
        NativeCore.open(context)
        assertTrue(NativeCore.request("snapshot").getJSONArray("points").length()>=3)
        NativeCore.request("close")
    }
    @Test fun packagedAnalyzerRunsWithoutSystemAccess() {
        check(Build.FINGERPRINT.contains("generic") || Build.MODEL.contains("sdk"))
        val executable=java.io.File(context.applicationInfo.nativeLibraryDir,"libperfetto_processor.so")
        assertTrue(executable.canExecute())
        val process=ProcessBuilder(executable.absolutePath,"--version").redirectErrorStream(true).start()
        try {
            assertTrue(process.waitFor(10,java.util.concurrent.TimeUnit.SECONDS))
            assertEquals(0,process.exitValue())
            assertTrue(process.inputStream.bufferedReader().readText().contains("59.1"))
        } finally {if(process.isAlive) process.destroyForcibly()}
    }
    @Test fun interruptedProtectedTraceIsRecoveredWithoutTouchingAnActiveWriter() {
        check(Build.FINGERPRINT.contains("generic") || Build.MODEL.contains("sdk"))
        val directory=java.io.File(context.cacheDir,"trace-recovery-test-${System.nanoTime()}").apply {mkdirs()}
        val isolated=object:android.content.ContextWrapper(context) {override fun getFilesDir()=directory}
        val traces=directory.resolve("traces").apply {mkdirs()}
        val now=System.currentTimeMillis()
        val partial=traces.resolve("trace-${now-30_000}.partial")
        val bytes=ByteArray(1024) {(it%127).toByte()}
        partial.writeBytes(bytes);partial.setLastModified(now-20_000)
        TraceArchive.started(partial);TraceArchive.protectActive(partial)
        try {
            // A wall-clock correction must not discard the real preceding window.
            val previous=traces.resolve("trace-${now-60_000}.perfetto-trace")
            val elapsed=SystemClock.elapsedRealtime()
            previous.resolveSibling(previous.name+".meta.json").writeText(org.json.JSONObject()
                .put("start_ms",now-3_600_000).put("end_ms",now-3_540_000)
                .put("boot_count",TraceArchive.bootCount(context))
                .put("start_elapsed_ms",elapsed-60_000).put("end_elapsed_ms",elapsed-5000).toString())
            TraceArchive.protectRecent(isolated,now-30_000,now+10_000)
            assertTrue(TraceArchive.isProtected(previous))
            TraceArchive.recoverInterrupted(isolated)
            assertTrue(partial.exists())
            TraceArchive.stopped(partial)
            TraceArchive.recoverInterrupted(isolated)
            val raw=traces.resolve(partial.name.removeSuffix(".partial")+".perfetto-trace")
            await(40_000) {raw.resolveSibling(raw.name+".gz").exists() && !TraceArchive.busy(raw)}
            val archive=raw.resolveSibling(raw.name+".gz")
            assertFalse(partial.exists());assertFalse(raw.exists())
            assertTrue(TraceArchive.isProtected(archive))
            assertArrayEquals(bytes,java.util.zip.GZIPInputStream(archive.inputStream()).use {it.readBytes()})
            val metadata=org.json.JSONObject(raw.resolveSibling(raw.name+".meta.json").readText())
            assertFalse(metadata.getBoolean("complete"))
            assertFalse(metadata.getBoolean("window_complete"))
            assertTrue(metadata.getBoolean("protected"))
            val empty = traces.resolve("trace-${now+1}.partial").apply { createNewFile();setLastModified(now-20_000) }
            TraceArchive.protectActive(empty)
            TraceArchive.recoverInterrupted(isolated)
            val recoveredEmpty = traces.resolve(empty.name.removeSuffix(".partial")+".perfetto-trace")
            assertTrue(recoveredEmpty.exists());assertEquals(0L,recoveredEmpty.length())
            assertTrue(TraceArchive.isProtected(recoveredEmpty))
            assertFalse(org.json.JSONObject(recoveredEmpty.resolveSibling(recoveredEmpty.name+".meta.json").readText()).getBoolean("complete"))
            // Only a stale temporary with an established owned trace may go.
            val established = traces.resolve("trace-43.perfetto-trace").apply { writeText("synthetic") }
            established.resolveSibling(established.name+".meta.json").writeText(org.json.JSONObject().put("schema_version",2).toString())
            val ownedTemporary = established.resolveSibling(established.name+".gzip.tmp").apply { writeText("partial");setLastModified(now-86_400_001) }
            val unknownTemporary = traces.resolve("trace-44.perfetto-trace.gzip.tmp").apply { writeText("keep");setLastModified(now-86_400_001) }
            TraceArchive.recoverTemporaries(traces,now)
            assertFalse(ownedTemporary.exists());assertTrue(established.exists());assertTrue(unknownTemporary.exists())
        } finally {
            TraceArchive.stopped(partial)
            directory.deleteRecursively()
            TraceArchive.refresh(context)
        }
    }
    private fun java.io.File.resolveSibling(name:String)=parentFile!!.resolve(name)
}
