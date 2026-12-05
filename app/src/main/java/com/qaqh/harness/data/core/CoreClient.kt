package com.qaqh.harness.data.core

import com.qaqh.harness.core.ffi.CoreException
import com.qaqh.harness.core.ffi.MobileAskAnswer
import com.qaqh.harness.core.ffi.MobileBlockView
import com.qaqh.harness.core.ffi.MobileEventListener
import com.qaqh.harness.core.ffi.MobileHost
import com.qaqh.harness.core.ffi.MobileInteractionView
import com.qaqh.harness.core.ffi.MobilePermissionScope
import com.qaqh.harness.core.ffi.MobileSessionEvent
import com.qaqh.harness.core.ffi.MobileSessionSnapshot
import com.qaqh.harness.core.ffi.MobileSubscription
import com.qaqh.harness.core.ffi.MobileToolCallView
import com.qaqh.harness.core.ffi.ProviderCatalogSnapshot
import com.qaqh.harness.core.ffi.SubscriptionAttached
import com.qaqh.harness.data.ringing.model.ApprovalChallenge
import com.qaqh.harness.data.ringing.model.CommandAck
import com.qaqh.harness.data.ringing.model.SessionListEntry
import com.qaqh.harness.data.ringing.model.WorkspaceEntry
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.flow.MutableSharedFlow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.SharedFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.put
import java.util.UUID
import java.util.concurrent.ConcurrentHashMap

/** 轻量流状态投影（与 CoreConnection 契约对齐）。 */
sealed interface StreamStatus {
    data object Connecting : StreamStatus
    data class Open(val serverEpoch: String, val cursor: String?) : StreamStatus
    data class Reconnecting(val retryMs: Long, val reason: String?) : StreamStatus
    data class Closed(val reason: String) : StreamStatus
}

/** 进程内本地内核“租约”元数据。 */
data class LeaseState(
    val serverEpoch: String,
    val clientSessionId: String,
)

internal fun filterLightweightEvent(event: SessionEvent): SessionEvent? = when (event) {
    is SessionEvent.ToolOutputDelta,
    is SessionEvent.ToolArgumentsDelta,
    is SessionEvent.ExecSessionStarted,
    is SessionEvent.ExecSessionStateChanged,
    is SessionEvent.ExecSessionOutputDelta,
    is SessionEvent.ExecSessionFinished,
    is SessionEvent.SubagentUpdated,
    -> null

    is SessionEvent.MessageDelta ->
        if (event.blockKind == "reasoning") event.copy(text = "") else event

    is SessionEvent.ToolFinished ->
        if (event.output != null) event.copy(output = null) else event

    is SessionEvent.TimelineAppended -> when (event.entry.str("kind")) {
        "tool_result", "compaction" -> null
        "assistant_block" ->
            if (event.entry.obj("data")?.str("block_kind") == "reasoning") null else event
        else -> event
    }

    else -> event
}

data class CoreFrame(val sessionId: String, val seq: Long, val event: SessionEvent)

data class CoreReset(val sessionId: String, val reason: String)

data class CoreStatus(val sessionId: String, val status: StreamStatus) {
    val isOpen: Boolean get() = status is StreamStatus.Open
}

class CoreTransportException(val error: CoreException) :
    Exception(error.message ?: error::class.simpleName) {
    val code: String? get() = (error as? CoreException.Rpc)?.code
    val httpStatus: Int? get() = null
    val isUnauthorized: Boolean get() = false
}

/**
 * 进程内无头 RingingV3 后端（[MobileHost]）的 Kotlin 异步桥接层。
 */
class CoreClient(private val scope: CoroutineScope) {

    @Volatile
    private var host: MobileHost? = null

    private val subscriptions = ConcurrentHashMap<String, MobileSubscription>()
    private val activeTurnBySession = ConcurrentHashMap<String, String>()
    private val answerBuffers = ConcurrentHashMap<String, StringBuilder>()

    private val connected = MutableStateFlow(false)
    val isConnected: StateFlow<Boolean> = connected.asStateFlow()

