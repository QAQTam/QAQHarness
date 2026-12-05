@file:OptIn(
    androidx.compose.material3.ExperimentalMaterial3ExpressiveApi::class,
    androidx.compose.material3.ExperimentalMaterial3Api::class,
    androidx.compose.foundation.ExperimentalFoundationApi::class,
)

package com.qaqh.harness.ui.home

import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.outlined.DriveFileMove
import androidx.compose.material.icons.filled.Add
import androidx.compose.material.icons.filled.Bolt
import androidx.compose.material.icons.filled.Check
import androidx.compose.material.icons.filled.KeyboardArrowDown
import androidx.compose.material.icons.outlined.Build
import androidx.compose.material.icons.outlined.CloudDone
import androidx.compose.material.icons.outlined.CloudOff
import androidx.compose.material.icons.outlined.CloudSync
import androidx.compose.material.icons.outlined.Folder
import androidx.compose.material.icons.outlined.FolderOff
import androidx.compose.material.icons.outlined.Inventory2
import androidx.compose.material3.Button
import androidx.compose.material3.Card
import androidx.compose.material3.CardDefaults
import androidx.compose.material3.ExtendedFloatingActionButton
import androidx.compose.material3.FilledTonalToggleButton
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.SnackbarHost
import androidx.compose.material3.SnackbarHostState
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.pulltorefresh.PullToRefreshBox
import androidx.compose.material3.pulltorefresh.rememberPullToRefreshState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.qaqh.harness.connection.ConnectionService
import com.qaqh.harness.connection.PendingApproval
import com.qaqh.harness.data.core.CoreConnection
import com.qaqh.harness.data.pairing.StoredCredentials
import com.qaqh.harness.data.ringing.model.SessionListEntry
import com.qaqh.harness.data.ringing.model.WorkspaceEntry
import com.qaqh.harness.ui.nav.GlassNavBarContentPadding
import com.qaqh.harness.ui.theme.ActivityStatusToken
import com.qaqh.harness.ui.theme.QaqhTheme
import kotlinx.coroutines.launch

// ---- 布局常量：全屏统一，紧凑单行列表密度 ----
private val ScreenPadding = 16.dp
private val BlockSpacing = 6.dp
private val RowHorizontalPadding = 14.dp
private val RowVerticalPadding = 12.dp

