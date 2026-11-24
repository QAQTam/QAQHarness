@file:OptIn(androidx.compose.material3.ExperimentalMaterial3ExpressiveApi::class)

package com.qaqh.harness.ui.theme

import android.content.Context
import android.os.Build
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.ColorScheme
import androidx.compose.material3.MaterialExpressiveTheme
import androidx.compose.material3.MotionScheme
import androidx.compose.material3.Shapes
import androidx.compose.material3.Typography
import androidx.compose.material3.darkColorScheme
import androidx.compose.material3.dynamicDarkColorScheme
import androidx.compose.material3.dynamicLightColorScheme
import androidx.compose.material3.lightColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp

/**
 * M3 形状 scale(5 档语义圆角,全 app 唯一圆角出处;显式 RoundedCornerShape 只允许
 * 玻璃结构/状态点等非语义场景)。各档消费方:M3 组件默认值 + 各屏 MaterialTheme.shapes 引用。
 */
private fun appShapes(): Shapes = Shapes(
    extraSmall = RoundedCornerShape(8.dp),   // 代码块、Snackbar(原 baseline 4)
    small = RoundedCornerShape(12.dp),       // 按钮/chip/消息气泡(原 8)
    medium = RoundedCornerShape(16.dp),      // TextField/默认 Card(原 12)
    large = RoundedCornerShape(20.dp),       // FAB(原 16)
    extraLarge = RoundedCornerShape(28.dp),  // 大卡/Sheet/对话框(baseline 同值)
)

/** 语义状态色 + 液态玻璃深浅色校准令牌（与动态壁纸色协同，不再全屏硬编码黑/白 alpha）。 */
@Immutable
data class QaqhSemanticColors(
    val working: Color,
    val waiting: Color,
    val success: Color,
    val error: Color,
    val glassContainer: Color,
    val glassLens: Color,
    val glassTint: Color,
    val glassLensTint: Color,
    val glassBorderTop: Color,
    val glassBorderBottom: Color,
    val glassShadow: Color,
)

private val LocalQaqhColors = staticCompositionLocalOf {
    QaqhSemanticColors(
        working = Color(0xFF3454D1),
        waiting = Color(0xFFB76E00),
        success = Color(0xFF1A7F5A),
        error = Color(0xFFBA1A1A),
        glassContainer = Color(0xFFF6F7FB).copy(alpha = 0.28f),
        glassLens = Color(0xFFF6F7FB).copy(alpha = 0.45f),
        glassTint = Color.White.copy(alpha = 0.08f),
        glassLensTint = Color.White.copy(alpha = 0.20f),
        glassBorderTop = Color.White.copy(alpha = 0.60f),
        glassBorderBottom = Color.White.copy(alpha = 0.14f),
        glassShadow = Color.Black.copy(alpha = 0.22f),
    )
}

object QaqhTheme {
    val colors: QaqhSemanticColors
        @Composable get() = LocalQaqhColors.current
}

/** 主题偏好（跟随系统动态取色开关，支持实时热切换与本地持久化）。 */
object ThemePreferences {
    private const val PREF_NAME = "qaqh_ui_prefs"
    private const val KEY_DYNAMIC = "use_dynamic_color"

    var useDynamicColor by mutableStateOf(true)
        private set

    private var loaded = false

    fun ensureLoaded(context: Context) {
        if (loaded) return
        loaded = true
        val prefs = context.applicationContext.getSharedPreferences(PREF_NAME, Context.MODE_PRIVATE)
        useDynamicColor = prefs.getBoolean(KEY_DYNAMIC, true)
    }

    fun setDynamicColor(context: Context, enabled: Boolean) {
        useDynamicColor = enabled
        loaded = true
        context.applicationContext
            .getSharedPreferences(PREF_NAME, Context.MODE_PRIVATE)
            .edit()
            .putBoolean(KEY_DYNAMIC, enabled)
            .apply()
    }
}

// QAQ Slate-Indigo 品牌兜底色板（关闭动态取色或低于 Android 12 时使用，具备完整 5 档 surfaceContainer 层级）
private val BrandLightScheme = lightColorScheme(
    primary = Color(0xFF3355CC),
    onPrimary = Color.White,
    primaryContainer = Color(0xFFDBE2FF),
    onPrimaryContainer = Color(0xFF00164F),
    secondary = Color(0xFF535E78),
    onSecondary = Color.White,
    secondaryContainer = Color(0xFFDCE2F9),
    onSecondaryContainer = Color(0xFF101B32),
    tertiary = Color(0xFF9E5A00),
    onTertiary = Color.White,
    tertiaryContainer = Color(0xFFFFDDB8),
    onTertiaryContainer = Color(0xFF331B00),
    background = Color(0xFFF9F9FD),
    onBackground = Color(0xFF191B22),
    surface = Color(0xFFF9F9FD),
    onSurface = Color(0xFF191B22),
    surfaceVariant = Color(0xFFE1E2EC),
    onSurfaceVariant = Color(0xFF444753),
    surfaceContainerLowest = Color.White,
    surfaceContainerLow = Color(0xFFF3F4FA),
    surfaceContainer = Color(0xFFEDEFF7),
    surfaceContainerHigh = Color(0xFFE6E9F2),
    surfaceContainerHighest = Color(0xFFDFE2EC),
    outline = Color(0xFF757784),
    outlineVariant = Color(0xFFC4C6D2),
    error = Color(0xFFBA1A1A),
    onError = Color.White,
)

