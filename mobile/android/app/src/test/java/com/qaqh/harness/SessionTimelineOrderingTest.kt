package com.qaqh.harness

import com.qaqh.harness.core.ffi.MobileBlockView
import com.qaqh.harness.core.ffi.MobileSessionEvent
import com.qaqh.harness.core.ffi.MobileSessionSnapshot
import com.qaqh.harness.core.ffi.MobileToolCallView
import com.qaqh.harness.data.core.CoreConnection
import com.qaqh.harness.data.core.filterLightweightEvent
import com.qaqh.harness.data.ringing.SessionTimeline
import com.qaqh.harness.data.ringing.model.TimelineBlock
import com.qaqh.harness.data.ringing.model.TimelineRound
import com.qaqh.harness.data.ringing.model.TimelineTurn
import com.qaqh.harness.ui.session.ToolFormatter
import com.qaqh.harness.ui.session.orderedBlocks
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExperimentalCoroutinesApi
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * 时间线时序回归（纯 RingingV3 强类型 MobileSessionSnapshot / MobileSessionEvent，零 V2 JSON 转换层）。
 */
@OptIn(ExperimentalCoroutinesApi::class)
class SessionTimelineOrderingTest {

    private fun timeline(): SessionTimeline =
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

    private fun userBlock(
        turnId: String,
        blockId: String,
        ord: ULong,
        text: String,
        imageCount: UInt = 0u,
        attachmentCount: UInt = 0u,
    ) = MobileBlockView(
        blockId = blockId,
        turnId = turnId,
        ord = ord,
        kind = "User",
        text = text,
        truncated = false,
        toolCallId = null,
        createdAtMs = 1_000uL,
        imageCount = imageCount,
        attachmentCount = attachmentCount,
    )

    private fun answerBlock(turnId: String, blockId: String, ord: ULong, text: String) =
        MobileBlockView(
            blockId = blockId,
            turnId = turnId,
            ord = ord,
            kind = "Answer",
            text = text,
            truncated = false,
            toolCallId = null,
            createdAtMs = 2_000uL,
            imageCount = 0u,
            attachmentCount = 0u,
        )

    private fun toolCall(
        callId: String,
        turnId: String,
        name: String,
        status: String,
        args: String? = null,
    ) = MobileToolCallView(
        toolCallId = callId,
        turnId = turnId,
        toolName = name,
        status = status,
        startedAtMs = 1_000uL,
        finishedAtMs = if (status.lowercase() in listOf("completed", "failed")) 1_250uL else null,
        argsPreview = args,
        description = null,
    )

    private fun block(id: String, kind: String, order: Int) = TimelineBlock(
        blockId = id,
        blockOrder = order,
        kind = kind,
        state = "open",
        text = id,
    )

    @Test
    fun `replayed turn_started keeps a sealed turn sealed`() {
        val t = timeline()
        t.applyEventForTest(MobileSessionEvent.TurnStarted(1uL, "seed", "t1", "in1", 100uL))
        t.applyEventForTest(MobileSessionEvent.TimelineAppended(2uL, "seed", userBlock("t1", "in1", 0uL, "第一问")))
        t.applyEventForTest(MobileSessionEvent.AnswerDelta(3uL, "seed", "b1", "答案"))
        t.applyEventForTest(MobileSessionEvent.TurnFinished(4uL, "seed", "t1", "Completed"))
        assertTrue("前置:回合应已定稿", t.turnsForTest().single().sealed)

        t.applyEventForTest(MobileSessionEvent.TurnStarted(5uL, "seed", "t1", "in1", 100uL))
        val turn = t.turnsForTest().single()
        assertTrue("重放把已定稿回合复活了", turn.sealed)
        assertEquals("completed", turn.state)
        assertEquals("第一问", turn.userText)
        assertEquals("答案", turn.rounds.single().blocks.single { it.blockId == "b1" }.text)
    }

    @Test
    fun `answer_delta appends chunks and block_final replaces with authoritative text`() {
        val t = timeline()
        t.applyEventForTest(MobileSessionEvent.TurnStarted(1uL, "seed", "t1", "in1", 100uL))
        t.applyEventForTest(MobileSessionEvent.AnswerDelta(2uL, "seed", "b1", "片段一"))
        t.applyEventForTest(MobileSessionEvent.AnswerDelta(3uL, "seed", "b1", "片段二"))
        assertEquals("片段一片段二", t.turnsForTest().single().rounds.single().blocks.single().text)

        t.applyEventForTest(MobileSessionEvent.BlockFinal(4uL, "seed", "b1", "最终定稿正文", false))
        assertEquals("最终定稿正文", t.turnsForTest().single().rounds.single().blocks.single().text)
    }

