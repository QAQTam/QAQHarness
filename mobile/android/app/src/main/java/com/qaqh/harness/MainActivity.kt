package com.qaqh.harness

import android.Manifest
import android.content.pm.PackageManager
import android.os.Build
import android.os.Bundle
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.activity.result.contract.ActivityResultContracts
import androidx.activity.compose.PredictiveBackHandler
import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.FastOutSlowInEasing
import androidx.compose.animation.core.Spring
import androidx.compose.animation.core.spring
import androidx.compose.animation.core.tween
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.scaleIn
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.statusBars
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.background
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Build
import androidx.compose.material.icons.filled.ChatBubble
import androidx.compose.material.icons.filled.Settings
import androidx.compose.material.icons.filled.VerifiedUser
import androidx.compose.material.icons.outlined.Build
import androidx.compose.material.icons.outlined.ChatBubble
import androidx.compose.material.icons.outlined.Settings
import androidx.compose.material.icons.outlined.VerifiedUser
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.unit.dp
import androidx.core.content.ContextCompat
import androidx.fragment.app.FragmentActivity
import com.qaqh.harness.connection.ConnectionService
import com.qaqh.harness.data.pairing.CredentialStore
import com.qaqh.harness.data.pairing.PairingClient
import com.qaqh.harness.data.pairing.PairingPayload
import com.qaqh.harness.data.pairing.PairingPayloadException
import com.qaqh.harness.data.pairing.StoredCredentials
import com.qaqh.harness.ui.home.HomeScreen
import com.qaqh.harness.ui.nav.GlassNavItem
import com.qaqh.harness.ui.nav.GlassNavBar
import com.qaqh.harness.ui.pairing.PairingScreen
import com.qaqh.harness.ui.session.SessionScreen
import dev.chrisbanes.haze.hazeSource
import kotlinx.coroutines.launch

class MainActivity : FragmentActivity() {
    companion object {
        /** 调试配对通道的 intent extra 名(仅 DEBUG 生效,见 AppRoot)。 */
        const val EXTRA_PAIR_PAYLOAD = "qaqh_pair_payload"
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge()
        if (com.qaqh.harness.BuildConfig.DEBUG) {
            // JankStats：流式渲染逐帧耗时采集；>32ms 的帧打日志（logcat 过滤 JankStats）
            androidx.metrics.performance.JankStats.createAndTrack(window) { frameData ->
                val ms = frameData.frameDurationUiNanos / 1_000_000.0
                if (ms >= 32) {
                    android.util.Log.w("JankStats", "jank frame %.1fms states=${frameData.states}".format(ms))
                }
            }
        }
        setContent {
            com.qaqh.harness.ui.theme.AppTheme {
                // 根 Surface 必须保留：铺 colorScheme.background（否则 Light 窗口底漏出），
                // 并提供 LocalContentColor=onSurface（缺失时 Text 回落纯黑，暗色下不可读）
                androidx.compose.material3.Surface(Modifier.fillMaxSize()) {
                    AppRoot(Modifier)
                }
            }
        }
    }
}

