package com.qaqh.harness.data.ringing

import com.qaqh.harness.data.ringing.model.SessionListEntry
import kotlinx.serialization.builtins.ListSerializer
import kotlinx.serialization.json.Json
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * backend-fix 前后两代 daemon 的 session.list / approvals wire 形状兼容回归：
 * 新代 `running:bool` → `status` 8 态词表（last_summary 删除，新增 title）；
 * approvals 对 device 身份返回 challenges 数组（admin 仍是 pending_* 双键）。
 */
class SessionListEntryCompatTest {

    private val json = Json {
        ignoreUnknownKeys = true
        encodeDefaults = true
        explicitNulls = false
    }

    @Test
    fun `new daemon status vocabulary parses and derives working`() {
        val entry = json.decodeFromString(
            SessionListEntry.serializer(),
            """{"session_id":"s1","status":"working","title":"修复登录页","turn_count":3}""",
        )
        assertEquals("working", entry.runStatus)
        assertTrue(entry.isWorking)
        assertEquals("修复登录页", entry.displayTitle)
        assertFalse(entry.running) // 旧字段缺失，serde 缺键恒 false——判定必须走 runStatus
    }

    @Test
    fun `legacy daemon running bool falls back`() {
        val entry = json.decodeFromString(
            SessionListEntry.serializer(),
            """{"session_id":"s1","running":true,"last_summary":"旧摘要"}""",
        )
        assertTrue(entry.isWorking)
        assertEquals("旧摘要", entry.displayTitle)
    }

    @Test
    fun `legacy idle entry is not working`() {
        val entry = json.decodeFromString(
            SessionListEntry.serializer(),
            """{"session_id":"s1","running":false}""",
        )
        assertEquals("not_running", entry.runStatus)
        assertFalse(entry.isWorking)
    }

    @Test
    fun `waiting states map to runStatus for ui`() {
        val entry = json.decodeFromString(
            SessionListEntry.serializer(),
            """{"session_id":"s1","status":"waiting_permission"}""",
        )
        assertEquals("waiting_permission", entry.runStatus)
        assertFalse(entry.isWorking)
    }

    @Test
    fun `session list array decodes with unknown keys tolerated`() {
        val list = json.decodeFromString(
            ListSerializer(SessionListEntry.serializer()),
            """[{"session_id":"s1","status":"idle","effort":"high","mode":"auto","skills":[]},
                {"session_id":"s2","running":true}]""",
        )
        assertEquals(2, list.size)
        assertEquals("idle", list[0].runStatus)
        assertTrue(list[1].isWorking)
    }

    @Test
    fun `v4 session run status vocabulary parses running waiting_user cancelling`() {
        val running = json.decodeFromString(
            SessionListEntry.serializer(),
            """{"session_id":"s1","status":"running"}""",
        )
        assertTrue(running.isWorking)
        assertFalse(running.isWaiting)

        val waiting = json.decodeFromString(
            SessionListEntry.serializer(),
            """{"session_id":"s2","status":"waiting_user"}""",
        )
        assertFalse(waiting.isWorking)
        assertTrue(waiting.isWaiting)

        val cancelling = json.decodeFromString(
            SessionListEntry.serializer(),
            """{"session_id":"s3","status":"cancelling"}""",
        )
        assertFalse(cancelling.isWorking)
        assertFalse(cancelling.isWaiting)
    }
}
