package org.miniremote

import org.junit.Assert.*
import org.junit.Test

class TuningTest {
    @Test fun precisionOnlySlowsFineMovement() {
        assertTrue(motionScale(1f,1f,20,2f) in .32f.. .45f)
        assertEquals(1f,motionScale(60f,0f,12,2f),0f)
        assertTrue(motionScale(0f,0f,0,1f).isFinite())
    }
    @Test fun qualityRequiresSustainedSamplesAndCannotExceedPreference() {
        val q = QualityGovernor()
        repeat(3) { assertNull(q.sample(2,2,400,null)) }
        assertNull(q.sample(2,2,45,0))
        repeat(3) { assertNull(q.sample(2,2,80,42)) }
        assertEquals(1,q.sample(2,2,80,42))
        repeat(12) { assertNull(q.sample(1,2,400,null)) }
        repeat(17) { assertNull(q.sample(1,2,80,1)) }
        assertEquals(2,q.sample(1,2,80,0))
        repeat(48) { assertNull(q.sample(2,2,80,0)) }
        repeat(48) { assertNull(q.sample(0,2,400,60)) }
    }
    @Test fun decodeAndPresentationUseSeparateIntervals() {
        val m = DecodeTiming()
        m.output(50_000,true); m.output(10_000,false); m.display(21_000); m.display(-100)
        assertEquals(DecodeTiming.Sample(30,21,1),m.take())
        assertEquals(DecodeTiming.Sample(null,null,0),m.take())
    }
}