    private val rawFrames = Channel<CoreFrame>(Channel.UNLIMITED)
    private val _frames = MutableSharedFlow<CoreFrame>(
        extraBufferCapacity = 1024,
        onBufferOverflow = kotlinx.coroutines.channels.BufferOverflow.SUSPEND,
    )
    val frames: SharedFlow<CoreFrame> = _frames

    private val _statuses = MutableSharedFlow<CoreStatus>(extraBufferCapacity = 64)
    val statuses: SharedFlow<CoreStatus> = _statuses

    private val _resets = MutableSharedFlow<CoreReset>(extraBufferCapacity = 16)
    val resets: SharedFlow<CoreReset> = _resets

    @Volatile
    private var pumpStarted = false

    // ── 生命周期 ──

    /** 启动进程内无头 Rust 内核；[baseUrl] 为 Android 私有 data_root 路径。 */
    suspend fun connect(baseUrl: String, deviceToken: String, tlsFingerprint: String?) {
        if (host != null) return
        val dataRoot = baseUrl.trim().ifEmpty { error("data_root must not be empty") }
        val osUser = deviceToken.trim().ifEmpty { "android-local" }
        val booted = withContext(Dispatchers.IO) {
            guarded { MobileHost.boot(dataRoot = dataRoot, osUser = osUser) }
        }
        host = booted
        connected.value = true
        if (!pumpStarted) {
            pumpStarted = true
            scope.launch {
                for (frame in rawFrames) _frames.emit(frame)
            }
        }
    }

    fun shutdown() {
        subscriptions.values.forEach { runCatching { it.cancel() } }
        subscriptions.clear()
        runCatching { host?.shutdown() }
        host = null
        connected.value = false
    }

    // ── 流编排 ──

    suspend fun attach(sessionId: String): CommandAck =
        CommandAck(commandId = "local-attach-$sessionId", status = "accepted")

    suspend fun activateStream(sessionId: String) = withContext(Dispatchers.IO) {
        deactivateStream(sessionId)
        val listener = object : MobileEventListener {
            override fun onAttached(info: SubscriptionAttached) {
                _statuses.tryEmit(
                    CoreStatus(
                        sessionId = sessionId,
                        status = StreamStatus.Open(
                            serverEpoch = "local-${info.timelineEpoch}",
                            cursor = info.attachSeq.toString(),
                        ),
                    ),
                )
                if (info.gap) {
                    _resets.tryEmit(CoreReset(sessionId, "replay_gap"))
                }
            }

            override fun onEvent(event: MobileSessionEvent) {
                if (event is MobileSessionEvent.ResyncRequired) {
                    _resets.tryEmit(CoreReset(sessionId, event.reason))
                    return
                }
                val (seq, projected) = projectEvent(event) ?: return
                val filtered = filterLightweightEvent(projected) ?: return
                rawFrames.trySend(CoreFrame(sessionId, seq, filtered))
            }

            override fun onClosed(reason: String) {
                _statuses.tryEmit(CoreStatus(sessionId, StreamStatus.Closed(reason)))
            }
        }
        val sub = guarded { h().subscribeSession(sessionId, 0uL, listener) }
        subscriptions[sessionId] = sub
    }

    suspend fun deactivateStream(sessionId: String) {
        subscriptions.remove(sessionId)?.let { runCatching { it.cancel() } }
    }

    suspend fun bootstrap(sessionId: String): SessionBootstrap = withContext(Dispatchers.IO) {
        val snap = guarded { h().sessionSnapshot(sessionId, 80u, 30u) }
        projectSnapshot(snap)
    }

    suspend fun leaseState(): LeaseState? = host?.let {
        LeaseState(serverEpoch = "local-v3", clientSessionId = "android-local")
    }

    // ── 查询 ──

    suspend fun sessionList(): List<SessionListEntry> = withContext(Dispatchers.IO) {
        val items = guarded { h().listSessions(includeArchived = false) }
        items.map { s ->
            SessionListEntry(
                sessionId = s.id,
                createdAt = s.updatedAtMs.toLong(),
                updatedAt = s.updatedAtMs.toLong(),
                title = s.title,
                archived = s.archived,
            )
        }
    }

