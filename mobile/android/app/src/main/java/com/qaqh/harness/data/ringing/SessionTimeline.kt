package com.qaqh.harness.data.ringing

import com.qaqh.harness.core.ffi.MobileBlockView
import com.qaqh.harness.core.ffi.MobileSessionEvent
import com.qaqh.harness.core.ffi.MobileSessionSnapshot
import com.qaqh.harness.core.ffi.MobileToolCallView
import com.qaqh.harness.data.core.CoreConnection
import com.qaqh.harness.data.core.CoreFrame
import com.qaqh.harness.data.core.eventSeq
import com.qaqh.harness.data.core.normalizeActivity
import com.qaqh.harness.data.ringing.model.CommandAck
import com.qaqh.harness.data.ringing.model.TimelineBlock
import com.qaqh.harness.data.ringing.model.TimelineRound
import com.qaqh.harness.data.ringing.model.TimelineTool
import com.qaqh.harness.data.ringing.model.TimelineTurn
import com.qaqh.harness.data.ringing.model.TodoState
import com.qaqh.harness.data.ringing.model.ToolDisplay
import com.qaqh.harness.data.ringing.model.ToolFailure
import com.qaqh.harness.data.ringing.model.ToolMetrics
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.filter
import kotlinx.coroutines.flow.filterNotNull
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.launch
import kotlinx.coroutines.selects.select

/**
 * 单会话聊天时间线状态器（纯 RingingV3 强类型，零 V2 JSON 转换层）：
 * 直接消费 UniFFI [MobileSessionSnapshot] 与 [MobileSessionEvent]，
 * 输出形状（[TimelineTurn]/[TimelineBlock]/[TimelineTool]）保持不变。
 */
