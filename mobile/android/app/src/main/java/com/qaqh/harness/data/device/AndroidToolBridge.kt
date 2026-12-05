package com.qaqh.harness.data.device

import android.content.Context
import android.os.Handler
import android.os.Looper
import com.qaqh.harness.core.ffi.MobileToolBridge
import com.qaqh.harness.data.core.CoreJson
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.booleanOrNull
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.contentOrNull
import kotlinx.serialization.json.intOrNull
import kotlinx.serialization.json.put
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit

/**
 * MCP 风格 Android 原生工具执行桥（实现 UniFFI [MobileToolBridge]）：
 * 由 Rust 内核在模型主动发起 android_* 工具调用时回调，路由至本机原生能力执行。
 */
class AndroidToolBridge(private val appContext: Context) : MobileToolBridge {

    private val mainHandler = Handler(Looper.getMainLooper())

    override fun invokeTool(toolName: String, argsJson: String): String {
        val args = runCatching {
            CoreJson.parseToJsonElement(argsJson) as? JsonObject
        }.getOrNull() ?: JsonObject(emptyMap())

        return when (toolName) {
            "android_list_apps" -> {
                val apps = AndroidActionExecutor.listLaunchableApps(appContext).take(120)
                buildJsonObject {
                    put("ok", true)
                    put("count", apps.size)
                    put(
                        "apps",
                        JsonArray(
                            apps.map { app ->
                                buildJsonObject {
                                    put("name", app.label)
                                    put("package", app.packageName)
                                }
                            },
                        ),
                    )
                }.toString()
            }

            "android_open_app" -> {
                val name = args.str("name")
                runOnMainSync { AndroidActionExecutor.openApp(appContext, name) }.toJson()
            }

            "android_find_contact" -> {
                if (!AndroidContactsHelper.hasReadPermission(appContext)) {
                    errorJson("尚未授予通讯录读取权限，请先在工具页开启“通讯录读取权限”后再试。")
                } else {
                    val query = args.str("query")
                    val all = AndroidContactsHelper.loadContacts(appContext)
                    val matched = AndroidContactsHelper.searchContacts(all, query, maxResults = 8)
                    buildJsonObject {
                        put("ok", true)
                        put("count", matched.size)
                        put(
                            "contacts",
                            JsonArray(
                                matched.map { c ->
                                    buildJsonObject {
                                        put("name", c.displayName)
                                        put("phone", c.phoneNumber)
                                        put("starred", c.starred)
                                    }
                                },
                            ),
                        )
                    }.toString()
                }
            }

            "android_dial" -> {
                val phone = args.str("phone_number")
                runOnMainSync { AndroidActionExecutor.openDialer(appContext, phone) }.toJson()
            }

            "android_set_alarm" -> {
                val hour = args.int("hour") ?: -1
                val minute = args.int("minute") ?: -1
                val label = args.str("label")
                runOnMainSync { AndroidActionExecutor.setAlarm(appContext, hour, minute, label) }.toJson()
            }

            "android_set_timer" -> {
                val seconds = args.int("seconds") ?: 0
                val label = args.str("label")
                runOnMainSync { AndroidActionExecutor.setTimer(appContext, seconds, label) }.toJson()
            }

            "android_open_maps" -> {
                val dest = args.str("destination")
                runOnMainSync { AndroidActionExecutor.openMaps(appContext, dest) }.toJson()
            }

            "android_toggle_flashlight" -> {
                val on = args.bool("on") ?: true
                AndroidActionExecutor.toggleFlashlight(appContext, on).toJson()
            }

            "android_open_settings" -> {
                val section = when (args.str("section").lowercase()) {
                    "wifi", "wi-fi" -> AndroidActionExecutor.SettingsSection.WIFI
                    "bluetooth", "bt" -> AndroidActionExecutor.SettingsSection.BLUETOOTH
                    "display", "font" -> AndroidActionExecutor.SettingsSection.DISPLAY
                    "sound", "volume" -> AndroidActionExecutor.SettingsSection.SOUND
                    "accessibility", "a11y" -> AndroidActionExecutor.SettingsSection.ACCESSIBILITY
                    else -> AndroidActionExecutor.SettingsSection.MAIN
                }
                runOnMainSync { AndroidActionExecutor.openSystemSettings(appContext, section) }.toJson()
            }

            "android_print_text" -> {
                val title = args.str("title").ifBlank { "文档打印" }
                val content = args.str("content")
                runOnMainSync { AndroidPrintHelper.printPlainText(appContext, title, content) }.toJson()
            }

            "android_list_recent_files" -> {
                val query = args.str("query")
                val kind = args.str("kind").ifBlank { "all" }
                val limit = args.int("limit") ?: 12
                AndroidFileStore.listRecentFilesJson(appContext, query, kind, limit)
            }

            "android_read_file" -> {
                val fileId = args.str("file_id")
                AndroidFileStore.readFileJson(appContext, fileId)
            }

            "android_print_file" -> {
                val fileId = args.str("file_id")
                runOnMainSync { AndroidFileStore.printFile(appContext, fileId) }.toJson()
            }

            else -> errorJson("未知的 Android 工具：$toolName")
        }
    }

    private fun runOnMainSync(block: () -> ActionResult): ActionResult {
        if (Looper.myLooper() == Looper.getMainLooper()) {
            return block()
        }
        var result: ActionResult = ActionResult.Error("主线程调度超时")
        val latch = CountDownLatch(1)
        mainHandler.post {
            try {
                result = block()
            } catch (e: Throwable) {
                result = ActionResult.Error(e.message ?: e.javaClass.simpleName)
            } finally {
                latch.countDown()
            }
        }
        latch.await(10, TimeUnit.SECONDS)
        return result
    }

    private fun ActionResult.toJson(): String = when (this) {
        is ActionResult.Ok -> buildJsonObject {
            put("ok", true)
            put("message", message)
        }.toString()
        is ActionResult.Error -> errorJson(reason)
    }

    private fun errorJson(msg: String): String = buildJsonObject {
        put("ok", false)
        put("error", msg)
    }.toString()

    private fun JsonObject.str(key: String): String =
        (this[key] as? JsonPrimitive)?.contentOrNull?.trim().orEmpty()

    private fun JsonObject.int(key: String): Int? =
        (this[key] as? JsonPrimitive)?.intOrNull

    private fun JsonObject.bool(key: String): Boolean? =
        (this[key] as? JsonPrimitive)?.booleanOrNull
}
