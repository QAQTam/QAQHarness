@file:OptIn(androidx.compose.material3.ExperimentalMaterial3ExpressiveApi::class)

package com.qaqh.harness.ui.theme

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.outlined.FactCheck
import androidx.compose.material.icons.automirrored.outlined.HelpOutline
import androidx.compose.material.icons.outlined.Block
import androidx.compose.material.icons.outlined.EditNote
import androidx.compose.material.icons.outlined.ErrorOutline
import androidx.compose.material.icons.outlined.HourglassTop
import androidx.compose.material.icons.outlined.PauseCircleOutline
import androidx.compose.material.icons.outlined.VerifiedUser
import androidx.compose.material3.Icon
import androidx.compose.material3.LoadingIndicator
import androidx.compose.material3.MaterialShapes
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.toShape
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.unit.dp
import com.qaqh.harness.ui.home.ActivityView

/**
 * 统一会话活动状态 Token（MD3 Expressive 形状 + Icon Token + 变形加载器）：
 * - WORKING：MD3E 多边形流变 LoadingIndicator
 * - WAITING_*：Cookie9Sided 形变徽标 + 对应交互图标（授权/问答/计划/输入）
 * - ERROR / INTERRUPTED / CANCELED / CANCELLING：语义图标 Token
 * - IDLE / NOT_RUNNING：实心静点 vs 空心轮廓环（省去“空闲/未加载”文字占位）
 */
@Composable
fun ActivityStatusToken(view: ActivityView, modifier: Modifier = Modifier) {
    val colors = QaqhTheme.colors
    when (view) {
        ActivityView.WORKING -> Box(modifier.size(16.dp), contentAlignment = Alignment.Center) {
            LoadingIndicator(
                color = colors.working,
                modifier = Modifier.size(16.dp),
            )
        }

        ActivityView.WAITING_PERMISSION,
        ActivityView.WAITING_ASK,
        ActivityView.WAITING_PLAN,
        ActivityView.WAITING_USER,
        -> {
            val icon = when (view) {
                ActivityView.WAITING_PERMISSION -> Icons.Outlined.VerifiedUser
                ActivityView.WAITING_ASK -> Icons.AutoMirrored.Outlined.HelpOutline
                ActivityView.WAITING_PLAN -> Icons.AutoMirrored.Outlined.FactCheck
                else -> Icons.Outlined.EditNote
            }
            Box(
                modifier
                    .size(18.dp)
                    .clip(MaterialShapes.Cookie9Sided.toShape())
                    .background(MaterialTheme.colorScheme.tertiaryContainer),
                contentAlignment = Alignment.Center,
            ) {
                Icon(
                    icon,
                    contentDescription = view.label,
                    tint = MaterialTheme.colorScheme.onTertiaryContainer,
                    modifier = Modifier.size(11.dp),
                )
            }
        }

        ActivityView.CANCELLING -> Icon(
            Icons.Outlined.HourglassTop,
            contentDescription = view.label,
            tint = colors.waiting,
            modifier = modifier.size(15.dp),
        )

        ActivityView.ERROR -> Icon(
            Icons.Outlined.ErrorOutline,
            contentDescription = view.label,
            tint = colors.error,
            modifier = modifier.size(15.dp),
        )

        ActivityView.INTERRUPTED -> Icon(
            Icons.Outlined.PauseCircleOutline,
            contentDescription = view.label,
            tint = colors.error,
            modifier = modifier.size(15.dp),
        )

        ActivityView.CANCELED -> Icon(
            Icons.Outlined.Block,
            contentDescription = view.label,
            tint = MaterialTheme.colorScheme.outlineVariant,
            modifier = modifier.size(14.dp),
        )

        ActivityView.IDLE -> Box(
            modifier.size(16.dp),
            contentAlignment = Alignment.Center,
        ) {
            Box(
                Modifier
                    .size(8.dp)
                    .clip(CircleShape)
                    .background(MaterialTheme.colorScheme.outline),
            )
        }

        ActivityView.NOT_RUNNING -> Box(
            modifier.size(16.dp),
            contentAlignment = Alignment.Center,
        ) {
            Box(
                Modifier
                    .size(8.dp)
                    .clip(CircleShape)
                    .border(1.5.dp, MaterialTheme.colorScheme.outlineVariant, CircleShape),
            )
        }
    }
}

@Composable
fun activityTokenColor(view: ActivityView): Color {
    val colors = QaqhTheme.colors
    return when (view) {
        ActivityView.WORKING -> colors.working
        ActivityView.WAITING_USER,
        ActivityView.WAITING_PERMISSION,
        ActivityView.WAITING_ASK,
        ActivityView.WAITING_PLAN,
        ActivityView.CANCELLING,
        -> colors.waiting
        ActivityView.INTERRUPTED,
        ActivityView.ERROR,
        -> colors.error
        ActivityView.IDLE -> MaterialTheme.colorScheme.onSurfaceVariant
        ActivityView.CANCELED,
        ActivityView.NOT_RUNNING,
        -> MaterialTheme.colorScheme.outlineVariant
    }
}
