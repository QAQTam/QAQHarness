package com.qaqh.harness

import com.qaqh.harness.data.core.CoreConnection
import com.qaqh.harness.data.core.SessionEvent
import com.qaqh.harness.data.core.SessionState
import com.qaqh.harness.data.core.TurnView
import com.qaqh.harness.data.core.ToolCallView
import com.qaqh.harness.data.core.filterLightweightEvent
import com.qaqh.harness.data.ringing.SessionTimeline
import com.qaqh.harness.data.ringing.TurnSegmenter
import com.qaqh.harness.data.ringing.model.TimelineBlock
import com.qaqh.harness.data.ringing.model.TimelineRound
import com.qaqh.harness.data.ringing.model.TimelineTool
import com.qaqh.harness.data.ringing.model.TimelineTurn
import com.qaqh.harness.ui.session.ToolFormatter
import com.qaqh.harness.ui.session.orderedBlocks
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.put
import kotlinx.serialization.json.putJsonObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * 时间线时序回归(v3 reducer):正文按"输入 → 思考 → 正文 → 工具"的发生顺序落位;
 * 事件重放不得把已定稿的回合复活;乱序到达的块也要正确归属。
 */
@OptIn(ExperimentalCoroutinesApi::class)
class SessionTimelineOrderingTest {

    private fun timeline(): SessionTimeline =
        SessionTimeline(
            CoreConnection(
                endpoint = "http://localhost:1",
                token = "test",
                tlsFingerprint = null,
                scope = CoroutineScope(Dispatchers.Unconfined),
            ),
            "seed",
            CoroutineScope(Dispatchers.Unconfined),
        )

    private fun inputEntry(turnId: String, blockId: String, text: String): JsonObject = buildJsonObject {
        put("kind", "input")
        putJsonObject("data") {
            put("block_id", blockId)
            put("turn_id", turnId)
            put("purpose", "trigger_turn")
            putJsonObject("content") {
                put("kind", "inline")
                putJsonObject("data") { put("text", text) }
            }
        }
    }

    private fun assistantEntry(turnId: String, blockId: String, kind: String, text: String): JsonObject =
        buildJsonObject {
            put("kind", "assistant_block")
            putJsonObject("data") {
                put("block_id", blockId)
                put("turn_id", turnId)
                put("block_kind", kind)
                putJsonObject("content") {
                    put("kind", "inline")
                    putJsonObject("data") { put("text", text) }
                }
            }
        }

    @Test
    fun `replayed turn_started keeps a sealed turn sealed`() {
        val t = timeline()
        t.applyEventForTest(SessionEvent.TurnStarted("t1"))
        t.applyEventForTest(SessionEvent.TimelineAppended(inputEntry("t1", "in1", "第一问")))
        t.applyEventForTest(SessionEvent.MessageDelta("t1", "b1", "answer", "答案"))
        t.applyEventForTest(
            SessionEvent.TurnEnded(
                "t1",
                buildJsonObject {
                    put("kind", "finished")
                    putJsonObject("data") { put("terminal", "completed") }
                },
            ),
        )
        assertTrue("前置:回合应已定稿", t.turnsForTest().single().sealed)

        // 流重订阅会重放事件:不能把定稿回合改回 running(v3 ensureTurn 幂等)
        t.applyEventForTest(SessionEvent.TurnStarted("t1"))
        val turn = t.turnsForTest().single()
        assertTrue("重放把已定稿回合复活了", turn.sealed)
        assertEquals("completed", turn.state)
        assertEquals("第一问", turn.userText)
        assertEquals("答案", turn.rounds.single().blocks.single { it.blockId == "b1" }.text)
    }

    @Test
    fun `message_delta for an unseen turn creates the turn (out-of-order arrival)`() {
        val t = timeline()
        // 事件顺序不保证 turn_started 先到(重连窗口):MessageDelta 必须自建回合归属
        t.applyEventForTest(SessionEvent.MessageDelta("t2", "b2", "answer", "先到的增量"))
        val turn = t.turnsForTest().single()
        assertEquals("t2", turn.turnId)
        assertEquals("先到的增量", turn.rounds.single().blocks.single().text)
    }