    suspend fun workspaceList(): List<WorkspaceEntry> = emptyList()

    suspend fun sessionActivity(): JsonElement = buildJsonObject {
        val health = withContext(Dispatchers.IO) { guarded { h().health() } }
        put("uptime_ms", health.uptimeMs.toLong())
        put("peers", health.peers.toLong())
    }

    suspend fun todoStatus(sessionId: String): JsonElement = buildJsonObject {}

    // ── 命令 ──

    suspend fun respondToolPermission(
        sessionId: String,
        toolCallId: String,
        approved: Boolean,
    ): CommandAck = withContext(Dispatchers.IO) {
        guarded {
            if (approved) {
                h().approveInteraction(sessionId, toolCallId, MobilePermissionScope.ONCE)
            } else {
                h().rejectInteraction(sessionId, toolCallId, "rejected by user")
            }
        }
        CommandAck(commandId = "perm-$toolCallId", status = "accepted")
    }

    suspend fun respondAsk(
        sessionId: String,
        interactionId: String,
        answersJson: String,
    ): CommandAck = withContext(Dispatchers.IO) {
        val answers = parseAskAnswers(answersJson)
        guarded { h().answerInteraction(sessionId, interactionId, answers) }
        CommandAck(commandId = "ask-$interactionId", status = "accepted")
    }

    suspend fun dismissAsk(sessionId: String, interactionId: String): CommandAck =
        withContext(Dispatchers.IO) {
            guarded { h().rejectInteraction(sessionId, interactionId, "dismissed") }
            CommandAck(commandId = "ask-dismiss-$interactionId", status = "accepted")
        }

    suspend fun sendMessage(
        sessionId: String,
        text: String,
        inlineAttachments: List<String> = emptyList(),
    ): CommandAck = withContext(Dispatchers.IO) {
        val inputId = "in_${UUID.randomUUID().toString().replace("-", "")}"
        val accepted = guarded {
            h().sendPrompt(sessionId, inputId, text, inlineAttachments)
        }
        CommandAck(commandId = accepted, status = "accepted")
    }

    suspend fun createSession(
        cwd: String? = null,
        title: String? = null,
        toolMode: String? = null,
    ): CommandAck = withContext(Dispatchers.IO) {
        val created = guarded { h().createSession(title?.trim()?.ifEmpty { null }) }
        CommandAck(
            commandId = "create-${created.id}",
            status = "accepted",
            result = buildJsonObject { put("session_id", created.id) },
        )
    }

    suspend fun moveSessionToWorkspace(sessionId: String, workspaceId: String): CommandAck =
        CommandAck(commandId = "ws-move-$sessionId", status = "accepted")

    suspend fun detachSessionFromWorkspace(sessionId: String): CommandAck =
        CommandAck(commandId = "ws-detach-$sessionId", status = "accepted")

    suspend fun setSessionArchived(sessionId: String, archived: Boolean): CommandAck =
        withContext(Dispatchers.IO) {
            if (archived) {
                guarded { h().archiveSession(sessionId) }
            }
            CommandAck(commandId = "archive-$sessionId", status = "accepted")
        }

    suspend fun cancelTurn(sessionId: String, turnId: String?): CommandAck =
        withContext(Dispatchers.IO) {
            guarded { h().cancelTurn(sessionId) }
            CommandAck(commandId = "cancel-$sessionId", status = "accepted")
        }

    // ── device 审批面（本地嵌入式内核无远端 device challenge） ──

    suspend fun deviceChallenges(sessionId: String): List<ApprovalChallenge> = emptyList()

    suspend fun respondDeviceApproval(
        sessionId: String,
        challengeId: String,
        decision: String,
        payloadJson: String? = null,
    ): CommandAck = respondToolPermission(sessionId, challengeId, decision == "approve")

    suspend fun contentText(contentRef: String): String = contentRef

    // ── Android 原生扩展面（零拷贝 SAF FD + Provider 配置） ──

