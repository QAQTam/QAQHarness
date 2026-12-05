package com.qaqh.harness.data.device

import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.hardware.camera2.CameraCharacteristics
import android.hardware.camera2.CameraManager
import android.net.Uri
import android.os.Build
import android.provider.AlarmClock
import android.provider.Settings

data class InstalledApp(
    val packageName: String,
    val label: String,
)

sealed interface ActionResult {
    data class Ok(val message: String) : ActionResult
    data class Error(val reason: String) : ActionResult
}

/**
 * Android 无 Root L1 原生动作执行器（零存储权限、零 Root）：
 * - 基于 <queries> + PackageManager 枚举桌面可启动应用，按中文名/常用别名/包名匹配拉起；
 * - 封装系统标准 Intent（拨号仅填号不自动呼出、设闹钟、地图导航、系统设置、系统分享）。
 * 后续后端接入 MobileActionBridge 时可直接复用作回调执行后端。
 */
object AndroidActionExecutor {

    /** 常见中文口语别名 -> 候选包名或关键词，方便长辈口语表达（如“微信/高德/医保”）。 */
    private val commonAliases: Map<String, List<String>> = mapOf(
        "微信" to listOf("com.tencent.mm", "wechat"),
        "wechat" to listOf("com.tencent.mm"),
        "支付宝" to listOf("com.eg.android.AlipayGphone", "alipay"),
        "高德" to listOf("com.autonavi.minimap", "高德地图"),
        "高德地图" to listOf("com.autonavi.minimap"),
        "百度地图" to listOf("com.baidu.BaiduMap"),
        "抖音" to listOf("com.ss.android.ugc.aweme"),
        "美团" to listOf("com.sankuai.meituan"),
        "淘宝" to listOf("com.taobao.taobao"),
        "京东" to listOf("com.jingdong.app.mall"),
        "拼多多" to listOf("com.xunmeng.pinduoduo"),
        "铁路12306" to listOf("com.MobileTicket", "12306"),
        "12306" to listOf("com.MobileTicket"),
        "国家医保" to listOf("cn.hsa.app", "医保"),
        "医保" to listOf("cn.hsa.app", "医保"),
        "滴滴" to listOf("com.sdu.didi.psnger"),
        "电话" to listOf("dialer", "phone", "contacts"),
        "相机" to listOf("camera"),
        "相册" to listOf("gallery", "photos", "album"),
    )

