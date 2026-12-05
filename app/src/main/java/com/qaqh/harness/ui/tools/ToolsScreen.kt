package com.qaqh.harness.ui.tools

import android.Manifest
import android.net.Uri
import android.provider.OpenableColumns
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.PickVisualMediaRequest
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.layout.Arrangement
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
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.AccessibilityNew
import androidx.compose.material.icons.outlined.Alarm
import androidx.compose.material.icons.outlined.Apps
import androidx.compose.material.icons.outlined.FormatSize
import androidx.compose.material.icons.outlined.Description
import androidx.compose.material.icons.outlined.FlashlightOff
import androidx.compose.material.icons.outlined.FlashlightOn
import androidx.compose.material.icons.outlined.Image
import androidx.compose.material.icons.outlined.Phone
import androidx.compose.material.icons.outlined.PhoneAndroid
import androidx.compose.material.icons.outlined.Print
import androidx.compose.material.icons.outlined.Search
import androidx.compose.material.icons.outlined.TabletAndroid
import androidx.compose.material.icons.outlined.Timer
import androidx.compose.material.icons.outlined.VolumeUp
import androidx.compose.material.icons.outlined.Wifi
import androidx.compose.material3.AssistChip
import androidx.compose.material3.Button
import androidx.compose.material3.Card
import androidx.compose.material3.CardDefaults
import androidx.compose.material3.FilledTonalButton
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.SnackbarHost
import androidx.compose.material3.SnackbarHostState
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.unit.dp
import com.qaqh.harness.data.device.AndroidFileStore
import com.qaqh.harness.data.device.AndroidContactsHelper
import com.qaqh.harness.data.device.AndroidPrintHelper
import com.qaqh.harness.data.device.ActionResult
import com.qaqh.harness.data.device.AndroidActionExecutor
import com.qaqh.harness.data.device.ContactEntry
import com.qaqh.harness.data.device.DeviceClass
import com.qaqh.harness.data.device.DeviceProfile
import com.qaqh.harness.data.device.DocumentHelper
import com.qaqh.harness.ui.nav.GlassNavBarContentPadding
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

/**
 * 移动端原生工具屏：已裁掉旧桌面遥控器占位项，展示本机设备能力分级与
 * 无 Root 原生快捷动作（打开本机 App、系统设置直达、闹钟等）。
 */
