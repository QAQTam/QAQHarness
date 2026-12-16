package com.qaqh.harness.connection

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.os.IBinder
import android.provider.Settings
import androidx.core.app.NotificationCompat
import androidx.core.app.NotificationCompat.ProgressStyle
import com.qaqh.harness.MainActivity
import com.qaqh.harness.R
import com.qaqh.harness.data.core.CoreConnection
import com.qaqh.harness.data.core.CoreJson
import com.qaqh.harness.core.ffi.MobileSessionEvent
import com.qaqh.harness.data.device.AndroidToolBridge
import com.qaqh.harness.data.pairing.CredentialStore
import com.qaqh.harness.data.ringing.model.AskAnswer
import com.qaqh.harness.data.ringing.model.AskForm
import com.qaqh.harness.data.ringing.model.AskQuestion
import com.qaqh.harness.data.ringing.model.InteractionKinds
import com.qaqh.harness.data.ringing.model.InteractionRequested
import com.qaqh.harness.data.ringing.model.InteractionResolved
import com.qaqh.harness.data.ringing.model.SessionListEntry
import com.qaqh.harness.data.ringing.model.TodoState
import com.qaqh.harness.data.ringing.model.TodoStatus
import com.qaqh.harness.data.ringing.model.CommandAck
import com.qaqh.harness.data.ringing.model.WorkspaceEntry
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.flow.collectLatest
import kotlinx.coroutines.flow.filter
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeoutOrNull
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.decodeFromJsonElement

/**
 * 服务作用域的最后一道闸:任何逃逸出各循环 try/catch 的异常都在这里落地成日志。
 * 没有它,子协程(SupervisorJob 下失败不冒泡给父)的异常会走默认 handler → 进程被杀。
 */
internal val serviceExceptionGuard =
    kotlinx.coroutines.CoroutineExceptionHandler { _, e ->
        android.util.Log.e("ConnectionService", "escaped service coroutine — kept alive", e)
    }

/** 当前待审批(kind=permission/ask)投影。 */
data class PendingApproval(
    val sessionId: String,
    val interactionId: String,
    /** permission | ask */
    val kind: String,
    val summary: String,
    val expiresAtMs: Long?,
    val detailsUnavailable: Boolean = false,
    val askForm: AskForm? = null,
)

/**
 * 常驻前台服务:持有 [CoreConnection](Rust FFI 传输层),把会话流事件投影为
 * 连接状态 / 会话活动 / 待办 / 待审批四张全局 StateFlow,UI 层直接收集。
 *
 * 传输知识(租约续租、退避重连、SSE、TLS pin)全部在 Rust core;本服务只做
 * 投影与通知。会话发现:每 15s 拉 session.list,取 working 会话(否则最近更新),
 * session_id 变化时切流。device 身份的审批以 challenge 快照为准(SSE 只作刷新触发器)。
 */
