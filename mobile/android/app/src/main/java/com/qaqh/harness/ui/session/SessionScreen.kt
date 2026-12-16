@file:OptIn(
    androidx.compose.material3.ExperimentalMaterial3Api::class,
    androidx.compose.material3.ExperimentalMaterial3ExpressiveApi::class,
)

package com.qaqh.harness.ui.session

import androidx.activity.compose.LocalActivity
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.PickVisualMediaRequest
import androidx.activity.result.contract.ActivityResultContracts
import android.content.Context
import android.graphics.ImageDecoder
import android.net.Uri
import android.provider.OpenableColumns
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.slideInVertically
import androidx.compose.animation.slideOutVertically
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.ime
import androidx.compose.foundation.layout.navigationBars
import androidx.compose.foundation.layout.statusBars
import androidx.compose.foundation.layout.union
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyRow
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.Button
import androidx.compose.material3.Card
import androidx.compose.material3.CardDefaults
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.FilterChip
import androidx.compose.material3.FilledIconButton
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.LinearWavyProgressIndicator
import androidx.compose.material3.LoadingIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.OutlinedTextFieldDefaults
import androidx.compose.material3.SmallFloatingActionButton
import androidx.compose.material3.SnackbarHost
import androidx.compose.material3.SnackbarHostState
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.automirrored.filled.Send
import androidx.compose.material.icons.filled.Close
import androidx.compose.material.icons.filled.KeyboardArrowDown
import androidx.compose.material.icons.outlined.AttachFile
import androidx.compose.material.icons.outlined.Checklist
import androidx.compose.material.icons.outlined.Image
import androidx.compose.material.icons.outlined.Psychology
import androidx.compose.material.icons.outlined.VerifiedUser
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.snapshotFlow
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.produceState
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.fragment.app.FragmentActivity
import com.mikepenz.markdown.compose.components.markdownComponents
import com.mikepenz.markdown.compose.elements.highlightedCodeBlock
import com.mikepenz.markdown.compose.elements.highlightedCodeFence
import com.mikepenz.markdown.m3.Markdown
import com.mikepenz.markdown.m3.elements.MarkdownCheckBox
import com.mikepenz.markdown.m3.markdownTypography
import com.qaqh.harness.connection.ConnectionService
import com.qaqh.harness.connection.PendingApproval
import com.qaqh.harness.data.core.CoreConnection
import com.qaqh.harness.data.device.DocumentHelper
import com.qaqh.harness.data.ringing.SessionTimeline
import com.qaqh.harness.data.ringing.TurnSegmenter
import com.qaqh.harness.data.ringing.model.AskAnswer
import com.qaqh.harness.data.ringing.model.TimelineBlock
import com.qaqh.harness.data.ringing.model.TimelineTurn
import com.qaqh.harness.ui.home.ActivityView
import com.qaqh.harness.ui.home.activityViewOf
import com.qaqh.harness.ui.approvals.authenticateForApproval
import com.qaqh.harness.ui.theme.ActivityStatusToken
import com.qaqh.harness.ui.theme.QaqhTheme
import com.qaqh.harness.ui.theme.activityTokenColor
import kotlinx.coroutines.launch

// ---- 布局常量（与 HomeScreen 同一尺度体系）----
private val ScreenPadding = 16.dp
private val BlockSpacing = 8.dp
private val CardInnerPadding = 12.dp