private val BrandDarkScheme = darkColorScheme(
    primary = Color(0xFFB4C5FF),
    onPrimary = Color(0xFF002780),
    primaryContainer = Color(0xFF1A3DA8),
    onPrimaryContainer = Color(0xFFDBE2FF),
    secondary = Color(0xFFBEC6DE),
    onSecondary = Color(0xFF283047),
    secondaryContainer = Color(0xFF3E475E),
    onSecondaryContainer = Color(0xFFDCE2F9),
    tertiary = Color(0xFFFFB963),
    onTertiary = Color(0xFF522D00),
    tertiaryContainer = Color(0xFF744200),
    onTertiaryContainer = Color(0xFFFFDDB8),
    background = Color(0xFF111319),
    onBackground = Color(0xFFE3E4EC),
    surface = Color(0xFF111319),
    onSurface = Color(0xFFE3E4EC),
    surfaceVariant = Color(0xFF444753),
    onSurfaceVariant = Color(0xFFC4C6D2),
    surfaceContainerLowest = Color(0xFF0C0E13),
    surfaceContainerLow = Color(0xFF181B22),
    surfaceContainer = Color(0xFF1E212A),
    surfaceContainerHigh = Color(0xFF282C37),
    surfaceContainerHighest = Color(0xFF323744),
    outline = Color(0xFF8E909D),
    outlineVariant = Color(0xFF444753),
    error = Color(0xFFFFB4AB),
    onError = Color(0xFF690005),
)

private fun semanticColorsFor(dark: Boolean, scheme: ColorScheme): QaqhSemanticColors =
    if (dark) {
        QaqhSemanticColors(
            working = scheme.primary,
            waiting = scheme.tertiary,
            success = Color(0xFF6DD5A5),
            error = scheme.error,
            glassContainer = scheme.surfaceContainerHigh.copy(alpha = 0.42f),
            glassLens = scheme.surfaceContainerHighest.copy(alpha = 0.64f),
            glassTint = Color.White.copy(alpha = 0.05f),
            glassLensTint = Color.White.copy(alpha = 0.11f),
            glassBorderTop = Color.White.copy(alpha = 0.26f),
            glassBorderBottom = Color.White.copy(alpha = 0.07f),
            glassShadow = Color.Black.copy(alpha = 0.50f),
        )
    } else {
        QaqhSemanticColors(
            working = scheme.primary,
            waiting = scheme.tertiary,
            success = Color(0xFF1B7F5A),
            error = scheme.error,
            glassContainer = scheme.surface.copy(alpha = 0.30f),
            glassLens = scheme.surface.copy(alpha = 0.52f),
            glassTint = Color.White.copy(alpha = 0.10f),
            glassLensTint = Color.White.copy(alpha = 0.24f),
            glassBorderTop = Color.White.copy(alpha = 0.65f),
            glassBorderBottom = Color.White.copy(alpha = 0.16f),
            glassShadow = Color.Black.copy(alpha = 0.22f),
        )
    }

/** 统一排版层级：大标题加强权重，计数/时间戳/微标启用 `tnum` 等宽数字防抖动。 */
private fun appTypography(): Typography {
    val base = Typography()
    return base.copy(
        headlineLarge = base.headlineLarge.copy(fontWeight = FontWeight.SemiBold),
        headlineMedium = base.headlineMedium.copy(fontWeight = FontWeight.SemiBold),
        titleMedium = base.titleMedium.copy(fontWeight = FontWeight.SemiBold),
        titleSmall = base.titleSmall.copy(fontWeight = FontWeight.Medium),
        bodySmall = base.bodySmall.copy(fontFeatureSettings = "tnum"),
        labelLarge = base.labelLarge.copy(fontFeatureSettings = "tnum"),
        labelMedium = base.labelMedium.copy(fontFeatureSettings = "tnum"),
        labelSmall = base.labelSmall.copy(fontFeatureSettings = "tnum"),
    )
}

/**
 * 应用主题:Material You 动态取色(API 31+,支持与 QAQ 品牌 Slate-Indigo 色板实时切换)
 * + M3 Expressive 动效(MotionScheme.expressive) + 5 档圆角 scale + tnum 排版。
 */
@Composable
fun AppTheme(content: @Composable () -> Unit) {
    val dark = isSystemInDarkTheme()
    val context = LocalContext.current
    LaunchedEffect(context) { ThemePreferences.ensureLoaded(context) }

    val scheme = when {
        ThemePreferences.useDynamicColor && Build.VERSION.SDK_INT >= Build.VERSION_CODES.S ->
            if (dark) dynamicDarkColorScheme(context) else dynamicLightColorScheme(context)
        dark -> BrandDarkScheme
        else -> BrandLightScheme
    }
    val semantics = semanticColorsFor(dark, scheme)
    CompositionLocalProvider(LocalQaqhColors provides semantics) {
        MaterialExpressiveTheme(
            colorScheme = scheme,
            shapes = appShapes(),
            typography = appTypography(),
            motionScheme = MotionScheme.expressive(),
            content = content,
        )
    }
}
