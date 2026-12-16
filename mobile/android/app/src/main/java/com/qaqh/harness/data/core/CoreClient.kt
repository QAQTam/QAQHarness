package com.qaqh.harness.data.core

import com.qaqh.harness.core.ffi.CoreException
import com.qaqh.harness.core.ffi.MobileAskAnswer
import com.qaqh.harness.core.ffi.MobileEventListener
import com.qaqh.harness.core.ffi.MobileHost
import com.qaqh.harness.core.ffi.MobileImageRef
import com.qaqh.harness.core.ffi.MobilePermissionScope
import com.qaqh.harness.core.ffi.MobileSessionEvent
import com.qaqh.harness.core.ffi.MobileSessionSnapshot
import com.qaqh.harness.core.ffi.MobileSubscription
import com.qaqh.harness.core.ffi.MobileToolBridge
import com.qaqh.harness.core.ffi.MobileUploadedBlob
import com.qaqh.harness.core.ffi.ProviderCatalogSnapshot
import com.qaqh.harness.core.ffi.SubscriptionAttached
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

/**
 * 强类型 V3 减负过滤器：直接在 [MobileSessionEvent] 上做轻量裁剪，零 JSON 转换层。
 * - 丢弃 [MobileSessionEvent.Other]
 * - 思考增量剥离正文（只保留阶段占位供“正在思考”摘要）
 * - 时间线落库块丢弃纯思考/工具输出/压缩块
 */
internal fun filterLightweightEvent(event: MobileSessionEvent): MobileSessionEvent? = when (event) {
    is MobileSessionEvent.Other -> null

    is MobileSessionEvent.ReasoningDelta ->
        if (event.text.isEmpty()) event else event.copy(text = "")

    is MobileSessionEvent.TimelineAppended -> {
        val kindLower = event.block.kind.lowercase()
        when {
            kindLower.contains("reason") ||
                kindLower.contains("toolresult") ||
                kindLower.contains("tool_result") ||
                kindLower.contains("compaction") -> null
            else -> event
        }
    }

    else -> event
}

internal fun MobileSessionEvent.eventSeq(): Long = when (this) {
    is MobileSessionEvent.ActivityChanged -> seq.toLong()
    is MobileSessionEvent.TurnStarted -> seq.toLong()
    is MobileSessionEvent.TurnFinished -> seq.toLong()
    is MobileSessionEvent.AnswerDelta -> seq.toLong()
    is MobileSessionEvent.ReasoningDelta -> seq.toLong()
    is MobileSessionEvent.BlockFinal -> seq.toLong()
    is MobileSessionEvent.TimelineAppended -> seq.toLong()
    is MobileSessionEvent.ToolCallUpdated -> seq.toLong()
    is MobileSessionEvent.InteractionRequested -> seq.toLong()
    is MobileSessionEvent.InteractionResolved -> seq.toLong()
    is MobileSessionEvent.PromptBlocked -> seq.toLong()
    is MobileSessionEvent.ResyncRequired -> seq.toLong()
    is MobileSessionEvent.Other -> seq.toLong()
}

internal fun normalizeActivity(raw: String): String = when (raw.lowercase()) {
    "running", "working" -> "running"
    "waitinguser", "waiting_user" -> "waiting_user"
    "cancelling" -> "cancelling"
    else -> "idle"
}

data class CoreFrame(val sessionId: String, val seq: Long, val event: MobileSessionEvent)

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
 * 零 V2 JSON 转换层：直接向 [CoreConnection] / [com.qaqh.harness.data.ringing.SessionTimeline]
 * 暴露 UniFFI 强类型 [MobileSessionSnapshot] 与 [MobileSessionEvent]。
 */
class CoreClient(
    private val scope: CoroutineScope,
    private val toolBridge: MobileToolBridge? = null,
) {

    @Volatile
    private var host: MobileHost? = null

    private val subscriptions = ConcurrentHashMap<String, MobileSubscription>()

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
        toolBridge?.let { bridge ->
            runCatching { booted.registerToolBridge(bridge) }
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

    /** 通知本地内核宿主机网络切换，触发双后端互联路径重探。 */
    fun notifyNetworkChanged(): Long =
        runCatching { host?.notifyNetworkChanged()?.toLong() ?: 0L }.getOrDefault(0L)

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
                val filtered = filterLightweightEvent(event) ?: return
                rawFrames.trySend(CoreFrame(sessionId, filtered.eventSeq(), filtered))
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

    suspend fun snapshot(
        sessionId: String,
        tailBlocks: UInt = 80u,
        tailTurns: UInt = 30u,
    ): MobileSessionSnapshot = withContext(Dispatchers.IO) {
        guarded { h().sessionSnapshot(sessionId, tailBlocks, tailTurns) }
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

    suspend fun uploadSessionBlob(
        sessionId: String,
        mimeType: String,
        bytes: ByteArray,
    ): MobileUploadedBlob = withContext(Dispatchers.IO) {
        guarded { h().uploadSessionBlob(sessionId, mimeType, bytes) }
    }

    suspend fun sendPromptWithMedia(
        sessionId: String,
        text: String,
        images: List<MobileImageRef>,
        attachmentHashes: List<String>,
    ): CommandAck = withContext(Dispatchers.IO) {
        val inputId = "in_${UUID.randomUUID().toString().replace("-", "")}"
        val accepted = guarded {
            h().sendPromptWithMedia(sessionId, inputId, text, images, attachmentHashes)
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

    // ── 内部工具 ──

    private fun h(): MobileHost = host ?: throw CoreTransportException(
        CoreException.Runtime(detail = "local mobile host not booted"),
    )

    private inline fun <T> guarded(block: () -> T): T = try {
        block()
    } catch (e: CoreException) {
        throw CoreTransportException(e)
    }

    private fun parseAskAnswers(answersJson: String): List<MobileAskAnswer> {
        val parsed = runCatching { CoreJson.parseToJsonElement(answersJson) }.getOrNull()
        return when (parsed) {
            is JsonArray -> parsed.mapNotNull { elem ->
                val item = elem as? JsonObject ?: return@mapNotNull null
                val qid = ((item["questionId"] ?: item["question_id"] ?: item["id"]) as? JsonPrimitive)
                    ?.content?.trim()?.takeIf { it.isNotEmpty() } ?: return@mapNotNull null
                val values = when (val ans = item["answers"] ?: item["answer"]) {
                    is JsonArray -> ans.mapNotNull { (it as? JsonPrimitive)?.content }
                    is JsonPrimitive -> listOf(ans.content)
                    else -> emptyList()
                }
                MobileAskAnswer(questionId = qid, answers = values)
            }
            is JsonObject -> parsed.entries.map { (k, v) ->
                val values = when (v) {
                    is JsonArray -> v.mapNotNull { (it as? JsonPrimitive)?.content }
                    is JsonPrimitive -> listOf(v.content)
                    else -> listOf(v.toString())
                }
                MobileAskAnswer(questionId = k, answers = values)
            }
            else -> emptyList()
        }
    }
}
