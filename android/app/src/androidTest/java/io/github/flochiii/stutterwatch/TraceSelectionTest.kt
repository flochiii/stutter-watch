package io.github.flochiii.stutterwatch

import android.database.sqlite.SQLiteDatabase
import androidx.test.ext.junit.runners.AndroidJUnit4
import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Test
import org.junit.runner.RunWith
import java.io.ByteArrayOutputStream
import java.io.OutputStream
import java.util.concurrent.CountDownLatch
import java.util.concurrent.Executors
import java.util.concurrent.TimeUnit

/** Entirely synthetic OS-schema fixture: no device trace or application data is used. */
@RunWith(AndroidJUnit4::class)
class TraceSelectionTest {
    @Test fun processLifetimeSurfaceAndFrameTokenSelectionIsExecutedAgainstSqlite() {
        check(android.os.Build.FINGERPRINT.contains("generic") || android.os.Build.MODEL.contains("sdk"))
        // System SQLite on API < 30 lacks JSON1; production executes this query in trace_processor_shell (and FrameTimeline requires API 31+).
        if (android.os.Build.VERSION.SDK_INT < 30) return
        SQLiteDatabase.create(null).use {db ->
            db.execSQL("CREATE TABLE process(upid INTEGER,pid INTEGER,name TEXT,start_ts INTEGER,end_ts INTEGER)")
            db.execSQL("CREATE TABLE actual_frame_timeline_slice(id INTEGER,ts INTEGER,dur INTEGER,upid INTEGER,layer_name TEXT,surface_frame_token INTEGER,display_frame_token INTEGER,jank_type TEXT,present_type TEXT)")
            db.execSQL("CREATE TABLE trace_bounds(start_ts INTEGER,end_ts INTEGER)")
            db.execSQL("INSERT INTO trace_bounds VALUES(0,300)")
            db.execSQL("INSERT INTO process VALUES(1,11,'com.example.game',0,100),(2,22,'com.example.other',0,300),(3,11,'com.example.game',100,300)")
            fun frame(id:Int,ts:Int,upid:Int,layer:String="main",token:Int=id) {
                db.execSQL("INSERT INTO actual_frame_timeline_slice VALUES(?,?,20,?,?,?,1,'None','On-time Present')",arrayOf<Any>(id,ts,upid,layer,token))
            }
            frame(1,30,1);frame(2,30,1,token=1) // repeated token
            frame(3,35,1,"secondary",token=1) // another surface
            frame(4,40,2) // another app
            frame(5,150,1) // stale lifetime of a recycled PID
            frame(6,150,3) // the new lifetime is valid
            frame(7,160,3,token=0) // display token, not a surface observation
            val sql=TraceFrames.query(listOf(TraceFrames.Target("com.example.game","main",listOf(11),0,200)),true)
            val json=db.rawQuery(sql,null).use {cursor ->assertTrue(cursor.moveToFirst());val hex=cursor.getString(0);JSONObject(ByteArray(hex.length/2) {hex.substring(it*2,it*2+2).toInt(16).toByte()}.toString(Charsets.UTF_8))}
            assertEquals(2,json.getJSONArray("frames").length())
            assertEquals(1,json.getInt("duplicates"))
            assertEquals(setOf(1,3),(0 until 2).map {json.getJSONArray("frames").getJSONObject(it).getInt("upid")}.toSet())
        }
    }
    @Test fun offlineNativeAnalysisMetadataComparisonAndExportWorkAfterRecorderClose() {
        check(android.os.Build.FINGERPRINT.contains("generic") || android.os.Build.MODEL.contains("sdk"))
        val context=androidx.test.core.app.ApplicationProvider.getApplicationContext<android.content.Context>()
        NativeCore.request("close")
        val directory=context.filesDir.resolve("recordings").apply {mkdirs()}
        val fixture=directory.resolve("trace-native-test-${System.nanoTime()}.frames.json")
        val epoch=System.currentTimeMillis()
        val frames=org.json.JSONArray()
        for(index in 0..2) frames.put(JSONObject().put("timestamp_ms",epoch+index*20).put("time_basis","unix_epoch")
            .put("source","android_frametimeline").put("process_id",42).put("stream_id","synthetic-main").put("kind","work_duration")
            .put("duration_ms",20+index*10).put("completeness","complete").put("sampling","per_frame").put("jank_type",if(index==1) "App Deadline Missed" else "None"))
        fixture.writeText(JSONObject().put("observations",frames).put("source_file","synthetic.perfetto").put("complete",true).toString())
        try {
            val imported=NativeCore.workbench(context,"import_frames",JSONObject().put("path",fixture.name).put("target","com.example.synthetic").put("start_ms",epoch))
            val destination=directory.resolve(imported.getString("file"))
            assertTrue(destination.isFile)
            val captures=NativeCore.workbench(context,"list").getJSONArray("captures")
            val entry=(0 until captures.length()).map {captures.getJSONObject(it)}.single {it.optJSONObject("metadata")?.optString("name")==fixture.name.removeSuffix(".frames.json")}
            val id=entry.getString("id")
            val metadata=entry.getJSONObject("metadata").put("name","Synthetic test").put("notes","Offline native test").put("scenes",org.json.JSONArray().put("menu"))
            NativeCore.workbench(context,"save_metadata",JSONObject().put("id",id).put("metadata",metadata))
            assertEquals("Synthetic test",NativeCore.workbench(context,"load_metadata",JSONObject().put("id",id)).getJSONObject("metadata").getString("name"))
            val analyzed=NativeCore.workbench(context,"analyze",JSONObject().put("id",id))
            assertEquals(1,analyzed.getJSONObject("result").getJSONArray("series").length())
            assertTrue(analyzed.getJSONObject("result").isNull("frame_statistics")) // actual work is not present-to-present FPS
            val comparison=NativeCore.workbench(context,"compare",JSONObject().put("before",id).put("after",id))
            assertTrue(comparison.has("markdown"))
            val start=CountDownLatch(1)
            val workers=Executors.newFixedThreadPool(2)
            val cleanup=workers.submit<JSONObject> { start.await();NativeCore.workbench(context,"cleanup_exports") }
            val export=workers.submit<JSONObject> { start.await();NativeCore.workbench(context,"export",JSONObject().put("id",id).put("format","png")) }
            start.countDown()
            val exported=try {
                val value=export.get(30,TimeUnit.SECONDS)
                cleanup.get(30,TimeUnit.SECONDS)
                value
            } finally { workers.shutdownNow() }
            val png=directory.resolve("exports").resolve(exported.getString("filename"))
            assertTrue(png.length()>100)
            assertArrayEquals(byteArrayOf(-119,80,78,71),png.inputStream().use {it.readBytes().take(4).toByteArray()})
            val lease=NativeCore.workbench(context,"lease_export",JSONObject().put("filename",png.name)).getString("lease_id")
            assertTrue(NativeCore.workbench(context,"release_export_lease",JSONObject().put("lease_id",lease)).getBoolean("released"))
            png.delete();destination.delete()
            assertTrue(JSONObject(NativeCore.exchange("snapshot","")).has("error"))
            try {NativeCore.workbench(context,"import_frames",JSONObject().put("path","../private.frames.json"));fail("Traversal accepted")} catch (_:java.io.IOException) {}
        } finally {fixture.delete()}
    }