    suspend fun readAttachmentFd(fd: Int, maxBytes: Long = 0L): ByteArray =
        withContext(Dispatchers.IO) {
            guarded { h().readAttachmentFd(fd, maxBytes.toULong()) }
        }

    suspend fun listProviders(): ProviderCatalogSnapshot = withContext(Dispatchers.IO) {
        guarded { h().listProviders() }
    }

    suspend fun upsertProvider(providerJson: String, expectedRevision: ULong) =
        withContext(Dispatchers.IO) {
            guarded { h().upsertProvider(providerJson, expectedRevision) }
        }

    suspend fun deleteProvider(providerId: String, expectedRevision: ULong) =
        withContext(Dispatchers.IO) {
            guarded { h().deleteProvider(providerId, expectedRevision) }
        }

    suspend fun upsertProviderModel(
        providerId: String,
        modelJson: String,
        expectedRevision: ULong,
    ) = withContext(Dispatchers.IO) {
        guarded { h().upsertProviderModel(providerId, modelJson, expectedRevision) }
    }

    suspend fun setDefaultModel(providerId: String, modelId: String, expectedRevision: ULong) =
        withContext(Dispatchers.IO) {
            guarded { h().setDefaultModel(providerId, modelId, expectedRevision) }
        }

    // ── 内部投影 ──

    private fun h(): MobileHost = host ?: throw CoreTransportException(
        CoreException.Runtime(detail = "local mobile host not booted"),
    )

    private inline fun <T> guarded(block: () -> T): T = try {
        block()
    } catch (e: CoreException) {
        throw CoreTransportException(e)
    }

    private fun projectSnapshot(snap: MobileSessionSnapshot): SessionBootstrap {
        val timeline = snap.tailBlocks.map { block -> projectBlockEntry(block) }
        val tools = snap.toolCalls.map { call -> projectToolCall(call) }
        val interactions = snap.pendingInteractions.map { interaction -> projectInteraction(interaction) }
        val activity = normalizeActivity(snap.activity)
        val distinctTurnIds = snap.tailBlocks.mapNotNull { it.turnId }.distinct()
        val turns = distinctTurnIds.mapIndexed { idx, tid ->
            val isLastActive = idx == distinctTurnIds.lastIndex && activity != "idle"
            TurnView(
                turnId = tid,
                phase = if (isLastActive) "running" else null,
                outcome = if (isLastActive) null else buildJsonObject {
                    put("kind", "finished")
                    put("data", buildJsonObject { put("terminal", "completed") })
                },
            )
        }
        return SessionBootstrap(
            schema = "ringing.v3.mobile",
            version = 3,
            serverEpoch = "local-${snap.timelineEpoch}",
            sessionId = snap.sessionId,
            state = SessionState(
                sessionId = snap.sessionId,
                seq = snap.seq.toLong(),
                activity = activity,
                title = snap.title,
                turns = turns,
                timeline = timeline,
                tools = tools,
                interactions = interactions,
            ),
        )
    }

    private fun projectBlockEntry(b: MobileBlockView): JsonElement {
        val kindLower = b.kind.lowercase()
        val inlineContent = buildJsonObject {
            put("kind", "inline")
            put("data", buildJsonObject { put("text", b.text) })
        }
        val turnId = b.turnId ?: "turn_${b.blockId}"
        return buildJsonObject {
            when {
                kindLower.contains("user") || kindLower.contains("input") -> {
                    put("kind", "input")
                    put(
                        "data",
                        buildJsonObject {
                            put("block_id", b.blockId)
                            put("turn_id", turnId)
                            put("content", inlineContent)
                        },
                    )
                }
                kindLower.contains("reason") -> {
                    put("kind", "assistant_block")
                    put(
                        "data",
                        buildJsonObject {
                            put("block_id", b.blockId)
                            put("turn_id", turnId)
                            put("block_kind", "reasoning")
                            put("content", inlineContent)
                        },
                    )
                }
                else -> {
                    put("kind", "assistant_block")
                    put(
                        "data",
                        buildJsonObject {
                            put("block_id", b.blockId)
                            put("turn_id", turnId)
                            put("block_kind", "answer")
                            put("content", inlineContent)
                        },
                    )
                }
            }
        }
    }

