package com.qaqh.harness.data.core

import android.os.ParcelFileDescriptor
import com.qaqh.harness.data.device.DocumentHelper
import com.qaqh.harness.core.ffi.MobileImageRef
import com.qaqh.harness.core.ffi.MobileInteractionView
import com.qaqh.harness.core.ffi.MobileSessionEvent
import com.qaqh.harness.core.ffi.MobileSessionSnapshot
import com.qaqh.harness.core.ffi.MobileToolBridge
import com.qaqh.harness.data.ringing.model.CommandAck
import com.qaqh.harness.data.ringing.model.InteractionKinds
import com.qaqh.harness.data.ringing.model.InteractionRequested
import com.qaqh.harness.data.ringing.model.InteractionResolved
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableSharedFlow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.SharedFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.put
import java.nio.ByteBuffer
import java.nio.charset.CodingErrorAction
import kotlin.math.min

/**
 * FFI 传输层之上的会话级编排：
 * - 直接消费 UniFFI 强类型 [MobileSessionSnapshot] 与 [MobileSessionEvent]（零 V2 JSON 转换层）
 * - 连接状态机 [State]（四态，Home/Settings/Service 复用）
 * - 交互/活动投影 [SessionEvent]（ConnectionService 的审批/活动通知源）
 * - 命令面（sendUserMessage / sendAttachmentsFromFds / 审批应答）
 */