@OptIn(ExperimentalLayoutApi::class)
@Composable
fun ToolsScreen(modifier: Modifier = Modifier) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    val snackbarHostState = remember { SnackbarHostState() }
    val profile = remember(context) { DeviceProfile.detect(context) }
    var appQuery by remember { mutableStateOf("") }
    var hasContactsPerm by remember { mutableStateOf(AndroidContactsHelper.hasReadPermission(context)) }
    var contacts by remember { mutableStateOf<List<ContactEntry>>(emptyList()) }
    var contactQuery by remember { mutableStateOf("") }
    var torchOn by remember { mutableStateOf(false) }
    var authorizedFolders by remember { mutableStateOf(AndroidFileStore.authorizedFolderLabels(context)) }
    var hasPhotoPerm by remember { mutableStateOf(AndroidFileStore.hasPhotoPermission(context)) }

    fun feedback(result: ActionResult) {
        val msg = when (result) {
            is ActionResult.Ok -> result.message
            is ActionResult.Error -> result.reason
        }
        scope.launch { snackbarHostState.showSnackbar(msg) }
    }

    val contactsPermLauncher = rememberLauncherForActivityResult(
        contract = ActivityResultContracts.RequestPermission(),
    ) { granted ->
        hasContactsPerm = granted
        if (granted) {
            scope.launch {
                contacts = withContext(Dispatchers.IO) { AndroidContactsHelper.loadContacts(context) }
            }
        } else {
            feedback(ActionResult.Error("未授予通讯录权限，仍可直接输入号码拨号"))
        }
    }

    val folderPickerLauncher = rememberLauncherForActivityResult(
        contract = ActivityResultContracts.OpenDocumentTree(),
    ) { treeUri ->
        if (treeUri != null) {
            if (AndroidFileStore.addAuthorizedFolder(context, treeUri)) {
                authorizedFolders = AndroidFileStore.authorizedFolderLabels(context)
                feedback(ActionResult.Ok("已授权文件夹，模型现在可以主动查找、读取并打印里面的文档"))
            } else {
                feedback(ActionResult.Error("持久化文件夹权限失败"))
            }
        }
    }

    val photoPermLauncher = rememberLauncherForActivityResult(
        contract = ActivityResultContracts.RequestPermission(),
    ) { granted ->
        hasPhotoPerm = granted
        feedback(
            if (granted) ActionResult.Ok("已授权相册读取，模型可主动查找最近照片")
            else ActionResult.Error("未授予相册权限"),
        )
    }

    LaunchedEffect(hasContactsPerm) {
        if (hasContactsPerm) {
            contacts = withContext(Dispatchers.IO) { AndroidContactsHelper.loadContacts(context) }
        }
    }

    fun queryNameAndMime(uri: Uri): Pair<String, String?> {
        val mime = runCatching { context.contentResolver.getType(uri) }.getOrNull()
        var name: String? = null
        runCatching {
            context.contentResolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)
                ?.use { c ->
                    if (c.moveToFirst()) {
                        val idx = c.getColumnIndex(OpenableColumns.DISPLAY_NAME)
                        if (idx >= 0) name = c.getString(idx)
                    }
                }
        }
        return (name?.takeIf { it.isNotBlank() } ?: "文档") to mime
    }

    val printPhotoLauncher = rememberLauncherForActivityResult(
        contract = ActivityResultContracts.PickVisualMedia(),
    ) { uri ->
        if (uri != null) {
            val (name, _) = queryNameAndMime(uri)
            feedback(AndroidPrintHelper.printImageUri(context, uri, name))
        }
    }

    val printDocLauncher = rememberLauncherForActivityResult(
        contract = ActivityResultContracts.OpenDocument(),
    ) { uri ->
        if (uri != null) {
            val (name, mime) = queryNameAndMime(uri)
            when {
                DocumentHelper.isPdf(name, mime) -> {
                    feedback(AndroidPrintHelper.printPdfUri(context, uri, name))
                }
                DocumentHelper.isDocx(name, mime) -> {
                    scope.launch {
                        val text = withContext(Dispatchers.IO) {
                            context.contentResolver.openInputStream(uri)?.use { it.readBytes() }
                                ?.let { DocumentHelper.extractDocxText(it) }
                        }
                        if (text.isNullOrBlank()) {
                            feedback(ActionResult.Error("未能从 Word 文档提取到文字"))
                        } else {
                            feedback(AndroidPrintHelper.printPlainText(context, name, text))
                        }
                    }
                }
                else -> {
                    scope.launch {
                        val text = withContext(Dispatchers.IO) {
                            runCatching {
                                context.contentResolver.openInputStream(uri)?.use {
                                    it.readBytes().toString(Charsets.UTF_8)
                                }
                            }.getOrNull()
                        }
                        if (text.isNullOrBlank()) {
                            feedback(ActionResult.Error("暂仅支持直接打印 PDF、Word(.docx)、照片与纯文本"))
                        } else {
                            feedback(AndroidPrintHelper.printPlainText(context, name, text))
                        }
                    }
                }
            }
        }
    }

    Column(modifier.fillMaxSize()) {
        Text(
            "工具",
            style = MaterialTheme.typography.headlineMedium,
            modifier = Modifier.padding(start = 20.dp, top = 12.dp, bottom = 4.dp),
        )
        SnackbarHost(snackbarHostState)
        LazyColumn(
            contentPadding = PaddingValues(start = 16.dp, end = 16.dp, top = 8.dp, bottom = GlassNavBarContentPadding),
            verticalArrangement = Arrangement.spacedBy(12.dp),
            modifier = Modifier.fillMaxWidth(),
        ) {
            item {
                Card(
                    colors = CardDefaults.cardColors(
                        containerColor = MaterialTheme.colorScheme.secondaryContainer,
                    ),
                ) {
                    Column(
                        Modifier.fillMaxWidth().padding(16.dp),
                        verticalArrangement = Arrangement.spacedBy(6.dp),
                    ) {
                        Row(
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(8.dp),
                        ) {
                            Icon(
                                if (profile.deviceClass == DeviceClass.TABLET) {
                                    Icons.Outlined.TabletAndroid
                                } else {
                                    Icons.Outlined.PhoneAndroid
                                },
                                contentDescription = null,
                                tint = MaterialTheme.colorScheme.onSecondaryContainer,
                                modifier = Modifier.size(20.dp),
                            )
                            Text(
                                "设备分级：${profile.deviceClass.displayLabel}（${profile.modelName}）",
                                style = MaterialTheme.typography.titleSmall,
                                color = MaterialTheme.colorScheme.onSecondaryContainer,
                            )
                        }
                        val caps = profile.capabilities
                        val enabledTags = buildList {
                            if (caps.safZeroCopyAttachments) add("零拷贝文档/图片")
                            if (caps.appIntents) add("无 Root 应用拉起")
                            if (caps.richWidgets) add("大屏富视图")
                            if (caps.uiAutomationEnabled) add("无障碍已开启")
                            if (caps.remoteDesktopDelegation) add("电脑委派已就绪")
                        }
                        Text(
                            enabledTags.joinToString(" · "),
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.onSecondaryContainer.copy(alpha = 0.85f),
                        )
                    }
                }
            }

            item {
                Card {
                    Column(
                        Modifier.fillMaxWidth().padding(16.dp),
                        verticalArrangement = Arrangement.spacedBy(10.dp),
                    ) {
                        Row(
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(8.dp),
                        ) {
                            Icon(Icons.Outlined.Print, contentDescription = null, modifier = Modifier.size(20.dp))
                            Text("家用打印机一键打印", style = MaterialTheme.typography.titleSmall)
                        }
                        Text(
                            "选好文件或照片直接弹出系统打印预览，长辈只需点一下“打印”即可出纸（支持局域网 Wi-Fi 打印机）。",
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                        FlowRow(
                            horizontalArrangement = Arrangement.spacedBy(8.dp),
                            verticalArrangement = Arrangement.spacedBy(4.dp),
                        ) {
                            Button(
                                onClick = {
                                    printDocLauncher.launch(
                                        arrayOf(
                                            "application/pdf",
                                            "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
                                            "text/plain",
                                        ),
                                    )
                                },
                            ) {
                                Icon(Icons.Outlined.Description, null, Modifier.size(18.dp))
                                Text("  打印 PDF / Word")
                            }
                            Button(
                                onClick = {
                                    printPhotoLauncher.launch(
                                        PickVisualMediaRequest(ActivityResultContracts.PickVisualMedia.ImageOnly),
                                    )
                                },
                            ) {
                                Icon(Icons.Outlined.Image, null, Modifier.size(18.dp))
                                Text("  打印照片")
                            }
                        }
                        val folderSummary = if (authorizedFolders.isEmpty()) {
                            "未授权文档文件夹（授权后模型可主动找最近文件并打印）"
                        } else {
                            "已授权目录：${authorizedFolders.joinToString("、")}"
                        }
                        Text(
                            folderSummary,
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                        FlowRow(
                            horizontalArrangement = Arrangement.spacedBy(8.dp),
                            verticalArrangement = Arrangement.spacedBy(4.dp),
                        ) {
                            FilledTonalButton(onClick = { folderPickerLauncher.launch(null) }) {
                                Text("授权常用文档文件夹")
                            }
                            if (!hasPhotoPerm) {
                                FilledTonalButton(
                                    onClick = { photoPermLauncher.launch(AndroidFileStore.photoPermissionName()) },
                                ) {
                                    Text("允许模型查最近照片")
                                }
                            }
                        }
                    }
                }
            }

            item {
                Card {
                    Column(
                        Modifier.fillMaxWidth().padding(16.dp),
                        verticalArrangement = Arrangement.spacedBy(10.dp),
                    ) {
                        Row(
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(8.dp),
                        ) {
                            Icon(Icons.Outlined.Phone, contentDescription = null, modifier = Modifier.size(20.dp))
                            Text("联系人与快捷拨号", style = MaterialTheme.typography.titleSmall)
                        }
                        if (!hasContactsPerm) {
                            Text(
                                "授权通讯录后可按姓名快速找人；拨号仅预填号码到电话界面，由本人点拨打，防误拨。",
                                style = MaterialTheme.typography.bodySmall,
                                color = MaterialTheme.colorScheme.onSurfaceVariant,
                            )
                            FilledTonalButton(
                                onClick = { contactsPermLauncher.launch(Manifest.permission.READ_CONTACTS) },
                            ) {
                                Text("开启通讯录读取权限")
                            }
                        } else {
                            val matched = remember(contacts, contactQuery) {
                                AndroidContactsHelper.searchContacts(contacts, contactQuery, maxResults = 6)
                            }
                            Row(
                                Modifier.fillMaxWidth(),
                                verticalAlignment = Alignment.CenterVertically,
                                horizontalArrangement = Arrangement.spacedBy(8.dp),
                            ) {
                                OutlinedTextField(
                                    value = contactQuery,
                                    onValueChange = { contactQuery = it },
                                    placeholder = { Text("输入姓名或号码，如 儿子 / 138…") },
                                    singleLine = true,
                                    leadingIcon = { Icon(Icons.Outlined.Search, contentDescription = null) },
                                    modifier = Modifier.weight(1f),
                                )
                                Button(
                                    enabled = contactQuery.isNotBlank(),
                                    onClick = {
                                        val target = matched.firstOrNull()?.phoneNumber ?: contactQuery
                                        feedback(AndroidActionExecutor.openDialer(context, target))
                                    },
                                ) {
                                    Text("拨号")
                                }
                            }
                            if (matched.isNotEmpty()) {
                                FlowRow(
                                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                                    verticalArrangement = Arrangement.spacedBy(4.dp),
                                ) {
                                    matched.forEach { person ->
                                        AssistChip(
                                            onClick = {
                                                feedback(AndroidActionExecutor.openDialer(context, person.phoneNumber))
                                            },
                                            leadingIcon = { Icon(Icons.Outlined.Phone, null, Modifier.size(16.dp)) },
                                            label = { Text(person.displayName) },
                                        )
                                    }
                                }
                            } else if (contactQuery.isNotBlank()) {
                                Text(
                                    "未找到匹配联系人，点右侧“拨号”可直接拨打输入的号码",
                                    style = MaterialTheme.typography.bodySmall,
                                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                                )
                            }
                        }
                    }
                }
            }

            item {
                Card {
                    Column(
                        Modifier.fillMaxWidth().padding(16.dp),
                        verticalArrangement = Arrangement.spacedBy(10.dp),
                    ) {
                        Row(
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(8.dp),
                        ) {
                            Icon(Icons.Outlined.Apps, contentDescription = null, modifier = Modifier.size(20.dp))
                            Text("打开本机应用（无 Root）", style = MaterialTheme.typography.titleSmall)
                        }
                        Row(
                            Modifier.fillMaxWidth(),
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(8.dp),
                        ) {
                            OutlinedTextField(
                                value = appQuery,
                                onValueChange = { appQuery = it },
                                placeholder = { Text("输入应用名，如 微信 / 高德 / 医保") },
                                singleLine = true,
                                leadingIcon = { Icon(Icons.Outlined.Search, contentDescription = null) },
                                modifier = Modifier.weight(1f),
                            )
                            Button(
                                enabled = appQuery.isNotBlank(),
                                onClick = { feedback(AndroidActionExecutor.openApp(context, appQuery)) },
                            ) {
                                Text("打开")
                            }
                        }
                        FlowRow(
                            horizontalArrangement = Arrangement.spacedBy(8.dp),
                            verticalArrangement = Arrangement.spacedBy(4.dp),
                        ) {
                            listOf("微信", "支付宝", "高德地图", "国家医保").forEach { name ->
                                AssistChip(
                                    onClick = { feedback(AndroidActionExecutor.openApp(context, name)) },
                                    label = { Text(name) },
                                )
                            }
                        }
                    }
                }
            }

            item {
                Card {
                    Column(
                        Modifier.fillMaxWidth().padding(16.dp),
                        verticalArrangement = Arrangement.spacedBy(10.dp),
                    ) {
                        Text("常用系统快捷入口", style = MaterialTheme.typography.titleSmall)
                        FlowRow(
                            horizontalArrangement = Arrangement.spacedBy(8.dp),
                            verticalArrangement = Arrangement.spacedBy(4.dp),
                        ) {
                            AssistChip(
                                onClick = {
                                    feedback(
                                        AndroidActionExecutor.openSystemSettings(
                                            context,
                                            AndroidActionExecutor.SettingsSection.DISPLAY,
                                        ),
                                    )
                                },
                                leadingIcon = { Icon(Icons.Outlined.FormatSize, null, Modifier.size(18.dp)) },
                                label = { Text("字体与显示") },
                            )
                            AssistChip(
                                onClick = {
                                    feedback(
                                        AndroidActionExecutor.openSystemSettings(
                                            context,
                                            AndroidActionExecutor.SettingsSection.WIFI,
                                        ),
                                    )
                                },
                                leadingIcon = { Icon(Icons.Outlined.Wifi, null, Modifier.size(18.dp)) },
                                label = { Text("Wi-Fi") },
                            )
                            AssistChip(
                                onClick = {
                                    feedback(
                                        AndroidActionExecutor.openSystemSettings(
                                            context,
                                            AndroidActionExecutor.SettingsSection.SOUND,
                                        ),
                                    )
                                },
                                leadingIcon = { Icon(Icons.Outlined.VolumeUp, null, Modifier.size(18.dp)) },
                                label = { Text("声音") },
                            )
                            AssistChip(
                                onClick = {
                                    feedback(
                                        AndroidActionExecutor.openSystemSettings(
                                            context,
                                            AndroidActionExecutor.SettingsSection.ACCESSIBILITY,
                                        ),
                                    )
                                },
                                leadingIcon = { Icon(Icons.Outlined.AccessibilityNew, null, Modifier.size(18.dp)) },
                                label = { Text("无障碍") },
                            )
                            AssistChip(
                                onClick = {
                                    feedback(AndroidActionExecutor.setAlarm(context, 7, 30, "吃药提醒"))
                                },
                                leadingIcon = { Icon(Icons.Outlined.Alarm, null, Modifier.size(18.dp)) },
                                label = { Text("设闹钟") },
                            )
                            AssistChip(
                                onClick = {
                                    feedback(AndroidActionExecutor.setTimer(context, 15 * 60, "提醒"))
                                },
                                leadingIcon = { Icon(Icons.Outlined.Timer, null, Modifier.size(18.dp)) },
                                label = { Text("倒计时15分") },
                            )
                            AssistChip(
                                onClick = {
                                    val next = !torchOn
                                    val res = AndroidActionExecutor.toggleFlashlight(context, next)
                                    if (res is ActionResult.Ok) torchOn = next
                                    feedback(res)
                                },
                                leadingIcon = {
                                    Icon(
                                        if (torchOn) Icons.Outlined.FlashlightOff else Icons.Outlined.FlashlightOn,
                                        null,
                                        Modifier.size(18.dp),
                                    )
                                },
                                label = { Text(if (torchOn) "关手电筒" else "手电筒") },
                            )
                        }
                    }
                }
            }
        }
    }
}