    @Test fun traceExportReadCannotRaceWithDeletion() {
        check(android.os.Build.FINGERPRINT.contains("generic") || android.os.Build.MODEL.contains("sdk"))
        val context=androidx.test.core.app.ApplicationProvider.getApplicationContext<android.content.Context>()
        val directory=context.filesDir.resolve("traces").apply {mkdirs()}
        val id="trace-${System.nanoTime()}.perfetto-trace.meta.json"
        val trace=directory.resolve(id.removeSuffix(".meta.json"))
        val expected=ByteArray(128*1024) { (it%251).toByte() }
        trace.writeBytes(expected)
        directory.resolve(id).writeText(JSONObject().put("schema_version",2).put("source","synthetic").toString())
        val entered=CountDownLatch(1)
        val release=CountDownLatch(1)
        val deleted=CountDownLatch(1)
        val copied=ByteArrayOutputStream()
        val blocking=object:OutputStream() {
            private fun waitForRelease() {
                entered.countDown()
                check(release.await(5,TimeUnit.SECONDS)) {"Test did not release the trace copy"}
            }
            override fun write(value:Int) { waitForRelease();copied.write(value) }
            override fun write(value:ByteArray,offset:Int,length:Int) { waitForRelease();copied.write(value,offset,length) }
        }
        val reader=Thread { TraceArchive.copyTrace(context,id,blocking) }
        reader.start()
        assertTrue(entered.await(5,TimeUnit.SECONDS))
        val remover=Thread { TraceArchive.deleteTrace(context,id);deleted.countDown() }
        remover.start()
        try {
            assertFalse("Deletion must wait until the source is copied",deleted.await(100,TimeUnit.MILLISECONDS))
        } finally { release.countDown() }
        reader.join(5000);remover.join(5000)
        assertFalse(reader.isAlive);assertFalse(remover.isAlive)
        assertTrue(deleted.count==0L)
        assertArrayEquals(expected,copied.toByteArray())
        assertFalse(trace.exists())
    }
}