@Composable
fun SessionScreen(
    sessionId: String,
    onBack: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    val connection = ConnectionService.activeConnection()

    if (connection == null) {
        Column(modifier.fillMaxSize().padding(ScreenPadding)) {
            Text("未连接", style = MaterialTheme.typography.titleMedium)
            OutlinedButton(onClick = onBack, modifier = Modifier.padding(top = BlockSpacing)) { Text("返回") }
        }
        return
    }

    val timeline = remember(connection, sessionId) { SessionTimeline(connection, sessionId, scope) }
    val turns by timeline.turns.collectAsState()
    val status by timeline.status.collectAsState()
    val todos by timeline.todos.collectAsState()
    val pendingApprovals by ConnectionService.pendingApprovals.collectAsState()
    val approvals = pendingApprovals.filter { it.sessionId == sessionId }
    val respondError by ConnectionService.lastRespondError.collectAsState()
    val sendError by timeline.sendError.collectAsState()
    val activity by ConnectionService.activity.collectAsState()
    var input by remember { mutableStateOf("") }
    var stagedAttachments by remember { mutableStateOf<List<StagedAttachment>>(emptyList()) }
    var sending by remember { mutableStateOf(false) }
    val snackbarHostState = remember { SnackbarHostState() }

    // Android 原生“选完即发”零拷贝附件：通过 Photo Picker / SAF 获取 Uri，直接 detachFd 交 Rust 直读
    fun dispatchUrisZeroCopy(uris: List<Uri>) {
        if (uris.isEmpty() || sending) return
        val caption = input.trim()
        input = ""
        sending = true
        scope.launch {
            val fds = mutableListOf<CoreConnection.FdAttachment>()
            var handedOff = false
            try {
                // PDF 文档：优先用系统原生 PdfRenderer 在内存渲染页面发给视觉模型（扫描件也能看懂）
                if (uris.size == 1) {
                    val singleUri = uris.first()
                    val meta = resolveUriMetadata(context, singleUri)
                    if (DocumentHelper.isPdf(meta.first, meta.second)) {
                        val pages = kotlinx.coroutines.withContext(kotlinx.coroutines.Dispatchers.IO) {
                            DocumentHelper.renderPdfPagesToPng(context, singleUri)
                        }
                        if (pages.isNotEmpty()) {
                            val prompt = caption.ifBlank {
                                "请帮我看看这份 PDF 文档（${meta.first}，共渲染前 ${pages.size} 页），用通俗大白话总结重点和需要注意的地方。"
                            }
                            handedOff = true
                            timeline.sendRenderedImages(pages, prompt)
                            return@launch
                        }
                    }
                }
                for (uri in uris) {
                    val pfd = context.contentResolver.openFileDescriptor(uri, "r")
                        ?: continue
                    val fd = pfd.detachFd()
                    val meta = resolveUriMetadata(context, uri)
                    fds += CoreConnection.FdAttachment(
                        fd = fd,
                        displayName = meta.first,
                        mimeType = meta.second,
                    )
                }
                if (fds.isNotEmpty()) {
                    handedOff = true
                    timeline.sendAttachments(fds, caption)
                } else {
                    snackbarHostState.showSnackbar("无法打开所选附件")
                }
            } catch (e: Exception) {
                if (!handedOff) {
                    fds.forEach { item ->
                        runCatching { android.os.ParcelFileDescriptor.adoptFd(item.fd).close() }
                    }
                }
                snackbarHostState.showSnackbar("读取附件失败：${e.message ?: e.javaClass.simpleName}")
            } finally {
                sending = false
            }
        }
    }

    fun stageUris(uris: List<Uri>) {
        if (uris.isEmpty()) return
        val existing = stagedAttachments.mapTo(HashSet()) { it.uri }
        val additions = uris.filterNot { it in existing }.map { uri ->
            val meta = resolveUriMetadata(context, uri)
            StagedAttachment(uri = uri, displayName = meta.first, mimeType = meta.second)
        }
        if (additions.isNotEmpty()) {
            stagedAttachments = (stagedAttachments + additions).take(5)
        }
    }

    val imagePickerLauncher = rememberLauncherForActivityResult(
        contract = ActivityResultContracts.PickMultipleVisualMedia(maxItems = 5),
    ) { uris ->
        stageUris(uris)
    }

    val filePickerLauncher = rememberLauncherForActivityResult(
        contract = ActivityResultContracts.OpenDocument(),
    ) { uri ->
        if (uri != null) stageUris(listOf(uri))
    }

    // 进入会话：服务切流 + attach；退出时停 SSE
    LaunchedEffect(sessionId) { ConnectionService.selectSession(sessionId) }
    DisposableEffect(sessionId) {
        timeline.start(onError = {})
        onDispose { timeline.stop() }
    }

    // ---- 首屏直达最新消息 + 轻量追底（reverseLayout = true）----
    // 反向列表下 index=0 即最新回合的底边：打开会话首帧直接从最底部的最新消息开始布局与渲染，
    // 既免去了从第 1 轮先渲染再跳底的闪烁与长会话测量开销，也让流式增长与软键盘弹出自然顶住底边。
    val listState = rememberLazyListState()
    var followBottom by remember { mutableStateOf(true) }
    val reversedTurns = remember(turns) { turns.asReversed() }
    LaunchedEffect(listState) {
        listState.interactionSource.interactions.collect { interaction ->
            when (interaction) {
                is androidx.compose.foundation.interaction.DragInteraction.Start -> followBottom = false
                is androidx.compose.foundation.interaction.DragInteraction.Stop,
                is androidx.compose.foundation.interaction.DragInteraction.Cancel,
                -> if (!listState.canScrollBackward) followBottom = true
            }
        }
    }
    // 新回合出现（用户刚发消息 / 正在跟随底部）：立即滚回 index=0（最新回合底边）
    val newestTurnId = turns.lastOrNull()?.turnId
    var seenTurnId by remember { mutableStateOf<String?>(null) }
    LaunchedEffect(newestTurnId) {
        val previous = seenTurnId
        seenTurnId = newestTurnId
        if (newestTurnId == null || previous == null || previous == newestTurnId) {
            return@LaunchedEffect
        }
        if (turns.lastOrNull()?.userText != null) followBottom = true
        if (followBottom) listState.scrollToItem(0)
    }
    // 历史分页：反向列表滚到最顶部（无法继续向更早项滚动）时触发加载更早一页
    LaunchedEffect(listState, reversedTurns.size) {
        snapshotFlow { !listState.canScrollForward }
            .collect { atTop ->
                if (atTop && reversedTurns.isNotEmpty()) {
                    timeline.loadOlder()
                }
            }
    }

    // 错误提示走 Snackbar：不再占输入区上方常驻行（与审批条叠罗汉）
    LaunchedEffect(sendError) {
        val err = sendError ?: return@LaunchedEffect
        snackbarHostState.showSnackbar(err)
        timeline.consumeSendError()
    }
    LaunchedEffect(respondError) {
        val err = respondError ?: return@LaunchedEffect
        snackbarHostState.showSnackbar(err)
        ConnectionService.consumeRespondError()
    }

    // 待办通知已改为 ConnectionService 全局跟踪器驱动（离开聊天屏仍更新/上胶囊），
    // 聊天屏内只保留一行入口 chip

    // 底部 inset 取 nav bar 与键盘的较大者；顶部让出状态栏（聊天屏全屏覆盖 tab 壳，无 Scaffold 提供 padding）
    Column(
        modifier
            .fillMaxSize()
            .windowInsetsPadding(
                WindowInsets.ime
                    .union(WindowInsets.navigationBars)
                    .union(WindowInsets.statusBars),
            ),
    ) {
        // 顶栏：返回 + 会话摘要/ULID + 模型 chip + 状态点
        val listEntry by ConnectionService.sessions.collectAsState()
        val sessionInfo by ConnectionService.sessionInfo.collectAsState()
        val entry = remember(listEntry, sessionInfo, sessionId) {
            listEntry.find { it.sessionId == sessionId } ?: sessionInfo?.takeIf { it.sessionId == sessionId }
        }
        Row(
            Modifier.fillMaxWidth().padding(horizontal = ScreenPadding, vertical = 8.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(BlockSpacing),
        ) {
            IconButton(onClick = onBack) {
                Icon(Icons.AutoMirrored.Filled.ArrowBack, contentDescription = "返回")
            }
            Column(Modifier.weight(1f)) {
                Text(
                    entry?.displayTitle?.takeIf { it.isNotBlank() } ?: "会话 ${sessionId.take(8)}…",
                    style = MaterialTheme.typography.titleMedium,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
                // 本屏就是当前挂接会话：status 为准，live activity/pending 实时覆盖
                val view = activityViewOf(entry, activity, approvals)
                Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                    entry?.model?.let { model ->
                        Text(
                            model,
                            style = MaterialTheme.typography.labelSmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                        )
                        Text("·", style = MaterialTheme.typography.labelSmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
                    }
                    ActivityStatusToken(view, Modifier.size(14.dp))
                    AnimatedContent(
                        targetState = view,
                        transitionSpec = { fadeIn() togetherWith fadeOut() },
                        label = "headerStatus",
                    ) { statusView ->
                        Text(
                            statusView.label,
                            style = MaterialTheme.typography.labelSmall,
                            color = activityTokenColor(statusView),
                        )
                    }
                }
            }
        }

        // 待办：一行进度 chip（胶囊通知做常驻 surface，聊天区不再嵌大面板）；点开看完整清单
        todos?.takeIf { !it.allDone }?.let { todo ->
            var showTodoSheet by remember { mutableStateOf(false) }
            TodoChip(todo, Modifier.padding(horizontal = ScreenPadding)) { showTodoSheet = true }
            if (showTodoSheet) {
                ModalBottomSheet(onDismissRequest = { showTodoSheet = false }) {
                    TodoPanel(todo, Modifier.padding(horizontal = ScreenPadding).padding(bottom = 24.dp))
                }
            }
        }

        // 聊天区（Box 以便悬浮"回到底部"）
        Box(Modifier.weight(1f).fillMaxWidth()) {
            LazyColumn(
                state = listState,
                reverseLayout = true,
                modifier = Modifier.fillMaxSize(),
                contentPadding = PaddingValues(horizontal = ScreenPadding, vertical = BlockSpacing),
                verticalArrangement = Arrangement.spacedBy(BlockSpacing),
            ) {
                if (reversedTurns.isEmpty()) {
                    when (status) {
                        com.qaqh.harness.data.ringing.SessionTimeline.Status.Loading ->
                            item(key = "empty-loading") { Text("加载中…", style = MaterialTheme.typography.bodySmall) }
                        is com.qaqh.harness.data.ringing.SessionTimeline.Status.Error ->
                            item(key = "empty-error") {
                                Text(
                                    (status as com.qaqh.harness.data.ringing.SessionTimeline.Status.Error).message,
                                    color = MaterialTheme.colorScheme.error,
                                    style = MaterialTheme.typography.bodySmall,
                                )
                            }
                        else -> Unit
                    }
                } else {
                    items(reversedTurns, key = { it.turnId }) { turn -> TurnItem(turn) }
                    // 反向列表里尾部即视觉顶部：放历史分页指示
                    when (status) {
                        com.qaqh.harness.data.ringing.SessionTimeline.Status.Loading ->
                            item(key = "pager-top-loading") {
                                Text(
                                    "加载更早…",
                                    style = MaterialTheme.typography.bodySmall,
                                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                                    modifier = Modifier.fillMaxWidth().padding(vertical = BlockSpacing),
                                )
                            }
                        is com.qaqh.harness.data.ringing.SessionTimeline.Status.Error ->
                            item(key = "pager-top-error") {
                                Text(
                                    "加载更早失败，点按重试",
                                    color = MaterialTheme.colorScheme.error,
                                    style = MaterialTheme.typography.bodySmall,
                                    modifier = Modifier.fillMaxWidth().clickable { timeline.loadOlder() },
                                )
                            }
                        else -> Unit
                    }
                }
            }
            // 回到底部：反向列表下离开 index=0（canScrollBackward）即浮现
            val awayFromBottom by remember { derivedStateOf { listState.canScrollBackward } }
            androidx.compose.animation.AnimatedVisibility(
                visible = awayFromBottom,
                enter = fadeIn() + slideInVertically { it / 2 },
                exit = fadeOut() + slideOutVertically { it / 2 },
                modifier = Modifier
                    .align(Alignment.BottomEnd)
                    .padding(end = ScreenPadding, bottom = BlockSpacing),
            ) {
                SmallFloatingActionButton(onClick = {
                    followBottom = true
                    scope.launch { listState.scrollToItem(0) }
                }) {
                    Icon(Icons.Filled.KeyboardArrowDown, contentDescription = "回到底部")
                }
            }
        }

        // 待审批（当前会话）：紧凑条，完整卡片进底部弹层（竖屏输入区上方的空间不整段让给卡片）
        if (approvals.isNotEmpty()) {
            ApprovalStrip(approvals, Modifier.padding(horizontal = ScreenPadding))
        }

        SnackbarHost(snackbarHostState)

        if (stagedAttachments.isNotEmpty()) {
            DraftAttachmentStrip(
                attachments = stagedAttachments,
                enabled = !sending,
                onRemove = { target ->
                    stagedAttachments = stagedAttachments.filterNot { it.uri == target.uri }
                },
                modifier = Modifier.padding(horizontal = ScreenPadding),
            )
        }

        // 输入行：零拷贝图片/文件入口 + 胶囊输入框 + 圆形发送钮
        Row(
            Modifier.fillMaxWidth().padding(horizontal = ScreenPadding, vertical = 8.dp),
            verticalAlignment = Alignment.Bottom,
            horizontalArrangement = Arrangement.spacedBy(BlockSpacing),
        ) {
            IconButton(
                enabled = !sending && stagedAttachments.size < 5,
                onClick = {
                    val remaining = (5 - stagedAttachments.size).coerceAtLeast(1)
                    imagePickerLauncher.launch(
                        PickVisualMediaRequest(
                            mediaType = ActivityResultContracts.PickVisualMedia.ImageOnly,
                            maxItems = remaining,
                            isOrderedSelection = true,
                        ),
                    )
                },
            ) {
                Icon(Icons.Outlined.Image, contentDescription = "选择图片")
            }
            IconButton(
                enabled = !sending && stagedAttachments.size < 5,
                onClick = { filePickerLauncher.launch(arrayOf("*/*")) },
            ) {
                Icon(Icons.Outlined.AttachFile, contentDescription = "选择文件")
            }
            OutlinedTextField(
                value = input,
                onValueChange = { input = it },
                placeholder = { Text("发送消息…") },
                modifier = Modifier.weight(1f),
                maxLines = 4,
                shape = MaterialTheme.shapes.extraLarge,
                colors = OutlinedTextFieldDefaults.colors(
                    unfocusedBorderColor = MaterialTheme.colorScheme.surfaceVariant,
                    focusedBorderColor = MaterialTheme.colorScheme.primary.copy(alpha = 0.5f),
                ),
            )
            FilledIconButton(
                enabled = !sending && (input.isNotBlank() || stagedAttachments.isNotEmpty()),
                onClick = {
                    val attachments = stagedAttachments
                    if (attachments.isNotEmpty()) {
                        stagedAttachments = emptyList()
                        dispatchUrisZeroCopy(attachments.map { it.uri })
                    } else {
                        sending = true
                        val text = input.trim()
                        input = ""
                        scope.launch {
                            runCatching { timeline.send(text) }
                            sending = false
                        }
                    }
                },
                shape = CircleShape,
                modifier = Modifier.size(52.dp),
            ) {
                Icon(Icons.AutoMirrored.Filled.Send, contentDescription = "发送")
            }
        }
    }
}

/**
 * 回合内块的时间序：round_num → block_order。渲染与流式追底共用这一份定义，
 * 保证"看到的顺序"与"追底追的那个块"是同一个时序（后端每个 round 即
 * 思考 → 正文 → 工具，任何按 kind 的二次分组都会把正文推到最后）。
 */
internal fun TimelineTurn.orderedBlocks(): List<TimelineBlock> =
    TurnSegmenter.orderedBlocks(this)

/** 流式期只渲染尾部：封顶单次重排版成本（sealed 后由 Markdown 渲染全文）。 */
private fun streamTail(text: String, max: Int = 1_200): String =
    if (text.length <= max + 300) text else "…" + text.takeLast(max)

/**
 * 待办入口芯片：MD3E 胶囊条（图标 Token + 进度文案 + 波浪进度条），点击弹出完整清单（TodoPanel）。
 */
@Composable
private fun TodoChip(
    todo: com.qaqh.harness.data.ringing.model.TodoState,
    modifier: Modifier = Modifier,
    onClick: () -> Unit,
) {
    val current = todo.inProgress
    val progress = (todo.completed.toFloat() / todo.total.coerceAtLeast(1)).coerceIn(0f, 1f)
    Surface(
        onClick = onClick,
        shape = MaterialTheme.shapes.small,
        color = MaterialTheme.colorScheme.surfaceContainerHigh,
        modifier = modifier.fillMaxWidth(),
    ) {
        Column(Modifier.padding(horizontal = 12.dp, vertical = 8.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                Icon(
                    Icons.Outlined.Checklist,
                    contentDescription = null,
                    tint = MaterialTheme.colorScheme.primary,
                    modifier = Modifier.size(16.dp),
                )
                Text(
                    buildString {
                        append("待办 ${todo.completed}/${todo.total}")
                        current?.let { append(" · ").append(it.title.ifBlank { it.id }) }
                    },
                    style = MaterialTheme.typography.labelLarge,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.weight(1f),
                )
            }
            if (todo.total > 0) {
                LinearWavyProgressIndicator(
                    progress = { progress },
                    modifier = Modifier.fillMaxWidth().height(6.dp),
                )
            }
        }
    }
}

/**
 * 待办清单面板：进行中→待办→已完成排序，折叠预览 3 行；全部完成时整个隐藏（调用方保证）。
 */
@Composable
private fun TodoPanel(todo: com.qaqh.harness.data.ringing.model.TodoState, modifier: Modifier = Modifier) {
    var expanded by remember { mutableStateOf(false) }
    val items = todo.ordered()
    val visible = if (expanded) items else items.take(3)
    Card(modifier) {
        Column(Modifier.padding(CardInnerPadding), verticalArrangement = Arrangement.spacedBy(4.dp)) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Text(
                    "待办 ${todo.completed}/${todo.total}",
                    style = MaterialTheme.typography.labelLarge,
                    modifier = Modifier.weight(1f),
                )
                if (items.size > 3) {
                    TextButton(onClick = { expanded = !expanded }) {
                        Text(if (expanded) "收起" else "展开 ${items.size} 项", style = MaterialTheme.typography.labelSmall)
                    }
                }
            }
            visible.forEach { item ->
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(BlockSpacing),
                ) {
                    val (marker, color) = when (item.status) {
                        com.qaqh.harness.data.ringing.model.TodoStatus.COMPLETED ->
                            "✓" to MaterialTheme.colorScheme.primary
                        com.qaqh.harness.data.ringing.model.TodoStatus.IN_PROGRESS ->
                            "▸" to MaterialTheme.colorScheme.tertiary
                        com.qaqh.harness.data.ringing.model.TodoStatus.PENDING ->
                            "○" to MaterialTheme.colorScheme.outline
                    }
                    Text(marker, style = MaterialTheme.typography.bodyMedium, color = color)
                    Text(
                        item.title.ifBlank { item.id },
                        style = MaterialTheme.typography.bodySmall,
                        color = if (item.status == com.qaqh.harness.data.ringing.model.TodoStatus.COMPLETED) {
                            MaterialTheme.colorScheme.onSurfaceVariant
                        } else {
                            MaterialTheme.colorScheme.onSurface
                        },
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                }
            }
        }
    }
}

