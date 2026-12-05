package com.qaqh.harness.data.device

import android.content.Context
import android.content.res.Configuration
import android.os.Build
import android.provider.Settings

/**
 * Android 侧设备形态分级（与后端规划的 desktop/terminal/tablet/mobile 对齐；
 * 本仓库仅承载移动端形态，后续后端开放 DeviceProfile 参数后直接透传）。
 */
enum class DeviceClass(val wireName: String, val displayLabel: String) {
    MOBILE("mobile", "手机"),
    TABLET("tablet", "平板"),
}

/**
 * 正交设备能力位：区分编译期/系统原生能力与运行期动态能力。
 */
data class DeviceCapabilities(
    val safZeroCopyAttachments: Boolean = true,
    val appIntents: Boolean = true,
    val uiAutomationEnabled: Boolean = false,
    val richWidgets: Boolean = false,
    val remoteDesktopDelegation: Boolean = false,
)

data class DeviceProfile(
    val deviceClass: DeviceClass,
    val modelName: String,
    val sdkInt: Int,
    val smallestWidthDp: Int,
    val capabilities: DeviceCapabilities,
) {
    companion object {
        const val TABLET_MIN_SW_DP = 600

        fun detect(
            context: Context,
            remoteDesktopConnected: Boolean = false,
        ): DeviceProfile {
            val swDp = context.resources.configuration.smallestScreenWidthDp
                .takeIf { it != Configuration.SMALLEST_SCREEN_WIDTH_DP_UNDEFINED } ?: 0
            val deviceClass = classifySmallestWidthDp(swDp)
            val a11yEnabled = isAccessibilityEnabled(context)
            return DeviceProfile(
                deviceClass = deviceClass,
                modelName = Build.MODEL ?: "Android",
                sdkInt = Build.VERSION.SDK_INT,
                smallestWidthDp = swDp,
                capabilities = DeviceCapabilities(
                    safZeroCopyAttachments = true,
                    appIntents = true,
                    uiAutomationEnabled = a11yEnabled,
                    richWidgets = deviceClass == DeviceClass.TABLET,
                    remoteDesktopDelegation = remoteDesktopConnected,
                ),
            )
        }

        internal fun classifySmallestWidthDp(smallestWidthDp: Int): DeviceClass =
            if (smallestWidthDp >= TABLET_MIN_SW_DP) DeviceClass.TABLET else DeviceClass.MOBILE

        private fun isAccessibilityEnabled(context: Context): Boolean = runCatching {
            val enabled = Settings.Secure.getInt(
                context.contentResolver,
                Settings.Secure.ACCESSIBILITY_ENABLED,
                0,
            ) == 1
            if (!enabled) return false
            val services = Settings.Secure.getString(
                context.contentResolver,
                Settings.Secure.ENABLED_ACCESSIBILITY_SERVICES,
            ).orEmpty()
            services.contains(context.packageName, ignoreCase = true)
        }.getOrDefault(false)
    }
}