class ConnectionService : Service() {

    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO + serviceExceptionGuard)
    private var connection: CoreConnection? = null
    private var networkMonitor: NetworkMonitor? = null
    private val countdownJobs = HashMap<String, kotlinx.coroutines.Job>()

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onCreate() {
        super.onCreate()
        startForeground(NOTIFICATION_ID, statusNotification("正在启动本地内核…"))
        val localDataRoot = applicationContext.filesDir.resolve("qaqh").absolutePath
        Companion.running = this
        val conn = CoreConnection(
            endpoint = localDataRoot,
            token = "android-local",
            tlsFingerprint = null,
            scope = scope,
            toolBridge = AndroidToolBridge(applicationContext),
        )
        connection = conn
        Companion.connection = conn
        scope.launch { conn.events.collect { handleEvent(it) } } // 逐事件串行处理
        scope.launch { trackTodos(conn) }
        scope.launch { _todos.collect { notifyTodo(this@ConnectionService, it) } }
        scope.launch {
            var unauthorizedFailures = 0
            conn.state.collect { st ->
                if (st is CoreConnection.State.Failed && st.unauthorized) {
                    // 连续 2 次真鉴权失败才认定吊销(单次 401 可能是竞态误报,wipe 不可逆)
                    unauthorizedFailures++
                    if (unauthorizedFailures < 2) {
                        notifyStatus("认证异常,重试中…")
                        return@collect
                    }
                    android.util.Log.w(TAG, "repeated 401 from daemon — device token invalid/revoked, unpairing")
                    CredentialStore(this@ConnectionService).clear()
                    _authRevoked.value = true
                    stopSelf()
                    return@collect
                }
                unauthorizedFailures = 0
                _connectionState.value = st
                notifyStatus(
                    when (st) {
                        is CoreConnection.State.Connected -> "本地内核运行中"
                        is CoreConnection.State.Connecting -> "正在启动本地内核…"
                        is CoreConnection.State.Failed -> "本地内核启动异常，重试中…"
                        CoreConnection.State.Disconnected -> "本地内核已停止"
                    }
                )
            }
        }
        scope.launch { sessionDiscoveryLoop(conn) }
        conn.start()
        networkMonitor = NetworkMonitor(applicationContext, scope) {
            conn.client.notifyNetworkChanged()
        }.also { it.start() }
    }

    override fun onDestroy() {
        networkMonitor?.stop()
        networkMonitor = null
        scope.cancel()
        connection?.client?.shutdown() // 主循环在 service scope 里,scope.cancel 已停编排
        connection = null
        Companion.connection = null
        Companion.running = null
        _connectionState.value = CoreConnection.State.Disconnected
        _activity.value = null
        _pendingApprovals.value = emptyList()
        _todos.value = null
        super.onDestroy()
    }

    /** 每 15s 发现一次活跃会话;session_id 变化时切换事件流。 */
    private suspend fun sessionDiscoveryLoop(conn: CoreConnection) {
        var currentSessionId: String? = null
        while (scope.isActive) {
            // 先等连接就绪、立刻首拉,再进周期:冷启动列表 ~1-2s 可见
            conn.state.first { it is CoreConnection.State.Connected }
            val sessions = refreshSessions(conn)
            if (sessions.isNotEmpty()) {
                val target = sessions.firstOrNull { it.isWorking }
                    ?: sessions.firstOrNull { it.isWaiting }
                    ?: sessions.maxByOrNull { it.updatedAt }
                if (target != null && target.sessionId != currentSessionId) {
                    currentSessionId = target.sessionId
                    _activity.value = null
                    _sessionInfo.value = target
                    conn.setSessionId(target.sessionId)
                }
            }
            delay(15_000)
        }
    }

    /** 待办实况:当前会话流里的 todo 工具事件 → TodoState(全局通知驱动;切会话重置)。 */
    private suspend fun trackTodos(conn: CoreConnection) {
        conn.sessionSeed.collectLatest { seed ->
            if (seed == null) return@collectLatest
            _todos.value = null
            conn.client.frames
                .filter { it.sessionId == seed }
                .collect { frame ->
                    when (val e = frame.event) {
                        is MobileSessionEvent.ToolCallUpdated ->
                            _todos.value = TodoState.ingestTool(
                                _todos.value,
                                e.call.toolName,
                                e.call.argsPreview,
                            ) ?: _todos.value
                        else -> Unit
                    }
                }
        }
    }

    private suspend fun handleEvent(event: CoreConnection.SessionEvent) {
        when (event) {
            is CoreConnection.SessionEvent.Activity -> {
                _activity.value = event.state
                notifyStatus(
                    when (event.state) {
                        "running" -> "会话正在工作…"
                        "idle" -> "会话空闲"
                        "waiting_user" -> "等待你的输入"
                        "cancelling" -> "正在取消…"
                        else -> "会话活动:${event.state}"
                    }
                )
            }

            is CoreConnection.SessionEvent.InteractionRequested -> {
                val conn = connection ?: return
                val r = event.requested
                if (conn.currentSessionId() != r.sessionId) return
                val approval = mapInteraction(r)
                val previous = _pendingApprovals.value
                _pendingApprovals.value = previous.filterNot { it.interactionId == r.interactionId } + approval
                if (previous.none { it.interactionId == r.interactionId }) notifyApproval(approval)
            }

            is CoreConnection.SessionEvent.PendingInteractionsReplaced -> {
                val conn = connection ?: return
                if (conn.currentSessionId() != event.sessionId) return
                val mapped = event.interactions.map(::mapInteraction)
                val previousList = _pendingApprovals.value
                _pendingApprovals.value = mapped
                mapped.filter { m -> previousList.none { it.interactionId == m.interactionId } }
                    .forEach { notifyApproval(it) }
                previousList.filter { e -> mapped.none { it.interactionId == e.interactionId } }
                    .forEach { e ->
                        cancelApprovalCountdown(e.interactionId)
                        getSystemService(NotificationManager::class.java)
                            ?.cancel(APPROVAL_NOTIFICATION_BASE + e.interactionId.hashCode())
                    }
            }

            is CoreConnection.SessionEvent.InteractionResolved -> {
                cancelApprovalCountdown(event.resolved.interactionId)
                _pendingApprovals.value =
                    _pendingApprovals.value.filterNot { it.interactionId == event.resolved.interactionId }
            }

            is CoreConnection.SessionEvent.InteractionExpired -> {
                cancelApprovalCountdown(event.interactionId)
                _pendingApprovals.value =
                    _pendingApprovals.value.filterNot { it.interactionId == event.interactionId }
            }

            is CoreConnection.SessionEvent.SessionTitle -> Unit
        }
    }

    private fun mapInteraction(r: InteractionRequested): PendingApproval {
        val reqObj = r.request as? JsonObject
        val v3Title = (reqObj?.get("title") as? JsonPrimitive)?.content?.trim().orEmpty()
        val v3Summary = (reqObj?.get("summary") as? JsonPrimitive)?.content?.trim().orEmpty()
        val v3Options = (reqObj?.get("options") as? JsonArray)
            ?.mapNotNull { (it as? JsonPrimitive)?.content?.trim()?.takeIf(String::isNotEmpty) }
            .orEmpty()
        val text = v3Summary.ifEmpty { v3Title.ifEmpty { null } }
        val body = text?.let { runCatching { CoreJson.parseToJsonElement(it) }.getOrNull() }
        val ask = if (r.kind == InteractionKinds.ASK) {
            decodeAskForm(body) ?: text?.let { questionText ->
                AskForm(
                    questions = listOf(
                        AskQuestion(
                            id = "q_1",
                            question = questionText,
                            options = v3Options,
                            allowCustom = true,
                        ),
                    ),
                )
            }
        } else {
            null
        }
        val permission = if (r.kind == InteractionKinds.PERMISSION) {
            listOf(v3Title, v3Summary)
                .filter { it.isNotEmpty() }
                .joinToString(" · ")
                .takeIf { it.isNotEmpty() }
        } else {
            null
        }
        return PendingApproval(
            sessionId = r.sessionId,
            interactionId = r.interactionId,
            kind = r.kind,
            summary = ask?.summary ?: when (r.kind) {
                InteractionKinds.PERMISSION -> permission ?: "工具调用请求"
                else -> text ?: "提问"
            },
            expiresAtMs = r.expiresAtMs,
            detailsUnavailable = when (r.kind) {
                InteractionKinds.PERMISSION -> permission == null
                InteractionKinds.ASK -> ask == null
                else -> text.isNullOrBlank()
            },
            askForm = ask,
        )
    }

    // ---------- 通知 ----------

    private fun notifyStatus(text: String) {
        getSystemService(NotificationManager::class.java).notify(NOTIFICATION_ID, statusNotification(text))
    }

    private fun statusNotification(text: String): Notification {
        ensureChannels()
        return NotificationCompat.Builder(this, CHANNEL_STATUS)
            .setContentTitle("QAQ-Harness")
            .setContentText(text)
            .setSmallIcon(android.R.drawable.stat_notify_sync)
            .setOngoing(true)
            .build()
    }

    fun notifyApproval(approval: PendingApproval) {
        ensureChannels()
        if (android.os.Build.VERSION.SDK_INT >= 36 && approval.expiresAtMs != null) {
            startApprovalCountdown(approval)
        } else {
            postApprovalNotification(approval, liveUpdatePct = null)
        }
    }

    /** Android 16 Live Update:带剩余时间进度条的审批通知,每秒刷新直到 resolved/expired。 */
    private fun startApprovalCountdown(approval: PendingApproval) {
        countdownJobs.remove(approval.interactionId)?.cancel()
        countdownJobs[approval.interactionId] = scope.launch {
            val total = (approval.expiresAtMs!! - System.currentTimeMillis()).coerceAtLeast(1L)
            while (isActive) {
                val remaining = (approval.expiresAtMs!! - System.currentTimeMillis()).coerceAtLeast(0L)
                postApprovalNotification(approval, liveUpdatePct = ((remaining * 100) / total).toInt())
                if (remaining <= 0L) break
                delay(1_000)
            }
        }
    }

    private fun postApprovalNotification(approval: PendingApproval, liveUpdatePct: Int?) {
        val deepLink = PendingIntent.getActivity(
            this,
            approval.interactionId.hashCode(),
            Intent(this, MainActivity::class.java).setFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP),
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
        )
        val notification = if (liveUpdatePct != null && android.os.Build.VERSION.SDK_INT >= 36) {
            val style = android.app.Notification.ProgressStyle()
                .addProgressSegment(
                    android.app.Notification.ProgressStyle.Segment(100).setColor(0xFFB3261E.toInt())
                )
                .setProgress(liveUpdatePct.coerceIn(0, 100))
            Notification.Builder(this, CHANNEL_APPROVALS)
                .setContentTitle("待审批请求")
                .setContentText(approval.summary)
                .setSmallIcon(android.R.drawable.stat_sys_warning)
                .setCategory(Notification.CATEGORY_ALARM)
                .setAutoCancel(true)
                .setContentIntent(deepLink)
                .setStyle(style)
                .build()
        } else {
            NotificationCompat.Builder(this, CHANNEL_APPROVALS)
                .setContentTitle("待审批请求")
                .setContentText(approval.summary)
                .setStyle(NotificationCompat.BigTextStyle().bigText(approval.summary))
                .setSmallIcon(android.R.drawable.stat_sys_warning)
                .setPriority(NotificationCompat.PRIORITY_HIGH)
                .setCategory(NotificationCompat.CATEGORY_ALARM)
                .setAutoCancel(true)
                .setContentIntent(deepLink)
                .build()
        }
        getSystemService(NotificationManager::class.java)
            .notify(APPROVAL_NOTIFICATION_BASE + approval.interactionId.hashCode(), notification)
    }

    private fun cancelApprovalCountdown(interactionId: String) {
        countdownJobs.remove(interactionId)?.cancel()
    }

    private fun ensureChannels() {
        val nm = getSystemService(NotificationManager::class.java)
        nm.createNotificationChannel(
            NotificationChannel(CHANNEL_STATUS, "连接状态", NotificationManager.IMPORTANCE_LOW)
        )
        nm.createNotificationChannel(
            NotificationChannel(CHANNEL_APPROVALS, "审批请求", NotificationManager.IMPORTANCE_HIGH)
        )
        // 实时活动胶囊要求 channel importance 非 MIN/LOW
        nm.createNotificationChannel(
            NotificationChannel(CHANNEL_TODO, "待办进度", NotificationManager.IMPORTANCE_DEFAULT)
        )
    }

    companion object {
        private const val CHANNEL_STATUS = "connection"
        private const val CHANNEL_APPROVALS = "approvals"
        private const val CHANNEL_TODO = "todo"
        private const val NOTIFICATION_ID = 1
        private const val APPROVAL_NOTIFICATION_BASE = 1000
        private const val TODO_NOTIFICATION_ID = 2
        private const val TAG = "ConnectionService"

        private val _connectionState = MutableStateFlow<CoreConnection.State>(CoreConnection.State.Disconnected)
        val connectionState: StateFlow<CoreConnection.State> = _connectionState.asStateFlow()

        private val _activity = MutableStateFlow<String?>(null)
        val activity: StateFlow<String?> = _activity.asStateFlow()

        private val _pendingApprovals = MutableStateFlow<List<PendingApproval>>(emptyList())
        val pendingApprovals: StateFlow<List<PendingApproval>> = _pendingApprovals.asStateFlow()

        private val _todos = MutableStateFlow<TodoState?>(null)
        val todos: StateFlow<TodoState?> = _todos.asStateFlow()

        private val _sessionInfo = MutableStateFlow<SessionListEntry?>(null)
        val sessionInfo: StateFlow<SessionListEntry?> = _sessionInfo.asStateFlow()

        private val _sessions = MutableStateFlow<List<SessionListEntry>>(emptyList())
        val sessions: StateFlow<List<SessionListEntry>> = _sessions.asStateFlow()

        private val _workspaces = MutableStateFlow<List<WorkspaceEntry>>(emptyList())
        val workspaces: StateFlow<List<WorkspaceEntry>> = _workspaces.asStateFlow()

        private val _refreshing = MutableStateFlow(false)
        /** 手动/进入时刷新是否进行中(Home 下拉指示器接此状态)。 */
        val refreshing: StateFlow<Boolean> = _refreshing.asStateFlow()

        /** 立即刷新会话列表(进入列表屏/下拉刷新时调用);未连接时等连接就绪后再拉(最多等 10s)。 */
        fun refreshNow(scope: kotlinx.coroutines.CoroutineScope) {
            val conn = connection ?: return
            scope.launch(Dispatchers.IO) {
                if (withTimeoutOrNull(10_000) { conn.state.first { it is CoreConnection.State.Connected } } == null) {
                    return@launch
                }
                _refreshing.value = true
                refreshSessions(conn)
                _refreshing.value = false
            }
        }

        private suspend fun refreshSessions(conn: CoreConnection): List<SessionListEntry> {
            val sessions = runCatching {
                withTimeoutOrNull(10_000) { conn.client.sessionList() }
            }.onFailure { android.util.Log.w(TAG, "sessionList failed: ${it.message}") }
                .getOrNull() ?: return emptyList()
            // 过滤 daemon 内部临时会话(.tmp* 等,bootstrap 404)
            val visible = sessions.filterNot { it.sessionId.startsWith(".") }
            _sessions.value = visible
            val workspaces = runCatching {
                withTimeoutOrNull(10_000) { conn.client.workspaceList() }
            }.onFailure { android.util.Log.w(TAG, "workspaceList failed: ${it.message}") }
                .getOrNull()
            if (workspaces != null) _workspaces.value = workspaces
            return visible
        }

        /** 用户显式选择会话(进入聊天屏时调用),覆盖自动发现的选择。 */
        fun selectSession(sessionId: String) {
            if (connection?.sessionSeed?.value != sessionId) {
                _activity.value = null
            }
            connection?.setSessionId(sessionId)
            _sessionInfo.value = _sessions.value.firstOrNull { it.sessionId == sessionId }
        }

        @Volatile
        private var connection: CoreConnection? = null

        @Volatile
        private var running: ConnectionService? = null

        /** 聊天屏直接借用当前连接(timeline/发消息);未连接返回 null。 */
        fun activeConnection(): CoreConnection? = connection

        private val _lastRespondError = MutableStateFlow<String?>(null)
        val lastRespondError: StateFlow<String?> = _lastRespondError.asStateFlow()

        /** 设备凭据被 daemon 拒绝(吊销/token 轮换):UI 消费后应掉回配对屏。 */
        private val _authRevoked = MutableStateFlow(false)
        val authRevoked: StateFlow<Boolean> = _authRevoked.asStateFlow()

        fun consumeAuthRevoked() {
            _authRevoked.value = false
        }

        /** 消费审批应答错误(Snackbar 展示后调用,避免同一条重复触发)。 */
        fun consumeRespondError() {
            _lastRespondError.value = null
        }

        /** 审批应答：统一走 RingingV3 `respondInteraction`。 */
        suspend fun respondApproval(
            context: Context,
            approval: PendingApproval,
            approved: Boolean,
            answers: List<AskAnswer>? = null,
        ): Result<CommandAck> {
            val conn = connection
            val sessionId = approval.sessionId
            val result = runCatching {
                check(conn != null && conn.currentSessionId() == sessionId) { "审批所属会话已切换" }
                check(!approval.detailsUnavailable || (!approved && answers == null)) { "审批详情不可用" }
                withContext(Dispatchers.IO) {
                    conn.respondInteraction(
                        sessionId, approval.kind, approval.interactionId, approved,
                        answers?.let { CoreJson.encodeToString(it) },
                    )
                }
            }
            result.onSuccess { ack ->
                if (ack.status != "accepted") {
                    _lastRespondError.value = when (ack.code) {
                        "interaction_already_resolved" -> "该请求已被处理(电脑端已应答)"
                        "insufficient_scope" -> "权限不足:当前设备档位无法执行该操作"
                        else -> "命令被拒绝:${ack.code ?: ""} ${ack.message ?: ""}"
                    }
                } else {
                    // 乐观移除:ack 已受理就先撤面板和通知,不等可能迟到的 SSE resolution
                    context.getSystemService(NotificationManager::class.java)
                        .cancel(APPROVAL_NOTIFICATION_BASE + approval.interactionId.hashCode())
                    _pendingApprovals.value =
                        _pendingApprovals.value.filterNot { it.interactionId == approval.interactionId }
                }
            }.onFailure { e ->
                _lastRespondError.value = "应答失败:${e.message ?: e.javaClass.simpleName}"
            }
            return result
        }

        private fun decodeAskForm(body: JsonElement?): AskForm? =
            body?.let { runCatching { CoreJson.decodeFromJsonElement<AskForm>(it) }.getOrNull() }
                ?.takeIf { it.questions.isNotEmpty() }

        /** 待办实况通知(Android 16 Live Updates / ColorOS 16 流体云胶囊)。 */
        private fun notifyTodo(context: Context, todo: TodoState?) {
            val nm = context.getSystemService(NotificationManager::class.java)
            if (todo == null || todo.items.isEmpty() || todo.allDone) {
                nm.cancel(TODO_NOTIFICATION_ID)
                return
            }
            val deepLink = PendingIntent.getActivity(
                context,
                0,
                Intent(context, MainActivity::class.java).setFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP),
                PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
            )
            val pct = if (todo.total > 0) (todo.completed * 100) / todo.total else 0
            val current = todo.inProgress
                ?: todo.ordered().firstOrNull { it.status == TodoStatus.PENDING }
            val builder = NotificationCompat.Builder(context, CHANNEL_TODO)
                .setSmallIcon(R.drawable.ic_stat_todo)
                .setOngoing(true)
                .setRequestPromotedOngoing(true)
                .setContentTitle("待办 ${todo.completed}/${todo.total}")
                .setContentText(current?.let { "进行中:${it.title}" } ?: "等待开始")
                .setShortCriticalText("${todo.completed}/${todo.total}")
                .setContentIntent(deepLink)
                .setOnlyAlertOnce(true)
            if (android.os.Build.VERSION.SDK_INT >= 36) {
                val segments = buildList {
                    val done = (todo.completed * 100) / todo.total
                    if (done > 0) add(ProgressStyle.Segment(done).setColor(0xFF188038.toInt()))
                    if (done < 100) add(ProgressStyle.Segment(100 - done).setColor(0xFF3C4043.toInt()))
                }
                builder.setStyle(
                    ProgressStyle()
                        .setStyledByProgress(false)
                        .setProgress(100)
                        .setProgressSegments(segments)
                )
            } else {
                builder.setProgress(100, pct, false)
            }
            nm.notify(TODO_NOTIFICATION_ID, builder.build())
        }

        /** 实时活动胶囊(promoted ongoing)是否已被允许发布(API 36+)。 */
        fun promotedOngoingEnabled(context: Context): Boolean =
            android.os.Build.VERSION.SDK_INT >= 36 &&
                context.getSystemService(NotificationManager::class.java).canPostPromotedNotifications()

        /** 跳系统"提升的通知/实时活动"设置页。 */
        fun openPromotedSettings(context: Context) {
            if (android.os.Build.VERSION.SDK_INT < 36) return
            context.startActivity(
                Intent(Settings.ACTION_APP_NOTIFICATION_PROMOTION_SETTINGS)
                    .putExtra(Settings.EXTRA_APP_PACKAGE, context.packageName)
            )
        }

        suspend fun listProviders(): com.qaqh.harness.core.ffi.ProviderCatalogSnapshot? =
            connection?.client?.listProviders()

        suspend fun upsertProvider(providerJson: String, expectedRevision: ULong) {
            val conn = connection ?: error("本地内核尚未启动")
            conn.client.upsertProvider(providerJson, expectedRevision)
        }

        suspend fun deleteProvider(providerId: String, expectedRevision: ULong) {
            val conn = connection ?: error("本地内核尚未启动")
            conn.client.deleteProvider(providerId, expectedRevision)
        }

        suspend fun upsertProviderModel(providerId: String, modelJson: String, expectedRevision: ULong) {
            val conn = connection ?: error("本地内核尚未启动")
            conn.client.upsertProviderModel(providerId, modelJson, expectedRevision)
        }

        suspend fun setDefaultModel(providerId: String, modelId: String, expectedRevision: ULong) {
            val conn = connection ?: error("本地内核尚未启动")
            conn.client.setDefaultModel(providerId, modelId, expectedRevision)
        }

        fun start(context: Context) {
            context.startForegroundService(Intent(context, ConnectionService::class.java))
        }

        fun stop(context: Context) {
            context.stopService(Intent(context, ConnectionService::class.java))
        }
    }
}