// ---------- 消息渲染 ----------

/**
 * debug 重组探针：统计自身每 2s 被重组的次数并打日志。
 * 证据用法：流式期间只有"正在生成的那个 turn"计数在涨，其余 turn 恒为 0，
 * 即没有整棵树重渲染（LazyColumn 虚拟化 + item 相等性跳过）。
 */
@Composable
private fun DebugRecomposeCounter(tag: String) {
    if (!com.qaqh.harness.BuildConfig.DEBUG) return
    val count = remember { mutableStateOf(0) }
    androidx.compose.runtime.SideEffect { count.value++ }
    LaunchedEffect(Unit) {
        while (true) {
            kotlinx.coroutines.delay(2_000)
            if (count.value > 0) {
                android.util.Log.d("RecomposeProbe", "$tag recomposed x${count.value} in 2s")
                count.value = 0
            }
        }
    }
}

@Composable
private fun TurnItem(turn: TimelineTurn) {
    // debug 质量探针：未变化的 turn 不应重组（计数持续为 0 即"没有整棵树重渲染"的证据）
    if (com.qaqh.harness.BuildConfig.DEBUG) DebugRecomposeCounter("turn=${turn.turnId.take(8)}")
    // 减负模式（对齐 qaqh-electron TurnSegmenter 规则）：
    // 主聊天流只留用户消息 + 最终回答 / 实质性长结论（+ notice）；
    // 思考、工具及被后续工作跨越的短过场旁白自动收进实时单行摘要，回合定稿后彻底收起。
    val blocks = remember(turn) { turn.orderedBlocks() }
    val projection = remember(turn, blocks) { TurnSegmenter.project(turn, blocks) }
    val contentBlocks = projection.visibleBlocks
    val liveWork: Pair<String, ImageVector>? = remember(turn.sealed, turn.state, projection) {
        if (turn.sealed) {
            null
        } else {
            val active = projection.activeWorkBlock
            when {
                active != null -> ToolFormatter.liveSummary(active)?.let { it to ToolFormatter.liveIcon(active) }
                turn.state == "running" && contentBlocks.none { it.kind == "text" && !it.text.isNullOrBlank() } ->
                    "正在思考" to Icons.Outlined.Psychology
                else -> null
            }
        }
    }

    Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
        turn.userText?.takeIf { it.isNotBlank() }?.let { userText ->
            Box(Modifier.fillMaxWidth(), contentAlignment = Alignment.CenterEnd) {
                Text(
                    userText,
                    style = MaterialTheme.typography.bodyMedium,
                    modifier = Modifier
                        .clip(MaterialTheme.shapes.small)
                        .background(MaterialTheme.colorScheme.primaryContainer)
                        .padding(horizontal = CardInnerPadding, vertical = 8.dp),
                )
            }
        }

        contentBlocks.forEach { block ->
            BlockItem(block)
        }

        if (liveWork != null) {
            LiveWorkSummaryRow(summary = liveWork.first, icon = liveWork.second)
        }
    }
}