@Composable
fun AppRoot(modifier: Modifier = Modifier) {
    val context = LocalContext.current
    val store = remember { CredentialStore(context) }
    val localFallbackCreds = remember(context) {
        StoredCredentials(
            baseUrl = context.applicationContext.filesDir.resolve("qaqh").absolutePath,
            token = "android-local",
            deviceId = "android-local",
            deviceName = "${Build.MODEL}（本地内核）",
            pairedAtMs = System.currentTimeMillis(),
            scope = null,
            tlsFingerprint = null,
        )
    }
    var credentials by remember { mutableStateOf<StoredCredentials?>(store.load() ?: localFallbackCreds) }
    var pairing by remember { mutableStateOf(false) }
    var error by remember { mutableStateOf<String?>(null) }
    val scope = rememberCoroutineScope()
    val deviceName = remember { "${Build.MODEL}（Android）" }
    val client = remember(deviceName) { PairingClient(deviceName) }

    // 调试通道:adb `am start --es qaqh_pair_payload '<json|qaqh://pair?...>'` 直通配对
    // 流程(与扫码/手输同一条路,免真人扫码);仅 DEBUG 构建启用。
    val debugPayload = if (com.qaqh.harness.BuildConfig.DEBUG) {
        (context as? android.app.Activity)?.intent?.getStringExtra(MainActivity.EXTRA_PAIR_PAYLOAD)
    } else {
        null
    }

    fun runPair(raw: String) {
        if (pairing) return
        pairing = true
        error = null
        scope.launch {
            try {
                val payload = PairingPayload.parse(raw)
                val creds = client.pair(payload)
                store.save(creds)
                credentials = creds
            } catch (e: PairingPayloadException) {
                error = e.message
            } catch (e: Exception) {
                error = "配对失败：${e.message}"
            } finally {
                pairing = false
            }
        }
    }

    // 审批通知需要运行时通知权限（API 33+）
    val notifPermission = rememberLauncherForActivityResult(ActivityResultContracts.RequestPermission()) {}
    LaunchedEffect(Unit) {
        if (Build.VERSION.SDK_INT >= 33 &&
            ContextCompat.checkSelfPermission(context, Manifest.permission.POST_NOTIFICATIONS) !=
            PackageManager.PERMISSION_GRANTED
        ) {
            notifPermission.launch(Manifest.permission.POST_NOTIFICATIONS)
        }
    }

    // 已配对则拉起前台连接服务
    LaunchedEffect(credentials) {
        if (credentials != null) ConnectionService.start(context)
    }

    // 调试配对通道:消费一次 intent extra(与扫码同一条解析/执行路径)
    LaunchedEffect(debugPayload) {
        val raw = debugPayload ?: return@LaunchedEffect
        (context as? android.app.Activity)?.intent?.removeExtra(MainActivity.EXTRA_PAIR_PAYLOAD)
        runPair(raw)
    }

    // 两级导航：tab 壳 ↔ 聊天屏（聊天全屏覆盖 tab，自带返回）
    var openSessionId by remember { mutableStateOf<String?>(null) }

    // 设备被吊销（服务端全 401）：自动掉回配对屏
    LaunchedEffect(Unit) {
        ConnectionService.authRevoked.collect { revoked ->
            if (revoked) {
                credentials = null
                openSessionId = null
                ConnectionService.consumeAuthRevoked()
            }
        }
    }

    if (credentials == null) {
        PairingScreen(
            pairing = pairing,
            error = error,
            onPayload = ::runPair,
            onManual = { endpoint, token, tlsFp ->
                if (!pairing) {
                    pairing = true
                    error = null
                    scope.launch {
                        try {
                            val creds = client.pair(PairingPayload.Direct(endpoint, token, tlsFp))
                            store.save(creds)
                            credentials = creds
                        } catch (e: Exception) {
                            error = "配对失败：${e.message}"
                        } finally {
                            pairing = false
                        }
                    }
                }
            },
        )
    } else {
        val creds = credentials!!
        // 两级导航：主页常驻组合，聊天屏作覆盖层——预测返回手势期间主页按进度放大"露出"。
        val chatProgress = remember { Animatable(0f) } // 0=全开, 1=完全滑出

        Box(
            Modifier
                .graphicsLayer {
                    if (openSessionId != null) {
                        val reveal = chatProgress.value
                        val s = 1f - 0.06f * (1f - reveal)
                        scaleX = s
                        scaleY = s
                    }
                }
                .then(
                    if (openSessionId != null) Modifier.clearAndSetSemantics {} else Modifier,
                ),
        ) {
        fun openChat(id: String) {
            // 进场：先置进度再上屏（防首帧闪全开），滑入 = 预测返回滑出的逆过程
            scope.launch {
                chatProgress.snapTo(1f)
                openSessionId = id
                chatProgress.animateTo(0f, tween(280, easing = FastOutSlowInEasing))
            }
        }

        TabShell(creds, onUnpair = {
            ConnectionService.stop(context)
            store.clear()
            credentials = null
        }, onOpenSession = ::openChat)
        }

        openSessionId?.let { id ->
            Box(
                Modifier
                    .fillMaxSize()
                    .graphicsLayer {
                        val p = chatProgress.value
                        translationX = p * 0.35f * size.width
                        val s = 1f - 0.08f * p
                        scaleX = s
                        scaleY = s
                        shadowElevation = 32f * p
                        shape = RoundedCornerShape(28.dp * p)
                        clip = p > 0f
                    }
                    // SessionScreen 不自铺背景（靠根 Surface），覆盖层必须不透明且拦截透传点击
                    .background(androidx.compose.material3.MaterialTheme.colorScheme.background)
                    .clickable(
                        interactionSource = remember { MutableInteractionSource() },
                        indication = null,
                        onClick = {},
                    ),
            ) {
                SessionScreen(
                    sessionId = id,
                    onBack = {
                        scope.launch {
                            chatProgress.animateTo(1f, tween(220, easing = FastOutSlowInEasing))
                            openSessionId = null
                            chatProgress.snapTo(0f)
                        }
                    },
                )
            }
            PredictiveBackHandler(enabled = true) { flow ->
                try {
                    flow.collect { chatProgress.snapTo(it.progress) }
                    // 手势提交：收尾滑出后真正关屏
                    chatProgress.animateTo(1f, tween(150))
                    openSessionId = null
                    chatProgress.snapTo(0f)
                } catch (e: kotlin.coroutines.cancellation.CancellationException) {
                    // 手势取消：协程已被取消，回弹动画挂到外层 scope
                    scope.launch { chatProgress.animateTo(0f, spring(dampingRatio = Spring.DampingRatioNoBouncy)) }
                    throw e
                }
            }
        }
    }
}

