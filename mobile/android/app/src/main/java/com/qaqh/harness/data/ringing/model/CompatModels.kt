package com.qaqh.harness.data.ringing.model

import kotlinx.serialization.SerialName
import kotlinx.serialization.Serializable
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive

/**
 * 旧 RingingModels.kt 拆解后的存量兼容模型:这些类型被 UI 分组/审批/会话列表
 * 直接消费,形状保持不变——只换数据来源(RingingApi REST → Rust core JSON)。
 * wire 知识(信封/通道/路由)已随旧协议层删除,不再重建。
 */

// ---------- service RPC:session.list / workspace.list ----------

/**
 * `POST /service/session.list` 的条目(qaqh-types SessionListEntry wire 形状)。
 *
 * 兼容两代 daemon:backend-fix 之后 `running: bool` 被 8 态词表 `status` 取代
 * (not_running/idle/working/waiting_permission/waiting_ask/waiting_plan/canceled/error),
 * 且 `last_summary` 删除、新增 `title/archived/ephemeral`。旧 daemon 只发 `running`。
 * 判定与展示一律走 [runStatus],不要直接读 [running]/[status]。
 */
@Serializable
data class SessionListEntry(
    @SerialName("session_id") val sessionId: String,
    @SerialName("created_at") val createdAt: Long = 0,
    @SerialName("updated_at") val updatedAt: Long = 0,
    val model: String? = null,
    @SerialName("message_count") val messageCount: Int = 0,
    @SerialName("turn_count") val turnCount: Int = 0,
    /** 列表标题(新 daemon);title→cwd 尾段→session_id 的 G2 契约在服务端已折好。 */
    val title: String? = null,
    /** 旧 daemon 的摘要字段,新 daemon 已删除。 */
    @SerialName("last_summary") val lastSummary: String? = null,
    /** 旧 daemon 的运行中标记,新 daemon 已删除(serde 缺键恒 false)。 */
    val running: Boolean = false,
    /** 新 daemon 的 8 态运行状态词表;旧 daemon 缺此键。 */
    val status: String? = null,
    val archived: Boolean = false,
    val ephemeral: Boolean = false,
    @SerialName("workspace_id") val workspaceId: String? = null,
) {
    /** 归一后的运行状态:优先新词表,旧 daemon 用 running 推导(working 即运行中)。 */
    val runStatus: String
        get() = status ?: if (running) "working" else "not_running"

    /** 是否正在执行回合(Home 卡呼吸点/自动发现选流的依据)。 */
    val isWorking: Boolean get() = runStatus == "running" || runStatus == "working"

    /** 是否正在等待用户介入(自动发现选流的次优依据)。 */
    val isWaiting: Boolean
        get() = runStatus == "waiting_user" ||
            runStatus == "waiting_permission" ||
            runStatus == "waiting_ask" ||
            runStatus == "waiting_plan"

    /** 卡片主标题:title → 旧摘要 → 兜底。 */
    val displayTitle: String?
        get() = title?.takeIf { it.isNotBlank() } ?: lastSummary?.takeIf { it.isNotBlank() }
}

/** `POST /service/workspace.list` 条目;Home 分组的 section 来源。 */
@Serializable
data class WorkspaceEntry(
    val id: String,
    val path: String,
    val title: String,
    val order: Int = 0,
    @SerialName("session_ids") val sessionIds: List<String> = emptyList(),
    @SerialName("missing_dir") val missingDir: Boolean = false,
)

// ---------- 命令回执 ----------

/** 命令提交回执(RingingV2CommandAck)。status: accepted | rejected。 */
@Serializable
data class CommandAck(
    @SerialName("command_id") val commandId: String,
    val status: String,
    val code: String? = null,
    val message: String? = null,
    @SerialName("retry_after_ms") val retryAfterMs: Long? = null,
    val existing: JsonElement? = null,
    val result: JsonElement? = null,
) {
    /** 从同步回执 `result.session_id` 提取新建/返回会话 id。 */
    val createdSessionId: String?
        get() = (result as? JsonObject)?.get("session_id")?.let { (it as? JsonPrimitive)?.content }
}

// ---------- 交互词表(审批投影) ----------

/** InteractionKind:ask | plan | permission(wire 上是 "plan" 而非 "plan_review")。 */
object InteractionKinds {
    const val ASK = "ask"
    const val PLAN = "plan"
    const val PERMISSION = "permission"
}

/**
 * 会话流 interaction_requested 载荷的展示投影。数据源现在是契约
 * InteractionView(data/core/CoreModels),这里保留旧形状供 ConnectionService/
 * SessionGrouping 零改动消费;request 原样携带(ContentValue JSON)。
 */
data class InteractionRequested(
    val sessionId: String,
    val interactionId: String,
    val callId: String?,
    val kind: String,
    val request: JsonElement? = null,
    val expiresAtMs: Long? = null,
)

data class InteractionResolved(
    val interactionId: String,
    val decision: JsonElement? = null,
)

data class InteractionExpired(
    val interactionId: String,
    val reason: String? = null,
)

// ---------- Ask 表单 ----------

/** Ringing Ask request body, normalized by the backend from the model's ASK v1 input. */
@Serializable
data class AskForm(val questions: List<AskQuestion>) {
    val summary: String
        get() = if (questions.size == 1) questions.first().question
        else "共 ${questions.size} 问：${questions.first().question}"
}

@Serializable
data class AskQuestion(
    val id: String,
    val question: String,
    val options: List<String>,
    @SerialName("allow_custom") val allowCustom: Boolean,
)

@Serializable
data class AskAnswer(
    @SerialName("question_id") val questionId: String,
    val answer: String,
)

@Serializable
data class AskSubmission(val answers: List<AskAnswer>)