@Composable
fun HomeScreen(
    credentials: StoredCredentials,
    onOpenSession: (String) -> Unit,
    modifier: Modifier = Modifier,
) {
    val state by ConnectionService.connectionState.collectAsState()
    val activity by ConnectionService.activity.collectAsState()
    val pending by ConnectionService.pendingApprovals.collectAsState()
    val sessions by ConnectionService.sessions.collectAsState()
    val sessionInfo by ConnectionService.sessionInfo.collectAsState()
    val workspaces by ConnectionService.workspaces.collectAsState()
    val refreshing by ConnectionService.refreshing.collectAsState()
    val scope = rememberCoroutineScope()
    var showCreateSheet by remember { mutableStateOf(false) }
    var showArchived by remember { mutableStateOf(false) }
    var actionSession by remember { mutableStateOf<SessionListEntry?>(null) }
    val collapsedSections = remember { mutableStateMapOf<String, Boolean>() }
    val snackbar = remember { SnackbarHostState() }

    // 进入列表屏立即刷新一次（不等 15s 兜底轮询）
    LaunchedEffect(Unit) { ConnectionService.refreshNow(scope) }

    // 工作区分组（纯函数，分组/排序逻辑在 SessionGrouping.kt，有 JVM 单测）
    val sections = remember(sessions, workspaces, showArchived) {
        groupSessionsByWorkspace(sessions, workspaces, includeArchived = showArchived)
    }
    val archivedCount = remember(sessions) { sessions.count { it.archived } }

    fun toggleSection(key: String) {
        collapsedSections[key] = !(collapsedSections[key] ?: false)
    }

    PullToRefreshBox(
        isRefreshing = refreshing,
        onRefresh = { ConnectionService.refreshNow(scope) },
        state = rememberPullToRefreshState(),
        modifier = modifier.fillMaxSize(),
    ) {
        Box(Modifier.fillMaxSize()) {
            HomeList(
                state = state,
                activity = activity,
                pending = pending.filter { it.sessionId == sessionInfo?.sessionId },
                currentSessionId = sessionInfo?.sessionId,
                sections = sections,
                onOpenSession = onOpenSession,
                collapsedSectionKeys = collapsedSections.filterValues { it }.keys,
                onToggleSection = ::toggleSection,
                onLongClickSession = { actionSession = it },
                archivedCount = archivedCount,
                showArchived = showArchived,
                onToggleArchived = { showArchived = !showArchived },
                modifier = Modifier.fillMaxSize(),
            )
            ExtendedFloatingActionButton(
                onClick = {
                    if (state is CoreConnection.State.Connected) showCreateSheet = true
                },
                icon = { Icon(Icons.Filled.Add, contentDescription = null) },
                text = { Text("新建会话") },
                shape = MaterialTheme.shapes.large,
                modifier = Modifier
                    .align(Alignment.BottomEnd)
                    .padding(end = ScreenPadding, bottom = GlassNavBarContentPadding - 24.dp),
            )
            SnackbarHost(
                hostState = snackbar,
                modifier = Modifier.align(Alignment.BottomCenter).padding(bottom = GlassNavBarContentPadding),
            )
        }
    }

    if (showCreateSheet) {
        CreateSessionSheet(
            workspaces = workspaces,
            onDismiss = { showCreateSheet = false },
            onCreated = { sessionId ->
                showCreateSheet = false
                ConnectionService.refreshNow(scope)
                onOpenSession(sessionId)
            },
            onCreatedNoId = {
                showCreateSheet = false
                ConnectionService.refreshNow(scope)
            },
        )
    }

    actionSession?.let { target ->
        SessionActionsSheet(
            session = target,
            workspaces = workspaces,
            onDismiss = { actionSession = null },
            onCompleted = { msg ->
                actionSession = null
                ConnectionService.refreshNow(scope)
                if (msg != null) scope.launch { snackbar.showSnackbar(msg) }
            },
            onError = { msg ->
                scope.launch { snackbar.showSnackbar(msg) }
            },
        )
    }
}

/**
 * 首页列表（工作区分组 + 可折叠 sticky header）；与连接状态解耦，Roborazzi 预览/截图测试直接喂假数据。
 */
@Composable
fun HomeList(
    state: CoreConnection.State,
    activity: String?,
    pending: List<PendingApproval>,
    /** SSE live 流与 pending 都只反映当前挂接会话——只有这张卡能用实时源覆盖轮询。 */
    currentSessionId: String?,
    sections: List<SessionSection>,
    onOpenSession: (String) -> Unit,
    modifier: Modifier = Modifier,
    collapsedSectionKeys: Set<String> = emptySet(),
    onToggleSection: ((String) -> Unit)? = null,
    onLongClickSession: ((SessionListEntry) -> Unit)? = null,
    archivedCount: Int = 0,
    showArchived: Boolean = false,
    onToggleArchived: (() -> Unit)? = null,
) {
    LazyColumn(
        contentPadding = PaddingValues(
            start = ScreenPadding,
            end = ScreenPadding,
            top = 12.dp,
            bottom = GlassNavBarContentPadding,
        ),
        verticalArrangement = Arrangement.spacedBy(BlockSpacing),
        modifier = modifier,
    ) {
        item { HomeHeader(state, Modifier.fillMaxWidth()) }

        if (sections.isEmpty()) {
            item { EmptySessions(archivedCount, showArchived, onToggleArchived, Modifier.fillMaxWidth()) }
        }
        sections.forEach { section ->
            val sectionKey = section.workspaceId ?: "_ungrouped"
            val collapsed = sectionKey in collapsedSectionKeys
            // sticky：长列表滚动时工作区头常驻，点击可折叠该工作区
            stickyHeader(key = "hdr-$sectionKey") {
                SectionHeader(
                    section = section,
                    collapsed = collapsed,
                    onClick = onToggleSection?.let { { it(sectionKey) } },
                )
            }
            if (!collapsed) {
                items(section.sessions, key = { it.sessionId }) { entry ->
                    val isCurrent = entry.sessionId == currentSessionId
                    SessionCard(
                        liveActivity = if (isCurrent) activity else null,
                        pending = if (isCurrent) pending else emptyList(),
                        session = entry,
                        current = isCurrent,
                        modifier = Modifier.fillMaxWidth(),
                        onClick = { onOpenSession(entry.sessionId) },
                        onLongClick = onLongClickSession?.let { { it(entry) } },
                    )
                }
            }
        }
        if (sections.isNotEmpty() && archivedCount > 0 && onToggleArchived != null) {
            item(key = "archived-toggle") {
                Box(Modifier.fillMaxWidth().padding(top = 6.dp), contentAlignment = Alignment.Center) {
                    TextButton(onClick = onToggleArchived) {
                        Icon(Icons.Outlined.Inventory2, contentDescription = null, modifier = Modifier.size(16.dp))
                        Text(
                            if (showArchived) " 隐藏已归档 ($archivedCount)" else " 显示已归档 ($archivedCount)",
                            style = MaterialTheme.typography.labelMedium,
                        )
                    }
                }
            }
        }
    }
}