    fun listLaunchableApps(context: Context): List<InstalledApp> {
        val pm = context.packageManager
        val intent = Intent(Intent.ACTION_MAIN).addCategory(Intent.CATEGORY_LAUNCHER)
        val resolved = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            pm.queryIntentActivities(intent, PackageManager.ResolveInfoFlags.of(0L))
        } else {
            @Suppress("DEPRECATION")
            pm.queryIntentActivities(intent, 0)
        }
        return resolved
            .mapNotNull { info ->
                val pkg = info.activityInfo?.packageName ?: return@mapNotNull null
                val label = info.loadLabel(pm)?.toString()?.trim().orEmpty().ifEmpty { pkg }
                InstalledApp(packageName = pkg, label = label)
            }
            .distinctBy { it.packageName }
            .sortedBy { it.label.lowercase() }
    }

    /** 纯函数匹配器（便于 JVM 单测回归）：精确包名 > 精确应用名 > 常用别名 > 包含匹配。 */
    internal fun matchApp(apps: List<InstalledApp>, rawQuery: String): InstalledApp? {
        val q = rawQuery.trim()
        if (q.isEmpty()) return null
        val qLower = q.lowercase()

        apps.firstOrNull { it.packageName.equals(q, ignoreCase = true) }?.let { return it }
        apps.firstOrNull { it.label.equals(q, ignoreCase = true) }?.let { return it }

        val aliasTargets = commonAliases[q] ?: commonAliases[qLower]
        if (aliasTargets != null) {
            for (target in aliasTargets) {
                apps.firstOrNull {
                    it.packageName.equals(target, ignoreCase = true) ||
                        it.label.contains(target, ignoreCase = true) ||
                        it.packageName.contains(target, ignoreCase = true)
                }?.let { return it }
            }
        }

        return apps.firstOrNull {
            it.label.lowercase().contains(qLower) || it.packageName.lowercase().contains(qLower)
        }
    }

    fun openApp(context: Context, query: String): ActionResult {
        val trimmed = query.trim()
        if (trimmed.isEmpty()) return ActionResult.Error("应用名不能为空")
        if (trimmed in setOf("设置", "系统设置", "settings")) {
            return openSystemSettings(context, SettingsSection.MAIN)
        }
        val apps = listLaunchableApps(context)
        val matched = matchApp(apps, trimmed)
            ?: return ActionResult.Error("未在本机找到应用“$trimmed”")
        val launchIntent = context.packageManager.getLaunchIntentForPackage(matched.packageName)
            ?: return ActionResult.Error("应用“${matched.label}”无法直接启动")
        launchIntent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        return launchSafely(context, launchIntent, "已打开${matched.label}")
    }

    /** 仅打开拨号盘并填入号码，由用户亲自点拨打，避免误触呼出。 */
    fun openDialer(context: Context, phoneNumber: String): ActionResult {
        val cleaned = phoneNumber.trim()
        if (cleaned.isEmpty()) return ActionResult.Error("电话号码不能为空")
        val intent = Intent(Intent.ACTION_DIAL, Uri.parse("tel:${Uri.encode(cleaned)}"))
            .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        return launchSafely(context, intent, "已打开拨号盘：$cleaned")
    }

    fun setAlarm(context: Context, hour: Int, minute: Int, message: String = ""): ActionResult {
        if (hour !in 0..23 || minute !in 0..59) {
            return ActionResult.Error("无效闹钟时间：${hour}:${minute}")
        }
        val intent = Intent(AlarmClock.ACTION_SET_ALARM).apply {
            putExtra(AlarmClock.EXTRA_HOUR, hour)
            putExtra(AlarmClock.EXTRA_MINUTES, minute)
            if (message.isNotBlank()) putExtra(AlarmClock.EXTRA_MESSAGE, message.trim())
            addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        }
        val timeText = String.format("%02d:%02d", hour, minute)
        return launchSafely(context, intent, "已拉起闹钟设置：$timeText")
    }

    /** Google Clock / 原生时钟倒计时（无需 Root）。 */
    fun setTimer(context: Context, seconds: Int, message: String = ""): ActionResult {
        if (seconds <= 0) return ActionResult.Error("倒计时秒数必须大于 0")
        val intent = Intent(AlarmClock.ACTION_SET_TIMER).apply {
            putExtra(AlarmClock.EXTRA_LENGTH, seconds)
            if (message.isNotBlank()) putExtra(AlarmClock.EXTRA_MESSAGE, message.trim())
            putExtra(AlarmClock.EXTRA_SKIP_UI, false)
            addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        }
        return launchSafely(context, intent, "已拉起倒计时：${seconds} 秒")
    }

    /** 一键开关手电筒（公开 CameraManager API，不打开相机界面）。 */
    fun toggleFlashlight(context: Context, turnOn: Boolean): ActionResult {
        val cm = context.getSystemService(Context.CAMERA_SERVICE) as? CameraManager
            ?: return ActionResult.Error("当前设备不支持手电筒控制")
        return runCatching {
            val cameraId = cm.cameraIdList.firstOrNull { id ->
                cm.getCameraCharacteristics(id)
                    .get(CameraCharacteristics.FLASH_INFO_AVAILABLE) == true
            } ?: return ActionResult.Error("未检测到可用闪光灯")
            cm.setTorchMode(cameraId, turnOn)
            ActionResult.Ok(if (turnOn) "已打开手电筒" else "已关闭手电筒")
        }.getOrElse { e ->
            ActionResult.Error("手电筒切换失败：${e.message ?: e.javaClass.simpleName}")
        }
    }

    fun openMaps(context: Context, destination: String): ActionResult {
        val q = destination.trim()
        if (q.isEmpty()) return ActionResult.Error("目的地不能为空")
        val uri = Uri.parse("geo:0,0?q=${Uri.encode(q)}")
        val intent = Intent(Intent.ACTION_VIEW, uri).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        return launchSafely(context, intent, "已打开地图搜索：$q")
    }

    enum class SettingsSection(val action: String, val label: String) {
        MAIN(Settings.ACTION_SETTINGS, "系统设置"),
        WIFI(Settings.ACTION_WIFI_SETTINGS, "Wi-Fi 设置"),
        BLUETOOTH(Settings.ACTION_BLUETOOTH_SETTINGS, "蓝牙设置"),
        DISPLAY(Settings.ACTION_DISPLAY_SETTINGS, "显示与字体大小"),
        SOUND(Settings.ACTION_SOUND_SETTINGS, "声音与振动"),
        ACCESSIBILITY(Settings.ACTION_ACCESSIBILITY_SETTINGS, "无障碍设置"),
    }

    fun openSystemSettings(context: Context, section: SettingsSection): ActionResult {
        val intent = Intent(section.action).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        return launchSafely(context, intent, "已打开${section.label}")
    }

    fun shareText(context: Context, text: String, title: String = "分享内容"): ActionResult {
        val body = text.trim()
        if (body.isEmpty()) return ActionResult.Error("分享内容不能为空")
        val send = Intent(Intent.ACTION_SEND).apply {
            type = "text/plain"
            putExtra(Intent.EXTRA_TEXT, body)
        }
        val chooser = Intent.createChooser(send, title).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        return launchSafely(context, chooser, "已打开系统分享")
    }

    private fun launchSafely(context: Context, intent: Intent, okMessage: String): ActionResult =
        runCatching {
            context.startActivity(intent)
            ActionResult.Ok(okMessage)
        }.getOrElse { e ->
            ActionResult.Error("启动失败：${e.message ?: e.javaClass.simpleName}")
        }
}