    @Test
    fun `message_delta replaces instead of appending (v3 replace semantics)`() {
        val t = timeline()
        t.applyEventForTest(SessionEvent.TurnStarted("t1"))
        t.applyEventForTest(SessionEvent.MessageDelta("t1", "b1", "answer", "片段一"))
        t.applyEventForTest(SessionEvent.MessageDelta("t1", "b1", "answer", "片段一片段二"))
        assertEquals("片段一片段二", t.turnsForTest().single().rounds.single().blocks.single().text)
    }

    @Test
    fun `bootstrap rebuilds turns from state snapshot`() {
        val t = timeline()
        t.applyBootstrapForTest(
            SessionState(
                seq = 42,
                turns = listOf(TurnView(turnId = "t1", phase = "running")),
                timeline = listOf(
                    inputEntry("t1", "in1", "快照问题"),
                    buildJsonObject {
                        put("kind", "tool_call")
                        putJsonObject("data") {
                            put("call_id", "call1")
                            put("turn_id", "t1")
                        }
                    },
                    assistantEntry("t1", "b1", "answer", "快照回答"),
                ),
                tools = listOf(
                    ToolCallView(
                        callId = "call1",
                        turnId = "t1",
                        toolName = "read_file",
                        state = buildJsonObject { put("kind", "running") },
                    ),
                ),
            ),
        )
        val turn = t.turnsForTest().single()
        assertEquals("快照问题", turn.userText)
        val blocks = turn.rounds.single().blocks
        // blockOrder = 块序(0,1,...),不是快照 seq;顺序 = timeline 发生序(tool 先于回答)
        assertEquals(listOf(0, 1), blocks.map { it.blockOrder })
        assertEquals(listOf("tool", "text"), blocks.map { it.kind })
        assertEquals("read_file", blocks.first { it.kind == "tool" }.tool?.name)
        assertEquals("running", blocks.first { it.kind == "tool" }.tool?.state)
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
    fun `turn_ended seals blocks so the markdown gate opens`() {
        val t = timeline()
        t.applyEventForTest(SessionEvent.TurnStarted("t1"))
        t.applyEventForTest(SessionEvent.TimelineAppended(inputEntry("t1", "in1", "问")))
        t.applyEventForTest(SessionEvent.MessageDelta("t1", "b1", "answer", "**markdown** 回答"))
        assertTrue(
            "前置:流式中块应为 open",
            t.turnsForTest().single().rounds.single().blocks.all { it.state == "open" },
        )
        t.applyEventForTest(
            SessionEvent.TurnEnded(
                "t1",
                buildJsonObject {
                    put("kind", "finished")
                    putJsonObject("data") { put("terminal", "completed") }
                },
            ),
        )
        val turn = t.turnsForTest().single()
        assertTrue(turn.sealed)
        assertEquals("completed", turn.state)
        assertTrue("终态块必须 sealed(markdown 渲染闸门)", turn.rounds.single().blocks.all { it.state == "sealed" })
    }

    @Test
    fun `bootstrap applies snapshot turn outcome - finished sealed, running stays live`() {
        val t = timeline()
        t.applyBootstrapForTest(
            SessionState(
                seq = 7,
                turns = listOf(
                    TurnView(
                        turnId = "t1",
                        outcome = buildJsonObject {
                            put("kind", "finished")
                            putJsonObject("data") { put("terminal", "completed") }
                        },
                    ),
                    TurnView(turnId = "t2", phase = "running"),
                ),
                timeline = listOf(
                    inputEntry("t1", "in1", "历史问"),
                    assistantEntry("t1", "b1", "answer", "历史答"),
                    inputEntry("t2", "in2", "进行中问"),
                    assistantEntry("t2", "b2", "answer", "进行中答"),
                ),
            ),
        )
        val turns = t.turnsForTest()
        val finished = turns.single { it.turnId == "t1" }
        val running = turns.single { it.turnId == "t2" }
        assertTrue("快照终态回合应 sealed(否则重进永远流式裸文本)", finished.sealed)
        assertEquals("completed", finished.state)
        assertTrue(finished.rounds.single().blocks.all { it.state == "sealed" })
        assertTrue("进行中回合保持未定稿", !running.sealed)
        assertEquals("running", running.state)
        assertTrue(running.rounds.single().blocks.all { it.state == "open" })
    }

    @Test
    fun `timeline_truncated removes recalled turns`() {
        val t = timeline()
        t.applyEventForTest(SessionEvent.TurnStarted("t1"))
        t.applyEventForTest(SessionEvent.MessageDelta("t1", "b1", "answer", "保留"))
        t.applyEventForTest(SessionEvent.TurnStarted("t2"))
        t.applyEventForTest(SessionEvent.MessageDelta("t2", "b2", "answer", "撤回"))
        t.applyEventForTest(SessionEvent.TimelineTruncated(fromTurnId = "t2", removedTurnIds = listOf("t2")))
        assertEquals(listOf("t1"), t.turnsForTest().map { it.turnId })
    }

    @Test
    fun `bootstrap completed and failed tool states match wire shape without data wrapper`() {
        val t = timeline()
        t.applyBootstrapForTest(
            SessionState(
                seq = 10,
                turns = listOf(TurnView(turnId = "t1", phase = "running")),
                timeline = listOf(
                    buildJsonObject {
                        put("kind", "tool_call")
                        putJsonObject("data") {
                            put("call_id", "c_ok")
                            put("turn_id", "t1")
                        }
                    },
                    buildJsonObject {
                        put("kind", "tool_call")
                        putJsonObject("data") {
                            put("call_id", "c_fail")
                            put("turn_id", "t1")
                        }
                    },
                ),
                tools = listOf(
                    ToolCallView(
                        callId = "c_ok",
                        turnId = "t1",
                        toolName = "read",
                        args = buildJsonObject { put("path", "src/App.tsx") },
                        state = buildJsonObject {
                            put("kind", "finished")
                            putJsonObject("outcome") { put("kind", "completed") }
                        },
                    ),
                    ToolCallView(
                        callId = "c_fail",
                        turnId = "t1",
                        toolName = "exec",
                        args = buildJsonObject { put("command", "cargo test") },
                        state = buildJsonObject {
                            put("kind", "finished")
                            putJsonObject("outcome") {
                                put("kind", "failed")
                                putJsonObject("error") {
                                    put("code", "exec_failed")
                                    put("message", "boom")
                                }
                            }
                        },
                    ),
                ),
            ),
        )
        val blocks = t.turnsForTest().single().orderedBlocks()
        val okTool = blocks[0].tool!!
        val failTool = blocks[1].tool!!
        assertEquals("succeeded", okTool.state)
        assertEquals("failed", failTool.state)
        assertEquals("boom", failTool.failure?.message)

        val okHead = com.qaqh.harness.ui.session.ToolFormatter.header(okTool)
        assertEquals("读取", okHead.verb)
        assertEquals("src/App.tsx", okHead.rest)
        val failHead = com.qaqh.harness.ui.session.ToolFormatter.header(failTool)
        assertEquals("失败", failHead.verb)
        assertEquals("cargo test", failHead.rest)
    }

    @Test
    fun `lightweight filter drops process deltas and strips reasoning text and tool output`() {
        assertNull(filterLightweightEvent(SessionEvent.ToolOutputDelta("c1", "stdout", "huge log")))
        assertNull(filterLightweightEvent(SessionEvent.ToolArgumentsDelta("c1", "t1", "read_file", "{\"path\":")))
        assertNull(
            filterLightweightEvent(
                SessionEvent.TimelineAppended(
                    buildJsonObject {
                        put("kind", "tool_result")
                        putJsonObject("data") { put("call_id", "c1") }
                    },
                ),
            ),
        )
        assertNull(
            filterLightweightEvent(
                SessionEvent.TimelineAppended(assistantEntry("t1", "r1", "reasoning", "思考正文")),
            ),
        )

        val strippedReasoning = filterLightweightEvent(
            SessionEvent.MessageDelta("t1", "r1", "reasoning", "长段内部思考"),
        ) as SessionEvent.MessageDelta
        assertEquals("", strippedReasoning.text)

        val keptAnswer = filterLightweightEvent(
            SessionEvent.MessageDelta("t1", "a1", "answer", "最终回复"),
        ) as SessionEvent.MessageDelta
        assertEquals("最终回复", keptAnswer.text)

        val keptTodo = filterLightweightEvent(
            SessionEvent.ToolDeclared("c_todo", "t1", "todo_write", buildJsonObject { }),
        ) as SessionEvent.ToolDeclared
        assertEquals("todo_write", keptTodo.toolName)

        val strippedFinish = filterLightweightEvent(
            SessionEvent.ToolFinished(
                callId = "c1",
                outcome = buildJsonObject { put("kind", "completed") },
                output = buildJsonObject { put("kind", "inline") },
            ),
        ) as SessionEvent.ToolFinished
        assertNull(strippedFinish.output)
    }

    @Test
    fun `lightweight timeline omits reasoning prose and strips process blocks when turn ends`() {
        val t = timeline()
        t.applyEventForTest(SessionEvent.TurnStarted("t1"))
        t.applyEventForTest(SessionEvent.TimelineAppended(inputEntry("t1", "in1", "帮我看看")))
        t.applyEventForTest(SessionEvent.MessageDelta("t1", "r1", "reasoning", "不应该被存下的思考"))
        t.applyEventForTest(
            SessionEvent.ToolDeclared(
                "c1",
                "t1",
                "read_file",
                buildJsonObject { put("path", "MainActivity.kt") },
            ),
        )
        t.applyEventForTest(SessionEvent.ToolOutputDelta("c1", "stdout", "大量输出"))
        t.applyEventForTest(SessionEvent.MessageDelta("t1", "a1", "answer", "看完了，结论如下"))

        // 进行中：思考块不存正文，工具输出不积累，且具备实时摘要所需的工具头信息
        val liveBlocks = t.turnsForTest().single().orderedBlocks()
        assertEquals(listOf("reasoning", "tool", "text"), liveBlocks.map { it.kind })
        assertNull(liveBlocks[0].text)
        assertEquals("", liveBlocks[1].tool?.progress)
        assertEquals("正在思考", ToolFormatter.liveSummary(liveBlocks[0]))
        assertEquals("正在读取 MainActivity.kt", ToolFormatter.liveSummary(liveBlocks[1]))

        // 回合定稿后：过程块（思考 + 工具）全部裁剪，只保留 Assistant 正文
        t.applyEventForTest(
            SessionEvent.TurnEnded(
                "t1",
                buildJsonObject {
                    put("kind", "finished")
                    putJsonObject("data") { put("terminal", "completed") }
                },
            ),
        )
        val sealedBlocks = t.turnsForTest().single().orderedBlocks()
        assertEquals(listOf("text"), sealedBlocks.map { it.kind })
        assertEquals("看完了，结论如下", sealedBlocks.single().text)
    }

    @Test
    fun `liveSummary formats verb plus noun across reasoning, tools, and todos`() {
        assertEquals("正在思考", ToolFormatter.liveSummary(block("r1", "reasoning", 0)))
        assertEquals(
            "正在创建待办",
            ToolFormatter.liveSummary(
                TimelineBlock(blockId = "t1", kind = "tool", tool = TimelineTool(toolCallId = "c1", name = "todo_write")),
            ),
        )
        assertEquals(
            "正在更新待办",
            ToolFormatter.liveSummary(
                TimelineBlock(blockId = "t2", kind = "tool", tool = TimelineTool(toolCallId = "c2", name = "todo_update")),
            ),
        )
        assertEquals(
            "正在运行 cargo test",
            ToolFormatter.liveSummary(
                TimelineBlock(
                    blockId = "t3",
                    kind = "tool",
                    tool = TimelineTool(
                        toolCallId = "c3",
                        name = "exec",
                        argsJson = """{"command":"cargo test"}""",
                        state = "running",
                    ),
                ),
            ),
        )
        assertEquals(
            "执行失败：cargo test",
            ToolFormatter.liveSummary(
                TimelineBlock(
                    blockId = "t4",
                    kind = "tool",
                    tool = TimelineTool(
                        toolCallId = "c4",
                        name = "exec",
                        argsJson = """{"command":"cargo test"}""",
                        state = "failed",
                    ),
                ),
            ),
        )
        assertEquals(
            "正在运行 cargo check",
            ToolFormatter.liveSummary(
                TimelineBlock(
                    blockId = "t5",
                    kind = "tool",
                    tool = TimelineTool(
                        toolCallId = "c5",
                        name = "exec_command",
                        argsJson = """{"cmd":"cargo check"}""",
                        state = "running",
                    ),
                ),
            ),
        )
        assertEquals(
            "正在等待命令执行",
            ToolFormatter.liveSummary(
                TimelineBlock(blockId = "t6", kind = "tool", tool = TimelineTool(toolCallId = "c6", name = "write_stdin")),
            ),
        )
    }

    @Test
    fun `turnSegmenter demotes crossed brief commentary while keeping substantive or closing-tool answers`() {
        val t = timeline()
        t.applyEventForTest(SessionEvent.TurnStarted("t1"))
        t.applyEventForTest(SessionEvent.TimelineAppended(inputEntry("t1", "in1", "分析一下")))
        // 过场短旁白，随后立即调工具
        t.applyEventForTest(SessionEvent.MessageDelta("t1", "b_pre", "answer", "I'll verify this against the code."))
        t.applyEventForTest(
            SessionEvent.ToolDeclared("c1", "t1", "read_file", buildJsonObject { put("path", "TurnView.tsx") }),
        )

        // 工具进行中：短过场被隐藏，活跃摘要指向 read_file
        val duringTool = TurnSegmenter.project(t.turnsForTest().single())
        assertTrue("被工具跨越的短过场应退出主聊天流", duringTool.visibleBlocks.isEmpty())
        assertEquals("c1", duringTool.activeWorkBlock?.tool?.toolCallId)

        // 实质性阶段结论（含代码块）即使后续又调工具也保留
        val stageCode = "```kotlin\nval x = 1\n```"
        t.applyEventForTest(SessionEvent.MessageDelta("t1", "b_code", "answer", stageCode))
        t.applyEventForTest(SessionEvent.ToolDeclared("c2", "t1", "grep_search", buildJsonObject { put("query", "foo") }))
        // 再写最终短结论，之后只调收尾工具 todo_write（CLOSING_TOOLS 不剥夺前文正式答复资格）
        t.applyEventForTest(SessionEvent.MessageDelta("t1", "b_final", "answer", "结论：一切正常。"))
        t.applyEventForTest(SessionEvent.ToolDeclared("c_todo", "t1", "todo_write", buildJsonObject { }))

        val beforeSeal = TurnSegmenter.project(t.turnsForTest().single())
        assertEquals(listOf("b_code", "b_final"), beforeSeal.visibleBlocks.map { it.blockId })
        assertEquals("c_todo", beforeSeal.activeWorkBlock?.tool?.toolCallId)

        // 回合定稿：过场短旁白与过程工具一起被裁掉，仅留实质阶段结论与最终答复
        t.applyEventForTest(
            SessionEvent.TurnEnded(
                "t1",
                buildJsonObject {
                    put("kind", "finished")
                    putJsonObject("data") { put("terminal", "completed") }
                },
            ),
        )
        val afterSeal = t.turnsForTest().single().orderedBlocks()
        assertEquals(listOf("b_code", "b_final"), afterSeal.map { it.blockId })
    }

    @Test
    fun `sealed turn falls back to last text if ended immediately after non-closing tool`() {
        val t = timeline()
        t.applyEventForTest(SessionEvent.TurnStarted("t1"))
        t.applyEventForTest(SessionEvent.MessageDelta("t1", "b1", "answer", "我先查一下日志。"))
        t.applyEventForTest(SessionEvent.ToolDeclared("c1", "t1", "exec", buildJsonObject { put("command", "ls") }))
        t.applyEventForTest(
            SessionEvent.TurnEnded(
                "t1",
                buildJsonObject {
                    put("kind", "interrupted")
                },
            ),
        )
        val blocks = t.turnsForTest().single().orderedBlocks()
        assertEquals(listOf("b1"), blocks.map { it.blockId })
    }

    private fun block(id: String, kind: String, order: Int) =
        TimelineBlock(blockId = id, blockOrder = order, kind = kind)
}