class CoreConnection(
    private val endpoint: String,
    private val token: String,
    private val tlsFingerprint: String?,
    private val scope: CoroutineScope,
    toolBridge: MobileToolBridge? = null,
) {
    sealed interface State {
        data object Disconnected : State
        data object Connecting : State
        data class Connected(
            val serverEpoch: String,
            val clientSessionId: String,
        ) : State

        data class Failed(
            val reason: String,
            val unauthorized: Boolean = false,
        ) : State
    }

    /** 从会话流投影出的交互/活动事件（ConnectionService 消费）。 */
    sealed interface SessionEvent {
        data class Activity(val state: String, val turnId: String?) : SessionEvent

        data class InteractionRequested(val requested: com.qaqh.harness.data.ringing.model.InteractionRequested) : SessionEvent

        data class PendingInteractionsReplaced(
            val sessionId: String,
            val interactions: List<com.qaqh.harness.data.ringing.model.InteractionRequested>,
        ) : SessionEvent

        data class InteractionResolved(
            val resolved: com.qaqh.harness.data.ringing.model.InteractionResolved,
            val causationCommandId: String?,
        ) : SessionEvent

        data class InteractionExpired(val interactionId: String, val reason: String?) : SessionEvent

        data class SessionTitle(val title: String?) : SessionEvent
    }

    /** 强类型 V3 会话快照 + seq 水位。 */
    data class Snapshot(val sessionId: String, val snapshot: MobileSessionSnapshot, val seq: Long)

    /** 脱离于 SAF ContentResolver 的只读文件描述符载荷（所有权移交 Rust 零拷贝读取后自动关闭）。 */
    data class FdAttachment(
        val fd: Int,
        val displayName: String,
        val mimeType: String?,
    )

    private val _state = MutableStateFlow<State>(State.Disconnected)
    val state: StateFlow<State> = _state

    private val _events = MutableSharedFlow<SessionEvent>(extraBufferCapacity = 64)
    val events: SharedFlow<SessionEvent> = _events

    private val _snapshots = MutableSharedFlow<Snapshot>(
        extraBufferCapacity = 8,
        onBufferOverflow = kotlinx.coroutines.channels.BufferOverflow.DROP_OLDEST,
    )
    val snapshots: SharedFlow<Snapshot> = _snapshots

    private val _latestSnapshot = MutableStateFlow<Snapshot?>(null)
    val latestSnapshot: StateFlow<Snapshot?> = _latestSnapshot.asStateFlow()

    private val _leases = MutableSharedFlow<String>(
        replay = 1,
        onBufferOverflow = kotlinx.coroutines.channels.BufferOverflow.DROP_OLDEST,
    )
    val leases: SharedFlow<String> = _leases

    private val _sessionSeed = MutableStateFlow<String?>(null)
    val sessionSeed: StateFlow<String?> = _sessionSeed.asStateFlow()

    val client = CoreClient(scope, toolBridge)

    private var mainLoop: Job? = null
    private val mutex = Mutex()

    fun start() {
        check(mainLoop == null) { "already started" }
        mainLoop = scope.launch { runWithBackoff() }
    }

    fun setSessionId(newSessionId: String?) {
        scope.launch {
            mutex.withLock {
                if (_sessionSeed.value == newSessionId) return@launch
                _sessionSeed.value = newSessionId
            }
        }
    }

    suspend fun currentSessionId(): String? = _sessionSeed.value

    suspend fun stop() {
        mainLoop?.cancel()
        mainLoop = null
        client.shutdown()
        mutex.withLock { _state.value = State.Disconnected }
    }

    // ── 命令面 ──

    suspend fun sendUserMessage(text: String): CommandAck {
        val seed = _sessionSeed.value ?: error("no session")
        return client.sendMessage(seed, text)
    }

    /**
     * Android 原生“选完即发”零拷贝附件管线：
     * 1. 每个 [FdAttachment.fd] 直接移交 [CoreClient.readAttachmentFd] 在 Rust 侧零拷贝直读并关闭 FD（不落 cacheDir）；
     * 2. 写入会话 Blob Hub 并做魔数检测：PNG/JPEG/GIF/WebP 走多模态 [MobileImageRef] 直发模型，
     *    文本文件附带安全截断预览与 Blob 引用，二进制文件附带元信息与 Blob 引用；
     * 3. 单次 [CoreClient.sendPromptWithMedia] 原子投递。
     */
    suspend fun sendAttachmentsFromFds(
        attachments: List<FdAttachment>,
        caption: String = "",
    ): CommandAck {
        val seed = _sessionSeed.value ?: error("no session")
        require(attachments.isNotEmpty()) { "attachments must not be empty" }

        val images = mutableListOf<MobileImageRef>()
        val blobHashes = mutableListOf<String>()
        val textParts = mutableListOf<String>()
        val trimmedCaption = caption.trim()
        if (trimmedCaption.isNotEmpty()) {
            textParts += trimmedCaption
        }

        var consumedCount = 0
        try {
            for (item in attachments) {
                consumedCount += 1
                // 所有权在此刻移交 Rust read_attachment_fd（无论成功或失败，Rust 侧都会关闭该 FD）
                val bytes = client.readAttachmentFd(item.fd)
                val mime = item.mimeType?.trim().orEmpty().ifEmpty { "application/octet-stream" }
                val uploaded = client.uploadSessionBlob(seed, mime, bytes)
                val imgMime = uploaded.detectedImageMime
                if (imgMime != null) {
                    images += MobileImageRef(
                        hashHex = uploaded.hashHex,
                        len = uploaded.len,
                        mimeType = imgMime,
                    )
                } else {
                    blobHashes += uploaded.hashHex
                    val decoded = if (DocumentHelper.isDocx(item.displayName, mime)) {
                        DocumentHelper.extractDocxText(bytes)
                    } else {
                        decodeUtf8TextOrNull(bytes)
                    }
                    if (decoded != null) {
                        val truncated = if (decoded.length > MAX_INLINE_TEXT_CHARS) {
                            decoded.take(MAX_INLINE_TEXT_CHARS) + "\n…（已截断，完整内容已存入会话附件）"
                        } else {
                            decoded
                        }
                        textParts += buildString {
                            append("[附件: ").append(item.displayName)
                            append(" (").append(formatBytes(bytes.size.toLong())).append(")]\n")
                            append("```\n").append(truncated).append("\n```")
                        }
                    } else {
                        textParts += "[附件: ${item.displayName} ($mime, ${formatBytes(bytes.size.toLong())})]"
                    }
                }
            }
        } catch (t: Throwable) {
            // 尚未交给 Rust 的剩余 FD 必须主动回收，防止泄漏
            for (i in consumedCount until attachments.size) {
                runCatching { ParcelFileDescriptor.adoptFd(attachments[i].fd).close() }
            }
            throw t
        }

        val finalText = textParts.joinToString("\n\n")
        return client.sendPromptWithMedia(
            sessionId = seed,
            text = finalText,
            images = images,
            attachmentHashes = blobHashes,
        )
    }

    /** 发送内存渲染的多模态图片字节（如 PdfRenderer 渲染的 PDF 页面，不落盘）。 */
    suspend fun sendRenderedImages(
        pngPages: List<ByteArray>,
        caption: String,
    ): CommandAck {
        val seed = _sessionSeed.value ?: error("no session")
        require(pngPages.isNotEmpty()) { "pngPages must not be empty" }
        val images = pngPages.map { bytes ->
            val uploaded = client.uploadSessionBlob(seed, "image/png", bytes)
            MobileImageRef(
                hashHex = uploaded.hashHex,
                len = uploaded.len,
                mimeType = uploaded.detectedImageMime ?: "image/png",
            )
        }
        return client.sendPromptWithMedia(
            sessionId = seed,
            text = caption.trim(),
            images = images,
            attachmentHashes = emptyList(),
        )
    }

    suspend fun createSession(
        cwd: String? = null,
        title: String? = null,
        toolMode: String? = null,
    ): CommandAck = client.createSession(cwd, title, toolMode)

    suspend fun moveSessionToWorkspace(sessionId: String, workspaceId: String): CommandAck =
        client.moveSessionToWorkspace(sessionId, workspaceId)

    suspend fun detachSessionFromWorkspace(sessionId: String): CommandAck =
        client.detachSessionFromWorkspace(sessionId)

    suspend fun setSessionArchived(sessionId: String, archived: Boolean): CommandAck =
        client.setSessionArchived(sessionId, archived)

    suspend fun respondInteraction(
        sessionId: String,
        kind: String,
        interactionId: String,
        approved: Boolean,
        answersJson: String?,
    ): CommandAck {
        return when (kind) {
            InteractionKinds.PERMISSION -> client.respondToolPermission(
                sessionId,
                interactionId,
                approved,
            )
            InteractionKinds.ASK -> if (answersJson == null) {
                client.dismissAsk(sessionId, interactionId)
            } else {
                client.respondAsk(sessionId, interactionId, answersJson)
            }
            else -> error("未知或已退役交互类型 $kind")
        }
    }

    // ── 连接主循环 ──

    private suspend fun runWithBackoff() {
        var backoffMs = 1_000L
        while (scope.isActive) {
            _state.value = State.Connecting
            try {
                client.connect(endpoint, token, tlsFingerprint)
                val lease = client.leaseState()
                _state.value = State.Connected(
                    serverEpoch = lease?.serverEpoch ?: "",
                    clientSessionId = lease?.clientSessionId ?: "",
                )
                lease?.clientSessionId?.let { _leases.tryEmit(it) }
                backoffMs = 1_000L
                watchConnection()
                return
            } catch (e: kotlinx.coroutines.CancellationException) {
                throw e
            } catch (e: Exception) {
                android.util.Log.w(TAG, "connect failed: ${e.message}")
                val transport = e as? CoreTransportException
                _state.value = State.Failed(
                    e.message ?: e.javaClass.simpleName,
                    unauthorized = transport?.isUnauthorized == true &&
                        transport.code != "lease_required",
                )
            }
            delay(backoffMs)
            backoffMs = min(backoffMs * 2, 30_000L)
        }
    }

    private suspend fun watchConnection() {
        var activeSeed: String? = null
        val jobs = mutableListOf<Job>()
        try {
            jobs += scope.launch {
                client.frames.collect { frame ->
                    when (val e = frame.event) {
                        is MobileSessionEvent.ActivityChanged ->
                            _events.tryEmit(
                                SessionEvent.Activity(
                                    state = normalizeActivity(e.activity),
                                    turnId = e.currentTurnId,
                                ),
                            )
                        is MobileSessionEvent.InteractionRequested ->
                            _events.tryEmit(
                                SessionEvent.InteractionRequested(
                                    e.interaction.toInteractionRequested(frame.sessionId),
                                ),
                            )
                        is MobileSessionEvent.InteractionResolved ->
                            _events.tryEmit(
                                SessionEvent.InteractionResolved(
                                    InteractionResolved(
                                        interactionId = e.interactionId,
                                        decision = JsonPrimitive(e.resolution.lowercase()),
                                    ),
                                    causationCommandId = null,
                                ),
                            )
                        else -> Unit
                    }
                }
            }
            jobs += scope.launch {
                client.statuses.collect { st ->
                    if (st.sessionId == activeSeed && st.isOpen) refreshSnapshot(st.sessionId)
                }
            }
            jobs += scope.launch {
                client.resets.collect { r -> refreshSnapshot(r.sessionId) }
            }
            while (scope.isActive) {
                val wanted = _sessionSeed.first { it != activeSeed }
                activeSeed?.let { seed -> runCatching { client.deactivateStream(seed) } }
                activeSeed = wanted
                if (wanted != null) {
                    runCatching { client.attach(wanted) }
                        .onFailure { android.util.Log.w(TAG, "attach $wanted failed: ${it.message}") }
                    runCatching { client.activateStream(wanted) }
                        .onFailure { android.util.Log.w(TAG, "activate $wanted failed: ${it.message}") }
                }
            }
        } finally {
            jobs.forEach { it.cancel() }
        }
    }

    private suspend fun refreshSnapshot(sessionId: String) {
        while (scope.isActive) {
            val snap = try {
                client.snapshot(sessionId)
            } catch (e: CoreTransportException) {
                if (e.code == "session_not_found") {
                    delay(1_000)
                    continue
                }
                android.util.Log.w(TAG, "snapshot failed: ${e.message}")
                return
            } catch (e: Exception) {
                android.util.Log.w(TAG, "snapshot failed: ${e.message}")
                return
            }
            val seq = snap.seq.toLong()
            val wrapped = Snapshot(sessionId, snap, seq)
            _snapshots.tryEmit(wrapped)
            _latestSnapshot.value = wrapped
            if (_sessionSeed.value == sessionId) {
                val activeTurnId = snap.tailBlocks.lastOrNull()?.turnId
                _events.tryEmit(
                    SessionEvent.Activity(
                        state = normalizeActivity(snap.activity),
                        turnId = if (normalizeActivity(snap.activity) == "idle") null else activeTurnId,
                    ),
                )
            }
            _events.tryEmit(
                SessionEvent.PendingInteractionsReplaced(
                    sessionId = sessionId,
                    interactions = snap.pendingInteractions.map { it.toInteractionRequested(sessionId) },
                ),
            )
            val st = _state.value
            if (st is State.Connected && st.serverEpoch.isEmpty()) {
                _state.value = st.copy(serverEpoch = "local-${snap.timelineEpoch}")
            }
            return
        }
    }

    private fun MobileInteractionView.toInteractionRequested(sessionId: String): InteractionRequested =
        InteractionRequested(
            sessionId = sessionId,
            interactionId = interactionId,
            callId = toolCallId,
            kind = kind.lowercase(),
            request = buildJsonObject {
                put("title", title)
                put("summary", body)
                put("options", JsonArray(options.map(::JsonPrimitive)))
            },
            expiresAtMs = null,
        )

    private companion object {
        const val TAG = "CoreConnection"
        const val MAX_INLINE_TEXT_CHARS = 32_768

        fun decodeUtf8TextOrNull(bytes: ByteArray): String? {
            if (bytes.isEmpty()) return ""
            // 含 NUL 字节直接视作二进制，不强转 UTF-8
            val checkLen = min(bytes.size, 8_192)
            for (i in 0 until checkLen) {
                if (bytes[i] == 0.toByte()) return null
            }
            return try {
                val decoder = Charsets.UTF_8.newDecoder()
                    .onMalformedInput(CodingErrorAction.REPORT)
                    .onUnmappableCharacter(CodingErrorAction.REPORT)
                decoder.decode(ByteBuffer.wrap(bytes)).toString()
            } catch (_: Exception) {
                null
            }
        }

        fun formatBytes(bytes: Long): String = when {
            bytes < 1_024 -> "$bytes B"
            bytes < 1_024 * 1_024 -> String.format("%.1f KB", bytes / 1_024.0)
            else -> String.format("%.2f MB", bytes / (1_024.0 * 1_024.0))
        }
    }
}