/** 进行中单行实时工作摘要：MD3E 变形加载器 + 工具语义 Icon Token + 丝滑文本切换。 */
@Composable
private fun LiveWorkSummaryRow(summary: String, icon: ImageVector) {
    Surface(
        shape = MaterialTheme.shapes.small,
        color = MaterialTheme.colorScheme.surfaceContainerHigh,
        modifier = Modifier.fillMaxWidth(),
    ) {
        Row(
            Modifier.padding(horizontal = 10.dp, vertical = 7.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(BlockSpacing),
        ) {
            LoadingIndicator(
                color = QaqhTheme.colors.working,
                modifier = Modifier.size(16.dp),
            )
            Icon(
                icon,
                contentDescription = null,
                tint = MaterialTheme.colorScheme.onSurfaceVariant,
                modifier = Modifier.size(15.dp),
            )
            AnimatedContent(
                targetState = summary,
                transitionSpec = {
                    (fadeIn() + slideInVertically { it / 3 }) togetherWith
                        (fadeOut() + slideOutVertically { -it / 3 })
                },
                label = "liveSummaryText",
                modifier = Modifier.weight(1f),
            ) { text ->
                Text(
                    text,
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
            }
        }
    }
}

@Composable
private fun BlockItem(block: TimelineBlock) {
    when (block.kind) {
        "text" -> if (!block.text.isNullOrBlank()) {
            if (block.state == "sealed") {
                // 定稿：Markdown 渲染（参数不变时 Compose 跳过重组合，解析只在块定稿时发生一次）
                // 标题映射降到 title 级（库默认 h1=displayLarge，聊天流里一个标题占半屏）；
                // 正文统一 bodyMedium，与流式纯文本一致，避免 sealed 瞬间字号跳变
                Markdown(
                    block.text,
                    typography = markdownTypography(
                        h1 = MaterialTheme.typography.titleLarge,
                        h2 = MaterialTheme.typography.titleLarge,
                        h3 = MaterialTheme.typography.titleMedium,
                        h4 = MaterialTheme.typography.titleMedium,
                        h5 = MaterialTheme.typography.titleSmall,
                        h6 = MaterialTheme.typography.titleSmall,
                        text = MaterialTheme.typography.bodyMedium,
                        paragraph = MaterialTheme.typography.bodyMedium,
                        ordered = MaterialTheme.typography.bodyMedium,
                        bullet = MaterialTheme.typography.bodyMedium,
                        list = MaterialTheme.typography.bodyMedium,
                        table = MaterialTheme.typography.bodyMedium,
                        // code/inlineCode 不传 = 库默认 FontFamily.Monospace(系统等宽)
                    ),
                    // components 一旦传入即覆盖 m3 默认（含其 checkbox），故 checkbox 需一并补齐
                    components = markdownComponents(
                        codeFence = highlightedCodeFence,
                        codeBlock = highlightedCodeBlock,
                        checkbox = { MarkdownCheckBox(it.content, it.node, it.typography.text) },
                    ),
                )
            } else {
                // 流式中：纯文本 + 只渲染尾部（webui 同款策略——增长的段落每帧全量重排版
                // 是 jank 主因，尾部截断把重排版成本封顶；sealed 后全文 Markdown）
                Text(
                    streamTail(block.text),
                    style = MaterialTheme.typography.bodyMedium,
                    modifier = Modifier.fillMaxWidth().padding(vertical = 2.dp),
                )
            }
        }

        "notice" -> Text(
            block.text ?: "",
            style = MaterialTheme.typography.bodySmall,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
        )
    }
}

/** 待审批紧凑条：一行摘要，点开底部弹层看完整卡片（数据源同审批 tab，应答在任一处生效）。 */
@Composable
private fun ApprovalStrip(approvals: List<PendingApproval>, modifier: Modifier = Modifier) {
    var showSheet by remember { mutableStateOf(false) }
    // 全部处理完（乐观移除/SSE resolved）时自动收起弹层
    LaunchedEffect(approvals.size) {
        if (approvals.isEmpty()) showSheet = false
    }
    val first = approvals.first()
    Surface(
        onClick = { showSheet = true },
        shape = MaterialTheme.shapes.medium,
        color = MaterialTheme.colorScheme.tertiaryContainer,
        modifier = modifier.fillMaxWidth(),
    ) {
        Row(
            Modifier.padding(horizontal = 12.dp, vertical = 10.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            Icon(
                Icons.Outlined.VerifiedUser,
                contentDescription = null,
                tint = MaterialTheme.colorScheme.onTertiaryContainer,
                modifier = Modifier.size(16.dp),
            )
            Text(
                if (approvals.size == 1) {
                    "${kindLabel(first.kind)} · ${first.summary}"
                } else {
                    "${approvals.size} 项待处理 · ${kindLabel(first.kind)} 等"
                },
                style = MaterialTheme.typography.labelLarge,
                color = MaterialTheme.colorScheme.onTertiaryContainer,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier.weight(1f),
            )
            Text(
                "处理",
                style = MaterialTheme.typography.labelMedium,
                color = MaterialTheme.colorScheme.tertiary,
            )
        }
    }
    if (showSheet) {
        ModalBottomSheet(onDismissRequest = { showSheet = false }) {
            Column(
                Modifier.fillMaxWidth().verticalScroll(rememberScrollState())
                    .padding(horizontal = ScreenPadding).padding(bottom = 24.dp),
                verticalArrangement = Arrangement.spacedBy(BlockSpacing),
            ) {
                approvals.forEach { ApprovalCard(it) }
            }
        }
    }
}

private fun kindLabel(kind: String): String = when (kind) {
    "plan" -> "计划评审"
    "ask" -> "提问"
    else -> "授权请求"
}

// ---------- 审批卡片（permission / ask / plan） ----------

@Composable
fun ApprovalCard(approval: PendingApproval, modifier: Modifier = Modifier) {
    val context = LocalContext.current
    val activity = LocalActivity.current as? FragmentActivity
    val scope = rememberCoroutineScope()
    var busy by remember(approval.interactionId) { mutableStateOf(false) }
    var authError by remember(approval.interactionId) { mutableStateOf<String?>(null) }
    val selectedOptions = remember(approval.interactionId) { mutableStateMapOf<String, String>() }
    val customAnswers = remember(approval.interactionId) { mutableStateMapOf<String, String>() }
    val questions = approval.askForm?.questions.orEmpty()
    val answers = questions.map { question ->
        AskAnswer(question.id, selectedOptions[question.id] ?: customAnswers[question.id].orEmpty().trim())
    }

    fun respondWithGate(approved: Boolean, submission: List<AskAnswer>? = null) {
        busy = true
        authError = null
        val verb = when (approval.kind) {
            "plan" -> if (approved) "批准计划" else "拒绝计划"
            "ask" -> "关闭提问"
            else -> if (approved) "同意" else "拒绝"
        }
        fun proceed() {
            scope.launch {
                try {
                    ConnectionService.respondApproval(context, approval, approved, submission)
                } finally {
                    busy = false
                }
            }
        }
        // 只有同意授权和批准计划需要生物认证；拒绝与提问无需指纹。
        if (!approved || approval.kind == "ask") {
            proceed()
            return
        }
        if (activity == null) {
            authError = "无法启动身份验证"
            busy = false
            return
        }
        activity.authenticateForApproval(
            title = "确认$verb",
            subtitle = approval.summary.take(60),
            onAllowed = ::proceed,
            onDenied = { message ->
                authError = message.toString()
                busy = false
            },
        )
    }

    // 审批卡 = app 核心工作流,容器抬一档从列表背景里浮出;强调由 filled 按钮承担
    Card(
        modifier,
        colors = CardDefaults.cardColors(containerColor = MaterialTheme.colorScheme.surfaceContainerHigh),
    ) {
        Column(Modifier.padding(CardInnerPadding), verticalArrangement = Arrangement.spacedBy(4.dp)) {
            Text(
                when (approval.kind) {
                    "plan" -> "计划确认"
                    "ask" -> "提问"
                    else -> "工具调用请求"
                },
                style = MaterialTheme.typography.titleSmall,
            )
            if (approval.detailsUnavailable) {
                Text("详情不可用", color = MaterialTheme.colorScheme.error)
            } else if (questions.isEmpty()) {
                Text(
                    approval.summary,
                    style = MaterialTheme.typography.bodyMedium,
                    maxLines = 6,
                    overflow = TextOverflow.Ellipsis,
                )
            } else {
                questions.forEach { question ->
                    Text(question.question, style = MaterialTheme.typography.bodyMedium)
                    question.options.forEach { option ->
                        FilterChip(
                            selected = selectedOptions[question.id] == option,
                            onClick = {
                                selectedOptions[question.id] = option
                                customAnswers.remove(question.id)
                            },
                            label = { Text(option) },
                            enabled = !busy,
                        )
                    }
                    if (question.allowCustom) {
                        OutlinedTextField(
                            value = customAnswers[question.id].orEmpty(),
                            onValueChange = { answer ->
                                customAnswers[question.id] = answer
                                selectedOptions.remove(question.id)
                            },
                            label = { Text(if (question.options.isEmpty()) "回答" else "自定义回答") },
                            modifier = Modifier.fillMaxWidth(),
                            enabled = !busy,
                        )
                    }
                }
            }
            authError?.let { Text(it, color = MaterialTheme.colorScheme.error) }
            Row(horizontalArrangement = Arrangement.spacedBy(BlockSpacing)) {
                when (approval.kind) {
                    "ask" -> {
                        if (questions.isNotEmpty() && !approval.detailsUnavailable) {
                            Button(
                                enabled = !busy && answers.all { it.answer.isNotBlank() },
                                onClick = { respondWithGate(false, answers) },
                                modifier = Modifier.weight(1f),
                            ) { Text("提交回答") }
                        }
                        OutlinedButton(
                            enabled = !busy,
                            onClick = { respondWithGate(false) },
                            modifier = Modifier.weight(1f),
                        ) { Text("关闭提问") }
                    }

                    else -> {
                        Button(
                            enabled = !busy && !approval.detailsUnavailable,
                            onClick = { respondWithGate(true) },
                            modifier = Modifier.weight(1f),
                        ) { Text("同意") }
                        OutlinedButton(
                            enabled = !busy,
                            onClick = { respondWithGate(false) },
                            modifier = Modifier.weight(1f),
                        ) { Text("拒绝") }
                    }
                }
            }
        }
    }
}

private fun resolveUriMetadata(context: Context, uri: Uri): Pair<String, String?> {
    val mime = runCatching { context.contentResolver.getType(uri) }.getOrNull()
    var name: String? = null
    runCatching {
        context.contentResolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)
            ?.use { cursor ->
                if (cursor.moveToFirst()) {
                    val idx = cursor.getColumnIndex(OpenableColumns.DISPLAY_NAME)
                    if (idx >= 0) name = cursor.getString(idx)
                }
            }
    }
    val displayName = name?.takeIf { it.isNotBlank() }
        ?: uri.lastPathSegment?.substringAfterLast('/')?.takeIf { it.isNotBlank() }
        ?: "attachment"
    return displayName to mime
}

private data class StagedAttachment(
    val uri: Uri,
    val displayName: String,
    val mimeType: String?,
)

@Composable
private fun DraftAttachmentStrip(
    attachments: List<StagedAttachment>,
    enabled: Boolean,
    onRemove: (StagedAttachment) -> Unit,
    modifier: Modifier = Modifier,
) {
    val context = LocalContext.current
    LazyRow(
        modifier = modifier.fillMaxWidth().padding(bottom = 4.dp),
        horizontalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        itemsIndexed(attachments, key = { _, item -> item.uri.toString() }) { index, item ->
            val isImage = item.mimeType?.startsWith("image/") == true ||
                item.displayName.substringAfterLast('.', "").lowercase() in
                setOf("jpg", "jpeg", "png", "webp", "gif", "heic", "heif")
            if (isImage) {
                val thumb by produceState<ImageBitmap?>(initialValue = null, item.uri) {
                    value = kotlinx.coroutines.withContext(kotlinx.coroutines.Dispatchers.IO) {
                        runCatching {
                            val src = ImageDecoder.createSource(context.contentResolver, item.uri)
                            ImageDecoder.decodeBitmap(src) { decoder, info, _ ->
                                val w = info.size.width.coerceAtLeast(1)
                                val h = info.size.height.coerceAtLeast(1)
                                val maxDim = maxOf(w, h)
                                if (maxDim > 180) {
                                    val scale = 180f / maxDim
                                    decoder.setTargetSize(
                                        (w * scale).toInt().coerceAtLeast(1),
                                        (h * scale).toInt().coerceAtLeast(1),
                                    )
                                }
                            }.asImageBitmap()
                        }.getOrNull()
                    }
                }
                Box(
                    Modifier
                        .size(64.dp)
                        .clip(MaterialTheme.shapes.medium)
                        .background(MaterialTheme.colorScheme.surfaceVariant),
                ) {
                    thumb?.let { bmp ->
                        Image(
                            bitmap = bmp,
                            contentDescription = item.displayName,
                            contentScale = ContentScale.Crop,
                            modifier = Modifier.fillMaxSize(),
                        )
                    } ?: Icon(
                        Icons.Outlined.Image,
                        contentDescription = null,
                        modifier = Modifier.align(Alignment.Center),
                        tint = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                    Surface(
                        shape = CircleShape,
                        color = MaterialTheme.colorScheme.primary,
                        modifier = Modifier.align(Alignment.TopStart).padding(3.dp),
                    ) {
                        Text(
                            "${index + 1}",
                            style = MaterialTheme.typography.labelSmall,
                            color = MaterialTheme.colorScheme.onPrimary,
                            modifier = Modifier.padding(horizontal = 5.dp, vertical = 1.dp),
                        )
                    }
                    Surface(
                        shape = CircleShape,
                        color = MaterialTheme.colorScheme.scrim.copy(alpha = 0.65f),
                        modifier = Modifier
                            .align(Alignment.TopEnd)
                            .padding(3.dp)
                            .size(20.dp)
                            .clickable(enabled = enabled) { onRemove(item) },
                    ) {
                        Icon(
                            Icons.Filled.Close,
                            contentDescription = "移除",
                            tint = androidx.compose.ui.graphics.Color.White,
                            modifier = Modifier.padding(3.dp),
                        )
                    }
                }
            } else {
                Surface(
                    shape = MaterialTheme.shapes.medium,
                    color = MaterialTheme.colorScheme.surfaceContainerHigh,
                    modifier = Modifier.height(64.dp),
                ) {
                    Row(
                        Modifier.padding(horizontal = 10.dp),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(6.dp),
                    ) {
                        Surface(
                            shape = CircleShape,
                            color = MaterialTheme.colorScheme.primary,
                        ) {
                            Text(
                                "${index + 1}",
                                style = MaterialTheme.typography.labelSmall,
                                color = MaterialTheme.colorScheme.onPrimary,
                                modifier = Modifier.padding(horizontal = 5.dp, vertical = 1.dp),
                            )
                        }
                        Text(
                            item.displayName,
                            style = MaterialTheme.typography.bodySmall,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                            modifier = Modifier.padding(end = 4.dp),
                        )
                        Icon(
                            Icons.Filled.Close,
                            contentDescription = "移除",
                            modifier = Modifier
                                .size(18.dp)
                                .clickable(enabled = enabled) { onRemove(item) },
                        )
                    }
                }
            }
        }
    }
}