    @Test
    fun `snapshot rebuilds turns, seals finished turns, and keeps active turn live`() {
        val t = timeline()
        t.applySnapshotForTest(
            MobileSessionSnapshot(
                sessionId = "seed",
                title = "测试会话",
                archived = false,
                activity = "Running",
                timelineEpoch = 1uL,
                seq = 42uL,
                tailBlocks = listOf(
                    userBlock("t1", "in1", 0uL, "历史问"),
                    answerBlock("t1", "b1", 1uL, "历史答"),
                    userBlock("t2", "in2", 2uL, "", imageCount = 2u),
                    answerBlock("t2", "b2", 3uL, "进行中答"),
                ),
                toolCalls = listOf(
                    toolCall("c_ok", "t2", "read", "Completed", """{"path":"src/App.tsx"}"""),
                    toolCall("c_fail", "t2", "exec", "Failed", """{"command":"cargo test"}"""),
                ),
                pendingInteractions = emptyList(),
            ),
        )
        val turns = t.turnsForTest()
        val finished = turns.single { it.turnId == "t1" }
        val running = turns.single { it.turnId == "t2" }

        assertTrue("历史回合应已定稿", finished.sealed)
        assertEquals("completed", finished.state)
        assertTrue(finished.rounds.single().blocks.all { it.state == "sealed" })

        assertTrue("进行中回合保持未定稿", !running.sealed)
        assertEquals("[图片 ×2]", running.userText)
        val blocks = running.orderedBlocks()
        val okTool = blocks.first { it.tool?.toolCallId == "c_ok" }.tool!!
        val failTool = blocks.first { it.tool?.toolCallId == "c_fail" }.tool!!
        assertEquals("succeeded", okTool.state)
        assertEquals("failed", failTool.state)
        assertEquals("读取", ToolFormatter.header(okTool).verb)
        assertEquals("src/App.tsx", ToolFormatter.header(okTool).rest)
        assertEquals("失败", ToolFormatter.header(failTool).verb)
        assertEquals("cargo test", ToolFormatter.header(failTool).rest)
    }

    @Test
    fun `blocks render in round then block order, not grouped by kind`() {
        val turn = TimelineTurn(
            turnId = "t1",
            turnIndex = 1,
            rounds = listOf(
                TimelineRound(
                    roundNum = 1,
                    blocks = listOf(
                        block("r1-tool", "tool", order = 1),
                        block("r1-text", "text", order = 0),
                    ),
                ),
                TimelineRound(
                    roundNum = 0,
                    blocks = listOf(
                        block("r0-order2", "text", order = 2),
                        block("r0-order0", "reasoning", order = 0),
                        block("r0-order1", "text", order = 1),
                    ),
                ),
            ),
        )
        assertEquals(
            listOf("r0-order0", "r0-order1", "r0-order2", "r1-text", "r1-tool"),
            turn.orderedBlocks().map { it.blockId },
        )
    }

    @Test
    fun `lightweight filter drops Other and reasoning blocks and strips reasoning delta`() {
        assertNull(filterLightweightEvent(MobileSessionEvent.Other(1uL, "ExecOutputDelta")))
        assertNull(
            filterLightweightEvent(
                MobileSessionEvent.TimelineAppended(
                    2uL,
                    "seed",
                    MobileBlockView("r1", "t1", 0uL, "Reasoning", "思考正文", false, null, 0uL, 0u, 0u),
                ),
            ),
        )

        val stripped = filterLightweightEvent(
            MobileSessionEvent.ReasoningDelta(3uL, "seed", "r1", "内部思考"),
        ) as MobileSessionEvent.ReasoningDelta
        assertEquals("", stripped.text)

        val kept = filterLightweightEvent(
            MobileSessionEvent.AnswerDelta(4uL, "seed", "a1", "最终回复"),
        ) as MobileSessionEvent.AnswerDelta
        assertEquals("最终回复", kept.text)
    }

    @Test
    fun `lightweight timeline omits reasoning prose and strips process blocks when turn ends`() {
        val t = timeline()
        t.applyEventForTest(MobileSessionEvent.TurnStarted(1uL, "seed", "t1", "in1", 100uL))
        t.applyEventForTest(MobileSessionEvent.TimelineAppended(2uL, "seed", userBlock("t1", "in1", 0uL, "帮我看看")))
        t.applyEventForTest(MobileSessionEvent.ReasoningDelta(3uL, "seed", "r1", "不应该被存下的思考"))
        t.applyEventForTest(
            MobileSessionEvent.ToolCallUpdated(
                4uL,
                "seed",
                toolCall("c1", "t1", "read_file", "Running", """{"path":"MainActivity.kt"}"""),
            ),
        )
        t.applyEventForTest(MobileSessionEvent.AnswerDelta(5uL, "seed", "a1", "看完了，结论如下"))

        val liveBlocks = t.turnsForTest().single().orderedBlocks()
        assertEquals(listOf("reasoning", "tool", "text"), liveBlocks.map { it.kind })
        assertNull(liveBlocks[0].text)
        assertEquals("正在思考", ToolFormatter.liveSummary(liveBlocks[0]))
        assertEquals("正在读取 MainActivity.kt", ToolFormatter.liveSummary(liveBlocks[1]))

        t.applyEventForTest(MobileSessionEvent.TurnFinished(6uL, "seed", "t1", "Completed"))
        val sealedBlocks = t.turnsForTest().single().orderedBlocks()
        assertEquals(listOf("text"), sealedBlocks.map { it.kind })
        assertEquals("sealed", sealedBlocks.single().state)
        assertEquals("看完了，结论如下", sealedBlocks.single().text)
    }
}