/** 底部 tab 壳：内容 + 悬浮玻璃导航条（内容从条下滚过，经 hazeSource 供模糊采样）。 */
@Composable
private fun TabShell(
    credentials: StoredCredentials,
    onUnpair: () -> Unit,
    onOpenSession: (String) -> Unit,
) {
    var tab by remember { androidx.compose.runtime.mutableIntStateOf(0) }
    val hazeState = dev.chrisbanes.haze.rememberHazeState()
    val approvals by ConnectionService.pendingApprovals.collectAsState()
    val items = remember(approvals.size) {
        listOf(
            com.qaqh.harness.ui.nav.GlassNavItem(
                icon = androidx.compose.material.icons.Icons.Outlined.ChatBubble,
                selectedIcon = androidx.compose.material.icons.Icons.Filled.ChatBubble,
                label = "会话",
            ),
            com.qaqh.harness.ui.nav.GlassNavItem(
                icon = androidx.compose.material.icons.Icons.Outlined.VerifiedUser,
                selectedIcon = androidx.compose.material.icons.Icons.Filled.VerifiedUser,
                label = "审批",
                badge = approvals.size,
            ),
            com.qaqh.harness.ui.nav.GlassNavItem(
                icon = androidx.compose.material.icons.Icons.Outlined.Build,
                selectedIcon = androidx.compose.material.icons.Icons.Filled.Build,
                label = "工具",
            ),
            com.qaqh.harness.ui.nav.GlassNavItem(
                icon = androidx.compose.material.icons.Icons.Outlined.Settings,
                selectedIcon = androidx.compose.material.icons.Icons.Filled.Settings,
                label = "设置",
            ),
        )
    }
    Box(Modifier.fillMaxSize()) {
        Box(
            Modifier
                .fillMaxSize()
                .windowInsetsPadding(WindowInsets.statusBars)
                .hazeSource(hazeState),
        ) {
            // tab 切换：轻量淡入 + 微缩放（不滑动，避免与透镜动画抢戏）
            AnimatedContent(
                targetState = tab,
                transitionSpec = {
                    (fadeIn(tween(180, easing = FastOutSlowInEasing)) +
                        scaleIn(initialScale = 0.985f, animationSpec = tween(180, easing = FastOutSlowInEasing)))
                        .togetherWith(fadeOut(tween(110)))
                },
                label = "tab-content",
            ) { t ->
                when (t) {
                    0 -> HomeScreen(
                        credentials = credentials,
                        onOpenSession = onOpenSession,
                        modifier = Modifier.fillMaxSize(),
                    )
                    1 -> com.qaqh.harness.ui.approvals.ApprovalsScreen(Modifier.fillMaxSize())
                    2 -> com.qaqh.harness.ui.tools.ToolsScreen(Modifier.fillMaxSize())
                    else -> com.qaqh.harness.ui.settings.SettingsScreen(
                        credentials = credentials,
                        onUnpair = onUnpair,
                        modifier = Modifier.fillMaxSize(),
                    )
                }
            }
        }
        com.qaqh.harness.ui.nav.GlassNavBar(
            items = items,
            selected = tab,
            onSelect = { tab = it },
            hazeState = hazeState,
            modifier = Modifier.align(Alignment.BottomCenter),
        )
    }
}