class SessionTimeline(
    private val connection: CoreConnection,
    val sessionId: String,
    private val scope: CoroutineScope,
) {
    private val _turns = MutableStateFlow<List<TimelineTurn>>(emptyList())
    val turns: StateFlow<List<TimelineTurn>> = _turns.asStateFlow()

    private val _status = MutableStateFlow<Status>(Status.Idle)
    val status: StateFlow<Status> = _status.asStateFlow()

    private val _todos = MutableStateFlow<TodoState?>(null)
    val todos: StateFlow<TodoState?> = _todos.asStateFlow()

    sealed interface Status {
        data object Idle : Status
        data object Loading : Status
        data object EndReached : Status
        data class Error(val message: String) : Status
    }

    private var lastSeq = 0L
    private var mainJob: Job? = null
    private var activeTurnId: String? = null

    private val turnsById = LinkedHashMap<String, TimelineTurn>()
    private val toolsByCall = HashMap<String, TimelineTool>()
    private val answerBuffers = HashMap<String, StringBuilder>()
    private val blockTurnById = HashMap<String, String>()

    private val _sendError = MutableStateFlow<String?>(null)
    val sendError: StateFlow<String?> = _sendError.asStateFlow()

    fun consumeSendError() {
        _sendError.value = null
    }

    fun start(onError: (String) -> Unit) {
        if (mainJob != null) return
        mainJob = scope.launch {
            val framesChan = Channel<CoreFrame>(Channel.UNLIMITED)
            val snapshotsChan = Channel<CoreConnection.Snapshot>(Channel.UNLIMITED)
            val pumper = launch {
                connection.client.frames.collect { frame ->
                    if (frame.sessionId == sessionId) framesChan.send(frame)
                }
            }
            val resyncPumper = launch {
                connection.snapshots.collect { snap ->
                    if (snap.sessionId == sessionId) snapshotsChan.send(snap)
                }
            }
            try {
                _status.value = Status.Loading
                val snapshot = connection.latestSnapshot
                    .filterNotNull()
                    .filter { it.sessionId == sessionId }
                    .first()
                applySnapshot(snapshot.snapshot)
                _status.value = Status.EndReached
                while (true) {
                    select {
                        framesChan.onReceive { frame ->
                            if (frame.seq >= lastSeq) applyEvent(frame)
                        }
                        snapshotsChan.onReceive { snap ->
                            if (snap.snapshot !== snapshot.snapshot) {
                                applySnapshot(snap.snapshot)
                            }
                        }
                    }
                }
            } catch (e: kotlinx.coroutines.CancellationException) {
                throw e
            } catch (e: Exception) {
                _status.value = Status.Error(e.message ?: e.javaClass.simpleName)
                onError(e.message ?: "timeline 初始化失败")
            } finally {
                pumper.cancel()
                resyncPumper.cancel()
            }
        }
    }

    fun stop() {
        mainJob?.cancel()
        mainJob = null
    }

    fun loadOlder() {
        if (_status.value == Status.EndReached) return
        _status.value = Status.EndReached
    }

    suspend fun send(text: String): CommandAck? {
        _sendError.value = null
        return try {
            val ack = connection.sendUserMessage(text)
            if (ack.status != "accepted") {
                _sendError.value = "命令未受理:${ack.code ?: ""} ${ack.message ?: ""}".trim()
            }
            ack
        } catch (e: kotlinx.coroutines.CancellationException) {
            throw e
        } catch (e: Exception) {
            _sendError.value = "发送失败:${e.message}"
            null
        }
    }

    /** Android 原生“选完即发”零拷贝附件发送入口。 */
    suspend fun sendAttachments(
        attachments: List<CoreConnection.FdAttachment>,
        caption: String = "",
    ): CommandAck? {
        _sendError.value = null
        return try {
            val ack = connection.sendAttachmentsFromFds(attachments, caption)
            if (ack.status != "accepted") {
                _sendError.value = "附件未受理:${ack.code ?: ""} ${ack.message ?: ""}".trim()
            }
            ack
        } catch (e: kotlinx.coroutines.CancellationException) {
            throw e
        } catch (e: Exception) {
            _sendError.value = "附件发送失败:${e.message}"
            null
        }
    }

    /** 发送内存渲染的 PDF 页面（多模态图片）给本地内核理解。 */
    suspend fun sendRenderedImages(
        pngPages: List<ByteArray>,
        caption: String,
    ): CommandAck? {
        _sendError.value = null
        return try {
            val ack = connection.sendRenderedImages(pngPages, caption)
            if (ack.status != "accepted") {
                _sendError.value = "文档未受理:${ack.code ?: ""} ${ack.message ?: ""}".trim()
            }
            ack
        } catch (e: kotlinx.coroutines.CancellationException) {
            throw e
        } catch (e: Exception) {
            _sendError.value = "文档发送失败:${e.message}"
            null
        }
    }

    // ---- 测试钩子（JVM 回归：直接灌强类型 FFI 快照与事件走真实 reducer）----

    internal fun applyEventForTest(event: MobileSessionEvent, seq: Long = event.eventSeq()) {
        lastSeq = maxOf(lastSeq, seq)
        applyEvent(event, seq)
    }

    internal fun applySnapshotForTest(snapshot: MobileSessionSnapshot) = applySnapshot(snapshot)

    internal fun turnsForTest(): List<TimelineTurn> = _turns.value

    // ---------- 快照重建 ----------

    private fun applySnapshot(snapshot: MobileSessionSnapshot) {
        lastSeq = snapshot.seq.toLong()
        turnsById.clear()
        toolsByCall.clear()
        answerBuffers.clear()
        blockTurnById.clear()

        snapshot.toolCalls.forEach { call ->
            toolsByCall[call.toolCallId] = call.toTool()
        }

        // 先按权威 ord 排序落库块，保证历史重建时序一致
        val sortedBlocks = snapshot.tailBlocks.sortedBy { it.ord }
        for (block in sortedBlocks) {
            ingestBlock(block)
        }

        // 补齐快照中尚未以块落库的工具调用
        for (call in snapshot.toolCalls) {
            val turnId = call.turnId ?: continue
            val turn = ensureTurn(turnId)
            addBlock(turn, toolBlockId(call.toolCallId), "tool", null, toolsByCall[call.toolCallId])
        }

        val activity = normalizeActivity(snapshot.activity)
        val turnIds = turnsById.keys.toList()
        activeTurnId = if (activity != "idle") turnIds.lastOrNull() else null

        // 终态定稿：非活跃回合全部置 sealed（打开 Markdown 渲染闸门）
        turnIds.forEachIndexed { idx, tid ->
            val isLastActive = idx == turnIds.lastIndex && activity != "idle"
            if (!isLastActive) {
                turnsById[tid]?.let { turnsById[tid] = sealTurn(it, "completed") }
            }
        }

        // 快照内的待办：tools 里最后一个 todo 工具的参数即现状
        snapshot.toolCalls.lastOrNull { TodoState.isTodoTool(it.toolName) }?.let { tool ->
            _todos.value = TodoState.ingestTool(null, tool.toolName, tool.argsPreview)
        }
        publishTurns()
    }

    private fun ingestBlock(block: MobileBlockView) {
        val kindLower = block.kind.lowercase()
        val turnId = block.turnId
        when {
            kindLower.contains("user") || kindLower.contains("input") -> {
                val displayText = formatUserBlockText(block)
                if (turnId == null) {
                    if (displayText.isNotBlank()) {
                        newestUnsealedTurn()?.let { addBlock(it, block.blockId, "notice", displayText) }
                    }
                    return
                }
                val turn = ensureTurn(turnId)
                turnsById[turnId] = turn.copy(userText = displayText)
            }

            kindLower.contains("reason") -> {
                val tid = turnId ?: activeTurnId ?: "turn_${block.blockId}"
                val turn = ensureTurn(tid)
                blockTurnById[block.blockId] = tid
                addBlock(turn, block.blockId, "reasoning", null)
            }

            kindLower.contains("toolcall") || kindLower.contains("tool_call") -> {
                val callId = block.toolCallId ?: return
                val tool = toolsByCall.getOrPut(callId) { TimelineTool(toolCallId = callId) }
                val tid = turnId ?: activeTurnId ?: return
                val turn = ensureTurn(tid)
                addBlock(turn, toolBlockId(callId), "tool", null, tool)
            }

            kindLower.contains("toolresult") ||
                kindLower.contains("tool_result") ||
                kindLower.contains("compaction") -> Unit

            else -> {
                val tid = turnId ?: activeTurnId ?: "turn_${block.blockId}"
                val turn = ensureTurn(tid)
                blockTurnById[block.blockId] = tid
                addBlock(turn, block.blockId, "text", block.text)
            }
        }
    }

    // ---------- 事件 reducer ----------

    private fun applyEvent(frame: CoreFrame) {
        lastSeq = maxOf(lastSeq, frame.seq)
        applyEvent(frame.event, frame.seq)
    }

    private fun applyEvent(event: MobileSessionEvent, seq: Long) {
        when (event) {
            is MobileSessionEvent.ActivityChanged -> {
                activeTurnId = event.currentTurnId
            }

            is MobileSessionEvent.TurnStarted -> {
                activeTurnId = event.turnId
                ensureTurn(event.turnId, seq)
                publishTurns()
            }

            is MobileSessionEvent.TimelineAppended -> {
                ingestBlock(event.block)
                publishTurns()
            }

            is MobileSessionEvent.AnswerDelta -> {
                val turnId = blockTurnById[event.blockId] ?: activeTurnId ?: "turn_${event.blockId}"
                blockTurnById[event.blockId] = turnId
                val cumulative = answerBuffers.getOrPut(event.blockId) { StringBuilder() }
                    .apply { append(event.text) }
                    .toString()
                mutateBlock(turnId, event.blockId, defaultKind = "text") { block ->
                    block.copy(kind = "text", text = cumulative)
                }
            }

            is MobileSessionEvent.ReasoningDelta -> {
                val turnId = blockTurnById[event.blockId] ?: activeTurnId ?: "turn_${event.blockId}"
                blockTurnById[event.blockId] = turnId
                mutateBlock(turnId, event.blockId, defaultKind = "reasoning") { block ->
                    block.copy(kind = "reasoning", text = null)
                }
            }

            is MobileSessionEvent.BlockFinal -> {
                answerBuffers.remove(event.blockId)
                val turnId = blockTurnById[event.blockId] ?: activeTurnId ?: return
                mutateBlock(turnId, event.blockId, defaultKind = "text") { block ->
                    if (block.kind == "reasoning") block.copy(text = null)
                    else block.copy(text = event.text)
                }
            }

            is MobileSessionEvent.ToolCallUpdated -> {
                val call = event.call
                val tool = call.toTool()
                toolsByCall[call.toolCallId] = tool
                val turnId = call.turnId ?: activeTurnId
                if (turnId != null) {
                    val turn = ensureTurn(turnId)
                    val blockId = toolBlockId(call.toolCallId)
                    if (turn.rounds.none { it.blocks.any { b -> b.blockId == blockId } }) {
                        addBlock(turn, blockId, "tool", null, tool)
                    } else {
                        replaceToolBlock(call.toolCallId)
                    }
                } else {
                    replaceToolBlock(call.toolCallId)
                }
                ingestTodo(call.toolName, call.argsPreview)
                publishTurns()
            }

            is MobileSessionEvent.TurnFinished -> {
                if (activeTurnId == event.turnId) activeTurnId = null
                val state = mapTurnTerminal(event.terminal)
                turnsById[event.turnId]?.let { turn ->
                    turn.rounds.forEach { round ->
                        round.blocks.forEach { block ->
                            answerBuffers.remove(block.blockId)
                            blockTurnById.remove(block.blockId)
                        }
                    }
                    turnsById[event.turnId] = sealTurn(turn, state)
                }
                publishTurns()
            }

            is MobileSessionEvent.PromptBlocked -> {
                _sendError.value = event.reason
            }

            is MobileSessionEvent.InteractionRequested,
            is MobileSessionEvent.InteractionResolved,
            is MobileSessionEvent.ResyncRequired,
            is MobileSessionEvent.Other,
            -> Unit
        }
    }

    // ---------- 待办摄取 ----------

    private fun ingestTodo(toolName: String?, argsJson: String?) {
        if (!TodoState.isTodoTool(toolName)) return
        _todos.value = TodoState.ingestTool(_todos.value, toolName, argsJson) ?: _todos.value
    }

    // ---------- 工作集操作 ----------

    private fun MobileToolCallView.toTool(): TimelineTool {
        val normalizedState = mapToolStatus(status)
        val elapsed = if (finishedAtMs != null && finishedAtMs >= startedAtMs) {
            (finishedAtMs - startedAtMs).toLong()
        } else {
            null
        }
        return TimelineTool(
            toolCallId = toolCallId,
            name = toolName,
            argsJson = argsPreview,
            state = normalizedState,
            output = null,
            display = elapsed?.let { ToolDisplay(metrics = ToolMetrics(elapsedMs = it)) },
            failure = if (normalizedState == "failed") {
                ToolFailure(code = null, message = status)
            } else {
                null
            },
        )
    }

    private fun ensureTurn(turnId: String, createdSeq: Long = 0): TimelineTurn {
        turnsById[turnId]?.let { return it }
        val turn = TimelineTurn(
            turnId = turnId,
            turnIndex = createdSeq,
            createdSeq = createdSeq,
            state = "running",
        )
        turnsById[turnId] = turn
        publishTurns()
        return turn
    }

    private fun toolBlockId(callId: String) = "tool:$callId"

    private fun sealTurn(turn: TimelineTurn, state: String): TimelineTurn {
        val visibleIds = TurnSegmenter.project(turn.copy(sealed = true)).visibleBlockIds
        turn.rounds.forEach { round ->
            round.blocks.forEach { block ->
                block.tool?.toolCallId?.let { toolsByCall.remove(it) }
            }
        }
        return turn.copy(
            sealed = true,
            state = state,
            rounds = turn.rounds.mapNotNull { round ->
                val kept = round.blocks.mapNotNull { block ->
                    if (block.blockId !in visibleIds) null
                    else block.copy(state = "sealed")
                }
                if (kept.isEmpty()) null else round.copy(blocks = kept)
            },
        )
    }

    private fun addBlock(
        turn: TimelineTurn,
        blockId: String,
        kind: String,
        text: String?,
        tool: TimelineTool? = null,
    ) {
        if (turn.rounds.any { it.blocks.any { b -> b.blockId == blockId } }) return
        val roundNum = turn.rounds.maxOfOrNull { it.roundNum } ?: 0
        val order = turn.rounds.sumOf { it.blocks.size }
        val block = TimelineBlock(
            blockId = blockId,
            blockOrder = order,
            kind = kind,
            state = "open",
            text = text,
            tool = tool,
        )
        val rounds = turn.rounds.ifEmpty { listOf(TimelineRound(roundNum = roundNum)) }
        val idx = rounds.indexOfFirst { it.roundNum == roundNum }.let { if (it >= 0) it else rounds.size }
        val round = rounds.getOrElse(idx) { TimelineRound(roundNum = roundNum) }
        val newRound = round.copy(blocks = round.blocks + block)
        val newRounds = buildList {
            addAll(rounds)
            if (idx < size) set(idx, newRound) else add(newRound)
        }
        turnsById[turn.turnId] = turn.copy(rounds = newRounds)
    }

    private fun replaceToolBlock(callId: String) {
        val tool = toolsByCall[callId] ?: return
        val blockId = toolBlockId(callId)
        turnsById.keys.toList().forEach { turnId ->
            val turn = turnsById[turnId] ?: return@forEach
            if (turn.rounds.none { it.blocks.any { b -> b.blockId == blockId } }) return@forEach
            turnsById[turnId] = turn.copy(
                rounds = turn.rounds.map { round ->
                    if (round.blocks.none { it.blockId == blockId }) round
                    else round.copy(
                        blocks = round.blocks.map { if (it.blockId == blockId) it.copy(tool = tool) else it },
                    )
                },
            )
        }
    }

    private fun mutateBlock(
        turnId: String,
        blockId: String,
        defaultKind: String = "text",
        transform: (TimelineBlock) -> TimelineBlock,
    ) {
        val turn = ensureTurn(turnId)
        if (turn.rounds.none { it.blocks.any { b -> b.blockId == blockId } }) {
            addBlock(turn, blockId, defaultKind, null)
        }
        val t = turnsById[turnId] ?: return
        turnsById[turnId] = t.copy(
            rounds = t.rounds.map { round ->
                if (round.blocks.none { it.blockId == blockId }) round
                else round.copy(
                    blocks = round.blocks.map { if (it.blockId == blockId) transform(it) else it },
                )
            },
        )
        publishTurns()
    }

    private fun newestUnsealedTurn(): TimelineTurn? =
        turnsById.values.lastOrNull { !it.sealed }

    private fun publishTurns() {
        _turns.value = turnsById.values.toList()
    }

    private companion object {
        fun formatUserBlockText(block: MobileBlockView): String {
            val badges = buildList {
                if (block.imageCount > 0u) add("[图片 ×${block.imageCount}]")
                if (block.attachmentCount > 0u) add("[附件 ×${block.attachmentCount}]")
            }.joinToString(" ")
            val trimmed = block.text.trim()
            return when {
                trimmed.isEmpty() -> badges
                badges.isEmpty() -> trimmed
                else -> "$badges\n$trimmed"
            }
        }

        fun mapTurnTerminal(raw: String): String {
            val lower = raw.lowercase()
            return when {
                lower.contains("fail") -> "failed"
                lower.contains("cancel") -> "cancelled"
                lower.contains("interrupt") -> "interrupted"
                else -> "completed"
            }
        }

        fun mapToolStatus(raw: String): String {
            val lower = raw.lowercase()
            return when {
                lower.contains("await") || lower.contains("wait") -> "waiting"
                lower.contains("run") -> "running"
                lower.contains("cancel") -> "cancelled"
                lower.contains("fail") || lower.contains("error") -> "failed"
                lower.contains("complete") || lower.contains("succeed") || lower.contains("done") -> "succeeded"
                lower.contains("yield") -> "backgrounded"
                else -> "prepared"
            }
        }
    }
}