/** 工作区分区头：弹性旋转箭头 + 标题 + 会话数胶囊；目录缺失做图标警示。 */
@Composable
private fun SectionHeader(
    section: SessionSection,
    collapsed: Boolean = false,
    onClick: (() -> Unit)? = null,
) {
    val chevronRotation by animateFloatAsState(if (collapsed) -90f else 0f, label = "sectionChevron")
    Row(
        Modifier
            .fillMaxWidth()
            .background(MaterialTheme.colorScheme.surface)
            .then(if (onClick != null) Modifier.clickable(onClick = onClick) else Modifier)
            .padding(vertical = 6.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(6.dp),
    ) {
        if (onClick != null) {
            Icon(
                Icons.Filled.KeyboardArrowDown,
                contentDescription = if (collapsed) "展开" else "收起",
                tint = MaterialTheme.colorScheme.primary,
                modifier = Modifier
                    .size(18.dp)
                    .graphicsLayer { rotationZ = chevronRotation },
            )
        }
        Text(
            section.title,
            style = MaterialTheme.typography.titleSmall,
            color = MaterialTheme.colorScheme.primary,
        )
        Surface(
            shape = MaterialTheme.shapes.extraSmall,
            color = MaterialTheme.colorScheme.surfaceContainerHigh,
        ) {
            Text(
                "${section.sessions.size}",
                style = MaterialTheme.typography.labelSmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                modifier = Modifier.padding(horizontal = 6.dp, vertical = 1.dp),
            )
        }
        if (section.missingDir) {
            Icon(
                Icons.Outlined.FolderOff,
                contentDescription = "目录缺失",
                tint = QaqhTheme.colors.error,
                modifier = Modifier.size(15.dp),
            )
        }
    }
}

/** 顶部：应用名大标题 + 语义连接图标 Token（endpoint 等细节移到设置屏）。 */
@Composable
private fun HomeHeader(state: CoreConnection.State, modifier: Modifier = Modifier) {
    val colors = QaqhTheme.colors
    val (icon, label, color) = when (state) {
        is CoreConnection.State.Connected -> Triple(Icons.Outlined.CloudDone, "已连接", colors.success)
        is CoreConnection.State.Connecting -> Triple(Icons.Outlined.CloudSync, "连接中…", colors.waiting)
        is CoreConnection.State.Failed -> Triple(Icons.Outlined.CloudOff, "重试中", colors.error)
        CoreConnection.State.Disconnected -> Triple(Icons.Outlined.CloudOff, "未连接", MaterialTheme.colorScheme.outline)
    }
    Row(
        modifier = modifier.padding(vertical = 2.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.SpaceBetween,
    ) {
        Text("QAQ Harness", style = MaterialTheme.typography.headlineLarge)
        AnimatedContent(
            targetState = state::class to label,
            transitionSpec = { fadeIn() togetherWith fadeOut() },
            label = "connBadge",
        ) { (_, text) ->
            Surface(
                shape = MaterialTheme.shapes.small,
                color = color.copy(alpha = 0.12f),
            ) {
                Row(
                    Modifier.padding(horizontal = 10.dp, vertical = 5.dp),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(5.dp),
                ) {
                    Icon(icon, contentDescription = null, tint = color, modifier = Modifier.size(15.dp))
                    Text(
                        text,
                        style = MaterialTheme.typography.labelMedium,
                        color = color,
                        maxLines = 1,
                    )
                }
            }
        }
    }
}

@Composable
private fun EmptySessions(
    archivedCount: Int = 0,
    showArchived: Boolean = false,
    onToggleArchived: (() -> Unit)? = null,
    modifier: Modifier = Modifier,
) {
    Column(modifier.padding(vertical = 48.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
        Text(
            if (archivedCount > 0 && !showArchived) {
                "当前仅有 $archivedCount 个已归档会话\n可展开已归档，或新建一个会话"
            } else {
                "等待发现活跃会话…\n下拉刷新，或点右下角新建一个会话"
            },
            style = MaterialTheme.typography.bodyMedium,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
        )
        if (archivedCount > 0 && !showArchived && onToggleArchived != null) {
            TextButton(onClick = onToggleArchived) {
                Text("显示已归档 ($archivedCount)")
            }
        }
    }
}

/**
 * 单行紧凑会话条目：状态小点 + 单行标题 + 属性微标（⚡临时 / 归档）+ 相对时间。
 * 表面三档：等待介入 tertiaryContainer / 当前挂接 surfaceContainerHigh / 普通 surfaceContainer。
 */
@Composable
private fun SessionCard(
    liveActivity: String?,
    pending: List<PendingApproval>,
    session: SessionListEntry,
    current: Boolean,
    modifier: Modifier = Modifier,
    onClick: () -> Unit = {},
    onLongClick: (() -> Unit)? = null,
) {
    val haptic = LocalHapticFeedback.current
    val view = activityViewOf(session, liveActivity, pending)
    val waiting = view == ActivityView.WAITING_USER ||
        view == ActivityView.WAITING_PERMISSION ||
        view == ActivityView.WAITING_ASK ||
        view == ActivityView.WAITING_PLAN
    val summary = session.displayTitle
    Card(
        modifier = modifier
            .then(
                if (onLongClick != null) {
                    Modifier.combinedClickable(
                        onClick = onClick,
                        onLongClick = {
                            haptic.performHapticFeedback(HapticFeedbackType.LongPress)
                            onLongClick()
                        },
                        role = Role.Button,
                    )
                } else {
                    Modifier.clickable(onClick = onClick, role = Role.Button)
                },
            )
            .semantics { contentDescription = "${view.label} ${summary ?: "未命名会话"}" },
        shape = MaterialTheme.shapes.medium,
        colors = CardDefaults.cardColors(
            containerColor = when {
                waiting -> MaterialTheme.colorScheme.tertiaryContainer.copy(alpha = 0.65f)
                current -> MaterialTheme.colorScheme.surfaceContainerHigh
                else -> MaterialTheme.colorScheme.surfaceContainer
            },
        ),
    ) {
        Row(
            Modifier
                .fillMaxWidth()
                .alpha(if (session.archived) 0.65f else 1f)
                .padding(horizontal = RowHorizontalPadding, vertical = RowVerticalPadding),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            ActivityStatusToken(view)
            Text(
                summary ?: "未命名会话",
                style = MaterialTheme.typography.titleSmall,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier
                    .weight(1f)
                    .alpha(if (summary == null) 0.6f else 1f),
            )
            if (session.ephemeral) {
                Icon(
                    Icons.Filled.Bolt,
                    contentDescription = "临时会话",
                    tint = MaterialTheme.colorScheme.primary,
                    modifier = Modifier.size(14.dp),
                )
            }
            if (session.archived) {
                Icon(
                    Icons.Outlined.Inventory2,
                    contentDescription = "已归档",
                    tint = MaterialTheme.colorScheme.onSurfaceVariant,
                    modifier = Modifier.size(13.dp),
                )
            }
            Text(
                relativeTimeLabel(session.updatedAt, System.currentTimeMillis()),
                style = MaterialTheme.typography.labelSmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                maxLines = 1,
            )
        }
    }
}

/** 带参新建会话 BottomSheet（工作区 cwd + 可选标题 + tool_mode）。 */
@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun CreateSessionSheet(
    workspaces: List<WorkspaceEntry>,
    onDismiss: () -> Unit,
    onCreated: (String) -> Unit,
    onCreatedNoId: () -> Unit,
) {
    val scope = rememberCoroutineScope()
    val sortedWorkspaces = remember(workspaces) { workspaces.sortedBy { it.order } }
    var selectedCwd by remember(sortedWorkspaces) {
        mutableStateOf(sortedWorkspaces.firstOrNull { !it.missingDir }?.path)
    }
    var title by remember { mutableStateOf("") }
    var toolMode by remember { mutableStateOf("standard") }
    var submitting by remember { mutableStateOf(false) }
    var errorMsg by remember { mutableStateOf<String?>(null) }

    ModalBottomSheet(onDismissRequest = { if (!submitting) onDismiss() }) {
        Column(
            Modifier
                .fillMaxWidth()
                .verticalScroll(rememberScrollState())
                .padding(horizontal = 20.dp)
                .padding(bottom = 28.dp),
            verticalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            Text("新建会话", style = MaterialTheme.typography.titleLarge)

            Text("目标工作区", style = MaterialTheme.typography.labelLarge, color = MaterialTheme.colorScheme.onSurfaceVariant)
            Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
                sortedWorkspaces.forEach { ws ->
                    val selected = selectedCwd == ws.path
                    Surface(
                        onClick = { if (!ws.missingDir && !submitting) selectedCwd = ws.path },
                        enabled = !ws.missingDir && !submitting,
                        shape = MaterialTheme.shapes.medium,
                        color = if (selected) MaterialTheme.colorScheme.primaryContainer else MaterialTheme.colorScheme.surfaceContainer,
                        modifier = Modifier.fillMaxWidth(),
                    ) {
                        Row(
                            Modifier.padding(horizontal = 12.dp, vertical = 10.dp),
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(10.dp),
                        ) {
                            Icon(
                                if (ws.missingDir) Icons.Outlined.FolderOff else Icons.Outlined.Folder,
                                contentDescription = null,
                                tint = if (ws.missingDir) MaterialTheme.colorScheme.error else MaterialTheme.colorScheme.primary,
                                modifier = Modifier.size(18.dp),
                            )
                            Column(Modifier.weight(1f)) {
                                Text(
                                    ws.title.ifBlank { ws.path.substringAfterLast('\\').substringAfterLast('/').ifBlank { ws.id } },
                                    style = MaterialTheme.typography.titleSmall,
                                    maxLines = 1,
                                    overflow = TextOverflow.Ellipsis,
                                )
                                Text(
                                    if (ws.missingDir) "目录缺失 · ${ws.path}" else ws.path,
                                    style = MaterialTheme.typography.labelSmall,
                                    color = if (ws.missingDir) MaterialTheme.colorScheme.error else MaterialTheme.colorScheme.onSurfaceVariant,
                                    maxLines = 1,
                                    overflow = TextOverflow.Ellipsis,
                                )
                            }
                            if (selected) {
                                Icon(Icons.Filled.Check, contentDescription = null, tint = MaterialTheme.colorScheme.primary, modifier = Modifier.size(18.dp))
                            }
                        }
                    }
                }
                Surface(
                    onClick = { if (!submitting) selectedCwd = null },
                    enabled = !submitting,
                    shape = MaterialTheme.shapes.medium,
                    color = if (selectedCwd == null) MaterialTheme.colorScheme.primaryContainer else MaterialTheme.colorScheme.surfaceContainer,
                    modifier = Modifier.fillMaxWidth(),
                ) {
                    Row(
                        Modifier.padding(horizontal = 12.dp, vertical = 10.dp),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(10.dp),
                    ) {
                        Icon(Icons.Outlined.Folder, contentDescription = null, tint = MaterialTheme.colorScheme.onSurfaceVariant, modifier = Modifier.size(18.dp))
                        Text("默认临时工作区（不绑定项目目录）", style = MaterialTheme.typography.bodyMedium, modifier = Modifier.weight(1f))
                        if (selectedCwd == null) {
                            Icon(Icons.Filled.Check, contentDescription = null, tint = MaterialTheme.colorScheme.primary, modifier = Modifier.size(18.dp))
                        }
                    }
                }
            }

            OutlinedTextField(
                value = title,
                onValueChange = { title = it },
                label = { Text("标题（可选）") },
                placeholder = { Text("留空则由首轮提问自动命名") },
                singleLine = true,
                enabled = !submitting,
                modifier = Modifier.fillMaxWidth(),
            )

            Text("工具模式", style = MaterialTheme.typography.labelLarge, color = MaterialTheme.colorScheme.onSurfaceVariant)
            FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                listOf(
                    Triple("standard", "标准工具", Icons.Outlined.Build),
                    Triple("minimal", "精简工具", Icons.Filled.Bolt),
                ).forEach { (mode, label, icon) ->
                    FilledTonalToggleButton(
                        checked = toolMode == mode,
                        onCheckedChange = { checked -> if (checked && !submitting) toolMode = mode },
                        enabled = !submitting,
                    ) {
                        Icon(icon, contentDescription = null, modifier = Modifier.size(16.dp))
                        Text(" $label")
                    }
                }
            }

            errorMsg?.let { err ->
                Text(err, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.error)
            }

            Button(
                enabled = !submitting,
                onClick = {
                    val conn = ConnectionService.activeConnection()
                    if (conn == null) {
                        errorMsg = "未连接到电脑端"
                        return@Button
                    }
                    submitting = true
                    errorMsg = null
                    scope.launch {
                        try {
                            val ack = conn.createSession(
                                cwd = selectedCwd,
                                title = title.takeIf { it.isNotBlank() },
                                toolMode = toolMode,
                            )
                            if (ack.status == "accepted") {
                                val newId = ack.createdSessionId
                                if (!newId.isNullOrBlank()) onCreated(newId) else onCreatedNoId()
                            } else {
                                errorMsg = ack.message ?: ack.code ?: "创建会话被拒绝"
                            }
                        } catch (e: kotlinx.coroutines.CancellationException) {
                            throw e
                        } catch (e: Exception) {
                            errorMsg = e.message ?: "创建会话失败"
                        } finally {
                            submitting = false
                        }
                    }
                },
                modifier = Modifier.fillMaxWidth(),
            ) {
                Text(if (submitting) "正在创建…" else "创建并开始")
            }
        }
    }
}

/** 长按会话弹层：移动到工作区 / 移出工作区 / 归档切换。 */
@Composable
private fun SessionActionsSheet(
    session: SessionListEntry,
    workspaces: List<WorkspaceEntry>,
    onDismiss: () -> Unit,
    onCompleted: (String?) -> Unit,
    onError: (String) -> Unit,
) {
    val scope = rememberCoroutineScope()
    var busy by remember { mutableStateOf(false) }
    val currentWsId = remember(session, workspaces) {
        session.workspaceId ?: workspaces.firstOrNull { session.sessionId in it.sessionIds }?.id
    }
    val sortedWorkspaces = remember(workspaces) { workspaces.sortedBy { it.order } }

    fun runCommand(successToast: String, block: suspend (CoreConnection) -> com.qaqh.harness.data.ringing.model.CommandAck) {
        val conn = ConnectionService.activeConnection() ?: run {
            onError("未连接到电脑端")
            return
        }
        busy = true
        scope.launch {
            try {
                val ack = block(conn)
                if (ack.status == "accepted") onCompleted(successToast)
                else onError(ack.message ?: ack.code ?: "操作未受理")
            } catch (e: kotlinx.coroutines.CancellationException) {
                throw e
            } catch (e: Exception) {
                onError(e.message ?: "操作失败")
            } finally {
                busy = false
            }
        }
    }

    ModalBottomSheet(onDismissRequest = { if (!busy) onDismiss() }) {
        Column(
            Modifier
                .fillMaxWidth()
                .verticalScroll(rememberScrollState())
                .padding(horizontal = 20.dp)
                .padding(bottom = 28.dp),
            verticalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            Text(
                session.displayTitle ?: "未命名会话",
                style = MaterialTheme.typography.titleMedium,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
            HorizontalDivider()

            Text("移动到工作区", style = MaterialTheme.typography.labelLarge, color = MaterialTheme.colorScheme.onSurfaceVariant)
            sortedWorkspaces.forEach { ws ->
                val isHere = ws.id == currentWsId
                Surface(
                    onClick = {
                        if (!busy && !isHere) {
                            runCommand("已移动到 ${ws.title}") { it.moveSessionToWorkspace(session.sessionId, ws.id) }
                        }
                    },
                    enabled = !busy && !isHere,
                    shape = MaterialTheme.shapes.medium,
                    color = if (isHere) MaterialTheme.colorScheme.primaryContainer else MaterialTheme.colorScheme.surfaceContainer,
                    modifier = Modifier.fillMaxWidth(),
                ) {
                    Row(
                        Modifier.padding(horizontal = 12.dp, vertical = 10.dp),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(10.dp),
                    ) {
                        Icon(Icons.AutoMirrored.Outlined.DriveFileMove, contentDescription = null, modifier = Modifier.size(18.dp))
                        Text(ws.title.ifBlank { ws.id }, style = MaterialTheme.typography.bodyMedium, modifier = Modifier.weight(1f))
                        if (isHere) {
                            Icon(Icons.Filled.Check, contentDescription = null, tint = MaterialTheme.colorScheme.primary, modifier = Modifier.size(18.dp))
                        }
                    }
                }
            }
            if (currentWsId != null) {
                Surface(
                    onClick = {
                        if (!busy) runCommand("已移回未分组") { it.detachSessionFromWorkspace(session.sessionId) }
                    },
                    enabled = !busy,
                    shape = MaterialTheme.shapes.medium,
                    color = MaterialTheme.colorScheme.surfaceContainer,
                    modifier = Modifier.fillMaxWidth(),
                ) {
                    Row(
                        Modifier.padding(horizontal = 12.dp, vertical = 10.dp),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(10.dp),
                    ) {
                        Icon(Icons.Outlined.FolderOff, contentDescription = null, modifier = Modifier.size(18.dp))
                        Text("移出工作区（未分组）", style = MaterialTheme.typography.bodyMedium)
                    }
                }
            }

            HorizontalDivider(Modifier.padding(vertical = 4.dp))
            Surface(
                onClick = {
                    val nextArchived = !session.archived
                    if (!busy) {
                        runCommand(if (nextArchived) "已归档会话" else "已取消归档") {
                            it.setSessionArchived(session.sessionId, nextArchived)
                        }
                    }
                },
                enabled = !busy,
                shape = MaterialTheme.shapes.medium,
                color = MaterialTheme.colorScheme.surfaceContainer,
                modifier = Modifier.fillMaxWidth(),
            ) {
                Row(
                    Modifier.padding(horizontal = 12.dp, vertical = 10.dp),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(10.dp),
                ) {
                    Icon(Icons.Outlined.Inventory2, contentDescription = null, modifier = Modifier.size(18.dp))
                    Text(if (session.archived) "取消归档" else "归档此会话", style = MaterialTheme.typography.bodyMedium)
                }
            }
        }
    }
}

/** 预览/截图喂假数据的样例分区（Roborazzi 基线用它；真机走真实 flow）。 */
internal fun sampleSections(): List<SessionSection> {
    fun entry(id: String, ws: String?, updatedAt: Long, title: String) =
        com.qaqh.harness.data.ringing.model.SessionListEntry(
            sessionId = id,
            updatedAt = updatedAt,
            model = "glm-4.7",
            title = title,
            turnCount = 3,
            status = "idle",
            workspaceId = ws,
        )
    return listOf(
        SessionSection(
            workspaceId = "ws-a",
            title = "qaqh-backend",
            missingDir = false,
            sessions = listOf(
                entry("s2", "ws-a", (System.currentTimeMillis() - 90_000) / 1000, "重构 ringing v2 的 SSE 帧解码"),
                entry("s1", "ws-a", (System.currentTimeMillis() - 3_600_000) / 1000, "修复 bootstrap 409 租约风暴"),
            ),
        ),
        SessionSection(
            workspaceId = null,
            title = "未分组",
            missingDir = false,
            sessions = listOf(
                entry("s3", null, (System.currentTimeMillis() - 86_400_000) / 1000, "调查 ColorOS 胶囊通知被合并的问题"),
            ),
        ),
    )
}