    private fun projectToolCall(t: MobileToolCallView): ToolCallView = ToolCallView(
        callId = t.toolCallId,
        turnId = t.turnId,
        toolName = t.toolName,
        args = t.argsPreview?.let { JsonPrimitive(it) },
        state = buildJsonObject { put("kind", t.status.lowercase()) },
    )

    private fun projectInteraction(i: MobileInteractionView): InteractionView = InteractionView(
        interactionId = i.interactionId,
        callId = i.toolCallId,
        turnId = i.turnId,
        kind = i.kind.lowercase(),
        request = buildJsonObject {
            put("title", i.title)
            put("summary", i.body)
            put("options", JsonArray(i.options.map(::JsonPrimitive)))
        },
    )

    private fun projectEvent(event: MobileSessionEvent): Pair<Long, SessionEvent>? = when (event) {
        is MobileSessionEvent.ActivityChanged -> {
            if (event.currentTurnId != null) {
                activeTurnBySession[event.sessionId] = event.currentTurnId
            } else {
                activeTurnBySession.remove(event.sessionId)
            }
            event.seq.toLong() to SessionEvent.ActivityChanged(
                activity = normalizeActivity(event.activity),
                currentTurnId = event.currentTurnId,
            )
        }
        is MobileSessionEvent.TurnStarted -> {
            activeTurnBySession[event.sessionId] = event.turnId
            event.seq.toLong() to SessionEvent.TurnStarted(
                turnId = event.turnId,
                inputId = event.inputId,
            )
        }
        is MobileSessionEvent.TurnFinished -> {
            activeTurnBySession.remove(event.sessionId)
            val termLower = event.terminal.lowercase()
            val kind = when {
                termLower.contains("fail") -> "failed"
                termLower.contains("cancel") -> "cancelled"
                else -> "completed"
            }
            event.seq.toLong() to SessionEvent.TurnEnded(
                turnId = event.turnId,
                outcome = buildJsonObject {
                    put("kind", kind)
                    if (kind == "failed") put("message", event.terminal)
                },
            )
        }
        is MobileSessionEvent.AnswerDelta -> {
            val cumulative = synchronized(answerBuffers) {
                val sb = answerBuffers.getOrPut(event.blockId) { StringBuilder() }
                sb.append(event.text)
                sb.toString()
            }
            event.seq.toLong() to SessionEvent.MessageDelta(
                turnId = activeTurnBySession[event.sessionId] ?: "",
                blockId = event.blockId,
                blockKind = "answer",
                text = cumulative,
            )
        }
        is MobileSessionEvent.ReasoningDelta -> event.seq.toLong() to SessionEvent.MessageDelta(
            turnId = activeTurnBySession[event.sessionId] ?: "",
            blockId = event.blockId,
            blockKind = "reasoning",
            text = event.text,
        )
        is MobileSessionEvent.InteractionRequested -> event.seq.toLong() to SessionEvent.InteractionRequested(
            interaction = projectInteraction(event.interaction),
        )
        is MobileSessionEvent.InteractionResolved -> event.seq.toLong() to SessionEvent.InteractionResolved(
            interactionId = event.interactionId,
            status = event.resolution.lowercase(),
        )
        else -> null
    }

    private fun normalizeActivity(raw: String): String = when (raw.lowercase()) {
        "running", "working" -> "running"
        "waitinguser", "waiting_user" -> "waiting_user"
        "cancelling" -> "cancelling"
        else -> "idle"
    }

    private fun parseAskAnswers(answersJson: String): List<MobileAskAnswer> {
        val parsed = runCatching { CoreJson.parseToJsonElement(answersJson) }.getOrNull()
        val obj = parsed as? JsonObject ?: return emptyList()
        return obj.entries.map { (k, v) ->
            val values = when (v) {
                is JsonArray -> v.mapNotNull { (it as? JsonPrimitive)?.content }
                is JsonPrimitive -> listOf(v.content)
                else -> listOf(v.toString())
            }
            MobileAskAnswer(questionId = k, answers = values)
        }
    }
}
