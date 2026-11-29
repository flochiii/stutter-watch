package io.github.flochiii.stutterwatch

import org.junit.Assert.*
import org.junit.Test

class TraceFramesTest {
    @Test fun explicitSelectionEscapesQuotesAndScopesTokensToProcessAndLayer() {
        val sql=TraceFrames.query(listOf(TraceFrames.Target("com.example.game","SurfaceView ' quoted",listOf(123,456,123),10,100)),true)
        assertTrue(sql.contains("f.layer_name='SurfaceView '' quoted'"))
        assertTrue(sql.contains("p.pid IN (123,456)"))
        assertTrue(sql.contains("PARTITION BY f.upid,f.layer_name,f.surface_frame_token"))
        assertTrue(sql.contains("f.ts>=10 AND f.ts<=100"))
        assertTrue(sql.contains("f.ts<p.end_ts"))
        assertFalse(sql.contains("on_time_finish"))
        assertFalse(sql.contains(" LIKE "))
    }
    @Test fun invalidOrUnscopedSelectionCannotAggregateAllApplications() {
        assertTrue(TraceFrames.isPackageLayer("com.example.game","SurfaceView[com.example.game/MainActivity]#9"))
        assertFalse(TraceFrames.isPackageLayer("com.example.game","SurfaceView[com.example.game2/MainActivity]#9"))
        for(targets in listOf(emptyList(),listOf(TraceFrames.Target("com.example;DROP TABLE process","layer",emptyList(),0,10)),listOf(TraceFrames.Target("com.example.game","",emptyList(),0,10)))) {
            try {TraceFrames.query(targets,true);fail("Invalid selection was accepted")} catch (_:IllegalArgumentException) {}
        }
    }
    @Test fun osJankAttributionKeepsBothCausesAndDoesNotCallStuffingVisibleJank() {
        assertTrue(TraceFrames.classifications("None").isEmpty())
        assertTrue(TraceFrames.classifications("Buffer Stuffing").isEmpty())
        assertEquals(setOf("app"),TraceFrames.classifications("App Deadline Missed"))
        assertEquals(setOf("app","surfaceflinger"),TraceFrames.classifications("App Deadline Missed, SurfaceFlinger CPU Deadline Missed"))
        assertEquals(setOf("unknown"),TraceFrames.classifications("Unknown Jank"))
    }
    @Test fun oldMissingAndDisplayOnlySchemasAreUnavailable() {
        val columns=setOf("id","ts","dur","upid","surface_frame_token","display_frame_token","layer_name","jank_type","present_type")
        val process=setOf("upid","pid","name")
        assertTrue(TraceFrames.supportsSchema(columns,process))
        assertFalse(TraceFrames.supportsSchema(emptySet(),process))
        assertFalse(TraceFrames.supportsSchema(columns-"layer_name",process))
        assertFalse(TraceFrames.supportsSchema(columns,process-"name"))
    }
}
