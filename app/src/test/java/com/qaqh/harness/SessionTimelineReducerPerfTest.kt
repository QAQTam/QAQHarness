package com.qaqh.harness

import com.qaqh.harness.core.ffi.MobileSessionEvent
import com.qaqh.harness.data.core.CoreConnection
import com.qaqh.harness.data.ringing.SessionTimeline
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExperimentalCoroutinesApi
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * 流式渲染 reducer 的 CPU/内存基准（纯 RingingV3 强类型 AnswerDelta 增量语义）。
 */
@OptIn(ExperimentalCoroutinesApi::class)
class SessionTimelineReducerPerfTest {

    private companion object {
        const val TURN_ID = "t1"
        const val BLOCK_ID = "b1"
        const val DELTA = "你好,世界,流式渲染测试。" // 每帧 12 个字符
    }

    private fun newTimeline(): SessionTimeline =
        SessionTimeline(
            CoreConnection(
                endpoint = "/tmp/test-qaqh",
                token = "android-local",
                tlsFingerprint = null,
                scope = CoroutineScope(Dispatchers.Unconfined),
            ),
            "seed",
            CoroutineScope(Dispatchers.Unconfined),
        )

    private fun seedTurn(t: SessionTimeline) {
        t.applyEventForTest(MobileSessionEvent.TurnStarted(1uL, "seed", TURN_ID, "in1", 100uL))
    }

    private fun deltaEvent(seq: Int) =
        MobileSessionEvent.AnswerDelta(seq.toULong(), "seed", BLOCK_ID, DELTA)

    @Test
    fun `answer delta throughput stays linear-friendly as block grows`() {
        val timeline = newTimeline()
        seedTurn(timeline)

        repeat(200) { timeline.applyEventForTest(deltaEvent(it + 2)) }

        val frames = 2_000
        val t0 = System.nanoTime()
        repeat(frames) { timeline.applyEventForTest(deltaEvent(202 + it)) }
        val elapsedMs = (System.nanoTime() - t0) / 1_000_000.0
        val usPerFrame = elapsedMs * 1_000 / frames

        val textLength = timeline.turnsForTest().single()
            .rounds.single().blocks.single { it.blockId == BLOCK_ID }.text?.length ?: 0
        assertEquals((frames + 200).toLong() * DELTA.length, textLength.toLong())

        assertTrue("per-frame cost exploded: $usPerFrame µs", usPerFrame < 5_000.0)
    }

    @Test
    fun `block_final releases streaming buffer cleanly`() {
        val timeline = newTimeline()
        seedTurn(timeline)
        repeat(500) { timeline.applyEventForTest(deltaEvent(it + 2)) }
        timeline.applyEventForTest(MobileSessionEvent.BlockFinal(600uL, "seed", BLOCK_ID, "定稿", false))
        assertEquals("定稿", timeline.turnsForTest().single().rounds.single().blocks.single().text)
    }
}
