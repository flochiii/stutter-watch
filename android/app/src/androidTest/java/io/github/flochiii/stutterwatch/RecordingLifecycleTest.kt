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
}
